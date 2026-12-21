// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use madops_base::context::{BusinessEventInput, CallResult, Ctx};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode};
use madops_base::event_jobs::event_job_input;
use madops_base::ids::new_id;
use madops_base::json::iso_ms;
use madops_base::kit::db::{ConnectionGate, NewProviderConnection, add_provider_connection, revoke_provider_connection};
use madops_base::params;
use madops_base::record::access::is_admin;
use madops_base::record::state::{RecordUndoTarget, Restored, UndoItem};
use madops_base::record::{EXAMPLE_ID, Place, UNDO_TOOL, db_of, forbidden, invalid, json_object, kept, not_found, one, place_of, record_tool, rows};
use madops_base::seams::engine::{ReleaseLater, release_later};
use madops_base::seams::relay::handle_of;
use madops_base::shared::email::normalise_email;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, UndoRule, handler};
use madops_base::typed_secrets::not_a_guess;
use madops_base::visibility::RecordVisibility;
use madops_base::z;
use regex::Regex;
use serde_json::{Value, json};

use crate::attention::{mailbox_needs_reconnect, mailbox_reconnected};
use crate::common::{call_tool, pass_up, user_of};
use crate::objects::{MAILBOX, load_row, log_change_json, restore_row, undo_target};
use crate::providers::email;
use crate::schemas::{id, mailbox};

static CONNECTIONS: LazyLock<ConnectionGate> =
    LazyLock::new(|| ConnectionGate { add: "public.email_mailbox_connection_add".into(), change: "public.email_mailbox_connection_change".into() });
const DISCONNECTED: &str = "mailboxes.disconnected";
const SIGN_IN_AGAIN: &str = "Its connection was undone, which gave its sign-in back: sign in again.";
static CAPITAL: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[A-Z]").expect("a fixed pattern"));

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn opt<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

async fn sends_only(row: &Value) -> bool {
    let Some(reference) = opt(row, "credential_ref").filter(|_| s(row, "status") != "disconnected") else { return false };
    match email().mailboxes() {
        Some(service) => service.send_only(reference).await.unwrap_or(false),
        None => false,
    }
}

async fn mailbox_out(row: &Value) -> Value {
    json!({
        "id": row.get("id"),
        "ownerId": row.get("owner_id"),
        "provider": row.get("provider"),
        "address": row.get("address"),
        "visibility": row.get("visibility"),
        "status": row.get("status"),
        "statusReason": row.get("status_reason").cloned().unwrap_or(Value::Null),
        "connectedAt": row.get("connected_at"),
        "disconnectedAt": row.get("disconnected_at").cloned().unwrap_or(Value::Null),
        "sendOnly": sends_only(row).await,
    })
}

async fn watch(db: &Db, reference: &str) -> Result<(), Error> {
    let Some(service) = email().mailboxes() else { return Ok(()) };
    let Some(name) = service.name().await else { return Ok(()) };
    let Some(secret) = service.signing_secret(reference).await else { return Ok(()) };
    if email().find_connection(&name, reference).await?.is_some() {
        return Ok(());
    }
    add_provider_connection(db, &NewProviderConnection { id: None, provider: name, reference: reference.to_owned(), secrets: vec![secret?] }, Some(&CONNECTIONS)).await?;
    Ok(())
}

pub async fn release_credentials(ctx: &Ctx, db: &Db, reference: Option<&str>) -> Result<(), Error> {
    let Some(reference) = reference.filter(|r| !r.is_empty()) else { return Ok(()) };
    revoke_notices(db, Some(reference)).await?;
    give_back(ctx, db, reference).await
}

async fn give_back(ctx: &Ctx, db: &Db, reference: &str) -> Result<(), Error> {
    let Some(service) = email().mailboxes() else { return Ok(()) };
    let handle = handle_of(Some(reference));
    match service.release(reference).await {
        None | Some(Ok(())) => Ok(()),
        Some(Err(error)) => match handle {
            None => Err(error),
            Some(handle) => release_later(db, &ReleaseLater { handle, name: None, tries: None, now: ctx.now(), after_ms: None }).await,
        },
    }
}

