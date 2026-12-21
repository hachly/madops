// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base_shared::js::{to_lower, trim};
use url::Url;

struct Group {
    agents: Vec<String>,
    rules: Vec<(String, bool)>,
}

pub struct Robots {
    base: Option<Url>,
    groups: Vec<Group>,
}

fn agent(text: &str) -> String {
    to_lower(trim(text.split('/').next().unwrap_or_default()))
}

fn upper_escapes(text: &str) -> String {
    let mut bytes = text.as_bytes().to_vec();
    for i in 2..bytes.len() {
        if bytes[i - 2] == b'%' && bytes[i - 1].is_ascii_hexdigit() && bytes[i].is_ascii_hexdigit() {
            bytes[i - 1].make_ascii_uppercase();
            bytes[i].make_ascii_uppercase();
        }
    }
    String::from_utf8(bytes).expect("only ASCII changed")
}

fn encode(text: &str) -> String {
    let mut pattern = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b";,/?:@&=+$-_.!~*'()#%".contains(&b) {
            pattern.push(b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(pattern, "%{b:02X}");
        }
    }
    upper_escapes(&pattern)
}

fn matches(path: &str, pattern: &str) -> bool {
    let exact = pattern.ends_with('$');
    let pattern = pattern.strip_suffix('$').unwrap_or(pattern);
    let Some((start, rest)) = pattern.split_once('*') else {
        return if exact { path == pattern } else { path.starts_with(pattern) };
    };
    let Some(mut path) = path.strip_prefix(start) else { return false };
    let mut parts = rest.split('*');
    if exact {
        let Some(middle) = path.strip_suffix(parts.next_back().unwrap_or_default()) else { return false };
        path = middle;
    }
    for part in parts.filter(|p| !p.is_empty()) {
        let Some((_, tail)) = path.split_once(part) else { return false };
        path = tail;
    }
    true
}

impl Robots {
    pub fn new(url: &str, contents: &str) -> Self {
        let mut groups: Vec<Group> = Vec::new();
        let mut agents = Vec::new();
        let mut new_group = true;
        let mut active = None;
        for line in contents.split(['\n', '\r']) {
            let Some((key, value)) = line.split('#').next().unwrap_or_default().split_once(':') else { continue };
            let key = trim(key).to_ascii_lowercase();
            let value = trim(value);
            if key.is_empty() {
                continue;
            }
            if key == "user-agent" {
                if new_group {
                    agents.clear();
                    active = None;
                }
                if !value.is_empty() {
                    agents.push(agent(value));
                }
                new_group = false;
                continue;
            }
            new_group = true;
            if !matches!(key.as_str(), "allow" | "disallow" | "crawl-delay") {
                continue;
            }
            if !agents.is_empty() {
                active = Some(groups.len());
                groups.push(Group { agents: std::mem::take(&mut agents), rules: Vec::new() });
            }
            if let Some(index) = active && !value.is_empty() && key != "crawl-delay" {
                groups[index].rules.push((encode(value), key == "allow"));
            }
        }
        Self { base: Url::parse(url).ok(), groups }
    }

    pub fn is_allowed(&self, url: &str, user_agent: &str) -> Option<bool> {
        let url = Url::parse(url).ok()?;
        let base = self.base.as_ref()?;
        if url.scheme() != base.scheme() || url.host_str() != base.host_str() || url.port() != base.port() {
            return None;
        }
        let mut path = url.path().to_owned();
        if let Some(query) = url.query().filter(|q| !q.is_empty()) {
            path.push('?');
            path.push_str(query);
        }
        let path = upper_escapes(&path);
        let name = agent(user_agent);
        let name = if self.groups.iter().any(|g| g.agents.contains(&name)) { &name } else { "*" };
        let rule = self.groups.iter().filter(|g| g.agents.iter().any(|a| a == name))
            .flat_map(|g| &g.rules)
            .filter(|(pattern, _)| matches(&path, pattern))
            .max_by_key(|(pattern, allow)| (pattern.len(), *allow));
        Some(rule.is_none_or(|(_, allow)| *allow))
    }
}
