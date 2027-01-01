// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap};

use async_trait::async_trait;
use madops_base::context::{ChangeLine, Ctx};
use madops_base::db::{Db, Param, database_now};
use madops_base::error::{Error, ToolError};
use madops_base::indexmap::IndexMap;
use madops_base::json::{JsonObject, iso_ms, stringify};
use madops_base::record::{
    Attachments, FieldDef, LoadFields, LoadedRecord, Place, RecordInfo, RecordTable, RecordUndoTarget, Restored, SaveOptions, SharedState, StateChange, UndoItem, bump_versions,
    find_records, hidden_keys, invalid, load_fields, lock_records, row_snapshot, rows, save_states, set_attachments, state_of, tag_out, tags_by_ids, text, values_by_key,
};
use madops_base::tool::BoxFuture;
use madops_base::visibility::RecordVisibility;
use serde_json::{Map, Value, json};
use madops_base::json::object_of;

pub const KIND: &str = "company";

#[derive(Clone, Debug, PartialEq)]
pub struct Typed {
    pub name: String,
    pub domain: Option<String>,
    pub phone: Option<String>,
    pub email: Option<String>,
    pub city: Option<String>,
    pub address: Option<Value>,
    pub tax_number: Option<String>,
    pub auto_created: bool,
}

fn opt_str(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(str::to_owned)
}

impl Typed {
    pub fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "domain": self.domain,
            "phone": self.phone,
            "email": self.email,
            "city": self.city,
            "address": self.address,
            "taxNumber": self.tax_number,
            "autoCreated": self.auto_created,
        })
    }

    pub fn from_json(value: &Value) -> Self {
        Self {
            name: opt_str(value.get("name")).unwrap_or_default(),
            domain: opt_str(value.get("domain")),
            phone: opt_str(value.get("phone")),
            email: opt_str(value.get("email")),
            city: opt_str(value.get("city")),
            address: value.get("address").filter(|a| !a.is_null()).cloned(),
            tax_number: opt_str(value.get("taxNumber")),
            auto_created: value.get("autoCreated") == Some(&Value::Bool(true)),
        }
    }

    pub fn standard(&self, field: &str) -> Value {
        match field {
            "name" => Value::String(self.name.clone()),
            "domain" => json!(self.domain),
            "phone" => json!(self.phone),
            "email" => json!(self.email),
            "city" => json!(self.city),
            "address" => self.address.clone().unwrap_or(Value::Null),
            "taxNumber" => json!(self.tax_number),
            _ => Value::Null,
        }
    }

    pub fn set_standard(&mut self, field: &str, value: &Value) {
        let text = || value.as_str().map(str::to_owned);
        match field {
            "name" => self.name = text().unwrap_or_default(),
            "domain" => self.domain = text(),
            "phone" => self.phone = text(),
            "email" => self.email = text(),
            "city" => self.city = text(),
            "address" => self.address = (!value.is_null()).then(|| value.clone()),
            "taxNumber" => self.tax_number = text(),
            _ => {}
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct CompanyRow {
    pub id: String,
    pub typed: Typed,
    pub trashed_with: Vec<String>,
}

const COLUMNS: &str = "id, name, domain, phone, email, city, address, tax_number, auto_created, trashed_with";

fn columns() -> String {
    COLUMNS.to_owned()
}

fn to_row(row: &Value) -> CompanyRow {
    CompanyRow {
        id: opt_str(row.get("id")).unwrap_or_default(),
        typed: Typed {
            name: opt_str(row.get("name")).unwrap_or_default(),
            domain: opt_str(row.get("domain")),
            phone: opt_str(row.get("phone")),
            email: opt_str(row.get("email")),
            city: opt_str(row.get("city")),
            address: row.get("address").filter(|a| !a.is_null()).cloned(),
            tax_number: opt_str(row.get("tax_number")),
            auto_created: row.get("auto_created") == Some(&Value::Bool(true)),
        },
        trashed_with: row.get("trashed_with").and_then(Value::as_array).map_or_else(Vec::new, |a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()),
    }
}

pub const COMPANY_TABLE: RecordTable<CompanyRow> = RecordTable { table: "companies", columns, convert: to_row };

pub async fn load_rows(db: &Db, place: &Place, ids: &[String]) -> Result<IndexMap<String, CompanyRow>, Error> {
    COMPANY_TABLE.load(db, place, ids, false).await
}

pub async fn insert_companies(db: &Db, place: &Place, companies: &[(String, Typed)]) -> Result<Vec<RecordInfo>, Error> {
    if companies.is_empty() {
        return Ok(Vec::new());
    }
    let set: Vec<Value> = companies
        .iter()
        .map(|(id, t)| json!({ "id": id, "name": t.name, "domain": t.domain, "phone": t.phone, "email": t.email, "city": t.city, "address": t.address, "tax_number": t.tax_number, "auto_created": t.auto_created }))
        .collect();
    COMPANY_TABLE
        .insert(
            db,
            "(sub_account_id, account_id, id, name, domain, phone, email, city, address, tax_number, auto_created)
     SELECT $1, $2, x.id, x.name, x.domain, x.phone, x.email, x.city, x.address, x.tax_number, x.auto_created
     FROM jsonb_to_recordset($3::jsonb) AS x(id uuid, name text, domain text, phone text, email text, city text, address jsonb, tax_number text, auto_created boolean)",
            &[text(&place.sub_account_id), text(&place.account_id), text(stringify(&Value::Array(set)))],
        )
        .await
}

pub async fn write_typed(db: &Db, place: &Place, id: &str, t: &Typed) -> Result<(), Error> {
    db.query(
        "UPDATE companies SET name = $4, domain = $5, phone = $6, email = $7, city = $8, address = $9, auto_created = $10, tax_number = $11
     WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(id),
            text(&t.name),
            Param::from(t.domain.clone()),
            Param::from(t.phone.clone()),
            Param::from(t.email.clone()),
            Param::from(t.city.clone()),
            Param::from(t.address.as_ref().map(stringify)),
            Param::from(t.auto_created),
            Param::from(t.tax_number.clone()),
        ],
    )
    .await?;
    Ok(())
}

pub struct CompanyState<'a> {
    pub typed: &'a Typed,
    pub shared: &'a SharedState,
    pub version: i64,
    pub attached: Option<&'a Attachments>,
}

