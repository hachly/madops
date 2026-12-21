// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{BusinessEventInput, Ctx};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::identity::provider::{ExternalProvider, PasskeysToRemove, SecondFactor, SignInError, SocialProvider};
use madops_base::identity::normal_email_domain;
use madops_base::kit::{not_a_guess, proof_secret};
use madops_base::record::{db_of, invalid, not_found, one};
use madops_base::tool::{ActionClass, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, ToolScope, UndoRule, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use super::common::{At, SIGN_IN, brand_of, count, passed, passwords, quota, sign_in_host_of, social_name, text_of};
use super::texts::{description, title};
use crate::sign_in::{EMAIL_UNCONFIRMED_KIND, PASSWORD_UNCHOSEN, mfa_proof};
use crate::store::{NewObject, PlatformObject, create, delete_on_migrator, find_here, list, save, save_as};
use crate::util::{EXAMPLE_ID, PEOPLE, defaults, id, instant, is_https, js_trim, migrator, platform_of, platform_tool, require_owner, require_user, same};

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

async fn enrol(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let me = require_user(&ctx.tenant)?;
    let p = platform_of(&ctx)?;
    let m = migrator(&p).await?;
    let at = sign_in_host_of(&ctx, &m, &me).await?;
    let (Some(service), Some(At { host, email })) = (passwords(&ctx), at) else {
        return Err(invalid("method", "Two-factor needs the sign-in service, which is not connected here.").into());
    };
    let existing = m
        .query(
            "SELECT 1 FROM platform_objects WHERE account_id = $1 AND kind = 'sign-in' AND deleted_at IS NULL AND user_id = $2 AND data->>'what' = 'factor' LIMIT 1",
            &[Param::from(ctx.tenant.account_id.as_str()), Param::from(me.as_str())],
        )
        .await?;
    if !existing.is_empty() {
        let code = text_of(&input, "proof").map(js_trim).unwrap_or("");
        if code.is_empty() {
            return Err(invalid("proof", "Enter a code from your authenticator app, or a recovery code, to replace your second factor.").into());
        }
        count(&ctx, &mfa_proof(), &me).await?;
        let verdict = service.check_second_factor(&host, &email, code).await?;
        if let Some(refused) = second_factor_refused(verdict, "proof") {
            return Err(refused);
        }
        passed(&ctx, &mfa_proof(), &me).await?;
    }
    let method = text_of(&input, "method").unwrap_or_default().to_owned();
    let passkey = input.get("passkey");
    if method == "passkey" {
        let Some(registration) = passkey else { return Err(invalid("passkey", "Make the passkey with this device's authenticator first.").into()) };
        if !service.add_passkey(&host, &email, registration).await? {
            return Err(invalid("passkey", "The passkey did not verify; make it again on this page.").into());
        }
    }
    let value = if method == "authenticator" { Some(service.add_authenticator(&host, &email).await?) } else { None };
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
    let brand = brand_of(&ctx).await?;
    Ok(json!({ "method": method, "secret": value, "recoveryCodes": codes, "host": brand.map(|b| b.name).unwrap_or_default() }))
}

pub fn enrol_tool() -> Tool {
    platform_tool(Tool {
        input: z::object([
            ("method", method_enum()),
            ("proof", proof_secret(z::string().max(100), None).optional()),
            ("passkey", not_a_guess(z::unknown()).optional()),
        ]),
        output: z::object([("method", method_enum()), ("secret", z::string().nullable()), ("recoveryCodes", z::array(z::string())), ("host", z::string())]),
        shown_once: vec!["secret", "recoveryCodes"],
        changes_sign_in: Some("the second factors you sign in with"),
        tables: vec!["platform_objects"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Remove the factor with auth.mfa.remove, which asks for your password or a code first."),
        principals: PEOPLE.to_vec(),
        permission: contacts_view(),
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
    let (Some(service), Some(At { host, email })) = (service, at) else {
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
        let verdict = service.check_second_factor(&host, &email, code).await?;
        if let Some(refused) = second_factor_refused(verdict, "code") {
            return Err(refused);
        }
    } else if !service.check_password(&host, &email, password).await? {
        return Err(invalid("password", "The password is wrong.").into());
    }
    passed(&ctx, &mfa_proof(), &me).await?;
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

async fn brand_app_host(m: &Db, account_id: &str, brand_id: &str) -> Result<Option<String>, Error> {
    let found = m
        .query(
            "SELECT host FROM identity.hosts WHERE account_id = $1 AND brand_id = $2 AND kind = 'app' AND removed_at IS NULL ORDER BY created_at, host LIMIT 1",
            &[Param::from(account_id), Param::from(brand_id)],
        )
        .await?;
    Ok(found.first().and_then(|row| row.str("host")))
}

fn sso_schema() -> z::Schema {
    z::object([("id", id()), ("brandId", id()), ("issuer", z::string()), ("enforced", z::boolean()), ("emailDomains", z::array(z::string()))])
}

fn sso_out(o: &PlatformObject) -> Value {
    let field = |key: &str| o.get(key).cloned().unwrap_or(Value::Null);
    json!({ "id": o.id, "brandId": field("brandId"), "issuer": field("issuer"), "enforced": field("enforced"), "emailDomains": field("emailDomains") })
}

async fn sso_connect(input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_owner(&ctx).await?;
    let brand_id = text_of(&input, "brandId").unwrap_or_default().to_owned();
    if one(db_of(&ctx)?, "SELECT 1 FROM brands WHERE account_id = tenancy.account_id() AND id = $1", &[Param::from(brand_id.as_str())]).await?.is_none() {
        return Err(not_found().into());
    }
    let issuer = text_of(&input, "issuer").unwrap_or_default().to_owned();
    if !is_https(&issuer) {
        return Err(invalid("issuer", "The provider must be reached over https.").into());
    }
    let mut email_domains: Vec<String> = Vec::new();
    for domain in input.get("emailDomains").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        let normal = normal_email_domain(domain);
        if !normal.is_empty() && !email_domains.contains(&normal) {
            email_domains.push(normal);
        }
    }
    if email_domains.is_empty() {
        return Err(invalid("emailDomains", "Name the email domains whose people may sign in through this connection (at least one, such as your own work email's domain).").into());
    }
    let p = platform_of(&ctx)?;
    let m = migrator(&p).await?;
    let host = brand_app_host(&m, &ctx.tenant.account_id, &brand_id).await?;
    let (Some(service), Some(host)) = (passwords(&ctx), host) else {
        return Err(invalid("brandId", "Single sign-on needs the sign-in service on one of the Brand's app hosts, which is not set up here.").into());
    };
    let client_id = text_of(&input, "clientId").unwrap_or_default().to_owned();
    let client_secret = text_of(&input, "clientSecret").unwrap_or_default().to_owned();
    let provider = ExternalProvider { issuer: issuer.clone(), client_id: client_id.clone(), client_secret };
    let idp = match service.add_identity_provider(&host, &provider).await {
        Ok(idp) => idp,
        Err(SignInError::Refused(refusal)) => return Err(invalid("issuer", format!("The identity provider could not be added: {}", refusal.0)).into()),
        Err(SignInError::Failed(error)) => return Err(error),
    };
    let data = json!({ "what": "sso", "brandId": brand_id, "issuer": issuer, "clientId": client_id, "idpId": idp, "enforced": false, "emailDomains": email_domains });
    let made = create(&ctx, NewObject::new(SIGN_IN, data).account()).await?;
    Ok(json!({ "id": made.id, "brandId": brand_id, "issuer": issuer, "enforced": false, "emailDomains": email_domains }))
}

pub fn sso_connect_tool() -> Tool {
    platform_tool(Tool {
        input: z::object([
            ("brandId", id()),
            ("issuer", z::url()),
            ("clientId", z::string()),
            ("clientSecret", z::string()),
            ("emailDomains", z::array(z::string()).default(json!([]))),
        ]),
        output: sso_schema(),
        tables: vec!["platform_objects"],
        action_class: ActionClass::Reversible,
        scope: ToolScope::Account,
        sensitive: Some(Sensitivity::always(SensitiveKind::KeysPermissionsPayments)),
        permission: manage_settings(),
        examples: vec![json!({ "brandId": EXAMPLE_ID, "issuer": "https://login.example.com", "clientId": "madops", "clientSecret": "secret-value", "emailDomains": ["example.com"] })],
        owner: true,
        handler: handler(sso_connect),
        ..tool("auth.sso.connect")
    })
}

async fn sso_enforce(input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_owner(&ctx).await?;
    let wanted = text_of(&input, "id").unwrap_or_default();
    let found = find_here(&ctx, SIGN_IN, wanted, true, false).await?;
    let Some(found) = found.filter(|f| f.text("what") == Some("sso")) else { return Err(not_found().into()) };
    let mut data = found.data_map();
    data.insert("enforced".into(), input.get("enforced").cloned().unwrap_or(Value::Bool(false)));
    let saved = save(&ctx, &found, Value::Object(data)).await?;
    if saved.version == found.version {
        ctx.activity.keep();
    }
    Ok(sso_out(&saved))
}

pub fn sso_enforce_tool() -> Tool {
    platform_tool(Tool {
        input: z::object([("id", id()), ("enforced", z::boolean())]),
        output: sso_schema(),
        tables: vec!["platform_objects"],
        action_class: ActionClass::Reversible,
        scope: ToolScope::Account,
        sensitive: Some(Sensitivity::always(SensitiveKind::KeysPermissionsPayments)),
        permission: manage_settings(),
        examples: vec![json!({ "id": EXAMPLE_ID, "enforced": true })],
        owner: true,
        handler: handler(sso_enforce),
        ..tool("auth.sso.enforce")
    })
}

async fn sso_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let brand = text_of(&input, "brandId");
    let found = list(db_of(&ctx)?, SIGN_IN, "o.data->>'what' = 'sso' AND o.user_id IS NULL", &[]).await?;
    let connections: Vec<Value> = found.iter().filter(|o| brand.is_none() || o.text("brandId") == brand).map(sso_out).collect();
    Ok(json!({ "connections": connections }))
}

pub fn sso_list_tool() -> Tool {
    platform_tool(Tool {
        input: z::object([("brandId", id().optional())]),
        output: z::object([("connections", z::array(sso_schema()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        scope: ToolScope::Account,
        permission: manage_settings(),
        examples: vec![json!({})],
        handler: handler(sso_list),
        ..tool("auth.sso.list")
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
        input: z::object([("provider", z::enumeration(&["google", "microsoft", "apple"])), ("code", z::string())]),
        output: z::object([("provider", z::string()), ("linked", z::boolean())]),
        changes_sign_in: Some("the outside sign-ins you sign in with"),
        tables: vec!["platform_objects"],
        action_class: ActionClass::Reversible,
        principals: PEOPLE.to_vec(),
        permission: contacts_view(),
        examples: vec![json!({ "provider": "google", "code": "code-from-google" })],
        handler: handler(social_link),
        ..tool("auth.social.link")
    })
}
