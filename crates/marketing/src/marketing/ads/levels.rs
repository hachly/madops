// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use madops_base::attention::fix_page;
use madops_base::context::{BusinessEventInput, Ctx, OutsideAgain, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, NeedsPerson, ToolError};
use madops_base::js::date_parse;
use madops_base::json::{iso_ms, js_number};
use madops_base::kit::list_query::Page;
use madops_base::record::schemas::ID;
use madops_base::record::state::AfterProvider;
use madops_base::record::{EXAMPLE_ID, Place, db_of, invalid, not_found, place_of, record_tool};
use madops_base::seams::Seams;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, handler};
use madops_base::z::{self, value_string};
use serde_json::{Map, Value, json};

use crate::ad_bidding::{bid_micros, bidding, bidding_of, cpc_bid_of, network_bidding};
use crate::ad_keywords::{keyword, keyword_criteria, set_keyword, stored_keyword};
use crate::marketing::ads::asked_change::{Ask, ask_clients, changed, may_undo, not_lost};
use crate::marketing::ads::common::{AD, AD_ACCOUNT, AdNets, ad_account_here, ad_content_of, ad_networks_in, ad_networks_of, campaign_keywords, closed_to_caller, connection, hold_ad_agents, read_whole_next, refused_by, status_of_delivery};
use crate::marketing::common::{CAMPAIGN, MARKETING, instant, js_round};
use crate::objects::{
    ObjectKind, Remove, Row, Sends, UndoHooks, ask_before_sending, change_row, field, id_of, insert_row, iso_or_null, js_number_value, js_slice, load_row, log_change, number, obj, principal_of, rows_of, same_stored,
    text,
};
use crate::outside::{again, outside};
use crate::providers::Net;

const AT_NETWORK: [&str; 4] = ["in-review", "active", "held", "paused"];
const DELIVERIES: [&str; 7] = ["draft", "in-review", "active", "held", "paused", "rejected", "ended"];

const STANDING: &str = "
WITH sets AS (
  SELECT s.id, s.ad_campaign_id, s.delivery IN ('active', 'in-review', 'held') AND c.delivery IN ('held', 'paused', 'rejected', 'ended') AS above,
         s.delivery, s.delivery_reason AS reason, CASE c.delivery WHEN 'rejected' THEN 'paused' ELSE c.delivery END AS over, c.delivery_reason AS over_reason
    FROM ad_sets s JOIN ad_campaigns c ON c.sub_account_id = s.sub_account_id AND c.account_id = s.account_id AND c.id = s.ad_campaign_id
   WHERE s.sub_account_id = $1 AND s.account_id = $2
), live_sets AS (
  SELECT id, ad_campaign_id, above, CASE WHEN above THEN over ELSE delivery END AS delivery,
         CASE WHEN NOT above THEN reason WHEN over = 'paused' THEN 'Its Ad campaign is paused.' WHEN over = 'ended' THEN 'Its Ad campaign has ended.' ELSE over_reason END AS reason
    FROM sets
), live_ads AS (
  SELECT a.id, a.ad_set_id, s.ad_campaign_id, m.name, a.external_ref IS NOT NULL AND m.deleted_at IS NULL AND n.sync_campaigns IS DISTINCT FROM false AS counts,
         CASE WHEN x.above THEN s.delivery ELSE a.delivery END AS delivery,
         CASE WHEN NOT x.above THEN a.delivery_reason WHEN s.above OR s.delivery = 'held' THEN s.reason WHEN s.delivery = 'paused' THEN 'Its Ad set is paused.' ELSE 'Its Ad set has ended.' END AS reason
    FROM ads a
    JOIN campaigns m ON m.sub_account_id = a.sub_account_id AND m.account_id = a.account_id AND m.id = a.id
    JOIN ad_accounts n ON n.sub_account_id = a.sub_account_id AND n.account_id = a.account_id AND n.id = a.ad_account_id
    LEFT JOIN live_sets s ON s.id = a.ad_set_id
    CROSS JOIN LATERAL (SELECT a.delivery IN ('active', 'in-review', 'held') AND coalesce(s.delivery IN ('held', 'paused', 'ended'), false) AS above) x
   WHERE a.sub_account_id = $1 AND a.account_id = $2
), inside AS (
  SELECT coalesce(ad_set_id, ad_campaign_id) AS id,
         CASE WHEN bool_or(delivery = 'in-review') THEN 'in-review' WHEN bool_or(delivery = 'held') THEN 'held' WHEN bool_or(delivery = 'rejected') THEN 'rejected' WHEN bool_or(delivery = 'paused') THEN 'paused' ELSE 'ended' END AS delivery,
         CASE WHEN bool_or(delivery = 'in-review') THEN 'The network is still reviewing what is in it.'
              WHEN bool_or(delivery = 'held') THEN min(reason) FILTER (WHERE delivery = 'held')
              WHEN bool_or(delivery = 'rejected') THEN 'The network rejected ' || min(name) FILTER (WHERE delivery = 'rejected') || '.'
              WHEN bool_or(delivery = 'paused') THEN 'Everything in it is paused.' ELSE 'Its ads have ended.' END AS reason
    FROM live_ads WHERE counts AND ad_set_id IS NOT NULL
   GROUP BY GROUPING SETS ((ad_set_id), (ad_campaign_id)) HAVING NOT bool_or(delivery = 'active')
), levels AS (
  SELECT 'ad-set' AS level, id, delivery, reason FROM live_sets
  UNION ALL SELECT 'campaign', id, delivery, delivery_reason FROM ad_campaigns WHERE sub_account_id = $1 AND account_id = $2
)
SELECT 'ad' AS level, id, delivery, reason FROM live_ads
UNION ALL
SELECT l.level, l.id, coalesce(i.delivery, l.delivery), CASE WHEN i.id IS NULL THEN l.reason ELSE i.reason END
  FROM levels l LEFT JOIN inside i ON i.id = l.id AND l.delivery IN ('active', 'in-review')";

pub fn standing_is(level: Level, id: &str, param: &str) -> String {
    format!("({param}::text IS NULL OR {id} IN (SELECT st.id FROM ({STANDING}) st WHERE st.level = '{}' AND st.delivery = {param}))", level.name())
}

pub async fn stand(db: &Db, place: &Place, level: Level, rows: &mut [Row]) -> Result<(), Error> {
    if rows.is_empty() {
        return Ok(());
    }
    let ids: Vec<String> = rows.iter().map(id_of).collect();
    let sql = format!("SELECT st.id, st.delivery, st.reason FROM ({STANDING}) st WHERE st.level = $3 AND st.id = ANY ($4::uuid[])");
    let params = [Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(level.name()), Param::array(&ids)];
    let found: HashMap<String, Row> = rows_of(&db.query(&sql, &params).await?).into_iter().map(|r| (id_of(&r), r)).collect();
    for row in rows {
        let Some(st) = found.get(&id_of(row)) else { continue };
        let own = field(row, "delivery").clone();
        row.insert("own_delivery".into(), own);
        row.insert("delivery".into(), field(st, "delivery").clone());
        row.insert("delivery_reason".into(), field(st, "reason").clone());
    }
    Ok(())
}

pub async fn live_ad_statuses(db: &Db, place: &Place, found: &[Row]) -> Result<HashMap<String, String>, Error> {
    let mut ads: Vec<Row> = found.iter().filter(|r| field(r, "type").as_str() == Some("ad") && field(r, "status").as_str() == Some("published")).cloned().collect();
    stand(db, place, Level::Ad, &mut ads).await?;
    Ok(ads.iter().filter(|a| field(a, "delivery").is_string()).map(|a| (id_of(a), status_of_delivery(&delivery_of(Some(a))).to_owned())).collect())
}

pub async fn held_reason(db: &Db, place: &Place, account: &Row) -> Result<Option<String>, Error> {
    let found = db
        .query(
            "SELECT delivery_reason AS reason FROM (
               SELECT 1 AS n, delivery, delivery_reason, ad_account_id, deleted_at FROM ad_campaigns WHERE sub_account_id = $1 AND account_id = $2
               UNION ALL SELECT 2, delivery, delivery_reason, ad_account_id, deleted_at FROM ad_sets WHERE sub_account_id = $1 AND account_id = $2
               UNION ALL SELECT 3, a.delivery, a.delivery_reason, a.ad_account_id, c.deleted_at FROM ads a JOIN campaigns c ON c.sub_account_id = a.sub_account_id AND c.account_id = a.account_id AND c.id = a.id WHERE a.sub_account_id = $1 AND a.account_id = $2
             ) x WHERE delivery = 'held' AND ad_account_id = $3 AND deleted_at IS NULL ORDER BY n, delivery_reason LIMIT 1",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(id_of(account))],
        )
        .await?;
    Ok(rows_of(&found).first().map(|r| value_string(field(r, "reason"))))
}

pub fn held_key(id: &str) -> String {
    format!("ad-held:ad-account:{id}")
}

pub async fn tell_held(ctx: &Ctx, db: &Db, place: &Place, account: &Row, before: Option<String>) -> Result<(), Error> {
    let now = held_reason(db, place, account).await?;
    if now == before {
        return Ok(());
    }
    let (id, name) = (id_of(account), value_string(field(account, "name")));
    let key = held_key(&id);
    let mut data = obj(vec![("adAccountId", json!(id)), ("reason", json!(now))]);
    match now {
        None => data.insert("attentionResolved".into(), json!(key)),
        Some(reason) => data.insert(
            "attention".into(),
            json!({
                "key": key,
                "kind": "ad-held",
                "title": format!("Ads in {name} are not showing"),
                "detail": format!("{reason} They run again by themselves once it is settled."),
                "about": { "kind": AD_ACCOUNT.kind, "id": id },
                "fix": { "label": "Open the Ad Manager", "tool": null, "input": null, "url": fix_page(ctx.tenant.sub_account_id.as_deref(), "marketing/ads") },
                "right": { "module": MARKETING, "action": "edit" },
            }),
        ),
    };
    ctx.activity.event(BusinessEventInput::new("marketing.ad-account.delivery-changed", data));
    Ok(())
}

pub fn switched_off(row: Option<&Row>) -> bool {
    row.is_some_and(|r| r.get("own_delivery").unwrap_or(field(r, "delivery")).as_str() == Some("paused"))
}

pub fn at_network_row(row: &Row) -> bool {
    field(row, "deleted_at").is_null() && field(row, "external_ref").is_string() && AT_NETWORK.contains(&value_string(field(row, "delivery")).as_str())
}

fn money_text(micros: f64) -> String {
    crate::objects::to_fixed(micros / 1_000_000.0, 2)
}

fn campaign_ask(row: &Row) -> (SensitiveKind, String) {
    (
        SensitiveKind::MoneyAboveCap,
        format!("Changing the budget of the Ad campaign \"{}\" at its network changes what it spends; it needs a person's approval, as publishing it does.", text(field(row, "name"))),
    )
}

fn set_ask(row: &Row) -> (SensitiveKind, String) {
    (
        SensitiveKind::MoneyAboveCap,
        format!("Changing whom or when the Ad set \"{}\" reaches at its network changes what it spends; it needs a person's approval, as publishing it does.", text(field(row, "name"))),
    )
}

pub static AD_CAMPAIGN: ObjectKind = ObjectKind {
    stamped: true,
    json_arrays: &["negative_keywords"],
    sends: Some(Sends { going: at_network_row, carries: &["budget", "negative_keywords", "bidding"], ask: campaign_ask }),
    ..ObjectKind::new(
        "ad-campaign",
        "ad_campaigns",
        &["ad_account_id", "name", "objective", "budget", "budget_at", "share_budget", "special_ad_categories", "negative_keywords", "bidding", "external_ref", "delivery", "delivery_reason", "outside", "notes", "deleted_at"],
        Remove::Trash,
    )
};

pub static AD_SET: ObjectKind = ObjectKind {
    stamped: true,
    json_arrays: &["placements"],
    sends: Some(Sends {
        going: at_network_row,
        carries: &["audience_id", "page_ref", "starts_at", "ends_at", "targeting", "budget", "cpc_bid_micros", "instagram_ref", "conversion_location", "placements"],
        ask: set_ask,
    }),
    ..ObjectKind::new(
        "ad-set",
        "ad_sets",
        &[
            "ad_campaign_id", "ad_account_id", "name", "audience_id", "audience_left_out", "page_ref", "starts_at", "ends_at", "targeting", "budget", "cpc_bid_micros", "instagram_ref", "conversion_location", "placements", "external_ref", "delivery",
            "delivery_reason", "outside", "deleted_at",
        ],
        Remove::Trash,
    )
};

fn sum_number(row: Option<&Row>, key: &str) -> f64 {
    let n = row.map_or(0.0, |r| match field(r, key) {
        Value::Null => 0.0,
        v => number(v),
    });
    if n.is_nan() { 0.0 } else { n }
}

pub fn figures_of(t: Option<&Row>) -> Value {
    let spend = sum_number(t, "s");
    let impressions = sum_number(t, "i");
    let clicks = sum_number(t, "c");
    let leads = sum_number(t, "l");
    let conversions = sum_number(t, "v");
    let per = |by: f64| if by > 0.0 { js_number_value(js_round(spend / by)) } else { Value::Null };
    json!({
        "spendMicros": js_number_value(spend),
        "impressions": js_number_value(impressions),
        "clicks": js_number_value(clicks),
        "results": js_number_value(sum_number(t, "r")),
        "leads": js_number_value(leads),
        "conversions": js_number_value(conversions),
        "ctr": if impressions > 0.0 { js_number_value(js_round((clicks / impressions) * 10_000.0) / 100.0) } else { Value::Null },
        "cpcMicros": per(clicks),
        "costPerLeadMicros": per(leads),
        "costPerConversionMicros": per(conversions),
        "cpmMicros": if impressions > 0.0 { js_number_value(js_round((spend * 1000.0) / impressions)) } else { Value::Null },
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Campaign,
    AdSet,
    Ad,
}

impl Level {
    fn group(self) -> &'static str {
        match self {
            Level::Campaign => "s.ad_campaign_id",
            Level::AdSet => "a.ad_set_id",
            Level::Ad => "a.id",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Level::Campaign => "campaign",
            Level::AdSet => "ad-set",
            Level::Ad => "ad",
        }
    }
}

#[derive(Clone, Default)]
pub struct Period {
    pub from: Option<String>,
    pub to: Option<String>,
}

impl Period {
    pub fn of(input: &Value) -> Self {
        Self { from: input.get("from").and_then(Value::as_str).map(str::to_owned), to: input.get("to").and_then(Value::as_str).map(str::to_owned) }
    }
}

fn check_period(period: &Period) -> Result<(), Error> {
    if let (Some(from), Some(to)) = (&period.from, &period.to)
        && madops_base::json::js_cmp(from, to) == std::cmp::Ordering::Greater
    {
        return Err(invalid("to", format!("The period ends ({to}) before it starts ({from}).")).into());
    }
    Ok(())
}

fn sums(level: Level, by_day: bool) -> String {
    let group = level.group();
    format!(
        "SELECT {group}::text AS id{},
    sum(d.spend_micros)::text AS s, sum(d.impressions)::text AS i, sum(d.clicks)::text AS c, sum(d.results)::text AS r, sum(d.leads)::text AS l, sum(d.conversions)::text AS v
  FROM ad_days d
  JOIN ads a ON a.sub_account_id = d.sub_account_id AND a.account_id = d.account_id AND a.id = d.ad_id
  LEFT JOIN ad_sets s ON s.sub_account_id = a.sub_account_id AND s.account_id = a.account_id AND s.id = a.ad_set_id
  WHERE d.sub_account_id = $1 AND d.account_id = $2 AND {group} = ANY ($3::uuid[]) AND ($4::date IS NULL OR d.day >= $4::date) AND ($5::date IS NULL OR d.day <= $5::date)",
        if by_day { ", to_char(d.day, 'YYYY-MM-DD') AS day" } else { "" }
    )
}

fn period_params(place: &Place, ids: &[String], period: &Period) -> Vec<Param> {
    vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::array(ids), Param::from(period.from.clone()), Param::from(period.to.clone())]
}

pub async fn figures_by(db: &Db, place: &Place, level: Level, ids: &[String], period: &Period) -> Result<HashMap<String, Value>, Error> {
    check_period(period)?;
    let mut out = HashMap::new();
    if ids.is_empty() {
        return Ok(out);
    }
    let found = rows_of(&db.query(&format!("{} GROUP BY 1", sums(level, false)), &period_params(place, ids, period)).await?);
    for id in ids {
        out.insert(id.clone(), figures_of(found.iter().find(|f| field(f, "id").as_str() == Some(id.as_str()))));
    }
    Ok(out)
}

pub async fn days_of(db: &Db, place: &Place, level: Level, id: &str, period: &Period) -> Result<Vec<Value>, Error> {
    check_period(period)?;
    let found = rows_of(&db.query(&format!("{} GROUP BY 1, 2 ORDER BY 2", sums(level, true)), &period_params(place, &[id.to_owned()], period)).await?);
    Ok(found
        .iter()
        .map(|f| {
            let mut out = Map::new();
            out.insert("day".into(), field(f, "day").clone());
            if let Value::Object(figures) = figures_of(Some(f)) {
                out.extend(figures);
            }
            Value::Object(out)
        })
        .collect())
}

pub fn conflict_of(row: Option<&Row>) -> Value {
    match row.map(|r| field(r, "conflict")) {
        Some(Value::Array(a)) => Value::Array(a.clone()),
        _ => json!([]),
    }
}

pub fn delivery_of(row: Option<&Row>) -> String {
    let d = row.map(|r| value_string(field(r, "delivery"))).unwrap_or_default();
    if row.is_some_and(|r| field(r, "delivery").is_string()) && DELIVERIES.contains(&d.as_str()) { d } else { "draft".into() }
}

pub fn budget_of(row: Option<&Row>) -> Value {
    let empty = json!({});
    let b = match row.map(|r| field(r, "budget")) {
        None | Some(Value::Null) => &empty,
        Some(v) => v,
    };
    let amount = match &b["amountMicros"] {
        Value::Null => 0.0,
        v => number(v),
    };
    json!({ "kind": if b["kind"].as_str() == Some("lifetime") { "lifetime" } else { "daily" }, "amountMicros": js_number_value(if amount.is_nan() { 0.0 } else { amount }) })
}

pub fn str_or_null(value: &Value) -> Value {
    if value.is_string() { value.clone() } else { Value::Null }
}

fn refs_of(value: &Value) -> Option<Value> {
    value.as_array().map(|a| Value::Array(a.iter().map(|r| json!({ "ref": text(&r["ref"]), "name": text(&r["name"]) })).collect()))
}

