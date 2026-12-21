// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base_core::error::ToolError;
use madops_base_core::json::stringify;
use madops_base_core::tool::{SensitiveKind, Tool};
use madops_base_kit::is_model_note;
use madops_base_schema::{MONTH_WORDS, format_of_pattern};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::log::{js_space, js_trim};

pub const DESCRIPTION_SENTENCES: usize = 4;
pub const DESCRIPTION_CHARS: usize = 600;
pub const SCHEMA_CHARS: usize = 1024;
pub const RESULT_CHARS: usize = 24_000;
pub const DEFAULT_LIMIT: i64 = 25;
pub const LIST_TEXT_CHARS: usize = 200;
pub const CSV_EXPIRY: &str = "Export pages expire at most 24 hours after a call with an operation_id, or 10 minutes after a lean call that omitted it.";
pub const SAID_ONCE: [(&str, &str); 2] = [("email", "emails"), ("phone", "phones")];

const SAFE: f64 = 9_007_199_254_740_991.0;
const BOUNDS: [&str; 10] = ["minLength", "maxLength", "minItems", "maxItems", "propertyNames", "minimum", "maximum", "exclusiveMinimum", "exclusiveMaximum", "format"];

static ABBREVIATIONS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?-u:\b)(?i-u:e\.g|i\.e|etc|vs|approx|incl)\.$").expect("abbreviations pattern"));
static DOTTED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?-u:\b)[a-z][a-z0-9-]*(?:\.[a-z][a-z0-9-]*)+(?-u:\b)").expect("dotted pattern"));
static DELETES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(delete|purge|erase)").expect("deletes pattern"));

pub fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

pub fn size_of(value: &Value) -> usize {
    units(&stringify(value))
}

fn from16(units: &[u16]) -> String {
    String::from_utf16_lossy(units)
}

pub fn mcp_name(tool_name: &str) -> String {
    tool_name.replace(['.', '-'], "_")
}

pub fn pages_csv(tool: &Tool) -> bool {
    let exports = tool.sensitive.as_ref().is_some_and(|s| s.kind == SensitiveKind::BulkExport);
    exports && tool.output.field("csv").is_some() && tool.output.field("fileName").is_some()
}

pub fn deletes(tool_name: &str) -> bool {
    let last = tool_name.rsplit('.').next().unwrap_or(tool_name);
    DELETES.is_match(last)
}

const SEND_LIMIT_CHECK: &str = "send-limits.check";

fn sensitive_case(kind: SensitiveKind) -> &'static str {
    match kind {
        SensitiveKind::BulkExport => "when it exports many Records",
        SensitiveKind::BulkSend => "when it sends to many people at once",
        SensitiveKind::BulkDelete => "when it deletes many at once",
        SensitiveKind::Permanent => "when what it does cannot be undone",
        SensitiveKind::KeysPermissionsPayments => "when it changes keys, access or payment settings",
        SensitiveKind::MoneyAboveCap => "when the amount is over the cap set for agents",
        SensitiveKind::SendOutsideLimit => "when it sends outside the Send limit",
        SensitiveKind::UntrustedMessage => "after this run read an email whose sender is not proven",
    }
}

pub struct ApprovalSaid {
    pub when: &'static str,
    pub cases: Vec<&'static str>,
}

impl ApprovalSaid {
    pub fn may_stop(&self) -> bool {
        matches!(self.when, "always" | "sometimes")
    }

    pub fn words(&self) -> Option<String> {
        match self.when {
            "always" => Some(format!("Every call an assistant makes waits for a person to approve it{}.", self.cases.first().map(|case| format!(" ({})", case.trim_start_matches("when "))).unwrap_or_default())),
            "rarely" => Some(format!("It runs at once unless what it does calls for a person, such as deleting more than {} things in one call.", madops_base_kit::AGENT_BULK_LIMIT)),
            "sometimes" => Some(format!("A call can wait for a person to approve it, for example {}; whether it does depends on its input and on this connection's Grant.", self.cases.join(", or "))),
            _ => None,
        }
    }
}

