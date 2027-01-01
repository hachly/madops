// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, ToolScope, UndoRule, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};
use std::sync::LazyLock;
use madops_base::context::{CallResult, kept};
use madops_base::db::{Db, Param};
use madops_base::ids::new_id;
use madops_base::js::{date_parse, js_keys};
use madops_base::json::{iso_ms, normalize_numbers, stringify};
use madops_base::kit::not_by_a_person;
use madops_base::record::asked::unseen_ids;
use madops_base::record::attachments::{CreatedBy, FilePut, OwnedFile, add_owned_file};
use madops_base::record::csv::to_csv;
use madops_base::record::exports::{ExportFound, ExportHolds, FindExport, HeldKeys, MadeBy, holds_json, read_holds};
use madops_base::record::{Place, acting_user, contact_sight, db_of, invalid, may_do, not_found, one, place_of, reads_contacts, rows};
use madops_base::shared::hidden_addresses::{hidden_addresses, hides_any, unseen_addresses};
use madops_base::shared::js::{number, to_lower};
use madops_base::shared::money_text::written_micros;
use serde_json::Map;
use crate::agents::definition::read_definition;
use crate::agents::runtime::call_summary_id;
use crate::agents::store::{ids_of, load_agent};
use crate::items::{AiPlace, Item, LOG_EXPORT, NewItem, SaveOptions, ai_place_of, create_item, find_item, list_items, save_item};
use crate::state::shown_input;
use crate::refusals::js_slice;
use crate::shapes::js_trim;
use crate::voice::parts::{minute_prices, money};

pub const CALL_TRANSCRIPT: &str = "calls.transcript.get";

pub type LogRow = Map<String, Value>;

pub fn call_did(calls: &[Value]) -> (Option<String>, Vec<String>) {
    let mut booking_id: Option<String> = None;
    let mut fields: Vec<String> = Vec::new();
    let mut add = |f: String| {
        if !fields.contains(&f) {
            fields.push(f);
        }
    };
    for c in calls {
        if c["outcome"] != "done" {
            continue;
        }
        if c["tool"] == "calendars.bookings.create" {
            if let Some(id) = c["result"].get("id").and_then(Value::as_str) {
                booking_id = Some(id.to_owned());
            }
        }
        if c["tool"] == "contacts.update" {
            if let Some(input) = c["input"].as_object() {
                for key in js_keys(input) {
                    let value = &input[key];
                    if key == "id" || key == "version" {
                        continue;
                    }
                    if key == "fields" && (value.is_object() || value.is_array()) {
                        match value {
                            Value::Object(m) => js_keys(m).into_iter().for_each(|k| add(format!("fields.{k}"))),
                            Value::Array(list) => (0..list.len()).for_each(|i| add(format!("fields.{i}"))),
                            _ => {}
                        }
                    } else {
                        add(key.clone());
                    }
                }
            }
        }
    }
    (booking_id, fields)
}

fn time_of(at: &Value) -> f64 {
    at.as_str().and_then(date_parse).map_or(f64::NAN, |t| t as f64)
}

pub fn log_out(row: &LogRow) -> Value {
    let mut transcript: Vec<Value> = row.get("transcript").and_then(Value::as_array).cloned().unwrap_or_default();
    transcript.sort_by(|x, y| {
        let d = time_of(&x["at"]) - time_of(&y["at"]);
        if d < 0.0 {
            std::cmp::Ordering::Less
        } else if d > 0.0 {
            std::cmp::Ordering::Greater
        } else {
            std::cmp::Ordering::Equal
        }
    });
    let calls: Vec<Value> = row
        .get("tool_calls")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|c| {
            let mut out = Map::new();
            out.insert("tool".into(), c.get("tool").cloned().unwrap_or(Value::Null));
            out.insert("input".into(), c.get("input").map_or(Value::Null, |input| shown_input(c["tool"].as_str().unwrap_or_default(), input)));
            out.insert("outcome".into(), c.get("outcome").cloned().unwrap_or(Value::Null));
            out.insert("result".into(), c.get("result").cloned().unwrap_or(Value::Null));
            if let Some(e) = c.get("error") {
                out.insert("error".into(), e.clone());
            }
            Value::Object(out)
        })
        .collect();
    let field = |k: &str| row.get(k).cloned().unwrap_or(Value::Null);
    let mut out = Map::new();
    out.insert("id".into(), field("id"));
    out.insert("agentId".into(), field("agent_id"));
    out.insert("kind".into(), field("kind"));
    out.insert("test".into(), field("test"));
    out.insert("contactId".into(), field("contact_id"));
    out.insert("conversationId".into(), field("conversation_id"));
    out.insert("callId".into(), field("call_id"));
    out.insert("version".into(), field("version"));
    out.insert("language".into(), field("language"));
    out.insert("startedAt".into(), field("started_at"));
    out.insert("endedAt".into(), field("ended_at"));
    out.insert("transcript".into(), Value::Array(transcript));
    out.insert("recording".into(), field("recording"));
    if row.get("heard").is_some_and(|h| !h.is_null()) {
        out.insert("heard".into(), field("heard"));
    }
    out.insert("summary".into(), field("summary"));
    out.insert("toolCalls".into(), Value::Array(calls));
    out.insert("knowledge".into(), field("knowledge"));
    out.insert("goals".into(), field("goals"));
    out.insert("handoffs".into(), field("handoffs"));
    out.insert("cost".into(), json!({ "amountMicros": number(row.get("cost_micros").and_then(Value::as_str).unwrap_or("0")), "currency": field("currency") }));
    out.insert("timeline".into(), row.get("timeline").filter(|t| !t.is_null()).cloned().unwrap_or_else(|| json!([])));
    normalize_numbers(Value::Object(out))
}

