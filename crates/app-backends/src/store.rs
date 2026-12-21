// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;

use async_trait::async_trait;
use madops_base::context::Ctx;
use madops_base::db::{Db, Param, Row};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::identity::crypto::sha256_hex;
use madops_base::ids::new_id;
use madops_base::json::{iso_ms, stringify};
use madops_base::kit::{AppReach, NewPublicToken, add_public_token, put_app_reach};
use madops_base::record::{Place, RecordUndoTarget, Restored, changed, one, opt_text, rows, text};
use serde_json::{Value, json};

use crate::access::Caller;
use crate::values::{MAX_WRITTEN_OUT, ROW_TOO_LARGE};

pub const MODULE: &str = "sites";
pub const BACKEND_KIND: &str = "sites-backend";
pub const ROW_KIND: &str = "sites-backend-row";
pub const USER_KIND: &str = "sites-backend-user";
pub const BACKEND_TOKEN: &str = "sites.backend";

#[derive(Clone, Debug)]
pub struct TableDef {
    pub name: String,
    pub fields: Vec<(String, String)>,
    pub access: String,
}

impl TableDef {
    pub fn of(value: &Value) -> Self {
        let text = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).unwrap_or("").to_owned();
        let fields = value.get("fields").and_then(Value::as_array).map(|fields| fields.iter().map(|f| (text(f, "name"), text(f, "type"))).collect()).unwrap_or_default();
        Self { name: text(value, "name"), fields, access: text(value, "access") }
    }

    pub fn fields_json(&self) -> Value {
        Value::Array(self.fields.iter().map(|(name, kind)| json!({ "name": name, "type": kind })).collect())
    }

    pub fn to_json(&self) -> Value {
        json!({ "name": self.name, "fields": self.fields_json(), "access": self.access })
    }
}

#[derive(Clone, Debug)]
pub struct BackendRow {
    pub project_id: String,
    pub app_id: String,
    pub portal_id: String,
    pub tables: Value,
    pub functions: Value,
    pub link_to_contacts: bool,
    pub app_role: Value,
    pub version: i64,
}

impl BackendRow {
    fn of(row: &Row) -> Self {
        Self {
            project_id: row.string("project_id"),
            app_id: row.string("app_id"),
            portal_id: row.string("portal_id"),
            tables: row.value("tables"),
            functions: row.value("functions"),
            link_to_contacts: row.bool("link_to_contacts").unwrap_or(false),
            app_role: row.value("app_role"),
            version: row.i64("version").unwrap_or(0),
        }
    }

    pub fn table_defs(&self) -> Vec<TableDef> {
        self.tables.as_array().map(|tables| tables.iter().map(TableDef::of).collect()).unwrap_or_default()
    }
}

#[derive(Clone, Debug)]
pub struct BackendState {
    pub tables: Value,
    pub functions: Value,
    pub link_to_contacts: bool,
    pub app_role: Value,
}

impl BackendState {
    pub fn empty() -> Self {
        Self { tables: json!([]), functions: json!({}), link_to_contacts: false, app_role: Value::Null }
    }

    pub fn of(state: &Value) -> Self {
        Self {
            tables: state.get("tables").cloned().unwrap_or(Value::Null),
            functions: state.get("functions").cloned().unwrap_or(Value::Null),
            link_to_contacts: state.get("linkToContacts").and_then(Value::as_bool).unwrap_or(false),
            app_role: state.get("appRole").cloned().unwrap_or(Value::Null),
        }
    }

    pub fn to_json(&self) -> Value {
        json!({ "tables": self.tables, "functions": self.functions, "linkToContacts": self.link_to_contacts, "appRole": self.app_role })
    }
}

const BACKEND: &str = "SELECT project_id, app_id, portal_id, tables, functions, link_to_contacts, app_role, version::text AS version FROM app_backends";

pub async fn load_backend(db: &Db, place: &Place, project_id: &str, lock: bool) -> Result<Option<BackendRow>, Error> {
    let sql = format!("{BACKEND} WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 {}", if lock { "FOR UPDATE" } else { "" });
    Ok(one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(project_id)]).await?.map(|row| BackendRow::of(&row)))
}

