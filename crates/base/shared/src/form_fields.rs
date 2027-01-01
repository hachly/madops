// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use madops_base_schema::{self as z, Schema};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::email::is_email_shaped;
use crate::js;
use crate::js_regex::js_regex;
use crate::postal_address::address_answer;
use crate::wall_clock::is_local_date;
use crate::words::words;

pub const FIELD_TYPES: [&str; 14] = ["text", "email", "phone", "date", "number", "choice", "checkbox", "file", "hidden", "consent", "payment", "address", "calculated", "content"];

pub const FIELD_KEY_SOURCE: &str = "^[A-Za-z][A-Za-z0-9_-]{0,63}$";
pub const FIELD_KEY_MESSAGE: &str = "A field key is letters, digits, hyphens and underscores, starting with a letter.";
pub const FIELD_LABEL_MAX: usize = 300;
pub const FIELD_OPTIONS_MAX: usize = 200;
pub const FIELD_FORMULA_MAX: usize = 500;
pub const FIELD_TEXT_MAX: usize = 5000;
pub const FIELD_HTML_MAX: usize = 100_000;
pub const FIELD_DESCRIPTION_MAX: usize = 1000;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Condition {
    pub field: String,
    #[serde(default)]
    pub equals: Value,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldMoney {
    pub amount_micros: i64,
    pub currency: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldConsent {
    pub channel: String,
    pub purpose: String,
    pub wording: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked_by_default: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldDonation {
    pub minimum: FieldMoney,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldExtra {
    pub price_id: String,
    pub label: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldPayment {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_ids: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pick: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra: Option<FieldExtra>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<FieldMoney>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub donation: Option<FieldDonation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax: Option<bool>,
}

impl FieldPayment {
    pub fn picks_one(&self) -> bool {
        self.pick.as_deref() == Some("one") && self.price_ids.as_ref().is_some_and(|ids| ids.len() > 1)
    }

    pub fn charges(&self) -> bool {
        self.donation.is_some() || self.price_ids.as_ref().is_some_and(|ids| !ids.is_empty()) || self.amount.as_ref().is_some_and(|a| a.amount_micros > 0)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FormField {
    pub key: String,
    pub label: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "present")]
    pub map_to: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub multiline: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefill_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_when: Option<Condition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_when: Option<Condition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub formula: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consent: Option<FieldConsent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payment: Option<FieldPayment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terms: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slide: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scoring: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
}

mod present {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(value: &Option<Option<String>>, serializer: S) -> Result<S::Ok, S::Error> {
        value.as_ref().map_or(None, Option::as_ref).serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Option<String>>, D::Error> {
        Option::<String>::deserialize(deserializer).map(Some)
    }
}

fn sorted(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by(|a, b| js::cmp16(a, b));
            Value::Object(keys.into_iter().map(|k| (k.clone(), sorted(&map[k]))).collect())
        }
        other => other.clone(),
    }
}

fn same_value(a: &Value, b: &Value) -> bool {
    js::stringify(&sorted(a)) == js::stringify(&sorted(b))
}

pub fn same_answer(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::String(x), Value::String(y)) => js::trim(x).to_lowercase() == js::trim(y).to_lowercase(),
        _ => same_value(a, b),
    }
}

pub fn holds(condition: Option<&Condition>, answers: &Map<String, Value>) -> bool {
    let Some(condition) = condition else { return true };
    match answers.get(&condition.field).unwrap_or(&Value::Null) {
        Value::Array(picked) if condition.equals == Value::Bool(true) => !picked.is_empty(),
        answer => any_answer(answer, &condition.equals),
    }
}

pub fn any_answer(given: &Value, wanted: &Value) -> bool {
    let list = |v: &Value| v.as_array().cloned().unwrap_or_else(|| vec![v.clone()]);
    let given = list(given);
    list(wanted).iter().any(|w| given.iter().any(|g| same_answer(g, w)))
}

pub fn shows(field: &FormField, fields: &[FormField], answers: &Map<String, Value>) -> bool {
    shows_seen(field, fields, answers, &mut HashSet::new())
}

fn shows_seen(field: &FormField, fields: &[FormField], answers: &Map<String, Value>, seen: &mut HashSet<String>) -> bool {
    let Some(when) = &field.show_when else { return true };
    if !seen.insert(field.key.clone()) {
        return false;
    }
    if let Some(parent) = fields.iter().find(|f| f.key == when.field)
        && !shows_seen(parent, fields, answers, seen)
    {
        return false;
    }
    holds(Some(when), answers)
}

pub const PATTERN_MAX: usize = 200;
pub const PATTERN_ANSWER_MAX: usize = 1000;
const PATTERNED: [&str; 3] = ["text", "email", "phone"];

fn counted_at(chars: &[char], i: usize) -> Option<(String, bool)> {
    let mut j = i + 1;
    let start = j;
    while chars.get(j).is_some_and(char::is_ascii_digit) {
        j += 1;
    }
    if j == start {
        return None;
    }
    let digits: String = chars[start..j].iter().collect();
    let mut ranged = false;
    if chars.get(j) == Some(&',') {
        ranged = true;
        j += 1;
        while chars.get(j).is_some_and(char::is_ascii_digit) {
            j += 1;
        }
    }
    (chars.get(j) == Some(&'}')).then_some((digits, ranged))
}

fn slow_pattern(source: &str) -> bool {
    let chars: Vec<char> = source.chars().collect();
    let mut open: Vec<bool> = Vec::new();
    let ambiguous = |open: &mut Vec<bool>| {
        if let Some(last) = open.last_mut() {
            *last = true;
        }
    };
    let mut in_class = false;
    let mut after_ambiguous_group = false;
    let mut after_quantifier = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' {
            if !in_class && chars.get(i + 1).is_some_and(|n| matches!(n, '1'..='9' | 'k')) {
                return true;
            }
            i += 2;
            after_ambiguous_group = false;
            after_quantifier = false;
            continue;
        }
        if in_class {
            if c == ']' {
                in_class = false;
            }
            i += 1;
            continue;
        }
        if c == '[' {
            in_class = true;
        }
        if c == '(' {
            open.push(false);
            if chars.get(i + 1) == Some(&'?') {
                i += 1;
            }
            after_ambiguous_group = false;
            after_quantifier = false;
            i += 1;
            continue;
        }
        if c == ')' {
            let held = open.pop().unwrap_or(false);
            if held {
                ambiguous(&mut open);
            }
            after_ambiguous_group = held;
            after_quantifier = false;
            i += 1;
            continue;
        }
        if c == '|' {
            ambiguous(&mut open);
        }
        let counted = if c == '{' { counted_at(&chars, i) } else { None };
        let ranged = c == '*' || c == '+' || counted.as_ref().is_some_and(|(_, r)| *r);
        let repeat = ranged || counted.as_ref().is_some_and(|(n, _)| js::number(n) > 1.0);
        if repeat && after_ambiguous_group {
            return true;
        }
        if ranged {
            ambiguous(&mut open);
        }
        if c == '?' && !after_quantifier {
            ambiguous(&mut open);
        }
        after_quantifier = ranged || counted.is_some() || (c == '?' && !after_quantifier);
        after_ambiguous_group = false;
        i += 1;
    }
    false
}

