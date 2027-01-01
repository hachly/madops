// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use crate::dates::{bounding_dates, iso_string, offset_instant};
use crate::issue::{Issue, PathItem};
use crate::js::ordered_keys;
use crate::{Def, Schema, boolean, number};
use serde_json::{Map, Value, json};

pub const INTEGER_MIN: f64 = -2_147_483_648.0;
pub const INTEGER_MAX: f64 = 2_147_483_647.0;
pub const BIG_INTEGER_FORMAT: &str = "int64";
pub const PART_OF_REFUSED: &str = "partOf is set by the platform only, never by a caller.";
pub const FORMS_SAID: usize = 900;
const TAKES: &str = "Not a field it takes. It takes ";
const MERGED_SHAPES: usize = 3;
pub const OBJECT_PROTOTYPE: [&str; 12] = ["constructor", "__defineGetter__", "__defineSetter__", "hasOwnProperty", "__lookupGetter__", "__lookupSetter__", "isPrototypeOf", "propertyIsEnumerable", "toString", "valueOf", "__proto__", "toLocaleString"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldProblem {
    pub path: String,
    pub message: String,
}

impl FieldProblem {
    pub fn new(path: impl Into<String>, message: impl Into<String>) -> Self {
        FieldProblem { path: path.into(), message: message.into() }
    }

    pub fn to_json(&self) -> Value {
        json!({ "path": self.path, "message": self.message })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputError {
    pub message: String,
    pub fields: Vec<FieldProblem>,
}

fn joined(path: &[PathItem]) -> String {
    path.iter().map(ToString::to_string).collect::<Vec<_>>().join(".")
}

pub fn model_call(surface: &str, principal_kind: &str, internal_agent: bool) -> bool {
    matches!(surface, "mcp" | "in-app-assistant") || internal_agent || principal_kind == "live-ai-agent"
}

pub fn nul_characters(value: &Value) -> Vec<FieldProblem> {
    let mut out = Vec::new();
    nul_walk(value, &mut Vec::new(), &mut out);
    out
}

fn nul_walk(value: &Value, path: &mut Vec<PathItem>, out: &mut Vec<FieldProblem>) {
    let at = |p: &[PathItem]| if p.is_empty() { "input".to_string() } else { joined(p) };
    match value {
        Value::String(s) => {
            if s.contains('\u{0}') {
                out.push(FieldProblem::new(at(path), "Text cannot hold a NUL character."));
            }
        }
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                path.push(PathItem::Index(i));
                nul_walk(item, path, out);
                path.pop();
            }
        }
        Value::Object(map) => {
            for key in ordered_keys(map) {
                path.push(PathItem::Key(key.clone()));
                if key.contains('\u{0}') {
                    out.push(FieldProblem::new(at(path), "A name cannot hold a NUL character."));
                }
                nul_walk(&map[key], path, out);
                path.pop();
            }
        }
        _ => {}
    }
}

pub fn whole_number() -> Schema {
    whole_number_in(None, None)
}

pub fn whole_number_in(min: Option<f64>, max: Option<f64>) -> Schema {
    let min = min.unwrap_or(INTEGER_MIN);
    let max = max.unwrap_or(INTEGER_MAX);
    if min < INTEGER_MIN || max > INTEGER_MAX {
        panic!("wholeNumber() stays inside the integer range; use bigWholeNumber() for a bigint column");
    }
    number().int().min(min).max(max)
}

pub fn big_whole_number() -> Schema {
    big_whole_number_in(None, None)
}

pub fn big_whole_number_in(min: Option<f64>, max: Option<f64>) -> Schema {
    number().int().min(min.unwrap_or(crate::MIN_SAFE_INTEGER)).max(max.unwrap_or(crate::MAX_SAFE_INTEGER)).meta(json!({ "format": BIG_INTEGER_FORMAT }))
}

pub fn query_boolean() -> Schema {
    boolean()
}

fn inner_of(schema: &Schema) -> Option<&Schema> {
    match &schema.0.def {
        Def::Optional(s) | Def::Nullable(s) | Def::Default(s, _) | Def::Prefault(s, _) | Def::Catch(s, _) | Def::NonOptional(s) | Def::Readonly(s) => Some(s),
        _ => None,
    }
}

fn boolean_fields(schema: &Schema) -> Vec<String> {
    fn is_boolean(s: &Schema) -> bool {
        matches!(s.0.def, Def::Boolean { .. }) || inner_of(s).is_some_and(is_boolean)
    }
    schema.shape().unwrap_or(&[]).iter().filter(|(_, s)| is_boolean(s)).map(|(k, _)| k.clone()).collect()
}

pub fn instants_in_utc(value: &Value) -> Value {
    match value {
        Value::String(text) => match offset_instant(text) {
            Some(at) => {
                let utc = iso_string(at.ms);
                if at.has_fraction { Value::String(utc) } else { Value::String(strip_millis(&utc)) }
            }
            None => value.clone(),
        },
        Value::Array(items) => Value::Array(items.iter().map(instants_in_utc).collect()),
        Value::Object(map) => Value::Object(ordered_keys(map).into_iter().map(|k| (k.clone(), instants_in_utc(&map[k]))).collect()),
        other => other.clone(),
    }
}

fn strip_millis(utc: &str) -> String {
    let b = utc.as_bytes();
    let n = b.len();
    if n >= 5 && b[n - 1] == b'Z' && b[n - 5] == b'.' && b[n - 4..n - 1].iter().all(u8::is_ascii_digit) { format!("{}Z", &utc[..n - 5]) } else { utc.to_string() }
}

pub fn with_booleans_read(schema: &Schema, raw: &Value) -> Value {
    let Value::Object(map) = raw else { return raw.clone() };
    let mut out: Option<Map<String, Value>> = None;
    for field in boolean_fields(schema) {
        let Some(Value::String(text)) = map.get(&field) else { continue };
        let read = match text.as_str() {
            "true" | "1" => true,
            "false" | "0" => false,
            _ => continue,
        };
        out.get_or_insert_with(|| map.clone()).insert(field, Value::Bool(read));
    }
    out.map(Value::Object).unwrap_or_else(|| raw.clone())
}

pub fn names_part_of(name: &str) -> bool {
    let letters: String = name.to_lowercase().chars().filter(char::is_ascii_lowercase).collect();
    letters == "partof" || letters == "xpartof"
}

const SHORT: usize = 64;

pub struct EditDistance {
    len: usize,
    units: [u16; SHORT],
    positions: HashMap<u16, Vec<usize>>,
    earliest: Vec<usize>,
}

impl EditDistance {
    pub fn new(text: &str) -> Self {
        Self::from_units(text.encode_utf16(), text.encode_utf16().count(), SHORT)
    }

    fn from_units(units: impl Iterator<Item = u16>, len: usize, width: usize) -> Self {
        let mut query = Self { len, units: [0; SHORT], positions: HashMap::new(), earliest: Vec::new() };
        if len <= SHORT {
            for (slot, unit) in query.units.iter_mut().zip(units) {
                *slot = unit;
            }
        } else {
            query.earliest.reserve(2 * len.min(width) + 1);
            for (at, unit) in units.enumerate() {
                query.positions.entry(unit).or_default().push(at);
            }
        }
        query
    }

    pub fn lower_bound(&self, name: &str) -> usize {
        self.len.abs_diff(name.encode_utf16().count())
    }

    pub fn distance(&mut self, name: &str) -> usize {
        self.bounded(name.encode_utf16(), name.encode_utf16().count(), usize::MAX)
    }

    fn bounded(&mut self, units: impl Iterator<Item = u16>, len: usize, limit: usize) -> usize {
        if self.len <= SHORT {
            let mut row: [usize; SHORT + 1] = std::array::from_fn(|i| i);
            for (i, unit) in units.enumerate() {
                let mut last = row[0];
                row[0] = i + 1;
                let mut best = row[0];
                for j in 1..=self.len {
                    let was = row[j];
                    row[j] = (was + 1).min(row[j - 1] + 1).min(last + usize::from(self.units[j - 1] != unit));
                    best = best.min(row[j]);
                    last = was;
                }
                if best > limit {
                    return best;
                }
            }
            return row[self.len];
        }
        let size = 2 * self.len.min(len) + 1;
        let earliest = &mut self.earliest;
        earliest.clear();
        earliest.resize(size, self.len + 1);
        earliest[0] = 0;
        for (i, unit) in units.enumerate() {
            let positions = self.positions.get(&unit);
            for saved in (1..=2 * self.len.min(i + 1)).rev() {
                let mut end = earliest[saved].min(earliest[saved - 1] + 1);
                if saved >= 2 && let Some(positions) = positions && earliest[saved - 2] + 1 < end {
                    let from = earliest[saved - 2];
                    let next = positions.partition_point(|&at| at < from);
                    if let Some(&at) = positions.get(next) {
                        end = end.min(at + 1);
                    }
                }
                earliest[saved] = end;
            }
        }
        let saved = earliest.iter().rposition(|&end| end <= self.len).unwrap_or_default();
        self.len + len - saved
    }
}

fn lower_unit(unit: u16) -> u16 {
    let Some(c) = char::from_u32(unit.into()) else { return unit };
    let mut lower = c.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(one), None) => one as u16,
        _ => unit,
    }
}

