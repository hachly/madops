// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::kit::event_job_input;
use madops_base::record::Place;
use madops_base::record::state::{find_records, take_records};
use madops_base::record::util::{EXAMPLE_ID, rows};
use madops_base::seams::engine::end_enrollments as end_in_engine;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, UndoRule, handler, WhenPaused};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::schemas::id;
use crate::store::db_of;
use crate::tools::common::{MODULE, workflow_tool};
use crate::tools::wake::{ERASED_EVENT, ERASURE_READ, end_erased, really_erased, scrub_erased};
use crate::trash::{RECORD_TRASH_MOVED, follow_trash};

const NOT_COPIED: &str = "It acts on Enrollments, which are never copied.";

const PURGED: &str = "records.trash.purged";
const PURGED_REASON: &str = "Record purged from the trash";
const RUNS_ENDED: &str = "workflows.purge.runs-ended";

async fn follow(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let record_id = if input.get("type").and_then(Value::as_str) == Some(RECORD_TRASH_MOVED) { input.get("recordId").and_then(Value::as_str).map(str::to_owned) } else { None };
    let (Some(sub), Some(record_id)) = (ctx.tenant.sub_account_id.clone(), record_id.clone()) else {
        return Ok(kept(&ctx, json!({ "recordId": record_id, "held": 0, "resumed": 0 })));
    };
    let db = db_of(&ctx)?;
    let place = Place::new(sub, ctx.tenant.account_id.clone());
    take_records(db, &place, std::slice::from_ref(&record_id), &[]).await?;
    let found = find_records(db, &place, std::slice::from_ref(&record_id), false).await?;
    let Some(record) = found.get(&record_id) else { return Ok(kept(&ctx, json!({ "recordId": record_id, "held": 0, "resumed": 0 }))) };
    let trashed = record.deleted_at.is_some();
    let one = std::slice::from_ref(&record_id);
    let done = follow_trash(db, &place, if trashed { one } else { &[] }, if trashed { &[] } else { one }).await?;
    let out = json!({ "recordId": record_id, "held": done.held.len(), "resumed": done.resumed.len() });
    if done.held.is_empty() && done.resumed.is_empty() {
        return Ok(kept(&ctx, out));
    }
    let mut data = Map::new();
    data.insert("held".into(), json!(done.held));
    data.insert("resumed".into(), json!(done.resumed));
    ctx.activity.event(BusinessEventInput::new("workflows.trash.runs-updated", data));
    Ok(out)
}

async fn purged(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Some(sub) = ctx.tenant.sub_account_id.clone() else { return Ok(kept(&ctx, json!({ "ended": 0 }))) };
    let db = db_of(&ctx)?;
    let gone = rows(
        db,
        "SELECT p.enrollment_id FROM engine.pending p
          WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.record_id IS NOT NULL
            AND NOT EXISTS (SELECT 1 FROM records r WHERE r.sub_account_id = p.sub_account_id AND r.account_id = p.account_id AND r.id = p.record_id)
            AND NOT EXISTS (SELECT 1 FROM workflow_enrollments e WHERE e.sub_account_id = p.sub_account_id AND e.account_id = p.account_id AND e.id = p.enrollment_id)
          ORDER BY p.enrollment_id",
        &[Param::from(&sub), Param::from(&ctx.tenant.account_id)],
    )
    .await?;
    let ids: Vec<String> = gone.iter().map(|g| g.string("enrollment_id")).collect();
    let mut detail = Map::new();
    detail.insert("reason".into(), json!(PURGED_REASON));
    detail.insert("by".into(), json!({ "kind": ctx.tenant.principal.kind.as_str(), "id": ctx.tenant.principal.id }));
    let ended = end_in_engine(db, &ids, &detail).await?;
    if ended.is_empty() {
        return Ok(kept(&ctx, json!({ "ended": 0 })));
    }
    let mut data = Map::new();
    data.insert("enrollmentIds".into(), json!(ended));
    ctx.activity.event(BusinessEventInput::new(RUNS_ENDED, data));
    Ok(json!({ "ended": ended.len() }))
}

