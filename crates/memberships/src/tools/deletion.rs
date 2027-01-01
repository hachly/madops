// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::{Ctx, NestedCallOptions, kept};
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::event_jobs::event_job_input;
use madops_base::kit::visitor_sends::{VISITOR_SENDS, count_visitor_sends};
use madops_base::record::country::place_language;
use madops_base::record::kinds::standard_values;
use madops_base::record::{EXAMPLE_ID, Place, db_of, forbidden, hold_records, invalid, not_found, one, place_of, record_tool, rows, text};
use madops_base::shared::js;
use madops_base::shared::words;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Calls, Permission, PublicToken, RoleAction, SensitiveKind, Sensitivity, TakesAway, Tool, UndoBy, UndoRule, VisitorEntry, handler, WhenPaused};
use madops_base::typed_secrets::{not_a_guess, proof_secret};
use madops_base::z;
use madops_base::z::Schema;
use serde_json::{Value, json};

use super::auth::{portal_sign_in, request_link, sign_in_email};
use super::common::{ID, MEMBER, instant};
use super::entitlements::{PAYMENT_READ, close_all, payments_running};
use super::portal::business_name;
use crate::access::EntitlementRow;
use crate::deps::{MemberPasswords, deps};
use crate::members::{MemberWrite, is_member, log_member, member_row, put_member};
use crate::portal::{PORTAL_TOKEN, portal_by_slug, portal_of_place};
use crate::posts::{POST_COLUMNS, PostPatch, PostRow, log_post, update_post};
use crate::store::{Find, MEMBERSHIPS, find_object, member_data};
use crate::util::{at, sha256_hex};

pub const DELETED_SELF: &str = "memberships.member.deleted-self";
pub const ERASURE_DECLINED: &str = "memberships.erasure.declined";
const ERASURE_KIND: &str = "erasure-request";
const ACCOUNT_PURPOSE: &str = "informational:portal-account";

pub const KEPT_AFTER_DELETION: [&str; 3] = [
    "Your Contact record, until the business completes or declines your erasure request within the legal deadline.",
    "Invoices, payments and receipts, which the law requires the business to keep.",
    "Your choice not to receive marketing, so it stays respected.",
];

fn ending() -> Schema {
    z::object([("subscriptionId", ID.clone()), ("offerId", ID.clone().nullable()), ("offerName", z::string().nullable())])
}

async fn payments_of(db: &Db, place: &Place, held: &[EntitlementRow]) -> Result<Vec<Value>, Error> {
    let mut out: Vec<Value> = Vec::new();
    for (e, subscription) in held.iter().filter_map(|e| Some((e, e.subscription_id()?))) {
        if out.iter().any(|o| o["subscriptionId"].as_str() == Some(subscription)) {
            continue;
        }
        let offer = match &e.offer_id {
            Some(id) => find_object(db, place, "offer", id, Find { lock: false, trash: true }).await?,
            None => None,
        };
        out.push(json!({ "subscriptionId": subscription, "offerId": e.offer_id, "offerName": offer.map(|o| o.name) }));
    }
    Ok(out)
}

fn no_account() -> Error {
    ToolError::new(ErrorCode::Unauthenticated, "There is no portal account to delete here.").into()
}

