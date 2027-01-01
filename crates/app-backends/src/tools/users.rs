// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use madops_base::context::{BusinessEventInput, CallResult, ChangeLine, Ctx, NestedCallOptions, kept};
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::event_jobs::event_job_input;
use madops_base::identity::crypto::{random_bytes, sha256_hex};
use madops_base::identity::{SCOPED_PREFIX, lock_sign_in, password_too_long};
use madops_base::ids::new_id;
use madops_base::json::iso_ms;
use madops_base::kit::{AttemptRule, NewPublicToken, add_public_token, bearer_text, define_attempt_limit, new_bearer};
use madops_base::record::country::place_language;
use madops_base::record::{EXAMPLE_ID, Place, changed, db_of, input_key, not_found, one, place_of, read_cursor, reads_contacts, record_tool, text, write_cursor};
use madops_base::shared::{HIDDEN_ADDRESS, is_email_shaped};
use madops_base::shared::js::{len16, slice, to_lower, trim};
use madops_base::shared::wallet_refusal::is_wallet_stop;
use madops_base::shared::words;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, AttemptLimit, Permission, PublicToken, RoleAction, SensitiveKind, Sensitivity, TakesAway, Tool, UndoRule, VisitorEntry, handler, WhenPaused};
use madops_base::typed_secrets::{not_a_guess, proof_secret};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::access::Caller;
use crate::deps::{AppUserPasswords, Opened, PasswordPlace, iso_now, open_backend, passwords};
use crate::schemas::{app_user, id, page_input};
use crate::store::{
    MODULE, USER_KIND, UserRecord, UserState, change_user, client_of, insert_user, list_users, load_backend, load_user, project_of, user_by_email, user_state_of, within_limit,
};
use crate::tools::rows::{APP_DATA, project_object, project_token};
use crate::values::refuse_one;

pub const LINK_TOKEN: &str = "sites.backend-link";
pub const LINK_REQUESTED: &str = "sites.backend.link.requested";
pub const LINK_KIND: &str = "sites-backend-link";

pub const SESSION_TOOLS: [&str; 6] = [
    "sites.backend.rows.list",
    "sites.backend.rows.write",
    "sites.backend.functions.invoke",
    "sites.backend.users.me",
    "sites.backend.users.sign-out",
    "sites.backend.users.delete-self",
];

const HOUR_MS: i64 = 3_600_000;
const DAY_MS: i64 = 86_400_000;
const LINK_TOKEN_LIFETIME: i64 = 30 * DAY_MS;
const SESSION_LIFETIME: i64 = 30 * DAY_MS;
const SIGN_UPS_PER_HOUR: i64 = 20;
const PAUSED: &str = "Too many attempts: sign-in is paused for a while. Try again later.";
const LINKS_QUIET: &str = "Nothing is sent past this limit, and the answer is the same.";

fn link_lifetime(purpose: &str) -> i64 {
    if purpose == "confirm" { 24 * HOUR_MS } else { HOUR_MS }
}

fn sign_in_email() -> AttemptLimit {
    define_attempt_limit("sites.backend.sign-in.email", "place", AttemptRule { slow_after: Some(5), pause_after: 10, pause_ms: 15 * 60_000, quiet_ms: 365 * DAY_MS }, "refuse", "reset", PAUSED)
}

fn sign_in_address() -> AttemptLimit {
    define_attempt_limit("sites.backend.sign-in.address", "place", AttemptRule { slow_after: None, pause_after: 50, pause_ms: 15 * 60_000, quiet_ms: HOUR_MS }, "refuse", "give-back", PAUSED)
}

fn link_address() -> AttemptLimit {
    define_attempt_limit("sites.backend.links.address", "place", AttemptRule { slow_after: None, pause_after: 5, pause_ms: HOUR_MS, quiet_ms: HOUR_MS }, "quiet", "none", LINKS_QUIET)
}

fn link_email() -> AttemptLimit {
    define_attempt_limit("sites.backend.links.email", "place", AttemptRule { slow_after: None, pause_after: 5, pause_ms: DAY_MS, quiet_ms: DAY_MS }, "quiet", "none", LINKS_QUIET)
}

async fn links_held(ctx: &Ctx, email: &str) -> Result<bool, Error> {
    if let Some(address) = &ctx.client_address
        && ctx.services.count_attempt(link_address().name, address).await?.get("held").is_some()
    {
        return Ok(true);
    }
    Ok(ctx.services.count_attempt(link_email().name, email).await?.get("held").is_some())
}

fn wrong() -> ToolError {
    ToolError::new(ErrorCode::Unauthenticated, "The email or password is wrong.")
}

fn user_out(row: &UserRecord) -> Value {
    json!({ "id": row.id, "email": row.email, "confirmed": row.confirmed_at.is_some(), "contactId": row.contact_id, "createdAt": row.created_at })
}

fn email_of(raw: &str) -> Result<String, ToolError> {
    let email = to_lower(trim(raw));
    if len16(&email) > 320 || !is_email_shaped(&email) {
        return Err(refuse_one("email", format!("\"{}\" is not an email address.", slice(raw, 0, Some(320)))));
    }
    Ok(email)
}

fn random_text() -> String {
    URL_SAFE_NO_PAD.encode(random_bytes(32))
}

fn password_nobody_knows() -> String {
    format!("{}Aa1!", random_text())
}

fn strong_enough(password: &str, path: &str) -> Result<(), ToolError> {
    if len16(password) < 8 {
        return Err(refuse_one(path, "Choose a password of at least 8 characters."));
    }
    if let Some(problem) = password_too_long(password) {
        return Err(refuse_one(path, problem));
    }
    Ok(())
}

