// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use futures::FutureExt as _;
use madops_base::attention::fix_page;
use madops_base::context::{Ctx, NestedCallOptions, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::event_jobs::event_job_input;
use madops_base::identity::zitadel::SignInProof;
use madops_base::kit::new_bearer;
use madops_base::record::country::place_language;
use madops_base::record::state::{Taken, take_again};
use madops_base::record::{EXAMPLE_ID, Place, confirmed_addresses, contact_news, db_of, hold_records, one, place_of, record_tool, text, unconfirmed_addresses};
use madops_base::seams::engine::{ScheduledEventInput, due_event, schedule_event, take_due};
use madops_base::shared::js;
use madops_base::shared::words;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, AttemptLimit, Permission, PublicToken, RoleAction, TakesAway, Tool, UndoRule, VisitorEntry, handler, WhenPaused};
use madops_base::typed_secrets::{not_a_guess, proof_secret};
use madops_base::z;
use serde_json::{Value, json};

use super::common::{ID, require_contacts};
use super::portal::business_name;
use crate::access::{EntitlementFilter, entitlements_of};
use crate::deps::{MemberPasswords, PortalSignIn, deps};
use crate::members::{
    HolderOptions, MemberRow, MemberWrite, contact_name, email_holder, is_member, keep_invited_email, live_member, log_member, member_row, nobody_confirmed, own_email, put_member,
};
use crate::portal::{PORTAL_TOKEN, PORTAL_URL_CALLS, Portal, default_emails, portal_by_slug, portal_of_place, portal_url};
use crate::store::{MEMBERSHIPS, member_data};
use crate::util::{at, event, js_replace_all, sha256_hex};

pub async fn portal_sign_in(db: &Db, place: &Place, portal_id: &str) -> Result<PortalSignIn, Error> {
    let sub = one(db, "SELECT brand_id FROM sub_accounts WHERE account_id = $1 AND id = $2", &[text(&place.account_id), text(&place.sub_account_id)]).await?;
    Ok(PortalSignIn { account_id: place.account_id.clone(), portal_id: portal_id.to_owned(), brand_id: sub.and_then(|r| r.str("brand_id")).unwrap_or_default() })
}

pub const LINK_REQUESTED: &str = "memberships.link.requested";
const CONTACT_UPDATED: &str = "contacts.updated";
pub const LINK_KIND: &str = "membership-link";
pub const PAUSED: &str = "memberships.sign-in.paused";
pub const PAUSE_NOTICE_TOOL: &str = "memberships.links.notice";

fn lifetime(purpose: &str) -> i64 {
    match purpose {
        "invite" => 7 * 86_400_000,
        "reset" => 60 * 60_000,
        _ => 15 * 60_000,
    }
}

const PAUSED_MESSAGE: &str = "Too many attempts: sign-in is paused for a while. Try again later, or send yourself a sign-in link.";
const SIGN_IN_EMAIL_PAUSE_AFTER: i64 = 10;

pub fn sign_in_email() -> AttemptLimit {
    AttemptLimit {
        name: "memberships.sign-in.email",
        per: "place",
        rule: json!({ "slowAfter": 5, "pauseAfter": SIGN_IN_EMAIL_PAUSE_AFTER, "pauseMs": 15 * 60_000, "quietMs": 365_i64 * 86_400_000 }),
        past: "refuse",
        on_pass: "reset",
        message: PAUSED_MESSAGE,
    }
}

fn sign_in_address() -> AttemptLimit {
    AttemptLimit {
        name: "memberships.sign-in.address",
        per: "place",
        rule: json!({ "slowAfter": null, "pauseAfter": 50, "pauseMs": 15 * 60_000, "quietMs": 3_600_000 }),
        past: "refuse",
        on_pass: "give-back",
        message: PAUSED_MESSAGE,
    }
}

const RESEND: &str = "memberships.links.resend";
const LINKS_QUIET: &str = "Nothing is sent past this limit, and the answer is the same.";

pub fn link_address() -> AttemptLimit {
    AttemptLimit {
        name: "memberships.links.address",
        per: "place",
        rule: json!({ "slowAfter": null, "pauseAfter": 5, "pauseMs": 3_600_000, "quietMs": 3_600_000 }),
        past: "quiet",
        on_pass: "none",
        message: LINKS_QUIET,
    }
}

pub fn link_email() -> AttemptLimit {
    AttemptLimit {
        name: "memberships.links.email",
        per: "place",
        rule: json!({ "slowAfter": null, "pauseAfter": 5, "pauseMs": 86_400_000, "quietMs": 86_400_000 }),
        past: "quiet",
        on_pass: "none",
        message: LINKS_QUIET,
    }
}

fn wrong() -> Error {
    ToolError::new(ErrorCode::Unauthenticated, "The email or password is wrong.").into()
}

