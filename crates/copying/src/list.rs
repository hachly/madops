// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::seams::copying::{Listed, SetupCaller, SetupError};
use serde_json::{Value, json};

use crate::{
    Kind::{self, *},
    catalogue, review_id, settings,
    shape::Fields,
    sites::{FORM_KINDS, SITE_TYPES},
};

pub const FIELD_RECORDS: [(&str, &str); 7] =
    [("contact", ""), ("opportunity", " (Opportunity)"), ("company", " (Company)"), ("task", " (Task)"), ("project", " (Project)"), ("ticket", " (Ticket)"), ("product", " (Product)")];

pub async fn fields_of(c: &SetupCaller, (record, called): (&str, &str)) -> Result<Vec<Value>, SetupError> {
    let got = match c.call_value("custom-fields.list", json!({"kind": record}), Some(&format!("list:{record}"))).await {
        Err(SetupError::Failed(_)) if record != "contact" => return Ok(vec![]),
        got => got?,
    };
    let mut out = rows(got, "fields");
    for field in &mut out {
        field["name"] = json!(format!("{}{called}", field.text("name").unwrap_or_default()));
    }
    Ok(out)
}

pub const REVIEW_NAME: &str = "Review settings";

fn rows(mut data: Value, key: &str) -> Vec<Value> {
    match data[key].take() {
        Value::Array(items) => items,
        _ => vec![],
    }
}

pub async fn single(kind: Kind, c: &SetupCaller) -> Result<Vec<Value>, SetupError> {
    if kind == CustomField {
        let mut out = vec![];
        for record in FIELD_RECORDS {
            out.extend(fields_of(c, record).await?);
        }
        return Ok(out);
    }
    let key = match kind {
        Tag => "tags",
        Pipeline => "pipelines",
        Calendar => "calendars",
        Role => "roles",
        CustomValue => "customValues",
        AiSkill => "skills",
        LiveAgent => "agents",
        ProjectTemplate | CampaignTemplate | DocumentTemplate | AdTemplate => "templates",
        Dashboard => "dashboards",
        Course => "courses",
        Snippet => "snippets",
        ReviewWidget => "widgets",
        CalendarGroup => "groups",
        CustomObject => "objects",
        Offer => "offers",
        _ => unreachable!(),
    };
    let (input, call_key) = match kind {
        LiveAgent => (json!({"limit": 200}), "list"),
        _ => (json!({}), "list"),
    };
    Ok(rows(c.call_value(&kind.tool("list"), input, Some(call_key)).await?, key))
}

async fn pages(kind: Kind, c: &SetupCaller, form: Option<&str>) -> Result<Vec<Value>, SetupError> {
    let (key, limit) = match kind {
        Workflow => ("workflows", 50),
        Site | Form => ("projects", 50),
        EmailTemplate | InvoiceTemplate => ("templates", 100),
        KnowledgeBase => ("knowledgeBases", 100),
        HelpArticle => ("articles", 100),
        TriggerLink => ("links", 100),
        Product => ("products", 100),
        ChatWidget => ("widgets", 100),
        _ => unreachable!(),
    };
    let tool = if kind == Form { Site } else { kind }.tool("list");
    let mut out = vec![];
    let mut cursor = None;
    for page in 0..limit {
        let mut input = match kind {
            InvoiceTemplate => json!({}),
            TriggerLink => json!({"kind": "trigger", "limit": 200, "offset": page * 200}),
            Form => json!({"type": form, "limit": 200}),
            _ => json!({"limit": 200}),
        };
        if let Some(value) = cursor {
            input["cursor"] = value;
        }
        let call_key = match form {
            Some(t) => format!("list:{t}:{page}"),
            None => format!("list:{page}"),
        };
        let got = c.call_value(&tool, input, Some(&call_key)).await?;
        let cursor_key = if kind == InvoiceTemplate { "nextCursor" } else { "cursor" };
        let last = if kind == TriggerLink {
            cursor = None;
            got["hasMore"] != true
        } else {
            cursor = got.get(cursor_key).cloned();
            cursor == Some(Value::Null)
        };
        out.extend(rows(got, key));
        if last {
            break;
        }
    }
    Ok(out)
}

pub async fn products(c: &SetupCaller) -> Result<Vec<Value>, SetupError> {
    let mut products = pages(Product, c, None).await?;
    let of_offers = catalogue::products_of_offers(c).await?;
    products.retain(|p| !of_offers.contains(p.text("id").unwrap_or_default()));
    Ok(products)
}

pub async fn list(kind: Kind, c: &SetupCaller) -> Result<Vec<Listed>, SetupError> {
    let entries = match kind {
        Setting => return Ok(settings::list(&c.sub_account_id)),
        ReviewSettings => {
            let got = c.call_value("reputation.settings.export", json!({}), Some("list")).await?;
            return Ok(if got["saved"] == true { vec![Listed { id: review_id(&c.sub_account_id), name: REVIEW_NAME.into() }] } else { vec![] });
        }
        Form => {
            let mut out = vec![];
            for form in FORM_KINDS {
                out.extend(pages(kind, c, Some(form)).await?);
            }
            out
        }
        Product => products(c).await?,
        Site | Workflow | EmailTemplate | InvoiceTemplate | KnowledgeBase | HelpArticle | TriggerLink | ChatWidget => pages(kind, c, None).await?,
        _ => single(kind, c).await?,
    };
    let name = match kind {
        DocumentTemplate | HelpArticle => "title",
        CustomObject => "plural",
        _ => "name",
    };
    Ok(entries
        .iter()
        .filter_map(|entry| {
            match kind {
                Role if entry.get("builtIn") != Some(&Value::Null) => return None,
                AiSkill if entry["scope"] == "mine" => return None,
                Site if !entry.text("type").is_some_and(|s| SITE_TYPES.contains(&s)) => return None,
                _ => {}
            }
            let id = if kind == Form { entry.text("formId").filter(|s| !s.is_empty())? } else { entry.text("id")? };
            Some(Listed { id: id.to_owned(), name: entry.text(name)?.to_owned() })
        })
        .collect())
}
