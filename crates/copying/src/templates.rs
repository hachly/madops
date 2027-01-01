// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use madops_base::json::JsonObject;
use madops_base::seams::copying::{Placement, id_key};
use madops_base::shared::js::{to_lower, trim};
use serde_json::{Value, json};

use crate::shape::{Fields, fields, non_null, object, select};

pub const WIDGET_PARTS: &[&str] = &["handReviews", "videos", "minRating", "maxReviews", "layout", "aiSummary", "design"];

fn media(values: &[Value]) -> Vec<JsonObject> {
    values
        .iter()
        .map(|m| {
            let mut out = select(fields(m), &["url", "kind"]);
            out.extend(non_null(fields(m), &["seconds", "bytes"]));
            out.extend(select(fields(m), &["name"]));
            out
        })
        .collect()
}

pub fn campaign(d: &Value) -> JsonObject {
    let mut networks = JsonObject::new();
    for (key, v) in fields(&d["networks"]) {
        let mut network = select(fields(v), &["text"]);
        if let Some(items) = v["media"].as_array() {
            network.insert("media".into(), json!(media(items)));
        }
        network.extend(select(fields(v), &["firstComment"]));
        networks.insert(key.clone(), Value::Object(network));
    }
    let mut out = select(fields(d), &["text"]);
    out.insert("media".into(), json!(media(d.items("media"))));
    out.extend(select(fields(d), &["link", "firstComment", "notes"]));
    out.insert("networks".into(), Value::Object(networks));
    out
}

pub fn portable_lines(items: &[Value]) -> Vec<Value> {
    let mut out = vec![];
    for line in items {
        if !line["description"].is_string() || line["unitAmount"].is_null() {
            continue;
        }
        let mut portable = json!({"description": line["description"]});
        if line["quantity"].is_number() {
            portable["quantity"] = line["quantity"].clone();
        }
        portable["unitAmount"] = line["unitAmount"].clone();
        for key in ["optional", "pickOne", "noTax"] {
            if line[key].is_boolean() {
                portable[key] = line[key].clone();
            }
        }
        out.push(portable);
    }
    out
}

pub fn document(d: &JsonObject) -> JsonObject {
    let items = portable_lines(d.items("items"));
    let payment = if items.is_empty() { "none" } else { d.text("payment").unwrap_or("none") };
    let mut out = select(d, &["body"]);
    out.insert("items".into(), Value::Array(items));
    out.insert("payment".into(), json!(payment));
    out
}

pub fn terms(d: &JsonObject) -> JsonObject {
    let mut out = JsonObject::new();
    for key in ["title", "terms"] {
        if let Some(text) = d.text(key) {
            out.insert(key.into(), json!(text));
        }
    }
    for name in ["discount", "deposit"] {
        if let Some(given) = d.field(name).as_object() {
            let key = if given.field("bps").is_null() { "amount" } else { "bps" };
            out.insert(name.into(), Value::Object(select(given, &[key])));
        }
    }
    if let Some(tips) = d.field("tips").as_object() {
        let input =
            if tips.field("percentBps").is_array() { json!({"percentBps": tips.field("percentBps")}) } else { json!({"amounts": tips.items("amounts")}) };
        out.insert("tips".into(), input);
    }
    if let Some(fee) = d.field("lateFee").as_object() {
        let mut input = match fee.text("kind") {
            Some("amount") => select(fee, &["kind", "amount"]),
            Some("percent") => select(fee, &["kind", "bps"]),
            _ => object(json!({"kind": "none"})),
        };
        if input.field("kind") != "none" {
            if fee.field("graceDays").is_number() {
                input.insert("graceDays".into(), fee.field("graceDays").clone());
            }
            input.extend(non_null(fee, &["every", "max"]));
        }
        out.insert("lateFee".into(), Value::Object(input));
    }
    for key in ["paymentSchedule", "dueDays", "allowPartial", "expiryDays", "convertToInvoice"] {
        let value = d.field(key);
        let keep = match key {
            "paymentSchedule" => value.is_array(),
            "dueDays" | "expiryDays" => value.is_number(),
            _ => value.is_boolean(),
        };
        if keep {
            out.insert(key.into(), value.clone());
        }
    }
    out
}

pub fn destination(d: &JsonObject, at: &Placement) -> Value {
    let to = d.field("destination");
    let address = || d.text("target").filter(|url| !url.is_empty()).map_or_else(|| json!({}), |url| json!({"url": url}));
    for (key, kind) in [("projectId", "site"), ("formId", "form")] {
        if let Some(id) = to.text(key) {
            return at.ids.get(&id_key(kind, id)).map_or_else(address, |mine| json!({(key): mine}));
        }
    }
    if to.text("url").is_some_and(|url| !url.is_empty()) || to["reviewPage"] == true { to.clone() } else { address() }
}

pub fn custom_object(o: &Value) -> JsonObject {
    let naming = o.items("fields").iter().find(|f| f["key"] == o["nameFieldKey"]);
    let name = naming.and_then(|f| f.text("name")).unwrap_or("Name");
    let unique = naming.is_some_and(|f| f["unique"] == true);
    let mut extra = vec![];
    for f in o.items("fields").iter().filter(|f| f["key"] != o["nameFieldKey"]) {
        let mut out = select(fields(f), &["name", "type", "unique", "required"]);
        if !f.items("options").is_empty() {
            out.insert("options".into(), f["options"].clone());
        }
        if let Some(folder) = o.items("folders").iter().find(|folder| folder["id"] == f["folderId"]) {
            out.insert("folder".into(), folder["name"].clone());
        }
        extra.push(out);
    }
    let mut out = select(fields(o), &["key", "singular", "icon"]);
    out.insert("nameField".into(), json!({"name": name, "unique": unique}));
    out.insert("fields".into(), json!(extra));
    out
}

pub fn custom_input(id: Option<&str>, name: &str, d: &JsonObject, now: &Value) -> Value {
    let mut input = json!({});
    if let Some(id) = id {
        input["id"] = json!(id);
        if let Some(singular) = d.text("singular") {
            input["singular"] = json!(singular);
        }
        input["plural"] = json!(name);
        input["icon"] = json!(d.text("icon"));
        let key = |f: &Value| to_lower(trim(f.text("name").unwrap_or_default()));
        let have: HashSet<_> = now.items("fields").iter().map(key).collect();
        let add: Vec<_> = d.items("fields").iter().filter(|f| f.is_object() && !have.contains(&key(f))).collect();
        if !add.is_empty() {
            input["addFields"] = json!(add);
        }
    } else {
        input["singular"] = json!(d.text("singular").unwrap_or(name));
        input["plural"] = json!(name);
        for key in ["key", "icon"] {
            if let Some(s) = d.text(key) {
                input[key] = json!(s);
            }
        }
        if let Some(field) = d.get("nameField") {
            input["nameField"] = field.clone();
        }
        input["fields"] = json!(d.items("fields"));
    }
    input
}