pub struct NewEntry<'a> {
    pub id: Option<String>,
    pub agent_id: &'a str,
    pub kind: &'a str,
    pub test: bool,
    pub contact_id: Option<String>,
    pub conversation_id: Option<String>,
    pub version: Option<i64>,
    pub at: i64,
}

pub async fn open_entry(db: &Db, place: &Place, e: NewEntry<'_>) -> Result<String, Error> {
    let id = e.id.clone().unwrap_or_else(new_id);
    db.query(
        "INSERT INTO ai_agent_log (sub_account_id, account_id, id, agent_id, kind, test, contact_id, conversation_id, version, started_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, to_timestamp($10 / 1000.0)) ON CONFLICT DO NOTHING",
        madops_base::params![&place.sub_account_id, &place.account_id, &id, e.agent_id, e.kind, e.test.to_string(), e.contact_id, e.conversation_id, e.version.map(|v| v.to_string()), e.at.to_string()],
    )
    .await?;
    Ok(id)
}

#[derive(Default)]
pub struct Append {
    pub transcript: Vec<Value>,
    pub tool_calls: Vec<Value>,
    pub knowledge: Vec<Value>,
    pub goals: Vec<Value>,
    pub handoffs: Vec<Value>,
    pub cost: Option<Value>,
    pub language: Option<String>,
    pub summary: Option<String>,
    pub rested_at: Option<i64>,
    pub timeline: Vec<Value>,
    pub ended: bool,
}

pub async fn append_entry(db: &Db, place: &Place, id: &str, mut add: Append) -> Result<bool, Error> {
    for call in &mut add.tool_calls {
        let shown = call["tool"].as_str().map(|tool| shown_input(tool, &call["input"]));
        if let Some(shown) = shown {
            call["input"] = shown;
        }
    }
    let micros = add.cost.as_ref().and_then(|c| c.get("amountMicros")).map_or_else(|| "0".to_owned(), |m| madops_base::json::stringify(m));
    let currency = add.cost.as_ref().and_then(|c| c.get("currency")).and_then(Value::as_str).map(str::to_owned);
    let updated = db.execute(
        "UPDATE ai_agent_log SET
        transcript = CASE WHEN erased THEN transcript ELSE transcript || $4::jsonb END,
        tool_calls = tool_calls || $5::jsonb,
        knowledge = knowledge || $6::jsonb,
        goals = goals || $7::jsonb,
        handoffs = handoffs || $8::jsonb,
        cost_micros = cost_micros + $9,
        currency = coalesce($10, currency),
        language = coalesce(language, $11),
        summary = CASE WHEN erased THEN summary ELSE coalesce($12, summary) END,
        rested_at = coalesce(to_timestamp($13 / 1000.0), rested_at),
        timeline = timeline || $14::jsonb,
        ended_at = CASE
          WHEN $15::boolean THEN coalesce((SELECT max((l ->> 'at')::timestamptz) FROM jsonb_array_elements(transcript || $4::jsonb) l), now())
          WHEN kind = 'conversation' AND jsonb_array_length($4::jsonb) > 0 THEN NULL
          ELSE ended_at END
      WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        madops_base::params![
            &place.sub_account_id,
            &place.account_id,
            id,
            stringify(&Value::Array(add.transcript)),
            stringify(&Value::Array(add.tool_calls)),
            stringify(&Value::Array(add.knowledge)),
            stringify(&Value::Array(add.goals)),
            stringify(&Value::Array(add.handoffs)),
            micros,
            currency,
            add.language,
            add.summary,
            add.rested_at.map(|r| r.to_string()),
            stringify(&Value::Array(add.timeline)),
            add.ended.to_string()
        ],
    )
    .await?;
    Ok(updated > 0)
}

pub async fn note_on_entry(db: &Db, place: &Place, id: &str, agent_id: &str, line: Value) -> Result<(), Error> {
    db.query(
        "UPDATE ai_agent_log SET timeline = timeline || $5::jsonb WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND agent_id = $4",
        madops_base::params![&place.sub_account_id, &place.account_id, id, agent_id, stringify(&json!([line]))],
    )
    .await?;
    Ok(())
}

static NOT_WORD: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"[^\p{L}\p{N}]+").expect("word pattern"));

pub async fn note_gap(db: &Db, place: &Place, agent_id: &str, question: &str, at: i64) -> Result<(), Error> {
    let text = js_slice(js_trim(question), 500);
    if text.is_empty() {
        return Ok(());
    }
    let lowered = to_lower(&text);
    let spaced = NOT_WORD.replace_all(&lowered, " ");
    let key = js_slice(js_trim(&spaced), 200);
    db.query(
        "INSERT INTO ai_agent_gaps (sub_account_id, account_id, agent_id, question_key, question, asked_at) VALUES ($1, $2, $3, $4, $5, to_timestamp($6 / 1000.0))
     ON CONFLICT (sub_account_id, account_id, agent_id, question_key) DO UPDATE SET count = ai_agent_gaps.count + 1, asked_at = EXCLUDED.asked_at",
        madops_base::params![&place.sub_account_id, &place.account_id, agent_id, key, text, at.to_string()],
    )
    .await?;
    Ok(())
}

