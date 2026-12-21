// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashSet};
use std::future::Future;
use std::sync::{LazyLock, Mutex};

use async_trait::async_trait;
use indexmap::{IndexMap, IndexSet};
use madops_base_core::context::{BusinessEventInput, ChangeLine, Ctx};
use madops_base_core::db::{Db, Param};
use madops_base_core::error::{Error, ErrorCode, ToolError};
use madops_base_core::json::{JsonObject, same_value};
use madops_base_core::tool::RoleAction;
use madops_base_core::visibility::RecordVisibility;
use madops_base_core::words::right_in_words;
use serde_json::{Map, Value, json};

use crate::access::{require_staff, user_in_sub_account};
use crate::fields::{FieldDef, LoadFields, StoredFields, load_fields, reindex};
use crate::hooks::{OwnerChange, TrashMove, can_see, collect_visible_kind, owner_followers, owner_partners, trash_followers};
use crate::kinds::{built_in, standard_values};
use crate::util::{Place, db_of, forbidden, iso, json_object, not_found, rows, text};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SharedState {
    pub owner_id: Option<String>,
    pub follower_ids: Vec<String>,
    pub tag_ids: Vec<String>,
    pub fields: JsonObject,
    pub deleted_at: Option<String>,
}

impl SharedState {
    pub fn to_json(&self) -> Value {
        json!({
            "ownerId": self.owner_id,
            "followerIds": self.follower_ids,
            "tagIds": self.tag_ids,
            "fields": Value::Object(self.fields.clone()),
            "deletedAt": self.deleted_at,
        })
    }

    pub fn from_json(value: &Value) -> Self {
        let strings = |key: &str| value.get(key).and_then(Value::as_array).map_or_else(Vec::new, |a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect());
        Self {
            owner_id: value.get("ownerId").and_then(Value::as_str).map(str::to_owned),
            follower_ids: strings("followerIds"),
            tag_ids: strings("tagIds"),
            fields: json_object(value.get("fields").unwrap_or(&Value::Null)),
            deleted_at: value.get("deletedAt").and_then(Value::as_str).map(str::to_owned),
        }
    }
}

pub fn is_state_snapshot(value: &Value) -> bool {
    value.get("sharedState") == Some(&Value::Bool(true))
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RecordInfo {
    pub id: String,
    pub kind: String,
    pub created_at: String,
    pub version: i64,
    pub owner_id: Option<String>,
    pub follower_ids: Vec<String>,
    pub tag_ids: Vec<String>,
    pub fields: JsonObject,
    pub deleted_at: Option<String>,
}

impl RecordInfo {
    pub fn shared(&self) -> SharedState {
        SharedState { owner_id: self.owner_id.clone(), follower_ids: self.follower_ids.clone(), tag_ids: self.tag_ids.clone(), fields: self.fields.clone(), deleted_at: self.deleted_at.clone() }
    }
}

const STATE_COLUMNS: &str = "r.id AS record_id, r.kind, r.created_at, r.deleted_at, s.owner_id, s.fields, r.version,
            ARRAY(SELECT f.user_id::text FROM record_followers f
                  WHERE f.sub_account_id = r.sub_account_id AND f.account_id = r.account_id AND f.record_id = r.id ORDER BY f.user_id) AS follower_ids,
            ARRAY(SELECT t.tag_id::text FROM record_tags t
                  WHERE t.sub_account_id = r.sub_account_id AND t.account_id = r.account_id AND t.record_id = r.id ORDER BY t.tag_id) AS tag_ids";
const STATE_FROM: &str = "FROM records r
     LEFT JOIN record_state s ON s.sub_account_id = r.sub_account_id AND s.account_id = r.account_id AND s.record_id = r.id";
const STATE_FILTER: &str = "r.sub_account_id = $1 AND r.account_id = $2 AND r.id";
const IDS: &str = "= ANY ($3::uuid[])";

fn strings(value: &Value) -> Vec<String> {
    value.as_array().map_or_else(Vec::new, |a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
}

fn number(value: &Value) -> i64 {
    match value {
        Value::String(s) => s.parse::<f64>().map_or(0, |n| n as i64),
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)).unwrap_or(0),
        _ => 0,
    }
}

pub fn record_info(row: &Value) -> RecordInfo {
    let get = |key: &str| row.get(key).cloned().unwrap_or(Value::Null);
    RecordInfo {
        id: get("record_id").as_str().unwrap_or("").to_owned(),
        kind: get("kind").as_str().unwrap_or("").to_owned(),
        created_at: iso(&get("created_at")).unwrap_or_default(),
        deleted_at: iso(&get("deleted_at")),
        owner_id: get("owner_id").as_str().map(str::to_owned),
        follower_ids: strings(&get("follower_ids")),
        tag_ids: strings(&get("tag_ids")),
        fields: json_object(&get("fields")),
        version: number(&get("version")),
    }
}

fn unique(ids: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for id in ids {
        if seen.insert(id) {
            out.push(id.clone());
        }
    }
    out
}

pub struct LoadedRecord<T> {
    pub record: RecordInfo,
    pub row: T,
}

