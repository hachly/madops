// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use async_trait::async_trait;
use madops_base::context::{ChangeLine, Ctx, OutsideAgain, OutsideOptions, Place as LinePlace};
use madops_base::db::{Db, Param, Row};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::json::{JsonObject, canonical_json, stringify};
use madops_base::record::{AfterProvider, Place, RecordUndoTarget, Restored, invalid};

use crate::carrier::PhoneCarrier;
use crate::numbers::hand_over;
use madops_base::seams::declared::phone::{RestoreOptions, SenderNameOptions};
use madops_base::tool::BoxFuture;
use serde_json::{Value, json};

pub fn carrier_again() -> OutsideOptions {
    OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::ChecksFirst) }
}

pub async fn outside<T, F, Fut>(ctx: &Ctx, options: Option<OutsideOptions>, work: F) -> Result<T, Error>
where
    T: serde::Serialize + serde::de::DeserializeOwned + Send + 'static,
    F: FnOnce(madops_base::context::Caller) -> Fut + Send + 'static,
    Fut: Future<Output = Result<T, Error>> + Send + 'static,
{
    let answer = ctx
        .services
        .outside(
            Box::new(move |caller| {
                Box::pin(async move {
                    let got = work(caller).await?;
                    serde_json::to_value(got).map_err(|e| Error::other(e.to_string()))
                })
            }),
            options,
        )
        .await?;
    serde_json::from_value(answer).map_err(|e| Error::other(e.to_string()))
}

