// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::collate::locale_compare;
use madops_base::context::{CallResult, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode};
use madops_base::js::date_parse;
use madops_base::json::{iso_ms, js_cmp, num, same_value};
use madops_base::record::csv::to_csv;
use madops_base::record::schemas::{ID, list_param};
use madops_base::record::state::{RecordUndoTarget, Restored};
use madops_base::record::{EXAMPLE_ID, Place, changed, db_of, invalid, not_found, one, place_of, record_tool, rows};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z::{self, Schema};
use madops_base::{Module, params};
use serde_json::{Map, Value, json};

use crate::deps::now_iso;
use crate::format::{Problem, site_of};
use crate::save::refuse;
use crate::store::{LoadOptions, MODULE, require_project, version_of};
use crate::tools::chat_widgets::widget_channel_of;
use crate::tools::tracking::own_networks;
use crate::visitors::place::valid_network;
use madops_base::ids::unique_of as unique;

const WIDGET_STATS: &str = "live-chat.widgets.stats";
const WIDGET_FIGURES: [&str; 9] = ["opens", "chats", "withDetails", "replied", "medianFirstReplySeconds", "byPerson", "byAgent", "ratedUp", "ratedDown"];
const WIDGET_BREAKDOWNS: [&str; 3] = ["day", "website", "answeredBy"];

pub const ANALYTICS_SETTINGS_KIND: &str = "sites-analytics-settings";

pub const BREAKDOWNS: [&str; 12] = ["source", "campaign", "device", "browser", "country", "region", "city", "page", "version", "day", "website", "answeredBy"];

fn column(breakdown: &str) -> &'static str {
    match breakdown {
        "source" => "v.source",
        "campaign" => "v.campaign",
        "device" => "v.device",
        "browser" => "v.browser",
        "country" => "v.country",
        "region" => "v.region",
        "city" => "v.city",
        "page" => "v.path",
        "version" => "v.version",
        "day" => "to_char(v.at AT TIME ZONE coalesce((SELECT c.time_zone FROM client_settings c WHERE c.sub_account_id = $1), 'UTC'), 'YYYY-MM-DD')",
        _ => "v.host",
    }
}

const VALUES: &str = "count(DISTINCT v.visit_id)::int AS visits,
  count(*) FILTER (WHERE v.kind = 'page-view')::int AS views,
  count(DISTINCT coalesce(v.visitor_hash, v.visit_id::text))::int AS unique_visitors,
  count(DISTINCT v.visit_id) FILTER (WHERE v.at <= ((
    SELECT jsonb_object_agg(s.source->'visit'->>'id', s.source->'visit'->'at' ORDER BY s.source->'visit'->>'at') FROM sites_submissions s
     WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.status = 'finished' AND s.deleted_at IS NULL
      AND (s.source->'visit'->>'at')::timestamptz >= $4::timestamptz AND (s.source->'visit'->>'at')::timestamptz < $5::timestamptz)->>v.visit_id::text)::timestamptz OR EXISTS (
    SELECT 1 FROM sites_submissions s WHERE s.sub_account_id = v.sub_account_id AND s.account_id = v.account_id AND v.visitor_hash IS NOT NULL
      AND s.device_hash = v.visitor_hash AND s.status = 'finished' AND s.deleted_at IS NULL AND s.created_at >= v.at AND s.created_at < $5::timestamptz))::int AS conversions,
  coalesce(round(avg(v.seconds_on_page)), 0)::int AS avg_seconds";

fn values_of(row: Option<&madops_base::db::Row>) -> Value {
    let n = |col: &str| row.and_then(|r| r.i64(col)).unwrap_or(0);
    json!({ "visits": n("visits"), "views": n("views"), "uniqueVisitors": n("unique_visitors"), "conversions": n("conversions"), "avgSecondsOnPage": n("avg_seconds") })
}

async fn call(ctx: &Ctx, name: &str, input: Value) -> Result<Result<Value, madops_base::error::ToolError>, Error> {
    Ok(match ctx.tools().call(name, input).await? {
        CallResult::Ok { data, .. } => Ok(data),
        CallResult::Err(error) => Err(error),
    })
}

