// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, LazyLock};

use madops_base::collate::locale_compare;
use madops_base::front::code_mode::assistant_schema;
use madops_base::front::rest::KEY_QUOTA;
use madops_base::front::{APPROVAL_ID_HEADER, OPERATION_ID_HEADER, SUB_ACCOUNT_HEADER, rest_route};
use madops_base::identity::provider::sign_in_endpoints;
use madops_base::indexmap::IndexMap;
use madops_base::json::stringify;
use madops_base::kit::output_json_schema;
use madops_base::shared::money::MAX_SAFE_INTEGER;
use madops_base::tool::{Sensitivity, Tool, ToolScope};
use regex::Regex;
use serde_json::{Map, Value, json};

use super::openapi_areas::area_of;
use crate::access::common::SENSITIVE_KINDS;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Edition {
    V31,
    V30,
}

pub struct Asked<'a> {
    pub tools: &'a [Arc<Tool>],
    pub brand: &'a str,
    pub host: &'a str,
    pub version: &'a str,
    pub edition: Edition,
    pub approvals: bool,
}

const SHARED_FROM: usize = 160;
const NESTED: [&str; 4] = ["anyOf", "oneOf", "allOf", "prefixItems"];
const KEYED: [&str; 3] = ["properties", "patternProperties", "$defs"];
const SINGLE: [&str; 4] = ["items", "additionalProperties", "propertyNames", "not"];

static PRODUCT_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)madops|mados").expect("product name pattern"));

fn unbranded(text: &str) -> String {
    PRODUCT_NAME.replace_all(text, "the app").into_owned()
}

fn pascal(text: &str) -> String {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(|word| format!("{}{}", word[..1].to_ascii_uppercase(), &word[1..]))
        .collect()
}

fn one_of_many(name: &str) -> String {
    match name {
        _ if name.ends_with("ies") => format!("{}y", &name[..name.len() - 3]),
        _ if name.ends_with('s') && !name.ends_with("ss") => name[..name.len() - 1].to_owned(),
        _ => format!("{name}Item"),
    }
}

fn hash_into(value: &Value, top: bool, hasher: &mut DefaultHasher) -> usize {
    match value {
        Value::Object(map) => {
            0u8.hash(hasher);
            let mut size = 2;
            for (key, item) in map.iter().filter(|(key, item)| !(top && *key == "description" && item.is_string())) {
                key.hash(hasher);
                size += key.len() + 4 + hash_into(item, false, hasher);
            }
            1u8.hash(hasher);
            size
        }
        Value::Array(items) => {
            2u8.hash(hasher);
            let size = items.iter().map(|item| 1 + hash_into(item, false, hasher)).sum::<usize>();
            3u8.hash(hasher);
            size + 2
        }
        other => {
            let text = stringify(other);
            text.hash(hasher);
            text.len()
        }
    }
}

fn digest(schema: &Value) -> (u64, usize) {
    let mut hasher = DefaultHasher::new();
    let size = hash_into(schema, true, &mut hasher);
    (hasher.finish(), size)
}

fn shareable(schema: &Value) -> bool {
    schema.get("properties").is_some_and(Value::is_object) || schema.get("enum").is_some_and(Value::is_array) || schema.get("anyOf").is_some_and(Value::is_array)
}

fn inside(schema: &Value, at: &str, each: &mut dyn FnMut(&Value, &str) -> Value) -> Value {
    let Value::Object(map) = schema else { return schema.clone() };
    let mut out = Map::new();
    for (key, value) in map {
        let made = match (key.as_str(), value) {
            (key, Value::Object(held)) if KEYED.contains(&key) => Value::Object(held.iter().map(|(name, one)| (name.clone(), each(one, name))).collect()),
            (key, Value::Array(all)) if NESTED.contains(&key) => Value::Array(all.iter().map(|one| each(one, at)).collect()),
            ("items", Value::Object(_)) => each(value, &one_of_many(at)),
            (key, Value::Object(_)) if SINGLE.contains(&key) => each(value, at),
            _ => value.clone(),
        };
        out.insert(key.clone(), made);
    }
    Value::Object(out)
}

