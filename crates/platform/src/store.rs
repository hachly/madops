// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use madops_base::context::{BusinessEventInput, ChangeLine, Ctx, Place as LinePlace};
use madops_base::db::{Db, DbError, Param, Row};
use madops_base::error::Error;
use madops_base::json::{JsonObject, iso_ms};
use madops_base::kit::uuidv7;
use madops_base::record::state::{Restored, UndoItem};
use madops_base::record::{Place, RecordUndoTarget, db_of, forbidden, holds_owner_role, invalid, not_found};
use madops_base::tool::RoleAction;
use serde_json::{Map, Value, json};

use crate::access::may_undo_grant;
use crate::auth::SIGN_IN;
use crate::surfaces::{SCRIPT, may_put_back};
use crate::util::{capitalised, request_host, same};

pub const COLUMNS: &str = "id, kind, sub_account_id, user_id, data, version, created_at, updated_at, deleted_at";

#[derive(Clone, Debug, PartialEq)]
pub struct PlatformObject {
    pub id: String,
    pub kind: String,
    pub sub_account_id: Option<String>,
    pub user_id: Option<String>,
    pub data: Value,
    pub version: i64,
    pub created_at: String,
    pub updated_at: String,
    pub deleted_at: Option<String>,
}

impl PlatformObject {
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.data.get(key)
    }

    pub fn text(&self, key: &str) -> Option<&str> {
        self.data.get(key).and_then(Value::as_str)
    }

    pub fn data_map(&self) -> Map<String, Value> {
        match &self.data {
            Value::Object(map) => map.clone(),
            _ => Map::new(),
        }
    }
}

fn iso(row: &Row, column: &str) -> Option<String> {
    row.ms(column).map(iso_ms)
}

pub fn to_object(row: &Row) -> PlatformObject {
    PlatformObject {
        id: row.string("id"),
        kind: row.string("kind"),
        sub_account_id: row.str("sub_account_id"),
        user_id: row.str("user_id"),
        data: row.value("data"),
        version: row.i64("version").unwrap_or(0),
        created_at: iso(row, "created_at").unwrap_or_default(),
        updated_at: iso(row, "updated_at").unwrap_or_default(),
        deleted_at: iso(row, "deleted_at"),
    }
}

pub fn line_kind(kind: &str) -> String {
    format!("platform.{kind}")
}

#[derive(Clone, Copy, Debug, Default)]
pub struct FindOptions<'a> {
    pub lock: bool,
    pub deleted: bool,
    pub account_id: Option<&'a str>,
}

pub async fn find(db: &Db, kind: &str, id: &str, options: FindOptions<'_>) -> Result<Option<PlatformObject>, Error> {
    let sql = format!(
        "SELECT {COLUMNS} FROM platform_objects WHERE account_id = coalesce($3::uuid, tenancy.account_id()) AND id = $1 AND kind = $2 {}",
        if options.lock { "FOR UPDATE" } else { "" }
    );
    let Some(row) = db.query(&sql, &[Param::from(id), Param::from(kind), opt(options.account_id)]).await?.into_iter().next() else { return Ok(None) };
    let object = to_object(&row);
    if object.deleted_at.is_some() && !options.deleted {
        return Ok(None);
    }
    Ok(Some(object))
}

pub async fn find_here(ctx: &Ctx, kind: &str, id: &str, lock: bool, deleted: bool) -> Result<Option<PlatformObject>, Error> {
    let found = find(db_of(ctx)?, kind, id, FindOptions { lock, deleted, account_id: None }).await?;
    let here = ctx.tenant.sub_account_id.as_deref();
    Ok(found.filter(|f| here.is_none() || f.sub_account_id.as_deref() == here))
}

pub const IN_LIVE_PLACE: &str = "o.sub_account_id IS NULL OR tenancy.sub_account_live(o.account_id, o.sub_account_id)";

pub async fn list(db: &Db, kind: &str, filter: &str, values: &[Param]) -> Result<Vec<PlatformObject>, Error> {
    let sql = format!(
        "SELECT {COLUMNS} FROM platform_objects o WHERE account_id = tenancy.account_id() AND kind = $1 AND deleted_at IS NULL AND ({filter})
     ORDER BY created_at, id"
    );
    let mut params = vec![Param::from(kind)];
    params.extend(values.iter().cloned());
    Ok(db.query(&sql, &params).await?.iter().map(to_object).collect())
}

