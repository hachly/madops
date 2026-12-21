// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use madops_base::shared::js;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::library::Library;

pub const PAGE_KINDS: [&str; 10] = ["opt-in", "sales", "webinar", "booking", "thank-you", "home", "services", "about", "contact", "landing"];
const BODY_BLOCKS: [&str; 11] = ["hero", "features", "feature-row", "testimonials", "stats", "logos", "steps", "faq", "pricing", "guarantee", "cta"];

pub fn is_kind(value: &Value) -> bool {
    value.as_str().is_some_and(|v| PAGE_KINDS.contains(&v))
}

pub fn outline_for(kind: &str, count: i64) -> String {
    if kind == "funnel" {
        return [
            "A funnel is steps a visitor goes through in order. Choose the steps from the description.".to_owned(),
            if count >= 3 {
                "A funnel that books a call, a visit or a consultation keeps the booking on a step of its own: an opt-in step that takes their name and email first, then the booking step, then a thank-you step.".to_owned()
            } else {
                "A funnel that books a call, a visit or a consultation with 2 steps: the booking step, then a thank-you step.".to_owned()
            },
            "Any other funnel: an opt-in (a free download, an app install or a newsletter) or a webinar sign-up or a sales page first, then a thank-you step that confirms and gives one next step.".to_owned(),
            format!("With {count} steps, add only what the description asks for (an order or upsell step is a sales page)."),
        ]
        .join(" ");
    }
    format!("A {kind}'s pages: a home page first, then the services or products, about and contact pages, then any other the description asks for, {count} in all.")
}

fn order(kind: &str) -> &'static str {
    match kind {
        "opt-in" => "hero (an outcome headline, what they get, the form to sign up in the hero itself), features or a feature-row on what is inside (3 to 5 points), proof only if the description gives any, who it is from only if the description says, then a cta repeating the offer. 80 to 250 words. One goal: no other links.",
        "sales" => "hero (the promise and one button), the problem, the new way (feature-row), the offer and its benefits (features), steps (how it works), proof only if given, pricing (from the description only), guarantee (only if the description offers one), who it is for, faq, then a closing cta. 600 to 2,000 words.",
        "webinar" => "hero (the title, the date and time with the time zone if given, the sign-up form in the hero), features on what they will learn (3 to 5), the host (feature-row) only if the description names them, proof only if given, who it is for, then a cta. 200 to 500 words.",
        "booking" => "hero (who it is for, what the visit is, how long and the cost if given; the booking calendar in the hero itself), what to expect (steps), features or reasons to choose them, proof only if given, faq, then a cta to book. 100 to 300 words.",
        "thank-you" => "hero (centered: a confirmation of what they just did and what happens next), steps (2 or 3 next steps, the first the one thing to do now), then a cta with one next action. Short.",
        "home" => "hero (what the business does, for whom, where, one button), features (the main services as cards with icons), feature-row (why choose them), steps (how it works), proof only if given, faq, then a cta. 300 to 700 words.",
        "services" => "hero (centered), features (each service with what it includes), feature-row (one service in depth), steps, faq, then a cta. 250 to 600 words.",
        "about" => "hero (centered: the story in one line), feature-row (the story and who is behind it), features (values or what makes them different), stats only from given facts, then a cta. 200 to 500 words.",
        "contact" => "hero (centered: how to reach them), features (the phone, email, address and hours the description gives, as cards; leave it out when it gives none), faq (practical questions), then a cta. 80 to 250 words.",
        _ => "hero (the promise and one button), features, feature-row, steps, proof only if given, faq, then a closing cta. 250 to 600 words.",
    }
}

#[derive(Clone, Debug)]
pub struct PageGoal {
    pub href: String,
    pub label: String,
    pub holds: Option<Value>,
    pub place: &'static str,
}

fn text() -> Value {
    json!({ "type": "string" })
}

fn list(items: Value, least: i64, most: i64) -> Value {
    let mut out = Map::new();
    out.insert("type".into(), json!("array"));
    out.insert("items".into(), items);
    if least != 0 {
        out.insert("minItems".into(), json!(least));
    }
    out.insert("maxItems".into(), json!(most));
    Value::Object(out)
}

fn shape(properties: Vec<(&str, Value)>, required: &[&str]) -> Value {
    let props: Map<String, Value> = properties.into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
    json!({ "type": "object", "properties": props, "required": required, "additionalProperties": false })
}

