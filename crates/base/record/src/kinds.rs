// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashSet};
use std::sync::{Arc, LazyLock, RwLock};

use indexmap::IndexMap;
use madops_base_core::db::{Db, Param};
use madops_base_core::error::Error;
use madops_base_core::tool::BoxFuture;
use madops_base_core::visibility::RecordVisibility;
use serde_json::{Map, Value};

use crate::fields::{LoadFields, hidden_keys, load_fields};
use crate::util::{Place, rows, text};

#[derive(Clone, Debug, PartialEq)]
pub struct ValueTable {
    pub table: String,
    pub record: String,
    pub value: String,
    pub kind: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Figure {
    pub column: String,
    pub money: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BesideField {
    pub table: String,
    pub record: String,
    pub value: String,
    pub missing: f64,
    pub lines: String,
}

pub type Pairs<T> = Vec<(String, T)>;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct KindSpec {
    pub module: String,
    pub word: String,
    pub words: String,
    pub table: Option<String>,
    pub columns: Pairs<String>,
    pub readable: Pairs<String>,
    pub name: Option<String>,
    pub name_parts: Option<Vec<Vec<String>>>,
    pub date_columns: Vec<String>,
    pub list_columns: Pairs<String>,
    pub folded: Pairs<String>,
    pub value_tables: Pairs<ValueTable>,
    pub searched: Vec<String>,
    pub number_columns: Vec<String>,
    pub money_columns: Vec<String>,
    pub boolean_columns: Vec<String>,
    pub time_columns: Vec<String>,
    pub lowercase_columns: Vec<String>,
    pub uuid_columns: Vec<String>,
    pub array_columns: Vec<String>,
    pub state_name: Option<String>,
    pub name_field_id: Option<String>,
    pub key: Option<String>,
    pub references: Pairs<String>,
    pub no_custom_fields: bool,
    pub figures: Pairs<Figure>,
    pub logged: Pairs<Vec<String>>,
    pub sort_snapshot_keys: Pairs<String>,
    pub beside: Pairs<BesideField>,
}

pub fn own<'a, T>(pairs: &'a [(String, T)], key: &str) -> Option<&'a T> {
    pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

impl KindSpec {
    pub fn column(&self, field: &str) -> Option<&String> {
        own(&self.columns, field)
    }

    pub fn from_json(value: &Value) -> Self {
        let s = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
        let list = |key: &str| value.get(key).and_then(Value::as_array).map_or_else(Vec::new, |a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect());
        let pairs = |key: &str| -> Vec<(String, Value)> { value.get(key).and_then(Value::as_object).map_or_else(Vec::new, |m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect()) };
        let strings = |key: &str| pairs(key).into_iter().filter_map(|(k, v)| v.as_str().map(|t| (k, t.to_owned()))).collect::<Vec<_>>();
        let field = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).unwrap_or("").to_owned();
        Self {
            module: s("module").unwrap_or_default(),
            word: s("word").unwrap_or_default(),
            words: s("words").unwrap_or_default(),
            table: s("table"),
            columns: strings("columns"),
            readable: strings("readable"),
            name: s("name"),
            name_parts: value.get("nameParts").and_then(Value::as_array).map(|parts| {
                parts.iter().map(|p| p.as_array().map_or_else(Vec::new, |a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())).collect()
            }),
            date_columns: list("dateColumns"),
            list_columns: strings("listColumns"),
            folded: strings("folded"),
            value_tables: pairs("valueTables")
                .into_iter()
                .map(|(k, v)| (k, ValueTable { table: field(&v, "table"), record: field(&v, "record"), value: field(&v, "value"), kind: v.get("kind").and_then(Value::as_str).map(str::to_owned) }))
                .collect(),
            searched: list("searched"),
            number_columns: list("numberColumns"),
            money_columns: list("moneyColumns"),
            boolean_columns: list("booleanColumns"),
            time_columns: list("timeColumns"),
            lowercase_columns: list("lowercaseColumns"),
            uuid_columns: list("uuidColumns"),
            array_columns: list("arrayColumns"),
            state_name: s("stateName"),
            name_field_id: s("nameFieldId"),
            key: s("key"),
            references: strings("references"),
            no_custom_fields: value.get("noCustomFields") == Some(&Value::Bool(true)),
            figures: pairs("figures").into_iter().map(|(k, v)| (k, Figure { column: field(&v, "column"), money: v.get("money") == Some(&Value::Bool(true)) })).collect(),
            logged: pairs("logged")
                .into_iter()
                .map(|(k, v)| (k, v.as_array().map_or_else(Vec::new, |a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())))
                .collect(),
            sort_snapshot_keys: strings("sortSnapshotKeys"),
            beside: pairs("beside")
                .into_iter()
                .map(|(k, v)| {
                    (
                        k,
                        BesideField {
                            table: field(&v, "table"),
                            record: field(&v, "record"),
                            value: field(&v, "value"),
                            missing: v.get("missing").and_then(Value::as_f64).unwrap_or(0.0),
                            lines: field(&v, "lines"),
                        },
                    )
                })
                .collect(),
        }
    }
}

