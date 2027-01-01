// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap, HashSet};

use madops_base::collate::locale_compare;
use madops_base::context::{BusinessEventInput, ChangeLine, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::js::date_parse;
use madops_base::json::{iso_ms, js_cmp, same_value};
use madops_base::record::access::seen_about;
use madops_base::record::{
    AggregateOptions, EXAMPLE_ID, FILTER, FieldDef, FilterEnv, FilterEnvOptions, ID, LIST_COUNT, ListFields, LoadFields, Place, QueryOptions, Reader, SHARED_FIELDS, SORT, Sort,
    acting_user, aggregate_records, check_fields, check_operators, configuration, db_of, derived_id, filter_env, forbidden, hidden_keys, invalid, json_object, json_param,
    linked_columns, list_counting, list_filter_env, list_key, list_param, list_viewer, load_fields, not_found, one, place_of, place_zone, query_records, read_position, record_tool,
    record_values, resolve_smart_list, rows, standard_fields, text, write_position,
};
use madops_base::shared::js;
use madops_base::shared::wall_clock::date_of;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z::{self, number_value};
use serde_json::{Map, Value, json};

use crate::nested::call_tool;
use crate::schemas::{add_panel, at_risk, fix_group, forecast_month, money_total, opportunity, risk_tier, stage_total, status_total};
use crate::smart_tags::{SMART_TAG_COLUMN, smart_tags_of};
use crate::store::{
    CARDS_KIND, KIND, MODULE, OpportunityRow, PIPELINE_KIND, PipelineRow, PipelineState, RiskThresholds, Source, Typed, admin_here, load_pipelines, load_rows, log_pipeline, read_opportunities, sees_pipeline, settings_of,
    visible_pipeline, write_pipeline,
};
use madops_base::ids::unique;

const DEFAULT_LIMIT: i64 = 50;
const RISK_SHOWN: usize = 5;
const DAY: i64 = 86_400_000;
const METRICS_QUERY: &str = "metrics.query";
const EVER_FROM: &str = "1970-01-01";
const EVER_TO: &str = "2999-12-30";

const CONTACT_CARD_FIELDS: [&str; 4] = ["linked.contact.name", "linked.contact.email", "linked.contact.phone", "linked.contact.tags"];
const COUNT_FIELDS: [&str; 2] = ["taskCount", "noteCount"];
const DEFAULT_PANEL: [&str; 6] = ["name", "status", "value", "ownerId", "companyId", "tags"];

fn ever() -> Value {
    json!({ "from": EVER_FROM, "to": EVER_TO })
}

async fn metric(ctx: &Ctx, zone: &str, key: &str, period: &Value, filter: &Value, breakdowns: &[&str]) -> Result<Value, Error> {
    let mut input = json!({ "metric": key, "period": period, "timeZone": zone, "filter": filter });
    if !breakdowns.is_empty() {
        input["breakdowns"] = json!(breakdowns);
    }
    call_tool(ctx, METRICS_QUERY, input, None).await
}

fn rows_of(answer: &Value) -> &[Value] {
    answer.get("rows").and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

fn figure_value(f: &Value) -> Option<f64> {
    f.get("value").and_then(Value::as_f64)
}

fn js_round(x: f64) -> f64 {
    (x + 0.5).floor()
}

fn amount_of_row(f: &Value) -> i128 {
    let by: &[Value] = f.get("byCurrency").and_then(Value::as_array).map_or(&[], Vec::as_slice);
    let value = figure_value(f);
    let micros = |c: &Value| c.get("amountMicros").and_then(Value::as_f64).unwrap_or(0.0) as i128;
    if by.len() > 1 || (value.is_none() && !by.is_empty()) {
        return by.iter().map(micros).sum();
    }
    if let Some(exact) = by.first() {
        if exact.get("amountMicros").and_then(Value::as_f64) == value {
            return micros(exact);
        }
    }
    value.map_or(0, |v| js_round(v) as i128)
}

fn row_is(row: &Value, key: &[(&str, Option<&str>)]) -> bool {
    key.iter().all(|(k, v)| row.get("key").and_then(|r| r.get(*k)).and_then(Value::as_str) == *v)
}

fn amount_of(answer: &Value, key: &[(&str, Option<&str>)]) -> i128 {
    rows_of(answer).iter().filter(|r| row_is(r, key)).map(amount_of_row).sum()
}

fn count_of(answer: &Value, key: &[(&str, Option<&str>)]) -> f64 {
    rows_of(answer).iter().filter(|r| row_is(r, key)).map(|r| figure_value(r).unwrap_or(0.0)).sum()
}

fn key_of<'a>(row: &'a Value, name: &str) -> Option<&'a str> {
    row.get("key").and_then(|k| k.get(name)).and_then(Value::as_str)
}

fn big(n: i128) -> Value {
    number_value(n as f64)
}

fn days_since(at: Option<&str>, now: i64) -> f64 {
    let Some(at) = at else { return 0.0 };
    let mut iso = at.replacen(' ', "T", 1);
    let bytes = iso.as_bytes();
    let n = bytes.len();
    if n >= 3 && (bytes[n - 3] == b'+' || bytes[n - 3] == b'-') && bytes[n - 2].is_ascii_digit() && bytes[n - 1].is_ascii_digit() {
        iso.push_str(":00");
    }
    match date_parse(&iso) {
        None => 0.0,
        Some(ms) => (((now - ms) as f64) / DAY as f64).floor().max(0.0),
    }
}

struct RiskRow {
    id: String,
    name: String,
    amount: i128,
    slips: f64,
    days_in_stage: f64,
    overdue: bool,
}

fn risk_tier_of(slips: f64, days_in_stage: f64, overdue: bool, t: &RiskThresholds) -> Option<&'static str> {
    if slips >= t.slips_high as f64 || days_in_stage >= t.days_high as f64 {
        return Some("high");
    }
    if slips >= t.slips_medium as f64 || days_in_stage >= t.days_medium as f64 {
        return Some("medium");
    }
    overdue.then_some("low")
}

