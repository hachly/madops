// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::LazyLock;

use madops_base::context::{Ctx, NestedCallOptions};
use madops_base::error::{Error, ErrorCode};
use madops_base::json::stringify;
use madops_base::record::{
    MergeLookup, MergeSpot, MergeWords, Place, canonical_merge_field, contact_merge_field, contact_merge_text, contact_phone_field, db_of, merge_fields_in, merge_key,
    merge_text, not_found, put_owner, sender_merge_field, sender_merge_values,
};
use madops_base::seams::pages::{FieldValue, Fill, FillSpot};
use madops_base::shared::js;
use regex::Regex;
use serde_json::{Value, json};

const READERS: [(&str, &str); 3] = [("contact", "contacts.get"), ("company", "companies.get"), ("opportunity", "opportunities.get")];
static KINDS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?-u:\b)(contact|company|opportunity|record)\.").unwrap());
static SEPARATORS: LazyLock<Regex> = LazyLock::new(|| Regex::new("[_-]+").unwrap());

fn label(name: &str) -> String {
    let words = SEPARATORS.replace_all(name, " ");
    let mut chars = js::trim(&words).chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

fn parts(field: &str) -> (String, Option<&str>) {
    let trimmed = js::trim(field);
    let (ns, name) = trimmed.split_once('.').map_or((trimmed, None), |(ns, name)| (ns, Some(name)));
    (js::to_lower(ns), name)
}

fn kind_of(namespace: &str) -> Option<&'static str> {
    match namespace {
        "contact" | "record" => Some("contact"),
        "company" => Some("company"),
        "opportunity" => Some("opportunity"),
        _ => None,
    }
}

fn standard(kind: &str, key: &str) -> bool {
    match kind {
        "company" => matches!(key, "name" | "domain" | "phone" | "email" | "city"),
        "opportunity" => matches!(key, "name" | "status" | "value" | "source"),
        _ => false,
    }
}

pub fn print_key(field: &str, spot: &FillSpot) -> String {
    let name = canonical_merge_field(field);
    if spot.in_query {
        format!("query:{name}")
    } else if spot.in_link || spot.as_data {
        format!("link:{name}")
    } else {
        name
    }
}

pub struct Reader {
    records: HashMap<&'static str, Value>,
    defs: HashMap<&'static str, Vec<Value>>,
    sender: MergeLookup,
    words: MergeWords,
    given: HashMap<String, String>,
    data: Value,
}

pub async fn reader_for(ctx: &Ctx, place: &Place, document: &Value, input: &Value, publishing: bool) -> Result<Reader, Error> {
    let db = db_of(ctx)?;
    let text = stringify(document);
    let fields = merge_fields_in(&text);
    let mut records = HashMap::new();
    for (kind, tool) in READERS {
        let id = if kind == "contact" && input.get("contactId").is_some() { &input["contactId"] } else { &input["records"][kind] };
        let Some(id) = id.as_str() else { continue };
        let opts = NestedCallOptions { key: Some(format!("{kind}:{id}")), ..Default::default() };
        let record = ctx
            .tools()
            .call_with(tool, json!({"id":id}), opts)
            .await?
            .into_result()
            .map_err(|e| if e.code == ErrorCode::NotFound { not_found() } else { e })?;
        records.insert(kind, record);
    }
    let mut defs = HashMap::new();
    if !publishing {
        let kinds: Vec<_> = KINDS.captures_iter(&text).filter_map(|c| kind_of(&c[1])).collect();
        for (kind, _) in READERS {
            if !kinds.contains(&kind) {
                continue;
            }
            let opts = NestedCallOptions { key: Some(format!("fields:{kind}")), ..Default::default() };
            let result = ctx.tools().call_with("custom-fields.list", json!({"kind":kind}), opts).await?;
            if let Some(fields) = result.data().and_then(|v| v["fields"].as_array()) {
                defs.insert(kind, fields.clone());
            }
        }
    }
    if let Some(contact) = records.get_mut("contact") {
        put_owner(db, place, &fields, contact).await?;
    }
    let sender = sender_merge_values(ctx, db, place, Some(&fields)).await?;
    let words = if records.is_empty() { MergeWords::default() } else { MergeWords::load(db, place, &records.values().collect::<Vec<_>>()).await? };
    let given = input["values"].as_object().into_iter().flatten().filter_map(|(k, v)| Some((canonical_merge_field(k), v.as_str()?.to_owned()))).collect();
    Ok(Reader { records, defs, sender, words, given, data: input["data"].clone() })
}

