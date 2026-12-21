// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::net::IpAddr;
use std::sync::Arc;

use madops_base::error::Error;
use madops_base::front::start::whatwg_url;
use madops_base::json::iso_ms;
use madops_base::seams::code_runtime::{Network, NetworkRequest};
use madops_base::shared::js::to_lower;
use madops_base::shared::network::is_public_address;
use serde_json::{Value, json};

use crate::ports::{BrowserProxy, ProxyAnswer, ProxyRequest, body_bytes};

fn bare(host: &str) -> String {
    let inner = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host);
    to_lower(inner)
}

fn carries_login(href: &str) -> bool {
    let authority = href.split_once("://").map_or("", |(_, rest)| rest);
    authority.split(['/', '?', '#']).next().unwrap_or_default().contains('@')
}

pub type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;
pub type Log = Arc<dyn Fn(Value) + Send + Sync>;
pub type IsOpen = Arc<dyn Fn() -> bool + Send + Sync>;

pub fn logging_proxy(network: Arc<dyn Network>, now: Clock, log: Log, is_open: IsOpen) -> BrowserProxy {
    Arc::new(move |request: ProxyRequest| {
        let (network, now, log, is_open) = (network.clone(), now.clone(), log.clone(), is_open.clone());
        Box::pin(async move {
            let at = iso_ms(now());
            let block = |reason: &str| -> Result<Option<ProxyAnswer>, Error> {
                log(json!({ "url": request.url, "at": at, "blocked": true, "reason": reason }));
                Ok(None)
            };
            if !is_open() {
                return block("The task has ended.");
            }
            let Some(url) = whatwg_url(&request.url) else { return block("Not a web address.") };
            if url.protocol != "https:" && url.protocol != "http:" {
                return block("Only web pages (http and https) can be opened.");
            }
            if carries_login(&url.href) {
                return block("Addresses carrying a user name or password are not opened.");
            }
            let host = bare(&url.hostname);
            let addresses = if host.parse::<IpAddr>().is_ok() {
                vec![host.clone()]
            } else {
                match network.lookup(&host).await {
                    Ok(found) => found,
                    Err(_) => return block("The address could not be found."),
                }
            };
            if addresses.is_empty() {
                return block("The address could not be found.");
            }
            if !addresses.iter().all(|address| is_public_address(address, &[])) {
                return block("A private network address, which tasks never reach.");
            }
            let address = addresses[0].clone();
            let sent = network.send(&address, NetworkRequest { url: request.url.clone(), method: request.method.clone(), headers: request.headers.clone(), body: request.body.clone() }).await;
            let Ok(response) = sent else { return block("The site did not answer.") };
            log(json!({ "url": request.url, "at": at, "blocked": false, "reason": null }));
            let (status, status_text, headers) = (response.status, response.status_text.clone(), response.headers.clone());
            let body = body_bytes(response).await.map_err(|error| Error::other(error.to_string()))?;
            Ok(Some(ProxyAnswer { status, status_text, headers, body }))
        })
    })
}