fn unauthenticated(message: &str) -> Error {
    ToolError::new(ErrorCode::Unauthenticated, message).into()
}

fn invalid_with(message: &str, path: &str, field: &str) -> Error {
    ToolError::new(ErrorCode::InvalidInput, message).with_field(path, field).into()
}

pub async fn request_link(ctx: &Ctx, db: &Db, place: &Place, contact_id: &str, purpose: &str) -> Result<String, Error> {
    let id = madops_base::ids::new_id();
    db.query(
        "INSERT INTO membership_links (sub_account_id, account_id, id, contact_id, purpose, expires_at, created_at) VALUES ($1, $2, $3, $4, $5, $6, $7)",
        &[text(&place.sub_account_id), text(&place.account_id), text(&id), text(contact_id), text(purpose), at(ctx.now() + lifetime(purpose)), at(ctx.now())],
    )
    .await?;
    event(ctx, LINK_REQUESTED, Some((LINK_KIND, &id)), json!({ "purpose": purpose }));
    Ok(id)
}

async fn member_by_email(db: &Db, place: &Place, email: &str) -> Result<Option<MemberRow>, Error> {
    email_holder(db, place, email, HolderOptions { on_file: true, ..HolderOptions::default() }).await
}

async fn live_portal(db: &Db, place: &Place, slug: &str) -> Result<Portal, Error> {
    match portal_by_slug(db, place, slug).await? {
        Some(portal) if portal.open() => Ok(portal),
        Some(_) => Err(unauthenticated("This portal is not open yet. Try again once the business opens it.")),
        None => Err(wrong()),
    }
}

fn strong_enough(password: &str) -> Result<(), Error> {
    if password.encode_utf16().count() < 8 {
        return Err(invalid_with("Choose a password of at least 8 characters.", "newPassword", "At least 8 characters."));
    }
    if let Some(problem) = madops_base::identity::password_too_long(password) {
        return Err(invalid_with(problem, "newPassword", problem));
    }
    Ok(())
}

struct LinkRow {
    id: String,
    contact_id: String,
    purpose: String,
    expires_at: i64,
    used_at: Option<i64>,
    sent_at: Option<i64>,
}

static LINK_SLOT: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"\{\{\s*link\s*\}\}").unwrap_or_else(|e| panic!("{e}")));
static NAME_SLOT: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"\{\{\s*portal\.name\s*\}\}").unwrap_or_else(|e| panic!("{e}")));

fn nothing(ctx: &Ctx, link_id: &str, skipped: &str) -> Value {
    kept(ctx, json!({ "linkId": link_id, "sent": false, "skipped": skipped }))
}

