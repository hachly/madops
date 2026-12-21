// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use madops_base::context::{BusinessEventInput, CallResult, CheckFor, CheckedFor, Ctx, NestedCallOptions, Place};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::front::start::{url_host, whatwg_url};
use madops_base::identity::provider::{PasswordService, SecondFactor, sign_in_endpoints};
use madops_base::identity::crypto::random_b64url;
use madops_base::identity::in_email_domains;
use madops_base::identity::zitadel::instances::CALLBACK_PATH;
use madops_base::identity::zitadel::passthrough::Form;
use madops_base::kit::{not_a_guess, proof_secret};
use madops_base::outbox::{ActionInput, AppendOptions, append_action};
use madops_base::record::{invalid, not_found};
use madops_base::staff_mcp;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Calls, Permission, RoleAction, Tool, handler};
use madops_base::z;
use regex::Regex;
use serde_json::{Map, Value, json};

use super::common::{
    SIGN_IN, host_visitor, install_host, mcp_host, passwords, quota, sign_back_providers, signed_in, signup_hosts, text_of, trimmed_lower, unauthenticated,
};
use super::texts::{description, title};
use crate::sign_in::{SignInNeeds, Who, email_attempt_key, email_unconfirmed, offers_whole_account, passkey_challenge_address, sign_in_address, sign_in_email, sign_in_needs, sign_in_user, staff_realm};
use crate::store::{NewObject, create};
use crate::util::{defaults, hash, id, migrator, platform_of, platform_tool, request_host, secret};

pub(super) fn tool(name: &'static str) -> Tool {
    Tool { name, title: title(name), description: description(name), ..defaults() }
}

pub(super) fn contacts_view() -> Permission {
    Permission { module: "contacts", action: RoleAction::View }
}

pub(super) fn visitor_or_user() -> Vec<PrincipalKind> {
    vec![PrincipalKind::Visitor, PrincipalKind::User]
}

pub(super) fn has(input: &Value, key: &str) -> bool {
    input.get(key).is_some()
}

pub(super) fn with_query(base: &str, form: &Form) -> Result<String, Error> {
    let Some(url) = whatwg_url(base) else { return Err(Error::other(format!("Invalid URL: {base}"))) };
    let query = form.serialize();
    Ok(if query.is_empty() { url.href } else { format!("{}?{query}", url.href) })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RequestKind {
    FirstParty,
    Mcp,
}

impl RequestKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::FirstParty => "first-party",
            Self::Mcp => "mcp",
        }
    }
}

pub(super) struct Shown {
    client_id: String,
    name: String,
    redirect_host: Option<String>,
    domain: Option<String>,
}

pub(super) struct AuthRequestFor {
    pub kind: RequestKind,
    pub client_id: String,
    redirect_host: Option<String>,
    shown: Option<Shown>,
    front_request: Option<String>,
}

pub(super) async fn auth_request_for(ctx: &Ctx, m: &Db, host: &str, account_id: &str, auth_request: &str) -> Result<Option<AuthRequestFor>, Error> {
    let waiting = match passwords(ctx) {
        Some(service) => match service.auth_request(host, auth_request).await {
            Some(found) => found?,
            None => None,
        },
        None => None,
    };
    let Some(waiting) = waiting else { return Ok(None) };
    let redirect_host = waiting.redirect_uri.as_deref().and_then(url_host);
    let here = m.query("SELECT surface FROM identity.host_client($1, $2)", &[Param::from(host), Param::from(waiting.client_id.as_str())]).await?;
    if let Some(row) = here.first() {
        if matches!(row.str("surface").as_deref(), Some("web" | "cli" | "app")) {
            return Ok(Some(AuthRequestFor { kind: RequestKind::FirstParty, client_id: waiting.client_id, redirect_host, shown: None, front_request: None }));
        }
        return Ok(None);
    }
    let elsewhere = m.query("SELECT 1 FROM identity.clients WHERE account_id = $1 AND client_id = $2 LIMIT 1", &[Param::from(account_id), Param::from(waiting.client_id.as_str())]).await?;
    if !elsewhere.is_empty() {
        return Ok(None);
    }
    let brokered = m
        .query(
            "SELECT client_id, name, redirect_uris, registered, front_client_id FROM identity.mcp_clients WHERE account_id = $1 AND host = $2 AND service_client_id = $3",
            &[Param::from(account_id), Param::from(host), Param::from(waiting.client_id.as_str())],
        )
        .await?
        .into_iter()
        .next();
    let asked = match &brokered {
        None => None,
        Some(brokered) => m
            .query(
                "SELECT redirect_uri, client_state FROM identity.mcp_sign_ins WHERE auth_request = $1 AND host = $2 AND client_id = $3",
                &[Param::from(auth_request), Param::from(host), Param::from(brokered.string("client_id"))],
            )
            .await?
            .into_iter()
            .next(),
    };
    if let Some(front_client_id) = brokered.as_ref().and_then(|b| b.str("front_client_id")) {
        let state = asked.as_ref().and_then(|a| a.str("client_state")).unwrap_or_default();
        let front = m
            .query(
                "SELECT id, client_id, redirect_uri FROM identity.front_requests
          WHERE id = $1 AND host = $2 AND account_id = $3 AND client_id = $4 AND grant_id IS NULL AND code_sha256 IS NULL AND created_at > now() - interval '30 minutes'",
                &[Param::from(state), Param::from(host), Param::from(account_id), Param::from(front_client_id)],
            )
            .await?;
        let Some(front) = front.first() else { return Ok(None) };
        let front_client = front.string("client_id");
        let shown = Shown {
            name: brokered.as_ref().map(|b| b.string("name")).unwrap_or_default(),
            redirect_host: url_host(&front.string("redirect_uri")).filter(|h| !h.is_empty()),
            domain: if front_client.starts_with("https://") { url_host(&front_client) } else { None },
            client_id: front_client,
        };
        return Ok(Some(AuthRequestFor { kind: RequestKind::Mcp, client_id: waiting.client_id, redirect_host, shown: Some(shown), front_request: Some(front.string("id")) }));
    }
    let shown = brokered.as_ref().map(|brokered| {
        let first = asked.as_ref().and_then(|a| a.str("redirect_uri")).or_else(|| match brokered.value("redirect_uris") {
            Value::Array(items) => items.first().and_then(Value::as_str).map(str::to_owned),
            _ => None,
        });
        let client_id = brokered.string("client_id");
        Shown {
            name: brokered.string("name"),
            redirect_host: first.as_deref().and_then(url_host),
            domain: if brokered.bool("registered") == Some(true) { None } else { url_host(&client_id) },
            client_id,
        }
    });
    Ok(Some(AuthRequestFor { kind: RequestKind::Mcp, client_id: waiting.client_id, redirect_host, shown, front_request: None }))
}

