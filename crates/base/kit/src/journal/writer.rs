// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use deadpool_postgres::Pool;
use madops_base_core::db::{Database, Db, Param, Row};
use madops_base_core::error::Error;
use madops_base_core::json::{iso_ms, stringify};
use madops_base_runtime::JournalFlush;
use serde_json::{Value, json};
use tokio::sync::watch;

use super::store::JournalStore;

pub const OUTAGE_HOLD: &str = "journal-outage";

pub fn entry_name(cell: &str, seq: i64, id: &str) -> String {
    format!("journal/{cell}/{seq:0>20}-{id}.json")
}

pub fn heartbeat_prefix(cell: &str) -> String {
    format!("heartbeat/{cell}/")
}

pub fn heartbeat_name(cell: &str, position: i64, at_ms: i64) -> String {
    format!("{}{position:0>20}-{at_ms:0>15}.json", heartbeat_prefix(cell))
}

pub async fn latest_heartbeat(store: &dyn JournalStore, cell: &str) -> Result<Option<Value>, Error> {
    let names = store.list(&heartbeat_prefix(cell)).await?;
    let Some(newest) = names.last() else { return Ok(None) };
    match store.get(newest).await? {
        None => Ok(None),
        Some(body) => Ok(Some(serde_json::from_str(&body)?)),
    }
}

fn seq_text(row: &Row, column: &str) -> String {
    row.i64(column).map(|n| n.to_string()).or_else(|| row.str(column)).unwrap_or_default()
}

fn seq_of(row: &Row) -> String {
    seq_text(row, "seq")
}

pub type ErrorHook = Arc<dyn Fn(&Error) + Send + Sync>;

#[derive(Clone)]
pub struct JournalWriterOptions {
    pub migrator: Pool,
    pub recovery: Arc<dyn JournalStore>,
    pub third: Arc<dyn JournalStore>,
    pub cell: String,
    pub region: String,
    pub on_outage: Option<ErrorHook>,
    pub on_error: Option<ErrorHook>,
    pub flush_ms: Option<u64>,
    pub heartbeat_ms: Option<u64>,
}

struct Inner {
    options: JournalWriterOptions,
    flushing: tokio::sync::Mutex<()>,
    in_outage: Mutex<bool>,
    timers: Mutex<Option<watch::Sender<bool>>>,
}

#[derive(Clone)]
pub struct JournalWriter(Arc<Inner>);

pub fn create_journal_writer(options: JournalWriterOptions) -> JournalWriter {
    JournalWriter(Arc::new(Inner { options, flushing: tokio::sync::Mutex::new(()), in_outage: Mutex::new(false), timers: Mutex::new(None) }))
}

enum Stored {
    Recovery,
    Third,
}

impl JournalWriter {
    fn report(&self, hook: Option<&ErrorHook>, error: &Error) {
        if let Some(hook) = hook {
            hook(error);
        }
    }

    async fn store_one(&self, migrator: &Db, row: &Row) -> Result<Option<Stored>, Error> {
        let options = &self.0.options;
        let seq: i64 = seq_of(row).parse().unwrap_or(0);
        let id = row.string("id");
        let entry = json!({
            "v": 1,
            "seq": seq,
            "id": id,
            "at": iso_ms(row.ms("at").unwrap_or(0)),
            "accountId": row.string("account_id"),
            "subAccountId": row.str("sub_account_id"),
            "kind": row.string("kind"),
            "eventType": row.string("event_type"),
            "ref": row.value("ref"),
        });
        let name = entry_name(&options.cell, seq, &id);
        let body = stringify(&entry);
        let first = match options.recovery.put_once(&name, &body).await {
            Ok(()) => return Ok(Some(Stored::Recovery)),
            Err(error) => error,
        };
        let second = match options.third.put_once(&name, &body).await {
            Ok(()) => return Ok(Some(Stored::Third)),
            Err(error) => error,
        };
        let was = std::mem::replace(&mut *self.0.in_outage.lock().unwrap_or_else(PoisonError::into_inner), true);
        if !was {
            self.report(options.on_outage.as_ref(), &Error::other(format!("neither journal bucket took an entry: {first}; {second}")));
        }
        let held = migrator
            .query(
                "SELECT engine.send_hold_put($1, ARRAY[$2], $3, $4)",
                &[
                    Param::from(OUTAGE_HOLD),
                    Param::from("marketing"),
                    Param::from("Neither recovery journal bucket takes entries, so marketing sends wait until the journal catches up."),
                    Param::Text(format!("journal-writer:{}", options.cell)),
                ],
            )
            .await;
        if let Err(error) = held {
            self.report(options.on_error.as_ref(), &error.into());
        }
        Ok(None)
    }

