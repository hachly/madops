// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;
use std::sync::LazyLock;

use madops_base::ids::random_uuid;
use madops_base::seams::pages::PropType;
use madops_base::shared::js;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::components::SITE_PACKAGES;
use crate::format::{Files, SITE_FILE, SITE_PATH, STYLE_FILE, page_of, page_path, site_of, write_json};
use crate::library::Library;

pub const EDIT_OPS: [&str; 8] = ["update", "replace", "insert", "remove", "write", "new-page", "page-seo", "site-seo"];
const POSITIONS: [&str; 4] = ["before", "after", "inside-start", "inside-end"];

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Edit {
    pub op: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub props: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Claim {
    pub text: String,
    pub source: String,
    pub neutral: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Question {
    pub text: String,
    pub options: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct StudioAnswer {
    pub reply: String,
    pub question: Option<Question>,
    pub missing: Vec<String>,
    pub claims: Vec<Claim>,
    pub edits: Vec<Edit>,
}

pub fn studio_schema() -> Value {
    let text = json!({ "type": "string" });
    let pairs = json!({ "type": "array", "items": { "type": "object", "properties": { "name": text, "value": text }, "required": ["name", "value"] } });
    let lists = json!({
        "type": "array",
        "description": "The part's lists (items, plans, links, bullets): each its name and its items, each item its fields as name and value.",
        "items": { "type": "object", "properties": { "name": text, "items": { "type": "array", "items": { "type": "object", "properties": { "fields": pairs }, "required": ["fields"] } } }, "required": ["name", "items"] },
    });
    let leaf = json!({ "type": "object", "properties": { "type": text, "props": pairs, "lists": lists }, "required": ["type", "props"] });
    let part = json!({ "type": "object", "properties": { "type": text, "props": pairs, "lists": lists, "children": { "type": "array", "items": leaf } }, "required": ["type", "props"] });
    let seo = json!({ "type": "object", "properties": { "title": text, "description": text }, "required": ["title", "description"] });
    json!({
        "type": "object",
        "properties": {
            "reply": { "type": "string", "description": "What you changed, in two or three plain sentences, and what the person still has to add." },
            "question": {
                "type": "object",
                "description": "Only when you need the person to choose (a taste, or a fact you must not make up): one question, 2 to 4 short options. Then make no changes. Leave text empty otherwise.",
                "properties": { "text": text, "options": { "type": "array", "items": text } },
                "required": ["text", "options"],
            },
            "missing": { "type": "array", "items": text, "description": "Each placeholder you left for a fact only the business knows, in words (\"a real customer quote\")." },
            "updates": { "type": "array", "items": { "type": "object", "properties": { "target": text, "props": pairs, "lists": lists }, "required": ["target", "props"] } },
            "inserts": { "type": "array", "items": { "type": "object", "properties": { "target": text, "position": { "type": "string", "enum": ["before", "after", "inside-start", "inside-end", "end"] }, "part": part }, "required": ["position", "part"] } },
            "replaces": { "type": "array", "items": { "type": "object", "properties": { "target": text, "part": part }, "required": ["target", "part"] } },
            "removes": { "type": "array", "items": text },
            "files": { "type": "array", "items": { "type": "object", "properties": { "path": text, "content": text }, "required": ["path", "content"] } },
            "newPages": { "type": "array", "items": { "type": "object", "properties": { "name": text, "path": text, "title": text, "description": text, "parts": { "type": "array", "items": part } }, "required": ["name", "path", "title", "description", "parts"] } },
            "pageSeo": seo,
            "siteSeo": seo,
            "claims": {
                "type": "array",
                "description": "Each statement about the business you wrote (a service, a promise or policy, how staff behave, who it is for, where it is, hours, prices), exactly as written, where it came from, and neutral: the same words without anything nobody gave (empty to leave it out).",
                "items": { "type": "object", "properties": { "text": text, "source": { "type": "string", "enum": ["ask", "profile", "site", "picture", "none"] }, "neutral": text }, "required": ["text", "source", "neutral"] },
            },
        },
        "required": ["reply", "question", "missing", "updates", "inserts", "replaces", "removes", "files", "newPages", "claims"],
    })
}

static LITERAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(true|false|null|-?[0-9]+(\.[0-9]+)?)$").expect("literal"));

fn value_of(value: Option<&Value>) -> Value {
    let Some(Value::String(text)) = value else { return value.cloned().unwrap_or(Value::Null) };
    let t = js::trim(text);
    if LITERAL.is_match(t) || t.starts_with('[') || t.starts_with('{') {
        return serde_json::from_str(t).unwrap_or_else(|_| Value::String(text.clone()));
    }
    Value::String(text.clone())
}

fn str_of(value: Option<&Value>) -> String {
    value.and_then(Value::as_str).unwrap_or("").to_owned()
}

fn pairs_of(raw: Option<&Value>) -> Map<String, Value> {
    let mut out = Map::new();
    let Some(Value::Array(list)) = raw else { return out };
    for pair in list {
        let Value::Object(pair) = pair else { continue };
        if let Some(Value::String(name)) = pair.get("name")
            && !name.is_empty()
        {
            out.insert(name.clone(), value_of(pair.get("value")));
        }
    }
    out
}

fn part_props(raw: &Map<String, Value>) -> Map<String, Value> {
    let mut props = pairs_of(raw.get("props"));
    if let Some(Value::Array(lists)) = raw.get("lists") {
        for list in lists {
            let Value::Object(list) = list else { continue };
            let (Some(Value::String(name)), Some(Value::Array(items))) = (list.get("name"), list.get("items")) else { continue };
            if name.is_empty() {
                continue;
            }
            let read: Vec<Value> = items.iter().map(|item| Value::Object(pairs_of(item.as_object().and_then(|i| i.get("fields"))))).collect();
            props.insert(name.clone(), Value::Array(read));
        }
    }
    props
}

fn typed_part(raw: &Value) -> Option<Value> {
    let x = raw.as_object()?;
    let kind = x.get("type").and_then(Value::as_str).filter(|t| !t.is_empty())?;
    let props = part_props(x);
    let children: Vec<Value> = x.get("children").and_then(Value::as_array).map(|list| list.iter().filter_map(typed_part).collect()).unwrap_or_default();
    let mut out = Map::new();
    out.insert("type".into(), json!(kind));
    if !props.is_empty() {
        out.insert("props".into(), Value::Object(props));
    }
    if !children.is_empty() {
        out.insert("children".into(), Value::Array(children));
    }
    Some(Value::Object(out))
}

fn edits_of(r: &Map<String, Value>) -> Vec<Edit> {
    let list = |key: &str| -> Vec<Map<String, Value>> { r.get(key).and_then(Value::as_array).map(|l| l.iter().filter_map(|v| v.as_object().cloned()).collect()).unwrap_or_default() };
    let target = |v: Option<&Value>| v.and_then(Value::as_str).map(js::trim).filter(|t| !t.is_empty()).map(str::to_owned);
    let mut edits = Vec::new();
    for u in list("updates") {
        let props = part_props(&u);
        if !props.is_empty() {
            edits.push(Edit { op: "update".into(), target: target(u.get("target")), props: Some(js::stringify(&Value::Object(props))), ..Edit::default() });
        }
    }
    for i in list("inserts") {
        let Some(node) = i.get("part").and_then(typed_part) else { continue };
        let at = target(i.get("target"));
        let position = i.get("position").and_then(Value::as_str).filter(|p| POSITIONS.contains(p));
        let placed = at.is_some() && position.is_some();
        let mut edit = Edit { op: "insert".into(), node: Some(js::stringify(&node)), ..Edit::default() };
        if placed {
            edit.target = at;
            edit.position = position.map(str::to_owned);
        }
        edits.push(edit);
    }
    for rp in list("replaces") {
        if let Some(node) = rp.get("part").and_then(typed_part) {
            edits.push(Edit { op: "replace".into(), target: target(rp.get("target")), node: Some(js::stringify(&node)), ..Edit::default() });
        }
    }
    for rm in r.get("removes").and_then(Value::as_array).map_or(&[][..], Vec::as_slice) {
        if let Some(at) = target(Some(rm)) {
            edits.push(Edit { op: "remove".into(), target: Some(at), ..Edit::default() });
        }
    }
    for f in list("files") {
        if let (Some(Value::String(path)), Some(Value::String(content))) = (f.get("path"), f.get("content")) {
            edits.push(Edit { op: "write".into(), path: Some(path.clone()), content: Some(content.clone()), ..Edit::default() });
        }
    }
    for p in list("newPages") {
        let parts: Vec<Value> = p.get("parts").and_then(Value::as_array).map(|l| l.iter().filter_map(typed_part).collect()).unwrap_or_default();
        edits.push(Edit {
            op: "new-page".into(),
            name: Some(str_of(p.get("name"))),
            path: Some(str_of(p.get("path"))),
            title: Some(str_of(p.get("title"))),
            description: Some(str_of(p.get("description"))),
            node: Some(js::stringify(&Value::Array(parts))),
            ..Edit::default()
        });
    }
    for (key, op) in [("pageSeo", "page-seo"), ("siteSeo", "site-seo")] {
        let Some(Value::Object(v)) = r.get(key) else { continue };
        let title = str_of(v.get("title"));
        let description = str_of(v.get("description"));
        let has_title = !js::trim(&title).is_empty();
        let has_description = !js::trim(&description).is_empty();
        if has_title || has_description {
            edits.push(Edit { op: op.into(), title: has_title.then_some(title), description: has_description.then_some(description), ..Edit::default() });
        }
    }
    edits
}

fn props_of(raw: Option<&Value>) -> Option<String> {
    match raw {
        Some(Value::Array(list)) => {
            let mut out = Map::new();
            for pair in list {
                let Value::Object(pair) = pair else { continue };
                let Some(Value::String(name)) = pair.get("name") else { continue };
                if name.is_empty() {
                    continue;
                }
                match pair.get("value") {
                    Some(Value::String(value)) => {
                        let read = serde_json::from_str::<Value>(value).ok();
                        let kept = match read {
                            Some(Value::String(_)) | None => Value::String(value.clone()),
                            Some(other) => other,
                        };
                        out.insert(name.clone(), kept);
                    }
                    other => {
                        out.insert(name.clone(), other.cloned().unwrap_or(Value::Null));
                    }
                }
            }
            (!out.is_empty()).then(|| js::stringify(&Value::Object(out)))
        }
        Some(value @ Value::Object(_)) => Some(js::stringify(value)),
        Some(Value::String(text)) if !text.is_empty() => Some(text.clone()),
        _ => None,
    }
}

pub fn answer_of(text: &str) -> Option<StudioAnswer> {
    let raw: Value = serde_json::from_str(text).ok()?;
    let r = raw.as_object()?;
    let q = r.get("question").and_then(Value::as_object);
    let options: Vec<String> = q.and_then(|q| q.get("options")).and_then(Value::as_array).map(|l| l.iter().map(|o| str_of(Some(o))).filter(|o| !o.is_empty()).take(4).collect()).unwrap_or_default();
    let question = q.and_then(|q| {
        let text = js::trim(&str_of(q.get("text"))).to_owned();
        (!text.is_empty() && !options.is_empty()).then(|| Question { text, options: options.clone() })
    });
    let missing = r.get("missing").and_then(Value::as_array).map(|l| l.iter().map(|m| str_of(Some(m))).filter(|m| !m.is_empty()).take(30).collect()).unwrap_or_default();
    let claims: Vec<Claim> = r
        .get("claims")
        .and_then(Value::as_array)
        .map(|l| {
            l.iter()
                .filter_map(|c| {
                    let x = c.as_object()?;
                    let source = str_of(x.get("source"));
                    let text = js::trim(&str_of(x.get("text"))).to_owned();
                    if js::len16(&text) < 4 {
                        return None;
                    }
                    let source = if ["ask", "profile", "site", "picture"].contains(&source.as_str()) { source } else { "none".to_owned() };
                    Some(Claim { text, source, neutral: js::trim(&str_of(x.get("neutral"))).to_owned() })
                })
                .take(60)
                .collect()
        })
        .unwrap_or_default();
    let mut edits = edits_of(r);
    for e in r.get("edits").and_then(Value::as_array).map_or(&[][..], Vec::as_slice) {
        let Some(x) = e.as_object() else { continue };
        let op = str_of(x.get("op"));
        if !EDIT_OPS.contains(&op.as_str()) {
            continue;
        }
        let pick = |key: &str| x.get(key).and_then(Value::as_str).filter(|v| !v.is_empty()).map(str::to_owned);
        let position = pick("position").filter(|p| POSITIONS.contains(&p.as_str()));
        edits.push(Edit {
            op,
            page: pick("page"),
            target: pick("target"),
            position,
            props: props_of(x.get("props")),
            node: pick("node"),
            path: pick("path"),
            content: pick("content"),
            name: pick("name"),
            title: pick("title"),
            description: pick("description"),
        });
    }
    Some(StudioAnswer { reply: js::slice(&str_of(r.get("reply")), 0, Some(4000)), question, missing, claims, edits })
}

fn address_of(path: &[usize]) -> String {
    format!("n{}", path.iter().map(usize::to_string).collect::<Vec<_>>().join("."))
}

fn addressed(nodes: &[Value], at: &[usize]) -> Vec<Value> {
    nodes
        .iter()
        .enumerate()
        .map(|(i, node)| {
            let mut path = at.to_vec();
            path.push(i);
            let mut out = Map::new();
            out.insert("@".into(), json!(address_of(&path)));
            out.insert("type".into(), node.get("type").cloned().unwrap_or(Value::Null));
            if let Some(props) = node.get("props").filter(|p| !p.is_null()) {
                out.insert("props".into(), props.clone());
            }
            if let Some(children) = node.get("children").and_then(Value::as_array).filter(|c| !c.is_empty()) {
                out.insert("children".into(), Value::Array(addressed(children, &path)));
            }
            Value::Object(out)
        })
        .collect()
}

fn type_name(kind: &PropType) -> String {
    serde_json::to_value(kind).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()
}

fn signature(spec: &madops_base::seams::pages::ComponentSpec) -> String {
    let props: Vec<String> = spec
        .props
        .iter()
        .map(|p| {
            let kind = match &p.choices {
                Some(choices) => format!(":[{}]", choices.join("|")),
                None if matches!(p.type_, PropType::Text) => String::new(),
                None => format!(":{}", type_name(&p.type_)),
            };
            let fields = p.fields.as_ref().map(|f| format!("{{{}}}", f.iter().map(|f| f.name.clone()).collect::<Vec<_>>().join(","))).unwrap_or_default();
            format!("{}{}{kind}{fields}", p.name, if p.required { "*" } else { "" })
        })
        .collect();
    format!("{}({}){}", spec.type_, props.join(", "), if spec.children { " holds children" } else { "" })
}

pub struct BriefInput<'a> {
    pub files: &'a Files,
    pub project_name: &'a str,
    pub page_id: &'a str,
    pub request: &'a str,
    pub selected: &'a [String],
    pub history: &'a [(String, String)],
    pub answer: Option<&'a str>,
    pub problems: &'a [String],
    pub reference: Option<&'a str>,
    pub profile: Option<&'a str>,
    pub pictures: usize,
}

fn file_text<'a>(files: &'a Files, path: &str) -> Option<&'a str> {
    files.get(path).and_then(Value::as_str)
}

