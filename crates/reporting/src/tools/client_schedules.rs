// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::{CallResult, Ctx, NestedCallOptions, kept};
use madops_base::error::{Error, ToolError};
use madops_base::event_jobs::event_job_input;
use madops_base::ids::new_id;
use madops_base::json::stringify;
use madops_base::record::{EXAMPLE_ID, ID, Place, configuration, db_of, forbidden, invalid, one, record_tool, text, user_access};
use madops_base::shared::wall_clock::{date_of, is_time_zone};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Calls, CopyRule, Permission, RoleAction, Tool, ToolScope};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::across::{schedule_across, schedules_across};
use crate::common::{MODULE, me, require_sub_account};
use crate::deps::{Deps, using};
use crate::runs::keep_run;
use crate::store::{REPORT, SCHEDULE, SETTINGS, State, Stored, insert, load, log_line, merged, update};
use crate::tools::dashboards::Access;
use crate::tools::reports::{LIBRARY_SECTIONS, next_run, to_sections};

pub const CLIENT_CREATED: &str = "clients.created";
const UPDATE: &str = "reports.schedules.update";
const CLIENT_READ: &str = "clients.get";
pub const AUTO_LIBRARY: &str = "attribution";
pub const AUTO_NAME: &str = "Weekly leads and revenue";
pub const AUTO_RULE: &str = "FREQ=WEEKLY;BYDAY=MO";
const AUTO_AT: &str = "08:00";

fn not_copied() -> CopyRule {
    CopyRule::not_applicable("The Account's own settings, not a Sub-account's setup.")
}

fn settings_schema() -> Schema {
    z::object([("autoCreate", z::boolean()), ("requesterId", ID.clone().nullable()), ("version", z::number().int().nonnegative())])
}

fn changed_schema() -> Schema {
    z::object([("paused", z::number().int().nonnegative()), ("resumed", z::number().int().nonnegative()), ("skipped", z::number().int().nonnegative())])
}

fn counts(paused: usize, resumed: usize, skipped: usize) -> Value {
    json!({ "paused": paused, "resumed": resumed, "skipped": skipped })
}

fn verb(paused: bool) -> &'static str {
    if paused { "pause" } else { "resume" }
}

async fn call_update(ctx: &Ctx, client_id: &str, id: &str, paused: bool) -> Result<CallResult, Error> {
    ctx.tools()
        .call_with(UPDATE, json!({ "id": id, "paused": paused }), NestedCallOptions { sub_account_id: Some(client_id.to_owned()), key: Some(format!("{}:{id}", verb(paused))), ..NestedCallOptions::default() })
        .await
}

async fn set_paused(ctx: &Ctx, client_id: &str, id: &str, paused: bool) -> Result<(), Error> {
    match call_update(ctx, client_id, id, paused).await? {
        CallResult::Err(e) => Err(Error::Tool(e)),
        CallResult::Ok { .. } => Ok(()),
    }
}

async fn set_all_paused(ctx: &Ctx, paused: bool) -> Result<(usize, usize), Error> {
    let mut changed = 0;
    let mut skipped = 0;
    for row in schedules_across(ctx, Some(if paused { "active" } else { "paused" }), None).await? {
        if row.access == Access::View || row.client_paused {
            skipped += 1;
            continue;
        }
        match call_update(ctx, &row.place.sub_account_id, &row.stored.id, paused).await? {
            CallResult::Ok { .. } => changed += 1,
            CallResult::Err(_) => skipped += 1,
        }
    }
    Ok((changed, skipped))
}

fn needs_owner() -> ToolError {
    invalid("id", "This schedule's requester can no longer run it: an Admin takes it over in its Sub-account (reports.schedules.update with takeOver) to start it again.")
}

async fn changeable(ctx: &Ctx, client_id: &str, id: &str) -> Result<Stored, Error> {
    let (stored, access, _) = schedule_across(ctx, client_id, id).await?;
    if access == Access::View {
        return Err(forbidden("You may only view this report, so its schedules stay as they are.", None).into());
    }
    if stored.state.get("status").and_then(Value::as_str) == Some("needs-owner") {
        return Err(needs_owner().into());
    }
    Ok(stored)
}

fn str_in(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_owned)
}

