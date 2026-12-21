// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::kit;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, AttemptLimit, CopyRule, Permission, RoleAction, Tool, ToolScope, UndoRule, handler};
use madops_base::typed_secrets::proof_secret;
use madops_base::z::{self, Schema};
use serde_json::{Value, json};
use madops_base::attention::fix_page;
use madops_base::context::{BusinessEventInput, CallResult, NestedCallOptions, OutsideAgain, OutsideOptions};
use madops_base::db::Db;
use madops_base::error::{ErrorCode, ToolError};
use madops_base::ids::new_id;
use madops_base::js::js_keys;
use madops_base::json::stringify;
use madops_base::kit::count_visitor_sends;
use madops_base::record::{Place, changed, db_of, invalid, one, place_of, rows};
use madops_base::record::state::{Taken, hold_records, take_again};
use madops_base::seams::code_runtime::{FetchRequest, Reach, reach_out};
use madops_base::shared::phone::normalise_phone;
use sha2::{Digest, Sha256};
use crate::agents::definition::{http_address_problem, read_definition};
use crate::agents::store::ids_of;
use crate::shapes::js_trim;

pub const CODE_MINUTES: i64 = 15;
pub const CODE_LIMIT: &str = "live-ai-agents.code";
pub const TEXT_SENT_ALREADY: &str = "This text was already sent in this conversation; it goes again only after the person replies by text.";
pub const ONE_NUMBER_PER_CHAT: &str = "Texts from this chat go to one number only; this chat already texted another.";
pub const TEXT_HELD: &str = "The text is held, not sent: texts from this chat widget went to too many numbers that never texted back in the last hour, so the team checks them first. Tell them someone from the team will follow up.";
pub const TEXT_HELD_ALREADY: &str = "This text is held already, waiting for the team to check it. Tell them someone from the team will follow up.";
pub const TOO_MANY_HELD: &str = "This text was not sent: too many texts from this chat widget are already waiting for the team. Tell them someone from the team will follow up.";
pub const WIDGET_TEXT_CAP: i64 = 20;
pub const WIDGET_HELD_MAX: i64 = 20;
pub const CODE_KIND: &str = "ai-agent-code";
const NEVER_WENT: [&str; 3] = ["blocked", "cancelled", "failed"];
const TEXTS: [&str; 2] = ["sms", "mms"];

pub fn held_texts_key(widget_id: &str) -> String {
    format!("ai-widget-texts:{widget_id}")
}

pub fn handoff_attention_key(agent_id: &str) -> String {
    format!("ai-handoff:{agent_id}")
}

fn masked(to: &str) -> String {
    if let Some(at) = to.rfind('@') {
        let first: String = to.chars().take(1).collect();
        format!("{first}•••{}", &to[at..])
    } else {
        let digits: String = to.chars().filter(char::is_ascii_digit).collect();
        let tail: String = digits.chars().skip(digits.chars().count().saturating_sub(4)).collect();
        format!("•••• {tail}")
    }
}

fn forbidden_error(message: &str) -> Error {
    ToolError::new(ErrorCode::Forbidden, message).into()
}

fn agent_of_ctx(ctx: &Ctx) -> Result<(String, String), Error> {
    let principal = &ctx.tenant.principal;
    match (&principal.kind, &ctx.tenant.talking_to) {
        (PrincipalKind::LiveAiAgent, Some(talking_to)) => Ok((principal.id.clone(), talking_to.clone())),
        _ => Err(forbidden_error("Only a Live AI agent in a conversation does this.")),
    }
}

pub struct LiveDefinition {
    pub name: String,
    pub def: Value,
    pub version: Option<i64>,
}

pub async fn live_definition(db: &Db, place: &Place, agent_id: &str) -> Result<Option<LiveDefinition>, Error> {
    let row = one(
        db,
        "SELECT a.name, a.draft, a.live_version, v.definition FROM ai_agents a
       LEFT JOIN ai_agent_versions v ON v.sub_account_id = a.sub_account_id AND v.account_id = a.account_id AND v.agent_id = a.id AND v.version = a.live_version
      WHERE a.sub_account_id = $1 AND a.account_id = $2 AND a.id = $3 AND a.deleted_at IS NULL",
        madops_base::params![&place.sub_account_id, &place.account_id, agent_id],
    )
    .await?;
    Ok(row.map(|r| {
        let definition = r.value("definition");
        let stored = if definition.is_null() { r.value("draft") } else { definition };
        LiveDefinition { name: r.string("name"), def: read_definition(&stored, crate::gateway::DEFAULT_TEXT_MODEL), version: r.value("live_version").as_f64().map(|v| v as i64) }
    }))
}

async fn conversation_of(db: &Db, place: &Place, agent_id: &str, contact_id: &str, given: Option<&str>) -> Result<String, Error> {
    if let Some(given) = given {
        return Ok(given.to_owned());
    }
    let row = one(
        db,
        "SELECT conversation_id FROM ai_agent_threads WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND agent_id = $4 ORDER BY last_inbound_at DESC NULLS LAST LIMIT 1",
        madops_base::params![&place.sub_account_id, &place.account_id, contact_id, agent_id],
    )
    .await?;
    row.map(|r| r.string("conversation_id")).ok_or_else(|| invalid("conversationId", "Name the conversation.").into())
}

pub async fn agent_sms_line(ctx: &Ctx, agent_id: &str) -> Result<Option<String>, Error> {
    let place = place_of(&ctx.tenant)?;
    let mine = one(db_of(ctx)?, "SELECT channel_account_ids AS ids FROM ai_agents WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", madops_base::params![&place.sub_account_id, &place.account_id, agent_id]).await?;
    let ids = mine.map(|r| ids_of(&r.value("ids"))).unwrap_or_default();
    if ids.is_empty() {
        return Ok(None);
    }
    let CallResult::Ok { data, .. } = ctx.tools().call("channel-accounts.list", json!({ "channel": "sms" })).await? else { return Ok(None) };
    Ok(data["channelAccounts"].as_array().into_iter().flatten().find(|a| a["id"].as_str().is_some_and(|id| ids.iter().any(|m| m == id))).and_then(|a| a["id"].as_str()).map(str::to_owned))
}

fn text_marker(key: &str) -> String {
    format!("text.{key}")
}

fn unsent_reason(message: &Value) -> Option<String> {
    let status = message["status"].as_str().unwrap_or_default();
    NEVER_WENT.contains(&status).then(|| message["statusDetail"].as_str().unwrap_or("The text was not sent.").to_owned())
}

