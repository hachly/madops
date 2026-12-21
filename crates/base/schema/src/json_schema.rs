// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use crate::js::{JsRegex, number_value, value_string};
use crate::parse::{In, optin, optout, values_of};
use crate::{Check, CheckKind, Def, Schema};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Io {
    Input,
    Output,
}

const MARK: &str = "\u{0}seen";

fn marker(i: usize) -> Value {
    json!({ MARK: i })
}

fn marker_of(v: &Value) -> Option<usize> {
    v.as_object().filter(|m| m.len() == 1).and_then(|m| m.get(MARK)).and_then(Value::as_u64).map(|n| n as usize)
}

#[derive(Default)]
struct Entry {
    schema: Map<String, Value>,
    def: Option<Map<String, Value>>,
    def_id: Option<String>,
    reference: Option<usize>,
    flattened: bool,
    count: usize,
    cycle: bool,
    id: Option<String>,
}

struct Gen {
    io: Io,
    entries: Vec<Entry>,
    index: HashMap<usize, usize>,
    stack: Vec<usize>,
    counter: usize,
    intersections: Vec<Value>,
    records: Vec<usize>,
}

#[derive(Default)]
struct Agg {
    minimum: Option<f64>,
    maximum: Option<f64>,
    exclusive_minimum: Option<f64>,
    exclusive_maximum: Option<f64>,
    multiple_of: Vec<f64>,
    format: Option<String>,
    is_int: bool,
    patterns: Vec<Arc<JsRegex>>,
    content_encoding: Option<String>,
    lax: bool,
}

fn narrow_min(slot: &mut Option<f64>, value: f64) {
    if slot.is_none_or(|current| value > current) {
        *slot = Some(value);
    }
}

fn narrow_max(slot: &mut Option<f64>, value: f64) {
    if slot.is_none_or(|current| value < current) {
        *slot = Some(value);
    }
}

fn number_range(format: &str) -> (f64, f64) {
    match format {
        "safeint" => (crate::MIN_SAFE_INTEGER, crate::MAX_SAFE_INTEGER),
        "int32" => (-2_147_483_648.0, 2_147_483_647.0),
        "uint32" => (0.0, 4_294_967_295.0),
        "float32" => (-3.4028234663852886e38, 3.4028234663852886e38),
        _ => (-f64::MAX, f64::MAX),
    }
}

fn aggregate(checks: &[Arc<Check>]) -> Agg {
    let mut agg = Agg::default();
    let set_format = |agg: &mut Agg, format: &str| {
        agg.format = Some(format.into());
        if format.contains("int") {
            agg.is_int = true;
        }
    };
    for check in checks {
        match &check.kind {
            CheckKind::GreaterThan { value, inclusive } => {
                if *inclusive {
                    narrow_min(&mut agg.minimum, *value)
                } else {
                    narrow_min(&mut agg.exclusive_minimum, *value)
                }
            }
            CheckKind::LessThan { value, inclusive } => {
                if *inclusive {
                    narrow_max(&mut agg.maximum, *value)
                } else {
                    narrow_max(&mut agg.exclusive_maximum, *value)
                }
            }
            CheckKind::MultipleOf(v) => {
                if !agg.multiple_of.contains(v) {
                    agg.multiple_of.push(*v);
                }
            }
            CheckKind::NumberFormat(format) => {
                set_format(&mut agg, format);
                let (min, max) = number_range(format);
                narrow_min(&mut agg.minimum, min);
                narrow_max(&mut agg.maximum, max);
            }
            CheckKind::MinLength(n) => narrow_min(&mut agg.minimum, *n as f64),
            CheckKind::MaxLength(n) => narrow_max(&mut agg.maximum, *n as f64),
            CheckKind::LengthEquals(n) => {
                narrow_min(&mut agg.minimum, *n as f64);
                narrow_max(&mut agg.maximum, *n as f64);
            }
            CheckKind::StringFormat(format) => {
                set_format(&mut agg, &format.format);
                if let Some(pattern) = &format.pattern
                    && !agg.patterns.iter().any(|p| Arc::ptr_eq(p, pattern))
                {
                    agg.patterns.push(pattern.clone());
                }
                if format.format == "base64" || format.format == "base64url" {
                    agg.content_encoding = Some(format.format.clone());
                }
                if format.lax {
                    agg.lax = true;
                }
            }
            _ => {}
        }
    }
    agg
}

