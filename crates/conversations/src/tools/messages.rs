// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use base64::Engine;
use madops_base::context::{BusinessEventInput, Ctx, NestedCallOptions, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, NeedsPerson, ToolError, WaitsFor};
use madops_base::ids::{is_uuid, new_id};
use madops_base::json::{iso_ms, js_number, parse_instant_ms};
use madops_base::kit::{HIDDEN, UsageWhere, hide_secrets, hide_secrets_in, record_usage};
use madops_base::record::attachments::{CreatedBy, OwnedFile, RecordFile, add_owned_file, add_record_file, link_record_file, staged_files};
use madops_base::record::country::place_language;
use madops_base::record::merge::{NAME_BLANK, empty_merge_fields_words, unopened};
use madops_base::record::merge_fields::{MergeWords, custom_values_for};
use madops_base::record::util::{EXAMPLE_ID, PRINCIPALS, acting_user, contact_display_name};
use madops_base::record::{HEARD_NAME, Fitting, Place, addresses_on_file, call_fitting, db_of, fills_in, invalid, log_arrival, not_found, phone_country, place_of, read_phones, record_tool};
use madops_base::record::access::{contact_sight, require_staff};
use madops_base::seams::engine::{EnqueueSend, SEND_LIMIT_CHECK, WEBHOOK_CHANNEL, enqueue_send, hold_outside_send_limit};
use madops_base::shared::{
    HIDDEN_ADDRESS, HiddenAddresses, MAX_EMAIL_HTML, MergeGrammar, STILL_DUE_TOOLS, STILL_DUE_UNLISTED, StillDue, UNPRICED, first_said, hidden_addresses, hides_any, is_email_shaped, is_wallet_stop, normalise_email, normalise_phone, still_due_stop, system_email_allowed, system_email_input, text_charge,
    text_item, text_segments, wallet_not_sent, wallet_refused, wallet_stop, with_footer, without_addresses,
};
use madops_base::shared::html_text::email_text;
use madops_base::shared::js::{len16, trim};
use madops_base::shared::person_name::{SplitName, split_name};
use madops_base::shared::phone::{dialable_phone, is_e164};
use madops_base::shared::still_due::told_in_trash;
use madops_base::shared::words::{self, name_fallback};
use madops_base::tenant::{PrincipalKind, is_the_team};
use madops_base::tool::{
    ActionClass, CostEstimate, Exposure, GuidePrice, HeldReservation, Permission, ReserveRequest, RoleAction, SensitiveKind, Sensitivity, Spends, TakesAway, Tool, UndoRule, WhenRefused, handler,
};
use madops_base::typed_secrets::not_a_guess;
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::calls::{
    ADDRESSES, ContactInfo, EMAIL_RETRY, FileSource, LibraryFile, PERSONALIZE, PHONE_LOOKUP, SMS_ESTIMATE, VERIFY_NEEDED, call_tool, calls_only, consent_for, contact_in, contact_of, contacts_with, destination_for, is_own_address, library_file, name_nameless, nameless_contact, normal_address,
    EMAIL_SENDER, look_up_phone, personalized, reach_of, reached_at, sms_verdict, texting_number,
};
use crate::calls::SentTo;
use crate::catalogue::{ChannelRules, SENT_AS_LINK, mms_as_link, rules_of, whatsapp_forms};
use crate::deps::{Deps, deps_of};
use crate::export_pdf::channel_word;
use crate::hears::who_hears;
use crate::history;
use crate::merge::{empty_in, fill_template, merge_fields_of, render, render_html, whole_in};
use crate::moving::{OTHER_SIDE, handle_of, holders_of};
use crate::objects::{ATTACHMENT, COMMENT, CONVERSATION, DRAFT, MESSAGE, TYPING, change_object, log_object, update_object};
use crate::providers::{media_problem, signature_scan};
use crate::schemas::{attachment, channel_kind, draft_addresses, id, instant, message, money, page_input, purpose};
use crate::send_hours::{BULK_SENDING, SEND_WINDOW_CHECK, SEND_WINDOWS, SETTINGS_GET, WaitAsk, window_wait};
use crate::store::{
    any_conversation_of, chat_conversations, queue_for_contact, unproven_chat,
    ConversationExtra, ConversationLock, MAILBOX_MAIL, MODULE, NewMessage, Take, conversation_for, conversation_under_contact, everyone_sight_sql, forget_send_text, hold_contact_to_send, id_params, insert_message,
    live_conversation_of, message_out, message_row, message_sight_sql, messages_out, sees_contact, send_text_of, set_status, take_message, ticket_shares, visible_conversation, visible_message, words_seen,
};
use crate::tickets::{TicketRow, answers_tickets, open_ticket_of, ticket_answered};
use crate::tools::bulk::once_in_bulk;
use crate::tools::channels::{APP_CHANNEL_PREFIX, channel_account_row, json_map, restriction_over};
use crate::tools::visitor::member_handle;
use crate::util::{Row, arr, get, id_of, iso_at, jp, one_of, p, placeholder, rows_of, s, str_of, strings, text, truthy};

pub const DEFAULT_PURPOSE: &str = "informational:conversation";
const MARKETING: &str = "marketing";
const MOST_WINDOW_DAYS: usize = 60;
const CAP_RETRY_SECONDS: u64 = 15 * 60;
const PHONE_CHANNELS: [&str; 4] = ["sms", "mms", "whatsapp", "call"];
const HOUR: f64 = 3_600_000.0;
const SCHEDULED_DUE: &str = "conversations.scheduled.due";
const LINK_CHARS: usize = 260;
const BUSINESS_WORDS: [&str; 5] = ["consent.confirmation.send", "consent.record", "live-ai-agents.text.send", "live-ai-agents.texts.release", "memberships.links.send"];
pub const TEXTING_HELD: &str = "texting-held";
pub const OUTCOME_UNKNOWN: &str = "outcome-unknown";
const MOST_FILE_BYTES: usize = 50 * 1024 * 1024;

fn is_phone_channel(channel: &str) -> bool {
    PHONE_CHANNELS.contains(&channel)
}

fn network_name(channel: &str) -> Option<&'static str> {
    match channel {
        "whatsapp" => Some("WhatsApp"),
        "facebook" => Some("Messenger"),
        "instagram" => Some("Instagram"),
        "telegram" => Some("Telegram"),
        "tiktok" => Some("TikTok"),
        "live-chat" => Some("live chat"),
        _ => None,
    }
}

fn opt<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Value::as_str)
}

pub fn has_price(price: Option<&GuidePrice>, item: &str) -> bool {
    price.is_some_and(|price| price(item, 1.0).is_ok())
}

fn estimate_of(price: Option<&GuidePrice>, channel: Option<&str>, body: &str, attachments: usize, to: Option<&str>) -> CostEstimate {
    let cost = |amount_micros: i64, description: String| CostEstimate { amount_micros, currency: "USD".to_owned(), description };
    let phone = to.filter(|t| is_e164(t));
    if let Some((item, units)) = wallet_item(Some(channel.unwrap_or("sms")), body, attachments, phone, None, None) {
        let description = if item.starts_with("mms.out") {
            "One MMS, before carrier fees".to_owned()
        } else if units == 1.0 {
            "One SMS segment, before carrier fees".to_owned()
        } else {
            format!("{} SMS segments, before carrier fees", js_number(units))
        };
        if !has_price(price, &item) {
            return cost(0, "A text to a country with no price here yet, which is not sent".to_owned());
        }
        let amount = price.map_or(0, |price| price(&item, units).unwrap_or(0));
        return cost(amount, description);
    }
    match channel {
        Some("email") => cost(100, "One email".to_owned()),
        Some("whatsapp") => cost(0, "One WhatsApp message, which Meta bills to the business's own WhatsApp account".to_owned()),
        other => cost(0, format!("One {} message", other.unwrap_or("undefined"))),
    }
}

pub fn wallet_item(channel: Option<&str>, body: &str, attachments: usize, to: Option<&str>, sent_body: Option<&str>, from: Option<&str>) -> Option<(String, f64)> {
    if channel != Some("sms") && channel != Some("mms") {
        return None;
    }
    if attachments > 0 {
        if let Some(to) = to.filter(|t| mms_as_link(t)) {
            let text = match sent_body {
                Some(sent) => sent.to_owned(),
                None => {
                    let link = "x".repeat(LINK_CHARS);
                    let mut parts = vec![trim(body).to_owned()];
                    parts.extend(std::iter::repeat_n(link, attachments));
                    parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n")
                }
            };
            let charge = text_charge(&text, Some(to), from);
            return Some((charge.item, charge.units as f64));
        }
        return Some((text_item(to, "mms.out"), 1.0));
    }
    let charge = text_charge(body, to, from);
    Some((charge.item, charge.units as f64))
}

pub fn held_at_send(channel: Option<&str>, body: &str, attachments: usize, to: Option<&str>, from: Option<&str>) -> Option<(String, f64)> {
    if attachments > 0 {
        return None;
    }
    let to = to.filter(|t| is_e164(t))?;
    wallet_item(channel, body, 0, Some(to), None, from)
}

fn asks_reply(purpose: Option<&str>) -> bool {
    purpose == Some("informational:consent-confirmation")
}

fn reserve_of(item: (String, f64)) -> ReserveRequest {
    ReserveRequest { item: item.0, units: item.1, sub_account_id: None, hold_days: None }
}

async fn live_account(db: &Db, place: &Place, id: &str) -> Result<Option<Row>, Error> {
    one_of(
        db,
        "SELECT * FROM channel_accounts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL AND status <> 'disconnected'",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id)],
    )
    .await
}

async fn automatic_sender(ctx: &Ctx, db: &Db, place: &Place, used: &Row, contact_id: &str, to: &str, replies: bool) -> Result<Option<Row>, Error> {
    if s(used, "channel") != "sms" {
        return Ok(None);
    }
    let mut ask = Map::new();
    ask.insert("body".into(), json!(""));
    ask.insert("contactId".into(), json!(contact_id));
    ask.insert("channelAccountId".into(), json!(id_of(used)));
    ask.insert("to".into(), json!(to));
    if replies {
        ask.insert("replies".into(), json!(true));
    }
    let verdict = sms_verdict(ctx, Value::Object(ask)).await?;
    if verdict.stop.is_none() && !(replies && verdict.refuse.is_some()) {
        return Ok(None);
    }
    let Some(from) = texting_number(ctx, contact_id, Some(to), replies).await? else { return Ok(None) };
    if from == id_of(used) {
        return Ok(None);
    }
    live_account(db, place, &from).await
}

pub fn received_item(price: Option<&GuidePrice>, base: &str, number: Option<&str>) -> String {
    let country = number.and_then(madops_base::shared::text_country_of);
    match country {
        None => base.to_owned(),
        Some(c) if c == "US" => base.to_owned(),
        Some(c) => {
            let line = format!("{base}.{}", c.to_lowercase());
            if has_price(price, &line) { line } else { base.to_owned() }
        }
    }
}

pub fn name_of(contact: &ContactInfo) -> String {
    let name = contact_display_name(&Value::Object(contact.clone()));
    if name.is_empty() { "This Contact".to_owned() } else { name }
}

#[allow(clippy::too_many_arguments)]
async fn somebody_else_wrote(ctx: &Ctx, db: &Db, place: &Place, contact: &ContactInfo, conversation: &Row, channel: &str, account: Option<&Row>, seen: &str) -> Result<bool, Error> {
    let (channels, own) = match channel {
        "email" => (vec!["email"], contact.get("email")),
        "sms" | "mms" => (vec!["sms", "mms"], contact.get("phone")),
        "whatsapp" => (vec!["whatsapp"], contact.get("phone")),
        _ => (vec![channel], None),
    };
    let on_account = account.filter(|_| channel != "email" && !is_phone_channel(channel)).map(id_of);
    let mut params = vec![p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(conversation)), arr(&channels), p(on_account), p(seen), p(own.and_then(Value::as_str))];
    let sight = message_sight_sql(ctx, place, &mut params).await?;
    let wrote = format!(
        "FROM messages m WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.conversation_id = $3 AND m.channel = ANY ($4::text[]) AND ($5::uuid IS NULL OR m.channel_account_id = $5::uuid)
           AND m.direction = 'inbound' AND m.kind = 'message' AND m.deleted_at IS NULL AND m.from_address IS NOT NULL AND {sight}"
    );
    let found = one_of(
        db,
        &format!(
            "SELECT EXISTS (SELECT 1 {wrote} AND m.id > s.id AND lower(m.from_address) IS DISTINCT FROM
                       coalesce((SELECT lower(m.from_address) {wrote} AND m.id <= s.id ORDER BY m.at DESC, m.id DESC LIMIT 1), lower($7::text))) AS other
               FROM messages s WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.conversation_id = $3 AND s.id = $6::uuid"
        ),
        &params,
    )
    .await?;
    let Some(found) = found else { return Err(invalid("lastMessageId", "That message isn't in this conversation.").into()) };
    Ok(get(&found, "other").as_bool() == Some(true))
}

async fn last_inbound(db: &Db, place: &Place, conversation_id: &str, channel_account_id: &str) -> Result<Option<Row>, Error> {
    one_of(
        db,
        "SELECT * FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id = $3 AND channel_account_id = $4 AND direction = 'inbound' AND deleted_at IS NULL
       ORDER BY at DESC, id DESC LIMIT 1",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(conversation_id), p(channel_account_id)],
    )
    .await
}

struct Sender {
    account: Option<Row>,
    moved: Option<String>,
}

async fn sender_for(ctx: &Ctx, db: &Db, place: &Place, contact: &ContactInfo, conversation: Option<&Row>, channel: Option<&str>, to: Option<&str>, replies: bool) -> Result<Sender, Error> {
    let texting = matches!(channel, Some("sms" | "mms"));
    let channels: Vec<&str> = if texting { vec!["sms", "mms"] } else { channel.into_iter().collect() };
    let mut account = None;
    if let Some(conversation) = conversation {
        let last = |direction: &str| {
            format!(
                "(SELECT channel_account_id FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id = $3 AND channel = ANY ($4::text[]) {direction}
                  AND deleted_at IS NULL AND channel_account_id IS NOT NULL ORDER BY at DESC, id DESC LIMIT 1)"
            )
        };
        account = one_of(
            db,
            &format!("SELECT * FROM channel_accounts WHERE sub_account_id = $1 AND account_id = $2 AND id = coalesce({}, {})", last("AND direction = 'inbound'"), last("")),
            &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(conversation)), arr(&channels)],
        )
        .await?;
    }
    let gone = |a: &Row| !get(a, "deleted_at").is_null() || (texting && s(a, "status") == "disconnected");
    let mut moved = None;
    if texting {
        let contact_id = contact.get("id").map(str_of).unwrap_or_default();
        let to = to.filter(|t| is_e164(t));
        let other = match (&account, to) {
            (Some(used), Some(to)) if !gone(used) => automatic_sender(ctx, db, place, used, &contact_id, to, replies).await?,
            (Some(used), None) if !gone(used) => None,
            _ => match texting_number(ctx, &contact_id, to, replies).await? {
                Some(from) => live_account(db, place, &from).await?,
                None => None,
            },
        };
        if let Some(other) = other {
            moved = account.as_ref().map(|used| {
                let (from, old) = (s(&other, "name"), s(used, "name"));
                if gone(used) {
                    format!("Sent from {from}: {old} is no longer one of this Sub-account's numbers.")
                } else {
                    let mut named = contact.clone();
                    named.retain(|key, _| key != "phone" && key != "email");
                    format!("Sent from {from}: {}'s phone cannot be texted from {old}{}.", name_of(&named), if replies { " in a way they can reply to" } else { "" })
                }
            });
            account = Some(other);
        }
    }
    account = account.filter(|a| !gone(a));
    if account.is_none() {
        account = one_of(
            db,
            "SELECT * FROM channel_accounts WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND status <> 'disconnected'
             AND (cardinality($3::text[]) = 0 OR channel = ANY ($3)) ORDER BY created_at, id LIMIT 1",
            &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), arr(&channels)],
        )
        .await?;
    }
    Ok(Sender { account, moved })
}

async fn emails_answered(ctx: &Ctx, db: &Db, place: &Place, conversation_id: &str) -> Result<(Vec<String>, Vec<String>), Error> {
    let mut params = vec![p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(conversation_id)];
    let sight = message_sight_sql(ctx, place, &mut params).await?;
    let mut found = rows_of(
        db,
        &format!(
            "SELECT m.id, m.direction, m.mailbox_id, m.to_addresses FROM messages m WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.conversation_id = $3 AND m.channel = 'email'
             AND m.kind = 'message' AND m.deleted_at IS NULL AND {sight} ORDER BY m.at DESC, m.id DESC LIMIT 50"
        ),
        &params,
    )
    .await?;
    found.sort_by_key(|m| s(m, "direction") != "inbound");
    let came_to = found.first().filter(|m| s(m, "direction") == "inbound" && get(m, "mailbox_id").is_null()).map(|m| strings(get(m, "to_addresses"))).unwrap_or_default();
    Ok((found.iter().map(id_of).collect(), came_to))
}

pub async fn answering_of(ctx: &Ctx, db: &Db, place: &Place, conversation: &Row, draft: &Value) -> Result<(Option<String>, Vec<Value>, Value), Error> {
    let contact = match reach_of(ctx, &Map::from_iter([("id".to_owned(), get(conversation, "contact_id").clone())]), false).await {
        Ok(contact) => contact,
        Err(error) if error.as_tool().is_some_and(|e| e.code == ErrorCode::NotFound) => return Ok((None, Vec::new(), Value::Null)),
        Err(error) => return Err(error),
    };
    let channels = rows_of(
        db,
        "SELECT DISTINCT CASE channel WHEN 'mms' THEN 'sms' ELSE channel END AS channel FROM channel_accounts WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND channel <> 'email' ORDER BY 1",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str())],
    )
    .await?;
    let hidden = hidden_addresses(&contact_sight(ctx, place).await?.hidden_fields);
    let phones: Vec<String> = contact.get("phones").and_then(Value::as_array).into_iter().flatten().filter_map(|phone| phone["value"].as_str()).filter(|phone| is_e164(phone)).map(str::to_owned).collect();
    let mut out = Vec::new();
    for channel in channels.iter().map(|c| s(c, "channel")) {
        let to = if is_phone_channel(&channel) { destination_of(ctx, db, place, &contact, &channel, None, Some(conversation), Answers::Conversation).await? } else { None };
        let sender = sender_for(ctx, db, place, &contact, Some(conversation), Some(&channel), to.as_deref().filter(|_| channel == "sms"), false).await?;
        let mut numbers: Vec<String> = Vec::new();
        if let Some(to) = to {
            if hidden.phone {
                numbers.push(HIDDEN_ADDRESS.to_owned());
            } else {
                numbers.extend(phones.iter().filter(|phone| **phone != to).cloned());
                numbers.insert(0, to);
            }
        }
        out.push(json!({ "channel": channel, "channelAccountId": sender.account.as_ref().map(id_of), "from": null, "to": numbers }));
    }
    let (answers, came_to) = emails_answered(ctx, db, place, &id_of(conversation)).await?;
    if let madops_base::context::CallResult::Ok { data, .. } = call_tool(ctx, EMAIL_SENDER, json!({ "answers": answers, "cameTo": came_to }), None).await? {
        let to = destination_of(ctx, db, place, &contact, "email", None, Some(conversation), Answers::Conversation).await?;
        let own = contact.get("email").and_then(Value::as_str).filter(|e| !e.is_empty()).map(str::to_owned);
        let mut to: Vec<String> = to.into_iter().chain(own).collect();
        if hidden.email {
            to.fill(HIDDEN_ADDRESS.to_owned());
        }
        to.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
        out.push(json!({ "channel": "email", "channelAccountId": null, "from": data["from"], "to": to }));
    }
    let drafted = drafted_addresses(ctx, db, place, conversation, draft, &contact, &hidden, &mut out).await?;
    Ok((answer_channel(ctx, db, place, conversation, &contact).await?, out, drafted))
}

#[allow(clippy::too_many_arguments)]
async fn drafted_addresses(ctx: &Ctx, db: &Db, place: &Place, conversation: &Row, draft: &Value, contact: &ContactInfo, hidden: &HiddenAddresses, senders: &mut [Value]) -> Result<Value, Error> {
    let Some(me) = acting_user(&ctx.tenant) else { return Ok(Value::Null) };
    let mut params = id_params(place, &id_of(conversation));
    params.push(p(me));
    let sight = message_sight_sql(ctx, place, &mut params).await?;
    let sql = format!(
        "SELECT d.addresses, EXISTS (SELECT 1 FROM messages m WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.conversation_id = $3 AND m.channel = 'email' AND m.kind = 'message'
            AND m.direction = 'inbound' AND m.deleted_at IS NULL AND lower(m.from_address) = lower(d.addresses->>'to') AND {sight}) AS wrote
         FROM conversation_drafts d WHERE d.sub_account_id = $1 AND d.account_id = $2 AND d.conversation_id = $3 AND d.user_id = $4 AND d.deleted_at IS NULL AND d.addresses IS NOT NULL"
    );
    let Some(row) = one_of(db, &sql, &params).await? else { return Ok(Value::Null) };
    let mut kept = get(&row, "addresses").clone();
    if kept.as_object_mut().and_then(|k| k.remove("savedAt")).as_ref() != draft.get("savedAt") {
        return Ok(Value::Null);
    }
    let unseen = |line: &str| if line.contains('@') { hidden.email } else { hidden.phone };
    let mut gone = false;
    for key in ["to", "cc", "bcc"] {
        let Some(line) = kept[key].as_str().map(str::to_owned) else { continue };
        if unseen(&line) || (key == "to" && !truthy(&row, "wrote") && !is_own_address(contact, &line)) {
            kept[key] = Value::Null;
            gone = true;
        }
    }
    kept["gone"] = json!(gone);
    if kept["channel"] == "email"
        && let (Some(to), Some(list)) = (kept["to"].as_str(), senders.iter_mut().find(|s| s["channel"] == "email").and_then(|s| s["to"].as_array_mut()))
        && !list.iter().any(|a| a.as_str().is_some_and(|a| a.eq_ignore_ascii_case(to)))
    {
        list.push(json!(to));
    }
    Ok(kept)
}

pub async fn can_text(db: &Db, place: &Place) -> Result<bool, Error> {
    let found = one_of(
        db,
        "SELECT 1 FROM channel_accounts WHERE sub_account_id = $1 AND account_id = $2 AND channel = 'sms' AND abilities && '{sms,mms}' AND deleted_at IS NULL AND status IN ('healthy', 'failing') LIMIT 1",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str())],
    )
    .await?;
    Ok(found.is_some())
}

pub async fn answer_channel(ctx: &Ctx, db: &Db, place: &Place, conversation: &Row, contact: &ContactInfo) -> Result<Option<String>, Error> {
    if let Some(asked) = text(conversation, "reply_channel") {
        return Ok(Some(asked));
    }
    let mut params = vec![p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(conversation))];
    let sight = message_sight_sql(ctx, place, &mut params).await?;
    let used = one_of(
        db,
        &format!(
            "SELECT CASE m.channel WHEN 'mms' THEN 'sms' ELSE m.channel END AS channel FROM messages m
              WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.conversation_id = $3 AND m.kind = 'message' AND m.deleted_at IS NULL
                AND (m.direction = 'inbound' OR (m.direction = 'outbound' AND m.bulk_job_id IS NULL AND {}
                     AND ({} OR m.author_kind = 'business-app' OR ({MAILBOX_MAIL}))))
                AND (m.channel = 'email' OR EXISTS (SELECT 1 FROM channel_accounts a WHERE a.sub_account_id = $1 AND a.account_id = $2 AND a.deleted_at IS NULL
                     AND (a.id = m.channel_account_id OR a.channel = m.channel OR (m.channel = 'mms' AND a.channel = 'sms'))))
                AND {sight}
              ORDER BY m.direction = 'inbound' DESC, m.at DESC, m.id DESC LIMIT 1",
            crate::waiting::went("m"),
            madops_base::tenant::is_the_team_sql("m.author_kind")
        ),
        &params,
    )
    .await?;
    if let Some(used) = used {
        return Ok(text(&used, "channel"));
    }
    let holds = |key: &str| contact.get(key).and_then(Value::as_str).is_some_and(|v| !v.is_empty());
    let mut reach: Vec<&str> = Vec::new();
    if holds("phone") && can_text(db, place).await? {
        reach.push("sms");
    }
    if holds("email") {
        reach.push("email");
    }
    if let [texts, _] = reach[..]
        && !consent_for(ctx, Some(SentTo { id: &str_of(get(conversation, "contact_id")), trashed: false }), None, texts, DEFAULT_PURPOSE).await?.allowed
    {
        reach.remove(0);
    }
    if let Some(channel) = reach.first() {
        return Ok(Some((*channel).to_owned()));
    }
    let Some(last) = text(conversation, "channel_account_id") else { return Ok(None) };
    let account = one_of(
        db,
        "SELECT channel FROM channel_accounts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(last)],
    )
    .await?;
    Ok(account.map(|a| s(&a, "channel")))
}

async fn wrote_from(ctx: &Ctx, db: &Db, place: &Place, contact: &ContactInfo, channel: &str, conversation: Option<&Row>, answers: Answers<'_>) -> Result<Option<String>, Error> {
    let Some(conversation) = conversation else { return Ok(None) };
    let answered = match answers {
        Answers::Conversation => None,
        Answers::Message(id) => Some(id),
        Answers::Nobody => return Ok(None),
    };
    let channels: Vec<&str> = match channel {
        "email" => vec!["email"],
        "whatsapp" => vec!["whatsapp"],
        _ => vec!["sms", "mms"],
    };
    let mut params = vec![p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(conversation)), arr(&channels), p(answered)];
    let sight = message_sight_sql(ctx, place, &mut params).await?;
    let found = one_of(
        db,
        &format!(
            "SELECT m.from_address FROM messages m WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.conversation_id = $3 AND m.channel = ANY ($4::text[]) AND ($5::uuid IS NULL OR m.id = $5::uuid)
       AND m.direction = 'inbound' AND m.kind = 'message' AND m.deleted_at IS NULL AND m.from_address IS NOT NULL AND {sight} ORDER BY m.at DESC, m.id DESC LIMIT 1"
        ),
        &params,
    )
    .await?;
    let Some(from) = found.and_then(|f| text(&f, "from_address")) else { return Ok(None) };
    if !is_own_address(contact, &from) && !(channel == "email" && writes_back(ctx.tenant.principal.kind)) {
        return Ok(None);
    }
    Ok(if channel == "email" || is_e164(&from) { Some(from) } else { None })
}

fn writes_back(kind: PrincipalKind) -> bool {
    matches!(kind, PrincipalKind::User | PrincipalKind::ConnectedAssistant | PrincipalKind::InAppAssistant | PrincipalKind::Routine | PrincipalKind::LiveAiAgent)
}

#[derive(Clone, Copy)]
enum Answers<'a> {
    Conversation,
    Message(&'a str),
    Nobody,
}

impl<'a> Answers<'a> {
    fn of(input: &'a Value) -> Answers<'a> {
        match (opt(input, "conversationId"), opt(input, "answers")) {
            (Some(_), _) => Answers::Conversation,
            (None, Some(message)) => Answers::Message(message),
            (None, None) => Answers::Nobody,
        }
    }
}

async fn destination_of(ctx: &Ctx, db: &Db, place: &Place, contact: &ContactInfo, channel: &str, account: Option<&Row>, conversation: Option<&Row>, answers: Answers<'_>) -> Result<Option<String>, Error> {
    if is_phone_channel(channel) || channel == "email" {
        let own = if channel == "email" { "email" } else { "phone" };
        return Ok(wrote_from(ctx, db, place, contact, channel, conversation, answers).await?.or_else(|| contact.get(own).and_then(Value::as_str).map(str::to_owned)));
    }
    let Some(account) = account else { return Ok(None) };
    let contact_id = contact.get("id").map(str_of).unwrap_or_default();
    let answers_nobody = channel == "live-chat" && matches!(answers, Answers::Nobody);
    let answered = if let Answers::Message(id) = answers { Some(id) } else { None };
    if channel == "live-chat" {
        if let Some(conversation) = conversation {
            let writer = one_of(
                db,
                "SELECT m.from_address FROM messages m
         LEFT JOIN channel_handles h ON h.sub_account_id = m.sub_account_id AND h.account_id = m.account_id AND h.channel_account_id = m.channel_account_id
                                    AND h.handle = m.from_address
        WHERE m.sub_account_id = $1 AND m.account_id = $2 AND CASE WHEN $7::uuid IS NULL THEN m.conversation_id = $3 ELSE m.id = $7 END AND m.channel_account_id = $4 AND m.contact_id = $5
          AND m.direction = 'inbound' AND m.deleted_at IS NULL AND m.from_address IS NOT NULL
          AND NOT ($6 AND coalesce(h.typed_known OR h.contact_id <> m.contact_id, false))
        ORDER BY coalesce(h.verified AND h.contact_id = m.contact_id, false) DESC, m.at DESC, m.id DESC LIMIT 1",
                &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(conversation)), p(id_of(account)), p(contact_id.as_str()), p(answers_nobody), p(answered)],
            )
            .await?;
            if let Some(writer) = writer {
                return Ok(Some(s(&writer, "from_address")));
            }
        }
    }
    if channel != "live-chat" {
        let writer = one_of(
            db,
            "SELECT m.from_address FROM messages m
             JOIN channel_handles h ON h.sub_account_id = m.sub_account_id AND h.account_id = m.account_id AND h.channel_account_id = m.channel_account_id AND h.handle = m.from_address AND h.contact_id = m.contact_id
            WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.contact_id = $3 AND m.channel_account_id = $4 AND m.direction = 'inbound' AND m.kind = 'message' AND m.social_comment IS NULL
              AND m.deleted_at IS NULL AND NOT h.typed_known
            ORDER BY coalesce(m.id = $6::uuid, false) DESC, coalesce(m.conversation_id = $5::uuid, false) DESC, m.at DESC, m.id DESC LIMIT 1",
            &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(contact_id.as_str()), p(id_of(account)), p(conversation.map(id_of)), p(answered)],
        )
        .await?;
        if let Some(writer) = writer {
            return Ok(Some(s(&writer, "from_address")));
        }
    }
    let handle = one_of(
        db,
        "SELECT handle FROM channel_handles WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND contact_id = $4 AND NOT typed_known ORDER BY verified DESC, created_at DESC LIMIT 1",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(account)), p(contact_id.as_str())],
    )
    .await?;
    if let Some(handle) = handle {
        return Ok(Some(s(&handle, "handle")));
    }
    if let Some(conversation) = conversation.filter(|_| channel != "live-chat" || matches!(answers, Answers::Conversation)) {
        let inbound = last_inbound(db, place, &id_of(conversation), &id_of(account)).await?;
        if let Some(from) = inbound.and_then(|i| text(&i, "from_address")).filter(|f| !f.is_empty()) {
            return Ok(Some(from));
        }
    }
    Ok(None)
}

