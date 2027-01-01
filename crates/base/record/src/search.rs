// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap};
use std::sync::LazyLock;

use indexmap::{IndexMap, IndexSet};
use madops_base_core::context::Ctx;
use madops_base_core::db::{Db, Param};
use madops_base_core::error::Error;
use madops_base_core::visibility::RecordVisibility;
use madops_base_seams::search::{IndexQuery, SearchFilter, SourceIndex, search_index_of};
use madops_base_shared::js;
use regex::Regex;
use serde_json::{Map, Value, json};
use unicode_normalization::UnicodeNormalization;

use crate::changes::field_label;
use crate::fields::{FieldDef, hidden_keys, index_type_of};
use crate::filter::{FilterEnv, FilterEnvOptions, QueryOptions, Reader, filter_env, live_kinds, query_records, typed_column, search_envs};
use crate::kinds::own;
use crate::util::{Place, rows, text};

pub type RecordDocument = Map<String, Value>;

#[derive(Clone, Debug)]
struct Searched {
    field: String,
    attribute: String,
    column: Option<String>,
    list: Option<String>,
    custom_id: Option<String>,
    phone: bool,
    starts: bool,
}

fn searched(env: &FilterEnv) -> Vec<Searched> {
    let spec = &env.spec;
    let not_text: BTreeSet<&String> = spec.number_columns.iter().chain(&spec.boolean_columns).chain(&spec.time_columns).chain(&spec.date_columns).chain(&spec.array_columns).collect();
    let mut out = Vec::new();
    if env.table.is_some() {
        for (field, column) in &spec.columns {
            if not_text.contains(field) || env.hidden.contains(field) || field == "type" || field.ends_with("Id") {
                continue;
            }
            out.push(Searched {
                field: field.clone(),
                attribute: format!("f_{field}"),
                column: Some(typed_column(column)),
                list: own(&spec.list_columns, field).map(|l| format!("tt.{l}")),
                custom_id: None,
                phone: field == "phone",
                starts: own(&spec.folded, field).is_some(),
            });
        }
    }
    for def in env.defs.iter() {
        if def.deleted_at.is_some() || env.hidden.contains(&def.key) || index_type_of(&def.type_) != "text" {
            continue;
        }
        out.push(Searched {
            field: def.key.clone(),
            attribute: format!("c_{}", def.id.replace('-', "")),
            column: None,
            list: None,
            custom_id: Some(def.id.clone()),
            phone: def.type_ == "phone",
            starts: false,
        });
    }
    out
}

fn attributes_of(fields: Vec<Searched>) -> Vec<String> {
    fields.into_iter().flat_map(|s| if s.starts { vec![s.attribute, format!("p_{}", s.field)] } else { vec![s.attribute] }).collect()
}

pub fn search_attributes(env: &FilterEnv) -> Vec<String> {
    attributes_of(searched(env))
}

const SEARCHED: usize = 10_000;
const ABOUT: usize = 1_000;

#[derive(Clone, Debug)]
pub struct Found {
    pub typed: Value,
    pub ids: Vec<String>,
    pub about: Vec<String>,
}

fn name_fields(env: &FilterEnv) -> Vec<Vec<String>> {
    let spec = &env.spec;
    let named = env.defs.iter().filter(|d| Some(&d.id) == spec.name_field_id.as_ref()).map(|d| vec![d.key.clone()]);
    spec.name_parts.iter().flatten().cloned().chain(named).map(|part| part.into_iter().filter(|f| !env.hidden.contains(f)).collect()).collect()
}

async fn indexed_ids(db: &Db, ctx: &Ctx, env: &FilterEnv, q: &str, hidden: &BTreeSet<String>, fields: Vec<Searched>, limit: usize) -> Result<Vec<String>, Error> {
    let attributes = attributes_of(fields);
    if attributes.is_empty() || env.sight.as_ref().is_some_and(|s| s.none) {
        return Ok(Vec::new());
    }
    let mut out: IndexSet<String> = IndexSet::new();
    if let Some(index) = search_index_of(&ctx.services.seams()) {
        let unnarrowed = env.sight.as_ref().is_none_or(|s| s.owned.is_none() && s.where_.is_none());
        let viewer = env.visibility.viewer_id.clone().filter(|_| env.visibility.only_assigned && unnarrowed);
        let (free, assigned) = if viewer.is_some() { (Vec::new(), vec![env.kind.clone()]) } else { (vec![env.kind.clone()], Vec::new()) };
        let query = IndexQuery {
            q: phone_query(q).unwrap_or_else(|| q.to_owned()),
            filter: SearchFilter { subs: vec![env.place.sub_account_id.clone()], free, assigned, viewer, ..SearchFilter::default() },
            attributes_to_search_on: attributes,
        };
        let hits = index.search(SourceIndex::Records, &[query], limit, &["id"]).await?;
        out.extend(hits.iter().filter_map(|hit| hit.get("id").and_then(Value::as_str)).map(str::to_owned));
    }
    if !hidden.is_empty() {
        out.extend(hidden_field_matches(db, env, q, hidden, limit as i64).await?);
    }
    Ok(out.into_iter().collect())
}

