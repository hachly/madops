// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use madops_base::context::{CallResult, Ctx, kept};
use madops_base::db::{Db, Param, database_now};
use madops_base::error::{Error, ErrorCode};
use madops_base::ids::new_id;
use madops_base::indexmap::{IndexMap, IndexSet};
use madops_base::js::date_parse;
use madops_base::json::iso_ms;
use madops_base::kit::ERROR_STATUS;
use madops_base::record::{
    EXAMPLE_ID, FILTER, FilterEnvOptions, ID, KINDS, PRINCIPALS, Place, Reader as Sight, check_fields, check_operators, configuration, db_of, filter_env, invalid,
    json_param, list_param, may_do_all, may_do_in, not_found, record_tool, rows, text,
};
use madops_base::seams::declared::reporting::{MetricSource, OrderedMetricDefinition};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, TakesAway, Tool};
use madops_base::visibility::RecordVisibility;
use madops_base::visit_source::CLICK_KINDS;
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};

use crate::common::{Access, ContextAccess, MODULE, QUERY_MANY, places_of, reader_of, require_sub_account};
use crate::deps::{Deps, using};
use crate::engine::{ADDED, Ask, CLIENT_BREAKDOWN, CUSTOM_PREFIX, CustomRow, Page, custom_catalog, hides_custom, load_custom, note_of, records_behind, resolve_metric, run_query, unit_name, views_metric};
use crate::names::field_words;
use crate::period::Interval;
use madops_base::shared::wall_clock::known_time_zone;
use crate::schemas::{MODELS, compare, custom_metric, formula, metric_info, metric_key, metric_result, period, touch};
use crate::store::{METRIC, State, insert, load, log_line, update};
use crate::tools::dashboards::accessible_dashboard;
use crate::touches::CONTACT_TOUCHES_SQL;
use crate::widgets::{counted_by, default_period, figure_for, filter_for, str_of};
use crate::words::{said, say};
use madops_base::json::string_of as str_in;

pub fn custom_out(row: &CustomRow) -> Value {
    json!({
        "id": row.id,
        "key": format!("{CUSTOM_PREFIX}{}", row.id),
        "name": row.name,
        "kind": row.kind,
        "over": row.over,
        "field": row.field,
        "filter": row.filter,
        "dateBy": row.date_by,
        "formula": row.formula,
        "version": row.version,
        "rebuild": { "status": "done", "version": row.version },
        "deletedAt": row.deleted_at,
    })
}

fn state_of(row: &CustomRow) -> State {
    let mut s = State::new();
    s.insert("name".into(), json!(row.name));
    s.insert("kind".into(), json!(row.kind));
    s.insert("over".into(), json!(row.over));
    s.insert("field".into(), json!(row.field));
    s.insert("filter".into(), row.filter.clone().unwrap_or(Value::Null));
    s.insert("dateBy".into(), json!(row.date_by));
    s.insert("formula".into(), row.formula.clone().unwrap_or(Value::Null));
    s
}

async fn visible_custom(ctx: &Ctx, place: &Place, id: &str) -> Result<CustomRow, Error> {
    let db = db_of(ctx)?;
    let row = load_custom(db, place, id).await?;
    match row {
        Some(row) if row.deleted_at.is_none() && !hides_custom(db, place, &row, &ctx.visibility).await? => Ok(row),
        _ => Err(not_found().into()),
    }
}

fn is_custom_kind(over: &str) -> bool {
    over.len() == 43 && over.starts_with("custom:") && over[7..].chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase() || c == '-')
}

async fn check_over(ctx: &Ctx, place: &Place, row: &CustomRow) -> Result<(), Error> {
    if row.kind == "formula" {
        return Ok(());
    }
    let over = row.over.clone().unwrap_or_else(|| "contact".into());
    if !KINDS.iter().any(|(k, _)| *k == over) && !is_custom_kind(&over) {
        let names: Vec<&str> = KINDS.iter().map(|(k, _)| k.as_str()).collect();
        return Err(invalid("over", format!("A custom Metric counts or sums a kind of Record ({}), not \"{over}\".", names.join(", "))).into());
    }
    let db = db_of(ctx)?;
    let env = filter_env(db, place, &over, Sight::Context(ctx), FilterEnvOptions::default()).await?;
    if row.kind == "sum" {
        let Some(field) = row.field.as_ref().filter(|f| !f.is_empty()) else { return Err(invalid("field", "A sum needs the number or money field it adds up.").into()) };
        let def = env.defs.iter().find(|d| &d.key == field && d.deleted_at.is_none());
        let standard = env.spec.money_columns.contains(field) && !env.hidden.contains(field);
        if !standard && def.is_none_or(|d| env.hidden.contains(&d.key) || !["number", "money", "calculated"].contains(&d.type_.as_str())) {
            return Err(invalid("field", format!("\"{field}\" is not a number or money field of {over}.")).into());
        }
    }
    if let Some(filter) = &row.filter {
        let broken = check_fields(&env, Some(filter), &[], &[], "filter")?;
        if !broken.is_empty() {
            return Err(invalid("filter", format!("The filter uses the deleted field {}.", broken.join(", "))).into());
        }
        check_operators(&env, Some(filter), "filter")?;
    }
    if let Some(day) = row.date_by.as_ref().filter(|day| *day != ADDED) {
        let days: Vec<String> = env.defs.iter().filter(|d| d.deleted_at.is_none() && !env.hidden.contains(&d.key) && ["date", "datetime"].contains(&d.type_.as_str())).map(|d| d.key.clone()).collect();
        if !days.contains(day) {
            return Err(invalid("dateBy", format!("A custom Metric over {over} counts by {}, not \"{day}\".", [vec![ADDED.to_owned()], days].concat().join(" or "))).into());
        }
    }
    Ok(())
}

