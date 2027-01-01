// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::js::date_parse;
use madops_base::json::iso_ms;
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, Place, db_of, invalid, not_found, place_of, record_tool};
use madops_base::shared::wall_clock;
use madops_base::shared::templates::{TemplateCard, TemplatePreview, card_matches};
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, ToolNeed, handler};
use madops_base::z::{self, value_string};
use serde_json::{Map, Value, json};

use crate::ad_bidding::{bid_micros, bidding, bidding_of, cpc_bid_of};
use crate::ad_keywords::{keyword, set_keyword};
use crate::marketing::ads::common::{AD, ad_account_here, ad_content_of, ad_networks_of, campaign_keywords, has_keywords};
use crate::marketing::ads::levels::{NewCampaign, NewSet, ad_campaign_here, at_network_row, budget_of, insert_ad_campaign, insert_ad_set, targeting_of};
use crate::marketing::common::{CAMPAIGN, instant, js_round};
use crate::objects::{ObjectKind, ObjectUndo, Remove, Row, change_row, field, id_of, insert_row, iso_or_null, js_number_value, js_trim, load_row, log_change, number, obj, principal_of, rows_of, text, to_fixed, undo_target};

pub static AD_TEMPLATE: ObjectKind = ObjectKind {
    stamped: true,
    ..ObjectKind::new("ad-template", "ad_templates", &["name", "network", "objective", "category", "tags", "favorite", "definition", "deleted_at"], Remove::Trash)
};

fn place_params(place: &Place) -> Vec<Param> {
    vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())]
}

async fn uses_of(db: &Db, place: &Place, id: &str) -> Result<f64, Error> {
    let mut params = place_params(place);
    params.push(Param::from(id));
    let used = rows_of(&db.query("SELECT count(*)::int AS uses FROM ad_campaigns WHERE sub_account_id = $1 AND account_id = $2 AND template_id = $3 AND deleted_at IS NULL", &params).await?);
    Ok(used.first().map_or(0.0, |u| number(field(u, "uses"))))
}

fn with_uses(row: &Row, uses: f64) -> Row {
    let mut out = row.clone();
    out.insert("uses".into(), js_number_value(uses));
    out
}

fn template_out(row: &Row) -> Value {
    let d = match field(row, "definition") {
        Value::Null => json!({}),
        v => v.clone(),
    };
    let sets = d.get("adSets").and_then(Value::as_array).cloned().unwrap_or_default();
    let ads: usize = sets.iter().map(|s| s["ads"].as_array().map_or(0, Vec::len)).sum();
    json!({
        "id": id_of(row),
        "name": text(field(row, "name")),
        "network": text(field(row, "network")),
        "objective": text(field(row, "objective")),
        "category": field(row, "category").as_str().map_or(Value::Null, |c| json!(c)),
        "tags": if field(row, "tags").is_array() { field(row, "tags").clone() } else { json!([]) },
        "favorite": field(row, "favorite").as_bool() == Some(true),
        "uses": js_number_value(match field(row, "uses") { Value::Null => 0.0, v => number(v) }),
        "adSets": sets.len(),
        "ads": ads,
        "definition": d,
        "createdAt": iso_or_null(field(row, "created_at")).unwrap_or_else(|| iso_ms(0)),
    })
}

fn template_card(row: &Row) -> TemplateCard {
    let out = template_out(row);
    TemplateCard {
        id: value_string(&out["id"]),
        kind: "ad".into(),
        name: value_string(&out["name"]),
        description: Some({
            let (sets, ads) = (out["adSets"].as_u64().unwrap_or(0), out["ads"].as_u64().unwrap_or(0));
            format!("{} on {}: {sets} Ad set{}, {ads} ad{}.", value_string(&out["objective"]), value_string(&out["network"]), if sets == 1 { "" } else { "s" }, if ads == 1 { "" } else { "s" })
        }),
        category: out["category"].as_str().map(str::to_owned),
        tags: out["tags"].as_array().map(|t| t.iter().map(value_string).collect()).unwrap_or_default(),
        source: "saved".into(),
        updated_at: Some(iso_or_null(field(row, "updated_at")).unwrap_or_else(|| value_string(&out["createdAt"]))),
        preview: TemplatePreview::None,
        saved: None,
    }
}

fn card_json(card: &TemplateCard) -> Value {
    serde_json::to_value(card).unwrap_or(Value::Null)
}

fn days_between(starts: &str, ends: &str) -> f64 {
    match (date_parse(starts), date_parse(ends)) {
        (Some(s), Some(e)) => (e - s) as f64 / 86_400_000.0,
        _ => f64::NAN,
    }
}

fn zone_of(account: &Row) -> String {
    Some(text(field(account, "time_zone"))).filter(|zone| wall_clock::is_time_zone(zone)).unwrap_or_else(|| "UTC".to_owned())
}

fn whole_days(starts: &str, ends: &str, zone: &str) -> f64 {
    let day = |at: &str| date_parse(at).map(|at| wall_clock::date_of(at, zone).into_string()).unwrap_or_default();
    days_between(&day(starts), &day(ends)) + 1.0
}

