// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use madops_base::json::JsonObject;
use madops_base::seams::copying::{Exported, Ref, SetupCaller, SetupError, SetupKind, id_key, is_missing_object, is_missing_tool, is_switched_off, setup_kind};
use regex::Regex;
use serde_json::{Value, json};

use crate::snapshot::{is_unseen, label_of, push_unique};

pub const ADDRESSES: &str = "addresses";
const ADD_OWN: &str = "[Add your own link]";
const ADD_OWN_PLACE: &str = "#add-your-own-link";
const ADD_OWN_ADDRESS: &str = "https://example.com/add-your-own-link";
const CALENDAR: &str = "calendar";
const GROUP: &str = "calendar-group";
const FORM: &str = "form";
const SITE: &str = "site";
const PORTAL: &str = "portal";
const REVIEWS: &str = "review-page";
const PAY: &str = "payment-link";
const LINK: &str = "trigger-link";
const SHORT: &str = "short-link";

const UNSEEN: &str = "unseen";

static ADDRESS: LazyLock<Regex> = LazyLock::new(|| {
    let label = "[A-Za-z0-9](?:[A-Za-z0-9-]*[A-Za-z0-9])?";
    let host = format!(r"(?:(?:https?:)?//)?{label}(?:\.{label})+(?::[0-9]+)?");
    Regex::new(&format!(r"(?i)({host})?(/(?:book|f|portal|reviews|links|go|qr)/[A-Za-z0-9_-]+)|({host})")).expect("address")
});
static FIELD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{\{[^{}|]*").expect("merge field"));
static REST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"^(?:\{\{[^{}]*\}\}|[^\s"'<>\\){}])*"#).expect("rest of an address"));

type Looked = (JsonObject, Vec<&'static str>, Vec<String>);
struct Known(Result<Arc<Looked>, SetupError>);

enum Becomes {
    Same,
    Own(String),
    Gone,
}

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

fn stand_in(kind: &str) -> &'static str {
    match kind {
        SITE => ADD_OWN_PLACE,
        "email-template" => "",
        "workflow" | "custom-value" => ADD_OWN,
        _ => ADD_OWN_ADDRESS,
    }
}

async fn asked(c: &SetupCaller, tool: &str, input: Value, key: &str) -> Result<(Value, bool), SetupError> {
    match c.call_value(tool, input, Some(&format!("address:{key}"))).await {
        Err(error @ SetupError::Failed(_)) => Ok((Value::Null, !is_missing_tool(&error) && !is_switched_off(&error) && !is_missing_object(&error))),
        got => Ok((got?, false)),
    }
}

async fn read(c: &SetupCaller, tool: &str, input: Value, key: &str) -> Result<Value, SetupError> {
    Ok(asked(c, tool, input, key).await?.0)
}

async fn rows(c: &SetupCaller, tool: &str, list: &str) -> Result<(Vec<Value>, bool), SetupError> {
    let mut out = Vec::new();
    let mut input = json!({ "limit": 200 });
    loop {
        let (mut got, refused) = asked(c, tool, input.clone(), &format!("{tool}:{}", out.len())).await?;
        if let Value::Array(more) = got[list].take() {
            out.extend(more);
        }
        if !got["cursor"].is_string() {
            return Ok((out, refused));
        }
        input["cursor"] = got["cursor"].take();
    }
}

fn host_of(written: &str) -> String {
    written.to_lowercase().rsplit("//").next().unwrap_or_default().to_owned()
}

fn twin(host: &str) -> String {
    host.strip_prefix("www.").map_or_else(|| format!("www.{host}"), str::to_owned)
}

fn parts(url: &str) -> (Option<String>, Option<&str>) {
    ADDRESS.captures(url).map_or((None, None), |m| (m.get(1).or(m.get(3)).map(|o| host_of(o.as_str())), m.get(2).map(|p| p.as_str())))
}

fn may_open(path: Option<&str>, schemed: bool) -> Option<&'static str> {
    match path.map(|path| path.split('/').nth(1).unwrap_or_default().to_lowercase()).as_deref() {
        Some("book") => Some(CALENDAR),
        Some("portal") => Some(PORTAL),
        Some("reviews") => Some(REVIEWS),
        Some("links") => Some(PAY),
        Some("go" | "qr") => Some(LINK),
        Some(_) => Some(SITE),
        None => schemed.then_some(SITE),
    }
}

fn add(out: &mut JsonObject, url: &str, named: bool, mut opens: Value) {
    let key = match parts(url) {
        (origin, Some(path)) => {
            if named {
                opens["origin"] = json!(origin);
            }
            path.to_owned()
        }
        (Some(origin), None) => origin,
        _ => return,
    };
    out.insert(key, opens);
}

async fn known(c: &SetupCaller) -> Result<Looked, SetupError> {
    let (mut out, mut unseen) = (JsonObject::new(), Vec::new());
    let mut look = |refused: bool, kind| {
        if refused {
            unseen.push(kind);
        }
    };
    let (calendars, refused) = asked(c, "calendars.list", json!({}), "calendars").await?;
    look(refused, CALENDAR);
    let calendars = calendars["calendars"].as_array().map_or(&[][..], Vec::as_slice);
    for calendar in calendars {
        let opens = json!({ "kind": CALENDAR, "id": calendar["id"], "name": calendar["name"] });
        add(&mut out, text(calendar, "link"), false, opens.clone());
        if calendar["customSlug"].is_string() {
            let (whole, refused) = asked(c, "calendars.get", json!({ "id": calendar["id"] }), text(calendar, "id")).await?;
            look(refused, CALENDAR);
            add(&mut out, text(&whole, "customLink"), true, opens);
        }
    }
    let (groups, refused) = asked(c, "calendars.groups.list", json!({}), "groups").await?;
    look(refused, CALENDAR);
    for group in groups["groups"].as_array().into_iter().flatten() {
        add(&mut out, text(group, "link"), false, json!({ "kind": GROUP, "id": group["id"], "name": group["name"] }));
    }
    let (projects, refused) = rows(c, "sites.projects.list", "projects").await?;
    look(refused, SITE);
    for project in projects {
        let form = project["formId"].as_str();
        let opens = json!({ "kind": if form.is_some() { FORM } else { SITE }, "id": form.or(project["id"].as_str()), "name": project["name"] });
        if let Some(form) = form {
            add(&mut out, &format!("/f/{form}"), false, opens.clone());
        }
        if project["domain"].is_string() {
            let (whole, refused) = asked(c, "sites.projects.get", json!({ "id": project["id"] }), text(&project, "id")).await?;
            look(refused, SITE);
            add(&mut out, text(&whole["live"], "url"), false, opens.clone());
        }
        add(&mut out, text(&project, "url"), false, opens);
    }
    for (kind, tool) in OWN_PAGES {
        let (page, refused) = asked(c, tool, json!({}), kind).await?;
        look(refused, kind);
        add(&mut out, text(&page, "url"), true, json!({ "kind": kind }));
    }
    let (links, refused) = rows(c, "payments.links.list", "links").await?;
    look(refused, PAY);
    for link in links {
        add(&mut out, text(&link, "url"), false, json!({ "kind": PAY, "id": link["id"], "name": link["name"] }));
    }
    let (links, refused) = rows(c, "links.list", "links").await?;
    look(refused, LINK);
    for link in links {
        let opens = json!({ "kind": if link["kind"] == "trigger" { LINK } else { SHORT }, "id": link["id"], "name": link["name"] });
        add(&mut out, text(&link, "shortUrl"), false, opens.clone());
        add(&mut out, text(&link, "qrUrl"), false, opens);
    }
    let hosts = calendars.iter().filter_map(|calendar| parts(text(calendar, "link")).0).collect();
    Ok((out, unseen, hosts))
}

const OWN_PAGES: [(&str, &str); 2] = [(PORTAL, "memberships.portal.get"), (REVIEWS, "review-pages.get")];

fn part_of_more(before: &str, host: &str) -> bool {
    if host.starts_with("//") { before.ends_with(':') } else { !host.contains("//") && before.ends_with(|c: char| c.is_alphanumeric() || "@/.%-".contains(c)) }
}

fn opened_by<'a>(known: &'a JsonObject, host: Option<&str>, path: Option<&str>) -> Option<(&'a String, &'a Value)> {
    let known = |key: &str| known.get_key_value(key).filter(|(_, opens)| opens["kind"] != UNSEEN);
    let fits = |opens: &Value| host.is_none() || opens["origin"].is_null() || opens["origin"].as_str() == host;
    path.and_then(known).filter(|(_, opens)| fits(opens)).or_else(|| known(host?))
}

