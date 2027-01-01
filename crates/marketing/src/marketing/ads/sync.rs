// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap};

use madops_base::context::{BusinessEventInput, Ctx, OutsideAgain, kept};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::js::{date_parse, truthy};
use madops_base::json::iso_ms;
use madops_base::record::running_ads::PLAN_END_SETTING;
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, Place, db_of, place_of, record_tool};
use madops_base::seams::engine::{DueEvent, due_event, take_due};
use madops_base::shared::wall_clock;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::z::{self, value_string};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::ad_keywords::stored_keyword;
use crate::marketing::ads::ads::tell_delivery;
use crate::marketing::ads::audiences::{Stands, stands_of};
use crate::marketing::ads::common::{AD, AD_ACCOUNT, AD_SYNC_EVERY_MS, AdNets, ad_account_here, ad_account_revoked, ad_content_of, ad_networks_of, ad_row, connected_ad_accounts, connection, keep_ad_sync, lead_connection, leads_back, leads_stopped, makes_ads_of, read_whole_next, schedule_ad_sync_with, takes_leads, tell_sign_in_ends, settle_dataset, status_of_delivery};
use crate::marketing::ads::conversions::{first_dataset, sends_to_first};
use crate::marketing::ads::leads::{LeadsAsk, known_form_refs, leads_ask, read_lead_forms, take_leads};
use crate::marketing::ads::levels::{AD_CAMPAIGN, AD_SET, Level, held_key, held_reason, schedule_onto_ads, tell_held};
use crate::marketing::ads::new_contacts::{clicks_to_ask, new_contacts_by_day, take_clicks};
use crate::marketing::ads::publish_intent::{intent_of, unsure_key, unsure_of};
use crate::marketing::ads::rules::kind_of;
use crate::marketing::ads::running::running_there;
use crate::marketing::common::CAMPAIGN;
use crate::networks::meta_ads::page_lost;
use crate::objects::{ObjectKind, Row, change_row, field, id_of, insert_row, iso_or_null, load_row, log_change, number, obj, row_of, rows_of, same_stored, text};
use crate::outside::{Answer, again, outside};
use crate::providers::{Net, Thrown};

pub const SPEND_EVENT: &str = "ads.spend.synced";
const WHOLE_EVERY_MS: i64 = 4 * 3_600_000;
const REVIEW_WATCHED_MS: i64 = 2 * DAY_MS;
const DAY_MS: i64 = 86_400_000;
const PLAN_END_TRIES_MS: i64 = 3 * DAY_MS;

fn place_params(place: &Place) -> Vec<Param> {
    vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())]
}

fn result(ad_account_id: Value, added: i64, changed: i64, days: i64, status: &str, reason: Value) -> Value {
    json!({ "adAccountId": ad_account_id, "added": added, "changed": changed, "days": days, "status": status, "reason": reason })
}

fn is_id(value: &Value) -> bool {
    value.is_string() && ID.parse(value).is_ok()
}

#[derive(Clone)]
struct DayLevels {
    ad_set_id: String,
    ad_campaign_id: String,
    ad_campaign_name: Value,
    ad_campaign_ref: Value,
}

fn js_whole(value: &Value) -> f64 {
    let n = match value {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        _ => 0.0,
    };
    crate::marketing::common::js_round(if n.is_finite() { n } else { 0.0 }).max(0.0)
}

static DAY: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| Regex::new(r"^\d{4}-\d{2}-\d{2}$").expect("a fixed pattern"));

async fn keep_days(ctx: &Ctx, db: &Db, place: &Place, ad_id: &str, account: &Row, net: &Value, levels: Option<&DayLevels>) -> Result<i64, Error> {
    let mut reported: HashMap<String, Value> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    for d in net["days"].as_array().cloned().unwrap_or_default() {
        if let Some(day) = d["day"].as_str().filter(|day| DAY.is_match(day)) {
            if !reported.contains_key(day) {
                order.push(day.to_owned());
            }
            reported.insert(day.to_owned(), d.clone());
        }
    }
    let counted = new_contacts_by_day(db, place, ad_id, &value_string(field(account, "time_zone"))).await?;
    let mut params = place_params(place);
    params.push(Param::from(ad_id));
    let before = rows_of(
        &db.query("SELECT to_char(day, 'YYYY-MM-DD') AS day, spend_micros, impressions, clicks, results, leads, conversions, new_contacts FROM ad_days WHERE sub_account_id = $1 AND account_id = $2 AND ad_id = $3", &params)
            .await?,
    );
    let held: HashMap<String, Row> = before.iter().map(|b| (value_string(field(b, "day")), b.clone())).collect();
    let mut days: BTreeSet<String> = reported.keys().cloned().collect();
    days.extend(counted.keys().cloned());
    days.extend(before.iter().filter(|b| number(field(b, "new_contacts")) > 0.0).map(|b| value_string(field(b, "day"))));
    let held_number = |was: Option<&Row>, column: &str| was.map_or(0.0, |w| match field(w, column) {
        Value::Null => 0.0,
        v => number(v),
    });
    let mut changed = 0;
    for day in days {
        let d = reported.get(&day);
        let was = held.get(&day);
        let pick = |key: &str, column: &str| match d {
            Some(d) => js_whole(&d[key]),
            None => held_number(was, column),
        };
        let next = [
            ("spendMicros", "spend_micros", pick("spendMicros", "spend_micros")),
            ("impressions", "impressions", pick("impressions", "impressions")),
            ("clicks", "clicks", pick("clicks", "clicks")),
            ("results", "results", pick("results", "results")),
            ("leads", "leads", pick("leads", "leads")),
            ("conversions", "conversions", pick("conversions", "conversions")),
            ("newContacts", "new_contacts", counted.get(&day).copied().unwrap_or(0.0)),
        ];
        let same = was.is_some_and(|w| next.iter().all(|(_, column, n)| number(field(w, column)) == *n));
        if same {
            continue;
        }
        let mut params = place_params(place);
        params.push(Param::from(ad_id));
        params.push(Param::from(day.as_str()));
        for (_, _, n) in &next {
            params.push(Param::from(*n));
        }
        db.query(
            "INSERT INTO ad_days (sub_account_id, account_id, ad_id, day, spend_micros, impressions, clicks, results, leads, conversions, new_contacts) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
       ON CONFLICT (sub_account_id, account_id, ad_id, day) DO UPDATE SET spend_micros = EXCLUDED.spend_micros, impressions = EXCLUDED.impressions, clicks = EXCLUDED.clicks, results = EXCLUDED.results, leads = EXCLUDED.leads, conversions = EXCLUDED.conversions, new_contacts = EXCLUDED.new_contacts",
            &params,
        )
        .await?;
        let n = |i: usize| crate::objects::js_number_value(next[i].2);
        ctx.activity.event(BusinessEventInput::new(
            SPEND_EVENT,
            obj(vec![
                ("adId", json!(ad_id)),
                ("day", json!(day)),
                ("amountMicros", n(0)),
                ("currency", json!(value_string(field(account, "currency")))),
                ("adAccountId", json!(id_of(account))),
                ("network", json!(value_string(field(account, "network")))),
                ("campaignId", json!(ad_id)),
                ("adSetId", levels.map_or(Value::Null, |l| json!(l.ad_set_id))),
                ("adCampaignId", levels.map_or(Value::Null, |l| json!(l.ad_campaign_id))),
                ("adCampaignName", levels.map_or(Value::Null, |l| l.ad_campaign_name.clone())),
                ("adCampaignRef", levels.map_or(Value::Null, |l| l.ad_campaign_ref.clone())),
                ("impressions", n(1)),
                ("clicks", n(2)),
                ("results", n(3)),
                ("leads", n(4)),
                ("conversions", n(5)),
                ("newContacts", n(6)),
            ]),
        ));
        changed += 1;
    }
    Ok(changed)
}