async fn finish_disconnect(ctx: &Ctx, db: &Db, place: &Place, id: &str, reference: &str) -> Result<(), Error> {
    give_back(ctx, db, reference).await?;
    let cleared = db
        .execute(
            "UPDATE email_mailboxes SET credential_ref = NULL WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND credential_ref = $4",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), id, reference],
        )
        .await?;
    if cleared > 0 {
        mailbox_event(ctx, "mailboxes.released", id);
    }
    Ok(())
}

async fn finish_gmail_disconnects(ctx: &Ctx, db: &Db, place: &Place, owner: &str) -> Result<(), Error> {
    let pending = rows(
        db,
        "SELECT id, credential_ref FROM email_mailboxes
     WHERE sub_account_id = $1 AND account_id = $2 AND owner_id = $3
       AND provider = 'gmail' AND status = 'disconnected' AND credential_ref IS NOT NULL
     ORDER BY id FOR UPDATE",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), owner],
    )
    .await?;
    for row in pending {
        let reference = row.string("credential_ref");
        if handle_of(Some(&reference)).is_none() {
            finish_disconnect(ctx, db, place, &row.string("id"), &reference).await?;
        }
    }
    Ok(())
}

async fn revoke_notices(db: &Db, reference: Option<&str>) -> Result<(), Error> {
    let Some(reference) = reference.filter(|r| !r.is_empty()) else { return Ok(()) };
    let name = match email().mailboxes() {
        Some(service) => service.name().await.filter(|n| !n.is_empty()),
        None => None,
    };
    let connection = match name {
        Some(name) => email().find_connection(&name, reference).await?,
        None => None,
    };
    if let Some(connection) = connection {
        revoke_provider_connection(db, &connection.id, Some(&CONNECTIONS)).await?;
    }
    Ok(())
}

async fn mailbox_row(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<Value>, Error> {
    Ok(load_row(db, place, &MAILBOX, id, lock).await?.map(|r| r.to_json()))
}

pub struct MailboxUndo;

#[async_trait]
impl RecordUndoTarget for MailboxUndo {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        undo_target(&MAILBOX).lock_version(db, place, record_id).await
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let now = mailbox_row(db, place, record_id, true).await?;
        let waits = state.get("status").and_then(Value::as_str) == Some("connected") && now.as_ref().is_some_and(|n| s(n, "status") != "connected");
        let state = if waits {
            let mut changed = state.clone();
            changed["status"] = json!("needs-reconnect");
            changed["status_reason"] = json!(SIGN_IN_AGAIN);
            changed
        } else {
            state.clone()
        };
        Ok(Restored { version: restore_row(db, place, &MAILBOX, record_id, &state).await?, ..Restored::default() })
    }

    async fn describe(&self, db: &Db, place: &Place, record_id: &str, visibility: &RecordVisibility) -> Result<Option<String>, Error> {
        undo_target(&MAILBOX).describe(db, place, record_id, visibility).await
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        let db = db_of(ctx)?;
        for item in items {
            let Some(row) = mailbox_row(db, place, &item.record_id, false).await? else { continue };
            let before = item.was.as_ref().and_then(|w| w.get("status")).and_then(Value::as_str);
            if before == Some(s(&row, "status")) {
                continue;
            }
            if before == Some("connected") {
                revoke_notices(db, opt(&row, "credential_ref")).await?;
                mailbox_event(ctx, DISCONNECTED, s(&row, "id"));
            }
            if s(&row, "status") == "needs-reconnect" {
                let reason = opt(&row, "status_reason").unwrap_or(SIGN_IN_AGAIN);
                mailbox_needs_reconnect(ctx, s(&row, "id"), s(&row, "address"), s(&row, "provider"), reason);
            }
        }
        Ok(())
    }
}

fn mailbox_event(ctx: &Ctx, kind: &str, id: &str) {
    let data = if kind == DISCONNECTED { json!({ "mailboxId": id, "attentionResolved": crate::attention::mailbox_key(id) }) } else { json!({ "mailboxId": id }) };
    let mut event = BusinessEventInput::new(kind, json_object(&data));
    event.record_kind = Some(MAILBOX.kind.into());
    event.record_id = Some(id.to_owned());
    ctx.activity.event(event);
}

fn knows_mailbox(ctx: &Ctx, row: &Value) -> bool {
    opt(row, "owner_id").map(str::to_owned) == user_of(ctx) || s(row, "visibility") == "shared"
}

