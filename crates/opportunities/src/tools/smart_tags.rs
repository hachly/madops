// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use madops_base::context::{Ctx, kept};
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::json::{iso_ms, same_value};
use madops_base::record::{
    EXAMPLE_ID, FILTER, FilterEnv, FilterEnvOptions, ID, Place, QueryOptions, Reader, check_fields, check_operators, db_of, fields_read, filter_env, filter_fields, filter_read, invalid, lock_key, not_found,
    place_of, query_records, record_tool, saved_filter_env,
};
use madops_base::shared::js;
use madops_base::shared::money::micros_of_amount;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, TakesAway, Tool, handler};
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};

use crate::schemas::smart_tag;
use crate::smart_tags::{SMART_TAG_COLOURS, SMART_TAG_FIELD, SmartTagRow, SmartTagState, insert_smart_tag, load_smart_tag, load_smart_tags, log_smart_tag, write_smart_tag};
use crate::store::{KIND, MODULE, PipelineRow, admin_here, load_pipeline, load_pipelines, sees_pipeline, settings_of, visible_pipeline};
use madops_base::json::str_of;

const SETTINGS: Permission = Permission { module: MODULE, action: RoleAction::ManageSettings };
const NOT_COPIED: &str = "Snapshots and Shared items do not carry smart tags yet.";
const MAX_CONDITIONS: usize = 20;
const LARGE: i64 = 5_000_000_000;
const TEMPLATE_KEYS: [&str; 4] = ["large-value", "just-added", "no-owner", "new-and-large"];

struct Template {
    name: &'static str,
    description: &'static str,
    color: &'static str,
    filter: Value,
}

fn template(key: &str) -> Option<Template> {
    Some(match key {
        "large-value" => Template { name: "Large deal", description: "Worth more than 5,000.", color: "green", filter: json!({ "field": "value", "op": "more_than", "value": LARGE }) },
        "just-added" => Template { name: "Just added", description: "Added in the last 3 days.", color: "blue", filter: json!({ "field": "createdAt", "op": "in_last_days", "value": 3 }) },
        "no-owner" => Template { name: "Needs an owner", description: "Nobody owns it yet.", color: "orange", filter: json!({ "field": "ownerId", "op": "empty" }) },
        "new-and-large" => Template {
            name: "New and large",
            description: "Added in the last 7 days and worth more than 5,000.",
            color: "pink",
            filter: json!({ "all": [{ "field": "createdAt", "op": "in_last_days", "value": 7 }, { "field": "value", "op": "more_than", "value": LARGE }] }),
        },
        _ => return None,
    })
}

fn name_schema() -> Schema {
    z::string().trim().min(1).max(60)
}

fn description_schema() -> Schema {
    z::string().trim().max(200)
}

fn colour() -> Schema {
    z::enumeration(&SMART_TAG_COLOURS).describe("The chip's colour: blue, green, orange, teal, pink or sand.")
}

fn rule() -> Schema {
    FILTER.clone().describe("The rule, as opportunities.list's filter: a condition { \"field\": \"ownerId\", \"op\": \"empty\" }, or a group { \"all\": [...] } or { \"any\": [...] }. Money is { \"amount\": 5000 }.")
}

fn smart_tag_out(id: &str, version: i64, state: &SmartTagState) -> Value {
    json!({
        "id": id,
        "version": version,
        "name": state.name,
        "description": state.description,
        "color": state.color,
        "pipelineId": state.pipeline_id,
        "filter": state.filter,
        "deletedAt": state.deleted_at,
    })
}

async fn shown_out(ctx: &Ctx, place: &Place, id: &str, version: i64, state: &SmartTagState) -> Result<Value, Error> {
    let mut out = smart_tag_out(id, version, state);
    out["filter"] = filter_read(fields_read(ctx, place, KIND).await?.as_ref(), &state.filter);
    Ok(out)
}

