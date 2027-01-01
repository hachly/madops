// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::time::{Duration, Instant};

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use madops_base::Platform;
use madops_base::error::Error;
use madops_base::js::{date_parse, encode_uri_component};
use madops_base::json::{iso_ms, stringify};
use madops_base::shared::wall_clock::is_time_zone;
use serde_json::{Map, Value, json};

use super::http::{Ask, arr, ask_file, ask_json, country, day, domain, instant, num, obj, str_of, written};
use super::port::{FUNNELS, ImportSource, RECORDINGS, SourceError, lacks};
use madops_base::json::string_of as text_of;

const PAGE: usize = 100;
const PER_CONTACT_PAGE: usize = 20;
const FIRST_APPOINTMENT: i64 = 1_514_764_800_000;
const MONTH: i64 = 30 * 86_400_000;
const MONTHS_PER_PAGE: usize = 12;
const APPOINTMENTS_AHEAD: i64 = 24 * MONTH;
const CALL: Duration = Duration::from_millis(110);
const PLACE_LIFE: i64 = 100_000;
const EMAILS: usize = 40;
const TOO_OFTEN: &str = "The source answered 429";
const TRIES: i64 = 3;
const RECORDING_BYTES: usize = 64 * 1024 * 1024;

fn permission(path: &str) -> &'static str {
    match path.trim_matches('/') {
        "businesses" => "View Businesses",
        "calendars" => "View Calendars",
        "calendars/events" => "View Calendar Events",
        "users" => "View Users",
        p if p.starts_with("conversations") => "View Conversation Messages",
        p if p.starts_with("opportunities") => "View Opportunities",
        p if p.ends_with("/customFields") => "View Custom Fields",
        p if p.ends_with("/customValues") => "View Custom Values",
        p if p.starts_with("locations") => "View Locations",
        _ => "View Contacts",
    }
}

fn newest() -> Vec<(String, String)> {
    vec![("Version".into(), "v4".into())]
}

fn version() -> Vec<(String, String)> {
    vec![("Version".into(), "2021-07-28".into())]
}

fn field_type(data_type: &str) -> Option<&'static str> {
    Some(match data_type {
        "TEXT" | "TIME" => "text",
        "LARGE_TEXT" | "TEXTBOX_LIST" | "RICH_TEXT" => "long-text",
        "NUMERICAL" | "FLOAT" => "number",
        "MONETORY" | "MONETARY" => "money",
        "PHONE" => "phone",
        "EMAIL" => "email",
        "DATE" => "date",
        "DATE_TIME" => "datetime",
        "URL" => "link",
        "SINGLE_OPTIONS" | "RADIO" => "single-choice",
        "MULTIPLE_OPTIONS" | "CHECKBOX" => "multiple-choice",
        _ => return None,
    })
}

fn stopped_channel(name: &str) -> Option<&'static str> {
    match name.to_ascii_lowercase().as_str() {
        "all" => Some("all"),
        "sms" | "rcs" => Some("sms"),
        "email" => Some("email"),
        "call" | "voicemail" => Some("call"),
        "whatsapp" => Some("whatsapp"),
        "gmb" => None,
        _ => Some("facebook"),
    }
}

fn stopped(setting: &Value) -> bool {
    match setting {
        Value::Null | Value::Bool(false) => false,
        Value::Object(o) if o.is_empty() => false,
        set => !str_of(set.get("status")).is_some_and(|status| status.eq_ignore_ascii_case("inactive")),
    }
}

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
}

pub fn funnel_crm_source(platform: Platform) -> Funnels {
    Funnels { platform }
}

fn token_of(credential: &Value) -> String {
    text_of(credential, "token").unwrap_or_default()
}

fn own_path(credential: &Value) -> Result<String, SourceError> {
    Ok(format!("/locations/{}", encode_uri_component(&business_of(credential)?)))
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
        let value = ["value", "fieldValue", "field_value", "fieldValueString", "fieldValueNumber", "fieldValueDate", "fieldValueArray"].iter().find_map(|name| f.get(*name).filter(|v| !v.is_null()));
        if let (Some(id), Some(value)) = (id, value) {
            if value.as_str() != Some("") {
                out.insert(id, value.clone());
            }
        }
    }
    Value::Object(out)
}

