// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::LazyLock;

use madops_base::json::{JsonObject, js_cmp};
use madops_base::seams::copying::{BindingKind, BindingNeed, Change, Made, Placement, SetupCaller, SetupError, canonical, id_key};
use madops_base::shared::js::to_lower;
use regex::Regex;
use serde_json::{Value, json};

use crate::along;
use crate::shape::{Fields, binding, fields, made, object, select, warnings};

pub const SITE_TYPES: [&str; 5] = ["website", "funnel", "store", "webinar", "blog"];
pub const FORM_KINDS: [&str; 3] = ["form", "survey", "quiz"];
const HANDOFFS: [(&str, &str); 3] = [("whatsapp", "chat-whatsapp-number"), ("facebook", "chat-facebook-page"), ("instagram", "chat-instagram-account")];

pub fn handoffs(d: &JsonObject) -> Vec<BindingNeed> {
    let kind = d.field("type");
    let offered = d.field("design").items("channelsOffered");
    HANDOFFS
        .into_iter()
        .filter(|&(h, _)| kind == h || (kind == "all-in-one" && offered.iter().any(|v| v == h)))
        .map(|(_, name)| binding(BindingKind::ChannelAccount, name))
        .collect()
}

pub async fn chat(c: &SetupCaller, id: Option<&str>, name: &str, d: &JsonObject, at: &Placement, more: &JsonObject, key: &str) -> Result<Made, SetupError> {
    let channels: JsonObject = HANDOFFS.into_iter().filter_map(|(h, name)| Some((h.into(), json!(at.bound.get(name)?)))).collect();
    let mut input = json!({"name": name, "definition": d});
    if !channels.is_empty() {
        input["channels"] = Value::Object(channels);
    }
    if let Some(id) = id {
        input["into"] = json!(id);
    }
    let got = c.call_value("sites.chat-widgets.copy", input, Some(key)).await?;
    let parts = along::agent(c, &got, at, more).await?;
    let own = HANDOFFS.iter().find(|(h, _)| d.field("type") == *h);
    let enabled = own.is_none_or(|(h, _)| got["channels"].get(*h) != Some(&Value::Null));
    Ok(Made { enabled, parts, warnings: warnings(&got), ..made(got.text("id").unwrap_or_default()) })
}

pub async fn backend(c: &SetupCaller, id: &str) -> Result<Value, SetupError> {
    let b = c.call_value("sites.backend.get", json!({"projectId": id}), Some(&format!("backend:{id}"))).await?;
    let tables: Vec<_> = b
        .items("tables")
        .iter()
        .map(|t| {
            let columns: Vec<_> = t.items("fields").iter().map(|f| select(fields(f), &["name", "type"])).collect();
            json!({"name": t["name"], "fields": columns, "access": t["access"]})
        })
        .collect();
    let functions: Vec<_> = b
        .items("functions")
        .iter()
        .filter_map(|f| {
            let copy = if f["live"].is_null() { &f["preview"] } else { &f["live"] };
            (!copy.is_null()).then(|| json!({"name": f["name"], "source": copy["source"], "hosts": copy["hosts"]}))
        })
        .collect();
    Ok(json!({"linkToContacts": b["linkToContacts"], "tables": tables, "functions": functions}))
}

fn booking_props<'a>(node: &'a mut Value, out: &mut Vec<&'a mut JsonObject>) {
    match node {
        Value::Array(items) => items.iter_mut().for_each(|item| booking_props(item, out)),
        Value::Object(map) => {
            let booking = map.field("type") == "calendar";
            for (key, value) in map.iter_mut() {
                if !booking || key != "props" {
                    booking_props(value, out);
                } else if let Value::Object(props) = value {
                    out.push(props);
                }
            }
        }
        _ => {}
    }
}

fn booking_pages(d: &JsonObject) -> impl Iterator<Item = (&String, Value)> {
    fields(&d.field("site")["files"]).iter().filter_map(|(path, file)| Some((path, serde_json::from_str(file.as_str().filter(|text| text.contains("\"calendar\""))?).ok()?)))
}

pub fn calendars_in(d: &JsonObject) -> Vec<String> {
    let mut out = vec![];
    for (_, mut page) in booking_pages(d) {
        let mut found = vec![];
        booking_props(&mut page, &mut found);
        out.extend(found.iter().filter_map(|props| props.text("calendarId").map(str::to_owned)));
    }
    out
}

pub async fn by_calendar(from: &SetupCaller, d: &mut JsonObject) {
    let mut changed = vec![];
    let mut calendars = None;
    for (path, mut page) in booking_pages(d) {
        let mut found = vec![];
        booking_props(&mut page, &mut found);
        found.retain(|props| props.text("link").is_some_and(|link| link.contains("/book/")));
        if found.is_empty() {
            continue;
        }
        if calendars.is_none() {
            calendars = from.call_value("calendars.list", json!({}), Some("list")).await.ok();
        }
        let mut named = false;
        for props in found {
            let slug = props.text("link").and_then(|link| link.split("/book/").nth(1)).map(|rest| rest.split(['?', '#', '/']).next().unwrap_or(rest).to_owned());
            let id = calendars.iter().flat_map(|got| got.items("calendars")).find(|c| slug.is_some() && [c.text("link").and_then(|l| l.split("/book/").nth(1)), c.text("customSlug")].contains(&slug.as_deref()));
            if let Some(id) = id {
                props.shift_remove("link");
                props.insert("calendarId".into(), id["id"].clone());
                named = true;
            }
        }
        if named {
            changed.push((path.clone(), json!(serde_json::to_string_pretty(&page).unwrap_or_default())));
        }
    }
    for (path, page) in changed {
        d["site"]["files"][&path] = page;
    }
}

