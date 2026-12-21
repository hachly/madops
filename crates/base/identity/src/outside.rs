// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::future::Future;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use async_trait::async_trait;
use madops_base_core::error::Error;
use madops_base_core::urls;
use madops_base_shared::network::is_public_address;
use regex::Regex;
use serde_json::Value;

use crate::zitadel::{OutsideAnswer, OutsideRead};

pub type BeforeSend = Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

static BRACKETED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\[([^\]]*)\](?::\d*)?$").expect("bracketed host"));
static ZONE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-zA-Z.:-]+$").expect("zone id"));

fn js_trim(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

pub fn ip_family(text: &str) -> u8 {
    if text.parse::<std::net::Ipv4Addr>().is_ok() {
        return 4;
    }
    let (address, zone) = match text.split_once('%') {
        Some((address, zone)) => (address, Some(zone)),
        None => (text, None),
    };
    if zone.is_some_and(|z| !ZONE.is_match(z)) {
        return 0;
    }
    if address.parse::<Ipv6Addr>().is_ok() { 6 } else { 0 }
}

fn host_of(host: &str) -> String {
    let written = js_trim(host).to_lowercase();
    if let Some(found) = BRACKETED.captures(&written) {
        return found.get(1).map_or_else(String::new, |m| m.as_str().to_owned());
    }
    if ip_family(&written) == 6 {
        return written;
    }
    match (written.find(':'), written.rfind(':')) {
        (Some(first), Some(last)) if first == last && written[first + 1..].bytes().all(|b| b.is_ascii_digit()) => written[..first].to_owned(),
        _ => written,
    }
}

fn through_outside_nat(address: &str) -> bool {
    let bare = address.split_once('%').map_or(address, |(bare, _)| bare);
    let Ok(parsed) = bare.parse::<Ipv6Addr>() else { return false };
    let s = parsed.segments();
    s[0] == 0x2002 || (s[0] == 0x64 && s[1] == 0xff9b && s[2..6].iter().all(|p| *p == 0))
}

pub fn through_nat(host: &str) -> bool {
    let named = host_of(host);
    let bare = named.strip_suffix('.').unwrap_or(&named);
    let family = ip_family(bare);
    if family != 0 {
        return is_public_address(bare, &[]) || (family == 6 && through_outside_nat(bare));
    }
    if bare.contains(':') {
        return true;
    }
    if !bare.contains('.') || bare == "localhost" || bare.ends_with(".localhost") || bare.ends_with(".internal") {
        return false;
    }
    !(bare.ends_with(".googleapis.com") || bare.ends_with(".run.app"))
}

const MAX_RESPONSE_BYTES: usize = 1024 * 1024;

pub struct InternetRead {
    before: Option<BeforeSend>,
}

impl InternetRead {
    pub fn new(before: Option<BeforeSend>) -> Self {
        Self { before }
    }

    async fn reach(&self, text: &str) -> Result<(u16, Vec<u8>), Error> {
        let Ok(url) = reqwest::Url::parse(text) else { return Err(Error::other(format!("Refused {text}: it is not a web address."))) };
        let host = url.host_str().unwrap_or("").to_owned();
        if url.scheme() != "https" {
            return Err(Error::other(format!("Refused {}: code steps reach the outside over https only.", url.origin().ascii_serialization())));
        }
        if !url.username().is_empty() || url.password().is_some_and(|p| !p.is_empty()) {
            return Err(Error::other(format!("Refused {host}: an address with a user name or password in it is not allowed.")));
        }
        let name = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(&host).to_owned();
        let addresses: Vec<String> = if ip_family(&name) != 0 {
            vec![name.clone()]
        } else {
            tokio::net::lookup_host((name.as_str(), 443)).await.map_err(|e| Error::other(format!("getaddrinfo ENOTFOUND {name}: {e}")))?.map(|a| a.ip().to_string()).collect()
        };
        let blocked = addresses.iter().any(|a| !is_public_address(a, &[]));
        let Some(address) = addresses.first().cloned() else { return Err(Error::other(format!("Refused {host}: the name does not resolve."))) };
        if blocked {
            return Err(Error::other(format!("Refused {host}: it points at a private, loopback or link-local address, which code steps never reach.")));
        }
        if let Some(before) = &self.before {
            before(address.clone()).await;
        }
        let ip: IpAddr = address.parse().map_err(|_| Error::other(format!("Refused {host}: the name does not resolve.")))?;
        let port = url.port_or_known_default().unwrap_or(443);
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .resolve(&name, SocketAddr::new(ip, port))
            .build()
            .map_err(|e| Error::other(e.to_string()))?;
        let mut response = client.get(url.clone()).header("accept", "application/json").send().await.map_err(|e| Error::other(format!("fetch failed: {e}")))?;
        let status = response.status().as_u16();
        if (300..400).contains(&status) {
            let location: Vec<String> = response.headers().get_all("location").iter().map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned()).collect();
            if !location.is_empty() {
                let location = location.join(", ");
                let target = urls::join(&url, &location).map(|to| to.origin().ascii_serialization()).unwrap_or(location);
                return Err(Error::other(format!("Refused the redirect from {host} to {target}: code steps do not follow redirects.")));
            }
        }
        let mut body = Vec::new();
        while let Some(part) = response.chunk().await.map_err(|e| Error::other(e.to_string()))? {
            if body.len() + part.len() > MAX_RESPONSE_BYTES {
                return Err(Error::other(format!("Refused the answer from {host}: it is over the 1 MB a code step may read.")));
            }
            body.extend_from_slice(&part);
        }
        Ok((status, body))
    }
}

#[async_trait]
impl OutsideRead for InternetRead {
    async fn read(&self, url: &str) -> Result<OutsideAnswer, Error> {
        let (status, body) = match tokio::time::timeout(Duration::from_millis(10_000), self.reach(url)).await {
            Ok(answer) => answer?,
            Err(_) => return Err(Error::other("The operation was aborted due to timeout")),
        };
        let json = serde_json::from_str::<Value>(&String::from_utf8_lossy(&body)).unwrap_or(Value::Null);
        Ok(OutsideAnswer { status, json })
    }
}
