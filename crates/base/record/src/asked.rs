// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use indexmap::IndexSet;
use madops_base_core::context::Ctx;
use madops_base_core::db::{Db, Param};
use madops_base_core::error::Error;
use madops_base_core::ids::new_id;
use serde_json::Value;

use crate::hooks::seen_ids;
use crate::helpers::waiting_request_of;
use crate::state::{RecordInfo, find_records};
use crate::util::{Place, db_of, rows, text};

pub async fn seen_live_ids(ctx: &Ctx, place: &Place, ids: &[String]) -> Result<Vec<String>, Error> {
    let found = find_records(db_of(ctx)?, place, ids, false).await?;
    let live: Vec<RecordInfo> = found.values().filter(|r| r.deleted_at.is_none()).cloned().collect();
    let seen = seen_ids(ctx, place, &live).await?;
    Ok(ids.iter().filter(|id| seen.contains(*id)).cloned().collect())
}

pub async fn unseen_ids(ctx: &Ctx, place: &Place, ids: &[String]) -> Result<IndexSet<String>, Error> {
    let asked: Vec<String> = ids.iter().cloned().collect::<IndexSet<String>>().into_iter().collect();
    if asked.is_empty() {
        return Ok(IndexSet::new());
    }
    let found = find_records(db_of(ctx)?, place, &asked, false).await?;
    let all: Vec<RecordInfo> = found.values().cloned().collect();
    let seen = seen_ids(ctx, place, &all).await?;
    Ok(found.keys().filter(|id| !seen.contains(*id)).cloned().collect())
}

pub async fn asked_selection(db: &Db, place: &Place, ctx: &Ctx, tool: &str, ask: &str) -> Result<Option<Vec<String>>, Error> {
    let Some(approval_id) = ctx.approval_id.clone() else { return Ok(None) };
    let principal = &ctx.tenant.principal;
    let filter = "sub_account_id = $1 AND account_id = $2 AND approval_id = $3 AND principal_kind = $4 AND principal_id = $5 AND tool = $6 AND ask_hash = $7 AND used_at IS NULL";
    let sql = if ctx.approved { format!("UPDATE asked_selections SET used_at = now() WHERE {filter} RETURNING ids") } else { format!("SELECT ids FROM asked_selections WHERE {filter}") };
    let found = rows(
        db,
        &sql,
        &[text(&place.sub_account_id), text(&place.account_id), text(approval_id), text(principal.kind.as_str()), text(&principal.id), text(tool), text(ask)],
    )
    .await?;
    let Some(row) = found.first() else { return Ok(None) };
    let kept: Vec<String> = row.value("ids").as_array().map_or_else(Vec::new, |a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect());
    Ok(Some(seen_live_ids(ctx, place, &kept).await?))
}

pub fn keep_asked_selection(ctx: &Ctx, place: &Place, tool: &str, input: &Value, ask: &str, ids: &[String], action: Option<&str>) {
    let tenant = ctx.tenant.clone();
    let place = place.clone();
    let tool = tool.to_owned();
    let input = input.clone();
    let ask = ask.to_owned();
    let ids = ids.to_vec();
    let action = action.map(str::to_owned);
    ctx.keep(Box::new(move |kept: Db| {
        Box::pin(async move {
            let Some(approval_id) = waiting_request_of(&kept, &tenant, &tool, &input).await? else { return Ok(()) };
            kept.query(
                "INSERT INTO asked_selections (sub_account_id, account_id, id, tool, principal_kind, principal_id, ask_hash, ids, approval_id, action)
       VALUES ($1, $2, $3, $4, $5, $6, $7, $8::uuid[], $9, $10) ON CONFLICT DO NOTHING",
                &[
                    text(&place.sub_account_id),
                    text(&place.account_id),
                    text(new_id()),
                    text(&tool),
                    text(tenant.principal.kind.as_str()),
                    text(&tenant.principal.id),
                    text(&ask),
                    Param::array(&ids),
                    text(approval_id),
                    Param::from(action),
                ],
            )
            .await?;
            Ok(())
        })
    }));
}