async fn tree_of(db: &Db, place: &Place, campaign: &Row, account: &Row) -> Result<Value, Error> {
    let google = field(account, "network") == "google-ads";
    let mut params = place_params(place);
    params.push(Param::from(id_of(campaign)));
    let sets = rows_of(&db.query("SELECT s.*, (SELECT u.name FROM ad_audiences u WHERE u.sub_account_id = s.sub_account_id AND u.account_id = s.account_id AND u.id = s.audience_id) AS audience FROM ad_sets s WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.ad_campaign_id = $3 AND s.deleted_at IS NULL ORDER BY s.created_at, s.id", &params).await?);
    let mut out = Vec::new();
    for set in &sets {
        let mut params = place_params(place);
        params.push(Param::from(id_of(set)));
        let ads = rows_of(
            &db.query(
                "SELECT c.* FROM campaigns c JOIN ads a ON a.sub_account_id = c.sub_account_id AND a.account_id = c.account_id AND a.id = c.id
        WHERE a.sub_account_id = $1 AND a.account_id = $2 AND a.ad_set_id = $3 AND c.deleted_at IS NULL ORDER BY c.created_at, c.id",
                &params,
            )
            .await?,
        );
        let days = match (iso_or_null(field(set, "starts_at")), iso_or_null(field(set, "ends_at"))) {
            (Some(s), Some(e)) if google => js_number_value(whole_days(&s, &e, &zone_of(account)).max(1.0)),
            (Some(s), Some(e)) => js_number_value(js_round(days_between(&s, &e)).max(1.0)),
            _ => Value::Null,
        };
        let mut one = Map::new();
        if !field(set, "cpc_bid_micros").is_null() {
            one.insert("cpcBidMicros".into(), cpc_bid_of(set).map_or(Value::Null, js_number_value));
        }
        one.insert("name".into(), json!(text(field(set, "name"))));
        one.insert("days".into(), days);
        let audience = Some(field(set, "audience")).filter(|a| a.is_string()).unwrap_or(field(set, "audience_left_out"));
        if audience.is_string() {
            one.insert("audience".into(), audience.clone());
        }
        one.insert("budget".into(), if field(set, "budget").is_null() { Value::Null } else { budget_of(Some(set)) });
        one.insert("targeting".into(), targeting_of(Some(set)));
        one.insert("conversionLocation".into(), field(set, "conversion_location").as_str().map_or(Value::Null, |c| json!(c)));
        one.insert("placements".into(), if field(set, "placements").is_array() { field(set, "placements").clone() } else { Value::Null });
        one.insert(
            "ads".into(),
            Value::Array(
                ads.iter()
                    .map(|a| {
                        let c = ad_content_of(a);
                        json!({ "name": text(field(a, "name")), "content": { "creatives": c["creatives"], "leadForm": c["leadForm"] } })
                    })
                    .collect(),
            ),
        );
        out.push(Value::Object(one));
    }
    let bid = bidding_of(campaign);
    let mut level = Map::new();
    if madops_base::js::truthy(field(campaign, "bidding")) && bid["strategy"].as_str() != Some("external") {
        level.insert("bidding".into(), bid);
    }
    level.insert("objective".into(), json!(text(field(campaign, "objective"))));
    level.insert("budget".into(), if field(campaign, "budget").is_null() { Value::Null } else { budget_of(Some(campaign)) });
    level.insert("budgetAt".into(), json!(if field(campaign, "budget_at").as_str() == Some("ad-set") { "ad-set" } else { "campaign" }));
    level.insert("shareBudget".into(), json!(field(campaign, "share_budget").as_bool() == Some(true)));
    level.insert("negativeKeywords".into(), campaign_keywords(campaign));
    level.insert("specialAdCategories".into(), if field(campaign, "special_ad_categories").is_array() { field(campaign, "special_ad_categories").clone() } else { json!([]) });
    Ok(json!({ "campaign": level, "adSets": out }))
}

fn impact_of(score: f64) -> &'static str {
    if score < 40.0 {
        "high"
    } else if score < 70.0 {
        "medium"
    } else {
        "low"
    }
}

fn clamp(n: f64) -> f64 {
    js_round(n).clamp(0.0, 100.0)
}

fn part(name: &str, score: f64, reason: String, fix: Value) -> Value {
    json!({ "part": name, "score": js_number_value(score), "reason": reason, "impact": impact_of(score), "fix": fix })
}

fn count(v: &Value) -> usize {
    v.as_array().map_or(0, Vec::len)
}

fn audience_part(campaign: &Row, sets: &[Row], rules: Option<&Value>) -> Value {
    if sets.is_empty() {
        return part("audience", 0.0, "It has no Ad set, so it reaches no one yet.".into(), json!({ "label": "Add an Ad set", "tool": "ad-sets.create", "input": { "adCampaignId": id_of(campaign) } }));
    }
    let takes: Vec<String> = rules.and_then(|r| r["targeting"].as_array()).map(|t| t.iter().map(value_string).collect()).unwrap_or_default();
    let takes_any = |k: &str| takes.iter().any(|t| t == k);
    let mut total = 0.0;
    let mut weakest: Option<&Row> = None;
    let mut weakest_score = 101.0;
    let search = rules.is_some_and(|r| r["search"].as_bool() == Some(true));
    for set in sets {
        let t = targeting_of(Some(set));
        if search && field(set, "outside").as_bool() != Some(true) && !has_keywords(&t) {
            let there = at_network_row(set);
            let how = if there { "add what people search for at its network, or duplicate it and add it to the copy" } else { "add what people search for" };
            let fix = if there { Value::Null } else { json!({ "label": "Add keywords", "tool": "ad-sets.update", "input": { "id": id_of(set) } }) };
            return part("audience", 0.0, format!("\"{}\" has no keywords, so its ads are never shown: {how}.", text(field(set, "name"))), fix);
        }
        let mut s = 25.0;
        if count(&t["countries"]) > 0 || count(&t["places"]) > 0 {
            s += 25.0;
        }
        if t.get("ageMin").is_some() || t.get("ageMax").is_some() || count(&t["genders"]) > 0 {
            s += 15.0;
        }
        if count(&t["interests"]) > 0 || count(&t["keywords"]) > 0 || !(takes_any("interests") || takes_any("keywords")) {
            s += 20.0;
        }
        if field(set, "audience_id").is_string() {
            s += 15.0;
        }
        total += s;
        if s < weakest_score {
            weakest_score = s;
            weakest = Some(set);
        }
    }
    let score = clamp(total / sets.len() as f64);
    let what = weakest.map_or_else(|| "An Ad set".to_owned(), |w| format!("\"{}\"", text(field(w, "name"))));
    let reason = if score >= 70.0 {
        "Its Ad sets say where and whom they reach.".to_owned()
    } else {
        format!("{what} says little about whom it reaches: name places, ages, {} or a custom audience.", if takes_any("keywords") { "keywords" } else { "interests" })
    };
    let fix = match weakest {
        Some(w) if score < 70.0 => json!({ "label": "Refine the audience", "tool": "ad-sets.update", "input": { "id": id_of(w) } }),
        _ => Value::Null,
    };
    part("audience", score, reason, fix)
}

