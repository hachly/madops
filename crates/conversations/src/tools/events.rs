// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::future::Future;
use std::sync::{Arc, LazyLock};

use base64::Engine;
use madops_base::context::{CallResult, Ctx, OutsideAgain, OutsideOptions, kept};
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode};
use madops_base::event_jobs::event_job_input;
use madops_base::json::{iso_ms, same_value};
use madops_base::kit::hide_secrets;
use madops_base::record::util::{EXAMPLE_ID, contact_display_name};
use madops_base::record::{Place, db_of, place_of, record_tool};
use madops_base::seams::declared::conversations::{ChannelProfile, ChannelProvider, MediaAsk, MediaSource, ProfileAsk, channel_provider_for};
use madops_base::seams::engine::{EventAt, ScheduledEventInput, cancel_events, due_event, schedule_event, take_due};
use madops_base::shared::delivery::{UNREAD_FILE, UNREAD_SENT_FILE};
use madops_base::shared::js::{slice, trim};
use madops_base::shared::person_name::split_name;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, IngressRequest, Permission, RoleAction, SignedIngress, Tool, UndoRule, VerifiedEvent, handler, WhenPaused};
use madops_base::z;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::calls::{call_tool, contact_looks_of, contact_of, contacts_with, destination_for, forward_text, forwarded_reply, name_contact, nameless, picture_contact, text_screen, users_own, users_own_address};
use crate::catalogue::{opt_out_reported, whatsapp_forms, whatsapp_numbers};
use crate::deps::{Deps, deps_of, ingress_deps};
use crate::objects::{MESSAGE, change_object};
use crate::providers::{channels_of, signature_scan};
use crate::store::{MODULE, Take, newest_holder, take_messages};
use crate::tools::channels::{account_key, given_up_ref};
use crate::tools::messages::{InboundExtra, add_inbound, edited_files, is_bsuid, report_status};
use crate::tools::reactions::{Tried, react, refused_later};
use crate::util::{Row, get, id_of, one_of, p, rows_of, s, str_of, text};
use crate::webhooks::{ChannelEvent, Inbound, Media, channel_events, event_id_of, event_verifies, named_event, provider_of_body, ref_of};

const PATH: &str = "/conversations/events/receive";
pub const NUMBER_CHANGED: &str = "conversations.contact-number.changed";
pub const NAME_WANTED: &str = "conversations.contact-name.wanted";
const NAMED_BY_ID: [&str; 2] = ["facebook", "instagram"];
const EDITS_KEPT: usize = 20;
const PICTURE_MAX_BYTES: usize = 5 * 1024 * 1024;
const NAME_RETRY_EVENT: &str = "conversations.contact-name.retry";
const NAME_RETRY_TOOL: &str = "conversations.contact-names.retry";
const NAME_RETRY_AFTER_MS: [i64; 3] = [10 * 60_000, 60 * 60_000, 6 * 3_600_000];

fn pattern(text: &str) -> Regex {
    Regex::new(text).expect("event pattern")
}

