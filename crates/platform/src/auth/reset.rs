// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::identity::crypto::random_b64url;
use madops_base::identity::password_too_long;
use madops_base::identity::provider::SignInError;
use madops_base::js::encode_uri_component;
use madops_base::json::iso_ms;
use madops_base::kit::{bearer_text, not_a_guess};
use madops_base::record::{invalid, not_found};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use super::common::{At, brand_of, claim_is, claim_number, claim_text, claims_of, host_visitor, link_key, passwords, sign_in_host_of, text_of, trimmed_lower, unauthenticated};
use super::reset_entries::{ResetTenant, SESSIONS_ENDED, reset_entry_id, reset_event, reset_line};
use super::sessions::{contacts_view, tool, visitor_or_user};
use crate::sign_in::{
    EMAIL_CONFIRM_LINK, EMAIL_CONFIRM_REQUESTED, EMAIL_UNCONFIRMED, EMAIL_UNCONFIRMED_KIND, PASSWORD_UNCHOSEN, SignInUser, Who, email_attempt_key, email_confirm_again, email_unconfirmed, given_by_copy,
    reset_address, reset_email, sign_in_email, sign_in_marked, sign_in_user, staff_realm,
};
use crate::store::delete_on_migrator;
use crate::util::{PASSWORD_RESET, PEOPLE, hash, instant, migrator, platform_of, platform_tool, request_host, require_user};

async fn held(ctx: &Ctx, name: &str, key: &str) -> Result<bool, Error> {
    Ok(ctx.services.count_attempt(name, key).await?.get("held").is_some())
}

async fn reset_request(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let host = request_host(&ctx).await?;
    let email = trimmed_lower(text_of(&input, "email").unwrap_or_default());
    let p = platform_of(&ctx)?;
    let m = migrator(&p).await?;
    let quiet = staff_realm(&m, &ctx.tenant.account_id).await?
        || match &ctx.client_address {
            Some(address) => held(&ctx, reset_address().name, address).await?,
            None => false,
        }
        || held(&ctx, reset_email().name, &email_attempt_key(host.as_deref().unwrap_or(""), &email)).await?;
    if quiet {
        ctx.activity.keep();
        return Ok(json!({ "requested": true }));
    }
    let mut data = Map::new();
    data.insert("emailHash".into(), json!(hash(&email)));
    data.insert("host".into(), json!(host));
    data.insert("brandId".into(), json!(ctx.tenant.brand_id));
    ctx.activity.event(BusinessEventInput::new("auth.password-reset.requested", data));
    Ok(json!({ "requested": true }))
}

pub fn reset_request_tool() -> Tool {
    platform_tool(Tool {
        input: z::object([("email", z::string())]),
        output: z::object([("requested", z::literal(json!(true)))]),
        tables: vec!["platform_objects"],
        action_class: ActionClass::Irreversible,
        principals: visitor_or_user(),
        permission: contacts_view(),
        visitor: Some(host_visitor(false)),
        attempt_limits: vec![reset_email(), reset_address()],
        examples: vec![json!({ "email": "sam@example.com" })],
        handler: handler(reset_request),
        signs_in: true,
        ..tool("auth.password-reset.request")
    })
}

struct ResetLink {
    host: String,
    brand_id: String,
    user: SignInUser,
    expires_at: f64,
}

async fn reset_link(ctx: &Ctx, m: &Db, token: &str) -> Result<Option<ResetLink>, Error> {
    let p = platform_of(ctx)?;
    let claims = claims_of(link_key(&p).as_ref(), token);
    let host = request_host(ctx).await?;
    let brand_id = ctx.tenant.brand_id.clone();
    let (Some(host), Some(brand_id)) = (host, brand_id) else { return Ok(None) };
    let x = claim_number(&claims, "x");
    if !claim_is(&claims, "k", Some(PASSWORD_RESET)) || !claim_is(&claims, "h", Some(&host)) || !claim_is(&claims, "b", Some(&brand_id)) || x.is_none_or(|x| x < ctx.now() as f64) {
        return Ok(None);
    }
    let (Some(user_id), Some(version)) = (claim_text(&claims, "u"), claim_number(&claims, "v")) else { return Ok(None) };
    if staff_realm(m, &ctx.tenant.account_id).await? {
        return Ok(None);
    }
    let user = sign_in_user(m, &ctx.tenant.account_id, &brand_id, Who::UserId(user_id)).await?;
    let Some(user) = user.filter(|user| user.permission_version as f64 == version) else { return Ok(None) };
    Ok(Some(ResetLink { host, brand_id, user, expires_at: x.unwrap_or_default() }))
}

