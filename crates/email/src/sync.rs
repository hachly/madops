// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use madops_base::context::{BusinessEventInput, CallResult, Ctx};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode};
use madops_base::json::iso_ms;
use madops_base::kit::sign_claims;
use madops_base::params;
use madops_base::record::hooks::Where;
use madops_base::record::{Place, json_object, one, signature_scan, stage_files, user_in_sub_account};
use madops_base::seams::mail_sync::MailFile;
use madops_base::shared::email::{SenderAuthentication, sender_proven};
use madops_base::shared::person_name::heard_name;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::attention::mailbox_needs_reconnect;
use crate::common::{BusinessAddresses, address_key, call_tool, pass_up, sent_by_us};
use crate::objects::{MAILBOX, load_row, log_change};
use crate::providers::email;
use madops_base::json::strings_of as list;
use madops_base::json::text_of as s;

const WITHDRAWN: &str = "The provider withdrew access to this mailbox; sign in again to reconnect it.";
static UUID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$").expect("a fixed pattern"));
static TRAILING_DOT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\.?$").expect("a fixed pattern"));

fn no_nul(text: &str) -> String {
    text.replace('\0', "")
}

fn clean(value: &Value) -> Value {
    match value {
        Value::String(text) => Value::String(no_nul(text)),
        other => other.clone(),
    }
}

fn without_nul(mail: &Value) -> Value {
    let mut out = mail.clone();
    for key in ["id", "from", "subject", "text", "threadId", "messageId", "inReplyTo"] {
        if let Some(v) = mail.get(key) {
            out[key] = clean(v);
        }
    }
    if let Some(Value::String(html)) = mail.get("html") {
        out["html"] = json!(no_nul(html));
    } else if let Some(map) = out.as_object_mut() {
        if map.get("html").is_some_and(Value::is_null) {
            map.remove("html");
        }
    }
    for key in ["to", "cc", "bcc", "references"] {
        if let Some(Value::Array(items)) = mail.get(key) {
            out[key] = Value::Array(items.iter().map(clean).collect());
        }
    }
    if let Some(bounce) = mail.get("bounce").filter(|b| b.is_object()) {
        let failed: Vec<Value> = bounce
            .get("failed")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(|f| json!({ "recipient": clean(f.get("recipient").unwrap_or(&Value::Null)), "status": clean(f.get("status").unwrap_or(&Value::Null)), "reason": clean(f.get("reason").unwrap_or(&Value::Null)) }))
            .collect();
        out["bounce"] = json!({ "messageId": clean(bounce.get("messageId").unwrap_or(&Value::Null)), "failed": failed });
    }
    out
}

pub const RECONCILE_EVERY_MS: u64 = 10_000;

pub struct MailboxRef {
    pub id: String,
    pub address: String,
    pub provider: String,
}

pub async fn mailbox_waits(ctx: &Ctx, db: &Db, place: &Place, mailbox: &MailboxRef, why: &str) -> Result<(), Error> {
    let before = load_row(db, place, &MAILBOX, &mailbox.id, true).await?;
    db.query(
        "UPDATE email_mailboxes SET status = 'needs-reconnect', status_reason = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), mailbox.id.as_str(), why],
    )
    .await?;
    let after = load_row(db, place, &MAILBOX, &mailbox.id, false).await?;
    if let (Some(before), Some(after)) = (&before, &after) {
        log_change(ctx, &MAILBOX, Some(before), after);
    }
    mailbox_needs_reconnect(ctx, &mailbox.id, &mailbox.address, &mailbox.provider, why);
    Ok(())
}

pub struct MailboxSynced {
    pub applied: bool,
    pub message_id: Option<String>,
}

async fn any_contact(ctx: &Ctx, addresses: &[String]) -> Result<bool, Error> {
    let any: Vec<Value> = addresses.iter().take(50).map(|value| json!({ "field": "email", "op": "is", "value": value.to_lowercase() })).collect();
    match call_tool(ctx, "contacts.list", json!({ "filter": { "any": any }, "limit": 1, "count": false }), None).await? {
        CallResult::Ok { data, .. } => Ok(data["contacts"].as_array().is_some_and(|list| !list.is_empty())),
        CallResult::Err(error) if error.code == ErrorCode::InvalidInput => Ok(false),
        CallResult::Err(error) => Err(pass_up(error)),
    }
}