async fn widget_figures(ctx: &Ctx, place: &Place, widget_id: &str, from: &str, to: &str, asked: &[String], csv: bool) -> Result<Value, Error> {
    let by = unique(asked);
    if let Some(other) = by.iter().find(|b| !WIDGET_BREAKDOWNS.contains(&b.as_str())) {
        return Err(invalid("by", format!("A chat widget's figures break down by day, website or answeredBy, not by {other}.")).into());
    }
    if by.len() > 1 {
        return Err(invalid("by", "A chat widget's figures break down one way at a time: day, website or answeredBy.").into());
    }
    let Some(channel_account_id) = widget_channel_of(db_of(ctx)?, place, widget_id).await? else { return Err(not_found().into()) };
    let breakdown = by.first().map(String::as_str);
    let mut ask = json!({ "channelAccountId": channel_account_id, "from": from, "to": to });
    if let Some(b @ ("day" | "website")) = breakdown {
        ask["by"] = json!(b);
    }
    let stats = match call(ctx, WIDGET_STATS, ask).await? {
        Ok(stats) => stats,
        Err(error) if error.code == ErrorCode::NotFound => return Err(not_found().into()),
        Err(error) => return Err(error.into()),
    };
    let totals = stats.get("totals").and_then(Value::as_object).cloned().unwrap_or_default();
    let total = |name: &str| totals.get(name).cloned();
    let out: Vec<Value> = match breakdown {
        None => vec![],
        Some("answeredBy") => {
            let replied = |v: Option<Value>| {
                let mut values = Map::new();
                if let Some(v) = v {
                    values.insert("replied".into(), v);
                }
                Value::Object(values)
            };
            vec![
                json!({ "key": { "answeredBy": "person" }, "values": replied(total("byPerson")) }),
                json!({ "key": { "answeredBy": "agent" }, "values": replied(total("byAgent")) }),
            ]
        }
        Some(b) => stats
            .get("rows")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .map(|r| {
                let mut key = Map::new();
                key.insert(b.into(), r.get("key").cloned().unwrap_or(Value::Null));
                json!({ "key": key, "values": r.get("values").cloned().unwrap_or_else(|| json!({})) })
            })
            .collect(),
    };
    let columns: Vec<&str> = if breakdown == Some("answeredBy") { vec!["replied"] } else { WIDGET_FIGURES.to_vec() };
    let csv = if csv {
        let table: Vec<Value> = if breakdown.is_none() { vec![json!({ "key": {}, "values": totals })] } else { out.clone() };
        let mut lines: Vec<Vec<Value>> = Vec::new();
        let mut head: Vec<Value> = breakdown.map(|b| json!(b)).into_iter().collect();
        head.extend(columns.iter().map(|c| json!(c)));
        lines.push(head);
        for r in &table {
            let mut line: Vec<Value> = Vec::new();
            if let Some(b) = breakdown {
                line.push(r["key"].get(b).filter(|v| !v.is_null()).cloned().unwrap_or_else(|| json!("")));
            }
            line.extend(columns.iter().map(|c| r["values"].get(*c).filter(|v| !v.is_null()).cloned().unwrap_or_else(|| json!(0))));
            lines.push(line);
        }
        json!(to_csv(&lines))
    } else {
        Value::Null
    };
    Ok(json!({ "totals": totals, "rows": out, "csv": csv }))
}

pub struct SettingsTarget;

#[async_trait]
impl RecordUndoTarget for SettingsTarget {
    async fn lock_version(&self, db: &Db, place: &Place, _record_id: &str) -> Result<Option<i64>, Error> {
        let row = one(db, "SELECT version::text AS version FROM sites_analytics_settings WHERE sub_account_id = $1 AND account_id = $2 FOR UPDATE", params![&place.sub_account_id, &place.account_id]).await?;
        Ok(row.and_then(|r| r.i64("version")))
    }

    async fn restore(&self, db: &Db, place: &Place, _record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let networks: Vec<String> = state.get("ownNetworks").and_then(Value::as_array).map_or(&[][..], Vec::as_slice).iter().filter_map(Value::as_str).map(str::to_owned).collect();
        let saved = one(
            db,
            "UPDATE sites_analytics_settings SET own_networks = $3, version = version + 1, updated_at = now() WHERE sub_account_id = $1 AND account_id = $2 RETURNING version::text AS version",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(networks)],
        )
        .await?;
        Ok(Restored { version: saved.and_then(|r| r.i64("version")).unwrap_or(0), ..Restored::default() })
    }
}