pub fn company_snapshot(state: &CompanyState<'_>) -> JsonObject {
    let mut out = Map::new();
    if let Value::Object(typed) = state.typed.to_json() {
        out.extend(typed);
    }
    if let Value::Object(shared) = state_of(state.shared).to_json() {
        out.extend(shared);
    }
    if let Some(attached) = state.attached {
        out.insert("attached".into(), serde_json::to_value(attached).unwrap_or(Value::Null));
    }
    row_snapshot("public.companies", &out)
}

pub fn log_company(ctx: &Ctx, id: &str, before: Option<&CompanyState<'_>>, after: &CompanyState<'_>) {
    ctx.activity.change(ChangeLine::new(KIND, id, before.map(company_snapshot), Some(company_snapshot(after)), before.map(|b| b.version), after.version));
}

pub fn empty_state() -> SharedState {
    SharedState::default()
}

pub async fn contact_counts(db: &Db, place: &Place, ids: &[String], visibility: &RecordVisibility) -> Result<HashMap<String, i64>, Error> {
    let mut out = HashMap::new();
    if ids.is_empty() {
        return Ok(out);
    }
    if visibility.only_assigned && visibility.viewer_id.is_none() {
        return Ok(out);
    }
    let seen = if visibility.only_assigned {
        "AND (EXISTS (SELECT 1 FROM record_state s WHERE s.sub_account_id = o.sub_account_id AND s.account_id = o.account_id AND s.record_id = o.id AND s.owner_id = $4::uuid)
            OR EXISTS (SELECT 1 FROM record_followers f WHERE f.sub_account_id = o.sub_account_id AND f.account_id = o.account_id AND f.record_id = o.id AND f.user_id = $4::uuid))"
    } else {
        "AND $4::uuid IS NULL"
    };
    let companies = "unnest($3::uuid[]) AS c(id)";
    let linked = "l.sub_account_id = $1 AND l.account_id = $2 AND l.deleted_at IS NULL AND (l.from_id = c.id OR l.to_id = c.id)";
    let contacts = format!(
        "JOIN records o ON o.sub_account_id = l.sub_account_id AND o.account_id = l.account_id
    AND o.id = CASE WHEN l.from_id = c.id THEN l.to_id ELSE l.from_id END AND o.kind = 'contact' AND o.deleted_at IS NULL {seen}"
    );
    let sql = if ids.len() <= 500 {
        format!("SELECT c.id, (SELECT count(DISTINCT o.id) FROM record_links l {contacts} WHERE {linked}) AS n FROM {companies}")
    } else {
        format!("SELECT c.id, count(DISTINCT o.id) AS n FROM {companies} JOIN record_links l ON {linked} {contacts} GROUP BY c.id")
    };
    let viewer = if visibility.only_assigned { visibility.viewer_id.clone() } else { None };
    let found = rows(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), Param::array(ids), Param::from(viewer)]).await?;
    for row in found {
        out.insert(row.string("id"), row.str("n").and_then(|n| n.parse::<i64>().ok()).unwrap_or(0));
    }
    Ok(out)
}

