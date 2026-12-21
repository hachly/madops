// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::context::Ctx;
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::record::{Place, RecordUndoTarget, Restored, invalid, one};
use madops_base::tool::RoleAction;
use serde_json::Value;

use crate::core::{lock_row, no_details, number, save_row};
use crate::deps::Billing;
use crate::shapes::{billing_details, instant};
use crate::tools::MODULE;

async fn version_of(
    db: &Db,
    column: &str,
    place: &Place,
    record_id: &str,
) -> Result<Option<i64>, Error> {
    let found = one(db, &format!("SELECT {column}::text AS v FROM billing.accounts WHERE account_id = $1 AND subscription_id = $2 FOR UPDATE"), &[Param::from(place.account_id.as_str()), Param::from(record_id)]).await?;
    Ok(found
        .and_then(|f| f.str("v"))
        .and_then(|v| number(&Value::String(v))))
}

pub struct SubscriptionUndo(pub Arc<Billing>);

#[async_trait]
impl RecordUndoTarget for SubscriptionUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        Some((MODULE.to_owned(), RoleAction::Edit))
    }

    fn owner(&self) -> bool {
        true
    }

    async fn lock_version(
        &self,
        db: &Db,
        place: &Place,
        record_id: &str,
    ) -> Result<Option<i64>, Error> {
        version_of(db, "version", place, record_id).await
    }

    async fn restore(
        &self,
        db: &Db,
        place: &Place,
        _record_id: &str,
        state: &Value,
        _was: Option<&Value>,
        _ctx: Option<&Ctx>,
    ) -> Result<Restored, Error> {
        let cancel_at = match state.get("cancelAt") {
            None | Some(Value::Null) => None,
            Some(value) => Some(
                instant()
                    .parse(value)
                    .ok()
                    .and_then(|at| madops_base::js::date_parse(at.as_str()?))
                    .ok_or_else(|| invalid("entryId", "This change has an invalid Plan cancellation date and cannot be undone."))?,
            ),
        };
        let mut row = lock_row(db, &place.account_id, self.0.platform.now()).await?;
        row.cancel_at = cancel_at;
        row.version += 1;
        save_row(db, &row, false).await?;
        Ok(Restored {
            version: row.version,
            ..Restored::default()
        })
    }
}

pub struct DetailsUndo(pub Arc<Billing>);

#[async_trait]
impl RecordUndoTarget for DetailsUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        Some((MODULE.to_owned(), RoleAction::Edit))
    }

    async fn lock_version(
        &self,
        db: &Db,
        place: &Place,
        record_id: &str,
    ) -> Result<Option<i64>, Error> {
        version_of(db, "details_version", place, record_id).await
    }

    async fn restore(
        &self,
        db: &Db,
        place: &Place,
        _record_id: &str,
        state: &Value,
        _was: Option<&Value>,
        _ctx: Option<&Ctx>,
    ) -> Result<Restored, Error> {
        let mut row = lock_row(db, &place.account_id, self.0.platform.now()).await?;
        row.details = billing_details()
            .parse(state)
            .unwrap_or_else(|_| no_details());
        row.details_version += 1;
        save_row(db, &row, false).await?;
        Ok(Restored {
            version: row.details_version,
            ..Restored::default()
        })
    }
}