fn left(item: &Map<String, Value>, names: &[(&str, &'static str)]) -> Vec<&'static str> {
    names.iter().filter(|(key, _)| str_of(item.get(*key)).is_some() || !arr(item.get(*key)).is_empty()).map(|(_, name)| *name).collect()
}

fn contact_of(c: &Map<String, Value>, zone: &str) -> Option<Value> {
    let id = str_of(c.get("id"))?;
    let mut channels: Vec<&str> = obj(c.get("dndSettings")).iter().filter(|(_, setting)| stopped(setting)).filter_map(|(name, _)| stopped_channel(name)).collect();
    channels.sort_unstable();
    channels.dedup();
    let all = !matches!(c.get("dnd"), None | Some(Value::Null | Value::Bool(false)));
    let tags: Vec<String> = arr(c.get("tags")).iter().filter_map(Value::as_str).map(crate::util::js_trim).filter(|t| !t.is_empty()).map(str::to_owned).collect();
    Some(json!({
        "kind": "contact",
        "id": id,
        "firstName": str_of(present(c, "firstNameRaw", "firstName")),
        "lastName": str_of(present(c, "lastNameRaw", "lastName")),
        "email": str_of(c.get("email")),
        "phone": str_of(c.get("phone")),
        "emails": arr(c.get("additionalEmails")).iter().filter_map(|e| str_of(obj(Some(e)).get("email")).or_else(|| str_of(Some(e)))).map(|e| json!({ "value": e })).collect::<Vec<_>>(),
        "phones": arr(c.get("additionalPhones")).iter().filter_map(|p| {
            let of = obj(Some(p));
            Some(json!({ "value": str_of(of.get("phone")).or_else(|| str_of(Some(p)))?, "label": str_of(of.get("phoneLabel")) }))
        }).collect::<Vec<_>>(),
        "type": str_of(c.get("type")),
        "companyName": str_of(c.get("companyName")),
        "companyIds": str_of(c.get("businessId")).into_iter().collect::<Vec<_>>(),
        "tags": tags,
        "fields": field_values(c.get("customFields")),
        "ownerId": str_of(c.get("assignedTo")),
        "source": str_of(c.get("source")),
        "address": address(c),
        "dateOfBirth": day(c.get("dateOfBirth")),
        "timeZone": str_of(c.get("timezone")),
        "dnd": { "all": all, "channels": channels },
        "createdAt": instant(c.get("dateAdded"), zone),
    }))
}

fn channel_of(message_type: &str) -> Option<&'static str> {
    let kinds = [("EMAIL", "email"), ("WHATSAPP", "whatsapp"), ("FACEBOOK", "facebook"), ("INSTAGRAM", "instagram"), ("CHAT", "live-chat"), ("SMS", "sms"), ("RCS", "sms")];
    kinds.iter().find(|(name, _)| message_type.contains(name) && !message_type.contains("ACTIVITY") && !message_type.contains("INFO")).map(|(_, channel)| *channel)
}

fn is_call(message_type: &str) -> bool {
    ["CALL", "VOICEMAIL"].iter().any(|name| message_type.contains(name))
}

fn direction(m: &Map<String, Value>) -> &'static str {
    if str_of(m.get("direction")).as_deref() == Some("outbound") { "outbound" } else { "inbound" }
}

fn lost(m: &Map<String, Value>) -> Option<&'static str> {
    match str_of(m.get("status")).as_deref() {
        _ if direction(m) == "inbound" => None,
        Some("scheduled" | "pending" | "queued") => Some("unsent"),
        Some("failed" | "undelivered" | "opt_out") => Some("failed"),
        _ => None,
    }
}

fn mail_address(given: &str) -> &str {
    given.rsplit_once('<').map_or(given, |(_, rest)| rest.trim_end_matches('>')).trim()
}

fn mail_addresses(value: Option<&Value>) -> Vec<String> {
    let one = str_of(value).into_iter();
    arr(value).iter().filter_map(|a| str_of(Some(a))).chain(one).map(|a| mail_address(&a).to_owned()).collect()
}

