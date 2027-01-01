// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::kit;
use madops_base::record::json_param;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Calls, CopyRule, Permission, RoleAction, Tool, ToolScope, UndoRule, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};
use std::sync::Arc;
use madops_base::context::{BusinessEventInput, CallResult, NestedCallOptions, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{ErrorCode, ToolError};
use madops_base::ids::new_id;
use madops_base::js::{date_parse, js_keys};
use madops_base::json::stringify;
use madops_base::record::{Place, RecordUndoTarget, Restored, changed, db_of, hidden_calendars_in, invalid, not_found, one, place_of, read_phones, refuse_new_hidden_calendars, require_right, rows};
use madops_base::seams::copying::{CopyAsk, Placement, SetupError, caller_here, caller_in, copy_target, refusal_of, setup_kind};
use crate::agents::answers::{Left, accounts_of, agent_of, answers_since, last_inbound, last_person_at, leave, person_since, settle_left, unanswered_in};
use crate::agents::definition::{AFTER_CALL_FIELDS, COMES_WITH, usual_after_call, LIVE_AGENT_TOOLS, ON_OPPORTUNITY, OPPORTUNITY, OPPORTUNITY_FIELDS, Problem, SETTABLE_OPPORTUNITY_FIELDS, STANDARD_FIELDS, apply_change, compare, empty_definition, flow_problems, is_record_field, missing_instructions, own_problems, record_field, refuse, stored_definition};
use crate::agents::prompt::agent_workflows;
use crate::agents::runtime::{ENTRIES_READ, SWITCHED_ON, queue_work, thread_of};
use crate::agents::store::{AGENT_KIND, Agent, AgentUndo, agent_out, answering, ids_of, load_agent, save_agent, version_of};
use crate::gateway::own_key_of;
use crate::models::{LEVELS, ListedModel, TEXT_LEVELS, our_text_models};
use crate::shapes::js_trim;
use crate::tools::conversation::entries_of;
use crate::voice::parts::brain_named;

const NOT_FOUND_HERE: &str = "Not found in this Sub-account.";
pub const CONTACT_SWITCH_KIND: &str = "ai-contact-switch";
pub const THREAD_KIND: &str = "ai-agent-thread";

fn model_of(ctx: &Ctx) -> Result<String, Error> {
    Ok(crate::state::ai_of(ctx)?.gateway.model("text"))
}

async fn model_choices(ctx: &Ctx, saved: Option<&str>) -> Result<(String, Vec<ListedModel>), Error> {
    let gateway = &crate::state::ai_of(ctx)?.gateway;
    let place = place_of(&ctx.tenant)?;
    let own = own_key_of(db_of(ctx)?, &place).await?;
    let recommended = gateway.text_model(ctx, own.as_ref(), None).await?;
    let mut listed = match &own {
        Some(own) => own.text_models(),
        None => our_text_models(ctx, &recommended).await?,
    };
    if let Some(id) = saved.filter(|id| !listed.iter().any(|m| m.id == *id)) {
        if gateway.text_model(ctx, own.as_ref(), Some(id)).await? == id {
            listed.push(own.as_ref().and_then(|own| own.model(id)).unwrap_or_else(|| brain_named(id)));
        }
    }
    listed.sort_by_key(|m| m.id != recommended);
    Ok((recommended, listed))
}

async fn approved(ctx: &Ctx, saved: Option<&Value>) -> Result<Vec<String>, Error> {
    let mut ids: Vec<String> = model_choices(ctx, None).await?.1.into_iter().map(|m| m.id).collect();
    for kept in [Some(model_of(ctx)?), saved.and_then(|def| def["model"].as_str()).map(str::to_owned)].into_iter().flatten() {
        if !ids.contains(&kept) {
            ids.push(kept);
        }
    }
    Ok(ids)
}

async fn existing(ctx: &Ctx, tool: &str, ids: &[String]) -> Result<Vec<String>, Error> {
    let hidden = hidden_from(ctx, tool, ids).await?;
    let mut out = Vec::new();
    for id in ids {
        if hidden.contains_key(id) || ctx.tools().call(tool, json!({ "id": id })).await?.ok() {
            out.push(id.clone());
        }
    }
    Ok(out)
}

async fn hidden_from(ctx: &Ctx, tool: &str, ids: &[String]) -> Result<HashMap<String, String>, Error> {
    if tool == "calendars.get" { hidden_calendars_in(ctx, &place_of(&ctx.tenant)?, &ids.join(" ")).await } else { Ok(HashMap::new()) }
}

async fn without_gone(ctx: &Ctx, tool: &str, ids: Vec<String>, before: &[String]) -> Result<Vec<String>, Error> {
    let hidden = hidden_from(ctx, tool, &ids).await?;
    let mut out = Vec::new();
    for id in ids {
        let gone = before.contains(&id) && !hidden.contains_key(&id) && matches!(ctx.tools().call(tool, json!({ "id": id })).await?, CallResult::Err(error) if error.code == ErrorCode::NotFound);
        if !gone {
            out.push(id);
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

const VISIBLE: &str = "What it may tell a proven customer: fields of their Contact by key, of a custom object linked to them as <object>.<field>, and of the open and won Opportunities they are on (for them, or with them added) as opportunity.<field>, a custom field's key or name, stageId, value or expectedCloseDate.";

async fn object_field_keys(ctx: &Ctx, key: &str) -> Result<Option<Vec<String>>, Error> {
    if key == OPPORTUNITY {
        return field_keys(ctx, OPPORTUNITY, &OPPORTUNITY_FIELDS).await;
    }
    match ctx.tools().call("custom-objects.get", json!({ "key": key })).await? {
        CallResult::Ok { data, .. } => Ok(Some(data["fields"].as_array().into_iter().flatten().map(|f| f["key"].as_str().unwrap_or_default().to_owned()).collect())),
        CallResult::Err(_) => Ok(None),
    }
}

async fn field_keys(ctx: &Ctx, kind: &str, standard: &[&str]) -> Result<Option<Vec<String>>, Error> {
    match ctx.tools().call("custom-fields.list", json!({ "kind": kind })).await? {
        CallResult::Ok { data, .. } => {
            let mut keys: Vec<String> = standard.iter().map(|s| (*s).to_owned()).collect();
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
    if has("afterCall") {
        let fields = def["afterCall"]["fields"].as_array().cloned().unwrap_or_default();
        let known = field_keys(ctx, "contact", &AFTER_CALL_FIELDS).await?;
        for (n, field) in fields.iter().enumerate() {
            let key = field["key"].as_str().unwrap_or_default();
            if known.as_ref().is_some_and(|keys| !keys.iter().any(|k| k == key)) {
                problems.push(Problem::new(format!("afterCall.fields.{n}.key"), format!("{key} is not a field an AI agent can save after a call.")));
            } else if fields[..n].iter().any(|f| f["key"] == key) {
                problems.push(Problem::new(format!("afterCall.fields.{n}.key"), format!("{key} is listed twice.")));
            }
        }
        if let Some(id) = def["afterCall"]["workflowId"].as_str()
            && existing(ctx, "workflows.get", &[id.to_owned()]).await?.is_empty()
        {
            problems.push(Problem::new("afterCall.workflowId", NOT_FOUND_HERE));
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
    if has("transfer")
        && let Some(user) = def["transfer"]["userId"].as_str()
        && existing(ctx, "users.get", &[user.to_owned()]).await?.is_empty()
    {
        problems.push(Problem::new("transfer.userId", NOT_FOUND_HERE));
    }
    if has("settableFields") || has("visibleFields") {
        let settable = ids_of(&def["settableFields"]);
        let visible = ids_of(&def["visibleFields"]);
        if settable.iter().any(|key| key.starts_with(ON_OPPORTUNITY)) && let Some(keys) = field_keys(ctx, OPPORTUNITY, &SETTABLE_OPPORTUNITY_FIELDS).await? {
            for (n, key) in settable.iter().enumerate().filter_map(|(n, key)| Some((n, key.strip_prefix(ON_OPPORTUNITY)?))) {
                if !keys.iter().any(|k| k == key) {
                    problems.push(Problem::new(format!("settableFields.{n}"), format!("{key} is not a field an AI agent may fill in on an Opportunity.")));
                }
            }
        }
        if let Some(keys) = field_keys(ctx, "contact", &STANDARD_FIELDS).await? {
            for (n, key) in settable.iter().enumerate() {
                if !key.starts_with(ON_OPPORTUNITY) && !keys.contains(key) {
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

fn still_needed(needs: &Value, before: &Value, now: &Value, left_out: &[String]) -> Value {
    let mut open = needs.as_array().cloned().unwrap_or_default();
    open.retain(|need| {
        let place = need["name"].as_str().unwrap_or_default();
        let at = format!("/{}", place.replace('.', "/"));
        let (was, is) = (before.pointer(&at), now.pointer(&at));
        let empty = is.is_none_or(|v| v.is_null() || v.as_array().is_some_and(Vec::is_empty));
        (empty || is == was) && !left_out.iter().any(|name| name == place)
    });
    json!(open)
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

async fn live_ai_agents_create(mut input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    read_phones(db, &place, &mut input, "transfer.number").await?;
    let name = js_trim(input["name"].as_str().unwrap_or_default()).to_owned();
    if name.is_empty() {
        return Err(refuse(&[Problem::new("name", "A name is needed for the agent.")]));
    }
    let mut problems = Vec::new();
    let mut def = apply_change(&empty_definition(&model_of(&ctx)?), &input, &mut problems);
    if input.get("afterCall").is_none() {
        def["afterCall"] = usual_after_call();
    }
    refuse_new_hidden_calendars(&ctx, &place, &Value::Null, &def["calendarIds"]).await?;
    problems.extend(own_problems(&def, &approved(&ctx, None).await?));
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

async fn live_ai_agents_update(mut input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    read_phones(db, &place, &mut input, "transfer.number").await?;
    let before = load_agent(db, &place, input["id"].as_str().unwrap_or_default(), &model_of(&ctx)?, true, false).await?;
    let name = match input.get("name").and_then(Value::as_str) {
        None => before.name.clone(),
        Some(n) => js_trim(n).to_owned(),
    };
    if name.is_empty() {
        return Err(refuse(&[Problem::new("name", "A name is needed for the agent.")]));
    }
    let mut problems = Vec::new();
    let mut def = apply_change(&before.draft, &input, &mut problems);
    for (key, tool) in [("calendarIds", "calendars.get"), ("workflowIds", "workflows.get")] {
        if input.get(key).is_some() {
            def[key] = json!(without_gone(&ctx, tool, ids_of(&def[key]), &ids_of(&before.draft[key])).await?);
        }
    }
    refuse_new_hidden_calendars(&ctx, &place, &before.draft["calendarIds"], &def["calendarIds"]).await?;
    problems.extend(own_problems(&def, &approved(&ctx, Some(&before.draft)).await?));
    problems.extend(check_references(&ctx, db, &place, &def, &parts_of(&input), Some(&before.id)).await?);
    if !problems.is_empty() {
        return Err(refuse(&problems));
    }
    let needs = input.get("needs").cloned().unwrap_or_else(|| still_needed(&before.needs, &before.draft, &def, &ids_of(&input["leaveOut"])));
    let unchanged = name == before.name && stringify(&def) == stringify(&before.draft) && needs == before.needs;
    if unchanged {
        return Ok(kept(&ctx, agent_out(db, &place, &before).await?));
    }
    let next = Agent { name, draft: def, needs, ..before.clone() };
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
        "SELECT id FROM ai_agents WHERE sub_account_id = $1 AND account_id = $2 AND (deleted_at IS NOT NULL) = $3 AND ($6::text IS NULL OR strpos(lower(name), lower($6)) > 0) ORDER BY created_at, id LIMIT $4 OFFSET $5",
        madops_base::params![&place.sub_account_id, &place.account_id, trash.to_string(), (limit + 1).to_string(), offset.to_string(), input["query"].as_str()],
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

async fn live_ai_agents_options(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let saved = match input["id"].as_str() {
        Some(id) => load_agent(db_of(&ctx)?, &place_of(&ctx.tenant)?, id, &model_of(&ctx)?, false, true).await?.draft["model"].as_str().map(str::to_owned),
        None => None,
    };
    let (recommended, listed) = model_choices(&ctx, saved.as_deref()).await?;
    let choices: Vec<Value> = listed
        .iter()
        .map(|m| {
            let mut choice = m.to_value();
            choice["recommended"] = json!(m.id == recommended);
            choice
        })
        .collect();
    let comes_with: Vec<Value> = COMES_WITH.iter().filter(|(tool, _)| LIVE_AGENT_TOOLS.contains(tool)).map(|(tool, with)| json!({ "tool": tool, "with": with })).collect();
    Ok(json!({ "tools": LIVE_AGENT_TOOLS, "standardFields": STANDARD_FIELDS, "opportunityFields": OPPORTUNITY_FIELDS, "settableOpportunityFields": SETTABLE_OPPORTUNITY_FIELDS, "models": listed.iter().map(|m| &m.id).collect::<Vec<_>>(), "modelChoices": choices, "comesWith": comes_with }))
}

async fn live_ai_agents_publish(input: Value, ctx: Ctx) -> Result<Value, Error> {
    if ctx.via.is_empty() {
        if let Some(why) = crate::state::ai_of(&ctx)?.gateway.switched_off(&ctx, "live-agents").await? {
            return Err(ToolError::forbidden(why).into());
        }
    }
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
        let twice = same_tool_names(&ctx, &old).await?;
        if !twice.is_empty() {
            return Err(refuse(&twice));
        }
        if before.live_version == Some(wanted) && before.status == "live" {
            return Ok(kept(&ctx, json!({ "agent": agent_out(db, &place, &before).await?, "version": wanted })));
        }
        let next = Agent { status: "live".into(), live_version: Some(wanted), ..before.clone() };
        let agent = save_agent(&ctx, db, &place, Some(&before), &next).await?;
        return Ok(json!({ "agent": agent_out(db, &place, &agent).await?, "version": wanted }));
    }
    let mut problems = missing_instructions(&before.draft);
    problems.extend(flow_problems(&before.draft));
    problems.extend(deleted_bases(db, &place, &before.draft).await?);
    problems.extend(same_tool_names(&ctx, &before.draft).await?);
    for n in before.needs.as_array().into_iter().flatten() {
        problems.push(Problem::new("needs", format!("This copy still needs a choice: {}", n["detail"].as_str().unwrap_or_default())));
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
        madops_base::params![&place.sub_account_id, &place.account_id, &before.id, version.to_string(), stringify(&stored_definition(&before.draft)), ctx.now().to_string(), principal.kind.as_str(), &principal.id],
    )
    .await?;
    let next = Agent { status: "live".into(), live_version: Some(version), latest_version: Some(version), ..before.clone() };
    let agent = save_agent(&ctx, db, &place, Some(&before), &next).await?;
    Ok(json!({ "agent": agent_out(db, &place, &agent).await?, "version": version }))
}

async fn same_tool_names(ctx: &Ctx, def: &Value) -> Result<Vec<Problem>, Error> {
    let own_tools = agent_workflows(ctx, def).await?.own_tools;
    let name = |tool: &Value| tool["name"].as_str().unwrap_or_default().trim().to_lowercase();
    let twice = own_tools.iter().enumerate().filter(|(n, tool)| own_tools[..*n].iter().any(|before| name(before) == name(tool)));
    Ok(twice.map(|(_, tool)| Problem::new("workflowIds", format!("Two tools of this agent are called \"{}\". Rename one.", tool["name"].as_str().unwrap_or_default()))).collect())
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
    if before.live_version.is_some() {
        require_right(&ctx, &place, "ai", RoleAction::ManageSettings, "deleting a live agent").await?;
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
    let out = json!({ "contactId": contact_id, "on": on });
    Ok(if switch_contact(&ctx, db, &place, &contact_id, on).await? { out } else { kept(&ctx, out) })
}

pub async fn follow_contact_merge(ctx: &Ctx, place: &Place, merged_id: &str, kept_id: &str) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let off = one(
        db,
        "SELECT 1 FROM ai_agent_contacts_off WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND off FOR UPDATE",
        madops_base::params![&place.sub_account_id, &place.account_id, merged_id],
    )
    .await?;
    if off.is_some() {
        switch_contact(ctx, db, place, kept_id, false).await?;
    }
    Ok(())
}

async fn switch_contact(ctx: &Ctx, db: &Db, place: &Place, contact_id: &str, on: bool) -> Result<bool, Error> {
    let row = one(
        db,
        "SELECT off, version::text FROM ai_agent_contacts_off WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 FOR UPDATE",
        madops_base::params![&place.sub_account_id, &place.account_id, contact_id],
    )
    .await?;
    let was_on = row.as_ref().is_none_or(|r| r.bool("off") != Some(true));
    if was_on == on {
        return Ok(false);
    }
    let row_version = row.as_ref().and_then(|r| r.str("version")).and_then(|v| v.parse::<i64>().ok());
    let version = row_version.unwrap_or(0) + 1;
    db.query(
        "INSERT INTO ai_agent_contacts_off (sub_account_id, account_id, contact_id, off, version) VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (sub_account_id, account_id, contact_id) DO UPDATE SET off = EXCLUDED.off, version = EXCLUDED.version",
        madops_base::params![&place.sub_account_id, &place.account_id, contact_id, (!on).to_string(), version.to_string()],
    )
    .await?;
    let before = json!({ "on": was_on });
    changed(ctx, CONTACT_SWITCH_KIND, contact_id, row_version.map(|v| (&before, v)), (&json!({ "on": on }), version));
    if on {
        ctx.activity.event(BusinessEventInput::new(SWITCHED_ON, serde_json::Map::from_iter([("contactId".to_owned(), json!(contact_id))])));
    }
    Ok(true)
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
    let agent_id = agent_of(db, &place, &accounts_of(&ctx, &conversation).await?, None).await?.map(|a| a.id);
    let row = one(
        db,
        "SELECT state, agent_id, handed_to, version::text FROM ai_agent_threads WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id = $3 FOR UPDATE",
        madops_base::params![&place.sub_account_id, &place.account_id, &conversation_id],
    )
    .await?;
    let entries = entries_of(&ctx, &conversation_id, ENTRIES_READ).await?;
    let replied = agent_id.is_some() && person_since(last_person_at(&entries), thread_of(db, &place, &conversation_id).await?.as_ref());
    let contact_id = conversation["contactId"].as_str().unwrap_or_default();
    let switched = !contact_id.is_empty() && switch_contact(&ctx, db, &place, contact_id, true).await?;
    let settled = !switched && !replied && row.as_ref().is_none_or(|r| r.string("state") == "agent" && r.str("handed_to").is_none() && (r.str("agent_id") == agent_id || agent_id.is_none()));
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
            contact_id,
            channel.clone(),
            agent_id.clone(),
            ctx.now().to_string(),
            version.to_string()
        ],
    )
    .await?;
    crate::agents::answers::end_waits(db, &place, &conversation_id, ctx.now()).await?;
    let before = row.as_ref().map(|r| json!({ "state": r.string("state"), "agentId": r.str("agent_id") }));
    changed(&ctx, THREAD_KIND, &conversation_id, before.as_ref().zip(row_version), (&json!({ "state": "agent", "agentId": agent_id }), version));
    let last = last_inbound(&entries).filter(|_| agent_id.is_some());
    let text = |key: &str| last.and_then(|m| m[key].as_str()).unwrap_or_default();
    let recent = last.is_some() && date_parse(text("at")).unwrap_or(0) > answers_since(&ctx, text("channel")).await?;
    if last.is_some() && !recent && unanswered_in(&entries).is_some() {
        leave(db, &place, ctx.now(), Left { conversation_id: &conversation_id, contact_id, message_id: text("id"), at: text("at"), channel: text("channel") }).await?;
    }
    if recent {
        settle_left(db, &place, &conversation_id).await?;
        queue_work(db, &place, &new_id(), "reply", &conversation_id, contact_id, None, ctx.now()).await?;
    }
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
    let source = caller_in(&ctx, &from, false);
    let exported = kind.export(&source, &agent.id).await.map_err(|e| Error::from(refusal_of(&e)))?;
    let mut definition = kind.taken(&source, exported).await.map_err(|e| Error::from(refusal_of(&e)))?.definition;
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
    z::object([("prompt", z::string().max(40000).nullable().optional().describe("For an agent on calls, write in this order: who it is (name, role, manner, languages); the conversation as numbered steps, saying which happen once and what the caller may come back to; what it must not do. Give each look-up or booking its own sentence, after what to ask first. One question at a time, one to three short sentences a turn. Before booking, read back the day, time and details and wait for a yes; a correction needs a new read-back. Say it is booked only once the tool says so. Put an exception in the same sentence as its rule, and leave no two rules that contradict.")), ("flow", crate::schemas::flow().nullable().optional()), ("goals", crate::schemas::goals_2().optional())])
}

fn text_actions() -> Schema {
    z::array(crate::schemas::text_actions_item()).max(10)
}

fn handoff() -> Schema {
    z::object([
        ("on", z::boolean().optional().describe("Whether the agent may hand over to a person. Off, unless this is true or the agent has someone to hand over to, a Ticket to open or a hand-off step in its flow.")),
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
    let copying_tools = [&kit::PLACING_TOOLS[..], &["snapshots.apply", "snapshots.update-applied", "snapshots.jobs.step", "live-ai-agents.copy"]].concat();
    z::object([
        ("name", z::string().max(200)),
        ("greeting", z::string().max(4000).nullable().optional()),
        ("instructions", instructions().optional()),
        ("model", z::string().max(200).optional()),
        ("thinking", z::enumeration(&TEXT_LEVELS).nullable().optional()),
        ("ownKeyId", z::uuid().nullable().optional()),
        ("knowledgeBaseIds", z::array(z::uuid()).max(20).optional()),
        (
            "tools",
            z::array(kit::tool_name(Some(z::string().max(200)))).max(40).optional().describe("What it may do beside answering (live-ai-agents.options lists them all). It can do nothing it has no tool for, whatever its instructions say: it books with calendars.bookings.create, which also lets it read and move the customer's appointments, see the class visits they have left and use a class's waiting list; and it keeps what a customer tells it about themselves, such as a name, phone or email, only with contacts.update."),
        ),
        ("calendarIds", z::array(z::uuid()).max(100).optional().describe("The Calendars it books in. It books in no other.")),
        ("workflowIds", z::array(z::uuid()).max(20).optional().describe("The workflows workflows.enrol may start for the customer, and those the agent uses as tools while it talks (their trigger is agent-tool.used).")),
        ("textActions", text_actions().optional()),
        ("settableFields", z::array(z::string().max(200)).max(100).optional().describe("The Contact's fields contacts.update may fill in, such as firstName, lastName, email, phone or a custom field's key, and the customer's Opportunity's that opportunities.customer.update may, as opportunity.value, opportunity.expectedCloseDate or opportunity.<a custom field's key>. It saves no other.")),
        ("settableTags", z::array(z::string().max(200)).max(100).optional().describe("The tags records.tags.add and records.tags.remove may use.")),
        ("visibleFields", z::array(z::string().max(200)).max(100).optional().describe(VISIBLE)),
        ("choices", z::array(z::object([("name", z::string().min(1).max(200)), ("options", z::array(z::string().min(1).max(200)).max(20))])).max(20).optional()),
        ("handoff", handoff().optional()),
        ("workingHours", crate::schemas::working_hours(madops_base::shared::wall_clock::time_zone()).nullable().optional()),
        ("outsideHours", z::enumeration(&["reply", "silent"]).optional()),
        ("knowledgeOnly", z::boolean().optional()),
        ("backAfterMinutes", crate::schemas::back_after().optional()),
        ("afterCall", crate::schemas::after_call().nullable().optional()),
        ("transfer", crate::schemas::transfer().nullable().optional()),
        ("mode", z::enumeration(&["auto", "suggest"]).optional()),
        ("followUps", follow_ups().nullable().optional()),
        ("needs", z::internal_field(z::array(z::object([("kind", z::enumeration(&["calendar", "workflow", "knowledge-base", "user"])), ("name", z::string()), ("detail", z::string())])).max(40), &copying_tools).optional()),
    ])
}

fn live_ai_agents_create_output() -> Schema {
    crate::schemas::live_ai_agents_create_output_shape()
}

fn live_ai_agents_create_tool() -> Tool {
    Tool {
        name: "live-ai-agents.create",
        title: "Create an AI agent",
        description: "Makes an AI agent as a draft that answers nobody: its name, instructions (a prompt, a flow, goals), model, knowledge bases, a short list of tools from what AI agents may ever use, what those tools reach (Calendars, workflows, among them the business's own tools for AI agents, fields and tags it may set, fields customers may hear about, text actions: messages it texts the Contact it talks to), hand-off rules, working hours and follow-ups. Publish it, then put it on Channel accounts for it to answer messages, or have a number send it calls (phone-numbers.update).",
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
            json!({ "name": "Front desk", "instructions": { "prompt": "Answer questions about cleaning visits and take down who asked." }, "tools": ["conversations.send", "contacts.update"], "settableFields": ["firstName", "email"] }),
        ],
        includes: vec!["calendars.get", "workflows.get", "users.get", "custom-fields.list", "custom-objects.get"],
        handler: handler(live_ai_agents_create),
        ..Tool::default()
    }
}

fn live_ai_agents_update_input() -> Schema {
    live_ai_agents_create_input().omit(&["name"]).extend([
        ("id", z::uuid()),
        ("name", z::string().max(200).optional()),
        ("leaveOut", z::array(z::string()).max(40).optional().describe("Names of the needs a copy goes without, such as calendarIds.")),
    ])
}

fn live_ai_agents_update_output() -> Schema {
    crate::schemas::live_ai_agents_create_output_shape()
}

fn live_ai_agents_update_tool() -> Tool {
    Tool {
        name: "live-ai-agents.update",
        title: "Change an AI agent",
        description: "Changes an AI agent's draft: any part of its definition, or its name. The live version keeps answering, unchanged, until the draft is published. Tools AI agents may never have and models off the approved list are refused.",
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
        description: "An AI agent with its draft definition, its live and newest versions, whether the draft differs from the live version (draftChanged; from the newest while none is live), its Channel accounts and what a copy still needs chosen. One in the trash or in another Sub-account is not found.",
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
        ("query", z::string().trim().max(200).optional()),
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
        description: "The Sub-account's AI agents, oldest first; query finds words in the name; with trash, the ones in the trash instead.",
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
    z::object([("id", z::uuid().optional())])
}

fn live_ai_agents_options_output() -> Schema {
    z::object([("tools", z::array(z::string())), ("standardFields", z::array(z::string())), ("opportunityFields", z::array(z::string())), ("settableOpportunityFields", z::array(z::string())), ("models", z::array(z::string())), ("modelChoices", z::array(z::object([("id", z::string()), ("name", z::string()), ("levels", z::array(z::enumeration(&LEVELS))), ("recommended", z::boolean())]))), ("comesWith", z::array(z::object([("tool", z::string()), ("with", z::string().nullable())])))])
}

fn live_ai_agents_options_tool() -> Tool {
    Tool {
        name: "live-ai-agents.options",
        title: "List what an AI agent may be given",
        description: "What an author can pick for an AI agent here: the tools AI agents may ever be given (anything else is refused), those an agent has unasked (comesWith: with is the tool that brings it, knowledge for its knowledge bases, or null for always; one that books also puts people on a full class's waiting list and knows what visits they have left on their packs and memberships), the Contact's standard fields it may set or tell customers about (beside the Sub-account's custom fields), and the models it may use with the thinking levels each one takes: the own key's when one is connected, else ours; with `id`, an AI agent's, the model it has saved is among them for as long as it still runs.",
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
        description: "Publishes the draft as the next version, which cannot change, and makes it the one that answers customers from their next message or call; a call in progress finishes on its version. With `version`, publishes that older version again to roll back. Refused while AI agents are switched off here (ai.settings.get says who switched them off), and, naming the problem, when its instructions are empty, a flow step leads to a step that does not exist, a knowledge base it uses was deleted, or a copy still needs a choice.",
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
        description: "Moves an AI agent to the trash with its versions and log. It stops answering at once and leaves its Channel accounts; restore brings it back unpublished. Deleting a live one needs the right to change settings in AI Agents, as unpublishing does.",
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
        description: "Sets the Channel accounts whose messages an AI agent answers (a number's texts, inboxes, pages and live chat), replacing the list. One agent answers a Channel account at a time: one another agent answers is refused, naming that agent. It answers only once published. Calls are apart: a number names who answers them, an AI agent included (phone-numbers.update, routing).",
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
        description: "Switches AI replies off (or back on) for one Contact, for every AI agent: their messages wait for a person, and a call they are on with one ends. Other Contacts' messages are answered as before.",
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
        description: "Hands a conversation a person took over (by replying, or by a hand-off) back to the AI agent that answers its Channel account: it answers what the Contact still waits for an answer to, if they last wrote within three days, and what they write next. An older question goes on waiting for a person. AI replies that were switched off for the Contact are on again. With no agent on it yet, the agent put on it later answers their next message.",
        input: conversations_handback_input(),
        output: conversations_handback_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_agent_threads", "ai_agent_work", "ai_agent_contacts_off"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "conversations", action: RoleAction::Edit },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A conversation, not setup.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        includes: vec!["conversations.get", "conversations.messages.list", "channel-accounts.list", "channels.list"],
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
        includes: vec!["live-ai-agents.voice.set", "live-ai-agents.limits.set"],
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
