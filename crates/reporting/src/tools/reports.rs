// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use madops_base::context::{BusinessEventInput, CallResult, ChangeLine, Ctx, NestedCallOptions, Place as LinePlace, kept};
use madops_base::db::{Db, Param, database_now};
use madops_base::error::{Error, ErrorCode, NeedsPerson, ToolError};
use madops_base::ids::new_id;
use madops_base::indexmap::{IndexMap, IndexSet};
use madops_base::js::{date_parse, truthy};
use madops_base::json::{iso_ms, js_number, same_value, stringify};
use madops_base::kit::not_by_a_person;
use madops_base::record::attachments::{CreatedBy, FileOwner, OwnedFile, add_owned_file};
use madops_base::record::csv::{csv_cell, csv_file};
use madops_base::record::exports::{ExportFound, ExportHolds, FindExport, HeldKeys, MadeBy, export_owner, holds_json, needs_export_approval, read_holds};
use madops_base::record::country::place_language;
use madops_base::record::{EXAMPLE_ID, ID, Place, acting_user, configuration, db_of, forbidden, invalid, json_object, json_param, list_param, may_do, not_found, one, record_tool, rows, text, user_in_sub_account};
use madops_base::seams::copying::{CopyAsk, copy_target};
use madops_base::seams::declared::reporting::MetricSource;
use madops_base::shared::js::cmp16;
use madops_base::shared::recurrence::{RecurrenceBeside, RecurrenceStart, next_recurrence, parse_recurrence};
use madops_base::shared::wall_clock::{add_days, dates_within};
use madops_base::shared::words::labelled;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, ToolScope};
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};

use crate::across::{SCHEDULE_STATUSES, schedules_across, section_title};
use crate::common::{MODULE, Reader, here_of, is_reporting_admin, language_at, me, places_of, reader_of, require_sub_account, schedule_subject};
use crate::deps::{Deps, using};
use crate::engine::{Ask, FigureReads, Page, column_values, figure_reads, records_behind, resolve_metric, zone_of};
use crate::files::{Kind, Part, csv_of, day_words, figure_words, is_nothing, pdf_of, theme_of};
use crate::names::{column_words, row_names};
use crate::period::{iso_span, resolve_period};
use crate::runs::keep_run;
use madops_base::shared::wall_clock::{known_time_zone, time_zone};
use crate::schemas::{
    LIBRARY, client_recipients, compare, figure, period, quick_filters, recipients, recurrence, report, rollup_clients, schedule, section_input, section_result as section_result_schema, share, };
use crate::store::{REPORT, SCHEDULE, State, Stored, TEMPLATE, insert, load, log_line, save, update};
use crate::tools::dashboards::{Access, access_of, accessible_dashboard, check_shares, view_options, view_zone};
use crate::widgets::{LIVE_LISTS, QUICK, ViewOptions, WORDS, check_widget, counted_by, default_period, figure_for, filter_for, rise_of, str_of, strings, titled, to_widget, widget_out};
use crate::words::{said, say};

pub const EXPORT_OWNER: &str = "report-export";
const PLACE_TOOL: &str = "reports.schedules.place";

fn figure_section(title: &str, widget: Value) -> Value {
    json!({ "kind": "figure", "title": title, "widget": widget })
}

fn ads_report(title: &str, network: &str) -> Vec<Value> {
    let filter = json!({ "field": "network", "op": "is", "value": network });
    let figure = |name: &str, metric: &str| figure_section(name, json!({ "type": "number", "metric": metric, "filter": filter }));
    let trend = |name: &str, metric: &str| figure_section(name, json!({ "type": "line", "metric": metric, "filter": filter }));
    let table = |name: &str, metric: &str, by: &str| figure_section(name, json!({ "type": "table", "metric": metric, "breakdowns": [by], "filter": filter }));
    vec![
        json!({ "kind": "heading", "title": title }),
        trend("Impressions", "ads.impressions"),
        trend("Clicks", "ads.clicks"),
        trend("Conversions", "ads.conversions"),
        figure("Amount spent", "ads.spend"),
        figure("Average CPC", "ads.cpc"),
        figure("Cost per conversion", "ads.cost-per-conversion"),
        figure("Conversion rate", "ads.conversion-rate"),
        figure("CTR", "ads.ctr"),
        figure("Leads", "ads.leads"),
        figure("Cost per lead", "ads.cost-per-lead"),
        figure("New Contacts", "ads.new-contacts"),
        figure("Revenue", "ads.revenue"),
        figure("ROI", "ads.roi"),
        figure("Buyers", "ads.sales"),
        figure("Cost per buyer", "ads.cost-per-sale"),
        table("Spend by Ad campaign", "ads.spend", "adCampaignId"),
        table("Revenue by Ad campaign", "ads.revenue", "adCampaignId"),
        table("ROI by Ad campaign", "ads.roi", "adCampaignId"),
        table("Buyers by Ad campaign", "ads.sales", "adCampaignId"),
        table("Cost per buyer by Ad campaign", "ads.cost-per-sale", "adCampaignId"),
        table("Clicks by Ad campaign", "ads.clicks", "adCampaignId"),
        table("Leads by Ad campaign", "ads.leads", "adCampaignId"),
        table("Spend by Ad set", "ads.spend", "adSetId"),
        table("Spend by ad", "ads.spend", "adId"),
    ]
}

pub static LIBRARY_SECTIONS: LazyLock<HashMap<&'static str, Vec<Value>>> = LazyLock::new(|| {
    let mut out = HashMap::new();
    out.insert(
        "monthly-summary",
        vec![
            figure_section("New Contacts", json!({ "type": "number", "metric": "contacts.new" })),
            figure_section("Appointments", json!({ "type": "number", "metric": "calendars.bookings" })),
            figure_section("Calls", json!({ "type": "number", "metric": "calls.count" })),
            figure_section("Messages received", json!({ "type": "number", "metric": "conversations.messages-received" })),
            figure_section("Won revenue", json!({ "type": "number", "metric": "opportunities.won-revenue" })),
            figure_section("Net sales", json!({ "type": "number", "metric": "payments.net" })),
            figure_section("New reviews", json!({ "type": "number", "metric": "reputation.reviews" })),
        ],
    );
    out.insert(
        "weekly-calls",
        vec![
            figure_section("Calls by status", json!({ "type": "bar", "metric": "calls.count", "breakdowns": ["status"] })),
            figure_section("Answer rate", json!({ "type": "number", "metric": "calls.answer-rate" })),
        ],
    );
    out.insert(
        "appointments",
        vec![
            figure_section("Appointments by status", json!({ "type": "bar", "metric": "calendars.bookings", "breakdowns": ["status"] })),
            figure_section("Contacts who booked", json!({ "type": "number", "metric": "calendars.unique-bookers", "dateBy": "booked" })),
        ],
    );
    out.insert(
        "attribution",
        vec![
            figure_section("New Contacts by source", json!({ "type": "bar", "metric": "contacts.new", "breakdowns": ["source"] })),
            figure_section("Net sales by source", json!({ "type": "bar", "metric": "payments.net", "breakdowns": ["source"] })),
            figure_section("Won revenue by source", json!({ "type": "bar", "metric": "opportunities.won-revenue", "breakdowns": ["source"] })),
        ],
    );
    out.insert(
        "staff",
        vec![
            json!({ "kind": "heading", "title": "Staff" }),
            figure_section("Appointments by staff member", json!({ "type": "bar", "metric": "calendars.bookings", "breakdowns": ["userId"] })),
            figure_section("Calls by staff member", json!({ "type": "bar", "metric": "calls.count", "breakdowns": ["userId"] })),
            figure_section("Talk time by staff member", json!({ "type": "bar", "metric": "calls.talk-seconds", "breakdowns": ["userId"] })),
            figure_section("Won revenue by owner", json!({ "type": "bar", "metric": "opportunities.won-revenue", "breakdowns": ["ownerId"] })),
        ],
    );
    out.insert("meta-ads", ads_report("Facebook and Instagram ads", "meta-ads"));
    out.insert("google-ads", ads_report("Google Ads", "google-ads"));
    out
});

fn get(v: &Value, key: &str) -> Value {
    v.get(key).cloned().unwrap_or(Value::Null)
}

fn js_string(v: Option<&Value>) -> String {
    match v {
        None => "undefined".into(),
        Some(Value::Null) => "null".into(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => js_number(n.as_f64().unwrap_or(0.0)),
        Some(other) => stringify(other),
    }
}

fn sections_of(stored: &Stored) -> Vec<Value> {
    stored.state.get("sections").and_then(Value::as_array).cloned().unwrap_or_default()
}

fn title_said(language: &str, title: &Value) -> Value {
    title.as_str().map_or(Value::Null, |title| json!(said(language, title)))
}

fn section_out(language: &str, s: &Value) -> Value {
    let widget = s.get("widget").filter(|w| w.is_object()).map_or(Value::Null, widget_out);
    json!({ "id": get(s, "id"), "kind": get(s, "kind"), "title": title_said(language, &s["title"]), "widget": widget, "text": get(s, "text") })
}

fn report_out(language: &str, stored: &Stored) -> Value {
    let s = &stored.state;
    json!({
        "id": stored.id,
        "name": said(language, &js_string(s.get("name"))),
        "version": stored.version,
        "ownerId": s.get("ownerId").cloned().unwrap_or(Value::Null),
        "sections": sections_of(stored).iter().map(|s| section_out(language, s)).collect::<Vec<_>>(),
        "period": s.get("period").cloned().unwrap_or(Value::Null),
        "compare": s.get("compare").is_some_and(truthy),
        "shares": s.get("shares").cloned().unwrap_or(Value::Null),
        "createdAt": stored.created_at.clone().unwrap_or_else(|| iso_ms(0)),
        "deletedAt": s.get("deletedAt").cloned().unwrap_or(Value::Null),
    })
}

async fn shown(ctx: &Ctx, stored: &Stored) -> Result<Value, Error> {
    Ok(report_out(language_at(db_of(ctx)?, &ctx.tenant.account_id, here_of(ctx).as_ref()).await?, stored))
}

async fn account_admin(ctx: &Ctx) -> Result<bool, Error> {
    let Some(user) = acting_user(&ctx.tenant) else { return Ok(false) };
    let row = one(db_of(ctx)?, "SELECT built_in FROM account_user_roles WHERE account_id = $1 AND user_id = $2", &[text(&ctx.tenant.account_id), text(&user)]).await?;
    let built_in = row.and_then(|r| r.str("built_in"));
    Ok(matches!(built_in.as_deref(), Some("owner" | "admin")))
}

async fn report_access(ctx: &Ctx, stored: &Stored, admin: &mut Option<bool>) -> Result<Option<Access>, Error> {
    let owner = stored.state.get("ownerId").and_then(Value::as_str).map(str::to_owned);
    if let Some(here) = here_of(ctx) {
        let mut shared = Map::new();
        shared.insert("ownerId".into(), owner.map_or(Value::Null, Value::String));
        shared.insert("shares".into(), stored.state.get("shares").cloned().unwrap_or(Value::Null));
        return access_of(ctx, &here, &shared).await;
    }
    if owner.is_some() && owner == me(ctx) {
        return Ok(Some(Access::Owner));
    }
    let is_admin = match admin {
        Some(known) => *known,
        None => {
            let found = account_admin(ctx).await?;
            *admin = Some(found);
            found
        }
    };
    Ok(is_admin.then_some(Access::Edit))
}

pub async fn accessible_report(ctx: &Ctx, id: &str, lock: bool) -> Result<(Stored, Access), Error> {
    let stored = load(db_of(ctx)?, &REPORT, &ctx.tenant.account_id, id, lock).await?;
    let Some(stored) = stored.filter(|s| s.sub_account_id == ctx.tenant.sub_account_id && s.state.get("deletedAt").is_some_and(Value::is_null)) else {
        return Err(not_found().into());
    };
    let Some(access) = report_access(ctx, &stored, &mut None).await? else { return Err(not_found().into()) };
    Ok((stored, access))
}

fn present<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    v.get(key).filter(|x| !x.is_null())
}

