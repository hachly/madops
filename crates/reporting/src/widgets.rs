// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::front::start::whatwg_url;
use madops_base::ids::new_id;
use madops_base::js::date_parse;
use madops_base::record::{Place, invalid, not_found};
use madops_base::seams::declared::reporting::{MetricSource, OrderedMetricDefinition};
use serde_json::{Map, Value, json};

use crate::common::{Paths, Reader};
use crate::engine::{Ask, Failure, counts_on, custom_id, load_custom, resolve_metric, run_query};
use crate::period::Interval;
use crate::words::{said, say};
pub use madops_base::json::str_of;
pub use madops_base::json::strings;

pub const WORDS: [&str; 4] = ["heading", "text", "image", "embed"];
pub const LIVE_LISTS: [&str; 4] = ["upcoming-bookings", "unread-conversations", "my-tasks", "low-stock"];
pub const EMBED_SANDBOX: &str = "allow-scripts allow-forms allow-popups allow-popups-to-escape-sandbox";

pub fn default_period() -> Value {
    json!({ "preset": "last-30-days" })
}

fn is_static(kind: &str) -> bool {
    WORDS.contains(&kind) || LIVE_LISTS.contains(&kind)
}

fn size_of(kind: &str) -> (i64, i64) {
    match kind {
        "number" => (3, 3),
        "line" | "bar" | "funnel" | "heatmap" => (6, if kind == "heatmap" { 5 } else { 4 }),
        "pie" => (4, 4),
        "table" => (12, 6),
        "heading" => (12, 1),
        "text" => (6, 2),
        "embed" => (6, 6),
        _ => (4, 4),
    }
}

pub fn sub(path: &str, key: &str) -> String {
    if path.is_empty() { key.to_owned() } else { format!("{path}.{key}") }
}

fn place_after(widgets: &[Value], kind: &str, path: &str) -> Result<Value, ToolError> {
    let (w, h) = size_of(kind);
    let bottom = widgets.iter().fold(0.0_f64, |m, x| {
        let layout = x.get("layout");
        let y = layout.and_then(|l| l.get("y")).and_then(Value::as_f64).unwrap_or(f64::NAN);
        let hh = layout.and_then(|l| l.get("h")).and_then(Value::as_f64).unwrap_or(f64::NAN);
        m.max(y + hh)
    });
    if !(bottom.is_finite() && bottom.fract() == 0.0 && bottom.abs() <= 9_007_199_254_740_991.0) {
        return Err(invalid(&sub(path, "layout"), "There is no row below the last widget. Move it higher or choose a position for this widget."));
    }
    Ok(json!({ "x": 0, "y": bottom as i64, "w": w, "h": h }))
}

pub fn to_widget(input: &Value, before: Option<&Value>, others: &[Value], rise_is_good: bool, path: &str) -> Result<Value, ToolError> {
    let kind = str_of(input, "type").unwrap_or("");
    let same = before.is_some_and(|b| str_of(b, "type") == Some(kind));
    let pick = |k: &str, fallback: Value| -> Value {
        match input.get(k) {
            Some(v) => v.clone(),
            None if same => before.and_then(|b| b.get(k)).cloned().unwrap_or(fallback),
            None => fallback,
        }
    };
    let mut out = Map::new();
    out.insert("id".into(), before.and_then(|b| b.get("id")).cloned().unwrap_or_else(|| json!(new_id())));
    out.insert("type".into(), json!(kind));
    out.insert("title".into(), pick("title", Value::Null));
    out.insert("metric".into(), pick("metric", Value::Null));
    out.insert("period".into(), pick("period", Value::Null));
    out.insert("compare".into(), pick("compare", json!(false)));
    out.insert("breakdowns".into(), pick("breakdowns", json!([])));
    out.insert("filter".into(), pick("filter", Value::Null));
    let rise = input.get("riseIsGood").cloned().or_else(|| before.and_then(|b| b.get("riseIsGood")).cloned()).unwrap_or(json!(rise_is_good));
    out.insert("riseIsGood".into(), rise);
    out.insert("dateBy".into(), pick("dateBy", Value::Null));
    out.insert("columns".into(), pick("columns", json!([])));
    out.insert("text".into(), pick("text", Value::Null));
    out.insert("imageFileId".into(), pick("imageFileId", Value::Null));
    let embed = if kind != "embed" {
        Value::Null
    } else {
        match input.get("embed").filter(|e| !e.is_null()) {
            Some(e) => json!({ "url": e.get("url").cloned().unwrap_or(Value::Null) }),
            None => before.and_then(|b| b.get("embed")).cloned().unwrap_or(Value::Null),
        }
    };
    out.insert("embed".into(), embed);
    let layout = match input.get("layout").or_else(|| before.and_then(|b| b.get("layout"))) {
        Some(l) => l.clone(),
        None => place_after(others, kind, path)?,
    };
    out.insert("layout".into(), layout);
    if let Some(b) = before {
        let name = b.get("metricName").filter(|n| n.as_str().is_some_and(|s| !s.is_empty()));
        let metric_now = input.get("metric").or_else(|| b.get("metric"));
        if let Some(name) = name {
            if b.get("metric") == metric_now {
                out.insert("metricName".into(), name.clone());
            }
        }
    }
    Ok(Value::Object(out))
}

