// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashSet};
use std::sync::LazyLock;

use madops_base::front::start::whatwg_url;
use madops_base::json::{JsonObject, stringify};
use madops_base::seams::copying::{Exported, Placement, Ref, SetupCaller, SetupError, SetupKind, id_key, ids_in, is_forbidden, is_missing_object, is_missing_tool, moved};
use madops_base::shared::domain_name::is_domain_name;
use madops_base::shared::js::{to_lower, trim};
use regex::Regex;
use serde_json::{Value, json};

use crate::{
    Kind::{self, *},
    fit::{everything_here, own_zone, without_zone},
    list,
    shape::{Fields, fields, holds, non_null, object, reference, select},
};

pub const ALONG: &str = "along";

const ROOMS: &str = "rooms";
const PAGES: &str = "bookingPages";
const METRICS: &str = "metrics";
const FILTERS: &str = "filters";
const LINKS: &str = "links";
const PICTURES: &str = "pictures";
const AGENT: &str = "agent";
const FIELDS: &str = "fields";
const FOLDER: &str = "folder";
const SKUS: &str = "skus";
const CAP: &str = "dailyCap";
const LOOK: &str = "look";
const HOSTS: &str = "hosts";
const THEME: &str = "theme";
const USUAL: &str = "isDefault";

pub fn called(row: &Value) -> String {
    to_lower(trim(row.text("name").unwrap_or_default()))
}

pub async fn gather(kind: Kind, from: &SetupCaller, d: &JsonObject) -> Result<JsonObject, SetupError> {
    let mut out = JsonObject::new();
    if kind == Calendar && d.field("resources").is_object() {
        out.insert(ROOMS.into(), json!(rooms_of(from, d).await?));
    }
    if kind == Dashboard {
        if d.items("widgets").iter().any(|w| w.text("metric").is_some_and(|m| m.starts_with("custom:"))) {
            out.insert(METRICS.into(), json!(metrics_of(from, d).await));
        }
        let fields = fields_of(from, &json!([d.field("widgets"), out.field(METRICS)])).await;
        if !fields.is_empty() {
            out.insert(FIELDS.into(), json!(fields));
        }
    }
    let mut said = d.clone();
    said.retain(|key, _| kind != Calendar || !matches!(key.as_str(), "url" | "embed"));
    let pages = pages_in(from, said).await;
    if !pages.is_empty() {
        out.insert(PAGES.into(), Value::Object(pages));
    }
    Ok(out)
}

