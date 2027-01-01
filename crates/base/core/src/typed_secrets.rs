// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::LazyLock;

use crate::tool::{Calls, Tool};
use madops_base_schema::{Def, Schema};
use regex::Regex;
use serde_json::Value;

use crate::bearer::{HIDDEN, marked, unwrapped};
use crate::marks::{Marks, inner_type, union_options};

#[derive(Clone, Debug, PartialEq, Eq)]
enum Mark {
    Proof { counted_by: Option<String> },
    NotAGuess,
    Address,
}

static MARKS: Marks<Mark> = Marks::new();

pub fn proof_secret(schema: Schema, counted_by: Option<&str>) -> Schema {
    MARKS.set(&schema, Mark::Proof { counted_by: counted_by.map(str::to_owned) });
    schema
}

pub fn not_a_guess(schema: Schema) -> Schema {
    MARKS.set(&schema, Mark::NotAGuess);
    schema
}

pub fn secret_address(schema: Schema) -> Schema {
    MARKS.set(&schema, Mark::Address);
    schema
}

pub static SECRET_LIKE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i-u)(^|[a-z_])(secret|token|password|passcode|pin|apikey|privatekey|recoverycodes)$").expect("secret-like pattern"));
const TYPED_SECRET_NAMES: [&str; 10] = ["password", "newpassword", "currentpassword", "otp", "pin", "passkey", "proof", "recovery", "recoverycode", "credentials"];
const PUBLIC: [&str; 4] = ["visitor", "member", "live-ai-agent", "provider"];

fn mark_of(schema: &Schema) -> Option<Mark> {
    let mut node = Some(schema);
    for _ in 0..8 {
        let at = node?;
        if let Some(mark) = MARKS.get(at) {
            return Some(mark);
        }
        node = inner_type(at);
    }
    None
}

fn hides(schema: &Schema) -> bool {
    mark_of(schema).is_some() || marked(schema)
}

fn holds_text(schema: &Schema) -> bool {
    matches!(unwrapped(schema).0.def, Def::String { .. } | Def::Any | Def::Unknown | Def::Record { .. })
}

pub fn without_typed_secrets(schema: &Schema, input: &Value) -> Value {
    with_typed_secrets(schema, input, &|held, mark| {
        let shown = held.as_str().filter(|_| mark == Some(Mark::Address)).and_then(|text| {
            let url = url::Url::parse(text).ok()?;
            Some(format!("{}://{}/{HIDDEN}", url.scheme(), url.host_str()?))
        });
        Value::String(shown.unwrap_or_else(|| HIDDEN.to_owned()))
    })
}

pub fn given_as_shown(schema: &Schema, input: &Value) -> Option<String> {
    let found = Cell::new(false);
    with_typed_secrets(schema, input, &|held, mark| {
        found.set(found.get() || held == HIDDEN || (mark == Some(Mark::Address) && held.as_str().is_some_and(|text| text.contains(HIDDEN))));
        held.clone()
    });
    found.get().then(|| format!("{HIDDEN} only stands for a secret that isn't shown. Give the real value: look it up again, or ask for it."))
}