async fn check_formula(ctx: &Ctx, deps: &Deps, place: &Place, formula: Option<&Value>, own: Option<&str>) -> Result<(), Error> {
    let Some(formula) = formula else { return Err(invalid("formula", "A formula Metric needs its formula: an operation and two Metrics.").into()) };
    let reader = reader_of(ctx, deps.registry(), Some(deps.rollups.clone()), None)?;
    let mut seen: Vec<String> = Vec::new();
    let keys: Vec<String> = formula.get("metrics").and_then(Value::as_array).map(|m| m.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect()).unwrap_or_default();
    fn walk<'a>(reader: &'a crate::common::Reader, place: &'a Place, own: Option<&'a str>, keys: Vec<String>, seen: &'a mut Vec<String>) -> futures::future::BoxFuture<'a, Result<(), Error>> {
        Box::pin(async move {
            for key in keys {
                if own.is_some_and(|own| key == format!("{CUSTOM_PREFIX}{own}")) {
                    return Err(invalid("formula", "A Metric cannot refer to itself, directly or through another Metric.").into());
                }
                if seen.contains(&key) {
                    continue;
                }
                seen.push(key.clone());
                let def = match resolve_metric(reader, place, &key, "formula").await {
                    Ok((def, _)) => def,
                    Err(Error::Tool(e)) if e.code == ErrorCode::NotFound => return Err(invalid("formula", format!("There is no Metric \"{key}\".")).into()),
                    Err(e) => return Err(e),
                };
                if let MetricSource::Formula(f) = &def.source {
                    walk(reader, place, own, f.metrics.to_vec(), seen).await?;
                }
            }
            Ok(())
        })
    }
    walk(&reader, place, own, keys, &mut seen).await
}

fn query_fields() -> Vec<(&'static str, Schema)> {
    vec![
        ("metric", metric_key()),
        ("period", json_param(period())),
        ("compare", compare().optional()),
        ("timeZone", known_time_zone().optional()),
        ("breakdowns", list_param(z::string().min(1)).optional()),
        ("filter", json_param(FILTER.clone()).optional()),
        ("interval", z::enumeration(&["day", "week", "month"]).optional()),
        ("dateBy", z::string().optional().describe("The day to count by, for a Metric that allows more than one. Appointments count by the day they take place (appointment, as when absent) or the day they were booked (booked); Cancelled and Rescheduled appointments always by the day they were cancelled or moved. For how many of a period's appointments were cancelled or moved, filter Appointments by status or rescheduled.")),
        ("model", z::enumeration(&MODELS).optional()),
        ("clientIds", list_param(ID.clone()).optional()),
    ]
}

fn strings_of(v: Option<&Value>) -> Option<Vec<String>> {
    v.and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect())
}

async fn query(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let client_ids = strings_of(input.get("clientIds"));
    if ctx.tenant.principal.kind == PrincipalKind::Member && client_ids.is_some() {
        return Err(invalid("clientIds", "A Member reads figures about themselves in their own portal only.").into());
    }
    let places = places_of(&ctx, client_ids.as_deref()).await?;
    let reader = reader_of(&ctx, deps.registry(), Some(deps.rollups.clone()), None)?;
    let ask = Ask {
        metric: str_in(&input, "metric").unwrap_or_default(),
        period: input.get("period").cloned().unwrap_or(Value::Null),
        time_zone: str_in(&input, "timeZone"),
        compare: str_in(&input, "compare"),
        breakdowns: strings_of(input.get("breakdowns")),
        filter: input.get("filter").filter(|f| !f.is_null()).cloned(),
        interval: input.get("interval").and_then(Value::as_str).and_then(Interval::parse),
        date_by: str_in(&input, "dateBy"),
        model: str_in(&input, "model"),
        saved: false,
        places,
    };
    let mut found = run_query(&reader, &ask).await?;
    if client_ids.is_some() && ask.breakdowns.as_deref().is_some_and(|b| b == [CLIENT_BREAKDOWN]) && found["unit"] == "money" {
        let (def, _) = resolve_metric(&reader, &ask.places[0], &ask.metric, "metric").await?;
        if !matches!(def.source, MetricSource::Formula(_)) {
            add_quiet_clients(&reader.db, &ask.places, &mut found).await?;
        }
    }
    Ok(found)
}