pub struct ReadRecords<T> {
    pub ids: Vec<String>,
    pub records: IndexMap<String, RecordInfo>,
    pub rows: IndexMap<String, T>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct VisibleOptions {
    pub lock: bool,
    pub trash: bool,
}

pub struct RecordTable<T> {
    pub table: &'static str,
    pub columns: fn() -> String,
    pub convert: fn(&Value) -> T,
}

impl<T: Clone> RecordTable<T> {
    fn select(&self, predicate: &str) -> String {
        format!("SELECT {} FROM {} tt WHERE sub_account_id = $1 AND account_id = $2 AND id {predicate}", (self.columns)(), self.table)
    }

    pub async fn load(&self, db: &Db, place: &Place, ids: &[String], lock: bool) -> Result<IndexMap<String, T>, Error> {
        let mut out = IndexMap::new();
        if ids.is_empty() {
            return Ok(out);
        }
        let sql = format!("{} ORDER BY id {}", self.select(IDS), if lock { "FOR UPDATE OF tt" } else { "" });
        let found = rows(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), Param::array(&unique(ids))]).await?;
        for row in found {
            let row = row.to_json();
            out.insert(row.get("id").and_then(Value::as_str).unwrap_or("").to_owned(), (self.convert)(&row));
        }
        Ok(out)
    }

    pub fn read_loaded(&self, record: RecordInfo, row_id: &str, row: T) -> Result<ReadRecords<T>, Error> {
        if record.id != row_id {
            return Err(Error::other("The row belongs to a different record"));
        }
        let mut records = IndexMap::new();
        let mut typed = IndexMap::new();
        let ids = vec![record.id.clone()];
        records.insert(record.id.clone(), record);
        typed.insert(row_id.to_owned(), row);
        Ok(ReadRecords { ids, records, rows: typed })
    }

    pub async fn read(&self, db: &Db, place: &Place, source: &[String]) -> Result<ReadRecords<T>, Error> {
        let mut records = IndexMap::new();
        let mut typed = IndexMap::new();
        if !source.is_empty() {
            let single = source.len() == 1;
            let predicate = if single { "= $3::uuid" } else { IDS };
            let sql = format!(
                "SELECT {STATE_COLUMNS}, detail.* {STATE_FROM}
         LEFT JOIN ({}) detail ON detail.id = r.id
         WHERE {STATE_FILTER} {predicate}",
                self.select(predicate)
            );
            let third = if single { text(&source[0]) } else { Param::array(&unique(source)) };
            let found = rows(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), third]).await?;
            for row in found {
                let row = row.to_json();
                let info = record_info(&row);
                let id = row.get("id").and_then(Value::as_str).map(str::to_owned);
                records.insert(info.id.clone(), info);
                if let Some(id) = id {
                    typed.insert(id, (self.convert)(&row));
                }
            }
        }
        Ok(ReadRecords { ids: source.to_vec(), records, rows: typed })
    }

    pub async fn visible(&self, ctx: &Ctx, place: &Place, id: &str, kind: &str, options: VisibleOptions) -> Result<LoadedRecord<T>, Error> {
        let db = db_of(ctx)?;
        let loaded = if options.lock { None } else { Some(self.read(db, place, &[id.to_owned()]).await?) };
        let record = match &loaded {
            Some(loaded) => check_visible(ctx, place, id, loaded.records.get(id).cloned(), options.trash).await?,
            None => visible_record(ctx, place, id, options).await?,
        };
        if record.kind != kind {
            return Err(not_found().into());
        }
        let row = match loaded {
            Some(loaded) => loaded.rows.get(id).cloned(),
            None => self.load(db, place, &[id.to_owned()], true).await?.get(id).cloned(),
        };
        let Some(row) = row else { return Err(not_found().into()) };
        Ok(LoadedRecord { record, row })
    }

    pub async fn insert(&self, db: &Db, statement: &str, params: &[Param]) -> Result<Vec<RecordInfo>, Error> {
        let sql = format!(
            "WITH typed AS (
         INSERT INTO {} {statement}
         RETURNING sub_account_id, account_id, kind, id
       ), added AS (
         INSERT INTO records (sub_account_id, account_id, kind, id)
         SELECT sub_account_id, account_id, kind, id FROM typed
         RETURNING sub_account_id, account_id, kind, id, created_at, version
       ), initial AS (
         INSERT INTO record_state (sub_account_id, account_id, record_id, kind)
         SELECT sub_account_id, account_id, id, kind FROM added
       )
       SELECT id AS record_id, kind, created_at, version FROM added",
            self.table
        );
        let made = rows(db, &sql, params).await?;
        Ok(made.iter().map(|row| record_info(&row.to_json())).collect())
    }
}

pub async fn trashed_among(db: &Db, place: &Place, ids: &[String]) -> Result<IndexSet<String>, Error> {
    if ids.is_empty() {
        return Ok(IndexSet::new());
    }
    let found = rows(
        db,
        "SELECT id FROM records WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND deleted_at IS NOT NULL",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(&unique(ids))],
    )
    .await?;
    Ok(found.iter().map(|r| r.string("id")).collect())
}