fn in_text(words: &str, known: &JsonObject, blank: &str, becomes: &mut dyn FnMut(&str, &Value) -> Becomes) -> Option<String> {
    let (mut out, mut at) = (String::new(), 0);
    for m in ADDRESS.captures_iter(words) {
        let whole = m.get(0)?;
        if whole.start() < at {
            continue;
        }
        let host = m.get(1).or(m.get(3));
        let origin = host.map(|o| host_of(o.as_str()));
        let before = &words[..whole.start()];
        if host.is_some_and(|o| part_of_more(before, o.as_str())) {
            continue;
        }
        let path = m.get(2).filter(|_| host.is_some() || !before.ends_with(|c: char| c.is_alphanumeric()));
        let Some((key, opens)) = opened_by(known, origin.as_deref(), path.map(|p| p.as_str())) else { continue };
        let end = if key.starts_with('/') { whole.end() } else { host.map_or(whole.end(), |host| host.end()) };
        let (own, end) = match becomes(key, opens) {
            Becomes::Same => continue,
            Becomes::Own(url) => {
                let url = url.trim_end_matches('/').to_owned();
                let end = if !key.starts_with('/') && parts(&url).1.is_some() && words[end..].starts_with('/') { end + 1 } else { end };
                (url, end)
            }
            Becomes::Gone => {
                let end = end + REST.find(&words[end..]).map_or(0, |rest| rest.end());
                let after = &words[end..];
                let whole_value = before.is_empty() && after.is_empty();
                let alone = (before.is_empty() || before.ends_with(['"', '\'']) || before.ends_with("](")) && (after.is_empty() || after.starts_with(['"', '\'', ')']) || after.starts_with("\\\""));
                (if whole_value || (alone && blank == ADD_OWN_PLACE) { blank } else if alone { "" } else { ADD_OWN }.to_owned(), end)
            }
        };
        out.push_str(&words[at..whole.start()]);
        out.push_str(&own);
        at = end;
    }
    (at > 0).then(|| out + &words[at..])
}

