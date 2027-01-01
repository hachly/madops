// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;

use madops_base::shared::js;
use madops_base::shared::local_time::length_in_words;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::library::Library;
use crate::placeholders::placeholders_in;
use crate::tools::languages::LANGUAGE_CODES;

pub const PAGE_KINDS: [&str; 10] = ["opt-in", "sales", "webinar", "booking", "thank-you", "home", "services", "about", "contact", "landing"];
const BODY_BLOCKS: [&str; 11] = ["hero", "features", "feature-row", "testimonials", "stats", "logos", "steps", "faq", "pricing", "guarantee", "cta"];

pub fn is_kind(value: &Value) -> bool {
    value.as_str().is_some_and(|v| PAGE_KINDS.contains(&v))
}

fn purpose(kind: &str, first: bool) -> &'static str {
    match kind {
        "opt-in" => "Its visitor leaves their details to get what it offers.",
        "sales" => "Its visitor decides whether to buy.",
        "webinar" => "Its visitor saves their place.",
        "booking" if !first => "Its visitor has decided to come and picks a time; a few lines settle their last doubts.",
        "thank-you" => "Its visitor has just done what the page before asked: they see that it worked and what happens next.",
        "home" => "Its visitor is new, and works out whether this business is for them and what to do next.",
        "services" => "Its visitor looks for the one thing they need and what it includes.",
        "about" => "Its visitor decides whether to trust the people behind the business.",
        "contact" => "Its visitor wants to reach the business.",
        _ => "Its visitor, often from an ad, decides whether to do the one thing it asks.",
    }
}

#[derive(Clone, Debug)]
pub struct PageGoal {
    pub href: String,
    pub action: String,
    pub named: String,
    pub holds: Option<Value>,
    pub place: &'static str,
}

fn text() -> Value {
    json!({ "type": "string" })
}

