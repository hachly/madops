// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::Ctx;
use madops_base::context::kept;
use madops_base::error::Error;
use madops_base::record::{changed, db_of, invalid};
use madops_base::seams::engine;
use madops_base::seams::engine::take_due;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, CostEstimate, GuidePrice, Permission, RoleAction, Spends, Tool, ToolScope, UndoRule, estimate_at, handler};

use crate::gateway::{AgentRef, CALL_KIND, EMBED_ITEM, GatewayAnswer, GatewayRequest, FLASH_ITEM, IMAGE_ITEM, SPEECH_ITEM, TOKENS_ITEM, TurnAsk, VIDEO_ITEM, video_seconds};
use crate::models::LEVELS;
use crate::ports::{ModelFile, ModelMessage, ModelToolSpec};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};
use madops_base::json::string_of as text_of;

pub const GATEWAY_TOOL: &str = "ai.gateway.call";

pub fn request_of(input: &Value) -> GatewayRequest {
    GatewayRequest {
        feature: text_of(input, "feature").unwrap_or_default(),
        kind: text_of(input, "kind"),
        messages: input["messages"]
            .as_array()
            .map(|m| m.iter().map(|m| ModelMessage { files: files_of(&m["files"]).unwrap_or_default(), ..ModelMessage::new(m["role"].as_str().unwrap_or_default(), m["content"].as_str().unwrap_or_default()) }).collect())
            .unwrap_or_default(),
        tools: input.get("tools").and_then(Value::as_array).map(|tools| {
            tools
                .iter()
                .map(|t| ModelToolSpec { name: t["name"].as_str().unwrap_or_default().to_owned(), description: text_of(t, "description"), input_schema: t.get("inputSchema").cloned() })
                .collect()
        }),
        files: files_of(&input["files"]),
        agent: input.get("agent").filter(|a| a.is_object()).map(|a| AgentRef {
            kind: a["kind"].as_str().unwrap_or_default().to_owned(),
            id: a["id"].as_str().unwrap_or_default().to_owned(),
            name: a["name"].as_str().unwrap_or_default().to_owned(),
        }),
        turn: input.get("turn").filter(|t| t.is_object()).map(|t| TurnAsk { id: t["id"].as_str().unwrap_or_default().to_owned(), max_calls: t["maxCalls"].as_i64().unwrap_or(1), hold: None }),
        tier: text_of(input, "tier"),
        model: text_of(input, "model"),
        cache_source: text_of(input, "cacheSource"),
        voice: text_of(input, "voice"),
        seconds: input.get("seconds").and_then(Value::as_f64),
        response_schema: input.get("responseSchema").cloned(),
        timeout_ms: input.get("timeoutMs").and_then(Value::as_i64),
        thinking: text_of(input, "thinking"),
        words: input["words"] == true,
    }
}

pub fn answer_value(answer: &GatewayAnswer) -> Value {
    json!({ "callId": answer.call_id, "reply": answer.reply.0, "usage": answer.usage.to_value() })
}

async fn ai_gateway_call(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let ai = crate::state::ai_of(&ctx)?;
    let request = request_of(&input);
    let answer = ai.gateway.call(&ctx, &request, false).await?;
    Ok(answer_value(&answer))
}

fn ai_gateway_call_estimate(input: &Value, price: Option<&GuidePrice>) -> CostEstimate {
    let kind = input.get("kind").and_then(Value::as_str);
    let ask: (&str, f64) = if kind == Some("video") {
        (VIDEO_ITEM, video_seconds(input.get("seconds").and_then(Value::as_f64)) as f64)
    } else if kind == Some("image") {
        (IMAGE_ITEM, 1.0)
    } else if kind == Some("embed") {
        (EMBED_ITEM, 1_000.0)
    } else if kind == Some("speech") {
        let messages = input["messages"].as_array().into_iter().flatten();
        (SPEECH_ITEM, messages.filter_map(|m| m["content"].as_str()).map(|said| said.chars().count() as f64).sum())
    } else if kind == Some("transcribe") {
        (FLASH_ITEM, 1.0)
    } else {
        (TOKENS_ITEM, 1.0)
    };
    estimate_at(price, &[ask], crate::shapes::reply_estimate())
}

