// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::event_jobs::event_job_input;
use madops_base::seams::engine;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Calls, CopyRule, CostEstimate, GuidePrice, Permission, RoleAction, Spends, Tool, ToolScope, UndoRule, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use madops_base::context::{CallResult, Caller, NestedCallOptions, OutsideAgain, OutsideOptions, ToolCaller, kept};
use madops_base::db::Param;
use madops_base::error::{ErrorCode, ToolError};
use madops_base::ids::new_id;
use madops_base::record::{acting_user, changed, db_of, forbidden, invalid, not_found, one, place_of};
use madops_base::record::access::user_in_sub_account;
use madops_base::runtime::{CallOptions, PartOf, Runtime};
use madops_base::seams::engine::{ScheduledEventInput, cancel_events, schedule_event, take_due};
use madops_base::tenant::{Principal, TenantContext};
use madops_base::tool::{Surface, estimate_at};
use crate::assistant::agent::{FIND_TOOLS, Offer, RunAs, assistant_tenant, catalog_for, grant_for, offered_tools, run_as, spec_of};
use crate::assistant::cards::{CardDraft, CardRules, asks_to_publish, holds_write_only};
use crate::assistant::prompt::{PromptParts, as_data, base64_bytes, links_as_text, matching_skills, read_attachment, system_prompt};
use crate::assistant::shapes::{ASSISTANT_FILE_LIMIT_BYTES, ASSISTANT_MAX_MODEL_CALLS, object_id_of};
use crate::assistant::turn::{AgentOf, Stopped, TurnOptions, TurnResult, run_turn};
use crate::gateway::{CALL_KIND, PRICED_PER};
use crate::grounded_search::grounded_answer_id;
use crate::items::{AiPlace, Item, NewItem, SaveOptions, ai_place_of, create_item, find_item, list_items, save_item, touch_item};
use crate::ports::{ModelFile, ModelMessage};
use crate::shapes::{js_trim, reply_estimate};
use crate::tools::connectors::connected_specs;
use crate::tools::gateway::GATEWAY_TOOL;

pub const PREVIEW_ONLY_NOTE: &str = "Recommended if your business reads email or messages from people outside it: the assistant then sends nothing, not even one message, until the signed-in person clicks Create on its preview card. It covers only the in-app assistant; a Send limit, when on, covers every agent.";

pub fn chat_out(c: &crate::items::Item, sub_account_id: Option<&str>) -> Value {
    json!({ "id": c.id, "title": c.data["title"], "projectId": c.data["projectId"], "subAccountId": sub_account_id, "via": c.data["via"], "updatedAt": c.updated_at })
}

pub fn card_out(c: &crate::items::Item) -> Value {
    json!({
        "id": c.id,
        "status": c.data["status"],
        "tool": c.data["tool"],
        "input": c.data["input"],
        "summary": c.data["summary"],
        "recordIds": c.data["recordIds"],
        "recipients": c.data["recipients"],
        "cost": c.data["cost"],
    })
}

pub async fn settings_of(db: &madops_base::db::Db, place: &crate::items::AiPlace, lock: bool) -> Result<Option<crate::items::Item>, Error> {
    let found = crate::items::list_items(db, place, "assistant-settings", "true", &[]).await?.into_iter().next();
    match found {
        Some(found) if lock => crate::items::find_item(db, place, "assistant-settings", &found.id, true, false).await,
        other => Ok(other),
    }
}

fn settings_out(s: Option<&Value>) -> Value {
    json!({
        "previewOnly": s.and_then(|s| s.get("previewOnly")).and_then(Value::as_bool).unwrap_or(false),
        "previewOnlyUsers": s.and_then(|s| s.get("previewOnlyUsers")).cloned().unwrap_or_else(|| json!([])),
        "previewOnlyNote": PREVIEW_ONLY_NOTE,
    })
}

pub async fn project_for(db: &madops_base::db::Db, place: &crate::items::AiPlace, id: &str, user_id: &str) -> Result<Option<crate::items::Item>, Error> {
    let p = crate::items::find_item(db, place, "project", id, false, false).await?;
    Ok(p.filter(|p| p.user_id.as_deref() == Some(user_id) || p.data["sharedWith"].as_array().is_some_and(|w| w.iter().any(|u| u.as_str() == Some(user_id)))))
}

pub async fn skills_for(db: &madops_base::db::Db, place: &crate::items::AiPlace, user_id: &str) -> Result<Vec<crate::items::Item>, Error> {
    crate::items::list_items(db, place, "skill", "user_id = $4 OR data->>'scope' IN ('sub-account', 'account')", &[madops_base::db::Param::from(user_id)]).await
}

pub async fn memory_enabled(db: &madops_base::db::Db, place: &crate::items::AiPlace, user_id: &str) -> Result<bool, Error> {
    let found = crate::items::list_items(db, place, "memory-settings", "user_id = $4", &[madops_base::db::Param::from(user_id)]).await?;
    Ok(found.first().and_then(|s| s.data.get("enabled")).and_then(Value::as_bool).unwrap_or(true))
}

pub const ERASURE_READ: &str = "contacts.erasures.get";

pub async fn erased_here(ctx: &Ctx, job: &str, event_id: &str, record_id: &str) -> Result<bool, Error> {
    match ctx.tools().call(ERASURE_READ, json!({ "id": record_id })).await? {
        madops_base::context::CallResult::Ok { .. } => Ok(true),
        madops_base::context::CallResult::Err(error) => {
            if error.code != madops_base::error::ErrorCode::NotFound {
                return Err(error.into());
            }
            eprintln!("{}", madops_base::json::stringify(&json!({ "message": format!("{job}: contacts.erased names no erased Contact; nothing done"), "eventId": event_id, "contactId": record_id })));
            Ok(false)
        }
    }
}

pub async fn memory_of(ctx: &Ctx, user_id: &str, routine_id: Option<&str>) -> Result<Vec<crate::items::Item>, Error> {
    if ctx.tenant.sub_account_id.is_none() {
        return Ok(Vec::new());
    }
    let place = crate::items::AiPlace::from(&madops_base::record::place_of(&ctx.tenant)?);
    let items = crate::items::list_items(
        madops_base::record::db_of(ctx)?,
        &place,
        "memory",
        "user_id = $4 AND data->>'routineId' IS NOT DISTINCT FROM $5",
        &[madops_base::db::Param::from(user_id), routine_id.map_or(madops_base::db::Param::Null, madops_base::db::Param::from)],
    )
    .await?;
    let mut ids: Vec<String> = Vec::new();
    for m in &items {
        for id in m.data["recordIds"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            if !ids.iter().any(|x| x == id) {
                ids.push(id.to_owned());
            }
        }
    }
    let mut erased: Vec<String> = Vec::new();
    for id in ids {
        if matches!(ctx.tools().call(ERASURE_READ, json!({ "id": id })).await?, madops_base::context::CallResult::Ok { .. }) {
            erased.push(id);
        }
    }
    Ok(items.into_iter().filter(|m| !m.data["recordIds"].as_array().into_iter().flatten().any(|id| id.as_str().is_some_and(|id| erased.iter().any(|e| e == id)))).collect())
}

const SEND_TOOL: &str = "assistant.messages.send";
const INLINE_MS: u64 = 45_000;
const REQUEST_HARD_MS: u64 = 70_000;
const STEP_MS: u64 = 20_000;
const STEP_RESCUE_MS: i64 = 10 * 60_000;
pub const JOB_TOOL: &str = "assistant.jobs.step";
const JOB_EVENT: &str = "assistant.job.due";
const NEVER_AGAIN: &str = "the in-app assistant asks its model and runs the tools it picks under new operation ids each time, so asked again it could act twice";

fn job_key(message_id: &str) -> String {
    format!("ai.assistant-job:{message_id}")
}

fn status_of(m: &Value) -> Value {
    m.get("status").filter(|s| !s.is_null()).cloned().unwrap_or_else(|| json!("done"))
}

fn settled(m: &Value, stopped: bool) -> serde_json::Map<String, Value> {
    let mut out = madops_base::record::util::json_object(m);
    out.shift_remove("job");
    out.shift_remove("status");
    if stopped {
        out.insert("status".into(), json!("stopped"));
    }
    out
}

fn steps_of(m: &Value) -> Vec<Value> {
    m["toolCalls"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| {
            let ok = c["ok"] == Value::Bool(true);
            json!({
                "tool": c["tool"],
                "ok": c["ok"],
                "error": c.get("error").and_then(|e| e.get("message")).cloned().unwrap_or(Value::Null),
                "entryId": c["entryId"],
                "objectId": if ok { object_id_of(c.get("result").unwrap_or(&Value::Null)) } else { None },
            })
        })
        .collect()
}

fn add_cost(a: &Value, b: &Value) -> Value {
    match (a.is_object(), b.is_object()) {
        (true, true) => json!({
            "amountMicros": madops_base::json::num(a["amountMicros"].as_f64().unwrap_or(0.0) + b["amountMicros"].as_f64().unwrap_or(0.0)),
            "currency": a["currency"],
        }),
        (true, false) => a.clone(),
        _ => b.clone(),
    }
}

fn card_value(draft: &CardDraft, message_id: &str) -> Value {
    let mut data = madops_base::record::util::json_object(&json!({
        "messageId": message_id,
        "status": "open",
        "tool": draft.tool,
        "input": draft.input,
        "summary": draft.summary,
        "recordIds": draft.record_ids,
        "recipients": draft.recipients,
        "cost": draft.cost,
        "result": null,
        "entryIds": [],
    }));
    if let Some((id, grant_id)) = &draft.approval {
        data.insert("approval".into(), json!({ "id": id, "grantId": grant_id }));
    }
    Value::Object(data)
}

