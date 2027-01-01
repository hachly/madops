// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod bound;
mod definition;
mod dispatch;
#[cfg(feature = "harness")]
mod hooks;
mod jobs;
mod maintenance;
mod queue;
mod release;
mod steps;
mod triggers;
mod versions;
mod watchdog;

use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use madops_base::db::{Database, Db, on_released};
use madops_base::error::Error;
use madops_base::front::log::{Severity, log as write_log};
use madops_base::kit::lanes::Lanes;
use madops_base::kit::outbox::{SnapshotRelay, prune_outbox, prune_receipts};
use madops_base::permission::WriteHolds;
use madops_base::seams::engine::{DISPATCHER_WAKE, ENGINE_WAKE, RunsNow};
use madops_base::{Module, Platform};
use serde_json::{Value, json};
use tokio::sync::Notify;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[derive(Default)]
struct Engine {
    virtual_time: Mutex<f64>,
    relay: OnceLock<SnapshotRelay>,
    promote: Notify,
    active: Mutex<steps::Active>,
    alone: Lanes,
    due: triggers::Due,
    events: triggers::Events,
    work: Notify,
    dispatch: Notify,
    sender: dispatch::Dispatcher,
    jobs: jobs::Queues,
}

impl Engine {
    fn time(&self) -> f64 {
        *lock(&self.virtual_time)
    }
    fn advance(&self, value: f64) {
        let mut v = lock(&self.virtual_time);
        if value > *v {
            *v = value;
        }
    }
    fn relay(&self, p: &Platform) -> Result<&SnapshotRelay, Error> {
        if self.relay.get().is_none() {
            let _ = self.relay.set(triggers::relay(p)?);
        }
        self.relay
            .get()
            .ok_or_else(|| Error::other("the relay did not start"))
    }
}

struct Now(Platform);

#[async_trait::async_trait]
impl RunsNow for Now {
    async fn run_now(&self, run: (&str, &str, &str), until: Instant, held: Arc<dyn Send + Sync>) -> Result<bool, Error> {
        steps::run_now(&self.0, run, until, held).await
    }
}

fn state(p: &Platform) -> Arc<Engine> {
    p.seams.find::<Engine>().expect("engine")
}

async fn system(p: &Platform) -> Result<Db, Error> {
    Ok(Database::borrow(&p.database.migrator).await?)
}

fn harness(_p: &Platform) -> bool {
    #[cfg(feature = "harness")]
    {
        madops_base::harness::bridge(&_p.seams).is_some()
    }
    #[cfg(not(feature = "harness"))]
    {
        false
    }
}

fn log(p: &Platform, event: &str, mut line: Value) {
    line["ev"] = json!(event);
    #[cfg(feature = "harness")]
    if harness(p) {
        hooks::logged(p, event, &line);
        return;
    }
    let mut fields = json!({});
    let severity = if event.ends_with("_error") || event.ends_with("_failed") {
        madops_base::front::signals::Failures::of(&p.seams).count();
        if let Some(error) = line
            .get("msg")
            .filter(|v| !v.is_null())
            .or_else(|| line.get("error"))
        {
            fields["error"] = error.clone();
        }
        if let Some(tool) = line["tool"].as_str() {
            fields["tool"] = json!(tool);
        }
        Severity::Error
    } else if event.ends_with("_kept") || event.ends_with("_retry") {
        Severity::Info
    } else {
        return;
    };
    let source = if event.starts_with("dispatch") {
        "dispatch"
    } else {
        "engine"
    };
    fields["entry"] = line;
    write_log(severity, &format!("{source} {event}"), fields);
}

async fn wait(wake: &Notify, ms: u64) {
    let _ = tokio::time::timeout(Duration::from_millis(ms), wake.notified()).await;
}