async fn reset_open(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let p = platform_of(&ctx)?;
    let m = migrator(&p).await?;
    let Some(link) = reset_link(&ctx, &m, text_of(&input, "token").unwrap_or_default()).await? else { return Err(not_found().into()) };
    Ok(json!({ "expiresAt": iso_ms(link.expires_at.trunc() as i64) }))
}

pub fn reset_open_tool() -> Tool {
    platform_tool(Tool {
        input: z::object([("token", bearer_text(z::string().min(1).max(2000)))]),
        output: z::object([("expiresAt", instant())]),
        tables: vec![],
        action_class: ActionClass::Read,
        principals: visitor_or_user(),
        permission: contacts_view(),
        visitor: Some(host_visitor(false)),
        examples: vec![json!({ "token": "token-from-the-email" })],
        handler: handler(reset_open),
        signs_in: true,
        ..tool("auth.password-reset.open")
    })
}

pub(crate) fn refused_password(error: SignInError) -> Error {
    match error {
        SignInError::Refused(refusal) => invalid("password", refusal.0).into(),
        SignInError::Failed(error) => error,
    }
}

async fn reset_complete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let gone = || Error::from(ToolError::new(ErrorCode::NotFound, "This link does not work any more. Ask for a new one from the sign-in page."));
    let p = platform_of(&ctx)?;
    let link = reset_link(&ctx, &migrator(&p).await?, text_of(&input, "token").unwrap_or_default()).await?;
    let (Some(link), Some(service)) = (link, passwords(&ctx)) else { return Err(gone()) };
    let account_id = ctx.tenant.account_id.clone();
    let password = text_of(&input, "password").unwrap_or_default().to_owned();
    if let Some(problem) = password_too_long(&password) {
        return Err(invalid("password", problem).into());
    }
    let kept_tenant = ResetTenant { sub_account_id: ctx.tenant.sub_account_id.clone(), principal: ctx.tenant.principal.clone(), brand_id: ctx.tenant.brand_id.clone() };
    let tenant = serde_json::to_value(&kept_tenant).map_err(|error| Error::other(error.to_string()))?;
    let (user_id, email, version) = (link.user.id.clone(), link.user.email.clone(), link.user.permission_version);
    let (host, brand_id) = (link.host.clone(), link.brand_id.clone());
    let held_service = service.clone();
    let by_copy = given_by_copy(&migrator(&p).await?, &account_id, &user_id).await?.is_some();
    let clock = p.clone();
    let (entry_id, ended_at) = p
        .database
        .system(|db| async move {
            let held = db
                .query(
                    "SELECT 1 FROM users WHERE account_id = $1 AND id = $2 AND permission_version = $3 AND deactivated_at IS NULL FOR UPDATE",
                    &[Param::from(account_id.as_str()), Param::from(user_id.as_str()), Param::from(version)],
                )
                .await?;
            if held.len() != 1 {
                return Err(gone());
            }
            if by_copy {
                held_service.remove_person(&host, &email).await?;
            }
            held_service.add_person(&host, &email, &password).await.map_err(refused_password)?;
            let ended_at = (clock.now() / 1000 + 1) * 1000;
            let moved = db
                .query(
                    "UPDATE users SET permission_version = permission_version + 1, sessions_ended_at = $3 WHERE account_id = $1 AND id = $2 RETURNING permission_version::text AS version",
                    &[Param::from(account_id.as_str()), Param::from(user_id.as_str()), Param::from(iso_ms(ended_at))],
                )
                .await?;
            let now_version = moved.first().and_then(|row| row.str("version")).and_then(|v| v.parse::<i64>().ok()).unwrap_or(version + 1);
            let entry_id = reset_entry_id(&user_id, now_version);
            db.query(
                "INSERT INTO platform_reset_entries (account_id, id, user_id, ended_at, tenant, brand_id, host) VALUES ($1, $2, $3, $4, $5::jsonb, $6, $7)",
                &[
                    Param::from(account_id.as_str()),
                    Param::from(entry_id.as_str()),
                    Param::from(user_id.as_str()),
                    Param::from(iso_ms(ended_at)),
                    Param::json(&tenant),
                    Param::from(brand_id.as_str()),
                    Param::from(host.as_str()),
                ],
            )
            .await?;
            Ok((entry_id, ended_at))
        })
        .await?;
    let m = migrator(&p).await?;
    delete_on_migrator(&ctx, &m, EMAIL_UNCONFIRMED_KIND, "o.user_id IS NULL AND o.data->>'what' = $3 AND o.data->>'userId' = $4", &[Param::from(PASSWORD_UNCHOSEN), Param::from(link.user.id.as_str())])
        .await?;
    if by_copy {
        let theirs = [Param::from(link.user.id.as_str())];
        m.execute(
            "UPDATE platform_objects SET data = data || '{\"status\":\"ended\"}', version = version + 1, updated_at = now() WHERE account_id = $1 AND kind = 'grant' AND deleted_at IS NULL AND data->>'status' = 'active' AND data->>'sponsorId' = $2",
            &[Param::from(ctx.tenant.account_id.as_str()), Param::from(link.user.id.as_str())],
        )
        .await?;
        delete_on_migrator(&ctx, &m, EMAIL_UNCONFIRMED_KIND, "o.user_id::text = $3 AND o.data->>'what' IN ('factor', 'social')", &theirs).await?;
        delete_on_migrator(&ctx, &m, EMAIL_UNCONFIRMED_KIND, "o.user_id IS NULL AND o.data->>'what' = 'email-unconfirmed' AND o.data->>'userId' = $3", &theirs).await?;
    }
    if let Some(done) = service.end_sessions(&link.host, &link.user.email).await {
        done?;
    }
    ctx.services.passed_attempt(sign_in_email().name, &email_attempt_key(&link.host, &link.user.email)).await?;
    let mut events = vec![reset_event(&link.user.id, Some(&link.brand_id), &link.host)];
    if by_copy {
        let data = json!({ "userId": link.user.id, "brandId": link.brand_id, "host": link.host });
        events.push(BusinessEventInput::new(crate::notifications::welcome::EMAIL_CONFIRMED, data.as_object().cloned().unwrap_or_default()));
    }
    ctx.activity.standing(reset_line(&link.user.id, ended_at), &entry_id, events)?;
    tokio::time::sleep(std::time::Duration::from_millis((ended_at - ctx.now()).max(0) as u64)).await;
    Ok(json!({ "reset": true }))
}

