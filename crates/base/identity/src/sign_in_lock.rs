// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base_core::db::{Db, DbError};
use madops_base_core::params;
use madops_base_shared::js;

pub async fn lock_sign_in(db: &Db, account_id: &str, email: &str, realm: &str) -> Result<(), DbError> {
    let email = js::to_lower(js::trim(email));
    db.execute(
        "SELECT pg_advisory_xact_lock(hashtextextended('sign-in:' || $1::text || ':' || $2::text || ':' || $3::text, 0))",
        params![account_id, realm, email.as_str()],
    )
    .await?;
    Ok(())
}