async fn add_quiet_clients(db: &Db, places: &[Place], found: &mut Value) -> Result<(), Error> {
    let Some(listed) = found["rows"].as_array_mut() else { return Ok(()) };
    let quiet: Vec<String> = places.iter().map(|p| p.sub_account_id.clone()).filter(|id| !listed.iter().any(|r| r["key"][CLIENT_BREAKDOWN] == *id)).collect();
    if quiet.is_empty() {
        return Ok(());
    }
    let own = rows(
        db,
        "SELECT s.id, s.name, coalesce(c.currency, 'USD') AS currency FROM sub_accounts s LEFT JOIN client_settings c ON c.sub_account_id = s.id AND c.account_id = s.account_id
      WHERE s.account_id = $1 AND s.id = ANY ($2::uuid[]) ORDER BY s.name, s.id",
        &[text(&places[0].account_id), Param::array(&quiet)],
    )
    .await?;
    listed.extend(own.iter().map(|r| {
        let currency = r.string("currency");
        json!({ "key": { CLIENT_BREAKDOWN: r.string("id") }, "names": { CLIENT_BREAKDOWN: r.string("name") }, "value": 0, "currency": currency, "byCurrency": [{ "amountMicros": 0, "currency": currency }] })
    }));
    Ok(())
}

async fn query_many(_deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let mut rest = input.as_object().cloned().unwrap_or_default();
    let metrics = rest.shift_remove("metrics").and_then(|m| strings_of(Some(&m))).unwrap_or_default();
    let mut figures = Vec::new();
    for metric in metrics {
        let mut asked = rest.clone();
        asked.insert("metric".into(), json!(metric));
        let result = ctx.tools().call("metrics.query", Value::Object(asked)).await?;
        match result {
            CallResult::Ok { data, .. } => {
                if rest.get("timeZone").is_none_or(Value::is_null) {
                    if let Some(zone) = data.get("timeZone") {
                        rest.insert("timeZone".into(), zone.clone());
                    }
                }
                figures.push(json!({ "ok": true, "data": data }));
            }
            other => figures.push(other.to_json()),
        }
    }
    Ok(json!({ "figures": figures }))
}

struct ListAccess {
    inner: ContextAccess,
    ctx: Ctx,
    rights: Mutex<HashMap<String, BTreeSet<String>>>,
}

#[async_trait]
impl Access for ListAccess {
    async fn visibility_in(&self, place: &Place) -> Result<RecordVisibility, Error> {
        self.inner.visibility_in(place).await
    }
    async fn visibility_across(&self, places: &[Place]) -> Option<Result<IndexMap<String, RecordVisibility>, Error>> {
        self.inner.visibility_across(places).await
    }
    async fn may_view(&self, module: &str, place: &Place) -> Result<bool, Error> {
        self.inner.may_view(module, place).await
    }
    async fn may_view_in(&self, module: &str, places: &[Place]) -> Option<Result<BTreeSet<String>, Error>> {
        let held = self.rights.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(module).cloned();
        if let Some(held) = held {
            return Some(Ok(held));
        }
        let found = match may_do_in(&self.ctx, places, module, RoleAction::View).await {
            Ok(found) => found,
            Err(e) => return Some(Err(e)),
        };
        self.rights.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(module.to_owned(), found.clone());
        Some(Ok(found))
    }
    fn looks_up(&self) -> bool {
        true
    }
    async fn lookup(&self, tool: &str, input: Value, place: Option<&Place>) -> Result<CallResult, Error> {
        self.inner.lookup(tool, input, place).await
    }
    fn seen_with(&self, visibility: &RecordVisibility, place: &Place) -> Option<Ctx> {
        self.inner.seen_with(visibility, place)
    }
}

fn info_of(language: &str, def: &OrderedMetricDefinition, custom: Value) -> Value {
    let mut info = json!({
        "key": def.key,
        "name": if custom.is_null() { said(language, &def.name) } else { def.name.clone() },
        "module": def.module,
        "unit": unit_name(def.unit),
        "exact": def.exact,
        "breakdowns": def.breakdowns,
        "filters": def.filters,
        "dateBy": def.date_by,
        "riseIsGood": def.rise_is_good,
        "breakdownNames": def.breakdowns.iter().map(|b| (b.clone(), json!(said(language, &field_words(def, b))))).collect::<Map<_, _>>(),
        "noneNames": def.none_names.iter().flatten().map(|(k, v)| (k.clone(), json!(said(language, v)))).collect::<Map<_, _>>(),
        "custom": custom,
    });
    if let Some((note, date)) = note_of(def) {
        info["note"] = json!(say(language, note, &[("date", date)]));
    }
    info
}

