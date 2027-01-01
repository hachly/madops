// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use madops_base::attention::fix_page;
use madops_base::context::{BusinessEventInput, Ctx, OutsideAgain, kept};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::json::{iso_ms, js_number};
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, Place, db_of, invalid, not_found, place_of, record_tool};
use madops_base::seams::engine::{DueEvent, ScheduledEventInput, cancel_events, due_event, schedule_event, take_due};
use madops_base::shared::wall_clock;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::z::{self, Schema, value_string};
use serde_json::{Value, json};

use crate::marketing::ads::common::{AD, AD_ACCOUNT, ad_account_here, ad_account_revoked, ad_networks_of, connection, makes_ads_of, read_whole_next, status_of_delivery};
use crate::marketing::ads::levels::{AD_CAMPAIGN, AD_SET, Level, Period, figures_by, stand};
use crate::marketing::common::{CAMPAIGN, MARKETING, instant};
use crate::objects::{ObjectKind, ObjectUndo, Remove, Row, UndoHooks, change_row, field, id_of, insert_row, iso_or_null, js_number_value, load_row, log_change, number, obj, principal_of, rows_of, same_stored, text, undo_target_with};
use crate::outside::{again, outside};

pub const RULE_TOOL: &str = "ad-rules.check";
const EVERY_MS: i64 = 60 * 60_000;
const MONEY: [&str; 4] = ["cost-per-lead", "cost-per-conversion", "cpc", "spend"];

pub static AD_RULE: ObjectKind = ObjectKind {
    stamped: true,
    ..ObjectKind::new("ad-rule", "ad_rules", &["ad_account_id", "name", "level", "target_ids", "metric", "op", "value", "days", "action", "active", "set_by", "deleted_at"], Remove::Trash)
};

fn last_run_schema() -> Schema {
    z::object([
        ("at", instant()),
        ("matched", z::array(z::object([("id", ID.clone()), ("name", z::string()), ("value", z::number().nullable())]))),
        ("paused", z::array(ID.clone())),
        ("failed", z::array(z::object([("id", ID.clone()), ("reason", z::string())]))),
    ])
    .nullable()
}

fn level_of(name: &str) -> Level {
    match name {
        "campaign" => Level::Campaign,
        "ad-set" => Level::AdSet,
        _ => Level::Ad,
    }
}

pub fn kind_of(level: Level) -> &'static ObjectKind {
    match level {
        Level::Campaign => &AD_CAMPAIGN,
        Level::AdSet => &AD_SET,
        Level::Ad => &AD,
    }
}

fn ids_of(value: &Value) -> Vec<String> {
    value.as_array().map(|a| a.iter().map(value_string).collect()).unwrap_or_default()
}

fn rule_out(row: &Row) -> Value {
    let last = last_run_schema().parse(field(row, "last_run")).unwrap_or(Value::Null);
    json!({
        "id": id_of(row),
        "adAccountId": value_string(field(row, "ad_account_id")),
        "name": text(field(row, "name")),
        "level": field(row, "level"),
        "targetIds": if field(row, "target_ids").is_array() { field(row, "target_ids").clone() } else { json!([]) },
        "metric": field(row, "metric"),
        "op": if field(row, "op").as_str() == Some("below") { "below" } else { "above" },
        "value": js_number_value(number(field(row, "value"))),
        "days": js_number_value(number(field(row, "days"))),
        "action": if field(row, "action").as_str() == Some("notify") { "notify" } else { "pause" },
        "active": field(row, "active").as_bool() == Some(true),
        "lastRun": last,
        "createdAt": iso_or_null(field(row, "created_at")).unwrap_or_else(|| iso_ms(0)),
    })
}

async fn schedule_check(db: &Db, id: &str, now: i64, at: i64) -> Result<(), Error> {
    schedule_event(
        db,
        &ScheduledEventInput {
            data: Some(obj(vec![("ruleId", json!(id))])),
            now: Some(now),
            tool: Some(RULE_TOOL.into()),
            ..ScheduledEventInput::new(format!("{RULE_TOOL}:{id}"), "ad-rules.check-due", at)
        },
    )
    .await
}