fn staged(place: &Place, event: &str, files: Vec<MailFile>) -> Result<(String, Arc<Vec<Vec<u8>>>), Error> {
    let mut about = Vec::new();
    let mut contents = Vec::new();
    for file in files {
        let name = Some(no_nul(&file.name).trim().to_owned()).filter(|name| !name.is_empty()).unwrap_or_else(|| "attachment".into());
        let left = file.content.is_none();
        let content = file.content.unwrap_or_default();
        about.push(json!({ "fileName": name, "contentType": no_nul(&file.content_type), "sizeBytes": file.size, "blocked": signature_scan(&content, &name) == "infected", "left": left }));
        contents.push(content);
    }
    let reference = sign_claims(&email().platform()?.key("inbound-files")?, &json!({ "sub": place.sub_account_id, "event": event, "files": about }));
    let contents = stage_files(&reference, &Arc::new(contents));
    Ok((reference, contents))
}

pub async fn sync_mailbox(ctx: &Ctx, db: &Db, place: &Place, credential_ref: &str) -> Result<MailboxSynced, Error> {
    let service = email().mailboxes();
    let found = one(
        db,
        "SELECT id, owner_id, address, provider, visibility, sync_cursor, sync_deferred_at, coalesce(first_connected_at, connected_at) AS first_connected_at FROM email_mailboxes WHERE sub_account_id = $1 AND account_id = $2 AND credential_ref = $3 AND status = 'connected' FOR UPDATE",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), credential_ref],
    )
    .await?
    .map(|r| r.to_json());
    let nothing = MailboxSynced { applied: false, message_id: None };
    let (Some(mailbox), Some(service)) = (found, service) else {
        ctx.activity.keep();
        return Ok(nothing);
    };
    if s(&mailbox, "visibility") == "private" && !user_in_sub_account(db, place, s(&mailbox, "owner_id")).await?.ok {
        ctx.activity.keep();
        return Ok(nothing);
    }
    let Some(pulled) = service.changes(credential_ref, mailbox.get("sync_cursor").and_then(Value::as_str)).await else {
        ctx.activity.keep();
        return Ok(nothing);
    };
    let pulled = pulled?;
    let now = ctx.now();
    let box_id = s(&mailbox, "id").to_owned();
    let ok = pulled.get("ok") == Some(&Value::Bool(true));
    if !ok && s(&pulled, "reason") == "rate-limited" {
        let deferred = db
            .execute(
                "UPDATE email_mailboxes SET sync_deferred_at = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND sync_deferred_at IS NULL",
                params![place.sub_account_id.as_str(), place.account_id.as_str(), box_id.as_str(), iso_ms(now)],
            )
            .await?;
        if deferred > 0 {
            ctx.activity.event(BusinessEventInput::new("mailboxes.sync.deferred", json_object(&json!({ "mailboxId": box_id }))));
        } else {
            ctx.activity.keep();
        }
        return Ok(nothing);
    }
    let reference = MailboxRef { id: box_id.clone(), address: s(&mailbox, "address").to_owned(), provider: s(&mailbox, "provider").to_owned() };
    if !ok {
        let why = match pulled.get("detail").and_then(Value::as_str).filter(|d| !d.is_empty()) {
            Some(detail) => format!("{} Sign in again to reconnect it.", TRAILING_DOT.replace(detail, ".")),
            None => WITHDRAWN.to_owned(),
        };
        mailbox_waits(ctx, db, place, &reference, &why).await?;
        return Ok(nothing);
    }
    let (mut added, mut skipped, mut linked, mut refused) = (0, 0, 0, 0);
    let mut message_id: Option<String> = None;
    let at = |iso: &str| madops_base::js::date_parse(iso).unwrap_or(now);
    let first_connected = mailbox.get("first_connected_at").and_then(Value::as_str).and_then(madops_base::js::date_parse).unwrap_or(0);
    let mail_all = pulled.get("mail").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut ordered: Vec<Value> = mail_all.iter().filter(|m| m.get("bounce").is_none()).cloned().collect();
    ordered.extend(mail_all.iter().filter(|m| m.get("bounce").is_some()).cloned());
    let business = BusinessAddresses::of(db, place).await?;
    for raw in ordered {
        let mail = without_nul(&raw);
        let mail_id = s(&mail, "id").to_owned();
        let taken = |conversation_message_id: Option<String>, ours: bool, refused: Option<String>, left_out: Option<String>| {
            let mail = mail.clone();
            let box_id = box_id.clone();
            async move {
                db.query(
                    "INSERT INTO email_mailbox_mail (sub_account_id, account_id, mailbox_id, provider_id, folder, thread_id, rfc_message_id, references_ids, conversation_message_id, ours, at, created_at, refused, left_out)
       VALUES ($1, $2, $3, $4, $5, $6, $7, $8::text[], $9, $10, $11, $12, $13, $14) ON CONFLICT DO NOTHING",
                    &[
                        Param::from(place.sub_account_id.as_str()),
                        Param::from(place.account_id.as_str()),
                        Param::from(box_id.as_str()),
                        Param::from(s(&mail, "id")),
                        Param::from(s(&mail, "folder")),
                        Param::from(mail.get("threadId").and_then(Value::as_str).map(str::to_owned)),
                        Param::from(mail.get("messageId").and_then(Value::as_str).map(str::to_owned)),
                        Param::array(&list(&mail, "references")),
                        Param::from(conversation_message_id),
                        Param::from(ours),
                        Param::from(iso_ms(at(s(&mail, "at")))),
                        Param::from(iso_ms(now)),
                        Param::from(refused.map(|r| madops_base::shared::js::slice(&r, 0, Some(500)))),
                        Param::from(left_out),
                    ],
                )
                .await
            }
        };
        let known = one(
            db,
            "SELECT left_out FROM email_mailbox_mail WHERE sub_account_id = $1 AND account_id = $2 AND mailbox_id = $3 AND provider_id = $4",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), box_id.as_str(), mail_id.as_str()],
        )
        .await?;
        let asked_for = known.as_ref().is_some_and(|k| k.str("left_out").as_deref() == Some(""));
        if asked_for {
            db.execute(
                "DELETE FROM email_mailbox_mail WHERE sub_account_id = $1 AND account_id = $2 AND mailbox_id = $3 AND provider_id = $4",
                params![place.sub_account_id.as_str(), place.account_id.as_str(), box_id.as_str(), mail_id.as_str()],
            )
            .await?;
        } else if known.is_some() {
            continue;
        }
        if let Some(bounce) = mail.get("bounce").filter(|b| b.is_object()) {
            if s(&mail, "folder") == "inbox" {
                let reported = one(
                    db,
                    "SELECT mm.conversation_message_id, e.to_addresses FROM email_mailbox_mail mm
           JOIN email_messages e ON e.sub_account_id = mm.sub_account_id AND e.account_id = mm.account_id AND e.message_id = mm.conversation_message_id AND e.mailbox_id = mm.mailbox_id
          WHERE mm.sub_account_id = $1 AND mm.account_id = $2 AND mm.mailbox_id = $3 AND mm.folder = 'sent' AND mm.ours AND mm.rfc_message_id = $4 LIMIT 1",
                    params![place.sub_account_id.as_str(), place.account_id.as_str(), box_id.as_str(), s(bounce, "messageId")],
                )
                .await?
                .map(|r| r.to_json());
                let went: Vec<String> = reported.as_ref().map(|r| list(r, "to_addresses")).unwrap_or_default().iter().map(|a| address_key(a)).collect();
                let failure = bounce.get("failed").and_then(Value::as_array).and_then(|f| f.iter().find(|f| went.contains(&address_key(s(f, "recipient")))).cloned());
                if let (Some(reported), Some(failure)) = (&reported, failure) {
                    let mut input = Map::new();
                    input.insert("messageId".into(), reported.get("conversation_message_id").cloned().unwrap_or(Value::Null));
                    input.insert("status".into(), json!("failed"));
                    if let Some(reason) = failure.get("reason").and_then(Value::as_str).filter(|r| !r.is_empty()) {
                        input.insert("reason".into(), json!(reason));
                    }
                    if let Some(status) = failure.get("status").and_then(Value::as_str).filter(|r| !r.is_empty()) {
                        input.insert("errorCode".into(), json!(status));
                    }
                    if let CallResult::Err(error) = call_tool(ctx, "conversations.status.report", Value::Object(input), Some(format!("{mail_id}:bounce"))).await? {
                        if error.code != ErrorCode::UnknownTool && error.code != ErrorCode::NotFound {
                            return Err(pass_up(error));
                        }
                    }
                }
                skipped += 1;
                taken(None, false, None, None).await?;
                continue;
            }
        }
        if let Some(ours) = mail.get("ours").and_then(Value::as_str) {
            let found = if UUID.is_match(ours) {
                one(
                    db,
                    "SELECT message_id FROM email_messages WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND mailbox_id = $4",
                    params![place.sub_account_id.as_str(), place.account_id.as_str(), ours, box_id.as_str()],
                )
                .await?
            } else {
                None
            };
            if let Some(found) = found {
                taken(found.str("message_id"), true, None, None).await?;
                linked += 1;
                continue;
            }
        }
        let sent = s(&mail, "folder") == "sent";
        let own_self = address_key(&reference.address);
        let from_self = !sent && address_key(s(&mail, "from")) == own_self;
        let authentication: Option<SenderAuthentication> = mail.get("authentication").and_then(|a| serde_json::from_value(a.clone()).ok());
        if from_self && !sender_proven(authentication.as_ref()) {
            skipped += 1;
            taken(None, false, None, None).await?;
            continue;
        }
        let own = sent || from_self;
        let rfc = mail.get("messageId").and_then(Value::as_str);
        if own {
            if let Some(rfc) = rfc {
                let mut everyone = list(&mail, "to");
                everyone.extend(list(&mail, "cc"));
                everyone.extend(list(&mail, "bcc"));
                if !sent || everyone.iter().any(|a| address_key(a) == own_self) {
                    let twin = one(
                        db,
                        "SELECT conversation_message_id FROM email_mailbox_mail WHERE sub_account_id = $1 AND account_id = $2 AND mailbox_id = $3 AND rfc_message_id = $4 AND conversation_message_id IS NOT NULL LIMIT 1",
                        params![place.sub_account_id.as_str(), place.account_id.as_str(), box_id.as_str(), rfc],
                    )
                    .await?;
                    if let Some(twin) = twin {
                        taken(twin.str("conversation_message_id"), false, None, None).await?;
                        linked += 1;
                        continue;
                    }
                }
            }
        }
        let mut parties: Vec<String> = if own {
            let mut everyone = list(&mail, "to");
            everyone.extend(list(&mail, "cc"));
            everyone.extend(list(&mail, "bcc"));
            everyone.into_iter().filter(|a| address_key(a) != own_self).collect()
        } else {
            vec![s(&mail, "from").to_owned()]
        };
        parties.retain(|a| if own { !business.holds(a) } else { !business.shares(a) });
        let from_team = !own && business.holds(s(&mail, "from"));
        let automated = mail.get("automated") == Some(&Value::Bool(true));
        if parties.is_empty() || (from_team && automated) || (!own && sent_by_us(db, place, rfc).await?) {
            skipped += 1;
            taken(None, false, None, None).await?;
            continue;
        }
        let writer = (!own).then(|| address_key(s(&mail, "from"))).filter(|a| a.len() <= 320);
        let history = asked_for || at(s(&mail, "at")) < first_connected;
        let mut input = Map::new();
        input.insert("channel".into(), json!("email"));
        input.insert("mailboxId".into(), json!(box_id));
        input.insert("mailboxAddress".into(), json!(reference.address));
        input.insert("direction".into(), json!(if own { "outbound" } else { "inbound" }));
        input.insert("from".into(), mail.get("from").cloned().unwrap_or(Value::Null));
        input.insert("to".into(), mail.get("to").cloned().unwrap_or(json!([])));
        if !list(&mail, "cc").is_empty() {
            input.insert("cc".into(), mail.get("cc").cloned().unwrap_or(Value::Null));
        }
        if !list(&mail, "bcc").is_empty() {
            input.insert("bcc".into(), mail.get("bcc").cloned().unwrap_or(Value::Null));
        }
        input.insert("subject".into(), mail.get("subject").cloned().unwrap_or(Value::Null));
        if let Some(html) = mail.get("html").and_then(Value::as_str).filter(|h| !h.is_empty()) {
            input.insert("html".into(), json!(html));
        }
        input.insert("body".into(), mail.get("text").cloned().unwrap_or(Value::Null));
        let external_id = format!("mailbox:{}:{}:{}", s(&mailbox, "owner_id"), reference.address, mail_id);
        input.insert("externalId".into(), json!(external_id));
        input.insert("at".into(), mail.get("at").cloned().unwrap_or(Value::Null));
        if history {
            input.insert("history".into(), json!(true));
        }
        if automated {
            input.insert("automated".into(), json!(true));
        }
        if !own && !history && s(&mailbox, "visibility") == "shared" && mail.get("personal") == Some(&Value::Bool(true)) {
            input.insert("newSenders".into(), json!(true));
        }
        if let Some(name) = mail.get("fromName").and_then(Value::as_str).filter(|_| !own).and_then(heard_name) {
            input.insert("name".into(), json!(name));
        }
        if from_team {
            input.insert("fromTeam".into(), json!(true));
        }
        let files = match mail.get("files").and_then(Value::as_str) {
            Some(at) if !history && any_contact(ctx, &parties).await? => {
                service.files(credential_ref, at).await?.unwrap_or_else(|| vec![MailFile { name: String::new(), content_type: String::new(), size: 0, content: None }])
            }
            _ => Vec::new(),
        };
        let stored = if files.is_empty() { None } else { Some(staged(place, &external_id, files)?) };
        if let Some((reference, _)) = &stored {
            input.insert("storedAttachments".into(), json!(reference));
        }
        match call_tool(ctx, "conversations.inbound.add", Value::Object(input), Some(mail_id.clone())).await? {
            CallResult::Ok { data, .. } => {
                added += 1;
                let id = data.get("id").and_then(Value::as_str).map(str::to_owned);
                if id.is_some() {
                    message_id = id.clone();
                }
                taken(id, false, None, None).await?;
            }
            CallResult::Err(error) if error.code == ErrorCode::NotFound || error.code == ErrorCode::UnknownTool => {
                skipped += 1;
                taken(None, false, None, writer).await?;
            }
            CallResult::Err(error) if error.code == ErrorCode::InvalidInput => {
                refused += 1;
                taken(None, false, Some(error.message.clone()), writer).await?;
            }
            CallResult::Err(error) => return Err(pass_up(error)),
        }
    }
    let more = pulled.get("more") == Some(&Value::Bool(true));
    let backlog = pulled.get("backlog").and_then(Value::as_f64).unwrap_or(1.0);
    db.query(
        "UPDATE email_mailboxes SET sync_cursor = $4, last_sync_at = $5, sync_deferred_at = NULL, sync_backlog = $6 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::from(box_id.as_str()),
            Param::from(pulled.get("cursor").and_then(Value::as_str).map(str::to_owned)),
            Param::from(iso_ms(now)),
            Param::from(if more { backlog.max(1.0) } else { 0.0 }),
        ],
    )
    .await?;
    if !mailbox["sync_deferred_at"].is_null() {
        ctx.activity.event(BusinessEventInput::new("mailboxes.sync.recovered", json_object(&json!({ "mailboxId": box_id }))));
    }
    if added + skipped + linked + refused > 0 {
        ctx.activity.event(BusinessEventInput::new("mailboxes.synced", json_object(&json!({ "mailboxId": box_id, "added": added, "skipped": skipped, "refused": refused }))));
    }
    if !ctx.activity.recorded() {
        ctx.activity.keep();
    }
    Ok(MailboxSynced { applied: added > 0, message_id })
}

pub fn mailbox_sight(viewer: Option<String>) -> Where {
    Arc::new(move |param: &mut dyn FnMut(Value) -> String| {
        let own = match &viewer {
            None => String::new(),
            Some(viewer) => format!(" OR mb.owner_id = {}::uuid", param(json!(viewer))),
        };
        format!(
            "(m.mailbox_id IS NULL OR m.author_kind IS NOT NULL OR m.mailbox_id IN (SELECT mb.id FROM email_mailboxes mb WHERE mb.sub_account_id = m.sub_account_id AND mb.account_id = m.account_id
       AND (mb.visibility = 'shared' OR (mb.status = 'disconnected' AND NOT mb.owner_left){own})))"
        )
    })
}
