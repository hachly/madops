// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use madops_base::context::Ctx;
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::record::{Given, GiveAs, GiveTo, Holding, Place, db_of, give_records, rows, text};

use crate::store::KIND;

const OWNED: &str = "opportunities o JOIN records r ON r.sub_account_id = o.sub_account_id AND r.account_id = o.account_id AND r.id = o.id AND r.deleted_at IS NULL
       JOIN record_state s ON s.sub_account_id = o.sub_account_id AND s.account_id = o.account_id AND s.record_id = o.id";
const CLOSED: &str = "o.status <> 'open'";

pub async fn held(db: Db, account_id: String, user_ids: Vec<String>) -> Result<Vec<Holding>, Error> {
    let found = rows(
        &db,
        &format!(
            "SELECT s.owner_id::text AS user_id, o.sub_account_id::text AS sub, count(*) AS n FROM {OWNED}
      WHERE o.account_id = $1 AND o.sub_account_id = ANY ((SELECT tenancy.sub_account_ids())::uuid[]) AND s.owner_id = ANY ($2::uuid[]) AND NOT {CLOSED} GROUP BY 1, 2"
        ),
        &[text(&account_id), Param::array(&user_ids)],
    )
    .await?;
    Ok(found.iter().map(|r| Holding { user_id: r.string("user_id"), sub_account_id: r.string("sub"), kind: KIND.to_owned(), count: r.i64("n").unwrap_or(0) }).collect())
}

pub async fn give(ctx: Ctx, place: Place, to: GiveTo) -> Result<Given, Error> {
    let db = db_of(&ctx)?;
    let mine = |closed: &str| {
        format!(
            "SELECT o.id, c.owner_id FROM {OWNED}
       LEFT JOIN record_state c ON c.sub_account_id = o.sub_account_id AND c.account_id = o.account_id AND c.record_id = o.contact_id
      WHERE o.sub_account_id = $1 AND o.account_id = $2 AND s.owner_id = $3 AND {closed} ORDER BY o.id"
        )
    };
    let params = [text(&place.sub_account_id), text(&place.account_id), text(&to.from)];
    let mut given = Given::default();
    for (closed, give) in [(format!("NOT {CLOSED}"), GiveAs::Owner), (CLOSED.to_owned(), GiveAs::Follower)] {
        let found = rows(db, &mine(&closed), &params).await?;
        let ids: Vec<String> = found.iter().map(|r| r.string("id")).collect();
        let first: HashMap<String, String> = found.iter().filter_map(|r| Some((r.string("id"), r.str("owner_id")?))).collect();
        given.counts.extend(give_records(&ctx, db, &place, KIND, &ids, &to, &first, give).await?.counts);
    }
    Ok(given)
}
