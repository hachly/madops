// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, Mutex, PoisonError, Weak};

use madops_base_core::error::Error;
use madops_base_core::harness::{HarnessBridge, bridged};
use serde_json::json;

use super::{Inner, OutboxEvent, SnapshotRelay};

static ENGINE: Mutex<Weak<RelayHarness>> = Mutex::new(Weak::new());

pub struct RelayHarness {
    bridge: Arc<dyn HarnessBridge>,
    relay: Mutex<Weak<Inner>>,
    held: Mutex<Vec<OutboxEvent>>,
}

impl RelayHarness {
    pub fn install(bridge: Arc<dyn HarnessBridge>) -> Arc<Self> {
        let controls = Arc::new(Self {
            bridge,
            relay: Mutex::default(),
            held: Mutex::default(),
        });
        *ENGINE.lock().unwrap_or_else(PoisonError::into_inner) = Arc::downgrade(&controls);
        controls
    }

    pub(super) fn attach(relay: &SnapshotRelay) -> Option<Arc<Self>> {
        if relay.name() != "e2e-engine" {
            return None;
        }
        let controls = ENGINE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .upgrade()?;
        *controls
            .relay
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Arc::downgrade(&relay.0);
        Some(controls)
    }

    pub(crate) async fn redelivering(ids: &[String]) -> Result<(), Error> {
        let controls = ENGINE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .upgrade();
        if let Some(controls) = controls {
            controls.delivering(ids).await?;
        }
        Ok(())
    }

    async fn delivering(&self, ids: &[String]) -> Result<(), Error> {
        self.bridge
            .post("fakes/engine/delivering", &json!({"ids": ids}))
            .await?;
        Ok(())
    }

    pub(super) async fn filter(&self, events: Vec<OutboxEvent>) -> Result<Vec<OutboxEvent>, Error> {
        let input = json!({"events": events.iter().map(OutboxEvent::to_json).collect::<Vec<_>>()});
        let holds: Vec<bool> = bridged(self.bridge.as_ref(), "fakes/engine/hold", &input).await?;
        if holds.len() != events.len() {
            return Err(Error::other("the relay needs one decision per event"));
        }
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        let mut send = Vec::new();
        for (event, hold) in events.into_iter().zip(holds) {
            if hold {
                held.push(event);
            } else {
                send.push(event);
            }
        }
        Ok(send)
    }

    pub async fn release(&self, request: u64) -> Result<usize, Error> {
        let Some(inner) = self
            .relay
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .upgrade()
        else {
            return Ok(0);
        };
        let relay = SnapshotRelay(inner);
        let _session = relay.0.session.lock().await;
        let events = std::mem::take(&mut *self.held.lock().unwrap_or_else(PoisonError::into_inner));
        let input = json!({"request":request, "events": events.iter().map(OutboxEvent::to_json).collect::<Vec<_>>()});
        let order: Vec<usize> = bridged(self.bridge.as_ref(), "fakes/engine/order", &input).await?;
        for &index in &order {
            let event = events
                .get(index)
                .ok_or_else(|| Error::other("the relay can only release held events"))?;
            self.delivering(std::slice::from_ref(&event.event_id))
                .await?;
            (relay.0.options.publish)(vec![event.clone()], relay.signal()).await?;
        }
        Ok(order.len())
    }
}