async fn save_cards(ctx: &Ctx, chat_id: &str, message_id: &str, user_id: &str, drafts: &[CardDraft]) -> Result<Vec<Value>, Error> {
    let mut previews = Vec::new();
    for draft in drafts {
        let card = create_item(
            ctx,
            NewItem { kind: "preview", user_id: Some(user_id.to_owned()), parent_id: Some(chat_id.to_owned()), data: card_value(draft, message_id), ..NewItem::default() },
            false,
        )
        .await?;
        previews.push(card_out(&card));
    }
    Ok(previews)
}

fn log_calls(ctx: &Ctx, message_id: &str, calls: &[(String, Value)]) {
    for (call_id, usage) in calls {
        let mut value = madops_base::record::util::json_object(&json!({ "feature": "assistant", "messageId": message_id }));
        for (k, v) in usage.as_object().into_iter().flatten() {
            value.insert(k.clone(), v.clone());
        }
        changed(ctx, CALL_KIND, call_id, None, (&Value::Object(value), 1));
    }
}

async fn plan_step(ctx: &Ctx, message_id: &str, rescue: bool) -> Result<(), Error> {
    let mut data = serde_json::Map::new();
    data.insert("messageId".into(), json!(message_id));
    schedule_event(
        db_of(ctx)?,
        &ScheduledEventInput {
            data: Some(data),
            now: Some(ctx.now()),
            tool: Some(JOB_TOOL.into()),
            ..ScheduledEventInput::new(job_key(message_id), JOB_EVENT, ctx.now() + if rescue { STEP_RESCUE_MS } else { 0 })
        },
    )
    .await?;
    Ok(())
}

fn local_day(now: i64, zone: Option<&str>) -> (String, Option<String>) {
    if let Some(zone) = zone.filter(|z| !z.is_empty()) {
        if madops_base::shared::wall_clock::is_time_zone(zone) {
            return (madops_base::shared::wall_clock::date_of(now, zone).to_string(), Some(zone.to_owned()));
        }
    }
    (madops_base::json::iso_ms(now)[..10].to_owned(), None)
}

fn runtime_of(ctx: &Ctx) -> Result<Runtime, Error> {
    Ok(crate::state::ai_of(ctx)?.platform.runtime().clone())
}

fn take<T>(slot: &Mutex<Option<T>>) -> Option<T> {
    slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take()
}

fn put<T>(slot: &Mutex<Option<T>>, value: T) {
    *slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(value);
}

fn call_value(result: &CallResult) -> Value {
    match result {
        CallResult::Ok { data, operation } => json!({ "ok": true, "data": data, "entryId": operation.as_ref().and_then(|op| op.entry_id.clone()) }),
        CallResult::Err(error) => json!({ "ok": false, "error": error }),
    }
}

fn call_of(value: &Value) -> Result<(Value, Option<String>), ToolError> {
    if value["ok"] == Value::Bool(true) {
        return Ok((value.get("data").cloned().unwrap_or(Value::Null), value.get("entryId").and_then(Value::as_str).map(str::to_owned)));
    }
    Err(serde_json::from_value(value["error"].clone()).unwrap_or_else(|_| ToolError::new(ErrorCode::Internal, "Something went wrong on our side.")))
}

struct Done {
    said: String,
    spoken: bool,
    turn: TurnResult,
    skills: Vec<String>,
    speech: Value,
    job: Option<serde_json::Map<String, Value>>,
}

struct SendPlan {
    runtime: Runtime,
    tenant: TenantContext,
    user_id: String,
    remote: bool,
    surface: Surface,
    entry_id: String,
    now: i64,
    input: Value,
    typed: String,
    brand_name: String,
    project: Option<(String, String)>,
    memory: Vec<String>,
    skills_here: Vec<(String, String)>,
    history: Vec<Item>,
    preview_only: bool,
    own_specs: Vec<crate::ports::ModelToolSpec>,
    catalog: crate::assistant::agent::ToolCatalog,
    hard_deadline: Instant,
    at_account: bool,
}

async fn send_outside(tools: Caller, p: SendPlan) -> Result<Done, Error> {
    let mut said = p.typed.clone();
    let audio = p.input.get("audio").filter(|a| !a.is_null()).cloned();
    if let Some(audio) = &audio {
        let heard = tools.call(GATEWAY_TOOL, json!({ "feature": "assistant", "kind": "transcribe", "messages": [{ "role": "user", "content": "Transcribe this." }], "files": [audio] })).await?;
        let data = match heard {
            CallResult::Ok { data, .. } => data,
            CallResult::Err(error) => return Err(error.into()),
        };
        said = if data["reply"]["kind"] == "transcript" { js_trim(data["reply"]["text"].as_str().unwrap_or_default()).to_owned() } else { String::new() };
    }
    let agent = if p.remote {
        AgentOf::Fixed(p.tenant.clone())
    } else {
        AgentOf::Lazy { tenant: p.tenant.clone(), user_id: p.user_id.clone(), made: None, grant_id: None }
    };
    let skills = matching_skills(&p.skills_here, &said);
    let context = p.input.get("context").filter(|c| c.is_object());
    let (today, time_zone) = local_day(p.now, context.and_then(|c| c.get("timeZone")).and_then(Value::as_str));
    let system = system_prompt(&PromptParts {
        brand: p.brand_name.clone(),
        context,
        project: p.project.clone(),
        skills: skills.clone(),
        memory: p.memory.clone(),
        today,
        time_zone,
        areas: Some((p.catalog.areas.clone(), FIND_TOOLS.into())),
        remote: p.remote,
    });
    let mut files: Vec<ModelFile> = Vec::new();
    let mut read: Vec<String> = Vec::new();
    for file in p.input.get("attachments").and_then(Value::as_array).into_iter().flatten() {
        let (text, model_file) = read_attachment(file);
        if let Some(text) = text {
            read.push(as_data(file["name"].as_str().unwrap_or_default(), &text));
        }
        if let Some(model_file) = model_file {
            files.push(model_file);
        }
    }
    let mut messages = vec![ModelMessage::new("system", system)];
    for m in &p.history {
        let text = m.data["text"].as_str().unwrap_or_default();
        messages.push(ModelMessage::new(m.data["role"].as_str().unwrap_or("user"), if text.is_empty() { "(no words)" } else { text }));
    }
    messages.push(ModelMessage::new("user", [vec![said.clone()], read].concat().join("\n\n")));
    let last_answer = p.history.iter().rev().find(|m| m.data["role"] == "assistant").map(|m| m.data["text"].as_str().unwrap_or_default().to_owned());
    let rules = CardRules {
        remote: p.remote,
        preview_only: p.preview_only,
        auto: Some(p.input.get("mode").and_then(Value::as_str) == Some("auto")),
        publish_asked: Some(asks_to_publish(&said, last_answer.as_deref())),
    };
    let screen = context.and_then(|c| c.get("screen")).and_then(Value::as_str);
    let offered = Offer::new(offered_tools(&p.catalog, &said, screen), p.own_specs.clone(), None);
    let turn_id = new_id();
    let pro = p.input.get("largerModel") == Some(&Value::Bool(true));
    let web_panel = p.surface == Surface::Web && !p.remote;
    let inline = p.remote || p.at_account;
    let open_record_id = context.and_then(|c| c.get("recordId")).and_then(Value::as_str).map(str::to_owned);
    let mut o = TurnOptions {
        runtime: p.runtime.clone(),
        tools: tools.clone(),
        agent,
        rules: rules.clone(),
        web_panel,
        messages,
        files: files.clone(),
        offered,
        catalog: p.catalog.clone(),
        own: p.own_specs.iter().map(|s| s.name.clone()).collect(),
        max_calls: ASSISTANT_MAX_MODEL_CALLS,
        limit: inline.then_some(ASSISTANT_MAX_MODEL_CALLS),
        deadline: (!inline).then(|| Instant::now() + Duration::from_millis(INLINE_MS)),
        hard_deadline: Some(p.hard_deadline),
        stopped: None,
        tier: pro.then(|| "pro".to_owned()),
        untrusted: Vec::new(),
        answers: serde_json::Map::new(),
        turn_id: turn_id.clone(),
        open_record_id: open_record_id.clone(),
    };
    let mut turn = run_turn(&mut o).await?;
    turn.text = links_as_text(&turn.text);
    let mut job = None;
    if turn.unfinished {
        let _ = tokio::time::timeout(Duration::from_millis(3_000), o.agent.get(&tools)).await;
        let mut data = madops_base::record::util::json_object(&json!({
            "messages": turn.messages,
            "files": files,
            "offered": o.offered.names(),
            "offeredFirst": o.offered.first_count(),
            "untrusted": turn.untrusted,
            "turnId": turn_id,
            "request": { "tool": SEND_TOOL, "entryId": p.entry_id },
        }));
        if pro {
            data.insert("tier".into(), json!("pro"));
        }
        data.insert("grantId".into(), json!(o.agent.grant_id().unwrap_or_default()));
        data.insert("brandId".into(), json!(p.tenant.brand_id));
        data.insert("rules".into(), serde_json::to_value(&rules).unwrap_or(Value::Null));
        data.insert("webPanel".into(), json!(web_panel));
        data.insert("openRecordId".into(), json!(open_record_id));
        data.insert("answers".into(), Value::Object(turn.answers.clone()));
        job = Some(data);
    }
    let mut speech = Value::Null;
    if audio.is_some() && !turn.text.is_empty() {
        let spoken = tools.call(GATEWAY_TOOL, json!({ "feature": "assistant", "kind": "speech", "messages": [{ "role": "user", "content": turn.text }] })).await?;
        if let CallResult::Ok { data, .. } = spoken {
            let reply = &data["reply"];
            if reply["kind"] == "speech" {
                speech = json!({
                    "name": reply["audio"].get("name").and_then(Value::as_str).unwrap_or("answer.wav"),
                    "contentType": reply["audio"]["contentType"],
                    "contentBase64": reply["audio"]["contentBase64"],
                });
            }
        }
    }
    Ok(Done { said, spoken: audio.is_some(), turn, skills: skills.into_iter().map(|(name, _)| name).collect(), speech, job })
}

