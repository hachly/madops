// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use madops_base::runtime::operations::operation_token;
use madops_base::context::{BusinessEventInput, CallResult, Caller, ChangeLine, Ctx, HeldLive, HeldTo, NestedCallOptions, OutsideAgain, OutsideOptions, Place as LinePlace};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode};
use madops_base::ids::new_id;
use madops_base::json::stringify;
use madops_base::params;
use madops_base::record::Place;
use madops_base::record::asked::unseen_ids;
use madops_base::record::hooks::sees_record;
use madops_base::record::merge::MergeSpot;
use madops_base::record::merge_fields::MergeWords;
use madops_base::record::access::beyond_a_test;
use madops_base::record::state::{RecordInfo, RecordUndoTarget, Restored, find_records};
use madops_base::record::util::{EXAMPLE_ID, derived_id, json_object, place_of as tenant_place};
use madops_base::seams::code_runtime::SEND_LIMIT_CHECK;
use madops_base::seams::engine::{KeptPublisher, kept_publisher};
use madops_base::shared::hidden_addresses::hidden_addresses;
use madops_base::tenant::{Principal, PrincipalKind, is_internal_agent};
use madops_base::tool::{ActionClass, Calls, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::catalogue::{money_facts, named_thing};
use crate::code::{CodeOptions, CodeStepError, UUIDS, run_code_step};
use crate::definition::{merge_fields, met_path, render_deep, render_input, start_of, triggers_of};
use crate::enrollments::{find_enrollments, log_as_seen, log_entry, said_as_seen};
use crate::js::Obj;
use crate::program::{STEP_TOOL, ai_step_tools};
use crate::schemas::{NOT_RUN, id, key, money, test_run};
use crate::store::{Scope, db_of, invalid, not_found, parse_definition_value, scope_of, version_of, workflow_or_404};
use crate::tools::acting::{Refused, WalletRefused};
use crate::tools::ai_step::{ai_call, untrusted_of};
use crate::tools::common::{MODULE, workflow_tool};
use crate::tools::enrollments::{IN_REACH, sees_enrolled};
use crate::tools::running::{TEST_STEP_TOOL, amounts_told, name_of, reaches_others, record_values};
use crate::tools::steps::{Untrusted, Values, format, handed_on, path_of, webhook_request};
use madops_base::json::str_of as s;

pub const TEST_KIND: &str = "workflow-test";

fn test_out(ctx: &Ctx, row: &madops_base::db::Row) -> Value {
    json!({
        "id": row.string("id"),
        "workflowId": row.string("workflow_id"),
        "recordId": row.string("record_id"),
        "real": row.bool("real").unwrap_or(false),
        "status": row.string("status"),
        "steps": said_as_seen(&row.value("steps"), &hidden_addresses(&ctx.visibility.hidden_fields)),
    })
}

fn log_test(ctx: &Ctx, row: &madops_base::db::Row) {
    let after = json!({ "workflowId": row.string("workflow_id"), "recordId": row.string("record_id"), "real": row.bool("real").unwrap_or(false), "status": row.string("status") });
    let sub = row.string("sub_account_id");
    let mut line = ChangeLine::new(TEST_KIND, row.string("id"), None, Some(json_object(&after)), None, row.i64("row_version").unwrap_or(0));
    line.sub_account = LinePlace::of(Some(sub));
    ctx.activity.change(line);
}

struct TestUndo;

#[async_trait]
impl RecordUndoTarget for TestUndo {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        let rows = db
            .query("SELECT row_version FROM workflow_test_runs WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", params![&place.sub_account_id, &place.account_id, record_id])
            .await?;
        Ok(rows.first().and_then(|r| r.i64("row_version")))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let rows = db
            .query(
                "UPDATE workflow_test_runs SET deleted_at = CASE WHEN $4::boolean THEN coalesce(deleted_at, now()) ELSE NULL END, row_version = row_version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING row_version",
                params![&place.sub_account_id, &place.account_id, record_id, state.is_null()],
            )
            .await?;
        Ok(Restored { version: rows.first().and_then(|r| r.i64("row_version")).unwrap_or(0), also_changed: None, put: None })
    }
}

