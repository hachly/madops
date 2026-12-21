// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use crate::caps::{AgentCap, agent_cap};
use crate::gateway::reads_ai_cost;
use async_trait::async_trait;
use madops_base::context::ChangeLine;
use madops_base::context::Ctx;
use madops_base::context::{CallResult, kept};
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::error::{ErrorCode, ToolError};
use madops_base::params;
use madops_base::record::state::{RecordUndoTarget, Restored};
use madops_base::record::{Place, db_of, one, place_of};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, ToolScope, UndoRule, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};
use std::sync::Arc;

pub const CAP_KIND: &str = "ai-agent-cap";
const AGENT_READ: &str = "live-ai-agents.get";

async fn limit_out(ctx: &Ctx, cap: &AgentCap) -> Result<Value, Error> {
    let spent = if reads_ai_cost(ctx).await? { cap.spent_today.clone() } else { Value::Null };
    Ok(json!({ "agentId": cap.agent_id, "dailyCap": cap.daily_cap.clone().unwrap_or(Value::Null), "spentToday": spent, "resetsAt": cap.resets_at, "capped": cap.capped }))
}

async fn require_agent(ctx: &Ctx, agent_id: &str) -> Result<(), Error> {
    match ctx.tools().call(AGENT_READ, json!({ "id": agent_id })).await? {
        CallResult::Ok { .. } => Ok(()),
        CallResult::Err(error) if error.code == ErrorCode::UnknownTool => Err(ToolError::new(ErrorCode::NotFound, "Not found.").into()),
        CallResult::Err(error) => Err(error.into()),
    }
}

async fn live_ai_agents_limits_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let agent_id = input["agentId"].as_str().unwrap_or_default();
    require_agent(&ctx, agent_id).await?;
    let cap = agent_cap(&ctx, &place_of(&ctx.tenant)?, agent_id, false, None).await?;
    limit_out(&ctx, &cap).await
}

struct CapUndo;

#[async_trait]
impl RecordUndoTarget for CapUndo {
    async fn lock_version(&self, db: &Db, place: &Place, agent_id: &str) -> Result<Option<i64>, Error> {
        let row =
            one(db, "SELECT version::text FROM ai_agent_caps WHERE sub_account_id = $1 AND account_id = $2 AND agent_id = $3 FOR UPDATE", params![&place.sub_account_id, &place.account_id, agent_id])
                .await?;
        Ok(row.and_then(|r| r.str("version").and_then(|v| v.parse().ok())))
    }

    async fn restore(&self, db: &Db, place: &Place, agent_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let cap = state.get("dailyCap").filter(|c| !c.is_null());
        let row = one(
            db,
            "UPDATE ai_agent_caps SET daily_cap_micros = $4, currency = coalesce($5, currency), version = version + 1
            WHERE sub_account_id = $1 AND account_id = $2 AND agent_id = $3 RETURNING version::text",
            params![
                &place.sub_account_id,
                &place.account_id,
                agent_id,
                cap.and_then(|c| c.get("amountMicros")).cloned().unwrap_or(Value::Null),
                cap.and_then(|c| c.get("currency")).cloned().unwrap_or(Value::Null)
            ],
        )
        .await?;
        Ok(Restored { version: row.and_then(|r| r.str("version").and_then(|v| v.parse().ok())).unwrap_or(1), ..Restored::default() })
    }
}

pub fn limit_undo_targets() -> Vec<(String, Arc<dyn RecordUndoTarget>)> {
    vec![(CAP_KIND.to_owned(), Arc::new(CapUndo) as Arc<dyn RecordUndoTarget>)]
}

