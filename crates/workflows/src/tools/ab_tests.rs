// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::error::Error;
use serde_json::{Value, json};

use crate::contracts::{contracts_for, recorded_contracts};
use crate::enrollments::EnrollmentRow;
use crate::js::num_value;
use crate::store::{Change, VersionRow, WorkflowRow, add_version, db_of, parse_definition_value, save_workflow};
use crate::tools::common::step_contracts;

pub const GOAL_MET: &str = "goal met";

const SURE: f64 = 0.95;

const FEWEST: f64 = 10.0;

struct Path {
    branch: String,
    count: f64,
    goal_rate: f64,
    met: f64,
}

fn beats(a: &Path, b: &Path) -> f64 {
    if a.count < FEWEST || b.count < FEWEST {
        return 0.0;
    }
    let pooled = (a.met + b.met) / (a.count + b.count);
    let spread = (pooled * (1.0 - pooled) * (1.0 / a.count + 1.0 / b.count)).sqrt();
    let diff = a.met / a.count - b.met / b.count;
    if spread == 0.0 {
        return if diff > 0.0 { 1.0 } else { 0.0 };
    }
    let z = diff / spread;
    let t = 1.0 / (1.0 + 0.2316419 * z.abs());
    let tail = ((-z * z) / 2.0).exp() / (2.0 * std::f64::consts::PI).sqrt() * t * (0.31938153 + t * (-0.356563782 + t * (1.781477937 + t * (-1.821255978 + t * 1.330274429))));
    1f64.min(0f64.max(if z >= 0.0 { 1.0 - tail } else { tail }))
}

fn branches_of(step: &Value) -> Vec<Value> {
    step.get("branches").and_then(Value::as_array).cloned().unwrap_or_default()
}

fn str_at<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

pub fn test_results(rows: &[EnrollmentRow], step: &Value) -> Value {
    let step_id = str_at(step, "id");
    let paths: Vec<Path> = branches_of(step)
        .iter()
        .map(|b| {
            let branch = str_at(b, "id").unwrap_or("").to_owned();
            let reached: Vec<&EnrollmentRow> = rows.iter().filter(|e| e.log.iter().any(|l| str_at(l, "stepId") == step_id && str_at(l, "branch") == Some(branch.as_str()))).collect();
            let met = reached.iter().filter(|e| e.log.iter().any(|l| str_at(l, "stepId") == step_id && str_at(l, "reason") == Some(GOAL_MET))).count() as f64;
            let count = reached.len() as f64;
            Path { branch, count, goal_rate: if count > 0.0 { met / count } else { 0.0 }, met }
        })
        .collect();
    let sure: Vec<f64> = paths
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let mut others: Vec<&Path> = paths.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, o)| o).collect();
            others.sort_by(|x, y| y.goal_rate.partial_cmp(&x.goal_rate).unwrap_or(std::cmp::Ordering::Equal));
            others.first().map(|best| beats(p, best)).unwrap_or(0.0)
        })
        .collect();
    let lead = sure.iter().position(|c| *c >= SURE);
    let out: Vec<Value> = paths
        .iter()
        .enumerate()
        .map(|(n, p)| json!({ "branch": p.branch, "count": num_value(p.count), "goalRate": num_value(p.goal_rate), "confidence": num_value(sure.get(n).copied().unwrap_or(0.0)) }))
        .collect();
    json!({ "paths": out, "winner": lead.and_then(|i| paths.get(i)).map(|p| p.branch.clone()) })
}

pub fn ended(step: &Value) -> bool {
    branches_of(step).iter().any(|b| b.get("percent").and_then(Value::as_f64) == Some(100.0))
}

pub async fn end_test(ctx: &Ctx, row: &WorkflowRow, live: &VersionRow, step: &Value, winner: &str, keeps: bool) -> Result<(WorkflowRow, VersionRow), Error> {
    let definition = parse_definition_value(&live.definition)?;
    let step_id = str_at(step, "id");
    let steps: Vec<Value> = crate::definition::steps_of(&definition)
        .into_iter()
        .map(|s| {
            if str_at(&s, "id") == step_id && str_at(&s, "kind") == Some("ab-test") {
                let mut s = s;
                let branches: Vec<Value> = branches_of(&s)
                    .into_iter()
                    .map(|mut b| {
                        let percent = if str_at(&b, "id") == Some(winner) { 100 } else { 0 };
                        if let Some(fields) = b.as_object_mut() {
                            fields.insert("percent".into(), json!(percent));
                        }
                        b
                    })
                    .collect();
                if let Some(fields) = s.as_object_mut() {
                    fields.insert("branches".into(), Value::Array(branches));
                }
                s
            } else {
                s
            }
        })
        .collect();
    let mut whole = definition.as_object().cloned().unwrap_or_default();
    whole.insert("steps".into(), Value::Array(steps));
    let next = parse_definition_value(&Value::Object(whole))?;
    let mut contracts = contracts_for(&next, step_contracts().as_ref());
    contracts.extend(recorded_contracts(&live.contracts, &definition));
    let version = add_version(db_of(ctx)?, row, &next, "ab-test-end", Some(live.number), &json!([]), &Value::Object(contracts), if keeps { Some(live) } else { None }).await?;
    let status = if row.status == "paused" { "paused" } else { "published" };
    let saved = save_workflow(ctx, row, Change { live_version: Some(Some(version.number)), status: Some(status.to_owned()), ..Change::default() }).await?;
    Ok((saved, version))
}
