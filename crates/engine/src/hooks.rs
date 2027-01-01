// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use madops_base::error::Error;
use madops_base::front::harness::{HarnessClock, unexpected};
use madops_base::harness::bridge;
use madops_base::kit::outbox::PollResult;
use madops_base::runtime::contracts::{Contracts, StepContracts, step_contracts};
use madops_base::seams::networks::bridge::call;
use madops_base::{Module, Platform, params};
use serde_json::{Value, json};
use tokio::sync::Mutex as Gate;
use tokio::time::sleep;

use crate::{dispatch, jobs, lock, queue, state, steps, system, triggers};

#[derive(Default)]
pub struct Test {
    engine: bool,
    dispatch: bool,
    workers: Gate<Workers>,
    sending: Gate<()>,
    trigger_log: Mutex<VecDeque<Value>>,
    deliveries: Mutex<HashMap<String, usize>>,
    contracts: Arc<Contracts>,
    deploys: AtomicUsize,
}

#[derive(Default)]
struct Workers {
    stopped: bool,
    relay_stopped_since: Option<String>,
    waiting: HashSet<String>,
}

impl Workers {
    async fn halt(&mut self, p: &Platform) -> Result<(), Error> {
        state(p).relay(p)?.close().await;
        triggers::drain(p).await;
        state(p).alone.idle().await;
        self.stopped = true;
        Ok(())
    }
}

fn test(p: &Platform) -> Arc<Test> {
    p.seams.find::<Test>().expect("engine harness")
}

pub fn delivered<'a>(p: &Platform, ids: impl Iterator<Item = &'a String>) {
    if let Some(t) = p.seams.find::<Test>() {
        let mut counts = lock(&t.deliveries);
        for id in ids {
            *counts.entry(id.clone()).or_default() += 1
        }
    }
}

pub fn contract(p: &Platform, c: &Value) -> Option<Value> {
    let kind = c["kind"].as_str()?;
    let number = c["number"].as_i64()?;
    let handles = step_contracts(&p.seams).handles(kind, number);
    (!handles).then(||json!({"code":"step_contract","message":format!("This step was published on {kind} step contract {number}, which the deployed code no longer runs.")}))
}

pub fn logged(p: &Platform, event: &str, line: &Value) {
    let Some(t) = p.seams.find::<Test>() else {
        return;
    };
    if event.starts_with("trigger_") {
        let mut lines = lock(&t.trigger_log);
        if lines.len() >= 1000 {
            lines.pop_front();
        }
        lines.push_back(line.clone());
    }
    if event.ends_with("_error") || matches!(event, "dispatch_failed" | "dispatch_settle_failed") {
        unexpected(
            &line.to_string(),
            if event.starts_with("dispatch") {
                "dispatch"
            } else {
                "engine"
            },
        );
    }
}

async fn start(p: Platform) -> Result<(), Error> {
    let Some(bridge) = bridge(&p.seams) else {
        return Ok(());
    };
    let options = call(bridge.as_ref(), "fakes/engine/describe", vec![])
        .await
        .map_err(|e| Error::other(e.message))?;
    let contracts = p.seams.find::<Contracts>().expect("engine contracts");
    contracts.replace(serde_json::from_value(options["contracts"].clone())?);
    let t = Arc::new(Test {
        engine: options["engine"] == true,
        dispatch: options["dispatch"] == true,
        contracts,
        ..Default::default()
    });
    p.seams.put(t.clone());
    if t.dispatch {
        *lock(&state(&p).sender.rates) = serde_json::from_value(options["rates"].clone())?;
        let p = p.clone();
        tokio::spawn(async move {
            loop {
                match send_batch(&p).await {
                    Ok(0) => crate::wait(&state(&p).dispatch, 50).await,
                    Ok(_) => {}
                    Err(e) => {
                        unexpected(&e.to_string(), "dispatch");
                        sleep(Duration::from_millis(200)).await;
                    }
                }
            }
        });
    }
    if t.engine {
        let p = p.clone();
        tokio::spawn(async move {
            loop {
                match pass(&p, true).await {
                    Ok(0) => sleep(Duration::from_millis(50)).await,
                    Ok(_) => {}
                    Err(e) => {
                        unexpected(&e.to_string(), "engine");
                        sleep(Duration::from_millis(200)).await;
                    }
                }
            }
        });
    }
    tokio::spawn(async move {
        loop {
            {
                if let Err(e) = jobs::poll(&p, 400).await {
                    unexpected(&e.to_string(), "engine.jobs (runner)")
                }
            }
            sleep(Duration::from_millis(50)).await;
        }
    });
    Ok(())
}