fn micros(value: &Value, path: &str) -> Result<Value, Error> {
    if let Value::Array(items) = value {
        let mut out = Vec::with_capacity(items.len());
        for (i, item) in items.iter().enumerate() {
            out.push(micros(item, &format!("{path}.{i}"))?);
        }
        return Ok(Value::Array(out));
    }
    if let Value::Object(money) = value {
        if let Some(n @ Value::Number(_)) = money.get("amountMicros") {
            return Ok(n.clone());
        }
        if let Some(amount) = money.get("amount").and_then(Value::as_f64) {
            let currency = money.get("currency").and_then(Value::as_str);
            return match micros_of_amount(amount, currency, path) {
                Ok(m) => Ok(json!(m)),
                Err(error) => Err(invalid(path, error.message).into()),
            };
        }
    }
    Ok(value.clone())
}

fn as_kept(env: &FilterEnv, filter: &Value, path: &str) -> Result<Value, Error> {
    if let Some(items) = filter.get("all") {
        let mut out = Vec::new();
        for (i, f) in items.as_array().into_iter().flatten().enumerate() {
            out.push(as_kept(env, f, &format!("{path}.all.{i}"))?);
        }
        return Ok(json!({ "all": out }));
    }
    if let Some(items) = filter.get("any") {
        let mut out = Vec::new();
        for (i, f) in items.as_array().into_iter().flatten().enumerate() {
            out.push(as_kept(env, f, &format!("{path}.any.{i}"))?);
        }
        return Ok(json!({ "any": out }));
    }
    let field = filter.get("field").and_then(Value::as_str).unwrap_or("");
    let Some(value) = filter.get("value") else { return Ok(filter.clone()) };
    if !env.spec.money_columns.iter().any(|c| c == field) {
        return Ok(filter.clone());
    }
    let mut out: Map<String, Value> = filter.as_object().cloned().unwrap_or_default();
    out.insert("value".into(), micros(value, &format!("{path}.value"))?);
    Ok(Value::Object(out))
}

async fn checked_rule(ctx: &Ctx, db: &Db, place: &Place, filter: &Value, ours: bool) -> Result<Value, Error> {
    let named = filter_fields(Some(filter));
    if named.is_empty() {
        return Err(invalid("filter", "A smart tag needs a rule with at least one condition, such as { \"field\": \"ownerId\", \"op\": \"empty\" }.").into());
    }
    if named.len() > MAX_CONDITIONS {
        return Err(invalid("filter", format!("A rule holds at most {MAX_CONDITIONS} conditions; this one has {}.", named.len())).into());
    }
    if named.iter().any(|n| n == SMART_TAG_FIELD) {
        return Err(invalid("filter", "A smart tag's rule cannot name a smart tag. Give the conditions that one stands for instead.").into());
    }
    let reader = filter_env(db, place, KIND, Reader::Context(ctx), FilterEnvOptions::default()).await?;
    let env = if ours { saved_filter_env(&reader) } else { reader };
    let broken = check_fields(&env, Some(filter), &[], &[], "filter")?;
    if !broken.is_empty() {
        return Err(invalid("filter", format!("These fields were deleted: {}. Choose others.", broken.join(", "))).with_next("custom-fields.list lists the custom fields.").into());
    }
    check_operators(&env, Some(filter), "filter")?;
    let rule = as_kept(&env, filter, "filter")?;
    query_records(db, &saved_filter_env(&env), &ctx.visibility, &QueryOptions { filter: Some(&rule), limit: Some(1), uncounted: true, ..QueryOptions::default() }).await?;
    Ok(rule)
}

async fn checked_pipeline(ctx: &Ctx, db: &Db, place: &Place, pipeline_id: Option<&str>) -> Result<Option<String>, Error> {
    let Some(pipeline_id) = pipeline_id else { return Ok(None) };
    let p = load_pipeline(db, place, pipeline_id, false).await?;
    let seen = match &p {
        Some(p) if p.state.deleted_at.is_none() => sees_pipeline(p, &ctx.visibility, admin_here(ctx, place).await?),
        _ => false,
    };
    match p {
        Some(p) if seen => Ok(Some(p.id)),
        _ => Err(invalid("pipelineId", "That pipeline is no longer there. Choose another one, or every pipeline.").with_next("List the pipelines with pipelines.list, or give null for every pipeline.").into()),
    }
}