pub fn state_of(row: Option<&BackendRow>) -> BackendState {
    match row {
        None => BackendState::empty(),
        Some(row) => BackendState { tables: row.tables.clone(), functions: row.functions.clone(), link_to_contacts: row.link_to_contacts, app_role: row.app_role.clone() },
    }
}

pub async fn create_backend(db: &Db, place: &Place, project_id: &str, now: &str, by_person: bool) -> Result<BackendRow, Error> {
    let app_id = new_id();
    db.query(
        "INSERT INTO app_backends (sub_account_id, account_id, project_id, app_id, portal_id, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $6)",
        &[text(&place.sub_account_id), text(&place.account_id), text(project_id), text(&app_id), text(new_id()), text(now)],
    )
    .await?;
    add_public_token(db, &NewPublicToken { kind: BACKEND_TOKEN.to_owned(), value: Some(project_id.to_owned()), expires_at: None, uuid: false }).await?;
    if by_person && let Err(refused) = put_app_reach(db, &AppReach { app_id, sub_account_ids: Some(vec![place.sub_account_id.clone()]) }).await? {
        return Err(Error::other(refused.0));
    }
    load_backend(db, place, project_id, false).await?.ok_or_else(|| Error::other(format!("the backend of project {project_id} vanished as it was made")))
}

pub async fn save_backend(db: &Db, place: &Place, project_id: &str, state: &BackendState, now: &str) -> Result<i64, Error> {
    let row = one(
        db,
        "UPDATE app_backends SET tables = $4, functions = $5, link_to_contacts = $6, app_role = $7,
       updated_at = greatest($8::timestamptz, updated_at + interval '1 millisecond'), version = version + 1
     WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 RETURNING version::text AS version",
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(project_id),
            json_text(&state.tables),
            json_text(&state.functions),
            Param::from(state.link_to_contacts),
            if state.app_role.is_null() { Param::Null } else { text(stringify(&state.app_role)) },
            text(now),
        ],
    )
    .await?;
    row.and_then(|r| r.i64("version")).ok_or_else(|| Error::other(format!("the backend of project {project_id} vanished during the call")))
}

fn json_text(value: &Value) -> Param {
    if value.is_null() { Param::Null } else { text(stringify(value)) }
}

pub async fn change_backend(ctx: &Ctx, db: &Db, place: &Place, row: &BackendRow, made: bool, next: &BackendState, now: &str) -> Result<BackendRow, Error> {
    let version = save_backend(db, place, &row.project_id, next, now).await?;
    let before = state_of(Some(row)).to_json();
    changed(ctx, BACKEND_KIND, &row.project_id, if made { None } else { Some((&before, row.version)) }, (&next.to_json(), version));
    load_backend(db, place, &row.project_id, false).await?.ok_or_else(|| Error::other(format!("the backend of project {} vanished during the call", row.project_id)))
}

pub async fn project_of(db: &Db, place: &Place, project_id: &str, now: &str) -> Result<Option<bool>, Error> {
    let row = one(
        db,
        "SELECT (live IS NOT NULL) AS live FROM sites_projects
      WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL AND purged_at IS NULL AND (purge_at IS NULL OR purge_at > $4::timestamptz)",
        &[text(&place.sub_account_id), text(&place.account_id), text(project_id), text(now)],
    )
    .await?;
    Ok(row.map(|r| r.bool("live").unwrap_or(false)))
}

#[derive(Clone, Debug)]
pub struct RowRecord {
    pub id: String,
    pub project_id: String,
    pub table_name: String,
    pub data: Value,
    pub owner_id: Option<String>,
    pub version: i64,
    pub created_at: String,
    pub deleted_at: Option<String>,
}

