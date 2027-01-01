// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::future::Future;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use madops_base::Platform;
use madops_base::context::{BusinessEventInput, ChangeLine, Ctx, Place as LinePlace};
use madops_base::db::{Db, Param, Row};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::identity::crypto::{hex, hmac_sha256, random_bytes, same_bytes, sha256_hex};
use madops_base::identity::jwt::b64url;
use madops_base::identity::password_too_long;
use madops_base::js::encode_uri_component;
use madops_base::json::{iso_ms, stringify};
use madops_base::kit::{Turnstile, bearer_text, postgres_error, read_claims, require_turnstile, sign_claims, turnstile_prompt, visitor_prompt};
use madops_base::kit::attempts::{AttemptRule, define_attempt_limit};
use madops_base::record::{db_of, forbidden, invalid, json_object, kept, not_found, one};
use madops_base::runtime::hidden::no_such_tool;
use madops_base::seams::declared::brands::brands;
use madops_base::seams::declared::wallet::UsagePricing;
use madops_base::shared::email::normalise_email;
use madops_base::shared::js::trim;
use madops_base::shared::words::language_of;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, AttemptLimit, CopyRule, Permission, PublicToken, RoleAction, Tool, UndoRule, VisitorEntry, handler};
use madops_base::typed_secrets::{not_a_guess, proof_secret};
use madops_base::z::{self, Schema};
use madops_base::Module;
use regex::Regex;
use serde_json::{Map, Value, json};

use super::text;
use madops_base::shared::wall_clock::known_time_zone;
use crate::shapes::{account_tool, country_code, currency, defaults, id, instant};
use crate::store::raise_client_created;
use crate::workspace_address::workspace_addresses;

const AGREE_TO_TERMS: &str = "Agree to the terms of service and privacy policy to sign up.";
const SIGNUP_EMAIL: &str = "account-emails.signup";
const SETS_UP: [&str; 2] = ["brands.update", "users.owner.invite"];
const TRIAL: &str = "billing.signup.start";
const GENERAL_SET: &str = "settings.general.set";
const SIGNUP_CARD: &str = "billing.signup.card";
const SIGNUP_PLANS: &str = "billing.signup.plans";
const SIGNUP_IDENTITY: &str = "auth.signup-identity.check";
const SIGNUP_CODE_EMAIL: &str = "account-emails.signup-code";
pub const FOUND_US: [&str; 9] = ["chatgpt", "other-ai", "search", "youtube", "reddit", "linkedin", "x", "friend", "other"];
const WELCOME_LANDING: &str = "/agency?welcome=1";
const CODE_MINUTES: i64 = 15;
const PROVEN_MS: i64 = 2 * 3_600_000;
const CARD_KEPT_MS: i64 = 7 * 86_400_000;
const CODE_CHALLENGE: &str = "signup-code";
const EMAIL_PROOF: &str = "signup-email";
const CARD_TICKET: &str = "signup-card";
const LOCAL_PRICE_WAIT: Duration = Duration::from_secs(2);

static CARD_ADDRESS: LazyLock<AttemptLimit> = LazyLock::new(|| {
    define_attempt_limit(
        "accounts.signup-card.address",
        "account",
        AttemptRule { slow_after: None, pause_after: 10, pause_ms: 3_600_000, quiet_ms: 3_600_000 },
        "refuse",
        "none",
        "Too many cards were tried from here. Try again in an hour.",
    )
});

static CARD_EMAIL: LazyLock<AttemptLimit> = LazyLock::new(|| {
    define_attempt_limit(
        "accounts.signup-card.email",
        "account",
        AttemptRule { slow_after: None, pause_after: 5, pause_ms: 3_600_000, quiet_ms: 3_600_000 },
        "refuse",
        "none",
        "Too many cards were tried for this email. Try again in an hour.",
    )
});

static CODE_ADDRESS: LazyLock<AttemptLimit> = LazyLock::new(|| {
    define_attempt_limit(
        "accounts.signup-code.address",
        "account",
        AttemptRule { slow_after: None, pause_after: 10, pause_ms: 3_600_000, quiet_ms: 3_600_000 },
        "refuse",
        "none",
        "Too many codes were asked for from here. Try again in an hour.",
    )
});

static CODE_EMAIL: LazyLock<AttemptLimit> = LazyLock::new(|| {
    define_attempt_limit(
        "accounts.signup-code.email",
        "account",
        AttemptRule { slow_after: None, pause_after: 5, pause_ms: 86_400_000, quiet_ms: 86_400_000 },
        "refuse",
        "none",
        "We sent this email 5 codes today. Use the newest one, or try again tomorrow.",
    )
});

static CODE_TRIES: LazyLock<AttemptLimit> = LazyLock::new(|| {
    define_attempt_limit(
        "accounts.signup-code.tries",
        "account",
        AttemptRule { slow_after: None, pause_after: 8, pause_ms: 900_000, quiet_ms: 900_000 },
        "refuse",
        "reset",
        "Too many wrong codes. Wait 15 minutes, then send a new code.",
    )
});

static VISITOR_SESSION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^host:.+:([0-9a-f]{32})$").expect("visitor session pattern"));

static VISITOR_HOST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^host:(.+):[0-9a-f]{32}$").expect("visitor host pattern"));

fn not_copied() -> CopyRule {
    CopyRule::not_applicable("Creating an Account makes the place a Snapshot would copy into.")
}

fn created() -> Schema {
    z::object([
        ("id", id()),
        ("name", z::string()),
        ("brand", z::object([("id", id()), ("name", z::string()), ("host", z::string())])),
        ("owner", z::object([("email", z::string()), ("invitationExpiresAt", instant())])),
    ])
}

fn len16(text: &str) -> usize {
    text.encode_utf16().count()
}

fn account_name(raw: &str, path: &str) -> Result<String, Error> {
    let name = trim(raw).to_owned();
    if name.is_empty() {
        return Err(invalid(path, "Give the Account a name.").into());
    }
    if len16(&name) > 200 {
        return Err(invalid(path, "An Account name is at most 200 characters.").into());
    }
    Ok(name)
}

fn owner_email(raw: &str, path: &str) -> Result<String, Error> {
    normalise_email(raw).ok_or_else(|| invalid(path, format!("\"{raw}\" is not an email address.")).into())
}

async fn gate<T, F: Future<Output = Result<T, Error>>>(run: F, closed: fn() -> ToolError) -> Result<T, Error> {
    match run.await {
        Ok(value) => Ok(value),
        Err(error) => {
            let Some(pg) = postgres_error(&error) else { return Err(error) };
            let mut chars = pg.message.chars();
            let message = match chars.next() {
                Some(first) => format!("{}{}.", first.to_uppercase(), chars.as_str()),
                None => ".".to_owned(),
            };
            match pg.code.as_str() {
                "P0002" => Err(closed().into()),
                "42501" => Err(forbidden(message, None).into()),
                "23514" => Err(invalid("name", message).into()),
                "22023" => Err(invalid("token", message).into()),
                _ => Err(error),
            }
        }
    }
}

fn new_password(raw: &str, path: &str) -> Result<String, Error> {
    if len16(raw) < 8 {
        return Err(invalid(path, "A password has at least 8 characters.").into());
    }
    if let Some(problem) = password_too_long(raw) {
        return Err(invalid(path, problem).into());
    }
    Ok(raw.to_owned())
}

const SETUP_TOKEN_WHERE: &str = "It is MADOS_SETUP_TOKEN in this install's settings: in selfhost/.env on a self-hosted install, where sh selfhost/init-env.sh wrote it, or, where the settings come from Google Cloud's Secret Manager, the secret whose name ends in -setup-token.";

fn check_setup_token(given: Option<&str>, expected: &str) -> Result<(), Error> {
    let Some(given) = given.filter(|g| !trim(g).is_empty()) else {
        return Err(invalid("setupToken", format!("Give this install's setup token. {SETUP_TOKEN_WHERE}")).into());
    };
    if !same_bytes(sha256_hex(trim(given)).as_bytes(), expected.as_bytes()) {
        return Err(invalid("setupToken", format!("That is not this install's setup token. {SETUP_TOKEN_WHERE}")).into());
    }
    Ok(())
}

async fn request_host(db: &Db) -> Result<Option<String>, Error> {
    let row = one(db, "SELECT current_setting('mados.request_host', true) AS host", &[]).await?;
    Ok(row.and_then(|r| r.str("host")).filter(|h| !h.is_empty()))
}

async fn nested(ctx: &Ctx, name: &str, input: Value) -> Result<Value, Error> {
    Ok(ctx.tools().call(name, input).await?.into_result()?)
}

fn platform(ctx: &Ctx) -> Option<Platform> {
    crate::services::platform_of(ctx)
}

