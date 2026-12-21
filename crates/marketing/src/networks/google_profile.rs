// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use serde_json::{Map, Value, json};

use super::google_reviews::{GOOGLE_INFO, GOOGLE_V4, GoogleLocations};
use super::http::{Call, CallError, Method, TroubleKind, num, obj, pairs, refusal_of, search_string, str, trouble};
use crate::objects::{js_number_value, js_trim, number};
use crate::providers::WEEKDAYS;

const LABEL: &str = "Google Business Profile";
const READ: &str = "name,title,languageCode,storefrontAddress,categories,regularHours,specialHours,profile,phoneNumbers,websiteUri,metadata";

fn days() -> Vec<String> {
    WEEKDAYS.iter().map(|d| d.to_uppercase()).collect()
}

fn two(n: f64) -> String {
    format!("{:0>2}", madops_base::json::js_number(n))
}

fn clock(time: Option<&Value>) -> String {
    let t = obj(time.unwrap_or(&Value::Null)).clone();
    format!("{}:{}", two(t.get("hours").and_then(num).unwrap_or(0.0)), two(t.get("minutes").and_then(num).unwrap_or(0.0)))
}

fn time_of(text: &str) -> Value {
    let part = |from: usize, to: usize| js_number_value(number(&json!(crate::objects::js_slice(text, from, Some(to)))));
    json!({ "hours": part(0, 2), "minutes": part(3, 5) })
}

fn date_of(d: Option<&Value>) -> Option<String> {
    let d = obj(d.unwrap_or(&Value::Null)).clone();
    let (Some(year), Some(month), Some(day)) = (d.get("year").and_then(Value::as_f64), d.get("month").and_then(Value::as_f64), d.get("day").and_then(Value::as_f64)) else {
        return None;
    };
    Some(format!("{}-{}-{}", madops_base::json::js_number(year), two(month), two(day)))
}

pub fn hours_of(regular: Option<&Value>) -> Value {
    let periods = obj(regular.unwrap_or(&Value::Null)).get("periods").and_then(Value::as_array).cloned().unwrap_or_default();
    if periods.is_empty() {
        return json!({});
    }
    let days = days();
    let mut hours: Map<String, Value> = WEEKDAYS.iter().map(|d| ((*d).to_owned(), json!([]))).collect();
    for p in &periods {
        let p = obj(p);
        let index = |key: &str| days.iter().position(|d| Some(d.as_str()) == p.get(key).and_then(|v| str(v)).or(Some("")));
        let day = index("openDay").map(|i| WEEKDAYS[i]);
        let close_day = index("closeDay").map(|i| WEEKDAYS[i]);
        if let Some(day) = day
            && let Some(Value::Array(spans)) = hours.get_mut(day)
        {
            let mut span = Map::new();
            span.insert("opens".into(), json!(clock(p.get("openTime"))));
            span.insert("closes".into(), json!(clock(p.get("closeTime"))));
            if let Some(close_day) = close_day {
                span.insert("closeDay".into(), json!(close_day));
            }
            spans.push(Value::Object(span));
        }
    }
    Value::Object(hours)
}

pub fn periods_of(hours: &Value) -> Vec<Value> {
    let days = days();
    let mut periods = Vec::new();
    for (i, day) in WEEKDAYS.iter().enumerate() {
        for span in hours.get(*day).and_then(Value::as_array).into_iter().flatten() {
            let opens = span["opens"].as_str().unwrap_or("");
            let closes = span["closes"].as_str().unwrap_or("");
            let close_day = span.get("closeDay").and_then(Value::as_str);
            let all_day = close_day.is_none() && opens == "00:00" && closes == "00:00";
            let overnight = !all_day && closes.encode_utf16().cmp(opens.encode_utf16()) != std::cmp::Ordering::Greater;
            let close = close_day.map_or_else(|| if overnight { days[(i + 1) % 7].clone() } else { days[i].clone() }, str::to_uppercase);
            periods.push(json!({
                "openDay": days[i],
                "openTime": time_of(opens),
                "closeDay": close,
                "closeTime": if all_day { json!({ "hours": 24, "minutes": 0 }) } else { time_of(closes) },
            }));
        }
    }
    periods
}

fn special_clock(time: Option<&Value>) -> String {
    let said = clock(time);
    if said == "24:00" { "00:00".into() } else { said }
}

fn special_of(special: Option<&Value>) -> Value {
    let mut by_date: super::live::Ordered<Vec<Value>> = super::live::Ordered::default();
    for p in obj(special.unwrap_or(&Value::Null)).get("specialHourPeriods").and_then(Value::as_array).into_iter().flatten() {
        let p = obj(p);
        let Some(date) = date_of(p.get("startDate")) else { continue };
        let spans = by_date.slot(&date);
        if p.get("closed") != Some(&json!(true)) {
            spans.push(json!({ "opens": special_clock(p.get("openTime")), "closes": special_clock(p.get("closeTime")) }));
        }
    }
    let mut out: Vec<(String, Vec<Value>)> = by_date.iter().map(|(date, spans)| (date.clone(), spans.clone())).collect();
    out.sort_by(|a, b| madops_base::collate::locale_compare(&a.0, &b.0));
    Value::Array(out.into_iter().map(|(date, spans)| json!({ "date": date, "spans": spans })).collect())
}

