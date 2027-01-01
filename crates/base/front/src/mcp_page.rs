// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base_core::error::ErrorCode;
use madops_base_core::tenant::PrincipalKind;
use madops_base_core::tool::{ActionClass, Surface, Tool};
use madops_base_identity::zitadel::front_door::{ACCESS_SECONDS, REFRESH_DAYS};
use madops_base_kit::OPERATION_TTL_MS;
use madops_base_runtime::Registry;
use madops_base_runtime::hidden::offered_to;
use serde_json::Value;

use crate::code_mode::{CALLS, CODE_CHARS, EXECUTE_MS, RUNS_PER_ACCOUNT, RUNS_PER_CALLER, RUNS_WAITING, SEARCH_MS, code_mode_tools, core_calls};
use crate::mcp_shape::{RESULT_CHARS, approval_of};
use madops_base_core::json::text_of as text;

const ERRORS: [ErrorCode; 11] = [
    ErrorCode::InvalidInput,
    ErrorCode::Unauthenticated,
    ErrorCode::Forbidden,
    ErrorCode::ApprovalRequired,
    ErrorCode::ClosedToSurface,
    ErrorCode::NotFound,
    ErrorCode::UnknownTool,
    ErrorCode::OperationConflict,
    ErrorCode::OperationInProgress,
    ErrorCode::QuotaExceeded,
    ErrorCode::Internal,
];

fn meaning(code: ErrorCode) -> &'static str {
    match code {
        ErrorCode::InvalidInput => "The code or an input is wrong, or the script passed a limit. Fix what the message names and run it again.",
        ErrorCode::Unauthenticated => "The sign-in is missing or has ended. The server answers HTTP 401 with a WWW-Authenticate header: refresh the token or sign in again.",
        ErrorCode::Forbidden => "The signed-in person, or the access they gave this connection, doesn't allow it.",
        ErrorCode::ApprovalRequired => "A person must approve this change first. The script stopped before it.",
        ErrorCode::ClosedToSurface => "This action is not open to assistants.",
        ErrorCode::NotFound => "There is no such item, or this connection may not see it.",
        ErrorCode::UnknownTool => "There is no action by that name. Find it with search.",
        ErrorCode::OperationConflict => "The operation_id was already used for a different change. Send a new one.",
        ErrorCode::OperationInProgress => "The same change is still running. Wait, then send it again with the same operation_id.",
        ErrorCode::QuotaExceeded => "Too many calls or runs. Wait as long as the message says, then try again.",
        ErrorCode::Internal => "Something failed on the server. Try again shortly.",
    }
}

fn inputs(definition: &Value) -> String {
    let schema = &definition["inputSchema"];
    let required = |name: &str| schema["required"].as_array().is_some_and(|names| names.iter().any(|n| n == name));
    let mut rows = vec!["| Input | Type | Required | What it is |".to_owned(), "|---|---|---|---|".to_owned()];
    for (name, field) in schema["properties"].as_object().into_iter().flatten() {
        rows.push(format!("| `{name}` | {} | {} | {} |", text(field, "type"), if required(name) { "yes" } else { "no" }, text(field, "description")));
    }
    rows.join("\n")
}

fn listed<'a>(tools: impl Iterator<Item = &'a Arc<Tool>>) -> String {
    let mut rows: Vec<String> = tools.map(|tool| format!("- {} (`{}`)", tool.title, tool.name)).collect();
    rows.sort();
    rows.join("\n")
}

