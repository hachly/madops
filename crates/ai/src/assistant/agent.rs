// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::sync::Arc;

use madops_base::context::{CallResult, Caller};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::kit::{input_json_schema, search_tools, unlisted};
use madops_base::runtime::{CallOptions, Runtime};
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::{RoleAction, Surface, Tool, ToolScope};
use serde_json::{Value, json};

use crate::ports::ModelToolSpec;
use crate::refusals::js_slice;

pub const IN_APP_CLIENT: &str = "in-app-assistant";

pub async fn grant_for(tools: &Caller, user_id: &str, sub_account_id: Option<&str>) -> Result<String, Error> {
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
    let asked = match sub_account_id {
        None => json!({ "clientId": IN_APP_CLIENT, "accountScope": true, "access": "full" }),
        Some(sub) => json!({ "clientId": IN_APP_CLIENT, "subAccountIds": [sub], "access": "full" }),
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
}

pub async fn run_as(runtime: &Runtime, agent: &TenantContext, name: &str, input: Value, options: RunAs) -> CallResult {
    let mut call = CallOptions::new(agent.clone(), Surface::InAppAssistant);
    call.operation_id = Some(json!(options.operation_id.unwrap_or_else(new_id)));
    call.approval_id = options.approval_id;
    call.auto = options.auto;
    let (runtime, name) = (runtime.clone(), name.to_owned());
    carried_on(async move { runtime.run(&name, input, call).await }).await
}

pub async fn carried_on<T: Send + 'static>(work: impl Future<Output = T> + Send + 'static) -> T {
    match tokio::spawn(madops_base::db::REQUEST_HOST.scope(madops_base::db::request_host(), work)).await {
        Ok(done) => done,
        Err(stopped) => std::panic::resume_unwind(stopped.into_panic()),
    }
}

fn not_offered(name: &str) -> bool {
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
    PREFIXES.iter().any(|p| name.starts_with(p)) || name == "approvals.decide" || name.starts_with("scripts.tools.")
}

const EVERYDAY: [&str; 20] = [
    "contacts.get",
    "contacts.list",
    "contacts.create",
    "contacts.update",
    "records.search",
    "records.notes.create",
    "records.timeline.list",
    "records.bulk.start",
    "records.bulk.preview",
    "conversations.send",
    "companies.list",
    "tasks.create",
    "tasks.list",
    "tasks.complete",
    "opportunities.list",
    "opportunities.create",
    "opportunities.move",
    "pipelines.list",
    "calendars.slots.list",
    "calendars.bookings.create",
];

const MAX_OFFERED: usize = 150;
const MATCHED: f64 = 40.0;
const NAMED: usize = 40;
const FOUND: usize = 30;

pub const FIND_TOOLS: &str = "find_tools";

pub fn offerable(tool: &Tool, at_account: bool) -> bool {
    if !tool.principals.contains(&PrincipalKind::InAppAssistant) || not_offered(tool.name) {
        return false;
    }
    if at_account { tool.scope != ToolScope::SubAccount } else { tool.scope != ToolScope::Account }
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
    for tool in &candidates {
        let key = (tool.permission.module.to_owned(), tool.permission.action.as_str().to_owned());
        if !rights.contains_key(&key) {
            let allowed = may(tool.permission.module.to_owned(), tool.permission.action).await?;
            rights.insert(key, allowed);
        }
    }
    let allowed = |tool: &Tool| rights.get(&(tool.permission.module.to_owned(), tool.permission.action.as_str().to_owned())) == Some(&true);
    let callable: Vec<Arc<Tool>> = candidates.iter().filter(|t| allowed(t)).cloned().collect();
    let lacking: Vec<Arc<Tool>> = candidates.iter().filter(|t| !allowed(t)).cloned().collect();
    let tools: Vec<Arc<Tool>> = callable.iter().filter(|t| !unlisted(t)).cloned().collect();
    let areas: BTreeSet<String> = tools.iter().map(|t| area_of(t.name)).collect();
    let mut areas: Vec<String> = areas.into_iter().collect();
    areas.sort_by(|a, b| madops_base::json::js_cmp(a, b));
    Ok(ToolCatalog { by_name: named_map(&callable), lacking: named_map(&lacking), tools, areas })
}