pub fn undo_targets() -> Vec<(&'static str, Arc<dyn RecordUndoTarget>)> {
    vec![(TEST_KIND, Arc::new(TestUndo))]
}

async fn live_record(ctx: &Ctx, scope: &Scope, record_id: &str) -> Result<RecordInfo, Error> {
    let Some(sub) = &scope.sub_account_id else { return Err(invalid("recordId", "A test runs on a Record of a Sub-account; call it in one.").into()) };
    let place = Place { sub_account_id: sub.clone(), account_id: scope.account_id.clone() };
    let found = find_records(db_of(ctx)?, &place, &[record_id.to_owned()], false).await?;
    let Some(record) = found.get(record_id) else { return Err(not_found().into()) };
    if !sees_record(ctx, &place, record).await? {
        return Err(not_found().into());
    }
    if record.deleted_at.is_some() {
        return Err(invalid("recordId", "This Record is in the trash; restore it to test on it.").into());
    }
    Ok(record.clone())
}

async fn only_shown(ctx: &Ctx, record: &RecordInfo, sample: &Value) -> Result<Option<String>, Error> {
    if !is_internal_agent(ctx.tenant.principal.kind) {
        return Ok(None);
    }
    if record.kind != "contact" {
        return Ok(Some("A real test runs only on the User's own Contact, and a test never reaches a customer.".to_owned()));
    }
    if UUIDS.find_iter(&stringify(sample)).any(|id| id.as_str() != record.id) {
        return Ok(Some("The sample names another Record, and a test never reaches a customer.".to_owned()));
    }
    beyond_a_test(ctx, &record.id).await
}

async fn own_appointment(ctx: &Ctx, definition: &Value, contact_id: &str) -> Result<(bool, Obj), Error> {
    let Some(trigger) = triggers_of(definition).into_iter().next().filter(|t| s(t, "kind").is_some_and(|kind| kind.starts_with("appointment."))) else { return Ok((false, Obj::new())) };
    let kind = s(&trigger, "kind").unwrap_or("");
    let mut ask = json!({ "contactId": contact_id, "filter": "all", "sort": "-start", "limit": 20 });
    if let Some(calendar) = trigger["options"]["calendarId"].as_str() {
        ask["calendarIds"] = json!([calendar]);
    }
    let CallResult::Ok { data, .. } = ctx.tools().call("calendars.bookings.list", ask).await? else { return Ok((true, Obj::new())) };
    let wanted = |booking: &&Value| (s(booking, "status") == Some("cancelled")) == (kind == "appointment.cancelled");
    let Some(booking) = data["bookings"].as_array().into_iter().flatten().find(wanted) else { return Ok((true, Obj::new())) };
    let mut facts = Obj::new();
    for (fact, from) in [("bookingId", "id"), ("calendarId", "calendarId"), ("contactId", "contactId"), ("start", "start"), ("end", "end"), ("status", "status")] {
        facts.insert(fact.to_owned(), booking[from].clone());
    }
    if let (Some(thing), Some(calendar)) = (named_thing(kind, "calendarId"), s(booking, "calendarId")) {
        facts.insert(thing.fact.to_owned(), json!(name_of(ctx, thing.read, calendar).await?));
    }
    Ok((true, facts))
}

fn without_appointment(result: &mut Value) {
    if s(result, "outcome") != Some("done") && [&result["reason"], &result["changes"]].into_iter().any(|said| stringify(said).contains("{{trigger.")) {
        result["reason"] = json!("This Contact has no appointment to test with. Book one for them, then test again.");
    }
}

fn entry(step_id: Option<&str>, outcome: &str, reason: Option<&str>, extra: Obj) -> Value {
    log_entry(0, step_id, outcome, reason, extra)
}

fn bare_result(step_id: &str, outcome: &str, reason: &str) -> Value {
    json!({ "stepId": step_id, "outcome": outcome, "branch": null, "reason": reason, "reads": null, "changes": [], "sends": [], "output": null })
}

