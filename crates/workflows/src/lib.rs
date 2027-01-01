// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::OnceLock;

use madops_base::Platform;

pub mod agent_tool;
pub mod approvals;
pub mod catalogue;
pub mod code;
pub mod contracts;
pub mod definition;
pub mod enrollments;
pub mod inbound;
pub mod js;
pub mod listen;
pub mod metrics_backfill;
pub mod other_names;
pub mod pause_history;
pub mod pauses;
pub mod points;
pub mod program;
pub mod publishing;
pub mod recipes;
pub mod renew;
pub mod running;
pub mod schemas;
pub mod send_windows;
pub mod sight;
pub mod store;
pub mod timed;
pub mod tools;
pub mod trash;

static PLATFORM: OnceLock<Platform> = OnceLock::new();

pub fn platform() -> &'static Platform {
    PLATFORM.get().expect("the workflows module is provided at start-up")
}

pub fn module() -> madops_base::Module {
    use madops_base::record::hooks::{KindHooks, register_kind_hooks};
    use madops_base::record::state::RecordUndoTarget;
    use std::sync::Arc;

    let tools: Vec<madops_base::tool::Tool> = [
        tools::workflows::tools(),
        tools::versions::tools(),
        tools::organise::tools(),
        tools::files::tools(),
        tools::enrollments::tools(),
        tools::at_once::tools(),
        tools::testing::tools(),
        tools::misc::tools(),
        tools::approvals::tools(),
        tools::failures::tools(),
        tools::running::tools(),
        tools::moving::tools(),
        tools::timed::tools(),
        tools::trash::tools(),
        tools::group_actions::tools(),
        tools::pauses::tools(),
        tools::retention::tools(),
        metrics_backfill::tools(),
        tools::catch_up::tools(),
        tools::inbound::tools(),
    ]
    .into_iter()
    .flatten()
    .collect();
    let mut undo: Vec<(&'static str, Arc<dyn RecordUndoTarget>)> = vec![(store::WORKFLOW_KIND, Arc::new(store::WorkflowUndo))];
    undo.extend(enrollments::undo_targets());
    undo.extend(tools::organise::undo_targets());
    undo.extend(tools::misc::undo_targets());
    undo.extend(tools::testing::undo_targets());
    undo.extend(tools::failures::undo_targets());
    undo.extend(tools::pauses::undo_targets());
    let mut module = madops_base::Module::new("workflows").tools(madops_base::cloud::setup("workflows", &["workflowPublished"], &[], &["pausedWorkflows"], None, false)).tools(tools).worker("workflows.metrics-backfill", metrics_backfill::BACKFILL_EVERY_MS, metrics_backfill::backfill_once).worker(tools::catch_up::CATCH_UP, tools::catch_up::EVERY_MS, tools::catch_up::pass).provide(|platform| {
        let _ = PLATFORM.set(platform.clone());
        register_kind_hooks(enrollments::ENROLLMENT_KIND, enrollments::enrollment_kind_hooks(), "workflows");
        register_kind_hooks(tools::failures::FAILURE_WATCH_KIND, KindHooks { private: true, ..KindHooks::default() }, "workflows");
    });
    for (kind, target) in undo {
        module = module.keyed::<dyn RecordUndoTarget>(kind, target);
    }
    module.deploy_check(|platform, shipped| async move {
        let db = madops_base::db::Database::borrow(&platform.database.migrator).await?;
        contracts::deploy_check(&db, &shipped).await
    })
}