pub fn targeting_of(row: Option<&Row>) -> Value {
    let empty = json!({});
    let t = match row.map(|r| field(r, "targeting")) {
        None | Some(Value::Null) => &empty,
        Some(v) => v,
    };
    let mut out = Map::new();
    if let Some(places) = t["places"].as_array() {
        let places: Vec<Value> = places
            .iter()
            .map(|r| {
                let mut p = Map::new();
                p.insert("ref".into(), json!(text(&r["ref"])));
                p.insert("name".into(), json!(text(&r["name"])));
                if r["kind"].is_string() {
                    p.insert("kind".into(), r["kind"].clone());
                }
                if r["exclude"].as_bool() == Some(true) {
                    p.insert("exclude".into(), json!(true));
                }
                Value::Object(p)
            })
            .collect();
        out.insert("places".into(), Value::Array(places));
    }
    if let Some(genders) = t["genders"].as_array() {
        out.insert("genders".into(), Value::Array(genders.iter().filter(|g| matches!(g.as_str(), Some("male" | "female"))).cloned().collect()));
    }
    if let Some(languages) = refs_of(&t["languages"]) {
        out.insert("languages".into(), languages);
    }
    if let Some(interests) = refs_of(&t["interests"]) {
        out.insert("interests".into(), interests);
    }
    if let Some(countries) = t["countries"].as_array() {
        out.insert("countries".into(), Value::Array(countries.iter().map(|c| json!(value_string(c))).collect()));
    }
    if t["keywords"].is_array() {
        out.insert("keywords".into(), t["keywords"].clone());
    }
    for key in ["ageMin", "ageMax"] {
        if t[key].is_number() {
            out.insert(key.into(), t[key].clone());
        }
    }
    Value::Object(out)
}

fn epoch_or(value: Option<String>) -> String {
    value.unwrap_or_else(|| "1970-01-01T00:00:00.000Z".into())
}

pub fn ad_campaign_out(row: &Row, account: Option<&Row>, counts: (i64, i64), figures: Value) -> Value {
    let mut out = Map::new();
    let network = account.map(|a| text(field(a, "network"))).unwrap_or_default();
    out.insert("id".into(), json!(id_of(row)));
    out.insert("adAccountId".into(), json!(value_string(field(row, "ad_account_id"))));
    out.insert("network".into(), json!(network));
    out.insert("currency".into(), json!(account.map(|a| text(field(a, "currency"))).unwrap_or_default()));
    out.insert("name".into(), json!(text(field(row, "name"))));
    out.insert("objective".into(), json!(text(field(row, "objective"))));
    out.insert("budget".into(), if field(row, "budget").is_null() { Value::Null } else { budget_of(Some(row)) });
    out.insert("budgetAt".into(), json!(if field(row, "budget_at").as_str() == Some("ad-set") { "ad-set" } else { "campaign" }));
    out.insert("shareBudget".into(), json!(field(row, "share_budget").as_bool() == Some(true)));
    if network == "google-ads" {
        out.insert("bidding".into(), bidding_of(row));
    }
    out.insert("negativeKeywords".into(), campaign_keywords(row));
    out.insert("specialAdCategories".into(), if field(row, "special_ad_categories").is_array() { field(row, "special_ad_categories").clone() } else { json!([]) });
    out.insert("delivery".into(), json!(delivery_of(Some(row))));
    out.insert("paused".into(), json!(switched_off(Some(row))));
    out.insert("deliveryReason".into(), str_or_null(field(row, "delivery_reason")));
    out.insert("outside".into(), json!(field(row, "outside").as_bool() == Some(true)));
    out.insert("adSets".into(), json!(counts.0));
    out.insert("ads".into(), json!(counts.1));
    out.insert("figures".into(), figures);
    out.insert("conflict".into(), conflict_of(Some(row)));
    out.insert("notes".into(), json!(text(field(row, "notes"))));
    out.insert("syncedAt".into(), json!(iso_or_null(field(row, "synced_at"))));
    out.insert("createdAt".into(), json!(epoch_or(iso_or_null(field(row, "created_at")))));
    out.insert("updatedAt".into(), json!(epoch_or(iso_or_null(field(row, "updated_at")).or_else(|| iso_or_null(field(row, "created_at"))))));
    Value::Object(out)
}

pub fn ad_set_out(row: &Row, account: Option<&Row>, ads: i64, figures: Value) -> Value {
    let mut out = Map::new();
    let network = account.map(|a| text(field(a, "network"))).unwrap_or_default();
    out.insert("id".into(), json!(id_of(row)));
    if network == "google-ads" {
        out.insert("cpcBidMicros".into(), cpc_bid_of(row).map_or(Value::Null, js_number_value));
    }
    out.insert("adCampaignId".into(), json!(value_string(field(row, "ad_campaign_id"))));
    out.insert("adAccountId".into(), json!(value_string(field(row, "ad_account_id"))));
    out.insert("network".into(), json!(network));
    out.insert("currency".into(), json!(account.map(|a| text(field(a, "currency"))).unwrap_or_default()));
    out.insert("name".into(), json!(text(field(row, "name"))));
    out.insert("audienceId".into(), str_or_null(field(row, "audience_id")));
    out.insert("audienceLeftOut".into(), str_or_null(field(row, "audience_left_out")));
    out.insert("pageRef".into(), str_or_null(field(row, "page_ref")));
    out.insert("startsAt".into(), json!(iso_or_null(field(row, "starts_at"))));
    out.insert("endsAt".into(), json!(iso_or_null(field(row, "ends_at"))));
    out.insert("targeting".into(), targeting_of(Some(row)));
    out.insert("budget".into(), if field(row, "budget").is_null() { Value::Null } else { budget_of(Some(row)) });
    out.insert("instagramRef".into(), str_or_null(field(row, "instagram_ref")));
    out.insert("conversionLocation".into(), str_or_null(field(row, "conversion_location")));
    out.insert("placements".into(), if field(row, "placements").is_array() { field(row, "placements").clone() } else { Value::Null });
    out.insert("delivery".into(), json!(delivery_of(Some(row))));
    out.insert("paused".into(), json!(switched_off(Some(row))));
    out.insert("deliveryReason".into(), str_or_null(field(row, "delivery_reason")));
    out.insert("outside".into(), json!(field(row, "outside").as_bool() == Some(true)));
    out.insert("ads".into(), json!(ads));
    out.insert("figures".into(), figures);
    out.insert("conflict".into(), conflict_of(Some(row)));
    out.insert("syncedAt".into(), json!(iso_or_null(field(row, "synced_at"))));
    out.insert("createdAt".into(), json!(epoch_or(iso_or_null(field(row, "created_at")))));
    out.insert("updatedAt".into(), json!(epoch_or(iso_or_null(field(row, "updated_at")).or_else(|| iso_or_null(field(row, "created_at"))))));
    Value::Object(out)
}

pub async fn ad_campaign_here(ctx: &Ctx, db: &Db, place: &Place, nets: &AdNets, id: &str, lock: bool) -> Result<(Row, Row), Error> {
    let Some(row) = load_row(db, place, &AD_CAMPAIGN, id, lock).await?.filter(|r| field(r, "deleted_at").is_null()) else { return Err(not_found().into()) };
    let account = ad_account_here(ctx, db, place, nets, &value_string(field(&row, "ad_account_id")), lock).await?;
    Ok((row, account))
}

pub async fn ad_set_here(ctx: &Ctx, db: &Db, place: &Place, nets: &AdNets, id: &str, lock: bool) -> Result<(Row, Row, Row), Error> {
    let Some(row) = load_row(db, place, &AD_SET, id, lock).await?.filter(|r| field(r, "deleted_at").is_null()) else { return Err(not_found().into()) };
    let (campaign, account) = ad_campaign_here(ctx, db, place, nets, &value_string(field(&row, "ad_campaign_id")), lock).await?;
    Ok((row, campaign, account))
}

#[derive(Clone)]
pub struct AdLevels {
    pub set: Row,
    pub campaign: Row,
}

pub async fn levels_of_ad(db: &Db, place: &Place, ad: Option<&Row>, lock: bool) -> Result<Option<AdLevels>, Error> {
    let Some(set_id) = ad.and_then(|a| field(a, "ad_set_id").as_str()) else { return Ok(None) };
    let Some(set) = load_row(db, place, &AD_SET, set_id, lock).await? else { return Ok(None) };
    let Some(campaign) = load_row(db, place, &AD_CAMPAIGN, &value_string(field(&set, "ad_campaign_id")), lock).await? else { return Ok(None) };
    Ok(Some(AdLevels { set, campaign }))
}

pub fn effective_content(ad_campaign_row: &Row, levels: Option<&AdLevels>) -> Value {
    let mut own = ad_content_of(ad_campaign_row);
    let Some(levels) = levels else { return own };
    own["objective"] = json!(text(field(&levels.campaign, "objective")));
    own["budget"] = if field(&levels.campaign, "budget_at").as_str() == Some("ad-set") { budget_of(Some(&levels.set)) } else { budget_of(Some(&levels.campaign)) };
    own["audienceId"] = str_or_null(field(&levels.set, "audience_id"));
    own["pageRef"] = str_or_null(field(&levels.set, "page_ref"));
    own
}

pub struct NewCampaign {
    pub ad_account_id: String,
    pub name: String,
    pub objective: String,
    pub budget: Value,
    pub notes: Option<String>,
    pub extra: Row,
}

pub async fn insert_ad_campaign(ctx: &Ctx, db: &Db, place: &Place, values: NewCampaign) -> Result<Row, Error> {
    let mut row = obj(vec![
        ("id", json!(madops_base::ids::new_id())),
        ("ad_account_id", json!(values.ad_account_id)),
        ("name", json!(values.name)),
        ("objective", json!(values.objective)),
        ("budget", if values.budget.is_null() { Value::Null } else { json!({ "kind": values.budget["kind"], "amountMicros": values.budget["amountMicros"] }) }),
        ("notes", json!(values.notes.unwrap_or_default())),
        ("created_by", json!(principal_of(ctx))),
    ]);
    row.extend(values.extra);
    let row = insert_row(db, place, &AD_CAMPAIGN, &row).await?;
    log_change(ctx, &AD_CAMPAIGN, None, &row);
    Ok(row)
}

pub struct NewSet {
    pub name: String,
    pub audience_id: Value,
    pub page_ref: Value,
    pub starts_at: Value,
    pub ends_at: Value,
    pub targeting: Value,
    pub extra: Row,
}

pub async fn insert_ad_set(ctx: &Ctx, db: &Db, place: &Place, campaign: &Row, values: NewSet) -> Result<Row, Error> {
    let mut row = obj(vec![
        ("id", json!(madops_base::ids::new_id())),
        ("ad_campaign_id", json!(id_of(campaign))),
        ("ad_account_id", field(campaign, "ad_account_id").clone()),
        ("name", json!(values.name)),
        ("audience_id", values.audience_id),
        ("page_ref", values.page_ref),
        ("starts_at", values.starts_at),
        ("ends_at", values.ends_at),
        ("targeting", values.targeting),
        ("created_by", json!(principal_of(ctx))),
    ]);
    row.extend(values.extra);
    let row = insert_row(db, place, &AD_SET, &row).await?;
    log_change(ctx, &AD_SET, None, &row);
    Ok(row)
}

pub fn planned_levels(ad_campaign_row: &Row, ad: &Row, ids: Option<(String, String)>) -> AdLevels {
    let c = ad_content_of(ad_campaign_row);
    let delivery = if field(ad, "delivery").as_str() == Some("rejected") { json!("draft") } else { field(ad, "delivery").clone() };
    let name = match text(field(ad_campaign_row, "name")) {
        n if n.is_empty() => "Ad".to_owned(),
        n => n,
    };
    let common = obj(vec![
        ("version", json!(0)),
        ("ad_account_id", field(ad, "ad_account_id").clone()),
        ("name", json!(name)),
        ("delivery", delivery),
        ("delivery_reason", Value::Null),
        ("external_ref", Value::Null),
        ("outside", json!(field(ad_campaign_row, "outside").as_bool() == Some(true))),
        ("synced", Value::Null),
        ("changed_here", json!({})),
        ("conflict", Value::Null),
        ("deleted_at", Value::Null),
    ]);
    let (campaign_id, set_id) = ids.unwrap_or_else(|| (madops_base::ids::new_id(), madops_base::ids::new_id()));
    let mut campaign = common.clone();
    campaign.extend(obj(vec![("id", json!(campaign_id)), ("objective", c["objective"].clone()), ("budget", c["budget"].clone()), ("notes", json!(""))]));
    let mut set = common;
    set.extend(obj(vec![
        ("id", json!(set_id)),
        ("ad_campaign_id", json!(campaign_id)),
        ("audience_id", c["audienceId"].clone()),
        ("page_ref", c["pageRef"].clone()),
        ("starts_at", json!(iso_or_null(field(ad_campaign_row, "scheduled_at")))),
        ("ends_at", json!(iso_or_null(field(ad_campaign_row, "ends_at")))),
        ("targeting", json!({})),
    ]));
    AdLevels { set, campaign }
}

pub async fn ensure_levels(ctx: &Ctx, db: &Db, place: &Place, ad: &Row, planned: &AdLevels) -> Result<(Row, AdLevels), Error> {
    let now = load_row(db, place, &AD, &id_of(ad), true).await?.unwrap_or_else(|| ad.clone());
    if let Some(held) = levels_of_ad(db, place, Some(&now), true).await? {
        return Ok((now, held));
    }
    let extra = |row: &Row| obj(vec![("id", json!(id_of(row))), ("delivery", field(row, "delivery").clone()), ("outside", json!(field(row, "outside").as_bool() == Some(true)))]);
    let campaign = insert_ad_campaign(
        ctx,
        db,
        place,
        NewCampaign {
            ad_account_id: value_string(field(&now, "ad_account_id")),
            name: text(field(&planned.campaign, "name")),
            objective: text(field(&planned.campaign, "objective")),
            budget: budget_of(Some(&planned.campaign)),
            notes: None,
            extra: extra(&planned.campaign),
        },
    )
    .await?;
    let set = insert_ad_set(
        ctx,
        db,
        place,
        &campaign,
        NewSet {
            name: text(field(&planned.set, "name")),
            audience_id: str_or_null(field(&planned.set, "audience_id")),
            page_ref: str_or_null(field(&planned.set, "page_ref")),
            starts_at: json!(iso_or_null(field(&planned.set, "starts_at"))),
            ends_at: json!(iso_or_null(field(&planned.set, "ends_at"))),
            targeting: json!({}),
            extra: extra(&planned.set),
        },
    )
    .await?;
    let (row, _) = change_row(ctx, db, place, &AD, &now, &obj(vec![("ad_set_id", json!(id_of(&set)))]), true).await?;
    Ok((row, AdLevels { set, campaign }))
}

async fn counts(db: &Db, place: &Place, level: Level, ids: &[String]) -> Result<HashMap<String, (i64, i64)>, Error> {
    let mut out = HashMap::new();
    if ids.is_empty() {
        return Ok(out);
    }
    let sql = if level == Level::Campaign {
        "SELECT s.ad_campaign_id::text AS id, count(DISTINCT s.id)::int AS sets, count(a.id)::int AS ads
           FROM ad_sets s LEFT JOIN ads a ON a.sub_account_id = s.sub_account_id AND a.account_id = s.account_id AND a.ad_set_id = s.id
             AND EXISTS (SELECT 1 FROM campaigns c WHERE c.sub_account_id = a.sub_account_id AND c.account_id = a.account_id AND c.id = a.id AND c.deleted_at IS NULL)
          WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.ad_campaign_id = ANY ($3::uuid[]) AND s.deleted_at IS NULL GROUP BY 1"
    } else {
        "SELECT a.ad_set_id::text AS id, 0 AS sets, count(*)::int AS ads
           FROM ads a JOIN campaigns c ON c.sub_account_id = a.sub_account_id AND c.account_id = a.account_id AND c.id = a.id AND c.deleted_at IS NULL
          WHERE a.sub_account_id = $1 AND a.account_id = $2 AND a.ad_set_id = ANY ($3::uuid[]) GROUP BY 1"
    };
    let found = rows_of(&db.query(sql, &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::array(ids)]).await?);
    for id in ids {
        let f = found.iter().find(|x| field(x, "id").as_str() == Some(id.as_str()));
        out.insert(id.clone(), (f.map_or(0, |f| number(field(f, "sets")) as i64), f.map_or(0, |f| number(field(f, "ads")) as i64)));
    }
    Ok(out)
}

#[derive(Clone)]
pub struct LevelPlan {
    pub kind: &'static ObjectKind,
    pub level: Level,
    pub row: Row,
    pub ask: Map<String, Value>,
    pub local: Map<String, Value>,
    pub change: Map<String, Value>,
    pub kept_bidding: Option<Value>,
    pub values: Map<String, Value>,
    pub conflicts: Vec<Value>,
}

fn column_of(ask: &str) -> &'static str {
    match ask {
        "bidding" => "bidding",
        "cpcBidMicros" => "cpc_bid_micros",
        "name" => "name",
        "budget" => "budget",
        _ => "ends_at",
    }
}

fn fixed_there(column: &str) -> Option<&'static str> {
    Some(match column {
        "objective" => "objective",
        "budget_at" => "budgetAt",
        "share_budget" => "shareBudget",
        "special_ad_categories" => "specialAdCategories",
        "negative_keywords" => "negativeKeywords",
        "audience_id" => "audienceId",
        "page_ref" => "pageRef",
        "starts_at" => "startsAt",
        "targeting" => "targeting",
        "instagram_ref" => "instagramRef",
        "conversion_location" => "conversionLocation",
        "placements" => "placements",
        _ => return None,
    })
}

pub fn plan_level(kind: &'static ObjectKind, level: Level, row: &Row, ask: Map<String, Value>, local: Map<String, Value>) -> LevelPlan {
    let mut values = local.clone();
    for (key, v) in &ask {
        let value = if key == "cpcBidMicros" && v.is_number() { json!(js_number(number(v))) } else { v.clone() };
        values.insert(column_of(key).into(), value);
    }
    LevelPlan { kind, level, row: row.clone(), ask, local, change: Map::new(), kept_bidding: None, values, conflicts: Vec::new() }
}

fn strict_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        _ => a == b,
    }
}

fn conflict(field_name: &str, network: Value, here: Value, at: &str) -> Value {
    json!({ "field": field_name, "network": network, "here": here, "at": at })
}

