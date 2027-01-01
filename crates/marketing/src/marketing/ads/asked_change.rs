// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;

use madops_base::context::{BusinessEventInput, Ctx};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::record::{Place, invalid};
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};

use crate::ad_bidding::{bidding_of, cpc_bid_of, network_bidding};
use crate::ad_keywords::{keyword, set_keyword};
use crate::marketing::ads::ads::creatives_of;
use crate::marketing::ads::audiences::AUDIENCE;
use crate::marketing::ads::common::{AD, AD_ACCOUNT, ad_row};
use crate::marketing::ads::levels::{AdLevels, Level, budget_of, effective_content, levels_of_ad, targeting_of};
use crate::marketing::ads::publish_intent::{intent_of, unsure_of};
use crate::marketing::approval_state::{APPROVAL, ask_again, refresh_client_review, share_review_attention, waiting_request};
use crate::marketing::common::{CAMPAIGN, instant};
use crate::marketing::email_campaigns::email_shown;
use crate::marketing::posts::reopened;
use crate::objects::{Row, change_row, field, id_of, iso_or_null, js_number_value, load_row, number, obj, rows_of, same_stored, sha256_hex, text};

fn words() -> Schema {
    z::record(z::string(), z::object([("headline", z::string()), ("text", z::string()), ("mediaUrl", z::string().nullable()), ("link", z::string().nullable()), ("callToAction", z::string().nullable()), ("moreHeadlines", z::array(z::string()).optional()), ("moreTexts", z::array(z::string()).optional()), ("descriptions", z::array(z::string()).optional()), ("cards", z::array(z::object([("mediaUrl", z::string().nullable()), ("headline", z::string()), ("description", z::string().nullable()), ("link", z::string().nullable())])).optional())]))
}

pub fn asked_change() -> Schema {
    z::object([("creatives", words().nullable()), ("budget", z::object([("kind", z::enumeration(&["daily", "lifetime"])), ("amountMicros", z::number())]).nullable()), ("endsAt", instant().nullable().optional()), ("bidding", network_bidding().nullable()), ("cpcBidMicros", z::number().nullable().optional().describe("Null takes the bid off."))])
        .nullable()
        .describe("A change of what its client approved, which waits for the client's approval, then for ads.publish; what runs stays as it is until then.")
}

fn waits(ad: &Row) -> Map<String, Value> {
    field(ad, "asked_change").as_object().cloned().unwrap_or_default()
}

pub struct Ask {
    pub under: String,
    pub tool: &'static str,
    pub input: Value,
}

impl Ask {
    pub fn new(under: &str, tool: &'static str, id: &str, mut input: Map<String, Value>) -> Self {
        input.insert("id".into(), json!(id));
        Self { under: under.to_owned(), tool, input: Value::Object(input) }
    }

    pub fn of_level(level: Level, row: &Row, mut ask: Map<String, Value>, network: &str) -> Vec<Self> {
        let (id, tool) = (id_of(row), if level == Level::Campaign { "ad-campaigns.update" } else { "ad-sets.update" });
        let end = if network == "google-ads" && level == Level::AdSet { ask.remove("endsAt") } else { None };
        let end = end.map(|end| Self::new(&text(field(row, "ad_campaign_id")), tool, &id, obj(vec![("endsAt", end)])));
        [Self::new(&id, tool, &id, ask)].into_iter().chain(end).collect()
    }

    pub fn of_undo(level: Level, row: &Row, was: &Map<String, Value>, network: &str) -> Vec<Self> {
        let back = [("budget", "budget"), ("bidding", "bidding"), ("cpc_bid_micros", "cpcBidMicros"), ("ends_at", "endsAt")];
        let ask = back.iter().filter_map(|(column, key)| was.get(*column).map(|v| ((*key).to_owned(), if *key == "bidding" { bidding_of(was) } else { v.clone() }))).collect();
        Self::of_level(level, row, ask, network)
    }

    fn key(&self) -> String {
        format!("{}:{}", self.tool, text(&self.input["id"]))
    }
}

