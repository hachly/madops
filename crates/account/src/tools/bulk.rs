// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::{BusinessEventInput, Ctx, Place as LinePlace};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode};
use madops_base::ids::new_id;
use madops_base::indexmap::IndexMap;
use madops_base::json::stringify;
use madops_base::record::running_ads::{self, Whose};
use madops_base::record::{ACCOUNT_PLAN_LIMIT, EXAMPLE_ID, db_of, forbidden, invalid, json_object, kept, not_found, one, require_account_plan_feature};
use madops_base::seams::engine::{JobItemOutcome, JobItemStatus, JobPermission, JobStatus, JobStepInput, StartJob, finish_job_item, job_step, read_job, start_job};
use madops_base::tool::{ActionClass, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, handler};
use madops_base::words::right_in_words;
use madops_base::z;
use madops_base::{Module, Platform};
use serde_json::{Map, Value, json};

use super::clients::{check_modules, clients_in_reach, losing_marketing, with_switches, with_tags};
use super::rebilling::{RebillChange, ask_person, rebilled_clients, rebilling_stops, set_rebilling, stops_field};
use super::{text, unique};
use crate::shapes::{account_tool, bulk_change, bulk_item, bulk_job, defaults, id, json_param, list_param};
use crate::store::{ClientRow, LoadOptions, client_in, load, load_client, log_client, may_do, same, state_of, write_client};
use madops_base::json::strings;

const JOB_KIND: &str = "clients.bulk";
const STEP_TOOL: &str = "clients.bulk.step";

fn features_of(change: &Value) -> Option<&Map<String, Value>> {
    change.get("features").and_then(Value::as_object)
}

fn check_change(change: &Value) -> Result<(), Error> {
    let features = features_of(change).filter(|f| !f.is_empty());
    let given = features.is_some() || !strings(change.get("addTags")).is_empty() || !strings(change.get("removeTags")).is_empty() || change.get("rebilling").is_some();
    if !given {
        return Err(invalid("change", "Choose a change to make: module switches, tags to add or remove, or a rebilling setting.").into());
    }
    if let Some(features) = features {
        check_modules(features, "change.features", false)?;
    }
    Ok(())
}

fn item(sub_account_id: &str, name: &str, status: &str, reason: Option<&str>) -> Value {
    json!({ "subAccountId": sub_account_id, "name": name, "status": status, "reason": reason })
}

async fn load_job(db: &Db, id: &str) -> Result<Value, Error> {
    let row = one(db, "SELECT id, status, change, items FROM client_bulk_jobs WHERE account_id = tenancy.account_id() AND id = $1", &[Param::from(id)]).await?;
    let Some(row) = row else { return Err(not_found().into()) };
    let named = row.value("items");
    let Some(job) = read_job(db, id).await? else {
        return Ok(json!({ "id": row.string("id"), "status": row.string("status"), "change": row.value("change"), "items": named }));
    };
    let items: Vec<Value> = named
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|n| {
            let sub = n.get("subAccountId").and_then(Value::as_str).unwrap_or_default();
            let found = job.items.iter().find(|i| i.sub_account_id == sub)?;
            Some(json!({ "subAccountId": n.get("subAccountId").cloned().unwrap_or(Value::Null), "name": n.get("name").cloned().unwrap_or(Value::Null), "status": found.status.as_str(), "reason": found.reason }))
        })
        .collect();
    let status = if matches!(job.status, JobStatus::Finished | JobStatus::Stopped) { "finished" } else { "running" };
    Ok(json!({ "id": row.string("id"), "status": status, "change": row.value("change"), "items": items }))
}

fn would_change(client: &ClientRow, change: &Value) -> bool {
    if change.get("rebilling").is_some() {
        return true;
    }
    let mut next = state_of(&client.state);
    if let Some(features) = features_of(change) {
        next = with_switches(next, features, "account");
    }
    next = with_tags(next, &strings(change.get("addTags")), &strings(change.get("removeTags")));
    !same(&state_of(&client.state).to_json(), &next.to_json())
}

