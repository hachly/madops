// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::LazyLock;

use madops_base_shared::form_fields::FormField;
use madops_base_shared::js::{self, stringify};
use madops_base_shared::person_name::split_name;
use madops_base_shared::postal_address::{address_answer, address_text, country_code};
use serde_json::{Map, Value, json};

pub static CONTACT_FIELDS: LazyLock<Vec<String>> = LazyLock::new(|| serde_json::from_str(include_str!("../../../../packages/shared/src/contact-fields.json")).expect("contact fields list"));
pub const ADDRESS_TARGET: &str = "contact.address";
pub const BIRTH: &str = "dateOfBirth";

pub fn number_value(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 { json!(n as i64) } else { json!(n) }
}

#[derive(Default)]
pub struct Mappable {
    pub text: HashSet<String>,
    pub files: HashSet<String>,
}

impl Mappable {
    pub fn of(&self, kind: &str) -> &HashSet<String> {
        if kind == "file" { &self.files } else { &self.text }
    }

    pub fn add(&mut self, target: String, kind: &str) {
        if kind == "file" { &mut self.files } else { &mut self.text }.insert(target);
    }
}

pub fn mapping_problem(field: &FormField, target: &str, mappable: &Mappable) -> Option<String> {
    if !mappable.of(&field.kind).contains(target) {
        Some(if field.kind == "file" {
            format!("{} takes files: map it to a file field, or to none.", field.label)
        } else if mappable.files.contains(target) {
            format!("\"{target}\" holds a file, which {} does not ask for.", field.label)
        } else {
            format!("There is no field \"{target}\" to map {} to.", field.label)
        })
    } else if target == ADDRESS_TARGET && field.kind != "address" {
        Some(format!("Only an address question can fill the Contact's address; {} is not one.", field.label))
    } else {
        None
    }
}

pub static UNANSWERED: Value = Value::String(String::new());

pub fn contact_values(form: &[FormField], answers: &Map<String, Value>) -> Map<String, Value> {
    let mut values = Map::new();
    let mut fields = Map::new();
    for field in form {
        let Some(target) = field.map_to.as_ref().and_then(Option::as_deref).and_then(|m| m.strip_prefix("contact.")) else { continue };
        let Some(value) = answers.get(&field.key).or_else(|| (target == BIRTH).then_some(&UNANSWERED)) else { continue };
        if target == "name"
            && let Value::String(text) = value
        {
            let split = split_name(text);
            for (key, part) in [("firstName", split.first_name), ("lastName", split.last_name)] {
                if let Some(part) = part {
                    values.insert(key.into(), json!(part));
                }
            }
        } else if field.kind == "file" {
            fields.insert(target.to_owned(), value[0]["id"].clone());
        } else if target == "address" {
            if let Some(a) = address_answer(value) {
                if !a.city.is_empty() {
                    values.entry("city").or_insert_with(|| json!(a.city));
                }
                let given = |v: &str| (!v.is_empty()).then(|| v.to_owned());
                let country = country_code(&a.country).or_else(|| given(&a.country));
                values.insert("address".into(), json!({ "lines": a.lines.iter().take(5).collect::<Vec<_>>(), "city": a.city, "region": given(&a.region), "postalCode": given(&a.postal_code), "country": country }));
            }
        } else if CONTACT_FIELDS.iter().any(|f| f == target) {
            values.insert(target.to_owned(), match value {
                Value::String(s) => json!(s),
                other => json!(stringify(other)),
            });
        } else {
            let kept = match value {
                Value::String(s) if field.kind == "number" => number_value(js::number(s)),
                Value::Object(_) if field.kind == "address" => match address_text(value) {
                    Some(text) => json!(text),
                    None => continue,
                },
                other => other.clone(),
            };
            fields.insert(target.to_owned(), kept);
        }
    }
    if !fields.is_empty() {
        values.insert("fields".into(), Value::Object(fields));
    }
    values
}