pub async fn assignment_visibility(ctx: &Ctx, db: &Db, place: &Place, ids: &[String]) -> Result<IndexMap<String, bool>, Error> {
    let mut out = IndexMap::new();
    let unique = unique(ids);
    if unique.is_empty() {
        return Ok(out);
    }
    let params = [text(&place.sub_account_id), text(&place.account_id), Param::array(&unique)];
    let viewer = ctx.visibility.viewer_id.clone();
    if !ctx.visibility.only_assigned || viewer.is_none() {
        let found = rows(db, &format!("SELECT r.id FROM records r WHERE {STATE_FILTER} {IDS}"), &params).await?;
        for row in found {
            let id = row.string("id");
            let sees = can_see(ctx, Some(&id), None, &[]);
            out.insert(id, sees);
        }
        return Ok(out);
    }
    let mut all = params.to_vec();
    all.push(text(viewer.unwrap_or_default()));
    let found = rows(
        db,
        &format!(
            "SELECT r.id, s.owner_id, f.user_id
       {STATE_FROM} AND s.record_id {IDS}
       LEFT JOIN record_followers f ON f.sub_account_id = r.sub_account_id AND f.account_id = r.account_id
         AND f.record_id = r.id AND f.user_id = $4::uuid AND f.record_id {IDS}
      WHERE {STATE_FILTER} {IDS}"
        ),
        &all,
    )
    .await?;
    for row in found {
        let id = row.string("id");
        let followers: Vec<String> = row.str("user_id").filter(|u| !u.is_empty()).into_iter().collect();
        let sees = can_see(ctx, Some(&id), row.str("owner_id").as_deref(), &followers);
        out.insert(id, sees);
    }
    Ok(out)
}

pub async fn find_records(db: &Db, place: &Place, ids: &[String], lock: bool) -> Result<IndexMap<String, RecordInfo>, Error> {
    let unique = unique(ids);
    let mut out = IndexMap::new();
    if unique.is_empty() {
        return Ok(out);
    }
    if lock {
        lock_records(db, place, &unique).await?;
        db.query(
            "INSERT INTO record_state (sub_account_id, account_id, record_id, kind)
       SELECT r.sub_account_id, r.account_id, r.id, r.kind FROM records r
       WHERE r.sub_account_id = $1 AND r.account_id = $2 AND r.id = ANY ($3::uuid[])
       ON CONFLICT DO NOTHING",
            &[text(&place.sub_account_id), text(&place.account_id), Param::array(&unique)],
        )
        .await?;
    }
    let found = rows(
        db,
        &format!(
            "SELECT item.* FROM unnest($3::uuid[]) AS wanted(id)
       CROSS JOIN LATERAL (
         SELECT {STATE_COLUMNS} {STATE_FROM} WHERE {STATE_FILTER} = wanted.id LIMIT 1
       ) item"
        ),
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(&unique)],
    )
    .await?;
    for row in found {
        let info = record_info(&row.to_json());
        out.insert(info.id.clone(), info);
    }
    Ok(out)
}

pub async fn lock_records(db: &Db, place: &Place, ids: &[String]) -> Result<IndexMap<String, i64>, Error> {
    let mut out = IndexMap::new();
    if ids.is_empty() {
        return Ok(out);
    }
    let locked = rows(
        db,
        "SELECT id, version FROM records WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) ORDER BY id FOR NO KEY UPDATE",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(&unique(ids))],
    )
    .await?;
    for row in locked {
        out.insert(row.string("id"), number(&row.value("version")));
    }
    Ok(out)
}

pub async fn hold_records(db: &Db, place: &Place, ids: &[String]) -> Result<(), Error> {
    if ids.is_empty() {
        return Ok(());
    }
    db.query(
        "SELECT id FROM records WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) ORDER BY id FOR SHARE",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(&unique(ids))],
    )
    .await?;
    Ok(())
}

pub async fn lock_owner_change(db: &Db, place: &Place, ids: &[String]) -> Result<(), Error> {
    if ids.is_empty() {
        return Ok(());
    }
    let mut all = ids.to_vec();
    all.extend(owner_partners_of(db, place, ids).await?);
    lock_records(db, place, &all).await?;
    Ok(())
}

pub async fn owner_partners_of(db: &Db, place: &Place, ids: &[String]) -> Result<IndexSet<String>, Error> {
    let mut out = IndexSet::new();
    if ids.is_empty() {
        return Ok(out);
    }
    for hook in owner_partners() {
        out.extend(hook(db.clone(), place.clone(), ids.to_vec()).await?);
    }
    Ok(out)
}