pub fn analytics_undo_targets() -> Vec<(&'static str, Arc<dyn RecordUndoTarget>)> {
    vec![(ANALYTICS_SETTINGS_KIND, Arc::new(SettingsTarget))]
}

pub fn period(input: &Value) -> Result<(String, String), Error> {
    let from = input.get("from").and_then(Value::as_str).unwrap_or("");
    let to = input.get("to").and_then(Value::as_str).unwrap_or("");
    let (start, end) = (date_parse(from), date_parse(to));
    if let (Some(start), Some(end)) = (start, end)
        && end < start
    {
        return Err(refuse(&[Problem::new("to", "The date range is not valid: it ends before it starts.")]));
    }
    Ok((iso_ms(start.unwrap_or(0)), iso_ms(end.unwrap_or(0))))
}

const METRICS_QUERY: &str = "metrics.query";
const COUNTS: [(&str, &str); 5] = [("sites.page-views", "views"), ("sites.unique-visitors", "uniqueViews"), ("sites.opt-ins", "optIns"), ("sites.orders", "orders"), ("sites.items-sold", "quantity")];

#[derive(Clone, Default)]
struct Counted {
    page_id: String,
    version: Option<String>,
    views: f64,
    unique_views: f64,
    opt_ins: f64,
    orders: f64,
    quantity: f64,
    sales: Vec<(f64, String)>,
}

impl Counted {
    fn set(&mut self, field: &str, value: f64) {
        match field {
            "views" => self.views = value,
            "uniqueViews" => self.unique_views = value,
            "optIns" => self.opt_ins = value,
            "orders" => self.orders = value,
            _ => self.quantity = value,
        }
    }
}

fn amount() -> Schema {
    z::object([("amountMicros", z::number().int()), ("currency", z::string())])
}

fn figures() -> Schema {
    z::object([
        ("views", z::number().int()),
        ("uniqueViews", z::number().int()),
        ("optIns", z::number().int()),
        ("optInRate", z::number().nullable()),
        ("orders", z::number().int()),
        ("salesRate", z::number().nullable()),
        ("quantity", z::number().int()),
        ("sales", z::array(amount())),
        ("averageCart", z::array(amount())),
        ("earningsPerView", z::array(amount())),
        ("earningsPerUniqueView", z::array(amount())),
    ])
}

fn step_figures() -> Schema {
    figures().extend([
        ("pageId", z::string()),
        ("name", z::string().nullable()),
        ("path", z::string().nullable()),
        ("removed", z::boolean()),
        ("versions", z::array(figures().extend([("version", z::string())]))),
    ])
}

fn add_money(a: &[(f64, String)], b: &[(f64, String)]) -> Vec<(f64, String)> {
    let mut out: Vec<(f64, String)> = Vec::new();
    for (micros, currency) in a.iter().chain(b) {
        match out.iter_mut().find(|(_, c)| c == currency) {
            Some(slot) => slot.0 += micros,
            None => out.push((*micros, currency.clone())),
        }
    }
    out.sort_by(|x, y| locale_compare(&x.1, &y.1));
    out
}

fn money(list: &[(f64, String)]) -> Value {
    Value::Array(list.iter().map(|(micros, currency)| json!({ "amountMicros": num(*micros), "currency": currency })).collect())
}

fn figures_of(c: &Counted) -> Map<String, Value> {
    let rate = |n: f64| if c.unique_views > 0.0 { num(n / c.unique_views) } else { Value::Null };
    let each = |n: f64| {
        if n > 0.0 { Value::Array(c.sales.iter().map(|(micros, currency)| json!({ "amountMicros": num((micros / n + 0.5).floor()), "currency": currency })).collect()) } else { json!([]) }
    };
    let mut out = Map::new();
    out.insert("views".into(), num(c.views));
    out.insert("uniqueViews".into(), num(c.unique_views));
    out.insert("optIns".into(), num(c.opt_ins));
    out.insert("optInRate".into(), rate(c.opt_ins));
    out.insert("orders".into(), num(c.orders));
    out.insert("salesRate".into(), rate(c.orders));
    out.insert("quantity".into(), num(c.quantity));
    out.insert("sales".into(), money(&c.sales));
    out.insert("averageCart".into(), each(c.orders));
    out.insert("earningsPerView".into(), each(c.views));
    out.insert("earningsPerUniqueView".into(), each(c.unique_views));
    out
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().map_or(&[][..], Vec::as_slice).iter().filter_map(Value::as_str).map(str::to_owned).collect()
}

