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

fn fix() -> Schema {
    z::object([("label", z::string().min(1)), ("tool", z::string().nullable()), ("input", z::unknown()), ("url", z::string().nullable())])
}

pub fn attention_data() -> Schema {
    let actions: Vec<&str> = ROLE_ACTIONS.iter().map(|a| a.as_str()).collect();
    z::object([
        ("key", z::string().min(1)),
        ("kind", z::string().min(1).optional()),
        ("title", z::string().min(1)),
        ("detail", z::string().optional()),
        ("about", z::object([("kind", z::string().min(1)), ("id", z::string().min(1))]).nullable().optional()),
        ("fix", fix().optional()),
        ("deadline", z::bounded_offset_instant().nullable().optional()),
        ("right", z::object([("module", z::string().min(1)), ("action", z::enumeration(&actions))]).optional()),
        ("forAccount", z::boolean().optional()),
        ("othersSee", z::string().min(1).optional()),
        ("accountSees", z::string().min(1).optional()),
        ("period", z::enumeration(&["day", "month"]).optional()),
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
        if !matches!(resolved, Value::String(s) if !s.is_empty()) {
            return Some("attentionResolved must be the key of the item it takes away".into());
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

static BEARER_PAGES: LazyLock<Vec<(usize, Vec<usize>)>> = LazyLock::new(|| {
    let part = Regex::new(r"^\$(\w*[tT]oken|checkoutId)$").expect("a fixed pattern");
    APP_ROUTES
        .iter()
        .enumerate()
        .filter_map(|(n, route)| {
            let at: Vec<usize> = route.split('/').enumerate().filter(|(_, p)| part.is_match(p)).map(|(i, _)| i).collect();
            (!at.is_empty()).then_some((n, at))
        })
        .collect()
});

fn hidden(value: &str) -> String {
    let mut kept = String::new();
    let mut units = 0;
    for c in value.chars() {
        units += c.len_utf16();
        if units > 4 {
            break;
        }
        kept.push(c);
    }
    format!("{kept}\u{2022}\u{2022}\u{2022}\u{2022}")
}

const JS_SPACE: &str = r"\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}";

static LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r#"https?://[^{JS_SPACE}"'<>]+"#)).expect("a fixed pattern"));
static LINK_PARTS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(https?://[^/?#]+)([^?#]*)(\?[^#]*)?(#[^\n\r\x{2028}\x{2029}]*)?$").expect("a fixed pattern"));
static ASKED_SECRET: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"((?i-u:[?&](?:amp;)?(?:token|secret)=))([^&#]*)").expect("a fixed pattern"));

pub fn mask_app_links(text: &str) -> String {
    LINK.replace_all(text, |found: &regex::Captures| {
        let link = &found[0];
        let Some(m) = LINK_PARTS.captures(link) else { return link.to_owned() };
        let part = |i: usize| m.get(i).map_or("", |p| p.as_str());
        let (origin, path, query, hash) = (part(1), part(2), part(3), part(4));
        let bearer = BEARER_PAGES.iter().find(|(n, _)| PAGES[*n].is_match(path));
        let masked = match bearer {
            Some((_, at)) => path.split('/').enumerate().map(|(i, p)| if at.contains(&i) && !p.is_empty() { hidden(p) } else { p.to_owned() }).collect::<Vec<_>>().join("/"),
            None => path.to_owned(),
        };
        let asked = if is_app_page(path) { ASKED_SECRET.replace_all(query, |c: &regex::Captures| format!("{}{}", &c[1], hidden(&c[2]))).into_owned() } else { query.to_owned() };
        format!("{origin}{masked}{asked}{hash}")
    })
    .into_owned()
}

pub fn wallet_top_up_page(sub_account_id: Option<&str>) -> String {
    fix_page(sub_account_id, "wallet?topUp=1")
}

pub fn cap_attention_key(sub_account_id: &str) -> String {
    format!("wallet-cap:{sub_account_id}")
}
