// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};

use async_trait::async_trait;
use base64::Engine;
use madops_base::error::Error;
use madops_base::json::{iso_ms, js_number};
use madops_base::seams::networks::SignInPlace;
use madops_base::shared::wall_clock;
use regex::Regex;
use serde_json::{Map, Value, json};

use super::google::{CallFn, GoogleOptions, GoogleSignIn, google_sign_in};
use super::google_ad_leads::{CAMPAIGN_FORMS, CONVERSATIONS, LOCAL_LEADS, SUBMISSIONS, campaign_forms, lead_asset, local_leads, submission};
use super::grants::{GrantPlace, KeepInput, Opened, RefreshPolicy, Tokens, fingerprint};
use super::http::{Answer, Call, CallError, Caller, Method, Trouble, TroubleKind, cut, kind_of, later_refusal, num, obj, plain, refusal_of, retry_after, str, thrown_of, trouble};
use super::live::{AdDeps, AppCredentials, Ordered};
use crate::marketing::ads::conversions::NO_DATASET;
use crate::objects::{js_number_value, js_trim};
use crate::providers::{Net, Provider, Thrown};

const NAME: &str = "google-ads";
const LABEL: &str = "Google Ads";
const ADWORDS: &str = "https://www.googleapis.com/auth/adwords";
const DATAMANAGER: &str = "https://www.googleapis.com/auth/datamanager";
const DATA_MANAGER: &str = "https://datamanager.googleapis.com/v1";
const KEY: &str = "madosid";
const AD_NAME: &str = "madosname";
const GOAL: &str = "madosgoal";
const PLACEMENT: &str = "search";
const OBJECTIVES: [&str; 3] = ["traffic", "leads", "sales"];
const CHANNELS: &str = "campaign.advertising_channel_type IN ('SEARCH', 'DISPLAY')";
const DAYS: i64 = 37;
const CLICK_DAYS: i64 = 3;
const MEMBERS_PER_CALL: usize = 10_000;
const SEEN_LATE_MS: i64 = 15 * 60_000;
const NEVER: &str = "1970-01-01T00:00:00.000Z";
const SEARCH_BYTES: usize = 64 * 1024 * 1024;
const DATASET_TYPES: [&str; 2] = ["UPLOAD_CLICKS", "WEBPAGE"];
const LIST_DAYS: i64 = 540;
const BIDDING_FIELDS: &str = "campaign.bidding_strategy_type, campaign.bidding_strategy, accessible_bidding_strategy.name, campaign.target_spend.cpc_bid_ceiling_micros, campaign.maximize_conversions.target_cpa_micros";
const APPROVED: [&str; 3] = ["APPROVED", "APPROVED_LIMITED", "AREA_OF_INTEREST_ONLY"];

fn membership() -> String {
    format!("{}s", 30 * 86_400)
}

fn rules(creates_paused: bool) -> Value {
    json!({
        "placements": [PLACEMENT],
        "objectives": OBJECTIVES,
        "leadObjectives": [],
        "maxHeadline": 30,
        "maxText": 90,
        "minDailyBudgetMicros": 1_000_000,
        "minAudience": 0,
        "targeting": ["countries", "keywords", "places", "genders"],
        "headlines": { "min": 3, "max": 15 },
        "texts": { "min": 2, "max": 4 },
        "needsLink": true,
        "search": true,
        "createsPaused": creates_paused,
    })
}

#[derive(Clone, Debug, Default)]
pub struct GoogleAdsApp {
    pub credentials: AppCredentials,
    pub login_customer_id: Option<String>,
    pub create_paused: bool,
}

#[derive(Clone)]
struct Customer {
    currency: String,
    time_zone: String,
}

type R<T> = Result<T, CallError>;

fn refuse(reason: impl Into<String>) -> CallError {
    trouble(TroubleKind::Refused, reason)
}

static ALL_DIGITS: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[0-9]+$").expect("digits"));
static TEN_DIGITS: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[0-9]{10}$").expect("ten digits"));
static AD_REF: LazyLock<Regex> = LazyLock::new(|| Regex::new("^([0-9]+)~([0-9]+)$").expect("ad ref"));
static AD_NAME_REF: LazyLock<Regex> = LazyLock::new(|| Regex::new("adGroupAds/([0-9]+)~([0-9]+)$").expect("ad name"));
static LAST_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new("/([0-9]+)$").expect("last id"));
static PLACE: LazyLock<Regex> = LazyLock::new(|| Regex::new("^(?:geoTargetConstants/)?([0-9]+)$").expect("place"));
static HEX_KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[0-9a-f]{32}$").expect("hex key"));
static NAME_VALUE: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[A-Za-z0-9_-]+$").expect("name value"));
static INSTANT: LazyLock<Regex> = LazyLock::new(|| Regex::new("^([0-9]{4}-[0-9]{2}-[0-9]{2})[ T]([0-9]{2}:[0-9]{2}:[0-9]{2})").expect("instant"));
static COUNTRY: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[A-Z]{2}$").expect("country"));
static CUSTOMER: LazyLock<Regex> = LazyLock::new(|| Regex::new("^customers/([0-9]+)$").expect("customer"));
static CLICK_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[A-Za-z0-9_-]{1,200}$").expect("click id"));

fn digits(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(s) if ALL_DIGITS.is_match(s) => Some(s.clone()),
        Value::Number(n) => {
            let f = n.as_f64()?;
            (f >= 0.0 && f.fract() == 0.0 && f <= 9_007_199_254_740_991.0).then(|| js_number(f))
        }
        _ => None,
    }
}

fn id_ref(reference: &str, what: &str) -> R<String> {
    if !ALL_DIGITS.is_match(reference) {
        return Err(refuse(format!("\"{reference}\" is not a {LABEL} {what} id.")));
    }
    Ok(reference.to_owned())
}

fn id_ref_value(reference: &Value, what: &str) -> R<String> {
    id_ref(&madops_base::z::value_string(reference), what)
}

fn ad_ref(reference: &str) -> R<(String, String)> {
    let Some(m) = AD_REF.captures(reference) else {
        return Err(refuse(format!("\"{reference}\" is not a {LABEL} ad id.")));
    };
    Ok((m[1].to_owned(), m[2].to_owned()))
}

fn ad_resource(reference: &str) -> R<String> {
    let (group, ad) = ad_ref(reference)?;
    Ok(format!("{group}~{ad}"))
}

fn ad_ref_of_name(name: Option<&str>) -> Option<String> {
    let m = AD_NAME_REF.captures(name.unwrap_or(""))?;
    Some(format!("{}~{}", &m[1], &m[2]))
}

fn last_id(name: Option<&str>) -> Option<String> {
    LAST_ID.captures(name.unwrap_or("")).map(|m| m[1].to_owned())
}

fn place_resource(reference: &str) -> R<String> {
    match PLACE.captures(&js_trim(reference)) {
        Some(m) => Ok(format!("geoTargetConstants/{}", &m[1])),
        None => Err(refuse(format!("\"{reference}\" is not a {LABEL} place; find places with the targeting search."))),
    }
}

fn raw_params(value: Option<&Value>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for item in value.and_then(Value::as_array).into_iter().flatten() {
        let p = obj(item);
        if let (Some(key), Some(Value::String(value))) = (p.get("key").and_then(|v| str(v)), p.get("value")) {
            out.push((key.to_owned(), value.clone()));
        }
    }
    out
}

fn params_of(value: Option<&Value>) -> HashMap<String, String> {
    raw_params(value).into_iter().map(|(k, v)| (k.to_lowercase(), v)).collect()
}

fn params(entries: &[(&str, String)]) -> Value {
    Value::Array(entries.iter().filter(|(_, v)| !v.is_empty()).map(|(k, v)| json!({ "key": k, "value": v })).collect())
}

fn key_value(key: &str) -> String {
    key.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_lowercase()
}

fn key_of(p: &HashMap<String, String>) -> Option<String> {
    let v = p.get(KEY)?.to_lowercase();
    if !HEX_KEY.is_match(&v) {
        return None;
    }
    Some(format!("{}-{}-{}-{}-{}", &v[..8], &v[8..12], &v[12..16], &v[16..20], &v[20..]))
}

fn name_value(name: &str) -> String {
    let mut points: Vec<char> = name.chars().collect();
    while !points.is_empty() && points.iter().map(|c| c.len_utf8()).sum::<usize>() > 150 {
        points.pop();
    }
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(points.into_iter().collect::<String>().as_bytes())
}

fn name_of(p: &HashMap<String, String>) -> Option<String> {
    let v = p.get(AD_NAME)?;
    if !NAME_VALUE.is_match(v) {
        return None;
    }
    let trimmed = if v.len() % 4 == 1 { &v[..v.len() - 1] } else { v.as_str() };
    let lenient = base64::engine::GeneralPurpose::new(&base64::alphabet::URL_SAFE, base64::engine::GeneralPurposeConfig::new().with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent).with_decode_allow_trailing_bits(true));
    let bytes = lenient.decode(trimmed).ok()?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    (!text.is_empty()).then_some(text)
}

fn date_of(at: i64, zone: &str) -> String {
    wall_clock::date_of(at, zone).into_string()
}

fn add_days(day: &str, n: i64) -> String {
    wall_clock::add_days(day, n).into_string()
}

fn date_parse(text: &str) -> Option<i64> {
    madops_base::js::date_parse(text)
}

fn instant_of(text: Option<&str>, zone: &str) -> Option<String> {
    let m = INSTANT.captures(text.unwrap_or(""))?;
    let (day, time) = (&m[1], &m[2]);
    if !wall_clock::is_local_date(day) {
        return None;
    }
    wall_clock::try_instant_at(day, time, zone).ok().map(iso_ms)
}

fn start_of(starts_at: &str, zone: &str, now: i64) -> Option<String> {
    let at = date_parse(starts_at)?;
    let day = date_of(at, zone);
    (day > date_of(now, zone)).then(|| format!("{day} 00:00:00"))
}

fn end_of(ends_at: &str, zone: &str) -> R<String> {
    let Some(at) = date_parse(ends_at) else { return Err(refuse(format!("{LABEL} needs the end as a date and time."))) };
    Ok(format!("{} 23:59:59", date_of(at, zone)))
}

fn changed_since(changes: &HashMap<String, String>, since: &str) -> bool {
    let Some(after) = date_parse(since).map(|s| s - SEEN_LATE_MS) else { return true };
    changes.values().any(|at| date_parse(at).is_some_and(|a| a > after))
}

fn later_of(a: Option<&String>, b: Option<&String>) -> String {
    match (a, b) {
        (None, b) => b.cloned().unwrap_or_else(|| NEVER.to_owned()),
        (Some(a), None) => a.clone(),
        (Some(a), Some(b)) => {
            if a > b {
                a.clone()
            } else {
                b.clone()
            }
        }
    }
}

fn budget_of(b: &Map<String, Value>, currency: &str) -> Value {
    let daily = b.get("amountMicros").and_then(num);
    let total = b.get("totalAmountMicros").and_then(num);
    if b.get("period").and_then(|v| str(v)) == Some("CUSTOM_PERIOD") || (daily.is_none() && total.is_some()) {
        return json!({ "kind": "lifetime", "amountMicros": js_number_value(total.unwrap_or(0.0)), "currency": currency });
    }
    json!({ "kind": "daily", "amountMicros": js_number_value(daily.unwrap_or(0.0)), "currency": currency })
}

fn campaign_bidding(row: &Map<String, Value>) -> Value {
    let c = obj(row.get("campaign").unwrap_or(&Value::Null));
    let kind = c.get("biddingStrategyType").and_then(|v| str(v)).unwrap_or("UNKNOWN");
    if let Some(portfolio) = c.get("biddingStrategy").and_then(|v| str(v)) {
        let name = obj(row.get("accessibleBiddingStrategy").unwrap_or(&Value::Null)).get("name").and_then(|v| str(v)).unwrap_or(portfolio);
        return json!({ "strategy": "external", "name": name });
    }
    if kind == "TARGET_SPEND" {
        let cap = obj(c.get("targetSpend").unwrap_or(&Value::Null)).get("cpcBidCeilingMicros").and_then(num);
        return match cap {
            Some(cap) if cap > 0.0 => json!({ "strategy": "maximize_clicks", "maxCpcMicros": js_number_value(cap) }),
            _ => json!({ "strategy": "maximize_clicks" }),
        };
    }
    if kind == "MAXIMIZE_CONVERSIONS" {
        let target = obj(c.get("maximizeConversions").unwrap_or(&Value::Null)).get("targetCpaMicros").and_then(num);
        return match target {
            Some(target) if target > 0.0 => json!({ "strategy": "maximize_conversions", "targetCpaMicros": js_number_value(target) }),
            _ => json!({ "strategy": "maximize_conversions" }),
        };
    }
    if kind == "MANUAL_CPC" { json!({ "strategy": "manual_cpc" }) } else { json!({ "strategy": "external", "name": kind }) }
}

