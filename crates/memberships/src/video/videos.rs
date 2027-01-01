// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::Platform;
use madops_base::context::{ChangeLine, Ctx};
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::record::state::Restored;
use madops_base::record::{Place, RecordUndoTarget, json_object, not_found, one, rows, text};
use serde_json::{Value, json};

use super::storage::{VideoStore, audio_key, source_key, stream_prefix};
use super::transcode::{DEFAULT_LIMITS, TranscodeError, TranscodeLimits, TranscodeUploads, Transcoder};
use crate::util::{at, big, iso_value, ms_of};

pub const VIDEO_LINE: &str = "membership-video";

#[derive(Clone, Debug, PartialEq)]
pub struct VideoRow {
    pub id: String,
    pub name: String,
    pub status: String,
    pub failure: Option<String>,
    pub content_type: String,
    pub size_bytes: String,
    pub storage_prefix: String,
    pub duration_seconds: Option<String>,
    pub renditions: Value,
    pub thumbnail: Option<String>,
    pub captions: Value,
    pub version: i64,
    pub created_at: i64,
    pub deleted_at: Option<i64>,
}

impl VideoRow {
    pub fn from_row(row: &Row) -> Self {
        Self {
            id: row.string("id"),
            name: row.string("name"),
            status: row.string("status"),
            failure: row.str("failure"),
            content_type: row.string("content_type"),
            size_bytes: row.string("size_bytes"),
            storage_prefix: row.string("storage_prefix"),
            duration_seconds: row.str("duration_seconds"),
            renditions: row.value("renditions"),
            thumbnail: row.str("thumbnail"),
            captions: row.value("captions"),
            version: big(row, "version"),
            created_at: ms_of(row, "created_at"),
            deleted_at: row.ms("deleted_at"),
        }
    }

    pub fn captions(&self) -> Vec<Value> {
        self.captions.as_array().cloned().unwrap_or_default()
    }
}

const COLUMNS: &str = "v.id, v.name, v.status, v.failure, v.content_type, v.size_bytes, v.storage_prefix, v.duration_seconds, v.renditions, v.thumbnail, v.captions, v.version, v.created_at, v.deleted_at";

pub async fn video_row(db: &Db, place: &Place, id: &str, lock: bool, trash: bool) -> Result<Option<VideoRow>, Error> {
    let sql = format!(
        "SELECT {COLUMNS} FROM membership_videos v WHERE v.sub_account_id = $1 AND v.account_id = $2 AND v.id = $3 {} {}",
        if trash { "" } else { "AND v.deleted_at IS NULL" },
        if lock { "FOR UPDATE" } else { "" }
    );
    Ok(one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(id)]).await?.map(|r| VideoRow::from_row(&r)))
}

pub async fn live_video(db: &Db, place: &Place, id: &str, lock: bool) -> Result<VideoRow, Error> {
    video_row(db, place, id, lock, false).await?.ok_or_else(|| not_found().into())
}

pub async fn list_videos(db: &Db, place: &Place) -> Result<Vec<VideoRow>, Error> {
    let sql = format!("SELECT {COLUMNS} FROM membership_videos v WHERE v.sub_account_id = $1 AND v.account_id = $2 AND v.deleted_at IS NULL ORDER BY v.created_at DESC, v.id LIMIT 500");
    Ok(rows(db, &sql, &[text(&place.sub_account_id), text(&place.account_id)]).await?.iter().map(VideoRow::from_row).collect())
}

pub struct NewVideo {
    pub id: String,
    pub name: String,
    pub content_type: String,
    pub size_bytes: i64,
    pub uploaded_by: Value,
}

pub async fn insert_video(db: &Db, place: &Place, at_ms: i64, v: NewVideo) -> Result<VideoRow, Error> {
    let sql = format!(
        "INSERT INTO membership_videos AS v (sub_account_id, account_id, id, name, status, content_type, size_bytes, storage_prefix, uploaded_by, created_at, updated_at)\n     VALUES ($1, $2, $3, $4, 'processing', $5, $6, $7, $8::jsonb, $9, $9) RETURNING {COLUMNS}"
    );
    let row = one(
        db,
        &sql,
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(&v.id),
            text(&v.name),
            text(&v.content_type),
            Param::from(v.size_bytes),
            text(stream_prefix(&place.sub_account_id, &v.id)),
            Param::json(&v.uploaded_by),
            at(at_ms),
        ],
    )
    .await?;
    row.map(|r| VideoRow::from_row(&r)).ok_or_else(|| Error::other("a new video came back empty"))
}

