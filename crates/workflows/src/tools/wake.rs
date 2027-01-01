// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashSet, VecDeque};

use madops_base::context::{BusinessEventInput, CallResult, Ctx};
use madops_base::db::Param;
use madops_base::error::{Error, ErrorCode};
use madops_base::js::date_parse;
use madops_base::json::stringify;
use madops_base::record::Place;
use madops_base::record::fields::{LoadFields, load_fields};
use madops_base::record::kinds::with_theirs;
use madops_base::record::util::place_of;
use madops_base::seams::engine::{end_enrollments as end_in_engine, move_enrollments};
use serde_json::{Map, Value, json};

use crate::definition::{Makes, exits, makes_awaited, steps_of, triggers_of};
use crate::enrollments::{EnrollmentRow, end_enrollments, enrollments_here, find_enrollments, log_entry};
use crate::js::{Obj, num_value, text};
use crate::listen::{Firing, GOAL_EVENTS, WAIT_EVENTS, cause_of, fact_is, goal_events, is_stop, stop_reason};
use crate::program::{PinnedOf, check_id, loop_bodies};
use crate::running::facts_of;
use crate::tools::running::FiredEvent;
use crate::store::{db_of, find_workflow, parse_definition_value, readable, scope_of, version_of};
use crate::tools::ab_tests::{GOAL_MET, end_test, ended, test_results};
use crate::tools::plans::contact_on;
use crate::tools::appointments::{NO_DATE, go_back, postponed};
use crate::tools::steps::{choices_asked, reply_of, waiting_at};
use madops_base::json::str_of as str_at;

fn wait_event(name: &str) -> Option<&'static str> {
    WAIT_EVENTS.iter().find(|(k, _)| *k == name).map(|(_, v)| *v)
}

fn disabled(step: &Value) -> bool {
    step.get("disabled").is_some_and(truthy)
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

fn bought(step: &Value, firing: &Firing) -> bool {
    if firing.kind == "offer.granted" {
        return fact_is(&firing.facts, "source", &json!("purchase")) && str_at(step, "productId").is_none() && str_at(step, "offerId").is_none_or(|id| fact_is(&firing.facts, "offerId", &json!(id)));
    }
    str_at(step, "offerId").is_none() && str_at(step, "productId").is_none_or(|id| firing.facts.get("productIds").is_some_and(|ids| holds(ids, &json!(id))))
}

fn goal_met(definition: &Value, firings: &[&Firing]) -> Option<(Value, String)> {
    for step in steps_of(definition) {
        if str_at(&step, "kind") != Some("goal") || disabled(&step) {
            continue;
        }
        let condition = step.get("condition").cloned().unwrap_or(Value::Null);
        if let Some(tag) = condition.get("tag").filter(|t| !t.is_null()) {
            let tag_text = text(Some(tag));
            if firings.iter().any(|f| f.kind == "tag.added" && fact_is(&f.facts, "tag", tag)) {
                return Some((step.clone(), format!("the tag {tag_text} was added")));
            }
        }
        let event = condition.get("event").and_then(Value::as_str);
        let kinds: Vec<&str> = event.into_iter().flat_map(goal_events).collect();
        if firings.iter().any(|f| kinds.contains(&f.kind.as_str()) && (event != Some("purchase") || bought(&step, f))) {
            return Some((step.clone(), format!("a {} came", event.unwrap_or(""))));
        }
    }
    None
}

fn ahead(definition: &Value, from: &str, to: &str) -> bool {
    let steps = steps_of(definition);
    let by_id: std::collections::HashMap<&str, &Value> = steps.iter().map(|s| (str_at(s, "id").unwrap_or(""), s)).collect();
    let mut seen: HashSet<String> = HashSet::new();
    let mut queue: VecDeque<String> = VecDeque::from([from.to_owned()]);
    while let Some(id) = queue.pop_front() {
        if id == to {
            return true;
        }
        if !seen.insert(id.clone()) {
            continue;
        }
        if let Some(step) = by_id.get(id.as_str()) {
            for next in exits(step).into_iter().flatten() {
                if !next.is_empty() {
                    queue.push_back(next);
                }
            }
        }
    }
    false
}

fn holds(value: &Value, id: &Value) -> bool {
    value == id || value.as_array().is_some_and(|l| l.iter().any(|v| holds(v, id))) || value.as_object().is_some_and(|o| o.values().any(|v| holds(v, id)))
}

fn emptied(firing: &Firing) -> bool {
    firing.facts.get("to").is_none_or(|to| text(Some(to)).is_empty())
}

pub fn cleared(firings: &[Firing], field: &str) -> bool {
    firings.iter().any(|f| f.kind == "record.field-changed" && fact_is(&f.facts, "field", &json!(field)) && emptied(f))
}

async fn changes_its_date(ctx: &Ctx, row: &EnrollmentRow, step: &Value, list: &[&Firing]) -> Result<bool, Error> {
    let Some(field) = step.get("until").and_then(|u| u.get("field")).and_then(|f| str_at(f, "name")) else { return Ok(false) };
    let mut names = vec![field.to_owned(), format!("fields.{field}")];
    names.extend(field_ids(ctx, row, field).await?);
    Ok(list.iter().any(|f| f.kind == "record.field-changed" && names.contains(&crate::js::string(f.facts.get("field")))))
}

pub async fn go_on_with_its_date(ctx: &Ctx, firings: &[Firing], pinned_of: &PinnedOf) -> Result<Vec<String>, Error> {
    let filled: Vec<&Firing> = firings.iter().filter(|f| f.kind == "record.field-changed" && !emptied(f)).collect();
    let Some(record_id) = filled.first().and_then(|f| f.record_id.clone()) else { return Ok(Vec::new()) };
    let stopped = enrollments_here(
        db_of(ctx)?,
        "e.account_id = $1 AND e.record_id = $2 AND e.status = 'ended' AND e.end_reason = $3 AND NOT e.test AND w.status IN ('published', 'paused') AND w.deleted_at IS NULL
          AND NOT EXISTS (SELECT 1 FROM workflow_enrollments n WHERE n.sub_account_id = e.sub_account_id AND n.account_id = e.account_id AND n.workflow_id = e.workflow_id AND n.record_id = e.record_id
                             AND n.about IS NOT DISTINCT FROM e.about AND NOT n.test AND (n.started_at, n.id) > (e.started_at, e.id))
        ORDER BY e.id FOR UPDATE OF e",
        &[Param::from(&ctx.tenant.account_id), Param::from(&record_id), Param::from(NO_DATE)],
        false,
        None,
    )
    .await?;
    let mut moved = Vec::new();
    for row in stopped.into_iter().filter(|row| !postponed(&row.log)) {
        let Some(pinned) = readable(pinned_of(row.clone()).await)? else { continue };
        let Some(at) = row.log.iter().rev().find_map(|entry| str_at(entry, "stepId")) else { continue };
        let Some(step) = steps_of(&pinned.definition).into_iter().find(|step| str_at(step, "id") == Some(at)) else { continue };
        if changes_its_date(ctx, &row, &step, &filled).await? && go_back(ctx, &row, &pinned, row.log.clone(), at).await? {
            moved.push(row.id.clone());
        }
    }
    Ok(moved)
}

async fn field_ids(ctx: &Ctx, row: &EnrollmentRow, key: &str) -> Result<Vec<String>, Error> {
    let Some(kind) = &row.record_kind else { return Ok(Vec::new()) };
    let place = Place::new(row.sub_account_id.clone(), row.account_id.clone());
    let defs = load_fields(db_of(ctx)?, &place, Some(kind), LoadFields::default()).await?;
    Ok(defs.into_iter().filter(|d| d.key == key).map(|d| d.id).collect())
}

async fn save_log(ctx: &Ctx, row: &EnrollmentRow, log: &[Value], current: Option<&str>, finished: bool, waits: bool) -> Result<(), Error> {
    db_of(ctx)?
        .query(
            "UPDATE workflow_enrollments e SET log = $4, current_step_id = $5, waiting_on = CASE WHEN $7 THEN e.waiting_on END,
            status = CASE WHEN $6 THEN 'finished' ELSE e.status END, ended_at = CASE WHEN $6 THEN now() ELSE e.ended_at END, row_version = row_version + 1
      WHERE e.sub_account_id = $1 AND e.account_id = $2 AND e.id = $3",
            &[
                Param::from(&row.sub_account_id),
                Param::from(&row.account_id),
                Param::from(&row.id),
                Param::from(stringify(&Value::Array(log.to_vec()))),
                Param::from(current),
                Param::from(finished),
                Param::from(waits),
            ],
        )
        .await?;
    Ok(())
}

fn call_result(f: &Firing) -> &'static str {
    if f.kind == "call.answered" || f.facts.get("status").and_then(Value::as_str) == Some("answered") {
        return "answered";
    }
    let status = f.facts.get("callStatus").and_then(Value::as_str);
    if status == Some("voicemail") {
        return "voicemail";
    }
    if status == Some("busy") {
        return "busy";
    }
    if let Some(Value::Object(rang)) = f.facts.get("ringFirst")
        && rang.get("contactCalled") == Some(&Value::Bool(false))
    {
        return "user-no-answer";
    }
    "no-answer"
}