fn bidding_operation(bidding: Option<&Value>) -> R<(Map<String, Value>, &'static str)> {
    let fallback = crate::ad_bidding::default_bidding();
    let bidding = bidding.filter(|b| !b.is_null()).unwrap_or(&fallback);
    let mut fields = Map::new();
    let mask = match bidding["strategy"].as_str() {
        Some("maximize_clicks") => {
            let spend = match bidding.get("maxCpcMicros").filter(|v| !v.is_null()) {
                None => json!({}),
                Some(cap) => json!({ "cpcBidCeilingMicros": cap }),
            };
            fields.insert("targetSpend".into(), spend);
            "target_spend.cpc_bid_ceiling_micros"
        }
        Some("maximize_conversions") => {
            let most = match bidding.get("targetCpaMicros").filter(|v| !v.is_null()) {
                None => json!({}),
                Some(target) => json!({ "targetCpaMicros": target }),
            };
            fields.insert("maximizeConversions".into(), most);
            "maximize_conversions.target_cpa_micros"
        }
        Some("manual_cpc") => {
            fields.insert("manualCpc".into(), json!({}));
            "manual_cpc.enhanced_cpc_enabled"
        }
        Some("external") => return Err(refuse("This bidding strategy is managed in Google Ads.")),
        _ => return Err(plain("Cannot read properties of undefined (reading 'fields')")),
    };
    Ok((fields, mask))
}

fn campaign_delivery(status: &str, serving: &str, customer: &str) -> (&'static str, Option<&'static str>) {
    match (status, serving, customer) {
        ("REMOVED", ..) => ("ended", None),
        (_, "ENDED", _) => ("ended", Some("Its end date passed.")),
        ("PAUSED", ..) => ("paused", None),
        (_, _, "CANCELED") => ("held", Some("The ad account is cancelled at Google, so none of its ads show. It can be reactivated in Google Ads.")),
        (_, _, "CLOSED") => ("held", Some("The ad account is closed for good at Google, so none of its ads show.")),
        (_, "SUSPENDED", _) | (_, _, "SUSPENDED") => ("held", Some("Google suspended the ad account, so none of its ads show. Google Ads says why and what settles it.")),
        _ => ("active", None),
    }
}

fn group_delivery(status: &str) -> &'static str {
    if status == "REMOVED" {
        return "ended";
    }
    if status == "PAUSED" { "paused" } else { "active" }
}

fn ad_delivery(status: &str, summary: &Map<String, Value>) -> &'static str {
    let said = |key: &str| summary.get(key).and_then(|v| str(v)).unwrap_or("");
    let approval = said("approvalStatus");
    if status == "REMOVED" {
        return "ended";
    }
    if approval == "DISAPPROVED" && !matches!(said("reviewStatus"), "REVIEW_IN_PROGRESS" | "UNDER_APPEAL") {
        return "rejected";
    }
    if status == "PAUSED" {
        return "paused";
    }
    if APPROVED.contains(&approval) { "active" } else { "in-review" }
}

fn topics_of(entries: Option<&Value>) -> Vec<String> {
    entries.and_then(Value::as_array).into_iter().flatten().filter_map(|t| obj(t).get("topic").and_then(|v| str(v)).map(|t| t.replace('_', " ").to_lowercase())).collect()
}

fn ad_reason(delivery: &str, approval: &str, summary: &Map<String, Value>) -> Option<String> {
    let topics = topics_of(summary.get("policyTopicEntries"));
    let named = if topics.is_empty() { String::new() } else { format!(": {}", topics.join(", ")) };
    if delivery == "rejected" {
        return Some(format!("Google disapproved it{named}."));
    }
    if approval == "APPROVED_LIMITED" {
        return Some(format!("Google limits where it shows{named}."));
    }
    if approval == "AREA_OF_INTEREST_ONLY" {
        return Some("Google shows it only to people searching about the places it targets.".into());
    }
    None
}

fn texts_of(first: &Value, more: &Value) -> Vec<String> {
    let mut all = vec![js_trim(first.as_str().unwrap_or(""))];
    for t in more.as_array().into_iter().flatten() {
        all.push(js_trim(t.as_str().unwrap_or("")));
    }
    all.into_iter().filter(|t| !t.is_empty()).collect()
}

fn ad_body(creative: &Value) -> R<Map<String, Value>> {
    let link = creative.get("link").and_then(Value::as_str).map(js_trim).unwrap_or_default();
    if link.is_empty() {
        return Err(refuse(format!("{LABEL} needs the link the ad sends people to.")));
    }
    let headlines = texts_of(&creative["headline"], &creative["moreHeadlines"]);
    let texts = texts_of(&creative["text"], &creative["moreTexts"]);
    let mut out = Map::new();
    out.insert("finalUrls".into(), json!([link]));
    out.insert(
        "responsiveSearchAd".into(),
        json!({ "headlines": headlines.iter().map(|text| json!({ "text": text })).collect::<Vec<_>>(), "descriptions": texts.iter().map(|text| json!({ "text": text })).collect::<Vec<_>>() }),
    );
    Ok(out)
}

fn creative_of(creatives: &Value) -> R<Value> {
    let found = creatives.get(PLACEMENT).filter(|c| !c.is_null()).cloned().or_else(|| creatives.as_object().and_then(|m| m.values().next().cloned()));
    found.ok_or_else(|| refuse(format!("{LABEL} needs the search ad's headlines, texts and link.")))
}

fn identifiers_of(person: &Value) -> Vec<Value> {
    let mut out = Vec::new();
    if !person["emailSha256"].is_null() {
        out.push(json!({ "emailAddress": person["emailSha256"] }));
    }
    if !person["phoneSha256"].is_null() {
        out.push(json!({ "phoneNumber": person["phoneSha256"] }));
    }
    out
}

fn first_entry(value: Option<&Value>) -> (String, String) {
    match obj(value.unwrap_or(&Value::Null)).iter().next() {
        Some((family, given)) => (family.clone(), given.as_str().unwrap_or("").to_owned()),
        None => (String::new(), String::new()),
    }
}

fn failure(answer: &Answer, what: &str) -> Trouble {
    let body = answer.json();
    let raw = obj(&body);
    let later = retry_after(answer);
    if let Some(Value::String(oauth)) = raw.get("error") {
        let said = raw.get("error_description").and_then(|v| str(v)).unwrap_or(oauth);
        if oauth == "invalid_grant" || answer.status == 401 {
            return Trouble::new(TroubleKind::Revoked, format!("{LABEL} no longer accepts this sign-in ({said}). Connect it again.")).with_code(Some(oauth.clone())).with_retry_after(later);
        }
        if answer.status == 429 || answer.status >= 500 {
            let kind = if answer.status == 429 { TroubleKind::Throttled } else { TroubleKind::Unavailable };
            return Trouble::new(kind, format!("Google's sign-in is busy or down: {said}")).with_code(Some(oauth.clone())).with_retry_after(later);
        }
        return Trouble::new(TroubleKind::Refused, format!("{LABEL} refused {what}: {said}")).with_code(Some(oauth.clone()));
    }
    let e = if raw.get("error").is_none() { raw } else { obj(raw.get("error").unwrap_or(&Value::Null)) };
    let status = e.get("status").and_then(|v| str(v)).unwrap_or("").to_owned();
    let details: Vec<&Map<String, Value>> = e.get("details").and_then(Value::as_array).map(|d| d.iter().map(obj).collect()).unwrap_or_default();
    let failed = details.iter().find(|d| d.get("errors").is_some_and(Value::is_array));
    let errors: Vec<Value> = failed.and_then(|f| f.get("errors")).and_then(Value::as_array).cloned().unwrap_or_default();
    let first = obj(errors.first().unwrap_or(&Value::Null));
    let (family, value) = first_entry(first.get("errorCode"));
    let reason = details.iter().find_map(|d| d.get("reason").and_then(|v| str(v))).unwrap_or("").to_owned();
    let code = if !family.is_empty() {
        format!("{family}.{value}")
    } else if !reason.is_empty() {
        reason.clone()
    } else if !status.is_empty() {
        status.clone()
    } else {
        answer.status.to_string()
    };
    let path = obj(first.get("location").unwrap_or(&Value::Null))
        .get("fieldPathElements")
        .and_then(Value::as_array)
        .map(|f| f.iter().filter_map(|x| obj(x).get("fieldName").and_then(|v| str(v)).map(str::to_owned)).collect::<Vec<_>>().join("."))
        .unwrap_or_default();
    let topics = topics_of(obj(obj(first.get("details").unwrap_or(&Value::Null)).get("policyFindingDetails").unwrap_or(&Value::Null)).get("policyTopicEntries"));
    let message = first.get("message").and_then(|v| str(v)).or_else(|| e.get("message").and_then(|v| str(v))).map_or_else(|| format!("answered {}", answer.status), str::to_owned);
    let said = format!(
        "{message}{}{}",
        if topics.is_empty() { String::new() } else { format!(" ({})", topics.join(", ")) },
        if path.is_empty() { String::new() } else { format!(" (at {path})") }
    );
    let made = |kind: TroubleKind, message: String, retry: Option<i64>| Trouble::new(kind, message).with_code(Some(code.clone())).with_retry_after(retry);
    if answer.status == 401 || status == "UNAUTHENTICATED" || family == "authenticationError" {
        return made(TroubleKind::Revoked, format!("{LABEL} no longer accepts this sign-in ({said}). Connect it again."), later);
    }
    if family == "authorizationError" && value == "USER_PERMISSION_DENIED" {
        return made(TroubleKind::Revoked, format!("{LABEL} says this sign-in no longer reaches the account ({said}). Connect it again with a Google account that has access."), later);
    }
    let joined = format!("{value} {status} {reason}");
    if joined.contains("RESOURCE_EXHAUSTED") || joined.contains("RESOURCE_TEMPORARILY_EXHAUSTED") || answer.status == 429 {
        return made(TroubleKind::Throttled, format!("{LABEL}'s limits were reached for now: {said}"), Some(later.unwrap_or(60)));
    }
    if answer.status >= 500 || ["UNAVAILABLE", "INTERNAL", "DEADLINE_EXCEEDED"].contains(&status.as_str()) || family == "internalError" || value == "TRANSIENT_ERROR" {
        return made(TroubleKind::Unavailable, format!("{LABEL} failed on its side: {said}"), later);
    }
    if reason == "ACCESS_TOKEN_SCOPE_INSUFFICIENT" {
        return made(TroubleKind::Refused, format!("{LABEL} refused {what}: the sign-in did not allow it. Connect {LABEL} again and allow audience lists and conversions."), later);
    }
    made(TroubleKind::Refused, format!("{LABEL} refused {what}: {said}"), later)
}

struct Inner {
    app: GoogleAdsApp,
    keeper: super::grants::Keeper,
    sign_in: Arc<dyn madops_base::seams::networks::SignIn>,
    now: super::live::Now,
    base: String,
    http: Caller,
    login: Option<String>,
    google: GoogleSignIn,
    policy: Arc<dyn RefreshPolicy>,
    customers: Mutex<HashMap<String, Customer>>,
    managers: Mutex<HashMap<String, String>>,
    countries: Mutex<HashMap<String, String>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

async fn answered_call(http: &Caller, c: Call, what: &str) -> R<Map<String, Value>> {
    let answer = http(c).await?;
    if (200..300).contains(&answer.status) {
        return Ok(obj(&answer.json()).clone());
    }
    Err(CallError::Trouble(failure(&answer, what)))
}

fn json_call(method: Method, url: impl Into<String>, headers: Vec<(String, String)>, body: Value, timeout_ms: u64) -> Call {
    let mut c = Call::new(method, url);
    c.headers = headers;
    c.json = Some(body);
    c.timeout_ms = Some(timeout_ms);
    c
}

fn bearer(access: &str) -> Vec<(String, String)> {
    vec![("authorization".into(), format!("Bearer {access}"))]
}

fn first_row(rows: &[Map<String, Value>]) -> &Map<String, Value> {
    static EMPTY: LazyLock<Map<String, Value>> = LazyLock::new(Map::new);
    rows.first().unwrap_or(&EMPTY)
}

fn field<'a>(row: &'a Map<String, Value>, key: &str) -> &'a Map<String, Value> {
    obj(row.get(key).unwrap_or(&Value::Null))
}

impl Inner {
    fn now(&self) -> i64 {
        (self.now)()
    }

    async fn call(&self, c: Call, what: &str) -> R<Map<String, Value>> {
        answered_call(&self.http, c, what).await
    }

    fn manager_for(&self, cid: &str) -> Option<String> {
        lock(&self.managers).get(cid).cloned().or_else(|| self.login.clone())
    }

    fn ads_headers(&self, access: &str, cid: &str) -> Vec<(String, String)> {
        let mut out = bearer(access);
        if let Some(manager) = self.manager_for(cid) {
            out.push(("login-customer-id".into(), manager));
        }
        out
    }

    fn manager_headers(&self, access: &str, cid: &str) -> Vec<(String, String)> {
        let mut out = bearer(access);
        if let Some(manager) = self.manager_for(cid) {
            out.push(("login-account".into(), format!("accountTypes/GOOGLE_ADS/accounts/{manager}")));
        }
        out
    }