pub fn widget_out(w: &Value) -> Value {
    let mut out = w.as_object().cloned().unwrap_or_default();
    out.shift_remove("metricName");
    Value::Object(out)
}

pub fn rise_of(reader: &Reader, key: Option<&str>) -> bool {
    match key.filter(|k| !k.is_empty()) {
        None => true,
        Some(key) => reader.registry.get(key).is_none_or(|d| d.rise_is_good),
    }
}

fn host_of(url: &str) -> Option<String> {
    whatwg_url(url).map(|u| madops_base::shared::js::to_lower(&u.hostname))
}

pub async fn check_widget(reader: &Reader, place: &Place, widget: Value, path: &str, hosts: &[String], saved_filter: bool) -> Result<Value, Error> {
    let kind = str_of(&widget, "type").unwrap_or("").to_owned();
    if kind == "embed" {
        let url = widget.get("embed").and_then(|e| e.get("url")).and_then(Value::as_str).unwrap_or("").to_owned();
        let parsed = whatwg_url(&url);
        if parsed.as_ref().is_none_or(|p| p.protocol != "https:") {
            return Err(invalid(&sub(path, "embed.url"), "Only https pages can be embedded.").into());
        }
        let host = host_of(&url);
        if !hosts.is_empty() && host.as_ref().is_none_or(|h| !hosts.contains(h)) {
            return Err(invalid(&sub(path, "embed.url"), format!("This dashboard embeds pages only from {}.", hosts.join(", "))).into());
        }
        return Ok(widget);
    }
    let Some(metric) = str_of(&widget, "metric").map(str::to_owned) else { return Ok(widget) };
    if is_static(&kind) {
        return Ok(widget);
    }
    let at = reader.with_paths(Paths {
        metric: Some(sub(path, "metric")),
        filter: Some(sub(path, "filter")),
        breakdowns: Some(sub(path, "breakdowns")),
        period: Some(sub(path, "period")),
    });
    let mut named = widget.clone();
    match resolve_metric(&at, place, &metric, &sub(path, "metric")).await {
        Ok((_, Some(custom))) => {
            if let Value::Object(o) = &mut named {
                o.insert("metricName".into(), json!(custom.name));
            }
        }
        Ok(_) => {}
        Err(Error::Tool(e)) if e.code == ErrorCode::NotFound => {
            return Err(invalid(&sub(path, "metric"), format!("There is no Metric \"{metric}\" in this Sub-account.")).into());
        }
        Err(e) => return Err(e),
    }
    let ask = Ask {
        metric: metric.clone(),
        period: widget.get("period").filter(|p| !p.is_null()).cloned().unwrap_or_else(|| json!({ "preset": "today" })),
        breakdowns: Some(strings(widget.get("breakdowns"))),
        filter: widget.get("filter").filter(|f| !f.is_null()).cloned(),
        saved: saved_filter,
        places: vec![place.clone()],
        ..Ask::default()
    };
    match run_query(&at, &ask).await {
        Ok(_) => Ok(named),
        Err(Failure::Broken(fields)) => Err(invalid(&sub(path, "filter"), Failure::broken_message("en", &fields)).into()),
        Err(Failure::Error(e)) => Err(e),
    }
}

pub const QUICK: [(&str, &str); 3] = [("ownerId", "Owner"), ("source", "Source"), ("calendarId", "Calendar")];

