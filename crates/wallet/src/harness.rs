// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::error::Error;
use madops_base::harness::HarnessBridge;
use madops_base::seams::declared::wallet::PlatformEvents;
use madops_base::seams::declared::wallet::bridged::{BridgedPlatformPayments, BridgedProviderBilling};
use madops_base::seams::networks::bridge::call;
use serde_json::Value;

use crate::deps::{DEFAULT_LIMITS, Harnessed, WalletLimits};
use crate::price_list::{Book, book_of, money_of};

pub const SETUP_PATH: &str = "wallet/harness";

pub struct Setup {
    pub parts: Harnessed,
    pub limits: WalletLimits,
    pub book: Book,
}

pub async fn setup(bridge: Arc<dyn HarnessBridge>) -> Result<Setup, Error> {
    let answer = call(bridge.as_ref(), SETUP_PATH, Vec::new()).await.map_err(|thrown| Error::other(format!("{SETUP_PATH}: {}", thrown.message)))?;
    let engine = call(bridge.as_ref(), "fakes/engine/describe", Vec::new()).await.map_err(|thrown| Error::other(thrown.message))?;
    let book = book_of(&answer["book"]);
    let given = &answer["limits"];
    let limits = WalletLimits {
        top_up_daily: money_of(&given["topUpDaily"]).unwrap_or(DEFAULT_LIMITS.top_up_daily),
        client_top_up_daily: money_of(&given["clientTopUpDaily"]).unwrap_or(DEFAULT_LIMITS.client_top_up_daily),
        top_up_tax_bps: given["topUpTaxBps"].as_i64().or_else(|| given["topUpTaxBps"].as_str().and_then(|t| t.parse().ok())).unwrap_or(DEFAULT_LIMITS.top_up_tax_bps),
    };
    let payments = &answer["platformPayments"];
    let methods: Vec<String> = payments["methods"].as_array().map_or_else(Vec::new, |m| m.iter().filter_map(Value::as_str).map(str::to_owned).collect());
    let platform_payments = BridgedPlatformPayments::new(bridge.clone(), payments["provider"].as_str().map(str::to_owned), methods);
    let platform_events: Option<PlatformEvents> = serde_json::from_value(answer["platformEvents"].clone()).ok();
    Ok(Setup {
        parts: Harnessed {
            dispatch: engine["dispatch"] == true,
            platform_payments: Some(Arc::new(platform_payments)),
            platform_events,
            provider_billing: Some(Arc::new(BridgedProviderBilling::new(bridge))),
        },
        limits,
        book,
    })
}
