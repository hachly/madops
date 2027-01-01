// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use madops_base::bearer::credential_text;
use madops_base::context::{BusinessEventInput, CallResult, Ctx, OutsideOptions, kept};
use madops_base::db::{Db, database_now};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::ids::{new_id, random_uuid};
use madops_base::json::{iso_ms, normalize_numbers, num, same_value, stringify};
use madops_base::js::date_parse;
use madops_base::kit::approvals::withdraw_request;
use madops_base::kit::ingress::{Algorithm, Encoding};
use madops_base::kit::{self, ConnectionGate, NewProviderConnection, add_provider_connection, approval_look_at, find_provider_connection, input_json_schema, rotate_provider_secrets, signature_matches};
use madops_base::params;
use madops_base::record::access::user_sees_record;
use madops_base::record::state::{RecordUndoTarget, Restored, find_records};
use madops_base::record::tags::tags_by_ids;
use madops_base::record::{Place, acting_user, changed, db_of, invalid, not_found, one, place_of};
use madops_base::secrets::{PutSecret, secrets};
use madops_base::seams::engine::{self, LISTENER_EVENT, backoff, cancel_events, drop_trigger_listeners, take_due};
use madops_base::shared::js::{number, to_lower, trim as js_trim};
use madops_base::shared::money::format_currency_en;
use madops_base::shared::recurrence::LAST_DAY_WORDS;
use madops_base::shared::wall_clock::time_zone;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, IngressAddress, IngressRequest, Permission, RoleAction, RunsAs, SensitiveKind, Sensitivity, SignedIngress, Tool, ToolScope, UndoBy, UndoRule, VerifiedEvent, handler};
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};

use crate::agents::prompt::{business_zone, it_is};
use crate::agents::turn::for_channel;
use crate::assistant::agent::{EVERYDAY, not_offered};
use crate::gateway::{AgentRef, GatewayRequest, TurnAsk, reads_ai_cost};
use crate::items::{AiPlace, ai_place_of, in_place};
use crate::ports::{ModelMessage, ModelToolSpec};
use crate::refusals::js_slice;
use crate::routines::runner::{RunSubject, execute_run};
use crate::routines::store::{
    DUE_EVENT, HOOK_PROVIDER, HOOK_SECRET_PURPOSE, ROUTINE_KIND, RUN_KIND, RoutineRow, RunRow, SIGNATURE_HEADER, STEP_TOOL, due_key, due_tool_in, hook_secret, keep_listener, keep_schedule,
    model_calls, next_run_of, queue_run, queued_key, routine_by_hook, routine_row, routine_rows, routine_state, run_out, run_row, run_rows, spent_on, takeover_key, unanswered_key,
};
use crate::shapes::MODULE;
use crate::state::ai_of;
use crate::tools::connectors::{CONNECTOR_CALL, connected_specs};
use madops_base::json::object_of as obj;
use crate::agents::store::ids_of as strings_of;

pub const HOOK_PATH: &str = "/hooks/routines/:hookId";
const ACCOUNT_GRANT_STATE: &str = "grants.account.state";
const BACK_FROM_TRASH: &str = "Brought back from the trash; resume it to run again.";
const SPONSOR_LEFT: &str = "The person who set it up no longer works here; an Admin must take it over.";
const LOST_AFTER_MS: i64 = 60 * 60_000;
const LOST: &str = "It was cut off partway by a problem on our side. What it had done by then stands and is in the Activity log.";
const NO_TIME_LEFT: &str = "This schedule has no time left to run; give one that repeats from now on.";

fn connections() -> ConnectionGate {
    ConnectionGate { add: "public.ai_connection_add".into(), change: "public.ai_connection_change".into() }
}

fn money(micros: f64, currency: &str) -> Result<String, Error> {
    format_currency_en(micros / 1_000_000.0, currency).ok_or_else(|| Error::other(format!("Invalid currency code : {currency}")))
}

fn has_webhook(row: &RoutineRow) -> bool {
    row.triggers.as_array().into_iter().flatten().any(|t| t["kind"] == "webhook")
}

