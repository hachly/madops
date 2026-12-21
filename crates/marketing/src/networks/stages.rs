// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::db::Database;
use madops_base::error::Error;
use madops_base::params;

use super::grants::GrantPlace;

#[derive(Clone, Debug)]
pub struct OpenStage {
    pub id: String,
    pub sent_as: String,
    pub status: String,
    pub post_id: Option<String>,
    pub reason: Option<String>,
    pub created_at: i64,
}

pub enum StageChange {
    Published { post_id: Option<String> },
    Failed { reason: String },
}

#[derive(Clone)]
pub struct Stages {
    system: Database,
}

pub fn stages_on(system: Database) -> Stages {
    Stages { system }
}

impl Stages {
    pub async fn open(&self, place: &GrantPlace, network: &str, account_ref: &str) -> Result<Vec<OpenStage>, Error> {
        let (sub, account, network, account_ref) = (place.sub_account_id.clone(), place.account_id.clone(), network.to_owned(), account_ref.to_owned());
        let rows = self
            .system
            .system(|db| async move {
                Ok(db
                    .query(
                        "SELECT id, sent_as, status, post_id, reason, created_at FROM social_stages
          WHERE sub_account_id = $1 AND account_id = $2 AND network = $3 AND account_ref = $4
            AND (status = 'processing' OR (status IN ('published', 'failed') AND created_at > now() - interval '90 days'))
          ORDER BY created_at DESC LIMIT 100",
                        &params![sub, account, network, account_ref],
                    )
                    .await?)
            })
            .await?;
        Ok(rows
            .iter()
            .map(|r| OpenStage {
                id: r.string("id"),
                sent_as: r.string("sent_as"),
                status: r.string("status"),
                post_id: r.str("post_id"),
                reason: r.str("reason"),
                created_at: r.ms("created_at").unwrap_or(0),
            })
            .collect())
    }

    pub async fn mark(&self, id: &str, change: StageChange) -> Result<(), Error> {
        let id = id.to_owned();
        self.system
            .system(|db| async move {
                match change {
                    StageChange::Published { post_id } => {
                        db.execute("UPDATE social_stages SET status = 'published', post_id = $2, updated_at = now() WHERE id = $1", &params![id, post_id]).await?;
                    }
                    StageChange::Failed { reason } => {
                        let cut = crate::objects::js_slice(&reason, 0, Some(1000));
                        db.execute("UPDATE social_stages SET status = 'failed', reason = $2, updated_at = now() WHERE id = $1", &params![id, cut]).await?;
                    }
                }
                Ok(())
            })
            .await
    }
}
