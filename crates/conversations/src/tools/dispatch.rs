// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use madops_base::attention::fix_page;
use madops_base::context::{BusinessEventInput, CallResult, Ctx};
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode};
use madops_base::json::iso_ms;
use madops_base::kit::{UsageWhere, record_usage};
use madops_base::record::util::EXAMPLE_ID;
use madops_base::record::{Place, db_of, place_of, record_tool};
use madops_base::secrets::secrets;
use madops_base::seams::engine::{SENDER_REFUSED, WEBHOOK_CHANNEL, dispatch_prepared, dispatch_ref, dispatch_settlement, dispatch_wait, sign_delivery};
use madops_base::shared::still_due::{STILL_DUE_TOOLS, StillDue, still_due_stop, told_in_trash};
use madops_base::shared::wallet_refusal::{is_wallet_refusal, wallet_not_sent, wallet_stop};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::calls::{SMS_ESTIMATE, call_tool, consent_channel, contact_of, destination_for, is_own_address, reached_at};
use crate::catalogue::{COMMENT_GONE, FAILED_FEE_EXEMPT, FAILED_TEXT, PRECHECK_BILLED, carrier_block_code, carrier_blocked, mms_as_link, rules_of};
use crate::deps::deps_of;
use crate::objects::{CHANNEL_ACCOUNT, MESSAGE, change_object, load_object};
use crate::providers::channels_of;
use crate::send_hours::{BULK_SENDING, SEND_WINDOWS, SETTINGS_GET, Wait, WaitAsk, window_wait};
use crate::store::{Take, forget_send_text, message_row, send_text_of, set_status, take_message};
use crate::tools::bulk::CANCELLED;
use crate::tools::channels::{APP_CHANNEL_PREFIX, SIGNING_SECRET_PURPOSE, account_key, apply_account_report, json_map};
use crate::tools::messages::{OUTCOME_UNKNOWN, TEXTING_HELD, wallet_item};
use crate::util::{Row, get, id_of, one_of, p, pv, rows_of, s, str_of, strings, text};

const MODULE: &str = "conversations";
const FILE_LINK: &str = "records.files.link";

fn place_ids(place: &Place) -> [madops_base::db::Param; 2] {
    [p(place.sub_account_id.as_str()), p(place.account_id.as_str())]
}

fn consent_of(message: &Row, to: &str) -> Value {
    let channel = s(message, "channel");
    let mut check = Map::new();
    check.insert("destination".into(), destination_for(&channel, to));
    if let Some(contact_id) = text(message, "contact_id").filter(|c| !c.is_empty()) {
        check.insert("contactId".into(), json!(contact_id));
    }
    json!({
        "channel": consent_channel(&channel),
        "purpose": text(message, "purpose").unwrap_or_else(|| "informational:conversation".to_owned()),
        "ai": get(message, "written_by_ai") == &Value::Bool(true),
        "trashed": told_in_trash(Some(get(message, "still_due"))),
        "checks": [check],
    })
}

fn attachment_count(message: &Row) -> usize {
    strings(get(message, "attachment_ids")).len()
}

fn charge_value(item: Option<(String, f64)>, none: String) -> Value {
    match item {
        Some((item, units)) => json!({ "item": item, "units": z::number_value(units) }),
        None => json!({ "none": none }),
    }
}

#[allow(clippy::too_many_arguments)]
fn charge_of(sent: &str, body: &str, own_carrier: bool, attachments: usize, to: &str, sent_body: &str, from: Option<&str>) -> Value {
    if sent.starts_with(APP_CHANNEL_PREFIX) || sent == WEBHOOK_CHANNEL {
        return json!({ "none": "the Wallet charges no message on an App's Channel" });
    }
    if own_carrier {
        return json!({ "none": "sent over the Sub-account's own carrier account" });
    }
    charge_value(wallet_item(Some(sent), body, attachments, Some(to), Some(sent_body), from), format!("the Wallet charges no {sent} message"))
}

async fn sender_of(db: &Db, place: &Place, id: &str) -> Result<Option<Value>, Error> {
    let [sub, account] = place_ids(place);
    let row = one_of(
        db,
        "SELECT principal_kind, principal_id, on_behalf_of, started_with FROM message_dispatches WHERE sub_account_id = $1 AND account_id = $2 AND message_id = $3",
        &[sub, account, p(id)],
    )
    .await?;
    let Some(row) = row.filter(|r| PrincipalKind::parse(&s(r, "principal_kind")).is_some()) else { return Ok(None) };
    let mut out = Map::new();
    out.insert("kind".into(), get(&row, "principal_kind").clone());
    out.insert("id".into(), get(&row, "principal_id").clone());
    if let Some(on_behalf_of) = text(&row, "on_behalf_of") {
        out.insert("onBehalfOf".into(), json!(on_behalf_of));
    }
    out.insert("tool".into(), json!("conversations.send"));
    if let Some(started_with) = text(&row, "started_with") {
        out.insert("startedWith".into(), json!(started_with));
    }
    Ok(Some(Value::Object(out)))
}