fn message_of(m: &Map<String, Value>, zone: &str) -> Result<Option<Value>, SourceError> {
    let message_type = str_of(m.get("messageType")).unwrap_or_default();
    if message_type.contains("INTERNAL") {
        return Ok(Some(json!({ "kind": "message", "id": str_of(m.get("id")), "lost": "internal" })));
    }
    let (Some(id), Some(channel)) = (str_of(m.get("id")), channel_of(&message_type)) else { return Ok(None) };
    let files = arr(m.get("attachments")).iter().filter_map(|file| str_of(Some(file))).collect::<Vec<_>>();
    let words = str_of(m.get("body")).map(|body| written(&body)).transpose()?;
    Ok(Some(json!({
        "kind": "message", "id": id, "contactId": str_of(m.get("contactId")), "channel": channel, "direction": direction(m), "lost": lost(m),
        "from": str_of(m.get("from")), "to": str_of(m.get("to")).into_iter().collect::<Vec<_>>(),
        "body": words.into_iter().chain(files).collect::<Vec<_>>().join("\n"), "at": instant(m.get("dateAdded"), zone),
    })))
}

fn email_of(m: &Map<String, Value>, zone: &str) -> Result<Option<Value>, SourceError> {
    let Some(id) = str_of(m.get("id")) else { return Ok(None) };
    let body = str_of(m.get("body")).unwrap_or_default();
    let words = written(&body)?;
    let files = arr(m.get("attachments")).iter().filter_map(|file| str_of(Some(file))).collect::<Vec<_>>();
    Ok(Some(json!({
        "kind": "message", "id": id, "contactId": str_of(m.get("contactId")), "channel": "email", "direction": direction(m), "lost": lost(m),
        "from": str_of(m.get("from")).map(|from| mail_address(&from).to_owned()), "to": mail_addresses(m.get("to")), "cc": mail_addresses(m.get("cc")), "bcc": mail_addresses(m.get("bcc")),
        "subject": str_of(m.get("subject")), "html": (words != body).then_some(body), "body": std::iter::once(words).chain(files).collect::<Vec<_>>().join("\n"), "at": instant(m.get("dateAdded"), zone),
    })))
}

fn unread(recording: bool, id: &str) -> Value {
    json!({ "kind": if recording { RECORDINGS } else { "message" }, "id": id, "lost": "unread" })
}

fn call_of(m: &Map<String, Value>, zone: &str) -> Option<Value> {
    let call = obj(obj(m.get("meta")).get("call"));
    let seconds = num(call.get("duration")).filter(|s| *s >= 0.0).map(|s| s.round() as i64);
    let status = str_of(call.get("status")).or_else(|| str_of(m.get("status"))).unwrap_or_default();
    let voicemail = status == "voicemail" || str_of(m.get("messageType")).is_some_and(|t| t.contains("VOICEMAIL"));
    let result = match status.as_str() {
        _ if voicemail => "voicemail",
        "completed" | "answered" => "answered",
        "busy" => "busy",
        "failed" => "failed",
        _ if seconds.unwrap_or(0) > 0 => "answered",
        _ if direction(m) == "inbound" => "missed",
        _ => "no-answer",
    };
    let unfinished = matches!(status.as_str(), "pending" | "queued" | "initiated" | "ringing" | "in-progress");
    Some(json!({
        "kind": "call", "id": str_of(m.get("id"))?, "lost": unfinished.then_some("unfinished"), "contactId": str_of(m.get("contactId")), "direction": direction(m), "from": str_of(m.get("from")), "to": str_of(m.get("to")),
        "voicemail": voicemail, "result": result, "seconds": seconds, "ownerId": str_of(m.get("userId")), "at": instant(m.get("dateAdded"), zone),
    }))
}

fn parse_cursor(cursor: &str) -> Result<Value, SourceError> {
    serde_json::from_str(cursor).map_err(|e| SourceError::Other(Error::other(format!("SyntaxError: {e}"))))
}

fn cut(text: &str, units: usize) -> String {
    String::from_utf16_lossy(&text.encode_utf16().take(units).collect::<Vec<u16>>())
}

impl Funnels {
    async fn send(&self, credential: &Value, path: &str, ask: Ask) -> Result<Value, SourceError> {
        let began = Instant::now();
        let answer = ask_json(&self.platform, &FUNNELS.base, path, &token_of(credential), Ask { headers: if ask.headers.is_empty() { version() } else { ask.headers.clone() }, ..ask }).await;
        tokio::time::sleep(CALL.saturating_sub(began.elapsed())).await;
        answer
    }