async fn with_call_transcripts(ctx: &Ctx, found: Vec<LogRow>) -> Result<Vec<LogRow>, Error> {
    let place = place_of(&ctx.tenant)?;
    let mut out = Vec::new();
    for mut row in found {
        if row.get("kind").and_then(Value::as_str) != Some("call") || row.get("call_id").is_none_or(Value::is_null) || row.get("erased").and_then(Value::as_bool) == Some(true) {
            out.push(row);
            continue;
        }
        let id = row.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
        let spoken = one(
            db_of(ctx)?,
            "SELECT said, state <> 'ended' AS going, joined_at IS NULL AS away FROM ai_voice_calls WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            madops_base::params![&place.sub_account_id, &place.account_id, &id],
        )
        .await?;
        let started = row.get("started_at").cloned().unwrap_or(Value::Null);
        let is = |name: &str| spoken.as_ref().and_then(|row| row.bool(name)) == Some(true);
        if let Some(going) = spoken.as_ref().filter(|_| is("going")) {
            let lines: Vec<Value> = going.value("said").as_array().into_iter().flatten().map(|s| json!({ "at": started, "from": s["from"], "text": s["text"] })).collect();
            row.insert("transcript".into(), Value::Array(lines));
            out.push(row);
            continue;
        }
        if is("away") {
            row.insert("transcript".into(), json!([]));
            out.push(row);
            continue;
        }
        let call_id = row.get("call_id").cloned().unwrap_or(Value::Null);
        let segments = match ctx.tools().call(CALL_TRANSCRIPT, json!({ "callId": call_id })).await? {
            CallResult::Ok { data, .. } => data["segments"].as_array().cloned().unwrap_or_default(),
            CallResult::Err(_) => Vec::new(),
        };
        let start = started.as_str().and_then(date_parse).unwrap_or(0) as f64;
        let lines: Vec<Value> = segments
            .iter()
            .map(|s| {
                let at = start + s["atSecond"].as_f64().unwrap_or(f64::NAN) * 1000.0;
                let from = if s["speaker"] == "other" { json!("agent") } else { s["speaker"].clone() };
                json!({ "at": iso_ms(at as i64), "from": from, "text": s["text"] })
            })
            .collect();
        row.insert("transcript".into(), Value::Array(lines));
        out.push(row);
    }
    Ok(out)
}

async fn in_sight(ctx: &Ctx, found: Vec<LogRow>) -> Result<Vec<LogRow>, Error> {
    let place = place_of(&ctx.tenant)?;
    let ids: Vec<String> = found.iter().filter_map(|r| r.get("contact_id").and_then(Value::as_str).map(str::to_owned)).collect();
    let unseen = unseen_ids(ctx, &place, &ids).await?;
    let chats = may_do(ctx, &place, "conversations", RoleAction::View).await?;
    let hidden_fields = contact_sight(ctx, &place).await?.hidden_fields;
    let (hidden, hides) = (!hidden_fields.is_empty(), hides_any(&hidden_addresses(&hidden_fields)));
    let links = !not_by_a_person(ctx) && ctx.services.may_do("calendars", RoleAction::Edit).await?;
    Ok(found
        .into_iter()
        .filter(|row| chats || row.get("test").and_then(Value::as_bool) == Some(true))
        .filter(|row| row.get("contact_id").and_then(Value::as_str).is_none_or(|c| !unseen.contains(c)))
        .map(|mut row| {
            let calls: Vec<Value> = row
                .get("tool_calls")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|call| {
                    let mut call = call.clone();
                    if hidden {
                        call["input"] = Value::Null;
                        call["result"] = Value::Null;
                        call["error"] = Value::Null;
                    } else if !links && call["tool"] == "calendars.bookings.details-link" {
                        call["result"] = Value::Null;
                    }
                    call
                })
                .collect();
            row.insert("tool_calls".into(), Value::Array(calls));
            if hides {
                if let Some(Value::String(summary)) = row.get_mut("summary") {
                    *summary = unseen_addresses(summary);
                }
                for handoff in row.get_mut("handoffs").and_then(Value::as_array_mut).into_iter().flatten() {
                    if let Some(Value::String(why)) = handoff.get_mut("why") {
                        *why = unseen_addresses(why);
                    }
                }
            }
            for line in row.get_mut("timeline").and_then(Value::as_array_mut).into_iter().flatten().filter_map(Value::as_object_mut) {
                match line.get("kind").and_then(Value::as_str) {
                    Some("tool") if hidden => {
                        line.remove("error");
                    }
                    Some(kind @ ("error" | "warning")) if hides => {
                        let kind = kind.to_owned();
                        if let Some(Value::String(why)) = line.get_mut(&kind) {
                            *why = js_slice(&unseen_addresses(why), 500);
                        }
                    }
                    _ => {}
                }
            }
            if !links {
                if let Some(Value::Array(lines)) = row.get("timeline") {
                    let kept: Vec<Value> = lines.iter().filter(|l| l.get("link").is_none()).cloned().collect();
                    row.insert("timeline".into(), Value::Array(kept));
                }
            }
            row
        })
        .collect())
}