fn each(value: &mut Value, known: &JsonObject, blank: &str, becomes: &mut dyn FnMut(&str, &Value) -> Becomes) {
    match value {
        Value::String(words) => {
            if let Some(next) = in_text(words, known, blank, becomes) {
                *words = next;
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|item| each(item, known, blank, becomes)),
        Value::Object(map) => map.values_mut().for_each(|item| each(item, known, blank, becomes)),
        _ => {}
    }
}

fn words_in(value: &Value, seen: &mut dyn FnMut(&str)) {
    match value {
        Value::String(words) => seen(&FIELD.replace_all(words, " ")),
        Value::Array(items) => items.iter().for_each(|item| words_in(item, seen)),
        Value::Object(map) => map.values().for_each(|item| words_in(item, seen)),
        _ => {}
    }
}

pub fn carried(kind: &dyn SetupKind, definition: &mut JsonObject) {
    let known = definition.get(ADDRESSES).cloned();
    kind.carried(definition);
    if let Some(Value::Object(mut known)) = known {
        let mut left = String::new();
        definition.values().for_each(|value| words_in(value, &mut |words| left.extend([words, " "])));
        let hosts = left.to_lowercase();
        known.retain(|key, _| if key.starts_with('/') { left.contains(key.as_str()) } else { hosts.contains(&key.to_lowercase()) });
        definition.insert(ADDRESSES.into(), Value::Object(known));
    }
}

pub async fn note(from: &SetupCaller, item: &mut Exported) -> Result<(), SetupError> {
    let whole = |known: &Value| known.as_object().is_some_and(|known| known.values().all(|opens| opens["kind"] != UNSEEN));
    if item.definition.get(ADDRESSES).is_some_and(whole) {
        return Ok(());
    }
    let saved = item.definition.shift_remove(ADDRESSES);
    let mut written: Vec<(Option<String>, Option<String>, Option<&'static str>)> = Vec::new();
    for value in item.definition.values() {
        words_in(value, &mut |words| {
            written.extend(ADDRESS.captures_iter(words).filter_map(|m| {
                let host = m.get(1).or(m.get(3)).map(|o| o.as_str());
                if host.is_some_and(|o| part_of_more(&words[..m.get(0).map_or(0, |whole| whole.start())], o)) {
                    return None;
                }
                let path = m.get(2).map(|p| p.as_str());
                Some((path.map(str::to_owned), host.map(host_of), may_open(path, host.is_some_and(|o| o.contains("//")))))
            }));
        });
    }
    if written.is_empty() {
        return Ok(());
    }
    let looked = from.local(|| async { Known(known(from).await.map(Arc::new)) }).await.0.clone()?;
    let (known, unseen, hosts) = &*looked;
    let (before, mut found): (JsonObject, JsonObject) = saved.and_then(|saved| saved.as_object().cloned()).unwrap_or_default().into_iter().partition(|(_, opens)| opens["kind"] == UNSEEN);
    for value in item.definition.values_mut() {
        each(value, known, "", &mut |key, opens| {
            if !found.contains_key(key) {
                found.insert(key.to_owned(), opens.clone());
            }
            Becomes::Same
        });
    }
    for opens in found.values() {
        let used = Ref { kind: text(opens, "kind").to_owned(), id: text(opens, "id").to_owned() };
        if setup_kind(&used.kind).is_some() && !item.refs.contains(&used) {
            item.refs.push(used);
        }
    }
    for (path, host, may) in written {
        if opened_by(&found, host.as_deref(), path.as_deref()).is_some() {
            continue;
        }
        let earlier = may == Some(CALENDAR) && host.as_ref().is_some_and(|host| hosts.contains(host));
        let twin = host.as_ref().is_some_and(|host| known.contains_key(&twin(host)));
        let name = host.unwrap_or_default() + path.as_deref().unwrap_or_default();
        if earlier || twin || before.contains_key(&name) || may.is_some_and(|kind| unseen.contains(&kind)) {
            found.insert(name.clone(), json!({ "kind": UNSEEN, "name": name }));
        }
    }
    item.definition.insert(ADDRESSES.into(), Value::Object(found));
    Ok(())
}

fn unchecked(opens: &Value) -> Option<String> {
    (opens["kind"] == UNSEEN).then(|| format!("It could not be checked what {} opens, so that address stays as it is. Check that it is right here.", text(opens, "name")))
}

fn key_of(opens: &Value) -> String {
    id_key(text(opens, "kind"), text(opens, "id"))
}

async fn address_here(c: &SetupCaller, key: &str, kind: &str, id: Option<&str>) -> Result<Option<String>, SetupError> {
    if let Some((_, tool)) = OWN_PAGES.iter().find(|(own, _)| *own == kind) {
        return Ok(read(c, tool, json!({}), kind).await?["url"].as_str().map(str::to_owned));
    }
    let Some(id) = id else { return Ok(None) };
    let input = json!({ "id": id });
    Ok(match kind {
        CALENDAR => read(c, "calendars.get", input, id).await?["url"].as_str().map(str::to_owned),
        FORM => read(c, "sites.forms.get", input, id).await?["url"].as_str().map(str::to_owned),
        LINK => read(c, "links.get", input, id).await?[if key.starts_with("/qr/") { "qrUrl" } else { "shortUrl" }].as_str().map(str::to_owned),
        SITE => rows(c, "sites.projects.list", "projects").await?.0.iter().find(|p| p["id"] == id).and_then(|p| p["url"].as_str()).map(str::to_owned),
        GROUP => {
            let groups = read(c, "calendars.groups.list", json!({}), "groups").await?;
            let Some(group) = groups["groups"].as_array().and_then(|all| all.iter().find(|g| g["id"] == id)) else { return Ok(None) };
            let first = read(c, "calendars.get", json!({ "id": group["calendarIds"][0] }), text(&group["calendarIds"], "0")).await?;
            parts(text(group, "link")).1.and_then(|path| Some(format!("{}{path}", text(&first, "url").split_once("/book/")?.0)))
        }
        _ => None,
    })
}

async fn taken_out(c: &SetupCaller, opens: &Value, would: bool) -> String {
    let kind = text(opens, "kind");
    let what = match kind {
        PORTAL => "Client Portal".to_owned(),
        REVIEWS => "review page".to_owned(),
        PAY => "payment link".to_owned(),
        SHORT => "short link".to_owned(),
        _ => label_of(kind).to_owned(),
    };
    let name = if text(opens, "name").is_empty() || is_unseen(c, kind).await { String::new() } else { format!(" \"{}\"", text(opens, "name")) };
    format!("Its link to the {what}{name} {} taken out, as there is no copy of that here. Add your own link.", if would { "would be" } else { "was" })
}

pub async fn own(c: &SetupCaller, kind: &str, definition: &mut JsonObject, ids: &JsonObject) -> Result<Vec<String>, SetupError> {
    let Some(Value::Object(known)) = definition.shift_remove(ADDRESSES) else { return Ok(Vec::new()) };
    let (mut here, mut said) = (HashMap::new(), Vec::new());
    for (key, opens) in &known {
        if let Some(line) = unchecked(opens) {
            push_unique(&mut said, &line);
            continue;
        }
        match address_here(c, key, text(opens, "kind"), ids.get(&key_of(opens)).and_then(Value::as_str)).await? {
            Some(url) => {
                here.insert(key.clone(), url);
            }
            None => push_unique(&mut said, &taken_out(c, opens, false).await),
        }
    }
    for value in definition.values_mut() {
        each(value, &known, stand_in(kind), &mut |key, _| here.get(key).map_or(Becomes::Gone, |url| Becomes::Own(url.clone())));
    }
    Ok(said)
}

pub async fn lost(c: &SetupCaller, item: &Exported, comes: impl Fn(&str) -> bool) -> Result<Vec<String>, SetupError> {
    let mut said = Vec::new();
    for opens in item.definition.get(ADDRESSES).and_then(Value::as_object).into_iter().flat_map(|known| known.values()) {
        if let Some(line) = unchecked(opens) {
            push_unique(&mut said, &line);
        } else if !comes(&key_of(opens)) && address_here(c, "", text(opens, "kind"), None).await?.is_none() {
            push_unique(&mut said, &taken_out(c, opens, true).await);
        }
    }
    Ok(said)
}