async fn query(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let (from, to) = period(&input)?;
    let asked = strings(input.get("by").unwrap_or(&Value::Null));
    let csv = input.get("format").and_then(Value::as_str) == Some("csv");
    if let Some(widget_id) = input.get("widgetId").and_then(Value::as_str) {
        return widget_figures(&ctx, &place, widget_id, &from, &to, &asked, csv).await;
    }
    let Some(project_id) = input.get("projectId").and_then(Value::as_str) else {
        return Err(invalid("projectId", "Name the project (projectId) whose figures to read.").into());
    };
    let project = require_project(db, &place, project_id, &now_iso(&ctx), LoadOptions::default()).await?;
    let by: Vec<String> = unique(&asked).into_iter().filter(|b| b != "answeredBy").collect();
    let filter = "v.sub_account_id = $1 AND v.account_id = $2 AND v.project_id = $3 AND v.at >= $4::timestamptz AND v.at < $5::timestamptz AND ($6::text IS NULL OR v.page_id = $6)";
    let page = input.get("pageId").and_then(Value::as_str).map_or(Param::Null, Param::from);
    let params = [Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(project.id.as_str()), Param::from(from.as_str()), Param::from(to.as_str()), page];
    let totals = one(db, &format!("SELECT {VALUES} FROM sites_visits v WHERE {filter}"), &params).await?;
    let grouped = if by.is_empty() {
        vec![]
    } else {
        let keys: Vec<String> = by.iter().enumerate().map(|(i, b)| format!("{} AS k{i}", column(b))).collect();
        let positions: Vec<String> = (1..=by.len()).map(|i| i.to_string()).collect();
        rows(db, &format!("SELECT {}, {VALUES} FROM sites_visits v WHERE {filter} GROUP BY {} ORDER BY visits DESC, views DESC, {} LIMIT 1000", keys.join(", "), positions.join(", "), positions.join(", ")), &params).await?
    };
    let out: Vec<Value> = grouped
        .iter()
        .map(|r| {
            let mut key = Map::new();
            for (i, b) in by.iter().enumerate() {
                key.insert(b.clone(), r.value(&format!("k{i}")));
            }
            json!({ "key": key, "values": values_of(Some(r)) })
        })
        .collect();
    let totals = values_of(totals.as_ref());
    let csv = if csv {
        let mut lines: Vec<Vec<Value>> = Vec::new();
        let mut head: Vec<Value> = by.iter().map(|b| json!(b)).collect();
        head.extend(["visits", "views", "uniqueVisitors", "conversions", "avgSecondsOnPage"].map(|c| json!(c)));
        lines.push(head);
        let table = if by.is_empty() { vec![json!({ "key": {}, "values": totals })] } else { out.clone() };
        for r in &table {
            let mut line: Vec<Value> = by.iter().map(|b| r["key"].get(b).filter(|v| !v.is_null()).cloned().unwrap_or_else(|| json!(""))).collect();
            line.extend(["visits", "views", "uniqueVisitors", "conversions", "avgSecondsOnPage"].map(|c| r["values"][c].clone()));
            lines.push(line);
        }
        json!(to_csv(&lines))
    } else {
        Value::Null
    };
    Ok(json!({ "totals": totals, "rows": out, "csv": csv }))
}

async fn settings_get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    Ok(json!({ "ownNetworks": own_networks(db_of(&ctx)?, &place_of(&ctx.tenant)?).await? }))
}

