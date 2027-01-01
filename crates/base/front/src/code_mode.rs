// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use async_trait::async_trait;
use base64::Engine;
use madops_base_core::context::CallResult;
use madops_base_core::error::{Error, ErrorCode, ToolError};
use madops_base_core::json::{num, stringify};
use madops_base_core::script::{ScriptCallAnswer, ScriptLimits, ScriptRun, ScriptRunResult, ScriptRunner, Stopped};
use madops_base_core::tool::{ActionClass, Tool, ToolScope};
use madops_base_kit::{OPERATION_TTL_MS, changes, hash_input, input_json_schema, is_valid_operation_id, output_json_schema};
use madops_base_schema::{platform_fields_of, without_fields, without_internal};
use regex::Regex;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::mcp_shape::{CSV_EXPIRY, Described, also_needs, approval_of, compact_schema, fit_result, pages_csv, short_text};

pub const CODE_CHARS: usize = 100_000;
pub const EXECUTE_MS: i64 = 30_000;
pub const SEARCH_MS: i64 = 10_000;
pub const CALLS: usize = 100;
pub const OUTPUT_BYTES: i64 = 1024 * 1024;
pub const MEMORY_BYTES: i64 = 512 * 1024 * 1024;
pub const HEAP_MB: i64 = 384;
pub const PRINTED_SHOWN: usize = 20;
pub const RUNS_PER_CALLER: usize = 4;
pub const RUNS_PER_ACCOUNT: usize = 12;
pub const RUNS_WAITING: usize = 8;
pub const RUNS_WAITING_IN_ALL: usize = 64;

pub const CODE_MODE_INSTRUCTIONS: &str = "This server works in a CRM: contacts, conversations, opportunities, calendars, tasks and invoices, kept per Sub-account (one business). It has two tools: search finds the tools you may call by running JavaScript over the catalogue; execute runs JavaScript that calls them through the madOps client and returns only what you need. If this connection covers several Sub-accounts, pass sub_account (an id or exact name); madOps.session.get() says what it covers. Never guess ids: use the ids results give. For a question about how the app works or who may do something, call madOps.help.search({ question }) with execute. Send an operation_id with each execute, and the same one when you run that script again. Writes that send messages or charge money may ask a person first: execute stops there; tell the user, and run it again with the approvals it gave once they decide.";

pub const CATALOGUE_TYPES: &str = r#"interface Entry {
  name: string;          // "contacts.list"
  call: string;          // "madOps.contacts.list": how execute calls it
  title: string;
  description: string;
  kind: "read" | "write";
  irreversible: boolean;
  runsIn: "a Sub-account" | "the Account" | "a Sub-account or the Account";
  needsApproval: boolean; // whether calls wait for a person to approve them first, always or in the known cases approvalWhen names
  approval: "always" | "sometimes" | "rarely" | "never"; // always: every call waits for a person; sometimes: a call can, in the cases approvalWhen names; rarely: a write with no known case, which waits only when what it does calls for a person; never: a read that never waits
  approvalWhen?: string; // when a call waits for a person, in words, with the known cases
  right: string;          // the Role's right it takes, "contacts.view"
  alsoNeeds?: { right: string; for: string }[]; // rights some inputs take too, "sites.publish" for "putting the form live"
  input: JSONSchema;
  output: JSONSchema;
  types: string;          // its TypeScript declaration in the madOps client
}
declare const catalogue: Entry[]; // only the tools you may call"#;

pub static CSV_SCRIPT_PAGES: LazyLock<String> = LazyLock::new(|| {
    format!("For a complete CSV, pass {{ csv_page: true }} and return one page per execute. Each page fits within 20,000 JSON characters. Append its csv, then pass csv_page.next_offset as csv_offset and csv_page.operation_id as operation_id with the same input and approval. {CSV_EXPIRY}")
});

pub const CLIENT_TYPES: &str = r#"interface CallOptions {
  csv_page?: boolean;   // return a bounded, lossless CSV page for a bulk export
  csv_offset?: number;  // repeat the same input with csv_page.operation_id and csv_page.next_offset
  approval_id?: string; // the approved export's approval id, if not passed in execute.approvals
  sub_account?: string;  // a Sub-account's id or exact name, when this connection covers several
  operation_id?: string; // this call's own operation id; by default made from the run's id and what the call does
}
declare const madOps: {
  // Every tool by its name, dashes as underscores: madOps.contacts.list(input, options?).
  // Each resolves with the tool's answer, or throws an Error with .code and, for field errors, .fields (an array of { path, message }).
  call(name: string, input?: object, options?: CallOptions): Promise<any>;
};"#;

const COMPILE: &str = r#"
function __compile(code) {
  const text = String(code).trim();
  let value;
  try {
    value = (0, eval)('(' + text + '\n)');
  } catch (error) {
    if (!(error instanceof SyntaxError)) throw error;
    value = (0, eval)('(async () => {\n' + text + '\n})');
  }
  if (typeof value !== 'function') throw new TypeError('code must be an async arrow function, such as async () => { ... }');
  return value;
}"#;

pub static SEARCH_SOURCE: LazyLock<String> = LazyLock::new(|| {
    format!(
        "{COMPILE}\nasync function main(inputs) {{\n  const shared = JSON.parse(inputs.catalogue);\n  const allowed = new Set(inputs.allowed);\n  inputs.catalogue = null;\n  inputs.allowed = null;\n  const catalogue = shared.filter((_entry, at) => allowed.has(at));\n  globalThis.catalogue = catalogue;\n  const found = await __compile(inputs.code)(catalogue);\n  return {{ result: found === undefined ? null : found }};\n}}"
    )
});

