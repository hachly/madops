// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::kit;
use madops_base::record::json_param;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Calls, CopyRule, Permission, RoleAction, Tool, ToolScope, UndoRule, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};
use std::sync::Arc;
use madops_base::context::{CallResult, NestedCallOptions, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{ErrorCode, ToolError};
use madops_base::ids::new_id;
use madops_base::js::js_keys;
use madops_base::json::stringify;
use madops_base::record::{Place, RecordUndoTarget, Restored, changed, db_of, invalid, not_found, one, place_of, rows};
use madops_base::seams::copying::{CopyAsk, Placement, SetupError, caller_here, caller_in, copy_target, refusal_of, setup_kind};
use crate::agents::definition::{LIVE_AGENT_TOOLS, Problem, STANDARD_FIELDS, apply_change, compare, empty_definition, flow_problems, is_record_field, own_problems, record_field, refuse};
use crate::agents::store::{AGENT_KIND, Agent, AgentUndo, agent_out, answering, ids_of, load_agent, save_agent, version_of};
use crate::shapes::js_trim;

const NOT_FOUND_HERE: &str = "Not found in this Sub-account.";
pub const CONTACT_SWITCH_KIND: &str = "ai-contact-switch";
pub const THREAD_KIND: &str = "ai-agent-thread";

pub fn approved_models(gateway: &crate::gateway::Gateway) -> Vec<String> {
    let options = &gateway.options;
    let mut out: Vec<String> = Vec::new();
    let mut add = |m: &str| {
        if !out.iter().any(|o| o == m) {
            out.push(m.to_owned());
        }
    };
    add(&gateway.model("text"));
    let mut providers: Vec<&String> = options.own_models.keys().collect();
    providers.sort_by_key(|p| match p.as_str() {
        "openai" => 0,
        "anthropic" => 1,
        _ => 2,
    });
    for provider in providers {
        if let Some(text) = options.own_models[provider].get("text") {
            add(text);
        }
    }
    out
}

fn model_of(ctx: &Ctx) -> Result<String, Error> {
    Ok(crate::state::ai_of(ctx)?.gateway.model("text"))
}

fn approved(ctx: &Ctx) -> Result<Vec<String>, Error> {
    Ok(approved_models(&crate::state::ai_of(ctx)?.gateway))
}

async fn existing(ctx: &Ctx, tool: &str, ids: &[String]) -> Result<Vec<String>, Error> {
    let mut out = Vec::new();
    for id in ids {
        if ctx.tools().call(tool, json!({ "id": id })).await?.ok() {
            out.push(id.clone());
        }
    }
    Ok(out)
}

pub async fn live_knowledge_bases(db: &Db, place: &Place, ids: &[String]) -> Result<Vec<(String, String)>, Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let found = rows(
        db,
        "SELECT id, name FROM ai_knowledge_bases WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND deleted_at IS NULL",
        madops_base::params![&place.sub_account_id, &place.account_id, Param::array(ids)],
    )
    .await?;
    Ok(found.iter().map(|r| (r.string("id"), r.string("name"))).collect())
}

async fn object_field_keys(ctx: &Ctx, key: &str) -> Result<Option<Vec<String>>, Error> {
    match ctx.tools().call("custom-objects.get", json!({ "key": key })).await? {
        CallResult::Ok { data, .. } => Ok(Some(data["fields"].as_array().into_iter().flatten().map(|f| f["key"].as_str().unwrap_or_default().to_owned()).collect())),
        CallResult::Err(_) => Ok(None),
    }
}

async fn contact_field_keys(ctx: &Ctx) -> Result<Option<Vec<String>>, Error> {
    match ctx.tools().call("custom-fields.list", json!({ "kind": "contact" })).await? {
        CallResult::Ok { data, .. } => {
            let mut keys: Vec<String> = STANDARD_FIELDS.iter().map(|s| (*s).to_owned()).collect();
            keys.extend(data["fields"].as_array().into_iter().flatten().map(|f| f["key"].as_str().unwrap_or_default().to_owned()));
            Ok(Some(keys))
        }
        CallResult::Err(_) => Ok(None),
    }
}

async fn check_references(ctx: &Ctx, db: &Db, place: &Place, def: &Value, changed: &[String], self_id: Option<&str>) -> Result<Vec<Problem>, Error> {
    let mut problems = Vec::new();
    let has = |k: &str| changed.iter().any(|c| c == k);
    if has("calendarIds") {
        let ids = ids_of(&def["calendarIds"]);
        let seen = existing(ctx, "calendars.get", &ids).await?;
        for (n, id) in ids.iter().enumerate() {
            if !seen.contains(id) {
                problems.push(Problem::new(format!("calendarIds.{n}"), NOT_FOUND_HERE));
            }
        }
    }
    if has("workflowIds") {
        let ids = ids_of(&def["workflowIds"]);
        let seen = existing(ctx, "workflows.get", &ids).await?;
        for (n, id) in ids.iter().enumerate() {
            if !seen.contains(id) {
                problems.push(Problem::new(format!("workflowIds.{n}"), NOT_FOUND_HERE));
            }
        }
    }
    if has("knowledgeBaseIds") {
        let ids = ids_of(&def["knowledgeBaseIds"]);
        let seen = live_knowledge_bases(db, place, &ids).await?;
        for (n, id) in ids.iter().enumerate() {
            if !seen.iter().any(|(s, _)| s == id) {
                problems.push(Problem::new(format!("knowledgeBaseIds.{n}"), NOT_FOUND_HERE));
            }
        }
    }
    if has("handoff") {
        let agent_ids = ids_of(&def["handoff"]["agentIds"]);
        if !agent_ids.is_empty() {
            let found = rows(
                db,
                "SELECT id FROM ai_agents WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND deleted_at IS NULL",
                madops_base::params![&place.sub_account_id, &place.account_id, Param::array(&agent_ids)],
            )
            .await?;
            let seen: Vec<String> = found.iter().map(|r| r.string("id")).collect();
            for (n, id) in agent_ids.iter().enumerate() {
                if !seen.contains(id) {
                    problems.push(Problem::new(format!("handoff.agentIds.{n}"), NOT_FOUND_HERE));
                } else if Some(id.as_str()) == self_id {
                    problems.push(Problem::new(format!("handoff.agentIds.{n}"), "An agent cannot hand off to itself."));
                }
            }
        }
        if let Some(user) = def["handoff"]["userId"].as_str() {
            if existing(ctx, "users.get", &[user.to_owned()]).await?.is_empty() {
                problems.push(Problem::new("handoff.userId", NOT_FOUND_HERE));
            }
        }
        if let Some(assignee) = def["handoff"].get("ticket").and_then(|t| t.get("assigneeId")).and_then(Value::as_str) {
            if existing(ctx, "users.get", &[assignee.to_owned()]).await?.is_empty() {
                problems.push(Problem::new("handoff.ticket.assigneeId", NOT_FOUND_HERE));
            }
        }
    }
    if has("settableFields") || has("visibleFields") {
        let settable = ids_of(&def["settableFields"]);
        let visible = ids_of(&def["visibleFields"]);
        if let Some(keys) = contact_field_keys(ctx).await? {
            for (n, key) in settable.iter().enumerate() {
                if !keys.contains(key) {
                    problems.push(Problem::new(format!("settableFields.{n}"), format!("{key} is not a field of this Sub-account's Contacts.")));
                }
            }
            for (n, key) in visible.iter().enumerate() {
                if !is_record_field(key) && !keys.contains(key) {
                    problems.push(Problem::new(format!("visibleFields.{n}"), format!("{key} is not a field of this Sub-account's Contacts.")));
                }
            }
        }
        let mut objects: Vec<(String, Option<Vec<String>>)> = Vec::new();
        for (n, key) in visible.iter().enumerate() {
            let Some((object_key, field_key)) = record_field(key) else { continue };
            if !objects.iter().any(|(k, _)| *k == object_key) {
                let fields = object_field_keys(ctx, &object_key).await?;
                objects.push((object_key.clone(), fields));
            }
            let fields = objects.iter().find(|(k, _)| *k == object_key).and_then(|(_, f)| f.as_ref());
            match fields {
                None => problems.push(Problem::new(format!("visibleFields.{n}"), format!("{object_key} is not a custom object of this Sub-account."))),
                Some(fields) if !fields.contains(&field_key) => problems.push(Problem::new(format!("visibleFields.{n}"), format!("{field_key} is not a field of {object_key}."))),
                Some(_) => {}
            }
        }
    }
    Ok(problems)
}