fn per_day(budget: &Value, set: Option<&Row>) -> f64 {
    let amount = number(&budget["amountMicros"]);
    if budget["kind"].as_str() == Some("daily") {
        return amount;
    }
    let starts = set.and_then(|s| iso_or_null(field(s, "starts_at")));
    let ends = set.and_then(|s| iso_or_null(field(s, "ends_at")));
    let days = match (starts, ends) {
        (Some(s), Some(e)) => days_between(&s, &e).max(1.0),
        _ => 30.0,
    };
    amount / days
}

fn budget_part(campaign: &Row, sets: &[Row], rules: Option<&Value>) -> Value {
    let least = rules.and_then(|r| r["minDailyBudgetMicros"].as_f64()).unwrap_or(1_000_000.0).max(1.0);
    let on_sets = field(campaign, "budget_at").as_str() == Some("ad-set");
    let daily = if on_sets {
        sets.iter().map(|s| if field(s, "budget").is_null() { 0.0 } else { per_day(&budget_of(Some(s)), Some(s)) }).sum()
    } else {
        per_day(&budget_of(Some(campaign)), sets.first())
    };
    let score = clamp(((daily / least) / 10.0) * 100.0);
    let reason = if score >= 70.0 {
        "Its budget gives the network room to learn who responds.".to_owned()
    } else {
        format!(
            "It spends about {} a day, close to the network's least of {}: too little for the network to learn who responds.",
            to_fixed(daily / 1_000_000.0, 2),
            to_fixed(least / 1_000_000.0, 2)
        )
    };
    let fix = if score >= 70.0 {
        Value::Null
    } else if on_sets {
        sets.first().map_or(Value::Null, |s| json!({ "label": "Increase the budget", "tool": "ad-sets.update", "input": { "id": id_of(s) } }))
    } else {
        json!({ "label": "Increase the budget", "tool": "ad-campaigns.update", "input": { "id": id_of(campaign) } })
    };
    part("budget", score, reason, fix)
}

fn creative_part(sets: &[Row], ads: &[Row], rules: Option<&Value>) -> Value {
    if ads.is_empty() {
        let input = sets.first().map_or_else(|| json!({}), |s| json!({ "adSetId": id_of(s) }));
        return part("creative", 0.0, "It has no ad yet.".into(), json!({ "label": "Add an ad", "tool": "ads.create", "input": input }));
    }
    let words_only = rules.is_some_and(|r| r["search"].as_bool() == Some(true));
    let least_headlines = rules.and_then(|r| r["headlines"]["min"].as_f64()).unwrap_or(1.0);
    let mut total = 0.0;
    let mut weakest: Option<&Row> = None;
    let mut weakest_score = 101.0;
    let (mut pictures, mut links) = (true, true);
    for ad in ads {
        let content = ad_content_of(ad);
        let creatives: Vec<Value> = content["creatives"].as_object().map(|c| c.values().cloned().collect()).unwrap_or_default();
        let mut s = 0.0;
        for c in &creatives {
            let filled = |k: &str| !js_trim(c[k].as_str().unwrap_or("")).is_empty();
            let mut one = if filled("headline") && filled("text") { 40.0 } else { 0.0 };
            let picture = !c["mediaUrl"].is_null() || count(&c["cards"]) > 0;
            pictures &= picture;
            links &= !c["link"].is_null();
            if picture || words_only {
                one += 20.0;
            }
            if !c["link"].is_null() {
                one += 10.0;
            }
            if !c["callToAction"].is_null() || words_only {
                one += 10.0;
            }
            let more = count(&c["moreHeadlines"]) as f64;
            if more > 0.0 || least_headlines <= 1.0 + more {
                one += 10.0;
            }
            if count(&c["moreTexts"]) > 0 || count(&c["descriptions"]) > 0 {
                one += 10.0;
            }
            s += one;
        }
        let score = if creatives.is_empty() { 0.0 } else { s / creatives.len() as f64 };
        total += score;
        if score < weakest_score {
            weakest_score = score;
            weakest = Some(ad);
        }
    }
    let score = clamp(total / ads.len() as f64);
    let reason = if score >= 70.0 {
        match (pictures, links) {
            (true, true) => "Its ads carry a picture, a link and words to mix.",
            (true, false) => "Its ads carry a picture and words to mix.",
            (false, true) => "Its ads carry a link and words to mix.",
            (false, false) => "Its ads carry words to mix.",
        }
        .to_owned()
    } else {
        let wants = if words_only { "a link and more headlines and texts" } else { "a picture, a link, a call to action and a second headline or text" };
        format!("\"{}\" is thin: give it {wants} for the network to try.", weakest.map(|w| text(field(w, "name"))).unwrap_or_default())
    };
    let fix = match weakest {
        Some(w) if score < 70.0 => json!({ "label": "Improve the creative", "tool": "ads.update", "input": { "id": id_of(w) } }),
        _ => Value::Null,
    };
    part("creative", score, reason, fix)
}

fn unique_tags(tags: Option<&Value>) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for t in tags.and_then(Value::as_array).cloned().unwrap_or_default() {
        if !out.contains(&t) {
            out.push(t);
        }
    }
    out
}

async fn ad_campaigns_score(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let (campaign, account) = ad_campaign_here(&ctx, db, &place, &nets, &value_string(&input["id"]), false).await?;
    let rules = nets.get(&value_string(field(&account, "network"))).map(|n| n.fact("rules").clone());
    let mut params = place_params(&place);
    params.push(Param::from(id_of(&campaign)));
    let sets = rows_of(&db.query("SELECT * FROM ad_sets WHERE sub_account_id = $1 AND account_id = $2 AND ad_campaign_id = $3 AND deleted_at IS NULL ORDER BY created_at, id", &params).await?);
    let ads = rows_of(
        &db.query(
            "SELECT c.* FROM campaigns c JOIN ads a ON a.sub_account_id = c.sub_account_id AND a.account_id = c.account_id AND a.id = c.id
          JOIN ad_sets s ON s.sub_account_id = a.sub_account_id AND s.account_id = a.account_id AND s.id = a.ad_set_id
          WHERE a.sub_account_id = $1 AND a.account_id = $2 AND s.ad_campaign_id = $3 AND s.deleted_at IS NULL AND c.deleted_at IS NULL ORDER BY c.created_at, c.id",
            &params,
        )
        .await?,
    );
    let parts = vec![audience_part(&campaign, &sets, rules.as_ref()), budget_part(&campaign, &sets, rules.as_ref()), creative_part(&sets, &ads, rules.as_ref())];
    let sum: f64 = parts.iter().map(|p| number(&p["score"])).sum();
    let mut to_fix: Vec<Value> = parts.iter().filter(|p| !p["fix"].is_null()).cloned().collect();
    to_fix.sort_by(|a, b| number(&a["score"]).total_cmp(&number(&b["score"])));
    Ok(json!({ "score": js_number_value(clamp(sum / parts.len() as f64)), "parts": parts, "toFix": to_fix }))
}

