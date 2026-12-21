// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::{ChangeLine, Ctx};
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::json::{iso_ms, same_value};
use madops_base::record::{BulkApplied, BulkOutcome, KindBulk, Place, bump_versions, db_of, find_records, invalid, state_of};
use madops_base::shared::js;
use serde_json::{Value, json};

use crate::opportunity::{MetricSide, checked_value, event, metric_events, moved, today};
use crate::schemas::{local_date, source, status as status_schema, value_input};
use crate::store::{
    KIND, PipelineRow, Typed, admin_here, hold_pipelines, load_pipelines, load_rows, lock_contacts_open, open_for, opportunity_snapshot, sees_pipeline, settings_of, with_slips, write_typed,
};

async fn pipeline_of_stage(db: &Db, place: &Place, stage_id: &str) -> Result<Option<PipelineRow>, Error> {
    Ok(load_pipelines(db, place, None, false).await?.into_iter().find(|p| p.state.deleted_at.is_none() && p.state.stages.iter().any(|s| s.id == stage_id)))
}

fn status_of(value: &Value) -> Result<(String, Option<String>), Error> {
    let v = match value {
        Value::String(s) => json!({ "status": s }),
        other => other.clone(),
    };
    let refused = || invalid("action.value", "Give the status as { status, lostReason? }, with status open, won, lost or abandoned.");
    if !v.is_object() {
        return Err(refused().into());
    }
    let status = match status_schema().parse(v.get("status").unwrap_or(&Value::Null)) {
        Ok(Value::String(s)) => s,
        _ => return Err(refused().into()),
    };
    let reason = match v.get("lostReason").and_then(Value::as_str) {
        Some(r) if status == "lost" && !js::trim(r).is_empty() => Some(js::trim(r).to_owned()),
        _ => None,
    };
    Ok((status, reason))
}

fn money_of(value: &Value) -> Value {
    value_input().parse(value).unwrap_or_else(|_| value.clone())
}

fn text_of(field: &str, value: &Value) -> Result<Option<String>, Error> {
    if value.is_null() {
        return Ok(None);
    }
    let schema = if field == "source" { source() } else { local_date() };
    match schema.parse(value) {
        Ok(Value::String(s)) => Ok(Some(s)),
        _ => Err(invalid(
            "action.value",
            if field == "source" { "Give the source as text of up to 300 characters, or null to clear it." } else { "Give the expected close date as YYYY-MM-DD, or null to clear it." },
        )
        .into()),
    }
}

async fn check(ctx: Ctx, place: Place, field: String, value: Value) -> Result<(), Error> {
    let db = db_of(&ctx)?;
    if field == "value" {
        checked_value(db, &place, &money_of(&value), "action.value").await?;
        return Ok(());
    }
    if field == "source" || field == "expectedCloseDate" {
        text_of(&field, &value)?;
        return Ok(());
    }
    if field == "stageId" {
        let Some(stage) = value.as_str() else { return Err(invalid("action.value", "Give the id of the stage to move them to.").into()) };
        let p = pipeline_of_stage(db, &place, stage).await?;
        let seen = match &p {
            Some(p) => sees_pipeline(p, ctx.visibility.viewer_id.as_deref(), admin_here(&ctx, &place).await?),
            None => false,
        };
        if !seen {
            return Err(invalid(
                "action.value",
                format!("There is no stage {stage} in a pipeline you can see; it may have been removed. Choose a stage of the pipeline as it is now."),
            )
            .into());
        }
        return Ok(());
    }
    let (status, lost_reason) = status_of(&value)?;
    if let (true, Some(reason)) = (status == "lost", lost_reason) {
        let reasons = settings_of(db, &place).await?.lost_reasons;
        let lower = js::to_lower(&reason);
        if !reasons.iter().any(|r| js::to_lower(r) == lower) {
            let listed = if reasons.is_empty() { "there are none yet".to_owned() } else { reasons.join(", ") };
            return Err(invalid("action.value.lostReason", format!("\"{reason}\" is not one of the lost reasons: {listed}.")).into());
        }
    }
    Ok(())
}

fn outcome(outcome: &str, reason: Option<&str>) -> BulkOutcome {
    BulkOutcome { outcome: outcome.to_owned(), reason: reason.map(str::to_owned) }
}