pub async fn list_all(db: &Db, kind: &str) -> Result<Vec<PlatformObject>, Error> {
    list(db, kind, "true", &[]).await
}

pub struct Kinds(BTreeMap<String, Vec<PlatformObject>>);

impl Kinds {
    pub fn of(&self, kind: &str) -> Vec<PlatformObject> {
        self.0.get(kind).cloned().unwrap_or_default()
    }
}

pub async fn list_kinds(db: &Db, filters: &[(&str, &str)]) -> Result<Kinds, Error> {
    let kinds: Vec<&str> = filters.iter().map(|(kind, _)| *kind).collect();
    let cases: Vec<String> = filters.iter().enumerate().map(|(i, (_, filter))| format!("WHEN ${} THEN ({filter})", i + 2)).collect();
    let sql = format!(
        "SELECT {COLUMNS} FROM platform_objects o
      WHERE account_id = tenancy.account_id() AND kind = ANY ($1::text[]) AND deleted_at IS NULL
        AND CASE o.kind {} ELSE false END
      ORDER BY created_at, id",
        cases.join(" ")
    );
    let mut params = vec![Param::array(&kinds)];
    params.extend(kinds.iter().map(|k| Param::from(*k)));
    let mut by_kind: BTreeMap<String, Vec<PlatformObject>> = BTreeMap::new();
    for row in db.query(&sql, &params).await? {
        let object = to_object(&row);
        by_kind.entry(object.kind.clone()).or_default().push(object);
    }
    Ok(Kinds(by_kind))
}

const ROW_KEYS: [&str; 3] = ["subAccountId", "userId", "deletedAt"];
const ESCAPE: &str = "~";

pub fn snapshot(object: &PlatformObject) -> JsonObject {
    let mut out = Map::new();
    if let Value::Object(data) = &object.data {
        for (key, value) in data.iter().filter(|(key, _)| object.kind != INVITATION_KIND || *key != "sentBy") {
            let key = if ROW_KEYS.contains(&key.as_str()) || key.starts_with(ESCAPE) { format!("{ESCAPE}{key}") } else { key.clone() };
            out.insert(key, value.clone());
        }
    }
    let text = |v: &Option<String>| v.clone().map_or(Value::Null, Value::String);
    out.insert("subAccountId".into(), text(&object.sub_account_id));
    out.insert("userId".into(), text(&object.user_id));
    out.insert("deletedAt".into(), text(&object.deleted_at));
    out
}

pub struct NewObject {
    pub kind: &'static str,
    pub data: Value,
    pub sub_account_id: Option<Option<String>>,
    pub user_id: Option<String>,
    pub id: Option<String>,
}

impl NewObject {
    pub fn new(kind: &'static str, data: Value) -> Self {
        Self { kind, data, sub_account_id: None, user_id: None, id: None }
    }

    pub fn at(mut self, sub_account_id: Option<String>) -> Self {
        self.sub_account_id = Some(sub_account_id);
        self
    }

    pub fn account(self) -> Self {
        self.at(None)
    }

    pub fn of_user(mut self, user_id: impl Into<String>) -> Self {
        self.user_id = Some(user_id.into());
        self
    }

    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }
}

const CREDENTIAL_KINDS: [&str; 2] = ["key", "app"];
const INVITATION_KIND: &str = "invitation";
const GRANT_KIND: &str = "grant";
pub const USER_KINDS: [&str; 6] = ["preferences", "user-profile", "notification-choices", "sign-in", "menu-pins", "announcement-dismissals"];

struct Put<'a> {
    id: &'a str,
    kind: &'a str,
    sub_account_id: Option<&'a str>,
    user_id: Option<&'a str>,
    data: &'a Value,
    deleted: bool,
}

fn definer_writes(kind: &str, sub_account_id: Option<&str>, user_id: Option<&str>) -> bool {
    CREDENTIAL_KINDS.contains(&kind) || kind == INVITATION_KIND || kind == GRANT_KIND || (USER_KINDS.contains(&kind) && sub_account_id.is_none() && user_id.is_some())
}

pub fn by_definer(error: DbError, path: &str) -> Error {
    let message = capitalised(error.message());
    match error.code() {
        Some("42501") => forbidden(message, None).into(),
        Some("22023") => invalid(path, message).into(),
        _ => error.into(),
    }
}

