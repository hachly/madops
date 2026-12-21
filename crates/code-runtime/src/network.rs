// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::error::Error;
use madops_base::seams::code_runtime::{
    Network, NetworkRequest, NetworkResponse, ReachError, ReachFailure, send_pinned_https,
};

pub struct NoNetwork;

#[async_trait]
impl Network for NoNetwork {
    async fn lookup(&self, _: &str) -> Result<Vec<String>, ReachError> {
        Err(ReachError::refused(
            "Refused: this code reaches no network.",
        ))
    }

    async fn send(&self, _: &str, _: NetworkRequest) -> Result<NetworkResponse, ReachError> {
        Err(ReachError::refused(
            "Refused: this code reaches no network.",
        ))
    }
}

pub struct Internet;

#[async_trait]
impl Network for Internet {
    async fn lookup(&self, host: &str) -> Result<Vec<String>, ReachError> {
        let addresses = tokio::net::lookup_host((host, 443)).await.map_err(|e| {
            let code = if e.kind() == std::io::ErrorKind::WouldBlock {
                "EAI_AGAIN"
            } else {
                "ENOTFOUND"
            };
            Error::other(format!("getaddrinfo {code} {host}"))
        })?;
        Ok(addresses.map(|a| a.ip().to_string()).collect())
    }

    async fn send(
        &self,
        address: &str,
        request: NetworkRequest,
    ) -> Result<NetworkResponse, ReachError> {
        self.send_detailed(address, request)
            .await
            .map_err(Into::into)
    }

    async fn send_detailed(
        &self,
        address: &str,
        request: NetworkRequest,
    ) -> Result<NetworkResponse, ReachFailure> {
        send_pinned_https(address, request).await
    }
}