fn at_of(place: &Place, portal_id: &str) -> PasswordPlace {
    PasswordPlace { account_id: place.account_id.clone(), organization_id: portal_id.to_owned() }
}

fn event(type_: &str, record_kind: Option<&str>, record_id: Option<&str>, data: Value) -> BusinessEventInput {
    let data = match data {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    BusinessEventInput { record_kind: record_kind.map(str::to_owned), record_id: record_id.map(str::to_owned), ..BusinessEventInput::new(type_, data) }
}

async fn start_session(ctx: &Ctx, db: &Db, place: &Place, user: &UserRecord) -> Result<String, Error> {
    let secret = format!("{SCOPED_PREFIX}{}", random_text());
    db.query(
        "INSERT INTO app_backend_sessions (sub_account_id, account_id, id, user_id, project_id, session_sha256, expires_at, created_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(new_id()),
            text(&user.id),
            text(&user.project_id),
            text(sha256_hex(&secret)),
            text(iso_ms(ctx.now() + SESSION_LIFETIME)),
            text(iso_ms(ctx.now())),
        ],
    )
    .await?;
    Ok(secret)
}

async fn request_link(ctx: &Ctx, db: &Db, place: &Place, user: &UserRecord, purpose: &str) -> Result<(), Error> {
    let id = new_id();
    db.query(
        "INSERT INTO app_backend_links (sub_account_id, account_id, id, user_id, purpose, expires_at, created_at) VALUES ($1, $2, $3, $4, $5, $6, $7)",
        &[text(&place.sub_account_id), text(&place.account_id), text(&id), text(&user.id), text(purpose), text(iso_ms(ctx.now() + link_lifetime(purpose))), text(iso_ms(ctx.now()))],
    )
    .await?;
    ctx.activity.event(event(LINK_REQUESTED, Some(LINK_KIND), Some(&id), json!({ "purpose": purpose })));
    Ok(())
}

const USER_REMOVED: &str = "sites.backend.user.removed";
const LINK_SENT: &str = "sites.backend.link.sent";
const LINK_NOT_SENT: &str = "sites.backend.link.not-sent";
const USER_DELETED: &str = "sites.backend.user.deleted";
const SIGNED_OUT: &str = "sites.backend.signed-out";

fn access_ended(ctx: &Ctx, type_: &str, user_id: &str, project_id: &str, at: &str) {
    ctx.activity.event(event(type_, Some(USER_KIND), Some(user_id), json!({ "userId": user_id, "projectId": project_id, "at": at })));
}

async fn own_user<'a>(ctx: &'a Ctx, project_id: &str, lock: bool) -> Result<(Opened<'a>, UserRecord), Error> {
    let opened = open_backend(ctx, project_id, false).await?;
    let Caller::AppUser { user_id } = &opened.caller else { return Err(not_found().into()) };
    let Some(user) = load_user(opened.db, &opened.place, user_id, lock).await? else { return Err(not_found().into()) };
    Ok((opened, user))
}

async fn project_name(db: &Db, place: &Place, project_id: &str) -> Result<String, Error> {
    let row = one(db, "SELECT name FROM sites_projects WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[text(&place.sub_account_id), text(&place.account_id), text(project_id)]).await?;
    Ok(row.and_then(|r| r.str("name")).unwrap_or_else(|| "the app".to_owned()))
}

fn passwords_or_fail() -> Result<Arc<dyn AppUserPasswords>, ToolError> {
    passwords().ok_or_else(|| ToolError::new(ErrorCode::Unauthenticated, "Sign-in is not available here."))
}

fn str_of<'a>(input: &'a Value, key: &str) -> &'a str {
    input.get(key).and_then(Value::as_str).unwrap_or("")
}

fn link_token() -> VisitorEntry {
    VisitorEntry { token: Arc::new(|input: &Value| Some(PublicToken { kind: LINK_TOKEN.to_owned(), value: str_of(input, "token").to_owned() })), ..project_token() }
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let opened = open_backend(&ctx, str_of(&input, "projectId"), false).await?;
    let limit = input.get("limit").and_then(Value::as_f64).map_or(50, |n| n as i64);
    let key = input_key("sites.backend.users.list", &input);
    let offset = match input.get("cursor").and_then(Value::as_str) {
        None => 0,
        Some(cursor) => read_cursor(cursor, &key)?,
    };
    let found = list_users(opened.db, &opened.place, &opened.backend.project_id, limit, offset).await?;
    let more = found.len() as i64 > limit;
    let reads = reads_contacts(&ctx, &opened.place).await?;
    let mut users: Vec<Value> = found.iter().take(limit as usize).map(user_out).collect();
    for user in users.iter_mut().filter(|_| !reads) {
        user["email"] = json!(HIDDEN_ADDRESS);
    }
    Ok(json!({ "users": users, "cursor": if more { Some(write_cursor(offset + limit, &key)) } else { None } }))
}