pub async fn to_sections(ctx: &Ctx, deps: &Deps, inputs: &[Value], before: &[Value], check: bool) -> Result<Vec<Value>, Error> {
    let reader = reader_of(ctx, deps.registry(), Some(deps.rollups.clone()), None)?;
    let here = here_of(ctx);
    let mut out = Vec::new();
    for (i, s) in inputs.iter().enumerate() {
        let sid = s.get("id").filter(|v| !v.is_null());
        let old = sid.and_then(|id| before.iter().find(|b| b.get("id") == Some(id)));
        if sid.is_some() && old.is_none() {
            return Err(invalid(format!("sections.{i}.id"), "That section is not in this report.").into());
        }
        let mut widget = Value::Null;
        if str_of(s, "kind") == Some("figure") {
            let old_widget = old.and_then(|o| o.get("widget")).filter(|w| w.is_object());
            let given = match s.get("widget") {
                Some(w) => Some(w.clone()),
                None => old_widget.map(|w| {
                    let mut copy = w.as_object().cloned().unwrap_or_default();
                    for k in ["title", "metric"] {
                        if copy.get(k).is_some_and(Value::is_null) {
                            copy.shift_remove(k);
                        }
                    }
                    Value::Object(copy)
                }),
            };
            let Some(given) = given else { return Err(invalid(format!("sections.{i}.widget"), "A figure section needs its widget: the Metric it shows.").into()) };
            let mut stripped = given.as_object().cloned().unwrap_or_default();
            stripped.shift_remove("id");
            widget = to_widget(&Value::Object(stripped), old_widget, &[], rise_of(&reader, str_of(&given, "metric")), "widget")?;
            if check && s.get("widget").is_some() {
                match &here {
                    Some(here) => widget = check_widget(&reader, here, widget, &format!("sections.{i}.widget"), &[], false).await?,
                    None => {
                        if let Some(metric) = str_of(&widget, "metric").filter(|m| !m.is_empty()) {
                            if !reader.registry.contains_key(metric) {
                                return Err(invalid(format!("sections.{i}.widget.metric"), format!("There is no Metric \"{metric}\" at Account level.")).into());
                            }
                        }
                    }
                }
            }
        }
        let pick = |k: &str| present(s, k).or_else(|| old.and_then(|o| present(o, k))).cloned().unwrap_or(Value::Null);
        out.push(json!({
            "id": old.and_then(|o| o.get("id")).cloned().unwrap_or_else(|| json!(new_id())),
            "kind": get(s, "kind"),
            "title": pick("title"),
            "widget": widget,
            "text": pick("text"),
        }));
    }
    Ok(out)
}

pub async fn section_result(reader: &Reader, places: &[Place], section: &Value, period: &Value, compare: bool, time_zone: Option<&str>, compare_to: Option<&str>) -> Result<Value, Error> {
    let mut out = Map::new();
    out.insert("sectionId".into(), get(section, "id"));
    out.insert("title".into(), title_said(reader.language(places).await?, &section["title"]));
    let widget = section.get("widget").filter(|w| w.is_object());
    let (Some(place), Some(widget), Some("figure")) = (places.first(), widget, str_of(section, "kind")) else {
        out.insert("state".into(), json!("static"));
        out.insert("problem".into(), Value::Null);
        out.insert("result".into(), Value::Null);
        return Ok(Value::Object(out));
    };
    let mut drawn = widget.as_object().cloned().unwrap_or_default();
    let compares = drawn.get("compare").is_some_and(truthy) || compare;
    drawn.insert("compare".into(), json!(compares));
    if drawn.get("period").is_none_or(Value::is_null) {
        drawn.insert("period".into(), period.clone());
    }
    let options = ViewOptions { time_zone: time_zone.map(str::to_owned), places: Some(places.to_vec()), compare_to: compare_to.map(str::to_owned), ..ViewOptions::default() };
    match figure_for(reader, place, &Value::Object(drawn), &options).await {
        Ok(figure) => {
            out.insert("state".into(), get(&figure, "state"));
            out.insert("problem".into(), get(&figure, "problem"));
            out.insert("result".into(), get(&figure, "result"));
        }
        Err(Error::Tool(e)) if e.code == ErrorCode::Forbidden => {
            out.insert("state".into(), json!("missing-metric"));
            out.insert("problem".into(), json!(e.message));
            out.insert("result".into(), Value::Null);
        }
        Err(e) => return Err(e),
    }
    Ok(Value::Object(out))
}

pub fn next_run(rule: &Value, now: i64) -> Result<Option<String>, ToolError> {
    let read = parse_recurrence(rule.get("rule").and_then(Value::as_str).unwrap_or(""), &RecurrenceBeside::default()).map_err(|problem| invalid("rule.rule", problem.message))?;
    let start = RecurrenceStart {
        date: str_of(rule, "startsOn").unwrap_or("").to_owned(),
        time: str_of(rule, "startsAt").unwrap_or("08:00").to_owned(),
        time_zone: str_of(rule, "timeZone").unwrap_or("").to_owned(),
    };
    Ok(next_recurrence(&read, &start, now + 1).map(|next| iso_ms(next.at)))
}

pub fn schedule_out(stored: &Stored) -> Value {
    let s = &stored.state;
    let or_null = |k: &str| s.get(k).cloned().unwrap_or(Value::Null);
    json!({
        "id": stored.id,
        "reportId": js_string(s.get("reportId")),
        "rule": or_null("rule"),
        "recipients": or_null("recipients"),
        "clients": or_null("clients"),
        "clientIds": or_null("clientIds"),
        "status": or_null("status"),
        "requesterId": or_null("requesterId"),
        "unsubscribed": or_null("unsubscribed"),
        "nextRunAt": or_null("nextRunAt"),
    })
}

async fn check_recipients(db: &Db, place: Option<&Place>, recipients: &Value, path: &str) -> Result<(), Error> {
    if recipients.get("admins").and_then(Value::as_bool) == Some(true) && place.is_none() {
        return Err(invalid(format!("{path}.admins"), "A Sub-account's Owner and Admins receive its own schedules; an Account schedule names its recipients.").into());
    }
    for (i, user) in strings(recipients.get("userIds")).iter().enumerate() {
        let ok = match place {
            Some(place) => user_in_sub_account(db, place, user).await?.ok,
            None => one(db, "SELECT 1 FROM users WHERE account_id = tenancy.account_id() AND id = $1 AND deactivated_at IS NULL", &[text(user)]).await?.is_some(),
        };
        if !ok {
            return Err(invalid(format!("{path}.userIds.{i}"), "That is not a User of this Sub-account.").into());
        }
    }
    Ok(())
}

async fn check_clients(ctx: &Ctx, clients: &[Value]) -> Result<(), Error> {
    let db = db_of(ctx)?;
    for (i, c) in clients.iter().enumerate() {
        let path = format!("clients.{i}.clientId");
        let Some(sub) = copy_target(ctx, CopyAsk { to: str_of(c, "clientId"), from: ctx.tenant.sub_account_id.as_deref(), path: &path, as_tool: None }).await? else {
            return Err(not_found().into());
        };
        let there = Place::new(sub, ctx.tenant.account_id.clone());
        if !may_do(ctx, &there, MODULE, RoleAction::View).await? {
            return Err(forbidden("You may not view Reporting in that Sub-account, so you cannot schedule its report.", None).into());
        }
        check_recipients(db, Some(&there), c.get("recipients").unwrap_or(&Value::Null), &format!("clients.{i}.recipients")).await?;
    }
    Ok(())
}

async fn check_rollup(ctx: &Ctx, client_ids: &[String], clients: Option<&Value>) -> Result<Vec<String>, Error> {
    if ctx.tenant.sub_account_id.is_some() {
        return Err(invalid("clientIds", "A rollup across Sub-accounts is scheduled at Account level.").into());
    }
    if clients.and_then(Value::as_array).is_some_and(|c| !c.is_empty()) {
        return Err(invalid("clientIds", "This schedule sends a copy to each chosen Sub-account (clients); a rollup across Sub-accounts is a schedule of its own.").into());
    }
    let places = places_of(ctx, Some(client_ids)).await?;
    for there in &places {
        if !may_do(ctx, there, MODULE, RoleAction::View).await? {
            return Err(forbidden("You may not view Reporting in that Sub-account, so you cannot schedule its figures.", None).into());
        }
    }
    Ok(places.into_iter().map(|p| p.sub_account_id).collect())
}

struct FindReportExport;

#[async_trait]
impl FindExport for FindReportExport {
    async fn find(&self, ctx: &Ctx, place: &Place, owner_id: &str) -> Result<Option<ExportFound>, Error> {
        let row = one(
            db_of(ctx)?,
            "SELECT created_by_kind, created_by_id, created_for, holds FROM report_exports WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            &[text(&place.sub_account_id), text(&place.account_id), text(owner_id)],
        )
        .await?;
        Ok(row.map(|row| ExportFound {
            made_by: Some(MadeBy { kind: row.str("created_by_kind"), id: row.str("created_by_id"), for_user: row.str("created_for") }),
            holds: read_holds(&row.value("holds")),
        }))
    }
}

pub fn export_file_owner() -> Arc<dyn FileOwner> {
    export_owner(MODULE, RoleAction::Export, Arc::new(FindReportExport))
}

async fn widget_reads(reader: &Reader, place: &Place, widget: &Value, into: &mut FigureReads) -> Result<(), Error> {
    let Some(metric) = str_of(widget, "metric").filter(|m| !m.is_empty()) else { return Ok(()) };
    let (def, _) = resolve_metric(reader, place, metric, "metric").await?;
    let shown = strings(widget.get("breakdowns")).into_iter().map(|field| json!({ "field": field }));
    let read = json!({ "all": filter_for(reader, place, widget, None).await?.into_iter().chain(shown).collect::<Vec<_>>() });
    figure_reads(reader, place, &def, Some(&read), into, &mut HashSet::new()).await
}