struct Plan {
    workflow_id: String,
    record_id: String,
    test_id: String,
    revision: i64,
    version: Option<i64>,
    real: bool,
    skip_waits: bool,
    sample: Value,
    start: Option<String>,
    steps: HashMap<String, Value>,
    publisher: Option<KeptPublisher>,
}

impl Plan {
    fn held_to(&self, step: &Value) -> Option<HeldTo> {
        let ai = s(step, "kind") == Some("ai") && !step.get("disabled").is_some_and(madops_base::js::truthy);
        let live = self.publisher.as_ref().map(|publisher| {
            let (kind, id) = if ai { (PrincipalKind::WorkflowAiStep, format!("{}/{}", self.workflow_id, s(step, "id").unwrap_or(""))) } else { (PrincipalKind::Workflow, self.workflow_id.clone()) };
            HeldLive { principal: Principal { kind, id, on_behalf_of: publisher.publisher_user_id.clone() }, step_tool: (TEST_STEP_TOOL, STEP_TOOL) }
        });
        let tools = if ai { Some(ai_step_tools(step)) } else { self.publisher.as_ref().and_then(|publisher| publisher.publisher_tools.clone()) };
        (ai || live.is_some()).then_some(HeldTo { tools, live })
    }
}

async fn go(tools: Caller, plan: Arc<Plan>) -> Result<(Vec<Value>, &'static str), Error> {
    let mut results: Vec<Value> = Vec::new();
    let mut extra = Obj::new();
    extra.insert("input".into(), plan.sample.clone());
    let mut log: Vec<Value> = vec![entry(None, "started", None, extra)];
    let mut at = plan.start.clone();
    let mut seen: HashMap<String, usize> = HashMap::new();
    while let Some(here) = at.clone() {
        let Some(step) = plan.steps.get(&here) else { break };
        let step_id = s(step, "id").unwrap_or("").to_owned();
        let count = seen.get(&here).copied().unwrap_or(0) + 1;
        seen.insert(here.clone(), count);
        if count > 20 || results.len() > 500 {
            results.push(bare_result(&step_id, "stopped", "The test stopped: the run loops without a wait."));
            break;
        }
        let disabled = step.get("disabled").is_some_and(madops_base::js::truthy);
        if s(step, "kind") == Some("wait") && plan.skip_waits && !disabled {
            let reason = "Passed at once: waits are skipped in this test.";
            results.push(bare_result(&step_id, NOT_RUN, reason));
            log.push(entry(Some(&step_id), "done", Some(reason), Obj::new()));
            at = path_of(step, met_path(step)).unwrap_or(step).get("next").and_then(Value::as_str).map(str::to_owned);
            continue;
        }
        let input = json!({
            "workflowId": plan.workflow_id,
            "stepId": step_id,
            "recordId": plan.record_id,
            "testId": plan.test_id,
            "revision": plan.revision,
            "version": plan.version,
            "dry": !plan.real,
            "log": log,
        });
        let ran = tools.call_with(TEST_STEP_TOOL, input, NestedCallOptions { key: Some(format!("{step_id}.{count}")), held_to: plan.held_to(step), ..NestedCallOptions::default() }).await?;
        let data = match ran {
            CallResult::Ok { data, .. } => data,
            CallResult::Err(error) => {
                if error.code == ErrorCode::ApprovalRequired {
                    return Err(Error::Tool(error));
                }
                results.push(bare_result(&step_id, "failed", &error.message));
                break;
            }
        };
        let mut one = data.as_object().cloned().unwrap_or_default();
        let next = one.remove("next").unwrap_or(Value::Null);
        let waiting = one.remove("waiting").unwrap_or(Value::Null);
        let visitor_data = one.remove("visitorData").unwrap_or(Value::Null);
        let trim_to = one.remove("trimTo").unwrap_or(Value::Null);
        let one = Value::Object(one);
        if let Some(to) = trim_to.as_f64() {
            let to = to.max(0.0) as usize;
            if to <= log.len() {
                log.truncate(to);
            } else {
                log.resize(to, Value::Null);
            }
        }
        let mut more = Obj::new();
        more.insert("branch".into(), one.get("branch").cloned().unwrap_or(Value::Null));
        more.insert("output".into(), one.get("output").cloned().unwrap_or(Value::Null));
        let mut logged = entry(Some(&step_id), s(&one, "outcome").filter(|outcome| *outcome != NOT_RUN).unwrap_or("done"), s(&one, "reason"), more);
        if madops_base::js::truthy(&visitor_data)
            && let Some(map) = logged.as_object_mut()
        {
            map.insert("visitorData".into(), Value::Bool(true));
        }
        log.push(logged);
        results.push(one);
        if madops_base::js::truthy(&waiting) {
            return Ok((results, "waiting"));
        }
        at = next.as_str().map(str::to_owned);
    }
    Ok((results, "finished"))
}

