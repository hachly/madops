// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};

use madops_base::context::{Ctx, NestedCallOptions, OutsideOptions};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::kit::{UsageWhere, record_usage, secrets};
use madops_base::record::Place;
use madops_base::record::fields::{LoadFields, hidden_keys, load_fields};
use madops_base::record::filter::{FilterEnvOptions, QueryOptions, Reader, filter_env, query_records};
use madops_base::record::state::find_records;
use madops_base::seams::code_runtime::{AskPerson, CallToolError, CodeRun, CodeRunResult, CodeRuntime, ToolFailure, hold_code_reach};
use madops_base::shared::wallet_stopped;
use madops_base::tenant::is_internal_agent;
use madops_base::tool::{ActionClass, HeldReservation, ReserveRequest};
use regex::Regex;
use serde_json::{Value, json};

use crate::js::Obj;
use crate::store::Scope;
use crate::tools::common::{catalogue, closed_tool_reason, code_runtime, guide_price};

pub const CODE_USAGE_ITEM: &str = "code.run";

pub fn code_run_cost(metered_ms: i64) -> i64 {
    match guide_price() {
        None => 0,
        Some(price) => price(CODE_USAGE_ITEM, metered_ms as f64).unwrap_or(0),
    }
}

pub static UUIDS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}").expect("uuids"));

const CREDENTIAL_PURPOSE: &str = "workflows.credential";

const CODE_STEP_MARK: &str = "\u{1}workflows.code-step\u{1}";

#[derive(Clone, Debug, PartialEq)]
pub struct CodeStepError {
    pub message: String,
    pub wallet_refused: Option<(String, Option<String>)>,
}

impl CodeStepError {
    pub fn new(message: impl Into<String>) -> Self {
        CodeStepError { message: message.into(), wallet_refused: None }
    }

    pub fn into_error(self) -> Error {
        let wallet = self.wallet_refused.map(|(reason, sub)| json!({ "reason": reason, "subAccountId": sub }));
        Error::other(format!("{CODE_STEP_MARK}{}", json!({ "message": self.message, "walletRefused": wallet })))
    }

    pub fn of(error: &Error) -> Option<CodeStepError> {
        let Error::Other(text) = error else { return None };
        let held: Value = serde_json::from_str(text.strip_prefix(CODE_STEP_MARK)?).ok()?;
        let wallet = held.get("walletRefused").filter(|w| w.is_object()).map(|w| {
            (w.get("reason").and_then(Value::as_str).unwrap_or("").to_owned(), w.get("subAccountId").and_then(Value::as_str).map(str::to_owned))
        });
        Some(CodeStepError { message: held.get("message").and_then(Value::as_str).unwrap_or("").to_owned(), wallet_refused: wallet })
    }
}

async fn open_secrets(db: &Db, scope: &Scope, step: &Value) -> Result<BTreeMap<String, String>, Error> {
    let mut out = BTreeMap::new();
    let Some(Value::Object(named)) = step.get("secrets") else { return Ok(out) };
    for (name, credential_id) in named {
        let rows = db
            .query(
                "SELECT secret_id FROM workflow_credentials WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2 AND id = $3 AND deleted_at IS NULL",
                &[Param::from(&scope.account_id), Param::from(scope.sub_account_id.clone()), Param::from(credential_id.as_str().unwrap_or("").to_owned())],
            )
            .await?;
        let Some(secret_id) = rows.first().and_then(|r| r.str("secret_id")).filter(|s| !s.is_empty()) else {
            return Err(CodeStepError::new(format!("The credential this step names as secrets.{name} is gone; choose another and publish again.")).into_error());
        };
        let Some(value) = secrets::get(db, &secret_id, CREDENTIAL_PURPOSE).await? else {
            return Err(CodeStepError::new(format!("The credential this step names as secrets.{name} has no secret stored.")).into_error());
        };
        out.insert(name.clone(), value);
    }
    Ok(out)
}

pub struct CodeOutcome {
    pub run: CodeRunResult,
    pub cost: Option<(i64, String)>,
}