async fn deliver_link(ctx: &Ctx, link_id: &str, paused: bool) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let args = [text(&place.sub_account_id), text(&place.account_id), text(link_id)];
    let now = ctx.now();
    let link = take_again(
        db,
        "This link's recipient is changing. Try again.",
        || {
            let args = args.clone();
            let place = place.clone();
            async move {
                let mut with_now = args.to_vec();
                with_now.push(at(now));
                let before = one(db, "SELECT contact_id FROM membership_links WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND used_at IS NULL AND sent_at IS NULL AND expires_at > $4", &with_now).await?;
                let Some(before) = before else { return Ok(Taken::Done(None)) };
                let contact = before.string("contact_id");
                hold_records(db, &place, std::slice::from_ref(&contact)).await?;
                let locked = one(db, "SELECT id, contact_id, purpose, expires_at, used_at, sent_at FROM membership_links WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", &args).await?;
                let locked = locked.map(|r| LinkRow {
                    id: r.string("id"),
                    contact_id: r.string("contact_id"),
                    purpose: r.string("purpose"),
                    expires_at: r.ms("expires_at").unwrap_or(0),
                    used_at: r.ms("used_at"),
                    sent_at: r.ms("sent_at"),
                });
                Ok(match locked {
                    Some(l) if l.contact_id != contact => Taken::MovedSince,
                    other => Taken::Done(other),
                })
            }
        },
        None,
    )
    .await?;
    let link = match link {
        Some(l) if l.sent_at.is_none() && l.used_at.is_none() && l.expires_at > ctx.now() => l,
        _ => return Ok(nothing(ctx, link_id, "The link is gone, used, expired or sent already.")),
    };
    let Some(member) = member_row(db, &place, &link.contact_id, false).await?.filter(|m| is_member(Some(m))) else {
        return Ok(nothing(ctx, link_id, "They are no longer a Member."));
    };
    if link.purpose == "invite" {
        keep_invited_email(db, &place, &link.contact_id).await?;
    }
    let portal = portal_of_place(db, &place, false).await?;
    let secret = new_bearer();
    let base = portal_url(ctx, &portal).await?.unwrap_or_default();
    let path = match link.purpose.as_str() {
        "invite" => "join",
        "reset" => "reset",
        "delete" => "delete-account",
        _ => "sign-in",
    };
    let url = format!("{}/{path}?link={secret}", base.strip_suffix('/').unwrap_or(&base));
    let language = place_language(db, &place).await?;
    let kind = if link.purpose == "invite" { "invite" } else { "signIn" };
    let template = portal.setting("emails")[kind].clone();
    let untouched = template == default_emails()[kind];
    let name = business_name(ctx, &portal).await?;
    let fill = |text: &str| js_replace_all(&js_replace_all(text, &LINK_SLOT, &url), &NAME_SLOT, &name);
    let say = |key: &str| words::words(language, key, &[("name", &name), ("link", &url), ("code", &secret)]);
    let subject = if paused {
        say("server.portal.pausedSubject")
    } else if link.purpose == "reset" {
        say("server.portal.resetSubject")
    } else if link.purpose == "delete" {
        say("server.portal.deleteCodeSubject")
    } else if untouched {
        say(&format!("server.portal.{kind}Subject"))
    } else {
        fill(template["subject"].as_str().unwrap_or(""))
    };
    let body = if paused {
        say("server.portal.paused")
    } else if link.purpose == "reset" {
        say("server.portal.reset")
    } else if link.purpose == "delete" {
        say("server.portal.deleteCode")
    } else if untouched {
        say(&format!("server.portal.{kind}"))
    } else {
        fill(template["body"].as_str().unwrap_or(""))
    };
    let label = if paused {
        "server.portal.pausedAction"
    } else {
        match link.purpose.as_str() {
            "invite" => "server.portal.inviteAction",
            "reset" => "server.account.newPasswordAction",
            _ => "server.portal.signInAction",
        }
    };
    let system = if link.purpose == "delete" { json!({ "lang": language }) } else { json!({ "lang": language, "action": { "label": say(label), "url": url } }) };
    let (emails, phones): (Vec<String>, Vec<String>) = confirmed_addresses(db, &place, &link.contact_id).await?.into_iter().partition(|a| a.contains('@'));
    let waiting = unconfirmed_addresses(db, &place, &link.contact_id).await?.into_iter().next();
    let mut why = waiting.as_deref().map_or_else(|| "They have no email or phone.".to_owned(), nobody_confirmed);
    let mut went = false;
    for (i, to) in emails.iter().chain(&phones).enumerate() {
        let mut send = json!({ "contactId": link.contact_id, "channel": "sms", "to": to, "body": body, "purpose": "informational:portal-access" });
        if to.contains('@') {
            (send["channel"], send["subject"], send["system"]) = (json!("email"), json!(subject), system.clone());
        }
        let sent = ctx.tools().call_with("conversations.send", send, NestedCallOptions { key: Some(format!("link-{}-{i}", link.id)), ..NestedCallOptions::default() }).await?;
        match sent.into_result() {
            Ok(message) if message["status"] == "blocked" => {
                why = [&message["statusDetail"], &message["statusReason"]].into_iter().find_map(Value::as_str).unwrap_or("The message was blocked and not sent.").to_owned();
            }
            Ok(_) => {
                went = true;
                break;
            }
            Err(error) if matches!(error.code, ErrorCode::OperationInProgress | ErrorCode::Internal) => return Err(error.into()),
            Err(error) => why = error.message,
        }
    }
    let stuck = !went || (emails.is_empty() && member.subject.is_none() && waiting.is_some());
    tell_staff(ctx, &place, &link.contact_id, stuck.then_some((waiting, &why))).await?;
    if !went {
        return Ok(json!({ "linkId": link.id, "sent": false, "skipped": why }));
    }
    db.query(
        "UPDATE membership_links SET link_sha256 = $4, sent_at = $5 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(&link.id), text(sha256_hex(&secret)), at(ctx.now())],
    )
    .await?;
    Ok(json!({ "linkId": link.id, "sent": true, "skipped": null }))
}

