// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use madops_base::context::{BusinessEventInput, CallResult, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base::event_jobs::event_job_input;
use madops_base::ids::new_id;
use madops_base::js::node_base64;
use madops_base::json::iso_ms;
use madops_base::kit::{bearer_text, hide_secrets};
use madops_base::record::country::place_language;
use madops_base::record::state::{find_records, hold_records};
use madops_base::record::util::forbidden;
use madops_base::record::{Place, code_addresses, db_of, invalid, not_found, place_of, record_tool, text_box_left_empty};
use madops_base::shared::js::to_lower;
use madops_base::shared::network::visitor_network;
use madops_base::shared::person_name::split_name;
use madops_base::shared::visitor_files::{VISITOR_FILE_BYTES, VISITOR_FILES_AT_ONCE};
use madops_base::shared::words;
use madops_base::tenant::PrincipalKind;
use madops_base::visit_source::arrived;
use madops_base::tool::{ActionClass, BoxFuture, Permission, PublicToken, RoleAction, Tool, UndoRule, VisitorEntry, handler, WhenPaused};
use madops_base::z;
use rand::Rng;
use regex::Regex;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::calls::call_tool;
use crate::deps::{Deps, deps_of};
use crate::hears::{ANSWERING, rules_of};
use crate::objects::{CONVERSATION, MESSAGE, change_object, log_object};
use crate::schemas::{instant, pre_chat_field};
use crate::sla::{BusinessHours, business_minutes_between};
use crate::store::{MODULE, NewMessage, chat_conversations, follow_contact, insert_message};
use crate::tools::messages::{InboundExtra, add_inbound, bytes_of, can_text};
use crate::util::{Row, get, id_of, ms, num, one_of, p, rows_of, s, str_of, text};
use crate::widget::{AFTER_HOURS, DEFAULT_AWAY_MESSAGE, SPAM_TAG, allows_host, closed_at, host_of, is_voice_note, spam_dnd, visitor_file_type, widget_of as settings_of};

pub const WIDGET_TOKEN: &str = "conversations.chat-widget";
const MAX_BODY: usize = 5_000;
const BURST_MESSAGES: f64 = 10.0;
const BURST_SECONDS: i64 = 10;
const NEW_CHATS_WINDOW_SECONDS: i64 = 600;
const NEW_CHATS_PER_WIDGET: f64 = 1_000.0;
const NEW_CHATS_PER_ADDRESS: f64 = 100.0;
const UPLOAD_WAITS_MS: i64 = 60 * 60 * 1000;
const SPAM_LINKS: usize = 3;
pub const CHAT_FLAGGED: &str = "live-chat.visitor.flagged";

fn widget_key() -> z::Schema {
    z::string().min(1.0).max(200.0)
}

fn visitor_file() -> z::Schema {
    z::object([
        ("fileName", z::string().trim().min(1.0).max(255.0)),
        ("contentType", z::string().max(200.0).optional()),
        ("contentBase64", z::string().max(((VISITOR_FILE_BYTES as f64 * 4.0) / 3.0).ceil() + 4.0)),
    ])
}

fn visitor_token() -> z::Schema {
    z::string().min(24.0).max(200.0)
}

fn hash_of(visitor_token: &str) -> String {
    hex(&Sha256::digest(visitor_token.as_bytes()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unknown_chat() -> ToolError {
    ToolError::new(ErrorCode::Unauthenticated, "This chat is not known here; open the widget again to start a new one.")
}

fn not_here(host: Option<&str>) -> ToolError {
    forbidden(
        match host {
            None => "This chat widget opens only on the websites it allows; name the page it runs on.".to_owned(),
            Some(host) => format!("This chat widget does not open on {host}."),
        },
        None,
    )
}

fn random_text(bytes: usize) -> String {
    let mut buffer = vec![0u8; bytes];
    rand::rng().fill_bytes(&mut buffer);
    URL_SAFE_NO_PAD.encode(buffer)
}

fn new_token(origin: Option<&str>) -> String {
    let random = random_text(24);
    match origin {
        Some(origin) if origin.encode_utf16().count() <= 120 => format!("{random}.{}", URL_SAFE_NO_PAD.encode(origin.as_bytes())),
        _ => random,
    }
}

static ORIGIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9.-]+(:\d{1,5})?$").expect("origin pattern"));

fn origin_in_token(visitor_token: &str) -> Option<String> {
    let encoded = visitor_token.split('.').nth(1)?;
    if encoded.is_empty() {
        return None;
    }
    let origin = to_lower(&String::from_utf8_lossy(&node_base64(encoded)));
    ORIGIN.is_match(&origin).then_some(origin)
}

fn host_in_token(visitor_token: &str) -> Option<String> {
    origin_in_token(visitor_token).and_then(|o| host_of(&o))
}

fn page_origin(page_url: Option<&str>) -> Option<String> {
    let url = madops_base::front::start::whatwg_url(page_url?)?;
    if url.protocol != "https:" && url.protocol != "http:" {
        return None;
    }
    let rest = url.href.split_once("://").map_or("", |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    Some(to_lower(host))
}

fn page_shown(page_url: &str) -> Option<Value> {
    let host = page_origin(Some(page_url))?;
    let href = madops_base::front::start::whatwg_url(page_url)?.href;
    let address = href.split('#').next()?;
    let (page, query) = address.split_once('?').unwrap_or((address, ""));
    let campaign = query.split('&').filter(|pair| pair.starts_with("utm_")).collect::<Vec<_>>().join("&");
    let path = page.splitn(4, '/').nth(3).unwrap_or_default();
    let shown = hide_secrets(&format!("{host}/{path}{}{campaign}", if campaign.is_empty() { "" } else { "?" }));
    Some(json!({ "kind": "page", "title": shown, "url": href.starts_with("https:").then(|| format!("https://{shown}")) }))
}

async fn new_page(db: &Db, place: &Place, widget: &Row, handle: &str, page_url: &str) -> Result<Option<Value>, Error> {
    if !allows_host(&settings_of(widget), host_of(page_url).as_deref()) {
        return Ok(None);
    }
    let Some(page) = page_shown(page_url) else { return Ok(None) };
    let last = one_of(
        db,
        "SELECT shared ->> 'title' AS page FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND channel = 'live-chat'
        AND (CASE WHEN direction = 'inbound' THEN from_address ELSE to_addresses[1] END) = $4 AND shared ->> 'kind' = 'page' ORDER BY at DESC, id DESC LIMIT 1",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(widget)), p(handle)],
    )
    .await?;
    let path = |page: String| page.split('?').next().map(str::to_owned);
    let same = last.and_then(|l| text(&l, "page")).and_then(path) == page["title"].as_str().map(str::to_owned).and_then(path);
    Ok((!same).then_some(page))
}

async fn chat_origin(ctx: &Ctx, widget_key: &str, origin: Option<String>) -> Result<Vec<String>, Error> {
    let Some(origin) = origin else { return Ok(Vec::new()) };
    let widget = any_widget_of(db_of(ctx)?, &place_of(&ctx.tenant)?, widget_key).await?;
    Ok(match widget {
        Some(widget) if allows_host(&settings_of(&widget), host_of(&origin).as_deref()) => vec![origin],
        _ => Vec::new(),
    })
}

async fn widget_of(db: &Db, place: &Place, widget_key: &str) -> Result<Row, Error> {
    let row = one_of(
        db,
        "SELECT * FROM channel_accounts WHERE sub_account_id = $1 AND account_id = $2 AND channel = 'live-chat' AND address = $3 AND deleted_at IS NULL
     ORDER BY (status <> 'disconnected') DESC, created_at DESC LIMIT 1",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(widget_key)],
    )
    .await?;
    let Some(row) = row else { return Err(ToolError::new(ErrorCode::Unauthenticated, "This key names no chat widget.").into()) };
    if s(&row, "status") != "healthy" || settings_of(&row).get("open") == Some(&Value::Bool(false)) {
        return Err(invalid("widgetKey", "This chat is not available right now.").into());
    }
    Ok(row)
}

pub fn member_handle(contact_id: &str) -> String {
    format!("member-{contact_id}")
}

pub async fn member_contact(ctx: &Ctx, db: &Db, place: &Place) -> Result<String, Error> {
    let id = ctx.tenant.principal.id.clone();
    let found = find_records(db, place, std::slice::from_ref(&id), false).await?;
    match found.get(&id) {
        Some(record) if record.kind == "contact" && record.deleted_at.is_none() => Ok(id),
        _ => Err(not_found().into()),
    }
}

async fn visitor_of(db: &Db, place: &Place, widget: &Row, visitor_token: &str, lock: bool) -> Result<Option<Row>, Error> {
    one_of(
        db,
        &format!(
            "SELECT * FROM live_chat_visitors WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND token_hash = $4 {}",
            if lock { "FOR UPDATE" } else { "" }
        ),
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(widget)), p(hash_of(visitor_token))],
    )
    .await
}

fn quota(message: String, retry_after_seconds: i64) -> Error {
    let mut error = ToolError::new(ErrorCode::QuotaExceeded, message);
    error.retry_after_seconds = Some(retry_after_seconds.max(0) as u64);
    error.into()
}

async fn new_chat_allowed(db: &Db, place: &Place, widget: &Row, opened_from: Option<&str>) -> Result<(), Error> {
    db.query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))", &[p(format!("live-chat.new:{}", place.sub_account_id))]).await?;
    let Some(counted) = one_of(
        db,
        "SELECT count(*) FILTER (WHERE channel_account_id = $3) AS widget,
            count(*) FILTER (WHERE $5::text IS NOT NULL AND opened_from = $5) AS address,
            min(created_at) FILTER (WHERE channel_account_id = $3) AS first_widget,
            min(created_at) FILTER (WHERE opened_from = $5) AS first_address, now() AS now
       FROM live_chat_visitors
      WHERE sub_account_id = $1 AND account_id = $2 AND created_at > now() - make_interval(secs => $4)
        AND (channel_account_id = $3 OR ($5::text IS NOT NULL AND opened_from = $5))",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(widget)), p(NEW_CHATS_WINDOW_SECONDS.to_string()), p(opened_from.map(str::to_owned))],
    )
    .await? else {
        return Ok(());
    };
    let now = ms(&counted, "now").unwrap_or(0);
    let widget_start = (num(&counted, "widget") >= NEW_CHATS_PER_WIDGET).then(|| ms(&counted, "first_widget").unwrap_or(now));
    let address_start = (num(&counted, "address") >= NEW_CHATS_PER_ADDRESS).then(|| ms(&counted, "first_address").unwrap_or(now));
    let Some(oldest) = widget_start.max(address_start) else { return Ok(()) };
    let wait = ((oldest + NEW_CHATS_WINDOW_SECONDS * 1000 - now) as f64 / 1000.0).ceil() as i64;
    let retry = wait.max(1);
    Err(quota(format!("Too many new chats at once; try again in {retry} seconds."), retry))
}