fn ai_call_result(f: &Firing) -> &'static str {
    let status = f.facts.get("callStatus").and_then(Value::as_str);
    let plain = f.facts.get("status").and_then(Value::as_str);
    if plain == Some("answered") && status != Some("voicemail") {
        return "answered";
    }
    if status == Some("voicemail") || plain == Some("voicemail") {
        return "voicemail";
    }
    if status == Some("busy") {
        return "busy";
    }
    if matches!(status, Some("failed") | Some("blocked") | Some("rejected")) {
        return "failed";
    }
    "no-answer"
}

fn state_of(entry: &Value) -> Obj {
    match entry.get("output") {
        Some(Value::Object(state)) => state.clone(),
        _ => Obj::new(),
    }
}

fn with_output(entry: &Value, output: Obj) -> Value {
    let mut out = entry.as_object().cloned().unwrap_or_default();
    out.insert("output".into(), Value::Object(output));
    Value::Object(out)
}

fn since_of(state: &Obj, entry: &Value) -> Option<i64> {
    match state.get("since") {
        Some(Value::String(since)) => date_parse(since),
        _ => str_at(entry, "at").and_then(date_parse),
    }
}

fn js_number(value: &Value) -> Value {
    match value {
        Value::Number(_) => value.clone(),
        Value::Null => json!(0),
        Value::Bool(b) => json!(if *b { 1 } else { 0 }),
        Value::String(s) => {
            let t = madops_base::z::js_trim(s);
            if t.is_empty() {
                json!(0)
            } else {
                t.parse::<f64>().map(num_value).unwrap_or(Value::Null)
            }
        }
        _ => Value::Null,
    }
}