pub async fn of_object(kind: Kind, from: &SetupCaller, out: &mut Exported) -> JsonObject {
    let mut more = JsonObject::new();
    let id = out.source_id.clone();
    let get = || async { from.call_value(&kind.tool("get"), json!({"id": id}), Some(&format!("along:{id}"))).await.unwrap_or_default() };
    match kind {
        CustomField => {
            let record = out.definition.text("kind").unwrap_or("contact").to_owned();
            let got = from.call_value("custom-fields.list", json!({"kind": record}), Some(&format!("along:{record}"))).await.unwrap_or_default();
            let Some(field) = got.items("fields").iter().find(|f| f["id"] == *id) else { return more };
            if let Some(folder) = got.items("folders").iter().find(|f| f["id"] == field["folderId"] && f["isDefault"] != true) {
                more.insert(FOLDER.into(), folder["name"].clone());
            }
            let pictures: JsonObject = fields(&field["optionImages"]).iter().map(|(option, picture)| (option.clone(), picture["url"].clone())).collect();
            if !pictures.is_empty() {
                more.insert(PICTURES.into(), Value::Object(pictures));
            }
        }
        LiveAgent => {
            let got = from.call_value("live-ai-agents.limits.get", json!({"agentId": id}), Some(&format!("cap:{id}"))).await.unwrap_or_default();
            if got[CAP].is_object() {
                more.insert(CAP.into(), got[CAP].clone());
            }
            let got = get().await;
            if holds(&got["needs"]) {
                more.insert("needs".into(), got["needs"].clone());
            }
        }
        Form => {
            let got = get().await;
            if got[THEME].is_object() {
                more.insert(THEME.into(), got[THEME].clone());
            }
        }
        ReviewWidget if get().await[USUAL] == true => drop(more.insert(USUAL.into(), json!(true))),
        KnowledgeBase => {
            if get().await.items("sources").iter().any(|s| s["kind"] == "site" && s["refresh"] != "never") {
                out.left.push("Its website pages came as they were and don't refresh: add this business's own website.".into());
            }
        }
        ChatWidget => {
            let got = get().await;
            if got["agentId"].is_string() || holds(&got["projectIds"]) {
                more.insert(AGENT.into(), Value::Object(select(fields(&got), &["agentId", "agentMode", "projectIds"])));
            }
            if holds(&got["allowedHosts"]) {
                out.left.push("It opened on named websites only. Here it opens on any, until you name them.".into());
            }
        }
        Product => {
            let got = get().await;
            let skus: Vec<_> = got.items("variants").iter().filter(|v| holds(&v["sku"])).map(|v| select(fields(v), &["options", "sku"])).collect();
            if !skus.is_empty() {
                more.insert(SKUS.into(), json!(skus));
            }
            let pictures = non_null(fields(&got), &["imageUrl", "moreImageUrls"]);
            if pictures.contains_key("imageUrl") || holds(pictures.field("moreImageUrls")) {
                more.insert(PICTURES.into(), Value::Object(pictures));
            }
        }
        Dashboard => {
            let got = &get().await["dashboard"];
            let mut filters = JsonObject::new();
            for (i, widget) in got.items("widgets").iter().enumerate() {
                if !ids_in(fields(&widget["filter"])).is_empty() {
                    filters.insert(i.to_string(), if travels(from, &widget["filter"]).await { widget["filter"].clone() } else { Value::Null });
                }
                if widget["imageFileId"].is_string() {
                    out.left.push("Its pictures stayed behind: add them again.".into());
                }
            }
            if !filters.is_empty() {
                more.insert(FILTERS.into(), Value::Object(filters));
            }
            if got["theme"]["fromBrand"] == false {
                more.insert(LOOK.into(), Value::Object(non_null(fields(&got["theme"]), &["accent", "font"])));
            }
            if holds(&got["embeds"][HOSTS]) {
                more.insert(HOSTS.into(), got["embeds"][HOSTS].clone());
            }
            if got["embeds"]["passIdentity"] == true {
                out.left.push("Its embedded pages were told who is looking. Here they aren't, until you switch that on.".into());
            }
        }
        CustomObject => {
            let own = format!("custom:{id}");
            let got = from.call_value("records.link-labels.list", json!({}), Some("links")).await.unwrap_or_default();
            let links: Vec<_> = got
                .items("labels")
                .iter()
                .filter(|l| l["automatic"] != true && (l["fromKind"] == own || l["toKind"] == own))
                .map(|l| {
                    let mut link = select(fields(l), &["name", "otherName", "fromKind", "toKind", "fromMany", "toMany"]);
                    link.values_mut().filter(|v| **v == own).for_each(|v| *v = Value::Null);
                    link
                })
                .collect();
            if !links.is_empty() {
                more.insert(LINKS.into(), json!(links));
            }
        }
        _ => {}
    }
    more
}

pub fn refs(along: &JsonObject) -> Vec<Ref> {
    let mut out: Vec<_> = fields(along.field(PAGES)).values().filter_map(Value::as_str).map(|id| reference(Calendar.kind(), id)).collect();
    out.extend(along.field(AGENT).text("agentId").map(|id| reference(LiveAgent.kind(), id)));
    out.extend(along.items(FIELDS).iter().filter_map(|f| f.text("id")).map(|id| reference(CustomField.kind(), id)));
    for link in along.items(LINKS) {
        out.extend(ids_in(fields(link)).iter().map(|id| reference(CustomObject.kind(), id)));
    }
    out
}

struct Products(Vec<Value>);