async fn requests_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let host = request_host(&ctx).await?;
    let found = match &host {
        None => None,
        Some(host) => {
            let p = platform_of(&ctx)?;
            let m = migrator(&p).await?;
            auth_request_for(&ctx, &m, host, &ctx.tenant.account_id, text_of(&input, "authRequest").unwrap_or_default()).await?
        }
    };
    let Some(found) = found else { return Err(not_found().into()) };
    let shown = if found.kind == RequestKind::Mcp { found.shown.as_ref() } else { None };
    Ok(json!({
        "kind": found.kind.as_str(),
        "clientId": shown.map_or(found.client_id.clone(), |s| s.client_id.clone()),
        "clientName": shown.map(|s| s.name.clone()),
        "clientDomain": shown.and_then(|s| s.domain.clone()),
        "redirectHost": shown.and_then(|s| s.redirect_host.clone()).or(found.redirect_host.clone()),
        "verified": found.kind == RequestKind::FirstParty,
    }))
}

pub fn requests_get_tool() -> Tool {
    platform_tool(Tool {
        input: z::object([("authRequest", z::string().min(1).max(200))]),
        output: z::object([
            ("kind", z::enumeration(&["first-party", "mcp"])),
            ("clientId", z::string()),
            ("clientName", z::string().nullable()),
            ("clientDomain", z::string().nullable()),
            ("redirectHost", z::string().nullable()),
            ("verified", z::boolean()),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        principals: visitor_or_user(),
        permission: contacts_view(),
        visitor: Some(host_visitor(false)),
        examples: vec![json!({ "authRequest": "V2_0123456789" })],
        handler: handler(requests_get),
        ..tool("auth.requests.get")
    })
}

pub(super) async fn connect_ticket(m: &Db, account_id: &str, brand_id: &str, host: &str, user_id: &str, auth_request: &str) -> Result<String, Error> {
    let ticket = secret("pct");
    m.query(
        "INSERT INTO identity.connect_tickets (account_id, ticket_sha256, user_id, brand_id, host, auth_request, expires_at) VALUES ($1, $2, $3, $4, $5, $6, now() + interval '10 minutes')",
        &[Param::from(account_id), Param::from(hash(&ticket)), Param::from(user_id), Param::from(brand_id), Param::from(host), Param::from(auth_request)],
    )
    .await?;
    Ok(ticket)
}

const SIGN_IN_PAUSED: &str = "auth.sign-in.paused";

struct Attempt {
    host: String,
    email: String,
    n: i64,
    address: Option<String>,
}

async fn count_sign_in(ctx: &Ctx, host: &str, email: &str) -> Result<Attempt, Error> {
    let address = ctx.client_address.clone();
    if let Some(address) = &address {
        ctx.services.count_attempt(sign_in_address().name, address).await?;
    }
    let counted = ctx.services.count_attempt(sign_in_email().name, &email_attempt_key(host, email)).await?;
    Ok(Attempt { host: host.to_owned(), email: email.to_owned(), n: counted.get("n").and_then(Value::as_i64).unwrap_or(0), address })
}

async fn sign_in_passed(ctx: &Ctx, attempt: &Attempt) -> Result<(), Error> {
    ctx.services.passed_attempt(sign_in_email().name, &email_attempt_key(&attempt.host, &attempt.email)).await?;
    if let Some(address) = &attempt.address {
        ctx.services.passed_attempt(sign_in_address().name, address).await?;
    }
    Ok(())
}

async fn sign_in_failed(ctx: &Ctx, attempt: &Attempt, brand_id: &str) -> Result<(), Error> {
    let limit = sign_in_email();
    let rule = |key: &str| limit.rule.get(key).and_then(Value::as_i64).unwrap_or_default();
    if attempt.n != rule("pauseAfter") {
        return Ok(());
    }
    let pause_ms = rule("pauseMs");
    let minutes = if pause_ms % 60_000 == 0 { json!(pause_ms / 60_000) } else { json!(pause_ms as f64 / 60_000.0) };
    let tenant = ctx.tenant.clone();
    let mut data = Map::new();
    data.insert("emailHash".into(), json!(hash(&attempt.email)));
    data.insert("host".into(), json!(attempt.host));
    data.insert("brandId".into(), json!(brand_id));
    data.insert("minutes".into(), minutes);
    let mut event = BusinessEventInput::new(SIGN_IN_PAUSED, data);
    event.sub_account = Place::of(tenant.sub_account_id.clone());
    let action = ActionInput { action: "auth.sessions.create".into(), action_class: Some(ActionClass::Irreversible), lines: vec![], events: vec![event], ..ActionInput::default() };
    ctx.services
        .tell_once(
            limit.name,
            &email_attempt_key(&attempt.host, &attempt.email),
            Some(Box::new(move |db: Db| {
                Box::pin(async move {
                    append_action(&db, &tenant, &action, &AppendOptions::default()).await?;
                    Ok(())
                })
            })),
        )
        .await?;
    Ok(())
}

async fn refuse(service: &Arc<dyn PasswordService>, host: &str, error: ToolError) -> Result<Value, Error> {
    if let Some(done) = service.refuse(host).await {
        done?;
    }
    Err(error.into())
}

async fn sessions_create(input: Value, mut ctx: Ctx) -> Result<Value, Error> {
    let wrong = || unauthenticated("The email or password is wrong.");
    let host = request_host(&ctx).await?;
    let (Some(host), Some(brand_id), Some(service)) = (host, ctx.tenant.brand_id.clone(), passwords(&ctx)) else { return Err(wrong().into()) };
    let account_id = ctx.tenant.account_id.clone();
    let p = platform_of(&ctx)?;
    let m = migrator(&p).await?;
    let auth_request = text_of(&input, "authRequest").map(str::to_owned);
    let request_for = match &auth_request {
        None => None,
        Some(asked) => auth_request_for(&ctx, &m, &host, &account_id, asked).await?,
    };
    if auth_request.is_some() && request_for.is_none() {
        return refuse(&service, &host, wrong()).await;
    }
    let staff = staff_realm(&m, &account_id).await?;
    if staff {
        if request_for.as_ref().is_some_and(|r| r.kind == RequestKind::Mcp && (!staff_mcp::enabled() || r.shown.is_none() || has(&input, "handover"))) {
            return Err(unauthenticated("Our Operators connect no assistants.").into());
        }
        if has(&input, "external") || !has(&input, "passkey") || has(&input, "password") {
            return Err(unauthenticated("Sign in here with your passkey.").into());
        }
    }
    let user;
    let mut needs: &'static str;
    let mut set_up: Option<(String, Vec<String>)> = None;
    let mut handed_over = false;
    if let Some(handover) = text_of(&input, "handover") {
        let gone = || unauthenticated("This sign-in link was used or has expired. Sign in with your password.");
        if request_for.is_none() {
            return Err(gone().into());
        }
        let taken = m
            .query(
                "UPDATE identity.handover_tickets c SET used_at = now()
            WHERE c.account_id = $1 AND c.ticket_sha256 = $2 AND c.host = $3 AND c.brand_id = $4 AND c.used_at IS NULL AND c.expires_at > now()
              AND EXISTS (SELECT 1 FROM identity.hosts h WHERE h.account_id = c.account_id AND h.brand_id = c.brand_id AND h.host = c.host AND h.removed_at IS NULL)
              -- Never once the Owner's sessions were ended after it was given (a password reset).
              AND NOT EXISTS (SELECT 1 FROM public.users u WHERE u.account_id = c.account_id AND u.id = c.user_id AND u.sessions_ended_at >= c.created_at)
            RETURNING c.user_id",
                &[Param::from(account_id.as_str()), Param::from(hash(handover)), Param::from(host.as_str()), Param::from(brand_id.as_str())],
            )
            .await?;
        let found = match taken.first() {
            Some(row) => sign_in_user(&m, &account_id, &brand_id, Who::UserId(&row.string("user_id"))).await?,
            None => None,
        };
        let Some(found) = found else { return Err(gone().into()) };
        if email_unconfirmed(&m, &account_id, &found.id).await? {
            return Err(gone().into());
        }
        needs = sign_in_needs(&m, &account_id, &brand_id, &found).await?.as_str();
        if needs != SignInNeeds::Nothing.as_str() {
            return Err(unauthenticated("Sign in with your password to finish: this account asks for more than this sign-in link can give.").into());
        }
        user = found;
        handed_over = true;
    } else if let Some(external) = input.get("external") {
        let named = text_of(external, "provider").unwrap_or_default();
        let code = text_of(external, "code").unwrap_or_default();
        let social = ["google", "microsoft", "apple"].into_iter().find(|p| *p == named);
        let mut provider: Option<String> = social.map(str::to_owned);
        let mut company = false;
        let mut domains: Vec<String> = Vec::new();
        if social.is_none() {
            let sso = m
                .query(
                    "SELECT data->>'idpId' AS idp, data->'emailDomains' AS domains FROM platform_objects WHERE account_id = $1 AND kind = 'sign-in' AND deleted_at IS NULL AND data->>'what' = 'sso' AND data->>'brandId' = $2::text AND id::text = $3",
                    &[Param::from(account_id.as_str()), Param::from(brand_id.as_str()), Param::from(named)],
                )
                .await?;
            let sso = sso.first();
            provider = sso.and_then(|row| row.str("idp"));
            if let Some(Value::Array(listed)) = sso.map(|row| row.value("domains")) {
                domains = listed.iter().filter_map(Value::as_str).map(str::to_owned).collect();
            }
            company = true;
        }
        let signed_in_as = match &provider {
            None => None,
            Some(provider) => service.sign_in_externally(&host, provider, code).await?,
        };
        let Some(email) = signed_in_as.filter(|email| !company || in_email_domains(email, &domains)) else {
            return Err(unauthenticated("The sign-in did not go through; try again.").into());
        };
        let Some(found) = sign_in_user(&m, &account_id, &brand_id, Who::Email(&email)).await? else {
            return Err(unauthenticated("You have no User here yet. Ask whoever runs this account to invite you, then sign in again.").into());
        };
        needs = sign_in_needs(&m, &account_id, &brand_id, &found).await?.as_str();
        if company {
            needs = SignInNeeds::Nothing.as_str();
        }
        user = found;
    } else if has(&input, "passkey") && !has(&input, "password") {
        let Some(email) = text_of(&input, "email") else { return Err(wrong().into()) };
        let no_passkey = || unauthenticated("The passkey did not work here.");
        let email = trimmed_lower(email);
        let attempt = count_sign_in(&ctx, &host, &email).await?;
        let found = sign_in_user(&m, &account_id, &brand_id, Who::Email(&email)).await?;
        let passed = match &found {
            None => false,
            Some(_) => service.check_passkey(&host, &email, input.get("passkey").unwrap_or(&Value::Null)).await?,
        };
        let found = match found {
            Some(found) if passed => found,
            other => {
                sign_in_failed(&ctx, &attempt, &brand_id).await?;
                if other.is_none() {
                    return refuse(&service, &host, no_passkey()).await;
                }
                return Err(no_passkey().into());
            }
        };
        sign_in_passed(&ctx, &attempt).await?;
        needs = sign_in_needs(&m, &account_id, &brand_id, &found).await?.as_str();
        if needs == SignInNeeds::SecondFactor.as_str() || needs == SignInNeeds::SetUpSecondFactor.as_str() {
            needs = SignInNeeds::Nothing.as_str();
        }
        user = found;
    } else {
        let (Some(email), Some(password)) = (text_of(&input, "email"), text_of(&input, "password")) else { return Err(wrong().into()) };
        let email = trimmed_lower(email);
        let attempt = count_sign_in(&ctx, &host, &email).await?;
        let Some(found) = sign_in_user(&m, &account_id, &brand_id, Who::Email(&email)).await? else {
            sign_in_failed(&ctx, &attempt, &brand_id).await?;
            return refuse(&service, &host, wrong()).await;
        };
        if !service.check_password(&host, &email, password).await? {
            sign_in_failed(&ctx, &attempt, &brand_id).await?;
            return Err(wrong().into());
        }
        sign_in_passed(&ctx, &attempt).await?;
        needs = sign_in_needs(&m, &account_id, &brand_id, &found).await?.as_str();
        let second = needs == SignInNeeds::SecondFactor.as_str() || needs == SignInNeeds::SetUpSecondFactor.as_str();
        if let Some(code) = text_of(&input, "code").filter(|_| second) {
            match service.check_second_factor(&host, &email, code).await? {
                SecondFactor::Paused => return Err(quota("Too many wrong codes: sign-in attempts are paused for a while. Try again later.").into()),
                SecondFactor::Wrong => return Err(unauthenticated("The code is wrong.").into()),
                SecondFactor::Passed => {}
            }
            if needs == SignInNeeds::SetUpSecondFactor.as_str() {
                let ticket = connect_ticket(&m, &account_id, &brand_id, &host, &found.id, auth_request.as_deref().unwrap_or("direct-sign-in")).await?;
                ctx.enter_signed_in_user(&hash(&ticket)).await?;
                create(&ctx, NewObject::new(SIGN_IN, json!({ "what": "factor", "method": "authenticator" })).account().of_user(found.id.clone())).await?;
            }
            needs = SignInNeeds::Nothing.as_str();
        } else if needs == SignInNeeds::SetUpSecondFactor.as_str() && text_of(&input, "setUp") == Some("authenticator") {
            let made = service.add_authenticator(&host, &email).await?;
            set_up = Some((made, service.add_recovery_codes(&host, &email).await?));
        }
        user = found;
    }
    let mut callback_url: Option<String> = None;
    let mut ticket: Option<String> = None;
    let mut reached: Option<Vec<Value>> = None;
    let mut whole_account: Option<bool> = None;
    let mut account_kind: Option<String> = None;
    let nothing = needs == SignInNeeds::Nothing.as_str();
    match (&auth_request, nothing) {
        (Some(asked), true) if request_for.as_ref().is_some_and(|r| r.kind == RequestKind::Mcp) => {
            ticket = Some(connect_ticket(&m, &account_id, &brand_id, &host, &user.id, asked).await?);
            needs = "consent";
            if staff {
                account_kind = Some("install".to_owned());
            } else {
                let rows = m
                    .query(
                        "SELECT id, name FROM sub_accounts WHERE account_id = $1 AND id = ANY($2::uuid[]) AND deleted_at IS NULL ORDER BY lower(name), id",
                        &[Param::from(account_id.as_str()), Param::array(&user.sub_account_ids)],
                    )
                    .await?;
                reached = Some(rows.iter().map(|row| json!({ "id": row.value("id"), "name": row.value("name") })).collect());
                whole_account = Some(offers_whole_account(&m, &account_id, &user.id).await?);
                let kind = m.query("SELECT kind FROM accounts WHERE id = $1", &[Param::from(account_id.as_str())]).await?;
                account_kind = Some(kind.first().and_then(|row| row.str("kind")).unwrap_or_else(|| "agency".to_owned()));
            }
        }
        (Some(asked), true) => {
            let finished = if handed_over { service.finish_sign_in_vouched(&host, asked, &user.email).await } else { service.finish_sign_in(&host, asked, &user.email).await };
            let finished = match finished {
                Some(found) => found?,
                None => None,
            };
            let Some(finished) = finished else { return Err(unauthenticated("This sign-in page has expired; open it again from the app.").into()) };
            callback_url = Some(finished);
            signed_in(&m, &account_id, &user.id, ctx.now()).await?;
        }
        _ => {}
    }
    let mut data = Map::new();
    data.insert("userId".into(), json!(user.id));
    data.insert("brandId".into(), json!(brand_id));
    data.insert("host".into(), json!(host));
    data.insert("needs".into(), json!(needs));
    ctx.activity.event(BusinessEventInput::new("auth.signed-in", data));
    let mut out = Map::new();
    out.insert("userId".into(), json!(user.id));
    out.insert("subAccountIds".into(), json!(user.sub_account_ids));
    out.insert("needs".into(), json!(needs));
    if let Some(callback_url) = callback_url {
        out.insert("callbackUrl".into(), json!(callback_url));
    }
    if let Some(ticket) = ticket {
        out.insert("connectTicket".into(), json!(ticket));
    }
    if let Some((made, codes)) = set_up {
        out.insert("secret".into(), json!(made));
        out.insert("recoveryCodes".into(), json!(codes));
    }
    if let Some(reached) = reached {
        out.insert("subAccounts".into(), Value::Array(reached));
    }
    if let Some(whole_account) = whole_account {
        out.insert("accountScope".into(), json!(whole_account));
    }
    if let Some(account_kind) = account_kind {
        out.insert("accountKind".into(), json!(account_kind));
    }
    Ok(Value::Object(out))
}

pub fn sessions_create_tool() -> Tool {
    platform_tool(Tool {
        input: z::object([
            ("email", z::string().optional()),
            ("password", proof_secret(z::string(), None).optional()),
            ("code", proof_secret(z::string(), None).optional()),
            ("passkey", not_a_guess(z::unknown()).optional()),
            ("external", z::object([("provider", z::string().min(1).max(100)), ("code", not_a_guess(z::string().min(1).max(4000)))]).optional()),
            ("authRequest", z::string().min(1).max(200).optional()),
            ("handover", proof_secret(z::string().min(1).max(200), None).optional()),
            ("setUp", z::literal(json!("authenticator")).optional()),
        ]),
        output: z::object([
            ("userId", id()),
            ("subAccountIds", z::array(id())),
            ("needs", z::enumeration(&["nothing", "second-factor", "set-up-second-factor", "identity-provider", "consent"])),
            ("callbackUrl", z::string().optional()),
            ("connectTicket", z::string().optional()),
            ("secret", z::string().optional()),
            ("recoveryCodes", z::array(z::string()).optional()),
            ("subAccounts", z::array(z::object([("id", id()), ("name", z::string())])).optional()),
            ("accountScope", z::boolean().optional()),
            ("accountKind", z::enumeration(&["agency", "single-business", "install"]).optional()),
        ]),
        shown_once: vec!["callbackUrl", "connectTicket", "secret", "recoveryCodes"],
        tables: vec!["platform_objects"],
        action_class: ActionClass::Irreversible,
        principals: visitor_or_user(),
        permission: contacts_view(),
        visitor: Some(host_visitor(false)),
        attempt_limits: vec![sign_in_email(), sign_in_address()],
        examples: vec![json!({ "email": "sam@example.com", "password": "correct horse battery staple" })],
        handler: handler(sessions_create),
        ..tool("auth.sessions.create")
    })
}

async fn connect_approve(input: Value, mut ctx: Ctx) -> Result<Value, Error> {
    let host = request_host(&ctx).await?;
    let (Some(host), Some(service)) = (host, passwords(&ctx)) else { return Err(not_found().into()) };
    let ticket = text_of(&input, "ticket").unwrap_or_default();
    let entered = ctx.enter_signed_in_user(&hash(ticket)).await?;
    let user_id = text_of(&entered, "userId").unwrap_or_default().to_owned();
    let auth_request = text_of(&entered, "authRequest").unwrap_or_default().to_owned();
    let p = platform_of(&ctx)?;
    let account_id = ctx.tenant.account_id.clone();
    let waiting = auth_request_for(&ctx, &migrator(&p).await?, &host, &account_id, &auth_request).await?;
    let gone = || ToolError::new(ErrorCode::NotFound, "This sign-in has ended. Connect the assistant again from where you started.");
    let Some(waiting) = waiting.filter(|w| w.kind == RequestKind::Mcp) else { return Err(gone().into()) };
    let staff = staff_realm(ctx.db()?, &account_id).await?;
    if staff && (!staff_mcp::enabled() || waiting.shown.is_none() || ["accountScope", "subAccountIds", "access", "spendingCap"].iter().any(|key| has(&input, key))) {
        return Err(gone().into());
    }
    let account_scope = input.get("accountScope").and_then(Value::as_bool);
    let sub_account_ids: Option<Vec<String>> = input.get("subAccountIds").and_then(Value::as_array).map(|ids| ids.iter().filter_map(Value::as_str).map(str::to_owned).collect());
    let picked = sub_account_ids.as_ref().map_or(0, Vec::len);
    let only = if account_scope != Some(true) && picked == 1 { sub_account_ids.as_ref().and_then(|ids| ids.first().cloned()) } else { None };
    if only.is_none() && (account_scope == Some(true) || picked > 1) {
        let may = ctx.services.check_for(CheckFor { tool: Some("grants.create".into()), ..CheckFor::default() }).await?;
        if !matches!(may, CheckedFor::Allow(_)) {
            let message = if account_scope == Some(true) {
                "Your Role does not cover the whole Account, so you cannot give an assistant all of it. Choose the Sub-accounts it may use instead."
            } else {
                "Your Roles are each in one Sub-account, so an assistant can be given one Sub-account at a time. Choose one."
            };
            return Err(ToolError::new(ErrorCode::Forbidden, message).into());
        }
    }
    let mut asked = Map::new();
    asked.insert("clientId".into(), json!(waiting.client_id));
    for key in ["subAccountIds", "accountScope", "access", "spendingCap"] {
        if let Some(value) = input.get(key) {
            asked.insert(key.into(), value.clone());
        }
    }
    if staff {
        asked.insert("accountScope".into(), json!(true));
        asked.insert("tools".into(), json!(staff_mcp::READS));
        asked.insert("expiresAt".into(), json!(madops_base::json::iso_ms(ctx.now() + 365 * 86_400_000)));
    }
    let made = ctx.tools().call_with("grants.create", Value::Object(asked), NestedCallOptions { sub_account_id: only, ..NestedCallOptions::default() }).await?;
    let grant_id = match made {
        CallResult::Ok { data, .. } => data.get("id").cloned().unwrap_or(Value::Null),
        CallResult::Err(error) => return Err(Error::Tool(error)),
    };
    let m = migrator(&p).await?;
    if let Some(front) = &waiting.front_request {
        let moved = m
            .execute(
                "UPDATE identity.front_requests SET user_id = $2, grant_id = $3 WHERE id = $1 AND grant_id IS NULL",
                &[Param::from(front.as_str()), Param::from(user_id.as_str()), Param::from(&grant_id)],
            )
            .await?;
        if moved == 0 {
            return Err(gone().into());
        }
    }
    let user = m.query("SELECT email::text AS email FROM users WHERE account_id = $1 AND id = $2", &[Param::from(account_id.as_str()), Param::from(user_id.as_str())]).await?;
    let finished = match user.first() {
        None => None,
        Some(row) => match service.finish_sign_in_vouched(&host, &auth_request, &row.string("email")).await {
            Some(found) => found?,
            None => None,
        },
    };
    let Some(callback_url) = finished else { return Err(gone().into()) };
    signed_in(&m, &account_id, &user_id, ctx.now()).await?;
    Ok(json!({ "grantId": grant_id, "callbackUrl": callback_url }))
}

pub fn connect_approve_tool() -> Tool {
    platform_tool(Tool {
        input: z::object([
            ("ticket", z::string().min(1).max(200)),
            ("subAccountIds", z::array(id()).optional()),
            ("accountScope", z::boolean().optional()),
            ("access", z::enumeration(&["read-draft", "full"]).optional()),
            ("spendingCap", z::object([("amountMicros", z::number().int().min(0)), ("currency", z::string().length(3))]).optional()),
        ]),
        output: z::object([("grantId", id()), ("callbackUrl", z::string())]),
        shown_once: vec!["callbackUrl"],
        tables: vec!["platform_objects"],
        action_class: ActionClass::Irreversible,
        principals: vec![PrincipalKind::Visitor],
        permission: contacts_view(),
        visitor: Some(host_visitor(false)),
        calls: Some(Calls::Only(vec!["grants.create"])),
        examples: vec![json!({ "ticket": "pct_ticket-from-the-sign-in", "access": "read-draft" })],
        handler: handler(connect_approve),
        ..tool("auth.connect.approve")
    })
}

async fn company_connections(m: &Db, account_id: &str, brand_id: Option<&str>) -> Result<Vec<Value>, Error> {
    let Some(brand_id) = brand_id else { return Ok(Vec::new()) };
    let rows = m
        .query(
            "SELECT id::text AS id, data->>'issuer' AS issuer FROM platform_objects WHERE account_id = $1 AND kind = 'sign-in' AND deleted_at IS NULL AND data->>'what' = 'sso' AND data->>'brandId' = $2::text ORDER BY created_at, id",
            &[Param::from(account_id), Param::from(brand_id)],
        )
        .await?;
    Ok(rows.iter().map(|row| json!({ "id": row.string("id"), "issuerHost": row.str("issuer").and_then(|issuer| url_host(&issuer)).unwrap_or_default() })).collect())
}

async fn sign_in_get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Some(host) = request_host(&ctx).await? else { return Err(not_found().into()) };
    let p = platform_of(&ctx)?;
    let m = migrator(&p).await?;
    let account_id = ctx.tenant.account_id.as_str();
    let rows = m
        .query(
            "SELECT c.surface, c.client_id, h.kind FROM identity.clients c JOIN identity.hosts h ON h.account_id = c.account_id AND h.brand_id = c.brand_id AND h.host = c.host
          WHERE c.host = $1 AND c.account_id = $2 AND c.surface IN ('web', 'cli', 'portal') AND h.removed_at IS NULL",
            &[Param::from(host.as_str()), Param::from(account_id)],
        )
        .await?;
    let client = |surface: &str| rows.iter().find(|r| r.str("surface").as_deref() == Some(surface)).map_or(Value::Null, |r| r.value("client_id"));
    let endpoints = sign_in_endpoints(&host);
    let portal = rows.iter().any(|r| r.str("kind").as_deref() == Some("portal"));
    let staff = !portal && staff_realm(&m, account_id).await?;
    let service = passwords(&ctx);
    let install = install_host(&p);
    let sign_back = if portal || install.is_none() { Vec::new() } else { sign_back_providers(&p, service.as_ref()).await.unwrap_or_default() };
    let outside = if staff || portal {
        json!({ "social": [], "companies": [] })
    } else {
        let social = match &service {
            Some(service) => match service.social_providers(&host).await {
                Some(listed) => listed?.into_iter().map(|p| p.as_str()).collect(),
                None => Vec::new(),
            },
            None => Vec::new(),
        };
        json!({ "social": social, "companies": company_connections(&m, account_id, ctx.tenant.brand_id.as_deref()).await? })
    };
    let web = client("web");
    let public_signup = staff && !web.is_null() && signup_hosts(&p).contains(&host);
    let sign_back = match install {
        Some(install) if !sign_back.is_empty() => json!({ "host": install, "providers": sign_back.iter().map(|p| p.as_str()).collect::<Vec<_>>() }),
        _ => Value::Null,
    };
    Ok(json!({
        "issuer": endpoints.issuer,
        "authorizationEndpoint": endpoints.authorization,
        "tokenEndpoint": endpoints.token,
        "clients": { "web": web, "cli": client("cli"), "portal": client("portal") },
        "redirectPath": CALLBACK_PATH,
        "outside": outside,
        "passkeyOnly": staff,
        "publicSignup": public_signup,
        "signBack": sign_back,
        "connectHost": mcp_host(&p),
    }))
}

pub fn sign_in_get_tool() -> Tool {
    platform_tool(Tool {
        input: z::object([]),
        output: z::object([
            ("issuer", z::string()),
            ("authorizationEndpoint", z::string()),
            ("tokenEndpoint", z::string()),
            ("clients", z::object([("web", z::string().nullable()), ("cli", z::string().nullable()), ("portal", z::string().nullable())])),
            ("redirectPath", z::string()),
            (
                "outside",
                z::object([
                    ("social", z::array(z::enumeration(&["google", "microsoft", "apple"]))),
                    ("companies", z::array(z::object([("id", id()), ("issuerHost", z::string())]))),
                ]),
            ),
            ("passkeyOnly", z::boolean()),
            ("publicSignup", z::boolean()),
            ("signBack", z::object([("host", z::string()), ("providers", z::array(z::enumeration(&["google", "apple"])))]).nullable()),
            ("connectHost", z::string().nullable()),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        principals: visitor_or_user(),
        permission: contacts_view(),
        visitor: Some(host_visitor(true)),
        examples: vec![json!({})],
        handler: handler(sign_in_get),
        ..tool("auth.sign-in.get")
    })
}

static SSO_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)^[0-9a-f-]{36}$").expect("connection id pattern"));

async fn outside_provider(m: &Db, account_id: &str, brand_id: &str, provider: &str) -> Result<Option<String>, Error> {
    if let Some(social) = ["google", "microsoft", "apple"].into_iter().find(|p| *p == provider) {
        return Ok(Some(social.to_owned()));
    }
    if !SSO_ID.is_match(provider) {
        return Ok(None);
    }
    let sso = m
        .query(
            "SELECT data->>'idpId' AS idp FROM platform_objects WHERE account_id = $1 AND kind = 'sign-in' AND deleted_at IS NULL AND data->>'what' = 'sso' AND data->>'brandId' = $2::text AND id::text = $3",
            &[Param::from(account_id), Param::from(brand_id), Param::from(provider)],
        )
        .await?;
    Ok(sso.first().and_then(|row| row.str("idp")))
}

async fn external_start(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let host = request_host(&ctx).await?;
    let unavailable = || Error::from(invalid("provider", "This way of signing in is not offered here."));
    let (Some(host), Some(brand_id), Some(service)) = (host, ctx.tenant.brand_id.clone(), passwords(&ctx)) else { return Err(unavailable()) };
    let p = platform_of(&ctx)?;
    let m = migrator(&p).await?;
    let account_id = ctx.tenant.account_id.as_str();
    let auth_request = text_of(&input, "authRequest").unwrap_or_default();
    if auth_request_for(&ctx, &m, &host, account_id, auth_request).await?.is_none() {
        return Err(not_found().into());
    }
    let named = text_of(&input, "provider").unwrap_or_default();
    let Some(provider) = outside_provider(&m, account_id, &brand_id, named).await? else { return Err(unavailable()) };
    let back = |failed: bool| {
        let mut form = Form::default();
        form.set("authRequest", auth_request);
        form.set("provider", named);
        if failed {
            form.set("failed", "1");
        }
        with_query(&format!("https://{host}/sign-in/external"), &form)
    };
    let started = match service.start_external(&host, &provider, &back(false)?, &back(true)?).await {
        Some(found) => found?,
        None => None,
    };
    let Some(url) = started else { return Err(unavailable()) };
    Ok(json!({ "url": url }))
}

pub fn external_start_tool() -> Tool {
    platform_tool(Tool {
        input: z::object([("provider", z::string().min(1).max(100)), ("authRequest", z::string().min(1).max(200))]),
        output: z::object([("url", z::string())]),
        tables: vec![],
        action_class: ActionClass::Read,
        principals: visitor_or_user(),
        permission: contacts_view(),
        visitor: Some(host_visitor(false)),
        examples: vec![json!({ "provider": "google", "authRequest": "V2_0123456789" })],
        handler: handler(external_start),
        ..tool("auth.external.start")
    })
}

fn rp_id(host: &str) -> &str {
    match host.rsplit_once(':') {
        Some((name, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => name,
        _ => host,
    }
}

async fn passkey_challenge(input: Value, ctx: Ctx) -> Result<Value, Error> {
    ctx.activity.keep();
    let host = request_host(&ctx).await?;
    let (Some(host), Some(brand_id), Some(service)) = (host, ctx.tenant.brand_id.clone(), passwords(&ctx)) else {
        return Err(invalid("email", "Passkeys are not offered here.").into());
    };
    if let Some(address) = &ctx.client_address {
        ctx.services.count_attempt(passkey_challenge_address().name, address).await?;
    }
    let email = trimmed_lower(text_of(&input, "email").unwrap_or_default());
    let p = platform_of(&ctx)?;
    let m = migrator(&p).await?;
    let found = sign_in_user(&m, &ctx.tenant.account_id, &brand_id, Who::Email(&email)).await?;
    let started = match found {
        None => None,
        Some(_) => match service.start_passkey_check(&host, &email).await {
            Some(found) => found?,
            None => None,
        },
    };
    if let Some(started) = started {
        return Ok(json!({ "session": started.session, "options": started.options }));
    }
    Ok(json!({
        "session": format!("{}.{}", random_b64url(90), random_b64url(32)),
        "options": { "publicKey": { "challenge": random_b64url(32), "rpId": rp_id(&host), "allowCredentials": [], "userVerification": "preferred", "timeout": 60000 } },
    }))
}

pub fn passkey_challenge_tool() -> Tool {
    platform_tool(Tool {
        input: z::object([("email", z::string().min(1).max(320))]),
        output: z::object([("session", z::string()), ("options", z::unknown())]),
        tables: vec!["tool_attempts"],
        action_class: ActionClass::Irreversible,
        principals: visitor_or_user(),
        permission: contacts_view(),
        visitor: Some(host_visitor(false)),
        attempt_limits: vec![passkey_challenge_address()],
        examples: vec![json!({ "email": "sam@example.com" })],
        handler: handler(passkey_challenge),
        ..tool("auth.passkey.challenge")
    })
}