async fn settings_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let given = strings(&input["ownNetworks"]);
    let problems: Vec<Problem> = given
        .iter()
        .enumerate()
        .filter(|(_, n)| !valid_network(n))
        .map(|(i, n)| Problem::new(format!("ownNetworks.{i}"), format!("{n} is not an address or CIDR range, such as 203.0.113.0/24.")))
        .collect();
    if !problems.is_empty() {
        return Err(refuse(&problems));
    }
    let lowered: Vec<String> = given.iter().map(|n| madops_base::shared::js::to_lower(madops_base::shared::js::trim(n))).collect();
    let networks = unique(&lowered);
    let before = one(db, "SELECT own_networks, version::text AS version FROM sites_analytics_settings WHERE sub_account_id = $1 AND account_id = $2 FOR UPDATE", params![&place.sub_account_id, &place.account_id]).await?;
    let before_networks = before.as_ref().map_or_else(|| json!([]), |r| r.value("own_networks"));
    if same_value(&before_networks, &json!(networks)) {
        return Ok(kept(&ctx, json!({ "ownNetworks": networks })));
    }
    let saved = one(
        db,
        "INSERT INTO sites_analytics_settings (sub_account_id, account_id, own_networks) VALUES ($1, $2, $3)
         ON CONFLICT (sub_account_id, account_id) DO UPDATE SET own_networks = EXCLUDED.own_networks, version = sites_analytics_settings.version + 1, updated_at = now()
         RETURNING version::text AS version",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(&networks)],
    )
    .await?;
    let after = json!({ "ownNetworks": networks });
    let was = before.as_ref().map(|r| (json!({ "ownNetworks": r.value("own_networks") }), r.i64("version").unwrap_or(0)));
    changed(&ctx, ANALYTICS_SETTINGS_KIND, &place.sub_account_id, was.as_ref().map(|(v, n)| (v, *n)), (&after, saved.and_then(|r| r.i64("version")).unwrap_or(1)));
    Ok(after)
}

fn sales_of(value: &Value) -> Vec<(f64, String)> {
    value
        .as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .map(|m| (m.get("amountMicros").and_then(Value::as_f64).unwrap_or(0.0), m.get("currency").and_then(Value::as_str).unwrap_or("").to_owned()))
        .collect()
}

fn pages_of(site: &Value) -> Vec<Value> {
    site.get("pages").and_then(Value::as_array).cloned().unwrap_or_default()
}

fn id_of(page: &Value) -> &str {
    page.get("id").and_then(Value::as_str).unwrap_or("")
}

