// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::params;
use madops_base::record::{Place, one};
use rand::RngExt;
use sha2::{Digest, Sha256};

pub const SPLIT_KIND: &str = "sites-split-test";

pub fn version_for(test_id: &str, share_a: i64, visitor_token: Option<&str>) -> &'static str {
    let roll = match visitor_token {
        None => rand::rng().random_range(0..100),
        Some(token) => {
            let digest = Sha256::digest(format!("{test_id}:{token}").as_bytes());
            i64::from(u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]) % 100)
        }
    };
    if roll < share_a { "a" } else { "b" }
}

pub async fn split_version_for(db: &Db, place: &Place, project_id: &str, page_id: &str, visitor_token: Option<&str>) -> Result<Option<&'static str>, Error> {
    let test = one(
        db,
        "SELECT id, share_a FROM sites_split_tests WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND page_id = $4 AND status = 'running' AND deleted_at IS NULL",
        params![&place.sub_account_id, &place.account_id, project_id, page_id],
    )
    .await?;
    Ok(test.map(|t| version_for(&t.string("id"), t.i64("share_a").unwrap_or(0), visitor_token)))
}

#[derive(Clone, Debug)]
pub struct ServedSplit {
    pub page_id: String,
    pub html: String,
    pub kept: bool,
}

pub async fn served_splits(db: &Db, sub_account_id: &str, account_id: &str, project_id: &str, build_id: Option<&str>) -> Result<Vec<ServedSplit>, Error> {
    let found = db
        .query(
            "SELECT page_id::text, status, variant_html FROM sites_split_tests
     WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND deleted_at IS NULL
       AND (status = 'running' OR (kept = 'b' AND kept_build = $4::uuid))",
            &[Param::from(sub_account_id), Param::from(account_id), Param::from(project_id), build_id.map_or(Param::Null, Param::from)],
        )
        .await?;
    Ok(found.iter().map(|r| ServedSplit { page_id: r.string("page_id"), html: r.string("variant_html"), kept: r.string("status") == "ended" }).collect())
}
