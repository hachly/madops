// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

use madops_base::error::Error;
use madops_base::json::{JsonObject, stringify};
use madops_base::seams::pages::{Kind, MAX_COMPONENTS, MAX_DEPTH, PropRules, PropSpec, PropType, prop_problem, style_safe};
use madops_base::shared::js;

pub fn keys(map: &JsonObject) -> Vec<String> {
    madops_base::js::js_keys(map).into_iter().cloned().collect()
}
use madops_base::z::{self, JsRegex, PathItem, Schema};
use regex::Regex;
use serde::Serialize;
use serde_json::{Value, json};

use crate::components::{ComponentInfo, read_component};
use crate::drawing::Renderer;
use crate::jsjson::{js_parse, stringify_pretty};
use crate::library::{Library, library};
use crate::prop_labels::prop_label;
use crate::seo_files::{MAX_LLMS, MAX_ROBOTS, robots_problems};

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Problem {
    pub path: String,
    pub message: String,
}

impl Problem {
    pub fn new(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self { path: path.into(), message: message.into() }
    }
}

pub type Files = JsonObject;

pub const PROJECT_TYPES: [&str; 8] = ["website", "funnel", "store", "webinar", "blog", "form", "survey", "quiz"];
pub const SITE_TYPES: [&str; 3] = ["website", "funnel", "store"];

pub fn is_site(type_: &str) -> bool {
    SITE_TYPES.contains(&type_)
}

pub const MAX_FILES: usize = 500;
pub const MAX_PROJECT_BYTES: usize = 20_000_000;
pub const MAX_PAGE_BYTES: usize = 2_000_000;
pub const MAX_ASSET_BYTES: usize = 5_000_000;
pub const MAX_CODE_BYTES: usize = 256 * 1024;
pub const MAX_PAGES: usize = 200;

pub const SITE_FILE: &str = "site.json";
pub const STYLE_FILE: &str = "styles.json";

pub const UUID: &str = "[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}";
static PAGE_FILE: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"^pages/({UUID})\.json$")).expect("page file"));
static CONTENT_FILE: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"^content/([a-z]{{2}})/({UUID})\.json$")).expect("content file"));
static COMPONENT_FILE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^components/([A-Z][A-Za-z0-9]{0,63})\.(jsx|tsx)$").expect("component file"));
static ASSET_FILE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^assets/(?:[A-Za-z0-9][A-Za-z0-9._-]{0,99}/){0,8}[A-Za-z0-9][A-Za-z0-9._-]{0,99}$").expect("asset file"));
pub static SITE_PATH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^/(?:[a-z0-9][a-z0-9._~-]*(?:/[a-z0-9][a-z0-9._~-]*)*)?$").expect("site path"));

pub fn content_file_of(path: &str) -> Option<(String, String)> {
    let found = CONTENT_FILE.captures(path)?;
    Some((found[1].to_owned(), found[2].to_owned()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    Site,
    Style,
    Page,
    Component,
    Content,
    Asset,
}

impl FileKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Site => "site",
            Self::Style => "style",
            Self::Page => "page",
            Self::Component => "component",
            Self::Content => "content",
            Self::Asset => "asset",
        }
    }
}

pub fn file_kind(path: &str) -> Option<FileKind> {
    if path == SITE_FILE {
        return Some(FileKind::Site);
    }
    if path == STYLE_FILE {
        return Some(FileKind::Style);
    }
    if PAGE_FILE.is_match(path) {
        return Some(FileKind::Page);
    }
    if COMPONENT_FILE.is_match(path) {
        return Some(FileKind::Component);
    }
    if CONTENT_FILE.is_match(path) {
        return Some(FileKind::Content);
    }
    if ASSET_FILE.is_match(path) && !path.split('/').any(|part| part == ".." || part == ".") {
        return Some(FileKind::Asset);
    }
    None
}

pub fn page_path(id: &str) -> String {
    format!("pages/{id}.json")
}

pub fn page_id_of(path: &str) -> Option<String> {
    PAGE_FILE.captures(path).map(|found| found[1].to_owned())
}

pub fn component_path(name: &str, files: &Files) -> String {
    let tsx = format!("components/{name}.tsx");
    if files.contains_key(&tsx) { tsx } else { format!("components/{name}.jsx") }
}

pub fn content_path(language: &str, page_id: &str) -> String {
    format!("content/{language}/{page_id}.json")
}

pub const UPLOADED: &str = "static.upload";

pub fn visible_file(path: &str) -> bool {
    path != SITE_FILE && path != UPLOADED
}

pub const FILES_HELD: &str = "styles.json, pages/<page id>.json, components/<Name>.jsx, content/<language>/<page id>.json and assets/<path>";

pub fn file<'a>(files: &'a Files, path: &str) -> Option<&'a str> {
    files.get(path).and_then(Value::as_str)
}

static SITE_NODE: LazyLock<Schema> = LazyLock::new(|| z::lazy(|| z::object([("type", z::string().min(1)), ("props", z::record(z::string(), z::unknown()).optional()), ("children", z::array(site_node()).optional())])));

