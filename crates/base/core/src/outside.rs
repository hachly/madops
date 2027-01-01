// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore};

use crate::db::DbError;
use crate::error::{Error, ErrorCode, StoppedOutside, ToolError};

tokio::task_local! {
    static REHEARSAL: Arc<Notify>;
}

pub async fn rehearsed<T>(work: impl Future<Output = T>) -> Option<T> {
    let left = Arc::new(Notify::new());
    tokio::select! {
        biased;
        out = REHEARSAL.scope(left.clone(), work) => Some(out),
        () = left.notified() => None,
    }
}

pub fn rehearsing() -> bool {
    REHEARSAL.try_with(|_| ()).is_ok()
}

pub async fn leave() {
    if let Ok(left) = REHEARSAL.try_with(Arc::clone) {
        left.notify_one();
        std::future::pending::<()>().await;
    }
}

tokio::task_local! {
    static UNTIL: Option<Instant>;
}

pub async fn cut_at<T>(until: Option<Instant>, work: impl Future<Output = T>) -> T {
    UNTIL.scope(until, work).await
}

pub fn until() -> Option<Instant> {
    UNTIL.try_with(|until| *until).ok().flatten()
}

pub async fn in_time<T>(tool: &str, work: impl Future<Output = Result<T, Error>>) -> Result<T, Error> {
    let Some(until) = until() else { return work.await };
    tokio::time::timeout_at(until.into(), cut_at(Some(until - Duration::from_millis(300)), work)).await.unwrap_or_else(|_| {
        let mut error = ToolError::new(ErrorCode::OperationInProgress, "There was no answer in time.");
        error.stopped_outside = Some(StoppedOutside { tool: tool.to_owned(), never: None });
        Err(error.into())
    })
}

struct Turn {
    places: Arc<Semaphore>,
    taken: Mutex<Option<OwnedSemaphorePermit>>,
}

impl Turn {
    fn is_taken(&self) -> bool {
        self.taken.lock().unwrap_or_else(PoisonError::into_inner).is_some()
    }

    fn keep(&self, place: OwnedSemaphorePermit) {
        *self.taken.lock().unwrap_or_else(PoisonError::into_inner) = Some(place);
    }
}

tokio::task_local! {
    static TURN: Option<Arc<Turn>>;
}

const TURN_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

fn turn() -> Option<Arc<Turn>> {
    TURN.try_with(Clone::clone).ok().flatten()
}

pub async fn in_turns<T>(places: &Arc<Semaphore>, call: impl Future<Output = T>) -> T {
    let turn = turn().filter(|outer| outer.is_taken()).unwrap_or_else(|| Arc::new(Turn { places: places.clone(), taken: Mutex::new(None) }));
    TURN.scope(Some(turn), call).await
}

pub async fn without_turn<T>(work: impl Future<Output = T>) -> T {
    TURN.scope(turn().filter(|turn| turn.is_taken()), work).await
}

pub async fn my_turn() {
    let Some(turn) = turn().filter(|turn| !turn.is_taken()) else { return };
    match turn.places.clone().try_acquire_owned() {
        Ok(place) => turn.keep(place),
        Err(_) => {
            crate::money::refuse(DbError::waits_turn().into()).await;
        }
    }
}

pub async fn wait_turn() -> bool {
    let Some(turn) = turn() else { return false };
    if turn.is_taken() {
        return true;
    }
    match tokio::time::timeout(TURN_WAIT, turn.places.clone().acquire_owned()).await {
        Ok(Ok(place)) => {
            turn.keep(place);
            true
        }
        _ => false,
    }
}
pub fn provider_address(setting: &str, given: Option<&str>, real: &str) -> Result<String, Error> {
    let Some(given) = given.map(|url| url.trim_end_matches('/')).filter(|url| !url.is_empty()) else {
        return Ok(real.to_owned());
    };
    let here = |host: &str| host == "localhost" || host.trim_matches(['[', ']']).parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback());
    match reqwest::Url::parse(given) {
        Ok(url) if url.scheme() == "https" || (url.scheme() == "http" && url.host_str().is_some_and(here)) => Ok(given.to_owned()),
        _ => Err(Error::other(format!("{setting} is neither an https address nor one on this machine"))),
    }
}

pub fn google_refused_us(error: &Value) -> bool {
    ["details", "errors"].iter().filter_map(|list| error[*list].as_array()).flatten().filter_map(|e| e["reason"].as_str()).any(|reason| {
        matches!(reason, "SERVICE_DISABLED" | "BILLING_DISABLED" | "CONSUMER_SUSPENDED" | "CONSUMER_INVALID" | "GCP_SUSPENDED" | "accessNotConfigured")
    })
}
