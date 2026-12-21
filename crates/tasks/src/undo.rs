// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::context::Ctx;
use madops_base::db::Db;
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::record::{
    Place, RecordUndoTarget, Restored, UndoItem, db_of, invalid, lock_records, rows, text,
};
use madops_base::tool::RoleAction;
use madops_base::visibility::RecordVisibility;
use serde_json::{Value, json};

use crate::deps::Deps;
use crate::due::{
    keep_reminders, keep_series, next_occurrence, reminder_timing_changed, series_timing_changed,
};
use crate::objects::{
    FOLDER, ObjectUndo, SERIES, STATUS, describe_object, load_object, lock_object_version,
    restore_object, state_of_object, write_object,
};
use crate::store::{
    TASK, VisibleOptions, after_task_undo, describe_record, restore_record, visible_project,
};

pub struct TaskUndo(pub Arc<Deps>);

#[async_trait]
impl RecordUndoTarget for TaskUndo {
    async fn lock_version(
        &self,
        db: &Db,
        place: &Place,
        record_id: &str,
    ) -> Result<Option<i64>, Error> {
        Ok(lock_records(db, place, &[record_id.to_owned()])
            .await?
            .get(record_id)
            .copied())
    }

    async fn restore(
        &self,
        db: &Db,
        place: &Place,
        record_id: &str,
        state: &Value,
        was: Option<&Value>,
        ctx: Option<&Ctx>,
    ) -> Result<Restored, Error> {
        let out = restore_record(db, place, TASK, record_id, state).await?;
        if reminder_timing_changed(was, Some(state)) {
            keep_reminders(db, place, &[record_id.to_owned()], self.0.now(ctx)).await?;
        }
        Ok(out)
    }

    async fn describe(
        &self,
        db: &Db,
        place: &Place,
        record_id: &str,
        _visibility: &RecordVisibility,
    ) -> Result<Option<String>, Error> {
        describe_record(db, place, TASK, record_id).await
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        after_task_undo(ctx, place, items).await
    }
}

pub struct StatusUndo;

#[async_trait]
impl RecordUndoTarget for StatusUndo {
    async fn lock_version(
        &self,
        db: &Db,
        place: &Place,
        record_id: &str,
    ) -> Result<Option<i64>, Error> {
        ObjectUndo(&STATUS).lock_version(db, place, record_id).await
    }

    async fn restore(
        &self,
        db: &Db,
        place: &Place,
        record_id: &str,
        state: &Value,
        was: Option<&Value>,
        ctx: Option<&Ctx>,
    ) -> Result<Restored, Error> {
        ObjectUndo(&STATUS)
            .restore(db, place, record_id, state, was, ctx)
            .await
    }

    async fn describe(
        &self,
        db: &Db,
        place: &Place,
        record_id: &str,
        visibility: &RecordVisibility,
    ) -> Result<Option<String>, Error> {
        ObjectUndo(&STATUS)
            .describe(db, place, record_id, visibility)
            .await
    }

    fn right(&self) -> Option<(String, RoleAction)> {
        Some(("tasks".to_owned(), RoleAction::ManageSettings))
    }
}

pub struct FolderUndo;

#[async_trait]
impl RecordUndoTarget for FolderUndo {
    async fn lock_version(
        &self,
        db: &Db,
        place: &Place,
        record_id: &str,
    ) -> Result<Option<i64>, Error> {
        ObjectUndo(&FOLDER).lock_version(db, place, record_id).await
    }

    async fn restore(
        &self,
        db: &Db,
        place: &Place,
        record_id: &str,
        state: &Value,
        was: Option<&Value>,
        ctx: Option<&Ctx>,
    ) -> Result<Restored, Error> {
        ObjectUndo(&FOLDER)
            .restore(db, place, record_id, state, was, ctx)
            .await
    }