async fn tell_staff(ctx: &Ctx, place: &Place, contact_id: &str, stuck: Option<(Option<String>, &String)>) -> Result<(), Error> {
    let key = format!("memberships.portal-link:{contact_id}");
    let Some((waiting, why)) = stuck else {
        event(ctx, "memberships.link.sent", Some(("contact", contact_id)), json!({ "contactId": contact_id, "attentionResolved": key }));
        return Ok(());
    };
    let name = contact_name(ctx, place, contact_id).await?.unwrap_or_else(|| "A Contact".to_owned());
    let page = fix_page(Some(&place.sub_account_id), &format!("contacts/{contact_id}"));
    let (detail, fix) = match &waiting {
        Some(address) => (format!("Not confirmed as theirs: {address}"), json!({ "label": "Confirm and send", "tool": RESEND, "input": { "contactId": contact_id, "address": address }, "url": page })),
        None => (why.clone(), json!({ "label": "Open the Contact", "tool": null, "input": null, "url": page })),
    };
    event(
        ctx,
        "memberships.link.unsent",
        Some(("contact", contact_id)),
        json!({ "contactId": contact_id, "attention": {
            "key": key, "kind": "memberships-portal-link", "title": format!("{name} can't get into the portal"), "detail": detail,
            "about": { "kind": "contact", "id": contact_id }, "fix": fix, "deadline": null, "right": { "module": MEMBERSHIPS, "action": "create" },
        } }),
    );
    Ok(())
}

fn passwords_or_fail(ctx: &Ctx) -> Result<Arc<dyn MemberPasswords>, Error> {
    deps(ctx)?.passwords().ok_or_else(|| unauthenticated("Sign-in is not available here."))
}

async fn signed_in(db: &Db, place: &Place, before: &MemberRow, with: &str) -> Result<Value, Error> {
    let mut data = json!({ "contactId": before.contact_id, "with": with });
    let theirs = EntitlementFilter { contact_ids: Some(vec![before.contact_id.clone()]), ..EntitlementFilter::default() };
    if before.joined_at.is_none() && !entitlements_of(db, place, &theirs).await?.iter().any(|e| e.source == "purchase") {
        data["attention"] = contact_news(MEMBERSHIPS, &before.contact_id, "{about} joined as a Member".to_owned(), String::new(), None);
    }
    Ok(data)
}

fn active_write(before: &MemberRow, at_ms: i64) -> MemberWrite {
    MemberWrite {
        status: "active".to_owned(),
        invited_at: before.invited_at,
        invited_by: before.invited_by.clone(),
        joined_at: Some(before.joined_at.unwrap_or(at_ms)),
        removed_at: None,
        profile: before.profile.clone(),
    }
}

async fn finish(service: &Arc<dyn MemberPasswords>, input: &Value, sign_in: &PortalSignIn, proof: SignInProof<'_>) -> Result<Value, Error> {
    let Some(auth_request) = input.get("authRequest").and_then(Value::as_str) else { return Ok(Value::Null) };
    let done = if service.finishes_sign_in() { service.finish_sign_in(sign_in, auth_request, proof).await? } else { None };
    match done {
        Some(callback) => Ok(json!(callback)),
        None => Err(wrong()),
    }
}