    async fn access_of(&self, token: &str) -> R<String> {
        match self.keeper.tokens(token, self.policy.clone(), true).await? {
            Opened::Ready { tokens, .. } => Ok(tokens.access),
            Opened::Refreshing => Err(trouble(TroubleKind::Unavailable, format!("The {LABEL} sign-in is being renewed; try again in a moment."))),
        }
    }

    fn customer_id(&self, reference: &str) -> R<String> {
        let mut parts = reference.split('@');
        let own = parts.next().unwrap_or("");
        let through = parts.next();
        let id = own.replace('-', "");
        if !ALL_DIGITS.is_match(&id) {
            return Err(refuse(format!("\"{reference}\" is not a {LABEL} account id.")));
        }
        if let Some(through) = through.filter(|t| TEN_DIGITS.is_match(t)) {
            lock(&self.managers).insert(id.clone(), through.to_owned());
        }
        Ok(id)
    }

    async fn search(&self, access: &str, cid: &str, query: &str, what: &str) -> R<Vec<Map<String, Value>>> {
        let mut rows = Vec::new();
        let mut page_token: Option<String> = None;
        loop {
            let body = match &page_token {
                None => json!({ "query": query }),
                Some(token) => json!({ "query": query, "pageToken": token }),
            };
            let mut c = json_call(Method::Post, format!("{}/customers/{cid}/googleAds:search", self.base), self.ads_headers(access, cid), body, 60_000);
            c.max_bytes = Some(SEARCH_BYTES);
            let got = self.call(c, what).await?;
            for r in got.get("results").and_then(Value::as_array).into_iter().flatten() {
                rows.push(obj(r).clone());
            }
            page_token = got.get("nextPageToken").and_then(|v| str(v)).map(str::to_owned);
            if page_token.is_none() {
                return Ok(rows);
            }
        }
    }

    async fn keywords_of(&self, access: &str, cid: &str, level: &str) -> R<HashMap<String, Vec<Value>>> {
        let field_name = format!("{level}_criterion");
        let campaign = level == "campaign";
        let query = format!(
            "SELECT {level}.id, {field_name}.keyword.text, {field_name}.keyword.match_type, {field_name}.negative FROM {field_name} WHERE {CHANNELS} AND {field_name}.type = 'KEYWORD' AND {field_name}.status != 'REMOVED'{} ORDER BY {field_name}.criterion_id",
            if campaign { " AND campaign_criterion.negative = TRUE" } else { "" }
        );
        let rows = self.search(access, cid, &query, "reading the account's keywords").await?;
        let mut by_parent: HashMap<String, Vec<Value>> = HashMap::new();
        for row in rows {
            let id = digits(field(&row, if campaign { "campaign" } else { "adGroup" }).get("id"));
            let criterion = field(&row, if campaign { "campaignCriterion" } else { "adGroupCriterion" });
            let keyword = obj(criterion.get("keyword").unwrap_or(&Value::Null));
            let text = keyword.get("text").and_then(|v| str(v));
            let match_type = keyword.get("matchType").and_then(|v| str(v)).map(str::to_lowercase);
            let (Some(id), Some(text), Some(match_type)) = (id, text, match_type.filter(|m| m == "broad" || m == "phrase" || m == "exact")) else { continue };
            by_parent.entry(id).or_default().push(json!({ "text": text, "matchType": match_type, "negative": criterion.get("negative") == Some(&Value::Bool(true)) }));
        }
        Ok(by_parent)
    }

    async fn mutate(&self, access: &str, cid: &str, operations: Vec<Value>, what: &str) -> R<Vec<Map<String, Value>>> {
        let c = json_call(Method::Post, format!("{}/customers/{cid}/googleAds:mutate", self.base), self.ads_headers(access, cid), json!({ "mutateOperations": operations, "partialFailure": false }), 60_000);
        let body = self.call(c, what).await?;
        Ok(body.get("mutateOperationResponses").and_then(Value::as_array).map(|r| r.iter().map(|x| obj(x).clone()).collect()).unwrap_or_default())
    }

    async fn customer_of(&self, access: &str, cid: &str) -> R<Customer> {
        if let Some(known) = lock(&self.customers).get(cid).cloned() {
            return Ok(known);
        }
        let rows = self.search(access, cid, "SELECT customer.currency_code, customer.time_zone FROM customer LIMIT 1", "reading the account").await?;
        let c = field(first_row(&rows), "customer");
        let zone = c.get("timeZone").and_then(|v| str(v));
        let found = Customer {
            currency: c.get("currencyCode").and_then(|v| str(v)).unwrap_or("USD").to_owned(),
            time_zone: zone.filter(|z| wall_clock::is_time_zone(z)).unwrap_or("UTC").to_owned(),
        };
        lock(&self.customers).insert(cid.to_owned(), found.clone());
        Ok(found)
    }

    async fn locations_of(&self, access: &str, cid: &str, codes: &[String]) -> R<Vec<String>> {
        let mut wanted: Vec<String> = Vec::new();
        for c in codes {
            let code = js_trim(c).to_uppercase();
            if !wanted.contains(&code) {
                wanted.push(code);
            }
        }
        for c in &wanted {
            if !COUNTRY.is_match(c) {
                return Err(refuse(format!("\"{c}\" is not a country code.")));
            }
        }
        let missing: Vec<String> = wanted.iter().filter(|c| !lock(&self.countries).contains_key(*c)).cloned().collect();
        if !missing.is_empty() {
            let query = format!(
                "SELECT geo_target_constant.resource_name, geo_target_constant.country_code FROM geo_target_constant WHERE geo_target_constant.country_code IN ({}) AND geo_target_constant.target_type = 'Country' AND geo_target_constant.status = 'ENABLED'",
                missing.iter().map(|c| format!("'{c}'")).collect::<Vec<_>>().join(", ")
            );
            let rows = self.search(access, cid, &query, "looking up the countries").await?;
            let mut countries = lock(&self.countries);
            for r in rows {
                let g = field(&r, "geoTargetConstant");
                let code = g.get("countryCode").and_then(|v| str(v)).map(str::to_uppercase);
                let name = g.get("resourceName").and_then(|v| str(v));
                if let (Some(code), Some(name)) = (code, name)
                    && !countries.contains_key(&code)
                {
                    countries.insert(code, name.to_owned());
                }
            }
        }
        let countries = lock(&self.countries);
        wanted.iter().map(|c| countries.get(c).cloned().ok_or_else(|| refuse(format!("{LABEL} has no country {c} to target.")))).collect()
    }

    async fn changes_of(&self, access: &str, cid: &str, zone: &str) -> R<Option<HashMap<String, String>>> {
        let today = date_of(self.now(), zone);
        let query = format!(
            "SELECT change_status.resource_type, change_status.last_change_date_time, change_status.campaign, change_status.campaign_budget, change_status.ad_group, change_status.ad_group_ad, change_status.asset, change_status.campaign_asset FROM change_status WHERE change_status.last_change_date_time >= '{}' AND change_status.last_change_date_time <= '{}' ORDER BY change_status.last_change_date_time DESC LIMIT 10000",
            add_days(&today, -29),
            add_days(&today, 1)
        );
        let rows = match self.search(access, cid, &query, "reading the account's changes").await {
            Ok(rows) => rows,
            Err(error) if kind_of(&error) == Some(TroubleKind::Refused) => return Ok(None),
            Err(error) => return Err(error),
        };
        let mut out: HashMap<String, String> = HashMap::new();
        for r in rows {
            let c = field(&r, "changeStatus");
            let kind = c.get("resourceType").and_then(|v| str(v)).unwrap_or("");
            let at = instant_of(c.get("lastChangeDateTime").and_then(|v| str(v)), zone);
            let asset = c.get("campaignAsset").and_then(|v| str(v)).or_else(|| c.get("asset").and_then(|v| str(v)));
            if let (Some(asset), Some(at)) = (asset, &at) {
                let later = later_of(out.get(asset), Some(at));
                out.insert(asset.to_owned(), later);
            }
            let name = if kind == "AD_GROUP_AD" {
                c.get("adGroupAd")
            } else if kind.starts_with("AD_GROUP") {
                c.get("adGroup")
            } else if kind == "CAMPAIGN_BUDGET" {
                c.get("campaignBudget")
            } else if kind.starts_with("CAMPAIGN") {
                c.get("campaign")
            } else {
                None
            }
            .and_then(|v| str(v));
            let (Some(at), Some(name)) = (at, name) else { continue };
            let later = later_of(out.get(name), Some(&at));
            out.insert(name.to_owned(), later);
        }
        Ok(Some(out))
    }

    async fn place_of(&self, access: &str, cid: &str, level: &str, reference: &str) -> R<(String, Option<String>, Vec<(String, String)>)> {
        let query = match level {
            "campaign" => format!("SELECT campaign.id, campaign.campaign_budget FROM campaign WHERE campaign.id = {}", id_ref(reference, "campaign")?),
            "ad-set" => format!("SELECT campaign.id, campaign.campaign_budget FROM ad_group WHERE ad_group.id = {}", id_ref(reference, "Ad set")?),
            _ => format!("SELECT campaign.id, campaign.campaign_budget, ad_group_ad.ad.url_custom_parameters FROM ad_group_ad WHERE ad_group_ad.resource_name = 'customers/{cid}/adGroupAds/{}'", ad_resource(reference)?),
        };
        let rows = self.search(access, cid, &query, "reading it").await?;
        let row = rows.first();
        let campaign = row.and_then(|r| digits(field(r, "campaign").get("id")));
        let (Some(row), Some(campaign)) = (row, campaign) else {
            let named = match level {
                "ad-set" => "Ad set",
                "campaign" => "Ad campaign",
                _ => "ad",
            };
            return Err(trouble(TroubleKind::Gone, format!("{LABEL} has no such {named}.")));
        };
        let budget = field(row, "campaign").get("campaignBudget").and_then(|v| str(v)).map(str::to_owned);
        Ok((campaign, budget, raw_params(obj(field(row, "adGroupAd").get("ad").unwrap_or(&Value::Null)).get("urlCustomParameters"))))
    }

    async fn refuse_own_dates(&self, access: &str, cid: &str, campaign: &str, (start, end, places): (&Option<String>, &Option<String>, &Ordered<bool>), zone: &str) -> R<()> {
        let dates = format!("SELECT campaign.id, campaign.start_date_time, campaign.end_date_time FROM campaign WHERE campaign.id = {campaign}");
        let area = format!("SELECT campaign_criterion.location.geo_target_constant, campaign_criterion.negative FROM campaign_criterion WHERE campaign.id = {campaign} AND campaign_criterion.type IN ('LOCATION', 'PROXIMITY', 'LOCATION_GROUP') AND campaign_criterion.status != 'REMOVED'");
        let (dates, area) = futures::try_join!(self.search(access, cid, &dates, "reading the campaign's dates"), self.search(access, cid, &area, "reading the campaign's area"))?;
        let day = |at: &str| at.split([' ', 'T']).next().unwrap_or("").to_owned();
        let held = |key: &str| field(first_row(&dates), "campaign").get(key).and_then(|v| str(v)).map(day).filter(|d| !d.starts_with("2037-12-3"));
        let (starts, ends) = (held("startDateTime").filter(|d| *d > date_of(self.now(), zone)), held("endDateTime"));
        let mut there: Vec<(String, bool)> = area
            .iter()
            .map(|r| field(r, "campaignCriterion"))
            .map(|c| (field(c, "location").get("geoTargetConstant").and_then(|v| str(v)).unwrap_or("").to_owned(), c.get("negative") == Some(&Value::Bool(true))))
            .collect();
        let mut here: Vec<(String, bool)> = places.iter().map(|(geo, negative)| (geo.to_owned(), *negative)).collect();
        there.sort();
        here.sort();
        let (what, it) = if start.as_deref().map(day) != starts {
            ("start", starts.unwrap_or_else(|| "already begun".into()))
        } else if end.is_some() && end.as_deref().map(day) != ends {
            ("end", ends.unwrap_or_else(|| "open".into()))
        } else if !here.is_empty() && here != there {
            ("area", "not this one".into())
        } else {
            return Ok(());
        };
        Err(refuse(format!("The {what} is the whole Ad campaign's there: {it}. Give this Ad set the same {what}, or put it in a new Ad campaign.")))
    }

    fn destination_of(&self, cid: &str, product: &str) -> Value {
        let mut out = Map::new();
        out.insert("operatingAccount".into(), json!({ "accountType": "GOOGLE_ADS", "accountId": cid }));
        if let Some(manager) = self.manager_for(cid) {
            out.insert("loginAccount".into(), json!({ "accountType": "GOOGLE_ADS", "accountId": manager }));
        }
        out.insert("productDestinationId".into(), json!(product));
        Value::Object(out)
    }