async fn proven_reader(ctx: &Ctx, db: &Db, place: &Place, input: &Value, contact: &ContactInfo, account: Option<&Row>, conversation: Option<&Row>) -> Result<bool, Error> {
    let to = match opt(input, "to") {
        Some(to) => Some(to.to_owned()),
        None => destination_of(ctx, db, place, contact, "live-chat", account, conversation, Answers::of(input)).await?,
    };
    let contact_id = contact.get("id").map(str_of).unwrap_or_default();
    let wrote = one_of(
        db,
        "SELECT id FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND channel_account_id = $4 AND from_address = $5 AND direction = 'inbound' AND kind = 'message' AND deleted_at IS NULL
       ORDER BY at DESC, id DESC LIMIT 1",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(contact_id.as_str()), p(account.map(id_of)), p(to)],
    )
    .await?;
    let Some(wrote) = wrote else { return Ok(false) };
    let asked = call_tool(ctx, VERIFY_NEEDED, json!({ "contactId": contact_id, "messageId": id_of(&wrote) }), None).await?;
    Ok(matches!(asked, madops_base::context::CallResult::Ok { data, .. } if data["needed"] == false))
}

async fn reply_subject(ctx: &Ctx, db: &Db, place: &Place, conversation_id: &str, someone_else: Option<&str>) -> Result<Option<String>, Error> {
    let mut params = vec![p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(conversation_id), p(someone_else)];
    let sight = message_sight_sql(ctx, place, &mut params).await?;
    let last = one_of(
        db,
        &format!(
            "SELECT m.subject FROM messages m WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.conversation_id = $3 AND m.channel = 'email' AND m.kind = 'message'
       AND m.deleted_at IS NULL AND CASE WHEN $4::text IS NULL THEN btrim(coalesce(m.subject, '')) <> '' ELSE {OTHER_SIDE} = lower($4) END AND {sight}
       ORDER BY btrim(coalesce(m.subject, '')) = '', m.at DESC, m.id DESC LIMIT 1"
        ),
        &params,
    )
    .await?;
    let Some(last) = last else { return Ok(None) };
    let subject = trim(&s(&last, "subject")).to_owned();
    Ok(Some(if subject.to_lowercase().starts_with("re:") { subject } else { format!("Re: {subject}").trim_end().to_owned() }))
}

pub async fn first_text(db: &Db, place: &Place, account_id: &str, contact_id: &str, to: Option<&str>) -> Result<bool, Error> {
    let earlier = one_of(
        db,
        "SELECT id FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND channel_account_id = $4 AND direction = 'outbound' AND kind = 'message'
       AND status NOT IN ('blocked', 'failed', 'undelivered') AND ($5::text IS NULL OR $5 = ANY(to_addresses)) LIMIT 1",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(contact_id), p(account_id), p(to.map(str::to_owned))],
    )
    .await?;
    Ok(earlier.is_none())
}

fn missing(channel: &str, contact: &ContactInfo) -> String {
    if is_phone_channel(channel) {
        return format!("{} has no phone for {}.", name_of(contact), if channel == "whatsapp" { "WhatsApp" } else { "SMS" });
    }
    if channel == "email" {
        return format!("{} has no email address.", name_of(contact));
    }
    format!("{} has not written to this {} account, so there is no one to reply to on it.", name_of(contact), network_name(channel).unwrap_or(channel))
}

async fn last_written(db: &Db, place: &Place, contact_id: &str, channel_account_id: &str, direct_only: bool, to: Option<&str>, identity: Option<&str>) -> Result<Option<Row>, Error> {
    one_of(
        db,
        "SELECT * FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND channel_account_id = $4 AND direction = 'inbound' AND deleted_at IS NULL
         AND (NOT $5::boolean OR (social_comment IS NULL AND kind = 'message'))
         AND ($6::text[] IS NULL OR from_address = ANY ($6::text[]) OR left(coalesce(from_address, ''), 1) <> '+')
         AND ($7::text IS NULL OR from_address IS NOT DISTINCT FROM $7 OR NOT EXISTS (SELECT 1 FROM channel_handles o
              WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.channel_account_id = $4 AND o.contact_id = $3 AND o.handle = messages.from_address))
       ORDER BY at DESC, created_at DESC, id DESC LIMIT 1",
        &[
            p(place.sub_account_id.as_str()),
            p(place.account_id.as_str()),
            p(contact_id),
            p(channel_account_id),
            p(direct_only),
            to.map_or(Param::Null, |to| arr(&whatsapp_forms(to))),
            p(identity),
        ],
    )
    .await
}

fn by_hand(ctx: &Ctx, bulk_job_id: Option<&str>) -> bool {
    ctx.tenant.principal.kind == PrincipalKind::User && ctx.surface.as_str() == "web" && !ctx.not_by_a_person() && ctx.via.is_empty() && bulk_job_id.is_none()
}

fn hours_text(hours: f64) -> String {
    js_number(hours)
}

async fn last_direct(db: &Db, place: &Place, account: &Row, contact_id: &str, to: Option<&str>) -> Result<Option<Row>, Error> {
    let channel = s(account, "channel");
    let direct_only = rules_of(&channel).is_some_and(|r| r.private_reply_hours.is_some());
    last_written(db, place, contact_id, &id_of(account), direct_only, to.filter(|t| channel == "whatsapp" && is_e164(t)), to.filter(|_| !matches!(channel.as_str(), "whatsapp" | "live-chat"))).await
}

fn open_until(rules: &ChannelRules, last: &Row, by_hand: bool) -> Option<i64> {
    let window = rules.reply_window_hours?;
    let hours = if by_hand { rules.human_reply_hours.unwrap_or(window) } else { window };
    Some(crate::util::ms(last, "at").unwrap_or(0) + (hours * HOUR) as i64)
}

pub async fn replies_of(ctx: &Ctx, db: &Db, place: &Place, conversation: &Row, now: i64) -> Result<Vec<Value>, Error> {
    let contact_id = s(conversation, "contact_id");
    let accounts = rows_of(
        db,
        "SELECT * FROM channel_accounts a WHERE a.sub_account_id = $1 AND a.account_id = $2 AND a.channel <> 'email' AND a.deleted_at IS NULL
         AND EXISTS (SELECT 1 FROM messages m WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.contact_id = $3 AND m.channel_account_id = a.id AND m.direction = 'inbound' AND m.deleted_at IS NULL)
       ORDER BY a.created_at, a.id",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(contact_id.as_str())],
    )
    .await?;
    let mut out = Vec::new();
    for account in &accounts {
        let channel = s(account, "channel");
        let rules = rules_of(&channel);
        let to = if !matches!(channel.as_str(), "live-chat" | "sms") {
            match reach_of(ctx, &Map::from_iter([("id".to_owned(), json!(contact_id))]), false).await {
                Ok(contact) => destination_of(ctx, db, place, &contact, &channel, Some(account), Some(conversation), Answers::Conversation).await?,
                Err(error) if error.as_tool().is_some_and(|e| e.code == ErrorCode::NotFound) => None,
                Err(error) => return Err(error),
            }
        } else {
            None
        };
        let last = last_direct(db, place, account, &contact_id, to.as_deref()).await?;
        let comment = if rules.is_some_and(|r| r.private_reply_hours.is_some()) {
            one_of(
                db,
                "SELECT * FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id = $3 AND channel_account_id = $4 AND direction = 'inbound'
           AND social_comment IS NOT NULL AND deleted_at IS NULL AND coalesce(social_comment ->> 'privateReplyId', '') = '' ORDER BY at DESC, id DESC LIMIT 1",
                &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(conversation)), p(id_of(account))],
            )
            .await?
        } else {
            None
        };
        out.push(json!({
            "channelAccountId": id_of(account),
            "channel": channel,
            "wroteAt": last.as_ref().and_then(|l| iso_at(l, "at")),
            "openUntil": last.as_ref().zip(rules).and_then(|(l, r)| open_until(r, l, by_hand(ctx, None))).map(iso_ms),
            "reactions": crate::tools::reactions::offered(ctx, db, place, account, &contact_id, to.as_deref()).await?,
            "privateReplyTo": comment.filter(|c| private_reply_in_time(Some("private"), None, &channel, Some(c), now).is_ok()).map(|c| id_of(&c)),
        }));
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
async fn check_window(ctx: &Ctx, db: &Db, place: &Place, input: &Value, channel: &str, account: &Row, contact_id: &str, now: i64, to: Option<&str>) -> Result<Option<String>, Error> {
    let Some(rules) = rules_of(channel) else { return Ok(None) };
    if rules.reply_window_hours.is_none() && !(rules.person_writes_first && rules.write_first.is_some()) {
        return Ok(None);
    }
    let comments = rules.private_reply_hours;
    if comments.is_some() && input.get("reply").is_some_and(|r| !r.is_null()) {
        return Ok(None);
    }
    let last = last_direct(db, place, account, contact_id, to).await?;
    let by_comment = comments.map_or_else(String::new, |c| format!(" A comment of theirs can be answered on its post, or once in private within {} days of it.", hours_text(c / 24.0)));
    if last.is_none() && rules.person_writes_first {
        if let Some(write_first) = &rules.write_first {
            return Err(invalid("channelAccountId", format!("{write_first}{by_comment}")).into());
        }
    }
    let Some(window) = rules.reply_window_hours else { return Ok(None) };
    let open = |by_hand: bool| last.as_ref().and_then(|l| open_until(rules, l, by_hand)).is_some_and(|until| now <= until);
    if open(false) {
        return Ok(None);
    }
    let since = if last.is_some() { format!("more than {} hours ago", hours_text(window)) } else { "never".to_owned() };
    if channel == "whatsapp" {
        if input.get("templateId").is_some_and(|t| !t.is_null()) {
            return Ok(None);
        }
        let approved = rows_of(
            db,
            "SELECT name FROM whatsapp_templates WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND status = 'approved' AND deleted_at IS NULL ORDER BY name LIMIT 10",
            &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(account))],
        )
        .await?;
        let offer = if approved.is_empty() {
            " Send an approved template instead; none is approved yet.".to_owned()
        } else {
            format!(" Choose the approved template that goes instead: {}.", approved.iter().map(|t| s(t, "name")).collect::<Vec<_>>().join(", "))
        };
        return Err(invalid("channelAccountId", format!("WhatsApp's 24-hour window is closed: the person last wrote {since}.{offer}")).into());
    }
    if let Some(human) = rules.human_reply_hours {
        if open(true) {
            if !by_hand(ctx, opt(input, "bulkJobId")) {
                return Err(invalid(
                    "channelAccountId",
                    format!(
                        "{}'s {}-hour reply window is closed. After {} hours only a person replying in the app may answer, for up to {} days.{by_comment}",
                        rules.name,
                        hours_text(window),
                        hours_text(window),
                        hours_text(human / 24.0)
                    ),
                )
                .into());
            }
            return Ok(Some("HUMAN_AGENT".to_owned()));
        }
    }
    let longest = rules.human_reply_hours.unwrap_or(window);
    let ago = if last.is_some() {
        format!(
            "more than {} ago",
            if longest % 24.0 == 0.0 && longest > 24.0 { format!("{} days", hours_text(longest / 24.0)) } else { format!("{} hours", hours_text(longest)) }
        )
    } else {
        "never".to_owned()
    };
    Err(invalid("channelAccountId", format!("{}'s reply window is closed: the person last wrote {ago}.{by_comment}", rules.name)).into())
}

pub async fn answer_refused(ctx: &Ctx, db: &Db, place: &Place, account: &Row, contact_id: &str, to: &str) -> Result<Option<Error>, Error> {
    let channel = s(account, "channel");
    if s(account, "status") != "healthy" && !restriction_over(account, deps_of(ctx)?.now()) {
        return Ok(Some(invalid("channelAccountId", format!("{} cannot send now. Look at it in Settings, or reconnect it.", s(account, "name"))).setup_problem().into()));
    }
    if channel == "whatsapp" && !is_e164(to) {
        return Ok(Some(invalid("to", "WhatsApp has not given this person's number yet.").into()));
    }
    match check_window(ctx, db, place, &json!({}), &channel, account, contact_id, deps_of(ctx)?.now(), Some(to)).await {
        Ok(_) => {}
        Err(error @ Error::Tool(_)) => return Ok(Some(error)),
        Err(error) => return Err(error),
    }
    let destination = destination_for(&channel, to);
    let mut asked = vec![(contact_id.to_owned(), Some(&destination))];
    if destination.get("handle").is_some() {
        let writer = holders_of(ctx, db, place, Some(&id_of(account)), to).await?;
        if writer.is_empty() {
            return Ok(Some(invalid("to", "Nobody can tell any more whether this person wants to hear from you.").into()));
        }
        if !writer.iter().any(|id| id == contact_id) {
            asked[0].1 = None;
            asked.extend(writer.into_iter().map(|id| (id, Some(&destination))));
        }
    } else if !is_own_address(&reach_of(ctx, &Map::from_iter([("id".to_owned(), json!(contact_id))]), false).await?, to) {
        return Ok(Some(invalid("to", "This came from a number that isn't on this Contact.").into()));
    }
    for (id, there) in &asked {
        let decision = consent_for(ctx, Some(SentTo { id, trashed: false }), *there, &channel, DEFAULT_PURPOSE).await?;
        if !decision.allowed {
            return Ok(Some(invalid("to", without_addresses(&decision.message, &[Some(to)])).into()));
        }
    }
    Ok(None)
}

pub async fn hold_answer(ctx: &Ctx, db: &Db, place: &Place, account: Option<&Row>, contact_id: &str, to: &str) -> Result<(), Error> {
    hold_outside_send_limit(ctx, &[], Some(contact_id)).await?;
    let Some(account) = account else { return Ok(()) };
    match handle_of(db, place, &id_of(account), to).await?.filter(|holder| holder != contact_id) {
        Some(holder) => hold_outside_send_limit(ctx, &[], Some(&holder)).await,
        None => Ok(()),
    }
}

async fn answered_comment(db: &Db, place: &Place, account: Option<&Row>, conversation: Option<&Row>, comment_id: Option<&str>) -> Result<Row, Error> {
    let comment = match (account, conversation) {
        (Some(account), Some(conversation)) => {
            one_of(
                db,
                "SELECT * FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id = $3 AND channel_account_id = $4 AND direction = 'inbound'
           AND social_comment IS NOT NULL AND deleted_at IS NULL AND ($5::uuid IS NULL OR id = $5) ORDER BY at DESC, id DESC LIMIT 1",
                &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(conversation)), p(id_of(account)), p(comment_id)],
            )
            .await?
        }
        _ => None,
    };
    comment.ok_or_else(|| invalid("reply", "There is no comment here to reply to: a public or private reply answers a comment, in its conversation.").into())
}

fn one_private_reply(reply: Option<&str>, comment: Option<&Row>) -> Result<(), Error> {
    let Some(comment) = comment.filter(|_| reply == Some("private")) else { return Ok(()) };
    if get(comment, "social_comment").get("privateReplyId").is_some_and(madops_base::js::truthy) {
        return Err(invalid("reply", "This comment already has its one private reply.").into());
    }
    Ok(())
}

fn private_reply_in_time(reply: Option<&str>, scheduled_at: Option<&str>, channel: &str, comment: Option<&Row>, now: i64) -> Result<(), Error> {
    let rules = rules_of(channel);
    let (Some(comment), Some(rules)) = (comment.filter(|_| reply == Some("private")), rules) else { return Ok(()) };
    let Some(hours) = rules.private_reply_hours else { return Ok(()) };
    let goes = scheduled_at.and_then(parse_instant_ms).unwrap_or(now);
    if (goes - crate::util::ms(comment, "at").unwrap_or(0)) as f64 > hours * HOUR {
        let when = if scheduled_at.is_none() { "" } else { " by the time it goes" };
        return Err(invalid(
            "reply",
            format!("{} takes a comment's private reply only within {} days of the comment, and this one is older{when}; answer it on its post instead.", rules.name, hours_text(hours / 24.0)),
        )
        .into());
    }
    Ok(())
}

pub fn bytes_of(value: &Value) -> Option<Vec<u8>> {
    match value {
        Value::Object(o) if o.get("type").and_then(Value::as_str) == Some("Buffer") => {
            Some(o.get("data").and_then(Value::as_array).map_or_else(Vec::new, |d| d.iter().filter_map(Value::as_u64).map(|b| b as u8).collect()))
        }
        _ => None,
    }
}

async fn attachments_for(db: &Db, place: &Place, ids: &[String], conversation_id: Option<&str>, channel: &str) -> Result<Vec<Row>, Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let unique: Vec<String> = ids.iter().fold(Vec::new(), |mut all, id| {
        if !all.contains(id) {
            all.push(id.clone());
        }
        all
    });
    let found = rows_of(
        db,
        "SELECT * FROM message_attachments WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND deleted_at IS NULL FOR UPDATE",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), arr(&unique)],
    )
    .await?;
    let mut out = Vec::new();
    for (i, id) in ids.iter().enumerate() {
        let row = found.iter().find(|f| &id_of(f) == id);
        let Some(row) = row.filter(|r| conversation_id.is_none_or(|c| get(r, "conversation_id") == &json!(c))) else { return Err(not_found().into()) };
        if !get(row, "message_id").is_null() {
            return Err(invalid(format!("attachmentIds.{i}"), format!("{} was already sent; upload it again.", s(row, "file_name"))).into());
        }
        if madops_base::js::truthy(get(row, "blocked")) {
            return Err(invalid(format!("attachmentIds.{i}"), format!("{} was blocked by the scan and cannot be sent.", s(row, "file_name"))).into());
        }
        if let Some(problem) = media_problem(channel, &s(row, "content_type"), crate::util::num(row, "size_bytes")) {
            return Err(invalid("attachmentIds", problem).into());
        }
        out.push(row.clone());
    }
    Ok(out)
}

async fn library_files(ctx: &Ctx, ids: &[String], channel: &str) -> Result<Vec<LibraryFile>, Error> {
    let mut out = Vec::new();
    for (i, id) in ids.iter().enumerate() {
        let path = format!("mediaFileIds.{i}");
        let check_path = path.clone();
        let channel_name = channel.to_owned();
        let file = library_file(ctx, id, &path, &move |content_type: &str, size: usize| {
            if size > MOST_FILE_BYTES {
                return Err(invalid(check_path.as_str(), "The file is over 50 MB, the most any Channel takes.").setup_problem().into());
            }
            if let Some(problem) = media_problem(&channel_name, content_type, size as f64) {
                return Err(invalid(check_path.as_str(), problem).setup_problem().into());
            }
            Ok(())
        })
        .await?;
        if signature_scan(&file.content, &file.file_name) == "infected" {
            return Err(invalid(path, format!("{} was blocked by the scan and cannot be sent.", file.file_name)).setup_problem().into());
        }
        out.push(file);
    }
    Ok(out)
}

fn made_files(input: &Value, channel: &str) -> Result<Vec<LibraryFile>, Error> {
    let mut out = Vec::new();
    for (i, file) in input.get("attachments").and_then(Value::as_array).into_iter().flatten().enumerate() {
        let content = madops_base::js::node_base64(opt(file, "contentBase64").unwrap_or_default());
        let content_type = opt(file, "contentType").unwrap_or_default().to_owned();
        if let Some(problem) = media_problem(channel, &content_type, content.len() as f64) {
            return Err(invalid(format!("attachments.{i}"), problem).into());
        }
        let source = file.get("source").map(|from| (opt(from, "kind").unwrap_or_default().to_owned(), opt(from, "id").unwrap_or_default().to_owned()));
        out.push(LibraryFile { file_name: opt(file, "fileName").unwrap_or_default().to_owned(), content_type, content, source });
    }
    Ok(out)
}

fn actor_of(ctx: &Ctx) -> (String, String) {
    (ctx.tenant.principal.kind.as_str().to_owned(), ctx.tenant.principal.id.clone())
}

async fn attach_library(ctx: &Ctx, db: &Db, place: &Place, conversation_id: &str, list: &[LibraryFile]) -> Result<Vec<Row>, Error> {
    let (kind, actor) = actor_of(ctx);
    let mut out = Vec::new();
    for file in list {
        let row = one_of(
            db,
            "INSERT INTO message_attachments (sub_account_id, account_id, id, conversation_id, file_name, content_type, size_bytes, content, blocked, uploaded_by_kind, uploaded_by_id)
       VALUES ($1, $2, $3, $4, $5, $6, $7, $8, false, $9, $10) RETURNING *",
            &[
                p(place.sub_account_id.as_str()),
                p(place.account_id.as_str()),
                p(new_id()),
                p(conversation_id),
                p(file.file_name.as_str()),
                p(file.content_type.as_str()),
                p(file.content.len() as i64),
                Param::bytea(&file.content),
                p(kind.as_str()),
                p(actor.as_str()),
            ],
        )
        .await?
        .ok_or_else(|| Error::other("a new attachment came back empty"))?;
        out.push(row);
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
async fn file_attachments(ctx: &Ctx, deps: &Deps, db: &Db, place: &Place, list: &[Row], message_id: &str, contact_id: &str, made: &HashMap<String, FileSource>) -> Result<(), Error> {
    for row in list {
        let content = bytes_of(get(row, "content"));
        let filed = match content {
            Some(content) if !madops_base::js::truthy(get(row, "blocked")) => {
                let (kind, actor) = actor_of(ctx);
                let files = deps.files()?;
                let name = s(row, "file_name");
                let content_type = s(row, "content_type");
                let source = made.get(&id_of(row)).and_then(Option::as_ref);
                Some(
                    add_record_file(
                        db,
                        place,
                        files.as_ref(),
                        RecordFile { record_id: contact_id, name: &name, content_type: &content_type, content: &content, owner: source.map(|(kind, id)| (&kind[..], &id[..])), created_by: CreatedBy { kind, id: actor } },
                    )
                    .await?,
                )
            }
            _ => None,
        };
        let mut set = Map::new();
        set.insert("message_id".into(), json!(message_id));
        set.insert("file_id".into(), filed.map_or_else(|| get(row, "file_id").clone(), |f| json!(f.id)));
        let after = update_object(db, place, &ATTACHMENT, &id_of(row), &set).await?;
        log_object(ctx, &ATTACHMENT, if made.contains_key(&id_of(row)) { None } else { Some(row) }, &after);
    }
    Ok(())
}

async fn touch_conversation(db: &Db, place: &Place, conversation: &Row, message: &Row, set: Map<String, Value>) -> Result<Row, Error> {
    let mut all = Map::new();
    all.insert("last_message_id".into(), json!(id_of(message)));
    all.insert("last_activity_at".into(), iso_at(message, "at").map_or(Value::Null, Value::String));
    all.insert("channel".into(), get(message, "channel").clone());
    all.insert("channel_account_id".into(), get(message, "channel_account_id").clone());
    for (k, v) in set {
        all.insert(k, v);
    }
    update_object(db, place, &CONVERSATION, &id_of(conversation), &all).await
}

#[derive(Clone, Debug)]
struct Going {
    status: &'static str,
    detail: Option<String>,
    reason: Option<String>,
    body: String,
    due_at: Option<String>,
    deferred: bool,
}

struct GoingAsk<'a> {
    account: Option<&'a Row>,
    channel: &'a str,
    to: &'a str,
    contact_id: SentTo<'a>,
    reach: &'a ContactInfo,
    named: bool,
    purpose: &'a str,
    replies: bool,
    body: String,
    files: usize,
    scheduled_at: Option<&'a str>,
    refused: Option<&'a str>,
    hold: Option<&'a mut Option<HeldReservation>>,
    changed_number: Option<String>,
    lang: Option<&'a str>,
    shown: &'a (dyn Fn(&str) -> String + Sync),
}

async fn hold_whole(ctx: &Ctx, held: &mut Option<HeldReservation>, account: &Row, channel: &str, body: &str, files: usize, to: &str) -> Result<(), Error> {
    let Some(whole) = wallet_item(Some(channel), body, files, Some(to), None, get(account, "address").as_str()) else { return Ok(()) };
    if matches!(held, Some(HeldReservation::Reserved { item, units, .. }) if *item == whole.0 && *units >= whole.1) {
        return Ok(());
    }
    if let Some(held) = reserved(held.as_ref()) {
        usage_of(ctx, format!("conversations:unsent:{}", held.0), held)?;
    }
    *held = ctx.services.reserve(reserve_of(whole)).await?;
    refused_reason(held.as_ref(), Some(account)).map_or(Ok(()), |reason| Err(wait_for_wallet(&reason)))
}

async fn going_out(ctx: &Ctx, db: &Db, place: &Place, g: GoingAsk<'_>) -> Result<Going, Error> {
    let account = g.account;
    let channel = g.channel;
    let to = g.to;
    let mut status: &'static str = if g.scheduled_at.is_none() { "queued" } else { "scheduled" };
    let mut detail: Option<String> = g.scheduled_at.map(|at| format!("Scheduled for {at}; consent, the Wallet and the Send limit are checked when it goes."));
    let mut reason: Option<String> = None;
    let now = deps_of(ctx)?.now();
    let mut body = g.body.clone();
    if let Some(account) = account.filter(|a| s(a, "status") == "failing" && !restriction_over(a, now)) {
        status = "blocked";
        let why = text(account, "status_reason").unwrap_or_else(|| "its provider reported a problem".to_owned());
        detail = Some(format!("Not sent: {} is failing: {why}", s(account, "name")));
        reason = Some("account-failing".to_owned());
    } else if let Some(refused) = g.refused {
        status = "blocked";
        detail = Some(wallet_not_sent(refused, None));
        reason = Some(wallet_stop(refused).to_owned());
    }
    if status == "queued" {
        let destination = destination_for(channel, to);
        let own = is_own_address(g.reach, to) || (!g.named && channel != "email" && destination.get("handle").is_none());
        let decision = consent_for(ctx, if own { Some(g.contact_id) } else { None }, Some(&destination), channel, g.purpose).await?;
        if !decision.allowed {
            status = "blocked";
            let first = if decision.message.is_empty() { "Not sent: the consent check stopped it.".to_owned() } else { decision.message.clone() };
            detail = Some([Some(first), decision.fix.clone().filter(|f| !f.is_empty())].into_iter().flatten().collect::<Vec<_>>().join(" "));
            reason = Some("consent".to_owned());
        }
    }
    let texting_account = account.filter(|a| s(a, "channel") == "sms" && (channel == "sms" || channel == "mms"));
    if status != "blocked" {
        if let Some(account) = texting_account {
            let mms = wallet_item(Some(channel), &body, g.files, Some(to), None, None).is_some_and(|(item, _)| item.starts_with("mms.out"));
            let mut ask = json!({ "body": body, "contactId": g.contact_id, "channelAccountId": id_of(account), "to": to, "replies": g.replies, "mms": mms });
            if let Some(lang) = g.lang {
                ask["lang"] = json!(lang);
            }
            let mut verdict = sms_verdict(ctx, ask.clone()).await?;
            let footer = verdict.footer.as_ref().filter(|footer| !body.ends_with(footer.as_str()));
            let whole = match footer {
                Some(footer) if first_text(db, place, &id_of(account), g.contact_id.id, Some(to)).await? => with_footer(&body, Some(footer)),
                _ => body.clone(),
            };
            let clear = verdict.refuse.is_none() && verdict.stop.is_none();
            if let Some(held) = g.hold.filter(|_| clear) {
                hold_whole(ctx, held, account, channel, &whole, g.files, to).await?;
            }
            if clear && verdict.lookup.as_deref() == Some("needed") && look_up_phone(ctx, g.contact_id.id, to).await? {
                verdict = sms_verdict(ctx, ask).await?;
            }
            if let Some(refuse) = &verdict.refuse {
                return Err(invalid("to", (g.shown)(refuse)).into());
            }
            if let Some(stop) = &verdict.stop {
                status = "blocked";
                detail = stop.get("reason").map(str_of);
                reason = Some(TEXTING_HELD.to_owned());
                ctx.activity.event(BusinessEventInput::new("needs-attention.raised", json_map(stop.get("attention").cloned().unwrap_or(Value::Null))));
            } else {
                body = whole;
            }
        }
    }
    let due_at = g.scheduled_at.map(str::to_owned);
    if status != "blocked" {
        if let Some(changed) = &g.changed_number {
            detail = Some(match detail {
                None => changed.clone(),
                Some(d) => format!("{changed} {d}"),
            });
        }
    }
    if status != "blocked" && (channel == "mms" || channel == "sms") && g.files > 0 && mms_as_link(to) {
        detail = Some(match detail {
            None => SENT_AS_LINK.to_owned(),
            Some(d) => format!("{SENT_AS_LINK} {d}"),
        });
    }
    Ok(Going { status, detail, reason, body, due_at, deferred: false })
}

#[derive(Clone)]
struct TemplateSent {
    name: String,
    language: String,
    variables: Map<String, Value>,
}

struct QueueAsk<'a> {
    message: &'a Row,
    channel: &'a str,
    account: Option<&'a Row>,
    to: &'a str,
    contact_id: &'a str,
    purpose: &'a str,
    going: &'a Going,
    now: i64,
    reservation: Option<&'a HeldReservation>,
    files: usize,
    attachment_ids: &'a [String],
    template: Option<TemplateSent>,
    tag: Option<String>,
    reply: Option<String>,
    again: bool,
}

fn reserved(held: Option<&HeldReservation>) -> Option<(&str, &str)> {
    match held {
        Some(HeldReservation::Reserved { id, item, .. }) => Some((id.as_str(), item.as_str())),
        _ => None,
    }
}

fn usage_of(ctx: &Ctx, key: String, held: (&str, &str)) -> Result<(), Error> {
    record_usage(&ctx.activity, &json!({ "key": key, "item": held.1, "quantity": 0, "reservationId": held.0 }), UsageWhere::default())
}

