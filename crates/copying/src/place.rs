// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;

use madops_base::json::JsonObject;
use madops_base::seams::copying::{Made, Placement, SetupCaller, SetupError, SetupKind, id_key};
use madops_base::z::value_string;
use serde_json::{Value, json};

use crate::{
    Kind::{self, *},
    agent, along, calendar, catalogue,
    fit::{Fitted, fitted},
    list::FIELD_RECORDS,
    review_id, settings,
    shape::{Fields, error, goes_live, made, non_null, object, select},
    sites, stages, templates, workflow,
};

const WIDGET_FIELDS: &[&str] = &["type", "title", "metric", "period", "compare", "breakdowns", "filter", "riseIsGood", "dateBy", "columns", "text", "embed", "layout"];

fn field_input(id: Option<&str>, name: &str, d: &JsonObject) -> JsonObject {
    let called = FIELD_RECORDS.iter().find(|(record, _)| d.text("kind") == Some(record)).map_or("", |(_, called)| called);
    let name = name.strip_suffix(called).unwrap_or(name);
    let mut input =
        if let Some(id) = id { object(json!({"id": id, "name": name})) } else { object(json!({"kind": d.text("kind").unwrap_or("contact"), "name": name})) };
    input.extend(select(d, &["type", "required"]));
    if id.is_none() && d.field("required").is_null() {
        input.insert("required".into(), json!(false));
    }
    input.extend(select(d, &["options"]));
    input.extend(non_null(d, &["formula", "condition"]));
    if id.is_some() && d.field("condition").is_null() {
        input.insert("condition".into(), Value::Null);
    }
    input
}

fn strings(input: &mut JsonObject, d: &JsonObject, keys: &[&str], nullable: bool) {
    for &key in keys {
        if nullable || d.field(key).is_string() {
            input.insert(key.into(), json!(d.text(key)));
        }
    }
}

pub async fn place(kind: Kind, c: &SetupCaller, id: Option<&str>, name: &str, d: &JsonObject, at: &Placement) -> Result<Made, SetupError> {
    let drafts = matches!(kind, Site | Form);
    let was_on = match id {
        Some(id) if drafts => kind.is_on(c, id).await? == Some(true),
        _ => false,
    };
    let Fitted { d, at, along, needs } = fitted(kind, c, d, at).await?;
    let mut out = placed(kind, c, id, name, &d, &at, &along).await?;
    if was_on {
        goes_live(kind, c, &mut out).await?;
    } else if drafts && at.live.is_none() {
        out.enabled = false;
    }
    if !needs.is_empty() {
        out.warnings.get_or_insert_default().extend(needs);
    }
    Ok(out)
}