fn hex_secret() -> String {
    let mut bytes = [0u8; 32];
    rand::fill(&mut bytes[..]);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn version_of(row: &RoutineRow) -> i64 {
    number(&row.version) as i64
}

async fn grant_of(ctx: &Ctx, id: &str) -> Result<Option<Value>, Error> {
    let tool = if ctx.tenant.principal.kind != PrincipalKind::System {
        "grants.get"
    } else if ctx.tenant.sub_account_id.is_none() {
        ACCOUNT_GRANT_STATE
    } else {
        "grants.state"
    };
    match ctx.tools().call(tool, json!({ "id": id })).await? {
        CallResult::Ok { data, .. } => Ok(Some(data)),
        CallResult::Err(error) if error.code == ErrorCode::NotFound => Ok(None),
        CallResult::Err(error) => Err(error.into()),
    }
}

async fn is_admin(ctx: &Ctx) -> Result<bool, Error> {
    ctx.services.may_do(MODULE, RoleAction::ManageSettings).await
}

fn is_sponsor(ctx: &Ctx, row: &RoutineRow) -> bool {
    acting_user(&ctx.tenant).as_deref() == Some(row.sponsor_id.as_str())
}

async fn sponsor_or_admin(ctx: &Ctx, row: &RoutineRow, verb: &str) -> Result<(), Error> {
    if is_sponsor(ctx, row) || is_admin(ctx).await? {
        return Ok(());
    }
    Err(ToolError::forbidden(format!("Only the person who set up this Routine, or an Admin, may {verb} it; an Admin could.")).into())
}

fn sponsor_only(ctx: &Ctx, row: &RoutineRow, verb: &str) -> Result<(), Error> {
    if is_sponsor(ctx, row) {
        return Ok(());
    }
    Err(ToolError::forbidden(format!(
        "Only the person who set up this Routine may {verb}: it runs under their Grant. Take it over first, or give it a new Grant of your own as you change it."
    ))
    .into())
}

async fn visible_routine(ctx: &Ctx, id: &str) -> Result<RoutineRow, Error> {
    let row = routine_row(db_of(ctx)?, &ai_place_of(&ctx.tenant), id, false, false).await?.ok_or_else(not_found)?;
    if !is_sponsor(ctx, &row) && !is_admin(ctx).await? {
        return Err(not_found().into());
    }
    Ok(row)
}

async fn routine_here(ctx: &Ctx, id: &str) -> Result<RoutineRow, Error> {
    Ok(routine_row(db_of(ctx)?, &ai_place_of(&ctx.tenant), id, true, false).await?.ok_or_else(not_found)?)
}

async fn routine_out(ctx: &Ctx, row: &RoutineRow) -> Result<Value, Error> {
    let ai = ai_of(ctx)?;
    let db = db_of(ctx)?;
    let place = ai_place_of(&ctx.tenant);
    let grant = grant_of(ctx, &row.grant_id).await?;
    let here = one(
        db,
        &format!("SELECT sum(cost_micros)::text AS spent, max(currency) AS currency FROM ai_routine_runs WHERE {} AND account_id = $2 AND routine_id = $3", in_place(1)),
        params![place.sub_account_id.clone(), &place.account_id, &row.id],
    )
    .await?;
    let field = |key: &str| grant.as_ref().map_or(Value::Null, |g| g.get(key).cloned().unwrap_or(Value::Null));
    let cap = field("spendingCap");
    let currency = here.as_ref().and_then(|r| r.str("currency")).or_else(|| cap["currency"].as_str().map(str::to_owned)).unwrap_or_else(|| "USD".to_owned());
    let secret = hook_secret(db, row.hook_secret_id.as_deref()).await?;
    let webhook = match (&row.hook_id, &secret) {
        (Some(hook_id), Some(secret)) if has_webhook(row) => {
            json!({ "id": hook_id, "url": format!("{}{}", ai.platform.settings()?.hook_base, HOOK_PATH.replace(":hookId", hook_id)), "secret": secret })
        }
        _ => Value::Null,
    };
    let tools: Vec<String> = strings_of(&field("tools")).into_iter().filter(|t| t != STEP_TOOL).collect();
    let spent = spent_on(db, &place, &row.grant_id).await?;
    let grant_out = json!({
        "id": row.grant_id,
        "tools": tools,
        "spendingCap": cap,
        "spent": { "amountMicros": num(spent), "currency": currency },
        "expiresAt": field("expiresAt"),
        "sendLimit": field("sendLimit").as_str().unwrap_or("inherit"),
        "approvals": field("approvals").as_str().unwrap_or("ask"),
        "status": field("status").as_str().unwrap_or("ended"),
    });
    let spent_here = if reads_ai_cost(ctx).await? {
        json!({ "amountMicros": num(here.as_ref().and_then(|r| r.str("spent")).map_or(0.0, |s| number(&s))), "currency": currency })
    } else {
        Value::Null
    };
    Ok(json!({
        "id": row.id,
        "name": row.name,
        "task": row.task,
        "schedule": row.schedule,
        "triggers": row.triggers,
        "webhook": webhook,
        "grant": grant_out,
        "sponsorId": row.sponsor_id,
        "status": row.status,
        "pausedReason": row.paused_reason,
        "nextRunAt": row.next_run_at,
        "spent": spent_here,
    }))
}

async fn run_shown(ctx: &Ctx, row: &RunRow) -> Result<Value, Error> {
    let mut out = run_out(row);
    if reads_ai_cost(ctx).await? {
        return Ok(out);
    }
    out["cost"] = Value::Null;
    if let Some(calls) = out["toolCalls"].as_array_mut() {
        for call in calls {
            call["cost"] = Value::Null;
        }
    }
    Ok(out)
}

async fn save(ctx: &Ctx, before: &RoutineRow, mut next: RoutineRow, deleted: Option<bool>) -> Result<RoutineRow, Error> {
    let db = db_of(ctx)?;
    let place = ai_place_of(&ctx.tenant);
    let deleted_at = match deleted {
        None => before.deleted_at.clone(),
        Some(true) => Some(iso_ms(ctx.now())),
        Some(false) => None,
    };
    let version = version_of(before) + 1;
    db.query(
        &format!(
            "UPDATE ai_routines SET name = $4, task = $5, schedule = $6::jsonb, triggers = $7::jsonb, sponsor_id = $8, grant_id = $9, status = $10, paused_reason = $11, paused_for = $12,
              hook_id = $13, hook_connection_id = $14, hook_secret_id = $15, deleted_at = $16, version = $17
        WHERE {} AND account_id = $2 AND id = $3",
            in_place(1)
        ),
        params![
            place.sub_account_id.clone(),
            &place.account_id,
            &before.id,
            &next.name,
            &next.task,
            stringify(&next.schedule),
            stringify(&next.triggers),
            &next.sponsor_id,
            &next.grant_id,
            &next.status,
            next.paused_reason.clone(),
            next.paused_for.clone(),
            next.hook_id.clone(),
            next.hook_connection_id.clone(),
            next.hook_secret_id.clone(),
            deleted_at.clone(),
            version.to_string()
        ],
    )
    .await?;
    next.deleted_at = deleted_at;
    next.version = version.to_string();
    changed(ctx, ROUTINE_KIND, &before.id, Some((&Value::Object(routine_state(before)), version_of(before))), (&Value::Object(routine_state(&next)), version));
    keep_listener(db, &next.id, &next.triggers, &next.status, next.deleted_at.is_some(), &next.grant_id, &next.sponsor_id).await?;
    Ok(next)
}

async fn schedule_kept(ctx: &Ctx, row: &RoutineRow, from: Option<i64>) -> Result<Option<String>, Error> {
    keep_schedule(ctx, &row.id, &row.schedule, &row.status, from).await
}

async fn pause(ctx: &Ctx, row: &RoutineRow, why: &str, reason: &str) -> Result<RoutineRow, Error> {
    let mut next = row.clone();
    next.status = "paused".into();
    next.paused_for = Some(why.to_owned());
    next.paused_reason = Some(reason.to_owned());
    let saved = save(ctx, row, next, None).await?;
    schedule_kept(ctx, &saved, None).await?;
    if why == "sponsor" {
        let data = json!({
            "routineId": row.id,
            "attention": {
                "key": takeover_key(&row.id),
                "kind": "ai-routine",
                "title": format!("Take over the Routine '{}'", row.name),
                "detail": "The person who set it up no longer works here",
                "fix": { "label": "Take it over", "tool": "routines.takeover", "input": { "id": row.id }, "url": null },
                "about": { "kind": ROUTINE_KIND, "id": row.id },
                "right": { "module": MODULE, "action": "manage-settings" },
            },
        });
        ctx.activity.event(BusinessEventInput { record_kind: Some(ROUTINE_KIND.into()), record_id: Some(row.id.clone()), ..BusinessEventInput::new("ai.routine.paused", obj(data)) });
    }
    Ok(saved)
}

async fn grant_made(ctx: &Ctx, routine_id: &str, grant: &Value, path: &str) -> Result<Result<Value, ToolError>, Error> {
    let mut input = Map::new();
    input.insert("clientId".into(), json!(format!("routine:{routine_id}")));
    match ai_place_of(&ctx.tenant).sub_account_id {
        None => input.insert("accountScope".into(), json!(true)),
        Some(sub) => input.insert("subAccountIds".into(), json!([sub])),
    };
    input.insert("access".into(), json!("full"));
    let mut tools: Vec<String> = Vec::new();
    for name in strings_of(&grant["tools"]).into_iter().filter(|t| t != STEP_TOOL).chain([STEP_TOOL.to_owned()]) {
        if !tools.contains(&name) {
            tools.push(name);
        }
    }
    input.insert("tools".into(), json!(tools));
    for key in ["spendingCap", "expiresAt", "sendLimit", "approvals"] {
        if let Some(v) = grant.get(key) {
            input.insert(key.into(), v.clone());
        }
    }
    match ctx.tools().call("grants.create", Value::Object(input)).await? {
        CallResult::Ok { data, .. } => Ok(Ok(data)),
        CallResult::Err(mut error) => {
            if let Some(fields) = error.fields.as_mut() {
                for f in fields.iter_mut() {
                    f.path = format!("{path}.{}", f.path);
                }
            }
            Ok(Err(error))
        }
    }
}

async fn make_grant(ctx: &Ctx, routine_id: &str, grant: &Value, path: &str) -> Result<Value, Error> {
    grant_made(ctx, routine_id, grant, path).await?.map_err(Error::from)
}

async fn insert_run(ctx: &Ctx, row: &RoutineRow, cause: &Value, status: &str, reason: Option<&str>, at: Option<(String, i64)>) -> Result<String, Error> {
    let place = ai_place_of(&ctx.tenant);
    let (id, started_at) = at.unwrap_or_else(|| (new_id(), ctx.now()));
    db_of(ctx)?
        .query(
            "INSERT INTO ai_routine_runs (sub_account_id, account_id, id, routine_id, grant_id, started_at, ended_at, status, cause, reason)
       VALUES ($1, $2, $3, $4, $5, to_timestamp($6 / 1000.0), $7, $8, $9::jsonb, $10)",
            params![
                place.sub_account_id.clone(),
                &place.account_id,
                &id,
                &row.id,
                &row.grant_id,
                started_at.to_string(),
                if status == "running" { None } else { Some(iso_ms(ctx.now())) },
                status,
                stringify(cause),
                reason
            ],
        )
        .await?;
    Ok(id)
}

fn outcome(status: &str, reason: Option<&str>, tool_calls: Value, cost_micros: Value, currency: Value) -> Value {
    json!({ "status": status, "reason": reason, "summary": "", "toolCalls": tool_calls, "costMicros": cost_micros, "currency": currency })
}

async fn finish(ctx: &Ctx, row: &RoutineRow, run_id: &str, outcome: &Value, looked: Option<&Value>) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let place = ai_place_of(&ctx.tenant);
    let status = outcome["status"].as_str().unwrap_or_default();
    let reason = outcome["reason"].as_str();
    let waits = if status == "waiting" { outcome.get("resume").filter(|r| r.is_object()) } else { None };
    let again = matches!((waits, looked), (Some(w), Some(l)) if l["approvalId"] == w["approvalId"]);
    let tries = waits.and_then(|w| w["tries"].as_i64());
    let held = waits.map(|w| {
        let mut h = w.clone();
        h["looks"] = json!(if again { looked.map_or(0, |l| l["looks"].as_i64().unwrap_or(0)) + 1 } else { 0 });
        h
    });
    if let Some(looked) = looked {
        if let Some(asked) = looked["approvalId"].as_str().filter(|asked| held.as_ref().is_none_or(|h| h["approvalId"] != *asked)) {
            let why = if status == "done" {
                "The run it was asked for finished without it.".to_owned()
            } else {
                format!("The run it was asked for {} without it: {}", if status == "waiting" { "went on" } else { "stopped" }, reason.unwrap_or(status))
            };
            withdraw_request(db, asked, &why).await?;
        }
    }
    db.query(
        &format!(
            "UPDATE ai_routine_runs SET status = $4, ended_at = $5, reason = $6, summary = $7, tool_calls = $8::jsonb, cost_micros = $9, currency = $10, resume = $11::jsonb
        WHERE {} AND account_id = $2 AND id = $3",
            in_place(1)
        ),
        params![
            place.sub_account_id.clone(),
            &place.account_id,
            run_id,
            status,
            if held.is_none() { Some(iso_ms(ctx.now())) } else { None },
            reason,
            outcome["summary"].as_str().unwrap_or_default(),
            stringify(&outcome["toolCalls"]),
            stringify(&outcome["costMicros"]),
            outcome["currency"].as_str().unwrap_or_default(),
            held.as_ref().map(stringify)
        ],
    )
    .await?;
    if let Some(held) = &held {
        let at = match tries {
            Some(tries) => ctx.now() + (backoff(tries, None) * 1000.0) as i64,
            None => approval_look_at(held["looks"].as_i64().unwrap_or(0), ctx.now()),
        };
        queue_run(ctx, run_id, at, None).await?;
        if again || tries.is_some_and(|tries| tries > 1) {
            ctx.activity.keep();
            return Ok(());
        }
    }
    let ran = run_row(db, &place, run_id, false).await?;
    let mut state = Map::new();
    state.insert("routineId".into(), json!(row.id));
    if let Some(ran) = &ran {
        let mut shown = run_out(ran);
        shown["cost"] = Value::Null;
        if let Some(calls) = shown["toolCalls"].as_array_mut() {
            for call in calls {
                call["cost"] = Value::Null;
            }
        }
        state.extend(obj(shown));
    }
    changed(ctx, RUN_KIND, run_id, None, (&Value::Object(state), 1));
    if outcome["sponsorGone"] == true {
        pause(ctx, row, "sponsor", SPONSOR_LEFT).await?;
        return Ok(());
    }
    if tries.is_some() {
        return Ok(());
    }
    let body = if status == "done" {
        let summary = outcome["summary"].as_str().unwrap_or_default();
        summary.to_owned()
    } else if let Some(held) = &held {
        match held["asks"].as_str() {
            Some(asks) => format!("{asks}. Approve or reject it in Approvals."),
            None => "Approve its next model call, past its spending cap, in Approvals".to_owned(),
        }
    } else {
        [reason.unwrap_or_default(), outcome["summary"].as_str().unwrap_or_default()].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" ")
    };
    let title = if status == "done" {
        format!("Routine '{}' finished", row.name)
    } else if held.is_some() {
        format!("Routine '{}' is waiting for approval", row.name)
    } else {
        format!("Routine '{}' did not finish", row.name)
    };
    let mut data = json!({ "routineId": row.id, "status": status, "notify": { "userIds": [row.sponsor_id], "kind": "workflow", "title": title, "body": js_slice(&for_channel(&body, "email"), 2_000), "recordId": row.id, "recordKind": "routine" } });
    if outcome["unanswered"] == true {
        data["attention"] = json!({
            "key": unanswered_key(&row.id),
            "kind": "ai-routine",
            "title": title,
            "detail": body,
            "fix": { "label": "Run it again", "tool": "routines.run", "input": { "id": row.id }, "url": null },
            "about": { "kind": ROUTINE_KIND, "id": row.id },
            "right": { "module": MODULE, "action": "create" },
        });
    } else if status == "done" {
        data["attentionResolved"] = json!(unanswered_key(&row.id));
    }
    ctx.activity.event(BusinessEventInput { record_kind: Some(RUN_KIND.into()), record_id: Some(run_id.to_owned()), ..BusinessEventInput::new("ai.routine.ran", obj(data)) });
    Ok(())
}

fn stopped(row: &RoutineRow, grant: Option<&Value>) -> Option<(&'static str, String)> {
    let status = grant.map(|g| g["status"].as_str().unwrap_or_default());
    match status {
        None | Some("ended") => Some(("sponsor", SPONSOR_LEFT.to_owned())),
        Some("revoked") => Some(("grant", format!("Its Grant was revoked, so it no longer runs. Give '{}' a new Grant to run it again.", row.name))),
        Some("expired") => Some((
            "grant",
            format!("Its Grant expired on {}. Renew it (give '{}' a new Grant) to run it again.", grant.and_then(|g| g["expiresAt"].as_str()).unwrap_or("its end date"), row.name),
        )),
        _ => None,
    }
}

