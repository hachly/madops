// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::borrow::Cow;
use std::sync::LazyLock;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures::future::BoxFuture;
use madops_base::context::{Ctx, OutsideAgain, OutsideOptions};
use madops_base::error::{Error, NeedsPerson};
use madops_base::indexmap::{IndexMap, IndexSet};
use madops_base::js::{js_keys, node_base64};
use madops_base::seams::declared::sites::SiteDrawing;
use madops_base::shared::FRAME_GROWS;
use madops_base::shared::html_text::HtmlElement;
use madops_base::shared::js;
use madops_base::tenant::send_limit_may_hold;
use madops_base::tool::SensitiveKind;
use madops_base::url::Url;
use madops_base::urls;
use regex::Regex;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::drawing::Renderer;
use crate::html::{Event, events};
use crate::tools::chat_widgets::CHAT_LOADER;
use crate::visitors::consent::{CONSENT_LOADER, FRAME_LOADER, PERSON_LOADER};

type Executables = IndexMap<String, IndexSet<String>>;

static URL_IN_CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i-u)\b(?:https?:|wss?:)?//([a-z0-9-]+(?:\.[a-z0-9-]+)+)").expect("address in script"));
static ADDRESS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i-u)^(?:[a-z][a-z0-9+.-]*:)?//").expect("absolute address"));
static BASE: LazyLock<Url> = LazyLock::new(|| Url::parse("https://site.invalid/").expect("base address"));
static REFRESH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"(?i-u:url){0}*={0}*(?i-u:javascript|data):", js::SPACE_CLASS)).expect("refresh address"));
static REL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i-u)\b(modulepreload|import|serviceworker)\b").expect("script link"));

fn hash(text: &str) -> String {
    URL_SAFE_NO_PAD.encode(&Sha256::digest(text.as_bytes())[..24])
}

fn hosts_in(text: &str) -> impl Iterator<Item = String> + '_ {
    URL_IN_CODE.captures_iter(text).map(|m| m[1].to_ascii_lowercase())
}

fn host_of(address: &str) -> Option<String> {
    let trimmed = js::trim(address);
    if !ADDRESS.is_match(trimmed) {
        return None;
    }
    let url = urls::join(&BASE, trimmed).ok()?;
    Some(js::to_lower(url.host_str().unwrap_or("")))
}

fn open_tag(element: &HtmlElement, xml: bool, out: &mut Executables, form_base: &str) {
    let mut attrs = IndexMap::new();
    for (name, value) in &element.attribs {
        let attr = if xml { Cow::Owned(js::to_lower(name)) } else { Cow::Borrowed(name.as_str()) };
        attrs.entry(attr).or_insert(value.as_str());
    }
    for (attr, &value) in &attrs {
        if attr.starts_with("on") {
            out.entry(format!("handler:{attr}:{}", hash(value))).or_default().extend(hosts_in(value));
        }
        let trimmed = js::trim_start(value);
        let starts = |prefix: &str| trimmed.get(..prefix.len()).is_some_and(|s| s.eq_ignore_ascii_case(prefix));
        if starts("javascript:") || starts("vbscript:") || (starts("data:text/html") && attr != "content") {
            out.entry(format!("js-url:{attr}:{}", hash(value))).or_default().extend(hosts_in(value));
        }
    }
    let attr = |name: &str| attrs.get(name).copied();
    let mut address = |kind: &str, value: &str| {
        let host = host_of(value);
        if kind != "form" || host.is_some() {
            out.entry(format!("{kind}:{}", js::trim(value))).or_default().extend(host);
        }
    };
    match element.name.to_ascii_lowercase().as_str() {
        "script" => {
            if let Some(src) = attr("src") {
                address("script-src", src);
            }
        }
        "iframe" | "frame" | "embed" | "object" | "applet" | "portal" => {
            if let Some(src) = attr("src").or_else(|| attr("data")).or_else(|| attr("code"))
                && !src.is_empty()
                && !js::trim(src).starts_with(form_base)
            {
                address("frame", src);
            }
            if let Some(doc) = attr("srcdoc") {
                out.entry(format!("frame-doc:{}", hash(doc))).or_default().extend(hosts_in(doc));
            }
        }
        "base" => {
            if let Some(href) = attr("href") {
                address("base", href);
            }
        }
        "form" | "button" | "input" => {
            let key = if element.name.eq_ignore_ascii_case("form") { "action" } else { "formaction" };
            if let Some(action) = attr(key) {
                address("form", action);
            }
        }
        "meta" if attr("http-equiv").unwrap_or("").to_ascii_lowercase().contains("refresh") => {
            if let Some(content) = attr("content").filter(|v| REFRESH.is_match(v)) {
                out.entry(format!("js-url:meta:{}", hash(content))).or_default();
            }
        }
        "link" if REL.is_match(attr("rel").unwrap_or("")) => {
            if let Some(href) = attr("href") {
                address("script-src", href);
            }
        }
        _ => {}
    }
}