static UUID: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$"));
static E164: LazyLock<Regex> = LazyLock::new(|| pattern(r"^\+[1-9][0-9]{6,14}$"));
static USERNAME: LazyLock<Regex> = LazyLock::new(|| pattern(r"^[A-Za-z0-9._]{1,30}$"));
static HTML_TYPE: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)^\s*text/html(?-u:\b)"));
static SHOWN_TYPE: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)^(image|video|audio)/"));
static TYPE_EXTENSION: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)/([a-z0-9.+-]{1,10})"));
static FILE_SUFFIX: LazyLock<Regex> = LazyLock::new(|| pattern(r"\.[^.]*$"));
static ENCODED_ADDRESS: LazyLock<Regex> = LazyLock::new(|| pattern(r#"(?i)(?-u:\b)https?%3A%2F%2F[^\s"'<>]*"#));
static ADDRESS: LazyLock<Regex> = LazyLock::new(|| pattern(r#"(?i)(?-u:\b)[a-z][a-z0-9+.-]*://[^\s"'<>]+"#));
static BEARER: LazyLock<Regex> = LazyLock::new(|| pattern(r#"(?i)(?-u:\b)Bearer\s+[^\s"']+"#));
static ACCESS_TOKEN: LazyLock<Regex> = LazyLock::new(|| pattern(r#"(?i)(?-u:\b)access_token=[^\s&"']*"#));
static QUERY: LazyLock<Regex> = LazyLock::new(|| pattern(r#"\?[^\s"']*"#));

fn edits() -> Permission {
    Permission { module: MODULE, action: RoleAction::Edit }
}

fn body_of(input: &Value) -> Option<(String, Map<String, Value>)> {
    let provider = input.get("provider").and_then(Value::as_str);
    let payload = input.get("payload").and_then(Value::as_str);
    if let (Some(provider), Some(payload)) = (provider, payload) {
        return match serde_json::from_str::<Value>(payload) {
            Ok(Value::Object(body)) => Some((provider.to_owned(), body)),
            _ => None,
        };
    }
    let body = input.as_object()?;
    provider_of_body(body).map(|p| (p.to_owned(), body.clone()))
}

fn named_by_type(m: &Media, served: &str, served_type: &str) -> (String, String) {
    let said = served_type.split(';').next().map(|t| trim(t).to_lowercase()).unwrap_or_default();
    let kind = if said.is_empty() || said.ends_with("/octet-stream") { m.content_type.clone() } else { said };
    let content_type = if m.content_type.starts_with("audio/") && kind == "video/mp4" { "audio/mp4".to_owned() } else { kind };
    if m.source.as_ref().is_some_and(|s| s.file_name.is_some()) {
        return (served.to_owned(), content_type);
    }
    let extension = TYPE_EXTENSION.captures(&content_type).map_or_else(|| "bin".to_owned(), |c| c[1].strip_prefix("x-").unwrap_or(&c[1]).to_owned());
    (format!("{}.{extension}", FILE_SUFFIX.replace(&m.file_name, "")), content_type)
}

fn unread_reason(error: &Error, key: Option<&str>) -> String {
    let said = match error.as_tool() {
        Some(e) => e.message.clone(),
        None => error.to_string(),
    };
    let unkeyed = match key.filter(|k| !k.is_empty()) {
        None => said,
        Some(key) => said.split(key).collect::<Vec<_>>().join("\u{2026}"),
    };
    let cut = ENCODED_ADDRESS.replace_all(&unkeyed, "an address");
    let cut = ADDRESS.replace_all(&cut, |c: &regex::Captures| madops_base::front::start::whatwg_url(&c[0]).map_or_else(|| "an address".to_owned(), |u| u.hostname));
    let cut = BEARER.replace_all(&cut, "Bearer \u{2026}");
    let cut = ACCESS_TOKEN.replace_all(&cut, "access_token=\u{2026}");
    let cut = QUERY.replace_all(&cut, "").into_owned();
    if cut.encode_utf16().count() > 400 { format!("{}\u{2026}", slice(&cut, 0, Some(400))) } else { cut }
}

async fn fetched_media(deps: &Deps, ctx: &Ctx, account: &Row, media: &[Media]) -> Result<(Vec<Media>, bool), Error> {
    if !media.iter().any(|m| m.source.is_some() && m.content_base64.is_empty()) {
        return Ok((media.to_vec(), false));
    }
    let channel = s(account, "channel");
    let sub_account_id = s(account, "sub_account_id");
    let provider = channel_provider_for(&deps.providers().await?, &channel, &sub_account_id);
    let key = account_key(db_of(ctx)?, account).await?;
    let mut out = Vec::new();
    let mut missed = false;
    for m in media {
        let Some(source) = m.source.clone().filter(|_| m.content_base64.is_empty()) else {
            out.push(m.clone());
            continue;
        };
        let asked = match &provider {
            None => None,
            Some(provider) => provider.media(&MediaAsk { account: str_of(get(account, "external_id")), source, key: key.clone(), max_bytes: None }).await,
        };
        let (got, why) = match asked {
            None => (None, Some("the Channel reads no files.".to_owned())),
            Some(Err(error)) => (None, Some(unread_reason(&error, key.as_deref()))),
            Some(Ok(None)) => (None, Some("the provider gave no file.".to_owned())),
            Some(Ok(Some(got))) if got.content_base64.is_empty() => (None, Some("the provider gave no file.".to_owned())),
            Some(Ok(Some(got))) if HTML_TYPE.is_match(&got.content_type) && SHOWN_TYPE.is_match(&m.content_type) => {
                (None, Some(format!("the network answered a web page for a file the message named {}.", m.content_type)))
            }
            Some(Ok(Some(got))) => (Some(got), None),
        };
        match got {
            None => {
                missed = true;
                eprintln!(
                    "{}",
                    json!({ "message": "conversations.events: a file on a message was not read", "channel": channel, "channelAccountId": id_of(account), "subAccountId": sub_account_id, "contentType": m.content_type, "reason": why })
                );
            }
            Some(got) => {
                let (file_name, content_type) = named_by_type(m, &got.file_name, &got.content_type);
                out.push(Media { file_name, content_type, content_base64: got.content_base64, flagged: m.flagged, source: None });
            }
        }
    }
    Ok((out, missed))
}

async fn keep_handle(ctx: &Ctx, account: &Row, handle: &str, contact_id: &str) -> Result<(), Error> {
    let place = place_of(&ctx.tenant)?;
    db_of(ctx)?
        .execute(
            "INSERT INTO channel_handles (sub_account_id, account_id, channel_account_id, handle, contact_id, verified) VALUES ($1, $2, $3, $4, $5, true) ON CONFLICT DO NOTHING",
            &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(account)), p(handle), p(contact_id)],
        )
        .await?;
    Ok(())
}

async fn join_user_id(ctx: &Ctx, account: &Row, user_id: &str, phone: &str) -> Result<(), Error> {
    let place = place_of(&ctx.tenant)?;
    let known = one_of(
        db_of(ctx)?,
        "SELECT contact_id FROM channel_handles WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND handle = $4",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(account)), p(user_id)],
    )
    .await?;
    if let Some(known) = known {
        keep_handle(ctx, account, phone, &s(&known, "contact_id")).await?;
    }
    Ok(())
}

pub fn is_users_own(error: &Error) -> bool {
    error.as_tool().is_some_and(|e| [users_own_address(), crate::calls::own_number()].iter().any(|own| e.code == own.code && e.message == own.message))
}

async fn reported_on(db: &Db, place: &Place, account: &Row, event: &ChannelEvent) -> Result<Vec<String>, Error> {
    let base = || vec![p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(account))];
    let first = |row: Option<Row>| row.map(|r| vec![id_of(&r)]).unwrap_or_default();
    match event {
        ChannelEvent::Status { to, provider_id, reference, .. } => {
            if let Some(tried) = Tried::read(reference.as_deref()) {
                let mut params = base();
                params.push(p(tried.message_id.as_str()));
                return Ok(first(one_of(db, "SELECT id FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND id::text = $4 AND direction = 'inbound' AND deleted_at IS NULL", &params).await?));
            }
            let mut params = base();
            params.extend([p(provider_id.as_str()), p(to.clone())]);
            let mut sent = one_of(
                db,
                "SELECT id FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND external_id = $4 AND ($5::text IS NULL OR $5 = ANY(to_addresses)) AND direction = 'outbound' AND deleted_at IS NULL",
                &params,
            )
            .await?;
            if sent.is_none() {
                if let Some(reference) = reference.as_ref().filter(|r| UUID.is_match(r)) {
                    let mut params = base();
                    params.extend([p(reference.as_str()), p(to.clone())]);
                    sent = one_of(
                        db,
                        "SELECT id FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND id = $4 AND external_id IS NULL AND ($5::text IS NULL OR $5 = ANY(to_addresses)) AND direction = 'outbound' AND deleted_at IS NULL",
                        &params,
                    )
                    .await?;
                }
            }
            Ok(first(sent))
        }
        ChannelEvent::Reaction { on, .. } => {
            let mut params = base();
            params.push(p(on.as_str()));
            Ok(first(
                one_of(
                    db,
                    "SELECT id FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND (external_id = $4 OR provider_id = $4) AND deleted_at IS NULL ORDER BY at LIMIT 1",
                    &params,
                )
                .await?,
            ))
        }
        ChannelEvent::Edit { external_id, .. } | ChannelEvent::Unsent { external_id, .. } => {
            let mut params = base();
            params.push(p(external_id.as_str()));
            Ok(first(
                one_of(db, "SELECT id FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND external_id = $4 AND deleted_at IS NULL", &params).await?,
            ))
        }
        ChannelEvent::Echo { to, body, external_id, .. } if s(account, "channel") != "whatsapp" => {
            let mut params = base();
            params.extend([p(to.as_str()), p(body.as_str()), p(external_id.as_str()), p(hide_secrets(body))]);
            Ok(first(
                one_of(
                    db,
                    "SELECT id FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND direction = 'outbound' AND kind = 'message'
          AND external_id IS NULL AND author_kind IS DISTINCT FROM 'business-app' AND deleted_at IS NULL AND status IN ('queued', 'sent')
          AND $4 = ANY (to_addresses) AND coalesce(send_body, body) IN ($5, $7) AND created_at > now() - interval '15 minutes'
          AND NOT EXISTS (SELECT 1 FROM messages x WHERE x.sub_account_id = $1 AND x.account_id = $2 AND x.channel_account_id = $3 AND x.external_id = $6)
        ORDER BY created_at, id LIMIT 1",
                    &params,
                )
                .await?,
            ))
        }
        ChannelEvent::Read { by, until } => {
            let mut params = base();
            params.extend([p(by.as_str()), p(until.as_str())]);
            let sent = rows_of(
                db,
                "SELECT id FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND direction = 'outbound' AND deleted_at IS NULL
          AND status IN ('sent', 'delivered') AND $4 = ANY (to_addresses) AND at <= $5::timestamptz
          AND kind = 'message' AND social_comment IS NULL AND reply_kind IS DISTINCT FROM 'public' ORDER BY at DESC LIMIT 50",
                &params,
            )
            .await?;
            Ok(sent.iter().map(id_of).collect())
        }
        _ => Ok(Vec::new()),
    }
}

async fn whatsapp_sender(ctx: &Ctx, account: &Row, id: &str) -> Result<String, Error> {
    if !E164.is_match(id) {
        return Ok(id.to_owned());
    }
    let place = place_of(&ctx.tenant)?;
    let handle = one_of(
        db_of(ctx)?,
        "SELECT h.contact_id FROM channel_handles h JOIN records r ON r.sub_account_id = h.sub_account_id AND r.account_id = h.account_id AND r.id = h.contact_id AND r.deleted_at IS NULL
      WHERE h.sub_account_id = $1 AND h.account_id = $2 AND h.channel_account_id = $3 AND h.handle = $4",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(account)), p(id)],
    )
    .await?;
    if handle.is_some() {
        return Ok(id.to_owned());
    }
    let forms = whatsapp_numbers(id);
    for form in &forms {
        if !contacts_with(ctx, "phone", form).await?.is_empty() {
            return Ok(form.clone());
        }
    }
    Ok(forms.into_iter().next().unwrap_or_else(|| id.to_owned()))
}

async fn marketing_switched_by(ctx: &Ctx, account: &Row, phone: Option<&str>, user_id: Option<&str>) -> Result<(Vec<String>, Option<String>), Error> {
    let place = place_of(&ctx.tenant)?;
    let mut numbers = phone.map(whatsapp_forms).unwrap_or_default();
    numbers.retain(|n| E164.is_match(n));
    for number in &numbers {
        let ids: Vec<String> = contacts_with(ctx, "phone", number).await?.iter().filter_map(|c| c.get("id").and_then(Value::as_str).map(str::to_owned)).collect();
        if let Some(contact) = newest_holder(db_of(ctx)?, &place, &ids).await? {
            return Ok((numbers, Some(contact)));
        }
    }
    let addresses: Vec<String> = numbers.iter().cloned().chain(user_id.filter(|u| is_bsuid(u)).map(str::to_owned)).collect();
    let known = one_of(
        db_of(ctx)?,
        "SELECT h.contact_id FROM channel_handles h JOIN records r ON r.sub_account_id = h.sub_account_id AND r.account_id = h.account_id AND r.id = h.contact_id AND r.deleted_at IS NULL
      WHERE h.sub_account_id = $1 AND h.account_id = $2 AND h.channel_account_id = $3 AND h.handle = ANY ($4::text[]) ORDER BY array_position($4::text[], h.handle) LIMIT 1",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(account)), crate::util::arr(&addresses)],
    )
    .await?;
    let contact = known.and_then(|k| text(&k, "contact_id"));
    Ok((if contact.is_some() && !numbers.is_empty() { numbers } else { addresses }, contact))
}

fn attachments_of(media: &[Media]) -> Vec<Value> {
    media.iter().map(|m| json!({ "fileName": m.file_name, "contentType": m.content_type, "contentBase64": m.content_base64 })).collect()
}

pub(crate) fn message_event(ctx: &Ctx, kind: &str, row: &Row, data: Value) {
    let contact = text(row, "contact_id").filter(|c| !c.is_empty());
    ctx.activity.event(madops_base::context::BusinessEventInput {
        record_kind: contact.as_ref().map(|_| "contact".to_owned()),
        record_id: contact,
        ..madops_base::context::BusinessEventInput::new(kind, crate::tools::channels::json_map(data))
    });
}

async fn link_provider_id(ctx: &Ctx, message_id: &str, provider_id: &str) -> Result<bool, Error> {
    let place = place_of(&ctx.tenant)?;
    let row = one_of(
        db_of(ctx)?,
        "UPDATE messages SET external_id = $4, provider_id = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND external_id IS NULL RETURNING contact_id, channel",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(message_id), p(provider_id)],
    )
    .await?;
    let Some(row) = row else { return Ok(false) };
    message_event(ctx, "conversations.message.provider-linked", &row, json!({ "messageId": message_id, "contactId": get(&row, "contact_id"), "channel": s(&row, "channel") }));
    Ok(true)
}

struct EditAsk<'a> {
    body: &'a str,
    at: Option<&'a str>,
    media: Option<&'a [Media]>,
    share: Option<Option<Value>>,
}

async fn edit(deps: &Deps, ctx: &Ctx, account: &Row, message_id: &str, ask: EditAsk<'_>) -> Result<bool, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = one_of(
        db,
        "SELECT * FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(message_id)],
    )
    .await?;
    let Some(row) = row else { return Ok(false) };
    if let (Some(at), false) = (ask.at, get(&row, "edited_at").is_null()) {
        let edited = madops_base::js::date_parse(&str_of(get(&row, "edited_at")));
        let given = madops_base::js::date_parse(at);
        if let (Some(edited), Some(given)) = (edited, given) {
            if edited > given {
                return Ok(false);
            }
        }
    }
    let mut changes = Map::new();
    let mut body = ask.body.to_owned();
    if let Some(media) = ask.media {
        let (media, missed) = fetched_media(deps, ctx, account, media).await?;
        let ids = edited_files(deps, ctx, &row, &attachments_of(&media)).await?;
        if !same_value(&json!(ids), get(&row, "attachment_ids")) {
            changes.insert("attachment_ids".into(), json!(ids));
        }
        if missed {
            body = [body.as_str(), UNREAD_FILE].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n");
        }
    }
    if let Some(share) = ask.share {
        let share = share.unwrap_or(Value::Null);
        if !same_value(&share, get(&row, "shared")) {
            changes.insert("shared".into(), share);
        }
    }
    let next = hide_secrets(&body);
    let before = str_of(get(&row, "body"));
    if before == next && changes.is_empty() {
        return Ok(false);
    }
    let when = ask.at.map(str::to_owned).unwrap_or_else(|| iso_ms(ctx.now()));
    let mut kept_edits: Vec<Value> = get(&row, "edits").as_array().cloned().unwrap_or_default();
    kept_edits.push(json!({ "body": before, "at": when }));
    let from = kept_edits.len().saturating_sub(EDITS_KEPT);
    let kept_edits: Vec<Value> = kept_edits.split_off(from);
    changes.insert("body".into(), json!(next));
    changes.insert("edits".into(), Value::Array(kept_edits));
    changes.insert("edited_at".into(), json!(when));
    change_object(ctx, db, &place, &MESSAGE, &row, &changes).await?;
    message_event(ctx, "conversations.message.edited", &row, json!({ "messageId": message_id, "contactId": get(&row, "contact_id"), "channel": s(&row, "channel") }));
    Ok(true)
}

async fn unsend(ctx: &Ctx, message_id: &str, at: Option<&str>) -> Result<bool, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = one_of(db, "SELECT * FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(message_id)]).await?;
    let Some(row) = row.filter(|r| get(r, "unsent_at").is_null()) else { return Ok(false) };
    let mut set = Map::new();
    set.insert("unsent_at".into(), json!(at.map(str::to_owned).unwrap_or_else(|| iso_ms(ctx.now()))));
    change_object(ctx, db, &place, &MESSAGE, &row, &set).await?;
    message_event(ctx, "conversations.message.unsent", &row, json!({ "messageId": message_id, "contactId": get(&row, "contact_id"), "channel": s(&row, "channel") }));
    Ok(true)
}

fn want_name(ctx: &Ctx, account: &Row, contact_id: &str) {
    ctx.activity.event(madops_base::context::BusinessEventInput {
        record_kind: Some("contact".to_owned()),
        record_id: Some(contact_id.to_owned()),
        ..madops_base::context::BusinessEventInput::new(NAME_WANTED, crate::tools::channels::json_map(json!({ "contactId": contact_id, "channelAccountId": id_of(account) })))
    });
}

async fn alone<T, F>(ctx: &Ctx, what: &str, savepoint: &str, run: F) -> Result<Option<T>, Error>
where
    F: Future<Output = Result<T, Error>>,
{
    let db = db_of(ctx)?;
    db.query(&format!("SAVEPOINT {savepoint}"), &[]).await?;
    match run.await {
        Ok(out) => {
            db.query(&format!("RELEASE SAVEPOINT {savepoint}"), &[]).await?;
            Ok(Some(out))
        }
        Err(error) => {
            db.query(&format!("ROLLBACK TO SAVEPOINT {savepoint}"), &[]).await?;
            let invalid = error.as_tool().is_some_and(|e| e.code == ErrorCode::InvalidInput);
            if !invalid && !is_users_own(&error) {
                return Err(error);
            }
            let message = error.as_tool().map(|e| e.message.clone()).unwrap_or_default();
            ctx.services.report(&format!("A {what} was skipped: {message}"));
            Ok(None)
        }
    }
}

struct Applied {
    applied: bool,
    message_id: Option<String>,
}

fn not_applied() -> Applied {
    Applied { applied: false, message_id: None }
}

fn joined(parts: [&str; 2]) -> String {
    parts.into_iter().filter(|part| !trim(part).is_empty()).collect::<Vec<_>>().join("\n")
}

fn with_at(input: &mut Value, at: &Option<String>) {
    if let Some(at) = at {
        input["at"] = json!(at);
    }
}

async fn have(ctx: &Ctx, account: &Row, external_id: &str) -> Result<bool, Error> {
    let place = place_of(&ctx.tenant)?;
    let found = one_of(
        db_of(ctx)?,
        "SELECT 1 FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND (external_id = $4 OR provider_id = $4) AND deleted_at IS NULL LIMIT 1",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(account)), p(external_id)],
    )
    .await?;
    Ok(found.is_some())
}

