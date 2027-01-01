// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, LazyLock};

use indexmap::{IndexMap, IndexSet};
use madops_base_core::context::Ctx;
use madops_base_core::db::{Db, Param, Row};
use madops_base_core::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base_core::ids::is_uuid;
use madops_base_core::json::{iso_ms, num, stringify};
use madops_base_core::tool::RoleAction;
use madops_base_core::visibility::RecordVisibility;
use madops_base_shared::js;
use madops_base_shared::money::micros_of_amount;
use serde_json::{Map, Value, json};

use crate::access::{contact_sight, may_do_all};
use crate::cursor::{ListAfter, ListPosition};
use crate::fields::{FieldDef, INDEX_BYTES, INDEX_UNITS, LoadFields, hidden_keys, index_type_of, load_fields};
use crate::hooks::{DefinedField, KindSight, Owned, Where, hooks_of, read_kind_rights, resolved_sight, sight_of};
use crate::kinds::{BesideField, Fact, KINDS, KindSpec, SHARED_FIELDS, own, read_kind_tables, record_names, resolve_kind, typed_table};
use crate::helpers::{js_date_parse, model_call};
use crate::search::{Found, search_records};
use crate::util::{Place, escape_like, invalid, one, rows, text};

pub const OPERATORS: [&str; 15] = ["is", "is_not", "contains", "starts_with", "empty", "not_empty", "more_than", "less_than", "between", "before", "after", "in_last_days", "in_next_days", "more_than_days_ago", "overdue"];

pub const ANY_FIELD: &str = "*";

pub const MONEY_FILTER_VALUE: &str = "Money (an Opportunity's value, a Product's price) is { \"amount\": 5000 }, never a bare number.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sort {
    pub field: String,
    pub direction: String,
}

impl Sort {
    pub fn from_value(value: &Value) -> Sort {
        Sort {
            field: value.get("field").and_then(Value::as_str).unwrap_or("").to_owned(),
            direction: value.get("direction").and_then(Value::as_str).unwrap_or("asc").to_owned(),
        }
    }

    pub fn list(value: Option<&Value>) -> Vec<Sort> {
        value.and_then(Value::as_array).map_or_else(Vec::new, |items| items.iter().map(Sort::from_value).collect())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    From,
    To,
    Either,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LabelKind {
    pub id: String,
    pub from: String,
    pub to: String,
}

#[derive(Clone, Debug)]
pub struct DefinedFor {
    pub field: DefinedField,
    pub usable: IndexMap<String, Value>,
    pub unread: HashSet<String>,
}

#[derive(Clone)]
pub struct LinkedTarget {
    pub name: String,
    pub env: Arc<FilterEnv>,
    pub labels: Option<Vec<(String, Side)>>,
    pub primary: bool,
}

#[derive(Clone)]
pub struct FilterEnv {
    pub place: Place,
    pub kind: String,
    pub defs: Arc<Vec<FieldDef>>,
    pub hidden: Arc<BTreeSet<String>>,
    pub table: Option<String>,
    pub spec: Arc<KindSpec>,
    pub visibility: RecordVisibility,
    pub sight: Option<KindSight>,
    pub linked: Option<Arc<IndexMap<String, Arc<LinkedTarget>>>>,
    pub label_kinds: Option<Arc<Vec<LabelKind>>>,
    pub by_model: bool,
    pub self_: bool,
    pub defined: Option<Arc<Vec<DefinedFor>>>,
    pub searched: Option<Arc<HashMap<String, Found>>>,
}

async fn seen_facts(ctx: &Ctx, place: &Place, mut spec: Arc<KindSpec>) -> Result<Arc<KindSpec>, Error> {
    let kinds: BTreeSet<String> = spec.facts.iter().filter_map(|(_, f)| f.of.clone()).collect();
    for kind in kinds {
        let Some(limit) = sight_of(ctx, place, &kind).await?.where_ else { continue };
        let mut id_literal = |v: Value| match v {
            Value::Array(ids) => format!("'{{{}}}'", ids.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(",").replace('\'', "''")),
            v => v.as_str().map_or_else(|| "NULL".to_owned(), |id| format!("'{}'", id.replace('\'', "''"))),
        };
        let seen = limit(&mut id_literal).replace("r.id", &format!("(CASE WHEN f.metric = '{kind}' THEN f.id END)::uuid"));
        let spec = Arc::make_mut(&mut spec);
        for (field, fact) in spec.facts.iter_mut().filter(|(_, f)| f.of.as_ref() == Some(&kind)) {
            let only = format!("{} AND {seen}", fact.only);
            for (_, moment) in spec.columns.iter_mut().filter(|(column, _)| column == field) {
                *moment = moment.replace(&fact.only, &only);
            }
            fact.only = only;
        }
    }
    Ok(spec)
}

#[allow(clippy::too_many_arguments)]
async fn plain_env(
    db: &Db,
    place: &Place,
    kind: &str,
    visibility: &RecordVisibility,
    defs: Vec<FieldDef>,
    context: Option<&Ctx>,
    spec: Option<Arc<KindSpec>>,
    management: Option<&BTreeMap<String, bool>>,
) -> Result<FilterEnv, Error> {
    let live: Vec<FieldDef> = defs.iter().filter(|d| d.deleted_at.is_none()).cloned().collect();
    let mut hidden = hidden_keys(&live, visibility);
    let table = typed_table(db, kind).await?;
    let mut spec = match spec {
        Some(spec) => spec,
        None => resolve_kind(db, place, kind).await?,
    };
    if let Some(ctx) = context.filter(|_| !spec.facts.is_empty()) {
        spec = seen_facts(ctx, place, spec).await?;
        let rights: Vec<(String, RoleAction)> = spec.facts.iter().map(|(_, f)| (f.module.clone(), RoleAction::View)).collect();
        let seen = may_do_all(ctx, place, &rights).await?;
        hidden.extend(spec.facts.iter().zip(seen).filter(|(_, sees)| !sees).map(|((field, _), _)| field.clone()));
    }
    let mut env = FilterEnv {
        place: place.clone(),
        kind: kind.to_owned(),
        defs: Arc::new(defs),
        hidden: Arc::new(hidden),
        table,
        spec,
        visibility: visibility.clone(),
        sight: None,
        linked: None,
        label_kinds: None,
        by_model: false,
        self_: false,
        defined: None,
        searched: None,
    };
    if let Some(ctx) = context {
        env.sight = Some(resolved_sight(ctx, place, kind, &env.spec.module.clone(), management).await?);
        if model_call(ctx.surface.as_str(), ctx.tenant.principal.kind.as_str()) {
            env.by_model = true;
        }
    }
    Ok(env)
}

pub fn saved_filter_env(env: &FilterEnv) -> FilterEnv {
    FilterEnv { by_model: false, ..env.clone() }
}

#[derive(Clone, Default)]
pub struct ListFields<'a> {
    pub filter: Option<&'a Value>,
    pub columns: Vec<String>,
    pub sort: Vec<Sort>,
    pub smart_list_id: Option<String>,
}

fn linked_name(name: &str) -> Option<(&str, &str)> {
    let rest = name.strip_prefix("linked.")?;
    let Some(dot) = rest.find('.') else { return (!rest.is_empty()).then_some((rest, "")) };
    let via = &rest[..dot];
    let field = &rest[dot + 1..];
    if via.is_empty() || field.is_empty() || field.contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
        return None;
    }
    Some((via, field))
}

pub fn is_linked_field(name: &str) -> bool {
    linked_name(name).is_some()
}

fn list_linked_kinds(input: &ListFields<'_>, fields: &[DefinedField]) -> Option<Vec<String>> {
    if input.smart_list_id.is_some() {
        return None;
    }
    let mut names: Vec<String> = input.columns.clone();
    names.extend(input.sort.iter().map(|s| s.field.clone()));
    names.extend(filter_fields(input.filter));
    for field in fields {
        for rule in field.rules.values() {
            names.extend(filter_fields(Some(rule)));
        }
    }
    let mut kinds: IndexSet<String> = IndexSet::new();
    for name in &names {
        let Some((via, _)) = linked_name(name) else { continue };
        let lowered = js::to_lower(via);
        let kind = lowered.strip_prefix("primary-").unwrap_or(&lowered).to_owned();
        if !KINDS.iter().any(|(k, _)| *k == kind) {
            return None;
        }
        kinds.insert(kind);
    }
    Some(kinds.into_iter().collect())
}

pub async fn list_filter_env(db: &Db, place: &Place, kind: &str, ctx: &Ctx, input: ListFields<'_>) -> Result<FilterEnv, Error> {
    let texts = searched_texts(input.filter);
    let mut env = filter_env(db, place, kind, Reader::Context(ctx), FilterEnvOptions { linked: None, list: Some(input) }).await?;
    if !texts.is_empty() {
        env.searched = Some(Arc::new(search_records(db, ctx, &env, &texts).await?));
    }
    Ok(env)
}

fn searched_texts(filter: Option<&Value>) -> IndexSet<String> {
    match filter.map(view) {
        None => IndexSet::new(),
        Some(View::All(items) | View::Any(items)) => items.iter().flat_map(|f| searched_texts(Some(f))).collect(),
        Some(View::Cond(c)) => c.value.and_then(Value::as_str).filter(|_| c.field == ANY_FIELD).map(str::to_owned).into_iter().collect(),
    }
}

fn found_anywhere<'a>(env: &'a FilterEnv, c: &Cond<'_>) -> Option<&'a Found> {
    env.searched.as_ref().filter(|_| c.field == ANY_FIELD)?.get(c.value?.as_str()?)
}

fn compile_search(env: &FilterEnv, sql: &mut Sql, found: &Found, path: &str) -> Result<String, ToolError> {
    let env = &FilterEnv { self_: false, ..env.clone() };
    let typed = match search_words(env, &found.typed) {
        Some(words) => matching_words(env, sql, &found.typed, &words, LARGE_SEARCH)?,
        None => None,
    };
    let typed = match typed {
        Some(typed) => typed,
        None => compile_filter(env, sql, &found.typed, path, &mut Vec::new(), None)?,
    };
    let mut parts = vec![typed, format!("r.id = ANY ({}::uuid[])", sql.p(json!(found.ids)))];
    if let (Some(column), Some(table)) = (own(&env.spec.columns, "recordIds").filter(|_| !found.about.is_empty()), &env.table) {
        parts.push(format!("EXISTS (SELECT 1 FROM {table} tt WHERE {} AND tt.id = r.id AND tt.{column} && {}::uuid[])", tenant("tt"), sql.p(json!(found.about))));
    }
    Ok(format!("({})", parts.join(" OR ")))
}

pub async fn search_envs(db: &Db, place: &Place, requested: &[String], reader: &Ctx, visible: Option<&(dyn Fn(&KindSpec) -> bool + Sync)>) -> Result<Vec<FilterEnv>, Error> {
    let mut specs: IndexMap<String, Arc<KindSpec>> = IndexMap::new();
    for kind in requested {
        let spec = resolve_kind(db, place, kind).await?;
        if visible.is_none_or(|v| v(&spec)) {
            specs.insert(kind.clone(), spec);
        }
    }
    if specs.is_empty() {
        return Ok(Vec::new());
    }
    let kinds: Vec<String> = specs.keys().cloned().collect();
    let only = if kinds.len() == 1 { kinds.first().map(String::as_str) } else { None };
    let defs = load_fields(db, place, only, LoadFields { deleted: true, lock: false }).await?;
    let mut management: Option<BTreeMap<String, bool>> = None;
    if kinds.len() > 1 {
        read_kind_tables(db).await?;
        management = Some(read_kind_rights(reader, place, Some(&kinds), Some(&specs)).await?);
    }
    let mut envs = Vec::new();
    for (kind, spec) in &specs {
        let own_defs: Vec<FieldDef> = defs.iter().filter(|f| f.kind == *kind).cloned().collect();
        envs.push(plain_env(db, place, kind, &reader.visibility, own_defs, Some(reader), Some(spec.clone()), management.as_ref()).await?);
    }
    Ok(envs)
}

#[derive(Clone, Copy)]
pub enum Reader<'a> {
    Visibility(&'a RecordVisibility),
    Context(&'a Ctx),
}

#[derive(Clone, Default)]
pub struct FilterEnvOptions<'a> {
    pub linked: Option<bool>,
    pub list: Option<ListFields<'a>>,
}

pub async fn filter_env(db: &Db, place: &Place, kind: &str, reader: Reader<'_>, options: FilterEnvOptions<'_>) -> Result<FilterEnv, Error> {
    let fields = match hooks_of(kind).and_then(|h| h.defined.clone()) {
        Some(defined) => defined(db.clone(), place.clone()).await?,
        None => Vec::new(),
    };
    let targets: Option<Vec<String>> = match &options.list {
        Some(list) => list_linked_kinds(list, &fields),
        None if options.linked == Some(false) => Some(Vec::new()),
        None => None,
    };
    let linked_fields = targets.as_ref().is_none_or(|t| !t.is_empty());
    let context = match reader {
        Reader::Context(ctx) => Some(ctx),
        Reader::Visibility(_) => None,
    };
    let visibility = match reader {
        Reader::Context(ctx) => ctx.visibility.clone(),
        Reader::Visibility(v) => v.clone(),
    };
    let all = load_fields(db, place, if linked_fields { None } else { Some(kind) }, LoadFields { deleted: true, lock: false }).await?;
    if linked_fields {
        read_kind_tables(db).await?;
        if let Some(ctx) = context {
            let asked: Option<Vec<String>> = targets.as_ref().map(|t| std::iter::once(kind.to_owned()).chain(t.iter().cloned()).collect());
            read_kind_rights(ctx, place, asked.as_deref(), None).await?;
        }
    }
    let defs_of = |k: &str| all.iter().filter(|d| d.kind == k).cloned().collect::<Vec<_>>();
    let env = plain_env(db, place, kind, &visibility, defs_of(kind), context, None, None).await?;
    if !linked_fields {
        let env = if options.list.is_some() { FilterEnv { linked: Some(Arc::new(IndexMap::new())), ..env } } else { env };
        return Ok(with_defined(&fields, env));
    }
    let every = rows(
        db,
        "SELECT id, name, other_name, from_kind, to_kind, deleted_at IS NOT NULL AS deleted FROM link_labels
     WHERE sub_account_id = $1 AND account_id = $2 AND (from_kind = $3 OR to_kind = $3) ORDER BY id",
        &[text(&place.sub_account_id), text(&place.account_id), text(kind)],
    )
    .await?;
    let mut envs: HashMap<String, Arc<FilterEnv>> = HashMap::new();
    envs.insert(kind.to_owned(), Arc::new(env.clone()));
    let mut linked: IndexMap<String, LinkedTarget> = IndexMap::new();
    let kinds: Vec<String> = targets.clone().unwrap_or_else(|| KINDS.iter().map(|(k, _)| k.clone()).collect());
    for k in &kinds {
        let other = env_of(db, place, &visibility, context, &defs_of, &mut envs, k).await?;
        linked.insert(k.clone(), LinkedTarget { name: k.clone(), env: other.clone(), labels: None, primary: false });
        linked.insert(format!("primary-{k}"), LinkedTarget { name: format!("primary-{k}"), env: other, labels: None, primary: true });
    }
    for label in &every {
        if targets.is_some() || label.bool("deleted").unwrap_or(false) {
            continue;
        }
        let from_kind = label.string("from_kind");
        let to_kind = label.string("to_kind");
        for side in [Side::From, Side::To] {
            if (if side == Side::From { &from_kind } else { &to_kind }) != kind {
                continue;
            }
            let other = if side == Side::From { to_kind.clone() } else { from_kind.clone() };
            let other_env = env_of(db, place, &visibility, context, &defs_of, &mut envs, &other).await?;
            if let Some(key) = other_env.spec.key.clone() {
                if !linked.contains_key(&key) {
                    linked.insert(key.clone(), LinkedTarget { name: key, env: other_env.clone(), labels: None, primary: false });
                }
            }
            let seen = js::to_lower(&if side == Side::From { label.string("other_name") } else { label.string("name") });
            let both = from_kind == to_kind;
            let entry = (label.string("id"), if both { Side::Either } else { side });
            match linked.get_mut(&seen) {
                Some(target) => {
                    if target.env.kind == other {
                        if let Some(labels) = target.labels.as_mut() {
                            labels.push(entry);
                        }
                    }
                }
                None => {
                    linked.insert(seen.clone(), LinkedTarget { name: seen, env: other_env, labels: Some(vec![entry]), primary: false });
                }
            }
        }
    }
    let label_kinds: Vec<LabelKind> = every.iter().map(|l| LabelKind { id: l.string("id"), from: l.string("from_kind"), to: l.string("to_kind") }).collect();
    let linked: IndexMap<String, Arc<LinkedTarget>> = linked.into_iter().map(|(k, v)| (k, Arc::new(v))).collect();
    Ok(with_defined(&fields, FilterEnv { linked: Some(Arc::new(linked)), label_kinds: Some(Arc::new(label_kinds)), ..env }))
}

async fn env_of(
    db: &Db,
    place: &Place,
    visibility: &RecordVisibility,
    context: Option<&Ctx>,
    defs_of: &(dyn Fn(&str) -> Vec<FieldDef> + Sync),
    envs: &mut HashMap<String, Arc<FilterEnv>>,
    kind: &str,
) -> Result<Arc<FilterEnv>, Error> {
    if let Some(found) = envs.get(kind) {
        return Ok(found.clone());
    }
    let sight = match context.filter(|_| kind == "contact") {
        Some(ctx) => &contact_sight(ctx, place).await?,
        None => visibility,
    };
    let made = Arc::new(plain_env(db, place, kind, sight, defs_of(kind), context, None, None).await?);
    envs.insert(kind.to_owned(), made.clone());
    Ok(made)
}

fn rule_env(env: &FilterEnv) -> FilterEnv {
    FilterEnv { by_model: false, defined: None, ..env.clone() }
}

fn with_defined(fields: &[DefinedField], env: FilterEnv) -> FilterEnv {
    if fields.is_empty() {
        return env;
    }
    let inner = rule_env(&env);
    let defined: Vec<DefinedFor> = fields
        .iter()
        .map(|field| {
            let mut usable = IndexMap::new();
            let mut unread = HashSet::new();
            for (id, rule) in &field.rules {
                match check_fields(&inner, Some(rule), &[], &[], "filter") {
                    Ok(broken) if broken.is_empty() => {
                        usable.insert(id.clone(), rule.clone());
                    }
                    _ => {
                        unread.insert(id.clone());
                    }
                }
            }
            DefinedFor { field: field.clone(), usable, unread }
        })
        .collect();
    FilterEnv { defined: Some(Arc::new(defined)), ..env }
}

fn defined_field<'a>(env: &'a FilterEnv, name: &str) -> Option<&'a DefinedFor> {
    env.defined.as_ref()?.iter().find(|d| d.field.field == name)
}

#[derive(Clone, Copy)]
pub struct Cond<'a> {
    pub field: &'a str,
    pub op: &'a str,
    pub value: Option<&'a Value>,
    key: usize,
}

