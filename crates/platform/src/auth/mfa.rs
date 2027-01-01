// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::identity::provider::{CheckedSession, PasskeysToRemove, PasswordService, SecondFactor, SocialProvider};
use madops_base::identity::zitadel::{authenticator_code_matches, new_authenticator_secret};
use madops_base::kit::{not_a_guess, proof_secret, sign_claims};
use madops_base::record::{db_of, invalid, not_found};
use madops_base::secrets::{PutSecret, secrets};
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::{ActionClass, AttemptLimit, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, ToolScope, UndoRule, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use super::common::{At, SIGN_IN, brand_of, claim_is, claim_number, claim_text, claims_of, count, passed, passwords, quota, sign_in_host_of, social_name, text_of};
use super::texts::{description, title};
use crate::sign_in::{EMAIL_UNCONFIRMED_KIND, PASSWORD_UNCHOSEN, mfa_proof};
use crate::store::{NewObject, PlatformObject, create, delete_on_migrator, list, save, save_as};
use crate::util::{EXAMPLE_ID, PEOPLE, defaults, id, instant, js_trim, migrator, platform_of, platform_tool, require_owner, require_user, same};

fn tool(name: &'static str) -> Tool {
    Tool { name, title: title(name), description: description(name), ..defaults() }
}

fn contacts_view() -> Permission {
    Permission { module: "contacts", action: RoleAction::View }
}

fn manage_settings() -> Permission {
    Permission { module: "settings", action: RoleAction::ManageSettings }
}

fn method_enum() -> z::Schema {
    z::enumeration(&["authenticator", "passkey"])
}

fn passkey_id_of(registration: Option<&Value>) -> Option<String> {
    match registration {
        Some(Value::Object(map)) => map.get("passkeyId").and_then(Value::as_str).filter(|id| !id.is_empty()).map(str::to_owned),
        _ => None,
    }
}

async fn factors_of(ctx: &Ctx, user_id: &str) -> Result<Vec<PlatformObject>, Error> {
    list(db_of(ctx)?, SIGN_IN, "o.user_id = $2 AND o.sub_account_id IS NULL AND o.data->>'what' = 'factor'", &[Param::from(user_id)]).await
}

fn method_of(factor: &PlatformObject) -> Option<&str> {
    factor.text("method")
}

fn shown_factors(factors: &[PlatformObject]) -> Vec<PlatformObject> {
    let app = factors.iter().rev().find(|f| method_of(f) == Some("authenticator")).map(|f| f.id.clone());
    factors.iter().filter(|f| method_of(f) == Some("passkey") || Some(&f.id) == app.as_ref()).cloned().collect()
}

async fn mfa_required(m: &Db, account_id: &str) -> Result<bool, Error> {
    let found = m
        .query(
            "SELECT 1 FROM platform_objects WHERE account_id = $1 AND kind = 'sign-in' AND deleted_at IS NULL AND user_id IS NULL AND data->>'what' = 'mfa-required' AND data->>'required' = 'true' LIMIT 1",
            &[Param::from(account_id)],
        )
        .await?;
    Ok(!found.is_empty())
}

fn factor_out(f: &PlatformObject) -> Value {
    let host = if method_of(f) == Some("passkey") { f.get("host").filter(|h| !h.is_null()).cloned().unwrap_or(Value::Null) } else { Value::Null };
    json!({ "id": f.id, "method": f.get("method").cloned().unwrap_or(Value::Null), "addedAt": f.created_at, "host": host })
}

fn second_factor_refused(verdict: SecondFactor, path: &str) -> Option<Error> {
    match verdict {
        SecondFactor::Paused => Some(quota("Too many wrong codes: try again in a few minutes.").into()),
        SecondFactor::Passed => None,
        SecondFactor::Wrong => Some(invalid(path, "The code is wrong.").into()),
    }
}

const APP_SECRET: &str = "platform.authenticator-app";
const SET_UP: &str = "authenticator-set-up";
const SET_UP_MS: i64 = 15 * 60_000;

fn own(ctx: &Ctx, user_id: &str) -> TenantContext {
    TenantContext::new(&ctx.tenant.account_id, None, Principal::new(PrincipalKind::User, user_id), 1)
}

async fn app_secret(ctx: &Ctx, m: &Db, user_id: &str) -> Result<Option<String>, Error> {
    let newest = m
        .query(
            "SELECT data->>'secretId' AS secret FROM platform_objects WHERE account_id = $1 AND kind = 'sign-in' AND deleted_at IS NULL AND user_id = $2 AND data->>'what' = 'factor' AND data->>'method' = 'authenticator' ORDER BY created_at DESC, id DESC LIMIT 1",
            &[Param::from(ctx.tenant.account_id.as_str()), Param::from(user_id)],
        )
        .await?;
    let Some(id) = newest.first().and_then(|row| row.str("secret")) else { return Ok(None) };
    let secret = platform_of(ctx)?.database.with_side_tenant(&own(ctx, user_id), |db| async move { secrets::get(&db, &id, APP_SECRET).await }).await?;
    secret.map(Some).ok_or_else(|| Error::other("an authenticator app's secret is gone"))
}

pub(super) struct SigningIn<'a> {
    pub limit: &'a AttemptLimit,
    pub session: Option<&'a mut CheckedSession>,
}