fn whole_answer(source: &str) -> Option<fancy_regex::Regex> {
    if js::len16(source) > PATTERN_MAX || slow_pattern(source) {
        return None;
    }
    ["u", ""].into_iter().find_map(|flags| js_regex(source, flags).ok().and_then(|_| js_regex(&format!("^(?:{source})$"), flags).ok()))
}

pub fn whole_answer_matches(source: &str, value: &str) -> bool {
    let words = js::trim(value);
    if js::len16(words) > PATTERN_ANSWER_MAX {
        return false;
    }
    whole_answer(source).is_none_or(|p| p.is_match(words).unwrap_or(true))
}

pub fn pattern_problem(source: &str) -> Option<String> {
    if js::len16(source) > PATTERN_MAX {
        return Some(format!("A pattern is at most {PATTERN_MAX} characters."));
    }
    if js_regex(source, "u").is_err() {
        return Some(format!("The pattern {source} is not a regular expression that can be read."));
    }
    if slow_pattern(source) {
        return Some(
            "The pattern repeats a part that can match in more than one way, such as (a+)+, (a|aa)+ or (aa?)+, or refers back to a group: write it without them, so checking an answer stays quick."
                .to_owned(),
        );
    }
    None
}

pub fn pattern_matches(field: &FormField, value: &Value) -> bool {
    let Some(pattern) = field.pattern.as_deref().filter(|p| !p.is_empty()) else { return true };
    let Value::String(text) = value else { return true };
    if !PATTERNED.contains(&field.kind.as_str()) {
        return true;
    }
    whole_answer_matches(pattern, text)
}

pub fn pattern_message(field: &FormField, value: Option<&Value>, language: &str) -> String {
    if let Some(Value::String(text)) = value
        && js::len16(js::trim(text)) > PATTERN_ANSWER_MAX
    {
        return format!("{} is at most 1,000 characters.", field.label);
    }
    let help = field.description.as_deref().map_or("", js::trim);
    if help.is_empty() { words(language, "server.answer.pattern", &[("label", &field.label)]) } else { format!("{}: {help}", field.label) }
}

pub fn unanswered(field: &FormField, value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::Bool(ticked)) => !ticked && field.kind != "consent",
        Some(Value::String(s)) => js::trim(s).is_empty(),
        Some(Value::Array(a)) => a.is_empty(),
        Some(given @ Value::Object(_)) => field.kind == "address" && address_answer(given).is_none(),
        _ => false,
    }
}

