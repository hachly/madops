// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::context::{ChangeLine, Ctx};
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::record::state::Restored;
use madops_base::record::{Place, RecordUndoTarget, derived_id, json_object, lock_key, not_found, one, text};
use serde_json::{Value, json};

use crate::courses::{outline_of, progress_of};
use crate::store::{Find, find_object};
use crate::util::{at, at_opt, big, event, iso, iso_value};

pub const PROGRESS_LINE: &str = "membership-progress";

pub const COURSE_STARTED: &str = "memberships.course.started";
pub const MODULE_STARTED: &str = "memberships.module.started";
pub const LESSON_STARTED: &str = "memberships.lesson.started";

const COURSE_START: &str = "memberships.course-start";

#[derive(Clone, Debug, PartialEq)]
pub struct ProgressRow {
    pub contact_id: String,
    pub lesson_id: String,
    pub course_id: String,
    pub started_at: Option<i64>,
    pub completed_at: Option<i64>,
    pub position_seconds: i64,
    pub unlocked_early_at: Option<i64>,
    pub version: i64,
}

impl ProgressRow {
    fn from_row(row: &Row) -> Self {
        Self {
            contact_id: row.string("contact_id"),
            lesson_id: row.string("lesson_id"),
            course_id: row.string("course_id"),
            started_at: row.ms("started_at"),
            completed_at: row.ms("completed_at"),
            position_seconds: row.i64("position_seconds").unwrap_or(0),
            unlocked_early_at: row.ms("unlocked_early_at"),
            version: big(row, "version"),
        }
    }
}

const COLUMNS: &str = "p.contact_id, p.lesson_id, p.course_id, p.started_at, p.completed_at, p.position_seconds, p.unlocked_early_at, p.version";

const STARTED_SQL: &str = "(p.started_at IS NOT NULL OR p.completed_at IS NOT NULL OR p.position_seconds > 0)";

pub fn is_started(row: Option<&ProgressRow>) -> bool {
    row.is_some_and(|r| r.started_at.is_some() || r.completed_at.is_some() || r.position_seconds > 0)
}

async fn progress_row(db: &Db, place: &Place, contact_id: &str, lesson_id: &str, lock: bool) -> Result<Option<ProgressRow>, Error> {
    let sql = format!(
        "SELECT {COLUMNS} FROM membership_progress p WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.contact_id = $3 AND p.lesson_id = $4{}",
        if lock { " FOR UPDATE" } else { "" }
    );
    Ok(one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(contact_id), text(lesson_id)]).await?.map(|r| ProgressRow::from_row(&r)))
}

pub async fn lock_progress(db: &Db, place: &Place, contact_id: &str, lesson_id: &str) -> Result<Option<ProgressRow>, Error> {
    progress_row(db, place, contact_id, lesson_id, true).await
}