async fn reachable(ctx: &Ctx, db: &Db, place: &Place, id: &str) -> Result<Value, Error> {
    match mailbox_row(db, place, id, false).await? {
        Some(row) if knows_mailbox(ctx, &row) => Ok(row),
        _ => Err(not_found().into()),
    }
}

pub async fn known_mailboxes(ctx: &Ctx, place: &Place, ids: &[String]) -> Result<HashSet<String>, Error> {
    let found = rows(
        db_of(ctx)?,
        "SELECT id, owner_id, visibility FROM email_mailboxes WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::array(ids)],
    )
    .await?;
    Ok(found.into_iter().map(|r| r.to_json()).filter(|r| knows_mailbox(ctx, r)).map(|r| s(&r, "id").to_owned()).collect())
}

async fn settle_synced_mail(ctx: &Ctx, db: &Db, place: &Place, mailbox_id: &str, choice: &str) -> Result<(i64, i64), Error> {
    let synced: Vec<Value> = rows(
        db,
        "SELECT conversation_message_id, ours FROM email_mailbox_mail WHERE sub_account_id = $1 AND account_id = $2 AND mailbox_id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), mailbox_id],
    )
    .await?
    .into_iter()
    .map(|r| r.to_json())
    .collect();
    let mut with_contacts: Vec<String> = Vec::new();
    for m in &synced {
        if let Some(id) = opt(m, "conversation_message_id") {
            if m.get("ours") != Some(&Value::Bool(true)) && !with_contacts.iter().any(|w| w == id) {
                with_contacts.push(id.to_owned());
            }
        }
    }
    let mut deleted = 0;
    if choice == "delete" && !with_contacts.is_empty() {
        match call_tool(ctx, "conversations.mailbox-mail.delete", json!({ "mailboxId": mailbox_id, "messageIds": with_contacts }), None).await? {
            CallResult::Ok { data, .. } => deleted += data.get("deleted").and_then(Value::as_i64).unwrap_or(0),
            CallResult::Err(error) if error.code == ErrorCode::UnknownTool => {}
            CallResult::Err(error) => return Err(pass_up(error)),
        }
    }
    db.query(
        "DELETE FROM email_mailbox_mail WHERE sub_account_id = $1 AND account_id = $2 AND mailbox_id = $3 AND (conversation_message_id IS NULL OR ($4 AND NOT ours))",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(mailbox_id), Param::from(choice == "delete")],
    )
    .await?;
    deleted += synced.iter().filter(|m| m.get("conversation_message_id").is_none_or(Value::is_null)).count() as i64;
    Ok((if choice == "keep" { with_contacts.len() as i64 } else { 0 }, deleted))
}

async fn connect(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let principal = &ctx.tenant.principal;
    if principal.kind != PrincipalKind::User || principal.on_behalf_of.is_some() {
        return Err(forbidden("A person must sign in to the mailbox provider themselves to connect a mailbox; an agent cannot do it for them.", None).into());
    }
    let Some(user_id) = user_of(&ctx) else { return Err(forbidden("Only a User connects a mailbox.", None).into()) };
    let provider = s(&input, "provider").to_owned();
    let credentials = input.get("credentials").cloned().unwrap_or(Value::Null);
    let server = credentials.get("host").is_some();
    if provider == "imap" && !server {
        return Err(invalid("credentials", "An IMAP mailbox needs its server details: host, port, username and password.").into());
    }
    if provider != "imap" && server {
        return Err(invalid("credentials", format!("Connect {} with the code its own sign-in returns.", if provider == "gmail" { "Gmail" } else { "Outlook" })).into());
    }
    let Some(service) = email().mailboxes() else {
        return Err(invalid("credentials", "Mailbox sign-in is not set up on this server, so the provider cannot check the sign-in.").into());
    };
    if provider == "gmail" && service.offers("release").await {
        finish_gmail_disconnects(&ctx, db, &place, &user_id).await?;
    }
    let signed_in = service.sign_in(&provider, &credentials, Some(&json!({ "accountId": place.account_id, "subAccountId": place.sub_account_id, "userId": user_id }))).await?;
    if signed_in.get("ok") != Some(&Value::Bool(true)) {
        let reason = s(&signed_in, "reason");
        let message = if CAPITAL.is_match(reason) { reason.to_owned() } else { format!("The {} refused the sign-in: {reason}", if provider == "imap" { "server" } else { "provider" }) };
        return Err(invalid("credentials", message).into());
    }
    let reference = s(&signed_in, "credentialRef").to_owned();
    match connect_signed_in(&ctx, db, &place, &user_id, &provider, s(&signed_in, "address"), &reference).await {
        Ok(connected) => {
            if let Some(direction) = signed_in.get("direction").filter(|d| d.is_object()) {
                ctx.activity.event(BusinessEventInput::new(
                    "email.mailbox.direction.recorded",
                    json_object(&json!({ "mailboxId": connected.get("id"), "version": direction.get("version"), "givenAt": direction.get("givenAt"), "by": user_id })),
                ));
            }
            Ok(connected)
        }
        Err(error) => {
            let _ = service.release(&reference).await;
            Err(error)
        }
    }
}

