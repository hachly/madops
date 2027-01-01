// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use madops_base::Platform;
use madops_base::db::{Database, Param, Row};
use madops_base::error::Error;
use madops_base::front::erasing::{COURSE_VIDEOS, FILES_OF_THE_GONE, PORTION_ROWS, Pass, erase_in_portions, is_on, may_erase};
use madops_base::front::log::report_error;
use madops_base::json::iso_ms;
use madops_base::kit::read_claims;
use madops_base::params;
use serde_json::json;

use super::storage::video_prefix;
use crate::deps::Deps;
use crate::tools::course_copy::signing_key;

pub const WORKER: &str = "memberships.removals";
const REMOVING: Duration = Duration::from_secs(300);

const DUE: &str = "SELECT v.sub_account_id, v.account_id, v.id, v.size_bytes AS bytes, 0 AS hours, 'its time in the trash is over' AS because
                 FROM membership_videos v WHERE v.purged_at IS NULL AND v.deleted_at <= $1::timestamptz - tenancy.trash_time() ORDER BY v.deleted_at";

const LEAVING: &str = "INSERT INTO membership_removals (folder, what, sub_account)
    WITH leaving AS (SELECT s.id FROM sub_accounts s JOIN accounts a ON a.id = s.account_id WHERE s.deleted_at IS NOT NULL OR a.closed_at IS NOT NULL)
    SELECT 'sub-accounts/' || l.id || '/', $1::text, l.id FROM leaving l
    UNION SELECT 'live-recordings/' || r.room || '/', $1::text, l.id
      FROM (SELECT sub_account_id, room FROM membership_live_sessions UNION SELECT sub_account_id, room FROM sites_webinar_rooms) r JOIN leaving l ON l.id = r.sub_account_id
    ON CONFLICT DO NOTHING";

fn waiting(what: &str) -> String {
    let there = if what == COURSE_VIDEOS {
        "membership_videos v WHERE v.purged_at IS NULL AND 'sub-accounts/' || v.sub_account_id || '/videos/' || v.id || '/' = d.folder"
    } else {
        "sub_accounts s JOIN accounts a ON a.id = s.account_id WHERE s.id = d.sub_account AND s.purged_at IS NULL AND a.purged_at IS NULL"
    };
    format!("FROM membership_removals d WHERE d.what = '{what}' AND d.removed_at IS NULL AND NOT EXISTS (SELECT 1 FROM {there})")
}

async fn rows(platform: &Platform, sql: &str, params: &[Param]) -> Result<Vec<Row>, Error> {
    Ok(Database::borrow(&platform.database.migrator).await?.query(sql, params).await?)
}

async fn named_by_copies(platform: &Platform, own: &Deps) -> Result<BTreeSet<String>, Error> {
    let refs = rows(
        platform,
        "SELECT s.account_id, r #>> '{}' AS ref FROM snapshot_versions s, jsonb_path_query(s.content, '$.**.video.ref') r
         UNION SELECT i.account_id, r #>> '{}' FROM shared_item_versions i, jsonb_path_query(i.definition, '$.**.video.ref') r",
        &[],
    )
    .await?;
    let key = signing_key(&own.player_key);
    Ok(refs
        .iter()
        .filter_map(|row| read_claims(&key, &row.string("ref")).filter(|claims| claims["a"].as_str() == Some(row.string("account_id").as_str())))
        .filter_map(|claims| Some(video_prefix(claims["s"].as_str()?, claims["v"].as_str()?)))
        .collect())
}

fn video_of(key: &str) -> String {
    match key.splitn(5, '/').collect::<Vec<_>>()[..] {
        ["sub-accounts", sub_account, "videos", video, _] => video_prefix(sub_account, video),
        _ => key.to_owned(),
    }
}

pub async fn remove_files(platform: Platform, pass: Pass) -> Result<(), Error> {
    let Some(own) = platform.seams.find::<Deps>() else { return Ok(()) };
    let now = iso_ms(platform.now());
    let erase = format!(
        "WITH {PORTION_ROWS}, gone AS (
            UPDATE membership_videos v SET purged_at = now(), version = v.version + 1 FROM due
             WHERE v.sub_account_id = due.sub_account_id AND v.account_id = due.account_id AND v.id = due.id AND v.purged_at IS NULL
               AND v.deleted_at <= '{now}'::timestamptz - tenancy.trash_time()
            RETURNING v.sub_account_id, v.id)
          INSERT INTO membership_removals (folder, what, sub_account)
          SELECT 'sub-accounts/' || g.sub_account_id || '/videos/' || g.id || '/', '{COURSE_VIDEOS}', g.sub_account_id FROM gone g ON CONFLICT DO NOTHING"
    );
    erase_in_portions(&platform.database, pass, COURSE_VIDEOS, DUE, &[Param::from(now)], &erase).await?;

    rows(&platform, LEAVING, params![FILES_OF_THE_GONE]).await?;
    for row in rows(&platform, &format!("SELECT d.folder {} AND d.files IS NULL", waiting(FILES_OF_THE_GONE)), &[]).await? {
        let folder = row.string("folder");
        let found = own.store.list(&folder).await?;
        let bytes = found.iter().map(|(_, size)| *size as i64).sum::<i64>();
        rows(&platform, "UPDATE membership_removals SET files = $2, bytes = $3 WHERE folder = $1", params![folder, found.len() as i64, bytes]).await?;
    }
    let sums = rows(
        &platform,
        &format!("SELECT count(DISTINCT d.sub_account)::bigint AS places, coalesce(sum(d.files), 0)::bigint AS files, coalesce(sum(d.bytes), 0)::bigint AS bytes {}", waiting(FILES_OF_THE_GONE)),
        &[],
    )
    .await?;
    let sum = |column: &str| sums.first().and_then(|row| row.i64(column)).unwrap_or(0);
    let line = json!({ "subAccounts": sum("places"), "files": sum("files"), "megabytes": (sum("bytes") as f64 / 100_000.0).round() / 10.0 });
    let whole = may_erase(pass, FILES_OF_THE_GONE, line);

    let started = Instant::now();
    for what in [(COURSE_VIDEOS, is_on(COURSE_VIDEOS)), (FILES_OF_THE_GONE, whole)].into_iter().filter_map(|(what, goes)| goes.then_some(what)) {
        let listed = rows(&platform, &format!("SELECT d.folder {} ORDER BY d.created_at", waiting(what)), &[]).await?;
        if listed.is_empty() {
            continue;
        }
        let copied = named_by_copies(&platform, &own).await?;
        for row in listed {
            let folder = row.string("folder");
            match remove_folder(&platform, &own, what, &folder, &copied, started).await {
                Ok(true) => {
                    rows(&platform, "UPDATE membership_removals SET removed_at = now() WHERE folder = $1", params![folder]).await?;
                }
                Ok(false) => {}
                Err(error) => report_error(WORKER, &error.to_string()),
            }
        }
    }
    Ok(())
}

async fn remove_folder(platform: &Platform, own: &Deps, what: &str, folder: &str, copied: &BTreeSet<String>, started: Instant) -> Result<bool, Error> {
    let parts: BTreeSet<String> = own.store.list(folder).await?.iter().map(|(key, _)| video_of(key)).collect();
    let still = format!("SELECT 1 {} AND d.folder = $1", waiting(what));
    let mut empty = true;
    for part in parts {
        if copied.contains(&part) {
            empty = false;
            continue;
        }
        if started.elapsed() > REMOVING || rows(platform, &still, params![folder]).await?.is_empty() {
            return Ok(false);
        }
        own.store.remove(&part).await?;
    }
    Ok(empty)
}
