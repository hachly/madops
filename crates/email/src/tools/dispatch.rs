// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use base64::{Engine, engine::general_purpose::STANDARD};
use madops_base::context::{BusinessEventInput, CallResult, Ctx};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode};
use madops_base::json::iso_ms;
use madops_base::kit::{UsageWhere, hide_secrets, record_usage};
use madops_base::params;
use madops_base::record::{EXAMPLE_ID, Place, db_of, json_object, one, place_of, record_tool};
use madops_base::seams::engine::{SENDER_REFUSED, dispatch_prepared, dispatch_ref, dispatch_settlement};
use madops_base::shared::email::normalise_email;
use madops_base::shared::hidden_addresses::{CopyRole, copy_stopped};
use madops_base::shared::js;
use madops_base::shared::still_due::{STILL_DUE_TOOLS, StillDue, still_due_stop};
use madops_base::shared::wall_clock::{OpenHours, is_time_zone, shut_until};
use madops_base::shared::wallet_refusal::{is_wallet_refusal, is_wallet_stop, wallet_not_sent, wallet_stop};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::common::{call_tool, pass_up, take_email_message};
use crate::objects::{EMAIL, load_row, log_change_json};
use crate::schemas::BLOCK_REASONS;
use crate::sync::{MailboxRef, mailbox_waits};
use crate::tools::domains::{can_send, domain_by_name};
use crate::tools::sending::{CANCELLED_DETAIL, EMAIL_ITEM, consent_why, dispatch_channel, email_charge, email_consent, recipients_of, send_gate, GateInput};

const BULK_SENDING: &str = "records.bulk.sending";
const MESSAGE_GET: &str = "conversations.messages.get";
const SEND_WINDOW_CHECK: &str = "conversations.send-window.check";
const OUTSIDE_HOURS: &str = "Held: outside the hours its send goes in; it goes at their next opening.";
const TAKEN_BACK: &str = "This mailbox's sign-in was taken back, so nothing can be sent from it; sign in again to reconnect it.";

fn gate_reason(code: Option<&str>) -> &'static str {
    match code {
        None | Some(SENDER_REFUSED) => "",
        Some("withdrawn") => "unsubscribed",
        Some(c) if is_wallet_refusal(Some(c)) => wallet_stop(c),
        Some(_) => "consent",
    }
}

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn list(v: &Value, key: &str) -> Vec<String> {
    v.get(key).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default()
}

fn copy_consent_stop(email: &Value, input: &Value) -> Option<String> {
    let named = input.get("destination").and_then(|d| d.get("email")).and_then(Value::as_str)?;
    let code = input.get("code").and_then(Value::as_str)?;
    if code == "consent-unchecked" || is_wallet_refusal(Some(code)) {
        return None;
    }
    let address = normalise_email(named).unwrap_or_else(|| named.to_owned());
    let same = |a: &String| normalise_email(a).unwrap_or_else(|| a.clone()) == address;
    if list(email, "to_addresses").iter().any(same) {
        return None;
    }
    let role = if list(email, "cc_addresses").iter().any(same) {
        CopyRole::Cc
    } else if list(email, "bcc_addresses").iter().any(same) {
        CopyRole::Bcc
    } else {
        return None;
    };
    Some(copy_stopped(&address, &consent_why(Some(code)), role))
}

async fn sign_in_taken_back(ctx: &Ctx, db: &Db, place: &Place, mailbox_id: &str) -> Result<(), Error> {
    let found = one(
        db,
        "SELECT id, address, provider FROM email_mailboxes WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND status = 'connected' FOR UPDATE",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), mailbox_id],
    )
    .await?;
    if let Some(found) = found {
        mailbox_waits(ctx, db, place, &MailboxRef { id: found.string("id"), address: found.string("address"), provider: found.string("provider") }, TAKEN_BACK).await?;
    }
    Ok(())
}

