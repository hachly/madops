// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;

use crate::log::{Severity, log};

async fn opens(host: &str, port: u16) -> bool {
    tokio::time::timeout(Duration::from_secs(2), tls_opens(host, port)).await.unwrap_or(false)
}

async fn tls_opens(host: &str, port: u16) -> bool {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let Ok(config) = rustls::ClientConfig::builder_with_provider(provider).with_safe_default_protocol_versions() else { return false };
    let config = config.with_root_certificates(roots).with_no_client_auth();
    let name = match host.parse::<std::net::IpAddr>() {
        Ok(ip) => rustls::pki_types::ServerName::IpAddress(ip.into()),
        Err(_) => match rustls::pki_types::ServerName::try_from(host.to_owned()) {
            Ok(name) => name,
            Err(_) => return false,
        },
    };
    let Ok(stream) = tokio::net::TcpStream::connect((host, port)).await else { return false };
    tokio_rustls::TlsConnector::from(Arc::new(config)).connect(name, stream).await.is_ok()
}

pub async fn check_outside(host: &str) {
    let started = Instant::now();
    let mut tries = 1;
    while started.elapsed() < Duration::from_secs(90) {
        if opens(host, 443).await {
            log(Severity::Info, "outside reachable", json!({ "ms": started.elapsed().as_millis() as u64, "tries": tries }));
            return;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        tries += 1;
    }
    log(Severity::Info, "outside not reachable, starting anyway", json!({ "ms": started.elapsed().as_millis() as u64 }));
}

pub fn after_connect(builder: reqwest::ClientBuilder, allow: impl Fn() -> bool + Clone + Send + Sync + 'static) -> reqwest::ClientBuilder {
    builder.connector_layer(tower::util::MapResultLayer::new(move |result: Result<_, tower::BoxError>| {
        result.and_then(|connection| if allow() { Ok(connection) } else { Err("not written".into()) })
    }))
}