async fn hidden_held(ctx: &Ctx, place: &Place, record_id: &str) -> Result<Vec<String>, Error> {
    if ctx.visibility.hidden_fields.is_empty() {
        return Ok(Vec::new());
    }
    let db = ctx.db()?;
    let found = find_records(db, place, &[record_id.to_owned()], false).await?;
    let Some(found) = found.get(record_id) else { return Ok(Vec::new()) };
    let hidden: Vec<String> = hidden_keys(&load_fields(db, place, Some(&found.kind), LoadFields::default()).await?, &ctx.visibility).into_iter().collect();
    if hidden.is_empty() {
        return Ok(Vec::new());
    }
    let mut all = ctx.visibility.clone();
    all.hidden_fields = Vec::new();
    let env = filter_env(db, place, &found.kind, Reader::Visibility(&all), FilterEnvOptions { linked: Some(false), ..FilterEnvOptions::default() }).await?;
    let mut held: Vec<String> = Vec::new();
    for field in hidden {
        let filter = json!({ "field": field, "op": "not_empty" });
        let options = QueryOptions { filter: Some(&filter), ids: Some(vec![record_id.to_owned()]), limit: Some(1), ..QueryOptions::default() };
        let got = query_records(db, &env, &all, &options).await.ok();
        if got.is_some_and(|g| g.ids.iter().any(|id| id == record_id)) {
            held.push(field);
        }
    }
    Ok(held)
}

#[derive(Default)]
pub struct CodeOptions {
    pub only_record: Option<Option<String>>,
    pub record: Option<(String, Place)>,
    pub ask: Option<AskPerson>,
    pub for_agent: bool,
}