    async fn ingest(&self, access: &str, cid: &str, list: &str, people: &Value, agreed: bool) -> R<()> {
        let mut members = Vec::new();
        for person in people.as_array().into_iter().flatten() {
            let ids = identifiers_of(person);
            if !ids.is_empty() {
                members.push(json!({ "userData": { "userIdentifiers": ids } }));
            }
        }
        let mut at = 0;
        while at < members.len() {
            let chunk = &members[at..members.len().min(at + MEMBERS_PER_CALL)];
            let mut body = json!({
                "destinations": [self.destination_of(cid, list)],
                "audienceMembers": chunk,
                "encoding": "HEX",
                "termsOfService": { "customerMatchTermsOfServiceStatus": "ACCEPTED" },
            });
            if agreed {
                body["consent"] = consent();
            }
            self.call(json_call(Method::Post, format!("{DATA_MANAGER}/audienceMembers:ingest"), bearer(access), body, 120_000), "sending the audience's people").await?;
            at += MEMBERS_PER_CALL;
        }
        Ok(())
    }

    async fn take_out(&self, access: &str, cid: &str, list: &str, people: &Value, leaving: &Value) -> R<()> {
        let there: HashSet<String> = people.as_array().into_iter().flatten().flat_map(identifiers_of).map(|id| id.to_string()).collect();
        let members: Vec<Value> = leaving
            .as_array()
            .into_iter()
            .flatten()
            .map(|person| {
                let shared = |id: &Value| person["shared"].as_array().is_some_and(|all| all.iter().any(|hash| *hash == id["emailAddress"] || *hash == id["phoneNumber"]));
                identifiers_of(person).into_iter().filter(|id| !there.contains(&id.to_string()) && !shared(id)).collect::<Vec<_>>()
            })
            .filter(|ids| !ids.is_empty())
            .map(|ids| json!({ "userData": { "userIdentifiers": ids } }))
            .collect();
        for chunk in members.chunks(MEMBERS_PER_CALL) {
            let body = json!({ "destinations": [self.destination_of(cid, list)], "audienceMembers": chunk, "encoding": "HEX" });
            self.call(json_call(Method::Post, format!("{DATA_MANAGER}/audienceMembers:remove"), bearer(access), body, 120_000), "taking people out of the audience").await?;
        }
        Ok(())
    }

    async fn read_submissions(&self, token: &str, account_ref: &str, form_ref: Option<&str>, since: Option<&str>) -> Value {
        let result: R<Value> = async {
            let access = self.access_of(token).await?;
            let cid = self.customer_id(account_ref)?;
            let mut conditions: Vec<String> = Vec::new();
            if let Some(form_ref) = form_ref.filter(|f| !f.is_empty()) {
                conditions.push(format!("lead_form_submission_data.asset = 'customers/{cid}/assets/{}'", id_ref(form_ref, "asset")?));
            }
            if let Some(since) = since.filter(|s| !s.is_empty()) {
                let zone = self.customer_of(&access, &cid).await?.time_zone;
                let Some(at) = date_parse(since) else { return Err(plain("Invalid time value")) };
                let after = add_days(&date_of(at, &zone), -1);
                conditions.push(format!("lead_form_submission_data.submission_date_time >= '{after}'"));
            }
            let query = if conditions.is_empty() { SUBMISSIONS.to_owned() } else { format!("{SUBMISSIONS} WHERE {}", conditions.join(" AND ")) };
            let rows = self.search(&access, &cid, &query, "reading lead form submissions").await?;
            Ok(json!({ "ok": true, "leads": rows.iter().flat_map(submission).collect::<Vec<_>>() }))
        }
        .await;
        result.unwrap_or_else(|error| refusal_of(&error, LABEL))
    }
}

const NOT_COUNTED: &str = "Sent without a recorded yes, so Google won't count it.";
const MAYBE_NOT_COUNTED: &str = "Sent without a recorded yes, so Google may not count it.";

fn consent() -> Value {
    json!({ "adUserData": "CONSENT_GRANTED", "adPersonalization": "CONSENT_GRANTED" })
}

fn has(change: &Value, key: &str) -> bool {
    change.get(key).is_some()
}

fn str_of(value: &Value) -> Option<&str> {
    value.as_str()
}

impl Inner {
    async fn connect(&self, code: &str, context: &Value) -> Value {
        if !madops_base::js::truthy(context) {
            return json!({ "ok": false, "reason": format!("Connect {LABEL} through its sign-in link.") });
        }
        self.connect_signed(code, context).await.unwrap_or_else(|error| refusal_of(&error, LABEL))
    }

    async fn connect_signed(&self, code: &str, context: &Value) -> R<Value> {
        let first = self.google.exchange(code, context["state"].as_str()).await?;
        let scopes: Vec<String> = first.extra("scope").unwrap_or("").split(' ').map(str::to_owned).collect();
        if !scopes.iter().any(|s| s == ADWORDS) {
            return Ok(json!({ "ok": true, "accounts": [], "pages": [], "token": "none", "rights": [] }));
        }
        let listed = self.call(json_call(Method::Get, format!("{}/customers:listAccessibleCustomers", self.base), bearer(&first.access), Value::Null, 30_000).without_json(), "listing the accounts").await?;
        let ids: Vec<String> = listed.get("resourceNames").and_then(Value::as_array).into_iter().flatten().filter_map(|r| r.as_str().and_then(|r| CUSTOMER.captures(r)).map(|m| m[1].to_owned())).collect();
        let mut accounts: Vec<Value> = Vec::new();
        let mut skipped: Option<String> = None;
        let add = |accounts: &mut Vec<Value>, c: &Map<String, Value>, id: &str, through: Option<&str>| -> R<()> {
            for a in accounts.iter() {
                if self.customer_id(a["ref"].as_str().unwrap_or(""))? == id {
                    return Ok(());
                }
            }
            let zone = c.get("timeZone").and_then(|v| str(v));
            let found = Customer { currency: c.get("currencyCode").and_then(|v| str(v)).unwrap_or("USD").to_owned(), time_zone: zone.filter(|z| wall_clock::is_time_zone(z)).unwrap_or("UTC").to_owned() };
            lock(&self.customers).insert(id.to_owned(), found.clone());
            let name = c.get("descriptiveName").and_then(|v| str(v)).map(str::to_owned).unwrap_or_else(|| {
                let cut_at = |from: usize, to: Option<usize>| id.chars().skip(from).take(to.map_or(usize::MAX, |t| t.saturating_sub(from))).collect::<String>();
                format!("{LABEL} {}-{}-{}", cut_at(0, Some(3)), cut_at(3, Some(6)), cut_at(6, None))
            });
            let name = if c.get("testAccount") == Some(&Value::Bool(true)) { format!("{name} (test account)") } else { name };
            accounts.push(json!({ "ref": through.map_or_else(|| id.to_owned(), |t| format!("{id}@{t}")), "name": name, "currency": found.currency, "timeZone": found.time_zone }));
            Ok(())
        };
        for id in &ids {
            let attempt: R<()> = async {
                let rows = self
                    .search(&first.access, id, "SELECT customer.id, customer.descriptive_name, customer.currency_code, customer.time_zone, customer.manager, customer.test_account, customer.status FROM customer LIMIT 1", "reading an account")
                    .await?;
                let c = field(first_row(&rows), "customer").clone();
                if c.get("status").and_then(|v| str(v)).unwrap_or("ENABLED") != "ENABLED" {
                    return Ok(());
                }
                if c.get("manager") != Some(&Value::Bool(true)) {
                    return add(&mut accounts, &c, id, None);
                }
                lock(&self.managers).insert(id.clone(), id.clone());
                let clients = self
                    .search(&first.access, id, "SELECT customer_client.id, customer_client.descriptive_name, customer_client.currency_code, customer_client.time_zone, customer_client.manager, customer_client.test_account, customer_client.status FROM customer_client WHERE customer_client.level = 1", "listing the accounts it manages")
                    .await?;
                for row in clients {
                    let k = field(&row, "customerClient");
                    let Some(child) = digits(k.get("id")) else { continue };
                    if k.get("manager") == Some(&Value::Bool(true)) || k.get("status").and_then(|v| str(v)).unwrap_or("ENABLED") != "ENABLED" {
                        continue;
                    }
                    lock(&self.managers).insert(child.clone(), id.clone());
                    add(&mut accounts, k, &child, Some(id))?;
                }
                Ok(())
            }
            .await;
            match attempt {
                Ok(()) => {}
                Err(error) if matches!(kind_of(&error), Some(TroubleKind::Refused | TroubleKind::Revoked | TroubleKind::Gone)) => {
                    if skipped.is_none() {
                        skipped = Some(error.to_string());
                    }
                }
                Err(error) => return Err(error),
            }
        }
        if accounts.is_empty() {
            return Ok(json!({ "ok": false, "reason": skipped.unwrap_or_else(|| format!("This Google account reaches no {LABEL} account that runs ads (manager accounts are left out). Make one in Google Ads, or ask its owner for access, then connect again.")) }));
        }
        let mut subjects = Vec::new();
        for a in &accounts {
            subjects.push(self.customer_id(a["ref"].as_str().unwrap_or(""))?);
        }
        subjects.sort_by(|a, b| madops_base::json::js_cmp(a, b));
        let subject = subjects.first().cloned().unwrap_or_default();
        let place = &context["place"];
        let grant_place = GrantPlace { account_id: place["accountId"].as_str().unwrap_or("").to_owned(), sub_account_id: place["subAccountId"].as_str().unwrap_or("").to_owned() };
        let Some(refresh) = self.google.lasting(&first, &grant_place, &subject).await? else {
            return Ok(json!({ "ok": false, "reason": "Google did not hand back a lasting sign-in. Remove this app's access in the Google account's security settings, then connect again." }));
        };
        let refs: Vec<String> = accounts.iter().map(|a| a["ref"].as_str().unwrap_or("").to_owned()).collect();
        let tokens = Tokens { refresh: Some(refresh), ..first };
        let token = self.keeper.keep(&grant_place, KeepInput { network: NAME.into(), subject, refs, tokens, app: fingerprint(&self.app.credentials.client_id) }).await?;
        Ok(json!({ "ok": true, "accounts": accounts, "pages": [], "token": token, "rights": ["ads"] }))
    }