impl<'a> Cond<'a> {
    fn of(f: &'a Value) -> Cond<'a> {
        Cond {
            field: f.get("field").and_then(Value::as_str).unwrap_or(""),
            op: f.get("op").and_then(Value::as_str).unwrap_or(""),
            value: f.get("value"),
            key: std::ptr::from_ref(f) as usize,
        }
    }

    fn with_op(self, op: &'a str) -> Cond<'a> {
        Cond { op, key: 0, ..self }
    }

    fn with_field(self, field: &'a str) -> Cond<'a> {
        Cond { field, key: 0, ..self }
    }

    fn with_value(self, value: Option<&'a Value>) -> Cond<'a> {
        Cond { value, key: 0, ..self }
    }
}

enum View<'a> {
    All(&'a [Value]),
    Any(&'a [Value]),
    Cond(Cond<'a>),
}

fn view(f: &Value) -> View<'_> {
    if let Some(all) = f.get("all") {
        return View::All(all.as_array().map_or(&[], Vec::as_slice));
    }
    if let Some(any) = f.get("any") {
        return View::Any(any.as_array().map_or(&[], Vec::as_slice));
    }
    View::Cond(Cond::of(f))
}

fn is_condition(f: &Value) -> bool {
    f.get("field").is_some()
}

fn defined_ids(condition: &Cond<'_>) -> Vec<String> {
    let one = [condition.value.cloned().unwrap_or(Value::Null)];
    let list: &[Value] = match condition.value {
        Some(Value::Array(items)) => items,
        _ => &one,
    };
    list.iter().map(|v| v.as_str().unwrap_or("").to_owned()).collect()
}

fn defined_known(field: &DefinedFor, condition: &Cond<'_>) -> bool {
    if condition.op == "empty" || condition.op == "not_empty" {
        return true;
    }
    defined_ids(condition).iter().all(|id| field.usable.contains_key(id) || field.unread.contains(id))
}

#[derive(Clone)]
pub enum FieldRef {
    Owner,
    Followers,
    Tags,
    Created,
    Typed { column: String, list: Option<String> },
    Custom(FieldDef),
    Fact(Fact),
    Itself,
    Broken,
    Linked { target: Arc<LinkedTarget>, field: String, inner: Option<Box<FieldRef>> },
}

pub fn resolve_field(env: &FilterEnv, name: &str, path: &str) -> Result<FieldRef, ToolError> {
    if env.hidden.contains(name) {
        return Err(no_such_field(env, name, path));
    }
    if let Some(defined) = env.defined.as_ref().and_then(|d| d.iter().find(|d| d.field.field == name || d.field.column.as_deref() == Some(name))) {
        let d = &defined.field;
        let message = if d.field == name {
            let column = d.column.as_ref().map_or_else(String::new, |c| format!(" Ask for the column {c} to read each Record's."));
            format!("{name} only filters: a condition on it names a {} by id.{column}", d.noun)
        } else {
            format!("{name} is a column only. Filter with {{ \"field\": \"{}\", \"op\": \"is\", \"value\": \"<id>\" }}.", d.field)
        };
        return Err(invalid(path, message));
    }
    if let (Some((via, field)), Some(linked)) = (linked_name(name), env.linked.as_ref()) {
        let Some(target) = linked.get(&js::to_lower(via)) else {
            return Err(invalid(path, format!("There is no linked kind or link label \"{via}\".")));
        };
        if field.is_empty() {
            return Ok(FieldRef::Linked { target: target.clone(), field: String::new(), inner: Some(Box::new(FieldRef::Itself)) });
        }
        if field == "name" {
            let inner = resolve_field(&target.env, field, path).ok().map(Box::new);
            return Ok(FieldRef::Linked { target: target.clone(), field: field.to_owned(), inner });
        }
        let inner = resolve_field(&target.env, field, path)?;
        return Ok(FieldRef::Linked { target: target.clone(), field: field.to_owned(), inner: Some(Box::new(inner)) });
    }
    match name {
        "ownerId" => return Ok(FieldRef::Owner),
        "followerIds" => return Ok(FieldRef::Followers),
        "tags" => return Ok(FieldRef::Tags),
        "createdAt" => return Ok(FieldRef::Created),
        _ => {}
    }
    if let Some(column) = own(&env.spec.columns, name) {
        return Ok(FieldRef::Typed { column: column.clone(), list: own(&env.spec.list_columns, name).cloned() });
    }
    if let Some(fact) = own(&env.spec.facts, name) {
        return Ok(FieldRef::Fact(fact.clone()));
    }
    if let Some(live) = env.defs.iter().find(|d| d.key == name && d.deleted_at.is_none()) {
        return Ok(FieldRef::Custom(live.clone()));
    }
    if env.defs.iter().any(|d| d.key == name) {
        return Ok(FieldRef::Broken);
    }
    Err(no_such_field(env, name, path))
}

const FIELDS_NAMED: usize = 40;

fn no_such_field(env: &FilterEnv, name: &str, path: &str) -> ToolError {
    let mut fields: Vec<String> = Vec::new();
    let candidates = env
        .spec
        .columns
        .iter()
        .map(|(k, _)| k.clone())
        .chain(env.spec.facts.iter().map(|(k, _)| k.clone()))
        .chain(SHARED_FIELDS.iter().map(|s| (*s).to_owned()))
        .chain(env.defs.iter().filter(|d| d.deleted_at.is_none()).map(|d| d.key.clone()))
        .chain(env.defined.iter().flat_map(|d| d.iter().map(|d| d.field.field.clone())));
    let mut seen: HashSet<String> = HashSet::new();
    for key in candidates {
        let first = seen.insert(key.clone());
        if !env.hidden.contains(&key) && first {
            fields.push(key);
        }
    }
    let named = fields.iter().take(FIELDS_NAMED).cloned().collect::<Vec<_>>().join(", ");
    let more = if fields.len() > FIELDS_NAMED { format!(" and {} more", fields.len() - FIELDS_NAMED) } else { String::new() };
    let linked = if env.linked.is_some() { ", or linked.<kind>.<field> for a linked Record" } else { "" };
    invalid(path, format!("There is no field \"{name}\". The fields are: {named}{more}{linked}."))
}

pub fn check_fields(env: &FilterEnv, filter: Option<&Value>, columns: &[String], sort: &[Sort], path: &str) -> Result<Vec<String>, ToolError> {
    let mut broken: Vec<String> = Vec::new();
    fn visit(env: &FilterEnv, f: &Value, path: &str, broken: &mut Vec<String>) -> Result<(), ToolError> {
        match view(f) {
            View::All(items) => {
                for (i, g) in items.iter().enumerate() {
                    visit(env, g, &format!("{path}.all.{i}"), broken)?;
                }
            }
            View::Any(items) => {
                for (i, g) in items.iter().enumerate() {
                    visit(env, g, &format!("{path}.any.{i}"), broken)?;
                }
            }
            View::Cond(c) if found_anywhere(env, &c).is_some() => {}
            View::Cond(c) => {
                if let Some(defined) = defined_field(env, c.field) {
                    if !defined_known(defined, &c) {
                        broken.push(c.field.to_owned());
                    }
                } else if is_broken(&resolve_field(env, c.field, &format!("{path}.field"))?) {
                    broken.push(c.field.to_owned());
                } else {
                    refuse_bare_money(env, &c, path)?;
                }
            }
        }
        Ok(())
    }
    if let Some(filter) = filter {
        visit(env, filter, path, &mut broken)?;
    }
    for (i, c) in columns.iter().enumerate() {
        if env.defined.as_ref().is_some_and(|d| d.iter().any(|d| d.field.column.as_deref() == Some(c))) {
            continue;
        }
        if is_broken(&shown_field(env, c, &format!("columns.{i}"))?) {
            broken.push(c.clone());
        }
    }
    for (i, s) in sort.iter().enumerate() {
        if is_broken(&shown_field(env, &s.field, &format!("sort.{i}.field"))?) {
            broken.push(s.field.clone());
        }
    }
    Ok(broken.into_iter().collect::<IndexSet<_>>().into_iter().collect())
}

pub fn names_field(env: &FilterEnv, name: &str) -> bool {
    if defined_field(env, name).is_some() {
        return !env.hidden.contains(name);
    }
    match resolve_field(env, name, "filter") {
        Err(_) => false,
        Ok(FieldRef::Linked { target, inner: None, .. }) => linked_name_expression(&target.env).is_some(),
        Ok(found) => !is_broken(&found) || env.visibility.hidden_fields.is_empty(),
    }
}

pub fn needs_a_value(op: &str, field: &str) -> ToolError {
    invalid("filter", needs_value(op, field))
}

fn shown_field(env: &FilterEnv, name: &str, path: &str) -> Result<FieldRef, ToolError> {
    match resolve_field(env, name, path)? {
        FieldRef::Fact(_) => Err(invalid(path, format!("{name} only filters: a condition on it names what the Contact has by its id."))),
        FieldRef::Linked { target, field, .. } if field.is_empty() => Err(invalid(path, format!("{name} only filters: a condition on it names the {} by its id.", target.env.spec.word))),
        shown => Ok(shown),
    }
}

fn is_broken(r: &FieldRef) -> bool {
    match r {
        FieldRef::Broken => true,
        FieldRef::Linked { inner: Some(inner), .. } => matches!(**inner, FieldRef::Broken),
        _ => false,
    }
}

const TEXT_OPS: &[&str] = &["is", "is_not", "contains", "starts_with", "empty", "not_empty"];
const NUMBER_OPS: &[&str] = &["is", "is_not", "more_than", "less_than", "between", "empty", "not_empty"];
const DATE_OPS: &[&str] = &["is", "before", "after", "between", "in_last_days", "in_next_days", "more_than_days_ago", "overdue", "empty", "not_empty"];
const BOOLEAN_OPS: &[&str] = &["is", "is_not", "empty", "not_empty"];
const ID_OPS: &[&str] = &["is", "is_not", "empty", "not_empty"];

fn index_ops(index_type: &str) -> &'static [&'static str] {
    match index_type {
        "number" => NUMBER_OPS,
        "date" => DATE_OPS,
        "boolean" => BOOLEAN_OPS,
        _ => TEXT_OPS,
    }
}

fn has(list: &[String], name: &str) -> bool {
    list.iter().any(|c| c == name)
}

pub fn operators_for(env: &FilterEnv, name: &str, path: &str) -> Result<&'static [&'static str], ToolError> {
    if defined_field(env, name).is_some() {
        return Ok(ID_OPS);
    }
    let r = resolve_field(env, name, path)?;
    Ok(match r {
        FieldRef::Owner | FieldRef::Followers => ID_OPS,
        FieldRef::Tags => TEXT_OPS,
        FieldRef::Created => DATE_OPS,
        FieldRef::Typed { .. } => {
            let spec = &env.spec;
            if has(&spec.number_columns, name) {
                NUMBER_OPS
            } else if has(&spec.boolean_columns, name) {
                BOOLEAN_OPS
            } else if has(&spec.array_columns, name) {
                ID_OPS
            } else if has(&spec.date_columns, name) || has(&spec.time_columns, name) {
                DATE_OPS
            } else {
                TEXT_OPS
            }
        }
        FieldRef::Custom(def) => index_ops(index_type_of(&def.type_)),
        FieldRef::Fact(_) | FieldRef::Itself => ID_OPS,
        FieldRef::Broken => &OPERATORS,
        FieldRef::Linked { field, .. } if field.is_empty() => ID_OPS,
        FieldRef::Linked { target, field, inner } => {
            if inner.is_none() {
                if linked_name_expression(&target.env).is_some() {
                    return Ok(TEXT_OPS);
                }
                return Err(invalid(path, format!("Filters cannot use {name}; it is a column only. Filter on one of the linked Record's fields instead.")));
            }
            return operators_for(&target.env, &field, path);
        }
    })
}

pub(crate) fn is_blank(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => js::trim(s).is_empty(),
        Some(Value::Array(items)) => items.is_empty(),
        _ => false,
    }
}

fn needs_value(op: &str, field: &str) -> String {
    format!("\"{op}\" on {field} needs a value to compare with.")
}

pub fn check_operators(env: &FilterEnv, filter: Option<&Value>, path: &str) -> Result<(), ToolError> {
    let Some(filter) = filter else { return Ok(()) };
    let c = match view(filter) {
        View::All(items) => {
            for (i, f) in items.iter().enumerate() {
                check_operators(env, Some(f), &format!("{path}.all.{i}"))?;
            }
            return Ok(());
        }
        View::Any(items) => {
            for (i, f) in items.iter().enumerate() {
                check_operators(env, Some(f), &format!("{path}.any.{i}"))?;
            }
            return Ok(());
        }
        View::Cond(c) => c,
    };
    let allowed = if found_anywhere(env, &c).is_some() { &["contains"] } else { operators_for(env, c.field, &format!("{path}.field"))? };
    if !allowed.contains(&c.op) {
        return Err(invalid(format!("{path}.op"), format!("The field {} does not allow \"{}\". Its operators are: {}.", c.field, c.op, allowed.join(", "))));
    }
    if matches!(c.op, "empty" | "not_empty" | "overdue") {
        return Ok(());
    }
    if is_blank(c.value) {
        return Err(invalid(format!("{path}.value"), needs_value(c.op, c.field)));
    }
    if c.field == ANY_FIELD {
        return Ok(());
    }
    if let Some(defined) = defined_field(env, c.field) {
        let unknown = defined_ids(&c)
            .into_iter()
            .find(|id| !defined.usable.contains_key(id) && !defined.unread.contains(id) && !defined.field.gone.as_ref().is_some_and(|g| g.contains(id)));
        let Some(unknown) = unknown else { return Ok(()) };
        let named = if unknown.is_empty() { "by that value: name one by its id".to_owned() } else { unknown };
        let message = format!("There is no {} {named}.", defined.field.noun);
        return Err(ToolError::new(ErrorCode::InvalidInput, message.clone()).with_fields(vec![FieldProblem::new(format!("{path}.value"), message)]).with_next(defined.field.next.clone()));
    }
    refuse_bare_money(env, &c, path)
}

pub fn is_money_field(env: &FilterEnv, name: &str, path: &str) -> Result<bool, ToolError> {
    let r = resolve_field(env, name, path)?;
    Ok(match &r {
        FieldRef::Typed { .. } => has(&env.spec.money_columns, name),
        FieldRef::Linked { target, field, inner: Some(inner) } => matches!(**inner, FieldRef::Typed { .. }) && has(&target.env.spec.money_columns, field),
        _ => false,
    })
}

fn bare_number(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Array(items)) => items.iter().any(|v| bare_number(Some(v))),
        Some(Value::Number(_)) => true,
        Some(Value::String(s)) => !js::trim(s).is_empty() && js::number(s).is_finite(),
        _ => false,
    }
}

fn refuse_bare_money(env: &FilterEnv, c: &Cond<'_>, path: &str) -> Result<(), ToolError> {
    if !env.by_model || c.op == "empty" || c.op == "not_empty" || !bare_number(c.value) {
        return Ok(());
    }
    if defined_field(env, c.field).is_some() {
        return Ok(());
    }
    if !is_money_field(env, c.field, &format!("{path}.field"))? {
        return Ok(());
    }
    let range = c.op == "between";
    let value = if range { "[{ \"amount\": 1000 }, { \"amount\": 10000 }]" } else { "{ \"amount\": 5000 }" };
    let message = if range {
        format!("{} is money, so bare numbers are not taken: send the two ends as {value} for 1,000 to 10,000 in the currency's own unit, or each as {{ \"amountMicros\": ... }}.", c.field)
    } else {
        format!("{} is money, so a bare number is not taken: send {value} for 5,000 in the currency's own unit, or {{ \"amountMicros\": 5000000000 }}.", c.field)
    };
    let next = format!(
        "Send the value as {{ \"amount\": <number> }} in the currency's own unit{}, e.g. {{ \"field\": \"{}\", \"op\": \"{}\", \"value\": {value} }}.",
        if range { ", one for each end" } else { "" },
        c.field,
        c.op
    );
    Err(ToolError::new(ErrorCode::InvalidInput, message.clone()).with_fields(vec![FieldProblem::new(format!("{path}.value"), message)]).with_next(next))
}

pub fn filter_fields(filter: Option<&Value>) -> Vec<String> {
    let Some(filter) = filter else { return Vec::new() };
    match view(filter) {
        View::All(items) | View::Any(items) => items.iter().flat_map(|f| filter_fields(Some(f))).collect(),
        View::Cond(c) => vec![c.field.to_owned()],
    }
}

pub struct Sql {
    pub params: Vec<Param>,
}

impl Sql {
    pub fn new(params: Vec<Param>) -> Sql {
        Sql { params }
    }

    pub fn p(&mut self, value: impl Into<Value>) -> String {
        self.params.push(Param::from_value(&value.into()));
        format!("${}", self.params.len())
    }
}

static RUN: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"[\p{L}\p{N}]{3}").unwrap_or_else(|_| unreachable!()));

fn has_run(text: &str) -> bool {
    RUN.is_match(text)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ValueKind {
    Text,
    Number,
    Date,
    Instant,
    Boolean,
    Uuid,
}

impl ValueKind {
    fn cast(self) -> &'static str {
        match self {
            ValueKind::Text => "text",
            ValueKind::Number => "numeric",
            ValueKind::Date => "date",
            ValueKind::Instant => "timestamptz",
            ValueKind::Boolean => "boolean",
            ValueKind::Uuid => "uuid",
        }
    }
}

fn money_filter_value(value: Option<&Value>, path: &str) -> Result<Option<Value>, ToolError> {
    let Some(value) = value else { return Ok(None) };
    if let Value::Array(items) = value {
        let mut out = Vec::new();
        for item in items {
            out.push(money_filter_value(Some(item), path)?.unwrap_or(Value::Null));
        }
        return Ok(Some(Value::Array(out)));
    }
    if let Value::Object(money) = value {
        if let Some(micros) = money.get("amountMicros").filter(|v| v.is_number()) {
            return Ok(Some(micros.clone()));
        }
        if let Some(Value::Number(amount)) = money.get("amount") {
            let amount = amount.as_f64().unwrap_or(f64::NAN);
            let currency = money.get("currency").and_then(Value::as_str);
            return match micros_of_amount(amount, currency, path) {
                Ok(micros) => Ok(Some(Value::from(micros))),
                Err(error) => Err(invalid(path, error.message)),
            };
        }
    }
    Ok(Some(value.clone()))
}

fn js_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => js::number_string(n.as_f64().unwrap_or(f64::NAN)),
        Value::Bool(b) => b.to_string(),
        Value::Null => "null".to_owned(),
        Value::Array(items) => items.iter().map(|v| if v.is_null() { String::new() } else { js_text(v) }).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".to_owned(),
    }
}

fn opt_text(value: Option<&Value>) -> String {
    value.map_or_else(|| "undefined".to_owned(), js_text)
}

fn value_of(kind: ValueKind, value: Option<&Value>, path: &str) -> Result<Value, ToolError> {
    let bad = || {
        let what = match kind {
            ValueKind::Number => "a number",
            ValueKind::Date | ValueKind::Instant => "a date",
            ValueKind::Boolean => "true or false",
            ValueKind::Uuid => "an id",
            ValueKind::Text => "a value",
        };
        invalid(path, format!("This condition needs {what}."))
    };
    match kind {
        ValueKind::Number => {
            let n = match value {
                Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
                Some(Value::String(s)) => js::number(s),
                _ => f64::NAN,
            };
            if !n.is_finite() {
                return Err(bad());
            }
            Ok(num(n))
        }
        ValueKind::Date | ValueKind::Instant => match value {
            Some(Value::String(s)) if js_date_parse(s).is_some() => Ok(Value::String(s.clone())),
            _ => Err(bad()),
        },
        ValueKind::Boolean => match value {
            Some(Value::Bool(b)) => Ok(Value::Bool(*b)),
            _ => Err(bad()),
        },
        ValueKind::Uuid => match value {
            Some(Value::String(s)) if s.len() == 36 && s.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') => Ok(Value::String(s.clone())),
            _ => Err(bad()),
        },
        ValueKind::Text => match value {
            Some(v @ (Value::String(_) | Value::Number(_))) => Ok(Value::String(js_text(v))),
            _ => Err(bad()),
        },
    }
}

fn number_of(v: &Value) -> f64 {
    v.as_f64().unwrap_or(f64::NAN)
}

const ZONE: &str = "coalesce((SELECT cs.time_zone FROM client_settings cs WHERE cs.sub_account_id = $1 AND cs.account_id = $2), 'UTC')";
const TODAY: &str = "(now() AT TIME ZONE coalesce((SELECT cs.time_zone FROM client_settings cs WHERE cs.sub_account_id = $1 AND cs.account_id = $2), 'UTC'))::date";

fn compare(sql: &mut Sql, c: &str, kind: ValueKind, condition: &Cond<'_>, path: &str) -> Result<String, ToolError> {
    let at = format!("{path}.value");
    let cast = kind.cast();
    Ok(match condition.op {
        "is" | "is_not" => {
            if let Some(Value::Array(items)) = condition.value {
                let mut list = Vec::new();
                for x in items {
                    list.push(value_of(kind, Some(x), &at)?);
                }
                if kind == ValueKind::Text {
                    let lowered: Vec<Value> = list.iter().map(|x| Value::String(js::to_lower(&js_text(x)))).collect();
                    format!("lower({c}) = ANY ({}::text[])", sql.p(Value::Array(lowered)))
                } else {
                    format!("{c} = ANY ({}::{cast}[])", sql.p(Value::Array(list)))
                }
            } else if kind == ValueKind::Text {
                let v = value_of(kind, condition.value, &at)?;
                format!("lower({c}) = lower({}::{cast})", sql.p(v))
            } else {
                let v = value_of(kind, condition.value, &at)?;
                format!("{c} = {}::{cast}", sql.p(v))
            }
        }
        "contains" => {
            let t = if kind == ValueKind::Text { c.to_owned() } else { format!("({c})::text") };
            let text = js_text(&value_of(ValueKind::Text, condition.value, &at)?);
            if has_run(&text) {
                format!("{t} ILIKE {} ESCAPE '\\'", sql.p(format!("%{}%", escape_like(&text))))
            } else {
                format!("strpos(lower({t}), lower({})) > 0", sql.p(text))
            }
        }
        "starts_with" => {
            let t = if kind == ValueKind::Text { c.to_owned() } else { format!("({c})::text") };
            let text = js_text(&value_of(ValueKind::Text, condition.value, &at)?);
            format!("lower({t}) ^@ lower({})", sql.p(text))
        }
        "more_than" | "after" => {
            let v = value_of(kind, condition.value, &at)?;
            format!("{c} > {}::{cast}", sql.p(v))
        }
        "less_than" | "before" => {
            let v = value_of(kind, condition.value, &at)?;
            format!("{c} < {}::{cast}", sql.p(v))
        }
        "between" => {
            let Some(Value::Array(range)) = condition.value.filter(|v| v.as_array().is_some_and(|a| a.len() == 2)) else {
                return Err(invalid(at, "Between needs two values, such as [10, 20]."));
            };
            let from = value_of(kind, range.first(), &at)?;
            let from = sql.p(from);
            let to = value_of(kind, range.get(1), &at)?;
            let to = sql.p(to);
            format!("{c} BETWEEN {from}::{cast} AND {to}::{cast}")
        }
        "empty" | "not_empty" => "true".to_owned(),
        op => return Err(invalid(format!("{path}.op"), format!("There is no operator \"{op}\". The operators are: {}.", OPERATORS.join(", ")))),
    })
}

