// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use madops_base_core::seams::Seams;
use serde_json::{Value, json};
use tokio::sync::watch;

#[derive(Clone)]
pub struct Outside {
    done: watch::Receiver<bool>,
}

impl Outside {
    pub fn settled(&self) -> bool {
        *self.done.borrow()
    }

    pub async fn ready(&self) {
        let mut done = self.done.clone();
        let _ = done.wait_for(|d| *d).await;
    }

    pub fn of(seams: &Seams) -> Option<Arc<Outside>> {
        seams.find::<Outside>()
    }
}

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

pub use madops_base_identity::outside::through_nat;

static GLOBAL: OnceLock<Outside> = OnceLock::new();

pub fn gate_global(outside: &Outside) {
    let _ = GLOBAL.set(outside.clone());
    let gate = outside.clone();
    madops_base_core::outside::set_gate(Arc::new(move |host: &str| {
        if gate.settled() || !through_nat(host) {
            return None;
        }
        let gate = gate.clone();
        Some(Box::pin(async move { gate.ready().await }))
    }));
}

pub async fn wait_for(outside: &Outside, stopped: Option<watch::Receiver<bool>>) -> Result<(), String> {
    let Some(mut stopped) = stopped else {
        outside.ready().await;
        return Ok(());
    };
    if *stopped.borrow() {
        return Err("This operation was aborted".into());
    }
    tokio::select! {
        () = outside.ready() => Ok(()),
        _ = stopped.wait_for(|s| *s) => Err("This operation was aborted".into()),
    }
}

pub async fn gated(outside: &Outside, host: &str, stopped: Option<watch::Receiver<bool>>) -> Result<(), String> {
    if !outside.settled() && through_nat(host) {
        return wait_for(outside, stopped).await;
    }
    Ok(())
}

pub async fn before_outside(url: &str, stopped: Option<watch::Receiver<bool>>) -> Result<(), String> {
    let Some(outside) = GLOBAL.get() else { return Ok(()) };
    if outside.settled() {
        return Ok(());
    }
    match reqwest::Url::parse(url) {
        Ok(parsed) if through_nat(parsed.host_str().unwrap_or("")) => wait_for(outside, stopped).await,
        _ => Ok(()),
    }
}

pub fn gated_address(outside: Option<Arc<Outside>>) -> Option<madops_base_identity::outside::BeforeSend> {
    let outside = outside?;
    Some(Arc::new(move |address: String| {
        let outside = outside.clone();
        Box::pin(async move {
            let _ = gated(&outside, &address, None).await;
        })
    }))
}

pub fn check_outside(host: Option<String>, log: Arc<dyn Fn(&str, Value) + Send + Sync>) -> Outside {
    let host = host.unwrap_or_else(|| "www.cloudflare.com".into());
    let (tell, done) = watch::channel(false);
    tokio::spawn(async move {
        let started = Instant::now();
        let give_up = Duration::from_millis(90_000);
        let mut tries = 1;
        let mut reached = false;
        while started.elapsed() < give_up {
            if opens(&host, 443).await {
                log("outside reachable", json!({ "ms": started.elapsed().as_millis() as u64, "tries": tries }));
                reached = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(1_000)).await;
            tries += 1;
        }
        if !reached {
            log("outside not reachable, starting anyway", json!({ "ms": started.elapsed().as_millis() as u64 }));
        }
        let _ = tell.send(true);
    });
    Outside { done }
}

pub fn after_connect(builder: reqwest::ClientBuilder, allow: impl Fn() -> bool + Clone + Send + Sync + 'static) -> reqwest::ClientBuilder {
    builder.connector_layer(tower::util::MapResultLayer::new(move |result: Result<_, tower::BoxError>| {
        result.and_then(|connection| if allow() { Ok(connection) } else { Err("not written".into()) })
    }))
}
