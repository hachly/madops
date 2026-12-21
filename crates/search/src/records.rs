// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::json::JsonObject;
use madops_base::record::{Place, built_in, opt_text, record_documents};
use madops_base::seams::search::{Keyset, KeysetKind, SearchPlace, SearchSource, SourceIndex};

pub static RECORDS: LazyLock<Arc<dyn SearchSource>> = LazyLock::new(|| Arc::new(Records));

struct Records;

#[async_trait]
impl SearchSource for Records {
    fn index(&self) -> SourceIndex {
        SourceIndex::Records
    }

    fn takes(&self, kind: &str) -> bool {
        built_in(kind).is_some() || kind.starts_with("custom:")
    }

    async fn documents(
        &self,
        db: &Db,
        place: &SearchPlace,
        kind: &str,
        ids: &[String],
        hidden: &[String],
    ) -> Result<Vec<JsonObject>, Error> {
        record_documents(db, &Place::new(&place.sub_account_id, &place.account_id), kind, ids, hidden).await
    }

    async fn every(&self, db: &Db, after: Option<&Keyset>, limit: i64, sub: Option<&str>) -> Result<Vec<KeysetKind>, Error> {
        let rows = db
            .query(
                "SELECT sub_account_id AS sub, account_id AS acct, kind, id FROM records
             WHERE deleted_at IS NULL AND ($1::uuid IS NULL OR (sub_account_id, account_id, id) > ($1::uuid, $2::uuid, $3::uuid))
               AND ($5::uuid IS NULL OR sub_account_id = $5::uuid)
             ORDER BY sub_account_id, account_id, id LIMIT $4",
                &[
                    opt_text(after.map(|k| &k.sub)),
                    opt_text(after.map(|k| &k.acct)),
                    opt_text(after.map(|k| &k.id)),
                    Param::from(limit),
                    opt_text(sub),
                ],
            )
            .await?;
        Ok(rows
            .iter()
            .map(|row| KeysetKind {
                sub: row.string("sub"),
                acct: row.string("acct"),
                kind: row.string("kind"),
                id: row.string("id"),
            })
            .collect())
    }

    async fn count(&self, db: &Db) -> Result<Option<i64>, Error> {
        let row = db.query_opt("SELECT coalesce(sum(live), 0) AS n FROM record_counts", &[]).await?;
        Ok(Some(row.and_then(|r| r.i64("n")).unwrap_or(0)))
    }
}