async fn shut_now(ctx: &Ctx, db: &Db, place: &Place, message: &Row) -> Result<Option<Wait>, Error> {
    let (Some(contact_id), "marketing") = (text(message, "contact_id"), s(message, "purpose").as_str()) else { return Ok(None) };
    let bulk = text(message, "bulk_job_id");
    if bulk.is_none() && sender_of(db, place, &id_of(message)).await?.is_none_or(|by| by["kind"] == PrincipalKind::User.as_str()) {
        return Ok(None);
    }
    let contact = match (contact_of(ctx, &contact_id).await?, strings(get(message, "to_addresses")).first()) {
        (Some(contact), Some(to)) => Some(reached_at(&contact, to)),
        (contact, _) => contact,
    };
    window_wait(ctx, db, place, &WaitAsk { purpose: "marketing", contact: contact.as_ref(), capped: false, quiet: &HashSet::new(), bulk_job_id: bulk.as_deref(), at: ctx.now() }).await
}

async fn files_of(db: &Db, place: &Place, ids: &[String]) -> Result<Vec<Value>, Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let [sub, account] = place_ids(place);
    let found = rows_of(
        db,
        "SELECT file_name, content_type, content FROM message_attachments WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND NOT blocked AND content IS NOT NULL",
        &[sub, account, crate::util::arr(ids)],
    )
    .await?;
    Ok(found
        .iter()
        .map(|f| {
            let content = crate::tools::messages::bytes_of(get(f, "content")).map_or_else(String::new, |b| STANDARD.encode(b));
            json!({ "fileName": s(f, "file_name"), "contentType": s(f, "content_type"), "contentBase64": content })
        })
        .collect())
}

async fn file_links(ctx: &Ctx, db: &Db, place: &Place, ids: &[String]) -> Result<Vec<String>, Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let [sub, account] = place_ids(place);
    let filed = rows_of(
        db,
        "SELECT file_id FROM message_attachments WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND NOT blocked AND file_id IS NOT NULL",
        &[sub, account, crate::util::arr(ids)],
    )
    .await?;
    let mut out = Vec::new();
    for f in &filed {
        let Some(file_id) = text(f, "file_id") else { continue };
        if let CallResult::Ok { data, .. } = call_tool(ctx, FILE_LINK, json!({ "fileId": file_id }), None).await? {
            out.push(data.get("url").map(str_of).unwrap_or_default());
        }
    }
    Ok(out)
}

async fn to_app(db: &Db, place: &Place, channel: &str, message: &Row, send: &Map<String, Value>, now: i64) -> Result<Option<Value>, Error> {
    let [sub, account] = place_ids(place);
    let provider = one_of(
        db,
        "SELECT webhook_url, signing_secret_id FROM channel_providers WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL",
        &[sub, account, p(madops_base::shared::js::slice(channel, APP_CHANNEL_PREFIX.encode_utf16().count() as i64, None))],
    )
    .await?;
    let Some(provider) = provider else { return Ok(None) };
    let secret = match text(&provider, "signing_secret_id") {
        None => None,
        Some(id) => secrets::get(db, &id, SIGNING_SECRET_PURPOSE).await?,
    };
    let Some(secret) = secret else { return Ok(None) };
    let mut body = Map::new();
    body.insert("type".into(), json!("message.outbound"));
    body.insert("messageId".into(), json!(id_of(message)));
    body.insert("conversationId".into(), get(message, "conversation_id").clone());
    body.insert("channel".into(), json!(channel));
    body.insert("channelAccountId".into(), get(message, "channel_account_id").clone());
    body.insert("to".into(), send.get("to").cloned().unwrap_or(Value::Null));
    body.insert("body".into(), send.get("body").cloned().unwrap_or(Value::Null));
    if let Some(media) = send.get("media") {
        body.insert("media".into(), media.clone());
    }
    let body = madops_base::json::stringify(&Value::Object(body));
    let mut headers = Map::new();
    headers.insert("content-type".into(), json!("application/json"));
    for (name, value) in sign_delivery(&secret, &id_of(message), now.div_euclid(1000), &body) {
        headers.insert(name.to_owned(), json!(value));
    }
    Ok(Some(json!({ "channel": WEBHOOK_CHANNEL, "to": get(&provider, "webhook_url"), "body": body, "headers": headers })))
}