pub(super) async fn check_code(ctx: &Ctx, m: &Db, service: &Arc<dyn PasswordService>, at: &At, user_id: &str, code: &str, signing_in: Option<SigningIn<'_>>) -> Result<SecondFactor, Error> {
    let code = js_trim(code);
    let app = if code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit()) { app_secret(ctx, m, user_id).await? } else { None };
    let (limit, session) = signing_in.map_or((None, None), |s| (Some(s.limit), s.session));
    let Some(secret) = app else { return Ok(service.check_second_factor(&at.host, &at.email, code, session).await?) };
    if let Some(limit) = limit {
        count(ctx, limit, user_id).await?;
    }
    if !authenticator_code_matches(&secret, code, ctx.now()) {
        return Ok(SecondFactor::Wrong);
    }
    if let Some(limit) = limit {
        passed(ctx, limit, user_id).await?;
    }
    Ok(SecondFactor::Passed)
}

async fn enrol(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let me = require_user(&ctx.tenant)?;
    let p = platform_of(&ctx)?;
    let m = migrator(&p).await?;
    let at = sign_in_host_of(&ctx, &m, &me).await?;
    let (Some(service), Some(at)) = (passwords(&ctx), at) else {
        return Err(invalid("method", "Two-factor needs the sign-in service, which is not connected here.").into());
    };
    let existing = m
        .query(
            "SELECT 1 FROM platform_objects WHERE account_id = $1 AND kind = 'sign-in' AND deleted_at IS NULL AND user_id = $2 AND data->>'what' = 'factor' LIMIT 1",
            &[Param::from(ctx.tenant.account_id.as_str()), Param::from(me.as_str())],
        )
        .await?;
    let method = text_of(&input, "method").unwrap_or_default().to_owned();
    let key = p.key("tool-links")?;
    let set_up = text_of(&input, "setUp").filter(|_| method == "authenticator").map(|token| claims_of(Some(&key), token));
    if let Some(claims) = &set_up {
        let mine = claim_is(claims, "k", Some(SET_UP)) && claim_is(claims, "a", Some(&ctx.tenant.account_id)) && claim_is(claims, "u", Some(&me));
        if !mine || claim_number(claims, "x").is_none_or(|until| until <= ctx.now() as f64) {
            return Err(invalid("setUp", "This set-up has expired. Start again.").into());
        }
    }
    let proven = set_up.as_ref().is_some_and(|claims| claims.get("p") == Some(&Value::Bool(true)));
    if !existing.is_empty() && !proven {
        let code = text_of(&input, "proof").map(js_trim).unwrap_or("");
        if code.is_empty() {
            return Err(invalid("proof", "Enter a code from your authenticator app, or a recovery code, to replace your second factor.").into());
        }
        count(&ctx, &mfa_proof(), &me).await?;
        let verdict = check_code(&ctx, &m, &service, &at, &me, code, None).await?;
        if let Some(refused) = second_factor_refused(verdict, "proof") {
            return Err(refused);
        }
        passed(&ctx, &mfa_proof(), &me).await?;
    }
    let brand = brand_of(&ctx).await?.map(|b| b.name).unwrap_or_default();
    let mut secret_id = None;
    if method == "authenticator" {
        let Some(claims) = &set_up else {
            let secret = new_authenticator_secret();
            let started = sign_claims(&key, &json!({ "k": SET_UP, "a": ctx.tenant.account_id, "u": me, "s": secret, "p": !existing.is_empty(), "x": ctx.now() + SET_UP_MS }));
            return Ok(kept(&ctx, json!({ "method": method, "secret": secret, "setUp": started, "recoveryCodes": [], "host": brand })));
        };
        let secret = claim_text(claims, "s").unwrap_or_default().to_owned();
        count(&ctx, &mfa_proof(), &me).await?;
        if !authenticator_code_matches(&secret, text_of(&input, "code").map(js_trim).unwrap_or(""), ctx.now()) {
            return Err(invalid("code", "The code is wrong.").into());
        }
        passed(&ctx, &mfa_proof(), &me).await?;
        let sealed = PutSecret { purpose: APP_SECRET.into(), value: secret, sub_account_id: None };
        secret_id = Some(p.database.with_side_tenant(&own(&ctx, &me), |db| async move { secrets::put(&db, sealed).await }).await?);
    }
    let At { host, email } = at;
    let passkey = input.get("passkey");
    if method == "passkey" {
        let Some(registration) = passkey else { return Err(invalid("passkey", "Make the passkey with this device's authenticator first.").into()) };
        if !service.add_passkey(&host, &email, registration).await? {
            return Err(invalid("passkey", "The passkey did not verify; make it again on this page.").into());
        }
    }
    let codes = service.add_recovery_codes(&host, &email).await?;
    if method == "authenticator" {
        for old in factors_of(&ctx, &me).await?.into_iter().filter(|f| method_of(f) == Some("authenticator")) {
            save_as(&ctx, &old, old.data.clone(), Some(true)).await?;
        }
    }
    let passkey_id = if method == "passkey" { passkey_id_of(passkey) } else { None };
    let mut data = Map::new();
    data.insert("what".into(), json!("factor"));
    data.insert("method".into(), json!(method));
    if method == "passkey" {
        data.insert("host".into(), json!(host));
        if let Some(id) = &passkey_id {
            data.insert("passkeyId".into(), json!(id));
        }
    }
    if let Some(id) = secret_id {
        data.insert("secretId".into(), json!(id));
    }
    create(&ctx, NewObject::new(SIGN_IN, Value::Object(data)).account().of_user(me.clone())).await?;
    if method == "passkey" {
        delete_on_migrator(
            &ctx,
            &m,
            EMAIL_UNCONFIRMED_KIND,
            "o.user_id IS NULL AND o.data->>'what' = $3 AND o.data->>'userId' = $4",
            &[Param::from(PASSWORD_UNCHOSEN), Param::from(me.as_str())],
        )
        .await?;
    }
    Ok(json!({ "method": method, "secret": null, "setUp": null, "recoveryCodes": codes, "host": brand }))
}