async fn connect_signed_in(ctx: &Ctx, db: &Db, place: &Place, user_id: &str, provider: &str, given_address: &str, reference: &str) -> Result<Value, Error> {
    let Some(address) = normalise_email(given_address) else { return Err(invalid("credentials", "The provider gave no email address for this mailbox.").into()) };
    let now = iso_ms(ctx.now());
    let known = one(
        db,
        "SELECT * FROM email_mailboxes WHERE sub_account_id = $1 AND account_id = $2 AND owner_id = $3 AND address = $4 ORDER BY (status <> 'disconnected') DESC, connected_at DESC LIMIT 1 FOR UPDATE",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), user_id, address.as_str()],
    )
    .await?
    .map(|r| r.to_json());
    if let Some(known) = known {
        db.query(
            "UPDATE email_mailboxes SET provider = $4, status = 'connected', status_reason = NULL, credential_ref = $5, connected_at = $6, disconnected_at = NULL,
               sync_cursor = CASE WHEN status = 'disconnected' THEN NULL ELSE sync_cursor END, sync_backlog = CASE WHEN status = 'disconnected' THEN 0 ELSE sync_backlog END,
               first_connected_at = CASE WHEN status = 'disconnected' THEN $6::timestamptz ELSE first_connected_at END, version = version + 1
             WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), s(&known, "id"), provider, reference, now.as_str()],
        )
        .await?;
        let after = mailbox_row(db, place, s(&known, "id"), false).await?.ok_or_else(|| Error::other("the mailbox went missing"))?;
        log_change_json(ctx, &MAILBOX, Some(&known), &after);
        watch(db, reference).await?;
        if opt(&known, "credential_ref") != Some(reference) && s(&known, "status") != "disconnected" {
            release_credentials(ctx, db, opt(&known, "credential_ref")).await?;
        }
        if s(&known, "status") != "connected" {
            mailbox_reconnected(ctx, s(&known, "id"));
        }
        return Ok(mailbox_out(&after).await);
    }
    let id = new_id();
    db.query(
        "INSERT INTO email_mailboxes (sub_account_id, account_id, id, owner_id, provider, address, credential_ref, connected_at, first_connected_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $8)",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str(), user_id, provider, address.as_str(), reference, now.as_str()],
    )
    .await?;
    let row = mailbox_row(db, place, &id, false).await?.ok_or_else(|| Error::other("the new mailbox is missing"))?;
    log_change_json(ctx, &MAILBOX, None, &row);
    watch(db, reference).await?;
    Ok(mailbox_out(&row).await)
}