async fn own_account(db: &Db, place: &Place, id: &str) -> Result<bool, Error> {
    let [sub, account] = place_ids(place);
    let row = one_of(db, "SELECT own_account FROM channel_accounts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[sub, account, p(id)]).await?;
    Ok(row.is_some_and(|r| get(&r, "own_account") == &Value::Bool(true)))
}

async fn sign_in_taken_back(ctx: &Ctx, db: &Db, place: &Place, channel_account_id: &str, now: i64) -> Result<(), Error> {
    let Some(account) = load_object(db, place, &CHANNEL_ACCOUNT, channel_account_id, true).await? else { return Ok(()) };
    if !get(&account, "deleted_at").is_null() || s(&account, "status") == "disconnected" {
        return Ok(());
    }
    apply_account_report(ctx, now, &account, &json!({ "status": "revoked", "reason": "its sign-in was taken back" })).await?;
    Ok(())
}

async fn wrote_from(db: &Db, place: &Place, contact_id: &str, channel_account_id: &str, address: Option<&str>) -> Result<bool, Error> {
    let Some(address) = address.filter(|a| !a.is_empty()) else { return Ok(false) };
    let [sub, account] = place_ids(place);
    let found = one_of(
        db,
        "SELECT EXISTS (SELECT 1 FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND channel_account_id = $4 AND direction = 'inbound' AND from_address = $5 AND deleted_at IS NULL)
         OR EXISTS (SELECT 1 FROM channel_handles WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND channel_account_id = $4 AND handle = $5) AS found",
        &[sub, account, p(contact_id), p(channel_account_id), p(address)],
    )
    .await?;
    Ok(found.is_some_and(|f| get(&f, "found") == &Value::Bool(true)))
}

async fn merge_echo(ctx: &Ctx, db: &Db, place: &Place, message: &Row, provider_id: &str) -> Result<(), Error> {
    if !madops_base::js::truthy(get(message, "channel_account_id")) {
        return Ok(());
    }
    let [sub, account] = place_ids(place);
    let holder = one_of(
        db,
        "SELECT * FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND external_id = $4 AND id <> $5 AND direction = 'outbound' AND deleted_at IS NULL",
        &[sub, account, pv(get(message, "channel_account_id")), p(provider_id), p(id_of(message))],
    )
    .await?;
    let Some(holder) = holder else { return Ok(()) };
    if text(&holder, "author_kind").as_deref() == Some("business-app") {
        let mut set = Map::new();
        set.insert("deleted_at".into(), json!(iso_ms(ctx.now())));
        set.insert("external_id".into(), Value::Null);
        set.insert("provider_id".into(), Value::Null);
        change_object(ctx, db, place, &MESSAGE, &holder, &set).await?;
    } else {
        let [sub, account] = place_ids(place);
        db.execute("UPDATE messages SET external_id = NULL, provider_id = NULL WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[sub, account, p(id_of(&holder))]).await?;
    }
    Ok(())
}

fn stop(status: &str, reason: &str) -> Value {
    json!({ "dispatch": { "stop": { "status": status, "reason": reason } } })
}

fn gone(reason: String) -> Value {
    json!({ "dispatch": { "gone": { "reason": reason } } })
}

fn optional(out: &mut Map<String, Value>, key: &str, value: &Value) {
    let empty = value.is_null() || value.as_array().is_some_and(Vec::is_empty);
    if !empty {
        out.insert(key.to_owned(), value.clone());
    }
}

#[allow(clippy::too_many_lines)]
async fn prepare(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = input.get("id").map(str_of).unwrap_or_default();
    let message = message_row(db, &place, &id, false).await?;
    let Some(message) = message.filter(|m| get(m, "deleted_at").is_null() && s(m, "direction") == "outbound") else {
        return Ok(gone("The message is gone.".to_owned()));
    };
    let status = s(&message, "status");
    if status != "queued" && status != "scheduled" {
        return Ok(gone(format!("The message is {status}.")));
    }
    let channel = s(&message, "channel");
    let Some(to) = strings(get(&message, "to_addresses")).into_iter().next() else {
        return Ok(stop("failed", "Not sent: the message names no one to send it to."));
    };
    let mut account: Option<Row> = None;
    if madops_base::js::truthy(get(&message, "channel_account_id")) {
        let [sub, acct] = place_ids(&place);
        account = one_of(db, "SELECT * FROM channel_accounts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[sub, acct, pv(get(&message, "channel_account_id"))]).await?;
        let Some(found) = account.as_ref().filter(|a| get(a, "deleted_at").is_null()) else {
            return Ok(stop("failed", "Not sent: its Channel account was removed before it went."));
        };
        let account_status = s(found, "status");
        if account_status == "disconnected" || account_status == "revoked" {
            return Ok(stop("failed", &format!("Not sent: {} is {account_status}; reconnect it and send again.", s(found, "name"))));
        }
    }
    let still: Option<StillDue> = serde_json::from_value(get(&message, "still_due").clone()).ok();
    let not_due = still_due_stop(still.as_ref(), |tool, ask| {
        let ctx = ctx.clone();
        async move {
            match call_tool(&ctx, &tool, Value::Object(ask), None).await {
                Ok(CallResult::Ok { data, .. }) => Ok(data),
                Ok(CallResult::Err(e)) => Err(e.message),
                Err(e) => Err(e.to_string()),
            }
        }
    })
    .await;
    if let Some(not_due) = not_due {
        return Ok(stop("cancelled", &not_due));
    }
    let sent_again = get(&message, "status_history").as_array().is_some_and(|h| h.iter().any(|x| x["status"] == "blocked"));
    if let (Some(job), Some(contact), false) = (text(&message, "bulk_job_id"), text(&message, "contact_id"), sent_again)
        && let Some(job) = call_tool(&ctx, BULK_SENDING, json!({ "jobId": job, "recordId": contact }), None).await?.answered_or(&[ErrorCode::NotFound])?
        && job["status"] == "cancelled"
    {
        return Ok(stop("cancelled", CANCELLED));
    }
    if let Some(shut) = shut_now(&ctx, db, &place, &message).await? {
        return Ok(json!({ "dispatch": { "later": { "at": iso_ms(shut.until), "reason": shut.reason } } }));
    }
    if let Some(found) = account.as_ref().filter(|a| s(a, "channel") == "sms" && (channel == "sms" || channel == "mms")) {
        let mms = wallet_item(Some(&channel), "", attachment_count(&message), Some(&to), None, None).is_some_and(|(item, _)| item.starts_with("mms.out"));
        let mut ask = json!({ "body": "", "channelAccountId": id_of(found), "to": to });
        if mms {
            ask["mms"] = json!(true);
        }
        if let Some(data) = call_tool(&ctx, SMS_ESTIMATE, ask, None).await?.answered()? {
            if let Some(reason) = data.get("stop").and_then(|s| s.get("reason")).and_then(Value::as_str) {
                return Ok(json!({ "dispatch": { "stop": { "status": "blocked", "reason": reason, "code": TEXTING_HELD } } }));
            }
            if let Some(refuse) = data.get("refuse").and_then(Value::as_str) {
                if get(found, "own_account") != &Value::Bool(true) {
                    return Ok(stop("failed", refuse));
                }
            }
        }
    }
    let template = if madops_base::js::truthy(get(&message, "template_id")) {
        let [sub, acct] = place_ids(&place);
        one_of(db, "SELECT name, language FROM whatsapp_templates WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[sub, acct, pv(get(&message, "template_id"))]).await?
    } else {
        None
    };
    let attachment_ids = strings(get(&message, "attachment_ids"));
    let media = files_of(db, &place, &attachment_ids).await?;
    let reply_kind = text(&message, "reply_kind");
    let comment = if matches!(reply_kind.as_deref(), Some("public" | "private")) { get(&message, "in_reply_to").get("externalId").and_then(Value::as_str).map(str::to_owned) } else { None };
    let answered = if reply_kind.as_deref() == Some("public") { comment.clone() } else { None };
    let key = match &account {
        None => None,
        Some(account) => account_key(db, account).await?,
    };
    let as_link = (channel == "mms" || channel == "sms") && !media.is_empty() && mms_as_link(&to);
    let links = if as_link { file_links(&ctx, db, &place, &attachment_ids).await? } else { Vec::new() };
    if as_link && links.is_empty() {
        return Ok(stop("failed", "Not sent: the file could not be linked for a phone whose carrier takes no MMS."));
    }
    let (text_body, text_html) = send_text_of(&message);
    let body = if as_link {
        let mut parts = vec![madops_base::shared::js::trim(&text_body).to_owned()];
        parts.extend(links);
        parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n")
    } else {
        text_body.clone()
    };
    let mut send = Map::new();
    send.insert("channel".into(), json!(if as_link { "sms" } else { channel.as_str() }));
    send.insert("to".into(), json!(answered.clone().unwrap_or_else(|| to.clone())));
    send.insert("body".into(), json!(body));
    let from = account.as_ref().map(|a| get(a, "address").clone()).filter(|v| !v.is_null()).unwrap_or_else(|| get(&message, "from_address").clone());
    optional(&mut send, "from", &from);
    let account_ref = account.as_ref().map_or(Value::Null, |a| if get(a, "external_id").is_null() { json!(id_of(a)) } else { get(a, "external_id").clone() });
    optional(&mut send, "account", &account_ref);
    optional(&mut send, "subject", get(&message, "subject"));
    optional(&mut send, "html", &json!(text_html));
    optional(&mut send, "cc", get(&message, "cc"));
    optional(&mut send, "bcc", get(&message, "bcc"));
    optional(&mut send, "replyTo", get(&message, "reply_to"));
    optional(&mut send, "media", &if as_link { json!([]) } else { json!(media) });
    if let Some(template) = &template {
        let variables = match get(&message, "variables") {
            Value::Null => json!({}),
            v => v.clone(),
        };
        send.insert("template".into(), json!({ "name": get(template, "name"), "language": get(template, "language"), "variables": variables }));
    }
    optional(&mut send, "tag", get(&message, "provider_tag"));
    optional(&mut send, "reply", get(&message, "reply_kind"));
    if let Some(comment) = &comment {
        send.insert("answers".into(), json!({ "providerId": comment }));
    }
    if let Some(key) = &key {
        send.insert("headers".into(), json!({ "authorization": format!("Bearer {key}") }));
    }
    let sender = if status == "scheduled" { sender_of(db, &place, &id_of(&message)).await? } else { None };
    let out = if channel.starts_with(APP_CHANNEL_PREFIX) { to_app(db, &place, &channel, &message, &send, deps.now()).await? } else { Some(Value::Object(send.clone())) };
    let Some(out) = out else { return Ok(stop("failed", "Not sent: the App's Channel was removed before it went.")) };
    let own_carrier = match &account {
        Some(account) => own_account(db, &place, &id_of(account)).await?,
        None => false,
    };
    let sent_body = send.get("body").and_then(Value::as_str).unwrap_or("").to_owned();
    let sent_from = send.get("from").and_then(Value::as_str).map(str::to_owned);
    let charge = charge_of(&channel, &text_body, own_carrier, attachment_count(&message), &to, &sent_body, sent_from.as_deref());
    let mut dispatch = Map::new();
    dispatch.insert("send".into(), out);
    if let Some(sender) = sender {
        dispatch.insert("sender".into(), sender);
    }
    dispatch.insert("consent".into(), consent_of(&message, &to));
    dispatch.insert("charge".into(), charge);
    Ok(json!({ "dispatch": dispatch }))
}

fn given(input: &Value, key: &str) -> Option<String> {
    input.get(key).and_then(Value::as_str).map(str::to_owned)
}

#[allow(clippy::too_many_lines)]
async fn not_sent_here(db: &Db, place: &Place, conversation_id: &str) -> Result<bool, Error> {
    let [sub, account] = place_ids(place);
    let found = db.execute("SELECT 1 FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id::text = $3 AND status = 'cancelled' AND status_reason = $4 LIMIT 1", &[sub, account, p(conversation_id), p(SENDER_REFUSED)]).await?;
    Ok(found > 0)
}

async fn settle(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = given(&input, "id").unwrap_or_default();
    let outcome = given(&input, "outcome").unwrap_or_default();
    let code = given(&input, "code");
    let reason_given = given(&input, "reason");
    let block = if outcome == "refused" { carrier_block_code(code.as_deref()) } else { None };
    let message = take_message(
        db,
        &place,
        &id,
        Take { lock_contacts: block.is_some(), ..Take::new("This message's Contact is being merged; what its provider answered is recorded on its next try.") },
    )
    .await?;
    let Some(message) = message.filter(|m| s(m, "direction") == "outbound") else {
        return Ok(json!({ "id": id, "status": "gone" }));
    };
    let current = s(&message, "status");
    let pending = current == "queued" || current == "scheduled";
    let mut status = current.clone();
    let mut detail: Option<String> = text(&message, "status_detail");
    let mut reason: Option<String> = None;
    let given_status = given(&input, "status");
    let wallet_stopped = outcome == "stopped" && given_status.as_deref() == Some("blocked") && is_wallet_refusal(code.as_deref());
    let account_id = text(&message, "channel_account_id").filter(|a| !a.is_empty());
    let truthy_text = |v: &Option<String>| v.as_deref().is_some_and(|t| !t.is_empty());
    match outcome.as_str() {
        "sent" => {
            if pending || current == "cancelled" {
                status = "sent".to_owned();
                detail = Some("Sent; delivery is not yet confirmed by the provider.".to_owned());
            }
        }
        "refused" => {
            if pending && matches!(code.as_deref(), Some("401" | "403" | "20003")) {
                if let Some(account_id) = &account_id {
                    if own_account(db, &place, account_id).await? {
                        ctx.activity.event(BusinessEventInput {
                            record_kind: Some("channel-account".to_owned()),
                            record_id: Some(account_id.clone()),
                            ..BusinessEventInput::new("provider.credentials-refused", Map::new())
                        });
                    }
                }
            }
            status = "failed".to_owned();
            let reply_kind = get(&message, "reply_kind");
            detail = Some(if let Some(block) = &block {
                carrier_blocked(block)
            } else if code.as_deref() == Some(COMMENT_GONE) && !reply_kind.is_null() {
                format!(
                    "Comment deleted: the network no longer has the comment this replies to{}.",
                    if truthy_text(&reason_given) { format!(" ({})", reason_given.clone().unwrap_or_default()) } else { String::new() }
                )
            } else {
                format!(
                    "The provider refused it{}{}.",
                    if truthy_text(&reason_given) { format!(": {}", reason_given.clone().unwrap_or_default()) } else { String::new() },
                    if truthy_text(&code) { format!(" (error {})", code.clone().unwrap_or_default()) } else { String::new() }
                )
            });
        }
        "failed" => {
            status = "failed".to_owned();
            detail = Some(reason_given.clone().unwrap_or_else(|| "Not sent: it could not be handed to the provider.".to_owned()));
        }
        "unknown" => {
            let channel = s(&message, "channel");
            if pending && channels_of("meta").is_some_and(|c| c.contains(&channel.as_str())) {
                status = "sent".to_owned();
                detail = Some(format!(
                    "{} did not confirm it in time; it most likely went. It is not sent again: send it again yourself if it did not arrive.",
                    rules_of(&channel).map_or("The network", |r| r.name.as_str())
                ));
            } else {
                detail = Some(reason_given.clone().unwrap_or_else(|| "We cannot tell whether it reached the provider, so it is not sent again.".to_owned()));
                reason = pending.then(|| OUTCOME_UNKNOWN.to_owned());
            }
        }
        "stopped" => {
            status = match given_status.as_deref() {
                Some(st @ ("blocked" | "cancelled")) => st.to_owned(),
                _ => "failed".to_owned(),
            };
            detail = reason_given.clone();
            if let (true, Some(code)) = (wallet_stopped, code.as_deref()) {
                detail = Some(wallet_not_sent(code, None));
                reason = Some(wallet_stop(code).to_owned());
            } else if let (true, Some(code)) = (status == "blocked", code.as_deref()) {
                reason = Some(if code == TEXTING_HELD { TEXTING_HELD.to_owned() } else { "consent".to_owned() });
            } else if code.as_deref() == Some(SENDER_REFUSED) {
                reason = Some(SENDER_REFUSED.to_owned());
            }
        }
        _ => {}
    }
    let provider_id = given(&input, "providerId");
    if let Some(provider_id) = &provider_id {
        if get(&message, "external_id").as_str() != Some(provider_id.as_str()) {
            merge_echo(&ctx, db, &place, &message, provider_id).await?;
            let [sub, account] = place_ids(&place);
            db.execute("UPDATE messages SET external_id = $4, provider_id = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[sub, account, p(id_of(&message)), p(provider_id.as_str())]).await?;
        }
    }
    let recipient = given(&input, "recipient");
    let contact_id = text(&message, "contact_id").filter(|c| !c.is_empty());
    let to = strings(get(&message, "to_addresses")).into_iter().next();
    let own_whatsapp = if s(&message, "channel") == "whatsapp" && outcome == "sent" && recipient.is_some() {
        match (&contact_id, &account_id) {
            (Some(contact_id), Some(account_id)) => wrote_from(db, &place, contact_id, account_id, to.as_deref()).await?,
            _ => false,
        }
    } else {
        false
    };
    if outcome == "sent" && (text(&message, "reply_kind").as_deref() == Some("private") || own_whatsapp) {
        if let (Some(recipient), Some(account_id), Some(contact_id)) = (&recipient, &account_id, &contact_id) {
            let [sub, account] = place_ids(&place);
            db.execute(
                "INSERT INTO channel_handles (sub_account_id, account_id, channel_account_id, handle, contact_id, verified) VALUES ($1, $2, $3, $4, $5, true) ON CONFLICT DO NOTHING",
                &[sub, account, p(account_id.as_str()), p(recipient.as_str()), p(contact_id.as_str())],
            )
            .await?;
        }
    }
    if outcome == "sent" {
        if let Some(account_id) = &account_id {
            let [sub, account] = place_ids(&place);
            db.execute(
                "UPDATE channel_accounts SET waiting_reason = NULL, waiting_until = NULL WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND waiting_until IS NOT NULL",
                &[sub, account, p(account_id.as_str())],
            )
            .await?;
        }
    }
    let message_channel = s(&message, "channel");
    if let (Some(block), Some(to)) = (&block, &to) {
        if wallet_item(Some(&message_channel), "", 0, None, None, None).is_some() {
            let mut ask = Map::new();
            ask.insert("destination".into(), json!({ "phone": to }));
            if let Some(contact_id) = &contact_id
                && let Some(contact) = contact_of(&ctx, contact_id).await?
                && is_own_address(&contact, to)
            {
                ask.insert("contactId".into(), json!(contact_id));
            }
            ask.insert("note".into(), json!(format!("The carrier refused a text with error {block}: the person replied STOP and must text START to get texts again.")));
            call_tool(&ctx, "consent.dispatch.block", Value::Object(ask), None).await?.answered()?;
        }
    }
    if outcome == "refused" && code.as_deref() == Some("revoked") {
        if let Some(account_id) = &account_id {
            sign_in_taken_back(&ctx, db, &place, account_id, deps.now()).await?;
        }
    }
    let after = set_status(Some(&ctx), db, &place, &message, &status, detail.as_deref(), None, reason.as_deref()).await?;
    let state = match outcome.as_str() {
        "sent" => "sent",
        "refused" => "refused",
        "unknown" => "uncertain",
        "stopped" if status == "blocked" => "blocked",
        _ => "cancelled",
    };
    let [sub, account] = place_ids(&place);
    db.execute(
        "UPDATE message_dispatches SET state = $4, outcome = $5, settled_at = coalesce(settled_at, now())
          WHERE sub_account_id = $1 AND account_id = $2 AND message_id = $3",
        &[sub, account, p(id_of(&message)), p(state), p(outcome.as_str())],
    )
    .await?;
    if message_channel != "live-chat" && !wallet_stopped && reason.as_deref() != Some(TEXTING_HELD) {
        forget_send_text(db, &place, std::slice::from_ref(&id_of(&message))).await?;
    }
    let wallet = match input.get("charge").filter(|c| !c.is_null()) {
        Some(charge) => Some((charge.get("item").map(str_of).unwrap_or_default(), charge.get("units").map_or(0.0, crate::util::num_of))),
        None => wallet_item(
            Some(&message_channel),
            &send_text_of(&message).0,
            attachment_count(&message),
            to.as_deref(),
            None,
            get(&message, "from_address").as_str(),
        ),
    };
    let sent = outcome == "sent";
    let reservation_id = given(&input, "reservationId");
    if let Some((item, units)) = &wallet {
        if sent || (reservation_id.is_some() && outcome != "unknown") {
            let own = if sent {
                match &account_id {
                    Some(account_id) => own_account(db, &place, account_id).await?,
                    None => false,
                }
            } else {
                false
            };
            let mut usage = Map::new();
            usage.insert(
                "key".into(),
                json!(if sent { format!("conversations:send:{}", id_of(&message)) } else { format!("conversations:unsent:{}", reservation_id.clone().unwrap_or_default()) }),
            );
            usage.insert("item".into(), json!(item));
            usage.insert("quantity".into(), if sent { z::number_value(*units) } else { json!(0) });
            if let Some(reservation_id) = &reservation_id {
                usage.insert("reservationId".into(), json!(reservation_id));
            }
            if let Some(provider_id) = &provider_id {
                usage.insert("providerRef".into(), json!(provider_id));
            }
            if own {
                usage.insert("ownAccount".into(), json!(true));
            }
            record_usage(&ctx.activity, &Value::Object(usage), UsageWhere::default())?;
        }
    }
    let code_text = code.clone().unwrap_or_default();
    if outcome == "refused" && pending && (message_channel == "sms" || message_channel == "mms") && PRECHECK_BILLED.contains(&code_text.as_str()) && !FAILED_FEE_EXEMPT.contains(&code_text.as_str()) {
        let own = match &account_id {
            Some(account_id) => own_account(db, &place, account_id).await?,
            None => false,
        };
        if !own {
            record_usage(&ctx.activity, &json!({ "key": format!("conversations:refused:{}", id_of(&message)), "item": FAILED_TEXT, "quantity": 1 }), UsageWhere::default())?;
        }
    }
    let mut told = json!({
        "messageId": id_of(&message),
        "status": s(&after, "status"),
        "errorCode": code,
        "contactId": get(&message, "contact_id"),
        "channel": message_channel,
        "reason": detail,
    });
    for (key, value) in json_map(super::messages::whose(&message, &s(&after, "status"))) {
        told[key] = value;
    }
    let conversation_id = s(&message, "conversation_id");
    let not_sent_key = format!("message-not-sent:{conversation_id}");
    if reason.as_deref() == Some(SENDER_REFUSED) {
        told["attention"] = json!({
            "key": not_sent_key,
            "kind": "message-not-sent",
            "title": "A scheduled message was not sent",
            "detail": "Whoever scheduled it can no longer send messages here. Send it again yourself if it is still needed.",
            "about": { "kind": "conversation", "id": conversation_id },
            "fix": { "label": "Open the conversation", "tool": null, "input": null, "url": fix_page(Some(&place.sub_account_id), &format!("conversations/{conversation_id}")) },
            "right": { "module": MODULE, "action": "send" },
        });
    } else if sent && not_sent_here(db, &place, &conversation_id).await? {
        told["attentionResolved"] = json!(not_sent_key);
    }
    ctx.activity.event(BusinessEventInput {
        record_kind: contact_id.as_ref().map(|_| "contact".to_owned()),
        record_id: contact_id.clone(),
        ..BusinessEventInput::new("conversations.message.status", json_map(told))
    });
    Ok(json!({ "id": id_of(&message), "status": s(&after, "status") }))
}

async fn wait(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = given(&input, "id").unwrap_or_default();
    let message = message_row(db, &place, &id, false).await?;
    let seconds = input.get("retryAfterSeconds").map_or(0.0, crate::util::num_of);
    let until = iso_ms((deps.now() as f64 + seconds * 1000.0).trunc() as i64);
    let Some(message) = message.filter(|m| s(m, "direction") == "outbound" && madops_base::js::truthy(get(m, "channel_account_id"))) else {
        return Ok(json!({ "id": id, "waitingUntil": until }));
    };
    let channel = s(&message, "channel");
    let network = rules_of(&channel).map_or_else(|| channel.clone(), |r| r.name.clone());
    let reason = format!("Waiting for {network}'s rate limit on this account; queued messages go once the limit lifts.");
    let [sub, account] = place_ids(&place);
    db.execute(
        "UPDATE channel_accounts SET waiting_reason = $4, waiting_until = greatest(coalesce(waiting_until, $5::timestamptz), $5::timestamptz) WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[sub, account, pv(get(&message, "channel_account_id")), p(reason.as_str()), p(until.as_str())],
    )
    .await?;
    let [sub, account] = place_ids(&place);
    db.execute("UPDATE messages SET status_detail = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND status = 'queued'", &[sub, account, p(id_of(&message)), p(reason.as_str())]).await?;
    ctx.activity.event(BusinessEventInput::new(
        "channel-accounts.waiting",
        json_map(json!({ "channelAccountId": s(&message, "channel_account_id"), "messageId": id_of(&message), "until": until, "reason": reason })),
    ));
    Ok(json!({ "id": id_of(&message), "waitingUntil": until }))
}

async fn take(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let id = given(&input, "id").unwrap_or_default();
    let message = take_message(
        db_of(&ctx)?,
        &place_of(&ctx.tenant)?,
        &id,
        Take::new("This email's Contact is being merged; what its provider said is recorded on its next try."),
    )
    .await?;
    Ok(json!({ "id": id, "found": message.is_some() }))
}

fn sends() -> Permission {
    Permission { module: MODULE, action: RoleAction::Send }
}

fn take_tool(name: &'static str, title: &'static str, description: &'static str, principal: PrincipalKind, nested_in: &'static str) -> Tool {
    record_tool(Tool {
        name,
        title,
        description,
        input: z::object([("id", z::uuid())]),
        output: z::object([("id", z::uuid()), ("found", z::boolean())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        principals: vec![principal],
        nested_in: Some(vec![nested_in]),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(take),
        ..Tool::default()
    })
}

#[allow(clippy::too_many_lines)]
pub fn tools() -> Vec<Tool> {
    let mut platform_calls = vec![FILE_LINK, SMS_ESTIMATE, "contacts.get", BULK_SENDING, SEND_WINDOWS, SETTINGS_GET];
    platform_calls.extend(STILL_DUE_TOOLS);
    vec![
        record_tool(Tool {
            name: "conversations.dispatch.prepare",
            title: "Prepare a queued message to go",
            description: "For the dispatcher only: a queued message as it leaves for its provider. Consent is checked again now; a message no longer going (cancelled, already settled) or one the check stops says so instead.",
            input: dispatch_ref(),
            output: dispatch_prepared(),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: sends(),
            principals: vec![PrincipalKind::System],
            platform_calls,
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(prepare),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "conversations.dispatch.settle",
            title: "Record what became of a queued message",
            description: "For the dispatcher only: what the provider answered when the message was handed over, recorded on the message: sent (with the provider's id, delivery not yet confirmed), refused, failed, unknown, or stopped as it left (blocked by consent, or failed). A Channel account whose sign-in the provider refused as taken back (revoked) stops sending and waits to be connected again, with a Needs attention item. Email's dispatcher settlement reports here for a conversation's email.",
            input: dispatch_settlement(),
            output: z::object([("id", z::uuid()), ("status", z::string())]),
            tables: vec!["messages", "message_dispatches", "channel_accounts", "channel_handles", "conversations"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("What a provider answered stays what it answered."),
            permission: sends(),
            principals: vec![PrincipalKind::System],
            platform_calls: vec!["contacts.get"],
            examples: vec![json!({ "id": EXAMPLE_ID, "outcome": "sent", "providerId": "SM0001" })],
            handler: handler(settle),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "conversations.dispatch.wait",
            title: "Note a network's rate limit on a queued message",
            description: "For the dispatcher only: the network turned the message away for now under its rate limit for the Channel account it goes from, and it goes again after retryAfterSeconds. The message and its Channel account's page say it is waiting for the network; the account's other messages and every other account keep going.",
            input: dispatch_wait(),
            output: z::object([("id", z::uuid()), ("waitingUntil", z::bounded_instant())]),
            tables: vec!["messages", "channel_accounts"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A network's rate limit is the network's; it lifts by itself."),
            permission: sends(),
            principals: vec![PrincipalKind::System],
            examples: vec![json!({ "id": EXAMPLE_ID, "retryAfterSeconds": 60 })],
            handler: handler(wait),
            ..Tool::default()
        }),
        take_tool(
            "conversations.messages.take",
            "Take an email's conversation message before the email",
            "For Email only, inside its provider's events: takes the conversation message an email reports to (its Contact, its conversation, then the message, in the order a merge of the Contact takes them) before Email locks the email, so the report that follows takes nothing more. Answers whether there is such a message; it changes nothing.",
            PrincipalKind::Provider,
            "email.events.receive",
        ),
        take_tool(
            "conversations.dispatch.take",
            "Take an email's conversation message before its settle",
            "For the dispatcher only, inside Email's settle: takes the conversation message the email's settle reports to (its Contact, its conversation, then the message) before Email locks the email, as conversations.messages.take does for its provider's events. Answers whether there is such a message; it changes nothing.",
            PrincipalKind::System,
            "email.dispatch.settle",
        ),
    ]
}