async fn keep_rule_check(db: &Db, ctx: &Ctx, rule: &Row) -> Result<(), Error> {
    let id = id_of(rule);
    if field(rule, "active").as_bool() != Some(true) || rule.get("deleted_at") != Some(&Value::Null) {
        cancel_events(db, &format!("{RULE_TOOL}:{id}")).await?;
        return Ok(());
    }
    let now = ctx.now();
    schedule_check(db, &id, now, now + EVERY_MS).await
}

fn days_back(now: i64, zone: &str, back: i64) -> Result<Period, Error> {
    if !wall_clock::is_time_zone(zone) {
        return Err(Error::other(format!("Invalid time zone specified: {zone}")));
    }
    let day = |ms: i64| wall_clock::date_of(ms, zone).into_string();
    Ok(Period { from: Some(day(now - back * 86_400_000)), to: Some(day(now)) })
}

pub fn value_of(metric: &str, f: &Value) -> Option<f64> {
    let spend = number(&f["spendMicros"]);
    let cost = |per: &Value| match per.as_f64() {
        Some(p) => Some(p),
        None if spend > 0.0 => Some(f64::INFINITY),
        None => None,
    };
    match metric {
        "cost-per-lead" => cost(&f["costPerLeadMicros"]),
        "cost-per-conversion" => cost(&f["costPerConversionMicros"]),
        "cpc" => cost(&f["cpcMicros"]),
        "ctr" => f["ctr"].as_f64(),
        "spend" => Some(spend),
        "leads" => f["leads"].as_f64(),
        "conversions" => f["conversions"].as_f64(),
        "clicks" => f["clicks"].as_f64(),
        "impressions" => f["impressions"].as_f64(),
        _ => None,
    }
}

struct Target {
    row: Row,
    name: String,
}

async fn targets_of(db: &Db, place: &Place, level: Level, ad_account_id: &str, target_ids: &Value) -> Result<Vec<Target>, Error> {
    let ids = ids_of(target_ids);
    let ids_param = if ids.is_empty() { Param::Null } else { Param::array(&ids) };
    let params = [Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(ad_account_id), ids_param];
    if level == Level::Ad {
        let found = rows_of(
            &db.query(
                "SELECT a.*, c.name AS label FROM ads a JOIN campaigns c ON c.sub_account_id = a.sub_account_id AND c.account_id = a.account_id AND c.id = a.id
        WHERE a.sub_account_id = $1 AND a.account_id = $2 AND a.ad_account_id = $3 AND c.deleted_at IS NULL AND ($4::uuid[] IS NULL OR a.id = ANY ($4::uuid[])) ORDER BY a.id",
                &params,
            )
            .await?,
        );
        return Ok(found.into_iter().map(|r| Target { name: text(field(&r, "label")), row: r }).collect());
    }
    let table = kind_of(level).table;
    let found = rows_of(
        &db.query(
            &format!("SELECT * FROM {table} WHERE sub_account_id = $1 AND account_id = $2 AND ad_account_id = $3 AND deleted_at IS NULL AND ($4::uuid[] IS NULL OR id = ANY ($4::uuid[])) ORDER BY id"),
            &params,
        )
        .await?,
    );
    Ok(found.into_iter().map(|r| Target { name: text(field(&r, "name")), row: r }).collect())
}

struct Match {
    row: Row,
    name: String,
    value: Option<f64>,
}

async fn matches(db: &Db, place: &Place, rule: &Row, account: &Row, now: i64) -> Result<Vec<Match>, Error> {
    let level = level_of(&value_string(field(rule, "level")));
    let targets = targets_of(db, place, level, &value_string(field(rule, "ad_account_id")), field(rule, "target_ids")).await?;
    let period = days_back(now, &value_string(field(account, "time_zone")), number(field(rule, "days")) as i64 - 1)?;
    let ids: Vec<String> = targets.iter().map(|t| id_of(&t.row)).collect();
    let figures: HashMap<String, Value> = figures_by(db, place, level, &ids, &period).await?;
    let metric = value_string(field(rule, "metric"));
    let threshold = number(field(rule, "value"));
    let below = field(rule, "op").as_str() == Some("below");
    let mut out = Vec::new();
    for t in targets {
        let Some(value) = figures.get(&id_of(&t.row)).and_then(|f| value_of(&metric, f)) else { continue };
        if if below { value < threshold } else { value > threshold } {
            out.push(Match { row: t.row, name: t.name, value: value.is_finite().then_some(value) });
        }
    }
    Ok(out)
}