pub async fn products(from: &SetupCaller, d: &JsonObject) -> Vec<Ref> {
    let used = ids_in(d);
    if used.is_empty() || !["\"priceId", "\"productId"].iter().any(|key| stringify(&json!(d)).contains(key)) {
        return vec![];
    }
    let all = from.local(|| async { Products(list::products(from).await.unwrap_or_default()) }).await;
    let is_used = |row: &Value| row.text("id").is_some_and(|id| used.iter().any(|used| used == id));
    all.0.iter().filter(|p| is_used(p) || p.items("prices").iter().any(is_used)).filter_map(|p| p.text("id")).map(|id| reference(Product.kind(), id)).collect()
}

async fn rooms_of(from: &SetupCaller, d: &JsonObject) -> Result<Vec<JsonObject>, SetupError> {
    let Ok(got) = from.call_value("calendars.resources.list", json!({}), Some("rooms")).await else { return Ok(vec![]) };
    let zone = own_zone(from).await?;
    let mut out = vec![];
    for room in got.items("resources").iter().filter(|r| d.field("resources").strings("resourceIds").any(|id| r["id"] == id)) {
        let mut room = select(fields(room), &["id", "name", "timeZone", "hours"]);
        if room.text("timeZone") == zone.as_deref() {
            without_zone(&mut room);
        }
        out.push(room);
    }
    Ok(out)
}

pub async fn rooms(c: &SetupCaller, name: &str, need: &Value, at: &Placement, along: &JsonObject) -> Result<BTreeMap<String, String>, SetupError> {
    let here = c.call_value("calendars.resources.list", json!({}), Some(&format!("rooms:{name}"))).await?;
    let open: Vec<_> = here.items("resources").iter().filter(|r| r["deletedAt"].is_null()).collect();
    let mut out = BTreeMap::new();
    for id in need.strings("resourceIds") {
        let from = along.items(ROOMS).iter().find(|r| r["id"] == id);
        let known = at.parts.get(id).map_or(id, String::as_str);
        let found = open.iter().find(|r| r["id"] == known).or_else(|| open.iter().find(|r| from.is_some_and(|from| called(from) == called(r))));
        if let Some(room) = found.and_then(|r| r.text("id")) {
            out.insert(id.to_owned(), room.to_owned());
        } else if let Some(from) = from {
            let mut input = select(fields(from), &["name", "timeZone", "hours"]);
            let zone = match input.text("timeZone") {
                Some(zone) => zone.to_owned(),
                None => own_zone(c).await?.unwrap_or_else(|| "UTC".into()),
            };
            if from["hours"]["timeZone"].is_null() {
                input["hours"]["timeZone"] = json!(zone);
            }
            input.insert("timeZone".into(), json!(zone));
            let made = c.call_value("calendars.resources.create", Value::Object(input), Some(&format!("room:{id}"))).await?;
            out.insert(id.to_owned(), made.text("id").unwrap_or_default().to_owned());
        }
    }
    Ok(out)
}

fn with_what_it_counts<'a>(key: &str, all: &[&'a Value], out: &mut Vec<&'a Value>) {
    let Some(metric) = all.iter().find(|m| m["key"] == key).filter(|_| !out.iter().any(|m| m["key"] == key)) else { return };
    for part in metric["formula"].strings("metrics") {
        with_what_it_counts(part, all, out);
    }
    out.push(metric);
}

async fn travels(from: &SetupCaller, filter: &Value) -> bool {
    let used = ids_in(fields(filter));
    if used.is_empty() {
        return true;
    }
    let here = everything_here(from).await;
    used.iter().all(|id| here.0.contains_key(id))
}

fn each_field(value: &mut Value, change: &mut impl FnMut(&mut String)) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(|item| each_field(item, change)),
        Value::Object(map) => {
            for (key, value) in map {
                if matches!(key.as_str(), "field" | "dateBy" | "breakdowns" | "columns") { each_text(value, change) } else { each_field(value, change) }
            }
        }
        _ => {}
    }
}

async fn fields_of(from: &SetupCaller, used: &Value) -> Vec<JsonObject> {
    let mut keys = HashSet::new();
    each_field(&mut used.clone(), &mut |key| {
        keys.insert(key.clone());
    });
    if keys.is_empty() {
        return vec![];
    }
    let all = list::single(CustomField, from).await.unwrap_or_default();
    all.iter().filter(|f| f.text("key").is_some_and(|key| keys.contains(key))).map(|f| select(fields(f), &["id", "key"])).collect()
}