async fn queue_out(ctx: &Ctx, db: &Db, place: &Place, q: QueueAsk<'_>) -> Result<(), Error> {
    let actor = &ctx.tenant.principal;
    let again = if q.again {
        " ON CONFLICT (sub_account_id, account_id, message_id) DO UPDATE SET ref = EXCLUDED.ref, state = 'pending', due_at = EXCLUDED.due_at, principal_kind = EXCLUDED.principal_kind,
         principal_id = EXCLUDED.principal_id, on_behalf_of = EXCLUDED.on_behalf_of, started_with = EXCLUDED.started_with, claimed_at = NULL, settled_at = NULL, outcome = NULL, created_at = now()"
    } else {
        ""
    };
    let message_id = id_of(q.message);
    let due = q.going.due_at.clone().unwrap_or_else(|| iso_ms(q.now));
    db.execute(
        &format!(
            "INSERT INTO message_dispatches (sub_account_id, account_id, message_id, ref, due_at, principal_kind, principal_id, on_behalf_of, started_with)
       VALUES ($1, $2, $3, $8, $4, $5, $6, $7, $9){again}"
        ),
        &[
            p(place.sub_account_id.as_str()),
            p(place.account_id.as_str()),
            p(message_id.as_str()),
            p(due.as_str()),
            p(actor.kind.as_str()),
            p(actor.id.as_str()),
            p(actor.on_behalf_of.clone()),
            p(message_id.as_str()),
            p(ctx.listed_as.as_str()),
        ],
    )
    .await?;
    if q.going.deferred {
        if let Some(held) = reserved(q.reservation) {
            usage_of(ctx, format!("conversations:deferred:{}", held.0), held)?;
        }
    }
    let channel = if q.channel.starts_with(APP_CHANNEL_PREFIX) {
        WEBHOOK_CHANNEL.to_owned()
    } else if q.channel == "sms" && q.files > 0 {
        "mms".to_owned()
    } else {
        q.channel.to_owned()
    };
    enqueue_send(
        db,
        &EnqueueSend {
            id: message_id.clone(),
            module: "conversations".to_owned(),
            channel,
            purpose: q.purpose.to_owned(),
            after_seconds: q.going.due_at.as_deref().and_then(parse_instant_ms).map(|due| (due - q.now) as f64 / 1000.0),
            reservation_id: reserved(q.reservation).filter(|_| !q.going.deferred).map(|r| r.0.to_owned()),
            sender: None,
            contact_id: Some(q.contact_id.to_owned()),
        },
    )
    .await?;
    let template = q.template.map_or(Value::Null, |t| {
        let variables: Map<String, Value> = t.variables.iter().map(|(name, value)| (name.clone(), json!(hide_secrets(&str_of(value))))).collect();
        json!({ "name": t.name, "language": t.language, "variables": variables })
    });
    ctx.activity.event(BusinessEventInput {
        record_kind: Some("contact".to_owned()),
        record_id: Some(q.contact_id.to_owned()),
        ..BusinessEventInput::new(
            "conversations.send.requested",
            json_map(json!({
                "ref": message_id,
                "messageId": message_id,
                "channel": q.channel,
                "channelAccountId": q.account.map(id_of),
                "to": q.to,
                "dueAt": due,
                "purpose": q.purpose,
                "attachmentIds": q.attachment_ids,
                "template": template,
                "tag": q.tag,
                "reply": q.reply,
            })),
        )
    });
    Ok(())
}

#[derive(Clone, Default)]
struct SentInput {
    code: Option<String>,
    subject: Option<String>,
    html: Option<String>,
    cc: Option<Vec<String>>,
    bcc: Option<Vec<String>>,
    scheduled_at: Option<String>,
    template_id: Option<String>,
    variables: Option<Value>,
    reply: Option<String>,
    attachment_ids: Vec<String>,
    still_due: Option<Value>,
    buttons: Option<Value>,
    ai: Option<Value>,
}

impl SentInput {
    fn of(input: &Value) -> Self {
        let list = |key: &str| input.get(key).filter(|v| v.is_array()).map(strings);
        Self {
            code: opt(input, "code").map(str::to_owned),
            subject: opt(input, "subject").map(str::to_owned),
            html: opt(input, "html").map(str::to_owned),
            cc: list("cc"),
            bcc: list("bcc"),
            scheduled_at: opt(input, "scheduledAt").map(str::to_owned),
            template_id: opt(input, "templateId").map(str::to_owned),
            variables: input.get("variables").filter(|v| !v.is_null()).cloned(),
            reply: opt(input, "reply").map(str::to_owned),
            attachment_ids: list("attachmentIds").unwrap_or_default(),
            still_due: input.get("stillDue").filter(|v| !v.is_null()).cloned(),
            buttons: input.get("buttons").filter(|v| !v.is_null()).cloned(),
            ai: input.get("ai").filter(|v| !v.is_null()).cloned(),
        }
    }
}

struct Sent<'a> {
    id: Option<String>,
    conversation: &'a Row,
    contact_id: &'a str,
    channel: &'a str,
    account: Option<&'a Row>,
    mailbox_id: Option<String>,
    from: Option<String>,
    to: &'a str,
    body: &'a str,
    input: SentInput,
    purpose: &'a str,
    status: &'a str,
    status_detail: Option<String>,
    status_reason: Option<String>,
    not_sent_to: Vec<Value>,
    reply_to: Option<String>,
    ticket_id: Option<String>,
    tag: Option<String>,
    bulk_job_id: Option<String>,
    in_reply_to: Option<Value>,
    author: Option<(String, String)>,
    sent_from_here: bool,
    sender_picked: bool,
}

fn asks_still_due(kind: PrincipalKind) -> bool {
    matches!(kind, PrincipalKind::System | PrincipalKind::Workflow)
}

async fn insert_sent(ctx: &Ctx, deps: &Deps, db: &Db, place: &Place, m: Sent<'_>) -> Result<Row, Error> {
    let kind = ctx.tenant.principal.kind;
    let reply_later = m.status == "scheduled" && m.bulk_job_id.is_none() && (is_the_team(kind.as_str()) || kind == PrincipalKind::ConnectedAssistant) && fills_in(ctx);
    let row = insert_message(
        db,
        place,
        &NewMessage {
            id: m.id.clone(),
            conversation_id: id_of(m.conversation),
            contact_id: m.contact_id.to_owned(),
            kind: "message".to_owned(),
            direction: "outbound".to_owned(),
            channel: m.channel.to_owned(),
            channel_account_id: m.account.map(id_of),
            from: m.from.clone(),
            to: vec![m.to.to_owned()],
            cc: m.input.cc.clone().unwrap_or_default(),
            bcc: m.input.bcc.clone().unwrap_or_default(),
            not_sent_to: m.not_sent_to.clone(),
            code: m.input.code.clone(),
            subject: m.input.subject.clone(),
            body: m.body.to_owned(),
            html: m.input.html.clone(),
            status: m.status.to_owned(),
            status_detail: m.status_detail.clone(),
            status_reason: m.status_reason.clone(),
            reply_to: m.reply_to.clone(),
            purpose: Some(m.purpose.to_owned()),
            at: Some(iso_ms(deps.now())),
            scheduled_for: m.input.scheduled_at.clone(),
            author: Some(m.author.clone().unwrap_or_else(|| actor_of(ctx))),
            written_by_ai: ctx.written_by_ai(),
            provider_tag: m.tag.clone(),
            ticket_id: m.ticket_id.clone(),
            template_id: m.input.template_id.clone(),
            variables: m.input.variables.clone(),
            attachment_ids: m.input.attachment_ids.clone(),
            reply_kind: m.input.reply.clone(),
            in_reply_to: m.in_reply_to.clone(),
            mailbox_id: m.mailbox_id.clone(),
            bulk_job_id: m.bulk_job_id.clone(),
            still_due: if asks_still_due(kind) { m.input.still_due.clone() } else { reply_later.then(|| json!({ "tool": SCHEDULED_DUE, "input": { "messageId": m.id } })) },
            sent_from_here: m.sent_from_here,
            sender_picked: m.sender_picked,
            ..NewMessage::default()
        },
        ctx.now(),
    )
    .await?
    .ok_or_else(|| Error::other("a new message came back empty"))?;
    let row_id = id_of(&row);
    if let Some(ai) = m.input.ai.as_ref().filter(|_| kind == PrincipalKind::LiveAiAgent) {
        let info = json!({
            "agent": { "id": ctx.tenant.principal.id, "name": ai["agent"]["name"], "version": ai["agent"]["version"] },
            "sources": ai["sources"],
            "tools": ai["tools"],
            "cost": ai["cost"],
        });
        db.execute(
            "UPDATE messages SET ai_info = $4::jsonb WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(row_id.as_str()), jp(&info)],
        )
        .await?;
    }
    if let Some(buttons) = m.input.buttons.as_ref().filter(|b| b.as_array().is_some_and(|a| !a.is_empty()) && m.channel == "live-chat") {
        db.execute(
            "UPDATE messages SET buttons = $4::jsonb WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(row_id.as_str()), jp(buttons)],
        )
        .await?;
    }
    if let Some(account) = m.account.filter(|_| m.channel == "live-chat" && m.status != "blocked") {
        db.execute(
            "UPDATE live_chat_visitors SET first_reply_at = $5, first_reply_by = $6
          WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND handle = $4 AND first_message_at IS NOT NULL AND first_reply_at IS NULL",
            &[
                p(place.sub_account_id.as_str()),
                p(place.account_id.as_str()),
                p(id_of(account)),
                p(m.to),
                p(iso_at(&row, "at")),
                p(if get(&row, "written_by_ai") == &Value::Bool(true) { "agent" } else { "person" }),
            ],
        )
        .await?;
    }
    Ok(row)
}

fn words_told(message: &Row) -> String {
    madops_base::shared::js::slice(&hide_secrets(&s(message, "body")), 0, Some(4000))
}

pub(super) fn whose(message: &Row, status: &str) -> Value {
    if get(message, "author_kind").is_null() {
        return json!({});
    }
    let by = json!({ "kind": s(message, "author_kind"), "id": s(message, "author_id") });
    if s(message, "status") == "scheduled" && ["sent", "delivered", "read"].contains(&status) {
        return json!({ "by": by, "body": words_told(message) });
    }
    json!({ "by": by })
}

#[allow(clippy::too_many_arguments)]
async fn finish(
    ctx: &Ctx,
    deps: &Deps,
    db: &Db,
    place: &Place,
    conversation: &Row,
    before: Option<&Row>,
    message: &Row,
    files: &[Row],
    contact_id: &str,
    ticket: Option<&TicketRow>,
    goes: bool,
    made: &HashMap<String, FileSource>,
) -> Result<(), Error> {
    file_attachments(ctx, deps, db, place, files, &id_of(message), contact_id, made).await?;
    let mut set = Map::new();
    if madops_base::js::truthy(get(conversation, "suggested_reply")) {
        set.insert("suggested_reply".into(), Value::Null);
        set.insert("suggested_at".into(), Value::Null);
        set.insert("suggested_after".into(), Value::Null);
    }
    let after = touch_conversation(db, place, conversation, message, set).await?;
    log_object(ctx, &CONVERSATION, before, &after);
    log_object(ctx, &MESSAGE, None, message);
    let at = iso_at(message, "at").unwrap_or_default();
    if let Some(ticket) = ticket.filter(|_| goes && answers_tickets(ctx.tenant.principal.kind, message)) {
        ticket_answered(ctx, db, place, ticket, &at).await?;
    }
    ctx.activity.event(BusinessEventInput {
        record_kind: Some("contact".to_owned()),
        record_id: Some(contact_id.to_owned()),
        ..BusinessEventInput::new(
            "conversations.message.sent",
            json_map(json!({
                "messageId": id_of(message),
                "conversationId": id_of(conversation),
                "contactId": contact_id,
                "channel": s(message, "channel"),
                "channelAccountId": get(message, "channel_account_id"),
                "status": s(message, "status"),
                "subject": hide_secrets_in(get(message, "subject")),
                "body": words_told(message),
                "attachments": files.len(),
                "at": at,
                "by": { "kind": ctx.tenant.principal.kind.as_str(), "id": ctx.tenant.principal.id },
            })),
        )
    });
    Ok(())
}

fn copies_went(cc: Option<&Vec<String>>, bcc: Option<&Vec<String>>, not_sent_to: &[Value]) -> (Option<Vec<String>>, Option<Vec<String>>) {
    let left = |role: &str, address: &str| {
        let normal = normalise_email(address).unwrap_or_else(|| address.to_owned());
        not_sent_to.iter().any(|n| n.get("role").and_then(Value::as_str) == Some(role) && n.get("address").and_then(Value::as_str) == Some(normal.as_str()))
    };
    (
        cc.map(|cc| cc.iter().filter(|a| !left("cc", a)).cloned().collect()),
        bcc.map(|bcc| bcc.iter().filter(|a| !left("bcc", a)).cloned().collect()),
    )
}

fn email_status(status: &str) -> &'static str {
    match status {
        "blocked" => "blocked",
        "held" => "scheduled",
        "sent" | "delivered" => "sent",
        _ => "queued",
    }
}

fn wait_for_wallet(reason: &str) -> Error {
    if reason == UNPRICED {
        return invalid("to", wallet_not_sent(reason, None)).into();
    }
    let capped = reason == "daily_cap" || reason == "monthly_cap";
    let mut error = ToolError::wallet_refused(reason, wallet_refused(reason, None));
    if capped {
        error.retry_after_seconds = Some(CAP_RETRY_SECONDS);
    }
    error.into()
}

fn refused_reason(held: Option<&HeldReservation>, account: Option<&Row>) -> Option<String> {
    match held {
        Some(HeldReservation::Refused { reason, .. }) if account.is_none_or(|a| get(a, "own_account") != &Value::Bool(true)) => Some(reason.clone()),
        _ => None,
    }
}

fn file_count(input: &Value) -> usize {
    input.get("attachmentIds").and_then(Value::as_array).map_or(0, Vec::len) + input.get("mediaFileIds").and_then(Value::as_array).map_or(0, Vec::len)
}

fn workflow_kind(kind: PrincipalKind) -> bool {
    kind == PrincipalKind::Workflow || kind == PrincipalKind::WorkflowAiStep
}

fn went_without(mut message: Value, without: Vec<String>) -> Value {
    if !without.is_empty() {
        message["without"] = json!(without);
    }
    message
}

async fn person_at(ctx: &Ctx, db: &Db, place: &Place, channel: &str, to: &str) -> Result<Option<String>, Error> {
    let mut typed = json!({ "to": to });
    if channel != "email" {
        read_phones(db, place, &mut typed, "to").await?;
    }
    let to = opt(&typed, "to").unwrap_or(to);
    if if channel == "email" { !is_email_shaped(to) } else { !is_e164(to) } {
        return Ok(None);
    }
    match held_sender(ctx, db, place, None, channel, to, None, None, None, true, false, false, false, false, None).await {
        Ok((found, _)) => Ok(Some(found.contact_id)),
        Err(error) if error.as_tool().is_some_and(|e| e.code == ErrorCode::NotFound) => Ok(None),
        Err(error) => Err(error),
    }
}

async fn send(mut input: Value, ctx: Ctx) -> Result<Value, Error> {
    let fallback = input.as_object_mut().and_then(|i| i.remove("fallbackTemplateId")).filter(|id| id.is_string());
    let Some(fallback) = fallback.filter(|_| opt(&input, "templateId").is_none()) else { return send_one(input, ctx, None).await };
    let mut after = input.clone();
    after["templateId"] = fallback;
    if after.get("draftIds").is_some() {
        after["draftIds"] = json!([]);
    }
    for (sent, keys) in [(&mut after, &["attachmentIds", "mediaFileIds", "buttons"][..]), (&mut input, &["variables"])] {
        sent.as_object_mut().map(|i| keys.iter().for_each(|key| drop(i.remove(*key))));
    }
    send_one(input, ctx, Some(after)).await
}