impl RowRecord {
    fn of(row: &Row) -> Self {
        Self {
            id: row.string("id"),
            project_id: row.string("project_id"),
            table_name: row.string("table_name"),
            data: row.value("data"),
            owner_id: row.str("owner_id"),
            version: row.i64("version").unwrap_or(0),
            created_at: row.string("created_at"),
            deleted_at: row.str("deleted_at"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct RowState {
    pub project_id: String,
    pub table: String,
    pub values: Value,
    pub owner_id: Option<String>,
    pub deleted_at: Option<String>,
}

impl RowState {
    pub fn of(state: &Value) -> Self {
        let text = |key: &str| state.get(key).and_then(Value::as_str).map(str::to_owned);
        Self {
            project_id: text("projectId").unwrap_or_default(),
            table: text("table").unwrap_or_default(),
            values: state.get("values").cloned().unwrap_or(Value::Null),
            owner_id: text("ownerId"),
            deleted_at: text("deletedAt"),
        }
    }

    pub fn to_json(&self) -> Value {
        json!({ "projectId": self.project_id, "table": self.table, "values": self.values, "ownerId": self.owner_id, "deletedAt": self.deleted_at })
    }
}

const ROW: &str = "SELECT r.id, r.project_id, r.table_name, r.data, r.owner_id, r.version::text AS version, r.created_at, r.deleted_at FROM app_backend_rows r";

pub const NOT_ERASED: &str = "NOT EXISTS (SELECT 1 FROM app_backend_users u JOIN contacts c ON c.sub_account_id = u.sub_account_id AND c.account_id = u.account_id AND c.id = u.contact_id
    WHERE u.sub_account_id = r.sub_account_id AND u.account_id = r.account_id AND u.id = r.owner_id AND c.erased_at IS NOT NULL)";

pub fn row_state_of(row: &RowRecord) -> RowState {
    RowState { project_id: row.project_id.clone(), table: row.table_name.clone(), values: row.data.clone(), owner_id: row.owner_id.clone(), deleted_at: row.deleted_at.clone() }
}

pub async fn rows_by_id(db: &Db, place: &Place, project_id: &str, table: &str, ids: &[String], lock: bool) -> Result<BTreeMap<String, RowRecord>, Error> {
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let sql = format!(
        "{ROW} WHERE r.sub_account_id = $1 AND r.account_id = $2 AND r.project_id = $3 AND r.table_name = $4 AND r.id = ANY ($5::uuid[]) AND r.deleted_at IS NULL AND {NOT_ERASED}
     ORDER BY r.id {}",
        if lock { "FOR UPDATE OF r" } else { "" }
    );
    let found = rows(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(project_id), text(table), Param::array(ids)]).await?;
    Ok(found.iter().map(RowRecord::of).map(|r| (r.id.clone(), r)).collect())
}

pub struct RowQuery<'a> {
    pub project_id: &'a str,
    pub table: &'a str,
    pub owner_id: Option<String>,
    pub id: Option<String>,
    pub limit: i64,
    pub offset: i64,
}

pub async fn list_rows(db: &Db, place: &Place, q: &RowQuery<'_>) -> Result<Vec<RowRecord>, Error> {
    let sql = format!(
        "{ROW} WHERE r.sub_account_id = $1 AND r.account_id = $2 AND r.project_id = $3 AND r.table_name = $4 AND r.deleted_at IS NULL
       AND ($5::uuid IS NULL OR r.owner_id = $5) AND ($6::uuid IS NULL OR r.id = $6) AND {NOT_ERASED}
     ORDER BY r.created_at DESC, r.id DESC LIMIT {} OFFSET {}",
        q.limit + 1,
        q.offset
    );
    let found = rows(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(q.project_id), text(q.table), opt_text(q.owner_id.clone()), opt_text(q.id.clone())]).await?;
    Ok(found.iter().map(RowRecord::of).collect())
}

pub async fn count_rows(db: &Db, place: &Place, project_id: &str) -> Result<BTreeMap<String, i64>, Error> {
    let sql = format!(
        "SELECT r.table_name, count(*)::text AS n FROM app_backend_rows r WHERE r.sub_account_id = $1 AND r.account_id = $2 AND r.project_id = $3 AND r.deleted_at IS NULL AND {NOT_ERASED} GROUP BY r.table_name"
    );
    let counted = rows(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(project_id)]).await?;
    Ok(counted.iter().map(|c| (c.string("table_name"), c.i64("n").unwrap_or(0))).collect())
}

