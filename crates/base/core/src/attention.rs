// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use crate::error::Error;
use crate::tool::{ActionClass, ROLE_ACTIONS};
use madops_base_schema::{self as z, Issue, Schema};
use regex::Regex;
use serde_json::Value;

use crate::app_routes::APP_ROUTES;

pub const ATTENTION_RAISED: &str = "needs-attention.raised";
pub const AD_AUDIENCE_LEFT: &str = "marketing.ad-audience.left";
pub const AD_AUDIENCE_EMPTIED: &str = "marketing.ad-audience.emptied";

fn fix() -> Schema {
    z::object([("label", z::string().min(1)), ("tool", z::string().nullable()), ("input", z::unknown()), ("url", z::string().nullable())])
}

pub fn attention_data() -> Schema {
    let actions: Vec<&str> = ROLE_ACTIONS.iter().map(|a| a.as_str()).collect();
    z::object([
        ("key", z::string().min(1)),
        ("kind", z::string().min(1).optional()),
        ("title", z::string().min(1)),
        ("many", z::string().min(1).optional()),
        ("detail", z::string().optional()),
        ("about", z::object([("kind", z::string().min(1)), ("id", z::string().min(1))]).nullable().optional()),
        ("fix", fix().optional()),
        ("deadline", z::bounded_offset_instant().nullable().optional()),
        ("right", z::object([("module", z::string().min(1)), ("action", z::enumeration(&actions))]).optional()),
        ("forAccount", z::boolean().optional()),
        ("othersSee", z::string().min(1).optional()),
        ("accountSees", z::string().min(1).optional()),
        ("period", z::enumeration(&["day", "month"]).optional()),
        ("news", z::boolean().optional()),
        ("told", z::boolean().optional()),
    ])
}

fn issues_of(issues: &[Issue], at: &str) -> String {
    issues
        .iter()
        .map(|issue| {
            let mut parts: Vec<String> = vec![at.to_owned()];
            parts.extend(issue.path.iter().map(ToString::to_string));
            let path: Vec<String> = parts.into_iter().filter(|p| !p.is_empty()).collect();
            format!("{}: {}", path.join("."), issue.message)
        })
        .collect::<Vec<_>>()
        .join("; ")
}

#[derive(Clone)]
pub struct FixTool {
    pub action_class: ActionClass,
    pub input: Schema,
}

pub fn fix_problem(fix: &Value, tool_of: &dyn Fn(&str) -> Option<FixTool>) -> Option<String> {
    if !(fix.is_object() || fix.is_array()) {
        return None;
    }
    let url = fix.get("url");
    if let Some(Value::String(url)) = url {
        if url.starts_with('/') && !is_app_page(url) {
            return Some(format!("fix.url {url} is no page of the web app (fixPage builds one)"));
        }
    }
    let Some(Value::String(tool)) = fix.get("tool") else { return None };
    let Some(found) = tool_of(tool) else { return Some(format!("fix.tool names {tool}, which is no tool")) };
    if found.action_class == ActionClass::Read {
        return Some(format!("fix.tool names {tool}, a read whose answer the button would throw away: open its page instead (fix.url)"));
    }
    if matches!(url, Some(Value::String(_))) {
        return None;
    }
    match found.input.parse_opt(fix.get("input")) {
        Ok(_) => None,
        Err(issues) => Some(format!("fix.input is not valid for {tool} ({}): a fix the person must complete opens its page or dialog instead (fix.url)", issues_of(&issues, "input"))),
    }
}

pub fn attention_problem(type_: &str, data: &Value, tool_of: Option<&dyn Fn(&str) -> Option<FixTool>>) -> Option<String> {
    if !(data.is_object() || data.is_array()) {
        return None;
    }
    if let Some(resolved) = data.get("attentionResolved") {
        let key = |v: &Value| v.as_str().is_some_and(|s| !s.is_empty());
        if !key(resolved) && !resolved.as_array().is_some_and(|keys| !keys.is_empty() && keys.iter().all(key)) {
            return Some("attentionResolved must be the key of the item it takes away, or a list of keys".into());
        }
    }
    let fix_of = |item: &Value| tool_of.and_then(|tool_of| fix_problem(item.get("fix").unwrap_or(&Value::Null), tool_of));
    if type_ == ATTENTION_RAISED {
        let shape = attention_data().omit(&["key"]).extend([("fix", fix().nullable().optional())]);
        return match shape.parse(data) {
            Ok(_) => fix_of(data),
            Err(issues) => Some(issues_of(&issues, "")),
        };
    }
    let attention = data.get("attention")?;
    match attention_data().parse(attention) {
        Ok(_) => fix_of(attention),
        Err(issues) => Some(issues_of(&issues, "attention")),
    }
}

pub fn fix_page(sub_account_id: Option<&str>, path: &str) -> String {
    match sub_account_id {
        None => format!("/agency/{path}"),
        Some(id) => format!("/s/{id}/{path}"),
    }
}

fn page_pattern(route: &str) -> String {
    let mut escaped = String::with_capacity(route.len() * 2);
    for c in route.chars() {
        if ".+*?^{}()|[]\\".contains(c) {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    let param = Regex::new(r"\$[A-Za-z]+").expect("a fixed pattern");
    format!("^{}/?$", param.replace_all(&escaped, "[^/]+"))
}

static PAGES: LazyLock<Vec<Regex>> = LazyLock::new(|| APP_ROUTES.iter().map(|route| Regex::new(&page_pattern(route)).expect("an app route reads as a pattern")).collect());

pub fn is_app_page(address: &str) -> bool {
    let path = address.split(['?', '#']).next().unwrap_or_default();
    PAGES.iter().any(|page| page.is_match(path))
}

pub fn app_link(host: &str, path: &str) -> Result<String, Error> {
    if !is_app_page(path) && std::env::var("NODE_ENV").ok().as_deref() != Some("production") {
        return Err(Error::other(format!("{path} is no page of the web app: build it with fixPage")));
    }
    Ok(if host.contains("://") { format!("{host}{path}") } else { format!("https://{host}{path}") })
}

pub fn wallet_page(sub_account_id: Option<&str>) -> String {
    fix_page(sub_account_id, if sub_account_id.is_some() { "wallet?clientWallet=true" } else { "wallet" })
}

pub fn wallet_top_up_page(sub_account_id: Option<&str>) -> String {
    let page = wallet_page(sub_account_id);
    format!("{page}{}topUp=1", if sub_account_id.is_some() { '&' } else { '?' })
}

pub fn cap_attention_key(sub_account_id: &str) -> String {
    format!("wallet-cap:{sub_account_id}")
}
