// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use madops_base::collate::locale_compare;
use madops_base::context::Ctx;
use madops_base::db::Row;
use madops_base::error::Error;
use madops_base::kit::visibility::sees_nothing;
use madops_base::params;
use madops_base::record::{db_of, one, rows};
use madops_base::shared::js;
use serde_json::{Value, json};

use madops_base::record::{ID, record_tool};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolScope, handler};
use madops_base::z;

use crate::{Page, page_input};

const USAGE_SQL: &str = "
  WITH f AS (
    SELECT f.sub_account_id, f.id, f.deleted_at IS NULL AS live, v.storage_key AS current_key, v.size AS current_size
      FROM media_files f
      JOIN media_file_versions v ON v.sub_account_id = f.sub_account_id AND v.account_id = f.account_id AND v.file_id = f.id AND v.version = f.file_version
     WHERE f.account_id = $1 AND f.sub_account_id = ANY ($2::uuid[]) AND f.purged_at IS NULL
  ),
  other AS (
    SELECT DISTINCT f.sub_account_id, f.id, f.live, v.storage_key, v.size
      FROM f
      JOIN media_file_versions v ON v.sub_account_id = f.sub_account_id AND v.account_id = $1 AND v.file_id = f.id
     WHERE v.storage_key <> f.current_key
  ),
  files AS (
    SELECT sub_account_id,
           count(*) FILTER (WHERE live) AS live_files,
           coalesce(sum(current_size) FILTER (WHERE live), 0) AS live_bytes,
           count(*) FILTER (WHERE NOT live) AS trash_files,
           coalesce(sum(current_size) FILTER (WHERE NOT live), 0) AS trash_bytes
      FROM f GROUP BY sub_account_id
  ),
  others AS (
    SELECT sub_account_id,
           count(*) FILTER (WHERE live) AS older_count,
           coalesce(sum(size) FILTER (WHERE live), 0) AS older_bytes,
           coalesce(sum(size) FILTER (WHERE NOT live), 0) AS trash_bytes
      FROM other GROUP BY sub_account_id
  )
  SELECT files.sub_account_id, files.live_files::text, files.live_bytes::text,
         coalesce(others.older_count, 0)::text AS older_count, coalesce(others.older_bytes, 0)::text AS older_bytes,
         files.trash_files::text, (files.trash_bytes + coalesce(others.trash_bytes, 0))::text AS trash_bytes
    FROM files LEFT JOIN others ON others.sub_account_id = files.sub_account_id";

async fn sub_accounts(ctx: &Ctx) -> Result<Vec<(String, String)>, Error> {
    let db = db_of(ctx)?;
    let account = &ctx.tenant.account_id;
    if let Some(here) = &ctx.tenant.sub_account_id {
        let own = one(db, "SELECT name FROM sub_accounts WHERE account_id = $1 AND id = $2", params![account, here]).await?;
        return Ok(vec![(here.clone(), own.map(|r| r.string("name")).unwrap_or_default())]);
    }
    let live = rows(
        db,
        "SELECT id, name FROM sub_accounts WHERE account_id = $1 AND deleted_at IS NULL
        AND ($2::uuid[] IS NULL OR id = ANY($2) AND ($3::uuid IS NULL OR brand_id = $3)) ORDER BY id",
        params![account, ctx.visibility.sub_accounts.as_ref(), ctx.tenant.brand_id.as_ref()],
    )
    .await?;
    let ids: Vec<_> = live.iter().map(|r| r.string("id")).collect();
    let sight = ctx.services.visibility_across(&ids).await?;
    Ok(ids
        .into_iter()
        .zip(live)
        .filter(|(id, _)| sight.get(id).is_some_and(|v| !sees_nothing(v)))
        .map(|(id, row)| (id, row.string("name")))
        .collect())
}

#[derive(Default, serde::Serialize)]
struct Held {
    count: i64,
    bytes: i64,
}

#[derive(Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Storage {
    files: Held,
    older_versions: Held,
    trash: Held,
    bytes: i64,
}

impl Storage {
    fn from_row(row: &Row) -> Self {
        let amount = |key| row.i64(key).unwrap_or(0);
        let files = Held {
            count: amount("live_files"),
            bytes: amount("live_bytes"),
        };
        let older_versions = Held {
            count: amount("older_count"),
            bytes: amount("older_bytes"),
        };
        let trash = Held {
            count: amount("trash_files"),
            bytes: amount("trash_bytes"),
        };
        let bytes = files.bytes + older_versions.bytes + trash.bytes;
        Self {
            files,
            older_versions,
            trash,
            bytes,
        }
    }