async fn delete_member(ctx: &Ctx, db: &Db, place: &Place, contact_id: &str, passwords: Option<Arc<dyn MemberPasswords>>) -> Result<Value, Error> {
    let at_ms = ctx.now();
    let before = member_row(db, place, contact_id, true).await?;
    let Some(before) = before.filter(|b| is_member(Some(b))) else { return Err(no_account()) };
    let ending = payments_of(db, place, &close_all(ctx, db, place, contact_id, None, "deleted").await?).await?;
    let posts = rows(
        db,
        &format!("SELECT {POST_COLUMNS} FROM membership_posts p WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.author_kind = 'member' AND p.author_id = $3 AND p.deleted_at IS NULL FOR UPDATE"),
        &[text(&place.sub_account_id), text(&place.account_id), text(contact_id)],
    )
    .await?;
    for p in posts.iter().map(PostRow::from_row) {
        let gone = update_post(db, place, &p, at_ms, PostPatch { deleted_at: Some(Some(at_ms)), ..PostPatch::default() }).await?;
        log_post(ctx, Some(&p), &gone);
    }
    rows(
        db,
        "UPDATE membership_group_members SET status = 'left', left_at = $4, answers = '[]'::jsonb, updated_at = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND status <> 'banned'",
        &[text(&place.sub_account_id), text(&place.account_id), text(contact_id), at(at_ms)],
    )
    .await?;
    if let (Some(subject), Some(passwords)) = (&before.subject, &passwords) {
        passwords.end_sessions(&place.account_id, subject).await?;
    }
    rows(
        db,
        "UPDATE membership_members SET subject = NULL, permission_version = permission_version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(contact_id)],
    )
    .await?;
    let after = put_member(
        db,
        place,
        contact_id,
        at_ms,
        MemberWrite { status: "deleted".to_owned(), invited_at: before.invited_at, invited_by: before.invited_by.clone(), joined_at: before.joined_at, removed_at: Some(at_ms), profile: json!({}) },
    )
    .await?;
    log_member(ctx, Some(&before), &after);
    crate::util::event(ctx, DELETED_SELF, Some(("contact", contact_id)), json!({ "contactId": contact_id }));
    Ok(json!({ "deleted": true, "kept": KEPT_AFTER_DELETION, "ending": ending }))
}

async fn delete_self(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let passwords = deps(&ctx)?.passwords();
    if ctx.tenant.principal.kind == PrincipalKind::Member {
        let contact_id = ctx.tenant.principal.id.clone();
        let member = member_row(db, &place, &contact_id, false).await?;
        let Some(member) = member.filter(|m| is_member(Some(m))) else { return Err(no_account()) };
        let stored = standard_values(db, &place, "contact", std::slice::from_ref(&contact_id), &["email".to_owned()], false).await?;
        let email = match stored.get(&contact_id).and_then(|v| v.get("email")) {
            Some(Value::String(s)) => js::to_lower(js::trim(s)),
            _ => String::new(),
        };
        let portal = portal_of_place(db, &place, false).await?;
        let key = format!("{} {email}", portal.id);
        let password = input.get("password").and_then(Value::as_str);
        if password.is_some() {
            ctx.services.count_attempt(sign_in_email().name, &key).await?;
        }
        let subject = match (password, &passwords) {
            (Some(password), Some(service)) => service.check_password(&portal_sign_in(db, &place, &portal.id).await?, &email, password).await?.map(|s| s.user_id),
            _ => None,
        };
        if subject.is_none() || subject != member.subject {
            return Err(ToolError::new(ErrorCode::Unauthenticated, "The password is wrong; nothing was deleted.").into());
        }
        ctx.services.passed_attempt(sign_in_email().name, &key).await?;
        return delete_member(&ctx, db, &place, &contact_id, passwords).await;
    }
    let (Some(slug), Some(code)) = (input.get("portal").and_then(Value::as_str), input.get("code").and_then(Value::as_str)) else {
        return Err(ToolError::new(ErrorCode::Unauthenticated, "Confirm with the code sent to your email; nothing was deleted.").into());
    };
    portal_by_slug(db, &place, slug).await?.ok_or_else(not_found)?;
    let link = one(
        db,
        "SELECT id, contact_id, expires_at, used_at FROM membership_links WHERE sub_account_id = $1 AND account_id = $2 AND link_sha256 = $3 AND purpose = 'delete' FOR UPDATE",
        &[text(&place.sub_account_id), text(&place.account_id), text(sha256_hex(code))],
    )
    .await?;
    let usable = link.as_ref().filter(|l| l.ms("used_at").is_none() && l.ms("expires_at").is_some_and(|e| e > ctx.now()));
    let Some(link) = usable else {
        return Err(ToolError::new(ErrorCode::Unauthenticated, "That code does not work; ask for a new one. Nothing was deleted.").into());
    };
    rows(
        db,
        "UPDATE membership_links SET used_at = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(link.string("id")), at(ctx.now())],
    )
    .await?;
    delete_member(&ctx, db, &place, &link.string("contact_id"), passwords).await
}