const STANDARD_COLUMNS: [&str; 10] = ["name", "domain", "phone", "email", "city", "taxNumber", "ownerId", "followerIds", "createdAt", "contactCount"];

const KEPT: [&str; 10] = ["id", "version", "ownerId", "followerIds", "tags", "fields", "autoCreated", "contactCount", "createdAt", "deletedAt"];

pub fn hidden_own(hidden: &BTreeSet<String>) -> BTreeSet<String> {
    hidden.iter().filter(|key| !KEPT.contains(&key.as_str())).cloned().collect()
}

pub fn refuse_hidden(input: &Value, hidden: &BTreeSet<String>, path: &str) -> Result<(), ToolError> {
    let unseen = hidden_own(hidden);
    if let Value::Object(map) = input {
        for (key, _) in map {
            if unseen.contains(key) {
                return Err(invalid(format!("{path}{key}"), format!("There is no field \"{key}\".")));
            }
        }
    }
    Ok(())
}

pub fn without_hidden(value: Map<String, Value>, hidden: &BTreeSet<String>) -> Map<String, Value> {
    let gone = hidden_own(hidden);
    if gone.is_empty() {
        return value;
    }
    value.into_iter().filter(|(key, _)| !gone.contains(key)).collect()
}

#[allow(clippy::too_many_arguments)]
pub fn company_out(
    record: &RecordInfo,
    row: &CompanyRow,
    defs: &[FieldDef],
    hidden: &BTreeSet<String>,
    tags: &HashMap<String, Value>,
    contact_count: i64,
    extra: Option<&Map<String, Value>>,
    columns: &[String],
) -> Value {
    let mut fields = values_by_key(defs, &record.fields, hidden);
    let mut standard = object_of(row.typed.to_json());
    standard.insert("ownerId".into(), json!(record.owner_id));
    standard.insert("followerIds".into(), json!(record.follower_ids));
    standard.insert("createdAt".into(), json!(record.created_at));
    standard.insert("contactCount".into(), json!(contact_count));
    let standard = without_hidden(standard, hidden);
    for column in columns {
        if STANDARD_COLUMNS.contains(&column.as_str()) && standard.contains_key(column) && !fields.contains_key(column) {
            fields.insert(column.clone(), standard.get(column).cloned().unwrap_or(Value::Null));
        }
    }
    if let Some(extra) = extra {
        for (k, v) in extra {
            fields.insert(k.clone(), v.clone());
        }
    }
    let t = &row.typed;
    let out = object_of(json!({
        "id": record.id,
        "version": record.version,
        "name": t.name,
        "domain": t.domain,
        "phone": t.phone,
        "email": t.email,
        "city": t.city,
        "address": t.address,
        "taxNumber": t.tax_number,
        "ownerId": record.owner_id,
        "followerIds": record.follower_ids,
        "tags": record.tag_ids.iter().filter_map(|id| tags.get(id).cloned()).collect::<Vec<_>>(),
        "fields": Value::Object(fields),
        "autoCreated": t.auto_created,
        "contactCount": contact_count,
        "createdAt": record.created_at,
        "deletedAt": record.deleted_at,
    }));
    Value::Object(without_hidden(out, hidden))
}