pub fn list_tool() -> Tool {
    let page: Vec<(&str, z::Schema)> = [("projectId", id())].into_iter().chain(page_input()).collect();
    record_tool(Tool {
        name: "sites.backend.users.list",
        title: "List an app's users",
        description: "Lists the people signed up to a site project's backend, newest first: their email, whether they confirmed it, and the Contact they are linked to, if any.",
        input: z::object(page),
        output: z::object([("users", z::array(app_user())), ("cursor", z::string().nullable())]),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        copy: APP_DATA,
        examples: vec![json!({ "projectId": EXAMPLE_ID })],
        handler: handler(list),
        ..Tool::default()
    })
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let opened = open_backend(&ctx, str_of(&input, "projectId"), false).await?;
    let (db, place, now, backend) = (opened.db, &opened.place, &opened.now, &opened.backend);
    let user = load_user(db, place, str_of(&input, "userId"), true).await?;
    let Some(user) = user.filter(|u| u.project_id == backend.project_id && u.status != "deleted") else { return Err(not_found().into()) };
    if user.status == "removed" {
        return Ok(kept(&ctx, user_out(&user)));
    }
    let saved = change_user(&ctx, db, place, &user, &UserState { status: "removed".to_owned(), ..user_state_of(&user) }, now).await?;
    access_ended(&ctx, USER_REMOVED, &user.id, &backend.project_id, now);
    if let (Some(subject), Some(service)) = (&user.subject, passwords()) {
        service.end_sessions(&place.account_id, subject).await?;
    }
    Ok(user_out(&saved))
}

pub fn remove_tool() -> Tool {
    record_tool(Tool {
        name: "sites.backend.users.remove",
        title: "Remove an app's user",
        description: "Removes someone from a site project's app: their sign-in ends at once and they can sign up again. Their rows stay. Undo puts them back.",
        input: z::object([("projectId", id()), ("userId", id())]),
        output: app_user(),
        tables: vec!["app_backend_users", "app_backend_sessions"],
        action_class: ActionClass::Reversible,
        takes_away: TakesAway::Yes,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        ends_access: Some(("journaled", USER_REMOVED)),
        copy: APP_DATA,
        examples: vec![json!({ "projectId": EXAMPLE_ID, "userId": EXAMPLE_ID })],
        handler: handler(remove),
        ..Tool::default()
    })
}

async fn sign_up(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let opened = open_backend(&ctx, str_of(&input, "projectId"), false).await?;
    let (db, place, now, backend) = (opened.db, &opened.place, &opened.now, &opened.backend);
    if opened.caller != Caller::Visitor {
        return Err(not_found().into());
    }
    let email = email_of(str_of(&input, "email"))?;
    let password = str_of(&input, "password");
    strong_enough(password, "password")?;
    if links_held(&ctx, &email).await? {
        return Ok(kept(&ctx, json!({ "pending": true })));
    }
    let service = passwords_or_fail()?;
    lock_sign_in(db, &place.account_id, &email, &format!("app:{}", backend.project_id)).await?;
    let existing = user_by_email(db, place, &backend.project_id, &email, true).await?;
    if let Some(existing) = existing.as_ref().filter(|e| e.status == "active") {
        ctx.activity.event(event("sites.backend.sign-up-repeated", Some(USER_KIND), Some(&existing.id), json!({})));
        return Ok(json!({ "pending": true }));
    }
    let client = client_of(&ctx);
    if existing.is_none() {
        within_limit(db, place, "app_backend_users", &backend.project_id, client.as_deref(), 1, SIGN_UPS_PER_HOUR, 3600, now, "sign-ups").await?;
    }
    let at = at_of(place, &backend.portal_id);
    let user = match existing {
        Some(existing) => {
            let held = match &existing.subject {
                Some(subject) if service.check_password(&at, &email, password).await?.as_deref() == Some(subject.as_str()) => Some(subject.clone()),
                _ => None,
            };
            let subject = match held {
                Some(subject) => subject,
                None => service.set_password(&at, &email, &password_nobody_knows()).await?,
            };
            db.query(
                "UPDATE app_backend_users SET subject = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                &[text(&place.sub_account_id), text(&place.account_id), text(&existing.id), text(subject)],
            )
            .await?;
            let recent = one(
                db,
                "SELECT id FROM app_backend_links WHERE sub_account_id = $1 AND account_id = $2 AND user_id = $3 AND created_at > $4 LIMIT 1",
                &[text(&place.sub_account_id), text(&place.account_id), text(&existing.id), text(iso_ms(ctx.now() - 60_000))],
            )
            .await?;
            if recent.is_some() {
                ctx.activity.event(event("sites.backend.sign-up-repeated", Some(USER_KIND), Some(&existing.id), json!({})));
                return Ok(json!({ "pending": true }));
            }
            existing
        }
        None => {
            let subject = service.set_password(&at, &email, password).await?;
            let id = new_id();
            let state = UserState { project_id: backend.project_id.clone(), email: email.clone(), contact_id: None, status: "pending".to_owned(), confirmed_at: None };
            let user = insert_user(db, place, &id, &state, Some(&subject), now, client.as_deref()).await?;
            changed(&ctx, USER_KIND, &id, None, (&state.to_json(), 1));
            user
        }
    };
    request_link(&ctx, db, place, &user, "confirm").await?;
    Ok(json!({ "pending": true }))
}

