// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::shared::js;
use regex::Regex;

const WORDS: [(&str, &str); 54] = [
    ("eyebrow", "Small heading"),
    ("headline", "Headline"),
    ("subheadline", "Text under the headline"),
    ("title", "Title"),
    ("intro", "Introduction"),
    ("text", "Text"),
    ("note", "Note under the button"),
    ("buttonText", "Button text"),
    ("timeLabel", "Words above the times"),
    ("firstNameLabel", "First name label"),
    ("lastNameLabel", "Last name label"),
    ("emailLabel", "Email label"),
    ("emptyText", "Words when no time is coming up"),
    ("next", "Page after signing up"),
    ("joinText", "Watch link text"),
    ("calendarText", "Calendar link text"),
    ("buttonHref", "Button link"),
    ("secondaryText", "Second button text"),
    ("secondaryHref", "Second button link"),
    ("image", "Picture"),
    ("imageAlt", "Picture description (for screen readers)"),
    ("src", "Picture"),
    ("alt", "Picture description (for screen readers)"),
    ("href", "Link"),
    ("avatar", "Photo"),
    ("tone", "Background"),
    ("layout", "Layout"),
    ("side", "Picture side"),
    ("columns", "Columns"),
    ("items", "Items"),
    ("plans", "Plans"),
    ("bullets", "Bullet points"),
    ("quote", "Quote"),
    ("name", "Name"),
    ("role", "Role"),
    ("value", "Figure"),
    ("label", "Label"),
    ("question", "Question"),
    ("answer", "Answer"),
    ("price", "Price"),
    ("period", "Per"),
    ("badge", "Badge"),
    ("features", "What is included"),
    ("icon", "Icon"),
    ("colour", "Colour"),
    ("background", "Background colour"),
    ("padding", "Space inside"),
    ("gap", "Space between"),
    ("width", "Width"),
    ("align", "Alignment"),
    ("level", "Heading size"),
    ("font", "Font"),
    ("formId", "Form"),
    ("calendarId", "Calendar"),
];

const SAID: [(&str, &str); 7] = [("href", "link"), ("src", "picture"), ("alt", "description"), ("bg", "background"), ("url", "link"), ("img", "picture"), ("cta", "button")];

static CAMEL: LazyLock<Regex> = LazyLock::new(|| Regex::new("([a-z0-9])([A-Z])").expect("camel"));
static DASHES: LazyLock<Regex> = LazyLock::new(|| Regex::new("[_-]+").expect("dashes"));

pub fn prop_label(name: &str, declared: Option<&str>) -> String {
    if let Some(declared) = declared.filter(|d| !d.is_empty()) {
        return declared.to_owned();
    }
    if let Some((_, known)) = WORDS.iter().find(|(word, _)| *word == name) {
        return (*known).to_owned();
    }
    let spaced = CAMEL.replace_all(name, "$1 $2");
    let spaced = DASHES.replace_all(&spaced, " ");
    let lower = js::to_lower(js::trim(&spaced));
    let joined: Vec<&str> = lower.split(js::is_space).filter(|w| !w.is_empty()).map(|word| SAID.iter().find(|(w, _)| *w == word).map_or(word, |(_, said)| *said)).collect();
    let words = joined.join(" ");
    let mut chars = words.chars();
    match chars.next() {
        None => String::new(),
        Some(first) if (first as u32) > 0xFFFF => words,
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
    }
}