async fn send_batch(p: &Platform) -> Result<usize, Error> {
    let t = test(p);
    let _guard = t.sending.lock().await;
    dispatch::run(p).await
}

async fn sends(p: &Platform) -> Result<(), Error> {
    if !test(p).dispatch {
        return Ok(());
    }
    for _ in 0..200 {
        if send_batch(p).await? == 0 {
            return Ok(());
        }
    }
    Err(Error::other(
        "the dispatcher still had sends due after 200 batches",
    ))
}

async fn pass(p: &Platform, background: bool) -> Result<usize, Error> {
    let t = test(p);
    let clock = p.seams.get::<HarnessClock>()?;
    let _pass = clock.between_passes.lock().await;
    let workers = t.workers.lock().await;
    if background && workers.stopped {
        return Ok(0);
    }
    let mut work = 0;
    if workers.relay_stopped_since.is_none()
        && let PollResult::Published { count, caught_up } = state(p).relay(p)?.poll_once().await?
    {
        work += count + usize::from(!caught_up);
    }
    work += queue::promote(p).await?;
    work += triggers::raise(p).await?;
    work += triggers::redeliver(p).await?;
    work += triggers::release(p).await?;
    let (stop, mut stopped) = tokio::sync::oneshot::channel();
    let arrivals = async {
        let mut total = 0;
        loop {
            tokio::select! {
                _ = &mut stopped => break,
                _ = sleep(Duration::from_millis(100)) => {
                    let promoted = queue::promote(p).await?;
                    total+=promoted;
                    if promoted>0 {total+=Box::pin(steps::run(p)).await?;}
                }
            }
        }
        Ok::<_, Error>(total)
    };
    let steps = async move {
        let started = Instant::now();
        let mut total = 0;
        for _ in 0..50 {
            let count = Box::pin(steps::run(p)).await?;
            total += count;
            if count == 0 || started.elapsed().as_millis() >= 100 {
                break;
            }
        }
        let _ = stop.send(());
        Ok::<_, Error>(total)
    };
    let (promoted, ran) = tokio::join!(arrivals, steps);
    Ok(work + promoted? + ran?)
}

async fn settle(p: &Platform) -> Result<(), Error> {
    if !test(p).engine {
        return sends(p).await;
    }
    for _ in 0..500 {
        if pass(p, false).await? + triggers::drain(p).await == 0 && state(p).alone.idle().await == 0 {
            sends(p).await?;
            if pass(p, false).await? == 0 {
                return Ok(());
            }
        }
    }
    Err(Error::other(
        "the engine still had work after 500 passes: a workflow that never rests",
    ))
}