async fn perform(ctx: &Ctx, row: &RoutineRow, cause: &Value, queued: Option<String>, check_grant: bool, resume: Option<Value>) -> Result<Option<String>, Error> {
    if check_grant {
        let grant = grant_of(ctx, &row.grant_id).await?;
        if let Some((why, reason)) = stopped(row, grant.as_ref()) {
            if why == "sponsor" {
                if let (Some(queued), Some(resume)) = (&queued, &resume) {
                    let ended = outcome("stopped", Some(&reason), resume["toolCalls"].clone(), resume["costMicros"].clone(), resume["currency"].clone());
                    finish(ctx, row, queued, &ended, Some(resume)).await?;
                }
                if row.paused_for.as_deref() != Some("sponsor") {
                    pause(ctx, row, "sponsor", &reason).await?;
                } else if !ctx.activity.recorded() {
                    ctx.activity.keep();
                }
                return Ok(if resume.is_some() { queued } else { None });
            }
            let run_id = match queued {
                Some(id) => id,
                None => insert_run(ctx, row, cause, "refused", Some(&reason), None).await?,
            };
            let from = |key: &str, none: Value| resume.as_ref().map_or(none, |r| r[key].clone());
            let ended = outcome("refused", Some(&reason), from("toolCalls", json!([])), from("costMicros", json!(0)), from("currency", json!("USD")));
            finish(ctx, row, &run_id, &ended, resume.as_ref()).await?;
            if row.status == "active" {
                pause(ctx, row, "grant", &reason).await?;
            }
            return Ok(Some(run_id));
        }
    }
    let started_at = ctx.now();
    let run_id = queued.clone().unwrap_or_else(new_id);
    queue_run(ctx, &run_id, started_at + LOST_AFTER_MS, Some(&json!({ "routineId": row.id, "cause": cause, "startedAt": started_at }))).await?;
    let place = ai_place_of(&ctx.tenant);
    let platform = ai_of(ctx)?.platform.clone();
    let subject = RunSubject {
        account_id: place.account_id.clone(),
        sub_account_id: place.sub_account_id.clone(),
        routine_id: row.id.clone(),
        name: row.name.clone(),
        task: row.task.clone(),
        sponsor_id: row.sponsor_id.clone(),
        grant_id: row.grant_id.clone(),
        run_id: run_id.clone(),
        cause: cause.clone(),
    };
    let given = resume.clone();
    let began = run_id.clone();
    let ran = ctx
        .services
        .outside(
            Box::new(move |_tools| Box::pin(async move { Ok(json!({ "runId": began, "ended": execute_run(&platform, &subject, given.as_ref()).await? })) })),
            Some(OutsideOptions {
                limit_seconds: None,
                again: Err("a Routine's run asks its model and runs the tools it picks under new operation ids each time, so run again it could act twice".to_owned()),
            }),
        )
        .await;
    let watched = run_id;
    if cause["kind"] == "manual" {
        drop_watch_if_nothing_stands(ctx, &watched);
    }
    let ran = ran?;
    let run_id = ran["runId"].as_str().unwrap_or(&watched).to_owned();
    for id in [&watched, &run_id] {
        cancel_events(db_of(ctx)?, &queued_key(id)).await?;
    }
    if queued.is_none() {
        insert_run(ctx, row, cause, "running", None, Some((run_id.clone(), started_at))).await?;
    }
    finish(ctx, row, &run_id, &ran["ended"], resume.as_ref()).await?;
    Ok(Some(run_id))
}

fn drop_watch_if_nothing_stands(ctx: &Ctx, run_id: &str) {
    let (place, run_id) = (ai_place_of(&ctx.tenant), run_id.to_owned());
    ctx.keep(Box::new(move |db| {
        Box::pin(async move {
            if run_row(&db, &place, &run_id, false).await?.is_none() && model_calls(&db, &place, &run_id).await?.1.is_none() {
                cancel_events(&db, &queued_key(&run_id)).await?;
            }
            Ok(())
        })
    }));
}

async fn close_lost(ctx: &Ctx, run_id: &str, run: Option<RunRow>, begun: &Value) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let place = ai_place_of(&ctx.tenant);
    let answer = json!({ "runId": run_id });
    let row = routine_row(db, &place, begun["routineId"].as_str().unwrap_or_default(), false, true).await?;
    let Some(row) = row.filter(|_| run.as_ref().is_none_or(|r| r.status == "running")) else { return Ok(kept(ctx, answer)) };
    let (spent, last_at) = model_calls(db, &place, run_id).await?;
    if let Some(next) = last_at.map(|at| at + LOST_AFTER_MS).filter(|next| *next > ctx.now()) {
        queue_run(ctx, run_id, next, Some(begun)).await?;
        return Ok(kept(ctx, answer));
    }
    let ended = match run {
        Some(run) => outcome("failed", Some(LOST), run.tool_calls, num(spent.max(number(&run.cost_micros))), json!(run.currency)),
        None => {
            insert_run(ctx, &row, &begun["cause"], "running", None, Some((run_id.to_owned(), begun["startedAt"].as_i64().unwrap_or_else(|| ctx.now())))).await?;
            outcome("failed", Some(LOST), json!([]), num(spent), json!("USD"))
        }
    };
    finish(ctx, &row, run_id, &ended, None).await?;
    Ok(answer)
}

async fn on_tag(ctx: &Ctx, input: &Value) -> Result<Option<String>, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let data = &input["data"];
    let routine_id = data["routineId"].as_str();
    let tag = data["options"]["tag"].as_str().filter(|t| !js_trim(t).is_empty()).map(|t| js_trim(t).to_owned());
    let row = match routine_id {
        Some(id) => routine_row(db, &AiPlace::from(&place), id, false, false).await?,
        None => None,
    };
    let (Some(row), Some(tag), Some(record_id)) = (row, tag, input["recordId"].as_str()) else { return Ok(None) };
    if row.status != "active" {
        return Ok(None);
    }
    let same = |name: &str| to_lower(js_trim(name)) == to_lower(&tag);
    if !row.triggers.as_array().into_iter().flatten().any(|t| t["kind"] == "tag-added" && same(t["tag"].as_str().unwrap_or_default())) {
        return Ok(None);
    }
    let found = find_records(db, &place, &[record_id.to_owned()], false).await?;
    let Some(record) = found.get(record_id).filter(|r| r.deleted_at.is_none()) else { return Ok(None) };
    if !tags_by_ids(db, &place, &record.tag_ids, false).await?.iter().any(|t| same(&t.name)) {
        return Ok(None);
    }
    if !user_sees_record(db, &place, &row.sponsor_id, record.owner_id.as_deref(), &record.follower_ids).await? {
        return Ok(None);
    }
    let event_id = data["facts"]["eventId"].as_str().or(input["eventId"].as_str()).unwrap_or_default().to_owned();
    let ran = one(
        db,
        &format!("SELECT id::text FROM ai_routine_runs WHERE {} AND account_id = $2 AND routine_id = $3 AND cause -> 'input' ->> 'eventId' = $4 LIMIT 1", in_place(1)),
        params![&place.sub_account_id, &place.account_id, &row.id, &event_id],
    )
    .await?;
    if ran.is_some() {
        return Ok(None);
    }
    let what = if record.kind == "contact" { "a Contact".to_owned() } else { format!("a Record ({})", record.kind) };
    let cause = json!({
        "kind": "event",
        "detail": format!("The tag '{tag}' was added to {what}"),
        "recordId": record.id,
        "input": { "tag": tag, "recordKind": record.kind, "recordId": record.id, "eventId": event_id },
    });
    perform(ctx, &row, &cause, None, true, None).await
}

fn routine_input(input: &Value) -> &str {
    input["id"].as_str().unwrap_or_default()
}

fn check_schedule(schedule: &Value, now: i64) -> Result<(), Error> {
    if !schedule.is_null() && next_run_of(schedule, now)?.is_none() {
        return Err(invalid("schedule", NO_TIME_LEFT).into());
    }
    Ok(())
}

async fn routines_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let ai = ai_of(&ctx)?;
    ai.gateway.require_feature(&ctx, "routines").await?;
    let Some(sponsor_id) = acting_user(&ctx.tenant) else {
        return Err(ToolError::forbidden("A Routine works for a person: only a User, or an agent acting for one, sets one up.").into());
    };
    let schedule = input.get("schedule").cloned().unwrap_or(Value::Null);
    check_schedule(&schedule, ctx.now())?;
    let id = new_id();
    let grant = make_grant(&ctx, &id, &input["grant"], "grant").await?;
    let place = ai_place_of(&ctx.tenant);
    let db = db_of(&ctx)?;
    db.query(
        "INSERT INTO ai_routines (sub_account_id, account_id, id, name, task, schedule, triggers, sponsor_id, grant_id, status, created_at)
         VALUES ($1, $2, $3, $4, $5, $6::jsonb, '[]'::jsonb, $7, $8, 'active', to_timestamp($9 / 1000.0))",
        params![
            place.sub_account_id.clone(),
            &place.account_id,
            &id,
            input["name"].as_str().unwrap_or_default(),
            input["task"].as_str().unwrap_or_default(),
            stringify(&schedule),
            &sponsor_id,
            grant["id"].as_str().unwrap_or_default(),
            ctx.now().to_string()
        ],
    )
    .await?;
    let Some(row) = routine_row(db, &place, &id, false, false).await? else { return Err(Error::other("the Routine just made is missing")) };
    changed(&ctx, ROUTINE_KIND, &id, None, (&Value::Object(routine_state(&row)), 1));
    schedule_kept(&ctx, &row, None).await?;
    let now = routine_row(db, &place, &id, false, false).await?.unwrap_or(row);
    routine_out(&ctx, &now).await
}

async fn routines_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = routine_here(&ctx, routine_input(&input)).await?;
    let grant = input.get("grant");
    match grant {
        None => sponsor_only(&ctx, &row, "change it without giving it a new Grant")?,
        Some(_) => sponsor_or_admin(&ctx, &row, "change").await?,
    }
    check_schedule(input.get("schedule").unwrap_or(&Value::Null), ctx.now())?;
    let mut next = row.clone();
    let mut patched = false;
    if let Some(name) = input["name"].as_str().filter(|n| *n != row.name) {
        next.name = name.to_owned();
        patched = true;
    }
    if let Some(task) = input["task"].as_str().filter(|t| *t != row.task) {
        next.task = task.to_owned();
        patched = true;
    }
    if let Some(schedule) = input.get("schedule").filter(|s| stringify(s) != stringify(&row.schedule)) {
        next.schedule = schedule.clone();
        patched = true;
    }
    if let Some(grant) = grant {
        let mut grant = grant.clone();
        if let (None, Some(old)) = (grant.get("approvals"), grant_of(&ctx, &row.grant_id).await?) {
            grant["approvals"] = old["approvals"].clone();
        }
        let made = make_grant(&ctx, &row.id, &grant, "grant").await?;
        if let CallResult::Err(error) = ctx.tools().call("grants.revoke", json!({ "id": row.grant_id })).await? {
            if error.code != ErrorCode::NotFound {
                return Err(error.into());
            }
        }
        next.grant_id = made["id"].as_str().unwrap_or_default().to_owned();
        next.sponsor_id = acting_user(&ctx.tenant).unwrap_or_else(|| row.sponsor_id.clone());
        if row.paused_for.as_deref() == Some("grant") {
            next.status = "active".into();
            next.paused_for = None;
            next.paused_reason = None;
        }
        patched = true;
    }
    if !patched {
        let out = routine_out(&ctx, &row).await?;
        return Ok(kept(&ctx, out));
    }
    let saved = save(&ctx, &row, next, None).await?;
    schedule_kept(&ctx, &saved, None).await?;
    let now = routine_row(db_of(&ctx)?, &ai_place_of(&ctx.tenant), &row.id, false, false).await?.unwrap_or(saved);
    routine_out(&ctx, &now).await
}

