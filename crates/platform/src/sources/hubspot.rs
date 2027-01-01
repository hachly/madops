// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::Mutex;

use async_trait::async_trait;
use madops_base::Platform;
use serde_json::{Map, Value, json};

use super::http::{Ask, arr, ask_json, country, day, domain, instant, num, obj, plain_text, str_of};
use super::port::{HUBSPOT, ImportSource, SourceError, lacks};

const PAGE: i64 = 100;
const ZONE: &str = "UTC";

struct Listed {
    path: &'static str,
    props: &'static [&'static str],
    with: &'static [&'static str],
}

fn listed(kind: &str) -> Listed {
    match kind {
        "company" => Listed { path: "companies", props: &["name", "domain", "phone", "address", "city", "state", "zip", "country", "hubspot_owner_id"], with: &[] },
        "contact" => Listed {
            path: "contacts",
            props: &["email", "firstname", "lastname", "phone", "mobilephone", "company", "address", "city", "state", "zip", "country", "date_of_birth", "hs_timezone", "hubspot_owner_id", "hs_email_optout", "hs_additional_emails", "lifecyclestage", "createdate"],
            with: &["companies"],
        },
        "opportunity" => Listed {
            path: "deals",
            props: &["dealname", "amount", "deal_currency_code", "pipeline", "dealstage", "closedate", "hubspot_owner_id", "hs_is_closed", "hs_is_closed_won", "createdate"],
            with: &["contacts", "companies"],
        },
        "note" => Listed { path: "notes", props: &["hs_note_body", "hs_timestamp", "hubspot_owner_id"], with: &["contacts", "companies", "deals"] },
        _ => Listed { path: "tasks", props: &["hs_task_subject", "hs_task_body", "hs_task_status", "hs_timestamp", "hubspot_owner_id"], with: &["contacts", "companies", "deals"] },
    }
}

fn with_fields(object: &str) -> &'static str {
    match object {
        "contact" => "contacts",
        "company" => "companies",
        _ => "deals",
    }
}

fn field_type(p: &Map<String, Value>) -> Option<&'static str> {
    let kind = str_of(p.get("type"));
    let input = str_of(p.get("fieldType"));
    match kind.as_deref() {
        Some("enumeration") => Some(match input.as_deref() {
            Some("checkbox") => "multiple-choice",
            Some("booleancheckbox") => "checkbox",
            _ => "single-choice",
        }),
        Some("bool") => Some("checkbox"),
        Some("number") => Some(if p.get("showCurrencySymbol") == Some(&Value::Bool(true)) { "money" } else { "number" }),
        Some("date") => Some("date"),
        Some("datetime") => Some("datetime"),
        _ if kind.as_deref() == Some("phone_number") || input.as_deref() == Some("phonenumber") => Some("phone"),
        Some("string") if input.as_deref() == Some("file") => None,
        Some("string") => Some(if matches!(input.as_deref(), Some("textarea" | "html")) { "long-text" } else { "text" }),
        _ => None,
    }
}

const COMMON: [&str; 10] = ["jobtitle", "website", "hs_lead_status", "industry", "numberofemployees", "annualrevenue", "description", "dealtype", "closed_lost_reason", "salutation"];

const OPT_OUT: &str = "hs_email_optout";

fn one_type(property: &str) -> bool {
    property.strip_prefix(OPT_OUT).and_then(|rest| rest.strip_prefix('_')).is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
}

fn opted_out(mark: &Value) -> bool {
    mark == &Value::Bool(true) || str_of(Some(mark)).is_some_and(|mark| !mark.eq_ignore_ascii_case("false"))
}

pub struct Hubspot {
    platform: Platform,
    properties: Mutex<HashMap<String, Vec<Value>>>,
}

pub fn hubspot_source(platform: Platform) -> Hubspot {
    Hubspot { platform, properties: Mutex::new(HashMap::new()) }
}

fn query(pairs: &[(&str, Option<String>)]) -> Vec<(String, Option<String>)> {
    pairs.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect()
}

fn address(p: &Map<String, Value>) -> Value {
    let a = [str_of(p.get("address")), str_of(p.get("city")), str_of(p.get("state")), str_of(p.get("zip")), country(p.get("country"))];
    if a.iter().all(Option::is_none) {
        return Value::Null;
    }
    let [line1, city, region, postal, country] = a;
    json!({ "line1": line1, "city": city, "region": region, "postalCode": postal, "country": country })
}

fn associated(o: &Map<String, Value>, list: &str) -> Vec<String> {
    arr(obj(obj(o.get("associations")).get(list)).get("results")).iter().filter_map(|r| str_of(obj(Some(r)).get("id"))).collect()
}