async fn change_one(ctx: &Ctx, db: &Db, id: &str, change: &Value, progress: &mut bool) -> Result<bool, Error> {
    let mut changed = false;
    if change.get("features").is_some() || change.get("addTags").is_some() || change.get("removeTags").is_some() {
        let before = load_client(db, id, LoadOptions { lock: true, trash: false }).await?;
        let mut next = state_of(&before.state);
        if let Some(features) = features_of(change) {
            next = with_switches(next, features, "account");
        }
        next = with_tags(next, &strings(change.get("addTags")), &strings(change.get("removeTags")));
        if !same(&state_of(&before.state).to_json(), &next.to_json()) {
            let version = write_client(db, id, &next).await?;
            log_client(ctx, id, Some((&state_of(&before.state), before.version)), (Some(&next), version), true);
            changed = true;
            *progress = true;
        }
    }
    if let Some(r) = change.get("rebilling") {
        let rebill = RebillChange {
            target: json!({ "subAccountId": id }),
            item: text(r, "item").unwrap_or_default().to_owned(),
            rebill: r.get("rebill") == Some(&Value::Bool(true)),
            markup_bps: r.get("markupBps").and_then(Value::as_i64),
            currency: None,
        };
        let (done, _) = set_rebilling(ctx, db, &rebill).await?;
        changed = changed || done;
    }
    Ok(changed)
}

fn permission(action: RoleAction) -> Permission {
    Permission { module: "clients", action }
}

async fn stops_of(ctx: &Ctx, db: &Db, change: &Value, clients: IndexMap<String, Option<String>>) -> Result<Option<String>, Error> {
    let Some(rebilling) = change.get("rebilling").filter(|r| r.get("rebill") == Some(&Value::Bool(true))) else { return Ok(None) };
    let item = text(rebilling, "item").unwrap_or_default();
    let rebilled = rebilled_clients(db, item).await?;
    let turned_on = clients.into_iter().filter(|(id, _)| !rebilled.contains_key(id)).collect();
    rebilling_stops(ctx, item, rebilling.get("markupBps").and_then(Value::as_i64), &turned_on).await
}

async fn preview(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let change = input.get("change").cloned().unwrap_or(Value::Null);
    check_change(&change)?;
    let ids: Vec<String> = strings(input.get("subAccountIds"));
    let found = clients_in_reach(db_of(&ctx)?, &ids).await?;
    let named: IndexMap<String, Option<String>> = unique(&ids).iter().map(|id| (id.clone(), client_in(&found, id).map(|c| c.name.clone()))).collect();
    let items: Vec<Value> = named.iter().map(|(id, name)| json!({ "subAccountId": id, "name": name })).collect();
    let stops = stops_of(&ctx, db_of(&ctx)?, &change, named).await?;
    let losing = losing_marketing(db_of(&ctx)?, &unique(&ids), features_of(&change)).await?;
    Ok(json!({ "stops": stops, "losingMarketing": losing, "items": items, "change": change }))
}