pub fn site_node() -> Schema {
    SITE_NODE.clone()
}

pub fn seo_schema() -> Schema {
    z::object([
        ("title", z::string().max(300).nullable().optional()),
        ("description", z::string().max(1000).nullable().optional()),
        ("image", z::string().max(2000).nullable().optional()),
        ("canonical", z::string().max(2000).nullable().optional()),
        ("noindex", z::boolean().optional()),
        ("nofollow", z::boolean().optional()),
    ])
    .strict()
}

pub const VERIFICATION_CODE: &str = "^[A-Za-z0-9_=-]{6,128}$";
pub const SCRIPT_PURPOSES: [&str; 4] = ["necessary", "preferences", "analytics", "marketing"];

pub fn script_schema() -> Schema {
    z::object([
        ("name", z::string().max(120)),
        ("placement", z::enumeration(&["head", "body"])),
        ("code", z::string()),
        ("purpose", z::enumeration(&SCRIPT_PURPOSES).nullable().optional()),
        ("tracking", z::boolean().optional()),
    ])
    .strict()
}

pub fn code_schema() -> Schema {
    z::object([("css", z::string().optional()), ("scripts", z::array(script_schema()).max(50).optional())]).strict()
}

pub fn page_file_schema() -> Schema {
    z::object([
        ("format", z::literal(json!(1))),
        ("kind", z::literal(json!("web"))),
        ("seo", seo_schema().optional()),
        ("code", code_schema().optional()),
        ("schema", z::array(z::record(z::string(), z::unknown())).optional()),
        ("body", z::array(site_node())),
    ])
    .strict()
}

pub fn content_file_schema() -> Schema {
    z::object([("texts", z::record(z::string(), z::string()).optional()), ("seo", seo_schema().optional())]).strict()
}

pub fn page_entry_schema() -> Schema {
    z::object([("id", z::string().regex(&format!("^{UUID}$"), None)), ("name", z::string().trim().min(1).max(120)), ("path", z::string())]).strict()
}

pub fn redirect_schema() -> Schema {
    z::object([("from", z::string()), ("to", z::string()), ("permanent", z::boolean())]).strict()
}

pub fn site_file_schema() -> Schema {
    z::object([
        ("pages", z::array(page_entry_schema())),
        ("notFound", z::string().nullable()),
        ("redirects", z::array(redirect_schema()).max(500)),
        ("languages", z::object([("default", z::string()), ("others", z::array(z::string()))]).strict()),
        ("code", code_schema()),
        (
            "seo",
            z::object([
                ("title", z::string().optional()),
                ("description", z::string().optional()),
                ("image", z::string().optional()),
                ("robots", z::string().max(MAX_ROBOTS).optional()),
                ("llms", z::string().max(MAX_LLMS).optional()),
                ("llmsTxt", z::boolean().optional()),
                ("aiCrawlers", z::enumeration(&["allow", "block"]).optional()),
                ("verification", z::object([("google", z::string().regex(VERIFICATION_CODE, None).optional()), ("bing", z::string().regex(VERIFICATION_CODE, None).optional())]).strict().optional()),
                ("indexNow", z::boolean().optional()),
            ])
            .strict(),
        ),
        ("notes", z::array(z::string())),
    ])
    .strict()
}

pub fn styles_file_schema() -> Schema {
    z::object([
        ("tokens", z::record(z::string(), z::string())),
        ("css", z::string()),
        ("fonts", z::array(z::object([("family", z::string()), ("url", z::string())]).strict()).max(20)),
    ])
    .strict()
}

pub fn empty_site() -> Value {
    json!({ "pages": [], "notFound": null, "redirects": [], "languages": { "default": "en", "others": [] }, "code": {}, "seo": {}, "notes": [] })
}

pub fn empty_styles() -> Value {
    json!({ "tokens": {}, "css": "", "fonts": [] })
}

static POSITION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"position (\d+)").expect("position"));
static REASON_HEAD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[^\n\r\x{2028}\x{2029}]*?: ").expect("reason head"));
static REASON_AT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s) in JSON at position \d+.*$").expect("reason at"));
static REASON_TAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#",? ?"[^"]*" is not valid JSON$"#).expect("reason tail"));

fn units_before(text: &str, at: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().take(at).collect();
    String::from_utf16_lossy(&units)
}

pub fn parse_json(file: &str, text: &str) -> Result<Value, Problem> {
    js_parse(text).map_err(|message| {
        let length = js::len16(text);
        let at = POSITION.captures(&message).and_then(|found| found[1].parse::<usize>().ok()).unwrap_or(length);
        let before = units_before(text, at);
        let line = before.split('\n').count();
        let last_break = before.rfind('\n').map(|byte| js::len16(&before[..byte]) as i64).unwrap_or(-1);
        let column = at as i64 - last_break;
        let reason = REASON_HEAD.replace(&message, "");
        let reason = REASON_AT.replace(&reason, "");
        let reason = REASON_TAIL.replace(&reason, "");
        Problem::new(file, format!("Line {line}, column {column}: {file} is not valid JSON ({reason})."))
    })
}