fn parts_of(change: &Value) -> Vec<String> {
    js_keys(change.as_object().unwrap_or(&serde_json::Map::new())).into_iter().filter(|k| k.as_str() != "id" && k.as_str() != "name").cloned().collect()
}

pub async fn needs_of(ctx: &Ctx, db: &Db, place: &Place, def: &Value) -> Result<Vec<Value>, Error> {
    let mut needs = Vec::new();
    let calendars = ids_of(&def["calendarIds"]);
    let seen = existing(ctx, "calendars.get", &calendars).await?;
    for id in calendars.iter().filter(|id| !seen.contains(id)) {
        needs.push(json!({ "kind": "calendar", "name": id, "detail": "Choose which Calendar this agent books into here." }));
    }
    let workflows = ids_of(&def["workflowIds"]);
    let seen = existing(ctx, "workflows.get", &workflows).await?;
    for id in workflows.iter().filter(|id| !seen.contains(id)) {
        needs.push(json!({ "kind": "workflow", "name": id, "detail": "Choose which workflow this agent enrols Contacts in here." }));
    }
    let bases = ids_of(&def["knowledgeBaseIds"]);
    let seen = live_knowledge_bases(db, place, &bases).await?;
    for id in bases.iter().filter(|id| !seen.iter().any(|(s, _)| s == *id)) {
        needs.push(json!({ "kind": "knowledge-base", "name": id, "detail": "Choose which knowledge base this agent answers from here." }));
    }
    Ok(needs)
}

async fn deleted_bases(db: &Db, place: &Place, def: &Value) -> Result<Vec<Problem>, Error> {
    let ids = ids_of(&def["knowledgeBaseIds"]);
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let found = rows(
        db,
        "SELECT id, name, deleted_at FROM ai_knowledge_bases WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])",
        madops_base::params![&place.sub_account_id, &place.account_id, Param::array(&ids)],
    )
    .await?;
    let mut problems = Vec::new();
    for (n, id) in ids.iter().enumerate() {
        match found.iter().find(|f| f.string("id") == *id) {
            None => problems.push(Problem::new(format!("knowledgeBaseIds.{n}"), "A knowledge base it answers from no longer exists.")),
            Some(kb) if !kb.value("deleted_at").is_null() => {
                problems.push(Problem::new(format!("knowledgeBaseIds.{n}"), format!("The knowledge base '{}' was deleted; remove it from the agent or restore it.", kb.string("name"))))
            }
            Some(_) => {}
        }
    }
    Ok(problems)
}

pub(crate) fn parse_int_prefix(text: &str) -> i64 {
    let t = madops_base::shared::js::trim(text);
    let (sign, rest) = match t.strip_prefix('-') {
        Some(r) => (-1, r),
        None => (1, t.strip_prefix('+').unwrap_or(t)),
    };
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse::<i64>().map_or(0, |n| sign * n)
}

async fn live_ai_agents_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let name = js_trim(input["name"].as_str().unwrap_or_default()).to_owned();
    if name.is_empty() {
        return Err(refuse(&[Problem::new("name", "A name is needed for the agent.")]));
    }
    let mut problems = Vec::new();
    let def = apply_change(&empty_definition(&model_of(&ctx)?), &input, &mut problems);
    problems.extend(own_problems(&def, &approved(&ctx)?));
    problems.extend(check_references(&ctx, db, &place, &def, &parts_of(&input), None).await?);
    if !problems.is_empty() {
        return Err(refuse(&problems));
    }
    let next = Agent {
        id: new_id(),
        name,
        draft: def,
        channel_account_ids: Vec::new(),
        status: "draft".into(),
        live_version: None,
        latest_version: None,
        needs: input.get("needs").cloned().unwrap_or_else(|| json!([])),
        shared_item_id: None,
        permission_version: 0,
        version: 0,
        created_at: String::new(),
        deleted_at: None,
    };
    let agent = save_agent(&ctx, db, &place, None, &next).await?;
    agent_out(db, &place, &agent).await
}

async fn live_ai_agents_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = load_agent(db, &place, input["id"].as_str().unwrap_or_default(), &model_of(&ctx)?, true, false).await?;
    let name = match input.get("name").and_then(Value::as_str) {
        None => before.name.clone(),
        Some(n) => js_trim(n).to_owned(),
    };
    if name.is_empty() {
        return Err(refuse(&[Problem::new("name", "A name is needed for the agent.")]));
    }
    let mut problems = Vec::new();
    let def = apply_change(&before.draft, &input, &mut problems);
    problems.extend(own_problems(&def, &approved(&ctx)?));
    problems.extend(check_references(&ctx, db, &place, &def, &parts_of(&input), Some(&before.id)).await?);
    if !problems.is_empty() {
        return Err(refuse(&problems));
    }
    let before_needs = before.needs.as_array().map_or(0, Vec::len);
    let needs = if before_needs == 0 { Vec::new() } else { needs_of(&ctx, db, &place, &def).await? };
    let unchanged = name == before.name && stringify(&def) == stringify(&before.draft) && needs.len() == before_needs;
    if unchanged {
        return Ok(kept(&ctx, agent_out(db, &place, &before).await?));
    }
    let next = Agent { name, draft: def, needs: json!(needs), ..before.clone() };
    let agent = save_agent(&ctx, db, &place, Some(&before), &next).await?;
    agent_out(db, &place, &agent).await
}