pub async fn outside_carrier<T, F, Fut>(ctx: &Ctx, work: F) -> Result<T, Error>
where
    T: serde::Serialize + serde::de::DeserializeOwned + Send + 'static,
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = Result<T, Error>> + Send + 'static,
{
    outside(ctx, Some(carrier_again()), move |_| work()).await
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Where {
    pub account_id: String,
    pub sub_account_id: Option<String>,
}

impl Where {
    pub fn new(account_id: impl Into<String>, sub_account_id: Option<String>) -> Self {
        Self { account_id: account_id.into(), sub_account_id }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Obj {
    pub id: String,
    pub account_id: String,
    pub kind: String,
    pub sub_account_id: Option<String>,
    pub key: Option<String>,
    pub data: JsonObject,
    pub version: i64,
    pub created_at: String,
    pub deleted_at: Option<String>,
}

impl Obj {
    pub fn get(&self, field: &str) -> Option<&Value> {
        self.data.get(field).filter(|v| !v.is_null())
    }

    pub fn str(&self, field: &str) -> Option<&str> {
        self.data.get(field).and_then(Value::as_str)
    }

    pub fn bool(&self, field: &str) -> bool {
        self.data.get(field).and_then(Value::as_bool).unwrap_or(false)
    }

    pub fn where_(&self) -> Where {
        Where::new(self.account_id.clone(), self.sub_account_id.clone())
    }
}

pub const COLUMNS: &str = "account_id::text, id, kind, sub_account_id, key, CASE WHEN kind = 'number' THEN phone.answering(account_id, sub_account_id, id, data) ELSE data END AS data, version, created_at, deleted_at";

pub fn jsonb(value: &Value) -> Param {
    Param::Text(stringify(value))
}

pub fn jsonb_object(value: &JsonObject) -> Param {
    Param::Text(stringify(&Value::Object(value.clone())))
}

const ANSWERING: [&str; 2] = ["ring", "outsideHours"];

fn each_answering(data: &mut JsonObject, change: impl Fn(&mut JsonObject)) {
    if let Some(routing) = data.get_mut("routing").and_then(Value::as_object_mut) {
        for key in ANSWERING {
            if let Some(target) = routing.get_mut(key).and_then(Value::as_object_mut) {
                change(target);
            }
        }
    }
}

fn stored(mut data: JsonObject) -> JsonObject {
    each_answering(&mut data, |target| {
        target.entry("first").or_insert_with(|| Value::Array(Vec::new()));
    });
    data
}

pub async fn keep_answering(db: &Db, number_id: &str) -> Result<(), Error> {
    db.query("SELECT phone.keep_answering(ARRAY[$1::uuid])", &[Param::from(number_id)]).await?;
    Ok(())
}

pub fn to_obj(row: &Row) -> Obj {
    let mut data = match row.value("data") {
        Value::Object(map) => map,
        _ => JsonObject::new(),
    };
    each_answering(&mut data, |target| {
        if target.get("first").and_then(Value::as_array).is_some_and(Vec::is_empty) {
            target.remove("first");
        }
    });
    Obj {
        id: row.string("id"),
        account_id: row.string("account_id"),
        kind: row.string("kind"),
        sub_account_id: row.str("sub_account_id"),
        key: row.str("key"),
        data,
        version: row.str("version").and_then(|v| v.parse::<i64>().ok()).or_else(|| row.i64("version")).unwrap_or(0),
        created_at: row.str("created_at").unwrap_or_default(),
        deleted_at: row.str("deleted_at"),
    }
}

pub fn line_kind(kind: &str) -> String {
    format!("phone-{kind}")
}

fn place_clause(where_: &Where, from: usize) -> (String, Vec<Param>) {
    match &where_.sub_account_id {
        None => ("sub_account_id IS NULL".to_owned(), Vec::new()),
        Some(sub) => (format!("sub_account_id = ${from}"), vec![Param::from(sub.as_str())]),
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct LoadOptions {
    pub lock: bool,
    pub trash: bool,
}

pub async fn load(db: &Db, where_: &Where, kind: &str, id: &str, options: LoadOptions) -> Result<Option<Obj>, Error> {
    let (place, values) = place_clause(where_, 4);
    let sql = format!(
        "SELECT {COLUMNS} FROM phone.objects WHERE account_id = $1 AND id = $2 AND kind = $3 AND {place}\n     {} {}",
        if options.trash { "" } else { "AND deleted_at IS NULL" },
        if options.lock { "FOR UPDATE" } else { "" }
    );
    let mut params = vec![Param::from(where_.account_id.as_str()), Param::from(id), Param::from(kind)];
    params.extend(values);
    Ok(db.query(&sql, &params).await?.first().map(to_obj))
}

pub async fn by_key(db: &Db, where_: &Where, kind: &str, key: &str, lock: bool) -> Result<Option<Obj>, Error> {
    let (place, values) = place_clause(where_, 4);
    let sql = format!(
        "SELECT {COLUMNS} FROM phone.objects WHERE account_id = $1 AND kind = $2 AND key = $3 AND {place} AND deleted_at IS NULL {}",
        if lock { "FOR UPDATE" } else { "" }
    );
    let mut params = vec![Param::from(where_.account_id.as_str()), Param::from(kind), Param::from(key)];
    params.extend(values);
    Ok(db.query(&sql, &params).await?.first().map(to_obj))
}

pub async fn data_by_keys(db: &Db, where_: &Where, kind: &str, keys: &[String]) -> Result<Vec<(String, JsonObject)>, Error> {
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let (place, values) = place_clause(where_, 4);
    let sql = format!("SELECT key, data FROM phone.objects WHERE account_id = $1 AND kind = $2 AND key = ANY($3::text[]) AND {place} AND deleted_at IS NULL");
    let mut params = vec![Param::from(where_.account_id.as_str()), Param::from(kind), Param::array(keys)];
    params.extend(values);
    let mut out: Vec<(String, JsonObject)> = Vec::new();
    for row in db.query(&sql, &params).await? {
        let key = row.string("key");
        let data = match row.value("data") {
            Value::Object(map) => map,
            _ => JsonObject::new(),
        };
        if let Some(slot) = out.iter_mut().find(|(k, _)| *k == key) {
            slot.1 = data;
        } else {
            out.push((key, data));
        }
    }
    Ok(out)
}

pub async fn list(db: &Db, where_: &Where, kind: &str, trash: bool) -> Result<Vec<Obj>, Error> {
    let (place, values) = place_clause(where_, 3);
    let sql = format!(
        "SELECT {COLUMNS} FROM phone.objects WHERE account_id = $1 AND kind = $2 AND {place} {} ORDER BY created_at, id",
        if trash { "" } else { "AND deleted_at IS NULL" }
    );
    let mut params = vec![Param::from(where_.account_id.as_str()), Param::from(kind)];
    params.extend(values);
    Ok(db.query(&sql, &params).await?.iter().map(to_obj).collect())
}

pub enum CallMatch<'a> {
    CallId(&'a str),
    ContactId(&'a str),
}

pub async fn lock_contact_calls(db: &Db, place: &Place, matching: CallMatch<'_>) -> Result<Vec<Obj>, Error> {
    let (clause, value) = match matching {
        CallMatch::CallId(id) => ("id = $3", id),
        CallMatch::ContactId(id) => ("data ->> 'contactId' = $3", id),
    };
    let sql = format!(
        "SELECT {COLUMNS} FROM phone.objects WHERE account_id = $1 AND sub_account_id = $2 AND kind = 'call'\n       AND {clause} ORDER BY id FOR UPDATE NOWAIT"
    );
    match db.query(&sql, &[Param::from(place.account_id.as_str()), Param::from(place.sub_account_id.as_str()), Param::from(value)]).await {
        Ok(rows) => Ok(rows.iter().map(to_obj).collect()),
        Err(error) => {
            if error.code() != Some("55P03") {
                return Err(error.into());
            }
            let mut refused = ToolError::new(ErrorCode::OperationInProgress, "A call for this Contact is being updated. Try the merge or its undo again.");
            refused.retry_after_seconds = Some(1);
            Err(refused.into())
        }
    }
}

pub async fn list_where(db: &Db, where_: &Where, kind: &str, field: &str, value: &str) -> Result<Vec<Obj>, Error> {
    let (place, values) = place_clause(where_, 5);
    let sql = format!("SELECT {COLUMNS} FROM phone.objects WHERE account_id = $1 AND kind = $2 AND data ->> $3 = $4 AND {place} AND deleted_at IS NULL ORDER BY created_at, id");
    let mut params = vec![Param::from(where_.account_id.as_str()), Param::from(kind), Param::from(field), Param::from(value)];
    params.extend(values);
    Ok(db.query(&sql, &params).await?.iter().map(to_obj).collect())
}

#[derive(Clone, Debug, Default)]
pub struct Matching {
    pub field: String,
    pub value: String,
}

pub async fn newest(db: &Db, where_: &Where, kind: &str, limit: i64, offset: i64, matching: Option<&Matching>) -> Result<Vec<Obj>, Error> {
    let (place, values) = place_clause(where_, 3);
    let mut params = vec![Param::from(where_.account_id.as_str()), Param::from(kind)];
    params.extend(values);
    let mut matched = String::new();
    if let Some(m) = matching {
        params.push(Param::from(m.field.as_str()));
        params.push(Param::from(m.value.as_str()));
        matched = format!("AND data ->> ${} = ${}", params.len() - 1, params.len());
    }
    let sql = format!(
        "SELECT {COLUMNS} FROM phone.objects WHERE account_id = $1 AND kind = $2 AND {place} AND deleted_at IS NULL {matched}\n     ORDER BY created_at DESC, id DESC LIMIT {limit} OFFSET {offset}"
    );
    Ok(db.query(&sql, &params).await?.iter().map(to_obj).collect())
}

pub async fn newest_calls(db: &Db, where_: &Where, limit: i64, offset: i64, like: &[(&'static str, &'static str, String)]) -> Result<Vec<Obj>, Error> {
    let (place, values) = place_clause(where_, 2);
    let mut params = vec![Param::from(where_.account_id.as_str())];
    params.extend(values);
    let mut matched = String::new();
    for (field, is, value) in like {
        params.push(Param::from(value.as_str()));
        matched.push_str(&format!(" AND data ->> '{field}' {is} ${}", params.len()));
    }
    let sql = format!("SELECT {COLUMNS} FROM phone.objects WHERE account_id = $1 AND kind = 'call' AND {place} AND deleted_at IS NULL{matched}\n     ORDER BY data ->> 'startedAt' DESC, id DESC LIMIT {limit} OFFSET {offset}");
    Ok(db.query(&sql, &params).await?.iter().map(to_obj).collect())
}

pub async fn newest_each(db: &Db, where_: &Where, kind: &str, limit: i64, field: &str, values: &[&str]) -> Result<Vec<Obj>, Error> {
    let (place, place_values) = place_clause(where_, 3);
    let mut params = vec![Param::from(where_.account_id.as_str()), Param::from(kind)];
    params.extend(place_values);
    params.push(Param::from(field));
    params.push(Param::array(values));
    let (f, v) = (params.len() - 1, params.len());
    let sql = format!(
        "SELECT {COLUMNS} FROM (SELECT *, row_number() OVER (PARTITION BY data ->> ${f} ORDER BY created_at DESC, id DESC) AS nth
       FROM phone.objects WHERE account_id = $1 AND kind = $2 AND {place} AND deleted_at IS NULL AND data ->> ${f} = ANY (${v}::text[])) o
     WHERE nth <= {limit} ORDER BY created_at DESC, id DESC"
    );
    Ok(db.query(&sql, &params).await?.iter().map(to_obj).collect())
}

#[derive(Clone, Copy, Debug)]
pub struct PageAsk {
    pub limit: i64,
    pub offset: i64,
}

pub fn page_of(input: &Value) -> Result<PageAsk, ToolError> {
    let cursor = input.get("cursor").and_then(Value::as_str);
    let offset = match cursor {
        None => 0,
        Some(text) => parse_int_prefix(text).unwrap_or(-1),
    };
    if offset < 0 || cursor.is_some_and(|text| offset.to_string() != text) {
        return Err(invalid("cursor", "This cursor is not valid; ask for the first page again."));
    }
    let limit = input.get("limit").and_then(Value::as_f64).map_or(50, |l| l as i64);
    Ok(PageAsk { limit, offset })
}

fn parse_int_prefix(text: &str) -> Option<i64> {
    let trimmed = text.trim_start();
    let (sign, digits) = match trimmed.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, trimmed.strip_prefix('+').unwrap_or(trimmed)),
    };
    let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
    if end == 0 {
        return None;
    }
    digits[..end].parse::<i64>().ok().map(|n| sign * n)
}

pub struct Page {
    pub items: Vec<Obj>,
    pub cursor: Option<String>,
}

fn page_from(mut found: Vec<Obj>, page: PageAsk) -> Page {
    let more = found.len() as i64 > page.limit;
    found.truncate(page.limit.max(0) as usize);
    Page { items: found, cursor: if more { Some((page.offset + page.limit).to_string()) } else { None } }
}

pub async fn newest_page(db: &Db, where_: &Where, kind: &str, input: &Value, matching: Option<&Matching>) -> Result<Page, Error> {
    let page = page_of(input)?;
    Ok(page_from(newest(db, where_, kind, page.limit + 1, page.offset, matching).await?, page))
}

pub async fn newest_across(db: &Db, account_id: &str, sub_account_ids: &[String], kinds: &[&str], input: &Value, matching: Option<&Matching>) -> Result<Page, Error> {
    let page = page_of(input)?;
    if sub_account_ids.is_empty() || kinds.is_empty() {
        return Ok(Page { items: Vec::new(), cursor: None });
    }
    let mut params = vec![Param::from(account_id), Param::array(sub_account_ids), Param::array(kinds)];
    if let Some(m) = matching {
        params.push(Param::from(m.field.as_str()));
        params.push(Param::from(m.value.as_str()));
    }
    let sql = format!(
        "SELECT {COLUMNS} FROM phone.objects WHERE account_id = $1 AND sub_account_id = ANY ($2::uuid[]) AND kind = ANY ($3::text[]) AND deleted_at IS NULL {}\n     ORDER BY created_at DESC, id DESC LIMIT {} OFFSET {}",
        if matching.is_some() { "AND data ->> $4 = $5" } else { "" },
        page.limit + 1,
        page.offset
    );
    Ok(page_from(db.query(&sql, &params).await?.iter().map(to_obj).collect(), page))
}

const ASK_FIELDS: [&str; 2] = ["asking", "asked"];

pub fn unmarked(data: &JsonObject) -> JsonObject {
    if !data.keys().any(|k| ASK_FIELDS.contains(&k.as_str())) {
        return data.clone();
    }
    data.iter().filter(|(k, _)| !ASK_FIELDS.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect()
}

pub fn snapshot_of(sub_account_id: &Option<String>, key: &Option<String>, deleted_at: &Option<String>, data: &JsonObject) -> JsonObject {
    let mut out = JsonObject::new();
    out.insert("subAccountId".into(), sub_account_id.clone().map_or(Value::Null, Value::String));
    out.insert("key".into(), key.clone().map_or(Value::Null, Value::String));
    out.insert("deletedAt".into(), deleted_at.clone().map_or(Value::Null, Value::String));
    out.insert("data".into(), Value::Object(stored(unmarked(data))));
    out
}

pub fn snapshot(obj: &Obj) -> JsonObject {
    snapshot_of(&obj.sub_account_id, &obj.key, &obj.deleted_at, &obj.data)
}

const SAVED_DATA: &str = "$3::jsonb || COALESCE((\n  SELECT jsonb_object_agg(k, data -> k) FROM unnest($6::text[]) AS fields(k) WHERE data ? k\n), '{}'::jsonb)";

fn ask_fields() -> Param {
    Param::array(&ASK_FIELDS)
}

pub async fn mark_asking(db: &Db, obj: &Obj, key: Option<&str>) -> Result<(), Error> {
    let Some(key) = key else { return Ok(()) };
    db.query(
        "UPDATE phone.objects SET data = jsonb_set(data - 'asked', '{asking}', to_jsonb($3::text)) WHERE account_id = $1 AND id = $2",
        &[Param::from(obj.account_id.as_str()), Param::from(obj.id.as_str()), Param::from(key)],
    )
    .await?;
    Ok(())
}

pub async fn mark_ringing(db: &Db, call: &Obj, leg: &JsonObject) -> Result<(), Error> {
    db.query(
        "UPDATE phone.objects SET data = jsonb_set(data, '{legs}', coalesce(data -> 'legs', '[]') || jsonb_build_array($3::jsonb)) WHERE account_id = $1 AND id = $2",
        &[Param::from(call.account_id.as_str()), Param::from(call.id.as_str()), jsonb_object(leg)],
    )
    .await?;
    Ok(())
}

pub async fn mark_leaving(db: &Db, call: &Obj, to: &str, now: i64) -> Result<(), Error> {
    db.query(
        "UPDATE phone.objects o SET data = jsonb_set(o.data, '{legs}', (
           SELECT jsonb_agg(CASE WHEN l ->> 'to' = $3 AND l ->> 'state' = 'connected' THEN l || jsonb_build_object('leaving', $4::bigint) ELSE l END ORDER BY n) FROM jsonb_array_elements(o.data -> 'legs') WITH ORDINALITY AS x(l, n)))
         WHERE o.account_id = $1 AND o.id = $2",
        &[Param::from(call.account_id.as_str()), Param::from(call.id.as_str()), Param::from(to), Param::from(now)],
    )
    .await?;
    Ok(())
}

pub fn marked_by(obj: &Obj, key: Option<&str>) -> bool {
    key.is_some_and(|key| obj.data.get("asking").and_then(Value::as_str) == Some(key))
}

pub type Answer = Box<dyn FnOnce(Db) -> BoxFuture<Result<Value, Error>> + Send>;

pub fn keep_answer(ctx: &Ctx, where_: &Where, id: &str, key: Option<&str>, answer: Answer) {
    let Some(key) = key.map(str::to_owned) else { return };
    let account_id = where_.account_id.clone();
    let id = id.to_owned();
    ctx.keep(Box::new(move |db: Db| {
        Box::pin(async move {
            let rows = db
                .query(
                    "SELECT 1 FROM phone.objects WHERE account_id = $1 AND id = $2 AND deleted_at IS NULL AND data ->> 'asking' = $3 FOR UPDATE",
                    &[Param::from(account_id.as_str()), Param::from(id.as_str()), Param::from(key.as_str())],
                )
                .await?;
            if rows.is_empty() {
                return Ok(());
            }
            let asked = answer(db.clone()).await?;
            db.query(
                "UPDATE phone.objects SET data = jsonb_set(data, '{asked}', $3::jsonb) WHERE account_id = $1 AND id = $2",
                &[Param::from(account_id.as_str()), Param::from(id.as_str()), jsonb(&asked)],
            )
            .await?;
            Ok(())
        })
    }));
}

pub fn answer_kept(obj: &Obj) -> Option<Value> {
    obj.data.get("asked").filter(|v| !v.is_null()).cloned()
}

pub async fn settle_ask(db: &Db, where_: &Where, id: &str, key: Option<&str>) -> Result<(), Error> {
    let Some(key) = key else { return Ok(()) };
    db.query(
        "UPDATE phone.objects SET data = data - 'asking' - 'asked' WHERE account_id = $1 AND id = $2 AND data ->> 'asking' = $3",
        &[Param::from(where_.account_id.as_str()), Param::from(id), Param::from(key)],
    )
    .await?;
    Ok(())
}

pub enum Forget {
    Trash,
    Mark(Option<String>),
    Ring(String),
}

pub fn forget_ask(ctx: &Ctx, where_: &Where, id: &str, how: Forget) {
    let where_ = where_.clone();
    let id = id.to_owned();
    ctx.keep(Box::new(move |db: Db| {
        Box::pin(async move {
            match how {
                Forget::Trash => {
                    db.query(
                        "UPDATE phone.objects SET deleted_at = now() WHERE account_id = $1 AND id = $2 AND deleted_at IS NULL",
                        &[Param::from(where_.account_id.as_str()), Param::from(id.as_str())],
                    )
                    .await?;
                }
                Forget::Ring(until) => {
                    db.query(
                        "UPDATE phone.objects o SET data = jsonb_set(o.data, '{legs}', (
                           SELECT coalesce(jsonb_agg(l ORDER BY n), '[]') FROM jsonb_array_elements(o.data -> 'legs') WITH ORDINALITY AS x(l, n) WHERE l ->> 'ringsUntil' IS DISTINCT FROM $3))
                         WHERE o.account_id = $1 AND o.id = $2",
                        &[Param::from(where_.account_id.as_str()), Param::from(id.as_str()), Param::from(until.as_str())],
                    )
                    .await?;
                }
                Forget::Mark(mark) => settle_ask(&db, &where_, &id, mark.as_deref()).await?,
            }
            Ok(())
        })
    }));
}