pub fn approval_of(tool: &Tool) -> ApprovalSaid {
    let mut cases: Vec<&'static str> = Vec::new();
    if let Some(sensitive) = &tool.sensitive {
        if sensitive.applies_to.is_none() && !sensitive.agents_at_run_time {
            return ApprovalSaid { when: "always", cases: vec![sensitive_case(sensitive.kind)] };
        }
        cases.push(sensitive_case(sensitive.kind));
    }
    if tool.spends.is_some() {
        cases.push("when its cost would pass this connection's spending cap");
    }
    if tool.includes(SEND_LIMIT_CHECK) {
        cases.push("when it would reach someone outside the Send limit, while that is on for this connection");
    }
    if madops_base_kit::untrusted_write(Some(tool), &json!({ "email": "", "phone": "" })) {
        cases.push(sensitive_case(SensitiveKind::UntrustedMessage));
    }
    let mut seen: Vec<&'static str> = Vec::new();
    cases.retain(|case| {
        let first = !seen.contains(case);
        seen.push(case);
        first
    });
    let when = match (cases.is_empty(), tool.changes()) {
        (false, _) => "sometimes",
        (true, true) => "rarely",
        (true, false) => "never",
    };
    ApprovalSaid { when, cases }
}

pub fn also_needs(tool: &Tool) -> Option<Value> {
    if tool.needs.is_empty() {
        return None;
    }
    Some(Value::Array(
        tool.needs
            .iter()
            .map(|need| json!({ "right": format!("{}.{}", need.module.unwrap_or(tool.permission.module), need.action.as_str()), "for": need.for_ }))
            .collect(),
    ))
}

fn collapse_space(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_space = false;
    for c in text.chars() {
        if js_space(c) {
            if !in_space {
                out.push(' ');
            }
            in_space = true;
        } else {
            out.push(c);
            in_space = false;
        }
    }
    out
}

pub fn sentences_of(text: &str) -> Vec<String> {
    let collapsed = collapse_space(text);
    let plain = js_trim(&collapsed);
    let bytes = plain.as_bytes();
    let mut out = Vec::new();
    let mut depth = 0i64;
    let mut start = 0usize;
    for i in 0..bytes.len() {
        let c = bytes[i];
        if c == b'(' || c == b'[' || c == b'{' {
            depth += 1;
        } else if (c == b')' || c == b']' || c == b'}') && depth > 0 {
            depth -= 1;
        } else if (c == b'.' || c == b'!' || c == b'?') && depth == 0 && bytes.get(i + 1) == Some(&b' ') {
            let sentence = js_trim(&plain[start..=i]);
            if ABBREVIATIONS.is_match(sentence) {
                continue;
            }
            out.push(sentence.to_owned());
            start = i + 1;
        }
    }
    let rest = js_trim(&plain[start..]);
    if !rest.is_empty() {
        out.push(rest.to_owned());
    }
    out
}

fn trim_end_chars(text: &str, also: &[char]) -> String {
    text.trim_end_matches(|c: char| js_space(c) || also.contains(&c)).to_owned()
}

pub fn cut(text: &str, chars: usize) -> String {
    let all: Vec<u16> = text.encode_utf16().collect();
    if all.len() <= chars {
        return text.to_owned();
    }
    let room = &all[..chars.saturating_sub(1).max(1).min(all.len())];
    let space = room.iter().rposition(|&c| c == u16::from(b' '));
    let kept = match space {
        Some(at) if (at as f64) > chars as f64 / 2.0 => from16(&room[..at]),
        _ => from16(room),
    };
    format!("{}…", trim_end_chars(&kept, &[',', ';', ':', '(', '-']))
}

pub fn clause(sentence: &str, chars: usize) -> String {
    let all: Vec<u16> = sentence.encode_utf16().collect();
    if all.len() <= chars {
        return sentence.to_owned();
    }
    let least = 40.min(chars / 2);
    let mut depth = 0i64;
    let mut comma: i64 = -1;
    let is = |unit: Option<&u16>, c: char| unit.is_some_and(|&u| u32::from(u) == c as u32);
    for i in 0..all.len().min(chars) {
        let c = all[i];
        let next = all.get(i + 1);
        let breaks = depth == 0 && i >= least && (c == u16::from(b':') || c == u16::from(b';') || (c == u16::from(b' ') && (is(next, '(') || is(next, '—') || is(next, '['))));
        if breaks {
            return format!("{}.", trim_end_chars(&from16(&all[..i]), &[',', ';', ':']));
        }
        if c == u16::from(b'(') || c == u16::from(b'[') {
            depth += 1;
        } else if (c == u16::from(b')') || c == u16::from(b']')) && depth > 0 {
            depth -= 1;
        } else if c == u16::from(b',') && depth == 0 && i >= least {
            comma = i as i64;
        }
    }
    if comma > 0 { format!("{}.", from16(&all[..comma as usize])) } else { cut(sentence, chars) }
}