pub static KINDS: LazyLock<Vec<(String, Arc<KindSpec>)>> = LazyLock::new(|| {
    let all: Vec<(String, Value)> = serde_json::from_str(include_str!("kinds.json")).unwrap_or_default();
    all.into_iter().map(|(name, spec)| (name, Arc::new(KindSpec::from_json(&spec)))).collect()
});

static CUSTOM: LazyLock<Arc<KindSpec>> =
    LazyLock::new(|| Arc::new(KindSpec { module: "custom-objects".into(), word: "record".into(), words: "records".into(), ..KindSpec::default() }));

pub fn built_in(kind: &str) -> Option<Arc<KindSpec>> {
    KINDS.iter().find(|(name, _)| name == kind).map(|(_, spec)| spec.clone())
}

pub fn kind_spec(kind: &str) -> Arc<KindSpec> {
    built_in(kind).unwrap_or_else(|| CUSTOM.clone())
}

pub type KindResolver = Arc<dyn Fn(Db, Place, String) -> BoxFuture<Result<Option<Arc<KindSpec>>, Error>> + Send + Sync>;

static RESOLVERS: RwLock<Vec<(String, KindResolver)>> = RwLock::new(Vec::new());

pub fn register_kinds(prefix: &str, resolve: KindResolver) {
    let mut held = RESOLVERS.write().unwrap_or_else(std::sync::PoisonError::into_inner);
    match held.iter_mut().find(|(p, _)| p == prefix) {
        Some(slot) => slot.1 = resolve,
        None => held.push((prefix.to_owned(), resolve)),
    }
}

fn resolvers() -> Vec<(String, KindResolver)> {
    RESOLVERS.read().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
}

pub async fn resolve_kind(db: &Db, place: &Place, kind: &str) -> Result<Arc<KindSpec>, Error> {
    Ok(kind_in(db, place, kind).await?.unwrap_or_else(|| CUSTOM.clone()))
}