async fn sign_in(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let portal = live_portal(db, &place, input["portal"].as_str().unwrap_or("")).await?;
    let service = passwords_or_fail(&ctx)?;
    let sign_in = portal_sign_in(db, &place, &portal.id).await?;
    let at_ms = ctx.now();
    if let Some(given) = input.get("link").and_then(Value::as_str) {
        let link = one(
            db,
            "SELECT id, contact_id, purpose, expires_at, used_at FROM membership_links WHERE sub_account_id = $1 AND account_id = $2 AND link_sha256 = $3 FOR UPDATE",
            &[text(&place.sub_account_id), text(&place.account_id), text(sha256_hex(given))],
        )
        .await?;
        let link = match link {
            Some(l) if l.ms("used_at").is_none() && l.string("purpose") != "delete" => l,
            _ => return Err(unauthenticated("This link does not work any more. Sign in, or send yourself a new one.")),
        };
        if link.ms("expires_at").unwrap_or(0) <= at_ms {
            return Err(unauthenticated("This link has expired. Sign in, or send yourself a new one."));
        }
        let link_id = link.string("id");
        let contact_id = link.string("contact_id");
        let purpose = link.string("purpose");
        let before = member_row(db, &place, &contact_id, true).await?;
        let before = match before {
            Some(b) if is_member(Some(&b)) => b,
            _ => return Err(unauthenticated("This link does not work any more. Sign in, or send yourself a new one.")),
        };
        let email = own_email(db, &place, &contact_id).await?.unwrap_or_default();
        let mut subject = before.subject.clone();
        let mut proof = SignInProof::Link(&email);
        let checked;
        let choosing = purpose == "invite" || purpose == "reset" || subject.is_none();
        if choosing {
            let Some(new_password) = input.get("newPassword").and_then(Value::as_str) else {
                return Err(invalid_with("Choose a password to finish.", "newPassword", "Required with this link."));
            };
            strong_enough(new_password)?;
            if email.is_empty() {
                return Err(invalid_with(
                    "A password signs in with an email, and your details hold none that is known to be yours. Ask the business to add or confirm your email, then open a new link.",
                    "link",
                    "No email to sign in with.",
                ));
            }
            if before.subject.is_none() && before.invited_email.as_deref() != Some(email.as_str()) {
                return Err(unauthenticated("Your email is not the one this invite was for. Ask the business to send you a new invite."));
            }
            madops_base::identity::sign_in_lock::lock_sign_in(db, &place.account_id, &email, &format!("members:{}", place.sub_account_id)).await?;
            if email_holder(db, &place, &email, HolderOptions { except: Some(contact_id.clone()), claimed_only: true, ..HolderOptions::default() }).await?.is_some() {
                return Err(unauthenticated("This email already signs in to this portal. Sign in with its password, or send yourself a sign-in link."));
            }
            let set = service.set_password(&sign_in, &email, new_password).await?;
            db.query(
                "UPDATE membership_members SET subject = NULL, sign_in_email = NULL WHERE sub_account_id = $1 AND account_id = $2 AND contact_id <> $3 AND subject = $4 AND status IN ('removed', 'deleted')",
                &[text(&place.sub_account_id), text(&place.account_id), text(&contact_id), text(&set)],
            )
            .await?;
            if one(
                db,
                "SELECT 1 FROM membership_members WHERE account_id = $1 AND subject = $2 AND NOT (sub_account_id = $3 AND contact_id = $4)",
                &[text(&place.account_id), text(&set), text(&place.sub_account_id), text(&contact_id)],
            )
            .await?
            .is_some()
            {
                return Err(unauthenticated("This email already signs in to this portal. Sign in with its password, or send yourself a sign-in link."));
            }
            if let Some(old) = &subject {
                service.end_sessions(&place.account_id, old).await?;
            }
            subject = Some(set);
            if input.get("authRequest").is_some() {
                checked = service.check_password(&sign_in, &email, new_password).await?.ok_or_else(wrong)?;
                proof = SignInProof::Checked(&checked);
            }
        }
        let Some(subject) = subject else { return Err(unauthenticated("Open your invite first to choose a password.")) };
        db.query(
            "UPDATE membership_links SET used_at = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            &[text(&place.sub_account_id), text(&place.account_id), text(&link_id), at(at_ms)],
        )
        .await?;
        db.query(
            "UPDATE membership_members SET subject = $4, permission_version = permission_version + (CASE WHEN $5 THEN 1 ELSE 0 END),\n             sessions_ended_at = CASE WHEN $5 THEN $6::timestamptz ELSE sessions_ended_at END,\n             sign_in_email = CASE WHEN $7 THEN $8 ELSE sign_in_email END\n           WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3",
            &[text(&place.sub_account_id), text(&place.account_id), text(&contact_id), text(&subject), Param::from(choosing && before.subject.is_some()), at(at_ms), Param::from(choosing), text(&email)],
        )
        .await?;
        let after = put_member(db, &place, &contact_id, at_ms, active_write(&before, at_ms)).await?;
        log_member(&ctx, Some(&before), &after);
        event(&ctx, "memberships.signed-in", Some(("contact", &contact_id)), signed_in(db, &place, &before, &purpose).await?);
        let callback = finish(&service, &input, &sign_in, proof).await?;
        return Ok(json!({ "contactId": contact_id, "subject": subject, "signedIn": true, "callbackUrl": callback }));
    }
    let (Some(raw_email), Some(password)) = (input.get("email").and_then(Value::as_str), input.get("password").and_then(Value::as_str)) else {
        return Err(wrong());
    };
    let email = js::to_lower(&js::trim(raw_email));
    let address = ctx.client_address.clone();
    let key = format!("{} {email}", portal.id);
    if let Some(address) = &address {
        ctx.services.count_attempt(sign_in_address().name, address).await?;
    }
    let counted = ctx.services.count_attempt(sign_in_email().name, &key).await?;
    let session = {
        let (service, sign_in, email, password) = (service.clone(), sign_in.clone(), email.clone(), password.to_owned());
        ctx.read_outside(async move { service.check_password(&sign_in, &email, &password).await }).await?
    };
    let member = member_by_email(db, &place, raw_email).await?;
    let matched = match (&member, &session) {
        (Some(m), Some(s)) => m.subject.as_deref() == Some(s.user_id.as_str()),
        _ => false,
    };
    if !matched {
        let tell = if counted.get("n").and_then(Value::as_i64) == Some(SIGN_IN_EMAIL_PAUSE_AFTER) { member.as_ref().map(|m| m.contact_id.clone()) } else { None };
        if let Some(tell) = tell {
            let place = place.clone();
            ctx.services
                .tell_once(
                    sign_in_email().name,
                    &key,
                    Some(Box::new(move |own: Db| {
                        async move {
                            let link_id = madops_base::ids::new_id();
                            own.query(
                                "INSERT INTO membership_links (sub_account_id, account_id, id, contact_id, purpose, expires_at, created_at) VALUES ($1, $2, $3, $4, 'sign-in', $5, $6)",
                                &[text(&place.sub_account_id), text(&place.account_id), text(&link_id), text(&tell), at(at_ms + lifetime("sign-in")), at(at_ms)],
                            )
                            .await?;
                            let mut due = ScheduledEventInput::new(format!("{PAUSED}:{link_id}"), PAUSED, at_ms);
                            due.record_kind = Some(LINK_KIND.to_owned());
                            due.record_id = Some(link_id.clone());
                            due.now = Some(at_ms);
                            due.tool = Some(PAUSE_NOTICE_TOOL.to_owned());
                            schedule_event(&own, &due).await
                        }
                        .boxed()
                    })),
                )
                .await?;
        }
        return Err(wrong());
    }
    let (Some(member), Some(session)) = (member, session) else { return Err(wrong()) };
    ctx.services.passed_attempt(sign_in_email().name, &key).await?;
    if let Some(address) = &address {
        ctx.services.passed_attempt(sign_in_address().name, address).await?;
    }
    let before = live_member(db, &place, &member.contact_id, true).await?;
    if before.status == "invited" || before.joined_at.is_none() {
        let after = put_member(db, &place, &member.contact_id, at_ms, active_write(&before, at_ms)).await?;
        log_member(&ctx, Some(&before), &after);
    }
    event(&ctx, "memberships.signed-in", Some(("contact", &member.contact_id)), signed_in(db, &place, &before, "password").await?);
    let callback = finish(&service, &input, &sign_in, SignInProof::Checked(&session)).await?;
    Ok(json!({ "contactId": member.contact_id, "subject": session.user_id, "signedIn": true, "callbackUrl": callback }))
}