#[derive(Clone, Debug, Default)]
pub struct VideoPatch {
    pub name: Option<String>,
    pub captions: Option<Value>,
    pub deleted_at: Option<Option<i64>>,
}

pub async fn update_video(db: &Db, place: &Place, id: &str, at_ms: i64, patch: VideoPatch) -> Result<VideoRow, Error> {
    let sql = format!(
        "UPDATE membership_videos v SET name = coalesce($4, v.name), captions = coalesce($5::jsonb, v.captions),\n       deleted_at = CASE WHEN $6 THEN $7::timestamptz ELSE v.deleted_at END, updated_at = $8, version = v.version + 1\n      WHERE v.sub_account_id = $1 AND v.account_id = $2 AND v.id = $3 RETURNING {COLUMNS}"
    );
    let row = one(
        db,
        &sql,
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(id),
            Param::from(patch.name),
            patch.captions.as_ref().map_or(Param::Null, Param::json),
            Param::from(patch.deleted_at.is_some()),
            patch.deleted_at.flatten().map_or(Param::Null, at),
            at(at_ms),
        ],
    )
    .await?;
    row.map(|r| VideoRow::from_row(&r)).ok_or_else(|| not_found().into())
}

fn video_state(v: &VideoRow) -> Value {
    json!({ "name": v.name, "captions": v.captions, "deletedAt": iso_value(v.deleted_at) })
}

pub fn log_video(ctx: &Ctx, before: Option<&VideoRow>, after: &VideoRow) {
    ctx.activity.change(ChangeLine::new(VIDEO_LINE, after.id.clone(), before.map(|b| json_object(&video_state(b))), Some(json_object(&video_state(after))), before.map(|b| b.version), after.version));
}

pub struct VideoUndo;

#[async_trait]
impl RecordUndoTarget for VideoUndo {
    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        let row = one(db, "SELECT version FROM membership_videos WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND purged_at IS NULL FOR UPDATE", &[text(&place.sub_account_id), text(&place.account_id), text(id)]).await?;
        Ok(row.map(|r| big(&r, "version")))
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, s: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let row = if s.is_null() {
            one(
                db,
                "UPDATE membership_videos SET deleted_at = coalesce(deleted_at, now()), updated_at = now(), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version",
                &[text(&place.sub_account_id), text(&place.account_id), text(id)],
            )
            .await?
        } else {
            let name = match s.get("name") {
                None | Some(Value::Null) => json!("Video"),
                Some(n) => n.clone(),
            };
            let captions = match s.get("captions") {
                None | Some(Value::Null) => json!([]),
                Some(c) => c.clone(),
            };
            one(
                db,
                "UPDATE membership_videos SET name = $4, captions = $5::jsonb, deleted_at = $6::timestamptz, updated_at = now(), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version",
                &[text(&place.sub_account_id), text(&place.account_id), text(id), Param::from(name), Param::json(&captions), Param::from(s.get("deletedAt").cloned().unwrap_or(Value::Null))],
            )
            .await?
        };
        let row = row.ok_or_else(not_found)?;
        Ok(Restored { version: big(&row, "version"), ..Restored::default() })
    }
}

const MAX_ATTEMPTS: i64 = 3;

#[derive(Clone)]
pub struct VideoWorker {
    pub store: Arc<dyn VideoStore>,
    pub transcoder: Arc<dyn Transcoder>,
    pub limits: TranscodeLimits,
    pub running: Arc<tokio::sync::Mutex<()>>,
}

struct Job {
    sub_account_id: String,
    account_id: String,
    id: String,
    job_attempts: i64,
}

struct Uploads {
    store: Arc<dyn VideoStore>,
    prefix: String,
    audio: String,
}

#[async_trait]
impl TranscodeUploads for Uploads {
    async fn stream(&self, path: &str, content: &[u8], content_type: &str) -> Result<(), Error> {
        self.store.put(&format!("{}{path}", self.prefix), content, content_type).await
    }

    async fn audio(&self, content: &[u8], content_type: &str) -> Result<(), Error> {
        self.store.put(&self.audio, content, content_type).await
    }
}

