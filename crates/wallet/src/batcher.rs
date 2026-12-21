// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use tokio::sync::oneshot;

use crate::db::{Fail, R};
use crate::slice::{OpOut, SliceOp};
use crate::wallet::Wallet;

struct Pending {
    wallet: Arc<Wallet>,
    op: SliceOp,
    reply: oneshot::Sender<R<OpOut>>,
}

#[derive(Default)]
struct Lane {
    items: VecDeque<Pending>,
    running: bool,
}

pub struct SliceBatcher {
    max: usize,
    lanes: Mutex<HashMap<String, Lane>>,
}

impl SliceBatcher {
    pub fn new(max: usize) -> Self {
        Self { max: max.max(1), lanes: Mutex::new(HashMap::new()) }
    }

    pub async fn run(self: &Arc<Self>, lane: String, wallet: Arc<Wallet>, op: SliceOp) -> R<OpOut> {
        let (reply, answer) = oneshot::channel();
        self.lanes.lock().unwrap_or_else(std::sync::PoisonError::into_inner).entry(lane.clone()).or_default().items.push_back(Pending { wallet, op, reply });
        self.pump(lane);
        answer.await.unwrap_or_else(|_| Err(Fail::other("the batch returned no result for an operation")))
    }

    fn pump(self: &Arc<Self>, lane: String) {
        let take: Vec<Pending> = {
            let mut lanes = self.lanes.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(l) = lanes.get_mut(&lane) else { return };
            if l.running || l.items.is_empty() {
                return;
            }
            l.running = true;
            let n = l.items.len().min(self.max);
            l.items.drain(..n).collect()
        };
        let this = self.clone();
        tokio::spawn(async move {
            let Some(first) = take.first().map(|p| p.wallet.clone()) else { return };
            let ops: Vec<SliceOp> = take.iter().map(|p| p.op.clone()).collect();
            match first.apply_ops(&lane, ops).await {
                Ok(results) => {
                    let mut results = results.into_iter();
                    for p in take {
                        let answer = results.next().ok_or_else(|| Fail::other("the batch returned no result for an operation"));
                        let _ = p.reply.send(answer);
                    }
                }
                Err(error) => {
                    for p in take {
                        let _ = p.reply.send(Err(error.cloned()));
                    }
                }
            }
            {
                let mut lanes = this.lanes.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(l) = lanes.get_mut(&lane) {
                    l.running = false;
                    if l.items.is_empty() {
                        lanes.remove(&lane);
                    }
                }
            }
            this.pump(lane);
        });
    }
}
