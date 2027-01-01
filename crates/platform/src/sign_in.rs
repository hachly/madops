// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::identity::ACCOUNT_STAFF_BRAND;
use madops_base::kit::{AttemptRule, define_attempt_limit};
use madops_base::tool::AttemptLimit;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub struct SignInUser {
    pub id: String,
    pub email: String,
    pub sub_account_ids: Vec<String>,
    pub permission_version: i64,
}

pub enum Who<'a> {
    Email(&'a str),
    EmailHash(&'a str),
    UserId(&'a str),
}

pub async fn sign_in_user(db: &Db, account_id: &str, brand_id: &str, who: Who<'_>) -> Result<Option<SignInUser>, Error> {
    let (test, value) = match who {
        Who::Email(email) => ("lower(u.email) = $3", crate::util::js_trim(email).to_lowercase()),
        Who::EmailHash(hash) => ("encode(sha256(convert_to(u.email, 'UTF8')), 'hex') = $3", hash.to_owned()),
        Who::UserId(id) => ("u.id::text = $3", id.to_owned()),
    };
    let sql = format!(
        "SELECT u.id, u.email, u.permission_version,
            coalesce(array_agg(s.id ORDER BY lower(s.name), s.id) FILTER (WHERE s.id IS NOT NULL), '{{}}') AS sub_account_ids
       FROM users u
       LEFT JOIN sub_accounts s ON s.account_id = u.account_id AND s.brand_id = $2 AND s.deleted_at IS NULL
        AND (u.reach = 'all' OR EXISTS (SELECT 1 FROM user_reach r WHERE r.account_id = u.account_id AND r.user_id = u.id AND r.sub_account_id = s.id))
      WHERE u.account_id = $1 AND u.deactivated_at IS NULL
        AND {test}
      GROUP BY u.account_id, u.id, u.email, u.reach, u.permission_version
     HAVING u.reach = 'all' OR count(s.id) > 0 OR $2::uuid IN ({ACCOUNT_STAFF_BRAND})"
    );
    let found = db.query(&sql, &[Param::from(account_id), Param::from(brand_id), Param::from(value)]).await?;
    let Some(row) = found.first() else { return Ok(None) };
    let ids = match row.value("sub_account_ids") {
        Value::Array(items) => items.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
        _ => Vec::new(),
    };
    Ok(Some(SignInUser {
        id: row.string("id"),
        email: row.string("email"),
        sub_account_ids: ids,
        permission_version: row.str("permission_version").and_then(|v| v.parse().ok()).or_else(|| row.i64("permission_version")).unwrap_or(0),
    }))
}

pub async fn offers_whole_account(db: &Db, account_id: &str, user_id: &str) -> Result<bool, Error> {
    let found = db
        .query(
            "SELECT (u.reach = 'all' AND EXISTS (SELECT 1 FROM account_user_roles ar WHERE ar.account_id = u.account_id AND ar.user_id = u.id)) AS whole
       FROM users u WHERE u.account_id = $1 AND u.id = $2 AND u.deactivated_at IS NULL",
            &[Param::from(account_id), Param::from(user_id)],
        )
        .await?;
    Ok(found.first().and_then(|r| r.bool("whole")) == Some(true))
}

pub async fn staff_realm(db: &Db, account_id: &str) -> Result<bool, Error> {
    let found = db.query("SELECT tenancy.install_account_id() = $1::uuid AS staff", &[Param::from(account_id)]).await?;
    Ok(found.first().and_then(|r| r.bool("staff")) == Some(true))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignInNeeds {
    Nothing,
    SecondFactor,
    SetUpSecondFactor,
    IdentityProvider,
}

impl SignInNeeds {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Nothing => "nothing",
            Self::SecondFactor => "second-factor",
            Self::SetUpSecondFactor => "set-up-second-factor",
            Self::IdentityProvider => "identity-provider",
        }
    }
}

pub async fn sign_in_needs(db: &Db, account_id: &str, brand_id: &str, user: &SignInUser) -> Result<SignInNeeds, Error> {
    let domain = user.email.rsplit('@').next().unwrap_or("").to_owned();
    let found = db
        .query(
            "SELECT
       EXISTS (SELECT 1 FROM platform_objects o WHERE o.account_id = $1 AND o.kind = 'sign-in' AND o.deleted_at IS NULL AND o.data->>'what' = 'sso'
                 AND o.data->>'brandId' = $2::text AND o.data->>'enforced' = 'true' AND public.platform_company_sign_in_domains(o.data) ? $4) AS sso,
       EXISTS (SELECT 1 FROM platform_objects o WHERE o.account_id = $1 AND o.kind = 'sign-in' AND o.deleted_at IS NULL AND o.user_id = $3 AND o.data->>'what' = 'factor') AS factor,
       EXISTS (SELECT 1 FROM platform_objects o WHERE o.account_id = $1 AND o.kind = 'sign-in' AND o.deleted_at IS NULL AND o.user_id IS NULL
                 AND o.data->>'what' = 'mfa-required' AND o.data->>'required' = 'true') AS required",
            &[Param::from(account_id), Param::from(brand_id), Param::from(user.id.as_str()), Param::from(domain)],
        )
        .await?;
    let row = found.first();
    let flag = |name: &str| row.and_then(|r| r.bool(name)) == Some(true);
    Ok(if flag("sso") {
        SignInNeeds::IdentityProvider
    } else if flag("factor") {
        SignInNeeds::SecondFactor
    } else if flag("required") {
        SignInNeeds::SetUpSecondFactor
    } else {
        SignInNeeds::Nothing
    })
}

pub fn email_attempt_key(host: &str, email: &str) -> String {
    format!("{host} {}", crate::util::js_trim(email).to_lowercase())
}

const PAUSED: &str = "Too many attempts: sign-in is paused for a while. Try again later, or reset your password.";
const QUIET: &str = "Nothing is sent past this limit, and the answer is the same.";

pub const EMAIL_UNCONFIRMED_KIND: &str = "sign-in";
pub const EMAIL_UNCONFIRMED: &str = "email-unconfirmed";
pub const EMAIL_CONFIRM_REQUESTED: &str = "auth.email-confirm.requested";
pub const EMAIL_CONFIRM_LINK: &str = "email-confirm";
pub const PASSWORD_UNCHOSEN: &str = "password-unchosen";
pub const PASSWORD_JUST_CHOSEN: &str = "phi";

pub async fn email_unconfirmed(db: &Db, account_id: &str, user_id: &str) -> Result<bool, Error> {
    sign_in_marked(db, account_id, user_id, EMAIL_UNCONFIRMED).await
}

pub async fn given_by_copy(db: &Db, account_id: &str, user_id: &str) -> Result<Option<Value>, Error> {
    let found = db
        .query(
            "SELECT data->'given' AS given FROM platform_objects WHERE account_id = $1 AND kind = $2 AND user_id IS NULL AND deleted_at IS NULL AND data->>'what' = $4 AND data->>'userId' = $3::text AND data ? 'given'",
            &[Param::from(account_id), Param::from(EMAIL_UNCONFIRMED_KIND), Param::from(user_id), Param::from(EMAIL_UNCONFIRMED)],
        )
        .await?;
    Ok(found.first().map(|row| row.value("given")))
}

pub async fn sign_in_marked(db: &Db, account_id: &str, user_id: &str, what: &str) -> Result<bool, Error> {
    let found = db
        .query(
            "SELECT count(*)::int AS n FROM platform_objects WHERE account_id = $1 AND kind = $2 AND user_id IS NULL AND deleted_at IS NULL AND data->>'what' = $4 AND data->>'userId' = $3::text",
            &[Param::from(account_id), Param::from(EMAIL_UNCONFIRMED_KIND), Param::from(user_id), Param::from(what)],
        )
        .await?;
    Ok(found.first().and_then(|r| r.i64("n")).unwrap_or(0) > 0)
}

fn rule(slow_after: Option<i64>, pause_after: i64, pause_ms: i64, quiet_ms: i64) -> AttemptRule {
    AttemptRule { slow_after, pause_after, pause_ms, quiet_ms }
}

pub fn email_confirm_again() -> AttemptLimit {
    define_attempt_limit("auth.email-confirm.again", "account", rule(None, 5, 3_600_000, 3_600_000), "refuse", "none", "We sent several confirmation emails already. Try again in an hour.")
}

pub fn sign_in_email() -> AttemptLimit {
    define_attempt_limit("auth.sign-in.email", "account", rule(Some(5), 10, 15 * 60_000, 24 * 3_600_000), "refuse", "reset", PAUSED)
}

pub fn sign_in_code() -> AttemptLimit {
    define_attempt_limit("auth.sign-in.code", "account", rule(None, 5, 5 * 60_000, 5 * 60_000), "refuse", "reset", "Too many wrong codes: sign-in attempts are paused for a while. Try again later.")
}

pub fn sign_in_address() -> AttemptLimit {
    define_attempt_limit("auth.sign-in.address", "account", rule(None, 50, 15 * 60_000, 3_600_000), "refuse", "give-back", PAUSED)
}

pub fn passkey_challenge_address() -> AttemptLimit {
    define_attempt_limit(
        "auth.passkey.challenge-address",
        "account",
        rule(None, 60, 15 * 60_000, 3_600_000),
        "refuse",
        "none",
        "Too many passkey attempts from here: try again in a while, or use your password.",
    )
}

pub fn mfa_proof() -> AttemptLimit {
    define_attempt_limit("auth.mfa.proof", "account", rule(None, 5, 15 * 60_000, 15 * 60_000), "refuse", "reset", "Too many wrong codes: try again in a few minutes.")
}

pub fn reset_email() -> AttemptLimit {
    define_attempt_limit("auth.password-reset.email", "account", rule(None, 3, 3_600_000, 3_600_000), "quiet", "none", QUIET)
}

pub fn reset_address() -> AttemptLimit {
    define_attempt_limit("auth.password-reset.address", "account", rule(None, 30, 3_600_000, 3_600_000), "quiet", "none", QUIET)
}