async fn pause_or_resume(input: Value, ctx: Ctx, paused: bool) -> Result<Value, Error> {
    let word = if paused { "Pause" } else { "Resume" };
    let lower = verb(paused);
    if input.get("all").and_then(Value::as_bool) == Some(true) {
        if input.get("clientId").is_some() || input.get("id").is_some() {
            return Err(invalid("all", format!("{word} one schedule (clientId and id) or all of them, not both.")).into());
        }
        let (changed, skipped) = set_all_paused(&ctx, paused).await?;
        let out = if paused { counts(changed, 0, skipped) } else { counts(0, changed, skipped) };
        return Ok(if changed == 0 { kept(&ctx, out) } else { out });
    }
    let Some(client_id) = str_in(&input, "clientId") else {
        return Err(invalid("clientId", format!("Name the Sub-account the schedule is in, or {lower} all of them (all).")).into());
    };
    let Some(id) = str_in(&input, "id") else {
        return Err(invalid("id", format!("Name the schedule to {lower}, or {lower} all of them (all).")).into());
    };
    let stored = changeable(&ctx, &client_id, &id).await?;
    let is_paused = stored.state.get("status").and_then(Value::as_str) == Some("paused");
    if is_paused == paused {
        return Ok(kept(&ctx, counts(0, 0, 0)));
    }
    set_paused(&ctx, &client_id, &id, paused).await?;
    Ok(if paused { counts(1, 0, 0) } else { counts(0, 1, 0) })
}

async fn pause(_deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    pause_or_resume(input, ctx, true).await
}

async fn resume(_deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    pause_or_resume(input, ctx, false).await
}

fn settings_out(stored: Option<&Stored>) -> Value {
    json!({
        "autoCreate": stored.and_then(|s| s.state.get("autoCreate")) == Some(&json!(true)),
        "requesterId": stored.and_then(|s| s.state.get("requesterId")).cloned().unwrap_or(Value::Null),
        "version": stored.map_or(0, |s| s.version),
    })
}

async fn settings_get(_deps: Arc<Deps>, _input: Value, ctx: Ctx) -> Result<Value, Error> {
    let account_id = ctx.tenant.account_id.clone();
    let stored = load(db_of(&ctx)?, &SETTINGS, &account_id, &account_id, false).await?;
    Ok(settings_out(stored.as_ref()))
}

async fn settings_update(_deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let account_id = ctx.tenant.account_id.clone();
    let user = me(&ctx);
    let auto_create = input.get("autoCreate").and_then(Value::as_bool) == Some(true);
    if auto_create && user.is_none() {
        return Err(invalid("autoCreate", "A person switches this on: the schedules it makes run with their rights.").into());
    }
    let mut next = State::new();
    next.insert("autoCreate".into(), json!(auto_create));
    if let (true, Some(user)) = (auto_create, &user) {
        next.insert("requesterId".into(), json!(user));
    }
    let stored = load(db, &SETTINGS, &account_id, &account_id, true).await?;
    let Some(stored) = stored else {
        if !auto_create {
            return Ok(kept(&ctx, settings_out(None)));
        }
        let mut state = State::new();
        state.insert("autoCreate".into(), json!(true));
        state.insert("requesterId".into(), user.map_or(Value::Null, Value::String));
        let made = insert(db, &SETTINGS, &account_id, None, &account_id, &state).await?;
        log_line(&ctx, &SETTINGS, &account_id, None, (&made.state, made.version), None);
        return Ok(settings_out(Some(&made)));
    };
    let version = update(&ctx, db, &SETTINGS, &stored, &next).await?;
    let Some(version) = version else { return Ok(kept(&ctx, settings_out(Some(&stored)))) };
    let state = merged(&stored.state, &next);
    Ok(settings_out(Some(&Stored { version, state, ..stored })))
}

async fn zone_of(ctx: &Ctx, place: &Place) -> Result<String, Error> {
    let read = ctx.tools().call(CLIENT_READ, json!({ "id": place.sub_account_id })).await?;
    let data = match read {
        CallResult::Err(e) => return Err(Error::Tool(e)),
        CallResult::Ok { data, .. } => data,
    };
    match data.get("timeZone") {
        Some(Value::String(zone)) if is_time_zone(zone) => Ok(zone.clone()),
        other => {
            let shown = other.map_or_else(|| "undefined".to_owned(), stringify);
            Err(ToolError::internal(format!("The Sub-account's time zone reads {shown}, which is not a named time zone.")).into())
        }
    }
}