struct Burst {
    started_at: i64,
    count: f64,
}

fn burst_of(chat: Option<&Row>, now: i64) -> Result<Burst, Error> {
    let Some(chat) = chat else { return Ok(Burst { started_at: now, count: 1.0 }) };
    let started = ms(chat, "burst_started_at").unwrap_or(0);
    let fresh = now - started >= BURST_SECONDS * 1000;
    let count = if fresh { 0.0 } else { num(chat, "burst_count") };
    if count >= BURST_MESSAGES {
        let retry = (((started + BURST_SECONDS * 1000 - now) as f64 / 1000.0).ceil() as i64).max(1);
        return Err(quota(format!("Too many messages at once; wait {retry} seconds and send again."), retry));
    }
    Ok(Burst { started_at: if fresh { now } else { started }, count: count + 1.0 })
}

async fn take_burst(db: &Db, place: &Place, visitor: &Row, now: i64) -> Result<(), Error> {
    let next = burst_of(Some(visitor), now)?;
    db.execute(
        "UPDATE live_chat_visitors SET burst_started_at = $4, burst_count = $5 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(visitor)), p(iso_ms(next.started_at)), crate::util::pv(&z::number_value(next.count))],
    )
    .await?;
    Ok(())
}

enum TurnOf<'a> {
    Token(&'a str),
    Member(&'a str),
}

async fn chat_turn(db: &Db, widget_id: &str, of: TurnOf<'_>) -> Result<(), Error> {
    let key = match of {
        TurnOf::Token(hash) => format!("live-chat.visitor:{widget_id}:{hash}"),
        TurnOf::Member(handle) => format!("live-chat.member:{widget_id}:{handle}"),
    };
    db.query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))", &[p(key)]).await?;
    Ok(())
}

enum ChatKind {
    Visitor { token: String, opened_from: Option<String>, host: Option<String> },
    Member,
}

struct Chat {
    row: Option<Row>,
    id: String,
    handle: String,
    kind: ChatKind,
}

impl Chat {
    async fn lock(&self, db: &Db, place: &Place, widget: &Row) -> Result<Row, Error> {
        match &self.kind {
            ChatKind::Visitor { token, opened_from, host } => {
                if self.row.is_none() {
                    db.execute(
                        "INSERT INTO live_chat_visitors (sub_account_id, account_id, id, channel_account_id, token_hash, handle, opened_from, host) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
           ON CONFLICT (sub_account_id, account_id, channel_account_id, token_hash) DO NOTHING",
                        &[
                            p(place.sub_account_id.as_str()),
                            p(place.account_id.as_str()),
                            p(self.id.as_str()),
                            p(id_of(widget)),
                            p(hash_of(token)),
                            p(self.handle.as_str()),
                            p(opened_from.clone()),
                            p(host.clone()),
                        ],
                    )
                    .await?;
                }
                let visitor = visitor_of(db, place, widget, token, true).await?.ok_or_else(unknown_chat)?;
                if id_of(&visitor) != self.id {
                    let mut error = ToolError::new(ErrorCode::OperationInProgress, "This chat was opening at the same moment; send it again.");
                    error.retry_after_seconds = Some(1);
                    return Err(error.into());
                }
                Ok(visitor)
            }
            ChatKind::Member => {
                if self.row.is_none() {
                    db.execute(
                        "INSERT INTO live_chat_visitors (sub_account_id, account_id, id, channel_account_id, token_hash, handle) VALUES ($1, $2, $3, $4, $5, $6)",
                        &[
                            p(place.sub_account_id.as_str()),
                            p(place.account_id.as_str()),
                            p(self.id.as_str()),
                            p(id_of(widget)),
                            p(hash_of(&random_text(32))),
                            p(self.handle.as_str()),
                        ],
                    )
                    .await?;
                }
                find_member_chat(db, place, widget, &self.handle, true).await?.ok_or_else(|| Error::other("a Member's new chat came back empty"))
            }
        }
    }
}

async fn visitor_chat(ctx: &Ctx, db: &Db, place: &Place, widget: &Row, visitor_token: &str) -> Result<Chat, Error> {
    let host = host_in_token(visitor_token);
    if let Some(host) = &host {
        if !allows_host(&settings_of(widget), Some(host)) {
            return Err(not_here(Some(host)).into());
        }
    }
    let hash = hash_of(visitor_token);
    chat_turn(db, &id_of(widget), TurnOf::Token(&hash)).await?;
    let row = visitor_of(db, place, widget, visitor_token, false).await?;
    let opened_from = ctx.client_address.as_ref().map(|address| hex(&Sha256::digest(format!("chat-address\n{}", visitor_network(address)).as_bytes())));
    if row.is_none() {
        new_chat_allowed(db, place, widget, opened_from.as_deref()).await?;
    }
    let id = row.as_ref().map_or_else(new_id, id_of);
    let handle = row.as_ref().map_or_else(|| format!("visitor-{id}"), |r| s(r, "handle"));
    Ok(Chat { row, id, handle, kind: ChatKind::Visitor { token: visitor_token.to_owned(), opened_from, host } })
}

async fn find_member_chat(db: &Db, place: &Place, widget: &Row, handle: &str, lock: bool) -> Result<Option<Row>, Error> {
    one_of(
        db,
        &format!(
            "SELECT * FROM live_chat_visitors WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND handle = $4 ORDER BY created_at LIMIT 1 {}",
            if lock { "FOR UPDATE" } else { "" }
        ),
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(widget)), p(handle)],
    )
    .await
}

async fn member_chat(db: &Db, place: &Place, widget: &Row, contact_id: &str) -> Result<Chat, Error> {
    let handle = member_handle(contact_id);
    chat_turn(db, &id_of(widget), TurnOf::Member(&handle)).await?;
    hold_records(db, place, &[contact_id.to_owned()]).await?;
    let row = find_member_chat(db, place, widget, &handle, false).await?;
    db.execute(
        "INSERT INTO channel_handles (sub_account_id, account_id, channel_account_id, handle, contact_id, verified) VALUES ($1, $2, $3, $4, $5, true)
     ON CONFLICT (sub_account_id, account_id, channel_account_id, handle) DO UPDATE SET contact_id = EXCLUDED.contact_id, verified = true",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(widget)), p(handle.as_str()), p(contact_id)],
    )
    .await?;
    let id = row.as_ref().map_or_else(new_id, id_of);
    Ok(Chat { row, id, handle, kind: ChatKind::Member })
}

#[derive(Default)]
struct Typed {
    name: Option<String>,
    email: Option<String>,
    phone: Option<String>,
}

fn came_from_field() -> z::Schema {
    z::object([("page", z::string().max(2_000.0)), ("referrer", z::string().max(2_000.0).optional())]).optional()
}

fn from_chat(came: Option<&Value>) -> Value {
    let mut from = arrived(came);
    from.insert("via".into(), json!("chat"));
    Value::Object(from)
}

async fn typed_contact(ctx: &Ctx, handle: &str, typed: &Typed, flagged: bool, fill_blank_name: bool, came: Option<&Value>) -> Result<(String, bool), Error> {
    let split = split_name(typed.name.as_deref().unwrap_or(""));
    let mut ask = Map::new();
    if let Some(first) = split.first_name {
        ask.insert("firstName".into(), json!(first));
    }
    if let Some(last) = split.last_name {
        ask.insert("lastName".into(), json!(last));
    }
    if let Some(email) = &typed.email {
        ask.insert("email".into(), json!(to_lower(email)));
    }
    if let Some(phone) = &typed.phone {
        ask.insert("phone".into(), json!(phone));
    }
    ask.insert("handle".into(), json!({ "channel": "live-chat", "value": handle }));
    ask.insert("source".into(), json!("live chat"));
    ask.insert("attribution".into(), from_chat(came.filter(|_| !flagged)));
    if flagged {
        ask.insert("tags".into(), json!([SPAM_TAG]));
    }
    if fill_blank_name {
        ask.insert("fillBlankName".into(), json!(true));
        ask.insert("holdsNoRows".into(), json!(true));
    }
    let data = call_tool(ctx, "contacts.upsert", Value::Object(ask), None).await?.into_result()?;
    let contact_id = data.get("contact").and_then(|c| c.get("id")).map(str_of).unwrap_or_default();
    Ok((contact_id, data.get("result").and_then(Value::as_str) == Some("created")))
}