async fn about_ids(db: &Db, ctx: &Ctx, env: &FilterEnv, q: &str, hidden: &BTreeSet<String>) -> Result<Vec<String>, Error> {
    let kinds: Vec<String> = live_kinds(db, &env.place).await?.into_keys().filter(|kind| *kind != env.kind).collect();
    let mut out = Vec::new();
    for other in search_envs(db, &env.place, &kinds, ctx, None).await? {
        let names: BTreeSet<String> = name_fields(&other).into_iter().flatten().collect();
        let fields = searched(&other).into_iter().filter(|s| names.contains(&s.field)).collect();
        let found = indexed_ids(db, ctx, &other, q, &hidden.intersection(&names).cloned().collect(), fields, ABOUT).await?;
        if !found.is_empty() {
            out.extend(still_seen(db, &other, &ctx.visibility, &found).await?);
        }
    }
    Ok(out)
}

pub async fn search_records(db: &Db, ctx: &Ctx, env: &FilterEnv, texts: &IndexSet<String>) -> Result<HashMap<String, Found>, Error> {
    let hidden: BTreeSet<String> = hidden_anywhere(db, &env.place).await?.into_iter().collect();
    let fields: Vec<String> = if env.spec.searched.is_empty() { name_fields(env).concat() } else { env.spec.searched.iter().filter(|f| !env.hidden.contains(*f)).cloned().collect() };
    let mut out = HashMap::new();
    for q in texts {
        let words: IndexSet<&str> = q.split_whitespace().collect();
        if words.is_empty() {
            continue;
        }
        let typed = json!({ "all": words.iter().map(|word| json!({ "any": fields.iter().map(|field| json!({ "field": field, "op": "contains", "value": word })).collect::<Vec<_>>() })).collect::<Vec<_>>() });
        let ids = indexed_ids(db, ctx, env, q, &hidden, searched(env), SEARCHED).await?;
        let about = if env.spec.column("recordIds").is_some() { about_ids(db, ctx, env, q, &hidden).await? } else { Vec::new() };
        out.insert(q.clone(), Found { typed, ids, about });
    }
    Ok(out)
}

fn closeness(term: &str, word: &str) -> usize {
    if word.contains(term) { term.chars().count() } else { term.chars().zip(word.chars()).take_while(|(a, b)| a == b).count() }
}

fn passage(value: &str, terms: &[String]) -> String {
    if value.chars().count() <= 80 {
        return value.to_owned();
    }
    let words: Vec<&str> = value.split_whitespace().collect();
    let near = |word: &str| terms.iter().map(|t| words_of(word).iter().map(|w| closeness(t, w)).max().unwrap_or(0)).max().unwrap_or(0);
    let best = (0..words.len()).rev().max_by_key(|&i| near(words[i])).unwrap_or(0);
    let start = best.saturating_sub(3);
    let text: String = words[start..].join(" ").chars().take(80).collect();
    format!("{}{text}…", if start > 0 { "…" } else { "" })
}