async fn entries_of(ctx: &Ctx, conversation_id: &str) -> Result<Vec<Value>, Error> {
    let mut entries = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut ask = json!({ "conversationId": conversation_id, "limit": 200 });
        if let Some(c) = &cursor {
            ask["cursor"] = json!(c);
        }
        let page = match ctx.tools().call("conversations.messages.list", ask).await? {
            CallResult::Ok { data, .. } => data,
            CallResult::Err(error) => return Err(error.into()),
        };
        entries.extend(page["messages"].as_array().cloned().unwrap_or_default());
        cursor = page["cursor"].as_str().map(str::to_owned);
        if cursor.is_none() {
            return Ok(entries);
        }
    }
}

fn text_in(m: &Value) -> bool {
    m["kind"] == "message" && m["direction"] == "inbound" && m["channel"].as_str().is_some_and(|c| TEXTS.contains(&c))
}

async fn web_chat_of(ctx: &Ctx, conversation_id: Option<&str>) -> Result<Option<(String, String)>, Error> {
    let Some(conversation_id) = conversation_id else { return Ok(None) };
    let entries = entries_of(ctx, conversation_id).await?;
    let last = entries.iter().filter(|m| m["kind"] == "message" && m["direction"] == "inbound").last();
    Ok(last.filter(|l| l["channel"] == "live-chat").and_then(|l| l["channelAccountId"].as_str()).map(|w| (conversation_id.to_owned(), w.to_owned())))
}

async fn texted_us(ctx: &Ctx, contact_id: &str) -> Result<bool, Error> {
    let listed = match ctx.tools().call("conversations.list", json!({ "filter": { "contactId": contact_id }, "limit": 100 })).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(error) => return Err(error.into()),
    };
    for c in listed["conversations"].as_array().into_iter().flatten() {
        if entries_of(ctx, c["id"].as_str().unwrap_or_default()).await?.iter().any(text_in) {
            return Ok(true);
        }
    }
    Ok(false)
}

async fn lock_widget(db: &Db, widget_id: &str) -> Result<(), Error> {
    db.query("SELECT pg_advisory_xact_lock(hashtextextended('live-ai-agents.widget-texts:' || $1, 0))", madops_base::params![widget_id]).await?;
    Ok(())
}

pub async fn mark_replied(ctx: &Ctx, db: &Db, place: &Place, contact_id: &str, message_id: &str) -> Result<(), Error> {
    let waiting = one(db, "SELECT 1 FROM ai_agent_texts WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND NOT replied LIMIT 1", madops_base::params![&place.sub_account_id, &place.account_id, contact_id]).await?;
    if waiting.is_none() {
        return Ok(());
    }
    let CallResult::Ok { data, .. } = ctx.tools().call("conversations.messages.get", json!({ "id": message_id })).await? else { return Ok(()) };
    if !text_in(&data) {
        return Ok(());
    }
    let replied = db
        .execute("UPDATE ai_agent_texts SET replied = true WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND NOT replied", madops_base::params![&place.sub_account_id, &place.account_id, contact_id])
        .await?;
    if replied > 0 {
        let mut data = serde_json::Map::new();
        data.insert("replied".into(), json!(replied));
        ctx.activity.event(BusinessEventInput::new("live-ai-agents.texts.replied", data));
    }
    Ok(())
}

pub async fn forget_texts(db: &Db, place: &Place, contact_id: &str) -> Result<u64, Error> {
    let forgotten = db.execute(
        "UPDATE ai_agent_texts SET phone = '', body = NULL, status = CASE WHEN status = 'held' THEN 'dropped' ELSE status END
      WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND (phone <> '' OR body IS NOT NULL)",
        madops_base::params![&place.sub_account_id, &place.account_id, contact_id],
    )
    .await?;
    Ok(forgotten)
}