async fn totals(db: &Db, place: &Place, ad_id: &str) -> Result<Value, Error> {
    let mut params = place_params(place);
    params.push(Param::from(ad_id));
    let t = db
        .query(
            "SELECT sum(spend_micros)::text AS s, sum(impressions)::text AS i, sum(clicks)::text AS c, sum(results)::text AS r, sum(leads)::text AS l, sum(conversions)::text AS v FROM ad_days WHERE sub_account_id = $1 AND account_id = $2 AND ad_id = $3",
            &params,
        )
        .await?
        .first()
        .map(row_of);
    let n = |key: &str| crate::objects::js_number_value(t.as_ref().map_or(0.0, |t| match field(t, key) {
        Value::Null => 0.0,
        v => number(v),
    }));
    Ok(json!({ "spendMicros": n("s"), "impressions": n("i"), "clicks": n("c"), "results": n("r"), "leads": n("l"), "conversions": n("v") }))
}

#[derive(Clone)]
pub struct AdAsk {
    pub account_id: String,
    pub network: Net,
    pub token: String,
    pub ref_: String,
    pub click_ids: Vec<String>,
    pub forms_synced_at: Option<String>,
    pub since: Option<String>,
}

pub fn answer_json(answer: Answer) -> Value {
    match answer {
        Answer::Got(value) => value,
        Answer::Threw(thrown) => json!({ "ok": false, "reason": thrown.message, "threw": thrown.to_json() }),
    }
}

pub fn threw(read: &Value) -> Option<Thrown> {
    read.get("threw").map(Thrown::from_json)
}

pub async fn read_ad_account(a: &AdAsk) -> Result<Value, Error> {
    let ads = answer_json(Answer::of(a.network.call_some("ads", vec![Some(json!(a.token)), Some(json!(a.ref_)), a.since.as_ref().map(|s| json!(s)), a.forms_synced_at.as_ref().map(|s| json!(s))]).await));
    let ok = ads["ok"].as_bool() == Some(true);
    if !ok || a.click_ids.is_empty() {
        return Ok(json!({ "ads": ads, "clicks": {} }));
    }
    let named = if a.network.has("clicks") {
        answer_json(Answer::of(a.network.call("clicks", vec![json!(a.token), json!(a.ref_), json!(a.click_ids)]).await))
    } else {
        json!({ "ok": true, "ads": {} })
    };
    let clicks = if named["ok"].as_bool() == Some(true) { named["ads"].clone() } else { json!({}) };
    Ok(json!({ "ads": ads, "clicks": clicks }))
}

async fn read_ad_accounts(asks: &[AdAsk]) -> Result<Value, Error> {
    let mut out = Map::new();
    for a in asks {
        out.insert(a.account_id.clone(), read_ad_account(a).await?);
    }
    Ok(Value::Object(out))
}

#[derive(Clone)]
struct HourlyRead {
    since: Option<String>,
    clicks: bool,
}

async fn ask_for(ctx: &Ctx, db: &Db, place: &Place, nets: &AdNets, account: &Row, hourly: &HourlyRead) -> Result<AdAsk, Error> {
    let link = connection(Some(ctx), db, nets, account, false).await?;
    let click_ids = if hourly.clicks { clicks_to_ask(db, place, &link.network, ctx.now()).await? } else { Vec::new() };
    Ok(AdAsk { account_id: id_of(account), network: link.network, token: link.token, ref_: link.ref_, click_ids, forms_synced_at: None, since: hourly.since.clone() })
}

fn new_span(account: &Row, previous: Option<&str>, now: i64) -> bool {
    let Some(previous) = previous else { return true };
    let zone_name = value_string(field(account, "time_zone"));
    let zone = if wall_clock::is_time_zone(&zone_name) { zone_name } else { "UTC".to_owned() };
    let span = |at: i64| (at + wall_clock::offset_at(at, &zone)).div_euclid(WHOLE_EVERY_MS);
    match date_parse(previous) {
        Some(at) => span(at) != span(now),
        None => true,
    }
}

async fn hourly_read(db: &Db, place: &Place, account: &Row, now_ms: i64) -> Result<HourlyRead, Error> {
    let timed = new_span(account, iso_or_null(field(account, "synced_at")).as_deref(), now_ms);
    let last = iso_or_null(field(account, "levels_read_at"));
    let Some(last) = last.filter(|_| !timed) else { return Ok(HourlyRead { since: None, clicks: timed }) };
    let mut params = place_params(place);
    params.extend([Param::from(id_of(account)), Param::from(iso_ms(now_ms - REVIEW_WATCHED_MS))]);
    let reviewing = db.query("SELECT id FROM ads WHERE sub_account_id = $1 AND account_id = $2 AND ad_account_id = $3 AND delivery = 'in-review' AND synced ->> 'updatedAt' > $4 LIMIT 1", &params).await?;
    Ok(if reviewing.is_empty() { HourlyRead { since: Some(last), clicks: false } } else { HourlyRead { since: None, clicks: false } })
}

async fn level_row(db: &Db, place: &Place, kind: &ObjectKind, ad_account_id: &str, net: &Value) -> Result<Option<Row>, Error> {
    let mut params = place_params(place);
    params.extend([Param::from(ad_account_id), Param::from_value(&net["ref"])]);
    let by_ref = db.query(&format!("SELECT * FROM {} WHERE sub_account_id = $1 AND account_id = $2 AND ad_account_id = $3 AND external_ref = $4 FOR UPDATE", kind.table), &params).await?.first().map(row_of);
    if by_ref.is_some() || !is_id(&net["key"]) {
        return Ok(by_ref);
    }
    let mut params = place_params(place);
    params.extend([Param::from(ad_account_id), Param::from_value(&net["key"])]);
    Ok(db.query(&format!("SELECT * FROM {} WHERE sub_account_id = $1 AND account_id = $2 AND ad_account_id = $3 AND id = $4 AND external_ref IS NULL FOR UPDATE", kind.table), &params).await?.first().map(row_of))
}

async fn keep_synced(db: &Db, place: &Place, table: &str, id: &str, synced: &Value, conflicts: &[Value], now_iso: &str) -> Result<(), Error> {
    let mut params = place_params(place);
    params.extend([
        Param::from(id),
        Param::from(madops_base::json::stringify(synced)),
        if conflicts.is_empty() { Param::Null } else { Param::from(madops_base::json::stringify(&Value::Array(conflicts.to_vec()))) },
        Param::from(now_iso),
    ]);
    db.query(&format!("UPDATE {table} SET synced = $4::jsonb || jsonb_strip_nulls(jsonb_build_object('stopped', synced -> 'stopped', 'stopping', synced -> 'stopping')), changed_here = '{{}}'::jsonb, conflict = coalesce($5::jsonb, conflict), synced_at = $6 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3"), &params).await?;
    Ok(())
}