pub async fn match_reasons(db: &Db, env: &FilterEnv, q: &str, ids: &[String]) -> Result<HashMap<String, (String, String)>, Error> {
    let fields = searched(env);
    let terms: Vec<String> = words_of(q).into_iter().collect::<IndexSet<_>>().into_iter().collect();
    let phone = phone_query(q);
    let scores = |s: &Searched, value: &str| -> Vec<usize> {
        if s.phone && phone.as_ref().is_some_and(|p| digits_of(value).contains(p.as_str())) {
            return terms.iter().map(|t| t.chars().count()).collect();
        }
        let words = words_of(value);
        terms.iter().map(|t| words.iter().map(|w| closeness(t, w)).max().unwrap_or(0)).collect()
    };
    let mut out = HashMap::new();
    for (id, values) in values_of(db, env, ids, &fields).await? {
        let of = |field: &String| fields.iter().find(|s| s.field == *field).and_then(|s| values.get(&s.attribute).map(|v| (s, v)));
        let shown: Vec<(&Searched, &Vec<String>)> = name_fields(env).iter().map(|part| part.iter().filter_map(of).collect::<Vec<_>>()).find(|part| !part.is_empty()).unwrap_or_default();
        let mut named = vec![0; terms.len()];
        for score in shown.iter().flat_map(|(s, v)| v.first().map(|value| scores(s, value))) {
            named.iter_mut().zip(score).for_each(|(best, score)| *best = (*best).max(score));
        }
        let missing: Vec<usize> = (0..terms.len()).filter(|&i| named[i] < terms[i].chars().count()).collect();
        let total = |score: &[usize]| missing.iter().map(|&i| score[i]).sum::<usize>();
        let mut best: Option<(usize, &Searched, &String)> = None;
        for s in fields.iter().filter(|s| !shown.iter().any(|(n, _)| n.field == s.field)) {
            for value in values.get(&s.attribute).into_iter().flatten() {
                let score = total(&scores(s, value));
                if score > best.map_or(total(&named), |(most, _, _)| most) {
                    best = Some((score, s, value));
                }
            }
        }
        let asked: usize = missing.iter().map(|&i| terms[i].chars().count()).sum();
        if let Some((_, s, value)) = best.filter(|(score, _, _)| score * 2 >= asked) {
            out.insert(id, (s.field.clone(), format!("{}: {}", field_label(&env.defs, &s.field), passage(value, &terms))));
        }
    }
    Ok(out)
}

type Values = IndexMap<String, IndexMap<String, Vec<String>>>;

async fn values_of(db: &Db, env: &FilterEnv, ids: &[String], fields: &[Searched]) -> Result<Values, Error> {
    let mut out: Values = ids.iter().map(|id| (id.clone(), IndexMap::new())).collect();
    fn add(out: &mut Values, id: &str, attribute: &str, value: &Value) {
        let Some(value) = value.as_str().filter(|v| !v.is_empty()) else { return };
        let Some(by_attribute) = out.get_mut(id) else { return };
        let list = by_attribute.entry(attribute.to_owned()).or_default();
        if !list.iter().any(|v| v == value) {
            list.push(value.to_owned());
        }
    }
    if ids.is_empty() {
        return Ok(out);
    }
    let base = vec![text(&env.place.sub_account_id), text(&env.place.account_id), Param::array(ids)];
    let typed: Vec<&Searched> = fields.iter().filter(|s| s.column.is_some()).collect();
    if let (false, Some(table)) = (typed.is_empty(), &env.table) {
        let columns = typed
            .iter()
            .enumerate()
            .map(|(i, s)| format!("{}::text AS c{i}, {} AS l{i}", s.column.clone().unwrap_or_default(), s.list.clone().unwrap_or_else(|| "NULL::jsonb".to_owned())))
            .collect::<Vec<_>>()
            .join(", ");
        let found = rows(db, &format!("SELECT tt.id, {columns} FROM {table} tt WHERE tt.sub_account_id = $1 AND tt.account_id = $2 AND tt.id = ANY ($3::uuid[])"), &base).await?;
        for row in &found {
            let id = row.string("id");
            for (i, s) in typed.iter().enumerate() {
                add(&mut out, &id, &s.attribute, &row.at(1 + 2 * i));
                if s.list.is_some() && let Value::Array(list) = row.at(2 + 2 * i) {
                    for item in &list {
                        add(&mut out, &id, &s.attribute, item.get("value").unwrap_or(&Value::Null));
                    }
                }
            }
        }
    }
    let custom: Vec<&Searched> = fields.iter().filter(|s| s.custom_id.is_some()).collect();
    if !custom.is_empty() {
        let attribute_of: HashMap<String, String> = custom.iter().map(|s| (s.custom_id.clone().unwrap_or_default(), s.attribute.clone())).collect();
        let custom_ids: Vec<String> = custom.iter().map(|s| s.custom_id.clone().unwrap_or_default()).collect();
        let mut params = base.clone();
        params.push(Param::array(&custom_ids));
        let found = rows(
            db,
            "SELECT record_id AS id, field_id AS field, value_text AS v FROM custom_field_index
       WHERE sub_account_id = $1 AND account_id = $2 AND record_id = ANY ($3::uuid[]) AND field_id = ANY ($4::uuid[]) ORDER BY record_id, position",
            &params,
        )
        .await?;
        for row in &found {
            let attribute = attribute_of.get(&row.string("field")).cloned().unwrap_or_default();
            add(&mut out, &row.string("id"), &attribute, &row.value("v"));
        }
    }
    Ok(out)
}

static MARKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\p{M}").unwrap_or_else(|_| unreachable!()));
static NOT_WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^\p{L}\p{N}]+").unwrap_or_else(|_| unreachable!()));

fn fold(text: &str) -> String {
    let decomposed: String = text.nfd().collect();
    js::to_lower(&MARKS.replace_all(&decomposed, ""))
}

fn words_of(text: &str) -> Vec<String> {
    if text.is_ascii() {
        return text.split(|c: char| !c.is_ascii_alphanumeric()).filter(|word| !word.is_empty()).map(str::to_ascii_lowercase).collect();
    }
    NOT_WORD.split(&fold(text)).filter(|w| !w.is_empty()).map(str::to_owned).collect()
}

static RUN_ON: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\p{Han}\p{Hiragana}\p{Katakana}\p{Thai}\p{Lao}\p{Khmer}\p{Myanmar}]").unwrap_or_else(|_| unreachable!()));

pub fn says(text: &str, phrase: &str) -> bool {
    let wanted = words_of(phrase);
    if wanted.is_empty() || RUN_ON.is_match(phrase) {
        return fold(text).contains(&fold(js::trim(phrase)));
    }
    words_of(text).windows(wanted.len()).any(|words| words == wanted)
}

pub fn says_only(text: &str, phrase: &str) -> bool {
    let wanted = words_of(phrase);
    !wanted.is_empty() && words_of(text) == wanted
}

fn digits_of(text: &str) -> String {
    text.chars().filter(char::is_ascii_digit).collect()
}

fn phone_tokens(value: &str) -> Vec<String> {
    let digits = digits_of(value);
    let mut out = vec![digits.clone()];
    let mut i = 1;
    while digits.len() >= i + 7 {
        out.push(digits[i..].to_owned());
        i += 1;
    }
    out
}

fn starts_of(values: &[String]) -> Vec<String> {
    let mut out: IndexSet<String> = IndexSet::new();
    for word in values.iter().flat_map(|v| words_of(v)) {
        if word.is_ascii() {
            for n in 3..word.len() {
                out.insert(word[..n].to_owned());
            }
            continue;
        }
        let units = js::units(&word);
        for n in 3..units.len() {
            let next = units[n];
            if !(0xdc00..=0xdfff).contains(&next) {
                out.insert(String::from_utf16_lossy(&units[..n]));
            }
        }
    }
    out.into_iter().collect()
}

pub async fn hidden_anywhere(db: &Db, place: &Place) -> Result<Vec<String>, Error> {
    let found = rows(
        db,
        "SELECT DISTINCT unnest(hidden_fields) AS key FROM roles
     WHERE account_id = $1 AND (sub_account_id IS NULL OR sub_account_id = $2) AND deleted_at IS NULL ORDER BY 1",
        &[text(&place.account_id), text(&place.sub_account_id)],
    )
    .await?;
    Ok(found.iter().map(|r| r.string("key")).collect())
}

pub async fn record_documents(db: &Db, place: &Place, kind: &str, ids: &[String], hidden: &[String]) -> Result<Vec<RecordDocument>, Error> {
    let live: Vec<String> = rows(
        db,
        "SELECT id FROM records WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3 AND id = ANY ($4::uuid[]) AND deleted_at IS NULL",
        &[text(&place.sub_account_id), text(&place.account_id), text(kind), Param::array(ids)],
    )
    .await?
    .iter()
    .map(|r| r.string("id"))
    .collect();
    if live.is_empty() {
        return Ok(Vec::new());
    }
    let visibility = RecordVisibility { viewer_id: None, only_assigned: false, hidden_fields: hidden.to_vec(), modules_off: None, record_ids: None, sub_accounts: None, published: None };
    let env = filter_env(db, place, kind, Reader::Visibility(&visibility), FilterEnvOptions { linked: Some(false), list: None }).await?;
    let fields = searched(&env);
    let mut values = values_of(db, &env, &live, &fields).await?;
    let mut seers: IndexMap<String, Vec<String>> = live.iter().map(|id| (id.clone(), Vec::new())).collect();
    let found = rows(
        db,
        "SELECT record_id AS id, owner_id AS u FROM record_state WHERE sub_account_id = $1 AND account_id = $2 AND record_id = ANY ($3::uuid[]) AND owner_id IS NOT NULL
     UNION ALL SELECT record_id, user_id FROM record_followers WHERE sub_account_id = $1 AND account_id = $2 AND record_id = ANY ($3::uuid[])",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(&live)],
    )
    .await?;
    for row in &found {
        if let Some(list) = seers.get_mut(&row.string("id")) {
            list.push(row.string("u"));
        }
    }
    Ok(live
        .iter()
        .map(|id| {
            let mut doc = Map::new();
            doc.insert("id".into(), json!(id));
            doc.insert("kind".into(), json!(kind));
            doc.insert("sub".into(), json!(place.sub_account_id));
            doc.insert("acct".into(), json!(place.account_id));
            doc.insert("seers".into(), Value::from(seers.swap_remove(id).unwrap_or_default()));
            let mut by_attribute = values.swap_remove(id).unwrap_or_default();
            for s in &fields {
                let Some(found) = by_attribute.swap_remove(&s.attribute) else { continue };
                let prefixes = s.starts.then(|| starts_of(&found));
                let value = if s.phone { found.iter().flat_map(|f| phone_tokens(f)).collect() } else { found };
                doc.insert(s.attribute.clone(), Value::from(value));
                if let Some(prefixes) = prefixes {
                    doc.insert(format!("p_{}", s.field), Value::from(prefixes));
                }
            }
            doc
        })
        .collect())
}