pub fn studio_brief(library: &Library, input: &BriefInput<'_>) -> String {
    let site = site_of(input.files);
    let page = page_of(input.files, input.page_id);
    let entry = site.get("pages").and_then(Value::as_array).and_then(|pages| pages.iter().find(|p| p.get("id").and_then(Value::as_str) == Some(input.page_id))).cloned();
    let components: Vec<String> = input.files.keys().filter(|path| path.starts_with("components/")).map(|path| format!("--- {path}\n{}", js::slice(file_text(input.files, path).unwrap_or(""), 0, Some(6000)))).collect();
    let webinar = input.files.values().any(|file| file.as_str().is_some_and(|f| f.contains("\"webinar-")));
    let mut lines: Vec<String> = vec![
        format!("You edit the website \"{}\". It is a set of files, and you answer with edits to them. Change only what the ask needs.", input.project_name),
        String::new(),
        "RULES".into(),
        "- Never make up a fact only the business knows: no customer quotes, reviews, ratings, prices, figures, awards, client names or logos, phone numbers, addresses, emails, opening hours or booking links. Use what the site or the person gave, else leave a labelled placeholder in square brackets, such as \"[Add a real customer quote]\" or \"[Your phone number]\", and list it in missing. Code replaces anything else with a placeholder.".into(),
        "- Ask one question (question, with 2 to 4 options) only for a choice of taste or a fact you need, and then make no edits. Otherwise leave question.text empty.".into(),
        "- State facts about the business (a service, a promise or policy such as same-day or a guarantee, how staff behave, who it is for, where it is, hours, prices) only from the ask, the business profile, the site or an attached picture. List each such statement you wrote in claims with its source, and neutral: the same words without anything nobody gave (empty to leave it out).".into(),
        "- One goal per page: every button leads to the same action. Words are specific and plain; buttons say a verb and the result.".into(),
        "- A menu or button link to a section of this page names it: give that section an id prop (a short code, such as services or faq) in the same answer, and link to #<that id>. A link to another page is its address (/contact).".into(),
        "- Parts are addressed as \"n1.0\" (the first child of the second top-level part). For a picked part, prefer update on it, or on the section around it when the ask is about the section.".into(),
        "- updates: target and the props to change (each its name and new value; null removes it), and lists to set (a list prop's items, each item's fields as name and value). inserts: a part, at position before, after, inside-start or inside-end of target, or end (the end of the page). replaces: target and a part. removes: targets. Each applies to the page in view. A part is a type from PARTS with its props and lists, and, for a part that holds children, its children (each a type with props and lists).".into(),
        format!(
            "- files: path and content, the whole file: \"{STYLE_FILE}\" (the Site's styles: {{\"tokens\":{{...}},\"css\":\"...\",\"fonts\":[]}}) or \"components/<Name>.tsx\", a React component as the default export that marks what a person may change, each with a plain label for the editor's settings, with export const editable = {{ title: {{ type: 'text', label: 'Title' }}, buttonHref: {{ type: 'url', label: 'Button link' }} }}. It may import only react, ./<Other> components and these packages: {}. Style it with the Site's CSS variables (var(--colour-primary), var(--colour-text), var(--colour-background), var(--font-heading), var(--font-body), var(--radius-button)) so global styles apply; it renders on the server first, so it must not touch window or document while rendering. Place it on a page as a part of type \"custom/<Name>\".",
            SITE_PACKAGES.join(", ")
        ),
        "- newPages: name, path (such as /pricing), title, description and parts. pageSeo (the page in view) and siteSeo: title and description, only when the ask is about them.".into(),
        String::new(),
        "PARTS (type(props) — * is required, [a|b] are the choices, {a,b} are a list's item fields)".into(),
    ];
    lines.extend(library.specs.iter().filter(|spec| !spec.type_.starts_with("webinar-") || webinar).map(signature));
    lines.push(String::new());
    lines.push(format!("STYLES ({STYLE_FILE})"));
    lines.push(js::slice(file_text(input.files, STYLE_FILE).unwrap_or("{}"), 0, Some(4000)));
    lines.push(String::new());
    let pages = site.get("pages").and_then(Value::as_array).map(|pages| pages.iter().map(|p| format!("{} {} ({})", str_of(p.get("name")), str_of(p.get("path")), str_of(p.get("id")))).collect::<Vec<_>>().join("; ")).unwrap_or_default();
    lines.push(format!("PAGES: {pages}"));
    lines.push(String::new());
    let seo = page.as_ref().and_then(|p| p.get("seo"));
    lines.push(format!(
        "THE PAGE IN VIEW: {} {} ({}), title {}, description {}",
        entry.as_ref().map(|e| str_of(e.get("name"))).unwrap_or_default(),
        entry.as_ref().map(|e| str_of(e.get("path"))).unwrap_or_default(),
        input.page_id,
        js::json_string(&str_of(seo.and_then(|s| s.get("title")))),
        js::json_string(&str_of(seo.and_then(|s| s.get("description")))),
    ));
    let body = page.as_ref().and_then(|p| p.get("body")).and_then(Value::as_array).cloned().unwrap_or_default();
    lines.push(js::stringify(&Value::Array(addressed(&body, &[]))));
    lines.push(String::new());
    if !components.is_empty() {
        lines.push("COMPONENTS".into());
        lines.extend(components);
        lines.push(String::new());
    }
    if input.pictures > 0 {
        let pictures = if input.pictures == 1 { "a picture".to_owned() } else { format!("{} pictures", input.pictures) };
        lines.push(format!("PICTURES: the person attached {pictures} with this ask. Build what it shows (its layout, order, look and feel) with this Site's parts, styles and, where a part is needed that the library lacks, a component; take its words where they are readable, and where a fact is unreadable or only a sample leave a labelled placeholder."));
        lines.push(String::new());
    }
    if let Some(profile) = input.profile.filter(|p| !p.is_empty()) {
        lines.push("BUSINESS PROFILE (facts you may state)".into());
        lines.push(js::slice(profile, 0, Some(4000)));
        lines.push(String::new());
    }
    if let Some(reference) = input.reference.filter(|r| !r.is_empty()) {
        lines.push("A WEB PAGE THE PERSON NAMED (rebuild it with this Site's parts and styles; keep its words and links, never its code)".into());
        lines.push(js::slice(reference, 0, Some(20_000)));
        lines.push(String::new());
    }
    if !input.history.is_empty() {
        lines.push("EARLIER IN THIS CHAT".into());
        for (role, text) in input.history {
            lines.push(format!("{}: {}", if role == "you" { "Person" } else { "You" }, js::slice(text, 0, Some(1000))));
        }
        lines.push(String::new());
    }
    if !input.selected.is_empty() {
        lines.push(format!("PICKED: {}", input.selected.join(", ")));
    }
    lines.push(format!("ASK: {}", input.request));
    if let Some(answer) = input.answer.filter(|a| !a.is_empty()) {
        lines.push(format!("THE PERSON'S ANSWER TO YOUR QUESTION: {answer}"));
    }
    if !input.problems.is_empty() {
        lines.push(String::new());
        lines.push("YOUR LAST ANSWER WAS REFUSED FOR THESE; ANSWER AGAIN WITH THEM FIXED:".into());
        lines.extend(input.problems.iter().map(|p| format!("- {p}")));
    }
    lines.join("\n")
}