async fn ad_templates_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let (campaign, account) = ad_campaign_here(&ctx, db, &place, &nets, &value_string(&input["adCampaignId"]), false).await?;
    let definition = tree_of(db, &place, &campaign, &account).await?;
    let row = insert_row(
        db,
        &place,
        &AD_TEMPLATE,
        &obj(vec![
            ("id", json!(madops_base::ids::new_id())),
            ("name", input["name"].clone()),
            ("network", field(&account, "network").clone()),
            ("objective", field(&campaign, "objective").clone()),
            ("category", input.get("category").cloned().unwrap_or(Value::Null)),
            ("tags", Value::Array(unique_tags(input.get("tags")))),
            ("definition", definition),
            ("created_by", json!(principal_of(&ctx))),
        ]),
    )
    .await?;
    log_change(&ctx, &AD_TEMPLATE, None, &row);
    Ok(template_out(&row))
}

async fn ad_templates_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let deleted = input.get("deleted").and_then(Value::as_bool);
    let Some(before) = load_row(db, &place, &AD_TEMPLATE, &value_string(&input["id"]), true).await?.filter(|b| field(b, "deleted_at").is_null() || deleted == Some(false)) else {
        return Err(not_found().into());
    };
    let mut values = Row::new();
    for key in ["name", "category", "favorite"] {
        if let Some(v) = input.get(key) {
            values.insert(key.into(), v.clone());
        }
    }
    if input.get("tags").is_some() {
        values.insert("tags".into(), Value::Array(unique_tags(input.get("tags"))));
    }
    if let Some(deleted) = deleted {
        let at = if deleted {
            match field(&before, "deleted_at") {
                Value::Null => json!(iso_ms(ctx.now())),
                v => v.clone(),
            }
        } else {
            Value::Null
        };
        values.insert("deleted_at".into(), at);
    }
    let (row, changed) = change_row(&ctx, db, &place, &AD_TEMPLATE, &before, &values, false).await?;
    let out = template_out(&with_uses(&row, uses_of(db, &place, &id_of(&row)).await?));
    Ok(if changed { out } else { kept(&ctx, out) })
}

async fn ad_templates_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mut params = place_params(&place);
    for key in ["network", "objective", "category", "favorite"] {
        params.push(Param::from_value(input.get(key).unwrap_or(&Value::Null)));
    }
    let found = rows_of(
        &db.query(
            "SELECT t.*, (SELECT count(*)::int FROM ad_campaigns c WHERE c.sub_account_id = t.sub_account_id AND c.account_id = t.account_id AND c.template_id = t.id AND c.deleted_at IS NULL) AS uses
           FROM ad_templates t WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL
           AND ($3::text IS NULL OR network = $3) AND ($4::text IS NULL OR objective = $4) AND ($5::text IS NULL OR category = $5)
           AND ($6::boolean IS NULL OR favorite = $6)
         ORDER BY uses DESC, created_at DESC, id DESC LIMIT 200",
            &params,
        )
        .await?,
    );
    let all = rows_of(
        &db.query(
            "SELECT category, count(*)::int AS count FROM ad_templates WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND category IS NOT NULL GROUP BY category ORDER BY category",
            &place_params(&place),
        )
        .await?,
    );
    let (query, category, source) = (input.get("query").and_then(Value::as_str), input.get("category").and_then(Value::as_str), input.get("source").and_then(Value::as_str));
    let shown: Vec<&Row> = found.iter().filter(|row| card_matches(&template_card(row), query, category, source)).collect();
    Ok(json!({
        "templates": shown.iter().map(|r| template_out(r)).collect::<Vec<_>>(),
        "categories": all.iter().map(|c| json!({ "name": field(c, "category"), "count": js_number_value(number(field(c, "count"))) })).collect::<Vec<_>>(),
        "cards": shown.iter().map(|r| card_json(&template_card(r))).collect::<Vec<_>>(),
        "nextCursor": null,
    }))
}

async fn ad_templates_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some(row) = load_row(db, &place, &AD_TEMPLATE, &value_string(&input["id"]), false).await?.filter(|r| field(r, "deleted_at").is_null()) else {
        return Err(not_found().into());
    };
    Ok(template_out(&with_uses(&row, uses_of(db, &place, &id_of(&row)).await?)))
}

async fn ad_templates_copy(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let tags = Value::Array(unique_tags(input.get("tags")));
    let Some(into) = input.get("into").and_then(Value::as_str) else {
        let row = insert_row(
            db,
            &place,
            &AD_TEMPLATE,
            &obj(vec![
                ("id", json!(madops_base::ids::new_id())),
                ("name", input["name"].clone()),
                ("network", input["network"].clone()),
                ("objective", input["objective"].clone()),
                ("category", input.get("category").cloned().unwrap_or(Value::Null)),
                ("tags", tags),
                ("definition", input["definition"].clone()),
                ("created_by", json!(principal_of(&ctx))),
            ]),
        )
        .await?;
        log_change(&ctx, &AD_TEMPLATE, None, &row);
        return Ok(template_out(&row));
    };
    let Some(before) = load_row(db, &place, &AD_TEMPLATE, into, true).await?.filter(|b| field(b, "deleted_at").is_null()) else {
        return Err(not_found().into());
    };
    let mut values = obj(vec![("name", input["name"].clone()), ("network", input["network"].clone()), ("objective", input["objective"].clone())]);
    if let Some(category) = input.get("category") {
        values.insert("category".into(), category.clone());
    }
    if input.get("tags").is_some() {
        values.insert("tags".into(), tags);
    }
    values.insert("definition".into(), input["definition"].clone());
    let (row, changed) = change_row(&ctx, db, &place, &AD_TEMPLATE, &before, &values, false).await?;
    let out = template_out(&with_uses(&row, uses_of(db, &place, &id_of(&row)).await?));
    Ok(if changed { out } else { kept(&ctx, out) })
}