fn refs(o: &Map<String, Value>) -> Vec<Value> {
    let mut out: Vec<Value> = associated(o, "contacts").into_iter().map(|id| json!({ "kind": "contact", "id": id })).collect();
    out.extend(associated(o, "companies").into_iter().map(|id| json!({ "kind": "company", "id": id })));
    out.extend(associated(o, "deals").into_iter().map(|id| json!({ "kind": "opportunity", "id": id })));
    out
}

fn field_values(p: &Map<String, Value>, fields: &[Value]) -> Value {
    let mut out = Map::new();
    for f in fields {
        let id = f.get("id").and_then(Value::as_str).unwrap_or("");
        let value = match p.get(id) {
            None | Some(Value::Null) => continue,
            Some(Value::String(s)) if s.is_empty() => continue,
            Some(value) => value,
        };
        let labels = obj(f.get("labels"));
        let label = |v: &str| labels.get(v).cloned().unwrap_or_else(|| json!(v));
        let shown = match (f.get("type").and_then(Value::as_str), value) {
            (Some("multiple-choice"), Value::String(s)) => s.split(';').filter(|v| !v.is_empty()).map(label).collect(),
            (Some("single-choice"), Value::String(s)) => label(s),
            _ => value.clone(),
        };
        out.insert(id.to_owned(), shown);
    }
    Value::Object(out)
}

fn object_of(kind: &str, o: &Map<String, Value>, fields: &[Value]) -> Result<Option<Value>, SourceError> {
    let Some(id) = str_of(o.get("id")) else { return Ok(None) };
    let p = obj(o.get("properties"));
    let s = |key: &str| str_of(p.get(key));
    Ok(match kind {
        "company" => {
            let Some(name) = s("name").or_else(|| s("domain")) else { return Ok(None) };
            let website = domain(p.get("domain"));
            Some(json!({ "kind": "company", "id": id, "name": name, "domain": website.as_ref().ok(), "website": website.as_ref().err(), "phone": s("phone"), "email": null, "address": address(&p), "fields": field_values(&p, fields), "ownerId": s("hubspot_owner_id") }))
        }
        "contact" => {
            let dnd: Vec<&str> = if p.get(OPT_OUT).is_some_and(opted_out) {
                vec!["email"]
            } else if p.iter().any(|(name, value)| one_type(name) && opted_out(value)) {
                vec!["email:marketing"]
            } else {
                vec![]
            };
            Some(json!({
                "kind": "contact",
                "id": id,
                "firstName": s("firstname"),
                "lastName": s("lastname"),
                "email": s("email"),
                "phone": s("phone").or_else(|| s("mobilephone")),
                "emails": s("hs_additional_emails").iter().flat_map(|all| all.split(';')).map(|e| json!({ "value": e })).collect::<Vec<_>>(),
                "phones": s("phone").and(s("mobilephone")).map(|p| json!({ "value": p, "label": "Mobile" })).into_iter().collect::<Vec<_>>(),
                "type": s("lifecyclestage").filter(|stage| matches!(&**stage, "customer" | "evangelist")).map(|_| "customer"),
                "companyName": s("company"),
                "companyIds": associated(o, "companies"),
                "tags": [],
                "fields": field_values(&p, fields),
                "ownerId": s("hubspot_owner_id"),
                "source": null,
                "address": address(&p),
                "dateOfBirth": day(p.get("date_of_birth")),
                "timeZone": s("hs_timezone").map(|zone| zone.replace("_slash_", "/")),
                "dnd": { "all": false, "channels": dnd },
                "createdAt": instant(p.get("createdate"), ZONE),
            }))
        }
        "opportunity" => {
            let (Some(pipeline_id), Some(stage_id)) = (s("pipeline"), s("dealstage")) else { return Ok(None) };
            let won = s("hs_is_closed_won").as_deref() == Some("true");
            let closed = s("hs_is_closed").as_deref() == Some("true");
            Some(json!({
                "kind": "opportunity",
                "id": id,
                "name": s("dealname").unwrap_or_else(|| id.clone()),
                "pipelineId": pipeline_id,
                "stageId": stage_id,
                "status": if won { "won" } else if closed { "lost" } else { "open" },
                "value": num(p.get("amount")),
                "currency": s("deal_currency_code"),
                "contactId": associated(o, "contacts").first(),
                "companyId": associated(o, "companies").first(),
                "ownerId": s("hubspot_owner_id"),
                "closeDate": day(p.get("closedate")),
                "closedAt": instant(p.get("closedate"), ZONE),
                "fields": field_values(&p, fields),
                "createdAt": instant(p.get("createdate"), ZONE),
            }))
        }
        "note" => {
            let Some(html) = s("hs_note_body") else { return Ok(None) };
            let body = plain_text(&html)?;
            if body.is_empty() {
                return Ok(None);
            }
            Some(json!({ "kind": "note", "id": id, "body": body, "about": refs(o), "ownerId": s("hubspot_owner_id"), "at": instant(p.get("hs_timestamp"), ZONE) }))
        }
        _ => {
            let Some(title) = s("hs_task_subject") else { return Ok(None) };
            let body = match s("hs_task_body") {
                Some(body) => Some(plain_text(&body)?),
                None => None,
            };
            let cut = String::from_utf16_lossy(&title.encode_utf16().take(500).collect::<Vec<u16>>());
            Some(json!({
                "kind": "task",
                "id": id,
                "title": cut,
                "body": body,
                "dueAt": instant(p.get("hs_timestamp"), ZONE),
                "done": s("hs_task_status").as_deref() == Some("COMPLETED"),
                "ownerId": s("hubspot_owner_id"),
                "about": refs(o),
            }))
        }
    })
}