async fn assistant_messages_send(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let hard_deadline = Instant::now() + Duration::from_millis(REQUEST_HARD_MS);
    for (i, file) in input.get("attachments").and_then(Value::as_array).into_iter().flatten().enumerate() {
        if base64_bytes(file["contentBase64"].as_str().unwrap_or_default()) > ASSISTANT_FILE_LIMIT_BYTES {
            return Err(invalid(format!("attachments.{i}"), format!("{} is above the 25 MB limit for a file the assistant reads.", file["name"].as_str().unwrap_or_default())).into());
        }
    }
    let typed = js_trim(input.get("text").and_then(Value::as_str).unwrap_or_default()).to_owned();
    if typed.is_empty() && input.get("audio").is_none() {
        return Err(invalid("text", "Write a message, or speak one.").into());
    }
    let ai = crate::state::ai_of(&ctx)?;
    ai.gateway.require_feature(&ctx, "assistant").await?;
    let db = db_of(&ctx)?;
    let place = ai_place_of(&ctx.tenant);
    let principal = ctx.tenant.principal.clone();
    let remote = principal.kind == PrincipalKind::InAppAssistant;
    if input.get("largerModel") == Some(&Value::Bool(true)) && principal.kind != PrincipalKind::User {
        return Err(invalid("largerModel", "Only a User, on their own message, may ask for the larger model.").into());
    }
    let Some(user_id) = acting_user(&ctx.tenant) else {
        return Err(forbidden("Only a signed-in User, or the in-app assistant acting for one, asks the assistant.", None).into());
    };
    let runtime = runtime_of(&ctx)?;

    let chat_id = input.get("chatId").and_then(Value::as_str);
    let chat = match chat_id {
        None => None,
        Some(id) => find_item(db, &place, "chat", id, false, false).await?,
    };
    if chat_id.is_some() && chat.as_ref().is_none_or(|c| c.user_id.as_deref() != Some(user_id.as_str())) {
        return Err(not_found().into());
    }
    let project_id = match &chat {
        Some(chat) => chat.data["projectId"].as_str().map(str::to_owned),
        None => input.get("projectId").and_then(Value::as_str).map(str::to_owned),
    };
    let project = match &project_id {
        None => None,
        Some(id) => project_for(db, &place, id, &user_id).await?,
    };
    if project_id.is_some() && project.is_none() {
        return Err(not_found().into());
    }
    let history = match &chat {
        Some(chat) => list_items(db, &place, "chat-message", "parent_id = $4", &[Param::from(chat.id.as_str())]).await?,
        None => Vec::new(),
    };
    let settings = settings_of(db, &place, false).await?.map(|s| s.data);
    let preview_only = settings.as_ref().and_then(|s| s.get("previewOnly")).and_then(Value::as_bool).unwrap_or(false)
        || settings.as_ref().and_then(|s| s.get("previewOnlyUsers")).and_then(Value::as_array).is_some_and(|u| u.iter().any(|u| u.as_str() == Some(user_id.as_str())));
    let memory: Vec<String> = if memory_enabled(db, &place, &user_id).await? {
        memory_of(&ctx, &user_id, None).await?.iter().map(|m| m.data["text"].as_str().unwrap_or_default().to_owned()).collect()
    } else {
        Vec::new()
    };
    let theme = ctx.tools().call("brands.theme.get", json!({})).await?;
    let (brand_name, app_host) = match &theme {
        CallResult::Ok { data, .. } => (data["name"].as_str().unwrap_or_default().to_owned(), data["appHost"].as_str().unwrap_or_default().to_owned()),
        CallResult::Err(_) => ("this app".to_owned(), String::new()),
    };
    let may_fund = ctx.services.may_do(crate::shapes::MODULE, RoleAction::ManageSettings).await?;
    let skills_here: Vec<(String, String)> =
        skills_for(db, &place, &user_id).await?.iter().map(|s| (s.name.clone().unwrap_or_default(), s.data["instructions"].as_str().unwrap_or_default().to_owned())).collect();
    let own_specs = match &place.sub_account_id {
        None => Vec::new(),
        Some(_) => connected_specs(db, &AiPlace::from(&place_of(&ctx.tenant)?), &json!({ "kind": "in-app-assistant" }), &ai.servers().await?).await?,
    };
    let services = ctx.services.clone();
    let catalog = catalog_for(&runtime, place.sub_account_id.is_none(), |module, action| {
        let services = services.clone();
        async move { services.may_do(&module, action).await }
    })
    .await?;

    let plan = SendPlan {
        runtime: runtime.clone(),
        tenant: ctx.tenant.clone(),
        user_id: user_id.clone(),
        remote,
        surface: ctx.surface,
        entry_id: ctx.activity.entry_id(),
        now: ctx.now(),
        input: input.clone(),
        typed,
        brand_name,
        project: project.as_ref().map(|p| (p.name.clone().unwrap_or_default(), p.data["instructions"].as_str().unwrap_or_default().to_owned())),
        memory,
        skills_here,
        history,
        preview_only,
        own_specs,
        catalog,
        hard_deadline,
        at_account: place.sub_account_id.is_none(),
    };
    let slot: Arc<Mutex<Option<Result<Done, Error>>>> = Arc::new(Mutex::new(None));
    let plan_slot: Arc<Mutex<Option<SendPlan>>> = Arc::new(Mutex::new(Some(plan)));
    let (s, ps) = (slot.clone(), plan_slot.clone());
    let outside = ctx
        .services
        .outside(
            Box::new(move |tools| {
                Box::pin(async move {
                    let Some(plan) = take(&ps) else { return Ok(Value::Null) };
                    let out = send_outside(tools, plan).await;
                    let failed = out.as_ref().err().map(|e| e.as_tool().cloned().map_or_else(|| Error::other(e.to_string()), Error::from));
                    put(&s, out);
                    match failed {
                        Some(error) => Err(error),
                        None => Ok(Value::Null),
                    }
                })
            }),
            Some(OutsideOptions { limit_seconds: None, again: Err(NEVER_AGAIN.into()) }),
        )
        .await;
    let ran = take(&slot);
    let done = match (ran, outside) {
        (Some(Ok(done)), _) => Ok(done),
        (Some(Err(error)), _) => Err(error),
        (None, Err(error)) => Err(error),
        (None, Ok(_)) => Err(Error::other("assistant.messages.send: the answer neither ran nor came back")),
    };
    let mut done = match done {
        Ok(done) => done,
        Err(error) => {
            if let Some(body) = error.as_tool().filter(|e| e.code == ErrorCode::QuotaExceeded) {
                let links = regex::Regex::new(r"https?://\S+").map_err(|e| Error::other(e.to_string()))?;
                let plain = js_trim(&links.replace_all(&body.message, "")).to_owned();
                let mut body = body.clone();
                body.message = if may_fund && !app_host.is_empty() {
                    format!("{plain} Fund it here: {}", madops_base::attention::app_link(&app_host, &madops_base::attention::wallet_top_up_page(ctx.tenant.sub_account_id.as_deref()))?)
                } else {
                    plain
                };
                return Err(body.into());
            }
            return Err(error);
        }
    };

    if let Some(job) = done.job.as_mut().filter(|j| j["grantId"] == "") {
        job.insert("grantId".into(), json!(grant_for(&ctx.tools(), &user_id, place.sub_account_id.as_deref()).await?));
    }
    let via = if remote { input.get("via").and_then(Value::as_str).unwrap_or("sms") } else { "panel" };
    if let Some(chat) = &chat {
        touch_item(&ctx, &chat.id).await?;
    }
    let kept_chat = match &chat {
        Some(chat) => chat.clone(),
        None => {
            let title = crate::refusals::js_slice(if done.said.is_empty() { "New chat" } else { &done.said }, 80);
            create_item(
                &ctx,
                NewItem { kind: "chat", user_id: Some(user_id.clone()), data: json!({ "title": title, "projectId": project.as_ref().map(|p| p.id.clone()), "via": via }), ..NewItem::default() },
                false,
            )
            .await?
        }
    };
    let asked = create_item(
        &ctx,
        NewItem {
            kind: "chat-message",
            user_id: Some(user_id.clone()),
            parent_id: Some(kept_chat.id.clone()),
            data: json!({ "role": "user", "text": done.said, "spoken": done.spoken, "toolCalls": [], "files": [], "sources": [], "skills": [], "cost": null }),
            ..NewItem::default()
        },
        false,
    )
    .await?;
    let mut answer_data = madops_base::record::util::json_object(&json!({
        "role": "assistant",
        "text": done.turn.text,
        "spoken": false,
        "toolCalls": done.turn.tool_calls,
        "files": done.turn.files,
        "sources": done.turn.sources,
        "skills": done.skills,
        "cost": done.turn.cost,
    }));
    if let Some(job) = &done.job {
        answer_data.insert("status".into(), json!("working"));
        answer_data.insert("job".into(), Value::Object(job.clone()));
    }
    let answer = create_item(
        &ctx,
        NewItem { kind: "chat-message", user_id: Some(user_id.clone()), parent_id: Some(kept_chat.id.clone()), data: Value::Object(answer_data), ..NewItem::default() },
        done.job.is_some(),
    )
    .await?;
    log_calls(&ctx, &answer.id, &done.turn.calls);
    let previews = save_cards(&ctx, &kept_chat.id, &answer.id, &user_id, &done.turn.cards).await?;
    if done.job.is_some() {
        plan_step(&ctx, &answer.id, false).await?;
    }
    let fresh = find_item(db_of(&ctx)?, &place, "chat", &kept_chat.id, false, false).await?.unwrap_or(kept_chat);
    Ok(json!({
        "chat": chat_out(&fresh, place.sub_account_id.as_deref()),
        "asked": { "id": asked.id, "text": done.said, "spoken": done.spoken },
        "message": {
            "id": answer.id,
            "status": if done.job.is_some() { "working" } else { "done" },
            "text": done.turn.text,
            "toolCalls": done.turn.tool_calls,
            "previews": previews,
            "files": done.turn.files,
            "sources": done.turn.sources,
            "skills": done.skills,
            "speech": done.speech,
            "cost": done.turn.cost,
        },
    }))
}