fn holds_of(reads: &FigureReads) -> ExportHolds {
    ExportHolds {
        fields: reads.fields.iter().map(|(kind, keys)| (kind.clone(), HeldKeys::Keys(keys.iter().cloned().collect()))).collect(),
        views: Some(reads.views.iter().cloned().collect()),
    }
}

pub struct ReportFigures {
    pub language: &'static str,
    pub title: String,
    pub about: String,
    pub parts: Vec<Part>,
    pub figures: Vec<Value>,
}

fn total_of(figure: &Value) -> Option<&Value> {
    figure.get("result").filter(|r| !r.is_null()).and_then(|r| r.get("total"))
}

fn first_letter<I: Iterator<Item = char>>(words: &str, cased: impl Fn(char) -> I) -> String {
    let mut letters = words.chars();
    letters.next().map(|first| cased(first).chain(letters).collect()).unwrap_or_default()
}

fn compared_words(language: &str, result: &Value, unit: &str) -> Option<String> {
    let before = result.get("previous").filter(|p| p.is_object())?;
    let year = str_of(before, "compare") == Some("previous-year");
    if !year && is_nothing(&result["total"]) && is_nothing(&before["total"]) {
        return None;
    }
    let versus = say(language, if year { "vs {value} a year ago" } else { "vs {value} the period before" }, &[("value", &figure_words(language, &before["total"], unit))]);
    let change = match (str_of(before, "trend"), before["change"].as_f64()) {
        (Some("flat") | None, _) => first_letter(&said(language, "No change"), char::to_lowercase),
        (_, None) => return Some(versus),
        (_, Some(change)) => format!("{}{}", if change > 0.0 { "+" } else { "" }, figure_words(language, &json!({ "value": change }), "ratio")),
    };
    Some(format!("{change}{} {versus}", if language == "ar" { '،' } else { ',' }))
}

fn static_parts(language: &str, title: Option<&str>, text: Option<&str>, heading: bool) -> Vec<Part> {
    let given = |words: Option<&str>| words.filter(|w| !w.trim().is_empty()).map(|words| said(language, words));
    let (title, text) = (given(title), given(text));
    if heading {
        return title.or(text).map(|words| Part::words(Kind::Heading, words)).into_iter().collect();
    }
    title.map(|words| Part::words(Kind::Heading, words)).into_iter().chain(text.map(|words| Part::words(Kind::Text, words))).collect()
}

async fn figure_part(reader: &Reader, place: &Place, widget: &Value, title: Option<&str>, figure: &Value) -> Result<Part, Error> {
    let metric = str_of(widget, "metric").unwrap_or("");
    let def = match resolve_metric(reader, place, metric, "metric").await {
        Ok((def, _)) => Some(def),
        Err(Error::Tool(_)) => None,
        Err(e) => return Err(e),
    };
    let language = reader.language(std::slice::from_ref(place)).await?;
    let named = title.or_else(|| str_of(widget, "title")).filter(|t| !t.trim().is_empty());
    let named = named.or_else(|| def.as_ref().map(|d| d.name.as_str())).or_else(|| str_of(widget, "metricName")).unwrap_or("Figure");
    let result = &figure["result"];
    let mut part = Part::words(Kind::Figure, titled(language, named, result));
    let (Some(def), true) = (def, result.is_object()) else {
        part.note = if str_of(figure, "state") == Some("missing-metric") { said(language, "This figure isn't available in this report") } else { str_of(figure, "problem").unwrap_or("").to_owned() };
        return Ok(part);
    };
    let kind = str_of(widget, "type").unwrap_or("");
    part.unit = str_of(result, "unit").unwrap_or("").to_owned();
    part.total = Some(result["total"].clone());
    part.compared = compared_words(language, result, &part.unit);
    let list = |key: &str| result[key].as_array().filter(|all| !all.iter().all(is_nothing)).cloned().unwrap_or_default();
    let rows = if kind == "line" { Vec::new() } else { list("rows") };
    if let Some(key) = rows.first().and_then(|row| row["key"].as_object()) {
        for field in key.keys() {
            part.columns.push(column_words(reader, place, &def, field).await?);
        }
        part.rows = rows.into_iter().map(|row| (row_names(&row), row)).collect();
    } else if kind != "number" && (kind == "line" || strings(widget.get("breakdowns")).is_empty()) {
        part.dated = true;
        part.columns.push(said(language, "Date"));
        part.rows = list("series").into_iter().map(|point| (vec![day_words(language, str_of(&point, "date").unwrap_or(""))], point)).collect();
    }
    let ignored: Vec<String> = QUICK.iter().filter(|(field, _)| strings(figure.get("ignored")).iter().any(|f| f == field)).map(|(_, words)| said(language, words)).collect();
    let ignored = (!ignored.is_empty()).then(|| say(language, "Not filtered by {filters}", &[("filters", &ignored.join(", "))]));
    let gap = result["gaps"][0]["reason"].as_str().filter(|_| kind != "number").map(|reason| say(language, "Some days have no figures: {reason}", &[("reason", reason)]));
    let rough = (result["exact"] == json!(false) && kind != "number").then(|| said(language, "This figure is approximate"));
    part.note = ignored.into_iter().chain(gap).chain(rough).collect::<Vec<_>>().join(". ");
    Ok(part)
}

fn days_of(language: &str, result: &Value) -> Option<String> {
    let at = |key: &str| str_of(&result["period"], key).and_then(date_parse);
    let within = dates_within(at("from")?, at("to")?, str_of(result, "timeZone").unwrap_or("UTC"));
    let (first, last) = (within.first.to_string(), add_days(&within.after_last, -1).to_string());
    let (from, to) = (day_words(language, &first), day_words(language, &last));
    Some(if first >= last { from } else { first_letter(&say(language, "{from} to {to}", &[("from", &from), ("to", &to)]), char::to_uppercase) })
}

async fn section_parts(reader: &Reader, places: &[Place], stored: &Stored, period: Option<&Value>, time_zone: Option<&str>, compare_to: Option<&str>) -> Result<ReportFigures, Error> {
    let language = reader.language(places).await?;
    let mut out = ReportFigures { language, title: said(language, &js_string(stored.state.get("name"))), about: String::new(), parts: Vec::new(), figures: Vec::new() };
    let Some(place) = places.first() else { return Ok(out) };
    let report_period = period.cloned().unwrap_or_else(|| stored.state.get("period").cloned().unwrap_or(Value::Null));
    let compare = stored.state.get("compare").is_some_and(truthy);
    for s in sections_of(stored) {
        let result = section_result(reader, places, &s, &report_period, compare, time_zone, compare_to).await?;
        let title = str_of(&s, "title");
        if str_of(&result, "state") == Some("static") {
            out.parts.extend(static_parts(language, title, str_of(&s, "text"), str_of(&s, "kind") == Some("heading")));
            continue;
        }
        if let Some(total) = total_of(&result) {
            out.figures.push(json!({ "widgetId": null, "sectionId": get(&s, "id"), "total": total }));
        }
        if out.about.is_empty() {
            out.about = days_of(language, &result["result"]).unwrap_or_default();
        }
        out.parts.push(figure_part(reader, place, &s["widget"], title, &result).await?);
    }
    Ok(out)
}

pub async fn report_figures(reader: &Reader, place: &Place, stored: &Stored, period: Option<&Value>, time_zone: Option<&str>, compare_to: Option<&str>) -> Result<ReportFigures, Error> {
    section_parts(reader, std::slice::from_ref(place), stored, period, time_zone, compare_to).await
}

pub async fn rollup_figures(reader: &Reader, places: &[(Place, String)], stored: &Stored) -> Result<ReportFigures, Error> {
    let all: Vec<Place> = places.iter().map(|(p, _)| p.clone()).collect();
    let zone = zone_of(reader, &all, None).await?;
    let mut out = section_parts(reader, &all, stored, None, Some(&zone), None).await?;
    if !out.about.is_empty() {
        out.about = say(out.language, "{period}, {zone} time", &[("period", &out.about), ("zone", &zone)]);
    }
    let names: Vec<&str> = places.iter().map(|(_, name)| name.as_str()).collect();
    let head = say(out.language, if places.len() == 1 { "The chosen Sub-account" } else { "All {count} chosen Sub-accounts" }, &[("count", &places.len().to_string())]);
    out.parts.insert(0, Part::words(Kind::Text, labelled(out.language, &head, &names.join(", "))));
    for (place, name) in places {
        out.parts.push(Part::words(Kind::Place, name.clone()));
        out.parts.extend(report_figures(reader, place, stored, None, Some(&zone), None).await?.parts);
    }
    Ok(out)
}

fn sections_from_widgets(widgets: &[Value], fresh_ids: bool, name_fallback: bool) -> Vec<Value> {
    widgets
        .iter()
        .filter(|w| !LIVE_LISTS.contains(&str_of(w, "type").unwrap_or("")))
        .map(|w| {
            let kind = str_of(w, "type").unwrap_or("");
            let words = WORDS.contains(&kind);
            let title = if name_fallback { present(w, "title").or_else(|| present(w, "metricName")).cloned().unwrap_or(Value::Null) } else { get(w, "title") };
            let widget = if words {
                Value::Null
            } else if fresh_ids {
                let mut copy = w.as_object().cloned().unwrap_or_default();
                copy.insert("id".into(), json!(new_id()));
                Value::Object(copy)
            } else {
                w.clone()
            };
            json!({
                "id": new_id(),
                "kind": if kind == "heading" { "heading" } else if words { "text" } else { "figure" },
                "title": title,
                "widget": widget,
                "text": get(w, "text"),
            })
        })
        .collect()
}