fn read_html(file: &str, text: &str, out: &mut Executables, form_base: &str, ours: &IndexSet<String>) {
    let xml = file.ends_with(".svg");
    let nodes = crate::html::document(text, xml);
    let mut script = None;
    let mut inline = String::new();
    for event in events(&nodes) {
        match event {
            Event::Open(element) => {
                open_tag(element, xml, out, form_base);
                if element.name.eq_ignore_ascii_case("script") {
                    script = Some(element);
                    inline.clear();
                }
            }
            Event::Text(data) if script.is_some() => inline.push_str(data),
            Event::Close(name) if name.eq_ignore_ascii_case("script") => {
                let Some(element) = script.take() else { continue };
                let kind = element.attribs.iter().find(|(key, _)| key.eq_ignore_ascii_case("type")).map_or("", |(_, v)| js::trim(v)).to_ascii_lowercase();
                if js::trim(&inline).is_empty() || matches!(kind.as_str(), "application/ld+json" | "application/json") {
                    continue;
                }
                let key = hash(&inline);
                let prefix = if kind == "importmap" {
                    "importmap"
                } else if ours.contains(&key) {
                    continue;
                } else {
                    "script"
                };
                out.entry(format!("{prefix}:{key}")).or_default().extend(hosts_in(&inline));
            }
            _ => {}
        }
    }
}

fn executables_of(files: &Map<String, Value>, form_base: &str, ours: &IndexSet<String>) -> Executables {
    let mut out = Executables::new();
    for path in js_keys(files) {
        if path == "_site.json" {
            continue;
        }
        let file = &files[path];
        let kind = file["contentType"].as_str().unwrap_or("").to_ascii_lowercase();
        let body = file["body"].as_str().unwrap_or("");
        let bytes;
        let text = if file.get("base64") == Some(&Value::Bool(true)) {
            bytes = node_base64(body);
            String::from_utf8_lossy(&bytes)
        } else {
            Cow::Borrowed(body)
        };
        let ext = path.rsplit_once('.').map(|(_, suffix)| suffix.to_ascii_lowercase()).unwrap_or_default();
        if kind.contains("javascript") || kind.contains("wasm") || matches!(ext.as_str(), "js" | "mjs" | "cjs") {
            out.insert(format!("file:{path}:{}", hash(if kind.contains("wasm") { body } else { &text })), hosts_in(&text).collect());
        } else if kind.starts_with("text/html") || kind.contains("svg") || kind.contains("xml") || matches!(ext.as_str(), "htm" | "html" | "svg" | "xhtml") {
            read_html(path, &text, &mut out, form_base, ours);
        }
    }
    out
}

pub fn may_hold_code(ctx: &Ctx) -> bool {
    !ctx.yes_of_a_person() && send_limit_may_hold(&ctx.tenant, ctx.grant_id.as_deref())
}

pub async fn build_outside<F>(ctx: &Ctx, work: F) -> Result<Value, Error>
where
    F: FnOnce() -> BoxFuture<'static, Result<Value, Error>> + Send + 'static,
{
    if may_hold_code(ctx) {
        return work().await;
    }
    ctx.services.outside(Box::new(move |_caller| work()), Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::Reads) })).await
}

pub struct CodeChange {
    pub next: Map<String, Value>,
    pub live: Option<Map<String, Value>>,
}

pub async fn hold_new_code(ctx: &Ctx, renderer: &Renderer, form_base: &str, changes: &[CodeChange]) -> Result<(), Error> {
    if !may_hold_code(ctx) {
        return Ok(());
    }
    let facts = renderer.facts().await?;
    let ours = facts.library_scripts.iter().map(|(_, code)| code.as_str()).chain([CONSENT_LOADER, PERSON_LOADER, FRAME_LOADER, CHAT_LOADER, FRAME_GROWS]).map(hash).collect();
    let mut count = 0usize;
    let mut hosts = IndexSet::new();
    for change in changes {
        let next = executables_of(&change.next, form_base, &ours);
        let live = change.live.as_ref().map(|files| executables_of(files, form_base, &ours)).unwrap_or_default();
        for (key, names) in next {
            if !live.contains_key(&key) {
                count += 1;
                hosts.extend(names);
            }
        }
    }
    if count == 0 {
        return Ok(());
    }
    let named: Vec<String> = hosts.into_iter().take(50).collect();
    let mut to: Vec<Value> = named.iter().map(|h| json!(h)).collect();
    to.push(json!("any address code in visitors' browsers sends to"));
    let limit = match ctx.tools().call("send-limits.check", json!({ "to": to })).await?.into_result() {
        Ok(data) if data.get("holds") == Some(&Value::Bool(true)) => "The Send limit is on".to_owned(),
        Ok(_) => return Ok(()),
        Err(error) => format!("The Send limit could not be read ({})", error.message),
    };
    let where_ = if named.is_empty() { String::new() } else { format!(" It names {}.", named.join(", ")) };
    let n = count;
    let s = if n == 1 { "" } else { "s" };
    Err(Error::NeedsPerson(NeedsPerson {
        kind: SensitiveKind::SendOutsideLimit,
        message: format!(
            "{limit}, and this puts code live that runs in visitors' browsers ({n} new script{s}, handler{s} or frame{s}), which can send what they type, and their cookies, anywhere.{where_} A person approves putting it live."
        ),
        count: None,
        cost: None,
        later: false,
    }))
}