pub async fn matching_ids(ctx: &Ctx, place: &Place, filter: Option<&Value>) -> Result<Vec<String>, Error> {
    let db = db_of(ctx)?;
    let env = filter_env(db, place, KIND, Reader::Context(ctx), FilterEnvOptions::default()).await?;
    Ok(query_records(db, &env, &ctx.visibility, &QueryOptions { filter, ..QueryOptions::default() }).await?.ids)
}

fn worst_at_risk(found: &[OpportunityRow], now: i64, day: &str, thresholds: &RiskThresholds, date_hidden: bool) -> HashMap<&'static str, Vec<RiskRow>> {
    let mut tiers: HashMap<&'static str, Vec<RiskRow>> = HashMap::from([("high", Vec::new()), ("medium", Vec::new()), ("low", Vec::new())]);
    for o in found {
        let t = &o.typed;
        let entered = date_parse(&t.stage_entered_at).map_or(f64::NAN, |ms| ms as f64);
        let row = RiskRow {
            id: o.id.clone(),
            name: t.name.clone(),
            amount: t.amount_micros as i128,
            slips: if date_hidden { 0.0 } else { t.close_date_slips as f64 },
            days_in_stage: (((now as f64) - entered) / DAY as f64).floor().max(0.0),
            overdue: !date_hidden && t.expected_close_date.as_deref().is_some_and(|d| js_cmp(d, day).is_lt()),
        };
        if let Some(tier) = risk_tier_of(row.slips, row.days_in_stage, row.overdue, thresholds) {
            tiers.get_mut(tier).expect("a tier").push(row);
        }
    }
    for list in tiers.values_mut() {
        list.sort_by(|a, b| {
            b.slips
                .partial_cmp(&a.slips)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(b.days_in_stage.partial_cmp(&a.days_in_stage).unwrap_or(std::cmp::Ordering::Equal))
                .then(b.amount.cmp(&a.amount))
                .then_with(|| locale_compare(&a.id, &b.id))
        });
        list.truncate(RISK_SHOWN);
    }
    tiers
}

fn to_fix(found: &[OpportunityRow], wrong: impl Fn(&Typed) -> bool) -> Value {
    let rows: Vec<&OpportunityRow> = found.iter().filter(|o| wrong(&o.typed)).collect();
    json!({ "count": rows.len(), "opportunities": rows.iter().take(RISK_SHOWN).map(|o| json!({ "id": o.id, "name": o.typed.name })).collect::<Vec<_>>() })
}

fn is_count(column: &str) -> bool {
    COUNT_FIELDS.contains(&column)
}

fn offered_fields(defs: &[FieldDef], hidden: &BTreeSet<String>) -> Vec<String> {
    let mut out: Vec<String> = standard_fields(KIND).into_iter().filter(|f| (!SHARED_FIELDS.contains(&f.as_str()) || f == "ownerId" || f == "tags") && !hidden.contains(f)).collect();
    out.extend(CONTACT_CARD_FIELDS.iter().map(|f| (*f).to_owned()));
    out.extend(COUNT_FIELDS.iter().map(|f| (*f).to_owned()));
    out.extend(defs.iter().filter(|d| d.deleted_at.is_none() && !hidden.contains(&d.key)).map(|d| d.key.clone()));
    out
}

async fn counts_of(ctx: &Ctx, db: &Db, place: &Place, ids: &[String], asked: &[String]) -> Result<HashMap<String, Map<String, Value>>, Error> {
    let mut out: HashMap<String, Map<String, Value>> = ids.iter().map(|id| (id.clone(), Map::new())).collect();
    if ids.is_empty() || asked.is_empty() {
        return Ok(out);
    }
    if asked.iter().any(|a| a == "taskCount") {
        let mut counts: HashMap<String, i64> = HashMap::new();
        let env = list_filter_env(db, place, "task", ctx, ListFields::default()).await?;
        if env.table.is_some() {
            let filter = json!({ "all": [{ "field": "done", "op": "is", "value": false }, { "field": "recordIds", "op": "is", "value": ids }] });
            let open = query_records(db, &env, &ctx.visibility, &QueryOptions { filter: Some(&filter), ..QueryOptions::default() }).await?;
            let linked = record_values(db, &env, &open.ids, "recordIds", "field").await?;
            for value in linked.values() {
                let record_ids: Vec<String> = match value {
                    Value::Array(items) => items.iter().map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned)).collect(),
                    Value::String(s) => {
                        let trimmed = s.strip_prefix('{').unwrap_or(s);
                        let trimmed = trimmed.strip_suffix('}').unwrap_or(trimmed);
                        trimmed.split(',').map(str::to_owned).collect()
                    }
                    _ => Vec::new(),
                };
                let unique: HashSet<String> = record_ids.into_iter().collect();
                for id in unique {
                    *counts.entry(id).or_insert(0) += 1;
                }
            }
        }
        for id in ids {
            if let Some(entry) = out.get_mut(id) {
                entry.insert("taskCount".into(), json!(counts.get(id).copied().unwrap_or(0)));
            }
        }
    }
    if asked.iter().any(|a| a == "noteCount") {
        let found = rows(
            db,
            "SELECT x.record_id AS id, count(*) AS n FROM record_note_records x
       JOIN record_notes n ON n.sub_account_id = x.sub_account_id AND n.account_id = x.account_id AND n.id = x.note_id AND n.deleted_at IS NULL
       WHERE x.sub_account_id = $1 AND x.account_id = $2 AND x.record_id = ANY ($3::uuid[])
       GROUP BY x.record_id",
            &[text(&place.sub_account_id), text(&place.account_id), Param::array(ids)],
        )
        .await?;
        let counts: HashMap<String, i64> = found.iter().map(|r| (r.string("id"), r.i64("n").unwrap_or(0))).collect();
        for id in ids {
            if let Some(entry) = out.get_mut(id) {
                entry.insert("noteCount".into(), json!(counts.get(id).copied().unwrap_or(0)));
            }
        }
    }
    Ok(out)
}

fn resolvable(env: &FilterEnv, column: &str) -> bool {
    check_fields(env, None, &[column.to_owned()], &[], "filter").is_ok()
}

struct Cards {
    id: String,
    fields: Vec<String>,
    version: i64,
}

