// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};

use super::connector::{RelayConnector, SeamCalls, SeamOptions, relay_seam};
use super::protocol::{RelayError, Seam, SeamRules, define_seam};

fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(deserializer).map(Some)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmailStanding {
    pub neutral_domain: String,
    pub spf_include: String,
    pub dkim_zone: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaymentsStanding {
    pub card_fields: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EdgeStanding {
    pub target: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProspectingStanding {
    pub vendor: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomsStanding {
    pub sip_domain: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayStanding {
    pub install_id: String,
    pub level: String,
    pub hipaa: bool,
    pub suspended: Option<String>,
    pub balance_micros: f64,
    pub currency: String,
    pub daily_send_limit: Option<f64>,
    pub hook_base: Option<String>,
    pub seams: Vec<String>,
    pub hipaa_seams: Vec<String>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub email: Option<Option<EmailStanding>>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub payments: Option<Option<PaymentsStanding>>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub edge: Option<Option<EdgeStanding>>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub prospecting: Option<Option<ProspectingStanding>>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub rooms: Option<Option<RoomsStanding>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayRateRoute {
    pub service: String,
    pub destination_prefixes: Vec<String>,
    pub origination_prefixes: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RelayRateKind {
    Usage,
    Fees,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RelayRate {
    pub item: String,
    pub amount: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub per: Option<f64>,
    pub kind: RelayRateKind,
    pub unit: String,
    pub currency: String,
    pub label: String,
    pub scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<RelayRateRoute>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayRates {
    pub provider: String,
    pub read_at: String,
    pub rates: Vec<RelayRate>,
    pub complete: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RelayRateList {
    pub providers: Vec<RelayRates>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookBase {
    pub base: String,
}

#[async_trait]
pub trait RelayInstallPort: Send + Sync {
    async fn hooks(&self, input: &HookBase) -> Result<HookBase, RelayError>;
    async fn status(&self) -> Result<RelayStanding, RelayError>;
    async fn rates(&self) -> Result<RelayRateList, RelayError>;
}

pub static INSTALL_SEAM: LazyLock<Seam> = LazyLock::new(|| define_seam("relay.install", &["hooks", "status", "rates"], SeamRules::default()));

struct SeamInstall {
    calls: SeamCalls,
}

#[async_trait]
impl RelayInstallPort for SeamInstall {
    async fn hooks(&self, input: &HookBase) -> Result<HookBase, RelayError> {
        self.calls.call_as("hooks", vec![json!({ "base": input.base })]).await
    }

    async fn status(&self) -> Result<RelayStanding, RelayError> {
        self.calls.call_as("status", Vec::<Value>::new()).await
    }

    async fn rates(&self) -> Result<RelayRateList, RelayError> {
        self.calls.call_as("rates", Vec::new()).await
    }
}

pub fn relay_install(connector: &Arc<dyn RelayConnector>) -> Arc<dyn RelayInstallPort> {
    Arc::new(SeamInstall { calls: relay_seam(connector, &INSTALL_SEAM, SeamOptions::default()) })
}
