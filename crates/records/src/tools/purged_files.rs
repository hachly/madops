// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use madops_base::Platform;
use madops_base::db::{Database, Db, Param};
use madops_base::error::Error;
use madops_base::front::erasing::{EXPORT_FILES, PORTION_ROWS, Pass, RECORD_FILES, erase_in_portions, is_on};
use madops_base::front::log::{Severity, log};
use madops_base::record::exports::{EXPORT_DAYS, EXPORT_KINDS};
use serde_json::json;

pub const WORKER: &str = "records.purged-files";
pub const EXPORTS_WORKER: &str = "records.old-exports";
const SEARCH_EVERY: Duration = Duration::from_secs(24 * 3_600);
const GONE: &str = "what they belonged to is purged";
const TRASHED: &str = "deleted from their Record, and their time in the trash is over";
const UUID: &str = "[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}";

type Named = BTreeMap<String, String>;

static SEARCHED: Mutex<Option<(Instant, Named)>> = Mutex::new(None);

async fn mentioned(db: &Db, keys: &[String]) -> Result<Named, Error> {
    let mut found = Named::new();
    if keys.is_empty() {
        return Ok(found);
    }
    let tables = db
        .query(
            "SELECT c.oid::regclass::text AS name, string_agg(format('x.%I::text', a.attname), ', ') AS columns FROM pg_class c
               JOIN pg_namespace n ON n.oid = c.relnamespace AND n.nspname NOT IN ('pg_catalog', 'information_schema')
               JOIN pg_attribute a ON a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped AND a.attname <> 'storage_key'
                AND a.atttypid = ANY ('{text,varchar,json,jsonb,text[],varchar[]}'::regtype[])
              WHERE c.relkind IN ('r', 'p') AND NOT c.relispartition AND c.relname <> 'record_file_blobs' GROUP BY 1 ORDER BY 1",
            &[],
        )
        .await?;
    for table in &tables {
        let (name, columns) = (table.string("name"), table.string("columns"));
        let sql = format!("SELECT DISTINCT named.key AS key FROM {name} x, regexp_matches(concat_ws(' ', {columns}), '([0-9a-f-]{{36}}/[0-9A-Za-z_-]+/[0-9A-Za-z_-]+)(/[0-9A-Za-z_-]+)?', 'g') AS hit (parts), LATERAL (VALUES (hit.parts[1]), (hit.parts[1] || hit.parts[2])) AS named (key) WHERE named.key = ANY ($1::text[])");
        for row in db.query(&sql, &[Param::array(keys)]).await? {
            found.entry(row.string("key")).or_insert_with(|| name.clone());
        }
    }
    Ok(found)
}

async fn tell_who_names_them(db: &Db, naming: &[String]) -> Result<(), Error> {
    let counts: String = naming
        .iter()
        .enumerate()
        .map(|(i, table)| format!(", count(*) FILTER (WHERE EXISTS (SELECT 1 FROM {table} x WHERE x.sub_account_id = b.sub_account_id AND x.storage_key = b.storage_key))::bigint AS t{i}"))
        .collect();
    let found = db.query_opt(&format!("SELECT count(*)::bigint AS files{counts} FROM record_file_blobs b WHERE octet_length(b.content) > 0"), &[]).await?;
    let count = |column: &str| found.as_ref().and_then(|row| row.i64(column)).unwrap_or(0);
    let by: BTreeMap<&String, i64> = naming.iter().enumerate().map(|(i, table)| (table, count(&format!("t{i}")))).collect();
    log(Severity::Info, "stored files, and how many each table names", json!({ "files": count("files"), "namedBy": by }));
    Ok(())
}

async fn naming_tables(db: &Db) -> Result<Vec<String>, Error> {
    let found = db
        .query(
            "SELECT c.oid::regclass::text AS name FROM pg_attribute a JOIN pg_class c ON c.oid = a.attrelid AND c.relkind IN ('r', 'p') AND NOT c.relispartition
              WHERE a.attname = 'storage_key' AND NOT a.attisdropped AND c.relname <> 'record_file_blobs' ORDER BY 1",
            &[],
        )
        .await?;
    Ok(found.iter().map(|table| table.string("name")).collect())
}