pub fn mcp_page(registry: &Registry, host: &str) -> String {
    let offered: Vec<Arc<Tool>> = registry.tools().iter().filter(|tool| offered_to(tool, PrincipalKind::ConnectedAssistant, Surface::Mcp)).cloned().collect();
    let writes = offered.iter().filter(|tool| tool.changes()).count();
    let always = || offered.iter().filter(|tool| approval_of(tool).when == "always");
    let sometimes = offered.iter().filter(|tool| approval_of(tool).when == "sometimes").count();
    let lasting = || offered.iter().filter(|tool| tool.action_class == ActionClass::Irreversible && approval_of(tool).when != "always");
    let definitions = code_mode_tools(&core_calls(offered.iter()));
    let product = madops_base_shared::product_name(None);
    let mut page = vec![
        format!("# {product} MCP server"),
        format!("Address: `https://{host}/mcp` (Streamable HTTP, JSON answers)."),
        format!(
            "The person signs in with OAuth: authorization code with PKCE (S256), and client registration at `https://{host}/oauth/mcp/register`. They type their workspace's sign-in address, sign in there and choose what the connection may reach. An access token lasts {} minutes and a refresh token {REFRESH_DAYS} days; each refresh gives a new pair.",
            ACCESS_SECONDS / 60
        ),
        format!(
            "The server has two tools, `search` and `execute`. Through them an assistant reaches up to {} actions ({} read, {writes} write), and only those the signed-in person's Role and the connection's access allow.",
            offered.len(),
            offered.len() - writes
        ),
    ];
    for definition in definitions.as_array().into_iter().flatten() {
        let name = text(definition, "name");
        let hints = &definition["annotations"];
        let reads = hints["readOnlyHint"] == true;
        page.push(format!("## `{name}`: {}", text(definition, "title")));
        page.push(if reads { "Kind: **read**. It changes nothing.".to_owned() } else { "Kind: **sensitive write**. One script can read, change, send, delete or charge, so treat every run as a write.".to_owned() });
        page.push(format!("Hints: `readOnlyHint` {}, `destructiveHint` {}, `idempotentHint` {}, `openWorldHint` {}.", hints["readOnlyHint"], hints["destructiveHint"], hints["idempotentHint"], hints["openWorldHint"]));
        page.push("### Inputs".to_owned());
        page.push(inputs(definition));
        page.push("### Output".to_owned());
        page.push(if reads {
            "`structuredContent.result` is what your function returned; `searched` is how many actions it looked through. `content` holds the same as text.".to_owned()
        } else {
            "`structuredContent.result` is what your function returned; `calls` lists each action that ran, whether it was a write, and whether it was answered from an earlier run; `operation_id` is the run's id. `content` holds the same as text. A run that failed or stopped sets `isError` and gives `error`, `ran` (what went through) and `not_run`; one that waits for a person also gives `resume`, to send back unchanged.".to_owned()
        });
        page.push("### Description the assistant reads".to_owned());
        page.push(format!("````text\n{}\n````", text(definition, "description")));
    }
    page.extend([
        "## Sensitive actions".to_owned(),
        format!(
            "Before these, `execute` stops and a person approves in {product}. An approval counts only for the change it was asked for. A stopped run can go on for {} hours: send the same code and its `resume` fields. The changes made before the stop are then not made again.",
            OPERATION_TTL_MS / 3_600_000
        ),
        listed(always()),
        format!("{sometimes} more actions wait for a person in some cases, such as sending to many people on a connection that asks first, or passing the spending cap. `search` gives each one's cases in `approvalWhen`."),
        "These cannot be undone, but don't always wait for a person:".to_owned(),
        listed(lasting()),
        "## Errors".to_owned(),
        "A tool that fails answers with `isError: true` and `structuredContent.error`, which has a `code` and a `message`. Inside a script, a failed action throws an `Error` with the same `code`.".to_owned(),
        format!("| Code | What it means |\n|---|---|\n{}\n| `script_failed` | The script threw an error of its own. Fix the code and run it again. |", ERRORS.map(|code| format!("| `{}` | {} |", code.as_str(), meaning(code))).join("\n")),
        "## Limits".to_owned(),
        [
            format!("- `search` runs for up to {} seconds, `execute` for up to {} seconds and {CALLS} actions.", SEARCH_MS / 1000, EXECUTE_MS / 1000),
            format!("- Code is at most {CODE_CHARS} characters. An answer is cut at about {RESULT_CHARS} characters and says so."),
            format!("- On each server, a connection has {RUNS_PER_CALLER} runs at once and an Account {RUNS_PER_ACCOUNT}. Up to {RUNS_WAITING} more of a connection's runs wait; past that the answer is `quota_exceeded`."),
            "- Some actions have limits of their own and also answer `quota_exceeded`.".to_owned(),
        ]
        .join("\n"),
    ]);
    page.join("\n\n")
}