const COUNTS_DAYS: [&str; 3] = ["in_last_days", "more_than_days_ago", "in_next_days"];

fn days_from_today(condition: &Cond<'_>, path: &str) -> Result<Option<(Option<i64>, Option<i64>)>, ToolError> {
    if condition.op == "overdue" {
        return Ok(Some((None, Some(-1))));
    }
    if !COUNTS_DAYS.contains(&condition.op) {
        return Ok(None);
    }
    let days = number_of(&value_of(ValueKind::Number, condition.value, &format!("{path}.value"))?).ceil().clamp(0.0, 36_500.0) as i64;
    Ok(Some(match condition.op {
        "in_last_days" => (Some(-days), Some(0)),
        "more_than_days_ago" => (None, Some(-days - 1)),
        _ => (Some(0), Some(days)),
    }))
}

fn compare_dates(sql: &mut Sql, c: &str, condition: &Cond<'_>, path: &str) -> Result<String, ToolError> {
    let Some((first, last)) = days_from_today(condition, path)? else { return compare(sql, c, ValueKind::Date, condition, path) };
    let sides = [first.map(|n| format!("{c} >= {TODAY} + ({n})")), last.map(|n| format!("{c} <= {TODAY} + ({n})"))];
    Ok(format!("({})", sides.into_iter().flatten().collect::<Vec<_>>().join(" AND ")))
}

type Span = (Option<String>, Option<String>);

fn spans(sql: &mut Sql, condition: &Cond<'_>, path: &str) -> Result<Vec<Span>, ToolError> {
    let at = format!("{path}.value");
    if condition.op == "overdue" {
        return Ok(vec![(None, Some("now()".to_owned()))]);
    }
    if let Some((first, last)) = days_from_today(condition, path)? {
        let starts = |n: i64| format!("(({TODAY} + ({n}))::timestamp AT TIME ZONE {ZONE})");
        return Ok(vec![(first.map(starts), last.map(|n| starts(n + 1)))]);
    }
    let days: Vec<(Option<&Value>, Option<&Value>)> = match (condition.op, condition.value) {
        ("is" | "is_not", Some(Value::Array(items))) => items.iter().map(|v| (Some(v), Some(v))).collect(),
        ("between", Some(Value::Array(range))) if range.len() == 2 => vec![(range.first(), range.get(1))],
        ("between", _) => return Err(invalid(at, "Between needs two values, such as [10, 20].")),
        (_, value) => vec![(value, value)],
    };
    let mut starts = |day: Option<&Value>, later: u8| {
        if day.and_then(Value::as_str).is_some_and(|s| s.contains(':')) {
            return value_of(ValueKind::Instant, day, &at).map(|v| format!("({}::timestamptz + interval '{later} milliseconds')", sql.p(v)));
        }
        value_of(ValueKind::Date, day, &at).map(|v| format!("(({}::date + {later})::timestamp AT TIME ZONE {ZONE})", sql.p(v)))
    };
    let mut out = Vec::new();
    for (from, to) in days {
        out.push(match condition.op {
            "before" => (None, Some(starts(from, 0)?)),
            "after" => (Some(starts(from, 1)?), None),
            _ => (Some(starts(from, 0)?), Some(starts(to, 1)?)),
        });
    }
    Ok(out)
}

fn within(c: &str, (from, to): &Span) -> String {
    let sides = [from.as_ref().map(|v| format!("{c} >= {v}")), to.as_ref().map(|v| format!("{c} < {v}"))];
    format!("({})", sides.into_iter().flatten().collect::<Vec<_>>().join(" AND "))
}

fn any_of(parts: Vec<String>) -> String {
    if parts.is_empty() { "false".to_owned() } else { format!("({})", parts.join(" OR ")) }
}

fn compare_days(sql: &mut Sql, c: &str, condition: &Cond<'_>, path: &str) -> Result<String, ToolError> {
    let timed = |v: &Value| v.as_str().is_some_and(|s| s.contains(':'));
    if condition.value.is_some_and(|v| v.as_array().map_or_else(|| timed(v), |items| items.iter().any(timed))) {
        return compare(sql, c, ValueKind::Instant, condition, path);
    }
    Ok(any_of(spans(sql, condition, path)?.iter().map(|span| within(c, span)).collect()))
}

fn fact_condition(env: &FilterEnv, sql: &mut Sql, fact: &Fact, condition: &Cond<'_>, path: &str) -> Result<String, ToolError> {
    let found = |fact: &Fact, m: &str| {
        format!("EXISTS (SELECT 1 FROM {} WHERE f.sub_account_id = r.sub_account_id AND f.account_id = r.account_id AND f.contact_id = r.id AND {} AND {m})", fact.from, fact.only)
    };
    let every = condition.op == "empty" || condition.op == "not_empty";
    if let Some(at) = fact.at.as_ref().filter(|_| !every) {
        let parts = spans(sql, condition, path)?.into_iter().map(|span| {
            let beyond = if fact.first { span.0.as_ref().map(|v| format!("{at} < {v}")) } else { span.1.as_ref().map(|v| format!("{at} >= {v}")) };
            let none = beyond.map_or_else(String::new, |m| format!(" AND NOT {}", found(fact, &m)));
            format!("({}{none})", found(fact, &within(at, &span)))
        });
        return Ok(any_of(parts.collect()));
    }
    let mut matched = "true".to_owned();
    if let Some(value) = fact.value.as_ref().filter(|_| !every) {
        matched = compare(sql, value, ValueKind::Uuid, &negatable(condition), path)?;
    }
    let has = found(fact, &matched);
    if condition.op == "is" || condition.op == "not_empty" {
        return Ok(has);
    }
    let among = fact.among.as_ref().and_then(|name| own(&env.spec.facts, name));
    Ok(among.map_or_else(|| format!("NOT {has}"), |among| format!("({} AND NOT {has})", found(among, &matched))))
}

fn folded_match(sql: &mut Sql, c: &str, condition: &Cond<'_>, path: &str) -> Result<String, ToolError> {
    let at = format!("{path}.value");
    let text = |value: Option<&Value>| value_of(ValueKind::Text, value, &at).map(|v| js_text(&v));
    Ok(match condition.op {
        "is" | "is_not" => {
            if let Some(Value::Array(items)) = condition.value {
                let mut list = Vec::new();
                for item in items {
                    list.push(Value::String(text(Some(item))?));
                }
                format!("{c} = ANY (ARRAY(SELECT lower(x) FROM unnest({}::text[]) x))", sql.p(Value::Array(list)))
            } else {
                let t = text(condition.value)?;
                format!("{c} = lower({}::text)", sql.p(t))
            }
        }
        "starts_with" => {
            let t = text(condition.value)?;
            format!("{c} ^@ lower({}::text)", sql.p(t))
        }
        "contains" => {
            let value = text(condition.value)?;
            if has_run(&value) {
                format!("{c} LIKE ('%' || lower({}::text) || '%') ESCAPE '\\'", sql.p(escape_like(&value)))
            } else {
                format!("strpos({c}, lower({}::text)) > 0", sql.p(value))
            }
        }
        _ => compare(sql, c, ValueKind::Text, condition, path)?,
    })
}

fn custom_value(index_type: &str) -> String {
    let indexed = format!("i.value_{index_type}");
    if !matches!(index_type, "text" | "folded") {
        return indexed;
    }
    let min_bytes = (INDEX_UNITS - 1).min(INDEX_BYTES - 3);
    let value = "s.fields -> i.field_id::text ->> i.position";
    let full = if index_type == "folded" { format!("lower({value})") } else { value.to_owned() };
    format!(
        "(CASE WHEN octet_length(i.value_text) < {min_bytes} THEN {indexed}
          ELSE (SELECT {full} FROM record_state s
                WHERE s.sub_account_id = i.sub_account_id AND s.account_id = i.account_id AND s.record_id = i.record_id) END)"
    )
}

fn custom_text_match(sql: &mut Sql, condition: &Cond<'_>, path: &str) -> Result<String, ToolError> {
    let prefix_chars = (INDEX_UNITS / 2).min(INDEX_BYTES / 4);
    if condition.op == "is" && condition.value.and_then(Value::as_str).is_some_and(|v| js::len16(v) < prefix_chars) {
        return folded_match(sql, "i.value_folded", condition, path);
    }
    folded_match(sql, &custom_value("folded"), condition, path)
}

fn existence(condition: &Cond<'_>, exists: &dyn Fn(&str) -> String, matched: &str) -> String {
    match condition.op {
        "empty" => format!("NOT {}", exists("true")),
        "not_empty" => exists("true"),
        "is_not" => format!("NOT {}", exists(matched)),
        _ => exists(matched),
    }
}

fn negatable<'a>(condition: &Cond<'a>) -> Cond<'a> {
    if condition.op == "is_not" { condition.with_op("is") } else { *condition }
}

pub fn wrong_operator(type_: Option<&str>, field: &str, op: &str) -> Option<String> {
    let allowed: &[&str] = match type_ {
        Some("number" | "money") => &["is", "is_not", "contains", "starts_with", "more_than", "less_than", "between", "empty", "not_empty"],
        Some("date") => &["is", "is_not", "contains", "starts_with", "before", "after", "between", "in_last_days", "in_next_days", "more_than_days_ago", "overdue", "empty", "not_empty"],
        Some("boolean" | "id" | "list") => TEXT_OPS,
        _ => &OPERATORS,
    };
    (!allowed.contains(&op)).then(|| format!("The field {field} does not allow \"{op}\". Its operators are: {}.", allowed.join(", ")))
}

pub fn wrong_value(field: &str, op: &str, value: Option<&Value>) -> Option<String> {
    if matches!(op, "is" | "is_not" | "empty" | "not_empty" | "overdue") {
        return None;
    }
    if lacks_value(op, value) {
        return Some(needs_value(op, field));
    }
    value_match(&mut Sql::new(Vec::new()), &[], op, value).err().map(|error| format!("The condition on {field}: {}", error.message))
}

fn lacks_value(op: &str, value: Option<&Value>) -> bool {
    is_blank(value) || (op == "between" && value.and_then(Value::as_array).is_some_and(|ends| ends.iter().any(|v| is_blank(Some(v)))))
}

fn moment(value: &Value) -> Option<String> {
    let text = js::trim(value.as_str()?);
    let at = iso_ms(js_date_parse(text)?);
    Some(if text.len() == 10 && ISO_DAY.is_match(text) { at[..10].to_owned() } else { at })
}

static ISO_DAY: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"^\d{4}-\d{2}-\d{2}(T|$)").unwrap_or_else(|_| unreachable!()));

fn held_in(value: Option<&Value>) -> Vec<Value> {
    match value {
        Some(Value::Array(items)) => items.iter().flat_map(|v| held_in(Some(v.get("name").unwrap_or(v)))).collect(),
        Some(Value::Object(o)) => vec![o.get("amountMicros").filter(|v| v.is_number()).cloned().unwrap_or_else(|| Value::String(stringify(&Value::Object(o.clone()))))],
        value if is_blank(value) => Vec::new(),
        value => value.cloned().into_iter().collect(),
    }
}

fn value_match(sql: &mut Sql, held: &[Value], op: &str, want: Option<&Value>) -> Result<(String, Vec<String>), ToolError> {
    let path = "condition";
    let numeric = |v: &Value| value_of(ValueKind::Number, Some(v), path).ok().map(|n| js_text(&n));
    let money = money_filter_value(want, path)?;
    let asked = match &money {
        Some(Value::Array(items)) => items.as_slice(),
        Some(one) => std::slice::from_ref(one),
        None => &[],
    };
    let equal = matches!(op, "is" | "is_not");
    let dated = match op {
        "before" | "after" | "overdue" => true,
        op if COUNTS_DAYS.contains(&op) => true,
        "between" => asked.iter().any(|v| numeric(v).is_none()),
        _ => equal && !held.is_empty() && held.iter().chain(asked).all(|v| v.as_str().is_some_and(|s| ISO_DAY.is_match(js::trim(s)))),
    };
    let kind = if dated {
        if held.iter().filter_map(moment).any(|m| m.contains(':')) { ValueKind::Instant } else { ValueKind::Date }
    } else if matches!(op, "more_than" | "less_than" | "between") || (equal && held.iter().all(Value::is_number) && asked.iter().all(|v| numeric(v).is_some())) {
        ValueKind::Number
    } else {
        ValueKind::Text
    };
    let read = |v: &Value| match kind {
        ValueKind::Number => numeric(v),
        ValueKind::Date | ValueKind::Instant => moment(v),
        _ => Some(js_text(v)),
    };
    let one = |v: &Value| if COUNTS_DAYS.contains(&op) || kind == ValueKind::Number { v.clone() } else { read(v).map_or(Value::Null, Value::String) };
    let want = money.as_ref().map(|v| v.as_array().map_or_else(|| one(v), |items| Value::Array(items.iter().map(one).collect())));
    let condition = Cond { field: "", op: if op == "is_not" { "is" } else { op }, value: want.as_ref(), key: 0 };
    let column = format!("t.v::{}", kind.cast());
    let matched = match kind {
        ValueKind::Instant => compare_days(sql, &column, &condition, path)?,
        ValueKind::Date => compare_dates(sql, &column, &condition, path)?,
        _ => compare(sql, &column, kind, &condition, path)?,
    };
    Ok((matched, held.iter().filter_map(read).collect()))
}

pub async fn value_holds(db: &Db, place: &Place, value: Option<&Value>, field: &str, op: &str, want: Option<&Value>) -> Result<bool, Error> {
    let op = match op {
        "is" if is_blank(want) => "empty",
        "is_not" if is_blank(want) => "not_empty",
        op => op,
    };
    if !matches!(op, "empty" | "not_empty" | "overdue") && lacks_value(op, want) {
        return Err(invalid("condition.value", needs_value(op, field)).into());
    }
    let mut sql = Sql::new(vec![text(&place.sub_account_id), text(&place.account_id), Param::Null]);
    let (matched, held) = value_match(&mut sql, &held_in(value), op, want)?;
    sql.params[2] = Param::array(&held);
    let exists = |m: &str| format!("EXISTS (SELECT 1 FROM unnest($3::text[]) t(v) WHERE {m})");
    let holds = existence(&Cond { field: "", op, value: None, key: 0 }, &exists, &matched);
    let row = one(db, &format!("SELECT {holds} AS holds FROM (SELECT $1::uuid, $2::uuid) place"), &sql.params).await?;
    Ok(row.and_then(|r| r.bool("holds")) == Some(true))
}

const MAX_SAFE: f64 = 9_007_199_254_740_991.0;

fn is_safe_integer(v: f64) -> bool {
    v.is_finite() && v.fract() == 0.0 && v.abs() <= MAX_SAFE
}

fn whole_match(sql: &mut Sql, c: &str, condition: &Cond<'_>, missing: f64, path: &str) -> Result<Option<(String, bool)>, ToolError> {
    let at = format!("{path}.value");
    let n = |value: Option<&Value>| value_of(ValueKind::Number, value, &at).map(|v| number_of(&v));
    let whole = |sql: &mut Sql, value: f64| format!("{}::bigint", sql.p(js::number_string(value.clamp(-MAX_SAFE, MAX_SAFE))));
    Ok(match condition.op {
        "is" => {
            let mut given = Vec::new();
            match condition.value {
                Some(Value::Array(items)) => {
                    for item in items {
                        given.push(n(Some(item))?);
                    }
                }
                other => given.push(n(other)?),
            }
            let wholes: Vec<f64> = given.iter().copied().filter(|v| is_safe_integer(*v)).collect();
            let matched = if wholes.is_empty() {
                "false".to_owned()
            } else if matches!(condition.value, Some(Value::Array(_))) {
                let list: Vec<Value> = wholes.iter().map(|w| Value::String(js::number_string(*w))).collect();
                format!("{c} = ANY ({}::bigint[])", sql.p(Value::Array(list)))
            } else {
                format!("{c} = {}", whole(sql, wholes.first().copied().unwrap_or(0.0)))
            };
            Some((matched, given.contains(&missing)))
        }
        "more_than" => {
            let v = n(condition.value)?;
            Some((format!("{c} > {}", whole(sql, v.floor())), missing > v))
        }
        "less_than" => {
            let v = n(condition.value)?;
            Some((format!("{c} < {}", whole(sql, v.ceil())), missing < v))
        }
        "between" => {
            let Some(Value::Array(range)) = condition.value.filter(|v| v.as_array().is_some_and(|a| a.len() == 2)) else {
                return Err(invalid(at, "Between needs two values, such as [10, 20]."));
            };
            let from = n(range.first())?;
            let to = n(range.get(1))?;
            let low = whole(sql, from.ceil());
            let high = whole(sql, to.floor());
            Some((format!("{c} BETWEEN {low} AND {high}"), from <= missing && missing <= to))
        }
        _ => None,
    })
}

fn beside_condition(sql: &mut Sql, beside: &BesideField, condition: &Cond<'_>, path: &str) -> Result<Option<String>, ToolError> {
    if condition.op == "empty" {
        return Ok(Some("false".to_owned()));
    }
    if condition.op == "not_empty" {
        return Ok(Some("true".to_owned()));
    }
    let Some((found, holds)) = whole_match(sql, &format!("b.{}", beside.value), &negatable(condition), beside.missing, path)? else { return Ok(None) };
    let rows_of = |m: &str| {
        format!(
            "EXISTS (SELECT 1 FROM {} b WHERE b.sub_account_id = r.sub_account_id AND b.account_id = r.account_id AND b.{} = r.id AND {m})",
            beside.table, beside.record
        )
    };
    let matched = if holds { format!("NOT {}", rows_of(&format!("NOT ({found})"))) } else { rows_of(&found) };
    Ok(Some(if condition.op == "is_not" { format!("NOT {matched}") } else { matched }))
}

#[derive(Clone, Debug)]
enum Plan {
    Ids(Vec<String>),
    Many,
    Contains { search: String, ids: Option<Vec<String>> },
}

type Plans = HashMap<usize, Plan>;

struct LinkedPlans<'a> {
    map: &'a Plans,
    reads_all: bool,
}

const FEW_SEARCHED: usize = 10_000;

const FEW_LINKED: usize = 1_000;

fn compile_defined(env: &FilterEnv, sql: &mut Sql, field: &DefinedFor, condition: &Cond<'_>, path: &str, broken: &mut Vec<String>) -> Result<String, ToolError> {
    if !defined_known(field, condition) {
        broken.push(condition.field.to_owned());
        return Ok("false".to_owned());
    }
    let every = condition.op == "empty" || condition.op == "not_empty";
    let rules: Vec<&Value> = if every { field.usable.values().collect() } else { defined_ids(condition).iter().filter_map(|id| field.usable.get(id)).collect() };
    let inner = rule_env(env);
    let any = if rules.is_empty() {
        "false".to_owned()
    } else {
        let mut parts = Vec::new();
        for rule in rules {
            parts.push(format!("coalesce({}, false)", compile_filter(&inner, sql, rule, &format!("{path}.value"), broken, None)?));
        }
        format!("({})", parts.join(" OR "))
    };
    Ok(if condition.op == "is_not" || condition.op == "empty" { format!("NOT {any}") } else { any })
}

fn tenant(alias: &str) -> String {
    format!("{alias}.sub_account_id = r.sub_account_id AND {alias}.account_id = r.account_id")
}

fn index_kind(index_type: &str) -> ValueKind {
    match index_type {
        "number" => ValueKind::Number,
        "date" => ValueKind::Date,
        "boolean" => ValueKind::Boolean,
        _ => ValueKind::Text,
    }
}