fn conflicts_with(here: &Value, field_name: &str, value: &Value, updated_at: &Value, now_iso: &str, out: &mut Vec<Value>) {
    let Some(mine) = here.get(field_name).filter(|m| m.is_object()) else { return };
    let newer = match (updated_at.as_str().and_then(date_parse), mine["at"].as_str().and_then(date_parse)) {
        (Some(u), Some(m)) => u > m,
        _ => false,
    };
    if !same_stored(&mine["value"], value) && newer {
        out.push(json!({ "field": field_name, "network": value, "here": mine["value"], "at": now_iso }));
    }
}

#[allow(clippy::too_many_arguments)]
async fn take_level(ctx: &Ctx, db: &Db, place: &Place, kind: &ObjectKind, row: &Row, updated_at: &Value, fields: &Map<String, Value>, values: &Row, now_iso: &str) -> Result<bool, Error> {
    let here = if field(row, "changed_here").is_null() { json!({}) } else { field(row, "changed_here").clone() };
    let mut conflicts = Vec::new();
    for (name, value) in fields {
        conflicts_with(&here, name, value, updated_at, now_iso, &mut conflicts);
    }
    let (_, changed) = change_row(ctx, db, place, kind, row, values, true).await?;
    let mut synced = fields.clone();
    synced.insert("status".into(), values.get("delivery").cloned().unwrap_or(Value::Null));
    synced.insert("updatedAt".into(), updated_at.clone());
    keep_synced(db, place, kind.table, &id_of(row), &Value::Object(synced), &conflicts, now_iso).await?;
    Ok(changed || !conflicts.is_empty())
}

fn budget_value(budget: &Value) -> Value {
    if budget.is_null() { Value::Null } else { json!({ "kind": budget["kind"], "amountMicros": budget["amountMicros"] }) }
}

fn or_text(value: &Value, fallback: String) -> Value {
    if truthy(value) { value.clone() } else { json!(fallback) }
}

