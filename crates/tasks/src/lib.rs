// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::record::{KindHooks, RecordUndoTarget, register_kind_hooks};

pub mod bulk;
pub mod deps;
pub mod due;
pub mod leaving;
pub mod objects;
pub mod schemas;
pub mod statuses;
pub mod store;
pub mod task;
pub mod tools;
pub mod undo;

use objects::{FOLDER, ObjectUndo, SERIES, STATUS, TEMPLATE};
use store::{PROJECT, TASK};

fn register_hooks() {
    register_kind_hooks(
        TASK,
        KindHooks {
            bulk: Some(bulk::task_bulk()),
            merged: Some(Arc::new(|ctx, place, merge| {
                Box::pin(store::follow_task_merge(ctx, place, merge))
            })),
            merge_check: Some(Arc::new(|ctx, place, merge| {
                Box::pin(store::check_task_merge(ctx, place, merge))
            })),
            leaving: Some(leaving::leaving()),
            ..store::task_hooks()
        },
        "",
    );
    register_kind_hooks(PROJECT, store::project_hooks(), "");
}

pub fn module() -> madops_base::Module {
    let deps = deps::Deps::new();
    let providing = deps.clone();
    madops_base::Module::new("tasks")
        .tools(tools::all())
        .provide(move |platform| {
            providing.set(platform);
            register_hooks();
        })
        .keyed::<dyn RecordUndoTarget>(TASK, Arc::new(undo::TaskUndo(deps.clone())))
        .keyed::<dyn RecordUndoTarget>(PROJECT, Arc::new(store::ProjectUndo))
        .keyed::<dyn RecordUndoTarget>(STATUS.kind, Arc::new(undo::StatusUndo))
        .keyed::<dyn RecordUndoTarget>(FOLDER.kind, Arc::new(undo::FolderUndo))
        .keyed::<dyn RecordUndoTarget>(TEMPLATE.kind, Arc::new(ObjectUndo(&TEMPLATE)))
        .keyed::<dyn RecordUndoTarget>(SERIES.kind, Arc::new(undo::SeriesUndo(deps)))
}