async fn funnel_stats(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let project = require_project(db, &place, input["projectId"].as_str().unwrap_or(""), &now_iso(&ctx), LoadOptions::default()).await?;
    if project.type_ != "funnel" {
        return Err(invalid("projectId", format!("{} is a {}, not a funnel: read its figures with sites.analytics.query.", project.name, project.type_)).into());
    }
    let (from, to) = period(&input)?;
    let ask = |metric: &'static str, by: Vec<&'static str>| {
        let ctx = &ctx;
        let ask = json!({
            "metric": metric,
            "period": { "from": from, "to": to },
            "timeZone": "UTC",
            "breakdowns": by,
            "filter": { "all": [{ "field": "funnelId", "op": "is", "value": project.id }] },
        });
        async move {
            let read = call(ctx, METRICS_QUERY, ask).await?.map_err(Error::from)?;
            Ok::<Vec<Value>, Error>(read.get("rows").and_then(Value::as_array).cloned().unwrap_or_default())
        }
    };
    let mut cells: Vec<(String, Counted)> = Vec::new();
    let page_of = |row: &Value| row.get("key").and_then(|k| k.get("pageId")).and_then(Value::as_str).filter(|p| !p.is_empty()).map(str::to_owned);
    let version_key = |row: &Value| row.get("key").and_then(|k| k.get("version")).and_then(Value::as_str).map(str::to_owned);
    fn cell<'a>(cells: &'a mut Vec<(String, Counted)>, page_id: &str, version: Option<String>) -> &'a mut Counted {
        let key = format!("{page_id} {}", version.as_deref().unwrap_or(""));
        let at = match cells.iter().position(|(k, _)| *k == key) {
            Some(at) => at,
            None => {
                cells.push((key, Counted { page_id: page_id.to_owned(), version, ..Counted::default() }));
                cells.len() - 1
            }
        };
        &mut cells[at].1
    }
    for (metric, field) in COUNTS {
        for row in ask(metric, vec!["pageId", "version"]).await? {
            if let Some(page_id) = page_of(&row) {
                let value = row.get("value").and_then(Value::as_f64).unwrap_or(0.0);
                cell(&mut cells, &page_id, version_key(&row)).set(field, value);
            }
        }
    }
    for row in ask("sites.sales", vec!["pageId", "version"]).await? {
        if let Some(page_id) = page_of(&row) {
            cell(&mut cells, &page_id, version_key(&row)).sales = sales_of(row.get("byCurrency").unwrap_or(&Value::Null));
        }
    }
    let mut unique_views: Vec<(Option<String>, f64)> = Vec::new();
    for row in ask("sites.unique-visitors", vec!["pageId"]).await? {
        let key = row.get("key").and_then(|k| k.get("pageId")).and_then(Value::as_str).map(str::to_owned);
        let value = row.get("value").and_then(Value::as_f64).unwrap_or(0.0);
        match unique_views.iter_mut().find(|(k, _)| *k == key) {
            Some(slot) => slot.1 = value,
            None => unique_views.push((key, value)),
        }
    }
    let pages = pages_of(&site_of(&project.files));
    let live = match project.live.get("version").and_then(Value::as_i64) {
        Some(version) if !project.live.is_null() => version_of(db, &place, &project.id, version).await?,
        _ => None,
    };
    let served: Vec<Value> = live.map(|l| pages_of(&site_of(&l.files))).unwrap_or_default().into_iter().filter(|p| !pages.iter().any(|d| id_of(d) == id_of(p))).collect();
    let named: Vec<Value> = pages.iter().chain(served.iter()).cloned().collect();
    let mut ids: Vec<String> = pages.iter().chain(served.iter()).map(|p| id_of(p).to_owned()).collect();
    let mut rest: Vec<String> = Vec::new();
    for (_, c) in &cells {
        if !rest.contains(&c.page_id) {
            rest.push(c.page_id.clone());
        }
    }
    let mut rest: Vec<String> = rest.into_iter().filter(|id| !named.iter().any(|p| id_of(p) == id)).collect();
    rest.sort_by(|a, b| js_cmp(a, b));
    ids.extend(rest);
    let steps: Vec<Value> = ids
        .iter()
        .map(|page_id| {
            let page = named.iter().find(|p| id_of(p) == page_id);
            let own: Vec<&Counted> = cells.iter().map(|(_, c)| c).filter(|c| &c.page_id == page_id).collect();
            let mut total = Counted { page_id: page_id.clone(), unique_views: unique_views.iter().find(|(k, _)| k.as_deref() == Some(page_id.as_str())).map_or(0.0, |(_, v)| *v), ..Counted::default() };
            for c in &own {
                total.views += c.views;
                total.opt_ins += c.opt_ins;
                total.orders += c.orders;
                total.quantity += c.quantity;
                total.sales = add_money(&total.sales, &c.sales);
            }
            let mut step = Map::new();
            step.insert("pageId".into(), json!(page_id));
            step.insert("name".into(), page.and_then(|p| p.get("name")).filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null));
            step.insert("path".into(), page.and_then(|p| p.get("path")).filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null));
            step.insert("removed".into(), json!(page.is_none()));
            step.extend(figures_of(&total));
            let mut versioned: Vec<&&Counted> = own.iter().filter(|c| c.version.is_some()).collect();
            versioned.sort_by(|a, b| locale_compare(a.version.as_deref().unwrap_or(""), b.version.as_deref().unwrap_or("")));
            let versions: Vec<Value> = versioned
                .into_iter()
                .map(|c| {
                    let mut v = Map::new();
                    v.insert("version".into(), json!(c.version.clone().unwrap_or_default()));
                    v.extend(figures_of(c));
                    Value::Object(v)
                })
                .collect();
            step.insert("versions".into(), Value::Array(versions));
            Value::Object(step)
        })
        .collect();
    Ok(json!({ "steps": steps }))
}