fn named_elsewhere(naming: &[String], row: &str) -> String {
    naming
        .iter()
        .filter(|table| !["owned_files", "record_files"].contains(&table.as_str()))
        .map(|table| format!(" AND NOT EXISTS (SELECT 1 FROM {table} x WHERE x.sub_account_id = {row}.sub_account_id AND x.storage_key = {row}.storage_key)"))
        .collect()
}

pub async fn erase_old_exports(platform: Platform, pass: Pass) -> Result<(), Error> {
    let db = Database::borrow(&platform.database.migrator).await?;
    let kinds = EXPORT_KINDS.map(|kind| format!("'{kind}'")).join(", ");
    let old = format!(
        "o.owner_kind IN ({kinds}) AND o.deleted_at IS NULL AND o.created_at <= now() - interval '{EXPORT_DAYS} days'
          AND NOT EXISTS (SELECT 1 FROM record_files x WHERE x.sub_account_id = o.sub_account_id AND x.storage_key = o.storage_key)
          AND NOT EXISTS (SELECT 1 FROM owned_files x WHERE x.sub_account_id = o.sub_account_id AND x.storage_key = o.storage_key AND x.id <> o.id AND x.deleted_at IS NULL){}",
        named_elsewhere(&naming_tables(&db).await?, "o")
    );
    drop(db);
    let due = format!("SELECT o.sub_account_id, o.account_id, o.id, o.size AS bytes, 0 AS hours, o.owner_kind AS because FROM owned_files o WHERE {old} ORDER BY o.created_at");
    let erase = format!(
        "WITH {PORTION_ROWS}, gone AS (
            UPDATE owned_files o SET deleted_at = now(), version = o.version + 1 FROM due
             WHERE o.sub_account_id = due.sub_account_id AND o.account_id = due.account_id AND o.id = due.id AND {old}
            RETURNING o.sub_account_id, o.account_id, o.storage_key)
          DELETE FROM record_file_blobs b USING gone WHERE b.sub_account_id = gone.sub_account_id AND b.account_id = gone.account_id AND b.storage_key = gone.storage_key"
    );
    erase_in_portions(&platform.database, pass, EXPORT_FILES, &due, &[], &erase).await
}