fn compile_condition(env: &FilterEnv, sql: &mut Sql, condition: &Cond<'_>, path: &str, broken: &mut Vec<String>, plans: Option<&LinkedPlans<'_>>) -> Result<String, ToolError> {
    if let Some(found) = found_anywhere(env, condition) {
        return compile_search(env, sql, found, path);
    }
    if let Some(defined) = defined_field(env, condition.field) {
        return compile_defined(env, sql, defined, condition, path, broken);
    }
    let r = resolve_field(env, condition.field, &format!("{path}.field"))?;
    let positive = negatable(condition);
    let op = condition.op;
    match r {
        FieldRef::Broken => {
            broken.push(condition.field.to_owned());
            Ok("false".to_owned())
        }
        FieldRef::Owner => {
            let owner = format!("(SELECT s.owner_id FROM record_state s WHERE {} AND s.record_id = r.id)", tenant("s"));
            match op {
                "empty" => Ok(format!("{owner} IS NULL")),
                "not_empty" => Ok(format!("{owner} IS NOT NULL")),
                "is_not" => {
                    let v = value_of(ValueKind::Uuid, condition.value, &format!("{path}.value"))?;
                    Ok(format!("{owner} IS DISTINCT FROM {}::uuid", sql.p(v)))
                }
                _ => compare(sql, &owner, ValueKind::Uuid, condition, path),
            }
        }
        FieldRef::Fact(fact) => fact_condition(env, sql, &fact, condition, path),
        FieldRef::Itself => itself(sql, condition, path),
        FieldRef::Followers => {
            let exists = |m: &str| format!("EXISTS (SELECT 1 FROM record_followers f WHERE {} AND f.record_id = r.id AND {m})", tenant("f"));
            let matched = compare(sql, "f.user_id", ValueKind::Uuid, &positive, path)?;
            Ok(existence(condition, &exists, &matched))
        }
        FieldRef::Tags => {
            let tagged = |m: &str| {
                format!(
                    "SELECT rt.record_id FROM record_tags rt JOIN tags t ON t.sub_account_id = rt.sub_account_id AND t.account_id = rt.account_id AND t.id = rt.tag_id
         WHERE rt.sub_account_id = $1 AND rt.account_id = $2 AND t.deleted_at IS NULL AND {m}"
                )
            };
            let matched = match op {
                "empty" | "not_empty" => "true".to_owned(),
                "is" | "is_not" => {
                    let named = compare(sql, "t.name", ValueKind::Text, &positive, path)?;
                    let asked = match positive.value {
                        Some(Value::Array(items)) => items.clone(),
                        other => other.cloned().into_iter().collect(),
                    };
                    let asked = sql.p(Value::Array(asked.iter().map(|v| Value::String(js_text(v))).collect()));
                    format!("({named} OR t.id = ANY (ARRAY(SELECT public.tag_called($1, $2, n) FROM unnest({asked}::text[]) n)))")
                }
                _ => compare(sql, "t.name", ValueKind::Text, &positive, path)?,
            };
            Ok(if op == "is_not" || op == "empty" { format!("NOT (r.id IN ({}))", tagged(&matched)) } else { format!("r.id = ANY (ARRAY({}))", tagged(&matched)) })
        }
        FieldRef::Created => match op {
            "empty" => Ok("false".to_owned()),
            "not_empty" => Ok("true".to_owned()),
            _ => compare_days(sql, "r.created_at", condition, path),
        },
        FieldRef::Typed { column: typed, list } => {
            let Some(table) = env.table.clone() else {
                return Err(invalid(format!("{path}.field"), format!("Filtering on {} needs {}, which are not built yet.", condition.field, env.spec.words)));
            };
            if let Some(plans) = plans {
                if let Some(Plan::Contains { search, ids }) = plans.map.get(&condition.key) {
                    if ids.is_some() || plans.reads_all {
                        let args = contains_args(env, search, &opt_text(condition.value));
                        let ids = match ids {
                            Some(ids) => format!("{}::uuid[]", sql.p(json!(ids))),
                            None => format!("ARRAY({})", search_matches(sql, &args, None)),
                        };
                        return Ok(format!("r.id = ANY ({ids})"));
                    }
                }
            }
            if let Some(fact) = own(&env.spec.facts, condition.field) {
                return fact_condition(env, sql, fact, condition, path);
            }
            if let Some(beside) = own(&env.spec.beside, condition.field) {
                if let Some(found) = beside_condition(sql, beside, condition, path)? {
                    return Ok(found);
                }
            }
            let column = typed_column(&typed);
            let self_ = env.self_;
            let exists = |m: &str| {
                if self_ {
                    if op == "is_not" { format!("(({m}) IS TRUE)") } else { format!("({m})") }
                } else {
                    format!("EXISTS (SELECT 1 FROM {table} tt WHERE {} AND tt.id = r.id AND {m})", tenant("tt"))
                }
            };
            let spec = env.spec.clone();
            let typed_kind = if has(&spec.number_columns, condition.field) {
                Some(ValueKind::Number)
            } else if has(&spec.boolean_columns, condition.field) {
                Some(ValueKind::Boolean)
            } else if has(&spec.time_columns, condition.field) {
                Some(ValueKind::Date)
            } else {
                None
            };
            if has(&spec.array_columns, condition.field) {
                let any = |m: &str| exists(&format!("EXISTS (SELECT 1 FROM unnest({column}) AS a(v) WHERE {m})"));
                if op == "empty" {
                    return Ok(format!("NOT {}", any("true")));
                }
                if op == "not_empty" {
                    return Ok(any("true"));
                }
                let matched = compare(sql, "a.v", ValueKind::Uuid, &positive, path)?;
                return Ok(if op == "is_not" { format!("NOT {}", any(&matched)) } else { any(&matched) });
            }
            if let Some(kind) = typed_kind {
                if op == "empty" {
                    return Ok(format!("NOT {}", exists(&format!("{column} IS NOT NULL"))));
                }
                if op == "not_empty" {
                    return Ok(exists(&format!("{column} IS NOT NULL")));
                }
                let money = if has(&spec.money_columns, condition.field) { Some(money_filter_value(positive.value, &format!("{path}.value"))?) } else { None };
                let asked = match &money {
                    Some(value) => positive.with_value(value.as_ref()),
                    None => positive,
                };
                let instant = kind == ValueKind::Date && !has(&spec.date_columns, condition.field);
                let mut matched = if instant {
                    compare_days(sql, &column, &asked, path)?
                } else if kind == ValueKind::Date {
                    compare_dates(sql, &column, &asked, path)?
                } else {
                    compare(sql, &column, kind, &asked, path)?
                };
                if let Some(open) = spec.open.as_ref().filter(|_| op == "overdue") {
                    matched = format!("({matched} AND {open})");
                }
                return Ok(if op == "is_not" { format!("NOT {}", exists(&matched)) } else { exists(&matched) });
            }
            let uuid_value = match positive.value {
                Some(Value::Array(items)) => items.iter().all(|v| v.as_str().is_some_and(is_uuid)),
                Some(Value::String(s)) => is_uuid(s),
                _ => false,
            };
            if positive.op == "is" && has(&spec.uuid_columns, condition.field) && uuid_value {
                let matched = compare(sql, &column, ValueKind::Uuid, &positive, path)?;
                return Ok(if op == "is_not" { format!("NOT {}", exists(&matched)) } else { exists(&matched) });
            }
            let filled = format!("{column} IS NOT NULL AND {column}::text <> ''");
            if op == "empty" {
                return Ok(format!("NOT {}", exists(&filled)));
            }
            if op == "not_empty" {
                return Ok(exists(&filled));
            }
            if let Some(values) = own(&spec.value_tables, condition.field) {
                let kind = match &values.kind {
                    None => String::new(),
                    Some(k) => format!(" AND v.kind = {}", sql.p(k.clone())),
                };
                let any = |m: &str| {
                    format!(
                        "EXISTS (SELECT 1 FROM {} v WHERE v.sub_account_id = r.sub_account_id AND v.account_id = r.account_id AND v.{} = r.id{kind} AND {m})",
                        values.table, values.record
                    )
                };
                let matched = folded_match(sql, &format!("(v.{} COLLATE \"C\")", values.value), &positive, path)?;
                return Ok(if op == "is_not" { format!("NOT {}", any(&matched)) } else { any(&matched) });
            }
            let folded = own(&spec.folded, condition.field);
            let canonical = positive.op == "is" && !matches!(positive.value, Some(Value::Array(_))) && has(&spec.lowercase_columns, condition.field);
            if folded.is_some() || canonical {
                let target = match folded {
                    Some(f) => format!("tt.{f}"),
                    None => column.clone(),
                };
                let matched = folded_match(sql, &target, &positive, path)?;
                return Ok(if op == "is_not" { format!("NOT {}", exists(&matched)) } else { exists(&matched) });
            }
            if let Some(list) = list {
                let any = |m: &str| {
                    if self_ {
                        format!("EXISTS (SELECT 1 FROM jsonb_to_recordset(tt.{list}) AS lv(value text) WHERE {m})")
                    } else {
                        format!("EXISTS (SELECT 1 FROM {table} tt, jsonb_to_recordset(tt.{list}) AS lv(value text) WHERE {} AND tt.id = r.id AND {m})", tenant("tt"))
                    }
                };
                let matched = compare(sql, "lv.value", ValueKind::Text, &positive, path)?;
                return Ok(if op == "is_not" { format!("NOT {}", any(&matched)) } else { any(&matched) });
            }
            let matched = compare(sql, &format!("{column}::text"), ValueKind::Text, &positive, path)?;
            Ok(if op == "is_not" { format!("NOT {}", exists(&matched)) } else { exists(&matched) })
        }
        FieldRef::Custom(def) => {
            let index_type = index_type_of(&def.type_);
            let column = format!("i.value_{index_type}");
            let field = sql.p(def.id.clone());
            let exists = |m: &str| {
                format!(
                    "EXISTS (SELECT 1 FROM custom_field_index i WHERE i.sub_account_id = r.sub_account_id AND i.account_id = r.account_id
                 AND i.field_id = {field}::uuid AND i.record_id = r.id AND {m})"
                )
            };
            let asked = positive.value.map(|value| def.asked_value(value));
            let positive = positive.with_value(asked.as_ref());
            let matched = if index_type == "text" && op != "empty" && op != "not_empty" {
                custom_text_match(sql, &positive, path)?
            } else if def.type_ == "datetime" && op != "empty" && op != "not_empty" {
                format!(
                    "EXISTS (SELECT 1 FROM record_state s WHERE s.sub_account_id = i.sub_account_id AND s.account_id = i.account_id AND s.record_id = i.record_id AND {})",
                    compare_days(sql, "(s.fields ->> i.field_id::text)::timestamptz", &positive, path)?
                )
            } else if index_type == "date" && op != "empty" && op != "not_empty" {
                compare_dates(sql, &column, &positive, path)?
            } else {
                compare(sql, &column, index_kind(index_type), &positive, path)?
            };
            Ok(existence(condition, &exists, &matched))
        }
        FieldRef::Linked { target, field, inner } => {
            if inner.is_none() && linked_name_expression(&target.env).is_none() {
                return Err(invalid(format!("{path}.field"), format!("Filters cannot use {}; it is a column only. Filter on one of the linked Record's fields instead.", condition.field)));
            }
            let inner = inner.as_deref();
            if let Some(plan) = plans.and_then(|p| p.map.get(&condition.key)).filter(|p| !matches!(p, Plan::Contains { .. })) {
                let mut make = |sql: &mut Sql| linked_inner(sql, condition, &target, &field, inner, path, broken);
                let ids = linked_array(env, sql, &target, plan, &mut make)?;
                return Ok(format!("r.id = ANY ({ids})"));
            }
            let mut others: Option<String> = None;
            let visibility = env.visibility.clone();
            let mut other = |sql: &mut Sql, expr: &str| -> Result<String, ToolError> {
                if others.is_none() {
                    let made = linked_inner(sql, condition, &target, &field, inner, path, broken)?;
                    others = Some(linked_targets(sql, &target, &visibility, &made));
                }
                Ok(format!("{expr} IN ({})", others.clone().unwrap_or_default()))
            };
            let parts = linked_parts(env, sql, &target, &mut other)?;
            let linked = if parts.is_empty() { "false".to_owned() } else { format!("r.id IN ({})", parts.join(" UNION ALL ")) };
            Ok(if op == "is_not" || op == "empty" { format!("NOT {linked}") } else { linked })
        }
    }
}

fn linked_inner(sql: &mut Sql, condition: &Cond<'_>, target: &LinkedTarget, field: &str, inner: Option<&FieldRef>, path: &str, broken: &mut Vec<String>) -> Result<String, ToolError> {
    let op = match condition.op {
        "is_not" => "is",
        "empty" => "not_empty",
        other => other,
    };
    let named = if inner.is_none() { linked_name_expression(&target.env) } else { None };
    if let Some(named) = named {
        let env = &target.env;
        let matched = if op == "not_empty" { format!("{named} <> ''") } else { compare(sql, &named, ValueKind::Text, &condition.with_op(op), path)? };
        return Ok(format!(
            "EXISTS (SELECT 1 FROM {} t WHERE t.sub_account_id = r.sub_account_id AND t.account_id = r.account_id AND t.id = r.id AND {matched})",
            env.table.clone().unwrap_or_default()
        ));
    }
    if field.is_empty() {
        return itself(sql, &condition.with_op(op), path);
    }
    compile_condition(&target.env, sql, &condition.with_field(field).with_op(op), path, broken, None)
}

fn itself(sql: &mut Sql, condition: &Cond<'_>, path: &str) -> Result<String, ToolError> {
    if condition.op == "not_empty" { Ok("true".to_owned()) } else { compare(sql, "r.id", ValueKind::Uuid, condition, path) }
}

fn linked_name_expression(env: &FilterEnv) -> Option<String> {
    let parts = env.spec.name_parts.as_ref()?.first()?;
    if env.table.is_none() || parts.is_empty() {
        return None;
    }
    let mut columns = Vec::new();
    for part in parts {
        let column = own(&env.spec.columns, part)?;
        if column.starts_with('(') || env.hidden.contains(part) {
            return None;
        }
        columns.push(format!("t.{column}"));
    }
    Some(format!("btrim(concat_ws(' ', {}))", columns.join(", ")))
}

fn linked_sides(env: &FilterEnv, target: &LinkedTarget) -> Vec<(Option<String>, Side)> {
    if let Some(labels) = &target.labels {
        return labels.iter().map(|(id, side)| (Some(id.clone()), *side)).collect();
    }
    let Some(kinds) = &env.label_kinds else { return vec![(None, Side::Either)] };
    let other = &target.env.kind;
    let mut out = Vec::new();
    for label in kinds.iter() {
        if label.from == env.kind && label.to == *other {
            out.push((Some(label.id.clone()), if label.from == label.to { Side::Either } else { Side::From }));
        } else if label.to == env.kind && label.from == *other {
            out.push((Some(label.id.clone()), Side::To));
        }
    }
    out
}

type Other<'a> = dyn FnMut(&mut Sql, &str) -> Result<String, ToolError> + 'a;

fn linked_parts(env: &FilterEnv, sql: &mut Sql, target: &LinkedTarget, other: &mut Other<'_>) -> Result<Vec<String>, ToolError> {
    let live = "l.sub_account_id = $1 AND l.account_id = $2 AND l.deleted_at IS NULL";
    let mut links = Vec::new();
    for (id, side) in linked_sides(env, target) {
        let named = match id {
            None => String::new(),
            Some(id) => format!(" AND l.label_id = {}::uuid", sql.p(id)),
        };
        let primary = |s: &str| if target.primary { format!(" AND l.primary_{s}") } else { String::new() };
        if side != Side::To {
            let o = other(sql, "l.to_id")?;
            links.push(format!("SELECT l.from_id FROM record_links l WHERE {live}{named}{} AND {o}", primary("from")));
        }
        if side != Side::From {
            let o = other(sql, "l.from_id")?;
            links.push(format!("SELECT l.to_id FROM record_links l WHERE {live}{named}{} AND {o}", primary("to")));
        }
    }
    links.extend(reference_parts(env, sql, target, other)?);
    Ok(links)
}

fn references_between(env: &FilterEnv, target: &LinkedTarget) -> (Option<String>, Option<String>) {
    if target.labels.is_some() || target.primary {
        return (None, None);
    }
    let mine = if env.table.is_none() { None } else { own(&env.spec.references, &target.env.kind).cloned() };
    let theirs = if target.env.table.is_none() { None } else { own(&target.env.spec.references, &env.kind).cloned() };
    (mine, theirs)
}

fn reference_parts(env: &FilterEnv, sql: &mut Sql, target: &LinkedTarget, other: &mut Other<'_>) -> Result<Vec<String>, ToolError> {
    let (mine, theirs) = references_between(env, target);
    let mut out = Vec::new();
    if let Some(mine) = mine {
        let o = other(sql, &format!("t.{mine}"))?;
        out.push(format!("SELECT t.id FROM {} t WHERE t.sub_account_id = $1 AND t.account_id = $2 AND {o}", env.table.clone().unwrap_or_default()));
    }
    if let Some(theirs) = theirs {
        let o = other(sql, "t.id")?;
        out.push(format!(
            "SELECT t.{theirs} FROM {} t WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.{theirs} IS NOT NULL AND {o}",
            target.env.table.clone().unwrap_or_default()
        ));
    }
    Ok(out)
}

type Inner<'a> = dyn FnMut(&mut Sql) -> Result<String, ToolError> + 'a;

fn linked_array(env: &FilterEnv, sql: &mut Sql, target: &LinkedTarget, plan: &Plan, inner: &mut Inner<'_>) -> Result<String, ToolError> {
    let mut read: Option<String> = None;
    let visibility = env.visibility.clone();
    let mut other = |sql: &mut Sql, expr: &str| -> Result<String, ToolError> {
        match plan {
            Plan::Ids(ids) => {
                if read.is_none() {
                    read = Some(format!("{}::uuid[]", sql.p(json!(ids))));
                }
                Ok(format!("{expr} = ANY ({})", read.clone().unwrap_or_default()))
            }
            _ => {
                if read.is_none() {
                    let made = inner(sql)?;
                    read = Some(linked_targets(sql, target, &visibility, &made));
                }
                Ok(format!("({expr} IN ({})) IS TRUE", read.clone().unwrap_or_default()))
            }
        }
    };
    let parts = linked_parts(env, sql, target, &mut other)?;
    Ok(if parts.is_empty() { "'{}'::uuid[]".to_owned() } else { format!("ARRAY(SELECT x.id FROM ({}) x(id) ORDER BY 1)", parts.join(" UNION ALL ")) })
}

#[derive(Clone)]
struct Newest {
    pool: i64,
    as_of: Option<String>,
    after: Option<ListAfter>,
}

fn linked_walk(env: &FilterEnv, sql: &mut Sql, target: &LinkedTarget, inner: &mut Inner<'_>, pool: i64, bounds: &Newest) -> Result<Option<String>, ToolError> {
    let sides = linked_sides(env, target);
    let (mine, theirs) = references_between(env, target);
    if sides.iter().any(|(id, _)| id.is_none()) || mine.is_some() || theirs.is_some() {
        return Ok(None);
    }
    if sides.is_empty() {
        return Ok(Some("'{}'::uuid[]".to_owned()));
    }
    let made = inner(sql)?;
    let others = linked_targets(sql, target, &env.visibility, &made);
    let as_of = bounds.as_of.as_ref().map(|a| format!("{}::timestamptz", sql.p(a.clone())));
    let after = bounds.after.as_ref().map(|a| (format!("{}::timestamptz", sql.p(a.at.clone())), format!("{}::uuid", sql.p(a.id.clone()))));
    let part = |mine: &str, label: &str| {
        let other = if mine == "from" { "to" } else { "from" };
        let at = format!("l.{mine}_added_at");
        let id = format!("l.{mine}_id");
        let mut wheres = vec![
            "l.sub_account_id = $1".to_owned(),
            "l.account_id = $2".to_owned(),
            "l.deleted_at IS NULL".to_owned(),
            format!("l.label_id = {label}"),
            format!("(l.{other}_id IN ({others})) IS TRUE"),
        ];
        if target.primary {
            wheres.push(format!("l.primary_{mine}"));
        }
        if let Some(as_of) = &as_of {
            wheres.push(format!("{at} <= {as_of}"));
        }
        if let Some((after_at, after_id)) = &after {
            wheres.push(format!("{at} <= {after_at}"));
            wheres.push(format!("({at}, {id}) < ({after_at}, {after_id})"));
        }
        format!("SELECT {id} AS id, {at} AS at FROM record_links l WHERE {}", wheres.join(" AND "))
    };
    let mut parts = Vec::new();
    for (id, side) in &sides {
        let label = format!("{}::uuid", sql.p(id.clone().map_or(Value::Null, Value::String)));
        if *side != Side::To {
            parts.push(part("from", &label));
        }
        if *side != Side::From {
            parts.push(part("to", &label));
        }
    }
    let joined = parts.join(" UNION ALL ");
    Ok(Some(format!(
        "ARRAY(SELECT x.id FROM (SELECT DISTINCT ON (x.at, x.id) x.at, x.id FROM ({joined}) x ORDER BY x.at DESC, x.id DESC LIMIT {}) x ORDER BY x.at DESC, x.id DESC)",
        sql.p(pool)
    )))
}

fn plannable<'a>(env: &FilterEnv, f: &'a Value) -> Option<Cond<'a>> {
    let View::Cond(c) = view(f) else { return None };
    if env.linked.is_none() || env.self_ || c.op == "is_not" || c.op == "empty" || !is_linked_field(c.field) {
        return None;
    }
    Some(c)
}

fn root_conditions<'a>(filter: &'a Value, path: &str) -> Vec<(&'a Value, String)> {
    match view(filter) {
        View::All(items) => items.iter().enumerate().flat_map(|(i, f)| root_conditions(f, &format!("{path}.all.{i}"))).collect(),
        _ => vec![(filter, path.to_owned())],
    }
}