fn gone(reason: String) -> Value {
    json!({ "dispatch": { "gone": { "reason": reason } } })
}

fn stopped(status: &str, reason: String) -> Value {
    json!({ "dispatch": { "stop": { "status": status, "reason": reason } } })
}

fn later(at: String, reason: &str) -> Value {
    json!({ "dispatch": { "later": { "at": at, "reason": reason } } })
}

async fn prepare(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some(email) = load_row(db, &place, &EMAIL, s(&input, "id"), false).await?.map(|r| r.to_json()) else {
        return Ok(gone("The email is gone.".into()));
    };
    let status = s(&email, "status");
    if status != "queued" && status != "held" {
        return Ok(gone(format!("The email is {status}.")));
    }
    let to_all = list(&email, "to_addresses");
    let Some(to) = to_all.first().cloned() else { return Ok(stopped("failed", "Not sent: the email names no one to send it to.".into())) };
    let still: Option<StillDue> = email.get("still_due").filter(|v| !v.is_null()).and_then(|v| serde_json::from_value(v.clone()).ok());
    let ctx_ask = ctx.clone();
    let thrown: Arc<Mutex<Option<Error>>> = Arc::default();
    let caught = thrown.clone();
    let not_due = still_due_stop(still.as_ref(), |tool, ask| async move {
        match call_tool(&ctx_ask, &tool, Value::Object(ask), None).await {
            Ok(CallResult::Ok { data, .. }) => Ok(data),
            Ok(CallResult::Err(error)) => Err(error.message),
            Err(error) => {
                let message = error.to_string();
                *caught.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(error);
                Err(message)
            }
        }
    })
    .await;
    if let Some(error) = thrown.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() {
        return Err(error);
    }
    if let Some(reason) = not_due {
        return Ok(stopped("cancelled", reason));
    }
    if let (Some(job_id), Some(contact_id)) = (email.get("bulk_job_id").and_then(Value::as_str), email.get("contact_id").and_then(Value::as_str)) {
        if let Some(job) = call_tool(&ctx, BULK_SENDING, json!({ "jobId": job_id, "recordId": contact_id }), None).await?.answered_or(&[ErrorCode::NotFound])? {
            if job.get("status").and_then(Value::as_str) == Some("cancelled") {
                let message = call_tool(&ctx, MESSAGE_GET, json!({ "id": email.get("message_id") }), None).await?.answered_or(&[ErrorCode::NotFound])?;
                let sent_again = message.is_some_and(|m| m["statusHistory"].as_array().is_some_and(|h| h.iter().any(|x| x["status"] == "blocked")));
                if !sent_again {
                    return Ok(stopped("cancelled", CANCELLED_DETAIL.into()));
                }
            }
            if let (Some(hours), Some(zone)) = (job.get("hours").filter(|h| h.is_object()), job.get("zone").and_then(Value::as_str)) {
                if is_time_zone(zone) {
                    let days: HashSet<i64> = hours.get("days").and_then(Value::as_array).map(|d| d.iter().filter_map(Value::as_i64).collect()).unwrap_or_default();
                    let window = OpenHours { opens: s(hours, "opens"), closes: s(hours, "closes") };
                    if let Some(opens) = shut_until(Some(window), &HashSet::new(), zone, ctx.now(), Some(&days)) {
                        return Ok(later(iso_ms(opens), OUTSIDE_HOURS));
                    }
                }
            } else if status == "held" && s(&email, "purpose") == "marketing" {
                let ask = json!({ "purpose": "marketing", "contactId": contact_id, "at": iso_ms(ctx.now()), "uncapped": true });
                if let Some(data) = call_tool(&ctx, SEND_WINDOW_CHECK, ask, None).await?.answered()?
                    && let Some(opens) = data["until"].as_str()
                {
                    return Ok(later(opens.to_owned(), OUTSIDE_HOURS));
                }
            }
        }
    }
    let from_address = s(&email, "from_address").to_owned();
    let via = s(&email, "via").to_owned();
    let own = via != "mailbox"
        && one(db, "SELECT 1 FROM email_senders WHERE sub_account_id = $1 AND account_id = $2 AND address = $3 LIMIT 1", params![place.sub_account_id.as_str(), place.account_id.as_str(), from_address.as_str()])
            .await?
            .is_some();
    let domain = if own {
        let at = from_address.rfind('@').map_or(0, |i| i + 1);
        domain_by_name(db, &place, &from_address[at..]).await?
    } else {
        None
    };
    if own && !can_send(domain.as_ref()) {
        let reason = domain.as_ref().and_then(|d| d.str("status_reason")).unwrap_or_else(|| "its sending domain was removed".into());
        return Ok(stopped("failed", format!("Not sent: {from_address} is not a verified sender address now: {reason}")));
    }
    let purpose = s(&email, "purpose").to_owned();
    if email.get("test") != Some(&Value::Bool(true)) {
        let cc = list(&email, "cc_addresses");
        let bcc = list(&email, "bcc_addresses");
        let gate = send_gate(
            &ctx,
            db,
            &place,
            GateInput { to: &to_all, cc: &cc, bcc: &bcc, contact_id: email.get("contact_id").and_then(Value::as_str), purpose: &purpose, topic: email.get("topic").and_then(Value::as_str), leaving: true, trashed: false },
        )
        .await?;
        if let Some(stop) = gate.stop {
            return Ok(stopped(&format!("{}:{}", stop.status, stop.reason), stop.detail));
        }
        if let Some(d) = &domain {
            if via == "ours" && purpose == "marketing" && !d.value("marketing_paused_at").is_null() {
                let detail = format!("Held: marketing email from {} is paused for sending health. {}", d.string("domain"), d.str("paused_reason").unwrap_or_default());
                return Ok(stopped("held:health-paused", js::trim(&detail).to_owned()));
            }
        }
    }
    let html = email.get("send_html").and_then(Value::as_str).or_else(|| email.get("html").and_then(Value::as_str)).map(str::to_owned);
    let text = email.get("send_text").and_then(Value::as_str).or_else(|| email.get("text").and_then(Value::as_str)).map(str::to_owned);
    let mailbox = match (via.as_str(), email.get("mailbox_id").and_then(Value::as_str).filter(|m| !m.is_empty())) {
        ("mailbox", Some(mailbox_id)) => one(
            db,
            "SELECT status, credential_ref FROM email_mailboxes WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), mailbox_id],
        )
        .await?
        .map(|r| r.to_json()),
        _ => None,
    };
    let credential = mailbox.as_ref().and_then(|m| m.get("credential_ref")).and_then(Value::as_str).filter(|c| !c.is_empty()).map(str::to_owned);
    if via == "mailbox" && (mailbox.as_ref().map(|m| s(m, "status")) != Some("connected") || credential.is_none()) {
        return Ok(stopped("failed", "Not sent: the mailbox it goes through needs to reconnect. Sign in to it again, then send it again.".into()));
    }
    let mut send = Map::new();
    send.insert("channel".into(), json!(dispatch_channel(&via, email.get("own_provider").and_then(Value::as_str))));
    send.insert("to".into(), json!(to));
    send.insert("from".into(), json!(from_address));
    send.insert("body".into(), json!(text.unwrap_or_default()));
    send.insert("subject".into(), email.get("subject").cloned().unwrap_or(Value::Null));
    if let Some(credential) = &credential {
        send.insert("account".into(), json!(credential));
    }
    if let Some(thread) = email.get("reply_thread").filter(|t| t.is_object()) {
        send.insert("answers".into(), thread.clone());
    }
    if let Some(own_id) = email.get("own_provider_id").and_then(Value::as_str).filter(|o| !o.is_empty()) {
        send.insert("account".into(), json!(own_id));
    }
    if let Some(name) = email.get("from_name").and_then(Value::as_str).filter(|n| !n.is_empty()) {
        send.insert("fromName".into(), json!(name));
    }
    if let Some(html) = html.filter(|h| !h.is_empty()) {
        send.insert("html".into(), json!(html));
    }
    let cc = list(&email, "cc_addresses");
    if !cc.is_empty() {
        send.insert("cc".into(), json!(cc));
    }
    let bcc = list(&email, "bcc_addresses");
    if !bcc.is_empty() {
        send.insert("bcc".into(), json!(bcc));
    }
    if let Some(reply_to) = email.get("reply_to").and_then(Value::as_str).filter(|r| !r.is_empty()) {
        send.insert("replyTo".into(), json!(reply_to));
    }
    if let Some(headers) = email.get("headers").and_then(Value::as_object).filter(|h| !h.is_empty()) {
        send.insert("headers".into(), Value::Object(headers.clone()));
    }
    if let Some(media) = email.get("attachments").and_then(Value::as_array).filter(|a| !a.is_empty()) {
        let mut media = media.clone();
        if purpose == "informational:reply-copy" {
            for file in &mut media {
                let Some(id) = file["fileId"].as_str() else { continue };
                let row = db.query_opt(
                    "SELECT b.content FROM record_files f JOIN record_file_blobs b USING (sub_account_id, account_id, storage_key)
                     WHERE f.sub_account_id = $1 AND f.account_id = $2 AND f.id = $3 AND f.deleted_at IS NULL AND octet_length(b.content) = f.size",
                    params![&place.sub_account_id, &place.account_id, id],
                ).await?;
                let Some(row) = row else { return Ok(stopped("failed", "The received file is no longer available.".into())) };
                file["contentBase64"] = Value::String(STANDARD.encode(row.get::<&[u8]>("content")?));
            }
        }
        send.insert("media".into(), Value::Array(media));
    }
    if via != "mailbox" {
        send.insert("tracking".into(), json!({ "opens": email.get("track_opens"), "clicks": email.get("track_clicks") }));
    }
    let mut recipients = email.clone();
    if recipients.get("bcc_addresses").is_none_or(Value::is_null) {
        recipients["bcc_addresses"] = json!([]);
    }
    Ok(json!({ "dispatch": { "send": Value::Object(send), "consent": email_consent(&recipients), "charge": email_charge(&recipients) } }))
}