#[derive(Default)]
struct Shapes {
    seen: HashMap<u64, usize>,
    names: HashMap<u64, String>,
    taken: HashSet<String>,
    made: Map<String, Value>,
}

impl Shapes {
    fn hoist(&mut self, mut schema: Value, area: &str) -> Value {
        let Some(Value::Object(defs)) = schema.as_object_mut().and_then(|map| map.shift_remove("$defs")) else { return schema };
        let (whole, _) = digest(&Value::Object(defs.clone()));
        let mut names: HashMap<String, String> = HashMap::new();
        let mut fresh = Vec::new();
        for key in defs.keys() {
            let mut hasher = DefaultHasher::new();
            (whole, key).hash(&mut hasher);
            let id = hasher.finish();
            let name = match self.names.get(&id) {
                Some(name) => name.clone(),
                None => {
                    let own = if key.starts_with("__") { format!("{area}Part") } else { pascal(key) };
                    let name = self.name(id, &own, area);
                    fresh.push((key.clone(), name.clone()));
                    name
                }
            };
            names.insert(format!("#/$defs/{key}"), pointer(&name));
        }
        for (key, name) in fresh {
            let made = pointed(&defs[&key], &names);
            self.made.insert(name, made);
        }
        pointed(&schema, &names)
    }

    fn name(&mut self, id: u64, own: &str, area: &str) -> String {
        let hashed = || format!("{own}{:04x}", id & 0xffff);
        let name = [own.to_owned(), format!("{area}{own}"), hashed(), format!("{own}{id:016x}")].into_iter().find(|name| !name.is_empty() && !self.taken.contains(name)).unwrap_or_else(hashed);
        self.taken.insert(name.clone());
        self.names.insert(id, name.clone());
        name
    }

    fn count(&mut self, schema: &Value) {
        if shareable(schema) {
            let (id, size) = digest(schema);
            if size >= SHARED_FROM {
                let times = self.seen.entry(id).or_default();
                *times += 1;
                if *times > 1 {
                    return;
                }
            }
        }
        inside(schema, "", &mut |one, _| {
            self.count(one);
            Value::Null
        });
    }

    fn place(&mut self, schema: &Value, at: &str, area: &str) -> Value {
        if shareable(schema) {
            let (id, size) = digest(schema);
            if size >= SHARED_FROM && self.seen.get(&id).is_some_and(|times| *times > 1) {
                let name = match self.names.get(&id) {
                    Some(name) => name.clone(),
                    None => {
                        let name = self.name(id, &pascal(at), area);
                        let mut own = schema.clone();
                        if let Value::Object(map) = &mut own {
                            map.shift_remove("description");
                        }
                        let made = inside(&own, at, &mut |one, at| self.place(one, at, area));
                        self.made.insert(name.clone(), made);
                        name
                    }
                };
                let mut out = Map::from_iter([("$ref".to_owned(), Value::String(pointer(&name)))]);
                if let Some(said) = schema.get("description") {
                    out.insert("description".into(), said.clone());
                }
                return Value::Object(out);
            }
        }
        inside(schema, at, &mut |one, at| self.place(one, at, area))
    }
}

fn pointer(name: &str) -> String {
    format!("#/components/schemas/{name}")
}

fn pointed(schema: &Value, names: &HashMap<String, String>) -> Value {
    let mut out = inside(schema, "", &mut |one, _| pointed(one, names));
    if let Some(Value::String(at)) = out.get_mut("$ref")
        && let Some(name) = names.get(at.as_str())
    {
        *at = name.clone();
    }
    out
}

fn no_value() -> Value {
    json!({ "type": "string", "nullable": true, "enum": [null] })
}