fn closest(name: &str, known: &[String]) -> Option<String> {
    let len = name.encode_utf16().count();
    let lower = name.to_lowercase();
    let mut query = None;
    let mut limit = 2.max(len / 3);
    let mut best = None;
    for key in known {
        let size = key.encode_utf16().count();
        if len == size && name.encode_utf16().map(lower_unit).eq(key.encode_utf16().map(lower_unit)) {
            return Some(key.clone());
        }
        if limit == 0 {
            continue;
        }
        let folded = key.to_lowercase();
        let score = if folded.contains(&lower) || lower.contains(&folded) {
            1
        } else if len.abs_diff(size) > limit {
            continue;
        } else {
            let query = query.get_or_insert_with(|| EditDistance::from_units(name.encode_utf16().map(lower_unit), len, len));
            query.bounded(key.encode_utf16().map(lower_unit), size, limit)
        };
        if score <= limit {
            best = Some(key);
            limit = score - 1;
        }
    }
    best.cloned()
}

pub fn unknown_fields(schema: &Schema, raw: &Value) -> Vec<FieldProblem> {
    unknown_at(schema, Some(raw), &[])
}

fn unknown_at(schema: &Schema, raw: Option<&Value>, path: &[PathItem]) -> Vec<FieldProblem> {
    let at = |key: PathItem| {
        let mut p = path.to_vec();
        p.push(key);
        p
    };
    match &schema.0.def {
        Def::Optional(inner) | Def::Nullable(inner) | Def::Default(inner, _) | Def::Prefault(inner, _) | Def::Readonly(inner) | Def::Catch(inner, _) | Def::NonOptional(inner) => unknown_at(inner, raw, path),
        Def::Pipe(input, _) => unknown_at(input, raw, path),
        Def::Lazy(lazy) => unknown_at(lazy.inner(), raw, path),
        Def::Array(element) => match raw {
            Some(Value::Array(items)) => items.iter().enumerate().flat_map(|(i, item)| unknown_at(element, Some(item), &at(PathItem::Index(i)))).collect(),
            _ => Vec::new(),
        },
        Def::Tuple { items: schemas, .. } => match raw {
            Some(Value::Array(items)) => items.iter().enumerate().flat_map(|(i, item)| schemas.get(i).map(|s| unknown_at(s, Some(item), &at(PathItem::Index(i)))).unwrap_or_default()).collect(),
            _ => Vec::new(),
        },
        Def::Record { value, .. } => match raw {
            Some(Value::Object(map)) => ordered_keys(map).into_iter().flat_map(|k| unknown_at(value, Some(&map[k]), &at(PathItem::Key(k.clone())))).collect(),
            _ => Vec::new(),
        },
        Def::Union(options) | Def::DiscriminatedUnion { options, .. } => {
            let mut results: Vec<Vec<FieldProblem>> = Vec::new();
            let word = |option: &Schema| matches!(option.0.def, Def::Literal(_) | Def::Enum(_) | Def::String { .. } | Def::Number { .. } | Def::Boolean { .. } | Def::Null);
            for option in options.iter().filter(|option| !(word(option) && matches!(raw, Some(Value::Object(_))))) {
                let problems = unknown_at(option, raw, path);
                if problems.is_empty() {
                    return Vec::new();
                }
                results.push(problems);
            }
            let Some(fewest) = results.iter().map(Vec::len).min() else { return Vec::new() };
            let tied: Vec<&Vec<FieldProblem>> = results.iter().filter(|r| r.len() == fewest).collect();
            let first = tied[0];
            let same_paths = tied.iter().all(|r| r.iter().enumerate().all(|(i, p)| first.get(i).is_some_and(|f| f.path == p.path)));
            if tied.len() == 1 || tied.len() > MERGED_SHAPES || !same_paths {
                return first.clone();
            }
            first
                .iter()
                .enumerate()
                .map(|(i, problem)| {
                    if let Some(meant) = tied.iter().filter_map(|r| r.get(i)).find(|p| !p.message.starts_with(TAKES)) {
                        return meant.clone();
                    }
                    let mut lists: Vec<String> = Vec::new();
                    for r in &tied {
                        let said = r.get(i).map(|p| p.message.as_str()).unwrap_or("");
                        let list = said.get(TAKES.len()..).unwrap_or("");
                        let list = list.strip_suffix('.').unwrap_or(list).to_string();
                        if !lists.contains(&list) {
                            lists.push(list);
                        }
                    }
                    FieldProblem::new(problem.path.clone(), format!("{TAKES}{}.", lists.join("; or ")))
                })
                .collect()
        }
        Def::Intersection(left, right) => {
            let l = unknown_at(left, raw, path);
            let r: std::collections::HashSet<String> = unknown_at(right, raw, path).into_iter().map(|p| p.path).collect();
            l.into_iter().filter(|p| r.contains(&p.path)).collect()
        }
        Def::Object { shape, catchall } => {
            let Some(Value::Object(map)) = raw else { return Vec::new() };
            let open = catchall.as_ref().is_some_and(|c| !matches!(c.0.def, Def::Never));
            let known: Vec<String> = shape.iter().map(|(k, _)| k.clone()).collect();
            let mut out = Vec::new();
            for key in ordered_keys(map) {
                match shape.iter().find(|(k, _)| k == key) {
                    Some((_, field)) => out.extend(unknown_at(field, Some(&map[key]), &at(PathItem::Key(key.clone())))),
                    None if OBJECT_PROTOTYPE.contains(&key.as_str()) => {}
                    None if !open => {
                        let message = match closest(key, &known) {
                            Some(meant) => format!("Not a field it takes: did you mean {meant}?"),
                            None => format!("{TAKES}{}.", if known.is_empty() { "no fields".to_string() } else { known.join(", ") }),
                        };
                        out.push(FieldProblem::new(joined(&at(PathItem::Key(key.clone()))), message));
                    }
                    None => {}
                }
            }
            out
        }
        _ => Vec::new(),
    }
}