async fn settle(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = s(&input, "id").to_owned();
    let seen = load_row(db, &place, &EMAIL, &id, false).await?.map(|r| r.to_json());
    take_email_message(&ctx, seen.as_ref().and_then(|e| e.get("message_id")).and_then(Value::as_str), true).await?;
    let Some(email) = load_row(db, &place, &EMAIL, &id, true).await?.map(|r| r.to_json()) else {
        return Ok(json!({ "id": id, "status": "gone" }));
    };
    let status = s(&email, "status");
    let pending = status == "queued" || status == "held";
    let mut sets: Vec<(&str, Param, Value)> = Vec::new();
    let set = |sets: &mut Vec<(&'static str, Param, Value)>, column: &'static str, value: Value| {
        let param = match &value {
            Value::Null => Param::Null,
            Value::String(text) => Param::from(text.as_str()),
            other => Param::from(other.clone()),
        };
        if let Some(at) = sets.iter().position(|(c, _, _)| *c == column) {
            sets[at] = (column, param, value);
        } else {
            sets.push((column, param, value));
        }
    };
    let mut conversation_status: Option<String> = None;
    let mut conversation_reason: Option<String> = None;
    let code = input.get("code").and_then(Value::as_str);
    let reason = input.get("reason").and_then(Value::as_str);
    let outcome = s(&input, "outcome");
    match outcome {
        "sent" => {
            if pending {
                set(&mut sets, "status", json!("sent"));
                set(&mut sets, "sent_at", json!(iso_ms(ctx.now())));
                set(&mut sets, "status_detail", Value::Null);
                set(&mut sets, "block_reason", Value::Null);
            }
            if let Some(provider_id) = input.get("providerId").and_then(Value::as_str) {
                set(&mut sets, "provider_id", json!(provider_id));
            }
        }
        "refused" => {
            let detail = format!(
                "The provider refused it{}{}.",
                reason.filter(|r| !r.is_empty()).map_or_else(String::new, |r| format!(": {r}")),
                code.filter(|c| !c.is_empty()).map_or_else(String::new, |c| format!(" (error {c})"))
            );
            set(&mut sets, "status", json!("failed"));
            set(&mut sets, "status_detail", json!(detail));
            let own_id = email.get("own_provider_id").and_then(Value::as_str).filter(|o| !o.is_empty());
            if s(&email, "via") == "own-provider" && matches!(code, Some("401" | "403" | "revoked")) {
                if let Some(own_id) = own_id {
                    let mut event = BusinessEventInput::new("provider.credentials-refused", json_object(&json!({})));
                    event.record_kind = Some("own-provider".into());
                    event.record_id = Some(own_id.to_owned());
                    ctx.activity.event(event);
                }
            }
            if code == Some("revoked") && s(&email, "via") == "mailbox" {
                if let Some(mailbox_id) = email.get("mailbox_id").and_then(Value::as_str).filter(|m| !m.is_empty()) {
                    sign_in_taken_back(&ctx, db, &place, mailbox_id).await?;
                }
            }
        }
        "failed" => {
            set(&mut sets, "status", json!("failed"));
            set(&mut sets, "status_detail", json!(reason.unwrap_or("Not sent: it could not be handed to the provider.")));
        }
        "unknown" => {
            set(&mut sets, "status_detail", json!(reason.unwrap_or("We cannot tell whether it reached the provider, so it is not sent again.")));
        }
        _ => {
            let given = input.get("status").and_then(Value::as_str).unwrap_or("failed");
            let mut parts = given.split(':');
            let first = parts.next().unwrap_or("");
            let named = parts.next().unwrap_or("");
            let block = if named.is_empty() { gate_reason(code).to_owned() } else { named.to_owned() };
            let kept_status = if first == "blocked" || first == "held" { first } else { "failed" };
            let copy_words = if kept_status == "blocked" { copy_consent_stop(&email, &input) } else { None };
            if let Some(words) = &copy_words {
                conversation_reason = Some(words.clone());
            }
            let words = match copy_words {
                Some(words) => Some(words),
                None if kept_status == "blocked" && is_wallet_refusal(code) => Some(wallet_not_sent(code.unwrap_or_default(), None)),
                None => reason.map(str::to_owned),
            };
            set(&mut sets, "status", json!(kept_status));
            set(&mut sets, "status_detail", words.map_or(Value::Null, Value::String));
            set(&mut sets, "block_reason", if BLOCK_REASONS.contains(&block.as_str()) { json!(block) } else { Value::Null });
            conversation_status = Some(if first == "cancelled" { "cancelled".into() } else if kept_status == "held" { "failed".into() } else { kept_status.to_owned() });
        }
    }
    if sets.is_empty() {
        set(&mut sets, "status_detail", email.get("status_detail").cloned().unwrap_or(Value::Null));
    }
    if !is_wallet_stop(sets.iter().find(|(c, _, _)| *c == "block_reason").and_then(|(_, _, v)| v.as_str())) {
        set(&mut sets, "send_html", Value::Null);
        set(&mut sets, "send_text", Value::Null);
        set(&mut sets, "subject", json!(hide_secrets(s(&email, "subject"))));
    }
    let assignments: Vec<String> = sets.iter().enumerate().map(|(i, (c, _, _))| format!("{c} = ${}", i + 4)).collect();
    let mut params: Vec<Param> = vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(s(&email, "id"))];
    params.extend(sets.into_iter().map(|(_, p, _)| p));
    db.query(&format!("UPDATE email_messages SET {}, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", assignments.join(", ")), &params).await?;
    let email_id = s(&email, "id").to_owned();
    let after = load_row(db, &place, &EMAIL, &email_id, false).await?.ok_or_else(|| Error::other(format!("the email {email_id} is gone")))?.to_json();
    log_change_json(&ctx, &EMAIL, Some(&email), &after);
    let sent = outcome == "sent";
    let reservation = input.get("reservationId").and_then(Value::as_str);
    if email.get("charged") == Some(&Value::Bool(true)) && (sent || (reservation.is_some() && outcome != "unknown")) {
        let mut usage = json!({ "key": format!("email:send:{email_id}"), "item": EMAIL_ITEM, "quantity": if sent { recipients_of(&email) } else { 0 } });
        if let Some(reservation) = reservation {
            usage["reservationId"] = json!(reservation);
        }
        if let Some(provider_id) = input.get("providerId").and_then(Value::as_str) {
            usage["providerRef"] = json!(provider_id);
        }
        record_usage(&ctx.activity, &usage, UsageWhere::default())?;
    }
    if let Some(message_id) = email.get("message_id").and_then(Value::as_str).filter(|m| !m.is_empty()) {
        let mut report = input.as_object().cloned().unwrap_or_default();
        report.insert("id".into(), json!(message_id));
        if let Some(status) = conversation_status {
            report.insert("status".into(), json!(status));
        }
        if let Some(reason) = conversation_reason {
            report.insert("reason".into(), json!(reason));
        }
        if let CallResult::Err(error) = call_tool(&ctx, "conversations.dispatch.settle", Value::Object(report), None).await? {
            if error.code != ErrorCode::UnknownTool {
                return Err(pass_up(error));
            }
        }
    }
    Ok(json!({ "id": email_id, "status": after.get("status") }))
}