async fn delete_code(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let email = input["email"].as_str().unwrap_or("").to_owned();
    let done = || kept(&ctx, json!({ "requested": true }));
    if !email.contains('@') || count_visitor_sends(&ctx, std::slice::from_ref(&email), None).await?.is_some() {
        return Ok(done());
    }
    if portal_by_slug(db, &place, input["portal"].as_str().unwrap_or("")).await?.is_none() {
        return Ok(done());
    }
    let found = rows(
        db,
        "SELECT m.contact_id FROM membership_members m JOIN contacts c ON c.sub_account_id = m.sub_account_id AND c.account_id = m.account_id AND c.id = m.contact_id\n          WHERE m.sub_account_id = $1 AND m.account_id = $2 AND lower(c.email) = lower($3) AND m.status IN ('invited', 'active')\n            AND (m.subject IS NOT NULL OR m.invited_email = lower($3)) LIMIT 2",
        &[text(&place.sub_account_id), text(&place.account_id), text(js::trim(&email))],
    )
    .await?;
    if found.len() != 1 {
        return Ok(done());
    }
    request_link(&ctx, db, &place, &found[0].string("contact_id"), "delete").await?;
    Ok(json!({ "requested": true }))
}

async fn preview(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = ctx.tenant.principal.id.clone();
    if !is_member(member_row(db, &place, &contact_id, false).await?.as_ref()) {
        return Err(no_account());
    }
    let ending: Vec<Value> = payments_running(&ctx, db, &place, &contact_id, None).await?.iter().map(|p| json!({ "subscriptionId": p["id"], "offerId": p["offerId"], "offerName": p["offerName"] })).collect();
    Ok(json!({ "ending": ending, "kept": KEPT_AFTER_DELETION }))
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let asked = match input.get("status") {
        Some(status) => json!({ "status": status }),
        None => json!({}),
    };
    let read = ctx.tools().call("erasure-requests.list", asked).await?.into_result()?;
    let requests: Vec<Value> = read["requests"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r["source"] == "portal")
        .map(|r| json!({ "id": r["id"], "contactId": r["contactId"], "status": r["status"], "deadline": r["deadline"], "reason": r.get("reason").cloned().unwrap_or(Value::Null) }))
        .collect();
    Ok(json!({ "requests": requests }))
}

async fn decide(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let action = input["action"].as_str().unwrap_or("");
    let reason = input.get("reason").and_then(Value::as_str);
    if action == "decline" && reason.is_none_or(|r| js::trim(r).is_empty()) {
        return Err(invalid("reason", "Declining needs a reason, which is recorded and sent to them.").into());
    }
    let result = if action == "complete" {
        ctx.tools().call("erasure-requests.complete", json!({ "id": input["id"] })).await?
    } else {
        ctx.tools().call("erasure-requests.decline", json!({ "id": input["id"], "reason": reason })).await?
    };
    if let Err(error) = result.into_result() {
        if error.code == ErrorCode::Forbidden {
            return Err(forbidden(error.message, None).into());
        }
        return Err(error.into());
    }
    Ok(json!({ "id": input["id"], "status": if action == "complete" { "completed" } else { "declined" } }))
}

async fn has_email(db: &Db, place: &Place, contact_id: &str) -> Result<bool, Error> {
    let reach = standard_values(db, place, "contact", &[contact_id.to_owned()], &["email".to_owned()], false).await?;
    Ok(matches!(reach.get(contact_id).and_then(|v| v.get("email")), Some(Value::String(s)) if !s.is_empty()))
}