fn has_exponent(data: &str) -> bool {
    let bytes = data.as_bytes();
    bytes.windows(4).any(|w| w[0].is_ascii_digit() && w[1] == b'e' && (w[2] == b'+' || w[2] == b'-') && w[3].is_ascii_digit())
}

async fn data_of(db: &Db, state: &RowState) -> Result<String, Error> {
    let data = stringify(&state.values);
    let fits = state.deleted_at.is_some()
        || !has_exponent(&data)
        || one(db, "SELECT octet_length($1::jsonb::text) <= $2 AS fits", &[text(&data), Param::from(MAX_WRITTEN_OUT)]).await?.and_then(|r| r.bool("fits")) == Some(true);
    if !fits {
        return Err(ToolError::new(ErrorCode::InvalidInput, ROW_TOO_LARGE.as_str()).into());
    }
    Ok(data)
}

pub async fn insert_row(db: &Db, place: &Place, id: &str, state: &RowState, now: &str, client: Option<&str>) -> Result<RowRecord, Error> {
    let data = data_of(db, state).await?;
    db.query(
        "INSERT INTO app_backend_rows (sub_account_id, account_id, id, project_id, table_name, data, owner_id, created_at, updated_at, deleted_at, client_sha256)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $8, $9, $10)",
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(id),
            text(&state.project_id),
            text(&state.table),
            text(data),
            opt_text(state.owner_id.clone()),
            text(now),
            opt_text(state.deleted_at.clone()),
            opt_text(client),
        ],
    )
    .await?;
    let made = one(db, &format!("{ROW} WHERE r.sub_account_id = $1 AND r.account_id = $2 AND r.id = $3"), &[text(&place.sub_account_id), text(&place.account_id), text(id)]).await?;
    made.map(|r| RowRecord::of(&r)).ok_or_else(|| Error::other(format!("row {id} vanished as it was made")))
}

pub async fn save_row(db: &Db, place: &Place, id: &str, state: &RowState, now: &str) -> Result<i64, Error> {
    let data = data_of(db, state).await?;
    let row = one(
        db,
        "UPDATE app_backend_rows SET table_name = $4, data = $5, owner_id = $6,
       deleted_at = $7::timestamptz,
       updated_at = greatest($8::timestamptz, updated_at + interval '1 millisecond'), version = version + 1
     WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(id),
            text(&state.table),
            text(data),
            opt_text(state.owner_id.clone()),
            opt_text(state.deleted_at.clone()),
            text(now),
        ],
    )
    .await?;
    row.and_then(|r| r.i64("version")).ok_or_else(|| Error::other(format!("row {id} vanished during the call")))
}

#[derive(Clone, Debug)]
pub struct UserRecord {
    pub id: String,
    pub project_id: String,
    pub email: String,
    pub subject: Option<String>,
    pub contact_id: Option<String>,
    pub status: String,
    pub confirmed_at: Option<String>,
    pub permission_version: i64,
    pub version: i64,
    pub created_at: String,
}