async fn ad_templates_use(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let Some(template) = load_row(db, &place, &AD_TEMPLATE, &value_string(&input["id"]), false).await?.filter(|t| field(t, "deleted_at").is_null()) else {
        return Err(not_found().into());
    };
    let account = ad_account_here(&ctx, db, &place, &nets, &value_string(&input["adAccountId"]), false).await?;
    let network = value_string(field(&account, "network"));
    let rules = nets.get(&network).map(|n| n.fact("rules").clone());
    let d = field(&template, "definition").clone();
    let objective = value_string(&d["campaign"]["objective"]);
    let listed = |list: &Value, item: &str| list.as_array().is_some_and(|l| l.iter().any(|x| x.as_str() == Some(item)));
    if let Some(rules) = &rules
        && !listed(&rules["objectives"], &objective)
    {
        return Err(invalid("adAccountId", format!("The template's goal ({objective}) is not one this ad account's network takes.")).into());
    }
    let same_network = field(&template, "network") == field(&account, "network");
    let set_levels = rules.as_ref().map_or(false, |r| match r.get("budgetLevels") {
        None | Some(Value::Null) => false,
        Some(levels) => listed(levels, "ad-set"),
    });
    let budget_at = if d["campaign"]["budgetAt"].as_str() == Some("ad-set") && set_levels { "ad-set" } else { "campaign" };
    let sets = d["adSets"].as_array().cloned().unwrap_or_default();
    let first_set_budget = sets.iter().find(|s| !s["budget"].is_null() || s.get("budget").is_none()).map(|s| s["budget"].clone()).unwrap_or(Value::Null);
    let google = network == "google-ads";
    let or_null = |v: &Value| if v.is_null() { None } else { Some(v.clone()) };
    let takes_keywords = rules.as_ref().is_some_and(|r| listed(&r["targeting"], "keywords"));
    let allowed = rules.as_ref().map(|r| r["specialAdCategories"].clone()).unwrap_or(Value::Null);
    let special: Vec<Value> = d["campaign"]["specialAdCategories"].as_array().cloned().unwrap_or_default().into_iter().filter(|c| listed(&allowed, &value_string(c))).collect();
    let campaign = insert_ad_campaign(
        &ctx,
        db,
        &place,
        NewCampaign {
            ad_account_id: id_of(&account),
            name: input.get("name").and_then(Value::as_str).map_or_else(|| text(field(&template, "name")), str::to_owned),
            objective: objective.clone(),
            budget: if budget_at == "campaign" { or_null(&d["campaign"]["budget"]).unwrap_or_else(|| first_set_budget.clone()) } else { Value::Null },
            notes: None,
            extra: obj(vec![
                ("bidding", if google { or_null(&d["campaign"]["bidding"]).unwrap_or(Value::Null) } else { Value::Null }),
                ("negative_keywords", if takes_keywords { or_null(&d["campaign"]["negativeKeywords"]).unwrap_or_else(|| json!([])) } else { json!([]) }),
                ("template_id", json!(id_of(&template))),
                ("budget_at", json!(budget_at)),
                ("share_budget", json!(budget_at == "ad-set" && d["campaign"]["shareBudget"].as_bool() == Some(true))),
                ("special_ad_categories", Value::Array(special)),
            ]),
        },
    )
    .await?;
    let zone = zone_of(&account);
    let first_day = wall_clock::add_days(wall_clock::date_of(ctx.now(), &zone).as_str(), 1);
    let tomorrow = wall_clock::instant_at(first_day.as_str(), "09:00", &zone);
    let mut ad_set_ids: Vec<String> = Vec::new();
    let mut ad_ids: Vec<String> = Vec::new();
    for s in &sets {
        let t = s["targeting"].clone();
        let targeting = if same_network {
            t
        } else {
            Value::Object(t.as_object().cloned().unwrap_or_default().into_iter().filter(|(k, _)| !matches!(k.as_str(), "places" | "languages" | "interests")).collect())
        };
        let ends_at = match &s["days"] {
            Value::Null if s.get("days").is_some() => Value::Null,
            Value::Number(days) if google => json!(iso_ms(wall_clock::start_of_day(wall_clock::add_days(first_day.as_str(), days.as_f64().unwrap_or(1.0) as i64).as_str(), &zone) - 1)),
            Value::Number(days) => json!(iso_ms(tomorrow + (days.as_f64().unwrap_or(0.0) * 86_400_000.0) as i64)),
            _ => return Err(Error::other("Invalid time value")),
        };
        let set = insert_ad_set(
            &ctx,
            db,
            &place,
            &campaign,
            NewSet {
                name: value_string(&s["name"]),
                audience_id: Value::Null,
                page_ref: Value::Null,
                starts_at: json!(iso_ms(tomorrow)),
                ends_at,
                targeting,
                extra: obj(vec![
                    ("audience_left_out", json!(s["audience"].as_str())),
                    ("cpc_bid_micros", if google { or_null(&s["cpcBidMicros"]).unwrap_or(Value::Null) } else { Value::Null }),
                    ("budget", if budget_at == "ad-set" { or_null(&s["budget"]).unwrap_or_else(|| d["campaign"]["budget"].clone()) } else { Value::Null }),
                    ("conversion_location", if same_network { s["conversionLocation"].clone() } else { Value::Null }),
                    ("placements", if same_network { s["placements"].clone() } else { Value::Null }),
                ]),
            },
        )
        .await?;
        ad_set_ids.push(id_of(&set));
        for a in s["ads"].as_array().cloned().unwrap_or_default() {
            let id = madops_base::ids::new_id();
            let mut content = Map::new();
            content.insert("adAccountId".into(), json!(id_of(&account)));
            content.extend(a["content"].as_object().cloned().unwrap_or_default());
            let row = insert_row(
                db,
                &place,
                &CAMPAIGN,
                &obj(vec![
                    ("id", json!(id)),
                    ("type", json!("ad")),
                    ("name", a["name"].clone()),
                    ("status", json!("draft")),
                    ("scheduled_at", field(&set, "starts_at").clone()),
                    ("ends_at", field(&set, "ends_at").clone()),
                    ("content", Value::Object(content)),
                    ("tags", json!([])),
                    ("notes", json!(format!("Started from the template \"{}\".", text(field(&template, "name"))))),
                    ("created_by", json!(principal_of(&ctx))),
                ]),
            )
            .await?;
            log_change(&ctx, &CAMPAIGN, None, &row);
            let ad = insert_row(db, &place, &AD, &obj(vec![("id", json!(id)), ("ad_account_id", json!(id_of(&account))), ("ad_set_id", json!(id_of(&set))), ("delivery", json!("draft"))])).await?;
            log_change(&ctx, &AD, None, &ad);
            ad_ids.push(id);
        }
    }
    ctx.activity.event(BusinessEventInput::new("marketing.ad-template.used", obj(vec![("templateId", json!(id_of(&template))), ("adCampaignId", json!(id_of(&campaign)))])));
    Ok(json!({ "adCampaignId": id_of(&campaign), "adSetIds": ad_set_ids, "adIds": ad_ids }))
}