async fn code_holder(ctx: &Ctx, db: &Db, place: &Place, typed: &Typed) -> Result<Option<String>, Error> {
    for (kind, value) in [("email", &typed.email), ("phone", &typed.phone)] {
        let Some(value) = value else { continue };
        let found = call_tool(ctx, "contacts.holders.find", json!({ kind: value }), None).await?.into_result()?;
        let Some(id) = found["owner"].as_str() else { continue };
        if code_addresses(db, place, id).await?.iter().any(|own| found["address"] == own.as_str()) {
            return Ok(Some(id.to_owned()));
        }
    }
    Ok(None)
}

async fn link_chat(ctx: &Ctx, db: &Db, place: &Place, widget: &Row, handle: &str, contact_id: &str, known: bool) -> Result<(), Error> {
    let held = one_of(
        db,
        "SELECT contact_id FROM channel_handles WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND handle = $4",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(widget)), p(handle)],
    )
    .await?;
    let Some(held) = held else {
        db.execute(
            "INSERT INTO channel_handles (sub_account_id, account_id, channel_account_id, handle, contact_id, verified, typed_known) VALUES ($1, $2, $3, $4, $5, false, $6) ON CONFLICT DO NOTHING",
            &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(widget)), p(handle), p(contact_id), p(known)],
        )
        .await?;
        return Ok(());
    };
    if s(&held, "contact_id") == contact_id {
        return Ok(());
    }
    let chats = chat_conversations(db, place, &id_of(widget), handle, None).await?;
    db.execute(
        "UPDATE channel_handles SET contact_id = $5, verified = false, typed_known = $6 WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND handle = $4",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(widget)), p(handle), p(contact_id), p(known)],
    )
    .await?;
    for chat in chats {
        let mut set = Map::new();
        set.insert("contact_id".into(), json!(contact_id));
        let moved = change_object(ctx, db, place, &CONVERSATION, &chat, &set).await?;
        db.execute(
            "UPDATE conversations SET contact_verified = false WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(&chat))],
        )
        .await?;
        follow_contact(db, place, &moved).await?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn say_away(ctx: &Ctx, db: &Db, place: &Place, widget: &Row, visitor: &Row, message: &Row, settings: &Value, now: i64) -> Result<(), Error> {
    let told = ms(visitor, "away_at");
    if let (Some(told), Some(hours)) = (told, settings.get("officeHours").filter(|h| !h.is_null())) {
        if business_minutes_between(told, now, &BusinessHours::from_value(hours)) == 0 {
            return Ok(());
        }
    }
    let away = match settings.get("awayMessage").map(str_of).unwrap_or_default() {
        own if own != DEFAULT_AWAY_MESSAGE => own,
        _ => words::words(place_language(db, place).await?, "server.chat.awayReply", &[]),
    };
    let reply = insert_message(
        db,
        place,
        &NewMessage {
            conversation_id: s(message, "conversation_id"),
            contact_id: s(message, "contact_id"),
            kind: "message".to_owned(),
            direction: "outbound".to_owned(),
            channel: "live-chat".to_owned(),
            channel_account_id: Some(id_of(widget)),
            from: text(widget, "address"),
            to: vec![s(visitor, "handle")],
            body: away,
            status: "sent".to_owned(),
            at: Some(iso_ms(now)),
            author: Some(("live-chat".to_owned(), id_of(widget))),
            sent_from_here: true,
            ..NewMessage::default()
        },
        ctx.now(),
    )
    .await?
    .ok_or_else(|| Error::other("the away message came back empty"))?;
    log_object(ctx, &MESSAGE, None, &reply);
    db.execute(
        "UPDATE live_chat_visitors SET away_at = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(visitor)), p(iso_ms(now))],
    )
    .await?;
    Ok(())
}

fn with_commas(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn checked_body(body: &str, files: usize) -> Result<(), Error> {
    if madops_base::shared::js::trim(body).is_empty() && files == 0 {
        return Err(invalid("body", "The message is empty.").into());
    }
    let length = body.encode_utf16().count();
    if length > MAX_BODY {
        return Err(invalid("body", format!("A chat message holds at most 5,000 characters; this one has {}.", with_commas(length))).into());
    }
    Ok(())
}

#[derive(Clone)]
struct InboundFile {
    file_name: String,
    content_type: String,
    content_base64: String,
}

fn invalid_all(problems: Vec<FieldProblem>) -> Error {
    let message = problems.iter().map(|p| p.message.clone()).collect::<Vec<_>>().join(" ");
    ToolError::new(ErrorCode::InvalidInput, message).with_fields(problems).into()
}

fn truthy(value: Option<&Value>) -> bool {
    value.is_some_and(madops_base::js::truthy)
}

fn visitor_files(settings: &Value, files: &[Value]) -> Result<Vec<InboundFile>, Error> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let attachments = truthy(settings.get("attachments"));
    let voice_notes = truthy(settings.get("voiceNotes"));
    if !attachments && !voice_notes {
        return Err(invalid("attachments", "This chat takes no files.").into());
    }
    if files.len() > VISITOR_FILES_AT_ONCE {
        return Err(invalid("attachments", format!("Send at most {VISITOR_FILES_AT_ONCE} files in one message.")).into());
    }
    let mut problems = Vec::new();
    let mut taken = Vec::new();
    for (i, file) in files.iter().enumerate() {
        let name = file.get("fileName").map(str_of).unwrap_or_default();
        let base64 = file.get("contentBase64").map(str_of).unwrap_or_default();
        let bytes = node_base64(&base64);
        let kind = if bytes.is_empty() || bytes.len() > VISITOR_FILE_BYTES { None } else { visitor_file_type(&bytes) };
        let voice = kind.is_some_and(is_voice_note);
        let path = format!("attachments.{i}");
        if bytes.is_empty() {
            problems.push(FieldProblem::new(path, format!("{name} is empty.")));
        } else if bytes.len() > VISITOR_FILE_BYTES {
            problems.push(FieldProblem::new(path, format!("{name} is over 10 MB, the most a chat takes.")));
        } else if kind.is_none() || (voice && !voice_notes) {
            problems.push(FieldProblem::new(path, if attachments { format!("{name} is not a picture or a PDF.") } else { format!("{name} is not a voice note.") }));
        } else if !voice && !attachments {
            problems.push(FieldProblem::new(path, format!("This chat takes voice notes only; {name} is not one.")));
        }
        taken.push(InboundFile { file_name: name, content_type: kind.unwrap_or("").to_owned(), content_base64: base64 });
    }
    if !problems.is_empty() {
        return Err(invalid_all(problems));
    }
    Ok(taken)
}

struct Waiting {
    files: Vec<InboundFile>,
    ids: Vec<String>,
}

async fn waiting_uploads(db: &Db, place: &Place, widget: &Row, chat: &Chat, ids: &[String], now: i64) -> Result<Waiting, Error> {
    if ids.is_empty() {
        return Ok(Waiting { files: Vec::new(), ids: Vec::new() });
    }
    let found = if chat.row.is_none() {
        Vec::new()
    } else {
        rows_of(
            db,
            "SELECT id, file_name, content_type, content FROM live_chat_uploads
            WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND visitor_id = $4 AND id = ANY ($5::uuid[]) AND created_at > $6",
            &[
                p(place.sub_account_id.as_str()),
                p(place.account_id.as_str()),
                p(id_of(widget)),
                p(chat.id.as_str()),
                crate::util::arr(ids),
                p(iso_ms(now - UPLOAD_WAITS_MS)),
            ],
        )
        .await?
    };
    let by_id: HashMap<String, Row> = found.into_iter().map(|f| (id_of(&f), f)).collect();
    let problems: Vec<FieldProblem> = ids
        .iter()
        .enumerate()
        .filter(|(_, id)| !by_id.contains_key(*id))
        .map(|(i, _)| FieldProblem::new(format!("uploads.{i}"), "This file was not added in this chat, or it waited over an hour; add it again."))
        .collect();
    if !problems.is_empty() {
        return Err(invalid_all(problems));
    }
    Ok(Waiting {
        files: ids
            .iter()
            .filter_map(|id| by_id.get(id))
            .map(|f| InboundFile {
                file_name: s(f, "file_name"),
                content_type: s(f, "content_type"),
                content_base64: STANDARD.encode(bytes_of(get(f, "content")).unwrap_or_default()),
            })
            .collect(),
        ids: ids.to_vec(),
    })
}

static LINKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)https?://|www\.").expect("links pattern"));

#[allow(clippy::too_many_arguments)]
async fn reply_channel_of(db: &Db, place: &Place, visitor: Option<&Row>, way: &str) -> Result<Value, Error> {
    let typed = |column: &str| visitor.and_then(|v| text(v, column)).is_some_and(|t| !t.is_empty());
    let texts = typed("phone") && can_text(db, place).await?;
    Ok(match way {
        "text" if texts => json!("sms"),
        "text" | "email" if typed("email") => json!("email"),
        "email" if texts => json!("sms"),
        _ => Value::Null,
    })
}

