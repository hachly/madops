// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::params;
use madops_base::record::Place;

pub struct RunningRange {
    pub id: String,
    pub ends_at: String,
}

pub async fn running_range_of(db: &Db, place: &Place, workflow_id: &str, now: i64) -> Result<Option<RunningRange>, Error> {
    let rows = db
        .query(
            "SELECT id, ends_at FROM workflow_scheduled_pauses
      WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND starts_at <= $4 AND ends_at > $4 AND $3::uuid = ANY (workflow_ids)
      ORDER BY ends_at DESC LIMIT 1",
            params![&place.sub_account_id, &place.account_id, workflow_id, madops_base::json::iso_ms(now)],
        )
        .await?;
    Ok(rows.first().map(|r| RunningRange { id: r.string("id"), ends_at: r.string("ends_at") }))
}

pub async fn held_by_range(db: &Db, place: &Place, range_id: &str, workflow_id: &str) -> Result<(), Error> {
    db.query(
        "UPDATE workflow_scheduled_pauses SET paused_ids = array_append(paused_ids, $4::uuid)
      WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND NOT ($4::uuid = ANY (paused_ids))",
        params![&place.sub_account_id, &place.account_id, range_id, workflow_id],
    )
    .await?;
    Ok(())
}