fn block_shapes(library: &Library) -> Vec<Value> {
    let tone = || json!({ "type": "string", "enum": library.tones });
    let block = |name: &str| json!({ "type": "string", "enum": [name] });
    let with_picture = |mut props: Vec<(&'static str, Value)>| {
        props.push(("imagePrompt", text()));
        props.push(("imageAlt", text()));
        props
    };
    vec![
        shape(
            with_picture(vec![("block", block("hero")), ("eyebrow", text()), ("headline", text()), ("subheadline", text()), ("buttonText", text()), ("note", text()), ("layout", json!({ "type": "string", "enum": ["split", "centered", "cover"] })), ("tone", tone())]),
            &["block", "headline", "subheadline", "buttonText", "layout", "imagePrompt", "imageAlt"],
        ),
        shape(
            vec![
                ("block", block("features")),
                ("eyebrow", text()),
                ("title", text()),
                ("intro", text()),
                ("columns", json!({ "type": "string", "enum": ["2", "3", "4"] })),
                ("tone", tone()),
                ("items", list(shape(vec![("icon", json!({ "type": "string", "enum": library.section_icons })), ("title", text()), ("text", text())], &["icon", "title", "text"]), 3, 6)),
            ],
            &["block", "title", "items"],
        ),
        shape(
            with_picture(vec![("block", block("feature-row")), ("eyebrow", text()), ("title", text()), ("text", text()), ("bullets", list(text(), 3, 5)), ("side", json!({ "type": "string", "enum": ["right", "left"] })), ("buttonText", text()), ("tone", tone())]),
            &["block", "title", "text", "bullets", "imagePrompt", "imageAlt"],
        ),
        shape(
            vec![("block", block("steps")), ("eyebrow", text()), ("title", text()), ("intro", text()), ("buttonText", text()), ("tone", tone()), ("items", list(shape(vec![("title", text()), ("text", text())], &["title", "text"]), 2, 5))],
            &["block", "title", "items"],
        ),
        shape(
            vec![("block", block("faq")), ("eyebrow", text()), ("title", text()), ("intro", text()), ("tone", tone()), ("items", list(shape(vec![("question", text()), ("answer", text())], &["question", "answer"]), 3, 8))],
            &["block", "title", "items"],
        ),
        shape(
            vec![("block", block("testimonials")), ("eyebrow", text()), ("title", text()), ("intro", text()), ("tone", tone()), ("items", list(shape(vec![("quote", text()), ("name", text()), ("role", text())], &["quote", "name"]), 1, 6))],
            &["block", "title", "items"],
        ),
        shape(
            vec![("block", block("stats")), ("eyebrow", text()), ("title", text()), ("intro", text()), ("tone", tone()), ("items", list(shape(vec![("value", text()), ("label", text())], &["value", "label"]), 2, 4))],
            &["block", "items"],
        ),
        shape(vec![("block", block("logos")), ("title", text()), ("tone", tone()), ("items", list(shape(vec![("name", text())], &["name"]), 3, 8))], &["block", "items"]),
        shape(
            vec![
                ("block", block("pricing")),
                ("eyebrow", text()),
                ("title", text()),
                ("intro", text()),
                ("tone", tone()),
                (
                    "plans",
                    list(
                        shape(vec![("name", text()), ("price", text()), ("period", text()), ("description", text()), ("features", text()), ("badge", text()), ("buttonText", text())], &["name", "price", "features"]),
                        1,
                        4,
                    ),
                ),
            ],
            &["block", "title", "plans"],
        ),
        shape(vec![("block", block("guarantee")), ("title", text()), ("text", text()), ("badge", text()), ("tone", tone())], &["block", "title", "text"]),
        shape(vec![("block", block("cta")), ("title", text()), ("text", text()), ("buttonText", text()), ("note", text()), ("tone", tone())], &["block", "title", "text", "buttonText"]),
    ]
}

pub fn sections_schema(library: &Library) -> Value {
    shape(vec![("title", text()), ("description", text()), ("sections", list(json!({ "anyOf": block_shapes(library) }), 3, 14))], &["title", "description", "sections"])
}

pub type Section = Map<String, Value>;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Drafted {
    pub title: String,
    pub description: String,
    pub sections: Vec<Section>,
}

fn block_of(section: &Section) -> &str {
    section.get("block").and_then(Value::as_str).unwrap_or("")
}

pub fn cut(value: Option<&Value>, most: i64) -> String {
    match value {
        Some(Value::String(text)) => js::slice(js::trim(text), 0, Some(most)),
        _ => String::new(),
    }
}

