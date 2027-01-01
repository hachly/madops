// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::Notify;

#[derive(Clone)]
pub struct Lanes(Arc<Inner>);

struct Inner {
    each: usize,
    all: usize,
    busy: Mutex<HashMap<String, usize>>,
    left: Notify,
}

pub struct Lane {
    lanes: Lanes,
    place: String,
}

impl Default for Lanes {
    fn default() -> Self {
        Self::new(16, 64)
    }
}

impl Lanes {
    pub fn new(each: usize, all: usize) -> Self {
        Self(Arc::new(Inner { each, all, busy: Mutex::default(), left: Notify::new() }))
    }

    fn counts(&self) -> MutexGuard<'_, HashMap<String, usize>> {
        self.0.busy.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn enter(&self, place: &str) -> Option<Lane> {
        let mut busy = self.counts();
        if busy.values().sum::<usize>() >= self.0.all || busy.get(place).is_some_and(|n| *n >= self.0.each) {
            return None;
        }
        *busy.entry(place.to_owned()).or_default() += 1;
        Some(Lane { lanes: self.clone(), place: place.to_owned() })
    }

    pub fn room(&self) -> usize {
        self.0.all.saturating_sub(self.counts().values().sum())
    }

    pub fn busy(&self) -> Vec<(String, usize)> {
        self.counts().iter().map(|(place, n)| (place.clone(), *n)).collect()
    }

    pub fn full(&self) -> Vec<String> {
        self.counts().iter().filter(|(_, n)| **n >= self.0.each).map(|(place, _)| place.clone()).collect()
    }

    pub async fn idle(&self) -> usize {
        let mut waited = 0;
        loop {
            let left = self.0.left.notified();
            let running: usize = self.counts().values().sum();
            if running == 0 {
                return waited;
            }
            waited += running;
            left.await;
        }
    }
}

impl Drop for Lane {
    fn drop(&mut self) {
        let mut busy = self.lanes.counts();
        if let Some(n) = busy.get_mut(&self.place) {
            *n -= 1;
            if *n == 0 {
                busy.remove(&self.place);
            }
        }
        drop(busy);
        self.lanes.0.left.notify_waiters();
    }
}