fn json_format(format: &str) -> &str {
    match format {
        "guid" => "uuid",
        "url" => "uri",
        "datetime" => "date-time",
        "json_string" => "json-string",
        "regex" => "",
        other => other,
    }
}

fn exact_pattern(source: &str) -> &str {
    if source == crate::BASE64_CHARSET { crate::BASE64_EXACT } else { source }
}

fn type_of(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) | Value::Object(_) => "object",
    }
}

fn input_optin(schema: &Schema) -> In {
    match &schema.0.def {
        Def::Pipe(input, output) if matches!(input.0.def, Def::Transform(_)) => input_optin(output),
        Def::Catch(inner, _) => input_optin(inner),
        _ => optin(schema),
    }
}

fn is_transforming(schema: &Schema, seen: &mut Vec<usize>) -> bool {
    let ptr = Arc::as_ptr(&schema.0) as usize;
    if seen.contains(&ptr) {
        return false;
    }
    seen.push(ptr);
    match &schema.0.def {
        Def::Transform(_) => true,
        Def::Array(inner) | Def::Optional(inner) | Def::NonOptional(inner) | Def::Nullable(inner) | Def::Readonly(inner) | Def::Default(inner, _) | Def::Prefault(inner, _) | Def::Catch(inner, _) => is_transforming(inner, seen),
        Def::Lazy(lazy) => is_transforming(lazy.inner(), seen),
        Def::Intersection(a, b) | Def::Pipe(a, b) => is_transforming(a, seen) || is_transforming(b, seen),
        Def::Record { key, value, .. } => is_transforming(key, seen) || is_transforming(value, seen),
        Def::Object { shape, .. } => shape.iter().any(|(_, s)| is_transforming(s, seen)),
        Def::Union(options) | Def::DiscriminatedUnion { options, .. } => options.iter().any(|s| is_transforming(s, seen)),
        Def::Tuple { items, rest } => items.iter().any(|s| is_transforming(s, seen)) || rest.as_ref().is_some_and(|s| is_transforming(s, seen)),
        _ => false,
    }
}

fn assign_props(target: &mut Map<String, Value>, source: &Map<String, Value>) {
    for (k, v) in source {
        target.insert(k.clone(), v.clone());
    }
}

const FOLDABLE: [&str; 4] = ["type", "properties", "required", "additionalProperties"];

impl Gen {
    fn process(&mut self, schema: &Schema) -> Value {
        let ptr = Arc::as_ptr(&schema.0) as usize;
        if let Some(&i) = self.index.get(&ptr) {
            self.entries[i].count += 1;
            if self.stack.contains(&ptr) {
                self.entries[i].cycle = true;
            }
            return marker(i);
        }
        let i = self.entries.len();
        self.entries.push(Entry { count: 1, ..Entry::default() });
        self.index.insert(ptr, i);
        self.stack.push(ptr);
        let mut json = Map::new();
        self.processor(schema, i, &mut json);
        self.stack.pop();
        let node = &schema.0;
        for (k, v) in &node.meta {
            json.insert(k.clone(), v.clone());
        }
        if self.io == Io::Input && is_transforming(schema, &mut Vec::new()) {
            json.shift_remove("examples");
            json.shift_remove("default");
        }
        if let Some(prefault) = json.shift_remove("_prefault")
            && self.io == Io::Input
            && !json.contains_key("default")
        {
            json.insert("default".into(), prefault);
        }
        let entry = &mut self.entries[i];
        entry.schema = json;
        entry.id = node.meta.iter().find(|(k, _)| k == "id").and_then(|(_, v)| v.as_str().map(String::from));
        marker(i)
    }

    fn inner(&mut self, i: usize, inner: &Schema) {
        let m = self.process(inner);
        self.entries[i].reference = marker_of(&m);
    }