pub fn enrol_tool() -> Tool {
    platform_tool(Tool {
        input: z::object([
            ("method", method_enum()),
            ("proof", proof_secret(z::string().max(100), None).optional()),
            ("passkey", not_a_guess(z::unknown()).optional()),
            ("setUp", not_a_guess(z::string().max(2000)).optional()),
            ("code", proof_secret(z::string().max(100), None).optional()),
        ]),
        output: z::object([("method", method_enum()), ("secret", z::string().nullable()), ("setUp", z::string().nullable()), ("recoveryCodes", z::array(z::string())), ("host", z::string())]),
        shown_once: vec!["secret", "setUp", "recoveryCodes"],
        changes_sign_in: Some("the second factors you sign in with"),
        tables: vec!["platform_objects"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Remove the factor with auth.mfa.remove, which asks for your password or a code first."),
        principals: PEOPLE.to_vec(),
        permission: contacts_view(),
        any_role: true,
        attempt_limits: vec![mfa_proof()],
        examples: vec![json!({ "method": "authenticator" })],
        handler: handler(enrol),
        ..tool("auth.mfa.enrol")
    })
}

async fn passkey_options(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let me = require_user(&ctx.tenant)?;
    let p = platform_of(&ctx)?;
    let m = migrator(&p).await?;
    let at = sign_in_host_of(&ctx, &m, &me).await?;
    let started = match (passwords(&ctx), at) {
        (Some(service), Some(at)) => match service.start_passkey(&at.host, &at.email).await {
            Some(started) => started?,
            None => None,
        },
        _ => None,
    };
    let Some(started) = started else { return Err(invalid("method", "Passkeys need the sign-in service, which is not connected here.").into()) };
    Ok(json!({ "passkeyId": started.passkey_id, "options": started.options }))
}

pub fn passkey_options_tool() -> Tool {
    platform_tool(Tool {
        input: z::object([]),
        output: z::object([("passkeyId", z::string()), ("options", z::unknown())]),
        changes_sign_in: Some("the passkeys you sign in with"),
        tables: vec![],
        action_class: ActionClass::Read,
        principals: PEOPLE.to_vec(),
        permission: contacts_view(),
        any_role: true,
        examples: vec![json!({})],
        handler: handler(passkey_options),
        ..tool("auth.mfa.passkey-options")
    })
}

fn factor_schema() -> z::Schema {
    z::object([("id", id()), ("method", method_enum()), ("addedAt", instant()), ("host", z::string().nullable())])
}

async fn mfa_list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let me = require_user(&ctx.tenant)?;
    let factors: Vec<Value> = shown_factors(&factors_of(&ctx, &me).await?).iter().map(factor_out).collect();
    let p = platform_of(&ctx)?;
    let m = migrator(&p).await?;
    Ok(json!({ "factors": factors, "required": mfa_required(&m, &ctx.tenant.account_id).await? }))
}