async fn requester_in(ctx: &Ctx, place: &Place, chosen: Option<String>) -> Result<Option<String>, Error> {
    let db = db_of(ctx)?;
    let owner = one(
        db,
        "SELECT r.user_id FROM account_user_roles r JOIN users u ON u.account_id = r.account_id AND u.id = r.user_id WHERE r.account_id = $1 AND r.built_in = 'owner' AND u.deactivated_at IS NULL ORDER BY u.created_at, u.id LIMIT 1",
        &[text(&place.account_id)],
    )
    .await?;
    for user_id in [chosen, owner.and_then(|r| r.str("user_id"))].into_iter().flatten() {
        let access = user_access(db, place, &user_id).await?;
        if access.is_some_and(|a| a.may(MODULE, RoleAction::View)) {
            return Ok(Some(user_id));
        }
    }
    Ok(None)
}

fn state_of(pairs: Vec<(&str, Value)>) -> State {
    pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()
}

async fn auto_create(deps: Arc<Deps>, _input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = require_sub_account(&ctx)?;
    let db = db_of(&ctx)?;
    let settings = one(
        db,
        "SELECT s.requester_id FROM report_settings s JOIN sub_accounts c ON c.account_id = s.account_id AND c.id = $2
          WHERE s.account_id = $1 AND s.id = $1 AND s.auto_create AND s.switched_on_at <= c.created_at",
        &[text(&place.account_id), text(&place.sub_account_id)],
    )
    .await?;
    let Some(settings) = settings else { return Ok(kept(&ctx, json!({ "scheduleId": null }))) };
    let made = one(
        db,
        "SELECT id FROM report_schedules WHERE account_id = $1 AND sub_account_id = $2 AND auto IS TRUE ORDER BY created_at LIMIT 1",
        &[text(&place.account_id), text(&place.sub_account_id)],
    )
    .await?;
    if let Some(made) = made {
        return Ok(kept(&ctx, json!({ "scheduleId": made.string("id") })));
    }
    let requester = requester_in(&ctx, &place, settings.str("requester_id")).await?;
    let zone = zone_of(&ctx, &place).await?;
    let rule = json!({ "rule": AUTO_RULE, "timeZone": zone, "startsOn": date_of(ctx.now(), &zone).to_string(), "startsAt": AUTO_AT });
    let report_id = new_id();
    let sections = to_sections(&ctx, &deps, LIBRARY_SECTIONS.get(AUTO_LIBRARY).map_or(&[][..], Vec::as_slice), &[], false).await?;
    let report = insert(
        db,
        &REPORT,
        &place.account_id,
        Some(&place.sub_account_id),
        &report_id,
        &state_of(vec![
            ("name", json!(AUTO_NAME)),
            ("ownerId", requester.clone().map_or(Value::Null, Value::String)),
            ("sections", Value::Array(sections)),
            ("period", json!({ "preset": "last-week" })),
            ("compare", json!(true)),
            ("shares", json!([])),
        ]),
    )
    .await?;
    log_line(&ctx, &REPORT, &report_id, None, (&report.state, report.version), None);
    let status = if requester.is_none() { "needs-owner" } else { "active" };
    let next_run_at = if status == "active" { next_run(&rule, ctx.now())? } else { None };
    let id = new_id();
    let state = state_of(vec![
        ("reportId", json!(report_id)),
        ("rule", rule),
        ("recipients", json!({ "userIds": [], "emails": [], "admins": true })),
        ("clients", Value::Null),
        ("clientIds", Value::Null),
        ("status", json!(status)),
        ("requesterId", requester.map_or(Value::Null, Value::String)),
        ("unsubscribed", json!([])),
        ("nextRunAt", next_run_at.clone().map_or(Value::Null, Value::String)),
        ("byAccount", json!(true)),
        ("parentId", Value::Null),
        ("auto", json!(true)),
    ]);
    let schedule = insert(db, &SCHEDULE, &place.account_id, Some(&place.sub_account_id), &id, &state).await?;
    log_line(&ctx, &SCHEDULE, &id, None, (&schedule.state, schedule.version), None);
    if status == "active" {
        keep_run(&ctx, &id, next_run_at.as_deref(), None, false).await?;
    }
    Ok(json!({ "scheduleId": id }))
}

fn one_or_all() -> Schema {
    z::object([("clientId", ID.clone().optional()), ("id", ID.clone().optional()), ("all", z::literal(true).optional())])
}

