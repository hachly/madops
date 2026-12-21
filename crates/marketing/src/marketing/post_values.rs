// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::context::{CallResult, Ctx};
use madops_base::error::Error;
use madops_base::record::merge::{BUSINESS_HOURS_FIELDS, CUSTOM_VALUE_FIELD, MergeSpot, merge_spot_at};
use madops_base::record::merge_fields::{MergeLookup, custom_value_field, custom_values_for, sender_merge_field};
use madops_base::record::record_tool;
use madops_base::record::schemas::list_param;
use madops_base::shared::merge_fields::{MergeGrammar, merge_field_uses, replace_merge_fields};
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::marketing::common::{MARKETING, SocialNets, check_post, comment_takers};
use crate::objects::{Row, id_of, js_trim, text};

pub const POST_VALUE_READS: [&str; 2] = ["custom-values.list", "phone-numbers.list"];

pub fn post_field(field: &str) -> bool {
    let sender = sender_merge_field(field);
    custom_value_field(field) && sender.is_none_or(|s| s.starts_with("business."))
}

fn lowered(field: &str) -> String {
    js_trim(field).to_lowercase()
}

fn is_custom_value(field: &str) -> bool {
    lowered(field).starts_with(CUSTOM_VALUE_FIELD)
}

fn is_hours(field: &str) -> bool {
    BUSINESS_HOURS_FIELDS.contains(&lowered(field).as_str())
}

fn custom_id(field: &str) -> String {
    lowered(field)[CUSTOM_VALUE_FIELD.len()..].to_owned()
}

struct Part {
    path: String,
    account_id: Option<String>,
    text: String,
}

fn parts_of(content: &Value, account_ids: &[String], takers: Option<&[String]>) -> Vec<Part> {
    let mut parts = vec![Part { path: "text".into(), account_id: None, text: text(content.get("text").unwrap_or(&Value::Null)) }];
    if let Some(Value::String(comment)) = content.get("firstComment")
        && takers.is_none_or(|t| t.iter().any(|id| account_ids.contains(id)))
    {
        parts.push(Part { path: "firstComment".into(), account_id: None, text: comment.clone() });
    }
    for id in account_ids {
        let Some(v) = content.get("versions").and_then(|v| v.get(id)).filter(|v| madops_base::js::truthy(v)) else { continue };
        if let Some(t) = v.get("text") {
            parts.push(Part { path: format!("versions.{id}.text"), account_id: Some(id.clone()), text: text(t) });
        }
        if let Some(Value::String(comment)) = v.get("firstComment") {
            parts.push(Part { path: format!("versions.{id}.firstComment"), account_id: Some(id.clone()), text: comment.clone() });
        }
        if let Some(Value::Object(options)) = v.get("options") {
            for (key, value) in options {
                if let Value::String(s) = value {
                    parts.push(Part { path: format!("versions.{id}.options.{key}"), account_id: Some(id.clone()), text: s.clone() });
                }
            }
        }
    }
    parts
}

#[derive(Clone, Debug, PartialEq)]
pub struct Use {
    pub field: String,
    pub fallback: Option<String>,
}

fn uses_in(text: &str) -> Vec<Use> {
    merge_field_uses(text, MergeGrammar::default())
        .into_iter()
        .filter(|u| post_field(&u.field))
        .map(|u| Use { field: u.field, fallback: u.fallback.map(|f| js_trim(&f)) })
        .collect()
}

pub struct PostValues {
    filled: Option<MergeLookup>,
    held: Option<Vec<(String, String, String)>>,
    unread: Option<String>,
    kept: Map<String, Value>,
}

static EVERY_POST_FIELD: LazyLock<Vec<String>> = LazyLock::new(|| vec![CUSTOM_VALUE_FIELD.to_owned(), "business.hours".into(), "business.name".into(), "business.phone".into()]);