pub fn gaps_of(page: &Drafted) -> Vec<String> {
    let mut gaps = Vec::new();
    for (i, section) in page.sections.iter().enumerate() {
        let block = block_of(section);
        let at = format!("section {} ({block})", i + 1);
        let has = |name: &str| !cut(section.get(name), 2_000).is_empty();
        if block == "hero" {
            if !has("headline") {
                gaps.push(format!("{at} has no headline"));
            }
            if !has("subheadline") {
                gaps.push(format!("{at} has no subheadline"));
            }
            continue;
        }
        if !["stats", "logos"].contains(&block) && !has("title") && !has("headline") {
            gaps.push(format!("{at} has no title"));
        }
        if ["guarantee", "cta", "feature-row"].contains(&block) && !has("text") {
            gaps.push(format!("{at} has no text"));
        }
        let items = section.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
        let needed = match block {
            "features" | "steps" => Some("text"),
            "faq" => Some("answer"),
            "testimonials" => Some("quote"),
            _ => None,
        };
        if let Some(needed) = needed
            && items.iter().any(|item| !item.is_object() || cut(item.get(needed), 2_000).is_empty())
        {
            gaps.push(format!("{at} has items with no {needed}"));
        }
    }
    gaps
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Sends {
    pub confirm: Vec<String>,
    pub remind: Vec<String>,
}

pub fn sends_nothing() -> Sends {
    Sends::default()
}

static PROMISE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)(?-u:\b)(?:e-?mails?|inbox|download link|text message|confirmation|reminder)(?-u:\b)[^.!?]*(?-u:\b)(?:sent|on (?:its|the) way|arriv(?-u:\w)*|coming|dispatched|deliver(?-u:\w)*|land(?-u:\w)*)(?-u:\b)",
        r"|(?-u:\b)(?:on (?:its|the) way|sent|heading|going) to your (?:e-?mail|inbox|phone)(?-u:\b)",
        r"|(?-u:\b)(?:check|look in|open) (?:your|the) (?:e-?mail|inbox|messages|phone)(?-u:\b)",
        r"|(?-u:\b)(?:we(?:'ve| have| will|'ll)?|you(?:'ll| will)) (?:just |also |now |soon |then )?(?:sent|send|get|receive) (?:you )?(?:an? |your |the )?(?:e-?mail|confirmation|download|link|text|reminder|call|whatsapp)(?-u:\b)",
        r"|(?-u:\b)we(?:'ll| will)? (?:also |then |soon )?(?:text|e-?mail|message|whatsapp|remind) you(?-u:\b)",
        r"|(?-u:\b)we(?:'ll| will)? (?:also |then )?(?:call|ring|phone) you(?-u:\b)[^.!?]*(?-u:\b)(?:remind(?-u:\w)*|confirm(?-u:\w)*|before)(?-u:\b)",
    ))
    .expect("promise")
});

static CHANNEL_WORDS: LazyLock<Vec<(&'static str, Regex)>> = LazyLock::new(|| {
    vec![
        ("email", Regex::new(r"(?i)(?-u:\b)e-?mail(?:s|ed)?(?-u:\b)|(?-u:\b)inbox(?-u:\b)|(?-u:\b)download link(?-u:\b)").expect("email")),
        ("sms", Regex::new(r"(?i)(?-u:\b)text(?:s|ed)?(?-u:\b)|(?-u:\b)sms(?-u:\b)|(?-u:\b)(?:check|look at) (?:your|the) (?:phone|messages)(?-u:\b)").expect("sms")),
        ("call", Regex::new(r"(?i)(?-u:\b)(?:call|ring|phone) you(?-u:\b)|(?-u:\b)(?:a|the) (?:phone )?call(?-u:\b)").expect("call")),
        ("whatsapp", Regex::new(r"(?i)(?-u:\b)whatsapp(?-u:\b)").expect("whatsapp")),
    ]
});

static REMINDS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)remind|the day before|(?:hours?|minutes?|days?) before|beforehand").expect("reminds"));
static CONFIRMS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)confirm").expect("confirms"));

pub fn sentences(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    let mut last: Option<char> = None;
    while let Some(c) = chars.next() {
        if js::is_space(c) && matches!(last, Some('.' | '!' | '?')) {
            while chars.peek().is_some_and(|n| js::is_space(*n)) {
                chars.next();
            }
            out.push(std::mem::take(&mut current));
            last = None;
            continue;
        }
        current.push(c);
        last = Some(c);
    }
    out.push(current);
    out
}

