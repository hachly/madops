// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::shared::js::to_lower;
use serde_json::{Map, Value, json};

fn dashed(text: &str) -> String {
    let mut out = String::new();
    let mut gap = false;
    for c in text.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            if gap {
                out.push('-');
                gap = false;
            }
            out.push(c);
        } else {
            gap = true;
        }
    }
    if gap {
        out.push('-');
    }
    out
}

pub fn server_key(brand_name: &str, host: &str) -> String {
    let key = dashed(&to_lower(brand_name));
    let key = key.trim_matches('-');
    if key.is_empty() {
        let first = host.split('.').next().unwrap_or("crm");
        let kept: String = to_lower(first).chars().filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-').collect();
        return if kept.is_empty() { "crm".to_owned() } else { kept };
    }
    key.chars().take(40).collect()
}

fn app(id: &str, name: &str, command: Option<String>, config: Option<(&str, String)>, steps: Vec<String>) -> Value {
    let mut out = Map::new();
    out.insert("id".into(), json!(id));
    out.insert("name".into(), json!(name));
    if let Some(command) = command {
        out.insert("command".into(), json!(command));
    }
    if let Some((file, text)) = config {
        out.insert("config".into(), json!({ "file": file, "text": text }));
    }
    out.insert("steps".into(), json!(steps));
    Value::Object(out)
}

pub fn connect_steps(brand_name: &str, host: &str) -> Map<String, Value> {
    let address = format!("https://{host}/mcp");
    let lean_address = format!("{address}?tools=lean");
    let key = server_key(brand_name, host);
    let name = if brand_name.is_empty() { host } else { brand_name };
    let sign_in = format!(
        "Sign in to {name} when asked, then choose which Sub-accounts the app may work in and whether it may change things or only read and draft. You can end the connection at any time."
    );
    let mut servers = Map::new();
    servers.insert(key.clone(), json!({ "url": address }));
    let cursor = serde_json::to_string_pretty(&json!({ "mcpServers": Value::Object(servers) })).unwrap_or_default();
    let apps = vec![
        app(
            "claude",
            "Claude (web, desktop and mobile)",
            None,
            None,
            vec![
                "In Claude, open Customize, then Connectors.".to_owned(),
                "Choose Add, then Add custom connector.".to_owned(),
                format!("Name it {name}, paste {address} as the URL, and choose Add."),
                format!("Choose Connect. {sign_in}"),
                "On a Team or Enterprise plan, an Owner adds it once in Organization settings, Connectors, and each person connects it.".to_owned(),
            ],
        ),
        app(
            "claude-code",
            "Claude Code",
            Some(format!("claude mcp add --transport http {key} {address}")),
            None,
            vec!["Run the command below in a terminal.".to_owned(), format!("In Claude Code, type /mcp, choose {key} and sign in. {sign_in}")],
        ),
        app(
            "chatgpt",
            "ChatGPT",
            None,
            None,
            vec![
                "On chatgpt.com, open Plugins and choose +, then Add custom MCP server. If it is not there, turn on Developer mode in Settings, Apps, Advanced settings.".to_owned(),
                format!("Name it {name}, paste {address} as the Server URL and choose OAuth for Authentication."),
                "Confirm, choose Create as a plugin, then install it.".to_owned(),
                sign_in.clone(),
                format!("In a chat, type @{name} to use it."),
            ],
        ),
        app(
            "cursor",
            "Cursor",
            None,
            Some(("~/.cursor/mcp.json", cursor)),
            vec![
                "Add the text below to ~/.cursor/mcp.json (for every project) or .cursor/mcp.json (for one).".to_owned(),
                format!("When Cursor connects, it opens the sign-in in your browser. {sign_in}"),
                "If it does not connect, the Output panel's MCP Logs say why.".to_owned(),
            ],
        ),
        app(
            "vscode",
            "VS Code (GitHub Copilot)",
            None,
            None,
            vec![
                format!("Open the Command Palette and run MCP: Add Server. Choose HTTP (HTTP or Server-Sent Events), paste {address}, and give it the ID {key}."),
                format!("Accept the sign-in request VS Code shows. {sign_in}"),
            ],
        ),
        app(
            "codex",
            "Codex (CLI and IDE extension)",
            Some(format!("codex mcp add {key} --url {address}")),
            Some(("~/.codex/config.toml", format!("[mcp_servers.{key}]\nurl = \"{address}\""))),
            vec!["Run the command below, or add the text below to ~/.codex/config.toml.".to_owned(), format!("Run codex mcp login {key}. {sign_in}")],
        ),
        app(
            "gemini-cli",
            "Gemini CLI",
            Some(format!("gemini mcp add --transport http {key} {address}")),
            None,
            vec!["Run the command below in a terminal.".to_owned(), format!("In Gemini CLI, type /mcp auth {key}. {sign_in}")],
        ),
    ];
    let mut out = Map::new();
    out.insert("address".into(), json!(address));
    out.insert("leanAddress".into(), json!(lean_address));
    out.insert("key".into(), json!(key));
    out.insert("signIn".into(), json!(sign_in));
    out.insert("apps".into(), Value::Array(apps));
    out
}
