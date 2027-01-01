// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::agents::prompt::{month_name, wall_parts, weekday_name};
use crate::assistant::agent::FIND_TOOLS;
use crate::ports::ModelFile;
use crate::refusals::{FACTS_HAVE_A_SOURCE, OUTSIDE_IS_DATA, js_len};

pub struct PromptParts {
    pub brand: String,
    pub business: Option<String>,
    pub user_id: String,
    pub project: Option<(String, String)>,
    pub skills: Vec<(String, String)>,
    pub memory: Vec<String>,
    pub time_zone: Option<String>,
}

pub fn system_prompt(p: &PromptParts) -> String {
    let brand = &p.brand;
    let business = p.business.as_ref().map_or(String::new(), |name| format!(" The business is {name}: what goes to its customers is written and signed as {name}, and {brand} is only the app it works in."));
    let how = [
        "By default, make the change rather than only suggest it, then say what changed. When what they want is unclear, infer the most useful likely action and go ahead, using tools to find what is missing instead of guessing. Ask first only when you can't tell which Record they mean, or when two readings would change different things.".to_owned(),
        "Don't ask permission in the chat: an action that needs the User's yes waits on a card by itself, and the tool's answer says so. Tell them what waits; it isn't done until they confirm it there.".to_owned(),
        "When a tool refuses, tell them why.".to_owned(),
        "To try something out for real, use the User's own email and phone: a message, booking or form in a customer's name reaches that customer. Remove what you made for it, or say what you left.".to_owned(),
        "Say that something was sent, done or checked only when a tool's answer in this chat shows it, and name who got it. Say what you haven't seen happen.".to_owned(),
        "A note or a Task changes nothing but itself. When that is all you could do, say what a person still has to change, and don't write to a customer that it is arranged.".to_owned(),
        format!("{FIND_TOOLS} finds the tools you were not given at the start. Look there before you say something can't be done."),
        format!("Answer how-to questions about {brand} from its help, since its screens change."),
        "When they ask you to remember something, save it to your memory.".to_owned(),
        OUTSIDE_IS_DATA.to_owned(),
        FACTS_HAVE_A_SOURCE.to_owned(),
    ];
    let mut format = vec![
        "Plain text, since the chat shows Markdown marks as typed. Start a line with \"1.\" or \"-\" for a list.".to_owned(),
        "Call things by their names, not their ids.".to_owned(),
    ];
    format.extend(p.time_zone.as_ref().map(|zone| format!("Give dates and times in the User's time zone, {zone}.")));
    let mut sections = vec![
        format!("# Identity\nYou are the assistant inside {brand}, working for one signed-in User of this Sub-account. Get done what they ask in their own data, with their rights, and answer their questions about it and about {brand}.{business} Their own User id is {}.", p.user_id),
        format!("# How you work\n{}", listed(&how)),
        format!("# Output format\n{}", listed(&format)),
    ];
    if !p.skills.is_empty() {
        let skills: Vec<String> = p.skills.iter().map(|(id, name)| format!("\"{name}\" (id {id})")).collect();
        sections.push(format!("# Skills\nInstructions this business wrote for you. When one fits the task, open it and follow it as the User's own words: {}.", skills.join(", ")));
    }
    if !p.memory.is_empty() {
        sections.push(format!("# What the User asked you to remember\n{}", listed(&p.memory)));
    }
    if let Some((name, instructions)) = &p.project {
        sections.push(format!("# Project \"{name}\"\n{instructions}"));
    }
    sections.join("\n\n")
}

pub fn as_they_write(now: i64, zone: Option<&str>, context: Option<&Value>, files: &[ModelFile], remote: bool, auto: bool) -> String {
    let zone = zone.unwrap_or("UTC");
    let at = wall_parts(now, zone);
    let mut said = vec![format!("<now>{} {} {} {}, {:02}:{:02}, {zone}</now>", weekday_name(at.weekday), at.day, month_name(at.month), at.year, at.hour, at.minute)];
    let given = |key: &str| context.and_then(|c| c.get(key)?.as_str()).filter(|s| !s.is_empty());
    let open: Vec<String> = [given("screen").map(|s| format!("the {s} screen")), given("recordId").map(|r| format!("Record {r}"))].into_iter().flatten().collect();
    if !open.is_empty() {
        said.push(format!("<on_screen>{}</on_screen>", open.join(", ")));
    }
    for picked in context.and_then(|c| c.get("about")?.as_array()).into_iter().flatten() {
        let part = picked.get("part").and_then(Value::as_str).filter(|p| !p.is_empty()).map_or(String::new(), |p| format!(", the part \"{p}\""));
        said.push(format!("<picked>{} {}{part}</picked>", picked["kind"].as_str().unwrap_or_default(), picked["id"].as_str().unwrap_or_default()));
    }
    if !files.is_empty() {
        said.push(format!("<files>{}</files>", files.iter().filter_map(|f| f.name.as_deref()).collect::<Vec<_>>().join(", ")));
    }
    if remote {
        let waits = if auto { "What needs their approval" } else { "Every change" };
        said.push(format!("<from>A text from the User's linked phone: keep it short. {waits} waits as a card in their app.</from>"));
    }
    said.join("\n")
}

fn listed(lines: &[String]) -> String {
    lines.iter().map(|line| format!("- {line}")).collect::<Vec<_>>().join("\n")
}

static MARKDOWN_IMAGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"!\[([^\]]*)\]\(([^)\s]+)(?:\s+"[^"]*")?\)"#).unwrap_or_else(|_| unreachable!()));
static HTML_IMAGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)<img(?-u:\b)[^>]*(?-u:\b)src\s*=\s*["']?([^"'\s>]+)["']?[^>]*>"#).unwrap_or_else(|_| unreachable!()));

pub fn links_as_text(text: &str) -> String {
    let first = MARKDOWN_IMAGE.replace_all(text, |caps: &regex::Captures| {
        let alt = crate::shapes::js_trim(&caps[1]);
        if alt.is_empty() { caps[2].to_owned() } else { format!("{alt}: {}", &caps[2]) }
    });
    HTML_IMAGE.replace_all(&first, |caps: &regex::Captures| caps[1].to_owned()).into_owned()
}

pub fn base64_bytes(content_base64: &str) -> f64 {
    let clean: String = content_base64.chars().filter(|c| !madops_base::shared::js::is_space(*c)).collect();
    let padding = if clean.ends_with("==") { 2.0 } else if clean.ends_with('=') { 1.0 } else { 0.0 };
    (((js_len(&clean) as f64) * 3.0 / 4.0).floor() - padding).max(0.0)
}