fn taken(error: &Error) -> bool {
    error.pg_code() == Some("23505")
}

pub type Taken = Box<dyn FnOnce() -> ToolError + Send>;

#[derive(Default)]
pub struct InsertOptions {
    pub id: Option<String>,
    pub key: Option<String>,
    pub taken: Option<Taken>,
    pub no_log: bool,
}

pub async fn insert(ctx: &Ctx, db: &Db, where_: &Where, kind: &str, data: &JsonObject, options: InsertOptions) -> Result<Obj, Error> {
    let id = options.id.unwrap_or_else(madops_base::ids::new_id);
    db.query("SAVEPOINT phone_insert", &[]).await?;
    let inserted = db
        .query(
            &format!("INSERT INTO phone.objects (account_id, id, sub_account_id, kind, key, data) VALUES ($1, $2, $3, $4, $5, $6) RETURNING {COLUMNS}"),
            &[
                Param::from(where_.account_id.as_str()),
                Param::from(id.as_str()),
                Param::from(where_.sub_account_id.clone()),
                Param::from(kind),
                Param::from(options.key.clone()),
                jsonb_object(&stored(data.clone())),
            ],
        )
        .await;
    let rows = match inserted {
        Ok(rows) => {
            db.query("RELEASE SAVEPOINT phone_insert", &[]).await?;
            rows
        }
        Err(error) => {
            db.query("ROLLBACK TO SAVEPOINT phone_insert", &[]).await?;
            let error = Error::from(error);
            if taken(&error)
                && let Some(refusal) = options.taken
            {
                return Err(refusal().into());
            }
            return Err(error);
        }
    };
    let Some(row) = rows.first() else { return Err(Error::other("the insert answered no row")) };
    let made = to_obj(row);
    if !options.no_log {
        let mut line = ChangeLine::new(line_kind(kind), id.clone(), None, Some(snapshot(&made)), None, made.version);
        line.sub_account = LinePlace::of(where_.sub_account_id.clone());
        ctx.activity.change(line);
    }
    after_write(ctx, db, kind, None, &made).await?;
    Ok(made)
}