async fn sent_already(ctx: &Ctx, entries: &[Value], sent_id: &str, agent_id: &str, key: &str) -> Result<bool, Error> {
    let place = place_of(&ctx.tenant)?;
    let released: Vec<String> = rows(
        db_of(ctx)?,
        "SELECT message_id FROM ai_agent_texts WHERE sub_account_id = $1 AND account_id = $2 AND agent_id = $3 AND action_key = $4 AND status = 'released' AND message_id IS NOT NULL",
        madops_base::params![&place.sub_account_id, &place.account_id, agent_id, key],
    )
    .await?
    .iter()
    .map(|r| r.string("message_id"))
    .collect();
    let sent = entries.iter().position(|m| m["id"].as_str() == Some(sent_id)).unwrap_or(entries.len());
    for m in entries[..sent].iter().rev() {
        if m["kind"] != "message" || !m["channel"].as_str().is_some_and(|c| TEXTS.contains(&c)) {
            continue;
        }
        if text_in(m) {
            return Ok(false);
        }
        let status = m["status"].as_str().unwrap_or_default();
        let id = m["id"].as_str().unwrap_or_default();
        if released.iter().any(|r| r == id) && m["direction"] == "outbound" && !NEVER_WENT.contains(&status) {
            return Ok(true);
        }
        if m["direction"] != "outbound" || m["author"]["kind"] != "live-ai-agent" || m["author"]["id"].as_str() != Some(agent_id) || NEVER_WENT.contains(&status) {
            continue;
        }
        match ctx.tools().call("conversations.messages.ai-info", json!({ "messageId": id })).await? {
            CallResult::Err(error) if error.code == ErrorCode::InvalidInput => continue,
            CallResult::Err(error) => return Err(error.into()),
            CallResult::Ok { data, .. } => {
                if data["tools"].as_array().into_iter().flatten().any(|t| t.as_str() == Some(text_marker(key).as_str())) {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

fn code_hash(code: &str) -> String {
    crate::gateway::hex(&Sha256::digest(js_trim(code).as_bytes()))
}

fn same_action(stored: &Value, asked: &Value) -> bool {
    if stored["tool"] != asked["tool"] {
        return false;
    }
    let empty = serde_json::Map::new();
    let (a, b) = (stored["input"].as_object().unwrap_or(&empty), asked["input"].as_object().unwrap_or(&empty));
    let mut keys: Vec<&String> = Vec::new();
    for k in js_keys(a).into_iter().chain(js_keys(b)) {
        if k != "code" && !keys.contains(&k) {
            keys.push(k);
        }
    }
    keys.iter().all(|k| stringify(a.get(*k).unwrap_or(&Value::Null)) == stringify(b.get(*k).unwrap_or(&Value::Null)))
}

fn handed_off(ctx: &Ctx, conversation_id: &str, agent_id: &str, contact_id: &str, outcome: &str, more: Value) {
    let mut data = madops_base::record::util::json_object(&json!({ "conversationId": conversation_id, "from": agent_id, "agentId": agent_id, "contactId": contact_id, "outcome": outcome }));
    for (k, v) in more.as_object().into_iter().flatten() {
        data.insert(k.clone(), v.clone());
    }
    ctx.activity.event(BusinessEventInput { record_kind: Some("contact".into()), record_id: Some(contact_id.to_owned()), ..BusinessEventInput::new("live-ai-agents.handed-off", data) });
}

async fn live_ai_agents_handoff(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let (agent_id, contact_id) = agent_of_ctx(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some(live) = live_definition(db, &place, &agent_id).await? else { return Err(forbidden_error("This agent is not live.")) };
    let conversation_id = conversation_of(db, &place, &agent_id, &contact_id, input.get("conversationId").and_then(Value::as_str)).await?;
    let to = input.get("to").cloned().unwrap_or_else(|| json!("person"));
    if to == "ticket" {
        let ticket = live.def["handoff"].get("ticket").filter(|t| !t.is_null()).cloned();
        let Some(ticket) = ticket else { return Err(forbidden_error("Its author hands nothing from this agent to a Ticket.")) };
        let mut ask = json!({ "conversationId": conversation_id });
        if !ticket["assigneeId"].is_null() {
            ask["assigneeId"] = ticket["assigneeId"].clone();
        }
        let opened = match ctx.tools().call("tickets.create", ask).await? {
            CallResult::Ok { data, .. } => data,
            CallResult::Err(error) => return Err(error.into()),
        };
        let ticket_id = opened["id"].clone();
        handed_off(&ctx, &conversation_id, &agent_id, &contact_id, "ticket", json!({ "to": null, "ticketId": ticket_id }));
        return Ok(json!({ "conversationId": conversation_id, "outcome": "ticket", "assigneeId": ticket["assigneeId"], "agentId": null, "ticketId": ticket_id }));
    }
    if to != "person" {
        let target = to["agentId"].as_str().unwrap_or_default().to_owned();
        if !ids_of(&live.def["handoff"]["agentIds"]).contains(&target) {
            return Err(forbidden_error("Its author does not let this agent hand off to that agent."));
        }
        let other = one(db, "SELECT id, live_version FROM ai_agents WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL", madops_base::params![&place.sub_account_id, &place.account_id, &target]).await?;
        let Some(other) = other else { return Err(ToolError::new(ErrorCode::NotFound, "Not found.").into()) };
        if other.value("live_version").is_null() {
            return Err(invalid("to", "That agent is not live, so it cannot answer.").into());
        }
        handed_off(&ctx, &conversation_id, &agent_id, &contact_id, "agent", json!({ "to": target }));
        return Ok(json!({ "conversationId": conversation_id, "outcome": "agent", "assigneeId": null, "agentId": target }));
    }
    let waiting = |ctx: &Ctx| {
        let attention = json!({
            "key": handoff_attention_key(&agent_id),
            "kind": "live-ai-agent",
            "title": format!("{} has nobody to hand conversations to", live.name),
            "detail": "Conversations it hands off wait unassigned",
            "about": { "kind": "live-ai-agent", "id": agent_id },
            "fix": { "label": "Pick who takes hand-offs", "tool": "live-ai-agents.update", "input": { "id": agent_id }, "url": fix_page(ctx.tenant.sub_account_id.as_deref(), &format!("ai-agents/agents/{agent_id}#handoff")) },
            "right": { "module": "ai", "action": "manage-settings" },
        });
        handed_off(ctx, &conversation_id, &agent_id, &contact_id, "waiting", json!({ "to": null, "attention": attention }));
        json!({ "conversationId": conversation_id, "outcome": "waiting", "assigneeId": null, "agentId": null })
    };
    let Some(user_id) = live.def["handoff"]["userId"].as_str().map(str::to_owned) else { return Ok(waiting(&ctx)) };
    match ctx.tools().call("conversations.assign", json!({ "id": conversation_id, "assigneeId": user_id })).await? {
        CallResult::Err(error) if error.code == ErrorCode::NotFound => Err(error.into()),
        CallResult::Err(_) => Ok(waiting(&ctx)),
        CallResult::Ok { .. } => {
            handed_off(&ctx, &conversation_id, &agent_id, &contact_id, "person", json!({ "to": null, "assigneeId": user_id }));
            Ok(json!({ "conversationId": conversation_id, "outcome": "person", "assigneeId": user_id, "agentId": null }))
        }
    }
}

async fn live_ai_agents_verify_send_code(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let (agent_id, contact_id) = agent_of_ctx(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let conversation_id = conversation_of(db, &place, &agent_id, &contact_id, input.get("conversationId").and_then(Value::as_str)).await?;
    let c = match ctx.tools().call("contacts.get", json!({ "id": contact_id })).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(error) => return Err(error.into()),
    };
    let email = c["email"].as_str().filter(|e| !e.is_empty()).map(str::to_owned);
    let channel = match input.get("channel").and_then(Value::as_str) {
        Some(channel) => channel.to_owned(),
        None => {
            let used = match ctx.tools().call("conversations.get", json!({ "id": conversation_id, "markRead": false })).await? {
                CallResult::Ok { data, .. } => data["channel"].as_str().map(str::to_owned),
                CallResult::Err(_) => None,
            };
            match used.as_deref() {
                Some("email") => "email".into(),
                Some("sms" | "mms") => "sms".into(),
                _ if email.is_some() => "email".into(),
                _ => "sms".into(),
            }
        }
    };
    let to = if channel == "email" { email } else { c["phone"].as_str().filter(|p| !p.is_empty()).map(str::to_owned) };
    let Some(to) = to else {
        return Err(invalid("channel", format!("There is no {} on file to send the code to.", if channel == "email" { "email" } else { "phone number" })).into());
    };
    let chat = web_chat_of(&ctx, Some(&conversation_id)).await?;
    let visitor = match &chat {
        None => format!("contact:{contact_id}"),
        Some((_, widget)) => format!("chat-widget:{widget}"),
    };
    if let Some(refused) = count_visitor_sends(&ctx, std::slice::from_ref(&to), Some(Some(visitor))).await? {
        return Err(refused.into());
    }
    let code = format!("{:06}", rand::random_range(0..1_000_000u32));
    let id = new_id();
    let expires_at = ctx.now() + CODE_MINUTES * 60_000;
    db.query(
        "INSERT INTO ai_agent_codes (sub_account_id, account_id, id, agent_id, conversation_id, contact_id, action, code_hash, sent_to, expires_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7::jsonb, $8, $9, to_timestamp($10 / 1000.0))",
        madops_base::params![&place.sub_account_id, &place.account_id, &id, &agent_id, &conversation_id, &contact_id, stringify(&input["action"]), code_hash(&code), &to, expires_at.to_string()],
    )
    .await?;
    let body = format!("Your verification code is {code}. It works for {CODE_MINUTES} minutes, for this one request only. If you did not ask for it, ignore this message.");
    let mut send = madops_base::record::util::json_object(&json!({ "contactId": contact_id, "channel": channel, "body": body }));
    if channel == "email" {
        send.insert("subject".into(), json!(format!("Your code {code}")));
        send.insert("system".into(), json!({}));
    }
    send.insert("purpose".into(), json!("informational:verification"));
    if let CallResult::Err(error) = ctx.tools().call("conversations.send", Value::Object(send)).await? {
        return Err(ToolError::new(error.code, "The code could not be sent.").into());
    }
    Ok(json!({ "verificationId": id, "sentTo": masked(&to), "expiresAt": madops_base::json::iso_ms(expires_at) }))
}

struct CodeRow {
    id: String,
    action: Value,
}

async fn matching(ctx: &Ctx, contact_id: &str, code: &str) -> Result<Result<CodeRow, String>, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    ctx.services.count_attempt(CODE_LIMIT, contact_id).await?;
    let found = rows(
        db,
        "SELECT id, action, expires_at, verified_at, used_at, code_hash FROM ai_agent_codes WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 ORDER BY created_at DESC, id DESC LIMIT 1",
        madops_base::params![&place.sub_account_id, &place.account_id, contact_id],
    )
    .await?;
    let Some(row) = found.first().filter(|r| r.string("code_hash") == code_hash(code)) else { return Ok(Err("That code is wrong.".into())) };
    ctx.services.passed_attempt(CODE_LIMIT, contact_id).await?;
    if !row.value("used_at").is_null() {
        return Ok(Err("That code was used already; ask for a new one.".into()));
    }
    if row.ms("expires_at").is_some_and(|at| at <= ctx.now()) {
        return Ok(Err(format!("That code expired: codes work for {CODE_MINUTES} minutes. Ask for a new one.")));
    }
    Ok(Ok(CodeRow { id: row.string("id"), action: row.value("action") }))
}

async fn live_ai_agents_verify_check_code(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let (_, contact_id) = agent_of_ctx(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = match matching(&ctx, &contact_id, input["code"].as_str().unwrap_or_default()).await? {
        Ok(row) => row,
        Err(refused) => return Err(invalid("code", refused).into()),
    };
    db.query(
        "UPDATE ai_agent_codes SET verified_at = coalesce(verified_at, to_timestamp($4 / 1000.0)) WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        madops_base::params![&place.sub_account_id, &place.account_id, &row.id, ctx.now().to_string()],
    )
    .await?;
    changed(&ctx, CODE_KIND, &row.id, Some((&json!({ "verified": false }), 1)), (&json!({ "verified": true }), 2));
    Ok(json!({ "verificationId": row.id, "verified": true, "action": row.action }))
}

async fn live_ai_agents_verify_use(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let (_, contact_id) = agent_of_ctx(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = match matching(&ctx, &contact_id, input["code"].as_str().unwrap_or_default()).await? {
        Ok(row) => row,
        Err(refused) => return Err(forbidden_error(&refused)),
    };
    if !same_action(&row.action, &input["action"]) {
        return Err(forbidden_error("That code covers another change only."));
    }
    db.query(
        "UPDATE ai_agent_codes SET used_at = to_timestamp($4 / 1000.0), verified_at = coalesce(verified_at, to_timestamp($4 / 1000.0)) WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        madops_base::params![&place.sub_account_id, &place.account_id, &row.id, ctx.now().to_string()],
    )
    .await?;
    changed(&ctx, CODE_KIND, &row.id, Some((&json!({ "used": false }), 2)), (&json!({ "used": true, "verifiedBy": "one-time code" }), 3));
    Ok(json!({ "verificationId": row.id }))
}

fn form_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() && text.is_char_boundary(i + 1) && text.is_char_boundary(i + 3) && u8::from_str_radix(&text[i + 1..i + 3], 16).is_ok() => {
                out.push(u8::from_str_radix(&text[i + 1..i + 3], 16).unwrap_or_default());
                i += 2;
            }
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn form_encode(text: &str) -> String {
    let mut out = String::new();
    for b in text.as_bytes() {
        match b {
            b'*' | b'-' | b'.' | b'_' | b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z' => out.push(char::from(*b)),
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

fn with_search_params(href: &str, set: &[(String, String)]) -> String {
    let (rest, fragment) = match href.find('#') {
        Some(at) => (&href[..at], &href[at..]),
        None => (href, ""),
    };
    let (base, query) = match rest.find('?') {
        Some(at) => (&rest[..at], &rest[at + 1..]),
        None => (rest, ""),
    };
    let mut pairs: Vec<(String, String)> = query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| match p.find('=') {
            Some(at) => (form_decode(&p[..at]), form_decode(&p[at + 1..])),
            None => (form_decode(p), String::new()),
        })
        .collect();
    for (key, value) in set {
        let mut out: Vec<(String, String)> = Vec::new();
        let mut done = false;
        for (k, v) in pairs {
            if k == *key {
                if !done {
                    out.push((k, value.clone()));
                    done = true;
                }
            } else {
                out.push((k, v));
            }
        }
        if !done {
            out.push((key.clone(), value.clone()));
        }
        pairs = out;
    }
    let query: Vec<String> = pairs.iter().map(|(k, v)| format!("{}={}", form_encode(k), form_encode(v))).collect();
    format!("{base}?{}{fragment}", query.join("&"))
}

fn js_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(_) => madops_base::json::js_number(v.as_f64().unwrap_or(f64::NAN)),
        Value::Array(list) => list.iter().map(|x| if x.is_null() { String::new() } else { js_string(x) }).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".into(),
    }
}

async fn live_ai_agents_http_call(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let (agent_id, _) = agent_of_ctx(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let live = live_definition(db, &place, &agent_id).await?;
    let key = input["key"].as_str().unwrap_or_default();
    let action = live.as_ref().and_then(|l| l.def["httpActions"].as_array().and_then(|list| list.iter().find(|a| a["key"].as_str() == Some(key)).cloned()));
    let Some(action) = action else { return Err(forbidden_error("This agent has no such HTTP action.")) };
    let address = action["url"].as_str().unwrap_or_default().to_owned();
    if let Some(why) = http_address_problem(&address) {
        return Err(invalid("key", why).into());
    }
    let Some(network) = crate::state::ai_of(&ctx)?.network() else {
        return Err(ToolError::new(ErrorCode::Internal, "HTTP actions cannot reach the outside from this server.").into());
    };
    let mut params: Vec<(String, String)> = Vec::new();
    for p in action["params"].as_array().into_iter().flatten() {
        let name = p["name"].as_str().unwrap_or_default();
        if let Some(v) = input["params"].get(name) {
            if let Some(at) = params.iter().position(|(k, _)| k == name) {
                params[at].1 = js_string(v);
            } else {
                params.push((name.to_owned(), js_string(v)));
            }
        }
    }
    let method = action["method"].as_str().unwrap_or("GET").to_owned();
    let Some(parsed) = madops_base::front::start::whatwg_url(&address) else { return Err(Error::other(format!("{address} is not a web address"))) };
    let href = if method == "GET" && !params.is_empty() { with_search_params(&parsed.href, &params) } else { parsed.href.clone() };
    let host = parsed.hostname.clone();
    let body = (method == "POST").then(|| {
        let mut map = serde_json::Map::new();
        for (k, v) in &params {
            map.insert(k.clone(), json!(v));
        }
        stringify(&Value::Object(map)).into_bytes()
    });
    let request = FetchRequest {
        url: href,
        method: method.clone(),
        headers: if method == "POST" { vec![("content-type".into(), "application/json".into())] } else { Vec::new() },
        body,
    };
    let again = if method == "GET" { Ok(OutsideAgain::Reads) } else { Err("an HTTP action's address takes no key of ours, so a POST sent again may act twice".to_owned()) };
    let answer = ctx
        .services
        .outside(
            Box::new(move |_tools| {
                Box::pin(async move {
                    let reach = Reach { network, allow_hosts: [host].into_iter().collect(), blocked: Vec::new(), max_response_bytes: 1_000_000, timeout_ms: Some(15_000), stopped: None };
                    Ok(match reach_out(&reach, request).await {
                        Ok(answer) => json!({ "status": answer.status, "body": String::from_utf8_lossy(&answer.body) }),
                        Err(error) => json!({ "refused": error.to_string() }),
                    })
                })
            }),
            Some(OutsideOptions { limit_seconds: None, again }),
        )
        .await?;
    if let Some(refused) = answer.get("refused").and_then(Value::as_str) {
        return Err(ToolError::new(ErrorCode::InvalidInput, refused).into());
    }
    let text = answer["body"].as_str().unwrap_or_default();
    let body = serde_json::from_str::<Value>(text).map(madops_base::json::normalize_numbers).unwrap_or_else(|_| json!(text));
    let mut data = serde_json::Map::new();
    data.insert("agentId".into(), json!(agent_id));
    data.insert("key".into(), action["key"].clone());
    data.insert("status".into(), answer["status"].clone());
    ctx.activity.event(BusinessEventInput::new("live-ai-agents.http.called", data));
    Ok(json!({ "status": answer["status"], "body": body }))
}

struct Hold<'a> {
    agent_id: &'a str,
    key: &'a str,
    contact_id: &'a str,
    phone: &'a str,
    chat: &'a (String, String),
    body: &'a str,
    from: Option<String>,
    now: i64,
}

async fn hold(ctx: &Ctx, o: Hold<'_>) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mine = rows(
        db,
        "SELECT status, replied FROM ai_agent_texts WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND agent_id = $4 AND action_key = $5 AND status IN ('sent', 'released', 'held') AND NOT blocked_before_dispatch",
        madops_base::params![&place.sub_account_id, &place.account_id, o.contact_id, o.agent_id, o.key],
    )
    .await?;
    if mine.iter().any(|t| (t.string("status") == "sent" || t.string("status") == "released") && t.bool("replied") != Some(true)) {
        return Err(forbidden_error(TEXT_SENT_ALREADY));
    }
    let already = mine.iter().any(|t| t.string("status") == "held");
    let waiting = one(db, "SELECT count(*) AS n FROM ai_agent_texts WHERE sub_account_id = $1 AND account_id = $2 AND widget_id = $3 AND status = 'held'", madops_base::params![&place.sub_account_id, &place.account_id, &o.chat.1]).await?;
    let mut held = waiting.map_or(0, |r| madops_base::shared::js::number(&r.string("n")) as i64);
    if !already {
        if held >= WIDGET_HELD_MAX {
            return Err(forbidden_error(TOO_MANY_HELD));
        }
        db.query(
            "INSERT INTO ai_agent_texts (sub_account_id, account_id, id, agent_id, action_key, contact_id, phone, chat_id, widget_id, replied, status, body, from_account_id, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, false, 'held', $10, $11, to_timestamp($12 / 1000.0))",
            madops_base::params![&place.sub_account_id, &place.account_id, new_id(), o.agent_id, o.key, o.contact_id, o.phone, &o.chat.0, &o.chat.1, o.body, o.from.clone(), o.now.to_string()],
        )
        .await?;
        held += 1;
    }
    let name = match ctx.tools().call("channel-accounts.get", json!({ "id": o.chat.1 })).await? {
        CallResult::Ok { data, .. } => data["name"].as_str().unwrap_or_default().to_owned(),
        CallResult::Err(_) => "a chat widget".to_owned(),
    };
    let one_held = held == 1;
    let detail = format!(
        "In the last hour its AI agents texted {WIDGET_TEXT_CAP} numbers that never texted back. {}",
        if one_held { "Send it only if the chat looks real." } else { "Send them only if the chats look real." }
    );
    let data = madops_base::record::util::json_object(&json!({
        "agentId": o.agent_id,
        "key": o.key,
        "contactId": o.contact_id,
        "conversationId": o.chat.0,
        "channelAccountId": o.chat.1,
        "attention": {
            "key": held_texts_key(&o.chat.1),
            "kind": "live-ai-agent",
            "title": format!("Texts from chats on {name} are held"),
            "detail": detail,
            "fix": { "label": if one_held { "Send the held text".to_owned() } else { format!("Send the {held} held texts") }, "tool": "live-ai-agents.texts.release", "input": { "channelAccountId": o.chat.1 }, "url": null },
            "right": { "module": "conversations", "action": "send" },
        },
    }));
    ctx.activity.event(BusinessEventInput::new("live-ai-agents.text.held", data));
    Ok(json!({ "messageId": null, "conversationId": null, "held": true, "note": if already { TEXT_HELD_ALREADY } else { TEXT_HELD } }))
}

async fn live_ai_agents_text_send(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let (agent_id, contact_id) = agent_of_ctx(&ctx)?;
    if input["contactId"].as_str() != Some(contact_id.as_str()) {
        return Err(forbidden_error("The agent texts only the Contact it is talking to."));
    }
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let live = live_definition(db, &place, &agent_id).await?;
    let Some(live) = live.filter(|l| l.version.is_some()) else { return Err(forbidden_error("This agent is not live.")) };
    let key = input["key"].as_str().unwrap_or_default();
    let Some(action) = live.def["textActions"].as_array().and_then(|list| list.iter().find(|a| a["key"].as_str() == Some(key)).cloned()) else {
        return Err(forbidden_error("This agent has no such text action."));
    };
    let action_key = action["key"].as_str().unwrap_or_default().to_owned();
    let message_text = action["message"].as_str().unwrap_or_default().to_owned();
    hold_records(db, &place, std::slice::from_ref(&contact_id)).await?;
    let contact = match ctx.tools().call("contacts.get", json!({ "id": contact_id })).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(error) => return Err(error.into()),
    };
    let Some(on_file) = contact["phone"].as_str().filter(|p| !p.is_empty()) else {
        return Err(invalid("contactId", "There is no phone number on file for this person, so the text can't be sent. Offer to have someone from the team follow up.").into());
    };
    let phone = normalise_phone(on_file, None).unwrap_or_else(|| js_trim(on_file).to_owned());
    let from = agent_sms_line(&ctx, &agent_id).await?;
    let now = ctx.now();
    db.query("SELECT pg_advisory_xact_lock(hashtextextended('live-ai-agents.text:' || $1 || ':' || $2 || ':' || $3, 0))", madops_base::params![&agent_id, &contact_id, &action_key]).await?;
    let conversation_given = input.get("conversationId").and_then(Value::as_str).map(str::to_owned);
    let chat = web_chat_of(&ctx, conversation_given.as_deref()).await?;
    let mut replied: Option<bool> = None;
    if let Some(chat) = &chat {
        lock_widget(db, &chat.1).await?;
        let other = one(
            db,
            "SELECT 1 FROM ai_agent_texts WHERE sub_account_id = $1 AND account_id = $2 AND chat_id = $3 AND status <> 'dropped' AND phone <> '' AND phone <> $4 LIMIT 1",
            madops_base::params![&place.sub_account_id, &place.account_id, &chat.0, &phone],
        )
        .await?;
        if other.is_some() {
            return Err(forbidden_error(ONE_NUMBER_PER_CHAT));
        }
        let texted = texted_us(&ctx, &contact_id).await?;
        replied = Some(texted);
        if !texted {
            let counted = one(
                db,
                "SELECT count(*) AS n FROM ai_agent_texts WHERE sub_account_id = $1 AND account_id = $2 AND widget_id = $3 AND status = 'sent' AND NOT replied AND NOT blocked_before_dispatch
               AND created_at > to_timestamp($4 / 1000.0) - interval '1 hour'",
                madops_base::params![&place.sub_account_id, &place.account_id, &chat.1, now.to_string()],
            )
            .await?;
            if counted.map_or(0.0, |r| madops_base::shared::js::number(&r.string("n"))) >= WIDGET_TEXT_CAP as f64 {
                return hold(&ctx, Hold { agent_id: &agent_id, key: &action_key, contact_id: &contact_id, phone: &phone, chat, body: &message_text, from, now }).await;
            }
        }
    }
    let mut send = madops_base::record::util::json_object(&json!({ "contactId": contact_id, "channel": "sms", "body": message_text }));
    if let Some(from) = &from {
        send.insert("channelAccountId".into(), json!(from));
    }
    send.insert("ai".into(), json!({ "agent": { "name": live.name, "version": live.version }, "sources": [], "tools": [text_marker(&action_key)], "cost": { "amountMicros": 0, "currency": "USD" } }));
    let message = match ctx.tools().call("conversations.send", Value::Object(send)).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(error) => return Err(error.into()),
    };
    if let Some(reason) = unsent_reason(&message) {
        return Ok(json!({ "messageId": message["id"], "conversationId": message["conversationId"], "held": false, "note": reason }));
    }
    let message_id = message["id"].as_str().unwrap_or_default().to_owned();
    let entries = entries_of(&ctx, message["conversationId"].as_str().unwrap_or_default()).await?;
    if sent_already(&ctx, &entries, &message_id, &agent_id, &action_key).await? {
        return Err(forbidden_error(TEXT_SENT_ALREADY));
    }
    db.query(
        "INSERT INTO ai_agent_texts (sub_account_id, account_id, id, agent_id, action_key, contact_id, phone, chat_id, widget_id, replied, status, from_account_id, message_id, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 'sent', $11, $12, to_timestamp($13 / 1000.0))",
        madops_base::params![
            &place.sub_account_id,
            &place.account_id,
            new_id(),
            &agent_id,
            &action_key,
            &contact_id,
            &phone,
            chat.as_ref().map(|c| c.0.clone()),
            chat.as_ref().map(|c| c.1.clone()),
            replied.unwrap_or_else(|| entries.iter().any(text_in)).to_string(),
            from.clone(),
            &message_id,
            now.to_string()
        ],
    )
    .await?;
    db.query(
        "UPDATE ai_agent_texts SET status = 'dropped' WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND agent_id = $4 AND action_key = $5 AND status = 'held'",
        madops_base::params![&place.sub_account_id, &place.account_id, &contact_id, &agent_id, &action_key],
    )
    .await?;
    let mut data = madops_base::record::util::json_object(&json!({ "agentId": agent_id, "key": action_key, "contactId": contact_id, "messageId": message_id }));
    if let Some(c) = &conversation_given {
        data.insert("conversationId".into(), json!(c));
    }
    ctx.activity.event(BusinessEventInput::new("live-ai-agents.text.sent", data));
    Ok(json!({ "messageId": message_id, "conversationId": message["conversationId"], "held": false, "note": null }))
}

async fn live_ai_agents_texts_release(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let widget_id = input["channelAccountId"].as_str().unwrap_or_default().to_owned();
    match ctx.tools().call("channel-accounts.get", json!({ "id": widget_id })).await? {
        CallResult::Ok { data, .. } if data.get("channel").and_then(Value::as_str) == Some("live-chat") => {}
        CallResult::Err(error) if error.code != ErrorCode::NotFound => return Err(error.into()),
        _ => return Err(ToolError::new(ErrorCode::NotFound, "There is no such chat widget here.").into()),
    }
    let held = take_again(
        db,
        "The texts waiting for this widget are changing. Try again.",
        || async {
            let pending = rows(
                db,
                "SELECT DISTINCT contact_id FROM ai_agent_texts WHERE sub_account_id = $1 AND account_id = $2 AND widget_id = $3 AND status = 'held'",
                madops_base::params![&place.sub_account_id, &place.account_id, &widget_id],
            )
            .await?;
            let mut recipients: Vec<String> = Vec::new();
            for r in &pending {
                let id = r.string("contact_id");
                if !recipients.contains(&id) {
                    recipients.push(id);
                }
            }
            hold_records(db, &place, &recipients).await?;
            lock_widget(db, &widget_id).await?;
            let texts = rows(
                db,
                "SELECT id, contact_id, body, from_account_id FROM ai_agent_texts WHERE sub_account_id = $1 AND account_id = $2 AND widget_id = $3 AND status = 'held' ORDER BY created_at, id",
                madops_base::params![&place.sub_account_id, &place.account_id, &widget_id],
            )
            .await?;
            Ok(if texts.iter().any(|t| !recipients.contains(&t.string("contact_id"))) {
                Taken::MovedSince
            } else {
                Taken::Done(texts.iter().map(|t| (t.string("id"), t.string("contact_id"), t.string("body"), t.str("from_account_id"))).collect::<Vec<_>>())
            })
        },
        None,
    )
    .await?;
    let mut sent = 0;
    let mut dropped: Vec<Value> = Vec::new();
    for (id, contact_id, body, from) in held {
        let mut send = madops_base::record::util::json_object(&json!({ "contactId": contact_id, "channel": "sms", "body": body }));
        if let Some(from) = &from {
            send.insert("channelAccountId".into(), json!(from));
        }
        let went = ctx.tools().call_with("conversations.send", Value::Object(send), NestedCallOptions { key: Some(id.clone()), ..NestedCallOptions::default() }).await?;
        let (message_id, reason) = match went {
            CallResult::Ok { data, .. } => (data["id"].as_str().map(str::to_owned), unsent_reason(&data)),
            CallResult::Err(error) => (None, Some(error.message)),
        };
        match &reason {
            None => sent += 1,
            Some(reason) => dropped.push(json!({ "contactId": contact_id, "reason": reason })),
        }
        db.query(
            "UPDATE ai_agent_texts SET status = $4, message_id = $5, released_at = to_timestamp($6 / 1000.0) WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            madops_base::params![&place.sub_account_id, &place.account_id, &id, if reason.is_none() { "released" } else { "dropped" }, message_id, ctx.now().to_string()],
        )
        .await?;
    }
    let mut data = serde_json::Map::new();
    data.insert("channelAccountId".into(), json!(widget_id));
    data.insert("sent".into(), json!(sent));
    data.insert("dropped".into(), json!(dropped.len()));
    data.insert("attentionResolved".into(), json!(held_texts_key(&widget_id)));
    ctx.activity.event(BusinessEventInput::new("live-ai-agents.texts.released", data));
    Ok(json!({ "sent": sent, "dropped": dropped }))
}

fn live_ai_agents_handoff_input() -> Schema {
    z::object([
        ("conversationId", z::uuid().optional()),
        ("to", z::union(vec![z::literal(json!("person")), z::literal(json!("ticket")), z::object([("agentId", z::uuid())])]).default(json!("person"))),
        ("reason", z::string().max(1000).optional()),
    ])
}

fn live_ai_agents_handoff_output() -> Schema {
    z::object([
        ("conversationId", z::uuid()),
        ("outcome", z::enumeration(&["person", "waiting", "agent", "ticket"])),
        ("assigneeId", z::uuid().nullable()),
        ("agentId", z::uuid().nullable()),
        ("ticketId", z::uuid().nullable().optional()),
    ])
}

fn live_ai_agents_handoff_tool() -> Tool {
    Tool {
        name: "live-ai-agents.handoff",
        title: "Hand a conversation to a person or another agent",
        description: "For an AI agent: hands the conversation it answers to the User its author picked (assigned, with a Notification and the full history; the default when it names no one), to another agent its author allows, which answers next, or to a Ticket opened from the conversation when its author hands such requests to one (assigned as the author chose). With nobody to take it, the conversation waits unassigned and Needs attention asks an Admin to pick who takes hand-offs.",
        input: live_ai_agents_handoff_input(),
        output: live_ai_agents_handoff_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["conversations"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "conversations", action: RoleAction::Edit },
        principals: vec![PrincipalKind::LiveAiAgent],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("What an agent does in a conversation, not setup.") },
        examples: vec![json!({ "to": "person" })],
        includes: vec!["conversations.assign", "tickets.create"],
        handler: handler(live_ai_agents_handoff),
        ..Tool::default()
    }
}

fn live_ai_agents_verify_send_code_input() -> Schema {
    z::object([
        ("conversationId", z::uuid().optional()),
        ("action", z::object([("tool", kit::tool_name(Some(z::string().min(1).max(200)))), ("input", z::record(z::string(), z::unknown()))])),
        ("channel", z::enumeration(&["sms", "email"]).optional()),
    ])
}

fn live_ai_agents_verify_send_code_output() -> Schema {
    z::object([("verificationId", z::uuid()), ("sentTo", z::string()), ("expiresAt", z::bounded_instant())])
}

fn live_ai_agents_verify_send_code_tool() -> Tool {
    Tool {
        name: "live-ai-agents.verify.send-code",
        title: "Send a one-time code to the number or email on file",
        description: "For an AI agent: sends the Contact a six-digit code at the phone or email on file, for one action (a tool and its input), valid 15 minutes. Private details and changes to what is on file need it; the code is never shown to the agent.",
        input: live_ai_agents_verify_send_code_input(),
        output: live_ai_agents_verify_send_code_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_agent_codes", "messages"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Undo the changes it made through their own Activity log entries."),
        permission: Permission { module: "contacts", action: RoleAction::Edit },
        principals: vec![PrincipalKind::LiveAiAgent],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("What an agent does in a conversation, not setup.") },
        examples: vec![json!({ "action": { "tool": "calendars.bookings.cancel", "input": { "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" } } })],
        attempt_limits: vec![
            AttemptLimit {
                name: "visitor-sends.recipient",
                per: "place",
                rule: json!({ "slowAfter": null, "pauseAfter": 10, "pauseMs": 86400000, "quietMs": 86400000 }),
                past: "skip",
                on_pass: "none",
                message: "Too many messages were asked for this address or number. Try again tomorrow.",
            },
            AttemptLimit {
                name: "visitor-sends.visitor",
                per: "place",
                rule: json!({ "slowAfter": null, "pauseAfter": 10, "pauseMs": 3600000, "quietMs": 3600000 }),
                past: "skip",
                on_pass: "none",
                message: "Too many messages were asked for from here. Try again in an hour.",
            },
        ],
        includes: vec!["contacts.get", "conversations.get", "conversations.send"],
        handler: handler(live_ai_agents_verify_send_code),
        ..Tool::default()
    }
}

fn live_ai_agents_verify_check_code_input() -> Schema {
    z::object([("conversationId", z::uuid().optional()), ("code", proof_secret(z::string().max(20), None))])
}

fn live_ai_agents_verify_check_code_output() -> Schema {
    z::object([("verificationId", z::uuid()), ("verified", z::boolean()), ("action", z::object([("tool", z::string()), ("input", z::unknown())]))])
}

fn live_ai_agents_verify_check_code_tool() -> Tool {
    Tool {
        name: "live-ai-agents.verify.check-code",
        title: "Check a one-time code",
        description: "For an AI agent: checks the code the person entered against the one sent to the number or email on file. A wrong, used or expired code is refused, saying which; a good one answers the one action it covers.",
        input: live_ai_agents_verify_check_code_input(),
        output: live_ai_agents_verify_check_code_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_agent_codes"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Undo the changes it made through their own Activity log entries."),
        permission: Permission { module: "contacts", action: RoleAction::Edit },
        principals: vec![PrincipalKind::LiveAiAgent],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("What an agent does in a conversation, not setup.") },
        examples: vec![json!({ "code": "123456" })],
        attempt_limits: vec![AttemptLimit {
            name: "live-ai-agents.code",
            per: "place",
            rule: json!({ "slowAfter": null, "pauseAfter": 5, "pauseMs": 900000, "quietMs": 900000 }),
            past: "refuse",
            on_pass: "reset",
            message: "Too many wrong codes: ask for a new code in a while.",
        }],
        handler: handler(live_ai_agents_verify_check_code),
        ..Tool::default()
    }
}