async fn send(ctx: &Ctx, language: &str, contact_id: &str, subject: String, body: String, key: String) -> Result<Value, Error> {
    let sent = ctx
        .tools()
        .call_with(
            "conversations.send",
            json!({ "contactId": contact_id, "channel": "email", "subject": subject, "body": body, "purpose": ACCOUNT_PURPOSE, "system": { "lang": language } }),
            NestedCallOptions { key: Some(key), ..NestedCallOptions::default() },
        )
        .await?;
    Ok(match sent.into_result() {
        Ok(_) => json!({ "sent": true, "skipped": null }),
        Err(error) => json!({ "sent": false, "skipped": error.message }),
    })
}

async fn tell_declined(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nothing = |skipped: &str| kept(&ctx, json!({ "sent": false, "skipped": skipped }));
    let record_id = input.get("recordId").and_then(Value::as_str);
    let (Some(ERASURE_KIND), Some(record_id)) = (input.get("recordKind").and_then(Value::as_str), record_id) else { return Ok(nothing("The event names no erasure request.")) };
    let read = ctx.tools().call("erasure-requests.list", json!({ "status": "declined" })).await?.into_result()?;
    let request = read["requests"].as_array().and_then(|all| all.iter().find(|r| r["id"].as_str() == Some(record_id) && r["source"] == "portal").cloned());
    let Some(request) = request else { return Ok(nothing("The request is not a declined portal request.")) };
    let contact_id = request["contactId"].as_str().unwrap_or("").to_owned();
    hold_records(db, &place, std::slice::from_ref(&contact_id)).await?;
    if !has_email(db, &place, &contact_id).await? {
        return Ok(nothing("They have no email."));
    }
    let name = business_name(&ctx, &portal_of_place(db, &place, false).await?).await?;
    let language = place_language(db, &place).await?;
    let body = words::words(language, "server.portal.erasureDeclined", &[("business", &name), ("reason", request["reason"].as_str().unwrap_or(""))]);
    send(&ctx, language, &contact_id, words::words(language, "server.portal.erasureSubject", &[("business", &name)]), body, format!("erasure-declined-{}", request["id"].as_str().unwrap_or(""))).await
}

async fn deleted_member(db: &Db, place: &Place, input: &Value) -> Result<Result<(String, i64), &'static str>, Error> {
    let (Some("contact"), Some(record_id)) = (input.get("recordKind").and_then(Value::as_str), input.get("recordId").and_then(Value::as_str)) else {
        return Ok(Err("The event names no Contact."));
    };
    hold_records(db, place, &[record_id.to_owned()]).await?;
    let member = member_row(db, place, record_id, false).await?;
    match member {
        Some(m) if m.status == "deleted" => Ok(Ok((record_id.to_owned(), m.removed_at.unwrap_or(0)))),
        _ => Ok(Err("They did not delete their portal account.")),
    }
}

async fn tell_deleted(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nothing = |skipped: &str| kept(&ctx, json!({ "sent": false, "skipped": skipped }));
    let (contact_id, removed_at) = match deleted_member(db, &place, &input).await? {
        Ok(found) => found,
        Err(skipped) => return Ok(nothing(skipped)),
    };
    if !has_email(db, &place, &contact_id).await? {
        return Ok(nothing("They have no email."));
    }
    let name = business_name(&ctx, &portal_of_place(db, &place, false).await?).await?;
    let language = place_language(db, &place).await?;
    let say = |key: &str| words::words(language, key, &[("name", &name)]);
    let kept_lines = ["server.portal.keptContact", "server.portal.keptInvoices", "server.portal.keptChoice"].map(|key| format!("- {}", say(key))).join("\n");
    let body = format!("{}\n\n{kept_lines}\n\n{}", say("server.portal.deleted"), say("server.portal.deletedNote"));
    send(&ctx, language, &contact_id, say("server.portal.deletedSubject"), body, format!("deleted-{contact_id}-{removed_at}")).await
}