async fn cards_of(db: &Db, place: &Place, user_id: Option<&str>) -> Result<Option<Cards>, Error> {
    let Some(user_id) = user_id else { return Ok(None) };
    let row = one(
        db,
        "SELECT id, fields, version FROM opportunity_cards WHERE sub_account_id = $1 AND account_id = $2 AND user_id = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(user_id)],
    )
    .await?;
    Ok(row.map(|r| Cards {
        id: r.string("id"),
        fields: r.value("fields").as_array().map_or_else(Vec::new, |a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()),
        version: r.i64("version").unwrap_or(0),
    }))
}

fn panel_of(p: &PipelineRow, defs: &[FieldDef], hidden: &BTreeSet<String>) -> Value {
    let live: Vec<&FieldDef> = defs.iter().filter(|d| d.deleted_at.is_none()).collect();
    let mut keys: Vec<String> = p.state.add_panel.clone().unwrap_or_else(|| DEFAULT_PANEL.iter().map(|k| (*k).to_owned()).collect());
    for d in &live {
        if d.required && !keys.contains(&d.key) {
            keys.push(d.key.clone());
        }
    }
    let standard = standard_fields(KIND);
    let fields: Vec<Value> = keys
        .iter()
        .filter(|key| !hidden.contains(*key) && (standard.contains(key) || live.iter().any(|d| &d.key == *key)))
        .map(|key| json!({ "key": key, "required": key == "name" || key == "pipelineId" || key == "stageId" || live.iter().any(|d| &d.key == key && d.required) }))
        .collect();
    json!({ "pipelineId": p.id, "fields": fields })
}

fn strings_of(input: &Value, key: &str) -> Option<Vec<String>> {
    input.get(key).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
}

fn condition(field: &str, op: &str, value: Value) -> Value {
    json!({ "field": field, "op": op, "value": value })
}

fn empty_page() -> Value {
    json!({ "opportunities": [], "count": 0, "cursor": null })
}

