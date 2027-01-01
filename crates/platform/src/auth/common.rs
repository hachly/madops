// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use madops_base::Platform;
use madops_base::context::Ctx;
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::identity::{APP_HOST_ORDER, PasswordService};
use madops_base::identity::provider::SocialProvider;
use madops_base::json::iso_ms;
use madops_base::record::{db_of, one};
use madops_base::shared::js::to_lower;
use madops_base::tool::{AttemptLimit, VisitorEntry};
use madops_base::url::Url;
use regex::Regex;
use serde_json::{Map, Value};

use crate::util::{hash, js_trim, request_host, secret};
pub(crate) use crate::store::opt;
pub use madops_base::json::str_in as claim_text;
pub use madops_base::json::str_of as text_of;

pub const SIGN_IN: &str = "sign-in";

pub fn passwords(ctx: &Ctx) -> Option<Arc<dyn PasswordService>> {
    ctx.services.seams().find::<dyn PasswordService>()
}

pub fn host_visitor(portal_host: bool) -> VisitorEntry {
    VisitorEntry {
        turnstile: false,
        token: Arc::new(|_| None),
        host: true,
        portal_host,
        form_on: None,
        may_call: Vec::new(),
        own_object: false,
        proves: None,
        allowed_hosts: None,
    }
}

pub fn unauthenticated(message: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::Unauthenticated, message)
}

pub fn quota(message: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::QuotaExceeded, message)
}

pub fn trimmed_lower(text: &str) -> String {
    to_lower(js_trim(text))
}

pub struct Brand {
    pub id: String,
    pub name: String,
}

pub async fn brand_of(ctx: &Ctx) -> Result<Option<Brand>, Error> {
    let db = db_of(ctx)?;
    let found = match &ctx.tenant.sub_account_id {
        None => one(db, "SELECT id, name FROM brands WHERE account_id = tenancy.account_id() ORDER BY is_default DESC, created_at LIMIT 1", &[]).await?,
        Some(sub) => {
            one(db, "SELECT b.id, b.name FROM sub_accounts s JOIN brands b ON b.account_id = s.account_id AND b.id = s.brand_id WHERE s.id = $1", &[Param::from(sub.as_str())]).await?
        }
    };
    Ok(found.map(|row| Brand { id: row.string("id"), name: row.string("name") }))
}

pub struct At {
    pub host: String,
    pub email: String,
}

