// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use madops_base::context::{CallResult, Ctx, OutsideOptions, kept};
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::ids::new_id;
use madops_base::javascript::no_main;
use madops_base::json::same_value;
use madops_base::kit::{UsageWhere, record_usage};
use madops_base::record::{EXAMPLE_ID, acting_user, db_of, not_found, one, place_of, record_tool, text};
use madops_base::reservations::{HeldItem, Reservations};
use madops_base::runtime::CallOptions;
use madops_base::seams::code_runtime::{CallTool, CallToolError, CodeLimit, CodeRun, CodeRunResult, SEND_LIMIT_CHECK, ToolFailure, code_runtime, hold_code_reach, normal_host};
use madops_base::shared::network::{is_ip_address, is_public_address};
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::{
    ActionClass, Calls, CostEstimate, HeldReservation, Permission, ReserveRequest, RoleAction, Spends, Surface, Tool, ToolNeed, UndoRule, estimate_at, handler,
};
use madops_base::z;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::access::Caller;
use crate::deps::{RUN_ITEM, iso_now, max_metered_ms, open_backend, run_cost};
use crate::schemas::{NAME, id, money};
use crate::store::{BackendRow, BackendState, MODULE, change_backend, create_backend, limit_key_of, load_backend, project_of, state_of, within_limit};
use crate::tools::rows::{APP_DATA, page_principals, project_object, project_token};
use crate::tools::tables::DEFINITION;
use crate::values::refuse_one;

pub const APP_TOOLS: [&str; 2] = ["sites.backend.rows.list", "sites.backend.rows.write"];

const CODE_FORM: &str = "async function main(input, tools) and returns an object from it, such as { total: 5 }";
const MAX_SOURCE: usize = 256 * 1024;
const MAX_FUNCTIONS: usize = 50;
const MAX_HOSTS: usize = 20;
const RUNS_PER_MINUTE: i64 = 60;

async fn role_here(db: &Db, tenant: &TenantContext, sub_account_id: &str) -> Result<Option<Value>, Error> {
    let Some(user_id) = acting_user(tenant) else { return Ok(None) };
    let here = one(
        db,
        "SELECT built_in, role_id::text AS role_id FROM sub_account_user_roles WHERE sub_account_id = $1 AND account_id = $2 AND user_id = $3",
        &[text(sub_account_id), text(&tenant.account_id), text(&user_id)],
    )
    .await?;
    let row = match here {
        Some(row) => Some(row),
        None => one(db, "SELECT built_in, role_id::text AS role_id FROM account_user_roles WHERE account_id = $1 AND user_id = $2", &[text(&tenant.account_id), text(&user_id)]).await?,
    };
    let Some(row) = row else { return Ok(None) };
    if let Some(role_id) = row.str("role_id").filter(|r| !r.is_empty()) {
        return Ok(Some(json!({ "roleId": role_id })));
    }
    Ok(row.str("built_in").filter(|b| matches!(b.as_str(), "owner" | "admin" | "user")).map(|b| json!({ "builtIn": b })))
}

static SCHEME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^https?://").expect("a fixed pattern"));
static PATH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/.*$").expect("a fixed pattern"));

fn public_host(host: &str) -> bool {
    let name = host.trim_end_matches('.').trim_matches(['[', ']']);
    if is_ip_address(name) {
        return is_public_address(name, &[]);
    }
    name.contains('.') && !name.ends_with(".localhost") && !name.ends_with(".internal") && !name.ends_with(".local")
}

fn hosts_of(hosts: &[String]) -> Result<Vec<String>, ToolError> {
    let mut out: Vec<String> = Vec::new();
    for (n, raw) in hosts.iter().enumerate() {
        let bare = SCHEME.replace(raw, "");
        let bare = PATH.replace(&bare, "");
        let Some(host) = normal_host(&bare) else {
            return Err(refuse_one(format!("hosts.{n}"), format!("\"{raw}\" is not a host name such as api.example.com.")));
        };
        if !public_host(&host) {
            return Err(refuse_one(format!("hosts.{n}"), format!("\"{raw}\" is not a public host such as api.example.com.")));
        }
        if !out.contains(&host) {
            out.push(host);
        }
    }
    Ok(out)
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value.and_then(Value::as_array).map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default()
}

fn log_of(run: &CodeRunResult) -> Vec<String> {
    run.printed.iter().cloned().chain(run.refused.iter().map(|r| format!("blocked: {}: {}", r.request, r.reason))).collect()
}

