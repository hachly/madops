// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;
use std::sync::LazyLock;

use madops_base_core::error::Error;
use madops_base_core::json::JsonObject;
use madops_base_schema::{self as z, JsRegex, Schema, js_trim};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;

use super::prose::{fillables_in, prose_problem};

pub const FORMAT_VERSION: i64 = 1;
pub const SUPPORTED_VERSIONS: [i64; 1] = [1];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Web,
    Email,
    Print,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Web => "web",
            Self::Email => "email",
            Self::Print => "print",
        }
    }

    pub fn set_name(self) -> &'static str {
        match self {
            Self::Web => "web",
            Self::Email => "email-safe",
            Self::Print => "print-safe",
        }
    }
}

pub const KINDS: [Kind; 3] = [Kind::Web, Kind::Email, Kind::Print];

pub fn kind_schema() -> Schema {
    z::enumeration(&["web", "email", "print"])
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Component {
    #[serde(rename = "type")]
    pub type_: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub props: Option<JsonObject>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub children: Option<Vec<Component>>,
}

static COMPONENT: LazyLock<Schema> = LazyLock::new(|| {
    z::lazy(|| z::object([("type", z::string().min(1)), ("props", z::record(z::string(), z::unknown()).optional()), ("children", z::array(component_schema()).optional())]))
});

pub fn component_schema() -> Schema {
    COMPONENT.clone()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Document {
    pub format: i64,
    pub kind: Kind,
    pub body: Vec<Component>,
}

pub fn document_schema() -> Schema {
    z::object([("format", z::number().int()), ("kind", kind_schema()), ("body", z::array(component_schema()))])
}

pub const TOKENS: [&str; 7] = ["colour.primary", "colour.accent", "colour.background", "colour.text", "font.body", "font.heading", "logo"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PropType {
    Text,
    RichText,
    Url,
    Colour,
    Number,
    Boolean,
    Choice,
    Image,
    MergePath,
    Html,
    List,
    Font,
    Prose,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ListFieldType {
    Text,
    Url,
    Image,
}

impl ListFieldType {
    fn prop_type(self) -> PropType {
        match self {
            Self::Text => PropType::Text,
            Self::Url => PropType::Url,
            Self::Image => PropType::Image,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListField {
    pub name: String,
    #[serde(rename = "type")]
    pub type_: ListFieldType,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PropSpec {
    pub name: String,
    #[serde(rename = "type")]
    pub type_: PropType,
    pub required: bool,
    pub token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choices: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<ListField>>,
}

impl PropSpec {
    pub fn of(name: impl Into<String>, type_: PropType) -> Self {
        Self { name: name.into(), type_, required: false, token: None, choices: None, fields: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComponentSpec {
    #[serde(rename = "type")]
    pub type_: String,
    pub title: String,
    pub props: Vec<PropSpec>,
    pub children: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_only: Option<bool>,
}

const LIST_ITEMS: usize = 50;
const LIST_TEXT: usize = 5_000;

fn p(name: &str, type_: PropType, required: bool, token: Option<&str>, choices: Option<&[&str]>) -> PropSpec {
    PropSpec { name: name.into(), type_, required, token: token.map(str::to_owned), choices: choices.map(|c| c.iter().map(|s| (*s).to_owned()).collect()), fields: None }
}

fn opt(name: &str, type_: PropType) -> PropSpec {
    p(name, type_, false, None, None)
}

fn spec(type_: &str, title: &str, props: Vec<PropSpec>, children: bool) -> ComponentSpec {
    ComponentSpec { type_: type_.into(), title: title.into(), props, children, top_only: None }
}

fn list(name: &str, fields: &[(&str, ListFieldType)]) -> PropSpec {
    PropSpec { fields: Some(fields.iter().map(|(n, t)| ListField { name: (*n).into(), type_: *t }).collect()), ..p(name, PropType::List, true, None, None) }
}

const ALIGN: [&str; 3] = ["left", "center", "right"];
pub const SECTION_ROLES: [&str; 4] = ["header", "main", "footer", "aside"];
pub const EMAIL_SHOW: [&str; 2] = ["desktop", "phone"];

fn email_block(spec: ComponentSpec, padding: bool) -> ComponentSpec {
    let mut props = spec.props.clone();
    if padding {
        props.push(opt("padding", PropType::Number));
    }
    if !spec.props.iter().any(|x| x.name == "show") {
        props.push(p("show", PropType::Choice, false, None, Some(&EMAIL_SHOW)));
    }
    ComponentSpec { props, ..spec }
}

fn component_sets() -> [Vec<ComponentSpec>; 3] {
    use PropType::*;
    let align = || p("align", Choice, false, None, Some(&ALIGN));
    let section = spec("section", "Section", vec![p("background", Colour, false, Some("colour.background"), None), opt("padding", Number), p("role", Choice, false, None, Some(&SECTION_ROLES))], true);
    let columns = spec("columns", "Columns", vec![opt("gap", Number)], true);
    let column = spec("column", "Column", vec![opt("width", Number)], true);
    let heading = spec("heading", "Heading", vec![p("text", Text, true, None, None), opt("level", Number), p("colour", Colour, false, Some("colour.text"), None), p("font", Font, false, Some("font.heading"), None), align()], false);
    let text = spec("text", "Text", vec![p("text", RichText, true, None, None), p("colour", Colour, false, Some("colour.text"), None), p("font", Font, false, Some("font.body"), None), align()], false);
    let image = spec("image", "Image", vec![p("src", Image, true, None, None), opt("alt", Text), opt("width", Number), opt("href", Url)], false);
    let button = spec("button", "Button", vec![p("text", Text, true, None, None), p("href", Url, true, None, None), p("background", Colour, false, Some("colour.primary"), None), opt("colour", Colour), align()], false);
    let divider = spec("divider", "Divider", vec![p("colour", Colour, false, Some("colour.accent"), None)], false);
    let spacer = spec("spacer", "Spacer", vec![opt("height", Number)], false);
    let html = spec("html", "Custom HTML", vec![p("html", Html, true, None, None)], false);
    let marks = || opt("marks", Boolean);
    let logo = spec("logo", "Logo", vec![opt("src", Image), opt("alt", Text), opt("width", Number), opt("href", Url), align()], false);
    let video = spec("video-link", "Video", vec![p("href", Url, true, None, None), p("src", Image, true, None, None), opt("alt", Text), opt("label", Text), opt("width", Number), p("background", Colour, false, Some("colour.primary"), None)], false);
    let products = spec(
        "products",
        "Products",
        vec![
            list("items", &[("name", ListFieldType::Text), ("description", ListFieldType::Text), ("price", ListFieldType::Text), ("src", ListFieldType::Image), ("href", ListFieldType::Url)]),
            p("columns", Choice, false, None, Some(&["2", "3", "1"])),
            opt("button", Text),
            p("background", Colour, false, Some("colour.primary"), None),
            p("colour", Colour, false, Some("colour.text"), None),
            align(),
        ],
        false,
    );
    let review = spec(
        "review",
        "Review link",
        vec![opt("text", Text), opt("button", Text), p("href", Url, true, None, None), opt("stars", Boolean), p("background", Colour, false, Some("colour.primary"), None), p("colour", Colour, false, Some("colour.text"), None), align()],
        false,
    );
    let faq = spec("faq", "Questions and answers", vec![list("items", &[("question", ListFieldType::Text), ("answer", ListFieldType::Text)]), p("colour", Colour, false, Some("colour.text"), None)], false);
    let web = vec![
        section.clone(),
        spec("container", "Container", vec![opt("width", Number)], true),
        columns.clone(),
        column.clone(),
        heading.clone(),
        text.clone(),
        image.clone(),
        button.clone(),
        divider.clone(),
        spacer.clone(),
        html.clone(),
    ];
    let mut text_marks = text.clone();
    text_marks.props.push(marks());
    let email = vec![
        email_block(section.clone(), false),
        columns.clone(),
        column.clone(),
        email_block(heading.clone(), true),
        email_block(text_marks, true),
        email_block(image.clone(), true),
        email_block(button, true),
        email_block(divider.clone(), true),
        email_block(spacer.clone(), false),
        email_block(spec("social", "Social links", vec![opt("links", List)], false), true),
        email_block(spec("footer", "Footer", vec![opt("text", RichText), marks()], false), true),
        email_block(html, true),
        email_block(logo, true),
        email_block(video, true),
        email_block(products, true),
        email_block(review, true),
        email_block(faq, true),
    ];
    let top = |type_: &str, title: &str| ComponentSpec { top_only: Some(true), ..spec(type_, title, Vec::new(), true) };
    let print = vec![
        top("page-header", "Page header"),
        top("page-footer", "Page footer"),
        spec("page-break", "Page break", Vec::new(), false),
        spec("page-number", "Page number", Vec::new(), false),
        section,
        columns,
        column,
        heading,
        text,
        ComponentSpec { props: vec![p("src", Image, true, None, None), opt("alt", Text), opt("width", Number)], ..image },
        divider,
        spacer,
        spec("line-items", "Line items", vec![opt("source", Text)], false),
        spec("totals", "Totals", vec![opt("source", Text)], false),
        spec("field", "Record field", vec![p("path", MergePath, true, None, None), opt("label", Text)], false),
        spec("signature", "Signature", vec![opt("signer", Text)], false),
        spec("initials", "Initials", vec![opt("signer", Text)], false),
        spec("signed-date", "Date signed", vec![opt("signer", Text)], false),
        spec("prose", "Document", vec![p("doc", Prose, true, None, None)], false),
    ];
    [web, email, print]
}

pub static COMPONENT_SETS: LazyLock<[Vec<ComponentSpec>; 3]> = LazyLock::new(component_sets);

pub fn component_set(kind: Kind) -> &'static [ComponentSpec] {
    let at = KINDS.iter().position(|k| *k == kind).unwrap_or(0);
    &COMPONENT_SETS[at]
}

pub fn component_spec(kind: Kind, type_: &str) -> Option<&'static ComponentSpec> {
    component_set(kind).iter().find(|one| one.type_ == type_)
}

pub const MAX_DEPTH: usize = 24;
pub const MAX_COMPONENTS: usize = 5_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Problem {
    pub path: String,
    pub message: String,
}

fn problem(path: impl Into<String>, message: impl Into<String>) -> Problem {
    Problem { path: path.into(), message: message.into() }
}

static HEX: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::with_flags("^#(?:[0-9a-f]{3}|[0-9a-f]{6})$", "i"));
static FONT_FAMILY: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new("^[A-Za-z0-9][A-Za-z0-9 ,'-]{0,199}$"));
static MERGE: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new(r"\{\{[^{}]+\}\}"));
static PLACE: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new("^#[A-Za-z0-9_:-]{1,64}$"));
static SITE_PATH: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new(r"^\/(?:[a-z0-9][a-z0-9._~-]*(?:\/[a-z0-9][a-z0-9._~-]*)*)?$"));
static DATA_IMAGE: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::with_flags(r"^data:image\/(png|jpeg|gif|webp);base64,", "i"));
static SITE_ASSET: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new(r#"^\/assets\/[^\s"'<>\\?#]+$"#));

pub const STYLE_TYPES: [PropType; 5] = [PropType::Colour, PropType::Font, PropType::Number, PropType::Choice, PropType::Boolean];

pub(crate) fn is_hex_colour(text: &str) -> bool {
    HEX.test(js_trim(text))
}

pub(crate) fn is_font_family(text: &str) -> bool {
    FONT_FAMILY.test(js_trim(text))
}

fn in_range(value: &Value) -> bool {
    value.as_f64().is_some_and(|n| n.is_finite() && (0.0..=10_000.0).contains(&n))
}

fn chosen(choices: Option<&[String]>, value: &Value) -> bool {
    value.as_str().is_some_and(|v| choices.unwrap_or(&[]).iter().any(|c| c == v))
}

pub fn style_safe(type_: PropType, choices: Option<&[String]>, value: &Value) -> bool {
    match type_ {
        PropType::Colour => value.as_str().is_some_and(is_hex_colour),
        PropType::Font => value.as_str().is_some_and(is_font_family),
        PropType::Number => value.is_number() && in_range(value),
        PropType::Choice => chosen(choices, value),
        PropType::Boolean => value.is_boolean(),
        _ => true,
    }
}

pub fn token_ref(value: &Value) -> Option<String> {
    value.as_object()?.get("token")?.as_str().map(str::to_owned)
}

fn is_blank(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::String(text)) => js_trim(text).is_empty(),
        _ => false,
    }
}

pub(crate) fn url_problem(value: &str, schemes: &[&str]) -> Option<String> {
    if MERGE.test(value) {
        return None;
    }
    let listed = schemes.iter().map(|s| format!("{s}:")).collect::<Vec<_>>().join(" or ");
    let Ok(url) = Url::parse(js_trim(value)) else {
        return Some(format!("\"{value}\" is not a full address: write it starting with {listed}."));
    };
    let scheme = url.scheme();
    if !schemes.contains(&scheme) {
        return Some(format!("\"{value}\" uses {scheme}:, which is not allowed here: use {listed}."));
    }
    None
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PropRules {
    pub tokens: Vec<String>,
    pub site_links: bool,
    pub html_bytes: Option<usize>,
}

fn site_link_problem(value: &str) -> Option<Option<String>> {
    let trimmed = js_trim(value);
    if trimmed.starts_with('#') {
        return Some((!PLACE.test(trimmed)).then(|| format!("\"{value}\" is not a place on the page: write # and a name, such as #form.")));
    }
    if trimmed.starts_with('/') {
        let path = trimmed.split(['?', '#']).next().unwrap_or("");
        return Some((!SITE_PATH.test(path)).then(|| format!("\"{value}\" is not an address on this site: use lower-case words joined by slashes, such as /pricing.")));
    }
    None
}

fn js_length(text: &str) -> usize {
    text.encode_utf16().count()
}

pub fn prop_problem(spec: &PropSpec, value: &Value, kind: Kind, rules: &PropRules) -> Result<Option<String>, Error> {
    if let Some(token) = token_ref(value) {
        let known: Vec<&str> = TOKENS.iter().copied().chain(rules.tokens.iter().map(String::as_str)).collect();
        if !known.contains(&token.as_str()) {
            let mut unique: Vec<&str> = Vec::new();
            for name in known {
                if !unique.contains(&name) {
                    unique.push(name);
                }
            }
            return Ok(Some(format!("There is no design token \"{token}\". The tokens are: {}.", unique.join(", "))));
        }
        return Ok(None);
    }
    let name = &spec.name;
    let found = match spec.type_ {
        PropType::Text | PropType::RichText | PropType::MergePath => (!value.is_string()).then(|| format!("{name} must be text.")),
        PropType::Html => match value.as_str() {
            None => Some(format!("{name} must be text.")),
            Some(html) => match rules.html_bytes {
                Some(limit) if html.len() > limit => Some(format!("A custom HTML block holds at most {} KB; this one is {} KB.", (limit as f64 / 1024.0).round() as i64, html.len().div_ceil(1024))),
                _ => None,
            },
        },
        PropType::Font => (!style_safe(PropType::Font, None, value)).then(|| format!("{name} must be a list of font names, such as \"Georgia, serif\".")),
        PropType::Url => match value.as_str() {
            None => Some(format!("{name} must be a link.")),
            Some(link) => {
                let on_site = if rules.site_links && !MERGE.test(link) { site_link_problem(link) } else { None };
                match on_site {
                    Some(found) => found,
                    None if rules.site_links && !MERGE.test(link) && Url::parse(js_trim(link)).is_err() => {
                        Some(format!("\"{link}\" is not a link: write a full address starting with https://, or an address on the site such as /pricing."))
                    }
                    None => url_problem(link, &["http", "https", "mailto", "tel"]),
                }
            }
        },
        PropType::Image => match value.as_str() {
            None => Some(format!("{name} must be an image's address.")),
            Some(src) => image_problem(src, rules),
        },
        PropType::Colour => (!value.as_str().is_some_and(is_hex_colour)).then(|| format!("{name} must be a colour such as #0a7f3f, or a design token.")),
        PropType::Number => (!(value.is_number() && in_range(value))).then(|| format!("{name} must be a number from 0 to 10000.")),
        PropType::Boolean => (!value.is_boolean()).then(|| format!("{name} must be true or false.")),
        PropType::Choice => (!chosen(spec.choices.as_deref(), value)).then(|| format!("{name} must be one of: {}.", spec.choices.as_deref().unwrap_or(&[]).join(", "))),
        PropType::Prose => prose_problem(value)?,
        PropType::List => return list_problem(spec, value, kind, rules),
    };
    Ok(found)
}

fn image_problem(src: &str, rules: &PropRules) -> Option<String> {
    let trimmed = js_trim(src);
    if trimmed.to_lowercase().starts_with("data:") {
        return (!DATA_IMAGE.test(trimmed)).then(|| "An image given in the document must be a PNG, JPEG, GIF or WebP in base64.".to_owned());
    }
    if rules.site_links && !MERGE.test(src) {
        if trimmed.starts_with("assets/") {
            return Some(format!("\"{src}\" is a file of this site: write it from the site's root, /{trimmed}."));
        }
        if trimmed.starts_with("/assets/") {
            return (!SITE_ASSET.test(trimmed)).then(|| format!("\"{src}\" is not a file's address on this site: write /assets/ and the file's path."));
        }
    }
    url_problem(src, &["https", "http"])
}

fn list_problem(spec: &PropSpec, value: &Value, kind: Kind, rules: &PropRules) -> Result<Option<String>, Error> {
    let name = &spec.name;
    let Some(items) = value.as_array() else {
        return Ok(Some(format!("{name} must be a list.")));
    };
    let Some(fields) = spec.fields.as_deref() else {
        return Ok(None);
    };
    if items.len() > LIST_ITEMS {
        return Ok(Some(format!("{name} holds at most {LIST_ITEMS} items.")));
    }
    let mut names: Vec<&str> = Vec::new();
    for field in fields {
        if !names.contains(&field.name.as_str()) {
            names.push(&field.name);
        }
    }
    let type_of = |field: &str| fields.iter().rev().find(|f| f.name == field).map(|f| f.type_);
    for (i, item) in items.iter().enumerate() {
        let Some(item) = item.as_object() else {
            return Ok(Some(format!("{name}'s item {} must be an object of {}.", i + 1, names.join(", "))));
        };
        for key in madops_base_core::js::js_keys(item) {
            let field = &item[key];
            let Some(type_) = type_of(key) else {
                return Ok(Some(format!("{name}'s items have no field \"{key}\": they take {}.", names.join(", "))));
            };
            if field.is_null() || field.as_str() == Some("") {
                continue;
            }
            let Some(text) = field.as_str() else {
                return Ok(Some(format!("{name}'s item {} {key} must be text.", i + 1)));
            };
            if js_length(text) > LIST_TEXT {
                return Ok(Some(format!("{name}'s item {} {key} holds at most {LIST_TEXT} characters.", i + 1)));
            }
            if type_ != ListFieldType::Text {
                let inner = PropSpec::of(format!("{name}'s item {} {key}", i + 1), type_.prop_type());
                if let Some(found) = prop_problem(&inner, field, kind, rules)? {
                    return Ok(Some(found));
                }
            }
        }
    }
    Ok(None)
}

fn other_set_of(kind: Kind, type_: &str) -> Option<Kind> {
    KINDS.into_iter().find(|other| *other != kind && component_spec(*other, type_).is_some())
}

struct Walk<'a> {
    kind: Kind,
    count: usize,
    problems: &'a mut Vec<Problem>,
}

impl Walk<'_> {
    fn walk(&mut self, components: &[Component], path: &str, depth: usize) -> Result<(), Error> {
        for (i, component) in components.iter().enumerate() {
            let at = format!("{path}.{i}");
            self.count += 1;
            if self.count == MAX_COMPONENTS + 1 {
                self.problems.push(problem(at.clone(), format!("A document holds at most {MAX_COMPONENTS} components.")));
            }
            if self.count > MAX_COMPONENTS {
                continue;
            }
            let Some(spec) = component_spec(self.kind, &component.type_) else {
                let message = match other_set_of(self.kind, &component.type_) {
                    None => format!(
                        "No component set has a \"{}\". The {} components are: {}.",
                        component.type_,
                        self.kind.set_name(),
                        component_set(self.kind).iter().map(|c| c.type_.as_str()).collect::<Vec<_>>().join(", ")
                    ),
                    Some(other) => format!("A \"{}\" is not {}: it belongs to the {} set, for {} documents.", component.type_, self.kind.set_name(), other.set_name(), other.as_str()),
                };
                self.problems.push(problem(format!("{at}.type"), message));
                continue;
            };
            if spec.top_only == Some(true) && depth > 0 {
                self.problems.push(problem(format!("{at}.type"), format!("A {} sits at the top of the document, not inside another component.", spec.title.to_lowercase())));
            }
            let empty = JsonObject::new();
            let props = component.props.as_ref().unwrap_or(&empty);
            for prop in &spec.props {
                let value = props.get(&prop.name);
                if is_blank(value) {
                    if prop.required {
                        let what = if prop.name == "href" { "a link".to_owned() } else { format!("its {}", prop.name) };
                        self.problems.push(problem(format!("{at}.props.{}", prop.name), format!("A {} needs {what}.", spec.title.to_lowercase())));
                    }
                    continue;
                }
                if let Some(found) = prop_problem(prop, value.unwrap_or(&Value::Null), self.kind, &PropRules::default())? {
                    self.problems.push(problem(format!("{at}.props.{}", prop.name), found));
                }
            }
            if let Some(children) = component.children.as_deref().filter(|c| !c.is_empty()) {
                if !spec.children {
                    self.problems.push(problem(format!("{at}.children"), format!("A {} holds no other components.", spec.title.to_lowercase())));
                } else if depth + 1 >= MAX_DEPTH {
                    self.problems.push(problem(format!("{at}.children"), format!("Components nest at most {MAX_DEPTH} deep.")));
                } else {
                    self.walk(children, &format!("{at}.children"), depth + 1)?;
                }
            }
        }
        Ok(())
    }
}

struct Placed<'a> {
    component: &'a Component,
    top: bool,
    in_part: bool,
}