async fn start(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let scope = scope_of(&ctx);
    let workflow_id = s(&input, "workflowId").unwrap_or("").to_owned();
    let record_id = s(&input, "recordId").unwrap_or("").to_owned();
    let row = workflow_or_404(db, &scope, &workflow_id, false, false).await?;
    let record = live_record(&ctx, &scope, &record_id).await?;
    let flag = |name: &str| input.get(name) == Some(&Value::Bool(true));
    let customer = if flag("real") { only_shown(&ctx, &record, &input["sample"]).await? } else { None };
    let real = flag("real") && customer.is_none();
    let live = flag("live");
    let mut definition = parse_definition_value(&row.draft)?;
    let mut publisher = None;
    if live {
        let Some(live_version) = row.live_version else { return Err(invalid("live", "This workflow has no live version to test; test the draft.").into()) };
        let version = version_of(db, &row.account_id, &row.id, live_version).await?;
        definition = parse_definition_value(version.as_ref().map_or(&json!({}), |v| &v.definition))?;
        publisher = Some(kept_publisher(db, &row.id).await?.ok_or_else(not_found)?);
    }
    let steps: Vec<Value> = definition.get("steps").and_then(Value::as_array).cloned().unwrap_or_default();
    let charge = steps.iter().find(|s| s.get("kind").and_then(Value::as_str) == Some("charge") && !s.get("disabled").is_some_and(madops_base::js::truthy));
    if real
        && let Some(charge) = charge
        && !flag("confirm")
    {
        return Err(invalid("confirm", &format!("Step {} charges for real to this Record; send confirm to test the workflow for real.", s(charge, "id").unwrap_or(""))).into());
    }
    let test_id = match &ctx.operation_id {
        None => new_id(),
        Some(operation_id) => derived_id(&["workflows.test", &operation_token(&ctx.tenant, operation_id)]),
    };
    let mut by_id: HashMap<String, Value> = HashMap::new();
    for step in &steps {
        by_id.insert(s(step, "id").unwrap_or("").to_owned(), step.clone());
    }
    let mut sample = input.get("sample").and_then(Value::as_object).cloned().unwrap_or_default();
    let mut no_appointment = false;
    if sample.is_empty() && record.kind == "contact" {
        let (asked, facts) = own_appointment(&ctx, &definition, &record_id).await?;
        no_appointment = asked && facts.is_empty();
        sample = facts;
    }
    let plan = Arc::new(Plan {
        workflow_id: row.id.clone(),
        record_id: record_id.clone(),
        test_id: test_id.clone(),
        revision: row.revision,
        version: if live { row.live_version } else { None },
        real,
        skip_waits: flag("skipWaits"),
        sample: Value::Object(sample),
        start: start_of(&definition),
        steps: by_id,
        publisher,
    });
    let (mut results, status) = if plan.real {
        let held = plan.clone();
        let out = ctx
            .services
            .outside(
                Box::new(move |caller| {
                    Box::pin(async move {
                        let (results, status) = go(caller, held).await?;
                        Ok(json!({ "results": results, "status": status }))
                    })
                }),
                Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::KeptAnswers) }),
            )
            .await?;
        let results = out.get("results").and_then(Value::as_array).cloned().unwrap_or_default();
        let status = if s(&out, "status") == Some("waiting") { "waiting" } else { "finished" };
        (results, status)
    } else {
        go(ctx.tools(), plan.clone()).await?
    };
    if no_appointment {
        results.iter_mut().for_each(without_appointment);
    }
    if let Some(customer) = customer {
        for result in results.iter_mut().filter(|result| result["reason"].is_null()) {
            result["reason"] = json!(format!("Shown, not done. {customer}"));
        }
    }
    let rows = db_of(&ctx)?
        .query(
            "INSERT INTO workflow_test_runs (sub_account_id, account_id, id, workflow_id, record_id, real, status, steps, started_by_kind, started_by_id)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) RETURNING id, sub_account_id, workflow_id, record_id, real, status, steps, row_version",
            &[
                Param::from(scope.sub_account_id.clone()),
                Param::from(&scope.account_id),
                Param::from(&test_id),
                Param::from(&row.id),
                Param::from(&record_id),
                Param::from(plan.real),
                Param::from(status),
                Param::json(&Value::Array(results)),
                Param::from(ctx.tenant.principal.kind.as_str()),
                Param::from(&ctx.tenant.principal.id),
            ],
        )
        .await?;
    let test = rows.first().ok_or_else(|| Error::other("workflow_test_runs kept no row"))?;
    log_test(&ctx, test);
    Ok(test_out(&ctx, test))
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let scope = scope_of(&ctx);
    let rows = db_of(&ctx)?
        .query(
            "SELECT id, sub_account_id, workflow_id, record_id, real, status, steps, row_version FROM workflow_test_runs WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL",
            &[Param::from(scope.sub_account_id.clone()), Param::from(&scope.account_id), Param::from(s(&input, "id").unwrap_or(""))],
        )
        .await?;
    let Some(test) = rows.first() else { return Err(not_found().into()) };
    let record_id = test.string("record_id");
    let place = Place { sub_account_id: test.string("sub_account_id"), account_id: scope.account_id.clone() };
    if unseen_ids(&ctx, &place, std::slice::from_ref(&record_id)).await?.contains(&record_id) {
        return Err(not_found().into());
    }
    workflow_or_404(db_of(&ctx)?, &scope, &test.string("workflow_id"), false, false).await?;
    Ok(test_out(&ctx, test))
}

