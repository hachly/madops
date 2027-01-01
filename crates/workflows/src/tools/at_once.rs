// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use madops_base::context::{CallResult, Caller, Ctx, NestedCallOptions, OutsideAgain, OutsideOptions, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::kit::attempts::{AttemptRule, define_attempt_limit};
use madops_base::js::date_parse;
use madops_base::json::{iso_ms, stringify};
use madops_base::kit::lanes::Lanes;
use madops_base::shared::wall_clock::in_words;
use madops_base::record::state::find_records;
use madops_base::record::util::{EXAMPLE_ID, derived_id};
use madops_base::seams::engine::RunsNow;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, AttemptLimit, Exposure, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::agent_tool::{heard, offered, over, typed};
use crate::definition::start_of;
use crate::enrollments::{EnrollmentRow, end_enrollments, find_enrollments, log_entry};
use crate::js::Obj;
use crate::running::{RecordOf, StartInput, start_enrollment};
use crate::schemas::id;
use crate::timed::{place_zone_of, workflow_zone};
use crate::store::{db_of, invalid, not_found, scope_of, version_of, workflow_or_404};
use crate::tools::common::{MODULE, place_of, workflow_tool};
use crate::tools::enrollments::{live_definition, started_by};

const USE: &str = "workflows.tools.use";
const START: &str = "workflows.tools.start";
const LIMIT: Duration = Duration::from_secs(7);
const AGAIN_LATER: &str = "This tool can't be used again just now. Nothing was started.";
static BUSY: LazyLock<Lanes> = LazyLock::new(|| Lanes::new(8, 64));

static PER_TALK: LazyLock<AttemptLimit> = LazyLock::new(|| {
    define_attempt_limit("workflows.tools-per-talk", "conversation", AttemptRule { slow_after: None, pause_after: 20, pause_ms: 3_600_000, quiet_ms: 3_600_000 }, "refuse", "none", AGAIN_LATER)
});
static PER_BUSINESS: LazyLock<AttemptLimit> = LazyLock::new(|| {
    define_attempt_limit("workflows.tools-per-business", "sub-account", AttemptRule { slow_after: None, pause_after: 100, pause_ms: 60_000, quiet_ms: 60_000 }, "refuse", "none", AGAIN_LATER)
});

async fn use_now(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let until = Instant::now() + LIMIT;
    let (sub, account) = (scope_of(&ctx).sub_account_id.unwrap_or_default(), ctx.tenant.account_id.clone());
    let Some(lane) = BUSY.enter(&sub) else {
        return Err(ToolError::new(ErrorCode::QuotaExceeded, "Too many tools run for this business just now. Nothing was started; try again in a moment.").into());
    };
    ctx.services.count_attempt(PER_TALK.name, input["within"].as_str().unwrap_or("")).await?;
    ctx.services.count_attempt(PER_BUSINESS.name, &format!("{account}:{sub}")).await?;
    let proven = input["contactId"].is_string();
    let work = move |tools: Caller| {
        let work = async move {
            let out = match tools.call_with(START, input, NestedCallOptions { key: Some("start".to_owned()), ..NestedCallOptions::default() }).await? {
                CallResult::Ok { data, .. } => data,
                CallResult::Err(error) => return Err(error.into()),
            };
            let engine = crate::platform().seams.find::<dyn RunsNow>().ok_or_else(|| Error::other("the engine is not connected"))?;
            engine.run_now((&sub, &account, out["enrollmentId"].as_str().unwrap_or("")), until, Arc::new(lane)).await?;
            Ok(out)
        };
        Box::pin(work) as _
    };
    let out = ctx.services.outside(Box::new(work), Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::KeptAnswers) })).await?;
    let db = db_of(&ctx)?;
    let me = [Param::from(&ctx.tenant.account_id), Param::from(ctx.tenant.sub_account_id.clone()), Param::from(out["enrollmentId"].as_str())];
    let run = find_enrollments(db, "e.account_id = $1 AND e.sub_account_id = $2 AND e.id = $3", &me, true).await?.into_iter().next().ok_or_else(not_found)?;
    let definition = definition_of(db, &run).await?;
    let (run, ended) = end_if_over(&ctx, &definition, run).await?;
    let told = heard(&definition, &run, proven);
    let already = match date_parse(&run.started_at).filter(|_| out["already"] == true) {
        Some(at) => Some(format!("Already started at {}. Nothing was started again.", in_words(at, &workflow_zone(&definition, place_zone_of(&ctx).await?.as_deref())))),
        None => None,
    };
    let note = already.into_iter().chain(told.note.map(str::to_owned)).collect::<Vec<_>>().join(" ");
    let out = json!({ "enrollmentId": run.id, "worked": told.worked, "answer": told.rows, "note": Some(note).filter(|n| !n.is_empty()) });
    Ok(if ended { out } else { kept(&ctx, out) })
}

async fn definition_of(db: &Db, run: &EnrollmentRow) -> Result<Value, Error> {
    Ok(version_of(db, &run.account_id, &run.workflow_id, run.version).await?.map_or(Value::Null, |version| version.definition))
}

async fn end_if_over(ctx: &Ctx, definition: &Value, run: EnrollmentRow) -> Result<(EnrollmentRow, bool), Error> {
    if !over(definition, &run) {
        return Ok((run, false));
    }
    let ended = end_enrollments(ctx, std::slice::from_ref(&run), "A step ran out of time.").await?.into_iter().next();
    Ok((ended.unwrap_or(run), true))
}

