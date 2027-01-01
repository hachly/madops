// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use madops_base::front::paths::decode_uri_component;
use madops_base::front::start::whatwg_url;
use madops_base::seams::Seams;
use madops_base::seams::code_runtime::{AddressFetch, FetchAnswer, ReachError, tenant_address_fetch_within};
use madops_base::shared::js::slice;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

const MODERN: &str = "2026-07-28";
const LEGACY: &str = "2025-11-25";
const MODERN_ERRORS: [i64; 3] = [-32020, -32021, -32022];
const MOST_BYTES: usize = 1024 * 1024;
const LIST_WAIT: Duration = Duration::from_secs(20);
const CALL_WAIT: Duration = Duration::from_secs(6);
const PAGES: usize = 20;
const MOST_LISTED: usize = 500;
const TOOL_PARTS: usize = 500;
const LIST_PARTS: usize = 20_000;
const MOST_TEXT: i64 = 100_000;
const TOOL_KEY: usize = 40;

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Access {
    pub url: String,
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub headers: Vec<(String, String)>,
}

impl Access {
    pub fn host(&self) -> String {
        whatwg_url(&self.url).map(|url| url.hostname).unwrap_or_default()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Tool {
    pub name: String,
    pub key: String,
    pub description: String,
    pub schema: Value,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mirrored: Vec<(Vec<String>, String)>,
}

#[derive(Clone, Copy, PartialEq)]
enum Era {
    Modern,
    Legacy,
}

enum Problem {
    OtherEra,
    Said(String),
}

impl From<&str> for Problem {
    fn from(why: &str) -> Self {
        Self::Said(why.to_owned())
    }
}

const NO_ANSWER: &str = "The server didn't answer. Check the address.";
const TOO_LONG: &str = "The server's answer is too long to read.";
const UNKNOWN: &str = "No clear answer came back, so it isn't known whether this went through. Don't start it again now; go on without it.";
const NOT_MCP: &str = "What answers at this address isn't an MCP server.";

struct Session<'a> {
    seams: &'a Seams,
    access: &'a Access,
    era: Era,
    id: Option<String>,
    version: String,
    asked: u64,
}

fn header_value(value: &str) -> String {
    let plain = value.bytes().all(|b| (0x20..0x7f).contains(&b)) && value.trim() == value && !(value.starts_with("=?base64?") && value.ends_with("?="));
    if plain { value.to_owned() } else { format!("=?base64?{}?=", STANDARD.encode(value)) }
}

impl<'a> Session<'a> {
    fn new(seams: &'a Seams, access: &'a Access, era: Era) -> Self {
        Self { seams, access, era, id: None, version: if era == Era::Modern { MODERN } else { LEGACY }.to_owned(), asked: 0 }
    }

    async fn post(&self, body: &Value, more: Vec<(String, String)>) -> Result<FetchAnswer, Problem> {
        let mut ours: Vec<(String, String)> = vec![("content-type".into(), "application/json".into()), ("accept".into(), "application/json, text/event-stream".into())];
        if self.era == Era::Modern || body["method"] != "initialize" {
            ours.push(("mcp-protocol-version".into(), self.version.clone()));
        }
        ours.extend(self.id.iter().map(|id| ("mcp-session-id".to_owned(), id.clone())));
        ours.extend(more);
        let named = |name: &str| self.access.headers.iter().any(|(theirs, _)| theirs.eq_ignore_ascii_case(name));
        if let Some(key) = self.access.key.as_ref().filter(|_| !named("authorization")) {
            ours.push(("authorization".into(), format!("Bearer {key}")));
        }
        let theirs = self.access.headers.iter().filter(|(name, _)| !ours.iter().any(|(own, _)| own.eq_ignore_ascii_case(name))).cloned().collect::<Vec<_>>();
        let init = AddressFetch { method: Some("POST".into()), headers: [ours, theirs].concat(), body: Some(body.to_string().into_bytes()), stopped: None };
        tenant_address_fetch_within(self.seams, &self.access.url, init, LIST_WAIT.as_millis() as u64, MOST_BYTES).await.map_err(|error| match error {
            ReachError::Refused(refused) if refused.message.starts_with("Refused the answer") => TOO_LONG.into(),
            ReachError::Refused(_) => "This address can't be used. Give the server's public https address: it can't point into a private network or send us on to another address.".into(),
            ReachError::Failed(_) => NO_ANSWER.into(),
        })
    }