pub static EXECUTE_SOURCE: LazyLock<String> = LazyLock::new(|| {
    [COMPILE, r#"
async function main(inputs, tools) {
  const call = (name, input, options) => tools.call(String(name), { input: input === undefined ? {} : input, options: options === undefined ? {} : options });
  const node = (path) => new Proxy(function () {}, {
    get(_target, key) {
      if (key === Symbol.toPrimitive) return () => 'madOps.' + path.join('.');
      return typeof key === 'string' && key !== 'then' ? node(path.concat(key)) : undefined;
    },
    apply(_target, _self, args) { return call(path.join('.'), args[0], args[1]); },
  });
  const madOps = new Proxy({}, {
    get(_target, key) {
      if (key === Symbol.toPrimitive) return () => 'madOps';
      if (key === 'call') return (name, input, options) => call(name, input, options);
      return typeof key === 'string' && key !== 'then' ? node([key]) : undefined;
    },
  });
  globalThis.madOps = madOps;
  globalThis.madOS = madOps;
  const answer = await __compile(inputs.code)(madOps);
  return { result: answer === undefined ? null : answer };
}"#].concat()
});

static PLAIN_KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z_$][A-Za-z0-9_$]*$").expect("key pattern"));
static LITERALS: LazyLock<Regex> = LazyLock::new(|| {
    let one = r#"(?:"(?:[^"\\]|\\.)*"|-?[0-9][0-9.e+-]*|true|false)"#;
    Regex::new(&format!(r"^{one}(?: \| {one})*$")).expect("literals pattern")
});
static STRING_LITERAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"^"(?:[^"\\]|\\.)*"$"#).expect("string literal pattern"));
static NUMBER_LITERAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^-?[0-9]").expect("number literal pattern"));
static ASK_AGAIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"Ask again with .*$").expect("ask again pattern"));

pub fn script_path(tool_name: &str) -> String {
    format!("madOps.{}", tool_name.replace('-', "_"))
}

pub fn script_names(called: &str) -> Vec<String> {
    let trimmed = crate::log::js_trim(called);
    let name = trimmed.strip_prefix("madOps.").or_else(|| trimmed.strip_prefix("madOS.")).unwrap_or(trimmed).to_owned();
    let other = name.replace(['.', '-'], "_");
    if other == name { vec![name] } else { vec![name, other] }
}

pub fn assistant_schema(tool: &Tool) -> Value {
    without_internal(&without_fields(&input_json_schema(tool), &platform_fields_of(&tool.input)), &tool.input)
}

fn union(members: Vec<String>) -> String {
    let mut unique: Vec<String> = Vec::new();
    for member in members {
        let parts: Vec<String> = if LITERALS.is_match(&member) { member.split(" | ").map(str::to_owned).collect() } else { vec![member] };
        for part in parts {
            if !unique.contains(&part) {
                unique.push(part);
            }
        }
    }
    if unique.iter().any(|m| m == "unknown") {
        return "unknown".into();
    }
    if unique.iter().any(|m| m == "string") {
        unique.retain(|m| !STRING_LITERAL.is_match(m));
    }
    if unique.iter().any(|m| m == "number") {
        unique.retain(|m| !NUMBER_LITERAL.is_match(m));
    }
    if unique.iter().any(|m| m == "boolean") {
        unique.retain(|m| m != "true" && m != "false");
    }
    if unique.len() == 1 { unique.remove(0) } else { unique.join(" | ") }
}

pub fn client_type_text(schema: &Value, indent: usize, optional_undefined: bool) -> String {
    let empty = Map::new();
    let node = schema.as_object().unwrap_or(&empty);
    let pad = " ".repeat(indent);
    if node.get("anyOf").is_some_and(Value::is_array) || node.get("oneOf").is_some_and(Value::is_array) {
        let members = match node.get("anyOf") {
            Some(Value::Null) | None => node.get("oneOf"),
            some => some,
        };
        let members = members.and_then(Value::as_array).cloned().unwrap_or_default();
        return union(members.iter().map(|member| client_type_text(member, indent, optional_undefined)).collect());
    }
    if let Some(value) = node.get("const") {
        return stringify(value);
    }
    if let Some(Value::Array(values)) = node.get("enum") {
        return union(values.iter().map(stringify).collect());
    }
    let kind = node.get("type");
    if let Some(Value::Array(kinds)) = kind {
        return union(
            kinds
                .iter()
                .map(|member| {
                    let mut one = node.clone();
                    one.insert("type".into(), member.clone());
                    client_type_text(&Value::Object(one), indent, optional_undefined)
                })
                .collect(),
        );
    }
    match kind.and_then(Value::as_str) {
        Some("string") => "string".into(),
        Some("number" | "integer") => "number".into(),
        Some("boolean") => "boolean".into(),
        Some("null") => "null".into(),
        Some("array") => {
            let item = match node.get("items") {
                Some(items @ (Value::Object(_) | Value::Array(_))) => client_type_text(items, indent, optional_undefined),
                _ => "unknown".into(),
            };
            format!("Array<{item}>")
        }
        Some("object") => {
            let properties = node.get("properties").and_then(Value::as_object).cloned().unwrap_or_default();
            let required: Vec<&str> = node.get("required").and_then(Value::as_array).map(|r| r.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
            if properties.is_empty() {
                if let Some(extra @ (Value::Object(_) | Value::Array(_))) = node.get("additionalProperties") {
                    return format!("Record<string, {}>", client_type_text(extra, indent, optional_undefined));
                }
                return "Record<string, unknown>".into();
            }
            let fields: Vec<String> = properties
                .iter()
                .map(|(name, property)| {
                    let key = if PLAIN_KEY.is_match(name) { name.clone() } else { stringify(&Value::String(name.clone())) };
                    let kind = client_type_text(property, indent + 2, optional_undefined);
                    if required.contains(&name.as_str()) {
                        format!("{pad}  {key}: {kind};")
                    } else if optional_undefined && kind != "unknown" {
                        format!("{pad}  {key}?: {kind} | undefined;")
                    } else {
                        format!("{pad}  {key}?: {kind};")
                    }
                })
                .collect();
            format!("{{\n{}\n{pad}}}", fields.join("\n"))
        }
        _ => "unknown".into(),
    }
}

pub fn declaration_of(tool: &Tool) -> String {
    let input = client_type_text(&compact_schema(&assistant_schema(tool), 0, Described::All), 0, true);
    let output = client_type_text(&compact_schema(&output_json_schema(tool), 0, Described::All), 0, false);
    let words = short_text(tool.description, 2, 300).replace("*/", "* /");
    let csv = if pages_csv(tool) { " & { csv_page?: { operation_id: string; offset: number; total_chars: number; next_offset?: number } }" } else { "" };
    format!(
        "/** {}. {words}{} */\n{}(input: {input}, options?: CallOptions): Promise<{output}{csv}>;",
        tool.title,
        if changes(tool) { " Changes data." } else { "" },
        script_path(tool.name)
    )
}

pub fn runs_in(scope: ToolScope) -> &'static str {
    match scope {
        ToolScope::Account => "the Account",
        ToolScope::SubAccount => "a Sub-account",
        ToolScope::Either => "a Sub-account or the Account",
    }
}