async fn send_one(input: Value, ctx: Ctx, after: Option<Value>) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = deps.now();
    let trashed = ctx.tenant.principal.kind == PrincipalKind::System && told_in_trash(input.get("stillDue"));
    let busy = "This conversation's Contact is being merged. Send the message again.";
    let (mut conversation, mut contact_id): (Option<Row>, String) = if let Some(conversation_id) = opt(&input, "conversationId") {
        let row = conversation_under_contact(&ctx, db, &place, conversation_id, busy).await?;
        let contact_id = s(&row, "contact_id");
        if opt(&input, "contactId").is_some_and(|c| c != contact_id) {
            return Err(invalid("contactId", "That conversation belongs to another Contact.").into());
        }
        (Some(row), contact_id)
    } else if let Some(contact_id) = opt(&input, "contactId") {
        hold_contact_to_send(&ctx, db, &place, contact_id).await?;
        if !trashed && !sees_contact(&ctx, db, &place, contact_id).await? {
            return Err(not_found().into());
        }
        (any_conversation_of(db, &place, contact_id, true, opt(&input, "answers").is_some()).await?, contact_id.to_owned())
    } else {
        return Err(invalid("contactId", "Name the Contact or the conversation to send to.").into());
    };
    if let Some(conversation) = &conversation {
        end_drafts(&ctx, db, &place, &id_of(conversation), &draft_ids(&input)).await?;
    }
    let Some(mut contact) = contact_in(&ctx, &contact_id, trashed).await? else { return Err(not_found().into()) };
    let mut reach = reach_of(&ctx, &contact, trashed).await?;
    let (about, about_id) = (contact.clone(), contact_id.clone());
    if workflow_kind(ctx.tenant.principal.kind)
        && let (Some(to), Some(channel @ ("sms" | "mms" | "whatsapp" | "email"))) = (opt(&input, "to"), opt(&input, "channel"))
        && !is_own_address(&reach, to)
        && let Some(theirs) = person_at(&ctx, db, &place, channel, to).await?.filter(|id| *id != contact_id)
    {
        conversation = any_conversation_of(db, &place, &theirs, true, false).await?;
        contact = contact_of(&ctx, &theirs).await?.ok_or_else(not_found)?;
        reach = reach_of(&ctx, &contact, false).await?;
        contact_id = theirs;
    }
    let hidden = hidden_addresses(&contact_sight(&ctx, &place).await?.hidden_fields);
    let as_user = opt(&input, "asUser");
    if let Some(as_user) = as_user {
        if ctx.tenant.principal.kind != PrincipalKind::System {
            return Err(ToolError::forbidden("Only the platform sends a message under another User.").into());
        }
        require_staff(db, &place, as_user, "asUser").await?;
    }
    let author = as_user.map(|id| ("user".to_owned(), id.to_owned()));
    let scheduled_at = opt(&input, "scheduledAt");
    if scheduled_at.and_then(parse_instant_ms).is_some_and(|at| at <= now) {
        return Err(invalid("scheduledAt", "The time to send must be in the future.").into());
    }
    let mut account: Option<Row> = None;
    if let Some(channel_account_id) = opt(&input, "channelAccountId") {
        match channel_account_row(db, &place, channel_account_id, false).await {
            Ok(row) => account = Some(row),
            Err(error) => {
                if error.as_tool().is_some_and(|e| e.code == ErrorCode::NotFound) {
                    calls_only(&ctx, channel_account_id).await?;
                }
                return Err(error);
            }
        }
    }
    let mut wanted: Option<String> = opt(&input, "channel").map(str::to_owned).or_else(|| account.as_ref().map(|a| s(a, "channel")));
    if wanted.is_none() && let Some(conversation) = &conversation {
        wanted = answer_channel(&ctx, db, &place, conversation, &reach).await?;
    }
    if account.is_none()
        && wanted.as_deref() == Some("sms")
        && let Some(from) = opt(&input, "from")
    {
        account = one_of(
            db,
            "SELECT * FROM channel_accounts WHERE sub_account_id = $1 AND account_id = $2 AND channel = 'sms' AND deleted_at IS NULL AND status <> 'disconnected'
             AND regexp_replace(address, '[^0-9]', '', 'g') = nullif(regexp_replace($3, '[^0-9]', '', 'g'), '') ORDER BY created_at LIMIT 1",
            &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(from)],
        )
        .await?;
    }
    let text_to = match opt(&input, "to") {
        Some(to) if is_e164(to) => Some(to.to_owned()),
        Some(to) => dialable_phone(to, Some(&phone_country(db, &place).await?)),
        None => wrote_from(&ctx, db, &place, &reach, "sms", conversation.as_ref(), Answers::of(&input)).await?.or_else(|| reach.get("phone").and_then(Value::as_str).map(str::to_owned)),
    };
    let replies = asks_reply(opt(&input, "purpose")) || input.get("replies") == Some(&Value::Bool(true));
    let mut changed_number: Option<String> = None;
    if account.is_none() && wanted.as_deref() != Some("email") {
        let sender = sender_for(&ctx, db, &place, &reach, conversation.as_ref(), wanted.as_deref(), text_to.as_deref(), replies).await?;
        account = sender.account;
        changed_number = sender.moved;
        if account.is_none() {
            return Err(invalid("channelAccountId", format!("There is no {} account to send from; connect one first.", wanted.as_deref().map_or("Channel", |c| channel_word(c).unwrap_or(c)))).setup_problem().into());
        }
    }
    let channel = wanted.clone().unwrap_or_else(|| account.as_ref().map_or_else(|| "sms".to_owned(), |a| s(a, "channel")));
    if let Some(account) = &account {
        let account_channel = s(account, "channel");
        if !(account_channel == channel || (channel == "mms" && account_channel == "sms")) {
            return Err(invalid("channelAccountId", format!("{} is a {account_channel} account, not {channel}.", s(account, "name"))).into());
        }
        if s(account, "status") == "disconnected" {
            let id = id_of(account);
            let kept_place = place.clone();
            ctx.keep(Box::new(move |kept_db: Db| {
                Box::pin(async move {
                    kept_db
                        .execute(
                            "UPDATE channel_accounts SET refused_send_at = now() WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                            &[p(kept_place.sub_account_id.as_str()), p(kept_place.account_id.as_str()), p(id.as_str())],
                        )
                        .await?;
                    Ok(())
                })
            }));
            return Err(invalid("channelAccountId", format!("{} is disconnected; reconnect it to send.", s(account, "name"))).setup_problem().into());
        }
        if s(account, "status") == "revoked" {
            let why = text(account, "status_reason").unwrap_or_else(|| "no reason given".to_owned());
            return Err(invalid("channelAccountId", format!("{} cannot send: the provider revoked access ({why}). Reconnect it.", s(account, "name"))).setup_problem().into());
        }
        let abilities = strings(get(account, "abilities"));
        if (channel == "sms" || channel == "mms") && !abilities.iter().any(|a| a == "sms" || a == "mms") {
            let joined = abilities.join(", ");
            return Err(invalid(
                "channelAccountId",
                format!("{} cannot send SMS: it is a {} number. Pick a number that can text.", s(account, "name"), if joined.is_empty() { "calling" } else { joined.as_str() }),
            )
            .setup_problem()
            .into());
        }
    }
    let bulk_job_id = opt(&input, "bulkJobId");
    let mut reservation = ctx.reservation.clone();
    let mut refused_hold = refused_reason(reservation.as_ref(), account.as_ref());
    let waits_for_wallet = bulk_job_id.is_some() || workflow_kind(ctx.tenant.principal.kind);
    if let Some(reason) = refused_hold.as_deref().filter(|_| waits_for_wallet) {
        return Err(wait_for_wallet(reason));
    }

    let mut body = opt(&input, "body").unwrap_or("").to_owned();
    let mut purpose = opt(&input, "purpose").unwrap_or(DEFAULT_PURPOSE).to_owned();
    let mut template: Option<TemplateSent> = None;
    let mut snippet_subject: Option<String> = None;
    if let Some(snippet_id) = opt(&input, "snippetId") {
        let snippet = one_of(
            db,
            "SELECT body, subject FROM conversation_snippets WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL",
            &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(snippet_id)],
        )
        .await?
        .ok_or_else(not_found)?;
        body = s(&snippet, "body");
        snippet_subject = text(&snippet, "subject");
    }
    let typed = body.clone();
    if let Some(template_id) = opt(&input, "templateId") {
        let t = one_of(
            db,
            "SELECT name, language, body, category, status, channel_account_id, variables FROM whatsapp_templates WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL",
            &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(template_id)],
        )
        .await?
        .ok_or_else(not_found)?;
        let name = s(&t, "name");
        if account.as_ref().is_some_and(|a| s(&t, "channel_account_id") != id_of(a)) {
            return Err(invalid("templateId", format!("{name} belongs to another WhatsApp number.")).setup_problem().into());
        }
        if s(&t, "status") != "approved" {
            return Err(invalid("templateId", format!("{name} is {}; only an approved template can be sent.", s(&t, "status"))).setup_problem().into());
        }
        let mut variables = input.get("variables").and_then(Value::as_object).cloned().unwrap_or_default();
        for blank in variables.values_mut().filter(|v| v.as_str() == Some(NAME_BLANK)) {
            let first = contact.get("firstName").and_then(Value::as_str).filter(|name| !trim(name).is_empty()).map(str::to_owned);
            *blank = json!(first.or_else(|| name_fallback(&s(&t, "language"))).unwrap_or_default());
        }
        let needed = get(&t, "variables").as_array().cloned().unwrap_or_default();
        if let Some(missing_var) = needed.iter().map(|v| v.get("name").map(str_of).unwrap_or_default()).find(|n| variables.get(n).and_then(Value::as_str).is_none_or(|v| trim(v).is_empty())) {
            return Err(invalid(format!("variables.{missing_var}"), format!("{name} needs a value for {{{{{missing_var}}}}}.")).into());
        }
        body = fill_template(&s(&t, "body"), &variables);
        let category = s(&t, "category");
        purpose = if category == "marketing" { "marketing".to_owned() } else { format!("informational:{category}") };
        template = Some(TemplateSent { name, language: s(&t, "language"), variables });
    }
    let mut subject: Option<String> = opt(&input, "subject").map(str::to_owned).or_else(|| if channel == "email" { snippet_subject.clone() } else { None });
    let mut html_in = opt(&input, "html").map(str::to_owned);
    let mut without: Vec<String> = Vec::new();
    if template.is_none() {
        let ours = system_email_allowed(ctx.tenant.principal.kind.as_str(), &ctx.via, ctx.chosen) && !ctx.via.last().is_some_and(|tool| BUSINESS_WORDS.contains(&tool.as_str()));
        let filled_before = (ours || workflow_kind(ctx.tenant.principal.kind)) && bulk_job_id.is_none();
        let body_fills = input.get("snippetId").is_some_and(|v| !v.is_null()) || !filled_before;
        let mut subject_of = if filled_before { None } else { subject.clone() };
        let mut used: Vec<String> = Vec::new();
        if body_fills {
            used.extend(merge_fields_of(&body));
            if let Some(h) = &html_in {
                used.extend(merge_fields_of(h));
            }
        }
        if let Some(sj) = &subject_of {
            used.extend(merge_fields_of(sj));
        }
        if !used.is_empty() {
            let custom = custom_values_for(&ctx, &used).await?;
            let unshown = input["unproven"] == true || channel == "live-chat" && !proven_reader(&ctx, db, &place, &input, &reach, account.as_ref(), conversation.as_ref()).await?;
            let mut contact_value = if unshown { json!({}) } else { Value::Object(about.clone()) };
            let words = MergeWords::for_contact(db, &place, &used, Some(&mut contact_value)).await?;
            let lookup = |field: &str, spot: &madops_base::record::MergeSpot| custom(field, Some(spot));
            if ctx.via.is_empty() && bulk_job_id.is_none() && !workflow_kind(ctx.tenant.principal.kind) && input["unproven"] != true {
                let said = [body_fills.then_some(body.as_str()), html_in.as_deref().filter(|_| body_fills), subject_of.as_deref()];
                let mut empty: Vec<String> = said.into_iter().flatten().flat_map(|text| empty_in(text, &contact_value, &lookup, words.as_ref())).collect();
                empty.sort();
                empty.dedup();
                if !empty.is_empty() {
                    return Err(invalid("body", empty_merge_fields_words(&empty)).into());
                }
            } else {
                let mut held = false;
                let mut leave = |text: &str, html: bool, counts: bool| {
                    let whole = whole_in(text, &contact_value, &lookup, words.as_ref(), html);
                    held |= whole.held && counts;
                    without.extend(whole.without);
                    whole.text
                };
                if body_fills {
                    body = leave(&body, false, true);
                    html_in = html_in.map(|h| leave(&h, true, true));
                }
                let written = subject_of.is_some();
                subject_of = subject_of.map(|sj| leave(&sj, false, false)).filter(|sj| !trim(sj).is_empty());
                if written && subject_of.is_none() {
                    subject = None;
                    if input.get("emailTemplateId").is_none_or(Value::is_null) {
                        subject_of = first_said(&body, MergeGrammar::default());
                    }
                }
                without.sort();
                without.dedup();
                if held && input["unproven"] != true {
                    return Err(invalid("body", empty_merge_fields_words(&without)).into());
                }
            }
            if body_fills {
                body = render(&body, &contact_value, &lookup, words.as_ref());
            }
            if body_fills {
                if let Some(h) = &html_in {
                    html_in = Some(render_html(h, &contact_value, &lookup, words.as_ref()));
                }
            }
            if let Some(sj) = &subject_of {
                subject = Some(render(sj, &contact_value, &lookup, words.as_ref()));
            }
        }
    }
    let attachment_input = input.get("attachmentIds").map(strings).unwrap_or_default();
    let uploaded = attachments_for(db, &place, &attachment_input, conversation.as_ref().map(id_of).as_deref(), &channel).await?;
    let mut library = library_files(&ctx, &input.get("mediaFileIds").map(strings).unwrap_or_default(), &channel).await?;
    if channel == "email" && system_email_allowed(ctx.tenant.principal.kind.as_str(), &ctx.via, ctx.chosen) {
        library.extend(made_files(&input, &channel)?);
    }
    if input.get("emailTemplateId").is_some_and(|v| !v.is_null()) && channel != "email" {
        return Err(invalid("emailTemplateId", "An email template is sent by email only.").into());
    }
    let email_template = if channel == "email" { opt(&input, "emailTemplateId").map(str::to_owned) } else { None };
    let mut html = html_in.filter(|html| !trim(html).is_empty());
    let designed = channel == "email" && html.is_some();
    if trim(&body).is_empty() && !designed && uploaded.len() + library.len() == 0 && template.is_none() && email_template.is_none() {
        return Err(invalid("body", "The message is empty: write something, or pick a snippet, a template or a file.").into());
    }

    let reply = opt(&input, "reply");
    let comment = match reply {
        None => None,
        Some(_) => Some(answered_comment(db, &place, account.as_ref(), conversation.as_ref(), opt(&input, "commentId")).await?),
    };
    let to: Option<String> = match opt(&input, "to") {
        Some(to) if matches!(channel.as_str(), "sms" | "mms" | "whatsapp") => {
            let mut typed = json!({ "to": to });
            read_phones(db, &place, &mut typed, "to").await?;
            opt(&typed, "to").map(str::to_owned)
        }
        Some(to) => Some(to.to_owned()),
        None => match &comment {
            Some(comment) => Some(text(comment, "from_address").unwrap_or_default()),
            None => destination_of(&ctx, db, &place, &reach, &channel, account.as_ref(), conversation.as_ref(), Answers::of(&input)).await?,
        },
    };
    if let (Some(seen), None, None) = (opt(&input, "lastMessageId"), opt(&input, "to"), &comment) {
        let Some(conversation) = &conversation else { return Err(invalid("lastMessageId", "Name the conversation with it.").into()) };
        if somebody_else_wrote(&ctx, db, &place, &reach, conversation, &channel, account.as_ref(), seen).await? {
            return Err(invalid("lastMessageId", "Somebody else wrote. Check who this goes to.").into());
        }
    }
    let after = after.filter(|_| channel == "whatsapp");
    let window_tag = match &account {
        Some(account) if scheduled_at.is_none() || after.is_some() => {
            let at = scheduled_at.and_then(parse_instant_ms).unwrap_or(now);
            let checked = check_window(&ctx, db, &place, &input, &channel, account, &contact_id, at, to.as_deref().filter(|t| !t.is_empty())).await;
            if let (Err(Error::Tool(_)), Some(after)) = (&checked, &after) {
                return Box::pin(send_one(after.clone(), ctx.clone(), None)).await;
            }
            checked?
        }
        _ => None,
    };
    one_private_reply(reply, comment.as_ref())?;
    private_reply_in_time(reply, scheduled_at, &channel, comment.as_ref(), now)?;
    let Some(to) = to.filter(|t| !t.is_empty()) else { return Err(invalid("to", missing(&channel, &contact)).into()) };
    if channel != "email" || is_own_address(&reach, &to) {
        body = personalized(&ctx, &body, &contact_id).await?;
        if let Some(h) = &html {
            html = Some(personalized(&ctx, h, &contact_id).await?);
        }
    }
    let hides = input.get("to").is_none_or(Value::is_null) && hides_any(&hidden);
    let shown_to = to.clone();
    let shown = move |words: &str| if hides { without_addresses(words, &[Some(shown_to.as_str())]) } else { words.to_owned() };
    if channel == "email" && !is_email_shaped(&to) {
        return Err(invalid("to", shown(&format!("{to} is not an email address."))).into());
    }
    if (channel == "sms" || channel == "mms" || channel == "whatsapp") && !is_e164(&to) {
        return Err(invalid("to", shown(&format!("{to} is not a phone number in E.164, such as +14155550100."))).into());
    }
    if let Some(job) = bulk_job_id {
        once_in_bulk(db, &place, job, &channel, &to).await?;
    }
    if channel != "email" {
        if is_phone_channel(&channel) || input.get("to").is_some_and(|v| !v.is_null()) {
            hold_outside_send_limit(&ctx, std::slice::from_ref(&to), None).await?;
        } else {
            hold_answer(&ctx, db, &place, account.as_ref(), &contact_id, &to).await?;
        }
    }
    let by_hand = ctx.tenant.principal.kind == PrincipalKind::User && !ctx.not_by_a_person() && bulk_job_id.is_none() && (ctx.via.is_empty() || scheduled_at.is_none());
    let mut opens: Option<String> = None;
    if purpose == MARKETING && !by_hand {
        let mut at = scheduled_at.and_then(parse_instant_ms).unwrap_or(now);
        let quiet = HashSet::new();
        let hours_of = reached_at(&reach, &to);
        for _ in 0..MOST_WINDOW_DAYS {
            let ask = WaitAsk { purpose: &purpose, contact: Some(&hours_of), capped: true, quiet: &quiet, bulk_job_id, at };
            let Some(wait) = window_wait(&ctx, db, &place, &ask).await? else { break };
            if bulk_job_id.is_some() && scheduled_at.is_none() {
                let mut error = ToolError::new(ErrorCode::OperationInProgress, wait.reason);
                error.waits_for = Some(WaitsFor { kind: "send-window".to_owned(), id: format!("{} {}", iso_ms(wait.until), wait.zone) });
                return Err(error.into());
            }
            at = wait.until;
            opens = Some(iso_ms(at));
        }
    }
    if let (Some(after), Some(account), Some(at)) = (after, &account, opens.as_deref().and_then(parse_instant_ms))
        && matches!(check_window(&ctx, db, &place, &input, &channel, account, &contact_id, at, Some(&to)).await, Err(Error::Tool(_)))
    {
        return Box::pin(send_one(after, ctx.clone(), None)).await;
    }
    let scheduled_at = opens.as_deref().or(scheduled_at);
    if opens.is_some() {
        refused_hold = None;
    }

    let own_account = account.as_ref().is_some_and(|a| get(a, "own_account") == &Value::Bool(true));
    let file_total = uploaded.len() + library.len();
    let guide = deps.guide_price();
    let priced_text = if own_account { None } else { wallet_item(Some(&channel), &body, file_total, Some(&to), None, None) };
    if let Some((item, _)) = &priced_text {
        if !has_price(guide.as_ref(), item) {
            return Err(invalid("to", shown(&format!("Not sent: texts to {to} have no price here yet, so they are not sent."))).into());
        }
    }
    let from = account.as_ref().and_then(|a| get(a, "address").as_str().map(str::to_owned));
    if !waits_for_wallet && reservation.is_none() && scheduled_at.is_none() && !own_account && file_total == 0 {
        if let Some(priced) = wallet_item(Some(&channel), &body, 0, Some(&to), None, from.as_deref()) {
            reservation = ctx.services.reserve(reserve_of(priced)).await?;
            refused_hold = refused_reason(reservation.as_ref(), account.as_ref());
        }
    }

    if channel == "live-chat"
        && opt(&input, "conversationId").is_none()
        && let Some(account) = &account
    {
        conversation = chat_conversations(db, &place, &id_of(account), &to, Some(&contact_id)).await?.into_iter().next().or(conversation);
    }
    let (made_row, made) = match (&conversation, opt(&input, "conversationId")) {
        (Some(row), named) if if unproven_chat(row) { channel == "live-chat" } else { named.is_some() } => (row.clone(), false),
        _ => conversation_for(&ctx, db, &place, &contact_id, &channel, account.as_ref().map(id_of).as_deref(), &ConversationExtra::default()).await?,
    };
    if conversation.is_none() {
        end_drafts(&ctx, db, &place, &id_of(&made_row), &draft_ids(&input)).await?;
    }
    let left_chat = conversation.take().filter(|chat| opt(&input, "conversationId").is_some() && id_of(chat) != id_of(&made_row));
    let before = if made { None } else { Some(made_row.clone()) };
    conversation = Some(made_row.clone());
    let conversation_row = made_row;
    let conversation_id = id_of(&conversation_row);
    let ticket = open_ticket_of(db, &place, &conversation_id).await?;
    let library_rows = attach_library(&ctx, db, &place, &conversation_id, &library).await?;
    let mut files = uploaded.clone();
    files.extend(library_rows.iter().cloned());
    let copied: HashMap<String, FileSource> = library_rows.iter().map(id_of).zip(library.iter().map(|f| f.source.clone())).collect();
    let mut attachment_ids = attachment_input.clone();
    attachment_ids.extend(library_rows.iter().map(id_of));

    let mut emailed: Option<Value> = None;
    let message_id = new_id();
    if channel == "email" {
        if subject.as_deref().is_none_or(str::is_empty) && email_template.is_none() && !made {
            subject = reply_subject(&ctx, db, &place, &conversation_id, Some(to.as_str()).filter(|to| !is_own_address(&reach, to))).await?;
        }
        if subject.as_deref().is_none_or(str::is_empty) && email_template.is_none() && !by_hand {
            let words = match &html {
                Some(html) if trim(&body).is_empty() => email_text(html).unwrap_or_default(),
                _ => body.clone(),
            };
            subject = first_said(&words, MergeGrammar::default());
        }
        if subject.as_deref().is_none_or(str::is_empty) && email_template.is_none() {
            return Err(invalid("subject", "An email needs a subject.").into());
        }
        let media: Vec<Value> = files
            .iter()
            .map(|f| {
                let content = bytes_of(get(f, "content")).map(|b| base64::engine::general_purpose::STANDARD.encode(b)).unwrap_or_default();
                json!({ "fileName": s(f, "file_name"), "contentType": s(f, "content_type"), "contentBase64": content })
            })
            .collect();
        let (earlier, came_to) = if bulk_job_id.is_some() { (Vec::new(), Vec::new()) } else { emails_answered(&ctx, db, &place, &conversation_id).await? };
        let system_allowed = system_email_allowed(ctx.tenant.principal.kind.as_str(), &ctx.via, ctx.chosen);
        let ask = {
            let mut m = Map::new();
            m.insert("messageId".into(), json!(message_id));
            m.insert("to".into(), json!(to));
            m.insert("contactId".into(), json!(contact_id));
            if about_id != contact_id {
                m.insert("aboutContactId".into(), json!(about_id));
            }
            for key in ["from", "fromName", "replyTo", "code"] {
                if let Some(v) = input.get(key).filter(|v| !v.is_null()) {
                    m.insert(key.into(), v.clone());
                }
            }
            if let Some(sj) = subject.as_ref().filter(|s| !s.is_empty()) {
                m.insert("subject".into(), json!(sj));
            }
            if let Some(t) = &email_template {
                m.insert("templateId".into(), json!(t));
                if let Some(v) = input.get("emailTemplateVersion").filter(|v| !v.is_null()) {
                    m.insert("templateVersion".into(), v.clone());
                }
                if let Some(v) = input.get("variables").filter(|v| !v.is_null()) {
                    m.insert("values".into(), v.clone());
                }
                if let Some(v) = input.get("templateValues") {
                    m.insert("runValues".into(), v.clone());
                }
                if let Some(v) = input.get("previewText").filter(|v| !v.is_null()) {
                    m.insert("previewText".into(), v.clone());
                }
            }
            if let Some(h) = &html {
                m.insert("html".into(), json!(h));
            }
            if !(trim(&body).is_empty() && (email_template.is_some() || designed)) {
                m.insert("text".into(), json!(body));
            }
            m.insert("purpose".into(), json!(purpose));
            for key in ["cc", "bcc"] {
                if let Some(v) = input.get(key).filter(|v| !v.is_null()) {
                    m.insert(key.into(), v.clone());
                }
            }
            if !media.is_empty() {
                m.insert("attachments".into(), json!(media));
            }
            if !earlier.is_empty() {
                m.insert("answers".into(), json!(earlier));
            }
            if !came_to.is_empty() {
                m.insert("cameTo".into(), json!(came_to));
            }
            if let Some(job) = bulk_job_id {
                m.insert("bulk".into(), json!(true));
                m.insert("bulkJobId".into(), json!(job));
            }
            let own = asks_still_due(ctx.tenant.principal.kind) && (ctx.tenant.principal.kind == PrincipalKind::System || scheduled_at.is_none());
            match input.get("stillDue").filter(|v| !v.is_null() && own) {
                Some(still) => m.insert("stillDue".into(), still.clone()),
                None => m.insert("stillDue".into(), json!({ "tool": SCHEDULED_DUE, "input": { "messageId": message_id } })),
            };
            if let Some(at) = scheduled_at {
                m.insert("scheduledAt".into(), json!(at));
            }
            if let Some(system) = input.get("system").filter(|v| !v.is_null() && system_allowed) {
                m.insert("system".into(), system.clone());
            }
            Value::Object(m)
        };
        match call_tool(&ctx, "email.send", ask, None).await? {
            madops_base::context::CallResult::Err(e) => return Err(e.into()),
            madops_base::context::CallResult::Ok { data, .. } => emailed = Some(data),
        }
    }
    let mut sent_input = SentInput::of(&input);
    if let (Some(filled), Some(said)) = (&template, &mut sent_input.variables) {
        *said = Value::Object(filled.variables.clone());
    }
    sent_input.attachment_ids = attachment_ids.clone();
    sent_input.subject = subject.clone();
    if html.is_some() {
        sent_input.html = html.clone();
    }
    if let Some(email) = emailed {
        let status = email_status(&str_of(email.get("status").unwrap_or(&Value::Null)));
        let not_sent_to = email.get("notSentTo").and_then(Value::as_array).cloned().unwrap_or_default();
        let (cc, bcc) = copies_went(sent_input.cc.as_ref(), sent_input.bcc.as_ref(), &not_sent_to);
        sent_input.cc = cc;
        sent_input.bcc = bcc;
        let field = |key: &str| email.get(key).and_then(Value::as_str).map(str::to_owned);
        sent_input.subject = sent_input.subject.or_else(|| field("subject"));
        let words = field("text").filter(|_| trim(&body).is_empty()).unwrap_or_else(|| body.clone());
        let message_row = insert_sent(
            &ctx,
            &deps,
            db,
            &place,
            Sent {
                id: Some(message_id.clone()),
                conversation: &conversation_row,
                contact_id: &contact_id,
                channel: &channel,
                account: None,
                mailbox_id: field("mailboxId"),
                from: field("from"),
                to: &to,
                body: &words,
                input: sent_input,
                purpose: &purpose,
                status,
                status_detail: field("statusDetail"),
                status_reason: if status == "blocked" { field("blockReason") } else { None },
                not_sent_to,
                reply_to: field("replyTo"),
                ticket_id: ticket.as_ref().map(id_of),
                tag: None,
                bulk_job_id: bulk_job_id.map(str::to_owned),
                in_reply_to: None,
                author: author.clone(),
                sent_from_here: false,
                sender_picked: false,
            },
        )
        .await?;
        finish(&ctx, &deps, db, &place, &conversation_row, before.as_ref(), &message_row, &files, &contact_id, ticket.as_ref(), status != "blocked", &copied).await?;
        note_answer(&ctx, db, &place, left_chat.as_ref(), &message_row).await?;
        drop_sent_draft(&ctx, db, &place, opt(&input, "conversationId").filter(|_| input.get("draftIds").is_none()), &typed, &message_row).await?;
        without.extend(email.get("without").map(strings).unwrap_or_default());
        return Ok(went_without(message_out(db, &place, &message_row, &contact_sight(&ctx, &place).await?).await?, without));
    }

    let mut going = going_out(
        &ctx,
        db,
        &place,
        GoingAsk {
            account: account.as_ref(),
            channel: &channel,
            to: &to,
            contact_id: SentTo { id: &contact_id, trashed },
            reach: &reach,
            named: input.get("to").is_some_and(|v| !v.is_null()),
            purpose: &purpose,
            replies: replies || asks_reply(Some(&purpose)),
            body: body.clone(),
            files: files.len(),
            scheduled_at,
            refused: refused_hold.as_deref(),
            hold: Some(&mut reservation).filter(|_| waits_for_wallet && scheduled_at.is_none() && !own_account),
            changed_number,
            lang: input.pointer("/system/lang").and_then(Value::as_str).filter(|_| system_email_allowed(ctx.tenant.principal.kind.as_str(), &ctx.via, ctx.chosen)),
            shown: &shown,
        },
    )
    .await?;
    going.deferred |= opens.is_some();
    if going.status == "blocked" {
        if let Some(held) = reserved(reservation.as_ref()) {
            usage_of(&ctx, format!("conversations:unsent:{}", held.0), held)?;
        }
    }
    body = going.body.clone();
    if let Some(due) = &going.due_at {
        sent_input.scheduled_at = Some(due.clone());
    }
    let reason = going.reason.clone();
    let message_row = insert_sent(
        &ctx,
        &deps,
        db,
        &place,
        Sent {
            id: Some(message_id.clone()),
            conversation: &conversation_row,
            contact_id: &contact_id,
            channel: &channel,
            account: account.as_ref(),
            mailbox_id: None,
            from: match &account {
                Some(a) => Some(text(a, "address").unwrap_or_else(|| s(a, "name"))),
                None => None,
            },
            to: &to,
            body: &body,
            input: sent_input,
            purpose: &purpose,
            status: going.status,
            status_detail: going.detail.clone(),
            status_reason: if going.status == "blocked" { reason.clone() } else { None },
            not_sent_to: Vec::new(),
            reply_to: None,
            ticket_id: ticket.as_ref().map(id_of),
            tag: window_tag.clone(),
            bulk_job_id: bulk_job_id.map(str::to_owned),
            in_reply_to: comment.as_ref().map(|c| json!({ "kind": "comment", "externalId": text(c, "external_id").unwrap_or_default() })),
            author: author.clone(),
            sent_from_here: going.status != "blocked" || is_wallet_stop(reason.as_deref()) || reason.as_deref() == Some(TEXTING_HELD),
            sender_picked: input.get("channelAccountId").is_some_and(|v| !v.is_null()),
        },
    )
    .await?;
    if going.status != "blocked" && reply == Some("private") {
        if let Some(comment) = &comment {
            let mut social = get(comment, "social_comment").as_object().cloned().unwrap_or_default();
            social.insert("privateReplyId".into(), json!(id_of(&message_row)));
            let mut set = Map::new();
            set.insert("social_comment".into(), Value::Object(social));
            change_object(&ctx, db, &place, &MESSAGE, comment, &set).await?;
        }
    }
    if going.status != "blocked" {
        queue_out(
            &ctx,
            db,
            &place,
            QueueAsk {
                message: &message_row,
                channel: &channel,
                account: account.as_ref(),
                to: &to,
                contact_id: &contact_id,
                purpose: &purpose,
                going: &going,
                now,
                reservation: reservation.as_ref(),
                files: files.len(),
                attachment_ids: &attachment_ids,
                template: template.clone(),
                tag: window_tag.clone(),
                reply: reply.map(str::to_owned),
                again: false,
            },
        )
        .await?;
    }
    finish(&ctx, &deps, db, &place, &conversation_row, before.as_ref(), &message_row, &files, &contact_id, ticket.as_ref(), going.status != "blocked", &copied).await?;
    note_answer(&ctx, db, &place, left_chat.as_ref(), &message_row).await?;
    drop_sent_draft(&ctx, db, &place, opt(&input, "conversationId").filter(|_| input.get("draftIds").is_none()), &typed, &message_row).await?;
    let _ = conversation;
    Ok(went_without(message_out(db, &place, &message_row, &contact_sight(&ctx, &place).await?).await?, without))
}

async fn note_answer(ctx: &Ctx, db: &Db, place: &Place, chat: Option<&Row>, answer: &Row) -> Result<(), Error> {
    let Some(chat) = chat.filter(|_| s(answer, "status") != "blocked") else { return Ok(()) };
    let note = NewMessage {
        conversation_id: id_of(chat),
        contact_id: s(chat, "contact_id"),
        kind: "comment".to_owned(),
        direction: "internal".to_owned(),
        channel: s(chat, "channel"),
        body: words::words(place_language(db, place).await?, "server.chat.answeredElsewhere", &[]),
        status: "received".to_owned(),
        purpose: text(answer, "purpose"),
        in_reply_to: Some(json!({ "kind": "answer", "externalId": id_of(answer) })),
        at: iso_at(answer, "at"),
        author: text(answer, "author_kind").zip(text(answer, "author_id")),
        written_by_ai: ctx.written_by_ai(),
        ..NewMessage::default()
    };
    log_object(ctx, &COMMENT, None, &insert_message(db, place, &note, ctx.now()).await?.ok_or_else(|| Error::other("a new comment came back empty"))?);
    answered(ctx, db, place, chat, answer).await
}

fn draft_ids_input() -> z::Schema {
    z::array(id()).min(1.0).max(50.0).optional().describe("The draft these words are, as an id of your own making or the one the conversation gives, then those they grew out of. Once sent, a draft can't be sent or saved again. Leave it out if you keep no ids.")
}

fn draft_ids(input: &Value) -> Vec<String> {
    input.get("draftIds").map(strings).unwrap_or_default().iter().map(|id| id.to_ascii_lowercase()).collect()
}

async fn my_drafts(db: &Db, place: &Place, me: &str, conversation_id: &str, ids: &[String]) -> Result<Vec<Row>, Error> {
    let mut params = id_params(place, conversation_id);
    params.extend([p(me), arr(ids)]);
    let sql = "SELECT * FROM conversation_drafts WHERE sub_account_id = $1 AND account_id = $2 AND user_id = $4 AND (conversation_id = $3 OR draft_id = ANY ($5::uuid[]) OR ended && $5::uuid[]) ORDER BY id FOR UPDATE";
    let found = rows_of(db, sql, &params).await?;
    if ids.first().is_some_and(|own| found.iter().any(|row| strings(get(row, "ended")).contains(own))) {
        return Err(invalid("draftIds", "This was already sent.").into());
    }
    Ok(found)
}

async fn end_drafts(ctx: &Ctx, db: &Db, place: &Place, conversation_id: &str, ids: &[String]) -> Result<(), Error> {
    let Some(me) = acting_user(&ctx.tenant).filter(|_| !ids.is_empty()) else { return Ok(()) };
    let mut params = id_params(place, conversation_id);
    params.extend([p(me.as_str()), p(new_id())]);
    let sql = "INSERT INTO conversation_drafts (sub_account_id, account_id, conversation_id, user_id, id, deleted_at) VALUES ($1, $2, $3, $4, $5, now()) ON CONFLICT (sub_account_id, account_id, conversation_id, user_id) DO NOTHING";
    db.query(sql, &params).await?;
    for row in my_drafts(db, place, &me, conversation_id, ids).await? {
        let mut params = id_params(place, &id_of(&row));
        params.push(arr(ids));
        let sql = "UPDATE conversation_drafts SET ended = ($4::uuid[] || ended)[1:50] WHERE sub_account_id = $1 AND account_id = $2 AND id = $3";
        db.query(sql, &params).await?;
        if ids.contains(&s(&row, "draft_id")) {
            let at = iso_ms(ctx.now());
            change_object(ctx, db, place, &DRAFT, &row, &json_map(json!({ "body": "", "addresses": null, "draft_id": new_id(), "deleted_at": at, "saved_at": at }))).await?;
        }
    }
    Ok(())
}

async fn drop_sent_draft(ctx: &Ctx, db: &Db, place: &Place, conversation_id: Option<&str>, typed: &str, message: &Row) -> Result<(), Error> {
    let me = acting_user(&ctx.tenant).filter(|_| by_hand(ctx, None) && s(message, "status") != "blocked");
    let (Some(me), Some(conversation_id)) = (me, conversation_id) else { return Ok(()) };
    let mut key = id_params(place, conversation_id);
    key.extend([p(me.as_str()), p(typed)]);
    let sql = "SELECT * FROM conversation_drafts WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id = $3 AND user_id = $4 AND body = $5 AND deleted_at IS NULL FOR UPDATE";
    let Some(draft) = one_of(db, sql, &key).await? else { return Ok(()) };
    end_drafts(ctx, db, place, conversation_id, &[s(&draft, "draft_id")]).await
}

async fn answered(ctx: &Ctx, db: &Db, place: &Place, conversation: &Row, message: &Row) -> Result<(), Error> {
    let ticket = open_ticket_of(db, place, &id_of(conversation)).await?;
    if let Some(ticket) = ticket.filter(|_| answers_tickets(ctx.tenant.principal.kind, message)) {
        ticket_answered(ctx, db, place, &ticket, &iso_ms(ctx.now())).await?;
    }
    Ok(())
}

async fn move_to(ctx: &Ctx, db: &Db, place: &Place, from: &Row, other: &Row) -> Result<Row, Error> {
    let address = text(other, "address").unwrap_or_else(|| s(other, "name"));
    let moved = one_of(
        db,
        "UPDATE messages SET channel_account_id = $4, from_address = $5, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING *",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(from)), p(id_of(other)), p(address)],
    )
    .await?
    .ok_or_else(|| Error::other(format!("the message {} is gone", id_of(from))))?;
    log_object(ctx, &MESSAGE, Some(from), &moved);
    Ok(moved)
}

async fn retry(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = deps.now();
    let id = opt(&input, "id").unwrap_or_default();
    take_message(db, &place, id, Take { busy: "This message's Contact is being merged. Send it again.", lock_contacts: false, conversations: ConversationLock::Update }).await?;
    let mut message = visible_message(&ctx, db, &place, id, true).await?;
    if s(&message, "direction") != "outbound" || s(&message, "kind") != "message" {
        return Err(invalid("id", "Only a message sent from here can be sent again.").into());
    }
    let status = s(&message, "status");
    let reason = text(&message, "status_reason");
    let history = get(&message, "status_history").as_array().cloned().unwrap_or_default();
    if status != "blocked" && history.iter().any(|h| h.get("status").and_then(Value::as_str) == Some("blocked")) {
        return Ok(kept(&ctx, message_out(db, &place, &message, &contact_sight(&ctx, &place).await?).await?));
    }
    if status != "blocked" {
        return Err(invalid("id", format!("This message is {status}: only a message the Wallet or a carrier's rule for its sender stopped is sent again.")).into());
    }
    if !is_wallet_stop(reason.as_deref()) && reason.as_deref() != Some(TEXTING_HELD) {
        return Err(invalid("id", "This message was stopped by something other than the Wallet or a carrier's rule for its sender, which sending it again does not fix; its status says why.").into());
    }
    let still: Option<StillDue> = serde_json::from_value(get(&message, "still_due").clone()).ok();
    let outdated = still_due_stop(still.as_ref(), |tool, ask| {
        let ctx = ctx.clone();
        async move {
            match call_tool(&ctx, &tool, Value::Object(ask), None).await {
                Ok(madops_base::context::CallResult::Ok { data, .. }) => Ok(data),
                Ok(madops_base::context::CallResult::Err(e)) => Err(e.message),
                Err(e) => Err(e.to_string()),
            }
        }
    })
    .await;
    if let Some(outdated) = outdated {
        return Err(invalid("id", outdated).into());
    }
    let contact_id = s(&message, "contact_id");
    let Some(contact) = contact_of(&ctx, &contact_id).await? else { return Err(not_found().into()) };
    let reach = reach_of(&ctx, &contact, false).await?;
    let channel = s(&message, "channel");
    let Some(to) = strings(get(&message, "to_addresses")).into_iter().next() else {
        return Err(invalid("id", "This message names no one to send it to.").into());
    };
    let copies = strings(get(&message, "cc")).len() + strings(get(&message, "bcc")).len();
    if copies >= 10 && ctx.not_by_a_person() && !ctx.approved {
        return Err(Error::NeedsPerson(NeedsPerson {
            kind: SensitiveKind::BulkSend,
            message: format!("This sends the email again to {} recipients, so a person must approve it.", copies + 1),
            count: Some((copies + 1) as u64),
            cost: None,
            later: false,
        }));
    }
    let conversation = one_of(
        db,
        "SELECT * FROM conversations WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), crate::util::pv(get(&message, "conversation_id"))],
    )
    .await?
    .ok_or_else(not_found)?;

    let mut after: Row = message.clone();
    if channel == "email" {
        let emailed = call_tool(&ctx, EMAIL_RETRY, json!({ "messageId": id_of(&message) }), None).await?;
        let email = match emailed {
            madops_base::context::CallResult::Err(e) if e.code == ErrorCode::UnknownTool => {
                return Err(invalid("id", "Email sending is not set up here, so this email cannot be sent again.").into());
            }
            madops_base::context::CallResult::Err(e) => return Err(e.into()),
            madops_base::context::CallResult::Ok { data, .. } => data,
        };
        let next = email_status(&str_of(email.get("status").unwrap_or(&Value::Null)));
        let next_reason = if next == "blocked" { email.get("blockReason").and_then(Value::as_str).map(str::to_owned) } else { None };
        let detail = email.get("statusDetail").and_then(Value::as_str).map(str::to_owned);
        let not_sent_to = email.get("notSentTo").and_then(Value::as_array).cloned().unwrap_or_default();
        if not_sent_to.len() > get(&message, "copies_not_sent").as_array().map_or(0, Vec::len) {
            let (cc, bcc) = copies_went(Some(&strings(get(&message, "cc"))), Some(&strings(get(&message, "bcc"))), &not_sent_to);
            let moved = one_of(
                db,
                "UPDATE messages SET cc = $4::text[], bcc = $5::text[], copies_not_sent = $6::jsonb, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING *",
                &[
                    p(place.sub_account_id.as_str()),
                    p(place.account_id.as_str()),
                    p(id_of(&message)),
                    arr(&cc.unwrap_or_default()),
                    arr(&bcc.unwrap_or_default()),
                    jp(&Value::Array(not_sent_to.clone())),
                ],
            )
            .await?
            .ok_or_else(|| Error::other(format!("the message {} is gone", id_of(&message))))?;
            log_object(&ctx, &MESSAGE, Some(&after), &moved);
            after = moved;
        }
        if next != status || detail.as_ref().map_or(Value::Null, |d| json!(d)) != *get(&message, "status_detail") || next_reason != reason {
            after = set_status(Some(&ctx), db, &place, &after, next, detail.as_deref(), None, next_reason.as_deref()).await?;
        }
        if next != "blocked" {
            answered(&ctx, db, &place, &conversation, &message).await?;
        }
    } else {
        let automatic = get(&message, "sender_picked") != &Value::Bool(true) && (channel == "sms" || channel == "mms") && is_e164(&to);
        let replies = asks_reply(text(&message, "purpose").as_deref());
        let mut account: Option<Row> = None;
        let mut changed_number: Option<String> = None;
        if let Some(account_id) = text(&message, "channel_account_id").filter(|a| !a.is_empty()) {
            account = one_of(
                db,
                "SELECT * FROM channel_accounts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(account_id.as_str())],
            )
            .await?;
            let sender = if automatic { sender_for(&ctx, db, &place, &reach, Some(&conversation), Some(&channel), Some(&to), replies).await? } else { Sender { account: None, moved: None } };
            if let Some(other) = sender.account.filter(|a| id_of(a) != account_id) {
                changed_number = Some(sender.moved.unwrap_or_else(|| format!("Sent from {}.", s(&other, "name"))));
                message = move_to(&ctx, db, &place, &message, &other).await?;
                after = message.clone();
                account = Some(other);
            } else {
                let Some(current) = account.as_ref().filter(|a| get(a, "deleted_at").is_null()) else {
                    return Err(invalid("id", "The Channel account it went from was removed, so it cannot go from there again: send it as a new message.").into());
                };
                if s(current, "status") == "disconnected" {
                    return Err(invalid("id", format!("{} is disconnected; reconnect it to send this again.", s(current, "name"))).into());
                }
                if s(current, "status") == "revoked" {
                    return Err(invalid("id", format!("{} cannot send: the provider revoked access. Reconnect it to send this again.", s(current, "name"))).into());
                }
            }
        }
        let (send_body, _) = send_text_of(&message);
        let attachment_ids = strings(get(&message, "attachment_ids"));
        if get(&message, "send_body").is_null() && send_body.contains(HIDDEN) {
            return Err(invalid("id", "Its whole text was not kept, so its links would not open: send it as a new message.").into());
        }
        if trim(&send_body).is_empty() && attachment_ids.is_empty() {
            return Err(invalid("id", "Its text is no longer kept, so there is nothing to send again.").into());
        }
        let own = is_own_address(&reach, &to);
        if is_phone_channel(&channel) || !own {
            hold_outside_send_limit(&ctx, std::slice::from_ref(&to), None).await?;
        } else {
            hold_outside_send_limit(&ctx, &[], Some(&contact_id)).await?;
        }
        let own_account = account.as_ref().is_some_and(|a| get(a, "own_account") == &Value::Bool(true));
        let from_address = account.as_ref().and_then(|a| get(a, "address").as_str().map(str::to_owned));
        let charge = if own_account { None } else { held_at_send(Some(&channel), &send_body, attachment_ids.len(), Some(&to), from_address.as_deref()) };
        let held = match charge {
            None => None,
            Some(charge) => ctx.services.reserve(reserve_of(charge)).await?,
        };
        let hidden = hidden_addresses(&contact_sight(&ctx, &place).await?.hidden_fields);
        let hides = hides_any(&hidden);
        let shown_to = to.clone();
        let shown = move |words: &str| if hides { without_addresses(words, &[Some(shown_to.as_str())]) } else { words.to_owned() };
        let purpose = text(&message, "purpose").unwrap_or_else(|| DEFAULT_PURPOSE.to_owned());
        let refused = match &held {
            Some(HeldReservation::Refused { reason, .. }) => Some(reason.clone()),
            _ => None,
        };
        let going = going_out(
            &ctx,
            db,
            &place,
            GoingAsk {
                account: account.as_ref(),
                channel: &channel,
                to: &to,
                contact_id: SentTo { id: &contact_id, trashed: false },
                reach: &reach,
                named: true,
                purpose: &purpose,
                replies,
                body: send_body.clone(),
                files: attachment_ids.len(),
                scheduled_at: None,
                refused: refused.as_deref(),
                hold: None,
                changed_number,
                lang: None,
                shown: &shown,
            },
        )
        .await?;
        if going.status == "blocked" {
            if let Some(h) = reserved(held.as_ref()) {
                usage_of(&ctx, format!("conversations:unsent:{}", h.0), h)?;
            }
        }
        let detail_value = going.detail.as_ref().map_or(Value::Null, |d| json!(d));
        if going.status != status || detail_value != *get(&message, "status_detail") || going.reason != reason {
            if going.status != "blocked" {
                let masked = going.body.strip_prefix(&send_body).map_or_else(|| hide_secrets(&going.body), |added| format!("{}{added}", s(&message, "body")));
                db.execute(
                    "UPDATE messages SET body = $4, send_body = $5, scheduled_for = $6 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                    &[
                        p(place.sub_account_id.as_str()),
                        p(place.account_id.as_str()),
                        p(id_of(&message)),
                        p(masked.as_str()),
                        p(if masked == going.body { None } else { Some(going.body.clone()) }),
                        p(going.due_at.clone()),
                    ],
                )
                .await?;
            }
            after = set_status(
                Some(&ctx),
                db,
                &place,
                &message,
                going.status,
                going.detail.as_deref(),
                None,
                if going.status == "blocked" { going.reason.as_deref() } else { None },
            )
            .await?;
        }
        if going.status != "blocked" {
            let template_row = match text(&message, "template_id").filter(|t| !t.is_empty()) {
                None => None,
                Some(template_id) => {
                    one_of(
                        db,
                        "SELECT name, language FROM whatsapp_templates WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(template_id.as_str())],
                    )
                    .await?
                }
            };
            let template = template_row.map(|t| TemplateSent {
                name: s(&t, "name"),
                language: s(&t, "language"),
                variables: get(&message, "variables").as_object().cloned().unwrap_or_default(),
            });
            queue_out(
                &ctx,
                db,
                &place,
                QueueAsk {
                    message: &after,
                    channel: &channel,
                    account: account.as_ref(),
                    to: &to,
                    contact_id: &contact_id,
                    purpose: &purpose,
                    going: &going,
                    now,
                    reservation: held.as_ref(),
                    files: attachment_ids.len(),
                    attachment_ids: &attachment_ids,
                    template,
                    tag: text(&message, "provider_tag"),
                    reply: text(&message, "reply_kind"),
                    again: true,
                },
            )
            .await?;
            answered(&ctx, db, &place, &conversation, &message).await?;
        } else if !is_wallet_stop(going.reason.as_deref()) && going.reason.as_deref() != Some(TEXTING_HELD) {
            forget_send_text(db, &place, &[id_of(&message)]).await?;
        }
    }
    if !ctx.activity.recorded() {
        ctx.activity.keep();
    }
    message_out(db, &place, &after, &contact_sight(&ctx, &place).await?).await
}

