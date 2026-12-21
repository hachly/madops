// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::Mutex;

use async_trait::async_trait;
use madops_base::Platform;
use madops_base::error::Error;
use madops_base::js::encode_uri_component;
use madops_base::json::stringify;
use serde_json::{Map, Value, json};

use super::http::{Ask, arr, ask_json, country, day, instant, num, obj, str_of};
use super::port::{FUNNELS, ImportSource, SourceError};

const PAGE: usize = 100;
const PER_CONTACT_PAGE: usize = 20;

fn version() -> Vec<(String, String)> {
    vec![("Version".into(), "2021-07-28".into())]
}

fn field_type(data_type: &str) -> Option<&'static str> {
    Some(match data_type {
        "TEXT" => "text",
        "LARGE_TEXT" | "TEXTBOX_LIST" => "long-text",
        "NUMERICAL" | "FLOAT" => "number",
        "MONETORY" | "MONETARY" => "money",
        "PHONE" => "phone",
        "EMAIL" => "email",
        "DATE" => "date",
        "SINGLE_OPTIONS" | "RADIO" => "single-choice",
        "MULTIPLE_OPTIONS" | "CHECKBOX" => "multiple-choice",
        _ => return None,
    })
}

const DND: [(&str, &str); 5] = [("SMS", "sms"), ("Email", "email"), ("Call", "call"), ("WhatsApp", "whatsapp"), ("FB", "facebook")];

fn booking(status: &str) -> &'static str {
    match status {
        "confirmed" => "confirmed",
        "showed" => "showed",
        "noshow" => "no-show",
        "cancelled" | "invalid" => "cancelled",
        _ => "booked",
    }
}

fn present<'a>(map: &'a Map<String, Value>, first: &str, second: &str) -> Option<&'a Value> {
    match map.get(first) {
        None | Some(Value::Null) => map.get(second),
        found => found,
    }
}

pub struct Funnels {
    platform: Platform,
    exchanged: Mutex<HashMap<String, (String, i64)>>,
}

pub fn funnel_crm_source(platform: Platform) -> Funnels {
    Funnels { platform, exchanged: Mutex::new(HashMap::new()) }
}