fn assistant_messages_send_estimate(input: &Value, price: Option<&GuidePrice>) -> CostEstimate {
    let item = if input.get("largerModel") == Some(&Value::Bool(true)) { "ai.pro" } else { crate::gateway::TOKENS_ITEM };
    estimate_at(price, &[(item, 1.0)], reply_estimate())
}

async fn assistant_chats_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = ai_place_of(&ctx.tenant);
    let user_id = acting_user(&ctx.tenant).unwrap_or_default();
    let mine = list_items(db, &place, "chat", "user_id = $4", &[Param::from(user_id.as_str())]).await?;
    let project_id = input.get("projectId").and_then(Value::as_str);
    let mut shown: Vec<Item> = mine.into_iter().filter(|c| project_id.is_none_or(|p| c.data["projectId"].as_str() == Some(p))).collect();
    shown.sort_by(|a, b| {
        use madops_base::json::js_cmp;
        if js_cmp(&a.updated_at, &b.updated_at).is_lt() {
            std::cmp::Ordering::Greater
        } else if js_cmp(&a.updated_at, &b.updated_at).is_gt() {
            std::cmp::Ordering::Less
        } else {
            js_cmp(&b.id, &a.id)
        }
    });
    Ok(json!({ "chats": shown.iter().map(|c| chat_out(c, place.sub_account_id.as_deref())).collect::<Vec<_>>() }))
}

async fn assistant_chats_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = ai_place_of(&ctx.tenant);
    let chat = find_item(db, &place, "chat", input["id"].as_str().unwrap_or_default(), false, false).await?;
    let Some(chat) = chat.filter(|c| c.user_id == acting_user(&ctx.tenant)) else { return Err(not_found().into()) };
    let messages = list_items(db, &place, "chat-message", "parent_id = $4", &[Param::from(chat.id.as_str())]).await?;
    let cards = list_items(db, &place, "preview", "parent_id = $4", &[Param::from(chat.id.as_str())]).await?;
    let ids: Vec<Option<String>> = if ctx.surface == Surface::Web {
        messages.iter().map(|m| grounded_answer_id(m.data["toolCalls"].as_array().and_then(|c| c.last()))).collect()
    } else {
        Vec::new()
    };
    let searches: Vec<String> = ids.iter().flatten().cloned().collect();
    let mut answers: std::collections::HashMap<String, Value> = std::collections::HashMap::new();
    if !searches.is_empty() {
        let found = db
            .query(
                "SELECT id, answer FROM ai_grounded_answers
         WHERE account_id = $1 AND sub_account_id = $2 AND user_id = $3 AND id = ANY ($4::uuid[])",
                madops_base::params![&place.account_id, place.sub_account_id.clone(), chat.user_id.clone(), Param::array(&searches)],
            )
            .await?;
        for row in found {
            answers.insert(row.string("id"), row.value("answer"));
        }
    }
    let mut out = madops_base::record::util::json_object(&chat_out(&chat, place.sub_account_id.as_deref()));
    let shown: Vec<Value> = messages
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let mut entry = serde_json::Map::new();
            if let Some(Some(id)) = ids.get(i) {
                entry.insert("groundedAnswer".into(), answers.get(id).cloned().unwrap_or(Value::Null));
            }
            entry.insert("id".into(), json!(m.id));
            entry.insert("role".into(), m.data["role"].clone());
            entry.insert("status".into(), status_of(&m.data));
            entry.insert("text".into(), m.data["text"].clone());
            entry.insert("spoken".into(), m.data["spoken"].clone());
            entry.insert("at".into(), json!(m.created_at));
            entry.insert("previews".into(), json!(cards.iter().filter(|c| c.data["messageId"].as_str() == Some(m.id.as_str())).map(card_out).collect::<Vec<_>>()));
            entry.insert("steps".into(), json!(steps_of(&m.data)));
            Value::Object(entry)
        })
        .collect();
    out.insert("messages".into(), json!(shown));
    Ok(Value::Object(out))
}

async fn assistant_models_list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let ai = crate::state::ai_of(&ctx)?;
    let priced = ai.gateway.text_prices(&ctx).await?;
    let larger = ai.gateway.options.pro.as_ref().filter(|_| !priced.own_key);
    let prices = |p: &Option<crate::gateway::TokenPrices>| p.as_ref().map_or(Value::Null, |p| json!({ "input": p.input, "output": p.output }));
    Ok(json!({
        "perTokens": madops_base::json::num(PRICED_PER),
        "ownKey": priced.own_key,
        "models": [{ "key": "everyday", "model": priced.model, "prices": prices(&priced.everyday) }, { "key": "larger", "model": larger, "prices": prices(&priced.larger) }],
    }))
}

async fn card_for(ctx: &Ctx, id: &str) -> Result<Item, Error> {
    let card = find_item(db_of(ctx)?, &ai_place_of(&ctx.tenant), "preview", id, true, false).await?;
    card.filter(|c| c.user_id == acting_user(&ctx.tenant)).ok_or_else(|| not_found().into())
}

fn still_open(card: &Item) -> Result<(), Error> {
    if card.data["status"] != "open" {
        return Err(invalid("id", format!("This card was already {}.", card.data["status"].as_str().unwrap_or_default())).into());
    }
    Ok(())
}

async fn kept_answer<F, Fut>(ctx: &Ctx, work: F) -> Result<Value, Error>
where
    F: FnOnce(Caller) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<Value, Error>> + Send + 'static,
{
    ctx.services
        .outside(Box::new(move |tools| Box::pin(work(tools))), Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::KeptAnswers) }))
        .await
}

async fn assistant_previews_confirm(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = ai_place_of(&ctx.tenant);
    let Some(user_id) = acting_user(&ctx.tenant) else { return Err(forbidden("Only the signed-in person clicks a card.", None).into()) };
    let id = input["id"].as_str().unwrap_or_default().to_owned();
    let before = card_for(&ctx, &id).await?;
    if before.data["status"] == "confirmed" {
        return Ok(kept(&ctx, json!({ "card": card_out(&before), "result": before.data.get("result").cloned().unwrap_or(Value::Null), "entryIds": before.data["entryIds"] })));
    }
    still_open(&before)?;
    let runtime = runtime_of(&ctx)?;
    let tenant = ctx.tenant.clone();
    let tool = before.data["tool"].as_str().unwrap_or_default().to_owned();
    let args = before.data["input"].clone();
    let card_id = before.id.clone();
    let sub = place.sub_account_id.clone();
    let ran = kept_answer(&ctx, move |tools| async move {
        let agent = assistant_tenant(&tenant, &grant_for(&tools, &user_id, sub.as_deref()).await?, &user_id, None);
        let first = run_as(&runtime, &agent, &tool, args.clone(), RunAs { operation_id: Some(format!("card:{card_id}:run")), ..RunAs::default() }).await;
        let approval = match &first {
            CallResult::Err(error) if error.code == ErrorCode::ApprovalRequired => error.approval.clone(),
            _ => None,
        };
        let Some(approval) = approval else { return Ok(call_value(&first)) };
        let decided = tools.call("approvals.decide", json!({ "id": approval.id, "decision": "approve", "reason": "Confirmed on the assistant's preview card." })).await?;
        if !decided.ok() {
            return Ok(call_value(&decided));
        }
        let again = run_as(&runtime, &agent, &tool, args, RunAs { approval_id: Some(approval.id.clone()), operation_id: Some(format!("card:{card_id}:approved")), ..RunAs::default() }).await;
        Ok(call_value(&again))
    })
    .await?;
    let (data, entry_id) = call_of(&ran)?;
    let card = card_for(&ctx, &id).await?;
    if card.data["status"] == "confirmed" {
        let result = card.data.get("result").filter(|r| !r.is_null()).cloned().unwrap_or(data);
        return Ok(kept(&ctx, json!({ "card": card_out(&card), "result": result, "entryIds": card.data["entryIds"] })));
    }
    still_open(&card)?;
    let entry_ids: Vec<String> = entry_id.into_iter().collect();
    let mut next = madops_base::record::util::json_object(&card.data);
    next.insert("status".into(), json!("confirmed"));
    next.insert("result".into(), data.clone());
    next.insert("entryIds".into(), json!(entry_ids));
    let saved = save_item(&ctx, &card, Value::Object(next), SaveOptions::default()).await?;
    Ok(json!({ "card": card_out(&saved), "result": data, "entryIds": entry_ids }))
}