fn said(description: &str) -> Value {
    json!({ "type": "string", "description": description })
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
    let tone = || json!({ "type": "string", "enum": library.tones, "description": "The section's background." });
    let block = |name: &str| json!({ "type": "string", "enum": [name] });
    let with_picture = |mut props: Vec<(&'static str, Value)>| {
        props.push(("imagePrompt", said("One photograph for the section, in a sentence or two, with no text or logos in it.")));
        props.push(("imageAlt", said("What the photograph shows, honestly.")));
        props
    };
    vec![
        shape(
            with_picture(vec![("block", block("hero")), ("eyebrow", text()), ("headline", text()), ("subheadline", text()), ("note", text()), ("layout", json!({ "type": "string", "enum": ["split", "centered", "cover"], "description": "split puts the photograph beside the words, cover behind them, centered shows none." })), ("tone", tone())]),
            &["block", "headline", "subheadline", "layout", "imagePrompt", "imageAlt"],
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
        shape(vec![("block", block("cta")), ("title", text()), ("text", text()), ("note", text()), ("tone", tone())], &["block", "title", "text"]),
    ]
}

pub fn sections_schema(library: &Library) -> Value {
    shape(
        vec![
            ("title", said("The page's title in search results.")),
            ("description", said("The line under it in search results.")),
            ("button", said("The words on the page's button, which also sits in a phone's menu bar. Empty when it has none.")),
            ("sections", list(json!({ "anyOf": block_shapes(library) }), 2, 14)),
        ],
        &["title", "description", "button", "sections"],
    )
}

pub type Section = Map<String, Value>;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Drafted {
    pub title: String,
    pub description: String,
    #[serde(default)]
    pub button: String,
    pub sections: Vec<Section>,
}

impl Drafted {
    pub fn button_words(&self) -> String {
        std::iter::once(self.button.clone()).chain(self.sections.iter().map(|s| cut(s.get("buttonText"), 60))).find(|words| !words.is_empty()).unwrap_or_default()
    }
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

pub fn gaps_of(page: &Drafted, asks: bool) -> Vec<String> {
    let mut gaps = Vec::new();
    if asks && page.button_words().is_empty() {
        gaps.push("the button has no words".to_owned());
    }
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

pub fn blanks_in(page: &Drafted) -> usize {
    fn blanks(value: &Value) -> usize {
        match value {
            Value::String(text) => placeholders_in(text).count(),
            Value::Array(items) => items.iter().map(blanks).sum(),
            Value::Object(items) => items.values().map(blanks).sum(),
            _ => 0,
        }
    }
    page.sections.iter().flat_map(|section| section.values()).map(blanks).sum()
}

pub const PAGE_SYSTEM: &str = "You write a web page for a small business, from what the business says about itself.

Think of the one person this page is for and what they need to know, in order, before they act. Each section answers one of those things with this business's own details, in the shape that suits it. They read nothing twice and nothing that any business in the trade could say, and the page ends once they know enough. They scan it on a phone, so headings carry the story and sentences are short. Write in the language of the description, or the one it asks for.

Every button on the page asks for the same action and says what happens: a verb and the result.

The owner publishes this under their name, so facts come only from the description. The page raises no question the description leaves open; where it can't work without a missing fact, such as the number to call, write a placeholder like [Your phone number]. A detail the description gives as a merge field, such as {{business.phone}}, stays that field in the page and in its links. Leave out testimonials, figures, logos, guarantees and people it doesn't mention.";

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
    pub sent: &'a [String],
}

fn sent_rule(sent: &[String]) -> String {
    let said = if sent.is_empty() { "Nothing is sent to visitors".to_owned() } else { format!("Visitors are sent only this: {}", sent.join("; ")) };
    format!("{said}. Promise no other email, text, call, download or reminder; what the business itself sells or does is no such promise.")
}

fn length_fact(minutes: i64) -> String {
    format!("A booked visit lasts {}, whatever the description says.", length_in_words(minutes))
}

pub fn page_brief(input: &PageBrief<'_>) -> String {
    let holds = input.goal.holds.as_ref().map(|holds| {
        let place = if input.goal.place == "hero" { "hero" } else { "closing cta" };
        if holds.get("type").and_then(Value::as_str) == Some("calendar") {
            format!("Its {place} shows the booking calendar.")
        } else {
            format!("Its {place} holds the form (name, email, phone), sent with the page's button.")
        }
    });
    let button = if input.goal.href.is_empty() { "This is the last step, so it has no button.".to_owned() } else { format!("Its button lets the visitor {}.", input.goal.action) };
    let pages = input.pages.iter().map(|p| format!("{} ({}, {})", p.title, p.path, p.kind)).collect::<Vec<_>>().join("; ");
    let mut lines = vec![format!("Write the page \"{}\" ({}) of the {} of {}. {} It opens with a hero.", input.title, input.path, input.kind_of_site, input.business, purpose(input.kind, input.path == "/"))];
    lines.extend(holds);
    lines.push(button);
    lines.push(format!("The {}'s pages: {pages}.", input.kind_of_site));
    lines.extend(input.minutes.map(length_fact));
    lines.push(sent_rule(input.sent));
    lines.push(format!("\nThe description:\n{}", input.prompt));
    lines.join("\n")
}

pub fn gaps_brief(page: &str, draft: &Value, gaps: &[String]) -> String {
    format!("{page}\n\nYour draft of this page is missing words: {}. Answer the whole page again with them written.\n{}", gaps.join("; "), js::stringify(draft))
}

pub const OUTLINE_SYSTEM: &str = "You plan websites and funnels for small businesses, from what the business says about itself. Every page you plan is written and published, so plan the pages this business's visitors need and no more.";

pub struct Outline<'a> {
    pub kind: &'a str,
    pub least: i64,
    pub most: i64,
    pub prompt: &'a str,
}

pub fn outline_brief(input: &Outline<'_>) -> String {
    let kind = input.kind;
    let count = if input.least == input.most { format!("It has {} pages.", input.most) } else { format!("It has at most {} pages; when the description says how many, that many.", input.most) };
    let shape = if kind == "funnel" {
        "A funnel is steps a visitor goes through in order, each leading to the next, and its last page thanks them.".to_owned()
    } else {
        format!("The first page is the home page. Buttons across the {kind} lead to its booking page, or to its contact page when it has none.")
    };
    format!("Plan a {kind} for this business. {count} {shape}\n\nThe description:\n{}", input.prompt)
}

pub fn outline_schema(input: &Outline<'_>, calendars: &[(String, String)]) -> Value {
    let kind = json!({ "type": "string", "enum": PAGE_KINDS, "description": "What the page is for. A booking page shows the booking calendar; a contact, opt-in or webinar page a form." });
    let page = shape(vec![("title", said("Its name in the menu.")), ("kind", kind), ("path", said("Its address, from its name, such as /about-us. The first page's is /."))], &["title", "kind", "path"]);
    let mut labels = shape(vec![("name", text()), ("email", text()), ("phone", text()), ("message", said("What they need help with.")), ("about", said("A little about them and what they want from this."))], &["name", "email", "phone", "message", "about"]);
    labels["description"] = json!("The labels of the form's fields, as its visitor reads them, in the language of the pages.");
    let mut properties = vec![
        ("name", said("What it is, in 2 to 6 plain words, as the owner's list of projects shows it.")),
        ("business", said("The business's own name as the description gives it, also when that is a merge field; without one, a few plain words for what it is.")),
        ("language", json!({ "type": "string", "enum": LANGUAGE_CODES.as_slice(), "description": "The language the pages are written in: the description's own, unless it asks for another." })),
        ("free", json!({ "type": "boolean", "description": "Whether the description offers the visit or session at no charge." })),
        ("minutes", json!({ "type": "integer", "description": "How many minutes the description says the visit lasts; 0 when it doesn't say." })),
        ("sends", {
            let mut sends = list(text(), 0, 8);
            sends["description"] = json!("Each message the description says a visitor is sent, with how it is sent, such as the guide by email. Empty when it names none.");
            sends
        }),
        ("formLabels", labels),
    ];
    let mut required = vec!["name", "business", "language", "free", "minutes", "sends", "formLabels"];
    if calendars.len() > 1 {
        let mut names: Vec<&str> = Vec::new();
        for (name, _) in calendars {
            if !names.contains(&name.as_str()) {
                names.push(name);
            }
        }
        let shown = calendars.iter().map(|(name, about)| format!("{} ({about})", js::json_string(name))).collect::<Vec<_>>().join(", ");
        properties.push(("calendar", json!({ "type": "string", "enum": names, "description": format!("The Calendar a booking page shows, the one whose name, length and price best fit what the description books: {shown}.") })));
        required.push("calendar");
    }
    properties.push(("pages", list(page, input.least, input.most)));
    required.push("pages");
    shape(properties, &required)
}

impl PageGoal {
    pub fn words(&self, page: &Drafted) -> String {
        let words = page.button_words();
        if words.is_empty() { self.named.clone() } else { words }
    }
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
    Some(Drafted { title: cut(value.get("title"), 120), description: cut(value.get("description"), 300), button: cut(value.get("button"), 60), sections })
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
        cta.insert("title".into(), json!(goal.words(page)));
        sections.push(cta);
    }
    if goal.href.is_empty() && goal.holds.is_none() {
        sections.retain(|s| block_of(s) != "cta");
    }
    Drafted { sections, ..page.clone() }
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
        out.insert("buttonText".into(), json!(if text.is_empty() { goal.words(page) } else { text }));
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
                            let text = plan.get("buttonText").cloned().unwrap_or_else(|| json!(goal.words(page)));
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