    async fn flush_once(&self) -> Result<i64, Error> {
        let migrator = Database::borrow(&self.0.options.migrator).await?;
        let mut stored = 0;
        loop {
            let rows = migrator
                .query("SELECT seq, id, at, account_id, sub_account_id, kind, event_type, ref FROM recovery.journal WHERE stored_at IS NULL ORDER BY seq LIMIT 200", &[])
                .await?;
            if rows.is_empty() {
                break;
            }
            for row in &rows {
                let Some(place) = self.store_one(&migrator, row).await? else { return Ok(stored) };
                let stored_in = match place {
                    Stored::Recovery => "recovery",
                    Stored::Third => "third",
                };
                migrator
                    .query(
                        "UPDATE recovery.journal SET stored_at = now(), stored_in = $3 WHERE account_id = $1 AND seq = $2 AND stored_at IS NULL",
                        &[Param::from(row.string("account_id")), Param::Text(seq_of(row)), Param::from(stored_in)],
                    )
                    .await?;
                stored += 1;
            }
            *self.0.in_outage.lock().unwrap_or_else(PoisonError::into_inner) = false;
            if rows.len() < 200 {
                break;
            }
        }
        migrator
            .query(
                "SELECT engine.send_hold_clear(hold, $2, $3) FROM engine.send_holds WHERE hold = $1",
                &[Param::from(OUTAGE_HOLD), Param::from("The journal caught up: every entry is stored in a bucket."), Param::Text(format!("journal-writer:{}", self.0.options.cell))],
            )
            .await?;
        Ok(stored)
    }

    pub async fn flush(&self) -> Result<i64, Error> {
        let _turn = self.0.flushing.lock().await;
        self.flush_once().await
    }

    pub async fn heartbeat(&self) -> Result<(), Error> {
        let options = &self.0.options;
        let migrator = Database::borrow(&options.migrator).await?;
        let row = migrator.query_opt("SELECT max(seq) AS position, now() AS at FROM recovery.journal WHERE stored_at IS NOT NULL", &[]).await?;
        let position: i64 = row.as_ref().map(|r| seq_text(r, "position")).and_then(|t| t.parse().ok()).unwrap_or(0);
        let at = row.as_ref().and_then(|r| r.ms("at")).unwrap_or(0);
        let body = stringify(&json!({ "position": position, "at": iso_ms(at), "region": options.region }));
        let name = heartbeat_name(&options.cell, position, at);
        let (a, b) = futures::join!(options.recovery.put_once(&name, &body), options.third.put_once(&name, &body));
        if let Some(failed) = [a, b].into_iter().find_map(Result::err) {
            self.report(options.on_error.as_ref(), &failed);
        }
        Ok(())
    }

    pub fn start(&self) {
        let mut timers = self.0.timers.lock().unwrap_or_else(PoisonError::into_inner);
        if timers.is_some() {
            return;
        }
        let (stop, stopped) = watch::channel(false);
        *timers = Some(stop);
        let every = |ms: u64, beat: bool| {
            let writer = self.clone();
            let mut stopped = stopped.clone();
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        () = tokio::time::sleep(Duration::from_millis(ms)) => {}
                        _ = stopped.wait_for(|s| *s) => return,
                    }
                    let done = if beat { writer.heartbeat().await } else { writer.flush().await.map(|_| ()) };
                    if let Err(error) = done {
                        writer.report(writer.0.options.on_error.as_ref(), &error);
                    }
                    if *stopped.borrow() {
                        return;
                    }
                }
            });
        };
        every(self.0.options.flush_ms.unwrap_or(2_000), false);
        every(self.0.options.heartbeat_ms.unwrap_or(5_000), true);
    }

    pub async fn stop(&self) {
        if let Some(stop) = self.0.timers.lock().unwrap_or_else(PoisonError::into_inner).take() {
            let _ = stop.send(true);
        }
        let _turn = self.0.flushing.lock().await;
    }
}

#[async_trait]
impl JournalFlush for JournalWriter {
    async fn flush(&self) -> Result<(), Error> {
        JournalWriter::flush(self).await.map(|_| ())
    }
}
