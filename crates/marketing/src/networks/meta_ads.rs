// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, LazyLock, Mutex};

use async_trait::async_trait;
use madops_base::error::Error;
use madops_base::json::{iso_ms, js_number, stringify};
use madops_base::shared::words::long_date;
use madops_base::seams::networks::{SignIn, SignInPlace, app_secret_proof};
use rand::RngExt;
use regex::Regex;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::grants::{Grant, GrantPlace, KeepInput, Keeper, META_OWN, META_OWN_PENDING, OnError, Opened, RefreshPolicy, Tokens, fingerprint};
use super::http::{Answer, Call, CallError, Caller, Method, Trouble, TroubleKind, cut, kind_of_status, num, obj, refusal_of, retry_after, str};
use super::live::{AdDeps, AppCredentials, Ordered, graph_next};
use super::http::{pairs, search_string, set_pair};
use crate::marketing::common::js_round;
use crate::objects::js_number_value;
use crate::providers::{Net, Provider, Thrown};

const NAME: &str = "meta-ads";
const LABEL: &str = "Meta (Facebook and Instagram)";
const SCOPES: [&str; 8] = ["ads_management", "ads_read", "business_management", "leads_retrieval", "pages_manage_ads", "pages_manage_metadata", "pages_read_engagement", "pages_show_list"];
const SYSTEM_USER: &str = "system-user";
const OWN: &str = "own";
static TRACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r", trace [^)\s]+").expect("a fixed pattern"));
const PICK_MS: i64 = 15 * 60_000;
const PICK_GONE: &str = "That sign-in is not waiting here any more; sign in to Facebook again.";
const ADS_ONLY: [&str; 4] = ["ads_management", "ads_read", "leads_retrieval", "pages_manage_ads"];
const DAY_MS: i64 = 86_400_000;
const WINDOW_DAYS: i64 = 37;
const KEY_LABEL: &str = "mados:";
const LEAD_FIELDS: &str = "id,created_time,ad_id,form_id,field_data,custom_disclaimer_responses";
const CONSENT_KEY: &str = "mados_consent";
const MAX_PAGES: usize = 200;
const BATCH: usize = 10_000;
const BIG: usize = 8 * 1024 * 1024;
const TOO_MUCH: &str = "100/1487534";
const REVOKED_SUBCODES: [f64; 6] = [458.0, 459.0, 460.0, 463.0, 464.0, 467.0];
const NO_ROLE_ON_PAGE: f64 = 492.0;
const THROTTLED: [f64; 5] = [4.0, 17.0, 32.0, 341.0, 613.0];

const OBJECTIVES: [(&str, &str, &str); 4] = [
    ("traffic", "OUTCOME_TRAFFIC", "LINK_CLICKS"),
    ("leads", "OUTCOME_LEADS", "LEAD_GENERATION"),
    ("awareness", "OUTCOME_AWARENESS", "REACH"),
    ("engagement", "OUTCOME_ENGAGEMENT", "POST_ENGAGEMENT"),
];

fn ours(objective: &str) -> Option<&'static str> {
    Some(match objective {
        "OUTCOME_TRAFFIC" | "LINK_CLICKS" => "traffic",
        "OUTCOME_LEADS" | "LEAD_GENERATION" => "leads",
        "OUTCOME_AWARENESS" | "REACH" | "BRAND_AWARENESS" => "awareness",
        "OUTCOME_ENGAGEMENT" | "POST_ENGAGEMENT" | "PAGE_LIKES" => "engagement",
        "OUTCOME_SALES" | "CONVERSIONS" => "sales",
        "OUTCOME_APP_PROMOTION" => "app-promotion",
        _ => return None,
    })
}

const CALLS_TO_ACTION: [&str; 9] = ["LEARN_MORE", "SIGN_UP", "BOOK_NOW", "CONTACT_US", "GET_QUOTE", "SHOP_NOW", "APPLY_NOW", "SUBSCRIBE", "DOWNLOAD"];
const LEAD_CALLS: [&str; 6] = ["APPLY_NOW", "DOWNLOAD", "GET_QUOTE", "LEARN_MORE", "SIGN_UP", "SUBSCRIBE"];

fn standard_question(q: &str) -> Option<&'static str> {
    Some(match q {
        "full_name" => "FULL_NAME",
        "email" => "EMAIL",
        "phone_number" => "PHONE",
        "first_name" => "FIRST_NAME",
        "last_name" => "LAST_NAME",
        "city" => "CITY",
        "company_name" => "COMPANY_NAME",
        _ => return None,
    })
}

const SPECIAL: [(&str, &str); 3] = [("housing", "HOUSING"), ("employment", "EMPLOYMENT"), ("credit", "FINANCIAL_PRODUCTS_SERVICES")];

const POSITIONS: [(&str, &str, Option<&str>); 4] = [("feed", "feed", Some("stream")), ("facebook-feed", "feed", None), ("stories", "story", Some("story")), ("reels", "facebook_reels", Some("reels"))];

fn geo_key(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "country" => "countries",
        "region" => "regions",
        "city" => "cities",
        "zip" => "zips",
        "geo_market" => "geo_markets",
        "electoral_district" => "electoral_districts",
        "neighborhood" => "neighborhoods",
        "subcity" => "subcities",
        "subneighborhood" => "subneighborhoods",
        "metro_area" => "metro_areas",
        "small_geo_area" => "small_geo_areas",
        "medium_geo_area" => "medium_geo_areas",
        "large_geo_area" => "large_geo_areas",
        _ => return None,
    })
}

const SEARCHED_PLACES: [&str; 7] = ["country", "region", "city", "zip", "geo_market", "neighborhood", "subcity"];
const NOT_FOR_SPECIAL: [&str; 7] = ["zip", "subcity", "neighborhood", "subneighborhood", "metro_area", "small_geo_area", "electoral_district"];
const SPECIAL_RADIUS_MILES: i64 = 15;
const TEXT_OPTIONS: i64 = 5;
const LEAD_LINK: &str = "https://fb.me/";
const MAX_HEADLINE: usize = 255;
const MAX_TEXT: usize = 2000;

fn source_days(kind: &str) -> Option<i64> {
    Some(match kind {
        "website" => 180,
        "page" => 730,
        "lead-form" => 90,
        _ => return None,
    })
}

fn rules(creates_paused: bool) -> Value {
    json!({
        "placements": ["feed"],
        "objectives": OBJECTIVES.iter().map(|o| o.0).collect::<Vec<_>>(),
        "leadObjectives": ["leads"],
        "maxHeadline": MAX_HEADLINE,
        "maxText": MAX_TEXT,
        "minDailyBudgetMicros": 1_000_000,
        "minAudience": 0,
        "targeting": ["countries", "places", "age", "genders", "languages", "interests"],
        "needsCountries": true,
        "headlines": { "min": 1, "max": TEXT_OPTIONS },
        "texts": { "min": 1, "max": TEXT_OPTIONS },
        "needsLink": true,
        "callsToAction": CALLS_TO_ACTION,
        "budgetLevels": ["campaign", "ad-set"],
        "specialAdCategories": SPECIAL.iter().map(|s| s.0).collect::<Vec<_>>(),
        "conversionLocations": ["website", "instant-form"],
        "placementChoices": POSITIONS.iter().map(|p| p.0).collect::<Vec<_>>(),
        "descriptions": { "min": 0, "max": TEXT_OPTIONS, "maxLength": 255 },
        "carousel": { "min": 2, "max": 10 },
        "instagram": true,
        "createsPaused": creates_paused,
    })
}

enum Fail {
    Call(CallError),
    Maybe { step: String, message: String },
}

impl From<CallError> for Fail {
    fn from(error: CallError) -> Self {
        Self::Call(error)
    }
}

impl From<Trouble> for Fail {
    fn from(trouble: Trouble) -> Self {
        Self::Call(CallError::Trouble(trouble))
    }
}

impl Fail {
    fn message(&self) -> String {
        match self {
            Self::Call(error) => error.to_string(),
            Self::Maybe { message, .. } => message.clone(),
        }
    }

    fn trouble(&self) -> Option<&Trouble> {
        match self {
            Self::Call(CallError::Trouble(trouble)) => Some(trouble),
            _ => None,
        }
    }

    fn is_unreached(&self) -> bool {
        matches!(self, Self::Call(CallError::Unreached(_)))
    }

    fn trouble_kind(&self) -> Option<TroubleKind> {
        self.trouble().map(|t| t.kind)
    }

    fn refusal(&self) -> Value {
        match self {
            Self::Call(error) => refusal_of(error, LABEL),
            Self::Maybe { message, .. } => json!({ "ok": false, "reason": format!("{LABEL} failed: {message}") }),
        }
    }

    fn thrown(self) -> Thrown {
        match self {
            Self::Call(error) => super::http::thrown_of(error),
            Self::Maybe { step, message } => {
                let mut out = Thrown::error(message);
                out.name = "MaybeMade".into();
                out.class = "MaybeMade".into();
                out.fields.insert("step".into(), json!(step));
                out
            }
        }
    }
}

fn plain(message: impl Into<String>) -> Fail {
    Fail::Call(CallError::Other(Error::other(message.into())))
}

fn trouble(kind: TroubleKind, reason: impl Into<String>) -> Fail {
    Fail::Call(CallError::Trouble(Trouble::new(kind, reason)))
}

fn refuse<T>(reason: impl Into<String>) -> Result<T, Fail> {
    Err(trouble(TroubleKind::Refused, reason))
}

fn refusal_kind(fail: &Fail, kinds: &[TroubleKind]) -> bool {
    fail.trouble_kind().is_some_and(|k| kinds.contains(&k))
}

fn role_lost(fail: &Fail) -> bool {
    fail.trouble().and_then(|t| t.code.as_deref()).is_some_and(|code| code.ends_with("/492"))
}

pub fn page_lost(name: &str) -> String {
    format!("Leads from the Page \"{name}\" no longer arrive: whoever connected this ad account no longer has a role on the Page. Give them the role back, or let somebody who has one connect the ad account.")
}

fn ok_false(reason: impl Into<String>) -> Value {
    json!({ "ok": false, "reason": reason.into() })
}

fn not_shared(reason: &str) -> Value {
    json!({ "ok": false, "reason": reason, "refused": false })
}

fn not_listed(reason: &str) -> Value {
    not_shared(&format!("Meta would not show the ad accounts of this sign-in. That is not your client's fault. Sign in again and allow everything Facebook asks for; if it happens again, contact support. Meta's answer: {reason}"))
}

const WHOLE_UNITS: [&str; 11] = ["CLP", "COP", "CRC", "HUF", "ISK", "IDR", "JPY", "KRW", "PYG", "TWD", "VND"];

fn micros_per_unit(currency: &str) -> f64 {
    if WHOLE_UNITS.contains(&currency.to_uppercase().as_str()) { 1_000_000.0 } else { 10_000.0 }
}

fn to_minor(micros: f64, currency: &str) -> f64 {
    js_round(micros / micros_per_unit(currency))
}

fn from_minor(minor: f64, currency: &str) -> f64 {
    js_round(minor * micros_per_unit(currency))
}

static DECIMAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(-?)([0-9]*)(?:\.([0-9]*))?$").expect("decimal"));

fn decimal_micros(value: &Value) -> f64 {
    let text = match value {
        Value::Number(n) => js_number(n.as_f64().unwrap_or(0.0)),
        other => str(other).unwrap_or("0").to_owned(),
    };
    let trimmed = crate::objects::js_trim(&text);
    let Some(m) = DECIMAL.captures(&trimmed) else {
        let n = crate::objects::number(&Value::String(text));
        return if n.is_finite() { js_round(n * 1_000_000.0) } else { 0.0 };
    };
    let whole_text = m.get(2).map_or("", |g| g.as_str());
    let whole = crate::objects::number(&json!(if whole_text.is_empty() { "0" } else { whole_text }));
    let fraction_text: String = format!("{}000000", m.get(3).map_or("", |g| g.as_str())).chars().take(6).collect();
    let fraction = crate::objects::number(&json!(fraction_text));
    let sign = if m.get(1).map_or("", |g| g.as_str()) == "-" { -1.0 } else { 1.0 };
    sign * (whole * 1_000_000.0 + fraction)
}

static ISO_DAY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9]{4}-[0-9]{2}-[0-9]{2}").expect("iso day"));
static ZONE_COLON: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"([+-][0-9]{2})([0-9]{2})$").expect("zone"));

fn iso(value: &Value) -> Option<String> {
    let text = str(value)?;
    if !ISO_DAY.is_match(text) {
        return None;
    }
    let fixed = ZONE_COLON.replace(text, "$1:$2");
    madops_base::js::date_parse(&fixed).map(iso_ms)
}

fn day_in(zone: &str, at: i64) -> String {
    if madops_base::shared::wall_clock::is_time_zone(zone) {
        return madops_base::shared::wall_clock::date_of(at, zone).into_string();
    }
    iso_ms(at)[..10].to_owned()
}

fn add_days(day: &str, n: i64) -> String {
    let at = madops_base::js::date_parse(&format!("{day}T00:00:00Z")).unwrap_or(0);
    iso_ms(at + n * DAY_MS)[..10].to_owned()
}

fn items(value: &Value) -> Vec<&Map<String, Value>> {
    value.as_array().map(|a| a.iter().map(obj).collect()).unwrap_or_default()
}

fn key_of(item: &Map<String, Value>) -> Option<String> {
    let labels = item.get("adlabels").unwrap_or(&Value::Null);
    let list = if labels.is_array() { items(labels) } else { items(obj(labels).get("data").unwrap_or(&Value::Null)) };
    for l in list {
        if let Some(name) = l.get("name").and_then(|v| str(v))
            && name.starts_with(KEY_LABEL)
            && name.len() > KEY_LABEL.len()
        {
            return Some(name[KEY_LABEL.len()..].to_owned());
        }
    }
    None
}

fn labels_of(key: &str) -> String {
    stringify(&json!([{ "name": format!("{KEY_LABEL}{key}") }]))
}

fn may_have_made(error: &Fail) -> bool {
    match error {
        Fail::Call(CallError::Unreached(unreached)) => !unreached.before,
        Fail::Call(CallError::Trouble(trouble)) if trouble.kind == TroubleKind::Unavailable => {
            let first = trouble.code.as_deref().unwrap_or("").split('/').next().unwrap_or("").to_owned();
            let code = crate::objects::number(&json!(first));
            !(THROTTLED.contains(&code) || (80000.0..=80014.0).contains(&code))
        }
        _ => false,
    }
}

pub fn creative_name(name: &str, key: &str) -> String {
    format!("{} (mados {key})", cut(name, 55))
}

fn idempotency_key(level: &str, key: &str, sent: &[(String, String)]) -> String {
    let mut sorted: Vec<&(String, String)> = sent.iter().collect();
    sorted.sort_by(|a, b| madops_base::json::js_cmp(&a.0, &b.0));
    let pairs: Vec<Value> = sorted.iter().map(|(k, v)| json!([k, v])).collect();
    let digest = Sha256::digest(stringify(&Value::Array(pairs)).as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    let safe: Vec<u16> = key.encode_utf16().map(|u| if u < 128 && ((u as u8).is_ascii_alphanumeric() || u == b'_' as u16 || u == b'-' as u16) { u } else { b'_' as u16 }).take(100).collect();
    format!("{level}_{}_{}", String::from_utf16_lossy(&safe), &hex[..16])
}

fn budget_of(item: &Map<String, Value>, currency: &str) -> Value {
    let daily = item.get("daily_budget").and_then(num).unwrap_or(0.0);
    let lifetime = item.get("lifetime_budget").and_then(num).unwrap_or(0.0);
    if daily > 0.0 {
        return json!({ "kind": "daily", "amountMicros": js_number_value(from_minor(daily, currency)), "currency": currency });
    }
    if lifetime > 0.0 {
        return json!({ "kind": "lifetime", "amountMicros": js_number_value(from_minor(lifetime, currency)), "currency": currency });
    }
    Value::Null
}

fn review_reason(item: &Map<String, Value>) -> Option<String> {
    let feedback = obj(item.get("ad_review_feedback").unwrap_or(&Value::Null));
    let mut said: Vec<String> = Vec::new();
    fn collect(value: &Value, depth: usize, said: &mut Vec<String>) {
        match value {
            Value::String(s) if !crate::objects::js_trim(s).is_empty() => {
                let t = crate::objects::js_trim(s);
                if !said.contains(&t) {
                    said.push(t);
                }
            }
            Value::Object(map) if depth < 3 => map.values().for_each(|v| collect(v, depth + 1, said)),
            Value::Array(list) if depth < 3 => list.iter().for_each(|v| collect(v, depth + 1, said)),
            _ => {}
        }
    }
    collect(feedback.get("global").unwrap_or(&Value::Null), 0, &mut said);
    collect(feedback.get("placement_specific").unwrap_or(&Value::Null), 0, &mut said);
    if said.is_empty() { None } else { Some(said.join(" ")) }
}

fn delivery_of(item: &Map<String, Value>) -> (&'static str, Option<String>) {
    let status = item.get("effective_status").and_then(|v| str(v)).or_else(|| item.get("status").and_then(|v| str(v))).unwrap_or("").to_owned();
    let off = item.get("status").and_then(|v| str(v)) == Some("PAUSED");
    match status.as_str() {
        "ARCHIVED" | "DELETED" | "DISAPPROVED" => {}
        "" | "PAUSED" => return ("paused", None),
        _ if off => return ("paused", None),
        _ => {}
    }
    match status.as_str() {
        "ACTIVE" | "CAMPAIGN_PAUSED" | "ADSET_PAUSED" => ("active", None),
        "PENDING_REVIEW" | "IN_PROCESS" | "PREAPPROVED" => ("in-review", None),
        "DISAPPROVED" => ("rejected", Some(review_reason(item).unwrap_or_else(|| format!("{LABEL} rejected the ad and gave no reason.")))),
        "ARCHIVED" | "DELETED" => ("ended", None),
        "PENDING_BILLING_INFO" => ("held", Some(format!("{LABEL} holds it until the ad account has a way to pay."))),
        "WITH_ISSUES" => {
            let issues = items(item.get("issues_info").unwrap_or(&Value::Null));
            let said = issues.first().and_then(|issue| issue.get("error_message").and_then(|v| str(v)).or_else(|| issue.get("error_summary").and_then(|v| str(v))));
            ("held", Some(said.map(str::to_owned).unwrap_or_else(|| format!("{LABEL} reports a problem that keeps it from running; Ads Manager says which."))))
        }
        _ => ("held", Some(format!("{LABEL} reports it as {}.", status.to_lowercase().replace('_', " ")))),
    }
}

fn account_hold(account: &Map<String, Value>) -> Option<String> {
    let code = |key: &str| account.get(key).and_then(num).unwrap_or(0.0) as i64;
    let why = match code("account_status") {
        0 | 1 | 8 | 9 | 201 => return None,
        3 => "The ad account has an unpaid balance",
        7 => "Meta is reviewing the ad account's payments",
        100 | 101 | 202 => "The ad account is closed at Meta",
        _ => match code("disable_reason") {
            3 => "Meta disabled the ad account over its payments",
            15 => "Meta disabled the ad account because it may have been broken into",
            1 | 2 | 6 | 11 | 12 => "Meta disabled the ad account for breaking its rules",
            _ => "Meta disabled the ad account",
        },
    };
    Some(format!("{why}, so none of its ads show. Ads Manager says what settles it."))
}

fn action_count(row: &Map<String, Value>, kind: &str) -> f64 {
    items(row.get("actions").unwrap_or(&Value::Null)).iter().filter(|a| a.get("action_type").and_then(Value::as_str) == Some(kind)).map(|a| a.get("value").and_then(num).unwrap_or(0.0)).sum()
}

static NOT_KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new("[^a-z0-9]+").expect("not key"));
static EDGE_UNDERSCORES: LazyLock<Regex> = LazyLock::new(|| Regex::new("^_+|_+$").expect("edges"));

fn questions_of(questions: &[String]) -> Vec<Value> {
    let mut used: Vec<String> = Vec::new();
    questions
        .iter()
        .map(|q| {
            let trimmed = crate::objects::js_trim(q);
            let lower = trimmed.to_lowercase();
            if let Some(kind) = standard_question(&lower) {
                return json!({ "type": kind });
            }
            let underscored = NOT_KEY.replace_all(&lower, "_");
            let cleaned = EDGE_UNDERSCORES.replace_all(&underscored, "");
            let sliced = crate::objects::js_slice(&cleaned, 0, Some(60));
            let base = if sliced.is_empty() { "question".to_owned() } else { sliced };
            let mut key = base.clone();
            let mut n = 2;
            while used.contains(&key) {
                key = format!("{base}_{n}");
                n += 1;
            }
            used.push(key.clone());
            json!({ "type": "CUSTOM", "key": key, "label": cut(&trimmed, 200) })
        })
        .collect()
}