async fn live_ai_agents_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let agent = load_agent(db, &place, input["id"].as_str().unwrap_or_default(), &model_of(&ctx)?, false, false).await?;
    agent_out(db, &place, &agent).await
}

async fn live_ai_agents_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let limit = input.get("limit").and_then(Value::as_f64).map_or(50, |l| l as i64);
    let offset = input.get("cursor").and_then(Value::as_str).map_or(0, |c| parse_int_prefix(c).max(0));
    let trash = input.get("trash") == Some(&Value::Bool(true));
    let found = rows(
        db,
        "SELECT id FROM ai_agents WHERE sub_account_id = $1 AND account_id = $2 AND (deleted_at IS NOT NULL) = $3 ORDER BY created_at, id LIMIT $4 OFFSET $5",
        madops_base::params![&place.sub_account_id, &place.account_id, trash.to_string(), (limit + 1).to_string(), offset.to_string()],
    )
    .await?;
    let model = model_of(&ctx)?;
    let mut agents = Vec::new();
    for row in found.iter().take(limit as usize) {
        let agent = load_agent(db, &place, &row.string("id"), &model, false, true).await?;
        agents.push(agent_out(db, &place, &agent).await?);
    }
    let cursor = if found.len() as i64 > limit { Value::String((offset + limit).to_string()) } else { Value::Null };
    Ok(json!({ "agents": agents, "cursor": cursor }))
}

async fn live_ai_agents_options(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    Ok(json!({ "tools": LIVE_AGENT_TOOLS, "standardFields": STANDARD_FIELDS, "models": approved(&ctx)? }))
}

async fn live_ai_agents_publish(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let model = model_of(&ctx)?;
    let before = load_agent(db, &place, input["id"].as_str().unwrap_or_default(), &model, true, false).await?;
    if let Some(wanted) = input.get("version").and_then(Value::as_f64).map(|v| v as i64) {
        let Some(old) = version_of(db, &place, &before.id, wanted, &model).await? else {
            return Err(refuse(&[Problem::new("version", format!("{} has no version {wanted}.", before.name))]));
        };
        let missing = deleted_bases(db, &place, &old).await?;
        if !missing.is_empty() {
            return Err(refuse(&missing));
        }
        if before.live_version == Some(wanted) && before.status == "live" {
            return Ok(kept(&ctx, json!({ "agent": agent_out(db, &place, &before).await?, "version": wanted })));
        }
        let next = Agent { status: "live".into(), live_version: Some(wanted), ..before.clone() };
        let agent = save_agent(&ctx, db, &place, Some(&before), &next).await?;
        return Ok(json!({ "agent": agent_out(db, &place, &agent).await?, "version": wanted }));
    }
    let mut problems = flow_problems(&before.draft);
    problems.extend(deleted_bases(db, &place, &before.draft).await?);
    for n in before.needs.as_array().into_iter().flatten() {
        problems.push(Problem::new("needs", format!("This copy still needs a choice: {} ({})", n["detail"].as_str().unwrap_or_default(), n["name"].as_str().unwrap_or_default())));
    }
    if !problems.is_empty() {
        return Err(refuse(&problems));
    }
    let top = one(db, "SELECT max(version) AS n FROM ai_agent_versions WHERE sub_account_id = $1 AND account_id = $2 AND agent_id = $3", madops_base::params![&place.sub_account_id, &place.account_id, &before.id]).await?;
    let version = top.and_then(|r| r.value("n").as_f64()).map_or(0, |n| n as i64) + 1;
    let principal = &ctx.tenant.principal;
    db.query(
        "INSERT INTO ai_agent_versions (sub_account_id, account_id, agent_id, version, definition, published_at, published_by_kind, published_by_id)
         VALUES ($1, $2, $3, $4, $5::jsonb, to_timestamp($6 / 1000.0), $7, $8)",
        madops_base::params![&place.sub_account_id, &place.account_id, &before.id, version.to_string(), stringify(&before.draft), ctx.now().to_string(), principal.kind.as_str(), &principal.id],
    )
    .await?;
    let next = Agent { status: "live".into(), live_version: Some(version), latest_version: Some(version), ..before.clone() };
    let agent = save_agent(&ctx, db, &place, Some(&before), &next).await?;
    Ok(json!({ "agent": agent_out(db, &place, &agent).await?, "version": version }))
}

async fn live_ai_agents_unpublish(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = load_agent(db, &place, input["id"].as_str().unwrap_or_default(), &model_of(&ctx)?, true, false).await?;
    if before.live_version.is_none() {
        return Ok(kept(&ctx, agent_out(db, &place, &before).await?));
    }
    let next = Agent { status: "unpublished".into(), live_version: None, ..before.clone() };
    let agent = save_agent(&ctx, db, &place, Some(&before), &next).await?;
    agent_out(db, &place, &agent).await
}

fn safe_json(text: &str) -> Value {
    serde_json::from_str::<Value>(text).map(madops_base::json::normalize_numbers).unwrap_or_else(|_| Value::String(text.to_owned()))
}

async fn live_ai_agents_versions_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let agent = load_agent(db, &place, input["id"].as_str().unwrap_or_default(), &model_of(&ctx)?, false, true).await?;
    let found = rows(
        db,
        "SELECT version, definition, published_at, published_by_kind, published_by_id FROM ai_agent_versions WHERE sub_account_id = $1 AND account_id = $2 AND agent_id = $3 ORDER BY version DESC",
        madops_base::params![&place.sub_account_id, &place.account_id, &agent.id],
    )
    .await?;
    let mut changes = Vec::new();
    if let Some(asked) = input.get("compare").filter(|c| !c.is_null()) {
        let asked = if let Value::String(text) = asked { safe_json(text) } else { asked.clone() };
        let wanted = |k: &str| asked[k].as_f64();
        let pick = |k: &str| found.iter().find(|v| v.value("version").as_f64() == wanted(k));
        let Some(from) = pick("from") else { return Err(invalid("compare.from", format!("{} has no version {}.", agent.name, madops_base::json::js_number(wanted("from").unwrap_or(f64::NAN)))).into()) };
        let Some(to) = pick("to") else { return Err(invalid("compare.to", format!("{} has no version {}.", agent.name, madops_base::json::js_number(wanted("to").unwrap_or(f64::NAN)))).into()) };
        let empty = serde_json::Map::new();
        let (a, b) = (from.value("definition"), to.value("definition"));
        changes = compare(a.as_object().unwrap_or(&empty), b.as_object().unwrap_or(&empty), "");
    }
    let versions: Vec<Value> = found
        .iter()
        .map(|v| {
            json!({
                "version": v.value("version"),
                "publishedAt": v.string("published_at"),
                "publishedBy": { "kind": v.string("published_by_kind"), "id": v.string("published_by_id") },
                "definition": v.value("definition"),
            })
        })
        .collect();
    Ok(json!({ "versions": versions, "changes": changes }))
}