async fn list(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let mut out = Vec::new();
    let member = ctx.tenant.principal.kind == PrincipalKind::Member;
    let places = places_of(&ctx, None).await?;
    let mut reader = reader_of(&ctx, deps.registry(), Some(deps.rollups.clone()), None)?;
    let module = input.get("module").and_then(Value::as_str);
    let registry = deps.registry();
    let built_ins: Vec<_> = registry.values().filter(|def| module.is_none_or(|m| def.module == m) && (!member || matches!(def.source, MetricSource::Facts(_)))).collect();
    let mut rights: HashMap<String, BTreeSet<String>> = HashMap::new();
    if let (Some(here), 1) = (places.first(), places.len()) {
        if ctx.tenant.sub_account_id.as_deref() == Some(here.sub_account_id.as_str()) {
            let modules: IndexSet<_> = built_ins.iter().map(|def| def.module.clone()).collect();
            let asked: Vec<(String, RoleAction)> = modules.iter().map(|m| (m.clone(), RoleAction::View)).collect();
            let allowed = may_do_all(&ctx, here, &asked).await?;
            for (i, m) in modules.iter().enumerate() {
                rights.insert(m.clone(), if allowed.get(i).copied().unwrap_or(false) { BTreeSet::from([here.sub_account_id.clone()]) } else { BTreeSet::new() });
            }
        }
    }
    reader.access = Arc::new(ListAccess { inner: ContextAccess { ctx: ctx.clone() }, ctx: ctx.clone(), rights: Mutex::new(rights) });
    let language = reader.language(&places).await?;
    for def in built_ins {
        if places.is_empty() || !views_metric(&reader, def, &places, None).await? {
            continue;
        }
        out.push(info_of(language, def, Value::Null));
    }
    if let (Some(sub), false) = (&ctx.tenant.sub_account_id, member) {
        if module.is_none_or(|m| m == MODULE) {
            let place = Place::new(sub.clone(), ctx.tenant.account_id.clone());
            let custom = custom_catalog(&reader, &place).await?;
            let catalog: IndexMap<String, _> = custom.iter().map(|(def, _)| (def.key.clone(), def.clone())).collect();
            for (def, row) in &custom {
                if !views_metric(&reader, def, std::slice::from_ref(&place), Some(&catalog)).await? {
                    continue;
                }
                out.push(info_of(language, def, custom_out(row)));
            }
        }
    }
    Ok(json!({ "metrics": out }))
}

async fn records(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = require_sub_account(&ctx)?;
    let reader = reader_of(&ctx, deps.registry(), Some(deps.rollups.clone()), None)?;
    let mut period = input.get("period").cloned();
    let mut filter = input.get("filter").filter(|f| !f.is_null()).cloned();
    let mut day = str_in(&input, "dateBy");
    let metric: String;
    let dashboard_id = str_in(&input, "dashboardId");
    let widget_id = str_in(&input, "widgetId");
    if dashboard_id.is_some() || widget_id.is_some() {
        let (Some(dashboard_id), Some(widget_id)) = (dashboard_id, widget_id) else { return Err(invalid("widgetId", "Give both the dashboard and its widget.").into()) };
        let (stored, _) = accessible_dashboard(&ctx, &place, &dashboard_id, false).await?;
        let widgets: Vec<Value> = stored.state.get("widgets").and_then(Value::as_array).cloned().unwrap_or_default();
        let Some(widget) = widgets.iter().find(|w| str_of(w, "id") == Some(widget_id.as_str())) else { return Err(not_found().into()) };
        let kind = str_of(widget, "type").unwrap_or("");
        let Some(widget_metric) = str_of(widget, "metric").filter(|m| !m.is_empty() && !["heading", "text", "image", "embed"].contains(&kind)) else {
            return Err(invalid("widgetId", "This widget shows no figure, so no Records are behind it.").into());
        };
        let figure = figure_for(&reader, &place, widget, &Default::default()).await?;
        if figure.get("state").and_then(Value::as_str) != Some("ok") {
            return Err(invalid("widgetId", figure.get("problem").and_then(Value::as_str).unwrap_or("This widget shows no figure now.")).into());
        }
        metric = widget_metric.to_owned();
        period = period.or_else(|| widget.get("period").filter(|p| !p.is_null()).cloned()).or_else(|| Some(default_period()));
        filter = filter_for(&reader, &place, widget, None).await?;
        let (def, _) = resolve_metric(&reader, &place, &metric, "metric").await?;
        day = counted_by(&def, widget);
    } else {
        let Some(m) = str_in(&input, "metric").filter(|m| !m.is_empty()) else { return Err(invalid("metric", "Give a dashboard widget, or a Metric and its period.").into()) };
        metric = m;
    }
    let (def, _) = resolve_metric(&reader, &place, &metric, "metric").await?;
    let offset = input.get("cursor").and_then(Value::as_str).map_or(0.0, madops_base::shared::js::number);
    let offset = if offset.is_nan() { 0.0 } else { offset };
    let limit = input.get("limit").and_then(Value::as_f64).unwrap_or(100.0);
    let ask = Ask {
        metric: metric.clone(),
        period: period.unwrap_or_else(default_period),
        time_zone: str_in(&input, "timeZone"),
        filter,
        date_by: day,
        places: vec![place.clone()],
        ..Ask::default()
    };
    let key = input.get("key").and_then(Value::as_object).cloned();
    let found = records_behind(&reader, &def, &ask, key.as_ref(), Page { offset: offset.max(0.0) as usize, limit: limit as usize }).await?;
    let count = found.get("count").and_then(Value::as_f64).unwrap_or(0.0);
    let next = offset + limit;
    Ok(json!({
        "records": found.get("records").cloned().unwrap_or(json!([])),
        "count": found.get("count").cloned().unwrap_or(json!(0)),
        "cursor": if next < count { Value::String(madops_base::json::js_number(next)) } else { Value::Null },
    }))
}