pub fn asked_change_out(ad: Option<&Row>) -> Value {
    ad.map(waits).filter(|w| !w.is_empty()).map_or(Value::Null, |w| wanted(&w))
}

fn wanted(waits: &Map<String, Value>) -> Value {
    let mut out = json!({ "creatives": null, "budget": null, "bidding": null });
    let mut keys: Vec<&String> = waits.keys().collect();
    keys.sort();
    for input in keys.into_iter().map(|k| &waits[k]) {
        if input["creatives"].is_object() {
            out["creatives"] = creatives_of(&input["creatives"]);
        }
        if input["budget"].is_object() {
            out["budget"] = budget_of(Some(&obj(vec![("budget", input["budget"].clone())])));
        }
        if input["bidding"].is_object() {
            out["bidding"] = input["bidding"].clone();
        }
        if let Some(v) = input.get("endsAt") {
            out["endsAt"] = json!(iso_or_null(v));
        }
        if let Some(v) = input.get("cpcBidMicros") {
            out["cpcBidMicros"] = if v.is_null() { Value::Null } else { js_number_value(number(v)) };
        }
    }
    out
}

fn seen(campaign: &Row, levels: Option<&AdLevels>, waits: &Map<String, Value>) -> Value {
    let (runs, change) = (effective_content(campaign, levels), wanted(waits));
    let (set, top) = (levels.map(|l| &l.set), levels.map(|l| &l.campaign));
    let pick = |key: &str, now: Value| if change[key].is_null() { now } else { change[key].clone() };
    let date = |column: &str, own: &str| json!(iso_or_null(set.map_or_else(|| field(campaign, own), |s| field(s, column))));
    json!({
        "creatives": pick("creatives", creatives_of(&runs["creatives"])),
        "leadForm": runs["leadForm"],
        "leadFormRef": runs["leadFormRef"],
        "budget": pick("budget", runs["budget"].clone()),
        "budgetAt": if top.is_some_and(|t| field(t, "budget_at").as_str() == Some("ad-set")) { "ad-set" } else { "campaign" },
        "specialAdCategories": top.and_then(|t| field(t, "special_ad_categories").as_array().cloned()).unwrap_or_default(),
        "bidding": pick("bidding", top.map_or(Value::Null, bidding_of)),
        "cpcBidMicros": change.get("cpcBidMicros").cloned().unwrap_or_else(|| set.and_then(cpc_bid_of).map_or(Value::Null, js_number_value)),
        "shareBudget": top.is_some_and(|t| field(t, "share_budget").as_bool() == Some(true)),
        "negativeKeywords": top.and_then(|t| field(t, "negative_keywords").as_array().cloned()).unwrap_or_default(),
        "targeting": targeting_of(set),
        "audience": runs["audienceId"],
        "startsAt": date("starts_at", "scheduled_at"),
        "endsAt": change.get("endsAt").cloned().unwrap_or_else(|| date("ends_at", "ends_at")),
    })
}

pub fn version_of(seen: &Value) -> i64 {
    let digits = sha256_hex(&madops_base::json::canonical_json(seen));
    1 << 30 | (i64::from_str_radix(&digits[..8], 16).unwrap_or_default() & ((1 << 30) - 1))
}

pub fn ad_version(campaign: &Row, ad: Option<&Row>, levels: Option<&AdLevels>) -> i64 {
    version_of(&seen(campaign, levels, &ad.map(waits).unwrap_or_default()))
}

pub fn approved_as_is(campaign: &Row, ad: Option<&Row>, levels: Option<&AdLevels>) -> bool {
    field(campaign, "approval").as_str() == Some("approved") && number(field(campaign, "approved_version")) as i64 == ad_version(campaign, ad, levels)
}

pub fn approval_shown(campaign: &Row, ad: Option<&Row>, levels: Option<&AdLevels>) -> Value {
    let goes = ad.is_none_or(|a| !field(a, "external_ref").is_string() || !waits(a).is_empty());
    if goes && field(campaign, "approval").as_str() == Some("approved") && !approved_as_is(campaign, ad, levels) { json!("requested") } else { field(campaign, "approval").clone() }
}