#[allow(clippy::too_many_arguments)]
pub async fn sync_ad_account(ctx: &Ctx, db: &Db, place: &Place, nets: &AdNets, account: &Row, read: &Value, clicks: &Map<String, Value>, asked: &Row) -> Result<Value, Error> {
    let account_id = json!(id_of(account));
    if field(account, "status").as_str() != Some("connected") {
        let reason = match text(field(account, "status_reason")) {
            r if !r.is_empty() => r,
            _ => "It needs to reconnect.".into(),
        };
        return Ok(result(account_id, 0, 0, 0, "needs-reconnect", json!(reason)));
    }
    let network_name = value_string(field(account, "network"));
    let network = nets.get(&network_name).cloned();
    if read["ok"].as_bool() != Some(true) {
        let reason = read.get("reason").cloned().unwrap_or(Value::Null);
        if read["revoked"].as_bool() == Some(true) {
            ad_account_revoked(ctx, place, nets, asked, &value_string(&reason));
            return Ok(result(account_id, 0, 0, 0, "needs-reconnect", reason));
        }
        return Ok(result(account_id, 0, 0, 0, "failed", reason));
    }
    let Some(network) = network else { return Ok(result(account_id, 0, 0, 0, "failed", json!(format!("{network_name} is not set up here any more.")))) };
    let now_iso = iso_ms(ctx.now());
    let unchanged = read["unchanged"].as_bool() == Some(true);
    let mut params = place_params(place);
    params.extend([Param::from(id_of(account)), Param::from(now_iso.as_str()), Param::from(unchanged), Param::from_value(&read["hasLocalServices"])]);
    let updated = db.execute(
        "UPDATE ad_accounts SET synced_at = $4,
            levels_read_at = CASE WHEN $5 THEN levels_read_at ELSE $4 END,
            has_local_services = CASE WHEN $5 THEN has_local_services ELSE coalesce($6, has_local_services) END
          WHERE sub_account_id = $1 AND account_id = $2 AND id = $3
            AND (synced_at IS DISTINCT FROM $4 OR (NOT $5 AND (levels_read_at IS DISTINCT FROM $4 OR has_local_services IS DISTINCT FROM coalesce($6, has_local_services))))",
        &params,
    ).await?;
    let held_before = held_reason(db, place, account).await?;
    if updated > 0 {
        let mut data = obj(vec![("adAccountId", account_id.clone()), ("syncedAt", json!(now_iso))]);
        if held_before.is_none() {
            data.insert("attentionResolved".into(), json!(held_key(&id_of(account))));
        }
        ctx.activity.event(BusinessEventInput::new("marketing.ad-account.synced", data));
    }
    if unchanged {
        return Ok(result(account_id, 0, 0, 0, "synced", Value::Null));
    }
    let (mut added, mut changed_ads, mut days) = (0, 0, 0);
    let capture = field(account, "sync_campaigns").as_bool() != Some(false);
    let created_by = json!(format!("network:{}", network.name()));
    let mut campaign_ids: HashMap<String, String> = HashMap::new();
    let campaigns = read["campaigns"].as_array().cloned().unwrap_or_default();
    for net in &campaigns {
        let row = level_row(db, place, &AD_CAMPAIGN, &id_of(account), net).await?;
        let mut extra = Map::new();
        if let Some(k) = net.get("negativeKeywords") {
            extra.insert("negative_keywords".into(), k.clone());
        }
        let mut fields = Map::new();
        if let Some(b) = net.get("bidding") {
            extra.insert("bidding".into(), b.clone());
            fields.insert("bidding".into(), b.clone());
        }
        fields.insert("name".into(), net["name"].clone());
        fields.insert("budget".into(), net["budget"].clone());
        let budget_at = if net["budget"].is_null() { "ad-set" } else { "campaign" };
        let net_ref = value_string(&net["ref"]);
        let Some(row) = row else {
            if !capture {
                continue;
            }
            let mut values = obj(vec![("id", json!(madops_base::ids::new_id())), ("ad_account_id", json!(id_of(account)))]);
            values.extend(extra.clone());
            values.extend(obj(vec![
                ("name", or_text(&net["name"], "Ad campaign".into())),
                ("objective", net["objective"].clone()),
                ("budget", budget_value(&net["budget"])),
                ("budget_at", json!(budget_at)),
                ("external_ref", net["ref"].clone()),
                ("delivery", net["status"].clone()),
                ("delivery_reason", net.get("reason").cloned().unwrap_or(Value::Null)),
                ("outside", json!(true)),
                ("created_by", created_by.clone()),
            ]));
            let made = insert_row(db, place, &AD_CAMPAIGN, &values).await?;
            log_change(ctx, &AD_CAMPAIGN, None, &made);
            let mut synced = fields.clone();
            synced.insert("status".into(), net["status"].clone());
            synced.insert("updatedAt".into(), net["updatedAt"].clone());
            keep_synced(db, place, AD_CAMPAIGN.table, &id_of(&made), &Value::Object(synced), &[], &now_iso).await?;
            campaign_ids.insert(net_ref, id_of(&made));
            continue;
        };
        campaign_ids.insert(net_ref, id_of(&row));
        let mut values = extra.clone();
        values.extend(obj(vec![
            ("name", or_text(&net["name"], text(field(&row, "name")))),
            ("budget", budget_value(&net["budget"])),
            ("budget_at", json!(budget_at)),
            ("objective", or_text(&net["objective"], text(field(&row, "objective")))),
            ("delivery", net["status"].clone()),
            ("delivery_reason", net.get("reason").cloned().unwrap_or(Value::Null)),
            ("external_ref", net["ref"].clone()),
        ]));
        if take_level(ctx, db, place, &AD_CAMPAIGN, &row, &net["updatedAt"], &fields, &values, &now_iso).await? {
            changed_ads += 1;
        }
    }
    let mut set_ids: HashMap<String, String> = HashMap::new();
    let sets = read["adSets"].as_array().cloned().unwrap_or_default();
    for net in &sets {
        let Some(campaign_id) = campaign_ids.get(&value_string(&net["campaignRef"])).cloned() else { continue };
        let row = level_row(db, place, &AD_SET, &id_of(account), net).await?;
        let mut extra = Map::new();
        if let Some(keywords) = net.get("keywords") {
            let mut targeting = row.as_ref().and_then(|r| field(r, "targeting").as_object().cloned()).unwrap_or_default();
            targeting.insert("keywords".into(), Value::Array(keywords.as_array().cloned().unwrap_or_default().iter().map(stored_keyword).collect()));
            extra.insert("targeting".into(), Value::Object(targeting));
        }
        let mut fields = Map::new();
        if let Some(bid) = net.get("cpcBidMicros") {
            extra.insert("cpc_bid_micros".into(), if bid.is_null() { Value::Null } else { json!(value_string(bid)) });
            fields.insert("cpcBidMicros".into(), bid.clone());
        }
        let own = match net.get("budget") {
            None | Some(Value::Null) => Value::Null,
            Some(b) => budget_value(b),
        };
        fields.insert("name".into(), net["name"].clone());
        fields.insert("endsAt".into(), net.get("endsAt").cloned().unwrap_or(Value::Null));
        if let Some(b) = net.get("budget") {
            fields.insert("budget".into(), b.clone());
        }
        let net_ref = value_string(&net["ref"]);
        let Some(row) = row else {
            if !capture {
                continue;
            }
            let mut values = extra.clone();
            values.extend(obj(vec![
                ("budget", own.clone()),
                ("id", json!(madops_base::ids::new_id())),
                ("ad_campaign_id", json!(campaign_id)),
                ("ad_account_id", json!(id_of(account))),
                ("name", or_text(&net["name"], "Ad set".into())),
                ("starts_at", net.get("startsAt").cloned().unwrap_or(Value::Null)),
                ("ends_at", net.get("endsAt").cloned().unwrap_or(Value::Null)),
                ("external_ref", net["ref"].clone()),
                ("delivery", net["status"].clone()),
                ("delivery_reason", net.get("reason").cloned().unwrap_or(Value::Null)),
                ("outside", json!(true)),
                ("created_by", created_by.clone()),
            ]));
            let made = insert_row(db, place, &AD_SET, &values).await?;
            log_change(ctx, &AD_SET, None, &made);
            let mut synced = fields.clone();
            synced.insert("status".into(), net["status"].clone());
            synced.insert("updatedAt".into(), net["updatedAt"].clone());
            keep_synced(db, place, AD_SET.table, &id_of(&made), &Value::Object(synced), &[], &now_iso).await?;
            set_ids.insert(net_ref, id_of(&made));
            continue;
        };
        set_ids.insert(net_ref, id_of(&row));
        let mut values = extra.clone();
        values.extend(obj(vec![
            ("name", or_text(&net["name"], text(field(&row, "name")))),
            ("starts_at", net.get("startsAt").cloned().unwrap_or(Value::Null)),
            ("ends_at", net.get("endsAt").cloned().unwrap_or(Value::Null)),
            ("delivery", net["status"].clone()),
            ("delivery_reason", net.get("reason").cloned().unwrap_or(Value::Null)),
            ("external_ref", net["ref"].clone()),
        ]));
        if net.get("budget").is_some() {
            values.insert("budget".into(), own.clone());
        }
        if take_level(ctx, db, place, &AD_SET, &row, &net["updatedAt"], &fields, &values, &now_iso).await? {
            changed_ads += 1;
            if let Some(now) = load_row(db, place, &AD_SET, &id_of(&row), false).await? {
                schedule_onto_ads(ctx, db, place, &now, true).await?;
            }
        }
    }
    let levels_of = |set_id: Option<&str>| -> Option<DayLevels> {
        let set_id = set_id?;
        let set = sets.iter().find(|x| set_ids.get(&value_string(&x["ref"])).map(String::as_str) == Some(set_id))?;
        let campaign_ref = value_string(&set["campaignRef"]);
        let campaign_id = campaign_ids.get(&campaign_ref)?;
        let campaign = campaigns.iter().find(|c| value_string(&c["ref"]) == campaign_ref);
        let or_null = |v: Option<&Value>| v.filter(|x| truthy(x)).cloned().unwrap_or(Value::Null);
        Some(DayLevels { ad_set_id: set_id.to_owned(), ad_campaign_id: campaign_id.clone(), ad_campaign_name: or_null(campaign.map(|c| &c["name"])), ad_campaign_ref: or_null(campaign.map(|c| &c["ref"])) })
    };
    let mut day_work: Vec<(String, Value, Option<DayLevels>)> = Vec::new();
    for net in read["ads"].as_array().cloned().unwrap_or_default() {
        let mut params = place_params(place);
        params.extend([Param::from(id_of(account)), Param::from_value(&net["ref"])]);
        let mut ad = db.query("SELECT * FROM ads WHERE sub_account_id = $1 AND account_id = $2 AND ad_account_id = $3 AND external_ref = $4 FOR UPDATE", &params).await?.first().map(row_of);
        let budget = json!({ "kind": net["budget"]["kind"], "amountMicros": net["budget"]["amountMicros"] });
        if ad.is_none()
            && is_id(&net["key"])
            && let Some(ours) = ad_row(db, place, &value_string(&net["key"]), true).await?
        {
            if !field(&ours, "external_ref").is_string() {
                continue;
            }
            if field(&ours, "ad_account_id") == &json!(id_of(account)) && field(&ours, "delivery").as_str() == Some("rejected") && unsure_of(intent_of(field(&ours, "publish_intent")).as_ref()).is_some() {
                let mut params = place_params(place);
                params.extend([Param::from(id_of(&ours)), Param::from_value(&net["ref"])]);
                ad = db.query("UPDATE ads SET external_ref = $4, publish_intent = NULL, changed_here = '{}' WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING *", &params).await?.first().map(row_of);
                ctx.activity.event(BusinessEventInput::new("marketing.ad.answer-settled", obj(vec![("campaignId", json!(id_of(&ours))), ("attentionResolved", json!(unsure_key(&id_of(&ours))))])));
            }
        }
        let set_id = set_ids.get(&value_string(&net["adSetRef"])).cloned();
        let Some(ad) = ad else {
            if !capture {
                continue;
            }
            let id = madops_base::ids::new_id();
            let lead_form = net.get("leadForm").cloned().unwrap_or(Value::Null);
            let content = if set_id.is_none() {
                json!({ "adAccountId": id_of(account), "objective": net["objective"], "pageRef": null, "budget": budget, "audienceId": null, "creatives": {}, "leadForm": lead_form })
            } else {
                json!({ "adAccountId": id_of(account), "creatives": {}, "leadForm": lead_form })
            };
            let campaign = insert_row(
                db,
                place,
                &CAMPAIGN,
                &obj(vec![
                    ("id", json!(id)),
                    ("type", json!("ad")),
                    ("name", net["name"].clone()),
                    ("status", json!(status_of_delivery(&value_string(&net["status"])))),
                    ("scheduled_at", net.get("startsAt").cloned().unwrap_or(Value::Null)),
                    ("ends_at", net.get("endsAt").cloned().unwrap_or(Value::Null)),
                    ("content", content),
                    ("outside", json!(true)),
                    ("external_id", net["ref"].clone()),
                    ("published_at", net.get("startsAt").cloned().unwrap_or(Value::Null)),
                    ("created_by", created_by.clone()),
                ]),
            )
            .await?;
            log_change(ctx, &CAMPAIGN, None, &campaign);
            let row = insert_row(
                db,
                place,
                &AD,
                &obj(vec![
                    ("id", json!(id)),
                    ("ad_account_id", json!(id_of(account))),
                    ("ad_set_id", json!(set_id)),
                    ("external_ref", net["ref"].clone()),
                    ("delivery", net["status"].clone()),
                    ("delivery_reason", net.get("reason").cloned().unwrap_or(Value::Null)),
                    ("lead_form_ref", net.get("leadFormRef").cloned().unwrap_or(Value::Null)),
                ]),
            )
            .await?;
            log_change(ctx, &AD, None, &row);
            day_work.push((id.clone(), net.clone(), levels_of(set_id.as_deref())));
            keep_synced(db, place, "ads", &id, &json!({ "name": net["name"], "status": net["status"], "updatedAt": net["updatedAt"] }), &[], &now_iso).await?;
            ctx.activity.event(BusinessEventInput::new("marketing.ad.captured", obj(vec![("campaignId", json!(id)), ("adAccountId", json!(id_of(account))), ("adSetId", json!(set_id))])));
            added += 1;
            continue;
        };
        let Some(campaign) = load_row(db, place, &CAMPAIGN, &id_of(&ad), true).await? else { continue };
        let alone = !field(&ad, "ad_set_id").is_string();
        let here = if field(&ad, "changed_here").is_null() { json!({}) } else { field(&ad, "changed_here").clone() };
        let mut conflicts = Vec::new();
        let ends_at = net.get("endsAt").cloned().unwrap_or(Value::Null);
        conflicts_with(&here, "name", &net["name"], &net["updatedAt"], &now_iso, &mut conflicts);
        let mut values = obj(vec![("name", net["name"].clone()), ("status", json!(status_of_delivery(&value_string(&net["status"]))))]);
        let version = number(field(&campaign, "content_version")) as i64 + 1;
        if alone {
            conflicts_with(&here, "budget", &net["budget"], &net["updatedAt"], &now_iso, &mut conflicts);
            conflicts_with(&here, "endsAt", &ends_at, &net["updatedAt"], &now_iso, &mut conflicts);
            values.insert("ends_at".into(), ends_at.clone());
            let content = ad_content_of(&campaign);
            if !same_stored(&content["budget"], &budget) {
                let mut next = field(&campaign, "content").as_object().cloned().unwrap_or_default();
                next.insert("budget".into(), budget.clone());
                values.insert("content".into(), Value::Object(next));
                values.insert("content_version".into(), json!(version));
            }
        }
        if let Some(lead_form) = net.get("leadForm") {
            let content = ad_content_of(&campaign);
            if truthy(content.get("leadFormRef").unwrap_or(&Value::Null)) || !same_stored(&content["leadForm"], lead_form) {
                let mut next = values.get("content").cloned().unwrap_or_else(|| field(&campaign, "content").clone()).as_object().cloned().unwrap_or_default();
                next.insert("leadForm".into(), lead_form.clone());
                next.insert("leadFormRef".into(), Value::Null);
                values.insert("content".into(), Value::Object(next));
                values.insert("content_version".into(), json!(version));
            }
        }
        let (_, c_changed) = change_row(ctx, db, place, &CAMPAIGN, &campaign, &values, true).await?;
        let lead_form_ref = if net.get("leadForm").is_some() {
            net.get("leadFormRef").cloned().unwrap_or(Value::Null)
        } else {
            match net.get("leadFormRef") {
                Some(r) if !r.is_null() => r.clone(),
                _ => field(&ad, "lead_form_ref").clone(),
            }
        };
        let (_, a_changed) = change_row(ctx, db, place, &AD, &ad, &obj(vec![("delivery", net["status"].clone()), ("delivery_reason", net.get("reason").cloned().unwrap_or(Value::Null)), ("lead_form_ref", lead_form_ref)]), false).await?;
        let levels = if alone { None } else { levels_of(field(&ad, "ad_set_id").as_str()) };
        day_work.push((id_of(&ad), net.clone(), levels));
        keep_synced(db, place, "ads", &id_of(&ad), &json!({ "name": net["name"], "budget": net["budget"], "endsAt": ends_at, "status": net["status"], "updatedAt": net["updatedAt"] }), &conflicts, &now_iso).await?;
        if c_changed || a_changed || !conflicts.is_empty() {
            changed_ads += 1;
        }
        if a_changed && &net["status"] != field(&ad, "delivery") {
            tell_delivery(ctx, "marketing.ad.delivery-changed", &network.label(), &campaign, account, &net["status"], net.get("reason").unwrap_or(&Value::Null));
        }
    }
    tell_held(ctx, db, place, account, held_before).await?;
    take_clicks(ctx, db, place, account, clicks).await?;
    for (id, net, levels) in &day_work {
        days += keep_days(ctx, db, place, id, account, net, levels.as_ref()).await?;
        let mut params = place_params(place);
        params.extend([Param::from(id.as_str()), Param::from(madops_base::json::stringify(&totals(db, place, id).await?))]);
        db.query("UPDATE ads SET figures = $4::jsonb WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &params).await?;
    }
    Ok(result(account_id, added, changed_ads, days, "synced", Value::Null))
}

async fn ads_sync(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let named = input.get("adAccountId").and_then(Value::as_str).map(str::to_owned);
    let first = db_of(&ctx)?;
    let accounts = match &named {
        None => connected_ad_accounts(&ctx, first, &place, &nets, false).await?,
        Some(id) => vec![ad_account_here(&ctx, first, &place, &nets, id, false).await?],
    };
    let mut asks = Vec::new();
    let mut results: HashMap<String, Value> = HashMap::new();
    for account in &accounts {
        if field(account, "status").as_str() != Some("connected") {
            continue;
        }
        match ask_for(&ctx, first, &place, &nets, account, &HourlyRead { since: None, clicks: true }).await {
            Ok(ask) => asks.push(ask),
            Err(error) => {
                if named.is_some() {
                    return Err(error);
                }
                results.insert(id_of(account), result(json!(id_of(account)), 0, 0, 0, "failed", json!(error.to_string())));
            }
        }
    }
    let reads = if asks.is_empty() { json!({}) } else { outside(&ctx, again(OutsideAgain::Reads), move || async move { read_ad_accounts(&asks).await }).await? };
    let db = db_of(&ctx)?;
    for account in &accounts {
        let id = id_of(account);
        if results.contains_key(&id) {
            continue;
        }
        let now = load_row(db, &place, &AD_ACCOUNT, &id, true).await?;
        let read = reads.get(&id);
        if named.is_some()
            && let Some(thrown) = read.and_then(|r| threw(&r["ads"]))
        {
            return Err(thrown.into());
        }
        let Some(now) = now else { continue };
        let ads = read.map_or_else(|| json!({ "ok": false, "reason": "It needs to reconnect." }), |r| r["ads"].clone());
        let clicks = read.and_then(|r| r["clicks"].as_object().cloned()).unwrap_or_default();
        results.insert(id.clone(), sync_ad_account(&ctx, db, &place, &nets, &now, &ads, &clicks, account).await?);
    }
    let out = json!({ "results": accounts.iter().filter_map(|a| results.get(&id_of(a)).cloned()).collect::<Vec<_>>() });
    Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
}

async fn standing_of(network: &Net, token: &str) -> Value {
    if !network.has("check") {
        return Value::Null;
    }
    answer_json(Answer::of(network.call("check", vec![json!(token)]).await))
}

fn still_read(leads: Vec<Value>) -> Vec<Value> {
    leads.into_iter().filter(|l| l["answer"]["revoked"].as_bool() != Some(true) && l["answer"]["pageLost"].is_null()).collect()
}

fn lost_pages(account: &Row, standing: &Value, leads: &[Value]) -> Option<Option<String>> {
    if standing.is_null() || standing["ok"].as_bool() == Some(false) || standing["unsure"].as_bool() == Some(true) || (leads.is_empty() && standing["own"].as_bool() != Some(true)) {
        return None;
    }
    if let Some(reason) = standing["lost"].as_str() {
        return Some(Some(reason.to_owned()));
    }
    let mut said: Vec<String> = Vec::new();
    for answer in leads.iter().map(|l| &l["answer"]).filter(|a| a["ok"].as_bool() != Some(true)) {
        let page = answer["pageLost"].as_str()?;
        let name = field(account, "pages").as_array().and_then(|pages| pages.iter().find(|p| p["ref"].as_str() == Some(page))?["name"].as_str());
        let reason = page_lost(name.unwrap_or(page));
        if !said.contains(&reason) {
            said.push(reason);
        }
    }
    Some((!said.is_empty()).then(|| said.join(" ")))
}

async fn leads_only(ctx: &Ctx, place: &Place, nets: &AdNets, account: &Row) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let link = lead_connection(ctx, db, nets, account).await?;
    let ask = leads_ask(ctx, db, place, nets, account).await?;
    let read = outside(ctx, again(OutsideAgain::Reads), move || async move {
        let standing = standing_of(&link.network, &link.token).await;
        let leads = match &ask {
            Some(ask) => read_lead_forms(ask).await,
            None => Vec::new(),
        };
        Ok(json!({ "standing": standing, "leads": leads }))
    })
    .await?;
    let after = db_of(ctx)?;
    let id = id_of(account);
    let Some(now) = load_row(after, place, &AD_ACCOUNT, &id, true).await? else { return Ok(kept(ctx, result(json!(id), 0, 0, 0, "synced", Value::Null))) };
    let same = field(&now, "token_secret_id") == field(account, "token_secret_id");
    let leads = still_read(read["leads"].as_array().cloned().unwrap_or_default());
    if same && !leads.is_empty() {
        take_leads(ctx, after, place, nets, &now, Some(&leads), account).await?;
    }
    if same && let Some(reason) = read["standing"]["lost"].as_str() {
        leads_stopped(ctx, after, place, nets, &now, reason).await?;
    }
    let out = result(json!(id), 0, 0, 0, "needs-reconnect", field(&now, "status_reason").clone());
    Ok(if ctx.activity.recorded() { out } else { kept(ctx, out) })
}