fn str_in(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn state_of(pairs: Vec<(&str, Value)>) -> State {
    pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()
}

async fn create(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let here = here_of(&ctx);
    let sections = if let Some(library) = str_in(&input, "library") {
        to_sections(&ctx, &deps, LIBRARY_SECTIONS.get(library.as_str()).map_or(&[][..], Vec::as_slice), &[], false).await?
    } else if let Some(template_id) = str_in(&input, "templateId") {
        let template = load(db, &TEMPLATE, &ctx.tenant.account_id, &template_id, false).await?;
        let Some(template) = template.filter(|t| t.state.get("deletedAt").is_some_and(Value::is_null)) else { return Err(not_found().into()) };
        sections_from_widgets(&template.state.get("widgets").and_then(Value::as_array).cloned().unwrap_or_default(), true, true)
    } else if let Some(dashboard_id) = str_in(&input, "dashboardId") {
        let Some(here) = &here else { return Err(not_found().into()) };
        let (stored, _) = accessible_dashboard(&ctx, here, &dashboard_id, false).await?;
        sections_from_widgets(&stored.state.get("widgets").and_then(Value::as_array).cloned().unwrap_or_default(), true, false)
    } else {
        to_sections(&ctx, &deps, &input.get("sections").and_then(Value::as_array).cloned().unwrap_or_default(), &[], true).await?
    };
    let given_shares = input.get("shares").and_then(Value::as_array).cloned().unwrap_or_default();
    let shares = match &here {
        Some(here) => check_shares(db, here, &given_shares).await?,
        None => Vec::new(),
    };
    if here.is_none() && !given_shares.is_empty() {
        return Err(invalid("shares", "An Account-level report is shared through Account Roles, not here.").into());
    }
    let id = new_id();
    let state = state_of(vec![
        ("name", get(&input, "name")),
        ("ownerId", me(&ctx).map_or(Value::Null, Value::String)),
        ("sections", Value::Array(sections)),
        ("period", input.get("period").cloned().unwrap_or_else(|| json!({ "preset": "last-month" }))),
        ("compare", input.get("compare").cloned().unwrap_or(json!(true))),
        ("shares", Value::Array(shares)),
    ]);
    let stored = insert(db, &REPORT, &ctx.tenant.account_id, ctx.tenant.sub_account_id.as_deref(), &id, &state).await?;
    log_line(&ctx, &REPORT, &id, None, (&stored.state, 1), None);
    shown(&ctx, &stored).await
}

fn merged(stored: &Stored, next: &State) -> State {
    let mut out = stored.state.clone();
    for (k, v) in next {
        out.insert(k.clone(), v.clone());
    }
    out
}

async fn update_tool(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let (stored, access) = accessible_report(&ctx, &str_in(&input, "id").unwrap_or_default(), true).await?;
    if access == Access::View {
        return Err(forbidden("You may only view this report.", None).into());
    }
    let seen = input.get("version").and_then(Value::as_i64);
    let stale = seen.is_some_and(|v| v != stored.version);
    let here = here_of(&ctx);
    let mut next = State::new();
    if let Some(name) = input.get("name") {
        next.insert("name".into(), name.clone());
    }
    if let Some(sections) = input.get("sections").and_then(Value::as_array) {
        next.insert("sections".into(), Value::Array(to_sections(&ctx, &deps, sections, &sections_of(&stored), true).await?));
    }
    for k in ["period", "compare"] {
        if let Some(v) = input.get(k) {
            next.insert(k.into(), v.clone());
        }
    }
    if let Some(shares) = input.get("shares").and_then(Value::as_array) {
        let admin = match &here {
            Some(here) => is_reporting_admin(&ctx, here).await?,
            None => false,
        };
        if access != Access::Owner && !admin {
            return Err(forbidden("Only the creator of a report and Admins change its sharing.", None).into());
        }
        let Some(here) = &here else { return Err(invalid("shares", "An Account-level report is shared through Account Roles, not here.").into()) };
        next.insert("shares".into(), Value::Array(check_shares(db_of(&ctx)?, here, shares).await?));
    }
    if same_value(&Value::Object(merged(&stored, &next)), &Value::Object(stored.state.clone())) {
        return Ok(kept(&ctx, shown(&ctx, &stored).await?));
    }
    if stale {
        let titles: Vec<String> = sections_of(&stored).iter().map(|s| format!("\"{}\"", str_of(s, "title").or_else(|| str_of(s, "kind")).unwrap_or(""))).collect();
        return Err(invalid(
            "version",
            format!(
                "{} was changed since version {}: it is now version {}, with the sections {}. Open it again and save your change on top.",
                js_string(stored.state.get("name")),
                seen.unwrap_or(0),
                stored.version,
                titles.join(", ")
            ),
        )
        .into());
    }
    let version = update(&ctx, db_of(&ctx)?, &REPORT, &stored, &next).await?;
    let Some(version) = version else { return Ok(kept(&ctx, shown(&ctx, &stored).await?)) };
    shown(&ctx, &Stored { version, state: merged(&stored, &next), ..stored }).await
}

async fn remove(_deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let (stored, access) = accessible_report(&ctx, &str_in(&input, "id").unwrap_or_default(), true).await?;
    let admin = match here_of(&ctx) {
        Some(here) => is_reporting_admin(&ctx, &here).await?,
        None => access == Access::Edit,
    };
    if access != Access::Owner && !admin {
        return Err(forbidden("Only the creator of a report and Admins may delete it.", None).into());
    }
    let deleted_at = iso_ms(database_now(db).await?);
    let next = state_of(vec![("deletedAt", json!(deleted_at))]);
    let version = update(&ctx, db, &REPORT, &stored, &next).await?;
    let Some(version) = version else { return Ok(kept(&ctx, shown(&ctx, &stored).await?)) };
    let schedules = rows(
        db,
        "SELECT id FROM report_schedules WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2 AND report_id = $3 AND deleted_at IS NULL ORDER BY created_at, id FOR UPDATE",
        &[text(&ctx.tenant.account_id), ctx.tenant.sub_account_id.as_deref().map_or(Param::Null, text), text(&stored.id)],
    )
    .await?;
    for row in &schedules {
        if let Some(schedule) = load(db, &SCHEDULE, &ctx.tenant.account_id, &row.string("id"), true).await? {
            stop_schedule(&ctx, &schedule).await?;
        }
    }
    shown(&ctx, &Stored { version, state: merged(&stored, &next), ..stored }).await
}

async fn run(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let (stored, _) = accessible_report(&ctx, &str_in(&input, "id").unwrap_or_default(), false).await?;
    let reader = reader_of(&ctx, deps.registry(), Some(deps.rollups.clone()), None)?;
    let period = present(&input, "period").cloned().unwrap_or_else(|| stored.state.get("period").cloned().unwrap_or(Value::Null));
    let compare = stored.state.get("compare").is_some_and(truthy);
    let compare_to = input.get("compareTo").and_then(Value::as_str);
    let sections = sections_of(&stored);
    let client_ids = input.get("clientIds").and_then(Value::as_array).map(|_| strings(input.get("clientIds")));
    let places = places_of(&ctx, client_ids.as_deref()).await?;
    let zone = zone_of(&reader, &places, input.get("timeZone").and_then(Value::as_str)).await?;
    let mut top = Vec::new();
    for s in &sections {
        top.push(section_result(&reader, &places, s, &period, compare, Some(&zone), compare_to).await?);
    }
    let mut clients = Vec::new();
    if client_ids.as_ref().is_some_and(|c| !c.is_empty()) {
        for place in &places {
            let mut own = Vec::new();
            for s in &sections {
                own.push(section_result(&reader, std::slice::from_ref(place), s, &period, compare, Some(&zone), compare_to).await?);
            }
            clients.push(json!({ "clientId": place.sub_account_id, "sections": own }));
        }
    }
    let shown = top.iter().find_map(|s| s.get("result").filter(|r| !r.is_null()).and_then(|r| r.get("period")).cloned());
    let shown = match shown {
        Some(p) => p,
        None => iso_span(resolve_period(&period, &zone, ctx.now(), "period")?),
    };
    Ok(json!({ "reportId": stored.id, "name": js_string(stored.state.get("name")), "period": shown, "timeZone": zone, "sections": top, "clients": clients }))
}

pub fn file_name(title: &str, format: &str) -> String {
    let kept: String = title.chars().filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '_' | '-')).collect();
    let kept = kept.split_whitespace().collect::<Vec<_>>().join(" ");
    format!("{}.{format}", if kept.is_empty() { "report" } else { &kept })
}

