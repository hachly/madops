// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use madops_base::context::{Ctx, kept};
use madops_base::error::Error;
use madops_base::indexmap::IndexSet;
use madops_base::record::{db_of, invalid, not_found};
use madops_base::seams::copying::{Exported, caller_in, id_key, setup_kind};
use madops_base::seams::engine::{JobAction, JobStatus, control_job};
use madops_base::tenant::plan_signup;
use madops_base::tool::{ActionClass, Calls, RoleAction, Tool, ToolScope, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use super::{ids_of, int_of, permission, str_of};
use crate::define::{EXAMPLE_ID, snapshot_tool, with_workflow};
use crate::reach::{require_origin, require_reach};
use crate::schemas::{binding_kind, clash, id, item_kind, job, job_result, replace, skip, source_kinds as source_kinds_schema};
use crate::snapshot::{
    JOB_STEP, RunOptions, SkipChoice, Source, about_item, ask_for_sensitive_items, check_skip, content_of, bindings_of, failure_text, is_foreign, is_unseen, job_out, live_snap, noted, place_here, placed_version, plan_of, replace_key, run_job, run_job_step,
    skip_of, skipped, source_kinds, source_of, version_of,
};
use crate::store::{Applied, JOB_KIND, Job, applied_of, find_jobs, left_by_choice, load_applied, load_job, load_results, log_row, save_job, save_result, JobFilter};

pub fn tools() -> Vec<Tool> {
    vec![preview_tool(), apply_tool(), history_tool(), update_preview_tool(), update_applied_tool(), step_tool(), pause_tool(), switch_on_tool()]
}

fn targets_schema() -> Schema {
    z::array(id()).min(1).optional().describe("The Sub-accounts to apply it to; from inside a Sub-account, that one when none are named.")
}

fn targets(ctx: &Ctx, named: Option<Vec<String>>) -> Result<Vec<String>, Error> {
    let ids = named.unwrap_or_else(|| ctx.tenant.sub_account_id.clone().into_iter().collect());
    if ids.is_empty() {
        return Err(invalid("subAccountIds", "Name the Sub-accounts to apply it to.").into());
    }
    let unique = ids.into_iter().collect::<IndexSet<_>>().into_iter().collect::<Vec<_>>();
    Ok(unique)
}

struct Replacing {
    set: HashSet<String>,
    list: Vec<String>,
}

fn replace_of(input: &Value) -> Replacing {
    let mut set = HashSet::new();
    let mut list = Vec::new();
    for r in input.get("replace").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default() {
        let key = replace_key(str_of(r, "subAccountId").unwrap_or_default(), str_of(r, "kind").unwrap_or_default(), str_of(r, "name").unwrap_or_default());
        if set.insert(key.clone()) {
            list.push(key);
        }
    }
    Replacing { set, list }
}

async fn source_from(ctx: &Ctx, input: &Value) -> Result<Source, Error> {
    source_of(ctx, str_of(input, "id"), str_of(input, "starterId"), int_of(input, "version")).await
}

fn preview_tool() -> Tool {
    snapshot_tool(Tool {
        name: "snapshots.apply.preview",
        scope: ToolScope::Either,
        calls: Some(Calls::Any),
        title: "Preview applying a Snapshot",
        description: "What applying a Snapshot version (the latest unless named), or one of our starters, to each Sub-account would add, which of its items the Sub-account has its own of (made there under the same name, chosen there, or edited there since; kept unless replaced), the bindings to choose there, and what would be left out or still needs something there. kinds lists every item of the version by kind (skip takes their sourceIds); with skip, the items left out are neither added nor clashes, and a skip that leaves out what a kept item uses is refused as the apply would refuse it.",
        input: z::object([
            ("id", id().optional()),
            ("starterId", z::string().optional()),
            ("version", z::coerce_number().int().optional()),
            ("subAccountIds", targets_schema()),
            ("skip", skip()),
        ]),
        output: z::object([
            ("kinds", source_kinds_schema()),
            (
                "results",
                z::array(z::object([
                    ("subAccountId", id()),
                    ("add", z::array(z::object([("kind", item_kind()), ("name", z::string())]))),
                    ("clashes", z::array(clash())),
                    ("bindings", z::array(z::object([("kind", binding_kind()), ("name", z::string())]))),
                    ("warnings", z::array(z::string())),
                ])),
            ),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        examples: vec![json!({ "starterId": "plumbing", "subAccountIds": [EXAMPLE_ID] })],
        handler: handler(preview),
        ..Tool::default()
    })
}

async fn preview(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let sub_account_ids = targets(&ctx, ids_of(&input, "subAccountIds"))?;
    require_reach(&ctx, &sub_account_ids).await?;
    let whole = source_from(&ctx, &input).await?;
    let skip = skip_of(input.get("skip"));
    check_skip(&ctx, &whole, skip.as_deref(), &sub_account_ids).await?;
    let source = skipped(&whole, skip.as_deref())?;
    let mut results = Vec::new();
    let mut unseen = HashSet::new();
    for sub_account_id in &sub_account_ids {
        let applied = load_applied(db_of(&ctx)?, sub_account_id, &source.key, false).await?.filter(|a| !a.removed);
        let from = placed_version(db_of(&ctx)?, &source, applied.as_ref()).await?;
        let plan = plan_of(&ctx, sub_account_id, applied.as_ref(), from.as_ref(), &source).await?;
        let bindings: Vec<Value> = source.bindings.iter().map(|b| json!({ "kind": b.kind, "name": b.name })).collect();
        results.push(json!({ "subAccountId": sub_account_id, "add": plan.added, "clashes": plan.kept, "bindings": bindings, "warnings": plan.warnings }));
        let c = caller_in(&ctx, sub_account_id, false);
        let mut looked = plan.unseen;
        for item in &whole.content {
            if !looked.contains_key(&item.kind) {
                looked.insert(item.kind.clone(), is_unseen(&c, &item.kind).await);
            }
        }
        unseen.extend(looked.into_iter().filter_map(|(kind, hidden)| hidden.then_some(kind)));
    }
    let mut kinds = source_kinds(&whole);
    if let Some(kinds) = kinds.as_array_mut() {
        kinds.retain(|kind| kind["kind"].as_str().is_none_or(|kind| !unseen.contains(kind)));
    }
    Ok(json!({ "kinds": kinds, "results": results }))
}

fn apply_tool() -> Tool {
    snapshot_tool(Tool {
        name: "snapshots.apply",
        scope: ToolScope::Either,
        calls: Some(Calls::Any),
        title: "Apply a Snapshot",
        description: "Applies a Snapshot version (the latest unless named), or one of our starters, to Sub-accounts as one job, one Sub-account at a time. Copied items get new ids and their references are rewritten; workflows, sites and forms arrive off (canSwitchOn marks them) and agents stay off until their bindings are chosen. An item the Sub-account has of its own under the same name is kept unless replace names it. skip leaves items of the version out, and they are not copied; leaving out an item a kept one refers to is refused naming both (a reference is rewritten only to an item placed here, so it would point at nothing), unless the Sub-account already has that item from this Snapshot. A later apply without skip adds what was left out. retryOf finishes a job that stopped part-way without copying anything twice. A Snapshot made from a Sub-account outside your reach cannot be applied. Answered at once; read the job back through snapshots.history.get.",
        input: z::object([
            ("id", id().optional()),
            ("starterId", z::string().optional()),
            ("version", z::number().int().optional()),
            ("subAccountIds", targets_schema()),
            ("replace", replace()),
            ("skip", skip()),
            ("retryOf", id().optional()),
        ]),
        output: job(),
        tables: vec!["snapshot_jobs", "snapshot_job_results", "snapshot_applied"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        principals: with_workflow(),
        examples: vec![json!({ "starterId": "plumbing", "subAccountIds": [EXAMPLE_ID] })],
        handler: handler(apply),
        ..Tool::default()
    })
}

async fn apply(mut input: Value, ctx: Ctx) -> Result<Value, Error> {
    let sub_account_ids = targets(&ctx, ids_of(&input, "subAccountIds"))?;
    require_reach(&ctx, &sub_account_ids).await?;
    if plan_signup(&ctx.tenant.principal).is_some() {
        for sub_account_id in &sub_account_ids {
            if let Some(has) = load_applied(db_of(&ctx)?, sub_account_id, str_of(&input, "id").unwrap_or_default(), false).await? {
                input["version"] = json!(has.version);
            }
        }
    }
    let source = source_from(&ctx, &input).await?;
    let retry_of = str_of(&input, "retryOf").map(str::to_owned);
    let mut attempt = 1;
    if let Some(retry_of) = &retry_of {
        let earlier = load_job(db_of(&ctx)?, retry_of, false).await?;
        match earlier {
            Some(earlier) if earlier.kind == "apply" && earlier.snapshot_id == source.snapshot_id && earlier.starter_id == source.starter_id => attempt = earlier.attempt + 1,
            _ => return Err(invalid("retryOf", "That job is not an apply of this Snapshot, so it cannot be retried with it.").into()),
        }
    }
    let skip: Option<Vec<SkipChoice>> = skip_of(input.get("skip"));
    check_skip(&ctx, &source, skip.as_deref(), &sub_account_ids).await?;
    ask_for_sensitive_items(&ctx, &skipped(&source, skip.as_deref())?.content, "Applying this Snapshot")?;
    let replacing = replace_of(&input);
    if ctx.tenant.sub_account_id.is_some() {
        return place_here(&ctx, &skipped(&source, skip.as_deref())?, &sub_account_ids, &replacing.set).await;
    }
    let job = run_job(
        &ctx,
        "apply",
        &source,
        &sub_account_ids,
        RunOptions { replace: &replacing.set, replace_list: replacing.list.clone(), attempt: Some(attempt), retry_of, skip: skip.as_deref() },
    )
    .await?;
    job_out(&ctx, &job).await
}

fn history_tool() -> Tool {
    snapshot_tool(Tool {
        name: "snapshots.history.get",
        title: "Read where a Snapshot was applied",
        description: "Apply and update jobs, newest first: one by jobId, those that reached a Sub-account, or those of a Snapshot, each with its result in every Sub-account you reach.",
        input: z::object([("jobId", id().optional()), ("subAccountId", id().optional()), ("snapshotId", id().optional())]),
        output: z::object([("jobs", z::array(job()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        examples: vec![json!({})],
        handler: handler(history),
        ..Tool::default()
    })
}

async fn history(input: Value, ctx: Ctx) -> Result<Value, Error> {
    if let Some(sub_account_id) = str_of(&input, "subAccountId") {
        require_reach(&ctx, &[sub_account_id.to_owned()]).await?;
    }
    if let Some(snapshot_id) = str_of(&input, "snapshotId") {
        live_snap(&ctx, snapshot_id, false).await?;
    }
    let filter = JobFilter {
        job_id: str_of(&input, "jobId").map(str::to_owned),
        snapshot_id: str_of(&input, "snapshotId").map(str::to_owned),
        sub_account_id: str_of(&input, "subAccountId").map(str::to_owned),
    };
    let jobs = find_jobs(db_of(&ctx)?, &filter).await?;
    if input.get("jobId").is_some() && jobs.is_empty() {
        return Err(not_found().into());
    }
    let mut out = Vec::new();
    for job in &jobs {
        out.push(job_out(&ctx, job).await?);
    }
    Ok(json!({ "jobs": out }))
}

struct Targets {
    to_version: i64,
    due: Vec<Applied>,
    applied_count: usize,
    source: Source,
}

impl Targets {
    fn nothing_due(&self) -> Error {
        let why = if self.applied_count > 0 { format!("every Sub-account named already runs version {}", self.to_version) } else { "no Sub-account named has applied this Snapshot".to_owned() };
        invalid("subAccountIds", format!("There is nothing to update: {why}.")).into()
    }
}

async fn brings_more(ctx: &Ctx, a: &Applied, source: &Source) -> Result<bool, Error> {
    let content: Vec<Exported> = source.content.iter().filter(|e| !a.ids.contains_key(&id_key(&e.kind, &e.source_id))).cloned().collect();
    let lacking = Source { content, ..source.clone() };
    Ok(!lacking.content.is_empty() && !plan_of(ctx, &a.sub_account_id, Some(a), None, &lacking).await?.added.is_empty())
}

async fn targets_of(ctx: &Ctx, input: &Value) -> Result<Targets, Error> {
    let db = db_of(ctx)?;
    let snap = live_snap(ctx, str_of(input, "id").unwrap_or_default(), false).await?;
    let to = version_of(ctx, &snap, int_of(input, "version")).await?;
    let named = ids_of(input, "subAccountIds");
    if let Some(named) = &named {
        require_reach(ctx, named).await?;
    }
    require_origin(ctx, &snap.name, &[to.from_sub_account_id.clone()], "apply it").await?;
    let named = named.map(|ids| ids.into_iter().collect::<HashSet<_>>());
    let applied: Vec<Applied> = applied_of(db, &snap.id).await?.into_iter().filter(|a| named.as_ref().is_none_or(|n| n.contains(&a.sub_account_id))).collect();
    let applied_count = applied.len();
    let source = Source {
        key: snap.id.clone(),
        snapshot_id: Some(snap.id.clone()),
        starter_id: None,
        version: Some(to.version),
        name: snap.name.clone(),
        content: noted(ctx, to.from_sub_account_id.as_deref(), content_of(&to.content)?).await?,
        bindings: bindings_of(&to.bindings)?,
        left: None,
        from: to.from_sub_account_id,
        foreign: is_foreign(&snap),
    };
    let chosen = left_by_choice(db, &snap.id).await?;
    let mut due = Vec::new();
    for a in applied {
        if a.version != to.version || (!chosen.contains(&a.sub_account_id) && brings_more(ctx, &a, &source).await?) {
            due.push(a);
        }
    }
    Ok(Targets { to_version: to.version, due, applied_count, source })
}

fn named_list() -> Schema {
    z::array(z::object([("kind", item_kind()), ("name", z::string())]))
}

fn update_preview_tool() -> Tool {
    snapshot_tool(Tool {
        name: "snapshots.update-applied.preview",
        calls: Some(Calls::Any),
        title: "Preview bringing Sub-accounts up to a version",
        description: "For each Sub-account that applied an earlier version of a Snapshot, or this one without an item that could not come then and would now (those named, or every one in your reach), the version it has, what the new version adds or changes (changed: both; added: only the items new there; an item that would be left out is in neither), which of those items the Sub-account has its own of (edited there since, chosen there, or made there under the same name; kept unless replaced), and the warnings the update would give there: an item whose module is not here or is switched off in the Sub-account (left out), and what an added item uses that the Sub-account connects itself (a phone number, a Payment account).",
        input: z::object([("id", id()), ("version", z::coerce_number().int()), ("subAccountIds", z::array(id()).optional())]),
        output: z::object([(
            "results",
            z::array(z::object([
                ("subAccountId", id()),
                ("from", z::number().int()),
                ("changed", named_list()),
                ("added", named_list()),
                ("editedLocally", named_list()),
                ("warnings", z::array(z::string())),
            ])),
        )]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        examples: vec![json!({ "id": EXAMPLE_ID, "version": 2 })],
        handler: handler(update_preview),
        ..Tool::default()
    })
}

async fn update_preview(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let targets = targets_of(&ctx, &input).await?;
    let mut results = Vec::new();
    for a in &targets.due {
        let from = placed_version(db_of(&ctx)?, &targets.source, Some(a)).await?;
        let plan = plan_of(&ctx, &a.sub_account_id, Some(a), from.as_ref(), &targets.source).await?;
        let kept: Vec<Value> = plan.kept.iter().map(|k| json!({ "kind": k["kind"], "name": k["name"] })).collect();
        results.push(json!({
            "subAccountId": a.sub_account_id,
            "from": a.version,
            "changed": plan.changed,
            "added": plan.added,
            "editedLocally": kept,
            "warnings": plan.warnings,
        }));
    }
    Ok(json!({ "results": results }))
}

fn update_applied_tool() -> Tool {
    snapshot_tool(Tool {
        name: "snapshots.update-applied",
        for_agencies: true,
        calls: Some(Calls::Any),
        title: "Bring Sub-accounts up to a version",
        description: "Brings Sub-accounts that applied an earlier version of a Snapshot up to a new one, and those on this one what could not come then, as one job: changed items are updated in place, keeping their ids, and what is live there stays live with its new version; new items arrive off and are marked canSwitchOn; items a Sub-account has its own of (edited there since, chosen there, or made there under the same name) are kept unless replace names them. Records already running an older workflow version finish on it.",
        input: z::object([
            ("id", id()),
            ("version", z::number().int()),
            ("subAccountIds", z::array(id()).optional()),
            ("replace", replace()),
            ("stageSize", z::number().int().min(1).optional()),
        ]),
        output: job(),
        tables: vec!["snapshot_jobs", "snapshot_job_results", "snapshot_applied"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        examples: vec![json!({ "id": EXAMPLE_ID, "version": 2 })],
        handler: handler(update_applied),
        ..Tool::default()
    })
}

async fn update_applied(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let targets = targets_of(&ctx, &input).await?;
    if targets.due.is_empty() {
        return Err(targets.nothing_due());
    }
    ask_for_sensitive_items(&ctx, &targets.source.content, "This version")?;
    let replacing = replace_of(&input);
    let due: Vec<String> = targets.due.iter().map(|a| a.sub_account_id.clone()).collect();
    let job = run_job(&ctx, "update", &targets.source, &due, RunOptions { replace: &replacing.set, replace_list: replacing.list.clone(), attempt: None, retry_of: None, skip: None }).await?;
    job_out(&ctx, &job).await
}

fn step_tool() -> Tool {
    snapshot_tool(Tool {
        name: JOB_STEP,
        calls: Some(Calls::Any),
        title: "Place a Snapshot job in one Sub-account",
        description: "An apply's or an update's step in one Sub-account, run by the job runner as part of the call that started it: what it copied, what it kept and why any item failed.",
        input: z::object([("jobId", id()), ("subAccountId", id())]),
        output: job_result(),
        tables: vec!["snapshot_job_results", "snapshot_applied"],
        action_class: ActionClass::Reversible,
        nested_in: Some(vec!["snapshots.apply", "snapshots.update-applied"]),
        permission: permission(RoleAction::Edit),
        principals: with_workflow(),
        examples: vec![json!({ "jobId": EXAMPLE_ID, "subAccountId": EXAMPLE_ID })],
        handler: handler(step),
        ..Tool::default()
    })
}

async fn step(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let result = run_job_step(&ctx, str_of(&input, "jobId").unwrap_or_default(), str_of(&input, "subAccountId").unwrap_or_default()).await?;
    Ok(result.out())
}

fn switch_on_tool() -> Tool {
    snapshot_tool(Tool {
        name: "snapshots.jobs.switch-on",
        for_agencies: true,
        calls: Some(Calls::Any),
        title: "Switch on what a Snapshot job left off",
        description: "Publishes in one Sub-account everything an apply or update job marked canSwitchOn there: Workflows, Sites, Forms and agents that arrived off, and new versions that could not go live. Workflows start with what happens from now on. Whatever still cannot go live stays off and says why in the warnings; the rest is switched on.",
        input: z::object([("jobId", id()), ("subAccountId", id())]),
        output: job_result(),
        tables: vec!["snapshot_job_results"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        examples: vec![json!({ "jobId": EXAMPLE_ID, "subAccountId": EXAMPLE_ID })],
        handler: handler(switch_on),
        ..Tool::default()
    })
}

async fn switch_on(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let sub_account_id = str_of(&input, "subAccountId").unwrap_or_default();
    require_reach(&ctx, &[sub_account_id.to_owned()]).await?;
    let Some(job) = load_job(db, str_of(&input, "jobId").unwrap_or_default(), true).await? else { return Err(not_found().into()) };
    let Some(mut result) = load_results(db, &job.id).await?.into_iter().find(|r| r.sub_account_id == sub_account_id) else { return Err(not_found().into()) };
    let c = caller_in(&ctx, sub_account_id, false);
    let mut warnings: Vec<Value> = result.warnings.as_ref().and_then(Value::as_array).cloned().unwrap_or_default();
    for item in result.copied.as_array_mut().into_iter().flatten().filter(|item| item["canSwitchOn"] == true) {
        let name = str_of(item, "name").unwrap_or_default().to_owned();
        let Some(kind) = setup_kind(str_of(item, "kind").unwrap_or_default()) else { continue };
        let went = kind.switch_on(&c, str_of(item, "newId").unwrap_or_default()).await;
        warnings.retain(|said| !said.as_str().is_some_and(|said| said.starts_with(&about_item(&name, ""))));
        match went {
            Err(error) => warnings.push(json!(about_item(&name, &failure_text(error)?))),
            Ok(()) => {
                if let Some(item) = item.as_object_mut() {
                    item.insert("enabled".into(), json!(true));
                    item.shift_remove("canSwitchOn");
                }
            }
        }
    }
    result.warnings = Some(Value::Array(warnings));
    save_result(db, &job.id, &result).await?;
    Ok(if ctx.activity.recorded() { result.out() } else { kept(&ctx, result.out()) })
}

fn pause_tool() -> Tool {
    snapshot_tool(Tool {
        name: "snapshots.jobs.pause",
        title: "Pause or resume a Snapshot job",
        description: "Pauses an apply or update job before its next Sub-account (one it is placing now finishes or waits for the resume), so the Sub-accounts after it stay unchanged; resume carries on where it stopped. A finished job cannot be paused.",
        input: z::object([("jobId", id()), ("resume", z::boolean().optional())]),
        output: job(),
        tables: vec!["snapshot_jobs"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        examples: vec![json!({ "jobId": EXAMPLE_ID }), json!({ "jobId": EXAMPLE_ID, "resume": true })],
        handler: handler(pause),
        ..Tool::default()
    })
}

async fn pause(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let Some(job) = load_job(db, str_of(&input, "jobId").unwrap_or_default(), true).await? else { return Err(not_found().into()) };
    let before = job_out(&ctx, &job).await?;
    let before_status = before.get("status").and_then(Value::as_str).unwrap_or_default().to_owned();
    if before_status == "finished" || before_status == "failed" {
        return Err(invalid("jobId", format!("This job is {before_status}, so it cannot be paused or resumed.")).into());
    }
    let resume = input.get("resume").and_then(Value::as_bool) == Some(true);
    let status = if resume { "running" } else { "paused" };
    if before_status == status {
        return Ok(kept(&ctx, before));
    }
    let Some(moved) = control_job(&ctx, &job.id, if resume { JobAction::Resume } else { JobAction::Pause }).await? else { return Err(not_found().into()) };
    if moved.became == JobStatus::Finished || moved.became == JobStatus::Stopped {
        return Err(invalid("jobId", "This job is finished, so it cannot be paused or resumed.").into());
    }
    let after = save_job(db, &Job { status: status.to_owned(), ..job.clone() }).await?;
    log_row(&ctx, JOB_KIND, Some(&job), &after, None)?;
    job_out(&ctx, &after).await
}