pub fn after_write<'a>(ctx: &'a Ctx, db: &'a Db, kind: &'a str, before: Option<&'a Obj>, after: &'a Obj) -> Pin<Box<dyn Future<Output = Result<(), Error>> + Send + 'a>> {
    Box::pin(async move {
        match kind {
            crate::calls::CALL => crate::calls::after_call_write(ctx, db, before, after).await,
            crate::calls::SOURCE => crate::calls::source_facts(ctx, db, before, after).await,
            crate::numbers::NUMBER => crate::months::number_months(ctx, db, before, after).await,
            "campaign" => crate::months::campaign_months(ctx, db, before, after).await,
            _ => Ok(()),
        }
    })
}

#[derive(Default)]
pub struct SaveOptions {
    pub key: Option<Option<String>>,
    pub deleted_at: Option<Option<String>>,
    pub taken: Option<Taken>,
    pub made: bool,
}

pub async fn save(ctx: &Ctx, db: &Db, obj: &Obj, data: &JsonObject, options: SaveOptions) -> Result<Obj, Error> {
    let key = options.key.unwrap_or_else(|| obj.key.clone());
    let deleted_at = options.deleted_at.unwrap_or_else(|| obj.deleted_at.clone());
    db.query("SAVEPOINT phone_save", &[]).await?;
    let saved = db
        .query(
            &format!("UPDATE phone.objects SET data = {SAVED_DATA}, key = $4, deleted_at = $5, version = version + 1 WHERE account_id = $1 AND id = $2 RETURNING {COLUMNS}"),
            &[
                Param::from(obj.account_id.as_str()),
                Param::from(obj.id.as_str()),
                jsonb_object(&stored(unmarked(data))),
                Param::from(key),
                Param::from(deleted_at),
                ask_fields(),
            ],
        )
        .await;
    let rows = match saved {
        Ok(rows) => {
            db.query("RELEASE SAVEPOINT phone_save", &[]).await?;
            rows
        }
        Err(error) => {
            db.query("ROLLBACK TO SAVEPOINT phone_save", &[]).await?;
            let error = Error::from(error);
            if taken(&error)
                && let Some(refusal) = options.taken
            {
                return Err(refusal().into());
            }
            return Err(error);
        }
    };
    let Some(row) = rows.first() else { return Err(Error::other(format!("{} {} was not found to save", obj.kind, obj.id))) };
    let after = to_obj(row);
    let mut line = ChangeLine::new(
        line_kind(&obj.kind),
        obj.id.clone(),
        if options.made { None } else { Some(snapshot(obj)) },
        Some(snapshot(&after)),
        if options.made { None } else { Some(obj.version) },
        after.version,
    );
    line.sub_account = LinePlace::of(obj.sub_account_id.clone());
    ctx.activity.change(line);
    after_write(ctx, db, &obj.kind, Some(obj), &after).await?;
    Ok(after)
}