async fn export(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = require_sub_account(&ctx)?;
    let db = db_of(&ctx)?;
    let reader = reader_of(&ctx, deps.registry(), Some(deps.rollups.clone()), None)?;
    let format = str_in(&input, "format").unwrap_or_default();
    let mut figures: Vec<Value> = Vec::new();
    let mut parts: Vec<Part> = Vec::new();
    let mut about = String::new();
    let language = reader.language(std::slice::from_ref(&place)).await?;
    let title: String;
    let mut kind = "figures";
    let mut row_count: Option<usize> = None;
    let mut listed: Option<Vec<u8>> = None;
    let mut reads = FigureReads::default();
    let period = input.get("period").cloned();
    let zone = view_zone(&ctx, &place, &input).await?;
    let widget_id = str_in(&input, "widgetId");
    if let Some(dashboard_id) = str_in(&input, "dashboardId") {
        let (stored, _) = accessible_dashboard(&ctx, &place, &dashboard_id, false).await?;
        title = js_string(stored.state.get("name"));
        let mut widgets: Vec<Value> = stored.state.get("widgets").and_then(Value::as_array).cloned().unwrap_or_default();
        if let Some(wid) = &widget_id {
            let Some(found) = widgets.iter().find(|w| str_of(w, "id") == Some(wid.as_str())).cloned() else { return Err(not_found().into()) };
            widgets = vec![found];
        }
        let table = if widget_id.is_some() && widgets.first().and_then(|w| str_of(w, "type")) == Some("table") { widgets.first().cloned() } else { None };
        if format == "csv" && widget_id.is_some() && table.is_none() {
            return Err(invalid("format", "Only a table widget has rows to export as a CSV; export this one as a PDF.").into());
        }
        match table.filter(|_| format == "csv") {
            Some(table) => {
                let Some(metric) = str_of(&table, "metric").filter(|m| !m.is_empty()).map(str::to_owned) else { return Err(invalid("widgetId", "This table lists nothing yet.").into()) };
                let (def, _) = resolve_metric(&reader, &place, &metric, "metric").await?;
                let filter = filter_for(&reader, &place, &table, None).await?;
                let ask = Ask {
                    metric: metric.clone(),
                    period: period.clone().or_else(|| present(&table, "period").cloned()).unwrap_or_else(default_period),
                    time_zone: Some(zone.clone()),
                    filter: filter.clone(),
                    date_by: counted_by(&def, &table),
                    places: vec![place.clone()],
                    ..Ask::default()
                };
                let found = records_behind(&reader, &def, &ask, None, Page { offset: 0, limit: 100_000 }).await?;
                let record_kind = match &def.source {
                    MetricSource::Records(r) => r.kind.clone(),
                    MetricSource::Facts(f) => f.record.as_ref().map_or_else(|| "contact".to_owned(), |r| r.kind.clone()),
                    _ => "contact".to_owned(),
                };
                let named: IndexMap<String, Value> =
                    found.get("records").and_then(Value::as_array).into_iter().flatten().filter_map(|x| Some((str_of(x, "id")?.to_owned(), x["name"].clone()))).collect();
                let ids: Vec<String> = named.keys().cloned().collect();
                if not_by_a_person(&ctx) && !ctx.approved {
                    return Err(needs_export_approval(ids.len(), "Record", "Records"));
                }
                let given = strings(table.get("columns"));
                let (shown, values) = if given.is_empty() && record_kind != "contact" {
                    (vec!["name".to_owned()], vec![named])
                } else {
                    let columns = if given.is_empty() { vec!["firstName".to_owned(), "email".to_owned()] } else { given };
                    column_values(&reader, &place, &record_kind, &ids, &columns).await?
                };
                listed = Some(csv_file(&shown, &ids, |id| values.iter().map(|v| csv_cell(v.get(id).unwrap_or(&Value::Null))).collect()));
                figure_reads(&reader, &place, &def, filter.as_ref(), &mut reads, &mut HashSet::new()).await?;
                let entry = reads.fields.entry(record_kind.clone()).or_default();
                for c in &shown {
                    entry.insert(c.clone());
                }
                kind = "records";
                row_count = Some(ids.len());
            }
            None => {
                let options = view_options(&input, zone.clone(), None, Vec::new());
                for w in &widgets {
                    let figure = figure_for(&reader, &place, w, &options).await?;
                    if str_of(&figure, "state") == Some("static") {
                        let kind = str_of(w, "type").unwrap_or("");
                        if ["heading", "text"].contains(&kind) {
                            parts.extend(static_parts(language, str_of(w, "text").filter(|_| kind == "heading").or_else(|| str_of(w, "title")), str_of(w, "text"), kind == "heading"));
                        }
                        continue;
                    }
                    if let Some(total) = total_of(&figure) {
                        figures.push(json!({ "widgetId": get(w, "id"), "sectionId": null, "total": total }));
                        widget_reads(&reader, &place, w, &mut reads).await?;
                    }
                    if about.is_empty() {
                        about = days_of(language, &figure["result"]).unwrap_or_default();
                    }
                    parts.push(figure_part(&reader, &place, w, None, &figure).await?);
                }
            }
        }
    } else if let Some(report_id) = str_in(&input, "reportId") {
        if widget_id.is_some() {
            return Err(invalid("widgetId", "A widget belongs to a dashboard; give dashboardId.").into());
        }
        let (stored, _) = accessible_report(&ctx, &report_id, false).await?;
        let read = report_figures(&reader, &place, &stored, period.as_ref(), Some(&zone), input.get("compareTo").and_then(Value::as_str)).await?;
        title = read.title;
        about = read.about;
        parts = read.parts;
        let shown: HashSet<String> = read.figures.iter().filter_map(|f| str_of(f, "sectionId").map(str::to_owned)).collect();
        figures.extend(read.figures);
        for section in sections_of(&stored) {
            let widget = section.get("widget").filter(|w| w.is_object());
            if let (Some(widget), true) = (widget, str_of(&section, "id").is_some_and(|id| shown.contains(id))) {
                widget_reads(&reader, &place, widget, &mut reads).await?;
            }
        }
    } else {
        return Err(invalid("reportId", "Give the report or the dashboard to export.").into());
    }
    let content = match listed {
        Some(content) => content,
        None if format == "pdf" => pdf_of(&ctx.services.seams(), language, theme_of(&ctx).await?.as_ref(), Some(place.sub_account_id.clone()), ctx.now(), &title, &about, &parts).await?,
        None => csv_of(language, &parts),
    };
    let id = new_id();
    let files = deps.files()?;
    let name = file_name(&title, &format);
    let file = add_owned_file(
        db,
        &place,
        files.as_ref(),
        OwnedFile {
            owner_kind: EXPORT_OWNER,
            owner_id: &id,
            name: &name,
            content_type: if format == "pdf" { "application/pdf" } else { "text/csv" },
            content: &content,
            created_by: CreatedBy { kind: ctx.tenant.principal.kind.as_str().to_owned(), id: ctx.tenant.principal.id.clone() },
        },
    )
    .await?;
    let mut holds = holds_json(&holds_of(&reads)).as_object().cloned().unwrap_or_default();
    let mut metrics: Vec<String> = reads.metrics.iter().cloned().collect();
    metrics.sort_by(|a, b| cmp16(a, b));
    holds.insert("metrics".into(), json!(metrics));
    db.query(
        "INSERT INTO report_exports (sub_account_id, account_id, id, format, kind, rows, file_id, figures, created_by_kind, created_by_id, created_for, holds)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(&id),
            text(&format),
            text(kind),
            row_count.map_or(Param::Null, |n| Param::from(n as i64)),
            text(&file.id),
            Param::Text(stringify(&Value::Array(figures.clone()))),
            text(ctx.tenant.principal.kind.as_str()),
            text(&ctx.tenant.principal.id),
            acting_user(&ctx.tenant).as_deref().map_or(Param::Null, text),
            Param::Text(stringify(&Value::Object(holds))),
        ],
    )
    .await?;
    let after = json!({
        "kind": kind,
        "rows": row_count,
        "format": format,
        "fileId": file.id,
        "reportId": input.get("reportId").cloned().unwrap_or(Value::Null),
        "dashboardId": input.get("dashboardId").cloned().unwrap_or(Value::Null),
        "widgetId": input.get("widgetId").cloned().unwrap_or(Value::Null),
    });
    ctx.activity.change(ChangeLine::new(EXPORT_OWNER, id.clone(), None, Some(json_object(&after)), None, 1));
    Ok(json!({ "id": id, "format": format, "kind": kind, "fileId": file.id, "rows": row_count, "figures": figures }))
}

#[derive(Clone)]
struct CopyOf {
    report: Map<String, Value>,
    rule: Value,
    recipients: Value,
    parent_id: String,
    paused: Option<bool>,
    take_over: Option<bool>,
}

impl CopyOf {
    fn from_input(input: &Value) -> Self {
        Self {
            report: input.get("report").and_then(Value::as_object).cloned().unwrap_or_default(),
            rule: get(input, "rule"),
            recipients: get(input, "recipients"),
            parent_id: str_in(input, "parentId").unwrap_or_default(),
            paused: input.get("paused").and_then(Value::as_bool),
            take_over: input.get("takeOver").and_then(Value::as_bool),
        }
    }

    fn to_json(&self) -> Value {
        let mut out = Map::new();
        out.insert("report".into(), Value::Object(self.report.clone()));
        out.insert("rule".into(), self.rule.clone());
        out.insert("recipients".into(), self.recipients.clone());
        out.insert("parentId".into(), json!(self.parent_id));
        if let Some(p) = self.paused {
            out.insert("paused".into(), json!(p));
        }
        if let Some(t) = self.take_over {
            out.insert("takeOver".into(), json!(t));
        }
        Value::Object(out)
    }
}

async fn place_copy(ctx: &Ctx, tx: &Db, there: &Place, copy: &CopyOf, by_account: bool) -> Result<(Stored, Stored), Error> {
    let mut report_state = copy.report.clone();
    report_state.insert("ownerId".into(), me(ctx).map_or(Value::Null, Value::String));
    report_state.insert("shares".into(), json!([]));
    let made_report = insert(tx, &REPORT, &there.account_id, Some(&there.sub_account_id), &new_id(), &report_state).await?;
    let status = if copy.paused == Some(true) { "paused" } else { "active" };
    let next_run_at = next_run(&copy.rule, ctx.now())?;
    let state = state_of(vec![
        ("reportId", json!(made_report.id)),
        ("rule", copy.rule.clone()),
        ("recipients", copy.recipients.clone()),
        ("clients", Value::Null),
        ("status", json!(status)),
        ("requesterId", me(ctx).map_or(Value::Null, Value::String)),
        ("unsubscribed", json!([])),
        ("nextRunAt", next_run_at.clone().map_or(Value::Null, Value::String)),
        ("byAccount", json!(by_account)),
        ("parentId", json!(copy.parent_id)),
    ]);
    let made_schedule = insert(tx, &SCHEDULE, &there.account_id, Some(&there.sub_account_id), &new_id(), &state).await?;
    if status == "active" {
        keep_run(ctx, &made_schedule.id, next_run_at.as_deref(), Some(tx), false).await?;
    }
    Ok((made_report, made_schedule))
}

async fn follow_copy(ctx: &Ctx, tx: &Db, there: &Place, copy: &CopyOf, by_account: bool) -> Result<Vec<ChangeLine>, Error> {
    let found = one(
        tx,
        "SELECT id FROM report_schedules WHERE account_id = $1 AND sub_account_id = $2 AND parent_id = $3 AND deleted_at IS NULL ORDER BY created_at LIMIT 1 FOR UPDATE",
        &[text(&there.account_id), text(&there.sub_account_id), text(&copy.parent_id)],
    )
    .await?;
    let stored = match found {
        Some(row) => load(tx, &SCHEDULE, &there.account_id, &row.string("id"), true).await?,
        None => None,
    };
    let Some(stored) = stored else {
        let (report, schedule) = place_copy(ctx, tx, there, copy, by_account).await?;
        return Ok(vec![
            ChangeLine::new(REPORT.kind, report.id.clone(), None, Some(report.state.clone()), None, report.version),
            ChangeLine::new(SCHEDULE.kind, schedule.id.clone(), None, Some(schedule.state.clone()), None, schedule.version),
        ]);
    };
    let was = stored.state.clone();
    let requester = if copy.take_over == Some(true) { me(ctx).map_or(Value::Null, Value::String) } else { was.get("requesterId").cloned().unwrap_or(Value::Null) };
    let was_status = was.get("status").cloned().unwrap_or(Value::Null);
    let status = if copy.paused == Some(true) {
        json!("paused")
    } else if was_status == json!("paused") || copy.take_over == Some(true) {
        json!("active")
    } else {
        was_status.clone()
    };
    let rule_changed = !same_value(&copy.rule, was.get("rule").unwrap_or(&Value::Null));
    let mut next = state_of(vec![("rule", copy.rule.clone()), ("recipients", copy.recipients.clone()), ("requesterId", requester), ("status", status.clone())]);
    let active = status == json!("active");
    if active && (rule_changed || was_status != json!("active")) {
        next.insert("nextRunAt".into(), next_run(&copy.rule, ctx.now())?.map_or(Value::Null, Value::String));
    }
    let state = merged(&stored, &next);
    if same_value(&Value::Object(state.clone()), &Value::Object(was.clone())) {
        return Ok(Vec::new());
    }
    let version = save(tx, &SCHEDULE, &there.account_id, &stored.id, &state).await?;
    if active {
        if let Some(at) = next.get("nextRunAt") {
            keep_run(ctx, &stored.id, at.as_str(), Some(tx), false).await?;
        }
    }
    Ok(vec![ChangeLine::new(SCHEDULE.kind, stored.id.clone(), Some(was), Some(state), Some(stored.version), version)])
}

async fn place_client_copy(ctx: &Ctx, parent_id: &str, report: &Stored, rule: &Value, client: &Value, paused: Option<bool>, take_over: Option<bool>) -> Result<(), Error> {
    let client_id = str_of(client, "clientId").unwrap_or("").to_owned();
    let there = Place::new(client_id.clone(), ctx.tenant.account_id.clone());
    let mut report_copy = Map::new();
    for k in ["name", "sections", "period", "compare"] {
        report_copy.insert(k.into(), report.state.get(k).cloned().unwrap_or(Value::Null));
    }
    let copy = CopyOf { report: report_copy, rule: rule.clone(), recipients: get(client, "recipients"), parent_id: parent_id.to_owned(), paused, take_over };
    if ctx.tenant.sub_account_id.is_none() {
        let placed = ctx
            .tools()
            .call_with(PLACE_TOOL, copy.to_json(), NestedCallOptions { sub_account_id: Some(client_id.clone()), key: Some(format!("place:{client_id}")), ..NestedCallOptions::default() })
            .await?;
        if let CallResult::Err(e) = placed {
            return Err(Error::Tool(e));
        }
        return Ok(());
    }
    copy_target(ctx, CopyAsk { to: Some(&client_id), from: ctx.tenant.sub_account_id.as_deref(), path: "clients", as_tool: None }).await?;
    for mut line in follow_copy(ctx, db_of(ctx)?, &there, &copy, false).await? {
        line.sub_account = LinePlace::SubAccount(client_id.clone());
        ctx.activity.change(line);
    }
    Ok(())
}