fn review_out(item: &Item) -> Value {
    json!({
        "id": item.id,
        "agentId": item.data["agentId"],
        "messageId": item.data["messageId"],
        "conversationId": item.data["conversationId"],
        "note": item.data["note"],
        "flaggedBy": item.data["flaggedBy"],
        "flaggedAt": item.updated_at,
    })
}

fn parse_int(text: &str) -> i64 {
    let t = js_trim(text);
    let (sign, rest) = match t.strip_prefix('-') {
        Some(r) => (-1, r),
        None => (1, t.strip_prefix('+').unwrap_or(t)),
    };
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse::<i64>().map_or(0, |n| sign * n)
}

async fn live_ai_agents_log_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let agent = load_agent(db, &place, input["id"].as_str().unwrap_or_default(), crate::gateway::DEFAULT_TEXT_MODEL, false, true).await?;
    let limit = input.get("limit").and_then(Value::as_f64).map_or(50, |l| l as i64);
    let offset = input.get("cursor").and_then(Value::as_str).map_or(0, |c| parse_int(c).max(0));
    let test = match input.get("test") {
        Some(Value::Bool(b)) => Some(*b),
        Some(Value::String(s)) => Some(s == "true"),
        _ => None,
    };
    let found: Vec<LogRow> = rows(
        db,
        "SELECT * FROM ai_agent_log WHERE sub_account_id = $1 AND account_id = $2 AND agent_id = $3
           AND ($4::uuid IS NULL OR contact_id = $4) AND ($5::boolean IS NULL OR test = $5)
         ORDER BY started_at DESC, id DESC LIMIT $6 OFFSET $7",
        madops_base::params![&place.sub_account_id, &place.account_id, &agent.id, input.get("contactId").and_then(Value::as_str), test.map(|t| t.to_string()), (limit + 1).to_string(), offset.to_string()],
    )
    .await?
    .iter()
    .map(row_map)
    .collect();
    let all_chats = !ctx.visibility.only_assigned && may_do(&ctx, &place, "conversations", RoleAction::View).await?;
    let gaps = rows(
        db,
        "SELECT question, asked_at, count FROM ai_agent_gaps WHERE $4::boolean AND sub_account_id = $1 AND account_id = $2 AND agent_id = $3 ORDER BY count DESC, asked_at DESC LIMIT 100",
        madops_base::params![&place.sub_account_id, &place.account_id, &agent.id, all_chats.to_string()],
    )
    .await?;
    let hides = ctx.tenant.principal.kind != PrincipalKind::Workflow && hides_any(&hidden_addresses(&contact_sight(&ctx, &place).await?.hidden_fields));
    let asked = |question: String| if hides { unseen_addresses(&question) } else { question };
    let model = agent.draft["model"].as_str().unwrap_or_default().to_owned();
    let live = match agent.live_version {
        None => agent.draft.clone(),
        Some(v) => {
            let stored = one(db, "SELECT definition FROM ai_agent_versions WHERE sub_account_id = $1 AND account_id = $2 AND agent_id = $3 AND version = $4", madops_base::params![&place.sub_account_id, &place.account_id, &agent.id, v.to_string()]).await?;
            read_definition(&stored.map_or(Value::Null, |r| r.value("definition")), &model)
        }
    };
    let base_ids: Vec<String> = ids_of(&live["knowledgeBaseIds"]);
    let bases = rows(
        db,
        "SELECT id, name FROM ai_knowledge_bases WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND deleted_at IS NULL ORDER BY name",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::array(&base_ids)],
    )
    .await?;
    let add_to: Vec<Value> = bases.iter().map(|b| json!({ "knowledgeBaseId": b.string("id"), "name": b.string("name") })).collect();
    let more = found.len() as i64 > limit;
    let page: Vec<LogRow> = found.into_iter().take(limit as usize).collect();
    let shown = with_call_transcripts(&ctx, in_sight(&ctx, page).await?).await?;
    let mut reviews = list_items(db, &ai_place_of(&ctx.tenant), "agent-review", "parent_id = $4", &[Param::from(agent.id.as_str())]).await?;
    reviews.reverse();
    Ok(json!({
        "entries": shown.iter().map(log_out).collect::<Vec<_>>(),
        "cursor": if more { json!((offset + limit).to_string()) } else { Value::Null },
        "knowledgeGaps": gaps.iter().map(|g| json!({ "question": asked(g.string("question")), "askedAt": g.value("asked_at"), "count": g.value("count"), "addTo": add_to })).collect::<Vec<_>>(),
        "reviews": reviews.iter().take(200).map(review_out).collect::<Vec<_>>(),
    }))
}