    async fn ask(&self, credential: &Value, path: &str, ask: Ask) -> Result<Value, SourceError> {
        let own = own_path(credential)?;
        match self.send(credential, path, ask).await {
            Err(SourceError::Lacks(_)) => Err(SourceError::Lacks(permission(path).into())),
            Err(SourceError::Refusal(_)) if path != own => match self.send(credential, &own, Ask::default()).await {
                Ok(_) | Err(SourceError::Lacks(_)) => Err(SourceError::Lacks(permission(path).into())),
                dead_or_passing => dead_or_passing,
            },
            answer => answer,
        }
    }

    async fn get(&self, credential: &Value, path: &str, query: Vec<(String, Option<String>)>) -> Result<Value, SourceError> {
        self.ask(credential, path, Ask { query, ..Ask::default() }).await
    }

    async fn post(&self, credential: &Value, path: &str, json: Value) -> Result<Value, SourceError> {
        self.ask(credential, path, Ask { method: Some("POST"), json: Some(json), ..Ask::default() }).await
    }

    async fn business(&self, credential: &Value) -> Result<(String, String, Option<String>), SourceError> {
        let id = business_of(credential)?;
        let found = obj(obj(Some(&self.get(credential, &own_path(credential)?, vec![]).await?)).get("location"));
        Ok((str_of(found.get("id")).unwrap_or_else(|| id.clone()), str_of(found.get("name")).unwrap_or_else(|| id.clone()), str_of(found.get("timezone"))))
    }

    async fn contacts(&self, credential: &Value, zone: &str, cursor: Option<&str>, size: usize) -> Result<(Vec<Value>, Option<String>), SourceError> {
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
        let answer = obj(Some(&self.post(credential, "/contacts/search", Value::Object(ask)).await?));
        let raw: Vec<Map<String, Value>> = arr(answer.get("contacts")).iter().map(|c| obj(Some(c))).collect();
        let after = raw.last().and_then(|last| last.get("searchAfter").cloned());
        let contacts = raw.iter().filter_map(|c| contact_of(c, zone)).collect();
        let next = if raw.len() < size { None } else { after.map(|after| stringify(&after)) };
        Ok((contacts, next))
    }

    async fn appointments(&self, credential: &Value, zone: &str, cursor: Option<&str>) -> Result<Value, SourceError> {
        let id = business_of(credential)?;
        let at = |key: &str, value: String| (key.to_owned(), Some(value));
        let mut calendars: Vec<String> = arr(obj(Some(&self.get(credential, "/calendars/", vec![at("locationId", id.clone())]).await?)).get("calendars")).iter().filter_map(|c| str_of(c.get("id"))).collect();
        calendars.sort();
        let after = cursor.map(parse_cursor).transpose()?;
        let read = after.as_ref().and_then(|a| Some((str_of(a.get("calendar"))?, a.get("from")?.as_i64()?)));
        let Some(place) = calendars.iter().position(|c| read.as_ref().is_none_or(|(calendar, _)| c >= calendar)) else { return Ok(json!({ "items": [], "next": null })) };
        let mut from = read.filter(|(calendar, _)| *calendar == calendars[place]).map_or(FIRST_APPOINTMENT, |(_, from)| from);
        let until = self.platform.clock.now() + APPOINTMENTS_AHEAD;
        let mut items = Vec::new();
        for _ in 0..MONTHS_PER_PAGE {
            if from >= until || items.len() >= PAGE {
                break;
            }
            let to = from + MONTH;
            let query = vec![at("locationId", id.clone()), at("calendarId", calendars[place].clone()), at("startTime", from.to_string()), at("endTime", (to - 1).to_string())];
            for e in arr(obj(Some(&self.get(credential, "/calendars/events", query).await?)).get("events")).iter().map(|e| obj(Some(e))) {
                let (Some(event_id), Some(starts_at)) = (str_of(e.get("id")), instant(e.get("startTime"), zone)) else { continue };
                if e.get("deleted") == Some(&Value::Bool(true)) || !date_parse(&starts_at).is_some_and(|at| (from..to).contains(&at)) {
                    continue;
                }
                let status = booking(&str_of(e.get("appointmentStatus")).unwrap_or_default().to_lowercase());
                items.push(json!({ "kind": "appointment", "id": event_id, "calendarId": calendars[place], "contactId": str_of(e.get("contactId")), "title": str_of(e.get("title")), "startsAt": starts_at, "endsAt": instant(e.get("endTime"), zone), "status": status, "ownerId": str_of(e.get("assignedUserId")), "left": left(&e, &[("notes", "Notes"), ("address", "Meeting place")]) }));
            }
            from = to;
        }
        let next = if from < until { Some((&calendars[place], from)) } else { calendars.get(place + 1).map(|calendar| (calendar, FIRST_APPOINTMENT)) };
        Ok(json!({ "items": items, "next": next.map(|(calendar, from)| stringify(&json!({ "calendar": calendar, "from": from }))) }))
    }