impl VideoWorker {
    pub fn new(store: Arc<dyn VideoStore>, transcoder: Arc<dyn Transcoder>) -> Self {
        Self { store, transcoder, limits: DEFAULT_LIMITS, running: Arc::new(tokio::sync::Mutex::new(())) }
    }

    async fn claim(&self, platform: &Platform) -> Result<Option<Job>, Error> {
        let secs = self.limits.timeout_ms.div_ceil(1000) + 60;
        platform
            .database
            .system(|db| async move {
                let row = one(
                    &db,
                    "UPDATE membership_videos v SET job_started_at = now(), job_attempts = v.job_attempts + 1\n        WHERE (v.sub_account_id, v.account_id, v.id) = (\n          SELECT w.sub_account_id, w.account_id, w.id FROM membership_videos w\n           WHERE w.status = 'processing' AND w.deleted_at IS NULL AND w.job_attempts < $1\n             AND (w.job_started_at IS NULL OR w.job_started_at < now() - make_interval(secs => $2))\n           ORDER BY w.created_at LIMIT 1 FOR UPDATE SKIP LOCKED)\n        RETURNING v.sub_account_id, v.account_id, v.id, v.job_attempts",
                    &[Param::from(MAX_ATTEMPTS), Param::from(secs)],
                )
                .await?;
                Ok(row.map(|r| Job { sub_account_id: r.string("sub_account_id"), account_id: r.string("account_id"), id: r.string("id"), job_attempts: r.i64("job_attempts").unwrap_or(0) }))
            })
            .await
    }

    async fn fail(&self, platform: &Platform, job: &Job, reason: &str) -> Result<(), Error> {
        let params = vec![text(&job.sub_account_id), text(&job.account_id), text(&job.id), text(reason)];
        platform
            .database
            .system(|db| async move {
                db.query(
                    "UPDATE membership_videos SET status = 'failed', failure = $4, job_finished_at = now(), updated_at = now() WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND status = 'processing'",
                    &params,
                )
                .await?;
                Ok(())
            })
            .await
    }

    async fn one(&self, platform: &Platform) -> Result<bool, Error> {
        let Some(job) = self.claim(platform).await? else { return Ok(false) };
        let outcome: Result<(), TranscodeError> = async {
            let Some(source) = self.store.get(&source_key(&job.sub_account_id, &job.id)).await? else {
                self.fail(platform, &job, "The upload was not found; upload the file again.").await?;
                return Ok(());
            };
            let uploads = Uploads { store: self.store.clone(), prefix: stream_prefix(&job.sub_account_id, &job.id), audio: audio_key(&job.sub_account_id, &job.id) };
            let result = self.transcoder.transcode(&source, self.limits, &uploads).await?;
            let renditions = Value::Array(result.renditions.iter().map(super::transcode::Rendition::to_json).collect());
            let params = vec![
                text(&job.sub_account_id),
                text(&job.account_id),
                text(&job.id),
                Param::from(result.duration_seconds),
                Param::json(&renditions),
                Param::from(result.thumbnail.clone()),
            ];
            platform
                .database
                .system(|db| async move {
                    db.query(
                        "UPDATE membership_videos SET status = 'ready', failure = NULL, duration_seconds = $4, renditions = $5::jsonb, thumbnail = $6, job_finished_at = now(), updated_at = now()\n          WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND status = 'processing'",
                        &params,
                    )
                    .await?;
                    Ok(())
                })
                .await?;
            Ok(())
        }
        .await;
        match outcome {
            Ok(()) => {}
            Err(TranscodeError::Failure(message)) => self.fail(platform, &job, &message).await?,
            Err(TranscodeError::Other(error)) => {
                if job.job_attempts >= MAX_ATTEMPTS {
                    self.fail(platform, &job, "Processing failed. Upload the file again; if it fails again, the file may be damaged.").await?;
                } else {
                    let params = vec![text(&job.sub_account_id), text(&job.account_id), text(&job.id)];
                    platform
                        .database
                        .system(|db| async move {
                            db.query("UPDATE membership_videos SET job_started_at = NULL WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &params).await?;
                            Ok(())
                        })
                        .await?;
                }
                eprintln!("memberships.videos: {error}");
            }
        }
        Ok(true)
    }

    pub async fn drain(&self, platform: &Platform) -> Result<(), Error> {
        let _held = self.running.lock().await;
        while self.one(platform).await? {}
        Ok(())
    }
}