async fn assistant_previews_approved(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let none = |reason: &str| kept(&ctx, json!({ "ran": false, "reason": reason }));
    let record_id = input.get("recordId").and_then(Value::as_str).filter(|_| input["recordKind"] == "approval");
    let Some(record_id) = record_id else { return Ok(none("The event names no request.")) };
    let db = db_of(&ctx)?;
    let place = ai_place_of(&ctx.tenant);
    let card = list_items(db, &place, "preview", "data->>'status' = 'open' AND data->'approval'->>'id' = $4", &[Param::from(record_id)]).await?.into_iter().next();
    let Some(card) = card.filter(|c| c.data.get("approval").is_some_and(|a| a.is_object()) && c.user_id.is_some()) else {
        return Ok(none("No open card waits on this request."));
    };
    let user_id = card.user_id.clone().unwrap_or_default();
    let version = one(db, "SELECT permission_version::text AS v FROM users WHERE account_id = $1 AND id = $2 AND deactivated_at IS NULL", madops_base::params![&place.account_id, &user_id]).await?;
    let Some(version) = version else { return Ok(none("The card's person is no longer here.")) };
    let version = madops_base::shared::js::number(&version.string("v")) as i64;
    let agent = assistant_tenant(&ctx.tenant, card.data["approval"]["grantId"].as_str().unwrap_or_default(), &user_id, Some(version));
    let runtime = runtime_of(&ctx)?;
    let tool = card.data["tool"].as_str().unwrap_or_default().to_owned();
    let args = card.data["input"].clone();
    let approval_id = card.data["approval"]["id"].as_str().unwrap_or_default().to_owned();
    let card_id = card.id.clone();
    let ran = kept_answer(&ctx, move |_tools| async move {
        let r = run_as(&runtime, &agent, &tool, args, RunAs { approval_id: Some(approval_id), operation_id: Some(format!("card:{card_id}:approved")), ..RunAs::default() }).await;
        Ok(call_value(&r))
    })
    .await?;
    let (data, entry_id) = match call_of(&ran) {
        Ok(found) => found,
        Err(error) => return Ok(none(&format!("The card did not run: {}", error.message))),
    };
    let now = find_item(db_of(&ctx)?, &place, "preview", &card.id, true, false).await?;
    let Some(now) = now.filter(|n| n.data["status"] == "open") else { return Ok(none("The card was created or dismissed meanwhile.")) };
    let mut next = madops_base::record::util::json_object(&now.data);
    next.insert("status".into(), json!("confirmed"));
    next.insert("result".into(), data);
    next.insert("entryIds".into(), json!(entry_id.into_iter().collect::<Vec<_>>()));
    save_item(&ctx, &now, Value::Object(next), SaveOptions::default()).await?;
    Ok(json!({ "ran": true, "reason": null }))
}

const CARD_KEYS: [&str; 8] = ["selection", "id", "ids", "recordId", "recordIds", "contactId", "contactIds", "kind"];

async fn assistant_previews_edit(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let before = card_for(&ctx, input["id"].as_str().unwrap_or_default()).await?;
    still_open(&before)?;
    let Some(tool) = runtime_of(&ctx)?.registry().get(before.data["tool"].as_str().unwrap_or_default()) else {
        return Err(invalid("id", "The tool this card calls is no longer available.").into());
    };
    let changes = input["changes"].as_object().cloned().unwrap_or_default();
    for key in madops_base::js::js_keys(&changes) {
        if tool.input.field(key).is_none() {
            return Err(invalid(format!("changes.{key}"), format!("{key} is not something {} takes.", before.data["tool"].as_str().unwrap_or_default())).into());
        }
        if CARD_KEYS.contains(&key.as_str()) {
            return Err(invalid(format!("changes.{key}"), "A card acts on the Records it showed; ask the assistant for a new card to act on others.").into());
        }
    }
    let mut next = madops_base::record::util::json_object(&before.data["input"]);
    for key in madops_base::js::js_keys(&changes) {
        next.insert(key.clone(), changes[key].clone());
    }
    let next = Value::Object(next);
    if let Some(write_only) = holds_write_only(&tool, &next) {
        return Err(invalid("changes", write_only).into());
    }
    if let Err(issues) = tool.input.parse(&next) {
        let issue = issues.first();
        let key = match issue.and_then(|i| i.path.first()) {
            Some(madops_base::z::PathItem::Key(k)) => k.clone(),
            Some(madops_base::z::PathItem::Index(n)) => n.to_string(),
            None => madops_base::js::js_keys(&changes).first().map(|k| (*k).clone()).unwrap_or_default(),
        };
        return Err(invalid(format!("changes.{key}"), issue.map_or("That value is refused.".to_owned(), |i| i.message.clone())).into());
    }
    let mut shown = serde_json::Map::new();
    for key in madops_base::js::js_keys(next.as_object().unwrap_or(&serde_json::Map::new())) {
        if key != "selection" {
            shown.insert(key.clone(), next[key].clone());
        }
    }
    let replacement = format!(": {}. ", crate::refusals::js_slice(&madops_base::json::stringify(&Value::Object(shown)), 400));
    let pattern = regex::Regex::new(r"(?s): \{.*\}\. ").map_err(|e| Error::other(e.to_string()))?;
    let text = before.data["summary"].as_str().unwrap_or_default();
    let summary = match pattern.find(text) {
        Some(m) => format!("{}{}{}", &text[..m.start()], js_replacement(&replacement, text, m.start(), m.end()), &text[m.end()..]),
        None => text.to_owned(),
    };
    let mut data = madops_base::record::util::json_object(&before.data);
    data.insert("input".into(), next);
    data.insert("summary".into(), json!(summary));
    let saved = save_item(&ctx, &before, Value::Object(data), SaveOptions::default()).await?;
    Ok(if saved == before { kept(&ctx, card_out(&saved)) } else { card_out(&saved) })
}

fn js_replacement(replacement: &str, text: &str, start: usize, end: usize) -> String {
    let mut out = String::new();
    let mut chars = replacement.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '$' {
            out.push(c);
            continue;
        }
        match chars.peek() {
            Some('$') => out.push('$'),
            Some('&') => out.push_str(&text[start..end]),
            Some('`') => out.push_str(&text[..start]),
            Some('\'') => out.push_str(&text[end..]),
            _ => {
                out.push('$');
                continue;
            }
        }
        chars.next();
    }
    out
}

async fn assistant_previews_dismiss(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let before = card_for(&ctx, input["id"].as_str().unwrap_or_default()).await?;
    if before.data["status"] == "dismissed" {
        return Ok(kept(&ctx, card_out(&before)));
    }
    still_open(&before)?;
    let mut data = madops_base::record::util::json_object(&before.data);
    data.insert("status".into(), json!("dismissed"));
    Ok(card_out(&save_item(&ctx, &before, Value::Object(data), SaveOptions::default()).await?))
}

async fn assistant_settings_get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let settings = settings_of(db_of(&ctx)?, &AiPlace::from(&place_of(&ctx.tenant)?), false).await?;
    Ok(settings_out(settings.as_ref().map(|s| &s.data)))
}

