// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::sync::Arc;

use madops_base::context::{CallResult, Caller};
use madops_base::error::{Error, ToolError};
use madops_base::ids::new_id;
use madops_base::kit::{input_json_schema, search_tools, unlisted};
use madops_base::roles::also_allowed_by;
use madops_base::runtime::{CallOptions, Runtime};
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::{CostEstimate, RoleAction, Surface, Tool, ToolScope};
use serde_json::{Value, json};

use crate::files::{OPEN_FILE, content_by_name};
use crate::ports::{ModelMessage, ModelToolSpec};

pub const IN_APP_CLIENT: &str = "in-app-assistant";

pub async fn grant_for(tools: &Caller, user_id: &str, sub_account_id: Option<&str>, asks_first: bool) -> Result<String, Error> {
    if let CallResult::Ok { data, .. } = tools.call("grants.list", json!({})).await? {
        let here = |g: &Value| match sub_account_id {
            None => g.get("accountScope") == Some(&Value::Bool(true)),
            Some(sub) => {
                g.get("accountScope") != Some(&Value::Bool(true))
                    && g["subAccountIds"].as_array().is_some_and(|ids| ids.len() == 1 && ids[0].as_str() == Some(sub))
            }
        };
        let mine = data["grants"].as_array().into_iter().flatten().find(|g| {
            g["clientId"] == IN_APP_CLIENT && g["sponsorId"].as_str() == Some(user_id) && g["status"] == "active" && here(g)
        });
        if let Some(mine) = mine {
            return Ok(mine["id"].as_str().unwrap_or_default().to_owned());
        }
    }
    let approvals = if asks_first { "ask" } else { "at-once" };
    let asked = match sub_account_id {
        None => json!({ "clientId": IN_APP_CLIENT, "accountScope": true, "access": "full", "approvals": approvals }),
        Some(sub) => json!({ "clientId": IN_APP_CLIENT, "subAccountIds": [sub], "access": "full", "approvals": approvals }),
    };
    match tools.call("grants.create", asked).await? {
        CallResult::Ok { data, .. } => Ok(data["id"].as_str().unwrap_or_default().to_owned()),
        CallResult::Err(error) => Err(error.into()),
    }
}

pub fn assistant_tenant(tenant: &TenantContext, grant_id: &str, user_id: &str, permission_version: Option<i64>) -> TenantContext {
    TenantContext {
        account_id: tenant.account_id.clone(),
        sub_account_id: tenant.sub_account_id.clone(),
        principal: Principal { kind: PrincipalKind::InAppAssistant, id: grant_id.to_owned(), on_behalf_of: Some(user_id.to_owned()) },
        permission_version: permission_version.unwrap_or(tenant.permission_version),
        brand_id: tenant.brand_id.clone(),
        staff_mcp: false,
        workflow_contact_copy: None,
        talking_to: None,
        answering: None,
        contact_proven: None,
        started_on: None,
        limited_to: None,
        work: None,
        caused_at: tenant.caused_at.clone(),
    }
}

#[derive(Clone, Debug, Default)]
pub struct RunAs {
    pub approval_id: Option<String>,
    pub operation_id: Option<String>,
    pub auto: bool,
    pub confirmed: bool,
}

fn call_as(agent: &TenantContext, options: RunAs) -> CallOptions {
    let mut call = CallOptions::new(agent.clone(), Surface::InAppAssistant);
    call.operation_id = Some(json!(options.operation_id.unwrap_or_else(new_id)));
    call.approval_id = options.approval_id;
    call.auto = options.auto;
    call.confirmed = options.confirmed;
    call
}

pub async fn rehearsed(runtime: &Runtime, agent: &TenantContext, name: &str, input: Value) -> Result<Option<CostEstimate>, ToolError> {
    runtime.rehearse(name, input, call_as(agent, RunAs { confirmed: true, ..RunAs::default() })).await
}

pub async fn run_as(runtime: &Runtime, agent: &TenantContext, name: &str, input: Value, options: RunAs) -> CallResult {
    let call = call_as(agent, options);
    let (runtime, name) = (runtime.clone(), name.to_owned());
    carried_on(async move { runtime.run(&name, input, call).await }).await
}

pub async fn carried_on<T: Send + 'static>(work: impl Future<Output = T> + Send + 'static) -> T {
    match tokio::spawn(madops_base::db::REQUEST_HOST.scope(madops_base::db::request_host(), work)).await {
        Ok(done) => done,
        Err(stopped) => std::panic::resume_unwind(stopped.into_panic()),
    }
}

pub(crate) fn not_offered(name: &str) -> bool {
    const PREFIXES: [&str; 14] = [
        "assistant.messages.",
        "assistant.chats.",
        "assistant.previews.",
        "assistant.settings.",
        "assistant.dispatch.",
        "assistant.projects.",
        "ai.gateway.",
        "ai.own-keys.",
        "ai.settings.",
        "grants.",
        "connectors.",
        "keys.",
        "apps.",
        "tools.",
    ];
    PREFIXES.iter().any(|p| name.starts_with(p)) || matches!(name, "approvals.decide" | "approvals.describe") || name.starts_with("scripts.tools.")
}