async fn routines_triggers_set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = routine_here(&ctx, routine_input(&input)).await?;
    sponsor_only(&ctx, &row, "change what starts it")?;
    let db = db_of(&ctx)?;
    let mut triggers: Vec<Value> = Vec::new();
    for t in input["triggers"].as_array().into_iter().flatten() {
        if !triggers.iter().any(|x| stringify(x) == stringify(t)) {
            triggers.push(t.clone());
        }
    }
    let wants_hook = triggers.iter().any(|t| t["kind"] == "webhook");
    let mut next = row.clone();
    let mut patched = false;
    let triggers = Value::Array(triggers);
    if stringify(&triggers) != stringify(&row.triggers) {
        next.triggers = triggers;
        patched = true;
    }
    if wants_hook && row.hook_id.is_none() {
        let hook_id = random_uuid();
        let secret = hex_secret();
        next.hook_id = Some(hook_id.clone());
        next.hook_connection_id = Some(
            add_provider_connection(db, &NewProviderConnection { id: None, provider: HOOK_PROVIDER.into(), reference: hook_id, secrets: vec![secret.clone()] }, Some(&connections())).await?,
        );
        next.hook_secret_id = Some(secrets::put(db, PutSecret { purpose: HOOK_SECRET_PURPOSE.into(), value: secret, sub_account_id: None }).await?);
        patched = true;
    }
    if !patched {
        let out = routine_out(&ctx, &row).await?;
        return Ok(kept(&ctx, out));
    }
    let saved = save(&ctx, &row, next, None).await?;
    routine_out(&ctx, &saved).await
}

async fn routines_webhook_rotate(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = routine_here(&ctx, routine_input(&input)).await?;
    sponsor_only(&ctx, &row, "change what starts it")?;
    let (Some(_), Some(connection_id), true) = (&row.hook_id, &row.hook_connection_id, has_webhook(&row)) else {
        return Err(invalid("id", "This Routine has no webhook trigger, so it has no secret to rotate.").into());
    };
    let db = db_of(&ctx)?;
    let secret = hex_secret();
    if !rotate_provider_secrets(db, connection_id, std::slice::from_ref(&secret), Some(&connections())).await? {
        return Err(Error::other("the Routine's webhook connection is missing"));
    }
    let sealed = secrets::put(db, PutSecret { purpose: HOOK_SECRET_PURPOSE.into(), value: secret, sub_account_id: None }).await?;
    let mut next = row.clone();
    next.hook_secret_id = Some(sealed.clone());
    let saved = save(&ctx, &row, next, None).await?;
    ctx.activity.event(BusinessEventInput {
        record_kind: Some(ROUTINE_KIND.into()),
        record_id: Some(row.id.clone()),
        ..BusinessEventInput::new("routines.webhook.rotated", obj(json!({ "routineId": row.id, "hookSecretId": sealed })))
    });
    routine_out(&ctx, &saved).await
}

async fn routines_webhook_receive(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = ai_place_of(&ctx.tenant);
    let row = routine_by_hook(db_of(&ctx)?, &place, input["hookId"].as_str().unwrap_or_default()).await?;
    let Some(row) = row.filter(has_webhook) else { return Err(not_found().into()) };
    let payload = input["payload"].as_str().unwrap_or_default();
    let body = match serde_json::from_str::<Value>(payload) {
        Ok(parsed) => normalize_numbers(parsed),
        Err(_) => json!(payload),
    };
    let cause = json!({ "kind": "webhook", "detail": "A request to its webhook address", "recordId": null, "input": body });
    if row.status != "active" {
        let reason = row.paused_reason.clone().unwrap_or_else(|| "It is paused.".to_owned());
        let run_id = insert_run(&ctx, &row, &cause, "refused", Some(&reason), None).await?;
        finish(&ctx, &row, &run_id, &outcome("refused", Some(&reason), json!([]), json!(0), json!("USD")), None).await?;
        return Ok(json!({ "runId": run_id }));
    }
    let Some(run_id) = perform(&ctx, &row, &cause, None, false, None).await? else { return Err(Error::other("a webhook run always has an id")) };
    Ok(json!({ "runId": run_id }))
}

fn routines_webhook_receive_ingress() -> SignedIngress {
    SignedIngress {
        verify_all: None,
        verify: Arc::new(|input: Value, request: IngressRequest| {
            Box::pin(async move {
                let Some(platform) = crate::state::held_platform() else { return Ok(None) };
                let at_address = input["signature"] == "";
                let signed = if at_address { request.body.clone() } else { input["payload"].as_str().map(str::to_owned) };
                let signature = if at_address { request.headers.get(SIGNATURE_HEADER).cloned().unwrap_or_default() } else { input["signature"].as_str().unwrap_or_default().to_owned() };
                let Some(signed) = signed else { return Ok(None) };
                if signature.is_empty() {
                    return Ok(None);
                }
                let hook_id = input["hookId"].as_str().unwrap_or_default().to_owned();
                let found = platform.database.system(|db| async move { find_provider_connection(&db, HOOK_PROVIDER, &hook_id).await }).await?;
                let Some(found) = found else { return Ok(None) };
                if !signature_matches(&signed, &signature, &found.secrets, Algorithm::Sha256, Encoding::Hex) {
                    return Ok(None);
                }
                Ok(Some(VerifiedEvent {
                    connection_id: found.id,
                    account_id: found.account_id,
                    sub_account_id: found.sub_account_id,
                    event_id: request.headers.get("idempotency-key").cloned().unwrap_or_else(new_id),
                }))
            })
        }),
        replayed: None,
        quota: None,
        after_region_loss: None,
        address: Some(IngressAddress {
            path: HOOK_PATH,
            input: Arc::new(|params: &BTreeMap<String, String>, body: &Value| {
                let payload = match body {
                    Value::String(text) => text.clone(),
                    other => stringify(other),
                };
                json!({ "hookId": params.get("hookId").cloned().unwrap_or_default(), "payload": payload, "signature": "" })
            }),
            exists: None,
        }),
    }
}

async fn routines_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let admin = is_admin(&ctx).await?;
    let me = acting_user(&ctx.tenant);
    if !admin && me.is_none() {
        return Ok(json!({ "routines": [] }));
    }
    let found = routine_rows(db_of(&ctx)?, &ai_place_of(&ctx.tenant), if admin { None } else { me.as_deref() }, input["trash"] == true).await?;
    let mut routines = Vec::new();
    for row in &found {
        routines.push(routine_out(&ctx, row).await?);
    }
    Ok(json!({ "routines": routines }))
}

async fn routines_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = visible_routine(&ctx, routine_input(&input)).await?;
    let runs = run_rows(db_of(&ctx)?, &ai_place_of(&ctx.tenant), &row.id).await?;
    let mut out = routine_out(&ctx, &row).await?;
    let mut shown = Vec::new();
    for run in &runs {
        shown.push(run_shown(&ctx, run).await?);
    }
    out["runs"] = Value::Array(shown);
    Ok(out)
}

async fn routines_pause(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = routine_here(&ctx, routine_input(&input)).await?;
    sponsor_or_admin(&ctx, &row, "pause").await?;
    if row.status == "paused" {
        let out = routine_out(&ctx, &row).await?;
        return Ok(kept(&ctx, out));
    }
    let saved = pause(&ctx, &row, "person", "Paused by a person.").await?;
    routine_out(&ctx, &saved).await
}

async fn routines_resume(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = routine_here(&ctx, routine_input(&input)).await?;
    sponsor_or_admin(&ctx, &row, "resume").await?;
    if row.status != "paused" {
        return Err(invalid("id", "This Routine is not paused, so there is nothing to resume.").into());
    }
    if row.paused_for.as_deref() == Some("sponsor") {
        return Err(invalid("id", "The person who set up this Routine left; an Admin must take it over with routines.takeover to run it again.").into());
    }
    let mut next = row.clone();
    next.status = "active".into();
    next.paused_for = None;
    next.paused_reason = None;
    let saved = save(&ctx, &row, next, None).await?;
    schedule_kept(&ctx, &saved, None).await?;
    let now = routine_row(db_of(&ctx)?, &ai_place_of(&ctx.tenant), &row.id, false, false).await?.unwrap_or(saved);
    routine_out(&ctx, &now).await
}

async fn routines_run(input: Value, ctx: Ctx) -> Result<Value, Error> {
    const LEFT: &str = "The person who set up this Routine left; an Admin must take it over with routines.takeover before it runs.";
    let row = routine_here(&ctx, routine_input(&input)).await?;
    sponsor_or_admin(&ctx, &row, "run").await?;
    if row.paused_for.as_deref() == Some("sponsor") {
        return Err(invalid("id", LEFT).into());
    }
    let cause = json!({ "kind": "manual", "detail": "Run now", "recordId": null, "input": null });
    let run_id = perform(&ctx, &row, &cause, None, true, None).await?;
    let ran = match run_id {
        Some(id) => run_row(db_of(&ctx)?, &ai_place_of(&ctx.tenant), &id, false).await?,
        None => None,
    };
    let Some(ran) = ran else { return Err(invalid("id", LEFT).into()) };
    run_shown(&ctx, &ran).await
}

async fn routines_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = routine_here(&ctx, routine_input(&input)).await?;
    sponsor_or_admin(&ctx, &row, "delete").await?;
    let out = routine_out(&ctx, &row).await?;
    save(&ctx, &row, row.clone(), Some(true)).await?;
    let db = db_of(&ctx)?;
    db.query("UPDATE ai_routines SET trashed = true WHERE sub_account_id IS NOT DISTINCT FROM tenancy.sub_account_id() AND account_id = tenancy.account_id() AND id = $1", params![&row.id]).await?;
    cancel_events(db, &due_key(&row.id)).await?;
    Ok(out)
}

async fn routines_restore(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let row = routine_row(db, &ai_place_of(&ctx.tenant), routine_input(&input), true, true).await?.ok_or_else(not_found)?;
    sponsor_or_admin(&ctx, &row, "restore").await?;
    if row.deleted_at.is_none() || !row.trashed {
        return Err(invalid("id", "This Routine is not in the trash.").into());
    }
    let mut next = RoutineRow { status: "paused".into(), trashed: false, ..row.clone() };
    if row.paused_for.as_deref() != Some("sponsor") {
        next.paused_for = Some("person".into());
        next.paused_reason = Some(BACK_FROM_TRASH.into());
    }
    let saved = save(&ctx, &row, next, Some(false)).await?;
    db.query("UPDATE ai_routines SET trashed = false WHERE sub_account_id IS NOT DISTINCT FROM tenancy.sub_account_id() AND account_id = tenancy.account_id() AND id = $1", params![&row.id]).await?;
    schedule_kept(&ctx, &saved, None).await?;
    let now = routine_row(db, &ai_place_of(&ctx.tenant), &row.id, false, false).await?.unwrap_or(saved);
    routine_out(&ctx, &now).await
}

async fn routines_tools_search(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let elsewhere = if ctx.tenant.sub_account_id.is_none() { ToolScope::SubAccount } else { ToolScope::Account };
    let ai = ai_of(&ctx)?;
    let usable: Vec<&Tool> = ai
        .platform
        .runtime()
        .registry()
        .tools()
        .iter()
        .map(|tool| &**tool)
        .filter(|tool| tool.principals.contains(&PrincipalKind::Routine) && tool.scope != elsewhere && !kit::unlisted(tool) && !not_offered(tool.name))
        .collect();
    let names: Vec<String> = usable.iter().map(|tool| tool.name.to_owned()).collect();
    let may = ctx.services.callable(&names).await?;
    let usable: Vec<&Tool> = usable.into_iter().filter(|tool| may.iter().any(|name| name == tool.name)).collect();
    let limit = input.get("limit").and_then(Value::as_f64).unwrap_or(30.0);
    let found = kit::search_common_first(&usable, input["query"].as_str().unwrap_or_default(), limit, &EVERYDAY);
    Ok(json!({ "tools": found.iter().map(|tool| json!({ "name": tool.name, "title": tool.title, "description": tool.description })).collect::<Vec<_>>() }))
}

