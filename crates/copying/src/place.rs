// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::json::JsonObject;
use madops_base::seams::copying::{Made, Placement, SetupCaller, SetupError, SetupKind, id_key};
use madops_base::z::value_string;
use serde_json::{Value, json};

use crate::{
    Kind::{self, *},
    agent, catalogue, review_id, settings,
    shape::{Fields, error, made, non_null, object, select},
    sites, stages, templates, workflow,
};

const CALENDAR_OPTIONS: &[&str] = &[
    "timeZone",
    "durationMinutes",
    "durations",
    "slotIntervalMinutes",
    "seats",
    "resources",
    "hours",
    "bufferBeforeMinutes",
    "bufferAfterMinutes",
    "noticeMinutes",
    "windowDays",
    "payment",
    "rental",
    "locations",
    "selfServiceUntilHours",
    "fixedTimeZone",
    "form",
];

const WIDGET_FIELDS: &[&str] = &["type", "title", "metric", "period", "compare", "breakdowns", "filter", "riseIsGood", "columns", "text", "embed", "layout"];

fn calendar_input(id: Option<&str>, name: &str, d: &JsonObject, at: &Placement) -> (JsonObject, bool) {
    let user = at.bound.get("user-to-book");
    let enabled = Calendar.bindings_of(d).is_empty() || user.is_some();
    let mut input = JsonObject::new();
    if id.is_none() {
        input.insert("timeZone".into(), json!("UTC"));
    }
    input.extend(select(d, CALENDAR_OPTIONS));
    if let Some(id) = id {
        input.insert("id".into(), json!(id));
    }
    input.insert("name".into(), json!(name));
    if let Some(user) = user {
        input.insert("assignment".into(), json!({"mode": "one", "userIds": [user]}));
    }
    input.insert("active".into(), json!(enabled));
    (input, enabled)
}

fn field_input(id: Option<&str>, name: &str, d: &JsonObject) -> JsonObject {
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
    let action = if id.is_some() { "update" } else { "create" };
    let key = match id {
        None => format!("create:{name}"),
        Some(id) if matches!(kind, Site | Form | Course | AdTemplate | KnowledgeBase | Product | Offer | ChatWidget) => format!("replace:{id}"),
        Some(id) => format!("update:{id}"),
    };
    let mut tool = kind.tool(action);
    let mut input = JsonObject::new();
    let mut enabled = true;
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
        CustomField => input = field_input(id, name, d),
        Tag => strings(&mut input, d, &["color", "category"], id.is_some()),
        Setting => return settings::write(c, d).await,
        Pipeline => return stages::place(c, id, name, d, at).await,
        Workflow => return workflow::place(c, id, name, d, at).await,
        Calendar => (input, enabled) = calendar_input(id, name, d, at),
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
        LiveAgent => return agent::place(c, id, name, d, at).await,
        ProjectTemplate => {
            input.insert("definition".into(), json!({"roles": d.items("roles"), "tasks": d.items("tasks")}));
        }
        Dashboard => {
            let widgets: Vec<_> = d.items("widgets").iter().filter_map(Value::as_object).map(|w| non_null(w, WIDGET_FIELDS)).collect();
            input.insert("widgets".into(), json!(widgets));
        }
        CampaignTemplate => {
            input.insert("definition".into(), Value::Object(d.clone()));
        }
        Site => return sites::site(c, id, name, d, &key).await,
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
        }
        Course | Product | Offer => return catalogue::copy(kind, c, id, name, d, at, &key).await,
        EmailTemplate => {
            input.insert("subject".into(), json!(d.text("subject").unwrap_or_default()));
            input.insert("document".into(), json!(d.items("document")));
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
        ReviewWidget => input.extend(non_null(d, templates::WIDGET_PARTS)),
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
        ChatWidget => return sites::chat(c, id, name, d, at, &key).await,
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
    if id.is_none() && kind == Dashboard {
        c.call_value("dashboards.share", json!({"id": saved, "wholeSubAccount": "view"}), Some(&format!("share:{saved}"))).await?;
    }
    if id.is_none() && kind == CalendarGroup && d.field("active") == false {
        c.call_value("calendars.groups.update", json!({"id": saved, "active": false}), Some(&format!("off:{saved}"))).await?;
    }
    Ok(Made { enabled, ..made(saved) })
}