async fn list(mut input: Value, mut ctx: Ctx) -> Result<Value, Error> {
    if let Some(contact_id) = ctx.tenant.talking_to.clone() {
        let theirs = condition("linked.contact", "is", json!(contact_id));
        input["filter"] = match input["filter"].take() {
            Value::Null => theirs,
            asked => json!({ "all": [theirs, asked] }),
        };
        ctx.visibility = seen_about(&ctx, &contact_id);
    }
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let trash = input.get("trash") == Some(&Value::Bool(true));
    let p = match input.get("pipelineId").and_then(Value::as_str) {
        None => None,
        Some(id) => Some(visible_pipeline(&ctx, &place, id, false, false).await?),
    };
    let card_fields: Vec<String> = match &p {
        Some(_) => cards_of(db, &place, ctx.visibility.viewer_id.as_deref()).await?.map(|c| c.fields).unwrap_or_default(),
        None => Vec::new(),
    };
    let input_columns = strings_of(&input, "columns").unwrap_or_default();
    let input_filter = input.get("filter").filter(|f| !f.is_null());
    let input_sort: Vec<Value> = input.get("sort").and_then(Value::as_array).cloned().unwrap_or_default();
    let smart_list_id = input.get("smartListId").and_then(Value::as_str).map(str::to_owned);
    let mut env_columns = input_columns.clone();
    env_columns.extend(card_fields.iter().cloned());
    let env = list_filter_env(
        db,
        &place,
        KIND,
        &ctx,
        ListFields { filter: input_filter, columns: env_columns, sort: input_sort.iter().map(Sort::from_value).collect(), smart_list_id: smart_list_id.clone() },
    )
    .await?;
    let mut smart = input_columns.iter().any(|c| c == SMART_TAG_COLUMN);
    let given: Vec<String> = input_columns.iter().filter(|c| !is_count(c) && *c != SMART_TAG_COLUMN).cloned().collect();
    let mut counts: Vec<String> = input_columns.iter().filter(|c| is_count(c)).cloned().collect();
    let asked: Vec<String> = if p.is_some() { given.into_iter().filter(|c| !c.starts_with("linked.") || resolvable(&env, c)).collect() } else { given };
    let input_sorts: Vec<Sort> = input_sort.iter().map(Sort::from_value).collect();
    check_fields(&env, input_filter, &asked, &input_sorts, "filter")?;
    check_operators(&env, input_filter, "filter")?;
    let mut filter: Option<Value> = input_filter.cloned();
    let mut sort: Vec<Value> = input_sort;
    let mut columns = asked;
    if let Some(list_id) = &smart_list_id {
        let viewer = list_viewer(&ctx.tenant, Some(ctx.visibility.viewer_id.clone()));
        let resolved = resolve_smart_list(db, &place, list_id, &viewer, &ctx.visibility).await?;
        let Some(resolved) = resolved.filter(|r| r.list.kind == KIND) else { return Err(not_found().into()) };
        let resolved = resolved.readable(&env)?;
        if !resolved.broken.is_empty() {
            return Ok(empty_page());
        }
        if let Some(saved) = resolved.list.filter.clone().filter(|f| !f.is_null()) {
            filter = Some(match filter {
                Some(f) => json!({ "all": [saved, f] }),
                None => saved,
            });
        }
        if sort.is_empty() {
            sort = resolved.list.sort.clone();
        }
        smart = smart || resolved.list.columns.iter().any(|c| c == SMART_TAG_COLUMN);
        let mut merged: Vec<String> = resolved.list.columns.iter().filter(|c| *c != SMART_TAG_COLUMN).cloned().collect();
        merged.extend(columns);
        columns = unique(merged);
    }
    if p.is_some() {
        let linked_cards: Vec<String> = card_fields.iter().filter(|f| f.starts_with("linked.") && resolvable(&env, f)).cloned().collect();
        columns = unique(columns.into_iter().chain(linked_cards));
        counts = unique(counts.into_iter().chain(card_fields.iter().filter(|f| is_count(f)).cloned()));
    }
    let board = p.as_ref().map(|p| condition("pipelineId", "is", json!(p.id)));
    let scoped: Option<Value> = match (&board, &filter) {
        (Some(b), Some(f)) => Some(json!({ "all": [b, f] })),
        (Some(b), None) => Some(b.clone()),
        (None, f) => f.clone(),
    };
    let stage_id = input.get("stageId").and_then(Value::as_str);
    let column: Option<Value> = match (stage_id, &scoped) {
        (None, s) => s.clone(),
        (Some(stage), Some(s)) => Some(json!({ "all": [s, condition("stageId", "is", json!(stage))] })),
        (Some(stage), None) => Some(condition("stageId", "is", json!(stage))),
    };
    let key = list_key(&json!({ "kind": KIND, "filter": column, "sort": sort, "trash": trash, "smartListId": smart_list_id }));
    let cursor = input.get("cursor").and_then(Value::as_str);
    let position = read_position(cursor, &key)?;
    let limit = input.get("limit").and_then(Value::as_i64).unwrap_or(DEFAULT_LIMIT);
    let stage_totals = input.get("stageTotals") != Some(&Value::Bool(false));
    let count_input = input.get("count").and_then(Value::as_bool);
    let from_stages = p.as_ref().is_some_and(|p| {
        stage_totals && cursor.is_none() && count_input != Some(false) && stage_id.is_none_or(|s| p.state.stages.iter().any(|x| x.id == s))
    });
    let options = QueryOptions {
        filter: column.as_ref(),
        sort: sort.iter().map(Sort::from_value).collect(),
        limit: Some(limit),
        offset: Some(position.offset),
        as_of: position.as_of.clone(),
        trash,
        uncounted: list_counting(if from_stages { Some(false) } else { count_input }),
        ..QueryOptions::default()
    };
    let result = query_records(db, &env, &ctx.visibility, &options).await?;
    if !result.broken.is_empty() {
        return Ok(empty_page());
    }
    let extra = linked_columns(db, &env, &result.ids, &columns).await?;
    let counted = counts_of(&ctx, db, &place, &result.ids, &counts).await?;
    let read = read_opportunities(db, &place, Source::Ids(&result.ids), &ctx.visibility, &columns, Some(&env.defs)).await?;
    let carried = if smart {
        let ids: Vec<String> = read.iter().filter_map(|o| o.get("id").and_then(Value::as_str)).map(str::to_owned).collect();
        Some(smart_tags_of(db, &place, &env, &ctx.visibility, &ids, trash).await?)
    } else {
        None
    };
    let opportunities: Vec<Value> = read
        .into_iter()
        .map(|mut o| {
            let id = o.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
            let linked = extra.get(&id);
            if linked.is_some() || !counts.is_empty() {
                let mut fields = o.get("fields").and_then(Value::as_object).cloned().unwrap_or_default();
                for (k, v) in linked.into_iter().flatten() {
                    fields.insert(k.clone(), v.clone());
                }
                for (k, v) in counted.get(&id).into_iter().flatten() {
                    fields.insert(k.clone(), v.clone());
                }
                o["fields"] = Value::Object(fields);
            }
            if let Some(carried) = &carried {
                o["smartTags"] = Value::Array(carried.get(&id).cloned().unwrap_or_default());
            }
            o
        })
        .collect();
    let next = result.next.as_ref().map(|n| write_position(n.offset, &key, &n.as_of.clone().unwrap_or_else(|| iso_ms(ctx.now()))));
    let mut out = json!({ "opportunities": opportunities, "count": result.count, "cursor": next });
    if let Some(p) = &p {
        if stage_totals {
            let value_hidden = ctx.visibility.hidden_fields.iter().any(|f| f == "value");
            let (groups, _) = aggregate_records(
                db,
                &env,
                &ctx.visibility,
                &AggregateOptions { filter: scoped.as_ref(), trash, group_by: vec!["stageId".into()], sum: (!value_hidden).then(|| "value".to_owned()), ..AggregateOptions::default() },
            )
            .await?;
            let mut totals: HashMap<Option<String>, &madops_base::record::AggregateGroup> = HashMap::new();
            for g in &groups {
                totals.insert(g.keys.first().cloned().flatten(), g);
            }
            if from_stages {
                out["count"] = json!(match stage_id {
                    None => groups.iter().map(|g| g.count).sum::<i64>(),
                    Some(s) => totals.get(&Some(s.to_owned())).map_or(0, |g| g.count),
                });
            }
            let currency = settings_of(db, &place).await?.currency;
            let stages: Vec<Value> = p
                .state
                .stages
                .iter()
                .map(|s| {
                    let t = totals.get(&Some(s.id.clone()));
                    let mut entry = json!({ "stageId": s.id, "count": t.map_or(0, |g| g.count) });
                    if !value_hidden {
                        let sum = t.and_then(|g| g.sum.clone()).map_or(0.0, |s| js::number(&s));
                        entry["total"] = json!({ "amountMicros": number_value(sum), "currency": currency });
                    }
                    entry
                })
                .collect();
            out["stages"] = Value::Array(stages);
        }
        let shown: Vec<String> = card_fields.iter().filter(|f| !env.hidden.contains(*f) && (!f.starts_with("linked.") || resolvable(&env, f))).cloned().collect();
        out["cardFields"] = json!(shown);
    }
    Ok(out)
}

