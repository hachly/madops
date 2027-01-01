// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};

use madops_base::Platform;
use madops_base::context::{Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::json::iso_ms;
use madops_base::record::state::lock_records;
use madops_base::record::{Place, db_of, place_of, rows, text};
use madops_base::runtime::CallOptions;
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::{Surface, Tool, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::availability::NOT_TRASHED;
use crate::booking::{BOOKING_KIND, BookingRow, DAYS_WAIT, booking_saved, keep_occurrence_facts, load_bookings, moved_again};
use crate::defs;
use crate::schemas::id;

pub const METRICS_BACKFILL: &str = "calendars.bookings.metrics.backfill";

const BATCH: usize = 25;

pub const BACKFILL_EVERY_MS: u64 = 60_000;

static WAITING: LazyLock<String> = LazyLock::new(|| format!("((recurrence IS NOT NULL AND NOT occurrence_facts) OR {DAYS_WAIT}) AND {NOT_TRASHED}"));

async fn with_days(db: &Db, place: &Place, mut row: BookingRow) -> Result<BookingRow, Error> {
    let changes = rows(
        db,
        "SELECT e.at, l.before, l.after FROM activity_log_lines l JOIN activity_log e ON e.account_id = l.account_id AND e.id = l.entry_id
          WHERE l.account_id = $1 AND l.sub_account_id = $2 AND l.record_kind = $3 AND l.record_id = $4 AND l.after IS NOT NULL ORDER BY l.version_after",
        &[text(&place.account_id), text(&place.sub_account_id), text(BOOKING_KIND), text(&row.id)],
    )
    .await?;
    let count = |v: &Value| v.get("reschedules").and_then(Value::as_i64).unwrap_or(i64::from(v["state"] == "moved"));
    let mut moved_at = json!([]);
    let mut exceptions = row.exceptions_raw.clone();
    for change in &changes {
        let (before, after, at) = (change.value("before"), change.value("after"), change.ms("at").unwrap_or(0));
        if count(&after) > count(&before) {
            moved_at = moved_again(&moved_at, count(&after), at);
        }
        let own = |state: &Value, date: &Value| state["exceptions"].as_array().into_iter().flatten().find(|e| e["originalDate"] == *date).cloned().unwrap_or(Value::Null);
        for e in exceptions.as_array_mut().into_iter().flatten() {
            let (was, now) = (own(&before, &e["originalDate"]), own(&after, &e["originalDate"]));
            if e["state"] == "cancelled" && now["state"] == "cancelled" && was["state"] != "cancelled" {
                e["cancelledAt"] = json!(iso_ms(at));
            }
            if count(&now) > count(&was) {
                e["movedAt"] = moved_again(&e["movedAt"], count(&now), at);
            }
        }
    }
    db.execute(
        "UPDATE bookings SET moved_at = $4::jsonb, exceptions = $5::jsonb WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(&row.id), Param::json(&moved_at), Param::json(&exceptions)],
    )
    .await?;
    row.moved_at = moved_at;
    row.set_exceptions(exceptions);
    Ok(row)
}

async fn backfill(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let asked: Vec<String> = input["ids"].as_array().into_iter().flatten().filter_map(|id| id.as_str().map(str::to_owned)).collect();
    lock_records(db, &place, &asked).await?;
    let sql = format!("SELECT id FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND {} ORDER BY id", *WAITING);
    let ids: Vec<String> = rows(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), Param::array(&asked)]).await?.iter().map(|r| r.string("id")).collect();
    if ids.is_empty() {
        return Ok(kept(&ctx, json!({ "bookings": 0 })));
    }
    for row in load_bookings(db, &place, &ids).await? {
        let after = keep_occurrence_facts(db, &place, row.clone()).await?;
        let after = if after.moved_at.is_null() { with_days(db, &place, after).await? } else { after };
        booking_saved(&ctx, Some(&row), &after)?;
    }
    Ok(json!({ "bookings": ids.len() }))
}

pub fn tools() -> Vec<Tool> {
    vec![Tool {
        input: z::object([("ids", z::array(id()).min(1).max(BATCH))]),
        output: z::object([("bookings", z::number().int())]),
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
    let sql = format!(
        "SELECT account_id, sub_account_id, id FROM bookings WHERE {}
          AND EXISTS (SELECT 1 FROM sub_accounts s JOIN accounts a ON a.id = s.account_id WHERE s.account_id = bookings.account_id AND s.id = bookings.sub_account_id
            AND s.deleted_at IS NULL AND s.paused_at IS NULL AND a.closed_at IS NULL AND a.purged_at IS NULL)
          ORDER BY account_id, sub_account_id, id",
        *WAITING
    );
    let found = platform.database.system(|db| async move { Ok(db.query(&sql, &[]).await?) }).await?;
    for here in found.chunk_by(|a, b| a.string("sub_account_id") == b.string("sub_account_id")) {
        let place = Place { account_id: here[0].string("account_id"), sub_account_id: here[0].string("sub_account_id") };
        let ids: Vec<String> = here.iter().map(|row| row.string("id")).collect();
        for some in ids.chunks(BATCH) {
            if recount(platform, &place, some).await.is_ok() {
                continue;
            }
            for id in some {
                if let Err(why) = recount(platform, &place, std::slice::from_ref(id)).await {
                    on_error(&format!("booking {id} in {}: {why}", place.sub_account_id));
                }
            }
        }
    }
    Ok(())
}

async fn recount(platform: &Platform, place: &Place, ids: &[String]) -> Result<(), String> {
    let tenant = TenantContext::new(place.account_id.clone(), Some(place.sub_account_id.clone()), Principal::new(PrincipalKind::System, "calendars.metrics-backfill"), 1);
    let mut call = CallOptions::new(tenant, Surface::Workflow);
    call.operation_id = Some(json!(format!("calendars-metrics-backfill-{}", new_id())));
    match platform.runtime().run(METRICS_BACKFILL, json!({ "ids": ids }), call).await.into_result() {
        Ok(_) => Ok(()),
        Err(error) => Err(format!("{}: {}", error.code.as_str(), error.message)),
    }
}