pub async fn take_records(db: &Db, place: &Place, ids: &[String], changes: &[String]) -> Result<(), Error> {
    let unique = unique(ids);
    if unique.is_empty() {
        return Ok(());
    }
    let kinds = find_records(db, place, &unique, false).await?;
    let of_kind = |kind: &str| -> Vec<String> { unique.iter().filter(|id| kinds.get(*id).is_some_and(|r| r.kind == kind)).cloned().collect() };
    let companies = of_kind("company");
    let contacts = of_kind("contact");
    let opportunities = of_kind("opportunity");
    let their_contacts: Vec<String> = standard_values(db, place, "opportunity", &opportunities, &["contactId".to_owned()], true)
        .await?
        .values()
        .filter_map(|v| v.get("contactId").and_then(Value::as_str).map(str::to_owned))
        .collect();
    let mut partner_ask: Vec<String> = contacts.clone();
    partner_ask.extend(their_contacts);
    let partners = owner_partners_of(db, place, &unique_vec(partner_ask)).await?;
    let is_company: HashSet<&String> = companies.iter().collect();
    let is_contact: HashSet<&String> = contacts.iter().collect();
    let changed: HashSet<&String> = changes.iter().collect();
    let with_contacts: Vec<String> = unique.iter().filter(|id| is_contact.contains(id) || (partners.contains(*id) && !is_company.contains(id))).cloned().collect();
    let is_with: HashSet<&String> = with_contacts.iter().collect();
    let rest: Vec<String> = unique.iter().filter(|id| !is_company.contains(id) && !is_with.contains(id)).cloned().collect();
    for step in [&companies, &with_contacts, &rest] {
        if step.iter().any(|id| changed.contains(id)) {
            lock_records(db, place, step).await?;
        } else {
            hold_records(db, place, step).await?;
        }
    }
    Ok(())
}

fn unique_vec(ids: Vec<String>) -> Vec<String> {
    unique(&ids)
}

pub enum Taken<T> {
    Done(T),
    MovedSince,
}

pub async fn take_again<T, F, Fut>(db: &Db, busy: &str, mut take: F, tries: Option<usize>) -> Result<T, Error>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<Taken<T>, Error>>,
{
    for _ in 0..tries.unwrap_or(4) {
        db.query("SAVEPOINT take_again", &[]).await?;
        match take().await? {
            Taken::Done(taken) => {
                db.query("RELEASE SAVEPOINT take_again", &[]).await?;
                return Ok(taken);
            }
            Taken::MovedSince => {
                db.query("ROLLBACK TO SAVEPOINT take_again", &[]).await?;
                db.query("RELEASE SAVEPOINT take_again", &[]).await?;
            }
        }
    }
    let mut error = ToolError::new(ErrorCode::OperationInProgress, busy);
    error.retry_after_seconds = Some(1);
    Err(error.into())
}

pub async fn bump_versions(db: &Db, place: &Place, ids: &[String]) -> Result<IndexMap<String, i64>, Error> {
    let mut out = IndexMap::new();
    if ids.is_empty() {
        return Ok(out);
    }
    let bumped = rows(
        db,
        "UPDATE records SET version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) RETURNING id, version",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(&unique(ids))],
    )
    .await?;
    for row in bumped {
        out.insert(row.string("id"), number(&row.value("version")));
    }
    Ok(out)
}