fn name_free(live: &[SmartTagRow], name: &str, except: Option<&str>) -> Result<(), Error> {
    let lower = js::to_lower(name);
    if let Some(taken) = live.iter().find(|tag| Some(tag.id.as_str()) != except && js::to_lower(&tag.state.name) == lower) {
        return Err(invalid("name", format!("There is already a smart tag named \"{}\". Choose another name.", taken.state.name)).with_next("Or change that one with opportunities.smart-tags.update.").into());
    }
    Ok(())
}

async fn lock_smart_tags(db: &Db, place: &Place) -> Result<(), Error> {
    lock_key(db, &["opportunity-smart-tags", &place.sub_account_id]).await
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let wanted = str_of(&input, "pipelineId");
    if let Some(id) = wanted {
        visible_pipeline(&ctx, &place, id, false, false).await?;
    }
    let admin = admin_here(&ctx, &place).await?;
    let pipelines: HashMap<String, PipelineRow> = load_pipelines(db, &place, None, false).await?.into_iter().map(|p| (p.id.clone(), p)).collect();
    let tags = load_smart_tags(db, &place).await?;
    let read = if tags.is_empty() { None } else { fields_read(&ctx, &place, KIND).await? };
    let shown: Vec<Value> = tags
        .iter()
        .filter(|tag| match tag.state.pipeline_id.as_deref() {
            None => true,
            Some(id) => {
                if wanted.is_some_and(|w| w != id) {
                    return false;
                }
                pipelines.get(id).is_some_and(|p| p.state.deleted_at.is_none() && sees_pipeline(p, &ctx.visibility, admin))
            }
        })
        .map(|tag| {
            let mut out = smart_tag_out(&tag.id, tag.version, &tag.state);
            out["filter"] = filter_read(read.as_ref(), &tag.state.filter);
            out
        })
        .collect();
    Ok(json!({ "smartTags": shown }))
}