pub async fn erase_purged(platform: Platform, pass: Pass) -> Result<(), Error> {
    let db = Database::borrow(&platform.database.migrator).await?;
    let naming = naming_tables(&db).await?;
    let elsewhere = named_elsewhere(&naming, "b");
    let left = "(o.owner_kind = 'contact-data-export' AND NOT EXISTS (SELECT 1 FROM contact_data_exports e WHERE e.sub_account_id = o.sub_account_id AND e.id = o.owner_id)
              OR o.owner_kind = 'membership-share' AND NOT EXISTS (SELECT 1 FROM membership_file_shares s WHERE s.sub_account_id = o.sub_account_id AND s.id = o.owner_id)
              OR o.owner_kind = 'mail-file' AND NOT EXISTS (SELECT 1 FROM message_attachments m WHERE m.sub_account_id = o.sub_account_id AND m.id = o.owner_id))";
    let orphaned = format!(
        "split_part(b.storage_key, '/', 2) SIMILAR TO 'contact-data-export|membership-share|mail-file|inbound|{UUID}'
          AND NOT EXISTS (SELECT 1 FROM owned_files o WHERE o.sub_account_id = b.sub_account_id AND o.storage_key = b.storage_key AND NOT {left})
          AND NOT EXISTS (SELECT 1 FROM record_files x WHERE x.sub_account_id = b.sub_account_id AND x.storage_key = b.storage_key AND (x.deleted_at IS NULL OR x.deleted_at > now() - tenancy.trash_time())){elsewhere}"
    );

    let due = format!(
        "WITH loose AS (SELECT b.sub_account_id, b.account_id, b.storage_key, octet_length(b.content) AS bytes, split_part(b.storage_key, '/', 2) AS part,
                               EXISTS (SELECT 1 FROM record_files x WHERE x.sub_account_id = b.sub_account_id AND x.storage_key = b.storage_key) AS trashed,
                               substring(b.storage_key from '^[^/]+/[^/]+/({UUID})$')::uuid AS file_id FROM record_file_blobs b WHERE {orphaned}),
         has AS (SELECT DISTINCT ON (a.account_id, a.sub_account_id, a.record_id) a.sub_account_id, a.after #> '{{attached,files}}' AS files
                   FROM (SELECT DISTINCT account_id, sub_account_id FROM loose) l
                   JOIN activity_log_lines a ON a.account_id = l.account_id AND a.sub_account_id = l.sub_account_id AND a.record_kind IN ('company', 'contact') AND a.after ? 'attached'
                   JOIN records r ON r.sub_account_id = a.sub_account_id AND r.account_id = a.account_id AND r.id = a.record_id
                  ORDER BY a.account_id, a.sub_account_id, a.record_id, a.version_after DESC),
         told AS (SELECT l.*, f.after IS NULL AS untold, f.after ->> 'deletedAt' IS NOT NULL AS deleted, (f.after ->> 'noteId')::uuid AS note_id, (f.after ->> 'recordId')::uuid AS record_id FROM loose l
                    LEFT JOIN LATERAL (SELECT a.after FROM activity_log_lines a WHERE a.account_id = l.account_id AND a.sub_account_id = l.sub_account_id AND a.record_kind = 'file' AND a.record_id = l.file_id
                                        ORDER BY a.version_after DESC LIMIT 1) f ON true)
         SELECT sub_account_id, account_id, storage_key AS id, bytes, because, CASE WHEN because IN ('{GONE}', '{TRASHED}') THEN 0 END AS hours FROM (
           SELECT t.*, CASE
             WHEN t.storage_key = ANY ($1::text[]) THEN 'named where no file is expected'
             WHEN t.trashed THEN '{TRASHED}'
             WHEN t.deleted OR t.part IN ('contact-data-export', 'membership-share', 'mail-file') THEN '{GONE}'
             WHEN EXISTS (SELECT 1 FROM record_note_records n WHERE n.sub_account_id = t.sub_account_id AND n.account_id = t.account_id AND n.note_id = t.note_id) THEN 'on a note that a Record still has'
             WHEN EXISTS (SELECT 1 FROM has WHERE has.sub_account_id = t.sub_account_id AND has.files ? t.file_id::text) THEN 'in the files of a Record that is still there'
             WHEN EXISTS (SELECT 1 FROM records r WHERE r.sub_account_id = t.sub_account_id AND r.account_id = t.account_id AND r.id = t.record_id) THEN 'on a Record that is still there'
             WHEN t.part = 'inbound' THEN 'came with a mail, so nothing says whose it was'
             WHEN t.untold THEN 'not in the Activity log'
             ELSE '{GONE}' END AS because FROM told t) w"
    );
    let named = {
        let last = SEARCHED.lock().unwrap_or_else(PoisonError::into_inner).clone();
        match last {
            Some((at, named)) if pass == Pass::Worker && !is_on(RECORD_FILES) && at.elapsed() < SEARCH_EVERY => named,
            _ => {
                tell_who_names_them(&db, &naming).await?;
                let going = db.query(&format!("SELECT id FROM ({due}) d WHERE hours = 0"), &[Param::array(&[] as &[String])]).await?;
                let named = mentioned(&db, &going.iter().map(|row| row.string("id")).collect::<Vec<_>>()).await?;
                *SEARCHED.lock().unwrap_or_else(PoisonError::into_inner) = Some((Instant::now(), named.clone()));
                named
            }
        }
    };
    let erase = format!(
        "WITH due AS (SELECT * FROM unnest($1::uuid[], $2::uuid[], $3::text[]) AS x(sub_account_id, account_id, storage_key)), gone AS (
            DELETE FROM record_file_blobs b USING due
             WHERE b.sub_account_id = due.sub_account_id AND b.account_id = due.account_id AND b.storage_key = due.storage_key AND {orphaned}
            RETURNING b.sub_account_id, b.storage_key),
          listed AS (DELETE FROM record_files f USING gone WHERE f.sub_account_id = gone.sub_account_id AND f.storage_key = gone.storage_key)
          DELETE FROM owned_files o USING gone WHERE o.sub_account_id = gone.sub_account_id AND o.storage_key = gone.storage_key"
    );
    erase_in_portions(&platform.database, pass, RECORD_FILES, &due, &[Param::array(&named.keys().cloned().collect::<Vec<_>>())], &erase).await?;
    if named.is_empty() {
        return Ok(());
    }
    let places: BTreeSet<&String> = named.values().collect();
    Err(Error::other(format!("{} stored files stay, because a place that is not known to hold files names them: {}", named.len(), places.into_iter().cloned().collect::<Vec<_>>().join(", "))))
}
