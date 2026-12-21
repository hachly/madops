// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::record::FieldDef;
use madops_base::shared::js;
use madops_base::shared::wall_clock::{DateOrder, Written, written_date};
use regex::Regex;
use serde_json::Value;

static MARKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\p{M}").unwrap_or_else(|_| unreachable!()));
static NOT_WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^\p{L}\p{N}]").unwrap_or_else(|_| unreachable!()));

fn folded(text: &str) -> String {
    let lower = js::to_lower(&MARKS.replace_all(&js::nfd(text), ""));
    NOT_WORD.replace_all(&lower, "").into_owned()
}

fn type_word(folded: &str) -> Option<(&'static str, &'static str)> {
    Some(match folded {
        "lead" => ("lead", "Lead"),
        "subscriber" => ("lead", "Subscriber"),
        "mql" => ("lead", "MQL"),
        "sql" => ("lead", "SQL"),
        "marketingqualifiedlead" => ("lead", "Marketing qualified lead"),
        "salesqualifiedlead" => ("lead", "Sales qualified lead"),
        "prospect" => ("lead", "Prospect"),
        "opportunity" => ("lead", "Opportunity"),
        "customer" => ("customer", "Customer"),
        "client" => ("customer", "Client"),
        _ => return None,
    })
}

pub fn contact_type(cell: &str) -> Option<&'static str> {
    type_word(&folded(cell)).map(|(kind, _)| kind)
}

pub fn type_reading(cell: &str) -> Option<String> {
    let (kind, word) = type_word(&folded(cell))?;
    if folded(word) == kind {
        return None;
    }
    Some(format!("{word} is read as {}", if kind == "lead" { "Lead" } else { "Customer" }))
}

pub fn cell_tags(cell: &str) -> Vec<String> {
    cell.split([';', ',']).map(js::trim).filter(|name| !name.is_empty()).map(str::to_owned).collect()
}

const YES: [&str; 8] = ["true", "yes", "y", "1", "x", "ja", "oui", "si"];
const NO: [&str; 6] = ["false", "no", "n", "0", "nein", "non"];

fn option_of(options: &[String], cell: &str) -> String {
    let text = js::trim(cell);
    let only = |found: Vec<&String>| if found.len() == 1 { found.first().map(|f| (*f).clone()) } else { None };
    if let Some(exact) = options.iter().find(|o| o.as_str() == text) {
        return exact.clone();
    }
    if let Some(found) = only(options.iter().filter(|o| js::to_lower(o) == js::to_lower(text)).collect()) {
        return found;
    }
    let key = folded(text);
    if !key.is_empty()
        && let Some(found) = only(options.iter().filter(|o| folded(o) == key).collect())
    {
        return found;
    }
    text.to_owned()
}

pub fn cell_value(def: Option<&FieldDef>, cell: &str, order: Option<DateOrder>) -> Value {
    let Some(def) = def else { return Value::String(cell.to_owned()) };
    match def.type_.as_str() {
        "date" => match written_date(cell, order) {
            Some(Written::Date(date)) => Value::String(date.to_string()),
            _ => Value::String(cell.to_owned()),
        },
        "single-choice" => Value::String(option_of(&def.options, cell)),
        "multiple-choice" => Value::Array(cell.split(';').map(js::trim).filter(|item| !item.is_empty()).map(|item| Value::String(option_of(&def.options, item))).collect()),
        "checkbox" => {
            let word = js::to_lower(js::trim(cell));
            if YES.contains(&word.as_str()) {
                Value::Bool(true)
            } else if NO.contains(&word.as_str()) {
                Value::Bool(false)
            } else {
                Value::String(cell.to_owned())
            }
        }
        _ => Value::String(cell.to_owned()),
    }
}