async fn get_message(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = opt(&input, "id").unwrap_or_default();
    let row = match history::seen_entry(&ctx, db, &place, id).await? {
        Some(imported) => imported,
        None => visible_message(&ctx, db, &place, id, false).await?,
    };
    let sight = contact_sight(&ctx, &place).await?;
    let mut out = [message_out(db, &place, &row, &sight).await?];
    name_others(db, &place, &s(&row, "contact_id"), std::slice::from_ref(&row), &mut out).await?;
    let [mut out] = out;
    out["html"] = hide_secrets_in(&get(&row, "html").as_str().map_or(Value::Null, |html| json!(words_seen(&row, html, &sight.hidden_fields))));
    history::mark(&row, &mut out);
    Ok(out)
}

pub(crate) async fn name_others(db: &Db, place: &Place, contact_id: &str, rows: &[Row], out: &mut [Value]) -> Result<(), Error> {
    let mut own: Option<Vec<String>> = None;
    for (row, out) in rows.iter().zip(out).filter(|(row, _)| s(row, "channel") == "email" && s(row, "kind") == "message") {
        let inbound = s(row, "direction") == "inbound";
        let address = if inbound { text(row, "from_address") } else { strings(get(row, "to_addresses")).into_iter().next() };
        let Some(address) = address.filter(|a| !a.is_empty()) else { continue };
        if own.is_none() {
            let Some(found) = addresses_on_file(db, place, contact_id).await? else { return Ok(()) };
            own = Some(found);
        }
        let address = normal_address(&address);
        if own.as_ref().is_some_and(|own| !own.iter().any(|a| normal_address(a) == address)) {
            out["otherAddress"] = if inbound { out["from"].clone() } else { out["to"][0].clone() };
        }
    }
    Ok(())
}

async fn send_window_check(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let contact = match opt(&input, "contactId") {
        Some(id) => contact_of(&ctx, id).await?,
        None => None,
    };
    let quiet: HashSet<String> = input.get("quietDates").map(strings).unwrap_or_default().into_iter().collect();
    let ask = WaitAsk {
        purpose: opt(&input, "purpose").unwrap_or(MARKETING),
        contact: contact.as_ref(),
        capped: input.get("uncapped") != Some(&Value::Bool(true)),
        quiet: &quiet,
        bulk_job_id: None,
        at: opt(&input, "at").and_then(parse_instant_ms).unwrap_or_else(|| ctx.now()),
    };
    let wait = window_wait(&ctx, db_of(&ctx)?, &place_of(&ctx.tenant)?, &ask).await?;
    Ok(json!({ "until": wait.as_ref().map(|w| iso_ms(w.until)), "reason": wait.map(|w| w.reason) }))
}

async fn texts_estimate(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let conversation = visible_conversation(&ctx, db, &place, opt(&input, "conversationId").unwrap_or_default(), false, false).await?;
    let contact_id = s(&conversation, "contact_id");
    let account_id = opt(&input, "channelAccountId").unwrap_or_default().to_owned();
    let body = opt(&input, "body").unwrap_or_default().to_owned();
    let ask = |body: &str| call_tool(&ctx, SMS_ESTIMATE, json!({ "body": body, "contactId": contact_id, "channelAccountId": account_id }), None);
    let plain = ask(&body).await?;
    let (segments, footer) = match plain.data() {
        Some(data) => (data.get("segments").cloned().unwrap_or(Value::Null), data.get("footer").and_then(Value::as_str).map(str::to_owned)),
        None => (json!(text_segments(&body, None).segments), None),
    };
    let footer = match footer {
        Some(f) if first_text(db, &place, &account_id, &contact_id, opt(&input, "to")).await? => Some(f),
        _ => None,
    };
    let Some(footer) = footer else { return Ok(json!({ "characters": len16(&body), "segments": segments, "footer": null })) };
    let going = with_footer(&body, Some(&footer));
    let footed = ask(&going).await?;
    let segments = match footed.data() {
        Some(data) => data.get("segments").cloned().unwrap_or(Value::Null),
        None => json!(text_segments(&going, None).segments),
    };
    Ok(json!({ "characters": len16(&going), "segments": segments, "footer": footer }))
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let limit = input.get("limit").and_then(Value::as_i64).unwrap_or(50);
    let Some(conversation_id) = opt(&input, "conversationId") else {
        let contact_id = opt(&input, "contactId").ok_or_else(|| invalid("conversationId", "Name a conversation, or a Contact for what an import brought of them."))?;
        return history::page(&ctx, None, contact_id, opt(&input, "cursor"), limit).await;
    };
    let conversation = visible_conversation(&ctx, db, &place, conversation_id, false, false).await?;
    if input["history"] == true && !unproven_chat(&conversation) {
        return history::page(&ctx, Some(conversation_id), &s(&conversation, "contact_id"), opt(&input, "cursor"), limit).await;
    }
    let newest = opt(&input, "sort") == Some("newest") || opt(&input, "cursor").is_some_and(|c| c.contains('_'));
    let mut params = vec![p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(&conversation)), p(limit + 1)];
    let sight = message_sight_sql(&ctx, &place, &mut params).await?;
    let lost = || invalid("cursor", "This cursor is not valid; ask for the first page again.");
    let mut offset = 0;
    let rest = match opt(&input, "cursor") {
        None if newest => "ORDER BY m.at DESC, m.id DESC LIMIT $4".to_owned(),
        Some(cursor) if newest => {
            let (at, id) = cursor.split_once('_').filter(|(at, id)| parse_instant_ms(at).is_some() && is_uuid(id)).ok_or_else(lost)?;
            let (at, id) = (placeholder(&mut params, p(at)), placeholder(&mut params, p(id)));
            format!("AND (m.at, m.id) < ({at}::timestamptz, {id}::uuid) ORDER BY m.at DESC, m.id DESC LIMIT $4")
        }
        cursor => {
            offset = cursor.map_or(Some(0), crate::util::parse_int).filter(|n| *n >= 0).ok_or_else(lost)?;
            format!("ORDER BY m.at, m.id LIMIT $4 OFFSET {}", placeholder(&mut params, p(offset)))
        }
    };
    let found = rows_of(
        db,
        &format!(
            "SELECT m.*, to_char(m.at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS at_key FROM messages m
             WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.conversation_id = $3 AND m.deleted_at IS NULL AND {sight} {rest}"
        ),
        &params,
    )
    .await?;
    let page: Vec<Row> = found.iter().take(limit as usize).cloned().collect();
    let cursor = match page.last().filter(|_| found.len() as i64 > limit) {
        None => Value::Null,
        Some(last) if newest => json!(format!("{}_{}", s(last, "at_key"), id_of(last))),
        Some(_) => json!((offset + limit).to_string()),
    };
    let mut messages = messages_out(db, &place, &page, &contact_sight(&ctx, &place).await?).await?;
    name_others(db, &place, &s(&conversation, "contact_id"), &page, &mut messages).await?;
    Ok(json!({ "messages": messages, "cursor": cursor }))
}

async fn upload(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let conversation = visible_conversation(&ctx, db, &place, opt(&input, "conversationId").unwrap_or_default(), false, false).await?;
    let content = madops_base::js::node_base64(opt(&input, "contentBase64").unwrap_or_default());
    let file_name = opt(&input, "fileName").unwrap_or_default().to_owned();
    let content_type = opt(&input, "contentType").unwrap_or_default().to_owned();
    if let Some(channel) = opt(&input, "channel") {
        if let Some(problem) = media_problem(channel, &content_type, content.len() as f64) {
            return Err(invalid("contentBase64", problem).into());
        }
    }
    if content.len() > MOST_FILE_BYTES {
        return Err(invalid("contentBase64", "The file is over 50 MB, the most any Channel takes.").into());
    }
    let blocked = signature_scan(&content, &file_name) == "infected";
    let (kind, actor) = actor_of(&ctx);
    let row = one_of(
        db,
        "INSERT INTO message_attachments (sub_account_id, account_id, id, conversation_id, file_name, content_type, size_bytes, content, blocked, uploaded_by_kind, uploaded_by_id)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) RETURNING *",
        &[
            p(place.sub_account_id.as_str()),
            p(place.account_id.as_str()),
            p(new_id()),
            p(id_of(&conversation)),
            p(file_name.as_str()),
            p(content_type.as_str()),
            p(content.len() as i64),
            if blocked { Param::Null } else { Param::bytea(&content) },
            p(blocked),
            p(kind.as_str()),
            p(actor.as_str()),
        ],
    )
    .await?
    .ok_or_else(|| Error::other("a new attachment came back empty"))?;
    log_object(&ctx, &ATTACHMENT, None, &row);
    Ok(json!({ "id": id_of(&row), "fileId": null, "fileName": file_name, "contentType": content_type, "sizeBytes": content.len(), "blocked": blocked }))
}

fn view() -> Permission {
    Permission { module: MODULE, action: RoleAction::View }
}

fn sends() -> Permission {
    Permission { module: MODULE, action: RoleAction::Send }
}

fn send_principals() -> Vec<PrincipalKind> {
    let mut all = PRINCIPALS.to_vec();
    all.push(PrincipalKind::WorkflowAiStep);
    all.push(PrincipalKind::LiveAiAgent);
    all
}

fn send_tool() -> Tool {
    record_tool(Tool {
        name: "conversations.send",
        title: "Send a message",
        asked_as: vec!["send a message", "text a customer", "text a lead", "send an email", "message someone"],
        description: "Use this to send a Contact (id from contacts.list) a message by SMS, email, WhatsApp or another Channel, by default the one they last used. It carries words and files only: what somebody is to pay, accept or sign goes out with its own link, from the invoice, estimate or document itself (payments.invoices.send, payments.estimates.send, payments.documents.send). A send can't be undone and may be charged to the Wallet; one the Contact's consent doesn't allow is kept as blocked and not sent.",
        input: z::object([
            ("contactId", id().optional()),
            ("conversationId", id().optional().describe("To answer in this conversation: the message goes to the number or email they last wrote from, an email also to someone else who wrote last there. With contactId alone it goes to the Contact's own.")),
            ("answers", z::platform_field(id().nullable()).optional()),
            ("channel", channel_kind().optional()),
            ("channelAccountId", id().optional()),
            ("to", z::string().trim().min(1.0).optional()),
            ("lastMessageId", id().optional().describe("With a conversationId and no to: the newest message you saw in it. The send is refused when somebody else has written on the Channel since.")),
            ("body", z::string().optional().describe("The text. Merge fields such as {{contact.first_name|there}} fill from the Contact.")),
            ("snippetId", id().optional().describe("A saved snippet to insert, its merge fields filled.")),
            ("templateId", id().optional().describe("An approved WhatsApp template to send; its Purpose wins over purpose.")),
            ("fallbackTemplateId", id().optional().describe("With a body on WhatsApp: the approved template that goes instead, filled from variables, once 24 hours have passed since they last wrote. WhatsApp delivers no other text then.")),
            ("emailTemplateId", id().optional()),
            ("emailTemplateVersion", z::number().int().positive().optional()),
            ("templateValues", z::internal_field(z::record(z::string(), z::object([("said", z::string()), ("linked", z::string()), ("queried", z::string()), ("address", z::string())])), &["workflows.steps.run", "workflows.test.steps.run"]).optional()),
            ("previewText", z::string().max(500.0).optional()),
            ("variables", z::record(z::string(), z::string()).optional().describe("What fills the template's blanks. {{contact.first_name}} alone is their first name, or a word such as \"there\" in the template's language.")),
            ("from", z::string().optional().describe("For SMS, the number it goes from, when it is one of this Sub-account's. For email, the address it goes from: a ready sender address, or your own connected mailbox. Without it, it goes from the address the Contact last wrote to in this conversation, else your default sender, else the business's. The answer names the address it went from.")),
            ("fromName", z::string().trim().min(1.0).optional()),
            ("replyTo", z::string().max(320.0).optional()),
            ("subject", z::string().optional()),
            ("html", z::string().max(MAX_EMAIL_HTML).optional()),
            ("cc", z::array(z::string()).optional()),
            ("bcc", z::array(z::string()).optional()),
            ("draftIds", draft_ids_input()),
            ("attachmentIds", z::array(id()).optional()),
            ("mediaFileIds", z::array(id()).max(10.0).optional()),
            ("reply", z::enumeration(&["public", "private"]).optional()),
            ("commentId", id().optional()),
            ("purpose", purpose().optional()),
            ("scheduledAt", instant().optional()),
            ("bulkJobId", z::platform_field(id()).optional()),
            ("asUser", z::platform_field(id()).optional()),
            ("unproven", z::platform_field(z::boolean()).optional().describe("Whoever reads it may not be the Contact: its merge fields give nothing on file about them.")),
            ("code", not_a_guess(z::internal_field(z::string().regex("^[0-9]{6}$", None), &["live-ai-agents.verify.send-code", "sites.forms.phone-code"])).optional()),
            ("stillDue", z::platform_field(z::object([("tool", z::enumeration(&STILL_DUE_TOOLS)), ("input", z::record(z::string(), z::unknown()))])).optional()),
            ("system", z::platform_field(system_email_input()).optional()),
            (
                "attachments",
                z::platform_field(z::array(z::object([("fileName", z::string().trim().min(1.0).max(255.0)), ("contentType", z::string().min(1.0).max(200.0)), ("contentBase64", z::string()), ("source", z::object([("kind", z::string().max(200.0)), ("id", id())]).optional())])).max(10.0)).optional(),
            ),
            ("buttons", z::array(z::object([("text", z::string().trim().min(1.0).max(100.0)), ("value", z::string().trim().min(1.0).max(500.0))])).max(10.0).optional()),
            ("replies", z::boolean().optional()),
            (
                "ai",
                z::platform_field(z::object([
                    ("agent", z::object([("name", z::string().max(200.0)), ("version", z::number().int().positive())])),
                    ("sources", z::array(z::object([("kind", z::string().trim().min(1.0).max(40.0)), ("id", id()), ("title", z::string().max(300.0))])).max(50.0)),
                    ("tools", z::array(z::string().max(200.0)).max(50.0)),
                    ("cost", money()),
                ]))
                .optional(),
            ),
        ]),
        output: message().extend([("without", z::array(z::string()).optional())]),
        tables: vec!["messages", "conversations", "message_dispatches", "message_attachments", "record_files", "tickets", "live_chat_visitors", "conversation_drafts"],
        action_class: ActionClass::Irreversible,
        permission: sends(),
        principals: send_principals(),
        includes: vec!["contacts.get", "contacts.upsert", ADDRESSES, "consent.check", SEND_LIMIT_CHECK, "email.send", SMS_ESTIMATE, PHONE_LOOKUP, PERSONALIZE, BULK_SENDING, SEND_WINDOWS, SETTINGS_GET, "custom-values.list", "phone-numbers.list", VERIFY_NEEDED],
        spends: Some(Spends {
            estimate: Arc::new(|input: &Value, price: Option<&GuidePrice>| estimate_of(price, opt(input, "channel"), opt(input, "body").unwrap_or(""), file_count(input), opt(input, "to"))),
            reserve: Some(Arc::new(|input: &Value| {
                if input.get("scheduledAt").is_some_and(|v| !v.is_null()) {
                    return None;
                }
                held_at_send(opt(input, "channel"), opt(input, "body").unwrap_or(""), file_count(input), opt(input, "to"), None).map(reserve_of)
            })),
            when_refused: Some(WhenRefused::Handler),
            named: None,
        }),
        consent: true,
        sensitive: Some(Sensitivity {
            kind: SensitiveKind::BulkSend,
            applies_to: Some(Arc::new(|input: &Value| {
                input.get("cc").and_then(Value::as_array).map_or(0, Vec::len) + input.get("bcc").and_then(Value::as_array).map_or(0, Vec::len) >= 10
            })),
            agents_only: false,
            agents_at_run_time: false,
        }),
        examples: vec![json!({ "contactId": EXAMPLE_ID, "channel": "sms", "body": "Your order is ready" }), json!({ "conversationId": EXAMPLE_ID, "body": "Thanks!" })],
        mcp_core: true,
        handler: handler(send),
        ..Tool::default()
    })
}

fn retry_tool() -> Tool {
    let mut includes = vec!["contacts.get", ADDRESSES, "consent.check", SEND_LIMIT_CHECK, EMAIL_RETRY, SMS_ESTIMATE, PHONE_LOOKUP];
    includes.extend(STILL_DUE_TOOLS);
    includes.extend([BULK_SENDING, SEND_WINDOWS, SETTINGS_GET]);
    record_tool(Tool {
        name: "conversations.messages.retry",
        title: "Send again a message the Wallet or a carrier rule stopped",
        description: "Sends again a message that did not go because the Wallet stopped it (its statusReason wallet-empty, client-wallet-empty, spending-cap or sending-paused), once the Wallet is topped up or the cap has reset, or because a carrier's rule for the sender it goes from stopped it before the carrier (statusReason texting-held: a number in no approved A2P campaign or not verified, a sender name waiting for its registration where it goes), once that is fixed: the same message goes through the send path once more (the Wallet's hold, the consent check, the carrier's rules, the dispatcher) with the whole text it was written with, from the same Channel account; one the sending order picked (no channelAccountId was named) that cannot text the phone now, or take the reply the text asks for, gives way to the sender the order picks there, saying so. The answer is the message as it now stands: queued to go, or still not sent, saying why. A message sent again already is answered as it is; any other message is refused, saying why. An email goes again as Email's own email (email.retry).",
        input: z::object([("id", id())]),
        output: message(),
        tables: vec!["messages", "conversations", "message_dispatches", "tickets"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A message that went cannot be taken back."),
        permission: sends(),
        includes,
        spends: Some(Spends {
            estimate: Arc::new(|_: &Value, _: Option<&GuidePrice>| CostEstimate {
                amount_micros: 0,
                currency: "USD".to_owned(),
                description: "The message, held in the Wallet at its price as it goes again".to_owned(),
            }),
            reserve: None,
            when_refused: None,
            named: None,
        }),
        consent: true,
        sensitive: Some(Sensitivity { kind: SensitiveKind::BulkSend, applies_to: Some(Arc::new(|_: &Value| false)), agents_only: false, agents_at_run_time: true }),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(retry),
        ..Tool::default()
    })
}

fn read_tools() -> (Tool, Tool, Tool, Tool) {
    let get_tool = record_tool(Tool {
        name: "conversations.messages.get",
        title: "Read a message",
        description: "One entry of a conversation (a message, an internal comment, a call or a voicemail) with its delivery state and history, and an email's HTML body as it came (html; null for any other entry), which a screen shows only in a sandboxed frame with remote images off until the User asks for them.",
        input: z::object([("id", id())]),
        output: history::read_message().extend([("html", z::string().nullable())]),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: view(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(get_message),
        ..Tool::default()
    });
    let text_count = record_tool(Tool {
        name: "conversations.texts.estimate",
        title: "Count a text's characters and segments as it goes",
        description: "The characters and segments a text to the conversation's Contact from channelAccountId takes as conversations.send sends it: with the line it ends with (phone.sms.estimate's footer) when it is their first text from that number, as charged. footer is that line, or null when this text gets none.",
        input: z::object([("conversationId", id()), ("channelAccountId", id()), ("body", z::string()), ("to", z::string().max(254).optional().describe("The number it goes to, when the Contact has several."))]),
        output: z::object([("characters", z::number().int().nonnegative()), ("segments", z::number().int().nonnegative()), ("footer", z::string().nullable())]),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: view(),
        includes: vec![SMS_ESTIMATE],
        examples: vec![json!({ "conversationId": EXAMPLE_ID, "channelAccountId": EXAMPLE_ID, "body": "Your order is ready." })],
        handler: handler(texts_estimate),
        ..Tool::default()
    });
    let window_check = record_tool(Tool {
        name: SEND_WINDOW_CHECK,
        title: "Read when a message may go in its send window",
        description: "For a workflow's steps and an email as it leaves: whether a Purpose's messages may go to a Contact at an instant, by its send window and its messages a day per Contact on every Channel (contacts are read in their own zone, else the Sub-account's). until is when it may go next, with why; both null when it may go. uncapped leaves the messages a day out, for a message already counted.",
        input: z::object([
            ("purpose", purpose()),
            ("at", instant()),
            ("contactId", id().optional()),
            ("quietDates", z::array(z::string()).optional()),
            ("uncapped", z::boolean().optional()),
        ]),
        output: z::object([("until", instant().nullable()), ("reason", z::string().nullable())]),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: view(),
        nested_in: Some(vec!["workflows.steps.run", "email.dispatch.prepare"]),
        includes: vec!["contacts.get", SEND_WINDOWS, SETTINGS_GET],
        examples: vec![json!({ "purpose": MARKETING, "at": "2027-01-18T21:30:00.000Z", "contactId": EXAMPLE_ID })],
        handler: handler(send_window_check),
        ..Tool::default()
    });
    let page = page_input();
    let paged: Vec<(String, z::Schema)> = page.shape().unwrap_or(&[]).to_vec();
    let list_tool = record_tool(Tool {
        name: "conversations.messages.list",
        title: "Read a conversation",
        description: "Use this to read a conversation (id from conversations.list): its messages on every Channel, internal comments, calls and voicemails, a page at a time. Oldest first unless sort is newest: for what was said lately, or a long conversation, use sort newest and go back with the cursor. With history it also has the past messages and calls an import brought of its Contact, newest first; a contactId alone gives only those, for a Contact without a conversation too.",
        input: z::object([("conversationId", id().optional()), ("contactId", id().optional()), ("history", z::query_boolean().optional()), ("sort", z::enumeration(&["oldest", "newest"]).optional())]).extend(paged.iter().map(|(k, s)| (k.as_str(), s.clone()))),
        output: z::object([("messages", z::array(history::read_message())), ("cursor", z::string().nullable())]),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: view(),
        mcp_core: true,
        examples: vec![json!({ "conversationId": EXAMPLE_ID, "sort": "newest" })],
        handler: handler(list),
        ..Tool::default()
    });
    (get_tool, text_count, window_check, list_tool)
}

fn upload_tool() -> Tool {
    record_tool(Tool {
        name: "conversations.attachments.upload",
        title: "Upload a file to send",
        description: "Uploads a file to send in a conversation. It is scanned first; a flagged file is kept blocked and never sent. Given the Channel, its size and type limit is checked now; otherwise when it is sent.",
        input: z::object([
            ("conversationId", id()),
            ("fileName", z::string().trim().min(1.0).max(255.0)),
            ("contentType", z::string().min(1.0).max(200.0)),
            ("contentBase64", z::string()),
            ("channel", channel_kind().optional()),
        ]),
        output: attachment(),
        tables: vec!["message_attachments"],
        action_class: ActionClass::Reversible,
        permission: sends(),
        examples: vec![json!({ "conversationId": EXAMPLE_ID, "fileName": "menu.png", "contentType": "image/png", "contentBase64": "iVBORw0KGgo=" })],
        handler: handler(upload),
        ..Tool::default()
    })
}

async fn draft_conversation(ctx: &Ctx, db: &Db, place: &Place, input: &Value) -> Result<Row, Error> {
    if let Some(conversation_id) = opt(input, "conversationId") {
        let named = match visible_conversation(ctx, db, place, conversation_id, false, false).await {
            Err(error) if error.as_tool().is_some_and(|e| e.code == ErrorCode::NotFound) => {
                let mut params = id_params(place, conversation_id);
                params.extend([p(acting_user(&ctx.tenant)), arr(&draft_ids(input))]);
                let sql = "SELECT conversation_id FROM conversation_drafts WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id <> $3 AND user_id = $4 AND draft_id = ANY ($5::uuid[]) LIMIT 1";
                let Some(moved) = one_of(db, sql, &params).await? else { return Err(error) };
                visible_conversation(ctx, db, place, &s(&moved, "conversation_id"), false, false).await?
            }
            named => named?,
        };
        if opt(input, "contactId").is_some_and(|c| s(&named, "contact_id") != c) {
            return Err(invalid("contactId", "That conversation belongs to another Contact.").into());
        }
        return Ok(named);
    }
    let contact_id = opt(input, "contactId").unwrap_or("");
    if !sees_contact(ctx, db, place, contact_id).await? {
        return Err(not_found().into());
    }
    match live_conversation_of(db, place, contact_id, true).await? {
        Some(row) => Ok(row),
        None => Ok(conversation_for(ctx, db, place, contact_id, opt(input, "channel").unwrap_or("sms"), None, &ConversationExtra::default()).await?.0),
    }
}

async fn draft_save(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let me = acting_user(&ctx.tenant);
    let mut body = opt(&input, "body").unwrap_or("").to_owned();
    if input["unproven"] == true {
        let custom = custom_values_for(&ctx, &merge_fields_of(&body)).await?;
        let lookup = |field: &str, spot: &madops_base::record::MergeSpot| custom(field, Some(spot));
        let whole = whole_in(&body, &json!({}), &lookup, None, false).text;
        body = unopened(render(&whole, &json!({}), &lookup, None));
    }
    if opt(&input, "conversationId").is_none() && opt(&input, "contactId").is_none() {
        return Err(invalid("conversationId", "Name the conversation, or the Contact (contactId) to draft to.").into());
    }
    if ctx.tenant.principal.kind == PrincipalKind::LiveAiAgent {
        let Some(conversation_id) = opt(&input, "conversationId") else {
            return Err(invalid("conversationId", "A suggested reply is for a conversation: name it.").into());
        };
        let conversation = visible_conversation(&ctx, db, &place, conversation_id, true, false).await?;
        let saved_at = iso_ms(deps.now());
        let mut set = Map::new();
        set.insert("suggested_reply".into(), if trim(&body).is_empty() { Value::Null } else { json!(body) });
        set.insert("suggested_at".into(), json!(saved_at));
        set.insert("suggested_after".into(), input["answers"].clone());
        change_object(&ctx, db, &place, &CONVERSATION, &conversation, &set).await?;
        return Ok(json!({ "conversationId": id_of(&conversation), "body": body, "savedAt": saved_at }));
    }
    let Some(me) = me else { return Err(ToolError::forbidden("Drafts belong to a User; this principal has none.").into()) };
    let conversation = draft_conversation(&ctx, db, &place, &input).await?;
    let conversation_id = id_of(&conversation);
    let saved_at = iso_ms(deps.now());
    let ids = draft_ids(&input);
    let discard = trim(&body).is_empty();
    let draft_id = ids.first().cloned().unwrap_or_else(new_id);
    let mut addresses = if discard { Value::Null } else { input["addresses"].clone() };
    if !addresses.is_null() {
        addresses["savedAt"] = json!(saved_at);
    }
    let mine = async || Ok::<_, Error>(my_drafts(db, &place, &me, &conversation_id, &ids).await?.into_iter().find(|row| s(row, "conversation_id") == conversation_id));
    let mut existing = mine().await?;
    let begun_after = match existing.as_ref().filter(|row| get(row, "deleted_at").is_null()) {
        Some(row) => get(row, "begun_after").clone(),
        None if madops_base::js::truthy(get(&conversation, "suggested_reply")) && !get(&conversation, "suggested_after").is_null() => get(&conversation, "suggested_after").clone(),
        None => {
            let sql = "SELECT (array_agg(id ORDER BY id DESC))[1] AS id FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id = $3";
            one_of(db, sql, &id_params(&place, &conversation_id)).await?.map_or(Value::Null, |row| get(&row, "id").clone())
        }
    };
    if existing.is_none() && !discard {
        let row = one_of(
            db,
            "INSERT INTO conversation_drafts (sub_account_id, account_id, id, conversation_id, user_id, body, saved_at, draft_id, addresses, begun_after) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) ON CONFLICT (sub_account_id, account_id, conversation_id, user_id) DO NOTHING RETURNING *",
            &[
                p(place.sub_account_id.as_str()),
                p(place.account_id.as_str()),
                p(new_id()),
                p(conversation_id.as_str()),
                p(me.as_str()),
                p(body.as_str()),
                p(saved_at.as_str()),
                p(draft_id.as_str()),
                jp(&addresses),
                p(begun_after.as_str()),
            ],
        )
        .await?;
        if let Some(row) = row {
            log_object(&ctx, &DRAFT, None, &row);
            return Ok(json!({ "conversationId": conversation_id, "body": body, "savedAt": saved_at }));
        }
        existing = mine().await?;
    }
    let named = |row: &Row| ids.is_empty() || ids.contains(&s(row, "draft_id"));
    let Some(existing) = existing.filter(|row| !discard || (get(row, "deleted_at").is_null() && named(row))) else {
        return Ok(kept(&ctx, json!({ "conversationId": conversation_id, "body": "", "savedAt": saved_at })));
    };
    let set = json_map(json!({ "body": if discard { "" } else { body.as_str() }, "deleted_at": if discard { json!(saved_at) } else { Value::Null }, "saved_at": saved_at, "draft_id": draft_id, "addresses": addresses, "begun_after": begun_after }));
    change_object(&ctx, db, &place, &DRAFT, &existing, &set).await?;
    Ok(json!({ "conversationId": conversation_id, "body": if discard { "" } else { body.as_str() }, "savedAt": saved_at }))
}

async fn scheduled_due(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let (db, place) = (db_of(&ctx)?, place_of(&ctx.tenant)?);
    let message = message_row(db, &place, opt(&input, "messageId").unwrap_or_default(), false).await?;
    let Some(message) = message.filter(|m| get(m, "deleted_at").is_null()) else {
        return Ok(json!({ "due": false, "reason": "the message was deleted before it went" }));
    };
    if s(&message, "status") == "cancelled" {
        return Ok(json!({ "due": false, "reason": "the message was cancelled before it went" }));
    }
    let trashed = "SELECT 1 FROM conversations WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NOT NULL";
    if s(&message, "status") == "scheduled"
        && get(&message, "still_due")["tool"] == SCHEDULED_DUE
        && one_of(db, trashed, &id_params(&place, &s(&message, "conversation_id"))).await?.is_some()
    {
        return Ok(json!({ "due": false, "reason": "its conversation was in the trash" }));
    }
    Ok(json!({ "due": true, "reason": null }))
}

async fn scheduled_cancel(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let message = visible_message(&ctx, db, &place, opt(&input, "messageId").unwrap_or_default(), true).await?;
    if s(&message, "status") == "cancelled" {
        return Ok(kept(&ctx, message_out(db, &place, &message, &contact_sight(&ctx, &place).await?).await?));
    }
    if s(&message, "status") != "scheduled" {
        return Err(invalid("messageId", format!("This message is {}, not scheduled, so it cannot be cancelled.", s(&message, "status"))).into());
    }
    let message_id = id_of(&message);
    let dispatch = one_of(
        db,
        "SELECT state FROM message_dispatches WHERE sub_account_id = $1 AND account_id = $2 AND message_id = $3 FOR UPDATE",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(message_id.as_str())],
    )
    .await?;
    if dispatch.is_some_and(|d| s(&d, "state") != "pending") {
        return Err(invalid("messageId", "This message is already going out.").into());
    }
    let going = one_of(
        db,
        "SELECT (send_state = 1 OR lease_until > now()) AS going FROM engine.dispatch WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(message_id.as_str())],
    )
    .await?;
    if going.is_some_and(|g| get(&g, "going") == &Value::Bool(true)) {
        return Err(invalid("messageId", "This message is already going out.").into());
    }
    let after = set_status(Some(&ctx), db, &place, &message, "cancelled", Some("Cancelled before it went."), None, None).await?;
    message_out(db, &place, &after, &contact_sight(&ctx, &place).await?).await
}

async fn typing_set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let conversation = visible_conversation(&ctx, db, &place, opt(&input, "conversationId").unwrap_or_default(), false, false).await?;
    let typing = input.get("typing") == Some(&Value::Bool(true));
    let until = if typing { Some(iso_ms(deps.now() + 5_000)) } else { None };
    let (kind, actor) = actor_of(&ctx);
    let existing = one_of(
        db,
        "SELECT * FROM conversation_typing WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id = $3 AND principal_kind = $4 AND principal_id = $5 FOR UPDATE",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(&conversation)), p(kind.as_str()), p(actor.as_str())],
    )
    .await?;
    if let Some(existing) = existing {
        let mut set = Map::new();
        set.insert("until".into(), until.clone().map_or(Value::Null, Value::String));
        change_object(&ctx, db, &place, &TYPING, &existing, &set).await?;
    } else {
        let row = one_of(
            db,
            "INSERT INTO conversation_typing (sub_account_id, account_id, id, conversation_id, principal_kind, principal_id, until) VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING *",
            &[
                p(place.sub_account_id.as_str()),
                p(place.account_id.as_str()),
                p(new_id()),
                p(id_of(&conversation)),
                p(kind.as_str()),
                p(actor.as_str()),
                p(until.clone()),
            ],
        )
        .await?
        .ok_or_else(|| Error::other("a typing row came back empty"))?;
        log_object(&ctx, &TYPING, None, &row);
    }
    Ok(json!({ "conversationId": id_of(&conversation), "typing": typing, "until": until }))
}