pub fn list_tool() -> Tool {
    platform_tool(Tool {
        input: z::object([]),
        output: z::object([("factors", z::array(factor_schema())), ("required", z::boolean())]),
        tables: vec![],
        action_class: ActionClass::Read,
        principals: PEOPLE.to_vec(),
        permission: contacts_view(),
        any_role: true,
        examples: vec![json!({})],
        handler: handler(mfa_list),
        ..tool("auth.mfa.list")
    })
}

async fn mfa_remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let me = require_user(&ctx.tenant)?;
    let mine = factors_of(&ctx, &me).await?;
    let wanted = text_of(&input, "id").unwrap_or_default();
    let Some(target) = shown_factors(&mine).into_iter().find(|f| f.id == wanted) else { return Err(not_found().into()) };
    let service = passwords(&ctx);
    let p = platform_of(&ctx)?;
    let m = migrator(&p).await?;
    let at = sign_in_host_of(&ctx, &m, &me).await?;
    let (Some(service), Some(at)) = (service, at) else {
        return Err(invalid("id", "Removing a factor needs the sign-in service, which is not connected here.").into());
    };
    let target_method = method_of(&target).map(str::to_owned);
    let passkey_id = if target_method.as_deref() == Some("passkey") { target.text("passkeyId").map(str::to_owned) } else { None };
    let going: Vec<PlatformObject> = if target_method.as_deref() == Some("authenticator") {
        mine.iter().filter(|f| method_of(f) == Some("authenticator")).cloned().collect()
    } else if passkey_id.is_some() {
        vec![target.clone()]
    } else {
        mine.iter().filter(|f| method_of(f) == Some("passkey") && f.get("passkeyId").is_none()).cloned().collect()
    };
    let left: Vec<PlatformObject> = mine.iter().filter(|f| !going.iter().any(|g| g.id == f.id)).cloned().collect();
    if left.is_empty() && mfa_required(&m, &ctx.tenant.account_id).await? {
        return Err(invalid("id", "Your Account requires two-factor, so your last method cannot go: add another one first.").into());
    }
    let password = text_of(&input, "password").unwrap_or("");
    let code = text_of(&input, "code").map(js_trim).unwrap_or("");
    if password.is_empty() && code.is_empty() {
        return Err(invalid("password", "Enter your password, or a code from your authenticator app or a recovery code, to remove this.").into());
    }
    count(&ctx, &mfa_proof(), &me).await?;
    if !code.is_empty() {
        let verdict = check_code(&ctx, &m, &service, &at, &me, code, None).await?;
        if let Some(refused) = second_factor_refused(verdict, "code") {
            return Err(refused);
        }
    } else if service.check_password(&at.host, &at.email, password).await?.is_none() {
        return Err(invalid("password", "The password is wrong.").into());
    }
    passed(&ctx, &mfa_proof(), &me).await?;
    let At { host, email } = at;
    for row in &going {
        save_as(&ctx, row, row.data.clone(), Some(true)).await?;
    }
    let remaining = shown_factors(&left).len();
    let method = target.get("method").cloned().unwrap_or(Value::Null);
    let mut data = Map::new();
    data.insert("userId".into(), json!(me));
    data.insert("factorId".into(), json!(target.id));
    data.insert("method".into(), method.clone());
    data.insert("remaining".into(), json!(remaining));
    ctx.activity.event(BusinessEventInput::new("auth.mfa.removed", data));
    if target_method.as_deref() == Some("authenticator") {
        if let Some(done) = service.remove_authenticator(&host, &email).await {
            done?;
        }
    } else {
        let which = match passkey_id {
            Some(passkey_id) => PasskeysToRemove::One { passkey_id },
            None => PasskeysToRemove::AllBut { keep: left.iter().filter_map(|f| f.text("passkeyId").map(str::to_owned)).collect() },
        };
        if let Some(done) = service.remove_passkeys(&host, &email, &which).await {
            done?;
        }
    }
    if left.is_empty() {
        if let Some(done) = service.remove_recovery_codes(&host, &email).await {
            done?;
        }
    }
    Ok(json!({ "id": target.id, "method": method, "remaining": remaining }))
}