async fn sign_in_link(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let none = json!({ "available": false, "url": null, "sendOnly": false, "clientId": null, "googleAppName": null });
    let user_id = user_of(&ctx);
    let service = email().mailboxes();
    let (Some(user_id), Some(service), PrincipalKind::User) = (user_id, service, ctx.tenant.principal.kind) else { return Ok(none) };
    if !service.offers("signInLink").await {
        return Ok(none);
    }
    let host = one(db_of(&ctx)?, "SELECT current_setting('mados.request_host', true) AS host", &[]).await?.and_then(|r| r.str("host")).filter(|h| !h.is_empty());
    let provider = s(&input, "provider");
    let origin = host.map(|h| format!("https://{h}"));
    let link = match service.sign_in_link(provider, &json!({ "accountId": place.account_id, "subAccountId": place.sub_account_id, "userId": user_id }), origin.as_deref()).await {
        None => Value::Null,
        Some(link) => link?,
    };
    if input.get("googleWorkspace") == Some(&Value::Bool(true)) {
        return Ok(none);
    }
    if link.is_null() {
        return Ok(none);
    }
    let client_id = link.get("clientId").cloned().filter(|c| !c.is_null()).unwrap_or(Value::Null);
    let app_name = if provider == "gmail" && !client_id.is_null() { link.get("appName").cloned().filter(|a| !a.is_null()).unwrap_or(Value::Null) } else { Value::Null };
    Ok(json!({ "available": true, "url": link.get("url"), "sendOnly": link.get("sendOnly"), "clientId": client_id, "googleAppName": app_name }))
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = mailbox_row(db, &place, s(&input, "id"), true).await?.ok_or_else(not_found)?;
    if opt(&before, "owner_id").map(str::to_owned) != user_of(&ctx) {
        return Err(forbidden("Only the mailbox's owner can share it or make it private.", None).into());
    }
    let visibility = opt(&input, "visibility").unwrap_or(s(&before, "visibility")).to_owned();
    if visibility == s(&before, "visibility") {
        ctx.activity.keep();
        return Ok(mailbox_out(&before).await);
    }
    db.query(
        "UPDATE email_mailboxes SET visibility = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), s(&before, "id"), visibility.as_str()],
    )
    .await?;
    let after = mailbox_row(db, &place, s(&before, "id"), false).await?.ok_or_else(|| Error::other("the mailbox went missing"))?;
    log_change_json(&ctx, &MAILBOX, Some(&before), &after);
    Ok(mailbox_out(&after).await)
}

async fn list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let found = rows(
        db,
        "SELECT * FROM email_mailboxes WHERE sub_account_id = $1 AND account_id = $2 AND (owner_id = $3 OR (visibility = 'shared' AND status <> 'disconnected'))
         ORDER BY connected_at, id",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(user_of(&ctx))],
    )
    .await?;
    let mut out = Vec::new();
    for row in found {
        out.push(mailbox_out(&row.to_json()).await);
    }
    Ok(json!({ "mailboxes": out }))
}

async fn sync_status(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = reachable(&ctx, db, &place, s(&input, "id")).await?;
    let status = s(&row, "status");
    let state = if status == "disconnected" {
        "stopped"
    } else if status == "needs-reconnect" {
        "needs-reconnect"
    } else if sends_only(&row).await {
        "send-only"
    } else if !row.get("sync_deferred_at").is_none_or(Value::is_null) {
        "behind"
    } else if row.get("last_sync_at").is_none_or(Value::is_null) {
        "syncing"
    } else {
        "up-to-date"
    };
    let synced = status == "connected" && state != "send-only";
    let waiting = match (synced, opt(&row, "credential_ref"), email().mailboxes()) {
        (true, Some(reference), Some(service)) => service.backlog(reference).await.unwrap_or(0.0),
        _ => 0.0,
    };
    let backlog = if synced { row.get("sync_backlog").and_then(Value::as_f64).unwrap_or(0.0) + waiting } else { 0.0 };
    Ok(json!({
        "mailboxId": row.get("id"),
        "state": if state == "up-to-date" && backlog > 0.0 { "syncing" } else { state },
        "lastSyncAt": row.get("last_sync_at").cloned().unwrap_or(Value::Null),
        "backlog": madops_base::json::num(backlog),
    }))
}

async fn disconnect(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = mailbox_row(db, &place, s(&input, "id"), true).await?.ok_or_else(not_found)?;
    if opt(&before, "owner_id").map(str::to_owned) != user_of(&ctx) && !is_admin(&ctx, &place, Some("email")).await? {
        return Err(forbidden("Only the mailbox's owner or an Admin can disconnect it.", None).into());
    }
    let choice = s(&input, "syncedMail").to_owned();
    if s(&before, "status") == "disconnected" {
        let mut out = mailbox_out(&before).await;
        out["kept"] = json!(0);
        out["deleted"] = json!(0);
        return Ok(kept(&ctx, out));
    }
    let reason = if choice == "delete" { "Disconnected; synced mail deleted." } else { "Disconnected; synced mail with Contacts kept." };
    db.query(
        "UPDATE email_mailboxes SET status = 'disconnected', status_reason = $4, disconnected_at = $5, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), s(&before, "id"), reason, iso_ms(ctx.now()).as_str()],
    )
    .await?;
    let after = mailbox_row(db, &place, s(&before, "id"), false).await?.ok_or_else(|| Error::other("the mailbox went missing"))?;
    log_change_json(&ctx, &MAILBOX, Some(&before), &after);
    revoke_notices(db, opt(&before, "credential_ref")).await?;
    mailbox_event(&ctx, DISCONNECTED, s(&before, "id"));
    let (kept_count, deleted) = settle_synced_mail(&ctx, db, &place, s(&before, "id"), &choice).await?;
    let mut out = mailbox_out(&after).await;
    out["kept"] = json!(kept_count);
    out["deleted"] = json!(deleted);
    Ok(out)
}