async fn schedule_place(_deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = require_sub_account(&ctx)?;
    let db = db_of(&ctx)?;
    check_recipients(db, Some(&place), input.get("recipients").unwrap_or(&Value::Null), "recipients").await?;
    let lines = follow_copy(&ctx, db, &place, &CopyOf::from_input(&input), true).await?;
    let changed = !lines.is_empty();
    for line in lines {
        ctx.activity.change(line);
    }
    let live = one(
        db,
        "SELECT id, report_id FROM report_schedules WHERE account_id = $1 AND sub_account_id = $2 AND parent_id = $3 AND deleted_at IS NULL ORDER BY created_at LIMIT 1",
        &[text(&place.account_id), text(&place.sub_account_id), text(&str_in(&input, "parentId").unwrap_or_default())],
    )
    .await?;
    let Some(live) = live else { return Err(not_found().into()) };
    let out = json!({ "reportId": live.string("report_id"), "scheduleId": live.string("id") });
    Ok(if changed { out } else { kept(&ctx, out) })
}

async fn schedule_create(_deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let here = here_of(&ctx);
    let report_id = if let Some(id) = str_in(&input, "reportId") {
        accessible_report(&ctx, &id, false).await?.0.id
    } else if let Some(dashboard_id) = str_in(&input, "dashboardId") {
        let Some(here) = &here else { return Err(not_found().into()) };
        let (stored, _) = accessible_dashboard(&ctx, here, &dashboard_id, false).await?;
        let report_id = new_id();
        let sections = sections_from_widgets(&stored.state.get("widgets").and_then(Value::as_array).cloned().unwrap_or_default(), false, false);
        let state = state_of(vec![
            ("name", json!(js_string(stored.state.get("name")))),
            ("ownerId", me(&ctx).map_or(Value::Null, Value::String)),
            ("sections", Value::Array(sections)),
            ("period", json!({ "preset": "last-week" })),
            ("compare", json!(true)),
            ("shares", json!([])),
        ]);
        let made = insert(db, &REPORT, &ctx.tenant.account_id, ctx.tenant.sub_account_id.as_deref(), &report_id, &state).await?;
        log_line(&ctx, &REPORT, &report_id, None, (&made.state, 1), None);
        report_id
    } else {
        return Err(invalid("reportId", "Give the report, or the dashboard to build one from.").into());
    };
    let recipients = input.get("recipients").cloned().unwrap_or_else(|| json!({ "userIds": [], "emails": [] }));
    let emails = strings(recipients.get("emails")).len();
    let clients = input.get("clients").and_then(Value::as_array).cloned();
    let client_count = clients.as_ref().map_or(0, Vec::len);
    let reach = emails.max(client_count);
    if reach > 1 && not_by_a_person(&ctx) && !ctx.approved {
        let what = if emails >= client_count { "outside addresses" } else { "Sub-accounts" };
        return Err(NeedsPerson { kind: SensitiveKind::BulkSend, message: format!("This schedule emails {reach} {what}, so a person must approve it."), count: Some(reach as u64), cost: None, later: false }.into());
    }
    check_recipients(db, here.as_ref(), &recipients, "recipients").await?;
    if let Some(clients) = &clients {
        check_clients(&ctx, clients).await?;
    }
    let client_ids = match input.get("clientIds").and_then(Value::as_array) {
        Some(_) => Some(check_rollup(&ctx, &strings(input.get("clientIds")), input.get("clients")).await?),
        None => None,
    };
    let rule = get(&input, "rule");
    let next_run_at = next_run(&rule, ctx.now())?;
    let id = new_id();
    let state = state_of(vec![
        ("reportId", json!(report_id)),
        ("rule", rule.clone()),
        ("recipients", recipients),
        ("clients", clients.clone().map_or(Value::Null, Value::Array)),
        ("clientIds", client_ids.clone().map_or(Value::Null, |c| json!(c))),
        ("status", json!("active")),
        ("requesterId", me(&ctx).map_or(Value::Null, Value::String)),
        ("unsubscribed", json!([])),
        ("nextRunAt", next_run_at.clone().map_or(Value::Null, Value::String)),
    ]);
    let stored = insert(db, &SCHEDULE, &ctx.tenant.account_id, ctx.tenant.sub_account_id.as_deref(), &id, &state).await?;
    log_line(&ctx, &SCHEDULE, &id, None, (&stored.state, 1), None);
    keep_run(&ctx, &id, next_run_at.as_deref(), None, client_ids.is_some()).await?;
    if let Some(clients) = clients.filter(|c| !c.is_empty()) {
        let Some(report) = load(db, &REPORT, &ctx.tenant.account_id, &report_id, false).await? else { return Err(not_found().into()) };
        for client in &clients {
            place_client_copy(&ctx, &id, &report, &rule, client, None, None).await?;
        }
    }
    Ok(schedule_out(&stored))
}

async fn visible_schedule(ctx: &Ctx, id: &str, lock: bool) -> Result<Stored, Error> {
    let stored = load(db_of(ctx)?, &SCHEDULE, &ctx.tenant.account_id, id, lock).await?;
    let Some(stored) = stored.filter(|s| s.sub_account_id == ctx.tenant.sub_account_id && s.state.get("deletedAt").is_some_and(Value::is_null)) else {
        return Err(not_found().into());
    };
    let (_, access) = accessible_report(ctx, &js_string(stored.state.get("reportId")), false).await?;
    if access == Access::View {
        return Err(forbidden("You may only view this report, so its schedules stay as they are.", None).into());
    }
    Ok(stored)
}

async fn schedule_update(_deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let here = here_of(&ctx);
    let stored = visible_schedule(&ctx, &str_in(&input, "id").unwrap_or_default(), true).await?;
    let take_over = input.get("takeOver").and_then(Value::as_bool);
    let redirects = input.get("recipients").is_some() || input.get("clients").is_some();
    if redirects && stored.state.get("requesterId").and_then(Value::as_str).map(str::to_owned) != me(&ctx) && take_over != Some(true) {
        return Err(forbidden("This schedule runs with its requester's rights: take it over to change who receives it.", None).into());
    }
    let mut next = State::new();
    if let Some(rule) = input.get("rule") {
        next.insert("rule".into(), rule.clone());
    }
    if let Some(recipients) = input.get("recipients") {
        check_recipients(db, here.as_ref(), recipients, "recipients").await?;
        next.insert("recipients".into(), recipients.clone());
    }
    if let Some(clients) = input.get("clients").and_then(Value::as_array) {
        if !clients.is_empty() && stored.state.get("clientIds").is_some_and(Value::is_array) && input.get("clientIds").is_none() {
            return Err(invalid("clients", "This schedule is a rollup across Sub-accounts (clientIds); a copy for each Sub-account is a schedule of its own.").into());
        }
        check_clients(&ctx, clients).await?;
        next.insert("clients".into(), Value::Array(clients.clone()));
    }
    if input.get("clientIds").and_then(Value::as_array).is_some() {
        let clients = next.get("clients").filter(|c| !c.is_null()).or_else(|| stored.state.get("clients")).cloned();
        next.insert("clientIds".into(), json!(check_rollup(&ctx, &strings(input.get("clientIds")), clients.as_ref()).await?));
    }
    if let Some(paused) = input.get("paused").and_then(Value::as_bool) {
        next.insert("status".into(), json!(if paused { "paused" } else { "active" }));
    }
    if take_over == Some(true) {
        let admin = match &here {
            Some(here) => is_reporting_admin(&ctx, here).await?,
            None => account_admin(&ctx).await?,
        };
        if !admin {
            return Err(forbidden("Only an Admin may take a schedule over.", None).into());
        }
        next.insert("requesterId".into(), me(&ctx).map_or(Value::Null, Value::String));
        if input.get("paused").is_none() {
            next.insert("status".into(), json!("active"));
        }
    }
    let rule = next.get("rule").or_else(|| stored.state.get("rule")).cloned().unwrap_or(Value::Null);
    let status_now = next.get("status").and_then(Value::as_str) == Some("active");
    if next.contains_key("rule") || status_now || (next.contains_key("clientIds") && stored.state.get("status").and_then(Value::as_str) == Some("active")) {
        next.insert("nextRunAt".into(), next_run(&rule, ctx.now())?.map_or(Value::Null, Value::String));
    }
    let version = update(&ctx, db, &SCHEDULE, &stored, &next).await?;
    let Some(version) = version else { return Ok(kept(&ctx, schedule_out(&stored))) };
    let after = merged(&stored, &next);
    if after.get("status").and_then(Value::as_str) == Some("active") && next.contains_key("nextRunAt") {
        keep_run(&ctx, &stored.id, after.get("nextRunAt").and_then(Value::as_str), None, after.get("clientIds").is_some_and(Value::is_array)).await?;
    }
    follow_copies(&ctx, &stored, &after, take_over == Some(true)).await?;
    if take_over == Some(true) {
        let data = json_object(&json!({ "scheduleId": stored.id, "attentionResolved": format!("report-schedule-owner:{}", stored.id) }));
        ctx.activity.event(BusinessEventInput {
            type_: "reports.schedule.taken-over".into(),
            schema_version: 1,
            sub_account: LinePlace::Unset,
            record_kind: Some(SCHEDULE.kind.into()),
            record_id: Some(stored.id.clone()),
            data,
        });
    }
    Ok(schedule_out(&Stored { version, state: after, ..stored }))
}

async fn schedule_delete(_deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let stored = visible_schedule(&ctx, &str_in(&input, "id").unwrap_or_default(), true).await?;
    Ok(match stop_schedule(&ctx, &stored).await? {
        Some(after) => schedule_out(&after),
        None => kept(&ctx, schedule_out(&stored)),
    })
}

fn ownerless_no_more(ctx: &Ctx, stored: &Stored) {
    if stored.state.get("status").and_then(Value::as_str) != Some("needs-owner") {
        return;
    }
    let data = json_object(&json!({ "scheduleId": stored.id, "attentionResolved": format!("report-schedule-owner:{}", stored.id) }));
    let sub_account = stored.sub_account_id.clone().map_or(LinePlace::Account, LinePlace::SubAccount);
    ctx.activity.event(BusinessEventInput { sub_account, ..BusinessEventInput::new("reports.schedule.deleted", data) });
}

async fn stop_schedule(ctx: &Ctx, stored: &Stored) -> Result<Option<Stored>, Error> {
    let db = db_of(ctx)?;
    let next = state_of(vec![("deletedAt", json!(iso_ms(database_now(db).await?))), ("nextRunAt", Value::Null)]);
    let version = update(ctx, db, &SCHEDULE, stored, &next).await?;
    let Some(version) = version else { return Ok(None) };
    ownerless_no_more(ctx, stored);
    delete_copies(ctx, stored, &next, None).await?;
    Ok(Some(Stored { version, state: merged(stored, &next), ..stored.clone() }))
}