async fn routines_takeover(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = routine_here(&ctx, routine_input(&input)).await?;
    let old = grant_of(&ctx, &row.grant_id).await?;
    let held: Vec<String> = old.as_ref().map(|g| strings_of(&g["tools"])).unwrap_or_default().into_iter().filter(|t| t != STEP_TOOL).collect();
    let tools: Vec<String> = match input.get("tools") {
        Some(given) => strings_of(given),
        None => held.clone(),
    };
    let outside: Vec<&String> = tools.iter().filter(|t| !held.contains(t)).collect();
    if !outside.is_empty() {
        let names: Vec<&str> = outside.iter().map(|t| t.as_str()).collect();
        return Err(invalid("tools", format!("A takeover can only narrow the Grant: {} {} not in it.", names.join(", "), if outside.len() == 1 { "is" } else { "are" })).into());
    }
    if tools.is_empty() {
        return Err(invalid("tools", "Name the tools the Routine may use.").into());
    }
    let mut asked = Map::new();
    asked.insert("tools".into(), json!(tools));
    if let Some(old) = &old {
        if old["spendingCap"].is_object() {
            asked.insert("spendingCap".into(), old["spendingCap"].clone());
        }
        for key in ["sendLimit", "approvals"] {
            if let Some(kept) = old.get(key) {
                asked.insert(key.into(), kept.clone());
            }
        }
    }
    let grant = match grant_made(&ctx, &row.id, &Value::Object(asked), "tools").await? {
        Ok(grant) => grant,
        Err(error) if error.code == ErrorCode::InvalidInput => {
            let beyond: Vec<&str> = tools
                .iter()
                .enumerate()
                .filter(|(n, _)| error.fields.as_ref().is_some_and(|fields| fields.iter().any(|f| f.path == format!("tools.tools.{n}"))))
                .map(|(_, t)| t.as_str())
                .collect();
            let named = if beyond.is_empty() { tools.iter().map(String::as_str).collect::<Vec<_>>() } else { beyond };
            let message = format!("Its Grant holds tools beyond your rights: {}. Narrow the Grant first: take it over naming only the tools you may use.", named.join(", "));
            return Err(ToolError::invalid(message.clone()).with_field("tools", message).into());
        }
        Err(error) => return Err(error.into()),
    };
    if old.as_ref().is_some_and(|g| g["status"] == "active" || g["status"] == "expired") {
        if let CallResult::Err(error) = ctx.tools().call("grants.revoke", json!({ "id": row.grant_id })).await? {
            if error.code != ErrorCode::NotFound {
                return Err(error.into());
            }
        }
    }
    let Some(me) = acting_user(&ctx.tenant) else { return Err(ToolError::forbidden("Only a User takes over a Routine.").into()) };
    let mut next = row.clone();
    next.sponsor_id = me;
    next.grant_id = grant["id"].as_str().unwrap_or_default().to_owned();
    next.status = "active".into();
    next.paused_for = None;
    next.paused_reason = None;
    let saved = save(&ctx, &row, next, None).await?;
    schedule_kept(&ctx, &saved, None).await?;
    ctx.activity.event(BusinessEventInput {
        record_kind: Some(ROUTINE_KIND.into()),
        record_id: Some(row.id.clone()),
        ..BusinessEventInput::new("ai.routine.taken-over", obj(json!({ "routineId": row.id, "attentionResolved": takeover_key(&row.id) })))
    });
    let now = routine_row(db_of(&ctx)?, &ai_place_of(&ctx.tenant), &row.id, false, false).await?.unwrap_or(saved);
    routine_out(&ctx, &now).await
}

fn step_out(ok: bool, reason: Option<String>, tools: &[String]) -> Value {
    json!({ "ok": ok, "reason": reason, "tools": tools, "reply": null, "usage": null })
}

async fn routines_runs_step(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let ai = ai_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = ai_place_of(&ctx.tenant);
    let row = routine_row(db, &place, input["routineId"].as_str().unwrap_or_default(), false, false).await?;
    let Some(row) = row.filter(|r| r.grant_id == ctx.tenant.principal.id) else { return Err(not_found().into()) };
    let Some(grant) = grant_of(&ctx, &row.grant_id).await? else { return Err(not_found().into()) };
    let tools: Vec<String> = strings_of(&grant["tools"]).into_iter().filter(|t| t != STEP_TOOL).collect();
    let target = json!({ "kind": "routine", "routineId": row.id });
    let connected = match &place.sub_account_id {
        None => Vec::new(),
        Some(_) => connected_specs(db, &place, &target).await?,
    };
    let step = input["step"].as_str().unwrap_or_default();
    if step == "connector" {
        let asked = input.get("call").filter(|c| c.is_object());
        let Some(asked) = asked.filter(|a| connected.iter().any(|c| Some(c.name.as_str()) == a["name"].as_str())) else {
            let name = asked.and_then(|a| a["name"].as_str()).unwrap_or("That tool");
            return Ok(kept(&ctx, step_out(false, Some(format!("{name} is not a tool of a server connected to this Routine.")), &tools)));
        };
        let call_input = asked.get("input").cloned().unwrap_or_else(|| json!({}));
        return Ok(match ctx.tools().call(CONNECTOR_CALL, json!({ "name": asked["name"], "input": call_input, "target": target })).await? {
            CallResult::Err(error) => kept(&ctx, step_out(false, Some(error.message), &tools)),
            CallResult::Ok { data, .. } => {
                let mut out = step_out(true, None, &tools);
                out["answer"] = json!(data["text"].as_str().unwrap_or_default());
                out
            }
        });
    }
    let registry = ai.platform.runtime().registry();
    let cap = grant.get("spendingCap").filter(|c| c.is_object()).cloned();
    let over_cap = async |cap: &Option<Value>| -> Result<Option<(f64, String)>, Error> {
        let Some(cap) = cap else { return Ok(None) };
        let most = cap["amountMicros"].as_f64().unwrap_or(0.0);
        Ok((spent_on(db, &place, grant["id"].as_str().unwrap_or_default()).await? >= most).then(|| (most, cap["currency"].as_str().unwrap_or_default().to_owned())))
    };
    if step == "begin" {
        if let Err(error) = ai.gateway.require_feature(&ctx, "routines").await {
            return match error {
                Error::Tool(refused) => Ok(kept(&ctx, step_out(false, Some(refused.message), &tools))),
                other => Err(other),
            };
        }
        let mut lacking: Vec<String> = Vec::new();
        for name in &tools {
            if let Some(tool) = registry.get(name)
                && !ctx.services.may_do(tool.permission.module, tool.permission.action).await?
            {
                lacking.push(format!("{} in {} ({name})", tool.permission.action.as_str(), tool.permission.module));
            }
        }
        if !lacking.is_empty() {
            let reason = format!("The person it works for may no longer do what its Grant names: {}. It did not run.", lacking.join(", "));
            return Ok(kept(&ctx, step_out(false, Some(reason), &tools)));
        }
        if let Some((most, currency)) = over_cap(&cap).await? {
            let reason = format!("It reached its Grant's spending cap of {}, so it did not run. Raise the cap with a new Grant to run it again.", money(most, &currency)?);
            return Ok(kept(&ctx, step_out(false, Some(reason), &tools)));
        }
        let mut out = step_out(true, None, &tools);
        out["connected"] = json!(connected.iter().map(|c| c.name.clone()).collect::<Vec<_>>());
        out["now"] = json!(it_is(ctx.now(), &business_zone(&ctx).await?));
        return Ok(kept(&ctx, out));
    }
    let mut specs: Vec<ModelToolSpec> = tools
        .iter()
        .filter_map(|name| {
            let tool = registry.get(name)?;
            Some(ModelToolSpec { name: name.clone(), description: Some(js_slice(tool.description, 4_000)), input_schema: Some(input_json_schema(&tool)) })
        })
        .collect();
    specs.extend(connected);
    if let Some((most, currency)) = over_cap(&cap).await? {
        return Err(ToolError::new(
            ErrorCode::QuotaExceeded,
            format!("It reached its Grant's spending cap of {}, so it stopped. Raise the cap with a new Grant to run it again.", money(most, &currency)?),
        )
        .into());
    }
    let messages: Vec<ModelMessage> = input["messages"].as_array().into_iter().flatten().map(|m| ModelMessage::new(m["role"].as_str().unwrap_or_default(), m["content"].as_str().unwrap_or_default())).collect();
    let request = GatewayRequest {
        feature: "routines".into(),
        messages,
        files: serde_json::from_value(input["files"].clone()).ok(),
        tools: (input["last"] != true).then_some(specs),
        agent: Some(AgentRef { kind: "routine".into(), id: row.id.clone(), name: js_slice(&row.name, 200) }),
        turn: Some(TurnAsk { id: input["runId"].as_str().unwrap_or_default().to_owned(), max_calls: 1, hold: None }),
        ..GatewayRequest::default()
    };
    let answer = ai.gateway.call(&ctx, &request, false).await?;
    Ok(json!({ "ok": true, "reason": null, "tools": tools, "reply": answer.reply.0, "usage": answer.usage.to_value() }))
}

fn kept_resume(v: &Value) -> Option<Value> {
    let o = v.as_object()?;
    let whole = |x: &Value| x.as_f64().is_some_and(|n| n.fract() == 0.0 && (0.0..=9_007_199_254_740_991.0).contains(&n));
    for m in o.get("messages")?.as_array()? {
        let m = m.as_object()?;
        if !["system", "user", "assistant", "tool"].contains(&m.get("role")?.as_str()?) {
            return None;
        }
        m.get("content")?.as_str()?;
    }
    for q in o.get("queue")?.as_array()? {
        let q = q.as_object()?;
        q.get("id")?.as_str()?;
        q.get("tool")?.as_str()?;
    }
    let tries = o.get("tries");
    if tries.is_some_and(|t| !whole(t)) || !(o.get("approvalId")?.is_string() || tries.is_some()) {
        return None;
    }
    if o.get("think").is_some_and(|t| t != &Value::Bool(true)) {
        return None;
    }
    if !whole(o.get("round")?) {
        return None;
    }
    for c in o.get("toolCalls")?.as_array()? {
        let c = c.as_object()?;
        c.get("tool")?.as_str()?;
        c.get("ok")?.as_bool()?;
        let cost = c.get("cost")?;
        if !cost.is_null() {
            let cost = cost.as_object()?;
            cost.get("amountMicros")?.as_f64()?;
            cost.get("currency")?.as_str()?;
        }
        let approval = c.get("approvalId")?;
        if !approval.is_null() && !approval.is_string() {
            return None;
        }
    }
    for u in o.get("untrusted")?.as_array()? {
        u.as_str()?;
    }
    if !whole(o.get("costMicros")?) || !whole(o.get("looks")?) {
        return None;
    }
    o.get("currency")?.as_str()?;
    let mut out = Map::new();
    for key in ["messages", "queue", "approvalId", "think", "tries", "round", "toolCalls", "untrusted", "costMicros", "currency", "looks"] {
        if let Some(value) = o.get(key) {
            out.insert(key.into(), value.clone());
        }
    }
    Some(Value::Object(out))
}