pub async fn site(c: &SetupCaller, id: Option<&str>, name: &str, d: &JsonObject, at: &Placement, key: &str) -> Result<Made, SetupError> {
    let mut input = json!({"name": name});
    if let Some(site) = d.get("site") {
        input["definition"] = site.clone();
        if let Some(forms) = input["definition"]["forms"].as_array_mut() {
            forms.retain(|form| !form.text("id").is_some_and(|id| at.ids.contains_key(&id_key("form", id))));
        }
    }
    if let Some(id) = id {
        input["into"] = json!(id);
    }
    let got = c.call_value("sites.projects.copy", input, Some(key)).await?;
    let project = got.text("id").unwrap_or_default();
    let backend = d.field("backend");
    let tables = backend.items("tables");
    if !tables.is_empty() {
        let input = json!({"projectId": project, "tables": tables, "linkToContacts": backend["linkToContacts"] == true});
        c.call_value("sites.backend.tables.define", input, Some(&format!("backend:{project}"))).await?;
    }
    for f in backend.items("functions") {
        let Some(name) = f.text("name") else {
            continue;
        };
        let input = json!({"projectId": project, "name": name, "source": f.text("source").unwrap_or_default(), "hosts": f.items("hosts")});
        c.call_value("sites.backend.functions.deploy", input, Some(&format!("function:{project}:{name}"))).await?;
    }
    Ok(Made { warnings: warnings(&got), ..made(project) })
}

pub fn differences(current: &JsonObject, wanted: &JsonObject) -> Vec<Change> {
    let now = fields(&current.field("site")["files"]);
    let then = fields(&wanted.field("site")["files"]);
    let mut paths: Vec<_> = now.keys().chain(then.keys()).collect();
    paths.sort_by(|a, b| js_cmp(a, b));
    paths.dedup();
    let mut out = vec![];
    for path in paths {
        if canonical(now.field(path)) == canonical(then.field(path)) {
            continue;
        }
        let action = if !then.contains_key(path) {
            "is removed"
        } else if !now.contains_key(path) {
            "is added back"
        } else {
            "goes back to the shared version"
        };
        out.push(Change { path: format!("site.files.{path}"), description: format!("{path} {action}") });
    }
    let banner = &wanted.field("site")["banner"];
    if !banner.is_null() && canonical(&current.field("site")["banner"]) != canonical(banner) {
        out.push(Change { path: "site.banner".into(), description: "The cookie banner goes back to the shared one".into() });
    }
    for part in ["linkToContacts", "tables", "functions"] {
        if canonical(&current.field("backend")[part]) == canonical(&wanted.field("backend")[part]) {
            continue;
        }
        let label = if part == "linkToContacts" { "link to Contacts" } else { part };
        out.push(Change { path: format!("backend.{part}"), description: format!("The backend's {label} goes back to the shared ones") });
    }
    out
}

fn form_fields(d: &JsonObject) -> Vec<JsonObject> {
    static OTHER: LazyLock<Regex> = LazyLock::new(|| Regex::new("[^a-z0-9]+").unwrap());
    let mut used = HashSet::new();
    d.items("fields")
        .iter()
        .filter_map(Value::as_object)
        .enumerate()
        .map(|(i, field)| {
            let mut out = field.clone();
            let key = if let Some(key) = field.text("key") {
                key.to_owned()
            } else {
                let lower = to_lower(field.text("label").unwrap_or_default());
                let slug = OTHER.replace_all(&lower, "-");
                let slug = slug.trim_matches('-').trim_start_matches(|ch: char| !ch.is_ascii_lowercase());
                let base = if slug.is_empty() { format!("field-{}", i + 1) } else { slug[..slug.len().min(56)].to_owned() };
                let mut key = base.clone();
                for n in 2.. {
                    if !used.contains(&key) {
                        break;
                    }
                    key = format!("{base}-{n}");
                }
                key
            };
            used.insert(key.clone());
            out.insert("key".into(), Value::String(key));
            out
        })
        .collect()
}

pub fn form_input(d: &JsonObject) -> JsonObject {
    let mut out = object(json!({"fields": form_fields(d)}));
    for key in ["contactless", "css", "opensAt", "closesAt", "closedMessage", "submitText", "after", "slides", "scoring", "design"] {
        let v = d.field(key);
        let keep = match key {
            "contactless" => v.is_boolean(),
            "css" | "closedMessage" | "submitText" => v.is_string(),
            "slides" => v.is_array(),
            "after" => v.is_object() && v["url"].as_str().is_none_or(|url| url.starts_with('/')),
            "design" => v.is_object(),
            _ => !v.is_null(),
        };
        if keep {
            out.insert(key.into(), v.clone());
        }
    }
    out
}