pub fn decide_level(plan: &mut LevelPlan, net: Option<&Value>, currency: &str, at: &str) {
    let empty = json!({});
    let synced = match field(&plan.row, "synced") {
        Value::Null => empty.clone(),
        v => v.clone(),
    };
    let changed_there = net.is_some_and(|n| n.get("updatedAt") != synced.get("updatedAt"));
    let ask = plan.ask.clone();
    if let Some(wanted) = ask.get("bidding") {
        let there = net.and_then(|n| n.get("bidding"));
        if let Some(there) = there.filter(|t| madops_base::js::truthy(t))
            && !same_stored(there, wanted)
            && !same_stored(there, &bidding_of(&plan.row))
        {
            plan.conflicts.push(conflict("bidding", there.clone(), wanted.clone(), at));
            plan.values.insert("bidding".into(), there.clone());
        } else if !same_stored(there.unwrap_or(&Value::Null), wanted) {
            plan.change.insert("bidding".into(), wanted.clone());
        }
    }
    if let Some(wanted) = ask.get("cpcBidMicros") {
        let there = net.and_then(|n| n.get("cpcBidMicros"));
        let held = cpc_bid_of(&plan.row).map_or(Value::Null, js_number_value);
        match there {
            Some(there) if !strict_eq(there, wanted) && !strict_eq(there, &held) => {
                plan.conflicts.push(conflict("cpcBidMicros", there.clone(), wanted.clone(), at));
                plan.values.insert("cpc_bid_micros".into(), if there.is_null() { Value::Null } else { json!(value_string(there)) });
            }
            _ if there.is_none_or(|t| !strict_eq(t, wanted)) => {
                plan.change.insert("cpcBidMicros".into(), wanted.clone());
            }
            _ => {}
        }
    }
    if let Some(wanted) = ask.get("name")
        && wanted.as_str() != Some(text(field(&plan.row, "name")).as_str())
    {
        let net_name = net.and_then(|n| n.get("name"));
        if changed_there && net_name != synced.get("name") {
            let there = net_name.cloned().unwrap_or(Value::Null);
            plan.conflicts.push(conflict("name", there.clone(), wanted.clone(), at));
            plan.values.insert("name".into(), there);
        } else {
            plan.change.insert("name".into(), wanted.clone());
        }
    }
    if let Some(wanted) = ask.get("budget")
        && !same_stored(wanted, &budget_of(Some(&plan.row)))
    {
        let there = net.and_then(|n| n.get("budget")).filter(|b| !b.is_null()).map(|b| json!({ "kind": b["kind"], "amountMicros": b["amountMicros"] }));
        let mut was = Map::new();
        if let Some(kind) = synced["budget"].get("kind") {
            was.insert("kind".into(), kind.clone());
        }
        if let Some(amount) = synced["budget"].get("amountMicros") {
            was.insert("amountMicros".into(), amount.clone());
        }
        match there {
            Some(there) if changed_there && !same_stored(&there, &Value::Object(was)) => {
                plan.conflicts.push(conflict("budget", there.clone(), wanted.clone(), at));
                plan.values.insert("budget".into(), there);
            }
            _ => {
                let mut budget = wanted.as_object().cloned().unwrap_or_default();
                budget.insert("currency".into(), json!(currency));
                plan.change.insert("budget".into(), Value::Object(budget));
            }
        }
    }
    if let Some(wanted) = ask.get("endsAt")
        && !same_stored(wanted, &json!(iso_or_null(field(&plan.row, "ends_at"))))
    {
        let there = net.and_then(|n| n.get("endsAt"));
        match there {
            Some(there) if changed_there && !same_stored(there, synced.get("endsAt").unwrap_or(&Value::Null)) => {
                plan.conflicts.push(conflict("endsAt", there.clone(), wanted.clone(), at));
                plan.values.insert("ends_at".into(), there.clone());
            }
            _ => {
                plan.change.insert("endsAt".into(), wanted.clone());
            }
        }
    }
}

pub fn net_of(plan: &LevelPlan, read: &Value) -> Option<Value> {
    let r = field(&plan.row, "external_ref");
    let list = if plan.level == Level::Campaign { &read["campaigns"] } else { &read["adSets"] };
    list.as_array().and_then(|l| l.iter().find(|c| &c["ref"] == r)).cloned()
}

pub async fn send_level(network: &Net, token: &str, account_ref: &str, plan: &mut LevelPlan) -> Result<Option<Value>, Error> {
    if plan.change.is_empty() {
        return Ok(None);
    }
    let answer = network
        .call("update", vec![json!(token), json!(account_ref), json!(value_string(field(&plan.row, "external_ref"))), Value::Object(plan.change.clone()), json!(plan.level.name())])
        .await
        .map_err(Error::from)?;
    if answer["ok"].as_bool() != Some(true) {
        return Ok(Some(answer));
    }
    if let Some(bidding) = answer["kept"].get("bidding") {
        plan.kept_bidding = Some(bidding.clone());
        plan.values.insert("bidding".into(), bidding.clone());
    }
    if let Some(ends) = answer["kept"].get("endsAt")
        && plan.change.contains_key("endsAt")
    {
        plan.change.insert("endsAt".into(), ends.clone());
        plan.values.insert("ends_at".into(), ends.clone());
    }
    Ok(None)
}

pub async fn record_level(ctx: &Ctx, db: &Db, place: &Place, plan: &LevelPlan, at: &str) -> Result<Row, Error> {
    let now = load_row(db, place, plan.kind, &id_of(&plan.row), true).await?.unwrap_or_else(|| plan.row.clone());
    let (row, _) = change_row(ctx, db, place, plan.kind, &now, &plan.values, false).await?;
    if !plan.change.is_empty() || !plan.conflicts.is_empty() {
        let mut here = field(&now, "changed_here").as_object().cloned().unwrap_or_default();
        let mut taken = plan.change.clone();
        if let Some(bidding) = &plan.kept_bidding {
            taken.insert("bidding".into(), bidding.clone());
        }
        for key in plan.change.keys() {
            here.insert(key.clone(), json!({ "value": taken.get(key).cloned().unwrap_or(Value::Null), "at": at }));
        }
        let sql = format!(
            "UPDATE {} SET changed_here = $4::jsonb, conflict = coalesce($5::jsonb, conflict), synced = coalesce(synced, '{{}}'::jsonb) || $6::jsonb WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            plan.kind.table
        );
        db.query(
            &sql,
            &[
                Param::from(place.sub_account_id.as_str()),
                Param::from(place.account_id.as_str()),
                Param::from(id_of(&row)),
                Param::from(madops_base::json::stringify(&Value::Object(here))),
                if plan.conflicts.is_empty() { Param::Null } else { Param::from(madops_base::json::stringify(&Value::Array(plan.conflicts.clone()))) },
                Param::from(madops_base::json::stringify(&Value::Object(taken))),
            ],
        )
        .await?;
    }
    if plan.level == Level::AdSet {
        schedule_onto_ads(ctx, db, place, &row, false).await?;
    }
    Ok(row)
}

pub async fn schedule_onto_ads(ctx: &Ctx, db: &Db, place: &Place, set: &Row, observed: bool) -> Result<(), Error> {
    let params = vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(id_of(set))];
    let ads = rows_of(
        &db.query(
            "SELECT c.* FROM campaigns c JOIN ads a ON a.sub_account_id = c.sub_account_id AND a.account_id = c.account_id AND a.id = c.id
      WHERE a.sub_account_id = $1 AND a.account_id = $2 AND a.ad_set_id = $3 AND c.deleted_at IS NULL FOR UPDATE OF c",
            &params,
        )
        .await?,
    );
    for c in &ads {
        let starts: Value = if field(set, "starts_at").is_null() { field(c, "scheduled_at").clone() } else { field(set, "starts_at").clone() };
        change_row(ctx, db, place, &CAMPAIGN, c, &obj(vec![("scheduled_at", starts), ("ends_at", field(set, "ends_at").clone())]), observed).await?;
    }
    Ok(())
}

pub fn ask_person_to_spend(ctx: &Ctx, words: String) -> Result<(), Error> {
    if !ctx.approved && ctx.not_by_a_person() {
        return Err(Error::NeedsPerson(NeedsPerson { kind: SensitiveKind::MoneyAboveCap, message: words, count: None, cost: None, later: false }));
    }
    Ok(())
}

pub async fn settled(db: &Db, place: &Place, row: &Row, values: &Row, now_ms: i64) -> Result<(), Error> {
    let over = iso_or_null(field(row, "ends_at")).and_then(|e| madops_base::js::date_parse(&e)).is_some_and(|e| e <= now_ms);
    if values.iter().all(|(c, v)| matches!(c.as_str(), "name" | "notes" | "delivery" | "delivery_reason") || (over && c == "ends_at") || same_stored(field(row, c), v)) {
        return Ok(());
    }
    let made = if row.contains_key("ad_campaign_id") { "adSetRef" } else { "campaignRef" };
    not_lost(db, place, &id_of(row), if at_network_row(row) { None } else { Some(made) }).await
}

pub fn refuse_fixed(p: &LevelPlan) -> Result<(), Error> {
    for (fixed, value) in p.local.iter().filter(|_| at_network_row(&p.row)) {
        if let Some(path) = fixed_there(fixed)
            && !same_stored(value, field(&p.row, fixed))
        {
            return Err(invalid(path, "This is fixed once it is at the network; duplicate it and change the copy.").into());
        }
    }
    Ok(())
}

pub async fn change_levels(ctx: &Ctx, place: &Place, nets: &AdNets, account: &Row, plans: &mut [LevelPlan]) -> Result<Vec<Row>, Error> {
    let there: Vec<usize> = plans
        .iter()
        .enumerate()
        .filter(|(_, p)| at_network_row(&p.row) && p.values.iter().any(|(column, value)| !same_stored(field(&p.row, column), value)))
        .map(|(i, _)| i)
        .collect();
    for &i in &there {
        let p = &plans[i];
        refuse_fixed(p)?;
        ask_before_sending(ctx, p.kind, &p.row, &p.values)?;
    }
    let network = value_string(field(account, "network"));
    for p in plans.iter() {
        settled(db_of(ctx)?, place, &p.row, &p.values, ctx.now()).await?;
    }
    let asks: Vec<Ask> = plans.iter().flat_map(|p| Ask::of_level(p.level, &p.row, p.ask.clone(), &network)).collect();
    let Some(seen_before) = ask_clients(ctx, db_of(ctx)?, place, &asks).await? else {
        if plans.iter().any(|p| !at_network_row(&p.row) && p.values.keys().any(|c| c != "ends_at" && c != "notes")) {
            return Err(invalid("endsAt", "Its Ad campaign runs, and the new end waits for a client: change the end and the rest one at a time.").into());
        }
        for p in plans.iter().filter(|p| p.values.contains_key("notes")) {
            change_row(ctx, db_of(ctx)?, place, p.kind, &p.row, &obj(vec![("notes", p.values["notes"].clone())]), false).await?;
        }
        return Ok(Vec::new());
    };
    let at = iso_ms(ctx.now());
    if !there.is_empty() {
        let link = connection(Some(ctx), db_of(ctx)?, nets, account, true).await?;
        let currency = value_string(field(account, "currency"));
        let mut going: Vec<LevelPlan> = there.iter().map(|&i| plans[i].clone()).collect();
        let at_now = at.clone();
        let answer = outside(ctx, again(OutsideAgain::ChecksFirst), move || async move {
            let read = link.network.call("ads", vec![json!(link.token), json!(link.ref_)]).await.map_err(Error::from)?;
            if read["ok"].as_bool() != Some(true) {
                return Ok(json!({ "refusal": read }));
            }
            for p in going.iter_mut() {
                let net = net_of(p, &read);
                decide_level(p, net.as_ref(), &currency, &at_now);
            }
            for p in going.iter_mut() {
                if let Some(refused) = send_level(&link.network, &link.token, &link.ref_, p).await? {
                    return Ok(json!({ "refusal": refused }));
                }
            }
            let plans: Vec<Value> = going
                .iter()
                .map(|p| json!({ "change": p.change, "values": p.values, "conflicts": p.conflicts, "keptBidding": p.kept_bidding }))
                .collect();
            Ok(json!({ "refusal": null, "plans": plans }))
        })
        .await?;
        if !answer["refusal"].is_null() {
            return Err(refused_by(ctx, place, nets, account, &answer["refusal"], "id"));
        }
        for (n, &i) in there.iter().enumerate() {
            let done = &answer["plans"][n];
            let p = &mut plans[i];
            p.change = done["change"].as_object().cloned().unwrap_or_default();
            p.values = done["values"].as_object().cloned().unwrap_or_default();
            p.conflicts = done["conflicts"].as_array().cloned().unwrap_or_default();
            p.kept_bidding = done.get("keptBidding").filter(|b| !b.is_null()).cloned();
        }
        read_whole_next(db_of(ctx)?, place, &id_of(account)).await?;
    }
    let db = db_of(ctx)?;
    let mut out = Vec::new();
    for p in plans.iter() {
        out.push(record_level(ctx, db, place, p, &at).await?);
    }
    changed(ctx, db, place, seen_before).await?;
    Ok(out)
}

pub async fn runs_while_paused(db: &Db, place: &Place, row: &Row, want: &str) -> Result<bool, Error> {
    let seen = &field(row, "synced")["whilePaused"];
    if want != "paused" || seen["was"] != *field(row, "delivery") || !matches!(seen["status"].as_str(), Some("active" | "in-review" | "held")) {
        return Ok(false);
    }
    let pause = db.query("SELECT extract(epoch FROM paused_at)::text AS since FROM sub_accounts WHERE id = $1 AND account_id = $2 AND paused_at IS NOT NULL", &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())]).await?;
    Ok(pause.first().is_some_and(|r| seen["since"].as_str() == Some(r.string("since").as_str())))
}

pub async fn stopped_while_paused(db: &Db, place: &Place, kind: &ObjectKind, row: &Row, want: &str) -> Result<(), Error> {
    if runs_while_paused(db, place, row, want).await? {
        let sql = format!("UPDATE {} SET synced = jsonb_set(synced, '{{whilePaused,status}}', '\"paused\"') WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", kind.table);
        db.query(&sql, &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(id_of(row))]).await?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn set_level_status(ctx: &Ctx, place: &Place, nets: &AdNets, kind: &'static ObjectKind, level: Level, row: &Row, account: &Row, want: &str) -> Result<Row, Error> {
    let link = connection(Some(ctx), db_of(ctx)?, nets, account, true).await?;
    let external_ref = value_string(field(row, "external_ref"));
    let wanted = want.to_owned();
    let answer = outside(ctx, again(OutsideAgain::ChecksFirst), move || async move {
        link.network.call("setStatus", vec![json!(link.token), json!(link.ref_), json!(external_ref), json!(wanted), json!(level.name())]).await.map_err(Error::from)
    })
    .await?;
    let db = db_of(ctx)?;
    if answer["ok"].as_bool() != Some(true) {
        return Err(refused_by(ctx, place, nets, account, &answer, "id"));
    }
    read_whole_next(db, place, &id_of(account)).await?;
    let now = load_row(db, place, kind, &id_of(row), true).await?.unwrap_or_else(|| row.clone());
    if field(&now, "delivery").as_str() == Some(want) {
        stopped_while_paused(db, place, kind, &now, want).await?;
        return Ok(now);
    }
    let (after, _) = change_row(ctx, db, place, kind, &now, &obj(vec![("delivery", json!(want)), ("delivery_reason", Value::Null)]), false).await?;
    Ok(after)
}

pub struct LevelUndo {
    pub kind: &'static ObjectKind,
    pub level: Level,
    pub seams: Seams,
}

#[async_trait]
impl UndoHooks for LevelUndo {
    async fn may_undo(&self, ctx: &Ctx, place: &Place, id: &str) -> Result<(), Error> {
        let db = db_of(ctx)?;
        let row = load_row(db, place, self.kind, id, false).await?;
        let account = match &row {
            Some(row) => load_row(db, place, &AD_ACCOUNT, &value_string(field(row, "ad_account_id")), false).await?,
            None => None,
        };
        if let Some(account) = account {
            hold_ad_agents(ctx, &ad_networks_of(ctx).await?, &account)?;
        }
        Ok(())
    }

    async fn check(&self, db: &Db, place: &Place, id: &str, state: &Value) -> Result<(), Error> {
        let row = load_row(db, place, self.kind, id, false).await?;
        if row.is_some_and(|r| at_network_row(&r)) && !state.is_object() {
            return Err(invalid("id", "It is at its network: pause it there instead of undoing its creation.").into());
        }
        Ok(())
    }

    async fn provider(&self, db: &Db, place: &Place, id: &str, state: &Value, ctx: Option<&Ctx>) -> Result<Option<AfterProvider>, Error> {
        let now = load_row(db, place, self.kind, id, false).await?;
        let (Some(now), Some(was)) = (now, state.as_object()) else { return Ok(None) };
        settled(db, place, &now, was, ctx.map_or(i64::MIN, |c| c.now())).await?;
        if !at_network_row(&now) {
            return Ok(None);
        }
        let Some(account) = load_row(db, place, &AD_ACCOUNT, &value_string(field(&now, "ad_account_id")), false).await? else { return Ok(None) };
        let mut change = Map::new();
        if self.level == Level::Campaign && was.contains_key("bidding") && field(&account, "network").as_str() == Some("google-ads") && !same_stored(&bidding_of(was), &bidding_of(&now)) {
            let earlier = bidding_of(was);
            if earlier["strategy"].as_str() == Some("external") || bidding_of(&now)["strategy"].as_str() == Some("external") {
                return Err(invalid("bidding", "This bidding strategy is managed in Google Ads.").into());
            }
            change.insert("bidding".into(), earlier);
        }
        if self.level == Level::AdSet && was.contains_key("cpc_bid_micros") && cpc_bid_of(was) != cpc_bid_of(&now) {
            change.insert("cpcBidMicros".into(), cpc_bid_of(was).map_or(Value::Null, js_number_value));
        }
        if was.contains_key("name") && !same_stored(&was["name"], field(&now, "name")) {
            change.insert("name".into(), json!(text(&was["name"])));
        }
        if was.get("budget").is_some_and(|b| !b.is_null()) && !same_stored(&was["budget"], field(&now, "budget")) {
            let mut budget = budget_of(Some(&obj(vec![("id", json!(id)), ("version", json!(1)), ("budget", was["budget"].clone())]))).as_object().cloned().unwrap_or_default();
            budget.insert("currency".into(), json!(value_string(field(&account, "currency"))));
            change.insert("budget".into(), Value::Object(budget));
        }
        if self.level == Level::AdSet && was.contains_key("ends_at") && !same_stored(&was["ends_at"], field(&now, "ends_at")) {
            change.insert("endsAt".into(), json!(iso_or_null(&was["ends_at"])));
        }
        may_undo(db, place, &Ask::of_undo(self.level, &now, was, &value_string(field(&account, "network")))).await?;
        let status = switch_back(was, &now);
        if change.is_empty() && status.is_none() {
            return Ok(None);
        }
        let nets = ad_networks_in(&self.seams).await?;
        let link = connection(None, db, &nets, &account, false).await?;
        let external_ref = value_string(field(&now, "external_ref"));
        let level = self.level;
        Ok(Some(Box::new(move || Box::pin(async move { send_level_back(&link.network, &link.token, &link.ref_, &external_ref, level, change, status).await }))))
    }

    fn has_provider(&self) -> bool {
        true
    }
}

pub fn switch_back(was: &Row, now: &Row) -> Option<String> {
    let switch = |row: &Row| field(row, "delivery").as_str().map(|d| if d == "held" { "active" } else { d }.to_owned());
    switch(was).filter(|b| matches!(b.as_str(), "active" | "paused") && Some(b) != switch(now).as_ref())
}

async fn send_level_back(network: &Net, token: &str, ref_: &str, external_ref: &str, level: Level, change: Map<String, Value>, status: Option<String>) -> Result<(), Error> {
    if !change.is_empty() {
        let answer = network.call("update", vec![json!(token), json!(ref_), json!(external_ref), Value::Object(change), json!(level.name())]).await.map_err(Error::from)?;
        if answer["ok"].as_bool() != Some(true) {
            return Err(invalid("id", format!("{} refused to take the earlier version back: {}", network.label(), value_string(&answer["reason"]))).into());
        }
    }
    if let Some(status) = status {
        let answer = network.call("setStatus", vec![json!(token), json!(ref_), json!(external_ref), json!(status), json!(level.name())]).await.map_err(Error::from)?;
        if answer["ok"].as_bool() != Some(true) {
            let verb = if status == "active" { "resume" } else { "pause" };
            return Err(invalid("id", format!("{} refused to {verb} it again: {}", network.label(), value_string(&answer["reason"]))).into());
        }
    }
    Ok(())
}

pub fn level_undo(kind: &'static ObjectKind, level: Level, seams: Seams) -> crate::objects::ObjectUndo {
    crate::objects::undo_target_with(kind, Arc::new(LevelUndo { kind, level, seams }))
}

fn includes(list: &Value, item: &str) -> bool {
    list.as_array().is_some_and(|a| a.iter().any(|v| v.as_str() == Some(item)))
}

fn check_targeting(network: Option<&Net>, targeting: &Value) -> Result<(), Error> {
    let takes = network.map(|n| n.fact("rules")["targeting"].clone()).unwrap_or(Value::Null);
    let label = network.map_or_else(|| "This network".to_owned(), Net::label);
    let parts = [("countries", "countries"), ("ageMin", "age"), ("ageMax", "age"), ("keywords", "keywords"), ("places", "places"), ("genders", "genders"), ("languages", "languages"), ("interests", "interests")];
    for (key, part) in parts {
        if targeting.get(key).is_some() && !includes(&takes, part) {
            return Err(invalid(format!("targeting.{key}"), format!("{label} takes no {part} here.")).into());
        }
    }
    if let (Some(min), Some(max)) = (targeting.get("ageMin"), targeting.get("ageMax"))
        && number(min) > number(max)
    {
        return Err(invalid("targeting.ageMax", "The oldest age is below the youngest.").into());
    }
    Ok(())
}

pub async fn audience_of_account(db: &Db, place: &Place, audience_id: &str, ad_account_id: &str) -> Result<(), Error> {
    let found = db
        .query(
            "SELECT id FROM ad_audiences WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND ad_account_id = $4 AND deleted_at IS NULL",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(audience_id), Param::from(ad_account_id)],
        )
        .await?;
    if found.is_empty() {
        return Err(ToolError::new(ErrorCode::NotFound, "Not found.").with_field("audienceId", "Not found.").into());
    }
    Ok(())
}