fn covered(sentence: &str, sends: &Sends) -> bool {
    let kind: &[String] = if REMINDS.is_match(sentence) {
        &sends.remind
    } else if CONFIRMS.is_match(sentence) {
        &sends.confirm
    } else {
        &[]
    };
    let named: Vec<&str> = CHANNEL_WORDS.iter().filter(|(_, words)| words.is_match(sentence)).map(|(channel, _)| *channel).collect();
    !kind.is_empty() && named.iter().all(|channel| kind.iter().any(|k| k == channel))
}

fn promised(value: &Value, sends: &Sends) -> Vec<String> {
    let Some(text) = value.as_str() else { return Vec::new() };
    sentences(text).into_iter().filter(|t| PROMISE.is_match(t) && !covered(t, sends)).collect()
}

pub fn promises_in(page: &Drafted, sends: &Sends) -> Vec<String> {
    let mut out = Vec::new();
    for section in &page.sections {
        for value in section.values() {
            match value {
                Value::Array(items) => {
                    for item in items {
                        if let Value::Object(fields) = item {
                            for v in fields.values() {
                                out.extend(promised(v, sends));
                            }
                        }
                    }
                }
                other => out.extend(promised(other, sends)),
            }
        }
    }
    out
}

pub fn without_promises(page: &Drafted, sends: &Sends) -> Drafted {
    let clean = |value: &Value| -> Value {
        match value {
            Value::String(text) => Value::String(sentences(text).into_iter().filter(|t| promised(&Value::String(t.clone()), sends).is_empty()).collect::<Vec<_>>().join(" ")),
            other => other.clone(),
        }
    };
    let mut sections = Vec::new();
    for section in &page.sections {
        let mut out = section.clone();
        for (name, value) in section {
            if name == "block" {
                continue;
            }
            let Value::Array(items) = value else {
                out.insert(name.clone(), clean(value));
                continue;
            };
            let mut kept_items = Vec::new();
            for item in items {
                let Value::Object(fields) = item else {
                    let cleaned = clean(item);
                    if cleaned != Value::String(String::new()) {
                        kept_items.push(cleaned);
                    }
                    continue;
                };
                let kept: Map<String, Value> = fields.iter().map(|(k, v)| (k.clone(), clean(v))).collect();
                let emptied = fields.iter().any(|(k, v)| v.as_str().is_some_and(|t| !js::trim(t).is_empty()) && kept.get(k) == Some(&Value::String(String::new())));
                if !emptied {
                    kept_items.push(Value::Object(kept));
                }
            }
            out.insert(name.clone(), Value::Array(kept_items));
        }
        if block_of(section) == "hero" {
            let headline = cut(out.get("headline"), 300);
            out.insert("headline".into(), json!(if headline.is_empty() { "Thank you".to_owned() } else { headline }));
            sections.push(out);
            continue;
        }
        if !cut(section.get("title"), 300).is_empty() && cut(out.get("title"), 300).is_empty() {
            continue;
        }
        sections.push(out);
    }
    Drafted { title: page.title.clone(), description: page.description.clone(), sections }
}

static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[[^\]\[]{2,60}\]").expect("placeholder"));

pub fn placeholders_in(page: &Drafted) -> usize {
    let sections = Value::Array(page.sections.iter().cloned().map(Value::Object).collect());
    PLACEHOLDER.find_iter(&js::stringify(&sections)).count()
}

static WORD3: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[a-z0-9]{3,}").expect("word3"));

fn words_of(text: &str) -> BTreeSet<String> {
    WORD3.find_iter(&js::to_lower(text)).map(|m| m.as_str().to_owned()).collect()
}

pub fn calendar_by_words<'a, T>(calendars: &'a [T], name_of: impl Fn(&T) -> &str, words: &str) -> Option<&'a T> {
    let said = words_of(words);
    let scored: Vec<(&T, usize)> = calendars.iter().map(|c| (c, words_of(name_of(c)).iter().filter(|w| said.contains(*w)).count())).collect();
    let best = scored.iter().map(|(_, n)| *n).max().unwrap_or(0);
    let top: Vec<&(&T, usize)> = scored.iter().filter(|(_, n)| *n == best).collect();
    if best > 0 && top.len() == 1 { top.first().map(|(c, _)| *c) } else { None }
}

