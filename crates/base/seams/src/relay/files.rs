// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::connector::{RelayConnector, SeamCalls, SeamOptions, relay_seam};
use super::protocol::{RelayError, Seam, SeamRules, define_seam};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StagedFile {
    pub id: String,
    pub upload_url: String,
    pub url: String,
    pub expires_at: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EncryptionScheme {
    #[serde(rename = "age-v1")]
    AgeV1,
    #[serde(rename = "other")]
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupEncryption {
    pub scheme: EncryptionScheme,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_hint: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayBackup {
    pub id: String,
    pub name: String,
    pub bytes: f64,
    pub sha256: String,
    pub encryption: BackupEncryption,
    pub created_at: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StageFile {
    pub name: String,
    pub content_type: String,
    pub bytes: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unstage {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unstaged {
    pub unstaged: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BackupStart {
    pub name: String,
    pub bytes: f64,
    pub sha256: String,
    pub encryption: BackupEncryption,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupStarted {
    pub id: String,
    pub upload_url: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupId {
    pub id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupFetched {
    pub url: String,
    pub expires_at: String,
    pub bytes: f64,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupDeleted {
    pub deleted: bool,
}

#[async_trait]
pub trait RelayFilesPort: Send + Sync {
    async fn stage(&self, input: &StageFile) -> Result<StagedFile, RelayError>;
    async fn unstage(&self, input: &Unstage) -> Result<Unstaged, RelayError>;
    async fn backup_start(&self, input: &BackupStart) -> Result<BackupStarted, RelayError>;
    async fn backups(&self) -> Result<Vec<RelayBackup>, RelayError>;
    async fn backup_fetch(&self, input: &BackupId) -> Result<BackupFetched, RelayError>;
    async fn backup_delete(&self, input: &BackupId) -> Result<BackupDeleted, RelayError>;
}

pub static FILES_SEAM: LazyLock<Seam> = LazyLock::new(|| define_seam("relay.files", &["stage", "unstage", "backupStart", "backups", "backupFetch", "backupDelete"], SeamRules::default()));

struct SeamFiles {
    calls: SeamCalls,
}

fn one<T: Serialize>(input: &T) -> Vec<Value> {
    vec![serde_json::to_value(input).unwrap_or(Value::Null)]
}

#[async_trait]
impl RelayFilesPort for SeamFiles {
    async fn stage(&self, input: &StageFile) -> Result<StagedFile, RelayError> {
        self.calls.call_as("stage", one(input)).await
    }

    async fn unstage(&self, input: &Unstage) -> Result<Unstaged, RelayError> {
        self.calls.call_as("unstage", one(input)).await
    }

    async fn backup_start(&self, input: &BackupStart) -> Result<BackupStarted, RelayError> {
        self.calls.call_as("backupStart", one(input)).await
    }

    async fn backups(&self) -> Result<Vec<RelayBackup>, RelayError> {
        self.calls.call_as("backups", Vec::new()).await
    }

    async fn backup_fetch(&self, input: &BackupId) -> Result<BackupFetched, RelayError> {
        self.calls.call_as("backupFetch", one(input)).await
    }

    async fn backup_delete(&self, input: &BackupId) -> Result<BackupDeleted, RelayError> {
        self.calls.call_as("backupDelete", one(input)).await
    }
}

pub fn relay_files(connector: &Arc<dyn RelayConnector>) -> Arc<dyn RelayFilesPort> {
    Arc::new(SeamFiles { calls: relay_seam(connector, &FILES_SEAM, SeamOptions::default()) })
}
