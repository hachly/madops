// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::atomic::{AtomicBool, Ordering};

use madops_base::Platform;
use madops_base::context::{Ctx, kept};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::record::state::lock_records;
use madops_base::record::{db_of, place_of, rows, text};
use madops_base::runtime::CallOptions;
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::{Surface, Tool, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::booking::{booking_saved, keep_occurrence_facts, load_bookings};
use crate::defs;

pub const METRICS_BACKFILL: &str = "calendars.bookings.metrics.backfill";

const BATCH: usize = 25;

pub const BACKFILL_EVERY_MS: u64 = 60_000;

async fn backfill(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let waiting = rows(
        db,
        "SELECT id FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND recurrence IS NOT NULL AND NOT occurrence_facts ORDER BY id LIMIT $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(&(BATCH + 1).to_string())],
    )
    .await?;
    let ids: Vec<String> = waiting.iter().take(BATCH).map(|r| r.string("id")).collect();
    if ids.is_empty() {
        return Ok(kept(&ctx, json!({ "series": 0, "more": false })));
    }
    lock_records(db, &place, &ids).await?;
    let mut series = 0;
    for row in load_bookings(db, &place, &ids).await? {
        if row.recurrence.is_none() || row.occurrence_facts {
            continue;
        }
        let after = keep_occurrence_facts(db, &place, row.clone()).await?;
        booking_saved(&ctx, Some(&row), &after)?;
        series += 1;
    }
    Ok(json!({ "series": series, "more": waiting.len() > BATCH }))
}

pub fn tools() -> Vec<Tool> {
    vec![Tool {
        input: z::object([]),
        output: z::object([("series", z::number().int()), ("more", z::boolean())]),
        handler: handler(backfill),
        ..defs::calendars_bookings_metrics_backfill()
    }]
}

static PASSED: AtomicBool = AtomicBool::new(false);

fn on_error(message: &str) {
    madops_base::front::log::report_error("calendars.metrics-backfill", message);
}

pub async fn backfill_once(platform: Platform) -> Result<(), Error> {
    if PASSED.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    if let Err(error) = backfill_pass(&platform).await {
        on_error(&error.to_string());
    }
    Ok(())
}

async fn backfill_pass(platform: &Platform) -> Result<(), Error> {
    let places = platform
        .database
        .system(|db| async move { Ok(db.query("SELECT DISTINCT account_id, sub_account_id FROM bookings WHERE recurrence IS NOT NULL AND NOT occurrence_facts", &[]).await?) })
        .await?;
    for place in places {
        let account_id = place.string("account_id");
        let sub_account_id = place.string("sub_account_id");
        for _ in 0..1000 {
            let tenant = TenantContext::new(account_id.clone(), Some(sub_account_id.clone()), Principal::new(PrincipalKind::System, "calendars.metrics-backfill"), 1);
            let mut call = CallOptions::new(tenant, Surface::Workflow);
            call.operation_id = Some(json!(format!("calendars-metrics-backfill-{}", new_id())));
            let result = platform.runtime().run(METRICS_BACKFILL, json!({}), call).await;
            match result.into_result() {
                Err(error) => {
                    on_error(&format!("{METRICS_BACKFILL} in {sub_account_id}: {}: {}", error.code.as_str(), error.message));
                    break;
                }
                Ok(data) => {
                    if data.get("more") != Some(&Value::Bool(true)) {
                        break;
                    }
                }
            }
        }
    }
    Ok(())
}