pub fn catalogue_entry(tool: &Tool) -> Value {
    let mut entry = Map::new();
    entry.insert("name".into(), json!(tool.name));
    entry.insert("call".into(), json!(script_path(tool.name)));
    entry.insert("title".into(), json!(tool.title));
    entry.insert("description".into(), json!(if pages_csv(tool) { format!("{} {}", tool.description, *CSV_SCRIPT_PAGES) } else { tool.description.to_owned() }));
    entry.insert("kind".into(), json!(if changes(tool) { "write" } else { "read" }));
    entry.insert("irreversible".into(), json!(tool.action_class == ActionClass::Irreversible));
    entry.insert("runsIn".into(), json!(runs_in(tool.scope)));
    let approval = approval_of(tool);
    entry.insert("needsApproval".into(), json!(approval.may_stop()));
    entry.insert("approval".into(), json!(approval.when));
    if let Some(words) = approval.words() {
        entry.insert("approvalWhen".into(), json!(words));
    }
    entry.insert("right".into(), json!(format!("{}.{}", tool.permission.module, tool.permission.action.as_str())));
    if let Some(needs) = also_needs(tool) {
        entry.insert("alsoNeeds".into(), needs);
    }
    entry.insert("input".into(), compact_schema(&assistant_schema(tool), 0, Described::All));
    entry.insert("output".into(), compact_schema(&output_json_schema(tool), 0, Described::All));
    entry.insert("types".into(), json!(declaration_of(tool)));
    Value::Object(entry)
}

pub fn core_calls<'a>(offered: impl Iterator<Item = &'a Arc<Tool>>) -> Vec<String> {
    let mut calls: Vec<String> = offered.filter(|tool| tool.mcp_core).map(|tool| format!("{}()", script_path(tool.name))).collect();
    calls.sort();
    calls
}

pub fn code_mode_tools(core_calls: &[String]) -> Value {
    let search_description = [
        "Finds the tools this connection may call, by running your JavaScript over the catalogue: write an async arrow function that takes the catalogue and returns what you need from it (names, descriptions, input schemas, TypeScript declarations).",
        "Only what it returns comes back, so return little.",
        CATALOGUE_TYPES,
        "Examples:",
        r#"async (catalogue) => catalogue.filter((t) => /invoice/i.test(t.name + " " + t.description)).map((t) => ({ call: t.call, kind: t.kind, title: t.title }))"#,
        r#"async (catalogue) => catalogue.find((t) => t.name === "contacts.create").types"#,
    ]
    .join("\n");
    let execute_description = [
        "Runs your JavaScript against the CRM: write an async arrow function that calls the madOps client, chains calls and returns only what you need. Each call runs as this connection, with its rights and approvals, one at a time. The code has no network, files or secrets.".to_owned(),
        CLIENT_TYPES.to_owned(),
        CSV_SCRIPT_PAGES.clone(),
        format!("Common calls: {}. search gives every tool's declaration (its types field).", core_calls.join(", ")),
        format!("Limits: {} seconds, {CALLS} tool calls, and the returned value is cut to fit.", EXECUTE_MS / 1000),
        "Send an operation_id (a new UUID) with each script and the same one when you run it again, so no change happens twice. A change that needs a person stops the script there: tell the user, then once they decide call again with the same code and the answer's resume fields as given: operation_id, and approvals, which maps each such change's own operation id (made from what it does, never its place) to its approval id. An approval is used only for the change it was asked for; one whose change no longer comes up is used for nothing and answered back in unused_approvals.".to_owned(),
        r#"Example: async () => { const { contacts } = await madOps.contacts.list({ filter: { field: "email", op: "contains", value: "@acme.com" }, limit: 100 }); return contacts.map((c) => ({ id: c.id, firstName: c.firstName, email: c.email })); }"#.to_owned(),
    ]
    .join("\n");
    json!([
        {
            "name": "search",
            "title": "Search the tools",
            "description": search_description,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "code": { "type": "string", "description": "An async arrow function, such as async (catalogue) => catalogue.filter(...).map(...)." },
                    "sub_account": { "type": "string", "description": "Search what you may call in this Sub-account, by id or exact name; needed only when this connection covers several." }
                },
                "required": ["code"]
            },
            "annotations": { "title": "Search the tools", "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false }
        },
        {
            "name": "execute",
            "title": "Run code against the CRM",
            "description": execute_description,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "code": { "type": "string", "description": "An async arrow function, such as async () => { ... return result; }." },
                    "operation_id": { "type": "string", "description": "A new UUID for this script; send it again when you run the same script again so its changes happen once." },
                    "approvals": { "type": "object", "additionalProperties": { "type": "string" }, "description": "A stopped run's resume approvals, once a person has decided: each change's operation id to its approval id. Pass them as given." },
                    "sub_account": { "type": "string", "description": "The Sub-account calls act in by default, by id or exact name; needed when this connection covers several." }
                },
                "required": ["code"]
            },
            "annotations": { "title": "Run code against the CRM", "readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": false }
        }
    ])
}