fn lean(schema: &Value, answered: bool) -> Value {
    let mut out = inside(schema, "", &mut |one, _| lean(one, answered));
    if let Value::Object(map) = &mut out {
        if map.get("format").and_then(Value::as_str).is_some_and(|format| ["uuid", "date-time", "date", "email"].contains(&format)) {
            map.shift_remove("pattern");
        }
        for limit in ["minimum", "maximum"] {
            if map.get(limit).and_then(Value::as_i64).is_some_and(|limit| limit.abs() == MAX_SAFE_INTEGER) {
                map.shift_remove(limit);
            }
        }
        if answered && map.get("additionalProperties") == Some(&json!(false)) {
            map.shift_remove("additionalProperties");
        }
    }
    out
}

fn is_null_type(schema: &Value) -> bool {
    schema.get("type").and_then(Value::as_str) == Some("null")
}

fn allow_null(map: &mut Map<String, Value>) {
    map.insert("nullable".into(), json!(true));
    if let Some(Value::Array(choices)) = map.get_mut("enum")
        && !choices.contains(&Value::Null)
    {
        choices.push(Value::Null);
    }
}

fn older(schema: &Value) -> Value {
    if let Value::Bool(any) = schema {
        return if *any { json!({}) } else { json!({ "not": {} }) };
    }
    if is_null_type(schema) {
        let mut out = no_value();
        if let Some(said) = schema.get("description") {
            out["description"] = said.clone();
        }
        return out;
    }
    let Value::Object(mut map) = schema.clone() else { return schema.clone() };
    if let Some(target) = map.shift_remove("$ref") {
        let target = json!({ "$ref": target });
        if map.is_empty() {
            return target;
        }
        map.insert("allOf".into(), json!([target]));
        return Value::Object(map);
    }
    for gone in ["$schema", "$id", "$comment", "propertyNames"] {
        map.shift_remove(gone);
    }
    if let Some(Value::Array(first)) = map.shift_remove("prefixItems") {
        let rest = map.shift_remove("items").filter(Value::is_object);
        if rest.is_none() {
            map.insert("maxItems".into(), json!(first.len()));
        }
        let mut each: Vec<Value> = Vec::new();
        for one in first.into_iter().chain(rest) {
            if !each.contains(&one) {
                each.push(one);
            }
        }
        map.insert("items".into(), if each.len() == 1 { each.remove(0) } else { json!({ "anyOf": each }) });
    }
    if let Some(Value::Object(patterns)) = map.shift_remove("patternProperties") {
        let mut held: Vec<Value> = patterns.into_iter().map(|(_, one)| one).collect();
        map.insert("additionalProperties".into(), if held.len() == 1 { held.remove(0) } else { json!({ "anyOf": held }) });
    }
    if let Some(fixed) = map.shift_remove("const") {
        map.insert("enum".into(), json!([fixed]));
    }
    if let Some(encoding) = map.shift_remove("contentEncoding")
        && encoding == "base64"
        && !map.contains_key("pattern")
    {
        map.insert("format".into(), json!("byte"));
    }
    for (strict, plain, tighter) in [("exclusiveMinimum", "minimum", f64::ge as fn(&f64, &f64) -> bool), ("exclusiveMaximum", "maximum", f64::le)] {
        if let Some(limit) = map.shift_remove(strict) {
            let holds = match (limit.as_f64(), map.get(plain).and_then(Value::as_f64)) {
                (Some(limit), Some(other)) => tighter(&limit, &other),
                _ => true,
            };
            if holds {
                map.insert(plain.into(), limit);
                map.insert(strict.into(), json!(true));
            }
        }
    }
    if let Some(Value::Array(kinds)) = map.get("type").cloned() {
        map.shift_remove("type");
        let mut named: Vec<Value> = kinds.iter().filter(|kind| *kind != "null").cloned().collect();
        let nullable = named.len() < kinds.len();
        if named.len() == 1 {
            map.insert("type".into(), named.remove(0));
            if nullable {
                allow_null(&mut map);
            }
        } else {
            let mut any: Vec<Value> = named.into_iter().map(|kind| json!({ "type": kind })).collect();
            if nullable {
                any.push(json!({ "type": "null" }));
            }
            map.insert("anyOf".into(), Value::Array(any));
        }
    }
    for key in ["anyOf", "oneOf"] {
        let Some(Value::Array(all)) = map.get(key).cloned() else { continue };
        let mut left: Vec<Value> = all.iter().filter(|one| !is_null_type(one)).cloned().collect();
        if left.len() == all.len() {
            continue;
        }
        let typed = |one: &Value| one.get("$ref").is_none() && (one.get("type").is_some_and(Value::is_string) || one.get("const").is_some_and(Value::is_string));
        if left.len() == 1 && typed(&left[0]) && left[0].as_object().is_some_and(|one| one.keys().all(|key| key == "description" || !map.contains_key(key))) {
            let Value::Object(only) = older(&left.remove(0)) else { continue };
            map.shift_remove(key);
            for (name, value) in only {
                map.entry(name).or_insert(value);
            }
            map.entry("type").or_insert_with(|| json!("string"));
            allow_null(&mut map);
            return Value::Object(map);
        }
        left.push(json!({ "type": "null" }));
        map.insert(key.into(), Value::Array(left));
    }
    if map.get("type").and_then(Value::as_str) == Some("array") && !map.contains_key("items") {
        map.insert("items".into(), json!({}));
    }
    inside(&Value::Object(map), "", &mut |one, _| older(one))
}