pub(crate) const EVERYDAY: [&str; 19] = [
    "contacts.get",
    "contacts.list",
    "contacts.create",
    "contacts.update",
    "records.search",
    "records.notes.create",
    "conversations.send",
    "tasks.create",
    "tasks.list",
    "opportunities.list",
    "opportunities.create",
    "opportunities.move",
    "pipelines.list",
    "calendars.list",
    "calendars.slots.list",
    "calendars.bookings.list",
    "calendars.bookings.create",
    "help.search",
    "assistant.memory.update",
];

const MAX_OFFERED: usize = 200;
const FOUND: usize = 10;
const RANKED: f64 = 50.0;
pub const OPEN_SKILL: &str = "ai.skills.get";

pub const FIND_TOOLS: &str = "find_tools";

pub fn offerable(tool: &Tool, at_account: bool) -> bool {
    if !tool.principals.contains(&PrincipalKind::InAppAssistant) || not_offered(tool.name) {
        return false;
    }
    if at_account { tool.scope != ToolScope::SubAccount } else { tool.scope != ToolScope::Account }
}

pub(crate) fn sign_in_page(name: &str, input: &Value) -> Option<String> {
    if !input["code"].is_null() || !input["pending"].is_null() {
        return None;
    }
    let section = match name {
        "ad-accounts.connect" => "ad-accounts",
        "social-accounts.connect" => "social-accounts",
        "review-sources.connect" => "review-sites",
        "channel-accounts.sign-in-link" => "channels",
        "mailboxes.sign-in-link" => "email",
        "calendars.connections.approval" => "calendar-sync",
        "slack.connections.approval" => "slack",
        "payments.accounts.connect" | "payments.accounts.onboarding" => "payment-accounts",
        "sites.git.approval" => return input["projectId"].as_str().map(|id| format!("sites/{id}?view=git")),
        _ => return None,
    };
    Some(format!("settings/{section}"))
}

pub fn area_of(name: &str) -> String {
    name.split('.').next().unwrap_or(name).to_owned()
}

#[derive(Clone, Default)]
pub struct ToolCatalog {
    pub tools: Vec<Arc<Tool>>,
    by_name: HashMap<String, Arc<Tool>>,
    lacking: HashMap<String, Arc<Tool>>,
    pub areas: Vec<String>,
}

impl ToolCatalog {
    pub fn get(&self, name: &str) -> Option<Arc<Tool>> {
        self.by_name.get(name).cloned()
    }

    pub fn lacking(&self, name: &str) -> Option<Arc<Tool>> {
        self.lacking.get(name).cloned()
    }
}

fn named_map(list: &[Arc<Tool>]) -> HashMap<String, Arc<Tool>> {
    let mut out = HashMap::new();
    for tool in list {
        out.insert(tool.name.to_owned(), tool.clone());
        out.insert(madops_base::front::mcp_shape::mcp_name(tool.name), tool.clone());
    }
    out
}

pub async fn catalog_for<F, Fut>(runtime: &Runtime, at_account: bool, may: F) -> Result<ToolCatalog, Error>
where
    F: Fn(String, RoleAction) -> Fut,
    Fut: std::future::Future<Output = Result<bool, Error>>,
{
    let candidates: Vec<Arc<Tool>> = runtime.registry().tools().iter().filter(|tool| offerable(tool, at_account)).cloned().collect();
    let mut rights: HashMap<(String, String), bool> = HashMap::new();
    let modules = |tool: &Tool| [Some(tool.permission.module), also_allowed_by(tool.name)].into_iter().flatten().collect::<Vec<_>>();
    for tool in &candidates {
        for module in modules(tool) {
            let key = (module.to_owned(), tool.permission.action.as_str().to_owned());
            if !rights.contains_key(&key) {
                let allowed = may(module.to_owned(), tool.permission.action).await?;
                rights.insert(key, allowed);
            }
        }
    }
    let allowed = |tool: &Tool| modules(tool).iter().any(|module| rights.get(&((*module).to_owned(), tool.permission.action.as_str().to_owned())) == Some(&true));
    let callable: Vec<Arc<Tool>> = candidates.iter().filter(|t| allowed(t)).cloned().collect();
    let lacking: Vec<Arc<Tool>> = candidates.iter().filter(|t| !allowed(t)).cloned().collect();
    let tools: Vec<Arc<Tool>> = callable.iter().filter(|t| !unlisted(t)).cloned().collect();
    let areas: BTreeSet<String> = tools.iter().map(|t| area_of(t.name)).collect();
    let mut areas: Vec<String> = areas.into_iter().collect();
    areas.sort_by(|a, b| madops_base::json::js_cmp(a, b));
    Ok(ToolCatalog { by_name: named_map(&callable), lacking: named_map(&lacking), tools, areas })
}

pub fn spec_of(tool: &Tool) -> ModelToolSpec {
    let mut input = input_json_schema(tool);
    content_by_name(&mut input);
    ModelToolSpec { name: tool.name.to_owned(), description: Some(format!("{}. {}", tool.title, tool.description)), input_schema: Some(input) }
}