pub fn spec_of(tool: &Tool) -> ModelToolSpec {
    ModelToolSpec { name: tool.name.to_owned(), description: Some(js_slice(&format!("{}. {}", tool.title, tool.description), 2_500)), input_schema: Some(input_json_schema(tool)) }
}

pub const READ_ANSWER: &str = "read_answer";

pub fn read_answer_spec() -> ModelToolSpec {
    ModelToolSpec {
        name: READ_ANSWER.into(),
        description: Some("Reads again, in full, a tool's answer this conversation now shows only in short (its digest names the id to give). Use it when you need a part of that answer the digest does not show.".into()),
        input_schema: Some(json!({ "type": "object", "properties": { "id": { "type": "string", "description": "The id the digest names." } }, "required": ["id"] })),
    }
}

pub fn find_spec() -> ModelToolSpec {
    ModelToolSpec {
        name: FIND_TOOLS.into(),
        description: Some("Finds more of the tools you may use, when none offered does what the User asked: name one or more areas (the system prompt lists them) or say in a few words what you would do. The tools found are offered from your next step on; then call the one that fits. Look before telling the User something cannot be done.".into()),
        input_schema: Some(json!({
            "type": "object",
            "properties": {
                "areas": { "type": "array", "items": { "type": "string" }, "description": "Areas to list the tools of, such as custom-objects or workflows." },
                "words": { "type": "string", "description": "What you would do, in a few words, such as \"track properties\" or \"apply a starter\"." },
            },
        })),
    }
}

fn tool_refs(tools: &[Arc<Tool>]) -> Vec<&Tool> {
    tools.iter().map(|t| t.as_ref()).collect()
}

pub fn find_tools(catalog: &ToolCatalog, input: &Value) -> Vec<Arc<Tool>> {
    let asked = if input.is_object() || input.is_array() { input.clone() } else { json!({}) };
    let areas: Vec<String> = asked
        .get("areas")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(|a| madops_base::shared::js::to_lower(crate::shapes::js_trim(a))).collect())
        .unwrap_or_default();
    let words = asked.get("words").and_then(Value::as_str).unwrap_or_default();
    let mut found: Vec<Arc<Tool>> = Vec::new();
    let put = |found: &mut Vec<Arc<Tool>>, tool: Arc<Tool>| {
        if let Some(i) = found.iter().position(|t| t.name == tool.name) {
            found[i] = tool;
        } else {
            found.push(tool);
        }
    };
    for tool in &catalog.tools {
        if areas.contains(&area_of(tool.name)) {
            put(&mut found, tool.clone());
        }
    }
    let named = [areas.clone(), vec![words.to_owned()]].concat().join(" ");
    let refs = tool_refs(&catalog.tools);
    for tool in search_tools(&refs, &named, FOUND as f64) {
        if let Some(t) = catalog.tools.iter().find(|t| t.name == tool.name) {
            put(&mut found, t.clone());
        }
    }
    found.truncate(FOUND);
    found
}

fn plain(word: &str) -> String {
    let w = madops_base::shared::js::to_lower(word);
    let n = crate::refusals::js_len(&w);
    if n > 4 && w.ends_with("ies") {
        return format!("{}y", &w[..w.len() - 3]);
    }
    if n > 3 && w.ends_with('s') && !w.ends_with("ss") { w[..w.len() - 1].to_owned() } else { w }
}

fn thing_of(name: &str) -> String {
    let parts: Vec<&str> = name.split('.').collect();
    parts[..parts.len().saturating_sub(1)].join(".")
}

pub fn named_tools(catalog: &ToolCatalog, asked: &str) -> Vec<Arc<Tool>> {
    let said: Vec<String> = asked.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).map(plain).collect();
    let named_at = |thing: &str| -> i64 {
        let last = thing.split('.').next_back().unwrap_or_default();
        let words: Vec<String> = last.split('-').filter(|w| !w.is_empty()).map(plain).collect();
        let at: Vec<i64> = words.iter().map(|word| said.iter().position(|s| s == word).map_or(-1, |i| i as i64)).collect();
        if words.is_empty() || at.contains(&-1) { -1 } else { at.into_iter().fold(-1, i64::max) }
    };
    let mut things: HashMap<String, i64> = HashMap::new();
    for tool in &catalog.tools {
        let thing = thing_of(tool.name);
        if !things.contains_key(&thing) {
            let at = named_at(&thing);
            things.insert(thing, at);
        }
    }
    let at = |name: &str| -> i64 {
        let own = things.get(&thing_of(name)).copied().unwrap_or(-1);
        let parts: Vec<&str> = name.split('.').collect();
        if own != -1 || parts.len() != 3 || parts[2] != "list" { own } else { things.get(&area_of(name)).copied().unwrap_or(-1) }
    };
    let mut entries: Vec<(Arc<Tool>, i64)> = catalog.tools.iter().map(|tool| (tool.clone(), at(tool.name))).filter(|(_, at)| *at != -1).collect();
    entries.sort_by_key(|(_, at)| *at);
    entries.into_iter().take(NAMED).map(|(tool, _)| tool).collect()
}