async fn write_chat(deps: &Deps, ctx: &Ctx, db: &Db, place: &Place, widget: &Row, chat: &Chat, body: &str, files: Vec<InboundFile>, by_visitor: bool, taken: Option<&[String]>, way: Option<&str>, page_url: Option<&str>, came: Option<&Value>) -> Result<Value, Error> {
    let now = deps.now();
    burst_of(chat.row.as_ref(), now)?;
    let settings = settings_of(widget);
    if by_visitor && truthy(settings.get("spam")) && chat.row.as_ref().is_none_or(|r| get(r, "first_message_at").is_null()) && LINKS.find_iter(body).count() >= SPAM_LINKS {
        tag_new_chat(ctx, db, place, widget, &chat.handle, &chat.id).await?;
    }
    let closed = closed_at(&settings, now);
    let name = chat.row.as_ref().and_then(|r| text(r, "name"));
    let mut input = json!({ "channelAccountId": id_of(widget), "from": chat.handle, "body": body, "externalId": format!("chat_{}", new_id()), "at": iso_ms(now) });
    if !files.is_empty() {
        input["attachments"] = json!(files.iter().map(|f| json!({ "fileName": f.file_name, "contentType": f.content_type, "contentBase64": f.content_base64 })).collect::<Vec<_>>());
    }
    if let Some(name) = name.filter(|n| !n.is_empty()) {
        input["name"] = json!(name);
    }
    let reply_channel = match way {
        Some(way) => Some(reply_channel_of(db, place, chat.row.as_ref(), way).await?),
        None => None,
    };
    let shared = match page_url {
        Some(page_url) => new_page(db, place, widget, &chat.handle, page_url).await?,
        None => None,
    };
    let extra = InboundExtra { by_visitor: true, status_detail: closed.then(|| AFTER_HOURS.to_owned()), reply_channel, shared, attribution: Some(from_chat(came)), ..InboundExtra::default() };
    let message = add_inbound(deps, ctx, &input, extra).await?;
    let row = chat.lock(db, place, widget).await?;
    take_burst(db, place, &row, now).await?;
    if let Some(ids) = taken.filter(|ids| !ids.is_empty()) {
        db.execute(
            "DELETE FROM live_chat_uploads WHERE sub_account_id = $1 AND account_id = $2 AND visitor_id = $3 AND id = ANY ($4::uuid[])",
            &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(chat.id.as_str()), crate::util::arr(ids)],
        )
        .await?;
    }
    db.execute(
        "UPDATE live_chat_visitors SET first_message_at = coalesce(first_message_at, $4) WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(&row)), p(iso_ms(now))],
    )
    .await?;
    if closed && answering(ctx, db, place, widget, Some((&s(&message, "conversation_id"), &s(&message, "contact_id"), &chat.handle))).await?["answering"] != true {
        say_away(ctx, db, place, widget, &row, &message, &settings, now).await?;
    }
    Ok(json!({ "messageId": id_of(&message), "at": crate::util::iso_at(&message, "at") }))
}

async fn answering(ctx: &Ctx, db: &Db, place: &Place, widget: &Row, chat: Option<(&str, &str, &str)>) -> Result<Value, Error> {
    let mut ask = json!({ "channelAccountIds": [id_of(widget)], "widget": rules_of(widget) });
    if let Some((conversation_id, contact_id, handle)) = chat {
        ask["conversationId"] = json!(conversation_id);
        ask["contactId"] = json!(contact_id);
        ask["chat"] = json!(handle);
    }
    crate::hears::answering(ctx, db, place, ask).await
}

async fn tag_new_chat(ctx: &Ctx, db: &Db, place: &Place, widget: &Row, handle: &str, visitor_id: &str) -> Result<(), Error> {
    let held = one_of(
        db,
        "SELECT contact_id FROM channel_handles WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND handle = $4",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(widget)), p(handle)],
    )
    .await?;
    if held.is_some() {
        raise_flagged(ctx, widget, visitor_id, None);
        return Ok(());
    }
    let data = call_tool(ctx, "contacts.upsert", json!({ "handle": { "channel": "live-chat", "value": handle }, "tags": [SPAM_TAG], "source": "live chat", "attribution": from_chat(None) }), None).await?.into_result()?;
    let made = (data.get("result").and_then(Value::as_str) == Some("created")).then(|| data.get("contact").and_then(|c| c.get("id")).map(str_of).unwrap_or_default());
    raise_flagged(ctx, widget, visitor_id, made);
    Ok(())
}

fn raise_flagged(ctx: &Ctx, widget: &Row, visitor_id: &str, made_contact_id: Option<String>) {
    ctx.activity.event(BusinessEventInput {
        record_kind: made_contact_id.as_ref().map(|_| "contact".to_owned()),
        record_id: made_contact_id.clone(),
        ..BusinessEventInput::new(CHAT_FLAGGED, crate::tools::channels::json_map(json!({ "channelAccountId": id_of(widget), "visitorId": visitor_id, "contactId": made_contact_id })))
    });
}

fn face() -> z::Schema {
    z::object([
        ("color", z::string().nullable()),
        ("greeting", z::string().nullable()),
        ("preChat", z::array(pre_chat_field())),
        ("aiNotice", z::string().nullable()),
        ("aiAnswering", z::boolean()),
        ("away", z::boolean()),
        ("attachments", z::boolean()),
        ("voiceNotes", z::boolean()),
        ("rating", z::boolean()),
        ("visitorName", z::string().nullable()),
        ("consent", z::object([("wording", z::string()), ("channel", z::enumeration(&["sms", "email"])), ("required", z::boolean()), ("ticked", z::boolean())]).nullable()),
    ])
}

fn chat_out() -> z::Schema {
    z::object([
        (
            "messages",
            z::array(z::object([
                ("body", z::string()),
                ("from", z::enumeration(&["visitor", "staff", "ai", "system"])),
                ("name", z::string().nullable().describe("The first name of the team member who wrote a message from the team; null for anything else.")),
                ("at", instant()),
                ("buttons", z::array(z::object([("text", z::string()), ("value", z::string())]))),
                ("files", z::array(z::object([("id", z::uuid()), ("name", z::string()), ("contentType", z::string()), ("sizeBytes", z::number().int())]))),
            ])),
        ),
        ("typing", z::boolean()),
        ("aiNotice", z::boolean()),
        ("rated", z::enumeration(&["up", "down"]).nullable()),
        ("ended", z::boolean()),
        ("replyBy", z::enumeration(&["sms", "email"]).nullable().describe("Where the visitor asked to be answered: by text or by email; null for here in the chat.")),
        ("aiAnswering", z::boolean().optional().describe("Whether an AI answers this chat now; given while the visitor waits for an answer.")),
        ("away", z::boolean().optional().describe("Whether the team is outside its office hours now; given while the visitor waits for an answer.")),
    ])
}

fn no_chat() -> Value {
    json!({ "messages": [], "typing": false, "aiNotice": false, "rated": null, "ended": false, "replyBy": null })
}

async fn chat_of(ctx: &Ctx, db: &Db, place: &Place, widget: &Row, handle: &str) -> Result<Value, Error> {
    let shown = rows_of(
        db,
        "SELECT coalesce(m.send_body, m.body) AS body, m.direction, m.written_by_ai, m.author_kind, m.at, m.conversation_id, m.contact_id, m.buttons, m.attachment_ids,
              nullif(btrim(u.first_name), '') AS author_name
         FROM messages m
         LEFT JOIN users u ON m.author_kind = 'user' AND u.account_id = m.account_id AND u.id::text = m.author_id
      WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.channel_account_id = $3 AND m.kind = 'message' AND m.deleted_at IS NULL
        AND m.channel = 'live-chat' AND CASE WHEN m.direction = 'inbound' THEN m.from_address ELSE m.to_addresses[1] END = $4
        AND ((m.direction = 'inbound' AND m.from_address = $4)
          OR (m.direction = 'outbound' AND $4 = ANY (m.to_addresses) AND m.status IN ('queued', 'sent', 'delivered', 'read')))
      ORDER BY m.at, m.id",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(widget)), p(handle)],
    )
    .await?;
    let mut conversations: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    for m in &shown {
        let c = s(m, "conversation_id");
        if seen.insert(c.clone()) {
            conversations.push(c);
        }
    }
    let typing = if conversations.is_empty() {
        None
    } else {
        one_of(
            db,
            "SELECT count(*) AS n FROM conversation_typing WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id = ANY ($3::uuid[]) AND until > now()",
            &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), crate::util::arr(&conversations)],
        )
        .await?
    };
    let ids: Vec<String> = shown.iter().flat_map(|m| crate::util::strings(get(m, "attachment_ids"))).collect();
    let mut files: HashMap<String, Value> = HashMap::new();
    if !ids.is_empty() {
        for f in rows_of(
            db,
            "SELECT id, file_name, content_type, size_bytes FROM message_attachments WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND NOT blocked AND content IS NOT NULL AND deleted_at IS NULL",
            &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), crate::util::arr(&ids)],
        )
        .await?
        {
            files.insert(id_of(&f), json!({ "id": id_of(&f), "name": s(&f, "file_name"), "contentType": s(&f, "content_type"), "sizeBytes": z::number_value(num(&f, "size_bytes")) }));
        }
    }
    let messages: Vec<Value> = shown
        .iter()
        .map(|m| {
            let inbound = s(m, "direction") == "inbound";
            let from = if inbound {
                "visitor"
            } else if text(m, "author_kind").as_deref() == Some("live-chat") {
                "system"
            } else if get(m, "written_by_ai") == &Value::Bool(true) {
                "ai"
            } else {
                "staff"
            };
            json!({
                "body": s(m, "body"),
                "from": from,
                "name": if from == "staff" { text(m, "author_name") } else { None },
                "at": crate::util::iso_at(m, "at"),
                "buttons": if inbound { json!([]) } else { match get(m, "buttons") { Value::Null => json!([]), b => b.clone() } },
                "files": crate::util::strings(get(m, "attachment_ids")).iter().filter_map(|id| files.get(id).cloned()).collect::<Vec<_>>(),
            })
        })
        .collect();
    let rating = one_of(
        db,
        "SELECT rating FROM live_chat_visitors WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND handle = $4 ORDER BY created_at LIMIT 1",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(widget)), p(handle)],
    )
    .await?;
    let status = match shown.last() {
        None => None,
        Some(newest) => {
            one_of(
                db,
                "SELECT status, reply_channel FROM conversations WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(s(newest, "conversation_id"))],
            )
            .await?
        }
    };
    let from = |m: &Value| m.get("from").and_then(Value::as_str).unwrap_or_default().to_owned();
    let ai = messages.iter().any(|m| from(m) == "ai");
    let waits = messages.iter().rposition(|m| from(m) != "system").filter(|i| from(&messages[*i]) == "visitor").and_then(|i| shown.get(i));
    let mut out = json!({
        "messages": messages,
        "typing": typing.as_ref().map_or(0.0, |t| num(t, "n")) > 0.0,
        "aiNotice": ai,
        "rated": rating.as_ref().map_or(Value::Null, |r| get(r, "rating").clone()),
        "ended": status.as_ref().is_some_and(|st| s(st, "status") == "closed"),
        "replyBy": status.as_ref().map_or(Value::Null, |st| get(st, "reply_channel").clone()),
    });
    if let Some(m) = waits {
        out["aiAnswering"] = json!(answering(ctx, db, place, widget, Some((&s(m, "conversation_id"), &s(m, "contact_id"), handle))).await?["answering"] == true);
        out["away"] = json!(closed_at(&settings_of(widget), deps_of(ctx)?.now()));
    }
    Ok(out)
}