fn client_ids_of(clients: Option<&Value>) -> Vec<String> {
    clients.and_then(Value::as_array).map(|c| c.iter().filter_map(|x| str_of(x, "clientId").map(str::to_owned)).collect()).unwrap_or_default()
}

async fn follow_copies(ctx: &Ctx, before: &Stored, after: &State, take_over: bool) -> Result<(), Error> {
    let was = client_ids_of(before.state.get("clients"));
    let now_clients: Vec<Value> = after.get("clients").and_then(Value::as_array).cloned().unwrap_or_default();
    let now = client_ids_of(after.get("clients"));
    let gone: HashSet<String> = was.into_iter().filter(|id| !now.contains(id)).collect();
    if !gone.is_empty() {
        let next = state_of(vec![("deletedAt", json!(iso_ms(database_now(db_of(ctx)?).await?))), ("nextRunAt", Value::Null)]);
        delete_copies(ctx, before, &next, Some(&gone)).await?;
    }
    if now_clients.is_empty() {
        return Ok(());
    }
    let Some(report) = load(db_of(ctx)?, &REPORT, &ctx.tenant.account_id, &js_string(after.get("reportId")), false).await? else { return Err(not_found().into()) };
    let rule = after.get("rule").cloned().unwrap_or(Value::Null);
    let paused = after.get("status").and_then(Value::as_str) == Some("paused");
    for client in &now_clients {
        place_client_copy(ctx, &before.id, &report, &rule, client, Some(paused), Some(take_over)).await?;
    }
    Ok(())
}