fn sha256_url(text: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(text.as_bytes()))
}

fn place_key(sub_account: Option<&Value>) -> Value {
    match sub_account {
        Some(Value::String(text)) => Value::String(crate::log::js_trim(text).to_lowercase()),
        _ => Value::Null,
    }
}

pub fn invalid(message: &str, path: Option<&str>) -> ToolError {
    match path {
        None => ToolError::invalid(message),
        Some(path) => ToolError::invalid(message).with_field(path, message),
    }
}

pub fn script_run_id(code: &str, sub_account: Option<&Value>, given: Option<&Value>) -> Result<String, ToolError> {
    match given {
        None | Some(Value::Null) => {}
        Some(Value::String(id)) if is_valid_operation_id(id) => return Ok(id.clone()),
        Some(_) => {
            return Err(ToolError::invalid("operation_id must be 8 to 128 letters, digits, dots, colons, dashes or underscores.").with_field("operation_id", "Not a valid operation id."));
        }
    }
    let seed = stringify(&json!([code, place_key(sub_account)]));
    let digest = sha256_url(&seed);
    Ok(format!("script.{}", &digest[..32]))
}

pub fn script_write_key(tool: &str, sub_account: Option<&Value>, input: &Value) -> String {
    sha256_url(&stringify(&json!([tool, place_key(sub_account), hash_input(tool, input)])))
}

pub fn script_call_operation_id(run_id: &str, write_key: &str, occurrence: usize) -> String {
    let digest = sha256_url(&stringify(&json!([run_id, write_key])));
    format!("script.{}.{occurrence}", &digest[..32])
}

pub fn code_of(value: Option<&Value>) -> Result<String, ToolError> {
    match value {
        Some(Value::String(code)) if !crate::log::js_trim(code).is_empty() => {
            if code.encode_utf16().count() > CODE_CHARS {
                Err(invalid(&format!("code is at most {CODE_CHARS} characters."), Some("code")))
            } else {
                Ok(code.clone())
            }
        }
        _ => Err(invalid("Pass code, an async arrow function, such as async () => { ... }.", Some("code"))),
    }
}

fn approvals_of(value: Option<&Value>) -> Result<Vec<(String, String)>, ToolError> {
    let shape = "approvals maps the operation id of each change a stopped run asked approval for to its approval id: pass its resume.approvals as given.";
    let Some(value) = value.filter(|v| !v.is_null()) else { return Ok(Vec::new()) };
    let Value::Object(given) = value else { return Err(invalid(shape, Some("approvals"))) };
    if given.len() > CALLS {
        return Err(invalid(&format!("approvals holds at most {CALLS}, one for each call a run may make."), Some("approvals")));
    }
    let mut out: Vec<(String, String)> = Vec::new();
    for key in madops_base_core::js::js_keys(given) {
        let Some(Value::String(id)) = given.get(key) else { return Err(invalid(shape, Some("approvals"))) };
        let id = crate::log::js_trim(id);
        if !is_valid_operation_id(key) || id.is_empty() {
            return Err(invalid(shape, Some("approvals")));
        }
        match out.iter_mut().find(|(k, _)| k == key) {
            Some(slot) => slot.1 = id.to_owned(),
            None => out.push((key.clone(), id.to_owned())),
        }
    }
    Ok(out)
}

fn split_call(sent: &Value) -> (Value, Map<String, Value>) {
    let empty = Map::new();
    let envelope = sent.as_object().unwrap_or(&empty);
    let mut options = envelope.get("options").and_then(Value::as_object).cloned().unwrap_or_default();
    let mut input = match envelope.get("input") {
        None | Some(Value::Null) => json!({}),
        Some(input) => input.clone(),
    };
    if let Value::Object(fields) = &mut input {
        for key in ["sub_account", "operation_id", "approval_id", "csv_offset", "csv_page"] {
            if let Some(value) = fields.shift_remove(key) {
                if !options.contains_key(key) {
                    options.insert(key.into(), value);
                }
            }
        }
    }
    (input, options)
}

#[async_trait]
pub trait ScriptHost: Send + Sync {
    fn find(&self, name: &str) -> Option<Arc<Tool>>;
    async fn unknown(&self, name: &str) -> Result<ToolError, Error>;
    async fn run(&self, tool: Arc<Tool>, input: Value, args: Map<String, Value>) -> Result<CallResult, Error>;
}

pub struct ScriptAnswer {
    pub data: Map<String, Value>,
    pub is_error: bool,
    pub summary: String,
}

#[derive(Clone)]
struct ScriptStep {
    call: usize,
    tool: String,
    write: bool,
    replayed: bool,
    refused: Option<String>,
}

impl ScriptStep {
    fn value(&self) -> Value {
        let mut out = Map::new();
        out.insert("call".into(), json!(self.call));
        out.insert("tool".into(), json!(self.tool));
        out.insert("kind".into(), json!(if self.write { "write" } else { "read" }));
        if self.replayed {
            out.insert("replayed".into(), json!(true));
        }
        if let Some(refused) = &self.refused {
            out.insert("refused".into(), json!(refused));
        }
        Value::Object(out)
    }
}

struct ScriptStop {
    call: usize,
    tool: String,
    id: String,
    error: ToolError,
}

struct Plan {
    tool: Option<Arc<Tool>>,
    input: Value,
    options: Map<String, Value>,
    id: String,
    operation_id: Option<String>,
}