pub async fn counted(ctx: &Ctx, db: &Db, place: &Place, mut campaign: Row) -> Result<Row, Error> {
    if field(&campaign, "type").as_str() == Some("email") {
        let (_, version) = email_shown(ctx, &campaign).await?;
        campaign.insert("content_version".into(), json!(version));
    }
    if field(&campaign, "type").as_str() == Some("ad") {
        let ad = ad_row(db, place, &id_of(&campaign), false).await?;
        let levels = levels_of_ad(db, place, ad.as_ref(), false).await?;
        campaign.insert("content_version".into(), json!(ad_version(&campaign, ad.as_ref(), levels.as_ref())));
    }
    Ok(campaign)
}

async fn ids_of(db: &Db, place: &Place, which: &str, what: Param) -> Result<Vec<String>, Error> {
    let sql = format!(
        "SELECT a.id::text AS id FROM ads a JOIN campaigns c ON c.sub_account_id = a.sub_account_id AND c.account_id = a.account_id AND c.id = a.id
           LEFT JOIN ad_sets s ON s.sub_account_id = a.sub_account_id AND s.account_id = a.account_id AND s.id = a.ad_set_id
          WHERE a.sub_account_id = $1 AND a.account_id = $2 AND c.deleted_at IS NULL AND {which} ORDER BY a.id"
    );
    Ok(rows_of(&db.query(&sql, &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), what]).await?).iter().map(id_of).collect())
}

fn add(all: &mut Map<String, Value>, key: &str, input: &Value) {
    let mut one = all.get(key).and_then(Value::as_object).cloned().unwrap_or_default();
    one.extend(input.as_object().cloned().unwrap_or_default());
    all.insert(key.to_owned(), Value::Object(one));
}

struct Touched {
    campaign: Row,
    ad: Row,
    levels: Option<AdLevels>,
    asked: Map<String, Value>,
}

impl Touched {
    fn waits_after(&self) -> Map<String, Value> {
        let mut all = waits(&self.ad);
        for (key, input) in self.asked.iter().filter(|(_, i)| i.as_object().is_some_and(|i| i.len() > 1)) {
            for other in all.iter_mut().filter(|(k, _)| *k != key).filter_map(|(_, v)| v.as_object_mut()).filter(|_| input.get("endsAt").is_some()) {
                other.remove("endsAt");
            }
            add(&mut all, key, input);
        }
        all
    }

    fn may_go(&self, publishing: bool) -> bool {
        let see = |waits: &Map<String, Value>| version_of(&seen(&self.campaign, self.levels.as_ref(), waits));
        let whole = see(&self.waits_after());
        !field(&self.ad, "external_ref").is_string()
            || see(&self.asked) == see(&Map::new())
            || (field(&self.campaign, "approval").as_str() == Some("approved") && number(field(&self.campaign, "approved_version")) as i64 == whole && (publishing || see(&self.asked) == whole))
    }
}

async fn touched(db: &Db, place: &Place, asks: &[Ask], lock: bool) -> Result<Vec<Touched>, Error> {
    let mut by_ad: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    for ask in asks {
        for id in ids_of(db, place, "c.approval <> 'none' AND (a.id = ANY ($3::uuid[]) OR a.ad_set_id = ANY ($3::uuid[]) OR s.ad_campaign_id = ANY ($3::uuid[]))", Param::array(std::slice::from_ref(&ask.under))).await? {
            add(by_ad.entry(id).or_default(), &ask.key(), &ask.input);
        }
    }
    let mut out = Vec::new();
    for (id, asked) in by_ad {
        let (Some(campaign), Some(ad)) = (load_row(db, place, &CAMPAIGN, &id, lock).await?, ad_row(db, place, &id, lock).await?) else { continue };
        let levels = levels_of_ad(db, place, Some(&ad), false).await?;
        out.push(Touched { campaign, ad, levels, asked });
    }
    Ok(out)
}

pub async fn may_undo(db: &Db, place: &Place, asks: &[Ask]) -> Result<(), Error> {
    if touched(db, place, asks, false).await?.iter().all(|t| t.may_go(false)) {
        return Ok(());
    }
    Err(invalid("id", "The client approved it as it is now: change it instead, and the client is asked again.").into())
}