async fn advance(p: Platform, input: Value) -> Result<Value, Error> {
    let ms = input["ms"].as_f64().unwrap_or_default();
    if ms < 0. {
        return Err(Error::other("the clock only moves forward"));
    }
    let t = test(&p);
    if t.engine && input.get("holding").is_some() {
        let mut workers = t.workers.lock().await;
        let db = system(&p).await?;
        db.execute("UPDATE engine.pending SET run_at = run_at - make_interval(secs => $1) WHERE state IN (0, 3)",params![ms/1000.]).await?;
        db.execute(r"UPDATE engine.scheduled_event SET run_at = run_at - make_interval(secs => $1), missed_at = missed_at - make_interval(secs => $1),
              key = CASE WHEN run_at - make_interval(secs => $1) <= now() AND key ~ ':\d{4}-\d{2}-\d{2}$' AND tool IN (SELECT tool FROM engine.platform_tools) THEN key || ':' || gen_random_uuid() ELSE key END",params![ms/1000.]).await?;
        if let Some(at) = &workers.relay_stopped_since {
            let ids = workers.waiting.iter().cloned().collect::<Vec<_>>();
            let rows=db.query("UPDATE outbox_events SET created_at = created_at - make_interval(secs => $1::float8 / 1000)
              WHERE created_at >= $2 OR event_id = ANY ($3::uuid[]) RETURNING event_id::text",params![ms,at,ids]).await?;
            workers.waiting.extend(rows.iter().map(|r| r.string("event_id")));
        }
    }
    if t.dispatch {
        let _sending = t.sending.lock().await;
        let db = system(&p).await?;
        db.execute(r#"UPDATE engine.dispatch SET run_at = run_at - make_interval(secs => $1), send_started_at = send_started_at - make_interval(secs => $1) WHERE state = 0"#,params![ms/1000.]).await?;
    }
    Ok(json!({}))
}

async fn relay(p: Platform, input: Value) -> Result<Value, Error> {
    let t = test(&p);
    let engine = state(&p);
    let relay = engine.relay(&p)?;
    if input["action"] == "mark" {
        settle(&p).await?
    }
    {
        let mut workers = t.workers.lock().await;
        match input["action"].as_str() {
            Some("stop") => {
                relay.close().await;
                if workers.relay_stopped_since.is_none() {
                    workers.relay_stopped_since = system(&p)
                        .await?
                        .query_opt("SELECT now() AS now", &[])
                        .await?
                        .map(|r| r.string("now"));
                }
                return Ok(Value::Null);
            }
            Some("start") => {
                workers.relay_stopped_since = None;
                workers.waiting.clear();
            }
            Some("mark") => {
                let row=system(&p).await?.query_opt("SELECT base::text AS base, target::text AS target, after_txid::text AS after_txid, after_seq::text AS after_seq FROM outbox_relay_positions WHERE relay = $1",params![relay.name()]).await?
                .ok_or_else(||Error::other(format!("the relay {} has saved no position yet",relay.name())))?;
                return Ok(
                    json!({"base":row.str("base"),"target":row.str("target"),"afterTxid":row.str("after_txid"),"afterSeq":row.str("after_seq")}),
                );
            }
            Some("rewind") => {
                relay.close().await;
                let mark = &input["mark"];
                system(&p).await?.execute("UPDATE outbox_relay_positions SET base = $2::text::pg_snapshot, target = $3::text::pg_snapshot,
                  after_txid = $4::text::xid8, after_seq = $5, updated_at = now() WHERE relay = $1",params![relay.name(),&mark["base"],&mark["target"],&mark["afterTxid"],&mark["afterSeq"]]).await?;
            }
            Some("deliveries") => {
                return Ok(json!(
                    lock(&t.deliveries)
                        .get(input["eventId"].as_str().unwrap_or_default())
                        .copied()
                        .unwrap_or_default()
                ));
            }
            _ => return Err(Error::other("unknown relay action")),
        }
    }
    settle(&p).await?;
    Ok(Value::Null)
}

pub fn worker_id(p: &Platform, part: &str) -> String {
    if part == "engine"
        && let Some(t) = p.seams.find::<Test>()
    {
        let deploys = t.deploys.load(Ordering::SeqCst);
        if deploys > 0 {
            return format!("e2e-engine-{deploys}");
        }
    }
    format!("e2e-{part}")
}

async fn deploy(p: Platform, input: Value) -> Result<Value, Error> {
    let t = test(&p);
    let next = match input.as_object() {
        Some(shipped) => t.contracts.merged_object(shipped)?,
        None => t.contracts.current(),
    };
    p.check_deploy(&next).await?;
    let mut workers = t.workers.lock().await;
    workers.halt(&p).await?;
    let engine = state(&p);
    *lock(&engine.virtual_time) = 0.;
    *lock(&engine.active) = Default::default();
    t.contracts.replace(next);
    t.deploys.fetch_add(1, Ordering::SeqCst);
    workers.stopped = false;
    Ok(json!({}))
}

pub fn wire(module: Module) -> Module {
    module
        .provide(|p| {
            if bridge(&p.seams).is_some() {
                let contracts = Arc::new(Contracts::default());
                p.seams.put::<dyn StepContracts>(contracts.clone());
                p.seams.put(contracts);
            }
        })
        .at_start("engine harness", start)
        .harness("settle", |p, _| async move {
            let t = test(&p);
            sends(&p).await?;
            jobs::drain(&p, t.dispatch).await?;
            if t.dispatch {
                madops_base::kit::outbox::settle_relays().await;
                sends(&p).await?;
            }
            Ok(json!({}))
        })
        .harness("rest", |p, _| async move {
            triggers::drain(&p).await;
            Ok(Value::Null)
        })
        .harness("advance", advance)
        .harness("enrol", |p, input| async move {
            let events: Vec<_> = serde_json::from_value(input)?;
            Ok(json!(triggers::enrol(&p, &events).await?))
        })
        .harness("drain", |p, _| async move {
            settle(&p).await?;
            Ok(json!({}))
        })
        .harness("dispatch", |p, _| async move {
            sends(&p).await?;
            Ok(json!({}))
        })
        .harness("relay", relay)
        .harness("triggerLog", |p, _| async move {
            Ok(json!(*lock(&test(&p).trigger_log)))
        })
        .harness("stop", |p, _| async move {
            test(&p).workers.lock().await.halt(&p).await?;
            Ok(Value::Null)
        })
        .harness("deploy", deploy)
}