async fn templates(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let currency = settings_of(db_of(&ctx)?, &place_of(&ctx.tenant)?).await?.currency;
    let listed: Vec<Value> = TEMPLATE_KEYS
        .iter()
        .filter_map(|key| template(key).map(|t| json!({ "key": key, "name": t.name, "description": t.description, "color": t.color, "filter": t.filter })))
        .collect();
    Ok(json!({ "currency": currency, "templates": listed }))
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let from = str_of(&input, "template").and_then(template);
    let Some(name) = str_of(&input, "name").map(str::to_owned).or_else(|| from.as_ref().map(|t| t.name.to_owned())) else {
        return Err(invalid("name", "A smart tag needs a name, or a template to take one from (opportunities.smart-tags.templates.list).").into());
    };
    let given = input.get("filter").filter(|f| !f.is_null());
    let filter = match (given, &from) {
        (None, None) => return Err(invalid("filter", "A smart tag needs a rule (filter), or a template to take one from (opportunities.smart-tags.templates.list).").into()),
        (None, Some(t)) => checked_rule(&ctx, db, &place, &t.filter, true).await?,
        (Some(given), _) => checked_rule(&ctx, db, &place, given, false).await?,
    };
    let pipeline_id = checked_pipeline(&ctx, db, &place, str_of(&input, "pipelineId")).await?;
    lock_smart_tags(db, &place).await?;
    let live = load_smart_tags(db, &place).await?;
    let state = SmartTagState {
        name: name.clone(),
        description: str_of(&input, "description").map(str::to_owned).or_else(|| from.as_ref().map(|t| t.description.to_owned())).unwrap_or_default(),
        color: str_of(&input, "color").map(str::to_owned).or_else(|| from.as_ref().map(|t| t.color.to_owned())).unwrap_or_else(|| "blue".to_owned()),
        pipeline_id,
        filter,
        deleted_at: None,
    };
    if let Some(held) = live.iter().find(|tag| same_value(&tag.state.to_json(), &state.to_json())) {
        return Ok(kept(&ctx, shown_out(&ctx, &place, &held.id, held.version, &held.state).await?));
    }
    name_free(&live, &name, None)?;
    let id = new_id();
    let version = insert_smart_tag(db, &place, &id, &state).await?;
    log_smart_tag(&ctx, &id, None, (&state, version));
    shown_out(&ctx, &place, &id, version, &state).await
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    lock_smart_tags(db, &place).await?;
    let tag = load_smart_tag(db, &place, str_of(&input, "id").unwrap_or(""), true).await?;
    let Some(tag) = tag.filter(|t| t.state.deleted_at.is_none()) else { return Err(not_found().into()) };
    if let Some(version) = input.get("version").and_then(Value::as_i64) {
        if version != tag.version {
            return Err(invalid(
                "version",
                format!("\"{}\" was changed since version {version}: it is now version {}. Open it again and save your change on top.", tag.state.name, tag.version),
            )
            .into());
        }
    }
    let mut next = tag.state.clone();
    if let Some(name) = str_of(&input, "name") {
        next.name = name.to_owned();
    }
    if let Some(description) = str_of(&input, "description") {
        next.description = description.to_owned();
    }
    if let Some(color) = str_of(&input, "color") {
        next.color = color.to_owned();
    }
    if let Some(filter) = input.get("filter") {
        if !same_value(filter, &filter_read(fields_read(&ctx, &place, KIND).await?.as_ref(), &tag.state.filter)) {
            next.filter = checked_rule(&ctx, db, &place, filter, false).await?;
        }
    }
    if let Some(pipeline) = input.get("pipelineId") {
        let pipeline = pipeline.as_str();
        if pipeline != tag.state.pipeline_id.as_deref() {
            next.pipeline_id = checked_pipeline(&ctx, db, &place, pipeline).await?;
        }
    }
    if same_value(&next.to_json(), &tag.state.to_json()) {
        return Ok(kept(&ctx, shown_out(&ctx, &place, &tag.id, tag.version, &tag.state).await?));
    }
    if next.name != tag.state.name {
        name_free(&load_smart_tags(db, &place).await?, &next.name, Some(&tag.id))?;
    }
    let version = write_smart_tag(db, &place, &tag.id, &next).await?;
    log_smart_tag(&ctx, &tag.id, Some((&tag.state, tag.version)), (&next, version));
    shown_out(&ctx, &place, &tag.id, version, &next).await
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let tag = load_smart_tag(db, &place, str_of(&input, "id").unwrap_or(""), true).await?;
    let Some(tag) = tag.filter(|t| t.state.deleted_at.is_none()) else { return Err(not_found().into()) };
    let next = SmartTagState { deleted_at: Some(iso_ms(ctx.now())), ..tag.state.clone() };
    let version = write_smart_tag(db, &place, &tag.id, &next).await?;
    log_smart_tag(&ctx, &tag.id, Some((&tag.state, tag.version)), (&next, version));
    shown_out(&ctx, &place, &tag.id, version, &next).await
}