fn values_of(input: &Value) -> CustomRow {
    let kind = str_in(input, "kind").unwrap_or_default();
    let formula = kind == "formula";
    CustomRow {
        id: String::new(),
        name: str_in(input, "name").unwrap_or_default(),
        over: if formula { None } else { Some(str_in(input, "over").unwrap_or_else(|| "contact".into())) },
        field: if kind == "sum" { str_in(input, "field") } else { None },
        filter: if formula { None } else { input.get("filter").filter(|f| !f.is_null()).cloned() },
        date_by: if formula { None } else { Some(str_in(input, "dateBy").unwrap_or_else(|| ADDED.into())) },
        formula: if formula { input.get("formula").filter(|f| !f.is_null()).cloned() } else { None },
        kind,
        version: 1,
        deleted_at: None,
    }
}

async fn create(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = require_sub_account(&ctx)?;
    let mut row = values_of(&input);
    if row.kind == "formula" {
        check_formula(&ctx, &deps, &place, row.formula.as_ref(), None).await?;
    } else {
        check_over(&ctx, &place, &row).await?;
    }
    row.id = new_id();
    let stored = insert(db_of(&ctx)?, &METRIC, &place.account_id, Some(&place.sub_account_id), &row.id, &state_of(&row)).await?;
    log_line(&ctx, &METRIC, &row.id, None, (&stored.state, 1), None);
    Ok(custom_out(&row))
}

async fn update_tool(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = require_sub_account(&ctx)?;
    let db = db_of(&ctx)?;
    let row = visible_custom(&ctx, &place, &str_in(&input, "id").unwrap_or_default()).await?;
    let Some(stored) = load(db, &METRIC, &place.account_id, &row.id, true).await? else { return Err(not_found().into()) };
    if let Some(seen) = input.get("version").and_then(Value::as_i64) {
        if seen != stored.version {
            return Err(invalid(
                "version",
                format!("{} was changed since version {seen}: it is now version {}, named \"{}\". Read it again and save your change on top.", row.name, stored.version, row.name),
            )
            .into());
        }
    }
    let formula = row.kind == "formula";
    let next = CustomRow {
        name: str_in(&input, "name").unwrap_or_else(|| row.name.clone()),
        field: if row.kind == "sum" { str_in(&input, "field").or_else(|| row.field.clone()) } else { None },
        filter: if formula {
            None
        } else {
            match input.get("filter") {
                None => row.filter.clone(),
                Some(Value::Null) => None,
                Some(f) => Some(f.clone()),
            }
        },
        date_by: if formula { None } else { str_in(&input, "dateBy").or_else(|| row.date_by.clone()) },
        formula: if formula { input.get("formula").cloned().or_else(|| row.formula.clone()) } else { None },
        ..row.clone()
    };
    if input.get("formula").is_some() && !formula {
        return Err(invalid("formula", format!("{} is a {}, not a formula.", row.name, row.kind)).into());
    }
    if formula {
        check_formula(&ctx, &deps, &place, next.formula.as_ref(), Some(&row.id)).await?;
    } else {
        check_over(&ctx, &place, &next).await?;
    }
    let version = update(&ctx, db, &METRIC, &stored, &state_of(&next)).await?;
    match version {
        None => Ok(kept(&ctx, custom_out(&CustomRow { version: stored.version, deleted_at: None, ..next }))),
        Some(version) => Ok(custom_out(&CustomRow { version, deleted_at: None, ..next })),
    }
}