    fn processor(&mut self, schema: &Schema, i: usize, json: &mut Map<String, Value>) {
        let node = &schema.0;
        match &node.def {
            Def::String { .. } => {
                json.insert("type".into(), "string".into());
                let agg = aggregate(&node.checks);
                if let Some(min) = agg.minimum {
                    json.insert("minLength".into(), number_value(min));
                }
                if let Some(max) = agg.maximum {
                    json.insert("maxLength".into(), number_value(max));
                }
                if let Some(format) = &agg.format {
                    let mapped = json_format(format);
                    if !mapped.is_empty() && format != "time" && !agg.lax {
                        json.insert("format".into(), mapped.into());
                    }
                }
                if let Some(encoding) = &agg.content_encoding {
                    json.insert("contentEncoding".into(), encoding.clone().into());
                }
                match agg.patterns.len() {
                    0 => {}
                    1 => {
                        json.insert("pattern".into(), exact_pattern(&agg.patterns[0].source).into());
                    }
                    _ => {
                        json.insert("allOf".into(), Value::Array(agg.patterns.iter().map(|p| json!({ "pattern": exact_pattern(&p.source) })).collect()));
                    }
                }
            }
            Def::Number { .. } => {
                let agg = aggregate(&node.checks);
                json.insert("type".into(), if agg.is_int { "integer" } else { "number" }.into());
                let ex_min = agg.exclusive_minimum.filter(|x| *x >= agg.minimum.unwrap_or(f64::NEG_INFINITY));
                let ex_max = agg.exclusive_maximum.filter(|x| *x <= agg.maximum.unwrap_or(f64::INFINITY));
                match (ex_min, agg.minimum) {
                    (Some(x), _) => {
                        json.insert("exclusiveMinimum".into(), number_value(x));
                    }
                    (None, Some(m)) => {
                        json.insert("minimum".into(), number_value(m));
                    }
                    _ => {}
                }
                match (ex_max, agg.maximum) {
                    (Some(x), _) => {
                        json.insert("exclusiveMaximum".into(), number_value(x));
                    }
                    (None, Some(m)) => {
                        json.insert("maximum".into(), number_value(m));
                    }
                    _ => {}
                }
                let divisors: Vec<f64> = agg.multiple_of.iter().filter(|d| d.is_finite() && **d != 0.0).map(|d| d.abs()).fold(Vec::new(), |mut acc, d| {
                    if !acc.contains(&d) {
                        acc.push(d);
                    }
                    acc
                });
                if let Some((first, rest)) = divisors.split_first() {
                    json.insert("multipleOf".into(), number_value(*first));
                    if !rest.is_empty() {
                        json.insert("allOf".into(), Value::Array(rest.iter().map(|m| json!({ "multipleOf": number_value(*m) })).collect()));
                    }
                }
            }
            Def::Boolean { .. } => {
                json.insert("type".into(), "boolean".into());
            }
            Def::Null => {
                json.insert("type".into(), "null".into());
            }
            Def::Never => {
                json.insert("not".into(), json!({}));
            }
            Def::Any | Def::Unknown | Def::Custom | Def::Transform(_) => {}
            Def::Enum(values) => {
                if values.is_empty() {
                    json.insert("not".into(), json!({}));
                    return;
                }
                if values.iter().all(Value::is_number) {
                    json.insert("type".into(), "number".into());
                }
                if values.iter().all(Value::is_string) {
                    json.insert("type".into(), "string".into());
                }
                json.insert("enum".into(), Value::Array(values.clone()));
            }
            Def::Literal(values) => {
                if values.is_empty() {
                    json.insert("not".into(), json!({}));
                    return;
                }
                if values.len() == 1 {
                    json.insert("type".into(), type_of(&values[0]).into());
                    json.insert("const".into(), values[0].clone());
                    return;
                }
                for (kind, all) in [("number", values.iter().all(Value::is_number)), ("string", values.iter().all(Value::is_string)), ("boolean", values.iter().all(Value::is_boolean)), ("null", values.iter().all(Value::is_null))] {
                    if all {
                        json.insert("type".into(), kind.into());
                    }
                }
                json.insert("enum".into(), Value::Array(values.clone()));
            }
            Def::Array(element) => {
                let agg = aggregate(&node.checks);
                if let Some(min) = agg.minimum {
                    json.insert("minItems".into(), number_value(min));
                }
                if let Some(max) = agg.maximum {
                    json.insert("maxItems".into(), number_value(max));
                }
                json.insert("type".into(), "array".into());
                let items = self.process(element);
                json.insert("items".into(), items);
            }
            Def::Object { shape, catchall } => {
                json.insert("type".into(), "object".into());
                let mut properties = Map::new();
                for (key, field) in shape {
                    let m = self.process(field);
                    properties.insert(key.clone(), m);
                }
                json.insert("properties".into(), Value::Object(properties));
                let required: Vec<Value> = shape
                    .iter()
                    .filter(|(_, field)| if self.io == Io::Input { input_optin(field) == In::No } else { !optout(field) })
                    .map(|(k, _)| Value::String(k.clone()))
                    .collect();
                if !required.is_empty() {
                    json.insert("required".into(), Value::Array(required));
                }
                match catchall {
                    Some(c) if matches!(c.0.def, Def::Never) => {
                        json.insert("additionalProperties".into(), false.into());
                    }
                    None => {
                        if self.io == Io::Output {
                            json.insert("additionalProperties".into(), false.into());
                        }
                    }
                    Some(c) => {
                        let m = self.process(c);
                        json.insert("additionalProperties".into(), m);
                    }
                }
            }
            Def::Record { key, value, partial, loose } => {
                json.insert("type".into(), "object".into());
                let patterns = aggregate(&key.0.checks).patterns;
                if *loose && !patterns.is_empty() {
                    let v = self.process(value);
                    let mut by_pattern = Map::new();
                    for p in &patterns {
                        by_pattern.insert(p.source.clone(), v.clone());
                    }
                    json.insert("patternProperties".into(), Value::Object(by_pattern));
                } else {
                    self.records.push(i);
                    let k = self.process(key);
                    json.insert("propertyNames".into(), k);
                    let v = self.process(value);
                    json.insert("additionalProperties".into(), v);
                }
                let omittable = self.io == Io::Input && input_optin(value) != In::No;
                if let Some(values) = values_of(key)
                    && !*partial
                    && !omittable
                {
                    let names: Vec<Value> = values.into_iter().flatten().filter(|v| v.is_string() || v.is_number()).map(|v| Value::String(value_string(&v))).collect();
                    if !names.is_empty() {
                        json.insert("required".into(), Value::Array(names));
                    }
                }
            }
            Def::Union(options) => {
                let all: Vec<Value> = options.iter().map(|o| self.process(o)).collect();
                json.insert("anyOf".into(), Value::Array(all));
            }
            Def::DiscriminatedUnion { options, .. } => {
                let all: Vec<Value> = options.iter().map(|o| self.process(o)).collect();
                json.insert("oneOf".into(), Value::Array(all));
            }
            Def::Intersection(left, right) => {
                let a = self.process(left);
                let b = self.process(right);
                let mut all = Vec::new();
                for m in [a, b] {
                    let simple = marker_of(&m).map(|j| &self.entries[j].schema).filter(|s| s.len() == 1 && s.contains_key("allOf")).and_then(|s| s.get("allOf")).and_then(Value::as_array).cloned();
                    match simple {
                        Some(members) => all.extend(members),
                        None => all.push(m),
                    }
                }
                let all = Value::Array(all);
                self.intersections.push(all.clone());
                json.insert("allOf".into(), all);
            }
            Def::Tuple { items, rest } => {
                json.insert("type".into(), "array".into());
                let prefix: Vec<Value> = items.iter().map(|s| self.process(s)).collect();
                let rest_json = rest.as_ref().map(|r| self.process(r));
                let mut min_items = items.len();
                while min_items > 0 {
                    let item = &items[min_items - 1];
                    let optional = if self.io == Io::Input { input_optin(item) != In::No } else { optout(item) };
                    if !optional {
                        break;
                    }
                    min_items -= 1;
                }
                json.insert("prefixItems".into(), Value::Array(prefix));
                match rest_json {
                    None => {
                        json.insert("items".into(), false.into());
                    }
                    Some(r) => {
                        json.insert("items".into(), r);
                    }
                }
                if min_items > 0 {
                    json.insert("minItems".into(), number_value(min_items as f64));
                }
                if rest.is_none() {
                    json.insert("maxItems".into(), number_value(items.len() as f64));
                }
                let agg = aggregate(&node.checks);
                if let Some(min) = agg.minimum {
                    json.insert("minItems".into(), number_value(min));
                }
                if let Some(max) = agg.maximum {
                    json.insert("maxItems".into(), number_value(max));
                }
            }
            Def::Nullable(inner) => {
                let m = self.process(inner);
                json.insert("anyOf".into(), json!([m, { "type": "null" }]));
            }
            Def::Optional(inner) | Def::NonOptional(inner) => self.inner(i, inner),
            Def::Lazy(lazy) => {
                let inner = lazy.inner().clone();
                self.inner(i, &inner);
            }
            Def::Readonly(inner) => {
                self.inner(i, inner);
                json.insert("readOnly".into(), true.into());
            }
            Def::Default(inner, value) => {
                self.inner(i, inner);
                json.insert("default".into(), value.clone());
            }
            Def::Prefault(inner, value) => {
                self.inner(i, inner);
                if self.io == Io::Input {
                    json.insert("_prefault".into(), value.clone());
                }
            }
            Def::Catch(inner, catch) => {
                self.inner(i, inner);
                json.insert("default".into(), catch(&[], None));
            }
            Def::Pipe(input, output) => {
                let target = if self.io == Io::Input && !matches!(input.0.def, Def::Transform(_)) { input } else { output };
                self.inner(i, target);
            }
        }
    }

