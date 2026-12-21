// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use madops_base::clock::{Clock, SystemClock};

use madops_base::seams::engine::{SendOptions, SendProvider, SendRequest, SendResult};

use crate::watchdog::{Watchdog, terminate};

const SAFETY: i64 = 5000;

#[derive(Clone)]
pub struct Window {
    start: Instant,
    wall: i64,
    lease: i64,
    watch: Option<Arc<Watchdog>>,
}

pub enum Answer {
    Withheld,
    TimedOut,
    Returned {
        result: SendResult,
        yes: bool,
        held: bool,
    },
}

impl Window {
    pub fn new(watch: Option<Arc<Watchdog>>) -> Self {
        Self {
            start: Instant::now(),
            wall: SystemClock.now(),
            lease: 0,
            watch,
        }
    }
    pub fn leased(&mut self, lease: i64) {
        self.lease = lease
    }
    pub fn allowed(&self, timeout: i64) -> bool {
        let left = self.lease - SAFETY - timeout;
        self.start.elapsed().as_millis() as i64 <= left
            && SystemClock.now() - self.wall <= left
            && self.watch.as_ref().is_some_and(|w| w.live())
    }
    pub async fn send(
        &self,
        provider: Arc<dyn SendProvider>,
        request: SendRequest,
        timeout: i64,
        late: impl FnOnce(SendResult) + Send + 'static,
    ) -> Answer {
        if !self.allowed(timeout) {
            return Answer::Withheld;
        }
        let flags = Arc::new((AtomicBool::new(false), AtomicBool::new(false)));
        let asked = flags.clone();
        let window = self.clone();
        let options = SendOptions {
            timeout_ms: timeout,
            may_write: Arc::new(move || {
                let ok = window.allowed(timeout);
                if ok {
                    asked.0.store(true, Ordering::SeqCst)
                } else {
                    asked.1.store(true, Ordering::SeqCst)
                }
                ok
            }),
        };
        let mut pending = tokio::spawn(async move {
            provider
                .send(&request, &options)
                .await
                .unwrap_or(SendResult::Uncertain)
        });
        if let Ok(answer) =
            tokio::time::timeout(Duration::from_millis(timeout as u64), &mut pending).await
        {
            return Answer::Returned {
                result: answer.unwrap_or(SendResult::Uncertain),
                yes: flags.0.load(Ordering::SeqCst),
                held: flags.1.load(Ordering::SeqCst),
            };
        }
        let end = self.start + Duration::from_millis(self.lease.max(0) as u64);
        tokio::spawn(async move {
            let result = tokio::select! {
                result=&mut pending=>result,
                _=tokio::time::sleep_until(end.into())=>{
                    if !flags.0.load(Ordering::SeqCst)&&!flags.1.load(Ordering::SeqCst){terminate(std::process::id())}
                    pending.await
                }
            };
            if let Ok(answer) = result {
                late(answer)
            }
        });
        Answer::TimedOut
    }
}