async fn live_ai_agents_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = load_agent(db, &place, input["id"].as_str().unwrap_or_default(), &model_of(&ctx)?, true, true).await?;
    if before.deleted_at.is_some() {
        return Ok(kept(&ctx, agent_out(db, &place, &before).await?));
    }
    let next = Agent { channel_account_ids: Vec::new(), live_version: None, deleted_at: Some(madops_base::json::iso_ms(ctx.now())), ..before.clone() };
    let agent = save_agent(&ctx, db, &place, Some(&before), &next).await?;
    agent_out(db, &place, &agent).await
}

async fn live_ai_agents_restore(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = load_agent(db, &place, input["id"].as_str().unwrap_or_default(), &model_of(&ctx)?, true, true).await?;
    if before.deleted_at.is_none() {
        return Err(invalid("id", format!("{} is not in the trash.", before.name)).into());
    }
    let status = if before.latest_version.is_none() { "draft" } else { "unpublished" };
    let next = Agent { status: status.into(), live_version: None, deleted_at: None, ..before.clone() };
    let agent = save_agent(&ctx, db, &place, Some(&before), &next).await?;
    agent_out(db, &place, &agent).await
}

async fn live_ai_agents_channels_set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = load_agent(db, &place, input["id"].as_str().unwrap_or_default(), &model_of(&ctx)?, true, false).await?;
    let mut wanted: Vec<String> = Vec::new();
    for id in ids_of(&input["channelAccountIds"]) {
        if !wanted.contains(&id) {
            wanted.push(id);
        }
    }
    let mut problems = Vec::new();
    let taken = answering(db, &place, &wanted, Some(&before.id)).await?;
    for (n, id) in wanted.iter().enumerate() {
        if let Some(other) = taken.iter().find(|a| a.channel_account_ids.contains(id)) {
            problems.push(Problem::new(format!("channelAccountIds.{n}"), format!("{} already answers this Channel account; take it off {} first.", other.name, other.name)));
            continue;
        }
        if before.channel_account_ids.contains(id) {
            continue;
        }
        if !ctx.tools().call("channel-accounts.get", json!({ "id": id })).await?.ok() {
            problems.push(Problem::new(format!("channelAccountIds.{n}"), NOT_FOUND_HERE));
        }
    }
    if !problems.is_empty() {
        return Err(refuse(&problems));
    }
    let sorted = |list: &[String]| {
        let mut list = list.to_vec();
        list.sort_by(|a, b| madops_base::json::js_cmp(a, b));
        list
    };
    if sorted(&wanted) == sorted(&before.channel_account_ids) {
        return Ok(kept(&ctx, agent_out(db, &place, &before).await?));
    }
    let next = Agent { channel_account_ids: wanted, ..before.clone() };
    let agent = save_agent(&ctx, db, &place, Some(&before), &next).await?;
    agent_out(db, &place, &agent).await
}

async fn live_ai_agents_contact_switch_set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = input["contactId"].as_str().unwrap_or_default().to_owned();
    let on = input["on"].as_bool().unwrap_or(false);
    if !ctx.tools().call("contacts.get", json!({ "id": contact_id })).await?.ok() {
        return Err(not_found().into());
    }
    let row = one(
        db,
        "SELECT off, version::text FROM ai_agent_contacts_off WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 FOR UPDATE",
        madops_base::params![&place.sub_account_id, &place.account_id, &contact_id],
    )
    .await?;
    let was_on = row.as_ref().is_none_or(|r| r.bool("off") != Some(true));
    if was_on == on {
        return Ok(kept(&ctx, json!({ "contactId": contact_id, "on": on })));
    }
    let row_version = row.as_ref().and_then(|r| r.str("version")).and_then(|v| v.parse::<i64>().ok());
    let version = row_version.unwrap_or(0) + 1;
    db.query(
        "INSERT INTO ai_agent_contacts_off (sub_account_id, account_id, contact_id, off, version) VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (sub_account_id, account_id, contact_id) DO UPDATE SET off = EXCLUDED.off, version = EXCLUDED.version",
        madops_base::params![&place.sub_account_id, &place.account_id, &contact_id, (!on).to_string(), version.to_string()],
    )
    .await?;
    let before = json!({ "on": was_on });
    changed(&ctx, CONTACT_SWITCH_KIND, &contact_id, row_version.map(|v| (&before, v)), (&json!({ "on": on }), version));
    Ok(json!({ "contactId": contact_id, "on": on }))
}

async fn conversations_handback(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let conversation = match ctx.tools().call("conversations.get", json!({ "id": input["id"], "markRead": false })).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(error) => return Err(error.into()),
    };
    let conversation_id = conversation["id"].as_str().unwrap_or_default().to_owned();
    let channel = conversation["channelAccountId"].as_str().map(str::to_owned);
    let agents = match &channel {
        None => Vec::new(),
        Some(c) => answering(db, &place, std::slice::from_ref(c), None).await?,
    };
    let agent_id = agents.first().map(|a| a.id.clone());
    let row = one(
        db,
        "SELECT state, agent_id, handed_to, version::text FROM ai_agent_threads WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id = $3 FOR UPDATE",
        madops_base::params![&place.sub_account_id, &place.account_id, &conversation_id],
    )
    .await?;
    let settled = row.as_ref().is_none_or(|r| r.string("state") == "agent" && r.str("handed_to").is_none() && (r.str("agent_id") == agent_id || agent_id.is_none()));
    if settled {
        let shown = row.as_ref().and_then(|r| r.str("agent_id")).or_else(|| agent_id.clone());
        return Ok(kept(&ctx, json!({ "conversationId": conversation_id, "agentId": shown })));
    }
    let row_version = row.as_ref().and_then(|r| r.str("version")).and_then(|v| v.parse::<i64>().ok());
    let version = row_version.unwrap_or(0) + 1;
    db.query(
        "INSERT INTO ai_agent_threads (sub_account_id, account_id, conversation_id, contact_id, channel_account_id, agent_id, state, handed_back_at, version)
         VALUES ($1, $2, $3, $4, $5, $6, 'agent', to_timestamp($7 / 1000.0), $8)
         ON CONFLICT (sub_account_id, account_id, conversation_id) DO UPDATE SET agent_id = EXCLUDED.agent_id, state = 'agent', handed_back_at = EXCLUDED.handed_back_at, handed_to = NULL, version = EXCLUDED.version",
        madops_base::params![
            &place.sub_account_id,
            &place.account_id,
            &conversation_id,
            conversation["contactId"].as_str().unwrap_or_default(),
            channel.clone(),
            agent_id.clone(),
            ctx.now().to_string(),
            version.to_string()
        ],
    )
    .await?;
    let before = row.as_ref().map(|r| json!({ "state": r.string("state"), "agentId": r.str("agent_id") }));
    changed(&ctx, THREAD_KIND, &conversation_id, before.as_ref().zip(row_version), (&json!({ "state": "agent", "agentId": agent_id }), version));
    Ok(json!({ "conversationId": conversation_id, "agentId": agent_id }))
}