    fn extract_to_def(&mut self, i: usize, root: usize) {
        if self.entries[i].schema.contains_key("$ref") {
            return;
        }
        let own_id = self.entries[i].schema.get("id").and_then(Value::as_str).map(String::from);
        let (reference, def_id) = if i == root && own_id.is_none() {
            ("#".to_string(), None)
        } else {
            let def_id = own_id.unwrap_or_else(|| {
                let id = format!("__schema{}", self.counter);
                self.counter += 1;
                id
            });
            (format!("#/$defs/{}", def_id.replace('~', "~0").replace('/', "~1")), Some(def_id))
        };
        let entry = &mut self.entries[i];
        entry.def = Some(entry.schema.clone());
        if def_id.is_some() {
            entry.def_id = def_id;
        }
        let mut wiped = Map::new();
        wiped.insert("$ref".into(), reference.into());
        entry.schema = wiped;
    }

    fn extract_defs(&mut self, root: usize) {
        for i in 0..self.entries.len() {
            if i == root || self.entries[i].id.is_some() || self.entries[i].cycle {
                self.extract_to_def(i, root);
            }
        }
    }

    fn flatten(&mut self, i: usize) {
        if self.entries[i].flattened {
            return;
        }
        self.entries[i].flattened = true;
        let Some(r) = self.entries[i].reference else { return };
        self.flatten(r);
        let ref_schema = self.entries[r].schema.clone();
        let ref_def = self.entries[r].def.clone();
        let materialized_def = ref_def.as_ref().map(|d| self.materialize(&Value::Object(d.clone())));
        let entry = &mut self.entries[i];
        let target = match &mut entry.def {
            Some(def) => def,
            None => &mut entry.schema,
        };
        let cached = target.clone();
        assign_props(target, &ref_schema);
        assign_props(target, &cached);
        if ref_schema.contains_key("$ref")
            && let Some(Value::Object(def)) = materialized_def
        {
            let keys: Vec<String> = target.keys().filter(|k| *k != "$ref" && *k != "allOf").cloned().collect();
            let snapshot = target.clone();
            for key in keys {
                if let Some(d) = def.get(&key)
                    && self.materialize(&snapshot[&key]) == *d
                {
                    let entry = &mut self.entries[i];
                    let target = match &mut entry.def {
                        Some(def) => def,
                        None => &mut entry.schema,
                    };
                    target.shift_remove(&key);
                }
            }
        }
    }

