// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use madops_base::error::Error;
use madops_base::indexmap::IndexMap;
use madops_base::json::stringify;
use madops_base::seams::engine::{AgentGrantInput, step_id};
use madops_base::shared::{
    MergeGrammar, js::trim, merge_field_uses, only_merge_field, replace_merge_fields,
};
use madops_base::z;
use serde_json::{Value, json};

fn schema() -> z::Schema {
    let contract = z::object([
        ("kind", z::string().min(1).max(64)),
        ("number", z::number().int().positive()),
    ])
    .optional();
    let agent = z::object([
        (
            "tools",
            z::union(vec![z::literal("all"), z::array(z::string().min(1)).min(1)]),
        ),
        (
            "spendingCapMicros",
            z::number()
                .int()
                .nonnegative()
                .nullable()
                .default(Value::Null),
        ),
        ("actsAtOnce", z::boolean().optional()),
    ]);
    let input = z::record(z::string(), z::unknown()).default(json!({}));
    let step = z::union(vec![
        z::object([
            ("kind", z::literal("tool")),
            ("tool", z::string().min(1)),
            ("input", input.clone()),
            ("agent", agent.optional()),
            ("contract", contract.clone()),
            ("alone", z::boolean().optional()),
        ]),
        z::object([
            ("kind", z::literal("send")),
            ("tool", z::string().min(1)),
            ("input", input),
            (
                "purpose",
                z::enumeration(&["transactional", "marketing", "reminder"]),
            ),
            ("contract", contract.clone()),
        ]),
        z::object([
            ("kind", z::literal("wait")),
            (
                "seconds",
                z::number().int().min(1).max(5 * 366 * 86400).optional(),
            ),
            ("until", z::string().min(1).optional()),
            ("contract", contract),
        ])
        .refine(
            |v| v.get("seconds").is_some() != v.get("until").is_some(),
            "a wait step has seconds or until, not both",
        ),
    ]);
    let branch = z::object([("id", step_id()), ("next", step_id().nullable())]);
    let graph = z::intersection(
        step.clone(),
        z::object([
            ("id", step_id()),
            ("next", step_id().nullable().optional()),
            ("branches", z::array(branch).min(1).max(100).optional()),
        ]),
    );
    let trigger = z::object([("event", z::string().trim().min(1).max(200))]);
    z::discriminated_union(
        "format",
        vec![
            z::object([
                ("format", z::literal(1)),
                ("trigger", trigger.clone()),
                ("steps", z::array(step).min(1).max(1000)),
            ]),
            z::object([
                ("format", z::literal(2)),
                ("trigger", trigger.nullable().default(Value::Null)),
                ("start", step_id().optional()),
                ("steps", z::array(graph).min(1).max(1000)),
                ("builder", z::unknown().optional()),
            ]),
        ],
    )
    .super_refine(|v, ctx| {
        if v["format"] != 2 {
            return;
        }
        let Some(steps) = v["steps"].as_array() else {
            return;
        };
        let mut ids = HashSet::new();
        for (n, s) in steps.iter().enumerate() {
            let id = s["id"].as_str().unwrap_or_default();
            if !ids.insert(id) {
                ctx.add_issue(
                    z::Issue::custom(format!("two steps have the id {id}"))
                        .at("steps")
                        .at(n)
                        .at("id"),
                )
            }
        }
        let unknown = |v: &Value| {
            v.as_str()
                .filter(|id| !ids.contains(id))
                .map(|id| z::Issue::custom(format!("no step has the id {id}")))
        };
        if let Some(issue) = unknown(&v["start"]) {
            ctx.add_issue(issue.at("start"))
        }
        for (n, s) in steps.iter().enumerate() {
            if let Some(issue) = unknown(&s["next"]) {
                ctx.add_issue(issue.at("steps").at(n).at("next"))
            }
            if let Some(branches) = s["branches"].as_array() {
                if s["kind"] != "tool" {
                    ctx.add_issue(
                        z::Issue::custom("only a tool step picks a branch")
                            .at("steps")
                            .at(n)
                            .at("branches"),
                    )
                }
                if s.get("next").is_some() {
                    ctx.add_issue(
                        z::Issue::custom("a step with branches goes where its branch says")
                            .at("steps")
                            .at(n)
                            .at("next"),
                    )
                }
                let mut seen = HashSet::new();
                for (b, branch) in branches.iter().enumerate() {
                    let id = branch["id"].as_str().unwrap_or_default();
                    if !seen.insert(id) {
                        ctx.add_issue(
                            z::Issue::custom(format!("two branches have the id {id}"))
                                .at("steps")
                                .at(n)
                                .at("branches")
                                .at(b)
                                .at("id"),
                        )
                    }
                    if let Some(issue) = unknown(&branch["next"]) {
                        ctx.add_issue(issue.at("steps").at(n).at("branches").at(b).at("next"))
                    }
                }
            }
        }
    })
}

pub fn parse(value: &Value) -> Result<Value, Error> {
    static SCHEMA: LazyLock<z::Schema> = LazyLock::new(schema);
    SCHEMA.parse(value).map_err(|issues| {
        Error::other(
            serde_json::to_string_pretty(&issues.iter().map(z::Issue::to_json).collect::<Vec<_>>())
                .unwrap_or_default(),
        )
    })
}