    fn add(&mut self, other: &Storage) {
        self.files.count += other.files.count;
        self.files.bytes += other.files.bytes;
        self.older_versions.count += other.older_versions.count;
        self.older_versions.bytes += other.older_versions.bytes;
        self.trash.count += other.trash.count;
        self.trash.bytes += other.trash.bytes;
        self.bytes += other.bytes;
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    sub_account_id: String,
    name: String,
    #[serde(flatten)]
    storage: Storage,
}

pub async fn summary(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let mut names = sub_accounts(&ctx).await?;
    let q = js::to_lower(js::trim(input["q"].as_str().unwrap_or_default()));
    names.retain(|(_, name)| q.is_empty() || js::to_lower(name).contains(&q));
    let ids: Vec<_> = names.iter().map(|(id, _)| id.clone()).collect();
    let mut by_id = HashMap::new();
    if !ids.is_empty() {
        for row in rows(db_of(&ctx)?, USAGE_SQL, params![&ctx.tenant.account_id, ids]).await? {
            by_id.insert(row.string("sub_account_id"), Storage::from_row(&row));
        }
    }
    let mut all: Vec<_> = names
        .into_iter()
        .map(|(id, name)| Entry {
            storage: by_id.remove(&id).unwrap_or_default(),
            sub_account_id: id,
            name,
        })
        .collect();
    let sort = input["sort"].as_str().unwrap_or("size");
    let descending = input["direction"].as_str().map_or(sort == "size", |d| d == "desc");
    all.sort_by(|a, b| {
        let by_name = || locale_compare(&a.name, &b.name).then_with(|| a.sub_account_id.cmp(&b.sub_account_id));
        let order = if sort == "size" {
            if a.storage.bytes == b.storage.bytes {
                return by_name();
            }
            a.storage.bytes.cmp(&b.storage.bytes)
        } else {
            by_name()
        };
        if descending { order.reverse() } else { order }
    });
    let mut totals = Storage::default();
    for entry in &all {
        totals.add(&entry.storage);
    }
    let page = Page::read(&input, json!({"list":"media.usage.summary","q":q,"sort":sort,"direction":input["direction"]}))?;
    let count = all.len();
    let end = (page.offset + page.limit).min(count);
    Ok(json!({"subAccounts": &all[page.offset.min(end)..end], "totals":totals, "count":count, "cursor":page.cursor(end < count)}))
}

pub fn tool() -> Tool {
    let amount = || z::number().int().nonnegative();
    let held = || z::object([("count", amount()), ("bytes", amount())]);
    let storage = || z::object([("files", held()), ("olderVersions", held()), ("trash", held()), ("bytes", amount())]);
    record_tool(Tool {
        name: "media.usage.summary",
        title: "Sum media storage per Sub-account",
        description: "Use this to see how much file storage each media library holds: per Sub-account, its live files (count and their current versions' bytes), the earlier versions those files keep (each stored copy of bytes once, those an undone edit set aside included), and its trash (files not yet purged and every version they hold, which emptying the trash frees), with the three together. From the Account, every live Sub-account you reach and may view Media in; in a Sub-account, that one alone. Purged files count nowhere; a file past its purge date still counts in the trash until its bytes are removed. Sorted by size (all three together, largest first) or by name, searchable by Sub-account name (q); totals cover every Sub-account the search finds, not only the page.",
        input: page_input().extend([
            ("q", z::string().max(255).optional()),
            ("sort", z::enumeration(&["size", "name"]).optional()),
            ("direction", z::enumeration(&["asc", "desc"]).optional()),
        ]),
        output: z::object([
            ("subAccounts", z::array(storage().extend([("subAccountId", ID.clone()), ("name", z::string())]))),
            ("totals", storage()),
            ("count", amount()),
            ("cursor", z::string().nullable()),
        ]),
        action_class: ActionClass::Read,
        scope: ToolScope::Either,
        reports_on_places: true,
        permission: Permission {
            module: "media",
            action: RoleAction::View,
        },
        examples: vec![json!({}), json!({"q":"Harbor","sort":"name"})],
        handler: handler(summary),
        ..Tool::default()
    })
}
