// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::shared::js;
use madops_base::z::JsRegex;
use regex::Regex;

const ROBOTS_FIELDS: [&str; 9] = ["user-agent", "allow", "disallow", "sitemap", "crawl-delay", "host", "clean-param", "request-rate", "visit-time"];

pub const MAX_ROBOTS: usize = 50_000;
pub const MAX_LLMS: usize = 100_000;

static COMMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"#[^\n\r\x{2028}\x{2029}]*$").expect("comment"));
static RULE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([A-Za-z-]+)\s*:\s*([^\n\r\x{2028}\x{2029}]*)$").expect("rule"));
static PATH_START: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[/*$]").expect("path start"));
static SITEMAP: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::with_flags(r"^https?:\/\/\S+$", "i"));
static SECONDS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d+(\.\d+)?$").expect("seconds"));

fn shown(raw: &str) -> String {
    let trimmed = js::trim(raw);
    if js::len16(trimmed) > 80 { format!("{}...", js::slice(trimmed, 0, Some(77))) } else { trimmed.to_owned() }
}

fn lines(text: &str) -> Vec<&str> {
    text.split('\n').map(|line| line.strip_suffix('\r').unwrap_or(line)).collect()
}

pub fn robots_problems(text: &str) -> Vec<String> {
    let mut problems = Vec::new();
    for (i, raw) in lines(text).into_iter().enumerate() {
        let stripped = COMMENT.replace(raw, "");
        let line = js::trim(&stripped);
        if line.is_empty() {
            continue;
        }
        let shown = shown(raw);
        let found = RULE.captures(line);
        let field = found.as_ref().map(|f| f[1].to_lowercase()).unwrap_or_default();
        let value = found.as_ref().map(|f| js::trim(&f[2]).to_owned()).unwrap_or_default();
        let Some(found) = found.filter(|_| ROBOTS_FIELDS.contains(&field.as_str())) else {
            problems.push(format!("Line {}, \"{shown}\", is not a robots rule: write a field (User-agent, Allow, Disallow, Sitemap or Crawl-delay), a colon and its value, or a comment starting with #.", i + 1));
            continue;
        };
        if (field == "allow" || field == "disallow") && !value.is_empty() && !PATH_START.is_match(&value) {
            problems.push(format!("Line {}, \"{shown}\": {} takes an address on the site starting with /, such as /private.", i + 1, &found[1]));
        }
        if field == "user-agent" && value.is_empty() {
            problems.push(format!("Line {}, \"{shown}\": User-agent names a crawler, or * for every crawler.", i + 1));
        }
        if field == "sitemap" && !SITEMAP.test(&value) {
            problems.push(format!("Line {}, \"{shown}\": Sitemap takes a full address, such as https://www.example.com/sitemap.xml.", i + 1));
        }
        if field == "crawl-delay" && !SECONDS.is_match(&value) {
            problems.push(format!("Line {}, \"{shown}\": Crawl-delay takes a number of seconds.", i + 1));
        }
    }
    problems
}

pub fn default_robots(sitemap_url: Option<&str>) -> String {
    format!("User-agent: *\nAllow: /\n{}", sitemap_url.map(|url| format!("\nSitemap: {url}\n")).unwrap_or_default())
}

pub const AI_CRAWLERS: [&str; 18] = [
    "GPTBot",
    "OAI-SearchBot",
    "ChatGPT-User",
    "ClaudeBot",
    "Claude-SearchBot",
    "Claude-User",
    "anthropic-ai",
    "Google-Extended",
    "Applebot-Extended",
    "PerplexityBot",
    "Perplexity-User",
    "CCBot",
    "Bytespider",
    "meta-externalagent",
    "Amazonbot",
    "cohere-ai",
    "DuckAssistBot",
    "MistralAI-User",
];

pub fn served_robots(written: Option<&str>, sitemap_url: Option<&str>, ai_crawlers: Option<&str>) -> String {
    let rules = written.map(str::to_owned).unwrap_or_else(|| default_robots(sitemap_url));
    if ai_crawlers != Some("block") {
        return rules;
    }
    let trimmed = js::trim_end(&rules);
    let agents: Vec<String> = AI_CRAWLERS.iter().map(|name| format!("User-agent: {name}")).collect();
    format!("{trimmed}\n\n# AI crawlers turned away by the site's AI crawler setting\n{}\nDisallow: /\n", agents.join("\n"))
}

pub struct LlmsPage {
    pub title: String,
    pub path: String,
    pub noindex: bool,
}

pub fn default_llms(name: &str, description: Option<&str>, pages: &[LlmsPage], origin: &str) -> String {
    let mut lines: Vec<String> = vec![format!("# {name}"), String::new()];
    if let Some(description) = description.filter(|d| !d.is_empty()) {
        let squeezed = js_collapse_spaces(description);
        lines.push(format!("> {}", js::trim(&squeezed)));
        lines.push(String::new());
    }
    let listed: Vec<&LlmsPage> = pages.iter().filter(|p| !p.noindex).collect();
    if !listed.is_empty() {
        lines.push("## Pages".to_owned());
        lines.push(String::new());
        for page in listed {
            lines.push(format!("- [{}]({origin}{})", page.title.replace(['[', ']'], ""), page.path));
        }
        lines.push(String::new());
    }
    lines.join("\n")
}

fn js_collapse_spaces(text: &str) -> String {
    let mut out = String::new();
    let mut in_space = false;
    for c in text.chars() {
        if js::is_space(c) {
            if !in_space {
                out.push(' ');
            }
            in_space = true;
        } else {
            out.push(c);
            in_space = false;
        }
    }
    out
}