async fn ai_turns_close(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let ai = crate::state::ai_of(&ctx)?;
    if !take_due(db_of(&ctx)?, input["eventId"].as_str().unwrap_or_default()).await? {
        return Ok(kept(&ctx, json!({ "closed": false })));
    }
    let Ok(turn_key) = z::uuid().parse_opt(input["data"].get("turnKey")) else {
        return Ok(kept(&ctx, json!({ "closed": false })));
    };
    let turn_key = turn_key.as_ref().and_then(Value::as_str).unwrap_or_default().to_owned();
    if ai.gateway.close_turn(&ctx, &turn_key).await? != "closed" {
        return Ok(kept(&ctx, json!({ "closed": false })));
    }
    changed(&ctx, CALL_KIND, &turn_key, Some((&json!({ "turnOpen": true }), 1)), (&json!({ "turnOpen": false, "closedBy": "rest" }), 2));
    Ok(json!({ "closed": true }))
}

async fn ai_turns_settle(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let ai = crate::state::ai_of(&ctx)?;
    let call_id = input.get("callId").and_then(Value::as_str);
    let charge = input["charge"].as_bool().unwrap_or(false);
    if call_id.is_some() && charge {
        return Err(invalid("callId", "One call of a turn can only be waived: leave charge off with callId.").into());
    }
    let Some((settled, turn_key)) = ai.gateway.settle_turn(&ctx, input["turnId"].as_str().unwrap_or_default(), charge, call_id).await? else {
        return Ok(kept(&ctx, json!({ "settled": null })));
    };
    if let Some(call_id) = call_id {
        changed(&ctx, CALL_KIND, call_id, Some((&json!({ "waived": false }), 1)), (&json!({ "waived": true }), 2));
        return Ok(json!({ "settled": settled }));
    }
    changed(&ctx, CALL_KIND, &turn_key, Some((&json!({ "turnOpen": true }), 1)), (&json!({ "turnOpen": false, "closedBy": settled }), 2));
    Ok(json!({ "settled": settled }))
}

fn files_of(files: &Value) -> Option<Vec<ModelFile>> {
    let one = |f: &Value| ModelFile { name: text_of(f, "name"), content_type: f["contentType"].as_str().unwrap_or_default().to_owned(), content_base64: f["contentBase64"].as_str().unwrap_or_default().to_owned() };
    files.as_array().map(|files| files.iter().map(one).collect())
}

pub fn file() -> Schema {
    z::object([("name", z::string().optional()), ("contentType", z::string().min(1)), ("contentBase64", z::string())])
}

fn ai_gateway_call_input() -> Schema {
    z::object([
        ("feature", z::enumeration(&["assistant", "live-agents", "workflow-steps", "routines", "drafting", "call-summaries", "web-search", "media"])),
        ("kind", z::enumeration(&["text", "image", "transcribe", "speech", "embed", "video"]).optional()),
        ("messages", z::array(z::object([("role", z::enumeration(&["system", "user", "assistant", "tool"])), ("content", z::string().max(4000000)), ("files", z::array(file()).max(10).optional())])).min(1).max(5000)),
        ("tools", z::array(z::object([("name", z::string().min(1).max(200)), ("description", z::string().max(4000).optional()), ("inputSchema", z::unknown().optional())])).max(200).optional()),
        ("files", z::array(file()).max(crate::files::MOST_FILES).optional()),
        ("agent", z::object([("kind", z::enumeration(&["live-ai-agent", "routine"])), ("id", z::uuid()), ("name", z::string().max(200))]).optional()),
        ("turn", z::object([("id", z::string().min(1).max(200)), ("maxCalls", z::int().gte(1).lte(50))]).optional()),
        ("tier", z::internal_field(z::enumeration(&["pro"]), &["assistant.messages.send"]).optional()),
        ("model", z::string().min(1).max(200).optional().describe("A text model live-ai-agents.options lists; one no longer offered answers on the recommended model.")),
        ("thinking", z::enumeration(&LEVELS).optional().describe("How long the model thinks before it answers; more costs more.")),
        ("cacheSource", z::string().min(1).max(500).optional()),
        ("voice", z::string().min(1).max(200).optional()),
        ("seconds", z::int().gte(1).lte(60).optional()),
        ("words", z::boolean().optional().describe("With kind transcribe, at most 15 minutes of sound: also when each word is said.")),
        ("responseSchema", z::record(z::string(), z::unknown()).optional()),
        ("timeoutMs", z::int().gte(1000).lte(600000).optional()),
    ])
}