pub fn find_spec(areas: &[String]) -> ModelToolSpec {
    ModelToolSpec {
        name: FIND_TOOLS.into(),
        description: Some("Finds more of the tools you may use, when none offered does what the User asked: name one or more areas or say in a few English words what you would do. The tools found can be called from your next step on. Look before telling the User something cannot be done.".into()),
        input_schema: Some(json!({
            "type": "object",
            "properties": {
                "areas": { "type": "array", "items": { "type": "string", "enum": areas }, "description": "Areas to list the tools of." },
                "words": { "type": "string", "description": "What you would do, in a few English words, such as \"track properties\" or \"apply a starter\"." },
            },
        })),
    }
}

fn tool_refs(tools: &[Arc<Tool>]) -> Vec<&Tool> {
    tools.iter().map(|t| t.as_ref()).collect()
}

fn find_tools(catalog: &ToolCatalog, input: &Value) -> Vec<Arc<Tool>> {
    let areas: Vec<String> = input
        .get("areas")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(|a| madops_base::shared::js::to_lower(crate::shapes::js_trim(a))).collect())
        .unwrap_or_default();
    let words = input.get("words").and_then(Value::as_str).unwrap_or_default();
    let called: Vec<Arc<Tool>> = words.split(|c: char| c.is_whitespace() || ",;\"'`".contains(c)).filter_map(|word| catalog.get(word.trim_end_matches('.'))).collect();
    if !called.is_empty() {
        return called;
    }
    let all = tool_refs(&catalog.tools);
    let in_areas: Vec<&Tool> = all.iter().copied().filter(|t| areas.contains(&area_of(t.name))).collect();
    let both = [areas.clone(), vec![words.to_owned()]].concat().join(" ");
    let best = search_tools(&in_areas, words, RANKED).into_iter().chain(in_areas.iter().copied()).chain(search_tools(&all, &both, RANKED));
    let mut names: Vec<&str> = Vec::new();
    for tool in best {
        if !names.contains(&tool.name) {
            names.push(tool.name);
        }
    }
    names.into_iter().filter_map(|name| catalog.get(name)).collect()
}

pub fn found(catalog: &ToolCatalog, offered: &mut Offer, input: &Value) -> Value {
    let mut tools = find_tools(catalog, input);
    if tools.is_empty() {
        return json!({ "tools": [], "note": "No tool you may use matches." });
    }
    let others = tools.split_off(tools.len().min(FOUND));
    let opened: Vec<&Arc<Tool>> = tools.iter().filter(|tool| offered.add(tool)).collect();
    let mut said = json!({ "tools": opened.iter().map(|tool| json!({ "name": tool.name, "title": tool.title })).collect::<Vec<_>>() });
    if !others.is_empty() {
        said["others"] = others.iter().map(|tool| tool.name).collect();
    }
    said["note"] = json!(match (opened.len() < tools.len(), others.is_empty()) {
        (true, _) => "This chat holds as many tools as it can. For the rest, ask the User to start a new chat.",
        (false, true) => "You can call these from your next step on.",
        (false, false) => "You can call these from your next step on. The others match less: to call one, first put its name in words.",
    });
    said
}

pub fn offered_tools(catalog: &ToolCatalog, skills: bool, files: bool) -> Vec<ModelToolSpec> {
    EVERYDAY.into_iter().chain(skills.then_some(OPEN_SKILL)).chain(files.then_some(OPEN_FILE)).filter_map(|name| catalog.get(name)).map(|tool| spec_of(&tool)).collect()
}

#[derive(Clone, Debug)]
pub struct Offer {
    tools: Vec<ModelToolSpec>,
    extra: Vec<ModelToolSpec>,
}

impl Offer {
    pub fn new(tools: Vec<ModelToolSpec>, extra: Vec<ModelToolSpec>) -> Self {
        Self { tools, extra }
    }

    pub fn reopen(&mut self, catalog: &ToolCatalog, messages: &[ModelMessage]) {
        for said in messages.iter().filter(|m| m.role == "tool").filter_map(|m| serde_json::from_str::<Value>(&m.content).ok()) {
            let found = said["result"]["tools"].as_array().filter(|_| said["tool"] == FIND_TOOLS).into_iter().flatten().map(|tool| &tool["name"]);
            for tool in found.chain([&said["tool"]]).filter_map(|name| catalog.get(name.as_str()?)) {
                self.add(&tool);
            }
        }
    }

    pub fn list(&self, areas: &[String]) -> Vec<ModelToolSpec> {
        std::iter::once(find_spec(areas)).chain(self.extra.iter().cloned()).chain(self.tools.iter().cloned()).collect()
    }

    pub fn names(&self) -> Vec<String> {
        self.tools.iter().map(|s| s.name.clone()).collect()
    }

    pub fn add(&mut self, tool: &Tool) -> bool {
        if self.tools.iter().any(|s| s.name == tool.name) {
            return true;
        }
        let room = 1 + self.extra.len() + self.tools.len() < MAX_OFFERED;
        if room {
            self.tools.push(spec_of(tool));
        }
        room
    }
}