async fn any_widget_of(db: &Db, place: &Place, widget_key: &str) -> Result<Option<Row>, Error> {
    one_of(
        db,
        "SELECT * FROM channel_accounts WHERE sub_account_id = $1 AND account_id = $2 AND channel = 'live-chat' AND address = $3 AND deleted_at IS NULL ORDER BY created_at DESC LIMIT 1",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(widget_key)],
    )
    .await
}

fn key_of(input: &Value) -> String {
    input.get("widgetKey").map(str_of).unwrap_or_default()
}

fn token_of(input: &Value) -> String {
    input.get("visitorToken").map(str_of).unwrap_or_default()
}

async fn open(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let widget = widget_of(db, &place, &key_of(&input)).await?;
    let page_url = input.get("pageUrl").and_then(Value::as_str);
    let host = page_url.and_then(host_of);
    if !allows_host(&settings_of(&widget), host.as_deref()) {
        return Err(not_here(host.as_deref()).into());
    }
    let given = input.get("visitorToken").and_then(Value::as_str);
    let known = match given {
        None => None,
        Some(token) => visitor_of(db, &place, &widget, token, false).await?,
    };
    db.execute(
        "INSERT INTO live_chat_opens (sub_account_id, account_id, id, channel_account_id, at, host) VALUES ($1, $2, $3, $4, $5, $6)",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(new_id()), p(id_of(&widget)), p(iso_ms(deps.now())), p(host.clone())],
    )
    .await?;
    ctx.activity.event(BusinessEventInput::new("live-chat.widget.opened", crate::tools::channels::json_map(json!({ "channelAccountId": id_of(&widget), "host": host }))));
    let settings = settings_of(&widget);
    let now = deps.now();
    let field = |k: &str| settings.get(k).cloned().unwrap_or(Value::Null);
    let consent = match settings.get("consent") {
        Some(box_) if !box_.is_null() => json!({ "wording": box_.get("wording"), "channel": box_.get("channel"), "required": box_.get("required"), "ticked": box_.get("ticked") }),
        _ => Value::Null,
    };
    let ai = answering(&ctx, db, &place, &widget, None).await?;
    let face = json!({
        "color": field("color"),
        "greeting": field("greeting"),
        "preChat": field("preChat"),
        "aiNotice": if ai["agent"].is_null() { Value::Null } else { field("aiNotice") },
        "aiAnswering": ai["answering"] == true,
        "away": closed_at(&settings, now),
        "attachments": field("attachments"),
        "voiceNotes": field("voiceNotes"),
        "rating": field("rating"),
        "visitorName": known.as_ref().map_or(Value::Null, |k| text(k, "name").map_or(Value::Null, Value::String)),
        "consent": consent,
    });
    if let (Some(_), Some(token)) = (&known, given) {
        return Ok(json!({ "visitorToken": token, "resumed": true, "widget": face }));
    }
    let origin = page_origin(page_url).or(host);
    Ok(json!({ "visitorToken": new_token(origin.as_deref()), "resumed": false, "widget": face }))
}

fn files_in(input: &Value, key: &str) -> Vec<Value> {
    input.get(key).and_then(Value::as_array).cloned().unwrap_or_default()
}

async fn write(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let widget = widget_of(db, &place, &key_of(&input)).await?;
    let uploads: Vec<String> = files_in(&input, "uploads").iter().map(str_of).collect();
    let attachments = files_in(&input, "attachments");
    if uploads.len() + attachments.len() > VISITOR_FILES_AT_ONCE {
        return Err(invalid("uploads", format!("Send at most {VISITOR_FILES_AT_ONCE} files in one message.")).into());
    }
    let files = visitor_files(&settings_of(&widget), &attachments)?;
    let body = input.get("body").map(str_of).unwrap_or_default();
    checked_body(&body, files.len() + uploads.len())?;
    let chat = visitor_chat(&ctx, db, &place, &widget, &token_of(&input)).await?;
    let waiting = waiting_uploads(db, &place, &widget, &chat, &uploads, deps.now()).await?;
    let mut all = files;
    all.extend(waiting.files);
    write_chat(&deps, &ctx, db, &place, &widget, &chat, &body, all, true, Some(&waiting.ids), input.get("way").and_then(Value::as_str), input.get("pageUrl").and_then(Value::as_str), input.get("cameFrom")).await
}

async fn upload(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let widget = widget_of(db, &place, &key_of(&input)).await?;
    let attachment = input.get("attachment").cloned().unwrap_or(Value::Null);
    let Some(file) = visitor_files(&settings_of(&widget), &[attachment])?.into_iter().next() else {
        return Err(invalid("attachment", "Add a file.").into());
    };
    let chat = visitor_chat(&ctx, db, &place, &widget, &token_of(&input)).await?;
    let visitor = chat.lock(db, &place, &widget).await?;
    let now = deps.now();
    let waiting = one_of(
        db,
        "SELECT count(*) AS n FROM live_chat_uploads WHERE sub_account_id = $1 AND account_id = $2 AND visitor_id = $3 AND created_at > $4",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(&visitor)), p(iso_ms(now - UPLOAD_WAITS_MS))],
    )
    .await?;
    if waiting.as_ref().map_or(0.0, |w| num(w, "n")) >= VISITOR_FILES_AT_ONCE as f64 {
        return Err(invalid("attachment", format!("Send the {VISITOR_FILES_AT_ONCE} files added first; a message takes at most {VISITOR_FILES_AT_ONCE}.")).into());
    }
    let id = new_id();
    let content = node_base64(&file.content_base64);
    db.execute(
        "INSERT INTO live_chat_uploads (sub_account_id, account_id, id, channel_account_id, visitor_id, file_name, content_type, content, created_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        &[
            p(place.sub_account_id.as_str()),
            p(place.account_id.as_str()),
            p(id.as_str()),
            p(id_of(&widget)),
            p(id_of(&visitor)),
            p(file.file_name.as_str()),
            p(file.content_type.as_str()),
            Param::bytea(&content),
            p(iso_ms(now)),
        ],
    )
    .await?;
    ctx.activity.event(BusinessEventInput::new(
        "live-chat.visitor.upload",
        crate::tools::channels::json_map(json!({ "channelAccountId": id_of(&widget), "visitorId": id_of(&visitor), "uploadId": id })),
    ));
    Ok(json!({ "uploadId": id, "fileName": file.file_name, "contentType": file.content_type, "sizeBytes": content.len() }))
}

static PHONE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\+?[0-9 ()-]{6,40}$").expect("phone pattern"));
static NOT_DIAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^0-9+]").expect("not dial pattern"));

fn check_typed(input: &Value) -> Result<(), Error> {
    if let Some(email) = input.get("email").and_then(Value::as_str) {
        if z::email().parse(&json!(email)).is_err() {
            return Err(invalid("email", format!("{email} is not an email address.")).into());
        }
    }
    if let Some(phone) = input.get("phone").and_then(Value::as_str) {
        if !PHONE.is_match(phone) {
            return Err(invalid("phone", format!("{phone} is not a phone number.")).into());
        }
    }
    Ok(())
}

fn typed_of(input: &Value) -> Typed {
    let field = |k: &str| input.get(k).and_then(Value::as_str).map(str::to_owned);
    Typed { name: field("name"), email: field("email"), phone: field("phone") }
}