async fn metrics_of(from: &SetupCaller, d: &JsonObject) -> Vec<JsonObject> {
    let got = from.call_value("metrics.list", json!({}), Some("metrics")).await.unwrap_or_default();
    let all: Vec<_> = got.items("metrics").iter().map(|m| &m["custom"]).filter(|m| m.is_object()).collect();
    let mut out = vec![];
    d.items("widgets").iter().filter_map(|w| w.text("metric")).for_each(|key| with_what_it_counts(key, &all, &mut out));
    let mut metrics = vec![];
    for metric in out {
        let mut kept = non_null(fields(metric), &["id", "name", "kind", "over", "field", "filter", "dateBy", "formula"]);
        if !travels(from, &metric["filter"]).await {
            kept.insert("filter".into(), json!(COUNTED_SOME));
        }
        metrics.push(kept);
    }
    metrics
}

const COUNTED_SOME: &str = "some";

fn fits<'a>(filter: &'a Value, at: &Placement) -> Option<&'a Value> {
    filter.as_object().filter(|f| ids_in(f).iter().all(|id| at.ids.values().any(|here| here == id))).map(|_| filter)
}

pub async fn widgets(c: &SetupCaller, d: &JsonObject, at: &Placement, along: &JsonObject, said: &mut Vec<String>) -> Result<(Vec<Value>, BTreeMap<String, String>), SetupError> {
    let mut mine = BTreeMap::new();
    let mut lost = HashSet::new();
    let (names, gone) = own_fields(c, at, along).await?;
    let named_here = |value: &mut Value| {
        each_field(value, &mut |key| {
            if let Some(own) = names.get(key) {
                own.clone_into(key);
            }
        });
    };
    if !along.items(METRICS).is_empty() {
        let got = c.call_value("metrics.list", json!({}), Some("metrics")).await?;
        let here: Vec<_> = got.items("metrics").iter().map(|m| &m["custom"]).filter(|m| m.is_object()).collect();
        for metric in along.items(METRICS) {
            let id = metric.text("id").unwrap_or_default();
            let wanted = moved(fields(metric), &mine);
            let known = at.parts.get(id).map_or(id, String::as_str);
            let same = |m: &&&Value| called(m) == called(metric) && m["kind"] == metric["kind"] && m["over"] == *wanted.field("over");
            let found = here.iter().find(|m| m["id"] == known).or_else(|| here.iter().find(same)).and_then(|m| m.text("id"));
            let now = match found {
                Some(now) => now.to_owned(),
                None => {
                    let mut input = select(&wanted, &["name", "kind", "over", "field", "filter", "dateBy", "formula"]);
                    let called = metric.text("name").unwrap_or_default();
                    let counts_all = input.contains_key("filter") && fits(&input["filter"], at).is_none();
                    if counts_all {
                        input.shift_remove("filter");
                    }
                    let mut input = Value::Object(input);
                    named_here(&mut input);
                    match c.call_value("metrics.custom.create", input, Some(&format!("metric:{id}"))).await {
                        Err(SetupError::Failed(refused)) => {
                            said.push(format!("\"{called}\" can't be counted here, so it was left out: {}", refused.error.message));
                            lost.insert(format!("custom:{id}"));
                            continue;
                        }
                        made => {
                            if counts_all {
                                said.push(format!("\"{called}\" counted only some Records. Here it counts all, until you choose which."));
                            }
                            made?.text("id").unwrap_or_default().to_owned()
                        }
                    }
                }
            };
            mine.insert(id.to_owned(), now);
        }
    }
    let mut out: Vec<_> = moved(d, &mine).items("widgets").to_vec();
    let title = |widget: &Value| widget.text("title").unwrap_or("A widget").to_owned();
    for (i, filter) in fields(along.field(FILTERS)) {
        let Some(widget) = i.parse::<usize>().ok().and_then(|i| out.get_mut(i)) else { continue };
        if let Some(filter) = fits(filter, at) {
            widget["filter"] = filter.clone();
        } else {
            said.push(format!("\"{}\" counted only some Records. Here it counts all, until you choose which.", title(widget)));
        }
    }
    out.retain_mut(|widget| {
        if widget.text("metric").is_some_and(|metric| lost.contains(metric)) {
            return false;
        }
        let mut whole = true;
        each_field(widget, &mut |key| whole &= !gone.contains(key));
        if !whole {
            said.push(format!("\"{}\" shows a field that isn't here, so it was left out.", title(widget)));
        }
        named_here(widget);
        whole
    });
    Ok((out, mine))
}

