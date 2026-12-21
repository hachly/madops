// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::Platform;
use madops_base::context::{BusinessEventInput, ChangeLine};
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::json::iso_ms;
use madops_base::tenant::{Principal, TenantContext};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::util::{derived_id, migrator};

pub const RESET_TOOL: &str = "auth.password-reset.complete";
pub const SESSIONS_ENDED: &str = "user-sessions-ended";
const SETTLE_MS: i64 = 2 * 60_000;
const HOURLY_AFTER_MS: i64 = 60 * 60_000;

pub fn reset_entry_id(user_id: &str, version: i64) -> String {
    derived_id(&["password-reset-entry", user_id, &version.to_string()])
}

pub fn reset_line(user_id: &str, ended_at_ms: i64) -> ChangeLine {
    let mut after = Map::new();
    after.insert("sessionsEndedAt".into(), Value::String(iso_ms(ended_at_ms)));
    ChangeLine::new(SESSIONS_ENDED, user_id, None, Some(after), None, 1)
}

pub fn reset_event(user_id: &str, brand_id: Option<&str>, host: &str) -> BusinessEventInput {
    let mut data = Map::new();
    data.insert("userId".into(), json!(user_id));
    data.insert("brandId".into(), brand_id.map_or(Value::Null, |b| json!(b)));
    data.insert("host".into(), json!(host));
    BusinessEventInput::new("auth.password-reset.completed", data)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResetTenant {
    pub sub_account_id: Option<String>,
    pub principal: Principal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brand_id: Option<String>,
}

async fn settle_one(platform: &Platform, m: &Db, row: &Row) -> Result<(), Error> {
    let account_id = row.string("account_id");
    let id = row.string("id");
    let there = m.query("SELECT 1 FROM activity_log WHERE account_id = $1 AND id = $2", &[Param::from(account_id.as_str()), Param::from(id.as_str())]).await?;
    if there.is_empty() {
        let kept: ResetTenant = serde_json::from_value(row.value("tenant")).map_err(|error| Error::other(format!("platform_reset_entries.tenant: {error}")))?;
        let mut tenant = TenantContext::new(account_id.clone(), kept.sub_account_id, kept.principal, 1);
        tenant.brand_id = kept.brand_id;
        let user_id = row.string("user_id");
        let ended_at = row.ms("ended_at").unwrap_or_default();
        let brand_id = row.str("brand_id");
        platform
            .runtime()
            .log_standing(&tenant, RESET_TOOL, &id, reset_line(&user_id, ended_at), vec![reset_event(&user_id, brand_id.as_deref(), &row.string("host"))])
            .await?;
    }
    m.query("DELETE FROM public.platform_reset_entries WHERE account_id = $1 AND id = $2", &[Param::from(account_id.as_str()), Param::from(id.as_str())]).await?;
    Ok(())
}

fn report(platform: &Platform, error: &Error) {
    #[cfg(feature = "harness")]
    {
        let _ = platform;
        madops_base::front::harness::unexpected(&error.to_string(), "platform.notifications (worker)");
    }
    #[cfg(not(feature = "harness"))]
    {
        madops_base::front::signals::Failures::of(&platform.seams).count();
        madops_base::front::log::report_error("platform.worker", &error.to_string());
    }
}

pub async fn sweep(platform: &Platform) -> Result<(), Error> {
    let now = platform.now();
    let m = migrator(platform).await?;
    let rows = m
        .query(
            "SELECT account_id::text, id::text, user_id::text, ended_at, tenant, brand_id::text, host FROM public.platform_reset_entries
          WHERE ended_at <= $1 AND (retry_at IS NULL OR retry_at <= $2) ORDER BY ended_at LIMIT 100",
            &[Param::from(iso_ms(now - SETTLE_MS)), Param::from(iso_ms(now))],
        )
        .await?;
    for row in &rows {
        if let Err(error) = settle_one(platform, &m, row).await {
            report(platform, &error);
            if now - row.ms("ended_at").unwrap_or_default() > HOURLY_AFTER_MS {
                m.query(
                    "UPDATE public.platform_reset_entries SET retry_at = $3 WHERE account_id = $1 AND id = $2",
                    &[Param::from(row.string("account_id")), Param::from(row.string("id")), Param::from(iso_ms(now + HOURLY_AFTER_MS))],
                )
                .await?;
            }
        }
    }
    Ok(())
}