    async fn ask(&mut self, method: &str, mut params: Value, more: Vec<(String, String)>) -> Result<Value, Problem> {
        self.asked += 1;
        let calls = method == "tools/call";
        let mut headers = more;
        if self.era == Era::Modern {
            params["_meta"] = json!({
                "io.modelcontextprotocol/protocolVersion": self.version,
                "io.modelcontextprotocol/clientInfo": { "name": "crm", "version": "1" },
                "io.modelcontextprotocol/clientCapabilities": {},
            });
            headers.push(("mcp-method".into(), method.to_owned()));
            headers.extend(params["name"].as_str().map(|name| ("mcp-name".to_owned(), header_value(name))));
        }
        let answer = self.post(&json!({ "jsonrpc": "2.0", "id": self.asked, "method": method, "params": params }), headers).await.map_err(|problem| match problem {
            Problem::Said(why) if calls && (why == NO_ANSWER || why == TOO_LONG) => UNKNOWN.into(),
            other => other,
        })?;
        if calls && answer.status >= 500 {
            return Err(UNKNOWN.into());
        }
        let said = message_of(&answer, self.asked);
        let code = said.as_ref().and_then(|said| said["error"]["code"].as_i64());
        if matches!(answer.status, 401 | 403) {
            return Err(if self.access.key.is_some() {
                "The server refused this key.".into()
            } else if !self.access.headers.is_empty() {
                "The server doesn't let you in with these headers. If it gives you a key, add it. Signing in to a server isn't possible here.".into()
            } else {
                "The server only lets you in with a key or by signing in. Signing in to a server isn't possible here: if it gives you a key, add it.".into()
            });
        }
        let refused = !(200..300).contains(&answer.status);
        let answered = code.is_some_and(|code| MODERN_ERRORS.contains(&code)) || (calls && (self.era == Era::Legacy || said.as_ref().is_some_and(|said| said["id"].is_u64())));
        if (400..500).contains(&answer.status) && !matches!(answer.status, 408 | 429) && !answered {
            return Err(Problem::OtherEra);
        }
        if self.id.is_none() && method == "initialize" {
            self.id = answer.headers.iter().find(|(name, _)| name.eq_ignore_ascii_case("mcp-session-id")).map(|(_, id)| id.clone());
        }
        match said {
            Some(said) if said["result"].is_object() && !refused => Ok(said["result"].clone()),
            Some(said) if said["error"].is_object() && self.era == Era::Modern && method == "tools/list" && !code.is_some_and(|code| MODERN_ERRORS.contains(&code)) => Err(Problem::OtherEra),
            Some(said) if said["error"].is_object() => Err(Problem::Said(format!("The server refused: {}", slice(&self.unsaid(said["error"]["message"].as_str().unwrap_or("no reason given")), 0, Some(500))))),
            _ if refused => Err(NO_ANSWER.into()),
            _ if calls => Err(UNKNOWN.into()),
            _ => Err(NOT_MCP.into()),
        }
    }

    fn unsaid(&self, text: &str) -> String {
        let access = self.access;
        let mut secrets: Vec<String> = access.key.iter().chain([&access.url]).filter(|secret| secret.len() > 3).cloned().collect();
        let cut = |c: char| !(c.is_ascii_alphanumeric() || "-_.~+%".contains(c));
        let address = access.url.split_once("://").and_then(|(_, rest)| rest.split_once(['/', '?'])).map_or("", |(_, path)| path);
        let sent = access.key.iter().chain(access.headers.iter().map(|(_, value)| value)).map(|whole| (whole.as_str(), 6, 12));
        for (whole, with_digit, without) in sent.chain([(address, 8, 16)]) {
            for part in std::iter::once(whole).chain(whole.split(cut)) {
                secrets.extend([part.to_owned(), decode_uri_component(part)].into_iter().filter(|part| part.len() >= without || (part.len() >= with_digit && part.bytes().any(|b| b.is_ascii_digit()))));
            }
        }
        secrets.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
        secrets.iter().fold(text.to_owned(), |text, secret| text.replace(secret.as_str(), "…"))
    }

