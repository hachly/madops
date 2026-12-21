// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::record::{db_of, record_tool, rows};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolScope, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::schemas::id;

pub const OPT_OUT_STATS: &str = "consent.text-opt-outs.list";

const READERS: [&str; 4] = ["phone.overview.get", "phone.clients.list", "phone.clients.export", "phone.warnings.check"];

async fn stats(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let ids: Vec<String> = input.get("subAccountIds").and_then(Value::as_array).map_or_else(Vec::new, |list| list.iter().filter_map(Value::as_str).map(str::to_owned).collect());
    if ids.is_empty() {
        return Ok(json!({ "subAccounts": [] }));
    }
    let found = rows(
        db_of(&ctx)?,
        "SELECT sub_account_id::text AS recorded_in, opt_outs FROM public.consent_text_opt_outs($1::uuid[], $2::integer)",
        &[Param::array(&ids), Param::from(input.get("days").cloned().unwrap_or(Value::Null))],
    )
    .await?;
    Ok(json!({ "subAccounts": found.iter().map(|r| json!({ "subAccountId": r.value("recorded_in"), "optOuts": r.value("opt_outs") })).collect::<Vec<_>>() }))
}

pub fn tools() -> Vec<Tool> {
    vec![record_tool(Tool {
        name: OPT_OUT_STATS,
        title: "Count the Sub-accounts' text opt-outs",
        description: "Part of the Account's phone overview only: for each Sub-account named (in reach), how many numbers withdrew from its texts in the last `days` days (an opt-out word, a request, or the carrier's block after STOP), each number once.",
        input: z::object([("subAccountIds", z::array(id()).max(10_000)), ("days", z::number().int().min(1).max(90))]),
        output: z::object([("subAccounts", z::array(z::object([("subAccountId", id()), ("optOuts", z::number().int().nonnegative())])))]),
        scope: ToolScope::Account,
        action_class: ActionClass::Read,
        permission: Permission { module: "contacts", action: RoleAction::View },
        nested_in: Some(READERS.to_vec()),
        examples: vec![json!({ "subAccountIds": [], "days": 30 })],
        handler: handler(stats),
        ..Tool::default()
    })]
}