fn row_map(row: &madops_base::db::Row) -> LogRow {
    match row.to_json() {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

async fn live_ai_agents_log_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = one(db, "SELECT * FROM ai_agent_log WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", madops_base::params![&place.sub_account_id, &place.account_id, input["id"].as_str().unwrap_or_default()]).await?;
    let seen = match row {
        Some(r) => in_sight(&ctx, vec![row_map(&r)]).await?.into_iter().next(),
        None => None,
    };
    let Some(seen) = seen else { return Err(not_found().into()) };
    let shown = with_call_transcripts(&ctx, vec![seen.clone()]).await?.into_iter().next().unwrap_or(seen);
    let mut out = log_out(&shown);
    let call = one(db, "SELECT voice, item FROM ai_voice_calls WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND voice IS NOT NULL", madops_base::params![&place.sub_account_id, &place.account_id, out["id"].as_str().unwrap_or_default()]).await?;
    if let Some(call) = call {
        let (voice, item) = (call.value("voice"), call.string("item"));
        let mut ran: Map<String, Value> = voice.as_object().into_iter().flatten().filter(|(key, part)| !part.is_null() && !["liveModel", "legs"].contains(&key.as_str())).map(|(key, part)| (key.clone(), part.clone())).collect();
        ran.insert("pricePerMinute".into(), money(minute_prices(&ctx, std::slice::from_ref(&item)).await?.get(&item)));
        out["ran"] = Value::Object(ran);
    }
    Ok(out)
}

async fn contact_names(ctx: &Ctx, entries: &[LogRow]) -> Result<HashMap<String, String>, Error> {
    let ids: BTreeSet<&str> = entries.iter().filter_map(|r| r.get("contact_id").and_then(Value::as_str)).collect();
    let ids: Vec<&str> = ids.into_iter().collect();
    let reads = reads_contacts(ctx, &place_of(&ctx.tenant)?).await?;
    let mut names = HashMap::new();
    for some in ids.chunks(200) {
        let CallResult::Ok { data, .. } = ctx.tools().call("contacts.list", json!({ "ids": some, "limit": 200, "count": false })).await? else { continue };
        for c in data["contacts"].as_array().into_iter().flatten() {
            let name = [&c["firstName"], &c["lastName"]].iter().filter_map(|n| n.as_str()).collect::<Vec<_>>().join(" ");
            let said = [Some(js_trim(&name)), c["email"].as_str().filter(|_| reads), c["phone"].as_str().filter(|_| reads)].into_iter().flatten().find(|s| !s.is_empty());
            if let (Some(id), Some(said)) = (c["id"].as_str(), said) {
                names.insert(id.to_owned(), said.to_owned());
            }
        }
    }
    Ok(names)
}

async fn live_ai_agents_log_export(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let agent = load_agent(db, &place, input["id"].as_str().unwrap_or_default(), crate::gateway::DEFAULT_TEXT_MODEL, false, true).await?;
    let all: Vec<LogRow> = rows(db, "SELECT * FROM ai_agent_log WHERE sub_account_id = $1 AND account_id = $2 AND agent_id = $3 ORDER BY started_at", madops_base::params![&place.sub_account_id, &place.account_id, &agent.id]).await?.iter().map(row_map).collect();
    let found = with_call_transcripts(&ctx, in_sight(&ctx, all).await?).await?;
    let names = contact_names(&ctx, &found).await?;
    let registry = crate::state::ai_of(&ctx)?.platform.runtime().registry().clone();
    let words = |tool: &str| registry.get(tool).map_or_else(|| tool.to_owned(), |t| t.title.to_owned());
    let mut table: Vec<Vec<Value>> = vec![["Started", "Kind", "Test", "Contact", "Version", "Transcript", "Summary", "Tool calls", "Cost"].iter().map(|h| json!(h)).collect()];
    for r in &found {
        let s = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
        let transcript: Vec<String> = r.get("transcript").and_then(Value::as_array).into_iter().flatten().map(|t| format!("{}: {}", t["from"].as_str().unwrap_or_default(), t["text"].as_str().unwrap_or_default())).collect();
        let calls: Vec<String> = r.get("tool_calls").and_then(Value::as_array).into_iter().flatten().map(|c| format!("{} ({})", words(c["tool"].as_str().unwrap_or_default()), c["outcome"].as_str().unwrap_or_default())).collect();
        let version = r.get("version").filter(|v| !v.is_null()).map_or_else(String::new, madops_base::json::stringify);
        let micros = number(&s("cost_micros"));
        table.push(vec![
            json!(s("started_at")),
            json!(s("kind")),
            json!(if r.get("test").and_then(Value::as_bool) == Some(true) { "yes" } else { "no" }),
            json!(names.get(&s("contact_id")).cloned().unwrap_or_else(|| s("contact_id"))),
            json!(version),
            json!(transcript.join("\n")),
            json!(s("summary")),
            json!(calls.join(", ")),
            json!(format!("{} {}", written_micros(micros as i64, &s("currency")), s("currency"))),
        ]);
    }
    let csv = to_csv(&table);
    let by = CreatedBy { kind: ctx.tenant.principal.kind.as_str().to_owned(), id: ctx.tenant.principal.id.clone() };
    let mut held = ExportHolds::default();
    if ctx.visibility.hidden_fields.is_empty() {
        held.fields.insert("contact".to_owned(), HeldKeys::Every);
    }
    let mut views = Vec::new();
    if may_do(&ctx, &place, "conversations", RoleAction::View).await? {
        views.push("conversations".to_owned());
    }
    if reads_contacts(&ctx, &place).await? {
        views.push("contacts".to_owned());
    }
    held.views = Some(views);
    let data = json!({ "by": { "kind": by.kind, "id": by.id, "user": acting_user(&ctx.tenant) }, "holds": holds_json(&held) });
    let made = create_item(&ctx, NewItem { kind: LOG_EXPORT, data, parent_id: Some(agent.id.clone()), ..NewItem::default() }, false).await?;
    let store = ctx.services.seams().get::<dyn FilePut>()?;
    let name = format!("{} log.csv", agent.name);
    let file = add_owned_file(db, &place, store.as_ref(), OwnedFile { owner_kind: LOG_EXPORT, owner_id: &made.id, name: &name, content_type: "text/csv", content: csv.as_bytes(), created_by: by }).await?;
    Ok(json!({ "exportId": made.id, "status": "ready", "fileId": file.id }))
}

pub struct FindLogExport;

#[async_trait]
impl FindExport for FindLogExport {
    async fn find(&self, ctx: &Ctx, place: &Place, owner_id: &str) -> Result<Option<ExportFound>, Error> {
        let Some(made) = find_item(db_of(ctx)?, &AiPlace::from(place), LOG_EXPORT, owner_id, false, false).await? else { return Ok(None) };
        let by = |key: &str| made.data["by"][key].as_str().map(str::to_owned);
        Ok(Some(ExportFound { made_by: Some(MadeBy { kind: by("kind"), id: by("id"), for_user: by("user") }), holds: read_holds(&made.data["holds"]) }))
    }
}

async fn live_ai_agents_reviews_flag(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let message = match ctx.tools().call("conversations.messages.get", json!({ "id": input["messageId"] })).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(error) => return Err(error.into()),
    };
    if message["writtenByAi"] != true || message["author"]["kind"] != "live-ai-agent" {
        return Err(invalid("messageId", "This message was not written by a Live AI agent, so there is no agent to review it.").into());
    }
    let principal = &ctx.tenant.principal;
    let flagged_by = json!({ "kind": principal.kind.as_str(), "id": principal.on_behalf_of.clone().unwrap_or_else(|| principal.id.clone()) });
    let note = input.get("note").and_then(Value::as_str).filter(|n| !n.is_empty()).map_or(Value::Null, |n| json!(n));
    let agent_id = message["author"]["id"].as_str().unwrap_or_default().to_owned();
    let data = json!({ "agentId": agent_id, "messageId": message["id"], "conversationId": message["conversationId"], "note": note, "flaggedBy": flagged_by });
    let db = db_of(&ctx)?;
    let place = ai_place_of(&ctx.tenant);
    let mine = list_items(
        db,
        &place,
        "agent-review",
        "parent_id = $4 AND data->>'messageId' = $5 AND data->'flaggedBy'->>'id' = $6",
        &[Param::from(agent_id.as_str()), Param::from(message["id"].as_str().unwrap_or_default()), Param::from(flagged_by["id"].as_str().unwrap_or_default())],
    )
    .await?
    .into_iter()
    .next();
    let Some(mine) = mine else {
        let made = create_item(&ctx, NewItem { kind: "agent-review", data, user_id: None, parent_id: Some(agent_id), name: None, id: None, secret_hash: None }, false).await?;
        return Ok(review_out(&made));
    };
    let saved = save_item(&ctx, &mine, data, SaveOptions::default()).await?;
    if saved.version == mine.version && saved.updated_at == mine.updated_at {
        return Ok(kept(&ctx, review_out(&mine)));
    }
    Ok(review_out(&saved))
}