async fn live_ai_agents_limits_set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let cap_in = &input["dailyCap"];
    if !cap_in.is_null() && cap_in["amountMicros"].as_f64().unwrap_or(0.0) < 0.0 {
        return Err(ToolError::invalid("A cap must be zero or more.").with_field("dailyCap", "A cap must be zero or more.").into());
    }
    let agent_id = input["agentId"].as_str().unwrap_or_default();
    require_agent(&ctx, agent_id).await?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = agent_cap(&ctx, &place, agent_id, true, None).await?;
    let same = match (&before.daily_cap, cap_in.is_null()) {
        (None, true) => true,
        (Some(cap), false) => cap["amountMicros"].as_f64() == cap_in["amountMicros"].as_f64() && cap["currency"] == cap_in["currency"],
        _ => false,
    };
    if same && before.version != 0 {
        return Ok(kept(&ctx, limit_out(&ctx, &before).await?));
    }
    let version = before.version + 1;
    let amount = cap_in.get("amountMicros").cloned().unwrap_or(Value::Null);
    let currency = cap_in.get("currency").or_else(|| before.daily_cap.as_ref()?.get("currency")).cloned().unwrap_or(json!("USD"));
    db.query(
        "INSERT INTO ai_agent_caps (sub_account_id, account_id, agent_id, daily_cap_micros, currency, version) VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT (sub_account_id, account_id, agent_id) DO UPDATE SET daily_cap_micros = EXCLUDED.daily_cap_micros, currency = EXCLUDED.currency, version = EXCLUDED.version",
        params![&place.sub_account_id, &place.account_id, agent_id, &amount, &currency, version],
    )
    .await?;
    let cap_json = |cap: Value| {
        let mut out = serde_json::Map::new();
        out.insert("dailyCap".into(), cap);
        out
    };
    ctx.activity.change(ChangeLine::new(
        CAP_KIND,
        agent_id,
        Some(cap_json(before.daily_cap.unwrap_or(Value::Null))),
        Some(cap_json(cap_in.clone())),
        if before.version == 0 { None } else { Some(before.version) },
        version,
    ));
    let after = agent_cap(&ctx, &place, agent_id, false, None).await?;
    limit_out(&ctx, &after).await
}

fn live_ai_agents_limits_get_output_shape() -> Schema {
    z::object([
        ("agentId", z::uuid()),
        ("dailyCap", z::object([("amountMicros", z::int()), ("currency", z::string().length(3))]).nullable()),
        ("spentToday", z::object([("amountMicros", z::int()), ("currency", z::string().length(3))]).nullable()),
        ("resetsAt", z::string()),
        ("capped", z::boolean()),
    ])
}

fn live_ai_agents_limits_get_input() -> Schema {
    z::object([("agentId", z::uuid())])
}

fn live_ai_agents_limits_get_output() -> Schema {
    live_ai_agents_limits_get_output_shape()
}

fn live_ai_agents_limits_get_tool() -> Tool {
    Tool {
        name: "live-ai-agents.limits.get",
        title: "Read an AI agent's daily cap",
        description: "An AI agent's effective daily spending cap, what it spent today at the price the Sub-account pays, and when the day resets. The default is 25 in the Sub-account's currency or the local equivalent of 25 USD rounded up, whichever is higher. Without a local rate the default is 25 USD. If spend cannot be converted, it is unavailable and a capped agent waits for a rate. An Admin can change or remove it.",
        input: live_ai_agents_limits_get_input(),
        output: live_ai_agents_limits_get_output(),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "agentId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        handler: handler(live_ai_agents_limits_get),
        ..Tool::default()
    }
}

fn live_ai_agents_limits_set_input() -> Schema {
    z::object([("agentId", z::uuid()), ("dailyCap", z::object([("amountMicros", z::int()), ("currency", z::string().regex(r#"^[A-Z]{3}$"#, None))]).nullable())])
}

fn live_ai_agents_limits_set_output() -> Schema {
    live_ai_agents_limits_get_output_shape()
}

fn live_ai_agents_limits_set_tool() -> Tool {
    Tool {
        name: "live-ai-agents.limits.set",
        title: "Set an AI agent's daily cap",
        description: "Caps what an AI agent may spend in a day, on top of the Sub-account's Wallet caps; null removes the cap. Past it, the agent's calls are refused before the model runs until midnight in the Account's zone. A cap below today's spend takes effect at once.",
        input: live_ai_agents_limits_set_input(),
        output: live_ai_agents_limits_set_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_agent_caps"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "ai", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "agentId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "dailyCap": { "amountMicros": 20000000, "currency": "USD" } })],
        handler: handler(live_ai_agents_limits_set),
        ..Tool::default()
    }
}

pub fn limit_tools() -> Vec<Tool> {
    vec![live_ai_agents_limits_get_tool(), live_ai_agents_limits_set_tool()]
}