#[derive(Clone, Debug, PartialEq)]
pub struct UndoPlace {
    pub sub_account_id: Option<String>,
    pub account_id: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Put {
    pub before: Option<JsonObject>,
    pub after: Option<JsonObject>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Restored {
    pub version: i64,
    pub also_changed: Option<Vec<ChangeLine>>,
    pub put: Option<Put>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RestoredMany {
    pub version: i64,
    pub put: Option<Put>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct UndoItem {
    pub record_id: String,
    pub state: Value,
    pub was: Option<Value>,
}

pub type AfterProvider = Box<dyn FnOnce() -> madops_base_core::tool::BoxFuture<Result<(), Error>> + Send>;

#[async_trait]
pub trait RecordUndoTarget: Send + Sync {
    fn includes(&self) -> Vec<String> {
        Vec::new()
    }
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error>;
    fn history_kinds(&self) -> Option<Vec<String>> {
        None
    }
    fn judges_itself(&self) -> bool {
        false
    }
    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, was: Option<&Value>, ctx: Option<&Ctx>) -> Result<Restored, Error>;
    async fn provider(&self, _db: &Db, _place: &Place, _record_id: &str, _state: &Value, _ctx: Option<&Ctx>) -> Result<Option<AfterProvider>, Error> {
        Ok(None)
    }
    async fn describe(&self, _db: &Db, _place: &Place, _record_id: &str, _visibility: &RecordVisibility) -> Result<Option<String>, Error> {
        Ok(None)
    }
    fn account(&self) -> Option<(String, RoleAction)> {
        None
    }
    fn owner_of(&self, _state: &Value) -> Option<Option<String>> {
        None
    }
    fn after(&self) -> Vec<String> {
        Vec::new()
    }
    fn right(&self) -> Option<(String, RoleAction)> {
        None
    }
    fn owner(&self) -> bool {
        false
    }
    async fn may_undo(&self, _ctx: &Ctx, _place: &Place, _record_id: &str) -> Result<(), Error> {
        Ok(())
    }
    async fn after_undo(&self, _ctx: &Ctx, _place: &Place, _items: &[UndoItem]) -> Result<(), Error> {
        Ok(())
    }
    async fn lock_versions(&self, _db: &Db, _place: &Place, _record_ids: &[String]) -> Result<Option<IndexMap<String, i64>>, Error> {
        Ok(None)
    }
    async fn restore_many(&self, _db: &Db, _place: &Place, _items: &[UndoItem]) -> Result<Option<IndexMap<String, RestoredMany>>, Error> {
        Ok(None)
    }
    fn has_provider(&self) -> bool {
        false
    }
    fn can_lock_many(&self) -> bool {
        false
    }
    fn can_restore_many(&self) -> bool {
        false
    }
}

pub async fn visible_record(ctx: &Ctx, place: &Place, id: &str, options: VisibleOptions) -> Result<RecordInfo, Error> {
    let record = find_records(db_of(ctx)?, place, &[id.to_owned()], options.lock).await?.get(id).cloned();
    check_visible(ctx, place, id, record, options.trash).await
}

async fn check_visible(ctx: &Ctx, place: &Place, id: &str, record: Option<RecordInfo>, trash: bool) -> Result<RecordInfo, Error> {
    let Some(record) = record.filter(|r| r.deleted_at.is_none() || trash) else { return Err(not_found().into()) };
    let mut seen = IndexSet::new();
    let hidden = collect_visible_kind(ctx, place, &record.kind.clone(), std::slice::from_ref(&record), &mut seen).await?;
    if let Some(hidden) = hidden {
        return Err(forbidden(format!("Your Role does not allow you to {}.", right_in_words(&hidden, "view")), None).into());
    }
    if !seen.contains(id) {
        return Err(not_found().into());
    }
    Ok(record)
}

fn sorted16(mut list: Vec<String>) -> Vec<String> {
    list.sort_by(|a, b| madops_base_shared::js::cmp16(a, b));
    list
}

pub fn state_of(record: &SharedState) -> SharedState {
    SharedState {
        owner_id: record.owner_id.clone(),
        follower_ids: sorted16(record.follower_ids.clone()),
        tag_ids: sorted16(record.tag_ids.clone()),
        fields: record.fields.clone(),
        deleted_at: record.deleted_at.clone(),
    }
}

pub fn snapshot(state: &SharedState) -> JsonObject {
    let mut out = Map::new();
    out.insert("sharedState".into(), Value::Bool(true));
    if let Value::Object(rest) = state_of(state).to_json() {
        out.extend(rest);
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
pub struct StateChange {
    pub record: RecordInfo,
    pub next: SharedState,
}

pub type DefsOf<'a> = &'a (dyn Fn(String) -> madops_base_core::tool::BoxFuture<Result<Vec<FieldDef>, Error>> + Send + Sync);

async fn check_team_members(db: &Db, place: &Place, changes: &[StateChange], defs_of: DefsOf<'_>) -> Result<(), Error> {
    let mut by_kind: IndexMap<String, Vec<FieldDef>> = IndexMap::new();
    let mut verified: HashSet<String> = HashSet::new();
    for change in changes {
        let kind = change.record.kind.clone();
        if !by_kind.contains_key(&kind) {
            let defs: Vec<FieldDef> = defs_of(kind.clone()).await?.into_iter().filter(|d| d.type_ == "users").collect();
            by_kind.insert(kind.clone(), defs);
        }
        for def in &by_kind[&kind] {
            let was = change.record.fields.get(&def.id);
            let Some(Value::Array(now)) = change.next.fields.get(&def.id) else { continue };
            let before: Vec<&Value> = match was {
                Some(Value::Array(items)) => items.iter().collect(),
                _ => Vec::new(),
            };
            for id in now {
                let Value::String(user) = id else { continue };
                if before.contains(&id) || verified.contains(user) {
                    continue;
                }
                require_staff(db, place, user, &format!("fields.{}", def.key)).await?;
                verified.insert(user.clone());
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SaveOptions {
    pub follow: Option<bool>,
    pub owners: Option<bool>,
}

fn same_state(a: &SharedState, b: &SharedState) -> bool {
    same_value(&state_of(a).to_json(), &state_of(b).to_json())
}

pub async fn save_states(db: &Db, place: &Place, changes: &[StateChange], defs_of: DefsOf<'_>, options: SaveOptions) -> Result<Vec<ChangeLine>, Error> {
    let mut real: Vec<StateChange> = changes.iter().filter(|c| !same_state(&c.record.shared(), &c.next)).cloned().collect();
    if real.is_empty() {
        return Ok(Vec::new());
    }
    let valued: Vec<StateChange> = real.iter().filter(|c| !same_value(&Value::Object(c.record.fields.clone()), &Value::Object(c.next.fields.clone()))).cloned().collect();
    check_team_members(db, place, &valued, defs_of).await?;
    let followed = if options.follow == Some(false) || options.owners == Some(false) { IndexMap::new() } else { with_owner_follow_ons(db, place, &mut real).await? };
    let moves = if options.follow == Some(false) {
        real.iter().any(|c| c.record.deleted_at.is_none() != c.next.deleted_at.is_none())
    } else {
        with_followers(db, place, &mut real).await?
    };
    let mut versions: IndexMap<String, i64> = IndexMap::new();
    let recordset: Vec<Value> = real.iter().map(|c| json!({ "id": c.record.id, "deleted_at": c.next.deleted_at })).collect();
    let bumped = rows(
        db,
        "UPDATE records r SET version = r.version + 1, deleted_at = x.deleted_at
     FROM jsonb_to_recordset($3::jsonb) AS x(id uuid, deleted_at timestamptz)
     WHERE r.sub_account_id = $1 AND r.account_id = $2 AND r.id = x.id
     RETURNING r.id, r.version",
        &[text(&place.sub_account_id), text(&place.account_id), Param::json(&Value::Array(recordset))],
    )
    .await?;
    for row in bumped {
        versions.insert(row.string("id"), number(&row.value("version")));
    }
    if moves {
        let ids: Vec<String> = real.iter().map(|c| c.record.id.clone()).collect();
        let now = rows(db, "SELECT id, version FROM records WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])", &[text(&place.sub_account_id), text(&place.account_id), Param::array(&ids)]).await?;
        for row in now {
            versions.insert(row.string("id"), number(&row.value("version")));
        }
    }
    let edited: HashSet<String> = valued.iter().map(|c| c.record.id.clone()).collect();
    let owned: Vec<&StateChange> = real.iter().filter(|c| c.record.owner_id != c.next.owner_id || (edited.contains(&c.record.id) && valued.iter().any(|v| v == *c))).collect();
    if !owned.is_empty() {
        let recordset: Vec<Value> = owned.iter().map(|c| json!({ "record_id": c.record.id, "owner_id": c.next.owner_id, "fields": Value::Object(c.next.fields.clone()) })).collect();
        db.query(
            "UPDATE record_state s SET owner_id = x.owner_id, fields = x.fields, updated_at = now()
       FROM jsonb_to_recordset($3::jsonb) AS x(record_id uuid, owner_id uuid, fields jsonb)
       WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.record_id = x.record_id",
            &[text(&place.sub_account_id), text(&place.account_id), Param::json(&Value::Array(recordset))],
        )
        .await?;
    }
    let pairs = |pick: fn(&SharedState) -> &Vec<String>, forward: bool| -> Vec<Value> {
        real.iter()
            .flat_map(|c| {
                let record = c.record.shared();
                let (from, to) = if forward { (pick(&record).clone(), pick(&c.next).clone()) } else { (pick(&c.next).clone(), pick(&record).clone()) };
                from.into_iter().filter(move |v| !to.contains(v)).map(|v| json!({ "record_id": c.record.id, "other": v })).collect::<Vec<_>>()
            })
            .collect()
    };
    for (table, column, pick) in [
        ("record_followers", "user_id", (|s: &SharedState| &s.follower_ids) as fn(&SharedState) -> &Vec<String>),
        ("record_tags", "tag_id", (|s: &SharedState| &s.tag_ids) as fn(&SharedState) -> &Vec<String>),
    ] {
        let removed = pairs(pick, true);
        let added = pairs(pick, false);
        if !removed.is_empty() {
            db.query(
                &format!(
                    "DELETE FROM {table} t USING jsonb_to_recordset($3::jsonb) AS x(record_id uuid, other uuid)
         WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.record_id = x.record_id AND t.{column} = x.other"
                ),
                &[text(&place.sub_account_id), text(&place.account_id), Param::json(&Value::Array(removed))],
            )
            .await?;
        }
        if !added.is_empty() {
            db.query(
                &format!(
                    "INSERT INTO {table} (sub_account_id, account_id, record_id, {column})
         SELECT $1, $2, x.record_id, x.other FROM jsonb_to_recordset($3::jsonb) AS x(record_id uuid, other uuid)
         ON CONFLICT DO NOTHING"
                ),
                &[text(&place.sub_account_id), text(&place.account_id), Param::json(&Value::Array(added))],
            )
            .await?;
        }
    }
    let mut by_kind: IndexMap<String, Vec<StoredFields>> = IndexMap::new();
    for c in &valued {
        by_kind.entry(c.record.kind.clone()).or_default().push(StoredFields { id: c.record.id.clone(), fields: c.next.fields.clone() });
    }
    for (kind, list) in by_kind {
        let defs = defs_of(kind.clone()).await?;
        reindex(db, place, &kind, &list, &defs).await?;
    }
    let lines: Vec<ChangeLine> = real
        .iter()
        .map(|c| {
            ChangeLine::new(
                c.record.kind.clone(),
                c.record.id.clone(),
                Some(snapshot(&c.record.shared())),
                Some(snapshot(&c.next)),
                Some(c.record.version),
                versions.get(&c.record.id).copied().unwrap_or(c.record.version + 1),
            )
        })
        .collect();
    for line in &lines {
        if let Some(added) = followed.get(&line.record_id) {
            remember_follow_on(line, added.clone());
        }
    }
    Ok(lines)
}

#[derive(Clone, Debug, PartialEq)]
struct FollowOn {
    followers: Vec<String>,
    owner_id: Option<String>,
}

type LineKey = (String, String, i64, Option<i64>);

static FOLLOW_ONS: LazyLock<Mutex<IndexMap<LineKey, FollowOn>>> = LazyLock::new(|| Mutex::new(IndexMap::new()));
const FOLLOW_ONS_KEPT: usize = 4096;

fn line_key(line: &ChangeLine) -> LineKey {
    (line.record_kind.clone(), line.record_id.clone(), line.version_after, line.version_before)
}

fn remember_follow_on(line: &ChangeLine, added: FollowOn) {
    let mut held = FOLLOW_ONS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    held.shift_remove(&line_key(line));
    held.insert(line_key(line), added);
    while held.len() > FOLLOW_ONS_KEPT {
        held.shift_remove_index(0);
    }
}

fn follow_on_of(line: &ChangeLine) -> Option<FollowOn> {
    FOLLOW_ONS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&line_key(line)).cloned()
}

#[derive(Clone, Debug, Default)]
struct Wanted {
    owner_id: Option<Option<String>>,
    followers: IndexSet<String>,
}

async fn with_owner_follow_ons(db: &Db, place: &Place, real: &mut Vec<StateChange>) -> Result<IndexMap<String, FollowOn>, Error> {
    let mut added = IndexMap::new();
    let changes: Vec<OwnerChange> = real
        .iter()
        .filter(|c| c.record.deleted_at.is_none() && c.next.deleted_at.is_none() && c.record.owner_id != c.next.owner_id)
        .map(|c| OwnerChange { id: c.record.id.clone(), kind: c.record.kind.clone(), was: c.record.owner_id.clone(), owner_id: c.next.owner_id.clone() })
        .collect();
    let hooks = owner_followers();
    if changes.is_empty() || hooks.is_empty() {
        return Ok(added);
    }
    let have: HashSet<String> = real.iter().map(|c| c.record.id.clone()).collect();
    let mut wanted: IndexMap<String, Wanted> = IndexMap::new();
    for hook in hooks {
        for f in hook(db.clone(), place.clone(), changes.clone()).await? {
            if have.contains(&f.id) {
                continue;
            }
            let want = wanted.entry(f.id.clone()).or_default();
            if let Some(owner) = f.owner_id {
                want.owner_id = Some(owner);
            }
            want.followers.extend(f.add_followers);
        }
    }
    if wanted.is_empty() {
        return Ok(added);
    }
    let mut asked: IndexSet<String> = IndexSet::new();
    for w in wanted.values() {
        asked.extend(w.followers.iter().cloned());
        if let Some(Some(owner)) = &w.owner_id {
            asked.insert(owner.clone());
        }
    }
    let mut works: HashSet<String> = HashSet::new();
    for user in &asked {
        if user_in_sub_account(db, place, user).await?.ok {
            works.insert(user.clone());
        }
    }
    let ids: Vec<String> = wanted.keys().cloned().collect();
    let found = find_records(db, place, &ids, true).await?;
    for (id, want) in wanted {
        let Some(record) = found.get(&id).filter(|r| r.deleted_at.is_none()) else { continue };
        let mut next = state_of(&record.shared());
        match &want.owner_id {
            Some(None) => next.owner_id = None,
            Some(Some(owner)) if works.contains(owner) => next.owner_id = Some(owner.clone()),
            _ => {}
        }
        let fresh = sorted16(
            want.followers.iter().filter(|u| works.contains(*u) && next.owner_id.as_ref() != Some(*u) && !next.follower_ids.contains(u)).cloned().collect(),
        );
        let mut all = next.follower_ids.clone();
        all.extend(fresh.clone());
        next.follower_ids = sorted16(all);
        if same_state(&record.shared(), &next) {
            continue;
        }
        let owner_id = next.owner_id.clone().filter(|o| record.owner_id.as_ref() != Some(o));
        real.push(StateChange { record: record.clone(), next });
        if !fresh.is_empty() || owner_id.is_some() {
            added.insert(id, FollowOn { followers: fresh, owner_id });
        }
    }
    Ok(added)
}

#[derive(Clone, Debug, PartialEq)]
pub struct FollowOnLine {
    pub record_kind: String,
    pub record_id: String,
    pub user_id: String,
}

pub fn follow_on_followers(lines: &[ChangeLine]) -> Vec<FollowOnLine> {
    lines
        .iter()
        .flat_map(|line| {
            follow_on_of(line)
                .map(|f| f.followers)
                .unwrap_or_default()
                .into_iter()
                .map(|user_id| FollowOnLine { record_kind: line.record_kind.clone(), record_id: line.record_id.clone(), user_id })
                .collect::<Vec<_>>()
        })
        .collect()
}

pub fn follow_on_owners(lines: &[ChangeLine]) -> Vec<FollowOnLine> {
    lines
        .iter()
        .filter_map(|line| {
            let user_id = follow_on_of(line)?.owner_id?;
            Some(FollowOnLine { record_kind: line.record_kind.clone(), record_id: line.record_id.clone(), user_id })
        })
        .collect()
}

pub type FollowTally = IndexMap<String, IndexMap<String, i64>>;

const OWNED: &str = "owner:";

pub fn tally_follow_ons(tally: &mut FollowTally, lines: &[ChangeLine]) {
    let mut count = |user: String, key: String| {
        *tally.entry(user).or_default().entry(key).or_insert(0) += 1;
    };
    for line in follow_on_followers(lines) {
        count(line.user_id, line.record_kind);
    }
    for line in follow_on_owners(lines) {
        count(line.user_id, format!("{OWNED}{}", line.record_kind));
    }
}

fn counted_words(kind: &str, n: i64) -> String {
    let spec = built_in(kind);
    let word = if n == 1 { spec.as_ref().map_or("Record".to_owned(), |s| s.word.clone()) } else { spec.as_ref().map_or("Records".to_owned(), |s| s.words.clone()) };
    let mut chars = word.chars();
    let capital = chars.next().map(|c| c.to_uppercase().collect::<String>()).unwrap_or_default();
    format!("{n} {capital}{}", chars.as_str())
}

pub fn follow_summaries(tally: &FollowTally) -> Vec<BusinessEventInput> {
    let listed = |parts: Vec<String>| -> String {
        if parts.len() <= 1 {
            return parts.into_iter().next().unwrap_or_default();
        }
        format!("{} and {}", parts[..parts.len() - 1].join(", "), parts[parts.len() - 1])
    };
    let mut out = Vec::new();
    for (user_id, kinds) in tally {
        let counted: Vec<(&String, &i64)> = kinds.iter().filter(|(_, n)| **n > 0).collect();
        let followed = listed(counted.iter().filter(|(k, _)| !k.starts_with(OWNED)).map(|(k, n)| counted_words(k, **n)).collect());
        let owned = listed(counted.iter().filter(|(k, _)| k.starts_with(OWNED)).map(|(k, n)| counted_words(&k[OWNED.len()..], **n)).collect());
        if followed.is_empty() && owned.is_empty() {
            continue;
        }
        let title = if owned.is_empty() {
            format!("You now follow {followed}")
        } else if followed.is_empty() {
            format!("You are now the owner of {owned}")
        } else {
            format!("You are now the owner of {owned} and follow {followed}")
        };
        let data = json_object(&json!({
            "userId": user_id,
            "notify": {
                "userIds": [user_id],
                "kind": "record.assigned",
                "title": title,
            },
        }));
        out.push(BusinessEventInput::new("records.followers.summary", data));
    }
    out
}

async fn with_followers(db: &Db, place: &Place, real: &mut Vec<StateChange>) -> Result<bool, Error> {
    let moving = |c: &StateChange| c.record.deleted_at.is_none() != c.next.deleted_at.is_none();
    let mut frontier: Vec<StateChange> = real.iter().filter(|c| moving(c)).cloned().collect();
    if frontier.is_empty() {
        return Ok(false);
    }
    let hooks = trash_followers();
    let mut have: HashSet<String> = real.iter().map(|c| c.record.id.clone()).collect();
    while !frontier.is_empty() && !hooks.is_empty() {
        let moved: Vec<TrashMove> = frontier
            .iter()
            .map(|c| TrashMove { id: c.record.id.clone(), kind: c.record.kind.clone(), was: c.record.deleted_at.clone(), deleted_at: c.next.deleted_at.clone() })
            .collect();
        let mut wanted: IndexMap<String, Option<String>> = IndexMap::new();
        for hook in &hooks {
            for f in hook(db.clone(), place.clone(), moved.clone()).await? {
                if !have.contains(&f.id) {
                    wanted.insert(f.id, f.deleted_at);
                }
            }
        }
        if wanted.is_empty() {
            break;
        }
        let ids: Vec<String> = wanted.keys().cloned().collect();
        let found = find_records(db, place, &ids, true).await?;
        let mut added: Vec<StateChange> = Vec::new();
        for (id, deleted_at) in wanted {
            have.insert(id.clone());
            let Some(record) = found.get(&id) else { continue };
            if record.deleted_at.is_none() == deleted_at.is_none() {
                continue;
            }
            let mut next = state_of(&record.shared());
            next.deleted_at = deleted_at;
            added.push(StateChange { record: record.clone(), next });
        }
        real.extend(added.iter().cloned());
        frontier = added;
    }
    Ok(true)
}

pub async fn restore_state(db: &Db, place: &Place, record: &RecordInfo, next: &SharedState) -> Result<i64, Error> {
    let defs = load_fields(db, place, Some(&record.kind), LoadFields::default()).await?;
    let defs_of = move |_: String| {
        let defs = defs.clone();
        Box::pin(async move { Ok(defs) }) as madops_base_core::tool::BoxFuture<Result<Vec<FieldDef>, Error>>
    };
    let lines = save_states(db, place, &[StateChange { record: record.clone(), next: next.clone() }], &defs_of, SaveOptions { follow: Some(false), owners: None }).await?;
    if let Some(line) = lines.first() {
        return Ok(line.version_after);
    }
    Ok(bump_versions(db, place, std::slice::from_ref(&record.id)).await?.get(&record.id).copied().unwrap_or(record.version + 1))
}

pub fn record_lines(ctx: &Ctx, lines: &[ChangeLine], tally: Option<&mut FollowTally>) {
    for line in lines {
        ctx.activity.change(line.clone());
    }
    if let Some(tally) = tally {
        tally_follow_ons(tally, lines);
        return;
    }
    let tell = |type_: &str, to: &FollowOnLine| {
        let mut event = BusinessEventInput::new(type_, json_object(&json!({ "userId": to.user_id, "recordId": to.record_id, "kind": to.record_kind })));
        event.record_kind = Some(to.record_kind.clone());
        event.record_id = Some(to.record_id.clone());
        ctx.activity.event(event);
    };
    for to in follow_on_owners(lines) {
        tell("records.owner.assigned", &to);
    }
    for to in follow_on_followers(lines) {
        tell("records.follower.added", &to);
    }
}

pub fn record_follow_ons(ctx: &Ctx, lines: &[ChangeLine], own: &[String], tally: Option<&mut FollowTally>) {
    let mine: BTreeSet<&String> = own.iter().collect();
    let kept: Vec<ChangeLine> = lines.iter().filter(|line| !mine.contains(&line.record_id)).cloned().collect();
    record_lines(ctx, &kept, tally);
}
