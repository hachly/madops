// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::future::Future;
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::connector::{RelayConnector, SeamCalls, SeamOptions, relay_seam};
use super::protocol::{RelayError, Seam, SeamRules, define_seam};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SignedInAccount {
    #[serde(rename = "ref")]
    pub reference: String,
    pub name: String,
    #[serde(flatten)]
    pub more: Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedInSubject {
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignInDirection {
    pub version: i64,
    pub given_at: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SignedIn {
    pub handle: String,
    pub network: String,
    pub subject: SignedInSubject,
    pub accounts: Vec<SignedInAccount>,
    pub rights: Vec<String>,
    pub direction: SignInDirection,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SignInState {
    Live,
    Ended,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignInStatus {
    pub state: SignInState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
    pub network: String,
    pub accounts: Vec<SignedInAccount>,
    pub rights: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignInNetwork {
    pub name: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignInStart {
    pub network: String,
    pub sub_account_id: String,
    pub return_to: String,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignInStarted {
    pub url: String,
    pub expires_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignInFinish {
    pub code: String,
    pub state: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignInHandle {
    pub handle: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignInEnded {
    pub ended: bool,
}

#[async_trait]
pub trait RelaySignInPort: Send + Sync {
    async fn networks(&self) -> Result<Vec<SignInNetwork>, RelayError>;
    async fn start(&self, input: &SignInStart) -> Result<SignInStarted, RelayError>;
    async fn finish(&self, input: &SignInFinish) -> Result<SignedIn, RelayError>;
    async fn status(&self, input: &SignInHandle) -> Result<SignInStatus, RelayError>;
    async fn disconnect(&self, input: &SignInHandle) -> Result<SignInEnded, RelayError>;
}

pub fn via_relay(handle: &str) -> String {
    format!("relay:{handle}")
}

pub fn handle_of(kept: Option<&str>) -> Option<String> {
    kept.and_then(|k| k.strip_prefix("relay:")).map(str::to_owned)
}

pub const SPENT_STATE: &str = "spent-by-the-install";

pub async fn spend_code<F, Fut, T, E>(finish: F, code: &str)
where
    F: FnOnce(String, String) -> Fut,
    Fut: Future<Output = Result<T, E>>,
{
    let _ = finish(code.to_owned(), SPENT_STATE.to_owned()).await;
}

pub static SIGN_IN_SEAM: LazyLock<Seam> = LazyLock::new(|| define_seam("relay.sign-in", &["networks", "start", "finish", "status", "disconnect"], SeamRules::default()));

fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

struct SeamSignIn {
    calls: SeamCalls,
}

fn args_of<T: Serialize>(input: &T) -> Vec<Value> {
    vec![serde_json::to_value(input).unwrap_or(Value::Null)]
}

#[async_trait]
impl RelaySignInPort for SeamSignIn {
    async fn networks(&self) -> Result<Vec<SignInNetwork>, RelayError> {
        self.calls.call_as("networks", Vec::new()).await
    }

    async fn start(&self, input: &SignInStart) -> Result<SignInStarted, RelayError> {
        self.calls.call_as("start", args_of(input)).await
    }

    async fn finish(&self, input: &SignInFinish) -> Result<SignedIn, RelayError> {
        self.calls.call_as("finish", args_of(input)).await
    }

    async fn status(&self, input: &SignInHandle) -> Result<SignInStatus, RelayError> {
        self.calls.call_as("status", args_of(input)).await
    }

    async fn disconnect(&self, input: &SignInHandle) -> Result<SignInEnded, RelayError> {
        self.calls.call_as("disconnect", args_of(input)).await
    }
}

pub fn relay_sign_in_options() -> SeamOptions {
    let name = SIGN_IN_SEAM.name.clone();
    SeamOptions {
        key: Some(Arc::new(move |method: &str, args: &[Value]| {
            let asked = args.first().cloned().unwrap_or_else(|| json!({}));
            let spent = asked.get("state").and_then(Value::as_str) == Some(SPENT_STATE);
            if method != "finish" || spent {
                return None;
            }
            asked.get("code").and_then(Value::as_str).map(|code| format!("{name}:finish:{}", sha256_hex(code)))
        })),
        sub_account: Some(Arc::new(|method: &str, args: &[Value]| {
            if method != "start" {
                return None;
            }
            args.first().and_then(|a| a.get("subAccountId")).and_then(Value::as_str).map(str::to_owned)
        })),
    }
}

pub fn relay_sign_in(connector: &Arc<dyn RelayConnector>) -> Arc<dyn RelaySignInPort> {
    Arc::new(SeamSignIn { calls: relay_seam(connector, &SIGN_IN_SEAM, relay_sign_in_options()) })
}

#[async_trait]
impl<T: RelaySignInPort + ?Sized> crate::networks::RelaySignInAsks for T {
    type Failure = RelayError;

    async fn start(&self, input: crate::networks::RelaySignInStart) -> Result<crate::networks::RelaySignInStarted, RelayError> {
        let started = RelaySignInPort::start(self, &SignInStart { network: input.network, sub_account_id: input.sub_account_id, return_to: input.return_to, state: input.state, user: None }).await?;
        Ok(crate::networks::RelaySignInStarted { url: started.url, expires_at: started.expires_at })
    }
}