    async fn per_contact(&self, credential: &Value, zone: &str, kind: &str, cursor: Option<&str>) -> Result<Value, SourceError> {
        let (contacts, next) = self.contacts(credential, zone, cursor, PER_CONTACT_PAGE).await?;
        let mut items = Vec::new();
        for contact in &contacts {
            let contact_id = contact.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
            let list = if kind == "note" { "notes" } else { "tasks" };
            let answer = obj(Some(&self.get(credential, &format!("/contacts/{}/{list}", encode_uri_component(&contact_id)), vec![]).await?));
            match kind {
                "note" => {
                    for n in arr(answer.get("notes")).iter().map(|n| obj(Some(n))) {
                        let (Some(id), Some(body)) = (str_of(n.get("id")), str_of(present(&n, "bodyText", "body"))) else { continue };
                        let body = [str_of(n.get("title")), Some(written(&body)?)].into_iter().flatten().collect::<Vec<_>>().join("\n\n");
                        items.push(json!({ "kind": "note", "id": id, "body": body, "about": [{ "kind": "contact", "id": contact_id }], "ownerId": str_of(n.get("userId")), "at": instant(n.get("dateAdded"), zone) }));
                    }
                }
                _ => {
                    for t in arr(answer.get("tasks")).iter().map(|t| obj(Some(t))) {
                        let Some(id) = str_of(t.get("id")) else { continue };
                        let body = str_of(t.get("body")).map(|body| written(&body)).transpose()?;
                        let Some(title) = str_of(t.get("title")).or_else(|| body.clone()) else { continue };
                        items.push(json!({
                            "kind": "task",
                            "id": id,
                            "title": cut(&title, 500),
                            "body": body,
                            "dueAt": instant(t.get("dueDate"), zone),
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

    async fn one<T>(&self, credential: &Value, answer: Result<T, SourceError>) -> Result<Option<Result<T, Error>>, SourceError> {
        match answer {
            Ok(answer) => Ok(Some(Ok(answer))),
            Err(SourceError::Other(error)) => Ok(Some(Err(error))),
            Err(SourceError::Unavailable { message, .. }) if !message.starts_with(TOO_OFTEN) => match self.business(credential).await {
                Err(away @ SourceError::Unavailable { .. }) => Err(away),
                _ => Ok(None),
            },
            Err(error) => Err(error),
        }
    }

    async fn email(&self, credential: &Value, zone: &str, id: &str) -> Result<Option<Value>, SourceError> {
        let path = format!("/conversations/messages/email/{}", encode_uri_component(id));
        let asked = self.ask(credential, &path, Ask { headers: newest(), ..Ask::default() }).await;
        let Some(answer) = self.one(credential, asked).await? else { return Ok(None) };
        let mail = answer.map(|answer| obj(obj(Some(&answer)).get("emailMessage"))).unwrap_or_default();
        let business = business_of(credential)?;
        let ours = str_of(mail.get("id")).as_deref() == Some(id) && str_of(mail.get("locationId")).is_none_or(|at| at == business);
        Ok(Some(if ours { email_of(&mail, zone)? } else { None }.unwrap_or_else(|| unread(false, id))))
    }

    async fn recording(&self, credential: &Value, id: &str) -> Result<Option<Value>, SourceError> {
        let path = format!("/conversations/messages/{}{}/recording", encode_uri_component(id), own_path(credential)?);
        let began = Instant::now();
        let asked = ask_file(&self.platform, &FUNNELS.base, &path, &token_of(credential), Ask { headers: newest(), ..Ask::default() }, RECORDING_BYTES, 100_000).await;
        tokio::time::sleep(CALL.saturating_sub(began.elapsed())).await;
        let Some(answer) = self.one(credential, asked).await? else { return Ok(None) };
        let sound = answer.ok().filter(|answer| !answer.body.is_empty()).and_then(|answer| {
            let (_, kind) = answer.headers.iter().find(|(name, _)| name.eq_ignore_ascii_case("content-type"))?;
            let kind = kind.split(';').next().unwrap_or("").trim().to_lowercase();
            kind.starts_with("audio/").then(|| json!({ "kind": RECORDINGS, "id": id, "contentType": kind, "contentBase64": STANDARD.encode(&answer.body) }))
        });
        Ok(Some(sound.unwrap_or_else(|| unread(true, id))))
    }

    async fn history(&self, credential: &Value, zone: &str, kind: &str, cursor: Option<&str>) -> Result<Value, SourceError> {
        let recordings = kind == RECORDINGS;
        let calls = kind == "call" || recordings;
        let was = obj(cursor.map(parse_cursor).transpose()?.as_ref());
        let emails = was.get("emails") == Some(&Value::Bool(true));
        let mut ids: Vec<String> = arr(was.get("ids")).iter().filter_map(|id| str_of(Some(id))).collect();
        let (mut place, mut at) = (str_of(was.get("place")), was.get("at").and_then(Value::as_i64).unwrap_or(0));
        let (mut since, mut from) = (str_of(was.get("since")), str_of(was.get("from")));
        let mut tries = was.get("tries").and_then(Value::as_i64).unwrap_or(0);
        let mut stuck = false;
        let mut items = Vec::new();
        let more = cursor.is_none() || place.is_some() || !was.contains_key("ids");
        if ids.is_empty() && more {
            let mut query = vec![("locationId", business_of(credential)?), ("limit", PAGE.to_string()), ("sortBy", "createdAt".into()), ("sortOrder", "asc".into())];
            if calls || emails {
                query.push(("channel", if calls { "Call" } else { "Email" }.into()));
            }
            at = self.platform.clock.now();
            place = place.filter(|_| at - was.get("at").and_then(Value::as_i64).unwrap_or(0) < PLACE_LIFE);
            if place.is_none() && let Some(last) = from.as_deref().and_then(date_parse) {
                let again = Some(iso_ms(last - 1));
                stuck = since == again;
                since = again;
            }
            query.extend(place.clone().map(|place| ("cursor", place)));
            query.extend(since.clone().map(|since| ("startDate", since)));
            let ask = Ask { query: query.into_iter().map(|(key, value)| (key.to_owned(), Some(value))).collect(), headers: newest(), ..Ask::default() };
            let answer = obj(Some(&self.ask(credential, "/conversations/messages/export", ask).await?));
            if !answer.get("messages").is_some_and(Value::is_array) {
                return Err(SourceError::Other(Error::other("The source answered without its messages.")));
            }
            let next = str_of(answer.get("nextCursor")).filter(|_| !arr(answer.get("messages")).is_empty());
            stuck = next.is_some() && (stuck || next == place);
            place = next.filter(|_| !stuck);
            let business = business_of(credential)?;
            for m in arr(answer.get("messages")).iter().map(|m| obj(Some(m))).filter(|m| str_of(m.get("locationId")).is_none_or(|at| at == business)) {
                from = instant(m.get("dateAdded"), zone).or(from);
                if emails {
                    let thread = arr(obj(obj(m.get("meta")).get("email")).get("messageIds"));
                    for id in thread.iter().filter_map(|id| str_of(Some(id))) {
                        if !ids.contains(&id) {
                            ids.push(id);
                        }
                    }
                } else if is_call(&str_of(m.get("messageType")).unwrap_or_default()) {
                    let call = call_of(&m, zone).filter(|_| calls);
                    if recordings {
                        ids.extend(call.filter(|c| c["voicemail"] == true || c["seconds"].as_i64() > Some(0)).and_then(|c| str_of(c.get("id"))));
                    } else {
                        items.extend(call);
                    }
                } else if !calls {
                    items.extend(message_of(&m, zone)?);
                }
            }
        }
        for id in ids.iter().take(if recordings { 1 } else { EMAILS }).cloned().collect::<Vec<_>>() {
            let read = if recordings { self.recording(credential, &id).await? } else { self.email(credential, zone, &id).await? };
            if read.is_none() && tries + 1 < TRIES {
                tries += 1;
                break;
            }
            items.push(read.unwrap_or_else(|| unread(recordings, &id)));
            ids.remove(0);
            tries = 0;
        }
        let next = if place.is_some() || !ids.is_empty() {
            Some(json!({ "emails": emails, "ids": ids, "place": place, "at": at, "since": since, "from": from, "tries": tries }))
        } else {
            (!calls && !emails).then(|| json!({ "emails": true }))
        };
        let what = match kind {
            _ if recordings => "recordings",
            "call" => "calls",
            _ if emails => "emails",
            _ => "messages",
        };
        let note = stuck.then(|| format!("{} stopped going on in its list of {what}, so later ones can be missing.", FUNNELS.title));
        Ok(json!({ "items": items, "next": next.map(|next| stringify(&next)), "note": note }))
    }

    async fn connect_inner(&self, credential: &Value) -> Result<Value, SourceError> {
        if text_of(credential, "businessId").is_none() {
            return Ok(json!({ "ok": false, "reason": format!("Give the id of the {} sub-account this key reads.", FUNNELS.title) }));
        }
        let (id, name, _) = match self.business(credential).await {
            Err(SourceError::Refusal(_)) => {
                let ask = Ask { method: Some("POST"), json: Some(json!({ "locationId": business_of(credential)?, "pageLimit": 1 })), ..Ask::default() };
                return match self.send(credential, "/contacts/search", ask).await {
                    Ok(_) | Err(SourceError::Lacks(_)) => Err(SourceError::Lacks(permission("locations").into())),
                    Err(SourceError::Refusal(_)) => Err(SourceError::Refusal(format!("the key or the sub-account's id is wrong, or {}", lacks(permission("locations"))))),
                    Err(other) => Err(other),
                };
            }
            found => found?,
        };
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
            Err(SourceError::Lacks(permission)) => Ok(json!({ "ok": false, "reason": lacks(&permission) })),
            other => other,
        }
    }

    async fn setup(&self, credential: &Value) -> Result<Value, SourceError> {
        let id = business_of(credential)?;
        let (found_id, found_name, time_zone) = self.business(credential).await?;
        let at = |key: &str| vec![(key.to_owned(), Some(id.clone()))];
        let users: Vec<Value> = arr(obj(Some(&self.get(credential, "/users/", at("locationId")).await?)).get("users"))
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
        let fields: Vec<Value> = arr(obj(Some(&self.get(credential, &format!("/locations/{encoded}/customFields"), vec![]).await?)).get("customFields"))
            .iter()
            .filter_map(|item| {
                let f = obj(Some(item));
                let (field_id, name) = (str_of(f.get("id"))?, str_of(f.get("name"))?);
                let kind = field_type(&str_of(f.get("dataType")).unwrap_or_default());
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
        let pipelines: Vec<Value> = arr(obj(Some(&self.get(credential, "/opportunities/pipelines", at("locationId")).await?)).get("pipelines"))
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
                        Some(json!({ "id": stage_id, "name": str_of(s.get("name")).unwrap_or_else(|| stage_id.clone()), "probability": num(s.get("stageWinProbability")) }))
                    })
                    .collect();
                Some(json!({ "id": pipeline_id, "name": str_of(p.get("name")).unwrap_or_else(|| pipeline_id.clone()), "stages": shown }))
            })
            .collect();
        let calendars: Vec<Value> = arr(obj(Some(&self.get(credential, "/calendars/", at("locationId")).await?)).get("calendars"))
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
        let custom_values: Vec<Value> = arr(obj(Some(&self.get(credential, &format!("/locations/{encoded}/customValues"), vec![]).await?)).get("customValues"))
            .iter()
            .filter_map(|item| {
                let v = obj(Some(item));
                let (value_id, name) = (str_of(v.get("id"))?, str_of(v.get("name"))?);
                Some(json!({ "id": value_id, "name": name, "value": v.get("value").and_then(Value::as_str).unwrap_or("") }))
            })
            .collect();
        let mut unread = Vec::new();
        let limit = |key: &str| vec![(key.to_owned(), Some(id.clone())), ("limit".to_owned(), Some("1".to_owned()))];
        let mut probes = vec![("company", "/businesses/", limit("locationId")), ("opportunity", "/opportunities/search", limit("location_id"))];
        if let Some(calendar) = calendars.first().and_then(|c| str_of(c.get("id"))) {
            let now = self.platform.clock.now();
            let day = [("locationId", id.clone()), ("calendarId", calendar), ("startTime", now.to_string()), ("endTime", (now + 1).to_string())];
            probes.push(("appointment", "/calendars/events", day.into_iter().map(|(key, value)| (key.to_owned(), Some(value))).collect()));
        }
        for (kind, path, query) in probes {
            if let Err(SourceError::Lacks(permission)) = self.get(credential, path, query).await {
                unread.push(json!({ "kind": kind, "permission": permission }));
            }
        }
        let ask = Ask { query: vec![("locationId".into(), Some(id.clone())), ("limit".into(), Some("10".into()))], headers: newest(), ..Ask::default() };
        if let Err(SourceError::Lacks(permission)) = self.ask(credential, "/conversations/messages/export", ask).await {
            unread.extend(["message", "call", RECORDINGS].map(|kind| json!({ "kind": kind, "permission": permission })));
        }
        let reasons = self.ask(credential, "/opportunities/lost-reason", Ask { headers: newest(), ..Ask::default() }).await.unwrap_or_default();
        let lost_reasons: Vec<Value> = arr(obj(Some(&reasons)).get("lostReasons")).iter().map(|r| obj(Some(r))).filter_map(|r| Some(json!({ "id": str_of(present(&r, "id", "_id"))?, "name": str_of(r.get("name"))? }))).collect();
        let mut totals = Map::new();
        if let Some(counted) = num(obj(Some(&self.post(credential, "/contacts/search", json!({ "locationId": id, "pageLimit": 1 })).await?)).get("total")) {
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
            "lostReasons": lost_reasons,
            "kinds": super::port::SOURCE_KINDS,
            "totals": totals,
            "unread": unread,
        }))
    }

    async fn page(&self, credential: &Value, kind: &str, cursor: Option<&str>) -> Result<Value, SourceError> {
        let (id, _, zone) = self.business(credential).await?;
        let zone = zone.as_deref().filter(|zone| is_time_zone(zone)).unwrap_or("UTC");
        match kind {
            "company" => {
                let (skip, last) = cursor.and_then(|c| c.split_once(':')).map_or((0, ""), |(skip, last)| (skip.parse().unwrap_or(0), last));
                let query = vec![("locationId".into(), Some(id.clone())), ("limit".into(), Some(PAGE.to_string())), ("skip".into(), Some(skip.to_string()))];
                let raw = arr(obj(Some(&self.get(credential, "/businesses/", query).await?)).get("businesses"));
                let end = str_of(obj(raw.last()).get("id")).filter(|end| raw.len() == PAGE && end != last);
                let items: Vec<Value> = raw
                    .iter()
                    .filter_map(|item| {
                        let b = obj(Some(item));
                        let (company_id, name) = (str_of(b.get("id"))?, str_of(b.get("name"))?);
                        let website = domain(b.get("website"));
                        Some(json!({ "kind": "company", "id": company_id, "name": name, "domain": website.as_ref().ok(), "website": website.as_ref().err(), "phone": str_of(b.get("phone")), "email": str_of(b.get("email")), "address": address(&b), "fields": {}, "ownerId": null, "left": left(&b, &[("description", "Description")]) }))
                    })
                    .collect();
                Ok(json!({ "items": items, "next": end.map(|end| format!("{}:{end}", skip + PAGE)) }))
            }
            "contact" => {
                let (contacts, next) = self.contacts(credential, zone, cursor, PAGE).await?;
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
                let answer = obj(Some(&self.get(credential, "/opportunities/search", query).await?));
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
                            "closeDate": day(o.get("forecastExpectedCloseDate")),
                            "closedAt": instant(o.get("lastStatusChangeAt"), zone),
                            "lostReason": str_of(o.get("lostReasonId")),
                            "probability": num(o.get("forecastProbability")),
                            "source": str_of(o.get("source")),
                            "left": left(o, &[("followers", "Followers")]),
                            "fields": field_values(o.get("customFields")),
                            "createdAt": instant(o.get("createdAt"), zone),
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
            "appointment" => self.appointments(credential, zone, cursor).await,
            "message" | "call" | RECORDINGS => self.history(credential, zone, kind, cursor).await,
            _ => self.per_contact(credential, zone, kind, cursor).await,
        }
    }
}
