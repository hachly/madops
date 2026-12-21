// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use async_trait::async_trait;
use axum::http::Method;
use madops_base_core::context::{CallResult, OperationInfo};
use madops_base_core::error::{Error, ErrorCode, ToolError};
use madops_base_core::json::stringify;
use madops_base_core::script::ScriptRunner;
use madops_base_core::staff_mcp::READS;
use madops_base_core::tenant::{PrincipalKind, TenantContext};
use madops_base_core::tool::{ActionClass, Surface, Tool, ToolScope};
use madops_base_identity::{Authenticate, Authenticated, SignedIn};
use madops_base_kit::{app_link, fix_page, search_tools, wallet_top_up_page};
use madops_base_runtime::hidden::{hidden_from, offered_to};
use madops_base_runtime::{CallOptions, Runtime};
use madops_base_schema::{PART_OF_REFUSED, names_part_of};
use madops_base_shared::{topping_up_fixes, wallet_reason_in};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::Incoming;
use crate::chatgpt::on_chatgpt;
use crate::code_mode::{CODE_MODE_INSTRUCTIONS, Catalogue, RunGate, ScriptAnswer, ScriptHost, assistant_schema, catalogue_of, code_mode_tools, code_of, run_script, run_search, run_tenant, runs_in, script_path};
use crate::log::{js_space, js_trim};
use crate::mcp_shape::{
    CSV_EXPIRY, DEFAULT_LIMIT, Described, LIST_TEXT_CHARS, RESULT_CHARS, also_needs, approval_of, clip_list_texts, compact_schema, csv_page, deletes, fit_result, fit_schema, mcp_name, mcp_names_in, mcp_names_in_schema, pages_csv, param_summary, short_text,
    summary_of, tool_description, without_nulls,
};
use crate::reply::{Answer, Reply};

pub const MCP_PROTOCOL_VERSION: &str = "2026-07-28";
pub const MCP_PROTOCOL_VERSIONS: [&str; 5] = [MCP_PROTOCOL_VERSION, "2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const NOT_PLACED: &str = "Not found. clients_list lists the Sub-accounts you may use.";
const CHOICES_SHOWN: i64 = 50;
const META_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const META_SERVER: &str = "io.modelcontextprotocol/serverInfo";
const SAFE: f64 = 9_007_199_254_740_991.0;

static LISTS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\.(list|search)$").expect("lists pattern"));
static UUID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$").expect("uuid pattern"));
static CSV_LEAN_PAGES: LazyLock<String> =
    LazyLock::new(|| format!("CSV answers over 24,000 JSON characters return a slice and csv_page.next_offset. Pass this as csv_offset with the same input, operation_id and approval_id. {CSV_EXPIRY}"));

fn operation_id_property() -> Value {
    json!({ "type": "string", "description": "A new UUID for this change; send it again on a retry so it happens once." })
}

fn sub_account_property() -> Value {
    json!({ "type": "string", "description": "The Sub-account, by id or exact name, or \"all\" for a read across every one; needed when this connection covers several." })
}

fn approval_id_property() -> Value {
    json!({ "type": "string", "description": "The approval_id an earlier call answered, once a person has decided." })
}

fn action_property() -> Value {
    json!({ "type": "string", "description": "The action, by the name actions_search gives (such as \"contacts_merge_apply\")." })
}

fn input_property() -> Value {
    json!({ "type": "object", "description": "The action's input. actions_search with detail \"full\" gives its schema." })
}

fn csv_offset_property() -> Value {
    json!({ "type": "integer", "minimum": 0, "description": "Continue a completed CSV export at csv_page.next_offset, with the same input, operation_id and approval_id." })
}

fn read_only(title: &str) -> Value {
    json!({ "title": title, "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false })
}

fn discovery_tools() -> Vec<Value> {
    vec![
        json!({
            "name": "actions_search",
            "title": "Search actions",
            "description": "Use this to find an action the listed tools don't cover, by what it does, such as \"merge two contacts\" or \"refund a payment\". Each result gives the name to pass to actions_run_read or actions_run_write and its parameters; detail \"full\" with names gives their whole input schemas.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Words for what you want to do, such as \"add a note\"." },
                    "kind": { "type": "string", "enum": ["read", "write", "any"], "description": "Only reads, only changes, or any (the default)." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50, "description": "At most this many results (default 10)." },
                    "detail": { "type": "string", "enum": ["summary", "full"], "description": "full gives each action's whole input schema." },
                    "names": { "type": "array", "items": { "type": "string" }, "maxItems": 10, "description": "With detail \"full\": the actions to describe, by name." }
                }
            },
            "annotations": read_only("Search actions")
        }),
        json!({
            "name": "actions_run_read",
            "title": "Run a read action",
            "description": "Use this to run an action that only reads, by the name actions_search gives, with its input. An action that changes data is refused here: use actions_run_write.",
            "inputSchema": { "type": "object", "properties": { "action": action_property(), "input": input_property(), "sub_account": sub_account_property() }, "required": ["action"] },
            "annotations": read_only("Run a read action")
        }),
        json!({
            "name": "actions_run_write",
            "title": "Run an action that changes data",
            "description": format!("Use this to run an action that changes data (creates, updates, sends or deletes), by the name actions_search gives, with its input. If a person must approve it, call again with the approval_id once they decide. {}", *CSV_LEAN_PAGES),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": action_property(),
                    "input": input_property(),
                    "sub_account": sub_account_property(),
                    "operation_id": operation_id_property(),
                    "approval_id": approval_id_property(),
                    "csv_offset": csv_offset_property()
                },
                "required": ["action"]
            },
            "annotations": { "title": "Run an action that changes data", "readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": false }
        }),
    ]
}

fn mcp_tool_definition(tool: &Tool, placing: bool, is_tool: &dyn Fn(&str) -> bool) -> Value {
    let writes = tool.changes();
    let csv = pages_csv(tool);
    let mut extra = Map::new();
    if writes {
        extra.insert("operation_id".into(), operation_id_property());
    }
    if csv {
        extra.insert("csv_offset".into(), csv_offset_property());
    }
    if placing && tool.scope != ToolScope::Account {
        extra.insert("sub_account".into(), sub_account_property());
    }
    let mut notes: Vec<&str> = match approval_of(tool).when {
        "always" => vec!["A person must approve each call first."],
        "sometimes" => vec!["A person may need to approve it first."],
        _ => Vec::new(),
    };
    if csv {
        notes.push("For large files, follow csv_page.next_offset.");
        notes.push(CSV_EXPIRY);
    }
    json!({
        "name": mcp_name(tool.name),
        "title": tool.title,
        "description": tool_description(&mcp_names_in(tool.description, is_tool), &notes),
        "inputSchema": mcp_names_in_schema(&fit_schema(&assistant_schema(tool), &extra), is_tool),
        "annotations": {
            "title": tool.title,
            "readOnlyHint": !writes,
            "destructiveHint": writes && (tool.action_class == ActionClass::Irreversible || deletes(tool.name)),
            "idempotentHint": !writes,
            "openWorldHint": false
        }
    })
}

fn kind_word(tool: &Tool) -> &'static str {
    if tool.changes() { "write" } else { "read" }
}