impl Hubspot {
    async fn get(&self, token: &str, path: &str, query: Vec<(String, Option<String>)>) -> Result<Value, SourceError> {
        ask_json(&self.platform, &HUBSPOT.base, path, token, Ask { query, ..Ask::default() }).await
    }

    async fn account(&self, token: &str) -> Result<(String, String, Option<String>), SourceError> {
        let details = obj(Some(&self.get(token, "/account-info/v3/details", vec![]).await?));
        let id = str_of(details.get("portalId")).unwrap_or_else(|| "hubspot".into());
        Ok((id.clone(), format!("HubSpot {id}"), str_of(details.get("companyCurrency"))))
    }

    async fn properties(&self, token: &str, object: &str) -> Result<Vec<Value>, SourceError> {
        let key = format!("{token}:{object}");
        if let Some(held) = self.properties.lock().ok().and_then(|held| held.get(&key).cloned()) {
            return Ok(held);
        }
        let answer = self.get(token, &format!("/crm/v3/properties/{}", with_fields(object)), vec![]).await?;
        let found = arr(obj(Some(&answer)).get("results"));
        if let Ok(mut held) = self.properties.lock() {
            held.insert(key, found.clone());
        }
        Ok(found)
    }

    async fn fields(&self, token: &str, object: &str) -> Result<Vec<Value>, SourceError> {
        let mut fields = Vec::new();
        for item in self.properties(token, object).await? {
            let p = obj(Some(&item));
            let name = str_of(p.get("name"));
            let label = str_of(p.get("label")).or_else(|| name.clone());
            let kind = field_type(&p);
            let (Some(name), Some(label)) = (name, label) else { continue };
            if (p.get("hubspotDefined") == Some(&Value::Bool(true)) && !COMMON.contains(&&*name)) || p.get("calculated") == Some(&Value::Bool(true)) {
                continue;
            }
            let labels: Vec<(String, String)> = arr(p.get("options"))
                .iter()
                .map(|o| obj(Some(o)))
                .filter_map(|o| {
                    let value = str_of(o.get("value"));
                    let label = str_of(o.get("label")).or_else(|| value.clone())?;
                    Some((value.unwrap_or_else(|| label.clone()), label))
                })
                .collect();
            let options: Vec<&String> = labels.iter().map(|(_, label)| label).collect();
            fields.push(json!({ "id": name, "object": object, "name": label, "type": kind, "options": options, "labels": labels.iter().cloned().collect::<HashMap<_, _>>() }));
        }
        Ok(fields)
    }
}

fn token_of(credential: &Value) -> String {
    credential.get("token").and_then(Value::as_str).unwrap_or("").to_owned()
}