pub fn phone_query(q: &str) -> Option<String> {
    if q.is_empty() || !q.chars().all(|c| c.is_ascii_digit() || js::is_space(c) || matches!(c, '-' | '(' | ')' | '.' | '+' | '/')) {
        return None;
    }
    let digits = digits_of(q);
    let digits = digits.trim_start_matches('0');
    if digits.len() >= 3 { Some(digits.to_owned()) } else { None }
}

pub async fn still_seen(db: &Db, env: &FilterEnv, visibility: &RecordVisibility, ids: &[String]) -> Result<Vec<String>, Error> {
    let options = QueryOptions { ids: Some(ids.to_vec()), limit: Some(ids.len() as i64), uncounted: true, ..QueryOptions::default() };
    Ok(query_records(db, env, visibility, &options).await?.ids)
}

pub async fn hidden_field_matches(db: &Db, env: &FilterEnv, q: &str, hidden: &BTreeSet<String>, limit: i64) -> Result<Vec<String>, Error> {
    let spec = &env.spec;
    let live: Vec<FieldDef> = env.defs.iter().filter(|d| d.deleted_at.is_none()).cloned().collect();
    let omitted = hidden_keys(&live, &RecordVisibility { hidden_fields: hidden.iter().cloned().collect(), ..env.visibility.clone() });
    let missing: Vec<Searched> = searched(env).into_iter().filter(|s| omitted.contains(&s.field)).collect();
    let names: Vec<(String, bool)> = missing
        .iter()
        .filter_map(|s| match &s.custom_id {
            Some(id) => Some((format!("field:{id}"), s.phone)),
            None if spec.searched.contains(&s.field) => Some((format!("{}:{}", env.kind, s.field), s.phone)),
            None => None,
        })
        .collect();
    let visibility = &env.visibility;
    let owned = env.sight.as_ref().is_some_and(|s| s.owned.is_some());
    let viewer = if visibility.only_assigned && !owned { Some(visibility.viewer_id.clone().unwrap_or_else(|| "00000000-0000-0000-0000-000000000000".to_owned())) } else { None };
    let hidden_list: Vec<String> = env.hidden.iter().cloned().collect();
    let mut out: IndexSet<String> = IndexSet::new();
    for (name, phone) in &names {
        let t = if *phone { phone_query(q).unwrap_or_else(|| q.to_owned()) } else { q.to_owned() };
        let found = rows(
            db,
            "SELECT x AS id FROM search_contains($1::uuid, $2, $3, $4::uuid, $5::text[], $6) x",
            &[text(&env.place.sub_account_id), text(name), text(t), Param::from(viewer.clone()), Param::array(&hidden_list), Param::from(limit)],
        )
        .await?;
        for row in &found {
            out.insert(row.string("id"));
        }
    }
    let other: Vec<&Searched> = missing.iter().filter(|s| s.custom_id.is_none() && !spec.searched.contains(&s.field)).collect();
    if !other.is_empty() {
        let filter = json!({ "any": other.iter().map(|s| json!({ "field": s.field, "op": "contains", "value": if s.phone { phone_query(q).unwrap_or_else(|| q.to_owned()) } else { q.to_owned() } })).collect::<Vec<_>>() });
        let options = QueryOptions { filter: Some(&filter), limit: Some(limit), uncounted: true, ..QueryOptions::default() };
        for id in query_records(db, env, visibility, &options).await?.ids {
            out.insert(id);
        }
    }
    Ok(out.into_iter().collect())
}