fn action_summary(tool: &Tool, is_tool: &dyn Fn(&str) -> bool) -> Value {
    json!({
        "name": mcp_name(tool.name),
        "title": tool.title,
        "purpose": short_text(&mcp_names_in(tool.description, is_tool), 1, 200),
        "kind": kind_word(tool),
        "params": param_summary(&compact_schema(&assistant_schema(tool), 0, Described::ByLevel), 300)
    })
}

fn full_action(tool: &Tool, is_tool: &dyn Fn(&str) -> bool) -> Value {
    let mut said = vec![mcp_names_in(tool.description, is_tool)];
    if pages_csv(tool) {
        said.push(CSV_LEAN_PAGES.clone());
    }
    let mut out = Map::new();
    out.insert("name".into(), json!(mcp_name(tool.name)));
    out.insert("title".into(), json!(tool.title));
    out.insert("description".into(), json!(said.join(" ")));
    out.insert("kind".into(), json!(kind_word(tool)));
    out.insert("runsIn".into(), json!(runs_in(tool.scope)));
    let approval = approval_of(tool);
    out.insert("needsApproval".into(), if approval.may_stop() { json!(approval.when) } else { json!(false) });
    if let Some(words) = approval.words() {
        out.insert("approvalWhen".into(), json!(words));
    }
    if let Some(needs) = also_needs(tool) {
        out.insert("alsoNeeds".into(), needs);
    }
    out.insert("inputSchema".into(), mcp_names_in_schema(&compact_schema(&assistant_schema(tool), 0, Described::All), is_tool));
    Value::Object(out)
}

fn csv_offset(tool: &Tool, args: &Map<String, Value>) -> Result<Option<usize>, ToolError> {
    let Some(offset) = args.get("csv_offset") else { return Ok(None) };
    let whole = offset.as_f64().filter(|n| n.fract() == 0.0 && n.abs() <= SAFE && *n >= 0.0);
    match whole {
        Some(n) if pages_csv(tool) && args.get("operation_id").is_some_and(Value::is_string) => Ok(Some(n as usize)),
        _ => Err(ToolError::invalid("A CSV continuation needs the original operation_id and a nonnegative integer csv_offset from its export.")),
    }
}

#[derive(Clone, Copy)]
struct Spot<'a> {
    name: &'a str,
    scope: ToolScope,
    reads: bool,
}

impl<'a> Spot<'a> {
    const SEARCHING: Spot<'static> = Spot { name: "search", scope: ToolScope::SubAccount, reads: true };

    fn of(tool: &'a Tool) -> Self {
        Spot { name: tool.name, scope: tool.scope, reads: tool.action_class == ActionClass::Read }
    }
}

struct Offered {
    tools: Vec<Arc<Tool>>,
    catalogue: Catalogue,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum McpSurface {
    Code,
    Lean,
    Chatgpt,
}

struct McpCallResult {
    text: String,
    structured: Map<String, Value>,
    is_error: bool,
    meta: Option<Value>,
    refused: Option<ToolError>,
}

impl McpCallResult {
    fn plain(text: String, structured: Map<String, Value>, is_error: bool) -> Self {
        Self { text, structured, is_error, meta: None, refused: None }
    }

    fn value(self) -> Map<String, Value> {
        let mut out = Map::new();
        out.insert("content".into(), json!([{ "type": "text", "text": self.text }]));
        out.insert("structuredContent".into(), Value::Object(self.structured));
        out.insert("isError".into(), Value::Bool(self.is_error));
        if let Some(meta) = self.meta {
            out.insert("_meta".into(), meta);
        }
        out
    }
}

struct Place {
    id: String,
    name: Option<String>,
}

impl Place {
    fn value(&self) -> Value {
        match &self.name {
            None => json!({ "id": self.id }),
            Some(name) => json!({ "id": self.id, "name": name }),
        }
    }
}

enum Placed {
    At { auth: Authenticated, place: Option<Place>, named: bool },
    Refused(McpCallResult),
}

#[derive(Clone)]
pub struct Mcp {
    runtime: Runtime,
    by_mcp_name: Arc<HashMap<String, Arc<Tool>>>,
    authenticate: Arc<Authenticate>,
    code_mode: bool,
    server_name: String,
    offered: Arc<Mutex<HashMap<PrincipalKind, Arc<Offered>>>>,
    run_gate: Arc<RunGate>,
}

struct ScriptCaller {
    mcp: Mcp,
    signed_in: Authenticated,
}

#[async_trait]
impl ScriptHost for ScriptCaller {
    fn find(&self, name: &str) -> Option<Arc<Tool>> {
        self.mcp.find(name).filter(|tool| !hidden_from(tool, self.signed_in.tenant.principal.kind))
    }

    async fn unknown(&self, name: &str) -> Result<ToolError, Error> {
        self.mcp.unknown_action(name, &self.signed_in).await
    }