fn issue_path(path: &[PathItem]) -> String {
    path.iter()
        .map(|item| match item {
            PathItem::Key(key) => key.clone(),
            PathItem::Index(index) => index.to_string(),
        })
        .collect::<Vec<_>>()
        .join(".")
}

pub fn read_json(file: &str, text: Option<&str>, schema: &Schema, problems: &mut Vec<Problem>) -> Option<Value> {
    let text = text?;
    let value = match parse_json(file, text) {
        Ok(value) => value,
        Err(problem) => {
            problems.push(problem);
            return None;
        }
    };
    match schema.parse(&value) {
        Ok(value) => Some(value),
        Err(issues) => {
            for issue in issues {
                let path = issue_path(&issue.path);
                problems.push(Problem::new(format!("{file}#{}", if path.is_empty() { "(file)".to_owned() } else { path }), issue.message.clone()));
            }
            None
        }
    }
}

fn quiet(file: &str, text: Option<&str>, schema: &Schema) -> Option<Value> {
    read_json(file, text, schema, &mut Vec::new())
}

pub fn site_of(files: &Files) -> Value {
    quiet(SITE_FILE, file(files, SITE_FILE), &site_file_schema()).unwrap_or_else(empty_site)
}

pub const MANIFEST_FILE: &str = "pages.json";

pub fn manifest_schema() -> Schema {
    let site = site_file_schema();
    let field = |name: &str| site.field(name).cloned().unwrap_or_else(z::unknown);
    z::object([("pages", field("pages")), ("notFound", field("notFound")), ("redirects", field("redirects"))]).strict()
}

pub fn manifest_of(files: &Files) -> String {
    let site = site_of(files);
    write_json(&json!({ "pages": site["pages"], "notFound": site["notFound"], "redirects": site["redirects"] }))
}

pub fn styles_of(files: &Files) -> Value {
    quiet(STYLE_FILE, file(files, STYLE_FILE), &styles_file_schema()).unwrap_or_else(empty_styles)
}

pub fn page_of(files: &Files, id: &str) -> Option<Value> {
    let path = page_path(id);
    quiet(&path, file(files, &path), &page_file_schema())
}

pub fn content_of(files: &Files, language: &str, id: &str) -> Option<Value> {
    let path = content_path(language, id);
    quiet(&path, file(files, &path), &content_file_schema())
}

pub fn write_json(value: &Value) -> String {
    format!("{}\n", stringify_pretty(value))
}

static MERGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{\{[^{}]+\}\}").expect("merge"));
pub static TOKEN_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9-]{0,40}(?:\.[a-z0-9][a-z0-9-]{0,40}){1,3}$").expect("token name"));
static PLACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^#[A-Za-z0-9_:-]{1,64}$").expect("place"));

pub fn link_problem(value: &str, absolute: &[&str]) -> Option<String> {
    let trimmed = js::trim(value);
    if MERGE.is_match(trimmed) {
        return None;
    }
    if trimmed.starts_with('#') {
        return (!PLACE.is_match(trimmed)).then(|| format!("\"{value}\" is not a place on the page: write # and a name, such as #form."));
    }
    if trimmed.starts_with('/') {
        let path = trimmed.split(['?', '#']).next().unwrap_or("");
        return (!SITE_PATH.is_match(path)).then(|| format!("\"{value}\" is not an address on this site: use lower-case words joined by slashes, such as /pricing."));
    }
    let Some(url) = crate::url::parse(trimmed) else {
        return Some(format!("\"{value}\" is not a link: write a full address starting with https://, or an address on the site such as /pricing."));
    };
    let scheme = &url.protocol[..url.protocol.len() - 1];
    if absolute.contains(&scheme) {
        return None;
    }
    Some(format!("\"{value}\" uses {scheme}:, which is not allowed here: use {}.", absolute.iter().map(|s| format!("{s}:")).collect::<Vec<_>>().join(" or ")))
}

pub fn https_problem(value: &str) -> Option<String> {
    match crate::url::parse(js::trim(value)) {
        Some(url) => (url.protocol != "https:").then(|| format!("\"{value}\" must be a full https address.")),
        None => Some(format!("\"{value}\" must be a full https address, such as https://www.example.com/page.")),
    }
}

static NOT_PLAIN: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::with_flags(r"\b(?:url|image|image-set|cross-fade|element|src)\s*\(", "i"));
static PLAIN_VALUE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"^[A-Za-z0-9 #%.,()'"/+-]{0,200}$"#).expect("plain value"));