const PLAN_END_PAUSE: &str = "
SELECT extract(epoch FROM b.paused_at)::text AS since FROM client_settings c
  JOIN sub_accounts b ON b.account_id = c.account_id AND b.id = c.sub_account_id AND b.paused_at IS NOT NULL
  JOIN plan_subscriptions q ON q.account_id = c.account_id AND q.sub_account_id = c.sub_account_id AND q.id = c.plan_pause_subscription_id AND q.status = 'ended'
 WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.deleted_at IS NULL AND c.paused_at > $4::timestamptz
   AND EXISTS (SELECT 1 FROM platform_objects o WHERE o.account_id = c.account_id AND o.sub_account_id IS NULL AND o.kind = 'setting' AND o.deleted_at IS NULL AND o.data ->> 'key' = $3 AND o.data ->> 'value' = 'pause')
   AND EXISTS (SELECT 1 FROM activity_log_lines p JOIN activity_log_lines e ON e.account_id = p.account_id AND e.entry_id = p.entry_id AND e.record_kind = 'plan-subscription' AND e.record_id = q.id AND e.after ->> 'status' = 'ended'
                WHERE p.account_id = c.account_id AND p.record_kind = 'client' AND p.record_id = c.sub_account_id AND p.before ->> 'pausedAt' IS NULL AND (p.after ->> 'pausedAt')::timestamptz = c.paused_at)";