fn answered(external_id: &str, quote: Option<&str>) -> Value {
    json!({ "kind": "message", "externalId": external_id, "quote": hide_secrets(quote.unwrap_or_default()) })
}

async fn take_opened(ctx: &Ctx, account: &Row, event: &Inbound) -> Result<Option<Value>, Error> {
    let place = place_of(&ctx.tenant)?;
    let opened = one_of(
        db_of(ctx)?,
        "UPDATE channel_handles h SET opened_from = NULL, opened_at = NULL
           FROM (SELECT opened_from AS share, opened_at > now() - interval '1 day' AS fresh FROM channel_handles
                  WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND handle = $4 AND opened_from IS NOT NULL
                    AND NOT EXISTS (SELECT 1 FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND external_id = $5) FOR UPDATE) o
          WHERE h.sub_account_id = $1 AND h.account_id = $2 AND h.channel_account_id = $3 AND h.handle = $4 RETURNING o.share, o.fresh",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(account)), p(event.from.as_str()), p(event.external_id.as_str())],
    )
    .await?;
    Ok(opened.filter(|o| get(o, "fresh") == &Value::Bool(true)).map(|o| get(&o, "share").clone()))
}

async fn apply_message(deps: &Deps, ctx: &Ctx, account: &Row, event: &Inbound) -> Result<Applied, Error> {
    let channel = s(account, "channel");
    let account_id = id_of(account);
    let texted = channel == "sms" && !event.comment;
    let (blocked, from_user) = if texted { text_screen(ctx, &account_id, &event.from).await? } else { (false, None) };
    if blocked {
        return Ok(not_applied());
    }
    if from_user.is_some() {
        forwarded_reply(ctx, &account_id, &event.from, &event.body).await?;
        return Ok(Applied { applied: true, message_id: None });
    }
    let (media, missed) = fetched_media(deps, ctx, account, &event.media).await?;
    let body = if missed { joined([event.body.as_str(), UNREAD_FILE]) } else { event.body.clone() };
    if let Some(user_id) = event.user_id.as_ref().filter(|u| **u != event.from) {
        join_user_id(ctx, account, user_id, &event.from).await?;
    }
    let whatsapp = channel == "whatsapp";
    let from = if whatsapp && !event.comment { whatsapp_sender(ctx, account, &event.from).await? } else { event.from.clone() };
    let mut input = json!({ "channelAccountId": account_id, "from": from, "body": body, "externalId": event.external_id });
    if let Some(name) = &event.name {
        input["name"] = json!(name);
    }
    with_at(&mut input, &event.at);
    if !media.is_empty() {
        input["attachments"] = Value::Array(attachments_of(&media));
    }
    let mut extra = InboundExtra { flagged: media.iter().map(|m| m.flagged).collect(), ..InboundExtra::default() };
    if event.comment {
        extra.comment = Some(event.post_id.clone().unwrap_or_else(|| event.external_id.clone()));
    } else if let Some(post) = &event.post_id {
        extra.in_reply_to = Some(json!({ "kind": "story", "externalId": post }));
    }
    extra.last_name = event.last_name.clone().filter(|l| !l.is_empty());
    extra.username = event.username.clone();
    extra.own_phone = event.own_phone.clone();
    if let Some((external_id, quote)) = &event.reply_to {
        if !event.comment || have(ctx, account, external_id).await? {
            extra.in_reply_to = Some(answered(external_id, quote.as_deref()));
        }
    }
    extra.opt_out = event.opt_out.clone();
    let opened = if NAMED_BY_ID.contains(&channel.as_str()) && !event.comment { take_opened(ctx, account, event).await? } else { None };
    extra.shared = event.share.as_ref().map(crate::webhooks::Share::value).or(opened);
    let message = match add_inbound(deps, ctx, &input, extra).await {
        Ok(message) => message,
        Err(error) if is_users_own(&error) => return Ok(not_applied()),
        Err(error) => return Err(error),
    };
    let contact_id = text(&message, "contact_id").filter(|c| !c.is_empty());
    let inbound = s(&message, "direction") == "inbound";
    if let (Some(user_id), Some(contact)) = (&event.user_id, &contact_id) {
        keep_handle(ctx, account, user_id, contact).await?;
    }
    if let Some(contact) = contact_id.as_ref().filter(|_| whatsapp && from != event.from && inbound) {
        keep_handle(ctx, account, &event.from, contact).await?;
    }
    if let (true, Some(changed_to), Some(contact)) = (whatsapp, event.changed_to.as_ref().filter(|c| !c.is_empty()), &contact_id) {
        let place = place_of(&ctx.tenant)?;
        db_of(ctx)?
            .execute(
                "INSERT INTO channel_handles AS h (sub_account_id, account_id, channel_account_id, handle, contact_id, verified, replaces) VALUES ($1, $2, $3, $4, $5, true, $6)
           ON CONFLICT (sub_account_id, account_id, channel_account_id, handle) DO UPDATE SET replaces = EXCLUDED.replaces, replaced_at = now() WHERE h.contact_id = EXCLUDED.contact_id",
                &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(account)), p(changed_to.as_str()), p(contact.as_str()), p(from.as_str())],
            )
            .await?;
        ctx.activity.event(madops_base::context::BusinessEventInput {
            record_kind: Some("contact".to_owned()),
            record_id: Some(contact.clone()),
            ..madops_base::context::BusinessEventInput::new(NUMBER_CHANGED, crate::tools::channels::json_map(json!({ "contactId": contact, "channelAccountId": id_of(account) })))
        });
    }
    if NAMED_BY_ID.contains(&channel.as_str()) && !event.comment && event.name.is_none() && inbound {
        want_name(ctx, account, &s(&message, "contact_id"));
    }
    if texted && inbound {
        let contact_id = s(&message, "contact_id");
        let contact = contact_of(ctx, &contact_id).await.ok().flatten();
        let named = contact.map(|c| contact_display_name(&Value::Object(c))).unwrap_or_default();
        forward_text(
            ctx,
            json!({ "channelAccountId": id_of(account), "messageId": id_of(&message), "contactId": contact_id, "contactName": if named.is_empty() { event.from.clone() } else { named }, "body": event.body }),
        )
        .await?;
    }
    Ok(Applied { applied: true, message_id: Some(id_of(&message)) })
}