async fn cards_set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some(user_id) = acting_user(&ctx.tenant) else { return Err(forbidden("Only a User, or an agent acting for one, keeps board cards.", None).into()) };
    let defs = load_fields(db, &place, Some(KIND), LoadFields::default()).await?;
    let offered = offered_fields(&defs, &hidden_keys(&defs, &ctx.visibility));
    let given = strings_of(&input, "fields").unwrap_or_default();
    let fields = unique(given.iter().cloned());
    for f in &fields {
        if !offered.contains(f) {
            let at = given.iter().position(|g| g == f).unwrap_or(0);
            return Err(invalid(&format!("fields.{at}"), format!("There is no field \"{f}\" to show on cards.")).into());
        }
    }
    let current = cards_of(db, &place, Some(&user_id)).await?;
    if same_value(&json!(current.as_ref().map(|c| c.fields.clone()).unwrap_or_default()), &json!(fields)) {
        return Ok(kept(&ctx, json!({ "fields": fields, "offered": offered })));
    }
    let id = current.as_ref().map_or_else(|| derived_id(&["opportunity-cards", &place.sub_account_id, &user_id]), |c| c.id.clone());
    let row = one(
        db,
        "INSERT INTO opportunity_cards (sub_account_id, account_id, id, user_id, fields) VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (sub_account_id, account_id, user_id) DO UPDATE SET fields = $5, version = opportunity_cards.version + 1 RETURNING version",
        &[text(&place.sub_account_id), text(&place.account_id), text(&id), text(&user_id), Param::array(&fields)],
    )
    .await?;
    let version = row.and_then(|r| r.i64("version")).unwrap_or(1);
    ctx.activity.change(ChangeLine::new(
        CARDS_KIND,
        &id,
        current.as_ref().map(|c| json_object(&json!({ "fields": c.fields }))),
        Some(json_object(&json!({ "fields": fields }))),
        current.as_ref().map(|c| c.version),
        version,
    ));
    Ok(json!({ "fields": fields, "offered": offered }))
}

async fn panel_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let p = visible_pipeline(&ctx, &place, input.get("pipelineId").and_then(Value::as_str).unwrap_or(""), false, false).await?;
    let defs = load_fields(db, &place, Some(KIND), LoadFields::default()).await?;
    Ok(panel_of(&p, &defs, &hidden_keys(&defs, &ctx.visibility)))
}

async fn panel_set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let p = visible_pipeline(&ctx, &place, input.get("pipelineId").and_then(Value::as_str).unwrap_or(""), true, false).await?;
    let defs = load_fields(db, &place, Some(KIND), LoadFields::default()).await?;
    let live: Vec<&FieldDef> = defs.iter().filter(|d| d.deleted_at.is_none()).collect();
    let given = strings_of(&input, "fields").unwrap_or_default();
    let mut fields = unique(given.iter().cloned());
    let standard = standard_fields(KIND);
    for f in &fields {
        if !standard.contains(f) && !live.iter().any(|d| &d.key == f) {
            let at = given.iter().position(|g| g == f).unwrap_or(0);
            return Err(invalid(&format!("fields.{at}"), format!("There is no field \"{f}\".")).into());
        }
    }
    for d in &live {
        if d.required && !fields.contains(&d.key) {
            fields.push(d.key.clone());
        }
    }
    let before = p.state.clone();
    if same_value(&json!(before.add_panel), &json!(fields)) {
        let out = panel_of(&p, &defs, &hidden_keys(&defs, &ctx.visibility));
        return Ok(kept(&ctx, out));
    }
    let next = PipelineState { add_panel: Some(fields), ..before.clone() };
    let version = write_pipeline(db, &place, &p.id, &next).await?;
    log_pipeline(&ctx, &p.id, Some((&before, p.version)), (&next, version));
    ctx.activity.event(BusinessEventInput::new("pipelines.add-panel-changed", json_object(&json!({ "pipelineId": p.id, "recordKind": PIPELINE_KIND }))));
    let after = PipelineRow { version, state: next, ..p };
    Ok(panel_of(&after, &defs, &hidden_keys(&defs, &ctx.visibility)))
}

fn money(amount: i128, currency: &str) -> Value {
    json!({ "amountMicros": big(amount), "currency": currency })
}