pub fn token_value_problem(name: &str, value: &str) -> Option<String> {
    if NOT_PLAIN.test(value) {
        return Some(format!("{name} must be a plain value, not an address: put a picture in its own setting."));
    }
    let text = Value::String(value.to_owned());
    if name.starts_with("colour.") {
        return (!style_safe(PropType::Colour, None, &text)).then(|| format!("{name} must be a colour such as #0a7f3f."));
    }
    if name.starts_with("font.") {
        return (!style_safe(PropType::Font, None, &text)).then(|| format!("{name} must be a list of font names, such as \"Georgia, serif\"."));
    }
    if name == "logo" {
        return (!(js::trim(value).is_empty() || link_problem(value, &["https", "http"]).is_none())).then(|| "logo must be the address of an image, starting with https://.".to_owned());
    }
    (!PLAIN_VALUE.is_match(value)).then(|| format!("{name} must be a plain value such as 16px or 1.5rem."))
}

fn site_prop(spec: &PropSpec, value: &Value, tokens: &[String]) -> Result<Option<String>, Error> {
    let mut clean;
    let value = if spec.fields.is_some() && value.is_array() {
        clean = value.clone();
        for row in clean.as_array_mut().into_iter().flatten().filter_map(Value::as_object_mut) {
            if row.get("_editorId").and_then(Value::as_str).is_some_and(crate::tools::canvas::is_key) {
                row.remove("_editorId");
            }
        }
        &clean
    } else {
        value
    };
    prop_problem(spec, value, Kind::Web, &PropRules { tokens: tokens.to_vec(), site_links: true, html_bytes: Some(MAX_CODE_BYTES) })
}

fn is_blank(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::String(text)) => js::trim(text).is_empty(),
        _ => false,
    }
}

const SHARED_PROPS: [&str; 4] = ["id", "breakpoints", "visibleWhen", "look"];

#[derive(Clone)]
struct CheckProps<'a> {
    title: String,
    required: bool,
    strict: bool,
    tokens: &'a [String],
}

fn lower_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => format!("{}{}", js::to_lower(&first.to_string()), chars.as_str()),
        None => String::new(),
    }
}

fn check_props(props: &JsonObject, specs: &[PropSpec], at: &str, problems: &mut Vec<Problem>, options: &CheckProps<'_>) -> Result<(), Error> {
    let mut known: Vec<&str> = Vec::new();
    for spec in specs {
        if !known.contains(&spec.name.as_str()) {
            known.push(&spec.name);
        }
    }
    for spec in specs {
        let value = props.get(&spec.name);
        if is_blank(value) {
            if options.required && spec.required {
                let label = if spec.type_ == PropType::Url { "link".to_owned() } else { lower_first(&prop_label(&spec.name, None)) };
                problems.push(Problem::new(format!("{at}.{}", spec.name), format!("The {} needs its {label}.", options.title)));
            }
            continue;
        }
        if let Some(problem) = site_prop(spec, value.unwrap_or(&Value::Null), options.tokens)? {
            problems.push(Problem::new(format!("{at}.{}", spec.name), format!("The {}'s {}", options.title, lower_first(&problem))));
        }
    }
    if options.strict {
        for name in keys(props) {
            if !known.contains(&name.as_str()) && !SHARED_PROPS.contains(&name.as_str()) {
                let listed = if known.is_empty() { "none".to_owned() } else { known.join(", ") };
                problems.push(Problem::new(format!("{at}.{name}"), format!("A {} has no prop \"{name}\". Its props are: {listed}.", options.title)));
            }
        }
    }
    Ok(())
}

static ID_PROP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$").expect("id prop"));

fn check_shared(props: &JsonObject, specs: &[PropSpec], at: &str, problems: &mut Vec<Problem>, options: &CheckProps<'_>, looks: &HashMap<String, Option<String>>) -> Result<(), Error> {
    if let Some(id) = props.get("id")
        && !id.as_str().is_some_and(|id| ID_PROP.is_match(id))
    {
        problems.push(Problem::new(format!("{at}.id"), "An id is letters, digits, hyphens and underscores, at most 64."));
    }
    if let Some(breakpoints) = props.get("breakpoints") {
        match breakpoints.as_object() {
            None => problems.push(Problem::new(format!("{at}.breakpoints"), "breakpoints holds { tablet: {...}, phone: {...} }: the props that change at that width.")),
            Some(widths) => {
                for width in keys(widths) {
                    let changes = &widths[&width];
                    if width != "tablet" && width != "phone" {
                        problems.push(Problem::new(format!("{at}.breakpoints.{width}"), format!("There is no screen width \"{width}\": the widths are tablet and phone.")));
                    } else if let Some(changes) = changes.as_object() {
                        check_props(changes, specs, &format!("{at}.breakpoints.{width}"), problems, &CheckProps { required: false, ..options.clone() })?;
                    } else {
                        problems.push(Problem::new(format!("{at}.breakpoints.{width}"), format!("breakpoints.{width} holds the props that change at that width.")));
                    }
                }
            }
        }
    }
    if let Some(look) = props.get("look")
        && let Some(Some(problem)) = looks.get(&stringify(look))
    {
        problems.push(Problem::new(format!("{at}.look"), problem.clone()));
    }
    if let Some(visible) = props.get("visibleWhen") {
        let fields = visible.as_object();
        let query = fields.and_then(|f| f.get("query"));
        let devices = fields.and_then(|f| f.get("devices"));
        let query_ok = match query {
            None => true,
            Some(Value::Object(map)) => map.values().all(|v| v.is_string() || *v == Value::Bool(true)),
            Some(_) => false,
        };
        let devices_ok = match devices {
            None => true,
            Some(Value::Array(items)) => !items.is_empty() && items.iter().all(|d| matches!(d.as_str(), Some("desktop" | "tablet" | "phone"))),
            Some(_) => false,
        };
        if !query_ok || !devices_ok || (query.is_none() && devices.is_none()) {
            problems.push(Problem::new(
                format!("{at}.visibleWhen"),
                "visibleWhen holds { query: { utm_source: \"ads\" } } (shown only when the address carries those parameters) and/or { devices: [\"desktop\", \"tablet\", \"phone\"] }.",
            ));
        }
    }
    Ok(())
}

