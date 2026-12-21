// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::Platform;
use madops_base::error::Error;
use madops_base::harness::HarnessBridge;
use madops_base::params;
use madops_base::seams::payment_providers::{PaymentProvider, RELAY_STRIPE};
use madops_base::seams::payment_providers::bridged::{BridgedPaymentProvider, ProviderShape};
use serde_json::{Value, json};

use crate::deps::deps_in;
use crate::relay::{PLATFORM_PAYMENT_ACCOUNT, SigningSecret};
use crate::stripe::hmac_hex;

pub fn relay_secret() -> SigningSecret {
    Arc::new(|account| hmac_hex("harness-relay-payment-events", account.unwrap_or(PLATFORM_PAYMENT_ACCOUNT)))
}

pub fn provider(bridge: Arc<dyn HarnessBridge>, shape: ProviderShape) -> Arc<dyn PaymentProvider> {
    if shape.id == RELAY_STRIPE {
        Arc::new(BridgedPaymentProvider::with_signing_secret(bridge, shape, relay_secret()))
    } else {
        Arc::new(BridgedPaymentProvider::new(bridge, shape))
    }
}

const MOVES: [&str; 4] = [
    "UPDATE payments.checkouts SET created_at = created_at - make_interval(secs => $1::double precision / 1000) WHERE status = 'open'",
    "UPDATE payments.charge_looks SET first_seen = first_seen - make_interval(secs => $1::double precision / 1000), next_at = next_at - make_interval(secs => $1::double precision / 1000)",
    "UPDATE payments.refund_looks SET first_seen = first_seen - make_interval(secs => $1::double precision / 1000), next_at = next_at - make_interval(secs => $1::double precision / 1000)",
    "UPDATE payments.cards SET detach_queued_at = detach_queued_at - make_interval(secs => $1::double precision / 1000), detach_next_at = detach_next_at - make_interval(secs => $1::double precision / 1000) WHERE detach_token IS NOT NULL",
];

pub async fn advance(platform: &Platform, input: &Value) -> Result<Value, Error> {
    let deps = deps_in(&platform.seams)?;
    let ms = input.get("ms").and_then(Value::as_f64).unwrap_or(0.0);
    let holding = input.get("holding").and_then(Value::as_array).is_some_and(|names| names.iter().any(|n| n.as_str() == Some("payments")));
    let total = {
        let mut held = deps.held_ms.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if holding {
            *held += ms;
            return Ok(json!({}));
        }
        let total = ms + *held;
        *held = 0.0;
        total
    };
    let moved = madops_base::json::js_number(total);
    platform
        .database
        .system(|db| async move {
            for sql in MOVES {
                db.query(sql, params![moved.as_str()]).await?;
            }
            Ok::<_, Error>(())
        })
        .await?;
    Ok(json!({}))
}