fn copy_version(copy: &Value) -> Value {
    if copy.is_null() { Value::Null } else { json!({ "version": copy.get("version").cloned().unwrap_or(Value::Null) }) }
}

fn version_of(copy: Option<&Value>) -> i64 {
    copy.and_then(|c| c.get("version")).and_then(Value::as_f64).map_or(0, |v| v as i64)
}

async fn deploy(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = iso_now(&ctx);
    let project_id = input["projectId"].as_str().unwrap_or("").to_owned();
    let name = input["name"].as_str().unwrap_or("").to_owned();
    let source = input.get("source").and_then(Value::as_str).map(str::to_owned);
    let promote = input.get("promote") == Some(&Value::Bool(true));
    if project_of(db, &place, &project_id, &now).await?.is_none() {
        return Err(not_found().into());
    }
    if !NAME.is_match(&name) {
        return Err(refuse_one("name", format!("\"{name}\" is not a function name: use lower-case letters, digits, \"-\" and \"_\", starting with a letter.")).into());
    }
    if source.is_none() && !promote {
        return Err(refuse_one("source", "Give the source to deploy to the preview, or promote: true to put the preview live.").into());
    }
    let existing = load_backend(db, &place, &project_id, true).await?;
    let before = state_of(existing.as_ref());
    let was = before.functions.get(&name).cloned();
    let was_preview = was.as_ref().and_then(|w| w.get("preview")).cloned().unwrap_or(Value::Null);
    let was_live = was.as_ref().and_then(|w| w.get("live")).cloned().unwrap_or(Value::Null);
    let mut preview = was_preview.clone();
    if source.is_none() && input.get("hosts").is_some() {
        return Err(refuse_one("hosts", "Hosts go with the source they are for: deploy the source again with them.").into());
    }
    let hosts = hosts_of(&strings(input.get("hosts").or_else(|| preview.get("hosts"))))?;
    if let Some(source) = &source {
        let unchanged = !preview.is_null() && preview.get("source").and_then(Value::as_str) == Some(source.as_str()) && same_value(preview.get("hosts").unwrap_or(&Value::Null), &json!(hosts));
        if !unchanged {
            let version = version_of(Some(&was_preview)).max(version_of(Some(&was_live))) + 1;
            let principal = &ctx.tenant.principal;
            preview = json!({
                "version": version,
                "source": source,
                "hosts": hosts,
                "deployedAt": now,
                "deployedBy": { "kind": principal.kind.as_str(), "id": principal.id, "onBehalfOf": principal.on_behalf_of },
            });
        }
    }
    if let Some(why) = preview.get("source").and_then(Value::as_str).and_then(|source| no_main(source, "function", CODE_FORM)) {
        return Err(refuse_one("source", why).into());
    }
    let mut live = was_live.clone();
    let mut app_role = before.app_role.clone();
    if promote {
        if preview.is_null() {
            return Err(refuse_one("promote", format!("The function \"{name}\" has no preview to put live; deploy its source first.")).into());
        }
        let live_hosts = strings(was_live.get("hosts"));
        let added: Vec<String> = hosts.into_iter().filter(|host| !live_hosts.contains(host)).collect();
        if !added.is_empty() {
            hold_code_reach(&ctx, &added, &format!("Putting the function {name} live"), None).await?;
        }
        live = preview.clone();
        if let Some(role) = role_here(db, &ctx.tenant, &place.sub_account_id).await? {
            app_role = role;
        }
    }
    let mut functions: Map<String, Value> = before.functions.as_object().cloned().unwrap_or_default();
    functions.insert(name.clone(), json!({ "preview": preview, "live": live }));
    if functions.len() > MAX_FUNCTIONS {
        return Err(refuse_one("name", format!("A backend has at most {MAX_FUNCTIONS} functions.")).into());
    }
    let next = BackendState { functions: Value::Object(functions), app_role, ..before.clone() };
    let answer = json!({ "name": name, "preview": copy_version(&preview), "live": copy_version(&live) });
    if existing.is_some() && same_value(&next.to_json(), &before.to_json()) {
        return Ok(kept(&ctx, answer));
    }
    let row = match &existing {
        Some(row) => row.clone(),
        None => create_backend(db, &place, &project_id, &now, acting_user(&ctx.tenant).is_some()).await?,
    };
    change_backend(&ctx, db, &place, &row, existing.is_none(), &next, &now).await?;
    Ok(answer)
}