fn live_ai_agents_verify_use_input() -> Schema {
    z::object([("code", proof_secret(z::string().max(20), None)), ("action", z::object([("tool", kit::tool_name(Some(z::string()))), ("input", z::record(z::string(), z::unknown()))]))])
}

fn live_ai_agents_verify_use_output() -> Schema {
    z::object([("verificationId", z::uuid())])
}

fn live_ai_agents_verify_use_tool() -> Tool {
    Tool {
        name: "live-ai-agents.verify.use",
        title: "Use a one-time code for its action",
        description: "Inside the change it covers only (an AI agent cancelling or moving an appointment): uses the code for that one action, so it works once. A code for another action, a used one or an expired one is refused.",
        input: live_ai_agents_verify_use_input(),
        output: live_ai_agents_verify_use_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_agent_codes"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Undo the changes it made through their own Activity log entries."),
        permission: Permission { module: "contacts", action: RoleAction::Edit },
        principals: vec![PrincipalKind::LiveAiAgent],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("What an agent does in a conversation, not setup.") },
        examples: vec![json!({ "code": "123456", "action": { "tool": "calendars.bookings.cancel", "input": { "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" } } })],
        attempt_limits: vec![AttemptLimit {
            name: "live-ai-agents.code",
            per: "place",
            rule: json!({ "slowAfter": null, "pauseAfter": 5, "pauseMs": 900000, "quietMs": 900000 }),
            past: "refuse",
            on_pass: "reset",
            message: "Too many wrong codes: ask for a new code in a while.",
        }],
        nested_in: Some(vec!["calendars.bookings.cancel", "calendars.bookings.reschedule"]),
        handler: handler(live_ai_agents_verify_use),
        ..Tool::default()
    }
}

