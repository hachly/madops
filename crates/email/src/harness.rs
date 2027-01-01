// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use async_trait::async_trait;
use madops_base::error::Error;
use madops_base::harness::HarnessBridge;
use madops_base::seams::networks::bridge::call;
use serde_json::{Value, json};
use tokio::sync::{Mutex, OnceCell};

use base64::{Engine, engine::general_purpose::STANDARD};
use madops_base::Platform;
use madops_base::seams::declared::platform::{RelayProvider, starts_relayed};
use madops_base::seams::declared::email::{AwsAnswer, AwsCall, AwsOutcome, AwsTransport, put_aws_transport};
use madops_base::seams::engine::{SendDeclared, SendProvider, bridged_send_provider};

use crate::providers::{RawStore, SendingProvider, ValidationProvider};

pub(crate) use crate::harness_mail::Mailboxes;

#[derive(Clone)]
pub struct Bridged {
    pub bridge: Arc<dyn HarnessBridge>,
}

impl Bridged {
    pub async fn ask(&self, path: &str, args: Vec<Value>) -> Result<Value, Error> {
        call(self.bridge.as_ref(), &format!("fakes/email/{path}"), args).await.map_err(|thrown| Error::other(thrown.message))
    }
}

pub struct BridgedValidation(pub Bridged);

#[async_trait]
impl ValidationProvider for BridgedValidation {
    async fn check(&self, addresses: &[String]) -> Result<Vec<Value>, Error> {
        let answer = self.0.ask("validation/check", vec![json!(addresses)]).await?;
        Ok(answer.as_array().cloned().unwrap_or_default())
    }
}

pub struct BridgedRawStore(pub Bridged);

#[async_trait]
impl RawStore for BridgedRawStore {
    async fn put(&self, key: &str, body: &str, content_type: Option<&str>) -> Result<(), Error> {
        let mut object = json!({ "key": key, "body": body });
        if let Some(content_type) = content_type {
            object["contentType"] = json!(content_type);
        }
        self.0.ask("rawStore/put", vec![object]).await.map(|_| ())
    }
}

pub struct BridgedSending {
    bridged: Bridged,
    shape: OnceCell<Value>,
}

impl BridgedSending {
    pub fn new(bridged: Bridged) -> Self {
        Self { bridged, shape: OnceCell::new() }
    }

    async fn shape(&self) -> Result<&Value, Error> {
        self.shape.get_or_try_init(|| self.bridged.ask("sending/describe", vec![])).await
    }
}

#[async_trait]
impl SendingProvider for BridgedSending {
    async fn name(&self) -> Result<String, Error> {
        Ok(self.shape().await?.get("name").and_then(Value::as_str).unwrap_or_default().to_owned())
    }

    async fn signing_secret(&self, reference: &str) -> Result<String, Error> {
        let answer = self.bridged.ask("sending/signingSecret", vec![json!(reference)]).await?;
        Ok(answer.as_str().unwrap_or_default().to_owned())
    }

    async fn from(&self) -> Result<Option<String>, Error> {
        Ok(self.shape().await?.get("from").and_then(Value::as_str).map(str::to_owned))
    }

    async fn has_domain(&self) -> Result<bool, Error> {
        Ok(self.shape().await?.get("domain").and_then(Value::as_bool) == Some(true))
    }

    async fn domain(&self, domain: &str, account_id: &str, sub_account_id: Option<&str>) -> Result<Value, Error> {
        self.bridged.ask("sending/domain", vec![json!(domain), json!({ "accountId": account_id, "subAccountId": sub_account_id })]).await
    }
}

struct BridgedAws(Bridged);