impl UserRecord {
    fn of(row: &Row) -> Self {
        Self {
            id: row.string("id"),
            project_id: row.string("project_id"),
            email: row.string("email"),
            subject: row.str("subject"),
            contact_id: row.str("contact_id"),
            status: row.string("status"),
            confirmed_at: row.str("confirmed_at"),
            permission_version: row.i64("permission_version").unwrap_or(0),
            version: row.i64("version").unwrap_or(0),
            created_at: row.string("created_at"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct UserState {
    pub project_id: String,
    pub email: String,
    pub contact_id: Option<String>,
    pub status: String,
    pub confirmed_at: Option<String>,
}

impl UserState {
    pub fn of(state: &Value) -> Self {
        let text = |key: &str| state.get(key).and_then(Value::as_str).map(str::to_owned);
        Self {
            project_id: text("projectId").unwrap_or_default(),
            email: text("email").unwrap_or_default(),
            contact_id: text("contactId"),
            status: text("status").unwrap_or_default(),
            confirmed_at: text("confirmedAt"),
        }
    }

    pub fn to_json(&self) -> Value {
        json!({ "projectId": self.project_id, "email": self.email, "contactId": self.contact_id, "status": self.status, "confirmedAt": self.confirmed_at })
    }
}

const USER: &str = "SELECT id, project_id, email, subject, contact_id, status, confirmed_at, permission_version::text AS permission_version, version::text AS version, created_at FROM app_backend_users";

pub fn user_state_of(row: &UserRecord) -> UserState {
    UserState { project_id: row.project_id.clone(), email: row.email.clone(), contact_id: row.contact_id.clone(), status: row.status.clone(), confirmed_at: row.confirmed_at.clone() }
}

pub async fn load_user(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<UserRecord>, Error> {
    let sql = format!("{USER} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 {}", if lock { "FOR UPDATE" } else { "" });
    Ok(one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(id)]).await?.map(|r| UserRecord::of(&r)))
}

pub async fn user_by_email(db: &Db, place: &Place, project_id: &str, email: &str, lock: bool) -> Result<Option<UserRecord>, Error> {
    let sql = format!(
        "{USER} WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND lower(email) = lower($4) AND status IN ('pending', 'active') {}",
        if lock { "FOR UPDATE" } else { "" }
    );
    Ok(one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(project_id), text(email)]).await?.map(|r| UserRecord::of(&r)))
}

pub async fn list_users(db: &Db, place: &Place, project_id: &str, limit: i64, offset: i64) -> Result<Vec<UserRecord>, Error> {
    let sql = format!(
        "{USER} WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND status IN ('pending', 'active') ORDER BY created_at DESC, id DESC LIMIT {} OFFSET {offset}",
        limit + 1
    );
    Ok(rows(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(project_id)]).await?.iter().map(UserRecord::of).collect())
}

pub async fn insert_user(db: &Db, place: &Place, id: &str, state: &UserState, subject: Option<&str>, now: &str, client: Option<&str>) -> Result<UserRecord, Error> {
    db.query(
        "INSERT INTO app_backend_users (sub_account_id, account_id, id, project_id, email, subject, contact_id, status, confirmed_at, created_at, updated_at, client_sha256)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $10, $11)",
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(id),
            text(&state.project_id),
            text(&state.email),
            opt_text(subject),
            opt_text(state.contact_id.clone()),
            text(&state.status),
            opt_text(state.confirmed_at.clone()),
            text(now),
            opt_text(client),
        ],
    )
    .await?;
    load_user(db, place, id, false).await?.ok_or_else(|| Error::other(format!("app user {id} vanished as they were made")))
}

pub async fn save_user(db: &Db, place: &Place, id: &str, state: &UserState, now: &str) -> Result<i64, Error> {
    let row = one(
        db,
        "UPDATE app_backend_users SET email = $4, contact_id = $5, status = $6, confirmed_at = $7,
       permission_version = permission_version + (CASE WHEN status = 'active' AND $6 <> 'active' THEN 1 ELSE 0 END),
       updated_at = greatest($8::timestamptz, updated_at + interval '1 millisecond'), version = version + 1
     WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(id),
            text(&state.email),
            opt_text(state.contact_id.clone()),
            text(&state.status),
            opt_text(state.confirmed_at.clone()),
            text(now),
        ],
    )
    .await?;
    let version = row.and_then(|r| r.i64("version")).ok_or_else(|| Error::other(format!("app user {id} vanished during the call")))?;
    if state.status != "active" {
        db.query(
            "UPDATE app_backend_sessions SET ended_at = coalesce(ended_at, $4::timestamptz) WHERE sub_account_id = $1 AND account_id = $2 AND user_id = $3",
            &[text(&place.sub_account_id), text(&place.account_id), text(id), text(now)],
        )
        .await?;
    }
    Ok(version)
}

pub async fn change_user(ctx: &Ctx, db: &Db, place: &Place, row: &UserRecord, next: &UserState, now: &str) -> Result<UserRecord, Error> {
    let version = save_user(db, place, &row.id, next, now).await?;
    changed(ctx, USER_KIND, &row.id, Some((&user_state_of(row).to_json(), row.version)), (&next.to_json(), version));
    load_user(db, place, &row.id, false).await?.ok_or_else(|| Error::other(format!("app user {} vanished during the call", row.id)))
}