async fn agent_in(db: &Db, sub_account_id: &str, id: &str) -> Result<(String, String, bool), Error> {
    let row = one(
        db,
        "SELECT id, name, deleted_at FROM ai_agents WHERE sub_account_id = $1 AND id = $2 AND sub_account_id = ANY ((SELECT tenancy.sub_account_ids())::uuid[])",
        madops_base::params![sub_account_id, id],
    )
    .await?;
    let Some(row) = row else { return Err(not_found().into()) };
    Ok((row.string("id"), row.string("name"), !row.value("deleted_at").is_null()))
}

async fn require_reach(db: &Db, sub_account_ids: &[String]) -> Result<(), Error> {
    let reach = one(db, "SELECT tenancy.sub_account_ids()::text[] AS ids", madops_base::params![]).await?;
    let mine = reach.map(|r| ids_of(&r.value("ids"))).unwrap_or_default();
    if sub_account_ids.iter().any(|id| !mine.contains(id)) {
        return Err(not_found().into());
    }
    Ok(())
}

async fn live_ai_agents_share(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let mut targets: Vec<String> = Vec::new();
    for id in ids_of(&input["subAccountIds"]) {
        if !targets.contains(&id) {
            targets.push(id);
        }
    }
    let from = input["fromSubAccountId"].as_str().unwrap_or_default().to_owned();
    require_reach(db, &[vec![from.clone()], targets.clone()].concat()).await?;
    let (agent_id, agent_name, deleted) = agent_in(db, &from, input["id"].as_str().unwrap_or_default()).await?;
    if deleted {
        return Err(invalid("id", format!("{agent_name} is in the trash; restore it before sharing it.")).into());
    }
    if setup_kind("live-ai-agent").is_none() {
        return Err(ToolError::new(ErrorCode::Internal, "Live AI agents cannot be shared on this server.").into());
    }
    let here = caller_here(&ctx);
    let item = here
        .call_value("shared-items.create", json!({ "kind": "live-ai-agent", "name": agent_name, "from": { "subAccountId": from, "objectId": agent_id } }), Some("item"))
        .await
        .map_err(setup_error)?;
    let linked = here.call_value("shared-items.link", json!({ "id": item["id"], "subAccountIds": targets }), Some("link")).await.map_err(setup_error)?;
    let results = linked["results"].as_array().cloned().unwrap_or_default();
    if let Some(failed) = results.iter().find(|r| r["ok"] != Value::Bool(true)) {
        let why = failed["error"].get("message").and_then(Value::as_str).unwrap_or("the copy failed");
        return Err(invalid("subAccountIds", format!("It could not be linked: {why}.")).into());
    }
    let copies: Vec<Value> = results.iter().filter(|r| r["copy"].is_object()).map(|r| json!({ "subAccountId": r["subAccountId"], "agentId": r["copy"]["objectId"] })).collect();
    Ok(json!({ "sharedItemId": item["id"], "copies": copies }))
}

fn setup_error(error: SetupError) -> Error {
    match error {
        SetupError::Failed(failed) => failed.error.into(),
        SetupError::Error(error) => error,
    }
}

async fn live_ai_agents_copy(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let account_id = ctx.tenant.account_id.clone();
    let here = ctx.tenant.sub_account_id.clone();
    let id = input["id"].as_str().unwrap_or_default().to_owned();
    let from = match &here {
        Some(sub) => Some(sub.clone()),
        None => one(
            db,
            "SELECT sub_account_id FROM ai_agents WHERE account_id = $1 AND id = $2 AND sub_account_id = ANY ((SELECT tenancy.sub_account_ids())::uuid[])",
            madops_base::params![&account_id, &id],
        )
        .await?
        .map(|r| r.string("sub_account_id")),
    };
    let Some(from) = from else { return Err(not_found().into()) };
    let agent = load_agent(db, &Place::new(from.clone(), account_id.clone()), &id, &model_of(&ctx)?, false, false).await?;
    let to = copy_target(&ctx, CopyAsk { to: input.get("toSubAccountId").and_then(Value::as_str), from: Some(&from), path: "toSubAccountId", as_tool: None }).await?.unwrap_or_default();
    let Some(kind) = setup_kind("live-ai-agent") else {
        return Err(ToolError::new(ErrorCode::Internal, "Live AI agents cannot be copied on this server.").into());
    };
    let exported = kind.export(&caller_in(&ctx, &from, false), &agent.id).await.map_err(|e| Error::from(refusal_of(&e)))?;
    let mut definition = exported.definition.clone();
    definition.insert("publish".into(), Value::Bool(false));
    let name = input.get("name").and_then(Value::as_str).map_or_else(|| format!("{} (copy)", agent.name), str::to_owned);
    let made = kind.create(&caller_in(&ctx, &to, false), &name, &definition, &Placement::default()).await.map_err(|e| Error::from(refusal_of(&e)))?;
    let options = if Some(to.as_str()) == here.as_deref() { NestedCallOptions::default() } else { NestedCallOptions { sub_account_id: Some(to.clone()), ..NestedCallOptions::default() } };
    match ctx.tools().call_with("live-ai-agents.get", json!({ "id": made.id }), options).await? {
        CallResult::Ok { data, .. } => Ok(data),
        CallResult::Err(error) => Err(error.into()),
    }
}

pub struct ContactSwitchUndo;

#[async_trait::async_trait]
impl RecordUndoTarget for ContactSwitchUndo {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        let row = one(db, "SELECT version::text FROM ai_agent_contacts_off WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 FOR UPDATE", madops_base::params![&place.sub_account_id, &place.account_id, record_id]).await?;
        Ok(row.and_then(|r| r.str("version")).and_then(|v| v.parse().ok()))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let on = state.get("on").and_then(Value::as_bool).unwrap_or(true);
        let row = one(
            db,
            "UPDATE ai_agent_contacts_off SET off = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 RETURNING version::text",
            madops_base::params![&place.sub_account_id, &place.account_id, record_id, (!on).to_string()],
        )
        .await?;
        Ok(Restored { version: row.and_then(|r| r.str("version")).and_then(|v| v.parse().ok()).unwrap_or(1), ..Restored::default() })
    }
}

pub struct ThreadUndo;

