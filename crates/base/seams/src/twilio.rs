// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use madops_base_core::error::Error;
use madops_base_core::seams::Seams;
use serde::{Deserialize, Serialize};

mod http;
pub use http::{HttpAnswer, HttpRequest, TransportError, socket_transport};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FeeKind {
    NumberMonth,
    A2p,
    FailedMessages,
}

impl FeeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NumberMonth => "number-month",
            Self::A2p => "a2p",
            Self::FailedMessages => "failed-messages",
        }
    }
}

pub const FEE_ITEMS: [(FeeKind, &[&str]); 3] = [
    (FeeKind::NumberMonth, &["number.local.month", "number.mobile.month", "number.toll-free.month"]),
    (FeeKind::A2p, &["a2p"]),
    (FeeKind::FailedMessages, &["sms.failed"]),
];

pub fn fee_kind_of(item: &str) -> Option<FeeKind> {
    FEE_ITEMS.iter().find(|(_, items)| items.iter().any(|cover| item == *cover || item.strip_prefix(cover).is_some_and(|rest| rest.starts_with('.')))).map(|(kind, _)| *kind)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubaccountFee {
    pub account: String,
    pub kind: FeeKind,
    pub day: String,
    pub cost: i128,
    pub count: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExchangeRates {
    pub day: String,
    pub per_euro: BTreeMap<String, String>,
}

#[async_trait]
pub trait Exchange: Send + Sync {
    async fn rates(&self) -> Result<ExchangeRates, Error>;
}

pub fn put_exchange(seams: &Seams, exchange: Arc<dyn Exchange>) {
    seams.put::<dyn Exchange>(exchange);
}

pub fn find_exchange(seams: &Seams) -> Option<Arc<dyn Exchange>> {
    seams.find::<dyn Exchange>()
}
