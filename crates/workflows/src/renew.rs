// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap};

use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::js::date_parse;
use madops_base::json::iso_ms;
use madops_base::params;
use madops_base::seams::engine::renew_enrollments;
use madops_base::shared::wall_clock::in_words;
use serde_json::{Value, json};

use crate::definition::{same, steps_of};
use crate::enrollments::log_entry;
use crate::js::Obj;
use crate::program::{again_id, check_id, sending_id, sent_id, timer_id, until_id, wait_seconds, window_id};
use crate::store::{WorkflowRow, parse_definition_value, version_of};
use crate::timed::{timed_now, workflow_zone};
use crate::tools::steps::{days_later, for_ms, waiting_at};
use madops_base::json::text_of as text;

pub const NEW_VERSION: &str = "new-version";

const TIMING: [&str; 7] = ["disabled", "for", "until", "event", "conditions", "advanceWindow", "waitMinutes"];

#[derive(Clone, Debug, PartialEq)]
enum Way {
    Stays,
    On(String),
    Counts(String, String),
    Again(String),
}

struct Program {
    steps: Vec<(String, Option<String>)>,
}

impl Program {
    fn of(row: &Row) -> Self {
        let text = |step: &Value, key: &str| step.get(key).and_then(Value::as_str).map(str::to_owned);
        Program { steps: row.value("steps").as_array().into_iter().flatten().map(|step| (text(step, "id").unwrap_or_default(), text(step, "next"))).collect() }
    }

    fn has(&self, id: &str) -> bool {
        self.steps.iter().any(|(step, _)| step == id)
    }

    fn after(&self, id: &str) -> String {
        self.steps.iter().find(|(step, _)| step == id).and_then(|(_, next)| next.clone()).unwrap_or_else(|| id.to_owned())
    }
}

fn step_of(definition: &Value, id: &str) -> Option<Value> {
    steps_of(definition).into_iter().find(|step| text(step, "id") == id)
}

fn length_of(step: &Value) -> Option<(f64, String, bool)> {
    let span = |span: &Value, calendar: bool| Some((span.get("amount")?.as_f64()?, text(span, "unit").to_owned(), calendar));
    if let Some(minutes) = step.get("waitMinutes").and_then(Value::as_f64) {
        return Some((minutes, "minutes".to_owned(), false));
    }
    if step.get("until").is_some() {
        return None;
    }
    let waited = step.get("event").or_else(|| step.get("conditions"));
    waited.map_or_else(|| span(step.get("for")?, true), |waited| span(waited.get("within")?, false))
}

fn moved_by(at: i64, length: &(f64, String, bool), sign: i64, zone: &str) -> i64 {
    let (amount, unit, calendar) = length;
    if *calendar && unit == "days" { days_later(at, sign * *amount as i64, zone) } else { at + sign * (amount * for_ms(unit).unwrap_or(0.0)) as i64 }
}

fn in_place(at: &str, id: &str) -> bool {
    [until_id(id), check_id(id), again_id(id)].iter().any(|part| part == at)
}

fn way_of(old: &Value, at: &str, waits_at: Option<&str>, new: &Value, live: &Program) -> Way {
    let made = |id: &str| at == id || in_place(at, id) || [timer_id(id), window_id(id), sent_id(id), sending_id(id, false), sending_id(id, true)].iter().any(|part| part == at);
    let timer = waits_at.and_then(|id| step_of(old, id)).filter(|step| wait_seconds(step) > 0.0);
    let Some(was) = timer.clone().or_else(|| steps_of(old).into_iter().find(|step| made(text(step, "id")))) else { return Way::Stays };
    let id = text(&was, "id");
    let Some(now) = step_of(new, id).filter(|now| text(now, "kind") == text(&was, "kind")) else { return Way::Stays };
    if timer.is_some() || in_place(at, id) {
        let to = if wait_seconds(&now) > 0.0 { live.after(&timer_id(id)) } else { check_id(id) };
        if TIMING.iter().all(|key| same(was.get(*key), now.get(*key))) {
            return Way::On(if timer.is_some() && at != timer_id(id) { to } else { at.to_owned() });
        }
        if length_of(&was).is_some() && length_of(&now).is_some() && live.has(&to) {
            return Way::Counts(id.to_owned(), to);
        }
        if text(&now, "kind") == "wait" {
            return Way::Again(id.to_owned());
        }
    }
    if live.has(at) {
        Way::On(at.to_owned())
    } else if at == window_id(id) {
        Way::On(id.to_owned())
    } else {
        Way::Stays
    }
}