pub async fn post_values(ctx: &Ctx, texts: Option<&[String]>, kept: &Map<String, Value>) -> Result<PostValues, Error> {
    let fields: Vec<String> = match texts {
        None => EVERY_POST_FIELD.clone(),
        Some(texts) => {
            let mut unique: Vec<String> = Vec::new();
            for t in texts {
                for u in uses_in(t) {
                    if !unique.contains(&u.field) {
                        unique.push(u.field);
                    }
                }
            }
            unique
        }
    };
    let fillable: Vec<String> = fields.into_iter().filter(|f| post_field(f)).collect();
    let mut held = None;
    let mut unread = None;
    if fillable.iter().any(|f| is_custom_value(f)) {
        match ctx.tools().call("custom-values.list", json!({})).await? {
            CallResult::Ok { data, .. } => {
                let mut values: Vec<(String, String, String)> = Vec::new();
                for v in data.get("customValues").and_then(Value::as_array).cloned().unwrap_or_default() {
                    let id = text(v.get("id").unwrap_or(&Value::Null)).to_lowercase();
                    let entry = (id.clone(), text(v.get("name").unwrap_or(&Value::Null)), text(v.get("value").unwrap_or(&Value::Null)));
                    match values.iter_mut().find(|e| e.0 == id) {
                        Some(slot) => *slot = entry,
                        None => values.push(entry),
                    }
                }
                held = Some(values);
            }
            CallResult::Err(error) => unread = Some(error.message.clone()),
        }
    }
    let filled = if fillable.is_empty() { None } else { Some(custom_values_for(ctx, &fillable).await?) };
    Ok(PostValues { filled, held, unread, kept: kept.clone() })
}

impl PostValues {
    fn filled(&self, field: &str, spot: Option<&MergeSpot>) -> Option<String> {
        self.filled.as_ref().and_then(|f| f(field, spot))
    }

    pub fn value(&self, field: &str, spot: &MergeSpot) -> Option<String> {
        if !post_field(field) {
            return None;
        }
        let found = self.filled(field, Some(spot));
        match found {
            Some(found) if is_hours(field) => Some(strip_final_dot(&found)),
            other => other,
        }
    }

    pub fn why(&self, use_: &Use) -> Option<String> {
        let shown = format!("{{{{{}}}}}", use_.field);
        if !post_field(&use_.field) {
            return None;
        }
        if is_custom_value(&use_.field) {
            if let Some(unread) = &self.unread {
                return Some(format!("The Sub-account's custom values could not be read to fill {shown}: {unread}"));
            }
            let id = custom_id(&use_.field);
            let own = self.held.as_ref().and_then(|h| h.iter().find(|e| e.0 == id));
            let Some((_, name, value)) = own else {
                return Some(match self.kept.get(&id) {
                    None => format!("{shown} is not one of this Sub-account's custom values; it may have been deleted."),
                    Some(name) => format!("The custom value \"{}\" ({shown}) is no longer one of this Sub-account's custom values; it may have been deleted.", text(name)),
                });
            };
            if js_trim(value).is_empty() && use_.fallback.is_none() {
                return Some(format!("The custom value \"{name}\" ({shown}) is empty here. Give it a value, or a fallback after a bar."));
            }
            return None;
        }
        if use_.fallback.is_some() || self.filled(&use_.field, None).is_some() {
            return None;
        }
        if is_hours(&use_.field) {
            return Some(format!("{shown} fills nothing here: no business hours are set. Set them, or give a fallback after a bar, as in {{{{business.hours|Call us for our hours}}}}."));
        }
        Some(format!("{shown} fills nothing here: the Sub-account has none to fill it with. Set it, or give a fallback after a bar."))
    }

    pub fn names(&self) -> Vec<(String, String)> {
        self.held.as_ref().map(|h| h.iter().map(|(id, name, _)| (id.clone(), name.clone())).collect()).unwrap_or_default()
    }
}

fn strip_final_dot(text: &str) -> String {
    let trimmed = text.trim_end_matches(|c: char| madops_base::z::js_trim(&c.to_string()).is_empty());
    match trimmed.strip_suffix('.') {
        Some(kept) => kept.to_owned(),
        None => text.to_owned(),
    }
}