fn in_words(metric: &str) -> String {
    match metric {
        "cpc" => "cost per click".into(),
        "ctr" => "click-through rate".into(),
        other => other.replace('-', " "),
    }
}

fn shown(metric: &str, value: f64, currency: &str) -> String {
    if MONEY.contains(&metric) {
        madops_base::shared::money::display(value.round() as i128, currency)
    } else if metric == "ctr" {
        format!("{}%", js_number(value))
    } else {
        js_number(value)
    }
}

async fn check_targets(db: &Db, place: &Place, ad_account_id: &str, level: Level, ids: &[String]) -> Result<(), Error> {
    if ids.is_empty() {
        return Ok(());
    }
    let found = targets_of(db, place, level, ad_account_id, &json!(ids)).await?;
    let known: Vec<String> = found.iter().map(|f| id_of(&f.row)).collect();
    if let Some(missing) = ids.iter().position(|id| !known.contains(id)) {
        let what = match level {
            Level::Campaign => "Ad campaigns",
            Level::AdSet => "Ad sets",
            Level::Ad => "ads",
        };
        return Err(invalid(&format!("targetIds.{missing}"), format!("Not found among this ad account's {what}.")).into());
    }
    Ok(())
}

fn unique(ids: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for id in ids {
        if !out.contains(id) {
            out.push(id.clone());
        }
    }
    out
}

async fn ad_rules_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let account = ad_account_here(&ctx, db, &place, &nets, &value_string(&input["adAccountId"]), false).await?;
    let level = value_string(&input["level"]);
    let targets = ids_of(input.get("targetIds").unwrap_or(&json!([])));
    check_targets(db, &place, &id_of(&account), level_of(&level), &targets).await?;
    let row = insert_row(
        db,
        &place,
        &AD_RULE,
        &obj(vec![
            ("id", json!(madops_base::ids::new_id())),
            ("ad_account_id", json!(id_of(&account))),
            ("name", input["name"].clone()),
            ("level", json!(level)),
            ("target_ids", json!(unique(&targets))),
            ("metric", input["metric"].clone()),
            ("op", input["op"].clone()),
            ("value", input["value"].clone()),
            ("days", input["days"].clone()),
            ("action", input.get("action").cloned().unwrap_or_else(|| json!("pause"))),
            ("active", input.get("active").cloned().unwrap_or(json!(true))),
            ("set_by", json!(principal_of(&ctx))),
        ]),
    )
    .await?;
    log_change(&ctx, &AD_RULE, None, &row);
    keep_rule_check(db, &ctx, &row).await?;
    Ok(rule_out(&row))
}

fn failed_key(rule_id: &str) -> String {
    format!("ad-rule-failed:ad-rule:{rule_id}")
}

async fn ad_rules_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let Some(before) = load_row(db, &place, &AD_RULE, &value_string(&input["id"]), true).await?.filter(|b| field(b, "deleted_at").is_null()) else {
        return Err(not_found().into());
    };
    let account = ad_account_here(&ctx, db, &place, &nets, &value_string(field(&before, "ad_account_id")), false).await?;
    let level = input.get("level").map_or_else(|| value_string(field(&before, "level")), value_string);
    let targets = match input.get("targetIds") {
        Some(t) => ids_of(t),
        None if input.get("level").is_none() => ids_of(field(&before, "target_ids")),
        None => Vec::new(),
    };
    check_targets(db, &place, &id_of(&account), level_of(&level), &targets).await?;
    let mut values = Row::new();
    for name in ["name", "level", "metric", "op", "value", "days", "action", "active"] {
        if let Some(v) = input.get(name) {
            values.insert(name.into(), v.clone());
        }
    }
    if input.get("targetIds").is_some() || input.get("level").is_some() {
        values.insert("target_ids".into(), json!(unique(&targets)));
    }
    if let Some(deleted) = input.get("deleted").and_then(Value::as_bool) {
        values.insert("deleted_at".into(), if deleted { json!(iso_ms(ctx.now())) } else { Value::Null });
    }
    let mut was = before.clone();
    was.insert("value".into(), js_number_value(number(field(&before, "value"))));
    if !values.iter().any(|(column, value)| !same_stored(field(&was, column), value)) {
        return Ok(kept(&ctx, rule_out(&before)));
    }
    values.insert("set_by".into(), json!(principal_of(&ctx)));
    let (row, _) = change_row(&ctx, db, &place, &AD_RULE, &was, &values, false).await?;
    if ["level", "target_ids", "metric", "op", "value", "days", "action", "active"].iter().any(|key| values.get(*key).is_some_and(|value| !same_stored(field(&was, key), value))) {
        db.execute(
            "UPDATE ad_rules SET last_run = last_run - 'told' WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(id_of(&row))],
        )
        .await?;
    }
    let on = |rule: &Row| field(rule, "active").as_bool() == Some(true) && field(rule, "deleted_at").is_null();
    if on(&before) && !on(&row) {
        let id = id_of(&row);
        ctx.activity.event(BusinessEventInput::new("marketing.ad-rule.stopped", obj(vec![("ruleId", json!(id)), ("attentionResolved", json!(failed_key(&id)))])));
    }
    keep_rule_check(db, &ctx, &row).await?;
    Ok(rule_out(&row))
}