#[allow(clippy::too_many_lines)]
async fn details(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    check_typed(&input)?;
    let widget = widget_of(db, &place, &key_of(&input)).await?;
    let settings = settings_of(&widget);
    let box_ = settings.get("consent").filter(|b| !b.is_null()).cloned();
    let ticked = input.get("consent") == Some(&Value::Bool(true));
    if box_.as_ref().is_some_and(|b| b.get("required") == Some(&Value::Bool(true))) && !ticked {
        return Err(invalid("consent", "Tick the box to start the chat.").into());
    }
    let visitor_token = token_of(&input);
    let chat = visitor_chat(&ctx, db, &place, &widget, &visitor_token).await?;
    let flagged = truthy(settings.get("spam")) && !madops_base::shared::js::trim(input.get("website").and_then(Value::as_str).unwrap_or("")).is_empty();
    let typed = typed_of(&input);
    let address_typed = typed.email.is_some() || typed.phone.is_some();
    let own_contact = if !address_typed && typed.name.is_some() {
        one_of(
            db,
            "SELECT contact_id FROM channel_handles WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND handle = $4",
            &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(&widget)), p(chat.handle.as_str())],
        )
        .await?
    } else {
        None
    };
    let earlier = |key: &str| chat.row.as_ref().and_then(|r| text(r, key));
    let as_typed = if address_typed {
        Some(typed_of(&input))
    } else if own_contact.is_some() {
        Some(Typed { name: typed.name.clone(), email: earlier("email"), phone: earlier("phone") })
    } else {
        None
    };
    let mut made = None;
    if let Some(as_typed) = as_typed {
        let (contact_id, created) = typed_contact(&ctx, &chat.handle, &as_typed, flagged, true, input.get("cameFrom")).await?;
        if flagged {
            raise_flagged(&ctx, &widget, &chat.id, created.then(|| contact_id.clone()));
        }
        link_chat(&ctx, db, &place, &widget, &chat.handle, &contact_id, !created).await?;
        made = Some(contact_id).filter(|_| created && !flagged);
    } else if flagged {
        tag_new_chat(&ctx, db, &place, &widget, &chat.handle, &chat.id).await?;
    }
    let visitor = chat.lock(db, &place, &widget).await?;
    db.execute(
        "UPDATE live_chat_visitors SET name = coalesce($4, name), email = coalesce($5, email), phone = coalesce($6, phone) WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(&visitor)), p(typed.name.clone()), p(typed.email.clone()), p(typed.phone.clone())],
    )
    .await?;
    if let Some(box_) = &box_ {
        let sms = box_.get("channel").and_then(Value::as_str) == Some("sms");
        if let (false, Some(phone), Some(made)) = (ticked, &typed.phone, &made) {
            text_box_left_empty(&ctx, db, &place, box_, phone, Some(made)).await?;
        }
        let typed_address = if !ticked { None } else if sms { typed.phone.clone() } else { typed.email.clone() };
        if let Some(typed_address) = typed_address {
            let saved_host = s(&visitor, "host");
            let host = if !saved_host.is_empty() { saved_host } else { host_in_token(&visitor_token).unwrap_or_default() };
            let page_url = input.get("pageUrl").and_then(Value::as_str);
            let named = match page_url {
                Some(url) if page_origin(Some(url)).is_some() => host_of(url),
                _ => None,
            };
            let listed = crate::util::strings(settings.get("allowedHosts").unwrap_or(&Value::Null));
            let page = match (&named, page_url) {
                (Some(named), Some(url)) if *named == host || listed.contains(named) => Some(url.to_owned()),
                _ => None,
            };
            let destination = if sms { json!({ "phone": NOT_DIAL.replace_all(&typed_address, "") }) } else { json!({ "email": to_lower(&typed_address) }) };
            let recorded = call_tool(
                &ctx,
                "consent.record",
                json!({
                    "kind": "consent",
                    "channel": box_.get("channel"),
                    "purpose": box_.get("purpose"),
                    "source": "web-form",
                    "wording": box_.get("wording"),
                    "destination": destination,
                    "evidence": { "pageUrl": page.unwrap_or_else(|| format!("https://{}/", if host.is_empty() { "chat" } else { &host })) },
                }),
                None,
            )
            .await?;
            if let CallResult::Err(error) = recorded {
                return Err(error.into());
            }
        }
    }
    ctx.activity.event(BusinessEventInput::new(
        "live-chat.visitor.details",
        crate::tools::channels::json_map(json!({ "channelAccountId": id_of(&widget), "visitorId": id_of(&visitor) })),
    ));
    Ok(json!({ "saved": true }))
}

async fn agent_details(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    check_typed(&input)?;
    let conversation_id = input.get("conversationId").map(str_of).unwrap_or_default();
    let not_chat = || -> Error { invalid("conversationId", "Not a live chat with a visitor.").into() };
    let typed = typed_of(&input);
    let from = one_of(
        db,
        "SELECT m.channel_account_id, m.from_address FROM messages m JOIN channel_accounts w ON w.sub_account_id = m.sub_account_id AND w.account_id = m.account_id AND w.id = m.channel_account_id AND w.channel = 'live-chat'
          WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.conversation_id = $3 AND m.direction = 'inbound' ORDER BY m.created_at DESC LIMIT 1",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(conversation_id.as_str())],
    )
    .await?;
    let Some(from) = from else {
        let contact_id = one_of(
            db,
            "SELECT contact_id FROM conversations WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(conversation_id.as_str())],
        )
        .await?
        .and_then(|row| text(&row, "contact_id"))
        .filter(|id| Some(id.as_str()) == ctx.tenant.talking_to.as_deref())
        .ok_or_else(not_chat)?;
        if let Some(email) = &typed.email {
            call_tool(&ctx, "contacts.upsert", json!({ "contactId": contact_id, "email": to_lower(email) }), None).await?.into_result()?;
        }
        return Ok(json!({ "contactId": contact_id }));
    };
    let widget = one_of(
        db,
        "SELECT * FROM channel_accounts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(s(&from, "channel_account_id"))],
    )
    .await?;
    let chat = one_of(
        db,
        "SELECT * FROM live_chat_visitors WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND handle = $4",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(s(&from, "channel_account_id")), p(s(&from, "from_address"))],
    )
    .await?;
    let (Some(widget), Some(chat)) = (widget, chat) else { return Err(not_chat()) };
    let handle = s(&chat, "handle");
    let token_hash = s(&chat, "token_hash");
    chat_turn(db, &id_of(&widget), if handle.starts_with("member-") { TurnOf::Member(&handle) } else { TurnOf::Token(&token_hash) }).await?;
    if typed.email.is_some() || typed.phone.is_some() {
        let held = if input["forCode"] == true && !handle.starts_with("member-") { code_holder(&ctx, db, &place, &typed).await? } else { None };
        let (contact_id, created) = match held {
            Some(id) => (id, false),
            None => typed_contact(&ctx, &handle, &typed, false, false, None).await?,
        };
        link_chat(&ctx, db, &place, &widget, &handle, &contact_id, !created).await?;
    }
    let visitor = one_of(
        db,
        "SELECT * FROM live_chat_visitors WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(&chat))],
    )
    .await?
    .ok_or_else(not_chat)?;
    db.execute(
        "UPDATE live_chat_visitors SET name = coalesce($4, name), email = coalesce($5, email), phone = coalesce($6, phone) WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(&visitor)), p(typed.name.clone()), p(typed.email.clone()), p(typed.phone.clone())],
    )
    .await?;
    let now = one_of(
        db,
        "SELECT contact_id FROM conversations WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(conversation_id.as_str())],
    )
    .await?
    .ok_or_else(not_chat)?;
    ctx.activity.event(BusinessEventInput::new(
        "live-chat.visitor.details",
        crate::tools::channels::json_map(json!({ "channelAccountId": id_of(&widget), "visitorId": id_of(&visitor) })),
    ));
    Ok(json!({ "contactId": get(&now, "contact_id") }))
}

async fn typed_details(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let talking_to = (ctx.tenant.principal.kind == PrincipalKind::LiveAiAgent).then(|| ctx.tenant.talking_to.clone().unwrap_or_default());
    let row = one_of(
        db,
        "SELECT v.name, v.email, v.phone FROM live_chat_visitors v
           JOIN channel_handles h ON h.sub_account_id = v.sub_account_id AND h.account_id = v.account_id AND h.channel_account_id = v.channel_account_id AND h.handle = v.handle
          WHERE v.sub_account_id = $1 AND v.account_id = $2 AND v.id = $3 AND ($4::text IS NULL OR h.contact_id::text = $4)",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(input.get("visitorId").map(str_of).unwrap_or_default()), p(talking_to)],
    )
    .await?;
    let typed = |column: &str| row.as_ref().and_then(|r| text(r, column)).filter(|t| !t.is_empty());
    let name = split_name(&typed("name").unwrap_or_default());
    Ok(json!({ "firstName": name.first_name, "lastName": name.last_name, "email": typed("email"), "phone": typed("phone") }))
}

async fn read(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some(widget) = any_widget_of(db, &place, &key_of(&input)).await? else { return Ok(no_chat()) };
    let Some(visitor) = visitor_of(db, &place, &widget, &token_of(&input), false).await? else { return Ok(no_chat()) };
    chat_of(&ctx, db, &place, &widget, &s(&visitor, "handle")).await
}

async fn file(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some(widget) = any_widget_of(db, &place, &key_of(&input)).await? else { return Err(not_found().into()) };
    let Some(visitor) = visitor_of(db, &place, &widget, &token_of(&input), false).await? else { return Err(not_found().into()) };
    let found = one_of(
        db,
        "SELECT a.file_name, a.content_type, a.content FROM message_attachments a
           JOIN messages m ON m.sub_account_id = a.sub_account_id AND m.account_id = a.account_id AND m.id = a.message_id
          WHERE a.sub_account_id = $1 AND a.account_id = $2 AND a.id = $3 AND NOT a.blocked AND a.content IS NOT NULL AND a.deleted_at IS NULL
            AND m.channel_account_id = $4 AND m.kind = 'message' AND m.deleted_at IS NULL
            AND ((m.direction = 'inbound' AND m.from_address = $5)
              OR (m.direction = 'outbound' AND $5 = ANY (m.to_addresses) AND m.status IN ('queued', 'sent', 'delivered', 'read')))",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(input.get("fileId").map(str_of).unwrap_or_default()), p(id_of(&widget)), p(s(&visitor, "handle"))],
    )
    .await?;
    let Some(found) = found else { return Err(not_found().into()) };
    let content = bytes_of(get(&found, "content")).unwrap_or_default();
    Ok(json!({ "fileName": s(&found, "file_name"), "contentType": visitor_file_type(&content).unwrap_or("application/octet-stream"), "contentBase64": STANDARD.encode(&content) }))
}