async fn lock_active(ctx: &Ctx, id: &str) -> Result<Option<EnrollmentRow>, Error> {
    Ok(enrollments_here(db_of(ctx)?, "e.account_id = $1 AND e.id = $2 AND e.status = 'active' FOR UPDATE OF e", &[Param::from(&ctx.tenant.account_id), Param::from(id)], false, None).await?.into_iter().next())
}

async fn moved_to_check(ctx: &Ctx, row: &EnrollmentRow, step_id: &str) -> Result<bool, Error> {
    Ok(!move_enrollments(db_of(ctx)?, std::slice::from_ref(&row.id), &check_id(step_id), ctx.tenant.caused_at.as_deref()).await?.is_empty())
}

async fn runs_about(ctx: &Ctx, record_id: &str, firings: &[&Firing]) -> Result<Vec<String>, Error> {
    let awaited = |f: &&Firing| {
        f.record_kind.as_deref() == Some("contact")
            && (GOAL_EVENTS.iter().chain(&WAIT_EVENTS).any(|(_, kind)| *kind == f.kind) || ["payment.settled", "call.answered", "call.ended"].contains(&f.kind.as_str()))
    };
    if !firings.iter().any(|f| awaited(f)) {
        return Ok(vec![record_id.to_owned()]);
    }
    with_their_deal(ctx, record_id, firings).await
}

async fn with_their_deal(ctx: &Ctx, contact_id: &str, firings: &[&Firing]) -> Result<Vec<String>, Error> {
    let (db, place) = (db_of(ctx)?, place_of(&ctx.tenant)?);
    let mut out = with_theirs(db, &place, contact_id).await?;
    for deal in firings.iter().filter(|f| f.kind.starts_with("payment.") || f.kind.starts_with("invoice.")).filter_map(|f| f.facts.get("opportunityId")?.as_str()) {
        if !out.iter().any(|id| id == deal) {
            out.push(deal.to_owned());
            out.extend(contact_on(ctx, &place, "opportunity", deal).await?);
        }
    }
    Ok(out)
}