pub fn tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "sites.analytics.query",
            title: "Read site analytics",
            description: "A project's or page's figures for a period: visits, views, uniqueVisitors, conversions (visits that led to a form submission) and avgSecondsOnPage, in totals and broken down by source, campaign, device, browser, country, region, city, page, version, day or website. A chat widget's (widgetId): opens, chats, withDetails (an email or phone left), replied, medianFirstReplySeconds, byPerson and byAgent (who gave the first answer), ratedUp and ratedDown (visitors' thumbs), by day, website or answeredBy; opens are counted with no identifier. Places are only the country, region and city our edge named; no visitor's address is ever kept, shown or exported. format csv also answers the rows as CSV. Views from the Sub-account's own networks and crawlers are not counted.",
            input: z::object([
                ("projectId", ID.clone().optional()),
                ("pageId", ID.clone().optional()),
                ("widgetId", ID.clone().optional()),
                ("from", z::bounded_offset_instant()),
                ("to", z::bounded_offset_instant()),
                ("by", list_param(z::enumeration(&BREAKDOWNS)).optional()),
                ("format", z::enumeration(&["json", "csv"]).optional()),
            ]),
            output: z::object([
                ("totals", z::record(z::string(), z::number())),
                ("rows", z::array(z::object([("key", z::record(z::string(), z::string().nullable())), ("values", z::record(z::string(), z::number()))]))),
                ("csv", z::string().nullable()),
            ]),
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            includes: vec![WIDGET_STATS],
            examples: vec![json!({ "projectId": EXAMPLE_ID, "from": "2026-11-01T00:00:00.000Z", "to": "2026-11-08T00:00:00.000Z", "by": ["source"] })],
            handler: handler(query),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.analytics.settings.get",
            title: "Read the team's own networks",
            description: "The addresses and CIDR ranges of the Sub-account's own team whose views never count in site analytics, as sites.analytics.settings.update set them.",
            input: z::object([]),
            output: z::object([("ownNetworks", z::array(z::string()))]),
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            examples: vec![json!({})],
            handler: handler(settings_get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.analytics.settings.update",
            title: "Set the team's own networks",
            description: "The addresses and CIDR ranges of the Sub-account's own team (an office network): views from them never count in site analytics. Replaces the list.",
            input: z::object([("ownNetworks", z::array(z::string().trim().min(1).max(100.0)).max(100))]),
            output: z::object([("ownNetworks", z::array(z::string()))]),
            tables: vec!["sites_analytics_settings"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::ManageSettings },
            examples: vec![json!({ "ownNetworks": ["203.0.113.0/24"] })],
            handler: handler(settings_update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.funnels.stats",
            title: "Read a funnel's figures by step",
            description: "Use this to read a funnel's figures per step for a period (views, opt-ins, orders, sales). One row per step in the funnel's order, then any step the live funnel still serves that the draft took out, and under a step one row per split test version (a, b) for what its test was served: views and uniqueViews (visitors counted once), optIns (finished form, survey or quiz submissions on the step that name a Contact; an appointment alone is not counted) and optInRate (optIns ÷ uniqueViews), orders (paid orders placed on the step), salesRate (orders ÷ uniqueViews), quantity (items in those orders), and per currency sales (every payment of what was bought on the step, an accepted upsell and later renewals with it, less refunds), averageCart (sales ÷ orders), earningsPerView and earningsPerUniqueView. A rate with nothing to divide by is null. A step removed from the funnel since (in neither the draft nor the live version) keeps its figures in a row with removed true and no name; an order counts on the step the visitor sent it from, even if the payment came after the step changed. These are Reporting's Metrics (sites.page-views, sites.unique-visitors, sites.opt-ins, sites.orders, sites.items-sold, sites.sales) filtered to the funnel, so every report agrees with them; a view or sale shows here moments after it happens.",
            input: z::object([("projectId", ID.clone()), ("from", z::bounded_offset_instant()), ("to", z::bounded_offset_instant())]),
            output: z::object([("steps", z::array(step_figures()))]),
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            includes: vec![METRICS_QUERY],
            examples: vec![json!({ "projectId": EXAMPLE_ID, "from": "2026-11-01T00:00:00.000Z", "to": "2026-11-08T00:00:00.000Z" })],
            handler: handler(funnel_stats),
            ..Tool::default()
        }),
    ]
}

pub fn wire(module: Module) -> Module {
    module.tools(tools())
}