pub struct Checked {
    pub site: Value,
    pub styles: Value,
    pub pages: Vec<(String, Value)>,
    pub components: Vec<(String, ComponentInfo)>,
}

impl Checked {
    pub fn page(&self, id: &str) -> Option<&Value> {
        self.pages.iter().find(|(key, _)| key == id).map(|(_, page)| page)
    }

    pub fn component(&self, name: &str) -> Option<&ComponentInfo> {
        self.components.iter().find(|(key, _)| key == name).map(|(_, info)| info)
    }
}

static CUSTOM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^custom/([A-Z][A-Za-z0-9]{0,63})$").expect("custom"));

pub fn custom_name(type_: &str) -> Option<String> {
    CUSTOM.captures(type_).map(|found| found[1].to_owned())
}

pub fn nodes(value: Option<&Value>) -> &[Value] {
    value.and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
}

struct Tree<'a> {
    file: &'a str,
    components: &'a [(String, ComponentInfo)],
    tokens: &'a [String],
    library: &'a Library,
    looks: &'a HashMap<String, Option<String>>,
    count: usize,
}

impl Tree<'_> {
    fn walk(&mut self, nodes: &[Value], path: &str, depth: usize, problems: &mut Vec<Problem>) -> Result<(), Error> {
        for (i, node) in nodes.iter().enumerate() {
            let at = format!("{}#{path}.{i}", self.file);
            self.count += 1;
            if self.count == MAX_COMPONENTS + 1 {
                problems.push(Problem::new(&at, format!("A page holds at most {MAX_COMPONENTS} components.")));
            }
            if self.count > MAX_COMPONENTS {
                continue;
            }
            let type_ = node.get("type").and_then(Value::as_str).unwrap_or("");
            let library = self.library.spec(type_);
            let name = custom_name(type_);
            let custom = name.as_ref().and_then(|name| self.components.iter().find(|(key, _)| key == name).map(|(_, info)| info));
            let (specs, title, holds): (Vec<PropSpec>, String, bool) = if let Some(library) = library {
                (library.props.clone(), js::to_lower(&library.title), library.children)
            } else if let Some(custom) = custom {
                let specs = custom
                    .editable
                    .iter()
                    .map(|e| PropSpec { name: e.name.clone(), type_: e.type_, required: false, token: None, choices: e.choices.clone(), fields: None })
                    .collect();
                (specs, custom.name.clone(), true)
            } else {
                let message = match &name {
                    Some(name) => format!("There is no component \"{name}\" in this project: write components/{name}.jsx, or use a library component."),
                    None => format!("There is no component \"{type_}\". The library components are: {}; the project's own are placed as \"custom/<Name>\".", self.library.types().join(", ")),
                };
                problems.push(Problem::new(format!("{at}.type"), message));
                continue;
            };
            let empty = JsonObject::new();
            let props = node.get("props").and_then(Value::as_object).unwrap_or(&empty);
            let options = CheckProps { title: title.clone(), required: true, strict: library.is_some(), tokens: self.tokens };
            check_props(props, &specs, &format!("{at}.props"), problems, &options)?;
            check_shared(props, &specs, &format!("{at}.props"), problems, &options, self.looks)?;
            let children = nodes_of(node);
            if !children.is_empty() {
                if !holds {
                    problems.push(Problem::new(format!("{at}.children"), format!("A {title} holds no other components.")));
                } else if depth + 1 >= MAX_DEPTH {
                    problems.push(Problem::new(format!("{at}.children"), format!("Components nest at most {MAX_DEPTH} deep.")));
                } else {
                    self.walk(children, &format!("{path}.{i}.children"), depth + 1, problems)?;
                }
            }
        }
        Ok(())
    }
}

pub fn nodes_of(node: &Value) -> &[Value] {
    nodes(node.get("children"))
}

fn collect_looks(nodes: &[Value], into: &mut Vec<Value>) {
    for node in nodes {
        if let Some(look) = node.get("props").and_then(|p| p.get("look"))
            && !into.contains(look)
        {
            into.push(look.clone());
        }
        collect_looks(nodes_of(node), into);
    }
}