fn ai_gateway_call_output() -> Schema {
    z::object([("callId", z::uuid()), ("reply", crate::schemas::reply()), ("usage", crate::schemas::usage())])
}

fn ai_gateway_call_tool() -> Tool {
    Tool {
        name: "ai.gateway.call",
        title: "Call an AI model",
        description: "Sends messages (and any tools offered or files attached) to an AI model through the one gateway: the Sub-account's own key when it connected one, else our model, in the first region that answers; at Account scope our model, on the Account's own Wallet balance. The Wallet holds the cost before the call and is charged what was used; a `turn` shares one hold across several calls, and one left open is charged once it has rested an hour. Refused when the feature named is switched off, or when the Wallet cannot cover it.",
        input: ai_gateway_call_input(),
        output: ai_gateway_call_output(),
        scope: ToolScope::Either,
        tables: vec!["ai_calls", "ai_cache"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::None { none: "A model call cannot be taken back; what it cost stays charged.", leaves: vec!["ai-call"] },
        spends: Some(Spends { estimate: Arc::new(ai_gateway_call_estimate), reserve: None, when_refused: None, named: None }),
        permission: Permission { module: "ai", action: RoleAction::Create },
        principals: vec![
            PrincipalKind::User,
            PrincipalKind::ConnectedAssistant,
            PrincipalKind::InAppAssistant,
            PrincipalKind::LiveAiAgent,
            PrincipalKind::Routine,
            PrincipalKind::WorkflowAiStep,
            PrincipalKind::Workflow,
            PrincipalKind::App,
        ],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "feature": "drafting", "messages": [{ "role": "user", "content": "Write one short sentence welcoming a new member." }] })],
        handler: handler(ai_gateway_call),
        ..Tool::default()
    }
}

fn ai_turns_close_input() -> Schema {
    engine::due_event()
}

fn ai_turns_close_output() -> Schema {
    z::object([("closed", z::boolean())])
}

fn ai_turns_close_tool() -> Tool {
    Tool {
        name: "ai.turns.close",
        title: "Charge a model turn left open",
        description: "For the platform's timers only: a turn whose last model call asked for a tool and that no call followed for an hour is closed, and what its calls used settles its Wallet hold, as a turn's last call does.",
        input: ai_turns_close_input(),
        output: ai_turns_close_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_calls"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("What a turn used stays charged."),
        permission: Permission { module: "ai", action: RoleAction::Create },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Charging for model calls, not setup.") },
        examples: vec![
            json!({ "eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": "ai.turn.rested", "recordKind": null, "recordId": null, "data": { "turnKey": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" }, "activityId": null, "occurredAt": "2026-11-09T09:00:00.000Z" }),
        ],
        settles: true,
        handler: handler(ai_turns_close),
        ..Tool::default()
    }
}

fn ai_turns_settle_input() -> Schema {
    z::object([("turnId", z::string().min(1).max(200)), ("charge", z::boolean()), ("callId", z::uuid().optional())])
}

fn ai_turns_settle_output() -> Schema {
    z::object([("settled", z::enumeration(&["charged", "dropped"]).nullable())])
}

fn ai_turns_settle_tool() -> Tool {
    Tool {
        name: "ai.turns.settle",
        title: "Settle a held model turn",
        description: "Only as part of drafting a project with AI: settles a held turn (its model calls shared one Wallet hold and no answer ended it). With charge, what its calls used is charged once, as a turn's last call is; without, the hold is released with nothing charged and its calls are waived (a draft that stopped or was discarded). With callId and no charge, that one call of the turn alone is waived (the answer of a step that lost its run): the turn stays held, and is charged without it.",
        input: ai_turns_settle_input(),
        output: ai_turns_settle_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_calls", "engine.scheduled_event"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A turn charged stays charged, and one dropped stays free."),
        permission: Permission { module: "ai", action: RoleAction::Create },
        principals: vec![
            PrincipalKind::User,
            PrincipalKind::ConnectedAssistant,
            PrincipalKind::InAppAssistant,
            PrincipalKind::LiveAiAgent,
            PrincipalKind::Routine,
            PrincipalKind::WorkflowAiStep,
            PrincipalKind::Workflow,
            PrincipalKind::App,
        ],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Charging for model calls, not setup.") },
        examples: vec![json!({ "turnId": "sites.generation:00000000-0000-7000-8000-000000000000:1", "charge": true })],
        nested_in: Some(vec!["sites.projects.generate", "sites.generations.step", "sites.work.step", "sites.generations.finish", "sites.generations.discard"]),
        handler: handler(ai_turns_settle),
        ..Tool::default()
    }
}

struct DraftRound<'a> {
    ctx: &'a Ctx,
    request: GatewayRequest,
    result: Value,
    queue: Vec<Value>,
}

impl crate::assistant::turn::TurnDriver for DraftRound<'_> {
    async fn model(&mut self, _: i64) -> Result<Option<Value>, Error> {
        let ai = crate::state::ai_of(self.ctx)?;
        let answer = ai.gateway.call(self.ctx, &self.request, false).await?;
        self.result = json!({"callId":answer.call_id,"usage":answer.usage.to_value(),"assistant":null});
        Ok(Some(answer.reply.0))
    }

    fn assistant(&mut self, message: ModelMessage) {
        self.result["assistant"] = json!(message);
    }

    async fn tool(&mut self, id: String, name: String, input: Value) -> Result<bool, Error> {
        self.queue.push(json!({"id":id,"tool":name,"input":input}));
        Ok(true)
    }

    fn continue_after(&mut self) -> bool {
        false
    }
}