pub fn module() -> Module {
    watchdog::enter();
    let mut module = Module::new("engine")
        .tool(release::tool())
        .provide(versions::provide)
        .provide(|p| {
            let engine = Arc::new(Engine::default());
            let s = engine.clone();
            on_released(ENGINE_WAKE, Arc::new(move || s.promote.notify_one()));
            let s = engine.clone();
            on_released(DISPATCHER_WAKE, Arc::new(move || s.dispatch.notify_one()));
            p.seams.put(engine);
            p.seams.put::<dyn RunsNow>(Arc::new(Now(p.clone())));
            p.seams.put::<dyn WriteHolds>(Arc::new(maintenance::Holds {
                database: p.database.clone(),
                cache: Default::default(),
                read_ms: if harness(p) { 0 } else { 3000 },
            }));
        })
        .at_start("partitions", |p| async move {
            maintenance::maintain(&p, None).await?;
            if !harness(&p)
                && madops_base::front::config::installed_config(&p.seams)
                    .is_some_and(|c| matches!(c.role.as_str(), "all" | "worker"))
            {
                queue::sync(p).await?;
            }
            Ok(())
        })
        .worker_after(
            "engine.jobs",
            0,
            500,
            |p| async move { jobs::poll(&p, 0).await },
        )
        .worker_after("engine.maintain", 0, 3_600_000, |p| async move {
            maintenance::maintain(&p, None).await.map(drop)
        })
        .worker_after("engine.retention", 3_600_000, 3_600_000, |p| async move {
            prune_outbox(&system(&p).await?, None).await?;
            prune_receipts(&system(&p).await?, None).await?;
            Ok(())
        })
        .worker("engine.relay", 1000, |p| async move {
            state(&p).relay(&p)?.start();
            Ok(())
        })
        .worker_after("engine.virtual_time", 1000, 1000, queue::sync)
        .worker("engine.promote", 1, |p| async move {
            if queue::promote(&p).await? == 0 {
                wait(&state(&p).promote, 100).await
            }
            Ok(())
        })
        .worker_after("engine.due", 0, 1000, |p| async move {
            while triggers::raise(&p).await? > 0 {}
            Ok(())
        })
        .worker_after("engine.redeliver", 0, 1000, |p| async move {
            while triggers::redeliver(&p).await? > 0 {}
            Ok(())
        })
        .worker_after("engine.release", 0, 1000, |p| async move {
            while triggers::release(&p).await? > 0 {}
            Ok(())
        });
    for name in [
        "engine.work0",
        "engine.work1",
        "engine.work2",
        "engine.work3",
    ] {
        module = module.worker(name, 1, |p| async move {
            let mut idle = 10;
            loop {
                match steps::run(&p).await {
                    Ok(0) => {
                        wait(&state(&p).work, idle).await;
                        idle = (idle * 2).min(200);
                    }
                    Ok(_) => idle = 10,
                    Err(error) => {
                        tokio::time::sleep(Duration::from_millis(500)).await;
                        return Err(error);
                    }
                }
            }
        });
    }
    for name in ["engine.dispatch0", "engine.dispatch1"] {
        module = module.worker(name, 1, |p| async move {
            let mut idle = 10;
            loop {
                match dispatch::run(&p).await {
                    Ok(0) => {
                        wait(&state(&p).dispatch, idle).await;
                        idle = (idle * 2).min(200);
                    }
                    Ok(_) => idle = 10,
                    Err(error) => {
                        tokio::time::sleep(Duration::from_millis(500)).await;
                        return Err(error);
                    }
                }
            }
        });
    }
    #[cfg(feature = "harness")]
    let module = hooks::wire(module);
    module
}

fn worker_id(p: &Platform, _part: &str) -> String {
    #[cfg(feature = "harness")]
    if harness(p) {
        return hooks::worker_id(p, _part);
    }
    let environment = madops_base::front::config::installed_config(&p.seams)
        .map(|c| c.environment.clone())
        .unwrap_or_default();
    format!(
        "{}-{}-{}",
        environment,
        p.env("HOSTNAME").unwrap_or_default(),
        std::process::id()
    )
}