struct Waiting {
    at: usize,
    entry: Value,
    until: Option<i64>,
}

fn waiting_of(row: &Row, id: &str) -> Option<Waiting> {
    let log = row.value("log");
    let at = waiting_at(log.as_array()?, id)?;
    let entry = log[at].clone();
    let held = ["window", "advance"].iter().any(|key| entry["output"][*key] == true);
    let until = row.value("waiting_on").get("until").and_then(Value::as_str).and_then(date_parse).filter(|_| !held);
    Some(Waiting { at, entry, until })
}

pub async fn take_along(db: &Db, workflow: &WorkflowRow, definition: &Value, place_zone: Option<&str>) -> Result<(), Error> {
    let Some(live_version) = workflow.live_version else { return Ok(()) };
    let inside = db
        .query(
            "SELECT e.id, e.sub_account_id, e.version, CASE WHEN e.waiting_on ->> 'kind' = 'wait' AND p.attempts = 0 AND p.state <> 2 THEN e.current_step_id END AS waits_at,
                    p.workflow_version_id AS program, p.step, p.seq
               FROM workflow_enrollments e
               JOIN engine.pending p ON p.sub_account_id = e.sub_account_id AND p.account_id = e.account_id AND p.enrollment_id = e.id
              WHERE e.account_id = $1 AND e.workflow_id = $2 AND e.version < $3 AND e.status = 'active' AND NOT e.test AND e.deleted_at IS NULL
                AND (e.about IS NULL OR e.about NOT LIKE 'tool:%')
                FOR UPDATE OF e SKIP LOCKED",
            params![&workflow.account_id, &workflow.id, live_version],
        )
        .await?;
    if inside.is_empty() {
        return Ok(());
    }
    let wanted: BTreeSet<String> = inside.iter().map(|row| row.string("program")).collect();
    let mut programs: HashMap<String, Program> = HashMap::new();
    let mut live = Program { steps: Vec::new() };
    for row in db
        .query(
            "SELECT id, retired_at IS NULL AS live, definition -> 'steps' AS steps FROM engine.workflow_version
              WHERE account_id = $1 AND workflow_id = $2 AND (retired_at IS NULL OR id = ANY ($3::uuid[]))",
            &[Param::from(&workflow.account_id), Param::from(&workflow.id), Param::array(&wanted.into_iter().collect::<Vec<_>>())],
        )
        .await?
    {
        if row.bool("live") == Some(true) {
            live = Program::of(&row);
        } else {
            programs.insert(row.string("id"), Program::of(&row));
        }
    }
    let mut old: HashMap<i64, Value> = HashMap::new();
    let mut ways: HashMap<(i64, i64, Option<String>), Way> = HashMap::new();
    let mut go: Vec<(&Row, String, Way)> = Vec::new();
    for row in &inside {
        let version = row.i64("version").unwrap_or(0);
        if !old.contains_key(&version) {
            let kept = version_of(db, &workflow.account_id, &workflow.id, version).await?;
            old.insert(version, kept.map_or(Ok(json!({})), |kept| parse_definition_value(&kept.definition))?);
        }
        let step = row.i64("step").unwrap_or(0);
        let waits_at = row.str("waits_at");
        let at = programs.get(&row.string("program")).and_then(|program| program.steps.get(step as usize)).map_or("", |(id, _)| id.as_str());
        let way = ways.entry((version, step, waits_at.clone())).or_insert_with(|| way_of(&old[&version], at, waits_at.as_deref(), definition, &live));
        if *way != Way::Stays {
            go.push((row, at.to_owned(), way.clone()));
        }
    }
    let changed: Vec<String> = go.iter().filter(|(_, _, way)| !matches!(way, Way::On(_))).map(|(row, _, _)| row.string("id")).collect();
    let logs: HashMap<String, Row> = db
        .query("SELECT id, log, waiting_on FROM workflow_enrollments WHERE account_id = $1 AND id = ANY ($2::uuid[])", &[Param::from(&workflow.account_id), Param::array(&changed)])
        .await?
        .into_iter()
        .map(|row| (row.string("id"), row))
        .collect();
    let zone = workflow_zone(definition, place_zone);
    let now = timed_now();
    let mut moves: Vec<Value> = Vec::new();
    let mut kept: HashMap<String, Value> = HashMap::new();
    for (row, at_now, way) in go {
        let id = row.string("id");
        let mut said = json!({ "id": id, "sub": row.string("sub_account_id") });
        let (to, due) = match way {
            Way::Stays => continue,
            Way::On(to) => (to, None),
            Way::Counts(step, to) => {
                let was = step_of(&old[&row.i64("version").unwrap_or(0)], &step).and_then(|was| length_of(&was));
                let length = step_of(definition, &step).and_then(|step| length_of(&step));
                let waiting = logs.get(&id).and_then(|row| waiting_of(row, &step));
                if let (Some(was), Some(length), Some(Waiting { at, mut entry, until: Some(until) })) = (was, length, waiting) {
                    let zone = entry["output"]["zone"].as_str().unwrap_or(&zone).to_owned();
                    let until = moved_by(moved_by(until, &was, -1, &zone), &length, 1, &zone);
                    let words = format!("Waits until {}, as the new version says.", in_words(until, &zone));
                    entry["reason"] = json!(words);
                    entry["output"]["until"] = json!(iso_ms(until));
                    said["at"] = json!(at);
                    said["entry"] = entry;
                    said["waits"] = json!({ "kind": "wait", "until": iso_ms(until), "reason": words, "requestId": null });
                    let checked = to == check_id(&step);
                    (to, Some(if checked { now } else { until }))
                } else if live.has(&at_now) {
                    (at_now, None)
                } else {
                    continue;
                }
            }
            Way::Again(step) => {
                if let Some(Waiting { at, mut entry, .. }) = logs.get(&id).and_then(|row| waiting_of(row, &step)) {
                    entry["outcome"] = json!("skipped");
                    entry["reason"] = json!("The new version changed this wait, so it starts again.");
                    said["at"] = json!(at);
                    said["entry"] = entry;
                }
                said["again"] = json!(true);
                (step, Some(now))
            }
        };
        moves.push(json!({ "id": id, "seq": row.i64("seq"), "step": to, "after": due.map(|due| (due - now).max(0)) }));
        kept.insert(id, said);
    }
    let moved: Vec<Value> = renew_enrollments(db, &workflow.id, &Value::Array(moves)).await?.iter().filter_map(|id| kept.remove(id)).collect();
    let line = log_entry(now, None, NEW_VERSION, Some(&format!("Goes on with version {live_version}.")), Obj::new());
    db.query(
        "UPDATE workflow_enrollments e
            SET version = $2, row_version = e.row_version + 1,
                log = CASE WHEN m.at IS NULL THEN e.log ELSE jsonb_set(e.log, ARRAY[m.at::text], m.entry) END || ($3::jsonb || jsonb_build_object('version', e.version)),
                waiting_on = CASE WHEN m.again THEN NULL ELSE coalesce(m.waits, e.waiting_on) END
           FROM jsonb_to_recordset($4::jsonb) AS m(id uuid, sub uuid, at int, entry jsonb, waits jsonb, again boolean)
          WHERE e.sub_account_id = m.sub AND e.account_id = $1 AND e.id = m.id",
        &[Param::from(&workflow.account_id), Param::from(live_version.to_string()), Param::json(&line), Param::json(&Value::Array(moved))],
    )
    .await?;
    Ok(())
}