pub async fn run_code_step(ctx: &Ctx, scope: &Scope, step: &Value, inputs: Obj, options: CodeOptions) -> Result<CodeOutcome, Error> {
    let runtime: Arc<dyn CodeRuntime> = match code_runtime() {
        Some(runtime) => runtime,
        None => return Err(CodeStepError::new("The customer code runtime is not connected to this server, so code steps cannot run yet.").into_error()),
    };
    let step_id = step.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
    let hosts: Vec<String> = step.get("allowHosts").and_then(Value::as_array).map(|l| l.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
    let reach = hold_code_reach(ctx, &hosts, &format!("This code step ({step_id})"), options.ask.clone()).await?;
    let db = ctx.db()?;
    let values = open_secrets(db, scope, step).await?;
    let testing = options.only_record.is_some();
    let for_agent = options.for_agent;
    let by_agent = is_internal_agent(ctx.tenant.principal.kind);
    let chosen = options.only_record.clone().flatten();
    let held = ctx.services.reserve(ReserveRequest { item: CODE_USAGE_ITEM.to_owned(), units: runtime.max_metered_ms(None) as f64, sub_account_id: None, hold_days: None }).await?;
    if let Some(HeldReservation::Refused { reason, sub_account_id, .. }) = &held {
        let mut refused = CodeStepError::new(wallet_stopped("This code run did not start", reason, None));
        refused.wallet_refused = Some((reason.clone(), sub_account_id.clone()));
        return Err(refused.into_error());
    }
    let tenant = ctx.tenant.sub_account_id.clone().unwrap_or_else(|| ctx.tenant.account_id.clone());
    let record = options.record.clone();
    let hidden = match &record {
        Some((id, place)) => hidden_held(ctx, place, id).await?,
        None => Vec::new(),
    };
    let source = step.get("source").and_then(Value::as_str).unwrap_or("").to_owned();
    let queue = Arc::new(tokio::sync::Mutex::new(()));
    let work_runtime = runtime.clone();
    let run_value = ctx
        .services
        .outside(
            Box::new(move |tools| {
                Box::pin(async move {
                    let record_id = record.as_ref().map(|(id, _)| id.clone());
                    let hidden = Arc::new(hidden);
                    let chosen = Arc::new(chosen);
                    let call_tool: madops_base::seams::code_runtime::CallTool = Arc::new(move |name: String, input: Value, stopped| {
                        let tools = tools.clone();
                        let queue = queue.clone();
                        let hidden = hidden.clone();
                        let chosen = chosen.clone();
                        let record_id = record_id.clone();
                        Box::pin(async move {
                            let _turn = queue.lock().await;
                            if *stopped.borrow() {
                                return Err(CallToolError::Failure(ToolFailure::new("cancelled", "The code run ended before this tool call started.")));
                            }
                            let why = if name == "workflows.code.run" { Some("workflows.code.run is not available to code: a code step cannot run another code step.".to_owned()) } else { closed_tool_reason(&name) };
                            let why = why.or_else(|| for_agent.then(|| "A tool an agent uses can't call our tools from code.".to_owned()));
                            if let Some(why) = why {
                                return Err(CallToolError::Failure(ToolFailure::new("forbidden", why)));
                            }
                            if let Some(not_here) = outside_test(testing, by_agent, chosen.as_ref().as_deref(), &name, &input) {
                                return Err(CallToolError::Failure(ToolFailure::new("forbidden", not_here)));
                            }
                            let result = tools.call_with(&name, input, NestedCallOptions { as_own_action: true, ..NestedCallOptions::default() }).await?;
                            let data = match result {
                                madops_base::context::CallResult::Ok { data, .. } => data,
                                madops_base::context::CallResult::Err(error) => return Err(CallToolError::Failure(ToolFailure::new(error.code.as_str(), error.message))),
                            };
                            let answered = data.get("id").and_then(Value::as_str);
                            if let Some(record_id) = &record_id
                                && !hidden.is_empty()
                                && answered == Some(record_id.as_str())
                            {
                                let named: Vec<String> = hidden.iter().map(|f| format!("the field \"{f}\"")).collect();
                                return Err(CallToolError::Failure(ToolFailure::new(
                                    "forbidden",
                                    format!("No permission: the publisher's Role keeps {} of this Record hidden, so code may not read it through {name}. Someone whose Role sees it must publish the workflow again.", named.join(", ")),
                                )));
                            }
                            Ok(data)
                        })
                    });
                    let run = work_runtime.run(CodeRun { tenant, source, inputs, shared_inputs: None, node_threads: None, secrets: values, reach, call_tool, limits: None }).await?;
                    serde_json::to_value(run).map_err(|e| Error::other(e.to_string()))
                })
            }),
            Some(OutsideOptions { limit_seconds: None, again: Err("a code step's code may send to its hosts, which take no key of ours, so run again it could act twice".to_owned()) }),
        )
        .await?;
    let run: CodeRunResult = serde_json::from_value(run_value).map_err(|e| Error::other(e.to_string()))?;
    let mut usage = json!({ "key": format!("workflows:code-run:{}", new_id()), "item": CODE_USAGE_ITEM, "quantity": run.metered_ms });
    if let Some(HeldReservation::Reserved { id, .. }) = &held {
        usage["reservationId"] = json!(id);
    }
    record_usage(&ctx.activity, &usage, UsageWhere::default())?;
    let ours = (code_run_cost(run.metered_ms), "USD".to_owned());
    let shown = ctx.services.shown_prices(&[(CODE_USAGE_ITEM.to_owned(), run.metered_ms as f64)], vec![Some(ours.clone())]).await?;
    let first = match shown {
        None => Some(ours.clone()),
        Some(list) => list.into_iter().next().flatten(),
    };
    Ok(CodeOutcome { run, cost: if first.as_ref() == Some(&ours) { Some(ours) } else { None } })
}

fn outside_test(testing: bool, by_agent: bool, chosen: Option<&str>, name: &str, input: &Value) -> Option<String> {
    if !testing {
        return None;
    }
    let tools = catalogue();
    let tool = tools.iter().find(|t| t.name == name)?;
    if tool.action_class == ActionClass::Read {
        return None;
    }
    if by_agent {
        return Some(format!("In an agent's test, code only reads: {name} could reach a customer, so the test does not run it."));
    }
    let text = madops_base::json::stringify(input);
    let mut ids: Vec<String> = Vec::new();
    for m in UUIDS.find_iter(&text) {
        if !ids.iter().any(|i| i == m.as_str()) {
            ids.push(m.as_str().to_owned());
        }
    }
    if let Some(chosen) = chosen.filter(|c| !c.is_empty())
        && ids.iter().any(|i| i == chosen)
        && ids.len() == 1
    {
        return None;
    }
    Some(match chosen.filter(|c| !c.is_empty()) {
        Some(_) => format!("A test acts only on the Record it runs on; {name} here names {}, so the test does not run it.", if ids.is_empty() { "no Record" } else { "something else" }),
        None => format!("A test with no Record changes nothing; {name} would, so the test does not run it. Test it on a Record."),
    })
}