pub fn reset_complete_tool() -> Tool {
    platform_tool(Tool {
        input: z::object([("token", bearer_text(z::string().min(1).max(2000))), ("password", not_a_guess(z::string().min(1).max(1000)))]),
        output: z::object([("reset", z::literal(json!(true)))]),
        tables: vec!["users", "platform_reset_entries", "platform_objects"],
        stands: Some((SESSIONS_ENDED, vec!["users", "platform_reset_entries"])),
        action_class: ActionClass::Irreversible,
        principals: visitor_or_user(),
        permission: contacts_view(),
        visitor: Some(host_visitor(false)),
        attempt_limits: vec![sign_in_email()],
        examples: vec![json!({ "token": "token-from-the-email", "password": "correct horse battery staple" })],
        handler: handler(reset_complete),
        signs_in: true,
        ..tool("auth.password-reset.complete")
    })
}

const WELCOME_PAGE: &str = "/agency?welcome=1";

async fn confirmation_get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let me = require_user(&ctx.tenant)?;
    let p = platform_of(&ctx)?;
    let m = migrator(&p).await?;
    let user = m.query("SELECT email FROM users WHERE account_id = $1 AND id = $2", &[Param::from(ctx.tenant.account_id.as_str()), Param::from(me.as_str())]).await?;
    let unconfirmed = email_unconfirmed(&m, &ctx.tenant.account_id, &me).await?;
    let by_password = given_by_copy(&m, &ctx.tenant.account_id, &me).await?.is_some();
    Ok(json!({ "unconfirmed": unconfirmed, "byPassword": by_password, "email": user.first().map(|row| row.string("email")).unwrap_or_default() }))
}

pub fn confirmation_get_tool() -> Tool {
    platform_tool(Tool {
        input: z::object([]),
        output: z::object([("unconfirmed", z::boolean()), ("byPassword", z::boolean().describe("Whether the link we emailed confirms it by choosing a new password.")), ("email", z::string())]),
        tables: vec![],
        action_class: ActionClass::Read,
        principals: PEOPLE.to_vec(),
        permission: contacts_view(),
        caller_own: true,
        examples: vec![json!({})],
        handler: handler(confirmation_get),
        ..tool("auth.email-confirmation.get")
    })
}