    async fn run(&self, tool: Arc<Tool>, input: Value, args: Map<String, Value>) -> Result<CallResult, Error> {
        self.mcp.run_for_script(&self.signed_in, &tool, input, &args).await
    }
}

fn next_step(error: &ToolError) -> Option<String> {
    let said = match error.code {
        ErrorCode::NotFound => "Search or list first and use the ids the results give; session_get says which Sub-accounts this connection covers.".to_owned(),
        ErrorCode::InvalidInput => {
            if error.fields.as_ref().is_some_and(|f| !f.is_empty()) {
                "Fix the fields named and call again.".to_owned()
            } else {
                return None;
            }
        }
        ErrorCode::Forbidden | ErrorCode::ClosedToSurface => "This connection may not do this: tell the user, who can do it in the app or give the connection more access.".to_owned(),
        ErrorCode::ApprovalRequired => "Tell the user a person must approve this, then call again with the same input and the approval_id once they decide.".to_owned(),
        ErrorCode::UnknownTool => "Call actions_search to find the action by what it does.".to_owned(),
        ErrorCode::QuotaExceeded => format!("Wait {} seconds, then try again.", error.retry_after_seconds().map_or_else(|| "a few".to_owned(), madops_base_core::json::js_number)),
        ErrorCode::OperationInProgress => {
            if error.stopped_outside.is_some() {
                "Ask the user to check whether it happened before trying again.".to_owned()
            } else {
                "Wait a moment, then call again with the same operation_id.".to_owned()
            }
        }
        ErrorCode::OperationConflict => "Send a new operation_id for a different change.".to_owned(),
        ErrorCode::Internal => "Something failed on the server: try again shortly, and tell the user if it keeps failing.".to_owned(),
        _ => return None,
    };
    Some(said)
}

fn fields_in_words(error: &ToolError) -> Option<String> {
    const FIELDS_SAID: usize = 12;
    let all = error.fields.clone().unwrap_or_default();
    let fields: Vec<_> = all.iter().take(FIELDS_SAID).collect();
    let named = |path: &str| if path.is_empty() { "the input".to_owned() } else { path.to_owned() };
    let said: Vec<String> = fields.iter().filter(|f| f.message != error.message).map(|f| format!("{}: {}", named(&f.path), f.message)).collect();
    let mut parts = Vec::new();
    if !said.is_empty() {
        parts.push(format!("Fields at fault: {}", said.join("; ")));
    } else if !fields.is_empty() {
        parts.push(format!("Field at fault: {}", fields.iter().map(|f| named(&f.path)).collect::<Vec<_>>().join(", ")));
    }
    if all.len() > FIELDS_SAID {
        parts.push(format!("and {} more fields", all.len() - FIELDS_SAID));
    }
    if parts.is_empty() { None } else { Some(parts.join(" ")) }
}

fn error_result(error: &ToolError, extra: Map<String, Value>, next: Option<Option<String>>) -> McpCallResult {
    let next = next.unwrap_or_else(|| error.next.clone().or_else(|| next_step(error)));
    let mut text = vec![error.message.clone()];
    if let Some(fields) = fields_in_words(error) {
        text.push(if fields.ends_with('.') { fields } else { format!("{fields}.") });
    }
    if let Some(approval) = &error.approval {
        text.push(format!(
            "Approval id: {}. Ask a person to decide{}, then call again with this approval_id.",
            approval.id,
            approval.url.as_ref().map_or_else(String::new, |url| format!(" at {url}"))
        ));
    }
    if let Some(next) = &next {
        if error.approval.is_none() {
            text.push(next.clone());
        }
    }
    let mut structured = Map::new();
    structured.insert("error".into(), error.body());
    if let Some(next) = &next {
        structured.insert("next_step".into(), Value::String(next.clone()));
    }
    structured.extend(extra);
    McpCallResult { text: text.join(" "), structured, is_error: true, meta: None, refused: Some(error.clone()) }
}

fn refusal_of(result: &McpCallResult) -> ToolError {
    result.refused.clone().unwrap_or_else(|| ToolError::invalid(result.text.clone()))
}

fn ok_result(data: Map<String, Value>) -> McpCallResult {
    let text = stringify(&Value::Object(data.clone()));
    McpCallResult::plain(text, data, false)
}

fn script_result(answer: ScriptAnswer) -> McpCallResult {
    let text = format!("{}\n{}", answer.summary, stringify(&Value::Object(answer.data.clone())));
    McpCallResult::plain(text, answer.data, answer.is_error)
}

fn named_for_models(mut result: McpCallResult, is_tool: &dyn Fn(&str) -> bool) -> McpCallResult {
    result.text = mcp_names_in(&result.text, is_tool);
    if let Some(Value::String(next)) = result.structured.get("next_step").cloned() {
        result.structured.insert("next_step".into(), Value::String(mcp_names_in(&next, is_tool)));
    }
    result
}

fn from_call_result(data: Value, operation: Option<OperationInfo>, place: Option<Place>, list: bool, csv_export: bool, offset: Option<usize>) -> McpCallResult {
    let data = if data.is_null() { Value::Object(Map::new()) } else { data };
    let shown = without_nulls(&data, true);
    let own = if list { clip_list_texts(&shown, LIST_TEXT_CHARS, false) } else { shown };
    let place_value = place.as_ref().map(Place::value);
    let mut envelope = Map::new();
    if let Some(place) = &place_value {
        envelope.insert("sub_account".into(), place.clone());
    }
    match own {
        Value::Object(fields) => envelope.extend(fields),
        other => {
            envelope.insert("result".into(), other);
        }
    }
    let data = match (&operation, csv_export) {
        (Some(done), true) => match csv_page(&envelope, &done.id, offset, RESULT_CHARS) {
            Ok(page) => page,
            Err(error) => return error_result(&error, Map::new(), None),
        },
        _ => fit_result(envelope, RESULT_CHARS),
    };
    let summary = summary_of(&data, place_value.as_ref());
    let mut lines = vec![summary, stringify(&Value::Object(data.clone()))];
    if let Some(note) = operation.as_ref().and_then(|o| o.note.clone()) {
        lines.push(note);
    }
    let text = lines.into_iter().filter(|line| !line.is_empty()).collect::<Vec<_>>().join("\n");
    let meta = operation.map(|o| json!({ "operation": o }));
    McpCallResult { text, structured: data, is_error: false, meta, refused: None }
}

fn plain_name(text: &str) -> String {
    text.split(js_space).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ").to_lowercase()
}

fn same_name(a: &str, b: &str) -> bool {
    plain_name(a) == plain_name(b)
}

fn listed(choices: &[(String, String)], count: i64) -> String {
    if choices.is_empty() {
        return String::new();
    }
    let more = if count > choices.len() as i64 { format!(", and {} more (clients_list with q finds one)", count - choices.len() as i64) } else { String::new() };
    format!("{}{more}", choices.iter().map(|(id, name)| format!("{name} ({id})")).collect::<Vec<_>>().join(", "))
}

fn rpc_result(id: &Value, result: Value) -> Answer {
    Reply::default().json(200, &json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

fn rpc_error(id: &Value, code: i64, message: &str, data: Option<Value>, status: u16) -> Answer {
    let mut error = Map::new();
    error.insert("code".into(), json!(code));
    error.insert("message".into(), json!(message));
    if let Some(data) = data {
        error.insert("data".into(), data);
    }
    Reply::default().json(status, &json!({ "jsonrpc": "2.0", "id": id, "error": error }))
}

fn header_value(value: &str) -> String {
    if let Some(inner) = value.strip_prefix("=?base64?").and_then(|rest| rest.strip_suffix("?=")) {
        use base64::Engine;
        if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(inner) {
            return String::from_utf8_lossy(&bytes).into_owned();
        }
    }
    value.to_owned()
}

fn header_mismatch(request: &Incoming, method: &str, params: &Map<String, Value>, version: &str) -> Option<String> {
    if let Some(said) = request.header("mcp-protocol-version") {
        if said != version {
            return Some(format!("Header mismatch: MCP-Protocol-Version {said} does not match the request's {version}."));
        }
    }
    if let Some(verb) = request.header("mcp-method") {
        if verb != method {
            return Some(format!("Header mismatch: Mcp-Method {verb} does not match the request's {method}."));
        }
    }
    let name = params.get("name").or_else(|| params.get("uri"));
    if let (Some(named), Some(Value::String(name))) = (request.header("mcp-name"), name) {
        if header_value(&named) != *name {
            return Some(format!("Header mismatch: Mcp-Name does not match the request's {name}."));
        }
    }
    None
}

fn split_control(mut input: Map<String, Value>) -> (Map<String, Value>, Map<String, Value>) {
    let mut control = Map::new();
    for key in ["operation_id", "approval_id", "sub_account", "csv_offset"] {
        if let Some(value) = input.shift_remove(key) {
            control.insert(key.into(), value);
        }
    }
    (input, control)
}

fn input_of(input: Option<&Value>) -> Value {
    match input {
        None | Some(Value::Null) => Value::Object(Map::new()),
        Some(Value::String(text)) => match serde_json::from_str::<Value>(text) {
            Ok(parsed @ Value::Object(_)) => madops_base_core::json::normalize_numbers(parsed),
            _ => Value::String(text.clone()),
        },
        Some(other) => other.clone(),
    }
}

pub const MCP_INSTRUCTIONS: &str = "This server works in a CRM: contacts, conversations, opportunities, calendars, tasks and invoices, kept per Sub-account (one business). Each call acts in one Sub-account. If this connection covers several, pass sub_account (an id or exact name) on each call that works in one, or \"all\" for a read across every one; call session_get when unsure what it covers. Search or list before you get or change something, and never guess ids: use the ids results give. Lists answer 25 at a time; pass cursor for the next page. For a question about how the app works or who may do something, call help_search. The listed tools cover common work. For anything else, call actions_search, then actions_run_read for a read or actions_run_write for a change. Send an operation_id with each change, and the same one when you retry it. Writes that send messages or charge money may ask a person first: tell the user, and call again with the approval_id once they decide.";

fn instructions_for(surface: McpSurface) -> String {
    match surface {
        McpSurface::Code => CODE_MODE_INSTRUCTIONS.to_owned(),
        McpSurface::Lean => MCP_INSTRUCTIONS.to_owned(),
        McpSurface::Chatgpt => {
            let pattern = Regex::new(r" The listed tools cover common work\.[^.]*\.").expect("chatgpt pattern");
            pattern.replacen(MCP_INSTRUCTIONS, 1, "").into_owned()
        }
    }
}

impl Mcp {
    pub fn new(runtime: Runtime, authenticate: Arc<Authenticate>, code_mode: bool) -> Self {
        let by_mcp_name = runtime.registry().tools().iter().map(|tool| (mcp_name(tool.name), tool.clone())).collect();
        Self { runtime, by_mcp_name: Arc::new(by_mcp_name), authenticate, code_mode, server_name: "madops".into(), offered: Arc::default(), run_gate: Arc::default() }
    }

    fn find(&self, name: &str) -> Option<Arc<Tool>> {
        self.runtime.registry().get(name).or_else(|| self.by_mcp_name.get(name).cloned())
    }

    fn is_tool(&self) -> impl Fn(&str) -> bool + '_ {
        |name: &str| self.runtime.registry().get(name).is_some()
    }

    fn scripts(&self) -> Option<Arc<dyn ScriptRunner>> {
        if !self.code_mode {
            return None;
        }
        self.runtime.seams().find::<dyn ScriptRunner>()
    }

    async fn run(&self, name: &str, input: Value, options: CallOptions) -> CallResult {
        #[cfg(feature = "harness")]
        let options = {
            let mut options = options;
            crate::harness::lose_commit(&mut options, name);
            options
        };
        self.runtime.run(name, input, options).await
    }

    fn offered_list(&self, kind: PrincipalKind) -> Arc<Offered> {
        if let Some(made) = self.offered.lock().unwrap_or_else(PoisonError::into_inner).get(&kind) {
            return made.clone();
        }
        let tools: Vec<Arc<Tool>> = self.runtime.registry().tools().iter().filter(|tool| offered_to(tool, kind, Surface::Mcp)).cloned().collect();
        let catalogue = catalogue_of(&tools);
        let made = Arc::new(Offered { tools, catalogue });
        self.offered.lock().unwrap_or_else(PoisonError::into_inner).entry(kind).or_insert(made).clone()
    }

    fn mcp_tool_list(&self, kind: PrincipalKind, placing: bool, may: Option<&BTreeSet<String>>, chatgpt: bool) -> Vec<Value> {
        let is_tool = self.is_tool();
        let mut tools: Vec<Value> = self
            .runtime
            .registry()
            .tools()
            .iter()
            .filter(|tool| (if chatgpt { on_chatgpt(tool) } else { tool.mcp_core }) && offered_to(tool, kind, Surface::Mcp) && may.is_none_or(|may| may.contains(tool.name)))
            .map(|tool| mcp_tool_definition(tool, placing, &is_tool))
            .collect();
        if !chatgpt {
            tools.extend(discovery_tools());
        }
        let name_of = |tool: &Value| tool.get("name").and_then(Value::as_str).unwrap_or_default().to_owned();
        tools.sort_by_key(name_of);
        tools
    }

    fn surface_of(&self, request: &Incoming) -> McpSurface {
        let asked = request.url.query_pairs().find(|(k, _)| k == "tools").map(|(_, v)| v.into_owned());
        if asked.as_deref() == Some("chatgpt") {
            return McpSurface::Chatgpt;
        }
        if self.scripts().is_none() {
            return McpSurface::Lean;
        }
        match asked.as_deref() {
            Some("lean") => McpSurface::Lean,
            _ => McpSurface::Code,
        }
    }

    pub async fn answer(&self, request: &Incoming) -> Answer {
        match self.answer_inner(request).await {
            Ok(answer) => answer,
            Err(error) => crate::handler_failed(&error),
        }
    }

    async fn answer_inner(&self, request: &Incoming) -> Result<Answer, Error> {
        if request.method != Method::POST {
            let mut reply = Reply::default();
            reply.header("Allow", "POST");
            return Ok(reply.empty(405));
        }
        let signed_in = self.authenticate.authenticate(request).await?;
        let auth = match signed_in {
            SignedIn::Caller(caller) => *caller,
            other => {
                let host = madops_base_identity::request::js_host(&request.url);
                let error = match other {
                    SignedIn::KeyEnded(why) => madops_base_core::error::key_ended(why).body(),
                    _ => json!({ "code": "unauthenticated", "message": "Sign in again." }),
                };
                let mut reply = Reply::default();
                reply.header("WWW-Authenticate", format!("Bearer resource_metadata=\"https://{host}/.well-known/oauth-protected-resource/mcp\""));
                return Ok(reply.json(401, &json!({ "error": error })));
            }
        };
        let text = String::from_utf8_lossy(request.body.as_deref().unwrap_or(&[])).into_owned();
        let Ok(message) = serde_json::from_str::<Value>(&text) else { return Ok(rpc_error(&Value::Null, -32700, "Parse error", None, 200)) };
        let message = madops_base_core::json::normalize_numbers(message);
        let method = message.get("method").and_then(Value::as_str);
        let (Some(object), Some(method)) = (message.as_object(), method) else { return Ok(rpc_error(&Value::Null, -32600, "Invalid request", None, 200)) };
        if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return Ok(rpc_error(&Value::Null, -32600, "Invalid request", None, 200));
        }
        let Some(id) = object.get("id").cloned() else { return Ok(Reply::default().empty(202)) };
        let params = object.get("params").and_then(Value::as_object).cloned().unwrap_or_default();
        let meta = params.get("_meta").and_then(Value::as_object).cloned().unwrap_or_default();
        let version = meta.get(META_VERSION).and_then(Value::as_str).map(str::to_owned);
        if let Some(version) = &version {
            if !MCP_PROTOCOL_VERSIONS.contains(&version.as_str()) {
                return Ok(rpc_error(&id, -32022, "Unsupported protocol version", Some(json!({ "supported": MCP_PROTOCOL_VERSIONS, "requested": version })), 400));
            }
            if let Some(mismatch) = header_mismatch(request, method, &params, version) {
                return Ok(rpc_error(&id, -32020, &mismatch, None, 400));
            }
        }
        let modern = version.is_some();
        let server_info = json!({ "name": self.server_name, "version": "0.1.0" });
        let surface = self.surface_of(request);
        let answer = |result: Map<String, Value>, cache: Option<i64>| -> Answer {
            if !modern {
                return rpc_result(&id, Value::Object(result));
            }
            let mut out = Map::new();
            out.insert("resultType".into(), json!("complete"));
            let own_meta = result.get("_meta").and_then(Value::as_object).cloned().unwrap_or_default();
            out.extend(result);
            if let Some(ttl) = cache {
                out.insert("ttlMs".into(), json!(ttl));
                out.insert("cacheScope".into(), json!("private"));
            }
            let mut meta = own_meta;
            meta.insert(META_SERVER.into(), server_info.clone());
            out.insert("_meta".into(), Value::Object(meta));
            rpc_result(&id, Value::Object(out))
        };
        let instructions = || if auth.tenant.staff_mcp { "Read the Cloud overview on behalf of the signed-in Operator.".to_owned() } else { instructions_for(surface) };
        match method {
            "ping" => Ok(answer(Map::new(), None)),
            "initialize" => {
                let asked = params.get("protocolVersion").and_then(Value::as_str).filter(|v| MCP_PROTOCOL_VERSIONS.contains(v)).unwrap_or(MCP_PROTOCOL_VERSION);
                Ok(rpc_result(&id, json!({ "protocolVersion": asked, "capabilities": { "tools": { "listChanged": false } }, "serverInfo": server_info, "instructions": instructions() })))
            }
            "server/discover" => {
                let mut result = Map::new();
                result.insert("supportedVersions".into(), json!(MCP_PROTOCOL_VERSIONS));
                result.insert("capabilities".into(), json!({ "tools": {} }));
                result.insert("instructions".into(), json!(instructions()));
                Ok(answer(result, Some(3_600_000)))
            }
            "tools/list" if auth.tenant.staff_mcp => {
                let tools = READS.iter().filter_map(|name| self.runtime.registry().get(name)).map(|tool| mcp_tool_definition(&tool, false, &self.is_tool())).collect();
                Ok(answer(Map::from_iter([("tools".into(), Value::Array(tools))]), None))
            }
            "tools/list" => {
                let kind = auth.tenant.principal.kind;
                let chatgpt = surface == McpSurface::Chatgpt;
                let listed: Vec<String> = self.runtime.registry().tools().iter().filter(|tool| if chatgpt { on_chatgpt(tool) } else { tool.mcp_core }).map(|tool| tool.name.to_owned()).collect();
                let may = self.may_call_here(&auth, &listed).await?;
                let tools = if surface == McpSurface::Code {
                    let mut calls: Vec<String> = self
                        .runtime
                        .registry()
                        .tools()
                        .iter()
                        .filter(|tool| tool.mcp_core && offered_to(tool, kind, Surface::Mcp) && may.as_ref().is_none_or(|may| may.contains(tool.name)))
                        .map(|tool| format!("{}()", script_path(tool.name)))
                        .collect();
                    calls.sort();
                    code_mode_tools(&calls)
                } else {
                    Value::Array(self.mcp_tool_list(kind, Self::placing_of(&auth), may.as_ref(), chatgpt))
                };
                let mut result = Map::new();
                result.insert("tools".into(), tools);
                Ok(answer(result, Some(300_000)))
            }
            "tools/call" => {
                let Some(name) = params.get("name").and_then(Value::as_str) else { return Ok(rpc_error(&id, -32602, "tools/call needs a tool name", None, 200)) };
                let args = params.get("arguments").and_then(Value::as_object).cloned().unwrap_or_default();
                let mut keys: Vec<&String> = params.keys().collect();
                if let Some(meta) = params.get("_meta").and_then(Value::as_object) {
                    keys.extend(meta.keys());
                }
                keys.extend(args.keys());
                if keys.iter().any(|k| names_part_of(k)) {
                    return Ok(answer(error_result(&ToolError::invalid(PART_OF_REFUSED), Map::new(), None).value(), None));
                }
                let result = self.call_tool(name, args, &auth, surface).await?;
                let scripted = self.scripts().is_some() && (name == "search" || name == "execute");
                let result = if result.is_error && !scripted { named_for_models(result, &self.is_tool()) } else { result };
                Ok(answer(result.value(), None))
            }
            _ => Ok(rpc_error(&id, -32601, &format!("Method not found: {method}"), None, if modern { 404 } else { 200 })),
        }
    }

    async fn call_tool(&self, name: &str, mut args: Map<String, Value>, signed_in: &Authenticated, surface: McpSurface) -> Result<McpCallResult, Error> {
        if signed_in.tenant.staff_mcp {
            let Some(tool) = self.find(name).filter(|t| READS.contains(&t.name)) else {
                return Ok(error_result(&madops_base_runtime::hidden::no_such_tool(), Map::new(), None));
            };
            return self.run_tool(signed_in, &tool, Value::Object(args), &Map::new(), surface).await;
        }
        let kind = signed_in.tenant.principal.kind;
        if let Some(before) = args.shift_remove("sub_account_id") {
            if !args.contains_key("sub_account") {
                args.insert("sub_account".into(), before);
            }
        }
        if surface == McpSurface::Chatgpt {
            let Some(tool) = self.find(name).filter(|tool| !hidden_from(tool, kind) && on_chatgpt(tool)) else {
                return Ok(error_result(&self.unknown_action(name, signed_in).await?, Map::new(), None));
            };
            let (input, control) = split_control(args);
            return self.run_tool(signed_in, &tool, Value::Object(input), &control, surface).await;
        }
        if let Some(runner) = self.scripts() {
            if name == "search" {
                return self.in_run_place(signed_in, self.search_catalogue(runner.as_ref(), &args, signed_in)).await;
            }
            if name == "execute" {
                let host: Arc<dyn ScriptHost> = Arc::new(ScriptCaller { mcp: self.clone(), signed_in: signed_in.clone() });
                let tenant = run_tenant(&signed_in.tenant.account_id, signed_in.tenant.sub_account_id.as_deref());
                return self.in_run_place(signed_in, async { Ok(script_result(run_script(&args, host, runner.as_ref(), tenant).await)) }).await;
            }
        }
        if name == "actions_search" {
            return self.search_actions(&args, signed_in).await;
        }
        if name == "actions_run_read" || name == "actions_run_write" {
            let wanted = args.get("action").and_then(Value::as_str).map(js_trim).unwrap_or("").to_owned();
            if wanted.is_empty() {
                return Ok(error_result(&ToolError::invalid(format!("{name} takes action, an action's name as actions_search gives it, and its input.")), Map::new(), None));
            }
            let Some(tool) = self.find(&wanted).filter(|tool| !hidden_from(tool, kind)) else {
                return Ok(error_result(&self.unknown_action(&wanted, signed_in).await?, Map::new(), None));
            };
            let writes = tool.changes();
            if name == "actions_run_read" && writes {
                return Ok(error_result(&ToolError::invalid(format!("{} changes data: call actions_run_write with the same action and input.", mcp_name(tool.name))), Map::new(), None));
            }
            if name == "actions_run_write" && !writes {
                return Ok(error_result(&ToolError::invalid(format!("{} only reads: call actions_run_read with the same action and input.", mcp_name(tool.name))), Map::new(), None));
            }
            let input = input_of(args.get("input"));
            return self.run_tool(signed_in, &tool, input, &args, McpSurface::Code).await;
        }
        let Some(tool) = self.find(name).filter(|tool| !hidden_from(tool, kind)) else {
            return Ok(error_result(&self.unknown_action(name, signed_in).await?, Map::new(), None));
        };
        if !tool.mcp_core {
            let run = if tool.changes() { "actions_run_write" } else { "actions_run_read" };
            let error = ToolError::new(ErrorCode::UnknownTool, format!("{} is not offered as a tool of its own: call {run} with action \"{}\".", mcp_name(tool.name), mcp_name(tool.name)))
                .with_suggestions(vec![run.to_owned()]);
            return Ok(error_result(&error, Map::new(), Some(None)));
        }
        let (input, control) = split_control(args);
        self.run_tool(signed_in, &tool, Value::Object(input), &control, McpSurface::Code).await
    }

    async fn unknown_action(&self, name: &str, signed_in: &Authenticated) -> Result<ToolError, Error> {
        let kind = signed_in.tenant.principal.kind;
        let guess = if name.contains('.') { name.to_owned() } else { name.replace('_', ".") };
        let near = self.runtime.registry().closest(&guess, 20, Some(kind));
        let may = self.may_call_here(signed_in, &near).await?;
        let suggestions: Vec<String> = near
            .iter()
            .filter(|candidate| {
                self.runtime.registry().get(candidate).is_some_and(|tool| match &may {
                    None => offered_to(&tool, kind, Surface::Mcp),
                    Some(may) => may.contains(*candidate),
                })
            })
            .take(3)
            .map(|c| mcp_name(c))
            .collect();
        let closest = if suggestions.is_empty() { String::new() } else { format!(" Closest: {}.", suggestions.join(", ")) };
        Ok(ToolError::new(ErrorCode::UnknownTool, format!("There is no action named \"{name}\".{closest}")).with_suggestions(suggestions))
    }

    fn placing_of(who: &Authenticated) -> bool {
        who.tenant.principal.kind == PrincipalKind::ConnectedAssistant && who.tenant.sub_account_id.is_none()
    }

    async fn may_call_here(&self, who: &Authenticated, names: &[String]) -> Result<Option<std::collections::BTreeSet<String>>, Error> {
        if Self::placing_of(who) {
            return Ok(None);
        }
        Ok(Some(self.runtime.callable(&who.tenant, Surface::Mcp, names).await?))
    }

    async fn read_as(&self, tenant: TenantContext, name: &str, input: Value) -> Option<Map<String, Value>> {
        self.runtime.registry().get(name)?;
        match self.run(name, input, CallOptions::new(tenant, Surface::Mcp)).await {
            CallResult::Ok { data: Value::Object(data), .. } => Some(data),
            _ => None,
        }
    }

    async fn wallet_next(&self, error: ToolError, tenant: &TenantContext, surface: McpSurface) -> Result<ToolError, Error> {
        if error.code != ErrorCode::QuotaExceeded || error.retry_after_seconds().is_some() || error.next.is_some() || !topping_up_fixes(&error.message) {
            return Ok(error);
        }
        if surface == McpSurface::Chatgpt {
            return Ok(error.with_next("Nothing was done. Tell the user it did not happen and why."));
        }
        let theme = self.read_as(tenant.clone(), "brands.theme.get", json!({})).await;
        let host = theme.as_ref().and_then(|theme| theme.get("appHost")).and_then(Value::as_str).unwrap_or_default().to_owned();
        let client = if wallet_reason_in(&error.message) == Some("client_wallet_empty") { tenant.sub_account_id.clone() } else { None };
        let page = match &client {
            None => wallet_top_up_page(None),
            Some(client) => fix_page(Some(client), "wallet?topUp=1&clientWallet=true"),
        };
        let at = if host.is_empty() { " in the app".to_owned() } else { format!(" at {}", app_link(&host, &page)?) };
        Ok(error.with_next(format!("Nothing was done or charged. Tell the user to top up the Wallet{at}, or to ask whoever manages billing, then call again.")))
    }

    async fn name_of(&self, auth: &Authenticated, sub_account_id: &str) -> Option<String> {
        let tenant = TenantContext { sub_account_id: Some(sub_account_id.to_owned()), ..auth.tenant.clone() };
        let data = self.read_as(tenant, "clients.get", json!({ "id": sub_account_id })).await?;
        data.get("name").and_then(Value::as_str).map(str::to_owned)
    }

    async fn choices_of(&self, auth: &Authenticated, q: Option<&str>) -> (Vec<(String, String)>, i64) {
        let mut input = Map::new();
        input.insert("limit".into(), json!(if q.is_none() { CHOICES_SHOWN } else { 200 }));
        if let Some(q) = q {
            input.insert("q".into(), json!(q));
        }
        if let Some(brand) = &auth.tenant.brand_id {
            input.insert("brandId".into(), json!(brand));
        }
        let tenant = TenantContext { sub_account_id: None, ..auth.tenant.clone() };
        let data = self.read_as(tenant, "clients.list", Value::Object(input)).await;
        let clients = data.as_ref().and_then(|d| d.get("clients")).and_then(Value::as_array).cloned().unwrap_or_default();
        let choices: Vec<(String, String)> = clients
            .iter()
            .filter_map(|c| Some((c.get("id")?.as_str()?.to_owned(), c.get("name")?.as_str()?.to_owned())))
            .collect();
        let count = data.as_ref().and_then(|d| d.get("count")).and_then(Value::as_i64).unwrap_or(choices.len() as i64);
        (choices, count)
    }

    fn choices_value(choices: &[(String, String)]) -> Value {
        Value::Array(choices.iter().map(|(id, name)| json!({ "id": id, "name": name })).collect())
    }

    async fn not_placed(&self, auth: &Authenticated) -> McpCallResult {
        let (choices, count) = self.choices_of(auth, None).await;
        let message = if choices.is_empty() {
            NOT_PLACED.to_owned()
        } else {
            format!("{}: {}. Pass one as sub_account, by its id or exact name.", &NOT_PLACED[..NOT_PLACED.len() - 1], listed(&choices, count))
        };
        let mut extra = Map::new();
        extra.insert("choices".into(), Self::choices_value(&choices));
        let next = if choices.is_empty() { Some("Call session_get to see the Sub-accounts this connection covers.".to_owned()) } else { None };
        error_result(&ToolError::not_found(message), extra, Some(next))
    }

    async fn placed(&self, auth: &Authenticated, named: Option<&Value>, tool: Spot<'_>) -> Result<Placed, Error> {
        let assistant = auth.tenant.principal.kind == PrincipalKind::ConnectedAssistant;
        let own = auth.tenant.sub_account_id.clone();
        let here = |id: &str, name: Option<String>| if tool.scope == ToolScope::Account { None } else { Some(Place { id: id.to_owned(), name }) };
        let blank = match named {
            None | Some(Value::Null) => true,
            Some(Value::String(text)) => js_trim(text).is_empty(),
            _ => false,
        };
        if blank {
            if assistant && own.is_none() && tool.scope == ToolScope::SubAccount {
                let (choices, count) = self.choices_of(auth, None).await;
                let which = if choices.is_empty() { " (clients_list lists them)".to_owned() } else { format!(": {}", listed(&choices, count)) };
                let across = if tool.reads { ", or \"all\" to read across every one" } else { "" };
                let mut extra = Map::new();
                extra.insert("choices".into(), Self::choices_value(&choices));
                return Ok(Placed::Refused(error_result(
                    &ToolError::invalid(format!(
                        "{} runs in a Sub-account, and this connection covers several. Pass sub_account, the id or exact name of one of them{which}{across}. clients_list lists them all.",
                        mcp_name(tool.name)
                    )),
                    extra,
                    None,
                )));
            }
            let place = own.as_deref().and_then(|own| here(own, None));
            return Ok(Placed::At { auth: auth.clone(), place, named: false });
        }
        let Some(Value::String(named)) = named else {
            return Ok(Placed::Refused(error_result(&ToolError::invalid("sub_account is a Sub-account's id or exact name, as session_get or clients_list gives it."), Map::new(), None)));
        };
        let wanted = js_trim(named);
        if let Some(own) = &own {
            let name = self.name_of(auth, own).await;
            if wanted.to_lowercase() == own.to_lowercase() || name.as_deref().is_some_and(|n| same_name(wanted, n)) {
                return Ok(Placed::At { auth: auth.clone(), place: here(own, name), named: true });
            }
            let which = name.map_or_else(|| own.clone(), |n| format!("{n} ({own})"));
            return Ok(Placed::Refused(error_result(&ToolError::invalid(format!("This connection works in one Sub-account only, {which}: leave sub_account out.")), Map::new(), None)));
        }
        if tool.scope == ToolScope::Account {
            return Ok(Placed::At { auth: auth.clone(), place: None, named: true });
        }
        let mut id = wanted.to_lowercase();
        let mut name = None;
        if !UUID.is_match(wanted) {
            if !assistant {
                return Ok(Placed::Refused(self.not_placed(auth).await));
            }
            let matching: Vec<(String, String)> = self.choices_of(auth, Some(wanted)).await.0.into_iter().filter(|(_, n)| same_name(n, wanted)).collect();
            let Some(only) = matching.first().cloned() else { return Ok(Placed::Refused(self.not_placed(auth).await)) };
            if matching.len() > 1 {
                let mut extra = Map::new();
                extra.insert("choices".into(), Self::choices_value(&matching));
                return Ok(Placed::Refused(error_result(
                    &ToolError::invalid(format!("Several Sub-accounts are named \"{wanted}\": pass sub_account as one of their ids: {}.", listed(&matching, matching.len() as i64))),
                    extra,
                    None,
                )));
            }
            id = only.0;
            name = Some(only.1);
        }
        let may = assistant && self.authenticate.sub_account(&auth.tenant, &id).await?;
        if !may {
            return Ok(Placed::Refused(self.not_placed(auth).await));
        }
        let mut moved = auth.clone();
        moved.tenant.sub_account_id = Some(id.clone());
        Ok(Placed::At { auth: moved, place: here(&id, name), named: true })
    }

    fn with_limit(tool: &Tool, input: Value) -> Value {
        let Value::Object(mut fields) = input else { return input };
        if tool.changes() || fields.contains_key("limit") {
            return Value::Object(fields);
        }
        if tool.input.field("limit").is_some_and(|field| field.parse(&json!(DEFAULT_LIMIT)).is_ok()) {
            fields.insert("limit".into(), json!(DEFAULT_LIMIT));
        }
        Value::Object(fields)
    }

    async fn run_everywhere(&self, signed_in: &Authenticated, tool: &Arc<Tool>, input: Value) -> Result<McpCallResult, Error> {
        if tool.changes() {
            let error = ToolError::invalid(format!("sub_account \"all\" reads across every Sub-account; {} changes data, so name the one it acts in.", mcp_name(tool.name)))
                .with_field("sub_account", "Name one Sub-account for a change.");
            return Ok(error_result(&error, Map::new(), None));
        }
        let (choices, count) = self.choices_of(signed_in, None).await;
        let mut found = Vec::new();
        for (id, name) in &choices {
            if !self.authenticate.sub_account(&signed_in.tenant, id).await? {
                continue;
            }
            let tenant = TenantContext { sub_account_id: Some(id.clone()), ..signed_in.tenant.clone() };
            let data = match self.run(tool.name, Self::with_limit(tool, input.clone()), CallOptions::new(tenant, Surface::Mcp)).await {
                CallResult::Err(error) if error.code == ErrorCode::InvalidInput => return Ok(error_result(&error, Map::new(), None)),
                CallResult::Err(_) => continue,
                CallResult::Ok { data, .. } => data,
            };
            let data = if data.is_null() { Value::Object(Map::new()) } else { data };
            let own = match without_nulls(&data, true) {
                Value::Object(shown) => {
                    if LISTS.is_match(tool.name) {
                        clip_list_texts(&Value::Object(shown), LIST_TEXT_CHARS, false).as_object().cloned().unwrap_or_default()
                    } else {
                        shown
                    }
                }
                other => Map::from_iter([("result".to_owned(), other)]),
            };
            let lists: Vec<&Vec<Value>> = own.values().filter_map(Value::as_array).collect();
            if !lists.is_empty() && lists.iter().all(|list| list.is_empty()) {
                continue;
            }
            let mut entry = Map::new();
            entry.insert("sub_account".into(), json!({ "id": id, "name": name }));
            entry.extend(own);
            found.push(Value::Object(entry));
        }
        let mut data = Map::new();
        data.insert("searched".into(), json!(choices.len()));
        let have = found.len();
        data.insert("sub_accounts".into(), Value::Array(found));
        if count > choices.len() as i64 {
            data.insert("note".into(), json!(format!("Read in the first {} of {count} Sub-accounts; name one with sub_account for the rest.", choices.len())));
        }
        let data = fit_result(data, RESULT_CHARS);
        let note = data.get("note").and_then(Value::as_str).map_or_else(String::new, |note| format!(" {note}"));
        let summary = format!("{have} of {} Sub-accounts have something.{note}", choices.len());
        let text = format!("{summary}\n{}", stringify(&Value::Object(data.clone())));
        Ok(McpCallResult::plain(text, data, false))
    }

    async fn run_tool(&self, signed_in: &Authenticated, tool: &Arc<Tool>, input: Value, args: &Map<String, Value>, surface: McpSurface) -> Result<McpCallResult, Error> {
        let offset = match csv_offset(tool, args) {
            Ok(offset) => offset,
            Err(error) => return Ok(error_result(&error, Map::new(), None)),
        };
        let all = args.get("sub_account").and_then(Value::as_str).is_some_and(|s| js_trim(s).to_lowercase() == "all");
        if all && Self::placing_of(signed_in) && tool.scope == ToolScope::SubAccount {
            return self.run_everywhere(signed_in, tool, input).await;
        }
        let (auth, place, named) = match self.placed(signed_in, args.get("sub_account"), Spot::of(tool)).await? {
            Placed::Refused(result) => return Ok(result),
            Placed::At { auth, place, named } => (auth, place, named),
        };
        let mut auth = auth;
        if tool.lists_places {
            auth.tenant.sub_account_id = None;
        }
        let mut options = CallOptions::new(auth.tenant.clone(), Surface::Mcp);
        options.operation_id = args.get("operation_id").cloned();
        options.read_export_page = offset.is_some();
        options.approval_id = args.get("approval_id").and_then(Value::as_str).map(str::to_owned);
        let done = self.run(tool.name, Self::with_limit(tool, input), options).await;
        match done {
            CallResult::Err(error) => {
                if named && error.code == ErrorCode::NotFound && error.message == "Not found." {
                    if let Some(place) = &place {
                        if self.name_of(&auth, &place.id).await.is_none() {
                            return Ok(self.not_placed(signed_in).await);
                        }
                    }
                }
                Ok(error_result(&self.wallet_next(error, &auth.tenant, surface).await?, Map::new(), None))
            }
            CallResult::Ok { data, operation } => {
                let place = match place {
                    None => None,
                    Some(place) => {
                        let name = match place.name {
                            Some(name) => Some(name),
                            None => self.name_of(&auth, &place.id).await,
                        };
                        Some(Place { id: place.id, name })
                    }
                };
                Ok(from_call_result(data, operation, place, LISTS.is_match(tool.name), pages_csv(tool), offset))
            }
        }
    }

    async fn run_for_script(&self, signed_in: &Authenticated, tool: &Arc<Tool>, input: Value, args: &Map<String, Value>) -> Result<CallResult, Error> {
        let offset = match csv_offset(tool, args) {
            Ok(offset) => offset,
            Err(error) => return Ok(CallResult::Err(error)),
        };
        let (auth, place, named) = match self.placed(signed_in, args.get("sub_account"), Spot::of(tool)).await? {
            Placed::Refused(result) => return Ok(CallResult::Err(refusal_of(&result))),
            Placed::At { auth, place, named } => (auth, place, named),
        };
        let mut auth = auth;
        if tool.lists_places {
            auth.tenant.sub_account_id = None;
        }
        let mut options = CallOptions::new(auth.tenant.clone(), Surface::Mcp);
        options.operation_id = args.get("operation_id").cloned();
        options.approval_id = args.get("approval_id").and_then(Value::as_str).map(str::to_owned);
        options.read_export_page = offset.is_some();
        let done = self.run(tool.name, input, options).await;
        let (data, operation) = match done {
            CallResult::Err(error) => {
                if named && error.code == ErrorCode::NotFound && error.message == "Not found." {
                    if let Some(place) = &place {
                        if self.name_of(&auth, &place.id).await.is_none() {
                            return Ok(CallResult::Err(refusal_of(&self.not_placed(signed_in).await)));
                        }
                    }
                }
                let told = self.wallet_next(error, &auth.tenant, McpSurface::Code).await?;
                let told = match told.next.clone() {
                    None => told,
                    Some(next) => ToolError { message: format!("{} {next}", told.message), ..told },
                };
                return Ok(CallResult::Err(told));
            }
            CallResult::Ok { data, operation } => (data, operation),
        };
        if let (Some(done), Value::Object(fields)) = (&operation, &data) {
            if pages_csv(tool) && (args.get("csv_page") == Some(&Value::Bool(true)) || offset.is_some()) {
                return Ok(match csv_page(fields, &done.id, offset, RESULT_CHARS - 4_000) {
                    Ok(page) => CallResult::Ok { data: Value::Object(page), operation },
                    Err(error) => CallResult::Err(error),
                });
            }
        }
        Ok(CallResult::Ok { data, operation })
    }

    async fn in_run_place(&self, signed_in: &Authenticated, work: impl std::future::Future<Output = Result<McpCallResult, Error>>) -> Result<McpCallResult, Error> {
        let principal = &signed_in.tenant.principal;
        let caller = format!("{} {}", principal.kind.as_str(), principal.id);
        let place = match self.run_gate.take(&caller, &signed_in.tenant.account_id).await {
            Ok(place) => place,
            Err(error) => return Ok(error_result(&error, Map::new(), None)),
        };
        let done = work.await;
        drop(place);
        done
    }

    async fn search_catalogue(&self, runner: &dyn ScriptRunner, args: &Map<String, Value>, signed_in: &Authenticated) -> Result<McpCallResult, Error> {
        let code = match code_of(args.get("code")) {
            Ok(code) => code,
            Err(error) => return Ok(error_result(&error, Map::new(), None)),
        };
        let offered = self.offered_list(signed_in.tenant.principal.kind);
        let names: Vec<String> = offered.tools.iter().map(|tool| tool.name.to_owned()).collect();
        let given = args.get("sub_account").filter(|given| !given.is_null());
        let (place_of_run, may) = if given.is_some() && Self::placing_of(signed_in) {
            let (chosen, place) = match self.placed(signed_in, given, Spot::SEARCHING).await? {
                Placed::Refused(result) => return Ok(result),
                Placed::At { auth, place, .. } => (auth, place),
            };
            let may = self.runtime.callable(&chosen.tenant, Surface::Mcp, &names).await?;
            if may.is_empty() {
                if let Some(place) = &place {
                    if self.name_of(&chosen, &place.id).await.is_none() {
                        return Ok(self.not_placed(signed_in).await);
                    }
                }
            }
            (chosen, Some(may))
        } else {
            (signed_in.clone(), self.may_call_here(signed_in, &names).await?)
        };
        let tenant = run_tenant(&place_of_run.tenant.account_id, place_of_run.tenant.sub_account_id.as_deref());
        Ok(script_result(run_search(code, &offered.catalogue, may.as_ref(), runner, tenant).await))
    }

    async fn search_actions(&self, args: &Map<String, Value>, signed_in: &Authenticated) -> Result<McpCallResult, Error> {
        let kind = signed_in.tenant.principal.kind;
        let is_tool = self.is_tool();
        let full = args.get("detail").and_then(Value::as_str) == Some("full");
        let names: Vec<String> = args.get("names").and_then(Value::as_array).map(|names| names.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
        if full && !names.is_empty() {
            let mut actions = Vec::new();
            let mut unknown = Vec::new();
            for name in names.iter().take(10) {
                match self.find(js_trim(name)).filter(|tool| !hidden_from(tool, kind)) {
                    Some(tool) => actions.push(full_action(&tool, &is_tool)),
                    None => unknown.push(name.clone()),
                }
            }
            if actions.is_empty() {
                let first = unknown.first().cloned().unwrap_or_default();
                return Ok(error_result(&self.unknown_action(&first, signed_in).await?, Map::new(), None));
            }
            let mut data = Map::new();
            data.insert("actions".into(), Value::Array(actions));
            if !unknown.is_empty() {
                let said = unknown.iter().map(|name| format!("\"{name}\"")).collect::<Vec<_>>().join(", ");
                data.insert("unknown".into(), json!(unknown));
                data.insert("note".into(), json!(format!("No action is named {said}: search by words to find one.")));
            }
            return Ok(ok_result(data));
        }
        let query = args.get("query").and_then(Value::as_str).unwrap_or_default();
        if js_trim(query).is_empty() {
            return Ok(error_result(&ToolError::invalid("Pass query, words for what you want to do (such as \"add a note\"); or names with detail \"full\" to read those actions' schemas."), Map::new(), None));
        }
        let want = match args.get("kind").and_then(Value::as_str) {
            Some("read") => Some(false),
            Some("write") => Some(true),
            _ => None,
        };
        let asked = args.get("limit").and_then(Value::as_f64).map_or(10.0, f64::trunc);
        let pool: Vec<&Tool> = self.runtime.registry().tools().iter().filter(|tool| offered_to(tool, kind, Surface::Mcp) && want.is_none_or(|writes| writes == tool.changes())).map(AsRef::as_ref).collect();
        let ranked = search_tools(&pool, query, 50.0);
        let ranked_names: Vec<String> = ranked.iter().map(|tool| tool.name.to_owned()).collect();
        let may = self.may_call_here(signed_in, &ranked_names).await?;
        let shown = asked.clamp(1.0, 50.0) as usize;
        let found: Vec<&Tool> = ranked.into_iter().filter(|tool| may.as_ref().is_none_or(|may| may.contains(tool.name))).take(shown).collect();
        let mut data = Map::new();
        if found.is_empty() {
            data.insert("actions".into(), json!([]));
            data.insert("note".into(), json!("No action you may run matches those words: try other words, or fewer of them."));
            return Ok(ok_result(data));
        }
        data.insert("actions".into(), Value::Array(found.into_iter().map(|tool| if full { full_action(tool, &is_tool) } else { action_summary(tool, &is_tool) }).collect()));
        Ok(ok_result(data))
    }
}