#[async_trait::async_trait]
impl RecordUndoTarget for ThreadUndo {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        let row = one(db, "SELECT version::text FROM ai_agent_threads WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id = $3 FOR UPDATE", madops_base::params![&place.sub_account_id, &place.account_id, record_id]).await?;
        Ok(row.and_then(|r| r.str("version")).and_then(|v| v.parse().ok()))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let s = if state.is_null() { json!({ "state": "person", "agentId": null }) } else { state.clone() };
        let row = one(
            db,
            "UPDATE ai_agent_threads SET state = $4, agent_id = $5, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id = $3 RETURNING version::text",
            madops_base::params![&place.sub_account_id, &place.account_id, record_id, s.get("state").and_then(Value::as_str).unwrap_or("person"), s.get("agentId").and_then(Value::as_str).map(str::to_owned)],
        )
        .await?;
        Ok(Restored { version: row.and_then(|r| r.str("version")).and_then(|v| v.parse().ok()).unwrap_or(1), ..Restored::default() })
    }
}

pub fn agent_undo_targets() -> Vec<(String, Arc<dyn RecordUndoTarget>)> {
    vec![(AGENT_KIND.to_owned(), Arc::new(AgentUndo) as Arc<dyn RecordUndoTarget>), (CONTACT_SWITCH_KIND.to_owned(), Arc::new(ContactSwitchUndo)), (THREAD_KIND.to_owned(), Arc::new(ThreadUndo))]
}

fn instructions() -> Schema {
    z::object([("prompt", z::string().max(40000).nullable().optional()), ("flow", crate::schemas::flow().nullable().optional()), ("goals", crate::schemas::goals_2().optional())])
}

fn http_actions() -> Schema {
    z::array(crate::schemas::http_actions_item()).max(20)
}

fn text_actions() -> Schema {
    z::array(crate::schemas::text_actions_item()).max(10)
}

fn handoff() -> Schema {
    z::object([
        ("userId", z::uuid().nullable().optional()),
        ("agentIds", z::array(z::uuid()).max(20).optional()),
        ("ticket", z::object([("assigneeId", z::uuid().nullable())]).nullable().optional().optional()),
    ])
}

fn follow_ups() -> Schema {
    z::object([
        ("after", z::array(z::object([("amount", z::int().gt(0)), ("unit", z::enumeration(&["minutes", "hours", "days"]))])).min(1).max(10)),
        ("max", z::int().gte(1).lte(1000).optional()),
        ("purpose", z::union(vec![z::literal(json!("marketing")), z::string().regex(r#"^informational:[a-z0-9-]+$"#, None)]).optional()),
    ])
}

fn live_ai_agents_create_input() -> Schema {
    z::object([
        ("name", z::string().max(200)),
        ("greeting", z::string().max(4000).nullable().optional()),
        ("instructions", instructions().optional()),
        ("model", z::string().max(200).optional()),
        ("ownKeyId", z::uuid().nullable().optional()),
        ("knowledgeBaseIds", z::array(z::uuid()).max(20).optional()),
        ("tools", z::array(kit::tool_name(Some(z::string().max(200)))).max(40).optional()),
        ("calendarIds", z::array(z::uuid()).max(20).optional()),
        ("workflowIds", z::array(z::uuid()).max(20).optional()),
        ("httpActions", http_actions().optional()),
        ("textActions", text_actions().optional()),
        ("settableFields", z::array(z::string().max(200)).max(100).optional()),
        ("settableTags", z::array(z::string().max(200)).max(100).optional()),
        ("visibleFields", z::array(z::string().max(200)).max(100).optional()),
        ("choices", z::array(z::object([("name", z::string().min(1).max(200)), ("options", z::array(z::string().min(1).max(200)).max(20))])).max(20).optional()),
        ("handoff", handoff().optional()),
        ("workingHours", crate::schemas::working_hours().nullable().optional()),
        ("outsideHours", z::enumeration(&["reply", "silent"]).optional()),
        ("knowledgeOnly", z::boolean().optional()),
        ("mode", z::enumeration(&["auto", "suggest"]).optional()),
        ("followUps", follow_ups().nullable().optional()),
        ("needs", z::array(z::object([("kind", z::enumeration(&["calendar", "workflow", "knowledge-base", "user"])), ("name", z::string()), ("detail", z::string())])).max(40).optional()),
    ])
}

fn live_ai_agents_create_output() -> Schema {
    crate::schemas::live_ai_agents_create_output_shape()
}

fn live_ai_agents_create_tool() -> Tool {
    Tool {
        name: "live-ai-agents.create",
        title: "Create an AI agent",
        description: "Makes an AI agent as a draft that answers nobody: its name, instructions (a prompt, a flow, goals), model, knowledge bases, a short list of tools from what AI agents may ever use, what those tools reach (Calendars, workflows, fields and tags it may set, fields customers may hear about, HTTP actions with a fixed address, text actions: messages it texts the Contact it talks to), hand-off rules, working hours and follow-ups. Publish it, then put it on Channel accounts, for it to answer customers.",
        input: live_ai_agents_create_input(),
        output: live_ai_agents_create_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_agents"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "ai", action: RoleAction::Create },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![
            json!({ "name": "Front desk", "instructions": { "prompt": "Answer questions about cleaning visits and book them." }, "tools": ["conversations.send", "calendars.bookings.create"] }),
        ],
        includes: vec!["calendars.get", "workflows.get", "users.get", "custom-fields.list", "custom-objects.get"],
        handler: handler(live_ai_agents_create),
        ..Tool::default()
    }
}

fn live_ai_agents_update_input() -> Schema {
    z::object([
        ("id", z::uuid()),
        ("name", z::string().max(200).optional()),
        ("greeting", z::string().max(4000).nullable().optional()),
        ("instructions", instructions().optional()),
        ("model", z::string().max(200).optional()),
        ("ownKeyId", z::uuid().nullable().optional()),
        ("knowledgeBaseIds", z::array(z::uuid()).max(20).optional()),
        ("tools", z::array(kit::tool_name(Some(z::string().max(200)))).max(40).optional()),
        ("calendarIds", z::array(z::uuid()).max(20).optional()),
        ("workflowIds", z::array(z::uuid()).max(20).optional()),
        ("httpActions", http_actions().optional()),
        ("textActions", text_actions().optional()),
        ("settableFields", z::array(z::string().max(200)).max(100).optional()),
        ("settableTags", z::array(z::string().max(200)).max(100).optional()),
        ("visibleFields", z::array(z::string().max(200)).max(100).optional()),
        ("choices", z::array(z::object([("name", z::string().min(1).max(200)), ("options", z::array(z::string().min(1).max(200)).max(20))])).max(20).optional()),
        ("handoff", handoff().optional()),
        ("workingHours", crate::schemas::working_hours().nullable().optional()),
        ("outsideHours", z::enumeration(&["reply", "silent"]).optional()),
        ("knowledgeOnly", z::boolean().optional()),
        ("mode", z::enumeration(&["auto", "suggest"]).optional()),
        ("followUps", follow_ups().nullable().optional()),
    ])
}

fn live_ai_agents_update_output() -> Schema {
    crate::schemas::live_ai_agents_create_output_shape()
}

fn live_ai_agents_update_tool() -> Tool {
    Tool {
        name: "live-ai-agents.update",
        title: "Change an AI agent",
        description: "Changes an AI agent's draft: any part of its definition, or its name. The live version keeps answering, unchanged, until the draft is published. Tools AI agents may never have, models off the approved list and HTTP actions to anything but a public https address are refused.",
        input: live_ai_agents_update_input(),
        output: live_ai_agents_update_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_agents"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "ai", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "greeting": "Hi, this is the front desk. How can I help?" })],
        includes: vec!["calendars.get", "workflows.get", "users.get", "custom-fields.list", "custom-objects.get"],
        handler: handler(live_ai_agents_update),
        ..Tool::default()
    }
}

fn live_ai_agents_get_input() -> Schema {
    z::object([("id", z::uuid())])
}

fn live_ai_agents_get_output() -> Schema {
    crate::schemas::live_ai_agents_create_output_shape()
}

fn live_ai_agents_get_tool() -> Tool {
    Tool {
        name: "live-ai-agents.get",
        title: "Read an AI agent",
        description: "An AI agent with its draft definition, its live and newest versions, its Channel accounts and what a copy still needs chosen. One in the trash or in another Sub-account is not found.",
        input: live_ai_agents_get_input(),
        output: live_ai_agents_get_output(),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        handler: handler(live_ai_agents_get),
        ..Tool::default()
    }
}

fn live_ai_agents_list_input() -> Schema {
    z::object([
        ("cursor", z::string().max(100).optional()),
        ("limit", z::coerce_number().int().gte(1).lte(200).optional()),
        ("trash", z::union(vec![z::boolean(), z::enumeration(&["true", "false"]).transform(|v| Value::Bool(v == "true"))]).optional()),
    ])
}

fn live_ai_agents_list_output() -> Schema {
    z::object([("agents", z::array(crate::schemas::live_ai_agents_create_output_shape())), ("cursor", z::string().nullable())])
}

fn live_ai_agents_list_tool() -> Tool {
    Tool {
        name: "live-ai-agents.list",
        title: "List AI agents",
        description: "The Sub-account's AI agents, oldest first; with trash, the ones in the trash instead.",
        input: live_ai_agents_list_input(),
        output: live_ai_agents_list_output(),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({}), json!({ "trash": true })],
        handler: handler(live_ai_agents_list),
        ..Tool::default()
    }
}

fn live_ai_agents_options_input() -> Schema {
    z::object([])
}

fn live_ai_agents_options_output() -> Schema {
    z::object([("tools", z::array(z::string())), ("standardFields", z::array(z::string())), ("models", z::array(z::string()))])
}

fn live_ai_agents_options_tool() -> Tool {
    Tool {
        name: "live-ai-agents.options",
        title: "List what an AI agent may be given",
        description: "What an author can pick for an AI agent here: the tools AI agents may ever be given (anything else is refused), the Contact's standard fields it may set or tell customers about (beside the Sub-account's custom fields), and the models it may use: ours, and those an own key can serve.",
        input: live_ai_agents_options_input(),
        output: live_ai_agents_options_output(),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({})],
        handler: handler(live_ai_agents_options),
        ..Tool::default()
    }
}

fn live_ai_agents_publish_input() -> Schema {
    z::object([("id", z::uuid()), ("version", z::int().gte(1).optional())])
}

fn live_ai_agents_publish_output() -> Schema {
    z::object([("agent", crate::schemas::live_ai_agents_create_output_shape()), ("version", z::int())])
}

fn live_ai_agents_publish_tool() -> Tool {
    Tool {
        name: "live-ai-agents.publish",
        title: "Publish an AI agent",
        description: "Publishes the draft as the next version, which cannot change, and makes it the one that answers customers from their next message or call; a call in progress finishes on its version. With `version`, publishes that older version again to roll back. Refused, naming the problem, when a flow step leads to a step that does not exist, a knowledge base it uses was deleted, or a copy still needs a choice.",
        input: live_ai_agents_publish_input(),
        output: live_ai_agents_publish_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_agents", "ai_agent_versions"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "ai", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" }), json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "version": 1 })],
        handler: handler(live_ai_agents_publish),
        ..Tool::default()
    }
}