#[derive(Default)]
struct RunState {
    position: usize,
    overs: bool,
    stop: Option<ScriptStop>,
    steps: Vec<ScriptStep>,
    occurrences: HashMap<String, usize>,
    presented: HashSet<String>,
    turn: usize,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct TurnDone {
    state: Arc<Mutex<RunState>>,
    turn: Arc<tokio::sync::Notify>,
    at: usize,
}

impl Drop for TurnDone {
    fn drop(&mut self) {
        {
            let mut held = lock(&self.state);
            held.turn = held.turn.max(self.at);
        }
        self.turn.notify_waiters();
    }
}

fn thrown_failure(thrown: &Error) -> ScriptCallAnswer {
    ScriptCallAnswer::Failed { code: "internal".into(), message: thrown.to_string(), fields: None }
}

fn failed(error: &ToolError) -> ScriptCallAnswer {
    ScriptCallAnswer::Failed { code: error.code.as_str().to_owned(), message: error.message.clone(), fields: error.fields.clone() }
}

pub fn refusal(error: &ToolError) -> ScriptAnswer {
    let mut data = Map::new();
    data.insert("error".into(), error.body());
    ScriptAnswer { data, is_error: true, summary: error.message.clone() }
}

pub fn calls_in_words(calls: &[usize]) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut at = 0;
    while at < calls.len() {
        let first = calls[at];
        let mut last = first;
        while calls.get(at + 1) == Some(&(last + 1)) {
            at += 1;
            last += 1;
        }
        parts.push(if last == first {
            first.to_string()
        } else if last == first + 1 {
            format!("{first}, {last}")
        } else {
            format!("{first} to {last}")
        });
        at += 1;
    }
    let list = if parts.len() <= 1 { parts.first().cloned().unwrap_or_default() } else { format!("{} and {}", parts[..parts.len() - 1].join(", "), parts[parts.len() - 1]) };
    format!("{} {list}", if calls.len() == 1 { "call" } else { "calls" })
}

fn not_run_of(arrived: usize, ran: &BTreeSet<usize>) -> (Vec<usize>, String) {
    let missed: Vec<usize> = (1..=arrived).filter(|call| !ran.contains(call)).collect();
    if arrived == 0 {
        return (missed, "no tool call ran".into());
    }
    let after = format!("every call after call {arrived}");
    let words = if missed.is_empty() { after } else { format!("{}, and {after}", calls_in_words(&missed)) };
    (missed, words)
}

fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 { one.to_owned() } else { many.to_owned() }
}

fn failure(error: Value, steps: &[ScriptStep], writes: &[&ScriptStep], not_run: String, run: &ScriptRunResult, base: &Map<String, Value>, unused_words: &str) -> ScriptAnswer {
    let printed: Vec<String> = run.printed[run.printed.len().saturating_sub(PRINTED_SHOWN)..].to_vec();
    let changed = if writes.is_empty() {
        "No change was made.".to_owned()
    } else {
        format!("{} change{} went through first (calls {}).", writes.len(), plural(writes.len(), "", "s"), writes.iter().map(|s| s.call.to_string()).collect::<Vec<_>>().join(", "))
    };
    let message = error.get("message").and_then(Value::as_str).unwrap_or_default().to_owned();
    let summary = format!(
        "{message} {changed}{}{unused_words}",
        if writes.is_empty() { "" } else { " Running the same code with the same operation_id answers those again instead of repeating them." }
    );
    let mut data = Map::new();
    data.insert("error".into(), error);
    data.insert("ran".into(), Value::Array(steps.iter().map(ScriptStep::value).collect()));
    data.insert("not_run".into(), json!(not_run));
    if !printed.is_empty() {
        data.insert("printed".into(), json!(printed));
    }
    data.insert(
        "next_step".into(),
        json!(format!("Fix the code and run it again with the same operation_id{}, so the changes that went through are not made twice.", if base.contains_key("approvals") { " and approvals" } else { "" })),
    );
    for (key, value) in base {
        data.insert(key.clone(), value.clone());
    }
    ScriptAnswer { is_error: true, summary, data: fit_result(data, crate::mcp_shape::RESULT_CHARS) }
}

fn approvals_value(approvals: &[(String, String)]) -> Value {
    Value::Object(approvals.iter().map(|(k, v)| (k.clone(), json!(v))).collect())
}