    fn compact_entry(&mut self, j: usize) {
        let mut schema = std::mem::take(&mut self.entries[j].schema);
        self.compact(&mut schema);
        self.entries[j].schema = schema;
    }

    fn compact(&mut self, map: &mut Map<String, Value>) {
        if map.contains_key("type") {
            return;
        }
        let Some(Value::Array(options)) = map.get("anyOf").cloned() else { return };
        if options.is_empty() {
            return;
        }
        let mut options = options;
        let mut types: Vec<String> = Vec::new();
        let mut bare = true;
        for option in options.iter_mut() {
            let view = match marker_of(option) {
                Some(j) => {
                    self.compact_entry(j);
                    Value::Object(self.entries[j].schema.clone())
                }
                None => {
                    if let Value::Object(inline) = option {
                        self.compact(inline);
                    }
                    option.clone()
                }
            };
            let Value::Object(view) = view else {
                bare = false;
                break;
            };
            if view.len() != 1 || !view.contains_key("type") {
                bare = false;
                break;
            }
            let members: Vec<Value> = match &view["type"] {
                Value::Array(list) => list.clone(),
                other => vec![other.clone()],
            };
            for member in members {
                let Value::String(member) = member else {
                    bare = false;
                    break;
                };
                if !types.contains(&member) {
                    types.push(member);
                }
            }
            if !bare {
                break;
            }
        }
        map.insert("anyOf".into(), Value::Array(options));
        if !bare {
            return;
        }
        map.shift_remove("anyOf");
        let ty = if types.len() == 1 { Value::String(types.remove(0)) } else { Value::Array(types.into_iter().map(Value::String).collect()) };
        map.insert("type".into(), ty);
    }