async fn draft_round(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let ai = crate::state::ai_of(&ctx)?;
    ai.gateway.require_feature(&ctx, "drafting").await?;
    let mut request = request_of(&input);
    request.feature = "drafting".into();
    request.kind = None;
    request.turn = Some(TurnAsk {
        id: input["turnId"].as_str().unwrap_or_default().to_owned(),
        max_calls: 1,
        hold: Some(true),
    });
    request.timeout_ms = Some(150_000);
    use crate::assistant::turn::TurnDriver;
    let mut round = DraftRound { ctx: &ctx, request, result: Value::Null, queue: Vec::new() };
    let reply = round.run_rounds().await?;
    round.result["text"] = json!(reply);
    round.result["queue"] = Value::Array(round.queue);
    Ok(round.result)
}

fn draft_round_tool() -> Tool {
    Tool {
        name: "ai.turns.work",
        title: "Continue a private Site draft",
        description: "Run one tool-calling round of a background Site edit on a held drafting turn. Only the Site worker can supply the tools or settle this turn.",
        input: z::object([
            ("turnId", z::string().min(1).max(200)),
            ("files",z::array(z::object([("name",z::string()),("contentType",z::enumeration(&["image/jpeg"])),("contentBase64",z::string().min(1).max(3000000))])).max(2).optional()),
            (
                "messages",
                z::array(z::object([("role", z::enumeration(&["system", "user", "assistant", "tool"])), ("content", z::string().max(400000))]))
                    .min(1)
                    .max(5000),
            ),
            (
                "tools",
                z::array(z::object([
                    ("name", z::string().min(1).max(200)),
                    ("description", z::string().max(4000)),
                    ("inputSchema", z::unknown()),
                ]))
                .min(1)
                .max(5),
            ),
        ]),
        output: z::object([
            ("callId", z::uuid()),
            ("usage", crate::schemas::usage()),
            ("assistant", z::unknown()),
            ("queue", z::array(z::unknown())),
            ("text", z::string().nullable()),
        ]),
        scope: ToolScope::SubAccount,
        principals: vec![PrincipalKind::System],
        nested_in: Some(vec!["sites.work.step"]),
        examples: vec![
            json!({"turnId":"sites.work:sample:1","messages":[{"role":"user","content":"Shorten the heading."}],"tools":[{"name":"sites.work.inspect","description":"Inspect the current page.","inputSchema":{"type":"object"}}]}),
        ],
        handler: handler(draft_round),
        ..ai_gateway_call_tool()
    }
}

pub fn gateway_tools() -> Vec<Tool> {
    vec![ai_gateway_call_tool(), draft_round_tool(), ai_turns_close_tool(), ai_turns_settle_tool()]
}