pub async fn wake_waiting(ctx: &Ctx, firings: &[Firing], pinned_of: &PinnedOf) -> Result<Vec<String>, Error> {
    let db = db_of(ctx)?;
    let mut by_record: Vec<(String, Vec<&Firing>)> = Vec::new();
    for firing in firings {
        let Some(record_id) = &firing.record_id else { continue };
        match by_record.iter_mut().find(|(r, _)| r == record_id) {
            Some((_, list)) => list.push(firing),
            None => by_record.push((record_id.clone(), vec![firing])),
        }
    }
    let mut moved = Vec::new();
    for (record_id, list) in &by_record {
        let about = runs_about(ctx, record_id, list).await?;
        let active = enrollments_here(db, "e.account_id = $1 AND e.record_id = ANY ($2::uuid[]) AND e.status = 'active' AND NOT e.test ORDER BY e.id", &[Param::from(&ctx.tenant.account_id), Param::array(&about)], false, None).await?;
        for seen in active {
            let Some(pinned) = readable(pinned_of(seen.clone()).await)? else { continue };
            let definition = &pinned.definition;
            let steps = steps_of(definition);
            if !steps.iter().any(|s| matches!(str_at(s, "kind"), Some("goal" | "wait" | "interactive" | "charge" | "call" | "ai-call"))) {
                continue;
            }
            let Some(row) = lock_active(ctx, &seen.id).await? else { continue };
            let Some(current) = row.current_step_id.clone() else { continue };
            let mut log = row.log.clone();
            let at = waiting_at(&log, &current);
            if let Some((goal, why)) = goal_met(definition, list)
                && ahead(definition, &current, str_at(&goal, "id").unwrap_or(""))
            {
                let goal_id = str_at(&goal, "id").unwrap_or("").to_owned();
                let next = str_at(&goal, "next").map(str::to_owned);
                if let Some(at) = at {
                    if current != goal_id {
                        let mut entry = log[at].as_object().cloned().unwrap_or_default();
                        entry.insert("outcome".into(), json!("skipped"));
                        entry.insert("reason".into(), json!("The goal was met, so the Enrollment left this step for it."));
                        log[at] = Value::Object(entry);
                    } else {
                        log.remove(at);
                    }
                }
                log.push(log_entry(ctx.now(), Some(&goal_id), "done", Some(&format!("The goal was met ({why}), so the Enrollment jumped to it and skipped the steps before it.")), Obj::new()));
                let went = match &next {
                    None => {
                        let mut detail = Map::new();
                        detail.insert("reason".into(), json!("goal met"));
                        end_in_engine(db, std::slice::from_ref(&row.id), &detail).await?
                    }
                    Some(next) => move_enrollments(db, std::slice::from_ref(&row.id), next, ctx.tenant.caused_at.as_deref()).await?,
                };
                if went.is_empty() {
                    continue;
                }
                save_log(ctx, &row, &log, next.as_deref(), next.is_none(), false).await?;
                moved.push(row.id.clone());
                continue;
            }
            let step = steps.iter().find(|s| str_at(s, "id") == Some(current.as_str())).cloned();
            let kind = step.as_ref().and_then(|s| str_at(s, "kind")).unwrap_or("").to_owned();
            let Some(step) = step else { continue };
            let Some(at) = at else { continue };
            let entry = log[at].clone();
            let mut state = state_of(&entry);
            let step_id = str_at(&step, "id").unwrap_or("").to_owned();
            match kind.as_str() {
                "interactive" => {
                    let since = since_of(&state, &entry);
                    let choices = choices_asked(&step, &state);
                    let mut met: Option<Value> = None;
                    for f in list {
                        if f.kind != "message.received" {
                            continue;
                        }
                        if let Some(Value::String(at)) = f.facts.get("at")
                            && let (Some(at), Some(since)) = (date_parse(at), since)
                            && at < since - 1_000
                        {
                            continue;
                        }
                        if let Some((index, comment)) = reply_of(str_at(&step, "channel"), &choices, f.facts.get("body")) {
                            let choice = choices.get(index).cloned();
                            met = Some(json!({ "index": index, "choice": choice, "comment": comment, "messageId": f.facts.get("messageId").cloned().unwrap_or(Value::Null) }));
                            break;
                        }
                    }
                    let Some(met) = met else { continue };
                    state.insert("met".into(), met);
                    log[at] = with_output(&entry, state);
                    save_log(ctx, &row, &log, Some(&current), false, true).await?;
                    if moved_to_check(ctx, &row, &step_id).await? {
                        moved.push(row.id.clone());
                    }
                }
                "charge" => {
                    let Some(settled) = list.iter().find(|f| f.kind == "payment.settled" && f.facts.get("paymentId") == state.get("paymentId")) else { continue };
                    state.insert("settled".into(), settled.facts.get("status").cloned().unwrap_or(Value::Null));
                    state.insert("reason".into(), settled.facts.get("reason").cloned().unwrap_or(Value::Null));
                    log[at] = with_output(&entry, state);
                    save_log(ctx, &row, &log, Some(&current), false, true).await?;
                    if moved_to_check(ctx, &row, &step_id).await? {
                        moved.push(row.id.clone());
                    }
                }
                "call" => {
                    let heard = list.iter().find(|f| (f.kind == "call.answered" || f.kind == "call.ended") && f.facts.get("callId") == state.get("callId"));
                    let Some(heard) = heard.filter(|_| state.get("callId").is_some_and(Value::is_string)) else { continue };
                    state.insert("result".into(), json!(call_result(heard)));
                    log[at] = with_output(&entry, state);
                    save_log(ctx, &row, &log, Some(&current), false, true).await?;
                    if moved_to_check(ctx, &row, &step_id).await? {
                        moved.push(row.id.clone());
                    }
                }
                "ai-call" => {
                    let over = list.iter().find(|f| f.kind == "call.ended" && f.facts.get("callId") == state.get("callId"));
                    let Some(over) = over.filter(|_| state.get("callId").is_some_and(Value::is_string)) else { continue };
                    let seconds = [over.facts.get("talkSeconds"), over.facts.get("seconds")].into_iter().flatten().find(|v| !v.is_null()).cloned().unwrap_or(json!(0));
                    state.insert("result".into(), json!(ai_call_result(over)));
                    state.insert("seconds".into(), js_number(&seconds));
                    log[at] = with_output(&entry, state);
                    save_log(ctx, &row, &log, Some(&current), false, true).await?;
                    if moved_to_check(ctx, &row, &step_id).await? {
                        moved.push(row.id.clone());
                    }
                }
                "wait" => {
                    let event_kind = step.get("event").and_then(|e| str_at(e, "kind"));
                    let wanted = event_kind.and_then(wait_event);
                    let since = since_of(&state, &entry);
                    let of = event_kind.and_then(|kind| [("link-click", "linkId"), ("visits-ended", "offerId")].into_iter().find(|(of, _)| *of == kind)).map(|(_, id)| id);
                    let of = of.and_then(|id| Some((id, step.get("event")?.get(id).filter(|v| !v.is_null())?)));
                    let made = log[..at].iter().rev().find_map(|e| {
                        let by = steps.iter().find(|s| s.get("id") == e.get("stepId"))?;
                        makes_awaited(by, event_kind?).map(|makes| (makes, e))
                    });
                    let awaited = |f: &Firing| match made {
                        Some((Makes::Named, e)) => ["messageId", "emailId", "taskId"].iter().any(|key| f.facts.get(*key).is_some_and(|id| id.is_string() && holds(e, id))),
                        Some((Makes::Unnamed, _)) | None => true,
                    };
                    let event = wanted.and_then(|kind| {
                        list.iter().find(|f| {
                            f.kind == kind
                                && match f.facts.get("at") {
                                    Some(Value::String(at)) => matches!((date_parse(at), since), (Some(at), Some(since)) if at >= since - 1_000),
                                    _ => true,
                                }
                                && of.is_none_or(|(id, wanted)| f.facts.get(id) == Some(wanted))
                                && awaited(f)
                        })
                    });
                    if event.is_none() && !changes_its_date(ctx, &row, &step, list).await? {
                        continue;
                    }
                    if let Some(event) = event {
                        state.insert("met".into(), json!({ "kind": event.kind, "eventId": event.facts.get("eventId").cloned().unwrap_or(Value::Null), "at": event.facts.get("at").cloned().unwrap_or(Value::Null) }));
                        log[at] = with_output(&entry, state);
                        save_log(ctx, &row, &log, Some(&current), false, true).await?;
                    }
                    if moved_to_check(ctx, &row, &step_id).await? {
                        moved.push(row.id.clone());
                    }
                }
                _ => continue,
            }
        }
    }
    Ok(moved)
}