pub async fn look_problems(renderer: &Renderer, pages: &[&Value]) -> Result<HashMap<String, Option<String>>, Error> {
    use madops_base::seams::declared::sites::SiteDrawing;
    let mut looks = Vec::new();
    for page in pages {
        collect_looks(nodes(page.get("body")), &mut looks);
    }
    let mut out = HashMap::new();
    for look in looks {
        let problem = renderer.look_problem(&look).await?;
        out.insert(stringify(&look), problem);
    }
    Ok(out)
}

fn check_seo(seo: Option<&Value>, at: &str, problems: &mut Vec<Problem>) {
    let Some(seo) = seo else { return };
    if let Some(canonical) = seo.get("canonical").and_then(Value::as_str)
        && !js::trim(canonical).is_empty()
        && let Some(problem) = https_problem(canonical)
    {
        problems.push(Problem::new(format!("{at}.canonical"), format!("The canonical address must be a full https address: {problem}")));
    }
    if let Some(image) = seo.get("image").and_then(Value::as_str)
        && !js::trim(image).is_empty()
        && let Some(problem) = link_problem(image, &["https", "http"])
    {
        problems.push(Problem::new(format!("{at}.image"), problem));
    }
}

fn check_code(code: Option<&Value>, at: &str, problems: &mut Vec<Problem>) {
    let Some(code) = code else { return };
    if let Some(css) = code.get("css").and_then(Value::as_str)
        && css.len() > MAX_CODE_BYTES
    {
        problems.push(Problem::new(format!("{at}.css"), format!("Custom CSS holds at most {} KB in each place.", MAX_CODE_BYTES / 1024)));
    }
    for (i, script) in nodes(code.get("scripts")).iter().enumerate() {
        let body = script.get("code").and_then(Value::as_str).unwrap_or("");
        if body.len() > MAX_CODE_BYTES {
            let name = script.get("name").and_then(Value::as_str).unwrap_or("");
            problems.push(Problem::new(format!("{at}.scripts.{i}"), format!("A script holds at most {} KB; \"{name}\" is {} KB.", MAX_CODE_BYTES / 1024, body.len().div_ceil(1024))));
        }
    }
}

pub fn redirect_loop(redirects: &[(String, String)]) -> Option<(String, String)> {
    let mut next: HashMap<String, String> = HashMap::new();
    for (from, to) in redirects {
        next.insert(from.clone(), to.split(['?', '#']).next().unwrap_or(to).to_owned());
        let mut seen: HashSet<String> = HashSet::from([from.clone()]);
        let mut at = next.get(from).cloned();
        while let Some(here) = at {
            if seen.contains(&here) {
                return Some((from.clone(), to.clone()));
            }
            seen.insert(here.clone());
            at = next.get(&here).cloned();
        }
    }
    None
}

pub fn redirects_of(site: &Value) -> Vec<(String, String)> {
    nodes(site.get("redirects")).iter().map(|r| (text_of(r, "from"), text_of(r, "to"))).collect()
}

pub fn text_of(value: &Value, key: &str) -> String {
    value.get(key).and_then(Value::as_str).unwrap_or("").to_owned()
}

static FONT_FAMILY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9 _-]{1,64}$").expect("font family"));
static FONT_URL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^https://[A-Za-z0-9._~:/?#=&%+-]+$").expect("font url"));