pub fn tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "opportunities.smart-tags.list",
            title: "List smart tags",
            description: "Use this to see the smart tags: labels Opportunities carry by themselves while they match a rule, never set by hand. Each has its id, name, description, colour, rule and the pipeline it is for (null for every pipeline). With pipelineId, those that apply in that pipeline. Read which Opportunities carry one with opportunities.list: the column smartTags, or the filter { \"field\": \"smartTag\", \"op\": \"is\", \"value\": \"<id>\" }.",
            input: z::object([("pipelineId", ID.clone().optional().describe("Only the smart tags that apply in this pipeline: its own and those for every pipeline."))]),
            output: z::object([("smartTags", z::array(smart_tag()))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            examples: vec![json!({}), json!({ "pipelineId": EXAMPLE_ID })],
            handler: handler(list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "opportunities.smart-tags.templates.list",
            title: "List ready-made smart tags",
            description: "Use this to see the ready-made smart tags to start from: a large value, just added, no owner, and new with a large value. Add one with opportunities.smart-tags.create and its key as template; anything given beside it (a name, another rule, a pipeline) replaces the template's. Amounts are in millionths of the Sub-account's currency (currency), as rules are kept.",
            input: z::object(Vec::<(&str, Schema)>::new()),
            output: z::object([
                ("currency", z::string()),
                (
                    "templates",
                    z::array(z::object([
                        ("key", z::enumeration(&TEMPLATE_KEYS)),
                        ("name", z::string()),
                        ("description", z::string()),
                        ("color", z::string()),
                        ("filter", FILTER.clone()),
                    ])),
                ),
            ]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            examples: vec![json!({})],
            handler: handler(templates),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "opportunities.smart-tags.create",
            title: "Add a smart tag",
            description: "Use this to add a smart tag: a label every Opportunity matching its rule carries by itself, for one pipeline (pipelineId) or every pipeline. Give a name and a rule (filter), or a template key from opportunities.smart-tags.templates.list to start from a ready-made one. Nothing is set on any Opportunity: each carries it while it matches.",
            input: z::object([
                ("template", z::enumeration(&TEMPLATE_KEYS).optional().describe("A ready-made smart tag to start from; what is given beside it replaces its name, description, colour or rule.")),
                ("name", name_schema().optional().describe("Its name, up to 60 characters; needed without a template.")),
                ("description", description_schema().optional().describe("What it marks, up to 200 characters.")),
                ("color", colour().optional()),
                ("pipelineId", ID.clone().nullable().optional().describe("The one pipeline it applies to (from pipelines.list); null or left out for every pipeline.")),
                ("filter", rule().optional()),
            ]),
            output: smart_tag(),
            tables: vec!["opportunity_smart_tags"],
            action_class: ActionClass::Reversible,
            permission: SETTINGS,
            copy: CopyRule::not_applicable(NOT_COPIED),
            examples: vec![
                json!({ "template": "no-owner" }),
                json!({ "name": "Closing soon", "color": "teal", "filter": { "all": [{ "field": "status", "op": "is", "value": "open" }, { "field": "expectedCloseDate", "op": "not_empty" }] } }),
            ],
            handler: handler(create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "opportunities.smart-tags.update",
            title: "Change a smart tag",
            description: "Use this to change a smart tag's name, description, colour, rule (filter) or the pipeline it is for (pipelineId; null for every pipeline). What is left out stays. Opportunities carry it by the new rule from the next read.",
            input: z::object([
                ("id", ID.clone()),
                ("version", z::number().int().optional().describe("The version you saw; a newer stored version refuses the save.")),
                ("name", name_schema().optional()),
                ("description", description_schema().optional()),
                ("color", colour().optional()),
                ("pipelineId", ID.clone().nullable().optional()),
                ("filter", rule().optional()),
            ]),
            output: smart_tag(),
            tables: vec!["opportunity_smart_tags"],
            action_class: ActionClass::Reversible,
            permission: SETTINGS,
            copy: CopyRule::not_applicable(NOT_COPIED),
            examples: vec![json!({ "id": EXAMPLE_ID, "name": "Large deal", "filter": { "field": "value", "op": "more_than", "value": { "amount": 10000 } } })],
            handler: handler(update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "opportunities.smart-tags.delete",
            title: "Delete a smart tag",
            description: "Use this to delete a smart tag: no Opportunity carries it any more, and nothing about the Opportunities changes. A filter or smart list naming it then matches nothing until its condition is taken out. Undo brings it back.",
            input: z::object([("id", ID.clone())]),
            output: smart_tag(),
            tables: vec!["opportunity_smart_tags"],
            action_class: ActionClass::Reversible,
            takes_away: TakesAway::Yes,
            permission: SETTINGS,
            copy: CopyRule::not_applicable(NOT_COPIED),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(remove),
            ..Tool::default()
        }),
    ]
}