async fn one_row(db: &Db, sql: &str, params: &[Param], path: &str) -> Result<Option<Row>, Error> {
    db.query(sql, params).await.map(|rows| rows.into_iter().next()).map_err(|error| by_definer(error, path))
}

async fn put_by_definer(db: &Db, input: &Put<'_>, remove: bool) -> Result<Option<Row>, Error> {
    let data = Param::json(input.data);
    if input.kind == INVITATION_KIND {
        return one_row(
            db,
            &format!("SELECT {COLUMNS} FROM platform_invitation_put($1, $2, $3::jsonb, $4, $5)"),
            &[Param::from(input.id), opt(input.sub_account_id), data, Param::from(input.deleted), Param::from(remove)],
            "id",
        )
        .await;
    }
    if input.kind == GRANT_KIND {
        return one_row(
            db,
            &format!("SELECT {COLUMNS} FROM platform_grant_put($1, $2, $3, $4::jsonb, $5, $6)"),
            &[Param::from(input.id), opt(input.sub_account_id), opt(input.user_id), data, Param::from(input.deleted), Param::from(remove)],
            "id",
        )
        .await;
    }
    if !CREDENTIAL_KINDS.contains(&input.kind) {
        return one_row(
            db,
            &format!("SELECT {COLUMNS} FROM platform_user_object_put($1, $2, $3, $4::jsonb, $5, $6)"),
            &[Param::from(input.id), Param::from(input.kind), opt(input.user_id), data, Param::from(input.deleted), Param::from(remove)],
            "id",
        )
        .await;
    }
    one_row(
        db,
        &format!("SELECT {COLUMNS} FROM platform_credential_put($1, $2, $3, $4, $5::jsonb, $6, $7)"),
        &[Param::from(input.id), Param::from(input.kind), opt(input.sub_account_id), opt(input.user_id), data, Param::from(input.deleted), Param::from(remove)],
        "id",
    )
    .await
}

async fn put_generic(db: &Db, input: &Put<'_>, mode: &str) -> Result<Option<Row>, Error> {
    one_row(
        db,
        &format!("SELECT {COLUMNS} FROM platform_object_put($1, $2, $3, $4, $5::jsonb, $6, $7)"),
        &[Param::from(input.id), Param::from(input.kind), opt(input.sub_account_id), opt(input.user_id), Param::json(input.data), Param::from(input.deleted), Param::from(mode)],
        "id",
    )
    .await
}

fn made_of(row: Option<Row>, what: &str) -> Result<PlatformObject, Error> {
    row.as_ref().map(to_object).ok_or_else(|| Error::other(format!("{what} returned no row.")))
}

fn line(object: &PlatformObject, before: Option<&PlatformObject>, sub_account_id: Option<String>) -> ChangeLine {
    ChangeLine {
        sub_account: LinePlace::of(sub_account_id),
        ..ChangeLine::new(line_kind(&object.kind), object.id.clone(), before.map(snapshot), Some(snapshot(object)), before.map(|b| b.version), object.version)
    }
}

pub async fn create(ctx: &Ctx, input: NewObject) -> Result<PlatformObject, Error> {
    let db = db_of(ctx)?;
    let id = input.id.unwrap_or_else(uuidv7);
    let sub_account_id = match input.sub_account_id {
        None => ctx.tenant.sub_account_id.clone(),
        Some(given) => given,
    };
    let put = Put { id: &id, kind: input.kind, sub_account_id: sub_account_id.as_deref(), user_id: input.user_id.as_deref(), data: &input.data, deleted: false };
    let row = if definer_writes(input.kind, put.sub_account_id, put.user_id) { put_by_definer(db, &put, false).await? } else { put_generic(db, &put, "put").await? };
    let made = made_of(row, "platform_object_put")?;
    ctx.activity.change(line(&made, None, made.sub_account_id.clone()));
    Ok(made)
}

pub async fn invite_operator(ctx: &Ctx, email: &str, link_hash: &str) -> Result<PlatformObject, Error> {
    let row = one_row(
        db_of(ctx)?,
        &format!("SELECT {COLUMNS} FROM platform_operator_invite($1, $2, $3)"),
        &[Param::from(uuidv7()), Param::from(email), Param::from(link_hash)],
        "email",
    )
    .await?;
    let made = made_of(row, "platform_operator_invite")?;
    ctx.activity.change(line(&made, None, None));
    Ok(made)
}