pub async fn wake_condition_waits(ctx: &Ctx, record_id: &str, record_kind: Option<&str>, pinned_of: &PinnedOf) -> Result<Vec<String>, Error> {
    let db = db_of(ctx)?;
    let mut moved = Vec::new();
    let about = if record_kind == Some("contact") { with_theirs(db, &place_of(&ctx.tenant)?, record_id).await? } else { vec![record_id.to_owned()] };
    let active = enrollments_here(db, "e.account_id = $1 AND e.record_id = ANY ($2::uuid[]) AND e.status = 'active' AND NOT e.test ORDER BY e.id", &[Param::from(&ctx.tenant.account_id), Param::array(&about)], false, None).await?;
    for seen in active {
        let Some(pinned) = readable(pinned_of(seen.clone()).await)? else { continue };
        let steps = steps_of(&pinned.definition);
        if !steps.iter().any(|s| str_at(s, "kind") == Some("wait") && !disabled(s) && s.get("conditions").is_some()) {
            continue;
        }
        let Some(row) = lock_active(ctx, &seen.id).await? else { continue };
        let Some(current) = row.current_step_id.clone() else { continue };
        if waiting_at(&row.log, &current).is_none() {
            continue;
        }
        let Some(step) = steps.iter().find(|s| str_at(s, "id") == Some(current.as_str())) else { continue };
        if str_at(step, "kind") != Some("wait") || step.get("conditions").is_none() {
            continue;
        }
        if moved_to_check(ctx, &row, str_at(step, "id").unwrap_or("")).await? {
            moved.push(row.id.clone());
        }
    }
    Ok(moved)
}

pub async fn wake_post_approvals(ctx: &Ctx, firings: &[Firing], pinned_of: &PinnedOf) -> Result<i64, Error> {
    let db = db_of(ctx)?;
    let mut moved = 0;
    for firing in firings {
        let Some(Value::String(request_id)) = firing.facts.get("requestId").filter(|_| firing.kind == "campaign.decided") else { continue };
        let waiting = enrollments_here(
            db,
            "e.account_id = $1 AND e.status = 'active' AND NOT e.test AND e.waiting_on ->> 'kind' = 'approval' AND e.waiting_on ->> 'requestId' = $2 ORDER BY e.id",
            &[Param::from(&ctx.tenant.account_id), Param::from(request_id)],
            false,
            None,
        )
        .await?;
        for seen in waiting {
            let Some(pinned) = readable(pinned_of(seen.clone()).await)? else { continue };
            let Some(row) = lock_active(ctx, &seen.id).await? else { continue };
            let Some(current) = row.current_step_id.clone() else { continue };
            let steps = steps_of(&pinned.definition);
            let Some(step) = steps.iter().find(|s| str_at(s, "id") == Some(current.as_str())) else { continue };
            if str_at(step, "kind") != Some("approval") || str_at(step, "about") != Some("post") {
                continue;
            }
            let mut log = row.log.clone();
            let Some(at) = waiting_at(&log, &current) else { continue };
            let entry = log[at].clone();
            let mut state = state_of(&entry);
            if state.get("requestId").and_then(Value::as_str) != Some(request_id.as_str()) {
                continue;
            }
            let pick = |k: &str| firing.facts.get(k).cloned().unwrap_or(Value::Null);
            state.insert("decided".into(), json!({ "decision": pick("decision"), "decidedBy": pick("decidedBy"), "comment": pick("comment") }));
            log[at] = with_output(&entry, state);
            save_log(ctx, &row, &log, Some(&current), false, true).await?;
            if moved_to_check(ctx, &row, str_at(step, "id").unwrap_or("")).await? {
                moved += 1;
            }
        }
    }
    Ok(moved)
}

pub async fn ab_test_goals(ctx: &Ctx, firings: &[Firing], pinned_of: &PinnedOf) -> Result<i64, Error> {
    let goals: Vec<&str> = GOAL_EVENTS.iter().map(|(_, v)| *v).collect();
    let mut kinds_of: Vec<(String, Vec<String>)> = Vec::new();
    for firing in firings {
        let Some(record_id) = &firing.record_id else { continue };
        if !goals.contains(&firing.kind.as_str()) {
            continue;
        }
        match kinds_of.iter_mut().find(|(r, _)| r == record_id) {
            Some((_, kinds)) => {
                if !kinds.contains(&firing.kind) {
                    kinds.push(firing.kind.clone());
                }
            }
            None => kinds_of.push((record_id.clone(), vec![firing.kind.clone()])),
        }
    }
    if kinds_of.is_empty() {
        return Ok(0);
    }
    let db = db_of(ctx)?;
    let mut counted: Vec<(String, Vec<String>)> = Vec::new();
    for (record_id, kinds) in &kinds_of {
        let about = runs_about(ctx, record_id, &firings.iter().filter(|f| f.record_id.as_ref() == Some(record_id)).collect::<Vec<_>>()).await?;
        let seen = enrollments_here(db, "e.account_id = $1 AND e.record_id = ANY ($2::uuid[]) AND NOT e.test ORDER BY e.id", &[Param::from(&ctx.tenant.account_id), Param::array(&about)], false, None).await?;
        for one in seen {
            let Some(pinned) = readable(pinned_of(one.clone()).await)? else { continue };
            let tests: Vec<Value> = steps_of(&pinned.definition)
                .into_iter()
                .filter(|s| {
                    str_at(s, "kind") == Some("ab-test") && !disabled(s) && {
                        s.get("goal").and_then(|g| str_at(g, "event")).into_iter().flat_map(goal_events).any(|event| kinds.iter().any(|k| k == event))
                    }
                })
                .collect();
            if tests.is_empty() {
                continue;
            }
            let Some(row) = enrollments_here(db, "e.account_id = $1 AND e.id = $2 FOR UPDATE OF e", &[Param::from(&ctx.tenant.account_id), Param::from(&one.id)], false, None).await?.into_iter().next() else { continue };
            let mut log = row.log.clone();
            for test in &tests {
                let test_id = str_at(test, "id");
                let took = log.iter().rev().find(|l| str_at(l, "stepId") == test_id && l.get("branch") != Some(&Value::Null) && str_at(l, "reason") != Some(GOAL_MET)).cloned();
                let Some(took) = took else { continue };
                if log.iter().any(|l| str_at(l, "stepId") == test_id && str_at(l, "reason") == Some(GOAL_MET)) {
                    continue;
                }
                let within = test.get("goal").and_then(|g| g.get("withinDays")).and_then(Value::as_f64).unwrap_or(f64::NAN);
                if let Some(at) = str_at(&took, "at").and_then(date_parse)
                    && (ctx.now() - at) as f64 > within * 86_400_000.0
                {
                    continue;
                }
                let mut extra = Obj::new();
                extra.insert("branch".into(), took.get("branch").cloned().unwrap_or(Value::Null));
                extra.insert("output".into(), json!({ "goal": test.get("goal").and_then(|g| g.get("event")).cloned().unwrap_or(Value::Null) }));
                log.push(log_entry(ctx.now(), test_id, "done", Some(GOAL_MET), extra));
                if test.get("autoEnd").is_some_and(truthy) {
                    let id = test_id.unwrap_or("").to_owned();
                    match counted.iter_mut().find(|(w, _)| *w == row.workflow_id) {
                        Some((_, ids)) => {
                            if !ids.contains(&id) {
                                ids.push(id);
                            }
                        }
                        None => counted.push((row.workflow_id.clone(), vec![id])),
                    }
                }
            }
            if log.len() == row.log.len() {
                continue;
            }
            db.query(
                "UPDATE workflow_enrollments SET log = $4, row_version = row_version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                &[Param::from(&row.sub_account_id), Param::from(&row.account_id), Param::from(&row.id), Param::from(stringify(&Value::Array(log)))],
            )
            .await?;
        }
    }
    let mut ended_tests = 0;
    for (workflow_id, tests) in &counted {
        if end_when_sure(ctx, workflow_id, tests).await? {
            ended_tests += 1;
        }
    }
    Ok(ended_tests)
}