fn message_of(error: &Error) -> String {
    if let Some(failed) = CodeStepError::of(error) {
        return failed.message;
    }
    if let Some(refused) = Refused::of(error) {
        return refused.message;
    }
    if let Some(refused) = WalletRefused::of(error) {
        return refused.message;
    }
    error.to_string()
}

struct Tried {
    shown: Value,
    output: Value,
    error: Option<String>,
    cost: Value,
    printed: Option<Vec<String>>,
}

fn one_step(row: &crate::store::WorkflowRow, target: &Value, record_id: Option<&str>, trigger: &Obj, dry: bool) -> Value {
    let mut extra = Obj::new();
    extra.insert("input".into(), Value::Object(trigger.clone()));
    json!({
        "workflowId": row.id,
        "stepId": s(target, "id").unwrap_or(""),
        "recordId": record_id,
        "testId": new_id(),
        "revision": row.revision,
        "version": null,
        "dry": dry,
        "log": [entry(None, "started", None, extra)],
    })
}

#[allow(clippy::too_many_arguments)]
async fn try_step(ctx: &Ctx, row: &crate::store::WorkflowRow, draft: &Value, target: &Value, record_id: Option<&str>, trigger: &Obj, values: &Values, visitor: &Untrusted, tried: &mut Tried) -> Result<(), Error> {
    let kind = s(target, "kind").unwrap_or("");
    let shown_only = kind == "ai" && is_internal_agent(ctx.tenant.principal.kind) && reaches_others(target);
    if kind == "formatter" {
        let inputs: Vec<Value> = target.get("inputs").and_then(Value::as_array).map(|l| l.iter().map(|i| render_deep(i, &**values)).collect()).unwrap_or_default();
        let mut shown = Map::new();
        shown.insert("inputs".into(), Value::Array(inputs.clone()));
        let options = target.get("options").map(|options| render_deep(options, &**values));
        if let Some(options) = &options {
            shown.insert("options".into(), options.clone());
        }
        tried.shown = Value::Object(shown);
        let options = options.and_then(|options| options.as_object().cloned()).unwrap_or_default();
        let made = format(s(target, "op").unwrap_or(""), &inputs, &options).map_err(Error::other)?;
        let mut output = Map::new();
        output.insert(s(target, "output").unwrap_or("").to_owned(), made);
        tried.output = Value::Object(output);
    } else if kind == "code" {
        let inputs = render_deep(target.get("inputs").unwrap_or(&Value::Null), &handed_on(&**values));
        let mut shown = Map::new();
        if !inputs.is_null() || target.get("inputs").is_some() {
            shown.insert("inputs".into(), inputs.clone());
        }
        tried.shown = Value::Object(shown);
        let scope = Scope { account_id: row.account_id.clone(), sub_account_id: row.sub_account_id.clone() };
        let options = CodeOptions { only_record: Some(record_id.map(str::to_owned)), record: None, ask: None, for_agent: crate::agent_tool::offered(&row.draft).is_some() };
        let ran = run_code_step(ctx, &scope, target, inputs.as_object().cloned().unwrap_or_default(), options).await?;
        tried.output = ran.run.outputs.map(Value::Object).unwrap_or(Value::Null);
        tried.error = ran.run.error;
        tried.cost = match ran.cost {
            Some((amount_micros, currency)) => json!({ "amountMicros": amount_micros, "currency": currency }),
            None => Value::Null,
        };
        tried.printed = Some(ran.run.printed);
    } else if kind == "webhook" {
        let request = webhook_request(target, &**values);
        tried.shown = json!({ "method": request.method, "url": request.url, "body": request.body.map(|body| serde_json::from_str(&body).unwrap_or(Value::Null)) });
        let asked = one_step(row, target, record_id, trigger, false);
        let out = ctx
            .services
            .outside(
                Box::new(move |caller| {
                    Box::pin(async move {
                        match caller.call_with(TEST_STEP_TOOL, asked, NestedCallOptions::default()).await? {
                            CallResult::Ok { data, .. } => Ok(data),
                            CallResult::Err(error) => Err(Error::Tool(error)),
                        }
                    })
                }),
                Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::KeptAnswers) }),
            )
            .await?;
        tried.output = out.get("output").cloned().unwrap_or(Value::Null);
        tried.error = s(&out, "reason").map(str::to_owned);
    } else if kind == "ai" && !shown_only {
        let untrusted = untrusted_of(draft, Some(visitor.clone()));
        let asked = ai_call(target, &**values, record_id, &[], &*untrusted, trigger);
        tried.shown = Value::Object(asked.input.clone());
        let held = NestedCallOptions { held_to: Some(HeldTo { tools: Some(ai_step_tools(target)), live: None }), ..NestedCallOptions::default() };
        match ctx.tools().call_with(&asked.tool, Value::Object(asked.input), held).await? {
            CallResult::Err(error) => tried.error = Some(error.message),
            CallResult::Ok { data, .. } => {
                tried.output = data.clone();
                if s(&data, "outcome") == Some("failed") {
                    tried.error = s(&data, "reason").map(str::to_owned);
                }
                match data.get("cost") {
                    Some(Value::Null) => {}
                    Some(cost) => tried.cost = json!({ "amountMicros": cost.get("amountMicros").cloned().unwrap_or(Value::Null), "currency": "USD" }),
                    None => return Err(Error::other("Cannot read properties of undefined (reading 'amountMicros')")),
                }
            }
        }
    } else {
        let out = match ctx.tools().call(TEST_STEP_TOOL, one_step(row, target, record_id, trigger, !shown_only)).await? {
            CallResult::Ok { data, .. } => data,
            CallResult::Err(error) => return Err(Error::Tool(error)),
        };
        let pick = |name: &str| out.get(name).cloned().unwrap_or(Value::Null);
        tried.output = json!({ "outcome": pick("outcome"), "branch": pick("branch"), "reason": pick("reason"), "changes": pick("changes"), "sends": pick("sends"), "output": pick("output") });
    }
    Ok(())
}