pub fn short_text(text: &str, sentences: usize, chars: usize) -> String {
    let all = sentences_of(text);
    let mut out = String::new();
    let mut taken = 0;
    for sentence in &all {
        if taken >= sentences {
            break;
        }
        let next = if out.is_empty() { sentence.clone() } else { format!("{out} {sentence}") };
        if units(&next) > chars {
            break;
        }
        out = next;
        taken += 1;
    }
    if out.is_empty() { clause(all.first().map_or("", String::as_str), chars) } else { out }
}

pub fn mcp_names_in(text: &str, is_tool: &dyn Fn(&str) -> bool) -> String {
    DOTTED.replace_all(text, |caps: &regex::Captures| if is_tool(&caps[0]) { mcp_name(&caps[0]) } else { caps[0].to_owned() }).into_owned()
}

pub fn mcp_names_in_schema(schema: &Value, is_tool: &dyn Fn(&str) -> bool) -> Value {
    match schema {
        Value::Array(items) => Value::Array(items.iter().map(|item| mcp_names_in_schema(item, is_tool)).collect()),
        Value::Object(node) => Value::Object(
            node.iter()
                .map(|(key, value)| match value {
                    Value::String(text) if key == "description" => (key.clone(), Value::String(mcp_names_in(text, is_tool))),
                    other => (key.clone(), mcp_names_in_schema(other, is_tool)),
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

pub fn tool_description(description: &str, notes: &[&str]) -> String {
    let tail = notes.join(" ");
    let room = DESCRIPTION_CHARS as i64 - if tail.is_empty() { 0 } else { units(&tail) as i64 + 1 };
    let own = short_text(description, DESCRIPTION_SENTENCES.saturating_sub(notes.len()).max(1), room.max(120) as usize);
    if tail.is_empty() { own } else { format!("{own} {tail}") }
}

fn type_word(node: &Map<String, Value>) -> String {
    match node.get("type") {
        Some(Value::String(kind)) => return kind.clone(),
        Some(Value::Array(kinds)) => return kinds.iter().find(|t| t.as_str() != Some("null")).and_then(Value::as_str).unwrap_or("string").to_owned(),
        _ => {}
    }
    let options = match node.get("anyOf") {
        Some(Value::Null) | None => node.get("oneOf"),
        some => some,
    };
    if let Some(Value::Array(options)) = options {
        let first = options.iter().find(|option| option.as_object().is_some_and(|o| o.get("type").and_then(Value::as_str) != Some("null")));
        if let Some(Value::Object(first)) = first {
            return type_word(first);
        }
    }
    if node.get("properties").is_some() {
        "object".into()
    } else if node.get("items").is_some() {
        "array".into()
    } else {
        "string".into()
    }
}

fn merged(rest: &Map<String, Value>, over: &Map<String, Value>) -> Map<String, Value> {
    let mut out = rest.clone();
    for (key, value) in over {
        out.insert(key.clone(), value.clone());
    }
    out
}

fn plainer(node: &Map<String, Value>) -> Map<String, Value> {
    if let Some(Value::Array(options)) = node.get("anyOf") {
        let null_type = |option: &Value| option.as_object().is_some_and(|o| o.get("type").and_then(Value::as_str) == Some("null"));
        let kept: Vec<&Value> = options.iter().filter(|option| !null_type(option)).collect();
        let rest: Map<String, Value> = node.iter().filter(|(key, _)| *key != "anyOf").map(|(k, v)| (k.clone(), v.clone())).collect();
        let words = |option: &Value| option.as_object().is_some_and(|o| o.get("type").and_then(Value::as_str) == Some("string") && (o.get("enum").is_some_and(Value::is_array) || o.contains_key("const")));
        let text = |option: &Value| option.as_object().is_some_and(|o| o.get("type").and_then(Value::as_str) == Some("string") && !o.contains_key("enum") && !o.contains_key("const"));
        if kept.len() == 2 && kept.iter().any(|o| words(o)) && kept.iter().any(|o| text(o)) {
            let mut out = rest;
            out.insert("type".into(), json!("string"));
            return out;
        }
        if kept.len() == 1 {
            if let Some(Value::Object(only)) = kept.first() {
                return plainer(&merged(&rest, only));
            }
        }
        if kept.len() != options.len() {
            let mut out = rest;
            out.insert("anyOf".into(), Value::Array(kept.into_iter().cloned().collect()));
            return out;
        }
    }
    if let Some(Value::Array(kinds)) = node.get("type") {
        let kept: Vec<&Value> = kinds.iter().filter(|t| t.as_str() != Some("null")).collect();
        if kept.len() == 1 {
            let mut out = node.clone();
            out.insert("type".into(), kept[0].clone());
            return out;
        }
    }
    node.clone()
}

#[derive(Clone, Copy)]
pub enum Described {
    ByLevel,
    Chars(usize),
    All,
}

fn number_is(value: &Value, wanted: f64) -> bool {
    value.as_f64().is_some_and(|n| n == wanted)
}

pub fn compact_schema(schema: &Value, level: u8, described: Described) -> Value {
    let limit = |depth: usize| -> Option<usize> {
        match described {
            Described::Chars(chars) => Some(chars),
            Described::All => None,
            Described::ByLevel => Some(if level >= 2 {
                0
            } else if level == 1 {
                if depth <= 1 { 80 } else { 0 }
            } else {
                150
            }),
        }
    };
    fn walk(node: &Value, depth: usize, level: u8, limit: &dyn Fn(usize) -> Option<usize>) -> Value {
        let object = match node {
            Value::Array(items) => return Value::Array(items.iter().map(|item| walk(item, depth, level, limit)).collect()),
            Value::Object(object) => object,
            other => return other.clone(),
        };
        let source = if level >= 2 { plainer(object) } else { object.clone() };
        if level == 3 && depth >= 2 {
            let said = source.get("description").or_else(|| source.get("items").and_then(Value::as_object).and_then(|items| items.get("description")));
            return match said {
                Some(Value::String(said)) if is_model_note(said) => json!({ "type": type_word(&source), "description": said }),
                _ => json!({ "type": type_word(&source) }),
            };
        }
        let mut out = Map::new();
        for (key, value) in &source {
            if key == "$schema" {
                continue;
            }
            if let (true, Value::String(text)) = (key == "description", value) {
                if is_model_note(text) {
                    out.insert(key.clone(), value.clone());
                    continue;
                }
            }
            if key == "additionalProperties" && (*value == Value::Bool(false) || (level >= 2 && value.as_object().is_some_and(Map::is_empty))) {
                continue;
            }
            if (key == "minimum" && number_is(value, -SAFE)) || (key == "maximum" && number_is(value, SAFE)) {
                continue;
            }
            if level >= 1 && key == "default" {
                continue;
            }
            if level >= 2 && BOUNDS.contains(&key.as_str()) && !(key == "format" && matches!(value.as_str(), Some("uuid" | "date" | "date-time"))) {
                continue;
            }
            if key == "pattern" || key == "patternProperties" || key == "propertyNames" {
                let format = match (key.as_str(), value, source.get("format")) {
                    ("pattern", Value::String(pattern), format) if !matches!(format, Some(Value::String(_))) => format_of_pattern(pattern),
                    _ => None,
                };
                match format {
                    Some("month") => {
                        if !matches!(source.get("description"), Some(Value::String(_))) {
                            out.insert("description".into(), json!(MONTH_WORDS));
                        }
                    }
                    Some(format) => {
                        out.insert("format".into(), json!(format));
                    }
                    None => {}
                }
                continue;
            }
            if let (true, Value::String(text)) = (key == "description", value) {
                match limit(depth) {
                    None => {
                        out.insert(key.clone(), value.clone());
                    }
                    Some(chars) if chars > 0 => {
                        out.insert(key.clone(), Value::String(short_text(text, 2, chars)));
                    }
                    Some(_) => {}
                }
                continue;
            }
            if key == "properties" {
                if let Value::Object(properties) = value {
                    out.insert(key.clone(), Value::Object(properties.iter().map(|(name, property)| (name.clone(), walk(property, depth + 1, level, limit))).collect()));
                    continue;
                }
            }
            out.insert(key.clone(), walk(value, depth, level, limit));
        }
        Value::Object(out)
    }
    walk(schema, 0, level, &limit)
}

pub fn fit_schema(schema: &Value, extra: &Map<String, Value>) -> Value {
    let mut last = schema.clone();
    for level in 0..=3u8 {
        let compact = compact_schema(schema, level, Described::ByLevel);
        last = if extra.is_empty() {
            compact
        } else {
            let mut out = compact.as_object().cloned().unwrap_or_default();
            let mut properties = out.get("properties").and_then(Value::as_object).cloned().unwrap_or_default();
            if !matches!(out.get("type"), Some(v) if !v.is_null()) {
                out.insert("type".into(), json!("object"));
            }
            for (key, value) in extra {
                properties.insert(key.clone(), value.clone());
            }
            out.insert("properties".into(), Value::Object(properties));
            Value::Object(out)
        };
        if size_of(&last) <= SCHEMA_CHARS {
            return last;
        }
    }
    last
}

fn shape_type_text(schema: Option<&Value>) -> String {
    let Some(schema) = schema else { return "any".into() };
    let Value::Object(node) = schema else { return "any".into() };
    if let Some(Value::Array(values)) = node.get("enum") {
        let said: Vec<String> = values.iter().map(stringify).collect();
        return if said.len() > 6 { format!("{}|…", said[..6].join("|")) } else { said.join("|") };
    }
    if let Some(value) = node.get("const") {
        return stringify(value);
    }
    let options = match node.get("anyOf") {
        Some(Value::Null) | None => node.get("oneOf"),
        some => some,
    };
    if let Some(Value::Array(options)) = options {
        let mut seen: Vec<String> = Vec::new();
        for option in options {
            let text = shape_type_text(Some(option));
            if !seen.contains(&text) {
                seen.push(text);
            }
        }
        return seen.join("|");
    }
    if node.get("$ref").is_some_and(Value::is_string) {
        return "object".into();
    }
    match node.get("type").and_then(Value::as_str) {
        Some("string") => node.get("format").and_then(Value::as_str).unwrap_or("string").to_owned(),
        Some("integer" | "number") => "number".into(),
        Some("boolean") => "boolean".into(),
        Some("null") => "null".into(),
        Some("array") => {
            let item = shape_type_text(node.get("items"));
            if item.contains('|') { format!("({item})[]") } else { format!("{item}[]") }
        }
        Some("object") => "object".into(),
        _ => "any".into(),
    }
}

pub fn param_summary(schema: &Value, chars: usize) -> String {
    let properties = schema.get("properties").and_then(Value::as_object).cloned().unwrap_or_default();
    let required: Vec<&str> = schema.get("required").and_then(Value::as_array).map(|r| r.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    let parts: Vec<String> = properties.iter().map(|(name, property)| format!("{name}{}: {}", if required.contains(&name.as_str()) { "" } else { "?" }, shape_type_text(Some(property)))).collect();
    if parts.is_empty() { "{}".into() } else { cut(&format!("{{ {} }}", parts.join("; ")), chars) }
}

pub fn without_nulls(value: &Value, top: bool) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(|item| without_nulls(item, false)).collect()),
        Value::Object(object) => {
            let mut out = Map::new();
            for (key, field) in object {
                if field.is_null() {
                    continue;
                }
                let many = SAID_ONCE.iter().find(|(single, _)| single == key).map(|(_, many)| *many);
                let listed = many.and_then(|many| object.get(many)).and_then(Value::as_array);
                let same = |other: Option<&Value>| !field.is_array() && !field.is_object() && other == Some(field);
                if listed.is_some_and(|list| list.iter().any(|entry| entry.as_object().is_some_and(|e| e.get("primary") == Some(&Value::Bool(true)) && same(e.get("value"))))) {
                    continue;
                }
                let kept = without_nulls(field, false);
                let empty = match &kept {
                    Value::Array(items) => items.is_empty(),
                    Value::Object(items) => items.is_empty(),
                    _ => false,
                };
                if !top && empty {
                    continue;
                }
                out.insert(key.clone(), kept);
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

pub fn clip_list_texts(value: &Value, chars: usize, in_list: bool) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(|item| clip_list_texts(item, chars, true)).collect()),
        Value::Object(object) => Value::Object(object.iter().map(|(k, v)| (k.clone(), clip_list_texts(v, chars, in_list))).collect()),
        Value::String(text) if in_list && units(text) > chars && text.chars().any(js_space) => Value::String(cut(text, chars)),
        other => other.clone(),
    }
}

#[derive(Clone)]
enum Step {
    Key(String),
    At(usize),
}

fn spots(value: &Value, texts: bool, path: &str, at: &[Step], found: &mut Vec<(Vec<Step>, String)>) {
    let mut visit = |step: Step, child: &Value, here: String| {
        let mut route = at.to_vec();
        route.push(step);
        match child {
            Value::Array(items) => {
                if !texts && !items.is_empty() {
                    found.push((route.clone(), here.clone()));
                }
                spots(child, texts, &here, &route, found);
            }
            Value::Object(_) => spots(child, texts, &here, &route, found),
            Value::String(text) if texts && units(text) > 200 => found.push((route, here)),
            _ => {}
        }
    };
    match value {
        Value::Array(items) => {
            for (index, child) in items.iter().enumerate() {
                visit(Step::At(index), child, format!("{path}[{index}]"));
            }
        }
        Value::Object(object) => {
            for (key, child) in object {
                visit(Step::Key(key.clone()), child, if path.is_empty() { key.clone() } else { format!("{path}.{key}") });
            }
        }
        _ => {}
    }
}

fn reach<'a>(value: &'a mut Value, route: &[Step]) -> Option<&'a mut Value> {
    let mut at = value;
    for step in route {
        at = match step {
            Step::Key(key) => at.get_mut(key)?,
            Step::At(index) => at.get_mut(*index)?,
        };
    }
    Some(at)
}

fn largest(data: &mut Value, texts: bool) -> Option<(Vec<Step>, String)> {
    let mut found = Vec::new();
    spots(data, texts, "", &[], &mut found);
    let mut sized: Vec<(Vec<Step>, String, usize)> = found
        .into_iter()
        .map(|(route, path)| {
            let size = reach(data, &route).map_or(0, |v| size_of(v));
            (route, path, size)
        })
        .collect();
    sized.sort_by(|a, b| b.2.cmp(&a.2));
    sized.into_iter().next().map(|(route, path, _)| (route, path))
}

pub fn fit_result(data: Map<String, Value>, chars: usize) -> Map<String, Value> {
    let mut data = Value::Object(data);
    if size_of(&data) <= chars {
        return into_map(data);
    }
    let mut notes = Vec::new();
    let room = chars - 400;
    for _ in 0..20 {
        if size_of(&data) <= room {
            break;
        }
        let Some((route, path)) = largest(&mut data, false) else { break };
        let list = reach(&mut data, &route).and_then(|v| v.as_array().cloned()).unwrap_or_default();
        let (mut low, mut high) = (0usize, list.len() as i64 - 1);
        while (low as i64) < high {
            let mid = (low as i64 + high + 1) / 2;
            if let Some(slot) = reach(&mut data, &route) {
                *slot = Value::Array(list[..mid as usize].to_vec());
            }
            if size_of(&data) <= room { low = mid as usize } else { high = mid - 1 }
        }
        if let Some(slot) = reach(&mut data, &route) {
            *slot = Value::Array(list[..low].to_vec());
        }
        notes.push(format!("{path} shows {low} of {}", list.len()));
    }
    for _ in 0..20 {
        if size_of(&data) <= room {
            break;
        }
        let Some((route, path)) = largest(&mut data, true) else { break };
        let over = size_of(&data) - room;
        if let Some(slot) = reach(&mut data, &route) {
            let text: Vec<u16> = slot.as_str().unwrap_or("").encode_utf16().collect();
            let keep = text.len().saturating_sub(over + 1);
            *slot = Value::String(format!("{}…", from16(&text[..keep])));
        }
        notes.push(format!("{path} is cut short"));
    }
    let mut data = into_map(data);
    data.insert("truncated".into(), Value::Bool(true));
    data.insert("note".into(), Value::String(format!("The answer was too long: {}. Ask again with a smaller limit, or narrow it with a filter or search.", notes.join("; "))));
    data
}

fn into_map(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

fn json_units(text: &[u16]) -> usize {
    let mut size = 2;
    let mut i = 0;
    while i < text.len() {
        let unit = text[i];
        size += match unit {
            0x22 | 0x5c | 0x08 | 0x0c | 0x0a | 0x0d | 0x09 => 2,
            0..=0x1f => 6,
            0xd800..=0xdbff => {
                if text.get(i + 1).is_some_and(|next| (0xdc00..=0xdfff).contains(next)) {
                    i += 1;
                    2
                } else {
                    6
                }
            }
            0xdc00..=0xdfff => 6,
            _ => 1,
        };
        i += 1;
    }
    size
}

fn splits_pair(text: &[u16], offset: usize) -> bool {
    let before = offset.checked_sub(1).and_then(|at| text.get(at));
    let after = text.get(offset);
    matches!((before, after), (Some(b), Some(a)) if (0xd800..=0xdbff).contains(b) && (0xdc00..=0xdfff).contains(a))
}

pub fn csv_page(data: &Map<String, Value>, operation_id: &str, offset: Option<usize>, budget: usize) -> Result<Map<String, Value>, ToolError> {
    let Some(Value::String(csv)) = data.get("csv") else { return Err(ToolError::internal("The export did not return its CSV.")) };
    if offset.is_none() && size_of(&Value::Object(data.clone())) <= budget {
        return Ok(data.clone());
    }
    let offset = offset.unwrap_or(0);
    let text: Vec<u16> = csv.encode_utf16().collect();
    if offset > text.len() || splits_pair(&text, offset) {
        return Err(ToolError::invalid("Use the csv_offset returned by this export."));
    }
    let note = "Append each csv slice in order. If csv_page.next_offset is present, repeat the same action, input, Sub-account and approval_id with csv_page.operation_id as operation_id and next_offset as csv_offset.";
    let mut page = data.clone();
    page.insert("csv".into(), json!(""));
    page.insert("note".into(), json!(note));
    page.insert("csv_page".into(), json!({ "operation_id": operation_id, "offset": offset, "total_chars": text.len(), "next_offset": text.len() }));
    let room = budget as i64 - size_of(&Value::Object(page.clone())) as i64;
    if room < 12 {
        return Err(ToolError::invalid("The export metadata exceeds the MCP response limit. Download this export through REST."));
    }
    let (mut low, mut high) = (0usize, (text.len() - offset).min(budget));
    while low < high {
        let n = (low + high).div_ceil(2);
        if json_units(&text[offset..offset + n]) as i64 - 2 <= room { low = n } else { high = n - 1 }
    }
    let mut end = offset + low;
    if splits_pair(&text, end) {
        end -= 1;
    }
    page.insert("csv".into(), Value::String(from16(&text[offset..end])));
    let mut info = Map::new();
    info.insert("operation_id".into(), json!(operation_id));
    info.insert("offset".into(), json!(offset));
    info.insert("total_chars".into(), json!(text.len()));
    if end < text.len() {
        info.insert("next_offset".into(), json!(end));
    }
    page.insert("csv_page".into(), Value::Object(info));
    Ok(page)
}

pub fn summary_of(data: &Map<String, Value>, place: Option<&Value>) -> String {
    let mut parts = Vec::new();
    if let Some(place) = place {
        let named = place.get("name").and_then(Value::as_str).or_else(|| place.get("id").and_then(Value::as_str)).unwrap_or("");
        parts.push(format!("In {named}."));
    }
    let mut lists: Vec<(&String, usize)> = data.iter().filter_map(|(k, v)| v.as_array().map(|a| (k, a.len()))).collect();
    lists.sort_by(|a, b| b.1.cmp(&a.1));
    let count = data.get("count").and_then(Value::as_f64);
    let paged = count.is_some() || data.contains_key("cursor") || data.contains_key("nextCursor");
    if let Some((name, length)) = lists.first() {
        if lists.len() == 1 || paged {
            let of = match count {
                Some(count) if count != *length as f64 => format!(" of {}", madops_base_core::json::js_number(count)),
                _ => String::new(),
            };
            parts.push(format!("{length}{of} {name}."));
        }
    }
    if data.get("cursor").is_some_and(Value::is_string) || data.get("nextCursor").is_some_and(Value::is_string) {
        parts.push("More follow: pass cursor for the next page.".into());
    }
    if data.get("truncated") == Some(&Value::Bool(true)) {
        if let Some(note) = data.get("note").and_then(Value::as_str) {
            parts.push(note.to_owned());
        }
    }
    parts.join(" ")
}