async fn ad_rules_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    if let Some(id) = input.get("adAccountId").and_then(Value::as_str) {
        ad_account_here(&ctx, db, &place, &nets, id, false).await?;
    }
    let found = rows_of(
        &db.query(
            "SELECT * FROM ad_rules WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND ($3::uuid IS NULL OR ad_account_id = $3) ORDER BY created_at DESC, id DESC",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from_value(input.get("adAccountId").unwrap_or(&Value::Null))],
        )
        .await?,
    );
    let mut out = Vec::new();
    for r in found {
        if ad_account_here(&ctx, db, &place, &nets, &value_string(field(&r, "ad_account_id")), false).await.is_ok() {
            out.push(rule_out(&r));
        }
    }
    Ok(json!({ "rules": out }))
}

async fn ad_rules_check(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let mut db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let none = |id: Value| json!({ "ruleId": id, "matched": 0, "paused": 0, "failed": 0 });
    let event: DueEvent = serde_json::from_value(input.clone()).map_err(|e| Error::other(e.to_string()))?;
    if !take_due(db, &event.event_id).await? {
        return Ok(kept(&ctx, none(Value::Null)));
    }
    let given = &input["data"]["ruleId"];
    let id = (given.is_string() && ID.parse(given).is_ok()).then(|| value_string(given));
    let rule = match &id {
        Some(id) => load_row(db, &place, &AD_RULE, id, false).await?,
        None => None,
    };
    let Some(rule) = rule.filter(|r| field(r, "active").as_bool() == Some(true) && field(r, "deleted_at").is_null()) else {
        return Ok(kept(&ctx, none(json!(id))));
    };
    keep_rule_check(db, &ctx, &rule).await?;
    let rule_id = id_of(&rule);
    let Some(account) = load_row(db, &place, &AD_ACCOUNT, &value_string(field(&rule, "ad_account_id")), false).await?.filter(|a| field(a, "status").as_str() == Some("connected")) else {
        return Ok(kept(&ctx, none(json!(rule_id))));
    };
    let now = ctx.now();
    let found = matches(db, &place, &rule, &account, now).await?;
    let level = level_of(&value_string(field(&rule, "level")));
    let mut stood: Vec<Row> = found.iter().map(|m| m.row.clone()).collect();
    stand(db, &place, level, &mut stood).await?;
    let action = value_string(field(&rule, "action"));
    let on = |m: &Match, now: &Row| matches!(field(if action == "pause" { &m.row } else { now }, "delivery").as_str(), Some("active" | "in-review" | "held"));
    let running: Vec<&Match> = found.iter().zip(&stood).filter(|(m, now)| field(&m.row, "external_ref").is_string() && on(m, now)).map(|(m, _)| m).collect();
    let read_only = action == "pause" && makes_ads_of(&account) == "no";
    let pausing: Vec<&Match> = if action == "pause" && !read_only { running.clone() } else { Vec::new() };
    let network_name = value_string(field(&account, "network"));
    let label = nets.get(&network_name).map_or_else(|| network_name.clone(), |n| n.label());
    let rule_name = text(field(&rule, "name"));
    let mut failed: Vec<Value> = if read_only {
        running
            .iter()
            .map(|m| json!({ "id": id_of(&m.row), "reason": format!("{} may only read ads at {label}, so this rule cannot pause them there.", value_string(field(&account, "name"))) }))
            .collect()
    } else {
        Vec::new()
    };
    let mut paused: Vec<String> = Vec::new();
    let mut revoked: Option<String> = None;
    if !pausing.is_empty() {
        let link = connection(Some(&ctx), db, &nets, &account, false).await?;
        let asks: Vec<(String, String)> = pausing.iter().map(|m| (id_of(&m.row), value_string(field(&m.row, "external_ref")))).collect();
        let level_name = level.name();
        let answers = outside(&ctx, again(OutsideAgain::ChecksFirst), move || async move {
            let mut out = Vec::new();
            for (id, external_ref) in &asks {
                let answer = link.network.call("setStatus", vec![json!(link.token), json!(link.ref_), json!(external_ref), json!("paused"), json!(level_name)]).await.map_err(Error::from)?;
                out.push(json!({ "id": id, "answer": answer }));
            }
            Ok(Value::Array(out))
        })
        .await?;
        db = db_of(&ctx)?;
        for a in answers.as_array().cloned().unwrap_or_default() {
            let object_id = value_string(&a["id"]);
            if a["answer"]["ok"].as_bool() == Some(true) {
                paused.push(object_id);
                continue;
            }
            failed.push(json!({ "id": object_id, "reason": a["answer"]["reason"] }));
            if a["answer"]["revoked"].as_bool() == Some(true) {
                revoked = Some(value_string(&a["answer"]["reason"]));
            }
        }
        if let Some(reason) = &revoked {
            ad_account_revoked(&ctx, &place, &nets, &account, reason);
        }
        if !paused.is_empty() {
            read_whole_next(db, &place, &id_of(&account)).await?;
        }
        for object_id in &paused {
            let kind = kind_of(level);
            let Some(row) = load_row(db, &place, kind, object_id, true).await?.filter(|r| field(r, "delivery").as_str() != Some("paused")) else { continue };
            change_row(&ctx, db, &place, kind, &row, &obj(vec![("delivery", json!("paused")), ("delivery_reason", json!(format!("Paused by the rule \"{rule_name}\".")))]), true).await?;
            if level == Level::Ad
                && let Some(calendar) = load_row(db, &place, &CAMPAIGN, object_id, true).await?
            {
                change_row(&ctx, db, &place, &CAMPAIGN, &calendar, &obj(vec![("status", json!(status_of_delivery("paused")))]), true).await?;
            }
        }
    }
    let told_before = ids_of(&field(&rule, "last_run")["told"]);
    let last_run = json!({
        "told": if action == "notify" { running.iter().map(|m| id_of(&m.row)).collect::<Vec<_>>() } else { Vec::new() },
        "at": iso_ms(now),
        "matched": found.iter().map(|m| json!({ "id": id_of(&m.row), "name": m.name, "value": m.value.map_or(Value::Null, js_number_value) })).collect::<Vec<_>>(),
        "paused": paused,
        "failed": failed,
    });
    let updated = db.execute(
        "UPDATE ad_rules SET last_run = $4::jsonb WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND last_run IS DISTINCT FROM $4::jsonb",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(rule_id.as_str()), Param::from(madops_base::json::stringify(&last_run))],
    )
    .await?;
    if updated > 0 {
        ctx.activity.event(BusinessEventInput::new("marketing.ad-rule.checked", obj(vec![("ruleId", json!(rule_id)), ("matched", json!(found.len()))])));
    }
    let metric = value_string(field(&rule, "metric"));
    let currency = value_string(field(&account, "currency"));
    let told: Vec<&Match> = if action == "notify" { running.iter().filter(|m| !told_before.contains(&id_of(&m.row))).copied().collect() } else { found.iter().filter(|m| paused.contains(&id_of(&m.row))).collect() };
    let set_by = value_string(field(&rule, "set_by"));
    if !told.is_empty() {
        let named = told
            .iter()
            .take(5)
            .map(|m| format!("{} ({})", m.name, m.value.map_or_else(|| "no figure".to_owned(), |v| shown(&metric, v, &currency))))
            .collect::<Vec<_>>()
            .join(", ");
        let mut data = obj(vec![("ruleId", json!(rule_id)), ("action", json!(action)), ("objects", json!(told.iter().map(|m| id_of(&m.row)).collect::<Vec<_>>()))]);
        if let Some(user) = set_by.strip_prefix("user:") {
            let more = if told.len() > 5 { format!(" and {} more", told.len() - 5) } else { String::new() };
            data.insert(
                "notify".into(),
                json!({
                    "userIds": [user],
                    "kind": "record.changed",
                    "title": format!("{} the ad rule \"{rule_name}\"", if action == "pause" { "Paused by" } else { "Flagged by" }),
                    "body": format!("{named}{more}: {} {} {} {}.", in_words(&metric), value_string(field(&rule, "op")), shown(&metric, number(field(&rule, "value")), &currency), match value_string(field(&rule, "days")).as_str() { "1" => "today".to_owned(), days => format!("over {days} days") }),
                    "recordId": rule_id,
                    "recordKind": "ad-rule",
                }),
            );
        }
        ctx.activity.event(BusinessEventInput::new("marketing.ad-rule.fired", data));
    }
    if !failed.is_empty() {
        let reason = value_string(&failed[0]["reason"]);
        let title = format!("The ad rule \"{rule_name}\" could not pause {}", if failed.len() == 1 { "one of its objects".to_owned() } else { format!("{} of its objects", failed.len()) });
        let sub = ctx.tenant.sub_account_id.as_deref();
        let (detail, fix) = if read_only {
            (
                format!("{reason} Pause them in {label}'s own ad manager now, and connect the ad account again with the right to manage ads so the rule can protect it."),
                json!({ "label": "Connect the ad account again", "tool": null, "input": null, "url": fix_page(sub, "settings/ad-accounts") }),
            )
        } else {
            (
                format!("{reason} It tries again at its next hourly check; pause them by hand meanwhile."),
                json!({ "label": "Review the rule", "tool": "ad-rules.update", "input": { "id": rule_id }, "url": fix_page(sub, "marketing/ads/rules") }),
            )
        };
        ctx.activity.event(BusinessEventInput::new(
            "marketing.ad-rule.failed",
            obj(vec![
                ("ruleId", json!(rule_id)),
                (
                    "attention",
                    json!({
                        "key": failed_key(&rule_id),
                        "kind": "ad-rule-failed",
                        "title": title,
                        "detail": detail,
                        "about": { "kind": AD_RULE.kind, "id": rule_id },
                        "fix": fix,
                        "right": { "module": MARKETING, "action": "publish" },
                    }),
                ),
            ]),
        ));
    }
    let failed_before = field(&rule, "last_run")["failed"].as_array().is_some_and(|f| !f.is_empty());
    if failed.is_empty() && failed_before && action == "pause" {
        ctx.activity.event(BusinessEventInput::new("marketing.ad-rule.recovered", obj(vec![("ruleId", json!(rule_id)), ("attentionResolved", json!(failed_key(&rule_id)))])));
    }
    let out = json!({ "ruleId": rule_id, "matched": found.len(), "paused": paused.len(), "failed": failed.len() });
    Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
}