async fn live_ai_agents_calls_outcome(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = one(
        db,
        "SELECT * FROM ai_agent_log WHERE sub_account_id = $1 AND account_id = $2 AND kind = 'call' AND (NOT test OR $4::boolean) AND call_id = $3 ORDER BY started_at DESC LIMIT 1",
        madops_base::params![&place.sub_account_id, &place.account_id, input["callId"].as_str().unwrap_or_default(), (input.get("tests") == Some(&json!(true))).to_string()],
    )
    .await?;
    let Some(row) = row else { return Err(not_found().into()) };
    let workflow = ctx.tenant.principal.kind == PrincipalKind::Workflow;
    if !workflow && in_sight(&ctx, vec![row_map(&row)]).await?.is_empty() {
        return Err(not_found().into());
    }
    let hides = !workflow && hides_any(&hidden_addresses(&contact_sight(&ctx, &place).await?.hidden_fields));
    let calls = row.value("tool_calls").as_array().cloned().unwrap_or_default();
    let (booking_id, fields) = call_did(&calls);
    let summary = row.value("summary");
    let summary = if summary.is_null() && row.bool("erased") != Some(true) {
        let live = one(db, "SELECT said, direction FROM ai_voice_calls WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", madops_base::params![&place.sub_account_id, &place.account_id, row.string("id")]).await?;
        match live {
            Some(l) => call_summary(l.value("said").as_array().map_or(&[][..], Vec::as_slice), booking_id.as_deref(), false, &fields, l.str("direction").as_deref().unwrap_or("outbound")).map_or(Value::Null, Value::String),
            None => Value::Null,
        }
    } else {
        summary
    };
    let summary = if workflow && summary.is_string() {
        let sql = "SELECT data ->> 'before' AS before FROM ai_agent_work WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND data ? 'before'";
        one(db, sql, madops_base::params![&place.sub_account_id, &place.account_id, call_summary_id(&row.string("id"))]).await?.map_or(summary, |kept| kept.str("before").map_or(Value::Null, Value::String))
    } else {
        summary
    };
    let summary = match summary.as_str().filter(|_| hides) {
        Some(said) => json!(unseen_addresses(said)),
        None => summary,
    };
    Ok(json!({ "agentId": row.string("agent_id"), "logEntryId": row.string("id"), "endedAt": row.value("ended_at"), "bookingId": booking_id, "fieldsUpdated": fields, "summary": summary }))
}