async fn ai_info(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let message = visible_message(&ctx, db, &place, opt(&input, "messageId").unwrap_or_default(), false).await?;
    let info = get(&message, "ai_info");
    if !madops_base::js::truthy(get(&message, "written_by_ai")) {
        return Err(invalid("messageId", "This message was written by a person, not by AI.").into());
    }
    if info.is_null() {
        return Err(invalid("messageId", "AI wrote this message; nothing more is kept about how.").into());
    }
    let pick = |key: &str, fallback: Value| info.get(key).filter(|v| !v.is_null()).cloned().unwrap_or(fallback);
    Ok(json!({
        "messageId": id_of(&message),
        "agent": info.get("agent").cloned().unwrap_or(Value::Null),
        "sources": pick("sources", json!([])),
        "tools": pick("tools", json!([])),
        "cost": pick("cost", json!({ "amountMicros": 0, "currency": "USD" })),
    }))
}

async fn newest_left(ctx: &Ctx, db: &Db, place: &Place, found: &[Row], skip_mailbox: bool) -> Result<(), Error> {
    let mut conversations: Vec<String> = Vec::new();
    for m in found {
        let id = s(m, "conversation_id");
        if !conversations.contains(&id) {
            conversations.push(id);
        }
    }
    for id in conversations {
        let conversation = one_of(
            db,
            "SELECT * FROM conversations WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE",
            &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id.as_str())],
        )
        .await?;
        let Some(conversation) = conversation.filter(|c| found.iter().any(|m| json!(id_of(m)) == *get(c, "last_message_id"))) else { continue };
        let sql = if skip_mailbox {
            "SELECT id FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id = $3 AND deleted_at IS NULL AND NOT (mailbox_id IS NOT NULL AND author_kind IS NULL) ORDER BY at DESC, id DESC LIMIT 1"
        } else {
            "SELECT id FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id = $3 AND deleted_at IS NULL ORDER BY at DESC, id DESC LIMIT 1"
        };
        let newest = one_of(db, sql, &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id.as_str())]).await?;
        let mut set = Map::new();
        set.insert("last_message_id".into(), newest.map_or(Value::Null, |n| json!(id_of(&n))));
        change_object(ctx, db, place, &CONVERSATION, &conversation, &set).await?;
    }
    Ok(())
}

async fn mailbox_mail_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let found = rows_of(
        db,
        "SELECT * FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND mailbox_id = $3 AND id = ANY ($4::uuid[]) AND author_kind IS NULL AND deleted_at IS NULL FOR UPDATE",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(opt(&input, "mailboxId").unwrap_or_default()), arr(&strings(&input["messageIds"]))],
    )
    .await?;
    let at = iso_ms(deps.now());
    for row in &found {
        let mut set = Map::new();
        set.insert("deleted_at".into(), json!(at));
        set.insert("subject".into(), Value::Null);
        set.insert("body".into(), json!(""));
        set.insert("html".into(), Value::Null);
        set.insert("external_id".into(), Value::Null);
        change_object(&ctx, db, &place, &MESSAGE, row, &set).await?;
    }
    let of_these = [p(place.sub_account_id.as_str()), p(place.account_id.as_str()), arr(&found.iter().map(id_of).collect::<Vec<_>>())];
    erase_mail_files(db, "message_id = ANY ($3::uuid[])", &of_these).await?;
    db.execute(
        "UPDATE message_attachments SET file_name = 'erased', deleted_at = coalesce(deleted_at, now()), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND message_id = ANY ($3::uuid[])",
        &of_these,
    )
    .await?;
    newest_left(&ctx, db, &place, &found, true).await?;
    Ok(json!({ "deleted": found.len() }))
}

async fn history_remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let ids = crate::util::unique(strings(&input["ids"]));
    let found = rows_of(
        db,
        "SELECT m.* FROM messages m
          WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.id = ANY ($3::uuid[]) AND m.deleted_at IS NULL
            AND EXISTS (SELECT 1 FROM activity_log_lines l JOIN activity_log e ON e.account_id = l.account_id AND e.id = l.entry_id
                         WHERE l.account_id = m.account_id AND l.sub_account_id = m.sub_account_id AND l.record_kind = $4 AND l.record_id = m.id
                           AND l.before IS NULL AND e.principal_kind = 'import')
          ORDER BY m.id FOR UPDATE OF m",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), arr(&ids), p(MESSAGE.kind)],
    )
    .await?;
    if found.len() != ids.len() {
        return Err(not_found().into());
    }
    let at = iso_ms(deps.now());
    for row in &found {
        let mut set = Map::new();
        set.insert("deleted_at".into(), json!(at));
        change_object(&ctx, db, &place, &MESSAGE, row, &set).await?;
    }
    newest_left(&ctx, db, &place, &found, false).await?;
    Ok(json!({ "removed": found.iter().map(id_of).collect::<Vec<_>>() }))
}

fn later_tools() -> Vec<Tool> {
    let mut draft_principals = PRINCIPALS.to_vec();
    draft_principals.push(PrincipalKind::LiveAiAgent);
    let draft = record_tool(Tool {
        name: "conversations.drafts.save",
        title: "Save a draft",
        asked_as: vec!["draft a reply", "draft a message", "write a draft", "draft but don't send"],
        description: "Use this to draft a reply without sending it: kept in a conversation (or to a Contact, contactId, their conversation made when they have none), on every device, until it is sent or discarded; an empty body discards it. Only its writer sees it. An AI agent that only suggests replies drafts one for the conversation instead: every User who opens it without a draft of their own sees it, until someone sends a message there.",
        input: z::object([("conversationId", id().optional()), ("contactId", id().optional()), ("channel", channel_kind().optional()), ("body", z::string().max(20_000.0)), ("draftIds", draft_ids_input()), ("addresses", draft_addresses().optional()), ("unproven", z::platform_field(z::boolean()).optional()), ("answers", z::platform_field(id().nullable()).optional())]),
        output: z::object([("conversationId", id()), ("body", z::string()), ("savedAt", instant())]),
        tables: vec!["conversation_drafts", "conversations"],
        action_class: ActionClass::Reversible,
        permission: sends(),
        principals: draft_principals,
        includes: vec!["custom-values.list", "phone-numbers.list"],
        examples: vec![json!({ "conversationId": EXAMPLE_ID, "body": "Hi Ada, about your order" })],
        handler: handler(draft_save),
        ..Tool::default()
    });
    let due = record_tool(Tool {
        name: SCHEDULED_DUE,
        title: "Say whether a waiting message still goes",
        description: "Whether a conversation's message waiting to go (a scheduled email) still stands as it leaves: not when it was cancelled or deleted meanwhile.",
        input: z::object([("messageId", id())]),
        output: z::object([("due", z::boolean()), ("reason", z::string().nullable())]),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: view(),
        exposure: Exposure::Unlisted { reason: STILL_DUE_UNLISTED },
        examples: vec![json!({ "messageId": EXAMPLE_ID })],
        handler: handler(scheduled_due),
        ..Tool::default()
    });
    let cancel = record_tool(Tool {
        name: "conversations.scheduled.cancel",
        title: "Cancel a scheduled message",
        description: "Cancels a scheduled message before it goes. It shows as cancelled; undo schedules it again.",
        input: z::object([("messageId", id())]),
        output: message(),
        tables: vec!["messages"],
        action_class: ActionClass::Reversible,
        takes_away: TakesAway::Yes,
        permission: sends(),
        examples: vec![json!({ "messageId": EXAMPLE_ID })],
        handler: handler(scheduled_cancel),
        ..Tool::default()
    });
    let typing = record_tool(Tool {
        name: "conversations.typing.set",
        title: "Show that you are typing",
        description: "Shows the Contact (on Channels that can show it, such as live chat) that the caller is typing, for at most 5 seconds after the last call with typing true.",
        input: z::object([("conversationId", id()), ("typing", z::boolean())]),
        output: z::object([("conversationId", id()), ("typing", z::boolean()), ("until", instant().nullable())]),
        tables: vec!["conversation_typing"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("The indicator goes away by itself after 5 seconds."),
        permission: sends(),
        examples: vec![json!({ "conversationId": EXAMPLE_ID, "typing": true })],
        handler: handler(typing_set),
        ..Tool::default()
    });
    let ai = record_tool(Tool {
        name: "conversations.messages.ai-info",
        title: "What an AI reply relied on",
        description: "For a message an AI agent or a workflow AI step wrote: the agent and its version, the sources and tools it used, and what it cost.",
        input: z::object([("messageId", id())]),
        output: z::object([
            ("messageId", id()),
            ("agent", z::object([("id", id()), ("name", z::string()), ("version", z::number().int())])),
            ("sources", z::array(z::object([("kind", z::string()), ("id", id()), ("title", z::string())]))),
            ("tools", z::array(z::string())),
            ("cost", money()),
        ]),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: view(),
        examples: vec![json!({ "messageId": EXAMPLE_ID })],
        handler: handler(ai_info),
        ..Tool::default()
    });
    let deletes = Permission { module: MODULE, action: RoleAction::Delete };
    let mailbox = record_tool(Tool {
        name: "conversations.mailbox-mail.delete",
        title: "Delete mail synced from a mailbox",
        description: "For a mailbox's disconnect only: deletes for good, from their conversations, the entries synced from that connected mailbox that the person disconnecting chose to delete. Their subject and text are wiped. Mail sent from the inbox through the mailbox is never among them.",
        input: z::object([("mailboxId", id()), ("messageIds", z::array(id()).max(100_000.0))]),
        output: z::object([("deleted", z::number().int().nonnegative())]),
        tables: vec!["messages", "conversations"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Mail deleted with its mailbox is wiped, so there is nothing to bring back."),
        permission: deletes.clone(),
        nested_in: Some(vec!["mailboxes.disconnect"]),
        examples: vec![json!({ "mailboxId": EXAMPLE_ID, "messageIds": [EXAMPLE_ID] })],
        handler: handler(mailbox_mail_delete),
        ..Tool::default()
    });
    let history = record_tool(Tool {
        name: "conversations.history.remove",
        title: "Remove imported messages",
        description: "For removing an Import: puts the messages and call entries it wrote, named by id, in the trash; a conversation keeps showing its newest entry left. Sends nothing; an entry the Import did not write is not found.",
        input: z::object([("ids", z::array(id()).min(1.0).max(500.0))]),
        output: z::object([("removed", z::array(id()))]),
        tables: vec!["messages", "conversations"],
        action_class: ActionClass::Reversible,
        permission: deletes,
        nested_in: Some(vec!["imports.remove"]),
        examples: vec![json!({ "ids": [EXAMPLE_ID] })],
        handler: handler(history_remove),
        ..Tool::default()
    });
    vec![draft, due, cancel, typing, ai, mailbox, history]
}

const LIVE_CALL: [&str; 3] = ["ringing", "queued", "forwarded"];
const FEEDBACK: &str = "feedback";
const MAILBOX_PARTIES: usize = 50;
const CONTACT_ROWS: i64 = 500;

static BSUID: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"^[A-Z]{2}\.[0-9]{5,40}$").expect("bsuid pattern"));
static PHONE_SHAPED: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"^\+[1-9][0-9]{6,14}$").expect("phone pattern"));
static NOT_HANDLE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"[^a-z0-9-]+").expect("handle pattern"));
static HANDLE_LEAD: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"^[^a-z]+").expect("lead pattern"));

pub fn is_bsuid(value: &str) -> bool {
    BSUID.is_match(value)
}

fn waits_on_someone(call: &Value) -> bool {
    let Some(call) = call.as_object() else { return false };
    let result = match call.get("result") {
        None => "undefined".to_owned(),
        Some(Value::String(r)) => r.clone(),
        Some(other) => other.to_string(),
    };
    call.get("direction").and_then(Value::as_str) == Some("inbound") && call.get("result").and_then(Value::as_str) != Some("answered") && !LIVE_CALL.contains(&result.as_str())
}

fn replied_by(call: &Value) -> Option<&str> {
    let reached = call["direction"] == "outbound" && call["result"] == "answered" && call["byAiAgent"] != true;
    call["placedBy"].as_str().filter(|_| reached)
}

async fn say_replied(ctx: &Ctx, db: &Db, place: &Place, message: &Row, before: &Value, from_chat: Option<&str>) -> Result<(), Error> {
    let call = get(message, "call");
    if let Some(user_id) = replied_by(call).filter(|_| replied_by(before).is_none()) {
        let contact_id = s(message, "contact_id");
        event_for(
            ctx,
            "conversations.call.replied",
            Some(&contact_id),
            json!({ "messageId": id_of(message), "conversationId": s(message, "conversation_id"), "contactId": contact_id, "callId": call["callId"], "channel": "call", "by": { "kind": "user", "id": user_id } }),
        );
        let chat = one_of(
            db,
            &format!("SELECT c.* FROM conversations c JOIN conversations own ON own.sub_account_id = c.sub_account_id AND own.account_id = c.account_id AND own.id = $4 AND CASE WHEN $5::uuid IS NULL THEN c.created_at < own.created_at ELSE c.id = $5 END
              WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.contact_id = $3 AND NOT c.contact_verified AND c.channel = 'live-chat' AND c.deleted_at IS NULL AND {} IS NOT NULL ORDER BY c.last_activity_at DESC LIMIT 1", *crate::waiting::UNANSWERED_SINCE_SQL),
            &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(contact_id.as_str()), p(s(message, "conversation_id")), Param::from(from_chat)],
        )
        .await?;
        note_answer(ctx, db, place, chat.as_ref(), message).await?;
    }
    Ok(())
}

fn unread_plus_one(conversation: &Row) -> Value {
    json!(get(conversation, "unread_count").as_f64().unwrap_or(f64::NAN) + 1.0)
}

fn spam_or_open(conversation: &Row) -> Value {
    json!(if s(conversation, "status") == "spam" { "spam" } else { "open" })
}

fn sets(pairs: Vec<(&str, Value)>) -> Map<String, Value> {
    pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()
}

fn event_for(ctx: &Ctx, kind: &str, contact_id: Option<&str>, data: Value) {
    ctx.activity.event(BusinessEventInput {
        record_kind: contact_id.map(|_| "contact".to_owned()),
        record_id: contact_id.map(str::to_owned),
        ..BusinessEventInput::new(kind, json_map(data))
    });
}

fn busy(message: &str) -> Error {
    let mut error = ToolError::new(ErrorCode::OperationInProgress, message);
    error.retry_after_seconds = Some(1);
    error.into()
}

async fn add_call(deps: &Deps, ctx: &Ctx, input: &Value) -> Result<Row, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = opt(input, "contactId").unwrap_or_default().to_owned();
    madops_base::record::state::hold_records(db, &place, std::slice::from_ref(&contact_id)).await?;
    let found = madops_base::record::state::find_records(db, &place, std::slice::from_ref(&contact_id), false).await?;
    let is_contact = found.get(&contact_id).is_some_and(|c| c.kind == "contact");
    if !is_contact || !sees_contact(ctx, db, &place, &contact_id).await? {
        return Err(not_found().into());
    }
    let account = match opt(input, "channelAccountId") {
        None => None,
        Some(id) => Some(channel_account_row(db, &place, id, false).await?),
    };
    let call = input.get("call").cloned().unwrap_or(Value::Null);
    let direction = call.get("direction").and_then(Value::as_str).unwrap_or_default().to_owned();
    let call_id = call.get("callId").and_then(Value::as_str).unwrap_or_default().to_owned();
    let result = call.get("result").cloned().unwrap_or(Value::Null);
    let status = if direction == "inbound" { "received" } else { "sent" };
    let body = call.get("transcript").and_then(Value::as_str).unwrap_or("").to_owned();
    let kind = opt(input, "kind").unwrap_or("call").to_owned();
    let known_sql = "SELECT * FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND kind IN ('call', 'voicemail') AND call ->> 'callId' = $3 AND deleted_at IS NULL";
    let keys = || vec![p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(call_id.as_str())];
    let reported = if waits_on_someone(&call) { one_of(db, known_sql, &keys()).await? } else { None };
    if let Some(reported) = reported.filter(|r| s(r, "contact_id") == contact_id) {
        db.query(
            "SELECT id FROM conversations WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE",
            &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), crate::util::pv(get(&reported, "conversation_id"))],
        )
        .await?;
    }
    let known = one_of(db, &format!("{known_sql} FOR UPDATE"), &keys()).await?;
    if let Some(known) = known {
        if s(&known, "contact_id") != contact_id {
            return Err(invalid("call.callId", "That call is in another Contact's conversation.").into());
        }
        let detail = match input.get("statusDetail") {
            None => get(&known, "status_detail").clone(),
            Some(d) => d.clone(),
        };
        let same = madops_base::json::stringify(get(&known, "call")) == madops_base::json::stringify(&call)
            && get(&known, "body") == &json!(body)
            && get(&known, "kind") == &json!(kind)
            && get(&known, "status_detail") == &detail;
        if same {
            return Ok(known);
        }
        let after = update_object(db, &place, &MESSAGE, &id_of(&known), &sets(vec![("call", call.clone()), ("body", json!(body)), ("kind", json!(kind)), ("status_detail", detail)])).await?;
        log_object(ctx, &MESSAGE, Some(&known), &after);
        if waits_on_someone(&call) && !waits_on_someone(get(&known, "call")) {
            let conversation = one_of(
                db,
                "SELECT * FROM conversations WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE",
                &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), crate::util::pv(get(&known, "conversation_id"))],
            )
            .await?;
            if let Some(conversation) = conversation {
                let touched = touch_conversation(db, &place, &conversation, &after, sets(vec![("unread_count", unread_plus_one(&conversation)), ("status", spam_or_open(&conversation))])).await?;
                log_object(ctx, &CONVERSATION, Some(&conversation), &touched);
            }
        }
        say_replied(ctx, db, &place, &after, get(&known, "call"), opt(input, "fromChatId")).await?;
        event_for(ctx, "conversations.call.updated", Some(&contact_id), json!({ "messageId": id_of(&known), "callId": call_id, "result": result }));
        return Ok(after);
    }
    let channel = if account.as_ref().is_some_and(|a| s(a, "channel") == "whatsapp") { "whatsapp" } else { "call" };
    let account_id = account.as_ref().map(id_of);
    let (conversation, made) = conversation_for(ctx, db, &place, &contact_id, channel, account_id.as_deref(), &ConversationExtra::default()).await?;
    let at = opt(input, "at").map(str::to_owned).unwrap_or_else(|| iso_ms(deps.now()));
    let placed_by = call.get("placedBy").and_then(Value::as_str).map(str::to_owned);
    let message = insert_message(
        db,
        &place,
        &NewMessage {
            conversation_id: id_of(&conversation),
            contact_id: contact_id.clone(),
            kind: kind.clone(),
            direction: direction.clone(),
            channel: channel.to_owned(),
            channel_account_id: account_id.clone(),
            from: opt(input, "from").map(str::to_owned),
            to: vec![opt(input, "to").unwrap_or_default().to_owned()],
            body,
            status: status.to_owned(),
            status_detail: input.get("statusDetail").and_then(Value::as_str).map(str::to_owned),
            at: Some(at),
            author: if direction == "outbound" { placed_by.map(|id| ("user".to_owned(), id)) } else { None },
            call: Some(call.clone()),
            ..NewMessage::default()
        },
        ctx.now(),
    )
    .await?
    .ok_or_else(|| Error::other("a new call entry came back empty"))?;
    let set = if waits_on_someone(&call) { sets(vec![("unread_count", unread_plus_one(&conversation)), ("status", spam_or_open(&conversation))]) } else { Map::new() };
    let after = touch_conversation(db, &place, &conversation, &message, set).await?;
    log_object(ctx, &CONVERSATION, if made { None } else { Some(&conversation) }, &after);
    log_object(ctx, &MESSAGE, None, &message);
    event_for(
        ctx,
        "conversations.call.added",
        Some(&contact_id),
        json!({ "messageId": id_of(&message), "conversationId": id_of(&conversation), "callId": call_id, "direction": direction, "result": result }),
    );
    say_replied(ctx, db, &place, &message, &Value::Null, opt(input, "fromChatId")).await?;
    Ok(message)
}

pub const MAIL_FILE_OWNER: &str = "mail-file";

pub async fn sees_mail_file(ctx: &Ctx, place: &Place, attachment_id: &str) -> Result<bool, Error> {
    let db = db_of(ctx)?;
    let found = one_of(
        db,
        "SELECT message_id FROM message_attachments WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(attachment_id)],
    )
    .await?;
    let Some(message_id) = found.and_then(|row| text(&row, "message_id")) else { return Ok(false) };
    match visible_message(ctx, db, place, &message_id, false).await {
        Ok(_) => Ok(true),
        Err(Error::Tool(error)) if error.code == ErrorCode::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

pub async fn erase_mail_files(db: &Db, which: &str, params: &[Param]) -> Result<(), Error> {
    db.execute(
        &format!(
            r"WITH gone AS (
               UPDATE owned_files o SET name = 'erased', deleted_at = coalesce(o.deleted_at, now()), version = o.version + 1
                WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.owner_kind = '{MAIL_FILE_OWNER}' AND o.name <> 'erased'
                  AND o.owner_id IN (SELECT id FROM message_attachments WHERE sub_account_id = $1 AND account_id = $2 AND {which})
                RETURNING o.storage_key)
             UPDATE record_file_blobs b SET content = '\x'::bytea FROM gone
              WHERE b.sub_account_id = $1 AND b.account_id = $2 AND b.storage_key = gone.storage_key"
        ),
        params,
    )
    .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn receive_files(deps: &Deps, ctx: &Ctx, conversation_id: &str, contact_id: &str, attachments: &[Value], flagged: &[bool], stored: Option<(&str, &str)>, of_mailbox: bool) -> Result<Vec<Row>, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mut files = Vec::new();
    let manifest;
    let mut staged = None;
    let attachments = if let Some((reference, event)) = stored {
        let refused = || ToolError::forbidden("Only the receiving mail service can attach stored files.");
        if ctx.via.last().map(String::as_str) != Some("email.events.receive") || !attachments.is_empty() {
            return Err(refused().into());
        }
        manifest = madops_base::kit::read_claims(&deps.platform.key("inbound-files")?, reference)
            .filter(|m| m["sub"] == place.sub_account_id && m["event"] == event)
            .ok_or_else(refused)?;
        staged = staged_files(reference);
        manifest["files"].as_array().ok_or_else(refused)?.as_slice()
    } else {
        attachments
    };
    for (index, file) in attachments.iter().enumerate() {
        let name = opt(file, "fileName").unwrap_or("");
        let mime = opt(file, "contentType").unwrap_or("");
        let id = new_id();
        let (size, content, blocked, file_id) = if let Some((_, event)) = stored {
            let size = file["sizeBytes"].as_u64().ok_or_else(|| Error::other("Missing file size"))? as usize;
            let blocked = file["blocked"] == true;
            let filed = if blocked || file["left"] == true {
                None
            } else if of_mailbox {
                let parts = staged.as_ref().ok_or_else(|| busy("The mail's files are no longer at hand. Retry."))?;
                let (kind, by) = actor_of(ctx);
                let owned = OwnedFile { owner_kind: MAIL_FILE_OWNER, owner_id: &id, name, content_type: mime, content: &parts[index], created_by: CreatedBy { kind, id: by } };
                Some(add_owned_file(db, &place, deps.files()?.as_ref(), owned).await?.id)
            } else {
                let key = format!("{}/inbound/{event}/{index}", place.sub_account_id);
                if let Some(parts) = &staged {
                    deps.files()?.put(db, &place, &key, &parts[index]).await?;
                } else if db.query_opt(
                    "SELECT 1 FROM record_file_blobs WHERE sub_account_id = $1 AND account_id = $2 AND storage_key = $3 AND octet_length(content) = $4",
                    &[p(&place.sub_account_id), p(&place.account_id), p(&key), p(size)],
                ).await?.is_none() {
                    return Err(Error::other("The received file is missing from storage."));
                }
                let (kind, id) = actor_of(ctx);
                Some(link_record_file(db, &place, &new_id(), &key, size, contact_id, None, None, name, mime, CreatedBy { kind, id }).await?.id)
            };
            (size, Param::Null, blocked, filed)
        } else {
            let bytes = madops_base::js::node_base64(opt(file, "contentBase64").unwrap_or(""));
            let blocked = flagged.get(index) == Some(&true) || file["blocked"] == true || signature_scan(&bytes, name) == "infected";
            (bytes.len(), if blocked { Param::Null } else { Param::bytea(&bytes) }, blocked, None)
        };
        let row = one_of(
            db,
            "INSERT INTO message_attachments (sub_account_id, account_id, id, conversation_id, file_name, content_type, size_bytes, content, blocked, uploaded_by_kind, uploaded_by_id, file_id)
       VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12) RETURNING *",
            &[
                p(place.sub_account_id.as_str()),
                p(place.account_id.as_str()),
                p(id),
                p(conversation_id),
                p(name),
                p(mime),
                p(size as i64),
                content,
                p(blocked),
                p("contact"),
                p(contact_id),
                p(file_id),
            ],
        )
        .await?;
        files.push(row.ok_or_else(|| Error::other("a new attachment came back empty"))?);
    }
    Ok(files)
}