fn answer_type_problem(field: &FormField, value: &Value) -> Option<String> {
    let label = &field.label;
    let choices = field.options.clone().unwrap_or_default();
    match field.kind.as_str() {
        "email" => match value {
            Value::String(s) if is_email_shaped(js::trim(s)) => None,
            _ => Some(format!("Give an email address for {label}.")),
        },
        "number" => {
            let ok = match value {
                Value::Number(n) => n.as_f64().is_some_and(f64::is_finite),
                Value::String(s) => !js::trim(s).is_empty() && js::number(s).is_finite(),
                _ => false,
            };
            (!ok).then(|| format!("Give a number for {label}."))
        }
        "date" => match value {
            Value::String(s) if is_local_date(&js::slice(s, 0, Some(10))) => None,
            _ => Some(format!("Give a date for {label}, such as 2026-11-04.")),
        },
        "choice" | "checkbox" => {
            if field.kind == "checkbox" && choices.is_empty() {
                return (!value.is_boolean()).then(|| format!("Tick {label} or leave it."));
            }
            let picked: Vec<&Value> = match value {
                Value::Array(items) => items.iter().collect(),
                other => vec![other],
            };
            let fits = choices.is_empty() || picked.iter().all(|v| choices.iter().any(|c| same_answer(&Value::String(c.clone()), v)));
            (!fits).then(|| format!("Pick one of {} for {label}.", choices.join(", ")))
        }
        "consent" => (!value.is_boolean()).then(|| format!("Tick {label} or leave it.")),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnswerProblem {
    pub key: String,
    pub message: String,
}

pub fn answer_problems(fields: &[FormField], answers: &Map<String, Value>, required: bool) -> Vec<AnswerProblem> {
    let mut out = Vec::new();
    for field in fields {
        if field.kind == "content" || field.kind == "calculated" {
            continue;
        }
        if !shows(field, fields, answers) {
            continue;
        }
        let value = answers.get(&field.key);
        let Some(value) = value.filter(|_| !unanswered(field, value)) else {
            let needed = field.kind != "hidden" && (field.required == Some(true) || field.required_when.as_ref().is_some_and(|w| holds(Some(w), answers)));
            if required && needed {
                out.push(AnswerProblem { key: field.key.clone(), message: format!("Fill in {}.", field.label) });
            }
            continue;
        };
        let problem = answer_type_problem(field, value).or_else(|| (!pattern_matches(field, value)).then(|| pattern_message(field, Some(value), "en")));
        if let Some(message) = problem {
            out.push(AnswerProblem { key: field.key.clone(), message });
        }
    }
    out
}

pub fn condition() -> Schema {
    z::object([("field", z::string()), ("equals", z::unknown().describe("the answer, or a list of answers any one of which will do"))])
}

fn field_money() -> Schema {
    z::object([("amountMicros", z::number().int()), ("currency", z::string())])
}

pub fn form_field() -> Schema {
    z::object([
        ("key", z::string().regex(FIELD_KEY_SOURCE, Some(FIELD_KEY_MESSAGE))),
        ("label", z::string().trim().min(1).max(FIELD_LABEL_MAX)),
        ("type", z::enumeration(&FIELD_TYPES).describe("file takes up to 5 pictures or PDFs from the visitor, 10 MB each; it maps to a file custom field, or to none.")),
        ("mapTo", z::string().nullable().optional().describe("Where the answer is saved: contact. and a field of the person who sends the form (name, firstName, lastName, email, phone, companyName, city, dateOfBirth, address for an address question, or a custom field's key), or, on a form that sells what is delivered, delivery.name, delivery.phone, delivery.address, delivery.day (a date) or delivery.note (the words for the card). Those go on the order and never on a Contact; the pay page then asks how to deliver it.")),
        ("required", z::boolean().optional()),
        ("multiline", z::boolean().optional()),
        ("options", z::array(z::string()).max(FIELD_OPTIONS_MAX).optional()),
        ("prefillFrom", z::string().optional()),
        ("showWhen", condition().optional()),
        ("requiredWhen", condition().optional()),
        ("formula", z::string().max(FIELD_FORMULA_MAX).optional()),
        (
            "consent",
            z::object([
                ("channel", z::enumeration(&["sms", "email", "whatsapp", "call"])),
                ("purpose", z::string()),
                ("wording", z::string()),
                ("checkedByDefault", z::boolean().optional()),
            ])
            .optional(),
        ),
        (
            "payment",
            z::object([
                ("priceIds", z::array(z::string()).optional()),
                ("pick", z::enumeration(&["one"]).optional().describe("one: the buyer chooses one of priceIds, such as a bouquet or its size. Left out, one tick buys them all together.")),
                ("extra", z::object([("priceId", z::string()), ("label", z::string().trim().min(1).max(200))]).optional()),
                ("amount", field_money().optional()),
                ("donation", z::object([("minimum", field_money())]).optional()),
                ("tax", z::boolean().optional()),
            ])
            .optional(),
        ),
        ("verify", z::boolean().optional()),
        ("terms", z::boolean().optional()),
        ("slide", z::number().int().optional()),
        ("scoring", z::record(z::string(), z::union(vec![z::number(), z::string()])).optional()),
        ("text", z::string().max(FIELD_TEXT_MAX).optional()),
        ("html", z::string().max(FIELD_HTML_MAX).optional()),
        ("description", z::string().max(FIELD_DESCRIPTION_MAX).optional()),
        ("pattern", z::string().optional()),
    ])
}

pub fn fields_for(types: &[&str]) -> Schema {
    form_field().extend([("type", z::enumeration(types))])
}