async fn forecast(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let pipeline_id = input.get("pipelineId").and_then(Value::as_str);
    let scope = match pipeline_id {
        Some(id) => {
            let p = visible_pipeline(&ctx, &place, id, false, false).await?;
            condition("pipelineId", "is", json!(p.id))
        }
        None => {
            let admin = admin_here(&ctx, &place).await?;
            let seen: Vec<PipelineRow> = load_pipelines(db, &place, None, false)
                .await?
                .into_iter()
                .filter(|p| p.state.deleted_at.is_none() && sees_pipeline(p, &ctx.visibility, admin))
                .collect();
            if seen.is_empty() {
                json!({ "field": "pipelineId", "op": "empty" })
            } else {
                json!({ "any": seen.iter().map(|p| condition("pipelineId", "is", json!(p.id))).collect::<Vec<_>>() })
            }
        }
    };
    let and = |more: Vec<Value>| -> Value {
        let mut all = vec![scope.clone()];
        all.extend(more);
        json!({ "all": all })
    };
    let open = and(vec![condition("status", "is", json!("open"))]);
    let hidden = &ctx.visibility.hidden_fields;
    let is_hidden = |f: &str| hidden.iter().any(|h| h == f);
    let date_hidden = is_hidden("expectedCloseDate");
    let settings = settings_of(db, &place).await?;
    let currency = settings.currency.clone();
    let thresholds = settings.at_risk.clone();
    let ever = ever();
    let zone = place_zone(db, &place).await?;

    let status_value = metric(&ctx, &zone, "opportunities.value", &ever, &scope, &["status"]).await?;
    let status_count = metric(&ctx, &zone, "opportunities.new", &ever, &scope, &["status"]).await?;
    let status = |st: &str| json!({ "count": number_value(count_of(&status_count, &[("status", Some(st))])), "total": money(amount_of(&status_value, &[("status", Some(st))]), &currency) });
    let statuses = json!({ "open": status("open"), "won": status("won"), "lost": status("lost"), "abandoned": status("abandoned") });
    let weighted_answer = metric(&ctx, &zone, "opportunities.weighted-value", &ever, &open, &[]).await?;
    let weighted = amount_of_row(weighted_answer.get("total").unwrap_or(&Value::Null));

    let ids = matching_ids(&ctx, &place, Some(&open)).await?;
    let mut found: Vec<OpportunityRow> = load_rows(db, &place, &ids, false).await?.into_values().collect();
    found.sort_by(|a, b| js_cmp(&a.id, &b.id));

    let mut months: Option<Vec<(String, [i128; 3])>> = None;
    let mut undated: Option<(i128, i128, Vec<String>)> = None;
    if !date_hidden {
        let open_by_date = metric(&ctx, &zone, "opportunities.value", &ever, &open, &["expectedCloseDate"]).await?;
        let weighted_by_date = metric(&ctx, &zone, "opportunities.weighted-value", &ever, &open, &["expectedCloseDate"]).await?;
        let won_by_date = if is_hidden("closedOn") {
            None
        } else {
            Some(metric(&ctx, &zone, "opportunities.value", &ever, &and(vec![condition("status", "is", json!("won")), json!({ "field": "closedOn", "op": "not_empty" })]), &["closedOn"]).await?)
        };
        let mut by_month: Vec<(String, [i128; 3])> = Vec::new();
        let mut month = |date: &str, slot: usize, amount: i128| {
            let m: String = date.chars().take(7).collect();
            match by_month.iter_mut().find(|(k, _)| *k == m) {
                Some(entry) => entry.1[slot] += amount,
                None => {
                    let mut entry = [0i128; 3];
                    entry[slot] += amount;
                    by_month.push((m, entry));
                }
            }
        };
        let (mut parts_open, mut parts_weighted) = (0i128, 0i128);
        for row in rows_of(&open_by_date) {
            match key_of(row, "expectedCloseDate") {
                None => parts_open += amount_of_row(row),
                Some(date) => month(date, 0, amount_of_row(row)),
            }
        }
        for row in rows_of(&weighted_by_date) {
            match key_of(row, "expectedCloseDate") {
                None => parts_weighted += amount_of_row(row),
                Some(date) => month(date, 1, amount_of_row(row)),
            }
        }
        for row in won_by_date.as_ref().map_or(&[][..], rows_of) {
            if let Some(date) = key_of(row, "closedOn") {
                month(date, 2, amount_of_row(row));
            }
        }
        by_month.sort_by(|(a, _), (b, _)| locale_compare(a, b));
        months = Some(by_month);
        let ids = found.iter().filter(|o| o.typed.expected_close_date.is_none()).map(|o| o.id.clone()).collect();
        undated = Some((parts_open, parts_weighted, ids));
    }

    let mut keys = vec!["stageEnteredAt"];
    if !date_hidden {
        keys.extend(["closeDateSlips", "expectedCloseDate"]);
    }
    let risk_count = metric(&ctx, &zone, "opportunities.new", &ever, &open, &keys).await?;
    let risk_value = metric(&ctx, &zone, "opportunities.value", &ever, &open, &keys).await?;
    let now = ctx.now();
    let day = date_of(now, &zone);
    let tier_of_key = |row: &Value| {
        let date = key_of(row, "expectedCloseDate");
        let slips = key_of(row, "closeDateSlips").map_or(0.0, js::number);
        let slips = if slips.is_nan() { 0.0 } else { slips };
        risk_tier_of(slips, days_since(key_of(row, "stageEnteredAt"), now), !date_hidden && date.is_some_and(|d| js_cmp(d, &day).is_lt()), &thresholds)
    };
    let mut totals: HashMap<&'static str, (f64, i128)> = HashMap::from([("high", (0.0, 0)), ("medium", (0.0, 0)), ("low", (0.0, 0))]);
    for row in rows_of(&risk_count) {
        if let Some(tier) = tier_of_key(row) {
            totals.get_mut(tier).expect("a tier").0 += figure_value(row).unwrap_or(0.0);
        }
    }
    for row in rows_of(&risk_value) {
        if let Some(tier) = tier_of_key(row) {
            totals.get_mut(tier).expect("a tier").1 += amount_of_row(row);
        }
    }
    let named = worst_at_risk(&found, now, &day, &thresholds, date_hidden);
    let tier_out = |tier: &'static str| {
        let (count, value) = totals[tier];
        let listed: Vec<Value> = named[tier]
            .iter()
            .map(|r| {
                let mut o = json!({ "id": r.id, "name": r.name, "daysInStage": number_value(r.days_in_stage) });
                if !date_hidden {
                    o["slips"] = number_value(r.slips);
                    o["overdue"] = json!(r.overdue);
                }
                o
            })
            .collect();
        json!({ "count": number_value(count), "value": money(value, &currency), "opportunities": listed })
    };
    let mut out = Map::new();
    out.insert("pipelineId".into(), json!(pipeline_id));
    if let Some(months) = months {
        let listed: Vec<Value> = months
            .iter()
            .map(|(m, [open, weighted, won])| json!({ "month": m, "open": money(*open, &currency), "weighted": money(*weighted, &currency), "won": money(*won, &currency) }))
            .collect();
        out.insert("months".into(), Value::Array(listed));
    }
    if let Some((open, weighted, ids)) = undated {
        out.insert("undated".into(), json!({ "open": money(open, &currency), "weighted": money(weighted, &currency), "opportunityIds": ids }));
    }
    let mut fix = Map::new();
    if !date_hidden {
        fix.insert("noDate".into(), to_fix(&found, |t| t.expected_close_date.is_none()));
        fix.insert("overdue".into(), to_fix(&found, |t| t.expected_close_date.as_deref().is_some_and(|d| js_cmp(d, &day).is_lt())));
    }
    fix.insert("noValue".into(), to_fix(&found, |t| t.amount_micros == 0));
    out.insert("toFix".into(), Value::Object(fix));
    out.insert("weighted".into(), money(weighted, &currency));
    out.insert("statuses".into(), statuses);
    out.insert("atRisk".into(), json!({ "thresholds": thresholds.to_json(), "high": tier_out("high"), "medium": tier_out("medium"), "low": tier_out("low") }));
    Ok(Value::Object(out))
}