fn live_ai_agents_unpublish_input() -> Schema {
    z::object([("id", z::uuid())])
}

fn live_ai_agents_unpublish_output() -> Schema {
    crate::schemas::live_ai_agents_create_output_shape()
}

fn live_ai_agents_unpublish_tool() -> Tool {
    Tool {
        name: "live-ai-agents.unpublish",
        title: "Unpublish an AI agent",
        description: "Stops an AI agent at once: no version answers, and new messages on its Channel accounts wait for a person. Its versions stay, to publish again.",
        input: live_ai_agents_unpublish_input(),
        output: live_ai_agents_unpublish_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_agents"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "ai", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        handler: handler(live_ai_agents_unpublish),
        ..Tool::default()
    }
}

fn live_ai_agents_versions_list_input() -> Schema {
    z::object([("id", z::uuid()), ("compare", json_param(z::object([("from", z::coerce_number().int()), ("to", z::coerce_number().int())])).optional())])
}

fn live_ai_agents_versions_list_output() -> Schema {
    z::object([
        (
            "versions",
            z::array(z::object([
                ("version", z::int()),
                ("publishedAt", z::bounded_instant()),
                ("publishedBy", z::object([("kind", z::string()), ("id", z::string())])),
                ("definition", z::record(z::string(), z::unknown())),
            ])),
        ),
        ("changes", z::array(z::object([("path", z::string()), ("before", z::unknown()), ("after", z::unknown())]))),
    ])
}

fn live_ai_agents_versions_list_tool() -> Tool {
    Tool {
        name: "live-ai-agents.versions.list",
        title: "List an AI agent's versions",
        description: "An AI agent's published versions, newest first, each with who published it and its definition; with `compare`, what changed between two of them, part by part.",
        input: live_ai_agents_versions_list_input(),
        output: live_ai_agents_versions_list_output(),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" }), json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "compare": { "from": 1, "to": 2 } })],
        handler: handler(live_ai_agents_versions_list),
        ..Tool::default()
    }
}

fn live_ai_agents_delete_input() -> Schema {
    z::object([("id", z::uuid())])
}

fn live_ai_agents_delete_output() -> Schema {
    crate::schemas::live_ai_agents_create_output_shape()
}

fn live_ai_agents_delete_tool() -> Tool {
    Tool {
        name: "live-ai-agents.delete",
        title: "Delete an AI agent",
        description: "Moves an AI agent to the trash for 30 days with its versions and log. It stops answering at once and leaves its Channel accounts; restore brings it back unpublished.",
        input: live_ai_agents_delete_input(),
        output: live_ai_agents_delete_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_agents"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "ai", action: RoleAction::Delete },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        handler: handler(live_ai_agents_delete),
        ..Tool::default()
    }
}