async fn own_fields(c: &SetupCaller, at: &Placement, along: &JsonObject) -> Result<(BTreeMap<String, String>, HashSet<String>), SetupError> {
    let (mut names, mut gone) = (BTreeMap::new(), HashSet::new());
    if along.items(FIELDS).is_empty() {
        return Ok((names, gone));
    }
    let here = list::single(CustomField, c).await?;
    for field in along.items(FIELDS) {
        let key = field.text("key").unwrap_or_default().to_owned();
        let placed = field.text("id").and_then(|id| at.ids.get(&id_key(CustomField.kind(), id)));
        let found = here.iter().find(|f| f.text("id") == placed.map(String::as_str)).or_else(|| here.iter().find(|f| f["key"] == key));
        match found.and_then(|f| f.text("key")) {
            Some(own) => drop(names.insert(key, own.to_owned())),
            None => drop(gone.insert(key)),
        }
    }
    gone.retain(|key| !names.contains_key(key));
    Ok((names, gone))
}

pub async fn look(c: &SetupCaller, id: &str, along: &JsonObject) -> Result<(), SetupError> {
    let mut input = fields(along.field(LOOK)).clone();
    if !input.is_empty() {
        input.insert("id".into(), json!(id));
        c.call_value("dashboards.theme.update", Value::Object(input), Some(&format!("{LOOK}:{id}"))).await?;
    }
    Ok(())
}

pub async fn hosts(c: &SetupCaller, id: &str, new: bool, d: &JsonObject, along: &JsonObject, said: &mut Vec<String>) -> Result<(), SetupError> {
    let pages = d.items("widgets").iter().filter_map(|w| whatwg_url(w["embed"].text("url")?)).map(|url| to_lower(&url.hostname)).filter(|host| is_domain_name(host));
    let wanted: Vec<_> = along.strings(HOSTS).map(str::to_owned).chain(pages).collect();
    if wanted.is_empty() {
        return Ok(());
    }
    let now = &c.call_value("dashboards.get", json!({"id": id}), Some(&format!("{HOSTS}:now:{id}"))).await?["dashboard"]["embeds"];
    let mut all: Vec<_> = now.strings(HOSTS).map(str::to_owned).collect();
    let before = all.len();
    if before == 0 && !(new && holds(along.field(HOSTS))) {
        return Ok(());
    }
    for host in wanted {
        if !all.contains(&host) {
            all.push(host);
        }
    }
    if all.len() > before {
        let mut input = json!({"id": id, HOSTS: all});
        if now["passIdentity"] == true {
            input["passIdentity"] = json!(false);
            said.push("Its embedded pages were told who is looking. It has a new one now, so they aren't, until you switch that on again.".into());
        }
        c.call_value("dashboards.embeds.settings.update", input, Some(&format!("{HOSTS}:{id}"))).await?;
    }
    Ok(())
}

pub async fn link(c: &SetupCaller, id: &str, at: &Placement, along: &JsonObject) -> Result<(), SetupError> {
    if along.items(LINKS).is_empty() {
        return Ok(());
    }
    let got = c.call_value("records.link-labels.list", json!({}), Some(&format!("links:{id}"))).await?;
    for (i, link) in along.items(LINKS).iter().enumerate() {
        let mut input = fields(link).clone();
        if !ids_in(&input).iter().all(|other| at.ids.contains_key(&id_key(CustomObject.kind(), other))) {
            continue;
        }
        input.values_mut().filter(|v| v.is_null()).for_each(|v| *v = json!(format!("custom:{id}")));
        let is_here = got.items("labels").iter().any(|l| ["name", "fromKind", "toKind"].iter().all(|key| l[*key] == *input.field(key)));
        if !is_here {
            c.call_value("records.link-labels.create", Value::Object(input), Some(&format!("link:{id}:{i}"))).await?;
        }
    }
    Ok(())
}