const RULES: [&str; 11] = [
    "Build the opening around one detail from the description. Give each section a distinct job and a short heading that fits on a phone. Cut placeholder welcomes and repeated sales pitches. Plan photographs as a set with consistent light, a clear subject and different framing for each scene.",
    "Write for this business only, in plain, specific, confident words a visitor scans: short sentences, subheads that tell the story on their own, no filler or hype.",
    "One goal per page: every button asks for the same action. Button words are a verb and the result (\"Get the free guide\", \"Book my check-up\"), never \"Submit\" or \"Click here\".",
    "Never invent facts: no testimonials, reviews, ratings, figures, client logos, awards, prices or guarantees unless the description gives them. Leave out testimonials, stats, logos and pricing sections when the description gives none. Never invent a brand name: use the business's own, or describe it plainly.",
    "Never promise what nothing on the site does: no email, download, reminder, call or confirmation \"on its way\" or \"sent\" unless the description says one is sent. A thank-you page says what was received and the next step the visitor takes.",
    "Never guess a fact. A detail a sentence needs that the description does not give (a phone number, an email address, an address, opening hours, a date and time) is written as a placeholder in square brackets for the owner to fill, such as [Your phone number] or [Date and time]. A section about a person or a team the description does not name (a host, who it is from, the team) is left out.",
    "The hero says what it is, for whom, and the next step, within the first screen. Its headline is an outcome in 4 to 10 words.",
    "Alternate section backgrounds: the hero light, then mostly light with one tint section between, and the closing cta on brand.",
    "Use features for 3, 4 or 6 parallel points (each with an icon); feature-row for one idea with a picture; steps for 3 steps; faq for 4 to 6 real objections.",
    "Every section is complete: a title that tells its point on its own (the hero a headline and a subheadline), and every item its words (each step and feature a sentence, each question its answer). Never a section with only a label.",
    "imagePrompt: for a hero (layout split or cover) and at most one feature-row, describe one photograph for the section in 1 to 2 sentences (the scene, the people if any, natural light, no text or logos in it); leave it empty elsewhere. imageAlt says what the picture shows, honestly.",
];

pub struct BriefPage<'a> {
    pub title: &'a str,
    pub path: &'a str,
    pub kind: &'a str,
}

pub struct PageBrief<'a> {
    pub kind_of_site: &'a str,
    pub kind: &'a str,
    pub title: &'a str,
    pub path: &'a str,
    pub prompt: &'a str,
    pub business: &'a str,
    pub goal: &'a PageGoal,
    pub pages: Vec<BriefPage<'a>>,
    pub minutes: Option<i64>,
}

fn length_rule(minutes: i64) -> String {
    format!("The booking calendar books {minutes}-minute visits: wherever the pages say how long a visit is, it is {minutes} minutes, whatever the description says.")
}

pub fn page_brief(input: &PageBrief<'_>) -> String {
    let holds = match &input.goal.holds {
        None => String::new(),
        Some(holds) => format!(
            "The {} holds the {} itself, so write it no button.",
            if input.goal.place == "hero" { "hero" } else { "closing cta" },
            if holds.get("type").and_then(Value::as_str) == Some("calendar") { "booking calendar" } else { "form (name, email, phone)" }
        ),
    };
    let button = if input.goal.href.is_empty() {
        "This page has no button and is the last step: leave every buttonText empty and write no cta section.".to_owned()
    } else {
        format!("Every button leads to one action: {}.", input.goal.label)
    };
    let pages = input.pages.iter().map(|p| format!("{} ({}, {})", p.title, p.path, p.kind)).collect::<Vec<_>>().join("; ");
    let mut lines = vec![
        format!("Write the {} page \"{}\" ({}) of a {} for {}, as page sections in order. Answer with JSON alone, no code fences, in the shape asked.", input.kind, input.title, input.path, input.kind_of_site, input.business),
        format!("Its sections, in this order: {}", order(input.kind)),
        holds,
        button,
        format!("The {}'s pages: {pages}.", input.kind_of_site),
        input.minutes.map(length_rule).unwrap_or_default(),
    ];
    lines.extend(RULES.iter().map(|r| (*r).to_owned()));
    lines.push(String::new());
    lines.push("The description:".to_owned());
    lines.push(input.prompt.to_owned());
    lines.into_iter().filter(|line| !line.is_empty()).collect::<Vec<_>>().join("\n")
}

static VISIT_LENGTH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(?-u:\b)([0-9]{1,3})[-\s](?:minute|min)(?-u:\b)").expect("visit length"));

pub fn minutes_said(prompt: &str) -> Option<i64> {
    VISIT_LENGTH.captures(prompt).and_then(|c| c[1].parse().ok())
}