async fn rate(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let widget = widget_of(db, &place, &key_of(&input)).await?;
    if !truthy(settings_of(&widget).get("rating")) {
        return Err(invalid("rating", "This chat takes no ratings.").into());
    }
    let visitor = visitor_of(db, &place, &widget, &token_of(&input), true).await?.ok_or_else(unknown_chat)?;
    if get(&visitor, "first_reply_at").is_null() {
        return Err(invalid("rating", "A chat can be rated once someone has answered it.").into());
    }
    let rating = input.get("rating").map(str_of).unwrap_or_default();
    if s(&visitor, "rating") == rating {
        return Ok(kept(&ctx, json!({ "rated": rating })));
    }
    db.execute(
        "UPDATE live_chat_visitors SET rating = $4, rated_at = $5 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(&visitor)), p(rating.as_str()), p(iso_ms(deps.now()))],
    )
    .await?;
    ctx.activity.event(BusinessEventInput::new(
        "live-chat.visitor.rated",
        crate::tools::channels::json_map(json!({ "channelAccountId": id_of(&widget), "visitorId": id_of(&visitor), "rating": rating })),
    ));
    Ok(json!({ "rated": rating }))
}

async fn member_write(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = member_contact(&ctx, db, &place).await?;
    let widget = widget_of(db, &place, &key_of(&input)).await?;
    let body = input.get("body").map(str_of).unwrap_or_default();
    checked_body(&body, 0)?;
    let chat = member_chat(db, &place, &widget, &contact_id).await?;
    write_chat(&deps, &ctx, db, &place, &widget, &chat, &body, Vec::new(), false, None, None, None, None).await
}

async fn member_read(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = member_contact(&ctx, db, &place).await?;
    let Some(widget) = any_widget_of(db, &place, &key_of(&input)).await? else { return Ok(no_chat()) };
    chat_of(&ctx, db, &place, &widget, &member_handle(&contact_id)).await
}

async fn spam_apply(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let none = |contact_id: Option<&str>| kept(&ctx, json!({ "contactId": contact_id, "channels": [] }));
    let Some(contact_id) = input.get("recordId").and_then(Value::as_str).filter(|_| input.get("recordKind").and_then(Value::as_str) == Some("contact")) else {
        return Ok(none(None));
    };
    let got = call_tool(&ctx, "contacts.get", json!({ "id": contact_id }), None).await?;
    let data = match got {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(error) if error.code == ErrorCode::NotFound => return Ok(none(Some(contact_id))),
        CallResult::Err(error) => return Err(error.into()),
    };
    let handles: Vec<String> = data
        .get("handles")
        .and_then(Value::as_array)
        .map(|hs| hs.iter().filter(|h| h.get("channel").and_then(Value::as_str) == Some("live-chat")).map(|h| h.get("value").map(str_of).unwrap_or_default()).collect())
        .unwrap_or_default();
    if handles.is_empty() {
        return Ok(none(Some(contact_id)));
    }
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let widget = one_of(
        db,
        "SELECT w.* FROM live_chat_visitors v JOIN channel_accounts w ON w.sub_account_id = v.sub_account_id AND w.account_id = v.account_id AND w.id = v.channel_account_id
          WHERE v.sub_account_id = $1 AND v.account_id = $2 AND v.handle = ANY ($3::text[]) ORDER BY v.created_at LIMIT 1",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), crate::util::arr(&handles)],
    )
    .await?;
    let Some(widget) = widget else { return Ok(none(Some(contact_id))) };
    let settings = settings_of(&widget);
    let channels: Vec<&str> = if truthy(settings.get("spam")) { spam_dnd(settings.get("spamAction").and_then(Value::as_str).unwrap_or_default()).to_vec() } else { Vec::new() };
    if channels.is_empty() {
        return Ok(none(Some(contact_id)));
    }
    let set = call_tool(&ctx, "contacts.dnd.set", json!({ "id": contact_id, "channels": channels, "on": true }), None).await?;
    match set {
        CallResult::Ok { .. } => Ok(json!({ "contactId": contact_id, "channels": channels })),
        CallResult::Err(error) if error.code == ErrorCode::NotFound => Ok(none(Some(contact_id))),
        CallResult::Err(error) => Err(error.into()),
    }
}

fn entry(may_call: Vec<&'static str>, allowed: Option<fn(&Value) -> Option<String>>, page: bool) -> VisitorEntry {
    let allowed_hosts: Option<Arc<dyn Fn(Value, Ctx) -> BoxFuture<Result<Vec<String>, Error>> + Send + Sync>> = if page {
        Some(Arc::new(|input: Value, ctx: Ctx| {
            Box::pin(async move {
                let origin = page_origin(input.get("pageUrl").and_then(Value::as_str));
                chat_origin(&ctx, &key_of(&input), origin).await
            }) as BoxFuture<Result<Vec<String>, Error>>
        }))
    } else {
        allowed.map(|origin_of| {
            Arc::new(move |input: Value, ctx: Ctx| {
                Box::pin(async move {
                    let origin = origin_of(&input);
                    chat_origin(&ctx, &key_of(&input), origin).await
                }) as BoxFuture<Result<Vec<String>, Error>>
            }) as Arc<dyn Fn(Value, Ctx) -> BoxFuture<Result<Vec<String>, Error>> + Send + Sync>
        })
    };
    VisitorEntry {
        turnstile: false,
        token: Arc::new(|input: &Value| Some(PublicToken { kind: WIDGET_TOKEN.to_owned(), value: key_of(input) })),
        host: false,
        portal_host: false,
        form_on: None,
        may_call,
        own_object: false,
        proves: None,
        allowed_hosts,
    }
}

fn token_origin(input: &Value) -> Option<String> {
    origin_in_token(&token_of(input))
}

fn creates() -> Permission {
    Permission { module: MODULE, action: RoleAction::Create }
}

fn views() -> Permission {
    Permission { module: MODULE, action: RoleAction::View }
}

const WIDGET_KEY_EXAMPLE: &str = "wdg_000000000000000000000000";