async fn due(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = ai_place_of(&ctx.tenant);
    if !take_due(db, input["eventId"].as_str().unwrap_or_default()).await? {
        return Ok(kept(&ctx, json!({ "runId": null })));
    }
    if input["type"] == LISTENER_EVENT {
        return Ok(match on_tag(&ctx, &input).await? {
            None => kept(&ctx, json!({ "runId": null })),
            Some(run_id) => json!({ "runId": run_id }),
        });
    }
    if let Some(queued_id) = input["data"]["runId"].as_str() {
        let queued = run_row(db, &place, queued_id, true).await?;
        if input["data"]["begun"].is_object() {
            return close_lost(&ctx, queued_id, queued, &input["data"]["begun"]).await;
        }
        let waiting = queued.as_ref().is_some_and(|q| q.status == "waiting");
        let row = match &queued {
            Some(q) => routine_row(db, &place, &q.routine_id, false, waiting).await?,
            None => None,
        };
        let (Some(queued), Some(row)) = (queued, row) else { return Ok(kept(&ctx, json!({ "runId": queued_id }))) };
        if queued.status != "running" && !waiting {
            return Ok(kept(&ctx, json!({ "runId": queued_id })));
        }
        if waiting {
            let so = |status: &str, reason: &str| {
                let mut out = outcome(status, Some(reason), queued.tool_calls.clone(), num(number(&queued.cost_micros)), json!(queued.currency));
                out["summary"] = json!("");
                out
            };
            let Some(resume) = kept_resume(&queued.resume) else {
                finish(&ctx, &row, queued_id, &so("failed", "Where it waited for a person could not be read, so it stopped there."), None).await?;
                return Ok(json!({ "runId": queued_id }));
            };
            if row.deleted_at.is_some() || row.status != "active" {
                let why = if row.deleted_at.is_some() { "deleted" } else { "paused" };
                let reason = if resume["tries"].is_null() {
                    format!("It was {why} while a call waited for a person, so it stopped there; that call was not made.")
                } else {
                    format!("It was {why} while it waited for AI to answer, so it stopped there.")
                };
                finish(&ctx, &row, queued_id, &so("stopped", &reason), Some(&resume)).await?;
                return Ok(json!({ "runId": queued_id }));
            }
            db.query(
                &format!("UPDATE ai_routine_runs SET status = 'running' WHERE {} AND account_id = $2 AND id = $3", in_place(1)),
                params![place.sub_account_id.clone(), &place.account_id, queued_id],
            )
            .await?;
            return Ok(json!({ "runId": perform(&ctx, &row, &queued.cause, Some(queued_id.to_owned()), true, Some(resume)).await? }));
        }
        return Ok(json!({ "runId": perform(&ctx, &row, &queued.cause, Some(queued_id.to_owned()), true, None).await? }));
    }
    let row = match input["data"]["routineId"].as_str() {
        Some(id) => routine_row(db, &place, id, false, false).await?,
        None => None,
    };
    let Some(row) = row.filter(|r| r.status == "active" && !r.schedule.is_null()) else { return Ok(kept(&ctx, json!({ "runId": null }))) };
    let due_at = row.next_run_at.as_deref().map(|at| date_parse(at).map_or(f64::NAN, |ms| ms as f64));
    if due_at.is_none_or(|at| at > ctx.now() as f64) {
        if row.next_run_at.is_none() {
            schedule_kept(&ctx, &row, None).await?;
        }
        return Ok(kept(&ctx, json!({ "runId": null })));
    }
    schedule_kept(&ctx, &row, Some(ctx.now() + 1)).await?;
    let cause = json!({ "kind": "schedule", "detail": "Its schedule", "recordId": null, "input": null });
    if input["missed"] == true {
        let reason = if input["data"]["lost"] == true {
            "Not run: its timer was lost. It goes on from its next time."
        } else {
            "Not run: its Sub-account was in the trash or paused when it was due. It goes on from its next time."
        };
        let run_id = insert_run(&ctx, &row, &cause, "refused", Some(reason), None).await?;
        finish(&ctx, &row, &run_id, &outcome("refused", Some(reason), json!([]), json!(0), json!("USD")), None).await?;
        return Ok(json!({ "runId": run_id }));
    }
    Ok(json!({ "runId": perform(&ctx, &row, &cause, None, true, None).await? }))
}

async fn routines_due(input: Value, ctx: Ctx) -> Result<Value, Error> {
    due(input, ctx).await
}

async fn routines_account_due(input: Value, ctx: Ctx) -> Result<Value, Error> {
    due(input, ctx).await
}

struct RoutineUndo;

#[async_trait]
impl RecordUndoTarget for RoutineUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        Some((MODULE.into(), RoleAction::Edit))
    }

    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        Ok(routine_row(db, &AiPlace::from(place), record_id, true, true).await?.as_ref().map(version_of))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let place = AiPlace::from(place);
        let Some(row) = routine_row(db, &place, record_id, true, true).await? else { return Err(not_found().into()) };
        let version = version_of(&row) + 1;
        let id = record_id;
        if state.is_null() || state["deletedAt"].is_string() {
            db.query(
                &format!("UPDATE ai_routines SET deleted_at = now(), trashed = {}, version = $4 WHERE {} AND account_id = $2 AND id = $3", !state.is_null(), in_place(1)),
                params![place.sub_account_id.clone(), &place.account_id, id, version.to_string()],
            )
            .await?;
            db.query("SELECT engine.cancel_events($1)", params![due_key(id)]).await?;
            drop_trigger_listeners(db, &due_key(id)).await?;
            return Ok(Restored { version, ..Restored::default() });
        }
        let text = |key: &str| state.get(key).and_then(Value::as_str).map(str::to_owned);
        let from_trash = row.deleted_at.is_some() && row.trashed;
        let (status, reason, why) = if from_trash {
            ("paused".to_owned(), Some(BACK_FROM_TRASH.to_owned()), Some("person".to_owned()))
        } else if was.is_some_and(|was| was["status"] == state["status"]) {
            (row.status.clone(), row.paused_reason.clone(), row.paused_for.clone())
        } else {
            (text("status").unwrap_or_else(|| row.status.clone()), text("pausedReason"), text("pausedFor"))
        };
        let schedule = state.get("schedule").cloned().unwrap_or_else(|| row.schedule.clone());
        db.query(
            &format!(
                "UPDATE ai_routines SET name = coalesce($4, name), task = coalesce($5, task), schedule = $6::jsonb, triggers = coalesce($7::jsonb, triggers), sponsor_id = coalesce($8, sponsor_id),
                  grant_id = coalesce($9, grant_id), status = $10, paused_reason = $11, paused_for = $12, deleted_at = NULL, trashed = false, version = $13
            WHERE {} AND account_id = $2 AND id = $3",
                in_place(1)
            ),
            params![
                place.sub_account_id.clone(),
                &place.account_id,
                id,
                text("name"),
                text("task"),
                stringify(&schedule),
                state.get("triggers").map(stringify),
                text("sponsorId"),
                text("grantId"),
                &status,
                if status == "paused" { Some(reason.unwrap_or_else(|| "Paused.".to_owned())) } else { None },
                if status == "paused" { Some(why.unwrap_or_else(|| "person".to_owned())) } else { None },
                version.to_string()
            ],
        )
        .await?;
        if row.deleted_at.is_some() || row.status != status || !same_value(&row.schedule, &schedule) {
            db.query("SELECT engine.cancel_events($1)", params![due_key(id)]).await?;
            let at = if status == "active" && !schedule.is_null() { next_run_of(&schedule, database_now(db).await?)? } else { None };
            if let Some(at) = at {
                db.query(
                    "SELECT engine.schedule_event($1, $2, NULL, NULL, $3::jsonb, to_timestamp($4 / 1000.0), $5)",
                    params![due_key(id), DUE_EVENT, stringify(&json!({ "routineId": id })), at.to_string(), due_tool_in(place.sub_account_id.as_deref())],
                )
                .await?;
            }
            db.query(
                &format!("UPDATE ai_routines SET next_run_at = $4 WHERE {} AND account_id = $2 AND id = $3", in_place(1)),
                params![place.sub_account_id.clone(), &place.account_id, id, at.map(iso_ms)],
            )
            .await?;
        }
        if let Some(restored) = routine_row(db, &place, id, false, true).await? {
            keep_listener(db, &restored.id, &restored.triggers, &restored.status, restored.deleted_at.is_some(), &restored.grant_id, &restored.sponsor_id).await?;
        }
        Ok(Restored { version, ..Restored::default() })
    }
}

pub fn routine_undo_targets() -> Vec<(String, Arc<dyn RecordUndoTarget>)> {
    vec![(ROUTINE_KIND.to_owned(), Arc::new(RoutineUndo) as Arc<dyn RecordUndoTarget>)]
}