#[async_trait]
impl AwsTransport for BridgedAws {
    async fn send(&self, call: AwsCall) -> AwsOutcome {
        let input = json!({ "host": call.host, "method": call.method, "path": call.path, "headers": call.headers,
            "body": STANDARD.encode(call.body), "timeoutMs": call.timeout_ms, "mayWrite": call.may_write.map(|write| write()) });
        let Ok(value) = self.0.ask("aws/send", vec![input]).await else { return AwsOutcome::Uncertain };
        match value["kind"].as_str() {
            Some("not_written") => AwsOutcome::NotWritten,
            Some("answered") => {
                let answer = &value["answer"];
                let body = answer["body"].as_str().unwrap_or_default().to_owned();
                let bytes = answer["bodyBase64"].as_str().and_then(|b| STANDARD.decode(b).ok()).unwrap_or_else(|| body.as_bytes().to_vec());
                AwsOutcome::Answered(AwsAnswer {
                    status: answer["status"].as_u64().unwrap_or_default() as u16,
                    headers: serde_json::from_value(answer["headers"].clone()).unwrap_or_default(),
                    body,
                    bytes,
                })
            }
            _ => AwsOutcome::Uncertain,
        }
    }
}

pub async fn add_send_providers(platform: &Platform, bridged: &Bridged) -> Result<(), Error> {
    let sender = |channel: &str| {
        let declared = platform
            .seams
            .all::<madops_base::harness::Sender>()
            .into_iter()
            .find(|s| s.channel == channel)
            .map(|s| SendDeclared { timeout_ms: s.timeout_ms, retry_without_receipt: s.retry_without_receipt })
            .unwrap_or_default();
        bridged_send_provider(bridged.bridge.clone(), channel, declared)
    };
    crate::email().set_link_key(serde_json::from_value(bridged.ask("linkKey", vec![]).await?)?);
    let config = bridged.ask("aws/config", vec![]).await?;
    let email: Arc<dyn SendProvider> = if let Some(smtp) = crate::smtp::Smtp::from_env(platform)? {
        let smtp = Arc::new(smtp);
        platform.seams.put(smtp.clone());
        crate::email().set_sending(Some(Arc::new(crate::live::LiveSending::new(platform.clone()))));
        smtp
    } else if starts_relayed(&platform.seams, RelayProvider::Email).await? {
        crate::email().set_sending(Some(Arc::new(crate::live::LiveSending::new(platform.clone()))));
        Arc::new(crate::live::LiveEmailSend::new(platform.clone()))
    } else if config.is_null() {
        crate::email().set_sending(Some(Arc::new(BridgedSending::new(bridged.clone()))));
        sender("email")
    } else {
        let transport = Arc::new(BridgedAws(bridged.clone()));
        put_aws_transport(&platform.seams, transport.clone());
        let ses = Arc::new(crate::ses::Ses::new(
            platform.clone(),
            serde_json::from_value(config["settings"].clone())?,
            crate::providers::default_zones(),
            config["hookBase"].as_str().unwrap_or_default().to_owned(),
            transport,
        )?);
        platform.seams.put(ses.clone());
        crate::email().set_sending(Some(Arc::new(crate::live::LiveSending::new(platform.clone()))));
        ses
    };
    madops_base::seams::mail_sync::bridged::install(&platform.seams).await?;
    let mailbox = crate::harness_mail::install(platform, bridged, sender("mailbox")).await?;
    crate::register_senders(&platform.seams, mailbox, email);
    start_sync();
    Ok(())
}

const SYNC_EVERY: Duration = Duration::from_millis(1_000);
static SYNCING: LazyLock<Arc<Mutex<()>>> = LazyLock::new(|| Arc::new(Mutex::new(())));

fn start_sync() {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
    runtime.spawn(async {
        let mut every = tokio::time::interval(SYNC_EVERY);
        every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        every.tick().await;
        loop {
            every.tick().await;
            let Ok(held) = SYNCING.clone().try_lock_owned() else { continue };
            tokio::spawn(async move {
                let _held = held;
                if let Some(service) = crate::email().mailboxes() {
                    if let Some(Err(error)) = service.reconcile().await {
                        madops_base::front::harness::unexpected(&error.to_string(), "email mailbox sync");
                    }
                }
            });
        }
    });
}

pub async fn restart_sync(platform: &Platform, bridged: &Bridged) -> Result<(), Error> {
    let _held = SYNCING.clone().lock_owned().await;
    madops_base::seams::mail_sync::mail_sync(&platform.seams)?.stop().await?;
    bridged.ask("restart", vec![]).await?;
    Ok(())
}