pub fn call_summary(said: &[Value], booking_id: Option<&str>, tested: bool, fields_updated: &[String], direction: &str) -> Option<String> {
    let lines: Vec<&Value> = said.iter().filter(|l| !js_trim(l["text"].as_str().unwrap_or_default()).is_empty()).collect();
    if lines.is_empty() {
        return None;
    }
    let turns = lines.iter().enumerate().filter(|(i, l)| l["from"] == "contact" && (*i == 0 || lines[i - 1]["from"] != "contact")).count();
    let who = if direction == "inbound" { "The customer called" } else { "The agent called the customer" };
    let talked = if turns == 0 { format!("{who}; the customer said nothing.") } else { format!("{who}; the customer spoke {}.", if turns == 1 { "once".to_owned() } else { format!("{turns} times") }) };
    let booked = match (booking_id, tested) {
        (Some(_), _) => " An appointment was booked.",
        (None, true) => " It booked an appointment, which a test doesn't keep.",
        (None, false) => "",
    };
    let fields = if fields_updated.is_empty() { String::new() } else { format!(" Updated {}.", fields_updated.join(", ")) };
    Some(format!("{talked}{booked}{fields}"))
}

fn transcript_item() -> Schema {
    z::object([("at", z::bounded_instant()), ("from", z::enumeration(&["contact", "agent", "user"])), ("text", z::string())])
}

fn transcript() -> Schema {
    z::array(transcript_item())
}

fn recording() -> Schema {
    z::object([("fileId", z::uuid().nullable()), ("seconds", z::int())])
}

fn goals_item() -> Schema {
    z::object([("kind", z::string()), ("at", z::bounded_instant())])
}

fn goals() -> Schema {
    z::array(goals_item())
}

fn handoffs_item() -> Schema {
    z::object([("to", z::string()), ("at", z::bounded_instant()), ("why", z::string().optional())])
}

fn handoffs() -> Schema {
    z::array(handoffs_item())
}

fn timeline() -> Schema {
    z::array(crate::schemas::timeline_item())
}