fn schedule(time_zone: Schema) -> Schema {
    z::object([
        ("rule", z::string().regex(r#"^FREQ=(DAILY|WEEKLY|MONTHLY|YEARLY)(;[A-Z]+=[^;]+)*$"#, None).describe(LAST_DAY_WORDS)),
        ("timeZone", time_zone),
        ("startsOn", z::bounded_local_date()),
        ("startsAt", z::string().regex(r#"^([01]\d|2[0-3]):[0-5]\d$"#, None).optional()),
    ])
}

fn task() -> Schema {
    z::string().trim().min(1).max(20000).describe("What each run does. A run knows only this and what its tools show it, so say everything, such as how long before the same person may be written to again.")
}

fn grant() -> Schema {
    z::object([
        (
            "tools",
            z::array(kit::tool_name(Some(z::string().min(1).max(200))))
                .min(1)
                .max(200)
                .describe("Every tool the task needs: those that act, and those that read what it must check first, such as earlier messages when it must not write to someone twice."),
        ),
        ("spendingCap", z::object([("amountMicros", z::int().gte(0).lte(9007199254740991_i64)), ("currency", z::string().regex(r#"^[A-Z]{3}$"#, None))]).optional()),
        ("expiresAt", z::bounded_offset_instant().optional()),
        ("sendLimit", z::enumeration(&["inherit", "on", "off"]).optional()),
        ("approvals", z::enumeration(&["at-once", "ask"]).optional().describe("at-once (a new Routine's own way): it acts without waiting for a person's approval. ask: exports, deletes, sends to many and settings wait for one.")),
    ])
}

fn webhook() -> Schema {
    z::object([("id", z::uuid()), ("url", z::string()), ("secret", credential_text("the Routine's webhook signing secret, which starts its runs under its Grant", z::string()))])
}

fn grant_2() -> Schema {
    z::object([
        ("id", z::uuid()),
        ("tools", z::array(z::string())),
        ("spendingCap", z::object([("amountMicros", z::int()), ("currency", z::string().length(3))]).nullable()),
        ("spent", z::object([("amountMicros", z::int()), ("currency", z::string().length(3))])),
        ("expiresAt", z::bounded_offset_instant().nullable()),
        ("sendLimit", z::enumeration(&["inherit", "on", "off"])),
        ("approvals", z::enumeration(&["at-once", "ask"])),
        ("status", z::enumeration(&["active", "expired", "revoked", "ended"])),
    ])
}

fn routines_create_output_shape() -> Schema {
    z::object([
        ("id", z::uuid()),
        ("name", z::string()),
        ("task", z::string()),
        ("schedule", schedule(z::string()).nullable()),
        (
            "triggers",
            z::array(z::discriminated_union(
                "kind",
                vec![z::object([("kind", z::literal(json!("tag-added"))), ("tag", z::string().trim().min(1).max(100))]), z::object([("kind", z::literal(json!("webhook")))])],
            )),
        ),
        ("webhook", webhook().nullable()),
        ("grant", grant_2()),
        ("sponsorId", z::uuid()),
        ("status", z::enumeration(&["active", "paused"])),
        ("pausedReason", z::string().nullable()),
        ("nextRunAt", z::bounded_offset_instant().nullable()),
        ("spent", z::object([("amountMicros", z::int()), ("currency", z::string().length(3))]).nullable()),
    ])
}

fn cause() -> Schema {
    z::object([("kind", z::enumeration(&["schedule", "manual", "event", "webhook"])), ("detail", z::string()), ("recordId", z::uuid().nullable()), ("input", z::unknown())])
}

fn tool_calls_item() -> Schema {
    z::object([("tool", z::string()), ("ok", z::boolean()), ("reason", z::string().nullable().optional()), ("cost", z::object([("amountMicros", z::int()), ("currency", z::string().length(3))]).nullable()), ("approvalId", z::string().nullable())])
}

fn tool_calls() -> Schema {
    z::array(tool_calls_item())
}

fn runs_item() -> Schema {
    z::object([
        ("id", z::uuid()),
        ("routineId", z::uuid()),
        ("startedAt", z::bounded_offset_instant()),
        ("endedAt", z::bounded_offset_instant().nullable()),
        ("status", z::enumeration(&["running", "done", "refused", "stopped", "failed", "waiting"])),
        ("cause", cause()),
        ("reason", z::string().nullable()),
        ("summary", z::string()),
        ("toolCalls", tool_calls()),
        ("cost", z::object([("amountMicros", z::int()), ("currency", z::string().length(3))]).nullable()),
    ])
}

fn routines_create_input() -> Schema {
    z::object([("name", z::string().trim().min(1).max(200)), ("task", task()), ("schedule", schedule(time_zone()).optional()), ("grant", grant())])
}

fn routines_create_output() -> Schema {
    routines_create_output_shape()
}

fn routines_create_tool() -> Tool {
    Tool {
        name: "routines.create",
        title: "Schedule a Routine",
        description: "Sets up a Routine: a task the assistant does on a schedule (such as every Monday at 9:00 in the Sub-account's time zone), when a Record gets a tag, or when its webhook address is called. Set up at Account scope it works across the Account, on its schedule or run by hand. It runs under a Grant you give it: the tools it may use, a spending cap, an expiry and the Send limit, never wider than your own rights, which are checked again on every run. Sensitive actions wait in the Approvals list, and each run's result reaches you as a Notification.",
        input: routines_create_input(),
        output: routines_create_output(),
        scope: ToolScope::Either,
        tables: vec!["ai_routines", "platform_objects"],
        action_class: ActionClass::Reversible,
        undo_by: UndoBy::Doer,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "ai", action: RoleAction::Create },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant],
        sensitive: Some(Sensitivity { kind: SensitiveKind::KeysPermissionsPayments, applies_to: None, agents_only: true, agents_at_run_time: false }),
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![
            json!({ "name": "Monday report", "task": "List last week's new Contacts.", "schedule": { "rule": "FREQ=WEEKLY;BYDAY=MO", "timeZone": "Europe/London", "startsOn": "2026-11-09", "startsAt": "09:00" }, "grant": { "tools": ["contacts.list"] } }),
        ],
        not_shown_once: vec!["webhook.secret"],
        includes: vec!["grants.create", "grants.get"],
        handler: handler(routines_create),
        ..Tool::default()
    }
}

fn routines_update_input() -> Schema {
    z::object([
        ("id", z::uuid()),
        ("name", z::string().trim().min(1).max(200).optional()),
        ("task", task().optional()),
        ("schedule", schedule(time_zone()).nullable().optional()),
        ("grant", grant().optional()),
    ])
}

fn routines_update_output() -> Schema {
    routines_create_output_shape()
}

fn routines_update_tool() -> Tool {
    Tool {
        name: "routines.update",
        title: "Change a Routine",
        description: "Changes a Routine's name, task or schedule, or gives it a new Grant (renewing one that expired): the old Grant is revoked. Its sponsor may change it; an Admin changes it only by giving it a new Grant in the same call, which makes them its sponsor. A new Grant is never wider than the rights of whoever gives it.",
        input: routines_update_input(),
        output: routines_update_output(),
        scope: ToolScope::Either,
        tables: vec!["ai_routines", "platform_objects"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A Grant it replaced stays revoked; change the Routine again instead."),
        permission: Permission { module: "ai", action: RoleAction::Edit },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant],
        sensitive: Some(Sensitivity { kind: SensitiveKind::KeysPermissionsPayments, applies_to: None, agents_only: true, agents_at_run_time: false }),
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "name": "Weekly report" })],
        not_shown_once: vec!["webhook.secret"],
        includes: vec!["grants.create", "grants.get", "grants.revoke"],
        handler: handler(routines_update),
        ..Tool::default()
    }
}

fn routines_triggers_set_input() -> Schema {
    z::object([
        ("id", z::uuid()),
        (
            "triggers",
            z::array(z::discriminated_union(
                "kind",
                vec![z::object([("kind", z::literal(json!("tag-added"))), ("tag", z::string().trim().min(1).max(100))]), z::object([("kind", z::literal(json!("webhook")))])],
            ))
            .max(20),
        ),
    ])
}

fn routines_triggers_set_output() -> Schema {
    routines_create_output_shape()
}

fn routines_triggers_set_tool() -> Tool {
    Tool {
        name: "routines.triggers.set",
        title: "Set what starts a Routine",
        description: "Sets what starts a Routine besides its schedule: a tag added to a Record its sponsor can see, or a request to its own webhook address signed with its secret. The event or request reaches it as data. Setting a webhook trigger gives it an address and a secret; without the trigger, requests to it start nothing. Only its sponsor sets them.",
        input: routines_triggers_set_input(),
        output: routines_triggers_set_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_routines"],
        action_class: ActionClass::Reversible,
        undo_by: UndoBy::Doer,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "ai", action: RoleAction::Edit },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "triggers": [{ "kind": "tag-added", "tag": "vip" }] })],
        not_shown_once: vec!["webhook.secret"],
        includes: vec!["grants.get"],
        handler: handler(routines_triggers_set),
        ..Tool::default()
    }
}

fn routines_webhook_rotate_input() -> Schema {
    z::object([("id", z::uuid())])
}

fn routines_webhook_rotate_output() -> Schema {
    routines_create_output_shape()
}

fn routines_webhook_rotate_tool() -> Tool {
    Tool {
        name: "routines.webhook.rotate",
        title: "Rotate a Routine's webhook secret",
        description: "Gives a Routine's webhook address a new secret at once: requests signed with the old one start nothing from then on.",
        input: routines_webhook_rotate_input(),
        output: routines_webhook_rotate_output(),
        scope: ToolScope::SubAccount,
        ends_access: Some(("journaled", "routines.webhook.rotated")),
        tables: vec!["ai_routines"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("The old secret is gone; rotate again for another."),
        permission: Permission { module: "ai", action: RoleAction::Edit },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        not_shown_once: vec!["webhook.secret"],
        includes: vec!["grants.get"],
        handler: handler(routines_webhook_rotate),
        ..Tool::default()
    }
}

fn routines_webhook_receive_input() -> Schema {
    z::object([("hookId", z::string().min(1).max(200)), ("payload", z::string().max(1000000)), ("signature", z::string().max(200))])
}

fn routines_webhook_receive_output() -> Schema {
    z::object([("runId", z::uuid())])
}

fn routines_webhook_receive_tool() -> Tool {
    Tool {
        name: "routines.webhook.receive",
        title: "Take a request to a Routine's webhook",
        description: "A request to a Routine's own webhook address, signed with HMAC-SHA256 of its raw body under the Routine's secret, starts one run with the body as its input. Unsigned or wrongly signed requests start nothing.",
        input: routines_webhook_receive_input(),
        output: routines_webhook_receive_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_routine_runs"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A run that started cannot be taken back."),
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![PrincipalKind::Provider],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "hookId": "example-hook", "payload": "{\"name\":\"Grace Hopper\"}", "signature": "0000000000000000000000000000000000000000000000000000000000000000" })],
        ingress: Some(routines_webhook_receive_ingress()),
        handler: handler(routines_webhook_receive),
        ..Tool::default()
    }
}

fn routines_list_input() -> Schema {
    z::object([("trash", z::union(vec![z::boolean(), z::enumeration(&["true", "false"]).transform(|v| Value::Bool(v == "true"))]).optional())])
}

fn routines_list_output() -> Schema {
    z::object([("routines", z::array(routines_create_output_shape()))])
}

fn routines_list_tool() -> Tool {
    Tool {
        name: "routines.list",
        title: "List Routines",
        description: "Your own Routines; an Admin sees every Routine in the Sub-account (at Account scope, the Account's own), each with its schedule, Grant, sponsor and spending; with trash, the ones in the trash instead.",
        input: routines_list_input(),
        output: routines_list_output(),
        scope: ToolScope::Either,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({})],
        bearer: Some((vec!["routines.webhook.secret"], RoleAction::Edit)),
        includes: vec!["grants.get"],
        handler: handler(routines_list),
        ..Tool::default()
    }
}

fn routines_get_input() -> Schema {
    z::object([("id", z::uuid())])
}

fn routines_get_output() -> Schema {
    z::object([
        ("id", z::uuid()),
        ("name", z::string()),
        ("task", z::string()),
        ("schedule", schedule(z::string()).nullable()),
        (
            "triggers",
            z::array(z::discriminated_union(
                "kind",
                vec![z::object([("kind", z::literal(json!("tag-added"))), ("tag", z::string().trim().min(1).max(100))]), z::object([("kind", z::literal(json!("webhook")))])],
            )),
        ),
        ("webhook", webhook().nullable()),
        ("grant", grant_2()),
        ("sponsorId", z::uuid()),
        ("status", z::enumeration(&["active", "paused"])),
        ("pausedReason", z::string().nullable()),
        ("nextRunAt", z::bounded_offset_instant().nullable()),
        ("spent", z::object([("amountMicros", z::int()), ("currency", z::string().length(3))]).nullable()),
        ("runs", z::array(runs_item())),
    ])
}

fn routines_get_tool() -> Tool {
    Tool {
        name: "routines.get",
        title: "Open a Routine",
        description: "One Routine with its run history: when each run started and why, what it did, its tool calls and their cost.",
        input: routines_get_input(),
        output: routines_get_output(),
        scope: ToolScope::Either,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        bearer: Some((vec!["webhook.secret"], RoleAction::Edit)),
        includes: vec!["grants.get"],
        handler: handler(routines_get),
        ..Tool::default()
    }
}

fn routines_pause_input() -> Schema {
    z::object([("id", z::uuid())])
}

fn routines_pause_output() -> Schema {
    routines_create_output_shape()
}