fn business_app(account: &Row) -> bool {
    get(account, "business_app") == &Value::Bool(true)
}

#[allow(clippy::too_many_lines)]
async fn apply(deps: &Deps, ctx: &Ctx, account: &Row, event: &ChannelEvent, reported: &[String]) -> Result<Applied, Error> {
    let channel = s(account, "channel");
    match event {
        ChannelEvent::Message(inbound) => apply_message(deps, ctx, account, inbound).await,
        ChannelEvent::Echo { to, body, external_id, at, media, share, reply_to } => {
            if channel == "whatsapp" && !business_app(account) {
                return Ok(not_applied());
            }
            if let Some(ours) = reported.first() {
                if link_provider_id(ctx, ours, external_id).await? {
                    return Ok(Applied { applied: true, message_id: Some(ours.clone()) });
                }
            }
            let (media, missed) = fetched_media(deps, ctx, account, media).await?;
            let from = text(account, "address").unwrap_or_else(|| match get(account, "external_id") {
                Value::Null => to.clone(),
                other => str_of(other),
            });
            let recipient = if channel == "whatsapp" { whatsapp_sender(ctx, account, to).await? } else { to.clone() };
            let mut input = json!({
                "channelAccountId": id_of(account),
                "from": from,
                "to": [recipient],
                "body": if missed { joined([body.as_str(), UNREAD_SENT_FILE]) } else { body.clone() },
                "externalId": external_id,
                "direction": "outbound",
            });
            with_at(&mut input, at);
            if !media.is_empty() {
                input["attachments"] = Value::Array(attachments_of(&media));
            }
            let in_reply_to = reply_to.as_ref().map(|named| answered(named, None));
            let extra = InboundExtra { business_app: true, in_reply_to, flagged: media.iter().map(|m| m.flagged).collect(), shared: share.as_ref().map(crate::webhooks::Share::value), ..InboundExtra::default() };
            let message = add_inbound(deps, ctx, &input, extra).await?;
            if NAMED_BY_ID.contains(&channel.as_str()) {
                if let Some(contact) = text(&message, "contact_id").filter(|c| !c.is_empty()) {
                    want_name(ctx, account, &contact);
                }
            }
            Ok(Applied { applied: true, message_id: Some(id_of(&message)) })
        }
        ChannelEvent::Edit { body, at, media, share, .. } => {
            let Some(on) = reported.first() else { return Ok(not_applied()) };
            let ask = EditAsk { body, at: at.as_deref(), media: media.as_deref(), share: share.as_ref().map(|s| s.as_ref().map(crate::webhooks::Share::value)) };
            Ok(Applied { applied: edit(deps, ctx, account, on, ask).await?, message_id: Some(on.clone()) })
        }
        ChannelEvent::Opened { by, share } => {
            let place = place_of(&ctx.tenant)?;
            let kept = db_of(ctx)?
                .execute(
                    "UPDATE channel_handles SET opened_from = $5, opened_at = now() WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND handle = $4",
                    &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(account)), p(by.as_str()), crate::util::js(&share.value())],
                )
                .await?;
            Ok(Applied { applied: kept > 0, message_id: None })
        }
        ChannelEvent::Unsent { at, .. } => {
            let Some(on) = reported.first() else { return Ok(not_applied()) };
            Ok(Applied { applied: unsend(ctx, on, at.as_deref()).await?, message_id: Some(on.clone()) })
        }
        ChannelEvent::Reaction { emoji, own, .. } => {
            let Some(on) = reported.first() else { return Ok(not_applied()) };
            Ok(Applied { applied: react(ctx, on, if *own { "business" } else { "contact" }, emoji.as_deref()).await?, message_id: Some(on.clone()) })
        }
        ChannelEvent::History { party, outbound, body, external_id, at } => {
            if channel != "whatsapp" || !business_app(account) {
                return Ok(not_applied());
            }
            let own = text(account, "address").unwrap_or_else(|| str_of(get(account, "external_id")));
            let party = whatsapp_sender(ctx, account, party).await?;
            let mut input = if *outbound {
                json!({ "channelAccountId": id_of(account), "from": own, "to": [party], "body": body, "externalId": external_id, "direction": "outbound" })
            } else {
                json!({ "channelAccountId": id_of(account), "from": party, "body": body, "externalId": external_id })
            };
            with_at(&mut input, at);
            let extra = InboundExtra { history: true, business_app: *outbound, ..InboundExtra::default() };
            let message = alone(ctx, "past message the WhatsApp Business app handed over", "conversations_one_item", add_inbound(deps, ctx, &input, extra)).await?;
            Ok(Applied { applied: message.is_some(), message_id: message.map(|m| id_of(&m)) })
        }
        ChannelEvent::Contact { phone, name } => {
            if channel != "whatsapp" || !business_app(account) {
                return Ok(not_applied());
            }
            let named = split_name(name.as_deref().unwrap_or(""));
            let made = alone(ctx, "contact from the WhatsApp Business app's contact book", "conversations_one_item", async {
                let forms = whatsapp_numbers(phone);
                for form in &forms {
                    if !contacts_with(ctx, "phone", form).await?.is_empty() {
                        return Ok(None);
                    }
                }
                for form in &forms {
                    if users_own(ctx, form).await? {
                        return Ok(None);
                    }
                }
                let mut ask = json!({ "phone": forms.first().cloned().unwrap_or_else(|| phone.clone()) });
                if let Some(first) = &named.first_name {
                    ask["firstName"] = json!(first);
                }
                if let Some(last) = &named.last_name {
                    ask["lastName"] = json!(last);
                }
                ask["source"] = json!("WhatsApp");
                ask["attribution"] = json!({ "via": "import" });
                match call_tool(ctx, "contacts.upsert", ask, None).await? {
                    CallResult::Err(e) => Err(e.into()),
                    ok => Ok(Some(ok)),
                }
            })
            .await?;
            Ok(Applied { applied: made.flatten().is_some(), message_id: None })
        }
        ChannelEvent::Status { to, provider_id, status, reason, error_code, reference, at } => {
            let Some(sent) = reported.first() else { return Ok(not_applied()) };
            if let Some(tried) = Tried::read(reference.as_deref()) {
                return Ok(Applied { applied: *status == "failed" && refused_later(ctx, &tried).await?, message_id: Some(sent.clone()) });
            }
            if reference.as_ref() == Some(sent) && to.as_ref().is_some_and(|t| !t.is_empty()) {
                link_provider_id(ctx, sent, provider_id).await?;
            }
            let mut ask = json!({ "messageId": sent, "status": status });
            if let Some(reason) = reason {
                ask["reason"] = json!(reason);
            }
            if let Some(code) = error_code {
                ask["errorCode"] = json!(code);
            }
            with_at(&mut ask, at);
            let after = report_status(ctx, &ask).await?;
            Ok(Applied { applied: true, message_id: Some(id_of(&after)) })
        }
        ChannelEvent::Marketing { phone, user_id, on, said, at } => {
            let (addresses, contact) = marketing_switched_by(ctx, account, phone.as_deref(), user_id.as_deref()).await?;
            for address in &addresses {
                let mut ask = json!({ "destination": destination_for(&channel, address), "channel": channel, "purpose": "marketing" });
                if let Some(contact) = &contact {
                    ask["contactId"] = json!(contact);
                }
                with_at(&mut ask, at);
                if *on {
                    ask["source"] = json!("network");
                    ask["wording"] = json!(said.as_deref().unwrap_or("User requested to resume marketing messages"));
                    ask["doubleOptIn"] = json!(false);
                } else {
                    ask["method"] = json!("network");
                    ask["note"] = json!("The person turned off marketing messages from this business in WhatsApp.");
                }
                call_tool(ctx, if *on { "consent.record" } else { "consent.withdraw" }, ask, None).await?.answered()?;
            }
            Ok(Applied { applied: !addresses.is_empty(), message_id: None })
        }
        ChannelEvent::Read { .. } => {
            for id in reported {
                report_status(ctx, &json!({ "messageId": id, "status": "read" })).await?;
            }
            Ok(Applied { applied: !reported.is_empty(), message_id: reported.first().cloned() })
        }
        ChannelEvent::Account { status, reason, quality, standing } => {
            let mut ask = json!({ "channelAccountId": id_of(account) });
            if let Some(status) = status {
                ask["status"] = json!(status);
            }
            if let Some(reason) = reason {
                ask["reason"] = json!(reason);
            }
            if let Some(quality) = quality {
                ask["quality"] = quality.clone();
            }
            if let Some(standing) = standing {
                ask["standing"] = standing.clone();
            }
            let result = call_tool(ctx, "channel-accounts.status.report", ask, None).await?;
            Ok(Applied { applied: result.ok(), message_id: None })
        }
        ChannelEvent::Template { name, language, outcome, reason, category } => {
            let mut ask = json!({ "channelAccountId": id_of(account), "name": name, "language": language, "outcome": outcome });
            if let Some(reason) = reason {
                ask["reason"] = json!(reason);
            }
            if let Some(category) = category {
                ask["category"] = json!(category);
            }
            let result = call_tool(ctx, "whatsapp-templates.review.report", ask, None).await?;
            Ok(Applied { applied: result.ok(), message_id: None })
        }
    }
}

