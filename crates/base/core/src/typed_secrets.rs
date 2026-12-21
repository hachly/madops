// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;

use crate::tool::{Calls, Tool};
use madops_base_schema::{Def, Schema};

use crate::marks::{Marks, inner_type, union_options};

#[derive(Clone, Debug, PartialEq, Eq)]
enum Mark {
    Proof { counted_by: Option<String> },
    NotAGuess,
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

const TYPED_SECRET_NAMES: [&str; 9] = ["password", "newpassword", "currentpassword", "otp", "pin", "passkey", "proof", "recovery", "recoverycode"];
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
            if TYPED_SECRET_NAMES.contains(&name.as_str()) || (public_caller && name == "code") {
                problems.push(format!("its input's {path} is named like a typed secret: mark it proofSecret() (a proof checked by trying it, counted by an attempt limit) or notAGuess() (set, not proved: a new password, an OAuth code)"));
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