pub fn ad_template_undo() -> ObjectUndo {
    undo_target(&AD_TEMPLATE)
}

pub fn studio_tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "ad-campaigns.score",
            title: "Score an Ad campaign's chances",
            description: "Guidance at review, not a forecast: scores an Ad campaign's audience (how its Ad sets say whom they reach), budget (its day's spend against the network's least) and creative (each ad's picture, link, call to action and variants), each 0 to 100 with its reason, impact and the tool that fixes it, and lists what to fix first.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("score", z::number().int()), ("parts", z::array(z::object([("part", z::enumeration(&["audience", "budget", "creative"])), ("score", z::number().int().describe("0 to 100.")), ("reason", z::string()), ("impact", z::enumeration(&["high", "medium", "low"])), ("fix", z::object([("label", z::string()), ("tool", z::string()), ("input", z::record(z::string(), z::unknown()))]).nullable())]))), ("toFix", z::array(z::object([("part", z::enumeration(&["audience", "budget", "creative"])), ("score", z::number().int().describe("0 to 100.")), ("reason", z::string()), ("impact", z::enumeration(&["high", "medium", "low"])), ("fix", z::object([("label", z::string()), ("tool", z::string()), ("input", z::record(z::string(), z::unknown()))]).nullable())])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An Ad campaign and its use of a template stay in their Sub-account; the template itself is copied through ad-templates.get and ad-templates.copy.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(ad_campaigns_score),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ad-templates.create",
            title: "Keep an Ad campaign as a template",
            description: "Keeps an Ad campaign's whole tree as a template to start others from (ad-templates.use): its goal, budget and special categories, each Ad set's length, budget, targeting, conversion location and placements, and each ad's words, pictures and lead form. Nothing naming its ad account is kept (custom audiences, pages, Instagram accounts, a page's existing forms).",
            input: z::object([("adCampaignId", ID.clone()), ("name", z::string().trim().min(1).max(200)), ("category", z::string().trim().min(1).max(60).optional().describe("Such as Dentist, Restaurant or Real estate.")), ("tags", z::array(z::string().trim().min(1).max(50)).max(20).optional())]),
            output: z::object([("id", ID.clone()), ("name", z::string()), ("network", z::string().describe("The network it was made on; its targeting by ids holds there only.")), ("objective", z::string()), ("category", z::string().nullable()), ("tags", z::array(z::string())), ("favorite", z::boolean()), ("uses", z::number().int().describe("How many Ad campaigns were started from it.")), ("adSets", z::number().int()), ("ads", z::number().int()), ("definition", z::unknown().describe("The Ad campaign's settings, each Ad set's (its length in days, not dates), and each ad's words, pictures and lead form.")), ("createdAt", instant())]),
            tables: vec!["ad_templates"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "marketing", action: RoleAction::Create },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An Ad campaign and its use of a template stay in their Sub-account; the template itself is copied through ad-templates.get and ad-templates.copy.") },
            examples: vec![json!({ "adCampaignId": EXAMPLE_ID, "name": "New patient check-up", "category": "Dentist" })],
            handler: handler(ad_templates_create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ad-templates.update",
            title: "Change an ad template",
            description: "Renames an ad template, sets its category, tags or favourite mark, or puts it in the trash (deleted true); undo puts it back.",
            input: z::object([("id", ID.clone()), ("name", z::string().trim().min(1).max(200).optional()), ("category", z::string().trim().min(1).max(60).nullable().optional()), ("tags", z::array(z::string().trim().min(1).max(50)).max(20).optional()), ("favorite", z::boolean().optional()), ("deleted", z::boolean().optional())]),
            output: z::object([("id", ID.clone()), ("name", z::string()), ("network", z::string().describe("The network it was made on; its targeting by ids holds there only.")), ("objective", z::string()), ("category", z::string().nullable()), ("tags", z::array(z::string())), ("favorite", z::boolean()), ("uses", z::number().int().describe("How many Ad campaigns were started from it.")), ("adSets", z::number().int()), ("ads", z::number().int()), ("definition", z::unknown().describe("The Ad campaign's settings, each Ad set's (its length in days, not dates), and each ad's words, pictures and lead form.")), ("createdAt", instant())]),
            tables: vec!["ad_templates"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "marketing", action: RoleAction::Edit },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An Ad campaign and its use of a template stay in their Sub-account; the template itself is copied through ad-templates.get and ad-templates.copy.") },
            examples: vec![json!({ "id": EXAMPLE_ID, "favorite": true })],
            handler: handler(ad_templates_update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ad-templates.list",
            title: "List ad templates",
            description: "The Sub-account's ad templates, by network, goal, category, favourites or words in their names, most used first, also as template cards (cards).",
            input: z::object([("network", z::string().min(1).max(63).optional()), ("objective", z::string().min(1).max(60).optional()), ("favorite", z::boolean().optional()), ("query", z::string().trim().max(200).optional().describe("Words in the template's name or description.")), ("category", z::string().trim().min(1).max(100).optional().describe("One category, as cards name it.")), ("source", z::enumeration(&["built-in", "saved", "shared-item"]).optional().describe("built-in (ours), saved (made here) or shared-item (the Account's).")), ("cursor", z::string().max(1000).optional().describe("nextCursor of the page before."))]),
            output: z::object([("templates", z::array(z::object([("id", ID.clone()), ("name", z::string()), ("network", z::string().describe("The network it was made on; its targeting by ids holds there only.")), ("objective", z::string()), ("category", z::string().nullable()), ("tags", z::array(z::string())), ("favorite", z::boolean()), ("uses", z::number().int().describe("How many Ad campaigns were started from it.")), ("adSets", z::number().int()), ("ads", z::number().int()), ("definition", z::unknown().describe("The Ad campaign's settings, each Ad set's (its length in days, not dates), and each ad's words, pictures and lead form.")), ("createdAt", instant())]))), ("categories", z::array(z::object([("name", z::string()), ("count", z::number().int())]))), ("cards", z::array(z::object([("id", z::string()), ("type", z::enumeration(&["funnel", "website", "store", "webinar", "blog", "form", "survey", "quiz", "email", "social", "ad", "whatsapp", "snippet", "document", "invoice", "estimate", "project", "workflow", "dashboard", "review-widget", "certificate", "custom-object", "snapshot-starter", "page-starter"])), ("name", z::string()), ("description", z::string().nullable()), ("category", z::string().nullable()), ("tags", z::array(z::string())), ("source", z::enumeration(&["built-in", "saved", "shared-item"])), ("updatedAt", z::string().nullable()), ("preview", z::discriminated_union("kind", vec![z::object([("kind", z::literal(json!("none")))]), z::object([("kind", z::literal(json!("text"))), ("text", z::string())]), z::object([("kind", z::literal(json!("frame"))), ("url", z::string())]), z::object([("kind", z::literal(json!("image"))), ("url", z::string())])])), ("saved", z::object([("by", z::string().nullable()), ("from", z::string().nullable())]).nullable().optional())]))), ("nextCursor", z::string().nullable())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An Ad campaign and its use of a template stay in their Sub-account; the template itself is copied through ad-templates.get and ad-templates.copy.") },
            examples: vec![json!({  }), json!({ "category": "Dentist" })],
            handler: handler(ad_templates_list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ad-templates.get",
            title: "Get an ad template",
            description: "One ad template: its network, goal, category, tags and the tree it starts an Ad campaign with. One in the trash is not found.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("id", ID.clone()), ("name", z::string()), ("network", z::string().describe("The network it was made on; its targeting by ids holds there only.")), ("objective", z::string()), ("category", z::string().nullable()), ("tags", z::array(z::string())), ("favorite", z::boolean()), ("uses", z::number().int().describe("How many Ad campaigns were started from it.")), ("adSets", z::number().int()), ("ads", z::number().int()), ("definition", z::unknown().describe("The Ad campaign's settings, each Ad set's (its length in days, not dates), and each ad's words, pictures and lead form.")), ("createdAt", instant())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "copy", shared_items: "not-applicable", reason: Some("Snapshots copy ad templates; Shared items do not link them yet.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(ad_templates_get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ad-templates.copy",
            title: "Make an ad template from a definition",
            description: "Makes an ad template from a definition as ad-templates.get answers one (its network, goal, category, tags and tree), as a Snapshot places one in a Sub-account; with into, changes that ad template to match it instead, keeping its id, its favourite mark and the Ad campaigns started from it. With into it needs edit in Marketing, as ad-templates.update does. Nothing in a tree names an ad account, so it needs nothing chosen here; it is used on one of this Sub-account's ad accounts (ad-templates.use).",
            input: z::object([("name", z::string().trim().min(1).max(200)), ("network", z::string().trim().min(1).max(63)), ("objective", z::string().trim().min(1).max(60)), ("category", z::string().trim().min(1).max(60).nullable().optional()), ("tags", z::array(z::string().trim().min(1).max(50)).max(20).optional()), ("definition", z::object([("campaign", z::object([("bidding", bidding().optional()), ("negativeKeywords", z::array(keyword()).optional()), ("objective", z::string().min(1).max(60)), ("budget", z::object([("kind", z::enumeration(&["daily", "lifetime"])), ("amountMicros", z::number().int().gt(0).lte(1000000000000000.0).describe("In micros of the ad account's currency: 20,000,000 is 20."))]).nullable()), ("budgetAt", z::enumeration(&["campaign", "ad-set"])), ("shareBudget", z::boolean()), ("specialAdCategories", z::array(z::string().max(60)).max(10))])), ("adSets", z::array(z::object([("name", z::string().trim().min(1).max(200)), ("cpcBidMicros", bid_micros().nullable().optional()), ("audience", z::string().max(200).optional().describe("The name of the custom audience it had, which stays with its ad account: one made from the template asks for its own.")), ("days", z::number().int().gte(1).lte(3650).nullable()), ("budget", z::object([("kind", z::enumeration(&["daily", "lifetime"])), ("amountMicros", z::number().int().gt(0).lte(1000000000000000.0).describe("In micros of the ad account's currency: 20,000,000 is 20."))]).nullable()), ("targeting", z::object([("countries", z::array(z::string().regex("^[A-Z]{2}$", None)).max(250).optional().describe("ISO country codes, such as US or GB.")), ("ageMin", z::number().int().gte(13).lte(65).optional()), ("ageMax", z::number().int().gte(13).lte(65).optional()), ("keywords", z::array(set_keyword()).max(200).optional().describe("Google search keywords. A string is a positive broad match.")), ("places", z::array(z::object([("ref", z::string().min(1).max(200)), ("name", z::string().max(300)), ("kind", z::string().max(60).optional()), ("exclude", z::boolean().optional())])).max(200).optional().describe("Regions, cities or postcodes by the network's ids (ad-targeting.search), each reached or left out (exclude).")), ("genders", z::array(z::enumeration(&["male", "female"])).max(2).optional().describe("Both, or neither, for everyone.")), ("languages", z::array(z::object([("ref", z::string().min(1).max(200)), ("name", z::string().max(300))])).max(50).optional()), ("interests", z::array(z::object([("ref", z::string().min(1).max(200)), ("name", z::string().max(300))])).max(200).optional())]).describe("Who it reaches beyond a custom audience, by the parts its network takes (ad-accounts.networks' rules.targeting).")), ("conversionLocation", z::string().max(60).nullable()), ("placements", z::array(z::string().max(60)).max(50).nullable()), ("ads", z::array(z::object([("name", z::string().trim().min(1).max(200)), ("content", z::object([("creatives", z::record(z::string().max(60), z::object([("headline", z::string().max(500)), ("text", z::string().max(5000)), ("mediaUrl", z::url().max(2000).nullable().optional()), ("link", z::url().max(2000).nullable().optional()), ("callToAction", z::string().max(60).nullable().optional()), ("moreHeadlines", z::array(z::string().max(500)).max(20).optional().describe("More headlines the network mixes with the first, where its rules take them (Google's search ads need 3 in all).")), ("moreTexts", z::array(z::string().max(5000)).max(10).optional().describe("More texts the network mixes with the first, where its rules take them (Google: 2 to 4 in all).")), ("descriptions", z::array(z::string().max(1000)).max(10).optional().describe("Descriptions beside the headlines (Meta's link description), where its rules take them.")), ("cards", z::array(z::object([("mediaUrl", z::url().max(2000).nullable().optional()), ("headline", z::string().max(500)), ("description", z::string().max(1000).nullable().optional()), ("link", z::url().max(2000).nullable().optional())])).max(10).optional().describe("A carousel: its cards in order, each a picture with its own headline, description and link, where the network's rules take one; a single picture when absent."))]))), ("leadForm", z::object([("name", z::string().trim().min(1).max(200)), ("businessName", z::string().trim().min(1).max(25).optional()), ("callToAction", z::object([("type", z::string().trim().min(1).max(50)), ("description", z::string().trim().min(1).max(30))]).optional()), ("questions", z::array(z::string().trim().min(1).max(200)).min(1).max(20).describe("Such as full_name, email, phone_number, or a question of your own.")), ("consentWording", z::string().max(2000).nullable().optional().describe("Marketing consent wording the form shows; an answer that accepts it is recorded in the consent ledger.")), ("formType", z::enumeration(&["more-volume", "higher-intent"]).optional().describe("higher-intent adds a step where the person reviews their answers before sending.")), ("greeting", z::object([("headline", z::string().trim().min(1).max(60)), ("description", z::string().max(2000))]).nullable().optional()), ("privacyPolicy", z::object([("url", z::url().max(2000)), ("linkText", z::string().trim().max(70).nullable().optional())]).nullable().optional().describe("The business's privacy policy; the ad's link when absent.")), ("thankYou", z::object([("headline", z::string().trim().min(1).max(60)), ("description", z::string().max(2000)), ("callToAction", z::enumeration(&["view-website", "call-business", "download"])), ("buttonText", z::string().trim().min(1).max(60)), ("link", z::string().max(2000).nullable().optional().describe("The website or download address, or the phone number to call."))]).nullable().optional())]).nullable())]))])).max(50))])).max(50))])), ("into", ID.clone().optional().describe("An ad template of this Sub-account to change to match the definition, instead of making one."))]),
            output: z::object([("id", ID.clone()), ("name", z::string()), ("network", z::string().describe("The network it was made on; its targeting by ids holds there only.")), ("objective", z::string()), ("category", z::string().nullable()), ("tags", z::array(z::string())), ("favorite", z::boolean()), ("uses", z::number().int().describe("How many Ad campaigns were started from it.")), ("adSets", z::number().int()), ("ads", z::number().int()), ("definition", z::unknown().describe("The Ad campaign's settings, each Ad set's (its length in days, not dates), and each ad's words, pictures and lead form.")), ("createdAt", instant())]),
            tables: vec!["ad_templates"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "marketing", action: RoleAction::Create },
            needs: vec![ToolNeed { action: RoleAction::Edit, module: None, for_: "changing an ad template (into)", when: Some(Arc::new(|input: &Value| input.get("into").is_some())) }],
            copy: CopyRule { snapshots: "copy", shared_items: "not-applicable", reason: Some("Snapshots copy ad templates; Shared items do not link them yet.") },
            examples: vec![json!({ "name": "New patient check-up", "network": "meta", "objective": "leads", "category": "Dentist", "definition": { "campaign": { "objective": "leads", "budget": { "kind": "daily", "amountMicros": 20000000 }, "budgetAt": "campaign", "shareBudget": false, "specialAdCategories": [] }, "adSets": [{ "name": "Locals", "days": 14, "budget": null, "targeting": { "countries": ["GB"] }, "conversionLocation": null, "placements": null, "ads": [{ "name": "Check-up offer", "content": { "creatives": {  }, "leadForm": null } }] }] } })],
            handler: handler(ad_templates_copy),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ad-templates.use",
            title: "Start an Ad campaign from a template",
            description: "Starts a draft Ad campaign on an ad account from an ad template, every level filled: its Ad sets start tomorrow for the length they had, and its ads hold the template's words, pictures and lead forms. Targeting by a network's own ids is kept only on the network the template was made on. Nothing reaches the network until an ad is published.",
            input: z::object([("id", ID.clone()), ("adAccountId", ID.clone()), ("name", z::string().trim().min(1).max(200).optional())]),
            output: z::object([("adCampaignId", ID.clone()), ("adSetIds", z::array(ID.clone())), ("adIds", z::array(ID.clone()))]),
            tables: vec!["ad_campaigns", "ad_sets", "campaigns", "ads", "ad_templates"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "marketing", action: RoleAction::Create },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An Ad campaign and its use of a template stay in their Sub-account; the template itself is copied through ad-templates.get and ad-templates.copy.") },
            examples: vec![json!({ "id": EXAMPLE_ID, "adAccountId": EXAMPLE_ID })],
            handler: handler(ad_templates_use),
            ..Tool::default()
        }),
    ]
}