async fn file(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let record = input.get("recordId").cloned().unwrap_or(Value::Null);
    let nothing = |skipped: &str| kept(&ctx, json!({ "contactId": record, "filed": false, "skipped": skipped }));
    let (contact_id, removed_at) = match deleted_member(db, &place, &input).await? {
        Ok(found) => found,
        Err(skipped) => return Ok(nothing(skipped)),
    };
    let made = ctx
        .tools()
        .call_with(
            "erasure-requests.create",
            json!({ "contactId": contact_id, "source": "portal", "note": "The Member deleted their Client portal account." }),
            NestedCallOptions { key: Some(format!("erasure-{removed_at}")), ..NestedCallOptions::default() },
        )
        .await?;
    match made.into_result() {
        Ok(_) => Ok(json!({ "contactId": contact_id, "filed": true, "skipped": null })),
        Err(error) if error.code == ErrorCode::UnknownTool => Ok(nothing("Erasure requests are not composed here.")),
        Err(error) => Err(error.into()),
    }
}

async fn end_payments(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nothing = |skipped: &str| kept(&ctx, json!({ "cancelled": [], "skipped": skipped }));
    let (contact_id, _) = match deleted_member(db, &place, &input).await? {
        Ok(found) => found,
        Err(skipped) => return Ok(nothing(skipped)),
    };
    let mut cancelled = Vec::new();
    for p in payments_running(&ctx, db, &place, &contact_id, None).await? {
        let done = ctx.tools().call("payments.subscriptions.cancel", json!({ "id": p["id"], "at": "now" })).await?;
        let data = match done.into_result() {
            Ok(data) => data,
            Err(error) if error.code == ErrorCode::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        if data["status"] == "cancelled" {
            cancelled.push(p["id"].clone());
        }
    }
    if !ctx.activity.recorded() {
        return Ok(nothing("No recurring payment was left to cancel."));
    }
    Ok(json!({ "cancelled": cancelled, "skipped": null }))
}

fn view() -> Permission {
    Permission { module: MEMBERSHIPS, action: RoleAction::View }
}

fn sent_output() -> Schema {
    z::object([("sent", z::boolean()), ("skipped", z::string().nullable())])
}

fn deleted_example() -> Vec<Value> {
    vec![json!({ "eventId": EXAMPLE_ID, "type": DELETED_SELF, "recordKind": "contact", "recordId": EXAMPLE_ID })]
}

pub fn tools() -> Vec<Tool> {
    let delete_self_tool = record_tool(Tool {
        name: "memberships.members.delete-self",
        title: "Delete my portal account",
        description: "A Member deletes their own portal account: signed in, confirming with their password; or signed out, from the Brand's deletion link, with their email and the one-time code sent to it (memberships.auth.delete-code). Their sign-in, entitlements, portal profile and community posts go at once, their recurring payments for this portal's Offers are cancelled (ending, which memberships.members.delete-self.preview lists before they confirm), their accounts at other portals stay, and the answer says what the business keeps and why. The business gets an erasure request for their Contact. Staff cannot undo it.",
        input: z::object([
            ("password", proof_secret(z::string().max(1000), None).optional()),
            ("portal", z::string().min(1).max(100).optional()),
            ("email", z::string().max(320).optional()),
            ("code", not_a_guess(z::string().min(10).max(200)).optional()),
        ]),
        output: z::object([("deleted", z::literal(json!(true))), ("kept", z::array(z::string())), ("ending", z::array(ending()))]),
        tables: vec!["membership_members", "membership_entitlements", "membership_posts", "membership_group_members", "membership_links"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A Member's own deletion cannot be undone by staff; invite them again as a new Member."),
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::Delete },
        principals: vec![PrincipalKind::Member, PrincipalKind::Visitor],
        attempt_limits: vec![sign_in_email()],
        visitor: Some(VisitorEntry {
            turnstile: false,
            token: Arc::new(|input: &Value| input.get("portal").and_then(Value::as_str).map(|value| PublicToken { kind: PORTAL_TOKEN.to_owned(), value: value.to_owned() })),
            host: false,
            portal_host: false,
            form_on: None,
            may_call: Vec::new(),
            own_object: false,
            proves: Some("one-time-code"),
            allowed_hosts: None,
        }),
        ends_access: Some(("journaled", DELETED_SELF)),
        copy: member_data(),
        examples: vec![json!({ "password": "correct horse battery" }), json!({ "portal": "a5e7905efe404975a8dddcd4", "email": "ada@example.com", "code": "aaaaaaaaaaaaaaaaaaaa" })],
        handler: handler(delete_self),
        ..Tool::default()
    });
    let code_tool = record_tool(Tool {
        name: "memberships.auth.delete-code",
        title: "Send a code to delete a portal account",
        description: "From the Brand's deletion link, signed out: sends a one-time code to the email of the Member who holds it in that portal, which confirms the deletion for 15 minutes. The answer is the same for any address.",
        input: z::object([("portal", z::string().min(1).max(100)), ("email", z::string().max(320))]),
        output: z::object([("requested", z::literal(json!(true)))]),
        tables: vec!["membership_links"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A code sent cannot be called back; it expires by itself."),
        permission: view(),
        principals: vec![PrincipalKind::Visitor],
        visitor: Some(VisitorEntry {
            turnstile: false,
            token: Arc::new(|input: &Value| Some(PublicToken { kind: PORTAL_TOKEN.to_owned(), value: input.get("portal").and_then(Value::as_str).unwrap_or("").to_owned() })),
            host: false,
            portal_host: false,
            form_on: None,
            may_call: Vec::new(),
            own_object: false,
            proves: None,
            allowed_hosts: None,
        }),
        attempt_limits: VISITOR_SENDS.to_vec(),
        copy: member_data(),
        examples: vec![json!({ "portal": "a5e7905efe404975a8dddcd4", "email": "ada@example.com" })],
        handler: handler(delete_code),
        ..Tool::default()
    });
    let preview_tool = record_tool(Tool {
        name: "memberships.members.delete-self.preview",
        title: "What deleting my portal account ends",
        description: "A signed-in Member, before confirming the deletion of their portal account: the recurring payments for this portal's Offers that are cancelled with it (ending), and what the business keeps and why.",
        input: z::object([]),
        output: z::object([("ending", z::array(ending())), ("kept", z::array(z::string()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: view(),
        principals: MEMBER.to_vec(),
        includes: vec![PAYMENT_READ],
        copy: member_data(),
        examples: vec![json!({})],
        handler: handler(preview),
        ..Tool::default()
    });
    let list_tool = record_tool(Tool {
        name: "memberships.erasure-requests.list",
        title: "List Members' erasure requests",
        description: "The erasure requests Members' own deletions filed, open first by their legal deadline, from the platform's erasure requests.",
        input: z::object([("status", z::enumeration(&["open", "completed", "declined"]).optional())]),
        output: z::object([(
            "requests",
            z::array(z::object([("id", ID.clone()), ("contactId", ID.clone()), ("status", z::string()), ("deadline", instant()), ("reason", z::string().nullable())])),
        )]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: view(),
        copy: member_data(),
        examples: vec![json!({})],
        handler: handler(list),
        ..Tool::default()
    });
    let decide_tool = record_tool(Tool {
        name: "memberships.erasure-requests.decide",
        title: "Decide a Member's erasure request",
        description: "Completes a Member's erasure request (erasing the Contact through the platform's erasure, which needs delete in Contacts and an internal agent a person's approval) or declines it with the reason the law allows, which is recorded and sent to them.",
        input: z::object([("id", ID.clone()), ("action", z::enumeration(&["complete", "decline"])), ("reason", z::string().max(2000).optional())]),
        output: z::object([("id", ID.clone()), ("status", z::enumeration(&["completed", "declined"]))]),
        tables: vec!["platform_objects"],
        action_class: ActionClass::Irreversible,
        takes_away: TakesAway::when(|input| input["action"] == "complete"),
        undo: UndoRule::none("An erasure cannot be undone; a declined request can be logged again."),
        sensitive: Some(Sensitivity { applies_to: Some(Arc::new(|input: &Value| input["action"] == "complete")), agents_at_run_time: true, ..Sensitivity::always(SensitiveKind::Permanent) }),
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::Edit },
        calls: Some(Calls::Only(vec!["erasure-requests.complete", "erasure-requests.decline"])),
        copy: member_data(),
        examples: vec![json!({ "id": EXAMPLE_ID, "action": "decline", "reason": "Invoices must be kept for seven years." })],
        handler: handler(decide),
        ..Tool::default()
    });
    let declined_tool = record_tool(Tool {
        name: "memberships.erasure-requests.tell",
        title: "Tell a Member why their erasure request was declined",
        description: "The platform's own job: once staff decline a Member's erasure request, emails them the decision with the reason given, once per request. A request no longer declined, or a Contact with no email, gets none.",
        input: event_job_input(),
        output: sent_output(),
        tables: vec!["messages"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A message sent cannot be taken back."),
        principals: vec![PrincipalKind::System],
        permission: view(),
        copy: member_data(),
        on_events: vec![ERASURE_DECLINED],
        when_paused: Some(WhenPaused::Hold),
        platform_calls: vec!["erasure-requests.list", "conversations.send"],
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": ERASURE_DECLINED, "recordKind": ERASURE_KIND, "recordId": EXAMPLE_ID })],
        handler: handler(tell_declined),
        ..Tool::default()
    });
    let confirm_tool = record_tool(Tool {
        name: "memberships.deletions.tell",
        title: "Confirm a Member deleted their portal account",
        description: "The platform's own job: once a Member deleted their own portal account, emails them that it is deleted, with what the business keeps and why, once per deletion. A Contact with no email gets none.",
        input: event_job_input(),
        output: sent_output(),
        tables: vec!["messages"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A message sent cannot be taken back."),
        principals: vec![PrincipalKind::System],
        permission: view(),
        copy: member_data(),
        on_events: vec![DELETED_SELF],
        when_paused: Some(WhenPaused::Hold),
        platform_calls: vec!["conversations.send"],
        examples: deleted_example(),
        handler: handler(tell_deleted),
        ..Tool::default()
    });
    let file_tool = record_tool(Tool {
        name: "memberships.erasure-requests.file",
        title: "File a Member's erasure request",
        description: "The platform's own job: once a Member deleted their own portal account, files an erasure request for their Contact in the business's Needs attention, with its legal deadline, once per deletion.",
        input: event_job_input(),
        output: z::object([("contactId", ID.clone().nullable()), ("filed", z::boolean()), ("skipped", z::string().nullable())]),
        tables: vec!["platform_objects"],
        action_class: ActionClass::Reversible,
        undo_by: UndoBy::Doer,
        principals: vec![PrincipalKind::System],
        permission: view(),
        copy: member_data(),
        on_events: vec![DELETED_SELF],
        when_paused: Some(WhenPaused::Hold),
        platform_calls: vec!["erasure-requests.create"],
        examples: deleted_example(),
        handler: handler(file),
        ..Tool::default()
    });
    let end_payments_tool = record_tool(Tool {
        name: "memberships.deletions.end-payments",
        title: "End a deleted portal account's payments",
        description: "The platform's own job: once a Member deleted their own portal account, cancels at once the recurring payments for this portal's Offers their account held, so nothing more is charged; one cancelled already stays as it is.",
        input: event_job_input(),
        output: z::object([("cancelled", z::array(ID.clone())), ("skipped", z::string().nullable())]),
        tables: vec!["payments.subscriptions"],
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("A cancelled payment is started again by the business, or the Offer is bought again."),
        principals: vec![PrincipalKind::System],
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::Delete },
        copy: member_data(),
        on_events: vec![DELETED_SELF],
        when_paused: Some(WhenPaused::Hold),
        platform_calls: vec![PAYMENT_READ, "payments.subscriptions.cancel"],
        examples: deleted_example(),
        handler: handler(end_payments),
        ..Tool::default()
    });
    vec![delete_self_tool, code_tool, preview_tool, list_tool, decide_tool, declined_tool, confirm_tool, file_tool, end_payments_tool]
}