pub async fn save(ctx: &Ctx, before: &PlatformObject, data: Value) -> Result<PlatformObject, Error> {
    save_as(ctx, before, data, None).await
}

pub async fn save_as(ctx: &Ctx, before: &PlatformObject, data: Value, deleted: Option<bool>) -> Result<PlatformObject, Error> {
    let deleted = deleted.unwrap_or(before.deleted_at.is_some());
    if same(&data, &before.data) && deleted == before.deleted_at.is_some() {
        return Ok(before.clone());
    }
    let db = db_of(ctx)?;
    let put = Put { id: &before.id, kind: &before.kind, sub_account_id: before.sub_account_id.as_deref(), user_id: before.user_id.as_deref(), data: &data, deleted };
    let row = if definer_writes(&before.kind, put.sub_account_id, put.user_id) { put_by_definer(db, &put, false).await? } else { put_generic(db, &put, "put").await? };
    Ok(log_saved(ctx, before, made_of(row, "platform_object_put")?))
}

pub async fn keep_progress(ctx: &Ctx, before: &PlatformObject, data: Value) -> Result<PlatformObject, Error> {
    let put = Put { id: &before.id, kind: &before.kind, sub_account_id: before.sub_account_id.as_deref(), user_id: before.user_id.as_deref(), data: &data, deleted: false };
    let after = made_of(put_generic(db_of(ctx)?, &put, "put").await?, "platform_object_put")?;
    let far = |object: &PlatformObject| Some(Map::from_iter([("step".to_owned(), object.get("step").cloned().unwrap_or(Value::Null))]));
    ctx.activity.change(ChangeLine { before: far(before), after: far(&after), ..line(&after, Some(before), after.sub_account_id.clone()) });
    Ok(after)
}

pub async fn delete_on_migrator(ctx: &Ctx, migrator: &Db, kind: &str, filter: &str, values: &[Param]) -> Result<usize, Error> {
    let account_id = ctx.tenant.account_id.as_str();
    let mut params = vec![Param::from(account_id), Param::from(kind)];
    params.extend(values.iter().cloned());
    let found = migrator
        .query(&format!("SELECT {COLUMNS} FROM platform_objects o WHERE o.account_id = $1 AND o.kind = $2 AND o.deleted_at IS NULL AND ({filter})"), &params)
        .await?;
    for row in &found {
        let before = to_object(row);
        let gone = migrator
            .query(
                &format!("UPDATE platform_objects SET deleted_at = now(), version = version + 1, updated_at = now() WHERE account_id = $1 AND id = $2 AND deleted_at IS NULL RETURNING {COLUMNS}"),
                &[Param::from(account_id), Param::from(before.id.as_str())],
            )
            .await?;
        if let Some(gone) = gone.first() {
            log_saved(ctx, &before, to_object(gone));
        }
    }
    Ok(found.len())
}

pub async fn save_scheduled_provider_health(ctx: &Ctx, before: &PlatformObject, status: &str, problem: Option<&str>) -> Result<PlatformObject, Error> {
    let row = db_of(ctx)?
        .query(&format!("SELECT {COLUMNS} FROM platform_own_provider_report($1, $2, $3)"), &[Param::from(before.id.as_str()), Param::from(status), opt(problem)])
        .await?
        .into_iter()
        .next();
    let Some(row) = row else { return Err(not_found().into()) };
    Ok(log_saved(ctx, before, to_object(&row)))
}

pub fn log_saved(ctx: &Ctx, before: &PlatformObject, after: PlatformObject) -> PlatformObject {
    let mut entry = line(&after, Some(before), after.sub_account_id.clone());
    entry.record_kind = line_kind(&before.kind);
    entry.record_id = before.id.clone();
    ctx.activity.change(entry);
    after
}

pub async fn decide_operator_access(ctx: &Ctx, before: &PlatformObject, status: &str) -> Result<PlatformObject, Error> {
    let row = one_row(
        db_of(ctx)?,
        &format!("SELECT {COLUMNS} FROM platform_operator_access_decide($1, $2)"),
        &[Param::from(before.id.as_str()), Param::from(status)],
        "id",
    )
    .await?;
    let after = made_of(row, "platform_operator_access_decide")?;
    Ok(if after.version == before.version { after } else { log_saved(ctx, before, after) })
}