async fn plan_root(db: &Db, env: &FilterEnv, filter: Option<&Value>, path: &str, full: bool) -> Result<Plans, Error> {
    let mut plans = Plans::new();
    let Some(filter) = filter else { return Ok(plans) };
    for (f, at) in root_conditions(filter, path) {
        let View::Cond(c) = view(f) else { continue };
        if searchable(env, &c) {
            let search = format!("{}:{}", env.kind, c.field);
            if full {
                plans.insert(c.key, Plan::Contains { search, ids: None });
                continue;
            }
            let (s, t, viewer, hidden) = contains_args(env, &search, &opt_text(c.value));
            let found = rows(
                db,
                &format!("SELECT x AS id FROM search_contains($1::uuid, $2, $3, $4::uuid, $5::text[], {}) x", FEW_SEARCHED + 1),
                &[text(&env.place.sub_account_id), text(s), text(t), Param::from(viewer), Param::array(&hidden)],
            )
            .await?;
            let ids = if found.len() <= FEW_SEARCHED { Some(found.iter().map(|r| r.string("id")).collect()) } else { None };
            plans.insert(c.key, Plan::Contains { search, ids });
            continue;
        }
        let Some(c) = plannable(env, f) else { continue };
        let FieldRef::Linked { target, field, inner: Some(inner) } = resolve_field(env, c.field, &format!("{at}.field"))? else { continue };
        let mut sql = Sql::new(vec![text(&env.place.sub_account_id), text(&env.place.account_id)]);
        let mut broken: Vec<String> = Vec::new();
        let made = linked_inner(&mut sql, &c, &target, &field, Some(&inner), &at, &mut broken)?;
        let others = linked_targets(&mut sql, &target, &env.visibility, &made);
        if !broken.is_empty() {
            continue;
        }
        if full && !env.visibility.only_assigned && c.op == "not_empty" {
            plans.insert(c.key, Plan::Many);
            continue;
        }
        let found = rows(db, &format!("SELECT x.id FROM ({others}) x LIMIT {}", FEW_LINKED + 1), &sql.params).await?;
        plans.insert(c.key, if found.len() <= FEW_LINKED { Plan::Ids(found.iter().map(|r| r.string("id")).collect()) } else { Plan::Many });
    }
    Ok(plans)
}

type ContainsArgs = (String, String, Option<String>, Vec<String>);

fn contains_args(env: &FilterEnv, search: &str, text: &str) -> ContainsArgs {
    let visibility = &env.visibility;
    let owned = env.sight.as_ref().is_some_and(|s| s.owned.is_some());
    let viewer = if visibility.only_assigned && !owned { Some(visibility.viewer_id.clone().unwrap_or_else(|| NOBODY.to_owned())) } else { None };
    (search.to_owned(), text.to_owned(), viewer, env.hidden.iter().cloned().collect())
}

const NOBODY: &str = "00000000-0000-0000-0000-000000000000";

fn search_column(env: &FilterEnv, f: &Cond<'_>) -> bool {
    if f.op != "contains" || env.self_ || env.table.is_none() || env.hidden.contains(f.field) {
        return false;
    }
    if !has(&env.spec.searched, f.field) {
        return false;
    }
    matches!(f.value, Some(Value::String(_) | Value::Number(_)))
}

fn searchable(env: &FilterEnv, f: &Cond<'_>) -> bool {
    search_column(env, f) && has_run(&opt_text(f.value))
}

const LARGE_SEARCH: i64 = 750_000;
const SINGLE_CHARACTER_SCAN: i64 = 150_000;
const SOURCE_SAMPLE: i64 = 1_024;
const MAX_COMBINED_WORDS: usize = 16;
const FEW_WORD_MATCHES: i64 = 16;

#[derive(Clone, Debug)]
struct SearchWord {
    text: String,
    fields: Vec<String>,
    indexed: bool,
}

fn search_matches(sql: &mut Sql, args: &ContainsArgs, limit: Option<i64>) -> String {
    let a = sql.p(args.0.clone());
    let b = sql.p(args.1.clone());
    let c = sql.p(args.2.clone().map_or(Value::Null, Value::String));
    let d = sql.p(json!(args.3));
    format!("SELECT x FROM search_contains($1::uuid, {a}, {b}, {c}::uuid, {d}::text[], {}) x", limit.map_or_else(|| "NULL".to_owned(), |l| l.to_string()))
}

fn same_primitive(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(Value::Number(x)), Some(Value::Number(y))) => x.as_f64() == y.as_f64(),
        (Some(Value::String(x)), Some(Value::String(y))) => x == y,
        (Some(Value::Bool(x)), Some(Value::Bool(y))) => x == y,
        (Some(Value::Null), Some(Value::Null)) => true,
        (Some(x), Some(y)) => std::ptr::eq(x, y),
        _ => false,
    }
}

fn search_words(env: &FilterEnv, filter: &Value) -> Option<Vec<SearchWord>> {
    let single = [filter.clone()];
    let groups: &[Value] = match view(filter) {
        View::All(items) => items,
        _ => &single,
    };
    if groups.len() > MAX_COMBINED_WORDS {
        return None;
    }
    let mut words = Vec::new();
    for group in groups {
        let View::Any(choices) = view(group) else { return None };
        if choices.len() < 2 {
            return None;
        }
        let first = choices.first()?;
        if !is_condition(first) {
            return None;
        }
        let first_value = first.get("value");
        if !choices.iter().all(|c| is_condition(c) && same_primitive(c.get("value"), first_value) && search_column(env, &Cond::of(c))) {
            return None;
        }
        let fields: IndexSet<String> = choices.iter().map(|c| Cond::of(c).field.to_owned()).collect();
        if fields.len() != choices.len() || env.defined.as_ref().is_some_and(|d| d.iter().any(|d| fields.contains(&d.field.field) || d.field.column.as_ref().is_some_and(|c| fields.contains(c)))) {
            return None;
        }
        let text = opt_text(first_value);
        if text.is_empty() || choices.iter().any(|c| {
            let field = Cond::of(c).field;
            own(&env.spec.folded, field).is_none() && own(&env.spec.value_tables, field).is_none()
        }) {
            return None;
        }
        let indexed = has_run(&text);
        words.push(SearchWord { text, fields: fields.into_iter().collect(), indexed });
    }
    if words.is_empty() { None } else { Some(words) }
}

fn indexed_word_matches(env: &FilterEnv, sql: &mut Sql, fields: &[String], text: &str, limit: Option<i64>) -> String {
    let parts: Vec<String> = fields.iter().map(|field| search_matches(sql, &contains_args(env, &format!("{}:{field}", env.kind), text), limit)).collect();
    parts.join(" UNION ALL ") + &limit.filter(|l| *l != 0).map_or_else(String::new, |l| format!(" LIMIT {l}"))
}

fn word_matches(env: &FilterEnv, sql: &mut Sql, word: &SearchWord, sample: bool) -> String {
    if word.indexed && !sample {
        return indexed_word_matches(env, sql, &word.fields, &word.text, None);
    }
    let term = format!("('%' || lower({}::text) || '%')", sql.p(escape_like(&word.text)));
    let mut sources: IndexMap<String, (Vec<String>, Vec<String>)> = IndexMap::new();
    let table = env.table.clone().unwrap_or_default();
    for field in &word.fields {
        let values = own(&env.spec.value_tables, field);
        let source = match values {
            Some(v) => format!("t.{} FROM {}", v.record, v.table),
            None => format!("t.id FROM {table}"),
        };
        let column = match values {
            Some(v) => format!("(t.{} COLLATE \"C\")", v.value),
            None => format!("t.{}", own(&env.spec.folded, field).cloned().unwrap_or_else(|| "undefined".to_owned())),
        };
        let kind = match values.and_then(|v| v.kind.clone()) {
            None => String::new(),
            Some(k) => format!("t.kind = {} AND ", sql.p(k)),
        };
        let group = sources.entry(source).or_default();
        group.0.push(field.clone());
        group.1.push(format!("({kind}{column} LIKE {term} ESCAPE '\\')"));
    }
    sources
        .into_iter()
        .map(|(source, (fields, tests))| {
            let scan = format!("SELECT {source} t WHERE t.sub_account_id = $1 AND t.account_id = $2 AND ({})", tests.join(" OR "));
            if !word.indexed {
                return scan;
            }
            let probe = indexed_word_matches(env, sql, &fields, &word.text, Some(SOURCE_SAMPLE));
            format!(
                "(WITH sample AS MATERIALIZED ({probe})
      SELECT x FROM sample WHERE (SELECT count(*) FROM sample) < {SOURCE_SAMPLE}
      UNION ALL {scan} AND (SELECT count(*) FROM sample) = {SOURCE_SAMPLE})"
            )
        })
        .collect::<Vec<_>>()
        .join(" UNION ALL ")
}

fn matching_words(env: &FilterEnv, sql: &mut Sql, filter: &Value, words: &[SearchWord], size: i64) -> Result<Option<String>, ToolError> {
    if words.len() == 1 && words.first().is_some_and(|w| js::len16(&w.text) == 1) && !env.visibility.only_assigned && size < SINGLE_CHARACTER_SCAN {
        return Ok(None);
    }
    let queries: Vec<String> = words.iter().map(|word| word_matches(env, sql, word, size >= LARGE_SEARCH)).collect();
    if queries.len() == 1 {
        return Ok(Some(format!("r.id = ANY (ARRAY({}))", queries[0])));
    }
    let matches = queries.iter().map(|select| format!("({select})")).collect::<Vec<_>>().join(" INTERSECT ");
    let indexed: Vec<&SearchWord> = words.iter().filter(|w| w.indexed).collect();
    if indexed.is_empty() {
        return Ok(Some(format!("r.id = ANY (ARRAY({matches}))")));
    }
    let probes: Vec<String> = indexed.iter().map(|w| format!("(ARRAY({}))", indexed_word_matches(env, sql, &w.fields, &w.text, Some(FEW_WORD_MATCHES)))).collect();
    let check = compile_filter(env, sql, filter, "filter", &mut Vec::new(), None)?;
    Ok(Some(format!(
        "r.id = ANY ((WITH samples(ids) AS MATERIALIZED (VALUES {}),
    few AS (SELECT ids FROM samples WHERE cardinality(ids) < {FEW_WORD_MATCHES} LIMIT 1)
    SELECT CASE WHEN EXISTS (SELECT FROM few)
      THEN ARRAY(SELECT r.id FROM (SELECT id, $1::uuid AS sub_account_id, $2::uuid AS account_id FROM unnest((SELECT ids FROM few)) id) r WHERE {check})
      ELSE ARRAY({matches}) END)::uuid[])",
        probes.join(", ")
    )))
}

fn typed_selection(env: &FilterEnv, root: &[(&Value, String)]) -> bool {
    let spec = &env.spec;
    if env.table.is_none() || env.self_ {
        return false;
    }
    fn cond(f: &Value) -> Option<Cond<'_>> {
        if is_condition(f) { Some(Cond::of(f)) } else { None }
    }
    root.iter().any(|(f, _)| cond(f).is_some_and(|c| c.op == "is" && has(&spec.uuid_columns, c.field)))
        && root.iter().all(|(f, _)| cond(f).is_some_and(|c| c.op == "is" && own(&spec.columns, c.field).is_some() && defined_field(env, c.field).is_none()))
}

fn compile_root(
    env: &FilterEnv,
    sql: &mut Sql,
    filter: &Value,
    path: &str,
    broken: &mut Vec<String>,
    plans: &LinkedPlans<'_>,
    newest: Option<&Newest>,
) -> Result<(String, Option<String>), ToolError> {
    let root = root_conditions(filter, path);
    let linked = root.iter().position(|(f, _)| {
        let View::Cond(c) = view(f) else { return false };
        plans.map.get(&c.key).is_some_and(|p| !matches!(p, Plan::Contains { .. }))
    });
    let Some(linked) = linked else {
        if root.len() < 2 || !typed_selection(env, &root) {
            return Ok((compile_filter(env, sql, filter, path, broken, Some(plans))?, None));
        }
        let self_env = FilterEnv { self_: true, ..env.clone() };
        let matches = compile_filter(&self_env, sql, filter, path, broken, Some(plans))?;
        return Ok((
            format!(
                "EXISTS (SELECT 1 FROM {} tt WHERE tt.sub_account_id = r.sub_account_id AND tt.account_id = r.account_id AND tt.id = r.id AND {matches})",
                env.table.clone().unwrap_or_default()
            ),
            None,
        ));
    };
    let (linked_value, linked_path) = (root[linked].0, root[linked].1.clone());
    let condition = Cond::of(linked_value);
    let FieldRef::Linked { target, field, inner } = resolve_field(env, condition.field, &format!("{linked_path}.field"))? else {
        return Ok((compile_filter(env, sql, filter, path, broken, Some(plans))?, None));
    };
    let Some(plan) = plans.map.get(&condition.key).cloned() else { return Ok((compile_filter(env, sql, filter, path, broken, Some(plans))?, None)) };
    let others: Vec<usize> = (0..root.len()).filter(|i| *i != linked).collect();
    if let Some(newest) = newest {
        if matches!(plan, Plan::Ids(_)) || env.self_ {
            return Ok((compile_filter(env, sql, filter, path, broken, Some(plans))?, None));
        }
        let inner_ref = inner.as_deref();
        let mut walk_broken: Vec<String> = Vec::new();
        let walk = {
            let mut make = |sql: &mut Sql| linked_inner(sql, &condition, &target, &field, inner_ref, &linked_path, &mut walk_broken);
            linked_walk(env, sql, &target, &mut make, newest.pool, newest)?
        };
        broken.extend(walk_broken);
        let Some(walk) = walk else { return Ok((compile_filter(env, sql, filter, path, broken, Some(plans))?, None)) };
        let mut wheres = vec!["r.id = ANY ((SELECT w.ids FROM w)::uuid[])".to_owned()];
        for i in &others {
            wheres.push(compile_filter(env, sql, root[*i].0, &root[*i].1, broken, Some(plans))?);
        }
        return Ok((wheres.join(" AND "), Some(walk)));
    }
    let typed_of = |i: &usize| {
        let (f, at) = &root[*i];
        let View::Cond(c) = view(f) else { return false };
        if is_linked_field(c.field) {
            return false;
        }
        matches!(resolve_field(env, c.field, &format!("{at}.field")), Ok(FieldRef::Typed { .. }))
    };
    let own_ones: Vec<usize> = if env.table.is_none() || env.self_ { Vec::new() } else { others.iter().copied().filter(|i| typed_of(i)).collect() };
    if own_ones.is_empty() {
        return Ok((compile_filter(env, sql, filter, path, broken, Some(plans))?, None));
    }
    let inner_ref = inner.as_deref();
    let mut array_broken: Vec<String> = Vec::new();
    let ids = {
        let mut make = |sql: &mut Sql| linked_inner(sql, &condition, &target, &field, inner_ref, &linked_path, &mut array_broken);
        linked_array(env, sql, &target, &plan, &mut make)?
    };
    broken.extend(array_broken);
    let self_env = FilterEnv { self_: true, ..env.clone() };
    let mut matches = Vec::new();
    for i in &own_ones {
        matches.push(compile_filter(&self_env, sql, root[*i].0, &root[*i].1, broken, Some(plans))?);
    }
    let mut rest = Vec::new();
    for i in others.iter().filter(|i| !own_ones.contains(i)) {
        rest.push(compile_filter(env, sql, root[*i].0, &root[*i].1, broken, Some(plans))?);
    }
    let set = format!(
        "ARRAY(SELECT tt.id FROM {} tt CROSS JOIN LATERAL (SELECT tt.sub_account_id, tt.account_id, tt.id) r
                     WHERE tt.sub_account_id = $1 AND tt.account_id = $2 AND tt.id = ANY ({ids}) AND {} ORDER BY tt.id)",
        env.table.clone().unwrap_or_default(),
        matches.join(" AND ")
    );
    let mut wheres = vec![format!("r.id = ANY ({set})")];
    wheres.extend(rest);
    Ok((wheres.join(" AND "), None))
}

fn viewer_seen(sql: &mut Sql, sight: Option<&KindSight>, visibility: &RecordVisibility, alias: &str, owned_wrap: &dyn Fn(String) -> String) -> String {
    let mut seen = "true".to_owned();
    if sight.is_some_and(|s| s.none) {
        seen = "false".to_owned();
    } else if visibility.only_assigned {
        match &visibility.viewer_id {
            None => seen = "false".to_owned(),
            Some(viewer_id) => {
                let viewer = format!("{}::uuid", sql.p(viewer_id.clone()));
                let owned = match sight.and_then(|s| s.owned.clone()) {
                    Some(owned) => owned_wrap(owned(&viewer)),
                    None => format!(
                        "EXISTS (SELECT 1 FROM record_state s WHERE s.sub_account_id = {alias}.sub_account_id AND s.account_id = {alias}.account_id AND s.record_id = {alias}.id AND s.owner_id = {viewer})"
                    ),
                };
                seen = format!(
                    "({owned}
               OR EXISTS (SELECT 1 FROM record_followers f WHERE f.sub_account_id = {alias}.sub_account_id AND f.account_id = {alias}.account_id AND f.record_id = {alias}.id AND f.user_id = {viewer}))"
                );
            }
        }
    }
    seen
}

fn linked_targets(sql: &mut Sql, target: &LinkedTarget, visibility: &RecordVisibility, inner: &str) -> String {
    let sight = target.env.sight.as_ref();
    let mut seen = viewer_seen(sql, sight, visibility, "r", &|owned| format!("({owned})"));
    if seen != "false" {
        if let Some(w) = sight.and_then(|s| s.where_.clone()) {
            let clause = w(&mut |v| sql.p(v));
            seen = format!("{seen} AND ({clause})");
        }
    }
    let kind = sql.p(target.env.kind.clone());
    format!("SELECT r.id FROM records r WHERE r.sub_account_id = $1 AND r.account_id = $2 AND r.kind = {kind} AND r.deleted_at IS NULL AND {seen} AND {inner}")
}

pub fn typed_column(column: &str) -> String {
    if column.starts_with('(') { column.to_owned() } else { format!("tt.{column}") }
}

fn as_record(condition: &str) -> String {
    format!("EXISTS (SELECT 1 FROM records r WHERE r.sub_account_id = o.sub_account_id AND r.account_id = o.account_id AND r.id = o.id AND ({condition}))")
}

fn linked_seen(sql: &mut Sql, target: &LinkedTarget, visibility: &RecordVisibility) -> String {
    let sight = target.env.sight.as_ref();
    let mut seen = viewer_seen(sql, sight, visibility, "o", &|owned| as_record(&owned));
    if seen != "false" {
        if let Some(w) = sight.and_then(|s| s.where_.clone()) {
            let clause = w(&mut |v| sql.p(v));
            seen = format!("{seen} AND {}", as_record(&clause));
        }
    }
    seen
}

fn linked_join(sql: &mut Sql, target: &LinkedTarget, visibility: &RecordVisibility, select: &str) -> String {
    let sides = if target.primary {
        "((l.from_id = r.id AND l.primary_from) OR (l.to_id = r.id AND l.primary_to))".to_owned()
    } else {
        match &target.labels {
            None => "(l.from_id = r.id OR l.to_id = r.id)".to_owned(),
            Some(labels) => {
                let parts: Vec<String> = labels
                    .iter()
                    .map(|(id, side)| {
                        let id = format!("{}::uuid", sql.p(id.clone()));
                        let side = match side {
                            Side::From => "l.from_id = r.id",
                            Side::To => "l.to_id = r.id",
                            Side::Either => "(l.from_id = r.id OR l.to_id = r.id)",
                        };
                        format!("(l.label_id = {id} AND {side})")
                    })
                    .collect();
                format!("({})", parts.join(" OR "))
            }
        }
    };
    let seen = linked_seen(sql, target, visibility);
    let kind = sql.p(target.env.kind.clone());
    format!(
        "SELECT {select} FROM record_links l
     JOIN records o ON o.sub_account_id = l.sub_account_id AND o.account_id = l.account_id
       AND o.id = CASE WHEN l.from_id = r.id THEN l.to_id ELSE l.from_id END AND o.kind = {kind} AND o.deleted_at IS NULL
     WHERE l.sub_account_id = r.sub_account_id AND l.account_id = r.account_id AND l.deleted_at IS NULL AND {sides} AND {seen}"
    )
}

fn compile_filter(env: &FilterEnv, sql: &mut Sql, filter: &Value, path: &str, broken: &mut Vec<String>, plans: Option<&LinkedPlans<'_>>) -> Result<String, ToolError> {
    match view(filter) {
        View::All(items) => {
            if items.is_empty() {
                return Ok("true".to_owned());
            }
            let mut parts = Vec::new();
            for (i, f) in items.iter().enumerate() {
                parts.push(compile_filter(env, sql, f, &format!("{path}.all.{i}"), broken, plans)?);
            }
            Ok(format!("({})", parts.join(" AND ")))
        }
        View::Any(items) => {
            if items.is_empty() {
                return Ok("false".to_owned());
            }
            let mut parts = Vec::new();
            for (i, f) in items.iter().enumerate() {
                parts.push(compile_filter(env, sql, f, &format!("{path}.any.{i}"), broken, None)?);
            }
            Ok(format!("({})", parts.join(" OR ")))
        }
        View::Cond(c) => compile_condition(env, sql, &c, path, broken, plans),
    }
}

#[derive(Clone, Default)]
pub struct QueryOptions<'a> {
    pub filter: Option<&'a Value>,
    pub dated_by: Option<DatedBy>,
    pub ids: Option<Vec<String>>,
    pub exclude: Vec<String>,
    pub sort: Vec<Sort>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
    pub trash: bool,
    pub path: Option<String>,
    pub created_from: Option<String>,
    pub created_to: Option<String>,
    pub as_of: Option<String>,
    pub where_: Option<Where>,
    pub owned: Option<Owned>,
    pub position: Option<ListPosition>,
    pub uncounted: bool,
    pub count_only: bool,
}