pub struct Step {
    pub id: String,
    pub next: Option<usize>,
    pub branches: Option<IndexMap<String, Option<usize>>>,
    pub keeps_output: bool,
    pub agent: Option<AgentGrantInput>,
    pub definition: Value,
}

pub struct Program {
    pub indices: HashMap<String, usize>,
    pub steps: Vec<Step>,
}

const GRAMMAR: MergeGrammar = MergeGrammar { open_braces: true };

fn step_key(name: &str) -> Option<(&str, &str)> {
    let path = name.strip_prefix("steps.")?;
    let (id, rest) = path.split_at(path.find('.').unwrap_or(path.len()));
    (!id.is_empty()
        && rest.split('.').skip(1).all(|part| !part.is_empty())
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
    .then_some((id, rest))
}

fn dependencies(v: &Value, read: &mut HashSet<String>) {
    match v {
        Value::String(s) => {
            for field in merge_field_uses(s, GRAMMAR) {
                if let Some((id, _)) = step_key(&field.field) {
                    read.insert(id.to_owned());
                }
            }
        }
        Value::Array(a) => {
            for v in a {
                dependencies(v, read)
            }
        }
        Value::Object(o) => {
            for v in o.values() {
                dependencies(v, read)
            }
        }
        _ => {}
    }
}

pub fn compile(definition: &Value) -> Result<Program, Error> {
    let steps = definition["steps"]
        .as_array()
        .ok_or_else(|| Error::other("no steps"))?;
    let mut read = HashSet::new();
    let ids: Vec<_> = steps
        .iter()
        .enumerate()
        .map(|(n, s)| {
            dependencies(s.get("input").unwrap_or(&s["until"]), &mut read);
            s["id"]
                .as_str()
                .map(String::from)
                .unwrap_or_else(|| n.to_string())
        })
        .collect();
    let indices: HashMap<_, _> = ids.iter().cloned().zip(0..).collect();
    let at = |v: &Value| v.as_str().and_then(|id| indices.get(id).copied());
    let mut program = Vec::new();
    for (n, s) in steps.iter().enumerate() {
        let id = ids[n].clone();
        let next = if definition["format"] == 1 {
            (n + 1 < steps.len()).then_some(n + 1)
        } else {
            at(&s["next"])
        };
        let branches = s["branches"].as_array().map(|branches| {
            branches
                .iter()
                .map(|b| {
                    (
                        b["id"].as_str().unwrap_or_default().to_string(),
                        at(&b["next"]),
                    )
                })
                .collect()
        });
        let agent =
            serde_json::from_value(s["agent"].clone()).map_err(|e| Error::other(e.to_string()))?;
        program.push(Step {
            keeps_output: read.contains(&id),
            id,
            next,
            branches,
            agent,
            definition: s.clone(),
        });
    }
    Ok(Program {
        indices,
        steps: program,
    })
}

pub struct Template<'a> {
    pub enrollment: &'a str,
    pub record: Option<&'a str>,
    pub event: Option<&'a str>,
    pub workflow: &'a str,
    pub outputs: &'a Value,
}

impl Template<'_> {
    fn lookup(&self, name: &str) -> Option<Value> {
        match name {
            "enrollment.id" => Some(json!(self.enrollment)),
            "record.id" => Some(json!(self.record)),
            "event.id" => Some(json!(self.event)),
            "workflow.id" => Some(json!(self.workflow)),
            _ => {
                let (id, rest) = step_key(name)?;
                let mut v = &self.outputs[id];
                let mut fields = rest.split('.').skip(1);
                while let Some(key) = fields.next() {
                    if let Some(list) = v.as_array() {
                        if key == "length" {
                            return Some(if fields.next().is_none() {
                                json!(list.len())
                            } else {
                                Value::Null
                            });
                        }
                        v = key
                            .parse::<usize>()
                            .ok()
                            .filter(|i| i.to_string() == key)
                            .and_then(|i| list.get(i))
                            .unwrap_or(&Value::Null);
                    } else {
                        v = &v[key];
                    }
                }
                Some(v.clone())
            }
        }
    }
    pub fn render(&self, input: &Value) -> Value {
        match input {
            Value::String(s) => {
                if let Some(field) = only_merge_field(s, GRAMMAR)
                    && let Some(value) = self.lookup(&field.field)
                {
                    if (value.is_null() || value == "")
                        && let Some(fallback) = field.fallback
                    {
                        return json!(trim(&fallback));
                    }
                    return value;
                }
                json!(replace_merge_fields(
                    s,
                    |field| match self.lookup(&field.field) {
                        None => field.whole.clone(),
                        Some(v) if v.is_null() || v == "" =>
                            trim(field.fallback.as_deref().unwrap_or_default()).to_string(),
                        Some(Value::String(s)) => s,
                        Some(v) => stringify(&v),
                    },
                    GRAMMAR
                ))
            }
            Value::Object(o) => {
                Value::Object(o.iter().map(|(k, v)| (k.clone(), self.render(v))).collect())
            }
            Value::Array(a) => Value::Array(a.iter().map(|v| self.render(v)).collect()),
            _ => input.clone(),
        }
    }
}