async fn apply(db: Db, place: Place, ids: Vec<String>, field: String, value: Value, now: i64) -> Result<BulkApplied, Error> {
    let db = &db;
    let place = &place;
    let mut applied = BulkApplied::default();
    let stage_value = if field == "stageId" { value.as_str().map(str::to_owned) } else { None };
    let mut target = match &stage_value {
        Some(stage) => pipeline_of_stage(db, place, stage).await?,
        None => None,
    };
    if let Some(t) = &target {
        hold_pipelines(db, place, std::slice::from_ref(&t.id)).await?;
        target = match &stage_value {
            Some(stage) => pipeline_of_stage(db, place, stage).await?,
            None => None,
        };
    }
    let records = find_records(db, place, &ids, true).await?;
    let typed = load_rows(db, place, &ids, true).await?;
    let settings = settings_of(db, place).await?;
    let status = if field == "status" { Some(status_of(&value)?) } else { None };
    let money = if field == "value" { Some(checked_value(db, place, &money_of(&value), "action.value").await?) } else { None };
    let text: Option<Option<String>> = if field == "source" || field == "expectedCloseDate" { Some(text_of(&field, &value)?) } else { None };
    let given = status.as_ref().and_then(|(_, r)| r.as_deref()).map(js::to_lower);
    let reason = given.and_then(|g| settings.lost_reasons.iter().find(|r| js::to_lower(r) == g).cloned());
    let at = iso_ms(now);
    let mut changes: Vec<(String, Typed, Typed)> = Vec::new();
    if !settings.several_open {
        let into = target.as_ref().map(|t| t.id.clone());
        let opening: Vec<Option<String>> = typed
            .values()
            .filter(|row| match &into {
                Some(into) => row.typed.status == "open" && &row.typed.pipeline_id != into,
                None => status.as_ref().is_some_and(|(s, _)| s == "open") && row.typed.status != "open",
            })
            .map(|row| row.typed.contact_id.clone())
            .collect();
        lock_contacts_open(db, place, &opening).await?;
    }
    for id in &ids {
        let record = records.get(id);
        let row = typed.get(id);
        let (Some(record), Some(row)) = (record.filter(|r| r.kind == KIND), row) else {
            applied.outcomes.insert(id.clone(), outcome("failed", Some("The Opportunity is gone.")));
            continue;
        };
        if record.deleted_at.is_some() {
            applied.outcomes.insert(id.clone(), outcome("skipped", Some("The Opportunity is in the trash.")));
            continue;
        }
        let was = &row.typed;
        let next: Typed = if field == "stageId" {
            let (Some(t), Some(stage)) = (&target, &stage_value) else {
                applied.outcomes.insert(id.clone(), outcome("failed", Some("The stage was removed since the job started.")));
                continue;
            };
            if was.pipeline_id == t.id && &was.stage_id == stage {
                applied.outcomes.insert(id.clone(), outcome("skipped", Some("Nothing to change.")));
                continue;
            }
            moved(was, &t.id, stage, &at)
        } else if let Some((status, _)) = &status {
            let mut next = was.clone();
            next.status = status.clone();
            next.lost_reason = if status == "lost" { reason.clone().or_else(|| if was.status == "lost" { was.lost_reason.clone() } else { None }) } else { None };
            let closes = status == "won" || status == "lost";
            next.closed_on = if closes {
                match &was.closed_on {
                    Some(on) if was.status == "won" || was.status == "lost" => Some(on.clone()),
                    _ => Some(today(now)),
                }
            } else {
                None
            };
            if same_value(&next.to_json(), &was.to_json()) {
                applied.outcomes.insert(id.clone(), outcome("skipped", Some("Nothing to change.")));
                continue;
            }
            next
        } else if money.is_some() || text.is_some() {
            let mut next = was.clone();
            if let Some((micros, currency)) = &money {
                next.amount_micros = *micros;
                next.currency = currency.clone();
            } else if field == "source" {
                next.source = text.clone().flatten();
            } else {
                next.expected_close_date = text.clone().flatten();
            }
            if same_value(&next.to_json(), &was.to_json()) {
                applied.outcomes.insert(id.clone(), outcome("skipped", Some("Nothing to change.")));
                continue;
            }
            next
        } else {
            applied.outcomes.insert(id.clone(), outcome("failed", Some(&format!("{field} is not set in bulk."))));
            continue;
        };
        let opens = next.status == "open" && (was.status != "open" || next.pipeline_id != was.pipeline_id);
        if let (true, Some(contact), false) = (opens, next.contact_id.as_ref(), settings.several_open) {
            let taken = changes.iter().any(|(_, _, after)| after.contact_id.as_ref() == Some(contact) && after.pipeline_id == next.pipeline_id && after.status == "open");
            if taken || !open_for(db, place, std::slice::from_ref(contact), &next.pipeline_id, Some(id)).await?.is_empty() {
                applied.outcomes.insert(id.clone(), outcome("failed", Some("Its Contact already has an open Opportunity in that pipeline, and the Sub-account allows one per Contact.")));
                continue;
            }
        }
        changes.push((id.clone(), was.clone(), with_slips(was, next)));
    }
    let change_ids: Vec<String> = changes.iter().map(|(id, _, _)| id.clone()).collect();
    let versions = bump_versions(db, place, &change_ids).await?;
    for (id, before, after) in &changes {
        let Some(record) = records.get(id) else { continue };
        write_typed(db, place, id, after, Some(&at)).await?;
        let shared = state_of(&record.shared());
        applied.lines.push(ChangeLine::new(
            KIND,
            id,
            Some(opportunity_snapshot(before, &shared)),
            Some(opportunity_snapshot(after, &shared)),
            Some(record.version),
            versions.get(id).copied().unwrap_or(record.version + 1),
        ));
        applied.outcomes.insert(id.clone(), outcome("done", None));
        if before.stage_id != after.stage_id {
            applied.events.push(event(
                "opportunities.stage-changed",
                id,
                json!({ "opportunityId": id, "fromPipelineId": before.pipeline_id, "fromStageId": before.stage_id, "pipelineId": after.pipeline_id, "stageId": after.stage_id }),
            ));
        }
        if before.status != after.status {
            applied.events.push(event(
                "opportunities.status-changed",
                id,
                json!({ "opportunityId": id, "from": before.status, "status": after.status, "lostReason": after.lost_reason, "closedOn": after.closed_on }),
            ));
        }
        applied.events.extend(metric_events(id, &MetricSide::new(Some(before.clone()), false), &MetricSide::new(Some(after.clone()), false), record.owner_id.as_deref()));
    }
    Ok(applied)
}

pub fn opportunity_bulk() -> KindBulk {
    KindBulk {
        fields: ["stageId", "status", "value", "source", "expectedCloseDate"].iter().map(|f| (*f).to_owned()).collect(),
        check: Arc::new(|ctx, place, field, value| Box::pin(check(ctx, place, field, value))),
        apply: Arc::new(|db, place, ids, field, value, now| Box::pin(apply(db, place, ids, field, value, now))),
    }
}