fn reads_field(env: &FilterEnv, filter: Option<&Value>, name: &str) -> bool {
    let Some(filter) = filter else { return false };
    match view(filter) {
        View::All(items) | View::Any(items) => items.iter().any(|f| reads_field(env, Some(f), name)),
        View::Cond(c) => match defined_field(env, c.field) {
            Some(defined) => {
                let inner = rule_env(env);
                defined.usable.values().any(|rule| reads_field(&inner, Some(rule), name))
            }
            None => c.field == name,
        },
    }
}

fn unordered(env: &FilterEnv, filter: Option<&Value>) -> bool {
    let Some(filter) = filter else { return false };
    match view(filter) {
        View::All(items) | View::Any(items) => items.iter().any(|f| unordered(env, Some(f))),
        View::Cond(c) => match defined_field(env, c.field) {
            Some(defined) => {
                let inner = rule_env(env);
                defined.usable.values().any(|rule| unordered(&inner, Some(rule)))
            }
            None => c.op == "contains" || is_linked_field(c.field),
        },
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct QueryResult {
    pub ids: Vec<String>,
    pub count: i64,
    pub as_of: Option<String>,
    pub broken: Vec<String>,
    pub next: Option<ListPosition>,
}

const LIVE_TOTAL: &str = "SELECT sum(live) FROM record_counts WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3";

fn count_of(value: &Value) -> i64 {
    match value {
        Value::String(s) => js::number(s) as i64,
        Value::Number(n) => n.as_f64().unwrap_or(0.0) as i64,
        _ => 0,
    }
}

pub async fn live_count(db: &Db, place: &Place, kind: &str) -> Result<i64, Error> {
    let found = rows(db, &format!("SELECT ({LIVE_TOTAL}) AS n"), &[text(&place.sub_account_id), text(&place.account_id), text(kind)]).await?;
    Ok(found.first().map_or(0, |r| count_of(&r.value("n"))))
}

pub async fn live_kinds(db: &Db, place: &Place) -> Result<IndexMap<String, i64>, Error> {
    let found = rows(
        db,
        "SELECT kind, sum(live) AS n FROM record_counts WHERE sub_account_id = $1 AND account_id = $2 GROUP BY kind HAVING sum(live) > 0 ORDER BY kind",
        &[text(&place.sub_account_id), text(&place.account_id)],
    )
    .await?;
    Ok(found.iter().map(|r| (r.string("kind"), count_of(&r.value("n")))).collect())
}

#[derive(Clone, Debug)]
pub struct DatedBy {
    pub field: String,
    pub zone: String,
}

fn own_date(env: &FilterEnv, sql: &mut Sql, dated: &DatedBy) -> Result<Option<(String, String)>, ToolError> {
    let def = match (resolve_field(env, &dated.field, "dateBy")?, &env.table) {
        (FieldRef::Custom(def), _) => def,
        (FieldRef::Typed { column, .. }, Some(table)) if has(&env.spec.date_columns, &dated.field) => {
            let at = format!("({}::timestamp AT TIME ZONE {})", typed_column(&column), sql.p(dated.zone.clone()));
            return Ok(Some((at, format!("FROM {table} tt WHERE tt.sub_account_id = r.sub_account_id AND tt.account_id = r.account_id AND tt.id = r.id"))));
        }
        _ => return Ok(None),
    };
    if index_type_of(&def.type_) != "date" {
        return Ok(None);
    }
    let at = if def.type_ == "datetime" {
        "(SELECT (s.fields ->> i.field_id::text)::timestamptz FROM record_state s WHERE s.sub_account_id = i.sub_account_id AND s.account_id = i.account_id AND s.record_id = i.record_id)".to_owned()
    } else {
        format!("(i.value_date::timestamp AT TIME ZONE {})", sql.p(dated.zone.clone()))
    };
    let row = format!(
        "FROM custom_field_index i WHERE i.sub_account_id = r.sub_account_id AND i.account_id = r.account_id AND i.field_id = {}::uuid AND i.record_id = r.id",
        sql.p(def.id.clone())
    );
    Ok(Some((at, row)))
}

const AT: &str = "to_char(r.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"')";

fn same_where(a: &Where, b: Option<&Where>) -> bool {
    b.is_some_and(|b| Arc::ptr_eq(a, b))
}

fn match_conditions(
    env: &FilterEnv,
    sql: &mut Sql,
    options: &QueryOptions<'_>,
    as_of: Option<&str>,
    plans: &LinkedPlans<'_>,
    broken: &mut Vec<String>,
    newest: Option<&Newest>,
) -> Result<(Vec<String>, Option<String>), ToolError> {
    let mut conditions = vec![
        "r.sub_account_id = $1".to_owned(),
        "r.account_id = $2".to_owned(),
        "r.kind = $3".to_owned(),
        if options.trash { "r.deleted_at IS NOT NULL" } else { "r.deleted_at IS NULL" }.to_owned(),
    ];
    if let Some(ids) = &options.ids {
        conditions.push(format!("r.id = ANY ({}::uuid[])", sql.p(json!(ids))));
    }
    if !options.exclude.is_empty() {
        conditions.push(format!("NOT (r.id = ANY ({}::uuid[]))", sql.p(json!(options.exclude))));
    }
    let own = options.dated_by.as_ref().map(|dated| own_date(env, sql, dated)).transpose()?;
    let at = match &own {
        Some(Some((at, _))) => at,
        _ => "r.created_at",
    };
    let mut span = Vec::new();
    if let Some(from) = &options.created_from {
        span.push(format!("{at} >= {}::timestamptz", sql.p(from.clone())));
    }
    if let Some(to) = &options.created_to {
        span.push(format!("{at} < {}::timestamptz", sql.p(to.clone())));
    }
    match &own {
        None => conditions.extend(span),
        Some(Some((_, row))) => conditions.push(format!("EXISTS (SELECT 1 {row}{})", span.iter().map(|c| format!(" AND {c}")).collect::<String>())),
        Some(None) => broken.extend(options.dated_by.iter().map(|dated| dated.field.clone())),
    }
    if let Some(as_of) = as_of {
        conditions.push(format!("r.created_at <= {}::timestamptz", sql.p(as_of.to_owned())));
    }
    let mut walk = None;
    if let Some(filter) = options.filter {
        let (wheres, w) = compile_root(env, sql, filter, options.path.as_deref().unwrap_or("filter"), broken, plans, newest)?;
        conditions.push(wheres);
        walk = w;
    }
    if let Some(w) = &options.where_ {
        conditions.push(format!("({})", w(&mut |v| sql.p(v))));
    }
    if let Some(w) = env.sight.as_ref().and_then(|s| s.where_.clone()) {
        if !same_where(&w, options.where_.as_ref()) {
            conditions.push(format!("({})", w(&mut |v| sql.p(v))));
        }
    }
    Ok((conditions, walk))
}

fn seen_rows(env: &FilterEnv, visibility: &RecordVisibility, options: &QueryOptions<'_>, wheres: &str, param: &mut dyn FnMut(Value) -> String, by_id: bool) -> String {
    if !visibility.only_assigned {
        return format!("SELECT r.* FROM records r WHERE {wheres}");
    }
    let viewer = param(visibility.viewer_id.clone().map_or(Value::Null, Value::String));
    let owned_by = options.owned.clone().or_else(|| env.sight.as_ref().and_then(|s| s.owned.clone()));
    let owned = match &owned_by {
        Some(owned) => format!("({})", owned(&format!("{viewer}::uuid"))),
        None => format!(
            "EXISTS (SELECT 1 FROM record_state s WHERE s.sub_account_id = r.sub_account_id AND s.account_id = r.account_id AND s.record_id = r.id AND s.owner_id = {viewer}::uuid)"
        ),
    };
    let followed = format!(
        "EXISTS (SELECT 1 FROM record_followers f WHERE f.sub_account_id = r.sub_account_id AND f.account_id = r.account_id AND f.record_id = r.id AND f.user_id = {viewer}::uuid)"
    );
    if by_id && owned_by.is_none() {
        let assigned = format!(
            "EXISTS (SELECT FROM record_state WHERE sub_account_id = $1 AND account_id = $2 AND owner_id = {viewer}::uuid)
      OR EXISTS (SELECT FROM record_followers WHERE sub_account_id = $1 AND account_id = $2 AND user_id = {viewer}::uuid)"
        );
        return format!("SELECT r.* FROM records r WHERE ({assigned}) AND {wheres} AND ({owned} OR {followed})");
    }
    format!("SELECT r.* FROM records r WHERE {wheres} AND {owned} UNION ALL SELECT r.* FROM records r WHERE {wheres} AND {followed} AND NOT {owned}")
}

#[derive(Clone, Debug)]
pub enum Selection<'a> {
    Ids(Vec<String>),
    Filter(&'a Value),
}

pub async fn export_selection(db: &Db, env: &FilterEnv, selection: Selection<'_>) -> Result<Option<(String, Vec<Param>)>, Error> {
    let visibility = &env.visibility;
    if env.sight.as_ref().is_some_and(|s| s.none) || (visibility.only_assigned && visibility.viewer_id.is_none()) {
        return Ok(None);
    }
    let options = match selection {
        Selection::Ids(ids) => QueryOptions { ids: Some(ids), path: Some("selection.filter".to_owned()), ..QueryOptions::default() },
        Selection::Filter(filter) => QueryOptions { filter: Some(filter), path: Some("selection.filter".to_owned()), ..QueryOptions::default() },
    };
    let map = plan_root(db, env, options.filter, "selection.filter", true).await?;
    let mut sql = Sql::new(vec![text(&env.place.sub_account_id), text(&env.place.account_id), text(&env.kind)]);
    let mut broken = Vec::new();
    let terms = options.filter.and_then(|f| search_words(env, f));
    let words = match (options.filter, &terms) {
        (Some(filter), Some(terms)) => matching_words(env, &mut sql, filter, terms, LARGE_SEARCH)?,
        _ => None,
    };
    let empty = QueryOptions::default();
    let (mut conditions, _) = match_conditions(env, &mut sql, if words.is_some() { &empty } else { &options }, None, &LinkedPlans { map: &map, reads_all: true }, &mut broken, None)?;
    if !broken.is_empty() {
        return Ok(None);
    }
    let by_id = words.is_some();
    if let Some(words) = words {
        conditions.push(words);
    }
    let from = seen_rows(env, visibility, &options, &conditions.join(" AND "), &mut |v| sql.p(v), by_id);
    Ok(Some((from, sql.params)))
}

const FEW_FIELD_MATCHES: i64 = 1_000;

async fn indexed_matches(db: &Db, env: &FilterEnv, options: &QueryOptions<'_>) -> Result<Option<(i64, Option<Vec<String>>)>, Error> {
    let Some(filter) = options.filter else { return Ok(None) };
    if !is_condition(filter) {
        return Ok(None);
    }
    let c = Cond::of(filter);
    if c.op != "is" || matches!(c.value, Some(Value::Array(_))) || options.ids.is_some() || !options.exclude.is_empty() || defined_field(env, c.field).is_some() {
        return Ok(None);
    }
    let path = options.path.clone().unwrap_or_else(|| "filter".to_owned());
    let FieldRef::Custom(def) = resolve_field(env, c.field, &format!("{path}.field"))? else { return Ok(None) };
    if def.kind != env.kind || index_type_of(&def.type_) != "text" {
        return Ok(None);
    }
    let mut sql = Sql::new(vec![text(&env.place.sub_account_id), text(&env.place.account_id), text(&env.kind), text(&def.id)]);
    let matched = custom_text_match(&mut sql, &c, &path)?;
    let found = rows(
        db,
        &format!(
            "SELECT count(*) AS n,
            CASE WHEN count(*) <= {FEW_FIELD_MATCHES} THEN array_agg(record_id) FILTER (WHERE ord <= {FEW_FIELD_MATCHES}) END AS ids
       FROM (SELECT record_id, row_number() OVER () AS ord FROM (
         SELECT DISTINCT i.record_id FROM custom_field_index i
         WHERE i.sub_account_id = $1 AND i.account_id = $2 AND i.field_id = $4 AND {matched}
           AND NOT EXISTS (SELECT FROM records r WHERE r.sub_account_id = $1 AND r.account_id = $2
             AND r.kind = $3 AND r.deleted_at IS NOT NULL AND r.id = i.record_id)
       ) live) matches"
        ),
        &sql.params,
    )
    .await?;
    let result = found.first();
    let count = result.map_or(0, |r| count_of(&r.value("n")));
    let ids = if count == 0 {
        Some(Vec::new())
    } else {
        result.and_then(|r| r.value("ids").as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()))
    };
    Ok(Some((count, ids)))
}

pub async fn query_records(db: &Db, env: &FilterEnv, visibility: &RecordVisibility, options: &QueryOptions<'_>) -> Result<QueryResult, Error> {
    if env.sight.as_ref().is_some_and(|s| s.none) {
        return Ok(QueryResult::default());
    }
    let as_of = match &options.position {
        Some(position) => position.as_of.clone(),
        None => options.as_of.clone(),
    };
    let whole = options.filter.is_none()
        && options.ids.is_none()
        && options.exclude.is_empty()
        && options.created_from.is_none()
        && options.created_to.is_none()
        && as_of.is_none()
        && options.where_.is_none()
        && env.sight.as_ref().is_none_or(|s| s.where_.is_none())
        && options.owned.is_none()
        && !options.trash
        && !visibility.only_assigned;
    let position = options.position.as_ref();
    let counted = whole && !options.uncounted && position.is_none_or(|p| p.count.is_none());
    let reads_all = options.limit.is_none()
        || !options.sort.is_empty()
        || (!options.uncounted && position.is_none_or(|p| p.count.is_none()) && position.map_or(options.offset.unwrap_or(0), |p| p.offset) == 0 && position.is_none_or(|p| p.after.is_none()));
    let words = if reads_all && options.ids.is_none() { options.filter.and_then(|f| search_words(env, f)) } else { None };
    let measure = counted || words.is_some();
    let clock = rows(
        db,
        &format!(
            "SELECT to_char(now() AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS at, {} AS n",
            if measure { format!("({LIVE_TOTAL})") } else { "NULL".to_owned() }
        ),
        &if measure { vec![text(&env.place.sub_account_id), text(&env.place.account_id), text(&env.kind)] } else { Vec::new() },
    )
    .await?;
    let Some(clock) = clock.first() else { return Err(Error::other("the database gave no time")) };
    let size = count_of(&clock.value("n"));
    let page = PagePlan { at: as_of.clone().unwrap_or_else(|| clock.string("at")), total: if counted { Some(size) } else { None }, reads_all, words, size };
    let full = options.limit.is_none() && (options.count_only || options.uncounted);
    let plans = plan_root(db, env, options.filter, options.path.as_deref().unwrap_or("filter"), full).await?;
    let newest = options.uncounted
        && options.sort.is_empty()
        && options.limit.is_some()
        && (position.is_some_and(|p| p.after.is_some()) || position.map_or(options.offset.unwrap_or(0), |p| p.offset) == 0);
    if newest {
        if let Some(found) = page_of(db, env, visibility, options, &page, &plans, true).await? {
            return Ok(found);
        }
    }
    Ok(page_of(db, env, visibility, options, &page, &plans, false).await?.unwrap_or_default())
}

fn historical_key(def: &FieldDef, raw: &str) -> String {
    if def.type_ == "datetime" {
        return format!("to_jsonb(left({raw} #>> '{{}}', 10))");
    }
    if index_type_of(&def.type_) != "text" || def.type_ == "users" || def.type_ == "file" {
        return raw.to_owned();
    }
    format!(
        "(SELECT to_jsonb(CASE
      WHEN octet_length(s.v) <= 2000 THEN s.v
      WHEN octet_length(s.v) = char_length(s.v) THEN left(s.v, 2000)
      ELSE (SELECT string_agg(p.c, '' ORDER BY p.n) FROM (
        SELECT c, n, sum(octet_length(c)) OVER w AS bytes,
               sum(CASE WHEN octet_length(c) = 4 THEN 2 ELSE 1 END) OVER w AS units
        FROM string_to_table(left(s.v, 2000), NULL) WITH ORDINALITY AS letters(c, n)
        WINDOW w AS (ORDER BY n)
      ) p WHERE p.units <= 2000 AND p.bytes <= 2048) END)
    FROM (SELECT {raw} #>> '{{}}' AS v) s)"
    )
}

struct Calculation<'a> {
    defs: HashMap<String, &'a FieldDef>,
    terms: HashMap<String, String>,
    steps: Vec<String>,
}

impl Calculation<'_> {
    fn value(&mut self, sql: &mut Sql, id: &str) -> String {
        if let Some(known) = self.terms.get(id).filter(|k| !k.is_empty()) {
            return known.clone();
        }
        let Some(def) = self.defs.get(id).copied() else { return "NULL::float8".to_owned() };
        let term = match (&def.formula, def.type_ == "calculated") {
            (Some(_), true) => {
                let dates = def.formula_op() == Some("days-between");
                let ids = def.formula_ids();
                let parts: Vec<String> = if dates {
                    let mut first: Vec<String> = ids.iter().take(2).cloned().collect();
                    first.reverse();
                    first.iter().map(|i| self.value(sql, i)).collect()
                } else {
                    ids.iter().map(|i| self.value(sql, i)).collect()
                };
                let name = format!("step_{}", self.steps.len());
                let total = if dates {
                    format!("({})::float8", parts.join(" - "))
                } else {
                    format!("tenancy.field_total(ARRAY[{}], {})", parts.join(", "), def.formula_op() == Some("difference"))
                };
                self.steps.push(format!("{name} AS MATERIALIZED (SELECT {total} AS n FROM inputs)"));
                format!("(SELECT n FROM {name})")
            }
            _ => {
                let key = sql.p(id.to_owned());
                if def.type_ == "date" {
                    format!("(inputs.fields ->> {key}::text)::date")
                } else {
                    format!("(CASE WHEN jsonb_typeof(inputs.fields -> {key}::text) = 'number' THEN (inputs.fields ->> {key}::text)::float8 END)")
                }
            }
        };
        self.terms.insert(id.to_owned(), term.clone());
        term
    }
}

fn historical_calculation(env: &FilterEnv, sql: &mut Sql, root: &FieldDef, raw: &str) -> String {
    let defs: HashMap<String, &FieldDef> = env.defs.iter().filter(|d| d.deleted_at.is_none()).map(|d| (d.id.clone(), d)).collect();
    let mut calc = Calculation { defs, terms: HashMap::new(), steps: vec![format!("inputs AS MATERIALIZED (SELECT {raw} AS fields)")] };
    let result = calc.value(sql, &root.id);
    format!("(WITH {} SELECT to_jsonb({result}) FROM inputs)", calc.steps.join(", "))
}

const NEWEST: i64 = 1_000;

struct PagePlan {
    at: String,
    total: Option<i64>,
    size: i64,
    reads_all: bool,
    words: Option<Vec<SearchWord>>,
}