fn collect<'a>(list: &'a [Component], top: bool, in_part: bool, all: &mut Vec<Placed<'a>>) {
    for component in list {
        all.push(Placed { component, top, in_part });
        collect(component.children.as_deref().unwrap_or(&[]), false, in_part || component.type_ == "page-header" || component.type_ == "page-footer", all);
    }
}

pub fn check_document(document: &Document, base: &str, expected: Option<Kind>) -> Result<Vec<Problem>, Error> {
    let mut problems: Vec<Problem> = Vec::new();
    if !SUPPORTED_VERSIONS.contains(&document.format) {
        let versions = SUPPORTED_VERSIONS.iter().map(i64::to_string).collect::<Vec<_>>().join(", ");
        problems.push(problem(format!("{base}.format"), format!("There is no page format version {}. The versions there are: {versions}.", document.format)));
    }
    if let Some(expected) = expected
        && document.kind != expected
    {
        problems.push(problem(format!("{base}.kind"), format!("This is a {} project, so its pages are {} documents, not {}.", expected.as_str(), expected.as_str(), document.kind.as_str())));
    }
    let kind = expected.unwrap_or(document.kind);
    Walk { kind, count: 0, problems: &mut problems }.walk(&document.body, &format!("{base}.body"), 0)?;
    if kind == Kind::Print {
        let mut all: Vec<Placed<'_>> = Vec::new();
        collect(&document.body, true, false, &mut all);
        if all.iter().any(|x| x.component.type_ == "prose") {
            let proses: Vec<&Placed<'_>> = all.iter().filter(|x| x.component.type_ == "prose").collect();
            if proses.len() > 1 || !proses.first().is_some_and(|x| x.top) {
                problems.push(problem(format!("{base}.body"), "A written document has one prose component, at the top of its body: put everything in it."));
            }
            let others: Vec<&str> = document.body.iter().map(|c| c.type_.as_str()).filter(|t| *t != "prose" && *t != "page-header" && *t != "page-footer").collect();
            if !others.is_empty() {
                problems.push(problem(
                    format!("{base}.body"),
                    format!("A written document holds its page header and footer beside its prose component, and nothing else: move the {} into the prose.", others.join(", ")),
                ));
            }
            const SIGNED: [&str; 6] = ["signature", "initials", "signed-date", "line-items", "totals", "field"];
            let mut in_parts: Vec<&str> = Vec::new();
            for x in all.iter().filter(|x| x.in_part && SIGNED.contains(&x.component.type_.as_str())) {
                if !in_parts.contains(&x.component.type_.as_str()) {
                    in_parts.push(&x.component.type_);
                }
            }
            if !in_parts.is_empty() {
                problems.push(problem(format!("{base}.body"), format!("A written document's page header and footer hold no {}: put them in the prose.", in_parts.join(", "))));
            }
        }
    }
    if kind == Kind::Print {
        let body = serde_json::to_value(&document.body).map_err(|e| Error::other(e.to_string()))?;
        let mut seen: BTreeSet<String> = BTreeSet::new();
        for f in fillables_in(&body) {
            if seen.contains(&f.id) {
                problems.push(problem(format!("{base}.body"), format!("Two fields share the id \"{}\"; each field needs its own.", f.id)));
            }
            seen.insert(f.id);
        }
    }
    Ok(problems)
}

pub fn check_styles(tokens: &JsonObject, base: &str) -> Vec<Problem> {
    let mut problems = Vec::new();
    for name in madops_base_core::js::js_keys(tokens) {
        let value = tokens[name].as_str().unwrap_or("");
        let at = format!("{base}.{name}");
        if !TOKENS.contains(&name.as_str()) {
            problems.push(problem(at, format!("There is no design token \"{name}\". The tokens are: {}.", TOKENS.join(", "))));
        } else if name.starts_with("colour.") && !is_hex_colour(value) {
            problems.push(problem(at, format!("{name} must be a colour such as #0a7f3f.")));
        } else if name.starts_with("font.") && !is_font_family(value) {
            problems.push(problem(at, format!("{name} must be a list of font names, such as \"Georgia, serif\".")));
        } else if name == "logo" && url_problem(value, &["https", "http"]).is_some() {
            problems.push(problem(at, "logo must be the address of an image, starting with https://."));
        }
    }
    problems
}