async fn end_when_sure(ctx: &Ctx, workflow_id: &str, tests: &[String]) -> Result<bool, Error> {
    let db = db_of(ctx)?;
    let Some(row) = find_workflow(db, &scope_of(ctx), workflow_id, true, false).await? else { return Ok(false) };
    let Some(live_number) = row.live_version.filter(|_| row.sub_account_id.is_some() && row.status == "published") else { return Ok(false) };
    let Some(live) = version_of(db, &row.account_id, &row.id, live_number).await? else { return Ok(false) };
    for step in readable(parse_definition_value(&live.definition))?.iter().flat_map(steps_of) {
        let step_id = str_at(&step, "id").unwrap_or("").to_owned();
        if str_at(&step, "kind") != Some("ab-test") || !tests.contains(&step_id) || !step.get("autoEnd").is_some_and(truthy) || disabled(&step) || ended(&step) {
            continue;
        }
        let reached = find_enrollments(
            db,
            "e.account_id = $1 AND e.workflow_id = $2 AND NOT e.test AND e.log @> $3::jsonb",
            &[Param::from(&row.account_id), Param::from(&row.id), Param::from(stringify(&json!([{ "stepId": step_id }])))],
            true,
        )
        .await?;
        let results = test_results(&reached, &step);
        let Some(winner) = results.get("winner").and_then(Value::as_str) else { continue };
        end_test(ctx, &row, &live, &step, winner, true).await?;
        return Ok(true);
    }
    Ok(false)
}

const SETTLED: [&str; 4] = ["accepted", "declined", "voided", "closed"];

fn closed_by(firing: &Firing) -> Vec<(&'static str, &'static str, &'static str)> {
    let invoice = |reason| vec![("invoice.changed", "invoiceId", reason), ("invoice.payment-failed", "invoiceId", reason)];
    match (firing.kind.as_str(), firing.facts.get("change").and_then(Value::as_str)) {
        ("call.ended", _) => vec![("phone-menu.option", "callId", "call ended"), ("phone-menu.reached", "callId", "call ended")],
        ("order.placed", _) => ["checkoutId", "formId", "productIds"].map(|fact| ("checkout.abandoned", fact, "order placed")).to_vec(),
        ("estimate.changed", Some("accepted")) => vec![("estimate.changed", "estimateId", "estimate accepted")],
        ("estimate.changed", Some("declined")) => vec![("estimate.changed", "estimateId", "estimate declined")],
        ("estimate.changed", Some("withdrawn")) => vec![("estimate.changed", "estimateId", "estimate withdrawn")],
        ("invoice.paid", _) => invoice("invoice paid"),
        ("invoice.changed", Some("voided")) => invoice("invoice voided"),
        ("appointment.status-changed", _) if matches!(firing.facts.get("from").and_then(Value::as_str), Some("showed" | "no-show")) => vec![("appointment.status-changed", "bookingId", "appointment status changed")],
        ("invoice.changed", Some("closed")) => invoice("invoice closed"),
        _ => vec![],
    }
}