    async fn open(&mut self) -> Result<(), Problem> {
        if self.era == Era::Modern {
            return Ok(());
        }
        let hello = json!({ "protocolVersion": LEGACY, "capabilities": {}, "clientInfo": { "name": "crm", "version": "1" } });
        let answer = self.ask("initialize", hello, Vec::new()).await?;
        self.version = answer["protocolVersion"].as_str().unwrap_or(LEGACY).to_owned();
        self.post(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }), Vec::new()).await.map(|_| ())
    }
}

fn message_of(answer: &FetchAnswer, id: u64) -> Option<Value> {
    said_in(answer, id).map(without_nul)
}

fn without_nul(value: Value) -> Value {
    match value {
        Value::String(text) if text.contains('\0') => json!(text.replace('\0', "")),
        Value::Array(items) => items.into_iter().map(without_nul).collect(),
        Value::Object(map) => map.into_iter().map(|(key, held)| (key.replace('\0', ""), without_nul(held))).collect(),
        other => other,
    }
}

fn said_in(answer: &FetchAnswer, id: u64) -> Option<Value> {
    let text = String::from_utf8_lossy(&answer.body);
    let ours = |said: &Value| said["id"].as_u64() == Some(id) || (said["id"].is_null() && said["error"].is_object());
    if let Ok(said) = serde_json::from_str::<Value>(&text) {
        return Some(said).filter(ours);
    }
    let lines = text.replace("\r\n", "\n").replace('\r', "\n");
    lines
        .split("\n\n")
        .map(|event| event.lines().filter_map(|line| line.strip_prefix("data:")).map(|data| data.strip_prefix(' ').unwrap_or(data)).collect::<Vec<_>>().join("\n"))
        .filter_map(|data| serde_json::from_str::<Value>(&data).ok())
        .find(ours)
}

async fn within<T>(wait: Duration, late: &str, work: impl Future<Output = Result<T, Problem>>) -> Result<T, String> {
    match tokio::time::timeout(wait, work).await {
        Ok(Ok(done)) => Ok(done),
        Ok(Err(Problem::Said(why))) => Err(why),
        Ok(Err(Problem::OtherEra)) => Err(NOT_MCP.to_owned()),
        Err(_) => Err(late.to_owned()),
    }
}

pub async fn tools_of(seams: &Seams, access: &Access) -> Result<(Vec<Tool>, bool), String> {
    within(LIST_WAIT, "The server took too long to answer.", async {
        match listed(seams, access, Era::Modern).await {
            Err(Problem::OtherEra) => listed(seams, access, Era::Legacy).await.map(|tools| (tools, true)),
            found => found.map(|tools| (tools, false)),
        }
    })
    .await
}