fn preview_tool() -> Tool {
    account_tool(Tool {
        name: "clients.bulk.preview",
        title: "Preview a change to many Sub-accounts",
        description: "Checks every id and shows the Sub-accounts a bulk change would touch; nothing changes. stops says what usage would stop at once because a Wallet can't pay for it once rebilled: tell the person before starting. losingMarketing names those whose Marketing goes off: clients.bulk.start asks about the ads that still run there (ad-campaigns.running). An id out of reach is named, and nothing starts.",
        input: z::object([("subAccountIds", list_param(id(), 1)), ("change", json_param(bulk_change()))]),
        output: z::object([("stops", stops_field()), ("losingMarketing", z::array(id())), ("items", z::array(z::object([("subAccountId", id()), ("name", z::string())]))), ("change", bulk_change())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::Edit),
        examples: vec![json!({ "subAccountIds": [EXAMPLE_ID], "change": { "addTags": ["dental"] } })],
        handler: handler(preview),
        ..defaults()
    })
}

async fn start(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let change = input.get("change").cloned().unwrap_or(Value::Null);
    check_change(&change)?;
    let rebilling = change.get("rebilling");
    if rebilling.is_some() && !may_do(&ctx, db, "rebilling", RoleAction::ManageSettings).await? {
        return Err(forbidden(format!("Your Role does not allow you to {}.", right_in_words("rebilling", "manage-settings")), None).into());
    }
    if rebilling.and_then(|r| r.get("rebill")) == Some(&Value::Bool(true)) {
        require_account_plan_feature(&ctx, "rebilling", "change.rebilling.rebill").await?;
    }
    let ids = unique(&strings(input.get("subAccountIds")));
    let found = clients_in_reach(db, &ids).await?;
    let job_id = new_id();
    let named: Vec<Value> = ids.iter().map(|id| item(id, client_in(&found, id).map_or("", |c| c.name.as_str()), "pending", None)).collect();
    let created_by = format!("{}:{}", ctx.tenant.principal.kind.as_str(), ctx.tenant.principal.id);
    let record = async |status: &str, items: &[Value]| -> Result<(), Error> {
        db.query(
            "INSERT INTO client_bulk_jobs (account_id, id, status, change, items, created_by) VALUES (tenancy.account_id(), $1, $2, $3, $4, $5)",
            &[
                Param::from(job_id.as_str()),
                Param::from(status),
                Param::from(stringify(&change)),
                Param::from(stringify(&Value::Array(items.to_vec()))),
                Param::from(created_by.as_str()),
            ],
        )
        .await?;
        Ok(())
    };
    let mut due = Vec::new();
    for id in &ids {
        if would_change(&load(db, id).await?, &change) {
            due.push(id.clone());
        }
    }
    if due.is_empty() {
        let items: Vec<Value> = named
            .iter()
            .map(|i| {
                let mut i = i.clone();
                i["status"] = json!("skipped");
                i["reason"] = json!("Already as asked.");
                i
            })
            .collect();
        record("finished", &items).await?;
        let mut event = BusinessEventInput::new("clients.bulk.finished", json_object(&json!({ "jobId": job_id, "subAccountIds": ids })));
        event.sub_account = LinePlace::Account;
        ctx.activity.event(event);
        return Ok(json!({ "id": job_id, "status": "finished", "change": change, "items": items, "stops": null }));
    }
    let clients = ids.iter().map(|id| (id.clone(), client_in(&found, id).map(|c| c.name.clone()))).collect();
    let stops = stops_of(&ctx, db, &change, clients).await?;
    if rebilling.is_some() {
        ask_person(&ctx, stops.as_deref())?;
    }
    running_ads::settle(&ctx, Whose::SubAccounts(&losing_marketing(db, &due, features_of(&change)).await?), &input, "changed").await?;
    record("running", &named).await?;
    let mut data = Map::new();
    data.insert("change".into(), change.clone());
    start_job(
        &ctx,
        &StartJob {
            kind: JOB_KIND.to_owned(),
            started_by: "clients.bulk.start".to_owned(),
            permission: JobPermission { module: "clients".to_owned(), action: "edit".to_owned() },
            step_tool: STEP_TOOL.to_owned(),
            sub_account_ids: ids.clone(),
            data: Some(data),
            retry_of: None,
            id: Some(job_id.clone()),
        },
    )
    .await?;
    let mut event = BusinessEventInput::new("clients.bulk.started", json_object(&json!({ "jobId": job_id, "subAccountIds": ids })));
    event.sub_account = LinePlace::Account;
    ctx.activity.event(event);
    Ok(json!({ "id": job_id, "status": "running", "change": change, "items": named, "stops": stops }))
}

fn start_tool() -> Tool {
    account_tool(Tool {
        name: "clients.bulk.start",
        title: "Change many Sub-accounts at once",
        description: "Applies one change to every Sub-account named: module switches, tags to add or remove, or a rebilling setting (which needs manage-settings in Rebilling, and a person's approval for an agent). Every id is checked first; the job then runs one Sub-account at a time and is read back with clients.bulk.get. A Sub-account moved to the trash before its turn is skipped. stops says what usage stops because a Wallet can't pay for it: tell the person. While Ad campaigns made here still run where Marketing goes off, runningAds says whether they are paused first; without it nothing starts and they are named. One Activity log entry, with a line per Sub-account, undone in one step.",
        input: z::object([("subAccountIds", z::array(id()).min(1)), ("change", bulk_change()), ("runningAds", running_ads::choice())]),
        output: bulk_job(Some(stops_field())),
        tables: vec!["client_settings", "rebilling_settings", "client_bulk_jobs"],
        action_class: ActionClass::Reversible,
        sensitive: Some(Sensitivity {
            applies_to: Some(Arc::new(|input: &Value| input.get("change").and_then(|c| c.get("rebilling")).is_some())),
            agents_at_run_time: true,
            ..Sensitivity::always(SensitiveKind::KeysPermissionsPayments)
        }),
        permission: permission(RoleAction::Edit),
        includes: vec![ACCOUNT_PLAN_LIMIT, running_ads::RUNNING, running_ads::PAUSE[0], running_ads::PAUSE[1], running_ads::PAUSE[2]],
        nested_authority: Some(true),
        examples: vec![json!({ "subAccountIds": [EXAMPLE_ID], "change": { "addTags": ["dental"] } })],
        handler: handler(start),
        ..defaults()
    })
}

async fn step(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let job_id = text(&input, "jobId").unwrap_or_default().to_owned();
    let sub_account_id = text(&input, "subAccountId").unwrap_or_default().to_owned();
    let taken = job_step(&ctx, &JobStepInput { job_id: job_id.clone(), sub_account_id: sub_account_id.clone() }).await?;
    let Some(taken) = taken else { return Err(not_found().into()) };
    let change = taken.job.data.get("change").cloned().unwrap_or(Value::Null);
    let name = match clients_in_reach(db, std::slice::from_ref(&sub_account_id)).await {
        Ok(found) => client_in(&found, &sub_account_id).map(|c| c.name.clone()).unwrap_or_default(),
        Err(_) => String::new(),
    };
    let mut progress = false;
    let (status, reason) = match change_one(&ctx, db, &sub_account_id, &change, &mut progress).await {
        Ok(true) => (JobItemStatus::Done, None),
        Ok(false) => (JobItemStatus::Skipped, Some("Already as asked.".to_owned())),
        Err(Error::Tool(error)) if error.code != ErrorCode::ApprovalRequired => (JobItemStatus::Failed, Some(error.message.clone())),
        Err(error) => return Err(error),
    };
    finish_job_item(&ctx, &JobItemOutcome { job_id, sub_account_id: sub_account_id.clone(), status, reason: reason.clone(), result: None }).await?;
    let out = item(&sub_account_id, &name, status.as_str(), reason.as_deref());
    Ok(if status == JobItemStatus::Done || progress { out } else { kept(&ctx, out) })
}

fn step_tool() -> Tool {
    account_tool(Tool {
        name: STEP_TOOL,
        title: "Change one Sub-account in a bulk job",
        description: "A bulk job's change in one of its Sub-accounts, run by the job runner as part of clients.bulk.start: done, skipped (already as asked) or failed, with why.",
        input: z::object([("jobId", id()), ("subAccountId", id())]),
        output: bulk_item(),
        tables: vec!["client_settings", "rebilling_settings"],
        action_class: ActionClass::Reversible,
        nested_in: Some(vec!["clients.bulk.start"]),
        permission: permission(RoleAction::Edit),
        includes: vec![ACCOUNT_PLAN_LIMIT],
        examples: vec![json!({ "jobId": EXAMPLE_ID, "subAccountId": EXAMPLE_ID })],
        handler: handler(step),
        ..defaults()
    })
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    load_job(db_of(&ctx)?, text(&input, "id").unwrap_or_default()).await
}

fn get_tool() -> Tool {
    account_tool(Tool {
        name: "clients.bulk.get",
        title: "Read a bulk job's results",
        description: "A bulk job and what happened to each Sub-account so far: pending, done, skipped (already as asked, or gone to the trash) or failed, with why.",
        input: z::object([("id", id())]),
        output: bulk_job(None),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(get),
        ..defaults()
    })
}

pub fn tools() -> Vec<Tool> {
    vec![preview_tool(), start_tool(), step_tool(), get_tool()]
}

pub fn register(module: Module) -> Module {
    module
}

pub fn provide(_platform: &Platform) {}
