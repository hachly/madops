// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::http::Method;
use madops_base::front::erasing::{ERASE_EVERY_MS, Pass};
use madops_base::front::routes::{HostTest, routes};
use madops_base::record::{FileOwner, KindHooks, NOTE_FILES, RecordUndoTarget, RightOwner, hidden_files, register_kind_hooks};

pub mod files;
pub mod schemas;
pub mod tools;
pub mod types;

use types::Records;

fn register_hooks() {
    register_kind_hooks(
        "file",
        KindHooks {
            sees_objects: Some(Arc::new(|ctx, place, ids| {
                Box::pin(async move {
                    let hidden = hidden_files(&ctx, &place, &ids).await?;
                    Ok(ids.into_iter().filter(|id| !hidden.contains(id)).collect())
                })
            })),
            ..KindHooks::default()
        },
        "",
    );
}

fn undo_includes(platform: &madops_base::Platform) -> Vec<String> {
    let targets = platform.keyed::<dyn RecordUndoTarget>();
    let names: BTreeSet<_> = targets.values().flat_map(|target| target.includes()).collect();
    names.into_iter().collect()
}

pub fn module() -> madops_base::Module {
    let records = Arc::new(Records::default());
    let provided = records.clone();
    let served = records.clone();
    let worked = records.clone();
    let module = madops_base::Module::new("records")
        .tools(tools::all(&records))
        .provide(move |platform| {
            register_hooks();
            provided.provide(platform);
        })
        .keyed::<dyn FileOwner>(NOTE_FILES, Arc::new(RightOwner("notes")))
        .includes_from("activity-log.undo", undo_includes)
        .includes_from(tools::activity::CHECK_UNDONE, undo_includes)
        .routes(move |platform| {
            let server = served.file_server();
            let host = server.links.host();
            let host_test: HostTest = Arc::new(move |given: &str| given == host);
            routes(platform).on(Method::GET, "/files/*", Some(host_test), move |request| server.clone().fetch(request)).done()
        })
        .worker("records.bulk", tools::bulk::POLL_MS, move |_platform| {
            let records = worked.clone();
            async move { tools::bulk::run(&records).await }
        })
        .worker(tools::purged_files::WORKER, ERASE_EVERY_MS, |platform| tools::purged_files::erase_purged(platform, Pass::Worker))
        .worker(tools::purged_files::EXPORTS_WORKER, ERASE_EVERY_MS, |platform| tools::purged_files::erase_old_exports(platform, Pass::Worker));
    #[cfg(feature = "harness")]
    let module = harness(module, records);
    module
}

#[cfg(feature = "harness")]
fn harness(module: madops_base::Module, records: Arc<Records>) -> madops_base::Module {
    use std::sync::Mutex;

    use madops_base::db::Param;
    use serde_json::{Value, json};

    static HELD: Mutex<f64> = Mutex::new(0.0);
    let settled = records.clone();
    module
        .at_start("records.bulk", move |platform| {
            let records = records.clone();
            async move {
                if let Some(bridge) = madops_base::harness::bridge(&platform.seams) {
                    let stopped = madops_base::harness::bridged(bridge.as_ref(), "fakes/records/bulk-stopped", &json!({})).await?;
                    let _ = records.bulk_stopped.set(stopped);
                }
                Ok(())
            }
        })
        .harness("settle", move |_platform, _input| {
            let records = settled.clone();
            async move {
                tools::bulk::drain(&records).await?;
                Ok(json!({}))
            }
        })
        .harness("advance", |platform, input| async move {
            let ms = input.get("ms").and_then(Value::as_f64).unwrap_or(0.0);
            let holding = input.get("holding").and_then(Value::as_array).is_some_and(|names| names.iter().any(|n| n.as_str() == Some("records")));
            let moved = {
                let mut held = HELD.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if holding {
                    *held += ms;
                    None
                } else {
                    let waited = std::mem::take(&mut *held);
                    Some(ms + waited)
                }
            };
            if let Some(ms) = moved {
                platform
                    .database
                    .system(|db| async move {
                        db.query(
                            "UPDATE records SET deleted_at = deleted_at - make_interval(secs => $1::double precision / 1000) WHERE deleted_at IS NOT NULL",
                            &[Param::from(ms)],
                        )
                        .await?;
                        Ok(())
                    })
                    .await?;
            }
            tools::purged_files::erase_old_exports(platform.clone(), Pass::Now).await?;
            tools::purged_files::erase_purged(platform, Pass::Now).await?;
            Ok(json!({}))
        })
}