async fn listed(seams: &Seams, access: &Access, era: Era) -> Result<Vec<Tool>, Problem> {
    let mut session = Session::new(seams, access, era);
    session.open().await?;
    let mut tools: Vec<Tool> = Vec::new();
    let (mut names, mut keys) = (HashSet::new(), HashSet::new());
    let mut parts = LIST_PARTS;
    let mut cursor = Value::Null;
    'pages: for _ in 0..PAGES {
        let page = session.ask("tools/list", if cursor.is_null() { json!({}) } else { json!({ "cursor": cursor }) }, Vec::new()).await?;
        let Some(found) = page["tools"].as_array() else { return Err(NOT_MCP.into()) };
        for tool in found {
            if tools.len() == MOST_LISTED {
                break 'pages;
            }
            let Some(name) = tool["name"].as_str().filter(|name| !name.is_empty()) else { continue };
            let mirrored = if era == Era::Modern { mirrored(&tool["inputSchema"]) } else { Some(Vec::new()) };
            let Some(mirrored) = mirrored else { continue };
            if !names.insert(name.to_owned()) {
                continue;
            }
            let key = key_for(name, &keys);
            keys.insert(key.clone());
            let mut left = parts.min(TOOL_PARTS);
            let had = left;
            let schema = plain(&tool["inputSchema"], &tool["inputSchema"], 0, &mut left);
            parts -= had - left;
            let description = [&tool["description"], &tool["title"]].into_iter().find_map(Value::as_str).unwrap_or(name);
            tools.push(Tool { name: name.to_owned(), key, description: slice(description, 0, Some(900)), schema, mirrored });
        }
        cursor = page["nextCursor"].clone();
        if !cursor.is_string() {
            break;
        }
    }
    if tools.is_empty() { Err("The server has no tools.".into()) } else { Ok(tools) }
}

fn key_for(name: &str, taken: &HashSet<String>) -> String {
    let plain: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).take(TOOL_KEY).collect();
    let free = |key: &str| !taken.contains(key);
    if free(&plain) {
        return plain;
    }
    (2..).map(|n| format!("{}_{n}", &plain[..plain.len().min(TOOL_KEY - 5)])).find(|key| free(key)).unwrap_or(plain)
}

fn mirrored(schema: &Value) -> Option<Vec<(Vec<String>, String)>> {
    fn walk(at: &Value, path: &mut Vec<String>, found: &mut Vec<(Vec<String>, String)>, taken: &mut HashSet<String>) -> usize {
        let mut seen = 0;
        for (name, part) in at["properties"].as_object().into_iter().flatten() {
            path.push(name.clone());
            if let Some(header) = part.get("x-mcp-header") {
                seen += 1;
                let header = header.as_str().filter(|h| !h.is_empty() && h.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)));
                let few = found.len() < 50 && path.iter().map(String::len).sum::<usize>() <= 1_000;
                if let Some(header) = header.filter(|h| few && matches!(part["type"].as_str(), Some("string" | "integer" | "boolean")) && taken.insert(h.to_ascii_lowercase())) {
                    found.push((path.clone(), header.to_owned()));
                }
            }
            seen += walk(part, path, found, taken);
            path.pop();
        }
        seen
    }
    let mut found = Vec::new();
    walk(schema, &mut Vec::new(), &mut found, &mut HashSet::new());
    (schema.to_string().matches("\"x-mcp-header\":").count() == found.len()).then_some(found)
}