fn text_of(credential: &Value, key: &str) -> Option<String> {
    credential.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn business_of(credential: &Value) -> Result<String, SourceError> {
    text_of(credential, "businessId").ok_or_else(|| SourceError::Refusal(format!("Name the {} sub-account this key reads.", FUNNELS.title)))
}

fn address(c: &Map<String, Value>) -> Value {
    let a = [str_of(present(c, "address1", "address")), str_of(c.get("city")), str_of(c.get("state")), str_of(c.get("postalCode")), country(c.get("country"))];
    if a.iter().all(Option::is_none) {
        return Value::Null;
    }
    let [line1, city, region, postal, country] = a;
    json!({ "line1": line1, "city": city, "region": region, "postalCode": postal, "country": country })
}

fn field_values(list: Option<&Value>) -> Value {
    let mut out = Map::new();
    for item in arr(list) {
        let f = obj(Some(&item));
        let id = str_of(f.get("id"));
        let value = [f.get("value"), f.get("fieldValue"), f.get("field_value")].into_iter().find(|v| v.is_some_and(|v| !v.is_null())).flatten();
        if let (Some(id), Some(value)) = (id, value) {
            if value.as_str() != Some("") {
                out.insert(id, value.clone());
            }
        }
    }
    Value::Object(out)
}

fn contact_of(c: &Map<String, Value>) -> Option<Value> {
    let id = str_of(c.get("id"))?;
    let settings = obj(c.get("dndSettings"));
    let channels: Vec<&str> = DND.iter().filter(|(name, _)| str_of(obj(settings.get(*name)).get("status")).as_deref() == Some("active")).map(|(_, channel)| *channel).collect();
    let tags: Vec<String> = arr(c.get("tags")).iter().filter_map(Value::as_str).map(crate::util::js_trim).filter(|t| !t.is_empty()).map(str::to_owned).collect();
    Some(json!({
        "kind": "contact",
        "id": id,
        "firstName": str_of(present(c, "firstNameRaw", "firstName")),
        "lastName": str_of(present(c, "lastNameRaw", "lastName")),
        "email": str_of(c.get("email")),
        "phone": str_of(c.get("phone")),
        "companyName": str_of(c.get("companyName")),
        "companyId": str_of(c.get("businessId")),
        "tags": tags,
        "fields": field_values(c.get("customFields")),
        "ownerId": str_of(c.get("assignedTo")),
        "source": str_of(c.get("source")),
        "address": address(c),
        "dateOfBirth": day(c.get("dateOfBirth")),
        "timeZone": str_of(c.get("timezone")),
        "dnd": { "all": c.get("dnd") == Some(&Value::Bool(true)), "channels": channels },
        "createdAt": instant(c.get("dateAdded")),
    }))
}

fn parse_cursor(cursor: &str) -> Result<Value, SourceError> {
    serde_json::from_str(cursor).map_err(|e| SourceError::Other(Error::other(format!("SyntaxError: {e}"))))
}

fn cut(text: &str, units: usize) -> String {
    String::from_utf16_lossy(&text.encode_utf16().take(units).collect::<Vec<u16>>())
}

impl Funnels {
    async fn get(&self, token: &str, path: &str, query: Vec<(String, Option<String>)>) -> Result<Value, SourceError> {
        ask_json(&self.platform, &FUNNELS.base, path, token, Ask { headers: version(), query, ..Ask::default() }).await
    }

    async fn post(&self, token: &str, path: &str, json: Value) -> Result<Value, SourceError> {
        ask_json(&self.platform, &FUNNELS.base, path, token, Ask { method: Some("POST"), headers: version(), json: Some(json), ..Ask::default() }).await
    }

    async fn token_for(&self, credential: &Value) -> Result<String, SourceError> {
        let token = text_of(credential, "token").unwrap_or_default();
        let Some(parent) = text_of(credential, "parentId") else { return Ok(token) };
        let business = business_of(credential)?;
        let key = format!("{parent}:{business}:{token}");
        let now = self.platform.clock.now();
        if let Some((held, until)) = self.exchanged.lock().ok().and_then(|held| held.get(&key).cloned()) {
            if until > now {
                return Ok(held);
            }
        }
        let form = vec![("companyId".to_owned(), parent.clone()), ("locationId".to_owned(), business.clone())];
        let answer = obj(Some(&ask_json(&self.platform, &FUNNELS.base, "/oauth/locationToken", &token, Ask { method: Some("POST"), headers: version(), form: Some(form), ..Ask::default() }).await?));
        let Some(exchanged) = str_of(answer.get("access_token")) else {
            return Err(SourceError::Refusal(format!("{} gave no token for that sub-account to this key.", FUNNELS.title)));
        };
        let seconds = num(answer.get("expires_in")).unwrap_or(3600.0);
        let until = self.platform.clock.now() + ((seconds - 300.0).max(60.0) * 1000.0) as i64;
        if let Ok(mut held) = self.exchanged.lock() {
            held.insert(key, (exchanged.clone(), until));
        }
        Ok(exchanged)
    }

    async fn business(&self, credential: &Value) -> Result<(String, String, Option<String>), SourceError> {
        let id = business_of(credential)?;
        let token = self.token_for(credential).await?;
        let found = obj(obj(Some(&self.get(&token, &format!("/locations/{}", encode_uri_component(&id)), vec![]).await?)).get("location"));
        Ok((str_of(found.get("id")).unwrap_or_else(|| id.clone()), str_of(found.get("name")).unwrap_or_else(|| id.clone()), str_of(found.get("timezone"))))
    }

    async fn businesses(&self, token: &str, parent: &str) -> Result<Vec<Value>, SourceError> {
        let mut out = Vec::new();
        let mut skip = 0;
        while skip < 10_000 {
            let query = vec![("companyId".into(), Some(parent.to_owned())), ("limit".into(), Some(PAGE.to_string())), ("skip".into(), Some(skip.to_string()))];
            let listed = arr(obj(Some(&self.get(token, "/locations/search", query).await?)).get("locations"));
            for item in &listed {
                let l = obj(Some(item));
                if let Some(id) = str_of(l.get("id")) {
                    out.push(json!({ "id": id, "name": str_of(l.get("name")).unwrap_or_else(|| id.clone()) }));
                }
            }
            if listed.len() < PAGE {
                break;
            }
            skip += PAGE;
        }
        Ok(out)
    }

    async fn contacts(&self, credential: &Value, cursor: Option<&str>, size: usize) -> Result<(Vec<Value>, Option<String>), SourceError> {
        let token = self.token_for(credential).await?;
        let search_after = match cursor {
            None => None,
            Some(cursor) => Some(parse_cursor(cursor)?),
        };
        let mut ask = Map::new();
        ask.insert("locationId".into(), json!(business_of(credential)?));
        ask.insert("pageLimit".into(), json!(size));
        if let Some(after) = search_after {
            ask.insert("searchAfter".into(), after);
        }
        let answer = obj(Some(&self.post(&token, "/contacts/search", Value::Object(ask)).await?));
        let raw: Vec<Map<String, Value>> = arr(answer.get("contacts")).iter().map(|c| obj(Some(c))).collect();
        let after = raw.last().and_then(|last| last.get("searchAfter").cloned());
        let contacts = raw.iter().filter_map(contact_of).collect();
        let next = if raw.len() < size { None } else { after.map(|after| stringify(&after)) };
        Ok((contacts, next))
    }

    async fn per_contact(&self, credential: &Value, kind: &str, cursor: Option<&str>) -> Result<Value, SourceError> {
        let (contacts, next) = self.contacts(credential, cursor, PER_CONTACT_PAGE).await?;
        let token = self.token_for(credential).await?;
        let mut items = Vec::new();
        for contact in &contacts {
            let contact_id = contact.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
            let list = match kind {
                "appointment" => "appointments",
                "note" => "notes",
                _ => "tasks",
            };
            let answer = obj(Some(&self.get(&token, &format!("/contacts/{}/{list}", encode_uri_component(&contact_id)), vec![]).await?));
            match kind {
                "appointment" => {
                    for e in arr(answer.get("events")).iter().map(|e| obj(Some(e))) {
                        let (Some(id), Some(calendar_id), Some(starts_at)) = (str_of(e.get("id")), str_of(e.get("calendarId")), instant(e.get("startTime"))) else { continue };
                        let status = booking(&str_of(present(&e, "appointmentStatus", "status")).unwrap_or_else(|| "booked".into()).to_lowercase());
                        items.push(json!({ "kind": "appointment", "id": id, "calendarId": calendar_id, "contactId": contact_id, "title": str_of(e.get("title")), "startsAt": starts_at, "endsAt": instant(e.get("endTime")), "status": status }));
                    }
                }
                "note" => {
                    for n in arr(answer.get("notes")).iter().map(|n| obj(Some(n))) {
                        let (Some(id), Some(body)) = (str_of(n.get("id")), str_of(n.get("body"))) else { continue };
                        items.push(json!({ "kind": "note", "id": id, "body": body, "about": [{ "kind": "contact", "id": contact_id }], "ownerId": str_of(n.get("userId")), "at": instant(n.get("dateAdded")) }));
                    }
                }
                _ => {
                    for t in arr(answer.get("tasks")).iter().map(|t| obj(Some(t))) {
                        let Some(id) = str_of(t.get("id")) else { continue };
                        let Some(title) = str_of(t.get("title")).or_else(|| str_of(t.get("body"))) else { continue };
                        items.push(json!({
                            "kind": "task",
                            "id": id,
                            "title": cut(&title, 500),
                            "body": str_of(t.get("body")),
                            "dueAt": instant(t.get("dueDate")),
                            "done": t.get("completed") == Some(&Value::Bool(true)),
                            "ownerId": str_of(t.get("assignedTo")),
                            "about": [{ "kind": "contact", "id": contact_id }],
                        }));
                    }
                }
            }
        }
        Ok(json!({ "items": items, "next": next }))
    }

    async fn connect_inner(&self, credential: &Value) -> Result<Value, SourceError> {
        let parent = text_of(credential, "parentId");
        let business = text_of(credential, "businessId");
        if let (Some(parent), None) = (&parent, &business) {
            let choose = self.businesses(&text_of(credential, "token").unwrap_or_default(), parent).await?;
            if choose.is_empty() {
                return Ok(json!({ "ok": false, "reason": "This key reaches no sub-account of that parent account." }));
            }
            return Ok(json!({ "ok": true, "choose": choose }));
        }
        if business.is_none() {
            return Ok(json!({ "ok": false, "reason": format!("Give the id of the {} sub-account this key reads, or the parent account's id to choose one.", FUNNELS.title) }));
        }
        let (id, name, _) = self.business(credential).await?;
        Ok(json!({ "ok": true, "business": { "id": id, "name": name } }))
    }
}

#[async_trait]
impl ImportSource for Funnels {
    fn name(&self) -> &'static str {
        &FUNNELS.id
    }

    async fn connect(&self, credential: &Value) -> Result<Value, SourceError> {
        match self.connect_inner(credential).await {
            Err(SourceError::Refusal(reason)) => Ok(json!({ "ok": false, "reason": reason })),
            other => other,
        }
    }

    async fn setup(&self, credential: &Value) -> Result<Value, SourceError> {
        let token = self.token_for(credential).await?;
        let id = business_of(credential)?;
        let (found_id, found_name, time_zone) = self.business(credential).await?;
        let at = |key: &str| vec![(key.to_owned(), Some(id.clone()))];
        let users: Vec<Value> = arr(obj(Some(&self.get(&token, "/users/", at("locationId")).await?)).get("users"))
            .iter()
            .filter_map(|item| {
                let u = obj(Some(item));
                let user_id = str_of(u.get("id"))?;
                let joined = [str_of(u.get("firstName")), str_of(u.get("lastName"))].into_iter().flatten().collect::<Vec<_>>().join(" ");
                let name = str_of(u.get("name")).unwrap_or_else(|| if joined.is_empty() { user_id.clone() } else { joined });
                Some(json!({ "id": user_id, "name": name, "email": str_of(u.get("email")).map(|e| e.to_lowercase()) }))
            })
            .collect();
        let encoded = encode_uri_component(&id);
        let fields: Vec<Value> = arr(obj(Some(&self.get(&token, &format!("/locations/{encoded}/customFields"), vec![]).await?)).get("customFields"))
            .iter()
            .filter_map(|item| {
                let f = obj(Some(item));
                let (field_id, name) = (str_of(f.get("id"))?, str_of(f.get("name"))?);
                let kind = field_type(&str_of(f.get("dataType")).unwrap_or_default())?;
                let model = str_of(f.get("model"));
                let options: Vec<String> = arr(present(&f, "picklistOptions", "options"))
                    .iter()
                    .filter_map(|o| match o {
                        Value::Object(m) => str_of(present(m, "label", "value")),
                        other => str_of(Some(other)),
                    })
                    .collect();
                Some(json!({ "id": field_id, "object": if model.as_deref() == Some("opportunity") { "opportunity" } else { "contact" }, "name": name, "type": kind, "options": options }))
            })
            .collect();
        let pipelines: Vec<Value> = arr(obj(Some(&self.get(&token, "/opportunities/pipelines", at("locationId")).await?)).get("pipelines"))
            .iter()
            .filter_map(|item| {
                let p = obj(Some(item));
                let pipeline_id = str_of(p.get("id"))?;
                let mut stages: Vec<Map<String, Value>> = arr(p.get("stages")).iter().map(|s| obj(Some(s))).collect();
                stages.sort_by(|a, b| (num(a.get("position")).unwrap_or(0.0) - num(b.get("position")).unwrap_or(0.0)).partial_cmp(&0.0).unwrap_or(std::cmp::Ordering::Equal));
                let shown: Vec<Value> = stages
                    .iter()
                    .filter_map(|s| {
                        let stage_id = str_of(s.get("id"))?;
                        Some(json!({ "id": stage_id, "name": str_of(s.get("name")).unwrap_or_else(|| stage_id.clone()), "probability": null }))
                    })
                    .collect();
                Some(json!({ "id": pipeline_id, "name": str_of(p.get("name")).unwrap_or_else(|| pipeline_id.clone()), "stages": shown }))
            })
            .collect();
        let calendars: Vec<Value> = arr(obj(Some(&self.get(&token, "/calendars/", at("locationId")).await?)).get("calendars"))
            .iter()
            .filter_map(|item| {
                let c = obj(Some(item));
                let calendar_id = str_of(c.get("id"))?;
                let minutes = num(c.get("slotDuration"));
                let unit = str_of(c.get("slotDurationUnit"));
                let duration = minutes.map(|m| if unit.as_deref() == Some("hours") { m * 60.0 } else { m });
                Some(json!({ "id": calendar_id, "name": str_of(c.get("name")).unwrap_or_else(|| calendar_id.clone()), "timeZone": time_zone, "durationMinutes": duration }))
            })
            .collect();
        let custom_values: Vec<Value> = arr(obj(Some(&self.get(&token, &format!("/locations/{encoded}/customValues"), vec![]).await?)).get("customValues"))
            .iter()
            .filter_map(|item| {
                let v = obj(Some(item));
                let (value_id, name) = (str_of(v.get("id"))?, str_of(v.get("name"))?);
                Some(json!({ "id": value_id, "name": name, "value": v.get("value").and_then(Value::as_str).unwrap_or("") }))
            })
            .collect();
        let mut totals = Map::new();
        if let Some(counted) = num(obj(Some(&self.post(&token, "/contacts/search", json!({ "locationId": id, "pageLimit": 1 })).await?)).get("total")) {
            totals.insert("contact".into(), json!(counted));
        }
        Ok(json!({
            "business": { "id": found_id, "name": found_name },
            "currency": null,
            "users": users,
            "fields": fields,
            "pipelines": pipelines,
            "calendars": calendars,
            "customValues": custom_values,
            "kinds": ["company", "contact", "opportunity", "appointment", "note", "task"],
            "totals": totals,
        }))
    }

    async fn page(&self, credential: &Value, kind: &str, cursor: Option<&str>) -> Result<Value, SourceError> {
        let token = self.token_for(credential).await?;
        let id = business_of(credential)?;
        match kind {
            "company" => {
                if cursor.is_some() {
                    return Ok(json!({ "items": [], "next": null }));
                }
                let items: Vec<Value> = arr(obj(Some(&self.get(&token, "/businesses/", vec![("locationId".into(), Some(id.clone()))]).await?)).get("businesses"))
                    .iter()
                    .filter_map(|item| {
                        let b = obj(Some(item));
                        let (company_id, name) = (str_of(b.get("id"))?, str_of(b.get("name"))?);
                        Some(json!({ "kind": "company", "id": company_id, "name": name, "domain": str_of(b.get("website")), "phone": str_of(b.get("phone")), "email": str_of(b.get("email")), "address": address(&b), "fields": {}, "ownerId": null }))
                    })
                    .collect();
                Ok(json!({ "items": items, "next": null }))
            }
            "contact" => {
                let (contacts, next) = self.contacts(credential, cursor, PAGE).await?;
                Ok(json!({ "items": contacts, "next": next }))
            }
            "opportunity" => {
                let after = match cursor {
                    None => None,
                    Some(cursor) => Some(parse_cursor(cursor)?),
                };
                let mut query = vec![("location_id".to_owned(), Some(id.clone())), ("limit".to_owned(), Some(PAGE.to_string()))];
                if let Some(after) = &after {
                    query.push(("startAfter".into(), str_of(after.get("startAfter"))));
                    query.push(("startAfterId".into(), str_of(after.get("startAfterId"))));
                }
                let answer = obj(Some(&self.get(&token, "/opportunities/search", query).await?));
                let raw: Vec<Map<String, Value>> = arr(answer.get("opportunities")).iter().map(|o| obj(Some(o))).collect();
                let items: Vec<Value> = raw
                    .iter()
                    .filter_map(|o| {
                        let (opp_id, pipeline_id, stage_id) = (str_of(o.get("id"))?, str_of(o.get("pipelineId"))?, str_of(o.get("pipelineStageId"))?);
                        let status = str_of(o.get("status"));
                        let status = match status.as_deref() {
                            Some(s @ ("won" | "lost" | "abandoned")) => s.to_owned(),
                            _ => "open".to_owned(),
                        };
                        Some(json!({
                            "kind": "opportunity",
                            "id": opp_id,
                            "name": str_of(o.get("name")).unwrap_or_else(|| opp_id.clone()),
                            "pipelineId": pipeline_id,
                            "stageId": stage_id,
                            "status": status,
                            "value": num(o.get("monetaryValue")),
                            "currency": null,
                            "contactId": str_of(o.get("contactId")).or_else(|| str_of(obj(o.get("contact")).get("id"))),
                            "companyId": null,
                            "ownerId": str_of(o.get("assignedTo")),
                            "closeDate": null,
                            "fields": field_values(o.get("customFields")),
                            "createdAt": instant(o.get("createdAt")),
                        }))
                    })
                    .collect();
                let meta = obj(answer.get("meta"));
                let next = match meta.get("startAfterId") {
                    _ if raw.len() < PAGE => Value::Null,
                    None | Some(Value::Null) => Value::Null,
                    Some(after_id) => {
                        let mut cursor = Map::new();
                        if let Some(after) = meta.get("startAfter") {
                            cursor.insert("startAfter".into(), after.clone());
                        }
                        cursor.insert("startAfterId".into(), after_id.clone());
                        json!(stringify(&Value::Object(cursor)))
                    }
                };
                Ok(json!({ "items": items, "next": next }))
            }
            _ => self.per_contact(credential, kind, cursor).await,
        }
    }
}
