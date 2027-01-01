// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use madops_base_core::context::CallResult;
use madops_base_core::db::Db;
use madops_base_core::error::{Error, ErrorCode};
use madops_base_core::params;
use madops_base_core::tenant::{PrincipalKind, TenantContext};
use madops_base_core::tool::ActionClass;

use crate::runtime::Runtime;

type Failed = (String, Option<String>, &'static str, String, &'static str);
pub(crate) type Failures = Mutex<BTreeMap<Failed, i32>>;

impl Runtime {
    pub(crate) fn note_failure(&self, name: &str, tenant: &TenantContext, result: &CallResult) {
        let CallResult::Err(error) = result else { return };
        let by = &tenant.principal;
        let person = match by.kind {
            PrincipalKind::User => by.on_behalf_of.is_none(),
            PrincipalKind::ConnectedAssistant | PrincipalKind::InAppAssistant => by.on_behalf_of.is_some(),
            _ => false,
        };
        let waits = matches!(error.code, ErrorCode::ApprovalRequired | ErrorCode::OperationInProgress);
        let writes = self.0.registry.get(name).is_some_and(|tool| tool.action_class != ActionClass::Read);
        let Some(database) = self.0.database.clone().filter(|_| person && writes && !waits) else { return };
        let key = (tenant.account_id.clone(), tenant.sub_account_id.clone(), by.kind.as_str(), name.to_owned(), error.code.as_str());
        let first = {
            let mut waiting = self.0.failures.lock().unwrap_or_else(PoisonError::into_inner);
            let first = waiting.is_empty();
            *waiting.entry(key).or_default() += 1;
            first
        };
        if !first {
            return;
        }
        let this = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let failed = std::mem::take(&mut *this.0.failures.lock().unwrap_or_else(PoisonError::into_inner));
            if let Err(error) = database.system(|db| async move { keep(&db, failed).await }).await {
                this.report(&error.to_string(), "tool_failures");
            }
        });
    }
}

async fn keep(db: &Db, failed: BTreeMap<Failed, i32>) -> Result<(), Error> {
    for ((account, sub_account, by, tool, code), count) in failed {
        db.execute(
            "INSERT INTO tool_failures (account_id, sub_account_id, principal_kind, tool, code, count)
             SELECT a.id, $2::uuid, $3::text, $4::text, $5::text, $6::int FROM accounts a
              WHERE a.id = $1::uuid AND a.purged_at IS NULL
                AND ($2::uuid IS NULL OR EXISTS (SELECT 1 FROM sub_accounts s WHERE s.id = $2::uuid AND s.account_id = a.id))
             ON CONFLICT ON CONSTRAINT tool_failures_key DO UPDATE SET count = tool_failures.count + excluded.count, last_at = excluded.last_at",
            params![account, sub_account, by, tool, code, count],
        )
        .await?;
    }
    Ok(())
}

pub async fn sweep_failures(db: &Db) -> Result<u64, Error> {
    Ok(db.execute("DELETE FROM tool_failures WHERE day < current_date - 90", &[]).await?)
}