fn fill_with(text: &str, values: &PostValues) -> String {
    if !text.contains("{{") {
        return text.to_owned();
    }
    replace_merge_fields(
        text,
        |u| {
            if !post_field(&u.field) {
                return u.whole.clone();
            }
            let use_ = Use { field: u.field.clone(), fallback: u.fallback.as_ref().map(|f| js_trim(f)) };
            if values.why(&use_).is_some() {
                return u.whole.clone();
            }
            match values.value(&use_.field, &merge_spot_at(text, u.index)) {
                Some(found) if !js_trim(&found).is_empty() => found,
                _ => use_.fallback.unwrap_or_default(),
            }
        },
        MergeGrammar::default(),
    )
}

pub struct Filled {
    pub content: Value,
    pub problems: Vec<Value>,
    pub value_names: Map<String, Value>,
}

pub async fn filled_post(ctx: &Ctx, content: &Value, account_ids: &[String], values: Option<&PostValues>, takers: Option<&[String]>) -> Result<Filled, Error> {
    let parts = parts_of(content, account_ids, takers);
    if !parts.iter().any(|p| p.text.contains("{{")) {
        return Ok(Filled { content: content.clone(), problems: Vec::new(), value_names: Map::new() });
    }
    let kept = content.get("valueNames").and_then(Value::as_object).cloned().unwrap_or_default();
    let own;
    let values = match values {
        Some(v) => v,
        None => {
            let texts: Vec<String> = parts.iter().map(|p| p.text.clone()).collect();
            own = post_values(ctx, Some(&texts), &kept).await?;
            &own
        }
    };
    let names = values.names();
    let mut value_names = Map::new();
    for part in &parts {
        for use_ in uses_in(&part.text) {
            if !is_custom_value(&use_.field) {
                continue;
            }
            let id = custom_id(&use_.field);
            let name = names.iter().find(|(n, _)| *n == id).map(|(_, name)| json!(name)).or_else(|| kept.get(&id).cloned());
            if let Some(name) = name {
                value_names.insert(id, name);
            }
        }
    }
    let mut problems: Vec<Value> = Vec::new();
    for part in &parts {
        for use_ in uses_in(&part.text) {
            if let Some(message) = values.why(&use_)
                && !problems.iter().any(|p| p["path"] == json!(part.path) && p["message"] == json!(message))
            {
                problems.push(json!({ "accountId": part.account_id, "path": part.path, "message": message }));
            }
        }
    }
    let fill = |t: &str| fill_with(t, values);
    let mut versions = Map::new();
    if let Some(Value::Object(all)) = content.get("versions") {
        for (id, v) in all {
            let mut out = v.as_object().cloned().unwrap_or_default();
            if let Some(Value::String(t)) = v.get("text") {
                out.insert("text".into(), json!(fill(t)));
            }
            if let Some(Value::String(c)) = v.get("firstComment") {
                out.insert("firstComment".into(), json!(fill(c)));
            }
            if let Some(Value::Object(options)) = v.get("options") {
                let filled: Map<String, Value> = options
                    .iter()
                    .map(|(k, o)| (k.clone(), match o {
                        Value::String(s) => json!(fill(s)),
                        other => other.clone(),
                    }))
                    .collect();
                out.insert("options".into(), Value::Object(filled));
            }
            versions.insert(id.clone(), Value::Object(out));
        }
    }
    let mut filled = content.as_object().cloned().unwrap_or_default();
    filled.insert("text".into(), json!(fill(&text(content.get("text").unwrap_or(&Value::Null)))));
    filled.insert("firstComment".into(), match content.get("firstComment") {
        Some(Value::String(c)) => json!(fill(c)),
        _ => Value::Null,
    });
    filled.insert("versions".into(), Value::Object(versions));
    Ok(Filled { content: Value::Object(filled), problems, value_names })
}

pub async fn filled_problems(ctx: &Ctx, content: &Value, accounts: &[Row], nets: &SocialNets) -> Result<Vec<Value>, Error> {
    Ok(checked_as_sent(ctx, content, accounts, nets).await?.0)
}