    async fn publish(&self, token: &str, account_ref: &str, spec: &Value) -> R<Value> {
        let access = self.access_of(token).await?;
        let cid = self.customer_id(account_ref)?;
        let ad = ad_body(&creative_of(&spec["creatives"])?)?;
        let zone = self.customer_of(&access, &cid).await?.time_zone;
        let paused = self.app.create_paused;
        let group_ref = match str_of(&spec["adSet"]["ref"]) {
            None => None,
            Some(r) => Some(id_ref(r, "Ad set")?),
        };
        let campaign_ref = match (str_of(&spec["campaign"]["ref"]), &group_ref) {
            (Some(r), _) => Some(id_ref(r, "campaign")?),
            (None, None) => None,
            (None, Some(group)) => Some(self.place_of(&access, &cid, "ad-set", group).await?.0),
        };
        let campaign_name = format!("customers/{cid}/campaigns/{}", campaign_ref.as_deref().unwrap_or("-2"));
        let group_name = format!("customers/{cid}/adGroups/{}", group_ref.as_deref().unwrap_or("-3"));
        let start = start_of(spec["startsAt"].as_str().unwrap_or(""), &zone, self.now());
        let end = spec["endsAt"].as_str().map(|e| end_of(e, &zone)).transpose()?;
        let mut places: Ordered<bool> = Ordered::new();
        if group_ref.is_none() {
            let countries: Vec<String> = spec["targeting"]["countries"].as_array().into_iter().flatten().map(|c| c.as_str().unwrap_or("").to_owned()).collect();
            for location in self.locations_of(&access, &cid, &countries).await? {
                places.insert(location, false);
            }
            for place in spec["targeting"]["places"].as_array().into_iter().flatten() {
                places.insert(place_resource(place["ref"].as_str().unwrap_or(""))?, place.get("exclude") == Some(&Value::Bool(true)));
            }
            if let Some(id) = &campaign_ref {
                self.refuse_own_dates(&access, &cid, id, (&start, &end, &places), &zone).await?;
            }
        }
        let mut ops: Vec<Value> = Vec::new();
        if campaign_ref.is_none() {
            if spec["budget"]["kind"].as_str() != Some("daily") {
                return Err(refuse(format!("{LABEL} takes a daily budget only; set the Ad campaign's budget per day.")));
            }
            let budget_name = format!("customers/{cid}/campaignBudgets/-1");
            let campaign_key = key_value(spec["campaign"]["key"].as_str().unwrap_or(""));
            let tail: String = campaign_key.chars().skip(campaign_key.chars().count().saturating_sub(12)).collect();
            ops.push(json!({ "campaignBudgetOperation": { "create": {
                "resourceName": budget_name,
                "name": format!("{} ({tail})", cut(spec["campaign"]["name"].as_str().unwrap_or(""), 200)),
                "amountMicros": spec["budget"]["amountMicros"],
                "deliveryMethod": "STANDARD",
                "explicitlyShared": false,
            } } }));
            let mut create = Map::new();
            create.insert("resourceName".into(), json!(campaign_name));
            create.insert("name".into(), spec["campaign"]["name"].clone());
            create.insert("status".into(), json!(if paused { "PAUSED" } else { "ENABLED" }));
            create.insert("advertisingChannelType".into(), json!("SEARCH"));
            create.insert("campaignBudget".into(), json!(budget_name));
            for (k, v) in bidding_operation(spec["campaign"].get("bidding"))?.0 {
                create.insert(k, v);
            }
            create.insert("networkSettings".into(), json!({ "targetGoogleSearch": true, "targetSearchNetwork": true, "targetContentNetwork": false, "targetPartnerSearchNetwork": false }));
            create.insert("containsEuPoliticalAdvertising".into(), json!("DOES_NOT_CONTAIN_EU_POLITICAL_ADVERTISING"));
            create.insert("urlCustomParameters".into(), params(&[(KEY, campaign_key.clone()), (GOAL, spec["objective"].as_str().unwrap_or("").to_owned())]));
            if let Some(start) = start {
                create.insert("startDateTime".into(), json!(start));
            }
            if let Some(end) = end {
                create.insert("endDateTime".into(), json!(end));
            }
            ops.push(json!({ "campaignOperation": { "create": Value::Object(create) } }));
            let negatives = spec["campaign"]["negativeKeywords"].as_array().cloned().unwrap_or_default();
            for k in crate::ad_keywords::keyword_criteria(&negatives) {
                ops.push(json!({ "campaignCriterionOperation": { "create": { "campaign": campaign_name, "negative": true, "keyword": { "text": k["text"], "matchType": k["matchType"].as_str().unwrap_or("").to_uppercase() } } } }));
            }
            for (geo, negative) in places.iter() {
                let mut create = Map::new();
                create.insert("campaign".into(), json!(campaign_name));
                create.insert("location".into(), json!({ "geoTargetConstant": geo }));
                if *negative {
                    create.insert("negative".into(), json!(true));
                }
                ops.push(json!({ "campaignCriterionOperation": { "create": Value::Object(create) } }));
            }
        }
        if group_ref.is_none() {
            let audience = match spec.get("audienceRef").filter(|a| !a.is_null()) {
                None => None,
                Some(a) => Some(id_ref_value(a, "audience")?),
            };
            let mut create = Map::new();
            create.insert("resourceName".into(), json!(group_name));
            create.insert("campaign".into(), json!(campaign_name));
            create.insert("name".into(), spec["adSet"]["name"].clone());
            create.insert("status".into(), json!(if paused && campaign_ref.is_some() { "PAUSED" } else { "ENABLED" }));
            create.insert("type".into(), json!("SEARCH_STANDARD"));
            if spec["campaign"]["bidding"]["strategy"].as_str() == Some("manual_cpc") && !spec["adSet"]["cpcBidMicros"].is_null() {
                create.insert("cpcBidMicros".into(), spec["adSet"]["cpcBidMicros"].clone());
            }
            create.insert("urlCustomParameters".into(), params(&[(KEY, key_value(spec["adSet"]["key"].as_str().unwrap_or("")))]));
            if audience.is_some() {
                create.insert("targetingSetting".into(), json!({ "targetRestrictions": [{ "targetingDimension": "AUDIENCE", "bidOnly": false }] }));
            }
            ops.push(json!({ "adGroupOperation": { "create": Value::Object(create) } }));
            let keywords = spec["targeting"]["keywords"].as_array().cloned().unwrap_or_default();
            for k in crate::ad_keywords::keyword_criteria(&keywords) {
                ops.push(json!({ "adGroupCriterionOperation": { "create": { "adGroup": group_name, "status": "ENABLED", "negative": k["negative"], "keyword": { "text": k["text"], "matchType": k["matchType"].as_str().unwrap_or("").to_uppercase() } } } }));
            }
            if let Some(audience) = &audience {
                ops.push(json!({ "adGroupCriterionOperation": { "create": { "adGroup": group_name, "status": "ENABLED", "userList": { "userList": format!("customers/{cid}/userLists/{audience}") } } } }));
            }
            let genders: Vec<&str> = spec["targeting"]["genders"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            let male = genders.contains(&"male");
            let female = genders.contains(&"female");
            if male != female {
                ops.push(json!({ "adGroupCriterionOperation": { "create": { "adGroup": group_name, "negative": true, "gender": { "type": if male { "FEMALE" } else { "MALE" } } } } }));
            }
        }
        let lead_form = spec.get("leadForm").filter(|f| madops_base::js::truthy(f));
        let lead_form_given = spec.get("leadFormRef").filter(|f| madops_base::js::truthy(f));
        if lead_form.is_some() || lead_form_given.is_some() {
            if lead_form.is_some() && lead_form_given.is_some() {
                return Err(refuse("Choose an existing Google lead form or create a new one."));
            }
            let asset = format!(
                "customers/{cid}/assets/{}",
                match lead_form_given {
                    Some(r) => id_ref_value(r, "asset")?,
                    None => "-4".to_owned(),
                }
            );
            if let Some(form) = lead_form {
                ops.push(json!({ "assetOperation": { "create": { "resourceName": asset, "name": form["name"], "leadFormAsset": lead_asset(form, spec.get("leadWebhook"))? } } }));
            }
            let linked = if campaign_ref.as_deref().is_some_and(|c| !c.is_empty()) && lead_form_given.is_some() {
                self.search(
                    &access,
                    &cid,
                    &format!("SELECT campaign_asset.asset FROM campaign_asset WHERE campaign_asset.campaign = '{campaign_name}' AND campaign_asset.asset = '{asset}' AND campaign_asset.field_type = 'LEAD_FORM' AND campaign_asset.status = 'ENABLED'"),
                    "checking the campaign lead form",
                )
                .await?
            } else {
                Vec::new()
            };
            if linked.is_empty() {
                ops.push(json!({ "campaignAssetOperation": { "create": { "campaign": campaign_name, "asset": asset, "fieldType": "LEAD_FORM" } } }));
            }
        }
        let ad_paused = paused && group_ref.is_some();
        let mut ad_value = ad;
        ad_value.insert("urlCustomParameters".into(), params(&[(KEY, key_value(spec["key"].as_str().unwrap_or(""))), (AD_NAME, name_value(spec["name"].as_str().unwrap_or("")))]));
        ops.push(json!({ "adGroupAdOperation": { "create": { "adGroup": group_name, "status": if ad_paused { "PAUSED" } else { "ENABLED" }, "ad": Value::Object(ad_value) } } }));
        let lost = |why: &str| Ok(json!({ "ok": false, "unsure": "ad", "reason": format!("{LABEL} may have made the ad, but its answer was lost ({why}).") }));
        let answers = match self.mutate(&access, &cid, ops, "the ad").await {
            Err(error) if may_have_made(&error) => return lost(&error.to_string()),
            answers => answers?,
        };
        let named = |key: &str| answers.iter().find_map(|a| field(a, key).get("resourceName").and_then(|v| str(v)).map(str::to_owned));
        let lead_form_ref: Option<Value> = if lead_form.is_some() {
            last_id(named("assetResult").as_deref()).map(Value::String)
        } else {
            Some(spec.get("leadFormRef").cloned().filter(|v| !v.is_null()).unwrap_or(Value::Null))
        };
        let made_campaign = campaign_ref.clone().or_else(|| last_id(named("campaignResult").as_deref()));
        let made_group = group_ref.clone().or_else(|| last_id(named("adGroupResult").as_deref()));
        let reference = ad_ref_of_name(named("adGroupAdResult").as_deref());
        let (Some(lead_form_ref), Some(made_campaign), Some(made_group), Some(reference)) = (lead_form_ref, made_campaign, made_group, reference) else {
            return lost("no id in the answer");
        };
        let mut status = if ad_paused { "paused" } else { "in-review" };
        let mut reason: Option<String> = None;
        let review = self
            .search(
                &access,
                &cid,
                &format!("SELECT ad_group_ad.status, ad_group_ad.policy_summary.approval_status, ad_group_ad.policy_summary.review_status, ad_group_ad.policy_summary.policy_topic_entries FROM ad_group_ad WHERE ad_group_ad.resource_name = 'customers/{cid}/adGroupAds/{reference}'"),
                "reading the ad's review",
            )
            .await;
        if let Ok(rows) = review {
            let a = field(first_row(&rows), "adGroupAd");
            let summary = obj(a.get("policySummary").unwrap_or(&Value::Null));
            let approval = summary.get("approvalStatus").and_then(|v| str(v)).unwrap_or("");
            status = ad_delivery(a.get("status").and_then(|v| str(v)).unwrap_or(if ad_paused { "PAUSED" } else { "ENABLED" }), summary);
            reason = ad_reason(status, approval, summary);
        }
        Ok(json!({ "ok": true, "ref": reference, "status": status, "reason": reason, "leadFormRef": lead_form_ref, "campaignRef": made_campaign, "adSetRef": made_group }))
    }

    async fn update(&self, token: &str, account_ref: &str, reference: &str, change: &Value, level: &str) -> R<Value> {
        let access = self.access_of(token).await?;
        let cid = self.customer_id(account_ref)?;
        if has(change, "budget") && change["budget"]["kind"].as_str() != Some("daily") {
            return Err(refuse(format!("{LABEL} takes a daily budget only; set the budget per day.")));
        }
        let mut ops: Vec<Value> = Vec::new();
        let campaign_wide = has(change, "budget") || has(change, "endsAt");
        let ad_name = level == "ad" && has(change, "name");
        let place = if campaign_wide || ad_name { Some(self.place_of(&access, &cid, level, reference).await?) } else { None };
        let campaign_id = if level == "campaign" { Some(id_ref(reference, "campaign")?) } else { place.as_ref().map(|p| p.0.clone()) };
        let mut campaign = Map::new();
        let mut campaign_mask: Vec<String> = Vec::new();
        if level == "campaign" && has(change, "name") {
            campaign.insert("name".into(), change["name"].clone());
            campaign_mask.push("name".into());
        }
        let bidding = change.get("bidding").filter(|b| madops_base::js::truthy(b));
        if level == "campaign"
            && let Some(bidding) = bidding
        {
            let (fields, mask) = bidding_operation(Some(bidding))?;
            for (k, v) in fields {
                campaign.insert(k, v);
            }
            campaign_mask.push(mask.into());
        }
        let mut kept: Option<Map<String, Value>> = None;
        if has(change, "endsAt") {
            let zone = self.customer_of(&access, &cid).await?.time_zone;
            let mut held = Map::new();
            match change["endsAt"].as_str() {
                Some(ends) if !change["endsAt"].is_null() => {
                    let end = end_of(ends, &zone)?;
                    campaign.insert("endDateTime".into(), json!(end));
                    held.insert("endsAt".into(), json!(instant_of(Some(&end), &zone)));
                }
                _ if change["endsAt"].is_null() => {
                    held.insert("endsAt".into(), Value::Null);
                }
                _ => {
                    let end = end_of(&madops_base::z::value_string(&change["endsAt"]), &zone)?;
                    campaign.insert("endDateTime".into(), json!(end));
                    held.insert("endsAt".into(), json!(instant_of(Some(&end), &zone)));
                }
            }
            kept = Some(held);
            campaign_mask.push("end_date_time".into());
        }
        if !campaign_mask.is_empty()
            && let Some(id) = &campaign_id
        {
            let mut update = Map::new();
            update.insert("resourceName".into(), json!(format!("customers/{cid}/campaigns/{id}")));
            for (k, v) in campaign {
                update.insert(k, v);
            }
            ops.push(json!({ "campaignOperation": { "update": Value::Object(update), "updateMask": campaign_mask.join(",") } }));
        }
        if has(change, "budget") {
            let Some(budget) = place.as_ref().and_then(|p| p.1.clone()) else { return Err(refuse(format!("{LABEL} holds no budget for this campaign."))) };
            ops.push(json!({ "campaignBudgetOperation": { "update": { "resourceName": budget, "amountMicros": change["budget"]["amountMicros"] }, "updateMask": "amount_micros" } }));
        }
        if level == "ad-set" && (has(change, "name") || has(change, "cpcBidMicros")) {
            let mut update = Map::new();
            update.insert("resourceName".into(), json!(format!("customers/{cid}/adGroups/{}", id_ref(reference, "Ad set")?)));
            if has(change, "name") {
                update.insert("name".into(), change["name"].clone());
            }
            if !change["cpcBidMicros"].is_null() {
                update.insert("cpcBidMicros".into(), change["cpcBidMicros"].clone());
            }
            let mut mask = Vec::new();
            if has(change, "name") {
                mask.push("name");
            }
            if has(change, "cpcBidMicros") {
                mask.push("cpc_bid_micros");
            }
            ops.push(json!({ "adGroupOperation": { "update": Value::Object(update), "updateMask": mask.join(",") } }));
        }
        if level == "ad" && (has(change, "name") || has(change, "creatives")) {
            let mut update = Map::new();
            update.insert("resourceName".into(), json!(format!("customers/{cid}/ads/{}", ad_ref(reference)?.1)));
            let mut mask: Vec<&str> = Vec::new();
            if has(change, "creatives") {
                for (k, v) in ad_body(&creative_of(&change["creatives"])?)? {
                    update.insert(k, v);
                }
                mask.extend(["final_urls", "responsive_search_ad.headlines", "responsive_search_ad.descriptions"]);
            }
            if has(change, "name") {
                let mut list: Vec<Value> = place.as_ref().map(|p| p.2.clone()).unwrap_or_default().into_iter().filter(|(k, _)| k.to_lowercase() != AD_NAME).map(|(k, v)| json!({ "key": k, "value": v })).collect();
                list.push(json!({ "key": AD_NAME, "value": name_value(change["name"].as_str().unwrap_or("")) }));
                update.insert("urlCustomParameters".into(), Value::Array(list));
                mask.push("url_custom_parameters");
            }
            ops.push(json!({ "adOperation": { "update": Value::Object(update), "updateMask": mask.join(",") } }));
        }
        if !ops.is_empty() {
            self.mutate(&access, &cid, ops, "the change").await?;
        }
        if bidding.is_some()
            && let Some(id) = &campaign_id
        {
            let rows = self.search(&access, &cid, &format!("SELECT {BIDDING_FIELDS} FROM campaign WHERE campaign.id = {id}"), "reading the bidding strategy").await?;
            let Some(row) = rows.first() else { return Err(refuse("Google Ads did not return the updated campaign.")) };
            kept.get_or_insert_with(Map::new).insert("bidding".into(), campaign_bidding(row));
        }
        Ok(match kept {
            None => json!({ "ok": true }),
            Some(kept) => json!({ "ok": true, "kept": kept }),
        })
    }

    fn level_resource(&self, cid: &str, reference: &str, level: &str) -> R<String> {
        Ok(match level {
            "campaign" => format!("customers/{cid}/campaigns/{}", id_ref(reference, "campaign")?),
            "ad-set" => format!("customers/{cid}/adGroups/{}", id_ref(reference, "Ad set")?),
            _ => format!("customers/{cid}/adGroupAds/{}", ad_resource(reference)?),
        })
    }

    fn operation_key(level: &str) -> &'static str {
        match level {
            "campaign" => "campaignOperation",
            "ad-set" => "adGroupOperation",
            _ => "adGroupAdOperation",
        }
    }