fn live_ai_agents_http_call_input() -> Schema {
    z::object([("key", z::string().max(60)), ("params", z::record(z::string(), z::unknown()))])
}

fn live_ai_agents_http_call_output() -> Schema {
    z::object([("status", z::int()), ("body", z::unknown())])
}

fn live_ai_agents_http_call_tool() -> Tool {
    Tool {
        name: "live-ai-agents.http.call",
        title: "Call one of an AI agent's HTTP actions",
        description: "For an AI agent: calls an HTTP action its author set, at its fixed public https address, with only the parameters the author named filled in. The answer comes back as data. Redirects are not followed.",
        input: live_ai_agents_http_call_input(),
        output: live_ai_agents_http_call_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_agent_log"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Undo the changes it made through their own Activity log entries."),
        permission: Permission { module: "ai", action: RoleAction::Create },
        principals: vec![PrincipalKind::LiveAiAgent],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("What an agent does in a conversation, not setup.") },
        examples: vec![json!({ "key": "order-status", "params": { "orderNumber": "A123" } })],
        handler: handler(live_ai_agents_http_call),
        ..Tool::default()
    }
}

fn live_ai_agents_text_send_input() -> Schema {
    z::object([("key", z::string().max(60)), ("contactId", z::uuid()), ("conversationId", z::uuid().optional())])
}