async fn erased(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Some(record_id) = input.get("recordId").and_then(Value::as_str).filter(|_| ctx.tenant.sub_account_id.is_some()) else { return Ok(kept(&ctx, json!({ "ended": 0 }))) };
    if !really_erased(&ctx, record_id).await? {
        return Ok(kept(&ctx, json!({ "ended": 0 })));
    }
    scrub_erased(&ctx, record_id).await?;
    let ended = end_erased(&ctx, record_id).await?;
    let out = json!({ "ended": ended });
    Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
}

pub fn tools() -> Vec<Tool> {
    let follow_tool = workflow_tool(Tool {
        name: "workflows.enrollments.trash.follow",
        title: "Follow a Record's Enrollments into or out of the trash",
        description: "The platform's own job, once an undo put a Record into the trash or took it out (an undo may write a Record back without the trash's own follow-ons): holds the Record's active Enrollments while it is in the trash, and lets them go on from where they held once it is out of it, unless their workflow is paused (those stay held until it is resumed). It reads the Record as it stands, so told twice it leaves the same state.",
        input: event_job_input(),
        output: z::object([("recordId", id().nullable()), ("held", z::number().int().nonnegative()), ("resumed", z::number().int().nonnegative())]),
        tables: vec!["workflow_enrollments", "engine.pending"],
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("It only brings the Enrollments in line with their Record as it stands; there is nothing to take back."),
        principals: vec![PrincipalKind::System],
        permission: Permission { module: MODULE, action: RoleAction::View },
        on_events: vec![RECORD_TRASH_MOVED],
        when_paused: Some(WhenPaused::Hold),
        copy: CopyRule::not_applicable(NOT_COPIED),
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": RECORD_TRASH_MOVED, "recordKind": "contact", "recordId": EXAMPLE_ID })],
        handler: handler(follow),
        ..Tool::default()
    });
    let purged_tool = workflow_tool(Tool {
        name: "workflows.enrollments.purge.follow",
        title: "End the runs of Records purged from the trash",
        description: "The platform's own job on each purge of the trash: an Enrollment held while its Record was in the trash ends in the engine once the Record is purged for good, which takes the Enrollment's row with it. It reads which are gone from the database, never from the event, so one told twice, or late, finds nothing left. Each run that ended any says so in one event, workflows.purge.runs-ended, naming the Enrollments.",
        input: event_job_input(),
        output: z::object([("ended", z::number().int().nonnegative())]),
        tables: vec!["workflow_enrollments", "engine.pending"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A purged Record never comes back, and neither does its run."),
        principals: vec![PrincipalKind::System],
        permission: Permission { module: MODULE, action: RoleAction::View },
        on_events: vec![PURGED],
        when_paused: Some(WhenPaused::Hold),
        copy: CopyRule::not_applicable(NOT_COPIED),
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": PURGED, "recordKind": null, "recordId": null })],
        handler: handler(purged),
        ..Tool::default()
    });
    let erased_tool = workflow_tool(Tool {
        name: "workflows.enrollments.erase.follow",
        title: "End an erased Contact's runs",
        description: "The platform's own job on each erasure of a Contact: her personal data leaves every Enrollment log and test run of her in this Sub-account, then each of her Enrollments still going on ends (\"Contact erased\"), whatever its workflow's state: paused, unpublished or held while she was in the trash. It acts only once Contacts' own read says she was erased (contacts.erasures.get), and reads the Enrollments from the database, never from the event, so one told twice, or after a workflow's own handling of the same erasure, finds nothing left to end.",
        input: event_job_input(),
        output: z::object([("ended", z::number().int().nonnegative())]),
        tables: vec!["workflow_enrollments", "workflow_approval_requests", "workflow_test_runs", "engine.pending"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("An erased Contact never comes back, and neither do her runs."),
        principals: vec![PrincipalKind::System],
        permission: Permission { module: MODULE, action: RoleAction::View },
        on_events: vec![ERASED_EVENT],
        when_paused: Some(WhenPaused::Hold),
        platform_calls: vec![ERASURE_READ],
        copy: CopyRule::not_applicable(NOT_COPIED),
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": ERASED_EVENT, "recordKind": "contact", "recordId": EXAMPLE_ID })],
        handler: handler(erased),
        ..Tool::default()
    });
    vec![follow_tool, purged_tool, erased_tool]
}