pub async fn edited_files(deps: &Deps, ctx: &Ctx, message: &Row, attachments: &[Value]) -> Result<Vec<String>, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let ids = strings(get(message, "attachment_ids"));
    if attachments.is_empty() {
        return Ok(Vec::new());
    }
    if ids.len() == attachments.len() {
        let previous = rows_of(
            db,
            "SELECT * FROM message_attachments WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) ORDER BY array_position($3::uuid[], id)",
            &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), arr(&ids)],
        )
        .await?;
        let same = attachments.iter().enumerate().all(|(i, file)| {
            previous.get(i).is_some_and(|row| {
                get(row, "file_name") == file.get("fileName").unwrap_or(&Value::Null)
                    && get(row, "content_type") == file.get("contentType").unwrap_or(&Value::Null)
                    && bytes_of(get(row, "content")).is_some_and(|b| b == madops_base::js::node_base64(file.get("contentBase64").and_then(Value::as_str).unwrap_or("")))
            })
        });
        if same {
            return Ok(ids);
        }
    }
    let contact_id = s(message, "contact_id");
    let files = receive_files(deps, ctx, &s(message, "conversation_id"), &contact_id, attachments, &[], None, false).await?;
    let next: Vec<String> = files.iter().map(id_of).collect();
    file_attachments(ctx, deps, db, &place, &files, &id_of(message), &contact_id, &next.iter().map(|id| (id.clone(), None)).collect()).await?;
    Ok(next)
}

#[derive(Clone, Debug, Default)]
pub struct InboundExtra {
    pub comment: Option<String>,
    pub flagged: Vec<bool>,
    pub in_reply_to: Option<Value>,
    pub last_name: Option<String>,
    pub username: Option<String>,
    pub own_phone: Option<String>,
    pub business_app: bool,
    pub by_visitor: bool,
    pub status_detail: Option<String>,
    pub history: bool,
    pub opt_out: Option<String>,
    pub shared: Option<Value>,
    pub reply_channel: Option<Value>,
    pub attribution: Option<Value>,
}

struct Matched {
    contact_id: String,
    also_matched: Vec<String>,
    verified: bool,
}

async fn mailbox_party(ctx: &Ctx, own: &[String], recipients: &[String]) -> Result<String, Error> {
    let mut others: Vec<String> = Vec::new();
    for address in recipients {
        let a = madops_base::shared::js::to_lower(trim(address));
        if !a.is_empty() && !own.contains(&a) && !others.contains(&a) {
            others.push(a);
        }
    }
    others.truncate(MAILBOX_PARTIES);
    let Some(first) = others.first().cloned() else { return Err(not_found().into()) };
    if others.len() == 1 {
        return Ok(first);
    }
    let any: Vec<Value> = others.iter().map(|value| json!({ "field": "email", "op": "is", "value": value })).collect();
    let found = call_tool(ctx, "contacts.list", json!({ "filter": { "any": any }, "limit": CONTACT_ROWS, "count": false }), None).await?.into_result()?;
    let contacts: Vec<ContactInfo> = found.get("contacts").and_then(Value::as_array).map(|list| list.iter().filter_map(|c| c.as_object().cloned()).collect()).unwrap_or_default();
    Ok(others.iter().find(|a| contacts.iter().any(|c| is_own_address(c, a))).cloned().unwrap_or(first))
}

#[allow(clippy::too_many_arguments)]
const FROM_AD: &str = "paid ads";

async fn match_sender(ctx: &Ctx, db: &Db, place: &Place, account: Option<&Row>, channel: &str, from: &str, first_name: Option<&str>, last_name: Option<&str>, username: Option<&str>, known_only: bool, from_ad: bool, from_team: bool, brings_name: bool, brings_phone: bool, attribution: Option<&Value>) -> Result<Matched, Error> {
    let handle = match account {
        None => None,
        Some(account) => {
            one_of(
                db,
                "SELECT contact_id, verified FROM channel_handles WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND handle = $4",
                &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(account)), p(from)],
            )
            .await?
        }
    };
    let principal = &ctx.tenant.principal;
    let own = principal.kind == PrincipalKind::Visitor || (principal.kind == PrincipalKind::Member && handle.as_ref().is_some_and(|h| s(h, "contact_id") == principal.id));
    if let Some(handle) = &handle {
        let holder = s(handle, "contact_id");
        hold_sender(ctx, db, place, &holder, brings_name, brings_phone).await?;
        let usable = if own {
            madops_base::record::state::find_records(db, place, std::slice::from_ref(&holder), false).await?.get(&holder).is_some_and(|r| r.deleted_at.is_none())
        } else {
            sees_contact(ctx, db, place, &holder).await?
        };
        if usable {
            return Ok(Matched { contact_id: holder, also_matched: Vec::new(), verified: get(handle, "verified") == &Value::Bool(true) });
        }
    }
    let field = if ((channel == "whatsapp" && !BSUID.is_match(from)) || PHONE_SHAPED.is_match(from)) && normalise_phone(from, None).is_some() {
        Some("phone")
    } else if normalise_email(from).is_some() {
        Some("email")
    } else {
        None
    };
    if let Some(field) = field {
        let value = if field == "email" { madops_base::shared::js::to_lower(from) } else { from.to_owned() };
        let matches = crate::calls::contacts_with(ctx, field, &value).await?;
        if !matches.is_empty() {
            let ids: Vec<String> = matches.iter().map(|c| c.get("id").and_then(Value::as_str).unwrap_or("").to_owned()).collect();
            let chosen = crate::store::newest_holder(db, place, &ids).await?.unwrap_or_default();
            return Ok(Matched { also_matched: ids.into_iter().filter(|id| *id != chosen).collect(), contact_id: chosen, verified: true });
        }
    }
    if known_only {
        return Err(not_found().into());
    }
    if field.is_some() && account.is_some() && principal.kind != PrincipalKind::Import && crate::calls::users_own(ctx, from).await? {
        return Err(crate::calls::users_own_address().into());
    }
    let mut ask = Map::new();
    match field {
        Some("phone") => {
            ask.insert("phone".into(), json!(from));
        }
        Some("email") => {
            ask.insert("email".into(), json!(madops_base::shared::js::to_lower(from)));
        }
        _ => {}
    }
    if field.is_none() {
        let cleaned = NOT_HANDLE.replace_all(channel, "-");
        let cleaned = HANDLE_LEAD.replace(&cleaned, "").into_owned();
        let mut handle = json!({ "channel": if cleaned.is_empty() { "channel".to_owned() } else { cleaned }, "value": from });
        if let Some(username) = username {
            handle["username"] = json!(username);
        }
        ask.insert("handle".into(), handle);
    }
    if let Some(name) = first_name.filter(|n| !n.is_empty()) {
        ask.insert("firstName".into(), json!(name));
    }
    if let Some(last) = last_name.filter(|n| !n.is_empty()) {
        ask.insert("lastName".into(), json!(last));
    }
    ask.insert("blanksOnly".into(), json!(true));
    let source = match channel {
        _ if from_ad => FROM_AD.to_owned(),
        "sms" | "mms" => "SMS".to_owned(),
        "email" if from_team => "Your team".to_owned(),
        "email" => "Email".to_owned(),
        other => network_name(other).map_or_else(|| other.to_owned(), str::to_owned),
    };
    if from_team {
        ask.insert("fromTeam".into(), json!(true));
    }
    ask.insert("source".into(), json!(source));
    ask.insert("attribution".into(), attribution.cloned().unwrap_or_else(|| json!({ "via": if channel == "live-chat" { "chat" } else { "message" } })));
    let heard = NestedCallOptions { visitor_field_keys: Some(vec![HEARD_NAME.to_owned()]), ..NestedCallOptions::default() };
    let Fitting { result, left_out } = call_fitting(&ctx.tools(), "contacts.upsert", ask, None, heard).await?;
    let made = result.into_result()?;
    let contact_id = made.get("contact").and_then(|c| c.get("id")).and_then(Value::as_str).unwrap_or("").to_owned();
    log_arrival(ctx, &contact_id, None, &left_out);
    if let (None, Some(account)) = (field, account) {
        db.execute(
            "INSERT INTO channel_handles AS h (sub_account_id, account_id, channel_account_id, handle, contact_id, verified) VALUES ($1, $2, $3, $4, $5, $6)
       ON CONFLICT (sub_account_id, account_id, channel_account_id, handle) DO UPDATE SET contact_id = EXCLUDED.contact_id, verified = EXCLUDED.verified
       WHERE EXISTS (SELECT 1 FROM records r WHERE r.sub_account_id = h.sub_account_id AND r.account_id = h.account_id AND r.id = h.contact_id AND r.deleted_at IS NOT NULL)",
            &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(account)), p(from), p(contact_id.as_str()), p(channel != "live-chat")],
        )
        .await?;
    }
    Ok(Matched { contact_id, also_matched: Vec::new(), verified: channel != "live-chat" })
}

async fn hold_sender(ctx: &Ctx, db: &Db, place: &Place, id: &str, brings_name: bool, brings_phone: bool) -> Result<bool, Error> {
    let ids = [id.to_owned()];
    let live = madops_base::record::state::find_records(db, place, &ids, false).await?.get(id).is_some_and(|r| r.deleted_at.is_none());
    let nameless = brings_name && (!live || nameless_contact(ctx, id).await?.is_some());
    if nameless || brings_phone {
        madops_base::record::state::lock_records(db, place, &ids).await?;
    } else {
        madops_base::record::state::hold_records(db, place, &ids).await?;
    }
    Ok(nameless)
}

#[allow(clippy::too_many_arguments)]
async fn held_sender(ctx: &Ctx, db: &Db, place: &Place, account: Option<&Row>, channel: &str, from: &str, first_name: Option<&str>, last_name: Option<&str>, username: Option<&str>, known_only: bool, from_ad: bool, from_team: bool, brings_name: bool, brings_phone: bool, attribution: Option<&Value>) -> Result<(Matched, bool), Error> {
    for _ in 0..3 {
        let matched = match_sender(ctx, db, place, account, channel, from, first_name, last_name, username, known_only, from_ad, from_team, brings_name, brings_phone, attribution).await?;
        let nameless = hold_sender(ctx, db, place, &matched.contact_id, brings_name, brings_phone).await?;
        let found = madops_base::record::state::find_records(db, place, std::slice::from_ref(&matched.contact_id), false).await?;
        if found.get(&matched.contact_id).is_some_and(|r| r.deleted_at.is_none()) {
            return Ok((matched, nameless));
        }
    }
    Err(busy("The sender's Contact is being merged or deleted. Send it again."))
}

async fn ticket_hears(ctx: &Ctx, db: &Db, place: &Place, conversation_id: &str, mailbox_id: &str) -> Result<bool, Error> {
    let mut params = vec![p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(conversation_id), p(mailbox_id)];
    let everyone = everyone_sight_sql(ctx, place, &mut params).await?;
    let sql = format!(
        "SELECT 1 FROM (SELECT $1::uuid AS sub_account_id, $2::uuid AS account_id, $3::uuid AS conversation_id, $4::uuid AS mailbox_id, NULL::text AS author_kind) m WHERE {everyone} OR {})",
        ticket_shares("m")
    );
    Ok(one_of(db, &sql, &params).await?.is_some())
}

pub async fn add_inbound(deps: &Deps, ctx: &Ctx, input: &Value, extra: InboundExtra) -> Result<Row, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let principal = ctx.tenant.principal.kind;
    let importing = principal == PrincipalKind::Import;
    let quiet = importing || extra.history;
    let input_channel = opt(input, "channel");
    let mut account: Option<Row> = None;
    if let Some(account_id) = opt(input, "channelAccountId") {
        let row = channel_account_row(db, &place, account_id, false).await?;
        if !importing && !(extra.by_visitor && s(&row, "channel") == "live-chat") && !crate::tools::channels::reports_for(db, &place, ctx, &row).await? {
            return Err(ToolError::forbidden("Only the App that registered this Channel, or the provider of this account through its signed events, reports its messages.").into());
        }
        account = Some(row);
    } else if input_channel != Some("email") {
        return Err(invalid("channelAccountId", "Name the Channel account the message came to; only email comes without one.").into());
    } else if !importing && principal != PrincipalKind::Provider {
        return Err(ToolError::forbidden("Only the email provider reports email that came on no Channel account; an App reports messages for a Channel it registered.").into());
    }
    let mailbox_id = opt(input, "mailboxId").map(str::to_owned);
    if mailbox_id.is_some() && (account.is_some() || input_channel != Some("email")) {
        return Err(invalid("mailboxId", "Only email comes from a connected mailbox.").into());
    }
    let direction = opt(input, "direction");
    if direction == Some("outbound") && mailbox_id.is_none() && !extra.business_app && !quiet {
        return Err(invalid("direction", "Only mail synced from a connected mailbox is reported as sent.").into());
    }
    let outbound = direction == Some("outbound") || extra.business_app;
    let channel = account.as_ref().map_or_else(|| "email".to_owned(), |a| s(a, "channel"));
    let external_id = opt(input, "externalId").unwrap_or_default().to_owned();
    let repeat = match &account {
        Some(a) => {
            one_of(
                db,
                "SELECT * FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND external_id = $4",
                &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(a)), p(external_id.as_str())],
            )
            .await?
        }
        None => {
            one_of(
                db,
                "SELECT * FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id IS NULL AND channel = 'email' AND direction = $5 AND external_id = $4 AND $3::uuid IS NULL",
                &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), Param::Null, p(external_id.as_str()), p(if outbound { "outbound" } else { "inbound" })],
            )
            .await?
        }
    };
    if let Some(repeat) = repeat {
        ctx.activity.event(BusinessEventInput::new("conversations.inbound.repeated", json_map(json!({ "messageId": id_of(&repeat), "externalId": external_id }))));
        return Ok(repeat);
    }
    let at = opt(input, "at").filter(|at| parse_instant_ms(at).is_none_or(|at| at <= deps.now())).map_or_else(|| iso_ms(deps.now()), str::to_owned);
    let raw_from = opt(input, "from").unwrap_or_default();
    let from = if channel == "email" { madops_base::shared::js::to_lower(trim(raw_from)) } else { raw_from.to_owned() };
    let to_list = input.get("to").map(strings);
    let cc_list = input.get("cc").map(strings);
    let bcc_list = input.get("bcc").map(strings);
    let party = if !outbound {
        from.clone()
    } else if mailbox_id.is_some() {
        let mut own = vec![from.clone()];
        if let Some(address) = opt(input, "mailboxAddress").filter(|a| !a.is_empty()) {
            own.push(madops_base::shared::js::to_lower(trim(address)));
        }
        let mut recipients = to_list.clone().unwrap_or_default();
        recipients.extend(cc_list.clone().unwrap_or_default());
        recipients.extend(bcc_list.clone().unwrap_or_default());
        mailbox_party(ctx, &own, &recipients).await?
    } else {
        to_list.as_ref().and_then(|t| t.first()).map(|t| madops_base::shared::js::to_lower(trim(t))).unwrap_or_default()
    };
    if is_phone_channel(&channel)
        && !party.is_empty()
        && one_of(
            db,
            "SELECT 1 FROM channel_accounts WHERE sub_account_id = $1 AND account_id = $2 AND address = $3 AND deleted_at IS NULL LIMIT 1",
            &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(party.as_str())],
        )
        .await?
        .is_some()
    {
        return Err(crate::calls::own_number().into());
    }

    let from_team = account.is_none() && !outbound && !quiet && (input.get("fromTeam") == Some(&Value::Bool(true)) || crate::calls::users_own(ctx, &from).await?);
    let named = match (opt(input, "name"), &extra.last_name) {
        (Some(name), None) => split_name(name),
        (name, last) => SplitName { first_name: name.map(str::to_owned), last_name: last.clone() },
    };
    let brings_name = !outbound && !extra.by_visitor && named != SplitName::default();
    let mut nameless = false;
    let mut answered: Option<Row> = None;
    if let Some(reply_to) = opt(input, "inReplyToMessageId").filter(|_| !from_team) {
        if let Some(first) = message_row(db, &place, reply_to, false).await? {
            nameless = hold_sender(ctx, db, &place, &s(&first, "contact_id"), brings_name, false).await?;
            answered = message_row(db, &place, reply_to, false).await?.filter(|m| get(m, "deleted_at").is_null());
        }
    }
    let matched = match &answered {
        Some(a) => Matched { contact_id: s(a, "contact_id"), also_matched: Vec::new(), verified: true },
        None => {
            let (matched, needs_name) = held_sender(
                ctx,
                db,
                &place,
                account.as_ref(),
                &channel,
                &party,
                named.first_name.as_deref(),
                named.last_name.as_deref(),
                extra.username.as_deref(),
                mailbox_id.is_some() && input.get("newSenders") != Some(&Value::Bool(true)),
                extra.shared.as_ref().is_some_and(|s| s["kind"] == "ad"),
                from_team,
                brings_name,
                extra.own_phone.is_some(),
                extra.attribution.as_ref(),
            )
            .await?;
            nameless = needs_name;
            matched
        }
    };
    let Matched { contact_id, also_matched, verified } = matched;
    let sent_from = opt(input, "sentFrom").filter(|_| account.is_none());
    let verified = verified && sent_from.is_none();
    if nameless {
        name_nameless(ctx, &contact_id, &named, answered.is_some().then_some(from.as_str())).await?;
    }
    if let Some(phone) = &extra.own_phone {
        crate::calls::keep_own_phone(ctx, &contact_id, phone).await?;
    }
    let account_id = account.as_ref().map(id_of);
    let (conversation, made) = match &answered {
        Some(a) => {
            queue_for_contact(db, &contact_id).await?;
            let row = one_of(
                db,
                "SELECT * FROM conversations WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL FOR UPDATE",
                &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(s(a, "conversation_id"))],
            )
            .await?;
            match row.filter(|row| channel == "live-chat" || !unproven_chat(row)) {
                Some(row) => (row, false),
                None => conversation_for(ctx, db, &place, &contact_id, &channel, None, &ConversationExtra::default()).await?,
            }
        }
        None => {
            let post_id = extra.comment.clone().filter(|_| !crate::catalogue::COMMENTS_IN_THREAD.contains(&channel.as_str()));
            let room = ConversationExtra {
                contact_verified: Some(verified),
                also_matched: Some(also_matched.clone()),
                post_id,
                chat_handle: if channel == "live-chat" { Some(from.clone()) } else { None },
            };
            conversation_for(ctx, db, &place, &contact_id, &channel, account_id.as_deref(), &room).await?
        }
    };
    let conversation_id = id_of(&conversation);
    let spam = s(&conversation, "status") == "spam";

    let attachments = input.get("attachments").and_then(Value::as_array).cloned().unwrap_or_default();
    let stored = opt(input, "storedAttachments").map(|reference| (reference, external_id.as_str()));
    let files = receive_files(deps, ctx, &conversation_id, &contact_id, &attachments, &extra.flagged, stored, mailbox_id.is_some()).await?;
    let blocked_count = files.iter().filter(|f| madops_base::js::truthy(get(f, "blocked"))).count();
    let body = opt(input, "body").unwrap_or("").to_owned();
    let consent = if outbound || quiet || extra.comment.is_some() || sent_from.is_some() {
        None
    } else {
        let trashed = answered.is_some() && madops_base::record::state::find_records(db, &place, std::slice::from_ref(&contact_id), false).await?.get(&contact_id).is_none_or(|c| c.deleted_at.is_some());
        let proven = channel != "live-chat" || principal == PrincipalKind::Member;
        let known = Some(contact_id.as_str()).filter(|_| proven && !trashed);
        crate::calls::consent_read(ctx, known, &channel, &from, &body, &at, extra.opt_out.as_deref()).await?
    };
    let hears = match &mailbox_id {
        _ if quiet => false,
        Some(mailbox_id) => ticket_hears(ctx, db, &place, &conversation_id, mailbox_id).await?,
        None => !outbound,
    };
    let ticket = if !hears {
        None
    } else if outbound {
        open_ticket_of(db, &place, &conversation_id).await?
    } else {
        crate::tickets::ticket_on_inbound(ctx, db, &place, &conversation_id, madops_base::js::date_parse(&at).unwrap_or_default()).await?
    };
    let answers_reminder = !spam && files.is_empty() && consent.as_ref().is_some_and(|c| !c.about_consent()) && confirms_appointment(ctx, db, &place, &conversation_id, &contact_id, &channel, &from, &body, extra.in_reply_to.as_ref()).await?;
    let mut details: Vec<String> = Vec::new();
    if blocked_count > 0 {
        let who = if blocked_count == 1 { "A file was".to_owned() } else { format!("{blocked_count} files were") };
        details.push(format!("{who} blocked by the scan: not shown and not filed."));
    }
    if let Some(d) = &extra.status_detail {
        details.push(d.clone());
    }
    if let Some(sender) = sent_from {
        details.push(format!("{sender} sent it for them."));
    }
    let may_opt_out = consent.as_ref().is_some_and(crate::calls::ConsentReading::may_opt_out);
    if may_opt_out {
        details.push(crate::calls::MAY_OPT_OUT.to_owned());
    }
    let joined = details.join(" ");
    let default_to: Vec<String> = match &account {
        Some(a) => vec![text(a, "address").unwrap_or_else(|| s(a, "name"))],
        None => vec![String::new()],
    }
    .into_iter()
    .filter(|a| !a.is_empty())
    .collect();
    let message = insert_message(
        db,
        &place,
        &NewMessage {
            conversation_id: conversation_id.clone(),
            contact_id: contact_id.clone(),
            kind: "message".to_owned(),
            direction: if outbound { "outbound" } else { "inbound" }.to_owned(),
            channel: channel.clone(),
            channel_account_id: account_id.clone(),
            mailbox_id: mailbox_id.clone(),
            taken_at: mailbox_id.as_ref().map(|_| iso_ms(deps.now())),
            from: Some(from.clone()),
            to: to_list.clone().unwrap_or(default_to),
            cc: cc_list.unwrap_or_default(),
            bcc: bcc_list.unwrap_or_default(),
            subject: opt(input, "subject").map(str::to_owned),
            body: body.clone(),
            html: opt(input, "html").map(str::to_owned),
            status: if outbound { "sent" } else { "received" }.to_owned(),
            status_detail: if joined.is_empty() { None } else { Some(joined) },
            status_reason: may_opt_out.then(|| "may-opt-out".to_owned()),
            at: Some(at.clone()),
            author: if extra.business_app { account_id.clone().map(|id| ("business-app".to_owned(), id)) } else { None },
            external_id: Some(external_id.clone()),
            attachment_ids: files.iter().map(id_of).collect(),
            ticket_id: ticket.as_ref().filter(|t| matches!(s(t, "status").as_str(), "open" | "waiting")).map(id_of),
            social_comment: extra.comment.as_ref().map(|post| json!({ "postId": post, "hidden": false, "privateReplyId": null })),
            in_reply_to: extra.in_reply_to.clone(),
            shared: extra.shared.clone(),
            authentication: if channel == "email" && !outbound { input.get("authentication").cloned().filter(|a| !a.is_null()) } else { None },
            ..NewMessage::default()
        },
        ctx.now(),
    )
    .await?;
    let Some(mut message) = message else { return Err(busy("This message is being stored by another call. Retry.")) };
    if let Some(a) = account.as_ref().filter(|a| s(a, "channel") == "sms" && !outbound && !importing && principal == PrincipalKind::Provider) {
        let price = deps.guide_price();
        let base = if files.is_empty() { "sms.in" } else { "mms.in" };
        let item = received_item(price.as_ref(), base, get(a, "address").as_str());
        let quantity = if files.is_empty() { text_segments(&body, None).segments.max(1) } else { 1 };
        let mut usage = json!({ "key": format!("conversations:receive:{}", id_of(&message)), "item": item, "quantity": quantity, "providerRef": external_id });
        if get(a, "own_account") == &Value::Bool(true) {
            usage["ownAccount"] = json!(true);
        }
        record_usage(&ctx.activity, &usage, UsageWhere::default())?;
    }
    if mailbox_id.is_some() {
        db.execute(
            "UPDATE message_attachments SET message_id = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])",
            &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), arr(&files.iter().map(id_of).collect::<Vec<_>>()), p(id_of(&message))],
        )
        .await?;
    } else {
        file_attachments(ctx, deps, db, &place, &files, &id_of(&message), &contact_id, &files.iter().map(|f| (id_of(f), None)).collect()).await?;
    }

    let mut private_mail = mailbox_id.is_some();
    let mut waiting: Option<Row> = None;
    if extra.history {
        let last_at = match get(&conversation, "last_activity_at") {
            Value::Null => None,
            v => Some(madops_base::js::date_parse(&str_of(v))),
        };
        let message_at = madops_base::js::date_parse(&str_of(get(&message, "at")));
        let later = matches!((message_at, last_at), (Some(m), Some(Some(l))) if m >= l);
        if made || last_at.is_none() || later {
            let set = if made { sets(vec![("status", json!("closed"))]) } else { Map::new() };
            let after = touch_conversation(db, &place, &conversation, &message, set).await?;
            log_object(ctx, &CONVERSATION, if made { None } else { Some(&conversation) }, &after);
        }
    } else if mailbox_id.is_none() {
        let mut set = sets(vec![
            ("status", if answers_reminder && !made { get(&conversation, "status").clone() } else { json!(if spam { "spam" } else { "open" }) }),
            ("snoozed_until", if answers_reminder { get(&conversation, "snoozed_until").clone() } else { Value::Null }),
            ("unread_count", if quiet || outbound || answers_reminder { json!(get(&conversation, "unread_count").as_f64().unwrap_or(f64::NAN)) } else { unread_plus_one(&conversation) }),
        ]);
        if !also_matched.is_empty() {
            set.insert("also_matched_contact_ids".into(), json!(also_matched));
        }
        match extra.reply_channel.clone() {
            Some(asked) => set.insert("reply_channel".into(), asked),
            None if quiet || outbound || channel == "live-chat" => None,
            None => set.insert("reply_channel".into(), Value::Null),
        };
        if !made {
            set.insert("contact_verified".into(), json!(verified && madops_base::js::truthy(get(&conversation, "contact_verified"))));
        }
        let after = touch_conversation(db, &place, &conversation, &message, set).await?;
        log_object(ctx, &CONVERSATION, if made { None } else { Some(&conversation) }, &after);
        waiting = Some(after);
    } else {
        if made {
            log_object(ctx, &CONVERSATION, None, &conversation);
        }
        let noted = principal == PrincipalKind::Provider
            && one_of(db, "SELECT public.conversation_private_activity_note($1) AS noted", &[p(id_of(&message))]).await?.is_some_and(|n| get(&n, "noted") == &Value::Bool(true));
        private_mail = principal != PrincipalKind::Provider || noted;
        if !noted {
            db.execute(
                "UPDATE conversations SET last_activity_at = greatest(last_activity_at, $4) WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(conversation_id.as_str()), crate::util::pv(get(&message, "at"))],
            )
            .await?;
        }
        let told = |key: &str| input.get(key) == Some(&Value::Bool(true));
        if !private_mail && !outbound && !spam && !quiet && !from_team && !told("history") && !told("automated") {
            waiting = Some(if s(&conversation, "status") == "open" {
                conversation.clone()
            } else {
                let after = update_object(db, &place, &CONVERSATION, &conversation_id, &sets(vec![("status", json!("open")), ("snoozed_until", Value::Null)])).await?;
                log_object(ctx, &CONVERSATION, Some(&conversation), &after);
                after
            });
        }
    }
    log_object(ctx, &MESSAGE, None, &message);

    if outbound {
        if let Some(ticket) = ticket.as_ref().filter(|_| input.get("automated") != Some(&Value::Bool(true))) {
            ticket_answered(ctx, db, &place, ticket, &at).await?;
        }
        return Ok(message);
    }
    if let Some(consent) = &consent {
        if !crate::calls::consent_apply(ctx, consent, private_mail).await? {
            let detail = [text(&message, "status_detail").unwrap_or_default().as_str(), crate::calls::MAY_OPT_OUT].join(" ");
            message = set_status(Some(ctx), db, &place, &message, "received", Some(trim(&detail)), None, Some("may-opt-out")).await?;
        }
    }
    let told = !spam && !quiet && input.get("automated") != Some(&Value::Bool(true));
    if told && private_mail {
        let mut data = json!({ "contactId": contact_id, "channel": channel, "at": iso_at(&message, "at") });
        if !from_team && input.get("history") != Some(&Value::Bool(true)) {
            let told = who_hears(ctx, db, &place, &conversation, None, Some(id_of(&message).as_str())).await?;
            data["notify"] = json!({
                "userIds": told.theirs,
                "kind": "message.new",
                "title": "New message",
                "recordId": conversation_id,
                "recordKind": "conversation",
                "messageId": id_of(&message),
            });
        }
        event_for(ctx, "conversations.message.received-privately", Some(&contact_id), data);
    } else if told {
        let masked = hide_secrets(&body);
        let mut data = json!({
            "messageId": id_of(&message),
            "conversationId": conversation_id,
            "contactId": contact_id,
            "channel": channel,
            "channelAccountId": account_id,
            "at": iso_at(&message, "at"),
            "body": madops_base::shared::js::slice(&masked, 0, Some(4000)),
            "subject": opt(input, "subject"),
            "attachments": files.iter().filter(|f| !madops_base::js::truthy(get(f, "blocked"))).count(),
        });
        if let Some(post) = &extra.comment {
            data["postId"] = json!(post);
        }
        if input.get("history") == Some(&Value::Bool(true)) && mailbox_id.is_some() {
            data["history"] = json!(true);
        } else if wrote_first(db, &place, &contact_id, &id_of(&message)).await? {
            data["first"] = json!(true);
        }
        if answers_reminder {
            data["answersReminder"] = json!(true);
        } else if let Some(waiting) = &waiting {
            let told = who_hears(ctx, db, &place, waiting, (extra.comment.is_none() && !from_team).then_some(from.as_str()), None).await?;
            data["notify"] = json!({
                "userIds": told.theirs,
                "others": told.others,
                "kind": "message.new",
                "title": if extra.comment.is_some() { "New comment" } else { "New message" },
                "body": madops_base::shared::js::slice(&masked, 0, Some(140)),
                "recordId": conversation_id,
            });
        }
        let kind = match &extra.comment {
            Some(_) => "conversations.comment.received",
            None if from_team => "conversations.message.received-from-team",
            None if channel == "sms" && !PHONE_SHAPED.is_match(&from) => "conversations.notice.received",
            None => "conversations.message.received",
        };
        event_for(ctx, kind, Some(&contact_id), data);
        if let Some(ad) = extra.shared.as_ref().filter(|s| s["kind"] == "ad") {
            let campaign = if ad["title"].is_null() { &ad["mediaId"] } else { &ad["title"] };
            let touch = json!({ "source": FROM_AD, "utm": { "source": channel, "medium": "paid", "campaign": campaign, "content": ad["mediaId"] } });
            ctx.activity.event(BusinessEventInput {
                record_kind: Some("message".to_owned()),
                record_id: Some(id_of(&message)),
                ..BusinessEventInput::new("conversations.ad.opened", json_map(json!({ "messageId": id_of(&message), "contactId": contact_id, "touch": touch })))
            });
        }
    }
    Ok(message)
}