async fn confirmation_send(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let me = require_user(&ctx.tenant)?;
    let p = platform_of(&ctx)?;
    let m = migrator(&p).await?;
    if !email_unconfirmed(&m, &ctx.tenant.account_id, &me).await? {
        return Ok(kept(&ctx, json!({ "sent": false })));
    }
    ctx.services.count_attempt(email_confirm_again().name, &me).await?;
    let at = sign_in_host_of(&ctx, &m, &me).await?;
    let brand_id = match &ctx.tenant.brand_id {
        Some(brand_id) => Some(brand_id.clone()),
        None => brand_of(&ctx).await?.map(|brand| brand.id),
    };
    let (Some(At { host, .. }), Some(brand_id)) = (at, brand_id) else { return Ok(kept(&ctx, json!({ "sent": false }))) };
    let mut data = Map::new();
    data.insert("userId".into(), json!(me));
    data.insert("host".into(), json!(host));
    data.insert("brandId".into(), json!(brand_id));
    ctx.activity.event(BusinessEventInput::new(EMAIL_CONFIRM_REQUESTED, data));
    Ok(json!({ "sent": true }))
}

pub fn confirmation_send_tool() -> Tool {
    platform_tool(Tool {
        input: z::object([]),
        output: z::object([("sent", z::boolean())]),
        tables: vec!["activity_log"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("An email that went cannot be called back."),
        principals: PEOPLE.to_vec(),
        permission: contacts_view(),
        attempt_limits: vec![email_confirm_again()],
        examples: vec![json!({})],
        any_role: true,
        handler: handler(confirmation_send),
        ..tool("auth.email-confirmation.send")
    })
}

async fn confirmation_complete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let me = if ctx.tenant.principal.kind == PrincipalKind::User { Some(require_user(&ctx.tenant)?) } else { None };
    let gone = || Error::from(ToolError::new(ErrorCode::NotFound, "This link does not work any more. Send a new one from the banner."));
    let p = platform_of(&ctx)?;
    let claims = claims_of(link_key(&p).as_ref(), text_of(&input, "token").unwrap_or_default());
    let host = request_host(&ctx).await?;
    let brand_id = ctx.tenant.brand_id.clone();
    let user_id = claim_text(&claims, "u");
    let x = claim_number(&claims, "x");
    let (Some(user_id), Some(host)) = (user_id, host) else { return Err(gone()) };
    if !claim_is(&claims, "k", Some(EMAIL_CONFIRM_LINK)) || !claim_is(&claims, "h", Some(&host)) || !claim_is(&claims, "b", brand_id.as_deref()) || x.is_none_or(|x| x < ctx.now() as f64) {
        return Err(gone());
    }
    let m = migrator(&p).await?;
    let user = match &brand_id {
        None => None,
        Some(brand_id) => sign_in_user(&m, &ctx.tenant.account_id, brand_id, Who::UserId(user_id)).await?,
    };
    let (Some(user), Some(brand_id)) = (user, brand_id) else { return Err(gone()) };
    if given_by_copy(&m, &ctx.tenant.account_id, &user.id).await?.is_some() {
        return Err(gone());
    }
    if me.as_ref().is_some_and(|me| *me != user.id) {
        return Err(ToolError::new(ErrorCode::Forbidden, "This link confirms another person's email. Sign out, then sign in as them to confirm it.").into());
    }
    let signs_in = me.is_none();
    if signs_in && !sign_in_marked(&m, &ctx.tenant.account_id, &user.id, PASSWORD_UNCHOSEN).await? {
        return Err(unauthenticated("Sign in to confirm your email.").into());
    }
    let done =
        delete_on_migrator(&ctx, &m, EMAIL_UNCONFIRMED_KIND, "o.user_id IS NULL AND o.data->>'what' = $3 AND o.data->>'userId' = $4", &[Param::from(EMAIL_UNCONFIRMED), Param::from(user.id.as_str())]).await?;
    if done == 0 {
        ctx.activity.keep();
    } else {
        let mut data = Map::new();
        data.insert("userId".into(), json!(user.id));
        data.insert("brandId".into(), json!(brand_id));
        data.insert("host".into(), json!(host));
        ctx.activity.event(BusinessEventInput::new(crate::notifications::welcome::EMAIL_CONFIRMED, data));
    }
    if !signs_in {
        return Ok(json!({ "confirmed": true, "email": user.email }));
    }
    let code = format!("pho_{}", random_b64url(32));
    m.query(
        "INSERT INTO identity.handover_tickets (account_id, ticket_sha256, user_id, brand_id, host, expires_at)
         SELECT u.account_id, $3, u.id, $4, lower($5), now() + interval '10 minutes'
           FROM public.users u WHERE u.account_id = $1 AND u.id = $2 AND u.deactivated_at IS NULL",
        &[Param::from(ctx.tenant.account_id.as_str()), Param::from(user.id.as_str()), Param::from(hash(&code)), Param::from(brand_id.as_str()), Param::from(host.as_str())],
    )
    .await?;
    let next = format!("https://{host}/sign-in?handover={}&next={}", encode_uri_component(&code), encode_uri_component(WELCOME_PAGE));
    Ok(json!({ "confirmed": true, "email": user.email, "next": next }))
}