async fn link_for(input: Value, ctx: Ctx, purpose: &'static str) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let done = || json!({ "requested": true });
    let raw_email = input["email"].as_str().unwrap_or("");
    if let Some(address) = &ctx.client_address {
        if ctx.services.count_attempt(link_address().name, address).await?.get("held").is_some() {
            return Ok(kept(&ctx, done()));
        }
    }
    if ctx.services.count_attempt(link_email().name, &js::to_lower(&js::trim(raw_email))).await?.get("held").is_some() {
        return Ok(kept(&ctx, done()));
    }
    match portal_by_slug(db, &place, input["portal"].as_str().unwrap_or("")).await? {
        Some(p) if p.open() => {}
        _ => return Ok(kept(&ctx, done())),
    }
    let Some(contact_id) = member_by_email(db, &place, raw_email).await?.map(|m| m.contact_id) else { return Ok(kept(&ctx, done())) };
    let recent = one(
        db,
        "SELECT id FROM membership_links WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND purpose = $4 AND created_at > $5 LIMIT 1",
        &[text(&place.sub_account_id), text(&place.account_id), text(&contact_id), text(purpose), at(ctx.now() - 60_000)],
    )
    .await?;
    if recent.is_some() {
        return Ok(kept(&ctx, done()));
    }
    request_link(&ctx, db, &place, &contact_id, purpose).await?;
    Ok(done())
}

async fn magic(input: Value, ctx: Ctx) -> Result<Value, Error> {
    link_for(input, ctx, "sign-in").await
}

async fn reset(input: Value, ctx: Ctx) -> Result<Value, Error> {
    link_for(input, ctx, "reset").await
}

async fn invite_again(ctx: &Ctx, contact_id: &str) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let waiting = member_row(db, &place, contact_id, true).await?.is_some_and(|m| is_member(Some(&m)) && m.subject.is_none());
    let moved = if waiting { keep_invited_email(db, &place, contact_id).await? } else { None };
    if let Some(email) = moved {
        let invited = one(
            db,
            "SELECT id FROM membership_links WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND purpose = 'invite' LIMIT 1",
            &[text(&place.sub_account_id), text(&place.account_id), text(contact_id)],
        )
        .await?;
        let other = email_holder(db, &place, &email, HolderOptions { except: Some(contact_id.to_owned()), ..HolderOptions::default() }).await?;
        if invited.is_some() && other.is_none() {
            let link = request_link(ctx, db, &place, contact_id, "invite").await?;
            return Ok(json!({ "linkId": link, "sent": false, "skipped": null }));
        }
    }
    Ok(kept(ctx, json!({ "linkId": null, "sent": false, "skipped": "No invitation waits for another email." })))
}

async fn send(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let record_id = input.get("recordId").and_then(Value::as_str);
    match record_id {
        Some(id) if input.get("recordKind").and_then(Value::as_str) == Some(LINK_KIND) => deliver_link(&ctx, id, false).await,
        Some(id) if input["type"] == CONTACT_UPDATED => invite_again(&ctx, id).await,
        _ => Ok(kept(&ctx, json!({ "linkId": null, "sent": false, "skipped": "The event names no link." }))),
    }
}