async fn delete_copies(ctx: &Ctx, parent: &Stored, next: &State, only: Option<&HashSet<String>>) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let seen = rows(
        db,
        "SELECT id, sub_account_id FROM report_schedules WHERE account_id = $1 AND parent_id = $2 AND deleted_at IS NULL",
        &[text(&parent.account_id), text(&parent.id)],
    )
    .await?;
    for row in &seen {
        if only.is_some_and(|o| !o.contains(&row.string("sub_account_id"))) {
            continue;
        }
        if let Some(copy) = load(db, &SCHEDULE, &parent.account_id, &row.string("id"), true).await? {
            update(ctx, db, &SCHEDULE, &copy, next).await?;
            ownerless_no_more(ctx, &copy);
        }
    }
    let Some(here) = ctx.tenant.sub_account_id.clone() else { return Ok(()) };
    let elsewhere: IndexSet<String> = client_ids_of(parent.state.get("clients")).into_iter().filter(|c| *c != here && only.is_none_or(|o| o.contains(c))).collect();
    for client in elsewhere {
        match copy_target(ctx, CopyAsk { to: Some(&client), from: Some(&here), path: "clients", as_tool: None }).await {
            Ok(_) => {}
            Err(Error::Tool(e)) if e.code == ErrorCode::NotFound => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn with_access(out: Value, access: Access) -> Value {
    let mut out = out.as_object().cloned().unwrap_or_default();
    out.insert("access".into(), json!(access.name()));
    Value::Object(out)
}

async fn get_tool(_deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let (stored, access) = accessible_report(&ctx, &str_in(&input, "id").unwrap_or_default(), false).await?;
    Ok(with_access(shown(&ctx, &stored).await?, access))
}

async fn visible_rows(ctx: &Ctx, schedules: bool, report_filter: Option<&str>) -> Result<Vec<(Stored, Access)>, Error> {
    let db = db_of(ctx)?;
    let spec = if schedules { &SCHEDULE } else { &REPORT };
    let mut params = vec![text(&ctx.tenant.account_id), ctx.tenant.sub_account_id.as_deref().map_or(Param::Null, text)];
    if let Some(value) = report_filter {
        params.push(text(value));
    }
    let found = rows(
        db,
        &format!(
            "SELECT id FROM {} WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2 AND deleted_at IS NULL{} ORDER BY created_at DESC, id DESC",
            spec.table,
            if report_filter.is_some() { " AND report_id = $3" } else { "" }
        ),
        &params,
    )
    .await?;
    let mut admin: Option<bool> = None;
    let mut reports: HashMap<String, Option<Access>> = HashMap::new();
    let mut out = Vec::new();
    for row in &found {
        let id = row.string("id");
        let Some(stored) = load(db, spec, &ctx.tenant.account_id, &id, false).await? else { continue };
        if !stored.state.get("deletedAt").is_some_and(Value::is_null) {
            continue;
        }
        let report_id = if schedules { js_string(stored.state.get("reportId")) } else { id.clone() };
        if !reports.contains_key(&report_id) {
            let report = load(db, &REPORT, &ctx.tenant.account_id, &report_id, false).await?;
            let live = report.filter(|r| r.sub_account_id == ctx.tenant.sub_account_id && r.state.get("deletedAt").is_some_and(Value::is_null));
            let access = match &live {
                Some(live) => report_access(ctx, live, &mut admin).await?,
                None => None,
            };
            reports.insert(report_id.clone(), access);
        }
        if let Some(Some(access)) = reports.get(&report_id) {
            out.push((stored, *access));
        }
    }
    Ok(out)
}

async fn list(_deps: Arc<Deps>, _input: Value, ctx: Ctx) -> Result<Value, Error> {
    let found = visible_rows(&ctx, false, None).await?;
    let language = language_at(db_of(&ctx)?, &ctx.tenant.account_id, here_of(&ctx).as_ref()).await?;
    Ok(json!({ "reports": found.iter().map(|(stored, access)| with_access(report_out(language, stored), *access)).collect::<Vec<_>>() }))
}

async fn schedule_list(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let status = str_in(&input, "status");
    if input.get("wholeAccount").and_then(Value::as_bool) == Some(true) {
        if input.get("reportId").is_some() {
            return Err(invalid("reportId", "A report is one Sub-account's: list its schedules from that Sub-account.").into());
        }
        let found = schedules_across(&ctx, status.as_deref(), input.get("search").and_then(Value::as_str)).await?;
        let from = input.get("cursor").and_then(Value::as_str).and_then(|c| c.parse::<usize>().ok()).unwrap_or(0);
        let limit = input.get("limit").and_then(Value::as_f64).map_or(50, |l| l as usize);
        let registry = deps.registry();
        let mut page: Vec<Value> = Vec::new();
        for row in found.iter().skip(from).take(limit) {
            let language = place_language(db_of(&ctx)?, &row.place).await?;
            let mut out = with_access(schedule_out(&row.stored), row.access).as_object().cloned().unwrap_or_default();
            out.insert("clientId".into(), json!(row.place.sub_account_id));
            out.insert("clientName".into(), json!(row.client_name));
            out.insert("clientPaused".into(), json!(row.client_paused));
            out.insert("reportName".into(), json!(said(language, &row.report_name)));
            out.insert("sections".into(), json!(row.sections.iter().map(|s| said(language, &section_title(s, &registry))).collect::<Vec<_>>()));
            out.insert("subject".into(), json!(schedule_subject(language, &row.report_name)));
            out.insert("recipientEmails".into(), json!(row.recipient_emails));
            out.insert("auto".into(), json!(row.stored.state.get("auto") == Some(&json!(true))));
            page.push(Value::Object(out));
        }
        let cursor = if from + limit < found.len() { json!((from + limit).to_string()) } else { Value::Null };
        return Ok(json!({ "schedules": page, "cursor": cursor }));
    }
    if input.get("search").is_some() {
        return Err(invalid("search", "Search finds Sub-accounts' schedules by name or recipient: give wholeAccount from the Account.").into());
    }
    let report_id = str_in(&input, "reportId");
    let found = visible_rows(&ctx, true, report_id.as_deref()).await?;
    let shown: Vec<Value> = found
        .iter()
        .filter(|(stored, _)| status.as_ref().is_none_or(|s| stored.state.get("status").and_then(Value::as_str) == Some(s.as_str())))
        .map(|(stored, access)| with_access(schedule_out(stored), *access))
        .collect();
    Ok(json!({ "schedules": shown }))
}

fn access_enum() -> Schema {
    z::enumeration(&["owner", "edit", "view"])
}

pub fn tools(deps: &Arc<Deps>) -> Vec<Tool> {
    let perm = |action| Permission { module: MODULE, action };
    let name = || z::string().trim().min(1).max(200);
    let report_read = || report().extend([("access", access_enum())]);
    let rule_example = json!({ "rule": "FREQ=WEEKLY;BYDAY=MO", "timeZone": "UTC", "startsOn": "2026-01-05", "startsAt": "08:00" });
    vec![
        record_tool(Tool {
            name: "reports.create",
            title: "Build a report",
            description: "A report of sections (figures, headings, text) over Metrics, for a period and beside the period before it. Start from the template library (monthly-summary, weekly-calls, appointments, attribution, staff, meta-ads, google-ads: the ad networks' reports), a saved dashboard template, a dashboard, or give the sections. A section whose custom Metric this Sub-account lacks is kept and names it.",
            input: z::object([
                ("name", name()),
                ("library", z::enumeration(&LIBRARY).optional()),
                ("templateId", ID.clone().optional()),
                ("dashboardId", ID.clone().optional()),
                ("sections", z::array(section_input()).max(60).optional()),
                ("period", period().optional()),
                ("compare", z::boolean().optional()),
                ("shares", z::array(share()).max(200).optional()),
            ]),
            output: report(),
            scope: ToolScope::Either,
            tables: vec![REPORT.table],
            action_class: ActionClass::Reversible,
            permission: perm(RoleAction::Create),
            copy: configuration(),
            examples: vec![
                json!({ "name": "Monthly summary", "library": "monthly-summary" }),
                json!({ "name": "Leads", "sections": [{ "kind": "figure", "title": "New Contacts", "widget": { "type": "number", "metric": "contacts.new" } }] }),
            ],
            handler: using(deps, create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "reports.update",
            title: "Change a report",
            description: "Renames a report, replaces its sections in order (a section given with its id keeps it), changes its period, comparison or sharing. Give the version you saw: a newer one refuses the save.",
            input: z::object([
                ("id", ID.clone()),
                ("version", z::number().int().optional()),
                ("name", name().optional()),
                ("sections", z::array(section_input()).max(60).optional()),
                ("period", period().optional()),
                ("compare", z::boolean().optional()),
                ("shares", z::array(share()).max(200).optional()),
            ]),
            output: report(),
            scope: ToolScope::Either,
            tables: vec![REPORT.table],
            action_class: ActionClass::Reversible,
            permission: perm(RoleAction::Edit),
            copy: configuration(),
            examples: vec![json!({ "id": EXAMPLE_ID, "name": "Monthly summary" })],
            handler: using(deps, update_tool),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "reports.delete",
            title: "Delete a report",
            description: "Moves a report to the trash with its schedules, which stop. Only its creator or an Admin may: in a Sub-account an Admin of Reporting, at Account level an Account Owner or Admin. Undo brings both back.",
            input: z::object([("id", ID.clone())]),
            output: report(),
            scope: ToolScope::Either,
            tables: vec![REPORT.table, SCHEDULE.table],
            action_class: ActionClass::Reversible,
            permission: perm(RoleAction::Delete),
            copy: configuration(),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: using(deps, remove),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "reports.get",
            title: "Open a report",
            description: "A report's definition as you may open it: its sections in order (each figure's Metric and widget), its period, comparison and sharing, and whether you created it, may change it or may only view it. reports.run answers its figures.",
            input: z::object([("id", ID.clone())]),
            output: report_read(),
            scope: ToolScope::Either,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: perm(RoleAction::View),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: using(deps, get_tool),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "reports.list",
            title: "List reports",
            description: "The reports you may open here, newest first, with your access to each: in a Sub-account your own, those shared with you or your Role, and all of them for an Admin of Reporting; at Account level your own, and all of them for an Account Owner or Admin.",
            input: z::object(Vec::<(&str, Schema)>::new()),
            output: z::object([("reports", z::array(report_read()))]),
            scope: ToolScope::Either,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: perm(RoleAction::View),
            examples: vec![json!({})],
            handler: using(deps, list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "reports.run",
            title: "Run a report",
            description: "Runs a report with your own visibility, for its period or one you give; the figures that compare are compared with the period before, or with the same period a year earlier when you ask. At Account level, give clientIds to run it for each of those Sub-accounts: each gets only its own figures.",
            input: z::object([
                ("id", ID.clone()),
                ("period", json_param(period()).optional()),
                ("compareTo", compare().optional().describe("What each figure that compares is compared with: the period before it (the default) or the same period a year earlier.")),
                ("timeZone", known_time_zone().optional()),
                ("clientIds", list_param(ID.clone()).optional()),
            ]),
            output: z::object([
                ("reportId", ID.clone()),
                ("name", z::string()),
                ("period", z::object([("from", z::string()), ("to", z::string())])),
                ("timeZone", known_time_zone()),
                ("sections", z::array(section_result_schema())),
                ("clients", z::array(z::object([("clientId", ID.clone()), ("sections", z::array(section_result_schema()))]))),
            ]),
            scope: ToolScope::Either,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: perm(RoleAction::View),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: using(deps, run),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "reports.export",
            title: "Export a report's figures",
            description: "Exports a report, a dashboard or one dashboard widget as a PDF or a CSV: every figure with its rows, as the screen shows them to you. A table widget's CSV lists the Records behind it, as you may see them and without hidden fields, and is a bulk export that an agent needs a person to approve. The file opens through records.files.link; the Activity log records the export.",
            input: z::object([
                ("format", z::enumeration(&["pdf", "csv"])),
                ("reportId", ID.clone().optional()),
                ("dashboardId", ID.clone().optional()),
                ("widgetId", ID.clone().optional()),
                ("period", period().optional()),
                ("compareTo", compare().optional().describe("What each figure that compares is compared with: the period before it (the default) or the same period a year earlier.")),
                ("timeZone", known_time_zone().optional()),
                ("quick", quick_filters().optional()),
            ]),
            output: z::object([
                ("id", ID.clone()),
                ("format", z::enumeration(&["pdf", "csv"])),
                ("kind", z::enumeration(&["figures", "records"])),
                ("fileId", ID.clone()),
                ("rows", z::number().int().nullable()),
                ("figures", z::array(z::object([("widgetId", ID.clone().nullable()), ("sectionId", ID.clone().nullable()), ("total", figure())]))),
            ]),
            tables: vec!["report_exports", "owned_files"],
            action_class: ActionClass::Irreversible,
            sensitive: Some(Sensitivity {
                kind: SensitiveKind::BulkExport,
                applies_to: Some(Arc::new(|input: &Value| input.get("format").and_then(Value::as_str) == Some("csv") && input.get("widgetId").is_some())),
                agents_only: false,
                agents_at_run_time: true,
            }),
            permission: perm(RoleAction::Export),
            copy: CopyRule::not_applicable("An export is a file made once, not configuration."),
            examples: vec![json!({ "format": "pdf", "dashboardId": EXAMPLE_ID }), json!({ "format": "pdf", "reportId": EXAMPLE_ID })],
            handler: using(deps, export),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "reports.schedules.create",
            title: "Email a report on a schedule",
            description: "Emails a report (or one built from a dashboard) as a PDF on a repeat, to Users and outside addresses. At Account level, give clientIds for a rollup summed across those Sub-accounts, emailed to the recipients from the Account's Brand (each run covers only those the requester still reaches), or clients for one copy per chosen Sub-account, each to its own recipients with only its own figures. Each run uses the requester's rights at the time. An agent sending to several outside addresses or Sub-accounts needs a person to approve.",
            input: z::object([
                ("reportId", ID.clone().optional()),
                ("dashboardId", ID.clone().optional()),
                ("rule", recurrence(time_zone())),
                ("recipients", recipients().optional()),
                ("clients", client_recipients().optional()),
                ("clientIds", rollup_clients().optional()),
            ]),
            output: schedule(),
            scope: ToolScope::Either,
            tables: vec![SCHEDULE.table, REPORT.table],
            action_class: ActionClass::Reversible,
            sensitive: Some(Sensitivity {
                kind: SensitiveKind::BulkSend,
                applies_to: Some(Arc::new(|input: &Value| {
                    let emails = input.get("recipients").and_then(|r| r.get("emails")).and_then(Value::as_array).map_or(0, Vec::len);
                    let clients = input.get("clients").and_then(Value::as_array).map_or(0, Vec::len);
                    emails > 1 || clients > 1
                })),
                agents_only: false,
                agents_at_run_time: true,
            }),
            permission: perm(RoleAction::Create),
            includes: vec![PLACE_TOOL],
            nested_authority: Some(true),
            copy: configuration(),
            examples: vec![json!({ "reportId": EXAMPLE_ID, "rule": { "rule": "FREQ=WEEKLY;BYDAY=MO", "timeZone": "America/New_York", "startsOn": "2026-01-05", "startsAt": "08:00" }, "recipients": { "userIds": [], "emails": [] } })],
            handler: using(deps, schedule_create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: PLACE_TOOL,
            title: "Place a scheduled report in a Sub-account",
            description: "Part of reports.schedules.create and update only: in the Sub-account it names, a copy of the scheduled report and its schedule to that Sub-account's own recipients, run there with the requester's rights at each run; a copy already there takes the schedule's repeat, recipients, pause or resume and take-over.",
            input: z::object([
                ("report", z::object([("name", z::unknown()), ("sections", z::unknown()), ("period", z::unknown()), ("compare", z::unknown())])),
                ("rule", recurrence(time_zone())),
                ("recipients", recipients()),
                ("parentId", ID.clone()),
                ("paused", z::boolean().optional()),
                ("takeOver", z::boolean().optional()),
            ]),
            output: z::object([("reportId", ID.clone()), ("scheduleId", ID.clone())]),
            scope: ToolScope::SubAccount,
            tables: vec![SCHEDULE.table, REPORT.table],
            action_class: ActionClass::Reversible,
            permission: perm(RoleAction::Create),
            nested_in: Some(vec!["reports.schedules.create", "reports.schedules.update"]),
            copy: configuration(),
            examples: vec![json!({ "report": { "name": "Weekly", "sections": [], "period": { "preset": "last-week" }, "compare": false }, "rule": rule_example, "recipients": { "userIds": [], "emails": [] }, "parentId": EXAMPLE_ID })],
            handler: using(deps, schedule_place),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "reports.schedules.update",
            title: "Change a report schedule",
            description: "Changes a schedule's repeat, recipients or an Account rollup's Sub-accounts, pauses or resumes it, or (Admins) takes it over, after which it runs with the Admin's rights.",
            input: z::object([
                ("id", ID.clone()),
                ("rule", recurrence(time_zone()).optional()),
                ("recipients", recipients().optional()),
                ("clients", client_recipients().optional()),
                ("clientIds", rollup_clients().optional()),
                ("paused", z::boolean().optional()),
                ("takeOver", z::boolean().optional()),
            ]),
            output: schedule(),
            scope: ToolScope::Either,
            tables: vec![SCHEDULE.table, REPORT.table],
            action_class: ActionClass::Reversible,
            permission: perm(RoleAction::Edit),
            includes: vec![PLACE_TOOL],
            nested_authority: Some(true),
            copy: configuration(),
            examples: vec![json!({ "id": EXAMPLE_ID, "paused": true })],
            handler: using(deps, schedule_update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "reports.schedules.list",
            title: "List report schedules",
            description: "The report schedules here whose report you may open, newest first, or one report's when you give reportId: each with its repeat, recipients, chosen Sub-accounts, status and next run, and your access to its report (only view: you cannot change it). status keeps those in one status. From the Account, wholeAccount lists every Sub-account's schedules you may open there (the agency's Scheduled reports), each naming its Sub-account (clientId, clientName, clientPaused), its report's name and sections, its email's subject and the addresses it emails now; search keeps those whose Sub-account's name or a recipient's email holds the words. At most 100 a page with wholeAccount.",
            input: madops_base::kit::list_query::with_query(z::object([
                ("reportId", ID.clone().optional()),
                ("wholeAccount", z::query_boolean().optional()),
                ("status", z::enumeration(&SCHEDULE_STATUSES).optional()),
                ("search", z::string().trim().min(1).max(200).optional()),
                ("cursor", z::string().regex("^\\d{1,9}$", None).optional()),
                ("limit", z::coerce_number().int().min(1).max(100).optional()),
            ]), "search"),
            output: z::object([
                (
                    "schedules",
                    z::array(schedule().extend([
                        ("access", access_enum()),
                        ("clientId", ID.clone().optional()),
                        ("clientName", z::string().optional()),
                        ("clientPaused", z::boolean().optional()),
                        ("reportName", z::string().optional()),
                        ("sections", z::array(z::string()).optional()),
                        ("subject", z::string().optional()),
                        ("recipientEmails", z::array(z::string()).optional()),
                        ("auto", z::boolean().optional()),
                    ])),
                ),
                ("cursor", z::string().nullable().optional()),
            ]),
            scope: ToolScope::Either,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: perm(RoleAction::View),
            examples: vec![json!({}), json!({ "reportId": EXAMPLE_ID }), json!({ "wholeAccount": true, "status": "paused" }), json!({ "wholeAccount": true, "search": "owner@acme.example" })],
            handler: madops_base::kit::list_query::query_as("search", using(deps, schedule_list)),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "reports.schedules.delete",
            title: "Delete a report schedule",
            description: "Stops and deletes a report schedule. The report itself stays.",
            input: z::object([("id", ID.clone())]),
            output: schedule(),
            scope: ToolScope::Either,
            tables: vec![SCHEDULE.table],
            action_class: ActionClass::Reversible,
            permission: perm(RoleAction::Delete),
            copy: configuration(),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: using(deps, schedule_delete),
            ..Tool::default()
        }),
    ]
}