pub fn titled(language: &str, title: &str, result: &Value) -> String {
    let named = said(language, title);
    if str_of(result, "dateBy") == Some("booked") && !title.to_lowercase().contains("booked") {
        return say(language, "{title}, by day booked", &[("title", &named)]);
    }
    let by = str_of(result, "dateName").map(|date| say(language, "by {date}", &[("date", date)])).filter(|by| !named.to_lowercase().contains(&by.to_lowercase()));
    by.map_or(named.clone(), |by| format!("{named}, {by}"))
}

pub fn counted_by(def: &OrderedMetricDefinition, widget: &Value) -> Option<String> {
    str_of(widget, "dateBy").filter(|day| counts_on(def, day)).map(str::to_owned)
}

fn takes_filter(def: &OrderedMetricDefinition, field: &str) -> bool {
    def.filters.iter().any(|f| f == field) || (matches!(def.source, MetricSource::Records(_)) && ["ownerId", "source"].contains(&field))
}

fn quick_filters(quick: Option<&Value>) -> impl Iterator<Item = (&'static str, &Value)> {
    QUICK.iter().filter_map(move |(field, _)| quick?.get(field).filter(|v| v.as_str().is_some_and(|s| !s.is_empty())).map(|v| (*field, v)))
}

async fn ignored_filters(reader: &Reader, place: &Place, metric: &str, quick: Option<&Value>) -> Result<Vec<&'static str>, Error> {
    if quick_filters(quick).next().is_none() {
        return Ok(Vec::new());
    }
    let (def, _) = resolve_metric(reader, place, metric, "metric").await?;
    Ok(quick_filters(quick).map(|(field, _)| field).filter(|field| !takes_filter(&def, field)).collect())
}

#[derive(Clone, Default)]
pub struct ViewOptions {
    pub period: Option<Value>,
    pub compare_to: Option<String>,
    pub time_zone: Option<String>,
    pub quick: Option<Value>,
    pub identity: Option<Value>,
    pub identity_hosts: Vec<String>,
    pub places: Option<Vec<Place>>,
}

pub async fn filter_for(reader: &Reader, place: &Place, widget: &Value, quick: Option<&Value>) -> Result<Option<Value>, Error> {
    let own = widget.get("filter").filter(|f| !f.is_null()).cloned();
    let Some(metric) = str_of(widget, "metric") else { return Ok(own) };
    let (def, _) = resolve_metric(reader, place, metric, "metric").await?;
    let mut parts: Vec<Value> = own.into_iter().collect();
    parts.extend(quick_filters(quick).filter(|(field, _)| takes_filter(&def, field)).map(|(field, value)| json!({ "field": field, "op": "is", "value": value })));
    Ok(match parts.len() {
        0 => None,
        1 => parts.pop(),
        _ => Some(json!({ "all": parts })),
    })
}

fn series_of(widget: &Value, period: &Value) -> Option<Interval> {
    let kind = str_of(widget, "type").unwrap_or("");
    let no_breakdowns = widget.get("breakdowns").and_then(Value::as_array).is_none_or(Vec::is_empty);
    if kind != "line" && !(["number", "bar", "table"].contains(&kind) && no_breakdowns) {
        return None;
    }
    if period.get("from").is_none() {
        let preset = str_of(period, "preset");
        return Some(if preset == Some("this-year") || preset == Some("last-12-months") { Interval::Week } else { Interval::Day });
    }
    let to = str_of(period, "to").and_then(date_parse).map_or(f64::NAN, |v| v as f64);
    let from = str_of(period, "from").and_then(date_parse).map_or(f64::NAN, |v| v as f64);
    let days = (to - from) / 86_400_000.0;
    Some(if days > 731.0 {
        Interval::Month
    } else if days > 124.0 {
        Interval::Week
    } else {
        Interval::Day
    })
}

fn figure(widget_id: &Value, state: &str, problem: Option<String>, result: Value, good: Value, embed: Value) -> Value {
    json!({ "widgetId": widget_id, "good": good, "embed": embed, "state": state, "problem": problem, "result": result })
}