async fn notice(input: Value, ctx: Ctx) -> Result<Value, Error> {
    if !take_due(db_of(&ctx)?, input["eventId"].as_str().unwrap_or("")).await? {
        return Ok(kept(&ctx, json!({ "linkId": null, "sent": false, "skipped": "Not due, or taken already." })));
    }
    let record_id = input.get("recordId").and_then(Value::as_str);
    match record_id {
        Some(id) if input.get("recordKind").and_then(Value::as_str) == Some(LINK_KIND) => deliver_link(&ctx, id, true).await,
        _ => Ok(kept(&ctx, json!({ "linkId": null, "sent": false, "skipped": "The event names no link." }))),
    }
}

async fn resend(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = input["contactId"].as_str().unwrap_or("").to_owned();
    require_contacts(&ctx, db, &place, std::slice::from_ref(&contact_id)).await?;
    let member = live_member(db, &place, &contact_id, false).await?;
    let confirmed = match input.get("address").and_then(Value::as_str) {
        Some(address) => ctx.tools().call("contacts.addresses.confirm", json!({ "id": contact_id, "address": address })).await?.into_result()?["confirmed"] == true,
        None => false,
    };
    if let (true, Some(waiting)) = (confirmed_addresses(db, &place, &contact_id).await?.is_empty(), unconfirmed_addresses(db, &place, &contact_id).await?.first()) {
        return Err(invalid_with(&format!("{} Give it as address to say it is.", nobody_confirmed(waiting)), "contactId", "No confirmed email or phone."));
    }
    let purpose = if member.subject.is_none() { "invite" } else { "sign-in" };
    let recent = one(
        db,
        "SELECT id FROM membership_links WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND purpose = $4 AND created_at > $5 LIMIT 1",
        &[text(&place.sub_account_id), text(&place.account_id), text(&contact_id), text(purpose), at(ctx.now() - 60_000)],
    )
    .await?;
    if !confirmed && recent.is_some() {
        return Ok(kept(&ctx, json!({ "contactId": contact_id, "purpose": purpose })));
    }
    if purpose == "invite" {
        keep_invited_email(db, &place, &contact_id).await?;
    }
    request_link(&ctx, db, &place, &contact_id, purpose).await?;
    Ok(json!({ "contactId": contact_id, "purpose": purpose }))
}

fn portal_token() -> VisitorEntry {
    VisitorEntry {
        turnstile: false,
        token: Arc::new(|input: &Value| Some(PublicToken { kind: PORTAL_TOKEN.to_owned(), value: input.get("portal").and_then(Value::as_str).unwrap_or("").to_owned() })),
        host: false,
        portal_host: false,
        form_on: None,
        may_call: Vec::new(),
        own_object: false,
        proves: None,
        allowed_hosts: None,
    }
}

fn view() -> Permission {
    Permission { module: MEMBERSHIPS, action: RoleAction::View }
}

fn link_output() -> z::Schema {
    z::object([("linkId", ID.clone().nullable()), ("sent", z::boolean()), ("skipped", z::string().nullable())])
}