pub fn unique_values(list: &[Value]) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for v in list {
        if !out.contains(v) {
            out.push(v.clone());
        }
    }
    out
}

fn once(list: &[Value]) -> Vec<Value> {
    let mut out: Vec<(Value, Value)> = Vec::new();
    for r in list {
        match out.iter_mut().find(|(k, _)| *k == r["ref"]) {
            Some(slot) => slot.1 = r.clone(),
            None => out.push((r["ref"].clone(), r.clone())),
        }
    }
    out.into_iter().map(|(_, v)| v).collect()
}

fn clean_targeting(t: Option<&Value>) -> Value {
    let mut out = Map::new();
    let Some(t) = t.filter(|t| t.is_object()) else { return Value::Object(out) };
    if let Some(countries) = t.get("countries").and_then(Value::as_array) {
        out.insert("countries".into(), Value::Array(unique_values(countries)));
    }
    if let Some(keywords) = t.get("keywords").and_then(Value::as_array) {
        out.insert("keywords".into(), Value::Array(keyword_criteria(keywords).iter().map(stored_keyword).collect()));
    }
    for key in ["ageMin", "ageMax"] {
        if let Some(v) = t.get(key) {
            out.insert(key.into(), v.clone());
        }
    }
    if let Some(genders) = t.get("genders").and_then(Value::as_array) {
        out.insert("genders".into(), Value::Array(unique_values(genders)));
    }
    if let Some(places) = t.get("places").and_then(Value::as_array) {
        let places: Vec<Value> = once(places)
            .iter()
            .map(|p| {
                let mut place = Map::new();
                place.insert("ref".into(), p["ref"].clone());
                place.insert("name".into(), p["name"].clone());
                if let Some(kind) = p.get("kind") {
                    place.insert("kind".into(), kind.clone());
                }
                if p.get("exclude").and_then(Value::as_bool) == Some(true) {
                    place.insert("exclude".into(), json!(true));
                }
                Value::Object(place)
            })
            .collect();
        out.insert("places".into(), Value::Array(places));
    }
    for key in ["languages", "interests"] {
        if let Some(list) = t.get(key).and_then(Value::as_array) {
            out.insert(key.into(), Value::Array(once(list).iter().map(|l| json!({ "ref": l["ref"], "name": l["name"] })).collect()));
        }
    }
    Value::Object(out)
}

fn copy_name(name: &str, given: Option<&str>) -> String {
    match given {
        Some(g) => g.to_owned(),
        None => js_slice(&format!("{name} (copy)"), 0, Some(200)),
    }
}

pub async fn copy_ad(ctx: &Ctx, db: &Db, place: &Place, from: &Row, set: &Row, name: &str) -> Result<(Row, Row), Error> {
    let id = madops_base::ids::new_id();
    let c = ad_content_of(from);
    let scheduled = if field(set, "starts_at").is_null() { field(from, "scheduled_at").clone() } else { field(set, "starts_at").clone() };
    let campaign = insert_row(
        db,
        place,
        &CAMPAIGN,
        &obj(vec![
            ("id", json!(id)),
            ("type", json!("ad")),
            ("name", json!(name)),
            ("status", json!("draft")),
            ("scheduled_at", scheduled),
            ("ends_at", field(set, "ends_at").clone()),
            ("content", json!({ "adAccountId": value_string(field(set, "ad_account_id")), "creatives": c["creatives"], "leadForm": c["leadForm"] })),
            ("tags", if field(from, "tags").is_array() { field(from, "tags").clone() } else { json!([]) }),
            ("notes", json!(text(field(from, "notes")))),
            ("created_by", json!(principal_of(ctx))),
        ]),
    )
    .await?;
    log_change(ctx, &CAMPAIGN, None, &campaign);
    let ad = insert_row(db, place, &AD, &obj(vec![("id", json!(id)), ("ad_account_id", field(set, "ad_account_id").clone()), ("ad_set_id", json!(id_of(set))), ("delivery", json!("draft"))])).await?;
    log_change(ctx, &AD, None, &ad);
    Ok((campaign, ad))
}

fn or_null(row: &Row, key: &str) -> Value {
    field(row, key).clone()
}

async fn copy_set(ctx: &Ctx, db: &Db, place: &Place, from: &Row, into: &Row, name: &str) -> Result<Row, Error> {
    let set = insert_ad_set(
        ctx,
        db,
        place,
        into,
        NewSet {
            name: name.to_owned(),
            audience_id: str_or_null(field(from, "audience_id")),
            page_ref: str_or_null(field(from, "page_ref")),
            starts_at: json!(iso_or_null(field(from, "starts_at"))),
            ends_at: json!(iso_or_null(field(from, "ends_at"))),
            targeting: targeting_of(Some(from)),
            extra: obj(vec![
                ("budget", if field(into, "budget_at").as_str() == Some("ad-set") { or_null(from, "budget") } else { Value::Null }),
                ("cpc_bid_micros", or_null(from, "cpc_bid_micros")),
                ("audience_left_out", or_null(from, "audience_left_out")),
                ("instagram_ref", or_null(from, "instagram_ref")),
                ("conversion_location", or_null(from, "conversion_location")),
                ("placements", if field(from, "placements").is_array() { field(from, "placements").clone() } else { Value::Null }),
            ]),
        },
    )
    .await?;
    let ads = rows_of(
        &db.query(
            "SELECT c.* FROM campaigns c JOIN ads a ON a.sub_account_id = c.sub_account_id AND a.account_id = c.account_id AND a.id = c.id
      WHERE a.sub_account_id = $1 AND a.account_id = $2 AND a.ad_set_id = $3 AND c.deleted_at IS NULL ORDER BY c.created_at, c.id",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(id_of(from))],
        )
        .await?,
    );
    for ad in &ads {
        copy_ad(ctx, db, place, ad, &set, &text(field(ad, "name"))).await?;
    }
    Ok(set)
}

fn check_set_settings(network: Option<&Net>, campaign: &Row, input: &Value, creating: bool) -> Result<Row, Error> {
    let mut out = Map::new();
    let holds = field(campaign, "budget_at").as_str() == Some("ad-set");
    let label = network.map_or_else(|| "The network".to_owned(), Net::label);
    let rules = network.map(|n| n.fact("rules").clone()).unwrap_or(Value::Null);
    match input.get("budget").filter(|b| !b.is_null()) {
        Some(budget) => {
            if !holds {
                return Err(invalid("budget", "Its Ad campaign holds the budget: change it with ad-campaigns.update, or keep the budget on its Ad sets there (budgetAt ad-set).").into());
            }
            let least = number(&rules["minDailyBudgetMicros"]);
            if network.is_some() && budget["kind"].as_str() == Some("daily") && number(&budget["amountMicros"]) < least {
                return Err(invalid("budget.amountMicros", format!("The daily budget is below {label}'s least of {}.", js_number(least / 1_000_000.0))).into());
            }
            out.insert("budget".into(), json!({ "kind": budget["kind"], "amountMicros": budget["amountMicros"] }));
        }
        None if holds && creating => return Err(invalid("budget", "Its Ad campaign keeps the budget on its Ad sets: give this one its budget.").into()),
        None => {}
    }
    if let Some(instagram) = input.get("instagramRef") {
        if !instagram.is_null() && rules["instagram"].as_bool() != Some(true) {
            return Err(invalid("instagramRef", format!("{label} runs no Instagram account.")).into());
        }
        out.insert("instagram_ref".into(), instagram.clone());
    }
    if let Some(location) = input.get("conversionLocation") {
        let takes: Vec<String> = rules["conversionLocations"].as_array().map(|a| a.iter().map(value_string).collect()).unwrap_or_default();
        if let Some(l) = location.as_str()
            && !takes.iter().any(|t| t == l)
        {
            return Err(invalid("conversionLocation", if takes.is_empty() { format!("{label} asks for no conversion location.") } else { format!("{label} takes {}.", takes.join(", ")) }).into());
        }
        out.insert("conversion_location".into(), location.clone());
    }
    if let Some(given) = input.get("placements") {
        let takes: Vec<String> = rules["placementChoices"].as_array().map(|a| a.iter().map(value_string).collect()).unwrap_or_default();
        let placements = given.as_array().map(|a| unique_values(a));
        if let Some(list) = &placements
            && let Some(unknown) = list.iter().position(|p| !takes.iter().any(|t| Some(t.as_str()) == p.as_str()))
        {
            return Err(invalid(
                format!("placements.{unknown}"),
                if takes.is_empty() { format!("{label} picks placements itself.") } else { format!("{label} takes the placements {}.", takes.join(", ")) },
            )
            .into());
        }
        if placements.as_ref().is_some_and(Vec::is_empty) {
            return Err(invalid("placements", "Pick at least one placement, or none for the automatic ones (null).").into());
        }
        out.insert("placements".into(), placements.map_or(Value::Null, Value::Array));
    }
    Ok(out)
}

async fn campaign_out(db: &Db, place: &Place, row: &Row, account: Option<&Row>, period: &Period) -> Result<Value, Error> {
    let id = id_of(row);
    let mut row = row.clone();
    stand(db, place, Level::Campaign, std::slice::from_mut(&mut row)).await?;
    let held = counts(db, place, Level::Campaign, std::slice::from_ref(&id)).await?.get(&id).copied().unwrap_or((0, 0));
    let figures = figures_by(db, place, Level::Campaign, std::slice::from_ref(&id), period).await?.remove(&id).unwrap_or_else(|| figures_of(None));
    Ok(ad_campaign_out(&row, account, held, figures))
}

async fn set_out(db: &Db, place: &Place, row: &Row, account: Option<&Row>, period: &Period) -> Result<Value, Error> {
    let id = id_of(row);
    let mut row = row.clone();
    stand(db, place, Level::AdSet, std::slice::from_mut(&mut row)).await?;
    let held = counts(db, place, Level::AdSet, std::slice::from_ref(&id)).await?.get(&id).map_or(0, |c| c.1);
    let figures = figures_by(db, place, Level::AdSet, std::slice::from_ref(&id), period).await?.remove(&id).unwrap_or_else(|| figures_of(None));
    Ok(ad_set_out(&row, account, held, figures))
}

fn check_campaign(network: Option<&Net>, objective: Option<&str>, budget_at: Option<&str>, budget: Option<&Value>, categories: Option<&Value>) -> Result<(), Error> {
    let Some(network) = network else { return Ok(()) };
    let rules = network.fact("rules");
    let label = network.label();
    let joined = |v: &Value| v.as_array().map(|a| a.iter().map(value_string).collect::<Vec<_>>().join(", ")).unwrap_or_default();
    if let Some(objective) = objective
        && !includes(&rules["objectives"], objective)
    {
        return Err(invalid("objective", format!("{label} takes the objectives {}.", joined(&rules["objectives"]))).into());
    }
    if let Some(at) = budget_at {
        let levels = if rules["budgetLevels"].is_array() { rules["budgetLevels"].clone() } else { json!(["campaign"]) };
        if !includes(&levels, at) {
            return Err(invalid("budgetAt", format!("{label} keeps the budget on the Ad campaign only.")).into());
        }
    }
    if let Some(budget) = budget.filter(|b| !b.is_null())
        && budget["kind"].as_str() == Some("daily")
        && number(&budget["amountMicros"]) < number(&rules["minDailyBudgetMicros"])
    {
        return Err(invalid("budget.amountMicros", format!("The daily budget is below {label}'s least of {}.", js_number(number(&rules["minDailyBudgetMicros"]) / 1_000_000.0))).into());
    }
    let special = if rules["specialAdCategories"].is_array() { rules["specialAdCategories"].clone() } else { json!([]) };
    let given = categories.and_then(Value::as_array).cloned().unwrap_or_default();
    if let Some(unknown) = given.iter().position(|c| !includes(&special, &value_string(c))) {
        let message = if special.as_array().is_none_or(Vec::is_empty) { format!("{label} takes no special ad categories.") } else { format!("{label} takes the categories {}.", joined(&special)) };
        return Err(invalid(format!("specialAdCategories.{unknown}"), message).into());
    }
    Ok(())
}

fn exclusions(network: Option<&Net>, keywords: &[Value]) -> Result<Value, Error> {
    if !keywords.is_empty() && !network.is_some_and(|n| includes(&n.fact("rules")["targeting"], "keywords")) {
        return Err(invalid("negativeKeywords", "This network takes no campaign keyword exclusions.").into());
    }
    Ok(Value::Array(keyword_criteria(keywords).iter().map(|k| json!({ "text": k["text"], "matchType": k["matchType"] })).collect()))
}

fn list_of(input: &Value, key: &str) -> Vec<Value> {
    input.get(key).and_then(Value::as_array).cloned().unwrap_or_default()
}

async fn ad_campaigns_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let account = ad_account_here(&ctx, db, &place, &nets, &text(&input["adAccountId"]), false).await?;
    let network = nets.get(&value_string(field(&account, "network")));
    let budget_at = input.get("budgetAt").and_then(Value::as_str).unwrap_or("campaign");
    check_campaign(network, Some(&text(&input["objective"])), Some(budget_at), Some(input.get("budget").unwrap_or(&Value::Null)), Some(&json!(list_of(&input, "specialAdCategories"))))?;
    if budget_at == "campaign" && input.get("budget").is_none() {
        return Err(invalid("budget", "Give the Ad campaign its budget, or keep the budget on its Ad sets (budgetAt ad-set).").into());
    }
    if budget_at == "ad-set" && input.get("budget").is_some() {
        return Err(invalid("budget", "With budgetAt ad-set each Ad set holds the budget: give it with ad-sets.create.").into());
    }
    if input.get("shareBudget").and_then(Value::as_bool) == Some(true) && budget_at != "ad-set" {
        return Err(invalid("shareBudget", "Sharing is between Ad sets, which hold the budget only with budgetAt ad-set.").into());
    }
    let bidding = if field(&account, "network").as_str() == Some("google-ads") { input.get("bidding").cloned().unwrap_or(Value::Null) } else { Value::Null };
    let row = insert_ad_campaign(
        &ctx,
        db,
        &place,
        NewCampaign {
            ad_account_id: id_of(&account),
            name: text(&input["name"]),
            objective: text(&input["objective"]),
            budget: input.get("budget").cloned().unwrap_or(Value::Null),
            notes: input.get("notes").and_then(Value::as_str).map(str::to_owned),
            extra: obj(vec![
                ("bidding", bidding),
                ("negative_keywords", exclusions(network, &list_of(&input, "negativeKeywords"))?),
                ("budget_at", json!(budget_at)),
                ("share_budget", json!(input.get("shareBudget").and_then(Value::as_bool) == Some(true))),
                ("special_ad_categories", Value::Array(unique_values(&list_of(&input, "specialAdCategories")))),
            ]),
        },
    )
    .await?;
    campaign_out(db, &place, &row, Some(&account), &Period::default()).await
}