    async fn set_status(&self, token: &str, account_ref: &str, reference: &str, status: &str, level: &str) -> R<Value> {
        let access = self.access_of(token).await?;
        let cid = self.customer_id(account_ref)?;
        let to = if status == "active" { "ENABLED" } else { "PAUSED" };
        let resource = self.level_resource(&cid, reference, level)?;
        let op = json!({ Self::operation_key(level): { "update": { "resourceName": resource, "status": to }, "updateMask": "status" } });
        self.mutate(&access, &cid, vec![op], if status == "active" { "resuming it" } else { "pausing it" }).await?;
        Ok(json!({ "ok": true }))
    }

    async fn remove(&self, token: &str, account_ref: &str, reference: &str, level: &str) -> R<Value> {
        let access = self.access_of(token).await?;
        let cid = self.customer_id(account_ref)?;
        let resource = self.level_resource(&cid, reference, level)?;
        let (from, fields) = match level {
            "campaign" => ("campaign", "campaign.status"),
            "ad-set" => ("ad_group", "ad_group.status, campaign.status"),
            _ => ("ad_group_ad", "ad_group_ad.status, ad_group.status, campaign.status"),
        };
        let rows = self.search(&access, &cid, &format!("SELECT {fields} FROM {from} WHERE {from}.resource_name = '{resource}'"), "reading it before removing it").await?;
        let Some(row) = rows.first() else { return Ok(json!({ "ok": true })) };
        if ["campaign", "adGroup", "adGroupAd"].iter().any(|k| field(row, k).get("status").and_then(|v| str(v)) == Some("REMOVED")) {
            return Ok(json!({ "ok": true }));
        }
        let op = json!({ Self::operation_key(level): { "remove": resource } });
        self.mutate(&access, &cid, vec![op], "removing it").await?;
        Ok(json!({ "ok": true }))
    }

    async fn remove_audience(&self, token: &str, account_ref: &str, reference: &str, made: Option<&str>) -> R<Value> {
        let access = self.access_of(token).await?;
        let cid = self.customer_id(account_ref)?;
        let id = id_ref(reference, "audience")?;
        if made == Some("people") {
            let mut c = Call::new(Method::Delete, format!("{DATA_MANAGER}/accountTypes/GOOGLE_ADS/accounts/{cid}/userLists/{id}"));
            c.headers = self.manager_headers(&access, &cid);
            c.timeout_ms = Some(30_000);
            let answer = (self.http)(c).await?;
            if answer.status == 404 || (200..300).contains(&answer.status) {
                return Ok(json!({ "ok": true }));
            }
            return Err(CallError::Trouble(failure(&answer, "removing the audience")));
        }
        let resource = format!("customers/{cid}/userLists/{id}");
        let found = self.search(&access, &cid, &format!("SELECT user_list.id FROM user_list WHERE user_list.resource_name = '{resource}'"), "reading the audience").await?;
        if !found.is_empty() {
            self.mutate(&access, &cid, vec![json!({ "userListOperation": { "remove": resource } })], "removing the audience").await?;
        }
        Ok(json!({ "ok": true }))
    }

    async fn search_targeting(&self, token: &str, account_ref: &str, kind: &str, query: &str) -> R<Value> {
        if kind != "places" {
            return Ok(json!({ "ok": true, "results": [] }));
        }
        let access = self.access_of(token).await?;
        self.customer_id(account_ref)?;
        let body = json!({ "locale": "en", "locationNames": { "names": [cut(&js_trim(query), 100)] } });
        let got = self.call(json_call(Method::Post, format!("{}/geoTargetConstants:suggest", self.base), bearer(&access), body, 30_000), "the places search").await?;
        let mut results: Vec<Value> = Vec::new();
        for s in got.get("geoTargetConstantSuggestions").and_then(Value::as_array).into_iter().flatten() {
            let g = obj(obj(s).get("geoTargetConstant").unwrap_or(&Value::Null));
            let (Some(reference), Some(name)) = (g.get("resourceName").and_then(|v| str(v)), g.get("name").and_then(|v| str(v))) else { continue };
            if g.get("status").and_then(|v| str(v)).unwrap_or("ENABLED") != "ENABLED" || results.iter().any(|r| r["ref"].as_str() == Some(reference)) {
                continue;
            }
            results.push(json!({ "ref": reference, "name": name, "kind": g.get("targetType").and_then(|v| str(v)), "detail": g.get("canonicalName").and_then(|v| str(v)) }));
        }
        Ok(json!({ "ok": true, "results": results }))
    }
}

trait WithoutJson {
    fn without_json(self) -> Self;
}

impl WithoutJson for Call {
    fn without_json(mut self) -> Self {
        self.json = None;
        self
    }
}

#[derive(Default)]
struct Day {
    spend: f64,
    impressions: f64,
    clicks: f64,
    results: f64,
    leads: f64,
    conversions: f64,
}

struct CampaignRow {
    net: Value,
    removed: bool,
    starts_at: String,
    ends_at: Option<String>,
    resource: String,
}

struct GroupRow {
    net: Value,
    removed: bool,
    campaign_ref: String,
    key_set: bool,
}

fn ref_of_row(r: &Map<String, Value>) -> Option<(String, String)> {
    let group = digits(field(r, "adGroup").get("id"))?;
    let ad = digits(obj(field(r, "adGroupAd").get("ad").unwrap_or(&Value::Null)).get("id"))?;
    Some((group.clone(), format!("{group}~{ad}")))
}

fn present(value: Option<&Value>) -> Option<&Value> {
    value.filter(|v| !v.is_null())
}