fn link_tool(name: &'static str, title: &'static str, description: &'static str, run: fn(Value, Ctx) -> futures::future::BoxFuture<'static, Result<Value, Error>>) -> Tool {
    record_tool(Tool {
        name,
        title,
        description,
        input: z::object([("portal", z::string().min(1).max(100)), ("email", z::string().max(320))]),
        output: z::object([("requested", z::literal(json!(true)))]),
        tables: vec!["membership_links"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A link sent cannot be called back; it expires by itself."),
        permission: view(),
        principals: vec![PrincipalKind::Visitor],
        visitor: Some(portal_token()),
        attempt_limits: vec![link_address(), link_email()],
        copy: member_data(),
        examples: vec![json!({ "portal": "a5e7905efe404975a8dddcd4", "email": "ada@example.com" })],
        handler: handler(move |input, ctx| run(input, ctx)),
        ..Tool::default()
    })
}

pub fn tools() -> Vec<Tool> {
    let sign_in_tool = record_tool(Tool {
        name: "memberships.auth.sign-in",
        title: "Sign in to the Client Portal",
        description: "A Member signs in to their portal: with their email and password, or with a link they got (an invite or a reset sets their password with newPassword; a sign-in link signs them in, and takes newPassword too when they never set one). Links work once and expire. A wrong password, an unknown address and a staff User get the same reply; repeated wrong passwords for an address slow down and then pause attempts, and the Member is told.",
        input: z::object([
            ("portal", z::string().min(1).max(100)),
            ("email", z::string().max(320).optional()),
            ("password", proof_secret(z::string().max(1000), None).optional()),
            ("link", z::string().min(10).max(200).optional()),
            ("newPassword", not_a_guess(z::string().max(1000)).optional()),
            ("authRequest", z::string().min(1).max(200).optional()),
        ]),
        output: z::object([("contactId", ID.clone()), ("subject", z::string()), ("signedIn", z::literal(json!(true))), ("callbackUrl", z::string().nullable())]),
        tables: vec!["membership_members", "membership_links"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A sign-in cannot be undone; remove the Member to end their access."),
        not_shown_once: vec!["subject"],
        permission: view(),
        principals: vec![PrincipalKind::Visitor],
        visitor: Some(portal_token()),
        attempt_limits: vec![sign_in_email(), sign_in_address()],
        copy: member_data(),
        examples: vec![json!({ "portal": "a5e7905efe404975a8dddcd4", "email": "ada@example.com", "password": "correct horse battery" })],
        handler: handler(sign_in),
        ..Tool::default()
    });
    let magic_tool = link_tool(
        "memberships.auth.magic-link",
        "Send a sign-in link",
        "Sends a Member a one-time sign-in link for their portal that works for 15 minutes, asked for on the portal with their email: the answer is the same for any address. Staff resend a Member's link with memberships.links.resend.",
        |input, ctx| magic(input, ctx).boxed(),
    );
    let reset_tool = link_tool(
        "memberships.auth.reset-password",
        "Send a password reset link",
        "Sends a Member a single-use link to set a new password for their portal, which works for an hour; using it ends their other sessions. The answer is the same for any address.",
        |input, ctx| reset(input, ctx).boxed(),
    );
    let send_tool = record_tool(Tool {
        name: "memberships.links.send",
        title: "Send a portal link",
        description: "The platform's own job: once an invite, a sign-in link or a reset is asked for, gives the link its secret (keeping only its SHA-256) and sends it to the Member's own stored email (or phone) through conversations.send, as an informational portal message, once per link. When the email of somebody invited changes before they ever signed in, asks for a new invite to go there.",
        input: event_job_input(),
        output: link_output(),
        tables: vec!["membership_links", "membership_members", "messages"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A message sent cannot be taken back."),
        principals: vec![PrincipalKind::System],
        permission: view(),
        copy: member_data(),
        on_events: vec![LINK_REQUESTED, CONTACT_UPDATED],
        when_paused: Some(WhenPaused::Hold),
        platform_calls: [&["conversations.send"], PORTAL_URL_CALLS.as_slice()].concat(),
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": LINK_REQUESTED, "recordKind": LINK_KIND, "recordId": EXAMPLE_ID })],
        handler: handler(send),
        ..Tool::default()
    });
    let notice_tool = record_tool(Tool {
        name: PAUSE_NOTICE_TOOL,
        title: "Tell a Member sign-in is paused",
        description: "For the platform's timers only: once wrong passwords pause sign-in for a Member's address, emails the Member once that sign-in is paused, with a one-time sign-in link (15 minutes) to sign in instead, through conversations.send as an informational portal message.",
        input: due_event(),
        output: link_output(),
        tables: vec!["membership_links", "messages"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A message sent cannot be taken back."),
        principals: vec![PrincipalKind::System],
        permission: view(),
        copy: member_data(),
        platform_calls: [&["conversations.send"], PORTAL_URL_CALLS.as_slice()].concat(),
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": PAUSED, "recordKind": LINK_KIND, "recordId": EXAMPLE_ID, "data": {}, "activityId": null, "occurredAt": "2026-11-08T09:00:00.000Z" })],
        handler: handler(notice),
        ..Tool::default()
    });
    let resend_tool = record_tool(Tool {
        name: RESEND,
        title: "Resend a Member's sign-in link",
        description: "Sends a Member a new link: their invite again (7 days) while they have not chosen a password, else a one-time sign-in link (15 minutes). One a minute at most; more are kept without a second message.",
        input: z::object([
            ("contactId", ID.clone()),
            ("address", z::string().trim().min(1).max(320).optional().describe("Their email or phone on file that nobody has confirmed: says it is theirs, so the link can go there.")),
        ]),
        output: z::object([("contactId", ID.clone()), ("purpose", z::enumeration(&["invite", "sign-in"]))]),
        tables: vec!["membership_links", "membership_members"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A link sent cannot be called back; it expires by itself."),
        takes_away: TakesAway::when(|input| input.get("address").is_some()),
        includes: vec!["contacts.addresses.confirm"],
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::Create },
        copy: member_data(),
        examples: vec![json!({ "contactId": EXAMPLE_ID })],
        handler: handler(resend),
        ..Tool::default()
    });
    vec![sign_in_tool, magic_tool, reset_tool, send_tool, notice_tool, resend_tool]
}
