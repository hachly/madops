// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::Arc;

use madops_base::context::{BusinessEventInput, Ctx, NestedCallOptions};
use madops_base::db::Param;
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::kit::cli::cli_manifest;
use madops_base::kit::{hidden_from, internal_tool, search_tools, unknown_tool};
use madops_base::record::{db_of, one};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Calls, Permission, RoleAction, Tool, handler, may_call};
use madops_base::z;
use serde_json::{Map, Value, json};

use super::brand_of;
use super::openapi::{Asked, Edition, document};
use crate::auth::connect_steps::connect_steps;
use crate::keys::API_VERSION;
use crate::util::{defaults, platform_of, platform_tool, request_host};

const VIEW: Permission = Permission { module: "contacts", action: RoleAction::View };

fn findable(ctx: &Ctx) -> Result<Vec<Arc<Tool>>, Error> {
    let kind = ctx.tenant.principal.kind;
    Ok(platform_of(ctx)?.catalogue().into_iter().filter(|tool| !hidden_from(tool, kind)).collect())
}

async fn callable_of(ctx: &Ctx) -> Result<Vec<Arc<Tool>>, Error> {
    let tools: Vec<Arc<Tool>> = findable(ctx)?.into_iter().filter(|tool| !internal_tool(tool)).collect();
    let names: Vec<String> = tools.iter().map(|tool| tool.name.to_owned()).collect();
    let may: HashSet<String> = ctx.services.callable(&names).await?.into_iter().collect();
    Ok(tools.into_iter().filter(|tool| may.contains(tool.name)).collect())
}

fn closest(name: &str, tools: &[Arc<Tool>]) -> Vec<String> {
    let mut query = z::EditDistance::new(name);
    let mut best: Vec<(usize, &str)> = Vec::with_capacity(4);
    for tool in tools {
        if best.len() == 3 && query.lower_bound(tool.name) >= best[2].0 {
            continue;
        }
        let distance = query.distance(tool.name);
        let at = best.partition_point(|(d, _)| *d <= distance);
        if at < 3 {
            best.insert(at, (distance, tool.name));
            best.truncate(3);
        }
    }
    best.into_iter().map(|(_, name)| name.to_owned()).collect()
}

async fn named_tool(name: &str, ctx: &Ctx) -> Result<Arc<Tool>, Error> {
    if let Some(tool) = findable(ctx)?.into_iter().find(|t| t.name == name) {
        return Ok(tool);
    }
    let callable = callable_of(ctx).await?;
    Err(unknown_tool(name, &closest(name, &callable)).into())
}

async fn docs(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let brand = brand_of(&ctx).await?.map(|b| b.name).unwrap_or_default();
    let tools = callable_of(&ctx).await?;
    let host = request_host(&ctx).await?.unwrap_or_default();
    let version = input.get("version").and_then(Value::as_str).unwrap_or(API_VERSION).to_owned();
    tokio::task::spawn_blocking(move || {
        let openapi = document(&Asked { tools: &tools, brand: &brand, host: &host, version: &version, edition: Edition::V31, approvals: true });
        json!({ "brandName": brand, "host": host, "version": version, "openapi": openapi })
    })
    .await
    .map_err(|error| Error::other(error.to_string()))
}

async fn connect_get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let name = match &ctx.tenant.brand_id {
        None => brand_of(&ctx).await?.map(|b| b.name),
        Some(brand) => one(db_of(&ctx)?, "SELECT id, name FROM brands WHERE id = $1", &[Param::from(brand.as_str())]).await?.map(|r| r.string("name")),
    };
    let brand_name = name.unwrap_or_default();
    let host = request_host(&ctx).await?.unwrap_or_default();
    let mut out = Map::new();
    out.insert("brandName".into(), Value::String(brand_name.clone()));
    for (key, value) in connect_steps(&brand_name, &host) {
        out.insert(key, value);
    }
    Ok(Value::Object(out))
}

fn manifest_for(ctx: &Ctx) -> Result<Value, Error> {
    let kind = ctx.tenant.principal.kind;
    let tools = findable(ctx)?;
    cli_manifest(tools.iter().filter(|tool| may_call(tool, kind, false)).map(|tool| &**tool))
}