async fn company_sign_in(ctx: &Ctx, before: &PlatformObject, call: &str, value: Param) -> Result<PlatformObject, Error> {
    let row = one_row(db_of(ctx)?, &format!("SELECT {COLUMNS} FROM {call}($1, $2)"), &[Param::from(before.id.as_str()), value], "id").await?;
    let Some(row) = row else { return Err(not_found().into()) };
    Ok(log_saved(ctx, before, to_object(&row)))
}

pub async fn decide_company_sign_in(ctx: &Ctx, before: &PlatformObject, disconnect: bool) -> Result<PlatformObject, Error> {
    company_sign_in(ctx, before, "platform_company_sign_in_decide", Param::from(disconnect)).await
}

pub async fn prove_company_sign_in(ctx: &Ctx, before: &PlatformObject, domains: &[String]) -> Result<PlatformObject, Error> {
    company_sign_in(ctx, before, "platform_company_sign_in_proven", Param::array(domains)).await
}

pub async fn accept_owner_invitation(ctx: &Ctx, before: &PlatformObject, subject: &str, name: Option<&str>) -> Result<PlatformObject, Error> {
    let row = one_row(
        db_of(ctx)?,
        &format!("SELECT {COLUMNS} FROM platform_owner_accept($1, $2, $3)"),
        &[Param::from(before.id.as_str()), Param::from(subject), opt(name)],
        "id",
    )
    .await?;
    Ok(log_saved(ctx, before, made_of(row, "platform_owner_accept")?))
}

pub fn invitation_error(error: DbError) -> Error {
    match error.code() {
        Some("P0002") | Some("42501") => not_found().into(),
        Some("22023") => invalid("token", capitalised(error.message())).into(),
        _ => error.into(),
    }
}

pub async fn accept_invitation(ctx: &Ctx, before: &PlatformObject, secret: &str, subject: &str) -> Result<PlatformObject, Error> {
    let found = db_of(ctx)?
        .query(&format!("SELECT {COLUMNS} FROM platform_invitation_accept($1, $2, $3)"), &[Param::from(before.id.as_str()), Param::from(secret), Param::from(subject)])
        .await
        .map_err(invitation_error)?;
    let after = made_of(found.into_iter().next(), "platform_invitation_accept")?;
    let mut entry = line(&after, Some(before), None);
    entry.record_kind = line_kind(&before.kind);
    entry.record_id = before.id.clone();
    ctx.activity.change(entry);
    Ok(after)
}

pub async fn check_invitation(ctx: &Ctx, before: &PlatformObject, secret: &str) -> Result<(), Error> {
    db_of(ctx)?
        .query("SELECT id FROM platform_invitation_check($1, $2)", &[Param::from(before.id.as_str()), Param::from(secret)])
        .await
        .map_err(invitation_error)?;
    Ok(())
}

fn owner_of_state(state: &Value) -> Option<String> {
    state.get("userId").and_then(Value::as_str).map(str::to_owned)
}

fn data_of(state: &Map<String, Value>) -> Value {
    let mut out = Map::new();
    for (key, value) in state {
        if ROW_KEYS.contains(&key.as_str()) {
            continue;
        }
        let key = key.strip_prefix(ESCAPE).map_or_else(|| key.clone(), str::to_owned);
        out.insert(key, value.clone());
    }
    Value::Object(out)
}

pub struct ObjectUndo {
    kind: String,
}