fn entries_item() -> Schema {
    z::object([
        ("id", z::uuid()),
        ("agentId", z::uuid()),
        ("kind", z::enumeration(&["conversation", "call"])),
        ("test", z::boolean()),
        ("contactId", z::uuid().nullable()),
        ("conversationId", z::uuid().nullable()),
        ("callId", z::uuid().nullable()),
        ("version", z::int().nullable()),
        ("language", z::string().regex(r#"^[a-z]{2,3}(-[A-Za-z0-9]{2,8})*$"#, None).nullable()),
        ("startedAt", z::bounded_instant()),
        ("endedAt", z::bounded_instant().nullable()),
        ("transcript", transcript()),
        ("recording", recording().nullable()),
        ("heard", z::array(z::object([("from", z::enumeration(&["contact", "agent"])), ("text", z::string())])).optional()),
        ("summary", z::string().nullable()),
        (
            "toolCalls",
            z::array(z::object([
                ("tool", z::string()),
                ("input", z::unknown()),
                ("outcome", z::enumeration(&["done", "refused", "would-run"])),
                ("result", z::unknown()),
                ("error", z::object([("code", z::string()), ("message", z::string())]).nullable()),
            ])),
        ),
        ("knowledge", crate::schemas::knowledge()),
        ("goals", goals()),
        ("handoffs", handoffs()),
        ("cost", z::object([("amountMicros", z::int()), ("currency", z::string().length(3))])),
        ("timeline", timeline().default(json!([]))),
    ])
}

fn reviews_item() -> Schema {
    z::object([
        ("id", z::uuid()),
        ("agentId", z::uuid()),
        ("messageId", z::uuid()),
        ("conversationId", z::uuid()),
        ("note", z::string().nullable()),
        ("flaggedBy", z::object([("kind", z::string()), ("id", z::string())])),
        ("flaggedAt", z::bounded_instant()),
    ])
}

fn live_ai_agents_log_list_input() -> Schema {
    z::object([
        ("id", z::uuid()),
        ("contactId", z::uuid().optional()),
        ("test", z::union(vec![z::boolean(), z::enumeration(&["true", "false"]).transform(|v| Value::Bool(v == "true"))]).optional()),
        ("cursor", z::string().max(100).optional()),
        ("limit", z::coerce_number().int().gte(1).lte(200).optional()),
    ])
}

fn live_ai_agents_log_list_output() -> Schema {
    z::object([
        ("entries", z::array(entries_item())),
        ("cursor", z::string().nullable()),
        (
            "knowledgeGaps",
            z::array(z::object([
                ("question", z::string()),
                ("askedAt", z::bounded_instant()),
                ("count", z::int().gte(1)),
                ("addTo", z::array(z::object([("knowledgeBaseId", z::uuid()), ("name", z::string())]))),
            ])),
        ),
        ("reviews", z::array(reviews_item())),
    ])
}

fn live_ai_agents_log_list_tool() -> Tool {
    Tool {
        name: "live-ai-agents.log.list",
        title: "Read an AI agent's log",
        description: "An AI agent's log, newest first: each conversation or call it answered (or test it ran) with the version that answered, the transcript, its tool calls, the knowledge it used, goals reached, hand-offs and cost; and its knowledge gaps, the questions it could not answer, each with the knowledge bases an answer could go in.",
        input: live_ai_agents_log_list_input(),
        output: live_ai_agents_log_list_output(),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        includes: vec!["calls.transcript.get"],
        handler: handler(live_ai_agents_log_list),
        ..Tool::default()
    }
}

fn live_ai_agents_log_get_input() -> Schema {
    z::object([("id", z::uuid())])
}

fn live_ai_agents_log_get_output() -> Schema {
    let ran = crate::voice::tools::voice_tried().extend([("pricePerMinute", z::object([("amountMicros", z::number()), ("currency", z::string())]).nullable())]);
    entries_item().extend([("ran", ran.optional())])
}

fn live_ai_agents_log_get_tool() -> Tool {
    Tool {
        name: "live-ai-agents.log.get",
        title: "Read one entry of an AI agent's log",
        description: "One conversation, call or test an AI agent answered: the version, transcript, recording when kept, summary, tool calls, knowledge used, goals, hand-offs and cost; for a call also what it ran on (ran), as live-ai-agents.voice.set takes it, and what a minute of that costs.",
        input: live_ai_agents_log_get_input(),
        output: live_ai_agents_log_get_output(),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        includes: vec!["calls.transcript.get"],
        handler: handler(live_ai_agents_log_get),
        ..Tool::default()
    }
}

fn live_ai_agents_log_export_input() -> Schema {
    z::object([("id", z::uuid())])
}

fn live_ai_agents_log_export_output() -> Schema {
    z::object([("exportId", z::uuid()), ("status", z::enumeration(&["running", "ready"])), ("fileId", z::uuid().nullable())])
}

fn live_ai_agents_log_export_tool() -> Tool {
    Tool {
        name: "live-ai-agents.log.export",
        title: "Export an AI agent's log",
        description: "Writes an AI agent's whole log as a CSV file, which only the person it was made for opens, through records.files.link: each conversation, call or test with its version, transcript, summary, tool calls and cost. For an agent this is a bulk export, which a person approves.",
        input: live_ai_agents_log_export_input(),
        output: live_ai_agents_log_export_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_items", "owned_files"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "ai", action: RoleAction::Export },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        sensitive: Some(Sensitivity { kind: SensitiveKind::BulkExport, applies_to: None, agents_only: true, agents_at_run_time: false }),
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        includes: vec!["calls.transcript.get", "contacts.list"],
        handler: handler(live_ai_agents_log_export),
        ..Tool::default()
    }
}

fn live_ai_agents_reviews_flag_input() -> Schema {
    z::object([("messageId", z::uuid()), ("note", z::string().trim().max(2000).optional())])
}

fn live_ai_agents_reviews_flag_output() -> Schema {
    reviews_item()
}

fn live_ai_agents_reviews_flag_tool() -> Tool {
    Tool {
        name: "live-ai-agents.reviews.flag",
        title: "Flag an AI reply for its agent's review",
        description: "Adds a reply an AI agent wrote to that agent's review list, with a note saying what was wrong, for whoever looks after the agent (its log, live-ai-agents.log.list, shows the list). Anyone who sees the conversation may flag it; flagging the same reply again changes your note.",
        input: live_ai_agents_reviews_flag_input(),
        output: live_ai_agents_reviews_flag_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_items"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "conversations", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "messageId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "note": "The price it gave is out of date." })],
        includes: vec!["conversations.messages.get"],
        handler: handler(live_ai_agents_reviews_flag),
        ..Tool::default()
    }
}

fn live_ai_agents_calls_outcome_input() -> Schema {
    z::object([("callId", z::uuid()), ("tests", z::boolean().optional())])
}

fn live_ai_agents_calls_outcome_output() -> Schema {
    z::object([
        ("agentId", z::uuid()),
        ("logEntryId", z::uuid()),
        ("bookingId", z::uuid().nullable()),
        ("fieldsUpdated", z::array(z::string())),
        ("summary", z::string().nullable()),
        ("endedAt", z::bounded_instant().nullable()),
    ])
}

fn live_ai_agents_calls_outcome_tool() -> Tool {
    Tool {
        name: "live-ai-agents.calls.outcome",
        title: "Read what an AI call did",
        description: "What a Live AI agent did on one phone call (a workflow's AI call step reads it once the call ends): the agent, its log entry, the booking it made (the last one, if any), the Contact fields it changed, and the call's summary. Never the transcript. A call no agent took answers not found, and so does a test call from the builder unless tests is true (the call's own entry in a conversation asks for it, to open what was said).",
        input: live_ai_agents_calls_outcome_input(),
        output: live_ai_agents_calls_outcome_output(),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![PrincipalKind::Workflow, PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "callId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        handler: handler(live_ai_agents_calls_outcome),
        ..Tool::default()
    }
}

pub fn log_tools() -> Vec<Tool> {
    vec![live_ai_agents_log_list_tool(), live_ai_agents_log_get_tool(), live_ai_agents_log_export_tool(), live_ai_agents_reviews_flag_tool(), live_ai_agents_calls_outcome_tool()]
}
