// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use madops_base::context::{BusinessEventInput, CallResult, Ctx, Place as LinePlace, kept};
use madops_base::db::{Db, database_now};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::ids::new_id;
use madops_base::indexmap::IndexMap;
use madops_base::json::{iso_ms, same_value};
use madops_base::kit::at_account_price;
use madops_base::record::{
    EXAMPLE_ID, FILTER, ID, Place, configuration, db_of, derived_id, forbidden, invalid, json_param, may_do, not_found, one, place_zone, record_tool, rows, text, user_in_sub_account,
};
use madops_base::seams::copying::{CopyAsk, copy_allowed_in, copy_target};
use madops_base::shared::ai::AI_REPLY_ESTIMATE;
use madops_base::shared::domain_name::is_domain_name;
use madops_base::shared::js::{to_lower, trim};
use madops_base::shared::templates::{TemplateCard, TemplatePreview, card_matches, template_cards_page, template_list_input, text_preview};
use madops_base::tool::{ActionClass, CopyRule, CostEstimate, Permission, RoleAction, Spends, Tool, ToolScope, UndoRule};
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};

use crate::common::{MODULE, is_reporting_admin, me, reader_of, require_sub_account, role_id_of, sub_account_name, user_name};
use crate::dashboard_library::BUILT_IN_DASHBOARDS;
use crate::deps::{Deps, using};
use crate::engine::{custom_id, load_custom, measured_breakdowns, resolve_metric};
use crate::period::resolve_period;
use madops_base::shared::wall_clock::known_time_zone;
use crate::schemas::{compare, counted_by, dashboard, layout, metric_key, period, quick_filters, share, template, widget, widget_figure, widget_input};
use crate::store::{DASHBOARD, PREFS, State, Stored, TEMPLATE, insert, load, load_where, log_line, update};
use crate::summary::{fact_digest, fact_of, summary_messages, summary_of, summary_out, summary_schema};
use crate::widgets::{ViewOptions, check_widget, figure_for, rise_of, str_of, strings, to_widget, widget_in, widget_out};
use madops_base::json::string_of as str_in;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    View,
    Edit,
    Owner,
}

impl Access {
    pub fn name(self) -> &'static str {
        match self {
            Self::View => "view",
            Self::Edit => "edit",
            Self::Owner => "owner",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "view" => Some(Self::View),
            "edit" => Some(Self::Edit),
            "owner" => Some(Self::Owner),
            _ => None,
        }
    }

    fn rank(self) -> u8 {
        match self {
            Self::View => 1,
            Self::Edit => 2,
            Self::Owner => 3,
        }
    }
}

const AI_MODULE: &str = "ai";

fn better(a: Option<Access>, b: Option<Access>) -> Option<Access> {
    match (a, b) {
        (None, b) => b,
        (a, None) => a,
        (Some(a), Some(b)) => Some(if a.rank() >= b.rank() { a } else { b }),
    }
}

pub async fn access_of(ctx: &Ctx, place: &Place, item: &Map<String, Value>) -> Result<Option<Access>, Error> {
    let user = me(ctx);
    if user.is_some() && item.get("ownerId").and_then(Value::as_str) == user.as_deref() {
        return Ok(Some(Access::Owner));
    }
    if is_reporting_admin(ctx, place).await? {
        return Ok(Some(Access::Edit));
    }
    let mut access = item.get("wholeSubAccount").and_then(Value::as_str).and_then(Access::parse);
    if let Some(user) = &user {
        let shares: Vec<Value> = item.get("shares").and_then(Value::as_array).cloned().unwrap_or_default();
        let has_role = shares.iter().any(|s| s.get("roleId").and_then(Value::as_str).is_some_and(|r| !r.is_empty()));
        let role_id = if has_role { role_id_of(db_of(ctx)?, place, user).await? } else { None };
        for share in &shares {
            let by_user = share.get("userId").and_then(Value::as_str).is_some_and(|u| !u.is_empty() && u == user);
            let by_role = share.get("roleId").and_then(Value::as_str).is_some_and(|r| !r.is_empty() && role_id.as_deref() == Some(r));
            if by_user || by_role {
                access = better(access, share.get("access").and_then(Value::as_str).and_then(Access::parse));
            }
        }
    }
    Ok(access)
}

pub async fn accessible_dashboard(ctx: &Ctx, place: &Place, id: &str, lock: bool) -> Result<(Stored, Access), Error> {
    let stored = load(db_of(ctx)?, &DASHBOARD, &place.account_id, id, lock).await?;
    let Some(stored) = stored else { return Err(not_found().into()) };
    if stored.sub_account_id.as_deref() != Some(place.sub_account_id.as_str()) || !stored.state.get("deletedAt").is_some_and(Value::is_null) {
        return Err(not_found().into());
    }
    let Some(access) = access_of(ctx, place, &stored.state).await? else { return Err(not_found().into()) };
    Ok((stored, access))
}

fn require_edit(access: Access) -> Result<(), ToolError> {
    if access == Access::View {
        return Err(forbidden("You may only view this dashboard; ask its creator to share it with you to edit.", None));
    }
    Ok(())
}

fn theme_of(stored: &Stored) -> Value {
    match stored.state.get("theme").filter(|t| t.is_object()) {
        Some(own) => json!({ "accent": own.get("accent").cloned().unwrap_or(Value::Null), "font": own.get("font").cloned().unwrap_or(Value::Null), "fromBrand": false }),
        None => json!({ "accent": "#2f6fed", "font": "Inter", "fromBrand": true }),
    }
}

fn widgets_of(stored: &Stored) -> Vec<Value> {
    stored.state.get("widgets").and_then(Value::as_array).cloned().unwrap_or_default()
}

fn or_null(state: &State, key: &str) -> Value {
    state.get(key).cloned().unwrap_or(Value::Null)
}

pub fn dashboard_out(stored: &Stored, access: Access) -> Value {
    let s = &stored.state;
    json!({
        "id": stored.id,
        "name": or_null(s, "name"),
        "version": stored.version,
        "ownerId": or_null(s, "ownerId"),
        "widgets": widgets_of(stored).iter().map(widget_out).collect::<Vec<_>>(),
        "shares": or_null(s, "shares"),
        "wholeSubAccount": or_null(s, "wholeSubAccount"),
        "access": access.name(),
        "theme": theme_of(stored),
        "embeds": or_null(s, "embeds"),
        "templateId": or_null(s, "templateId"),
        "createdAt": stored.created_at.clone().unwrap_or_else(|| iso_ms(0)),
        "deletedAt": or_null(s, "deletedAt"),
    })
}

fn name_of(stored: &Stored) -> String {
    match stored.state.get("name") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => "null".into(),
        Some(other) => other.to_string(),
    }
}

fn version_check(name: &str, stored: &Stored, seen: Option<i64>) -> Result<(), ToolError> {
    let Some(seen) = seen else { return Ok(()) };
    if seen == stored.version {
        return Ok(());
    }
    let titles: Vec<String> = widgets_of(stored).iter().map(|w| format!("\"{}\"", str_of(w, "title").or_else(|| str_of(w, "type")).unwrap_or(""))).collect();
    let titles = if titles.is_empty() { "(none)".to_owned() } else { titles.join(", ") };
    Err(invalid(
        "version",
        format!("{name} was changed since version {seen}: it is now version {}, with the widgets {titles}. Open it again and save your change on top.", stored.version),
    ))
}

async fn save_dashboard(ctx: &Ctx, stored: &Stored, next: State) -> Result<Stored, Error> {
    let version = update(ctx, db_of(ctx)?, &DASHBOARD, stored, &next).await?;
    let Some(version) = version else { return Ok(kept(ctx, stored.clone())) };
    let mut state = stored.state.clone();
    for (k, v) in next {
        state.insert(k, v);
    }
    Ok(Stored { version, state, ..stored.clone() })
}

fn join_path(prefix: &str, rest: &str) -> String {
    if prefix.is_empty() { rest.to_owned() } else { format!("{prefix}.{rest}") }
}