    fn resolve(&self, v: &Value) -> Value {
        match marker_of(v) {
            Some(j) => Value::Object(self.entries[j].schema.clone()),
            None => v.clone(),
        }
    }

    fn materialize(&self, v: &Value) -> Value {
        match v {
            Value::Object(map) => match marker_of(v) {
                Some(j) => self.materialize(&Value::Object(self.entries[j].schema.clone())),
                None => Value::Object(map.iter().map(|(k, v)| (k.clone(), self.materialize(v))).collect()),
            },
            Value::Array(items) => Value::Array(items.iter().map(|v| self.materialize(v)).collect()),
            other => other.clone(),
        }
    }

    fn undeclared(member: &Map<String, Value>) -> Option<Value> {
        match member.get("additionalProperties") {
            Some(Value::Object(extra)) if !extra.is_empty() => Some(Value::Object(extra.clone())),
            _ => None,
        }
    }

    fn fold_objects(&self, members: &[Value]) -> Option<Map<String, Value>> {
        let mut objects: Vec<Map<String, Value>> = Vec::new();
        for member in members {
            let Value::Object(member) = self.resolve(member) else { return None };
            if member.get("type") != Some(&Value::String("object".into())) {
                return None;
            }
            if member.keys().any(|k| !FOLDABLE.contains(&k.as_str())) {
                return None;
            }
            objects.push(member);
        }
        let mut properties = Map::new();
        let mut required: Vec<Value> = Vec::new();
        for object in &objects {
            if let Some(Value::Object(props)) = object.get("properties") {
                for key in props.keys() {
                    if properties.contains_key(key) {
                        continue;
                    }
                    let mut parts: Vec<Value> = Vec::new();
                    for other in &objects {
                        let part = other.get("properties").and_then(|p| p.get(key)).cloned().or_else(|| Self::undeclared(other));
                        let Some(part) = part else { continue };
                        let shown = self.materialize(&part);
                        if !parts.iter().any(|seen| self.materialize(seen) == shown) {
                            parts.push(part);
                        }
                    }
                    let merged = if parts.len() == 1 {
                        parts.remove(0)
                    } else {
                        match self.fold_objects(&parts) {
                            Some(folded) => Value::Object(folded),
                            None => json!({ "allOf": parts }),
                        }
                    };
                    properties.insert(key.clone(), merged);
                }
            }
            if let Some(Value::Array(names)) = object.get("required") {
                for name in names {
                    if !required.contains(name) {
                        required.push(name.clone());
                    }
                }
            }
        }
        let mut folded = Map::new();
        folded.insert("type".into(), "object".into());
        folded.insert("properties".into(), Value::Object(properties));
        if !required.is_empty() {
            folded.insert("required".into(), Value::Array(required));
        }
        if objects.iter().all(|o| o.get("additionalProperties") == Some(&Value::Bool(false))) {
            folded.insert("additionalProperties".into(), false.into());
        } else {
            let mut constraints: Vec<Value> = Vec::new();
            for object in &objects {
                if let Some(c) = Self::undeclared(object) {
                    let shown = self.materialize(&c);
                    if !constraints.iter().any(|seen| self.materialize(seen) == shown) {
                        constraints.push(c);
                    }
                }
            }
            if constraints.len() == 1 {
                folded.insert("additionalProperties".into(), constraints.remove(0));
            } else if constraints.len() > 1 {
                folded.insert("additionalProperties".into(), json!({ "allOf": constraints }));
            }
        }
        Some(folded)
    }