async fn remove(_deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = require_sub_account(&ctx)?;
    let db = db_of(&ctx)?;
    let row = visible_custom(&ctx, &place, &str_in(&input, "id").unwrap_or_default()).await?;
    let Some(stored) = load(db, &METRIC, &place.account_id, &row.id, true).await? else { return Err(not_found().into()) };
    let deleted_at = iso_ms(database_now(db).await?);
    let mut next = State::new();
    next.insert("deletedAt".into(), json!(deleted_at));
    let version = update(&ctx, db, &METRIC, &stored, &next).await?;
    Ok(custom_out(&CustomRow { version: version.unwrap_or(stored.version), deleted_at: Some(deleted_at), ..row }))
}

fn text_or_null(v: Option<&Value>) -> Value {
    match v {
        Some(Value::String(s)) if !s.is_empty() => Value::String(s.clone()),
        _ => Value::Null,
    }
}

fn utm_of(d: &Value) -> Value {
    json!({
        "source": text_or_null(d.get("utmSource")),
        "medium": text_or_null(d.get("utmMedium")),
        "campaign": text_or_null(d.get("utmCampaign")),
        "term": text_or_null(d.get("utmTerm")),
        "content": text_or_null(d.get("utmContent")),
    })
}

async fn attribution(_deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = require_sub_account(&ctx)?;
    let contact_id = str_in(&input, "contactId").unwrap_or_default();
    let got = ctx.tools().call("contacts.get", json!({ "id": contact_id })).await?;
    let contact = match got {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(e) if matches!(e.code, ErrorCode::NotFound | ErrorCode::Forbidden) => return Err(not_found().into()),
        CallResult::Err(e) => return Err(Error::Tool(e)),
    };
    let arrival = ctx.tools().call("contacts.arrival.get", json!({ "id": contact_id })).await?.into_result()?;
    let from = arrival["attribution"].clone();
    let source = contact.get("source").and_then(Value::as_str).or(from["via"].as_str()).unwrap_or("unknown").to_owned();
    let at = contact.get("createdAt").and_then(Value::as_str).map_or_else(|| iso_ms(ctx.now()), str::to_owned);
    let blank = json!({ "page": null, "referrer": null, "utm": utm_of(&Value::Null), "clickId": null, "clickKind": null, "throughId": null });
    let mut base = blank.clone();
    base["at"] = json!(at);
    base["source"] = json!(source);
    for key in ["via", "page", "referrer", "clickId", "clickKind", "throughId"] {
        base[key] = text_or_null(from.get(key));
    }
    for key in ["source", "medium", "campaign", "term", "content"] {
        base["utm"][key] = text_or_null(from.get(key));
    }
    let facts = rows(db_of(&ctx)?, &CONTACT_TOUCHES_SQL, &[text(&place.sub_account_id), text(&place.account_id), text(&contact_id)]).await?;
    let touch_of = |f: &madops_base::db::Row| -> Value {
        let mut t = blank.as_object().cloned().unwrap_or_default();
        let dims = f.value("dims");
        t.insert("at".into(), json!(f.string("at")));
        t.insert("source".into(), json!(f.str("source")));
        match f.string("metric").as_str() {
            "call" => {
                t.insert("via".into(), json!("call"));
            }
            "visit-touch" => {
                t.insert("via".into(), json!("visit"));
                t.insert("page".into(), text_or_null(dims.get("page")));
                t.insert("utm".into(), utm_of(&dims));
            }
            _ => {
                let click_kind = dims.get("clickKind").and_then(Value::as_str).filter(|k| !k.is_empty());
                t.insert("via".into(), json!("form"));
                t.insert("page".into(), text_or_null(dims.get("page")));
                t.insert("utm".into(), utm_of(&dims));
                t.insert("clickId".into(), text_or_null(dims.get("clickId")));
                t.insert("clickKind".into(), click_kind.filter(|k| CLICK_KINDS.contains(k)).map_or(Value::Null, |k| json!(k)));
                t.insert("throughId".into(), text_or_null(dims.get("formId")));
            }
        }
        Value::Object(t)
    };
    let making = facts.iter().find(|f| f.bool("making") == Some(true));
    let first = making.map(|m| {
        let mut t = touch_of(m).as_object().cloned().unwrap_or_default();
        t.insert("at".into(), json!(at));
        let own = text_or_null(m.value("dims").get("source"));
        t.insert("source".into(), if own.is_null() { json!(source) } else { own });
        Value::Object(t)
    });
    let mut touches: Vec<Value> = vec![first.unwrap_or_else(|| base.clone())];
    touches.extend(facts.iter().filter(|f| f.bool("making") != Some(true)).map(touch_of));
    let when = |t: &Value| t.get("at").and_then(Value::as_str).and_then(date_parse);
    touches.sort_by(|a, b| match (when(a), when(b)) {
        (Some(x), Some(y)) => x.cmp(&y),
        _ => std::cmp::Ordering::Equal,
    });
    Ok(json!({
        "contactId": contact_id,
        "first": touches.first().cloned().unwrap_or_else(|| base.clone()),
        "latest": touches.last().cloned().unwrap_or_else(|| base.clone()),
        "touches": touches,
    }))
}