pub(super) fn signup_hosts(ctx: &Ctx) -> Vec<String> {
    platform(ctx)
        .and_then(|p| p.settings().ok().map(|s| s.signup_hosts.iter().map(|h| trim(h).to_lowercase()).filter(|h| !h.is_empty()).collect()))
        .unwrap_or_default()
}

fn turnstile(ctx: &Ctx) -> Option<Arc<dyn Turnstile>> {
    ctx.services.seams().find::<dyn Turnstile>()
}

async fn visitor_checked(ctx: &Ctx) -> Result<(), Error> {
    let Some(service) = turnstile(ctx) else { return Ok(()) };
    require_turnstile(Some(service), ctx, "signup").await.map_err(|error| match error {
        Error::Tool(problem) if problem.code == ErrorCode::Internal => {
            let message = problem.message.clone();
            Error::Tool(problem.with_field("turnstile", message))
        }
        other => other,
    })
}

fn visitor_session(ctx: &Ctx) -> String {
    VISITOR_SESSION.captures(&ctx.tenant.principal.id).and_then(|c| c.get(1)).map(|m| m.as_str().to_owned()).unwrap_or_default()
}

fn steps_key(ctx: &Ctx) -> Result<[u8; 32], Error> {
    let Some(platform) = platform(ctx) else { return Err(Error::other("sign-up has no server keys here")) };
    platform.key("signup-steps")
}

fn signed(ctx: &Ctx, token: &str, kind: &str) -> Result<Option<Map<String, Value>>, Error> {
    let key = steps_key(ctx)?;
    Ok(match read_claims(&key, token) {
        Some(Value::Object(claims)) if claims.get("k").and_then(Value::as_str) == Some(kind) => Some(claims),
        _ => None,
    })
}

fn said<'a>(claims: &'a Map<String, Value>, key: &str) -> &'a str {
    claims.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn live(ctx: &Ctx, claims: &Map<String, Value>) -> bool {
    claims.get("x").and_then(Value::as_i64).is_some_and(|x| x > ctx.now())
}

fn code_of(key: &[u8], email: &str, nonce: &str) -> String {
    let mac = hmac_sha256(key, format!("signup-code\n{email}\n{nonce}").as_bytes());
    let n = mac.iter().take(4).fold(0u32, |n, b| (n << 8) | u32::from(*b)) % 1_000_000;
    format!("{n:06}")
}

struct Proven {
    email: String,
    via: String,
}

async fn proven(ctx: &Ctx, identity: &str, host: &str) -> Result<Proven, Error> {
    if let Some(claims) = signed(ctx, identity, EMAIL_PROOF)? {
        if said(&claims, "h") != host || said(&claims, "s") != visitor_session(ctx) || !live(ctx, &claims) {
            return Err(invalid("identity", "Your email check has expired. Enter your email again for a new code.").into());
        }
        return Ok(Proven { email: said(&claims, "e").to_owned(), via: "email-code".to_owned() });
    }
    let proved = nested(ctx, SIGNUP_IDENTITY, json!({ "proof": identity })).await?;
    Ok(Proven {
        email: proved.get("email").and_then(Value::as_str).unwrap_or_default().to_owned(),
        via: proved.get("provider").and_then(Value::as_str).unwrap_or("outside sign-in").to_owned(),
    })
}

async fn email_in_use(ctx: &Ctx, email: &str) -> Result<bool, Error> {
    let Some(platform) = platform(ctx) else { return Ok(false) };
    let email = email.to_owned();
    let found = platform
        .database
        .system(|db| async move {
            Ok(db
                .query_opt("SELECT public.account_email_in_use($1) AS used", &[Param::from(email.as_str())])
                .await?)
        })
        .await?;
    Ok(found.and_then(|r| r.bool("used")) == Some(true))
}

fn step_mark(ctx: &Ctx, email: &str) -> Result<String, Error> {
    Ok(hex(&hmac_sha256(&steps_key(ctx)?, format!("signup-step\n{email}").as_bytes())))
}

async fn reached(ctx: &Ctx, step: &'static str, email: &str, via: &str, confirmed: bool) {
    let (Some(platform), Some(method)) = (platform(ctx), signed_up_with(via)) else { return };
    let kept = async {
        let params = [
            Param::from(ctx.tenant.account_id.as_str()),
            Param::from(step_mark(ctx, email)?),
            Param::from(confirmed.then_some(email)),
            Param::from(method),
            Param::from(step),
        ];
        platform
            .database
            .system(|db| async move {
                db.execute(
                    "INSERT INTO account_signup_steps AS s (account_id, email_key, email, method, step) VALUES ($1, $2, $3, $4, $5)
                     ON CONFLICT (account_id, email_key) DO UPDATE SET last_at = now(), method = excluded.method, email = coalesce(excluded.email, s.email),
                       step = (ARRAY['code', 'plan', 'card', 'name'])[greatest(array_position(ARRAY['code', 'plan', 'card', 'name'], s.step),
                                                                              array_position(ARRAY['code', 'plan', 'card', 'name'], excluded.step))]",
                    &params,
                )
                .await?;
                Ok(())
            })
            .await
    };
    if let Err(error) = kept.await {
        madops_base::front::log::report_error("accounts.signup", &format!("A sign-up step was not kept: {error}"));
    }
}

pub async fn forget_old_steps(platform: &Platform) -> Result<(), Error> {
    platform
        .database
        .system(|db| async move {
            db.execute(
                "DELETE FROM account_signup_steps s WHERE s.last_at < now() - interval '30 days'
                    OR EXISTS (SELECT 1 FROM users u WHERE lower(u.email) = s.email)",
                &[],
            )
            .await?;
            Ok(())
        })
        .await
}

fn handover_of(ctx: &Ctx, operation_id: Option<&str>, account_id: &str) -> Option<String> {
    let operation_id = operation_id?;
    let key = platform(ctx)?.key("signup-handover").ok()?;
    Some(format!("pho_{}", b64url(&hmac_sha256(&key, format!("accounts.signup.create:{operation_id}:{account_id}").as_bytes()))))
}

async fn signup_host(ctx: &Ctx, db: &Db) -> Result<String, Error> {
    let host = request_host(db).await?;
    let hosts = signup_hosts(ctx);
    match host {
        Some(host) if hosts.contains(&host.to_lowercase()) => Ok(host),
        _ => Err(ToolError::new(ErrorCode::Unauthenticated, "Sign-up isn't open here.").into()),
    }
}

fn unavailable() -> Error {
    invalid("workspaceAddress", "That sign-in address is unavailable. Choose another.").into()
}

async fn chosen_host(ctx: &Ctx, label: Option<&str>) -> Result<Option<String>, Error> {
    let Some(label) = label else { return Ok(None) };
    let Some(addresses) = platform(ctx).as_ref().and_then(workspace_addresses) else { return Err(unavailable()) };
    let address = addresses.check(label).await?;
    if !address.available {
        return Err(unavailable());
    }
    Ok(Some(address.host))
}

async fn claim(ctx: &Ctx, brand_id: &str, host: Option<&str>) -> Result<(), Error> {
    let Some(host) = host else { return Ok(()) };
    let added = db_of(ctx)?
        .execute(
            "INSERT INTO brand_settings (account_id, brand_id, neutral_host) VALUES (tenancy.account_id(), $1, $2) ON CONFLICT (neutral_host) DO NOTHING",
            &[Param::from(brand_id), Param::from(host)],
        )
        .await?;
    if added != 1 {
        return Err(unavailable());
    }
    Ok(())
}

#[derive(Default)]
struct Owner {
    email: String,
    answer_link: bool,
    password: Option<String>,
    name: Option<String>,
    language: Option<&'static str>,
    unconfirmed: bool,
    handover: Option<String>,
    password_unchosen: bool,
}

struct SetUp {
    answer: Value,
    host: String,
    link: Option<String>,
    handover: Option<String>,
}

async fn enter(ctx: &mut Ctx, account_id: &str) -> Result<String, Error> {
    let install = ctx.tenant.account_id.clone();
    ctx.enter_created_account(account_id).await?;
    Ok(install)
}