pub fn remove_tool() -> Tool {
    platform_tool(Tool {
        input: z::object([
            ("id", id()),
            ("password", proof_secret(z::string().max(1000), None).optional()),
            ("code", proof_secret(z::string().max(100), None).optional()),
        ]),
        output: z::object([("id", id()), ("method", method_enum()), ("remaining", z::number().int())]),
        changes_sign_in: Some("the second factors you sign in with"),
        tables: vec!["platform_objects"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Add the factor again with auth.mfa.enrol."),
        principals: PEOPLE.to_vec(),
        permission: contacts_view(),
        any_role: true,
        account_shared: vec!["id"],
        attempt_limits: vec![mfa_proof()],
        examples: vec![json!({ "id": EXAMPLE_ID, "password": "example-password" })],
        handler: handler(mfa_remove),
        ..tool("auth.mfa.remove")
    })
}

async fn account_setting(ctx: &Ctx, what: &str, data: Map<String, Value>, none: Value) -> Result<Option<PlatformObject>, Error> {
    let existing = list(db_of(ctx)?, SIGN_IN, "o.data->>'what' = $2 AND o.user_id IS NULL", &[Param::from(what)]).await?.into_iter().next();
    let Some(existing) = existing else {
        if same(&Value::Object(data.clone()), &none) {
            ctx.activity.keep();
            return Ok(None);
        }
        let mut made = Map::new();
        made.insert("what".into(), json!(what));
        made.extend(data);
        return Ok(Some(create(ctx, NewObject::new(SIGN_IN, Value::Object(made)).account()).await?));
    };
    let mut merged = existing.data_map();
    merged.extend(data);
    let saved = save(ctx, &existing, Value::Object(merged)).await?;
    if saved.version == existing.version {
        ctx.activity.keep();
    }
    Ok(Some(saved))
}

async fn require(input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_owner(&ctx).await?;
    let required = input.get("required").cloned().unwrap_or(Value::Bool(false));
    let mut data = Map::new();
    data.insert("required".into(), required.clone());
    account_setting(&ctx, "mfa-required", data, json!({ "required": false })).await?;
    Ok(json!({ "required": required }))
}

pub fn require_tool() -> Tool {
    platform_tool(Tool {
        input: z::object([("required", z::boolean())]),
        output: z::object([("required", z::boolean())]),
        scope: ToolScope::Account,
        tables: vec!["platform_objects"],
        action_class: ActionClass::Reversible,
        sensitive: Some(Sensitivity::always(SensitiveKind::KeysPermissionsPayments)),
        permission: manage_settings(),
        examples: vec![json!({ "required": true }), json!({ "required": false })],
        owner: true,
        handler: handler(require),
        ..tool("auth.mfa.require")
    })
}

async fn social_link(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let me = require_user(&ctx.tenant)?;
    let code = text_of(&input, "code").unwrap_or_default();
    if js_trim(code).is_empty() {
        return Err(invalid("code", "The sign-in code is missing.").into());
    }
    let p = platform_of(&ctx)?;
    let m = migrator(&p).await?;
    let at = sign_in_host_of(&ctx, &m, &me).await?;
    let (Some(service), Some(At { host, email })) = (passwords(&ctx), at) else {
        return Err(invalid("provider", "Social sign-in needs the sign-in service, which is not connected here.").into());
    };
    let named = text_of(&input, "provider").unwrap_or_default().to_owned();
    let Some(provider) = SocialProvider::parse(&named) else { return Err(Error::other(format!("auth.social.link: unknown provider {named}"))) };
    if !service.link_external(&host, &email, provider, code).await? {
        return Err(invalid("code", format!("{} did not accept the sign-in code; sign in with it again.", social_name(provider))).into());
    }
    create(&ctx, NewObject::new(SIGN_IN, json!({ "what": "social", "provider": named })).account().of_user(me)).await?;
    Ok(json!({ "provider": named, "linked": true }))
}

pub fn social_link_tool() -> Tool {
    platform_tool(Tool {
        input: z::object([("provider", z::enumeration(&["google", "microsoft", "apple"])), ("code", not_a_guess(z::string()))]),
        output: z::object([("provider", z::string()), ("linked", z::boolean())]),
        changes_sign_in: Some("the outside sign-ins you sign in with"),
        tables: vec!["platform_objects"],
        action_class: ActionClass::Reversible,
        principals: PEOPLE.to_vec(),
        permission: contacts_view(),
        any_role: true,
        examples: vec![json!({ "provider": "google", "code": "code-from-google" })],
        handler: handler(social_link),
        ..tool("auth.social.link")
    })
}