pub async fn end_closed_runs(ctx: &Ctx, firings: &[Firing], pinned_of: &PinnedOf) -> Result<i64, Error> {
    let db = db_of(ctx)?;
    let mut ended_count = 0;
    for firing in firings {
        let Some(record_id) = &firing.record_id else { continue };
        for (kind, fact, reason) in closed_by(firing) {
            let ids: Vec<&str> = firing.facts.get(fact).map_or(vec![], |told| told.as_array().map_or(vec![told], |list| list.iter().collect())).into_iter().filter_map(Value::as_str).collect();
            if ids.is_empty() {
                continue;
            }
            let active = enrollments_here(
                db,
                "e.account_id = $1 AND e.record_id = $2 AND e.status = 'active' AND NOT e.test AND e.log -> 0 -> 'input' -> $4 ?| $3 FOR UPDATE OF e",
                &[Param::from(&ctx.tenant.account_id), Param::from(record_id), Param::array(&ids), Param::from(fact)],
                false,
                None,
            )
            .await?;
            let mut closed: Vec<EnrollmentRow> = Vec::new();
            for row in active {
                let Some(pinned) = readable(pinned_of(row.clone()).await)? else { continue };
                let definition = &pinned.definition;
                let trigger_id = row.started_by.get("triggerId");
                if !triggers_of(definition).iter().any(|t| t.get("id") == trigger_id && str_at(t, "kind") == Some(kind)) {
                    continue;
                }
                let began = facts_of(&row.log);
                if began.get("change").and_then(Value::as_str).is_some_and(|change| SETTLED.contains(&change)) {
                    continue;
                }
                if kind == "appointment.status-changed" && [("status", "from"), ("occurrenceDate", "occurrenceDate")].iter().any(|(was, now)| began.get(*was).and_then(Value::as_str) != firing.facts.get(*now).and_then(Value::as_str)) {
                    continue;
                }
                if kind == "phone-menu.option"
                    && firing.facts.get("outcome").and_then(Value::as_str) == Some("voicemail")
                    && facts_of(&row.log).get("option").and_then(Value::as_str) == Some("no-input")
                    && row.waiting_on.is_null()
                    && steps_of(definition).iter().any(|step| {
                        str_at(step, "id").is_some() && str_at(step, "id") == row.current_step_id.as_deref() && str_at(step, "kind") == Some("task") && !disabled(step) && !step.get("next").is_some_and(truthy) && !loop_bodies(definition).contains_key(str_at(step, "id").unwrap_or(""))
                    })
                {
                    continue;
                }
                closed.push(row);
            }
            ended_count += end_enrollments(ctx, &closed, reason).await?.len() as i64;
        }
    }
    Ok(ended_count)
}

pub async fn end_when_asked(ctx: &Ctx, fired: &FiredEvent, firings: &[Firing], pinned_of: &PinnedOf) -> Result<i64, Error> {
    let db = db_of(ctx)?;
    let mut ended_count = 0;
    for firing in firings.iter().filter(|f| is_stop(&f.kind) && f.record_kind.as_deref() == Some("contact")) {
        let Some(contact_id) = &firing.record_id else { continue };
        let about = with_their_deal(ctx, contact_id, &[firing]).await?;
        let active = enrollments_here(db, "e.account_id = $1 AND e.record_id = ANY ($2::uuid[]) AND e.status = 'active' AND NOT e.test FOR UPDATE OF e", &[Param::from(&ctx.tenant.account_id), Param::array(&about)], false, None).await?;
        if active.is_empty() {
            continue;
        }
        let cause = cause_of(db, fired.activity_id.as_deref(), fired.by.as_ref()).await?;
        let at = fired.occurred_at.as_deref().and_then(date_parse);
        for row in active {
            let before = matches!((at, date_parse(&row.started_at)), (Some(at), Some(started)) if at <= started);
            if before || str_at(&row.started_by, "eventId") == Some(&fired.event_id) || cause.as_ref().is_some_and(|c| c.workflow_id() == row.workflow_id) {
                continue;
            }
            let Some(pinned) = readable(pinned_of(row.clone()).await)? else { continue };
            if let Some(reason) = stop_reason(&pinned.definition, firing) {
                ended_count += end_enrollments(ctx, &[row], reason).await?.len() as i64;
            }
        }
    }
    Ok(ended_count)
}

const FAILED: [&str; 3] = ["failed", "stopped", "skipped"];

pub async fn menu_fallback(ctx: &Ctx, row: &EnrollmentRow, definition: &Value, outcome: &str) -> Result<(), Error> {
    let visit = if FAILED.contains(&outcome) { menu_visit(row, definition) } else { None };
    if let Some(visit) = visit {
        ctx.tools().call("calls.fallback", visit).await?;
    }
    Ok(())
}

pub fn menu_visit(row: &EnrollmentRow, definition: &Value) -> Option<Value> {
    let facts = facts_of(&row.log);
    let Some(Value::String(call_id)) = facts.get("callId") else { return None };
    let trigger_id = row.started_by.get("triggerId");
    if !triggers_of(definition).iter().any(|t| t.get("id") == trigger_id && str_at(t, "kind") == Some("phone-menu.option")) {
        return None;
    }
    let mut out = Map::new();
    out.insert("id".into(), json!(call_id));
    if let Some(Value::String(menu)) = facts.get("ivrId") {
        let mut from_menu = Map::new();
        from_menu.insert("id".into(), json!(menu));
        if let Some(revision @ Value::Number(_)) = facts.get("menuRevision") {
            from_menu.insert("revision".into(), revision.clone());
        }
        out.insert("fromMenu".into(), Value::Object(from_menu));
    }
    Some(Value::Object(out))
}

pub const ERASED_EVENT: &str = "contacts.erased";

pub const ERASED_REASON: &str = "Contact erased";

pub const ERASURE_READ: &str = "contacts.erasures.get";

