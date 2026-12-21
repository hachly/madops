// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use madops_base_schema::{self as z, Schema};

use crate::js;

pub const TEMPLATE_TYPES: [&str; 24] = [
    "funnel",
    "website",
    "store",
    "webinar",
    "blog",
    "form",
    "survey",
    "quiz",
    "email",
    "social",
    "ad",
    "whatsapp",
    "snippet",
    "document",
    "invoice",
    "estimate",
    "project",
    "workflow",
    "dashboard",
    "review-widget",
    "certificate",
    "custom-object",
    "snapshot-starter",
    "page-starter",
];

pub const TEMPLATE_SOURCES: [&str; 3] = ["built-in", "saved", "shared-item"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum TemplatePreview {
    None,
    Text { text: String },
    Frame { url: String },
    Image { url: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedFrom {
    pub by: Option<String>,
    pub from: Option<String>,
}

fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(d).map(Some)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateCard {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub name: String,
    pub description: Option<String>,
    pub category: Option<String>,
    pub tags: Vec<String>,
    pub source: String,
    pub updated_at: Option<String>,
    pub preview: TemplatePreview,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub saved: Option<Option<SavedFrom>>,
}

pub const PREVIEW_TEXT_MAX: usize = 280;
pub const TEMPLATE_PAGE_SIZE: usize = 500;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateListInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

pub const TEMPLATE_LIST_INPUT_DESCRIPTIONS: [(&str, &str); 4] = [
    ("query", "Words in the template's name or description."),
    ("category", "One category, as cards name it."),
    ("source", "built-in (ours), saved (made here) or shared-item (the Account's)."),
    ("cursor", "nextCursor of the page before."),
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateCards {
    pub cards: Vec<TemplateCard>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateCardsPage {
    pub cards: Vec<TemplateCard>,
    pub next_cursor: Option<String>,
}

pub fn collapse_spaces(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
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

pub fn text_preview(text: Option<&str>) -> TemplatePreview {
    let collapsed = collapse_spaces(text.unwrap_or(""));
    let words = js::trim(&collapsed);
    if words.is_empty() {
        return TemplatePreview::None;
    }
    let text = if js::len16(words) > PREVIEW_TEXT_MAX { format!("{}…", js::slice(words, 0, Some(279))) } else { words.to_owned() };
    TemplatePreview::Text { text }
}

pub fn card_matches(card: &TemplateCard, query: Option<&str>, category: Option<&str>, source: Option<&str>) -> bool {
    if let Some(s) = source
        && card.source != s
    {
        return false;
    }
    if let Some(c) = category {
        match &card.category {
            Some(own) if own.to_lowercase() == c.to_lowercase() => {}
            _ => return false,
        }
    }
    let words = query_words(query);
    if words.is_empty() {
        return true;
    }
    let preview = match &card.preview {
        TemplatePreview::Text { text } => text.as_str(),
        _ => "",
    };
    let text = [card.name.as_str(), card.description.as_deref().unwrap_or(""), preview].join(" ").to_lowercase();
    words.iter().all(|w| text.contains(w.as_str()))
}

pub fn query_words(query: Option<&str>) -> Vec<String> {
    query.unwrap_or("").to_lowercase().split(js::is_space).filter(|w| !w.is_empty()).map(str::to_owned).collect()
}

pub fn query_words_sql(expression: &str, param: usize) -> String {
    format!("NOT EXISTS (SELECT 1 FROM unnest(${param}::text[]) AS word WHERE strpos(lower({expression}), word) = 0)")
}

pub fn keyset_cursor(values: &[String]) -> String {
    js::stringify(&Value::Array(values.iter().cloned().map(Value::String).collect()))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Keyset {
    Values(Vec<String>),
    Problem(&'static str),
}

pub const KEYSET_PROBLEM: &str = "That cursor is not one this list gave: pass nextCursor from its last page, or leave it out for the first.";

pub fn keyset_of(cursor: Option<&str>, count: usize) -> Option<Keyset> {
    let cursor = cursor.filter(|c| !c.is_empty())?;
    let parsed: Option<Value> = serde_json::from_str(cursor).ok();
    let values = parsed.as_ref().and_then(Value::as_array).filter(|a| a.len() == count && a.iter().all(Value::is_string));
    Some(match values {
        Some(a) => Keyset::Values(a.iter().map(|v| v.as_str().unwrap_or("").to_owned()).collect()),
        None => Keyset::Problem(KEYSET_PROBLEM),
    })
}

pub fn matching_cards(cards: &[TemplateCard], query: Option<&str>, category: Option<&str>, source: Option<&str>) -> Vec<TemplateCard> {
    cards.iter().filter(|c| card_matches(c, query, category, source)).cloned().collect()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TemplateList {
    pub tool: &'static str,
    pub input: Option<(&'static str, &'static str)>,
}

const fn list(tool: &'static str, kind: Option<&'static str>) -> TemplateList {
    TemplateList { tool, input: match kind { Some(k) => Some(("type", k)), None => None } }
}

pub const TEMPLATE_LISTS: [(&str, TemplateList); 24] = [
    ("funnel", list("sites.templates.list", Some("funnel"))),
    ("website", list("sites.templates.list", Some("website"))),
    ("store", list("sites.templates.list", Some("store"))),
    ("webinar", list("sites.templates.list", Some("webinar"))),
    ("blog", list("sites.templates.list", Some("blog"))),
    ("form", list("sites.templates.list", Some("form"))),
    ("survey", list("sites.templates.list", Some("survey"))),
    ("quiz", list("sites.templates.list", Some("quiz"))),
    ("email", list("email-templates.list", None)),
    ("social", list("campaign-templates.list", None)),
    ("ad", list("ad-templates.list", None)),
    ("whatsapp", list("whatsapp-templates.list", None)),
    ("snippet", list("conversations.snippets.list", None)),
    ("document", list("payments.documents.templates.list", None)),
    ("invoice", list("payments.invoice-templates.list", Some("invoice"))),
    ("estimate", list("payments.invoice-templates.list", Some("estimate"))),
    ("project", list("projects.templates.list", None)),
    ("workflow", list("workflows.recipes.list", None)),
    ("dashboard", list("dashboard-templates.list", None)),
    ("review-widget", list("review-widgets.templates.list", None)),
    ("certificate", list("memberships.certificates.templates.list", None)),
    ("custom-object", list("custom-objects.templates.list", None)),
    ("snapshot-starter", list("snapshots.starters.list", None)),
    ("page-starter", list("builder.starters.list", None)),
];

pub fn template_list_tools() -> Vec<&'static str> {
    let mut out: Vec<&'static str> = Vec::new();
    for (_, l) in &TEMPLATE_LISTS {
        if !out.contains(&l.tool) {
            out.push(l.tool);
        }
    }
    out
}

pub fn template_type_schema() -> Schema {
    z::enumeration(&TEMPLATE_TYPES)
}

pub fn template_preview() -> Schema {
    z::discriminated_union(
        "kind",
        vec![
            z::object([("kind", z::literal("none"))]),
            z::object([("kind", z::literal("text")), ("text", z::string())]),
            z::object([("kind", z::literal("frame")), ("url", z::string())]),
            z::object([("kind", z::literal("image")), ("url", z::string())]),
        ],
    )
}

pub fn template_card() -> Schema {
    z::object([
        ("id", z::string()),
        ("type", template_type_schema()),
        ("name", z::string()),
        ("description", z::string().nullable()),
        ("category", z::string().nullable()),
        ("tags", z::array(z::string())),
        ("source", z::enumeration(&TEMPLATE_SOURCES)),
        ("updatedAt", z::string().nullable()),
        ("preview", template_preview()),
        ("saved", z::object([("by", z::string().nullable()), ("from", z::string().nullable())]).nullable().optional()),
    ])
}

fn described(key: &str, schema: Schema) -> Schema {
    let text = TEMPLATE_LIST_INPUT_DESCRIPTIONS.iter().find(|(k, _)| *k == key).map_or("", |(_, d)| *d);
    schema.describe(text)
}

pub fn template_list_input() -> Schema {
    z::object([
        ("query", described("query", z::string().trim().max(200).optional())),
        ("category", described("category", z::string().trim().min(1).max(100).optional())),
        ("source", described("source", z::enumeration(&TEMPLATE_SOURCES).optional())),
        ("cursor", described("cursor", z::string().max(1000).optional())),
    ])
}

pub fn template_list_input_with<'a, I: IntoIterator<Item = (&'a str, Schema)>>(own: I) -> Schema {
    let list = template_list_input();
    let shape: Vec<(String, Schema)> = list.shape().map(<[(String, Schema)]>::to_vec).unwrap_or_default();
    z::object(own).extend(shape.iter().map(|(key, schema)| (key.as_str(), schema.clone())))
}

pub fn template_cards() -> Schema {
    z::object([("cards", z::array(template_card()))])
}

pub fn template_cards_page() -> Schema {
    z::object([("cards", z::array(template_card())), ("nextCursor", z::string().nullable())])
}