pub fn tools(deps: &Arc<Deps>) -> Vec<Tool> {
    let perm = |action| Permission { module: MODULE, action };
    vec![
        record_tool(Tool {
            name: "reports.schedules.pause",
            title: "Pause Sub-accounts' scheduled reports",
            description: "From the Account: pauses one Sub-account's report schedule (clientId and id, from reports.schedules.list with wholeAccount), or every active one you may change in every Sub-account you reach (all). Each is paused as reports.schedules.update does in its Sub-account, with your Role there; one you may only view, or in a paused Sub-account, is skipped and counted. A schedule waiting for a new owner is not paused. One undo resumes every schedule the call paused.",
            input: one_or_all(),
            output: changed_schema(),
            scope: ToolScope::Account,
            tables: vec![SCHEDULE.table],
            action_class: ActionClass::Reversible,
            permission: perm(RoleAction::Edit),
            calls: Some(Calls::Only(vec![UPDATE])),
            copy: configuration(),
            examples: vec![json!({ "clientId": EXAMPLE_ID, "id": EXAMPLE_ID }), json!({ "all": true })],
            handler: using(deps, pause),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "reports.schedules.resume",
            title: "Resume a Sub-account's scheduled report",
            description: "From the Account, resume one Sub-account's paused report schedule (clientId and id) or every paused schedule you may change (all). Each sends next at its repeat's next time. Resume all skips and counts schedules you may only view or whose Sub-account is paused. A schedule waiting for a new owner cannot be resumed. An Admin must take it over in its Sub-account using reports.schedules.update with takeOver set to true.",
            input: one_or_all(),
            output: changed_schema(),
            scope: ToolScope::Account,
            tables: vec![SCHEDULE.table],
            action_class: ActionClass::Reversible,
            permission: perm(RoleAction::Edit),
            calls: Some(Calls::Only(vec![UPDATE])),
            copy: configuration(),
            examples: vec![json!({ "clientId": EXAMPLE_ID, "id": EXAMPLE_ID }), json!({ "all": true })],
            handler: using(deps, resume),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "reports.schedules.settings.get",
            title: "Read the Sub-accounts' scheduled report settings",
            description: "The Account's settings for its Sub-accounts' scheduled reports: whether each new Sub-account gets a weekly report schedule of its own (autoCreate, off until switched on), and who switched it on, whose rights those schedules run with.",
            input: z::object(Vec::<(&str, Schema)>::new()),
            output: settings_schema(),
            scope: ToolScope::Account,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: perm(RoleAction::View),
            examples: vec![json!({})],
            handler: using(deps, settings_get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "reports.schedules.settings.update",
            title: "Change the Sub-accounts' scheduled report settings",
            description: "Switches on or off a weekly report schedule for each new Sub-account (autoCreate): every Sub-account made from then on (created, from a Snapshot, or by a Client plan sign-up) gets the library's attribution report, \"Weekly leads and revenue\", emailed every Monday at 08:00 in its time zone to its Owner and Admins as they are at each run, running with the rights of whoever switched it on. Sub-accounts made before are left as they are.",
            input: z::object([("autoCreate", z::boolean())]),
            output: settings_schema(),
            scope: ToolScope::Account,
            tables: vec![SETTINGS.table],
            action_class: ActionClass::Reversible,
            permission: perm(RoleAction::ManageSettings),
            copy: not_copied(),
            examples: vec![json!({ "autoCreate": true }), json!({ "autoCreate": false })],
            handler: using(deps, settings_update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "reports.schedules.auto-create",
            title: "Give a new Sub-account its weekly report schedule",
            description: "For the platform's event relay only, once a Sub-account is made: when it was made while the Account's setting was on (reports.schedules.settings.update) and the setting is on still, makes the library's attribution report, \"Weekly leads and revenue\", in the new Sub-account and schedules it every Monday at 08:00 in its time zone to its Owner and Admins as they are at each run, under its Brand, running with the rights of whoever switched the setting on (else the Account's Owner). One with neither waits for an Admin to take it over. Once per Sub-account.",
            input: event_job_input(),
            output: z::object([("scheduleId", ID.clone().nullable())]),
            tables: vec![SCHEDULE.table, REPORT.table],
            action_class: ActionClass::Reversible,
            principals: vec![PrincipalKind::System],
            permission: perm(RoleAction::Create),
            on_events: vec![CLIENT_CREATED],
            platform_calls: vec![CLIENT_READ],
            copy: not_copied(),
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": CLIENT_CREATED, "recordKind": "client", "recordId": EXAMPLE_ID })],
            handler: using(deps, auto_create),
            ..Tool::default()
        }),
    ]
}