async fn ad_campaigns_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let (row, account) = ad_campaign_here(&ctx, db_of(&ctx)?, &place, &nets, &text(&input["id"]), true).await?;
    let network = nets.get(&value_string(field(&account, "network")));
    check_campaign(network, input.get("objective").and_then(Value::as_str), input.get("budgetAt").and_then(Value::as_str), input.get("budget"), input.get("specialAdCategories"))?;
    let budget_at = input.get("budgetAt").and_then(Value::as_str).map_or_else(|| if field(&row, "budget_at").as_str() == Some("ad-set") { "ad-set".to_owned() } else { "campaign".to_owned() }, str::to_owned);
    if input.get("budget").is_some() && budget_at == "ad-set" {
        return Err(invalid("budget", "Its Ad sets hold the budget: change it with ad-sets.update.").into());
    }
    if input.get("budgetAt").and_then(Value::as_str) == Some("campaign") && field(&row, "budget_at").as_str() == Some("ad-set") && input.get("budget").is_none() {
        return Err(invalid("budget", "Keeping the budget on the Ad campaign needs its budget.").into());
    }
    let before = budget_of(Some(&row));
    if let Some(budget) = input.get("budget")
        && at_network_row(&row)
        && number(&budget["amountMicros"]) > number(&before["amountMicros"])
    {
        let per = if budget["kind"].as_str() == Some("daily") { "day" } else { "run" };
        ask_person_to_spend(
            &ctx,
            format!(
                "Raising the Ad campaign \"{}\" from {} to {} {} a {per} needs a person's approval.",
                text(field(&row, "name")),
                money_text(number(&before["amountMicros"])),
                money_text(number(&budget["amountMicros"])),
                value_string(field(&account, "currency"))
            ),
        )?;
    }
    let mut local = Map::new();
    if input.get("negativeKeywords").is_some() {
        local.insert("negative_keywords".into(), exclusions(network, &list_of(&input, "negativeKeywords"))?);
    }
    if let Some(v) = input.get("objective") {
        local.insert("objective".into(), v.clone());
    }
    if let Some(v) = input.get("notes") {
        local.insert("notes".into(), v.clone());
    }
    if let Some(v) = input.get("budgetAt") {
        local.insert("budget_at".into(), v.clone());
    }
    if input.get("budgetAt").and_then(Value::as_str) == Some("ad-set") {
        local.insert("budget".into(), Value::Null);
    }
    if let Some(v) = input.get("shareBudget") {
        local.insert("share_budget".into(), v.clone());
    }
    if input.get("specialAdCategories").is_some() {
        local.insert("special_ad_categories".into(), Value::Array(unique_values(&list_of(&input, "specialAdCategories"))));
    }
    let mut ask = Map::new();
    if let Some(v) = input.get("name") {
        ask.insert("name".into(), v.clone());
    }
    if let Some(v) = input.get("budget") {
        ask.insert("budget".into(), v.clone());
    }
    if field(&account, "network").as_str() == Some("google-ads")
        && let Some(v) = input.get("bidding")
    {
        if bidding_of(&row)["strategy"].as_str() == Some("external") {
            return Err(invalid("bidding", "This bidding strategy is managed in Google Ads.").into());
        }
        ask.insert("bidding".into(), v.clone());
    }
    let mut plans = vec![plan_level(&AD_CAMPAIGN, Level::Campaign, &row, ask, local)];
    let mut after = change_levels(&ctx, &place, &nets, &account, &mut plans).await?;
    let db = db_of(&ctx)?;
    let now = match load_row(db, &place, &AD_CAMPAIGN, &id_of(&row), false).await? {
        Some(r) => r,
        None => after.pop().unwrap_or(row.clone()),
    };
    let out = campaign_out(db, &place, &now, Some(&account), &Period::default()).await?;
    Ok(if ctx.activity.recorded() || !plans[0].conflicts.is_empty() { out } else { kept(&ctx, out) })
}

async fn ad_campaigns_pause(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let (row, account) = ad_campaign_here(&ctx, db_of(&ctx)?, &place, &nets, &text(&input["id"]), true).await?;
    let want = if input.get("paused").and_then(Value::as_bool) == Some(false) { "active" } else { "paused" };
    if field(&row, "delivery").as_str() == Some(want) && !runs_while_paused(db_of(&ctx)?, &place, &row, want).await? {
        return Ok(kept(&ctx, campaign_out(db_of(&ctx)?, &place, &row, Some(&account), &Period::default()).await?));
    }
    if !at_network_row(&row) {
        return Err(invalid("id", format!("Only an Ad campaign at its network can be {}; this one is {}.", if want == "paused" { "paused" } else { "resumed" }, value_string(field(&row, "delivery")))).into());
    }
    if want == "active" {
        ask_person_to_spend(&ctx, format!("Resuming the Ad campaign \"{}\" spends its budget again; it needs a person's approval.", text(field(&row, "name"))))?;
    }
    let after = set_level_status(&ctx, &place, &nets, &AD_CAMPAIGN, Level::Campaign, &row, &account, want).await?;
    ctx.activity.event(BusinessEventInput::new(
        if want == "paused" { "marketing.ad-campaign.paused" } else { "marketing.ad-campaign.resumed" },
        obj(vec![("adCampaignId", json!(id_of(&row))), ("adAccountId", json!(id_of(&account)))]),
    ));
    let out = campaign_out(db_of(&ctx)?, &place, &after, Some(&account), &Period::default()).await?;
    Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
}

fn accounts_by_id(found: &[Row]) -> HashMap<String, Row> {
    found.iter().map(|a| (id_of(a), a.clone())).collect()
}

async fn all_accounts(db: &Db, place: &Place) -> Result<HashMap<String, Row>, Error> {
    Ok(accounts_by_id(&rows_of(
        &db.query("SELECT * FROM ad_accounts WHERE sub_account_id = $1 AND account_id = $2", &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())]).await?,
    )))
}

fn shown_of(ctx: &Ctx, nets: &AdNets, found: Vec<Row>, accounts: &HashMap<String, Row>) -> (Vec<Row>, Vec<String>) {
    let mut closed: Vec<String> = Vec::new();
    let shown = found
        .into_iter()
        .filter(|r| {
            let account = accounts.get(&value_string(field(r, "ad_account_id")));
            if let Some(account) = account
                && closed_to_caller(ctx, nets, account)
            {
                let name = value_string(field(account, "network"));
                let label = nets.get(&name).map_or(name, Net::label);
                if !closed.contains(&label) {
                    closed.push(label);
                }
                return false;
            }
            account.is_some()
        })
        .collect();
    (shown, closed)
}

async fn ad_campaigns_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    if let Some(id) = input.get("adAccountId").and_then(Value::as_str) {
        ad_account_here(&ctx, db, &place, &nets, id, false).await?;
    }
    let page = Page::of(&input, 50);
    let mut found = rows_of(
        &db.query(
            &format!("SELECT c.* FROM ad_campaigns c JOIN ad_accounts a ON a.id = c.ad_account_id AND a.sub_account_id = c.sub_account_id AND a.account_id = c.account_id
          WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.deleted_at IS NULL AND ($3::uuid IS NULL OR c.ad_account_id = $3) AND {}
            AND ($6::text[] IS NULL OR a.network = ANY($6)) AND ($7::boolean IS NULL OR c.outside = $7) AND ($8::text IS NULL OR strpos(lower(c.name), lower($8)) > 0)
          ORDER BY c.created_at DESC, c.id DESC LIMIT $5 OFFSET $9", standing_is(Level::Campaign, "c.id", "$4")),
            &[
                Param::from(place.sub_account_id.as_str()),
                Param::from(place.account_id.as_str()),
                Param::from_value(input.get("adAccountId").unwrap_or(&Value::Null)),
                Param::from_value(input.get("delivery").unwrap_or(&Value::Null)),
                Param::from(page.limit + 1),
                Param::from_value(input.get("networks").unwrap_or(&Value::Null)),
                Param::from_value(input.get("outside").unwrap_or(&Value::Null)),
                Param::from_value(input.get("q").unwrap_or(&Value::Null)),
                Param::from(page.offset),
            ],
        )
        .await?,
    );
    let cursor = page.cursor_after(&mut found);
    let accounts = all_accounts(db, &place).await?;
    let (mut shown, closed) = shown_of(&ctx, &nets, found, &accounts);
    stand(db, &place, Level::Campaign, &mut shown).await?;
    let ids: Vec<String> = shown.iter().map(id_of).collect();
    let period = Period::of(&input);
    let mut figures = figures_by(db, &place, Level::Campaign, &ids, &period).await?;
    let held = counts(db, &place, Level::Campaign, &ids).await?;
    let out: Vec<Value> = shown
        .iter()
        .map(|r| {
            let id = id_of(r);
            ad_campaign_out(r, accounts.get(&value_string(field(r, "ad_account_id"))), held.get(&id).copied().unwrap_or((0, 0)), figures.remove(&id).unwrap_or_else(|| figures_of(None)))
        })
        .collect();
    Ok(json!({ "adCampaigns": out, "closedNetworks": closed, "cursor": cursor }))
}

async fn ad_campaigns_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let (row, account) = ad_campaign_here(&ctx, db, &place, &nets, &text(&input["id"]), false).await?;
    let period = Period::of(&input);
    let mut out = campaign_out(db, &place, &row, Some(&account), &period).await?;
    out["days"] = Value::Array(days_of(db, &place, Level::Campaign, &id_of(&row), &period).await?);
    Ok(out)
}

async fn ad_campaigns_duplicate(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let (row, account) = ad_campaign_here(&ctx, db, &place, &nets, &text(&input["id"]), false).await?;
    let bidding = bidding_of(&row);
    let copy = insert_ad_campaign(
        &ctx,
        db,
        &place,
        NewCampaign {
            ad_account_id: id_of(&account),
            name: copy_name(&text(field(&row, "name")), input.get("name").and_then(Value::as_str)),
            objective: text(field(&row, "objective")),
            budget: if field(&row, "budget").is_null() { Value::Null } else { budget_of(Some(&row)) },
            notes: Some(text(field(&row, "notes"))),
            extra: obj(vec![
                ("bidding", if bidding["strategy"].as_str() == Some("external") { Value::Null } else { field(&row, "bidding").clone() }),
                ("negative_keywords", campaign_keywords(&row)),
                ("budget_at", json!(if field(&row, "budget_at").as_str() == Some("ad-set") { "ad-set" } else { "campaign" })),
                ("share_budget", json!(field(&row, "share_budget").as_bool() == Some(true))),
                ("special_ad_categories", if field(&row, "special_ad_categories").is_array() { field(&row, "special_ad_categories").clone() } else { json!([]) }),
            ]),
        },
    )
    .await?;
    let sets = rows_of(
        &db.query(
            "SELECT * FROM ad_sets WHERE sub_account_id = $1 AND account_id = $2 AND ad_campaign_id = $3 AND deleted_at IS NULL ORDER BY created_at, id",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(id_of(&row))],
        )
        .await?,
    );
    for set in &sets {
        copy_set(&ctx, db, &place, set, &copy, &text(field(set, "name"))).await?;
    }
    campaign_out(db, &place, &copy, Some(&account), &Period::default()).await
}

async fn ad_sets_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let (campaign, account) = ad_campaign_here(&ctx, db, &place, &nets, &text(&input["adCampaignId"]), false).await?;
    if let Some(audience) = input.get("audienceId").and_then(Value::as_str) {
        audience_of_account(db, &place, audience, &id_of(&account)).await?;
    }
    let network = nets.get(&value_string(field(&account, "network")));
    let targeting = clean_targeting(input.get("targeting"));
    check_targeting(network, &targeting)?;
    let mut settings = check_set_settings(network, &campaign, &input, true)?;
    if field(&account, "network").as_str() == Some("google-ads")
        && let Some(bid) = input.get("cpcBidMicros").filter(|b| !b.is_null())
    {
        settings.insert("cpc_bid_micros".into(), json!(value_string(bid)));
    }
    let starts = text(&input["startsAt"]);
    if let Some(ends) = input.get("endsAt").and_then(Value::as_str)
        && date_parse(ends).zip(date_parse(&starts)).is_some_and(|(e, s)| e <= s)
    {
        return Err(invalid("endsAt", "It ends before it starts.").into());
    }
    let row = insert_ad_set(
        &ctx,
        db,
        &place,
        &campaign,
        NewSet {
            name: text(&input["name"]),
            audience_id: input.get("audienceId").cloned().unwrap_or(Value::Null),
            page_ref: input.get("pageRef").cloned().unwrap_or(Value::Null),
            starts_at: json!(starts),
            ends_at: input.get("endsAt").cloned().unwrap_or(Value::Null),
            targeting,
            extra: settings,
        },
    )
    .await?;
    set_out(db, &place, &row, Some(&account), &Period::default()).await
}

async fn ad_sets_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let db = db_of(&ctx)?;
    let nets = ad_networks_of(&ctx).await?;
    let (row, campaign, account) = ad_set_here(&ctx, db, &place, &nets, &text(&input["id"]), true).await?;
    if let Some(audience) = input.get("audienceId").and_then(Value::as_str) {
        audience_of_account(db, &place, audience, &id_of(&account)).await?;
    }
    let network = nets.get(&value_string(field(&account, "network")));
    let mut local = check_set_settings(network, &campaign, &input, false)?;
    let budget = local.remove("budget");
    if let Some(budget) = &budget
        && at_network_row(&row)
        && number(&budget["amountMicros"]) > number(&budget_of(Some(&row))["amountMicros"])
    {
        let per = if budget["kind"].as_str() == Some("daily") { "day" } else { "run" };
        ask_person_to_spend(
            &ctx,
            format!(
                "Raising the Ad set \"{}\" from {} to {} {} a {per} needs a person's approval.",
                text(field(&row, "name")),
                money_text(number(&budget_of(Some(&row))["amountMicros"])),
                money_text(number(&budget["amountMicros"])),
                value_string(field(&account, "currency"))
            ),
        )?;
    }
    if let Some(v) = input.get("startsAt") {
        local.insert("starts_at".into(), v.clone());
    }
    if let Some(v) = input.get("audienceId") {
        local.insert("audience_id".into(), v.clone());
        local.insert("audience_left_out".into(), Value::Null);
    }
    if let Some(v) = input.get("pageRef") {
        local.insert("page_ref".into(), v.clone());
    }
    if input.get("targeting").is_some() {
        let targeting = clean_targeting(input.get("targeting"));
        check_targeting(network, &targeting)?;
        local.insert("targeting".into(), targeting);
    }
    let starts = input.get("startsAt").and_then(Value::as_str).map(str::to_owned).or_else(|| iso_or_null(field(&row, "starts_at")));
    let ends = match input.get("endsAt") {
        None => iso_or_null(field(&row, "ends_at")),
        Some(v) => v.as_str().map(str::to_owned),
    };
    if let (Some(s), Some(e)) = (&starts, &ends)
        && date_parse(e).zip(date_parse(s)).is_some_and(|(e, s)| e <= s)
    {
        return Err(invalid("endsAt", "It ends before it starts.").into());
    }
    let mut ask = Map::new();
    if let Some(v) = input.get("name") {
        ask.insert("name".into(), v.clone());
    }
    if let Some(v) = input.get("endsAt") {
        ask.insert("endsAt".into(), v.clone());
    }
    if let Some(budget) = budget {
        ask.insert("budget".into(), budget);
    }
    if field(&account, "network").as_str() == Some("google-ads")
        && let Some(v) = input.get("cpcBidMicros")
    {
        ask.insert("cpcBidMicros".into(), v.clone());
    }
    let mut plans = vec![plan_level(&AD_SET, Level::AdSet, &row, ask, local)];
    let mut after = change_levels(&ctx, &place, &nets, &account, &mut plans).await?;
    let now_db = db_of(&ctx)?;
    let now = match load_row(now_db, &place, &AD_SET, &id_of(&row), false).await? {
        Some(r) => r,
        None => after.pop().unwrap_or(row.clone()),
    };
    let out = set_out(now_db, &place, &now, Some(&account), &Period::default()).await?;
    Ok(if ctx.activity.recorded() || !plans[0].conflicts.is_empty() { out } else { kept(&ctx, out) })
}

async fn ad_sets_pause(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let (row, _campaign, account) = ad_set_here(&ctx, db_of(&ctx)?, &place, &nets, &text(&input["id"]), true).await?;
    let want = if input.get("paused").and_then(Value::as_bool) == Some(false) { "active" } else { "paused" };
    if field(&row, "delivery").as_str() == Some(want) && !runs_while_paused(db_of(&ctx)?, &place, &row, want).await? {
        return Ok(kept(&ctx, set_out(db_of(&ctx)?, &place, &row, Some(&account), &Period::default()).await?));
    }
    if !at_network_row(&row) {
        return Err(invalid("id", format!("Only an Ad set at its network can be {}; this one is {}.", if want == "paused" { "paused" } else { "resumed" }, value_string(field(&row, "delivery")))).into());
    }
    if want == "active" {
        ask_person_to_spend(&ctx, format!("Resuming the Ad set \"{}\" spends its Ad campaign's budget again; it needs a person's approval.", text(field(&row, "name"))))?;
    }
    let after = set_level_status(&ctx, &place, &nets, &AD_SET, Level::AdSet, &row, &account, want).await?;
    ctx.activity.event(BusinessEventInput::new(
        if want == "paused" { "marketing.ad-set.paused" } else { "marketing.ad-set.resumed" },
        obj(vec![("adSetId", json!(id_of(&row))), ("adAccountId", json!(id_of(&account)))]),
    ));
    let out = set_out(db_of(&ctx)?, &place, &after, Some(&account), &Period::default()).await?;
    Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
}

async fn ad_sets_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    if let Some(id) = input.get("adCampaignId").and_then(Value::as_str) {
        ad_campaign_here(&ctx, db, &place, &nets, id, false).await?;
    }
    if let Some(id) = input.get("adAccountId").and_then(Value::as_str) {
        ad_account_here(&ctx, db, &place, &nets, id, false).await?;
    }
    let page = Page::of(&input, 50);
    let mut found = rows_of(
        &db.query(
            &format!("SELECT * FROM ad_sets WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND ($3::uuid IS NULL OR ad_campaign_id = $3) AND ($4::uuid IS NULL OR ad_account_id = $4) AND {} AND ($8::text IS NULL OR strpos(lower(name), lower($8)) > 0) ORDER BY created_at DESC, id DESC LIMIT $6 OFFSET $7", standing_is(Level::AdSet, "id", "$5")),
            &[
                Param::from(place.sub_account_id.as_str()),
                Param::from(place.account_id.as_str()),
                Param::from_value(input.get("adCampaignId").unwrap_or(&Value::Null)),
                Param::from_value(input.get("adAccountId").unwrap_or(&Value::Null)),
                Param::from_value(input.get("delivery").unwrap_or(&Value::Null)),
                Param::from(page.limit + 1),
                Param::from(page.offset),
                Param::from_value(input.get("query").unwrap_or(&Value::Null)),
            ],
        )
        .await?,
    );
    let cursor = page.cursor_after(&mut found);
    let accounts = all_accounts(db, &place).await?;
    let (mut shown, closed) = shown_of(&ctx, &nets, found, &accounts);
    stand(db, &place, Level::AdSet, &mut shown).await?;
    let ids: Vec<String> = shown.iter().map(id_of).collect();
    let mut figures = figures_by(db, &place, Level::AdSet, &ids, &Period::of(&input)).await?;
    let held = counts(db, &place, Level::AdSet, &ids).await?;
    let out: Vec<Value> = shown
        .iter()
        .map(|r| {
            let id = id_of(r);
            ad_set_out(r, accounts.get(&value_string(field(r, "ad_account_id"))), held.get(&id).map_or(0, |c| c.1), figures.remove(&id).unwrap_or_else(|| figures_of(None)))
        })
        .collect();
    Ok(json!({ "adSets": out, "closedNetworks": closed, "cursor": cursor }))
}

async fn ad_sets_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let (row, _campaign, account) = ad_set_here(&ctx, db, &place, &nets, &text(&input["id"]), false).await?;
    let period = Period::of(&input);
    let mut out = set_out(db, &place, &row, Some(&account), &period).await?;
    out["days"] = Value::Array(days_of(db, &place, Level::AdSet, &id_of(&row), &period).await?);
    Ok(out)
}

