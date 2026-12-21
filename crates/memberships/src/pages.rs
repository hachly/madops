// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;

use madops_base::context::{CallResult, Ctx};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode};
use madops_base::record::{Place, rows, text};
use serde_json::{Value, json};

use crate::store::ObjectRow;

pub const PAGE_LINK: &str = "sites.previews.create";

pub async fn page_holders(db: &Db, place: &Place, page_ids: &[String]) -> Result<BTreeMap<String, Vec<String>>, Error> {
    let mut out: BTreeMap<String, Vec<String>> = page_ids.iter().map(|id| (id.clone(), Vec::new())).collect();
    if page_ids.is_empty() {
        return Ok(out);
    }
    let found = rows(
        db,
        "SELECT o.id AS offer_id, i->>'id' AS page_id FROM membership_objects o CROSS JOIN LATERAL jsonb_array_elements(coalesce(o.data->'items', '[]'::jsonb)) i\n      WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.kind = 'offer' AND o.deleted_at IS NULL AND i->>'kind' = 'page' AND i->>'id' = ANY ($3::text[])\n      ORDER BY o.created_at, o.id",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(page_ids)],
    )
    .await?;
    for r in &found {
        if let Some(list) = out.get_mut(&r.string("page_id")) {
            list.push(r.string("offer_id"));
        }
    }
    Ok(out)
}

pub async fn published_page_link(ctx: &Ctx, row: &ObjectRow) -> Result<Option<Value>, Error> {
    let version = row.data.get("publishedVersion").filter(|v| !v.is_null()).cloned();
    let mut input = json!({
        "projectId": row.data.get("projectId").filter(|v| !v.is_null()).cloned().unwrap_or(json!("")),
        "pageId": row.data.get("pageId").filter(|v| !v.is_null()).cloned().unwrap_or(json!("")),
        "pageOnly": true,
    });
    if let Some(version) = version {
        input["version"] = version;
    }
    match ctx.tools().call(PAGE_LINK, input).await? {
        CallResult::Ok { data, .. } => Ok(Some(data)),
        CallResult::Err(error) if error.code == ErrorCode::NotFound => Ok(None),
        CallResult::Err(error) => Err(Error::Tool(error)),
    }
}