fn verify(input: Value, request: IngressRequest) -> madops_base::tool::BoxFuture<Result<Option<VerifiedEvent>, Error>> {
    Box::pin(async move {
        let Some(deps) = ingress_deps() else { return Ok(None) };
        let Some(event) = named_event(&input, request.body.as_deref(), &request.headers) else { return Ok(None) };
        let channel_provider = if event.provider == "telnyx" { "twilio" } else { event.provider.as_str() };
        let connection = match deps.find_connection(channel_provider, &event.reference).await? {
            Some(c) => Some(c),
            None => deps.find_connection(channel_provider, &given_up_ref(&event.reference)).await?,
        };
        let Some(connection) = connection else { return Ok(None) };
        let urls = if event.provider == "twilio" { deps.number_urls(PATH).await? } else { Vec::new() };
        if !event_verifies(&event, &connection.secrets, &urls, deps.now().div_euclid(1000)) {
            return Ok(None);
        }
        Ok(Some(VerifiedEvent {
            connection_id: connection.id,
            account_id: connection.account_id,
            sub_account_id: connection.sub_account_id,
            event_id: event_id_of(&event.provider, &event.reference, &event.body),
        }))
    })
}

fn out_of(event_id: &str, kind: &str, applied: bool, message_id: Option<String>, account_id: Option<String>) -> Value {
    json!({ "eventId": event_id, "type": kind, "applied": applied, "messageId": message_id, "channelAccountId": account_id })
}