    fn fold_intersection(&self, json: &mut Map<String, Value>) {
        let Some(Value::Array(all)) = json.get("allOf").cloned() else { return };
        if all.len() < 2 || FOLDABLE.iter().any(|k| json.contains_key(*k)) {
            return;
        }
        let resolved: Vec<Value> = all.iter().map(|m| self.resolve(m)).collect();
        let union_at = resolved.iter().position(|m| ["oneOf", "anyOf"].iter().any(|k| m.get(*k).is_some_and(Value::is_array)));
        let folded = match union_at {
            None => self.fold_objects(&all),
            Some(u) => {
                let union = resolved[u].as_object().cloned().unwrap_or_default();
                let Some(keyword) = ["oneOf", "anyOf"].into_iter().find(|k| union.get(*k).is_some_and(Value::is_array)) else { return };
                if union.len() != 1 {
                    return;
                }
                let rest: Vec<Value> = all.iter().enumerate().filter(|(i, _)| *i != u).map(|(_, m)| m.clone()).collect();
                let mut branches = Vec::new();
                for branch in union[keyword].as_array().cloned().unwrap_or_default() {
                    let mut members = rest.clone();
                    members.push(branch);
                    match self.fold_objects(&members) {
                        Some(b) => branches.push(Value::Object(b)),
                        None => return,
                    }
                }
                let mut out = Map::new();
                out.insert(keyword.into(), Value::Array(branches));
                Some(out)
            }
        };
        if let Some(folded) = folded {
            json.shift_remove("allOf");
            assign_props(json, &folded);
        }
    }

    fn key_names(&self, names: &Value, visited: &mut Vec<usize>) -> Option<Value> {
        match marker_of(names) {
            Some(j) => {
                let entry = &self.entries[j];
                if entry.schema.contains_key("$ref") {
                    if visited.contains(&j) {
                        return None;
                    }
                    visited.push(j);
                    return self.key_names_of(entry.def.as_ref()?, visited);
                }
                self.key_names_of(&entry.schema, visited)
            }
            None => match names {
                Value::Object(map) => self.key_names_of(map, visited),
                _ => None,
            },
        }
    }

    fn key_names_of(&self, map: &Map<String, Value>, visited: &mut Vec<usize>) -> Option<Value> {
        let mut json = map.clone();
        let mut changed = false;
        for keyword in ["anyOf", "oneOf"] {
            let Some(Value::Array(branches)) = map.get(keyword) else { continue };
            let mut any = false;
            let mapped: Vec<Value> = branches
                .iter()
                .map(|branch| match self.key_names(branch, visited) {
                    Some(rewritten) => {
                        any = true;
                        rewritten
                    }
                    None => branch.clone(),
                })
                .collect();
            if any {
                json.insert(keyword.into(), Value::Array(mapped));
                changed = true;
            }
        }
        let types: Vec<Value> = match json.get("type") {
            Some(Value::Array(list)) => list.clone(),
            Some(one) => vec![one.clone()],
            None => vec![Value::Null],
        };
        let is = |t: &str| types.iter().any(|v| v.as_str() == Some(t));
        let numeric = !is("string") && (is("number") || is("integer"));
        let values: Option<Vec<Value>> = match (json.get("enum"), json.get("const")) {
            (Some(Value::Array(list)), _) => Some(list.clone()),
            (Some(_), _) => Some(Vec::new()),
            (None, Some(one)) => Some(vec![one.clone()]),
            (None, None) => None,
        };
        if !numeric && !values.as_ref().is_some_and(|v| v.iter().any(Value::is_number)) {
            return changed.then_some(Value::Object(json));
        }
        for key in ["minimum", "maximum", "exclusiveMinimum", "exclusiveMaximum", "multipleOf", "format", "id"] {
            json.shift_remove(key);
        }
        let named = |v: &Value| if v.is_number() { Value::String(value_string(v)) } else { v.clone() };
        if let Some(Value::Array(list)) = json.get("enum").cloned() {
            json.insert("enum".into(), Value::Array(list.iter().map(named).collect()));
        } else if let Some(one) = json.get("const").filter(|c| c.is_number()).cloned() {
            json.insert("const".into(), named(&one));
        }
        if !numeric {
            return Some(Value::Object(json));
        }
        json.insert("type".into(), "string".into());
        if values.is_none() {
            json.insert("pattern".into(), if is("number") { r"^-?\d+(?:\.\d+)?$" } else { r"^-?\d+$" }.into());
        }
        Some(Value::Object(json))
    }