fn plain(schema: &Value, root: &Value, depth: usize, left: &mut usize) -> Value {
    let words = |value: &Value| value.as_str().map_or(0, |text| text.len().min(500) / 50);
    *left = left.saturating_sub(1 + words(&schema["description"]));
    if depth > 6 || *left == 0 {
        return json!({ "type": "object", "additionalProperties": true });
    }
    if let Some(target) = schema["$ref"].as_str().and_then(|r| r.strip_prefix('#')).and_then(|r| root.pointer(r)) {
        return plain(target, root, depth + 1, left);
    }
    let options = ["anyOf", "oneOf", "allOf"].into_iter().find_map(|k| schema[k].as_array());
    if let (Some(option), true) = (options.and_then(|list| list.iter().take(100).find(|o| o["type"] != "null")), schema["type"].is_null() && schema["properties"].is_null()) {
        let mut shape = plain(option, root, depth + 1, left);
        if let Some(said) = schema["description"].as_str() {
            shape["description"] = json!(slice(said, 0, Some(500)));
        }
        return shape;
    }
    let kinds = ["object", "array", "string", "number", "integer", "boolean"];
    let named = schema["type"].as_str().or_else(|| schema["type"].as_array().and_then(|types| types.iter().take(10).filter_map(Value::as_str).find(|t| *t != "null")));
    let guessed = if depth == 0 || schema["properties"].is_object() { "object" } else { "string" };
    let kind = named.filter(|t| depth > 0 && kinds.contains(t)).unwrap_or(guessed);
    let mut out = Map::new();
    out.insert("type".into(), json!(kind));
    if let Some(said) = schema["description"].as_str() {
        out.insert("description".into(), json!(slice(said, 0, Some(500))));
    }
    match kind {
        "object" => {
            let mut properties = Map::new();
            for (name, part) in schema["properties"].as_object().into_iter().flatten() {
                *left = left.saturating_sub(name.len() / 50);
                if *left == 0 {
                    break;
                }
                properties.insert(name.clone(), plain(part, root, depth + 1, left));
            }
            if properties.is_empty() {
                out.insert("additionalProperties".into(), json!(true));
            } else {
                let asked: HashSet<&str> = schema["required"].as_array().into_iter().flatten().take(2_000).filter_map(Value::as_str).collect();
                let required: Vec<&str> = properties.keys().map(String::as_str).filter(|name| asked.contains(name)).collect();
                if !required.is_empty() {
                    out.insert("required".into(), json!(required));
                }
                out.insert("properties".into(), Value::Object(properties));
            }
        }
        "array" => {
            let items = &schema["items"];
            out.insert("items".into(), if items.is_object() { plain(items, root, depth + 1, left) } else { json!({ "type": "string" }) });
        }
        "string" => {
            let words: Vec<&str> = schema["enum"].as_array().into_iter().flatten().take(2_000).filter_map(Value::as_str).filter(|word| !word.is_empty()).collect();
            *left = left.saturating_sub(words.iter().map(|word| word.len() / 50 + 1).sum::<usize>() / 4);
            if !words.is_empty() && *left > 0 {
                out.insert("enum".into(), json!(words));
            }
        }
        _ => {}
    }
    Value::Object(out)
}

pub async fn call_tool(seams: &Seams, access: &Access, handshake: bool, tool: &Tool, input: &Value) -> Result<String, String> {
    let (first, then) = if handshake { (Era::Legacy, Era::Modern) } else { (Era::Modern, Era::Legacy) };
    within(CALL_WAIT, UNKNOWN, async {
        match called(seams, access, first, tool, input).await {
            Err(Problem::OtherEra) => called(seams, access, then, tool, input).await,
            answer => answer,
        }
    })
    .await
    .map_err(|why| if why == NO_ANSWER { "The server didn't answer.".to_owned() } else { why })
}

async fn called(seams: &Seams, access: &Access, era: Era, tool: &Tool, input: &Value) -> Result<String, Problem> {
    let mut session = Session::new(seams, access, era);
    session.open().await?;
    let mirrored = tool.mirrored.iter().filter(|_| era == Era::Modern).filter_map(|(path, header)| {
        let value = path.iter().fold(input, |at, name| &at[name.as_str()]);
        let said = value.as_str().map(str::to_owned).or_else(|| (value.is_number() || value.is_boolean()).then(|| value.to_string()))?;
        Some((format!("mcp-param-{}", header.to_ascii_lowercase()), header_value(&said)))
    });
    let answer = session.ask("tools/call", json!({ "name": tool.name, "arguments": input }), mirrored.collect()).await?;
    if answer["resultType"] == "input_required" {
        return Err("The tool asks a person for more, which an agent can't give.".into());
    }
    let parts = answer["content"].as_array().into_iter().flatten().filter_map(|part| part["text"].as_str().or_else(|| part["resource"]["text"].as_str()).or_else(|| part["uri"].as_str()));
    let text = parts.collect::<Vec<_>>().join("\n");
    let text = if text.is_empty() && !answer["structuredContent"].is_null() { answer["structuredContent"].to_string() } else { text };
    let unread = text.is_empty() && answer["content"].as_array().is_some_and(|parts| parts.iter().any(|part| part["type"] != "text"));
    let text = if unread { "The tool sent only a picture or a file, which can't be read here.".to_owned() } else { slice(&session.unsaid(&text), 0, Some(MOST_TEXT)) };
    Ok(if answer["isError"] == true { format!("The tool failed: {text}") } else { text })
}