pub struct RuleUndo {
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

#[async_trait]
impl UndoHooks for RuleUndo {
    async fn after(&self, db: &Db, _place: &Place, _was: Option<&Row>, row: Option<&Row>, _state: &Value) -> Result<(), Error> {
        let Some(row) = row else { return Ok(()) };
        let id = id_of(row);
        if field(row, "active").as_bool() != Some(true) || row.get("deleted_at") != Some(&Value::Null) {
            cancel_events(db, &format!("{RULE_TOOL}:{id}")).await?;
            return Ok(());
        }
        let now = (self.now)();
        schedule_check(db, &id, now, now + EVERY_MS).await
    }
}

pub fn ad_rule_undo(now: Arc<dyn Fn() -> i64 + Send + Sync>) -> ObjectUndo {
    undo_target_with(&AD_RULE, Arc::new(RuleUndo { now }))
}

pub fn rule_tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "ad-rules.create",
            title: "Add an ad rule",
            description: "Adds a rule over an ad account's Ad campaigns, Ad sets or ads, checked every hour: when a figure over the last days passes a value (cost per lead above 25 over 3 days, CTR below 1% over 7), each object that passes it is paused at its network, or (action notify) whoever set it is told once, and again only when another passes it or the same one passes it anew. A cost with nothing to divide by (spend and no leads) counts as above any value. It never raises spend.",
            input: z::object([("adAccountId", ID.clone()), ("name", z::string().trim().min(1).max(200)), ("level", z::enumeration(&["campaign", "ad-set", "ad"]).describe("What it watches: Ad campaigns, Ad sets or Ads.")), ("targetIds", z::array(ID.clone()).max(200).optional().describe("Only these objects of its level; every one in the ad account when absent.")), ("metric", z::enumeration(&["cost-per-lead", "cost-per-conversion", "cpc", "ctr", "spend", "leads", "conversions", "clicks", "impressions"]).describe("cost-per-lead, cost-per-conversion, cpc, spend (money), ctr (percent), or a count: leads, conversions, clicks, impressions.")), ("op", z::enumeration(&["above", "below"])), ("value", z::number().gte(0).lte(1000000000000000.0).describe("Money in micros of the ad account's currency (25,000,000 is 25), CTR in percent, else a count.")), ("days", z::number().int().gte(1).lte(90).describe("Over the last this many days, today included, in the ad account's time zone.")), ("action", z::enumeration(&["pause", "notify"]).optional().describe("pause (the default) pauses each object that passes it at its network; notify only tells whoever set the rule.")), ("active", z::boolean().optional())]),
            output: z::object([("id", ID.clone()), ("adAccountId", ID.clone()), ("name", z::string()), ("level", z::enumeration(&["campaign", "ad-set", "ad"])), ("targetIds", z::array(ID.clone()).describe("The objects it watches; empty for every one of its level in the ad account.")), ("metric", z::enumeration(&["cost-per-lead", "cost-per-conversion", "cpc", "ctr", "spend", "leads", "conversions", "clicks", "impressions"])), ("op", z::enumeration(&["above", "below"])), ("value", z::number().describe("Money in micros of the ad account's currency (cost per lead, per conversion, CPC, spend), CTR in percent, else a count.")), ("days", z::number().int().describe("Over the last this many days, today included, in the ad account's time zone.")), ("action", z::enumeration(&["pause", "notify"])), ("active", z::boolean()), ("lastRun", z::object([("at", instant()), ("matched", z::array(z::object([("id", ID.clone()), ("name", z::string()), ("value", z::number().nullable())]))), ("paused", z::array(ID.clone())), ("failed", z::array(z::object([("id", ID.clone()), ("reason", z::string())])))]).nullable().describe("What its last hourly check found and did.")), ("createdAt", instant())]),
            tables: vec!["ad_rules"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "marketing", action: RoleAction::Publish },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A rule watches one Sub-account's own ad account.") },
            examples: vec![json!({ "adAccountId": EXAMPLE_ID, "name": "Pause costly leads", "level": "ad", "metric": "cost-per-lead", "op": "above", "value": 25000000, "days": 3 })],
            handler: handler(ad_rules_create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ad-rules.update",
            title: "Change an ad rule",
            description: "Changes an ad rule, turns it off (active false) or on, or puts it in the trash (deleted true); undo puts it back as it was.",
            input: z::object([("id", ID.clone()), ("name", z::string().trim().min(1).max(200).optional()), ("level", z::enumeration(&["campaign", "ad-set", "ad"]).describe("What it watches: Ad campaigns, Ad sets or Ads.").optional()), ("targetIds", z::array(ID.clone()).max(200).optional().describe("Only these objects of its level; every one in the ad account when absent.")), ("metric", z::enumeration(&["cost-per-lead", "cost-per-conversion", "cpc", "ctr", "spend", "leads", "conversions", "clicks", "impressions"]).describe("cost-per-lead, cost-per-conversion, cpc, spend (money), ctr (percent), or a count: leads, conversions, clicks, impressions.").optional()), ("op", z::enumeration(&["above", "below"]).optional()), ("value", z::number().gte(0).lte(1000000000000000.0).describe("Money in micros of the ad account's currency (25,000,000 is 25), CTR in percent, else a count.").optional()), ("days", z::number().int().gte(1).lte(90).describe("Over the last this many days, today included, in the ad account's time zone.").optional()), ("action", z::enumeration(&["pause", "notify"]).optional().describe("pause (the default) pauses each object that passes it at its network; notify only tells whoever set the rule.")), ("active", z::boolean().optional()), ("deleted", z::boolean().optional().describe("true puts it in the trash; undo brings it back."))]),
            output: z::object([("id", ID.clone()), ("adAccountId", ID.clone()), ("name", z::string()), ("level", z::enumeration(&["campaign", "ad-set", "ad"])), ("targetIds", z::array(ID.clone()).describe("The objects it watches; empty for every one of its level in the ad account.")), ("metric", z::enumeration(&["cost-per-lead", "cost-per-conversion", "cpc", "ctr", "spend", "leads", "conversions", "clicks", "impressions"])), ("op", z::enumeration(&["above", "below"])), ("value", z::number().describe("Money in micros of the ad account's currency (cost per lead, per conversion, CPC, spend), CTR in percent, else a count.")), ("days", z::number().int().describe("Over the last this many days, today included, in the ad account's time zone.")), ("action", z::enumeration(&["pause", "notify"])), ("active", z::boolean()), ("lastRun", z::object([("at", instant()), ("matched", z::array(z::object([("id", ID.clone()), ("name", z::string()), ("value", z::number().nullable())]))), ("paused", z::array(ID.clone())), ("failed", z::array(z::object([("id", ID.clone()), ("reason", z::string())])))]).nullable().describe("What its last hourly check found and did.")), ("createdAt", instant())]),
            tables: vec!["ad_rules"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "marketing", action: RoleAction::Publish },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A rule watches one Sub-account's own ad account.") },
            examples: vec![json!({ "id": EXAMPLE_ID, "value": 30000000 }), json!({ "id": EXAMPLE_ID, "active": false })],
            handler: handler(ad_rules_update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ad-rules.list",
            title: "List ad rules",
            description: "The Sub-account's ad rules, of one ad account or all, with what each last check found and did.",
            input: z::object([("adAccountId", ID.clone().optional())]),
            output: z::object([("rules", z::array(z::object([("id", ID.clone()), ("adAccountId", ID.clone()), ("name", z::string()), ("level", z::enumeration(&["campaign", "ad-set", "ad"])), ("targetIds", z::array(ID.clone()).describe("The objects it watches; empty for every one of its level in the ad account.")), ("metric", z::enumeration(&["cost-per-lead", "cost-per-conversion", "cpc", "ctr", "spend", "leads", "conversions", "clicks", "impressions"])), ("op", z::enumeration(&["above", "below"])), ("value", z::number().describe("Money in micros of the ad account's currency (cost per lead, per conversion, CPC, spend), CTR in percent, else a count.")), ("days", z::number().int().describe("Over the last this many days, today included, in the ad account's time zone.")), ("action", z::enumeration(&["pause", "notify"])), ("active", z::boolean()), ("lastRun", z::object([("at", instant()), ("matched", z::array(z::object([("id", ID.clone()), ("name", z::string()), ("value", z::number().nullable())]))), ("paused", z::array(ID.clone())), ("failed", z::array(z::object([("id", ID.clone()), ("reason", z::string())])))]).nullable().describe("What its last hourly check found and did.")), ("createdAt", instant())])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A rule watches one Sub-account's own ad account.") },
            examples: vec![json!({  })],
            handler: handler(ad_rules_list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ad-rules.check",
            title: "Check an ad rule",
            description: "For the platform's timers only: every hour an active ad rule reads its objects' figures and pauses each that passes it at its network (or tells whoever set it).",
            input: due_event(),
            output: z::object([("ruleId", ID.clone().nullable()), ("matched", z::number().int()), ("paused", z::number().int()), ("failed", z::number().int())]),
            tables: vec!["ad_rules", "ad_campaigns", "ad_sets", "ads", "campaigns"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("What it paused is resumed with ad-campaigns.pause, ad-sets.pause or ads.pause (paused false)."),
            principals: vec![PrincipalKind::System],
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A rule watches one Sub-account's own ad account.") },
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": "ad-rules.check-due", "recordKind": null, "recordId": null, "data": { "ruleId": EXAMPLE_ID }, "activityId": null, "occurredAt": "2027-01-18T10:00:00.000Z" })],
            handler: handler(ad_rules_check),
            ..Tool::default()
        }),
    ]
}