pub fn platform_field(schema: Schema) -> Schema {
    schema.marked(None, true)
}

fn platform_inner(schema: &Schema) -> &Schema {
    let mut at = schema;
    for _ in 0..10 {
        let Some(inner) = inner_of(at) else { return at };
        if at.0.platform {
            return at;
        }
        at = inner;
    }
    at
}

pub fn platform_fields_of(input: &Schema) -> Vec<String> {
    input.shape().unwrap_or(&[]).iter().filter(|(_, field)| field.0.platform || platform_inner(field).0.platform).map(|(k, _)| k.clone()).collect()
}

pub fn without_fields(schema: &Value, fields: &[String]) -> Value {
    let Value::Object(map) = schema else { return schema.clone() };
    if fields.is_empty() {
        return schema.clone();
    }
    let properties: Map<String, Value> = map.get("properties").and_then(Value::as_object).map(|p| p.iter().filter(|(k, _)| !fields.contains(k)).map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default();
    let mut out = map.clone();
    out.insert("properties".into(), Value::Object(properties));
    if let Some(Value::Array(required)) = map.get("required") {
        out.insert("required".into(), Value::Array(required.iter().filter(|r| r.as_str().is_none_or(|n| !fields.iter().any(|f| f == n))).cloned().collect()));
    }
    Value::Object(out)
}

pub fn internal_field(schema: Schema, via: &[&str]) -> Schema {
    let said = format!("Set only inside {}; refused from any other caller.", via.join(" or "));
    let text = match schema.description() {
        None => said,
        Some(d) => format!("{d} {said}"),
    };
    let described = schema.describe(&text);
    described.marked(Some(via.iter().map(|v| v.to_string()).collect()), true)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InternalField {
    pub path: Vec<String>,
    pub via: Vec<String>,
}

pub fn internal_fields_of(input: &Schema) -> Vec<InternalField> {
    internal_under(input, &[])
}

fn internal_under(schema: &Schema, path: &[String]) -> Vec<InternalField> {
    let mut at = Some(schema);
    let mut n = 0;
    while let Some(s) = at {
        if n >= 10 {
            break;
        }
        n += 1;
        if let Some(via) = &s.0.internal {
            return if path.is_empty() { Vec::new() } else { vec![InternalField { path: path.to_vec(), via: via.clone() }] };
        }
        match &s.0.def {
            Def::Object { shape, .. } => {
                return shape
                    .iter()
                    .flat_map(|(k, field)| {
                        let mut p = path.to_vec();
                        p.push(k.clone());
                        internal_under(field, &p)
                    })
                    .collect();
            }
            Def::Array(element) => {
                let mut p = path.to_vec();
                p.push("*".into());
                return internal_under(element, &p);
            }
            Def::Union(options) | Def::DiscriminatedUnion { options, .. } => {
                let all: Vec<InternalField> = options.iter().flat_map(|o| internal_under(o, path)).collect();
                let mut out: Vec<InternalField> = Vec::new();
                for f in all {
                    if !out.iter().any(|g| g.path.join(".") == f.path.join(".")) {
                        out.push(f);
                    }
                }
                return out;
            }
            _ => at = inner_of(s),
        }
    }
    Vec::new()
}

fn given_at(raw: Option<&Value>, path: &[String], at: &mut Vec<String>, out: &mut Vec<String>) {
    let Some(raw) = raw else { return };
    let Some((key, rest)) = path.split_first() else {
        out.push(at.join("."));
        return;
    };
    if key == "*" {
        if let Value::Array(items) = raw {
            for (i, item) in items.iter().enumerate() {
                at.push(i.to_string());
                given_at(Some(item), rest, at, out);
                at.pop();
            }
        }
        return;
    }
    if let Value::Object(map) = raw {
        at.push(key.clone());
        given_at(map.get(key), rest, at, out);
        at.pop();
    }
}

pub fn internal_given(input: &Schema, raw: Option<&Value>, ours: impl Fn(&[String]) -> bool) -> Option<FieldProblem> {
    for field in internal_fields_of(input) {
        let mut found = Vec::new();
        given_at(raw, &field.path, &mut Vec::new(), &mut found);
        let Some(path) = found.into_iter().next() else { continue };
        if ours(&field.via) {
            continue;
        }
        return Some(FieldProblem::new(path.clone(), format!("{path} is set only inside {}: leave it out.", field.via.join(" or "))));
    }
    None
}

pub fn without_internal(schema: &Value, input: &Schema) -> Value {
    internal_fields_of(input).iter().fold(schema.clone(), |out, field| without_path(&out, &field.path))
}

fn without_path(schema: &Value, path: &[String]) -> Value {
    let Some((key, rest)) = path.split_first() else { return schema.clone() };
    let Value::Object(map) = schema else { return schema.clone() };
    let mut shapes = Map::new();
    for k in ["anyOf", "oneOf"] {
        if let Some(Value::Array(options)) = map.get(k) {
            shapes.insert(k.into(), Value::Array(options.iter().map(|o| without_path(o, path)).collect()));
        }
    }
    let spread = |extra: Map<String, Value>| {
        let mut out = map.clone();
        for (k, v) in shapes.clone() {
            out.insert(k, v);
        }
        for (k, v) in extra {
            out.insert(k, v);
        }
        Value::Object(out)
    };
    if key == "*" {
        let mut extra = Map::new();
        if let Some(items @ Value::Object(_)) = map.get("items") {
            extra.insert("items".into(), without_path(items, rest));
        }
        return spread(extra);
    }
    let properties = map.get("properties").and_then(Value::as_object).cloned().unwrap_or_default();
    let Some(field) = properties.get(key) else { return spread(Map::new()) };
    if rest.is_empty() {
        return without_fields(schema, std::slice::from_ref(key));
    }
    let mut properties = properties.clone();
    properties.insert(key.clone(), without_path(field, rest));
    let mut out = map.clone();
    out.insert("properties".into(), Value::Object(properties));
    Value::Object(out)
}

fn problems_under(issues: &[Issue], under: &[PathItem]) -> Vec<FieldProblem> {
    issues
        .iter()
        .map(|issue| {
            let mut at = under.to_vec();
            at.extend(issue.path.iter().cloned());
            let path = joined(&at);
            let forms = match (&issue.code[..], &issue.errors) {
                ("invalid_union", Some(forms)) if !forms.is_empty() => forms,
                _ => return FieldProblem::new(path, issue.message.clone()),
            };
            let mut lacking: Vec<String> = Vec::new();
            for form in forms {
                let said = problems_under(form, &at)
                    .into_iter()
                    .map(|p| if p.path == path { p.message } else { format!("{}: {}", if p.path.is_empty() { "the input" } else { &p.path }, p.message) })
                    .collect::<Vec<_>>()
                    .join("; ");
                if !lacking.contains(&said) {
                    lacking.push(said);
                }
            }
            if lacking.len() == 1 {
                return FieldProblem::new(path, lacking.remove(0));
            }
            let said = format!("It fits none of the {} forms it may take ({}).", lacking.len(), lacking.iter().enumerate().map(|(i, l)| format!("form {}: {l}", i + 1)).collect::<Vec<_>>().join(" | "));
            let units: Vec<u16> = said.encode_utf16().collect();
            let message = if units.len() <= FORMS_SAID { said } else { format!("{}...", String::from_utf16_lossy(&units[..FORMS_SAID])) };
            FieldProblem::new(path, message)
        })
        .collect()
}

pub fn field_problems(issues: &[Issue]) -> Vec<FieldProblem> {
    problems_under(issues, &[])
}

pub fn parse_input(name: &str, input: &Schema, raw: Option<&Value>) -> Result<Value, InputError> {
    if let Some(Value::Object(map)) = raw {
        let shape = input.shape().unwrap_or(&[]);
        if let Some(named) = ordered_keys(map).into_iter().find(|k| names_part_of(k) && !shape.iter().any(|(s, _)| s == *k)) {
            return Err(InputError { message: PART_OF_REFUSED.into(), fields: vec![FieldProblem::new(named.clone(), PART_OF_REFUSED)] });
        }
    }
    let empty = Value::Object(Map::new());
    let raw = match raw {
        None | Some(Value::Null) => &empty,
        Some(v) => v,
    };
    let unknown = unknown_fields(input, raw);
    if !unknown.is_empty() {
        let listed = unknown.iter().map(|p| format!("{} ({})", p.path, p.message)).collect::<Vec<_>>().join("; ");
        return Err(InputError { message: format!("The input for {name} names {} it does not take: {listed}", if unknown.len() == 1 { "a field" } else { "fields" }), fields: unknown });
    }
    let prepared = with_booleans_read(input, &instants_in_utc(raw));
    let parsed = bounding_dates(|| input.parse_opt(Some(&prepared)));
    match parsed {
        Ok(value) => {
            let value = value.unwrap_or(Value::Null);
            let problems = nul_characters(&value);
            if !problems.is_empty() {
                return Err(InputError { message: format!("The input for {name} is not valid."), fields: problems });
            }
            Ok(value)
        }
        Err(issues) => Err(InputError { message: format!("The input for {name} is not valid."), fields: field_problems(&issues) }),
    }
}