enum Within<'a> {
    Course(&'a str),
    Module(&'a str),
}

async fn started_besides(db: &Db, place: &Place, contact_id: &str, lesson_id: &str, within: Within<'_>) -> Result<bool, Error> {
    let row = match within {
        Within::Course(course_id) => {
            one(
                db,
                &format!("SELECT 1 AS found FROM membership_progress p WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.contact_id = $3 AND p.course_id = $4 AND p.lesson_id <> $5 AND {STARTED_SQL} LIMIT 1"),
                &[text(&place.sub_account_id), text(&place.account_id), text(contact_id), text(course_id), text(lesson_id)],
            )
            .await?
        }
        Within::Module(module_id) => {
            one(
                db,
                &format!(
                    "SELECT 1 AS found FROM membership_progress p\n             JOIN membership_objects o ON o.sub_account_id = p.sub_account_id AND o.account_id = p.account_id AND o.id = p.lesson_id\n            WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.contact_id = $3 AND o.parent_id = $4 AND p.lesson_id <> $5 AND {STARTED_SQL} LIMIT 1"
                ),
                &[text(&place.sub_account_id), text(&place.account_id), text(contact_id), text(module_id), text(lesson_id)],
            )
            .await?
        }
    };
    Ok(row.is_some())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LessonPlace {
    pub lesson_id: String,
    pub module_id: String,
    pub course_id: String,
}

pub struct TakenProgress {
    pub before: Option<ProgressRow>,
    pub started_at: Option<i64>,
    pub starts: bool,
    raise: Option<(String, LessonPlace, bool, bool)>,
}

impl TakenProgress {
    pub fn raise_started(&self, ctx: &Ctx) {
        let Some((contact_id, lesson, course_first, module_first)) = &self.raise else { return };
        let on = Some(("contact", contact_id.as_str()));
        if *course_first {
            event(ctx, COURSE_STARTED, on, json!({ "contactId": contact_id, "courseId": lesson.course_id }));
        }
        if *module_first {
            event(ctx, MODULE_STARTED, on, json!({ "contactId": contact_id, "courseId": lesson.course_id, "moduleId": lesson.module_id }));
        }
        event(ctx, LESSON_STARTED, on, json!({ "contactId": contact_id, "courseId": lesson.course_id, "moduleId": lesson.module_id, "lessonId": lesson.lesson_id }));
    }
}

pub async fn take_progress(ctx: &Ctx, db: &Db, place: &Place, contact_id: &str, lesson: &LessonPlace) -> Result<TakenProgress, Error> {
    let seen = progress_row(db, place, contact_id, &lesson.lesson_id, false).await?;
    if is_started(seen.as_ref()) {
        let before = lock_progress(db, place, contact_id, &lesson.lesson_id).await?;
        let started_at = before.as_ref().and_then(|b| b.started_at);
        return Ok(TakenProgress { before, started_at, starts: false, raise: None });
    }
    lock_key(db, &[COURSE_START, &place.sub_account_id, contact_id, &lesson.course_id]).await?;
    let before = lock_progress(db, place, contact_id, &lesson.lesson_id).await?;
    if is_started(before.as_ref()) {
        let started_at = before.as_ref().and_then(|b| b.started_at);
        return Ok(TakenProgress { before, started_at, starts: false, raise: None });
    }
    let course_first = !started_besides(db, place, contact_id, &lesson.lesson_id, Within::Course(&lesson.course_id)).await?;
    let module_first = !started_besides(db, place, contact_id, &lesson.lesson_id, Within::Module(&lesson.module_id)).await?;
    Ok(TakenProgress { before, started_at: Some(ctx.now()), starts: true, raise: Some((contact_id.to_owned(), lesson.clone(), course_first, module_first)) })
}

#[derive(Clone, Debug, Default)]
pub struct ProgressWrite {
    pub started_at: Option<i64>,
    pub completed_at: Option<i64>,
    pub position_seconds: i64,
    pub unlocked_early_at: Option<i64>,
}

pub async fn put_progress(db: &Db, place: &Place, contact_id: &str, lesson_id: &str, course_id: &str, at_ms: i64, next: ProgressWrite) -> Result<ProgressRow, Error> {
    let sql = format!(
        "INSERT INTO membership_progress AS p (sub_account_id, account_id, id, contact_id, lesson_id, course_id, started_at, completed_at, position_seconds, unlocked_early_at, updated_at)\n     VALUES ($1, $2, $10, $3, $4, $5, $11, $6, $7, $8, $9)\n     ON CONFLICT (sub_account_id, account_id, contact_id, lesson_id) DO UPDATE SET\n       course_id = EXCLUDED.course_id, started_at = coalesce(p.started_at, EXCLUDED.started_at), completed_at = EXCLUDED.completed_at, position_seconds = EXCLUDED.position_seconds,\n       unlocked_early_at = EXCLUDED.unlocked_early_at, updated_at = EXCLUDED.updated_at, version = p.version + 1\n     RETURNING {COLUMNS}"
    );
    let row = one(
        db,
        &sql,
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(contact_id),
            text(lesson_id),
            text(course_id),
            at_opt(next.completed_at),
            Param::from(next.position_seconds),
            at_opt(next.unlocked_early_at),
            at(at_ms),
            text(progress_id(contact_id, lesson_id)),
            at_opt(next.started_at),
        ],
    )
    .await?;
    row.map(|r| ProgressRow::from_row(&r)).ok_or_else(|| Error::other("a progress row came back empty"))
}

fn state(p: &ProgressRow) -> Value {
    json!({
        "contactId": p.contact_id,
        "courseId": p.course_id,
        "startedAt": iso_value(p.started_at),
        "completedAt": iso_value(p.completed_at),
        "positionSeconds": p.position_seconds,
        "unlockedEarlyAt": iso_value(p.unlocked_early_at),
    })
}

pub fn progress_id(contact_id: &str, lesson_id: &str) -> String {
    derived_id(&["membership-progress", contact_id, lesson_id])
}

pub fn log_progress(ctx: &Ctx, before: Option<&ProgressRow>, after: &ProgressRow) {
    ctx.activity.change(ChangeLine::new(
        PROGRESS_LINE,
        progress_id(&after.contact_id, &after.lesson_id),
        before.map(|b| json_object(&state(b))),
        Some(json_object(&state(after))),
        before.map(|b| b.version),
        after.version,
    ));
}

pub async fn record_completion(db: &Db, place: &Place, contact_id: &str, course_id: &str, completed_at: Param) -> Result<bool, Error> {
    let made = one(
        db,
        "INSERT INTO membership_completions (sub_account_id, account_id, contact_id, course_id, completed_at) VALUES ($1, $2, $3, $4, $5)\n       ON CONFLICT DO NOTHING RETURNING course_id",
        &[text(&place.sub_account_id), text(&place.account_id), text(contact_id), text(course_id), completed_at],
    )
    .await?;
    Ok(made.is_some())
}

async fn undo_course_completion(db: &Db, place: &Place, contact_id: &str, course_id: &str, was: Option<&str>, now: Option<&str>) -> Result<(), Error> {
    match (was, now) {
        (Some(was), None) => {
            db.query(
                "DELETE FROM membership_completions WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND course_id = $4 AND completed_at >= $5",
                &[text(&place.sub_account_id), text(&place.account_id), text(contact_id), text(course_id), text(was)],
            )
            .await?;
        }
        (None, Some(now)) => {
            let Some(course) = find_object(db, place, "course", course_id, Find::default()).await? else { return Ok(()) };
            let outline = outline_of(db, place, course).await?;
            let progress = progress_of(db, place, contact_id, &[course_id.to_owned()]).await?;
            if outline.lessons.iter().all(|l| progress.completed.contains_key(&l.id)) {
                record_completion(db, place, contact_id, course_id, text(now)).await?;
            }
        }
        _ => {}
    }
    Ok(())
}

pub async fn take_back_completion(ctx: &Ctx, db: &Db, place: &Place, contact_id: &str, lesson_id: &str, since: i64) -> Result<(), Error> {
    let Some(before) = lock_progress(db, place, contact_id, lesson_id).await? else { return Ok(()) };
    let Some(completed_at) = before.completed_at.filter(|at| *at >= since) else { return Ok(()) };
    let next = ProgressWrite { started_at: before.started_at, completed_at: None, position_seconds: before.position_seconds, unlocked_early_at: before.unlocked_early_at };
    let after = put_progress(db, place, contact_id, lesson_id, &before.course_id, ctx.now(), next).await?;
    log_progress(ctx, Some(&before), &after);
    undo_course_completion(db, place, contact_id, &before.course_id, Some(&iso(completed_at)), None).await
}

pub struct Started {
    pub started: bool,
    pub row: Option<ProgressRow>,
}

pub async fn start_lesson(ctx: &Ctx, db: &Db, place: &Place, contact_id: &str, lesson: &LessonPlace) -> Result<Started, Error> {
    let taken = take_progress(ctx, db, place, contact_id, lesson).await?;
    if !taken.starts {
        return Ok(Started { started: false, row: taken.before });
    }
    let before = taken.before.clone();
    let after = put_progress(
        db,
        place,
        contact_id,
        &lesson.lesson_id,
        &lesson.course_id,
        ctx.now(),
        ProgressWrite {
            started_at: taken.started_at,
            completed_at: before.as_ref().and_then(|b| b.completed_at),
            position_seconds: before.as_ref().map_or(0, |b| b.position_seconds),
            unlocked_early_at: before.as_ref().and_then(|b| b.unlocked_early_at),
        },
    )
    .await?;
    log_progress(ctx, before.as_ref(), &after);
    taken.raise_started(ctx);
    Ok(Started { started: true, row: Some(after) })
}

async fn split(db: &Db, place: &Place, id: &str) -> Result<(String, String), Error> {
    let row = one(db, "SELECT contact_id, lesson_id FROM membership_progress WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[text(&place.sub_account_id), text(&place.account_id), text(id)])
        .await?
        .ok_or_else(not_found)?;
    Ok((row.string("contact_id"), row.string("lesson_id")))
}

fn date_text(value: Option<&Value>) -> Param {
    match value {
        Some(Value::String(s)) if !s.is_empty() => text(s),
        _ => Param::Null,
    }
}

pub struct ProgressUndo;

#[async_trait]
impl RecordUndoTarget for ProgressUndo {
    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        let row = one(db, "SELECT version FROM membership_progress WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", &[text(&place.sub_account_id), text(&place.account_id), text(id)]).await?;
        Ok(row.map(|r| big(&r, "version")))
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, s: &Value, was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let (contact_id, lesson_id) = split(db, place, id).await?;
        lock_progress(db, place, &contact_id, &lesson_id).await?.ok_or_else(not_found)?;
        let position = match s.get("positionSeconds") {
            None | Some(Value::Null) => json!(0),
            Some(v) => v.clone(),
        };
        let row = one(
            db,
            "UPDATE membership_progress SET completed_at = $5, position_seconds = $6, unlocked_early_at = $7, updated_at = now(), version = version + 1\n        WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND lesson_id = $4 RETURNING version, course_id",
            &[text(&place.sub_account_id), text(&place.account_id), text(&contact_id), text(&lesson_id), date_text(s.get("completedAt")), Param::from(position), date_text(s.get("unlockedEarlyAt"))],
        )
        .await?
        .ok_or_else(not_found)?;
        let done = |state: &Value| state.get("completedAt").and_then(Value::as_str).map(str::to_owned);
        undo_course_completion(db, place, &contact_id, &row.string("course_id"), was.and_then(done).as_deref(), done(s).as_deref()).await?;
        Ok(Restored { version: big(&row, "version"), ..Restored::default() })
    }
}