pub struct Before(Vec<Touched>);

pub async fn ask_clients(ctx: &Ctx, db: &Db, place: &Place, asks: &[Ask]) -> Result<Option<Before>, Error> {
    let ads = touched(db, place, asks, true).await?;
    let publishing = ctx.via.last().is_some_and(|t| t == "ads.publish");
    if ads.iter().all(|t| t.may_go(publishing)) {
        return Ok(Some(Before(ads)));
    }
    if publishing {
        return Err(invalid("id", "It changed since its client approved it. What runs stays as it is until the client approves it again.").into());
    }
    for t in ads.iter().filter(|t| !t.may_go(false)) {
        let all = Value::Object(t.waits_after());
        if !same_stored(field(&t.ad, "asked_change"), &all) {
            change_row(ctx, db, place, &AD, &t.ad, &obj(vec![("asked_change", all)]), true).await?;
            reopen(ctx, db, place, &id_of(&t.ad)).await?;
        }
    }
    Ok(None)
}

pub async fn not_lost(db: &Db, place: &Place, under: &str, made: Option<&str>) -> Result<(), Error> {
    for id in ids_of(db, place, "a.external_ref IS NULL AND a.publish_intent IS NOT NULL AND (a.id = ANY ($3::uuid[]) OR a.ad_set_id = ANY ($3::uuid[]) OR s.ad_campaign_id = ANY ($3::uuid[]))", Param::array(&[under.to_owned()])).await? {
        let (Some(ad), Some(campaign)) = (ad_row(db, place, &id, false).await?, load_row(db, place, &CAMPAIGN, &id, false).await?) else { continue };
        let intent = intent_of(field(&ad, "publish_intent"));
        let (lost, left) = (unsure_of(intent.as_ref()).is_some(), made.is_some_and(|m| intent.as_ref().is_some_and(|i| i.made.contains_key(m))));
        if left || (lost && (made.is_some() || field(&campaign, "approval").as_str() != Some("none"))) {
            let name = text(field(&campaign, "name"));
            if !lost {
                let level = if made == Some("adSetRef") { "Ad set" } else { "Ad campaign" };
                return Err(invalid("id", format!("The network made this {level} before it refused the ad \"{name}\", and keeps it as it was: duplicate the {level} and change the copy.")).into());
            }
            return Err(invalid("id", format!("Its network may hold the ad \"{name}\" as it was: publish that ad again first, which looks for it there, then make this change.")).into());
        }
    }
    Ok(())
}

fn take_off(waits: &mut Map<String, Value>, gone: impl Fn(&str, &str, &Value) -> bool) {
    for (key, one) in waits.iter_mut().filter_map(|(k, v)| v.as_object_mut().map(|v| (k, v))) {
        one.retain(|field, v| field == "id" || !gone(key, field, v));
    }
    waits.retain(|_, one| one.as_object().is_some_and(|o| o.len() > 1));
}

pub async fn changed(ctx: &Ctx, db: &Db, place: &Place, before: Before) -> Result<(), Error> {
    for was in before.0 {
        let (id, asked, waited) = (id_of(&was.ad), &was.asked, Value::Object(waits(&was.ad)));
        let Some(ad) = ad_row(db, place, &id, true).await? else { continue };
        let had = waits(&ad);
        let mut left = had.clone();
        take_off(&mut left, |key, field, v| asked.get(key).and_then(|i| i.get(field)).is_some_and(|i| same_stored(i, v) || same_stored(&waited[key][field], v)));
        keep_waiting(ctx, db, place, &ad, &left).await?;
        let Some(campaign) = load_row(db, place, &CAMPAIGN, &id, true).await? else { continue };
        let now = field(&counted(ctx, db, place, campaign.clone()).await?, "content_version").as_i64();
        if !had.is_empty() && left.is_empty() {
            nothing_waits(ctx, db, place, &campaign).await?;
        } else if now != Some(ad_version(&was.campaign, Some(&was.ad), was.levels.as_ref())) && (!left.is_empty() || !field(&was.ad, "external_ref").is_string()) {
            reopen(ctx, db, place, &id).await?;
        }
    }
    Ok(())
}