#[async_trait]
impl ImportSource for Hubspot {
    fn name(&self) -> &'static str {
        &HUBSPOT.id
    }

    async fn connect(&self, credential: &Value) -> Result<Value, SourceError> {
        match self.account(&token_of(credential)).await {
            Ok((id, name, _)) => Ok(json!({ "ok": true, "business": { "id": id, "name": name } })),
            Err(SourceError::Refusal(reason)) => Ok(json!({ "ok": false, "reason": reason })),
            Err(SourceError::Lacks(permission)) => Ok(json!({ "ok": false, "reason": lacks(&permission) })),
            Err(error) => Err(error),
        }
    }

    async fn setup(&self, credential: &Value) -> Result<Value, SourceError> {
        let token = token_of(credential);
        let (id, name, currency) = self.account(&token).await?;
        let mut users: Vec<Value> = Vec::new();
        let mut after: Option<String> = None;
        loop {
            let answer = obj(Some(&self.get(&token, "/crm/v3/owners/", query(&[("limit", Some(PAGE.to_string())), ("after", after.clone())])).await?));
            for item in arr(answer.get("results")) {
                let u = obj(Some(&item));
                let Some(uid) = str_of(u.get("id")) else { continue };
                let email = str_of(u.get("email")).map(|e| e.to_lowercase());
                let joined = [str_of(u.get("firstName")), str_of(u.get("lastName"))].into_iter().flatten().collect::<Vec<_>>().join(" ");
                let shown = if !joined.is_empty() { joined } else { email.clone().filter(|e| !e.is_empty()).unwrap_or_else(|| uid.clone()) };
                users.push(json!({ "id": uid, "name": shown, "email": email }));
            }
            after = str_of(obj(obj(answer.get("paging")).get("next")).get("after"));
            if after.is_none() {
                break;
            }
        }
        let mut fields = self.fields(&token, "contact").await?;
        fields.extend(self.fields(&token, "company").await?);
        fields.extend(self.fields(&token, "opportunity").await?);
        let mut pipelines = Vec::new();
        for item in arr(obj(Some(&self.get(&token, "/crm/v3/pipelines/deals", vec![]).await?)).get("results")) {
            let p = obj(Some(&item));
            let Some(pid) = str_of(p.get("id")) else { continue };
            let mut stages: Vec<Map<String, Value>> = arr(p.get("stages")).iter().map(|s| obj(Some(s))).collect();
            stages.sort_by(|a, b| (num(a.get("displayOrder")).unwrap_or(0.0) - num(b.get("displayOrder")).unwrap_or(0.0)).partial_cmp(&0.0).unwrap_or(std::cmp::Ordering::Equal));
            let shown: Vec<Value> = stages
                .iter()
                .filter_map(|s| {
                    let stage_id = str_of(s.get("id"))?;
                    let probability = num(obj(s.get("metadata")).get("probability"));
                    Some(json!({ "id": stage_id, "name": str_of(s.get("label")).unwrap_or_else(|| stage_id.clone()), "probability": probability.map(|p| (p * 100.0 + 0.5).floor()) }))
                })
                .collect();
            pipelines.push(json!({ "id": pid, "name": str_of(p.get("label")).unwrap_or_else(|| pid.clone()), "stages": shown }));
        }
        let kinds = ["company", "contact", "opportunity", "note", "task"];
        let mut unread = Vec::new();
        for kind in kinds {
            if let Err(SourceError::Lacks(permission)) = self.get(&token, &format!("/crm/v3/objects/{}", listed(kind).path), query(&[("limit", Some("1".to_owned()))])).await {
                unread.push(json!({ "kind": kind, "permission": permission }));
            }
        }
        Ok(json!({
            "business": { "id": id, "name": name },
            "currency": currency,
            "users": users,
            "fields": fields,
            "pipelines": pipelines,
            "calendars": [],
            "customValues": [],
            "kinds": kinds,
            "totals": {},
            "unread": unread,
        }))
    }

    async fn page(&self, credential: &Value, kind: &str, cursor: Option<&str>) -> Result<Value, SourceError> {
        if kind == "appointment" {
            return Ok(json!({ "items": [], "next": null }));
        }
        let token = token_of(credential);
        if cursor.is_none()
            && let Ok(mut held) = self.properties.lock()
        {
            held.remove(&format!("{token}:{kind}"));
        }
        let object = listed(kind);
        let fields = if matches!(kind, "company" | "contact" | "opportunity") { self.fields(&token, kind).await? } else { Vec::new() };
        let mut props: Vec<String> = object.props.iter().map(|p| (*p).to_owned()).collect();
        props.extend(fields.iter().filter_map(|f| f.get("id").and_then(Value::as_str)).map(str::to_owned));
        if kind == "contact" {
            props.extend(self.properties(&token, kind).await?.iter().filter_map(|p| str_of(p.get("name"))).filter(|name| one_type(name)));
        }
        let mut asked = query(&[("limit", Some(PAGE.to_string())), ("after", cursor.map(str::to_owned)), ("properties", Some(props.join(",")))]);
        if !object.with.is_empty() {
            asked.push(("associations".into(), Some(object.with.join(","))));
        }
        asked.push(("archived".into(), Some("false".into())));
        let answer = obj(Some(&self.get(&token, &format!("/crm/v3/objects/{}", object.path), asked).await?));
        let mut items = Vec::new();
        for item in arr(answer.get("results")) {
            if let Some(made) = object_of(kind, &obj(Some(&item)), &fields)? {
                items.push(made);
            }
        }
        Ok(json!({ "items": items, "next": str_of(obj(obj(answer.get("paging")).get("next")).get("after")) }))
    }
}