pub async fn really_erased(ctx: &Ctx, contact_id: &str) -> Result<bool, Error> {
    let error = match ctx.tools().call(ERASURE_READ, json!({ "id": contact_id })).await? {
        CallResult::Ok { .. } => return Ok(true),
        CallResult::Err(error) => error,
    };
    if error.code == ErrorCode::NotFound || error.code == ErrorCode::UnknownTool {
        return Ok(false);
    }
    if error.code == ErrorCode::InvalidInput || error.code == ErrorCode::Forbidden {
        eprintln!(
            "{}",
            stringify(&json!({
                "message": format!("workflows: {ERASURE_READ} refused the erasure check for good; nothing scrubbed or ended"),
                "contactId": contact_id,
                "subAccountId": ctx.tenant.sub_account_id,
                "error": serde_json::to_value(&error).unwrap_or(Value::Null),
            }))
        );
    }
    Err(Error::Tool(error))
}

const ON_THEIRS: &str = "e.record_id = ANY (ARRAY(SELECT $2::uuid
  UNION ALL SELECT o.id FROM opportunities o WHERE o.sub_account_id = tenancy.sub_account_id() AND o.account_id = $1 AND o.contact_id = $2
  UNION ALL SELECT k.id FROM tickets k WHERE k.sub_account_id = tenancy.sub_account_id() AND k.account_id = $1 AND k.contact_id = $2
  UNION ALL SELECT f.id FROM affiliates f WHERE f.sub_account_id = tenancy.sub_account_id() AND f.account_id = $1 AND f.contact_id = $2))";

pub async fn end_erased(ctx: &Ctx, contact_id: &str) -> Result<i64, Error> {
    let rows = enrollments_here(
        db_of(ctx)?,
        &format!("e.account_id = $1 AND {ON_THEIRS} AND e.status = 'active' AND NOT e.test ORDER BY e.id FOR UPDATE OF e"),
        &[Param::from(&ctx.tenant.account_id), Param::from(contact_id)],
        false,
        None,
    )
    .await?;
    Ok(end_enrollments(ctx, &rows, ERASED_REASON).await?.len() as i64)
}

pub async fn scrub_erased(ctx: &Ctx, contact_id: &str) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let rows = enrollments_here(db, &format!("e.account_id = $1 AND {ON_THEIRS} AND (e.record_id = $2 OR e.contact_id = $2) FOR UPDATE OF e"), &[Param::from(&ctx.tenant.account_id), Param::from(contact_id)], false, None).await?;
    let mut enrollments = 0;
    for row in rows {
        let log: Vec<Value> = row
            .log
            .iter()
            .map(|entry| {
                let mut out = entry.as_object().cloned().unwrap_or_default();
                out.insert("input".into(), Value::Null);
                out.insert("output".into(), Value::Null);
                out.insert("reason".into(), Value::Null);
                if entry.get("printed").is_some_and(truthy) {
                    out.insert("printed".into(), json!([]));
                }
                Value::Object(out)
            })
            .collect();
        enrollments += db
            .execute(
                "UPDATE workflow_enrollments SET log = $4, row_version = row_version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND log IS DISTINCT FROM $4",
                &[Param::from(&row.sub_account_id), Param::from(&row.account_id), Param::from(&row.id), Param::from(stringify(&Value::Array(log)))],
            )
            .await?;
    }
    enrollments += db
        .execute(
            &format!(
                "UPDATE workflow_approval_requests r SET shown = NULL, version = r.version + 1 FROM workflow_enrollments e
                  WHERE r.sub_account_id = tenancy.sub_account_id() AND r.account_id = $1 AND r.shown IS NOT NULL
                    AND e.sub_account_id = r.sub_account_id AND e.account_id = r.account_id AND e.id = r.enrollment_id AND {ON_THEIRS} AND (e.record_id = $2 OR e.contact_id = $2)"
            ),
            &[Param::from(&ctx.tenant.account_id), Param::from(contact_id)],
        )
        .await?;
    let tests = db
        .execute(
            "WITH scrubbed AS (
         SELECT id, sub_account_id, account_id,
                coalesce((SELECT jsonb_agg(jsonb_build_object('stepId', s ->> 'stepId', 'outcome', s -> 'outcome', 'branch', s -> 'branch', 'reason', NULL, 'reads', NULL, 'changes', '[]'::jsonb, 'sends', '[]'::jsonb, 'output', NULL))
                            FROM jsonb_array_elements(steps) s), '[]'::jsonb) AS steps
           FROM workflow_test_runs WHERE sub_account_id = tenancy.sub_account_id() AND account_id = $1 AND record_id = $2 FOR UPDATE
       )
       UPDATE workflow_test_runs r SET steps = s.steps, row_version = r.row_version + 1
         FROM scrubbed s WHERE r.sub_account_id = s.sub_account_id AND r.account_id = s.account_id AND r.id = s.id AND r.steps IS DISTINCT FROM s.steps",
            &[Param::from(&ctx.tenant.account_id), Param::from(contact_id)],
        )
        .await?;
    let lines = db.query("SELECT public.workflows_erased_run_lines($1) AS n", &[Param::from(contact_id)]).await?;
    let lines = lines.first().and_then(|row| row.i64("n")).unwrap_or(0);
    if enrollments > 0 || tests > 0 || lines > 0 {
        let mut data = Map::new();
        data.insert("enrollments".into(), json!(enrollments));
        data.insert("testRuns".into(), json!(tests));
        data.insert("activityLines".into(), json!(lines));
        ctx.activity.event(BusinessEventInput::new("workflows.enrollments.scrubbed", data));
    }
    Ok(())
}