async fn step(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let scope = scope_of(&ctx);
    let row = workflow_or_404(db, &scope, s(&input, "workflowId").unwrap_or(""), false, false).await?;
    let draft = parse_definition_value(&row.draft)?;
    let step_id = s(&input, "stepId").unwrap_or("").to_owned();
    let target = draft.get("steps").and_then(Value::as_array).and_then(|l| l.iter().find(|st| s(st, "id") == Some(step_id.as_str()))).cloned();
    let Some(target) = target else { return Err(invalid("stepId", &format!("This workflow has no step {step_id}.")).into()) };
    let record_id = s(&input, "recordId").map(str::to_owned);
    let mut trigger: Obj = input.get("values").and_then(Value::as_object).cloned().unwrap_or_default();
    let mut no_appointment = false;
    if let Some(record_id) = &record_id {
        let record = live_record(&ctx, &scope, record_id).await?;
        if trigger.is_empty() && s(&input, "eventId").is_none() && record.kind == "contact" {
            let (asked, facts) = own_appointment(&ctx, &draft, record_id).await?;
            no_appointment = asked && facts.is_empty();
            trigger = facts;
        }
    }
    if let Some(event_id) = s(&input, "eventId") {
        let started = find_enrollments(
            db,
            &format!("e.account_id = $1 AND {IN_REACH} AND e.workflow_id = $2 AND e.started_by->>'eventId' = $3 ORDER BY e.id LIMIT 50"),
            &[Param::from(&scope.account_id), Param::from(&row.id), Param::from(event_id)],
            false,
        )
        .await?;
        let mut facts: Option<Value> = None;
        for enrolled in &started {
            if !sees_enrolled(&ctx, enrolled).await? {
                continue;
            }
            facts = log_as_seen(&ctx, enrolled).await?.into_iter().find(|l| matches!(l.get("stepId"), Some(Value::Null))).and_then(|l| l.get("input").cloned());
            break;
        }
        match facts {
            Some(Value::Object(facts)) => {
                for (k, v) in facts {
                    trigger.insert(k, v);
                }
            }
            Some(Value::Array(list)) => {
                for (n, v) in list.into_iter().enumerate() {
                    trigger.insert(n.to_string(), v);
                }
            }
            _ => {}
        }
    }
    let (values, visitor): (Values, Untrusted) = match &record_id {
        None => {
            let held = trigger.clone();
            let values: Values = Arc::new(move |name: &str, _spot: Option<&MergeSpot>| -> Option<Value> { name.strip_prefix("trigger.").and_then(|rest| held.get(rest).cloned()) });
            (values, Arc::new(|_: &str| false))
        }
        Some(record_id) => {
            let got = record_values(&ctx, record_id, trigger.clone(), &merge_fields(&target), None).await?;
            (got.values, got.visitor)
        }
    };
    let words = MergeWords::load(db, &tenant_place(&ctx.tenant)?, &[]).await?;
    let kinds: Vec<String> = triggers_of(&draft).iter().filter_map(|t| s(t, "kind")).map(str::to_owned).collect();
    let values = amounts_told(values, &trigger, money_facts(&kinds), Some(&words));
    let mut filled = render_deep(&target, &*values);
    if let (Some("tool"), Some(tool), Some(input)) = (s(&target, "kind"), s(&target, "tool"), target.get("input")) {
        filled["input"] = render_input(tool, input, &*values);
    }
    let mut tried = Tried { shown: filled, output: Value::Null, error: None, cost: Value::Null, printed: None };
    if let Err(failure) = try_step(&ctx, &row, &draft, &target, record_id.as_deref(), &trigger, &values, &visitor, &mut tried).await {
        match &failure {
            Error::NeedsPerson(_) => return Err(failure),
            Error::Tool(error) if error.code == ErrorCode::ApprovalRequired => return Err(failure),
            _ => {}
        }
        tried.error = Some(message_of(&failure));
        tried.output = Value::Null;
    }
    if no_appointment {
        without_appointment(&mut tried.output);
    }
    let mut shown = tried.shown;
    if !trigger.is_empty()
        && let Value::Object(map) = &mut shown
    {
        map.insert("trigger".into(), Value::Object(trigger.clone()));
    }
    let data = json!({ "workflowId": row.id, "stepId": s(&target, "id").unwrap_or(""), "recordId": record_id });
    ctx.activity.event(BusinessEventInput::new("workflows.step-tested", data.as_object().cloned().unwrap_or_default()));
    let mut out = Map::new();
    out.insert("input".into(), shown);
    out.insert("output".into(), if tried.error.is_none() { tried.output } else { Value::Null });
    out.insert("error".into(), json!(tried.error));
    out.insert("cost".into(), tried.cost);
    if let Some(printed) = tried.printed {
        out.insert("printed".into(), json!(printed));
    }
    Ok(said_as_seen(&Value::Object(out), &hidden_addresses(&ctx.visibility.hidden_fields)))
}