fn plain(schema: &Value) -> bool {
    if let Some(choices) = schema.get("anyOf").or_else(|| schema.get("oneOf")).and_then(Value::as_array) {
        return choices.iter().all(plain);
    }
    if schema.get("const").is_some_and(|one| !one.is_object() && !one.is_array()) || schema.get("enum").is_some() {
        return true;
    }
    match schema.get("type") {
        Some(Value::String(kind)) => matches!(kind.as_str(), "string" | "number" | "integer" | "boolean" | "null"),
        Some(Value::Array(kinds)) => kinds.iter().all(|kind| kind != "object" && kind != "array"),
        _ => false,
    }
}

fn fits_a_query(input: &Value) -> bool {
    let listed = |schema: &Value| schema.get("type").and_then(Value::as_str) == Some("array") && schema.get("items").is_some_and(plain);
    let fits = |schema: &Value| match schema.get("anyOf").and_then(Value::as_array) {
        Some(choices) => choices.iter().all(|one| plain(one) || listed(one)),
        None => plain(schema) || listed(schema),
    };
    input.get("type").and_then(Value::as_str) == Some("object")
        && !["anyOf", "oneOf", "allOf"].iter().any(|key| input.get(*key).is_some())
        && !input.get("additionalProperties").is_some_and(Value::is_object)
        && input.get("properties").and_then(Value::as_object).is_none_or(|fields| fields.values().all(fits))
}

fn example_of(tool: &Tool, input: &Value) -> Option<Value> {
    let shown = input.get("properties").and_then(Value::as_object);
    let known = |example: &Value| match (example, shown) {
        (Value::Object(given), Some(shown)) => input.get("additionalProperties").is_some_and(|more| *more != json!(false)) || given.keys().all(|key| shown.contains_key(key)),
        _ => true,
    };
    let named = |example: &Value| PRODUCT_NAME.is_match(&stringify(example));
    let fit = || tool.examples.iter().filter(|example| known(example) && !named(example));
    fit().find(|example| **example != json!({})).or_else(|| fit().next()).cloned()
}

fn sensitive_of(tool: &Tool) -> Option<&Sensitivity> {
    tool.sensitive.as_ref().filter(|rule| !rule.agents_only)
}

fn sensitive_scope(rule: &Sensitivity) -> Option<String> {
    let kind = rule.kind.as_str();
    SENSITIVE_KINDS.contains(&kind).then(|| format!("sensitive.{kind}"))
}

pub fn within_a_scope(tool: &Tool) -> bool {
    sensitive_of(tool).is_none_or(|rule| rule.applies_to.is_some() || sensitive_scope(rule).is_some())
}

fn scopes_of(tool: &Tool) -> Vec<String> {
    if tool.caller_own || tool.app_own {
        return Vec::new();
    }
    let mut scopes = vec![format!("{}.{}", tool.permission.module, tool.permission.action.as_str())];
    scopes.extend(sensitive_of(tool).filter(|rule| rule.applies_to.is_none()).and_then(sensitive_scope));
    scopes
}