async fn picture(c: &SetupCaller, url: &str) -> Result<Option<Value>, SetupError> {
    match c.call_value("media.files.copy", json!({"url": url}), Some(&format!("picture:{url}"))).await {
        Err(error) if is_missing_object(&error) || is_missing_tool(&error) || is_forbidden(&error) => Ok(None),
        got => got.map(Some),
    }
}

const PICTURE_GONE: &str = "One of its pictures stayed behind: add it again.";

pub async fn product(c: &SetupCaller, id: &str, along: &JsonObject, said: &mut Vec<String>) -> Result<(), SetupError> {
    let from = fields(along.field(PICTURES));
    let mut urls = vec![];
    for url in from.get("imageUrl").and_then(Value::as_str).into_iter().chain(from.strings("moreImageUrls")) {
        match picture(c, url).await? {
            Some(file) => urls.push(file["publicUrl"].clone()),
            None => said.push(PICTURE_GONE.into()),
        }
    }
    let mut input = JsonObject::new();
    if !urls.is_empty() {
        input.insert("imageUrl".into(), urls.remove(0));
        input.insert("moreImageUrls".into(), json!(urls));
    }
    if !along.items(SKUS).is_empty() {
        input.insert("variants".into(), along.field(SKUS).clone());
    }
    if !input.is_empty() {
        input.insert("id".into(), json!(id));
        c.call_value("payments.products.update", Value::Object(input), Some(&format!("product:{id}"))).await?;
    }
    Ok(())
}

pub async fn field(c: &SetupCaller, input: &mut JsonObject, along: &JsonObject, said: &mut Vec<String>) -> Result<(), SetupError> {
    if let Some(folder) = along.text(FOLDER) {
        let kind = input.field("kind").clone();
        let got = c.call_value("custom-fields.list", json!({"kind": kind}), Some(&format!("folder:{folder}"))).await?;
        let id = match got.items("folders").iter().find(|f| to_lower(trim(f.text("name").unwrap_or_default())) == to_lower(trim(folder))) {
            Some(found) => found["id"].clone(),
            None => c.call_value("custom-field-folders.create", json!({"kind": kind, "name": folder}), Some(&format!("folder:{kind}:{folder}"))).await?["id"].take(),
        };
        input.insert("folderId".into(), id);
    }
    let mut own = JsonObject::new();
    for (option, url) in fields(along.field(PICTURES)) {
        match picture(c, url.as_str().unwrap_or_default()).await? {
            Some(file) => drop(own.insert(option.clone(), file["fileId"].clone())),
            None => said.push(PICTURE_GONE.into()),
        }
    }
    if !own.is_empty() {
        input.insert("optionImages".into(), Value::Object(own));
    }
    Ok(())
}

pub async fn cap(c: &SetupCaller, id: &str, along: &JsonObject) -> Result<(), SetupError> {
    if along.field(CAP).is_object() {
        c.call_value("live-ai-agents.limits.set", json!({"agentId": id, "dailyCap": along.field(CAP)}), Some(&format!("cap:{id}"))).await?;
    }
    Ok(())
}

pub async fn theme(c: &SetupCaller, input: &mut JsonObject, along: &JsonObject) -> Result<(), SetupError> {
    let theme = fields(along.field(THEME));
    if let Some(from) = theme.text("id") {
        let made = c.call_value("sites.form-themes.save", Value::Object(select(theme, &["name", "tokens"])), Some(&format!("theme:{from}"))).await?;
        input.insert("themeId".into(), made["id"].clone());
    }
    Ok(())
}

pub async fn usual(c: &SetupCaller, input: &mut JsonObject, at: &Placement, along: &JsonObject) -> Result<(), SetupError> {
    if along.field(USUAL) == true {
        let here = list::single(ReviewWidget, c).await?;
        let own = here.iter().find(|w| w[USUAL] == true).and_then(|w| w.text("id"));
        if own.is_none_or(|own| at.ids.values().any(|placed| placed == own)) {
            input.insert(USUAL.into(), json!(true));
        }
    }
    Ok(())
}