async fn plan_end_pause(db: &Db, place: &Place, now: i64) -> Result<Option<String>, Error> {
    let mut params = place_params(place);
    params.extend([Param::from(PLAN_END_SETTING), Param::from(iso_ms(now - PLAN_END_TRIES_MS))]);
    Ok(db.query(PLAN_END_PAUSE, &params).await?.first().map(|r| r.string("since")))
}

async fn keep_while_paused(db: &Db, place: &Place, ad_account_id: &str, read: &Value) -> Result<(), Error> {
    let seen = "jsonb_build_object('whilePaused', jsonb_build_object('since', extract(epoch FROM p.paused_at)::text, 'was', x.delivery, 'status', $5::text, 'endsAt', $6::text))";
    for (table, list) in [("ad_campaigns", "campaigns"), ("ad_sets", "adSets"), ("ads", "ads")] {
        for net in read[list].as_array().into_iter().flatten().filter(|n| n["ref"].is_string() && n["status"].is_string()) {
            let mut params = place_params(place);
            params.extend([Param::from(ad_account_id), Param::from_value(&net["ref"]), Param::from_value(&net["status"]), Param::from_value(net.get("endsAt").unwrap_or(&Value::Null))]);
            db.query(
                &format!(
                    "UPDATE {table} x SET synced = coalesce(x.synced, '{{}}'::jsonb) || {seen} || CASE WHEN $5::text = 'paused' AND x.synced ->> 'stopping' = extract(epoch FROM p.paused_at)::text THEN jsonb_build_object('stopped', x.synced -> 'stopping') ELSE '{{}}'::jsonb END FROM sub_accounts p
                      WHERE p.id = $1 AND p.account_id = $2 AND p.paused_at IS NOT NULL AND x.sub_account_id = $1 AND x.account_id = $2 AND x.ad_account_id = $3 AND x.external_ref = $4
                        AND (coalesce(x.synced, '{{}}'::jsonb) @> {seen}) IS NOT TRUE"
                ),
                &params,
            )
            .await?;
        }
    }
    Ok(())
}

async fn keep_stopped(ctx: &Ctx, db: &Db, place: &Place, level: Level, id: &str, since: &str) -> Result<(), Error> {
    let kind = kind_of(level);
    let Some(row) = load_row(db, place, kind, id, true).await? else { return Ok(()) };
    if matches!(field(&row, "delivery").as_str(), Some("active" | "in-review" | "held")) {
        change_row(ctx, db, place, kind, &row, &obj(vec![("delivery", json!("paused")), ("delivery_reason", json!("Paused because the client's plan ended."))]), true).await?;
        if level == Level::Ad
            && let Some(calendar) = load_row(db, place, &CAMPAIGN, id, true).await?
        {
            change_row(ctx, db, place, &CAMPAIGN, &calendar, &obj(vec![("status", json!(status_of_delivery("paused")))]), true).await?;
        }
    }
    let mut params = place_params(place);
    params.extend([Param::from(id), Param::from(since)]);
    let sql = format!(
        "UPDATE {} SET synced = coalesce(synced, '{{}}'::jsonb) || jsonb_build_object('stopped', $4::text, 'whilePaused', jsonb_build_object('since', $4::text, 'was', delivery, 'status', 'paused', 'endsAt', synced #> '{{whilePaused,endsAt}}')) WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        kind.table
    );
    db.query(&sql, &params).await?;
    Ok(())
}