fn with_typed_secrets(schema: &Schema, input: &Value, each: &dyn Fn(&Value, Option<Mark>) -> Value) -> Value {
    if input.is_null() {
        return Value::Null;
    }
    if hides(schema) {
        return each(input, mark_of(schema));
    }
    if let Some(inner) = inner_type(schema) {
        return with_typed_secrets(inner, input, each);
    }
    if let Some(options) = union_options(schema) {
        return options.iter().fold(input.clone(), |kept, option| with_typed_secrets(option, &kept, each));
    }
    match (&schema.0.def, input) {
        (Def::Pipe(first, second) | Def::Intersection(first, second), _) => with_typed_secrets(second, &with_typed_secrets(first, input, each), each),
        (Def::Lazy(lazy), _) => with_typed_secrets(lazy.inner(), input, each),
        (Def::Array(element), Value::Array(items)) => items.iter().map(|item| with_typed_secrets(element, item, each)).collect(),
        (Def::Tuple { items: places, rest }, Value::Array(items)) => {
            items.iter().enumerate().map(|(i, item)| places.get(i).or(rest.as_ref()).map_or_else(|| item.clone(), |place| with_typed_secrets(place, item, each))).collect()
        }
        (Def::Record { value, .. }, Value::Object(map)) => map.iter().map(|(key, held)| (key.clone(), with_typed_secrets(value, held, each))).collect(),
        (Def::Object { shape, catchall }, Value::Object(map)) => map
            .iter()
            .map(|(key, held)| {
                let field = shape.iter().find(|(name, _)| name == key).map(|(_, field)| field).or(catchall.as_ref());
                (key.clone(), field.map_or_else(|| held.clone(), |field| with_typed_secrets(field, held, each)))
            })
            .collect(),
        _ => input.clone(),
    }
}

fn fields_of(schema: &Schema, prefix: &str, depth: usize) -> Vec<(String, String, Schema)> {
    if depth > 4 {
        return Vec::new();
    }
    let mut def = schema;
    while let Some(inner) = inner_type(def) {
        def = inner;
    }
    if let Def::Array(element) = &def.0.def {
        return fields_of(element, prefix, depth + 1);
    }
    if let Some(options) = union_options(def) {
        return options.iter().flat_map(|option| fields_of(option, prefix, depth + 1)).collect();
    }
    let Def::Object { shape, .. } = &def.0.def else { return Vec::new() };
    shape
        .iter()
        .flat_map(|(key, node)| {
            let path = format!("{prefix}{key}");
            let mut out = vec![(path.clone(), key.clone(), node.clone())];
            out.extend(fields_of(node, &format!("{path}."), depth + 1));
            out
        })
        .collect()
}

fn calls_or_includes(tool: &Tool, name: &str) -> bool {
    match &tool.calls {
        Some(Calls::Any) => true,
        Some(Calls::Only(listed)) if listed.iter().any(|n| *n == name) => true,
        _ => tool.includes.iter().any(|n| *n == name),
    }
}

pub fn typed_secret_problems(tool: &Tool, by_name: &BTreeMap<String, &Tool>) -> Vec<String> {
    let mut problems = Vec::new();
    let public_caller = tool.principals.iter().any(|kind| PUBLIC.contains(&kind.as_str()));
    for (path, key, node) in fields_of(&tool.input, "", 0) {
        let Some(mark) = mark_of(&node) else {
            let name = key.to_lowercase();
            let typed = TYPED_SECRET_NAMES.contains(&name.as_str()) || (public_caller && name == "code");
            if typed || ((name == "card" || SECRET_LIKE.is_match(&key)) && holds_text(&node) && !hides(&node)) {
                problems.push(format!("its input's {path} is named like a secret, and only a marked field is hidden where the input is kept or shown: mark it proofSecret() (a proof checked by trying it, counted by an attempt limit), notAGuess() (set, not proved: a new password, an API key, an OAuth code) or bearerText() (a link's own token)"));
            }
            continue;
        };
        let Mark::Proof { counted_by } = mark else { continue };
        let Some(counted_by) = counted_by else {
            if tool.attempt_limits.is_empty() {
                problems.push(format!("its input's {path} is a typed secret it checks (proofSecret) with no attempt limit: list one in attemptLimits and count each try before the check"));
            }
            continue;
        };
        match by_name.get(&counted_by) {
            None => problems.push(format!("its input's {path} names {counted_by} as counting its tries, which is not registered")),
            Some(checker) if checker.attempt_limits.is_empty() => problems.push(format!("its input's {path} names {counted_by} as counting its tries, which lists no attempt limit")),
            Some(_) if !calls_or_includes(tool, &counted_by) => problems.push(format!("its input's {path} names {counted_by} as counting its tries, which it neither calls nor includes")),
            Some(_) => {}
        }
    }
    problems
}