#[allow(clippy::too_many_lines)]
pub fn tools() -> Vec<Tool> {
    let token_example = "v".repeat(32);
    vec![
        record_tool(Tool {
            name: "live-chat.visitor.open",
            title: "Open the chat widget",
            description: "For the chat widget on a page: opens a chat with the widget's key and the page it runs on (pageUrl). A visitorToken the widget kept on the device resumes that chat; without one, a new token is given, which the widget keeps. A widget that allows only some websites refuses any other page (and one it is not told), and a disconnected widget says the chat is not available. Each open is counted for the widget's figures, with the website and never who opened it. It answers what the widget shows: its colour, greeting, pre-chat form and its consent box, the AI notice while an agent may answer, whether one answers now, whether the team is away, whether the visitor may send files and voice notes and rate the chat, and to a resumed chat the name its visitor gave. Called from a page on another website, it and the other visitor tools answer that website only: the page's for open, the one the visitor token names for the rest, while the widget allows it.",
            input: z::object([("widgetKey", widget_key()), ("visitorToken", bearer_text(visitor_token()).optional()), ("pageUrl", z::string().max(2_000.0).optional())]),
            output: z::object([("visitorToken", visitor_token()), ("resumed", z::boolean()), ("widget", face())]),
            not_shown_once: vec!["visitorToken"],
            tables: vec!["live_chat_opens"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("An open stays counted."),
            permission: views(),
            principals: vec![PrincipalKind::Visitor],
            visitor: Some(entry(vec![ANSWERING], None, true)),
            examples: vec![json!({ "widgetKey": WIDGET_KEY_EXAMPLE, "pageUrl": "https://www.example.com/" })],
            handler: handler(open),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "live-chat.visitor.write",
            title: "Write in the chat widget",
            description: "For the chat widget on a page: the visitor's message, which reaches the inbox as their chat on the widget's Channel account. At most 5,000 characters; with files it may have no words, on a widget that takes files: at most 5 pictures or PDFs, 10 MB each, told by their bytes, scanned, and filed on the chat's Contact, each added first with live-chat.visitor.upload and named here by its id (uploads), or small ones given here whole (attachments). A burst of messages from one visitor is slowed with a time to try again, and so is a flood of new chats on one widget or from one address. The page they write from (pageUrl) is kept with the message once for each page, as its address and campaign (utm_*) alone.",
            input: z::object([
                ("widgetKey", widget_key()),
                ("visitorToken", bearer_text(visitor_token())),
                ("body", z::string()),
                ("attachments", z::array(visitor_file()).max(VISITOR_FILES_AT_ONCE as f64).optional()),
                ("uploads", z::array(z::uuid()).max(VISITOR_FILES_AT_ONCE as f64).optional()),
                ("cameFrom", came_from_field()),
                ("way", z::enumeration(&["chat", "text", "email"]).optional().describe("How the visitor asked to be answered, by an address live-chat.visitor.details took; left out, as they asked before.")),
                ("pageUrl", z::string().max(2_000.0).optional()),
            ]),
            output: z::object([("messageId", z::uuid()), ("at", instant())]),
            tables: vec!["live_chat_visitors", "live_chat_uploads", "messages", "conversations", "channel_handles", "tickets", "message_attachments", "record_files"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("What a visitor wrote stays written."),
            permission: creates(),
            principals: vec![PrincipalKind::Visitor],
            visitor: Some(entry(vec!["contacts.upsert", ANSWERING, "consent.replies.read", "consent.withdraw", "consent.record"], Some(token_origin), false)),
            examples: vec![json!({ "widgetKey": WIDGET_KEY_EXAMPLE, "visitorToken": token_example, "body": "Do you open on Sunday?" })],
            handler: handler(write),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "live-chat.visitor.upload",
            title: "Add a file in the chat widget",
            description: "For the chat widget on a page: one file the visitor adds to the message they are writing, on a widget that takes files: a picture or a PDF told by its bytes (the type it claims counts for nothing), at most 10 MB. It waits, for an hour at most, until live-chat.visitor.write sends it by the id answered here (uploads); at most 5 wait at once.",
            input: z::object([("widgetKey", widget_key()), ("visitorToken", bearer_text(visitor_token())), ("attachment", visitor_file())]),
            output: z::object([("uploadId", z::uuid()), ("fileName", z::string()), ("contentType", z::string()), ("sizeBytes", z::number().int())]),
            tables: vec!["live_chat_visitors", "live_chat_uploads"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A file the visitor added waits until they send it, or an hour."),
            permission: creates(),
            principals: vec![PrincipalKind::Visitor],
            visitor: Some(entry(Vec::new(), Some(token_origin), false)),
            examples: vec![json!({
                "widgetKey": WIDGET_KEY_EXAMPLE,
                "visitorToken": token_example,
                "attachment": { "fileName": "photo.png", "contentBase64": "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=" },
            })],
            handler: handler(upload),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "live-chat.visitor.details",
            title: "Give details in the chat widget",
            description: "For the chat widget on a page: the name, email or phone the visitor typed into the chat form, kept with their chat. A typed address routes replies but proves nothing. With the widget's consent box ticked (consent: true, and the page it was ticked on, pageUrl), their consent is recorded for the phone or email typed, with the box's exact words, as a web form; a box the widget requires must be ticked. With spam protection on, a filled hidden field (website, which people never see) flags the chat: the Contact it makes is tagged for review.",
            input: z::object([
                ("widgetKey", widget_key()),
                ("visitorToken", bearer_text(visitor_token())),
                ("name", z::string().trim().min(1.0).max(200.0).optional()),
                ("email", z::string().trim().max(320.0).optional()),
                ("phone", z::string().trim().max(40.0).optional()),
                ("consent", z::boolean().optional()),
                ("cameFrom", came_from_field()),
                ("pageUrl", z::string().max(2_000.0).optional()),
                ("website", z::string().max(500.0).optional()),
            ]),
            output: z::object([("saved", z::literal(json!(true)))]),
            tables: vec!["live_chat_visitors", "channel_handles", "conversations"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("What a visitor typed stays as they typed it."),
            permission: creates(),
            principals: vec![PrincipalKind::Visitor],
            visitor: Some(entry(vec!["contacts.upsert", "consent.record", "consent.withdraw"], Some(token_origin), false)),
            examples: vec![json!({ "widgetKey": WIDGET_KEY_EXAMPLE, "visitorToken": token_example, "email": "ada@example.com" })],
            handler: handler(details),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "live-chat.details.save",
            title: "Save a chat visitor's details",
            description: "For an AI agent on live chat: the name, email or phone the visitor gave in the conversation, kept with their chat as the chat form keeps them. A typed address links the chat to the Contact who holds it, or to a new Contact with the name given, unverified: it proves nothing. On any other Channel only an email is kept, for a Contact with none and unverified. Answers the chat's Contact after.",
            input: z::object([
                ("conversationId", z::uuid()),
                ("name", z::string().trim().min(1.0).max(200.0).optional()),
                ("email", z::string().trim().max(320.0).optional()),
                ("phone", z::string().trim().max(40.0).optional()),
                ("forCode", z::platform_field(z::boolean()).optional()),
            ]),
            output: z::object([("contactId", z::uuid())]),
            tables: vec!["live_chat_visitors", "channel_handles", "conversations"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("What a visitor gave stays as they gave it."),
            permission: creates(),
            principals: vec![PrincipalKind::LiveAiAgent],
            includes: vec!["contacts.upsert", "contacts.holders.find"],
            examples: vec![json!({ "conversationId": "00000000-0000-7000-8000-000000000000", "email": "ada@example.com" })],
            handler: handler(agent_details),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "live-chat.details.get",
            title: "Read what a chat visitor typed",
            description: "The name, email and phone a live chat visitor typed in their chat, as they typed them: they prove nothing, and what is on file for them is not part of the answer. A Live AI agent reads those of the chat it answers; the page of an appointment's details link shows them filled in to whoever booked in that chat. All null once the chat's Contact is erased.",
            input: z::object([("visitorId", z::uuid())]),
            output: z::object([("firstName", z::string().nullable()), ("lastName", z::string().nullable()), ("email", z::string().nullable()), ("phone", z::string().nullable())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: views(),
            principals: vec![PrincipalKind::LiveAiAgent, PrincipalKind::Visitor],
            examples: vec![json!({ "visitorId": "00000000-0000-7000-8000-000000000000" })],
            handler: handler(typed_details),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "live-chat.visitor.read",
            title: "Read the chat widget",
            description: "For the chat widget on a page: the visitor's own chat, oldest first, what they wrote and what was sent to them (a team member's message with their first name), never internal comments; whether someone on the team is typing; and whether an AI is answering.",
            input: z::object([("widgetKey", widget_key()), ("visitorToken", bearer_text(visitor_token()))]),
            output: chat_out(),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: views(),
            principals: vec![PrincipalKind::Visitor],
            visitor: Some(entry(vec![ANSWERING], Some(token_origin), false)),
            examples: vec![json!({ "widgetKey": WIDGET_KEY_EXAMPLE, "visitorToken": token_example })],
            handler: handler(read),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "live-chat.visitor.file",
            title: "Open a file in the chat widget",
            description: "For the chat widget on a page: a file of the visitor's own chat (one they sent, or one the team or an agent sent them), as its name, type and bytes (base64). The type is told by its bytes: a picture, a PDF or a voice note, else application/octet-stream. Nothing the scan blocked, and nothing of anyone else's chat.",
            input: z::object([("widgetKey", widget_key()), ("visitorToken", bearer_text(visitor_token())), ("fileId", z::uuid())]),
            output: z::object([("fileName", z::string()), ("contentType", z::string()), ("contentBase64", z::string())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: views(),
            principals: vec![PrincipalKind::Visitor],
            visitor: Some(entry(Vec::new(), Some(token_origin), false)),
            examples: vec![json!({ "widgetKey": WIDGET_KEY_EXAMPLE, "visitorToken": token_example, "fileId": "00000000-0000-7000-8000-000000000000" })],
            handler: handler(file),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "live-chat.visitor.rate",
            title: "Rate the chat in the chat widget",
            description: "For the chat widget on a page: the visitor rates their chat thumbs up or down, once someone has answered it, on a widget that asks for ratings. Rating again replaces their rating. The widget's figures count them (live-chat.widgets.stats).",
            input: z::object([("widgetKey", widget_key()), ("visitorToken", bearer_text(visitor_token())), ("rating", z::enumeration(&["up", "down"]))]),
            output: z::object([("rated", z::enumeration(&["up", "down"]))]),
            tables: vec!["live_chat_visitors"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A rating stays as the visitor gave it; they may rate again."),
            permission: creates(),
            principals: vec![PrincipalKind::Visitor],
            visitor: Some(entry(Vec::new(), Some(token_origin), false)),
            examples: vec![json!({ "widgetKey": WIDGET_KEY_EXAMPLE, "visitorToken": token_example, "rating": "up" })],
            handler: handler(rate),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "live-chat.member.write",
            title: "Write in a chat as a Member",
            description: "For a Member signed in to the Client Portal: their message in a chat widget (its key), which reaches the inbox as their own Contact's chat on the widget's Channel account, proven, since their sign-in names them. At most 5,000 characters; a burst of messages is slowed with a time to try again. A disconnected widget says the chat is not available.",
            input: z::object([("widgetKey", widget_key()), ("body", z::string())]),
            output: z::object([("messageId", z::uuid()), ("at", instant())]),
            tables: vec!["live_chat_visitors", "messages", "conversations", "channel_handles", "tickets"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("What a Member wrote stays written."),
            permission: creates(),
            principals: vec![PrincipalKind::Member],
            includes: vec!["consent.replies.read", "consent.withdraw", "consent.record", ANSWERING],
            examples: vec![json!({ "widgetKey": WIDGET_KEY_EXAMPLE, "body": "When is my next session?" })],
            handler: handler(member_write),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "live-chat.member.read",
            title: "Read a chat as a Member",
            description: "For a Member signed in to the Client Portal: their own chat on a chat widget (its key), oldest first, what they wrote and what was sent to them, never internal comments or anyone else's chat; whether someone on the team is typing; and whether an AI is answering.",
            input: z::object([("widgetKey", widget_key())]),
            output: chat_out(),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: views(),
            principals: vec![PrincipalKind::Member],
            examples: vec![json!({ "widgetKey": WIDGET_KEY_EXAMPLE })],
            handler: handler(member_read),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "live-chat.spam.apply",
            title: "Turn on Do Not Disturb for a flagged chat's new Contact",
            description: "The platform's own job: once spam protection flags a chat that made a new Contact (live-chat.visitor.flagged), it turns on Do Not Disturb for that Contact on the Channels the widget's spam action names (texts, email or both), through contacts.dnd.set, as the Sub-account. Only a Contact the chat itself made: one who existed before is only tagged. A widget whose spam protection is off, or only tags, changes nothing.",
            input: event_job_input(),
            output: z::object([("contactId", z::uuid().nullable()), ("channels", z::array(z::enumeration(&["sms", "email"])))]),
            tables: vec!["contacts", "records"],
            action_class: ActionClass::Reversible,
            principals: vec![PrincipalKind::System],
            permission: Permission { module: MODULE, action: RoleAction::Edit },
            on_events: vec![CHAT_FLAGGED],
            when_paused: Some(WhenPaused::Hold),
            platform_calls: vec!["contacts.get", "contacts.dnd.set"],
            examples: vec![json!({ "eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": CHAT_FLAGGED, "recordKind": "contact", "recordId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1c" })],
            handler: handler(spam_apply),
            ..Tool::default()
        }),
    ]
}