pub fn sign_up_tool() -> Tool {
    record_tool(Tool {
        name: "sites.backend.users.sign-up",
        title: "Sign up to an app",
        description: "A visitor on a published project's pages signs up with an email and password; a link to confirm the email goes to it, which works once for 24 hours. Signing up again sends a new link and never changes the password an unconfirmed address holds: the same one again changes nothing, a different one leaves none, so whoever opens the link chooses one with sites.backend.users.reset-password. The answer is the same whether or not the address has an account. At most five asks an hour from one address and five a day for one email send anything; past them the answer is the same.",
        input: z::object([("projectId", id()), ("email", z::string().max(320)), ("password", not_a_guess(z::string().max(1000)))]),
        output: z::object([("pending", z::boolean())]),
        tables: vec!["app_backend_users", "app_backend_links"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A sign-up sends a link; remove the app user to undo it."),
        permission: Permission { module: MODULE, action: RoleAction::Create },
        principals: vec![PrincipalKind::Visitor],
        visitor: Some(project_token()),
        attempt_limits: vec![link_address(), link_email()],
        copy: APP_DATA,
        examples: vec![json!({ "projectId": EXAMPLE_ID, "email": "ada@example.com", "password": "correct horse battery 42" })],
        handler: handler(sign_up),
        ..Tool::default()
    })
}

struct Link {
    id: String,
    user_id: String,
    purpose: String,
    expires_at: i64,
    used: bool,
}

async fn link_by_token(db: &Db, place: &Place, token: &str) -> Result<Option<Link>, Error> {
    let row = one(
        db,
        "SELECT id, user_id, purpose, expires_at, used_at FROM app_backend_links WHERE sub_account_id = $1 AND account_id = $2 AND link_sha256 = $3 FOR UPDATE",
        &[text(&place.sub_account_id), text(&place.account_id), text(sha256_hex(token))],
    )
    .await?;
    Ok(row.map(|r| Link { id: r.string("id"), user_id: r.string("user_id"), purpose: r.string("purpose"), expires_at: r.ms("expires_at").unwrap_or(0), used: r.str("used_at").is_some() }))
}

async fn confirm(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = iso_now(&ctx);
    let link = link_by_token(db, &place, str_of(&input, "token")).await?;
    let dead = |message: &str| -> Error { refuse_one("token", message).into() };
    let Some(link) = link.filter(|l| !l.used && l.purpose == "confirm") else { return Err(dead("This link does not work any more. Sign up again to get a new link.")) };
    if link.expires_at <= ctx.now() {
        return Err(dead("This link has expired. Sign up again with the same email to get a new link."));
    }
    let user = load_user(db, &place, &link.user_id, true).await?;
    let Some(user) = user.filter(|u| u.status == "pending" || u.status == "active") else { return Err(dead("This link does not work any more. Sign up again to get a new link.")) };
    let backend = load_backend(db, &place, &user.project_id, false).await?;
    let project = project_of(db, &place, &user.project_id, &now).await?;
    let Some(backend) = backend.filter(|_| project == Some(true)) else { return Err(dead("This app is not available any more.")) };
    db.query(
        "UPDATE app_backend_links SET used_at = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(&link.id), text(&now)],
    )
    .await?;
    let mut contact_id = user.contact_id.clone();
    if backend.link_to_contacts && contact_id.is_none() {
        let data = match ctx.tools().call("contacts.upsert", json!({ "email": user.email, "attribution": { "via": "form" } })).await? {
            CallResult::Ok { data, .. } => data,
            CallResult::Err(error) => return Err(error.into()),
        };
        contact_id = match data.get("id") {
            Some(Value::String(id)) => Some(id.clone()),
            _ => data.get("contact").and_then(|c| c.get("id")).and_then(Value::as_str).map(str::to_owned),
        };
    }
    let next = UserState { status: "active".to_owned(), confirmed_at: Some(user.confirmed_at.clone().unwrap_or_else(|| now.clone())), contact_id: contact_id.clone(), ..user_state_of(&user) };
    let saved = if user.status == "active" && user.contact_id == contact_id { user.clone() } else { change_user(&ctx, db, &place, &user, &next, &now).await? };
    let session_token = start_session(&ctx, db, &place, &saved).await?;
    ctx.activity.event(event("sites.backend.signed-in", Some(USER_KIND), Some(&saved.id), json!({ "with": "confirm" })));
    Ok(json!({ "user": user_out(&saved), "sessionToken": session_token }))
}

pub fn confirm_tool() -> Tool {
    record_tool(Tool {
        name: "sites.backend.users.confirm",
        title: "Confirm an app user's email",
        description: "The emailed link's token: confirms the app user's email, links them to the Contact with that email when the author chose so (made if none), and signs them in to that one project. A link works once and for 24 hours; an expired one is refused with a way to get a new link.",
        input: z::object([("token", bearer_text(z::string().min(10).max(200)))]),
        output: z::object([("user", app_user()), ("sessionToken", z::string())]),
        tables: vec!["app_backend_users", "app_backend_links", "app_backend_sessions"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A confirmed email stays confirmed; remove the app user to end their access."),
        shown_once: vec!["sessionToken"],
        permission: Permission { module: MODULE, action: RoleAction::Create },
        principals: vec![PrincipalKind::Visitor],
        visitor: Some(VisitorEntry { may_call: vec!["contacts.upsert"], ..link_token() }),
        copy: APP_DATA,
        examples: vec![json!({ "token": "aW52YWxpZC1leGFtcGxlLXRva2Vu" })],
        handler: handler(confirm),
        ..Tool::default()
    })
}

async fn sign_in(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let opened = open_backend(&ctx, str_of(&input, "projectId"), false).await?;
    let (db, place, backend) = (opened.db, &opened.place, &opened.backend);
    if opened.caller != Caller::Visitor {
        return Err(not_found().into());
    }
    let service = passwords_or_fail()?;
    let email = to_lower(trim(str_of(&input, "email")));
    let address = ctx.client_address.clone();
    let key = format!("{} {email}", backend.portal_id);
    if let Some(address) = &address {
        ctx.services.count_attempt(sign_in_address().name, address).await?;
    }
    ctx.services.count_attempt(sign_in_email().name, &key).await?;
    let at = at_of(place, &backend.portal_id);
    let subject = {
        let (service, email, password) = (service.clone(), email.clone(), str_of(&input, "password").to_owned());
        ctx.read_outside(async move { service.check_password(&at, &email, &password).await }).await?
    };
    let user = user_by_email(db, place, &backend.project_id, &email, false).await?;
    let Some(user) = user.filter(|u| u.status == "active") else { return Err(wrong().into()) };
    let Some(subject) = subject else { return Err(wrong().into()) };
    if user.subject.as_deref() != Some(subject.as_str()) {
        return Err(wrong().into());
    }
    ctx.services.passed_attempt(sign_in_email().name, &key).await?;
    if let Some(address) = &address {
        ctx.services.passed_attempt(sign_in_address().name, address).await?;
    }
    let session_token = start_session(&ctx, db, place, &user).await?;
    ctx.activity.event(event("sites.backend.signed-in", Some(USER_KIND), Some(&user.id), json!({ "with": "password" })));
    Ok(json!({ "user": user_out(&user), "sessionToken": session_token }))
}

pub fn sign_in_tool() -> Tool {
    record_tool(Tool {
        name: "sites.backend.users.sign-in",
        title: "Sign in to an app",
        description: "An app user signs in on a published project's pages with their email and password, and gets a session for that project alone. A wrong password, an unknown address and an unconfirmed one get the same answer; repeated wrong passwords for an address slow down and then pause attempts.",
        input: z::object([("projectId", id()), ("email", z::string().max(320)), ("password", proof_secret(z::string().max(1000), None))]),
        output: z::object([("user", app_user()), ("sessionToken", z::string())]),
        tables: vec!["app_backend_sessions"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A sign-in cannot be undone; remove the app user to end their access."),
        shown_once: vec!["sessionToken"],
        permission: Permission { module: MODULE, action: RoleAction::Create },
        principals: vec![PrincipalKind::Visitor],
        visitor: Some(project_token()),
        attempt_limits: vec![sign_in_email(), sign_in_address()],
        copy: APP_DATA,
        examples: vec![json!({ "projectId": EXAMPLE_ID, "email": "ada@example.com", "password": "correct horse battery 42" })],
        handler: handler(sign_in),
        ..Tool::default()
    })
}

async fn me(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let (_, user) = own_user(&ctx, str_of(&input, "projectId"), false).await?;
    Ok(user_out(&user))
}

pub fn me_tool() -> Tool {
    record_tool(Tool {
        name: "sites.backend.users.me",
        title: "Read your own app account",
        description: "A signed-in app user reads their own account on the project: their email and whether it is linked to a Contact.",
        input: z::object([("projectId", id())]),
        output: app_user(),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        principals: vec![PrincipalKind::Member],
        limited_object: project_object(),
        copy: APP_DATA,
        examples: vec![json!({ "projectId": EXAMPLE_ID })],
        handler: handler(me),
        ..Tool::default()
    })
}

async fn sign_out(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let (opened, user) = own_user(&ctx, str_of(&input, "projectId"), true).await?;
    let (db, place, now) = (opened.db, &opened.place, &opened.now);
    db.query(
        "UPDATE app_backend_sessions SET ended_at = $4 WHERE sub_account_id = $1 AND account_id = $2 AND user_id = $3 AND ended_at IS NULL",
        &[text(&place.sub_account_id), text(&place.account_id), text(&user.id), text(now)],
    )
    .await?;
    db.query(
        "UPDATE app_backend_users SET permission_version = permission_version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(&user.id)],
    )
    .await?;
    access_ended(&ctx, SIGNED_OUT, &user.id, &user.project_id, now);
    Ok(json!({ "signedOut": true }))
}

pub fn sign_out_tool() -> Tool {
    record_tool(Tool {
        name: "sites.backend.users.sign-out",
        title: "Sign out of an app",
        description: "A signed-in app user signs out of the project: every session they hold there ends.",
        input: z::object([("projectId", id())]),
        output: z::object([("signedOut", z::literal(true))]),
        tables: vec!["app_backend_sessions"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Sign in again."),
        permission: Permission { module: MODULE, action: RoleAction::View },
        ends_access: Some(("journaled", SIGNED_OUT)),
        principals: vec![PrincipalKind::Member],
        limited_object: project_object(),
        copy: APP_DATA,
        examples: vec![json!({ "projectId": EXAMPLE_ID })],
        handler: handler(sign_out),
        ..Tool::default()
    })
}

async fn delete_self(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let (opened, user) = own_user(&ctx, str_of(&input, "projectId"), true).await?;
    let (db, place, now, backend) = (opened.db, &opened.place, &opened.now, &opened.backend);
    change_user(&ctx, db, place, &user, &UserState { status: "deleted".to_owned(), ..user_state_of(&user) }, now).await?;
    access_ended(&ctx, USER_DELETED, &user.id, &backend.project_id, now);
    if let (Some(subject), Some(service)) = (&user.subject, passwords()) {
        service.end_sessions(&place.account_id, subject).await?;
    }
    let linked = if user.contact_id.is_none() { "" } else { ", their linked Contact" };
    let name = project_name(db, place, &backend.project_id).await?;
    ctx.activity.event(event(
        "sites.backend.erasure-requested",
        Some(USER_KIND),
        Some(&user.id),
        json!({
            "projectId": backend.project_id,
            "attention": {
                "key": format!("app-user-erasure:{USER_KIND}:{}", user.id),
                "kind": "erasure-request",
                "title": format!("Erasure request: {} deleted their account in {name}", user.email),
                "detail": format!("Erase their account{linked} and the rows they own within the legal deadline, or keep what the law requires"),
                "about": { "kind": USER_KIND, "id": user.id },
                "fix": { "label": "Erase their data", "tool": "sites.backend.users.erase", "input": { "projectId": backend.project_id, "userId": user.id }, "url": null },
                "right": { "module": MODULE, "action": "delete" },
            },
        }),
    ));
    Ok(json!({ "deleted": true, "kept": format!("{name} keeps your rows until it completes your erasure request, as the law allows.") }))
}

pub fn delete_self_tool() -> Tool {
    record_tool(Tool {
        name: "sites.backend.users.delete-self",
        title: "Delete your app account",
        description: "A signed-in app user deletes their own account on the project: their sign-in ends at once and they can no longer use the app; the business gets an erasure request for their data in Needs attention, and completes it by erasing them (sites.backend.users.erase).",
        input: z::object([("projectId", id())]),
        output: z::object([("deleted", z::literal(true)), ("kept", z::string())]),
        tables: vec!["app_backend_users", "app_backend_sessions"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A deleted account cannot be restored by its owner; they can sign up again."),
        permission: Permission { module: MODULE, action: RoleAction::Delete },
        ends_access: Some(("journaled", USER_DELETED)),
        principals: vec![PrincipalKind::Member],
        limited_object: project_object(),
        copy: APP_DATA,
        examples: vec![json!({ "projectId": EXAMPLE_ID })],
        handler: handler(delete_self),
        ..Tool::default()
    })
}

async fn erase(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let opened = open_backend(&ctx, str_of(&input, "projectId"), false).await?;
    let (db, place, now, backend) = (opened.db, &opened.place, &opened.now, &opened.backend);
    let user = load_user(db, place, str_of(&input, "userId"), true).await?;
    let Some(user) = user.filter(|u| u.project_id == backend.project_id) else { return Err(not_found().into()) };
    let erased = erase_user(&ctx, db, place, &user, now).await?;
    Ok(json!({ "userId": user.id, "rowsErased": erased }))
}

pub fn erase_tool() -> Tool {
    record_tool(Tool {
        name: "sites.backend.users.erase",
        title: "Erase an app user's data",
        description: "Erases an app user of a site project for good, on their request: their account (its email blanked) and every row they own. A linked Contact is erased with contacts.erase. It cannot be undone; an internal agent needs a person's approval.",
        input: z::object([("projectId", id()), ("userId", id())]),
        output: z::object([("userId", id()), ("rowsErased", z::number().int())]),
        tables: vec!["app_backend_users", "app_backend_rows", "app_backend_sessions"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Erasure is permanent."),
        sensitive: Some(Sensitivity::always(SensitiveKind::Permanent)),
        permission: Permission { module: MODULE, action: RoleAction::Delete },
        copy: APP_DATA,
        examples: vec![json!({ "projectId": EXAMPLE_ID, "userId": EXAMPLE_ID })],
        handler: handler(erase),
        ..Tool::default()
    })
}

async fn send(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let names_link = input.get("recordKind").and_then(Value::as_str) == Some(LINK_KIND);
    let record_id = input.get("recordId").and_then(Value::as_str).map(str::to_owned);
    let nothing = |skipped: &str| -> Value {
        let link_id = if names_link { input.get("recordId").cloned().unwrap_or(Value::Null) } else { Value::Null };
        kept(&ctx, json!({ "linkId": link_id, "sent": false, "skipped": skipped }))
    };
    let Some(record_id) = record_id.filter(|_| names_link) else { return Ok(nothing("The event names no link.")) };
    let link = one(
        db,
        "SELECT id, user_id, purpose, expires_at, used_at, sent_at FROM app_backend_links WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE",
        &[text(&place.sub_account_id), text(&place.account_id), text(&record_id)],
    )
    .await?;
    let Some(link) = link.filter(|l| l.str("sent_at").is_none() && l.str("used_at").is_none() && l.ms("expires_at").unwrap_or(0) > ctx.now()) else {
        return Ok(nothing("The link is gone, used, expired or sent already."));
    };
    let (link_id, purpose) = (link.string("id"), link.string("purpose"));
    let reset = purpose == "reset";
    let user = load_user(db, &place, &link.string("user_id"), false).await?;
    let Some(user) = user.filter(|u| u.status == if reset { "active" } else { "pending" }) else {
        return Ok(nothing(if reset { "The app user is gone." } else { "The app user is gone or confirmed already." }));
    };
    let shown = match ctx.tools().call("sites.projects.get", json!({ "id": user.project_id })).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(_) => return Ok(nothing("The project is gone.")),
    };
    let Some(base) = shown.get("live").and_then(|l| l.get("url")).and_then(Value::as_str).map(str::to_owned) else { return Ok(nothing("The project is not published.")) };
    let secret = new_bearer();
    let language = place_language(db, &place).await?;
    let name = shown.get("name").and_then(Value::as_str).map_or_else(|| words::words(language, "server.appUser.theApp", &[]), str::to_owned);
    let base = if base.ends_with('/') { base } else { format!("{base}/") };
    let url = format!("{base}?token={secret}&for={purpose}");
    let (subject, label, note) = if reset {
        ("server.appUser.resetSubject", "server.account.newPasswordAction", "server.appUser.resetNote")
    } else {
        ("server.account.confirmSubject", "server.account.confirmAction", "server.appUser.confirmNote")
    };
    let say = |key: &str| words::words(language, key, &[("name", &name), ("brand", &name)]);
    let message = json!({
        "to": user.email,
        "subject": say(subject),
        "text": format!("{}\n\n{}", words::labelled(language, &say(label), &url), say(note)),
        "purpose": "informational:app-access",
        "system": { "lang": language, "action": { "label": say(label), "url": url } },
    });
    let result = ctx.tools().call_with("email.send", message, NestedCallOptions { key: Some(format!("link-{link_id}")), ..NestedCallOptions::default() }).await?;
    let refused = match result {
        CallResult::Err(error) if matches!(error.code, ErrorCode::InvalidInput | ErrorCode::Forbidden | ErrorCode::NotFound) => error.message,
        CallResult::Err(error) => return Err(error.into()),
        CallResult::Ok { data, .. }
            if matches!(data.get("status").and_then(Value::as_str), Some("blocked" | "failed")) && !is_wallet_stop(data.get("blockReason").and_then(Value::as_str)) =>
        {
            data.get("statusDetail").and_then(Value::as_str).unwrap_or("Our sending stopped it.").to_owned()
        }
        CallResult::Ok { .. } => {
            db.query(
                "UPDATE app_backend_links SET link_sha256 = $4, sent_at = $5 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                &[text(&place.sub_account_id), text(&place.account_id), text(&link_id), text(sha256_hex(&secret)), text(iso_ms(ctx.now()))],
            )
            .await?;
            add_public_token(db, &NewPublicToken { kind: LINK_TOKEN.to_owned(), value: Some(secret.clone()), expires_at: Some(ctx.now() + LINK_TOKEN_LIFETIME), plain: false }).await?;
            ctx.activity.event(event(LINK_SENT, Some(LINK_KIND), Some(&link_id), json!({ "attentionResolved": format!("app-link:{}", user.id) })));
            return Ok(json!({ "linkId": link_id, "sent": true, "skipped": null }));
        }
    };
    db.query(
        "UPDATE app_backend_links SET expires_at = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(&link_id), text(iso_ms(ctx.now()))],
    )
    .await?;
    let what = if reset { "password link" } else { "confirmation link" };
    ctx.activity.event(event(
        LINK_NOT_SENT,
        Some(LINK_KIND),
        Some(&link_id),
        json!({
            "reason": refused,
            "attention": {
                "key": format!("app-link:{}", user.id),
                "kind": "app-link-email-failed",
                "title": format!("The {what} for {name} did not go to {}", user.email),
                "detail": format!("{refused} {} can ask for a new link on {name}'s sign-in page once this is fixed.", user.email),
                "about": null,
                "fix": { "label": format!("Open {name}"), "tool": null, "input": null, "url": format!("/s/{}/sites/{}", place.sub_account_id, user.project_id) },
                "deadline": null,
                "right": { "module": MODULE, "action": "view" },
            },
        }),
    ));
    Ok(json!({ "linkId": link_id, "sent": false, "skipped": refused }))
}

pub fn send_tool() -> Tool {
    record_tool(Tool {
        name: "sites.backend.links.send",
        title: "Send an app user's link",
        description: "The platform's own job: once a confirmation link is asked for, gives it its secret (keeping only its SHA-256) and emails it to the app user's address once, as an informational message from the business. The link counts as sent only once our sending takes the email, including one held until the Wallet is topped up: one it stops (a bounced or suppressed address) leaves the link unsent and tells the business in Needs attention, and one that cannot be taken yet (a limit, a passing failure) fails the job, so it is sent once it can.",
        input: event_job_input(),
        output: z::object([("linkId", id().nullable()), ("sent", z::boolean()), ("skipped", z::string().nullable())]),
        tables: vec!["app_backend_links"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("An email sent cannot be taken back."),
        principals: vec![PrincipalKind::System],
        permission: Permission { module: MODULE, action: RoleAction::View },
        copy: APP_DATA,
        on_events: vec![LINK_REQUESTED],
        when_paused: Some(WhenPaused::Hold),
        platform_calls: vec!["email.send", "sites.projects.get"],
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": LINK_REQUESTED, "recordKind": LINK_KIND, "recordId": EXAMPLE_ID })],
        handler: handler(send),
        ..Tool::default()
    })
}

async fn reset_ask(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let opened = open_backend(&ctx, str_of(&input, "projectId"), false).await?;
    let (db, place, backend) = (opened.db, &opened.place, &opened.backend);
    if opened.caller != Caller::Visitor {
        return Err(not_found().into());
    }
    let email = to_lower(trim(str_of(&input, "email")));
    if links_held(&ctx, &email).await? {
        return Ok(kept(&ctx, json!({ "sent": true })));
    }
    let user = user_by_email(db, place, &backend.project_id, &email, true).await?;
    let active = user.filter(|u| u.status == "active");
    let recent = match &active {
        Some(user) => one(
            db,
            "SELECT id FROM app_backend_links WHERE sub_account_id = $1 AND account_id = $2 AND user_id = $3 AND purpose = 'reset' AND created_at > $4 LIMIT 1",
            &[text(&place.sub_account_id), text(&place.account_id), text(&user.id), text(iso_ms(ctx.now() - 60_000))],
        )
        .await?
        .is_some(),
        None => false,
    };
    match active {
        Some(user) if !recent => request_link(&ctx, db, place, &user, "reset").await?,
        _ => ctx.activity.event(event("sites.backend.reset-asked", None, None, json!({ "projectId": backend.project_id }))),
    }
    Ok(json!({ "sent": true }))
}

pub fn reset_ask_tool() -> Tool {
    record_tool(Tool {
        name: "sites.backend.users.reset-password",
        title: "Ask for a new app password",
        description: "An app user who forgot their password asks on the project's pages for a link to choose a new one, emailed to their address; it works once, for an hour. The answer is the same whether or not the address has an account, and one link a minute goes at most, from five asks an hour from one address and five a day for one email.",
        input: z::object([("projectId", id()), ("email", z::string().max(320))]),
        output: z::object([("sent", z::literal(true))]),
        tables: vec!["app_backend_links"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A link sent cannot be called back; it expires by itself."),
        permission: Permission { module: MODULE, action: RoleAction::Create },
        principals: vec![PrincipalKind::Visitor],
        visitor: Some(project_token()),
        attempt_limits: vec![link_address(), link_email()],
        copy: APP_DATA,
        examples: vec![json!({ "projectId": EXAMPLE_ID, "email": "ada@example.com" })],
        handler: handler(reset_ask),
        ..Tool::default()
    })
}

async fn reset_set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = iso_now(&ctx);
    let service = passwords_or_fail()?;
    let dead = |message: &str| -> Error { refuse_one("token", message).into() };
    let link = link_by_token(db, &place, str_of(&input, "token")).await?;
    let Some(link) = link.filter(|l| !l.used && l.purpose == "reset") else { return Err(dead("This link does not work any more. Ask for a new one.")) };
    if link.expires_at <= ctx.now() {
        return Err(dead("This link has expired. Ask for a new one."));
    }
    let new_password = str_of(&input, "newPassword");
    strong_enough(new_password, "newPassword")?;
    let user = load_user(db, &place, &link.user_id, true).await?;
    let backend = match &user {
        Some(user) => load_backend(db, &place, &user.project_id, false).await?,
        None => None,
    };
    let (Some(user), Some(backend)) = (user.filter(|u| u.status == "active"), backend) else { return Err(dead("This link does not work any more. Ask for a new one.")) };
    if project_of(db, &place, &user.project_id, &now).await? != Some(true) {
        return Err(dead("This link does not work any more. Ask for a new one."));
    }
    let subject = service.set_password(&at_of(&place, &backend.portal_id), &user.email, new_password).await?;
    if let Some(old) = &user.subject {
        service.end_sessions(&place.account_id, old).await?;
    }
    db.query(
        "UPDATE app_backend_links SET used_at = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(&link.id), text(&now)],
    )
    .await?;
    db.query(
        "UPDATE app_backend_sessions SET ended_at = coalesce(ended_at, $4::timestamptz) WHERE sub_account_id = $1 AND account_id = $2 AND user_id = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(&user.id), text(&now)],
    )
    .await?;
    db.query(
        "UPDATE app_backend_users SET subject = $4, permission_version = permission_version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(&user.id), text(subject)],
    )
    .await?;
    let fresh = load_user(db, &place, &user.id, false).await?.unwrap_or_else(|| user.clone());
    let session_token = start_session(&ctx, db, &place, &fresh).await?;
    ctx.activity.event(event("sites.backend.password-reset", Some(USER_KIND), Some(&user.id), json!({})));
    Ok(json!({ "user": user_out(&fresh), "sessionToken": session_token }))
}

pub fn reset_set_tool() -> Tool {
    record_tool(Tool {
        name: "sites.backend.users.set-password",
        title: "Choose a new app password",
        description: "The emailed reset link's token and a new password: sets it with the sign-in service, ends every other session the app user holds, and signs them in to that one project. A link works once and for an hour; an expired one is refused with a way to ask for a new one.",
        input: z::object([("token", bearer_text(z::string().min(10).max(200))), ("newPassword", not_a_guess(z::string().max(1000)))]),
        output: z::object([("user", app_user()), ("sessionToken", z::string())]),
        tables: vec!["app_backend_users", "app_backend_links", "app_backend_sessions"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A new password stays; choose another with a new link."),
        shown_once: vec!["sessionToken"],
        permission: Permission { module: MODULE, action: RoleAction::Create },
        principals: vec![PrincipalKind::Visitor],
        visitor: Some(link_token()),
        copy: APP_DATA,
        examples: vec![json!({ "token": "aW52YWxpZC1leGFtcGxlLXRva2Vu", "newPassword": "correct horse battery 43" })],
        handler: handler(reset_set),
        ..Tool::default()
    })
}

pub async fn erase_user(ctx: &Ctx, db: &Db, place: &Place, user: &UserRecord, now: &str) -> Result<i64, Error> {
    let args = [text(&place.sub_account_id), text(&place.account_id), text(&user.id), text(now)];
    let gone = db
        .query(
            "UPDATE app_backend_rows SET data = '{}'::jsonb, deleted_at = coalesce(deleted_at, $4::timestamptz), version = version + 1
      WHERE sub_account_id = $1 AND account_id = $2 AND owner_id = $3 RETURNING id",
            &args,
        )
        .await?
        .len() as i64;
    db.query(
        "UPDATE app_backend_users SET email = 'erased@erased.invalid', subject = NULL, status = 'deleted', permission_version = permission_version + 1, version = version + 1, updated_at = $4
      WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &args,
    )
    .await?;
    db.query("UPDATE app_backend_sessions SET ended_at = coalesce(ended_at, $4::timestamptz) WHERE sub_account_id = $1 AND account_id = $2 AND user_id = $3", &args).await?;
    db.query("UPDATE app_backend_links SET used_at = coalesce(used_at, $4::timestamptz) WHERE sub_account_id = $1 AND account_id = $2 AND user_id = $3", &args).await?;
    let after = json!({ "erasedAt": now, "rows": gone });
    ctx.activity.change(ChangeLine::new("sites-backend-erasure", &user.id, None, after.as_object().cloned(), None, user.version + 1));
    ctx.activity.event(event("sites.backend.user-erased", Some(USER_KIND), Some(&user.id), json!({ "attentionResolved": format!("app-user-erasure:{USER_KIND}:{}", user.id) })));
    Ok(gone)
}

pub fn tools() -> Vec<Tool> {
    vec![
        list_tool(),
        remove_tool(),
        sign_up_tool(),
        confirm_tool(),
        sign_in_tool(),
        me_tool(),
        sign_out_tool(),
        delete_self_tool(),
        erase_tool(),
        send_tool(),
        reset_ask_tool(),
        reset_set_tool(),
    ]
}