#[allow(clippy::too_many_lines)]
async fn page_of(db: &Db, env: &FilterEnv, visibility: &RecordVisibility, options: &QueryOptions<'_>, clock: &PagePlan, planned: &Plans, newest: bool) -> Result<Option<QueryResult>, Error> {
    let mut sql = Sql::new(vec![text(&env.place.sub_account_id), text(&env.place.account_id), text(&env.kind)]);
    let mut broken: Vec<String> = Vec::new();
    let position = options.position.as_ref();
    let as_of = match position {
        Some(p) => p.as_of.clone(),
        None => options.as_of.clone(),
    };
    let sorted = !options.sort.is_empty();
    let after = if sorted { None } else { position.and_then(|p| p.after.clone()) };
    let offset = if after.is_some() { 0 } else { position.map_or(options.offset.unwrap_or(0), |p| p.offset) };
    let plans = LinkedPlans { map: planned, reads_all: clock.reads_all };
    let pool = NEWEST.max(20 * (options.limit.unwrap_or(0) + 1));
    let words = match (options.filter, &clock.words) {
        (Some(filter), Some(words)) if !newest => matching_words(env, &mut sql, filter, words, clock.size)?,
        _ => None,
    };
    let unfiltered = QueryOptions { filter: None, ..options.clone() };
    let bounds = Newest { pool, as_of: as_of.clone(), after: after.clone() };
    let (mut conditions, walk) = match_conditions(env, &mut sql, if words.is_some() { &unfiltered } else { options }, as_of.as_deref(), &plans, &mut broken, if newest { Some(&bounds) } else { None })?;
    let by_words = words.is_some();
    if let Some(words) = words {
        conditions.push(words);
    }
    if newest && walk.is_none() {
        return Ok(None);
    }
    if !broken.is_empty() {
        return Ok(Some(QueryResult { broken: broken.into_iter().collect::<IndexSet<_>>().into_iter().collect(), ..QueryResult::default() }));
    }
    let sight_where = env.sight.as_ref().is_some_and(|s| s.where_.is_some());
    let typed = env.table.is_some()
        && options.filter.is_some()
        && !options.trash
        && options.created_from.is_none()
        && options.created_to.is_none()
        && as_of.is_none()
        && options.where_.is_none()
        && !sight_where
        && options.owned.is_none()
        && !visibility.only_assigned
        && !reads_field(env, options.filter, "createdAt");
    let base = conditions.join(" AND ");
    let count_params = sql.params.clone();
    let mut paged = match &after {
        Some(after) => {
            let a = sql.p(after.at.clone());
            let b = sql.p(after.at.clone());
            let c = sql.p(after.id.clone());
            format!("{base} AND r.created_at <= {a}::timestamptz AND (r.created_at < {b}::timestamptz OR r.id < {c}::uuid)")
        }
        None => base.clone(),
    };
    let by_id = by_words
        || (visibility.only_assigned
            && options.filter.is_some()
            && options.uncounted
            && !sorted
            && options.limit.is_some()
            && options.filter.is_some_and(|f| typed_selection(env, &root_conditions(f, ""))));
    if visibility.only_assigned && visibility.viewer_id.is_none() {
        return Ok(Some(QueryResult::default()));
    }
    let at = clock.at.clone();
    let total = clock.total;
    let count_matching = || async {
        let mut counter = Sql::new(count_params.clone());
        let from = seen_rows(env, visibility, options, &base, &mut |v| counter.p(v), by_id);
        let counted = rows(db, &format!("SELECT count(*) AS n FROM ({from}) r"), &counter.params).await?;
        Ok::<i64, Error>(counted.first().map_or(0, |r| count_of(&r.value("n"))))
    };
    if options.count_only {
        let count = match total {
            Some(total) => total,
            None => count_matching().await?,
        };
        return Ok(Some(QueryResult { count, as_of: Some(at), ..QueryResult::default() }));
    }
    let together = !options.uncounted && position.is_none_or(|p| p.count.is_none()) && total.is_none() && offset == 0 && after.is_none() && unordered(env, options.filter);
    let indexed = if typed && !options.uncounted && !together && position.is_none_or(|p| p.count.is_none()) && after.is_none() { indexed_matches(db, env, options).await? } else { None };
    let mut count: i64;
    if options.uncounted || together {
        count = -1;
    } else if let Some(c) = position.and_then(|p| p.count) {
        count = c;
    } else if let Some(t) = total {
        count = t;
    } else if let Some((n, ids)) = &indexed {
        count = *n;
        if let Some(ids) = ids {
            paged = format!("{paged} AND r.id = ANY ({}::uuid[])", sql.p(json!(ids)));
        }
    } else if typed {
        let mut own_sql = Sql::new(vec![text(&env.place.sub_account_id), text(&env.place.account_id)]);
        let mut wheres = vec!["tt.sub_account_id = $1".to_owned(), "tt.account_id = $2".to_owned()];
        if let Some(ids) = &options.ids {
            wheres.push(format!("tt.id = ANY ({}::uuid[])", own_sql.p(json!(ids))));
        }
        if !options.exclude.is_empty() {
            wheres.push(format!("NOT (tt.id = ANY ({}::uuid[]))", own_sql.p(json!(options.exclude))));
        }
        if let Some(filter) = options.filter {
            let self_env = FilterEnv { self_: true, ..env.clone() };
            wheres.push(compile_filter(&self_env, &mut own_sql, filter, options.path.as_deref().unwrap_or("filter"), &mut Vec::new(), Some(&LinkedPlans { map: planned, reads_all: true }))?);
        }
        let all = rows(
            db,
            &format!("SELECT count(*) AS n FROM {} tt CROSS JOIN LATERAL (SELECT tt.sub_account_id, tt.account_id, tt.id) r WHERE {}", env.table.clone().unwrap_or_default(), wheres.join(" AND ")),
            &own_sql.params,
        )
        .await?;
        let mut trash_wheres: Vec<String> = conditions.iter().take(3).cloned().collect();
        trash_wheres.push("r.deleted_at IS NOT NULL".to_owned());
        trash_wheres.extend(conditions.iter().skip(4).cloned());
        let trashed = rows(db, &format!("SELECT count(*) AS n FROM records r WHERE {}", trash_wheres.join(" AND ")), &count_params).await?;
        count = all.first().map_or(0, |r| count_of(&r.value("n"))) - trashed.first().map_or(0, |r| count_of(&r.value("n")));
    } else {
        count = count_matching().await?;
    }

    let mut paths: Vec<Vec<String>> = Vec::new();
    let mut line_kinds: IndexSet<String> = IndexSet::new();
    line_kinds.insert(env.kind.clone());
    let mut joins: IndexSet<String> = IndexSet::new();
    let mut order: Vec<String> = Vec::new();
    for (i, s) in options.sort.iter().enumerate() {
        let r = resolve_field(env, &s.field, &format!("sort.{i}.field"))?;
        let dir = if s.direction == "desc" { "DESC" } else { "ASC" };
        let mut as_of_value = |sql: &mut Sql, current: String, path: Vec<String>, custom: Option<&FieldDef>| {
            paths.push(path);
            let was = format!("changes.k{}", paths.len() - 1);
            let raw = format!("NULLIF({was}, 'null'::jsonb)");
            let previous = match custom {
                Some(def) if def.type_ == "calculated" => historical_calculation(env, sql, def, &raw),
                Some(def) => historical_key(def, &raw),
                None => raw,
            };
            format!("CASE WHEN {was} IS NOT NULL THEN {previous} ELSE {current} END")
        };
        order.push(match r {
            FieldRef::Custom(def) => {
                let alias = format!("cf{i}");
                let id = sql.p(def.id.clone());
                joins.insert(format!(
                    "LEFT JOIN custom_field_index {alias} ON {alias}.sub_account_id = r.sub_account_id AND {alias}.account_id = r.account_id
           AND {alias}.field_id = {id}::uuid AND {alias}.record_id = r.id AND {alias}.position = 0"
                ));
                let current = format!("to_jsonb({alias}.value_{})", index_type_of(&def.type_));
                let path = if def.type_ == "calculated" {
                    vec!["fields".to_owned()]
                } else {
                    let mut p = vec!["fields".to_owned(), def.id.clone()];
                    if def.type_ == "multiple-choice" || def.type_ == "users" {
                        p.push("0".to_owned());
                    }
                    p
                };
                format!("{} {dir} NULLS LAST", as_of_value(&mut sql, current, path, Some(&def)))
            }
            FieldRef::Created => format!("r.created_at {dir}"),
            FieldRef::Owner => {
                joins.insert("LEFT JOIN record_state rs ON rs.sub_account_id = r.sub_account_id AND rs.account_id = r.account_id AND rs.record_id = r.id".to_owned());
                format!("{} {dir} NULLS LAST", as_of_value(&mut sql, "to_jsonb(rs.owner_id)".to_owned(), vec!["ownerId".to_owned()], None))
            }
            FieldRef::Typed { column, .. } => {
                let Some(table) = env.table.clone() else {
                    return Err(invalid(format!("sort.{i}.field"), format!("Sorting on {} needs {}, which are not built yet.", s.field, env.spec.words)).into());
                };
                if let Some(beside) = own(&env.spec.beside, &s.field) {
                    let alias = format!("sb{}", joins.len());
                    joins.insert(format!(
                        "LEFT JOIN {} {alias} ON {alias}.sub_account_id = r.sub_account_id AND {alias}.account_id = r.account_id AND {alias}.{} = r.id",
                        beside.table, beside.record
                    ));
                    line_kinds.insert(beside.lines.clone());
                    let current = format!("to_jsonb(coalesce({alias}.{}, {}))", beside.value, js::number_string(beside.missing.trunc()));
                    format!("{} {dir} NULLS LAST", as_of_value(&mut sql, current, vec![s.field.clone()], None))
                } else {
                    joins.insert(format!("LEFT JOIN {table} tt ON tt.sub_account_id = r.sub_account_id AND tt.account_id = r.account_id AND tt.id = r.id"));
                    let current = format!("to_jsonb({})", typed_column(&column));
                    let key = own(&env.spec.sort_snapshot_keys, &s.field).cloned().unwrap_or_else(|| s.field.clone());
                    format!("{} {dir} NULLS LAST", as_of_value(&mut sql, current, vec![key], None))
                }
            }
            _ => return Err(invalid(format!("sort.{i}.field"), format!("Records cannot be sorted by {}.", s.field)).into()),
        });
    }
    order.push("r.created_at DESC".to_owned());
    order.push("r.id DESC".to_owned());
    let order = order.join(", ");
    let limit = options.limit;
    let from = seen_rows(env, visibility, options, &paged, &mut |v| sql.p(v), by_id);
    let mut keys = Vec::new();
    for (i, path) in paths.iter().enumerate() {
        let first = path.first().cloned().unwrap_or_default();
        let timestamp = path.len() == 1 && has(&env.spec.time_columns, &first) && !has(&env.spec.date_columns, &first);
        let address = format!("{}::text[]", sql.p(json!(path)));
        let previous = if timestamp { format!("to_jsonb((l.before #>> {address})::timestamptz)") } else { format!("l.before #> {address}") };
        let first_param = sql.p(first);
        keys.push(format!("(array_agg(coalesce({previous}, 'null'::jsonb) ORDER BY e.at, l.entry_id, l.line) FILTER (WHERE l.before ? {first_param}::text))[1] AS k{i}"));
    }
    let keys = keys.join(", ");
    let changed = if paths.is_empty() {
        String::new()
    } else {
        let at_param = sql.p(at.clone());
        let kinds_param = sql.p(json!(line_kinds.iter().collect::<Vec<_>>()));
        let firsts: IndexSet<String> = paths.iter().map(|p| p.first().cloned().unwrap_or_default()).collect();
        let firsts_param = sql.p(json!(firsts.iter().collect::<Vec<_>>()));
        format!(
            "WITH changed AS MATERIALIZED (
         SELECT l.record_id, {keys} FROM activity_log e
         JOIN activity_log_lines l ON l.account_id = e.account_id AND l.entry_id = e.id AND l.sub_account_id = e.sub_account_id
         WHERE e.account_id = $2 AND e.sub_account_id = $1 AND e.at > {at_param}::timestamptz AND l.record_kind = ANY ({kinds_param}::text[])
           AND l.before ?| {firsts_param}::text[]
         GROUP BY l.record_id) "
        )
    };
    if !paths.is_empty() {
        joins.insert("LEFT JOIN changed changes ON changes.record_id = r.id".to_owned());
    }
    let besides = joins.iter().cloned().collect::<Vec<_>>().join(" ");
    let fetch = limit.map(|l| if options.uncounted { l + 1 } else { l });
    let found: Vec<Row>;
    if let (Some(walk), Some(fetch)) = (&walk, fetch) {
        let fetch_param = sql.p(fetch);
        found = rows(
            db,
            &format!(
                "WITH w AS MATERIALIZED (SELECT {walk} AS ids)
       SELECT r.id, {AT} AS at, (SELECT cardinality(w.ids) FROM w) AS pool FROM (
         SELECT r.id, r.created_at FROM ({from}) r {besides} ORDER BY {order} LIMIT {fetch_param}) r"
            ),
            &sql.params,
        )
        .await?;
        let walked = found.first().map_or(pool, |r| count_of(&r.value("pool")));
        if (found.len() as i64) < fetch && walked >= pool {
            return Ok(None);
        }
    } else {
        let stamp = if limit.is_none() { String::new() } else { format!(", {AT} AS at") };
        let limit_clause = match fetch {
            None => String::new(),
            Some(f) => format!("LIMIT {}", sql.p(f)),
        };
        let offset_param = sql.p(offset);
        found = rows(
            db,
            &format!(
                "{changed}SELECT r.id{stamp}{} FROM (
         SELECT r.id, r.created_at{} FROM ({from}) r {besides}
         ORDER BY {order} {limit_clause} OFFSET {offset_param}) r",
                if together { ", r.total" } else { "" },
                if together { ", count(*) OVER () AS total" } else { "" }
            ),
            &sql.params,
        )
        .await?;
    }
    let more = limit.is_some_and(|l| found.len() as i64 > l);
    let page: &[Row] = match limit {
        Some(l) if more => &found[..usize::try_from(l).unwrap_or(0)],
        _ => &found,
    };
    let ids: Vec<String> = page.iter().map(|r| r.string("id")).collect();
    if together {
        count = page.first().map_or(0, |r| count_of(&r.value("total")));
    }
    if count < 0 {
        count = ids.len() as i64;
    }
    let mut result = QueryResult { ids: ids.clone(), count, broken: Vec::new(), as_of: Some(at.clone()), next: None };
    if limit.is_some() {
        let seen = position.map_or(options.offset.unwrap_or(0), |p| p.offset) + ids.len() as i64;
        let last = page.last();
        let after = match last {
            Some(last) if !sorted => last.str("at").map(|at| ListAfter { at, id: last.string("id") }),
            _ => None,
        };
        result.next = if options.uncounted {
            if more { Some(ListPosition { offset: seen, as_of: Some(at), after, count: None }) } else { None }
        } else if !ids.is_empty() && seen < count {
            Some(ListPosition { offset: seen, as_of: Some(at), after, count: Some(count) })
        } else {
            None
        };
    }
    Ok(Some(result))
}

pub async fn defined_matches(db: &Db, env: &FilterEnv, visibility: &RecordVisibility, field: &str, ids: &[String], trash: bool) -> Result<IndexMap<String, Vec<String>>, Error> {
    let mut out: IndexMap<String, Vec<String>> = ids.iter().map(|id| (id.clone(), Vec::new())).collect();
    let Some(defined) = defined_field(env, field) else { return Ok(out) };
    if defined.usable.is_empty() || ids.is_empty() || env.sight.as_ref().is_some_and(|s| s.none) {
        return Ok(out);
    }
    if visibility.only_assigned && visibility.viewer_id.is_none() {
        return Ok(out);
    }
    let mut sql = Sql::new(vec![text(&env.place.sub_account_id), text(&env.place.account_id), text(&env.kind)]);
    let mut broken = Vec::new();
    let query = QueryOptions { ids: Some(ids.to_vec()), trash, ..QueryOptions::default() };
    let empty = Plans::new();
    let (conditions, _) = match_conditions(env, &mut sql, &query, None, &LinkedPlans { map: &empty, reads_all: true }, &mut broken, None)?;
    let inner = rule_env(env);
    let rules: Vec<(&String, &Value)> = defined.usable.iter().collect();
    let mut flags = Vec::new();
    for (i, (_, rule)) in rules.iter().enumerate() {
        flags.push(format!("coalesce({}, false) AS m{i}", compile_filter(&inner, &mut sql, rule, "filter", &mut broken, None)?));
    }
    let from = seen_rows(env, visibility, &query, &conditions.join(" AND "), &mut |v| sql.p(v), false);
    let found = rows(db, &format!("SELECT r.id, {} FROM ({from}) r", flags.join(", ")), &sql.params).await?;
    for row in &found {
        let Some(matched) = out.get_mut(&js_text(&row.value("id"))) else { continue };
        for (i, (id, _)) in rules.iter().enumerate() {
            if row.value(&format!("m{i}")) == Value::Bool(true) {
                matched.push((*id).clone());
            }
        }
    }
    Ok(out)
}

#[derive(Clone, Default)]
pub struct AggregateOptions<'a> {
    pub filter: Option<&'a Value>,
    pub dated_by: Option<DatedBy>,
    pub ids: Option<Vec<String>>,
    pub exclude: Vec<String>,
    pub trash: bool,
    pub path: Option<String>,
    pub created_from: Option<String>,
    pub created_to: Option<String>,
    pub where_: Option<Where>,
    pub owned: Option<Owned>,
    pub group_by: Vec<String>,
    pub group_path: Option<String>,
    pub sum: Option<String>,
    pub sum_path: Option<String>,
    pub sum_scale: Option<i32>,
    pub day_in: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AggregateGroup {
    pub keys: Vec<Option<String>>,
    pub day: Option<String>,
    pub count: i64,
    pub sum: Option<String>,
    pub sub_account_id: Option<String>,
}

pub async fn aggregate_records(db: &Db, env: &FilterEnv, visibility: &RecordVisibility, options: &AggregateOptions<'_>) -> Result<(Vec<AggregateGroup>, Vec<String>), Error> {
    aggregate(db, env, visibility, options, None).await
}

pub async fn aggregate_across(db: &Db, env: &FilterEnv, seen: &IndexMap<String, RecordVisibility>, options: &AggregateOptions<'_>) -> Result<Vec<AggregateGroup>, Error> {
    if seen.is_empty() {
        return Ok(Vec::new());
    }
    if env.sight.is_some() {
        return Err(Error::other(format!("aggregateAcross cannot apply the sight rule of {}; count each Sub-account with aggregateRecords", env.kind)));
    }
    let mut fields: Vec<String> = options.group_by.clone();
    fields.extend(options.sum.clone());
    for field in &fields {
        let r = resolve_field(env, field, "field")?;
        if !matches!(r, FieldRef::Owner | FieldRef::Created | FieldRef::Typed { .. }) {
            return Err(Error::other(format!("aggregateAcross reads only built-in fields, not \"{field}\"")));
        }
    }
    let live: Vec<FieldDef> = env.defs.iter().filter(|d| d.deleted_at.is_none()).cloned().collect();
    for (sub_account_id, visibility) in seen {
        let hidden = hidden_keys(&live, visibility);
        if visibility.only_assigned
            || visibility.record_ids.as_ref().is_some_and(|r| !r.is_empty())
            || visibility.modules_off.as_ref().is_some_and(|m| m.contains(&env.spec.module))
            || fields.iter().any(|f| hidden.contains(f))
        {
            return Err(Error::other(format!(
                "aggregateAcross counts only for a reader who sees every Record of {} and the fields it reads; in {sub_account_id} it does not, so count that one with aggregateRecords",
                env.kind
            )));
        }
    }
    let options = AggregateOptions { filter: None, ids: None, exclude: Vec::new(), owned: None, ..options.clone() };
    Ok(aggregate(db, env, &sees_all(), &options, Some(seen.keys().cloned().collect())).await?.0)
}

fn sees_all() -> RecordVisibility {
    RecordVisibility { viewer_id: None, only_assigned: false, hidden_fields: Vec::new(), modules_off: None, record_ids: None, sub_accounts: None, published: None }
}

fn aggregated_field(env: &FilterEnv, field: &str, at: &str) -> Result<FieldRef, ToolError> {
    if let Some(figure) = own(&env.spec.figures, field) {
        if !env.hidden.contains(field) {
            return Ok(FieldRef::Typed { column: figure.column.clone(), list: None });
        }
    }
    resolve_field(env, field, at)
}

pub fn field_is_gone(env: &FilterEnv, field: &str) -> bool {
    aggregated_field(env, field, "field").is_ok_and(|r| is_broken(&r))
}

pub fn is_figure(spec: Option<&KindSpec>, field: &str) -> bool {
    spec.is_some_and(|s| own(&s.figures, field).is_some())
}

pub fn figure_key_where(env: &FilterEnv, key: &Map<String, Value>, path: &str) -> Result<Option<Where>, ToolError> {
    if key.is_empty() {
        return Ok(None);
    }
    let Some(table) = env.table.clone() else { return Err(invalid(path, format!("{} have no figures to list by.", env.spec.words))) };
    let mut compared: Vec<(String, Value)> = Vec::new();
    for (field, value) in key {
        let at = format!("{path}.{field}");
        if !is_figure(Some(&env.spec), field) {
            return Err(invalid(at, format!("\"{field}\" is no figure of {}.", env.spec.words)));
        }
        let FieldRef::Typed { column, .. } = aggregated_field(env, field, &at)? else {
            return Err(invalid(at, format!("\"{field}\" is no figure of {}.", env.spec.words)));
        };
        compared.push((typed_column(&column), value.clone()));
    }
    Ok(Some(Arc::new(move |param: &mut dyn FnMut(Value) -> String| {
        let parts: Vec<String> = compared
            .iter()
            .map(|(column, value)| if value.is_null() { format!("({column}) IS NULL") } else { format!("({column})::text = {}::text", param(value.clone())) })
            .collect();
        format!(
            "EXISTS (SELECT 1 FROM {table} tt WHERE tt.sub_account_id = r.sub_account_id AND tt.account_id = r.account_id AND tt.id = r.id AND {})",
            parts.join(" AND ")
        )
    })))
}