pub async fn kind_in(db: &Db, place: &Place, kind: &str) -> Result<Option<Arc<KindSpec>>, Error> {
    if let Some(known) = built_in(kind) {
        return Ok(Some(known));
    }
    for (prefix, resolve) in resolvers() {
        if !kind.starts_with(&prefix) {
            continue;
        }
        if let Some(found) = resolve(db.clone(), place.clone(), kind.to_owned()).await? {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

pub fn is_record_kind(kind: &str) -> bool {
    built_in(kind).is_some() || resolvers().iter().any(|(prefix, _)| kind.starts_with(prefix))
}

const LOGGED_KEPT: [&str; 13] = ["id", "version", "kind", "objectId", "ownerId", "followerIds", "tagIds", "tags", "fields", "attached", "createdAt", "deletedAt", "sharedState"];

pub fn logged_seen(kind: Option<&str>, snapshot: &Value, hidden: &BTreeSet<String>, hidden_ids: &BTreeSet<String>) -> Value {
    if hidden.is_empty() && hidden_ids.is_empty() {
        return snapshot.clone();
    }
    let mut gone: HashSet<String> = HashSet::new();
    let carried = kind.and_then(built_in);
    for key in hidden {
        gone.insert(key.clone());
        if let Some(spec) = &carried {
            for other in own(&spec.logged, key).into_iter().flatten() {
                gone.insert(other.clone());
            }
        }
    }
    for key in LOGGED_KEPT {
        gone.remove(key);
    }
    fn walk(value: &Value, top: bool, gone: &HashSet<String>, hidden: &BTreeSet<String>, hidden_ids: &BTreeSet<String>) -> Value {
        match value {
            Value::Array(items) => Value::Array(items.iter().map(|item| walk(item, false, gone, hidden, hidden_ids)).collect()),
            Value::Object(map) => {
                let mut out = Map::new();
                for (key, inner) in map {
                    if gone.contains(key) {
                        continue;
                    }
                    if top && key == "fields" {
                        if let Value::Object(fields) = inner {
                            out.insert(key.clone(), Value::Object(fields.iter().filter(|(id, _)| !hidden_ids.contains(*id) && !hidden.contains(*id)).map(|(k, v)| (k.clone(), v.clone())).collect()));
                            continue;
                        }
                    }
                    out.insert(key.clone(), walk(inner, false, gone, hidden, hidden_ids));
                }
                Value::Object(out)
            }
            other => other.clone(),
        }
    }
    walk(snapshot, true, &gone, hidden, hidden_ids)
}

pub const SHARED_FIELDS: [&str; 4] = ["ownerId", "followerIds", "tags", "createdAt"];

pub fn standard_fields(kind: &str) -> Vec<String> {
    SHARED_FIELDS.iter().map(|f| (*f).to_owned()).chain(kind_spec(kind).columns.iter().map(|(k, _)| k.clone())).collect()
}

static TABLES: LazyLock<RwLock<HashSet<String>>> = LazyLock::new(|| RwLock::new(HashSet::new()));

fn table_known(table: &str) -> bool {
    TABLES.read().unwrap_or_else(std::sync::PoisonError::into_inner).contains(table)
}

pub async fn read_kind_tables(db: &Db) -> Result<(), Error> {
    let missing: Vec<String> = KINDS.iter().filter_map(|(_, spec)| spec.table.clone()).filter(|t| !table_known(t)).collect();
    if missing.is_empty() {
        return Ok(());
    }
    let found = rows(
        db,
        "SELECT name, to_regclass(CASE WHEN strpos(name, '.') > 0 THEN name ELSE 'public.' || name END) IS NOT NULL AS found FROM unnest($1::text[]) AS t(name)",
        &[Param::array(&missing)],
    )
    .await?;
    let mut held = TABLES.write().unwrap_or_else(std::sync::PoisonError::into_inner);
    for row in found {
        if row.bool("found") == Some(true) {
            held.insert(row.string("name"));
        }
    }
    Ok(())
}

pub async fn typed_table(db: &Db, kind: &str) -> Result<Option<String>, Error> {
    let Some(table) = kind_spec(kind).table.clone() else { return Ok(None) };
    if table_known(&table) {
        return Ok(Some(table));
    }
    let relation = if table.contains('.') { table.clone() } else { format!("public.{table}") };
    let found = rows(db, "SELECT to_regclass($1) IS NOT NULL AS found", &[text(relation)]).await?;
    if found.first().and_then(|r| r.bool("found")) == Some(true) {
        TABLES.write().unwrap_or_else(std::sync::PoisonError::into_inner).insert(table.clone());
        return Ok(Some(table));
    }
    Ok(None)
}

pub async fn record_names(db: &Db, sub_account_id: &str, ids: &[String], seen_by: Option<&RecordVisibility>) -> Result<IndexMap<String, String>, Error> {
    let mut names: IndexMap<String, String> = IndexMap::new();
    if ids.is_empty() {
        return Ok(names);
    }
    let found = rows(db, "SELECT id, kind, account_id FROM records WHERE sub_account_id = $1 AND id = ANY ($2::uuid[])", &[text(sub_account_id), Param::array(ids)]).await?;
    let mut by_kind: IndexMap<String, Vec<String>> = IndexMap::new();
    for row in &found {
        by_kind.entry(row.string("kind")).or_default().push(row.string("id"));
    }
    let account_id = found.first().map(|r| r.string("account_id"));
    for (kind, kind_ids) in by_kind {
        let place = account_id.as_ref().map(|a| Place::new(sub_account_id, a.clone()));
        let spec = match &place {
            None => kind_spec(&kind),
            Some(place) => resolve_kind(db, place, &kind).await?,
        };
        let defs = match (seen_by, &place) {
            (Some(_), Some(place)) => load_fields(db, place, Some(&kind), LoadFields::default()).await?,
            _ => Vec::new(),
        };
        let all_hidden = seen_by.is_some() && place.is_none();
        let hidden = match (seen_by, &place) {
            (Some(seen), Some(_)) => Some(hidden_keys(&defs, seen)),
            _ => None,
        };
        let hides = |field: Option<&str>| all_hidden || hidden.as_ref().is_some_and(|h| field.is_some_and(|f| h.contains(f)));
        let name_field = spec.name_field_id.as_ref().and_then(|id| defs.iter().find(|d| &d.id == id)).map(|d| d.key.clone());
        let name_hidden = all_hidden || hides(name_field.as_deref());
        if let Some(state_name) = &spec.state_name {
            if !name_hidden {
                let named = rows(
                    db,
                    &format!("SELECT s.record_id AS id, {state_name} AS name FROM record_state s WHERE s.sub_account_id = $1 AND s.record_id = ANY ($2::uuid[])"),
                    &[text(sub_account_id), Param::array(&kind_ids)],
                )
                .await?;
                for row in named {
                    if let Some(name) = row.str("name").filter(|n| !n.is_empty()) {
                        names.insert(row.string("id"), name);
                    }
                }
            }
        }
        let table = typed_table(db, &kind).await?;
        if let (Some(table), Some(name)) = (&table, &spec.name) {
            let parts = spec.name_parts.as_ref();
            if let Some(parts) = parts.filter(|parts| parts.iter().any(|part| part.iter().any(|f| hides(Some(f))))) {
                for (id, name) in visible_names(db, table, &spec, sub_account_id, &kind_ids, parts, &|f| hides(Some(f))).await? {
                    names.insert(id, name);
                }
            } else {
                let named = rows(
                    db,
                    &format!("SELECT t.id, {name} AS name FROM {table} t WHERE t.sub_account_id = $1 AND t.id = ANY ($2::uuid[])"),
                    &[text(sub_account_id), Param::array(&kind_ids)],
                )
                .await?;
                for row in named {
                    if let Some(name) = row.str("name").filter(|n| !n.is_empty()) {
                        names.insert(row.string("id"), name);
                    }
                }
            }
        }
        for id in kind_ids {
            if !names.contains_key(&id) {
                names.insert(id, format!("this {}", spec.word));
            }
        }
    }
    Ok(names)
}

fn is_plain_column(column: &str) -> bool {
    let mut chars = column.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase() || c == '_') && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

async fn visible_names(
    db: &Db,
    table: &str,
    spec: &KindSpec,
    sub_account_id: &str,
    ids: &[String],
    parts: &[Vec<String>],
    hides: &(dyn Fn(&str) -> bool + Sync),
) -> Result<Vec<(String, String)>, Error> {
    let mut out: IndexMap<String, String> = IndexMap::new();
    let mut fields: Vec<String> = Vec::new();
    for field in parts.iter().flatten() {
        if !fields.contains(field) && !hides(field) && is_plain_column(spec.column(field).map_or("", String::as_str)) {
            fields.push(field.clone());
        }
    }
    if fields.is_empty() {
        return Ok(Vec::new());
    }
    let select: String = fields.iter().enumerate().map(|(i, f)| format!(", t.{} AS f{i}", spec.column(f).map_or("", String::as_str))).collect();
    let found = rows(db, &format!("SELECT t.id{select} FROM {table} t WHERE t.sub_account_id = $1 AND t.id = ANY ($2::uuid[])"), &[text(sub_account_id), Param::array(ids)]).await?;
    for row in found {
        let value = |field: &str| -> String {
            match fields.iter().position(|f| f == field) {
                Some(at) => row.value(&format!("f{at}")).as_str().unwrap_or("").to_owned(),
                None => String::new(),
            }
        };
        for part in parts {
            let name = part.iter().map(|f| value(f)).collect::<Vec<_>>().join(" ");
            let name = madops_base_shared::js::trim(&name).to_owned();
            if !name.is_empty() {
                out.insert(row.string("id"), name);
                break;
            }
        }
    }
    Ok(out.into_iter().collect())
}

pub async fn standard_values(db: &Db, place: &Place, kind: &str, ids: &[String], fields: &[String], trash: bool) -> Result<IndexMap<String, Map<String, Value>>, Error> {
    let mut out = IndexMap::new();
    let spec = kind_spec(kind);
    let mut columns: Pairs<String> = spec.readable.clone();
    for (k, v) in &spec.columns {
        match columns.iter_mut().find(|(c, _)| c == k) {
            Some(slot) => slot.1 = v.clone(),
            None => columns.push((k.clone(), v.clone())),
        }
    }
    let table = typed_table(db, kind).await?;
    let Some(table) = table.filter(|_| !ids.is_empty()) else { return Ok(out) };
    let wanted: Vec<&String> = fields.iter().filter(|f| own(&columns, f).is_some()).collect();
    let select: String = wanted
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let column = own(&columns, f).map_or("", String::as_str);
            if column.starts_with('(') { format!(", {column} AS f{i}") } else { format!(", tt.{column} AS f{i}") }
        })
        .collect();
    let found = rows(
        db,
        &format!(
            "SELECT tt.id{select} FROM {table} tt
      WHERE tt.sub_account_id = $1 AND tt.account_id = $2 AND tt.id = ANY ($3::uuid[])
        AND (SELECT r.kind FROM records r
              WHERE r.sub_account_id = tt.sub_account_id AND r.account_id = tt.account_id AND r.id = tt.id{}) = $4",
            if trash { "" } else { " AND r.deleted_at IS NULL" }
        ),
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(ids), text(kind)],
    )
    .await?;
    for row in found {
        let values: Map<String, Value> = wanted.iter().enumerate().map(|(i, f)| ((*f).clone(), row.value(&format!("f{i}")))).collect();
        out.insert(row.string("id"), values);
    }
    Ok(out)
}

pub async fn records_with(db: &Db, place: &Place, kind: &str, field: &str, value: &str) -> Result<Vec<String>, Error> {
    let spec = kind_spec(kind);
    let column = spec.column(field);
    let table = typed_table(db, kind).await?;
    let (Some(column), Some(table)) = (column, table) else { return Ok(Vec::new()) };
    let target = if column.starts_with('(') { format!("({column})::text") } else { format!("tt.{column}") };
    let found = rows(
        db,
        &format!(
            "SELECT tt.id FROM {table} tt JOIN records r ON r.sub_account_id = tt.sub_account_id AND r.account_id = tt.account_id AND r.id = tt.id
      WHERE tt.sub_account_id = $1 AND tt.account_id = $2 AND r.kind = $3 AND r.deleted_at IS NULL AND {target} = $4
      ORDER BY r.created_at, tt.id"
        ),
        &[text(&place.sub_account_id), text(&place.account_id), text(kind), text(value)],
    )
    .await?;
    Ok(found.iter().map(|r| r.string("id")).collect())
}