async fn ad_sets_duplicate(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let (row, campaign, account) = ad_set_here(&ctx, db, &place, &nets, &text(&input["id"]), false).await?;
    let into = match input.get("adCampaignId").and_then(Value::as_str) {
        None => campaign,
        Some(id) => ad_campaign_here(&ctx, db, &place, &nets, id, false).await?.0,
    };
    if field(&into, "ad_account_id") != field(&row, "ad_account_id") {
        return Err(invalid("adCampaignId", "An Ad set is copied only into an Ad campaign of the same ad account.").into());
    }
    let copy = copy_set(&ctx, db, &place, &row, &into, &copy_name(&text(field(&row, "name")), input.get("name").and_then(Value::as_str))).await?;
    set_out(db, &place, &copy, Some(&account), &Period::default()).await
}

async fn ad_targeting_search(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let account = ad_account_here(&ctx, db, &place, &nets, &text(&input["adAccountId"]), false).await?;
    let kind = text(&input["kind"]);
    let Some(network) = nets.get(&value_string(field(&account, "network"))).filter(|n| n.has("searchTargeting") && includes(&n.fact("rules")["targeting"], &kind)).cloned() else {
        return Ok(json!({ "results": [] }));
    };
    let link = connection(Some(&ctx), db, &nets, &account, false).await?;
    let (net, query) = (network.clone(), text(&input["query"]));
    let answer = outside(&ctx, again(OutsideAgain::Reads), move || async move { net.call("searchTargeting", vec![json!(link.token), json!(link.ref_), json!(kind), json!(query)]).await.map_err(Error::from) }).await?;
    if answer["ok"].as_bool() != Some(true) {
        return Err(invalid("query", format!("{} could not search just now: {}", network.label(), value_string(&answer["reason"]))).into());
    }
    let results: Vec<Value> = answer["results"].as_array().cloned().unwrap_or_default().iter().take(50).map(|r| json!({ "ref": r["ref"], "name": r["name"], "kind": r["kind"], "detail": r["detail"] })).collect();
    Ok(json!({ "results": results }))
}

