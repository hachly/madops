// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use crate::gateway::reads_ai_cost;
use crate::shapes::{js_round, number_of};
use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::params;
use madops_base::record::json_param;
use madops_base::record::{db_of, invalid, rows};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, ToolScope, UndoRule, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

fn agent_path(kind: &str) -> &'static str {
    if kind == "live-ai-agent" { "/ai/live-agents/" } else { "/ai/routines/" }
}

async fn ai_usage_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let from = input.get("from").and_then(Value::as_str);
    let to = input.get("to").and_then(Value::as_str);
    if let (Some(from), Some(to)) = (from, to) {
        if madops_base::json::js_cmp(to, from).is_lt() {
            return Err(invalid("to", format!("The range ends ({to}) before it starts ({from}).")).into());
        }
    }
    let db = db_of(&ctx)?;
    let here = ctx.tenant.sub_account_id.clone();
    let limit = input.get("limit").and_then(Value::as_i64).unwrap_or(50);
    let offset = match input.get("cursor").and_then(Value::as_str) {
        Some(cursor) if (1..=9).contains(&cursor.len()) && cursor.bytes().all(|b| b.is_ascii_digit()) => cursor.parse::<i64>().unwrap_or(0),
        _ => 0,
    };
    let cost = if here.is_none() { "sum(c.account_cost_micros) FILTER (WHERE NOT c.waived)::text" } else { "sum(c.cost_micros) FILTER (WHERE NOT c.waived)::text" };
    let currency = if here.is_none() { "CASE WHEN bool_or(c.account_cost_micros IS NOT NULL) THEN 'USD' END" } else { "max(c.cost_currency)" };
    let found = rows(
        db,
        &format!(
            "SELECT to_char((c.at AT TIME ZONE 'UTC')::date, 'YYYY-MM-DD') AS day, c.sub_account_id::text, c.feature, c.agent_kind, c.agent_id::text,
                max(c.agent_name) AS agent_name, c.own_key,
                sum(c.input_tokens)::text AS input_tokens, sum(c.output_tokens)::text AS output_tokens, sum(c.seconds)::text AS seconds,
                count(*) FILTER (WHERE c.kind = 'search')::text AS searches,
                {cost} AS cost, {currency} AS currency
           FROM ai_calls c
          WHERE c.account_id = tenancy.account_id()
            AND ($1::uuid IS NULL OR c.sub_account_id = $1)
            AND ($2::date IS NULL OR (c.at AT TIME ZONE 'UTC')::date >= $2)
            AND ($3::date IS NULL OR (c.at AT TIME ZONE 'UTC')::date <= $3)
            AND ($4::text IS NULL OR c.feature = $4)
          GROUP BY 1, 2, 3, 4, 5, 7, {}c.own_key
          ORDER BY 1 DESC, 2, 3, 5 NULLS FIRST, 7
          LIMIT $5 OFFSET $6",
            if here.is_none() { "" } else { "c.cost_currency, " }
        ),
        params![here, from, to, input.get("feature").and_then(Value::as_str), limit + 1, offset],
    )
    .await?;
    let reads = reads_ai_cost(&ctx).await?;
    let lines: Vec<Value> = found
        .iter()
        .take(limit as usize)
        .map(|r| {
            let own_key = r.bool("own_key").unwrap_or(false);
            let agent = match (r.str("agent_kind"), r.str("agent_id")) {
                (Some(kind), Some(id)) => json!({ "kind": kind, "id": id, "name": r.str("agent_name").unwrap_or_default(), "url": format!("{}{id}", agent_path(&kind)) }),
                _ => Value::Null,
            };
            let seconds = madops_base::shared::js::number(r.str("seconds").as_deref().unwrap_or("0"));
            let cost = match (own_key || !reads, r.str("cost"), r.str("currency")) {
                (false, Some(cost), Some(currency)) => json!({ "amountMicros": number_of(Some(&cost)), "currency": currency }),
                _ => Value::Null,
            };
            json!({
                "day": r.str("day"),
                "subAccountId": r.str("sub_account_id"),
                "feature": r.str("feature"),
                "agent": agent,
                "inputTokens": number_of(r.str("input_tokens").as_deref()),
                "outputTokens": number_of(r.str("output_tokens").as_deref()),
                "minutes": madops_base::json::num(js_round((seconds / 60.0) * 100.0) / 100.0),
                "searches": number_of(r.str("searches").as_deref()),
                "cost": cost,
                "ownKey": own_key,
            })
        })
        .collect();
    let cursor = if found.len() as i64 > limit { json!((offset + limit).to_string()) } else { Value::Null };
    Ok(json!({ "lines": lines, "cursor": cursor }))
}

fn ai_usage_list_input() -> Schema {
    z::object([
        ("cursor", z::string().optional()),
        ("limit", z::coerce_number().int().gte(1).lte(200).optional()),
        ("from", z::bounded_local_date().optional()),
        ("to", z::bounded_local_date().optional()),
        ("wholeAccount", json_param(z::boolean()).optional()),
        ("feature", z::enumeration(&["assistant", "live-agents", "workflow-steps", "routines", "drafting", "call-summaries", "computer-use", "web-search", "media"]).optional()),
    ])
}

fn ai_usage_list_output() -> Schema {
    z::object([
        (
            "lines",
            z::array(z::object([
                ("day", z::bounded_local_date()),
                ("subAccountId", z::uuid()),
                ("feature", z::enumeration(&["assistant", "live-agents", "workflow-steps", "routines", "drafting", "call-summaries", "computer-use", "web-search", "media"])),
                ("agent", z::object([("kind", z::enumeration(&["live-ai-agent", "routine"])), ("id", z::uuid()), ("name", z::string()), ("url", z::string())]).nullable()),
                ("inputTokens", z::int().gte(0)),
                ("outputTokens", z::int().gte(0)),
                ("minutes", z::number().gte(0)),
                ("searches", z::int().gte(0)),
                ("cost", z::object([("amountMicros", z::int()), ("currency", z::string().length(3))]).nullable()),
                ("ownKey", z::boolean()),
            ])),
        ),
        ("cursor", z::string().nullable()),
    ])
}

fn ai_usage_list_tool() -> Tool {
    Tool {
        name: "ai.usage.list",
        title: "List AI usage",
        description: "AI usage per day, Sub-account, feature (the assistant, AI agents, workflow AI steps, Routines, drafting, images and more) and agent, with tokens, minutes and cost, newest day first. In a Sub-account, that Sub-account at the price it pays; from the Account, every Sub-account in reach at the Account's price. Usage on the Sub-account's own model key shows tokens with no cost from us.",
        input: ai_usage_list_input(),
        output: ai_usage_list_output(),
        scope: ToolScope::Either,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "ai", action: RoleAction::View },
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
        examples: vec![json!({}), json!({ "from": "2026-11-01", "to": "2026-11-30", "feature": "drafting" })],
        handler: handler(ai_usage_list),
        ..Tool::default()
    }
}

pub fn usage_tools() -> Vec<Tool> {
    vec![ai_usage_list_tool()]
}
