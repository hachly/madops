// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use axum::body::Bytes;
use futures::FutureExt;
use madops_base_core::clock::{Clock, OffsetClock};
use madops_base_core::context::CallResult;
use madops_base_core::error::Error;
use madops_base_core::tenant::TenantContext;
use madops_base_core::tool::Surface;
use madops_base_runtime::{BatchCall, CallOptions, HarnessHook, Platform, WalletRefusal};
use madops_base_shared::words;
use serde_json::{Value, json};

use crate::reply::{Answer, Reply};
use crate::Front;

pub(crate) mod contracts;
pub(crate) mod fixtures;
pub(crate) mod permissions;
pub(crate) mod runtime_faults;
pub use runtime_faults::run_original;

pub const HARNESS_PREFIX: &str = "/__harness/";
pub const API_PREFIX: &str = "/__harness/api/";
pub const NOW_HEADER: &str = "x-harness-now";
pub const FROZEN_HEADER: &str = "x-harness-frozen";
pub const SCHEME_HEADER: &str = "x-harness-scheme";
pub const LOST_COMMIT: &str = "the harness lost ";

static LOSING: Mutex<Option<HashMap<String, u32>>> = Mutex::new(None);
static UNEXPECTED: Mutex<Vec<Value>> = Mutex::new(Vec::new());
static REFUSALS: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn lock<T>(held: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    held.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub fn unexpected(problem: &str, tool: &str) {
    if problem.starts_with(LOST_COMMIT) {
        return;
    }
    eprintln!("{}", json!({ "level": "ERROR", "message": "unexpected tool error", "tool": tool, "error": problem }));
    lock(&UNEXPECTED).push(json!({ "tool": tool, "error": problem }));
}

pub fn refused(reason: &str) {
    lock(&REFUSALS).push(reason.to_owned());
}

pub fn lose_commit(options: &mut CallOptions, tool: &str) {
    let mut losing = lock(&LOSING);
    let left = losing.get_or_insert_with(HashMap::new).entry(tool.to_owned()).or_insert(0);
    if *left == 0 {
        return;
    }
    *left -= 1;
    let name = tool.to_owned();
    let earlier = options.before_release.take();
    options.before_release = Some(Arc::new(move |db, data, counted| {
        let name = name.clone();
        let earlier = earlier.clone();
        async move {
            if let Some(earlier) = earlier {
                earlier(db, data, counted).await?;
            }
            Err(Error::other(format!("{LOST_COMMIT}{name}'s commit after its handler ran")))
        }
        .boxed()
    }));
}

#[derive(Default)]
pub struct HarnessClock {
    live: OffsetClock,
    frozen: Mutex<Option<i64>>,
    pub between_passes: tokio::sync::Mutex<()>,
}

impl Clock for HarnessClock {
    fn now(&self) -> i64 {
        lock(&self.frozen).unwrap_or_else(|| self.live.now())
    }
}

#[derive(Default)]
pub struct HarnessState {
    clock: OnceLock<Arc<HarnessClock>>,
    platform: OnceLock<Platform>,
    hooks: OnceLock<Vec<(&'static str, HarnessHook)>>,
}

impl HarnessState {
    pub(crate) fn active(&self) -> bool {
        self.platform.get().is_some()
    }

    pub(crate) async fn begin_advance(&self) -> Option<tokio::sync::MutexGuard<'_, ()>> {
        let between = self.clock.get()?.between_passes.lock().await;
        if let (Some(platform), Some(hooks)) = (self.platform.get(), self.hooks.get()) {
            for (_, hook) in hooks.iter().filter(|(_, hook)| hook.name == "rest") {
                let _ = (hook.run)(platform.clone(), Value::Null).await;
            }
        }
        Some(between)
    }

    pub fn follow_clock(&self, headers: &axum::http::HeaderMap) {
        let now = headers.get(NOW_HEADER).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<i64>().ok());
        if let (Some(now), Some(clock)) = (now, self.clock.get()) {
            clock.live.set_offset(now - chrono::Utc::now().timestamp_millis());
            *lock(&clock.frozen) = headers.contains_key(FROZEN_HEADER).then_some(now);
        }
    }

    pub fn setup(&self, clock: Arc<HarnessClock>, platform: Platform, hooks: Vec<(&'static str, HarnessHook)>) {
        let _ = self.clock.set(clock);
        let _ = self.platform.set(platform);
        let _ = self.hooks.set(hooks);
    }
}

fn result_value(result: CallResult) -> Value {
    match result {
        CallResult::Ok { data, operation } => json!({ "ok": true, "data": data, "operation": operation }),
        CallResult::Err(error) => json!({ "ok": false, "error": error.body() }),
    }
}

fn batch_call(call: &Value) -> Result<BatchCall, String> {
    let wallet_refused = match call.get("walletRefused") {
        Some(wallet) => Some(WalletRefusal {
            reason: wallet["reason"].as_str().ok_or("reason")?.to_owned(),
            message: wallet["message"].as_str().ok_or("message")?.to_owned(),
            item: wallet["item"].as_str().ok_or("item")?.to_owned(),
            units: wallet["units"].as_f64().ok_or("units")?,
            sub_account_id: wallet["subAccountId"].as_str().map(str::to_owned),
        }),
        None => None,
    };
    Ok(BatchCall {
        name: call["name"].as_str().ok_or("name")?.to_owned(),
        input: call["input"].clone(),
        operation_id: call.get("operationId").cloned(),
        approval_id: call["approvalId"].as_str().map(str::to_owned),
        for_approval: call["forApproval"].as_str().map(str::to_owned),
        confirmed: call["confirmed"] == true,
        wallet_refused,
        before_release: None,
        caused_at: None,
        started_with: None,
    })
}

fn options_of(given: &Value) -> Result<CallOptions, String> {
    let tenant: TenantContext = serde_json::from_value(given.get("tenant").cloned().unwrap_or(Value::Null)).map_err(|e| format!("tenant: {e}"))?;
    let surface = given.get("surface").and_then(Value::as_str).and_then(Surface::parse).ok_or("surface")?;
    let mut options = CallOptions::new(tenant, surface);
    options.operation_id = given.get("operationId").cloned().filter(|v| !v.is_null());
    options.approval_id = given.get("approvalId").and_then(Value::as_str).map(str::to_owned);
    options.our_prices = given.get("ourPrices").and_then(Value::as_bool).unwrap_or(false);
    options.auto = given.get("auto").and_then(Value::as_bool).unwrap_or(false);
    options.client_address = given.get("clientAddress").and_then(Value::as_str).map(str::to_owned);
    options.client_agent = given.get("clientAgent").and_then(Value::as_str).map(str::to_owned);
    if let Some(job) = given.get("job").filter(|j| j.is_object()) {
        options.job = Some(madops_base_runtime::Job {
            entry_id: job.get("entryId").and_then(Value::as_str).unwrap_or_default().to_owned(),
            started_by: job.get("startedBy").and_then(Value::as_str).unwrap_or_default().to_owned(),
            approved: job.get("approved").and_then(Value::as_bool).unwrap_or(false),
        });
    }
    if let Some(part_of) = given.get("partOf").filter(|p| p.is_object()) {
        options.part_of = Some(madops_base_runtime::PartOf {
            tool: part_of.get("tool").and_then(Value::as_str).unwrap_or_default().to_owned(),
            entry_id: part_of.get("entryId").and_then(Value::as_str).unwrap_or_default().to_owned(),
        });
    }
    Ok(options)
}

impl Front {
    pub(crate) async fn harness_answer(&self, path: &str, body: Bytes) -> Answer {
        let given: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let route = &path[HARNESS_PREFIX.len()..];
        let ok = |value: Value| Reply::default().json(200, &value);
        let bad = |message: String| Reply::default().json(400, &json!({ "error": message }));
        match route {
            "input-schema" => {
                let name = given["name"].as_str().unwrap_or_default();
                match self.rest.runtime().registry().get(name) {
                    Some(tool) => ok(madops_base_kit::input_json_schema(&tool)),
                    None => bad(format!("no tool {name} in the registry")),
                }
            }
            "words" => {
                let text = |key: &str| given[key].as_str().unwrap_or_default();
                let language = words::language_of(Some(text("language")));
                let money = words::money_said(language, 1_234_500_000, "EUR");
                ok(json!({
                    "said": words::counted(language, text("key"), given["count"].as_u64().unwrap_or_default(), &[]),
                    "number": words::number_said(language, "4.8"),
                    "sms": words::sms_said(&money),
                    "money": money,
                    "date": words::long_date(language, given["at"].as_i64().unwrap_or_default()),
                }))
            }
            "catalogue" => {
                let tools = self.rest.runtime().registry().tools();
                let manifest = match madops_base_kit::cli::cli_manifest(tools.iter().map(AsRef::as_ref)) {
                    Ok(manifest) => manifest,
                    Err(error) => return bad(error.to_string()),
                };
                let routes: serde_json::Map<_, _> = tools.iter().map(|tool| {
                    let route = crate::rest_route(tool);
                    (tool.name.to_owned(), json!({ "path": route.path, "method": route.method.as_str(), "changes": tool.changes(), "core": tool.mcp_core }))
                }).collect();
                let bindings: Vec<_> = tools.iter().filter(|tool| tool.ingress.is_some() || !tool.includes.is_empty())
                    .map(|tool| json!({"name": tool.name, "ingress": tool.ingress.is_some(), "includes": tool.includes}))
                    .collect();
                ok(json!({ "manifest": manifest, "routes": routes, "bindings": bindings }))
            }
            "hook/permissions/original" => match permissions::original(&given).await {
                Ok(value) => ok(value),
                Err(error) => Reply::default().json(500, &json!({ "error": error.to_string() })),
            },
            "clock" => {
                let Some(clock) = self.harness.clock.get() else { return bad("no harness clock".into()) };
                if let Some(offset) = given.get("offsetMs").and_then(Value::as_f64) {
                    clock.live.set_offset(offset as i64);
                    *lock(&clock.frozen) = None;
                }
                ok(json!({ "now": self.clock.now(), "offsetMs": clock.live.offset() }))
            }
            "accepts" | "estimate" => {
                let runtime = self.rest.runtime();
                let Some(tool) = given["tool"].as_str().and_then(|name| runtime.registry().get(name)) else { return bad("tool".into()) };
                if route == "accepts" {
                    return ok(json!(tool.input.parse(&given["input"]).is_ok()));
                }
                let Some(spends) = &tool.spends else { return bad("no estimate".into()) };
                let price = runtime.seams().find::<dyn madops_base_core::reservations::Reservations>().and_then(|wallet| wallet.guide_price());
                ok(json!((spends.estimate)(&given["input"], price.as_ref())))
            }
            "log-standing" => {
                let Ok(tenant) = serde_json::from_value(given["tenant"].clone()) else { return bad("tenant".into()) };
                let Some(name) = given["tool"].as_str() else { return bad("tool".into()) };
                let Some(id) = given["entryId"].as_str() else { return bad("entryId".into()) };
                let events = given["events"].as_array().into_iter().flatten().map(fixtures::event).collect();
                match self.rest.runtime().log_standing(&tenant, name, id, fixtures::line(&given["line"]), events).await {
                    Ok(status) => ok(json!(status)),
                    Err(error) => bad(error.to_string()),
                }
            }
            "run-batch" => {
                let options = match options_of(&given["options"]) {
                    Ok(options) => options,
                    Err(problem) => return bad(problem),
                };
                let Some(calls) = given["calls"].as_array() else { return bad("calls".into()) };
                let calls = match calls.iter().map(batch_call).collect::<Result<Vec<_>, _>>() {
                    Ok(calls) => calls,
                    Err(problem) => return bad(problem),
                };
                match self.rest.runtime().run_batch(calls, &options.tenant, options.surface).await {
                    Ok(results) => ok(Value::Array(results.into_iter().map(result_value).collect())),
                    Err(error) => Reply::default().json(500, &json!({ "error": error.to_string() })),
                }
            }
            "hook/runtime/pooled-tenants" => {
                let Some(platform) = self.harness.platform.get() else { return bad("the harness is not set up".into()) };
                match runtime_faults::pooled_tenants(&platform.database).await {
                    Ok(states) => ok(states),
                    Err(error) => Reply::default().json(500, &json!({ "error": error.to_string() })),
                }
            }
            "run" => {
                let Some(name) = given.get("name").and_then(Value::as_str) else { return bad("name".into()) };
                let options = match options_of(given.get("options").unwrap_or(&Value::Null)) {
                    Ok(options) => options,
                    Err(problem) => return bad(problem),
                };
                let input = given.get("input").cloned().unwrap_or(Value::Null);
                let result = self.rest.runtime().run(name, input, options).await;
                ok(result_value(result))
            }
            "lose-commit" => {
                let Some(tool) = given.get("tool").and_then(Value::as_str) else { return bad("tool".into()) };
                let times = given.get("times").and_then(Value::as_u64).unwrap_or(1) as u32;
                *lock(&LOSING).get_or_insert_with(HashMap::new).entry(tool.to_owned()).or_insert(0) += times;
                ok(json!({}))
            }
            "hook/engine/raiseDue" => {
                let Some(platform) = self.harness.platform.get() else { return bad("the harness is not set up".into()) };
                let workers = platform.seams.all::<madops_base_runtime::module::DelayedWorker>();
                let Some(due) = workers.iter().find(|w| w.worker.name == "engine.due") else { return bad("no engine.due worker".into()) };
                let raise = async {
                    let count = platform.database.system(|db| async move {
                        let row = db.query_opt("SELECT count(*) AS n FROM engine.scheduled_event WHERE run_at <= now()", &[]).await?;
                        Ok(row.and_then(|r| r.i64("n")).unwrap_or_default())
                    }).await?;
                    (due.worker.run)(platform.clone()).await?;
                    Ok::<_, Error>(count)
                };
                match raise.await {
                    Ok(count) => ok(json!(count)),
                    Err(error) => Reply::default().json(500, &json!({ "error": error.to_string() })),
                }
            }
            "hook/engine/release" => {
                let Some(controls) = self.harness.platform.get().and_then(|p| p.seams.find::<madops_base_kit::outbox::RelayHarness>()) else {
                    return bad("the harness is not set up".into());
                };
                let Some(request) = given.get("request").and_then(Value::as_u64) else { return bad("request".into()) };
                match controls.release(request).await {
                    Ok(count) => ok(json!(count)),
                    Err(error) => Reply::default().json(500, &json!({ "error": error.to_string() })),
                }
            }
            "unexpected" => ok(Value::Array(std::mem::take(&mut *lock(&UNEXPECTED)))),
            "refusals" => ok(json!(std::mem::take(&mut *lock(&REFUSALS)))),
            _ if route.starts_with("each/") => {
                let name = &route["each/".len()..];
                let (Some(platform), Some(hooks)) = (self.harness.platform.get(), self.harness.hooks.get()) else { return bad("the harness is not set up".into()) };
                let mut answers = serde_json::Map::new();
                for (module, hook) in hooks.iter().filter(|(_, hook)| hook.name == name) {
                    match (hook.run)(platform.clone(), given.clone()).await {
                        Ok(value) => {
                            answers.insert((*module).to_owned(), value);
                        }
                        Err(error) => return Reply::default().json(500, &json!({ "error": format!("{module} {name}: {error}") })),
                    }
                }
                ok(Value::Object(answers))
            }
            _ => {
                let Some((module, name)) = route.strip_prefix("hook/").and_then(|r| r.split_once('/')) else { return bad(format!("no harness route {route}")) };
                let (Some(platform), Some(hooks)) = (self.harness.platform.get(), self.harness.hooks.get()) else { return bad("the harness is not set up".into()) };
                let Some((_, hook)) = hooks.iter().find(|(owner, hook)| *owner == module && hook.name == name) else { return bad(format!("{module} gives no harness hook {name}")) };
                match (hook.run)(platform.clone(), given).await {
                    Ok(value) => ok(value),
                    Err(error) => Reply::default().json(500, &json!({ "error": error.to_string() })),
                }
            }
        }
    }
}