pub fn same(a: &Value, b: &Value) -> bool {
    canonical_json(a) == canonical_json(b)
}

pub async fn reach_number(db: &Db, account_id: &str, id: &str) -> Result<Option<Obj>, Error> {
    let rows = db.query("SELECT sub_account_id::text, version, key, data, deleted_at FROM phone.reach_number($1)", &[Param::from(id)]).await?;
    let Some(row) = rows.first() else { return Ok(None) };
    Ok(Some(Obj {
        id: id.to_owned(),
        account_id: account_id.to_owned(),
        kind: "number".into(),
        sub_account_id: row.str("sub_account_id"),
        key: row.str("key"),
        data: match row.value("data") {
            Value::Object(map) => map,
            _ => JsonObject::new(),
        },
        version: row.str("version").and_then(|v| v.parse::<i64>().ok()).or_else(|| row.i64("version")).unwrap_or(0),
        created_at: String::new(),
        deleted_at: row.str("deleted_at"),
    }))
}

pub async fn not_in_trash(db: &Db, from: &str, to: &str) -> Result<(), Error> {
    let trashed = db.query("SELECT name, id::text = $1 AS leaves FROM sub_accounts WHERE account_id = tenancy.account_id() AND id IN ($1::uuid, $2::uuid) AND deleted_at IS NOT NULL", madops_base::params![from, to]).await?;
    let Some(one) = trashed.first() else { return Ok(()) };
    let field = if one.bool("leaves") == Some(true) { "id" } else { "toSubAccountId" };
    Err(invalid(field, format!("{} is in the trash; restore it first, then move the number.", one.string("name"))).into())
}