pub async fn sign_in_host_of(ctx: &Ctx, m: &Db, user_id: &str) -> Result<Option<At>, Error> {
    let brand = brand_of(ctx).await?;
    let host = request_host(ctx).await?;
    let found = m
        .query(
            &format!("SELECT u.email::text AS email,
              coalesce($3::text, (SELECT h.host FROM identity.hosts h WHERE h.account_id = u.account_id AND h.brand_id = $4::uuid AND h.kind = 'app' AND h.removed_at IS NULL ORDER BY {APP_HOST_ORDER} LIMIT 1)) AS host
         FROM users u WHERE u.account_id = $1 AND u.id = $2"),
            &[Param::from(ctx.tenant.account_id.as_str()), Param::from(user_id), opt(host.as_deref()), opt(brand.as_ref().map(|b| b.id.as_str()))],
        )
        .await?;
    Ok(found.first().and_then(|row| row.str("host").map(|host| At { host, email: row.string("email") })))
}

pub fn link_key(platform: &Platform) -> Option<[u8; 32]> {
    platform.key("tool-links").ok()
}

pub fn signup_hosts(platform: &Platform) -> Vec<String> {
    platform.settings().map(|s| s.signup_hosts.clone()).unwrap_or_default()
}

pub fn install_host(platform: &Platform) -> Option<String> {
    let settings = platform.settings().ok()?;
    let first = settings.app_hosts.first()?;
    Some(trimmed_lower(first)).filter(|h| !h.is_empty())
}

pub fn mcp_host(platform: &Platform) -> Option<String> {
    platform.settings().ok().and_then(|s| s.mcp_host.clone())
}

static VISITOR_SESSION: LazyLock<Regex> = LazyLock::new(|| Regex::new("^host:.+:([0-9a-f]{32})$").expect("visitor session pattern"));

pub fn visitor_session(ctx: &Ctx) -> String {
    VISITOR_SESSION.captures(&ctx.tenant.principal.id).and_then(|c| c.get(1)).map(|m| m.as_str().to_owned()).unwrap_or_default()
}

pub fn claims_of(key: Option<&[u8; 32]>, token: &str) -> Map<String, Value> {
    match key.and_then(|k| madops_base::kit::read_claims(k, token)) {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

pub fn claim_is(claims: &Map<String, Value>, key: &str, want: Option<&str>) -> bool {
    match (claims.get(key), want) {
        (Some(Value::String(have)), Some(want)) => have == want,
        (Some(Value::Null), None) => true,
        _ => false,
    }
}

pub fn claim_number(claims: &Map<String, Value>, key: &str) -> Option<f64> {
    claims.get(key).and_then(Value::as_f64)
}

pub async fn signed_in(m: &Db, account_id: &str, user_id: &str, callback_url: &str, now: i64) -> Result<(), Error> {
    m.query("UPDATE users SET signed_in_at = $3 WHERE account_id = $1 AND id = $2", &[Param::from(account_id), Param::from(user_id), Param::from(iso_ms(now))]).await?;
    let code = Url::parse(callback_url).ok().and_then(|url| url.query_pairs().find(|(key, _)| key == "code").map(|(_, code)| hash(&code)));
    if let Some(code) = code {
        m.execute("DELETE FROM identity.sign_in_codes WHERE signed_in_at < now() - interval '1 day'", &[]).await?;
        m.execute(
            "INSERT INTO identity.sign_in_codes (account_id, code_sha256, user_id, signed_in_at) VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
            &[Param::from(account_id), Param::from(code), Param::from(user_id), Param::from(iso_ms(now))],
        )
        .await?;
    }
    Ok(())
}

pub async fn count(ctx: &Ctx, limit: &AttemptLimit, key: &str) -> Result<Value, Error> {
    ctx.services.count_attempt(limit.name, key).await
}

pub async fn passed(ctx: &Ctx, limit: &AttemptLimit, key: &str) -> Result<(), Error> {
    ctx.services.passed_attempt(limit.name, key).await
}

pub fn social_name(provider: SocialProvider) -> &'static str {
    match provider {
        SocialProvider::Google => "Google",
        SocialProvider::Microsoft => "Microsoft",
        SocialProvider::Apple => "Apple",
    }
}

pub async fn sign_back_providers(platform: &Platform, service: Option<&Arc<dyn PasswordService>>) -> Result<Vec<SocialProvider>, Error> {
    let (Some(install), Some(service)) = (install_host(platform), service) else { return Ok(Vec::new()) };
    let Some(listed) = service.social_providers(&install).await else { return Ok(Vec::new()) };
    Ok(listed?.into_iter().filter(|p| matches!(p, SocialProvider::Google | SocialProvider::Apple)).collect())
}

pub const SIGNED_BACK: &str = "phg";

pub async fn hand_over(m: &Db, account_id: &str, user_id: &str, brand_id: &str, host: &str) -> Result<String, Error> {
    let code = secret(SIGNED_BACK);
    m.query(
        "INSERT INTO identity.handover_tickets (account_id, ticket_sha256, user_id, brand_id, host, expires_at)
       SELECT u.account_id, $3, u.id, $4, lower($5), now() + interval '10 minutes'
         FROM public.users u WHERE u.account_id = $1 AND u.id = $2 AND u.deactivated_at IS NULL",
        &[Param::from(account_id), Param::from(user_id), Param::from(hash(&code)), Param::from(brand_id), Param::from(host)],
    )
    .await?;
    Ok(format!("https://{host}/sign-in?handover={}", madops_base::js::encode_uri_component(&code)))
}