fn special_periods_of(special: &Value) -> Vec<Value> {
    let mut periods = Vec::new();
    for entry in special.as_array().into_iter().flatten() {
        let date = entry["date"].as_str().unwrap_or("");
        let part = |from: usize, to: usize| js_number_value(number(&json!(crate::objects::js_slice(date, from, Some(to)))));
        let start = json!({ "year": part(0, 4), "month": part(5, 7), "day": part(8, 10) });
        let spans = entry["spans"].as_array().cloned().unwrap_or_default();
        if spans.is_empty() {
            periods.push(json!({ "startDate": start, "closed": true }));
        }
        for span in &spans {
            let opens = span["opens"].as_str().unwrap_or("");
            let closes = span["closes"].as_str().unwrap_or("");
            let all_day = opens == "00:00" && closes == "00:00";
            periods.push(json!({ "startDate": start, "endDate": start, "openTime": time_of(opens), "closeTime": if all_day { json!({ "hours": 24, "minutes": 0 }) } else { time_of(closes) } }));
        }
    }
    periods
}

#[derive(Clone)]
struct Category {
    name: String,
    display_name: String,
}

fn categories_of(location: &Map<String, Value>) -> Vec<Category> {
    let c = obj(location.get("categories").unwrap_or(&Value::Null)).clone();
    let mut all = vec![c.get("primaryCategory").cloned().unwrap_or(Value::Null)];
    all.extend(c.get("additionalCategories").and_then(Value::as_array).cloned().unwrap_or_default());
    all.iter()
        .filter_map(|x| {
            let x = obj(x);
            Some(Category { name: x.get("name").and_then(|v| str(v))?.to_owned(), display_name: x.get("displayName").and_then(|v| str(v))?.to_owned() })
        })
        .collect()
}

fn name_of(reference: &str) -> String {
    match reference.find("locations/") {
        Some(at) => reference[at..].to_owned(),
        None => {
            let units = crate::objects::utf16_len(reference);
            crate::objects::js_slice(reference, units.saturating_sub(1), None)
        }
    }
}

fn bearer(token: &str) -> Vec<(String, String)> {
    vec![("authorization".into(), format!("Bearer {token}"))]
}

struct Read {
    location: Map<String, Value>,
    details: Value,
    pending_review: bool,
}

#[derive(Clone)]
pub struct GoogleProfile {
    google: GoogleLocations,
}