async fn start(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let row = workflow_or_404(db, &scope_of(&ctx), input["workflowId"].as_str().unwrap_or(""), true, false).await?;
    let Some(version) = row.live_version.filter(|_| row.status == "published") else {
        return Err(invalid("workflowId", "This workflow is not published.").into());
    };
    let definition = live_definition(db, &row).await?;
    let tool = offered(&definition).ok_or_else(|| invalid("workflowId", "This workflow is not a tool for AI agents."))?;
    let inputs = typed(&tool, &input["inputs"]).map_err(|why| invalid("inputs", why))?;
    let within = input["within"].as_str().unwrap_or("");
    let about = format!("tool:{}", derived_id(&[&row.id, within, &stringify(&inputs)]));
    db.query("SELECT pg_advisory_xact_lock(hashtext($1))", &[Param::from(&about)]).await?;
    let minutes = if tool["looksUp"] == true { 0 } else { input["minutes"].as_i64().unwrap_or(24 * 60) };
    let since = iso_ms(ctx.now() - minutes * 60_000);
    let before = find_enrollments(
        db,
        "e.account_id = $1 AND e.sub_account_id = $2 AND e.workflow_id = $3 AND e.about = $4 AND NOT e.test AND (e.started_at > $5::timestamptz OR e.status = 'active') ORDER BY e.started_at DESC LIMIT 1",
        &[Param::from(&ctx.tenant.account_id), Param::from(ctx.tenant.sub_account_id.clone()), Param::from(&row.id), Param::from(&about), Param::from(since)],
        true,
    )
    .await?;
    if let Some(run) = before.into_iter().next() {
        let its = definition_of(db, &run).await?;
        let (run, _) = end_if_over(&ctx, &its, run).await?;
        if heard(&its, &run, true).worked != Some("no") {
            return Ok(kept(&ctx, json!({ "enrollmentId": run.id, "already": true })));
        }
    }
    let mut record = None;
    if let Some(contact) = input["contactId"].as_str() {
        if ctx.tenant.talking_to.as_deref() != Some(contact) {
            return Err(not_found().into());
        }
        let place = place_of(&scope_of(&ctx));
        let found = find_records(db, &place, &[contact.to_owned()], false).await?;
        let known = found.get(contact).filter(|r| r.kind == "contact" && r.deleted_at.is_none()).ok_or_else(not_found)?;
        record = Some(RecordOf { id: known.id.clone(), kind: known.kind.clone() });
    }
    let nowhere = || invalid("workflowId", "This workflow could not start.");
    let begin = StartInput {
        workflow_id: row.id.clone(),
        version,
        start: start_of(&definition).ok_or_else(nowhere)?,
        record,
        about: Some(about),
        started_by: started_by(&ctx),
        started: log_entry(ctx.now(), None, "started", Some("Started by an AI agent."), Obj::from_iter([("input".to_owned(), json!({ "inputs": inputs }))])),
        event_id: None,
        skipped: None,
    };
    let run = start_enrollment(&ctx, &begin).await?.ok_or_else(nowhere)?;
    Ok(json!({ "enrollmentId": run.id, "already": false }))
}

pub fn tools() -> Vec<Tool> {
    let input = z::object([
        ("workflowId", id()),
        ("inputs", z::record(z::string(), z::unknown())),
        ("contactId", id().optional()),
        ("within", z::string().min(1).max(200).describe("The call or conversation in which the same inputs start it once.")),
        ("minutes", z::number().int().min(1).optional().describe("How long they do, a day unless given.")),
    ]);
    let started = z::object([("enrollmentId", id()), ("already", z::boolean())]);
    let answer = z::object([
        ("enrollmentId", id()),
        ("worked", z::enumeration(&["yes", "no", "not sure"]).nullable()),
        ("answer", z::array(z::object([("name", z::string()), ("value", z::string())]))),
        ("note", z::string().nullable()),
    ]);
    let tool = |name, title, description, nested_in: Option<Vec<&'static str>>, output, run| {
        workflow_tool(Tool {
            name,
            title,
            description,
            input: input.clone(),
            output,
            tables: vec!["workflow_enrollments"],
            action_class: ActionClass::Irreversible,
            permission: Permission { module: MODULE, action: RoleAction::Edit },
            principals: vec![PrincipalKind::LiveAiAgent],
            exposure: Exposure::Unlisted { reason: "Runs a Workflow for an AI agent in a conversation." },
            includes: nested_in.is_none().then_some(START).into_iter().collect(),
            attempt_limits: if nested_in.is_none() { vec![PER_TALK.clone(), PER_BUSINESS.clone()] } else { Vec::new() },
            nested_in,
            examples: vec![json!({ "workflowId": EXAMPLE_ID, "inputs": { "people": 5 }, "within": EXAMPLE_ID })],
            handler: run,
            ..Tool::default()
        })
    };
    vec![
        tool(USE, "Use a Workflow as a tool", "Runs a published Workflow whose trigger is agent-tool.used at once with the inputs given, for the Contact in the conversation when they have proven who they are, and waits up to 7 seconds for its answer.", None, answer, handler(use_now)),
        tool(START, "Start a Workflow used as a tool", "Starts the run of workflows.tools.use, or finds the one the same inputs started.", Some(vec![USE]), started, handler(start)),
    ]
}