#[allow(clippy::too_many_lines)]
async fn aggregate(db: &Db, env: &FilterEnv, visibility: &RecordVisibility, options: &AggregateOptions<'_>, across: Option<Vec<String>>) -> Result<(Vec<AggregateGroup>, Vec<String>), Error> {
    if env.sight.as_ref().is_some_and(|s| s.none) || (visibility.only_assigned && visibility.viewer_id.is_none()) {
        return Ok((Vec::new(), Vec::new()));
    }
    let path = options.path.clone().unwrap_or_else(|| "filter".to_owned());
    let planned = plan_root(db, env, options.filter, &path, false).await?;
    let first = match &across {
        Some(ids) => Param::array(ids),
        None => text(&env.place.sub_account_id),
    };
    let mut sql = Sql::new(vec![first, text(&env.place.account_id), text(&env.kind)]);
    let mut broken: Vec<String> = Vec::new();
    let filter = options.filter;
    let joined = match filter {
        Some(f) if typed_selection(env, &root_conditions(f, &path)) => {
            let self_env = FilterEnv { self_: true, ..env.clone() };
            Some(compile_filter(&self_env, &mut sql, f, &path, &mut broken, None)?)
        }
        _ => None,
    };
    let query = QueryOptions {
        filter: if joined.is_some() { None } else { filter },
        ids: options.ids.clone(),
        exclude: options.exclude.clone(),
        trash: options.trash,
        path: Some(path.clone()),
        created_from: options.created_from.clone(),
        created_to: options.created_to.clone(),
        dated_by: options.dated_by.clone(),
        where_: options.where_.clone(),
        owned: options.owned.clone(),
        ..QueryOptions::default()
    };
    let (mut conditions, _) = match_conditions(env, &mut sql, &query, None, &LinkedPlans { map: &planned, reads_all: true }, &mut broken, None)?;
    if !broken.is_empty() {
        return Ok((Vec::new(), broken.into_iter().collect::<IndexSet<_>>().into_iter().collect()));
    }
    if across.is_some() {
        conditions[0] = "r.sub_account_id = ANY ($1::uuid[])".to_owned();
    }
    let mut joins: IndexMap<String, String> = IndexMap::new();
    let table = env.table.clone().unwrap_or_default();
    let typed_join = |joins: &mut IndexMap<String, String>| {
        joins
            .entry("tt".to_owned())
            .or_insert_with(|| format!("LEFT JOIN {table} tt ON tt.sub_account_id = r.sub_account_id AND tt.account_id = r.account_id AND tt.id = r.id"));
        "tt".to_owned()
    };
    if joined.is_some() {
        typed_join(&mut joins);
    }
    let custom = |joins: &mut IndexMap<String, String>, sql: &mut Sql, def: &FieldDef| {
        let alias = format!("gc_{}", def.id.replace('-', ""));
        if !joins.contains_key(&alias) {
            let id = sql.p(def.id.clone());
            joins.insert(
                alias.clone(),
                format!(
                    "LEFT JOIN (SELECT DISTINCT ON (i.record_id) i.record_id, {} AS v FROM custom_field_index i
                 WHERE i.sub_account_id = $1 AND i.account_id = $2 AND i.field_id = {id}::uuid ORDER BY i.record_id, i.position) {alias}
               ON {alias}.record_id = r.id",
                    custom_value(index_type_of(&def.type_))
                ),
            );
        }
        alias
    };
    let mut keys: Vec<String> = Vec::new();
    let mut numbers: Vec<bool> = Vec::new();
    for (i, field) in options.group_by.iter().enumerate() {
        let at = format!("{}.{i}", options.group_path.as_deref().unwrap_or("groupBy"));
        let r = aggregated_field(env, field, &at)?;
        numbers.push(matches!(&r, FieldRef::Custom(def) if index_type_of(&def.type_) == "number"));
        match r {
            FieldRef::Broken | FieldRef::Itself | FieldRef::Fact(_) => keys.push("NULL::text".to_owned()),
            FieldRef::Owner => {
                joins
                    .entry("gs".to_owned())
                    .or_insert_with(|| "LEFT JOIN record_state gs ON gs.sub_account_id = r.sub_account_id AND gs.account_id = r.account_id AND gs.record_id = r.id".to_owned());
                keys.push("gs.owner_id::text".to_owned());
            }
            FieldRef::Created => keys.push("to_char(r.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"')".to_owned()),
            FieldRef::Typed { column, .. } => {
                if env.table.is_none() {
                    keys.push("NULL::text".to_owned());
                } else {
                    typed_join(&mut joins);
                    let column = typed_column(&column);
                    keys.push(if has(&env.spec.uuid_columns, field) { column } else { format!("{column}::text") });
                }
            }
            FieldRef::Custom(def) => {
                let alias = custom(&mut joins, &mut sql, &def);
                keys.push(format!("{alias}.v::text"));
            }
            FieldRef::Tags => {
                let alias = format!("gl{i}");
                joins.entry(alias.clone()).or_insert_with(|| {
                    format!(
                        "LEFT JOIN LATERAL (SELECT t.name AS v FROM record_tags rt JOIN tags t ON t.sub_account_id = rt.sub_account_id AND t.account_id = rt.account_id AND t.id = rt.tag_id
                 WHERE rt.sub_account_id = r.sub_account_id AND rt.account_id = r.account_id AND rt.record_id = r.id AND t.deleted_at IS NULL) {alias} ON true"
                    )
                });
                keys.push(format!("{alias}.v"));
            }
            FieldRef::Followers => {
                let alias = format!("gl{i}");
                joins.entry(alias.clone()).or_insert_with(|| {
                    format!(
                        "LEFT JOIN LATERAL (SELECT f.user_id::text AS v FROM record_followers f
                 WHERE f.sub_account_id = r.sub_account_id AND f.account_id = r.account_id AND f.record_id = r.id) {alias} ON true"
                    )
                });
                keys.push(format!("{alias}.v"));
            }
            FieldRef::Linked { .. } => return Err(invalid(at, format!("Records cannot be grouped by \"{field}\".")).into()),
        }
    }
    let mut summed = "NULL::text".to_owned();
    if let Some(sum) = &options.sum {
        let sum_path = options.sum_path.clone().unwrap_or_else(|| "sum".to_owned());
        let r = aggregated_field(env, sum, &sum_path)?;
        let number = |t: &str| format!("CASE WHEN ({t}) ~ '^\\s*-?[0-9]+(\\.[0-9]+)?\\s*$' THEN ({t})::numeric END");
        let mut value = "NULL::numeric".to_owned();
        match &r {
            FieldRef::Custom(def) => {
                let alias = custom(&mut joins, &mut sql, def);
                value = if index_type_of(&def.type_) == "number" { format!("{alias}.v") } else { number(&format!("{alias}.v::text")) };
            }
            FieldRef::Typed { column, .. } if env.table.is_some() => {
                typed_join(&mut joins);
                value = if has(&env.spec.money_columns, sum) { typed_column(column) } else { number(&format!("{}::text", typed_column(column))) };
            }
            FieldRef::Linked { .. } => return Err(invalid(sum_path, format!("Records cannot be summed by \"{sum}\".")).into()),
            _ => {}
        }
        summed = match options.sum_scale {
            None => format!("coalesce(sum({value}), 0)::text"),
            Some(scale) => format!("coalesce(sum(round({value} * {}::numeric)), 0)::text", sql.p(num(10f64.powi(scale)))),
        };
    }
    let day = match &options.day_in {
        None => "NULL::text".to_owned(),
        Some(zone) => {
            let own = options.dated_by.as_ref().map(|dated| own_date(env, &mut sql, dated)).transpose()?.flatten();
            let zone = sql.p(zone.clone());
            own.map_or_else(|| format!("(r.created_at AT TIME ZONE {zone})::date::text"), |(at, row)| format!("(SELECT ({at} AT TIME ZONE {zone})::date::text {row} LIMIT 1)"))
        }
    };
    let mut columns = vec![day];
    columns.extend(keys.iter().cloned());
    if across.is_some() {
        columns.push("r.sub_account_id::text".to_owned());
    }
    let grouped = options.day_in.is_some() || columns.len() > 1;
    let from = seen_rows(env, visibility, &query, &conditions.join(" AND "), &mut |v| sql.p(v), joined.is_some());
    let found = rows(
        db,
        &format!(
            "SELECT {}, count(*) AS n, {summed} AS s
       FROM ({from}) r {}
       {}
       {}",
            columns.iter().enumerate().map(|(i, c)| format!("{c} AS k{i}")).collect::<Vec<_>>().join(", "),
            joins.values().cloned().collect::<Vec<_>>().join(" "),
            joined.as_ref().map_or_else(String::new, |j| format!("WHERE {j}")),
            if grouped { format!("GROUP BY {}", (1..=columns.len()).map(|i| i.to_string()).collect::<Vec<_>>().join(", ")) } else { String::new() }
        ),
        &sql.params,
    )
    .await?;
    let groups = found
        .iter()
        .map(|row| {
            let at = |k: &str| row.value(k).as_str().map(str::to_owned);
            AggregateGroup {
                day: at("k0"),
                keys: (0..keys.len())
                    .map(|i| {
                        let v = at(&format!("k{}", i + 1));
                        match v {
                            Some(v) if numbers[i] => Some(js::number_string(js::number(&v))),
                            other => other,
                        }
                    })
                    .collect(),
                count: count_of(&row.value("n")),
                sum: if options.sum.is_none() { None } else { Some(at("s").unwrap_or_else(|| "0".to_owned())) },
                sub_account_id: if across.is_none() { None } else { Some(at(&format!("k{}", keys.len() + 1)).unwrap_or_default()) },
            }
        })
        .collect();
    Ok((groups, Vec::new()))
}

pub async fn live_counts(db: &Db, account_id: &str, sub_account_ids: &[String], kind: &str) -> Result<IndexMap<String, i64>, Error> {
    let mut out: IndexMap<String, i64> = sub_account_ids.iter().map(|id| (id.clone(), 0)).collect();
    if sub_account_ids.is_empty() {
        return Ok(out);
    }
    let found = rows(
        db,
        "SELECT sub_account_id, sum(live) AS n FROM record_counts WHERE sub_account_id = ANY ($1::uuid[]) AND account_id = $2 AND kind = $3 GROUP BY sub_account_id",
        &[Param::array(sub_account_ids), text(account_id), text(kind)],
    )
    .await?;
    for row in &found {
        out.insert(row.string("sub_account_id"), count_of(&row.value("n")));
    }
    Ok(out)
}

type Pairs = (IndexMap<String, Vec<String>>, Vec<String>);

async fn linked_pairs(db: &Db, env: &FilterEnv, ids: &[String], target: &LinkedTarget) -> Result<Pairs, Error> {
    let mut sql = Sql::new(vec![text(&env.place.sub_account_id), text(&env.place.account_id), Param::array(ids)]);
    let through = linked_join(&mut sql, target, &env.visibility, "o.id, l.created_at");
    let (mine, theirs) = references_between(env, target);
    let seen = if mine.is_some() || theirs.is_some() { linked_seen(&mut sql, target, &env.visibility) } else { "true".to_owned() };
    let joined = |sql: &mut Sql, on: &str| {
        format!(
            "JOIN records o ON o.sub_account_id = t.sub_account_id AND o.account_id = t.account_id AND o.id = {on} AND o.kind = {} AND o.deleted_at IS NULL",
            sql.p(target.env.kind.clone())
        )
    };
    let mut parts = vec![format!(
        "SELECT r.id AS record_id, x.id AS other_id, x.created_at FROM records r CROSS JOIN LATERAL ({through}) x WHERE r.sub_account_id = $1 AND r.account_id = $2 AND r.id = ANY ($3::uuid[])"
    )];
    if let Some(mine) = &mine {
        let j = joined(&mut sql, &format!("t.{mine}"));
        parts.push(format!(
            "SELECT t.id, o.id, o.created_at FROM {} t {j} WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.id = ANY ($3::uuid[]) AND {seen}",
            env.table.clone().unwrap_or_default()
        ));
    }
    if let Some(theirs) = &theirs {
        let j = joined(&mut sql, "t.id");
        parts.push(format!(
            "SELECT t.{theirs}, o.id, o.created_at FROM {} t {j} WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.{theirs} = ANY ($3::uuid[]) AND {seen}",
            target.env.table.clone().unwrap_or_default()
        ));
    }
    let pairs = rows(
        db,
        &format!(
            "SELECT record_id, other_id FROM (
       SELECT DISTINCT ON (record_id, other_id) record_id, other_id, created_at FROM ({}) p(record_id, other_id, created_at)
       ORDER BY record_id, other_id, created_at
     ) d ORDER BY record_id, created_at, other_id",
            parts.join(" UNION ALL ")
        ),
        &sql.params,
    )
    .await?;
    let mut matches: IndexMap<String, Vec<String>> = IndexMap::new();
    let mut others: IndexSet<String> = IndexSet::new();
    for pair in &pairs {
        let other = pair.string("other_id");
        matches.entry(pair.string("record_id")).or_default().push(other.clone());
        others.insert(other);
    }
    Ok((matches, others.into_iter().collect()))
}

pub async fn linked_columns(db: &Db, env: &FilterEnv, ids: &[String], columns: &[String]) -> Result<IndexMap<String, Map<String, Value>>, Error> {
    let mut out: IndexMap<String, Map<String, Value>> = IndexMap::new();
    if ids.is_empty() {
        return Ok(out);
    }
    let mut links: HashMap<usize, Pairs> = HashMap::new();
    let unique: IndexSet<&String> = columns.iter().collect();
    for column in unique {
        if let (Some(_), Some(moment), Some(table)) = (own(&env.spec.facts, column), own(&env.spec.columns, column), &env.table) {
            let sql = format!("SELECT tt.id, {moment} AS value FROM {table} tt WHERE tt.sub_account_id = $1 AND tt.account_id = $2 AND tt.id = ANY ($3::uuid[])");
            for row in rows(db, &sql, &[text(&env.place.sub_account_id), text(&env.place.account_id), Param::array(ids)]).await? {
                out.entry(row.string("id")).or_default().insert(column.clone(), row.value("value"));
            }
            continue;
        }
        let FieldRef::Linked { target, field, inner } = resolve_field(env, column, "columns")? else { continue };
        let key = Arc::as_ptr(&target) as usize;
        if !links.contains_key(&key) {
            let pairs = linked_pairs(db, env, ids, &target).await?;
            links.insert(key, pairs);
        }
        let (matches, others) = links.get(&key).cloned().unwrap_or_default();
        let mut values: HashMap<String, Value> = HashMap::new();
        let other_env = &target.env;
        let args = vec![text(&env.place.sub_account_id), text(&env.place.account_id), Param::array(&others)];
        match inner.as_deref() {
            None => {
                for (id, name) in names_of(db, other_env, &others).await? {
                    values.insert(id, Value::String(name));
                }
            }
            Some(_) if field == "name" => {
                for (id, name) in names_of(db, other_env, &others).await? {
                    values.insert(id, Value::String(name));
                }
            }
            Some(r @ (FieldRef::Custom(_) | FieldRef::Owner)) => {
                let custom = match r {
                    FieldRef::Custom(def) => Some(def.id.clone()),
                    _ => None,
                };
                let mut params = args.clone();
                if let Some(id) = &custom {
                    params.push(text(id));
                }
                let found = rows(
                    db,
                    &format!(
                        "SELECT record_id, {} AS value FROM record_state
         WHERE sub_account_id = $1 AND account_id = $2 AND record_id = ANY ($3::uuid[])",
                        if custom.is_none() { "owner_id" } else { "fields -> $4::text" }
                    ),
                    &params,
                )
                .await?;
                for row in &found {
                    values.insert(row.string("record_id"), row.value("value"));
                }
            }
            Some(FieldRef::Typed { column: typed, .. }) if other_env.table.is_some() => {
                let c = typed_column(typed);
                let value = if has(&other_env.spec.date_columns, &field) { format!("to_char({c}, 'YYYY-MM-DD')") } else { c };
                let found = rows(
                    db,
                    &format!("SELECT tt.id, {value} AS value FROM {} tt WHERE tt.sub_account_id = $1 AND tt.account_id = $2 AND tt.id = ANY ($3::uuid[])", other_env.table.clone().unwrap_or_default()),
                    &args,
                )
                .await?;
                for row in &found {
                    values.insert(row.string("id"), row.value("value"));
                }
            }
            Some(FieldRef::Created) => {
                let found = rows(db, "SELECT id, created_at FROM records WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])", &args).await?;
                for row in &found {
                    values.insert(row.string("id"), row.value("created_at"));
                }
            }
            Some(FieldRef::Followers) => {
                let found = rows(
                    db,
                    "SELECT record_id, array_agg(user_id ORDER BY user_id) AS ids FROM record_followers
         WHERE sub_account_id = $1 AND account_id = $2 AND record_id = ANY ($3::uuid[]) GROUP BY record_id",
                    &args,
                )
                .await?;
                for id in &others {
                    values.insert(id.clone(), Value::Array(Vec::new()));
                }
                for row in &found {
                    values.insert(row.string("record_id"), row.value("ids"));
                }
            }
            Some(FieldRef::Tags) => {
                let found = rows(
                    db,
                    "SELECT rt.record_id, array_agg(t.name ORDER BY t.name) AS names FROM record_tags rt
         JOIN tags t ON t.sub_account_id = rt.sub_account_id AND t.account_id = rt.account_id AND t.id = rt.tag_id AND t.deleted_at IS NULL
         WHERE rt.sub_account_id = $1 AND rt.account_id = $2 AND rt.record_id = ANY ($3::uuid[]) GROUP BY rt.record_id",
                    &args,
                )
                .await?;
                for row in &found {
                    values.insert(row.string("record_id"), row.value("names"));
                }
            }
            _ => {}
        }
        for id in ids {
            let row = out.entry(id.clone()).or_default();
            let list: Vec<Value> = matches.get(id).map_or_else(Vec::new, |m| m.iter().map(|other| values.get(other).cloned().unwrap_or(Value::Null)).collect());
            row.insert(column.clone(), Value::Array(list));
        }
    }
    Ok(out)
}

async fn names_of(db: &Db, env: &FilterEnv, ids: &[String]) -> Result<IndexMap<String, String>, Error> {
    record_names(db, &env.place.sub_account_id, ids, Some(&env.visibility)).await
}

pub async fn record_values(db: &Db, env: &FilterEnv, ids: &[String], field: &str, path: &str) -> Result<IndexMap<String, Value>, Error> {
    let r = resolve_field(env, field, path)?;
    let listed = matches!(r, FieldRef::Tags | FieldRef::Followers);
    let mut out: IndexMap<String, Value> = ids.iter().map(|id| (id.clone(), if listed { Value::Array(Vec::new()) } else { Value::Null })).collect();
    if ids.is_empty() || matches!(r, FieldRef::Broken | FieldRef::Itself | FieldRef::Fact(_)) {
        return Ok(out);
    }
    let base = vec![text(&env.place.sub_account_id), text(&env.place.account_id), Param::array(ids)];
    match r {
        FieldRef::Owner => {
            for row in rows(db, "SELECT record_id AS id, owner_id AS v FROM record_state WHERE sub_account_id = $1 AND account_id = $2 AND record_id = ANY ($3::uuid[])", &base).await? {
                out.insert(row.string("id"), row.value("v"));
            }
        }
        FieldRef::Followers | FieldRef::Tags => {
            let sql = if matches!(r, FieldRef::Tags) {
                "SELECT rt.record_id AS id, t.name AS v FROM record_tags rt JOIN tags t ON t.sub_account_id = rt.sub_account_id AND t.account_id = rt.account_id AND t.id = rt.tag_id
             WHERE rt.sub_account_id = $1 AND rt.account_id = $2 AND rt.record_id = ANY ($3::uuid[]) AND t.deleted_at IS NULL ORDER BY t.name"
            } else {
                "SELECT record_id AS id, user_id::text AS v FROM record_followers WHERE sub_account_id = $1 AND account_id = $2 AND record_id = ANY ($3::uuid[]) ORDER BY user_id"
            };
            for row in rows(db, sql, &base).await? {
                if let Some(Value::Array(list)) = out.get_mut(&row.string("id")) {
                    list.push(row.value("v"));
                }
            }
        }
        FieldRef::Created => {
            for row in rows(db, "SELECT id, created_at AS v FROM records WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])", &base).await? {
                out.insert(row.string("id"), row.value("v"));
            }
        }
        FieldRef::Typed { column, .. } => {
            let Some(table) = env.table.clone() else { return Ok(out) };
            for row in rows(
                db,
                &format!("SELECT tt.id, {}::text AS v FROM {table} tt WHERE tt.sub_account_id = $1 AND tt.account_id = $2 AND tt.id = ANY ($3::uuid[])", typed_column(&column)),
                &base,
            )
            .await?
            {
                out.insert(row.string("id"), row.value("v"));
            }
        }
        FieldRef::Custom(def) => {
            let index_type = index_type_of(&def.type_);
            let mut params = base.clone();
            params.push(text(&def.id));
            let found = rows(
                db,
                &format!(
                    "SELECT DISTINCT ON (i.record_id) i.record_id AS id, {} AS v FROM custom_field_index i
         WHERE i.sub_account_id = $1 AND i.account_id = $2 AND i.record_id = ANY ($3::uuid[]) AND i.field_id = $4 ORDER BY i.record_id, i.position",
                    custom_value(index_type)
                ),
                &params,
            )
            .await?;
            for row in &found {
                let v = row.value("v");
                let out_value = match (&v, index_type) {
                    (Value::Null, _) => Value::Null,
                    (Value::String(s), "number") => num(js::number(s)),
                    (Value::String(s), "date") => Value::String(js::slice(s, 0, Some(10))),
                    _ => v.clone(),
                };
                out.insert(row.string("id"), out_value);
            }
        }
        FieldRef::Linked { .. } => {
            let linked = linked_columns(db, env, ids, &[field.to_owned()]).await?;
            for id in ids {
                out.insert(id.clone(), linked.get(id).and_then(|m| m.get(field)).cloned().unwrap_or(Value::Array(Vec::new())));
            }
        }
        FieldRef::Broken | FieldRef::Itself | FieldRef::Fact(_) => {}
    }
    Ok(out)
}

pub use crate::kinds::SHARED_FIELDS as FILTER_SHARED_FIELDS;