fn rows_of(people: &Value) -> Vec<Value> {
    people
        .as_array()
        .map(|list| {
            list.iter()
                .filter(|p| !p["emailSha256"].is_null() || !p["phoneSha256"].is_null())
                .map(|p| json!([p["emailSha256"].as_str().unwrap_or(""), p["phoneSha256"].as_str().unwrap_or("")]))
                .collect()
        })
        .unwrap_or_default()
}

fn payload_of(rows: &[Value]) -> String {
    stringify(&json!({ "schema": ["EMAIL", "PHONE"], "data": rows }))
}

static OBJECT_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[A-Za-z0-9_]{1,64}$").expect("object id"));

fn id_of(reference: &str) -> Result<String, Fail> {
    if !OBJECT_ID.is_match(reference) {
        return refuse(format!("{LABEL} has no object named like that."));
    }
    Ok(reference.to_owned())
}

fn act_of(account_ref: &str) -> Result<String, Fail> {
    let named = if account_ref.starts_with("act_") { account_ref.to_owned() } else { format!("act_{account_ref}") };
    Ok(format!("/{}", id_of(&named)?))
}

static DIGITS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9]{1,30}$").expect("digits"));

fn shown_name(target: &Value) -> String {
    let name = target["name"].as_str().unwrap_or("");
    if name.is_empty() { target["ref"].as_str().unwrap_or("").to_owned() } else { name.to_owned() }
}

fn number_of(target: &Value, what: &str) -> Result<String, Fail> {
    let id = crate::objects::js_trim(target["ref"].as_str().unwrap_or(""));
    if !DIGITS.is_match(&id) {
        return refuse(format!("\"{}\" is not {what} {LABEL} targets; find it with the targeting search.", shown_name(target)));
    }
    Ok(id)
}

static PLACE_REF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([a-z_]+):([A-Z]{2})?:([^\n\r\u{2028}\u{2029}]+)$").expect("place ref"));

struct PlaceRef {
    kind: String,
    field: &'static str,
    country: String,
    key: String,
}

fn place_of(place: &Value) -> Result<PlaceRef, Fail> {
    let trimmed = crate::objects::js_trim(place["ref"].as_str().unwrap_or(""));
    let m = PLACE_REF.captures(&trimmed);
    let kind = m.as_ref().and_then(|m| m.get(1)).map(|g| g.as_str().to_owned()).or_else(|| place.get("kind").and_then(Value::as_str).map(str::to_owned));
    let key = m.as_ref().and_then(|m| m.get(3)).map_or_else(|| trimmed.clone(), |g| g.as_str().to_owned());
    let field = kind.as_deref().and_then(geo_key);
    match (kind, field) {
        (Some(kind), Some(field)) if !key.is_empty() => Ok(PlaceRef { kind, field, country: m.as_ref().and_then(|m| m.get(2)).map_or(String::new(), |g| g.as_str().to_owned()), key }),
        _ => refuse(format!("\"{}\" is not a place {LABEL} targets; find places with the targeting search.", shown_name(place))),
    }
}