async fn set_up(ctx: &Ctx, install_account_id: &str, account_id: &str, brand_id: &str, owner: &Owner, made_by: &str, trial_days: Option<i64>, chosen: Option<Map<String, Value>>) -> Result<SetUp, Error> {
    let mut look = json!({ "id": brand_id });
    if let Some(language) = owner.language {
        look["defaultLocale"] = json!(language);
    }
    let brand = nested(ctx, "brands.update", look).await?;
    let brand_name = brand.get("name").cloned().unwrap_or(Value::Null);
    let brand_id_out = brand.get("id").cloned().unwrap_or(Value::Null);
    let app_host = brand.get("appHost").and_then(Value::as_str).unwrap_or_default().to_owned();
    let mut invite = Map::new();
    invite.insert("email".into(), json!(owner.email));
    invite.insert("brandId".into(), brand_id_out.clone());
    invite.insert("host".into(), json!(app_host));
    if owner.answer_link {
        invite.insert("answerLink".into(), json!(true));
    }
    if let Some(password) = &owner.password {
        invite.insert("password".into(), json!(password));
    }
    if let Some(name) = &owner.name {
        invite.insert("name".into(), json!(name));
    }
    if owner.unconfirmed {
        invite.insert("emailUnconfirmed".into(), json!(true));
    }
    if let Some(handover) = &owner.handover {
        invite.insert("handover".into(), json!(handover));
    }
    if owner.password_unchosen {
        invite.insert("passwordUnchosen".into(), json!(true));
    }
    let invited = nested(ctx, "users.owner.invite", Value::Object(invite)).await?;
    let mut data = Map::new();
    data.insert("accountId".into(), json!(account_id));
    data.insert("name".into(), brand_name.clone());
    data.insert("madeBy".into(), json!(made_by));
    if made_by == "operator" {
        data.insert("trialDays".into(), json!(trial_days));
    }
    if made_by == "signup" {
        data.insert("signupHost".into(), json!(app_host));
        data.insert("brandId".into(), brand_id_out.clone());
        if let Some(user) = invited.get("userId") {
            data.insert("ownerUserId".into(), user.clone());
        }
        data.insert("installAccountId".into(), json!(install_account_id));
        for (k, v) in chosen.unwrap_or_default() {
            data.insert(k, v);
        }
    }
    let mut event = BusinessEventInput::new("accounts.created", data);
    event.sub_account = LinePlace::Account;
    ctx.activity.event(event);
    let answer = json!({
        "id": account_id,
        "name": brand_name,
        "brand": { "id": brand_id_out, "name": brand_name, "host": app_host },
        "owner": { "email": owner.email, "invitationExpiresAt": invited.get("expiresAt").cloned().unwrap_or(Value::Null) },
    });
    db_of(ctx)?.query("SELECT accounts_creation_answer($1::jsonb)", &[Param::from(stringify(&answer))]).await?;
    Ok(SetUp {
        answer,
        host: app_host,
        link: invited.get("link").and_then(Value::as_str).map(str::to_owned),
        handover: invited.get("handover").and_then(Value::as_str).map(str::to_owned),
    })
}

async fn settle(ctx: &Ctx, currency: Option<&str>, country: Option<&str>, zone: Option<&str>, language: Option<&str>) -> Result<Option<String>, Error> {
    let db = db_of(ctx)?;
    let agency = one(db, "SELECT operating_business_id FROM accounts WHERE id = tenancy.account_id()", &[]).await?;
    let own = agency.and_then(|a| a.str("operating_business_id")).filter(|o| !o.is_empty());
    if let Some(currency) = currency {
        let account = db.execute("UPDATE accounts SET currency = $1 WHERE id = tenancy.account_id()", &[Param::from(currency)]).await?;
        if account != 1 {
            return Err(Error::other("the new Account was not there to take the sign-up's currency"));
        }
        if let Some(own) = &own {
            let set = db.execute("UPDATE client_settings SET currency = $1 WHERE account_id = tenancy.account_id() AND sub_account_id = $2", &[Param::from(currency), Param::from(own.as_str())]).await?;
            if set != 1 {
                return Err(Error::other("the agency's own business was not there to take the sign-up's currency"));
            }
        }
    }
    if let (Some(country), Some(own)) = (country, &own) {
        let set = db.execute("UPDATE client_settings SET country = $1 WHERE account_id = tenancy.account_id() AND sub_account_id = $2", &[Param::from(country), Param::from(own.as_str())]).await?;
        if set != 1 {
            return Err(Error::other("the agency's own business was not there to take its country"));
        }
    }
    if let Some(language) = language {
        nested(ctx, GENERAL_SET, json!({ "key": "general.language", "value": language })).await?;
    }
    if let Some(zone) = zone {
        nested(ctx, GENERAL_SET, json!({ "key": "general.time-zone", "value": zone })).await?;
        if let Some(own) = &own {
            let set = db.execute("UPDATE client_settings SET time_zone = $1 WHERE account_id = tenancy.account_id() AND sub_account_id = $2", &[Param::from(zone), Param::from(own.as_str())]).await?;
            if set != 1 {
                return Err(Error::other("the agency's own business was not there to take its time zone"));
            }
        }
    }
    if let Some(own) = &own {
        raise_client_created(ctx, own);
    }
    Ok(own)
}

fn visitor_host(ctx: &Ctx) -> Option<String> {
    VISITOR_HOST.captures(&ctx.tenant.principal.id).and_then(|c| c.get(1)).map(|m| m.as_str().to_owned())
}

fn sign_in_link(host: &str, destination: &str, handover: Option<&str>) -> String {
    let next = |sep: &str| if destination == "/" { String::new() } else { format!("{sep}next={}", encode_uri_component(destination)) };
    match handover {
        None => format!("https://{host}/sign-in{}", next("?")),
        Some(handover) => format!("https://{host}/sign-in?handover={}{}", encode_uri_component(handover), next("&")),
    }
}

async fn signup_owner_host(ctx: &Ctx, install_account_id: &str, email: &str) -> Result<Option<String>, Error> {
    let Some(platform) = platform(ctx) else { return Ok(None) };
    let (install, email) = (install_account_id.to_owned(), email.to_owned());
    let found = platform
        .database
        .system(|db| async move { Ok(db.query_opt("SELECT id FROM account_creations WHERE account_id = $1 AND owner_email = $2", &[Param::from(install.as_str()), Param::from(email.as_str())]).await?) })
        .await?;
    let Some(account) = found.and_then(|r| r.str("id")) else { return Ok(None) };
    let Some(brands) = brands(&platform.seams) else { return Ok(None) };
    brands.app_host(&account, None, true).await
}

struct Made {
    id: String,
    host: String,
    kind: String,
    fresh: bool,
}

async fn signup_made(ctx: &Ctx, install_account_id: &str, email: &str) -> Result<Option<Made>, Error> {
    let Some(platform) = platform(ctx) else { return Ok(None) };
    let (install, email) = (install_account_id.to_owned(), email.to_owned());
    let found: Option<Row> = platform
        .database
        .system(|db| async move {
            Ok(db
                .query_opt(
                    "SELECT c.id, a.kind, c.created_at > now() - interval '10 minutes' AS fresh
         FROM account_creations c JOIN accounts a ON a.id = c.id
        WHERE c.account_id = $1 AND c.owner_email = $2 AND c.made_by = 'signup'",
                    &[Param::from(install.as_str()), Param::from(email.as_str())],
                )
                .await?)
        })
        .await?;
    let Some(made) = found else { return Ok(None) };
    let id = made.string("id");
    let Some(brands) = brands(&platform.seams) else { return Ok(None) };
    let Some(host) = brands.app_host(&id, None, false).await? else { return Ok(None) };
    Ok(Some(Made { id, host, kind: made.string("kind"), fresh: made.bool("fresh") == Some(true) }))
}

fn no_token() -> Arc<dyn Fn(&Value) -> Option<PublicToken> + Send + Sync> {
    Arc::new(|_| None)
}

pub(super) fn visitor(may_call: Vec<&'static str>) -> VisitorEntry {
    VisitorEntry { turnstile: false, token: no_token(), host: true, portal_host: false, form_on: None, may_call, own_object: false, proves: None, allowed_hosts: None }
}

async fn check_address(input: Value, ctx: Ctx) -> Result<Value, Error> {
    if ctx.tenant.principal.kind == PrincipalKind::Visitor {
        signup_host(&ctx, db_of(&ctx)?).await?;
    }
    let addresses = platform(&ctx).as_ref().and_then(workspace_addresses);
    let checked = match (&addresses, text(&input, "workspaceAddress")) {
        (Some(addresses), Some(label)) => Some(addresses.check(label).await?),
        _ => None,
    };
    Ok(json!({ "domain": addresses.as_ref().map(|a| a.domain.clone()), "available": checked.map(|c| c.available) }))
}

