// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::record::attachments::FileOwner;
use madops_base::record::{KindHooks, RecordUndoTarget, register_kind_hooks};
use madops_base::tool::RoleAction;

pub mod across;
pub mod ads;
pub mod common;
pub mod dashboard_library;
pub mod deps;
pub mod engine;
pub mod facts;
pub mod files;
pub mod names;
pub mod period;
pub mod registry;
pub mod rollups;
pub mod runs;
pub mod schemas;
pub mod store;
pub mod summary;
pub mod tools;
pub mod touches;
pub mod widgets;
pub mod words;

use deps::Deps;
use store::{DASHBOARD, METRIC, PREFS, REPORT, SCHEDULE, SETTINGS, State, TEMPLATE, UndoTarget};

fn undo(spec: &'static store::ObjectSpec, empty: Option<State>, account: Option<(&'static str, RoleAction)>) -> Arc<dyn RecordUndoTarget> {
    Arc::new(UndoTarget { spec, empty, account })
}

fn state(value: serde_json::Value) -> Option<State> {
    value.as_object().cloned()
}

pub fn module() -> madops_base::Module {
    let deps = Deps::new();
    let providing = deps.clone();
    let module = madops_base::Module::new(common::MODULE)
        .tools(tools::all(&deps))
        .provide(move |platform| {
            providing.set(platform);
            platform.seams.add(Arc::new(tools::schedule_runs::report_recipient_link(providing.clone())));
            for spec in [&DASHBOARD, &PREFS, &REPORT, &SCHEDULE] {
                register_kind_hooks(spec.kind, KindHooks { private: true, ..KindHooks::default() }, "");
            }
        })
        .keyed::<dyn FileOwner>(tools::reports::EXPORT_OWNER, tools::reports::export_file_owner())
        .keyed::<dyn RecordUndoTarget>(METRIC.kind, undo(&METRIC, None, None))
        .keyed::<dyn RecordUndoTarget>(DASHBOARD.kind, undo(&DASHBOARD, None, None))
        .keyed::<dyn RecordUndoTarget>(PREFS.kind, undo(&PREFS, state(serde_json::json!({ "dashboardId": null, "pinned": [] })), None))
        .keyed::<dyn RecordUndoTarget>(TEMPLATE.kind, undo(&TEMPLATE, None, None))
        .keyed::<dyn RecordUndoTarget>(REPORT.kind, undo(&REPORT, None, Some((common::MODULE, RoleAction::Edit))))
        .keyed::<dyn RecordUndoTarget>(SCHEDULE.kind, Arc::new(runs::ScheduleUndo::new(deps.clone())))
        .keyed::<dyn RecordUndoTarget>(SETTINGS.kind, undo(&SETTINGS, state(serde_json::json!({ "autoCreate": false, "requesterId": null })), Some((common::MODULE, RoleAction::ManageSettings))));
    let working = deps.clone();
    let due = deps.clone();
    let module = module
        .worker(facts::CONSUMER, 250, move |platform| {
            let deps = working.clone();
            async move { deps.facts.pass(&platform, deps.registry()).await }
        })
        .worker("reporting.metrics.due", 60_000, move |platform| {
            let deps = due.clone();
            async move {
                deps.facts.run_due(&platform, &deps.registry()).await?;
                Ok(())
            }
        });
    harness(module, deps)
}

#[cfg(not(feature = "harness"))]
fn harness(module: madops_base::Module, _deps: Arc<Deps>) -> madops_base::Module {
    module
}

#[cfg(feature = "harness")]
fn harness(module: madops_base::Module, deps: Arc<Deps>) -> madops_base::Module {
    let settling = deps.clone();
    module
        .harness("settle", move |platform, _input| {
            let deps = settling.clone();
            async move {
                if let Err(error) = deps.facts.pass(&platform, deps.registry()).await {
                    madops_base::front::harness::unexpected(&error.to_string(), "reporting.metrics (worker)");
                }
                deps.rollups.settle().await;
                Ok(serde_json::json!({}))
            }
        })
        .harness("advance", move |platform, input| {
            let deps = deps.clone();
            async move {
                let holding = input.get("holding").and_then(serde_json::Value::as_array).is_some_and(|held| held.iter().any(|m| m.as_str() == Some(common::MODULE)));
                if !holding {
                    deps.facts.run_due(&platform, &deps.registry()).await?;
                }
                Ok(serde_json::json!({}))
            }
        })
}