fn principals_and_member() -> Vec<PrincipalKind> {
    let mut out = PRINCIPALS.to_vec();
    out.push(PrincipalKind::Member);
    out
}

fn custom_values() -> Vec<(&'static str, Schema)> {
    vec![
        ("name", z::string().trim().min(1).max(200)),
        ("kind", z::enumeration(&["count", "sum", "formula"])),
        ("over", z::string().optional()),
        ("field", z::string().optional()),
        ("filter", FILTER.clone().optional()),
        ("dateBy", date_by()),
        ("formula", formula().optional()),
    ]
}

fn date_by() -> Schema {
    z::string().optional().describe("Which date of a Record decides the day, week or month it counts in: createdAt, the day it was added, when absent; or the key of a date field of those Records. Records may be typed in days later, so give their own date where they have one (the day something was thrown away, bought or done), and tell the User which date the Metric counts by.")
}

pub fn tools(deps: &Arc<Deps>) -> Vec<Tool> {
    let view = Permission { module: MODULE, action: RoleAction::View };
    let manage = Permission { module: MODULE, action: RoleAction::ManageSettings };
    let codes: Vec<&str> = ERROR_STATUS.iter().map(|(code, _)| code.as_str()).collect();
    let mut many_fields: Vec<(&'static str, Schema)> = query_fields().into_iter().filter(|(k, _)| *k != "metric").collect();
    many_fields.push((
        "metrics",
        z::preprocess(
            |v, _| match v {
                Some(Value::String(s)) => Some(Value::Array(vec![Value::String(s)])),
                other => other,
            },
            z::array(metric_key()).min(1).max(12),
        ),
    ));
    vec![
        record_tool(Tool {
            name: "metrics.query",
            title: "Read a Metric",
            description: "A Metric's figure for a period: a preset in the time zone (the Sub-account's unless given; this year runs to its end, the last 12 months are today and the 12 months before it) or a custom range of instants, honoured to the millisecond. Optionally compared with the period of the same length before it (previous-period) or the same days and times a year earlier (previous-year), money in the same currency only (previous is null when this period's money is in more than one), breakdowns and filters the Metric allows, a series by day, week or month, the date to count by, and first or latest source. Figures follow your Role: only Records you may see count, and hidden fields are unknown. Account-level callers may sum chosen Sub-accounts (clientIds), or break the figure down by clientId. A Member in their portal reads only figures about themselves (the facts whose Contact is theirs, such as an affiliate's own clicks and commissions), never a figure of the Sub-account's Records.",
            input: z::object(query_fields()),
            output: metric_result(),
            scope: madops_base::tool::ToolScope::Either,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: view,
            principals: principals_and_member(),
            snapshot: true,
            examples: vec![
                json!({ "metric": "contacts.new", "period": { "preset": "last-week" } }),
                json!({ "metric": "contacts.new", "period": { "preset": "this-month" }, "breakdowns": ["source"], "compare": "previous-period" }),
                json!({ "metric": "calls.count", "period": { "preset": "yesterday" }, "breakdowns": ["status"] }),
                json!({ "metric": "opportunities.won-revenue", "period": { "preset": "this-year" }, "interval": "month", "compare": "previous-year" }),
            ],
            handler: using(deps, query),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: QUERY_MANY,
            title: "Read several Metrics for one period",
            description: "Reads up to twelve Metrics using the same period, filters and comparison. Each figure or refusal is returned in the order requested.",
            input: z::object(many_fields),
            output: z::object([(
                "figures",
                z::array(z::discriminated_union(
                    "ok",
                    vec![
                        z::object([("ok", z::literal(json!(true))), ("data", metric_result())]),
                        z::object([
                            ("ok", z::literal(json!(false))),
                            (
                                "error",
                                z::object([
                                    ("code", z::enumeration(&codes)),
                                    ("message", z::string()),
                                    ("fields", z::array(z::object([("path", z::string()), ("message", z::string())])).optional()),
                                ]),
                            ),
                        ]),
                    ],
                )),
            )]),
            scope: madops_base::tool::ToolScope::Either,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: view,
            principals: principals_and_member(),
            calls: Some(madops_base::tool::Calls::Only(vec!["metrics.query"])),
            snapshot: true,
            examples: vec![json!({ "metrics": ["workflows.count", "workflows.published"], "period": { "preset": "last-week" } })],
            handler: using(deps, query_many),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "metrics.list",
            title: "List the Metrics",
            description: "Every Metric you may read: those each module registers and this Sub-account's custom Metrics, with the breakdowns, filters and dates each allows. A custom Metric over a field your Role hides, or over Records your Role may not view, is left out. A Member sees only the Metrics of facts, which count about them alone.",
            input: z::object([("module", z::string().optional())]),
            output: z::object([("metrics", z::array(metric_info().extend([("custom", custom_metric().nullable())])))]),
            scope: madops_base::tool::ToolScope::Either,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: view,
            principals: principals_and_member(),
            examples: vec![json!({}), json!({ "module": "reporting" })],
            handler: using(deps, list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "metrics.records",
            title: "List the Records behind a figure",
            description: "Lists the Records you may see behind a dashboard widget or a Metric over a period and filter, optionally one row of a breakdown. Site and funnel totals include anonymous visits and other visitors whose Contacts you may not open.",
            input: z::object([
                ("dashboardId", ID.clone().optional()),
                ("widgetId", ID.clone().optional()),
                ("metric", metric_key().optional()),
                ("dateBy", z::string().optional()),
                ("period", json_param(period()).optional()),
                ("filter", json_param(FILTER.clone()).optional()),
                ("key", json_param(z::record(z::string(), z::string().nullable())).optional()),
                ("timeZone", known_time_zone().optional()),
                ("cursor", z::string().optional()),
                ("limit", z::coerce_number().int().min(1).max(500).optional()),
            ]),
            output: z::object([
                ("records", z::array(z::object([("kind", z::string()), ("id", ID.clone()), ("name", z::string())]))),
                ("count", z::number().int()),
                ("cursor", z::string().nullable()),
            ]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: view,
            examples: vec![json!({ "metric": "contacts.new", "period": { "preset": "last-week" } })],
            handler: using(deps, records),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "metrics.custom.create",
            title: "Define a custom Metric",
            description: "A Metric of your own: a count or a sum of a number or money field over a kind of Record, with a filter, by the day each was added or by a date field of theirs (dateBy); or a formula over two Metrics (ratio, sum, difference, product). Its key is custom:<id>, and its figures are rebuilt for every past day whenever it changes.",
            input: z::object(custom_values()),
            output: custom_metric(),
            tables: vec![METRIC.table],
            action_class: ActionClass::Reversible,
            permission: manage,
            copy: configuration(),
            examples: vec![
                json!({ "name": "VIP Contacts", "kind": "count", "over": "contact", "filter": { "field": "tags", "op": "is", "value": "vip" } }),
                json!({ "name": "Close rate", "kind": "formula", "formula": { "op": "ratio", "metrics": ["opportunities.won-revenue", "contacts.new"] } }),
            ],
            handler: using(deps, create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "metrics.custom.update",
            title: "Change a custom Metric",
            description: "Changes a custom Metric's name, summed field, filter, date or formula. Give the version you saw to refuse the save when someone saved a newer one. Its figures are rebuilt for every past day.",
            input: z::object([
                ("id", ID.clone()),
                ("version", z::number().int().optional()),
                ("name", z::string().trim().min(1).max(200).optional()),
                ("field", z::string().optional()),
                ("filter", FILTER.clone().nullable().optional()),
                ("dateBy", date_by()),
                ("formula", formula().optional()),
            ]),
            output: custom_metric(),
            tables: vec![METRIC.table],
            action_class: ActionClass::Reversible,
            permission: manage,
            copy: configuration(),
            examples: vec![json!({ "id": EXAMPLE_ID, "name": "VIP Contacts" })],
            handler: using(deps, update_tool),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "metrics.custom.delete",
            title: "Delete a custom Metric",
            description: "Deletes a custom Metric. Dashboard widgets, report sections and formulas that use it then say the Metric is missing instead of showing a figure, until it is restored.",
            input: z::object([("id", ID.clone())]),
            output: custom_metric(),
            tables: vec![METRIC.table],
            action_class: ActionClass::Reversible,
            takes_away: TakesAway::Yes,
            permission: manage,
            copy: configuration(),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: using(deps, remove),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "attribution.get",
            title: "Read a Contact's sources",
            description: "Where a Contact came from: the first and latest touch, and every touch in order, each with its source in words, the way it came (a visit, a form, an appointment, a call, a chat, a message, a payment, by hand, the API or an import; null when it isn't known), the page, referrer, UTM values and the ad click id with its kind (gclid, fbclid, msclkid or ttclid). A Contact's source field is its first touch; each form it submitted (with its page, the ad click its visitor landed with and the campaign its address named: the UTM values as given and utm_source as its source), each visit it made from an address naming a campaign, and each call it made to a number serving a call tracking source is a touch after it, and the submission that made it is its first. Campaigns count only where the visitor may be tracked.",
            input: z::object([("contactId", ID.clone())]),
            output: z::object([("contactId", ID.clone()), ("first", touch().nullable()), ("latest", touch().nullable()), ("touches", z::array(touch()))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: view,
            examples: vec![json!({ "contactId": EXAMPLE_ID })],
            handler: using(deps, attribution),
            ..Tool::default()
        }),
    ]
}
