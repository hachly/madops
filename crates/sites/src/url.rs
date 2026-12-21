// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::url::Url;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebUrl {
    pub href: String,
    pub protocol: String,
    pub host: String,
    pub hostname: String,
    pub port: String,
    pub pathname: String,
    pub search: String,
    pub hash: String,
    pub origin: String,
    pub params: Vec<(String, String)>,
}

impl WebUrl {
    pub fn param(&self, name: &str) -> Option<&str> {
        self.params.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
    }
}

fn parts(url: Url) -> WebUrl {
    let port = url.port().map(|p| p.to_string()).unwrap_or_default();
    let hostname = url.host_str().unwrap_or_default().to_owned();
    WebUrl {
        href: url.as_str().to_owned(),
        protocol: format!("{}:", url.scheme()),
        host: if port.is_empty() { hostname.clone() } else { format!("{hostname}:{port}") },
        hostname,
        port,
        pathname: url.path().to_owned(),
        search: url.query().filter(|q| !q.is_empty()).map(|q| format!("?{q}")).unwrap_or_default(),
        hash: url.fragment().filter(|f| !f.is_empty()).map(|f| format!("#{f}")).unwrap_or_default(),
        origin: url.origin().ascii_serialization(),
        params: url.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect(),
    }
}

pub fn parse(text: &str) -> Option<WebUrl> {
    Url::parse(text).ok().map(parts)
}

pub fn can_parse(text: &str) -> bool {
    parse(text).is_some()
}

pub fn form_encode(pairs: &[(String, String)]) -> String {
    let encode = |text: &str| {
        let mut out = String::new();
        for byte in text.bytes() {
            match byte {
                b' ' => out.push('+'),
                b'*' | b'-' | b'.' | b'_' | b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z' => out.push(byte as char),
                _ => out.push_str(&format!("%{byte:02X}")),
            }
        }
        out
    };
    pairs.iter().map(|(k, v)| format!("{}={}", encode(k), encode(v))).collect::<Vec<_>>().join("&")
}