fn live_ai_agents_restore_input() -> Schema {
    z::object([("id", z::uuid())])
}

fn live_ai_agents_restore_output() -> Schema {
    crate::schemas::live_ai_agents_create_output_shape()
}

fn live_ai_agents_restore_tool() -> Tool {
    Tool {
        name: "live-ai-agents.restore",
        title: "Restore an AI agent",
        description: "Brings an AI agent back from the trash, unpublished, with its versions and log. Put it on Channel accounts again once it is published.",
        input: live_ai_agents_restore_input(),
        output: live_ai_agents_restore_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_agents"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "ai", action: RoleAction::Delete },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        handler: handler(live_ai_agents_restore),
        ..Tool::default()
    }
}

fn live_ai_agents_channels_set_input() -> Schema {
    z::object([("id", z::uuid()), ("channelAccountIds", z::array(z::uuid()).max(50))])
}

fn live_ai_agents_channels_set_output() -> Schema {
    crate::schemas::live_ai_agents_create_output_shape()
}

fn live_ai_agents_channels_set_tool() -> Tool {
    Tool {
        name: "live-ai-agents.channels.set",
        title: "Put an AI agent on Channel accounts",
        description: "Sets the Channel accounts an AI agent answers (numbers, inboxes, pages and live chat), replacing the list. One agent answers a Channel account at a time: one another agent answers is refused, naming that agent. It answers only once published.",
        input: live_ai_agents_channels_set_input(),
        output: live_ai_agents_channels_set_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_agents"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "ai", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "channelAccountIds": ["0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b"] })],
        includes: vec!["channel-accounts.get"],
        handler: handler(live_ai_agents_channels_set),
        ..Tool::default()
    }
}

fn live_ai_agents_contact_switch_set_input() -> Schema {
    z::object([("contactId", z::uuid()), ("on", z::boolean())])
}

fn live_ai_agents_contact_switch_set_output() -> Schema {
    z::object([("contactId", z::uuid()), ("on", z::boolean())])
}

fn live_ai_agents_contact_switch_set_tool() -> Tool {
    Tool {
        name: "live-ai-agents.contact-switch.set",
        title: "Switch AI replies off for a Contact",
        description: "Switches AI replies off (or back on) for one Contact, for every AI agent: their messages wait for a person. Other Contacts' messages are answered as before.",
        input: live_ai_agents_contact_switch_set_input(),
        output: live_ai_agents_contact_switch_set_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_agent_contacts_off"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "conversations", action: RoleAction::Edit },
        principals: vec![PrincipalKind::Workflow, PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Contact's own setting, not setup.") },
        examples: vec![json!({ "contactId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "on": false })],
        includes: vec!["contacts.get"],
        handler: handler(live_ai_agents_contact_switch_set),
        ..Tool::default()
    }
}

fn conversations_handback_input() -> Schema {
    z::object([("id", z::uuid())])
}

fn conversations_handback_output() -> Schema {
    z::object([("conversationId", z::uuid()), ("agentId", z::uuid().nullable())])
}

fn conversations_handback_tool() -> Tool {
    Tool {
        name: "conversations.handback",
        title: "Hand a conversation back to its AI agent",
        description: "Hands a conversation a person took over (by replying, or by a hand-off) back to the AI agent that answers its Channel account, which answers the Contact's next message; with no agent on it yet, the agent put on it later does.",
        input: conversations_handback_input(),
        output: conversations_handback_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_agent_threads"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "conversations", action: RoleAction::Edit },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A conversation, not setup.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        includes: vec!["conversations.get"],
        handler: handler(conversations_handback),
        ..Tool::default()
    }
}

fn live_ai_agents_share_input() -> Schema {
    z::object([("id", z::uuid()), ("fromSubAccountId", z::uuid()), ("subAccountIds", z::array(z::uuid()).min(1).max(500))])
}

fn live_ai_agents_share_output() -> Schema {
    z::object([("sharedItemId", z::uuid()), ("copies", z::array(z::object([("subAccountId", z::uuid()), ("agentId", z::uuid())])))])
}

fn live_ai_agents_share_tool() -> Tool {
    Tool {
        name: "live-ai-agents.share",
        title: "Share an AI agent with Sub-accounts",
        description: "At Account scope: makes a Shared item of a Sub-account's AI agent and links it to chosen Sub-accounts in your reach. Each gets its own copy with the agent's instructions, flow, tools and knowledge bases, never its Channel accounts, keys or log, and follows the item's updates in every part it has not changed itself.",
        input: live_ai_agents_share_input(),
        output: live_ai_agents_share_output(),
        scope: ToolScope::Account,
        tables: vec!["shared_items", "shared_item_copies"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "shared-items", action: RoleAction::Create },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("It makes a Shared item; the item itself is linked.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "fromSubAccountId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "subAccountIds": ["0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b"] })],
        calls: Some(Calls::Any),
        handler: handler(live_ai_agents_share),
        ..Tool::default()
    }
}

fn live_ai_agents_copy_input() -> Schema {
    z::object([("id", z::uuid()), ("toSubAccountId", z::uuid().optional()), ("name", z::string().trim().min(1).max(200).optional())])
}

fn live_ai_agents_copy_output() -> Schema {
    crate::schemas::live_ai_agents_create_output_shape()
}

fn live_ai_agents_copy_tool() -> Tool {
    Tool {
        name: "live-ai-agents.copy",
        title: "Copy an AI agent",
        description: "Makes a one-off copy of an AI agent, with its instructions, tools and knowledge bases, as a draft; it does not follow the original. In its own Sub-account, or, at Account scope (without a Sub-account), in another Sub-account you reach (toSubAccountId).",
        input: live_ai_agents_copy_input(),
        output: live_ai_agents_copy_output(),
        scope: ToolScope::Either,
        tables: vec!["ai_agents"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "ai", action: RoleAction::Create },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A one-off copy.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "name": "Front desk (copy)" })],
        calls: Some(Calls::Any),
        handler: handler(live_ai_agents_copy),
        ..Tool::default()
    }
}

pub fn agent_tools() -> Vec<Tool> {
    vec![
        live_ai_agents_create_tool(),
        live_ai_agents_update_tool(),
        live_ai_agents_get_tool(),
        live_ai_agents_list_tool(),
        live_ai_agents_options_tool(),
        live_ai_agents_publish_tool(),
        live_ai_agents_unpublish_tool(),
        live_ai_agents_versions_list_tool(),
        live_ai_agents_delete_tool(),
        live_ai_agents_restore_tool(),
        live_ai_agents_channels_set_tool(),
        live_ai_agents_contact_switch_set_tool(),
        conversations_handback_tool(),
        live_ai_agents_share_tool(),
        live_ai_agents_copy_tool(),
    ]
}