pub fn embed_hosts(stored: Option<&Stored>) -> Vec<String> {
    stored.map(|s| strings(s.state.get("embeds").and_then(|e| e.get("hosts")))).unwrap_or_default()
}

async fn check_widgets(ctx: &Ctx, deps: &Deps, place: &Place, widgets: Vec<Value>, before: &[Value], path: &str, hosts: &[String]) -> Result<Vec<Value>, Error> {
    let reader = reader_of(ctx, deps.registry(), Some(deps.rollups.clone()), None)?;
    let mut out = Vec::new();
    for (i, w) in widgets.into_iter().enumerate() {
        let old = before.iter().find(|b| b.get("id") == w.get("id"));
        if let Some(old) = old {
            if same_value(old, &w) {
                out.push(w);
                continue;
            }
        }
        let saved_filter = old.is_some_and(|old| same_value(old.get("filter").unwrap_or(&Value::Null), w.get("filter").unwrap_or(&Value::Null)));
        out.push(check_widget(&reader, place, w, &join_path(path, &i.to_string()), hosts, saved_filter).await?);
    }
    Ok(out)
}

fn host_name(given: &str, path: &str) -> Result<String, ToolError> {
    let host = to_lower(trim(given));
    if !is_domain_name(&host) {
        return Err(invalid(path, format!("\"{given}\" is not a host name, such as reports.example.com.")));
    }
    Ok(host)
}

static UUID: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?i)^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$").expect("uuid"));

pub fn portable_filter(filter: &Value) -> Value {
    let Some(object) = filter.as_object() else { return Value::Null };
    for group in ["all", "any"] {
        if let Some(parts) = object.get(group) {
            let kept: Vec<Value> = parts.as_array().map(|a| a.iter().map(portable_filter).filter(|f| !f.is_null()).collect()).unwrap_or_default();
            return match kept.len() {
                0 => Value::Null,
                1 => kept.into_iter().next().unwrap_or(Value::Null),
                _ => json!({ group: kept }),
            };
        }
    }
    let value = object.get("value").cloned().unwrap_or(Value::Null);
    let values = match value {
        Value::Array(items) => items,
        other => vec![other],
    };
    if values.iter().any(|v| v.as_str().is_some_and(|s| UUID.is_match(s))) {
        return Value::Null;
    }
    filter.clone()
}

pub fn portable_widgets(widgets: &[Value]) -> Vec<Value> {
    widgets
        .iter()
        .map(|w| {
            let mut out = w.as_object().cloned().unwrap_or_default();
            out.insert("id".into(), json!(new_id()));
            out.insert("filter".into(), portable_filter(w.get("filter").unwrap_or(&Value::Null)));
            out.insert("imageFileId".into(), Value::Null);
            Value::Object(out)
        })
        .collect()
}

pub fn portable_input(w: &Value) -> Value {
    let filter = portable_filter(w.get("filter").unwrap_or(&Value::Null));
    let mut out = Map::new();
    let field = |k: &str| w.get(k).cloned().unwrap_or(Value::Null);
    out.insert("type".into(), field("type"));
    for k in ["title", "metric", "period", "dateBy"] {
        if !field(k).is_null() {
            out.insert(k.into(), field(k));
        }
    }
    out.insert("compare".into(), field("compare"));
    out.insert("breakdowns".into(), field("breakdowns"));
    if !filter.is_null() {
        out.insert("filter".into(), filter);
    }
    out.insert("riseIsGood".into(), field("riseIsGood"));
    out.insert("columns".into(), field("columns"));
    for k in ["text", "embed"] {
        if !field(k).is_null() {
            out.insert(k.into(), field(k));
        }
    }
    out.insert("layout".into(), field("layout"));
    Value::Object(out)
}

pub async fn custom_metrics_of(ctx: &Ctx, place: &Place, widgets: &[Value]) -> Result<Vec<Value>, Error> {
    let mut out: IndexMap<String, String> = IndexMap::new();
    for w in widgets {
        let Some(metric) = str_of(w, "metric").filter(|m| !m.is_empty()) else { continue };
        let Some(id) = custom_id(metric) else { continue };
        let row = load_custom(db_of(ctx)?, place, id).await?;
        let name = row.map(|r| r.name).or_else(|| str_of(w, "metricName").map(str::to_owned)).unwrap_or_else(|| metric.to_owned());
        out.insert(metric.to_owned(), name);
    }
    Ok(out.into_iter().map(|(key, name)| json!({ "key": key, "name": name })).collect())
}

fn named_widgets(widgets: &[Value], custom: &[Value]) -> Vec<Value> {
    portable_widgets(widgets)
        .into_iter()
        .map(|w| {
            let named = custom.iter().find(|c| c.get("key") == w.get("metric"));
            match named {
                Some(c) => {
                    let mut out = w.as_object().cloned().unwrap_or_default();
                    out.insert("metricName".into(), c.get("name").cloned().unwrap_or(Value::Null));
                    Value::Object(out)
                }
                None => w,
            }
        })
        .collect()
}

fn prefs_id(place: &Place, user_id: Option<&str>) -> String {
    derived_id(&["report-dashboard-prefs", &place.account_id, &place.sub_account_id, user_id.unwrap_or("sub-account")])
}

async fn load_prefs(ctx: &Ctx, place: &Place, user_id: Option<&str>, lock: bool) -> Result<Stored, Error> {
    let db = db_of(ctx)?;
    let id = prefs_id(place, user_id);
    if lock {
        db.query(
            "INSERT INTO report_dashboard_prefs (sub_account_id, account_id, id, user_id) VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
            &[text(&place.sub_account_id), text(&place.account_id), text(&id), user_id.map_or(madops_base::db::Param::Null, text)],
        )
        .await?;
    }
    if let Some(found) = load(db, &PREFS, &place.account_id, &id, lock).await? {
        return Ok(found);
    }
    let mut state = State::new();
    state.insert("userId".into(), user_id.map_or(Value::Null, |u| json!(u)));
    state.insert("dashboardId".into(), Value::Null);
    state.insert("pinned".into(), json!([]));
    Ok(Stored { id, sub_account_id: Some(place.sub_account_id.clone()), account_id: place.account_id.clone(), version: 0, created_at: None, state })
}

async fn openable(ctx: &Ctx, place: &Place) -> Result<Vec<Value>, Error> {
    let db = db_of(ctx)?;
    let ids = rows(
        db,
        "SELECT id FROM report_dashboards WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL ORDER BY created_at, id",
        &[text(&place.sub_account_id), text(&place.account_id)],
    )
    .await?;
    let user = me(ctx);
    let pinned = match &user {
        None => Vec::new(),
        Some(user) => strings(load_prefs(ctx, place, Some(user), false).await?.state.get("pinned")),
    };
    let first = default_for(ctx, place).await?;
    let mut out: Vec<(usize, Value)> = Vec::new();
    for row in &ids {
        let id = row.string("id");
        let Some(stored) = load(db, &DASHBOARD, &place.account_id, &id, false).await? else { continue };
        let Some(access) = access_of(ctx, place, &stored.state).await? else { continue };
        let rank = pinned.iter().position(|p| *p == id).unwrap_or(usize::MAX);
        out.push((rank, json!({ "id": id, "name": name_of(&stored), "access": access.name(), "pinned": pinned.contains(&id), "isDefault": first.as_deref() == Some(id.as_str()) })));
    }
    out.sort_by_key(|(rank, _)| *rank);
    Ok(out.into_iter().map(|(_, v)| v).collect())
}