async fn report(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let p = visible_pipeline(&ctx, &place, input.get("pipelineId").and_then(Value::as_str).unwrap_or(""), false, false).await?;
    let day = |key: &str, open: &str| input.get(key).and_then(Value::as_str).unwrap_or(open).to_owned();
    let period = json!({ "from": day("from", EVER_FROM), "to": day("to", EVER_TO) });
    let zone = place_zone(db, &place).await?;
    let scope = condition("pipelineId", "is", json!(p.id));
    let hidden = &ctx.visibility.hidden_fields;
    let is_hidden = |f: &str| hidden.iter().any(|h| h == f);
    let currency = settings_of(db, &place).await?.currency;
    let counts = metric(&ctx, &zone, "opportunities.new", &period, &scope, &["status"]).await?;
    let count = |st: &str| count_of(&counts, &[("status", Some(st))]);
    let (open, won, lost, abandoned) = (count("open"), count("won"), count("lost"), count("abandoned"));
    let entered = metric(&ctx, &zone, "opportunities.new", &period, &scope, &["stagesEntered", "status"]).await?;
    let stages = &p.state.stages;
    let mut reached: Vec<f64> = vec![0.0; stages.len()];
    for row in rows_of(&entered) {
        let n = figure_value(row).unwrap_or(0.0);
        let mut furthest: i64 = if key_of(row, "status") == Some("won") { stages.len() as i64 - 1 } else { -1 };
        for id in key_of(row, "stagesEntered").unwrap_or("").split(',') {
            if let Some(i) = stages.iter().position(|s| s.id == id) {
                if stages[i].in_reports {
                    furthest = furthest.max(i as i64);
                }
            }
        }
        for slot in reached.iter_mut().take((furthest + 1).max(0) as usize) {
            *slot += n;
        }
    }
    let ever = json!({ "from": EVER_FROM, "to": EVER_TO });
    let all_time = input.get("from").is_none() && input.get("to").is_none();
    let days_seen = all_time || !is_hidden("closedOn");
    let closed_in = |statuses: &[&str]| {
        let mut all = vec![scope.clone(), json!({ "any": statuses.iter().map(|status| condition("status", "is", json!(status))).collect::<Vec<_>>() })];
        if !all_time {
            all.push(condition("closedOn", "between", json!([period["from"], period["to"]])));
        }
        json!({ "all": all })
    };
    let (closed_counts, closed_values) = if days_seen {
        let closed = closed_in(&["won", "lost"]);
        (metric(&ctx, &zone, "opportunities.new", &ever, &closed, &["status"]).await?, metric(&ctx, &zone, "opportunities.value", &ever, &closed, &["status"]).await?)
    } else {
        (Value::Null, Value::Null)
    };
    let closed_won = count_of(&closed_counts, &[("status", Some("won"))]);
    let closed_lost = count_of(&closed_counts, &[("status", Some("lost"))]);
    let mut lost_reasons: Vec<(Option<String>, f64, i128)> = Vec::new();
    if days_seen && !is_hidden("lostReason") {
        let lost = closed_in(&["lost"]);
        let by_count = metric(&ctx, &zone, "opportunities.new", &ever, &lost, &["lostReason"]).await?;
        let by_value = metric(&ctx, &zone, "opportunities.value", &ever, &lost, &["lostReason"]).await?;
        for r in rows_of(&by_count) {
            let n = figure_value(r).unwrap_or(0.0);
            if n > 0.0 {
                let reason = key_of(r, "lostReason");
                lost_reasons.push((reason.map(str::to_owned), n, amount_of(&by_value, &[("lostReason", reason)])));
            }
        }
        lost_reasons.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    }
    let won_value = amount_of(&closed_values, &[("status", Some("won"))]);
    let won_days = if closed_won == 0.0 || is_hidden("closedOn") {
        None
    } else {
        let answer = metric(&ctx, &zone, "opportunities.days-to-win", &ever, &closed_in(&["won"]), &[]).await?;
        Some(amount_of_row(answer.get("total").unwrap_or(&Value::Null)))
    };
    let closed = closed_won + closed_lost;
    let stage_rows: Vec<Value> = stages
        .iter()
        .enumerate()
        .filter(|(_, s)| s.in_reports)
        .map(|(i, s)| {
            let next = stages.iter().enumerate().position(|(k, x)| k > i && x.in_reports);
            let moved_on = match next {
                None => won,
                Some(j) => reached.get(j).copied().unwrap_or(0.0),
            };
            json!({ "stageId": s.id, "reached": number_value(reached.get(i).copied().unwrap_or(0.0)), "movedOn": number_value(moved_on) })
        })
        .collect();
    let average_won = if closed_won == 0.0 { Value::Null } else { money(won_value / (closed_won as i128), &currency) };
    let average_days = won_days.map_or(Value::Null, |d| number_value(js_round((d as f64 / closed_won) * 10.0) / 10.0));
    Ok(json!({
        "pipelineId": p.id,
        "total": number_value(open + won + lost + abandoned),
        "stages": stage_rows,
        "statuses": { "open": number_value(open), "won": number_value(won), "lost": number_value(lost), "abandoned": number_value(abandoned) },
        "closed": if days_seen { json!({ "won": number_value(closed_won), "lost": number_value(closed_lost) }) } else { Value::Null },
        "winRate": if closed == 0.0 { Value::Null } else { number_value(closed_won / closed) },
        "lostReasons": lost_reasons.into_iter().map(|(reason, n, value)| json!({ "reason": reason, "count": number_value(n), "value": money(value, &currency) })).collect::<Vec<_>>(),
        "averageWon": average_won,
        "averageDaysToWin": average_days,
    }))
}