fn check_address_tool() -> Tool {
    account_tool(Tool {
        name: "accounts.workspace-address.check",
        title: "Check a workspace address",
        description: "The shared workspace domain and whether the requested name is available. Creating the Account claims the name.",
        input: z::object([("workspaceAddress", z::string().optional())]),
        output: z::object([("domain", z::string().nullable()), ("available", z::boolean().nullable())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "users", action: RoleAction::Create },
        principals: vec![PrincipalKind::Visitor, PrincipalKind::Operator],
        operator_own: true,
        visitor: Some(visitor(Vec::new())),
        examples: vec![json!({})],
        handler: handler(check_address),
        ..defaults()
    })
}

async fn list_for_operators(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let found = gate(async { Ok(db.query("SELECT id, name, kind, created_at, closed_at, host FROM accounts_for_operator()", &[]).await?) }, not_found).await?;
    let accounts: Vec<Value> = found
        .iter()
        .map(|r| {
            json!({
                "id": r.string("id"),
                "name": r.string("name"),
                "kind": r.string("kind"),
                "createdAt": r.ms("created_at").map(iso_ms),
                "closedAt": r.ms("closed_at").map(iso_ms),
                "host": r.str("host"),
            })
        })
        .collect();
    Ok(json!({ "accounts": accounts }))
}

fn list_tool() -> Tool {
    account_tool(Tool {
        name: "accounts.list",
        title: "List the Accounts",
        description: "Our Operators only, on our staff realm: every Account on this install (but those purged), oldest first, with its name, kind, when it was made, when it was closed, and the host its default Brand answers on, such as acme.example.com. The Operator page names the Account to give promotional credit to from it.",
        input: z::object([]),
        output: z::object([(
            "accounts",
            z::array(z::object([("id", id()), ("name", z::string()), ("kind", z::string()), ("createdAt", instant()), ("closedAt", instant().nullable()), ("host", z::string().nullable())])),
        )]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "operations", action: RoleAction::View },
        principals: vec![PrincipalKind::Operator],
        operator_own: true,
        examples: vec![json!({})],
        handler: handler(list_for_operators),
        ..defaults()
    })
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let mut ctx = ctx;
    let name = account_name(text(&input, "name").unwrap_or_default(), "name")?;
    let email = owner_email(text(&input, "ownerEmail").unwrap_or_default(), "ownerEmail")?;
    if let Some(app_host) = text(&input, "appHost") {
        return Err(invalid("appHost", format!("This install offers no app host to choose, so {app_host} is not one; the Account answers on a neutral host of its own.")).into());
    }
    let trial_days = input.get("trialDays").and_then(Value::as_i64);
    let made = {
        let db = db_of(&ctx)?;
        gate(
            async {
                Ok(one(
                    db,
                    "SELECT made_account, made_brand, first_answer FROM accounts_create_by_operator($1, $2, $3, $4::int)",
                    &[Param::from(name.as_str()), Param::from(text(&input, "kind").unwrap_or("agency")), Param::from(email.as_str()), Param::from(trial_days)],
                )
                .await?)
            },
            not_found,
        )
        .await?
    };
    let Some(made) = made else { return Err(Error::other("accounts_create_by_operator answered no row")) };
    let account_id = made.string("made_account");
    let Some(brand_id) = made.str("made_brand") else {
        let first = made.value("first_answer");
        if first.is_null() {
            return Err(invalid("ownerEmail", format!("An Account for {email} is still being set up; try again in a moment.")).into());
        }
        return Ok(kept(&ctx, first));
    };
    let host = chosen_host(&ctx, text(&input, "workspaceAddress")).await?;
    let install = enter(&mut ctx, &account_id).await?;
    claim(&ctx, &brand_id, host.as_deref()).await?;
    let done = set_up(&ctx, &install, &account_id, &brand_id, &Owner { email, answer_link: false, ..Owner::default() }, "operator", trial_days, None).await?;
    Ok(done.answer)
}

fn create_tool() -> Tool {
    account_tool(Tool {
        name: "accounts.create",
        title: "Create an Account",
        description: "Our Operators only: creates an Account for a new customer from its name and its Owner's email: the Account, its default Brand under its name on an app host of its own, and an email inviting the Owner, whose link works for 7 days. Without trialDays the Account is free: never billed, it needs no Plan. With trialDays it is paid: before anything else its Owner starts a Plan with a card, as a self-serve sign-up does (Plans that cost nothing are not offered to it), and the trial before the first charge lasts trialDays days instead of the Plan's own (0: charged at once; a month is 30 days). The same Owner email again answers the Account made first and changes nothing.",
        input: z::object([
            ("name", z::string()),
            ("ownerEmail", z::string()),
            ("kind", z::enumeration(&["agency", "single-business"]).optional()),
            ("appHost", z::string().optional()),
            ("workspaceAddress", z::string().optional()),
            ("trialDays", z::number().int().min(0).max(3650).optional()),
        ]),
        output: created(),
        tables: vec!["account_creations", "accounts", "brands", "brand_settings"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("An Account is not taken back once made; its Owner closes it."),
        permission: Permission { module: "operations", action: RoleAction::Create },
        principals: vec![PrincipalKind::Operator],
        copy: not_copied(),
        includes: SETS_UP.to_vec(),
        examples: vec![json!({ "name": "Dunmore Digital", "ownerEmail": "owner@dunmore.example" }), json!({ "name": "Northgate Media", "ownerEmail": "owner@northgate.example", "trialDays": 30 })],
        handler: handler(create),
        ..defaults()
    })
}

async fn first_run(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let mut ctx = ctx;
    let Some(expected) = platform(&ctx).and_then(|p| p.setup_token_sha256()) else { return Err(no_such_tool().into()) };
    let made = {
        let db = db_of(&ctx)?;
        if one(db, "SELECT accounts_first_run_open() AS open", &[]).await?.and_then(|r| r.bool("open")) != Some(true) {
            return Err(no_such_tool().into());
        }
        check_setup_token(text(&input, "setupToken"), &expected)?;
        let name = account_name(text(&input, "name").unwrap_or_default(), "name")?;
        let email = owner_email(text(&input, "ownerEmail").unwrap_or_default(), "ownerEmail")?;
        let password = match text(&input, "password") {
            None => None,
            Some(p) => Some(new_password(p, "password")?),
        };
        let made = gate(async { Ok(one(db, "SELECT made_account, made_brand FROM accounts_first_run($1, $2)", &[Param::from(name.as_str()), Param::from(email.as_str())]).await?) }, no_such_tool).await?;
        let Some(made) = made else { return Err(Error::other("accounts_first_run answered no row")) };
        (made, email, password)
    };
    let (made, email, password) = made;
    let account_id = made.string("made_account");
    let brand_id = made.string("made_brand");
    let host = visitor_host(&ctx);
    let take_host = host.is_some_and(|h| !signup_hosts(&ctx).contains(&h));
    let owner = match &password {
        None => Owner { email, answer_link: true, ..Owner::default() },
        Some(password) => Owner { email, password: Some(password.clone()), ..Owner::default() },
    };
    let install = enter(&mut ctx, &account_id).await?;
    if take_host {
        db_of(&ctx)?.query("SELECT accounts_first_run_take_host()", &[]).await?;
    }
    let done = set_up(&ctx, &install, &account_id, &brand_id, &owner, "first-run", None, None).await?;
    let mut out = done.answer.as_object().cloned().unwrap_or_default();
    out.insert("next".into(), json!(format!("https://{}/", done.host)));
    if password.is_some() {
        return Ok(Value::Object(out));
    }
    let Some(link) = done.link else { return Err(ToolError::new(ErrorCode::Internal, "Invitation links are not set up on this server.").into()) };
    out.insert("invitationLink".into(), json!(link));
    Ok(Value::Object(out))
}

fn first_run_tool() -> Tool {
    account_tool(Tool {
        name: "accounts.first-run",
        title: "Create a self-hosted install's first Account",
        description: "The first-run page of a self-hosted install that holds no Account yet, on the install's own host: makes its first Agency Account from its name and the installer's email, its default Brand answering on the host this page is on, and the installer its Owner, signing in there with the password they choose here. It needs the install's setup token (setupToken: a long random value made with the install, never one a person chooses, so it is not guessed by trying; MADOS_SETUP_TOKEN in the install's settings, in selfhost/.env on a self-hosted install), so only whoever installed it can make the first Agency; without it, or with another, it is refused and nothing is made. Without a password it answers the Owner's invitation link once (never emailed or kept): open it to choose one. Once any Account exists, or where the install has no setup token, it answers as a page that does not exist.",
        input: z::object([
            ("name", z::string()),
            ("ownerEmail", z::string()),
            ("password", not_a_guess(z::string()).optional()),
            ("setupToken", not_a_guess(z::string()).optional()),
        ]),
        output: created().extend([("next", z::string()), ("invitationLink", z::string().optional())]),
        shown_once: vec!["invitationLink"],
        tables: vec!["account_creations", "accounts", "brands"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("An Account is not taken back once made; its Owner closes it."),
        permission: Permission { module: "users", action: RoleAction::Create },
        principals: vec![PrincipalKind::Visitor],
        visitor: Some(visitor(Vec::new())),
        copy: not_copied(),
        includes: SETS_UP.to_vec(),
        examples: vec![json!({ "name": "Northwind Digital", "ownerEmail": "pat@northwind.example", "setupToken": "setup-token-from-the-install-settings" })],
        handler: handler(first_run),
        ..defaults()
    })
}

fn came_from(input: &Value) -> [(&'static str, Option<String>); 3] {
    let kept = |value: &str, most: usize, allowed: fn(char) -> bool| {
        let value: String = value.chars().filter(|c| allowed(*c)).take(most).collect();
        Some(trim(&value).to_owned()).filter(|v| !v.is_empty())
    };
    let source = text(input, "source").and_then(|v| {
        let v = trim(v).to_lowercase();
        let host = v.split_once("://").map_or(v.as_str(), |(_, rest)| rest);
        let host = host.split(['/', '?', '#']).next().unwrap_or_default();
        kept(host.strip_prefix("www.").unwrap_or(host), 100, |c| c.is_alphanumeric() || " ._-".contains(c))
    });
    let campaign = text(input, "campaign").and_then(|v| kept(v, 100, |c| c.is_alphanumeric() || " ._-+:|".contains(c)));
    let landing = text(input, "landing").map(trim).filter(|v| v.starts_with('/') && !v.starts_with("//")).and_then(|v| {
        kept(v.split(['?', '#']).next().unwrap_or_default(), 200, |c| c.is_ascii_alphanumeric() || "/._-%~".contains(c))
    });
    [("source", source), ("campaign", campaign), ("landing", landing)]
}

fn signed_up_with(via: &str) -> Option<&str> {
    match via {
        "typed" | "email-code" => Some("email"),
        "google" | "microsoft" | "apple" => Some(via),
        _ => None,
    }
}

async fn signup_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let mut ctx = ctx;
    let name = trim(text(&input, "name").unwrap_or_default()).to_owned();
    if name.is_empty() {
        return Err(invalid("name", "Give your name.").into());
    }
    let business = account_name(text(&input, "accountName").unwrap_or_default(), "accountName")?;
    let mut email = owner_email(text(&input, "email").unwrap_or_default(), "email")?;
    let kind = text(&input, "kind").unwrap_or("agency").to_owned();
    let workspace_address = text(&input, "workspaceAddress");
    let card_ticket = text(&input, "cardTicket");
    if card_ticket.is_some() && text(&input, "paymentMethodToken").is_some() {
        return Err(invalid("cardTicket", "Give the card once: the cardTicket accounts.signup.card answered, or a paymentMethodToken.").into());
    }
    if turnstile(&ctx).is_some() {
        signup_host(&ctx, db_of(&ctx)?).await?;
        visitor_checked(&ctx).await?;
    }
    let host = signup_host(&ctx, db_of(&ctx)?).await?;
    chosen_host(&ctx, workspace_address).await?;
    let mut confirmed = false;
    let mut email_from = "typed".to_owned();
    if let Some(identity) = text(&input, "identity") {
        let proved = proven(&ctx, identity, &host).await?;
        email = proved.email;
        confirmed = true;
        email_from = proved.via;
    }
    let mut card: Option<Value> = None;
    if let Some(ticket) = card_ticket {
        let claims = signed(&ctx, ticket, CARD_TICKET)?.filter(|c| said(c, "h") == host);
        let Some(claims) = claims.filter(|c| confirmed && said(c, "e") == email) else {
            return Err(invalid("cardTicket", "That card was added for another email. Add your card again.").into());
        };
        if !live(&ctx, &claims) {
            return Err(invalid("cardTicket", "The card you added was more than 7 days ago. Add it again.").into());
        }
        card = claims.get("c").filter(|c| c.is_object()).cloned();
    }
    if let Some(token) = text(&input, "paymentMethodToken") {
        if let Some(address) = &ctx.client_address {
            ctx.services.count_attempt(CARD_ADDRESS.name, address).await?;
        }
        ctx.services.count_attempt(CARD_EMAIL.name, &email).await?;
        let saved = nested(&ctx, SIGNUP_CARD, json!({ "paymentMethodToken": token })).await?;
        if let Some(check) = saved.get("check").filter(|c| !c.is_null()) {
            return Ok(json!({ "status": "check", "email": email, "check": check }));
        }
        card = saved.get("card").filter(|c| !c.is_null()).cloned();
    }
    let address = ctx.client_address.clone();
    let secret = b64url(&random_bytes(32));
    let started = {
        let db = db_of(&ctx)?;
        gate(
            async {
                Ok(one(
                    db,
                    "SELECT signup_id, in_use, retry_after FROM accounts_signup_start($1, $2, $3, $4, $5, $6)",
                    &[
                        Param::from(email.as_str()),
                        Param::from(name.as_str()),
                        Param::from(business.as_str()),
                        Param::from(address.as_ref().map(|a| sha256_hex(&format!("account-signup\n{a}")))),
                        Param::from(sha256_hex(&secret)),
                        Param::from(kind.as_str()),
                    ],
                )
                .await?)
            },
            not_found,
        )
        .await?
    };
    if let Some(retry) = started.as_ref().and_then(|s| s.i64("retry_after")) {
        let mut error = ToolError::new(ErrorCode::QuotaExceeded, format!("Too many sign-ups at once; try again in {retry} seconds."));
        error.retry_after_seconds = Some(retry.max(0) as u64);
        return Err(error.into());
    }
    let Some(signup_id) = started.as_ref().and_then(|s| s.str("signup_id")).filter(|s| !s.is_empty()) else {
        return Err(Error::other("accounts_signup_start answered no sign-up"));
    };
    let mut event = BusinessEventInput::new("accounts.signup.started", json_object(&json!({ "signupId": signup_id })));
    event.sub_account = LinePlace::Account;
    ctx.activity.event(event);
    if started.as_ref().and_then(|s| s.bool("in_use")) == Some(true) {
        let return_host = signup_owner_host(&ctx, &ctx.tenant.account_id, &email).await?;
        nested(&ctx, SIGNUP_EMAIL, json!({ "to": email, "accountName": business, "host": return_host.unwrap_or_else(|| host.clone()) })).await?;
        return Ok(json!({ "status": "check-email", "email": email }));
    }
    let made = {
        let db = db_of(&ctx)?;
        gate(async { Ok(one(db, "SELECT made_account, made_brand, owner_email, owner_name FROM accounts_signup_verify($1)", &[Param::from(sha256_hex(&secret))]).await?) }, not_found).await?
    };
    let Some(made) = made else { return Err(Error::other("accounts_signup_verify answered no row")) };
    let account_id = made.string("made_account");
    let brand_id = made.string("made_brand");
    let made_email = made.string("owner_email");
    let label = chosen_host(&ctx, workspace_address).await?;
    let owner = Owner {
        email: made_email.clone(),
        password: Some(b64url(&random_bytes(32))),
        password_unchosen: true,
        name: Some(made.string("owner_name")),
        language: text(&input, "language").map(|asked| language_of(Some(asked))),
        unconfirmed: !confirmed,
        handover: handover_of(&ctx, ctx.operation_id.as_deref(), &account_id),
        ..Owner::default()
    };
    let install = enter(&mut ctx, &account_id).await?;
    claim(&ctx, &brand_id, label.as_deref()).await?;
    crate::partner_tracking::attribute(&input, &ctx).await?;
    let from = came_from(&input);
    if from.iter().any(|(_, value)| value.is_some()) {
        let params = from.each_ref().map(|(_, value)| Param::from(value.as_deref()));
        db_of(&ctx)?.query("SELECT accounts_creation_source($1, $2, $3)", &params).await?;
    }
    db_of(&ctx)?
        .query("SELECT accounts_creation_origin($1, $2)", &[Param::from(text(&input, "country")), Param::from(signed_up_with(&email_from))])
        .await?;
    db_of(&ctx)?.query("SELECT accounts_signup_finished($1)", &[Param::from(step_mark(&ctx, &made_email)?)]).await?;
    let mut trial = Map::new();
    for key in ["planId", "interval"] {
        if let Some(v) = input.get(key) {
            trial.insert(key.into(), v.clone());
        }
    }
    if let Some(card) = &card {
        trial.insert("card".into(), card.clone());
    }
    if let Some(v) = input.get("acceptedPriceMicros") {
        trial.insert("acceptedPriceMicros".into(), v.clone());
    }
    let plan_id = nested(&ctx, TRIAL, Value::Object(trial)).await?.get("planId").cloned().unwrap_or(Value::Null);
    let interval = if plan_id.is_null() { Value::Null } else { json!(text(&input, "interval").unwrap_or("month")) };
    let opt = |k: &str| input.get(k).cloned().unwrap_or(Value::Null);
    let mut chosen = Map::new();
    chosen.insert("kind".into(), json!(kind));
    chosen.insert("planId".into(), plan_id);
    chosen.insert("interval".into(), interval);
    chosen.insert("emailFrom".into(), json!(email_from));
    chosen.insert("country".into(), opt("country"));
    chosen.insert("currency".into(), opt("currency"));
    chosen.insert("timeZone".into(), opt("timeZone"));
    for (key, value) in from {
        chosen.insert(key.into(), json!(value));
    }
    let done = set_up(&ctx, &install, &account_id, &brand_id, &owner, "signup", None, Some(chosen)).await?;
    let own = settle(&ctx, text(&input, "currency"), text(&input, "country"), text(&input, "timeZone"), text(&input, "language").map(|asked| language_of(Some(asked))).filter(|language| *language != "en")).await?;
    if !confirmed {
        return Ok(json!({ "status": "confirm-email", "email": made_email, "workspaceAddress": done.host }));
    }
    let destination = if kind == "agency" {
        WELCOME_LANDING.to_owned()
    } else {
        match &own {
            Some(own) => format!("/s/{own}/home"),
            None => "/".to_owned(),
        }
    };
    let next = match &done.handover {
        None => format!("https://{}{destination}", done.host),
        Some(handover) => sign_in_link(&done.host, &destination, Some(handover)),
    };
    Ok(json!({ "status": "created", "email": made_email, "next": next }))
}

async fn signup_replay(saved: Value, ctx: Ctx, _input: Value) -> Result<Value, Error> {
    if saved.get("status").and_then(Value::as_str) != Some("created") {
        return Ok(saved);
    }
    let email = saved.get("email").and_then(Value::as_str).unwrap_or_default().to_owned();
    let Some(made) = signup_made(&ctx, &ctx.tenant.account_id, &email).await? else { return Ok(saved) };
    let destination = if made.kind == "agency" { WELCOME_LANDING } else { "/" };
    let handover = if made.fresh { handover_of(&ctx, ctx.operation_id.as_deref(), &made.id) } else { None };
    let mut out = saved.as_object().cloned().unwrap_or_default();
    out.insert("next".into(), json!(sign_in_link(&made.host, destination, handover.as_deref())));
    Ok(Value::Object(out))
}

fn signup_create_tool() -> Tool {
    account_tool(Tool {
        name: "accounts.signup.create",
        title: "Sign up with a card",
        description: "A discountCode applies the promotion and credits its assigned partner. A typed referralCode or discountCode takes priority over a referralClick. If both codes are entered, they must belong to the same partner. An optional recruitClick records the introducing partner for later review. Optional source (the site or utm_source that brought them), campaign and landing (the first page's path) are kept on the Account for the install's own staff; anything unexpected in them is dropped and never refuses the sign-up. The last step of signing up on our neutral host: makes the Account and starts its Plan in one call, with no password. Step by step, as the sign-up page does it: prove the email first (identity: the proof auth.signup-identity.read gives of a Google, Microsoft or Apple sign-in, or accounts.signup.email-code.verify of a code we emailed), check it has no Account yet (accounts.signup.identity.check), choose a Plan from accounts.signup.check, add a card for a paid Plan's trial (accounts.signup.card answers cardTicket, which only that proven email can use, for 7 days), then call this with the business name. In one call it also takes the name and email of whoever signs up and paymentMethodToken instead of identity and cardTicket. It takes the business name, the name and email of whoever signs up (identity replaces the email), who the Account is for (kind, default agency), its currency (absent: US dollars; once the business has invoices, prices or payments it is never changed), time zone (a named one such as Europe/London; the Account's default and its own business's) and country (the one the browser names, such as GB), acceptTerms: true (the terms of service and privacy policy the host's Brand links to, and, when a card is given, saving it for the Plan's charges once its trial ends and for Wallet top-ups), the Plan (planId, one on offer; Free too), interval (month or year), acceptedPriceMicros (the price per period the page showed) and paymentMethodToken (from our payment provider's card fields; a paid Plan's trial takes a card, Free needs none). A card given is set up first, before anything is made: declined, it is refused at paymentMethodToken and nothing is made; when the bank asks for its own check, status check answers its page, nothing is made, and the same call again (a new Operation id, the same token) once it passed goes on. At most 10 cards an hour from one address and 5 for one email. Then the Account, its default Brand and its Owner are made, the Plan starts with the card on file (a paid Plan's free trial, taking its founding place; Free at once, with or without a card), and status created answers next: where the Owner lands signed in, once, within ten minutes. A price above acceptedPriceMicros (the founding places at the price shown went meanwhile) is refused at acceptedPriceMicros with the new price, and nothing is made. An email already in use makes nothing: status check-email, and that address is emailed an offer to sign in. A typed email answers status confirm-email with workspaceAddress, the assigned host. Nobody is signed in until the link we email it is opened; an outside sign-in's is confirmed already. At most 5 sign-ups an hour from one address and 5 a day with one email. When accounts.signup.check gives a Turnstile prompt, supply a fresh proof in the Turnstile-Response header.",
        input: z::object([
            ("name", z::string()),
            ("accountName", z::string()),
            ("workspaceAddress", z::string().optional()),
            ("email", z::string()),
            ("kind", z::enumeration(&["agency", "single-business"]).optional()),
            ("currency", currency().optional()),
            ("timeZone", known_time_zone().optional()),
            ("country", country_code().optional()),
            ("language", z::string().max(35).optional()),
            ("acceptTerms", z::boolean().message(AGREE_TO_TERMS).refine(|agreed| agreed == &Value::Bool(true), AGREE_TO_TERMS)),
            ("planId", z::string().min(1).max(100).optional()),
            ("interval", z::enumeration(&["month", "year"]).optional()),
            ("acceptedPriceMicros", z::number().int().nonnegative().optional()),
            ("referralCode", z::string().trim().min(2).max(63).optional()),
            ("referralClick", id().optional()),
            ("recruitClick", id().optional()),
            ("source", z::string().optional()),
            ("campaign", z::string().optional()),
            ("landing", z::string().optional()),
            ("discountCode", z::string().trim().min(2).max(64).optional()),
            ("paymentMethodToken", not_a_guess(z::string().min(1).max(200)).optional()),
            ("cardTicket", not_a_guess(z::string().min(1).max(4000)).optional()),
            ("identity", not_a_guess(z::string().min(1).max(4000)).optional()),
        ]),
        output: z::object([
            ("status", z::enumeration(&["created", "confirm-email", "check", "check-email"])),
            ("email", z::string()),
            ("workspaceAddress", z::string().optional()),
            ("next", z::string().optional()),
            ("check", z::object([("url", z::string())]).optional()),
        ]),
        shown_once: vec!["next"],
        tables: vec!["partners.referrals", "account_signups", "account_creations", "accounts", "brands", "brand_settings", "sub_accounts", "client_settings"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("An Account is not taken back once made; its Owner closes it."),
        permission: Permission { module: "users", action: RoleAction::Create },
        principals: vec![PrincipalKind::Visitor],
        visitor: Some(VisitorEntry { turnstile: true, ..visitor(vec![SIGNUP_CARD, SIGNUP_EMAIL, SIGNUP_IDENTITY]) }),
        attempt_limits: vec![CARD_ADDRESS.clone(), CARD_EMAIL.clone()],
        copy: not_copied(),
        includes: vec![SIGNUP_CARD, SIGNUP_IDENTITY, SIGNUP_EMAIL, SETS_UP[0], SETS_UP[1], TRIAL, GENERAL_SET],
        examples: vec![json!({ "name": "Pat", "accountName": "Northwind Digital", "email": "pat@northwind.example", "acceptTerms": true, "planId": "agency", "interval": "month", "acceptedPriceMicros": 99000000, "paymentMethodToken": "fake_pm_visa_4242" })],
        answer_replay: Some(Arc::new(|saved, ctx, input| Box::pin(signup_replay(saved, ctx, input)))),
        handler: handler(signup_create),
        ..defaults()
    })
}

async fn email_code_send(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let host = signup_host(&ctx, db_of(&ctx)?).await?;
    visitor_checked(&ctx).await?;
    let email = owner_email(text(&input, "email").unwrap_or_default(), "email")?;
    if let Some(address) = &ctx.client_address {
        ctx.services.count_attempt(CODE_ADDRESS.name, address).await?;
    }
    ctx.services.count_attempt(CODE_EMAIL.name, &email).await?;
    let key = steps_key(&ctx)?;
    let nonce = b64url(&random_bytes(12));
    let expires = ctx.now() + CODE_MINUTES * 60_000;
    let challenge = sign_claims(&key, &json!({ "k": CODE_CHALLENGE, "e": email, "n": nonce, "h": host, "x": expires }));
    if email_in_use(&ctx, &email).await? {
        let return_host = signup_owner_host(&ctx, &ctx.tenant.account_id, &email).await?;
        nested(&ctx, SIGNUP_EMAIL, json!({ "to": email, "host": return_host.unwrap_or_else(|| host.clone()) })).await?;
    } else {
        let mut mail = json!({ "to": email, "code": code_of(&key, &email, &nonce) });
        if let Some(language) = input.get("language") {
            mail["language"] = language.clone();
        }
        nested(&ctx, SIGNUP_CODE_EMAIL, mail).await?;
        reached(&ctx, "code", &email, "email-code", false).await;
    }
    Ok(json!({ "email": email, "challenge": challenge, "expiresAt": iso_ms(expires) }))
}

fn email_code_send_tool() -> Tool {
    account_tool(Tool {
        name: "accounts.signup.email-code.send",
        title: "Email a sign-up code",
        description: "The first step of signing up with an email on our neutral host: emails a 6-digit code to that address, which works for 15 minutes, and answers challenge, to give back with the code to accounts.signup.email-code.verify. When the email has an Account already, it gets an offer to sign in instead of a code, and the answer is the same, so it never tells who has an Account. At most 10 codes an hour from one address and 5 a day to one email. When accounts.signup.check gives a Turnstile prompt, supply a fresh proof in the Turnstile-Response header.",
        input: z::object([("email", z::string().min(1).max(320)), ("language", z::string().max(35).optional())]),
        output: z::object([("email", z::string()), ("challenge", z::string()), ("expiresAt", instant())]),
        shown_once: vec!["challenge"],
        tables: vec!["activity_log"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("An email that went cannot be called back."),
        permission: Permission { module: "users", action: RoleAction::Create },
        principals: vec![PrincipalKind::Visitor],
        visitor: Some(VisitorEntry { turnstile: true, ..visitor(vec![SIGNUP_EMAIL, SIGNUP_CODE_EMAIL]) }),
        attempt_limits: vec![CODE_ADDRESS.clone(), CODE_EMAIL.clone()],
        copy: not_copied(),
        includes: vec![SIGNUP_EMAIL, SIGNUP_CODE_EMAIL],
        examples: vec![json!({ "email": "pat@northwind.example" })],
        handler: handler(email_code_send),
        ..defaults()
    })
}

async fn email_code_verify(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let host = signup_host(&ctx, db_of(&ctx)?).await?;
    ctx.activity.keep();
    let claims = signed(&ctx, text(&input, "challenge").unwrap_or_default(), CODE_CHALLENGE)?.filter(|c| said(c, "h") == host);
    let Some(claims) = claims else {
        return Err(invalid("challenge", "That code was asked for somewhere else. Send a new code from this page.").into());
    };
    let email = said(&claims, "e").to_owned();
    ctx.services.count_attempt(CODE_TRIES.name, &email).await?;
    if !live(&ctx, &claims) {
        return Err(invalid("code", format!("That code has expired: codes work for {CODE_MINUTES} minutes. Send a new one.")).into());
    }
    let typed: String = text(&input, "code").unwrap_or_default().chars().filter(char::is_ascii_digit).collect();
    let key = steps_key(&ctx)?;
    if !same_bytes(typed.as_bytes(), code_of(&key, &email, said(&claims, "n")).as_bytes()) {
        return Err(invalid("code", "That code doesn't match. Check the newest email from us, or send a new code.").into());
    }
    ctx.services.passed_attempt(CODE_TRIES.name, &email).await?;
    let proof = sign_claims(&key, &json!({ "k": EMAIL_PROOF, "e": email, "h": host, "s": visitor_session(&ctx), "x": ctx.now() + PROVEN_MS }));
    Ok(json!({ "email": email, "proof": proof }))
}

fn email_code_verify_tool() -> Tool {
    account_tool(Tool {
        name: "accounts.signup.email-code.verify",
        title: "Check a sign-up code",
        description: "Checks the 6-digit code accounts.signup.email-code.send emailed (code, with the challenge it answered) and answers proof: that this visitor holds the email, for 2 hours, to give as identity to accounts.signup.identity.check, accounts.signup.card and accounts.signup.create. A wrong or expired code is refused at code; after 8 wrong codes for one email it waits 15 minutes.",
        input: z::object([("challenge", not_a_guess(z::string().min(1).max(4000))), ("code", proof_secret(z::string().min(1).max(20), None))]),
        output: z::object([("email", z::string()), ("proof", z::string())]),
        shown_once: vec!["proof"],
        tables: vec!["activity_log"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Checking a code changes nothing."),
        permission: Permission { module: "users", action: RoleAction::Create },
        principals: vec![PrincipalKind::Visitor],
        visitor: Some(visitor(Vec::new())),
        attempt_limits: vec![CODE_TRIES.clone()],
        copy: not_copied(),
        examples: vec![json!({ "challenge": "challenge-from-accounts.signup.email-code.send", "code": "123456" })],
        handler: handler(email_code_verify),
        ..defaults()
    })
}

async fn identity_check(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let host = signup_host(&ctx, db_of(&ctx)?).await?;
    ctx.activity.keep();
    let proved = proven(&ctx, text(&input, "identity").unwrap_or_default(), &host).await?;
    let in_use = email_in_use(&ctx, &proved.email).await?;
    if !in_use {
        reached(&ctx, "plan", &proved.email, &proved.via, true).await;
    }
    let sign_in_at = if in_use { signup_owner_host(&ctx, &ctx.tenant.account_id, &proved.email).await? } else { None };
    let offer = if in_use { None } else { super::accounts::offered_to(&ctx, &proved.email).await? };
    Ok(json!({ "email": proved.email, "inUse": in_use, "signInAt": sign_in_at, "offer": offer }))
}

fn identity_check_tool() -> Tool {
    account_tool(Tool {
        name: "accounts.signup.identity.check",
        title: "Check a sign-up's email",
        description: "From identity (the proof auth.signup-identity.read gives of a Google, Microsoft or Apple sign-in, or accounts.signup.email-code.verify of an emailed code): the email it proves and whether it has an Account already (inUse). signInAt is the address of the Account it owns, to sign in there instead of signing up again; null when it only belongs to someone else's Account. offer is the business a handover offers to that email, and the Account that offers it, or null: while one waits, the email makes an Account of its own even if it already works in someone else's.",
        input: z::object([("identity", not_a_guess(z::string().min(1).max(4000)))]),
        output: z::object([("email", z::string()), ("inUse", z::boolean()), ("signInAt", z::string().nullable()), ("offer", z::object([("subAccount", z::string()), ("fromAccount", z::string())]).nullable())]),
        tables: vec!["activity_log"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Checking an email changes nothing."),
        permission: Permission { module: "users", action: RoleAction::Create },
        principals: vec![PrincipalKind::Visitor],
        visitor: Some(visitor(vec![SIGNUP_IDENTITY])),
        copy: not_copied(),
        includes: vec![SIGNUP_IDENTITY],
        examples: vec![json!({ "identity": "proof-from-accounts.signup.email-code.verify" })],
        handler: handler(identity_check),
        ..defaults()
    })
}

async fn signup_card_step(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let host = signup_host(&ctx, db_of(&ctx)?).await?;
    visitor_checked(&ctx).await?;
    ctx.activity.keep();
    let proved = proven(&ctx, text(&input, "identity").unwrap_or_default(), &host).await?;
    if let Some(address) = &ctx.client_address {
        ctx.services.count_attempt(CARD_ADDRESS.name, address).await?;
    }
    ctx.services.count_attempt(CARD_EMAIL.name, &proved.email).await?;
    reached(&ctx, "card", &proved.email, &proved.via, true).await;
    let saved = nested(&ctx, SIGNUP_CARD, json!({ "paymentMethodToken": text(&input, "paymentMethodToken").unwrap_or_default() })).await?;
    if let Some(check) = saved.get("check").filter(|c| !c.is_null()) {
        return Ok(json!({ "status": "check", "check": check }));
    }
    let Some(card) = saved.get("card").filter(|c| c.is_object()) else {
        return Err(invalid("paymentMethodToken", "This install takes no cards. Choose a Plan that needs none.").into());
    };
    reached(&ctx, "name", &proved.email, &proved.via, true).await;
    let ticket = sign_claims(&steps_key(&ctx)?, &json!({ "k": CARD_TICKET, "e": proved.email, "h": host, "c": card, "x": ctx.now() + CARD_KEPT_MS }));
    let shown = json!({ "brand": card.get("brand"), "last4": card.get("last4"), "expMonth": card.get("expMonth"), "expYear": card.get("expYear") });
    Ok(json!({ "status": "saved", "card": shown, "cardTicket": ticket }))
}

fn signup_card_tool() -> Tool {
    account_tool(Tool {
        name: "accounts.signup.card",
        title: "Add a sign-up's card",
        description: "The card step of signing up on our neutral host, before the Account is made: saves the card our payment provider's fields gave (paymentMethodToken) for the email identity proves (the proof auth.signup-identity.read or accounts.signup.email-code.verify gave), and answers status saved with the card (brand, last four digits, expiry) and cardTicket, which accounts.signup.create takes with the same identity for 7 days: the paid Plan's trial starts with it, and it becomes the Account's card on file, which Wallet top-ups also use. Nothing is charged. A declined card is refused at paymentMethodToken; when the bank asks for its own check, status check answers its page, and the same call again (a new Operation id, the same token) once it passed saves it. At most 10 cards an hour from one address and 5 for one email. When accounts.signup.check gives a Turnstile prompt, supply a fresh proof in the Turnstile-Response header.",
        input: z::object([("identity", not_a_guess(z::string().min(1).max(4000))), ("paymentMethodToken", not_a_guess(z::string().min(1).max(200)))]),
        output: z::object([
            ("status", z::enumeration(&["saved", "check"])),
            ("card", z::object([("brand", z::string()), ("last4", z::string()), ("expMonth", z::number().int()), ("expYear", z::number().int())]).optional()),
            ("cardTicket", z::string().optional()),
            ("check", z::object([("url", z::string())]).optional()),
        ]),
        shown_once: vec!["cardTicket"],
        tables: vec!["activity_log"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A card set up at our payment provider stays there; no Account holds it until the sign-up makes one."),
        permission: Permission { module: "users", action: RoleAction::Create },
        principals: vec![PrincipalKind::Visitor],
        visitor: Some(VisitorEntry { turnstile: true, ..visitor(vec![SIGNUP_CARD, SIGNUP_IDENTITY]) }),
        attempt_limits: vec![CARD_ADDRESS.clone(), CARD_EMAIL.clone()],
        copy: not_copied(),
        includes: vec![SIGNUP_CARD, SIGNUP_IDENTITY],
        examples: vec![json!({ "identity": "proof-from-accounts.signup.email-code.verify", "paymentMethodToken": "fake_pm_visa_4242" })],
        handler: handler(signup_card_step),
        ..defaults()
    })
}

async fn signup_check(input: Value, ctx: Ctx) -> Result<Value, Error> {
    signup_host(&ctx, db_of(&ctx)?).await?;
    if text(&input, "token") != Some("host") {
        return Ok(json!({ "status": "gone" }));
    }
    let offered = nested(&ctx, SIGNUP_PLANS, json!({})).await?;
    let mut out = Map::new();
    out.insert("status".into(), json!("gone"));
    if one(db_of(&ctx)?, "SELECT available FROM partners.signup_enabled", &[]).await?.and_then(|row| row.bool("available")) == Some(true) {
        out.insert("partnerCodes".into(), json!(true));
    }
    for key in ["plans", "cardFields", "wallets", "cardProvider"] {
        if let Some(value) = offered.get(key) {
            out.insert(key.into(), value.clone());
        }
    }
    if let (Some(to), Some(Value::Array(plans))) = (text(&input, "currency"), out.get_mut("plans")) {
        with_local_prices(&ctx, plans, to).await;
    }
    if let Some(service) = turnstile(&ctx) {
        out.insert("turnstile".into(), visitor_prompt(&*service, &ctx, "signup").to_json());
    }
    Ok(Value::Object(out))
}

async fn with_local_prices(ctx: &Ctx, plans: &mut [Value], to: &str) {
    let Some(pricing) = ctx.services.seams().find::<dyn UsagePricing>() else { return };
    let mut asks = Vec::new();
    for (at, plan) in plans.iter().enumerate() {
        let shown = plan.get("launchPrice").filter(|p| !p.is_null()).or_else(|| plan.get("price"));
        let (Some(micros), Some(from)) = (shown.and_then(|p| p["amountMicros"].as_i64()), shown.and_then(|p| p["currency"].as_str())) else { continue };
        if micros != 0 && from != to {
            asks.push((at, micros, from.to_owned()));
        }
    }
    if asks.is_empty() {
        return;
    }
    let target = to.to_owned();
    let converting = tokio::spawn(async move {
        let mut got = Vec::new();
        for (at, micros, from) in asks {
            if let Ok(Some(local)) = pricing.convert_micros(micros, &from, &target).await {
                got.push((at, local));
            }
        }
        got
    });
    let Ok(Ok(got)) = tokio::time::timeout(LOCAL_PRICE_WAIT, converting).await else { return };
    for (at, local) in got {
        if let Some(plan) = plans.get_mut(at).and_then(Value::as_object_mut) {
            plan.insert("localPrice".into(), json!({ "amountMicros": local, "currency": to }));
        }
    }
}

fn signup_check_tool() -> Tool {
    account_tool(Tool {
        name: "accounts.signup.check",
        title: "Read the sign-up page",
        description: "What the sign-up page on a sign-up host shows first, with token 'host': the Plans on offer (billing.signup.plans: each one's price, the founding price its next place pays and how many founding places are left), where our payment provider's card fields are and which provider (cardProvider, such as stripe), the browser's wallets it offers on the page itself (wallets: Apple Pay, Google Pay; null for none), and the Turnstile widget settings if the install requires a visitor check. Given the visitor's currency, each paid Plan priced in another also has localPrice: its price per month (the founding price its next place pays, when it has one) in that currency at the latest exchange rate, an estimate only, since the Plan is charged in its own currency; absent when no rate could be read. Carry the returned Visitor-Session and a fresh Turnstile-Response header when calling accounts.signup.create. Any other token answers gone: sign-up has no emailed link.",
        input: z::object([("token", bearer_text(z::string().min(1).max(200))), ("currency", currency().optional())]),
        output: z::object([
            ("status", z::enumeration(&["valid", "gone"])),
            ("partnerCodes", z::boolean().optional()),
            ("turnstile", turnstile_prompt().optional()),
            ("plans", z::array(z::record(z::string(), z::unknown())).optional()),
            ("cardFields", z::string().nullable().optional()),
            ("wallets", z::object([("script", z::string()), ("key", z::string())]).nullable().optional()),
            ("cardProvider", z::string().nullable().optional()),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "users", action: RoleAction::Create },
        principals: vec![PrincipalKind::Visitor],
        visitor: Some(visitor(vec![SIGNUP_PLANS])),
        includes: vec![SIGNUP_PLANS],
        examples: vec![json!({ "token": "host" })],
        handler: handler(signup_check),
        ..defaults()
    })
}

async fn found_us(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let answer = text(&input, "foundUs");
    let detail: String = text(&input, "detail").unwrap_or_default().chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let detail = Some(trim(&detail)).filter(|d| !d.is_empty());
    if detail.is_some() && !matches!(answer, Some("other-ai" | "other")) {
        return Err(invalid("detail", "Only other-ai and other take a detail.").into());
    }
    let saved = one(db_of(&ctx)?, "SELECT account_found_us_set($1, $2) AS saved", &[Param::from(answer), Param::from(detail)]).await?;
    if saved.and_then(|r| r.bool("saved")) != Some(true) {
        return Err(invalid("foundUs", "This Account has no open question about where you found madOps.").into());
    }
    let out = json!({ "foundUs": answer });
    let mut line = ChangeLine::new("found-us", ctx.tenant.account_id.clone(), None, Some(json_object(&out)), None, 1);
    line.sub_account = LinePlace::Account;
    ctx.activity.change(line);
    Ok(out)
}

fn found_us_tool() -> Tool {
    account_tool(Tool {
        name: "accounts.found-us.set",
        title: "Say where you found madOps",
        description: "Use this to answer the one question a new Account is asked, where its Owner found madOps, or to skip it with foundUs null. Only the Owner who signed up, once, while account.home.get answers askFoundUs. detail, a few words, goes only with other-ai or other.",
        input: z::object([("foundUs", z::enumeration(&FOUND_US).nullable()), ("detail", z::string().max(200).optional())]),
        output: z::object([("foundUs", z::enumeration(&FOUND_US).nullable())]),
        tables: vec!["account_creations"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("The question is asked once."),
        permission: Permission { module: "account", action: RoleAction::ManageSettings },
        owner: true,
        copy: CopyRule::not_applicable("The answer belongs to the Account that signed up."),
        examples: vec![json!({ "foundUs": "chatgpt" }), json!({ "foundUs": "other", "detail": "A podcast" }), json!({ "foundUs": null })],
        handler: handler(found_us),
        ..defaults()
    })
}

pub fn tools() -> Vec<Tool> {
    vec![
        check_address_tool(),
        list_tool(),
        create_tool(),
        first_run_tool(),
        crate::partner_tracking::tool(),
        signup_create_tool(),
        signup_check_tool(),
        email_code_send_tool(),
        email_code_verify_tool(),
        identity_check_tool(),
        signup_card_tool(),
        found_us_tool(),
    ]
}

pub fn register(module: Module) -> Module {
    module
}

pub fn provide(_platform: &Platform) {}
