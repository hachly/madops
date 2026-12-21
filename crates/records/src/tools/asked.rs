// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::Ctx;
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::record::{Place, find_records, record_names, rows, seen_live_ids, text};
use madops_base::tenant::{INTERNAL_AGENTS, PrincipalKind};
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, ToolScope, UndoRule, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::types::Records;

pub const ASKED_LIST: &str = "records.asked.list";

pub const ASKED_SHOWN: usize = 100;

fn asked() -> Schema {
    z::object([
        ("approvalId", z::uuid()),
        ("action", z::string().nullable()),
        ("count", z::number().int()),
        ("records", z::array(z::object([("id", z::uuid()), ("kind", z::string()), ("name", z::string())]))),
    ])
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = ctx.db()?;
    let approval_ids: Vec<String> = input.get("approvalIds").and_then(Value::as_array).map_or_else(Vec::new, |ids| ids.iter().filter_map(Value::as_str).map(str::to_owned).collect());
    let found = rows(
        db,
        "SELECT DISTINCT ON (approval_id) approval_id, sub_account_id, account_id, ids, action FROM asked_selections
          WHERE account_id = $1 AND approval_id = ANY ($2::uuid[]) ORDER BY approval_id, id",
        &[text(&ctx.tenant.account_id), Param::array(&approval_ids)],
    )
    .await?;
    let mut out = Vec::new();
    let kept: Vec<String> = found.iter().map(|row| row.string("approval_id")).collect();
    for row in &found {
        let sub_account_id = row.string("sub_account_id");
        let place = Place::new(sub_account_id.clone(), row.string("account_id"));
        let ids: Vec<String> = row.value("ids").as_array().map_or_else(Vec::new, |ids| ids.iter().filter_map(Value::as_str).map(str::to_owned).collect());
        let reader = if ctx.tenant.sub_account_id.as_deref() == Some(sub_account_id.as_str()) {
            ctx.clone()
        } else {
            let mut other = ctx.clone();
            other.visibility = ctx.services.visibility_in(&sub_account_id).await?;
            other
        };
        let seen: Vec<String> = seen_live_ids(&reader, &place, &ids).await?.into_iter().take(ASKED_SHOWN).collect();
        let records = find_records(db, &place, &seen, false).await?;
        let names = record_names(db, &sub_account_id, &seen, Some(&reader.visibility)).await?;
        out.push(json!({
            "approvalId": row.string("approval_id"),
            "action": row.str("action"),
            "count": ids.len(),
            "records": seen.iter().map(|id| json!({
                "id": id,
                "kind": records.get(id).map_or("record", |r| r.kind.as_str()),
                "name": names.get(id).cloned().unwrap_or_default(),
            })).collect::<Vec<Value>>(),
        }));
    }
    for named in input.get("named").and_then(Value::as_array).into_iter().flatten() {
        let (Some(approval_id), Some(sub_account_id)) = (named.get("approvalId").and_then(Value::as_str), named.get("subAccountId").and_then(Value::as_str)) else { continue };
        if kept.iter().any(|id| id == approval_id) || !approval_ids.iter().any(|id| id == approval_id) {
            continue;
        }
        let ids: Vec<String> = named.get("ids").and_then(Value::as_array).map_or_else(Vec::new, |ids| ids.iter().filter_map(Value::as_str).map(str::to_owned).collect());
        let place = Place::new(sub_account_id.to_owned(), ctx.tenant.account_id.clone());
        let records = find_records(db, &place, &ids, false).await?;
        if records.is_empty() {
            continue;
        }
        let reader = if ctx.tenant.sub_account_id.as_deref() == Some(sub_account_id) {
            ctx.clone()
        } else {
            let mut other = ctx.clone();
            other.visibility = ctx.services.visibility_in(sub_account_id).await?;
            other
        };
        let seen: Vec<String> = seen_live_ids(&reader, &place, &ids).await?.into_iter().take(ASKED_SHOWN).collect();
        let names = record_names(db, sub_account_id, &seen, Some(&reader.visibility)).await?;
        out.push(json!({
            "approvalId": approval_id,
            "action": null,
            "count": records.len(),
            "records": seen.iter().map(|id| json!({
                "id": id,
                "kind": records.get(id).map_or("record", |r| r.kind.as_str()),
                "name": names.get(id).cloned().unwrap_or_default(),
            })).collect::<Vec<Value>>(),
        }));
    }
    Ok(json!({ "asked": out }))
}

pub fn tools(_records: &Arc<Records>) -> Vec<Tool> {
    let list = Tool {
        name: ASKED_LIST,
        title: "The Records an agent's requests name",
        description: "Part of the Approvals list's reads: for each request an agent's call filed with the Records it matched, the action in words, how many it matched when it asked, and those of them you see, by name; for a request that names Records in its input instead (named: their ids in its Sub-account), how many of them are Records and those you see, by name.",
        input: z::object([
            ("approvalIds", z::array(z::uuid()).min(1).max(100)),
            ("named", z::array(z::object([("approvalId", z::uuid()), ("subAccountId", z::uuid()), ("ids", z::array(z::uuid()).min(1).max(500))])).max(100).optional()),
        ]),
        output: z::object([("asked", z::array(asked()))]),
        scope: ToolScope::Either,
        tables: Vec::new(),
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "approvals", action: RoleAction::View },
        principals: std::iter::once(PrincipalKind::User).chain(INTERNAL_AGENTS).collect(),
        nested_in: Some(vec!["approvals.list", "approvals.get"]),
        copy: CopyRule::not_applicable("Approvals are requests for one call, not configuration."),
        examples: vec![json!({ "approvalIds": ["0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b"] })],
        handler: handler(list),
        ..Tool::default()
    };
    vec![list]
}
