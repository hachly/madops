// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;
use std::sync::{Mutex, PoisonError};

use madops_base_core::db::{Database, Param};
use madops_base_core::error::Error;
use serde_json::{Value, json};

use crate::log::{Severity, log};

pub const ERASE_EVERY_MS: u64 = 3_600_000;
const PORTION: usize = 20;

pub const PORTION_ROWS: &str = "due AS (SELECT * FROM unnest($1::uuid[], $2::uuid[], $3::uuid[]) AS x(sub_account_id, account_id, id))";

pub const MEDIA_FILES: &str = "media files in the trash";
pub const SITES: &str = "Sites in the trash";
pub const SITE_UPLOADS: &str = "uploads of purged Sites";
pub const SITE_DOMAINS: &str = "domains of purged Sites";
pub const RECORD_FILES: &str = "files of purged Records and files deleted from a Record";
pub const COURSE_VIDEOS: &str = "course videos in the trash";
pub const FILES_OF_THE_GONE: &str = "files of closed Accounts and deleted Sub-accounts";
pub const CALL_RECORDINGS: &str = "call recordings";
pub const RECORDINGS_AT_TWILIO: &str = "call recordings at Twilio";
pub const CONVERSATIONS: &str = "conversations in the trash";
pub const EXPORT_FILES: &str = "files of exports made 30 days ago";
pub const CLOSED_NUMBERS: &str = "phone numbers of closed Accounts and deleted Sub-accounts";

const ON: &[&str] = &[EXPORT_FILES];

pub fn is_on(what: &str) -> bool {
    ON.contains(&what)
}

const MADE: &str = "to_timestamp(('x' || translate(substring(id::text from '([0-9a-f]{8}-[0-9a-f]{4})-7[0-9a-f]{3}-[0-9a-f]{4}-[0-9a-f]{12}$'), '-', ''))::bit(48)::bigint / 1000.0)";

static TOLD: Mutex<BTreeSet<&'static str>> = Mutex::new(BTreeSet::new());

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Pass {
    Worker,
    Now,
}

pub fn may_erase(pass: Pass, what: &'static str, mut line: Value) -> bool {
    line["what"] = json!(what);
    if !is_on(what) {
        log(Severity::Info, "counted, not deleted", line);
        return false;
    }
    let waits = pass == Pass::Worker && TOLD.lock().unwrap_or_else(PoisonError::into_inner).insert(what);
    line["deletion"] = json!(if waits { "in an hour" } else { "now" });
    log(Severity::Info, "due for deletion", line);
    !waits
}

pub async fn erase_in_portions(database: &Database, pass: Pass, what: &'static str, due: &str, params: &[Param], erase: &str) -> Result<(), Error> {
    let db = Database::borrow(&database.migrator).await?;
    let sums = db
        .query(
            &format!(
                "WITH d AS ({due}) SELECT count(*)::bigint AS files, coalesce(sum(bytes), 0)::bigint AS bytes, min({MADE})::date::text AS oldest, count(*) FILTER (WHERE hours > 0)::bigint AS waiting, count(*) FILTER (WHERE hours IS NULL)::bigint AS staying,
                   (SELECT jsonb_object_agg(because, files) FROM (SELECT because, count(*) AS files FROM d GROUP BY 1) r) AS because FROM d"
            ),
            params,
        )
        .await?;
    let sum = sums.first();
    let [files, bytes, waiting, staying] = ["files", "bytes", "waiting", "staying"].map(|column| sum.and_then(|row| row.i64(column)).unwrap_or(0));
    let because = sum.map(|row| row.value("because"));
    let line = json!({ "files": files, "megabytes": (bytes as f64 / 100_000.0).round() / 10.0, "oldest": sum.and_then(|row| row.str("oldest")), "because": because, "waiting": waiting, "staying": staying });
    if !may_erase(pass, what, line) {
        return Ok(());
    }
    let listed = db.query(&format!("SELECT * FROM ({due}) d WHERE hours = 0 LIMIT 10000"), params).await?;
    let mut failed = None;
    for portion in listed.chunks(PORTION) {
        let ids = ["sub_account_id", "account_id", "id"].map(|column| Param::array(&portion.iter().map(|row| row.string(column)).collect::<Vec<_>>()));
        let done = database.system(|db| async move { Ok(db.execute(erase, &ids).await?) }).await;
        failed = done.err().or(failed);
    }
    failed.map_or(Ok(()), Err)
}