    async fn describe(
        &self,
        db: &Db,
        place: &Place,
        record_id: &str,
        visibility: &RecordVisibility,
    ) -> Result<Option<String>, Error> {
        ObjectUndo(&FOLDER)
            .describe(db, place, record_id, visibility)
            .await
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        let ids: Vec<String> = items.iter().map(|i| i.record_id.clone()).collect();
        let held = rows(
            db_of(ctx)?,
            "SELECT f.name FROM project_folders f WHERE f.sub_account_id = $1 AND f.account_id = $2 AND f.id = ANY ($3::uuid[]) AND f.deleted_at IS NOT NULL
             AND (EXISTS (SELECT 1 FROM projects p WHERE p.sub_account_id = f.sub_account_id AND p.account_id = f.account_id AND p.folder_id = f.id)
               OR EXISTS (SELECT 1 FROM project_folders c WHERE c.sub_account_id = f.sub_account_id AND c.account_id = f.account_id AND c.parent_id = f.id AND c.deleted_at IS NULL))
           LIMIT 1",
            &[text(&place.sub_account_id), text(&place.account_id), Param::array(&ids)],
        )
        .await?;
        if let Some(first) = held.first() {
            return Err(invalid(
                "entryId",
                format!("The folder \"{}\" holds Projects or folders moved into it since, so it cannot go back to the trash. Move them out first.", first.string("name")),
            )
            .into());
        }
        Ok(())
    }
}

pub struct SeriesUndo(pub Arc<Deps>);

#[async_trait]
impl RecordUndoTarget for SeriesUndo {
    async fn lock_version(
        &self,
        db: &Db,
        place: &Place,
        record_id: &str,
    ) -> Result<Option<i64>, Error> {
        lock_object_version(db, place, &SERIES, record_id).await
    }

    async fn restore(
        &self,
        db: &Db,
        place: &Place,
        record_id: &str,
        state: &Value,
        _was: Option<&Value>,
        ctx: Option<&Ctx>,
    ) -> Result<Restored, Error> {
        let now = self.0.now(ctx);
        if state.is_null() {
            let out = restore_object(db, place, &SERIES, record_id, state).await?;
            keep_series(db, record_id, None, now).await?;
            return Ok(out);
        }
        let Some(current) = load_object(db, place, &SERIES, record_id, true).await? else {
            return Err(Error::other(format!(
                "the {} {record_id} is gone",
                SERIES.kind
            )));
        };
        let back = state_of_object(
            &SERIES,
            state.as_object().unwrap_or(&serde_json::Map::new()),
        );
        let reschedule = series_timing_changed(&current.state, &back);
        let mut next_at = current.str("nextAt");
        if reschedule {
            let active = matches!(back.get("deletedAt"), Some(Value::Null))
                && back.get("active") == Some(&Value::Bool(true));
            next_at = if active {
                next_occurrence(
                    back.get("recurrence").unwrap_or(&Value::Null),
                    back.get("endsOn").and_then(Value::as_str),
                    now,
                )
            } else {
                None
            };
        }
        let mut next = back;
        next.insert("nextAt".into(), json!(next_at));
        let version = write_object(db, place, &SERIES, record_id, &next).await?;
        if reschedule {
            keep_series(db, record_id, next_at.as_deref(), now).await?;
        }
        Ok(Restored {
            version,
            ..Restored::default()
        })
    }

    async fn describe(
        &self,
        db: &Db,
        place: &Place,
        record_id: &str,
        _visibility: &RecordVisibility,
    ) -> Result<Option<String>, Error> {
        describe_object(db, place, &SERIES, record_id).await
    }

    async fn may_undo(&self, ctx: &Ctx, place: &Place, record_id: &str) -> Result<(), Error> {
        let series = load_object(db_of(ctx)?, place, &SERIES, record_id, false).await?;
        if let Some(project_id) = series.and_then(|s| s.str("projectId")) {
            visible_project(
                ctx,
                place,
                &project_id,
                VisibleOptions {
                    lock: false,
                    trash: true,
                },
            )
            .await?;
        }
        Ok(())
    }
}