async fn placed(kind: Kind, c: &SetupCaller, id: Option<&str>, name: &str, d: &JsonObject, at: &Placement, more: &JsonObject) -> Result<Made, SetupError> {
    let action = if id.is_some() { "update" } else { "create" };
    let key = match id {
        None => format!("create:{name}"),
        Some(id) if matches!(kind, Site | Form | Course | AdTemplate | KnowledgeBase | Product | Offer | ChatWidget) => format!("replace:{id}"),
        Some(id) => format!("update:{id}"),
    };
    let mut tool = kind.tool(action);
    let mut input = JsonObject::new();
    let mut parts = BTreeMap::new();
    let mut said = vec![];
    if let Some(id) = id {
        input.insert("id".into(), json!(id));
    }
    if kind == TriggerLink && id.is_none() {
        input.insert("kind".into(), json!("trigger"));
    }
    if kind == InvoiceTemplate && id.is_none() {
        input.insert("type".into(), json!(d.text("type").unwrap_or("invoice")));
    }
    let title = if matches!(kind, DocumentTemplate | HelpArticle) { "title" } else { "name" };
    input.insert(title.into(), json!(name));

    match kind {
        CustomField => {
            input = field_input(id, name, d);
            if id.is_none() {
                along::field(c, &mut input, more, &mut said).await?;
            }
        }
        Tag => strings(&mut input, d, &["color", "category"], id.is_some()),
        Setting => return settings::write(c, d).await,
        Pipeline => return stages::place(c, id, name, d, at).await,
        Workflow => return workflow::place(c, id, name, d, at).await,
        Calendar => return calendar::place(c, id, name, d, at, more).await,
        Role => {
            input.extend(select(d, &["rights", "onlyAssigned", "hiddenFields"]));
            if let Some(Value::Array(hidden)) = input.get_mut("hiddenFields") {
                hidden.retain(|v| !matches!(value_string(v).as_str(), "start" | "end"));
            }
        }
        CustomValue => {
            input.insert("value".into(), json!(d.text("value").unwrap_or_default()));
        }
        AiSkill => {
            input.insert("instructions".into(), json!(d.text("instructions").unwrap_or_default()));
            if id.is_none() {
                input.insert("scope".into(), json!("sub-account"));
            }
        }
        LiveAgent => {
            let made = agent::place(c, id, name, d, at, more).await?;
            if id.is_none() {
                along::cap(c, &made.id, more).await?;
            }
            return Ok(made);
        }
        ProjectTemplate => {
            input.insert("definition".into(), json!({"roles": d.items("roles"), "tasks": d.items("tasks")}));
        }
        Dashboard => {
            let widgets;
            (widgets, parts) = along::widgets(c, d, at, more, &mut said).await?;
            let widgets: Vec<_> = widgets.iter().filter_map(Value::as_object).map(|w| non_null(w, WIDGET_FIELDS)).collect();
            input.insert("widgets".into(), json!(widgets));
            if let Some(id) = id {
                along::hosts(c, id, false, d, more, &mut said).await?;
            }
        }
        CampaignTemplate => {
            input.insert("definition".into(), Value::Object(d.clone()));
        }
        Site => return sites::site(c, id, name, d, at, &key).await,
        Form => {
            if id.is_none() {
                tool = match d.text("formKind") {
                    Some("quiz") => "sites.quizzes.create",
                    Some("survey") => "sites.surveys.create",
                    _ => "sites.forms.create",
                }
                .into();
            }
            input.extend(sites::form_input(d));
            if id.is_none() {
                along::theme(c, &mut input, more).await?;
            }
        }
        Course | Product | Offer => return catalogue::copy(kind, c, id, name, d, at, more, &key).await,
        EmailTemplate => {
            input.insert("subject".into(), json!(d.text("subject").unwrap_or_default()));
            let mut document = d.items("document").to_vec();
            if let [only] = &mut document[..] && only["type"] == "html" && let Some(props) = only.get_mut("props").and_then(Value::as_object_mut) {
                props.entry("code").or_insert(json!(false));
            }
            input.insert("document".into(), json!(document));
            let styles = d.field("usesBrandStyles");
            if id.is_none() || styles.is_boolean() {
                input.insert("usesBrandStyles".into(), json!(styles != false));
            }
        }
        Snippet => {
            input.insert("body".into(), json!(d.text("body").unwrap_or_default()));
            strings(&mut input, d, &["subject", "folder"], id.is_some());
        }
        DocumentTemplate => input.extend(templates::document(d)),
        InvoiceTemplate => {
            input.insert("lines".into(), Value::Array(templates::portable_lines(d.items("lines"))));
            input.extend(templates::terms(d));
        }
        AdTemplate | KnowledgeBase => {
            tool = kind.tool("copy");
            input.shift_remove("id");
            if kind == AdTemplate {
                input.insert("network".into(), json!(d.text("network").unwrap_or_default()));
                input.insert("objective".into(), json!(d.text("objective").unwrap_or_default()));
                input.insert("category".into(), json!(d.text("category")));
                input.insert("tags".into(), json!(d.strings("tags").collect::<Vec<_>>()));
                if let Some(tree) = d.get("tree") {
                    input.insert("definition".into(), tree.clone());
                }
            } else {
                input.insert("definition".into(), json!({"sources": d.items("sources"), "tables": d.items("tables")}));
            }
            if let Some(id) = id {
                input.insert("into".into(), json!(id));
            }
        }
        HelpArticle => {
            input.insert("body".into(), json!(d.text("body").unwrap_or_default()));
            input.insert("category".into(), json!(d.text("category")));
            if id.is_none() || at.live == Some(true) {
                let published = at.live == Some(true) && d.field("published") == true;
                input.insert("status".into(), json!(if published { "published" } else { "draft" }));
            }
        }
        ReviewWidget => {
            input.extend(non_null(d, templates::WIDGET_PARTS));
            if id.is_none() {
                along::usual(c, &mut input, at, more).await?;
            }
        }
        CalendarGroup => {
            let calendars: Vec<_> = d.strings("calendarIds").filter_map(|id| at.ids.get(&id_key("calendar", id))).collect();
            input.insert("calendarIds".into(), json!(calendars));
            if id.is_some() {
                input.insert("active".into(), json!(d.field("active") != false));
            }
        }
        TriggerLink => {
            input.insert("destination".into(), templates::destination(d, at));
            if d.field("style").is_object() {
                input.insert("style".into(), d.field("style").clone());
            }
            strings(&mut input, d, &["fallbackUrl"], id.is_some());
        }
        CustomObject => {
            let now = match id {
                Some(id) => c.call_value("custom-objects.get", json!({"id": id}), Some(&format!("get:{id}"))).await?,
                None => Value::Null,
            };
            input = object(templates::custom_input(id, name, d, &now));
        }
        ChatWidget => return sites::chat(c, id, name, d, at, more, &key).await,
        ReviewSettings => {
            c.call_value("reputation.settings.copy", json!({"definition": d}), Some("copy")).await?;
            return Ok(made(&review_id(&c.sub_account_id)));
        }
    }
    let got = c.call_value(&tool, Value::Object(input), Some(&key)).await?;
    let saved = match (kind, id) {
        (TriggerLink, None) => got["link"].text("id").ok_or_else(|| error(format!("The trigger link \"{name}\" was not made.")))?,
        (CustomObject, None) => got["object"].text("id").ok_or_else(|| error(format!("The custom object \"{name}\" was not made.")))?,
        _ => got.text("id").unwrap_or_default(),
    };
    if kind == CustomObject {
        along::link(c, saved, at, more).await?;
    }
    if id.is_none() && kind == Dashboard {
        c.call_value("dashboards.share", json!({"id": saved, "wholeSubAccount": "view"}), Some(&format!("share:{saved}"))).await?;
        along::look(c, saved, more).await?;
        along::hosts(c, saved, true, d, more, &mut said).await?;
    }
    if id.is_none() && kind == CalendarGroup && d.field("active") == false {
        c.call_value("calendars.groups.update", json!({"id": saved, "active": false}), Some(&format!("off:{saved}"))).await?;
    }
    Ok(Made { parts, warnings: (!said.is_empty()).then_some(said), ..made(saved) })
}