    fn rewrite_key_names(&mut self) {
        let mut rewrites: Vec<(Value, Value)> = Vec::new();
        for &r in &self.records {
            let entry = &self.entries[r];
            let Some(names) = entry.def.as_ref().unwrap_or(&entry.schema).get("propertyNames") else { continue };
            if *names == Value::Bool(true) || rewrites.iter().any(|(n, _)| n == names) {
                continue;
            }
            if let Some(rewritten) = self.key_names(names, &mut Vec::new()) {
                rewrites.push((names.clone(), rewritten));
            }
        }
        if rewrites.is_empty() {
            return;
        }
        for entry in &mut self.entries {
            for carrier in [Some(&mut entry.schema), entry.def.as_mut()].into_iter().flatten() {
                let Some(names) = carrier.get("propertyNames") else { continue };
                if let Some((_, rewritten)) = rewrites.iter().find(|(n, _)| n == names) {
                    let rewritten = rewritten.clone();
                    carrier.insert("propertyNames".into(), rewritten);
                }
            }
        }
    }

    fn finalize(mut self, root: usize) -> Value {
        for i in (0..self.entries.len()).rev() {
            self.flatten(i);
        }
        for i in 0..self.entries.len() {
            match self.entries[i].def.take() {
                Some(mut def) => {
                    self.compact(&mut def);
                    self.entries[i].def = Some(def);
                }
                None => self.compact_entry(i),
            }
        }
        self.rewrite_key_names();
        if !self.intersections.is_empty() {
            let intersections = self.intersections.clone();
            for all in &intersections {
                for i in 0..self.entries.len() {
                    if self.entries[i].schema.get("allOf") == Some(all) {
                        let mut schema = self.entries[i].schema.clone();
                        self.fold_intersection(&mut schema);
                        self.entries[i].schema = schema;
                    }
                    if let Some(def) = self.entries[i].def.clone()
                        && def.get("allOf") == Some(all)
                    {
                        let mut def = def;
                        self.fold_intersection(&mut def);
                        self.entries[i].def = Some(def);
                    }
                }
            }
        }
        let root_entry = &self.entries[root];
        let mut result = if root_entry.def_id.is_some() { root_entry.schema.clone() } else { root_entry.def.clone().unwrap_or_else(|| root_entry.schema.clone()) };
        if let Some(id) = &root_entry.id
            && result.get("id").and_then(Value::as_str) == Some(id.as_str())
        {
            result.shift_remove("id");
        }
        let mut defs = Map::new();
        for entry in &self.entries {
            if let (Some(def), Some(def_id)) = (&entry.def, &entry.def_id) {
                let mut def = def.clone();
                if def.get("id").and_then(Value::as_str) == Some(def_id.as_str()) {
                    def.shift_remove("id");
                }
                defs.insert(def_id.clone(), Value::Object(def));
            }
        }
        if !defs.is_empty() {
            result.insert("$defs".into(), Value::Object(defs));
        }
        self.materialize(&Value::Object(result))
    }
}

pub(crate) fn to_json_schema(schema: &Schema, io: Io) -> Value {
    let mut generator = Gen { io, entries: Vec::new(), index: HashMap::new(), stack: Vec::new(), counter: 0, intersections: Vec::new(), records: Vec::new() };
    generator.process(schema);
    generator.extract_defs(0);
    generator.finalize(0)
}
