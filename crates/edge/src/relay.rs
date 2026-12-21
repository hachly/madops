// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use madops_base::seams::Seams;
use madops_base::seams::declared::platform::relay_link;
use madops_base::seams::edge::{EdgeError, EdgeFailure, EdgeHostname, EdgeProof, EdgeProvider, NO_EDGE};
use madops_base::seams::relay::{RelayError, Seam, SeamCalls, SeamOptions, SeamRules, define_seam, relay_connector_of, relay_seam};
use serde_json::json;

static EDGE_SEAM: LazyLock<Seam> = LazyLock::new(|| define_seam("edge.hostnames", &["bind", "unbind", "suspend"], SeamRules::default()));

fn said(action: &str, error: RelayError) -> EdgeError {
    match error {
        RelayError::Refusal { reason, .. } => EdgeFailure(format!("The relay did not {action} it: {reason}")).into(),
        RelayError::Uncertain { .. } => EdgeFailure("The relay did not answer, so whether it is bound is not known yet: verify again in a moment.".into()).into(),
        other => EdgeError::Other(other.into()),
    }
}

struct Standing {
    install_id: String,
    target: String,
}

pub struct RelayEdge {
    seams: Seams,
    fallback: Arc<dyn EdgeProvider>,
    #[cfg(feature = "harness")]
    bridged: Option<SeamCalls>,
}

impl RelayEdge {
    pub fn new(seams: &Seams) -> Self {
        Self {
            seams: seams.clone(),
            fallback: Arc::new(NO_EDGE),
            #[cfg(feature = "harness")]
            bridged: None,
        }
    }

    #[cfg(feature = "harness")]
    pub fn harness(platform: &madops_base::Platform, bridge: Arc<dyn madops_base::harness::HarnessBridge>) -> Self {
        use madops_base::seams::declared::platform::relay_connection_of;
        use madops_base::seams::edge::bridged::BridgedEdge;
        use madops_base::seams::relay::{LiveOptions, bridged_fetch, live_connector};

        let connector = live_connector(LiveOptions {
            connection: relay_connection_of(&platform.seams),
            fetch: bridged_fetch(bridge.clone()),
            now: Some(platform.clock.clone()),
            on_cost: None,
        });
        Self {
            seams: platform.seams.clone(),
            fallback: Arc::new(BridgedEdge::new(bridge, None)),
            bridged: Some(relay_seam(&connector, &EDGE_SEAM, SeamOptions::default())),
        }
    }

    fn standing(&self) -> Option<Standing> {
        let now = relay_link(&self.seams)?.standing_now()?;
        if !now.seams.contains(&EDGE_SEAM.name) {
            return None;
        }
        Some(Standing { install_id: now.install_id, target: now.edge.flatten()?.target })
    }

    fn calls(&self) -> Result<Option<SeamCalls>, EdgeError> {
        if self.standing().is_none() {
            return Ok(None);
        }
        #[cfg(feature = "harness")]
        if let Some(calls) = &self.bridged {
            return Ok(Some(calls.clone()));
        }
        Ok(Some(relay_seam(&relay_connector_of(&self.seams)?, &EDGE_SEAM, SeamOptions::default())))
    }
}

#[async_trait]
impl EdgeProvider for RelayEdge {
    async fn bind(&self, host: &str) -> Result<EdgeHostname, EdgeError> {
        let Some(calls) = self.calls()? else { return self.fallback.bind(host).await };
        calls.call_as("bind", vec![json!(host)]).await.map_err(|error| said("bind", error))
    }

    async fn unbind(&self, host: &str) -> Result<(), EdgeError> {
        let Some(calls) = self.calls()? else { return self.fallback.unbind(host).await };
        calls.call("unbind", vec![json!(host)]).await.map(|_| ()).map_err(|error| said("unbind", error))
    }

    async fn suspend(&self, host: &str, suspended: bool) -> Result<(), EdgeError> {
        let Some(calls) = self.calls()? else { return self.fallback.suspend(host, suspended).await };
        let action = if suspended { "suspend" } else { "resume" };
        calls.call("suspend", vec![json!(host), json!(suspended)]).await.map(|_| ()).map_err(|error| said(action, error))
    }

    fn target(&self) -> Option<Option<String>> {
        self.standing().map(|now| Some(now.target))
    }

    fn proof(&self, host: &str) -> Option<Option<EdgeProof>> {
        let now = self.standing()?;
        Some(Some(EdgeProof { type_: "TXT".into(), host: format!("_mados-relay.{host}"), value: format!("install={}", now.install_id) }))
    }
}