impl Inner {
    async fn ads(&self, token: &str, account_ref: &str, since: Option<&str>, forms_synced_at: Option<&str>) -> R<Value> {
        let access = self.access_of(token).await?;
        let cid = self.customer_id(account_ref)?;
        let Customer { currency, time_zone } = self.customer_of(&access, &cid).await?;
        let listed = self.changes_of(&access, &cid, &time_zone).await?;
        if let (Some(since), Some(listed)) = (since, &listed)
            && !changed_since(listed, since)
        {
            return Ok(json!({ "ok": true, "unchanged": true, "ads": [], "campaigns": [], "adSets": [] }));
        }
        let changes = listed.clone().unwrap_or_default();
        let today = date_of(self.now(), &time_zone);
        let from = add_days(&today, -(DAYS - 1));
        let campaign_query = format!(
            "SELECT campaign.id, campaign.name, campaign.advertising_channel_type, campaign.status, campaign.serving_status, customer.status, {BIDDING_FIELDS}, campaign.start_date_time, campaign.end_date_time, campaign.url_custom_parameters, campaign.campaign_budget, campaign_budget.amount_micros, campaign_budget.total_amount_micros, campaign_budget.period FROM campaign WHERE campaign.advertising_channel_type IN ('SEARCH', 'DISPLAY', 'LOCAL_SERVICES')"
        );
        let group_query = format!("SELECT campaign.id, ad_group.id, ad_group.name, ad_group.status, ad_group.cpc_bid_micros, ad_group.url_custom_parameters FROM ad_group WHERE {CHANNELS}");
        let ad_query = format!(
            "SELECT ad_group.id, ad_group_ad.ad.id, ad_group_ad.status, ad_group_ad.policy_summary.approval_status, ad_group_ad.policy_summary.review_status, ad_group_ad.policy_summary.policy_topic_entries, ad_group_ad.ad.url_custom_parameters, ad_group_ad.ad.name, ad_group_ad.ad.responsive_search_ad.headlines FROM ad_group_ad WHERE {CHANNELS}"
        );
        let day_query = format!("SELECT ad_group.id, ad_group_ad.ad.id, segments.date, metrics.cost_micros, metrics.impressions, metrics.clicks, metrics.conversions FROM ad_group_ad WHERE segments.date BETWEEN '{from}' AND '{today}' AND {CHANNELS}");
        let (campaign_rows, group_rows, ad_rows, day_rows, campaign_keywords, group_keywords) = futures::try_join!(
            self.search(&access, &cid, &campaign_query, "reading the account's campaigns"),
            self.search(&access, &cid, &group_query, "reading the account's ad groups"),
            self.search(&access, &cid, &ad_query, "reading the account's ads"),
            self.search(&access, &cid, &day_query, "reading the ads' figures"),
            self.keywords_of(&access, &cid, "campaign"),
            self.keywords_of(&access, &cid, "ad_group"),
        )?;

        let mut days: HashMap<String, HashMap<String, Day>> = HashMap::new();
        for r in &day_rows {
            let at = ref_of_row(r);
            let day = field(r, "segments").get("date").and_then(|v| str(v));
            let (Some((_, reference)), Some(day)) = (at, day) else { continue };
            let m = field(r, "metrics");
            let figure = |key: &str| m.get(key).and_then(num).unwrap_or(0.0);
            let clicks = figure("clicks");
            let conversions = figure("conversions");
            let was = days.entry(reference).or_default().entry(day.to_owned()).or_default();
            was.spend += figure("costMicros");
            was.impressions += figure("impressions");
            was.clicks += clicks;
            was.results += clicks;
            was.leads += conversions;
            was.conversions += conversions;
        }

        let mut campaigns: Ordered<CampaignRow> = Ordered::new();
        let mut has_local_services = false;
        for r in &campaign_rows {
            let c = field(r, "campaign");
            if c.get("advertisingChannelType").and_then(Value::as_str) == Some("LOCAL_SERVICES") {
                if c.get("status").and_then(Value::as_str) != Some("REMOVED") {
                    has_local_services = true;
                }
                continue;
            }
            let Some(id) = digits(c.get("id")) else { continue };
            let p = params_of(c.get("urlCustomParameters"));
            let goal = p.get(GOAL).filter(|g| OBJECTIVES.contains(&g.as_str())).cloned().unwrap_or_else(|| "traffic".into());
            let status = c.get("status").and_then(|v| str(v)).unwrap_or("").to_owned();
            let (delivery, reason) = campaign_delivery(&status, c.get("servingStatus").and_then(|v| str(v)).unwrap_or(""), field(r, "customer").get("status").and_then(|v| str(v)).unwrap_or(""));
            let resource = format!("customers/{cid}/campaigns/{id}");
            let end = c.get("endDateTime").and_then(|v| str(v));
            let negatives: Vec<Value> = campaign_keywords.get(&id).cloned().unwrap_or_default().into_iter().map(|k| json!({ "text": k["text"], "matchType": k["matchType"] })).collect();
            let budget_resource = c.get("campaignBudget").and_then(|v| str(v)).unwrap_or("");
            let net = json!({
                "ref": id,
                "bidding": campaign_bidding(r),
                "negativeKeywords": negatives,
                "key": key_of(&p),
                "name": c.get("name").and_then(|v| str(v)).unwrap_or(""),
                "objective": goal,
                "status": delivery,
                "reason": reason,
                "budget": budget_of(field(r, "campaignBudget"), &currency),
                "updatedAt": later_of(changes.get(&resource), changes.get(budget_resource)),
            });
            campaigns.insert(
                id,
                CampaignRow {
                    removed: status == "REMOVED",
                    starts_at: instant_of(c.get("startDateTime").and_then(|v| str(v)), &time_zone).unwrap_or_else(|| NEVER.to_owned()),
                    ends_at: if end.is_some_and(|e| e.starts_with("2037-12-3")) { None } else { instant_of(end, &time_zone) },
                    resource,
                    net,
                },
            );
        }

        let mut groups: Ordered<GroupRow> = Ordered::new();
        for r in &group_rows {
            let g = field(r, "adGroup");
            let id = digits(g.get("id"));
            let campaign_ref = digits(field(r, "campaign").get("id"));
            let (Some(id), Some(campaign_ref)) = (id, campaign_ref) else { continue };
            let Some(campaign) = campaigns.get(&campaign_ref) else { continue };
            let status = g.get("status").and_then(|v| str(v)).unwrap_or("");
            let key = key_of(&params_of(g.get("urlCustomParameters")));
            let bid = g.get("cpcBidMicros").and_then(num).filter(|b| *b != 0.0);
            let net = json!({
                "ref": id,
                "key": key,
                "campaignRef": campaign_ref,
                "cpcBidMicros": bid.map(js_number_value),
                "keywords": group_keywords.get(&id).cloned().unwrap_or_default(),
                "name": g.get("name").and_then(|v| str(v)).unwrap_or(""),
                "status": if campaign.removed { "ended" } else { group_delivery(status) },
                "reason": null,
                "startsAt": campaign.starts_at,
                "endsAt": campaign.ends_at,
                "updatedAt": later_of(changes.get(&format!("customers/{cid}/adGroups/{id}")), changes.get(&campaign.resource)),
            });
            groups.insert(id, GroupRow { removed: status == "REMOVED" || campaign.removed, campaign_ref, key_set: key.is_some(), net });
        }

        let now = self.now();
        let read_forms = !ad_rows.is_empty()
            && match (forms_synced_at.filter(|f| !f.is_empty()), &listed) {
                (None, _) | (_, None) => true,
                (Some(synced), Some(listed)) => date_parse(synced).is_some_and(|at| now - at > 28 * 86_400_000) || changed_since(listed, synced),
            };
        let forms = if read_forms { Some(campaign_forms(&self.search(&access, &cid, CAMPAIGN_FORMS, "reading campaign lead forms").await?)) } else { None };
        let mut ads: Vec<Value> = Vec::new();
        let mut kept_groups: std::collections::HashSet<String> = std::collections::HashSet::new();
        for r in &ad_rows {
            let Some((group_id, reference)) = ref_of_row(r) else { continue };
            let Some(group) = groups.get(&group_id) else { continue };
            let Some(campaign) = campaigns.get(&group.campaign_ref) else { continue };
            let a = field(r, "adGroupAd");
            let ad = field(a, "ad");
            let p = params_of(ad.get("urlCustomParameters"));
            let key = key_of(&p);
            let status = a.get("status").and_then(|v| str(v)).unwrap_or("");
            if key.is_none() && (status == "REMOVED" || group.removed) && !days.contains_key(&reference) {
                continue;
            }
            let summary = field(a, "policySummary");
            let approval = summary.get("approvalStatus").and_then(|v| str(v)).unwrap_or("");
            let delivery = if group.removed { "ended" } else { ad_delivery(status, summary) };
            let headlines = field(ad, "responsiveSearchAd").get("headlines").and_then(Value::as_array);
            let headline = headlines.and_then(|h| h.first()).map(obj).and_then(|h| h.get("text")).and_then(|v| str(v));
            kept_groups.insert(group_id.clone());
            let mut by_day: Vec<(String, Value)> = days
                .get(&reference)
                .map(|d| {
                    d.iter()
                        .map(|(day, f)| {
                            (
                                day.clone(),
                                json!({
                                    "day": day,
                                    "spendMicros": js_number_value(f.spend),
                                    "impressions": js_number_value(f.impressions),
                                    "clicks": js_number_value(f.clicks),
                                    "results": js_number_value(f.results),
                                    "leads": js_number_value(f.leads),
                                    "conversions": js_number_value(f.conversions),
                                }),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default();
            by_day.sort_by(|x, y| x.0.cmp(&y.0));
            let name = name_of(&p)
                .or_else(|| ad.get("name").and_then(|v| str(v)).map(str::to_owned))
                .or_else(|| headline.map(str::to_owned))
                .unwrap_or_else(|| format!("Ad {}", reference.split('~').nth(1).unwrap_or(&reference)));
            let found = forms.as_ref().and_then(|f| f.get(&campaign.resource));
            let mut out = Map::new();
            out.insert("ref".into(), json!(reference));
            out.insert("key".into(), json!(key));
            out.insert("name".into(), json!(name));
            out.insert("objective".into(), campaign.net["objective"].clone());
            out.insert("status".into(), json!(delivery));
            out.insert("reason".into(), json!(ad_reason(delivery, approval, summary)));
            out.insert("budget".into(), campaign.net["budget"].clone());
            out.insert("startsAt".into(), group.net["startsAt"].clone());
            out.insert("endsAt".into(), group.net["endsAt"].clone());
            out.insert("updatedAt".into(), json!(changes.get(&format!("customers/{cid}/adGroupAds/{reference}")).map_or(NEVER, String::as_str)));
            out.insert("days".into(), Value::Array(by_day.into_iter().map(|(_, v)| v).collect()));
            out.insert("leadFormRef".into(), json!(found.map(|f| f.ref_.clone())));
            if forms.is_some() {
                out.insert("leadForm".into(), found.map_or(Value::Null, |f| f.form.clone()));
            }
            out.insert("adSetRef".into(), json!(group_id));
            ads.push(Value::Object(out));
        }
        let ad_sets: Vec<&GroupRow> = groups.values().filter(|g| !g.removed || g.key_set || kept_groups.contains(g.net["ref"].as_str().unwrap_or(""))).collect();
        let kept_campaigns: std::collections::HashSet<&str> = ad_sets.iter().map(|s| s.campaign_ref.as_str()).collect();
        let kept: Vec<Value> = campaigns.values().filter(|c| !c.removed || !c.net["key"].is_null() || kept_campaigns.contains(c.net["ref"].as_str().unwrap_or(""))).map(|c| c.net.clone()).collect();
        let ad_sets: Vec<Value> = ad_sets.into_iter().map(|g| g.net.clone()).collect();
        Ok(json!({ "ok": true, "ads": ads, "campaigns": kept, "adSets": ad_sets, "hasLocalServices": has_local_services }))
    }

    async fn clicks(&self, token: &str, account_ref: &str, click_ids: &Value) -> R<Value> {
        let access = self.access_of(token).await?;
        let cid = self.customer_id(account_ref)?;
        let time_zone = self.customer_of(&access, &cid).await?.time_zone;
        let mut asked: Vec<String> = Vec::new();
        for id in click_ids.as_array().into_iter().flatten() {
            let id = madops_base::z::value_string(id);
            if !asked.contains(&id) {
                asked.push(id);
            }
        }
        asked.retain(|id| CLICK_ID.is_match(id));
        let mut found: Ordered<String> = Ordered::new();
        let today = date_of(self.now(), &time_zone);
        for back in 0..CLICK_DAYS {
            let day = add_days(&today, -back);
            let left: Vec<&String> = asked.iter().filter(|id| !found.contains(id)).collect();
            for chunk in left.chunks(200) {
                let list = chunk.iter().map(|id| format!("'{id}'")).collect::<Vec<_>>().join(", ");
                let rows = self.search(&access, &cid, &format!("SELECT click_view.gclid, click_view.ad_group_ad FROM click_view WHERE segments.date = '{day}' AND click_view.gclid IN ({list})"), "reading the clicks").await?;
                for r in rows {
                    let v = field(&r, "clickView");
                    let gclid = v.get("gclid").and_then(|v| str(v));
                    let reference = ad_ref_of_name(v.get("adGroupAd").and_then(|v| str(v)));
                    if let (Some(gclid), Some(reference)) = (gclid, reference) {
                        found.insert(gclid.to_owned(), reference);
                    }
                }
            }
        }
        let mut ads = Map::new();
        for (gclid, reference) in found.iter() {
            ads.insert(gclid.clone(), json!(reference));
        }
        Ok(json!({ "ok": true, "ads": ads }))
    }

    async fn create_audience(&self, token: &str, account_ref: &str, name: &str, people: &Value, agreed: bool) -> R<Value> {
        let access = self.access_of(token).await?;
        let cid = self.customer_id(account_ref)?;
        let body = json!({
            "displayName": cut(name, 250),
            "description": "Made from a smart list; its people are sent again each day.",
            "membershipStatus": "OPEN",
            "membershipDuration": membership(),
            "ingestedUserListInfo": { "uploadKeyTypes": ["CONTACT_ID"], "contactIdInfo": { "dataSourceType": "DATA_SOURCE_TYPE_FIRST_PARTY" } },
        });
        let list_url = format!("{DATA_MANAGER}/accountTypes/GOOGLE_ADS/accounts/{cid}/userLists");
        let made = self.call(json_call(Method::Post, list_url.clone(), self.manager_headers(&access, &cid), body, 30_000), "the audience").await?;
        let Some(reference) = digits(made.get("id")).or_else(|| last_id(made.get("name").and_then(|v| str(v)))) else {
            return Err(trouble(TroubleKind::Unavailable, format!("{LABEL} made no audience list.")));
        };
        if let Err(error) = self.ingest(&access, &cid, &reference, people, agreed).await {
            let mut gone = Call::new(Method::Delete, format!("{list_url}/{reference}"));
            gone.headers = self.manager_headers(&access, &cid);
            gone.timeout_ms = Some(15_000);
            let _ = (self.http)(gone).await;
            return Err(error);
        }
        Ok(json!({ "ok": true, "ref": reference }))
    }

    async fn datasets(&self, token: &str, account_ref: &str) -> R<Value> {
        let access = self.access_of(token).await?;
        let cid = self.customer_id(account_ref)?;
        let types = DATASET_TYPES.iter().map(|t| format!("'{t}'")).collect::<Vec<_>>().join(", ");
        let rows = self
            .search(
                &access,
                &cid,
                &format!("SELECT conversion_action.id, conversion_action.name, conversion_action.type FROM conversion_action WHERE conversion_action.status = 'ENABLED' AND conversion_action.type IN ({types}) ORDER BY conversion_action.id"),
                "reading the account's conversion actions",
            )
            .await?;
        let mut datasets = Vec::new();
        for r in rows {
            let a = field(&r, "conversionAction");
            let Some(reference) = digits(a.get("id")) else { continue };
            let kind = a.get("type").and_then(|v| str(v)).map(|t| t.to_lowercase().replace('_', "-"));
            datasets.push(json!({ "ref": reference, "name": a.get("name").and_then(|v| str(v)).map_or_else(|| format!("Conversion action {reference}"), str::to_owned), "kind": kind }));
        }
        Ok(json!({ "ok": true, "datasets": datasets }))
    }

    async fn make_dataset(&self, token: &str, account_ref: &str, name: &str) -> R<Value> {
        let access = self.access_of(token).await?;
        let cid = self.customer_id(account_ref)?;
        let find = || async {
            let named = format!("SELECT conversion_action.id FROM conversion_action WHERE conversion_action.type = 'UPLOAD_CLICKS' AND conversion_action.status = 'ENABLED' AND conversion_action.name = '{}'", name.replace('\\', "\\\\").replace('\'', "\\'"));
            let rows = self.search(&access, &cid, &named, "reading the account's conversion actions").await?;
            Ok::<_, CallError>(digits(field(first_row(&rows), "conversionAction").get("id")))
        };
        let mut id = find().await?;
        if id.is_none() {
            let operation = json!({ "conversionActionOperation": { "create": { "name": name, "type": "UPLOAD_CLICKS", "category": "DEFAULT", "status": "ENABLED" } } });
            match self.mutate(&access, &cid, vec![operation], "making a conversion action").await {
                Ok(made) => id = last_id(made.first().map(|m| field(m, "conversionActionResult")).and_then(|r| r.get("resourceName")).and_then(|v| str(v))),
                Err(error) => {
                    id = find().await?;
                    if id.is_none() {
                        return Err(error);
                    }
                }
            }
        }
        let Some(id) = id else { return Err(trouble(TroubleKind::Unavailable, format!("{LABEL} made no conversion action."))) };
        Ok(json!({ "ok": true, "ref": id }))
    }

    async fn create_source_audience(&self, token: &str, account_ref: &str, name: &str, source: &Value) -> R<Value> {
        match source["kind"].as_str() {
            Some("page") => return Ok(json!({ "ok": false, "reason": format!("{LABEL} has no page people engage with: make the audience from those who triggered a conversion action (website) instead.") })),
            Some("lead-form") => return Ok(json!({ "ok": false, "reason": format!("{LABEL} does not support audiences from lead form engagement here: make the audience from those who triggered a conversion action (website) instead.") })),
            _ => {}
        }
        let days = source["days"].as_f64().filter(|d| d.fract() == 0.0);
        if !days.is_some_and(|d| (1.0..=LIST_DAYS as f64).contains(&d)) {
            return Ok(json!({ "ok": false, "reason": format!("{LABEL} keeps people in an audience for 1 to {LIST_DAYS} days.") }));
        }
        let access = self.access_of(token).await?;
        let cid = self.customer_id(account_ref)?;
        let action = id_ref_value(&source["ref"], "conversion action")?;
        let operation = json!({ "userListOperation": { "create": {
            "name": cut(name, 250),
            "description": "Those who triggered a conversion action of the website.",
            "membershipStatus": "OPEN",
            "membershipLifeSpan": source["days"],
            "basicUserList": { "actions": [{ "conversionAction": format!("customers/{cid}/conversionActions/{action}") }] },
        } } });
        let made = self.mutate(&access, &cid, vec![operation], "making the audience").await?;
        let Some(reference) = last_id(made.first().map(|m| field(m, "userListResult")).and_then(|r| r.get("resourceName")).and_then(|v| str(v))) else {
            return Err(trouble(TroubleKind::Unavailable, format!("{LABEL} made no audience list.")));
        };
        Ok(json!({ "ok": true, "ref": reference }))
    }

    async fn replace_audience(&self, token: &str, account_ref: &str, reference: &str, people: &Value, leaving: &Value, agreed: bool) -> R<Value> {
        let access = self.access_of(token).await?;
        let cid = self.customer_id(account_ref)?;
        let list = id_ref(reference, "audience")?;
        self.take_out(&access, &cid, &list, people, leaving).await?;
        self.ingest(&access, &cid, &list, people, agreed).await?;
        Ok(json!({ "ok": true }))
    }

    async fn send_conversion(&self, token: &str, account_ref: &str, event: &Value) -> Value {
        let sent: R<Value> = async {
            let access = self.access_of(token).await?;
            let cid = self.customer_id(account_ref)?;
            let ids = identifiers_of(&event["person"]);
            let click = event.get("clickId");
            if click == Some(&Value::Null) && ids.is_empty() {
                return Ok(json!({ "ok": false, "reason": format!("{LABEL} needs the ad click (gclid) or the person's email or phone for a conversion; this one has neither.") }));
            }
            let Some(at) = event["at"].as_str().and_then(date_parse) else {
                return Ok(json!({ "ok": false, "reason": format!("{LABEL} needs the conversion's time as a date and time.") }));
            };
            let Some(dataset) = event["datasetRef"].as_str() else { return Ok(json!({ "ok": false, "reason": NO_DATASET })) };
            let action = id_ref(dataset, "conversion action")?;
            let currency = match present(event.get("currency")) {
                Some(currency) => currency.clone(),
                None => json!(self.customer_of(&access, &cid).await?.currency),
            };
            let mut one = Map::new();
            if click != Some(&Value::Null) {
                let mut ad_ids = Map::new();
                if let Some(click) = click {
                    ad_ids.insert("gclid".into(), click.clone());
                }
                one.insert("adIdentifiers".into(), Value::Object(ad_ids));
            }
            one.insert("eventTimestamp".into(), json!(iso_ms(at)));
            if let Some(id) = event.get("eventId") {
                one.insert("transactionId".into(), id.clone());
            }
            one.insert("eventSource".into(), json!("WEB"));
            match event.get("valueMicros") {
                Some(Value::Null) => {}
                given => {
                    let value = given.and_then(Value::as_f64).map_or(f64::NAN, |v| v / 1_000_000.0);
                    one.insert("conversionValue".into(), if value.is_finite() { js_number_value(value) } else { Value::Null });
                    one.insert("currency".into(), currency);
                }
            }
            if !ids.is_empty() {
                one.insert("userData".into(), json!({ "userIdentifiers": ids }));
            }
            let mut body = json!({ "destinations": [self.destination_of(&cid, &action)], "encoding": "HEX", "events": [Value::Object(one)] });
            let agreed = event["consent"] == "granted";
            if agreed {
                body["consent"] = consent();
            }
            let reply = self.call(json_call(Method::Post, format!("{DATA_MANAGER}/events:ingest"), bearer(&access), body, 30_000), "the conversion").await?;
            let mut answer = json!({ "ok": true });
            if let Some(trace) = reply.get("requestId").and_then(|v| str(v)) {
                answer["trace"] = json!(trace);
            }
            if !agreed {
                answer["messages"] = json!([if event["consent"] == "missing" { NOT_COUNTED } else { MAYBE_NOT_COUNTED }]);
            }
            Ok(answer)
        }
        .await;
        match sent {
            Ok(value) => value,
            Err(error) => later_refusal(&error, LABEL),
        }
    }

    async fn local_services_leads(&self, token: &str, account_ref: &str) -> R<Value> {
        let access = self.access_of(token).await?;
        let cid = self.customer_id(account_ref)?;
        let rows = self.search(&access, &cid, LOCAL_LEADS, "reading Local Services leads").await?;
        if rows.is_empty() {
            return Ok(json!({ "ok": true, "leads": [] }));
        }
        let conversations = self.search(&access, &cid, CONVERSATIONS, "reading Local Services conversations").await?;
        let time_zone = self.customer_of(&access, &cid).await?.time_zone;
        Ok(json!({ "ok": true, "leads": local_leads(&rows, &conversations, |at| instant_of(at, &time_zone)) }))
    }
}

fn arg(args: &[Value], at: usize) -> Value {
    args.get(at).cloned().unwrap_or(Value::Null)
}

fn arg_str(args: &[Value], at: usize) -> String {
    args.get(at).and_then(Value::as_str).unwrap_or("").to_owned()
}

fn arg_opt(args: &[Value], at: usize) -> Option<String> {
    args.get(at).and_then(Value::as_str).map(str::to_owned)
}

fn level_name(args: &[Value], at: usize) -> String {
    args.get(at).and_then(Value::as_str).unwrap_or("ad").to_owned()
}

fn may_have_made(error: &CallError) -> bool {
    match error {
        CallError::Unreached(unreached) => !unreached.before,
        CallError::Trouble(t) => t.kind == TroubleKind::Unavailable && !t.code.as_deref().is_some_and(|code| code.contains("EXHAUSTED") || code == "429"),
        CallError::Other(_) => false,
    }
}

fn answered(result: R<Value>) -> Value {
    result.unwrap_or_else(|error| refusal_of(&error, LABEL))
}

fn place_of_value(place: &Value) -> Result<SignInPlace, Thrown> {
    serde_json::from_value(place.clone()).map_err(|error| Thrown::error(format!("The sign-in place is not valid: {error}")))
}

pub struct GoogleAds(Arc<Inner>);

#[async_trait]
impl Provider for GoogleAds {
    async fn call(&self, method: &str, args: Vec<Value>) -> Result<Value, Thrown> {
        let me = &self.0;
        Ok(match method {
            "signIn.authorize" => json!(me.google.authorize(&place_of_value(&arg(&args, 0))?, args.get(1).and_then(Value::as_str))),
            "signIn.checkState" => json!(serde_json::from_value::<SignInPlace>(arg(&args, 1)).is_ok_and(|place| me.sign_in.check(&arg_str(&args, 0), &place, NAME, None))),
            "connect" => me.connect(&arg_str(&args, 0), &arg(&args, 1)).await,
            "revoke" => {
                let google = me.google.clone();
                me.keeper.release(&arg_str(&args, 0), |tokens: Tokens| async move { google.give_back(&tokens).await }).await.map_err(thrown_of)?;
                Value::Null
            }
            "publish" => answered(me.publish(&arg_str(&args, 0), &arg_str(&args, 1), &arg(&args, 2)).await),
            "update" => answered(me.update(&arg_str(&args, 0), &arg_str(&args, 1), &arg_str(&args, 2), &arg(&args, 3), &level_name(&args, 4)).await),
            "setStatus" => answered(me.set_status(&arg_str(&args, 0), &arg_str(&args, 1), &arg_str(&args, 2), &arg_str(&args, 3), &level_name(&args, 4)).await),
            "remove" => answered(me.remove(&arg_str(&args, 0), &arg_str(&args, 1), &arg_str(&args, 2), &level_name(&args, 3)).await),
            "removeAudience" => answered(me.remove_audience(&arg_str(&args, 0), &arg_str(&args, 1), &arg_str(&args, 2), args.get(3).and_then(Value::as_str)).await),
            "searchTargeting" => answered(me.search_targeting(&arg_str(&args, 0), &arg_str(&args, 1), &arg_str(&args, 2), &arg_str(&args, 3)).await),
            "ads" => answered(me.ads(&arg_str(&args, 0), &arg_str(&args, 1), arg_opt(&args, 2).as_deref(), arg_opt(&args, 3).as_deref()).await),
            "clicks" => answered(me.clicks(&arg_str(&args, 0), &arg_str(&args, 1), &arg(&args, 2)).await),
            "createAudience" => answered(me.create_audience(&arg_str(&args, 0), &arg_str(&args, 1), &arg_str(&args, 2), &arg(&args, 3), arg(&args, 4) == json!(true)).await),
            "datasets" => answered(me.datasets(&arg_str(&args, 0), &arg_str(&args, 1)).await),
            "makeDataset" => answered(me.make_dataset(&arg_str(&args, 0), &arg_str(&args, 1), &arg_str(&args, 2)).await),
            "createSourceAudience" => answered(me.create_source_audience(&arg_str(&args, 0), &arg_str(&args, 1), &arg_str(&args, 2), &arg(&args, 3)).await),
            "replaceAudience" => answered(me.replace_audience(&arg_str(&args, 0), &arg_str(&args, 1), &arg_str(&args, 2), &arg(&args, 3), &arg(&args, 4), arg(&args, 5) == json!(true)).await),
            "sendConversion" => me.send_conversion(&arg_str(&args, 0), &arg_str(&args, 1), &arg(&args, 2)).await,
            "leads" => me.read_submissions(&arg_str(&args, 0), &arg_str(&args, 1), arg_opt(&args, 2).as_deref(), None).await,
            "accountFormLeads" => me.read_submissions(&arg_str(&args, 0), &arg_str(&args, 1), None, arg_opt(&args, 2).as_deref()).await,
            "localServicesLeads" => answered(me.local_services_leads(&arg_str(&args, 0), &arg_str(&args, 1)).await),
            other => return Err(Thrown::error(format!("{NAME} has no method {other}"))),
        })
    }
}

const METHODS: [&str; 21] = [
    "signIn.authorize",
    "signIn.checkState",
    "connect",
    "revoke",
    "publish",
    "update",
    "setStatus",
    "remove",
    "removeAudience",
    "searchTargeting",
    "ads",
    "clicks",
    "createAudience",
    "datasets",
    "makeDataset",
    "createSourceAudience",
    "replaceAudience",
    "sendConversion",
    "leads",
    "accountFormLeads",
    "localServicesLeads",
];

pub fn google_ads(app: GoogleAdsApp, deps: AdDeps, version: Option<&str>) -> Result<Net, Error> {
    let base = format!("https://googleads.googleapis.com/{}", version.unwrap_or("v26"));
    let http = super::http::caller_for(deps.network.clone(), &["oauth2.googleapis.com", "googleads.googleapis.com", "datamanager.googleapis.com"]);
    let login = app.login_customer_id.as_deref().map(js_trim).filter(|l| !l.is_empty()).map(|l| js_trim(&l.replace('-', "")));
    if login.as_deref().is_some_and(|l| !TEN_DIGITS.is_match(l)) {
        return Err(Error::other("The Google Ads manager account id (loginCustomerId) must be 10 digits."));
    }
    let call_http = http.clone();
    let call: CallFn = Arc::new(move |c: Call, what: String| {
        let http = call_http.clone();
        Box::pin(async move { answered_call(&http, c, &what).await })
    });
    let google = google_sign_in(GoogleOptions {
        app: app.credentials.clone(),
        name: NAME.into(),
        label: LABEL.into(),
        scopes: vec![ADWORDS.into(), DATAMANAGER.into()],
        sign_in: deps.sign_in.clone(),
        keeper: deps.keeper.clone(),
        now: deps.now.clone(),
        call,
        http: http.clone(),
    });
    let facts = json!({
        "name": NAME,
        "label": LABEL,
        "signInUrl": "https://accounts.google.com/o/oauth2/v2/auth",
        "closedToOutsideAgents": true,
        "clickKinds": ["gclid"],
        "hashesAsGoogle": true,
        "leaversKeptDays": 3,
        "asksAdsConsent": true,
        "rules": rules(app.create_paused),
        "methods": METHODS,
    });
    let inner = Inner {
        policy: google.policy(),
        google,
        keeper: deps.keeper,
        sign_in: deps.sign_in,
        now: deps.now,
        base,
        http,
        login,
        app,
        customers: Mutex::new(HashMap::new()),
        managers: Mutex::new(HashMap::new()),
        countries: Mutex::new(HashMap::new()),
    };
    Ok(Net::new(facts, Arc::new(GoogleAds(Arc::new(inner)))))
}
