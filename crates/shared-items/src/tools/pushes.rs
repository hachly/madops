// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::record::{db_of, invalid, kept, not_found};
use madops_base::seams::engine::{JobAction, JobItemOutcome, JobItemStatus, JobStatus, JobStepInput, control_job, finish_job_item, job_step};
use madops_base::tool::{ActionClass, Calls, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Value, json};

use super::items::{check_definition, read_refusal};
use super::{bool_of, str_of, strings_of};
use crate::define::{EXAMPLE_ID, MODULE, defaults, shared_tool};
use crate::item::{
    Chosen, PUSH_STEP, ask_for_bulk_push, ask_for_permission_kinds, follow_from, item_out, live_item, log_preview, place_version, preview_out, preview_push, push_out, require_reach,
    require_saved_in_reach, run_push, up_to_date, version_from, why_off,
};
use crate::schemas::{id, push, push_preview, push_result, shared_item};
use crate::store::{ItemRow, PushResult, PushRow, load_copy, load_item, load_push, log_item, log_push, reach, save_item, save_push, save_version, with_job};

fn example_definition() -> Value {
    json!({ "stages": [{ "key": "new", "name": "New" }, { "key": "negotiation", "name": "Negotiation" }] })
}

fn int_of(input: &Value, key: &str) -> Option<i64> {
    input.get(key).and_then(Value::as_f64).map(|n| n as i64)
}

async fn publish(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let before = live_item(&ctx, str_of(&input, "id").unwrap_or_default(), true).await?;
    let from = str_of(&input, "fromSubAccountId");
    if from.is_some() == input.get("definition").is_some() {
        return Err(invalid("definition", "Give the definition, or fromSubAccountId (the Sub-account whose copy becomes the next version), one of them.").into());
    }
    let mut given = input.get("definition").cloned();
    let mut source = None;
    if let Some(from) = from {
        require_reach(&ctx, &[from.to_owned()]).await?;
        let copy = load_copy(db, from, &before.id, true).await?.filter(|copy| copy.state != "unlinked").ok_or_else(not_found)?;
        given = Some(Value::Object(match version_from(&ctx, &before, &copy).await {
            Ok(definition) => definition,
            Err(error) => return Err(read_refusal(error)?.into()),
        }));
        source = Some(copy);
    }
    let definition = check_definition(&before.kind, before.setting_key.as_deref(), given.as_ref())?;
    let mut preview = preview_push(&ctx, &before, None).await?;
    if let Some(from) = from {
        preview.update.retain(|id| id != from);
        preview.skipped.retain(|(id, _)| id != from);
        preview.targets.retain(|copy| copy.sub_account_id != from);
    }
    if bool_of(&input, "preview") {
        log_preview(&ctx, "shared-items.publish.previewed", &before, json!({ "version": before.version + 1 }));
        return Ok(json!({ "item": item_out(&ctx, &before).await?, "preview": preview_out(&preview), "push": null }));
    }
    ask_for_permission_kinds(&ctx, &before.kind, "Publishing a Role")?;
    let targets: Vec<String> = preview.targets.iter().map(|c| c.sub_account_id.clone()).collect();
    ask_for_bulk_push(&ctx, &before.name, &targets)?;
    let version = before.version + 1;
    save_version(db, &before.id, version, &definition).await?;
    let item = save_item(db, &ItemRow { version, ..before.clone() }).await?;
    log_item(&ctx, Some(&before), &item);
    if let Some(copy) = &source {
        follow_from(&ctx, &item, copy).await?;
    }
    let done = run_push(&ctx, &item, version, &preview, int_of(&input, "stageSize"), "shared-items.publish", true).await?;
    Ok(json!({ "item": item_out(&ctx, &item).await?, "preview": preview_out(&preview), "push": push_out(&ctx, done).await? }))
}

