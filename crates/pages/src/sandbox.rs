// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::any::Any;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use async_trait::async_trait;
use madops_base::error::Error;
use madops_base::seams::pages::{RenderError, RenderSandbox, SandboxLimits, SandboxRefusal};
use tokio::sync::{oneshot, watch};

pub const DEFAULT_LIMITS: SandboxLimits = SandboxLimits { time_ms: 30_000, memory_mb: 512, output_bytes: 50 * 1024 * 1024 };

pub struct Sandbox {
    limits: SandboxLimits,
    queue: Arc<Mutex<Queue>>,
    closed: watch::Sender<bool>,
    workers: watch::Sender<bool>,
}

struct Queue {
    size: usize,
    per_owner: usize,
    running: HashMap<String, usize>,
    waiting: VecDeque<(String, VecDeque<oneshot::Sender<Slot>>)>,
}

struct Slot {
    queue: Weak<Mutex<Queue>>,
    owner: String,
}

pub(crate) struct Permit {
    _slot: Slot,
    workers: watch::Sender<bool>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        let Some(pool) = self.queue.upgrade() else { return };
        let mut queue = pool.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = queue.running.get_mut(&self.owner) {
            *count -= 1;
            if *count == 0 {
                queue.running.remove(&self.owner);
            }
        }
        queue.schedule(&self.queue);
    }
}

impl Queue {
    fn schedule(&mut self, pool: &Weak<Mutex<Self>>) {
        while self.running.values().sum::<usize>() < self.size {
            let Some(i) = self.waiting.iter().position(|(owner, _)| self.running.get(owner).copied().unwrap_or(0) < self.per_owner) else { break };
            let Some((owner, mut requests)) = self.waiting.remove(i) else { break };
            if let Some(next) = requests.pop_front() {
                let slot = Slot { queue: pool.clone(), owner: owner.clone() };
                match next.send(slot) {
                    Ok(()) => *self.running.entry(owner.clone()).or_default() += 1,
                    Err(mut unused) => unused.queue = Weak::new(),
                }
            }
            if !requests.is_empty() {
                self.waiting.push_back((owner, requests));
            }
        }
    }
}

#[async_trait]
impl RenderSandbox for Sandbox {
    fn limits(&self) -> SandboxLimits {
        self.limits
    }
    async fn close(&self) {
        {
            let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            self.closed.send_replace(true);
            self.workers.send_replace(true);
            queue.waiting.clear();
        }
        self.workers.closed().await;
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub fn create_sandbox(size: Option<usize>, per_owner: Option<usize>, limits: Option<SandboxLimits>) -> Arc<dyn RenderSandbox> {
    let size = size.unwrap_or(4).max(1);
    let per_owner = per_owner.unwrap_or(size / 2).clamp(1, size);
    Arc::new(Sandbox {
        limits: limits.unwrap_or(DEFAULT_LIMITS),
        queue: Arc::new(Mutex::new(Queue { size, per_owner, running: HashMap::new(), waiting: VecDeque::new() })),
        closed: watch::channel(false).0,
        workers: watch::channel(false).0,
    })
}

impl Sandbox {
    async fn acquire(&self, owner: String) -> Result<Slot, Error> {
        let (tx, rx) = oneshot::channel();
        let closed = || Error::other("The render sandbox is closed.");
        {
            let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            if *self.closed.borrow() {
                return Err(closed());
            }
            if let Some((_, requests)) = queue.waiting.iter_mut().find(|(name, _)| name == &owner) {
                requests.push_back(tx);
            } else {
                queue.waiting.push_back((owner.clone(), VecDeque::from([tx])));
            }
            queue.schedule(&Arc::downgrade(&self.queue));
        }
        rx.await.map_err(|_| closed())
    }
}

pub fn output_limit(limits: SandboxLimits, bytes: u64) -> Result<(), RenderError> {
    if bytes > limits.output_bytes {
        return Err(SandboxRefusal::new(format!("The render passed the output limit of {} MB.", (limits.output_bytes as f64 / 1048576.0).round())).into());
    }
    Ok(())
}

pub(crate) async fn submit<T, F: Future<Output = Result<T, RenderError>>>(
    sandbox: &dyn RenderSandbox,
    owner: Option<String>,
    task: impl FnOnce(Arc<Permit>) -> F,
) -> Result<T, RenderError> {
    let limits = sandbox.limits();
    let Some(pool) = sandbox.as_any().downcast_ref::<Sandbox>() else { return Err(Error::other("The render sandbox is closed.").into()) };
    let mut closed = pool.closed.subscribe();
    let slot = pool.acquire(owner.unwrap_or_default()).await?;
    let permit = Arc::new(Permit { _slot: slot, workers: pool.workers.clone() });
    tokio::select! {
        biased;
        _ = closed.changed() => Err(Error::other("The render sandbox stopped before the render finished.").into()),
        result = tokio::time::timeout(Duration::from_millis(limits.time_ms), task(permit.clone())) => {
            result.unwrap_or_else(|_| Err(SandboxRefusal::new(format!("The render passed the time limit of {} seconds.", (limits.time_ms as f64 / 1000.0).round())).into()))
        }
    }
}

impl Permit {
    pub(crate) async fn blocking<T: Send + 'static>(self: Arc<Self>, task: impl FnOnce() -> Result<T, RenderError> + Send + 'static) -> Result<T, RenderError> {
        let stopped = || Error::other("The render sandbox stopped before the render finished.");
        let worker = self.workers.subscribe();
        if *worker.borrow() {
            return Err(stopped().into());
        }
        tokio::task::spawn_blocking(move || {
            let _worker = worker;
            let _permit = self;
            task()
        })
        .await
        .map_err(|_| stopped())?
    }
}