fn unique(list: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in list {
        if !out.contains(&item) {
            out.push(item);
        }
    }
    out
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

fn targeting_for(spec: &Value, special: &[String]) -> Result<Value, Fail> {
    let empty = json!({});
    let t = if spec["targeting"].is_object() { &spec["targeting"] } else { &empty };
    let restricted = !special.is_empty();
    let named = "An Ad campaign of a special ad category (housing, employment, credit)";
    let mut countries = strings(&t["countries"]);
    let mut reached: Ordered<Vec<Value>> = Ordered::new();
    let mut left: Ordered<Vec<Value>> = Ordered::new();
    let mut narrowed: BTreeSet<String> = BTreeSet::new();
    for p in t["places"].as_array().cloned().unwrap_or_default() {
        let PlaceRef { kind, field, country, key } = place_of(&p)?;
        let excluded = p.get("exclude").and_then(Value::as_bool) == Some(true);
        let name = p["name"].as_str().unwrap_or("");
        if restricted && excluded {
            return refuse(format!("{named} cannot leave places out at {LABEL}; take \"{name}\" off."));
        }
        if restricted && NOT_FOR_SPECIAL.contains(&kind.as_str()) {
            return refuse(format!("{named} cannot target postcodes or areas smaller than a city at {LABEL}; take \"{name}\" off, or pick its city or region."));
        }
        if kind == "country" {
            if excluded {
                left.slot(&field).push(json!(key.to_uppercase()));
            } else {
                countries.push(key.to_uppercase());
            }
            continue;
        }
        let value = if kind == "city" && restricted { json!({ "key": key, "radius": SPECIAL_RADIUS_MILES, "distance_unit": "mile" }) } else { json!({ "key": key }) };
        if excluded {
            left.slot(&field).push(value);
        } else {
            reached.slot(&field).push(value);
            if !country.is_empty() {
                narrowed.insert(country);
            }
        }
    }
    let wide = unique(countries.into_iter().filter(|c| !narrowed.contains(&c.to_uppercase())));
    let mut geo = Map::new();
    if !(wide.is_empty() && !reached.is_empty()) {
        geo.insert("countries".into(), json!(wide));
    }
    for (field, values) in reached.iter() {
        geo.insert(field.clone(), Value::Array(values.clone()));
    }
    let genders = strings(&t["genders"]);
    let male = genders.iter().any(|g| g == "male");
    let female = genders.iter().any(|g| g == "female");
    let one: Option<i64> = if male == female { None } else if male { Some(1) } else { Some(2) };
    if restricted && one.is_some() {
        return refuse(format!("{named} reaches every gender at {LABEL}; take the gender off."));
    }
    let age_min = t.get("ageMin");
    let age_max = t.get("ageMax");
    if restricted && (age_min.is_some_and(|a| a.as_f64() != Some(18.0)) || age_max.is_some_and(|a| a.as_f64() != Some(65.0))) {
        return refuse(format!("{named} reaches everyone from 18 to 65 and older at {LABEL}; take the ages off."));
    }
    let mut locales = Vec::new();
    for l in t["languages"].as_array().cloned().unwrap_or_default() {
        locales.push(js_number_value(crate::objects::number(&json!(number_of(&l, "a language")?))));
    }
    let mut interests = Vec::new();
    for i in t["interests"].as_array().cloned().unwrap_or_default() {
        interests.push(json!({ "id": number_of(&i, "an interest")?, "name": i["name"] }));
    }
    let placements = match spec["placements"].as_array() {
        Some(list) if !list.is_empty() => {
            let mut out = Vec::new();
            for p in list {
                let Some(found) = POSITIONS.iter().find(|pos| Some(pos.0) == p.as_str()) else {
                    return refuse(format!("{LABEL} takes the placements {}.", POSITIONS.iter().map(|p| p.0).collect::<Vec<_>>().join(", ")));
                };
                out.push(*found);
            }
            Some(out)
        }
        _ => None,
    };
    let instagram = unique(placements.iter().flatten().filter_map(|p| p.2.map(str::to_owned)));
    let audience = spec.get("audienceRef").filter(|a| !a.is_null());
    let narrows = restricted || age_min.is_some() || age_max.is_some() || one.is_some() || !interests.is_empty() || audience.is_some();
    let mut out = Map::new();
    out.insert("geo_locations".into(), Value::Object(geo));
    if !left.is_empty() {
        out.insert("excluded_geo_locations".into(), Value::Object(left.iter().map(|(k, v)| (k.clone(), Value::Array(v.clone()))).collect()));
    }
    if let Some(one) = one {
        out.insert("genders".into(), json!([one]));
    }
    if let Some(age) = age_min {
        out.insert("age_min".into(), age.clone());
    }
    if let Some(age) = age_max {
        out.insert("age_max".into(), age.clone());
    }
    if !locales.is_empty() {
        out.insert("locales".into(), Value::Array(locales));
    }
    if !interests.is_empty() {
        out.insert("flexible_spec".into(), json!([{ "interests": interests }]));
    }
    if let Some(audience) = audience {
        out.insert("custom_audiences".into(), json!([{ "id": audience }]));
    }
    if let Some(placements) = &placements {
        out.insert("publisher_platforms".into(), if instagram.is_empty() { json!(["facebook"]) } else { json!(["facebook", "instagram"]) });
        out.insert("facebook_positions".into(), json!(unique(placements.iter().map(|p| p.1.to_owned()))));
        if !instagram.is_empty() {
            out.insert("instagram_positions".into(), json!(instagram));
        }
    }
    out.insert("targeting_automation".into(), json!({ "advantage_audience": if narrows { 0 } else { 1 } }));
    Ok(Value::Object(out))
}

struct Words {
    headlines: Vec<String>,
    texts: Vec<String>,
    descriptions: Vec<String>,
}

fn words_of(creative: &Value) -> Words {
    let clean = |list: Vec<String>| list.into_iter().map(|t| crate::objects::js_trim(&t)).filter(|t| !t.is_empty()).collect::<Vec<_>>();
    let mut headlines = vec![creative["headline"].as_str().unwrap_or("").to_owned()];
    headlines.extend(strings(&creative["moreHeadlines"]));
    let mut texts = vec![creative["text"].as_str().unwrap_or("").to_owned()];
    texts.extend(strings(&creative["moreTexts"]));
    Words { headlines: clean(headlines), texts: clean(texts), descriptions: clean(strings(&creative["descriptions"])) }
}

fn has_options(creative: &Value) -> bool {
    let w = words_of(creative);
    w.headlines.len() > 1 || w.texts.len() > 1 || w.descriptions.len() > 1
}

fn cards_of(creative: &Value) -> Vec<Value> {
    creative["cards"].as_array().cloned().unwrap_or_default()
}

fn check_shape(creative: &Value, lead: bool, dynamic: Option<bool>) -> Result<(), Fail> {
    let options = has_options(creative);
    let carousel = !cards_of(creative).is_empty();
    if carousel && (options || !words_of(creative).descriptions.is_empty()) {
        return refuse(format!("A carousel at {LABEL} takes one text: each card holds its own headline and description. Take the other headlines, texts and descriptions off."));
    }
    if lead && options {
        return refuse(format!("An instant-form ad at {LABEL} takes one headline, one text and one description here; take the others off."));
    }
    if dynamic == Some(true) && (carousel || lead) {
        return refuse(format!("This Ad set at {LABEL} runs text options (dynamic creative), which take one picture and a website link: put a carousel or an instant-form ad in another Ad set."));
    }
    if dynamic == Some(false) && options {
        return refuse(format!("This Ad set at {LABEL} was made for ads of one headline and one text: put an ad with several in an Ad set of its own."));
    }
    Ok(())
}

fn lead_form_of(part: &Map<String, Value>) -> Option<String> {
    obj(obj(part.get("call_to_action").unwrap_or(&Value::Null)).get("value").unwrap_or(&Value::Null)).get("lead_gen_form_id").and_then(|v| str(v)).map(str::to_owned)
}

fn form_ref_of(story: &Map<String, Value>) -> Option<String> {
    let data = obj(story.get("link_data").unwrap_or(&Value::Null));
    if let Some(direct) = lead_form_of(data) {
        return Some(direct);
    }
    for card in data.get("child_attachments").and_then(Value::as_array).into_iter().flatten() {
        if let Some(id) = lead_form_of(obj(card)) {
            return Some(id);
        }
    }
    None
}

#[derive(Clone, Default)]
struct Kept {
    link: Option<String>,
    image: Vec<(String, String)>,
    cards: Vec<String>,
}

fn kept_of(creative: &Map<String, Value>) -> Kept {
    let data = obj(obj(creative.get("object_story_spec").unwrap_or(&Value::Null)).get("link_data").unwrap_or(&Value::Null));
    let feed = obj(creative.get("asset_feed_spec").unwrap_or(&Value::Null));
    let images = items(feed.get("images").unwrap_or(&Value::Null));
    let first = images.first().copied();
    let from_first = |key: &str| first.and_then(|f| f.get(key)).and_then(|v| str(v)).map(str::to_owned);
    let hash = data.get("image_hash").and_then(|v| str(v)).map(str::to_owned).or_else(|| from_first("hash"));
    let picture = data.get("picture").and_then(|v| str(v)).map(str::to_owned).or_else(|| from_first("url"));
    let links = items(feed.get("link_urls").unwrap_or(&Value::Null));
    let link = data.get("link").and_then(|v| str(v)).map(str::to_owned).or_else(|| links.first().and_then(|l| l.get("website_url")).and_then(|v| str(v)).map(str::to_owned));
    let image = match (hash, picture) {
        (Some(hash), _) => vec![("image_hash".to_owned(), hash)],
        (None, Some(picture)) => vec![("picture".to_owned(), picture)],
        _ => Vec::new(),
    };
    let cards = items(data.get("child_attachments").unwrap_or(&Value::Null)).iter().map(|c| c.get("link").and_then(|v| str(v)).unwrap_or_default().to_owned()).collect();
    Kept { link, image, cards }
}

fn thank_you_of(thanks: &Value, link: &str) -> Result<Map<String, Value>, Fail> {
    let to = thanks.get("link").and_then(Value::as_str).map(crate::objects::js_trim).unwrap_or_default();
    let mut shown = Map::new();
    shown.insert("title".into(), json!(cut(thanks["headline"].as_str().unwrap_or(""), 60)));
    shown.insert("body".into(), thanks["description"].clone());
    shown.insert("button_text".into(), json!(cut(thanks["buttonText"].as_str().unwrap_or(""), 60)));
    if thanks["callToAction"].as_str() == Some("call-business") {
        shown.insert("button_type".into(), json!("CALL_BUSINESS"));
        if to.is_empty() {
            return refuse("The lead form's thank-you screen calls the business: give the phone number to call.");
        }
        shown.insert("business_phone_number".into(), json!(to));
        return Ok(shown);
    }
    shown.insert("button_type".into(), json!(if thanks["callToAction"].as_str() == Some("download") { "DOWNLOAD" } else { "VIEW_WEBSITE" }));
    shown.insert("website_url".into(), json!(if to.is_empty() { link.to_owned() } else { to }));
    Ok(shown)
}

#[derive(Clone, Debug, Default)]
pub struct MetaAdsApp {
    pub credentials: AppCredentials,
    pub shared_messaging_app: bool,
    pub config_id: Option<String>,
    pub create_paused: bool,
}

struct Ask {
    method: Method,
    path: String,
    token: Option<String>,
    query: Vec<(String, String)>,
    form: Option<Vec<(String, String)>>,
    headers: Vec<(String, String)>,
    timeout_ms: Option<u64>,
    max_bytes: Option<usize>,
}

impl Ask {
    fn new(method: Method, path: impl Into<String>) -> Self {
        Self { method, path: path.into(), token: None, query: Vec::new(), form: None, headers: Vec::new(), timeout_ms: None, max_bytes: None }
    }
}

#[derive(Default)]
struct More {
    timeout_ms: Option<u64>,
    max_bytes: Option<usize>,
    headers: Vec<(String, String)>,
}

#[derive(Default)]
struct Reading {
    size: Option<usize>,
    complete: Option<bool>,
    max_bytes: Option<usize>,
}

struct MetaPolicy {
    app: String,
}

#[async_trait]
impl RefreshPolicy for MetaPolicy {
    fn label(&self) -> String {
        LABEL.into()
    }

    fn app(&self) -> Option<String> {
        Some(self.app.clone())
    }

    fn due(&self, tokens: &Tokens, now: i64) -> bool {
        !is_own(tokens) && tokens.expires_at.is_some_and(|at| at <= now)
    }

    async fn refresh(&self, _tokens: &Tokens) -> Result<Tokens, CallError> {
        Err(CallError::Trouble(Trouble::new(TroubleKind::Revoked, format!("{LABEL}'s sign-in ran out (it lasts about 60 days and cannot be renewed). Connect the ad account again."))))
    }
}

struct TokenRead {
    system_user: bool,
    kind: String,
    expires_at: Option<i64>,
    data_ends: Option<i64>,
    scopes: Vec<String>,
}

#[derive(Clone)]
struct PageAccess {
    id: String,
    name: String,
    token: String,
}

#[derive(Clone)]
struct AdAccount {
    ref_: String,
    name: String,
    currency: String,
    time_zone: String,
}

struct Inner {
    app: MetaAdsApp,
    keeper: Keeper,
    sign_in: Arc<dyn SignIn>,
    now: super::live::Now,
    version: String,
    graph: String,
    http: Caller,
    status: &'static str,
    on_error: Option<OnError>,
    policy: Arc<dyn RefreshPolicy>,
    form_pages: Mutex<HashMap<String, Option<String>>>,
    ad_forms: Mutex<HashMap<String, (Option<String>, i64)>>,
    wordings: Mutex<HashMap<String, Option<String>>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn regain_seconds(answer: &Answer) -> Option<i64> {
    let header = answer.headers.get("x-business-use-case-usage")?;
    let parsed: Value = serde_json::from_str(header).ok()?;
    let mut minutes: f64 = 0.0;
    for entries in obj(&parsed).values() {
        for e in items(entries) {
            minutes = minutes.max(e.get("estimated_time_to_regain_access").and_then(num).unwrap_or(0.0));
        }
    }
    (minutes > 0.0).then(|| (minutes * 60.0) as i64)
}

fn failure(answer: &Answer, what: &str) -> Trouble {
    let body = answer.json();
    let e = obj(obj(&body).get("error").unwrap_or(&Value::Null));
    let code = e.get("code").and_then(num);
    let sub = e.get("error_subcode").and_then(num);
    let said = e.get("error_user_msg").and_then(|v| str(v)).or_else(|| e.get("message").and_then(|v| str(v))).map_or_else(|| format!("answered {}", answer.status), str::to_owned);
    let code_text = match (code, sub) {
        (None, _) => answer.status.to_string(),
        (Some(c), None) => js_number(c),
        (Some(c), Some(s)) => format!("{}/{}", js_number(c), js_number(s)),
    };
    let retry = retry_after(answer).or_else(|| regain_seconds(answer));
    let trace = e.get("fbtrace_id").and_then(|v| str(v));
    let named = format!("Meta {code_text}{}", trace.map(|t| format!(", trace {t}")).unwrap_or_default());
    let made = |kind: TroubleKind, message: String, retry: Option<i64>| Trouble::new(kind, message).with_code(Some(code_text.clone())).with_retry_after(retry);
    if code == Some(31.0) && sub == Some(3_858_385.0) {
        return made(TroubleKind::Refused, format!("{LABEL} refused {what}: Meta is refusing new and changed ads from the Facebook profile that connected this ad account. Retrying will not help; Meta's business support can say why and when it ends, given this code and trace ({named})."), retry);
    }
    if sub == Some(NO_ROLE_ON_PAGE) {
        return made(TroubleKind::Refused, format!("{LABEL} refused {what}: the person who connected this ad account has no role on the Page any more ({said})."), retry);
    }
    if code == Some(190.0) || code == Some(102.0) || sub.is_some_and(|s| REVOKED_SUBCODES.contains(&s)) {
        return made(TroubleKind::Revoked, format!("{LABEL} no longer accepts this sign-in ({said}). Connect the ad account again."), retry);
    }
    if let Some(c) = code
        && (THROTTLED.contains(&c) || (80000.0..=80014.0).contains(&c))
    {
        return made(TroubleKind::Throttled, format!("{LABEL} is holding our calls for now ({said}); try again later."), Some(retry.unwrap_or(300)));
    }
    if code == Some(1.0) || code == Some(2.0) || e.get("is_transient") == Some(&Value::Bool(true)) {
        return made(TroubleKind::Unavailable, format!("{LABEL} failed on its side: {said}"), Some(retry.unwrap_or(60)));
    }
    if code == Some(100.0) && sub == Some(33.0) {
        return made(TroubleKind::Gone, format!("{LABEL} has no such object any more ({what})."), retry);
    }
    if code.is_none() {
        return made(kind_of_status(answer.status), format!("{LABEL} refused {what}: {said}"), retry);
    }
    made(TroubleKind::Refused, format!("{LABEL} refused {what}: {said} ({named})"), retry)
}

impl Inner {
    fn now(&self) -> i64 {
        (self.now)()
    }

    fn report(&self, fail: &Fail) {
        if let Some(on_error) = &self.on_error {
            match fail {
                Fail::Call(error) => on_error(error),
                Fail::Maybe { message, .. } => on_error(&CallError::Other(Error::other(message.clone()))),
            }
        }
    }

    fn proof(&self, token: &str) -> String {
        app_secret_proof(&self.app.credentials.client_secret, token)
    }

    async fn call(&self, ask: Ask, what: &str) -> Result<Map<String, Value>, Fail> {
        let mut params = ask.query;
        if let Some(token) = &ask.token {
            set_pair(&mut params, "appsecret_proof", self.proof(token));
        }
        let query = search_string(&params);
        let mut headers = ask.headers;
        if let Some(token) = &ask.token {
            headers.retain(|(k, _)| k != "authorization");
            headers.push(("authorization".into(), format!("Bearer {token}")));
        }
        let mut call = Call::new(ask.method, format!("{}{}{}", self.graph, ask.path, if query.is_empty() { String::new() } else { format!("?{query}") }));
        call.headers = headers;
        call.form = ask.form;
        call.timeout_ms = Some(ask.timeout_ms.unwrap_or(30_000));
        call.max_bytes = ask.max_bytes;
        let answer = (self.http)(call).await?;
        let body = answer.json();
        let body = obj(&body).clone();
        if (200..300).contains(&answer.status) && !body.contains_key("error") {
            return Ok(body);
        }
        Err(failure(&answer, what).into())
    }

    async fn get(&self, path: &str, token: &str, query: Vec<(String, String)>, what: &str, more: More) -> Result<Map<String, Value>, Fail> {
        let ask = Ask { token: Some(token.to_owned()), query, timeout_ms: more.timeout_ms, max_bytes: more.max_bytes, headers: more.headers, ..Ask::new(Method::Get, path) };
        self.call(ask, what).await
    }

    async fn post(&self, path: &str, token: &str, form: Vec<(String, String)>, what: &str, more: More) -> Result<Map<String, Value>, Fail> {
        let ask = Ask { token: Some(token.to_owned()), form: Some(form), timeout_ms: more.timeout_ms, max_bytes: more.max_bytes, headers: more.headers, ..Ask::new(Method::Post, path) };
        self.call(ask, what).await
    }

    async fn bare(&self, path: &str, query: Vec<(String, String)>, what: &str) -> Result<Map<String, Value>, Fail> {
        self.call(Ask { query, ..Ask::new(Method::Get, path) }, what).await
    }

    async fn delete(&self, path: &str, token: &str, timeout_ms: Option<u64>, what: &str) -> Result<Map<String, Value>, Fail> {
        self.call(Ask { token: Some(token.to_owned()), timeout_ms, ..Ask::new(Method::Delete, path) }, what).await
    }

    async fn all(&self, path: &str, token: &str, query: Vec<(String, String)>, what: &str, more: Reading) -> Result<Vec<Map<String, Value>>, Fail> {
        let mut out = Vec::new();
        let mut after: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut asked = query.clone();
            set_pair(&mut asked, "limit", more.size.unwrap_or(100).to_string());
            if let Some(after) = &after {
                set_pair(&mut asked, "after", after.clone());
            }
            let got = self.get(path, token, asked, what, More { timeout_ms: Some(60_000), max_bytes: Some(more.max_bytes.unwrap_or(BIG)), headers: Vec::new() }).await?;
            for item in items(got.get("data").unwrap_or(&Value::Null)) {
                out.push(item.clone());
            }
            after = graph_next(&got);
            if after.is_none() {
                return Ok(out);
            }
        }
        if more.complete == Some(false) {
            return Ok(out);
        }
        Err(trouble(TroubleKind::Unavailable, format!("{LABEL} holds more than one read takes ({what}); it is read again later.")))
    }

    #[allow(clippy::too_many_arguments)]
    async fn create(&self, path: &str, token: &str, form: Vec<(String, String)>, level: &str, key: &str, what: &str, step: &str) -> Result<String, Fail> {
        let headers = vec![("X-Client-Idempotent-Key".to_owned(), idempotency_key(level, key, &form))];
        let made = match self.post(path, token, form, what, More { headers, ..More::default() }).await {
            Ok(made) => made,
            Err(error) => {
                if may_have_made(&error) {
                    return Err(Fail::Maybe { step: step.into(), message: format!("{LABEL} may have finished {what}, but its answer was lost ({}).", error.message()) });
                }
                return Err(error);
            }
        };
        match made.get("id").and_then(|v| str(v)) {
            Some(id) => Ok(id.to_owned()),
            None => Err(Fail::Maybe { step: step.into(), message: format!("{LABEL} answered {what} without an id.") }),
        }
    }

    async fn creative_named(&self, act: &str, token: &str, name: &str) -> Result<Option<String>, Fail> {
        for c in self.all(&format!("{act}/adcreatives"), token, pairs(&[("fields", "id,name".into())]), "reading the ad creatives", Reading::default()).await? {
            if let Some(id) = c.get("id").and_then(|v| str(v))
                && c.get("name").and_then(Value::as_str) == Some(name)
            {
                return Ok(Some(id.to_owned()));
            }
        }
        Ok(None)
    }

    async fn tokens_of(&self, reference: &str) -> Result<Tokens, Fail> {
        match self.keeper.tokens(reference, self.policy.clone(), true).await? {
            Opened::Ready { tokens, .. } => Ok(tokens),
            Opened::Refreshing => Err(trouble(TroubleKind::Unavailable, "The sign-in is being renewed.")),
        }
    }

    async fn user_of(&self, reference: &str) -> Result<String, Fail> {
        let tokens = self.tokens_of(reference).await?;
        self.user_in(&tokens)
    }

    fn user_in(&self, tokens: &Tokens) -> Result<String, Fail> {
        if is_own(tokens) && tokens.expires_at.is_some_and(|at| at <= self.now()) {
            let until = tokens.extra("dataEnds").and_then(|at| at.parse().ok()).map(|at| format!(" by {}", long_date("en", at))).unwrap_or_default();
            return Err(trouble(TroubleKind::Revoked, format!("The Facebook sign-in ended, as it does after about 60 days. Leads still arrive for now: sign in again{until} so they don't stop.")));
        }
        Ok(tokens.access.clone())
    }

    async fn token_read(&self, token: &str) -> Result<Option<TokenRead>, Fail> {
        let app_token = format!("{}|{}", self.app.credentials.client_id, self.app.credentials.client_secret);
        let mut got: Option<Map<String, Value>> = None;
        for first in [true, false] {
            let asked = if first {
                self.get("/debug_token", &app_token, pairs(&[("input_token", token.into())]), "reading the sign-in", More::default()).await
            } else {
                self.bare("/debug_token", pairs(&[("input_token", token.into()), ("access_token", app_token.clone())]), "reading the sign-in").await
            };
            match asked {
                Ok(answer) => {
                    got = Some(answer);
                    break;
                }
                Err(error) if refusal_kind(&error, &[TroubleKind::Refused, TroubleKind::Gone]) => {}
                Err(error) => return Err(error),
            }
        }
        let Some(got) = got else { return Ok(None) };
        let data = obj(got.get("data").unwrap_or(&Value::Null));
        let at = data.get("expires_at").and_then(num);
        let kind = data.get("type").and_then(|v| str(v)).unwrap_or("").to_owned();
        let mut scopes: Vec<String> = Vec::new();
        for s in data.get("scopes").and_then(Value::as_array).into_iter().flatten() {
            if let Some(s) = s.as_str()
                && !scopes.iter().any(|x| x == s)
            {
                scopes.push(s.to_owned());
            }
        }
        for g in items(data.get("granular_scopes").unwrap_or(&Value::Null)) {
            if let Some(scope) = g.get("scope").and_then(|v| str(v))
                && !scopes.iter().any(|x| x == scope)
            {
                scopes.push(scope.to_owned());
            }
        }
        Ok(Some(TokenRead {
            system_user: kind.to_uppercase().contains("SYSTEM"),
            kind,
            expires_at: match at {
                None => None,
                Some(a) if a == 0.0 => None,
                Some(a) => Some((a * 1000.0) as i64),
            },
            data_ends: data.get("data_access_expires_at").and_then(num).filter(|a| *a > 0.0).map(|a| (a * 1000.0) as i64),
            scopes,
        }))
    }

    async fn client_business_of(&self, token: &str) -> Result<Option<String>, Fail> {
        match self.get("/me", token, pairs(&[("fields", "id,client_business_id".into())]), "reading whose key it is", More::default()).await {
            Ok(me) => Ok(me.get("client_business_id").and_then(|v| str(v)).map(str::to_owned)),
            Err(error) if refusal_kind(&error, &[TroubleKind::Refused, TroubleKind::Gone, TroubleKind::Revoked]) => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn pages_of(&self, user: &str) -> Result<Vec<PageAccess>, Fail> {
        Ok(self.pages_and_barred(user).await?.0.into_values())
    }

    async fn pages_and_barred(&self, user: &str) -> Result<(Ordered<PageAccess>, BTreeSet<String>), Fail> {
        let mut out: Ordered<PageAccess> = Ordered::new();
        let mut barred = BTreeSet::new();
        let read = self.all("/me/accounts", user, pairs(&[("fields", "id,name,access_token,tasks".into())]), "reading the Pages shared", Reading { complete: Some(false), ..Reading::default() }).await?;
        for p in read {
            let tasks: Option<Vec<String>> = p.get("tasks").and_then(Value::as_array).map(|t| t.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect());
            let Some(page) = page_in(&p) else { continue };
            if tasks.as_ref().is_some_and(|t| !t.iter().any(|x| x == "ADVERTISE") && !t.iter().any(|x| x == "MANAGE")) {
                barred.insert(page.id);
                continue;
            }
            out.insert(page.id.clone(), page);
        }
        Ok((out, barred))
    }

    async fn reach_of(&self, user: &str, granted: &str) -> Result<(Vec<AdAccount>, Vec<PageAccess>, Option<String>), Fail> {
        let (accounts, refused) = self.ad_accounts_of(user).await?;
        let (mut pages, barred) = self.pages_and_barred(user).await?;
        if !has_scope(granted, "business_management") {
            return Ok((accounts, pages.into_values(), refused));
        }
        let some = || Reading { complete: Some(false), ..Reading::default() };
        let businesses = match self.all("/me/businesses", user, pairs(&[("fields", "id".into())]), "listing the businesses", some()).await {
            Err(error) if refusal_kind(&error, &[TroubleKind::Refused, TroubleKind::Gone]) => Vec::new(),
            other => other?,
        };
        for b in businesses {
            let Some(id) = b.get("id").and_then(|v| str(v)) else { continue };
            for edge in ["owned_pages", "client_pages"] {
                let path = format!("/{}/{edge}", id_of(id)?);
                let listed = match self.all(&path, user, pairs(&[("fields", "id,name,access_token".into())]), "listing a business's Pages", some()).await {
                    Err(error) if refusal_kind(&error, &[TroubleKind::Refused, TroubleKind::Gone]) => continue,
                    other => other?,
                };
                for page in listed.iter().filter_map(page_in).filter(|p| !barred.contains(&p.id)) {
                    if !pages.has(&page.id) {
                        pages.insert(page.id.clone(), page);
                    }
                }
            }
        }
        Ok((accounts, pages.into_values(), refused))
    }

    async fn tasks_on(&self, user: &str, account_ref: &str) -> Result<Option<Vec<String>>, Fail> {
        let asked = match act_of(account_ref) {
            Ok(path) => self.get(&path, user, pairs(&[("fields", "user_tasks".into())]), "reading the key's tasks on the ad account", More::default()).await,
            Err(error) => Err(error),
        };
        match asked {
            Ok(got) => Ok(got.get("user_tasks").and_then(Value::as_array).map(|t| t.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())),
            Err(error) if refusal_kind(&error, &[TroubleKind::Refused, TroubleKind::Gone]) => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn ad_account_read(&self, user: &str, number: &str) -> Result<Option<AdAccount>, Fail> {
        match self.get(&format!("/act_{number}"), user, pairs(&[("fields", "id,account_id,name,currency,timezone_name,account_status".into())]), "reading the ad account", More::default()).await {
            Ok(a) => {
                let Some(currency) = a.get("currency").and_then(|v| str(v)) else { return Ok(None) };
                if a.get("account_status").and_then(num) == Some(101.0) {
                    return Ok(None);
                }
                let ref_ = format!("act_{number}");
                Ok(Some(AdAccount {
                    name: a.get("name").and_then(|v| str(v)).map_or_else(|| ref_.clone(), str::to_owned),
                    ref_,
                    currency: currency.to_owned(),
                    time_zone: a.get("timezone_name").and_then(|v| str(v)).unwrap_or("UTC").to_owned(),
                }))
            }
            Err(error) if refusal_kind(&error, &[TroubleKind::Refused, TroubleKind::Gone]) => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn ad_pages_of(&self, user: &str, account_ref: &str) -> Result<Vec<PageAccess>, Fail> {
        let mut out = Vec::new();
        let asked = match act_of(account_ref) {
            Ok(act) => self.all(&format!("/{act}/promote_pages"), user, pairs(&[("fields", "id,name,access_token".into())]), "reading the ad account's Pages", Reading { complete: Some(false), ..Reading::default() }).await,
            Err(error) => Err(error),
        };
        match asked {
            Ok(list) => {
                for p in list {
                    if let Some(id) = p.get("id").and_then(|v| str(v)) {
                        out.push(PageAccess { id: id.to_owned(), name: p.get("name").and_then(|v| str(v)).unwrap_or(id).to_owned(), token: p.get("access_token").and_then(|v| str(v)).unwrap_or("").to_owned() });
                    }
                }
            }
            Err(error) if refusal_kind(&error, &[TroubleKind::Refused, TroubleKind::Gone]) => {}
            Err(error) => return Err(error),
        }
        Ok(out)
    }

    async fn ad_accounts_of(&self, user: &str) -> Result<(Vec<AdAccount>, Option<String>), Fail> {
        let fields = "id,account_id,name,currency,timezone_name,account_status";
        let mut found: Ordered<AdAccount> = Ordered::new();
        let mut refused = None;
        let take = |found: &mut Ordered<AdAccount>, list: Vec<Map<String, Value>>| {
            for a in list {
                let number = a.get("account_id").and_then(|v| str(v));
                let id = a.get("id").and_then(|v| str(v)).map(str::to_owned).or_else(|| number.map(|n| format!("act_{n}")));
                let currency = a.get("currency").and_then(|v| str(v));
                let (Some(id), Some(currency)) = (id, currency) else { continue };
                if a.get("account_status").and_then(num) == Some(101.0) {
                    continue;
                }
                let ref_ = if id.starts_with("act_") { id } else { format!("act_{id}") };
                found.insert(
                    ref_.clone(),
                    AdAccount {
                        name: a.get("name").and_then(|v| str(v)).map_or_else(|| ref_.clone(), str::to_owned),
                        ref_,
                        currency: currency.to_owned(),
                        time_zone: a.get("timezone_name").and_then(|v| str(v)).unwrap_or("UTC").to_owned(),
                    },
                );
            }
        };
        match self.all("/me/adaccounts", user, pairs(&[("fields", fields.into())]), "listing the ad accounts", Reading { complete: Some(false), ..Reading::default() }).await {
            Ok(list) => take(&mut found, list),
            Err(error) if refusal_kind(&error, &[TroubleKind::Refused, TroubleKind::Gone]) => {
                refused = Some(error.message());
                for b in self.all("/me/businesses", user, pairs(&[("fields", "id".into())]), "listing the businesses", Reading { complete: Some(false), ..Reading::default() }).await? {
                    let Some(id) = b.get("id").and_then(|v| str(v)) else { continue };
                    for edge in ["owned_ad_accounts", "client_ad_accounts"] {
                        let asked = match id_of(id) {
                            Ok(id) => self.all(&format!("/{id}/{edge}"), user, pairs(&[("fields", fields.into())]), "listing a business's ad accounts", Reading { complete: Some(false), ..Reading::default() }).await,
                            Err(error) => Err(error),
                        };
                        match asked {
                            Ok(list) => take(&mut found, list),
                            Err(inner) if refusal_kind(&inner, &[TroubleKind::Refused]) => {}
                            Err(inner) => return Err(inner),
                        }
                    }
                }
            }
            Err(error) => return Err(error),
        }
        Ok((found.into_values(), refused))
    }

    async fn lead_form_of(&self, page: &str, page_token: &str, spec: &Value, form: &Value, link: &str) -> Result<String, Fail> {
        let greeting = form.get("greeting").filter(|v| !v.is_null()).cloned();
        let privacy = form.get("privacyPolicy").filter(|v| !v.is_null()).cloned();
        let thanks = form.get("thankYou").filter(|v| !v.is_null()).cloned();
        let higher = form.get("formType").and_then(Value::as_str) == Some("higher-intent");
        let mut digested = vec![form.get("questions").cloned().unwrap_or(Value::Null), form.get("consentWording").cloned().unwrap_or(Value::Null), json!(link)];
        if higher || greeting.is_some() || privacy.is_some() || thanks.is_some() {
            digested.push(form.get("formType").cloned().unwrap_or(Value::Null));
            digested.push(greeting.clone().unwrap_or(Value::Null));
            digested.push(privacy.clone().unwrap_or(Value::Null));
            digested.push(thanks.clone().unwrap_or(Value::Null));
        }
        let digest: String = Sha256::digest(stringify(&Value::Array(digested)).as_bytes()).iter().map(|b| format!("{b:02x}")).collect::<String>()[..6].to_owned();
        let trimmed = crate::objects::js_trim(form["name"].as_str().unwrap_or(""));
        let key_tail: String = {
            let cleaned: String = spec["key"].as_str().unwrap_or("").chars().filter(char::is_ascii_alphanumeric).collect();
            cleaned.chars().skip(cleaned.chars().count().saturating_sub(8)).collect()
        };
        let name = format!("{} ({key_tail}-{digest})", cut(if trimmed.is_empty() { "Lead form" } else { &trimmed }, 90));
        let listed = match id_of(page) {
            Ok(id) => self.all(&format!("/{id}/leadgen_forms"), page_token, pairs(&[("fields", "id,name,status".into())]), "reading the Page's lead forms", Reading { complete: Some(false), size: Some(100), ..Reading::default() }).await,
            Err(error) => Err(error),
        };
        match listed {
            Ok(list) => {
                for f in list {
                    if let Some(id) = f.get("id").and_then(|v| str(v))
                        && f.get("name").and_then(Value::as_str) == Some(name.as_str())
                        && !matches!(f.get("status").and_then(Value::as_str), Some("ARCHIVED" | "DELETED"))
                    {
                        lock(&self.form_pages).insert(id.to_owned(), Some(page.to_owned()));
                        return Ok(id.to_owned());
                    }
                }
            }
            Err(error) if refusal_kind(&error, &[TroubleKind::Refused]) => {}
            Err(error) => return Err(error),
        }
        let wording = form.get("consentWording").and_then(Value::as_str).map(crate::objects::js_trim).unwrap_or_default();
        let thank_you = match &thanks {
            Some(t) => Some(thank_you_of(t, link)?),
            None => None,
        };
        let site = thank_you.as_ref().and_then(|t| t.get("website_url")).and_then(|v| str(v)).map(str::to_owned);
        let greeting_text = greeting.as_ref().map(|g| crate::objects::js_trim(g["description"].as_str().unwrap_or(""))).unwrap_or_default();
        let link_text = privacy.as_ref().and_then(|p| p.get("linkText")).and_then(Value::as_str).map(crate::objects::js_trim).filter(|t| !t.is_empty()).unwrap_or_else(|| "Privacy policy".into());
        let mut sent = vec![
            ("name".to_owned(), name),
            ("questions".to_owned(), stringify(&Value::Array(questions_of(&strings(&form["questions"]))))),
            ("privacy_policy".to_owned(), stringify(&json!({ "url": privacy.as_ref().and_then(|p| p.get("url")).filter(|u| !u.is_null()).cloned().unwrap_or_else(|| json!(link)), "link_text": cut(&link_text, 70) }))),
            ("follow_up_action_url".to_owned(), site.unwrap_or_else(|| link.to_owned())),
        ];
        if !wording.is_empty() {
            sent.push(("custom_disclaimer".into(), stringify(&json!({ "checkboxes": [{ "key": CONSENT_KEY, "text": wording, "is_required": false, "is_checked_by_default": false }] }))));
        }
        if higher {
            sent.push(("is_optimized_for_quality".into(), "true".into()));
        }
        if let Some(greeting) = &greeting {
            let mut card = Map::new();
            card.insert("title".into(), json!(cut(greeting["headline"].as_str().unwrap_or(""), 60)));
            card.insert("style".into(), json!("PARAGRAPH_STYLE"));
            if !greeting_text.is_empty() {
                card.insert("content".into(), json!([greeting_text]));
            }
            sent.push(("context_card".into(), stringify(&Value::Object(card))));
        }
        if let Some(thank_you) = thank_you {
            sent.push(("thank_you_page".into(), stringify(&Value::Object(thank_you))));
        }
        let made = self.post(&format!("/{}/leadgen_forms", id_of(page)?), page_token, sent, "making the lead form", More::default()).await?;
        let Some(id) = made.get("id").and_then(|v| str(v)) else { return Err(trouble(TroubleKind::Unavailable, format!("{LABEL} answered the lead form without an id."))) };
        lock(&self.form_pages).insert(id.to_owned(), Some(page.to_owned()));
        Ok(id.to_owned())
    }

    async fn send_budget(&self, user: &str, campaign_ref: &str, ad_set_ref: Option<&str>, budget: &Value) -> Result<(), Fail> {
        let currency = budget["currency"].as_str().unwrap_or("");
        let minor = to_minor(budget["amountMicros"].as_f64().unwrap_or(f64::NAN), currency);
        if minor < 1.0 {
            return Err(trouble(TroubleKind::Refused, format!("{LABEL} takes a budget of at least one unit of the currency.")));
        }
        let field = if budget["kind"].as_str() == Some("daily") { "daily_budget" } else { "lifetime_budget" };
        let campaign_path = format!("/{}", id_of(campaign_ref)?);
        let campaign = self.get(&campaign_path, user, pairs(&[("fields", "daily_budget,lifetime_budget".into())]), "reading the Ad campaign", More::default()).await?;
        if !budget_of(&campaign, currency).is_null() {
            self.post(&campaign_path, user, vec![(field.into(), js_number(minor))], "changing the Ad campaign's budget", More::default()).await?;
            return Ok(());
        }
        let Some(ad_set_ref) = ad_set_ref else {
            return Err(trouble(TroubleKind::Refused, format!("This Ad campaign's budget is set on each of its Ad sets at {LABEL}; change an Ad set's budget there.")));
        };
        self.post(&format!("/{}", id_of(ad_set_ref)?), user, vec![(field.into(), js_number(minor))], "changing the Ad set's budget", More::default()).await?;
        Ok(())
    }

    async fn level_items(&self, user: &str, path: &str, fields: &str, from: i64, updated_since: bool, what: &str) -> Result<Vec<Map<String, Value>>, Fail> {
        let live = self.all(path, user, pairs(&[("fields", fields.into())]), &format!("reading {what}"), Reading::default()).await?;
        let mut asked = pairs(&[("fields", fields.into()), ("effective_status", stringify(&json!(["ARCHIVED", "DELETED"])))]);
        if updated_since {
            asked.push(("updated_since".into(), from.div_euclid(1000).to_string()));
        }
        let ended = match self.all(path, user, asked, &format!("reading {what} that ended"), Reading { complete: Some(false), ..Reading::default() }).await {
            Ok(list) => list,
            Err(error) => {
                let tolerated = match &error {
                    Fail::Call(CallError::Trouble(t)) => t.kind != TroubleKind::Revoked,
                    Fail::Call(CallError::Unreached(_)) => true,
                    _ => false,
                };
                if !tolerated {
                    return Err(error);
                }
                Vec::new()
            }
        };
        let mut by_id: Ordered<Map<String, Value>> = Ordered::new();
        for item in live {
            if let Some(id) = item.get("id").and_then(|v| str(v)) {
                by_id.insert(id.to_owned(), item.clone());
            }
        }
        for item in ended {
            let id = item.get("id").and_then(|v| str(v)).map(str::to_owned);
            let at = iso(item.get("updated_time").unwrap_or(&Value::Null)).and_then(|t| madops_base::js::date_parse(&t));
            if let (Some(id), Some(at)) = (id, at)
                && at >= from
            {
                by_id.insert(id, item);
            }
        }
        Ok(by_id.into_values())
    }

    async fn insights(&self, user: &str, act: &str, since: &str, until: &str) -> Result<Vec<Map<String, Value>>, Fail> {
        let asked = pairs(&[
            ("level", "ad".into()),
            ("time_increment", "1".into()),
            ("time_range", stringify(&json!({ "since": since, "until": until }))),
            ("fields", "ad_id,date_start,spend,impressions,clicks,inline_link_clicks,reach,actions".into()),
            ("use_unified_attribution_setting", "true".into()),
        ]);
        self.all(&format!("{act}/insights"), user, asked, "reading the ads' figures", Reading { size: Some(500), ..Reading::default() }).await
    }

    async fn figures(&self, user: &str, act: &str, since: &str, until: &str, objective_of_ad: &HashMap<String, String>) -> Result<Ordered<Vec<Value>>, Fail> {
        let tolerated = |error: &Fail| match error {
            Fail::Call(CallError::Trouble(t)) => t.kind != TroubleKind::Revoked,
            Fail::Call(CallError::Unreached(_)) => true,
            _ => false,
        };
        let rows = match self.insights(user, act, since, until).await {
            Ok(rows) => rows,
            Err(error) => {
                if !tolerated(&error) {
                    return Err(error);
                }
                if error.trouble().and_then(|t| t.code.as_deref()) != Some(TOO_MUCH) {
                    return Ok(Ordered::new());
                }
                let mut rows = Vec::new();
                let mut from = since.to_owned();
                let mut failed = None;
                while from.as_str() <= until {
                    let six = add_days(&from, 6);
                    let to = if six.as_str() < until { six } else { until.to_owned() };
                    match self.insights(user, act, &from, &to).await {
                        Ok(more) => rows.extend(more),
                        Err(again) => {
                            failed = Some(again);
                            break;
                        }
                    }
                    from = add_days(&from, 7);
                }
                if let Some(again) = failed {
                    if !tolerated(&again) {
                        return Err(again);
                    }
                    return Ok(Ordered::new());
                }
                rows
            }
        };
        let mut out: Ordered<Vec<Value>> = Ordered::new();
        for row in rows {
            let (Some(ad_id), Some(day)) = (row.get("ad_id").and_then(|v| str(v)), row.get("date_start").and_then(|v| str(v))) else { continue };
            let leads = action_count(&row, "lead");
            let conversions = action_count(&row, "omni_purchase") + action_count(&row, "omni_complete_registration") + action_count(&row, "schedule_total");
            let link_clicks = row.get("inline_link_clicks").and_then(num);
            let objective = objective_of_ad.get(ad_id).map(String::as_str).unwrap_or("");
            let results = match objective {
                "traffic" => link_clicks.unwrap_or_else(|| action_count(&row, "link_click")),
                "leads" => leads,
                "awareness" => row.get("reach").and_then(num).unwrap_or(0.0),
                "engagement" => action_count(&row, "post_engagement"),
                _ => conversions,
            };
            out.slot(ad_id).push(json!({
                "day": day,
                "spendMicros": js_number_value(decimal_micros(row.get("spend").unwrap_or(&Value::Null))),
                "impressions": js_number_value(row.get("impressions").and_then(num).unwrap_or(0.0)),
                "clicks": js_number_value(link_clicks.or_else(|| row.get("clicks").and_then(num)).unwrap_or(0.0)),
                "results": js_number_value(results),
                "leads": js_number_value(leads),
                "conversions": js_number_value(conversions),
            }));
        }
        Ok(out)
    }

    async fn upload(&self, user: &str, audience: &str, edge: &str, rows: &[Value]) -> Result<(), Fail> {
        let session: i64 = rand::rng().random_range(1..(1i64 << 47));
        let mut seq = 1;
        let mut i = 0;
        while i < rows.len() {
            let batch = &rows[i..rows.len().min(i + BATCH)];
            let sent = vec![
                ("payload".to_owned(), payload_of(batch)),
                ("session".to_owned(), stringify(&json!({ "session_id": session, "batch_seq": seq, "last_batch_flag": i + BATCH >= rows.len(), "estimated_num_total": rows.len() }))),
            ];
            self.post(&format!("/{}/{edge}", id_of(audience)?), user, sent, "sending the audience", More { timeout_ms: Some(120_000), ..More::default() }).await?;
            i += BATCH;
            seq += 1;
        }
        Ok(())
    }

    async fn wording_of(&self, token: &str, form_ref: &str) -> Result<Option<String>, Fail> {
        if let Some(known) = lock(&self.wordings).get(form_ref).cloned() {
            return Ok(known);
        }
        let mut wording = None;
        let asked = match id_of(form_ref) {
            Ok(id) => self.get(&format!("/{id}"), token, pairs(&[("fields", "legal_content".into())]), "reading the lead form's consent", More::default()).await,
            Err(error) => Err(error),
        };
        match asked {
            Ok(got) => {
                let legal = obj(got.get("legal_content").unwrap_or(&Value::Null));
                let disclaimer = obj(legal.get("custom_disclaimer").unwrap_or(&Value::Null));
                let boxes = items(disclaimer.get("checkboxes").unwrap_or(&Value::Null));
                let found = boxes.iter().find(|c| c.get("key").and_then(Value::as_str) == Some(CONSENT_KEY));
                wording = found
                    .and_then(|b| b.get("text"))
                    .and_then(|v| str(v))
                    .map(str::to_owned)
                    .or_else(|| obj(disclaimer.get("body").unwrap_or(&Value::Null)).get("text").and_then(|v| str(v)).map(str::to_owned));
            }
            Err(error) if refusal_kind(&error, &[TroubleKind::Refused, TroubleKind::Gone]) => {}
            Err(error) => return Err(error),
        }
        lock(&self.wordings).insert(form_ref.to_owned(), wording.clone());
        Ok(wording)
    }

    async fn decode_lead(&self, id: &str, form_ref: &str, l: &Map<String, Value>, token: &str) -> Result<Value, Fail> {
        let mut given = Map::new();
        for f in items(l.get("field_data").unwrap_or(&Value::Null)) {
            let Some(name) = f.get("name").and_then(|v| str(v)) else { continue };
            let values = f.get("values").and_then(Value::as_array).cloned().unwrap_or_default();
            let joined = values
                .iter()
                .map(|v| match v {
                    Value::String(s) => s.clone(),
                    Value::Number(n) => js_number(n.as_f64().unwrap_or(0.0)),
                    Value::Bool(b) => b.to_string(),
                    _ => String::new(),
                })
                .collect::<Vec<_>>()
                .join(", ");
            given.insert(name.to_owned(), json!(joined));
        }
        let responses = items(l.get("custom_disclaimer_responses").unwrap_or(&Value::Null));
        let checkbox = responses.iter().find(|r| r.get("checkbox_key").and_then(Value::as_str) == Some(CONSENT_KEY));
        let mut consent = Value::Null;
        if let Some(checkbox) = checkbox {
            let wording = self.wording_of(token, form_ref).await?;
            let checked = checkbox.get("is_checked").cloned().unwrap_or(Value::Null);
            let accepted = checked == json!(true) || checked == json!("1") || checked.as_f64() == Some(1.0) || checked == json!("true");
            consent = json!({ "wording": wording, "accepted": accepted });
        }
        Ok(json!({
            "id": id,
            "formRef": form_ref,
            "adRef": l.get("ad_id").and_then(|v| str(v)),
            "at": iso(l.get("created_time").unwrap_or(&Value::Null)).unwrap_or_else(|| iso_ms(self.now())),
            "answers": given,
            "consent": consent,
        }))
    }

    async fn subscribe(&self, page: &str, token: &str, install: bool) -> Result<bool, Fail> {
        let path = format!("/{}/subscribed_apps", id_of(page)?);
        let apps = self.all(&path, token, Vec::new(), "reading the Page's app subscriptions", Reading::default()).await?;
        let ours = apps.iter().find(|a| a.get("id").and_then(|v| str(v)) == Some(self.app.credentials.client_id.as_str()));
        if ours.is_none() && !install {
            return Ok(false);
        }
        let had: Vec<String> = ours.and_then(|o| o.get("subscribed_fields")).and_then(Value::as_array).map(|f| f.iter().map(madops_base::z::value_string).collect()).unwrap_or_default();
        if had.iter().any(|f| f == "leadgen") {
            return Ok(true);
        }
        let mut fields = had;
        fields.push("leadgen".into());
        self.post(&path, token, vec![("subscribed_fields".into(), fields.join(","))], "subscribing the Page to lead ads", More::default()).await?;
        Ok(true)
    }

    async fn subscribe_pages(&self, extra: &Map<String, Value>) -> Result<(), Fail> {
        if !extra.get("scope").and_then(Value::as_str).is_some_and(|s| s.split(',').any(|x| x == "leads_retrieval")) {
            return Ok(());
        }
        for (key, token) in extra {
            if !key.starts_with("page:") {
                continue;
            }
            let page = id_of(&key[5..])?;
            let token = token.as_str().unwrap_or("").to_owned();
            if let Err(error) = self.subscribe(&page, &token, true).await {
                self.report(&error);
            }
        }
        Ok(())
    }
}

fn is_own(tokens: &Tokens) -> bool {
    tokens.extra("kind") == Some(OWN)
}

fn has_scope(scopes: &str, scope: &str) -> bool {
    scopes.split(',').any(|s| s == scope)
}

fn page_in(p: &Map<String, Value>) -> Option<PageAccess> {
    let id = p.get("id").and_then(|v| str(v))?;
    let token = p.get("access_token").and_then(|v| str(v))?;
    Some(PageAccess { id: id.to_owned(), name: p.get("name").and_then(|v| str(v)).unwrap_or(id).to_owned(), token: token.to_owned() })
}

fn pages_in(tokens: &Tokens) -> Vec<PageAccess> {
    tokens
        .extra
        .iter()
        .flatten()
        .filter_map(|(key, token)| {
            let id = key.strip_prefix("page:")?;
            Some(PageAccess { id: id.to_owned(), name: tokens.extra(&format!("called:{id}")).unwrap_or(id).to_owned(), token: token.as_str()?.to_owned() })
        })
        .collect()
}

fn page_token_of(tokens: &Tokens, page: &str) -> Option<String> {
    tokens.extra(&format!("page:{page}")).map(str::to_owned)
}

fn first_page(tokens: &Tokens) -> Option<String> {
    tokens.extra.as_ref()?.keys().find(|k| k.starts_with("page:")).map(|k| k["page:".len()..].to_owned())
}

fn creative_body(creative: &Value, cta: &str, form_ref: Option<&str>, page: &str, instagram: Option<&str>, options: bool, keep: &Kept) -> Vec<(String, String)> {
    let link = str(&creative["link"]).map(str::to_owned).or_else(|| keep.link.clone()).unwrap_or_default();
    let image: Vec<(String, String)> = match str(&creative["mediaUrl"]) {
        Some(picture) => vec![("picture".to_owned(), picture.to_owned())],
        None => keep.image.clone(),
    };
    let mut who = Map::new();
    who.insert("page_id".into(), json!(page));
    if let Some(instagram) = instagram {
        who.insert("instagram_user_id".into(), json!(instagram));
    }
    let words = words_of(creative);
    if options {
        let hash = image.iter().find(|(k, _)| k == "image_hash").map(|(_, v)| v.clone());
        let url = image.iter().find(|(k, _)| k == "picture").map(|(_, v)| v.clone());
        let mut feed = Map::new();
        if let Some(hash) = hash {
            feed.insert("images".into(), json!([{ "hash": hash }]));
        } else if let Some(url) = url {
            feed.insert("images".into(), json!([{ "url": url }]));
        }
        feed.insert("titles".into(), Value::Array(words.headlines.iter().map(|t| json!({ "text": cut(t, MAX_HEADLINE) })).collect()));
        feed.insert("bodies".into(), Value::Array(words.texts.iter().map(|t| json!({ "text": cut(t, MAX_TEXT) })).collect()));
        if !words.descriptions.is_empty() {
            feed.insert("descriptions".into(), Value::Array(words.descriptions.iter().map(|t| json!({ "text": cut(t, 255) })).collect()));
        }
        feed.insert("ad_formats".into(), json!(["SINGLE_IMAGE"]));
        feed.insert("link_urls".into(), json!([{ "website_url": link }]));
        feed.insert("call_to_action_types".into(), json!([cta]));
        return vec![("object_story_spec".into(), stringify(&Value::Object(who))), ("asset_feed_spec".into(), stringify(&Value::Object(feed)))];
    }
    let button = |to: &str| json!({ "type": cta, "value": match form_ref { None => json!({ "link": to }), Some(f) => json!({ "lead_gen_form_id": f }) } });
    let cards = cards_of(creative);
    let text = cut(creative["text"].as_str().unwrap_or(""), MAX_TEXT);
    let mut data = Map::new();
    if !cards.is_empty() {
        data.insert("message".into(), json!(text));
        data.insert("link".into(), json!(if form_ref.is_none() { link.clone() } else { LEAD_LINK.to_owned() }));
        let attachments: Vec<Value> = cards
            .iter()
            .enumerate()
            .map(|(i, card)| {
                let kept = keep.cards.get(i).filter(|l| !l.is_empty());
                let to = str(&card["link"]).map(str::to_owned).or_else(|| kept.cloned()).unwrap_or_else(|| link.clone());
                let description = card.get("description").and_then(Value::as_str).map(crate::objects::js_trim).unwrap_or_default();
                let mut out = Map::new();
                out.insert("link".into(), json!(if form_ref.is_none() { to.clone() } else { LEAD_LINK.to_owned() }));
                out.insert("name".into(), json!(cut(card["headline"].as_str().unwrap_or(""), MAX_HEADLINE)));
                if !description.is_empty() {
                    out.insert("description".into(), json!(cut(&description, 255)));
                }
                if str(&card["mediaUrl"]).is_some() {
                    out.insert("picture".into(), card["mediaUrl"].clone());
                }
                out.insert("call_to_action".into(), button(&to));
                Value::Object(out)
            })
            .collect();
        data.insert("child_attachments".into(), Value::Array(attachments));
    } else {
        data.insert("message".into(), json!(text));
        data.insert("link".into(), json!(if form_ref.is_none() { link.clone() } else { LEAD_LINK.to_owned() }));
        data.insert("name".into(), json!(cut(creative["headline"].as_str().unwrap_or(""), MAX_HEADLINE)));
        for (k, v) in &image {
            data.insert(k.clone(), json!(v));
        }
        data.insert("call_to_action".into(), button(&link));
        if let Some(first) = words.descriptions.first() {
            data.insert("description".into(), json!(cut(first, 255)));
        }
    }
    who.insert("link_data".into(), Value::Object(data));
    vec![("object_story_spec".into(), stringify(&Value::Object(who)))]
}

fn end_of(ends_at: Option<&str>) -> String {
    match ends_at {
        None => "0".into(),
        Some(at) => madops_base::js::date_parse(at).map_or_else(|| "NaN".into(), |ms| ms.div_euclid(1000).to_string()),
    }
}

fn arg(args: &[Value], at: usize) -> Value {
    args.get(at).cloned().unwrap_or(Value::Null)
}

fn arg_str(args: &[Value], at: usize) -> String {
    args.get(at).and_then(Value::as_str).unwrap_or("").to_owned()
}

fn level_name(args: &[Value], at: usize) -> String {
    args.get(at).and_then(Value::as_str).unwrap_or("ad").to_owned()
}

fn what_of(level: &str) -> &'static str {
    match level {
        "campaign" => "the Ad campaign",
        "ad-set" => "the Ad set",
        _ => "the ad",
    }
}

fn grant_place_of(place: &Value) -> GrantPlace {
    GrantPlace { account_id: place["accountId"].as_str().unwrap_or("").to_owned(), sub_account_id: place["subAccountId"].as_str().unwrap_or("").to_owned() }
}

fn first_creative(creatives: &Value) -> Option<Value> {
    creatives.get("feed").filter(|c| !c.is_null()).cloned().or_else(|| creatives.as_object().and_then(|m| m.values().next().cloned()))
}

impl Inner {
    fn authorize(&self, place: &Value, origin: Option<&str>) -> Result<String, Fail> {
        let own = place["access"].as_str() == Some(OWN);
        let place: SignInPlace = serde_json::from_value(place.clone()).map_err(|error| plain(format!("The sign-in place is not valid: {error}")))?;
        if own && place.user_id.is_none() {
            return refuse("A person's own Facebook access is connected by that person, signed in here.");
        }
        let state = self.sign_in.state(&place, NAME, origin, own.then_some(OWN));
        let mut query = pairs(&[
            ("client_id", self.app.credentials.client_id.clone()),
            ("redirect_uri", self.sign_in.redirect_uri(NAME)),
            ("response_type", "code".into()),
            ("state", state),
        ]);
        match self.app.config_id.as_deref().filter(|c| !c.is_empty() && !own) {
            Some(config) => query.push(("config_id".into(), config.to_owned())),
            None => query.push(("scope".into(), SCOPES.join(","))),
        }
        if own {
            query.push(("auth_type".into(), "rerequest".into()));
        }
        Ok(format!("https://www.facebook.com/{}/dialog/oauth?{}", self.version, search_string(&query)))
    }

    fn own_state(&self, state: &str) -> bool {
        self.sign_in.read(state).and_then(|s| s.object).as_deref() == Some(OWN)
    }

    fn check_state(&self, state: &str, place: &Value) -> bool {
        let Ok(mut place) = serde_json::from_value::<SignInPlace>(place.clone()) else { return false };
        let own = self.own_state(state);
        if !own {
            place.user_id = None;
        }
        (!own || place.user_id.is_some()) && self.sign_in.check(state, &place, NAME, own.then_some(OWN))
    }

    async fn connect(&self, code: &str, context: &Value, account_id: Option<&str>) -> Value {
        if !madops_base::js::truthy(context) {
            return ok_false(format!("Connect {LABEL} through its sign-in link."));
        }
        let own = context["state"].as_str().is_some_and(|state| self.own_state(state));
        answered(if own { self.connect_own(code, context, account_id).await } else { self.connect_signed(code, context, account_id).await })
    }

    async fn connect_own(&self, code: &str, context: &Value, account_id: Option<&str>) -> Result<Value, Fail> {
        let creds = &self.app.credentials;
        let place = &context["place"];
        let Some(starter) = place["userId"].as_str() else { return Ok(ok_false(PICK_GONE)) };
        let ours = || vec![("client_id".to_owned(), creds.client_id.clone()), ("client_secret".to_owned(), creds.client_secret.clone())];
        let mut asked = ours();
        asked.extend(pairs(&[("redirect_uri", self.sign_in.redirect_uri(NAME)), ("code", code.to_owned())]));
        let first = self.bare("/oauth/access_token", asked, "the sign-in").await?;
        let Some(short) = first.get("access_token").and_then(|v| str(v)).map(str::to_owned) else { return Ok(ok_false(format!("{LABEL} handed back no token."))) };
        let read = self.token_read(&short).await?;
        if read.as_ref().is_some_and(|r| r.system_user) || self.client_business_of(&short).await?.is_some() {
            return Ok(not_shared("Facebook handed back a business portfolio's key, not your own access. Start again and use a business portfolio instead."));
        }
        let mut asked = ours();
        asked.extend(pairs(&[("grant_type", "fb_exchange_token".into()), ("fb_exchange_token", short.clone())]));
        let long = self.bare("/oauth/access_token", asked, "the long-lived sign-in").await?;
        let Some(user) = long.get("access_token").and_then(|v| str(v)).map(str::to_owned) else { return Ok(ok_false(format!("{LABEL} handed back no long-lived token."))) };
        let expires_at = long.get("expires_in").and_then(num).map(|s| self.now() + (s * 1000.0) as i64);
        let me = self.get("/me", &user, pairs(&[("fields", "id".into())]), "reading who signed in", More::default()).await?;
        let Some(subject) = me.get("id").and_then(|v| str(v)).map(str::to_owned) else { return Ok(ok_false(format!("{LABEL} did not say who signed in."))) };
        let app = fingerprint(&creds.client_id);
        let (keeper, person, of, on_error) = (self.keeper.clone(), subject.clone(), app.clone(), self.on_error.clone());
        tokio::spawn(async move {
            if let Err(error) = keeper.read_others_now(&person, &of).await
                && let Some(on_error) = on_error
            {
                on_error(&error);
            }
        });
        let granted = self
            .all("/me/permissions", &user, Vec::new(), "reading what the sign-in granted", Reading { complete: Some(false), ..Reading::default() })
            .await?
            .into_iter()
            .filter(|p| p.get("status").and_then(Value::as_str) == Some("granted"))
            .filter_map(|p| p.get("permission").and_then(|v| str(v)).map(str::to_owned))
            .collect::<Vec<_>>()
            .join(",");
        if !has_scope(&granted, "ads_management") && !has_scope(&granted, "ads_read") {
            return Ok(ok_false("The sign-in did not allow managing ads. Sign in again and allow everything Facebook asks for."));
        }
        let (mut accounts, pages, refused) = self.reach_of(&user, &granted).await?;
        if accounts.is_empty() && let Some(reason) = &refused {
            return Ok(not_listed(reason));
        }
        if accounts.is_empty() {
            return Ok(not_shared("Facebook shared no ad account. Ask your client to share it with you, then sign in again, or connect through a business portfolio."));
        }
        if let Some(id) = account_id {
            accounts.retain(|a| a.ref_ == format!("act_{id}"));
            if accounts.is_empty() {
                return Ok(not_shared("Facebook did not grant access to the requested ad account. Check the account ID and sign in again."));
            }
        }
        if pages.is_empty() {
            return Ok(not_shared("Facebook shared no Page you can advertise for. Sign in again and tick the Page, ask your client to share it, or connect through a business portfolio."));
        }
        let until = self.now() + PICK_MS;
        let leads = has_scope(&granted, "leads_retrieval");
        let mut extra = Map::new();
        for (key, value) in [("kind", OWN.to_owned()), ("scope", granted), ("user", starter.to_owned()), ("until", until.to_string())] {
            extra.insert(key.into(), json!(value));
        }
        if let Some(at) = read.and_then(|r| r.data_ends) {
            extra.insert("dataEnds".into(), json!(at.to_string()));
        }
        let at = grant_place_of(place);
        self.keeper.drop_older(&at, META_OWN_PENDING, PICK_MS).await?;
        let pending = self
            .keeper
            .keep(&at, KeepInput { network: META_OWN_PENDING.into(), subject, refs: vec!["pending".into()], tokens: Tokens { access: user, refresh: None, expires_at, refresh_expires_at: None, extra: Some(extra) }, app })
            .await?;
        let accounts: Vec<Value> = accounts.iter().map(|a| json!({ "ref": a.ref_, "name": a.name })).collect();
        let pages: Vec<Value> = pages.iter().map(|p| json!({ "ref": p.id, "name": p.name })).collect();
        Ok(json!({ "ok": true, "pending": pending, "until": until, "accounts": accounts, "pages": pages, "leads": leads }))
    }

    async fn choose(&self, pending: &str, place: &Value, account_ref: &str, page_refs: &[String]) -> Result<Value, Fail> {
        let Some((grant, tokens)) = self.keeper.waiting(pending, META_OWN_PENDING).await? else { return Ok(ok_false(PICK_GONE)) };
        let in_time = tokens.extra("until").and_then(|at| at.parse::<i64>().ok()).is_some_and(|at| at > self.now());
        if grant.place != grant_place_of(place) || place["userId"].as_str().is_none_or(|u| tokens.extra("user") != Some(u)) || !in_time {
            return Ok(ok_false(PICK_GONE));
        }
        let Some(owner) = self.keeper.hold(&grant).await? else { return Ok(ok_false("This sign-in is being connected already.")) };
        let answer = self.choose_held(&grant, &tokens, account_ref, page_refs).await;
        let done = if answer.as_ref().is_ok_and(|a| a["ok"] == true) { self.keeper.drop_one(&grant).await } else { self.keeper.let_go(&grant, &owner).await };
        if let Err(error) = done {
            self.report(&error.into());
        }
        answer
    }

    async fn choose_held(&self, waiting: &Grant, tokens: &Tokens, account_ref: &str, page_refs: &[String]) -> Result<Value, Fail> {
        let user = tokens.access.clone();
        let granted = tokens.extra("scope").unwrap_or("").to_owned();
        let (accounts, pages, _) = self.reach_of(&user, &granted).await?;
        let account = accounts.into_iter().find(|a| a.ref_ == account_ref);
        let wanted: BTreeSet<&String> = page_refs.iter().collect();
        let pages: Vec<PageAccess> = pages.into_iter().filter(|p| wanted.contains(&p.id)).collect();
        let Some(account) = account.filter(|_| !pages.is_empty() && pages.len() == wanted.len()) else {
            return Ok(ok_false("Choose among the ad accounts and Pages the sign-in listed."));
        };
        let making = has_scope(&granted, "ads_management");
        let tasks = if making { self.tasks_on(&user, &account.ref_).await? } else { None };
        let advertises = tasks.map(|t| t.iter().any(|x| x == "ADVERTISE" || x == "MANAGE"));
        let mut rights: Vec<&str> = match (making, advertises) {
            (false, _) | (_, Some(false)) => Vec::new(),
            (true, Some(true)) => vec!["ads"],
            (true, None) => vec!["ads-unverified"],
        };
        rights.push("ads-read");
        let row_rights = rights.clone();
        if has_scope(&granted, "leads_retrieval") {
            for page in &pages {
                if let Some(reason) = self.leads_barred(page, &waiting.subject).await? {
                    return Ok(ok_false(reason));
                }
            }
            for (i, page) in pages.iter().enumerate() {
                if let Err(error) = self.subscribe(&page.id, &page.token, true).await {
                    self.leave_all(waiting, &pages[..i]).await;
                    return Err(error);
                }
            }
            rights.push("leads");
        }
        let refs = vec![account.ref_.clone()];
        let before = self.keeper.meta_held(&waiting.place, &refs).await?;
        let mut extra = tokens.extra.clone().unwrap_or_default();
        extra.retain(|key, _| key != "user" && key != "until");
        for page in &pages {
            extra.insert(format!("page:{}", page.id), json!(page.token));
            extra.insert(format!("called:{}", page.id), json!(page.name));
        }
        let token = self
            .keeper
            .keep(&waiting.place, KeepInput { network: META_OWN.into(), subject: waiting.subject.clone(), refs, tokens: Tokens { extra: Some(extra), ..tokens.clone() }, app: waiting.app.clone() })
            .await?;
        self.leave_dropped(&token, &before, &pages).await?;
        let shown: Vec<Value> = pages.iter().map(|p| json!({ "ref": p.id, "name": p.name })).collect();
        let accounts = json!([{ "ref": account.ref_, "name": account.name, "currency": account.currency, "timeZone": account.time_zone, "rights": row_rights }]);
        Ok(json!({ "ok": true, "accounts": accounts, "pages": shown, "token": token, "rights": rights }))
    }

    async fn leave_dropped(&self, token: &str, before: &[Tokens], pages: &[PageAccess]) -> Result<(), Fail> {
        let Some(own) = self.keeper.grant(token).await? else { return Ok(()) };
        for old in before {
            let gone: Vec<PageAccess> = pages_in(old).into_iter().filter(|p| !pages.iter().any(|n| n.id == p.id)).collect();
            self.leave_all(&own, &gone).await;
        }
        Ok(())
    }

    async fn leave_all(&self, own: &Grant, pages: &[PageAccess]) {
        for page in pages {
            if let Err(error) = self.leave_page(own, &page.id, &page.token).await {
                self.report(&error);
            }
        }
    }

    async fn leads_barred(&self, page: &PageAccess, person: &str) -> Result<Option<String>, Fail> {
        let field = format!("has_lead_access.app_id({}).user_id({})", self.app.credentials.client_id, id_of(person)?);
        let read = match self.get(&format!("/{}", id_of(&page.id)?), &page.token, vec![("fields".into(), field)], "reading who may take the Page's leads", More::default()).await {
            Err(error) if refusal_kind(&error, &[TroubleKind::Refused, TroubleKind::Gone, TroubleKind::Revoked]) => return Ok(None),
            other => other?,
        };
        let access = obj(read.get("has_lead_access").unwrap_or(&Value::Null));
        if access.get("enabled_lead_access_manager") != Some(&json!(true)) || access.get("can_access_lead") != Some(&json!(false)) {
            return Ok(None);
        }
        let said: Vec<&str> = ["failure_reason", "failure_resolution"].iter().filter_map(|k| access.get(*k).and_then(|v| str(v))).collect();
        Ok(Some(format!("Leads Access Manager at Meta keeps the leads of the Page \"{}\" from us. Ask the Page's owner to allow it there. {}", page.name, said.join(" ")).trim_end().to_owned()))
    }

    async fn check(&self, token: &str) -> Result<Value, Fail> {
        let tokens = self.tokens_of(token).await?;
        if !is_own(&tokens) {
            return Ok(json!({ "own": false }));
        }
        let mut lost = Vec::new();
        let mut unsure = false;
        if has_scope(tokens.extra("scope").unwrap_or(""), "leads_retrieval") {
            let person = self.keeper.grant(token).await?.map(|g| g.subject).unwrap_or_default();
            for page in pages_in(&tokens) {
                let found = match self.subscribe(&page.id, &page.token, false).await {
                    Ok(true) => self.leads_barred(&page, &person).await,
                    Ok(false) => Ok(Some(format!("Our app was taken off the Page \"{}\" at Meta, so its leads no longer arrive.", page.name))),
                    Err(error) => Err(error),
                };
                match found {
                    Ok(reason) => lost.extend(reason),
                    Err(error) if role_lost(&error) => lost.push(page_lost(&page.name)),
                    Err(error) if refusal_kind(&error, &[TroubleKind::Refused, TroubleKind::Gone, TroubleKind::Revoked]) => {
                        lost.push(format!("Leads from the Page \"{}\" no longer arrive: {}", page.name, TRACE.replace(&error.message(), "")));
                    }
                    Err(error) => {
                        unsure = true;
                        self.report(&error);
                    }
                }
            }
        }
        Ok(json!({ "own": true, "unsure": unsure, "endsAt": tokens.expires_at, "lost": if lost.is_empty() { Value::Null } else { json!(lost.join(" ")) } }))
    }

    async fn connect_signed(&self, code: &str, context: &Value, account_id: Option<&str>) -> Result<Value, Fail> {
        let creds = &self.app.credentials;
        let exchanged = self
            .bare(
                "/oauth/access_token",
                pairs(&[("client_id", creds.client_id.clone()), ("client_secret", creds.client_secret.clone()), ("redirect_uri", self.sign_in.redirect_uri(NAME)), ("code", code.to_owned())]),
                "the sign-in",
            )
            .await?;
        let Some(short) = exchanged.get("access_token").and_then(|v| str(v)).map(str::to_owned) else { return Ok(ok_false(format!("{LABEL} handed back no token."))) };
        let read = self.token_read(&short).await?;
        let business = if read.as_ref().is_some_and(|r| r.system_user) { None } else { self.client_business_of(&short).await? };
        let system_user = read.as_ref().is_some_and(|r| r.system_user) || business.is_some();
        if !system_user && self.app.config_id.is_some() {
            return Ok(ok_false("Facebook handed back a person's own access, not a business portfolio's. Go back and sign in with Meta."));
        }
        let user: String;
        let expires_at: Option<i64>;
        let mut granted: Vec<String>;
        let permissions = |list: Vec<Map<String, Value>>, loose: bool| -> Vec<String> {
            list.into_iter()
                .filter(|p| if loose { p.get("status").is_none() || p.get("status").and_then(Value::as_str) == Some("granted") } else { p.get("status").and_then(Value::as_str) == Some("granted") })
                .map(|p| p.get("permission").and_then(|v| str(v)).unwrap_or("").to_owned())
                .collect()
        };
        if system_user {
            user = short.clone();
            expires_at = read.as_ref().and_then(|r| r.expires_at);
            granted = read.as_ref().map(|r| r.scopes.clone()).unwrap_or_default();
            if granted.is_empty() {
                granted = permissions(self.all("/me/permissions", &user, Vec::new(), "reading what the sign-in granted", Reading { complete: Some(false), ..Reading::default() }).await?, true);
            }
        } else {
            let long = self
                .bare(
                    "/oauth/access_token",
                    pairs(&[("grant_type", "fb_exchange_token".into()), ("client_id", creds.client_id.clone()), ("client_secret", creds.client_secret.clone()), ("fb_exchange_token", short.clone())]),
                    "the long-lived sign-in",
                )
                .await?;
            let Some(exchanged_long) = long.get("access_token").and_then(|v| str(v)).map(str::to_owned) else { return Ok(ok_false(format!("{LABEL} handed back no long-lived token."))) };
            user = exchanged_long;
            expires_at = long.get("expires_in").and_then(num).map(|s| self.now() + (s * 1000.0) as i64);
            granted = permissions(self.all("/me/permissions", &user, Vec::new(), "reading what the sign-in granted", Reading { complete: Some(false), ..Reading::default() }).await?, false);
        }
        let lists_making = granted.iter().any(|g| g == "ads_management");
        let lists_reading = granted.iter().any(|g| g == "ads_read");
        let mut probe_note = String::new();
        let mut reached = false;
        if system_user && !lists_making && !lists_reading {
            let probe: Result<bool, Fail> = async {
                Ok(match account_id {
                    Some(id) => self.get(&format!("/act_{id}"), &user, pairs(&[("fields", "id,account_status".into())]), "reading the ad account", More::default()).await?.contains_key("id"),
                    None => !self.ad_accounts_of(&user).await?.0.is_empty(),
                })
            }
            .await;
            match probe {
                Ok(found) => {
                    reached = found;
                    if reached {
                        granted.push("ads_read".into());
                    } else {
                        probe_note = " It lists no ad account.".into();
                    }
                }
                Err(error) if refusal_kind(&error, &[TroubleKind::Refused, TroubleKind::Gone]) => probe_note = format!(" Reading the ad account with it: {}", error.message()),
                Err(error) => return Err(error),
            }
        }
        let me = self.get("/me", &user, pairs(&[("fields", "id".into())]), "reading who signed in", More::default()).await?;
        let Some(subject) = me.get("id").and_then(|v| str(v)).map(str::to_owned) else { return Ok(ok_false(format!("{LABEL} did not say who signed in."))) };
        let mut pages = if granted.iter().any(|g| g == "pages_show_list") { self.pages_of(&user).await? } else { Vec::new() };
        if !lists_making && !lists_reading && !reached {
            let shown: Vec<&str> = granted.iter().map(String::as_str).filter(|g| !g.is_empty()).collect();
            let whose = if system_user {
                "the business's own key".to_owned()
            } else {
                match &read {
                    None => "a key Meta would not describe".to_owned(),
                    Some(r) => format!("a {}'s key", if r.kind.is_empty() { "person".to_owned() } else { r.kind.to_lowercase() }),
                }
            };
            return Ok(ok_false(format!(
                "the sign-in did not grant the right to manage ads (ads_management): Meta granted {}, to {whose}. Sign in again and allow managing ads.{probe_note}",
                if shown.is_empty() { "nothing".to_owned() } else { shown.join(", ") }
            )));
        }
        let (mut shared, refused) = self.ad_accounts_of(&user).await?;
        if system_user
            && let Some(id) = account_id
            && !shared.iter().any(|a| a.ref_ == format!("act_{id}"))
        {
            let named = self.ad_account_read(&user, id).await?;
            if let Some(named) = &named {
                shared.push(named.clone());
            }
            if pages.is_empty()
                && let Some(named) = &named
                && granted.iter().any(|g| g == "pages_manage_ads")
            {
                pages.extend(self.ad_pages_of(&user, &named.ref_).await?);
            }
        }
        let chosen: Vec<AdAccount> = match account_id {
            None => shared,
            Some(id) => shared.into_iter().filter(|a| a.ref_ == format!("act_{id}")).collect(),
        };
        if account_id.is_some() && chosen.is_empty() {
            return Ok(ok_false("Facebook did not grant access to the requested ad account. Check the account ID and sign in again."));
        }
        if chosen.is_empty() && let Some(reason) = &refused {
            return Ok(not_listed(reason));
        }
        if chosen.is_empty() {
            return Ok(ok_false("The sign-in shared no ad account. Sign in again and choose the ad accounts to connect."));
        }
        let mut accounts: Vec<(AdAccount, Vec<String>)> = Vec::new();
        for a in chosen {
            let tasks = if lists_reading && !lists_making { None } else { self.tasks_on(&user, &a.ref_).await? };
            let advertises = tasks.as_ref().map(|t| t.iter().any(|x| x == "ADVERTISE" || x == "MANAGE"));
            let making: Vec<String> = if (lists_reading && !lists_making) || advertises == Some(false) {
                Vec::new()
            } else if lists_making && advertises == Some(true) {
                vec!["ads".into()]
            } else {
                vec!["ads-unverified".into()]
            };
            let mut rights = making;
            rights.push("ads-read".into());
            accounts.push((a, rights));
        }
        let mut rights: Vec<String> = Vec::new();
        if accounts.iter().any(|(_, r)| r.iter().any(|x| x == "ads")) {
            rights.push("ads".into());
        } else if accounts.iter().any(|(_, r)| r.iter().any(|x| x == "ads-unverified")) {
            rights.push("ads-unverified".into());
        }
        rights.push("ads-read".into());
        if granted.iter().any(|g| g == "leads_retrieval") {
            rights.push("leads".into());
        }
        let mut extra = Map::new();
        extra.insert("scope".into(), json!(granted.join(",")));
        if system_user {
            extra.insert("kind".into(), json!(SYSTEM_USER));
        }
        for p in &pages {
            if !p.token.is_empty() {
                extra.insert(format!("page:{}", p.id), json!(p.token));
            }
        }
        self.subscribe_pages(&extra).await?;
        let shown: Vec<Value> = pages.iter().map(|p| json!({ "ref": p.id, "name": p.name })).collect();
        let place = &context["place"];
        let grant_place = grant_place_of(place);
        let refs: Vec<String> = accounts.iter().map(|(a, _)| a.ref_.clone()).collect();
        let replaced: Vec<Tokens> = self.keeper.meta_held(&grant_place, &refs).await?.into_iter().filter(is_own).collect();
        let token = self
            .keeper
            .keep(
                &grant_place,
                KeepInput {
                    network: NAME.into(),
                    subject,
                    refs,
                    tokens: Tokens { access: user, refresh: None, expires_at, refresh_expires_at: None, extra: Some(extra) },
                    app: fingerprint(&creds.client_id),
                },
            )
            .await?;
        self.leave_dropped(&token, &replaced, &pages).await?;
        let accounts: Vec<Value> = accounts.into_iter().map(|(a, rights)| json!({ "ref": a.ref_, "name": a.name, "currency": a.currency, "timeZone": a.time_zone, "rights": rights })).collect();
        Ok(json!({ "ok": true, "accounts": accounts, "pages": shown, "token": token, "rights": rights }))
    }

    async fn leave_page(&self, own: &Grant, page: &str, token: &str) -> Result<(), Fail> {
        let page = id_of(page)?;
        let mut channels = Vec::new();
        if self.app.shared_messaging_app {
            let read = self.get(&format!("/{page}"), token, vec![("fields".into(), "instagram_business_account".into())], "reading the Page", More::default()).await?;
            channels.extend(read.get("instagram_business_account").and_then(|i| i.get("id")).and_then(|v| str(v)).map(str::to_owned));
            channels.push(page.clone());
        }
        if self.keeper.page_used(own, &page, &channels).await? {
            return Ok(());
        }
        let app = format!("{}|{}", self.app.credentials.client_id, self.app.credentials.client_secret);
        self.delete(&format!("/{page}/subscribed_apps"), &app, Some(15_000), "taking the app off the Page").await?;
        Ok(())
    }

    async fn leave_pages(&self, token: &str) -> Result<(), Fail> {
        let Some(own) = self.keeper.grant(token).await? else { return Ok(()) };
        let tokens = self.tokens_of(token).await?;
        for (key, token) in tokens.extra.iter().flatten() {
            if let (Some(page), Some(token)) = (key.strip_prefix("page:"), token.as_str())
                && let Err(error) = self.leave_page(&own, page, token).await
            {
                self.report(&error);
            }
        }
        Ok(())
    }

    async fn revoke(&self, token: &str) -> Result<(), Fail> {
        if let Err(error) = self.leave_pages(token).await {
            self.report(&error);
        }
        self.give_back(token).await
    }

    async fn give_back(&self, token: &str) -> Result<(), Fail> {
        self.keeper
            .release(token, |tokens: Tokens| async move {
                let system = tokens.extra("kind") == Some(SYSTEM_USER);
                for permission in ADS_ONLY {
                    let gone = self.delete(&format!("/me/permissions/{permission}"), &tokens.access, Some(15_000), "giving back the sign-in").await;
                    let Err(error) = gone else { continue };
                    let kind = error.trouble_kind();
                    if system {
                        if !matches!(kind, Some(TroubleKind::Revoked | TroubleKind::Refused | TroubleKind::Gone)) {
                            return Err(fail_call(error));
                        }
                        if kind == Some(TroubleKind::Revoked) {
                            return Ok(());
                        }
                    } else {
                        if kind != Some(TroubleKind::Revoked) {
                            return Err(fail_call(error));
                        }
                        return Ok(());
                    }
                }
                Ok(())
            })
            .await?;
        Ok(())
    }

    async fn publish(&self, token: &str, account_ref: &str, spec: &Value) -> Value {
        let mut made = Map::new();
        match self.publish_here(token, account_ref, spec, &mut made).await {
            Ok(answer) => answer,
            Err(error) => {
                let mut out = match &error {
                    Fail::Maybe { step, message } => json!({ "ok": false, "reason": message, "unsure": step }),
                    _ => error.refusal(),
                };
                if !made.is_empty() {
                    out["made"] = Value::Object(made);
                }
                out
            }
        }
    }

    async fn publish_here(&self, token: &str, account_ref: &str, spec: &Value, made: &mut Map<String, Value>) -> Result<Value, Fail> {
        let tokens = self.tokens_of(token).await?;
        let user = self.user_in(&tokens)?;
        let act = act_of(account_ref)?;
        let objective = spec["objective"].as_str().unwrap_or("");
        let Some(&(_, meant_objective, meant_goal)) = OBJECTIVES.iter().find(|o| o.0 == objective) else {
            return Ok(ok_false(format!("{LABEL} takes the objectives {}.", OBJECTIVES.iter().map(|o| o.0).collect::<Vec<_>>().join(", "))));
        };
        let lead = objective == "leads";
        let location = spec.get("conversionLocation").and_then(Value::as_str);
        if location == Some("instant-form") && !lead {
            return Ok(ok_false(format!("At {LABEL} an instant form goes only with the leads objective.")));
        }
        if location == Some("website") && lead {
            return Ok(ok_false(format!("A {LABEL} lead ad to a website needs the dataset (pixel) its leads are counted by, which is not sent with the ad here: send people to the instant form, or use the traffic objective for the website.")));
        }
        if location == Some("website") && objective != "traffic" {
            return Ok(ok_false(format!("At {LABEL} the website conversion location goes with the traffic objective here.")));
        }
        if location.is_some_and(|l| l != "website" && l != "instant-form") {
            return Ok(ok_false(format!("{LABEL} takes the conversion locations website, instant-form.")));
        }
        let Some(creative) = first_creative(&spec["creatives"]) else { return Ok(ok_false(format!("The ad needs a creative for {LABEL}."))) };
        let link = creative.get("link").and_then(Value::as_str).unwrap_or("").to_owned();
        if link.is_empty() {
            return Ok(ok_false(format!("The ad needs a link: where {LABEL} sends people.")));
        }
        let cta = creative.get("callToAction").and_then(Value::as_str).map_or_else(|| if lead { "SIGN_UP".to_owned() } else { "LEARN_MORE".to_owned() }, str::to_owned);
        if !CALLS_TO_ACTION.contains(&cta.as_str()) {
            return Ok(ok_false(format!("{LABEL} takes the calls to action {}.", CALLS_TO_ACTION.join(", "))));
        }
        if lead && !LEAD_CALLS.contains(&cta.as_str()) {
            return Ok(ok_false(format!("A lead ad at {LABEL} takes the calls to action {}.", LEAD_CALLS.join(", "))));
        }
        let given_form = spec.get("leadFormRef").and_then(Value::as_str).map(str::to_owned);
        let form: Option<Value> = if given_form.is_none() { spec.get("leadForm").map_or(Some(Value::Null), |f| (!f.is_null()).then(|| f.clone())) } else { None };
        let form_present = form.is_some();
        if lead && !form_present && given_form.is_none() {
            return Ok(ok_false(format!("The {objective} objective needs a lead form.")));
        }
        if !lead && (spec.get("leadForm") != Some(&Value::Null) || given_form.is_some()) {
            return Ok(ok_false(format!("At {LABEL} a lead form goes only with the leads objective.")));
        }
        if let Some(form) = &form
            && form["thankYou"]["callToAction"].as_str() == Some("call-business")
            && crate::objects::js_trim(form["thankYou"]["link"].as_str().unwrap_or("")).is_empty()
        {
            return Ok(ok_false("The lead form's thank-you screen calls the business: give the phone number to call."));
        }
        let Some(page) = spec.get("pageRef").and_then(Value::as_str).map(str::to_owned).or_else(|| first_page(&tokens)) else {
            return Ok(ok_false(format!("{LABEL} runs an ad as a Page, and the sign-in shared none. Sign in again and choose a Page.")));
        };
        if is_own(&tokens) && page_token_of(&tokens, &page).is_none() {
            return Ok(ok_false("That Page is not one connected here. Connect the ad account again and choose it."));
        }
        let page_token = if form_present { page_token_of(&tokens, &page) } else { None };
        if form_present && page_token.is_none() {
            return Ok(ok_false("The sign-in here does not cover the Page this ad runs as, which its lead form needs. Sign in again and choose that Page."));
        }
        let instagram = match spec.get("instagramRef").and_then(Value::as_str) {
            Some(r) => Some(id_of(r)?),
            None => None,
        };
        let mut special: Vec<String> = Vec::new();
        for c in strings(&spec["specialAdCategories"]) {
            let Some(found) = SPECIAL.iter().find(|s| s.0 == c) else {
                return refuse(format!("{LABEL} takes the special ad categories {}.", SPECIAL.iter().map(|s| s.0).collect::<Vec<_>>().join(", ")));
            };
            if !special.iter().any(|s| s == found.1) {
                special.push(found.1.to_owned());
            }
        }
        let countries = strings(&spec["targeting"]["countries"]);
        let ad_set_given = spec["adSet"]["ref"].as_str().map(str::to_owned);
        if ad_set_given.is_none() && countries.is_empty() {
            return Ok(ok_false(format!("An Ad set at {LABEL} needs at least one country.")));
        }
        let currency = spec["budget"]["currency"].as_str().unwrap_or("").to_owned();
        let minor = to_minor(spec["budget"]["amountMicros"].as_f64().unwrap_or(f64::NAN), &currency);
        if minor < 1.0 {
            return Ok(ok_false(format!("{LABEL} takes a budget of at least one unit of the currency.")));
        }
        if spec["budget"]["kind"].as_str() == Some("lifetime") && spec["endsAt"].is_null() && ad_set_given.is_none() {
            return Ok(ok_false(format!("A lifetime budget at {LABEL} needs an end date on the Ad set.")));
        }
        let budget_form = vec![((if spec["budget"]["kind"].as_str() == Some("daily") { "daily_budget" } else { "lifetime_budget" }).to_owned(), js_number(minor)), ("bid_strategy".to_owned(), "LOWEST_COST_WITHOUT_CAP".to_owned())];
        let mut campaign_ref = spec["campaign"]["ref"].as_str().map(str::to_owned);
        let mut dynamic: Option<bool> = None;
        if let Some(given) = &ad_set_given {
            let set = self.get(&format!("/{}", id_of(given)?), &user, pairs(&[("fields", "campaign_id,is_dynamic_creative".into())]), "reading the Ad set", More::default()).await?;
            if campaign_ref.is_none() {
                campaign_ref = set.get("campaign_id").and_then(|v| str(v)).map(str::to_owned);
            }
            dynamic = Some(set.get("is_dynamic_creative") == Some(&Value::Bool(true)));
        }
        check_shape(&creative, lead, dynamic)?;
        let options = dynamic.unwrap_or_else(|| has_options(&creative));
        let mut set_budget = false;
        if ad_set_given.is_none() {
            set_budget = match &campaign_ref {
                None => spec["budgetAt"].as_str() == Some("ad-set"),
                Some(c) => budget_of(&self.get(&format!("/{}", id_of(c)?), &user, pairs(&[("fields", "daily_budget,lifetime_budget".into())]), "reading the Ad campaign", More::default()).await?, &currency).is_null(),
            };
        }
        let targeting = if ad_set_given.is_none() { Some(targeting_for(spec, &special)?) } else { None };
        let campaign_ref = match campaign_ref {
            Some(c) => c,
            None => {
                let mut form = vec![
                    ("name".to_owned(), cut(spec["campaign"]["name"].as_str().unwrap_or(""), 400)),
                    ("objective".to_owned(), meant_objective.to_owned()),
                    ("status".to_owned(), self.status.to_owned()),
                    ("special_ad_categories".to_owned(), stringify(&json!(special))),
                ];
                if !special.is_empty() && !countries.is_empty() {
                    form.push(("special_ad_category_country".into(), stringify(&json!(unique(countries.iter().map(|c| c.to_uppercase()))))));
                }
                if set_budget {
                    form.push(("is_adset_budget_sharing_enabled".into(), (if spec["shareBudget"].as_bool() == Some(true) { "true" } else { "false" }).into()));
                } else {
                    form.extend(budget_form.clone());
                }
                let key = spec["campaign"]["key"].as_str().unwrap_or("").to_owned();
                form.push(("adlabels".into(), labels_of(&key)));
                let made_ref = self.create(&format!("{act}/campaigns"), &user, form, "campaign", &key, "making the Ad campaign", "campaign").await?;
                made.insert("campaignRef".into(), json!(made_ref));
                made_ref
            }
        };
        let ad_set_ref = match ad_set_given {
            Some(s) => s,
            None => {
                let starts = madops_base::js::date_parse(spec["startsAt"].as_str().unwrap_or(""));
                let mut form = vec![
                    ("name".to_owned(), cut(spec["adSet"]["name"].as_str().unwrap_or(""), 400)),
                    ("campaign_id".to_owned(), campaign_ref.clone()),
                    ("billing_event".to_owned(), "IMPRESSIONS".to_owned()),
                    ("optimization_goal".to_owned(), meant_goal.to_owned()),
                    ("status".to_owned(), self.status.to_owned()),
                    ("targeting".to_owned(), stringify(targeting.as_ref().unwrap_or(&Value::Null))),
                ];
                if let Some(starts) = starts
                    && starts > self.now() + 60_000
                {
                    form.push(("start_time".into(), starts.div_euclid(1000).to_string()));
                }
                if !spec["endsAt"].is_null() {
                    form.push(("end_time".into(), end_of(spec["endsAt"].as_str())));
                }
                if lead {
                    form.push(("promoted_object".into(), stringify(&json!({ "page_id": page }))));
                    form.push(("destination_type".into(), "ON_AD".into()));
                } else if location == Some("website") {
                    form.push(("destination_type".into(), "WEBSITE".into()));
                }
                if options {
                    form.push(("is_dynamic_creative".into(), "true".into()));
                }
                if set_budget {
                    form.extend(budget_form.clone());
                }
                let key = spec["adSet"]["key"].as_str().unwrap_or("").to_owned();
                form.push(("adlabels".into(), labels_of(&key)));
                let made_ref = self.create(&format!("{act}/adsets"), &user, form, "adset", &key, "making the Ad set", "ad-set").await?;
                made.insert("adSetRef".into(), json!(made_ref));
                made_ref
            }
        };
        let mut lead_form_ref: Option<String> = None;
        if let (Some(given), true) = (&given_form, lead) {
            let id = id_of(given)?;
            lock(&self.form_pages).insert(id.clone(), Some(page.clone()));
            lead_form_ref = Some(id);
        } else if let (Some(form), Some(page_token)) = (&form, &page_token) {
            lead_form_ref = Some(self.lead_form_of(&page, page_token, spec, form, &link).await?);
        }
        let key = spec["key"].as_str().unwrap_or("").to_owned();
        let named = creative_name(spec["name"].as_str().unwrap_or(""), &key);
        let mut creative_ref = spec.get("creativeRef").and_then(Value::as_str).map(str::to_owned);
        if creative_ref.is_none() && spec.get("creativeUnsure").and_then(Value::as_bool) == Some(true) {
            creative_ref = self.creative_named(&act, &user, &named).await?;
            if creative_ref.is_none() {
                let mut out = json!({ "ok": false, "reason": format!("{LABEL} may have made this ad's creative when an earlier answer was lost, and holds none named \"{named}\" yet."), "unsure": "creative" });
                if !made.is_empty() {
                    out["made"] = Value::Object(made.clone());
                }
                return Ok(out);
            }
        }
        let creative_ref = match creative_ref {
            Some(c) => c,
            None => {
                let mut form = vec![("name".to_owned(), named.clone())];
                form.extend(creative_body(&creative, &cta, lead_form_ref.as_deref(), &page, instagram.as_deref(), options, &Kept::default()));
                self.create(&format!("{act}/adcreatives"), &user, form, "creative", &key, "making the creative", "creative").await?
            }
        };
        made.insert("creativeRef".into(), json!(creative_ref));
        let ad_form = vec![
            ("name".to_owned(), cut(spec["name"].as_str().unwrap_or(""), 400)),
            ("adset_id".to_owned(), ad_set_ref.clone()),
            ("creative".to_owned(), stringify(&json!({ "creative_id": creative_ref }))),
            ("status".to_owned(), self.status.to_owned()),
            ("adlabels".to_owned(), labels_of(&key)),
        ];
        let ad_ref = self.create(&format!("{act}/ads"), &user, ad_form, "ad", &key, "making the ad", "ad").await?;
        let mut delivery: (&str, Option<String>) = (if self.app.create_paused { "paused" } else { "in-review" }, None);
        if let Ok(read) = self.get(&format!("/{ad_ref}"), &user, pairs(&[("fields", "status,effective_status,ad_review_feedback,issues_info".into())]), "reading the new ad", More::default()).await {
            delivery = delivery_of(&read);
        }
        Ok(json!({ "ok": true, "ref": ad_ref, "status": delivery.0, "reason": delivery.1, "leadFormRef": lead_form_ref, "campaignRef": campaign_ref, "adSetRef": ad_set_ref }))
    }

    async fn update(&self, token: &str, account_ref: &str, ref_: &str, change: &Value, level: &str) -> Result<Value, Fail> {
        let user = self.user_of(token).await?;
        let id = id_of(ref_)?;
        let has = |k: &str| change.get(k).is_some();
        if level == "campaign" {
            if has("endsAt") || has("creatives") {
                return Ok(ok_false(format!("At {LABEL} an Ad campaign takes a name and a budget; its end is its Ad sets' and its creatives its ads'.")));
            }
            if has("name") {
                self.post(&format!("/{id}"), &user, vec![("name".into(), cut(change["name"].as_str().unwrap_or(""), 400))], "renaming the Ad campaign", More::default()).await?;
            }
            if has("budget") {
                self.send_budget(&user, &id, None, &change["budget"]).await?;
            }
            return Ok(json!({ "ok": true }));
        }
        if level == "ad-set" {
            if has("creatives") {
                return Ok(ok_false(format!("At {LABEL} an Ad set's creatives are its ads'.")));
            }
            let mut form: Vec<(String, String)> = Vec::new();
            if has("budget") {
                let budget = &change["budget"];
                let currency = budget["currency"].as_str().unwrap_or("");
                let minor = to_minor(budget["amountMicros"].as_f64().unwrap_or(f64::NAN), currency);
                if minor < 1.0 {
                    return Ok(ok_false(format!("{LABEL} takes a budget of at least one unit of the currency.")));
                }
                let set = self.get(&format!("/{id}"), &user, pairs(&[("fields", "daily_budget,lifetime_budget".into())]), "reading the Ad set", More::default()).await?;
                if budget_of(&set, currency).is_null() {
                    return Ok(ok_false(format!("This Ad set's Ad campaign holds the budget at {LABEL}; change the Ad campaign's budget instead.")));
                }
                form.push(((if budget["kind"].as_str() == Some("daily") { "daily_budget" } else { "lifetime_budget" }).into(), js_number(minor)));
            }
            if has("name") {
                form.push(("name".into(), cut(change["name"].as_str().unwrap_or(""), 400)));
            }
            if has("endsAt") {
                form.push(("end_time".into(), end_of(change["endsAt"].as_str())));
            }
            if !form.is_empty() {
                self.post(&format!("/{id}"), &user, form, "changing the Ad set", More::default()).await?;
            }
            return Ok(json!({ "ok": true }));
        }
        let ad = self.get(&format!("/{id}"), &user, pairs(&[("fields", "adset_id,campaign_id,adset{is_dynamic_creative},creative{object_story_spec,asset_feed_spec}".into())]), "reading the ad", More::default()).await?;
        let mut form: Vec<(String, String)> = Vec::new();
        if has("name") {
            form.push(("name".into(), cut(change["name"].as_str().unwrap_or(""), 400)));
        }
        if has("creatives") {
            let Some(creative) = first_creative(&change["creatives"]) else { return Ok(ok_false(format!("The ad needs a creative for {LABEL}."))) };
            let was = obj(ad.get("creative").unwrap_or(&Value::Null));
            let old = obj(was.get("object_story_spec").unwrap_or(&Value::Null));
            let old_link = obj(old.get("link_data").unwrap_or(&Value::Null));
            let old_feed = obj(was.get("asset_feed_spec").unwrap_or(&Value::Null));
            let page = old.get("page_id").and_then(|v| str(v)).map(str::to_owned);
            let Some(page) = page.filter(|_| !(old_link.is_empty() && old_feed.is_empty())) else {
                return Ok(ok_false(format!("This ad's creative was made at {LABEL} in a form changed only in Ads Manager.")));
            };
            let form_ref = form_ref_of(old);
            let old_types: Vec<Value> = old_feed.get("call_to_action_types").and_then(Value::as_array).cloned().unwrap_or_default();
            let first_card = items(old_link.get("child_attachments").unwrap_or(&Value::Null)).first().copied().unwrap_or(old_link);
            let old_cta = obj(old_link.get("call_to_action").or_else(|| first_card.get("call_to_action")).unwrap_or(&Value::Null)).get("type").and_then(|v| str(v)).map(str::to_owned).or_else(|| old_types.iter().find_map(|t| str(t).map(str::to_owned)));
            let cta = creative.get("callToAction").and_then(Value::as_str).map(str::to_owned).or(old_cta).unwrap_or_else(|| if form_ref.is_none() { "LEARN_MORE".into() } else { "SIGN_UP".into() });
            if form_ref.is_some() && !LEAD_CALLS.contains(&cta.as_str()) {
                return Ok(ok_false(format!("A lead ad at {LABEL} takes the calls to action {}.", LEAD_CALLS.join(", "))));
            }
            let dynamic = obj(ad.get("adset").unwrap_or(&Value::Null)).get("is_dynamic_creative") == Some(&Value::Bool(true));
            check_shape(&creative, form_ref.is_some(), Some(dynamic))?;
            let instagram = old.get("instagram_user_id").and_then(|v| str(v)).map(str::to_owned);
            let mut sent = vec![("name".to_owned(), cut(change.get("name").and_then(Value::as_str).unwrap_or("Creative"), 100))];
            sent.extend(creative_body(&creative, &cta, form_ref.as_deref(), &page, instagram.as_deref(), dynamic, &kept_of(was)));
            let made = self.create(&format!("{}/adcreatives", act_of(account_ref)?), &user, sent, "creative", &id, "making the new creative", "creative").await?;
            form.push(("creative".into(), stringify(&json!({ "creative_id": made }))));
        }
        if !form.is_empty() {
            self.post(&format!("/{id}"), &user, form, "changing the ad", More::default()).await?;
        }
        let ad_set_ref = ad.get("adset_id").and_then(|v| str(v)).map(str::to_owned);
        let campaign_ref = ad.get("campaign_id").and_then(|v| str(v)).map(str::to_owned);
        if has("budget") {
            let Some(campaign_ref) = campaign_ref else { return Ok(ok_false(format!("{LABEL} did not say which Ad campaign holds the ad."))) };
            self.send_budget(&user, &campaign_ref, ad_set_ref.as_deref(), &change["budget"]).await?;
        }
        if has("endsAt") {
            let Some(ad_set_ref) = ad_set_ref else { return Ok(ok_false(format!("{LABEL} did not say which Ad set holds the ad."))) };
            self.post(&format!("/{}", id_of(&ad_set_ref)?), &user, vec![("end_time".into(), end_of(change["endsAt"].as_str()))], "changing the Ad set's end", More::default()).await?;
        }
        Ok(json!({ "ok": true }))
    }

    async fn set_status(&self, token: &str, ref_: &str, want: &str, level: &str) -> Result<Value, Fail> {
        let user = self.user_of(token).await?;
        let doing = if want == "active" { "resuming" } else { "pausing" };
        self.post(&format!("/{}", id_of(ref_)?), &user, vec![("status".into(), (if want == "active" { "ACTIVE" } else { "PAUSED" }).into())], &format!("{doing} {}", what_of(level)), More::default()).await?;
        Ok(json!({ "ok": true }))
    }

    async fn remove(&self, token: &str, ref_: &str, level: &str) -> Result<Value, Fail> {
        let user = self.user_of(token).await?;
        let id = id_of(ref_)?;
        let what = what_of(level);
        let now = self.get(&format!("/{id}"), &user, pairs(&[("fields", "status,effective_status".into())]), &format!("reading {what}"), More::default()).await?;
        if now.get("status").and_then(|v| str(v)) != Some("DELETED") && now.get("effective_status").and_then(|v| str(v)) != Some("DELETED") {
            self.delete(&format!("/{id}"), &user, None, &format!("removing {what}")).await?;
        }
        Ok(json!({ "ok": true }))
    }

    async fn remove_audience(&self, token: &str, ref_: &str) -> Value {
        let result: Result<(), Fail> = async {
            let user = self.user_of(token).await?;
            self.delete(&format!("/{}", id_of(ref_)?), &user, None, "removing the audience").await?;
            Ok(())
        }
        .await;
        match result {
            Ok(()) => json!({ "ok": true }),
            Err(error) if error.trouble_kind() == Some(TroubleKind::Gone) => json!({ "ok": true }),
            Err(error) => error.refusal(),
        }
    }

    async fn search_targeting(&self, token: &str, account_ref: &str, kind: &str, query: &str) -> Result<Value, Fail> {
        let user = self.user_of(token).await?;
        act_of(account_ref)?;
        let q = cut(&crate::objects::js_trim(query), 100);
        if q.is_empty() {
            return Ok(json!({ "ok": true, "results": [] }));
        }
        let mut results: Vec<Value> = Vec::new();
        if kind == "places" {
            let got = self
                .get("/search", &user, pairs(&[("type", "adgeolocation".into()), ("q", q.clone()), ("location_types", stringify(&json!(SEARCHED_PLACES))), ("limit", "25".into())]), "the places search", More::default())
                .await?;
            static TWO_LETTERS: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[A-Z]{2}$").expect("two letters"));
            for p in items(got.get("data").unwrap_or(&Value::Null)) {
                let kind = p.get("type").and_then(|v| str(v));
                let key = match p.get("key") {
                    Some(Value::Number(n)) => Some(js_number(n.as_f64().unwrap_or(0.0))),
                    Some(other) => str(other).map(str::to_owned),
                    None => None,
                };
                let (Some(kind), Some(key)) = (kind, key) else { continue };
                if geo_key(kind).is_none() {
                    continue;
                }
                let code = p.get("country_code").and_then(|v| str(v)).map(str::to_owned).unwrap_or_else(|| if kind == "country" { key.clone() } else { String::new() }).to_uppercase();
                let name = p.get("name").and_then(|v| str(v)).map_or_else(|| key.clone(), str::to_owned);
                let detail: Vec<String> = [p.get("region"), p.get("country_name")].into_iter().filter_map(|v| v.and_then(|v| str(v))).filter(|d| *d != name).map(str::to_owned).collect();
                let detail = detail.join(", ");
                results.push(json!({ "ref": format!("{kind}:{}:{key}", if TWO_LETTERS.is_match(&code) { code.as_str() } else { "" }), "name": name, "kind": kind, "detail": if detail.is_empty() { Value::Null } else { json!(detail) } }));
            }
        } else if kind == "languages" {
            let got = self.get("/search", &user, pairs(&[("type", "adlocale".into()), ("q", q.clone()), ("limit", "25".into())]), "the languages search", More::default()).await?;
            for l in items(got.get("data").unwrap_or(&Value::Null)) {
                if let (Some(key), Some(name)) = (l.get("key").and_then(num), l.get("name").and_then(|v| str(v))) {
                    results.push(json!({ "ref": js_number(key), "name": name, "kind": null, "detail": null }));
                }
            }
        } else {
            let got = self.get("/search", &user, pairs(&[("type", "adinterest".into()), ("q", q.clone()), ("limit", "25".into())]), "the interests search", More::default()).await?;
            for i in items(got.get("data").unwrap_or(&Value::Null)) {
                let id = match i.get("id") {
                    Some(Value::Number(n)) => Some(js_number(n.as_f64().unwrap_or(0.0))),
                    Some(other) => str(other).map(str::to_owned),
                    None => None,
                };
                let (Some(id), Some(name)) = (id, i.get("name").and_then(|v| str(v))) else { continue };
                let path: Vec<String> = i.get("path").and_then(Value::as_array).map(|p| p.iter().filter_map(|s| str(s).map(str::to_owned)).collect()).unwrap_or_default();
                let above = if path.is_empty() { String::new() } else { path[..path.len() - 1].join(" > ") };
                let detail = if above.is_empty() { i.get("topic").and_then(|v| str(v)).map_or(Value::Null, |t| json!(t)) } else { json!(above) };
                results.push(json!({ "ref": id, "name": name, "kind": "interest", "detail": detail }));
            }
        }
        Ok(json!({ "ok": true, "results": results }))
    }

    async fn datasets(&self, token: &str, account_ref: &str) -> Result<Value, Fail> {
        let user = self.user_of(token).await?;
        let list = self.all(&format!("{}/adspixels", act_of(account_ref)?), &user, pairs(&[("fields", "id,name".into())]), "listing the ad account's datasets", Reading { complete: Some(false), ..Reading::default() }).await?;
        let datasets: Vec<Value> = list.iter().filter_map(|d| d.get("id").and_then(|v| str(v)).map(|r| json!({ "ref": r, "name": d.get("name").and_then(|v| str(v)).unwrap_or(r), "kind": "pixel" }))).collect();
        Ok(json!({ "ok": true, "datasets": datasets }))
    }

    async fn source_held(&self, token: &str, account_ref: &str, kind: &str, source: &str) -> Result<bool, Fail> {
        let tokens = self.tokens_of(token).await?;
        if !is_own(&tokens) {
            return Ok(true);
        }
        match kind {
            "page" => Ok(page_token_of(&tokens, source).is_some()),
            "website" => Ok(self.datasets(token, account_ref).await?["datasets"].as_array().is_some_and(|d| d.iter().any(|d| d["ref"].as_str() == Some(source)))),
            _ => {
                for page in pages_in(&tokens) {
                    let forms = self.lead_forms(token, account_ref, &page.id).await?;
                    if forms["forms"].as_array().is_some_and(|f| f.iter().any(|f| f["ref"].as_str() == Some(source))) {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
        }
    }

    async fn create_source_audience(&self, token: &str, account_ref: &str, name: &str, source: &Value) -> Result<Value, Fail> {
        let user = self.user_of(token).await?;
        let kind = source["kind"].as_str().unwrap_or("");
        if !self.source_held(token, account_ref, kind, source["ref"].as_str().unwrap_or("")).await? {
            return Ok(ok_false("That source is not part of what is connected here."));
        }
        let most = source_days(kind);
        let what = match kind {
            "website" => "a dataset's visitors",
            "page" => "a Page's engagement",
            _ => "a lead form's openings",
        };
        let days = source["days"].as_f64();
        let whole = days.is_some_and(|d| d.fract() == 0.0 && d.is_finite());
        if !whole || days.is_some_and(|d| d < 1.0) || days.zip(most).is_some_and(|(d, m)| d > m as f64) {
            return Ok(ok_false(format!("{LABEL} keeps people in an audience from {what} for 1 to {} days.", most.map_or_else(|| "undefined".to_owned(), |m| m.to_string()))));
        }
        let (source_type, filter) = match kind {
            "website" => ("pixel", json!({ "field": "url", "operator": "i_contains", "value": "" })),
            "page" => ("page", json!({ "field": "event", "operator": "eq", "value": "page_engaged" })),
            _ => ("lead", json!({ "field": "event", "operator": "eq", "value": "lead_generation_opened" })),
        };
        let retention = js_number_value(days.unwrap_or(0.0) * 86_400.0);
        let rule = json!({ "inclusions": { "operator": "or", "rules": [{ "event_sources": [{ "id": id_of(source["ref"].as_str().unwrap_or(""))?, "type": source_type }], "retention_seconds": retention, "filter": { "operator": "and", "filters": [filter] } }] } });
        let made = self
            .post(&format!("{}/customaudiences", act_of(account_ref)?), &user, vec![("name".into(), cut(name, 200)), ("rule".into(), stringify(&rule)), ("prefill".into(), "true".into())], "making the audience", More::default())
            .await?;
        Ok(match made.get("id").and_then(|v| str(v)) {
            None => ok_false(format!("{LABEL} answered the audience without an id.")),
            Some(r) => json!({ "ok": true, "ref": r }),
        })
    }

    async fn lead_forms(&self, token: &str, account_ref: &str, page_ref: &str) -> Result<Value, Fail> {
        let tokens = self.tokens_of(token).await?;
        act_of(account_ref)?;
        let page = id_of(page_ref)?;
        let Some(page_token) = page_token_of(&tokens, &page) else {
            return Ok(ok_false("The sign-in here does not cover that Page, whose lead forms are read with its own access. Sign in again and choose that Page."));
        };
        let list = self.all(&format!("/{page}/leadgen_forms"), &page_token, pairs(&[("fields", "id,name,status,questions".into())]), "reading the Page's lead forms", Reading { complete: Some(false), size: Some(50), ..Reading::default() }).await?;
        let mut forms = Vec::new();
        for f in list {
            let state = f.get("status").and_then(|v| str(v)).unwrap_or("ACTIVE").to_lowercase();
            let Some(r) = f.get("id").and_then(|v| str(v)) else { continue };
            if state == "deleted" {
                continue;
            }
            let questions: Vec<Value> = items(f.get("questions").unwrap_or(&Value::Null))
                .into_iter()
                .filter_map(|q| {
                    let key = q.get("key").and_then(|v| str(v)).map(str::to_owned).or_else(|| q.get("type").and_then(|v| str(v)).map(str::to_lowercase))?;
                    Some(json!({ "key": key, "label": q.get("label").and_then(|v| str(v)).unwrap_or(&key) }))
                })
                .collect();
            lock(&self.form_pages).insert(r.to_owned(), Some(page.clone()));
            forms.push(json!({ "ref": r, "name": f.get("name").and_then(|v| str(v)).unwrap_or(r), "status": state, "questions": questions }));
        }
        Ok(json!({ "ok": true, "forms": forms }))
    }

    async fn ads(&self, token: &str, account_ref: &str) -> Result<Value, Fail> {
        let user = self.user_of(token).await?;
        let act = act_of(account_ref)?;
        let account = self.get(&act, &user, pairs(&[("fields", "currency,timezone_name,account_status,disable_reason".into())]), "reading the ad account", More::default()).await?;
        let hold = account_hold(&account);
        let currency = account.get("currency").and_then(|v| str(v)).unwrap_or("USD").to_owned();
        let at = self.now();
        let now_iso = iso_ms(at);
        let from = at - WINDOW_DAYS * DAY_MS;
        let labels = "adlabels{name}";
        let campaigns = self.level_items(&user, &format!("{act}/campaigns"), &format!("id,name,objective,status,effective_status,daily_budget,lifetime_budget,updated_time,{labels}"), from, false, "the Ad campaigns").await?;
        let sets = self.level_items(&user, &format!("{act}/adsets"), &format!("id,name,campaign_id,status,effective_status,start_time,end_time,created_time,daily_budget,lifetime_budget,updated_time,{labels}"), from, true, "the Ad sets").await?;
        let ads = self
            .level_items(&user, &format!("{act}/ads"), &format!("id,name,adset_id,campaign_id,status,effective_status,created_time,updated_time,ad_review_feedback,issues_info,creative{{object_story_spec}},{labels}"), from, true, "the ads")
            .await?;
        let mut out_campaigns: Vec<Value> = Vec::new();
        let mut campaign_by_id: HashMap<String, Value> = HashMap::new();
        for c in &campaigns {
            let Some(r) = c.get("id").and_then(|v| str(v)) else { continue };
            let (delivery, reason) = match (delivery_of(c), &hold) {
                (("active" | "in-review" | "held", _), Some(why)) => ("held", Some(why.clone())),
                (seen, _) => seen,
            };
            let objective_text = c.get("objective").and_then(|v| str(v)).unwrap_or("");
            let out = json!({
                "ref": r,
                "key": key_of(c),
                "name": c.get("name").and_then(|v| str(v)).unwrap_or(""),
                "objective": ours(objective_text).map_or_else(|| objective_text.to_lowercase(), str::to_owned),
                "status": delivery,
                "reason": reason,
                "budget": budget_of(c, &currency),
                "updatedAt": iso(c.get("updated_time").unwrap_or(&Value::Null)).unwrap_or_else(|| now_iso.clone()),
            });
            campaign_by_id.insert(r.to_owned(), out.clone());
            out_campaigns.push(out);
        }
        let mut out_sets: Vec<Value> = Vec::new();
        let mut set_by_id: HashMap<String, Value> = HashMap::new();
        for s in &sets {
            let Some(r) = s.get("id").and_then(|v| str(v)) else { continue };
            let starts_at = iso(s.get("start_time").unwrap_or(&Value::Null)).or_else(|| iso(s.get("created_time").unwrap_or(&Value::Null))).unwrap_or_else(|| now_iso.clone());
            let end = iso(s.get("end_time").unwrap_or(&Value::Null));
            let ends_at = end.filter(|e| madops_base::js::date_parse(e) > madops_base::js::date_parse(&starts_at) && madops_base::js::date_parse(&starts_at).is_some());
            let (seen, reason) = delivery_of(s);
            let finished = seen == "active" && ends_at.as_ref().and_then(|e| madops_base::js::date_parse(e)).is_some_and(|e| e <= at);
            let out = json!({
                "ref": r,
                "key": key_of(s),
                "campaignRef": s.get("campaign_id").and_then(|v| str(v)).unwrap_or(""),
                "name": s.get("name").and_then(|v| str(v)).unwrap_or(""),
                "status": if finished { "ended" } else { seen },
                "reason": if finished { None } else { reason },
                "startsAt": starts_at,
                "endsAt": ends_at,
                "updatedAt": iso(s.get("updated_time").unwrap_or(&Value::Null)).unwrap_or_else(|| now_iso.clone()),
                "budget": budget_of(s, &currency),
            });
            set_by_id.insert(r.to_owned(), out.clone());
            out_sets.push(out);
        }
        let mut objective_of_ad: HashMap<String, String> = HashMap::new();
        for a in &ads {
            if let (Some(r), Some(owner)) = (a.get("id").and_then(|v| str(v)), campaign_by_id.get(a.get("campaign_id").and_then(|v| str(v)).unwrap_or(""))) {
                objective_of_ad.insert(r.to_owned(), owner["objective"].as_str().unwrap_or("").to_owned());
            }
        }
        let zone = account.get("timezone_name").and_then(|v| str(v)).unwrap_or("UTC").to_owned();
        let today = day_in(&zone, at);
        let mut days = self.figures(&user, &act, &add_days(&today, -(WINDOW_DAYS - 1)), &today, &objective_of_ad).await?;
        let mut newest: HashMap<String, (String, i64)> = HashMap::new();
        for a in &ads {
            let r = a.get("id").and_then(|v| str(v));
            let key = key_of(a);
            let at_made = iso(a.get("created_time").unwrap_or(&Value::Null)).and_then(|t| madops_base::js::date_parse(&t)).unwrap_or(0);
            if let (Some(r), Some(key)) = (r, key) {
                let was = newest.get(&key);
                if was.is_none_or(|(was_ref, was_at)| at_made > *was_at || (at_made == *was_at && madops_base::json::js_cmp(r, was_ref) == std::cmp::Ordering::Greater)) {
                    newest.insert(key, (r.to_owned(), at_made));
                }
            }
        }
        let mut out_ads: Vec<Value> = Vec::new();
        for a in &ads {
            let Some(r) = a.get("id").and_then(|v| str(v)) else { continue };
            let key = key_of(a);
            let held = set_by_id.get(a.get("adset_id").and_then(|v| str(v)).unwrap_or(""));
            let campaign = campaign_by_id.get(a.get("campaign_id").and_then(|v| str(v)).unwrap_or(""));
            let (seen, reason) = delivery_of(a);
            let finished = seen == "active" && held.is_some_and(|h| h["status"].as_str() == Some("ended"));
            let story = obj(obj(a.get("creative").unwrap_or(&Value::Null)).get("object_story_spec").unwrap_or(&Value::Null));
            let video = obj(story.get("video_data").unwrap_or(&Value::Null));
            let form_ref = form_ref_of(story).or_else(|| lead_form_of(video));
            if let (Some(form_ref), Some(page)) = (&form_ref, story.get("page_id").and_then(|v| str(v))) {
                lock(&self.form_pages).insert(form_ref.clone(), Some(page.to_owned()));
            }
            let budget = held.map(|h| h["budget"].clone()).filter(|b| !b.is_null()).or_else(|| campaign.map(|c| c["budget"].clone()).filter(|b| !b.is_null())).unwrap_or_else(|| json!({ "kind": "daily", "amountMicros": 0, "currency": currency }));
            let mut ad_days = days.take(r).unwrap_or_default();
            ad_days.sort_by(|x, y| madops_base::collate::locale_compare(x["day"].as_str().unwrap_or(""), y["day"].as_str().unwrap_or("")));
            out_ads.push(json!({
                "ref": r,
                "key": key.filter(|k| newest.get(k).is_some_and(|(n, _)| n == r)),
                "name": a.get("name").and_then(|v| str(v)).unwrap_or(""),
                "objective": campaign.map_or("", |c| c["objective"].as_str().unwrap_or("")),
                "status": if finished { "ended" } else { seen },
                "reason": if finished { None } else { reason },
                "budget": budget,
                "startsAt": held.map(|h| h["startsAt"].clone()).unwrap_or_else(|| json!(iso(a.get("created_time").unwrap_or(&Value::Null)).unwrap_or_else(|| now_iso.clone()))),
                "endsAt": held.map_or(Value::Null, |h| h["endsAt"].clone()),
                "updatedAt": iso(a.get("updated_time").unwrap_or(&Value::Null)).unwrap_or_else(|| now_iso.clone()),
                "days": ad_days,
                "leadFormRef": form_ref,
                "adSetRef": a.get("adset_id").and_then(|v| str(v)).unwrap_or(""),
            }));
        }
        self.forms_by_lead(&user, &mut out_ads).await;
        Ok(json!({ "ok": true, "ads": out_ads, "campaigns": out_campaigns, "adSets": out_sets }))
    }

    async fn forms_by_lead(&self, user: &str, ads: &mut [Value]) {
        let now = self.now();
        let mut unknown: Vec<&mut Value> = Vec::new();
        for ad in ads.iter_mut().filter(|a| a["leadFormRef"].is_null() && a["objective"] == "leads") {
            match lock(&self.ad_forms).get(ad["ref"].as_str().unwrap_or("")) {
                Some((form, at)) if now - at < DAY_MS && (form.is_some() || ad["status"] != "active") => ad["leadFormRef"] = json!(form),
                _ => unknown.push(ad),
            }
        }
        for part in unknown.chunks_mut(50) {
            let ids = part.iter().map(|a| a["ref"].as_str().unwrap_or("")).collect::<Vec<_>>().join(",");
            let got = match self.get("/", user, pairs(&[("ids", ids), ("fields", "leads.limit(1){form_id}".into())]), "reading the forms of the lead ads", More::default()).await {
                Ok(got) => got,
                Err(error) if refusal_kind(&error, &[TroubleKind::Refused, TroubleKind::Gone]) => Map::new(),
                Err(_) => return,
            };
            for ad in part.iter_mut() {
                let ad_ref = ad["ref"].as_str().unwrap_or("").to_owned();
                let leads = obj(obj(got.get(&ad_ref).unwrap_or(&Value::Null)).get("leads").unwrap_or(&Value::Null));
                let form = items(leads.get("data").unwrap_or(&Value::Null)).first().and_then(|l| l.get("form_id")).and_then(|v| str(v)).map(str::to_owned);
                ad["leadFormRef"] = json!(form);
                lock(&self.ad_forms).insert(ad_ref, (form, now));
            }
        }
    }

    async fn ad_is_of(&self, tokens: &Tokens, ad: &str, account_ref: &str) -> Result<bool, Fail> {
        let found = self.get(&format!("/{}", id_of(ad)?), &self.user_in(tokens)?, pairs(&[("fields", "account_id".into())]), "reading whose ad it is", More::default()).await?;
        Ok(found.get("account_id").and_then(|v| str(v)).is_some_and(|id| id.trim_start_matches("act_") == account_ref.trim_start_matches("act_")))
    }

    async fn create_audience(&self, token: &str, account_ref: &str, name: &str, people: &Value) -> Result<Value, Fail> {
        let user = self.user_of(token).await?;
        let rows = rows_of(people);
        let made = self
            .post(&format!("{}/customaudiences", act_of(account_ref)?), &user, vec![("name".into(), cut(name, 200)), ("subtype".into(), "CUSTOM".into()), ("customer_file_source".into(), "USER_PROVIDED_ONLY".into())], "making the audience", More::default())
            .await?;
        let Some(r) = made.get("id").and_then(|v| str(v)).map(str::to_owned) else { return Ok(ok_false(format!("{LABEL} answered the audience without an id."))) };
        if let Err(error) = self.upload(&user, &r, "users", &rows).await {
            if let Ok(id) = id_of(&r) {
                let _ = self.delete(&format!("/{id}"), &user, Some(15_000), "removing the audience").await;
            }
            return Err(error);
        }
        Ok(json!({ "ok": true, "ref": r }))
    }

    async fn replace_audience(&self, token: &str, ref_: &str, people: &Value, leaving: &Value) -> Result<Value, Fail> {
        let user = self.user_of(token).await?;
        let rows = rows_of(people);
        if !rows.is_empty() {
            self.upload(&user, ref_, "usersreplace", &rows).await?;
            return Ok(json!({ "ok": true }));
        }
        let rows = rows_of(leaving);
        for batch in rows.chunks(BATCH) {
            let form = vec![("payload".to_owned(), payload_of(batch))];
            let ask = Ask { token: Some(user.clone()), form: Some(form), timeout_ms: Some(120_000), ..Ask::new(Method::Delete, format!("/{}/users", id_of(ref_)?)) };
            self.call(ask, "taking the last people out of the audience").await?;
        }
        if rows.is_empty() || leaving.as_array().is_some_and(|all| all.len() > rows.len()) {
            return Ok(ok_false(format!("Nobody may be in this audience any more, but some of its last people can no longer be taken out at {LABEL}: the hashes that takes are not kept longer than 30 days. Delete the audience in Meta Ads Manager to take them out.")));
        }
        Ok(json!({ "ok": true }))
    }

    async fn lookalike(&self, token: &str, account_ref: &str, source_ref: &str, country: &Value, percent: f64) -> Result<Value, Fail> {
        let user = self.user_of(token).await?;
        let ratio = 0.2_f64.min(0.01_f64.max(percent / 100.0));
        let name = format!("Lookalike {}% ({}) of {source_ref}", js_number(percent), madops_base::z::value_string(country));
        let made = self
            .post(
                &format!("{}/customaudiences", act_of(account_ref)?),
                &user,
                vec![("name".into(), cut(&name, 200)), ("subtype".into(), "LOOKALIKE".into()), ("origin_audience_id".into(), id_of(source_ref)?), ("lookalike_spec".into(), stringify(&json!({ "ratio": ratio })))],
                "making the lookalike audience",
                More::default(),
            )
            .await?;
        Ok(match made.get("id").and_then(|v| str(v)) {
            None => ok_false(format!("{LABEL} answered the lookalike audience without an id.")),
            Some(r) => json!({ "ok": true, "ref": r }),
        })
    }

    async fn send_conversion(&self, token: &str, event: &Value) -> Value {
        match self.send_conversion_here(token, event).await {
            Ok(answer) => answer,
            Err(error) => {
                let mut refusal = error.refusal();
                if error.is_unreached() || matches!(error.trouble_kind(), Some(TroubleKind::Unavailable | TroubleKind::Throttled)) {
                    refusal["retry"] = json!(true);
                }
                refusal
            }
        }
    }

    async fn send_conversion_here(&self, token: &str, event: &Value) -> Result<Value, Fail> {
        let user = self.user_of(token).await?;
        let Some(pixel) = event["datasetRef"].as_str() else { return Ok(ok_false(crate::marketing::ads::conversions::NO_DATASET)) };
        let Some(at) = madops_base::js::date_parse(event["at"].as_str().unwrap_or("")) else { return Ok(ok_false("The conversion has no time.")) };
        static ALL_DIGITS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9]+$").expect("digits"));
        let lead_ref = event.get("leadRef");
        let lead = lead_ref.is_some_and(|r| ALL_DIGITS.is_match(&madops_base::z::value_string(r)));
        let person = &event["person"];
        let mut user_data = Map::new();
        if !person["emailSha256"].is_null() {
            user_data.insert("em".into(), json!([person["emailSha256"]]));
        }
        if !person["phoneSha256"].is_null() {
            user_data.insert("ph".into(), json!([person["phoneSha256"]]));
        }
        if !event["clickId"].is_null() {
            user_data.insert("fbc".into(), json!(format!("fb.1.{at}.{}", madops_base::z::value_string(&event["clickId"]))));
        }
        if lead {
            user_data.insert("lead_id".into(), event["leadRef"].clone());
        }
        let mut custom = Map::new();
        if !event["valueMicros"].is_null() && !event["currency"].is_null() {
            custom.insert("value".into(), js_number_value(event["valueMicros"].as_f64().unwrap_or(0.0) / 1_000_000.0));
            custom.insert("currency".into(), json!(event["currency"].as_str().unwrap_or("").to_uppercase()));
        }
        if lead {
            custom.insert("event_source".into(), json!("crm"));
            custom.insert("lead_event_source".into(), json!("madOps"));
        }
        let mut data = Map::new();
        data.insert("event_name".into(), event["name"].clone());
        data.insert("event_time".into(), json!(at.div_euclid(1000)));
        data.insert("event_id".into(), event["eventId"].clone());
        data.insert("action_source".into(), json!("system_generated"));
        data.insert("user_data".into(), Value::Object(user_data));
        if !custom.is_empty() {
            data.insert("custom_data".into(), Value::Object(custom));
        }
        let reply = self
            .post(&format!("/{}/events", id_of(pixel)?), &user, vec![("data".into(), stringify(&json!([Value::Object(data)])))], "the conversion", More { timeout_ms: Some(20_000), ..More::default() })
            .await?;
        let messages: Vec<Value> = reply.get("messages").and_then(Value::as_array).map(|m| m.iter().map(|x| json!(match x { Value::String(s) => s.clone(), other => stringify(other) })).collect()).unwrap_or_default();
        let mut out = json!({ "ok": true, "messages": messages });
        if let Some(received) = reply.get("events_received").and_then(num) {
            out["received"] = js_number_value(received);
        }
        if let Some(trace) = reply.get("fbtrace_id").and_then(|v| str(v)) {
            out["trace"] = json!(trace);
        }
        Ok(out)
    }

    async fn lead(&self, token: &str, notice: &Value) -> Result<Value, Fail> {
        let tokens = self.tokens_of(token).await?;
        if let Some(account_ref) = notice["adOf"].as_str() {
            let ours = match self.ad_is_of(&tokens, notice["adId"].as_str().unwrap_or(""), account_ref).await {
                Err(error) if refusal_kind(&error, &[TroubleKind::Refused, TroubleKind::Gone]) => false,
                Err(error) if refusal_kind(&error, &[TroubleKind::Revoked]) => notice["alone"].as_bool() == Some(true),
                said => said?,
            };
            if !ours {
                return Ok(Value::Null);
            }
        }
        let page = notice["pageId"].as_str().unwrap_or("");
        let Some(access) = page_token_of(&tokens, page).filter(|a| !a.is_empty()) else { return Err(plain("The Meta sign-in does not cover the lead's Page.")) };
        let lead_id = notice["leadId"].as_str().unwrap_or("");
        let form_id = notice["formId"].as_str().unwrap_or("");
        let lead = self.get(&format!("/{}", id_of(lead_id)?), &access, pairs(&[("fields", LEAD_FIELDS.into())]), "reading the submitted lead", More::default()).await?;
        if lead.get("id").and_then(Value::as_str) != Some(lead_id) || lead.get("form_id").and_then(Value::as_str) != Some(form_id) {
            return Err(plain("Meta returned a different lead or form."));
        }
        let mut read = self.decode_lead(lead_id, form_id, &lead, &access).await?;
        if read["adRef"].is_null() {
            read["adRef"] = notice.get("adId").cloned().unwrap_or(Value::Null);
        }
        if notice["named"].as_bool() == Some(true)
            && let Ok(form) = self.get(&format!("/{}", id_of(form_id)?), &access, pairs(&[("fields", "name".into())]), "reading the lead form's name", More::default()).await
        {
            read["formName"] = json!(form.get("name").and_then(|v| str(v)));
        }
        Ok(read)
    }

    async fn own_leads(&self, tokens: &Tokens, form_ref: &str) -> Result<Value, Fail> {
        let form = id_of(form_ref)?;
        let known = lock(&self.form_pages).get(&form).cloned().flatten();
        let mut ended = None;
        for page in pages_in(tokens).into_iter().filter(|p| known.as_ref().is_none_or(|k| *k == p.id)) {
            let read = self.all(&format!("/{form}/leads"), &page.token, pairs(&[("fields", LEAD_FIELDS.into())]), "reading the lead form's answers", Reading { complete: Some(false), size: Some(200), ..Reading::default() }).await;
            match read {
                Ok(answers) => {
                    lock(&self.form_pages).insert(form.clone(), Some(page.id));
                    return self.decoded(answers, form_ref, &page.token).await;
                }
                Err(error) if refusal_kind(&error, &[TroubleKind::Refused, TroubleKind::Gone]) => {}
                Err(error) if refusal_kind(&error, &[TroubleKind::Revoked]) => ended = Some(error),
                Err(error) => return Err(error),
            }
        }
        ended.map_or_else(|| Ok(json!({ "ok": true, "leads": [] })), Err)
    }

    async fn leads(&self, token: &str, form_ref: &str) -> Result<Value, Fail> {
        let tokens = self.tokens_of(token).await?;
        if is_own(&tokens) {
            return self.own_leads(&tokens, form_ref).await;
        }
        let user = tokens.access.clone();
        let form = id_of(form_ref)?;
        let known = lock(&self.form_pages).contains_key(&form);
        if !known {
            let mut page: Option<String> = None;
            match self.get(&format!("/{form}"), &user, pairs(&[("fields", "page".into())]), "reading the lead form", More::default()).await {
                Ok(got) => page = obj(got.get("page").unwrap_or(&Value::Null)).get("id").and_then(|v| str(v)).map(str::to_owned),
                Err(error) if error.trouble_kind() == Some(TroubleKind::Revoked) => return Err(error),
                Err(_) => {}
            }
            lock(&self.form_pages).insert(form.clone(), page);
        }
        let page = lock(&self.form_pages).get(&form).cloned().flatten();
        let page_token = page.as_ref().and_then(|p| page_token_of(&tokens, p));
        let read = |access: String| {
            let path = format!("/{form}/leads");
            async move { self.all(&path, &access, pairs(&[("fields", LEAD_FIELDS.into())]), "reading the lead form's answers", Reading { complete: Some(false), size: Some(200), ..Reading::default() }).await }
        };
        let answers = match read(page_token.clone().unwrap_or_else(|| user.clone())).await {
            Ok(answers) => answers,
            Err(error) => {
                if page_token.is_none() || error.trouble_kind() != Some(TroubleKind::Refused) {
                    return Err(error);
                }
                match (read(user.clone()).await, &page) {
                    (Err(second), Some(page)) if role_lost(&error) && refusal_kind(&second, &[TroubleKind::Refused, TroubleKind::Gone]) => return Ok(json!({ "ok": false, "pageLost": page, "reason": error.message() })),
                    (answers, _) => answers?,
                }
            }
        };
        self.decoded(answers, form_ref, &page_token.unwrap_or(user)).await
    }

    async fn decoded(&self, answers: Vec<Map<String, Value>>, form_ref: &str, access: &str) -> Result<Value, Fail> {
        let mut out = Vec::new();
        for l in answers {
            let Some(id) = l.get("id").and_then(|v| str(v)).map(str::to_owned) else { continue };
            out.push(self.decode_lead(&id, form_ref, &l, access).await?);
        }
        out.sort_by(|a, b| {
            madops_base::collate::locale_compare(a["at"].as_str().unwrap_or(""), b["at"].as_str().unwrap_or("")).then_with(|| madops_base::collate::locale_compare(a["id"].as_str().unwrap_or(""), b["id"].as_str().unwrap_or("")))
        });
        Ok(json!({ "ok": true, "leads": out }))
    }
}

fn fail_call(fail: Fail) -> CallError {
    match fail {
        Fail::Call(error) => error,
        Fail::Maybe { message, .. } => CallError::Other(Error::other(message)),
    }
}

fn answered(result: Result<Value, Fail>) -> Value {
    result.unwrap_or_else(|error| error.refusal())
}

pub struct MetaAds(Arc<Inner>);

#[async_trait]
impl Provider for MetaAds {
    async fn call(&self, method: &str, args: Vec<Value>) -> Result<Value, Thrown> {
        let me = &self.0;
        Ok(match method {
            "signIn.authorize" => json!(me.authorize(&arg(&args, 0), args.get(1).and_then(Value::as_str)).map_err(Fail::thrown)?),
            "signIn.checkState" => json!(me.check_state(&arg_str(&args, 0), &arg(&args, 1))),
            "connect" => me.connect(&arg_str(&args, 0), &arg(&args, 1), args.get(2).and_then(Value::as_str)).await,
            "choose" => {
                let pages: Vec<String> = strings(&arg(&args, 3));
                answered(me.choose(&arg_str(&args, 0), &arg(&args, 1), &arg_str(&args, 2), &pages).await)
            }
            "check" => answered(me.check(&arg_str(&args, 0)).await),
            "endPick" => {
                let pending = arg_str(&args, 0);
                if me.keeper.waiting(&pending, META_OWN_PENDING).await.map_err(|e| Fail::from(e).thrown())?.is_some() {
                    me.give_back(&pending).await.map_err(Fail::thrown)?;
                }
                Value::Null
            }
            "revoke" => {
                me.revoke(&arg_str(&args, 0)).await.map_err(Fail::thrown)?;
                Value::Null
            }
            "publish" => me.publish(&arg_str(&args, 0), &arg_str(&args, 1), &arg(&args, 2)).await,
            "update" => answered(me.update(&arg_str(&args, 0), &arg_str(&args, 1), &arg_str(&args, 2), &arg(&args, 3), &level_name(&args, 4)).await),
            "setStatus" => answered(me.set_status(&arg_str(&args, 0), &arg_str(&args, 2), &arg_str(&args, 3), &level_name(&args, 4)).await),
            "remove" => answered(me.remove(&arg_str(&args, 0), &arg_str(&args, 2), &level_name(&args, 3)).await),
            "removeAudience" => me.remove_audience(&arg_str(&args, 0), &arg_str(&args, 2)).await,
            "searchTargeting" => answered(me.search_targeting(&arg_str(&args, 0), &arg_str(&args, 1), &arg_str(&args, 2), &arg_str(&args, 3)).await),
            "datasets" => answered(me.datasets(&arg_str(&args, 0), &arg_str(&args, 1)).await),
            "createSourceAudience" => answered(me.create_source_audience(&arg_str(&args, 0), &arg_str(&args, 1), &arg_str(&args, 2), &arg(&args, 3)).await),
            "leadForms" => answered(me.lead_forms(&arg_str(&args, 0), &arg_str(&args, 1), &arg_str(&args, 2)).await),
            "ads" => answered(me.ads(&arg_str(&args, 0), &arg_str(&args, 1)).await),
            "createAudience" => answered(me.create_audience(&arg_str(&args, 0), &arg_str(&args, 1), &arg_str(&args, 2), &arg(&args, 3)).await),
            "replaceAudience" => answered(me.replace_audience(&arg_str(&args, 0), &arg_str(&args, 2), &arg(&args, 3), &arg(&args, 4)).await),
            "lookalike" => answered(me.lookalike(&arg_str(&args, 0), &arg_str(&args, 1), &arg_str(&args, 2), &arg(&args, 3), arg(&args, 4).as_f64().unwrap_or(f64::NAN)).await),
            "sendConversion" => me.send_conversion(&arg_str(&args, 0), &arg(&args, 2)).await,
            "lead" => me.lead(&arg_str(&args, 0), &arg(&args, 1)).await.map_err(Fail::thrown)?,
            "leads" => answered(me.leads(&arg_str(&args, 0), &arg_str(&args, 2)).await),
            other => return Err(Thrown::error(format!("{NAME} has no method {other}"))),
        })
    }
}

const METHODS: [&str; 23] = [
    "signIn.authorize",
    "signIn.checkState",
    "connect",
    "choose",
    "check",
    "endPick",
    "revoke",
    "publish",
    "update",
    "setStatus",
    "remove",
    "removeAudience",
    "searchTargeting",
    "datasets",
    "createSourceAudience",
    "leadForms",
    "ads",
    "createAudience",
    "replaceAudience",
    "lookalike",
    "sendConversion",
    "lead",
    "leads",
];

pub fn meta_ads(app: MetaAdsApp, deps: AdDeps, version: Option<&str>, on_error: Option<OnError>) -> Net {
    let version = version.unwrap_or("v27.0").to_owned();
    let facts = json!({
        "name": NAME,
        "label": LABEL,
        "utmSource": "facebook",
        "signInUrl": format!("https://www.facebook.com/{version}/dialog/oauth"),
        "closedToOutsideAgents": false,
        "clickKinds": ["fbclid"],
        "rules": rules(app.create_paused),
        "methods": METHODS,
        "access": if app.config_id.is_some() { json!(["own", "portfolio"]) } else { json!([]) },
    });
    let inner = Inner {
        policy: Arc::new(MetaPolicy { app: fingerprint(&app.credentials.client_id) }),
        status: if app.create_paused { "PAUSED" } else { "ACTIVE" },
        graph: format!("https://graph.facebook.com/{version}"),
        http: super::http::caller_for(deps.network.clone(), &["graph.facebook.com"]),
        keeper: deps.keeper,
        sign_in: deps.sign_in,
        now: deps.now,
        version,
        on_error,
        app,
        form_pages: Mutex::new(HashMap::new()),
        ad_forms: Mutex::new(HashMap::new()),
        wordings: Mutex::new(HashMap::new()),
    };
    Net::new(facts, Arc::new(MetaAds(Arc::new(inner))))
}