pub async fn agent(c: &SetupCaller, widget: &Value, at: &Placement, along: &JsonObject) -> Result<BTreeMap<String, String>, SetupError> {
    let from = along.field(AGENT);
    let mut input = JsonObject::new();
    let mut parts = at.parts.clone();
    let mut give = |kind: Kind, id: &str| {
        let mine = at.ids.get(&id_key(kind.kind(), id)).filter(|_| !at.parts.contains_key(id))?;
        parts.insert(id.to_owned(), mine.clone());
        Some(mine.clone())
    };
    if let Some(mine) = from.text("agentId").and_then(|id| give(LiveAgent, id)).filter(|_| widget["agentId"].is_null()) {
        input.insert("agentId".into(), json!(mine));
        input.insert("agentMode".into(), from["agentMode"].clone());
    }
    let sites: Vec<_> = from.strings("projectIds").filter_map(|id| give(Site, id)).collect();
    if !sites.is_empty() && !holds(&widget["projectIds"]) {
        input.insert("projectIds".into(), json!(sites));
    }
    if !input.is_empty() {
        let id = widget.text("id").unwrap_or_default();
        input.insert("id".into(), json!(id));
        c.call_value("sites.chat-widgets.update", Value::Object(input), Some(&format!("agent:{id}"))).await?;
    }
    Ok(parts)
}

struct Page {
    id: String,
    url: String,
    ends: Vec<String>,
}

static PAGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"https?://[^/\s"'<>()\\]+/book/([A-Za-z0-9-]+)"#).expect("booking page"));

async fn pages(c: &SetupCaller) -> Vec<Page> {
    let got = c.call_value("calendars.list", json!({}), Some("pages")).await.unwrap_or_default();
    let mut out = vec![];
    for calendar in got.items("calendars") {
        let links: Vec<_> = ["customLink", "link", "url"].iter().filter_map(|key| calendar.text(key)).collect();
        let ends = links.iter().filter_map(|link| PAGE.captures(link)).map(|found| found[1].to_owned()).collect();
        if let (Some(id), Some(url)) = (calendar.text("id"), links.first()) {
            out.push(Page { id: id.to_owned(), url: (*url).to_owned(), ends });
        }
    }
    out
}

fn each_text(value: &mut Value, change: &mut impl FnMut(&mut String)) {
    match value {
        Value::String(text) => change(text),
        Value::Array(items) => items.iter_mut().for_each(|item| each_text(item, change)),
        Value::Object(map) => map.values_mut().for_each(|item| each_text(item, change)),
        _ => {}
    }
}

async fn pages_in(from: &SetupCaller, d: JsonObject) -> JsonObject {
    let mut ends = vec![];
    each_text(&mut Value::Object(d), &mut |text| ends.extend(PAGE.captures_iter(text).map(|found| found[1].to_owned())));
    if ends.is_empty() {
        return JsonObject::new();
    }
    let here = pages(from).await;
    ends.into_iter().filter_map(|end| here.iter().find(|page| page.ends.contains(&end)).map(|page| (end, json!(page.id)))).collect()
}

pub async fn own_pages(c: &SetupCaller, d: &mut JsonObject, along: &JsonObject) -> bool {
    let links = fields(along.field(PAGES));
    if links.is_empty() {
        return false;
    }
    let here = pages(c).await;
    let mut away = false;
    for value in d.values_mut() {
        each_text(value, &mut |text| {
            let next = PAGE.replace_all(text, |found: &regex::Captures| {
                let Some(id) = links.get(&found[1]) else { return found[0].to_owned() };
                here.iter().find(|page| *id == page.id).map_or_else(|| { away = true; found[0].to_owned() }, |page| page.url.clone())
            });
            if let std::borrow::Cow::Owned(next) = next {
                *text = next;
            }
        });
    }
    away
}

pub fn taken_out(d: &mut JsonObject) -> JsonObject {
    object(d.shift_remove(ALONG).unwrap_or_default())
}