#[derive(Clone, Debug, Serialize)]
pub struct Change {
    pub path: String,
    pub label: String,
}

pub struct Applied {
    pub files: Files,
    pub changes: Vec<Change>,
    pub problems: Vec<String>,
}

static DECIMAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^-?[0-9]+(\.[0-9]+)?$").expect("decimal"));

fn number_value(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 {
        json!(n as i64)
    } else {
        serde_json::Number::from_f64(n).map_or(Value::Null, Value::Number)
    }
}

fn js_string(value: &Value) -> String {
    match value {
        Value::Number(n) => n.as_i64().map(|i| i.to_string()).unwrap_or_else(|| js::number_string(n.as_f64().unwrap_or(0.0))),
        Value::Bool(b) => b.to_string(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn fit_props(library: &Library, kind: &str, props: Map<String, Value>) -> Map<String, Value> {
    let Some(spec) = library.spec(kind) else { return props };
    let mut out = props;
    for prop in &spec.props {
        let Some(value) = out.get(&prop.name).cloned().filter(|v| !v.is_null()) else { continue };
        match (&prop.type_, &value) {
            (PropType::Number, Value::String(text)) if DECIMAL.is_match(js::trim(text)) => {
                out.insert(prop.name.clone(), number_value(js::number(text)));
            }
            (PropType::Boolean, Value::String(text)) if text == "true" || text == "false" => {
                out.insert(prop.name.clone(), Value::Bool(text == "true"));
            }
            (PropType::Number | PropType::Boolean | PropType::List, _) => {}
            (_, Value::Number(_) | Value::Bool(_)) => {
                out.insert(prop.name.clone(), Value::String(js_string(&value)));
            }
            _ => {}
        }
    }
    out
}

fn fit_part(library: &Library, node: &Value) -> Value {
    let mut out = node.as_object().cloned().unwrap_or_default();
    let kind = str_of(out.get("type"));
    if let Some(Value::Object(props)) = out.get("props").cloned() {
        out.insert("props".into(), Value::Object(fit_props(library, &kind, props)));
    }
    if let Some(Value::Array(children)) = out.get("children").cloned() {
        out.insert("children".into(), Value::Array(children.iter().map(|c| fit_part(library, c)).collect()));
    }
    Value::Object(out)
}

fn part_of(value: Option<&Value>) -> Option<Value> {
    let v = value?.as_object()?;
    let kind = v.get("type").and_then(Value::as_str).filter(|t| !t.is_empty())?;
    let props = v.get("props").and_then(Value::as_object);
    let children = match v.get("children") {
        Some(Value::Array(list)) => Some(list.iter().map(|c| part_of(Some(c))).collect::<Option<Vec<Value>>>()?),
        _ => None,
    };
    let mut out = Map::new();
    out.insert("type".into(), json!(kind));
    if let Some(props) = props {
        out.insert("props".into(), Value::Object(props.clone()));
    }
    if let Some(children) = children {
        out.insert("children".into(), Value::Array(children));
    }
    Some(Value::Object(out))
}

fn parse(text: Option<&str>) -> Option<Value> {
    text.and_then(|t| serde_json::from_str(t).ok())
}

#[derive(Clone, Copy, PartialEq)]
enum Parent {
    Root,
    Node(usize),
}

struct Tree {
    nodes: Vec<Map<String, Value>>,
    kids: Vec<Option<Vec<usize>>>,
    root: Vec<usize>,
    at: Vec<(String, usize, Parent)>,
}

impl Tree {
    fn of(body: &[Value]) -> Tree {
        let mut tree = Tree { nodes: Vec::new(), kids: Vec::new(), root: Vec::new(), at: Vec::new() };
        let mut root = Vec::new();
        for (i, node) in body.iter().enumerate() {
            root.push(tree.walk(node, &[i], Parent::Root));
        }
        tree.root = root;
        tree
    }

    fn walk(&mut self, node: &Value, path: &[usize], parent: Parent) -> usize {
        let id = self.add_bare(node);
        self.at.push((address_of(path), id, parent));
        if let Some(Value::Array(children)) = node.get("children") {
            let mut ids = Vec::new();
            for (i, child) in children.iter().enumerate() {
                let mut next = path.to_vec();
                next.push(i);
                ids.push(self.walk(child, &next, Parent::Node(id)));
            }
            self.kids[id] = Some(ids);
        }
        id
    }

    fn add_bare(&mut self, node: &Value) -> usize {
        let mut map = node.as_object().cloned().unwrap_or_default();
        if matches!(map.get("children"), Some(Value::Array(_))) {
            map.insert("children".into(), Value::Null);
        }
        self.nodes.push(map);
        self.kids.push(None);
        self.nodes.len() - 1
    }

    fn add(&mut self, node: &Value) -> usize {
        let id = self.add_bare(node);
        if let Some(Value::Array(children)) = node.get("children") {
            let ids = children.iter().map(|c| self.add(c)).collect();
            self.kids[id] = Some(ids);
        }
        id
    }

    fn find(&self, address: &str) -> Option<(usize, Parent)> {
        self.at.iter().find(|(a, _, _)| a == address).map(|(_, id, parent)| (*id, *parent))
    }

    fn list(&mut self, parent: Parent) -> &mut Vec<usize> {
        match parent {
            Parent::Root => &mut self.root,
            Parent::Node(id) => self.kids[id].get_or_insert_with(Vec::new),
        }
    }

    fn index_of(&self, parent: Parent, node: usize) -> i64 {
        let list = match parent {
            Parent::Root => Some(&self.root),
            Parent::Node(id) => self.kids[id].as_ref(),
        };
        list.and_then(|l| l.iter().position(|n| *n == node)).map_or(-1, |i| i as i64)
    }

    fn value(&self, id: usize) -> Value {
        let mut map = self.nodes[id].clone();
        if let Some(kids) = &self.kids[id] {
            map.insert("children".into(), Value::Array(kids.iter().map(|k| self.value(*k)).collect()));
        }
        Value::Object(map)
    }

    fn body(&self) -> Value {
        Value::Array(self.root.iter().map(|id| self.value(*id)).collect())
    }
}

fn set_file(files: &mut Files, path: &str, content: String) {
    files.insert(path.to_owned(), Value::String(content));
}

fn sliced(text: &str, most: i64) -> String {
    js::slice(text, 0, Some(most))
}

pub fn apply_edits(library: &Library, before: &Files, page_in_view: &str, edits: &[Edit]) -> Applied {
    let mut files = before.clone();
    let mut changes: Vec<(String, String)> = Vec::new();
    let mut part_changes: Vec<Change> = Vec::new();
    let part_title = |kind: &str| library.spec(kind).map(|s| s.title.clone()).unwrap_or_else(|| kind.strip_prefix("custom/").unwrap_or(kind).to_owned());
    let mut problems: Vec<String> = Vec::new();
    let site = site_of(before);
    let site_pages: Vec<Value> = site.get("pages").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut bodies: Vec<(String, Tree)> = Vec::new();
    let page_name = |id: &str| site_pages.iter().find(|p| p.get("id").and_then(Value::as_str) == Some(id)).map(|p| str_of(p.get("name"))).unwrap_or_else(|| "the page".to_owned());
    let mut pages = site_pages.clone();
    let mut site_seo = site.get("seo").and_then(Value::as_object).cloned().unwrap_or_default();
    let set_change = |changes: &mut Vec<(String, String)>, path: String, label: String| match changes.iter_mut().find(|(p, _)| *p == path) {
        Some(entry) => entry.1 = label,
        None => changes.push((path, label)),
    };
    for edit in edits {
        let page_id = edit.page.clone().unwrap_or_else(|| page_in_view.to_owned());
        match edit.op.as_str() {
            "update" | "replace" | "remove" | "insert" => {
                if !bodies.iter().any(|(id, _)| *id == page_id) {
                    let Some(file) = page_of(&files, &page_id) else {
                        problems.push(format!("{}: there is no page {page_id}.", edit.op));
                        continue;
                    };
                    let body = file.get("body").and_then(Value::as_array).cloned().unwrap_or_default();
                    bodies.push((page_id.clone(), Tree::of(&body)));
                }
                let Some((_, tree)) = bodies.iter_mut().find(|(id, _)| *id == page_id) else { continue };
                let target = edit.target.as_deref().and_then(|t| tree.find(t));
                if let Some(t) = &edit.target
                    && target.is_none()
                {
                    problems.push(format!("{}: there is no part {t} on {}.", edit.op, page_name(&page_id)));
                    continue;
                }
                let target_type = |tree: &Tree| target.map(|(id, _)| str_of(tree.nodes[id].get("type")));
                if edit.op == "update" {
                    let props = parse(edit.props.as_deref());
                    let (Some((id, _)), Some(Value::Object(props))) = (target, props) else {
                        problems.push(format!("update {}: give target and props as a JSON object.", edit.target.as_deref().unwrap_or("")));
                        continue;
                    };
                    let mut next = tree.nodes[id].get("props").and_then(Value::as_object).cloned().unwrap_or_default();
                    for (key, value) in props {
                        if value.is_null() {
                            next.shift_remove(&key);
                        } else {
                            next.insert(key, value);
                        }
                    }
                    let kind = str_of(tree.nodes[id].get("type"));
                    tree.nodes[id].insert("props".into(), Value::Object(fit_props(library, &kind, next)));
                } else if edit.op == "remove" {
                    let Some((id, parent)) = target else {
                        problems.push("remove: name the part (target).".into());
                        continue;
                    };
                    let i = tree.index_of(parent, id);
                    if i >= 0 {
                        tree.list(parent).remove(i as usize);
                    }
                } else {
                    let read = part_of(parse(edit.node.as_deref()).as_ref());
                    let Some(part) = read.map(|r| fit_part(library, &r)) else {
                        problems.push(format!("{} {}: node must be one part as JSON, {{\"type\": ..., \"props\": {{...}}}}.", edit.op, edit.target.as_deref().unwrap_or("")));
                        continue;
                    };
                    if edit.op == "replace" {
                        let Some((id, parent)) = target else {
                            problems.push("replace: name the part (target).".into());
                            continue;
                        };
                        let i = tree.index_of(parent, id);
                        if i >= 0 {
                            let new = tree.add(&part);
                            tree.list(parent)[i as usize] = new;
                        }
                    } else if let Some((id, parent)) = target {
                        let new = tree.add(&part);
                        match edit.position.as_deref() {
                            Some("inside-start") => tree.list(Parent::Node(id)).insert(0, new),
                            Some("inside-end") => tree.list(Parent::Node(id)).push(new),
                            position => {
                                let i = tree.index_of(parent, id);
                                let at = if position == Some("before") { i.max(0) } else { i + 1 };
                                let list = tree.list(parent);
                                let at = (at.max(0) as usize).min(list.len());
                                list.insert(at, new);
                            }
                        }
                    } else {
                        let new = tree.add(&part);
                        tree.root.push(new);
                    }
                }
                let named = if edit.op == "update" || edit.op == "remove" {
                    target_type(tree)
                } else {
                    part_of(parse(edit.node.as_deref()).as_ref()).map(|p| str_of(p.get("type"))).or_else(|| target_type(tree))
                };
                let verb = match edit.op.as_str() {
                    "update" => "changed",
                    "replace" => "replaced",
                    "remove" => "removed",
                    _ => "added",
                };
                let label = format!("{}: {} {verb}", page_name(&page_id), named.filter(|n| !n.is_empty()).map(|n| part_title(&n)).unwrap_or_else(|| "a part".to_owned()));
                if !part_changes.iter().any(|c| c.label == label) {
                    part_changes.push(Change { path: page_path(&page_id), label });
                }
            }
            "write" => {
                let path = edit.path.clone().unwrap_or_default();
                if path != STYLE_FILE && !COMPONENT_FILE.is_match(&path) {
                    problems.push(format!("write {path}: only {STYLE_FILE} and components/<Name>.tsx can be written here."));
                    continue;
                }
                let Some(content) = &edit.content else {
                    problems.push(format!("write {path}: give the whole file as content."));
                    continue;
                };
                set_file(&mut files, &path, content.clone());
                let label = if path == STYLE_FILE { "Styles".to_owned() } else { TSX_END.replace(path.strip_prefix("components/").unwrap_or(&path), "").into_owned() };
                set_change(&mut changes, path, label);
            }
            "new-page" => {
                let path = edit.path.clone().unwrap_or_default();
                let body = parse(edit.node.as_deref());
                let parts: Option<Vec<Option<Value>>> = match &body {
                    Some(Value::Array(list)) => Some(list.iter().map(|b| part_of(Some(b)).map(|r| fit_part(library, &r))).collect()),
                    _ => None,
                };
                if !SITE_PATH.is_match(&path) || pages.iter().any(|p| p.get("path").and_then(Value::as_str) == Some(path.as_str())) {
                    problems.push(format!("new-page {path}: give an address no page has, such as /pricing."));
                    continue;
                }
                let Some(parts) = parts.and_then(|p| p.into_iter().collect::<Option<Vec<Value>>>()) else {
                    problems.push(format!("new-page {path}: node must be a JSON list of parts."));
                    continue;
                };
                let id = random_uuid();
                let named = edit.name.clone().or_else(|| edit.title.clone()).unwrap_or_else(|| path.clone());
                let name = Some(sliced(&named, 120)).filter(|n| !n.is_empty()).unwrap_or_else(|| path.clone());
                pages.push(json!({ "id": id, "name": name, "path": path }));
                let mut seo = Map::new();
                if let Some(title) = edit.title.as_deref().filter(|t| !t.is_empty()) {
                    seo.insert("title".into(), json!(sliced(title, 300)));
                }
                if let Some(description) = edit.description.as_deref().filter(|d| !d.is_empty()) {
                    seo.insert("description".into(), json!(sliced(description, 1000)));
                }
                set_file(&mut files, &page_path(&id), write_json(&json!({ "format": 1, "kind": "web", "seo": seo, "body": parts })));
                set_change(&mut changes, page_path(&id), format!("New page {name}"));
            }
            "page-seo" => {
                let Some(file) = page_of(&files, &page_id) else {
                    problems.push(format!("page-seo: there is no page {page_id}."));
                    continue;
                };
                let mut file = file.as_object().cloned().unwrap_or_default();
                let mut seo = file.get("seo").and_then(Value::as_object).cloned().unwrap_or_default();
                if let Some(title) = edit.title.as_deref().filter(|t| !t.is_empty()) {
                    seo.insert("title".into(), json!(sliced(title, 300)));
                }
                if let Some(description) = edit.description.as_deref().filter(|d| !d.is_empty()) {
                    seo.insert("description".into(), json!(sliced(description, 1000)));
                }
                file.insert("seo".into(), Value::Object(seo));
                if let Some((_, held)) = bodies.iter().find(|(id, _)| *id == page_id) {
                    file.insert("body".into(), held.body());
                }
                set_file(&mut files, &page_path(&page_id), write_json(&Value::Object(file)));
                set_change(&mut changes, page_path(&page_id), page_name(&page_id));
            }
            "site-seo" => {
                if let Some(title) = edit.title.as_deref().filter(|t| !t.is_empty()) {
                    site_seo.insert("title".into(), json!(sliced(title, 120)));
                }
                if let Some(description) = edit.description.as_deref().filter(|d| !d.is_empty()) {
                    site_seo.insert("description".into(), json!(sliced(description, 1000)));
                }
                set_change(&mut changes, SITE_FILE.to_owned(), "Site title and description".to_owned());
            }
            _ => {}
        }
    }
    for (page_id, tree) in &bodies {
        if let Some(file) = page_of(&files, page_id) {
            let mut file = file.as_object().cloned().unwrap_or_default();
            file.insert("body".into(), tree.body());
            set_file(&mut files, &page_path(page_id), write_json(&Value::Object(file)));
        }
    }
    let mut site_out = site.as_object().cloned().unwrap_or_default();
    site_out.insert("pages".into(), Value::Array(pages));
    site_out.insert("seo".into(), Value::Object(site_seo));
    set_file(&mut files, SITE_FILE, write_json(&Value::Object(site_out)));
    let mut all = part_changes;
    all.extend(changes.into_iter().map(|(path, label)| Change { path, label }));
    Applied { files, changes: all, problems }
}

static COMPONENT_FILE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^components/[A-Z][A-Za-z0-9]{0,63}\.(tsx|jsx)$").expect("component file"));
static TSX_END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\.(tsx|jsx)$").expect("tsx end"));
static PAGE_FILE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^pages/[0-9a-f-]{36}\.json$").expect("page file"));
static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*\[[^\]]{2,80}\]\s*$").expect("placeholder"));
static WEB: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^https?://").expect("web"));
static STEMS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[a-z0-9][a-z0-9-]{4,}").expect("stems"));

fn fact_fields(kind: &str) -> Option<(&'static str, &'static [&'static str], &'static str)> {
    match kind {
        "testimonials" => Some(("items", &["quote", "name", "role"], "Add a real customer quote")),
        "stats" => Some(("items", &["value"], "Add a real figure")),
        "pricing" => Some(("plans", &["price"], "Your price")),
        "logos" => Some(("items", &["name"], "Add a real client or partner")),
        _ => None,
    }
}

fn is_placeholder(text: &str) -> bool {
    PLACEHOLDER.is_match(text)
}

fn plain(text: &str) -> String {
    let lower = js::to_lower(text);
    let mut out = String::new();
    let mut space = false;
    for c in lower.chars() {
        if js::is_space(c) {
            space = true;
            continue;
        }
        if space {
            out.push(' ');
            space = false;
        }
        out.push(c);
    }
    if space {
        out.push(' ');
    }
    js::trim(&out).to_owned()
}

fn page_files(after: &Files, before: &Files) -> Vec<(String, String)> {
    after
        .keys()
        .filter(|path| PAGE_FILE.is_match(path) && after.get(*path) != before.get(*path))
        .map(|path| (path.clone(), path["pages/".len()..path.len() - ".json".len()].to_owned()))
        .collect()
}

fn add_unique(list: &mut Vec<String>, value: String) {
    if !list.contains(&value) {
        list.push(value);
    }
}

pub fn guard_facts(before: &Files, after: &Files, said: &str) -> (Files, Vec<String>) {
    let joined = before.values().map(|v| v.as_str().unwrap_or("").to_owned()).collect::<Vec<_>>().join("\n");
    let known = plain(&format!("{said}\n{joined}"));
    let mut replaced: Vec<String> = Vec::new();
    let mut files = after.clone();
    let kept = |value: &str| js::trim(value).is_empty() || is_placeholder(value) || known.contains(&plain(value));
    fn links(holder: &mut Map<String, Value>, known: &str, replaced: &mut Vec<String>) {
        for key in ["href", "buttonHref", "secondaryHref", "link", "mapHref"] {
            let Some(Value::String(value)) = holder.get(key).cloned() else { continue };
            if is_placeholder(&value) {
                holder.insert(key.into(), json!("#add-link"));
                let inner = js::to_lower(&js::slice(js::trim(&value), 1, Some(-1)));
                add_unique(replaced, if inner.is_empty() { "a link only the business can give".to_owned() } else { inner });
            } else if WEB.is_match(&value) && !known.contains(&plain(&value)) {
                holder.insert(key.into(), json!("#add-link"));
                add_unique(replaced, "a link only the business can give".to_owned());
            }
        }
    }
    fn pictures(holder: &mut Map<String, Value>, known: &str, replaced: &mut Vec<String>) {
        for key in ["image", "src", "avatar", "logo"] {
            if let Some(Value::String(value)) = holder.get(key).cloned()
                && WEB.is_match(&value)
                && !known.contains(&plain(&value))
            {
                holder.shift_remove(key);
                add_unique(replaced, "a picture of your own".to_owned());
            }
        }
    }
    fn walk(nodes: &mut [Value], known: &str, kept: &dyn Fn(&str) -> bool, replaced: &mut Vec<String>) {
        for node in nodes.iter_mut() {
            let Some(node) = node.as_object_mut() else { continue };
            let kind = str_of(node.get("type"));
            let mut props = node.get("props").and_then(Value::as_object).cloned();
            let had_props = props.is_some();
            let mut working = props.take().unwrap_or_default();
            if let Some((list, fields, placeholder)) = fact_fields(&kind)
                && let Some(Value::Array(items)) = working.get_mut(list)
            {
                for item in items.iter_mut() {
                    let Some(item) = item.as_object_mut() else { continue };
                    for field in fields {
                        if let Some(Value::String(value)) = item.get(*field)
                            && !kept(value)
                        {
                            item.insert((*field).to_owned(), json!(format!("[{placeholder}]")));
                            add_unique(replaced, js::to_lower(placeholder));
                        }
                    }
                }
            }
            links(&mut working, known, replaced);
            pictures(&mut working, known, replaced);
            let keys: Vec<String> = working.keys().cloned().collect();
            for key in &keys {
                if let Some(Value::Array(list)) = working.get_mut(key) {
                    for item in list.iter_mut() {
                        if let Some(item) = item.as_object_mut() {
                            pictures(item, known, replaced);
                        }
                    }
                }
            }
            for key in &keys {
                if let Some(Value::Array(list)) = working.get_mut(key) {
                    for item in list.iter_mut() {
                        if let Some(item) = item.as_object_mut() {
                            links(item, known, replaced);
                        }
                    }
                }
            }
            if had_props {
                node.insert("props".into(), Value::Object(working));
            }
            if let Some(Value::Array(children)) = node.get_mut("children") {
                walk(children, known, kept, replaced);
            }
        }
    }
    for (path, id) in page_files(after, before) {
        let Some(page) = page_of(after, &id) else { continue };
        let mut page = page.as_object().cloned().unwrap_or_default();
        let mut body = page.get("body").and_then(Value::as_array).cloned().unwrap_or_default();
        walk(&mut body, &known, &kept, &mut replaced);
        page.insert("body".into(), Value::Array(body));
        set_file(&mut files, &path, write_json(&Value::Object(page)));
    }
    (files, replaced)
}

fn stems(text: &str) -> BTreeSet<String> {
    STEMS.find_iter(&js::to_lower(text)).map(|m| js::slice(m.as_str(), 0, Some(5))).collect()
}

pub struct Sources<'a> {
    pub ask: &'a str,
    pub profile: &'a str,
    pub site: &'a str,
    pub pictures: bool,
}

fn sourced(claim: &Claim, sources: &Sources<'_>) -> bool {
    match claim.source.as_str() {
        "none" => return false,
        "picture" => return sources.pictures,
        _ => {}
    }
    let words = stems(&claim.text);
    if words.is_empty() {
        return true;
    }
    let from = stems(match claim.source.as_str() {
        "ask" => sources.ask,
        "profile" => sources.profile,
        _ => sources.site,
    });
    words.iter().filter(|w| from.contains(*w)).count() * 2 >= words.len()
}

static SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s{2,}").expect("spaces"));

pub fn drop_unsourced(before: &Files, after: &Files, claims: &[Claim], sources: &Sources<'_>) -> (Files, Vec<String>) {
    let unsourced: Vec<&Claim> = claims.iter().filter(|c| !sourced(c, sources)).collect();
    if unsourced.is_empty() {
        return (after.clone(), Vec::new());
    }
    let mut left_out: Vec<String> = Vec::new();
    let fix = |value: &str, left_out: &mut Vec<String>| -> String {
        let mut out = value.to_owned();
        for claim in &unsourced {
            let Some(at) = out.find(&claim.text) else { continue };
            add_unique(left_out, claim.text.clone());
            if !claim.neutral.is_empty() && claim.neutral != claim.text {
                out = format!("{}{}{}", &out[..at], claim.neutral, &out[at + claim.text.len()..]);
                continue;
            }
            let upto = (at + 2).min(out.len());
            let start = out[..upto].rfind(". ").map_or(0, |i| i + 1);
            let stop = out[at + claim.text.len()..].find(". ").map(|i| i + at + claim.text.len());
            let joined = format!("{}{}", &out[..start], stop.map_or("", |s| &out[s + 1..]));
            out = js::trim(&SPACES.replace_all(&joined, " ")).to_owned();
            if out.is_empty() {
                out = format!("[Add if true: {}]", js::slice(&claim.text, 0, Some(80)));
            }
        }
        out
    };
    fn walk(value: &Value, fix: &mut dyn FnMut(&str) -> String) -> Value {
        match value {
            Value::String(text) => Value::String(fix(text)),
            Value::Array(items) => Value::Array(items.iter().map(|v| walk(v, fix)).collect()),
            Value::Object(fields) => Value::Object(fields.iter().map(|(k, v)| (k.clone(), walk(v, fix))).collect()),
            other => other.clone(),
        }
    }
    let mut files = after.clone();
    for (path, id) in page_files(after, before) {
        let Some(page) = page_of(after, &id) else { continue };
        let mut page = page.as_object().cloned().unwrap_or_default();
        let body: Vec<Value> = page
            .get("body")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(|node| {
                let mut n = node.as_object().cloned().unwrap_or_default();
                if let Some(props) = n.get("props").filter(|p| !p.is_null()).cloned() {
                    n.insert("props".into(), walk(&props, &mut |t| fix(t, &mut left_out)));
                }
                if let Some(children) = n.get("children").filter(|c| !c.is_null()).cloned() {
                    n.insert("children".into(), walk(&children, &mut |t| fix(t, &mut left_out)));
                }
                Value::Object(n)
            })
            .collect();
        page.insert("body".into(), Value::Array(body));
        set_file(&mut files, &path, write_json(&Value::Object(page)));
    }
    (files, left_out)
}

fn anchor_types(anchor: &str) -> Vec<String> {
    let known: &[&str] = match anchor {
        "faq" | "questions" => &["faq"],
        "services" | "treatments" | "features" | "offer" => &["features"],
        "pricing" | "prices" | "plans" => &["pricing"],
        "reviews" | "testimonials" => &["testimonials"],
        "steps" | "process" | "how-it-works" => &["steps"],
        "about" | "why" => &["feature-row"],
        "contact" => &["cta", "footer"],
        "book" | "booking" | "start" => &["cta"],
        "hours" => &["footer"],
        _ => return vec![anchor.to_owned()],
    };
    known.iter().map(|k| (*k).to_owned()).collect()
}

static OUTSIDE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(https?:|mailto:|tel:)").expect("outside"));

fn node_at<'a>(body: &'a mut [Value], path: &[usize]) -> Option<&'a mut Map<String, Value>> {
    let (first, rest) = path.split_first()?;
    let node = body.get_mut(*first)?.as_object_mut()?;
    if rest.is_empty() {
        return Some(node);
    }
    let children = node.get_mut("children")?.as_array_mut()?;
    node_at(children, rest)
}