async fn receive(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let found = body_of(&input);
    let connection = input.get("connection").and_then(Value::as_str);
    let reference = found.as_ref().and_then(|(provider, body)| ref_of(provider, body, connection));
    let (Some((provider, body)), Some(reference)) = (found, reference) else {
        return Ok(kept(&ctx, out_of("", "unknown", false, None, None)));
    };
    let event_id = event_id_of(&provider, &reference, &body);
    let events = channel_events(&provider, &body);
    let channels: Vec<String> = channels_of(&provider).unwrap_or(&[]).iter().map(|c| (*c).to_owned()).collect();
    let copied = rows_of(
        db,
        "SELECT channel FROM channel_accounts WHERE sub_account_id = $1 AND account_id = $2 AND channel = ANY ($3::text[]) AND external_id = $4 AND deleted_at IS NULL
           AND channel NOT IN ('sms', 'mms', 'call') GROUP BY channel HAVING count(*) > 1",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), crate::util::arr(&channels), p(reference.as_str())],
    )
    .await?;
    for copy in &copied {
        let marks = {
            let held = ctx.activity.held();
            (held.lines.len(), held.events.len())
        };
        db.query("SAVEPOINT conversations_same_account", &[]).await?;
        let merged = async {
            let same = crate::tools::same_account::lock_same(db, &place, &s(copy, "channel"), &reference).await?;
            if same.len() > 1 {
                crate::tools::same_account::merge_rows(&ctx, db, &place, same, deps.now()).await?;
            }
            Ok::<(), Error>(())
        }
        .await;
        match merged {
            Ok(()) => {
                db.query("RELEASE SAVEPOINT conversations_same_account", &[]).await?;
            }
            Err(error) => {
                db.query("ROLLBACK TO SAVEPOINT conversations_same_account", &[]).await?;
                let mut held = ctx.activity.held();
                held.lines.truncate(marks.0);
                held.events.truncate(marks.1);
                drop(held);
                ctx.services.report(&format!("The copies of {} {reference} were not merged; the message was taken as before: {error}", s(copy, "channel")));
            }
        }
    }
    let account = one_of(
        db,
        "SELECT * FROM channel_accounts WHERE sub_account_id = $1 AND account_id = $2 AND channel = ANY ($3::text[]) AND external_id = $4 AND deleted_at IS NULL
         ORDER BY (status <> 'disconnected') DESC, created_at DESC LIMIT 1",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), crate::util::arr(&channels), p(reference.as_str())],
    )
    .await?;
    let kind = events.first().map_or("unknown", ChannelEvent::kind);
    let account_id = account.as_ref().map(id_of);
    let Some(account) = account.filter(|a| s(a, "status") != "disconnected") else {
        return Ok(kept(&ctx, out_of(&event_id, kind, false, None, account_id)));
    };
    let mut reported: Vec<Vec<String>> = Vec::new();
    for event in &events {
        reported.push(reported_on(db, &place, &account, event).await?);
    }
    let channel = s(&account, "channel");
    let lock_contacts = events.iter().any(|e| matches!(e, ChannelEvent::Status { error_code, .. } if opt_out_reported(&channel, error_code.as_deref())));
    let all: Vec<String> = reported.iter().flatten().cloned().collect();
    take_messages(db, &place, &all, Take { lock_contacts, ..Take::new("This report's Contact is being merged; send it again.") }).await?;
    let mut applied = false;
    let mut message_id: Option<String> = None;
    for (i, event) in events.iter().enumerate() {
        let on = reported.get(i).cloned().unwrap_or_default();
        let result = match event {
            ChannelEvent::Message(_) | ChannelEvent::Echo { .. } if provider == "meta" => {
                let what = format!("{} from {channel}", if matches!(event, ChannelEvent::Echo { .. }) { "message the account sent" } else { "message" });
                alone(&ctx, &what, "conversations_one_event", apply(&deps, &ctx, &account, event, &on)).await?.unwrap_or_else(not_applied)
            }
            _ => apply(&deps, &ctx, &account, event, &on).await?,
        };
        applied = applied || result.applied;
        if message_id.is_none() {
            message_id = result.message_id;
        }
    }
    if !ctx.activity.recorded() {
        ctx.activity.keep();
    }
    Ok(out_of(&event_id, kind, applied, message_id, Some(id_of(&account))))
}

pub fn events_tool() -> Tool {
    record_tool(Tool {
        name: "conversations.events.receive",
        title: "Receive a Channel provider's event",
        description: "Takes a Channel provider's signed webhook: Twilio for our numbers' texts and delivery reports, Meta for WhatsApp, Messenger and Instagram, Telegram and TikTok. Trusted only through its signature, checked with the provider's own method and the secret of the Channel account it names; each event applies once. Messages and comments join their conversations, delivery states and account changes are recorded, template reviews update their templates.",
        input: z::loose_object([
            ("provider", z::string().min(1.0).optional()),
            ("connection", z::string().min(1.0).optional()),
            ("payload", z::string().min(2.0).optional()),
            ("signature", z::string().min(1.0).optional()),
        ]),
        output: z::object([("eventId", z::string()), ("type", z::string()), ("applied", z::boolean()), ("messageId", z::uuid().nullable()), ("channelAccountId", z::uuid().nullable())]),
        tables: vec![
            "messages",
            "conversations",
            "message_attachments",
            "channel_handles",
            "record_files",
            "tickets",
            "channel_accounts",
            "whatsapp_templates",
            "conversation_drafts",
        ],
        action_class: ActionClass::Irreversible,
        principals: vec![PrincipalKind::Provider],
        permission: edits(),
        includes: vec!["contacts.get", "contacts.update", "consent.withdraw", "consent.record"],
        ingress: Some(SignedIngress {
            verify: Arc::new(verify),
            verify_all: None,
            replayed: Some(Arc::new(|saved: Value| {
                let mut out = saved;
                if let Some(map) = out.as_object_mut() {
                    map.insert("applied".into(), Value::Bool(false));
                }
                out
            })),
            quota: None,
            after_region_loss: Some(Arc::new(|input: &Value| if body_of(input).is_some_and(|(provider, _)| provider == "twilio") { "refetch" } else { "keep" })),
            address: None,
        }),
        examples: vec![json!({ "provider": "telegram", "connection": "tg_acct_example", "payload": "{\"bot\":\"tg_acct_example\",\"update_id\":1}", "signature": "secret" })],
        handler: handler(receive),
        ..Tool::default()
    })
}

fn name_text(value: Option<&str>) -> Option<String> {
    let t = slice(trim(value.unwrap_or("")), 0, Some(200));
    if t.is_empty() { None } else { Some(t) }
}