pub fn tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "opportunities.list",
            title: "List Opportunities",
            asked_as: vec!["find deals", "open deals"],
            description: "Use this to find Opportunities with a filter, or to see a pipeline's board with pipelineId (from pipelines.list), a page at a time. Returns each one's id, name, stage, status and value, and on a board each stage's count and total. The column smartTags adds the smart tags each one carries; the filter field smartTag with \"is\" and a smart tag's id (from opportunities.smart-tags.list) finds those carrying it. To find every Opportunity a Contact is on, for them or with them added, filter { field: linked.contact, op: is, value: the Contact's id }; contactId alone finds only their own.",
            input: z::object([
                ("pipelineId", ID.clone().optional()),
                ("stageId", ID.clone().optional()),
                ("filter", json_param(FILTER.clone()).optional()),
                ("sort", list_param(json_param(SORT.clone())).optional()),
                ("columns", list_param(z::string()).optional()),
                ("smartListId", ID.clone().optional()),
                ("trash", z::query_boolean().optional()),
                ("cursor", z::string().optional()),
                ("limit", z::coerce_number().int().min(1).max(500).optional()),
                ("count", LIST_COUNT.clone()),
                ("stageTotals", z::query_boolean().optional().describe("Set false to read cards without recalculating the totals of every stage.")),
            ]),
            output: z::object([
                ("opportunities", z::array(opportunity())),
                ("count", z::number().int()),
                ("cursor", z::string().nullable()),
                ("stages", z::array(stage_total()).optional()),
                ("cardFields", z::array(z::string()).optional()),
            ]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            examples: vec![json!({}), json!({ "filter": { "field": "status", "op": "is", "value": "open" }, "sort": [{ "field": "value", "direction": "desc" }], "limit": 20 })],
            mcp_core: true,
            handler: handler(list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "opportunities.board.cards.set",
            title: "Choose your board card fields",
            description: "Sets which fields the caller's own board cards show, in order; nobody else's cards change. The answer lists the fields they may choose from.",
            input: z::object([("fields", z::array(z::string()).max(20))]),
            output: z::object([("fields", z::array(z::string())), ("offered", z::array(z::string()))]),
            tables: vec!["opportunity_cards"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::View },
            examples: vec![json!({ "fields": ["value", "ownerId"] })],
            handler: handler(cards_set),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "opportunities.add-panel.get",
            title: "Read a pipeline's add panel",
            description: "The fields the add-Opportunity panel of a pipeline shows, in order: until one is chosen, its name, status, value, owner, Company and tags. Required fields always show; fields the caller's Role hides never do.",
            input: z::object([("pipelineId", ID.clone())]),
            output: add_panel(),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            examples: vec![json!({ "pipelineId": EXAMPLE_ID })],
            handler: handler(panel_get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "opportunities.add-panel.set",
            title: "Choose a pipeline's add panel",
            description: "Sets which fields the add-Opportunity panel of a pipeline shows, in order: standard fields or custom field keys. Required fields left out are added at the end, since they always show.",
            input: z::object([("pipelineId", ID.clone()), ("fields", z::array(z::string()).max(100))]),
            output: add_panel(),
            tables: vec!["pipelines"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::ManageSettings },
            copy: configuration(),
            examples: vec![json!({ "pipelineId": EXAMPLE_ID, "fields": ["name", "value"] })],
            handler: handler(panel_set),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "opportunities.forecast",
            title: "Forecast pipelines",
            description: "Use this to forecast a pipeline (pipelineId) or every pipeline the caller sees (no pipelineId): by expected close month, the open value of open Opportunities, that value weighted by win probability (each stage's, or each Opportunity's own where its pipeline uses them and it has one), and the won value by close month, with open Opportunities that have no expected close date apart; how many open ones to fix (toFix: no close date, no value, close date passed), the first 5 named; the weighted value of every open Opportunity in all, dated or not (weighted); each status's count and total; and the open Opportunities at risk in three tiers, by the Sub-account's thresholds (opportunities.settings.get): high once the expected close date moved later 2 or more times or it sat 14 or more days in its stage, medium at 1 time or 7 days, low when only its expected close date passed. Only Opportunities the caller may see count; a Role that hides the expected close date gets no months and nothing undated, but still the weighted total.",
            input: z::object([("pipelineId", ID.clone().optional().describe("The pipeline to forecast; left out, every pipeline the caller sees."))]),
            output: z::object([
                ("pipelineId", ID.clone().nullable()),
                ("months", z::array(forecast_month()).optional()),
                ("undated", z::object([("open", money_total()), ("weighted", money_total()), ("opportunityIds", z::array(ID.clone()))]).optional()),
                ("toFix", z::object([("noDate", fix_group().optional()), ("noValue", fix_group()), ("overdue", fix_group().optional())])),
                ("weighted", money_total()),
                ("statuses", z::object([("open", status_total()), ("won", status_total()), ("lost", status_total()), ("abandoned", status_total())])),
                ("atRisk", z::object([("thresholds", at_risk()), ("high", risk_tier()), ("medium", risk_tier()), ("low", risk_tier())])),
            ]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            includes: vec![METRICS_QUERY],
            snapshot: true,
            examples: vec![json!({ "pipelineId": EXAMPLE_ID }), json!({})],
            handler: handler(forecast),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "opportunities.report",
            title: "Report on a pipeline",
            description: "Use this to see how a pipeline sells in a period (all time when from and to are left out). Of the Opportunities added in it: how many (total), how many reached each stage and moved on to the next, and how many of them are now open, won, lost and abandoned (statuses). Of those that closed in it, whenever they were added: how many were won and lost (closed), the win rate (won out of won and lost), lost ones by reason, the average won value and the average days from added to won. Only Opportunities the caller may see count.",
            input: z::object([
                ("pipelineId", ID.clone()),
                ("from", z::bounded_local_date().optional().describe("The first day (YYYY-MM-DD).")),
                ("to", z::bounded_local_date().optional().describe("The last day (YYYY-MM-DD).")),
            ]),
            output: z::object([
                ("pipelineId", ID.clone()),
                ("total", z::number().int()),
                ("stages", z::array(z::object([("stageId", ID.clone()), ("reached", z::number().int()), ("movedOn", z::number().int())]))),
                ("statuses", z::object([("open", z::number().int()), ("won", z::number().int()), ("lost", z::number().int()), ("abandoned", z::number().int())]).describe("What became of the Opportunities added in the period.")),
                ("closed", z::object([("won", z::number().int()), ("lost", z::number().int())]).nullable().describe("Those that closed in the period; null when a Role hides the close date.")),
                ("winRate", z::number().nullable().describe("Won out of won and lost that closed in the period, 0 to 1; null when none did.")),
                ("lostReasons", z::array(z::object([("reason", z::string().nullable()), ("count", z::number().int()), ("value", money_total())]))),
                ("averageWon", money_total().nullable()),
                ("averageDaysToWin", z::number().nullable()),
            ]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            includes: vec![METRICS_QUERY],
            snapshot: true,
            examples: vec![json!({ "pipelineId": EXAMPLE_ID, "from": "2026-10-01", "to": "2026-10-31" })],
            handler: handler(report),
            ..Tool::default()
        }),
    ]
}