pub async fn run_script(args: &Map<String, Value>, host: Arc<dyn ScriptHost>, runner: &dyn ScriptRunner, tenant: String) -> ScriptAnswer {
    let code = match code_of(args.get("code")) {
        Ok(code) => code,
        Err(error) => return refusal(&error),
    };
    let approvals = match approvals_of(args.get("approvals")) {
        Ok(approvals) => approvals,
        Err(error) => return refusal(&error),
    };
    let run_id = match script_run_id(&code, args.get("sub_account"), args.get("operation_id")) {
        Ok(id) => id,
        Err(error) => return refusal(&error),
    };
    let state = Arc::new(Mutex::new(RunState::default()));
    let turn = Arc::new(tokio::sync::Notify::new());
    let shared_args = Arc::new(args.clone());
    let approvals_map: Arc<HashMap<String, String>> = Arc::new(approvals.iter().cloned().collect());
    let run_id_shared = Arc::new(run_id.clone());
    let spawner = tokio::runtime::Handle::current();

    let call = {
        let state = state.clone();
        let turn = turn.clone();
        let host = host.clone();
        let args = shared_args.clone();
        let approvals = approvals_map.clone();
        let run_id = run_id_shared.clone();
        Arc::new(move |name: String, sent: Value, stopped: Stopped| -> madops_base_core::tool::BoxFuture<ScriptCallAnswer> {
            let at;
            {
                let mut held = lock(&state);
                held.position += 1;
                at = held.position;
                if at > CALLS {
                    held.overs = true;
                    return Box::pin(async { ScriptCallAnswer::Stop });
                }
            }
            let tool = script_names(&name).iter().find_map(|candidate| host.find(candidate));
            let (input, options) = split_call(&sent);
            let plan = match tool {
                None => Plan { tool: None, input, options, id: String::new(), operation_id: None },
                Some(tool) => {
                    let place = match options.get("sub_account") {
                        None | Some(Value::Null) => args.get("sub_account"),
                        some => some,
                    };
                    let key = script_write_key(tool.name, place, &input);
                    let occurrence = {
                        let mut held = lock(&state);
                        let next = held.occurrences.get(&key).copied().unwrap_or(0) + 1;
                        held.occurrences.insert(key.clone(), next);
                        next
                    };
                    let own = options.get("operation_id").and_then(Value::as_str).map(str::to_owned);
                    let id = own.unwrap_or_else(|| script_call_operation_id(&run_id, &key, occurrence));
                    let operation_id = if changes(&tool) { Some(id.clone()) } else { None };
                    Plan { tool: Some(tool), input, options, id, operation_id }
                }
            };
            let state = state.clone();
            let turn = turn.clone();
            let host = host.clone();
            let args = args.clone();
            let approvals = approvals.clone();
            let task = spawner.spawn(async move {
                loop {
                    let notified = turn.notified();
                    if lock(&state).turn + 1 == at {
                        break;
                    }
                    notified.await;
                }
                let _done = TurnDone { state: state.clone(), turn: turn.clone(), at };
                call_one(&name, plan, &stopped, at, &state, host.as_ref(), &args, &approvals).await
            });
            Box::pin(async move {
                match task.await {
                    Ok(answer) => answer,
                    Err(failed) if failed.is_panic() => std::panic::resume_unwind(failed.into_panic()),
                    Err(_) => ScriptCallAnswer::Stop,
                }
            })
        })
    };

    let run = runner
        .run(ScriptRun {
            tenant,
            source: EXECUTE_SOURCE.clone(),
            inputs: Map::from_iter([("code".to_owned(), json!(code))]),
            shared: None,
            call,
            limits: ScriptLimits { time_ms: EXECUTE_MS, memory_bytes: None, heap_mb: None, output_bytes: Some(OUTPUT_BYTES) },
        })
        .await;

    let held = lock(&state);
    let steps = held.steps.clone();
    let writes: Vec<&ScriptStep> = steps.iter().filter(|s| s.write && s.refused.is_none()).collect();
    let unused: Vec<(String, String)> = approvals.iter().filter(|(id, _)| !held.presented.contains(id)).cloned().collect();
    let mut base = Map::new();
    base.insert("operation_id".into(), json!(run_id));
    if !approvals.is_empty() {
        base.insert("approvals".into(), approvals_value(&approvals));
    }
    if !unused.is_empty() {
        base.insert("unused_approvals".into(), approvals_value(&unused));
    }
    base.insert("metered_ms".into(), num(run.metered_ms));
    let ended = held.stop.is_none() && !held.overs && run.ok && run.outputs.is_some();
    let count = unused.len();
    let unused_words = if count == 0 {
        String::new()
    } else if ended {
        format!(
            " {count} approval{} went unused (unused_approvals): the change each was asked for no longer comes up in the script, and an approval is used for no other.",
            plural(count, "", "s")
        )
    } else {
        format!(" {count} approval{} not reached in this run (unused_approvals); kept in approvals for the change each was asked for.", plural(count, " was", "s were"))
    };
    if let Some(stopped) = &held.stop {
        let approval = stopped.error.approval.clone();
        let mut resume_approvals = approvals.clone();
        if let Some(approval) = &approval {
            match resume_approvals.iter_mut().find(|(k, _)| *k == stopped.id) {
                Some(slot) => slot.1 = approval.id.clone(),
                None => resume_approvals.push((stopped.id.clone(), approval.id.clone())),
            }
        }
        let resume = json!({ "operation_id": run_id, "approvals": approvals_value(&resume_approvals) });
        let message = format!("{} The script stopped at call {} ({}); nothing after it ran.", stopped.error.message, stopped.call, stopped.tool);
        let summary = format!(
            "{message}{} Once a person decides, call execute again with the same code, operation_id and approvals: {}, within {} hours (after that, the changes that went through are no longer remembered and would be made again).{unused_words}",
            approval.as_ref().map_or_else(String::new, |a| format!(" Approval id: {}.", a.id)),
            stringify(&resume),
            OPERATION_TTL_MS / 3_600_000
        );
        let mut data = Map::new();
        data.insert("error".into(), stopped.error.body());
        data.insert("stopped_at".into(), json!({ "call": stopped.call, "tool": stopped.tool }));
        data.insert("ran".into(), Value::Array(steps.iter().map(ScriptStep::value).collect()));
        data.insert("not_run".into(), json!(format!("call {} ({}) and every call after it", stopped.call, stopped.tool)));
        data.insert("resume".into(), resume);
        data.insert("next_step".into(), json!("Tell the user a person must approve this; once they decide, call execute again with the same code and the resume fields."));
        for (key, value) in &base {
            data.insert(key.clone(), value.clone());
        }
        return ScriptAnswer { is_error: true, summary, data: fit_result(data, crate::mcp_shape::RESULT_CHARS) };
    }
    let ran: BTreeSet<usize> = steps.iter().map(|s| s.call).collect();
    let (missed, not_run) = not_run_of(held.position, &ran);
    if held.overs {
        let error = json!({ "code": "invalid_input", "message": format!("The script was stopped at its limit of {CALLS} tool calls; {} did not run.", calls_in_words(&missed)) });
        return failure(error, &steps, &writes, not_run, &run, &base, &unused_words);
    }
    let outputs = match (&run.ok, &run.outputs) {
        (true, Some(outputs)) => outputs.clone(),
        _ => {
            let code = if run.limit.is_some() { "invalid_input" } else { "script_failed" };
            let error = json!({ "code": code, "message": run.error.clone().unwrap_or_else(|| "The script failed.".to_owned()) });
            return failure(error, &steps, &writes, not_run, &run, &base, &unused_words);
        }
    };
    let mut data = Map::new();
    data.insert("result".into(), match outputs.get("result") {
        None | Some(Value::Null) => Value::Null,
        Some(result) => result.clone(),
    });
    data.insert("calls".into(), Value::Array(steps.iter().map(ScriptStep::value).collect()));
    for (key, value) in &base {
        data.insert(key.clone(), value.clone());
    }
    let mut data = fit_result(data, crate::mcp_shape::RESULT_CHARS);
    if data.get("truncated") == Some(&Value::Bool(true)) {
        if let Some(Value::String(note)) = data.get("note").cloned() {
            data.insert("note".into(), json!(ASK_AGAIN.replace(&note, "Return less from the function: filter, count or pick the fields you need.").into_owned()));
        }
    }
    let replayed = writes.iter().filter(|s| s.replayed).count();
    let again = if replayed == 0 {
        String::new()
    } else {
        format!(" ({replayed} answered from an earlier run with this operation_id, not made again; to make them again on purpose, send a new operation_id)")
    };
    let summary = format!(
        "The script ran: {} tool call{}, {} change{}{again}.{unused_words}",
        steps.len(),
        plural(steps.len(), "", "s"),
        writes.len(),
        plural(writes.len(), "", "s")
    );
    ScriptAnswer { is_error: false, data, summary }
}