pub async fn checked_as_sent(ctx: &Ctx, content: &Value, accounts: &[Row], nets: &SocialNets) -> Result<(Vec<Value>, Map<String, Value>), Error> {
    let ids: Vec<String> = accounts.iter().map(id_of).collect();
    let takers = comment_takers(nets, accounts).await?;
    let filled = filled_post(ctx, content, &ids, None, Some(&takers)).await?;
    let mut problems = filled.problems;
    problems.extend(check_post(&filled.content, accounts, nets).await?);
    Ok((problems, filled.value_names))
}

pub fn with_value_names(content: &Value, value_names: &Map<String, Value>) -> Value {
    if value_names.is_empty() {
        return content.clone();
    }
    let mut out = content.as_object().cloned().unwrap_or_default();
    out.insert("valueNames".into(), Value::Object(value_names.clone()));
    Value::Object(out)
}

async fn preview(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let asked: Vec<String> = input.get("texts").and_then(Value::as_array).map(|a| a.iter().map(text).collect()).unwrap_or_default();
    let values = post_values(&ctx, Some(&asked), &Map::new()).await?;
    let texts: Vec<Value> = asked
        .iter()
        .map(|t| {
            let mut problems: Vec<Value> = Vec::new();
            for use_ in uses_in(t) {
                if let Some(message) = values.why(&use_)
                    && !problems.iter().any(|p| p["field"] == json!(use_.field))
                {
                    problems.push(json!({ "field": use_.field, "message": message }));
                }
            }
            json!({ "filled": fill_with(t, &values), "problems": problems })
        })
        .collect();
    let mut fields: Vec<Value> = match ctx.tools().call("custom-values.list", json!({})).await? {
        CallResult::Ok { data, .. } => data
            .get("customValues")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(|v| json!({ "name": format!("{CUSTOM_VALUE_FIELD}{}", text(v.get("id").unwrap_or(&Value::Null))), "label": v.get("name").cloned().unwrap_or(Value::Null) }))
            .collect(),
        CallResult::Err(_) => Vec::new(),
    };
    fields.push(json!({ "name": "business.hours", "label": "Business hours" }));
    fields.push(json!({ "name": "business.name", "label": "Business name" }));
    fields.push(json!({ "name": "business.phone", "label": "Business phone" }));
    Ok(json!({ "texts": texts, "fields": fields }))
}

pub fn post_value_tools() -> Vec<Tool> {
    vec![record_tool(Tool {
        name: "social.posts.preview",
        title: "Preview custom values in a post",
        description: "Fills the Sub-account's custom values into a post's texts as they would go out now, saving nothing: each text filled, and each of a post's merge fields it names that has nothing to fill it (a custom value this Sub-account does not hold, business hours or a phone it has none of without a fallback), with why. Such a post cannot be scheduled until fixed. Any other words between double braces (a Contact's field, {{SALE}}) are no field of a post's and go out as written. Also answers the merge fields a post takes here, for a composer to offer: each custom value ({{custom_values.<id>}}) with its name, {{business.hours}}, {{business.name}} and {{business.phone}}.",
        input: z::object([(
            "texts",
            list_param(z::string().max(10_000))
                .refine(|v| v.as_array().is_none_or(|a| a.len() <= 20), "At most 20 texts.")
                .optional()
                .describe("The post's texts to fill (its words, first comment, each account's own words); none to read only the fields a post takes."),
        )]),
        output: z::object([
            ("texts", z::array(z::object([("filled", z::string()), ("problems", z::array(z::object([("field", z::string()), ("message", z::string())])))]))),
            ("fields", z::array(z::object([("name", z::string()), ("label", z::string())]))),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MARKETING, action: RoleAction::View },
        includes: POST_VALUE_READS.to_vec(),
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A preview saves nothing.") },
        examples: vec![json!({ "texts": ["Open {{business.hours}} at {{business.name}}."] }), json!({})],
        handler: handler(preview),
        ..Tool::default()
    })]
}