fn throttled(answer: &Value) -> bool {
    answer["throttled"] == true || answer["threw"]["kind"] == "throttled"
}

async fn paused_client(ctx: &Ctx, place: &Place, nets: &AdNets, account: &Row, data: &Value) -> Result<Value, Error> {
    let mut db = db_of(ctx)?;
    let id = id_of(account);
    let now = ctx.now();
    let out = |changed: i64, reason: Value| result(json!(id), 0, changed, 0, if reason.is_null() { "synced" } else { "failed" }, reason);
    let mut tried = data["tried"].as_array().cloned();
    let began = db.query("SELECT floor(extract(epoch FROM paused_at) * 1000)::bigint AS at FROM client_settings WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL", &place_params(place)).await?.first().and_then(|r| r.i64("at"));
    let mut read_at = data["readAt"].as_i64().filter(|at| began.is_some_and(|began| *at >= began));
    let mut failure = Value::Null;
    if tried.is_none() {
        let runs = !running_there(db, place, &id).await?.is_empty();
        if runs || read_at.is_none_or(|at| now - at >= DAY_MS) {
            let read = match ask_for(ctx, db, place, nets, account, &HourlyRead { since: None, clicks: false }).await {
                Ok(ask) => outside(ctx, again(OutsideAgain::Reads), move || async move { read_ad_account(&ask).await }).await?,
                Err(error) => json!({ "ads": { "ok": false, "reason": error.to_string() } }),
            };
            db = db_of(ctx)?;
            if read["ads"]["ok"].as_bool() == Some(true) {
                keep_while_paused(db, place, &id, &read["ads"]).await?;
                read_at = Some(now);
            } else {
                failure = or_text(&read["ads"]["reason"], "The network gave no answer.".into());
            }
            if !throttled(&read["ads"]) {
                tried = Some(Vec::new());
            }
        }
    }
    let mut next = None;
    if let Some(tried) = &tried
        && makes_ads_of(account) != "no"
        && let Some(since) = plan_end_pause(db, place, now).await?
    {
        for ad in running_there(db, place, &id).await? {
            if field(&ad, "unanswered").as_bool() == Some(true) || tried.contains(field(&ad, "id")) {
                continue;
            }
            let level = match text(field(&ad, "what")).as_str() {
                "ad-campaign" => Level::Campaign,
                "ad-set" => Level::AdSet,
                _ => Level::Ad,
            };
            if let Some(row) = load_row(db, place, kind_of(level), &text(field(&ad, "id")), false).await?.filter(|r| field(r, "synced")["stopped"].as_str() != Some(&since)) {
                next = Some((level, row, since));
                break;
            }
        }
    }
    let (Some((level, row, since)), Some(mut tried)) = (next, tried) else {
        schedule_ad_sync_with(db, &id, now, now + AD_SYNC_EVERY_MS, obj(vec![("readAt", json!(read_at))])).await?;
        return Ok(kept(ctx, out(0, failure)));
    };
    if data["tried"].is_null() {
        schedule_ad_sync_with(db, &id, now, now, obj(vec![("readAt", json!(read_at)), ("tried", json!(tried))])).await?;
        return Ok(kept(ctx, out(0, failure)));
    }
    let external_ref = value_string(field(&row, "external_ref"));
    let answer = match connection(Some(ctx), db, nets, account, false).await {
        Ok(link) => {
            outside(ctx, again(OutsideAgain::ChecksFirst), move || async move {
                Ok(answer_json(Answer::of(link.network.call("setStatus", vec![json!(link.token), json!(link.ref_), json!(external_ref), json!("paused"), json!(level.name())]).await)))
            })
            .await?
        }
        Err(error) => json!({ "ok": false, "reason": error.to_string() }),
    };
    let db = db_of(ctx)?;
    tried.push(json!(id_of(&row)));
    let done = answer["ok"].as_bool() == Some(true);
    if done {
        read_whole_next(db, place, &id).await?;
        keep_stopped(ctx, db, place, level, &id_of(&row), &since).await?;
    }
    if throttled(&answer) {
        schedule_ad_sync_with(db, &id, now, now + AD_SYNC_EVERY_MS, obj(vec![("readAt", json!(read_at))])).await?;
    } else {
        if !done {
            let mut params = place_params(place);
            params.extend([Param::from(id_of(&row)), Param::from(since.as_str())]);
            db.query(&format!("UPDATE {} SET synced = coalesce(synced, '{{}}'::jsonb) || jsonb_build_object('stopping', $4::text) WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", kind_of(level).table), &params).await?;
        }
        schedule_ad_sync_with(db, &id, now, now, obj(vec![("readAt", json!(read_at)), ("tried", json!(tried))])).await?;
    }
    let done = out(i64::from(done), if done { Value::Null } else { or_text(&answer["reason"], "The network gave no answer.".into()) });
    Ok(if ctx.activity.recorded() { done } else { kept(ctx, done) })
}