async fn release(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = match opt(&input, "recordId") {
        None => None,
        Some(id) => mailbox_row(db, &place, id, true).await?,
    };
    let Some(row) = row.filter(|r| s(r, "status") != "connected") else { return Ok(kept(&ctx, json!({ "released": false }))) };
    let Some(reference) = opt(&row, "credential_ref") else { return Ok(kept(&ctx, json!({ "released": false }))) };
    if handle_of(Some(reference)).is_some() || (s(&row, "provider") == "gmail" && s(&row, "status") == "disconnected") {
        finish_disconnect(&ctx, db, &place, s(&row, "id"), reference).await?;
    } else {
        give_back(&ctx, db, reference).await?;
    }
    let out = json!({ "released": true });
    Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
}

pub fn mailbox_tools() -> Vec<Tool> {
    let credentials = z::union(vec![
        z::object([("code", z::string().min(1)), ("state", z::string().min(1).max(2000).optional())]),
        z::object([
            ("host", z::string()),
            ("port", z::number().int()),
            ("username", z::string()),
            ("password", not_a_guess(z::string())),
            ("smtpHost", z::string().optional()),
            ("smtpPort", z::number().int().optional()),
        ]),
    ]);
    let send = || Permission { module: "conversations", action: RoleAction::Send };
    let view = || Permission { module: "conversations", action: RoleAction::View };
    let mut remade = BTreeMap::new();
    remade.insert("status".to_owned(), Some("needs-reconnect".to_owned()));
    remade.insert("statusReason".to_owned(), Some(SIGN_IN_AGAIN.to_owned()));
    let connect_tool = record_tool(Tool {
        name: "mailboxes.connect",
        title: "Connect your mailbox",
        description: "Connects the caller's own Gmail, Outlook or IMAP mailbox: Gmail and Outlook with the code their own sign-in returns (and the state, when mailboxes.sign-in-link gave the link), IMAP with the server's details. It starts private. A person must sign in themselves: agents are refused.",
        input: z::object([("provider", z::enumeration(&["gmail", "outlook", "imap"])), ("credentials", credentials)]),
        output: mailbox(),
        tables: vec!["email_mailboxes"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::Tool { tool: UNDO_TOOL, restores_paused: None, remade_as: Some(remade) },
        permission: send(),
        examples: vec![json!({ "provider": "gmail", "credentials": { "code": "sign-in-code" } })],
        handler: handler(connect),
        ..Tool::default()
    });
    let link_tool = record_tool(Tool {
        name: "mailboxes.sign-in-link",
        title: "Get a mailbox provider's sign-in link",
        description: "The link the caller opens to sign in to their own Gmail or Outlook mailbox, where this server offers one: made for this Sub-account, this User and the page that asked, and handing the code and its state back to that page; mailboxes.connect takes them as credentials { code, state }. sendOnly says a mailbox connected through it only sends: mail arriving in it is never read here, so replies stay in the mailbox. clientId is the OAuth client ID the provider's page names, by which an organisation's admin approves the app (Google Workspace: Admin console, Security, API controls, Manage App Access, Trusted); null where the link is not the provider's own page with this server's app. googleAppName is the name Google's consent screen and Admin console show that app by (this server's setting, MADOS_GOOGLE_APP_NAME), which may differ from the Brand's; null beside a null clientId and for Outlook. available is false, with no link, where this server offers none for the provider.",
        input: z::object([("provider", z::enumeration(&["gmail", "outlook"])), ("googleWorkspace", z::boolean().optional())]),
        output: z::object([("available", z::boolean()), ("url", z::string().nullable()), ("sendOnly", z::boolean()), ("clientId", z::string().nullable()), ("googleAppName", z::string().nullable())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: send(),
        examples: vec![json!({ "provider": "gmail" })],
        handler: handler(sign_in_link),
        ..Tool::default()
    });
    let update_tool = record_tool(Tool {
        name: "mailboxes.update",
        title: "Share or keep private a mailbox",
        description: "Makes a mailbox shared, so the Sub-account's staff see its conversations with Contacts by their Role, or private again. Only the mailbox's owner may.",
        input: z::object([("id", id()), ("visibility", z::enumeration(&["private", "shared"]).optional())]),
        output: mailbox(),
        tables: vec!["email_mailboxes"],
        action_class: ActionClass::Reversible,
        permission: send(),
        examples: vec![json!({ "id": EXAMPLE_ID, "visibility": "shared" })],
        handler: handler(update),
        ..Tool::default()
    });
    let list_tool = record_tool(Tool {
        name: "mailboxes.list",
        title: "List mailboxes",
        description: "Lists the caller's own connected mailboxes and the Sub-account's shared ones. sendOnly says a mailbox only sends (signed in through a relay): mail arriving in it is never read here, so replies stay in the mailbox.",
        input: z::object([]),
        output: z::object([("mailboxes", z::array(mailbox()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: view(),
        examples: vec![json!({})],
        handler: handler(list),
        ..Tool::default()
    });
    let status_tool = record_tool(Tool {
        name: "mailboxes.sync-status",
        title: "Read a mailbox's sync state",
        description: "Reads whether a mailbox is syncing, up to date, behind, waiting to be reconnected or stopped, when it last synced, and how many messages wait. A mailbox that only sends (signed in through a relay) is never synced: its state is send-only, and replies stay in the mailbox.",
        input: z::object([("id", id())]),
        output: z::object([
            ("mailboxId", id()),
            ("state", z::enumeration(&["syncing", "up-to-date", "behind", "needs-reconnect", "stopped", "send-only"])),
            ("lastSyncAt", z::bounded_instant().nullable()),
            ("backlog", z::number().int().nonnegative()),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: view(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(sync_status),
        ..Tool::default()
    });
    let disconnect_tool = record_tool(Tool {
        name: "mailboxes.disconnect",
        title: "Disconnect a mailbox",
        description: "Disconnects a mailbox, by its owner or an Admin: the mail-sync service drops its sign-in and stops syncing, so it cannot be undone; sign in again to reconnect. Email sent from our inbox always stays. Synced mail in a thread with a Contact is kept (the default; it then shows to staff by their Role) or deleted; other synced mail is deleted. An agent choosing delete needs a person's approval.",
        input: z::object([("id", id()), ("syncedMail", z::enumeration(&["keep", "delete"]).default(json!("keep")))]),
        output: mailbox().extend([("kept", z::number().int().nonnegative()), ("deleted", z::number().int().nonnegative())]),
        tables: vec!["email_mailboxes", "email_mailbox_mail"],
        action_class: ActionClass::Irreversible,
        permission: send(),
        sensitive: Some(Sensitivity { applies_to: Some(Arc::new(|input: &Value| input.get("syncedMail").and_then(Value::as_str) == Some("delete"))), ..Sensitivity::always(SensitiveKind::Permanent) }),
        includes: vec!["conversations.mailbox-mail.delete"],
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(disconnect),
        ..Tool::default()
    });
    let release_tool = record_tool(Tool {
        name: "mailboxes.release",
        title: "Release a disconnected mailbox's sign-in",
        description: "The platform's own job: once a mailbox is disconnected, the mail-sync service drops its sign-in and stops syncing it.",
        input: event_job_input(),
        output: z::object([("released", z::boolean())]),
        tables: vec!["email_mailboxes"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A released sign-in is gone; the person signs in again to reconnect."),
        principals: vec![PrincipalKind::System],
        permission: send(),
        on_events: vec![DISCONNECTED],
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": DISCONNECTED, "recordKind": MAILBOX.kind, "recordId": EXAMPLE_ID })],
        handler: handler(release),
        ..Tool::default()
    });
    vec![connect_tool, link_tool, update_tool, list_tool, status_tool, disconnect_tool, release_tool]
}