pub enum Source<'a> {
    Ids(&'a [String]),
    Loaded(LoadedRecord<CompanyRow>),
}

#[derive(Default)]
pub struct ReadOptions<'a> {
    pub fields: Option<&'a [FieldDef]>,
    pub columns: &'a [String],
    pub extra: Option<&'a IndexMap<String, Map<String, Value>>>,
}

pub async fn read_companies(db: &Db, place: &Place, source: Source<'_>, visibility: &RecordVisibility, options: ReadOptions<'_>) -> Result<Vec<Value>, Error> {
    let read = match source {
        Source::Ids(ids) => COMPANY_TABLE.read(db, place, ids).await?,
        Source::Loaded(loaded) => {
            let row_id = loaded.row.id.clone();
            COMPANY_TABLE.read_loaded(loaded.record, &row_id, loaded.row)?
        }
    };
    if read.ids.is_empty() {
        return Ok(Vec::new());
    }
    let defs: Vec<FieldDef> = match options.fields {
        Some(fields) => fields.iter().filter(|d| d.deleted_at.is_none()).cloned().collect(),
        None => load_fields(db, place, Some(KIND), LoadFields::default()).await?,
    };
    let hidden = hidden_keys(&defs, visibility);
    let mut tag_ids: Vec<String> = Vec::new();
    for record in read.records.values() {
        for id in &record.tag_ids {
            if !tag_ids.contains(id) {
                tag_ids.push(id.clone());
            }
        }
    }
    let tags: HashMap<String, Value> = tags_by_ids(db, place, &tag_ids, false).await?.iter().filter(|t| t.deleted_at.is_none()).map(|t| (t.id.clone(), tag_out(t))).collect();
    let counts = contact_counts(db, place, &read.ids, visibility).await?;
    let mut out = Vec::new();
    for id in &read.ids {
        let (Some(record), Some(row)) = (read.records.get(id), read.rows.get(id)) else { continue };
        if record.kind != KIND {
            continue;
        }
        out.push(company_out(record, row, &defs, &hidden, &tags, counts.get(id).copied().unwrap_or(0), options.extra.and_then(|e| e.get(id)), options.columns));
    }
    Ok(out)
}

pub async fn read_company(db: &Db, place: &Place, source: Source<'_>, visibility: &RecordVisibility) -> Result<Value, Error> {
    let id = match &source {
        Source::Ids(ids) => ids.first().cloned().unwrap_or_default(),
        Source::Loaded(loaded) => loaded.record.id.clone(),
    };
    read_companies(db, place, source, visibility, ReadOptions::default()).await?.into_iter().next().ok_or_else(|| Error::other(format!("the Company {id} has no row")))
}

pub fn describe_typed(typed: &Typed, hidden: &BTreeSet<String>) -> String {
    let t = without_hidden(object_of(typed.to_json()), hidden);
    let text = |key: &str| t.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
    let mut parts: Vec<String> = Vec::new();
    if let Some(name) = t.get("name").and_then(Value::as_str) {
        parts.push(name.to_owned());
    }
    for (key, word) in [("domain", "domain"), ("phone", "phone"), ("email", "email"), ("city", "city"), ("taxNumber", "tax number")] {
        if let Some(value) = text(key) {
            parts.push(format!("{word} {value}"));
        }
    }
    if let Some(address) = t.get("address").filter(|a| a.is_object()) {
        let mut bits: Vec<String> = address.get("lines").and_then(Value::as_array).map_or_else(Vec::new, |l| l.iter().filter_map(Value::as_str).map(str::to_owned).collect());
        for key in ["postalCode", "region", "country"] {
            if let Some(value) = address.get(key).and_then(Value::as_str) {
                bits.push(value.to_owned());
            }
        }
        let bits: Vec<String> = bits.into_iter().filter(|b| !b.is_empty()).collect();
        parts.push(format!("address {}", bits.join(", ")));
    }
    parts.join("; ")
}