#[allow(clippy::too_many_arguments)]
async fn call_one(name: &str, plan: Plan, stopped: &Stopped, at: usize, state: &Mutex<RunState>, host: &dyn ScriptHost, args: &Map<String, Value>, approvals: &HashMap<String, String>) -> ScriptCallAnswer {
    {
        let held = lock(state);
        if held.stop.is_some() || held.overs || *stopped.borrow() {
            return ScriptCallAnswer::Stop;
        }
    }
    let Some(tool) = plan.tool else {
        let error = match host.unknown(name).await {
            Ok(error) => error,
            Err(thrown) => return thrown_failure(&thrown),
        };
        lock(state).steps.push(ScriptStep { call: at, tool: name.to_owned(), write: false, replayed: false, refused: Some(error.code.as_str().to_owned()) });
        return failed(&error);
    };
    let write = changes(&tool);
    let place = match plan.options.get("sub_account") {
        None | Some(Value::Null) => args.get("sub_account").cloned(),
        some => some.cloned(),
    };
    if let Some(Value::String(place)) = &place {
        if crate::log::js_trim(place).to_lowercase() == "all" {
            let message = "sub_account \"all\" is for one call of the tool list; in a script, list the Sub-accounts with madOps.clients.list() and call the tool in each.";
            lock(state).steps.push(ScriptStep { call: at, tool: tool.name.to_owned(), write, replayed: false, refused: Some("invalid_input".into()) });
            return ScriptCallAnswer::Failed { code: "invalid_input".into(), message: message.into(), fields: None };
        }
    }
    lock(state).presented.insert(plan.id.clone());
    let approval = approvals.get(&plan.id).cloned().or_else(|| plan.options.get("approval_id").and_then(Value::as_str).map(str::to_owned));
    let mut sent = Map::new();
    if let Some(place) = place {
        sent.insert("sub_account".into(), place);
    }
    if let Some(id) = &plan.operation_id {
        sent.insert("operation_id".into(), json!(id));
    }
    if let Some(approval) = approval {
        sent.insert("approval_id".into(), json!(approval));
    }
    if !approvals.is_empty() {
        sent.insert("run_approvals".into(), approvals.values().cloned().collect());
    }
    for key in ["csv_offset", "csv_page"] {
        if let Some(value) = plan.options.get(key) {
            sent.insert(key.into(), value.clone());
        }
    }
    let done = match host.run(tool.clone(), plan.input, sent).await {
        Ok(done) => done,
        Err(thrown) => return thrown_failure(&thrown),
    };
    match done {
        CallResult::Err(error) => {
            if error.code == ErrorCode::ApprovalRequired {
                lock(state).stop = Some(ScriptStop { call: at, tool: tool.name.to_owned(), id: plan.id, error });
                return ScriptCallAnswer::Stop;
            }
            lock(state).steps.push(ScriptStep { call: at, tool: tool.name.to_owned(), write, replayed: false, refused: Some(error.code.as_str().to_owned()) });
            failed(&error)
        }
        CallResult::Ok { data, operation } => {
            let replayed = operation.as_ref().is_some_and(|o| o.replayed);
            lock(state).steps.push(ScriptStep { call: at, tool: tool.name.to_owned(), write, replayed, refused: None });
            ScriptCallAnswer::Ok(data)
        }
    }
}

pub struct Catalogue {
    json: Arc<BTreeMap<String, Vec<u8>>>,
    at: HashMap<String, usize>,
    size: usize,
}

pub fn catalogue_of(offered: &[Arc<Tool>]) -> Catalogue {
    let entries: Vec<String> = offered.iter().map(|tool| stringify(&catalogue_entry(tool))).collect();
    let text = format!("[{}]", entries.join(","));
    let bytes = stringify(&Value::String(text)).into_bytes();
    Catalogue {
        json: Arc::new(BTreeMap::from([("catalogue".to_owned(), bytes)])),
        at: offered.iter().enumerate().map(|(at, tool)| (tool.name.to_owned(), at)).collect(),
        size: offered.len(),
    }
}