pub async fn move_number(db: &Db, id: &str, to: &str, data: &Value) -> Result<Option<i64>, Error> {
    let rows = db.query("SELECT phone.move_number($1, $2, $3) AS version", &[Param::from(id), Param::from(to), jsonb(data)]).await?;
    Ok(rows.first().and_then(|row| row.str("version").and_then(|v| v.parse::<i64>().ok()).or_else(|| row.i64("version"))))
}

pub async fn number_service(db: &Db, id: &str, in_service: bool) -> Result<(), Error> {
    db.query("SELECT phone.number_service($1, $2)", &[Param::from(id), Param::from(in_service)]).await?;
    Ok(())
}

pub async fn carrier_account_of_sub(db: &Db, provider: &str, to: Option<&str>) -> Result<String, Error> {
    let rows = db.query("SELECT phone.carrier_account($1, $2) AS account", &[Param::from(to), Param::from(provider)]).await?;
    match rows.first().and_then(|row| row.str("account")) {
        Some(account) => Ok(account),
        None => Err(ToolError::invalid("That Sub-account has no carrier account yet, so the carrier has nowhere to move the number. Buy its first number there, then move this one.").into()),
    }
}

pub async fn bundle_ref_of(db: &Db, where_: &Where, bundle_id: Option<&Value>) -> Result<Option<String>, Error> {
    let Some(Value::String(bundle_id)) = bundle_id else { return Ok(None) };
    let bundle = load(db, where_, "bundle", bundle_id, LoadOptions { trash: true, lock: false }).await?;
    Ok(bundle.and_then(|b| b.data.get("ref").and_then(Value::as_str).map(str::to_owned)))
}

enum CarrierAsk {
    MoveTo(String),
    Release,
    RestoreUnder(Option<String>),
}

fn carrier_undo(carrier: PhoneCarrier, reference: String, ask: CarrierAsk) -> AfterProvider {
    Box::new(move || {
        Box::pin(async move {
            match ask {
                CarrierAsk::Release => carrier.release(&reference).await,
                CarrierAsk::RestoreUnder(bundle_ref) => {
                    if !carrier.restore(&reference, Some(&RestoreOptions { bundle_ref })).await? {
                        return Err(ToolError::invalid("The carrier no longer holds this number for us, so it cannot be put back in service.").into());
                    }
                    Ok(())
                }
                CarrierAsk::MoveTo(account) => match carrier.move_to(&reference, &account).await? {
                    madops_base::seams::declared::Done::Ok(_) => Ok(()),
                    madops_base::seams::declared::Done::Not(not) => Err(ToolError::invalid(format!("The carrier could not move the number: {}", not.reason)).into()),
                },
            }
        })
    })
}

fn before_data(before: &Value) -> Option<&JsonObject> {
    before.get("data").and_then(Value::as_object)
}

fn before_deleted(before: &Value) -> Option<&Value> {
    before.get("deletedAt").filter(|v| !v.is_null())
}

async fn sender_name_undo(db: &Db, carrier: PhoneCarrier, place: &Place, id: &str, before: &Value) -> Result<Option<AfterProvider>, Error> {
    let rows = db
        .query(
            "SELECT data ->> 'name' AS name, data ->> 'status' AS status, deleted_at FROM phone.objects WHERE account_id = $1 AND id = $2",
            &[Param::from(place.account_id.as_str()), Param::from(id)],
        )
        .await?;
    let now = rows.first().and_then(|row| if row.str("status").as_deref() == Some("active") && row.str("deleted_at").is_none() { row.str("name") } else { None });
    let name = before_data(before).and_then(|d| d.get("name")).and_then(Value::as_str);
    let back = if !before.is_null() && before_data(before).and_then(|d| d.get("status")).and_then(Value::as_str) == Some("active") && before_deleted(before).is_none() {
        name.map(str::to_owned)
    } else {
        None
    };
    if now == back || !carrier.offers("senderName") {
        return Ok(None);
    }
    let account = carrier_account_of_sub(db, carrier.provider(), Some(place.sub_account_id.as_str()).filter(|s| !s.is_empty())).await?;
    let id = id.to_owned();
    Ok(Some(Box::new(move || {
        Box::pin(async move {
            let asked = carrier.sender_name(&account, back.as_deref(), &SenderNameOptions { reference: format!("sender-name:{id}") }).await;
            match asked {
                Some(Ok(madops_base::seams::declared::Done::Ok(_))) => Ok(()),
                Some(Ok(madops_base::seams::declared::Done::Not(not))) => Err(ToolError::invalid(format!("The carrier did not take the sender name back: {}", not.reason)).into()),
                Some(Err(error)) => Err(error),
                None => Ok(()),
            }
        })
    })))
}

struct UndoRow {
    sub_account_id: Option<String>,
    kind: String,
    status: Option<String>,
    reference: Option<String>,
    deleted_at: Option<String>,
    filing: Option<String>,
    resubmissions: Option<String>,
}

async fn undo_row(db: &Db, place: &Place, id: &str) -> Result<Option<UndoRow>, Error> {
    let rows = db
        .query(
            "SELECT sub_account_id::text, kind, data ->> 'status' AS status, data ->> 'carrierRef' AS ref, deleted_at,\n            data ->> 'ref' AS filing, data -> 'asks' ->> 'resubmissions' AS resubmissions\n       FROM phone.objects WHERE account_id = $1 AND id = $2",
            &[Param::from(place.account_id.as_str()), Param::from(id)],
        )
        .await?;
    Ok(rows.first().map(|row| UndoRow {
        sub_account_id: row.str("sub_account_id"),
        kind: row.string("kind"),
        status: row.str("status"),
        reference: row.str("ref"),
        deleted_at: row.str("deleted_at"),
        filing: row.str("filing"),
        resubmissions: row.str("resubmissions"),
    }))
}

