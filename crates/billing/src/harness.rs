// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::Platform;
use madops_base::error::Error;
use madops_base::harness::HarnessBridge;
use madops_base::seams::networks::bridge::call;
use madops_base::seams::payment_providers::bridged::{BridgedPaymentProvider, ProviderShape};
use serde_json::{Value, json};

use crate::core::flush_mail;
use crate::deps::{Setup, billing_of, deps_of, settings_map};
use crate::plans::plans_from_settings;

const SETUP: &str = "fakes/billing/setup";

pub async fn setup(bridge: Arc<dyn HarnessBridge>) -> Result<Setup, Error> {
    let answer = call(bridge.as_ref(), SETUP, vec![])
        .await
        .map_err(|thrown| Error::other(thrown.message))?;
    let shape: ProviderShape = serde_json::from_value(
        answer.get("provider").cloned().unwrap_or(Value::Null),
    )
    .map_err(|e| {
        Error::other(format!(
            "{SETUP}: the harness answered in another shape: {e}"
        ))
    })?;
    let plans = plans_from_settings(&settings_map(
        answer.get("settings").unwrap_or(&Value::Null),
    ))?;
    Ok(Setup {
        off: answer.get("off").and_then(Value::as_bool).unwrap_or(false),
        from: answer
            .get("from")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        plans: Arc::new(plans),
        provider: Arc::new(
            BridgedPaymentProvider::new(bridge, shape)
                .with_prefix("fakes/payment-providers/billing"),
        ),
    })
}

pub async fn settle(platform: Platform, _input: Value) -> Result<Value, Error> {
    let billing = billing_of(&platform)?;
    if !billing.is_set_up() {
        return Ok(json!({}));
    }
    let deps = deps_of(&billing)?;
    if deps.plans.is_none() {
        return Ok(json!({}));
    }
    crate::activity::track(&platform, deps.now()).await?;
    flush_mail(&deps).await?;
    Ok(json!({}))
}

pub async fn advance(platform: Platform, input: Value) -> Result<Value, Error> {
    let billing = billing_of(&platform)?;
    let ms = input.get("ms").and_then(Value::as_f64).unwrap_or(0.0) as i64;
    let holding = input
        .get("holding")
        .and_then(Value::as_array)
        .is_some_and(|names| names.iter().any(|n| n.as_str() == Some("billing")));
    let waited = {
        let mut held = billing
            .held_ms
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if holding {
            *held += ms;
            return Ok(json!({}));
        }
        std::mem::take(&mut *held)
    };
    if !billing.is_set_up() {
        return Ok(json!({}));
    }
    crate::run(&deps_of(&billing)?, ms + waited).await?;
    Ok(json!({}))
}