pub async fn figure_for(reader: &Reader, place: &Place, widget: &Value, options: &ViewOptions) -> Result<Value, Error> {
    let id = widget.get("id").cloned().unwrap_or(Value::Null);
    let kind = str_of(widget, "type").unwrap_or("");
    if kind == "embed" {
        let src = widget.get("embed").and_then(|e| e.get("url")).and_then(Value::as_str).unwrap_or("https://invalid.example/").to_owned();
        let host = host_of(&src);
        let passed = match (&options.identity, host) {
            (Some(identity), Some(host)) if options.identity_hosts.contains(&host) => identity.clone(),
            _ => Value::Null,
        };
        return Ok(figure(&id, "static", None, Value::Null, Value::Null, json!({ "src": src, "sandbox": EMBED_SANDBOX, "passed": passed })));
    }
    let Some(metric) = str_of(widget, "metric") else { return Ok(figure(&id, "static", None, Value::Null, Value::Null, Value::Null)) };
    if is_static(kind) {
        return Ok(figure(&id, "static", None, Value::Null, Value::Null, Value::Null));
    }
    let name = str_of(widget, "metricName").filter(|n| !n.is_empty()).map(str::to_owned).or_else(|| reader.registry.get(metric).map(|def| def.name.clone()));
    let language = reader.language(options.places.as_deref().unwrap_or(std::slice::from_ref(place))).await?;
    let about = |named: &str, unnamed: &str| name.as_deref().map_or_else(|| said(language, unnamed), |name| say(language, named, &[("name", &said(language, name))]));
    if let Some(custom) = custom_id(metric) {
        let row = load_custom(&reader.db, place, custom).await?;
        if row.as_ref().is_none_or(|r| r.deleted_at.is_some()) {
            return Ok(figure(&id, "missing-metric", Some(about("This Sub-account no longer has the Metric \"{name}\".", "This Sub-account no longer has this card's Metric.")), Value::Null, Value::Null, Value::Null));
        }
    }
    let attempt = async {
        let filter = filter_for(reader, place, widget, options.quick.as_ref()).await.map_err(Failure::Error)?;
        let (def, _) = resolve_metric(reader, place, metric, "metric").await.map_err(Failure::Error)?;
        let period = widget.get("period").filter(|p| !p.is_null()).cloned().or_else(|| options.period.clone()).unwrap_or_else(default_period);
        let compare = widget.get("compare").and_then(Value::as_bool).unwrap_or(false);
        let ask = Ask {
            metric: metric.to_owned(),
            period: period.clone(),
            time_zone: options.time_zone.clone(),
            compare: compare.then(|| options.compare_to.clone().unwrap_or_else(|| "previous-period".into())),
            breakdowns: Some(strings(widget.get("breakdowns"))),
            filter,
            date_by: counted_by(&def, widget),
            saved: true,
            interval: series_of(widget, &period),
            places: options.places.clone().unwrap_or_else(|| vec![place.clone()]),
            ..Ask::default()
        };
        run_query(reader, &ask).await
    };
    match attempt.await {
        Err(Failure::Error(Error::Tool(e))) if e.code == ErrorCode::Forbidden => Ok(figure(&id, "missing-metric", Some(format!("{} {}", about("You may not read the Metric \"{name}\".", "You may not read this card's Metric."), e.message)), Value::Null, Value::Null, Value::Null)),
        Ok(result) => {
            let trend = result.get("previous").and_then(|p| p.get("trend")).and_then(Value::as_str).unwrap_or("flat").to_owned();
            let compare = widget.get("compare").and_then(Value::as_bool).unwrap_or(false);
            let rise = widget.get("riseIsGood").and_then(Value::as_bool).unwrap_or(true);
            let good = if compare && trend != "flat" { json!((trend == "up") == rise) } else { Value::Null };
            let mut shown = figure(&id, "ok", None, result, good, Value::Null);
            let ignored = ignored_filters(reader, place, metric, options.quick.as_ref()).await?;
            if !ignored.is_empty() {
                shown["ignored"] = json!(ignored);
            }
            Ok(shown)
        }
        Err(Failure::Broken(fields)) => Ok(figure(&id, "broken", Some(Failure::broken_message(language, &fields)), Value::Null, Value::Null, Value::Null)),
        Err(Failure::Error(Error::Tool(e))) if matches!(e.code, ErrorCode::NotFound | ErrorCode::Forbidden) => {
            Ok(figure(&id, "missing-metric", Some(about("You may not read the Metric \"{name}\".", "You may not read this card's Metric.")), Value::Null, Value::Null, Value::Null))
        }
        Err(Failure::Error(Error::Tool(e))) if e.code == ErrorCode::InvalidInput => Ok(figure(&id, "broken", Some(e.message), Value::Null, Value::Null, Value::Null)),
        Err(Failure::Error(e)) => Err(e),
    }
}

pub fn widget_in<'a>(widgets: &'a [Value], id: &str) -> Result<&'a Value, ToolError> {
    widgets.iter().find(|w| str_of(w, "id") == Some(id)).ok_or_else(not_found)
}