#[async_trait]
impl RecordUndoTarget for ObjectUndo {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        let found = db.query("SELECT version FROM platform_objects WHERE account_id = $1 AND id = $2 FOR UPDATE", &[Param::from(place.account_id.as_str()), Param::from(record_id)]).await?;
        Ok(Some(found.first().and_then(|r| r.i64("version")).unwrap_or(0)))
    }

    fn account(&self) -> Option<(String, RoleAction)> {
        Some(("settings".to_owned(), RoleAction::ManageSettings))
    }

    fn owner_of(&self, state: &Value) -> Option<Option<String>> {
        USER_KINDS.contains(&self.kind.as_str()).then(|| owner_of_state(state))
    }

    async fn may_undo(&self, ctx: &Ctx, _place: &Place, record_id: &str) -> Result<(), Error> {
        if self.kind == SIGN_IN {
            let found = find(db_of(ctx)?, SIGN_IN, record_id, FindOptions { deleted: true, ..FindOptions::default() }).await?;
            if found.is_some_and(|f| f.text("what") == Some("sso")) && !holds_owner_role(db_of(ctx)?, &ctx.tenant, None).await? {
                return Err(forbidden("Only an Owner may do this.", None).into());
            }
        }
        if self.kind == GRANT_KIND { may_undo_grant(ctx, record_id).await } else { Ok(()) }
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let kind = self.kind.as_str();
        if let Some(ctx) = ctx.filter(|_| kind == SCRIPT) {
            may_put_back(ctx, record_id, state).await?;
        }
        let account = Some(place.account_id.as_str());
        let restored = |row: Option<Row>| Restored { version: row.and_then(|r| r.i64("version")).unwrap_or(0), ..Restored::default() };
        let Value::Object(s) = state else {
            if kind == INVITATION_KIND {
                let Some(found) = find(db, kind, record_id, FindOptions { lock: false, deleted: true, account_id: account }).await? else { return Ok(Restored::default()) };
                let put = Put { id: record_id, kind, sub_account_id: found.sub_account_id.as_deref(), user_id: None, data: &found.data, deleted: true };
                return Ok(restored(put_by_definer(db, &put, false).await?));
            }
            let owned = if USER_KINDS.contains(&kind) {
                db.query("SELECT sub_account_id, user_id FROM platform_objects WHERE account_id = $1 AND id = $2", &[Param::from(place.account_id.as_str()), Param::from(record_id)])
                    .await?
                    .into_iter()
                    .next()
            } else {
                None
            };
            let owned_user = owned.as_ref().and_then(|r| r.str("user_id"));
            let by_definer = CREDENTIAL_KINDS.contains(&kind)
                || kind == GRANT_KIND
                || owned.as_ref().is_some_and(|r| definer_writes(kind, r.str("sub_account_id").as_deref(), r.str("user_id").as_deref()));
            let empty = json!({});
            let put = Put { id: record_id, kind, sub_account_id: None, user_id: owned_user.as_deref(), data: &empty, deleted: false };
            if by_definer {
                put_by_definer(db, &put, true).await?;
            } else {
                put_generic(db, &Put { user_id: None, ..put }, "remove").await?;
            }
            return Ok(Restored::default());
        };
        let sub_account_id = s.get("subAccountId").and_then(Value::as_str);
        let user_id = s.get("userId").and_then(Value::as_str);
        let data = data_of(s);
        let deleted = s.get("deletedAt").is_some_and(Value::is_string);
        let put = Put { id: record_id, kind, sub_account_id, user_id, data: &data, deleted };
        if definer_writes(kind, sub_account_id, user_id) {
            return Ok(restored(put_by_definer(db, &put, false).await?));
        }
        Ok(restored(put_generic(db, &put, "put").await?))
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        if self.kind != INVITATION_KIND {
            return Ok(());
        }
        for item in items {
            let found = db_of(ctx)?
                .query(
                    "SELECT data FROM platform_objects WHERE account_id = $1 AND id = $2 AND kind = 'invitation' AND deleted_at IS NULL",
                    &[Param::from(place.account_id.as_str()), Param::from(item.record_id.as_str())],
                )
                .await?;
            let Some(data) = found.first().map(|r| r.value("data")) else { continue };
            if data.get("status").and_then(Value::as_str) != Some("waiting") || data.get("operator") == Some(&Value::Bool(true)) || data.get("linkHash").is_some_and(Value::is_string) {
                continue;
            }
            let text = |key: &str| data.get(key).filter(|v| v.is_string()).cloned().unwrap_or(Value::Null);
            let mut event = Map::new();
            event.insert("invitationId".into(), json!(item.record_id));
            event.insert("email".into(), text("email"));
            event.insert("brandId".into(), text("brandId"));
            event.insert("host".into(), request_host(ctx).await?.map_or(Value::Null, Value::String));
            ctx.activity.event(BusinessEventInput::new("users.invited", event));
        }
        Ok(())
    }
}

pub fn object_undo_target(kind: &str) -> Arc<dyn RecordUndoTarget> {
    Arc::new(ObjectUndo { kind: kind.to_owned() })
}

pub fn undo_targets_for(kinds: &[String]) -> Vec<(String, Arc<dyn RecordUndoTarget>)> {
    kinds.iter().map(|kind| (line_kind(kind), object_undo_target(kind))).collect()
}

pub(crate) fn opt(value: Option<&str>) -> Param {
    value.map_or(Param::Null, Param::from)
}