async fn cli_get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let may: HashSet<_> = callable_of(&ctx).await?.iter().map(|tool| tool.name).collect();
    let manifest = manifest_for(&ctx)?;
    let commands: Vec<Value> = manifest
        .get("commands")
        .and_then(Value::as_array)
        .map(|all| all.iter().filter(|command| command.get("tool").and_then(Value::as_str).is_some_and(|tool| may.contains(tool))).cloned().collect())
        .unwrap_or_default();
    Ok(json!({ "commands": commands }))
}

async fn tools_search(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let tools = callable_of(&ctx).await?;
    let refs: Vec<&Tool> = tools.iter().map(|tool| &**tool).collect();
    let limit = input.get("limit").and_then(Value::as_f64).unwrap_or(10.0);
    let query = input.get("query").and_then(Value::as_str).unwrap_or_default();
    let found: Vec<Value> = search_tools(&refs, query, limit).into_iter().map(|tool| json!({ "name": tool.name, "title": tool.title, "description": tool.description })).collect();
    Ok(json!({ "tools": found }))
}

fn json_schema(schema: &z::Schema) -> Value {
    let mut out = Map::new();
    out.insert("$schema".into(), json!("https://json-schema.org/draft/2020-12/schema"));
    if let Value::Object(made) = schema.json_schema_io(z::Io::Output) {
        for (key, value) in made {
            out.insert(key, value);
        }
    }
    Value::Object(out)
}

async fn tools_describe(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let tool = named_tool(input.get("name").and_then(Value::as_str).unwrap_or_default(), &ctx).await?;
    Ok(json!({ "name": tool.name, "description": tool.description, "input": json_schema(&tool.input), "output": json_schema(&tool.output) }))
}

async fn tools_call(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let tool = named_tool(input.get("name").and_then(Value::as_str).unwrap_or_default(), &ctx).await?;
    let given = match input.get("input") {
        None | Some(Value::Null) => json!({}),
        Some(given) => given.clone(),
    };
    let data = ctx.tools().call_with(tool.name, given, NestedCallOptions { as_own_action: true, ..NestedCallOptions::default() }).await?.into_result()?;
    if tool.action_class == ActionClass::Read {
        let mut event = Map::new();
        event.insert("tool".into(), Value::String(tool.name.to_owned()));
        ctx.activity.event(BusinessEventInput::new("tools.called", event));
    }
    Ok(json!({ "result": data }))
}

async fn tools_call_replay(saved: Value, ctx: Ctx, input: Value) -> Result<Value, Error> {
    let tool = named_tool(input.get("name").and_then(Value::as_str).unwrap_or_default(), &ctx).await?;
    if !tool.caller_own && ctx.services.callable(&[tool.name.to_owned()]).await?.is_empty() {
        return Err(ToolError::new(ErrorCode::Forbidden, format!("You may no longer call {}.", tool.name)).into());
    }
    Ok(saved)
}

async fn web_manifest(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let name = brand_of(&ctx).await?.map(|b| b.name).unwrap_or_default();
    let units: Vec<u16> = name.encode_utf16().take(12).collect();
    let short_name = String::from_utf16_lossy(&units);
    Ok(json!({ "name": name, "short_name": short_name, "icons": [{ "src": "/brand/icon-512.png", "sizes": "512x512", "type": "image/png" }], "display": "standalone", "start_url": "/" }))
}

fn connect_app() -> z::Schema {
    z::object([
        ("id", z::enumeration(&["claude", "claude-code", "chatgpt", "cursor", "vscode", "codex", "gemini-cli"])),
        ("name", z::string()),
        ("steps", z::array(z::string())),
        ("command", z::string().optional()),
        ("config", z::object([("file", z::string()), ("text", z::string())]).optional()),
    ])
}

fn cli_command() -> z::Schema {
    let flag = z::object([
        ("name", z::string()),
        ("property", z::string()),
        ("type", z::enumeration(&["string", "number", "integer", "boolean", "json"])),
        ("multiple", z::boolean()),
        ("required", z::boolean()),
        ("description", z::string().optional()),
        ("choices", z::array(z::string()).optional()),
    ]);
    z::object([("tool", z::string()), ("words", z::array(z::string())), ("title", z::string()), ("description", z::string()), ("changes", z::boolean()), ("flags", z::array(flag))])
}