fn js_number_of(value: Option<&Value>) -> f64 {
    match value {
        None | Some(Value::Null) => 0.0,
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() { 0.0 } else { t.parse::<f64>().unwrap_or(f64::NAN) }
        }
        Some(Value::Bool(b)) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        Some(_) => f64::NAN,
    }
}

fn refiled_since(here: &UndoRow, before: &Value) -> bool {
    if here.kind != "brand" {
        return false;
    }
    let empty = JsonObject::new();
    let was = before_data(before).unwrap_or(&empty);
    let asks = was.get("asks").and_then(Value::as_object);
    let was_ref = was.get("ref").and_then(Value::as_str);
    here.filing.as_deref() != was_ref
        || js_number_of(here.resubmissions.as_ref().map(|s| Value::String(s.clone())).as_ref()) > js_number_of(asks.and_then(|a| a.get("resubmissions")))
}

fn moved_away_from(here: Option<&UndoRow>, before: &Value) -> bool {
    match here {
        None => true,
        Some(here) => here.kind == "number" && before.get("subAccountId").and_then(Value::as_str).is_some_and(|was| here.sub_account_id.as_deref() != Some(was)),
    }
}

#[async_trait]
pub trait BoughtBack: Send + Sync {
    fn move_back(&self, ctx: &Ctx, id: &str, data: &JsonObject, sub_account_id: &str, version: i64) -> AfterProvider;
    fn moved_back(&self, ctx: &Ctx, id: &str, data: &JsonObject) -> JsonObject;
    async fn hold(&self, ctx: &Ctx, id: &str, data: &JsonObject, sub_account_id: Option<&str>) -> Result<(), Error>;
    async fn repurchased(&self, ctx: &Ctx, db: &Db, id: &str, data: &JsonObject, sub_account_id: Option<&str>) -> Result<JsonObject, Error>;
}

pub fn reset_carrier_state(data: &JsonObject) -> JsonObject {
    let mut out = data.clone();
    out.insert("campaignId".into(), Value::Null);
    out.insert("tollFree".into(), Value::Null);
    out.insert("displayName".into(), Value::Null);
    out.shift_remove("registration");
    if let Some(Value::Object(address)) = out.get("emergencyAddress").cloned() {
        let mut address = address;
        address.insert("status".into(), json!("draft"));
        address.insert("rejectionReason".into(), Value::Null);
        out.insert("emergencyAddress".into(), Value::Object(address));
    }
    out
}

fn ours_billed(data: Option<&JsonObject>) -> bool {
    data.is_some_and(|d| {
        let source = d.get("source").and_then(Value::as_str);
        (source == Some("bought") || source == Some("ported")) && d.get("channel").and_then(Value::as_str) != Some("whatsapp")
    })
}

pub fn where_of(place: &Place) -> Where {
    Where::new(place.account_id.clone(), place.sub_account().map(str::to_owned))
}

fn in_service_before(before: &Value) -> bool {
    !before.is_null() && before_data(before).and_then(|d| d.get("status")).and_then(Value::as_str) == Some("active") && before_deleted(before).is_none()
}

pub struct ObjectUndo {
    pub bought_back: Option<Arc<dyn BoughtBack>>,
}

impl ObjectUndo {
    async fn carrier_of(ctx: Option<&Ctx>) -> Result<PhoneCarrier, Error> {
        crate::common::carrier_for(ctx).await
    }
}

#[async_trait]
impl RecordUndoTarget for ObjectUndo {
    fn has_provider(&self) -> bool {
        true
    }