fn routines_pause_tool() -> Tool {
    Tool {
        name: "routines.pause",
        title: "Pause a Routine",
        description: "Pauses a Routine: it does not run on its schedule or its triggers until it is resumed.",
        input: routines_pause_input(),
        output: routines_pause_output(),
        scope: ToolScope::Either,
        tables: vec!["ai_routines"],
        action_class: ActionClass::Reversible,
        undo_by: UndoBy::Doer,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "ai", action: RoleAction::Edit },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        not_shown_once: vec!["webhook.secret"],
        includes: vec!["grants.get"],
        handler: handler(routines_pause),
        ..Tool::default()
    }
}

fn routines_resume_input() -> Schema {
    z::object([("id", z::uuid())])
}

fn routines_resume_output() -> Schema {
    routines_create_output_shape()
}

fn routines_resume_tool() -> Tool {
    Tool {
        name: "routines.resume",
        title: "Resume a Routine",
        description: "Resumes a paused Routine: it runs on its schedule and triggers again. A Routine whose sponsor left must be taken over by an Admin instead.",
        input: routines_resume_input(),
        output: routines_resume_output(),
        scope: ToolScope::Either,
        tables: vec!["ai_routines"],
        action_class: ActionClass::Reversible,
        undo_by: UndoBy::Doer,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "ai", action: RoleAction::Edit },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        not_shown_once: vec!["webhook.secret"],
        includes: vec!["grants.get"],
        handler: handler(routines_resume),
        ..Tool::default()
    }
}

fn routines_run_input() -> Schema {
    z::object([("id", z::uuid())])
}

fn routines_run_output() -> Schema {
    runs_item()
}

fn routines_run_tool() -> Tool {
    Tool {
        name: "routines.run",
        title: "Run a Routine now",
        description: "Runs a Routine once now, as it would on its schedule, and answers the run: what it did, its tool calls and their cost, or why it was refused. Its sponsor or an Admin may run it.",
        input: routines_run_input(),
        output: routines_run_output(),
        scope: ToolScope::Either,
        runs_as: Some(RunsAs { principal: PrincipalKind::Routine, through: "routines.runs.step", work: "id", names: Some(("ai-call", "ai_calls", "turn_id")) }),
        tables: vec!["ai_routine_runs", "ai_routines"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("What a run did is in its own Activity log entries; undo those."),
        permission: Permission { module: "ai", action: RoleAction::Create },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        includes: vec!["grants.get"],
        handler: handler(routines_run),
        ..Tool::default()
    }
}

fn routines_delete_input() -> Schema {
    z::object([("id", z::uuid())])
}

fn routines_delete_output() -> Schema {
    routines_create_output_shape()
}

fn routines_delete_tool() -> Tool {
    Tool {
        name: "routines.delete",
        title: "Delete a Routine",
        description: "Moves a Routine to the trash: it stops running. Undo brings it back with its runs, paused until someone resumes it.",
        input: routines_delete_input(),
        output: routines_delete_output(),
        scope: ToolScope::Either,
        tables: vec!["ai_routines"],
        action_class: ActionClass::Reversible,
        undo_by: UndoBy::Doer,
        undo: UndoRule::Tool {
            tool: "activity-log.undo",
            restores_paused: Some(BTreeMap::from([
                ("status".to_owned(), Some("paused".to_owned())),
                ("pausedReason".to_owned(), Some("Brought back from the trash; resume it to run again.".to_owned())),
                ("nextRunAt".to_owned(), None),
            ])),
            remade_as: None,
            leaves: Vec::new(),
        },
        permission: Permission { module: "ai", action: RoleAction::Delete },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        not_shown_once: vec!["webhook.secret"],
        includes: vec!["grants.get"],
        handler: handler(routines_delete),
        ..Tool::default()
    }
}

fn routines_restore_input() -> Schema {
    z::object([("id", z::uuid())])
}

fn routines_restore_output() -> Schema {
    routines_create_output_shape()
}

fn routines_restore_tool() -> Tool {
    Tool {
        name: "routines.restore",
        title: "Restore a Routine",
        description: "Brings a Routine back from the trash with its runs, paused until someone resumes it. The times it missed do not run.",
        input: routines_restore_input(),
        output: routines_restore_output(),
        scope: ToolScope::Either,
        tables: vec!["ai_routines"],
        action_class: ActionClass::Reversible,
        undo_by: UndoBy::Doer,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "ai", action: RoleAction::Delete },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        not_shown_once: vec!["webhook.secret"],
        includes: vec!["grants.get"],
        handler: handler(routines_restore),
        ..Tool::default()
    }
}

fn routines_tools_search_input() -> Schema {
    z::object([("query", z::string().trim().min(1).max(200)), ("limit", z::coerce_number().int().gte(1).lte(50).optional())])
}

fn routines_tools_search_output() -> Schema {
    z::object([("tools", z::array(z::object([("name", z::string()), ("title", z::string()), ("description", z::string())])))])
}

fn routines_tools_search_tool() -> Tool {
    Tool {
        name: "routines.tools.search",
        title: "Find actions for a Routine",
        description: "Finds the tools a Routine you set up may be given in its Grant, by words such as \"text a customer\", best first.",
        input: routines_tools_search_input(),
        output: routines_tools_search_output(),
        scope: ToolScope::Either,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "query": "text a customer" })],
        handler: handler(routines_tools_search),
        ..Tool::default()
    }
}

fn routines_takeover_input() -> Schema {
    z::object([("id", z::uuid()), ("tools", z::array(kit::tool_name(Some(z::string().min(1).max(200)))).min(1).max(200).optional())])
}

fn routines_takeover_output() -> Schema {
    routines_create_output_shape()
}

fn routines_takeover_tool() -> Tool {
    Tool {
        name: "routines.takeover",
        title: "Take over a Routine",
        description: "Makes you the sponsor of a Routine, with a new Grant holding its tools (or fewer: name them in `tools`), never wider than your rights, and resumes it. Used when its sponsor left.",
        input: routines_takeover_input(),
        output: routines_takeover_output(),
        scope: ToolScope::Either,
        tables: vec!["ai_routines", "platform_objects"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Its old Grant stays ended; take it over again or change it instead."),
        permission: Permission { module: "ai", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::User],
        sensitive: Some(Sensitivity { kind: SensitiveKind::KeysPermissionsPayments, applies_to: None, agents_only: true, agents_at_run_time: false }),
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        not_shown_once: vec!["webhook.secret"],
        includes: vec!["grants.create", "grants.get", "grants.revoke"],
        handler: handler(routines_takeover),
        ..Tool::default()
    }
}

fn routines_runs_step_input() -> Schema {
    z::object([
        ("routineId", z::uuid()),
        ("runId", z::uuid()),
        ("step", z::enumeration(&["begin", "think", "connector"])),
        ("messages", z::array(z::object([("role", z::enumeration(&["system", "user", "assistant", "tool"])), ("content", z::string().max(400000))])).max(5000).optional()),
        ("last", z::boolean().optional()),
        ("files", z::array(crate::tools::gateway::file()).max(crate::files::MOST_FILES).optional()),
        ("call", z::object([("name", z::string().min(3).max(300)), ("input", z::record(z::string(), z::unknown()).optional())]).optional()),
    ])
}

fn routines_runs_step_output() -> Schema {
    z::object([
        ("ok", z::boolean()),
        ("reason", z::string().nullable()),
        ("tools", z::array(z::string())),
        ("reply", crate::schemas::reply().nullable()),
        ("usage", crate::schemas::usage().nullable()),
        ("connected", z::array(z::string()).optional()),
        ("now", z::string().optional()),
        ("answer", z::string().optional()),
    ])
}

fn routines_runs_step_tool() -> Tool {
    Tool {
        name: "routines.runs.step",
        title: "Take a step of a Routine run",
        description: "A Routine's own call during a run: 'begin' says whether it may run (its sponsor still holds each tool's right, its spending cap is not reached, Routines are on) and which tools it is offered, 'think' asks its model through the gateway with the tools its Grant names and those of the outside MCP servers connected to it, and 'connector' calls one of those as the Routine (`connectors.call`), answering the server's text.",
        input: routines_runs_step_input(),
        output: routines_runs_step_output(),
        scope: ToolScope::Either,
        tables: vec!["ai_calls", "ai_items"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A model call cannot be taken back; what it cost stays charged."),
        permission: Permission { module: "ai", action: RoleAction::Create },
        principals: vec![PrincipalKind::Routine],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "routineId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "runId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "step": "begin" })],
        includes: vec!["grants.get", "connectors.call"],
        handler: handler(routines_runs_step),
        ..Tool::default()
    }
}

fn routines_due_input() -> Schema {
    engine::due_event()
}

fn routines_due_output() -> Schema {
    z::object([("runId", z::uuid().nullable())])
}

fn routines_due_tool() -> Tool {
    Tool {
        name: "routines.due",
        title: "Run a Routine when it is due",
        description: "For the engine's timers only: runs a Routine at its scheduled time, and a run a webhook or an event queued; then sets its next scheduled run. A run cut off by a stopped server is closed as failed once an hour passed since its last model call. A scheduled time that passed while its Sub-account was in the trash or paused runs nothing: only its next run is set.",
        input: routines_due_input(),
        output: routines_due_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_routines", "ai_routine_runs"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A run that happened cannot be taken back."),
        permission: Permission { module: "ai", action: RoleAction::Create },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![
            json!({ "eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": "ai.routine-due", "recordKind": null, "recordId": null, "data": { "routineId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" }, "activityId": null, "occurredAt": "2026-11-09T09:00:00.000Z" }),
        ],
        includes: vec!["grants.state"],
        handler: handler(routines_due),
        ..Tool::default()
    }
}

fn routines_account_due_input() -> Schema {
    engine::due_event()
}

fn routines_account_due_output() -> Schema {
    z::object([("runId", z::uuid().nullable())])
}

fn routines_account_due_tool() -> Tool {
    Tool {
        name: "routines.account.due",
        title: "Run an Account's Routine when it is due",
        description: "For the engine's timers only: runs a Routine at its scheduled time, and a run a webhook or an event queued; then sets its next scheduled run. A run cut off by a stopped server is closed as failed once an hour passed since its last model call. A scheduled time that passed while its Sub-account was in the trash or paused runs nothing: only its next run is set.",
        input: routines_account_due_input(),
        output: routines_account_due_output(),
        scope: ToolScope::Account,
        tables: vec!["ai_routines", "ai_routine_runs"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A run that happened cannot be taken back."),
        permission: Permission { module: "ai", action: RoleAction::Create },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![
            json!({ "eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": "ai.routine-due", "recordKind": null, "recordId": null, "data": { "routineId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" }, "activityId": null, "occurredAt": "2026-11-09T09:00:00.000Z" }),
        ],
        includes: vec!["grants.account.state"],
        handler: handler(routines_account_due),
        ..Tool::default()
    }
}

pub fn routine_tools() -> Vec<Tool> {
    vec![
        routines_create_tool(),
        routines_update_tool(),
        routines_triggers_set_tool(),
        routines_webhook_rotate_tool(),
        routines_webhook_receive_tool(),
        routines_list_tool(),
        routines_get_tool(),
        routines_pause_tool(),
        routines_resume_tool(),
        routines_run_tool(),
        routines_delete_tool(),
        routines_restore_tool(),
        routines_tools_search_tool(),
        routines_takeover_tool(),
        routines_runs_step_tool(),
        routines_due_tool(),
        routines_account_due_tool(),
    ]
}