pub fn tools() -> Vec<Tool> {
    vec![
        platform_tool(Tool {
            name: "api.docs.get",
            title: "Read the REST API docs",
            description: "The REST API's docs under your Brand: its address, and each action you may call with its path, its method, what it takes and what it answers, never ours.",
            input: z::object([("version", z::string().optional())]),
            output: z::object([("brandName", z::string()), ("host", z::string()), ("version", z::string()), ("openapi", z::record(z::string(), z::unknown()))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: VIEW,
            caller_own: true,
            examples: vec![json!({})],
            handler: handler(docs),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "grants.connect.get",
            title: "Read how to connect an AI app",
            description: "How to connect an AI app (Claude, Claude Code, ChatGPT, Cursor, VS Code, Codex, Gemini CLI) to this Brand's MCP address: the address, the lean address beside it for an app that works better with a list of tools, the name to give the connection, and each app's steps, command or settings text, in the Brand's name. Signing in there makes a Grant.",
            input: z::object([]),
            output: z::object([
                ("brandName", z::string()),
                ("address", z::string().describe("The MCP address every app's steps use: Code Mode, two tools (search and execute) that run a model's code against every action.")),
                ("leanAddress", z::string().describe("The same address offering a list of tools (the core actions and three that search and run the rest), for an app that works better with one: the same sign-in.")),
                ("key", z::string()),
                ("signIn", z::string()),
                ("apps", z::array(connect_app())),
            ]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: VIEW,
            caller_own: true,
            examples: vec![json!({})],
            handler: handler(connect_get),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "cli.manifest.get",
            title: "Read the CLI's commands",
            description: "Every command the command-line tool offers you, one per action you may call, with its flags: the CLI reads it to know its commands.",
            input: z::object([]),
            output: z::object([("commands", z::array(cli_command()))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: VIEW,
            caller_own: true,
            examples: vec![json!({})],
            handler: handler(cli_get),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "tools.search",
            title: "Find tools",
            description: "Finds the actions an assistant can take by words, best first.",
            input: z::object([("query", z::string().min(1)), ("limit", z::coerce_number().int().optional())]),
            output: z::object([("tools", z::array(z::object([("name", z::string()), ("title", z::string()), ("description", z::string())])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: VIEW,
            caller_own: true,
            examples: vec![json!({ "query": "follow a Contact" })],
            handler: handler(tools_search),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "tools.describe",
            title: "Describe a tool",
            description: "Describes one action: what it does, and the shapes of its input and output.",
            input: z::object([("name", z::string())]),
            output: z::object([("name", z::string()), ("description", z::string()), ("input", z::unknown()), ("output", z::unknown())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: VIEW,
            caller_own: true,
            examples: vec![json!({ "name": "roles.list" })],
            handler: handler(tools_describe),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "tools.call",
            title: "Call a tool by name",
            description: "Calls any action by name, as you, with every check a direct call gets; your Grant must cover it. Its effect is the called tool's.",
            input: z::object([("name", z::string()), ("input", z::unknown())]),
            output: z::object([("result", z::unknown())]).loose(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Reversible,
            permission: VIEW,
            calls: Some(Calls::Any),
            examples: vec![json!({ "name": "roles.list", "input": {} })],
            handler: handler(tools_call),
            answer_replay: Some(Arc::new(|saved, ctx, input| Box::pin(tools_call_replay(saved, ctx, input)))),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "web.manifest.get",
            title: "Read the installable web app's manifest",
            description: "The manifest that lets the web app be installed on a computer, in the Brand's name with its icon, opening in its own window.",
            input: z::object([]),
            output: z::object([
                ("name", z::string()),
                ("short_name", z::string()),
                ("icons", z::array(z::object([("src", z::string()), ("sizes", z::string()), ("type", z::string())])).min(1)),
                ("display", z::string()),
                ("start_url", z::string()),
            ]),
            tables: vec![],
            action_class: ActionClass::Read,
            principals: vec![PrincipalKind::User, PrincipalKind::Visitor, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::App],
            permission: VIEW,
            visitor: Some(super::host_visitor()),
            examples: vec![json!({})],
            handler: handler(web_manifest),
            ..defaults()
        }),
    ]
}
