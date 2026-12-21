// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::record::{db_of, record_tool};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolScope, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::schemas::id;
use crate::store::MODULE;
use crate::util::{arr, get, p, rows_of, s, strings};

pub const TEXTING_STATS: &str = "conversations.texting-stats.list";

const READERS: [&str; 4] = [
    "phone.overview.get",
    "phone.clients.list",
    "phone.clients.export",
    "phone.warnings.check",
];

async fn stats(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let ids = strings(&input["subAccountIds"]);
    if ids.is_empty() {
        return Ok(json!({ "subAccounts": [] }));
    }
    let db = db_of(&ctx)?;
    let days = input["days"].as_i64().unwrap_or(0);
    let found = rows_of(
        db,
        "SELECT sub_account_id::text AS sub_account_id, sent, delivered, failed FROM public.conversations_texting_stats($1::uuid[], $2::integer)",
        &[arr(&ids), p(days)],
    )
    .await?;
    let held = rows_of(
        db,
        "SELECT m.sub_account_id::text AS sub_account_id, count(*)::integer AS not_sent FROM public.messages m
          WHERE m.account_id = tenancy.account_id() AND m.sub_account_id = ANY ($1::uuid[]) AND tenancy.sub_account_live(m.account_id, m.sub_account_id)
            AND m.channel IN ('sms', 'mms') AND m.direction = 'outbound' AND m.kind = 'message' AND m.status = 'blocked'
            AND m.at >= now() - make_interval(days => LEAST(GREATEST($2::integer, 1), 90))
          GROUP BY m.sub_account_id",
        &[arr(&ids), p(days)],
    )
    .await?;
    let not_sent = |id: &str| held.iter().find(|r| s(r, "sub_account_id") == id).map_or(json!(0), |r| get(r, "not_sent").clone());
    let mut list: Vec<Value> = found
        .iter()
        .map(|r| {
            let id = s(r, "sub_account_id");
            json!({ "subAccountId": id, "sent": get(r, "sent"), "delivered": get(r, "delivered"), "failed": get(r, "failed"), "notSent": not_sent(&id) })
        })
        .collect();
    for r in held.iter().filter(|r| !found.iter().any(|f| s(f, "sub_account_id") == s(r, "sub_account_id"))) {
        list.push(json!({ "subAccountId": s(r, "sub_account_id"), "sent": 0, "delivered": 0, "failed": 0, "notSent": get(r, "not_sent") }));
    }
    Ok(json!({ "subAccounts": list }))
}

pub fn tools() -> Vec<Tool> {
    let stats = record_tool(Tool {
        name: TEXTING_STATS,
        title: "Count the Sub-accounts' texts",
        description: "Part of the Account's phone overview only: for each Sub-account named (in reach), the texts (SMS and MMS) it sent in the last `days` days that reached the carrier, how many of those the carrier delivered and how many failed or were undelivered, and how many were stopped before they left (notSent: shown as Not sent). Texts still scheduled, queued or cancelled are not counted.",
        input: z::object([
            ("subAccountIds", z::array(id()).max(10_000)),
            ("days", z::number().int().min(1.0).max(90.0)),
        ]),
        output: z::object([(
            "subAccounts",
            z::array(z::object([
                ("subAccountId", id()),
                ("sent", z::number().int().nonnegative()),
                ("delivered", z::number().int().nonnegative()),
                ("failed", z::number().int().nonnegative()),
                ("notSent", z::number().int().nonnegative()),
            ])),
        )]),
        scope: ToolScope::Account,
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: Permission {
            module: MODULE,
            action: RoleAction::View,
        },
        nested_in: Some(READERS.to_vec()),
        examples: vec![json!({ "subAccountIds": [], "days": 30 })],
        handler: handler(stats),
        ..Tool::default()
    });
    vec![stats]
}