fn network_name(ask: &Ask, got: &ChannelProfile, wants_name: bool) -> Option<Value> {
    let mut found = Map::new();
    let (first, last) = (name_text(got.first_name.as_deref()), name_text(got.last_name.as_deref()));
    if wants_name && (first.is_some() || last.is_some()) {
        found.insert("firstName".into(), json!(first.unwrap_or_default()));
        found.insert("lastName".into(), json!(last));
    }
    let username = got.username.as_deref().filter(|u| ask.wants_username && USERNAME.is_match(u)).map(|u| format!("@{u}"));
    if let Some(username) = username.filter(|u| ask.username.as_ref() != Some(u)) {
        found.insert("handle".into(), json!({ "channel": ask.channel, "value": ask.person, "username": username }));
    }
    (!found.is_empty()).then_some(Value::Object(found))
}

fn picture_type(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.len() >= 3 && bytes[0] == 0xff && bytes[1] == 0xd8 && bytes[2] == 0xff {
        return Some(("image/jpeg", "jpg"));
    }
    if bytes.starts_with(&[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]) {
        return Some(("image/png", "png"));
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some(("image/gif", "gif"));
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some(("image/webp", "webp"));
    }
    None
}

struct Ask {
    provider: Arc<dyn ChannelProvider>,
    channel: String,
    account: String,
    person: String,
    key: Option<String>,
    username: Option<String>,
    wants_username: bool,
}

async fn read_picture(ask: &Ask, url: &str) -> Option<Value> {
    let got = ask
        .provider
        .media(&MediaAsk {
            account: ask.account.clone(),
            source: MediaSource { id: None, url: Some(url.to_owned()), file_name: Some("picture".to_owned()), content_type: None },
            key: ask.key.clone(),
            max_bytes: Some(PICTURE_MAX_BYTES as f64),
        })
        .await?
        .ok()??;
    if !trim(&got.content_type).to_lowercase().starts_with("image/") {
        return None;
    }
    let bytes = madops_base::js::node_base64(&got.content_base64);
    if bytes.is_empty() || bytes.len() > PICTURE_MAX_BYTES {
        return None;
    }
    let (content_type, extension) = picture_type(&bytes)?;
    let file_name = format!("profile-picture.{extension}");
    if signature_scan(&bytes, &file_name) == "infected" {
        return None;
    }
    Some(json!({ "fileName": file_name, "contentType": content_type, "contentBase64": base64::engine::general_purpose::STANDARD.encode(&bytes) }))
}

fn names_out(named: bool, pictured: bool, skipped: Option<&str>) -> Value {
    json!({ "named": named, "pictured": pictured, "skipped": skipped })
}

fn name_retry_key(contact_id: &str) -> String {
    format!("contact-name:{contact_id}")
}

async fn fill_name(deps: &Deps, ctx: &Ctx, contact_id: &str, tries: usize) -> Result<Value, Error> {
    let nothing = |skipped: &str| kept(ctx, names_out(false, false, Some(skipped)));
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let wrote = rows_of(
        db,
        "SELECT a.*, h.handle AS person FROM channel_handles h
       JOIN channel_accounts a ON a.sub_account_id = h.sub_account_id AND a.account_id = h.account_id AND a.id = h.channel_account_id
      WHERE h.sub_account_id = $1 AND h.account_id = $2 AND h.contact_id = $3 AND a.channel = ANY ($4::text[]) AND a.status <> 'disconnected' AND a.deleted_at IS NULL
      ORDER BY a.created_at LIMIT 5",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(contact_id), crate::util::arr(&NAMED_BY_ID.map(str::to_owned))],
    )
    .await?;
    if wrote.is_empty() {
        return Ok(nothing("The Contact wrote to no connected Messenger or Instagram account."));
    }
    let Some(contact) = contact_looks_of(ctx, contact_id).await? else { return Ok(nothing("The Contact is gone.")) };
    let wants_name = nameless(contact.first_name.as_deref(), contact.last_name.as_deref());
    let wants_picture = contact.photo_file_id.is_none();
    let handle_of = |channel: &str, person: &str| contact.handles.iter().find(|h| h["channel"] == channel && h["value"] == person);
    let no_username = |channel: &str, person: &str| handle_of(channel, person).is_some_and(|h| h["username"].is_null());
    let wants_username = wrote.iter().any(|w| s(w, "channel") == "instagram" && no_username("instagram", &str_of(get(w, "person"))));
    if !wants_name && !wants_picture && !wants_username {
        return Ok(nothing("The Contact has a name and a photo."));
    }
    let providers = deps.providers().await?;
    let mut asks: Vec<Ask> = Vec::new();
    for w in &wrote {
        let channel = s(w, "channel");
        let Some(provider) = channel_provider_for(&providers, &channel, &s(w, "sub_account_id")) else { continue };
        if !deps.can(&channel, "profile").await? {
            continue;
        }
        let person = str_of(get(w, "person"));
        let wants_username = wants_name || no_username(&channel, &person);
        let username = handle_of(&channel, &person).and_then(|h| h["username"].as_str()).map(str::to_owned);
        asks.push(Ask { provider, channel, account: str_of(get(w, "external_id")), person, key: account_key(db, w).await?, username, wants_username });
    }
    if asks.is_empty() {
        return Ok(nothing("No provider here gives names."));
    }
    if let Some(after) = NAME_RETRY_AFTER_MS.get(tries) {
        let now = deps.now();
        let mut data = Map::new();
        data.insert("contactId".into(), json!(contact_id));
        data.insert("tries".into(), json!(tries + 1));
        schedule_event(
            db,
            &ScheduledEventInput {
                record_kind: Some("contact".to_owned()),
                record_id: Some(contact_id.to_owned()),
                data: Some(data),
                now: Some(now),
                tool: Some(NAME_RETRY_TOOL.to_owned()),
                ..ScheduledEventInput::new(name_retry_key(contact_id), NAME_RETRY_EVENT, EventAt::Ms(now + after))
            },
        )
        .await?;
    }
    let found = ctx
        .services
        .outside(
            Box::new(move |_caller| {
                Box::pin(async move {
                    let mut name: Option<Value> = None;
                    let mut picture: Option<Value> = None;
                    let mut unanswered = false;
                    for ask in &asks {
                        if (name.is_some() || !(wants_name || wants_username)) && (picture.is_some() || !wants_picture) {
                            break;
                        }
                        let got = match ask.provider.profile(&ProfileAsk { account: ask.account.clone(), person: ask.person.clone(), key: ask.key.clone() }).await {
                            None | Some(Ok(None)) => None,
                            Some(Ok(Some(got))) => Some(got),
                            Some(Err(_)) => {
                                unanswered = true;
                                None
                            }
                        };
                        let Some(got) = got else { continue };
                        if name.is_none() {
                            name = network_name(ask, &got, wants_name);
                        }
                        if wants_picture && picture.is_none() {
                            if let Some(url) = &got.picture_url {
                                picture = read_picture(ask, url).await;
                            }
                        }
                    }
                    Ok(json!({ "name": name, "picture": picture, "unanswered": unanswered }))
                })
            }),
            Some(OutsideOptions { limit_seconds: Some(120), again: Ok(OutsideAgain::Reads) }),
        )
        .await?;
    let found_name = found.get("name").filter(|n| !n.is_null());
    let found_picture = found.get("picture").filter(|n| !n.is_null()).cloned();
    let retry = tries < NAME_RETRY_AFTER_MS.len() && found.get("unanswered") == Some(&Value::Bool(true)) && (found_name.is_none() || !wants_name);
    if !retry {
        cancel_events(db_of(ctx)?, &name_retry_key(contact_id)).await?;
    }
    if found_name.is_none() && found_picture.is_none() {
        let said = if retry {
            "The network did not answer; it is asked again later."
        } else if wants_name {
            "The network gave no name or picture."
        } else {
            "The network gave no picture."
        };
        return Ok(nothing(said));
    }
    let mut version = contact.version.clone();
    let mut named = false;
    let saved = match found_name {
        Some(name) => name_contact(ctx, contact_id, &version, name).await?,
        None => None,
    };
    if let Some(after) = saved {
        named = after != version;
        version = after;
    } else {
        let now = contact_looks_of(ctx, contact_id).await?;
        if now.is_none_or(|n| n.version != contact.version) {
            return Ok(nothing("The Contact changed while the network was asked."));
        }
    }
    let pictured = match &found_picture {
        None => false,
        Some(picture) => {
            let field = |k: &str| picture.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
            picture_contact(ctx, contact_id, &version, &field("fileName"), &field("contentType"), &field("contentBase64")).await?
        }
    };
    if named || pictured {
        return Ok(names_out(named, pictured, None));
    }
    Ok(nothing("The picture was filed on the Contact before."))
}

