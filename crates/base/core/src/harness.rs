// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::error::Error;
use crate::seams::Seams;

#[async_trait]
pub trait HarnessBridge: Send + Sync {
    async fn post(&self, path: &str, body: &Value) -> Result<Value, Error>;
}

pub fn bridge(seams: &Seams) -> Option<std::sync::Arc<dyn HarnessBridge>> {
    seams.find::<dyn HarnessBridge>()
}

pub async fn bridged<A: Serialize + Sync, R: DeserializeOwned>(bridge: &dyn HarnessBridge, path: &str, args: &A) -> Result<R, Error> {
    let body = serde_json::to_value(args).map_err(|e| Error::other(format!("{path}: arguments do not serialise: {e}")))?;
    let answer = bridge.post(path, &body).await?;
    serde_json::from_value(answer).map_err(|e| Error::other(format!("{path}: the harness answered in another shape: {e}")))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Sender {
    pub channel: String,
    pub timeout_ms: Option<i64>,
    pub retry_without_receipt: Option<bool>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RuntimeFault {
    #[default]
    None,
    SingleClient,
    LoseOutbox,
    LoseEntry,
    SessionTenant,
    ForgetOperations,
    ForgetEvents,
    OperationIdOnly,
    OperationWithoutPrincipal,
    KeepFailedWrites,
    UnlockRecords,
    AllowNestedReach,
    UnlockDomains,
    IgnoreUniqueValues,
    FirstAttempt,
    PauseRecordRead,
}

static FAULT: std::sync::OnceLock<RuntimeFault> = std::sync::OnceLock::new();

impl RuntimeFault {
    pub fn install(name: &str) -> Result<(), Error> {
        let fault = serde_json::from_value(Value::String(name.into()))?;
        FAULT.set(fault).map_err(|_| Error::other("A runtime fault is already installed."))
    }

    pub fn active() -> Self {
        FAULT.get().copied().unwrap_or_default()
    }

    pub(crate) fn query(self, sql: &str) -> Option<&str> {
        match self {
            Self::LoseEntry if sql.contains("INSERT INTO activity_log") => None,
            Self::LoseEntry | Self::LoseOutbox if sql.contains("outbox_append_events") => None,
            Self::UnlockDomains if sql.contains("'companies.domain:'") => None,
            Self::IgnoreUniqueValues if sql.contains("NOT (s.record_id = ANY ($6::uuid[]))") => None,
            Self::UnlockRecords if sql.contains("FROM records WHERE") => {
                Some(sql.trim_end().trim_end_matches(" FOR NO KEY UPDATE").trim_end_matches(" FOR UPDATE"))
            }
            Self::AllowNestedReach if sql.contains("tenancy.enter_sub_account(") => Some("SELECT $1::uuid IS NOT NULL AS ok"),
            _ => Some(sql),
        }
    }
}

tokio::task_local! {
    pub(crate) static TENANT: crate::tenant::TenantContext;
}

static PROBES: std::sync::OnceLock<std::sync::Arc<dyn HarnessBridge>> = std::sync::OnceLock::new();
static OBSERVE_SQL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn observe_sql(on: bool) {
    OBSERVE_SQL.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn sql_observer() -> Option<&'static dyn HarnessBridge> {
    OBSERVE_SQL.load(std::sync::atomic::Ordering::Relaxed).then(|| PROBES.get().map(AsRef::as_ref)).flatten()
}

pub fn install_probes(bridge: std::sync::Arc<dyn HarnessBridge>) {
    let _ = PROBES.set(bridge);
}

pub(crate) async fn probe(path: &str) -> Result<(), crate::db::DbError> {
    if let Some(bridge) = PROBES.get() {
        let tenant = TENANT.try_with(Clone::clone).ok();
        bridge.post(path, &serde_json::json!({ "tenant": tenant })).await.map_err(|e| crate::db::DbError::new(e.to_string()))?;
    }
    Ok(())
}