pub async fn check_files(renderer: &Renderer, files: &Files) -> Result<(Checked, Vec<Problem>), Error> {
    let mut problems: Vec<Problem> = Vec::new();
    let mut checked = Checked { site: empty_site(), styles: empty_styles(), pages: Vec::new(), components: Vec::new() };
    let paths: Vec<String> = keys(files);
    if paths.len() > MAX_FILES {
        problems.push(Problem::new("files", format!("A project holds at most {MAX_FILES} files.")));
    }
    let mut bytes = 0usize;
    for path in &paths {
        let size = file(files, path).unwrap_or("").len();
        bytes += size;
        let kind = file_kind(path);
        if kind.is_none() {
            problems.push(Problem::new(path, format!("A project holds only {FILES_HELD}; \"{path}\" is none of them.")));
        }
        if kind == Some(FileKind::Asset) && size > MAX_ASSET_BYTES {
            problems.push(Problem::new(path, format!("An asset holds at most {} MB.", MAX_ASSET_BYTES / 1_000_000)));
        }
    }
    if bytes > MAX_PROJECT_BYTES {
        problems.push(Problem::new("files", format!("A project's files hold at most {} MB in all.", MAX_PROJECT_BYTES / 1_000_000)));
    }

    for path in paths.iter().filter(|p| file_kind(p) == Some(FileKind::Component)) {
        let read = read_component(path, file(files, path).unwrap_or(""))?;
        problems.extend(read.problems);
        if let Some(info) = read.info {
            if checked.component(&info.name).is_some() {
                problems.push(Problem::new(path, format!("Two files define the component {}.", info.name)));
                if let Some(slot) = checked.components.iter_mut().find(|(key, _)| *key == info.name) {
                    slot.1 = info;
                }
            } else {
                checked.components.push((info.name.clone(), info));
            }
        }
    }
    for (_, info) in &checked.components {
        for name in &info.imports {
            if !paths.contains(&format!("components/{name}.jsx")) && !paths.contains(&format!("components/{name}.tsx")) {
                problems.push(Problem::new(&info.path, format!("It imports ./{name}, which is not a component of this project.")));
            }
        }
    }

    if file(files, STYLE_FILE).is_none() {
        problems.push(Problem::new(STYLE_FILE, "A project needs its style file, styles.json."));
    }
    if let Some(styles) = read_json(STYLE_FILE, file(files, STYLE_FILE), &styles_file_schema(), &mut problems) {
        if let Some(tokens) = styles.get("tokens").and_then(Value::as_object) {
            for name in keys(tokens) {
                let value = tokens[&name].as_str().unwrap_or("");
                let at = format!("{STYLE_FILE}#tokens.{name}");
                if !TOKEN_NAME.is_match(&name) {
                    problems.push(Problem::new(at, format!("\"{name}\" is not a token name: write words joined by dots, such as colour.primary or space.card.")));
                } else if let Some(problem) = token_value_problem(&name, value) {
                    problems.push(Problem::new(at, problem));
                }
            }
        }
        if styles.get("css").and_then(Value::as_str).unwrap_or("").len() > MAX_CODE_BYTES {
            problems.push(Problem::new(format!("{STYLE_FILE}#css"), format!("Custom CSS holds at most {} KB.", MAX_CODE_BYTES / 1024)));
        }
        for (i, font) in nodes(styles.get("fonts")).iter().enumerate() {
            let at = format!("{STYLE_FILE}#fonts.{i}");
            let family = text_of(font, "family");
            let url = text_of(font, "url");
            if !FONT_FAMILY.is_match(&family) {
                problems.push(Problem::new(format!("{at}.family"), format!("\"{family}\" is not a font family name: use letters, digits, spaces, hyphens and underscores.")));
            }
            let bad = match url.strip_prefix("/assets/") {
                Some(_) => !files.contains_key(&url[1..]),
                None => !FONT_URL.is_match(&url),
            };
            if bad {
                problems.push(Problem::new(format!("{at}.url"), format!("The font {family}'s address is a font file of this project (/assets/...) or a plain https:// address.")));
            }
        }
        checked.styles = styles;
    }
    let tokens: Vec<String> = checked.styles.get("tokens").and_then(Value::as_object).map(keys).unwrap_or_default();

    let site_text = file(files, SITE_FILE).map(str::to_owned).unwrap_or_else(|| write_json(&empty_site()));
    let mut page_ids: BTreeSet<String> = BTreeSet::new();
    if let Some(site) = read_json(SITE_FILE, Some(&site_text), &site_file_schema(), &mut problems) {
        let pages = nodes(site.get("pages"));
        if pages.is_empty() {
            problems.push(Problem::new(format!("{SITE_FILE}#pages"), "A project keeps at least one page."));
        }
        if pages.len() > MAX_PAGES {
            problems.push(Problem::new(format!("{SITE_FILE}#pages"), format!("A project holds at most {MAX_PAGES} pages.")));
        }
        let mut addresses: Vec<(String, String)> = Vec::new();
        for (i, entry) in pages.iter().enumerate() {
            let at = format!("{SITE_FILE}#pages.{i}");
            let (id, name, path) = (text_of(entry, "id"), text_of(entry, "name"), text_of(entry, "path"));
            if page_ids.contains(&id) {
                problems.push(Problem::new(format!("{at}.id"), format!("Two pages have the id \"{id}\".")));
            }
            page_ids.insert(id.clone());
            if !SITE_PATH.is_match(&path) {
                problems.push(Problem::new(format!("{at}.path"), format!("\"{path}\" is not an address: start with / and use lower-case words joined by slashes, such as /services/plumbing.")));
            } else if let Some((_, by)) = addresses.iter().find(|(address, _)| *address == path) {
                problems.push(Problem::new(format!("{at}.path"), format!("The address {path} is already used on this domain, by the page \"{by}\".")));
            } else {
                addresses.push((path.clone(), name.clone()));
            }
            if file(files, &page_path(&id)).is_none() {
                problems.push(Problem::new(format!("{at}.id"), format!("The page \"{name}\" has no file {}.", page_path(&id))));
            }
        }
        for path in paths.iter().filter(|p| file_kind(p) == Some(FileKind::Page)) {
            let id = page_id_of(path).unwrap_or_default();
            if !page_ids.contains(&id) {
                problems.push(Problem::new(path, format!("{path} is not one of the project's pages: add it with sites.pages.create.")));
            }
        }
        if let Some(not_found) = site.get("notFound").and_then(Value::as_str)
            && !page_ids.contains(not_found)
        {
            problems.push(Problem::new(format!("{SITE_FILE}#notFound"), "The not-found page is not one of this project's pages."));
        }
        let mut froms: HashSet<String> = HashSet::new();
        for (i, redirect) in nodes(site.get("redirects")).iter().enumerate() {
            let at = format!("{SITE_FILE}#redirects.{i}");
            let (from, to) = (text_of(redirect, "from"), text_of(redirect, "to"));
            if !SITE_PATH.is_match(&from) {
                problems.push(Problem::new(format!("{at}.from"), format!("\"{from}\" is not an address on this site, such as /old-pricing.")));
            } else if let Some((_, by)) = addresses.iter().find(|(address, _)| *address == from) {
                problems.push(Problem::new(format!("{at}.from"), format!("The page \"{by}\" is at {from}, so it cannot also redirect.")));
            }
            if froms.contains(&from) {
                problems.push(Problem::new(format!("{at}.from"), format!("Two redirects start at {from}.")));
            }
            froms.insert(from);
            let to_problem = if to.starts_with('#') { Some("A redirect goes to an address, not a place on a page.".to_owned()) } else { link_problem(&to, &["http", "https"]) };
            if let Some(problem) = to_problem {
                problems.push(Problem::new(format!("{at}.to"), problem));
            }
        }
        if let Some((from, to)) = redirect_loop(&redirects_of(&site)) {
            problems.push(Problem::new(format!("{SITE_FILE}#redirects"), format!("The redirect from {from} to {to} makes a loop: following the redirects from {from} comes back to it.")));
        }
        check_code(site.get("code"), &format!("{SITE_FILE}#code"), &mut problems);
        let robots = site.get("seo").and_then(|s| s.get("robots")).and_then(Value::as_str).unwrap_or("");
        for problem in robots_problems(robots) {
            problems.push(Problem::new(format!("{SITE_FILE}#seo.robots"), problem));
        }
        let languages = site.get("languages");
        let mut known_languages: Vec<String> = vec![languages.map(|l| text_of(l, "default")).unwrap_or_default()];
        known_languages.extend(nodes(languages.and_then(|l| l.get("others"))).iter().filter_map(Value::as_str).map(str::to_owned));
        for path in paths.iter().filter(|p| file_kind(p) == Some(FileKind::Content)) {
            let (language, id) = content_file_of(path).unwrap_or_default();
            if !known_languages.contains(&language) {
                problems.push(Problem::new(path, format!("{language} is not one of the project's languages; add it with sites.languages.add.")));
            }
            if !page_ids.contains(&id) {
                problems.push(Problem::new(path, format!("{path} is for a page this project does not have.")));
            }
            if let Some(content) = read_json(path, file(files, path), &content_file_schema(), &mut problems) {
                check_seo(content.get("seo"), &format!("{path}#seo"), &mut problems);
            }
        }
        checked.site = site;
    }

    let library = library(renderer).await?;
    let mut parsed: Vec<(String, Value)> = Vec::new();
    for path in paths.iter().filter(|p| file_kind(p) == Some(FileKind::Page)) {
        let text = file(files, path).unwrap_or("");
        if text.len() > MAX_PAGE_BYTES {
            problems.push(Problem::new(path, format!("A page file holds at most {} MB.", MAX_PAGE_BYTES / 1_000_000)));
            parsed.push((path.clone(), Value::Null));
            continue;
        }
        let mut found = Vec::new();
        let page = read_json(path, Some(text), &page_file_schema(), &mut found);
        parsed.push((path.clone(), page.unwrap_or(Value::Null)));
        let _ = found;
    }
    let looks = look_problems(renderer, &parsed.iter().map(|(_, page)| page).filter(|page| !page.is_null()).collect::<Vec<_>>()).await?;
    for path in paths.iter().filter(|p| file_kind(p) == Some(FileKind::Page)) {
        let text = file(files, path).unwrap_or("");
        if text.len() > MAX_PAGE_BYTES {
            continue;
        }
        let Some(page) = read_json(path, Some(text), &page_file_schema(), &mut problems) else { continue };
        let id = page_id_of(path).unwrap_or_default();
        match checked.pages.iter_mut().find(|(key, _)| *key == id) {
            Some(slot) => slot.1 = page.clone(),
            None => checked.pages.push((id, page.clone())),
        }
        check_seo(page.get("seo"), &format!("{path}#seo"), &mut problems);
        check_code(page.get("code"), &format!("{path}#code"), &mut problems);
        let mut tree = Tree { file: path, components: &checked.components, tokens: &tokens, library, looks: &looks, count: 0 };
        tree.walk(nodes(page.get("body")), "body", 0, &mut problems)?;
    }
    Ok((checked, problems))
}

pub fn component_types(page: &Value) -> Vec<String> {
    let mut types: Vec<String> = Vec::new();
    fn walk(nodes: &[Value], types: &mut Vec<String>) {
        for node in nodes {
            let type_ = node.get("type").and_then(Value::as_str).unwrap_or("").to_owned();
            if !types.contains(&type_) {
                types.push(type_);
            }
            walk(nodes_of(node), types);
        }
    }
    walk(nodes(page.get("body")), &mut types);
    types
}