fn names_output() -> z::Schema {
    z::object([("named", z::boolean()), ("pictured", z::boolean()), ("skipped", z::string().nullable())])
}

const NAME_TABLES: [&str; 7] = ["records", "contacts", "contact_values", "record_state", "custom_field_index", "record_files", "record_file_blobs"];
const NAME_UNDO: &str = "A name or photo the network gave is changed by editing the Contact; the picture's file is deleted from the Contact's files.";

async fn names_fill(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let record_id = input.get("recordId").and_then(Value::as_str);
    match record_id.filter(|_| input.get("recordKind").and_then(Value::as_str) == Some("contact")) {
        None => Ok(kept(&ctx, names_out(false, false, Some("The event names no Contact.")))),
        Some(id) => fill_name(&deps, &ctx, id, 0).await,
    }
}

async fn names_retry(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let none = |skipped: &str| kept(&ctx, names_out(false, false, Some(skipped)));
    if !take_due(db_of(&ctx)?, input.get("eventId").and_then(Value::as_str).unwrap_or("")).await? {
        return Ok(none("No such ask is due."));
    }
    let data = input.get("data");
    let contact_id = data.and_then(|d| d.get("contactId")).and_then(Value::as_str).filter(|c| UUID.is_match(c)).map(str::to_owned);
    let tries = data.and_then(|d| d.get("tries")).and_then(Value::as_f64).filter(|t| t.is_finite() && t.trunc() == *t).unwrap_or(NAME_RETRY_AFTER_MS.len() as f64);
    let Some(contact_id) = contact_id else { return Ok(none("The ask names no Contact.")) };
    let tries = tries.max(1.0);
    fill_name(&deps, &ctx, &contact_id, if tries > usize::MAX as f64 { usize::MAX } else { tries as usize }).await
}

async fn numbers_change(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let nothing = |skipped: String| kept(&ctx, json!({ "changed": false, "skipped": skipped }));
    let Some(contact_id) = input.get("recordId").and_then(Value::as_str).filter(|_| input.get("recordKind").and_then(Value::as_str) == Some("contact")) else {
        return Ok(nothing("The event names no Contact.".to_owned()));
    };
    let place = place_of(&ctx.tenant)?;
    let changed = one_of(
        db_of(&ctx)?,
        "SELECT h.handle, h.replaces FROM channel_handles h
           JOIN channel_accounts a ON a.sub_account_id = h.sub_account_id AND a.account_id = h.account_id AND a.id = h.channel_account_id
          WHERE h.sub_account_id = $1 AND h.account_id = $2 AND h.contact_id = $3 AND a.channel = 'whatsapp' AND h.replaces IS NOT NULL
          ORDER BY coalesce(h.replaced_at, h.created_at) DESC LIMIT 1",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(contact_id)],
    )
    .await?;
    let Some(changed) = changed else { return Ok(nothing("WhatsApp named no number this Contact changed to.".to_owned())) };
    let read = call_tool(&ctx, "contacts.get", json!({ "id": contact_id }), None).await?;
    let CallResult::Ok { data: contact, .. } = read else { return Ok(nothing("The Contact is gone.".to_owned())) };
    let next = whatsapp_numbers(&s(&changed, "handle")).into_iter().next();
    let phone = contact.get("phone");
    let Some(next) = next.filter(|_| phone == Some(get(&changed, "replaces"))) else {
        return Ok(nothing("The Contact's phone is not the number they changed from.".to_owned()));
    };
    if phone.and_then(Value::as_str) == Some(next.as_str()) {
        return Ok(nothing("The Contact has the new number already.".to_owned()));
    }
    let moved = call_tool(&ctx, "contacts.update", json!({ "id": contact_id, "version": contact.get("version"), "phone": next }), Some(&format!("whatsapp-number:{next}"))).await?;
    Ok(match moved {
        CallResult::Ok { .. } => json!({ "changed": true, "skipped": null }),
        CallResult::Err(e) => nothing(format!("The Contact kept their phone: {}", e.message)),
    })
}

pub fn contact_names_tool() -> Tool {
    record_tool(Tool {
        name: "conversations.contact-names.fill",
        title: "Name a Contact and file their photo from the network",
        description: "The platform's own job: once a message is kept from or to someone Messenger or Instagram names by an id alone, asks the network for their name and picture with the Page's or Instagram account's own token. The Contact takes the network's name while it has none; their @username is kept on the Channel handle, and shown where there is no name; the picture, read at once, is filed on the Contact as their photo while they have none. A Contact someone named is never renamed, and a photo someone set is never replaced. A network that refuses changes nothing more, and their next message asks again; one that does not answer is asked again later.",
        input: event_job_input(),
        output: names_output(),
        tables: NAME_TABLES.to_vec(),
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none(NAME_UNDO),
        permission: edits(),
        principals: vec![PrincipalKind::System],
        on_events: vec![NAME_WANTED],
        when_paused: Some(WhenPaused::Hold),
        platform_calls: vec!["contacts.get", "contacts.update", "records.files.upload"],
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": NAME_WANTED, "recordKind": "contact", "recordId": EXAMPLE_ID })],
        handler: handler(names_fill),
        ..Tool::default()
    })
}

pub fn contact_names_retry_tool() -> Tool {
    record_tool(Tool {
        name: NAME_RETRY_TOOL,
        title: "Ask the network again for a Contact's name",
        description: "For the platform's timers only: asks Messenger or Instagram again for the name and picture of a Contact it names by an id alone, after it did not answer, as conversations.contact-names.fill does.",
        input: due_event(),
        output: names_output(),
        tables: NAME_TABLES.to_vec(),
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none(NAME_UNDO),
        permission: edits(),
        principals: vec![PrincipalKind::System],
        platform_calls: vec!["contacts.get", "contacts.update", "records.files.upload"],
        examples: vec![json!({
            "eventId": EXAMPLE_ID,
            "type": NAME_RETRY_EVENT,
            "recordKind": "contact",
            "recordId": EXAMPLE_ID,
            "data": { "contactId": EXAMPLE_ID, "tries": 1 },
            "activityId": null,
            "occurredAt": "2027-01-18T09:00:00.000Z",
        })],
        handler: handler(names_retry),
        ..Tool::default()
    })
}

pub fn contact_numbers_tool() -> Tool {
    record_tool(Tool {
        name: "conversations.contact-numbers.change",
        title: "Move a Contact's phone to the WhatsApp number they changed to",
        description: "The platform's own job: when WhatsApp says the person changed their number, the Contact's phone, while it is still the number they changed from, becomes the new one, so replies go there. A phone someone changed since is left as it is.",
        input: event_job_input(),
        output: z::object([("changed", z::boolean()), ("skipped", z::string().nullable())]),
        tables: vec!["records", "contacts", "contact_values", "record_state", "custom_field_index"],
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("A phone WhatsApp's number change moved is changed back by editing the Contact."),
        permission: edits(),
        principals: vec![PrincipalKind::System],
        on_events: vec![NUMBER_CHANGED],
        when_paused: Some(WhenPaused::Hold),
        platform_calls: vec!["contacts.get", "contacts.update"],
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": NUMBER_CHANGED, "recordKind": "contact", "recordId": EXAMPLE_ID })],
        handler: handler(numbers_change),
        ..Tool::default()
    })
}

pub fn tools() -> Vec<Tool> {
    vec![events_tool(), contact_names_tool(), contact_names_retry_tool(), contact_numbers_tool()]
}
