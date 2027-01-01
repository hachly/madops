// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, LazyLock};

use madops_base::error::ErrorCode;
use madops_base::json::{JsonObject, stringify};
use madops_base::shared::js::to_lower;
use madops_base::seams::copying::{CUSTOM_VALUE_NAMES, CallFailed, Exported, Placement, Ref, SetupCaller, SetupError, SetupKind, id_key, ids_in, moved, setup_kinds};
use regex::Regex;
use serde_json::{Value, json};

use crate::{
    Kind::{self, *},
    along::{self, ALONG},
    list::list,
    shape::{Fields, fields, reference},
    sites,
};

const ID: &str = "[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}";

fn custom_values_in(d: &JsonObject) -> BTreeSet<String> {
    static FIELD: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"custom_values\.({ID})")).expect("custom value field"));
    FIELD.captures_iter(&stringify(&Value::Object(d.clone()))).map(|found| found[1].to_owned()).collect()
}

pub async fn own_zone(c: &SetupCaller) -> Result<Option<String>, SetupError> {
    match c.call_value("settings.get", json!({"key": "general.time-zone"}), Some("zone")).await {
        Ok(got) => Ok(got.text("value").map(str::to_owned)),
        Err(SetupError::Failed(CallFailed { error, .. })) if matches!(error.code, ErrorCode::NotFound | ErrorCode::Forbidden) => Ok(None),
        Err(error) => Err(error),
    }
}

pub fn without_zone(d: &mut JsonObject) {
    let zone = d.shift_remove("timeZone");
    if let Some(hours) = d.get_mut("hours").and_then(Value::as_object_mut)
        && hours.get("timeZone") == zone.as_ref()
    {
        hours.shift_remove("timeZone");
    }
}

pub async fn portable(kind: Kind, from: &SetupCaller, mut d: JsonObject) -> Result<JsonObject, SetupError> {
    if !d.contains_key(ALONG) {
        let more = along::gather(kind, from, &d).await?;
        if !more.is_empty() {
            d.insert(ALONG.into(), Value::Object(more));
        }
    }
    match kind {
        Calendar if d.field("timeZone").is_string() && !d.contains_key("followsBusiness") => match own_zone(from).await? {
            Some(zone) if d.text("timeZone") == Some(&zone) => without_zone(&mut d),
            Some(_) => {
                d.insert("followsBusiness".into(), json!(false));
            }
            None => {}
        },
        Site => sites::by_calendar(from, &mut d).await,
        _ => {}
    }
    let used = custom_values_in(&d);
    if !used.is_empty() && !d.contains_key(CUSTOM_VALUE_NAMES) {
        let own = list(CustomValue, from).await.unwrap_or_default();
        let names: JsonObject = own.into_iter().filter(|v| used.contains(&v.id)).map(|v| (v.id, json!(v.name))).collect();
        d.insert(CUSTOM_VALUE_NAMES.into(), Value::Object(names));
    }
    Ok(d)
}

pub struct Here(pub HashMap<String, Ref>);

pub async fn everything_here(c: &SetupCaller) -> Arc<Here> {
    c.local(|| async {
        let mut out = HashMap::new();
        for kind in setup_kinds() {
            for found in kind.list(c).await.unwrap_or_default() {
                out.insert(found.id.clone(), reference(kind.kind(), &found.id));
            }
        }
        for pipeline in crate::list::single(Pipeline, c).await.unwrap_or_default() {
            for stage in pipeline.items("stages") {
                if let (Some(stage), Some(id)) = (stage.text("id"), pipeline.text("id")) {
                    out.insert(stage.to_owned(), reference(Pipeline.kind(), id));
                }
            }
        }
        Here(out)
    })
    .await
}

pub async fn taken(kind: Kind, from: &SetupCaller, mut out: Exported) -> Result<Exported, SetupError> {
    out.definition = portable(kind, from, out.definition).await?;
    let mut more = along::taken_out(&mut out.definition);
    more.extend(along::of_object(kind, from, &mut out).await);
    let mut named: Vec<_> = custom_values_in(&out.definition).iter().map(|id| reference(CustomValue.kind(), id)).collect();
    named.extend(along::refs(&more));
    let uses = !more.is_empty();
    if uses {
        out.definition.insert(ALONG.into(), Value::Object(more));
    }
    match kind {
        CustomField => named.extend(ids_in(&out.definition).iter().map(|id| reference(CustomField.kind(), id))),
        Workflow | Dashboard if kind == Workflow || uses => {
            let here = everything_here(from).await;
            named.extend(ids_in(&out.definition).iter().filter_map(|id| here.0.get(id).cloned()));
        }
        Site => {
            named.extend(sites::calendars_in(&out.definition).iter().map(|id| reference(Calendar.kind(), id)));
            named.extend(along::products(from, &out.definition).await);
        }
        Form => named.extend(along::products(from, &out.definition).await),
        _ => {}
    }
    for found in named {
        if found.id != out.source_id && !out.refs.contains(&found) {
            out.refs.push(found);
        }
    }
    Ok(out)
}

pub struct Fitted {
    pub d: JsonObject,
    pub at: Placement,
    pub along: JsonObject,
    pub needs: Vec<String>,
}

pub async fn fitted(kind: Kind, c: &SetupCaller, d: &JsonObject, at: &Placement) -> Result<Fitted, SetupError> {
    let own_parts = id_key(&format!("{}-part", kind.kind()), "");
    let ids: BTreeMap<String, String> =
        at.ids.iter().filter(|(key, _)| !key.starts_with(&own_parts)).filter_map(|(key, id)| Some((key.rsplit(':').next()?.to_owned(), id.clone()))).collect();
    let mut at = at.clone();
    let placed: Vec<_> = at.ids.iter().filter_map(|(key, id)| Some((id_key(key.split(':').next()?, id), id.clone()))).collect();
    at.ids.extend(placed);
    let mut d = moved(d, &ids);
    let names = fields(d.field(CUSTOM_VALUE_NAMES)).clone();
    d.shift_remove(CUSTOM_VALUE_NAMES);
    let along = along::taken_out(&mut d);
    let mut needs = BTreeSet::new();
    if along::own_pages(c, &mut d, &along).await {
        needs.insert("It links to a booking page of the business it came from: put this one's own there.".to_owned());
    }
    if kind == Calendar {
        d.shift_remove("followsBusiness");
    }
    let used = custom_values_in(&d);
    if used.is_empty() {
        return Ok(Fitted { d, at, along, needs: needs.into_iter().collect() });
    }
    let own = list(CustomValue, c).await?;
    let names: BTreeMap<&str, &str> = names.iter().filter_map(|(id, name)| Some((ids.get(id).unwrap_or(id).as_str(), name.as_str()?))).collect();
    let mut here = BTreeMap::new();
    for id in used.into_iter().filter(|id| !own.iter().any(|v| v.id == *id)) {
        let name = names.get(id.as_str());
        if let Some(same) = name.and_then(|name| own.iter().find(|v| to_lower(v.name.trim()) == to_lower(name.trim()))) {
            here.insert(id, same.id.clone());
        } else {
            needs.insert(match name {
                Some(name) => format!("It uses the custom value \"{name}\", which this Sub-account doesn't have yet."),
                None => "It uses a custom value this Sub-account doesn't have.".to_owned(),
            });
        }
    }
    Ok(Fitted { d: moved(&d, &here), at, along, needs: needs.into_iter().collect() })
}