pub async fn run_search(code: String, catalogue: &Catalogue, may: Option<&BTreeSet<String>>, runner: &dyn ScriptRunner, tenant: String) -> ScriptAnswer {
    let allowed: Vec<usize> = match may {
        None => (0..catalogue.size).collect(),
        Some(may) => {
            let mut found: Vec<usize> = may.iter().filter_map(|name| catalogue.at.get(name).copied()).collect();
            found.sort_unstable();
            found
        }
    };
    let call = Arc::new(|_name: String, _sent: Value, _stopped: Stopped| -> madops_base_core::tool::BoxFuture<ScriptCallAnswer> {
        Box::pin(async { ScriptCallAnswer::Failed { code: "forbidden".into(), message: "search only reads the catalogue: call tools with execute.".into(), fields: None } })
    });
    let run = runner
        .run(ScriptRun {
            tenant,
            source: SEARCH_SOURCE.clone(),
            inputs: Map::from_iter([("code".to_owned(), json!(code)), ("allowed".to_owned(), json!(allowed))]),
            shared: Some(catalogue.json.clone()),
            call,
            limits: ScriptLimits { time_ms: SEARCH_MS, memory_bytes: Some(MEMORY_BYTES), heap_mb: Some(HEAP_MB), output_bytes: Some(OUTPUT_BYTES) },
        })
        .await;
    let outputs = match (&run.ok, &run.outputs) {
        (true, Some(outputs)) => outputs.clone(),
        _ => {
            let printed: Vec<String> = run.printed[run.printed.len().saturating_sub(PRINTED_SHOWN)..].to_vec();
            let message = run.error.clone().unwrap_or_else(|| "The search failed.".to_owned());
            let mut data = Map::new();
            data.insert("error".into(), json!({ "code": "invalid_input", "message": message }));
            if !printed.is_empty() {
                data.insert("printed".into(), json!(printed));
            }
            data.insert("next_step".into(), json!("Fix the function and search again."));
            return ScriptAnswer { is_error: true, summary: message, data };
        }
    };
    let mut data = Map::new();
    data.insert("result".into(), match outputs.get("result") {
        None | Some(Value::Null) => Value::Null,
        Some(result) => result.clone(),
    });
    data.insert("searched".into(), json!(allowed.len()));
    let mut data = fit_result(data, crate::mcp_shape::RESULT_CHARS);
    if data.get("truncated") == Some(&Value::Bool(true)) {
        if let Some(Value::String(note)) = data.get("note").cloned() {
            data.insert("note".into(), json!(ASK_AGAIN.replace(&note, "Return less: filter first, and pick the fields you need.").into_owned()));
        }
    }
    ScriptAnswer { is_error: false, data, summary: format!("Searched {} tools you may call.", allowed.len()) }
}

struct Waiter {
    caller: String,
    account: String,
    enter: tokio::sync::oneshot::Sender<RunPlace>,
}

#[derive(Default)]
struct GateState {
    going: HashMap<String, usize>,
    waiters: Vec<Waiter>,
}

#[derive(Default)]
pub struct RunGate {
    state: Mutex<GateState>,
}

pub struct RunPlace {
    gate: Arc<RunGate>,
    caller: String,
    account: String,
}

impl Drop for RunPlace {
    fn drop(&mut self) {
        self.gate.release(&self.caller, &self.account);
    }
}

impl GateState {
    fn count(&self, key: &str) -> usize {
        self.going.get(key).copied().unwrap_or(0)
    }

    fn bump(&mut self, key: String, up: bool) {
        let next = if up { self.count(&key) + 1 } else { self.count(&key).saturating_sub(1) };
        if next == 0 {
            self.going.remove(&key);
        } else {
            self.going.insert(key, next);
        }
    }

    fn fits(&self, caller: &str, account: &str) -> bool {
        self.count(&format!("caller {caller}")) < RUNS_PER_CALLER && self.count(&format!("account {account}")) < RUNS_PER_ACCOUNT
    }

    fn place(&mut self, caller: &str, account: &str) {
        self.bump(format!("caller {caller}"), true);
        self.bump(format!("account {account}"), true);
    }
}

impl RunGate {
    pub async fn take(self: &Arc<Self>, caller: &str, account: &str) -> Result<RunPlace, ToolError> {
        let waiting = {
            let mut state = lock(&self.state);
            if state.fits(caller, account) {
                state.place(caller, account);
                return Ok(RunPlace { gate: self.clone(), caller: caller.to_owned(), account: account.to_owned() });
            }
            let mine = state.waiters.iter().filter(|w| w.caller == caller).count();
            if mine >= RUNS_WAITING || state.waiters.len() >= RUNS_WAITING_IN_ALL {
                let said = if mine >= RUNS_WAITING { format!("this connection has {} going and {mine} waiting", state.count(&format!("caller {caller}"))) } else { "the server has many waiting".to_owned() };
                let mut error = ToolError::new(ErrorCode::QuotaExceeded, format!("Too many runs at once: {said}. Wait for one to end, then run it again."));
                error.retry_after_seconds = Some(5);
                return Err(error);
            }
            let (enter, waiting) = tokio::sync::oneshot::channel();
            state.waiters.push(Waiter { caller: caller.to_owned(), account: account.to_owned(), enter });
            waiting
        };
        waiting.await.map_err(|_| ToolError::internal("The run gate closed."))
    }

    fn release(self: &Arc<Self>, caller: &str, account: &str) {
        let mut unclaimed = Vec::new();
        {
            let mut state = lock(&self.state);
            state.bump(format!("caller {caller}"), false);
            state.bump(format!("account {account}"), false);
            let mut at = 0;
            while at < state.waiters.len() {
                let fits = {
                    let waiter = &state.waiters[at];
                    state.fits(&waiter.caller, &waiter.account)
                };
                if fits {
                    let waiter = state.waiters.remove(at);
                    state.place(&waiter.caller, &waiter.account);
                    let place = RunPlace { gate: self.clone(), caller: waiter.caller.clone(), account: waiter.account.clone() };
                    if let Err(place) = waiter.enter.send(place) {
                        unclaimed.push(place);
                    }
                } else {
                    at += 1;
                }
            }
        }
        drop(unclaimed);
    }
}

pub fn run_tenant(account_id: &str, sub_account_id: Option<&str>) -> String {
    sub_account_id.unwrap_or(account_id).to_owned()
}