pub async fn reopen(ctx: &Ctx, db: &Db, place: &Place, id: &str) -> Result<(), Error> {
    let Some(before) = load_row(db, place, &CAMPAIGN, id, true).await? else { return Ok(()) };
    let mut values = reopened(&before, true);
    if ad_row(db, place, id, false).await?.is_some_and(|a| !waits(&a).is_empty()) {
        values.insert("approval".into(), json!("requested"));
    }
    let (row, _) = change_row(ctx, db, place, &CAMPAIGN, &before, &values, true).await?;
    refresh_client_review(ctx, db, place, &row).await?;
    ask_again(ctx, db, place, &row, None).await
}

async fn keep_waiting(ctx: &Ctx, db: &Db, place: &Place, ad: &Row, left: &Map<String, Value>) -> Result<(), Error> {
    change_row(ctx, db, place, &AD, ad, &obj(vec![("asked_change", if left.is_empty() { Value::Null } else { Value::Object(left.clone()) })]), true).await?;
    Ok(())
}

async fn nothing_waits(ctx: &Ctx, db: &Db, place: &Place, campaign: &Row) -> Result<(), Error> {
    let id = id_of(campaign);
    if let Some(open) = waiting_request(db, place, &id, true).await? {
        change_row(ctx, db, place, &APPROVAL, &open, &obj(vec![("status", json!("withdrawn"))]), true).await?;
        ctx.activity.event(BusinessEventInput::new("marketing.ad.change-dropped", obj(vec![("campaignId", json!(id)), ("attentionResolved", json!(share_review_attention(&id)))])));
    }
    let runs = counted(ctx, db, place, campaign.clone()).await?;
    change_row(ctx, db, place, &CAMPAIGN, campaign, &obj(vec![("approval", json!("approved")), ("approved_version", field(&runs, "content_version").clone())]), true).await?;
    Ok(())
}

pub async fn drop_changes(ctx: &Ctx, db: &Db, place: &Place, ad: &Row) -> Result<(), Error> {
    let refused = waits(ad);
    let gone: Vec<String> = refused.keys().cloned().collect();
    for id in ids_of(db, place, "a.asked_change ?| $3::text[]", Param::array(&gone)).await? {
        let (Some(campaign), Some(ad)) = (load_row(db, place, &CAMPAIGN, &id, true).await?, ad_row(db, place, &id, true).await?) else { continue };
        let mut left = waits(&ad);
        take_off(&mut left, |key, field, _| refused.get(key).is_some_and(|r| r.get(field).is_some()));
        keep_waiting(ctx, db, place, &ad, &left).await?;
        if left.is_empty() {
            nothing_waits(ctx, db, place, &campaign).await?;
        } else {
            reopen(ctx, db, place, &id).await?;
        }
    }
    Ok(())
}

pub async fn approved_changes(db: &Db, place: &Place, ad: &Row) -> Result<Map<String, Value>, Error> {
    let mut all = waits(ad);
    let mut known = 0;
    while all.len() > known {
        known = all.len();
        let keys: Vec<String> = all.keys().cloned().collect();
        for id in ids_of(db, place, "a.asked_change ?| $3::text[]", Param::array(&keys)).await? {
            let (Some(campaign), Some(one)) = (load_row(db, place, &CAMPAIGN, &id, false).await?, ad_row(db, place, &id, false).await?) else { continue };
            let levels = levels_of_ad(db, place, Some(&one), false).await?;
            if !approved_as_is(&campaign, Some(&one), levels.as_ref()) {
                let who = if id == id_of(ad) { "Its client has not approved this change yet" } else { "Another ad this changes still waits for its client's approval" };
                return Err(invalid("id", format!("{who}. What runs stays as it is until then.")).into());
            }
            for (key, input) in waits(&one) {
                add(&mut all, &key, &input);
            }
        }
    }
    let (words, levels): (Vec<_>, Vec<_>) = all.into_iter().partition(|(key, _)| key.starts_with("ads.update:"));
    Ok(words.into_iter().chain(levels).collect())
}