fn collect(nodes: &[Value], at: &[usize], out: &mut Vec<Vec<usize>>) {
    for (i, node) in nodes.iter().enumerate() {
        let mut path = at.to_vec();
        path.push(i);
        out.push(path.clone());
        if let Some(children) = node.get("children").and_then(Value::as_array) {
            collect(children, &path, out);
        }
    }
}

pub fn fix_menu_links(before: &Files, after: &Files) -> (Files, Vec<String>) {
    let paths: BTreeSet<String> = site_of(after).get("pages").and_then(Value::as_array).map(|p| p.iter().map(|p| str_of(p.get("path"))).collect()).unwrap_or_default();
    let mut dropped = Vec::new();
    let mut files = after.clone();
    let menus = ["header", "footer", "menu"];
    for (path, id) in page_files(after, before) {
        let Some(page) = page_of(after, &id) else { continue };
        let mut page = page.as_object().cloned().unwrap_or_default();
        let mut body = page.get("body").and_then(Value::as_array).cloned().unwrap_or_default();
        let mut all = Vec::new();
        collect(&body, &[], &mut all);
        let mut ids: BTreeSet<String> = BTreeSet::new();
        for at in &all {
            if let Some(Value::String(id)) = node_at(&mut body, at).and_then(|n| n.get("props")).and_then(|p| p.get("id")) {
                ids.insert(id.clone());
            }
        }
        for at in &all {
            let Some(node) = node_at(&mut body, at) else { continue };
            if !menus.contains(&str_of(node.get("type")).as_str()) || !matches!(node.get("props").and_then(|p| p.get("links")), Some(Value::Array(_))) {
                continue;
            }
            let links = node.get("props").and_then(|p| p.get("links")).and_then(Value::as_array).cloned().unwrap_or_default();
            let mut kept_links = Vec::new();
            for link in links {
                let href = link.get("href").and_then(Value::as_str).unwrap_or("").to_owned();
                let label = link.get("label").and_then(Value::as_str).unwrap_or("").to_owned();
                let to: Option<String> = if href == "#add-link" || OUTSIDE.is_match(&href) {
                    Some(href.clone())
                } else if href.starts_with('/') {
                    let bare = href.split(['?', '#']).next().unwrap_or(&href);
                    paths.contains(bare).then(|| href.clone())
                } else if !href.starts_with('#') {
                    Some(href.clone())
                } else {
                    let anchor = href[1..].to_owned();
                    if ids.contains(&anchor) {
                        Some(href.clone())
                    } else {
                        let types = anchor_types(&anchor);
                        let holder = all.iter().find(|p| {
                            let Some(n) = node_at(&mut body.clone(), p).map(|n| str_of(n.get("type"))) else { return false };
                            !menus.contains(&n.as_str()) && types.contains(&n)
                        });
                        match holder.cloned() {
                            None => None,
                            Some(hp) => {
                                let holder = node_at(&mut body, &hp);
                                match holder {
                                    None => None,
                                    Some(holder) => {
                                        let existing = holder.get("props").and_then(|p| p.get("id")).and_then(Value::as_str).filter(|i| !i.is_empty()).map(str::to_owned);
                                        match existing {
                                            Some(id) => Some(format!("#{id}")),
                                            None => {
                                                let mut props = holder.get("props").and_then(Value::as_object).cloned().unwrap_or_default();
                                                props.insert("id".into(), json!(anchor));
                                                holder.insert("props".into(), Value::Object(props));
                                                ids.insert(anchor.clone());
                                                Some(href.clone())
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                };
                match to {
                    Some(to) if to == href => kept_links.push(link),
                    Some(to) => {
                        let mut link = link.as_object().cloned().unwrap_or_default();
                        link.insert("href".into(), json!(to));
                        kept_links.push(Value::Object(link));
                    }
                    None => dropped.push(if label.is_empty() { href } else { label }),
                }
            }
            if let Some(node) = node_at(&mut body, at) {
                let mut props = node.get("props").and_then(Value::as_object).cloned().unwrap_or_default();
                props.insert("links".into(), Value::Array(kept_links));
                node.insert("props".into(), Value::Object(props));
            }
        }
        page.insert("body".into(), Value::Array(body));
        set_file(&mut files, &path, write_json(&Value::Object(page)));
    }
    (files, dropped)
}