struct Found {
    label: String,
    value: Value,
    field_type: Option<String>,
}

impl Reader {
    fn definition(&self, kind: &str, name: &str) -> Option<&Value> {
        let name = name.split_once('.').filter(|(prefix, _)| prefix.eq_ignore_ascii_case("fields")).map_or(name, |(_, tail)| tail);
        let key = merge_key(name);
        self.defs.get(kind)?.iter().find(|d| d["key"].as_str().is_some_and(|s| merge_key(s) == key))
    }

    fn record_value(&self, kind: &str, field: &str, name: &str) -> Option<Found> {
        let record = self.records.get(kind);
        let key = merge_key(name);
        if kind == "contact"
            && let Some(spec) = contact_merge_field(field)
        {
            return Some(Found { label: label(&key), value: (spec.read)(record?.as_object()?), field_type: Some(spec.type_().to_owned()) });
        }
        if standard(kind, &key) {
            let type_ = if key == "phone" { "phone" } else { "text" };
            return Some(Found { label: label(&key), value: record?[&key].clone(), field_type: Some(type_.to_owned()) });
        }
        let def = self.definition(kind, name)?;
        let value = record.map_or(Value::Null, |r| r["fields"][def["key"].as_str().unwrap_or_default()].clone());
        Some(Found { label: def["name"].as_str()?.to_owned(), value, field_type: def["type"].as_str().map(str::to_owned) })
    }

    fn data_at(&self, name: Option<&str>) -> Option<String> {
        let mut value = &self.data;
        let mut parts = name.into_iter().flat_map(|s| s.split('.'));
        while let Some(part) = parts.next() {
            value = match value {
                Value::Array(items) if part == "length" => return parts.next().is_none().then(|| items.len().to_string()),
                Value::Array(items) => {
                    let index = part.parse::<usize>().ok()?;
                    if index.to_string() != part {
                        return None;
                    }
                    items.get(index)?
                }
                _ => madops_base::shared::own_in(value, part)?,
            };
        }
        merge_text(value, None)
    }

    pub fn field(&self, path: &str) -> Option<FieldValue> {
        let (ns, rest) = parts(path);
        let name = rest.unwrap_or_default();
        let (label, value) = if let Some(kind) = kind_of(&ns) {
            let found = self.record_value(kind, path, name);
            if let Some(direct) = self.given.get(&canonical_merge_field(path)) {
                (found.map_or_else(|| label(&merge_key(name)), |f| f.label), direct.clone())
            } else {
                let found = found?;
                (found.label, self.words.say(&found.value, found.field_type.as_deref())?)
            }
        } else if ns == "data" {
            (label(rest.and_then(|s| s.rsplit('.').next()).unwrap_or("value")), self.data_at(rest)?)
        } else {
            (label(if name.is_empty() { &ns } else { name }), self.value(path, &FillSpot::default())?)
        };
        (!value.is_empty()).then_some(FieldValue { label, value })
    }
}

impl Fill for Reader {
    fn value(&self, field: &str, spot: &FillSpot) -> Option<String> {
        if let Some(direct) = self.given.get(&print_key(field, spot)).or_else(|| self.given.get(&canonical_merge_field(field))) {
            return Some(direct.clone());
        }
        let (ns, rest) = parts(field);
        let spot = MergeSpot { in_query: spot.in_query, in_link: spot.in_link, as_data: spot.as_data, ..MergeSpot::default() };
        if let Some(kind) = kind_of(&ns) {
            let found = self.record_value(kind, field, rest.unwrap_or_default())?;
            if kind == "contact" && contact_phone_field(field) {
                return self.words.contact_text(field, &found.value, Some(&spot));
            }
            return if spot.is_raw() { merge_text(&found.value, found.field_type.as_deref()) } else { self.words.say(&found.value, found.field_type.as_deref()) };
        }
        if ns == "data" {
            return self.data_at(rest);
        }
        (self.sender)(field, Some(&spot)).or_else(|| contact_merge_text(self.records.get("contact"), field, Some(&spot), Some(&self.words)).flatten())
    }

    fn known(&self, field: &str) -> bool {
        let (ns, rest) = parts(field);
        let name = rest.unwrap_or_default();
        if let Some(kind) = kind_of(&ns) {
            let known = if kind == "contact" { contact_merge_field(field).is_some() } else { standard(kind, &merge_key(name)) };
            return known || self.definition(kind, name).is_some();
        }
        if ns == "data" {
            return rest.is_some();
        }
        sender_merge_field(field).is_some()
    }
}