fn said_of(tool: &Tool) -> String {
    let mut said = unbranded(tool.description);
    if let Some(rule) = sensitive_of(tool) {
        said += &match (sensitive_scope(rule), &rule.applies_to) {
            (Some(scope), None) => format!(" A sensitive action: a key or app needs the scope {scope} too."),
            (Some(scope), Some(_)) => format!(" Some calls are sensitive ({}): a key or app needs the scope {scope} too for those.", rule.kind.as_str().replace('-', " ")),
            (None, _) => format!(" Some calls are sensitive ({}): a key or app can't make those.", rule.kind.as_str().replace('-', " ")),
        };
    }
    said
}

struct Described {
    tag: &'static str,
    path: String,
    operation: Value,
    method: &'static str,
}

fn describe(tool: &Tool, shapes: &mut Shapes, input: &Value, output: &Value, asked: &Asked<'_>) -> Described {
    let area = pascal(tool.name.split('.').next().unwrap_or_default());
    let in_query = !tool.changes() && fits_a_query(input);
    let in_edition = |schema: &Value| if asked.edition == Edition::V30 { older(schema) } else { schema.clone() };
    let example = example_of(tool, input);
    let headers = [("SubAccountId", tool.scope != ToolScope::Account), ("OperationId", tool.changes()), ("ApprovalId", asked.approvals && tool.sensitive.is_some())];
    let mut parameters: Vec<Value> = headers.iter().filter(|(_, taken)| *taken).map(|(name, _)| json!({ "$ref": format!("#/components/parameters/{name}") })).collect();
    let mut operation = Map::new();
    let about = area_of(tool);
    operation.insert("tags".into(), json!([about.title]));
    operation.insert("operationId".into(), json!(tool.name));
    operation.insert("summary".into(), json!(unbranded(tool.title)));
    operation.insert("description".into(), json!(said_of(tool)));
    let scopes = scopes_of(tool);
    if !scopes.is_empty() {
        operation.insert("security".into(), json!([{ "bearer": [] }, { "oauth2": scopes }]));
    }
    if in_query {
        let required: Vec<&str> = input.get("required").and_then(Value::as_array).map(|all| all.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
        for (name, schema) in input.get("properties").and_then(Value::as_object).into_iter().flatten() {
            let mut schema = shapes.place(schema, name, &area);
            let said = schema.as_object_mut().and_then(|map| map.shift_remove("description"));
            let mut parameter = Map::from_iter([("name".to_owned(), json!(name)), ("in".to_owned(), json!("query"))]);
            if required.contains(&name.as_str()) {
                parameter.insert("required".into(), json!(true));
            }
            if let Some(said) = said {
                parameter.insert("description".into(), said);
            }
            parameter.insert("schema".into(), in_edition(&schema));
            if let Some(value) = example.as_ref().and_then(|example| example.get(name)) {
                parameter.insert("example".into(), value.clone());
            }
            parameters.push(Value::Object(parameter));
        }
    }
    if !parameters.is_empty() {
        operation.insert("parameters".into(), Value::Array(parameters));
    }
    if !in_query {
        let mut content = Map::from_iter([("schema".to_owned(), in_edition(&shapes.place(input, &format!("{} input", tool.name), "")))]);
        if let Some(example) = example {
            content.insert("example".into(), example);
        }
        operation.insert("requestBody".into(), json!({ "required": true, "content": { "application/json": content } }));
    }
    let data = shapes.place(output, &format!("{} output", tool.name), "");
    let changed = if tool.changes() { json!({ "$ref": pointer("Operation") }) } else { json!({ "type": "null" }) };
    let answer = json!({ "type": "object", "required": ["data", "operation"], "properties": { "data": data, "operation": changed } });
    operation.insert(
        "responses".into(),
        json!({ "200": { "description": "Done.", "content": { "application/json": { "schema": in_edition(&answer) } } }, "default": { "$ref": "#/components/responses/Refused" } }),
    );
    let method = if in_query { "get" } else { "post" };
    Described { tag: about.title, path: rest_route(tool).path, operation: Value::Object(operation), method }
}

fn own_shapes() -> [(&'static str, Value); 2] {
    let text = |said: &str| json!({ "type": "string", "description": said });
    [
        (
            "Operation",
            json!({
                "type": "object",
                "description": "The change that was made.",
                "required": ["id", "replayed", "derived"],
                "properties": {
                    "id": text("The change's id: the Operation-Id you sent, or one made for it."),
                    "replayed": { "type": "boolean", "description": "Whether this is the saved result of an earlier call with the same id: nothing was done twice." },
                    "derived": { "type": "boolean", "description": "Whether the id was made from what you sent, so the same call repeated soon answers this result." },
                    "note": { "type": "string" },
                    "entryId": text("Its line in the Activity log."),
                },
            }),
        ),
        (
            "Refusal",
            json!({
                "type": "object",
                "required": ["error"],
                "properties": { "error": {
                    "type": "object",
                    "required": ["code", "message"],
                    "properties": {
                        "code": { "type": "string", "enum": ["invalid_input", "unauthenticated", "forbidden", "approval_required", "closed_to_surface", "not_found", "unknown_tool", "operation_conflict", "operation_in_progress", "quota_exceeded", "internal"] },
                        "message": text("What went wrong, in words for a person."),
                        "reason": { "type": "string" },
                        "fields": { "type": "array", "description": "The fields that were wrong.", "items": { "type": "object", "required": ["path", "message"], "properties": { "path": { "type": "string" }, "message": { "type": "string" } } } },
                        "suggestions": { "type": "array", "items": { "type": "string" } },
                        "retryAfterSeconds": { "type": "number", "description": "When to try again." },
                    },
                } },
            }),
        ),
    ]
}

fn about(brand: &str) -> String {
    let (calls, seconds) = KEY_QUOTA;
    format!(
        "Everything {brand} does, as a REST API.\n\n\
         Send your key as `Authorization: Bearer <key>`; keys are made in Settings, under API keys. A key that reaches several Sub-accounts names one in `{SUB_ACCOUNT_HEADER}`. In a web page or plugin, use a scoped key with few rights and an expiry date: whoever opens the page can read it.\n\n\
         An action that only reads is a GET with its input in the query string; a list repeats its name. Sent as a POST with the same input as JSON it reads just the same, and an input with parts inside it is only taken that way. Every change is a POST with JSON in the body: give it an `{OPERATION_ID_HEADER}` of your own, and sending it again after a lost answer never does it twice.\n\n\
         An answer is `{{ \"data\": …, \"operation\": … }}`, a refusal `{{ \"error\": {{ \"code\", \"message\" }} }}`. Each key may make {calls} calls every {seconds} seconds in each Sub-account; past that it gets a 429 whose `Retry-After` says when to go on."
    )
}

pub fn document(asked: &Asked<'_>) -> Value {
    let Asked { tools, brand, host, version, edition, .. } = *asked;
    let mut shapes = Shapes { taken: own_shapes().iter().map(|(name, _)| (*name).to_owned()).collect(), ..Shapes::default() };
    let mut read: Vec<(&Tool, Value, Value)> = Vec::with_capacity(tools.len());
    for tool in tools {
        let area = pascal(tool.name.split('.').next().unwrap_or_default());
        let input = shapes.hoist(lean(&assistant_schema(tool), false), &area);
        let output = shapes.hoist(lean(&output_json_schema(tool), true), &area);
        shapes.count(&input);
        shapes.count(&output);
        read.push((tool, input, output));
    }
    let hoisted: Vec<(String, Value)> = std::mem::take(&mut shapes.made).into_iter().collect();
    for (_, schema) in &hoisted {
        shapes.count(schema);
    }
    let mut paths = Map::new();
    let mut tags: Vec<&'static str> = Vec::new();
    for (tool, input, output) in &read {
        let made = describe(tool, &mut shapes, input, output, asked);
        if !tags.contains(&made.tag) {
            tags.push(made.tag);
        }
        paths.insert(made.path, json!({ made.method: made.operation }));
    }
    for (name, schema) in &hoisted {
        let made = inside(schema, name, &mut |one, at| shapes.place(one, at, name));
        shapes.made.insert(name.clone(), made);
    }
    let mut schemas: Vec<(String, Value)> = std::mem::take(&mut shapes.made).into_iter().chain(own_shapes().map(|(name, schema)| (name.to_owned(), schema))).collect();
    schemas.sort_by(|(a, _), (b, _)| a.cmp(b));
    let schemas: Map<String, Value> = schemas.into_iter().map(|(name, schema)| (name, if edition == Edition::V30 { older(&schema) } else { schema })).collect();

    let mut scopes = IndexMap::new();
    for scope in tools.iter().flat_map(|tool| scopes_of(tool).into_iter().chain(sensitive_of(tool).and_then(sensitive_scope))) {
        let (module, action) = scope.split_once('.').unwrap_or((&scope, ""));
        let said = if module == "sensitive" { format!("Sensitive actions: {}", action.replace('-', " ")) } else { format!("{} in {}", action.replace('-', " "), module.replace('-', " ")) };
        scopes.entry(scope).or_insert(said);
    }
    scopes.sort_by(|a, _, b, _| locale_compare(a, b));
    let scopes: Map<String, Value> = scopes.into_iter().map(|(scope, said)| (scope, Value::String(said))).collect();
    let sign_in = sign_in_endpoints(host);
    let header = |name: &str, said: &str| json!({ "name": name, "in": "header", "required": false, "schema": { "type": "string" }, "description": said });
    let mut parameters = json!({
        "SubAccountId": header(SUB_ACCOUNT_HEADER, "The id of the Sub-account to act in. Leave it out when the key reaches one Sub-account only, or for an action of the whole Account."),
        "OperationId": header(OPERATION_ID_HEADER, "An id you choose for this change, 8 to 128 characters. Sending the change again with the same id answers the saved result instead of doing it twice."),
    });
    if asked.approvals {
        parameters["ApprovalId"] = header(APPROVAL_ID_HEADER, "The approval a refusal named, once a person has given it.");
    }
    json!({
        "openapi": if edition == Edition::V30 { "3.0.3" } else { "3.1.0" },
        "info": { "title": format!("{brand} API"), "version": version, "description": about(brand) },
        "servers": [{ "url": format!("https://{host}/api") }],
        "security": [{ "bearer": [] }, { "oauth2": [] }],
        "components": {
            "securitySchemes": {
                "bearer": { "type": "http", "scheme": "bearer", "description": "A key's secret, an App's credential, or a JWT from this Brand's sign-in service." },
                "openIdConnect": { "type": "openIdConnect", "openIdConnectUrl": sign_in.discovery, "description": "This Brand's sign-in service." },
                "oauth2": {
                    "type": "oauth2",
                    "description": "An App's sign-in: the authorization code flow (PKCE's S256 when the app sends a challenge) at this Brand's sign-in service, with the developer app's client id and secret. The access token is a JWT naming that client; it acts as the App installed here, within the scopes approved at install and its installer's Role and reach. Ask for offline_access to get a refresh token.",
                    "flows": { "authorizationCode": { "authorizationUrl": sign_in.authorization, "tokenUrl": sign_in.token, "refreshUrl": sign_in.token, "scopes": scopes } },
                },
            },
            "parameters": parameters,
            "responses": {
                "Refused": {
                    "description": "Refused: 400 the input, 401 the key, 403 its rights, 404 no such thing, 409 the Operation-Id was used for something else or is still at work, 429 too many calls (Retry-After says when to go on), 500 our side.",
                    "content": { "application/json": { "schema": { "$ref": pointer("Refusal") } } },
                },
            },
            "schemas": schemas,
        },
        "tags": super::openapi_areas::AREAS.iter().filter(|area| tags.contains(&area.title)).map(|area| json!({ "name": area.title, "description": area.about })).collect::<Vec<_>>(),
        "paths": paths,
    })
}