pub fn offered_tools(catalog: &ToolCatalog, asked: &str, screen: Option<&str>) -> Vec<ModelToolSpec> {
    let mut names: Vec<String> = Vec::new();
    let add = |names: &mut Vec<String>, name: &str| {
        if !names.iter().any(|n| n == name) {
            names.push(name.to_owned());
        }
    };
    for name in EVERYDAY {
        add(&mut names, name);
    }
    let area = screen.map(|s| madops_base::shared::js::to_lower(crate::shapes::js_trim(s))).filter(|a| !a.is_empty());
    if let Some(area) = area {
        for tool in &catalog.tools {
            if area_of(tool.name) == area {
                add(&mut names, tool.name);
            }
        }
    }
    for tool in named_tools(catalog, asked) {
        add(&mut names, tool.name);
    }
    let refs = tool_refs(&catalog.tools);
    for tool in search_tools(&refs, asked, MATCHED) {
        add(&mut names, tool.name);
    }
    names.iter().filter_map(|name| catalog.get(name)).map(|tool| spec_of(&tool)).collect()
}

#[derive(Clone, Debug)]
pub struct Offer {
    registry: Vec<ModelToolSpec>,
    extra: Vec<ModelToolSpec>,
    first: usize,
    wanted: HashSet<String>,
}

impl Offer {
    pub fn new(registry: Vec<ModelToolSpec>, extra: Vec<ModelToolSpec>, first: Option<i64>) -> Self {
        let mut offer = Self { registry: Vec::new(), extra, first: 0, wanted: HashSet::new() };
        let room = offer.room();
        offer.registry = registry.into_iter().take(room).collect();
        let len = offer.registry.len() as i64;
        offer.first = len.min(first.unwrap_or(len).max(0)) as usize;
        offer
    }

    pub fn first_count(&self) -> usize {
        self.first
    }

    fn room(&self) -> usize {
        MAX_OFFERED.saturating_sub(self.extra.len() + 2)
    }

    pub fn list(&self) -> Vec<ModelToolSpec> {
        let mut out = vec![find_spec(), read_answer_spec()];
        out.extend(self.extra.iter().cloned());
        out.extend(self.registry.iter().cloned());
        out
    }

    pub fn names(&self) -> Vec<String> {
        self.registry.iter().map(|s| s.name.clone()).collect()
    }

    pub fn has(&self, name: &str) -> bool {
        name == FIND_TOOLS || name == READ_ANSWER || self.registry.iter().any(|s| s.name == name) || self.extra.iter().any(|s| s.name == name)
    }

    pub fn add(&mut self, tools: &[Arc<Tool>]) {
        for tool in tools {
            self.wanted.insert(tool.name.to_owned());
        }
        let fresh: Vec<ModelToolSpec> = tools.iter().filter(|t| !self.has(t.name)).map(|t| spec_of(t)).collect();
        if fresh.is_empty() {
            return;
        }
        let room = self.room();
        let mut over = self.registry.len() as i64 + fresh.len() as i64 - room as i64;
        let mut start: Vec<ModelToolSpec> = self.registry[..self.first].to_vec();
        let mut later: Vec<ModelToolSpec> = self.registry[self.first..].to_vec();
        later.extend(fresh);
        let mut i = start.len() as i64 - 1;
        while i >= 0 && over > 0 {
            let at = i as usize;
            if !self.wanted.contains(&start[at].name) {
                start.remove(at);
                over -= 1;
            }
            i -= 1;
        }
        self.first = start.len();
        let skip = over.max(0) as usize;
        let mut registry = start;
        registry.extend(later.into_iter().skip(skip));
        registry.truncate(room);
        self.registry = registry;
    }
}