async fn assistant_settings_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let record_place = place_of(&ctx.tenant)?;
    let place = AiPlace::from(&record_place);
    let asked_user = input.get("userId").and_then(Value::as_str);
    if let Some(user_id) = asked_user {
        let user = user_in_sub_account(db, &record_place, user_id).await?;
        if !user.ok {
            let who = if user.name == "that User" { "That User".to_owned() } else { user.name };
            return Err(invalid("userId", format!("{who} is not an active User of this Sub-account.")).into());
        }
    }
    let before = settings_of(db, &place, true).await?;
    let now = before.as_ref().map_or_else(|| json!({ "previewOnly": false, "previewOnlyUsers": [] }), |b| b.data.clone());
    let preview_only = input["previewOnly"].as_bool().unwrap_or(false);
    let users_now: Vec<String> = now["previewOnlyUsers"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
    let mut next = madops_base::record::util::json_object(&now);
    match asked_user {
        None => {
            next.insert("previewOnly".into(), json!(preview_only));
        }
        Some(user_id) => {
            let users: Vec<String> = if preview_only {
                let mut all = users_now.clone();
                if !all.iter().any(|u| u == user_id) {
                    all.push(user_id.to_owned());
                }
                all.sort_by(|a, b| madops_base::json::js_cmp(a, b));
                all
            } else {
                users_now.iter().filter(|u| u.as_str() != user_id).cloned().collect()
            };
            next.insert("previewOnlyUsers".into(), json!(users));
        }
    }
    let next = Value::Object(next);
    let next_users: Vec<String> = next["previewOnlyUsers"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
    if before.is_some() && next["previewOnly"] == now["previewOnly"] && next_users.join(",") == users_now.join(",") {
        return Ok(kept(&ctx, settings_out(Some(&now))));
    }
    if before.is_none() && next["previewOnly"] != Value::Bool(true) && next_users.is_empty() {
        return Ok(kept(&ctx, settings_out(Some(&next))));
    }
    let saved = match &before {
        Some(before) => save_item(&ctx, before, next, SaveOptions::default()).await?,
        None => create_item(&ctx, NewItem { kind: "assistant-settings", data: next, ..NewItem::default() }, false).await?,
    };
    Ok(settings_out(Some(&saved.data)))
}

async fn assistant_messages_stop(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = ai_place_of(&ctx.tenant);
    let before = find_item(db, &place, "chat-message", input["id"].as_str().unwrap_or_default(), true, false).await?;
    let Some(before) = before.filter(|b| b.user_id == acting_user(&ctx.tenant)) else { return Err(not_found().into()) };
    if before.data["status"] != "working" {
        return Ok(kept(&ctx, json!({ "id": before.id, "status": status_of(&before.data) })));
    }
    let mut data = settled(&before.data, true);
    let text = before.data["text"].as_str().unwrap_or_default();
    data.insert("text".into(), json!(if text.is_empty() { "Stopped." } else { text }));
    save_item(&ctx, &before, Value::Object(data), SaveOptions::default()).await?;
    cancel_events(db, &job_key(&before.id)).await?;
    Ok(json!({ "id": before.id, "status": "stopped" }))
}

struct AsItsUser {
    runtime: Runtime,
    tenant: TenantContext,
    part_of: PartOf,
}

#[async_trait::async_trait]
impl ToolCaller for AsItsUser {
    async fn call(&self, name: &str, input: Value, _options: NestedCallOptions) -> Result<CallResult, Error> {
        let mut call = CallOptions::new(self.tenant.clone(), Surface::InAppAssistant);
        call.operation_id = Some(json!(new_id()));
        call.part_of = Some(self.part_of.clone());
        Ok(self.runtime.run(name, input, call).await)
    }
}

async fn assistant_jobs_step(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = ai_place_of(&ctx.tenant);
    if !take_due(db, input["eventId"].as_str().unwrap_or_default()).await? {
        return Ok(kept(&ctx, json!({ "messageId": null })));
    }
    let message_id = input["data"].get("messageId").and_then(Value::as_str).map(str::to_owned);
    let before = match &message_id {
        None => None,
        Some(id) => find_item(db, &place, "chat-message", id, true, false).await?,
    };
    let job = before.as_ref().filter(|b| b.data["status"] == "working").and_then(|b| b.data.get("job")).filter(|j| j.is_object()).cloned();
    let (Some(before), Some(job)) = (before, job) else { return Ok(kept(&ctx, json!({ "messageId": message_id }))) };
    let (Some(user_id), Some(chat_id)) = (before.user_id.clone(), before.parent_id.clone()) else { return Ok(kept(&ctx, json!({ "messageId": message_id }))) };
    plan_step(&ctx, &before.id, true).await?;

    let ai = crate::state::ai_of(&ctx)?;
    let account_id = place.account_id.clone();
    let who = user_id.clone();
    let user = ai
        .platform
        .database
        .system(|db| async move {
            let row = one(&db, "SELECT permission_version::text AS v, deactivated_at IS NOT NULL AS gone FROM users WHERE account_id = $1 AND id = $2", madops_base::params![&account_id, &who]).await?;
            Ok(row.map(|r| (r.string("v"), r.bool("gone").unwrap_or(false))))
        })
        .await?;
    let runtime = runtime_of(&ctx)?;
    let mut turn: Option<TurnResult> = None;
    let mut failure: Option<String> = match &user {
        Some((_, false)) => None,
        _ => Some("the User who asked no longer works here.".into()),
    };
    let mut job = madops_base::record::util::json_object(&job);
    if let (None, Some((version, _))) = (&failure, &user) {
        let mut base = ctx.tenant.clone();
        if let Some(brand) = job.get("brandId").and_then(Value::as_str) {
            base.brand_id = Some(brand.to_owned());
        }
        let agent = assistant_tenant(&base, job.get("grantId").and_then(Value::as_str).unwrap_or_default(), &user_id, Some(madops_base::shared::js::number(version) as i64));
        let catalog = catalog_for(&runtime, place.sub_account_id.is_none(), |_, _| async { Ok(true) }).await?;
        let own_specs = match &place.sub_account_id {
            None => Vec::new(),
            Some(_) => connected_specs(db, &AiPlace::from(&place_of(&ctx.tenant)?), &json!({ "kind": "in-app-assistant" }), &ai.servers().await?).await?,
        };
        let still: Vec<Option<Arc<madops_base::tool::Tool>>> = job.get("offered").and_then(Value::as_array).into_iter().flatten().map(|n| catalog.get(n.as_str().unwrap_or_default())).collect();
        let first = job.get("offeredFirst").and_then(Value::as_u64).unwrap_or(0) as usize;
        let offered = Offer::new(
            still.iter().flatten().map(|t| spec_of(t)).collect(),
            own_specs.clone(),
            Some(still.iter().take(first).filter(|t| t.is_some()).count() as i64),
        );
        let as_its_user = TenantContext { principal: Principal::new(PrincipalKind::User, user_id.clone()), ..agent.clone() };
        let part_of = match job.get("request").filter(|r| r.is_object()) {
            Some(r) => PartOf { tool: r["tool"].as_str().unwrap_or_default().to_owned(), entry_id: r["entryId"].as_str().unwrap_or_default().to_owned() },
            None => PartOf { tool: SEND_TOOL.into(), entry_id: String::new() },
        };
        let tools = Caller(Arc::new(AsItsUser { runtime: runtime.clone(), tenant: as_its_user, part_of }));
        let database = ai.platform.database.clone();
        let (stop_account, stop_id) = (place.account_id.clone(), before.id.clone());
        let stopped: Stopped = Arc::new(move || {
            let database = database.clone();
            let (account, id) = (stop_account.clone(), stop_id.clone());
            Box::pin(async move {
                database
                    .system(|db| async move {
                        let row = one(&db, "SELECT data->>'status' AS s FROM ai_items WHERE account_id = $1 AND id = $2", madops_base::params![&account, &id]).await?;
                        Ok(row.and_then(|r| r.str("s")).as_deref() != Some("working"))
                    })
                    .await
            })
        });
        let rules: CardRules = serde_json::from_value(job.get("rules").cloned().unwrap_or(Value::Null)).unwrap_or_default();
        let messages: Vec<ModelMessage> = serde_json::from_value(job.get("messages").cloned().unwrap_or(Value::Null)).unwrap_or_default();
        let files: Vec<ModelFile> = serde_json::from_value(job.get("files").cloned().unwrap_or(Value::Null)).unwrap_or_default();
        let o = TurnOptions {
            runtime: runtime.clone(),
            tools,
            agent: AgentOf::Fixed(agent),
            rules,
            web_panel: job.get("webPanel") == Some(&Value::Bool(true)),
            messages,
            files,
            offered,
            catalog,
            own: own_specs.iter().map(|s| s.name.clone()).collect(),
            max_calls: ASSISTANT_MAX_MODEL_CALLS,
            limit: None,
            deadline: Some(Instant::now() + Duration::from_millis(STEP_MS)),
            hard_deadline: None,
            stopped: Some(stopped),
            tier: job.get("tier").and_then(Value::as_str).map(str::to_owned),
            untrusted: job.get("untrusted").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect(),
            answers: job.get("answers").and_then(Value::as_object).cloned().unwrap_or_default(),
            turn_id: job.get("turnId").and_then(Value::as_str).unwrap_or_default().to_owned(),
            open_record_id: job.get("openRecordId").and_then(Value::as_str).map(str::to_owned),
        };
        let slot: Arc<Mutex<Option<(Result<TurnResult, Error>, TurnOptions)>>> = Arc::new(Mutex::new(None));
        let options_slot: Arc<Mutex<Option<TurnOptions>>> = Arc::new(Mutex::new(Some(o)));
        let (s, os) = (slot.clone(), options_slot.clone());
        let outside = ctx
            .services
            .outside(
                Box::new(move |_tools| {
                    Box::pin(async move {
                        let Some(mut o) = take(&os) else { return Ok(Value::Null) };
                        let out = run_turn(&mut o).await;
                        let failed = out.as_ref().err().map(|e| e.as_tool().cloned().map_or_else(|| Error::other(e.to_string()), Error::from));
                        put(&s, (out, o));
                        match failed {
                            Some(error) => Err(error),
                            None => Ok(Value::Null),
                        }
                    })
                }),
                Some(OutsideOptions { limit_seconds: None, again: Err(NEVER_AGAIN.into()) }),
            )
            .await;
        let ran = take(&slot);
        let result = match (ran, outside) {
            (Some((out, o)), _) => out.map(|t| (t, o)),
            (None, Err(error)) => Err(error),
            (None, Ok(_)) => Err(Error::other("assistant.jobs.step: the step neither ran nor came back")),
        };
        match result {
            Ok((t, o)) => {
                if t.unfinished {
                    job.insert("offered".into(), json!(o.offered.names()));
                    job.insert("offeredFirst".into(), json!(o.offered.first_count()));
                }
                turn = Some(t);
            }
            Err(error) => match error.as_tool() {
                Some(tool_error) => failure = Some(tool_error.message.clone()),
                None => return Err(error),
            },
        }
    }

    let now = find_item(db_of(&ctx)?, &place, "chat-message", &before.id, true, false).await?;
    let Some(now) = now else { return Ok(kept(&ctx, json!({ "messageId": message_id }))) };
    let halted = now.data["status"] == "stopped" || turn.as_ref().is_some_and(|t| t.halted);
    let going = !halted && failure.is_none() && turn.as_ref().is_some_and(|t| t.unfinished);
    let said = match &failure {
        Some(failure) => format!("I could not go on: {failure}"),
        None => links_as_text(turn.as_ref().map_or("", |t| t.text.as_str())),
    };
    let mut data = settled(&now.data, false);
    let text = if going {
        now.data["text"].clone()
    } else if halted {
        json!([said.as_str(), "Stopped."].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n\n"))
    } else {
        json!(said)
    };
    data.insert("text".into(), text);
    let mut tool_calls: Vec<Value> = now.data["toolCalls"].as_array().cloned().unwrap_or_default();
    let mut files: Vec<Value> = now.data["files"].as_array().cloned().unwrap_or_default();
    let mut sources: Vec<Value> = now.data["sources"].as_array().cloned().unwrap_or_default();
    let had: Vec<Value> = sources.clone();
    if let Some(t) = &turn {
        tool_calls.extend(t.tool_calls.iter().cloned());
        files.extend(t.files.iter().cloned());
        sources.extend(t.sources.iter().filter(|p| !had.iter().any(|s| s["url"] == p["url"])).cloned());
    }
    data.insert("toolCalls".into(), json!(tool_calls));
    data.insert("files".into(), json!(files));
    data.insert("sources".into(), json!(sources));
    data.insert("cost".into(), add_cost(&now.data["cost"], turn.as_ref().and_then(|t| t.cost.as_ref()).unwrap_or(&Value::Null)));
    if let (true, Some(t)) = (going, &turn) {
        let mut next_job = job.clone();
        next_job.insert("messages".into(), json!(t.messages));
        next_job.insert("untrusted".into(), json!(t.untrusted));
        next_job.insert("answers".into(), Value::Object(t.answers.clone()));
        data.insert("status".into(), json!("working"));
        data.insert("job".into(), Value::Object(next_job));
    } else if halted {
        data.insert("status".into(), json!("stopped"));
    }
    let logged = turn.as_ref().is_some_and(|t| !t.calls.is_empty());
    let saved = save_item(&ctx, &now, Value::Object(data), SaveOptions { quiet: logged, ..SaveOptions::default() }).await?;
    if !logged && saved == now {
        ctx.activity.keep();
    }
    if let Some(t) = &turn {
        log_calls(&ctx, &now.id, &t.calls);
        save_cards(&ctx, &chat_id, &now.id, &user_id, &t.cards).await?;
    }
    if going {
        plan_step(&ctx, &now.id, false).await?;
    } else {
        cancel_events(db_of(&ctx)?, &job_key(&now.id)).await?;
    }
    Ok(json!({ "messageId": message_id }))
}

fn chat() -> Schema {
    z::object([
        ("id", z::uuid()),
        ("title", z::string()),
        ("projectId", z::uuid().nullable()),
        ("subAccountId", z::uuid().nullable()),
        ("via", z::enumeration(&["panel", "sms", "whatsapp"])),
        ("updatedAt", z::string()),
    ])
}

fn previews_item() -> Schema {
    z::object([
        ("id", z::uuid()),
        ("status", z::enumeration(&["open", "confirmed", "dismissed"])),
        ("tool", z::string()),
        ("input", z::unknown()),
        ("summary", z::string()),
        ("recordIds", z::array(z::uuid())),
        ("recipients", z::array(z::object([("name", z::string()), ("address", z::string())]))),
        ("cost", z::object([("amountMicros", z::int().gte(0)), ("currency", z::string().length(3)), ("description", z::string())]).nullable()),
    ])
}

fn previews() -> Schema {
    z::array(previews_item())
}

fn assistant_settings_get_output_shape() -> Schema {
    z::object([("previewOnly", z::boolean()), ("previewOnlyUsers", z::array(z::uuid())), ("previewOnlyNote", z::string())])
}

fn assistant_messages_send_input() -> Schema {
    z::object([("chatId", z::uuid().optional()), ("projectId", z::uuid().optional()), ("text", z::string().max(100000).optional()), ("audio", z::object([("name", z::string().min(1).max(255)), ("contentType", z::string().min(1).max(255)), ("contentBase64", z::string())]).optional()), ("attachments", z::array(z::object([("name", z::string().min(1).max(255)), ("contentType", z::string().min(1).max(255)), ("contentBase64", z::string())])).max(10).optional()), ("context", z::object([("screen", z::string().max(200).optional()), ("recordId", z::uuid().optional()), ("timeZone", z::string().max(64).optional()), ("about", z::array(z::object([("kind", z::enumeration(&["form", "survey", "quiz", "site", "workflow", "record"]).describe("What kind of object: a form, survey or quiz, a site, a workflow or a Record.")), ("id", z::uuid()), ("part", z::string().regex(r#"^[A-Za-z0-9_.-]{1,80}$"#, None).optional().describe("The part of it picked: a form question's key, or heading, intro or button."))])).max(5).optional().describe("The objects the message is about, as the screen's chips name them: the model reads each through its tools before changing it."))]).optional()), ("mode", z::enumeration(&["auto", "ask"]).optional()), ("largerModel", z::boolean().optional().describe("True runs this one answer, and its long job if it becomes one, on our larger model, charged to the Wallet at the larger model's price (ai.pro) instead of the everyday one (ai.neon). Leave it out unless the User picked the larger model; the panel sends it with each message while the User keeps it picked. A Sub-account on its own AI key answers on that key's model either way.")), ("via", z::enumeration(&["panel", "sms", "whatsapp"]).optional())])
}

fn assistant_messages_send_output() -> Schema {
    z::object([
        ("chat", chat()),
        ("asked", z::object([("id", z::uuid()), ("text", z::string()), ("spoken", z::boolean())])),
        (
            "message",
            z::object([
                ("id", z::uuid()),
                ("status", z::enumeration(&["done", "working", "stopped"])),
                ("text", z::string()),
                (
                    "toolCalls",
                    z::array(z::object([
                        ("tool", z::string()),
                        ("ok", z::boolean()),
                        ("error", z::object([("code", z::string()), ("message", z::string())]).nullable()),
                        ("entryId", z::uuid().nullable()),
                        ("result", z::unknown()),
                    ])),
                ),
                ("previews", previews()),
                ("files", z::array(z::object([("id", z::uuid()), ("name", z::string())]))),
                ("sources", z::array(z::object([("url", z::string()), ("title", z::string())]))),
                ("skills", z::array(z::string())),
                ("speech", z::object([("name", z::string().min(1).max(255)), ("contentType", z::string().min(1).max(255)), ("contentBase64", z::string())]).nullable()),
                ("cost", z::object([("amountMicros", z::int()), ("currency", z::string().length(3))]).nullable()),
            ]),
        ),
    ])
}

fn assistant_messages_send_tool() -> Tool {
    Tool {
        name: "assistant.messages.send",
        title: "Ask the assistant",
        description: "Sends the in-app assistant a message, typed or spoken, with files it should read, and answers once it is done; a long job answers at once as working and goes on in the background, step after step with no limit, until it is done or you stop it (assistant.messages.stop; assistant.chats.get shows its steps as they come). It answers on our everyday model, a long job too; largerModel runs this one answer on our larger model, at that model's higher price. It knows the screen and Record you are on, answers under your Brand's name, and does what you ask by calling the same tools with your own rights: each change is logged as the in-app assistant acting for you, and can be undone. Changes to many Records, deletes, exports, sends to many people, new setup and Sensitive actions wait as preview cards you confirm; with preview-only mode on, every send does. Charged to the Wallet as Live AI.",
        input: assistant_messages_send_input(),
        output: assistant_messages_send_output(),
        scope: ToolScope::Either,
        tables: vec!["ai_items"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A message to the assistant stays in the chat; undo what it changed through each change's own Activity log entry."),
        spends: Some(Spends { estimate: Arc::new(assistant_messages_send_estimate), reserve: None, when_refused: None, named: None }),
        permission: Permission { module: "contacts", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::InAppAssistant],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "text": "Who owns Ada and which tags does she have?", "context": { "screen": "contact", "recordId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" } })],
        includes: vec!["ai.gateway.call", "brands.theme.get", "grants.list", "grants.create", "contacts.erasures.get", "approvals.get", "approvals.decide"],
        calls: Some(Calls::Any),
        handler: handler(assistant_messages_send),
        ..Tool::default()
    }
}

fn assistant_chats_list_input() -> Schema {
    z::object([("projectId", z::uuid().optional())])
}

fn assistant_chats_list_output() -> Schema {
    z::object([("chats", z::array(chat()))])
}

fn assistant_chats_list_tool() -> Tool {
    Tool {
        name: "assistant.chats.list",
        title: "List your assistant chats",
        description: "Your chats with the assistant in this Sub-account, newest first, or those of one project.",
        input: assistant_chats_list_input(),
        output: assistant_chats_list_output(),
        scope: ToolScope::Either,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "contacts", action: RoleAction::View },
        principals: vec![PrincipalKind::User],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({})],
        handler: handler(assistant_chats_list),
        ..Tool::default()
    }
}

fn assistant_chats_get_input() -> Schema {
    z::object([("id", z::uuid())])
}

fn assistant_chats_get_output() -> Schema {
    z::object([
        ("id", z::uuid()),
        ("title", z::string()),
        ("projectId", z::uuid().nullable()),
        ("subAccountId", z::uuid().nullable()),
        ("via", z::enumeration(&["panel", "sms", "whatsapp"])),
        ("updatedAt", z::string()),
        (
            "messages",
            z::array(z::object([
                (
                    "groundedAnswer",
                    z::object([
                        ("text", z::string()),
                        (
                            "grounding",
                            z::object([
                                ("groundingChunks", z::array(z::object([("web", z::object([("uri", z::url_with(Some(r#"^https?$"#), None)), ("title", z::string().nullable().optional())]))])).min(1)),
                                (
                                    "groundingSupports",
                                    z::array(z::object([
                                        (
                                            "segment",
                                            z::object([
                                                ("startIndex", z::int().gte(0).nullable().optional()),
                                                ("endIndex", z::int().gte(0).nullable().optional()),
                                                ("text", z::string().nullable().optional()),
                                            ])
                                            .nullable()
                                            .optional(),
                                        ),
                                        ("groundingChunkIndices", z::array(z::int().gte(0)).nullable().optional()),
                                    ]))
                                    .nullable()
                                    .optional(),
                                ),
                                ("webSearchQueries", z::array(z::string()).min(1)),
                                ("searchEntryPoint", z::object([("renderedContent", z::string().min(1))])),
                            ]),
                        ),
                    ])
                    .nullable()
                    .optional(),
                ),
                ("id", z::uuid()),
                ("role", z::enumeration(&["user", "assistant"])),
                ("status", z::enumeration(&["done", "working", "stopped"])),
                ("text", z::string()),
                ("spoken", z::boolean()),
                ("at", z::string()),
                ("previews", previews()),
                (
                    "steps",
                    z::array(z::object([
                        ("tool", z::string()),
                        ("ok", z::boolean()),
                        ("error", z::string().nullable()),
                        ("entryId", z::uuid().nullable()),
                        ("objectId", z::uuid().nullable().optional()),
                    ])),
                ),
            ])),
        ),
    ])
}

fn assistant_chats_get_tool() -> Tool {
    Tool {
        name: "assistant.chats.get",
        title: "Open an assistant chat",
        description: "One of your chats with the assistant, its messages oldest first, each answer with its preview cards: a card made from a text waits here for you to decide.",
        input: assistant_chats_get_input(),
        output: assistant_chats_get_output(),
        scope: ToolScope::Either,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "contacts", action: RoleAction::View },
        principals: vec![PrincipalKind::User],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        handler: handler(assistant_chats_get),
        ..Tool::default()
    }
}

fn assistant_models_list_input() -> Schema {
    z::object([])
}

fn assistant_models_list_output() -> Schema {
    z::object([
        ("perTokens", z::int()),
        ("ownKey", z::boolean()),
        (
            "models",
            z::array(z::object([
                ("key", z::enumeration(&["everyday", "larger"])),
                ("model", z::string().nullable()),
                (
                    "prices",
                    z::object([
                        ("input", z::object([("amountMicros", z::int()), ("currency", z::string().length(3))]).nullable()),
                        ("output", z::object([("amountMicros", z::int()), ("currency", z::string().length(3))]).nullable()),
                    ])
                    .nullable(),
                ),
            ])),
        ),
    ])
}

fn assistant_models_list_tool() -> Tool {
    Tool {
        name: "assistant.models.list",
        title: "List the assistant's models and prices",
        description: "The models the assistant answers with here and what each costs, per million tokens read (input) and written (output), as this Sub-account is charged (its Account's price when the Account rebills AI): the everyday model, which answers unless asked otherwise, and the larger model, which answers one message when the User asks for it (largerModel on assistant.messages.send). A model with no prices is not charged here (the Sub-account answers on its own model key, where the larger model is never used) or is not offered; one with null input and output is, at a price this Sub-account does not read (an Account that rebills it, but not AI).",
        input: assistant_models_list_input(),
        output: assistant_models_list_output(),
        scope: ToolScope::Either,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "contacts", action: RoleAction::View },
        principals: vec![PrincipalKind::User],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({})],
        handler: handler(assistant_models_list),
        ..Tool::default()
    }
}

fn assistant_previews_confirm_input() -> Schema {
    z::object([("id", z::uuid())])
}

fn assistant_previews_confirm_output() -> Schema {
    z::object([("card", previews_item()), ("result", z::unknown()), ("entryIds", z::array(z::uuid()))])
}

fn assistant_previews_confirm_tool() -> Tool {
    Tool {
        name: "assistant.previews.confirm",
        title: "Create what the assistant's card shows",
        description: "Clicking Create on one of the assistant's preview cards: its tool runs as the assistant acting for you, on exactly the input and Records the card showed, with your rights, consent and the Wallet checked again now. A Sensitive action on the card is approved by this click. Answers the tool's own answer and the Activity log entry its change left.",
        input: assistant_previews_confirm_input(),
        output: assistant_previews_confirm_output(),
        scope: ToolScope::Either,
        tables: vec!["ai_items"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Undo what the card did through its own Activity log entry (entryIds)."),
        permission: Permission { module: "contacts", action: RoleAction::View },
        principals: vec![PrincipalKind::User],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        includes: vec!["grants.list", "grants.create", "approvals.decide"],
        calls: Some(Calls::Any),
        handler: handler(assistant_previews_confirm),
        ..Tool::default()
    }
}

fn assistant_previews_approved_input() -> Schema {
    event_job_input()
}

fn assistant_previews_approved_output() -> Schema {
    z::object([("ran", z::boolean()), ("reason", z::string().nullable())])
}

fn assistant_previews_approved_tool() -> Tool {
    Tool {
        name: "assistant.previews.approved",
        title: "Run a card its request's approval allows",
        description: "The platform's own job: once a person approves the request an assistant's call filed (in the Approvals list, or anywhere else), runs the preview card waiting on it once, as the assistant acting for the card's person, with that approval: the run Create makes, under the same operation, so the two never both act. A request rejected, expired or used elsewhere leaves the card as it is.",
        input: assistant_previews_approved_input(),
        output: assistant_previews_approved_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_items"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Undo what the card did through its own Activity log entry (the card's entryIds)."),
        permission: Permission { module: "contacts", action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": "approvals.decided", "recordKind": "approval", "recordId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        on_events: vec!["approvals.decided"],
        handler: handler(assistant_previews_approved),
        ..Tool::default()
    }
}

fn assistant_previews_edit_input() -> Schema {
    z::object([("id", z::uuid()), ("changes", z::record(z::string(), z::unknown()))])
}

fn assistant_previews_edit_output() -> Schema {
    previews_item()
}

fn assistant_previews_edit_tool() -> Tool {
    Tool {
        name: "assistant.previews.edit",
        title: "Edit the assistant's card",
        description: "Clicking Edit on a preview card: changes merged into what its tool will be called with. The Records it acts on stay those it showed; ask the assistant again to act on others.",
        input: assistant_previews_edit_input(),
        output: assistant_previews_edit_output(),
        scope: ToolScope::Either,
        tables: vec!["ai_items"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "contacts", action: RoleAction::View },
        principals: vec![PrincipalKind::User],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "changes": { "action": { "type": "tags.add", "tags": ["webinar-nov"] } } })],
        handler: handler(assistant_previews_edit),
        ..Tool::default()
    }
}

fn assistant_previews_dismiss_input() -> Schema {
    z::object([("id", z::uuid())])
}

fn assistant_previews_dismiss_output() -> Schema {
    previews_item()
}

fn assistant_previews_dismiss_tool() -> Tool {
    Tool {
        name: "assistant.previews.dismiss",
        title: "Close the assistant's card",
        description: "Clicking Not now on a preview card: nothing is done, and the card closes.",
        input: assistant_previews_dismiss_input(),
        output: assistant_previews_dismiss_output(),
        scope: ToolScope::Either,
        tables: vec!["ai_items"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "contacts", action: RoleAction::View },
        principals: vec![PrincipalKind::User],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        handler: handler(assistant_previews_dismiss),
        ..Tool::default()
    }
}

fn assistant_settings_get_input() -> Schema {
    z::object([])
}

fn assistant_settings_get_output() -> Schema {
    assistant_settings_get_output_shape()
}

fn assistant_settings_get_tool() -> Tool {
    Tool {
        name: "assistant.settings.get",
        title: "Read the assistant's settings",
        description: "Whether preview-only mode is on for this Sub-account, the Users it is on for one by one, and when to use it.",
        input: assistant_settings_get_input(),
        output: assistant_settings_get_output(),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "contacts", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({})],
        handler: handler(assistant_settings_get),
        ..Tool::default()
    }
}

fn assistant_settings_update_input() -> Schema {
    z::object([("previewOnly", z::boolean()), ("userId", z::uuid().optional())])
}

fn assistant_settings_update_output() -> Schema {
    assistant_settings_get_output_shape()
}

fn assistant_settings_update_tool() -> Tool {
    Tool {
        name: "assistant.settings.update",
        title: "Turn the assistant's preview-only mode on or off",
        description: "Turns preview-only mode on or off for the whole Sub-account, or for one User. Recommended if your business reads email or messages from people outside it: the assistant then sends nothing, not even one message, until the signed-in person clicks Create on its preview card. It covers only the in-app assistant; a Send limit, when on, covers every agent.",
        input: assistant_settings_update_input(),
        output: assistant_settings_update_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_items"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "ai", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "previewOnly": true })],
        handler: handler(assistant_settings_update),
        ..Tool::default()
    }
}

fn assistant_messages_stop_input() -> Schema {
    z::object([("id", z::uuid())])
}

fn assistant_messages_stop_output() -> Schema {
    z::object([("id", z::uuid()), ("status", z::enumeration(&["done", "working", "stopped"]))])
}

fn assistant_messages_stop_tool() -> Tool {
    Tool {
        name: "assistant.messages.stop",
        title: "Stop the assistant",
        description: "Stops an answer of yours the assistant is still working on in the background: it makes no further model call or change. What it did so far stays, and is undone through each change's own Activity log entry.",
        input: assistant_messages_stop_input(),
        output: assistant_messages_stop_output(),
        scope: ToolScope::Either,
        tables: vec!["ai_items"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A stopped answer does not start again; ask the assistant to go on."),
        permission: Permission { module: "contacts", action: RoleAction::View },
        principals: vec![PrincipalKind::User],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        handler: handler(assistant_messages_stop),
        ..Tool::default()
    }
}

fn assistant_jobs_step_input() -> Schema {
    engine::due_event()
}

fn assistant_jobs_step_output() -> Schema {
    z::object([("messageId", z::uuid().nullable())])
}

fn assistant_jobs_step_tool() -> Tool {
    Tool {
        name: "assistant.jobs.step",
        title: "Go on with a long assistant answer",
        description: "For the engine's timers only: goes on for a short while with an in-app assistant answer that outran its request, as the in-app assistant acting for its User, saving what it did to the answer, then plans its next step, until the answer is done or its User stops it.",
        input: assistant_jobs_step_input(),
        output: assistant_jobs_step_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_items"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("What the assistant changed is undone through each change's own Activity log entry."),
        permission: Permission { module: "contacts", action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![
            json!({ "eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": "assistant.job.due", "recordKind": null, "recordId": null, "data": { "messageId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" }, "activityId": null, "occurredAt": "2026-11-09T09:00:00.000Z" }),
        ],
        calls: Some(Calls::Any),
        handler: handler(assistant_jobs_step),
        ..Tool::default()
    }
}

pub fn assistant_tools() -> Vec<Tool> {
    vec![
        assistant_messages_send_tool(),
        assistant_chats_list_tool(),
        assistant_chats_get_tool(),
        assistant_models_list_tool(),
        assistant_previews_confirm_tool(),
        assistant_previews_approved_tool(),
        assistant_previews_edit_tool(),
        assistant_previews_dismiss_tool(),
        assistant_settings_get_tool(),
        assistant_settings_update_tool(),
        assistant_messages_stop_tool(),
        assistant_jobs_step_tool(),
    ]
}