impl GoogleProfile {
    async fn read(&self, access: &str, reference: &str) -> Result<Read, CallError> {
        let mut c = Call::new(Method::Get, format!("{GOOGLE_INFO}/{}?{}", name_of(reference), search_string(&pairs(&[("readMask", READ.into())]))));
        c.headers = bearer(access);
        let location = self.google.location(c, "reading the location's details").await?;
        let mut c = Call::new(Method::Get, format!("{GOOGLE_V4}/{reference}/media?pageSize=100"));
        c.headers = bearer(access);
        let media = self.google.location(c, "reading the location's photos").await?;
        let photos: Vec<Value> = media
            .get("mediaItems")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|m| {
                let m = obj(m);
                let url = m.get("googleUrl").and_then(|v| str(v))?;
                let kind = obj(m.get("locationAssociation").unwrap_or(&Value::Null)).get("category").and_then(|v| str(v)).or_else(|| m.get("mediaFormat").and_then(|v| str(v))).unwrap_or("photo").to_lowercase();
                Some(json!({ "url": url, "kind": kind }))
            })
            .collect();
        let details = json!({
            "name": location.get("title").and_then(|v| str(v)).unwrap_or(""),
            "categories": categories_of(&location).iter().map(|c| c.display_name.clone()).collect::<Vec<_>>(),
            "hours": hours_of(location.get("regularHours")),
            "specialHours": special_of(location.get("specialHours")),
            "description": obj(location.get("profile").unwrap_or(&Value::Null)).get("description").and_then(|v| str(v)).unwrap_or(""),
            "phone": obj(location.get("phoneNumbers").unwrap_or(&Value::Null)).get("primaryPhone").and_then(|v| str(v)),
            "website": location.get("websiteUri").and_then(|v| str(v)),
            "photos": photos,
        });
        let pending_review = obj(location.get("metadata").unwrap_or(&Value::Null)).get("hasPendingEdits") == Some(&json!(true));
        Ok(Read { location, details, pending_review })
    }

    async fn category_ids(&self, access: &str, location: &Map<String, Value>, names: &[String]) -> Result<Vec<Category>, CallError> {
        let same = |a: &str, b: &str| js_trim(a).to_lowercase() == js_trim(b).to_lowercase();
        let held = categories_of(location);
        let mut out: Vec<Option<Category>> = names.iter().map(|n| held.iter().find(|c| same(&c.display_name, n)).cloned()).collect();
        if out.iter().any(Option::is_none) {
            let region = obj(location.get("storefrontAddress").unwrap_or(&Value::Null)).get("regionCode").and_then(|v| str(v)).unwrap_or("US").to_owned();
            let language = location.get("languageCode").and_then(|v| str(v)).unwrap_or("en").to_owned();
            let mut page: Option<String> = None;
            let mut i = 0;
            while i < 80 && out.iter().any(Option::is_none) {
                i += 1;
                let mut query = pairs(&[("regionCode", region.clone()), ("languageCode", language.clone()), ("view", "BASIC".into()), ("pageSize", "100".into())]);
                if let Some(page) = &page {
                    query.push(("pageToken".into(), page.clone()));
                }
                let mut c = Call::new(Method::Get, format!("{GOOGLE_INFO}/categories?{}", search_string(&query)));
                c.headers = bearer(access);
                let got = self.google.location(c, "reading Google's categories").await?;
                for c in got.get("categories").and_then(Value::as_array).into_iter().flatten() {
                    let c = obj(c);
                    let (Some(name), Some(display_name)) = (c.get("name").and_then(|v| str(v)), c.get("displayName").and_then(|v| str(v))) else { continue };
                    for (at, n) in names.iter().enumerate() {
                        if out[at].is_none() && same(display_name, n) {
                            out[at] = Some(Category { name: name.to_owned(), display_name: display_name.to_owned() });
                        }
                    }
                }
                page = got.get("nextPageToken").and_then(|v| str(v)).map(str::to_owned);
                if page.is_none() {
                    break;
                }
            }
        }
        if let Some(missing) = names.iter().enumerate().find(|(at, _)| out[*at].is_none()).map(|(_, n)| n) {
            return Err(trouble(TroubleKind::Refused, format!("Google has no category named \"{missing}\" for this location's country.")));
        }
        Ok(out.into_iter().flatten().collect())
    }

    pub async fn get(&self, reference: &str, location: &str) -> Value {
        let read: Result<Value, CallError> = async {
            let access = self.google.access(reference).await?;
            let Read { details, pending_review, .. } = self.read(&access, location).await?;
            Ok(json!({ "ok": true, "details": details, "pendingReview": pending_review }))
        }
        .await;
        read.unwrap_or_else(|error| refusal_of(&error, LABEL))
    }

    pub async fn update(&self, reference: &str, location: &str, change: &Value) -> Value {
        let changed: Result<Value, CallError> = async {
            let access = self.google.access(reference).await?;
            let Read { location: held, .. } = self.read(&access, location).await?;
            let mut body = Map::new();
            if let Some(name) = change.get("name") {
                body.insert("title".into(), name.clone());
            }
            if let Some(description) = change.get("description") {
                body.insert("profile".into(), json!({ "description": description }));
            }
            if let Some(website) = change.get("website") {
                body.insert("websiteUri".into(), if website.is_null() { json!("") } else { website.clone() });
            }
            if let Some(phone) = change.get("phone") {
                let mut numbers = obj(held.get("phoneNumbers").unwrap_or(&Value::Null)).clone();
                numbers.insert("primaryPhone".into(), if phone.is_null() { json!("") } else { phone.clone() });
                body.insert("phoneNumbers".into(), Value::Object(numbers));
            }
            if let Some(hours) = change.get("hours") {
                body.insert("regularHours".into(), json!({ "periods": periods_of(hours) }));
            }
            if let Some(special) = change.get("specialHours") {
                body.insert("specialHours".into(), json!({ "specialHourPeriods": special_periods_of(special) }));
            }
            if let Some(categories) = change.get("categories") {
                let names: Vec<String> = categories.as_array().into_iter().flatten().map(madops_base::z::value_string).collect();
                let ids = self.category_ids(&access, &held, &names).await?;
                let Some((primary, more)) = ids.split_first() else {
                    return Err(trouble(TroubleKind::Refused, "A business profile needs a primary category."));
                };
                body.insert("categories".into(), json!({ "primaryCategory": { "name": primary.name }, "additionalCategories": more.iter().map(|c| json!({ "name": c.name })).collect::<Vec<_>>() }));
            }
            let mask: Vec<String> = body.keys().cloned().collect();
            if !mask.is_empty() {
                let mut c = Call::new(Method::Patch, format!("{GOOGLE_INFO}/{}?{}", name_of(location), search_string(&pairs(&[("updateMask", mask.join(","))]))));
                c.headers = bearer(&access);
                c.json = Some(Value::Object(body));
                c.timeout_ms = Some(20_000);
                self.google.location(c, "the change").await?;
            }
            let after = self.read(&access, location).await?;
            Ok(json!({ "ok": true, "details": after.details, "pendingReview": after.pending_review }))
        }
        .await;
        changed.unwrap_or_else(|error| refusal_of(&error, LABEL))
    }
}

pub fn google_profile(google: GoogleLocations) -> GoogleProfile {
    GoogleProfile { google }
}
