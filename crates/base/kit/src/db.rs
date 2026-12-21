// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base_core::db::{Db, DbError, Param, Row};
use madops_base_core::error::Error;
use madops_base_core::ids::is_uuid;
use madops_base_core::json::iso_ms;
use madops_base_core::secrets::{PutSecret, SealedSecret, open_sealed_secret, secrets};
use regex::Regex;
use serde_json::Value;

pub const APP_ROLE: &str = "mados_app";
pub const MIGRATOR_ROLE: &str = "mados_migrator";

pub fn url_for_role(url: &str, role: &str) -> Result<String, Error> {
    let mut parsed = url::Url::parse(url).map_err(|e| Error::other(format!("Invalid URL: {e}")))?;
    parsed.set_username(role).map_err(|()| Error::other("Invalid URL: it has no user part"))?;
    parsed.set_password(None).map_err(|()| Error::other("Invalid URL: it has no user part"))?;
    Ok(parsed.to_string())
}

pub fn apart<T>(work: impl FnOnce() -> T) -> T {
    work()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PostgresError {
    pub code: String,
    pub message: String,
}

pub fn postgres_error(error: &Error) -> Option<PostgresError> {
    let Error::Db(db) = error else { return None };
    let code = db.code()?;
    (code.len() == 5 && code.bytes().all(|b| b.is_ascii_digit() || b.is_ascii_uppercase())).then(|| PostgresError { code: code.to_owned(), message: db.message().to_owned() })
}

pub fn is_tenant_access_error(error: &Error) -> bool {
    matches!(error, Error::Db(db) if db.is_tenant_access())
}

fn code_of(error: &Error) -> Option<&str> {
    match error {
        Error::Db(db) => db.code(),
        _ => None,
    }
}

fn message_of(error: &Error) -> String {
    match error {
        Error::Db(db) => db.message().to_owned(),
        other => other.to_string(),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppReachRefused(pub String);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppReach {
    pub app_id: String,
    pub sub_account_ids: Option<Vec<String>>,
}

async fn put_reach(db: &Db, params: &[Param]) -> Result<Result<(), AppReachRefused>, Error> {
    db.batch("SAVEPOINT app_reach").await?;
    if let Err(error) = db.query("SELECT tenancy.app_access_put($1::uuid, $2, $3::uuid[], $4)", params).await {
        db.batch("ROLLBACK TO SAVEPOINT app_reach").await?;
        let error = Error::from(error);
        if code_of(&error) == Some("42501") {
            return Ok(Err(AppReachRefused(message_of(&error))));
        }
        return Err(error);
    }
    db.batch("RELEASE SAVEPOINT app_reach").await?;
    Ok(Ok(()))
}

pub async fn put_app_reach(db: &Db, reach: &AppReach) -> Result<Result<(), AppReachRefused>, Error> {
    let ids = reach.sub_account_ids.clone().unwrap_or_default();
    put_reach(db, &[Param::from(reach.app_id.as_str()), Param::from(reach.sub_account_ids.is_none()), Param::array(&ids), Param::from(false)]).await
}

pub async fn revoke_app_reach(db: &Db, app_id: &str) -> Result<Result<(), AppReachRefused>, Error> {
    put_reach(db, &[Param::from(app_id), Param::from(false), Param::array::<&str>(&[]), Param::from(true)]).await
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OperatorAccessDecision {
    pub id: String,
    pub operator_id: String,
    pub sub_account_ids: Vec<String>,
    pub expires_at: i64,
    pub revoked: bool,
}

pub async fn put_operator_access(db: &Db, access: &OperatorAccessDecision) -> Result<(), Error> {
    db.query(
        "SELECT tenancy.operator_access_put($1::uuid, $2, $3::uuid[], $4::timestamptz, $5)",
        &[Param::from(access.id.as_str()), Param::from(access.operator_id.as_str()), Param::array(&access.sub_account_ids), Param::Text(iso_ms(access.expires_at)), Param::from(access.revoked)],
    )
    .await?;
    Ok(())
}

pub static PUBLIC_TOKEN_KIND: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9-]*(\.[a-z0-9-]+)+$").expect("a fixed pattern"));

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NewPublicToken {
    pub kind: String,
    pub value: Option<String>,
    pub expires_at: Option<i64>,
    pub uuid: bool,
}

pub async fn add_public_token(db: &Db, token: &NewPublicToken) -> Result<String, Error> {
    if !PUBLIC_TOKEN_KIND.is_match(&token.kind) {
        return Err(Error::other(format!("a public token's kind is \"<module>.<what>\", got {}", serde_json::to_string(&token.kind).unwrap_or_default())));
    }
    let row = db
        .query_opt(
            "SELECT tenancy.public_token_add($1, $2, $3, $4) AS token",
            &[Param::from(token.kind.as_str()), Param::from(token.value.clone()), Param::from(token.expires_at.map(iso_ms)), Param::from(token.uuid)],
        )
        .await?;
    row.and_then(|r| r.str("token")).ok_or_else(|| Error::other("the database gave out no public token"))
}

pub async fn remove_public_token(db: &Db, kind: &str, value: &str) -> Result<bool, Error> {
    let row = db.query_opt("SELECT tenancy.public_token_remove($1, $2) AS found", &[Param::from(kind), Param::from(value)]).await?;
    Ok(row.and_then(|r| r.bool("found")) == Some(true))
}

pub async fn find_visitor_scope(db: &Db, account_id: &str, brand_id: &str, kind: &str, value: &str) -> Result<Option<String>, Error> {
    if !is_uuid(account_id) || !is_uuid(brand_id) {
        return Ok(None);
    }
    let units = value.encode_utf16().count();
    if !PUBLIC_TOKEN_KIND.is_match(kind) || units == 0 || units > 512 {
        return Ok(None);
    }
    let row = db
        .query_opt("SELECT tenancy.visitor_scope($1::uuid, $2::uuid, $3, $4)::text AS sub_account_id", &[Param::from(account_id), Param::from(brand_id), Param::from(kind), Param::from(value)])
        .await?;
    Ok(row.and_then(|r| r.str("sub_account_id")).filter(|found| is_uuid(found)))
}

pub async fn purge_trash(db: &Db, before: i64, limit: i64) -> Result<Vec<String>, Error> {
    let row = db.query_opt("SELECT tenancy.purge_trash($1::timestamptz, $2::integer)::text[] AS ids", &[Param::Text(iso_ms(before)), Param::from(limit)]).await?;
    Ok(row.map(|r| r.value("ids")).and_then(|ids| ids.as_array().map(|ids| ids.iter().filter_map(Value::as_str).map(str::to_owned).collect())).unwrap_or_default())
}

pub async fn purge_closed_account(db: &Db, limit: i64) -> Result<i64, Error> {
    let row = db.query_opt("SELECT tenancy.purge_closed_account($1::integer) AS n", &[Param::from(limit)]).await?;
    Ok(row.and_then(|r| r.i64("n")).unwrap_or(0))
}

pub async fn purge_deleted_sub_accounts(db: &Db, limit: i64) -> Result<i64, Error> {
    let row = db.query_opt("SELECT tenancy.purge_deleted_sub_accounts($1::integer) AS n", &[Param::from(limit)]).await?;
    Ok(row.and_then(|r| r.i64("n")).unwrap_or(0))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubAccountMoveError(pub String);

const REFUSALS: [&str; 3] = ["42501", "22023", "23503"];

fn refusing<T>(done: Result<T, DbError>) -> Result<Result<T, SubAccountMoveError>, Error> {
    match done {
        Ok(value) => Ok(Ok(value)),
        Err(error) if error.code().is_some_and(|code| REFUSALS.contains(&code)) => Ok(Err(SubAccountMoveError(error.message().to_owned()))),
        Err(error) => Err(error.into()),
    }
}

pub async fn offer_sub_account_move(db: &Db, sub_account_id: &str, to_account_id: &str) -> Result<Result<(), SubAccountMoveError>, Error> {
    if !is_uuid(sub_account_id) || !is_uuid(to_account_id) {
        return Ok(Err(SubAccountMoveError("A move names a Sub-account and an Account by id.".into())));
    }
    Ok(refusing(db.query("SELECT tenancy.move_offer($1::uuid, $2::uuid)", &[Param::from(sub_account_id), Param::from(to_account_id)]).await)?.map(|_| ()))
}

pub async fn withdraw_sub_account_move(db: &Db, sub_account_id: &str) -> Result<Result<bool, SubAccountMoveError>, Error> {
    if !is_uuid(sub_account_id) {
        return Ok(Ok(false));
    }
    Ok(refusing(db.query_opt("SELECT tenancy.move_withdraw($1::uuid) AS found", &[Param::from(sub_account_id)]).await)?.map(|row| row.and_then(|r| r.bool("found")) == Some(true)))
}

pub async fn move_sub_account(db: &Db, sub_account_id: &str, brand_id: Option<&str>, action: &str, entry_id: &str) -> Result<Result<String, SubAccountMoveError>, Error> {
    if !is_uuid(sub_account_id) || !is_uuid(entry_id) || brand_id.is_some_and(|b| !is_uuid(b)) {
        return Ok(Err(SubAccountMoveError("A move names its Sub-account, Brand and entry by id.".into())));
    }
    let done = refusing(
        db.query_opt(
            "SELECT tenancy.move_accept($1::uuid, $2::uuid, $3, $4::uuid)::text AS \"from\"",
            &[Param::from(sub_account_id), Param::from(brand_id), Param::from(action), Param::from(entry_id)],
        )
        .await,
    )?;
    match done {
        Err(refused) => Ok(Err(refused)),
        Ok(row) => match row.and_then(|r| r.str("from")).filter(|from| !from.is_empty()) {
            Some(from) => Ok(Ok(from)),
            None => Err(Error::other("the move answered no Account")),
        },
    }
}

const PURPOSE: &str = "tenancy.provider-connection";

static PROVIDER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9._-]{0,63}$").expect("a fixed pattern"));
static GATE_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z_]+\.[a-z_]+$").expect("a fixed pattern"));

fn is_possible_ref(reference: &str) -> bool {
    if reference.is_empty() || reference.encode_utf16().count() > 400 || reference.contains('\u{0}') {
        return false;
    }
    reference.chars().count() <= 200
}

fn check_secrets(secrets: &[String]) -> Result<(), Error> {
    if secrets.is_empty() {
        return Err(Error::other("a provider connection keeps at least one secret"));
    }
    if secrets.len() > 3 {
        return Err(Error::other("a provider connection keeps at most 3 secrets"));
    }
    if !secrets.iter().all(|s| !s.is_empty() && !s.contains('\u{0}')) {
        return Err(Error::other("a provider connection's secrets are non-empty strings"));
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderConnection {
    pub id: String,
    pub account_id: String,
    pub sub_account_id: Option<String>,
    pub secrets: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionGate {
    pub add: String,
    pub change: String,
}

const SEALED_COLUMNS: &str = "id::text, account_id::text, sub_account_id::text, secret_id::text, purpose, sealed,
  data_key_id::text, data_key_sub_account_id::text, wraps";

fn bytes_of(value: &Value) -> Vec<u8> {
    value.get("data").and_then(Value::as_array).map(|items| items.iter().filter_map(Value::as_u64).map(|b| b as u8).collect()).unwrap_or_default()
}

async fn secrets_of(row: &Row) -> Result<Vec<String>, Error> {
    let sealed = SealedSecret {
        secret_id: row.string("secret_id"),
        account_id: row.string("account_id"),
        sub_account_id: row.str("sub_account_id"),
        purpose: row.string("purpose"),
        sealed: bytes_of(&row.value("sealed")),
        data_key_id: row.string("data_key_id"),
        data_key_sub_account_id: row.str("data_key_sub_account_id"),
        data_key_wraps: row.value("wraps").as_object().cloned().unwrap_or_default(),
    };
    let opened = open_sealed_secret(&sealed, PURPOSE).await?;
    let list: Value = serde_json::from_str(&opened)?;
    match list {
        Value::Array(items) if items.iter().all(Value::is_string) => Ok(items.into_iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()),
        _ => Err(Error::other(format!("provider connection {} keeps no list of secrets", row.string("id")))),
    }
}

pub async fn find_provider_connection(db: &Db, provider: &str, reference: &str) -> Result<Option<ProviderConnection>, Error> {
    if !PROVIDER.is_match(provider) || !is_possible_ref(reference) {
        return Ok(None);
    }
    let sql = format!("SELECT {SEALED_COLUMNS}, older_valid FROM tenancy.provider_connection($1, $2)");
    let rows = match db.query(&sql, &[Param::from(provider), Param::from(reference)]).await {
        Ok(rows) => rows,
        Err(error) if error.code().is_some_and(|code| code.starts_with("22")) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let Some(row) = rows.first() else { return Ok(None) };
    let secrets = secrets_of(row).await?;
    let older_valid = row.bool("older_valid") == Some(true);
    Ok(Some(ProviderConnection {
        id: row.string("id"),
        account_id: row.string("account_id"),
        sub_account_id: row.str("sub_account_id"),
        secrets: if older_valid { secrets } else { secrets.into_iter().take(1).collect() },
    }))
}

fn gate_of(gate: Option<&ConnectionGate>, add: bool) -> Result<String, Error> {
    let name = match (gate, add) {
        (Some(gate), true) => gate.add.clone(),
        (Some(gate), false) => gate.change.clone(),
        (None, true) => "tenancy.provider_connection_add".to_owned(),
        (None, false) => "tenancy.provider_connection_change".to_owned(),
    };
    if !GATE_NAME.is_match(&name) {
        return Err(Error::other(format!("a provider connection gate is <schema>.<name>, got {}", serde_json::to_string(&name).unwrap_or_default())));
    }
    Ok(name)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NewProviderConnection {
    pub id: Option<String>,
    pub provider: String,
    pub reference: String,
    pub secrets: Vec<String>,
}

pub async fn add_provider_connection(db: &Db, connection: &NewProviderConnection, gate: Option<&ConnectionGate>) -> Result<String, Error> {
    if let Some(id) = &connection.id {
        if !is_uuid(id) {
            return Err(Error::other(format!("a provider connection id must be a UUID, got {}", serde_json::to_string(id).unwrap_or_default())));
        }
    }
    check_secrets(&connection.secrets)?;
    let secret_id = secrets::put(db, PutSecret { purpose: PURPOSE.into(), value: serde_json::to_string(&connection.secrets)?, sub_account_id: None }).await?;
    let sql = format!("SELECT {}($1::uuid, $2, $3, $4::uuid)::text AS id", gate_of(gate, true)?);
    let row = db
        .query_opt(&sql, &[Param::from(connection.id.clone()), Param::from(connection.provider.as_str()), Param::from(connection.reference.as_str()), Param::from(secret_id)])
        .await?;
    row.and_then(|r| r.str("id")).ok_or_else(|| Error::other("adding the provider connection answered no id"))
}

pub async fn ensure_provider_connection(db: &Db, connection: &NewProviderConnection, gate: Option<&ConnectionGate>) -> Result<(), Error> {
    if find_provider_connection(db, &connection.provider, &connection.reference).await?.is_some() {
        return Ok(());
    }
    db.batch("SAVEPOINT ensure_provider_connection").await?;
    let added = add_provider_connection(db, &NewProviderConnection { id: None, ..connection.clone() }, gate).await;
    match added {
        Ok(_) => {
            db.batch("RELEASE SAVEPOINT ensure_provider_connection").await?;
            Ok(())
        }
        Err(error) => {
            db.batch("ROLLBACK TO SAVEPOINT ensure_provider_connection").await?;
            if code_of(&error) == Some("42501") {
                return Ok(());
            }
            if find_provider_connection(db, &connection.provider, &connection.reference).await?.is_none() {
                return Err(error);
            }
            Ok(())
        }
    }
}

pub fn secrets_with(secret: &str, kept: &[String]) -> Vec<String> {
    let mut out = vec![secret.to_owned()];
    out.extend(kept.iter().filter(|s| *s != secret).cloned());
    out.truncate(3);
    out
}

pub async fn rotate_provider_secrets(db: &Db, id: &str, secrets: &[String], gate: Option<&ConnectionGate>) -> Result<bool, Error> {
    check_secrets(secrets)?;
    let sql = format!("SELECT {SEALED_COLUMNS} FROM tenancy.provider_connection_current($1::uuid)");
    let rows = db.query(&sql, &[Param::from(id)]).await?;
    let Some(current) = rows.first() else { return Ok(false) };
    let kept = secrets_of(current).await?;
    if kept == secrets {
        return Ok(true);
    }
    let secret_id = madops_base_core::secrets::secrets::put(db, PutSecret { purpose: PURPOSE.into(), value: serde_json::to_string(secrets)?, sub_account_id: Some(current.str("sub_account_id")) }).await?;
    let sql = format!("SELECT {}($1::uuid, $2::uuid) AS found", gate_of(gate, false)?);
    let row = db.query_opt(&sql, &[Param::from(id), Param::from(secret_id)]).await?;
    Ok(row.and_then(|r| r.bool("found")) == Some(true))
}

pub async fn revoke_provider_connection(db: &Db, id: &str, gate: Option<&ConnectionGate>) -> Result<bool, Error> {
    let sql = format!("SELECT {}($1::uuid, NULL) AS found", gate_of(gate, false)?);
    let row = db.query_opt(&sql, &[Param::from(id)]).await?;
    Ok(row.and_then(|r| r.bool("found")) == Some(true))
}