async fn ad_accounts_sync(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let none = |id: Value| result(id, 0, 0, 0, "synced", Value::Null);
    let event: DueEvent = serde_json::from_value(input.clone()).map_err(|e| Error::other(e.to_string()))?;
    if !take_due(db, &event.event_id).await? {
        return Ok(kept(&ctx, none(Value::Null)));
    }
    if let Some(pending) = input["data"]["pending"].as_str().map(str::to_owned) {
        if let Some(network) = nets.get("meta-ads").filter(|n| n.has("endPick")).cloned() {
            outside(&ctx, again(OutsideAgain::ChecksFirst), move || async move { network.call("endPick", vec![json!(pending)]).await.map_err(Error::from) }).await?;
        }
        return Ok(kept(&ctx, none(Value::Null)));
    }
    let given = input["data"]["adAccountId"].clone();
    if !is_id(&given) {
        return Ok(kept(&ctx, none(Value::Null)));
    }
    let id = value_string(&given);
    let Some(account) = load_row(db, &place, &AD_ACCOUNT, &id, false).await? else { return Ok(kept(&ctx, none(json!(id)))) };
    if !takes_leads(db, &place, &account).await? {
        return Ok(kept(&ctx, none(json!(id))));
    }
    keep_ad_sync(db, &ctx, &id, None).await?;
    match stands_of(db, &place).await? {
        Stands::Live => {}
        Stands::Paused if field(&account, "status").as_str() == Some("connected") => return paused_client(&ctx, &place, &nets, &account, &input["data"]).await,
        _ => return Ok(kept(&ctx, none(json!(id)))),
    }
    if field(&account, "status").as_str() != Some("connected") {
        return leads_only(&ctx, &place, &nets, &account).await;
    }
    let now_ms = ctx.now();
    let hourly = hourly_read(db, &place, &account, now_ms).await?;
    let forms_synced_at = if field(&account, "has_local_services").is_null() { None } else { iso_or_null(field(&account, "levels_read_at")) };
    let forms_read_at = iso_or_null(field(&account, "forms_read_at"));
    let timed_forms = hourly.clicks && new_span(&account, forms_read_at.as_deref(), now_ms);
    let ask = ask_for(&ctx, db, &place, &nets, &account, &hourly).await;
    let known_forms = match &ask {
        Err(_) => Vec::new(),
        Ok(a) if a.network.has("accountFormLeads") && !timed_forms => Vec::new(),
        Ok(_) => known_form_refs(db, &place, &account).await?,
    };
    let read = match ask {
        Err(error) => json!({ "ads": { "ok": false, "reason": error.to_string() }, "clicks": {}, "leads": [] }),
        Ok(mut ask) => {
            if forms_synced_at.is_some() {
                ask.forms_synced_at = forms_synced_at.clone();
            }
            let sync_campaigns = field(&account, "sync_campaigns").as_bool() != Some(false);
            let has_local = field(&account, "has_local_services").as_bool() == Some(true);
            let settles = ask.network.has("datasets") && sends_to_first(db, &place, &account).await?;
            let since = forms_read_at.clone();
            outside(&ctx, again(OutsideAgain::Reads), move || async move {
                let standing = standing_of(&ask.network, &ask.token).await;
                let mut ads = read_ad_account(&ask).await?;
                ads["standing"] = standing;
                let google = ask.network.has("accountFormLeads");
                let ok = ads["ads"]["ok"].as_bool() == Some(true);
                if !ok && (google || ads["ads"]["revoked"].as_bool() == Some(true)) {
                    ads["leads"] = json!([]);
                    return Ok(ads);
                }
                if settles {
                    ads["first"] = first_dataset(&ask.network, &ask.token, &ask.ref_).await;
                }
                let mut forms: Vec<String> = Vec::new();
                for f in known_forms {
                    if !forms.contains(&f) {
                        forms.push(f);
                    }
                }
                if ok && (if google { timed_forms } else { sync_campaigns }) {
                    for ad in ads["ads"]["ads"].as_array().cloned().unwrap_or_default() {
                        if let Some(r) = ad["leadFormRef"].as_str().filter(|r| !r.is_empty())
                            && !forms.iter().any(|f| f == r)
                        {
                            forms.push(r.to_owned());
                        }
                    }
                }
                let local_services = ok && ads["ads"].get("hasLocalServices").and_then(Value::as_bool).unwrap_or(has_local);
                let leads = read_lead_forms(&LeadsAsk { account_id: ask.account_id.clone(), network: ask.network.clone(), token: ask.token.clone(), ref_: ask.ref_.clone(), forms, since, local_services }).await;
                ads["leads"] = Value::Array(leads);
                Ok(ads)
            })
            .await?
        }
    };
    let after = db_of(&ctx)?;
    let Some(now) = load_row(after, &place, &AD_ACCOUNT, &id, true).await? else { return Ok(kept(&ctx, none(json!(id)))) };
    let now = if read["first"]["ok"].as_bool() == Some(true) && sends_to_first(after, &place, &now).await? {
        settle_dataset(after, &place, &id).await?;
        change_row(&ctx, after, &place, &AD_ACCOUNT, &now, &obj(vec![("dataset_ref", read["first"]["datasetRef"].clone())]), false).await?.0
    } else {
        now
    };
    let clicks = read["clicks"].as_object().cloned().unwrap_or_default();
    let mut out = sync_ad_account(&ctx, after, &place, &nets, &now, &read["ads"], &clicks, &account).await?;
    let mut leads = read["leads"].as_array().cloned().unwrap_or_default();
    let lost = lost_pages(&now, &read["standing"], &leads);
    if read["standing"]["lost"].is_string() || matches!(lost, Some(Some(_))) {
        leads = still_read(leads);
    }
    if out["status"].as_str() != Some("needs-reconnect") && field(&now, "token_secret_id") == field(&account, "token_secret_id") && !leads.is_empty() {
        take_leads(&ctx, after, &place, &nets, &now, Some(&leads), &account).await?;
        if let Some(failure) = leads.iter().map(|l| &l["answer"]).find(|a| a["ok"].as_bool() != Some(true)) {
            out["status"] = json!(if failure["revoked"].as_bool() == Some(true) { "needs-reconnect" } else { "failed" });
            out["reason"] = failure.get("reason").cloned().unwrap_or(Value::Null);
        }
    }
    if out["status"].as_str() == Some("synced") {
        tell_sign_in_ends(&ctx, &account, read["standing"]["endsAt"].as_i64());
    }
    if out["status"].as_str() != Some("needs-reconnect") {
        if let Some(lost) = lost
            && field(&now, "token_secret_id") == field(&account, "token_secret_id")
            && let Some(row) = load_row(after, &place, &AD_ACCOUNT, &id, true).await?
        {
            match lost {
                Some(reason) => leads_stopped(&ctx, after, &place, &nets, &row, &reason).await?,
                None => leads_back(&ctx, after, &place, &row).await?,
            }
        }
        keep_ad_sync(after, &ctx, &id, None).await?;
    }
    Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
}

pub fn ad_sync_tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "ads.sync",
            title: "Sync ads with their network now",
            description: "Reads an ad account's ads (or every connected one's) and their figures from the network now, as the hourly sync does: ads made in the network's own ad manager appear here and on the calendar, the network's settings and state are taken, and each day's spend, impressions, clicks and results reach Metrics, with the new Contacts each ad brought in that day (its lead form's, and those its clicks brought to a form where its network says which ad a click came from). A connection the network took back goes to Needs attention and nothing changes.",
            input: z::object([("adAccountId", ID.clone().optional())]),
            output: z::object([("results", z::array(z::object([("adAccountId", ID.clone()), ("added", z::number().int()), ("changed", z::number().int()), ("days", z::number().int()), ("status", z::enumeration(&["synced", "needs-reconnect", "failed"])), ("reason", z::string().nullable())])))]),
            tables: vec!["campaigns", "ads", "ad_days", "ad_accounts", "ad_click_contacts"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("What the network holds stands; change it with ads.update or at the network."),
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An ad account's own ads at its network.") },
            examples: vec![json!({  }), json!({ "adAccountId": EXAMPLE_ID })],
            handler: handler(ads_sync),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ad-accounts.sync",
            title: "Read an ad account's ads again",
            description: "For the platform's timers only: every hour a connected ad account's ads and figures are read from the network (as ads.sync does). While its Sub-account is paused, only whether its ads run is read, once a day when none does; where the end of its Client plan paused it and the Account chose that (general.plan-end-ads), those that run are paused, one after the other, and what could not be is tried again every hour for three days.",
            input: due_event(),
            output: z::object([("adAccountId", ID.clone().nullable()), ("added", z::number().int()), ("changed", z::number().int()), ("days", z::number().int()), ("status", z::enumeration(&["synced", "needs-reconnect", "failed"])), ("reason", z::string().nullable())]),
            tables: vec!["campaigns", "ads", "ad_days", "ad_accounts", "ad_click_contacts", "ad_lead_forms", "ad_leads"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("What the network holds stands."),
            principals: vec![PrincipalKind::System],
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An ad account's own ads at its network.") },
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": "ad-accounts.sync-due", "recordKind": null, "recordId": null, "data": { "adAccountId": EXAMPLE_ID }, "activityId": null, "occurredAt": "2027-01-18T10:00:00.000Z" })],
            platform_calls: vec!["contacts.upsert", "consent.record", "consent-settings.get"],
            settles: true,
            handler: handler(ad_accounts_sync),
            ..Tool::default()
        }),
    ]
}