const ANSWER_REMINDER: &str = "calendars.reminders.answer";
const LONGEST_ANSWER: usize = 40;

#[allow(clippy::too_many_arguments)]
async fn confirms_appointment(ctx: &Ctx, db: &Db, place: &Place, conversation_id: &str, contact_id: &str, channel: &str, from: &str, body: &str, names: Option<&Value>) -> Result<bool, Error> {
    if !matches!(channel, "sms" | "whatsapp") || trim(body).is_empty() || trim(body).chars().count() > LONGEST_ANSWER {
        return Ok(false);
    }
    let to = match channel {
        "whatsapp" if !is_e164(from) => Param::Null,
        "whatsapp" => arr(&whatsapp_forms(from)),
        _ => arr(&[from.to_owned()]),
    };
    let last = rows_of(
        db,
        "SELECT id, purpose, external_id FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id = $3 AND channel IN ($4, CASE $4 WHEN 'sms' THEN 'mms' ELSE $4 END)
           AND ($5::text[] IS NULL OR to_addresses && $5::text[])
           AND direction = 'outbound' AND kind = 'message' AND deleted_at IS NULL AND status NOT IN ('scheduled', 'cancelled', 'blocked', 'failed') ORDER BY at DESC, id DESC LIMIT 20",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(conversation_id), p(channel), to],
    )
    .await?;
    let about_bookings = last.iter().take_while(|m| text(m, "purpose").as_deref() == Some("informational:bookings")).count();
    let named = names.and_then(|n| n["externalId"].as_str()).and_then(|id| last.iter().find(|m| text(m, "external_id").as_deref() == Some(id)));
    let ids: Vec<String> = named.map_or_else(|| last.iter().take(about_bookings + 1).map(id_of).collect(), |m| vec![id_of(m)]);
    if ids.is_empty() {
        return Ok(false);
    }
    match call_tool(ctx, ANSWER_REMINDER, json!({ "contactId": contact_id, "messageIds": ids, "reply": body }), None).await? {
        madops_base::context::CallResult::Ok { data, .. } => Ok(data.get("bookingId").is_some_and(Value::is_string)),
        madops_base::context::CallResult::Err(error) if error.code == ErrorCode::UnknownTool => Ok(false),
        madops_base::context::CallResult::Err(error) => Err(error.into()),
    }
}

async fn wrote_first(db: &Db, place: &Place, contact_id: &str, message_id: &str) -> Result<bool, Error> {
    Ok(one_of(
        db,
        "SELECT 1 FROM records r WHERE r.sub_account_id = $1 AND r.account_id = $2 AND r.id = $3 AND r.created_at > now() - interval '1 hour'
            AND NOT EXISTS (SELECT 1 FROM messages m WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.contact_id = $3 AND m.id <> $4 AND m.direction = 'inbound' AND m.deleted_at IS NULL)",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(contact_id), p(message_id)],
    )
    .await?
    .is_some())
}

async fn add_feedback(deps: &Deps, ctx: &Ctx, input: &Value) -> Result<Row, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = opt(input, "contactId").unwrap_or_default().to_owned();
    madops_base::record::state::hold_records(db, &place, std::slice::from_ref(&contact_id)).await?;
    let found = madops_base::record::state::find_records(db, &place, std::slice::from_ref(&contact_id), false).await?;
    if !found.get(&contact_id).is_some_and(|c| c.kind == "contact") || !sees_contact(ctx, db, &place, &contact_id).await? {
        return Err(not_found().into());
    }
    db.query("SELECT pg_advisory_xact_lock(hashtextextended('conversations.contact:' || $1, 0))", &[p(contact_id.as_str())]).await?;
    let external_id = opt(input, "externalId").unwrap_or_default().to_owned();
    let repeat = one_of(
        db,
        "SELECT * FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id IS NULL AND kind = $3 AND external_id = $4",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(FEEDBACK), p(external_id.as_str())],
    )
    .await?;
    if let Some(repeat) = repeat {
        ctx.activity.event(BusinessEventInput::new("conversations.inbound.repeated", json_map(json!({ "messageId": id_of(&repeat), "externalId": external_id }))));
        return Ok(repeat);
    }
    let (conversation, made) = conversation_for(ctx, db, &place, &contact_id, FEEDBACK, None, &ConversationExtra::default()).await?;
    let spam = s(&conversation, "status") == "spam";
    let at = iso_ms(deps.now());
    let body = opt(input, "body").unwrap_or("").to_owned();
    let rating = input.get("rating").cloned();
    let message = insert_message(
        db,
        &place,
        &NewMessage {
            conversation_id: id_of(&conversation),
            contact_id: contact_id.clone(),
            kind: FEEDBACK.to_owned(),
            direction: "inbound".to_owned(),
            channel: FEEDBACK.to_owned(),
            subject: opt(input, "subject").map(str::to_owned),
            body: body.clone(),
            status: "received".to_owned(),
            at: Some(at.clone()),
            external_id: Some(external_id),
            rating: rating.clone(),
            ..NewMessage::default()
        },
        ctx.now(),
    )
    .await?
    .ok_or_else(|| Error::other("a new feedback entry came back empty"))?;
    let set = sets(vec![
        ("channel", get(&conversation, "channel").clone()),
        ("channel_account_id", get(&conversation, "channel_account_id").clone()),
        ("status", spam_or_open(&conversation)),
        ("snoozed_until", Value::Null),
        ("unread_count", unread_plus_one(&conversation)),
    ]);
    let after = touch_conversation(db, &place, &conversation, &message, set).await?;
    log_object(ctx, &CONVERSATION, if made { None } else { Some(&conversation) }, &after);
    log_object(ctx, &MESSAGE, None, &message);
    if !spam {
        let masked = hide_secrets(&body);
        let mut data = json!({
            "messageId": id_of(&message),
            "conversationId": id_of(&conversation),
            "contactId": contact_id,
            "rating": rating.unwrap_or(Value::Null),
            "body": madops_base::shared::js::slice(&masked, 0, Some(4000)),
        });
        let told = who_hears(ctx, db, &place, &after, None, None).await?;
        data["notify"] = json!({ "userIds": told.theirs, "others": told.others, "kind": "message.new", "title": "New feedback", "body": madops_base::shared::js::slice(&masked, 0, Some(140)), "recordId": id_of(&conversation) });
        event_for(ctx, "conversations.feedback.received", Some(&contact_id), data);
    }
    Ok(message)
}

pub async fn report_status(ctx: &Ctx, input: &Value) -> Result<Row, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let wanted = opt(input, "status").unwrap_or_default().to_owned();
    let error_code = opt(input, "errorCode");
    let reason = opt(input, "reason");
    let failure = crate::waiting::lost(&wanted);
    let block = if failure { crate::catalogue::carrier_block_code(error_code) } else { None };
    let marketing_off = failure && error_code == Some(crate::catalogue::WHATSAPP_MARKETING_OFF);
    let message = take_message(
        db,
        &place,
        opt(input, "messageId").unwrap_or_default(),
        Take { lock_contacts: block.is_some() || marketing_off, ..Take::new("This message's Contact is being merged; send the report again.") },
    )
    .await?;
    let Some(message) = message.filter(|m| s(m, "direction") == "outbound") else { return Err(not_found().into()) };
    let channel = s(&message, "channel");
    match text(&message, "channel_account_id") {
        None => {
            if channel != "email" || ctx.tenant.principal.kind != PrincipalKind::Provider {
                return Err(not_found().into());
            }
        }
        Some(account_id) => {
            let account = crate::objects::load_object(db, &place, &crate::objects::CHANNEL_ACCOUNT, &account_id, false).await?;
            let reports = match &account {
                None => false,
                Some(a) => crate::tools::channels::reports_for(db, &place, ctx, a).await?,
            };
            if !reports {
                return Err(not_found().into());
            }
        }
    }
    if wanted == "complained" && channel != "email" {
        return Err(invalid("status", "Only an email is marked as spam; this message is not one.").into());
    }
    let order = ["queued", "scheduled", "sent", "delivered", "read", "complained"];
    let current = s(&message, "status");
    let settled: &[&str] = if wanted == "sent" { &["failed", "undelivered"] } else { &[] };
    let backwards = madops_base::shared::delivery::reported_state(&order, &current, &wanted, settled) != wanted;
    let status = if backwards { current.clone() } else { wanted.clone() };
    let detail: Option<String> = if failure {
        match &block {
            Some(code) => Some(crate::catalogue::carrier_blocked(code)),
            None => Some(crate::catalogue::delivery_error(&channel, error_code, reason).unwrap_or_else(|| {
                format!(
                    "The provider could not deliver it{}{}.",
                    reason.filter(|r| !r.is_empty()).map(|r| format!(": {r}")).unwrap_or_default(),
                    error_code.filter(|c| !c.is_empty()).map(|c| format!(" (error {c})")).unwrap_or_default()
                )
            })),
        }
    } else if status == "sent" {
        Some("Sent; delivery is not yet confirmed by the provider.".to_owned())
    } else if status == "complained" {
        Some("They marked it as spam, so email from this business no longer goes to them.".to_owned())
    } else {
        None
    };
    let detail_value = detail.as_ref().map_or(Value::Null, |d| json!(d));
    if status == current && (backwards || *get(&message, "status_detail") == detail_value) {
        return Ok(message);
    }
    let kept_detail = text(&message, "status_detail");
    let after = set_status(Some(ctx), db, &place, &message, &status, if backwards { kept_detail.as_deref() } else { detail.as_deref() }, None, None).await?;
    db.execute(
        "UPDATE message_dispatches SET state = CASE WHEN state IN ('sending', 'uncertain', 'pending') THEN 'sent' ELSE state END, settled_at = coalesce(settled_at, now())
    WHERE sub_account_id = $1 AND account_id = $2 AND message_id = $3",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(&message))],
    )
    .await?;
    let contact_id = text(&message, "contact_id").filter(|c| !c.is_empty());
    let to = strings(get(&message, "to_addresses")).into_iter().next().filter(|t| !t.is_empty());
    let mut whose_stop = contact_id.clone();
    if block.is_some() || marketing_off {
        if let (Some(id), Some(to)) = (&contact_id, &to) {
            if !contact_of(ctx, id).await.ok().flatten().is_some_and(|c| is_own_address(&c, to)) {
                let theirs = if is_e164(to) { contacts_with(ctx, "phone", to).await.unwrap_or_default() } else { Vec::new() };
                let ids: Vec<String> = theirs.iter().filter_map(|c| c.get("id").and_then(Value::as_str).map(str::to_owned)).collect();
                whose_stop = crate::store::newest_holder(db, &place, &ids).await?;
            }
        }
    }
    let withdraw = |more: Value| {
        let mut ask = Map::new();
        if let Some(c) = &whose_stop {
            ask.insert("contactId".into(), json!(c));
        }
        if let Some(t) = &to {
            ask.insert("destination".into(), destination_for(&channel, t));
        }
        for (k, v) in json_map(more) {
            ask.insert(k, v);
        }
        Value::Object(ask)
    };
    if let Some(code) = block.as_ref().filter(|_| to.is_some() && (channel == "sms" || channel == "mms")) {
        call_tool(
            ctx,
            "consent.withdraw",
            withdraw(json!({
                "kind": "carrier-block",
                "channel": "sms",
                "method": "carrier",
                "note": format!("The carrier blocked this sender after STOP (error {code}); the person must text START to get texts again."),
            })),
            None,
        )
        .await?
        .answered()?;
    }
    if marketing_off && channel == "whatsapp" && to.is_some() {
        call_tool(
            ctx,
            "consent.withdraw",
            withdraw(json!({
                "channel": "whatsapp",
                "purpose": "marketing",
                "method": "network",
                "note": "WhatsApp reported that the person turned off marketing messages from this business (error 131050).",
                "at": opt(input, "at").map_or_else(|| iso_ms(ctx.now()), str::to_owned),
            })),
            None,
        )
        .await?
        .answered()?;
    }
    if wanted == "failed" && current != "failed" && (channel == "sms" || channel == "mms") {
        let exempt = crate::catalogue::FAILED_FEE_EXEMPT.contains(&error_code.unwrap_or(""));
        record_usage(
            &ctx.activity,
            &json!({ "key": format!("conversations:failed:{}", id_of(&message)), "item": crate::catalogue::FAILED_TEXT, "quantity": if exempt { 0 } else { 1 }, "replaces": format!("conversations:send:{}", id_of(&message)) }),
            UsageWhere::default(),
        )?;
    }
    let mut told = json_map(json!({ "messageId": id_of(&message), "status": status, "errorCode": block.or_else(|| error_code.map(str::to_owned)), "contactId": contact_id, "channel": channel }));
    told.extend(json_map(whose(&message, &status)));
    event_for(ctx, "conversations.message.status", contact_id.as_deref(), Value::Object(told));
    Ok(after)
}

pub fn inbound_input() -> z::Schema {
    z::object([
        ("channelAccountId", id().optional()),
        ("channel", channel_kind().optional()),
        ("name", z::string().trim().min(1.0).max(200.0).optional()),
        ("to", z::array(z::string()).optional()),
        ("cc", z::array(z::string()).optional()),
        ("bcc", z::array(z::string()).optional()),
        ("subject", z::string().optional()),
        ("html", z::string().optional()),
        ("inReplyToMessageId", id().optional()),
        ("mailboxId", id().optional()),
        ("mailboxAddress", z::string().max(320.0).optional()),
        ("direction", z::enumeration(&["inbound", "outbound"]).optional()),
        ("history", z::boolean().optional()),
        ("from", z::string().trim().min(1.0)),
        ("body", z::string().default(json!(""))),
        ("externalId", z::string().min(1.0).max(500.0)),
        ("at", instant().optional()),
        (
            "attachments",
            z::array(z::object([("fileName", z::string().min(1.0)), ("contentType", z::string().min(1.0)), ("contentBase64", z::string()), ("blocked", z::boolean().optional())])).max(10.0).optional(),
        ),
        ("storedAttachments", z::string().optional()),
        ("authentication", crate::schemas::sender_authentication().optional()),
        ("automated", z::boolean().optional()),
        ("fromTeam", z::boolean().optional()),
        ("newSenders", z::boolean().optional()),
        ("sentFrom", z::string().max(320.0).optional()),
    ])
}

pub fn status_input() -> z::Schema {
    z::object([
        ("messageId", id()),
        ("status", z::enumeration(&["sent", "delivered", "read", "failed", "undelivered", "complained"])),
        ("reason", z::string().max(1000.0).optional()),
        ("errorCode", z::string().max(40.0).optional()),
    ])
}

pub fn call_add_input() -> z::Schema {
    z::object([
        ("contactId", id()),
        ("fromChatId", id().optional().describe("The website chat it was placed from: a call that reaches the Contact answers that one.")),
        ("channelAccountId", id().optional()),
        ("kind", z::enumeration(&["call", "voicemail"]).default(json!("call"))),
        ("from", z::string().trim().min(1.0).max(200.0)),
        ("to", z::string().trim().min(1.0).max(200.0)),
        ("at", instant().optional()),
        ("statusDetail", z::string().trim().max(1000.0).nullable().optional()),
        (
            "call",
            z::object([
                ("callId", id()),
                ("direction", z::enumeration(&["inbound", "outbound"])),
                ("result", z::string().trim().min(1.0).max(200.0)),
                ("durationSeconds", z::number().int().nonnegative().nullable().default(Value::Null)),
                ("answeredBy", id().nullable().default(Value::Null)),
                ("answeredAt", instant().optional()),
                ("placedBy", id().nullable().default(Value::Null)),
                ("recording", z::boolean().default(json!(false))),
                ("transcript", z::string().nullable().default(Value::Null)),
                ("outcome", z::string().nullable().default(Value::Null)),
                ("notes", z::string().optional()),
                ("spam", z::boolean().default(json!(false))),
                ("logged", z::boolean().default(json!(false))),
                ("recordingState", z::enumeration(&["none", "kept", "stopped", "expired", "not-consented", "failed"]).default(json!("none"))),
                ("recordingUnavailable", z::literal(true).optional()),
                ("noVoicemail", z::literal(true).optional()),
                ("transcriptNote", z::string().nullable().default(Value::Null)),
                ("byAiAgent", z::boolean().default(json!(false))),
                ("aiAgentName", z::string().max(200.0).optional()),
            ]),
        ),
    ])
}

fn feedback_input() -> z::Schema {
    z::object([
        ("contactId", id()),
        ("body", z::string().trim().min(1.0).max(20_000.0)),
        ("rating", z::number().int().min(1.0).max(5.0).optional()),
        ("subject", z::string().trim().min(1.0).max(500.0).optional()),
        ("externalId", z::string().min(1.0).max(500.0)),
    ])
}

async fn inbound_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let row = add_inbound(&deps, &ctx, &input, InboundExtra::default()).await?;
    message_out(db_of(&ctx)?, &place_of(&ctx.tenant)?, &row, &ctx.visibility).await
}

async fn feedback_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let row = add_feedback(&deps, &ctx, &input).await?;
    message_out(db_of(&ctx)?, &place_of(&ctx.tenant)?, &row, &ctx.visibility).await
}

async fn report_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = report_status(&ctx, &input).await?;
    if !ctx.activity.recorded() {
        ctx.activity.keep();
    }
    message_out(db_of(&ctx)?, &place_of(&ctx.tenant)?, &row, &ctx.visibility).await
}

async fn call_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let row = add_call(&deps, &ctx, &input).await?;
    message_out(db_of(&ctx)?, &place_of(&ctx.tenant)?, &row, &ctx.visibility).await
}

async fn stop_writing(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let conversation = visible_conversation(&ctx, db, &place, opt(&input, "conversationId").unwrap_or_default(), false, false).await?;
    let message = one_of(
        db,
        "SELECT * FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id = $3 AND kind = 'message' AND direction = 'inbound' AND deleted_at IS NULL
        AND mailbox_id IS NULL AND social_comment IS NULL AND ($4::uuid IS NULL OR id = $4::uuid) ORDER BY at DESC, id DESC LIMIT 1",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(&conversation)), p(opt(&input, "messageId"))],
    )
    .await?
    .ok_or_else(not_found)?;
    let (contact_id, channel, from) = (s(&conversation, "contact_id"), s(&message, "channel"), s(&message, "from_address"));
    let mut writer = [json!({ "from": from })];
    name_others(db, &place, &contact_id, std::slice::from_ref(&message), &mut writer).await?;
    let other = writer[0].get("otherAddress").is_some();
    let known = Some(contact_id.as_str()).filter(|id| !other && (channel != "live-chat" || from == member_handle(id)));
    let at = iso_at(&message, "at").unwrap_or_else(|| iso_ms(ctx.now()));
    let stop = strings(&input["stop"]);
    let mut recorded = true;
    for (_, by) in [("texts", "sms"), ("calls", "call")].into_iter().filter(|(asked, _)| stop.iter().any(|s| s == asked)) {
        let no = json!({ "contactId": known, "channel": by, "purpose": "marketing", "method": "written", "words": input["words"], "at": at });
        recorded &= match known {
            Some(_) => match call_tool(&ctx, "consent.withdraw", no, None).await? {
                madops_base::context::CallResult::Err(e) if e.code == ErrorCode::InvalidInput => false,
                answered => answered.into_result().map(|_| true)?,
            },
            None => false,
        };
    }
    if stop.is_empty() || stop.iter().any(|s| s == "conversation") {
        let reading = crate::calls::consent_read(&ctx, known, &channel, &from, "", &at, Some("STOP")).await?.filter(|r| !r.may_opt_out());
        recorded &= match reading {
            Some(mut reading) => {
                reading.words = opt(&input, "words").unwrap_or_default().to_owned();
                reading.method = "written";
                crate::calls::consent_apply(&ctx, &reading, false).await?
            }
            None => false,
        };
    }
    if !recorded || other {
        let detail = [text(&message, "status_detail").unwrap_or_default().as_str(), crate::calls::MAY_OPT_OUT].join(" ");
        set_status(Some(&ctx), db, &place, &message, "received", Some(trim(&detail)), None, Some("may-opt-out")).await?;
    }
    if !ctx.activity.recorded() {
        ctx.activity.keep();
    }
    Ok(json!({ "conversationId": id_of(&conversation), "channel": channel, "recorded": recorded }))
}

fn stop_writing_tool() -> Tool {
    record_tool(Tool {
        name: "conversations.stop-writing",
        title: "Stop writing to someone who asked",
        description: "Records that the person asked not to be written to: nothing more from you goes to them on this Channel, as after STOP. Call this when they ask for that, in any language; not when they only turn something down or say goodbye. When they ask not to be texted or called, say so in stop.",
        input: z::object([
            ("conversationId", id()),
            ("messageId", id().optional().describe("The message they asked in: whoever wrote it is not written to again. Without it, the last one written there")),
            ("words", z::string().trim().min(1.0).max(2_000.0).describe("What they wrote, word for word")),
            ("stop", z::array(z::enumeration(&["conversation", "texts", "calls"])).max(3.0).optional().describe("All they ask to end. conversation: your writing to them here, also when left out. texts: marketing texts and WhatsApp messages, when they ask it somewhere else; reminders of their appointments go on. calls: marketing calls and all calls by an AI agent; recorded reminders of their appointments go on")),
        ]),
        output: z::object([("conversationId", id()), ("channel", channel_kind()), ("recorded", z::boolean())]),
        tables: vec!["messages"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("consent.opt-outs.undo takes it back when they ask to hear from you again; texts go again after START."),
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        principals: vec![PrincipalKind::LiveAiAgent],
        includes: vec!["consent.replies.read", "consent.withdraw"],
        examples: vec![json!({ "conversationId": EXAMPLE_ID, "words": "Please don't write to me again." })],
        handler: handler(stop_writing),
        ..Tool::default()
    })
}

fn reported_tools() -> (Tool, Tool, Tool, Tool) {
    let edits = Permission { module: MODULE, action: RoleAction::Edit };
    let inbound = record_tool(Tool {
        name: "conversations.inbound.add",
        title: "Report an inbound message",
        description: "A message someone wrote to one of the Sub-account's Channel accounts, as its provider or an App's Channel reports it, or mail arriving at a reply domain (channel email, no Channel account). It joins the conversation of the Contact matched by normalised phone, email or handle (the newest with that address), or of a new Contact when nothing matches (mail from a connected mailbox makes one only with newSenders, which its sync gives for a person's mail to a shared mailbox); an email answering one of ours joins that message's conversation. An email from the business's own team (fromTeam, or a User's sign-in email) stays in the writer's own conversation, and no AI agent or workflow answers it. With sentFrom, the address a form of the business mailed it from, `from` is only the person that mail names: it opens a new conversation, proves nothing about them and changes no consent. A repeat of the provider's externalId adds nothing. An opt-out word, START after a carrier's block and a YES to a waiting double opt-in are recorded in the consent ledger. The exact answer an appointment's reminder asked for confirms that appointment and leaves the conversation as it was. An Import writes past messages with their original time, with no Notification and no inbound event, including ones the business sent (direction outbound, matched by the first of `to`).",
        input: inbound_input(),
        output: message(),
        tables: vec!["messages", "conversations", "message_attachments", "channel_handles", "record_files", "owned_files", "record_file_blobs", "tickets", "conversation_private_activity"],
        action_class: ActionClass::Irreversible,
        permission: edits.clone(),
        principals: vec![PrincipalKind::App, PrincipalKind::Import, PrincipalKind::Provider],
        history: true,
        includes: vec!["contacts.upsert", "contacts.get", "contacts.update", "consent.replies.read", "consent.withdraw", "consent.record", "consent.confirm", crate::hears::ANSWERING, ANSWER_REMINDER],
        examples: vec![json!({ "channelAccountId": EXAMPLE_ID, "from": "+12025550143", "body": "Is my order ready?", "externalId": "SM0001" })],
        handler: handler(inbound_handler),
        ..Tool::default()
    });
    let feedback = record_tool(Tool {
        name: "conversations.feedback.add",
        title: "Add a Contact's feedback",
        description: "For a module's own job only (a review page's private feedback): puts what the Contact wrote on one of our own pages in their conversation (a new one when they have none) as an entry of kind feedback, on no Channel account, with the stars they gave (1 to 5) when the page asked for them. The conversation is unread and reopened as for a message, and those who hear of a new message are told; a reply goes on the Channel the conversation last used. A repeat of externalId adds nothing.",
        input: feedback_input(),
        output: message(),
        tables: vec!["messages", "conversations"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("What the Contact wrote stays in their conversation; delete the conversation to take it out."),
        permission: edits.clone(),
        principals: vec![PrincipalKind::System],
        examples: vec![json!({ "contactId": EXAMPLE_ID, "body": "The wait was too long.", "rating": 2, "externalId": "feedback:0001" })],
        handler: handler(feedback_handler),
        ..Tool::default()
    });
    let report = record_tool(Tool {
        name: "conversations.status.report",
        title: "Report a delivery state",
        description: "A provider's or App's report of a sent message's state: sent, delivered, read or failed, with the reason and the provider's error code. Email reports come from our email sending for its messages, which have no Channel account; a bounce is failed with the bounce kind as the reason, and a spam complaint is complained (email only), after delivered and read. States never go backwards. A carrier's 21610 (the number blocked this sender after STOP) also records the carrier's block in the consent ledger.",
        input: status_input(),
        output: message(),
        tables: vec!["messages", "message_dispatches", "conversations"],
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("A delivery state is what the provider reported; a later report corrects it."),
        permission: edits.clone(),
        principals: vec![PrincipalKind::App, PrincipalKind::Provider],
        examples: vec![json!({ "messageId": EXAMPLE_ID, "status": "delivered" })],
        handler: handler(report_handler),
        ..Tool::default()
    });
    let mut call_principals = PRINCIPALS.to_vec();
    call_principals.push(PrincipalKind::Provider);
    call_principals.push(PrincipalKind::Import);
    let calls = record_tool(Tool {
        name: "conversations.calls.add",
        title: "Add a call to a conversation",
        description: "Puts a call, a voicemail or a voicemail drop (an outbound voicemail) in the Contact's conversation, as the phone module reports it: an entry of kind call (or voicemail) holding the call, with statusDetail saying why it ended as it did. The same callId again updates that entry (a call that rang, then was answered and ended), so a call shows once. An inbound call nobody answered marks the conversation unread. The phone module calls it from its carrier's signed events and from calls.log; undoing it takes the entry out.",
        input: call_add_input(),
        output: message(),
        tables: vec!["messages", "conversations"],
        action_class: ActionClass::Reversible,
        permission: edits,
        principals: call_principals,
        history: true,
        examples: vec![json!({
            "contactId": EXAMPLE_ID,
            "channelAccountId": EXAMPLE_ID,
            "from": "+12025550143",
            "to": "+14155550100",
            "call": { "callId": EXAMPLE_ID, "direction": "inbound", "result": "missed" },
        })],
        handler: handler(call_handler),
        ..Tool::default()
    });
    (calls, inbound, feedback, report)
}

pub fn tools() -> Vec<Tool> {
    let (get_tool, text_count, window_check, list_tool) = read_tools();
    let (calls, inbound, feedback, report) = reported_tools();
    let mut all = vec![send_tool(), retry_tool(), calls, get_tool, text_count, window_check, list_tool, inbound, feedback, report, stop_writing_tool(), upload_tool()];
    all.extend(later_tools());
    all
}