pub fn with_length(drafted: &Drafted, said: i64, minutes: i64) -> Drafted {
    if said == minutes {
        return drafted.clone();
    }
    let Ok(pattern) = Regex::new(&format!(r"(?i)(?-u:\b){said}([-\s](?:minute|min)(?-u:\b))")) else { return drafted.clone() };
    fn fix(value: &Value, pattern: &Regex, minutes: i64) -> Value {
        match value {
            Value::String(text) => Value::String(pattern.replace_all(text, |c: &regex::Captures<'_>| format!("{minutes}{}", &c[1])).into_owned()),
            Value::Array(items) => Value::Array(items.iter().map(|v| fix(v, pattern, minutes)).collect()),
            Value::Object(fields) => Value::Object(fields.iter().map(|(k, v)| (k.clone(), fix(v, pattern, minutes))).collect()),
            other => other.clone(),
        }
    }
    let whole = serde_json::to_value(drafted).unwrap_or(Value::Null);
    serde_json::from_value(fix(&whole, &pattern, minutes)).unwrap_or_else(|_| drafted.clone())
}

pub fn review_brief(kind: &str, prompt: &str, draft: &Value, gaps: &[String], minutes: Option<i64>) -> String {
    let mut lines = vec![format!("Here is a drafted {kind} page as JSON. Review it as the best conversion copywriter and designer would, and answer the improved page as JSON alone, in the same shape.")];
    if !gaps.is_empty() {
        lines.push(format!("It is missing words: {}. Fill every one.", gaps.join("; ")));
    }
    if let Some(minutes) = minutes {
        lines.push(length_rule(minutes));
    }
    lines.push(format!(
        "Check: the section order ({}); the hero passes the five-second test; one goal; every button is a verb and the result; nothing is invented that the description does not say (remove such sections); words are specific to this business and short enough to scan; no section is thin or repeats another; backgrounds alternate; image prompts are photographs that fit.",
        order(kind)
    ));
    lines.extend(RULES.iter().map(|r| (*r).to_owned()));
    lines.extend([String::new(), "The description:".to_owned(), prompt.to_owned(), String::new(), "The draft:".to_owned(), js::stringify(draft)]);
    lines.join("\n")
}

pub fn outline_schema(count: i64, calendars: &[String]) -> Value {
    let page = json!({ "type": "object", "properties": { "path": text(), "title": text(), "kind": { "type": "string", "enum": PAGE_KINDS } }, "required": ["path", "title", "kind"], "additionalProperties": false });
    let mut properties = Map::new();
    properties.insert("name".into(), text());
    properties.insert("business".into(), text());
    let mut required = vec![json!("name"), json!("business")];
    if calendars.len() > 1 {
        let mut seen = Vec::new();
        for c in calendars {
            if !seen.contains(c) {
                seen.push(c.clone());
            }
        }
        properties.insert("calendar".into(), json!({ "type": "string", "enum": seen }));
        required.push(json!("calendar"));
    }
    properties.insert("pages".into(), json!({ "type": "array", "items": page, "minItems": count, "maxItems": count }));
    required.push(json!("pages"));
    json!({ "type": "object", "properties": properties, "required": required, "additionalProperties": false })
}

pub fn kind_of(value: &Value, index: usize, kind_of_site: &str) -> String {
    if is_kind(value) {
        return value.as_str().unwrap_or("").to_owned();
    }
    let kind = if kind_of_site == "funnel" { if index == 0 { "landing" } else { "thank-you" } } else if index == 0 { "home" } else { "landing" };
    kind.to_owned()
}

pub fn drafted_of(value: &Value) -> Option<Drafted> {
    let sections: Vec<Section> = value
        .get("sections")
        .and_then(Value::as_array)
        .map(|list| list.iter().filter_map(|s| s.as_object().filter(|s| s.get("block").and_then(Value::as_str).is_some_and(|b| BODY_BLOCKS.contains(&b))).cloned()).take(14).collect())
        .unwrap_or_default();
    if sections.is_empty() {
        return None;
    }
    Some(Drafted { title: cut(value.get("title"), 120), description: cut(value.get("description"), 300), sections })
}

pub fn shaped(page: &Drafted, goal: &PageGoal) -> Drafted {
    let mut sections: Vec<Section> = if page.sections.first().map(block_of) == Some("hero") {
        page.sections.clone()
    } else {
        let mut hero = Map::new();
        hero.insert("block".into(), json!("hero"));
        hero.insert("headline".into(), json!(page.title));
        std::iter::once(hero).chain(page.sections.iter().cloned()).collect()
    };
    if goal.holds.is_some() && goal.place == "cta" && !sections.iter().any(|s| block_of(s) == "cta") {
        let mut cta = Map::new();
        cta.insert("block".into(), json!("cta"));
        cta.insert("title".into(), json!(goal.label));
        sections.push(cta);
    }
    if goal.href.is_empty() && goal.holds.is_none() {
        sections.retain(|s| block_of(s) != "cta");
    }
    Drafted { title: page.title.clone(), description: page.description.clone(), sections }
}

#[derive(Clone, Debug)]
pub struct ImageWant {
    pub index: usize,
    pub prompt: String,
}

pub fn image_wants(page: &Drafted, goal: &PageGoal) -> Vec<ImageWant> {
    let mut wants = Vec::new();
    let hero_holds = goal.holds.is_some() && goal.place == "hero";
    let mut rows = 0;
    for (index, s) in page.sections.iter().enumerate() {
        let prompt = cut(s.get("imagePrompt"), 800);
        if prompt.is_empty() {
            continue;
        }
        let block = block_of(s);
        if block == "hero" && !hero_holds && s.get("layout").and_then(Value::as_str) != Some("centered") {
            wants.push(ImageWant { index, prompt });
        } else if block == "feature-row" {
            let first = rows == 0;
            rows += 1;
            if first {
                wants.push(ImageWant { index, prompt });
            }
        }
    }
    wants.truncate(2);
    wants
}

fn put(out: &mut Map<String, Value>, key: &str, value: Value) {
    out.insert(key.to_owned(), value);
}

pub fn page_nodes(library: &Library, page: &Drafted, goal: &PageGoal, images: &BTreeMap<usize, String>, header: Value, footer: Value) -> Vec<Value> {
    let s = |v: Option<&Value>, most: i64| cut(v, most);
    let pick = |from: &Map<String, Value>, names: &[&str]| -> Map<String, Value> {
        let mut out = Map::new();
        for name in names {
            let value = s(from.get(*name), 2_000);
            if !value.is_empty() {
                out.insert((*name).to_owned(), json!(value));
            }
        }
        out
    };
    let items = |v: Option<&Value>, fields: &[&str]| -> Vec<Value> {
        v.and_then(Value::as_array)
            .map(|list| list.iter().take(12).filter_map(Value::as_object).map(|x| pick(x, fields)).filter(|x| !x.is_empty()).map(Value::Object).collect())
            .unwrap_or_default()
    };
    let tone_of = |out: &mut Map<String, Value>, v: Option<&Value>| {
        let t = s(v, 2_000);
        if library.tones.iter().any(|tone| *tone == t) {
            out.insert("tone".into(), json!(t));
        }
    };
    let button = |out: &mut Map<String, Value>, v: Option<&Value>| {
        if goal.href.is_empty() {
            return;
        }
        let text = s(v, 60);
        out.insert("buttonText".into(), json!(if text.is_empty() { goal.label.clone() } else { text }));
        out.insert("buttonHref".into(), json!(goal.href));
    };
    let holds_at: i64 = match &goal.holds {
        None => -1,
        Some(_) if goal.place == "hero" => 0,
        Some(_) => page.sections.iter().rposition(|x| block_of(x) == "cta").map_or(-1, |i| i as i64),
    };
    let holder_id = if goal.holds.as_ref().and_then(|h| h.get("type")).and_then(Value::as_str) == Some("calendar") { "book" } else { "signup" };
    let mut body = vec![header];
    for (index, section) in page.sections.iter().enumerate() {
        let image = images.get(&index);
        let words = |names: &[&str]| -> Map<String, Value> {
            let mut out = pick(section, names);
            if names.contains(&"title") && s(section.get("title"), 2_000).is_empty() && !s(section.get("headline"), 2_000).is_empty() {
                out.insert("title".into(), json!(s(section.get("headline"), 200)));
            }
            out
        };
        let picture = |out: &mut Map<String, Value>| {
            if let Some(image) = image {
                out.insert("image".into(), json!(image));
                out.insert("imageAlt".into(), json!(s(section.get("imageAlt"), 300)));
            }
        };
        let holds = if index as i64 == holds_at { goal.holds.clone() } else { None };
        let node = match block_of(section) {
            "hero" => {
                let layout = if holds.is_some() {
                    "split"
                } else if image.is_none() {
                    "centered"
                } else if section.get("layout").and_then(Value::as_str) == Some("cover") {
                    "cover"
                } else {
                    "split"
                };
                let mut props = Map::new();
                if holds.is_some() {
                    put(&mut props, "id", json!(holder_id));
                }
                props.extend(words(&["eyebrow", "subheadline", "note"]));
                let headline = [s(section.get("headline"), 200), s(section.get("title"), 200), page.title.clone()].into_iter().find(|h| !h.is_empty()).unwrap_or_else(|| "Welcome".to_owned());
                props.insert("headline".into(), json!(headline));
                if holds.is_none() {
                    button(&mut props, section.get("buttonText"));
                    picture(&mut props);
                }
                props.insert("layout".into(), json!(layout));
                tone_of(&mut props, section.get("tone"));
                let mut node = Map::new();
                put(&mut node, "type", json!("hero"));
                put(&mut node, "props", Value::Object(props));
                if let Some(holds) = holds {
                    put(&mut node, "children", json!([holds]));
                }
                Value::Object(node)
            }
            "features" => {
                let mut props = words(&["eyebrow", "title", "intro"]);
                props.insert("items".into(), json!(items(section.get("items"), &["icon", "title", "text"])));
                let columns = s(section.get("columns"), 2_000);
                if ["2", "3", "4"].contains(&columns.as_str()) {
                    props.insert("columns".into(), json!(columns));
                }
                tone_of(&mut props, section.get("tone"));
                json!({ "type": "features", "props": props })
            }
            "feature-row" => {
                let mut props = words(&["eyebrow", "title", "text"]);
                let bullets: Vec<Value> = section
                    .get("bullets")
                    .and_then(Value::as_array)
                    .map(|list| list.iter().take(8).map(|b| s(Some(b), 300)).filter(|t| !t.is_empty()).map(|t| json!({ "text": t })).collect())
                    .unwrap_or_default();
                props.insert("bullets".into(), json!(bullets));
                picture(&mut props);
                props.insert("side".into(), json!(if s(section.get("side"), 2_000) == "left" { "left" } else { "right" }));
                if !s(section.get("buttonText"), 2_000).is_empty() {
                    button(&mut props, section.get("buttonText"));
                }
                tone_of(&mut props, section.get("tone"));
                json!({ "type": "feature-row", "props": props })
            }
            "testimonials" | "stats" | "faq" => {
                let block = block_of(section);
                let fields: &[&str] = match block {
                    "testimonials" => &["quote", "name", "role"],
                    "stats" => &["value", "label"],
                    _ => &["question", "answer"],
                };
                let mut props = words(&["eyebrow", "title", "intro"]);
                props.insert("items".into(), json!(items(section.get("items"), fields)));
                tone_of(&mut props, section.get("tone"));
                json!({ "type": block, "props": props })
            }
            "logos" => {
                let mut props = words(&["title"]);
                props.insert("items".into(), json!(items(section.get("items"), &["name"])));
                tone_of(&mut props, section.get("tone"));
                json!({ "type": "logos", "props": props })
            }
            "steps" => {
                let mut props = words(&["eyebrow", "title", "intro"]);
                props.insert("items".into(), json!(items(section.get("items"), &["title", "text"])));
                if !s(section.get("buttonText"), 2_000).is_empty() {
                    button(&mut props, section.get("buttonText"));
                }
                tone_of(&mut props, section.get("tone"));
                json!({ "type": "steps", "props": props })
            }
            "pricing" => {
                let mut props = words(&["eyebrow", "title", "intro"]);
                let plans: Vec<Value> = items(section.get("plans"), &["name", "price", "period", "description", "features", "badge", "buttonText"])
                    .into_iter()
                    .map(|plan| {
                        let mut plan = plan.as_object().cloned().unwrap_or_default();
                        if !goal.href.is_empty() {
                            let text = plan.get("buttonText").cloned().unwrap_or_else(|| json!(goal.label));
                            plan.insert("buttonText".into(), text);
                            plan.insert("buttonHref".into(), json!(goal.href));
                        }
                        Value::Object(plan)
                    })
                    .collect();
                props.insert("plans".into(), json!(plans));
                tone_of(&mut props, section.get("tone"));
                json!({ "type": "pricing", "props": props })
            }
            "guarantee" => {
                let mut props = words(&["title", "text", "badge"]);
                tone_of(&mut props, section.get("tone"));
                json!({ "type": "guarantee", "props": props })
            }
            _ => {
                let mut props = Map::new();
                if holds.is_some() {
                    put(&mut props, "id", json!(holder_id));
                }
                props.extend(words(&["title", "text", "note"]));
                if holds.is_none() {
                    button(&mut props, section.get("buttonText"));
                }
                tone_of(&mut props, section.get("tone"));
                let mut node = Map::new();
                put(&mut node, "type", json!("cta"));
                put(&mut node, "props", Value::Object(props));
                if let Some(holds) = holds {
                    put(&mut node, "children", json!([holds]));
                }
                Value::Object(node)
            }
        };
        body.push(node);
    }
    body.push(footer);
    body
}