async fn default_for(ctx: &Ctx, place: &Place) -> Result<Option<String>, Error> {
    let user = me(ctx);
    let whos: Vec<Option<&str>> = match &user {
        None => vec![None],
        Some(user) => vec![Some(user.as_str()), None],
    };
    for who in whos {
        let prefs = load_prefs(ctx, place, who, false).await?;
        let Some(id) = prefs.state.get("dashboardId").and_then(Value::as_str).filter(|id| !id.is_empty()).map(str::to_owned) else { continue };
        match accessible_dashboard(ctx, place, &id, false).await {
            Ok(_) => return Ok(Some(id)),
            Err(Error::Tool(e)) if e.code == ErrorCode::NotFound => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(None)
}

pub async fn view_zone(ctx: &Ctx, place: &Place, input: &Value) -> Result<String, Error> {
    let zone = match str_in(input, "timeZone") {
        Some(zone) => zone,
        None => place_zone(db_of(ctx)?, place).await?,
    };
    if let Some(period) = input.get("period").filter(|p| !p.is_null()) {
        resolve_period(period, &zone, ctx.now(), "period")?;
    }
    if let Some(owner) = input.get("quick").and_then(|q| q.get("ownerId")).and_then(Value::as_str).filter(|o| !o.is_empty()) {
        if !user_in_sub_account(db_of(ctx)?, place, owner).await?.ok {
            return Err(invalid("quick.ownerId", "That is not a User of this Sub-account.").into());
        }
    }
    Ok(zone)
}

pub fn view_options(input: &Value, zone: String, identity: Option<Value>, hosts: Vec<String>) -> ViewOptions {
    ViewOptions {
        period: input.get("period").filter(|p| !p.is_null()).cloned(),
        compare_to: input.get("compareTo").and_then(Value::as_str).map(str::to_owned),
        time_zone: Some(zone),
        quick: input.get("quick").filter(|q| !q.is_null()).cloned(),
        identity,
        identity_hosts: hosts,
        places: None,
    }
}

fn without_id(w: &Value) -> Value {
    let mut out = w.as_object().cloned().unwrap_or_default();
    out.shift_remove("id");
    Value::Object(out)
}

fn reader(ctx: &Ctx, deps: &Deps) -> Result<crate::common::Reader, Error> {
    reader_of(ctx, deps.registry(), Some(deps.rollups.clone()), None)
}

async fn create(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = require_sub_account(&ctx)?;
    let reader = reader(&ctx, &deps)?;
    let mut widgets: Vec<Value> = Vec::new();
    for w in input.get("widgets").and_then(Value::as_array).cloned().unwrap_or_default() {
        let path = format!("widgets.{}", widgets.len());
        let made = to_widget(&without_id(&w), None, &widgets, rise_of(&reader, str_of(&w, "metric")), &path)?;
        widgets.push(made);
    }
    let checked = check_widgets(&ctx, &deps, &place, widgets, &[], "widgets", &[]).await?;
    let id = new_id();
    let mut state = State::new();
    state.insert("name".into(), input.get("name").cloned().unwrap_or(Value::Null));
    state.insert("ownerId".into(), me(&ctx).map_or(Value::Null, Value::String));
    state.insert("widgets".into(), Value::Array(checked));
    state.insert("shares".into(), json!([]));
    state.insert("wholeSubAccount".into(), Value::Null);
    state.insert("theme".into(), Value::Null);
    state.insert("embeds".into(), json!({ "passIdentity": false, "hosts": [] }));
    state.insert("templateId".into(), Value::Null);
    let stored = insert(db_of(&ctx)?, &DASHBOARD, &place.account_id, Some(&place.sub_account_id), &id, &state).await?;
    log_line(&ctx, &DASHBOARD, &id, None, (&stored.state, 1), None);
    Ok(dashboard_out(&stored, Access::Owner))
}

async fn update_tool(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = require_sub_account(&ctx)?;
    let (stored, access) = accessible_dashboard(&ctx, &place, &str_in(&input, "id").unwrap_or_default(), true).await?;
    require_edit(access)?;
    version_check(&name_of(&stored), &stored, input.get("version").and_then(Value::as_i64))?;
    let mut next = State::new();
    if let Some(name) = input.get("name") {
        next.insert("name".into(), name.clone());
    }
    if let Some(given) = input.get("widgets").and_then(Value::as_array) {
        let before = widgets_of(&stored);
        let reader = reader(&ctx, &deps)?;
        let mut widgets: Vec<Value> = Vec::new();
        for (i, w) in given.iter().enumerate() {
            let wid = w.get("id").filter(|v| !v.is_null());
            let old = wid.and_then(|id| before.iter().find(|b| b.get("id") == Some(id)));
            if wid.is_some() && old.is_none() {
                return Err(invalid(format!("widgets.{i}.id"), "That widget is not on this dashboard.").into());
            }
            if let Some(id) = wid {
                if widgets.iter().any(|x| x.get("id") == Some(id)) {
                    return Err(invalid(format!("widgets.{i}.id"), "That widget is named twice.").into());
                }
            }
            let metric = str_of(w, "metric").or_else(|| old.and_then(|o| str_of(o, "metric")));
            let made = to_widget(w, old, &widgets, rise_of(&reader, metric), &format!("widgets.{i}"))?;
            widgets.push(made);
        }
        let hosts = embed_hosts(Some(&stored));
        next.insert("widgets".into(), Value::Array(check_widgets(&ctx, &deps, &place, widgets, &before, "widgets", &hosts).await?));
    }
    Ok(dashboard_out(&save_dashboard(&ctx, &stored, next).await?, access))
}

async fn remove(_deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = require_sub_account(&ctx)?;
    let (stored, access) = accessible_dashboard(&ctx, &place, &str_in(&input, "id").unwrap_or_default(), true).await?;
    if access != Access::Owner && !is_reporting_admin(&ctx, &place).await? {
        return Err(forbidden("Only the creator of a dashboard and Admins may delete it.", None).into());
    }
    let mut next = State::new();
    next.insert("deletedAt".into(), json!(iso_ms(database_now(db_of(&ctx)?).await?)));
    Ok(dashboard_out(&save_dashboard(&ctx, &stored, next).await?, access))
}

async fn get(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = require_sub_account(&ctx)?;
    let db = db_of(&ctx)?;
    let zone = view_zone(&ctx, &place, &input).await?;
    let id = match str_in(&input, "id") {
        Some(id) => Some(id),
        None => match default_for(&ctx, &place).await? {
            Some(id) => Some(id),
            None => openable(&ctx, &place).await?.first().and_then(|d| str_in(d, "id")),
        },
    };
    let Some(id) = id.filter(|id| !id.is_empty()) else { return Ok(json!({ "dashboard": null, "figures": [] })) };
    let (stored, access) = accessible_dashboard(&ctx, &place, &id, false).await?;
    let reader = reader(&ctx, &deps)?;
    let user = me(&ctx);
    let pass = stored.state.get("embeds").and_then(|e| e.get("passIdentity")).and_then(Value::as_bool) == Some(true);
    let identity = match (&user, pass) {
        (Some(user), true) => Some(json!({
            "userId": user,
            "userName": user_name(db, &place.account_id, user).await?,
            "subAccountId": place.sub_account_id,
            "subAccountName": sub_account_name(db, &place).await?,
        })),
        _ => None,
    };
    let options = view_options(&input, zone, identity, embed_hosts(Some(&stored)));
    let mut figures = Vec::new();
    for w in widgets_of(&stored) {
        figures.push(figure_for(&reader, &place, &w, &options).await?);
    }
    Ok(json!({ "dashboard": dashboard_out(&stored, access), "figures": figures }))
}

async fn preview(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = require_sub_account(&ctx)?;
    let zone = view_zone(&ctx, &place, &input).await?;
    let reader = reader(&ctx, &deps)?;
    let mut widgets: Vec<Value> = Vec::new();
    for (i, w) in input.get("widgets").and_then(Value::as_array).cloned().unwrap_or_default().iter().enumerate() {
        let mut made = to_widget(&without_id(w), None, &widgets, rise_of(&reader, str_of(w, "metric")), &format!("widgets.{i}"))?;
        if let Some(object) = made.as_object_mut() {
            object.insert("id".into(), json!(derived_id(&["dashboard-preview", &place.sub_account_id, &i.to_string()])));
        }
        widgets.push(made);
    }
    let checked = check_widgets(&ctx, &deps, &place, widgets, &[], "widgets", &[]).await?;
    let options = view_options(&input, zone, None, Vec::new());
    let mut figures = Vec::new();
    for w in &checked {
        figures.push(figure_for(&reader, &place, w, &options).await?);
    }
    Ok(json!({ "widgets": checked.iter().map(widget_out).collect::<Vec<_>>(), "figures": figures }))
}

struct SummaryFacts {
    stored: Stored,
    facts: Vec<(String, Value)>,
    left_out: usize,
}

async fn summary_facts(ctx: &Ctx, deps: &Deps, place: &Place, input: &Value) -> Result<SummaryFacts, Error> {
    let zone = view_zone(ctx, place, input).await?;
    let (stored, _) = accessible_dashboard(ctx, place, &str_in(input, "id").unwrap_or_default(), false).await?;
    let reader = reader(ctx, deps)?;
    let options = view_options(input, zone, None, Vec::new());
    let mut facts = Vec::new();
    let mut left_out = 0;
    for w in widgets_of(&stored) {
        let mut comparing = w.as_object().cloned().unwrap_or_default();
        comparing.insert("compare".into(), json!(true));
        let figure = match figure_for(&reader, place, &Value::Object(comparing), &options).await {
            Ok(figure) => Some(figure),
            Err(Error::Tool(e)) if e.code == ErrorCode::Forbidden => None,
            Err(e) => return Err(e),
        };
        if figure.as_ref().and_then(|f| f.get("state")).and_then(Value::as_str) == Some("static") {
            continue;
        }
        let metric = str_of(&w, "metric").filter(|m| !m.is_empty());
        let usable = figure.as_ref().filter(|f| f.get("state").and_then(Value::as_str) == Some("ok") && f.get("result").is_some_and(|r| !r.is_null()));
        let (Some(figure), Some(metric)) = (usable, metric) else {
            left_out += 1;
            continue;
        };
        let (def, _) = resolve_metric(&reader, place, metric, "metric").await?;
        let measured = measured_breakdowns(&reader, place, &def, &strings(w.get("breakdowns"))).await?;
        let good = figure.get("good").and_then(Value::as_bool);
        let fact = fact_of(&w, &def, figure.get("result").unwrap_or(&Value::Null), good, &measured);
        facts.push((str_of(&w, "id").unwrap_or("").to_owned(), fact));
    }
    if facts.is_empty() {
        return Err(invalid("id", "This dashboard shows no figure you can see for this period, so there is nothing to sum up. Nothing was charged.").into());
    }
    Ok(SummaryFacts { stored, facts, left_out })
}

async fn summarize(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = require_sub_account(&ctx)?;
    let SummaryFacts { stored, facts, left_out } = summary_facts(&ctx, &deps, &place, &input).await?;
    if !may_do(&ctx, &place, AI_MODULE, RoleAction::Create).await? {
        return Err(forbidden("Your Role does not let you use AI, so you cannot have a dashboard summed up. Nothing was charged.", None).into());
    }
    let shown: Vec<Value> = facts.iter().map(|(_, f)| f.clone()).collect();
    let language = match ctx.tools().call("settings.get", json!({ "key": "general.language" })).await? {
        CallResult::Ok { data, .. } => data["value"].as_str().and_then(|code| madops_base::language_name("en", code, "none")),
        CallResult::Err(_) => None,
    }
    .unwrap_or_else(|| "English".to_owned());
    let answer = ctx
        .tools()
        .call(
            "ai.gateway.call",
            json!({ "feature": "drafting", "messages": summary_messages(&name_of(&stored), &shown, &language), "responseSchema": summary_schema(), "timeoutMs": 90_000 }),
        )
        .await?;
    let data = match answer {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(e) => return Err(Error::Tool(e)),
    };
    let reply = data.get("reply");
    let written = match (reply.and_then(|r| r.get("kind")).and_then(Value::as_str), reply.and_then(|r| r.get("text")).and_then(Value::as_str)) {
        (Some("text"), Some(text)) => summary_of(text),
        _ => None,
    };
    let Some(written) = written else {
        return Err(ToolError::new(ErrorCode::Internal, "AI could not write a summary just now. Nothing was saved; please try again in a moment.").into());
    };
    let mut out = Map::new();
    out.insert("dashboardId".into(), json!(stored.id));
    out.extend(written);
    out.insert("figures".into(), json!({ "summed": facts.len(), "leftOut": left_out }));
    let field = |k: &str| input.get(k).cloned().unwrap_or(Value::Null);
    out.insert(
        "drawn".into(),
        json!({
            "view": { "period": field("period"), "compareTo": field("compareTo"), "timeZone": field("timeZone"), "quick": field("quick") },
            "figures": facts.iter().map(|(id, fact)| fact_digest(id, fact)).collect::<Vec<_>>(),
        }),
    );
    Ok(Value::Object(out))
}

async fn summarize_replay(deps: Arc<Deps>, saved: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = require_sub_account(&ctx)?;
    let view = saved.get("drawn").and_then(|d| d.get("view")).cloned().unwrap_or(Value::Null);
    let mut asked = Map::new();
    asked.insert("id".into(), saved.get("dashboardId").cloned().unwrap_or(Value::Null));
    for k in ["period", "compareTo", "timeZone", "quick"] {
        if let Some(v) = view.get(k).filter(|v| !v.is_null()) {
            asked.insert(k.into(), v.clone());
        }
    }
    let SummaryFacts { facts, .. } = summary_facts(&ctx, &deps, &place, &Value::Object(asked)).await?;
    let now: Vec<String> = facts.iter().map(|(id, fact)| fact_digest(id, fact)).collect();
    let drawn = strings(saved.get("drawn").and_then(|d| d.get("figures")));
    if !drawn.iter().all(|d| now.contains(d)) {
        return Err(forbidden(
            "The dashboard, your Role or its figures changed since this summary was written. Nothing was charged. Ask again with a new operation id.",
            None,
        )
        .into());
    }
    Ok(saved)
}

async fn export(_deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = require_sub_account(&ctx)?;
    let (stored, _) = accessible_dashboard(&ctx, &place, &str_in(&input, "id").unwrap_or_default(), false).await?;
    Ok(json!({ "id": stored.id, "name": name_of(&stored), "widgets": widgets_of(&stored).iter().map(portable_input).collect::<Vec<_>>() }))
}

async fn list(_deps: Arc<Deps>, _input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = require_sub_account(&ctx)?;
    Ok(json!({ "dashboards": openable(&ctx, &place).await? }))
}

async fn widget_add(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = require_sub_account(&ctx)?;
    let (stored, access) = accessible_dashboard(&ctx, &place, &str_in(&input, "dashboardId").unwrap_or_default(), true).await?;
    require_edit(access)?;
    version_check(&name_of(&stored), &stored, input.get("version").and_then(Value::as_i64))?;
    let mut before = widgets_of(&stored);
    if before.len() >= 60 {
        return Err(invalid("widget", "A dashboard holds at most 60 widgets.").into());
    }
    let reader = reader(&ctx, &deps)?;
    let given = input.get("widget").cloned().unwrap_or(Value::Null);
    let made = to_widget(&without_id(&given), None, &before, rise_of(&reader, str_of(&given, "metric")), "widget")?;
    let widget = check_widget(&reader, &place, made, "widget", &embed_hosts(Some(&stored)), false).await?;
    before.push(widget);
    let mut next = State::new();
    next.insert("widgets".into(), Value::Array(before));
    Ok(dashboard_out(&save_dashboard(&ctx, &stored, next).await?, access))
}

async fn widget_update(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = require_sub_account(&ctx)?;
    let (stored, access) = accessible_dashboard(&ctx, &place, &str_in(&input, "dashboardId").unwrap_or_default(), true).await?;
    require_edit(access)?;
    version_check(&name_of(&stored), &stored, input.get("version").and_then(Value::as_i64))?;
    let mut widgets = widgets_of(&stored);
    let old = widget_in(&widgets, &str_in(&input, "widgetId").unwrap_or_default())?.clone();
    let mut next = old.as_object().cloned().unwrap_or_default();
    for k in ["title", "metric", "period", "compare", "breakdowns", "filter", "riseIsGood", "dateBy", "columns", "layout"] {
        if let Some(v) = input.get(k) {
            next.insert(k.into(), v.clone());
        }
    }
    let next = Value::Object(next);
    let checked = if same_value(&next, &old) {
        next
    } else {
        let reader = reader(&ctx, &deps)?;
        let saved_filter = same_value(next.get("filter").unwrap_or(&Value::Null), old.get("filter").unwrap_or(&Value::Null));
        check_widget(&reader, &place, next, "", &embed_hosts(Some(&stored)), saved_filter).await?
    };
    let at = widgets.iter().position(|w| w.get("id") == old.get("id")).unwrap_or(0);
    widgets.remove(at);
    let to = input.get("moveTo").and_then(Value::as_u64).map_or(at, |m| m as usize).min(widgets.len());
    widgets.insert(to, checked);
    let mut state = State::new();
    state.insert("widgets".into(), Value::Array(widgets));
    Ok(dashboard_out(&save_dashboard(&ctx, &stored, state).await?, access))
}

pub async fn check_shares(db: &Db, place: &Place, shares: &[Value]) -> Result<Vec<Value>, Error> {
    let mut out = Vec::new();
    for (i, s) in shares.iter().enumerate() {
        let user = s.get("userId").and_then(Value::as_str);
        let role = s.get("roleId").and_then(Value::as_str);
        if user.is_none() == role.is_none() {
            return Err(invalid(format!("shares.{i}"), "Each share names one User or one Role.").into());
        }
        if let Some(user) = user {
            if !user_in_sub_account(db, place, user).await?.ok {
                return Err(invalid(format!("shares.{i}.userId"), "That is an unknown User here: they do not work in this Sub-account.").into());
            }
        }
        if let Some(role) = role {
            if one(db, "SELECT 1 FROM roles WHERE account_id = $1 AND id = $2 AND deleted_at IS NULL", &[text(&place.account_id), text(role)]).await?.is_none() {
                return Err(invalid(format!("shares.{i}.roleId"), "There is no such Role.").into());
            }
        }
        let mut share = Map::new();
        if let Some(user) = user.filter(|u| !u.is_empty()) {
            share.insert("userId".into(), json!(user));
        }
        if let Some(role) = role.filter(|r| !r.is_empty()) {
            share.insert("roleId".into(), json!(role));
        }
        share.insert("access".into(), s.get("access").cloned().unwrap_or(Value::Null));
        out.push(Value::Object(share));
    }
    Ok(out)
}

async fn share_tool(_deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = require_sub_account(&ctx)?;
    let db = db_of(&ctx)?;
    let (stored, access) = accessible_dashboard(&ctx, &place, &str_in(&input, "id").unwrap_or_default(), true).await?;
    if access != Access::Owner && !is_reporting_admin(&ctx, &place).await? {
        return Err(forbidden("Only the creator of a dashboard and Admins change its sharing.", None).into());
    }
    let mut next = State::new();
    if let Some(shares) = input.get("shares").and_then(Value::as_array) {
        next.insert("shares".into(), Value::Array(check_shares(db, &place, shares).await?));
    }
    if let Some(whole) = input.get("wholeSubAccount") {
        next.insert("wholeSubAccount".into(), whole.clone());
    }
    Ok(dashboard_out(&save_dashboard(&ctx, &stored, next).await?, access))
}

async fn default_set(_deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = require_sub_account(&ctx)?;
    let scope = str_in(&input, "scope").unwrap_or_else(|| "me".into());
    let id = str_in(&input, "id");
    let pinned_given = input.get("pinned").and_then(Value::as_array).map(|_| strings(input.get("pinned")));
    let who: Option<String>;
    if scope == "sub-account" {
        if !is_reporting_admin(&ctx, &place).await? {
            return Err(forbidden("Only Admins set the Sub-account's default dashboard.", None).into());
        }
        if pinned_given.is_some() {
            return Err(invalid("pinned", "Pins are your own: set them with scope \"me\".").into());
        }
        if let Some(id) = &id {
            let (stored, _) = accessible_dashboard(&ctx, &place, id, false).await?;
            if stored.state.get("wholeSubAccount") == Some(&Value::Null) {
                return Err(invalid("id", "Share this dashboard with the whole Sub-account before making it its default: dashboards.share with wholeSubAccount \"view\".").into());
            }
        }
        who = None;
    } else {
        who = me(&ctx);
        if who.is_none() {
            return Err(forbidden("Only a User, or an agent acting for one, keeps a default dashboard.", None).into());
        }
        if let Some(id) = &id {
            accessible_dashboard(&ctx, &place, id, false).await?;
        }
        for pin in pinned_given.iter().flatten() {
            accessible_dashboard(&ctx, &place, pin, false).await?;
        }
    }
    let prefs = load_prefs(&ctx, &place, who.as_deref(), false).await?;
    let pinned = match &pinned_given {
        Some(p) => json!(p),
        None => prefs.state.get("pinned").cloned().unwrap_or(Value::Null),
    };
    let dashboard_id = id.map_or(Value::Null, Value::String);
    let mut next = State::new();
    next.insert("dashboardId".into(), dashboard_id.clone());
    next.insert("pinned".into(), pinned.clone());
    let out = json!({ "scope": scope, "dashboardId": dashboard_id, "pinned": pinned });
    let held = json!({ "dashboardId": prefs.state.get("dashboardId").cloned().unwrap_or(Value::Null), "pinned": prefs.state.get("pinned").cloned().unwrap_or(Value::Null) });
    if same_value(&Value::Object(next.clone()), &held) {
        return Ok(kept(&ctx, out));
    }
    let locked = load_prefs(&ctx, &place, who.as_deref(), true).await?;
    update(&ctx, db_of(&ctx)?, &PREFS, &locked, &next).await?;
    Ok(out)
}

async fn theme_tool(_deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = require_sub_account(&ctx)?;
    let (stored, access) = accessible_dashboard(&ctx, &place, &str_in(&input, "id").unwrap_or_default(), true).await?;
    let current = theme_of(&stored);
    let next = if input.get("reset").and_then(Value::as_bool) == Some(true) {
        Value::Null
    } else {
        let accent = str_in(&input, "accent").or_else(|| str_in(&current, "accent")).unwrap_or_default();
        json!({ "accent": to_lower(&accent), "font": input.get("font").cloned().or_else(|| current.get("font").cloned()).unwrap_or(Value::Null) })
    };
    let mut state = State::new();
    state.insert("theme".into(), next);
    Ok(dashboard_out(&save_dashboard(&ctx, &stored, state).await?, access))
}

async fn embeds_tool(_deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = require_sub_account(&ctx)?;
    let (stored, _) = accessible_dashboard(&ctx, &place, &str_in(&input, "id").unwrap_or_default(), true).await?;
    let current = stored.state.get("embeds").cloned().unwrap_or(Value::Null);
    let hosts = match input.get("hosts").and_then(Value::as_array) {
        None => current.get("hosts").cloned().unwrap_or(Value::Null),
        Some(given) => {
            let mut out: Vec<String> = Vec::new();
            for (i, h) in given.iter().enumerate() {
                let host = host_name(h.as_str().unwrap_or(""), &format!("hosts.{i}"))?;
                if !out.contains(&host) {
                    out.push(host);
                }
            }
            json!(out)
        }
    };
    let pass = input.get("passIdentity").cloned().or_else(|| current.get("passIdentity").cloned()).unwrap_or(Value::Null);
    let next = json!({ "passIdentity": pass, "hosts": hosts });
    let mut state = State::new();
    state.insert("embeds".into(), next.clone());
    save_dashboard(&ctx, &stored, state).await?;
    Ok(json!({ "id": stored.id, "passIdentity": pass, "hosts": hosts }))
}

async fn copy(_deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let account_id = ctx.tenant.account_id.clone();
    let here = ctx.tenant.sub_account_id.clone();
    let id = str_in(&input, "id").unwrap_or_default();
    let found = load(db, &DASHBOARD, &account_id, &id, false).await?;
    let Some(from_sub) = found.as_ref().and_then(|f| f.sub_account_id.clone()) else { return Err(not_found().into()) };
    if here.as_ref().is_some_and(|h| *h != from_sub) {
        return Err(not_found().into());
    }
    let from = Place::new(from_sub.clone(), account_id.clone());
    if here.is_none() {
        copy_allowed_in(&ctx, "dashboards.export", &from_sub).await?;
    }
    let (stored, _) = accessible_dashboard(&ctx, &from, &id, false).await?;
    let mut targets: Vec<String> = Vec::new();
    for (i, client) in strings(input.get("toClientIds")).iter().enumerate() {
        let path = format!("toClientIds.{i}");
        let target = copy_target(&ctx, CopyAsk { to: Some(client), from: Some(&from_sub), path: &path, as_tool: None }).await?.unwrap_or_default();
        if !targets.contains(&target) {
            targets.push(target);
        }
    }
    for target in &targets {
        if Some(target) != here.as_ref() {
            copy_allowed_in(&ctx, "dashboards.copy", target).await?;
        }
    }
    let user = me(&ctx);
    let custom = custom_metrics_of(&ctx, &from, &widgets_of(&stored)).await?;
    let widgets = named_widgets(&widgets_of(&stored), &custom);
    let mut copies = Vec::new();
    for client in &targets {
        let there = Place::new(client.clone(), account_id.clone());
        let new = new_id();
        let mut state = State::new();
        state.insert("name".into(), json!(name_of(&stored)));
        state.insert("ownerId".into(), user.clone().map_or(Value::Null, Value::String));
        state.insert("widgets".into(), Value::Array(widgets.clone()));
        state.insert("shares".into(), json!([]));
        state.insert("wholeSubAccount".into(), Value::Null);
        state.insert("theme".into(), stored.state.get("theme").cloned().unwrap_or(Value::Null));
        state.insert("embeds".into(), json!({ "passIdentity": false, "hosts": [] }));
        state.insert("templateId".into(), stored.state.get("templateId").cloned().unwrap_or(Value::Null));
        let mut missing = Vec::new();
        for c in &custom {
            let key = str_of(c, "key").unwrap_or("");
            let row = match custom_id(key) {
                Some(cid) => load_custom(db, &there, cid).await?,
                None => None,
            };
            if row.is_none_or(|r| r.deleted_at.is_some()) {
                missing.push(c.get("name").cloned().unwrap_or(Value::Null));
            }
        }
        let made = insert(db, &DASHBOARD, &account_id, Some(client), &new, &state).await?;
        let line_sub = if Some(client) == here.as_ref() { None } else { Some(Some(client.as_str())) };
        log_line(&ctx, &DASHBOARD, &new, None, (&made.state, 1), line_sub);
        copies.push(json!({ "clientId": client, "dashboardId": new, "missingMetrics": missing }));
    }
    let mut data = Map::new();
    data.insert("dashboardId".into(), json!(stored.id));
    data.insert("copies".into(), Value::Array(copies.clone()));
    ctx.activity.event(BusinessEventInput { type_: "reporting.dashboard.copied".into(), schema_version: 1, sub_account: LinePlace::Unset, record_kind: None, record_id: None, data });
    Ok(json!({ "copies": copies }))
}

pub fn template_out(stored: &Stored) -> Value {
    json!({
        "id": stored.id,
        "name": name_of(stored),
        "accountId": stored.account_id,
        "widgets": widgets_of(stored).iter().map(widget_out).collect::<Vec<_>>(),
        "customMetrics": or_null(&stored.state, "customMetrics"),
    })
}

async fn template_create(_deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = require_sub_account(&ctx)?;
    let (stored, _) = accessible_dashboard(&ctx, &place, &str_in(&input, "dashboardId").unwrap_or_default(), false).await?;
    let custom = custom_metrics_of(&ctx, &place, &widgets_of(&stored)).await?;
    let widgets = named_widgets(&widgets_of(&stored), &custom);
    let id = new_id();
    let mut state = State::new();
    state.insert("name".into(), input.get("name").cloned().unwrap_or(Value::Null));
    state.insert("widgets".into(), Value::Array(widgets));
    state.insert("customMetrics".into(), Value::Array(custom));
    state.insert("createdBy".into(), me(&ctx).map_or(Value::Null, Value::String));
    let made = insert(db_of(&ctx)?, &TEMPLATE, &place.account_id, None, &id, &state).await?;
    log_line(&ctx, &TEMPLATE, &id, None, (&made.state, 1), None);
    Ok(template_out(&made))
}

fn saved_card(stored: &Stored) -> TemplateCard {
    let count = stored.state.get("widgets").and_then(Value::as_array).map_or(0, Vec::len);
    TemplateCard {
        id: stored.id.clone(),
        kind: "dashboard".into(),
        name: name_of(stored),
        description: Some(format!("{count} widget{}.", if count == 1 { "" } else { "s" })),
        category: None,
        tags: Vec::new(),
        source: "saved".into(),
        updated_at: stored.created_at.clone(),
        preview: TemplatePreview::None,
        saved: None,
    }
}

fn built_in_card(d: &Value) -> TemplateCard {
    let titles: Vec<&str> = d.get("widgets").and_then(Value::as_array).map(|ws| ws.iter().filter_map(|w| str_of(w, "title")).collect()).unwrap_or_default();
    TemplateCard {
        id: str_of(d, "id").unwrap_or("").to_owned(),
        kind: "dashboard".into(),
        name: str_of(d, "name").unwrap_or("").to_owned(),
        description: str_of(d, "description").map(str::to_owned),
        category: None,
        tags: Vec::new(),
        source: "built-in".into(),
        updated_at: None,
        preview: text_preview(Some(&titles.join(", "))),
        saved: None,
    }
}

fn matches(card: &TemplateCard, input: &Value) -> bool {
    card_matches(card, input.get("query").and_then(Value::as_str), input.get("category").and_then(Value::as_str), input.get("source").and_then(Value::as_str))
}

async fn template_list(_deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let account_id = ctx.tenant.account_id.clone();
    let saved: Vec<Stored> = load_where(db_of(&ctx)?, &TEMPLATE, &account_id, "deleted_at IS NULL", Vec::new(), Some("lower(name), id")).await?.into_iter().filter(|s| matches(&saved_card(s), &input)).collect();
    let built_ins: Vec<&Value> = BUILT_IN_DASHBOARDS.iter().filter(|d| matches(&built_in_card(d), &input)).collect();
    let cards: Vec<Value> = saved.iter().map(saved_card).chain(built_ins.iter().map(|d| built_in_card(d))).map(|c| serde_json::to_value(c).unwrap_or(Value::Null)).collect();
    Ok(json!({
        "templates": saved.iter().map(template_out).collect::<Vec<_>>(),
        "builtIns": built_ins.iter().map(|d| json!({ "id": d.get("id"), "name": d.get("name"), "description": d.get("description"), "widgets": d.get("widgets") })).collect::<Vec<_>>(),
        "cards": cards,
        "nextCursor": null,
    }))
}

fn compare_to() -> Schema {
    compare().optional().describe("What each widget that compares is compared with: the period before it (the default) or the same period a year earlier.")
}

fn built_in_out() -> Schema {
    z::object([("id", z::string()), ("name", z::string()), ("description", z::string()), ("widgets", z::array(widget_input()))])
}

fn ai_estimate() -> CostEstimate {
    CostEstimate { amount_micros: AI_REPLY_ESTIMATE.amount_micros, currency: AI_REPLY_ESTIMATE.currency.into(), description: AI_REPLY_ESTIMATE.description.into() }
}

pub fn tools(deps: &Arc<Deps>) -> Vec<Tool> {
    let perm = |action| Permission { module: MODULE, action };
    let name_schema = || z::string().trim().min(1).max(200);
    let summarizing = deps.clone();
    vec![
        record_tool(Tool {
            name: "dashboards.create",
            title: "Create a dashboard",
            description: "A dashboard of widgets over Metrics: numbers, charts, tables, headings, text, images, embedded https pages, and live lists (upcoming-bookings from calendars.bookings.list, unread-conversations from conversations.list, my-tasks from tasks.list, low-stock from payments.inventory.low, each showing the viewer the rows they may see). It is private to you until you share it.",
            input: z::object([("name", name_schema()), ("widgets", z::array(widget_input()).max(60).optional())]),
            output: dashboard(),
            tables: vec![DASHBOARD.table],
            action_class: ActionClass::Reversible,
            permission: perm(RoleAction::Create),
            copy: configuration(),
            examples: vec![
                json!({ "name": "Leads", "widgets": [{ "type": "number", "title": "New Contacts", "metric": "contacts.new" }] }),
                json!({ "name": "Sales" }),
            ],
            handler: using(deps, create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "dashboards.update",
            title: "Change a dashboard",
            description: "Renames a dashboard or replaces its widgets, in order; a widget given with its id keeps it. Give the version you saw: a newer one refuses the save and shows what changed.",
            input: z::object([("id", ID.clone()), ("version", z::number().int().optional()), ("name", name_schema().optional()), ("widgets", z::array(widget_input()).max(60).optional())]),
            output: dashboard(),
            tables: vec![DASHBOARD.table],
            action_class: ActionClass::Reversible,
            permission: perm(RoleAction::Edit),
            copy: configuration(),
            examples: vec![json!({ "id": EXAMPLE_ID, "name": "Sales" })],
            handler: using(deps, update_tool),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "dashboards.delete",
            title: "Delete a dashboard",
            description: "Moves a dashboard to the trash. Only its creator or an Admin may.",
            input: z::object([("id", ID.clone())]),
            output: dashboard(),
            tables: vec![DASHBOARD.table],
            action_class: ActionClass::Reversible,
            permission: perm(RoleAction::Delete),
            copy: configuration(),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: using(deps, remove),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "dashboards.get",
            title: "Open a dashboard",
            description: "Opens a dashboard with every widget's figure as you may see it, for the dashboard's period or one you give, in the Sub-account's time zone or yours, with quick filters (owner, source, Calendar) on the widgets whose Metric allows them, and the widgets that compare compared with the period before or the same period a year earlier. With no id, opens your default, else the Sub-account's, else the first you may open; with none to open (a new business has none yet), answers dashboard null and no figures.",
            input: z::object([
                ("id", ID.clone().optional()),
                ("period", json_param(period()).optional()),
                ("compareTo", compare_to()),
                ("timeZone", known_time_zone().optional()),
                ("quick", json_param(quick_filters()).optional()),
            ]),
            output: z::object([("dashboard", dashboard().nullable()), ("figures", z::array(widget_figure()))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: perm(RoleAction::View),
            examples: vec![json!({ "id": EXAMPLE_ID }), json!({})],
            handler: using(deps, get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "dashboards.preview",
            title: "Preview a dashboard",
            description: "Draws widgets as a dashboard shows them, every figure as you may see it, and saves nothing: a template before anyone makes it, or widgets before you add them. Takes dashboards.create's widgets and dashboards.get's period, comparison, time zone and quick filters.",
            input: z::object([
                (
                    "widgets",
                    z::preprocess(
                        |v, _| match v {
                            None => None,
                            Some(Value::Array(a)) => Some(Value::Array(a)),
                            Some(other) => Some(Value::Array(vec![other])),
                        },
                        z::array(json_param(widget_input())).min(1).max(60),
                    ),
                ),
                ("period", json_param(period()).optional()),
                ("compareTo", compare_to()),
                ("timeZone", known_time_zone().optional()),
                ("quick", json_param(quick_filters()).optional()),
            ]),
            output: z::object([("widgets", z::array(widget())), ("figures", z::array(widget_figure()))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: perm(RoleAction::View),
            examples: vec![json!({ "widgets": [{ "type": "number", "title": "New Contacts", "metric": "contacts.new" }], "period": { "preset": "this-month" } })],
            handler: using(deps, preview),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "dashboards.summarize",
            title: "Summarise a dashboard with AI",
            description: "A short summary in plain words of what a dashboard's widgets show you for its period, or one you give (with dashboards.get's comparison, time zone and quick filters): what went up and what went down against the period before (or the same period a year earlier), what stands out, and any next steps the figures suggest (at most two), in the Sub-account's language. Only the figures you may see are read, each compared with its earlier period; a widget whose Metric your Role may not read, or that cannot be drawn, is left out and never sent, as are headings, text, pictures, embedded pages and live lists. It needs your own right to use AI (create in AI) beside view in Reporting. Each ask runs the model again, charged to the Wallet as AI, and is refused when drafting is switched off or the Wallet cannot cover it. A dashboard with no figure you can see is refused before anything is charged. The answer is kept only to answer the same ask again (its operation id), and only while you can still read every figure it was written from as it was: after the dashboard's share, your Role or its figures changed, that replay is refused with nothing charged, and you ask again with a new operation id.",
            input: z::object([
                ("id", ID.clone()),
                ("period", period().optional()),
                ("compareTo", compare().optional().describe("What each figure is compared with: the period before it (the default) or the same period a year earlier.")),
                ("timeZone", known_time_zone().optional()),
                ("quick", quick_filters().optional()),
            ]),
            output: summary_out(),
            tables: vec!["ai_calls", "ai_cache"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::None { none: "A summary changes nothing, and what the model call cost stays charged.", leaves: vec![] },
            spends: Some(Spends { estimate: at_account_price(vec![(madops_base::pricing::NEON_ITEM, 1.0)], ai_estimate()), reserve: None, when_refused: None, named: None }),
            permission: perm(RoleAction::View),
            includes: vec!["ai.gateway.call", "settings.get"],
            copy: CopyRule::not_applicable("A summary is written for the one who asks, and kept only to answer that ask again."),
            examples: vec![json!({ "id": EXAMPLE_ID }), json!({ "id": EXAMPLE_ID, "period": { "preset": "last-month" }, "compareTo": "previous-year" })],
            answer_replay: Some(Arc::new(move |saved, ctx, _input| Box::pin(summarize_replay(summarizing.clone(), saved, ctx)))),
            handler: using(deps, summarize),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "dashboards.export",
            title: "Export a dashboard",
            description: "A dashboard's definition as another Sub-account can take it (dashboards.create's input): its name and widgets with their layout and plain-value filters, never a figure or an id of this Sub-account (a Record, User, Calendar, number or file). Shared items and Snapshots copy dashboards through it.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("id", ID.clone()), ("name", z::string()), ("widgets", z::array(widget_input()))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: perm(RoleAction::View),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: using(deps, export),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "dashboards.list",
            title: "List dashboards",
            description: "The dashboards you may open: your own, those shared with you or your Role, and those shared with the whole Sub-account. Your pins come first, in your order.",
            input: z::object(Vec::<(&str, Schema)>::new()),
            output: z::object([(
                "dashboards",
                z::array(z::object([("id", ID.clone()), ("name", z::string()), ("access", z::enumeration(&["owner", "edit", "view"])), ("pinned", z::boolean()), ("isDefault", z::boolean())])),
            )]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: perm(RoleAction::View),
            examples: vec![json!({})],
            handler: using(deps, list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "dashboards.widgets.add",
            title: "Add a widget",
            description: "Adds a widget to a dashboard: a figure, chart or table over a Metric, a heading, text, an image, an embedded https page, or a live list (upcoming-bookings, unread-conversations, my-tasks or low-stock: read their rows with calendars.bookings.list, conversations.list, tasks.list or payments.inventory.low). Placed after the last widget unless you give its place.",
            input: z::object([("dashboardId", ID.clone()), ("version", z::number().int().optional()), ("widget", widget_input())]),
            output: dashboard(),
            tables: vec![DASHBOARD.table],
            action_class: ActionClass::Reversible,
            permission: perm(RoleAction::Edit),
            copy: configuration(),
            examples: vec![
                json!({ "dashboardId": EXAMPLE_ID, "widget": { "type": "number", "title": "New Contacts", "metric": "contacts.new" } }),
                json!({ "dashboardId": EXAMPLE_ID, "widget": { "type": "heading", "title": "This month" } }),
            ],
            handler: using(deps, widget_add),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "dashboards.widgets.update",
            title: "Change a widget",
            description: "Changes one widget: its title, Metric, period, comparison, breakdowns, filter, whether a rise is good, the day its appointments count on, a table's columns, its place on the grid, or its place in the order (moveTo).",
            input: z::object([
                ("dashboardId", ID.clone()),
                ("widgetId", ID.clone()),
                ("version", z::number().int().optional()),
                ("title", z::string().max(200).optional()),
                ("metric", metric_key().optional()),
                ("period", period().nullable().optional()),
                ("compare", z::boolean().optional()),
                ("breakdowns", z::array(z::string()).max(3).optional()),
                ("filter", FILTER.clone().nullable().optional()),
                ("riseIsGood", z::boolean().optional()),
                ("dateBy", counted_by().optional()),
                ("columns", z::array(z::string()).max(50).optional()),
                ("layout", layout().optional()),
                ("moveTo", z::number().int().min(0).optional()),
            ]),
            output: dashboard(),
            tables: vec![DASHBOARD.table],
            action_class: ActionClass::Reversible,
            permission: perm(RoleAction::Edit),
            copy: configuration(),
            examples: vec![json!({ "dashboardId": EXAMPLE_ID, "widgetId": EXAMPLE_ID, "title": "Leads" })],
            handler: using(deps, widget_update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "dashboards.share",
            title: "Share a dashboard",
            description: "Replaces who a dashboard is shared with (Users and Roles, each to view or edit), or shares it with the whole Sub-account. Only its creator and Admins change sharing.",
            input: z::object([("id", ID.clone()), ("shares", z::array(share()).max(200).optional()), ("wholeSubAccount", z::enumeration(&["view", "edit"]).nullable().optional())]),
            output: dashboard(),
            tables: vec![DASHBOARD.table],
            action_class: ActionClass::Reversible,
            permission: perm(RoleAction::View),
            copy: configuration(),
            examples: vec![json!({ "id": EXAMPLE_ID, "wholeSubAccount": "view" }), json!({ "id": EXAMPLE_ID, "shares": [{ "userId": EXAMPLE_ID, "access": "view" }] })],
            handler: using(deps, share_tool),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "dashboards.default.set",
            title: "Set the default dashboard",
            description: "Your own default dashboard and pins (scope 'me'), which change nothing anyone else sees; or, for Admins, the Sub-account's default for Users with none of their own (scope 'sub-account'), which must be shared with the whole Sub-account. A null id clears the default.",
            input: z::object([("id", ID.clone().nullable()), ("scope", z::enumeration(&["me", "sub-account"]).default(json!("me"))), ("pinned", z::array(ID.clone()).max(100).optional())]),
            output: z::object([("scope", z::enumeration(&["me", "sub-account"])), ("dashboardId", ID.clone().nullable()), ("pinned", z::array(ID.clone()))]),
            tables: vec![PREFS.table],
            action_class: ActionClass::Reversible,
            permission: perm(RoleAction::View),
            copy: configuration(),
            examples: vec![json!({ "id": null }), json!({ "id": EXAMPLE_ID, "scope": "me", "pinned": [EXAMPLE_ID] })],
            handler: using(deps, default_set),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "dashboards.theme.update",
            title: "Change a dashboard's theme",
            description: "Sets one dashboard's accent colour or font; other dashboards keep their Brand's theme. reset puts it back to the Brand's.",
            input: z::object([("id", ID.clone()), ("accent", z::string().regex_flags("^#[0-9a-f]{6}$", "i", None).optional()), ("font", z::string().max(100).optional()), ("reset", z::boolean().optional())]),
            output: dashboard(),
            tables: vec![DASHBOARD.table],
            action_class: ActionClass::Reversible,
            permission: perm(RoleAction::ManageSettings),
            copy: configuration(),
            examples: vec![json!({ "id": EXAMPLE_ID, "accent": "#0b7a75" }), json!({ "id": EXAMPLE_ID, "reset": true })],
            handler: using(deps, theme_tool),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "dashboards.embeds.settings.update",
            title: "Set what embedded pages receive",
            description: "Whether a dashboard's embedded pages receive the viewer's and the Sub-account's ids and names, and which outside hosts it may embed.",
            input: z::object([("id", ID.clone()), ("passIdentity", z::boolean().optional()), ("hosts", z::array(z::string().max(253)).max(50).optional())]),
            output: z::object([("id", ID.clone()), ("passIdentity", z::boolean()), ("hosts", z::array(z::string()))]),
            tables: vec![DASHBOARD.table],
            action_class: ActionClass::Reversible,
            permission: perm(RoleAction::ManageSettings),
            copy: configuration(),
            examples: vec![json!({ "id": EXAMPLE_ID, "passIdentity": true })],
            handler: using(deps, embeds_tool),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "dashboards.copy",
            title: "Copy a dashboard to Sub-accounts",
            description: "Copies a dashboard: its widgets, layout and plain-value filters, never a figure, Record, User, Calendar or number of its own Sub-account. In its own Sub-account, or, at Account scope (without a Sub-account), into each chosen Sub-account you reach (toClientIds), finding the dashboard in any of them. missingMetrics names the custom Metrics a receiver lacks; those widgets say so instead of showing a figure. The copies are one change, each line in its own Sub-account, so one undo takes them all back.",
            input: z::object([("id", ID.clone()), ("toClientIds", z::array(ID.clone()).min(1).max(100))]),
            output: z::object([("copies", z::array(z::object([("clientId", ID.clone()), ("dashboardId", ID.clone()), ("missingMetrics", z::array(z::string()))])))]),
            tables: vec![DASHBOARD.table],
            action_class: ActionClass::Reversible,
            scope: ToolScope::Either,
            permission: perm(RoleAction::Create),
            copy: configuration(),
            examples: vec![json!({ "id": EXAMPLE_ID, "toClientIds": [EXAMPLE_ID] })],
            handler: using(deps, copy),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "dashboard-templates.create",
            title: "Save a dashboard as a template",
            description: "Saves a dashboard's widgets and layout as a template of the Account, so every Sub-account can build dashboards and reports from it. Filters keep plain values only, and the custom Metrics its widgets use are named so a receiver can tell what it lacks.",
            input: z::object([("dashboardId", ID.clone()), ("name", name_schema())]),
            output: template(),
            tables: vec![TEMPLATE.table],
            action_class: ActionClass::Reversible,
            permission: perm(RoleAction::Create),
            copy: configuration(),
            examples: vec![json!({ "dashboardId": EXAMPLE_ID, "name": "Monthly overview" })],
            handler: using(deps, template_create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "dashboard-templates.list",
            title: "List dashboard templates",
            description: "Use this to find a dashboard to start from: the Account's saved dashboard templates (templates) and our ready-made ones (builtIns, each with the widgets dashboards.create takes), both also as template cards (cards: source saved or built-in). Every Sub-account of the Account reads the same list.",
            scope: ToolScope::Either,
            input: template_list_input(),
            output: z::object([("templates", z::array(template())), ("builtIns", z::array(built_in_out()))]).extend(template_cards_page().shape().map(<[(String, Schema)]>::to_vec).unwrap_or_default().iter().map(|(k, s)| (k.as_str(), s.clone()))),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: perm(RoleAction::View),
            copy: configuration(),
            examples: vec![json!({}), json!({ "source": "built-in" })],
            handler: using(deps, template_list),
            ..Tool::default()
        }),
    ]
}