pub fn ad_to_approve_schema() -> Schema {
    z::object([
        ("creatives", words()),
        ("leadForm", z::array(z::string()).describe("The words of its lead form, in order.")),
        ("currency", z::string()),
        ("budget", z::object([("kind", z::enumeration(&["daily", "lifetime"])), ("amountMicros", z::number())]).nullable()),
        ("bidding", network_bidding().nullable().describe("Google Ads only.")),
        ("cpcBidMicros", z::number().nullable().describe("The Ad set's own bid for a click.")),
        ("budgetAt", z::enumeration(&["campaign", "ad-set"]).describe("Whether the budget is the Ad campaign's or each Ad set's.")),
        ("specialAdCategories", z::array(z::string())),
        ("shareBudget", z::boolean().describe("Its Ad sets share up to a fifth of their budgets.")),
        ("negativeKeywords", z::array(keyword())),
        ("targeting", z::object([("countries", z::array(z::string().regex("^[A-Z]{2}$", None)).max(250).optional().describe("ISO country codes, such as US or GB.")), ("ageMin", z::number().int().gte(13).lte(65).optional()), ("ageMax", z::number().int().gte(13).lte(65).optional()), ("keywords", z::array(set_keyword()).optional()), ("places", z::array(z::object([("ref", z::string().min(1).max(200)), ("name", z::string().max(300)), ("kind", z::string().max(60).optional()), ("exclude", z::boolean().optional())])).max(200).optional().describe("Regions, cities or postcodes by the network's ids (ad-targeting.search), each reached or left out (exclude).")), ("genders", z::array(z::enumeration(&["male", "female"])).max(2).optional().describe("Both, or neither, for everyone.")), ("languages", z::array(z::object([("ref", z::string().min(1).max(200)), ("name", z::string().max(300))])).max(50).optional()), ("interests", z::array(z::object([("ref", z::string().min(1).max(200)), ("name", z::string().max(300))])).max(200).optional())])),
        ("audience", z::string().nullable().describe("Its custom audience.")),
        ("startsAt", instant().nullable()),
        ("endsAt", instant().nullable()),
        ("daysIn", z::string().nullable().describe("The time zone it starts and ends in by whole days; null when it does so by the minute.")),
    ])
    .nullable()
}

pub async fn ad_to_approve(db: &Db, place: &Place, campaign: &Row) -> Result<Value, Error> {
    if field(campaign, "type").as_str() != Some("ad") {
        return Ok(Value::Null);
    }
    let ad = ad_row(db, place, &id_of(campaign), false).await?;
    let levels = levels_of_ad(db, place, ad.as_ref(), false).await?;
    let account = match &ad {
        Some(ad) => load_row(db, place, &AD_ACCOUNT, &text(field(ad, "ad_account_id")), false).await?.unwrap_or_default(),
        None => Row::new(),
    };
    let mut out = seen(campaign, levels.as_ref(), &ad.as_ref().map(waits).unwrap_or_default());
    out["currency"] = json!(text(field(&account, "currency")));
    let form = out["leadForm"].take();
    let said = ["/greeting/headline", "/greeting/description", "/questions", "/consentWording", "/thankYou/headline", "/thankYou/description", "/thankYou/buttonText", "/thankYou/link"].iter().filter_map(|p| form.pointer(p));
    out["leadForm"] = said.flat_map(|v| v.as_array().cloned().unwrap_or_else(|| vec![v.clone()])).filter(Value::is_string).collect();
    out.as_object_mut().and_then(|o| o.remove("leadFormRef"));
    if let Some(id) = out["audience"].as_str().map(str::to_owned) {
        out["audience"] = load_row(db, place, &AUDIENCE, &id, false).await?.map_or(Value::Null, |a| field(&a, "name").clone());
    }
    let google = field(&account, "network").as_str() == Some("google-ads");
    out["daysIn"] = if google { field(&account, "time_zone").clone() } else { Value::Null };
    if !google {
        out["bidding"] = Value::Null;
    }
    Ok(out)
}