pub fn level_tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "ad-campaigns.create",
            title: "Draft an Ad campaign",
            description: "Drafts an Ad campaign on an ad account: its goal (the network's objective, such as traffic, leads or sales), its special ad categories (housing, employment, credit... where they apply), and its budget (daily or lifetime, in micros of the account's currency), held by the Ad campaign or (budgetAt ad-set, where the network allows it) by each Ad set, which may share up to a fifth between them (shareBudget). Add Ad sets with ad-sets.create and ads with ads.create; nothing reaches the network until an ad in it is published (ads.publish).",
            input: z::object([("adAccountId", ID.clone()), ("name", z::string().trim().min(1).max(200)), ("objective", z::string().min(1).max(60)), ("budget", z::object([("kind", z::enumeration(&["daily", "lifetime"])), ("amountMicros", z::number().int().gt(0).lte(1000000000000000.0).describe("In micros of the ad account's currency: 20,000,000 is 20."))]).optional().describe("The Ad campaign's budget; leave it out when each Ad set holds one (budgetAt ad-set).")), ("budgetAt", z::enumeration(&["campaign", "ad-set"]).optional().describe("Where the budget sits: campaign (the default; the network spreads it) or ad-set.")), ("shareBudget", z::boolean().optional().describe("With budgetAt ad-set: the Ad sets share up to a fifth of their budgets.")), ("bidding", bidding().optional().describe("Google Ads bidding in account currency micros. Defaults to Maximize clicks.")), ("negativeKeywords", z::array(keyword()).max(200).optional().describe("Google search keywords excluded across all Ad sets in this Ad campaign.")), ("specialAdCategories", z::array(z::string().min(1).max(60)).max(10).optional().describe("Categories the network handles apart (ad-accounts.networks' rules.specialAdCategories), such as housing or employment.")), ("notes", z::string().max(10000).optional().describe("Internal, never published."))]),
            output: z::object([("id", ID.clone()), ("adAccountId", ID.clone()), ("network", z::string()), ("currency", z::string()), ("name", z::string()), ("objective", z::string().describe("The goal the network optimises for, such as traffic, leads or sales.")), ("budget", z::object([("kind", z::enumeration(&["daily", "lifetime"])), ("amountMicros", z::number())]).nullable().describe("Null when the budget sits on its Ad sets (budgetAt ad-set).")), ("budgetAt", z::enumeration(&["campaign", "ad-set"])), ("shareBudget", z::boolean().describe("Its Ad sets share up to a fifth of their budgets.")), ("specialAdCategories", z::array(z::string())), ("bidding", network_bidding().optional()), ("negativeKeywords", z::array(keyword())), ("delivery", z::enumeration(&["draft", "in-review", "active", "held", "paused", "rejected", "ended"]).describe("What it does at the network, with its Ad campaign, Ad set and what is in it counted: draft (not sent), in-review, active (running), held (on, but the network shows nothing until what deliveryReason says is settled), paused, rejected or ended.")), ("paused", z::boolean().describe("Its own switch: paused here or at the network, whatever its Ad campaign, Ad set and ad account do.")), ("deliveryReason", z::string().nullable()), ("outside", z::boolean().describe("Made in the network's own ad manager and read here.")), ("adSets", z::number().int()), ("ads", z::number().int()), ("figures", z::object([("spendMicros", z::number()), ("impressions", z::number()), ("clicks", z::number()), ("results", z::number()), ("leads", z::number()), ("conversions", z::number()), ("ctr", z::number().nullable().describe("Clicks per 100 impressions; null with no impressions.")), ("cpcMicros", z::number().nullable().describe("Spend per click; null with no clicks.")), ("costPerLeadMicros", z::number().nullable().describe("Spend per lead; null with no leads.")), ("costPerConversionMicros", z::number().nullable().describe("Spend per conversion; null with no conversions.")), ("cpmMicros", z::number().nullable().describe("Spend per 1,000 impressions; null with no impressions."))])), ("conflict", z::array(z::object([("field", z::string()), ("network", z::unknown()), ("here", z::unknown()), ("at", instant())])).describe("Settings changed both at the network and here since the last read: the network's value was kept, and each side's change shows.")), ("notes", z::string()), ("syncedAt", instant().nullable()), ("createdAt", instant()), ("updatedAt", instant())]),
            tables: vec!["ad_campaigns"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "marketing", action: RoleAction::Create },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An ad runs on one Sub-account's own ad account.") },
            examples: vec![json!({ "adAccountId": EXAMPLE_ID, "name": "Spring offer", "objective": "traffic", "budget": { "kind": "daily", "amountMicros": 20000000 } })],
            handler: handler(ad_campaigns_create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ad-campaigns.update",
            title: "Change an Ad campaign",
            description: "Changes an Ad campaign: before it is at its network, anything; once there, its name, Google bidding and budget, which go to the network at once (its goal is fixed there: duplicate it to change that). A setting the network changed since the last read keeps the network's value, and both show in conflict. An internal agent's budget change to one at its network waits for a person. A change of its budget or bidding asks the clients who approved ads in it again, and at the network it waits for them (ads.update). Undo sends the earlier settings back.",
            input: z::object([("id", ID.clone()), ("name", z::string().trim().min(1).max(200).optional()), ("objective", z::string().min(1).max(60).optional()), ("budget", z::object([("kind", z::enumeration(&["daily", "lifetime"])), ("amountMicros", z::number().int().gt(0).lte(1000000000000000.0).describe("In micros of the ad account's currency: 20,000,000 is 20."))]).optional().describe("The Ad campaign's budget, while it holds one (budgetAt campaign).")), ("budgetAt", z::enumeration(&["campaign", "ad-set"]).optional()), ("shareBudget", z::boolean().optional()), ("bidding", bidding().optional().describe("Google Ads bidding in account currency micros. Defaults to Maximize clicks.")), ("negativeKeywords", z::array(keyword()).max(200).optional().describe("Google search keywords excluded across all Ad sets in this Ad campaign.")), ("specialAdCategories", z::array(z::string().min(1).max(60)).max(10).optional()), ("notes", z::string().max(10000).optional())]),
            output: z::object([("id", ID.clone()), ("adAccountId", ID.clone()), ("network", z::string()), ("currency", z::string()), ("name", z::string()), ("objective", z::string().describe("The goal the network optimises for, such as traffic, leads or sales.")), ("budget", z::object([("kind", z::enumeration(&["daily", "lifetime"])), ("amountMicros", z::number())]).nullable().describe("Null when the budget sits on its Ad sets (budgetAt ad-set).")), ("budgetAt", z::enumeration(&["campaign", "ad-set"])), ("shareBudget", z::boolean().describe("Its Ad sets share up to a fifth of their budgets.")), ("specialAdCategories", z::array(z::string())), ("bidding", network_bidding().optional()), ("negativeKeywords", z::array(keyword())), ("delivery", z::enumeration(&["draft", "in-review", "active", "held", "paused", "rejected", "ended"]).describe("What it does at the network, with its Ad campaign, Ad set and what is in it counted: draft (not sent), in-review, active (running), held (on, but the network shows nothing until what deliveryReason says is settled), paused, rejected or ended.")), ("paused", z::boolean().describe("Its own switch: paused here or at the network, whatever its Ad campaign, Ad set and ad account do.")), ("deliveryReason", z::string().nullable()), ("outside", z::boolean().describe("Made in the network's own ad manager and read here.")), ("adSets", z::number().int()), ("ads", z::number().int()), ("figures", z::object([("spendMicros", z::number()), ("impressions", z::number()), ("clicks", z::number()), ("results", z::number()), ("leads", z::number()), ("conversions", z::number()), ("ctr", z::number().nullable().describe("Clicks per 100 impressions; null with no impressions.")), ("cpcMicros", z::number().nullable().describe("Spend per click; null with no clicks.")), ("costPerLeadMicros", z::number().nullable().describe("Spend per lead; null with no leads.")), ("costPerConversionMicros", z::number().nullable().describe("Spend per conversion; null with no conversions.")), ("cpmMicros", z::number().nullable().describe("Spend per 1,000 impressions; null with no impressions."))])), ("conflict", z::array(z::object([("field", z::string()), ("network", z::unknown()), ("here", z::unknown()), ("at", instant())])).describe("Settings changed both at the network and here since the last read: the network's value was kept, and each side's change shows.")), ("notes", z::string()), ("syncedAt", instant().nullable()), ("createdAt", instant()), ("updatedAt", instant())]),
            tables: vec!["ad_campaigns"],
            action_class: ActionClass::Reversible,
            sensitive: Some(Sensitivity { agents_only: true, agents_at_run_time: true, ..Sensitivity::always(SensitiveKind::MoneyAboveCap) }),
            permission: Permission { module: "marketing", action: RoleAction::Edit },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An ad runs on one Sub-account's own ad account.") },
            examples: vec![json!({ "id": EXAMPLE_ID, "budget": { "kind": "daily", "amountMicros": 30000000 } }), json!({ "id": EXAMPLE_ID, "name": "Spring offer, week 2" })],
            handler: handler(ad_campaigns_update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ad-campaigns.pause",
            title: "Pause or resume an Ad campaign",
            description: "Pauses an Ad campaign at its network (paused true, the default), which stops every Ad set and ad in it, or resumes it (paused false); logged, and undo sends the earlier state back. An internal agent's resume waits for a person.",
            input: z::object([("id", ID.clone()), ("paused", z::boolean().optional())]),
            output: z::object([("id", ID.clone()), ("adAccountId", ID.clone()), ("network", z::string()), ("currency", z::string()), ("name", z::string()), ("objective", z::string().describe("The goal the network optimises for, such as traffic, leads or sales.")), ("budget", z::object([("kind", z::enumeration(&["daily", "lifetime"])), ("amountMicros", z::number())]).nullable().describe("Null when the budget sits on its Ad sets (budgetAt ad-set).")), ("budgetAt", z::enumeration(&["campaign", "ad-set"])), ("shareBudget", z::boolean().describe("Its Ad sets share up to a fifth of their budgets.")), ("specialAdCategories", z::array(z::string())), ("bidding", network_bidding().optional()), ("negativeKeywords", z::array(keyword())), ("delivery", z::enumeration(&["draft", "in-review", "active", "held", "paused", "rejected", "ended"]).describe("What it does at the network, with its Ad campaign, Ad set and what is in it counted: draft (not sent), in-review, active (running), held (on, but the network shows nothing until what deliveryReason says is settled), paused, rejected or ended.")), ("paused", z::boolean().describe("Its own switch: paused here or at the network, whatever its Ad campaign, Ad set and ad account do.")), ("deliveryReason", z::string().nullable()), ("outside", z::boolean().describe("Made in the network's own ad manager and read here.")), ("adSets", z::number().int()), ("ads", z::number().int()), ("figures", z::object([("spendMicros", z::number()), ("impressions", z::number()), ("clicks", z::number()), ("results", z::number()), ("leads", z::number()), ("conversions", z::number()), ("ctr", z::number().nullable().describe("Clicks per 100 impressions; null with no impressions.")), ("cpcMicros", z::number().nullable().describe("Spend per click; null with no clicks.")), ("costPerLeadMicros", z::number().nullable().describe("Spend per lead; null with no leads.")), ("costPerConversionMicros", z::number().nullable().describe("Spend per conversion; null with no conversions.")), ("cpmMicros", z::number().nullable().describe("Spend per 1,000 impressions; null with no impressions."))])), ("conflict", z::array(z::object([("field", z::string()), ("network", z::unknown()), ("here", z::unknown()), ("at", instant())])).describe("Settings changed both at the network and here since the last read: the network's value was kept, and each side's change shows.")), ("notes", z::string()), ("syncedAt", instant().nullable()), ("createdAt", instant()), ("updatedAt", instant())]),
            tables: vec!["ad_campaigns"],
            action_class: ActionClass::Reversible,
            sensitive: Some(Sensitivity { agents_only: true, agents_at_run_time: true, ..Sensitivity::always(SensitiveKind::MoneyAboveCap) }),
            permission: Permission { module: "marketing", action: RoleAction::Publish },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An ad runs on one Sub-account's own ad account.") },
            examples: vec![json!({ "id": EXAMPLE_ID }), json!({ "id": EXAMPLE_ID, "paused": false })],
            handler: handler(ad_campaigns_pause),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ad-campaigns.list",
            title: "List Ad campaigns",
            description: "The Sub-account's Ad campaigns, made here or in the network's own ad manager, newest first, each with its goal, budget, state at the network, how many Ad sets and ads it holds, and its figures over the period (spend, impressions, clicks, CTR, CPC, leads, cost per lead, conversions). By ad account, network, delivery, where it was made (outside true: in the network's own ad manager) or words in its name. For an outside agent, those of networks closed to it are left out and named in closedNetworks.",
            input: madops_base::kit::list_query::with_query(z::object([("adAccountId", ID.clone().optional()), ("networks", z::array(z::string().min(1).max(63)).max(10).optional()), ("delivery", z::enumeration(&["draft", "in-review", "active", "held", "paused", "rejected", "ended"]).optional()), ("outside", z::boolean().optional()), ("q", z::string().trim().min(1).max(200).optional().describe("Words in its name.")), ("from", z::bounded_local_date().optional().describe("The first day counted, in the ad account's time zone; from the first day when absent.")), ("to", z::bounded_local_date().optional().describe("The last day counted, in the ad account's time zone; to today when absent.")), ("cursor", z::string().max(100).optional()), ("limit", z::coerce_number().int().gte(1).lte(200).optional())]), "q"),
            output: z::object([("adCampaigns", z::array(z::object([("id", ID.clone()), ("adAccountId", ID.clone()), ("network", z::string()), ("currency", z::string()), ("name", z::string()), ("objective", z::string().describe("The goal the network optimises for, such as traffic, leads or sales.")), ("budget", z::object([("kind", z::enumeration(&["daily", "lifetime"])), ("amountMicros", z::number())]).nullable().describe("Null when the budget sits on its Ad sets (budgetAt ad-set).")), ("budgetAt", z::enumeration(&["campaign", "ad-set"])), ("shareBudget", z::boolean().describe("Its Ad sets share up to a fifth of their budgets.")), ("specialAdCategories", z::array(z::string())), ("bidding", network_bidding().optional()), ("negativeKeywords", z::array(keyword())), ("delivery", z::enumeration(&["draft", "in-review", "active", "held", "paused", "rejected", "ended"]).describe("What it does at the network, with its Ad campaign, Ad set and what is in it counted: draft (not sent), in-review, active (running), held (on, but the network shows nothing until what deliveryReason says is settled), paused, rejected or ended.")), ("paused", z::boolean().describe("Its own switch: paused here or at the network, whatever its Ad campaign, Ad set and ad account do.")), ("deliveryReason", z::string().nullable()), ("outside", z::boolean().describe("Made in the network's own ad manager and read here.")), ("adSets", z::number().int()), ("ads", z::number().int()), ("figures", z::object([("spendMicros", z::number()), ("impressions", z::number()), ("clicks", z::number()), ("results", z::number()), ("leads", z::number()), ("conversions", z::number()), ("ctr", z::number().nullable().describe("Clicks per 100 impressions; null with no impressions.")), ("cpcMicros", z::number().nullable().describe("Spend per click; null with no clicks.")), ("costPerLeadMicros", z::number().nullable().describe("Spend per lead; null with no leads.")), ("costPerConversionMicros", z::number().nullable().describe("Spend per conversion; null with no conversions.")), ("cpmMicros", z::number().nullable().describe("Spend per 1,000 impressions; null with no impressions."))])), ("conflict", z::array(z::object([("field", z::string()), ("network", z::unknown()), ("here", z::unknown()), ("at", instant())])).describe("Settings changed both at the network and here since the last read: the network's value was kept, and each side's change shows.")), ("notes", z::string()), ("syncedAt", instant().nullable()), ("createdAt", instant()), ("updatedAt", instant())]))), ("closedNetworks", z::array(z::string())), ("cursor", z::string().nullable())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An ad runs on one Sub-account's own ad account.") },
            examples: vec![json!({  }), json!({ "delivery": "active", "from": "2027-03-01", "to": "2027-03-31" })],
            handler: madops_base::kit::list_query::query_as("q", handler(ad_campaigns_list)),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ad-campaigns.get",
            title: "Read an Ad campaign",
            description: "One Ad campaign: its goal, budget, state at the network, any setting changed on both sides since the last read, and its figures over the period, in all and day by day. Its Ad sets are in ad-sets.list with adCampaignId.",
            input: z::object([("id", ID.clone()), ("from", z::bounded_local_date().optional().describe("The first day counted, in the ad account's time zone; from the first day when absent.")), ("to", z::bounded_local_date().optional().describe("The last day counted, in the ad account's time zone; to today when absent."))]),
            output: z::object([("id", ID.clone()), ("adAccountId", ID.clone()), ("network", z::string()), ("currency", z::string()), ("name", z::string()), ("objective", z::string().describe("The goal the network optimises for, such as traffic, leads or sales.")), ("budget", z::object([("kind", z::enumeration(&["daily", "lifetime"])), ("amountMicros", z::number())]).nullable().describe("Null when the budget sits on its Ad sets (budgetAt ad-set).")), ("budgetAt", z::enumeration(&["campaign", "ad-set"])), ("shareBudget", z::boolean().describe("Its Ad sets share up to a fifth of their budgets.")), ("specialAdCategories", z::array(z::string())), ("bidding", network_bidding().optional()), ("negativeKeywords", z::array(keyword())), ("delivery", z::enumeration(&["draft", "in-review", "active", "held", "paused", "rejected", "ended"]).describe("What it does at the network, with its Ad campaign, Ad set and what is in it counted: draft (not sent), in-review, active (running), held (on, but the network shows nothing until what deliveryReason says is settled), paused, rejected or ended.")), ("paused", z::boolean().describe("Its own switch: paused here or at the network, whatever its Ad campaign, Ad set and ad account do.")), ("deliveryReason", z::string().nullable()), ("outside", z::boolean().describe("Made in the network's own ad manager and read here.")), ("adSets", z::number().int()), ("ads", z::number().int()), ("figures", z::object([("spendMicros", z::number()), ("impressions", z::number()), ("clicks", z::number()), ("results", z::number()), ("leads", z::number()), ("conversions", z::number()), ("ctr", z::number().nullable().describe("Clicks per 100 impressions; null with no impressions.")), ("cpcMicros", z::number().nullable().describe("Spend per click; null with no clicks.")), ("costPerLeadMicros", z::number().nullable().describe("Spend per lead; null with no leads.")), ("costPerConversionMicros", z::number().nullable().describe("Spend per conversion; null with no conversions.")), ("cpmMicros", z::number().nullable().describe("Spend per 1,000 impressions; null with no impressions."))])), ("conflict", z::array(z::object([("field", z::string()), ("network", z::unknown()), ("here", z::unknown()), ("at", instant())])).describe("Settings changed both at the network and here since the last read: the network's value was kept, and each side's change shows.")), ("notes", z::string()), ("syncedAt", instant().nullable()), ("createdAt", instant()), ("updatedAt", instant()), ("days", z::array(z::object([("spendMicros", z::number()), ("impressions", z::number()), ("clicks", z::number()), ("results", z::number()), ("leads", z::number()), ("conversions", z::number()), ("ctr", z::number().nullable().describe("Clicks per 100 impressions; null with no impressions.")), ("cpcMicros", z::number().nullable().describe("Spend per click; null with no clicks.")), ("costPerLeadMicros", z::number().nullable().describe("Spend per lead; null with no leads.")), ("costPerConversionMicros", z::number().nullable().describe("Spend per conversion; null with no conversions.")), ("cpmMicros", z::number().nullable().describe("Spend per 1,000 impressions; null with no impressions.")), ("day", z::bounded_local_date())])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An ad runs on one Sub-account's own ad account.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(ad_campaigns_get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ad-campaigns.duplicate",
            title: "Duplicate an Ad campaign",
            description: "Copies an Ad campaign with its Ad sets and their ads, as drafts on the same ad account (named \"<name> (copy)\" unless name is given). Nothing reaches the network until an ad in the copy is published.",
            input: z::object([("id", ID.clone()), ("name", z::string().trim().min(1).max(200).optional())]),
            output: z::object([("id", ID.clone()), ("adAccountId", ID.clone()), ("network", z::string()), ("currency", z::string()), ("name", z::string()), ("objective", z::string().describe("The goal the network optimises for, such as traffic, leads or sales.")), ("budget", z::object([("kind", z::enumeration(&["daily", "lifetime"])), ("amountMicros", z::number())]).nullable().describe("Null when the budget sits on its Ad sets (budgetAt ad-set).")), ("budgetAt", z::enumeration(&["campaign", "ad-set"])), ("shareBudget", z::boolean().describe("Its Ad sets share up to a fifth of their budgets.")), ("specialAdCategories", z::array(z::string())), ("bidding", network_bidding().optional()), ("negativeKeywords", z::array(keyword())), ("delivery", z::enumeration(&["draft", "in-review", "active", "held", "paused", "rejected", "ended"]).describe("What it does at the network, with its Ad campaign, Ad set and what is in it counted: draft (not sent), in-review, active (running), held (on, but the network shows nothing until what deliveryReason says is settled), paused, rejected or ended.")), ("paused", z::boolean().describe("Its own switch: paused here or at the network, whatever its Ad campaign, Ad set and ad account do.")), ("deliveryReason", z::string().nullable()), ("outside", z::boolean().describe("Made in the network's own ad manager and read here.")), ("adSets", z::number().int()), ("ads", z::number().int()), ("figures", z::object([("spendMicros", z::number()), ("impressions", z::number()), ("clicks", z::number()), ("results", z::number()), ("leads", z::number()), ("conversions", z::number()), ("ctr", z::number().nullable().describe("Clicks per 100 impressions; null with no impressions.")), ("cpcMicros", z::number().nullable().describe("Spend per click; null with no clicks.")), ("costPerLeadMicros", z::number().nullable().describe("Spend per lead; null with no leads.")), ("costPerConversionMicros", z::number().nullable().describe("Spend per conversion; null with no conversions.")), ("cpmMicros", z::number().nullable().describe("Spend per 1,000 impressions; null with no impressions."))])), ("conflict", z::array(z::object([("field", z::string()), ("network", z::unknown()), ("here", z::unknown()), ("at", instant())])).describe("Settings changed both at the network and here since the last read: the network's value was kept, and each side's change shows.")), ("notes", z::string()), ("syncedAt", instant().nullable()), ("createdAt", instant()), ("updatedAt", instant())]),
            tables: vec!["ad_campaigns", "ad_sets", "campaigns", "ads"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "marketing", action: RoleAction::Create },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An ad runs on one Sub-account's own ad account.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(ad_campaigns_duplicate),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ad-sets.create",
            title: "Draft an Ad set",
            description: "Drafts an Ad set in an Ad campaign: who it reaches (a custom audience from ad-audiences.create, and targeting by the parts its network takes: countries, places to reach or leave out, ages, genders, languages, interests or keywords, found with ad-targeting.search), the page and Instagram account it runs as, where its results happen (conversionLocation), its placements (automatic unless picked), its budget when its Ad campaign keeps the budget on its Ad sets, and its schedule (start and end). Add ads to it with ads.create and adSetId.",
            input: z::object([("adCampaignId", ID.clone()), ("name", z::string().trim().min(1).max(200)), ("startsAt", instant()), ("endsAt", instant().nullable().optional()), ("audienceId", ID.clone().nullable().optional().describe("A custom audience (ad-audiences.create); broad targeting when absent.")), ("pageRef", z::string().min(1).max(500).nullable().optional().describe("The page it runs as; the ad account's default when absent.")), ("targeting", z::object([("countries", z::array(z::string().regex("^[A-Z]{2}$", None)).max(250).optional().describe("ISO country codes, such as US or GB.")), ("ageMin", z::number().int().gte(13).lte(65).optional()), ("ageMax", z::number().int().gte(13).lte(65).optional()), ("keywords", z::array(set_keyword()).max(200).optional().describe("Google search keywords. A string is a positive broad match.")), ("places", z::array(z::object([("ref", z::string().min(1).max(200)), ("name", z::string().max(300)), ("kind", z::string().max(60).optional()), ("exclude", z::boolean().optional())])).max(200).optional().describe("Regions, cities or postcodes by the network's ids (ad-targeting.search), each reached or left out (exclude).")), ("genders", z::array(z::enumeration(&["male", "female"])).max(2).optional().describe("Both, or neither, for everyone.")), ("languages", z::array(z::object([("ref", z::string().min(1).max(200)), ("name", z::string().max(300))])).max(50).optional()), ("interests", z::array(z::object([("ref", z::string().min(1).max(200)), ("name", z::string().max(300))])).max(200).optional())]).describe("Who it reaches beyond a custom audience, by the parts its network takes (ad-accounts.networks' rules.targeting).").optional()), ("cpcBidMicros", bid_micros().nullable().optional().describe("The Ad set default bid for manual CPC, in micros of the Google Ads account currency.")), ("budget", z::object([("kind", z::enumeration(&["daily", "lifetime"])), ("amountMicros", z::number().int().gt(0).lte(1000000000000000.0).describe("In micros of the ad account's currency: 20,000,000 is 20."))]).nullable().optional().describe("Its own budget, when its Ad campaign keeps the budget on its Ad sets (budgetAt ad-set).")), ("instagramRef", z::string().min(1).max(200).nullable().optional().describe("The Instagram account it runs as beside its page, where the network has one.")), ("conversionLocation", z::string().min(1).max(60).nullable().optional().describe("Where its results happen, by the network's names (rules.conversionLocations): website, instant-form...")), ("placements", z::array(z::string().min(1).max(60)).max(30).nullable().optional().describe("Placements picked by hand (rules.placementChoices); null for the network's automatic ones (recommended)."))]),
            output: z::object([("cpcBidMicros", bid_micros().nullable().optional()), ("id", ID.clone()), ("adCampaignId", ID.clone()), ("adAccountId", ID.clone()), ("network", z::string()), ("currency", z::string()), ("name", z::string()), ("audienceId", ID.clone().nullable()), ("audienceLeftOut", z::string().nullable().describe("The custom audience a template's Ad set had in the ad account it was made in. While this is set its ads don't publish: give ad-sets.update an audienceId of this ad account, or null for none.")), ("pageRef", z::string().nullable()), ("startsAt", instant().nullable()), ("endsAt", instant().nullable()), ("targeting", z::object([("countries", z::array(z::string().regex("^[A-Z]{2}$", None)).max(250).optional().describe("ISO country codes, such as US or GB.")), ("ageMin", z::number().int().gte(13).lte(65).optional()), ("ageMax", z::number().int().gte(13).lte(65).optional()), ("keywords", z::array(set_keyword()).optional()), ("places", z::array(z::object([("ref", z::string().min(1).max(200)), ("name", z::string().max(300)), ("kind", z::string().max(60).optional()), ("exclude", z::boolean().optional())])).max(200).optional().describe("Regions, cities or postcodes by the network's ids (ad-targeting.search), each reached or left out (exclude).")), ("genders", z::array(z::enumeration(&["male", "female"])).max(2).optional().describe("Both, or neither, for everyone.")), ("languages", z::array(z::object([("ref", z::string().min(1).max(200)), ("name", z::string().max(300))])).max(50).optional()), ("interests", z::array(z::object([("ref", z::string().min(1).max(200)), ("name", z::string().max(300))])).max(200).optional())])), ("budget", z::object([("kind", z::enumeration(&["daily", "lifetime"])), ("amountMicros", z::number())]).nullable().describe("Its own budget, when its Ad campaign keeps the budget on its Ad sets.")), ("instagramRef", z::string().nullable()), ("conversionLocation", z::string().nullable()), ("placements", z::array(z::string()).nullable().describe("Placements picked by hand; null for the network's automatic ones.")), ("delivery", z::enumeration(&["draft", "in-review", "active", "held", "paused", "rejected", "ended"])), ("paused", z::boolean().describe("Its own switch: paused here or at the network, whatever its Ad campaign, Ad set and ad account do.")), ("deliveryReason", z::string().nullable()), ("outside", z::boolean()), ("ads", z::number().int()), ("figures", z::object([("spendMicros", z::number()), ("impressions", z::number()), ("clicks", z::number()), ("results", z::number()), ("leads", z::number()), ("conversions", z::number()), ("ctr", z::number().nullable().describe("Clicks per 100 impressions; null with no impressions.")), ("cpcMicros", z::number().nullable().describe("Spend per click; null with no clicks.")), ("costPerLeadMicros", z::number().nullable().describe("Spend per lead; null with no leads.")), ("costPerConversionMicros", z::number().nullable().describe("Spend per conversion; null with no conversions.")), ("cpmMicros", z::number().nullable().describe("Spend per 1,000 impressions; null with no impressions."))])), ("conflict", z::array(z::object([("field", z::string()), ("network", z::unknown()), ("here", z::unknown()), ("at", instant())])).describe("Settings changed both at the network and here since the last read: the network's value was kept, and each side's change shows.")), ("syncedAt", instant().nullable()), ("createdAt", instant()), ("updatedAt", instant())]),
            tables: vec!["ad_sets"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "marketing", action: RoleAction::Create },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An ad runs on one Sub-account's own ad account.") },
            examples: vec![json!({ "adCampaignId": EXAMPLE_ID, "name": "New York, 25 to 54", "startsAt": "2027-03-01T09:00:00.000Z", "endsAt": "2027-03-08T09:00:00.000Z" })],
            handler: handler(ad_sets_create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ad-sets.update",
            title: "Change an Ad set",
            description: "Changes an Ad set: before it is at its network, anything; once there, its name, end and (when it holds one) budget, which go to the network at once (its audience, page, Instagram account, start, targeting, conversion location and placements are fixed there: duplicate it to change them). An internal agent's budget rise waits for a person. A setting the network changed since the last read keeps the network's value, and both show in conflict. An internal agent's change to one at its network waits for a person. Its ads' calendar days follow its schedule. A change of its budget, bid, dates or audience asks the clients who approved ads in it again, and at the network it waits for them (ads.update). Undo sends the earlier settings back.",
            input: z::object([("id", ID.clone()), ("name", z::string().trim().min(1).max(200).optional()), ("startsAt", instant().optional()), ("endsAt", instant().nullable().optional()), ("audienceId", ID.clone().nullable().optional()), ("pageRef", z::string().min(1).max(500).nullable().optional()), ("targeting", z::object([("countries", z::array(z::string().regex("^[A-Z]{2}$", None)).max(250).optional().describe("ISO country codes, such as US or GB.")), ("ageMin", z::number().int().gte(13).lte(65).optional()), ("ageMax", z::number().int().gte(13).lte(65).optional()), ("keywords", z::array(set_keyword()).max(200).optional().describe("Google search keywords. A string is a positive broad match.")), ("places", z::array(z::object([("ref", z::string().min(1).max(200)), ("name", z::string().max(300)), ("kind", z::string().max(60).optional()), ("exclude", z::boolean().optional())])).max(200).optional().describe("Regions, cities or postcodes by the network's ids (ad-targeting.search), each reached or left out (exclude).")), ("genders", z::array(z::enumeration(&["male", "female"])).max(2).optional().describe("Both, or neither, for everyone.")), ("languages", z::array(z::object([("ref", z::string().min(1).max(200)), ("name", z::string().max(300))])).max(50).optional()), ("interests", z::array(z::object([("ref", z::string().min(1).max(200)), ("name", z::string().max(300))])).max(200).optional())]).describe("Who it reaches beyond a custom audience, by the parts its network takes (ad-accounts.networks' rules.targeting).").optional()), ("cpcBidMicros", bid_micros().nullable().optional().describe("The Ad set default bid for manual CPC, in micros of the Google Ads account currency.")), ("budget", z::object([("kind", z::enumeration(&["daily", "lifetime"])), ("amountMicros", z::number().int().gt(0).lte(1000000000000000.0).describe("In micros of the ad account's currency: 20,000,000 is 20."))]).nullable().optional().describe("Its own budget, when its Ad campaign keeps the budget on its Ad sets (budgetAt ad-set).")), ("instagramRef", z::string().min(1).max(200).nullable().optional().describe("The Instagram account it runs as beside its page, where the network has one.")), ("conversionLocation", z::string().min(1).max(60).nullable().optional().describe("Where its results happen, by the network's names (rules.conversionLocations): website, instant-form...")), ("placements", z::array(z::string().min(1).max(60)).max(30).nullable().optional().describe("Placements picked by hand (rules.placementChoices); null for the network's automatic ones (recommended)."))]),
            output: z::object([("cpcBidMicros", bid_micros().nullable().optional()), ("id", ID.clone()), ("adCampaignId", ID.clone()), ("adAccountId", ID.clone()), ("network", z::string()), ("currency", z::string()), ("name", z::string()), ("audienceId", ID.clone().nullable()), ("audienceLeftOut", z::string().nullable().describe("The custom audience a template's Ad set had in the ad account it was made in. While this is set its ads don't publish: give ad-sets.update an audienceId of this ad account, or null for none.")), ("pageRef", z::string().nullable()), ("startsAt", instant().nullable()), ("endsAt", instant().nullable()), ("targeting", z::object([("countries", z::array(z::string().regex("^[A-Z]{2}$", None)).max(250).optional().describe("ISO country codes, such as US or GB.")), ("ageMin", z::number().int().gte(13).lte(65).optional()), ("ageMax", z::number().int().gte(13).lte(65).optional()), ("keywords", z::array(set_keyword()).optional()), ("places", z::array(z::object([("ref", z::string().min(1).max(200)), ("name", z::string().max(300)), ("kind", z::string().max(60).optional()), ("exclude", z::boolean().optional())])).max(200).optional().describe("Regions, cities or postcodes by the network's ids (ad-targeting.search), each reached or left out (exclude).")), ("genders", z::array(z::enumeration(&["male", "female"])).max(2).optional().describe("Both, or neither, for everyone.")), ("languages", z::array(z::object([("ref", z::string().min(1).max(200)), ("name", z::string().max(300))])).max(50).optional()), ("interests", z::array(z::object([("ref", z::string().min(1).max(200)), ("name", z::string().max(300))])).max(200).optional())])), ("budget", z::object([("kind", z::enumeration(&["daily", "lifetime"])), ("amountMicros", z::number())]).nullable().describe("Its own budget, when its Ad campaign keeps the budget on its Ad sets.")), ("instagramRef", z::string().nullable()), ("conversionLocation", z::string().nullable()), ("placements", z::array(z::string()).nullable().describe("Placements picked by hand; null for the network's automatic ones.")), ("delivery", z::enumeration(&["draft", "in-review", "active", "held", "paused", "rejected", "ended"])), ("paused", z::boolean().describe("Its own switch: paused here or at the network, whatever its Ad campaign, Ad set and ad account do.")), ("deliveryReason", z::string().nullable()), ("outside", z::boolean()), ("ads", z::number().int()), ("figures", z::object([("spendMicros", z::number()), ("impressions", z::number()), ("clicks", z::number()), ("results", z::number()), ("leads", z::number()), ("conversions", z::number()), ("ctr", z::number().nullable().describe("Clicks per 100 impressions; null with no impressions.")), ("cpcMicros", z::number().nullable().describe("Spend per click; null with no clicks.")), ("costPerLeadMicros", z::number().nullable().describe("Spend per lead; null with no leads.")), ("costPerConversionMicros", z::number().nullable().describe("Spend per conversion; null with no conversions.")), ("cpmMicros", z::number().nullable().describe("Spend per 1,000 impressions; null with no impressions."))])), ("conflict", z::array(z::object([("field", z::string()), ("network", z::unknown()), ("here", z::unknown()), ("at", instant())])).describe("Settings changed both at the network and here since the last read: the network's value was kept, and each side's change shows.")), ("syncedAt", instant().nullable()), ("createdAt", instant()), ("updatedAt", instant())]),
            tables: vec!["ad_sets", "campaigns"],
            action_class: ActionClass::Reversible,
            sensitive: Some(Sensitivity { agents_only: true, agents_at_run_time: true, ..Sensitivity::always(SensitiveKind::MoneyAboveCap) }),
            permission: Permission { module: "marketing", action: RoleAction::Edit },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An ad runs on one Sub-account's own ad account.") },
            examples: vec![json!({ "id": EXAMPLE_ID, "endsAt": "2027-03-15T09:00:00.000Z" }), json!({ "id": EXAMPLE_ID, "name": "New York, all ages" })],
            handler: handler(ad_sets_update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ad-sets.pause",
            title: "Pause or resume an Ad set",
            description: "Pauses an Ad set at its network (paused true, the default), which stops its ads, or resumes it (paused false); logged, and undo sends the earlier state back. An internal agent's resume waits for a person.",
            input: z::object([("id", ID.clone()), ("paused", z::boolean().optional())]),
            output: z::object([("cpcBidMicros", bid_micros().nullable().optional()), ("id", ID.clone()), ("adCampaignId", ID.clone()), ("adAccountId", ID.clone()), ("network", z::string()), ("currency", z::string()), ("name", z::string()), ("audienceId", ID.clone().nullable()), ("audienceLeftOut", z::string().nullable().describe("The custom audience a template's Ad set had in the ad account it was made in. While this is set its ads don't publish: give ad-sets.update an audienceId of this ad account, or null for none.")), ("pageRef", z::string().nullable()), ("startsAt", instant().nullable()), ("endsAt", instant().nullable()), ("targeting", z::object([("countries", z::array(z::string().regex("^[A-Z]{2}$", None)).max(250).optional().describe("ISO country codes, such as US or GB.")), ("ageMin", z::number().int().gte(13).lte(65).optional()), ("ageMax", z::number().int().gte(13).lte(65).optional()), ("keywords", z::array(set_keyword()).optional()), ("places", z::array(z::object([("ref", z::string().min(1).max(200)), ("name", z::string().max(300)), ("kind", z::string().max(60).optional()), ("exclude", z::boolean().optional())])).max(200).optional().describe("Regions, cities or postcodes by the network's ids (ad-targeting.search), each reached or left out (exclude).")), ("genders", z::array(z::enumeration(&["male", "female"])).max(2).optional().describe("Both, or neither, for everyone.")), ("languages", z::array(z::object([("ref", z::string().min(1).max(200)), ("name", z::string().max(300))])).max(50).optional()), ("interests", z::array(z::object([("ref", z::string().min(1).max(200)), ("name", z::string().max(300))])).max(200).optional())])), ("budget", z::object([("kind", z::enumeration(&["daily", "lifetime"])), ("amountMicros", z::number())]).nullable().describe("Its own budget, when its Ad campaign keeps the budget on its Ad sets.")), ("instagramRef", z::string().nullable()), ("conversionLocation", z::string().nullable()), ("placements", z::array(z::string()).nullable().describe("Placements picked by hand; null for the network's automatic ones.")), ("delivery", z::enumeration(&["draft", "in-review", "active", "held", "paused", "rejected", "ended"])), ("paused", z::boolean().describe("Its own switch: paused here or at the network, whatever its Ad campaign, Ad set and ad account do.")), ("deliveryReason", z::string().nullable()), ("outside", z::boolean()), ("ads", z::number().int()), ("figures", z::object([("spendMicros", z::number()), ("impressions", z::number()), ("clicks", z::number()), ("results", z::number()), ("leads", z::number()), ("conversions", z::number()), ("ctr", z::number().nullable().describe("Clicks per 100 impressions; null with no impressions.")), ("cpcMicros", z::number().nullable().describe("Spend per click; null with no clicks.")), ("costPerLeadMicros", z::number().nullable().describe("Spend per lead; null with no leads.")), ("costPerConversionMicros", z::number().nullable().describe("Spend per conversion; null with no conversions.")), ("cpmMicros", z::number().nullable().describe("Spend per 1,000 impressions; null with no impressions."))])), ("conflict", z::array(z::object([("field", z::string()), ("network", z::unknown()), ("here", z::unknown()), ("at", instant())])).describe("Settings changed both at the network and here since the last read: the network's value was kept, and each side's change shows.")), ("syncedAt", instant().nullable()), ("createdAt", instant()), ("updatedAt", instant())]),
            tables: vec!["ad_sets"],
            action_class: ActionClass::Reversible,
            sensitive: Some(Sensitivity { agents_only: true, agents_at_run_time: true, ..Sensitivity::always(SensitiveKind::MoneyAboveCap) }),
            permission: Permission { module: "marketing", action: RoleAction::Publish },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An ad runs on one Sub-account's own ad account.") },
            examples: vec![json!({ "id": EXAMPLE_ID }), json!({ "id": EXAMPLE_ID, "paused": false })],
            handler: handler(ad_sets_pause),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ad-sets.list",
            title: "List Ad sets",
            description: "The Sub-account's Ad sets, of one Ad campaign or ad account or all, newest first, each with its audience, schedule, state at the network, how many ads it holds and its figures over the period (spend, impressions, clicks, CTR, CPC, leads, cost per lead, conversions). For an outside agent, those of networks closed to it are left out and named in closedNetworks.",
            input: z::object([("adCampaignId", ID.clone().optional()), ("adAccountId", ID.clone().optional()), ("delivery", z::enumeration(&["draft", "in-review", "active", "held", "paused", "rejected", "ended"]).optional()), ("from", z::bounded_local_date().optional().describe("The first day counted, in the ad account's time zone; from the first day when absent.")), ("to", z::bounded_local_date().optional().describe("The last day counted, in the ad account's time zone; to today when absent.")), ("cursor", z::string().max(100).optional()), ("query", z::string().trim().max(200).optional().describe("Words in the name.")), ("limit", z::coerce_number().int().gte(1).lte(200).optional())]),
            output: z::object([("adSets", z::array(z::object([("cpcBidMicros", bid_micros().nullable().optional()), ("id", ID.clone()), ("adCampaignId", ID.clone()), ("adAccountId", ID.clone()), ("network", z::string()), ("currency", z::string()), ("name", z::string()), ("audienceId", ID.clone().nullable()), ("audienceLeftOut", z::string().nullable().describe("The custom audience a template's Ad set had in the ad account it was made in. While this is set its ads don't publish: give ad-sets.update an audienceId of this ad account, or null for none.")), ("pageRef", z::string().nullable()), ("startsAt", instant().nullable()), ("endsAt", instant().nullable()), ("targeting", z::object([("countries", z::array(z::string().regex("^[A-Z]{2}$", None)).max(250).optional().describe("ISO country codes, such as US or GB.")), ("ageMin", z::number().int().gte(13).lte(65).optional()), ("ageMax", z::number().int().gte(13).lte(65).optional()), ("keywords", z::array(set_keyword()).optional()), ("places", z::array(z::object([("ref", z::string().min(1).max(200)), ("name", z::string().max(300)), ("kind", z::string().max(60).optional()), ("exclude", z::boolean().optional())])).max(200).optional().describe("Regions, cities or postcodes by the network's ids (ad-targeting.search), each reached or left out (exclude).")), ("genders", z::array(z::enumeration(&["male", "female"])).max(2).optional().describe("Both, or neither, for everyone.")), ("languages", z::array(z::object([("ref", z::string().min(1).max(200)), ("name", z::string().max(300))])).max(50).optional()), ("interests", z::array(z::object([("ref", z::string().min(1).max(200)), ("name", z::string().max(300))])).max(200).optional())])), ("budget", z::object([("kind", z::enumeration(&["daily", "lifetime"])), ("amountMicros", z::number())]).nullable().describe("Its own budget, when its Ad campaign keeps the budget on its Ad sets.")), ("instagramRef", z::string().nullable()), ("conversionLocation", z::string().nullable()), ("placements", z::array(z::string()).nullable().describe("Placements picked by hand; null for the network's automatic ones.")), ("delivery", z::enumeration(&["draft", "in-review", "active", "held", "paused", "rejected", "ended"])), ("paused", z::boolean().describe("Its own switch: paused here or at the network, whatever its Ad campaign, Ad set and ad account do.")), ("deliveryReason", z::string().nullable()), ("outside", z::boolean()), ("ads", z::number().int()), ("figures", z::object([("spendMicros", z::number()), ("impressions", z::number()), ("clicks", z::number()), ("results", z::number()), ("leads", z::number()), ("conversions", z::number()), ("ctr", z::number().nullable().describe("Clicks per 100 impressions; null with no impressions.")), ("cpcMicros", z::number().nullable().describe("Spend per click; null with no clicks.")), ("costPerLeadMicros", z::number().nullable().describe("Spend per lead; null with no leads.")), ("costPerConversionMicros", z::number().nullable().describe("Spend per conversion; null with no conversions.")), ("cpmMicros", z::number().nullable().describe("Spend per 1,000 impressions; null with no impressions."))])), ("conflict", z::array(z::object([("field", z::string()), ("network", z::unknown()), ("here", z::unknown()), ("at", instant())])).describe("Settings changed both at the network and here since the last read: the network's value was kept, and each side's change shows.")), ("syncedAt", instant().nullable()), ("createdAt", instant()), ("updatedAt", instant())]))), ("closedNetworks", z::array(z::string())), ("cursor", z::string().nullable())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An ad runs on one Sub-account's own ad account.") },
            examples: vec![json!({  }), json!({ "adCampaignId": EXAMPLE_ID })],
            handler: handler(ad_sets_list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ad-sets.get",
            title: "Read an Ad set",
            description: "One Ad set: its audience, targeting, page and schedule, its state at the network, any setting changed on both sides since the last read, and its figures over the period, in all and day by day. Its ads are in ads.list with adSetId.",
            input: z::object([("id", ID.clone()), ("from", z::bounded_local_date().optional().describe("The first day counted, in the ad account's time zone; from the first day when absent.")), ("to", z::bounded_local_date().optional().describe("The last day counted, in the ad account's time zone; to today when absent."))]),
            output: z::object([("cpcBidMicros", bid_micros().nullable().optional()), ("id", ID.clone()), ("adCampaignId", ID.clone()), ("adAccountId", ID.clone()), ("network", z::string()), ("currency", z::string()), ("name", z::string()), ("audienceId", ID.clone().nullable()), ("audienceLeftOut", z::string().nullable().describe("The custom audience a template's Ad set had in the ad account it was made in. While this is set its ads don't publish: give ad-sets.update an audienceId of this ad account, or null for none.")), ("pageRef", z::string().nullable()), ("startsAt", instant().nullable()), ("endsAt", instant().nullable()), ("targeting", z::object([("countries", z::array(z::string().regex("^[A-Z]{2}$", None)).max(250).optional().describe("ISO country codes, such as US or GB.")), ("ageMin", z::number().int().gte(13).lte(65).optional()), ("ageMax", z::number().int().gte(13).lte(65).optional()), ("keywords", z::array(set_keyword()).optional()), ("places", z::array(z::object([("ref", z::string().min(1).max(200)), ("name", z::string().max(300)), ("kind", z::string().max(60).optional()), ("exclude", z::boolean().optional())])).max(200).optional().describe("Regions, cities or postcodes by the network's ids (ad-targeting.search), each reached or left out (exclude).")), ("genders", z::array(z::enumeration(&["male", "female"])).max(2).optional().describe("Both, or neither, for everyone.")), ("languages", z::array(z::object([("ref", z::string().min(1).max(200)), ("name", z::string().max(300))])).max(50).optional()), ("interests", z::array(z::object([("ref", z::string().min(1).max(200)), ("name", z::string().max(300))])).max(200).optional())])), ("budget", z::object([("kind", z::enumeration(&["daily", "lifetime"])), ("amountMicros", z::number())]).nullable().describe("Its own budget, when its Ad campaign keeps the budget on its Ad sets.")), ("instagramRef", z::string().nullable()), ("conversionLocation", z::string().nullable()), ("placements", z::array(z::string()).nullable().describe("Placements picked by hand; null for the network's automatic ones.")), ("delivery", z::enumeration(&["draft", "in-review", "active", "held", "paused", "rejected", "ended"])), ("paused", z::boolean().describe("Its own switch: paused here or at the network, whatever its Ad campaign, Ad set and ad account do.")), ("deliveryReason", z::string().nullable()), ("outside", z::boolean()), ("ads", z::number().int()), ("figures", z::object([("spendMicros", z::number()), ("impressions", z::number()), ("clicks", z::number()), ("results", z::number()), ("leads", z::number()), ("conversions", z::number()), ("ctr", z::number().nullable().describe("Clicks per 100 impressions; null with no impressions.")), ("cpcMicros", z::number().nullable().describe("Spend per click; null with no clicks.")), ("costPerLeadMicros", z::number().nullable().describe("Spend per lead; null with no leads.")), ("costPerConversionMicros", z::number().nullable().describe("Spend per conversion; null with no conversions.")), ("cpmMicros", z::number().nullable().describe("Spend per 1,000 impressions; null with no impressions."))])), ("conflict", z::array(z::object([("field", z::string()), ("network", z::unknown()), ("here", z::unknown()), ("at", instant())])).describe("Settings changed both at the network and here since the last read: the network's value was kept, and each side's change shows.")), ("syncedAt", instant().nullable()), ("createdAt", instant()), ("updatedAt", instant()), ("days", z::array(z::object([("spendMicros", z::number()), ("impressions", z::number()), ("clicks", z::number()), ("results", z::number()), ("leads", z::number()), ("conversions", z::number()), ("ctr", z::number().nullable().describe("Clicks per 100 impressions; null with no impressions.")), ("cpcMicros", z::number().nullable().describe("Spend per click; null with no clicks.")), ("costPerLeadMicros", z::number().nullable().describe("Spend per lead; null with no leads.")), ("costPerConversionMicros", z::number().nullable().describe("Spend per conversion; null with no conversions.")), ("cpmMicros", z::number().nullable().describe("Spend per 1,000 impressions; null with no impressions.")), ("day", z::bounded_local_date())])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An ad runs on one Sub-account's own ad account.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(ad_sets_get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ad-sets.duplicate",
            title: "Duplicate an Ad set",
            description: "Copies an Ad set with its ads, as drafts, into the same Ad campaign or another of the same ad account (adCampaignId), named \"<name> (copy)\" unless name is given.",
            input: z::object([("id", ID.clone()), ("adCampaignId", ID.clone().optional()), ("name", z::string().trim().min(1).max(200).optional())]),
            output: z::object([("cpcBidMicros", bid_micros().nullable().optional()), ("id", ID.clone()), ("adCampaignId", ID.clone()), ("adAccountId", ID.clone()), ("network", z::string()), ("currency", z::string()), ("name", z::string()), ("audienceId", ID.clone().nullable()), ("audienceLeftOut", z::string().nullable().describe("The custom audience a template's Ad set had in the ad account it was made in. While this is set its ads don't publish: give ad-sets.update an audienceId of this ad account, or null for none.")), ("pageRef", z::string().nullable()), ("startsAt", instant().nullable()), ("endsAt", instant().nullable()), ("targeting", z::object([("countries", z::array(z::string().regex("^[A-Z]{2}$", None)).max(250).optional().describe("ISO country codes, such as US or GB.")), ("ageMin", z::number().int().gte(13).lte(65).optional()), ("ageMax", z::number().int().gte(13).lte(65).optional()), ("keywords", z::array(set_keyword()).optional()), ("places", z::array(z::object([("ref", z::string().min(1).max(200)), ("name", z::string().max(300)), ("kind", z::string().max(60).optional()), ("exclude", z::boolean().optional())])).max(200).optional().describe("Regions, cities or postcodes by the network's ids (ad-targeting.search), each reached or left out (exclude).")), ("genders", z::array(z::enumeration(&["male", "female"])).max(2).optional().describe("Both, or neither, for everyone.")), ("languages", z::array(z::object([("ref", z::string().min(1).max(200)), ("name", z::string().max(300))])).max(50).optional()), ("interests", z::array(z::object([("ref", z::string().min(1).max(200)), ("name", z::string().max(300))])).max(200).optional())])), ("budget", z::object([("kind", z::enumeration(&["daily", "lifetime"])), ("amountMicros", z::number())]).nullable().describe("Its own budget, when its Ad campaign keeps the budget on its Ad sets.")), ("instagramRef", z::string().nullable()), ("conversionLocation", z::string().nullable()), ("placements", z::array(z::string()).nullable().describe("Placements picked by hand; null for the network's automatic ones.")), ("delivery", z::enumeration(&["draft", "in-review", "active", "held", "paused", "rejected", "ended"])), ("paused", z::boolean().describe("Its own switch: paused here or at the network, whatever its Ad campaign, Ad set and ad account do.")), ("deliveryReason", z::string().nullable()), ("outside", z::boolean()), ("ads", z::number().int()), ("figures", z::object([("spendMicros", z::number()), ("impressions", z::number()), ("clicks", z::number()), ("results", z::number()), ("leads", z::number()), ("conversions", z::number()), ("ctr", z::number().nullable().describe("Clicks per 100 impressions; null with no impressions.")), ("cpcMicros", z::number().nullable().describe("Spend per click; null with no clicks.")), ("costPerLeadMicros", z::number().nullable().describe("Spend per lead; null with no leads.")), ("costPerConversionMicros", z::number().nullable().describe("Spend per conversion; null with no conversions.")), ("cpmMicros", z::number().nullable().describe("Spend per 1,000 impressions; null with no impressions."))])), ("conflict", z::array(z::object([("field", z::string()), ("network", z::unknown()), ("here", z::unknown()), ("at", instant())])).describe("Settings changed both at the network and here since the last read: the network's value was kept, and each side's change shows.")), ("syncedAt", instant().nullable()), ("createdAt", instant()), ("updatedAt", instant())]),
            tables: vec!["ad_sets", "campaigns", "ads"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "marketing", action: RoleAction::Create },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An ad runs on one Sub-account's own ad account.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(ad_sets_duplicate),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ad-targeting.search",
            title: "Find places, languages or interests to target",
            description: "Finds what an Ad set can target at an ad account's network by its own ids: places (regions, cities, postcodes), languages or interests whose names match the words given, each with its ref, name and kind, to put in ad-sets.create's targeting. Asks the network each time; a network that takes no such targeting answers none.",
            input: z::object([("adAccountId", ID.clone()), ("kind", z::enumeration(&["places", "languages", "interests"])), ("query", z::string().trim().min(1).max(100))]),
            output: z::object([("results", z::array(z::object([("ref", z::string()), ("name", z::string()), ("kind", z::string().nullable()), ("detail", z::string().nullable())])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An ad runs on one Sub-account's own ad account.") },
            examples: vec![json!({ "adAccountId": EXAMPLE_ID, "kind": "places", "query": "Manchester" })],
            handler: handler(ad_targeting_search),
            ..Tool::default()
        }),
    ]
}
