// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::Arc;

use madops_base::Platform;
use madops_base::error::Error;
use madops_base::harness::HarnessBridge;
use madops_base::seams::declared::conversations::ChannelProvider;
use madops_base::seams::declared::conversations::bridged::{BridgedChannel, bridged_channel};
use madops_base::seams::networks::bridge::call;
use serde_json::{Value, json};
use tokio::sync::OnceCell;

use crate::volume::TextRamp;

pub const SETUP_PATH: &str = "conversations/harness";
pub const SENDER_PATH: &str = "conversations/defaultSender";
pub const SECRET_PATH: &str = "conversations/numberSecret";
pub const URLS_PATH: &str = "conversations/numberUrls";

struct Setup {
    channels: BTreeMap<String, Arc<dyn ChannelProvider>>,
    methods: BTreeMap<String, Vec<String>>,
    text_ramp: TextRamp,
}

pub struct HarnessParts {
    bridge: Arc<dyn HarnessBridge>,
    setup: OnceCell<Setup>,
}

async fn ask(bridge: &dyn HarnessBridge, path: &str, args: Vec<Value>) -> Result<Value, Error> {
    call(bridge, path, args)
        .await
        .map_err(|thrown| Error::other(thrown.message))
}

impl HarnessParts {
    pub fn new(bridge: Arc<dyn HarnessBridge>) -> Self {
        Self {
            bridge,
            setup: OnceCell::new(),
        }
    }

    pub fn bridge(&self) -> Arc<dyn HarnessBridge> {
        self.bridge.clone()
    }

    async fn setup(&self) -> Result<&Setup, Error> {
        self.setup
            .get_or_try_init(|| async {
                let answer = ask(self.bridge.as_ref(), SETUP_PATH, Vec::new()).await?;
                let mut channels = BTreeMap::new();
                let mut kept_methods = BTreeMap::new();
                if let Some(Value::Object(all)) = answer.get("channels") {
                    for (channel, shape) in all {
                        let methods: Vec<&str> = shape
                            .get("methods")
                            .and_then(Value::as_array)
                            .map_or_else(Vec::new, |m| {
                                m.iter().filter_map(Value::as_str).collect()
                            });
                        let sign_in = shape.get("signInRequired").and_then(Value::as_bool);
                        channels.insert(
                            channel.clone(),
                            bridged_channel(BridgedChannel::new(
                                self.bridge.clone(),
                                channel,
                                &methods,
                                sign_in,
                            )),
                        );
                        kept_methods.insert(
                            channel.clone(),
                            methods.iter().map(|m| (*m).to_owned()).collect(),
                        );
                    }
                }
                let ramp = answer.get("textRamp").cloned().unwrap_or(Value::Null);
                let text_ramp = TextRamp {
                    new_for_days: ramp
                        .get("newForDays")
                        .and_then(Value::as_f64)
                        .map_or(30, |n| n as i64),
                    per_day: ramp.get("perDay").and_then(Value::as_array).map_or_else(
                        Vec::new,
                        |d| {
                            d.iter()
                                .filter_map(Value::as_f64)
                                .map(|n| n as i64)
                                .collect()
                        },
                    ),
                };
                Ok::<_, Error>(Setup {
                    channels,
                    methods: kept_methods,
                    text_ramp,
                })
            })
            .await
    }

    pub async fn providers(&self) -> Result<BTreeMap<String, Arc<dyn ChannelProvider>>, Error> {
        Ok(self.setup().await?.channels.clone())
    }

    pub async fn has(&self, channel: &str, method: &str) -> Result<bool, Error> {
        Ok(self
            .setup()
            .await?
            .methods
            .get(channel)
            .is_some_and(|methods| methods.iter().any(|m| m == method)))
    }

    pub async fn text_ramp(&self) -> Result<TextRamp, Error> {
        Ok(self.setup().await?.text_ramp.clone())
    }

    pub async fn default_sender(
        &self,
        sub_account_id: &str,
        account_id: &str,
    ) -> Result<Option<String>, Error> {
        let answer = ask(
            self.bridge.as_ref(),
            SENDER_PATH,
            vec![json!({ "subAccountId": sub_account_id, "accountId": account_id })],
        )
        .await?;
        Ok(answer.as_str().map(str::to_owned))
    }

    pub async fn number_secret(&self, number: &str) -> Result<Option<String>, Error> {
        let answer = ask(self.bridge.as_ref(), SECRET_PATH, vec![json!(number)]).await?;
        Ok(answer.as_str().map(str::to_owned))
    }

    pub async fn number_urls(
        &self,
        _platform: &Platform,
        path: &str,
    ) -> Result<Vec<String>, Error> {
        let answer = ask(self.bridge.as_ref(), URLS_PATH, vec![json!(path)]).await?;
        Ok(answer.as_array().map_or_else(Vec::new, |urls| {
            urls.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        }))
    }
}