pub fn dispatch_tools() -> Vec<Tool> {
    let mut platform_calls: Vec<&'static str> = STILL_DUE_TOOLS.to_vec();
    platform_calls.extend([BULK_SENDING, MESSAGE_GET, SEND_WINDOW_CHECK]);
    let prepare_tool = record_tool(Tool {
        name: "email.dispatch.prepare",
        title: "Prepare a queued email to go",
        description: "For the dispatcher only: a queued email as it leaves for its provider. Suppressions, unsubscribes and a paused marketing stream are checked again now, a bulk send's email waits for the next opening of its send's window where its recipient is, and the answer names whose consent the send gate checks (every recipient, the first with the email's Contact) and what the Wallet holds (each recipient through our sending); an email stopped, or one no longer queued, says so instead.",
        input: dispatch_ref(),
        output: dispatch_prepared(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "conversations", action: RoleAction::Send },
        principals: vec![PrincipalKind::System],
        platform_calls,
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(prepare),
        ..Tool::default()
    });
    let settle_tool = record_tool(Tool {
        name: "email.dispatch.settle",
        title: "Record what became of a queued email",
        description: "For the dispatcher only: what the provider answered when the email was handed over, recorded on the email (sent with the provider's id, refused, failed, unknown, or stopped by the send gate as it left), and on its conversation message when it has one. A mailbox whose sign-in the provider refused as taken back (revoked) waits to be signed in to again.",
        input: dispatch_settlement(),
        output: z::object([("id", z::uuid()), ("status", z::string())]),
        tables: vec!["email_messages", "email_mailboxes"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("What a provider answered stays what it answered."),
        permission: Permission { module: "conversations", action: RoleAction::Send },
        principals: vec![PrincipalKind::System],
        examples: vec![json!({ "id": EXAMPLE_ID, "outcome": "sent", "providerId": "ses-0001" })],
        handler: handler(settle),
        ..Tool::default()
    });
    vec![prepare_tool, settle_tool]
}