pub fn confirmation_complete_tool() -> Tool {
    platform_tool(Tool {
        input: z::object([("token", bearer_text(z::string().min(1).max(2000)))]),
        output: z::object([("confirmed", z::literal(json!(true))), ("email", z::string()), ("next", z::string().optional())]),
        shown_once: vec!["next"],
        tables: vec!["platform_objects"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A confirmed email stays confirmed."),
        principals: visitor_or_user(),
        permission: contacts_view(),
        visitor: Some(host_visitor(false)),
        examples: vec![json!({ "token": "token-from-the-email" })],
        handler: handler(confirmation_complete),
        ..tool("auth.email-confirmation.complete")
    })
}

async fn first_password_get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let me = require_user(&ctx.tenant)?;
    let p = platform_of(&ctx)?;
    let m = migrator(&p).await?;
    Ok(json!({ "toChoose": sign_in_marked(&m, &ctx.tenant.account_id, &me, PASSWORD_UNCHOSEN).await? }))
}

pub fn first_password_get_tool() -> Tool {
    platform_tool(Tool {
        input: z::object([]),
        output: z::object([("toChoose", z::boolean())]),
        tables: vec![],
        action_class: ActionClass::Read,
        principals: PEOPLE.to_vec(),
        permission: contacts_view(),
        caller_own: true,
        examples: vec![json!({})],
        handler: handler(first_password_get),
        ..tool("auth.first-password.get")
    })
}

async fn first_password_set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let me = require_user(&ctx.tenant)?;
    let done = || Error::from(ToolError::new(ErrorCode::Forbidden, "Your password is chosen already. To change it, sign out and use Forgot password on the sign-in page."));
    let p = platform_of(&ctx)?;
    let m = migrator(&p).await?;
    let at = sign_in_host_of(&ctx, &m, &me).await?;
    let service = passwords(&ctx);
    let password = text_of(&input, "password").unwrap_or_default();
    if !sign_in_marked(&m, &ctx.tenant.account_id, &me, PASSWORD_UNCHOSEN).await? {
        if let (Some(at), Some(service)) = (&at, &service) {
            if service.check_password(&at.host, &at.email, password).await?.is_some() {
                return Ok(kept(&ctx, json!({ "chosen": true })));
            }
        }
        return Err(done());
    }
    let (Some(at), Some(service)) = (at, service) else {
        return Err(ToolError::new(ErrorCode::Forbidden, "Your password cannot be set from here. Use Forgot password on the sign-in page once your email is confirmed.").into());
    };
    service.add_person(&at.host, &at.email, password).await.map_err(refused_password)?;
    delete_on_migrator(&ctx, &m, EMAIL_UNCONFIRMED_KIND, "o.user_id IS NULL AND o.data->>'what' = $3 AND o.data->>'userId' = $4", &[Param::from(PASSWORD_UNCHOSEN), Param::from(me.as_str())]).await?;
    Ok(json!({ "chosen": true }))
}

pub fn first_password_set_tool() -> Tool {
    platform_tool(Tool {
        input: z::object([("password", not_a_guess(z::string().min(1).max(1000)))]),
        output: z::object([("chosen", z::literal(json!(true)))]),
        changes_sign_in: Some("the password you sign in with"),
        tables: vec!["platform_objects"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A password set at the sign-in service is not taken back; a reset from the sign-in page changes it."),
        principals: PEOPLE.to_vec(),
        permission: contacts_view(),
        examples: vec![json!({ "password": "correct horse battery staple" })],
        handler: handler(first_password_set),
        ..tool("auth.first-password.set")
    })
}