fn live_ai_agents_text_send_output() -> Schema {
    z::object([("messageId", z::uuid().nullable()), ("conversationId", z::uuid().nullable()), ("held", z::boolean()), ("note", z::string().nullable())])
}

fn live_ai_agents_text_send_tool() -> Tool {
    Tool {
        name: "live-ai-agents.text.send",
        title: "Send one of an AI agent's text actions",
        description: "For an AI agent: texts the Contact it is talking to the message its author set for a text action (a booking link, say), its merge fields filled for that Contact, from the agent's own SMS number when it has one, else the Sub-account's. The message is its author's and goes to that Contact alone; consent, the Send limit and the Wallet are the send's own. Each text action goes once in a conversation: asked again before the person replied by text (SMS or MMS), it is refused and nothing is sent. Texts from one web chat go to one number only. A chat widget's agents text at most 20 numbers an hour that never texted back; past that the text is held, not sent (held: true), until a person sends it.",
        input: live_ai_agents_text_send_input(),
        output: live_ai_agents_text_send_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["messages", "ai_agent_texts"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Undo the changes it made through their own Activity log entries."),
        permission: Permission { module: "conversations", action: RoleAction::Send },
        principals: vec![PrincipalKind::LiveAiAgent],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("What an agent does in a conversation, not setup.") },
        examples: vec![json!({ "key": "booking-link", "contactId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        includes: vec!["contacts.get", "channel-accounts.list", "channel-accounts.get", "conversations.list", "conversations.send", "conversations.messages.list", "conversations.messages.ai-info"],
        handler: handler(live_ai_agents_text_send),
        ..Tool::default()
    }
}

fn live_ai_agents_texts_release_input() -> Schema {
    z::object([("channelAccountId", z::uuid())])
}

fn live_ai_agents_texts_release_output() -> Schema {
    z::object([("sent", z::int().gte(0)), ("dropped", z::array(z::object([("contactId", z::uuid()), ("reason", z::string())])))])
}

fn live_ai_agents_texts_release_tool() -> Tool {
    Tool {
        name: "live-ai-agents.texts.release",
        title: "Send the texts held for a chat widget",
        description: "Sends the texts AI agents were asked for in chats on a chat widget that were held, not sent, because the widget's agents had texted too many numbers that never texted back in an hour (its Needs attention item's fix). Each goes to its Contact as its author wrote it, its merge fields filled, from the number the agent texts from, sent by the person who releases it; consent and the Wallet are the send's own. A text that cannot go now (its Contact gone, their number removed) is dropped, saying why.",
        input: live_ai_agents_texts_release_input(),
        output: live_ai_agents_texts_release_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_agent_texts", "messages"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Undo the changes it made through their own Activity log entries."),
        permission: Permission { module: "conversations", action: RoleAction::Send },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("What an agent does in a conversation, not setup.") },
        examples: vec![json!({ "channelAccountId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        includes: vec!["channel-accounts.get", "conversations.send"],
        handler: handler(live_ai_agents_texts_release),
        ..Tool::default()
    }
}

pub fn action_tools() -> Vec<Tool> {
    vec![
        live_ai_agents_handoff_tool(),
        live_ai_agents_verify_send_code_tool(),
        live_ai_agents_verify_check_code_tool(),
        live_ai_agents_verify_use_tool(),
        live_ai_agents_http_call_tool(),
        live_ai_agents_text_send_tool(),
        live_ai_agents_texts_release_tool(),
    ]
}