pub fn defs_of(defs: Vec<FieldDef>) -> impl Fn(String) -> BoxFuture<Result<Vec<FieldDef>, Error>> + Send + Sync {
    move |_| {
        let defs = defs.clone();
        Box::pin(async move { Ok(defs) })
    }
}

fn is_snapshot(value: &Value) -> bool {
    value.is_object() && value.get("name").is_some_and(Value::is_string) && value.get("domain").is_some()
}

async fn put_shared(db: &Db, place: &Place, record: &RecordInfo, next: SharedState) -> Result<i64, Error> {
    let defs = load_fields(db, place, Some(KIND), LoadFields::default()).await?;
    let lines = save_states(db, place, &[StateChange { record: record.clone(), next }], &defs_of(defs), SaveOptions { follow: None, owners: Some(false) }).await?;
    if let Some(line) = lines.first() {
        return Ok(line.version_after);
    }
    Ok(bump_versions(db, place, std::slice::from_ref(&record.id)).await?.get(&record.id).copied().unwrap_or(record.version + 1))
}

fn strings_of(value: &Value) -> Option<Vec<String>> {
    match value {
        Value::Array(items) => Some(items.iter().filter_map(Value::as_str).map(str::to_owned).collect()),
        _ => None,
    }
}

pub struct CompanyUndo;

#[async_trait]
impl RecordUndoTarget for CompanyUndo {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        Ok(lock_records(db, place, &[record_id.to_owned()]).await?.get(record_id).copied())
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let record = find_records(db, place, &[record_id.to_owned()], true).await?.get(record_id).cloned();
        let Some(record) = record else { return Err(Error::other(format!("the Company {record_id} is gone"))) };
        if state.is_null() {
            let deleted_at = match &record.deleted_at {
                Some(at) => at.clone(),
                None => iso_ms(database_now(db).await?),
            };
            let next = SharedState { deleted_at: Some(deleted_at), ..state_of(&record.shared()) };
            return Ok(Restored { version: put_shared(db, place, &record, next).await?, also_changed: None, put: None });
        }
        if !is_snapshot(state) {
            return Err(Error::other(format!("a company line of {record_id} holds no Company")));
        }
        write_typed(db, place, record_id, &Typed::from_json(state)).await?;
        if let Some(attached) = state.get("attached").filter(|a| !a.is_null()) {
            let attached: Attachments = serde_json::from_value(attached.clone()).map_err(|e| Error::other(format!("a company line of {record_id} holds unreadable attachments: {e}")))?;
            set_attachments(db, place, record_id, &attached).await?;
        }
        let shared = SharedState {
            owner_id: match state.get("ownerId") {
                None => record.owner_id.clone(),
                Some(owner) => owner.as_str().map(str::to_owned),
            },
            follower_ids: state.get("followerIds").and_then(strings_of).unwrap_or_else(|| record.follower_ids.clone()),
            tag_ids: state.get("tagIds").and_then(strings_of).unwrap_or_else(|| record.tag_ids.clone()),
            fields: match state.get("fields") {
                Some(Value::Object(fields)) => fields.clone(),
                _ => record.fields.clone(),
            },
            deleted_at: state.get("deletedAt").and_then(Value::as_str).map(str::to_owned),
        };
        Ok(Restored { version: put_shared(db, place, &record, shared).await?, also_changed: None, put: None })
    }

    async fn describe(&self, db: &Db, place: &Place, record_id: &str, visibility: &RecordVisibility) -> Result<Option<String>, Error> {
        let row = load_rows(db, place, &[record_id.to_owned()]).await?.get(record_id).cloned();
        Ok(Some(match row {
            Some(row) => format!("it is now {}", describe_typed(&row.typed, &hidden_keys(&load_fields(db, place, Some(KIND), LoadFields::default()).await?, visibility))),
            None => "it is gone".to_owned(),
        }))
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        crate::company::refuse_domain_clashes_after_undo(ctx, place, items).await
    }
}
