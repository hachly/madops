// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::Arc;

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::event_jobs::event_job_input;
use madops_base::seams::engine;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Calls, CopyRule, CostEstimate, GuidePrice, Permission, RoleAction, Spends, Tool, ToolScope, UndoRule, handler, WhenPaused};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use madops_base::context::{CallResult, Caller, NestedCallOptions, OutsideAgain, OutsideOptions, ToolCaller, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{ErrorCode, ToolError};
use madops_base::ids::new_id;
use madops_base::kit::HIDDEN;
use madops_base::kit::approvals::details_schema;
use madops_base::record::{acting_user, changed, db_of, forbidden, invalid, not_found, one, place_of};
use madops_base::record::access::user_in_sub_account;
use madops_base::runtime::{CallOptions, PartOf, Runtime};
use madops_base::secrets::{PutSecret, secrets};
use madops_base::seams::engine::{ScheduledEventInput, cancel_events, schedule_event, take_due};
use madops_base::tenant::{Principal, TenantContext};
use madops_base::tool::{Surface, estimate_at};
use crate::tools::dispatch::text_later_answer;
use crate::assistant::agent::{OPEN_SKILL, Offer, RunAs, assistant_tenant, catalog_for, grant_for, offered_tools, run_as, spec_of};
use crate::assistant::cards::{CHOSEN, CardDraft, CardRules, DESCRIBE, card_summary, never_on_a_card, priced_by, words_asked, words_told};
use crate::assistant::history::{Past, keep, past};
use crate::assistant::prompt::{PromptParts, as_they_write, base64_bytes, links_as_text, system_prompt};
use crate::assistant::shapes::{ASSISTANT_CHAT_FILES_LIMIT_BYTES, ASSISTANT_FILE_LIMIT_BYTES, ASSISTANT_MAX_MODEL_CALLS, about_in, is_uuid_text, named_in, object_id_of};
use crate::assistant::turn::{AgentOf, Stopped, TurnOptions, TurnResult, for_person, run_turn, why_midway};
use crate::files::{given, project_files, readable, unreadable};
use crate::gateway::{CALL_KIND, PRICED_PER};
use crate::grounded_search::grounded_answer_id;
use crate::items::{AiPlace, Item, NewItem, SaveOptions, ai_place_of, card_input, create_item, delete_card_inputs, find_item, in_place, list_items, record_made, save_item, touch_item};
use crate::ports::{ModelFile, ModelMessage};
use crate::shapes::{js_trim, reply_estimate};
use crate::state::{hide_card, shown_input};
use crate::tools::connectors::connected_specs;
use crate::tools::gateway::GATEWAY_TOOL;
use crate::voice::voices::speech_voice;

pub const PREVIEW_ONLY_NOTE: &str = "Recommended if your business reads email or messages from people outside it: the assistant then sends nothing, not even one message, until the signed-in person confirms its preview card. It covers only the in-app assistant; a Send limit, when on, covers every agent.";

pub fn chat_out(c: &crate::items::Item, sub_account_id: Option<&str>) -> Value {
    json!({ "id": c.id, "title": c.data["title"], "projectId": c.data["projectId"], "subAccountId": sub_account_id, "via": c.data["via"], "updatedAt": c.updated_at })
}

pub fn card_out(c: &crate::items::Item) -> Value {
    let mut data = c.data.clone();
    hide_card(&mut data);
    json!({
        "id": c.id,
        "status": data["status"],
        "tool": data["tool"],
        "input": data["input"],
        "summary": data["summary"],
        "words": data["words"],
        "reason": data["reason"],
        "recordIds": data["recordIds"],
        "recipients": data["recipients"],
        "cost": data["cost"],
        "objectId": object_id_of(&data["result"]),
    })
}

async fn cards_out(ctx: &Ctx, cards: &[Item]) -> Vec<(Option<String>, Value)> {
    let open: Vec<&Item> = cards.iter().filter(|c| c.data["status"] == "open").rev().take(CARDS_DESCRIBED).collect();
    let told = if open.is_empty() {
        None
    } else {
        ctx.tools().call(DESCRIBE, words_asked(open.iter().map(|c| (c.id.as_str(), c.data["tool"].as_str().unwrap_or_default(), &c.data["input"])))).await.ok()
    };
    cards
        .iter()
        .map(|c| {
            let mut out = card_out(c);
            let words = told.as_ref().map_or(Value::Null, |told| words_told(told, &c.id));
            if words.is_object() {
                out["words"] = words;
            }
            (c.data["messageId"].as_str().map(str::to_owned), out)
        })
        .collect()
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

fn skills_opened(tool_calls: &[Value]) -> Vec<Value> {
    tool_calls.iter().filter(|c| c["tool"] == OPEN_SKILL && c["ok"] == true).map(|c| c["result"]["name"].clone()).collect()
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
        if ctx.tools().call(ERASURE_READ, json!({ "id": id })).await?.answered_or(&[madops_base::error::ErrorCode::NotFound])?.is_some() {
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
pub const ACCOUNT_JOB_TOOL: &str = "assistant.account.jobs.step";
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

const SENT_LOST_MS: i64 = 150_000;
const LOST_MIDWAY: &str = "I was interrupted while making a change, so I can't tell whether it went through. Check the Activity log before you ask again.";
const UPDATED_MIDWAY: &str = "the app was updated while I worked. Ask me to go on.";
const CUT_OFF: &str = "This answer was cut off before it finished. What it did before that is in the Activity log: check there before you ask again.";

fn awaited(asked: &Item, messages: &[Item], now: i64) -> Option<(String, bool)> {
    let id = asked.text("answerId").filter(|id| !messages.iter().any(|m| m.id == *id))?;
    let since = madops_base::js::date_parse(&asked.created_at).unwrap_or(0);
    Some((id.to_owned(), now - since > SENT_LOST_MS))
}

const NOT_SENT: [&str; 6] = ["blocked", "failed", "undelivered", "bounced", "held", "skipped"];

fn sent_by(call: &Value) -> Option<Value> {
    if call["ok"] != Value::Bool(true) || call["sends"] != Value::Bool(true) {
        return None;
    }
    let result = &call["result"];
    let to: Vec<&str> = result["to"].as_array().map_or_else(|| result["to"].as_str().into_iter().collect(), |all| all.iter().filter_map(Value::as_str).collect());
    let stopped = result["status"].as_str().is_some_and(|s| NOT_SENT.contains(&s));
    let why = result["statusDetail"].as_str().filter(|d| !d.is_empty()).unwrap_or("It was not sent.");
    Some(json!({ "to": to, "problem": stopped.then_some(why) }))
}

fn repaired(calls: &[Value], at: usize, cards: &[&Value], taken: &mut HashSet<usize>) -> bool {
    let failed = &calls[at];
    let again = |n: &usize| calls[*n]["ok"] == true && calls[*n]["tool"] == failed["tool"] && (calls[*n]["by"].is_null() || calls[*n]["by"] != failed["by"]);
    let later: Vec<usize> = (at + 1..calls.len()).filter(again).collect();
    if later.iter().any(|n| calls[*n]["about"] == failed["about"]) || cards.iter().any(|card| card["tool"] == failed["tool"] && json!(about_in(&card["input"])) == failed["about"]) {
        return true;
    }
    let other = later.into_iter().find(|n| (calls[*n]["about"].is_null() || failed["about"].is_null()) && !taken.contains(n));
    other.is_some_and(|n| taken.insert(n))
}

fn steps_of(m: &Value, cards: &[&Value]) -> Vec<Value> {
    let calls = m["toolCalls"].as_array().map_or(&[][..], Vec::as_slice);
    let mut taken = HashSet::new();
    calls
        .iter()
        .enumerate()
        .map(|(at, c)| {
            let ok = c["ok"] == Value::Bool(true);
            json!({
                "tool": c["tool"],
                "ok": c["ok"],
                "error": c.get("error").and_then(|e| Some(for_person(c["tool"].as_str()?, e["code"].as_str()?, e["message"].as_str()?))),
                "entryId": c["entryId"],
                "objectId": if ok { object_id_of(c.get("result").unwrap_or(&Value::Null)) } else { None },
                "name": if ok { named_in(&c["result"]) } else { None },
                "kind": c["result"]["kind"].as_str().filter(|_| ok),
                "signInPage": c["result"]["signInPage"].as_str(),
                "repaired": !ok && repaired(calls, at, cards, &mut taken),
                "sent": sent_by(c),
            })
        })
        .collect()
}

fn stopped_after(said: &str) -> String {
    [said, "Stopped."].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n\n")
}

fn ended_early(ctx: &Ctx, why: &str, calls: &[Value], cards: &[&Value]) -> Result<String, Error> {
    const NAMED: usize = 10;
    let runtime = runtime_of(ctx)?;
    let mut done: Vec<(&str, Vec<Option<String>>)> = Vec::new();
    let mut failed = Vec::new();
    let mut taken = HashSet::new();
    for (at, call) in calls.iter().enumerate() {
        let name = call["tool"].as_str().unwrap_or_default();
        let Some(tool) = runtime.registry().get(name).filter(|t| t.action_class != ActionClass::Read && call["result"]["signInPage"].is_null()) else { continue };
        if call["ok"] == true {
            let made = named_in(&call["result"]);
            match done.iter_mut().find(|(title, _)| *title == tool.title) {
                Some((_, names)) => names.push(made),
                None => done.push((tool.title, vec![made])),
            }
        } else if !repaired(calls, at, cards, &mut taken) {
            let about = call["about"].as_str().filter(|about| !is_uuid_text(about)).map(|about| format!(" “{about}”")).unwrap_or_default();
            failed.push(format!("- {}{about}: {}", tool.title, for_person(name, call["error"]["code"].as_str().unwrap_or_default(), call["error"]["message"].as_str().unwrap_or_default())));
        }
    }
    let done: Vec<String> = done
        .iter()
        .map(|(title, names)| {
            let known: Vec<String> = names.iter().flatten().take(NAMED).map(|name| format!("“{name}”")).collect();
            let more = names.len() - known.len();
            let count = if names.len() > 1 { format!(" ({})", names.len()) } else { String::new() };
            match (known.is_empty(), more) {
                (true, _) => format!("- {title}{count}"),
                (false, 0) => format!("- {title}{count}: {}", known.join(", ")),
                (false, more) => format!("- {title}{count}: {} and {more} more", known.join(", ")),
            }
        })
        .collect();
    let part = |heading: &str, lines: Vec<String>| (!lines.is_empty()).then(|| format!("{heading}\n{}", lines.join("\n")));
    Ok([Some(why.to_owned()), part("Done before that:", done), part("Not done:", failed)].into_iter().flatten().collect::<Vec<_>>().join("\n\n"))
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
        "input": shown_input(&draft.tool, &draft.input),
        "summary": draft.summary,
        "reason": draft.reason,
        "words": draft.words,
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

async fn keep_input(ctx: &Ctx, card_id: &str, card: &mut Value, input: &Value) -> Result<(), Error> {
    if card["input"] != *input {
        let secret = PutSecret { purpose: card_input(card_id), value: madops_base::json::stringify(input), sub_account_id: None };
        card["keySecretId"] = json!(secrets::put(db_of(ctx)?, secret).await?);
    } else if let Some(card) = card.as_object_mut() {
        card.shift_remove("keySecretId");
    }
    Ok(())
}

async fn forget_input(ctx: &Ctx, card_id: &str, card: &mut Value) -> Result<(), Error> {
    delete_card_inputs(db_of(ctx)?, &ctx.tenant.account_id, card_id).await?;
    if let Some(card) = card.as_object_mut() {
        card.shift_remove("keySecretId");
    }
    hide_card(card);
    Ok(())
}

async fn input_of(ctx: &Ctx, card: &Item) -> Result<Option<Value>, Error> {
    let shown = &card.data["input"];
    Ok(match card.data["keySecretId"].as_str() {
        Some(id) => secrets::get(db_of(ctx)?, id, &card_input(&card.id)).await?.and_then(|input| serde_json::from_str(&input).ok()),
        None => (!madops_base::json::stringify(shown).contains(&format!("\"{HIDDEN}\""))).then(|| shown.clone()),
    })
}

const INPUT_GONE: &str = "What this card hides is no longer kept. Ask the assistant for a new card.";

fn with_hidden(given: &Value, shown: &Value, held: &Value) -> Value {
    match (given, shown, held) {
        _ if given == shown => held.clone(),
        (Value::Object(given), Value::Object(shown), Value::Object(held)) => {
            given.iter().map(|(key, value)| (key.clone(), with_hidden(value, shown.get(key).unwrap_or(&Value::Null), held.get(key).unwrap_or(&Value::Null)))).collect()
        }
        _ => given.clone(),
    }
}

async fn save_cards(ctx: &Ctx, chat_id: &str, message_id: &str, user_id: &str, drafts: &[CardDraft]) -> Result<Vec<Value>, Error> {
    let mut previews = Vec::new();
    for draft in drafts {
        let id = draft.id.clone();
        let mut data = card_value(draft, message_id);
        keep_input(ctx, &id, &mut data, &draft.input).await?;
        let card = create_item(
            ctx,
            NewItem { id: Some(id), kind: "preview", user_id: Some(user_id.to_owned()), parent_id: Some(chat_id.to_owned()), data, ..NewItem::default() },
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
            tool: Some(if ctx.tenant.sub_account_id.is_some() { JOB_TOOL } else { ACCOUNT_JOB_TOOL }.into()),
            ..ScheduledEventInput::new(job_key(message_id), JOB_EVENT, ctx.now() + if rescue { STEP_RESCUE_MS } else { 0 })
        },
    )
    .await?;
    Ok(())
}

const GO_ON: &str = "goOn";
const WAITED: &str = "waited";

async fn go_on(ctx: &Ctx, card: &Item) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let place = ai_place_of(&ctx.tenant);
    let (Some(chat_id), Some(message_id)) = (card.parent_id.as_deref(), card.text("messageId")) else { return Ok(()) };
    let Some(answer) = find_item(db, &place, "chat-message", message_id, true, false).await? else { return Ok(()) };
    let Some(job) = answer.data.get(GO_ON).filter(|job| job.is_object()) else { return Ok(()) };
    let cards = list_items(db, &place, "preview", "parent_id = $4", &[Param::from(chat_id)]).await?;
    let pressed = |status: &str| cards.iter().any(|c| c.text("messageId") == Some(message_id) && c.data["status"] == status);
    if pressed("open") || !pressed("confirmed") {
        return Ok(());
    }
    let history = list_items(db, &place, "chat-message", "parent_id = $4", &[Param::from(chat_id)]).await?;
    let Some(last) = history.last().filter(|m| m.data["role"] != "user" && m.data["status"] != "working") else { return Ok(()) };
    if past(db, &place, chat_id, &history).await?.cards_now(&cards, false).is_none() {
        return Ok(());
    }
    let mut job = madops_base::record::util::json_object(job);
    let hours = (ctx.now() - madops_base::js::date_parse(&last.updated_at).unwrap_or(ctx.now())) / 3_600_000;
    if hours > 0 {
        let ago = if hours < 48 { format!("{hours} h") } else { format!("{} days", hours / 24) };
        job.insert(WAITED.into(), json!(format!("{ago} went by since your last answer here, so what you read before then may have changed: read again what you are about to rely on.")));
    }
    let data = json!({ "role": "assistant", "text": "", "refusal": null, "spoken": false, "toolCalls": [], "files": [], "sources": [], "skills": [], "cost": null, "status": "working", "job": job });
    let next = create_item(ctx, NewItem { kind: "chat-message", user_id: answer.user_id.clone(), parent_id: answer.parent_id.clone(), data, ..NewItem::default() }, true).await?;
    plan_step(ctx, &next.id, false).await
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
    messages: Vec<ModelMessage>,
    spoken: bool,
    turn: TurnResult,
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
    business: Option<String>,
    project: Option<(String, String)>,
    memory: Vec<String>,
    skills: Vec<(String, String)>,
    past: Past,
    cards: Option<String>,
    preview_only: bool,
    own_specs: Vec<crate::ports::ModelToolSpec>,
    catalog: crate::assistant::agent::ToolCatalog,
    hard_deadline: Instant,
    stopped: Stopped,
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
    let auto = p.input.get("mode").and_then(Value::as_str) == Some("auto");
    let agent = if p.remote {
        AgentOf::Fixed(p.tenant.clone())
    } else {
        AgentOf::Lazy { tenant: p.tenant.clone(), user_id: p.user_id.clone(), asks_first: !auto, made: None, grant_id: None }
    };
    let context = p.input.get("context").filter(|c| c.is_object());
    let time_zone = context.and_then(|c| c.get("timeZone")?.as_str()).filter(|zone| madops_base::shared::wall_clock::is_time_zone(zone));
    let system = system_prompt(&PromptParts {
        brand: p.brand_name.clone(),
        business: p.business.clone(),
        user_id: p.user_id.clone(),
        project: p.project.clone(),
        skills: p.skills.clone(),
        memory: p.memory.clone(),
        time_zone: time_zone.map(str::to_owned),
    });
    let text = |file: &Value, key: &str| file[key].as_str().unwrap_or_default().to_owned();
    let files: Vec<ModelFile> = p.input.get("attachments").and_then(Value::as_array).into_iter().flatten().filter_map(|f| given(&text(f, "name"), &text(f, "contentType"), &text(f, "contentBase64"))).collect();
    let words = std::iter::once(as_they_write(p.now, time_zone, context, &files, p.remote, auto)).chain(p.cards).chain([said.clone()]).collect::<Vec<_>>().join("\n\n");
    let asked = ModelMessage { files, ..ModelMessage::new("user", words) };
    let mut offered = Offer::new(offered_tools(&p.catalog, !p.skills.is_empty(), p.project.is_some() || !p.skills.is_empty()), p.own_specs.clone());
    offered.reopen(&p.catalog, &p.past.messages);
    let messages = std::iter::once(ModelMessage::new("system", system.clone())).chain(p.past.messages).chain([asked.clone()]).collect();
    let rules = CardRules {
        remote: p.remote,
        preview_only: p.preview_only,
        auto: Some(auto),
    };
    let turn_id = new_id();
    let pro = p.input.get("largerModel") == Some(&Value::Bool(true));
    let web_panel = p.surface == Surface::Web && !p.remote;
    let open_record_id = context.and_then(|c| c.get("recordId")).and_then(Value::as_str).map(str::to_owned);
    let mut o = TurnOptions {
        runtime: p.runtime.clone(),
        tools: tools.clone(),
        agent,
        rules: rules.clone(),
        web_panel,
        messages,
        files: Vec::new(),
        offered,
        catalog: p.catalog.clone(),
        own: p.own_specs.iter().map(|s| s.name.clone()).collect(),
        max_calls: ASSISTANT_MAX_MODEL_CALLS,
        deadline: Instant::now() + Duration::from_millis(INLINE_MS),
        hard_deadline: Some(p.hard_deadline),
        stopped: Some(p.stopped.clone()),
        tier: pro.then(|| "pro".to_owned()),
        untrusted: p.past.untrusted,
        turn_id: turn_id.clone(),
        open_record_id: open_record_id.clone(),
    };
    let mut turn = run_turn(&mut o).await?;
    turn.text = links_as_text(&turn.text);
    let mut job = None;
    if turn.unfinished || !turn.cards.is_empty() {
        let _ = tokio::time::timeout(Duration::from_millis(3_000), o.agent.get(&tools)).await;
        let mut data = madops_base::record::util::json_object(&json!({
            "system": system,
            "files": o.files,
            "offered": o.offered.names(),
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
        data.insert("timeZone".into(), json!(time_zone));
        data.insert("openRecordId".into(), json!(open_record_id));
        job = Some(data);
    }
    let mut speech = Value::Null;
    if audio.is_some() && !turn.text.is_empty() {
        let mut say = json!({ "feature": "assistant", "kind": "speech", "messages": [{ "role": "user", "content": turn.text }] });
        if let Some(voice) = speech_voice(&format!("{said} {}", turn.text)).await {
            say["voice"] = json!(voice);
        }
        let spoken = tools.call(GATEWAY_TOOL, say).await;
        if let Ok(CallResult::Ok { data, .. }) = spoken {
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
    let messages = std::iter::once(asked).chain(std::mem::take(&mut turn.messages)).collect();
    Ok(Done { said, messages, spoken: audio.is_some(), turn, speech, job })
}

async fn question_sent_with(db: &Db, place: &AiPlace, user_id: &str, id: &str, now: i64) -> Result<Option<Item>, Error> {
    let since = madops_base::json::iso_ms(now - 86_400_000);
    let kept = list_items(
        db,
        place,
        "chat-message",
        "user_id = $4 AND created_at > $6::timestamptz AND (data->>'sentWith' = $5 OR data->>'answerId' = $5)",
        &[Param::from(user_id), Param::from(id), Param::from(since.as_str())],
    )
    .await?;
    Ok(kept.into_iter().next_back())
}

async fn chat_begun_with(db: &Db, place: &AiPlace, user_id: &str, sent: &Value, now: i64) -> Result<Option<Item>, Error> {
    for id in sent.as_array().into_iter().flatten().rev().filter_map(Value::as_str) {
        let asked = question_sent_with(db, place, user_id, id, now).await?;
        if let Some(chat_id) = asked.and_then(|a| a.parent_id) {
            return find_item(db, place, "chat", &chat_id, false, false).await;
        }
    }
    Ok(None)
}

fn never_asked(ctx: &Ctx, place: &AiPlace, asked: &Item, new_chat: Option<&Item>, error: &Error) -> Error {
    let (place, asked_id, chat_id) = (place.clone(), asked.id.clone(), new_chat.map(|c| c.id.clone()));
    ctx.keep(Box::new(move |tx: Db| {
        Box::pin(async move {
            let here = in_place(1);
            tx.query(&format!("DELETE FROM ai_items WHERE {here} AND account_id = $2 AND id = $3"), madops_base::params![place.sub_account_id.clone(), &place.account_id, &asked_id]).await?;
            if let Some(chat_id) = chat_id {
                tx.query(
                    &format!("DELETE FROM ai_items c WHERE {here} AND c.account_id = $2 AND c.id = $3 AND NOT EXISTS (SELECT 1 FROM ai_items m WHERE m.account_id = c.account_id AND m.parent_id = c.id)"),
                    madops_base::params![place.sub_account_id.clone(), &place.account_id, &chat_id],
                )
                .await?;
            }
            Ok(())
        })
    }));
    match error.as_tool() {
        Some(body) => body.clone().not_delivered().into(),
        None => {
            crate::report_failure("ai", "ai.assistant (send)", &error.to_string());
            ToolError::internal("Something went wrong on our side, so nothing was done. Try again.").not_delivered().into()
        }
    }
}

async fn assistant_messages_send(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let hard_deadline = Instant::now() + Duration::from_millis(REQUEST_HARD_MS);
    for (i, file) in input.get("attachments").and_then(Value::as_array).into_iter().flatten().enumerate() {
        if base64_bytes(file["contentBase64"].as_str().unwrap_or_default()) > ASSISTANT_FILE_LIMIT_BYTES {
            return Err(invalid(format!("attachments.{i}"), format!("{} is above the 25 MB limit for a file the assistant reads.", file["name"].as_str().unwrap_or_default())).into());
        }
        let name = file["name"].as_str().unwrap_or_default();
        if !readable(name, file["contentType"].as_str().unwrap_or_default()) {
            return Err(invalid(format!("attachments.{i}"), unreadable(name)).into());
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
        return Err(invalid("largerModel", "Only a User, on their own message, may ask for more thinking.").into());
    }
    let Some(user_id) = acting_user(&ctx.tenant) else {
        return Err(forbidden("Only a signed-in User, or the in-app assistant acting for one, asks the assistant.", None).into());
    };
    let runtime = runtime_of(&ctx)?;

    let chat_id = input.get("chatId").and_then(Value::as_str);
    let chat = match chat_id {
        None => chat_begun_with(db, &place, &user_id, &input["after"], ctx.now()).await?,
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
    let cards = match &chat {
        Some(chat) => list_items(db, &place, "preview", "parent_id = $4", &[Param::from(chat.id.as_str())]).await?,
        None => Vec::new(),
    };
    let past = match &chat {
        Some(chat) => past(db, &place, &chat.id, &history).await?,
        None => Past::default(),
    };
    let sent: f64 = input.get("attachments").and_then(Value::as_array).into_iter().flatten().map(|f| base64_bytes(f["contentBase64"].as_str().unwrap_or_default())).sum();
    if sent > 0.0 && past.file_bytes() + sent > ASSISTANT_CHAT_FILES_LIMIT_BYTES {
        return Err(invalid("attachments", "This chat already holds as many files as the assistant can read in one chat, 50 MB. Start a new chat for these.").into());
    }
    let settings = settings_of(db, &place, false).await?.map(|s| s.data);
    let preview_only = settings.as_ref().and_then(|s| s.get("previewOnly")).and_then(Value::as_bool).unwrap_or(false)
        || settings.as_ref().and_then(|s| s.get("previewOnlyUsers")).and_then(Value::as_array).is_some_and(|u| u.iter().any(|u| u.as_str() == Some(user_id.as_str())));
    let memory: Vec<String> = if memory_enabled(db, &place, &user_id).await? {
        memory_of(&ctx, &user_id, None).await?.iter().map(|m| m.data["text"].as_str().unwrap_or_default().to_owned()).collect()
    } else {
        Vec::new()
    };
    let project = match &project {
        None => None,
        Some(p) => {
            let files = project_files(&ctx.tools(), &p.data["fileIds"]).await?;
            let instructions = p.data["instructions"].as_str().filter(|i| !i.is_empty()).map(str::to_owned);
            Some((p.name.clone().unwrap_or_default(), instructions.into_iter().chain(files).collect::<Vec<_>>().join("\n\n")))
        }
    };
    let theme = ctx.tools().call("brands.theme.get", json!({})).await?;
    let brand_name = match &theme {
        CallResult::Ok { data, .. } => data["name"].as_str().unwrap_or_default().to_owned(),
        CallResult::Err(_) => "this app".to_owned(),
    };
    let business = if place.sub_account_id.is_some() { Some(crate::agents::runtime::business_name(&ctx).await?).filter(|name| !name.is_empty()) } else { None };
    let skills: Vec<(String, String)> = skills_for(db, &place, &user_id).await?.iter().map(|s| (s.id.clone(), s.name.clone().unwrap_or_default())).collect();
    let own_specs = match &place.sub_account_id {
        None => Vec::new(),
        Some(_) => connected_specs(db, &AiPlace::from(&place_of(&ctx.tenant)?), &json!({ "kind": "in-app-assistant" })).await?,
    };
    let services = ctx.services.clone();
    let catalog = catalog_for(&runtime, place.sub_account_id.is_none(), |module, action| {
        let services = services.clone();
        async move { services.may_do(&module, action).await }
    })
    .await?;

    let sent_with = ctx.operation_id.clone().unwrap_or_default();
    let before = if ctx.work_went_out() { question_sent_with(db, &place, &user_id, &sent_with, ctx.now()).await? } else { None };
    let title_of = |said: &str| crate::refusals::js_slice(if said.is_empty() { "New chat" } else { said }, 80);
    let kept_chat = match (&chat, before.as_ref().and_then(|b| b.parent_id.as_deref())) {
        (Some(chat), _) => {
            touch_item(&ctx, &chat.id).await?;
            chat.clone()
        }
        (None, Some(id)) => find_item(db, &place, "chat", id, false, false).await?.ok_or_else(not_found)?,
        (None, None) => {
            let via = if remote { input.get("via").and_then(Value::as_str).unwrap_or("sms") } else { "panel" };
            let data = json!({ "title": title_of(&typed), "projectId": project_id, "via": via });
            create_item(&ctx, NewItem { kind: "chat", user_id: Some(user_id.clone()), data, ..NewItem::default() }, true).await?
        }
    };
    let asked = match before {
        Some(before) => before,
        None => {
            let (asked_id, answer_id) = (new_id(), new_id());
            let data = json!({ "role": "user", "text": typed, "spoken": input.get("audio").is_some_and(|a| !a.is_null()), "toolCalls": [], "files": [], "skills": [], "cost": null, "sentWith": sent_with, "answerId": answer_id, "mode": if remote { "text" } else { input.get("mode").and_then(Value::as_str).unwrap_or("ask") } });
            create_item(&ctx, NewItem { id: Some(asked_id), kind: "chat-message", user_id: Some(user_id.clone()), parent_id: Some(kept_chat.id.clone()), data, ..NewItem::default() }, true).await?
        }
    };
    let database = ai.platform.database.clone();
    let (stop_account, stop_id) = (place.account_id.clone(), asked.id.clone());
    let stopped: Stopped = Arc::new(move |_| {
        let database = database.clone();
        let (account, id) = (stop_account.clone(), stop_id.clone());
        Box::pin(async move {
            database
                .system(|db| async move {
                    let row = one(&db, "SELECT data->'stopped' = 'true'::jsonb AS s FROM ai_items WHERE account_id = $1 AND id = $2", madops_base::params![&account, &id]).await?;
                    Ok(row.and_then(|r| r.bool("s")) == Some(true))
                })
                .await
        })
    });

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
        business,
        project,
        memory,
        skills,
        cards: past.cards_now(&cards, true),
        past,
        preview_only,
        own_specs,
        catalog,
        hard_deadline,
        stopped,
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
    let mut done = match (ran, outside) {
        (Some(Ok(done)), _) => done,
        (Some(Err(error)), _) => return Err(never_asked(&ctx, &place, &asked, chat.is_none().then_some(&kept_chat), &error)),
        (None, Err(error)) => return Err(error),
        (None, Ok(_)) => return Err(Error::other("assistant.messages.send: the answer neither ran nor came back")),
    };

    let mut asked = find_item(db_of(&ctx)?, &place, "chat-message", &asked.id, true, false).await?.ok_or_else(not_found)?;
    let stopped = asked.data["stopped"] == json!(true) || done.turn.halted;
    if stopped {
        done.turn.text = stopped_after(&done.turn.text);
    }
    let stopped = stopped || done.turn.cut;
    let working = done.turn.unfinished && !stopped;
    if stopped {
        done.job = None;
        let cards: Vec<Value> = done.turn.cards.iter().map(|card| card_value(card, "")).collect();
        done.turn.text = ended_early(&ctx, &done.turn.text, &done.turn.tool_calls, &cards.iter().collect::<Vec<_>>())?;
    }

    if let Some(job) = done.job.as_mut().filter(|j| j["grantId"] == "") {
        job.insert("grantId".into(), json!(grant_for(&ctx.tools(), &user_id, place.sub_account_id.as_deref(), input["mode"] != "auto").await?));
    }
    let quiet = || SaveOptions { quiet: true, ..SaveOptions::default() };
    if chat.is_none() {
        let mut data = madops_base::record::util::json_object(&kept_chat.data);
        data.insert("title".into(), json!(title_of(&done.said)));
        record_made(&ctx, &save_item(&ctx, &kept_chat, Value::Object(data), quiet()).await?);
    }
    let mut heard = madops_base::record::util::json_object(&asked.data);
    heard.insert("text".into(), json!(done.said));
    asked = save_item(&ctx, &asked, Value::Object(heard), quiet()).await?;
    record_made(&ctx, &asked);
    let mut answer_data = madops_base::record::util::json_object(&json!({
        "role": "assistant",
        "text": done.turn.text,
        "refusal": done.turn.refusal,
        "spoken": false,
        "toolCalls": done.turn.tool_calls,
        "files": done.turn.files,
        "skills": skills_opened(&done.turn.tool_calls),
        "cost": done.turn.cost,
    }));
    if stopped {
        answer_data.insert("status".into(), json!("stopped"));
    }
    if working {
        answer_data.insert("status".into(), json!("working"));
    }
    if let Some(job) = done.job {
        answer_data.insert(if working { "job" } else { GO_ON }.into(), Value::Object(job));
    }
    let answer = create_item(
        &ctx,
        NewItem { id: asked.text("answerId").map(str::to_owned), kind: "chat-message", user_id: Some(user_id.clone()), parent_id: Some(kept_chat.id.clone()), data: Value::Object(answer_data), ..NewItem::default() },
        working,
    )
    .await?;
    keep(&ctx, &answer, &done.messages, &done.turn.untrusted, &cards).await?;
    log_calls(&ctx, &answer.id, &done.turn.calls);
    let previews = save_cards(&ctx, &kept_chat.id, &answer.id, &user_id, &done.turn.cards).await?;
    if working {
        plan_step(&ctx, &answer.id, false).await?;
    }
    let fresh = find_item(db_of(&ctx)?, &place, "chat", &kept_chat.id, false, false).await?.unwrap_or(kept_chat);
    Ok(json!({
        "chat": chat_out(&fresh, place.sub_account_id.as_deref()),
        "asked": { "id": asked.id, "text": done.said, "spoken": done.spoken },
        "message": {
            "id": answer.id,
            "status": if stopped { "stopped" } else if working { "working" } else { "done" },
            "text": done.turn.text,
            "refusal": done.turn.refusal,
            "toolCalls": done.turn.tool_calls,
            "steps": steps_of(&answer.data, &previews.iter().collect::<Vec<_>>()),
            "previews": previews,
            "files": done.turn.files,
            "skills": skills_opened(&done.turn.tool_calls),
            "speech": done.speech,
            "cost": done.turn.cost,
        },
    }))
}

fn assistant_messages_send_estimate(_input: &Value, price: Option<&GuidePrice>) -> CostEstimate {
    estimate_at(price, &[(crate::gateway::TOKENS_ITEM, 1.0)], reply_estimate())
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
    let cards = list_items(db, &place, "preview", "user_id = $4 AND data->>'status' = 'open'", &[Param::from(user_id.as_str())]).await?;
    let out = |c: &Item| {
        let waiting = cards.iter().filter(|p| p.parent_id.as_deref() == Some(c.id.as_str()));
        let mut chat = madops_base::record::util::json_object(&chat_out(c, place.sub_account_id.as_deref()));
        chat.insert("waiting".into(), json!(waiting.map(|p| json!({ "id": p.id, "summary": p.data["summary"], "approvalId": p.data["approval"]["id"], "at": p.created_at })).collect::<Vec<_>>()));
        Value::Object(chat)
    };
    Ok(json!({ "chats": shown.iter().map(out).collect::<Vec<_>>() }))
}

async fn assistant_chats_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = ai_place_of(&ctx.tenant);
    let chat = find_item(db, &place, "chat", input["id"].as_str().unwrap_or_default(), false, false).await?;
    let Some(chat) = chat.filter(|c| c.user_id == acting_user(&ctx.tenant)) else { return Err(not_found().into()) };
    let messages = list_items(db, &place, "chat-message", "parent_id = $4", &[Param::from(chat.id.as_str())]).await?;
    let cards = list_items(db, &place, "preview", "parent_id = $4", &[Param::from(chat.id.as_str())]).await?;
    let ids: Vec<Vec<String>> = if ctx.surface == Surface::Web {
        messages.iter().map(|m| m.data["toolCalls"].as_array().into_iter().flatten().filter_map(grounded_answer_id).collect()).collect()
    } else {
        Vec::new()
    };
    let searches: Vec<String> = ids.concat();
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
    let cards = cards_out(&ctx, &cards).await;
    let shown: Vec<Value> = messages
        .iter()
        .enumerate()
        .flat_map(|(i, m)| {
            let mut entry = serde_json::Map::new();
            if let Some(ids) = ids.get(i).filter(|ids| !ids.is_empty()) {
                entry.insert("groundedAnswers".into(), ids.iter().map(|id| answers.get(id).cloned().unwrap_or(Value::Null)).collect());
            }
            entry.insert("id".into(), json!(m.id));
            entry.insert("role".into(), m.data["role"].clone());
            entry.insert("status".into(), status_of(&m.data));
            entry.insert("text".into(), m.data["text"].clone());
            entry.insert("refusal".into(), m.data["refusal"].clone());
            entry.insert("spoken".into(), m.data["spoken"].clone());
            entry.insert("at".into(), json!(m.created_at));
            let previews: Vec<&Value> = cards.iter().filter(|(of, _)| of.as_deref() == Some(m.id.as_str())).map(|(_, card)| card).collect();
            entry.insert("previews".into(), json!(previews));
            entry.insert("steps".into(), json!(steps_of(&m.data, &previews)));
            let waiting = awaited(m, &messages, ctx.now()).map(|(id, lost)| {
                json!({ "id": id, "role": "assistant", "status": if lost { "stopped" } else { "working" }, "text": if lost { CUT_OFF } else { "" }, "spoken": false, "at": m.created_at, "previews": [], "steps": [] })
            });
            std::iter::once(Value::Object(entry)).chain(waiting)
        })
        .collect();
    out.insert("messages".into(), json!(shown));
    Ok(Value::Object(out))
}

async fn assistant_models_list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let ai = crate::state::ai_of(&ctx)?;
    let priced = ai.gateway.text_prices(&ctx).await?;
    let prices = |p: &Option<crate::gateway::TokenPrices>| p.as_ref().map_or(Value::Null, |p| json!({ "input": p.input, "output": p.output }));
    Ok(json!({
        "perTokens": madops_base::json::num(PRICED_PER),
        "ownKey": priced.own_key,
        "models": [{ "key": "everyday", "model": priced.model, "prices": prices(&priced.everyday) }, { "key": "larger", "model": priced.larger.then_some(&priced.model), "prices": prices(&priced.everyday) }],
    }))
}

async fn card_for(ctx: &Ctx, id: &str) -> Result<Item, Error> {
    let card = find_item(db_of(ctx)?, &ai_place_of(&ctx.tenant), "preview", id, true, false).await?;
    card.filter(|c| c.user_id == acting_user(&ctx.tenant)).ok_or_else(|| not_found().into())
}

fn still_open(card: &Item) -> Result<(), Error> {
    if card.data["declined"] == true {
        return Err(invalid("id", DECLINED).into());
    }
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

const CHANGED_CARD: &str = "The card was changed before it was confirmed.";
const DECLINED: &str = "This card's request was declined, so nothing was done.";

async fn was_declined(runtime: &Runtime, agent: &TenantContext, approval_id: &str) -> bool {
    match run_as(runtime, agent, "approvals.get", json!({ "id": approval_id }), RunAs::default()).await {
        CallResult::Ok { data, .. } => data["status"] == "rejected" && data["decisionReason"] != CHANGED_CARD,
        CallResult::Err(_) => false,
    }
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
    let args = input_of(&ctx, &before).await?.ok_or_else(|| invalid("id", INPUT_GONE))?;
    let card_id = before.id.clone();
    let asked = before.data["approval"]["id"].as_str().map(str::to_owned);
    let sub = place.sub_account_id.clone();
    let ran = kept_answer(&ctx, move |tools| async move {
        let agent = assistant_tenant(&tenant, &grant_for(&tools, &user_id, sub.as_deref(), false).await?, &user_id, None);
        if let Some(asked) = &asked {
            if was_declined(&runtime, &agent, asked).await {
                return Ok(call_value(&CallResult::Err(ToolError::invalid(DECLINED))));
            }
        }
        let first = run_as(&runtime, &agent, &tool, args.clone(), RunAs { operation_id: Some(format!("card:{card_id}:run")), confirmed: true, ..RunAs::default() }).await;
        let approval = match &first {
            CallResult::Err(error) if error.code == ErrorCode::ApprovalRequired => error.approval.clone(),
            _ => None,
        };
        let Some(approval) = approval else { return Ok(call_value(&first)) };
        if let Some(asked) = asked.filter(|asked| *asked != approval.id) {
            tools.call("approvals.decide", json!({ "id": asked, "decision": "reject", "reason": CHANGED_CARD })).await?;
        }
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
    let mut next = card.data.clone();
    forget_input(&ctx, &card.id, &mut next).await?;
    let mut next = madops_base::record::util::json_object(&next);
    next.insert("status".into(), json!("confirmed"));
    next.insert("result".into(), data.clone());
    next.insert("entryIds".into(), json!(entry_ids));
    let saved = save_item(&ctx, &card, Value::Object(next), SaveOptions::default()).await?;
    go_on(&ctx, &saved).await?;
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
    let Some(args) = input_of(&ctx, &card).await? else { return Ok(none(INPUT_GONE)) };
    let approval_id = card.data["approval"]["id"].as_str().unwrap_or_default().to_owned();
    let card_id = card.id.clone();
    let ran = kept_answer(&ctx, move |_tools| async move {
        if was_declined(&runtime, &agent, &approval_id).await {
            return Ok(Value::Null);
        }
        let r = run_as(&runtime, &agent, &tool, args, RunAs { approval_id: Some(approval_id), operation_id: Some(format!("card:{card_id}:approved")), ..RunAs::default() }).await;
        Ok(call_value(&r))
    })
    .await?;
    if ran.is_null() {
        let now = find_item(db_of(&ctx)?, &place, "preview", &card.id, true, false).await?;
        if let Some(now) = now.filter(|n| n.data["status"] == "open") {
            let mut data = now.data.clone();
            hide_card(&mut data);
            data["status"] = json!("dismissed");
            data["declined"] = json!(true);
            go_on(&ctx, &save_item(&ctx, &now, data, SaveOptions::default()).await?).await?;
            return Ok(json!({ "ran": false, "reason": DECLINED }));
        }
        return Ok(none(DECLINED));
    }
    let (data, entry_id) = match call_of(&ran) {
        Ok(found) => found,
        Err(error) => return Ok(none(&format!("The card did not run: {}", error.message))),
    };
    let now = find_item(db_of(&ctx)?, &place, "preview", &card.id, true, false).await?;
    let Some(now) = now.filter(|n| n.data["status"] == "open") else { return Ok(none("The card was created or dismissed meanwhile.")) };
    let mut next = now.data.clone();
    forget_input(&ctx, &card.id, &mut next).await?;
    let mut next = madops_base::record::util::json_object(&next);
    next.insert("status".into(), json!("confirmed"));
    next.insert("result".into(), data);
    next.insert("entryIds".into(), json!(entry_id.into_iter().collect::<Vec<_>>()));
    go_on(&ctx, &save_item(&ctx, &now, Value::Object(next), SaveOptions::default()).await?).await?;
    Ok(json!({ "ran": true, "reason": null }))
}

const CARDS_DESCRIBED: usize = 100;
const CARD_KEYS: [&str; 8] = ["selection", "id", "ids", "recordId", "recordIds", "contactId", "contactIds", "kind"];

async fn assistant_previews_edit(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let before = card_for(&ctx, input["id"].as_str().unwrap_or_default()).await?;
    still_open(&before)?;
    let runtime = runtime_of(&ctx)?;
    let Some(tool) = runtime.registry().get(before.data["tool"].as_str().unwrap_or_default()) else {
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
    let held = input_of(&ctx, &before).await?.ok_or_else(|| invalid("id", INPUT_GONE))?;
    let shown = shown_input(tool.name, &before.data["input"]);
    let mut next = madops_base::record::util::json_object(&held);
    for key in madops_base::js::js_keys(&changes) {
        next.insert(key.clone(), with_hidden(&changes[key], &shown[key], &held[key]));
    }
    let next = Value::Object(next);
    if let Some(why) = never_on_a_card(&tool, &next) {
        return Err(invalid("changes", why).into());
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
    let told = ctx.tools().call(DESCRIBE, words_asked([("card", tool.name, &next)].into_iter())).await?;
    let words = words_told(&told, "card");
    let summary = card_summary(&words, tool.title, before.data["reason"].as_str().unwrap_or_default());
    let quote = async |input: &Value| runtime.quote(tool.name, input, &ctx.tenant, true).await.ok().flatten();
    let cost = match (priced_by(&next), quote(&next).await) {
        (Some(ask), _) => ctx.tools().call(CHOSEN, ask).await?.data().map_or(Value::Null, |data| data["cost"].clone()),
        (_, Some(now)) if now.amount_micros == 0 && quote(&before.data["input"]).await.is_some_and(|c| c.amount_micros == 0) => before.data["cost"].clone(),
        (_, now) => json!(now),
    };
    let mut data = madops_base::record::util::json_object(&before.data);
    let mut changed = data.get("changed").and_then(Value::as_object).cloned().unwrap_or_default();
    changed.extend(changes.clone());
    data.insert("changed".into(), Value::Object(changed));
    data.insert("input".into(), shown_input(tool.name, &next));
    data.insert("cost".into(), cost);
    data.insert("summary".into(), json!(summary));
    data.insert("words".into(), words);
    if ["to", "cc", "bcc", "channel", "action"].iter().any(|key| changes.contains_key(*key)) {
        data.insert("recipients".into(), json!([]));
    }
    let mut data = Value::Object(data);
    if next != held || data["keySecretId"].is_null() {
        keep_input(&ctx, &before.id, &mut data, &next).await?;
    }
    let saved = save_item(&ctx, &before, data, SaveOptions::default()).await?;
    Ok(if saved == before { kept(&ctx, card_out(&saved)) } else { card_out(&saved) })
}

async fn assistant_previews_dismiss(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let before = card_for(&ctx, input["id"].as_str().unwrap_or_default()).await?;
    if before.data["status"] == "dismissed" {
        return Ok(kept(&ctx, card_out(&before)));
    }
    still_open(&before)?;
    let mut data = before.data.clone();
    hide_card(&mut data);
    data["status"] = json!("dismissed");
    let saved = save_item(&ctx, &before, data, SaveOptions::default()).await?;
    go_on(&ctx, &saved).await?;
    Ok(card_out(&saved))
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
    let id = input["id"].as_str().unwrap_or_default();
    let mut before = find_item(db, &place, "chat-message", id, true, false).await?;
    if before.is_none() {
        let asked = question_sent_with(db, &place, &acting_user(&ctx.tenant).unwrap_or_default(), id, ctx.now()).await?;
        let asked = match asked {
            None => None,
            Some(asked) => find_item(db, &place, "chat-message", &asked.id, true, false).await?,
        };
        let Some(asked) = asked else { return Err(not_found().into()) };
        let answer_id = asked.text("answerId").unwrap_or_default().to_owned();
        before = find_item(db, &place, "chat-message", &answer_id, true, false).await?;
        if before.is_none() {
            let out = json!({ "id": answer_id, "status": "stopped" });
            if asked.data["stopped"] == json!(true) {
                return Ok(kept(&ctx, out));
            }
            let mut data = madops_base::record::util::json_object(&asked.data);
            data.insert("stopped".into(), json!(true));
            save_item(&ctx, &asked, Value::Object(data), SaveOptions::default()).await?;
            return Ok(out);
        }
    }
    let Some(before) = before.filter(|b| b.user_id == acting_user(&ctx.tenant)) else { return Err(not_found().into()) };
    if before.data["status"] != "working" {
        return Ok(kept(&ctx, json!({ "id": before.id, "status": status_of(&before.data) })));
    }
    let mut data = settled(&before.data, true);
    let text = before.data["text"].as_str().filter(|text| !text.is_empty()).unwrap_or("Stopped.");
    data.insert("text".into(), json!(ended_early(&ctx, text, before.data["toolCalls"].as_array().map_or(&[][..], Vec::as_slice), &[])?));
    save_item(&ctx, &before, Value::Object(data), SaveOptions::default()).await?;
    cancel_events(db, &job_key(&before.id)).await?;
    Ok(json!({ "id": before.id, "status": "stopped" }))
}

struct AsAsker {
    runtime: Runtime,
    tenant: TenantContext,
    part_of: PartOf,
}

#[async_trait::async_trait]
impl ToolCaller for AsAsker {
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
    let mut refusal: Option<String> = None;
    let mut cards: Vec<Item> = Vec::new();
    let mut news: Option<ModelMessage> = None;
    let mut failure: Option<String> = match &user {
        Some((_, false)) if job["acting"] == json!(true) => Some(LOST_MIDWAY.into()),
        Some((_, false)) if !job["messages"].is_null() => Some(UPDATED_MIDWAY.into()),
        Some((_, false)) => None,
        _ => Some("the User who asked no longer works here.".into()),
    };
    let remote = job["rules"]["remote"] == json!(true);
    let grant_id = job["grantId"].as_str().unwrap_or_default().to_owned();
    let mut job = madops_base::record::util::json_object(&job);
    if let (None, Some((version, _))) = (&failure, &user) {
        let mut base = ctx.tenant.clone();
        if let Some(brand) = job.get("brandId").and_then(Value::as_str) {
            base.brand_id = Some(brand.to_owned());
        }
        let agent = assistant_tenant(&base, &grant_id, &user_id, Some(madops_base::shared::js::number(version) as i64));
        let catalog = catalog_for(&runtime, place.sub_account_id.is_none(), |_, _| async { Ok(true) }).await?;
        let own_specs = match &place.sub_account_id {
            None => Vec::new(),
            Some(_) => connected_specs(db, &AiPlace::from(&place_of(&ctx.tenant)?), &json!({ "kind": "in-app-assistant" })).await?,
        };
        let still = job.get("offered").and_then(Value::as_array).into_iter().flatten().filter_map(|name| catalog.get(name.as_str()?));
        let offered = Offer::new(still.map(|tool| spec_of(&tool)).collect(), own_specs.clone());
        let asker = if remote { agent.principal.clone() } else { Principal::new(PrincipalKind::User, user_id.clone()) };
        let as_asker = TenantContext { principal: asker, ..agent.clone() };
        let part_of = match job.get("request").filter(|r| r.is_object()) {
            Some(r) => PartOf { tool: r["tool"].as_str().unwrap_or_default().to_owned(), entry_id: r["entryId"].as_str().unwrap_or_default().to_owned() },
            None => PartOf { tool: SEND_TOOL.into(), entry_id: String::new() },
        };
        let tools = Caller(Arc::new(AsAsker { runtime: runtime.clone(), tenant: as_asker, part_of }));
        let database = ai.platform.database.clone();
        let (stop_account, stop_id) = (place.account_id.clone(), before.id.clone());
        let stopped: Stopped = Arc::new(move |acts| {
            let database = database.clone();
            let (account, id) = (stop_account.clone(), stop_id.clone());
            Box::pin(async move {
                database
                    .system(|db| async move {
                        let sql = if acts {
                            "UPDATE ai_items SET data = jsonb_set(data, '{job,acting}', 'true') WHERE account_id = $1 AND id = $2 AND data->>'status' = 'working' RETURNING id"
                        } else {
                            "SELECT id FROM ai_items WHERE account_id = $1 AND id = $2 AND data->>'status' = 'working'"
                        };
                        Ok(one(&db, sql, madops_base::params![&account, &id]).await?.is_none())
                    })
                    .await
            })
        });
        let rules: CardRules = serde_json::from_value(job.get("rules").cloned().unwrap_or(Value::Null)).unwrap_or_default();
        cards = list_items(db, &place, "preview", "parent_id = $4", &[Param::from(chat_id.as_str())]).await?;
        let mut history = list_items(db, &place, "chat-message", "parent_id = $4", &[Param::from(chat_id.as_str())]).await?;
        history.truncate(history.iter().position(|m| m.id == before.id).map_or(history.len(), |at| at + 1));
        let past = past(db, &place, &chat_id, &history).await?;
        let waited = job.shift_remove(WAITED).and_then(|said| Some(said.as_str()?.to_owned()));
        news = past.cards_now(&cards, false).map(|said| {
            let now = as_they_write(ctx.now(), job.get("timeZone").and_then(Value::as_str), None, &[], remote, job["rules"]["auto"] == json!(true));
            ModelMessage::new("user", [Some(now), waited, Some(said)].into_iter().flatten().collect::<Vec<_>>().join("\n\n"))
        });
        let system = ModelMessage::new("system", job.get("system").and_then(Value::as_str).unwrap_or_default());
        let messages = std::iter::once(system).chain(past.messages).chain(news.clone()).collect();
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
            deadline: Instant::now() + Duration::from_millis(STEP_MS),
            hard_deadline: None,
            stopped: Some(stopped),
            tier: job.get("tier").and_then(Value::as_str).map(str::to_owned),
            untrusted: past.untrusted,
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
                    job.insert("files".into(), json!(o.files));
                    job.insert("offered".into(), json!(o.offered.names()));
                }
                turn = Some(t);
            }
            Err(error) => match error.as_tool() {
                Some(tool_error) => (failure, refusal) = (Some(tool_error.message.clone()), tool_error.reason.clone()),
                None => return Err(error),
            },
        }
    }

    let now = find_item(db_of(&ctx)?, &place, "chat-message", &before.id, true, false).await?;
    let Some(now) = now else { return Ok(kept(&ctx, json!({ "messageId": message_id }))) };
    let halted = now.data["status"] == "stopped" || turn.as_ref().is_some_and(|t| t.halted);
    let going = !halted && failure.is_none() && turn.as_ref().is_some_and(|t| t.unfinished);
    let cut = halted || failure.is_some() || turn.as_ref().is_some_and(|t| t.cut);
    let said = match &failure {
        Some(failure) => format!("I could not go on: {}", why_midway(failure)),
        None => links_as_text(turn.as_ref().map_or("", |t| t.text.as_str())),
    };
    let mut data = settled(&now.data, false);
    data.insert("refusal".into(), json!(refusal.or_else(|| turn.as_ref().and_then(|t| t.refusal.clone()))));
    let mut tool_calls: Vec<Value> = now.data["toolCalls"].as_array().cloned().unwrap_or_default();
    let mut files: Vec<Value> = now.data["files"].as_array().cloned().unwrap_or_default();
    if let Some(t) = &turn {
        tool_calls.extend(t.tool_calls.iter().cloned());
        files.extend(t.files.iter().cloned());
    }
    let text = if going {
        now.data["text"].clone()
    } else if cut {
        let cards: Vec<Value> = turn.iter().flat_map(|t| &t.cards).map(|card| card_value(card, &now.id)).collect();
        json!(ended_early(&ctx, &if halted { stopped_after(&said) } else { said }, &tool_calls, &cards.iter().collect::<Vec<_>>())?)
    } else {
        json!(said)
    };
    data.insert("text".into(), text);
    data.insert("skills".into(), json!(skills_opened(&tool_calls)));
    data.insert("toolCalls".into(), json!(tool_calls));
    data.insert("files".into(), json!(files));
    data.insert("cost".into(), add_cost(&now.data["cost"], turn.as_ref().and_then(|t| t.cost.as_ref()).unwrap_or(&Value::Null)));
    let earlier = cards.iter().find(|card| card.text("messageId") == Some(now.id.as_str()));
    if going {
        data.insert("status".into(), json!("working"));
        data.insert("job".into(), Value::Object(job));
    } else if cut {
        data.insert("status".into(), json!("stopped"));
    } else if earlier.is_some() || turn.as_ref().is_some_and(|t| !t.cards.is_empty()) {
        data.insert(GO_ON.into(), Value::Object(job));
    }
    let logged = turn.as_ref().is_some_and(|t| !t.calls.is_empty());
    let saved = save_item(&ctx, &now, Value::Object(data), SaveOptions { quiet: logged, ..SaveOptions::default() }).await?;
    if !logged && saved == now {
        ctx.activity.keep();
    }
    if let Some(t) = &turn {
        let messages: Vec<ModelMessage> = news.into_iter().chain(t.messages.iter().cloned()).collect();
        if !messages.is_empty() {
            keep(&ctx, &now, &messages, &t.untrusted, &cards).await?;
        }
        log_calls(&ctx, &now.id, &t.calls);
        save_cards(&ctx, &chat_id, &now.id, &user_id, &t.cards).await?;
    }
    if going {
        plan_step(&ctx, &now.id, false).await?;
        return Ok(json!({ "messageId": message_id }));
    }
    cancel_events(db_of(&ctx)?, &job_key(&now.id)).await?;
    if let Some(card) = earlier {
        go_on(&ctx, card).await?;
    }
    if remote && !halted {
        let waiting = list_items(db_of(&ctx)?, &place, "preview", "parent_id = $4 AND data->>'messageId' = $5 AND data->>'status' = 'open'", &[Param::from(chat_id.as_str()), Param::from(now.id.as_str())]).await?;
        match text_later_answer(&ctx, &grant_id, &saved.data["text"], !waiting.is_empty()).await {
            Err(error) if error.as_tool().is_none() => return Err(error),
            _ => {}
        }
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
        ("words", z::object([("summary", z::string()), ("button", z::string()), ("note", z::string().nullable()), ("details", details_schema())]).nullable()),
        ("reason", z::string().nullable()),
        ("recordIds", z::array(z::uuid())),
        ("recipients", z::array(z::object([("name", z::string()), ("address", z::string())]))),
        ("cost", z::object([("amountMicros", z::int().gte(0)), ("currency", z::string().length(3)), ("description", z::string())]).nullable()),
        ("objectId", z::uuid().nullable().describe("What a confirmed card made or changed.")),
    ])
}

fn steps() -> Schema {
    let sent = z::object([("to", z::array(z::string())), ("problem", z::string().nullable())]);
    z::array(z::object([
        ("tool", z::string()),
        ("ok", z::boolean()),
        ("error", z::string().nullable()),
        ("entryId", z::uuid().nullable()),
        ("objectId", z::uuid().nullable().optional()),
        ("name", z::string().nullable().optional().describe("The name of what the step made or changed.")),
        ("kind", z::string().nullable().optional().describe("The kind of Record it made or changed.")),
        ("repaired", z::boolean().optional().describe("True for a refused step the assistant then got right.")),
        ("signInPage", z::string().nullable().optional().describe("The app's page where the User signs in to the network the step was about.")),
        ("sent", sent.nullable().optional().describe("For a step that sends to people: the addresses it went to, and why not when it was not sent.")),
    ]))
}

fn previews() -> Schema {
    z::array(previews_item())
}

fn assistant_settings_get_output_shape() -> Schema {
    z::object([("previewOnly", z::boolean()), ("previewOnlyUsers", z::array(z::uuid())), ("previewOnlyNote", z::string())])
}

fn assistant_messages_send_input() -> Schema {
    z::object([("chatId", z::uuid().optional()), ("after", z::array(z::uuid()).max(20).optional().describe("With no chatId: the operation ids of this new chat's earlier messages whose answers never arrived. The message joins the chat they began, or begins one when none of them did.")), ("projectId", z::uuid().optional()), ("text", z::string().max(100000).optional()), ("audio", z::object([("name", z::string().min(1).max(255)), ("contentType", z::string().min(1).max(255)), ("contentBase64", z::string())]).optional()), ("attachments", z::array(z::object([("name", z::string().min(1).max(255)), ("contentType", z::string().min(1).max(255)), ("contentBase64", z::string())])).max(10).optional()), ("context", z::object([("screen", z::string().max(200).optional()), ("recordId", z::uuid().optional()), ("timeZone", z::string().max(64).optional()), ("about", z::array(z::object([("kind", z::enumeration(&["form", "survey", "quiz", "site", "workflow", "record"]).describe("What kind of object: a form, survey or quiz, a site, a workflow or a Record.")), ("id", z::uuid()), ("part", z::string().regex(r#"^[A-Za-z0-9_.-]{1,80}$"#, None).optional().describe("The part of it picked: a form question's key, or heading, intro or button."))])).max(5).optional().describe("The objects the message is about, as the screen's chips name them: the model reads each through its tools before changing it."))]).optional()), ("mode", z::enumeration(&["auto", "ask"]).optional()), ("largerModel", z::boolean().optional().describe("True lets the model think longer over this one answer, and its long job if it becomes one: better on hard asks, slower, and it uses more tokens at the same price each. Leave it out unless the User picked it; the panel sends it with each message while the User keeps it picked.")), ("via", z::enumeration(&["panel", "sms", "whatsapp"]).optional())])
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
                ("refusal", z::string().nullable().optional().describe("Why the answer stopped short, as a code, when a refusal named one.")),
                (
                    "toolCalls",
                    z::array(z::object([
                        ("tool", z::string()),
                        ("ok", z::boolean()),
                        ("error", z::object([("code", z::string()), ("message", z::string())]).nullable()),
                        ("entryId", z::uuid().nullable()),
                        ("result", z::unknown()),
                        ("sends", z::boolean().optional().describe("True for a call that sends to people.")),
                    ])),
                ),
                ("steps", steps()),
                ("previews", previews()),
                ("files", z::array(z::object([("id", z::uuid()), ("name", z::string())]))),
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
    let waiting = z::object([("id", z::uuid()), ("summary", z::string()), ("approvalId", z::uuid().nullable()), ("at", z::string())]);
    z::object([("chats", z::array(chat().extend([("waiting", z::array(waiting).describe("Its preview cards still open, waiting for you to confirm or dismiss."))])))])
}

fn assistant_chats_list_tool() -> Tool {
    Tool {
        name: "assistant.chats.list",
        title: "List your assistant chats",
        description: "Your chats with the assistant in this Sub-account, newest first, or those of one project, each with its preview cards still waiting for you.",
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
                    "groundedAnswers",
                    z::array(z::object([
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
                    .nullable())
                    .optional(),
                ),
                ("id", z::uuid()),
                ("role", z::enumeration(&["user", "assistant"])),
                ("status", z::enumeration(&["done", "working", "stopped"])),
                ("text", z::string()),
                ("refusal", z::string().nullable().optional().describe("Why the answer stopped short, as a code, when a refusal named one.")),
                ("spoken", z::boolean()),
                ("at", z::string()),
                ("previews", previews()),
                ("steps", steps()),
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
        calls: Some(Calls::Only(vec![DESCRIBE])),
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
        description: "The models the assistant answers with here and what each costs, per million tokens read (input) and written (output), as this Sub-account is charged (its Account's price when the Account rebills AI): everyday, which answers unless asked otherwise, and larger, the same model thinking longer over one message when the User asks for it (largerModel on assistant.messages.send). One with no prices is not charged here (the Sub-account answers on its own model key); one with null input and output is, at a price this Sub-account does not read (an Account that rebills it, but not AI).",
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
        title: "Confirm what the assistant's card shows",
        description: "Confirming one of the assistant's preview cards: its tool runs as the assistant acting for you, on exactly the input and Records the card showed, with your rights, consent and the Wallet checked again now. A Sensitive action on the card is approved by this click. Answers the tool's own answer and the Activity log entry its change left. Once no card of that answer is open, the assistant goes on in the chat with what waited for them.",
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
        description: "The platform's own job: once a person approves the request an assistant's call filed (in the Approvals list, or anywhere else), runs the preview card waiting on it once, as the assistant acting for the card's person, with that approval: the run Create makes, under the same operation, so the two never both act. A request rejected closes the card; one expired or used elsewhere leaves it as it is.",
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
        when_paused: Some(WhenPaused::Drop),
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
        calls: Some(Calls::Only(vec![DESCRIBE, CHOSEN])),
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
        description: "Turns preview-only mode on or off for the whole Sub-account, or for one User. Recommended if your business reads email or messages from people outside it: the assistant then sends nothing, not even one message, until the signed-in person confirms its preview card. It covers only the in-app assistant; a Send limit, when on, covers every agent.",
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
    z::object([("id", z::uuid().describe("The answer's id; before assistant.messages.send has answered, the operation id it was sent with."))])
}

fn assistant_messages_stop_output() -> Schema {
    z::object([("id", z::uuid()), ("status", z::enumeration(&["done", "working", "stopped"]))])
}

fn assistant_messages_stop_tool() -> Tool {
    Tool {
        name: "assistant.messages.stop",
        title: "Stop the assistant",
        description: "Stops an answer of yours the assistant is still working on, from the moment you ask: it makes no further model call or change. What it did so far stays, and is undone through each change's own Activity log entry.",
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
        name: JOB_TOOL,
        title: "Go on with a long assistant answer",
        description: "For the engine's timers only: goes on for a short while with an in-app assistant answer that outran its request, as the in-app assistant acting for its User, saving what it did to the answer, then plans its next step, until the answer is done or its User stops it. The answer to a question asked by text is texted once it is done.",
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
        platform_calls: vec!["channel-accounts.list", "phone.sms.estimate"],
        calls: Some(Calls::Any),
        handler: handler(assistant_jobs_step),
        ..Tool::default()
    }
}

fn assistant_account_jobs_step_tool() -> Tool {
    Tool {
        name: ACCOUNT_JOB_TOOL,
        title: "Go on with a long assistant answer at Account level",
        description: "For the engine's timers only: goes on for a short while with an in-app assistant answer that outran its request, in a chat outside any Sub-account, then plans its next step, until the answer is done or its User stops it.",
        scope: ToolScope::Account,
        platform_calls: Vec::new(),
        ..assistant_jobs_step_tool()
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
        assistant_account_jobs_step_tool(),
    ]
}