    async fn provider(&self, db: &Db, place: &Place, id: &str, state: &Value, ctx: Option<&Ctx>) -> Result<Option<AfterProvider>, Error> {
        let before = state;
        let here = undo_row(db, place, id).await?;
        if here.as_ref().is_some_and(|h| h.kind == "sender-name") {
            let carrier = Self::carrier_of(ctx).await?;
            return sender_name_undo(db, carrier, place, id, before).await;
        }
        if moved_away_from(here.as_ref(), before) {
            let back = before.get("subAccountId").and_then(Value::as_str).map(str::to_owned).or_else(|| Some(place.sub_account_id.clone()).filter(|s| !s.is_empty()));
            if let (Some(from), Some(back)) = (reach_number(db, &place.account_id, id).await?.and_then(|n| n.sub_account_id), &back) {
                not_in_trash(db, &from, back).await?;
            }
            let Some(reference) = before_data(before).and_then(|d| d.get("carrierRef")).and_then(Value::as_str).map(str::to_owned) else { return Ok(None) };
            let carrier = Self::carrier_of(ctx).await?;
            let account = carrier_account_of_sub(db, carrier.provider(), back.as_deref()).await?;
            let moving = carrier_undo(carrier, reference, CarrierAsk::MoveTo(account));
            let (Some(bought_back), Some(ctx), Some(back_sub)) = (&self.bought_back, ctx, back) else { return Ok(Some(moving)) };
            if here.as_ref().and_then(|h| h.status.as_deref()) != Some("active") || !ours_billed(before_data(before)) {
                return Ok(Some(moving));
            }
            let version = db
                .query("SELECT version::text FROM phone.objects WHERE account_id = $1 AND id = $2", &[Param::from(place.account_id.as_str()), Param::from(id)])
                .await?
                .first()
                .and_then(|row| row.str("version"))
                .unwrap_or_else(|| "0".into());
            let data = before_data(before).cloned().unwrap_or_default();
            let after = bought_back.move_back(ctx, id, &data, &back_sub, version.parse::<i64>().unwrap_or(0));
            return Ok(Some(Box::new(move || {
                Box::pin(async move {
                    moving().await?;
                    after().await
                })
            })));
        }
        let Some(here) = here else { return Ok(None) };
        if here.kind != "number" {
            return Ok(None);
        }
        let Some(reference) = here.reference.clone() else { return Ok(None) };
        let now = here.status.as_deref() == Some("active") && here.deleted_at.is_none();
        let next = in_service_before(before);
        if now && !next {
            return Ok(Some(carrier_undo(Self::carrier_of(ctx).await?, reference, CarrierAsk::Release)));
        }
        if !now && next {
            if let (Some(bought_back), Some(ctx)) = (&self.bought_back, ctx)
                && ours_billed(before_data(before))
            {
                let data = before_data(before).cloned().unwrap_or_default();
                let sub = if place.sub_account_id.is_empty() { None } else { Some(place.sub_account_id.as_str()) };
                bought_back.hold(ctx, id, &data, sub).await?;
            }
            let bundle = bundle_ref_of(db, &where_of(place), before_data(before).and_then(|d| d.get("bundleId"))).await?;
            return Ok(Some(carrier_undo(Self::carrier_of(ctx).await?, reference, CarrierAsk::RestoreUnder(bundle))));
        }
        Ok(None)
    }

    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        let sub = if place.sub_account_id.is_empty() { Param::Null } else { Param::from(place.sub_account_id.as_str()) };
        let rows = db
            .query(
                "SELECT version FROM phone.objects WHERE account_id = $1 AND id = $2 AND (sub_account_id = $3 OR sub_account_id IS NULL) FOR UPDATE",
                &[Param::from(place.account_id.as_str()), Param::from(id), sub],
            )
            .await?;
        if let Some(row) = rows.first() {
            return Ok(row.str("version").and_then(|v| v.parse::<i64>().ok()).or_else(|| row.i64("version")));
        }
        Ok(reach_number(db, &place.account_id, id).await?.map(|moved| moved.version))
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, state: &Value, _was: Option<&Value>, ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let before = state;
        let here = undo_row(db, place, id).await?;
        if here.is_none() || moved_away_from(here.as_ref(), before) {
            let back = before.get("subAccountId").and_then(Value::as_str).map(str::to_owned).unwrap_or_else(|| place.sub_account_id.clone());
            let data = before_data(before).cloned();
            let moved = match (&self.bought_back, ctx) {
                (Some(bought_back), Some(ctx)) if ours_billed(data.as_ref()) => bought_back.moved_back(ctx, id, data.as_ref().unwrap_or(&JsonObject::new())),
                _ => data.clone().unwrap_or_default(),
            };
            let data = if data.is_none() { moved } else { reset_carrier_state(&moved) };
            let Some(version) = move_number(db, id, &back, &Value::Object(data)).await? else {
                return Err(ToolError::not_found("The number is out of your reach.").into());
            };
            if let (Some(ctx), Some(from), Some(number)) = (ctx, here.and_then(|h| h.sub_account_id), reach_number(db, &place.account_id, id).await?) {
                hand_over(ctx, &number, &from).await?;
            }
            return Ok(Restored { version, ..Restored::default() });
        }
        let Some(here) = here else { return Err(Error::other("the undo row vanished")) };
        if !before.is_null() && refiled_since(&here, before) {
            return Err(ToolError::invalid("This brand was filed with the carriers again, and a filing cannot be taken back: the carriers review it as it was filed.").into());
        }
        let in_service = here.status.as_deref() == Some("active") && here.deleted_at.is_none();
        let back_in_service = in_service_before(before);
        if here.kind == "number" && !in_service && back_in_service {
            number_service(db, id, true).await?;
        }
        let data = match (&self.bought_back, ctx) {
            (Some(bought_back), Some(ctx)) if here.kind == "number" && here.reference.is_some() && !in_service && back_in_service && ours_billed(before_data(before)) => {
                let sub = if place.sub_account_id.is_empty() { None } else { Some(place.sub_account_id.as_str()) };
                Some(bought_back.repurchased(ctx, db, id, before_data(before).unwrap_or(&JsonObject::new()), sub).await?)
            }
            _ => before_data(before).cloned(),
        };
        let leaves = here.kind == "number" && in_service && !back_in_service;
        if before.is_null() {
            let done = db
                .query(
                    "UPDATE phone.objects SET deleted_at = now(), version = version + 1 WHERE account_id = $1 AND id = $2 RETURNING version",
                    &[Param::from(place.account_id.as_str()), Param::from(id)],
                )
                .await?;
            if leaves {
                number_service(db, id, false).await?;
            }
            let version = done.first().and_then(|row| row.str("version").and_then(|v| v.parse::<i64>().ok()).or_else(|| row.i64("version"))).unwrap_or(0);
            return Ok(Restored { version, ..Restored::default() });
        }
        db.query("SAVEPOINT phone_undo", &[]).await?;
        let done = db
            .query(
                &format!("UPDATE phone.objects SET data = {SAVED_DATA}, key = $4, deleted_at = $5, version = version + 1\n         WHERE account_id = $1 AND id = $2 RETURNING version"),
                &[
                    Param::from(place.account_id.as_str()),
                    Param::from(id),
                    jsonb_object(&unmarked(&data.unwrap_or_default())),
                    Param::from(before.get("key").and_then(Value::as_str)),
                    Param::from(before.get("deletedAt").and_then(Value::as_str)),
                    ask_fields(),
                ],
            )
            .await;
        match done {
            Ok(done) => {
                db.query("RELEASE SAVEPOINT phone_undo", &[]).await?;
                if leaves {
                    number_service(db, id, false).await?;
                }
                let version = done.first().and_then(|row| row.str("version").and_then(|v| v.parse::<i64>().ok()).or_else(|| row.i64("version"))).unwrap_or(0);
                Ok(Restored { version, ..Restored::default() })
            }
            Err(error) => {
                db.query("ROLLBACK TO SAVEPOINT phone_undo", &[]).await?;
                let error = Error::from(error);
                if taken(&error) {
                    return Err(ToolError::invalid("Another one now holds what this held, so it cannot be put back.").into());
                }
                Err(error)
            }
        }
    }
}