fn publish_tool() -> Tool {
    shared_tool(Tool {
        name: "shared-items.publish",
        calls: Some(Calls::Any),
        nested_authority: Some(true),
        title: "Publish a Shared item's next version",
        description: "Publishes the next version of a Shared item and pushes it to every copy that follows it, in the Sub-accounts you reach. Give its definition, or fromSubAccountId: that Sub-account's own copy becomes the next version, unchanged there, and follows the item from it on (also when it was overridden). The preview lists the Sub-accounts to update and those skipped (an overridden copy, in the trash, outside your reach). A copy keeps its ids, so Records that use it stay attached. With preview, changes nothing. Publishing a Role, or to more than 20 Sub-accounts, needs a person's approval when an agent does it.",
        input: z::object([("id", id()), ("definition", z::unknown().optional()), ("fromSubAccountId", id().optional()), ("stageSize", z::number().int().min(1).optional()), ("preview", z::boolean().optional())]),
        output: z::object([("item", shared_item()), ("preview", push_preview()), ("push", push().nullable())]),
        tables: vec!["shared_items", "shared_item_versions", "shared_item_copies", "shared_item_pushes"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        examples: vec![json!({ "id": EXAMPLE_ID, "definition": example_definition() })],
        handler: handler(publish),
        ..defaults()
    })
}

async fn push_version(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let item = live_item(&ctx, str_of(&input, "id").unwrap_or_default(), true).await?;
    let version = int_of(&input, "version").unwrap_or(item.version);
    if version < 1 || version > item.version {
        return Err(invalid("version", format!("{} has no version {version}; its latest is {}.", item.name, item.version)).into());
    }
    require_saved_in_reach(&ctx, &item, "push it").await?;
    ask_for_permission_kinds(&ctx, &item.kind, "Pushing a Role")?;
    let only: Option<HashSet<String>> = strings_of(&input, "subAccountIds").map(|ids| ids.into_iter().collect());
    let preview = preview_push(&ctx, &item, only.as_ref()).await?;
    let targets: Vec<String> = preview.targets.iter().map(|c| c.sub_account_id.clone()).collect();
    ask_for_bulk_push(&ctx, &item.name, &targets)?;
    let done = run_push(&ctx, &item, version, &preview, int_of(&input, "stageSize"), "shared-items.push", false).await?;
    Ok(json!({ "preview": preview_out(&preview), "push": push_out(&ctx, done).await? }))
}

fn push_tool() -> Tool {
    shared_tool(Tool {
        name: "shared-items.push",
        calls: Some(Calls::Any),
        nested_authority: Some(true),
        title: "Push a Shared item version",
        description: "Pushes a version of a Shared item (the latest unless named) to its following copies, or to the Sub-accounts named, as one staged job. Overridden copies, Sub-accounts in the trash and those outside your reach are skipped and listed with why; a copy waiting for a binding fails with that reason and stays on its version.",
        input: z::object([
            ("id", id()),
            ("version", z::number().int().optional()),
            ("subAccountIds", z::array(id()).optional()),
            ("stageSize", z::number().int().min(1).optional()),
        ]),
        output: z::object([("preview", push_preview()), ("push", push())]),
        tables: vec!["shared_item_copies", "shared_item_pushes"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(push_version),
        ..defaults()
    })
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Some(found) = load_push(db_of(&ctx)?, str_of(&input, "id").unwrap_or_default(), false).await? else { return Err(not_found().into()) };
    push_out(&ctx, found).await
}

fn get_tool() -> Tool {
    shared_tool(Tool {
        name: "shared-items.pushes.get",
        title: "Read a push's progress",
        description: "A push of a Shared item: its version, status, stage size, the result for each Sub-account you reach, and its Activity log entry.",
        input: z::object([("id", id())]),
        output: push(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(get),
        ..defaults()
    })
}

async fn pause(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let Some(row) = load_push(db, str_of(&input, "id").unwrap_or_default(), true).await? else { return Err(not_found().into()) };
    let before = with_job(db, row.clone()).await?;
    if before.status == "finished" || before.status == "rolled-back" {
        let state = if before.status == "finished" { "finished" } else { "rolled back" };
        return Err(invalid("id", format!("This push is {state}, so it cannot be paused.")).into());
    }
    let resume = bool_of(&input, "resume");
    let status = if resume { "running" } else { "paused" };
    if before.status == status {
        return Ok(kept(&ctx, push_out(&ctx, row).await?));
    }
    let Some(moved) = control_job(&ctx, &row.id, if resume { JobAction::Resume } else { JobAction::Pause }).await? else { return Err(not_found().into()) };
    if matches!(moved.became, JobStatus::Finished | JobStatus::Stopped) {
        return Err(invalid("id", "This push is finished, so it cannot be paused.").into());
    }
    let after = save_push(db, &PushRow { status: status.to_owned(), ..row.clone() }).await?;
    log_push(&ctx, Some(&PushRow { status: before.status.clone(), ..row }), &after);
    push_out(&ctx, after).await
}

fn pause_tool() -> Tool {
    shared_tool(Tool {
        name: "shared-items.pushes.pause",
        title: "Pause or resume a push",
        description: "Pauses a running push before its next Sub-account (one it is placing now waits for the resume), or resumes a paused one with resume. A finished or rolled-back push cannot be paused.",
        input: z::object([("id", id()), ("resume", z::boolean().optional())]),
        output: push(),
        tables: vec!["shared_item_pushes"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(pause),
        ..defaults()
    })
}

async fn step(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let job_id = str_of(&input, "jobId").unwrap_or_default().to_owned();
    let sub_account_id = str_of(&input, "subAccountId").unwrap_or_default().to_owned();
    let stepping = job_step(&ctx, &JobStepInput { job_id: job_id.clone(), sub_account_id: sub_account_id.clone() }).await?;
    let found = match stepping {
        Some(_) => load_push(db, &job_id, false).await?,
        None => None,
    };
    let Some(push) = found else { return Err(not_found().into()) };
    let item = load_item(db, &push.item_id, false).await?;
    let copy = load_copy(db, &sub_account_id, &push.item_id, true).await?;
    let (status, reason) = match (&item, &copy) {
        (None, _) => (JobItemStatus::Failed, Some("The Shared item was deleted.".to_owned())),
        (_, None) => (JobItemStatus::Skipped, Some("its copy no longer follows updates".to_owned())),
        (_, Some(copy)) if copy.state != "following" => (JobItemStatus::Skipped, Some("its copy no longer follows updates".to_owned())),
        (_, Some(copy)) if up_to_date(copy, push.version) => (JobItemStatus::Skipped, Some(format!("already on version {}", push.version))),
        (Some(item), Some(copy)) => match place_version(&ctx, item, copy, push.version, None, &Chosen::new(), true).await? {
            Ok(next) => (JobItemStatus::Done, why_off(&next)),
            Err(failure) => (JobItemStatus::Failed, Some(failure.message)),
        },
    };
    finish_job_item(&ctx, &JobItemOutcome { job_id, sub_account_id: sub_account_id.clone(), status, reason: reason.clone(), result: None }).await?;
    let shown = match status {
        JobItemStatus::Done => "updated",
        other => other.as_str(),
    };
    let answer = json!({ "subAccountId": sub_account_id, "status": shown, "reason": reason });
    Ok(if status == JobItemStatus::Done { answer } else { kept(&ctx, answer) })
}

fn step_tool() -> Tool {
    shared_tool(Tool {
        name: PUSH_STEP,
        calls: Some(Calls::Any),
        nested_authority: Some(true),
        nested_in: Some(vec!["shared-items.publish", "shared-items.push"]),
        title: "Push a version to one Sub-account's copy",
        description: "A push's step in one Sub-account, run by the job runner as part of the publish or push that started it: the copy takes the push's version, or is skipped (it no longer follows, or has the version already) or failed with why.",
        input: z::object([("jobId", id()), ("subAccountId", id())]),
        output: push_result(),
        tables: vec!["shared_item_copies"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        examples: vec![json!({ "jobId": EXAMPLE_ID, "subAccountId": EXAMPLE_ID })],
        handler: handler(step),
        ..defaults()
    })
}

async fn rollback(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let Some(row) = load_push(db, str_of(&input, "id").unwrap_or_default(), true).await? else { return Err(not_found().into()) };
    if row.status == "rolled-back" {
        return Ok(kept(&ctx, push_out(&ctx, row).await?));
    }
    if row.results.iter().any(|r| r.status == "pending") {
        control_job(&ctx, &row.id, JobAction::Stop).await?;
    }
    let before = with_job(db, row.clone()).await?;
    let item = live_item(&ctx, &before.item_id, true).await?;
    let in_reach = reach(db, false).await?;
    let mut results: Vec<PushResult> = Vec::new();
    let mut handled = 0;
    for r in &before.results {
        let Some(from_version) = r.from_version.filter(|_| r.status == "updated" && in_reach.contains(&r.sub_account_id)) else {
            results.push(r.clone());
            continue;
        };
        handled += 1;
        let copy = load_copy(db, &r.sub_account_id, &item.id, true).await?;
        let Some(copy) = copy.filter(|c| c.state == "following" && c.version == before.version) else {
            results.push(PushResult { status: "skipped".to_owned(), reason: Some("the copy changed since the push, so it was left as it is".to_owned()), ..r.clone() });
            continue;
        };
        results.push(match place_version(&ctx, &item, &copy, from_version, None, &Chosen::new(), true).await? {
            Ok(next) => PushResult { status: "rolled-back".to_owned(), reason: why_off(&next), ..r.clone() },
            Err(failure) => PushResult { reason: Some(failure.message), ..r.clone() },
        });
    }
    let left = results.iter().any(|r| r.status == "updated");
    if left && handled == 0 {
        return Err(invalid("id", "No copy this push updated is in your reach, so there is nothing for you to roll back.").into());
    }
    let status = if left { before.status.clone() } else { "rolled-back".to_owned() };
    let after = save_push(db, &PushRow { status, results, ..before }).await?;
    log_push(&ctx, Some(&row), &after);
    push_out(&ctx, after).await
}

fn rollback_tool() -> Tool {
    shared_tool(Tool {
        name: "shared-items.pushes.rollback",
        calls: Some(Calls::Any),
        nested_authority: Some(true),
        title: "Roll back a push",
        description: "Rolls back a push: every Sub-account it updated that you reach goes back to the version it had before, in one logged step. A copy changed since (overridden, or pushed again) is left as it is. Copies outside your reach, or in a Sub-account in the trash, stay as they are and the push stays open to roll back, so someone who reaches them (or the same person, once it is restored) can finish it; it reads as rolled back once no copy it updated is left.",
        input: z::object([("id", id())]),
        output: push(),
        tables: vec!["shared_item_copies", "shared_item_pushes"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(rollback),
        ..defaults()
    })
}

pub fn push_tools() -> Vec<Tool> {
    vec![publish_tool(), push_tool(), get_tool(), pause_tool(), step_tool(), rollback_tool()]
}