pub fn deploy_tool() -> Tool {
    record_tool(Tool {
        name: "sites.backend.functions.deploy",
        title: "Deploy an app backend's function",
        description: "Deploys a server function of a site project's backend to its preview copy: JavaScript defining async main(input, tools), as a workflow code step, where tools.call reaches the project's own tables (sites.backend.rows.list and .write), the live copy as the project's App and the preview as whoever runs it, and fetch reaches only the hosts listed (HTTPS, never private addresses). promote copies the preview to live (needs publish in Sites), where the project's pages call it. Test the preview with sites.backend.functions.invoke.",
        input: z::object([
            ("projectId", id()),
            ("name", z::string().trim().min(1).max(100)),
            ("source", z::string().max(MAX_SOURCE).optional()),
            ("hosts", z::array(z::string().max(255)).max(MAX_HOSTS).optional()),
            ("promote", z::boolean().optional()),
        ]),
        output: z::object([
            ("name", z::string()),
            ("preview", z::object([("version", z::number().int())]).nullable()),
            ("live", z::object([("version", z::number().int())]).nullable()),
        ]),
        tables: vec!["app_backends"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        needs: vec![ToolNeed { action: RoleAction::Publish, module: None, for_: "putting a function live", when: Some(Arc::new(|input: &Value| input.get("promote") == Some(&Value::Bool(true)))) }],
        includes: vec![SEND_LIMIT_CHECK],
        copy: DEFINITION,
        examples: vec![
            json!({ "projectId": EXAMPLE_ID, "name": "quote", "source": "async function main(input, tools) { return { price: 40 + 10 * (input.hours ?? 1) }; }" }),
            json!({ "projectId": EXAMPLE_ID, "name": "quote", "source": "async function main(input) { return { ok: true }; }", "promote": true }),
        ],
        handler: handler(deploy),
        ..Tool::default()
    })
}

async fn app_version(ctx: &Ctx, backend: &BackendRow) -> Result<i64, Error> {
    let Some(role_id) = backend.app_role.get("roleId") else { return Ok(1) };
    let found = one(db_of(ctx)?, "SELECT version::text AS version FROM roles WHERE account_id = $1 AND id = $2", &[text(&ctx.tenant.account_id), madops_base::db::Param::from(role_id)]).await?;
    Ok(found.and_then(|r| r.i64("version")).unwrap_or(1))
}

fn right_of(name: &str) -> String {
    let found = crate::platform().and_then(|p| p.catalogue().into_iter().find(|t| t.name == name));
    match found {
        Some(tool) => format!("{}.{}", tool.permission.module, tool.permission.action.as_str()),
        None => name.to_owned(),
    }
}

#[allow(clippy::too_many_arguments)]
async fn run(ctx: &Ctx, backend: &BackendRow, function: &str, live_copy: bool, copy: &Value, input: Map<String, Value>) -> Result<CodeRunResult, Error> {
    let Some(runtime) = crate::platform().and_then(|p| code_runtime(&p.seams)) else {
        return Err(ToolError::new(ErrorCode::Internal, "The customer code runtime is not connected to this server, so functions cannot run yet.").into());
    };
    let tenant = ctx.tenant.sub_account_id.clone().unwrap_or_else(|| ctx.tenant.account_id.clone());
    let app = if live_copy {
        Some(TenantContext::new(
            ctx.tenant.account_id.clone(),
            ctx.tenant.sub_account_id.clone(),
            Principal { kind: PrincipalKind::App, id: backend.app_id.clone(), on_behalf_of: None },
            app_version(ctx, backend).await?,
        ))
    } else {
        None
    };
    let reach = hold_code_reach(ctx, &strings(copy.get("hosts")), &format!("The function {function}"), None).await?;
    let source = copy.get("source").and_then(Value::as_str).unwrap_or("").to_owned();
    let project_id = backend.project_id.clone();
    let queue = Arc::new(tokio::sync::Mutex::new(()));
    let value = ctx
        .services
        .outside(
            Box::new(move |tools| {
                Box::pin(async move {
                    let call_tool: CallTool = Arc::new(move |name: String, tool_input: Value, stopped| {
                        let tools = tools.clone();
                        let queue = queue.clone();
                        let project_id = project_id.clone();
                        let app = app.clone();
                        Box::pin(async move {
                            let _turn = queue.lock().await;
                            if *stopped.borrow() {
                                return Err(CallToolError::Failure(ToolFailure::new("cancelled", "The run ended before this tool call started.")));
                            }
                            if !APP_TOOLS.contains(&name.as_str()) {
                                return Err(CallToolError::Failure(ToolFailure::new(
                                    "forbidden",
                                    format!(
                                        "The App's scopes do not include {} ({name}): a backend's functions reach only their own project's tables ({}).",
                                        right_of(&name),
                                        APP_TOOLS.join(", ")
                                    ),
                                )));
                            }
                            if tool_input.get("projectId").and_then(Value::as_str) != Some(project_id.as_str()) {
                                return Err(CallToolError::Failure(ToolFailure::new(
                                    "not_found",
                                    format!("A backend's functions reach only their own project's tables: {name} takes projectId {project_id} here."),
                                )));
                            }
                            let result = match app {
                                None => tools.call(&name, tool_input).await?,
                                Some(app) => match crate::platform() {
                                    Some(platform) => platform.runtime().run(&name, tool_input, CallOptions::new(app, Surface::Rest)).await,
                                    None => return Err(CallToolError::Failed(Error::other("the platform is not ready"))),
                                },
                            };
                            match result {
                                CallResult::Ok { data, .. } => Ok(data),
                                CallResult::Err(error) => Err(CallToolError::Failure(ToolFailure::new(error.code.as_str(), error.message))),
                            }
                        })
                    });
                    let run = runtime.run(CodeRun { tenant, source, inputs: input, shared_inputs: None, node_threads: None, secrets: Default::default(), reach, call_tool, limits: None }).await?;
                    serde_json::to_value(run).map_err(|e| Error::other(e.to_string()))
                })
            }),
            Some(OutsideOptions { limit_seconds: None, again: Err("a function's code may send to its hosts, which take no key of ours, so run again it could act twice".to_owned()) }),
        )
        .await?;
    serde_json::from_value(value).map_err(|e| Error::other(e.to_string()))
}

async fn shown_charge(ctx: &Ctx, metered_ms: i64, charged: Value) -> Value {
    let Some(sub) = ctx.tenant.sub_account_id.as_deref().filter(|_| !ctx.our_prices) else { return charged };
    let Some(reservations) = crate::platform().and_then(|p| p.seams.find::<dyn Reservations>()) else { return charged };
    match reservations.shown(&ctx.tenant, sub, &[HeldItem { item: RUN_ITEM.to_owned(), units: metered_ms as f64 }]).await {
        None | Some(Ok(None)) => charged,
        Some(Err(_)) | Some(Ok(Some(_))) => Value::Null,
    }
}

async fn invoke(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let project_id = input["projectId"].as_str().unwrap_or("").to_owned();
    let name = input["name"].as_str().unwrap_or("").to_owned();
    let opened = open_backend(&ctx, &project_id, false).await?;
    let (db, place, now, backend, caller) = (opened.db, &opened.place, &opened.now, &opened.backend, &opened.caller);
    let target = input.get("target").and_then(Value::as_str).unwrap_or("live").to_owned();
    if target == "preview" && matches!(caller, Caller::Visitor | Caller::AppUser { .. }) {
        return Err(not_found().into());
    }
    let copy = backend.functions.get(&name).and_then(|f| f.get(&target)).cloned().unwrap_or(Value::Null);
    if copy.is_null() {
        return Err(not_found().into());
    }
    let given = match input.get("input") {
        None | Some(Value::Null) => Value::Object(Map::new()),
        Some(given) => given.clone(),
    };
    let Value::Object(given) = given else {
        return Err(refuse_one("input", "A function's input is an object, as main(input, tools) reads it.").into());
    };
    let client = limit_key_of(&ctx, caller);
    let started = new_id();
    if !ctx.work_went_out() {
        within_limit(db, place, "app_backend_runs", &backend.project_id, client.as_deref(), 1, RUNS_PER_MINUTE, 60, now, "function runs").await?;
        db.query(
            "INSERT INTO app_backend_runs (sub_account_id, account_id, id, project_id, function_name, target, version, status, metered_ms, client_sha256, created_at) VALUES ($1, $2, $3, $4, $5, $6, $7, 'running', 0, $8, $9)",
            &[
                text(&place.sub_account_id),
                text(&place.account_id),
                text(&started),
                text(&backend.project_id),
                text(&name),
                text(&target),
                madops_base::db::Param::from(copy.get("version").cloned().unwrap_or(Value::Null)),
                madops_base::record::opt_text(client.clone()),
                text(now),
            ],
        )
        .await?;
    }
    let result = run(&ctx, backend, &name, target == "live", &copy, given).await?;
    let mut usage = json!({ "key": format!("sites-backend:run:{}", new_id()), "item": RUN_ITEM, "quantity": result.metered_ms });
    if let Some(HeldReservation::Reserved { id, .. }) = &ctx.reservation {
        usage["reservationId"] = json!(id);
    }
    record_usage(&ctx.activity, &usage, UsageWhere::default())?;
    let status = if result.ok {
        "ok"
    } else if result.limit == Some(CodeLimit::Time) {
        "timeout"
    } else {
        "error"
    };
    db_of(&ctx)?
        .query(
            "UPDATE app_backend_runs SET status = $4, metered_ms = $5 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            &[text(&place.sub_account_id), text(&place.account_id), text(&started), text(status), madops_base::db::Param::from(result.metered_ms)],
        )
        .await?;
    let charged = json!({ "amountMicros": run_cost(result.metered_ms as f64), "currency": "USD" });
    let charged = shown_charge(&ctx, result.metered_ms, charged).await;
    let error = if result.ok {
        Value::Null
    } else if status == "timeout" {
        json!(madops_base::shared::js::trim(&format!("The function ran past its time limit and was stopped. {}", result.error.clone().unwrap_or_default())))
    } else {
        json!(result.error)
    };
    Ok(json!({
        "output": if result.ok { result.outputs.clone().map_or(Value::Null, Value::Object) } else { Value::Null },
        "status": status,
        "error": error,
        "log": log_of(&result),
        "charged": charged,
    }))
}

pub fn invoke_tool() -> Tool {
    record_tool(Tool {
        name: "sites.backend.functions.invoke",
        title: "Call an app backend's function",
        description: "Runs a function of a site project's backend with an input, as the project's pages call it (a visitor, or a signed-in app user: the live copy), or as staff testing it (target preview). The live copy's tool calls act as the project's App; a preview's as whoever runs it, with the rights their Role gives. Answers what main returned, ok, error or timeout, what the run printed and the outside requests it was refused, and what it was charged. Each run is metered and charged to the Wallet, stopped ones for the time they used; an empty Wallet refuses it.",
        input: z::object([
            ("projectId", id()),
            ("name", z::string().min(1).max(100)),
            ("input", z::unknown().optional()),
            ("target", z::enumeration(&["preview", "live"]).optional()),
        ]),
        output: z::object([
            ("output", z::unknown()),
            ("status", z::enumeration(&["ok", "error", "timeout"])),
            ("error", z::string().nullable()),
            ("log", z::array(z::string())),
            ("charged", money().nullable().describe("As the caller reads prices: none in a Sub-account its Account rebills, which code runs never are.")),
        ]),
        tables: vec!["app_backend_runs", "outbox_events"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A run cannot be taken back; what it changed is undone through its own entries."),
        permission: Permission { module: MODULE, action: RoleAction::View },
        principals: page_principals(),
        includes: vec![SEND_LIMIT_CHECK],
        calls: Some(Calls::Only(APP_TOOLS.to_vec())),
        visitor: Some(project_token()),
        limited_object: project_object(),
        copy: APP_DATA,
        spends: Some(Spends {
            estimate: Arc::new(|_input: &Value, price| {
                let max = max_metered_ms() as f64;
                estimate_at(price, &[(RUN_ITEM, max)], CostEstimate { amount_micros: run_cost(max), currency: "USD".to_owned(), description: "One function run, at most its time limit".to_owned() })
            }),
            reserve: Some(Arc::new(|_input: &Value| Some(ReserveRequest { item: RUN_ITEM.to_owned(), units: max_metered_ms() as f64, sub_account_id: None, hold_days: None }))),
            when_refused: None,
            named: None,
        }),
        examples: vec![json!({ "projectId": EXAMPLE_ID, "name": "quote", "input": { "hours": 2 } })],
        handler: handler(invoke),
        ..Tool::default()
    })
}

pub fn tools() -> Vec<Tool> {
    vec![deploy_tool(), invoke_tool()]
}