pub fn tools() -> Vec<Tool> {
    let start_tool = workflow_tool(Tool {
        name: "workflows.test.start",
        calls: Some(Calls::Any),
        includes: vec![TEST_STEP_TOOL],
        title: "Test a workflow",
        description: "Runs a workflow on one Record before publishing: dry by default (what each step would read, change and send; a step it only shows says not-run), or for real on that Record only, each step as a run runs it. An agent's real test runs only on the Contact of the User it works for; on anyone else, and in a step that could reach someone else, it shows what would be sent and to whom. Each step's sends say what went, or would have gone, and to whom. Waits stop the test unless skipWaits. A workflow an appointment starts is tested on the Contact's latest one unless sample gives another. A real test of a workflow that charges money needs confirm. Tests never count in stats or live Enrollments.",
        input: z::object([
            ("workflowId", id()),
            ("recordId", id()),
            ("eventId", z::string().optional()),
            ("sample", z::record(z::string(), z::unknown()).optional()),
            ("real", z::boolean().default(false)),
            ("skipWaits", z::boolean().default(false)),
            ("live", z::boolean().default(false)),
            ("confirm", z::boolean().default(false)),
        ]),
        output: test_run(),
        tables: vec!["workflow_test_runs"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        examples: vec![json!({ "workflowId": EXAMPLE_ID, "recordId": EXAMPLE_ID })],
        handler: handler(start),
        ..Tool::default()
    });
    let get_tool = workflow_tool(Tool {
        name: "workflows.test.get",
        title: "Read a test run",
        description: "A test run and what each step read, changed and sent (or would have).",
        input: z::object([("id", id())]),
        output: test_run(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(get),
        ..Tool::default()
    });
    let step_tool = workflow_tool(Tool {
        name: "workflows.test.step",
        calls: Some(Calls::Any),
        includes: vec![SEND_LIMIT_CHECK, TEST_STEP_TOOL, "custom-values.list", "phone-numbers.list"],
        title: "Test one step",
        description: "Tests one step with real data: a Record, a past event, or values given. A formatter, a code step, an AI step (an agent's tools too) and a webhook's request really run, once; any other step, such as a message or a charge, is only shown.",
        input: z::object([
            ("workflowId", id()),
            ("stepId", key()),
            ("recordId", id().optional()),
            ("eventId", z::string().optional()),
            ("values", z::record(z::string(), z::unknown()).optional()),
        ]),
        output: z::object([("input", z::unknown()), ("output", z::unknown()), ("error", z::string().nullable()), ("cost", money().nullable()), ("printed", z::array(z::string()).optional())]),
        tables: vec!["workflow_test_runs"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        examples: vec![json!({ "workflowId": EXAMPLE_ID, "stepId": "fmt1" })],
        handler: handler(step),
        ..Tool::default()
    });
    vec![start_tool, get_tool, step_tool]
}