fn undo_now() -> String {
    iso_ms(crate::platform().map_or(0, madops_base::Platform::now))
}

async fn version_of(db: &Db, table: &str, key: &str, place: &Place, id: &str) -> Result<Option<i64>, Error> {
    let sql = format!("SELECT version::text AS version FROM {table} WHERE sub_account_id = $1 AND account_id = $2 AND {key} = $3 FOR UPDATE");
    Ok(one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(id)]).await?.and_then(|r| r.i64("version")))
}

pub struct BackendUndo;

#[async_trait]
impl RecordUndoTarget for BackendUndo {
    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        version_of(db, "app_backends", "project_id", place, id).await
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let next = if state.is_null() { BackendState::empty() } else { BackendState::of(state) };
        Ok(Restored { version: save_backend(db, place, id, &next, &undo_now()).await?, ..Restored::default() })
    }
}

pub struct RowUndo;

#[async_trait]
impl RecordUndoTarget for RowUndo {
    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        version_of(db, "app_backend_rows", "id", place, id).await
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let current = one(db, &format!("{ROW} WHERE r.sub_account_id = $1 AND r.account_id = $2 AND r.id = $3"), &[text(&place.sub_account_id), text(&place.account_id), text(id)]).await?;
        let current = current.map(|r| RowRecord::of(&r)).ok_or_else(|| Error::other(format!("row {id} is gone")))?;
        let next = if state.is_null() {
            RowState { deleted_at: Some(current.deleted_at.clone().unwrap_or_else(undo_now)), ..row_state_of(&current) }
        } else {
            RowState::of(state)
        };
        Ok(Restored { version: save_row(db, place, id, &next, &undo_now()).await?, ..Restored::default() })
    }
}

pub struct UserUndo;

#[async_trait]
impl RecordUndoTarget for UserUndo {
    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        version_of(db, "app_backend_users", "id", place, id).await
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let current = load_user(db, place, id, true).await?.ok_or_else(|| Error::other(format!("app user {id} is gone")))?;
        let next = if state.is_null() { UserState { status: "removed".to_owned(), ..user_state_of(&current) } } else { UserState::of(state) };
        Ok(Restored { version: save_user(db, place, id, &next, &undo_now()).await?, ..Restored::default() })
    }
}

pub fn client_of(ctx: &Ctx) -> Option<String> {
    ctx.client_address.as_deref().filter(|a| !a.is_empty()).map(sha256_hex)
}

pub fn limit_key_of(ctx: &Ctx, caller: &Caller) -> Option<String> {
    match caller {
        Caller::AppUser { user_id } => Some(sha256_hex(&format!("app-user {user_id}"))),
        Caller::Visitor => client_of(ctx),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn within_limit(db: &Db, place: &Place, table: &str, project_id: &str, client: Option<&str>, adding: i64, limit: i64, seconds: i64, now: &str, what: &str) -> Result<(), Error> {
    let Some(client) = client else { return Ok(()) };
    if adding == 0 {
        return Ok(());
    }
    db.query("SELECT pg_advisory_xact_lock(hashtextextended('app-backends.limit:' || $1 || ':' || $2 || ':' || $3, 0))", &[text(table), text(project_id), text(client)]).await?;
    let sql = format!(
        "SELECT count(*)::text AS n FROM {table} WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND client_sha256 = $4 AND created_at > $5::timestamptz - make_interval(secs => $6)"
    );
    let row = one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(project_id), text(client), text(now), Param::from(seconds)]).await?;
    let n = row.and_then(|r| r.i64("n")).unwrap_or(0);
    if n + adding > limit {
        let every = if seconds >= 3600 { format!("{} hour", madops_base::json::js_number(seconds as f64 / 3600.0)) } else { format!("{seconds} seconds") };
        let mut error = ToolError::new(ErrorCode::QuotaExceeded, format!("Too many {what} from here: at most {limit} every {every}. Try again later."));
        error.retry_after_seconds = Some(seconds.unsigned_abs());
        return Err(error.into());
    }
    Ok(())
}
