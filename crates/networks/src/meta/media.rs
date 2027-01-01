// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use base64::{Engine, engine::general_purpose::STANDARD};
use madops_base::error::Error;
use madops_base::front::paths::decode_uri_component;
use madops_base::seams::code_runtime::{Network, NetworkRequest, NetworkResponse, ReachError, internet_network};
use madops_base::seams::declared::conversations::{ChannelMedia, MediaAsk};
use madops_base::seams::networks::{Answer, Call, Method, caller_for, str};
use madops_base::shared::js::trim;
use madops_base::url::Url;
use regex::{Captures, Regex};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use tokio::time::{Instant, timeout};

use super::{Channel, channels::matches_domain, graph::Request, label, valid_id};

const MAX_BYTES: usize = 25 * 1024 * 1024;

fn media_host(host: &str) -> bool {
    ["fbcdn.net", "fbsbx.com", "cdninstagram.com", "facebook.com"]
        .iter()
        .any(|d| matches_domain(&host.to_ascii_lowercase(), d))
}

fn without_secrets(text: &str, token: Option<&str>) -> String {
    static ENCODED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)(?-u:\b)https?%3A%2F%2F[^\s"'<>]*"#).unwrap());
    static ADDRESS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)(?-u:\b)[a-z][a-z0-9+.-]*://[^\s"'<>]+"#).unwrap());
    static BEARER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)(?-u:\b)Bearer\s+[^\s"']+"#).unwrap());
    static TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)(?-u:\b)access_token=[^\s&"']*"#).unwrap());
    static QUERY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"\?[^\s"']*"#).unwrap());
    let named = token
        .filter(|s| !s.is_empty())
        .map(|t| text.replace(t, "…"))
        .unwrap_or_else(|| text.to_owned());
    let text = ENCODED.replace_all(&named, "an address");
    let text = ADDRESS.replace_all(&text, |m: &Captures| {
        Url::parse(&m[0])
            .map(|u| u.host_str().unwrap_or("").to_owned())
            .unwrap_or_else(|_| "an address".into())
    });
    let text = BEARER.replace_all(&text, "Bearer …");
    let text = TOKEN.replace_all(&text, "access_token=…");
    QUERY.replace_all(&text, "").into_owned()
}

fn unread(label: &str, host: &str, hops: usize, why: &str, token: Option<&str>) -> Error {
    let after = match hops {
        0 => String::new(),
        1 => " after 1 redirect".into(),
        n => format!(" after {n} redirects"),
    };
    Error::other(format!("{label}'s file was not read from {host}{after}: {}", without_secrets(why, token)))
}

struct Noting {
    network: Arc<dyn Network>,
    left: Duration,
    location: Mutex<Option<String>>,
}

#[async_trait]
impl Network for Noting {
    async fn lookup(&self, host: &str) -> Result<Vec<String>, ReachError> {
        timeout(self.left, self.network.lookup(host))
            .await
            .unwrap_or_else(|_| Err(ReachError::Failed(Error::other("The name was not looked up in time."))))
    }

    async fn send(&self, address: &str, request: NetworkRequest) -> Result<NetworkResponse, ReachError> {
        let res = self.network.send(address, request).await?;
        if (300..400).contains(&res.status) {
            *self.location.lock().unwrap() = res
                .headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("location"))
                .map(|(_, v)| v.clone());
        }
        Ok(res)
    }
}

async fn media_get(network: Arc<dyn Network>, label: &str, first: Url, token: Option<&str>, max: usize) -> Result<(Answer, usize, String), Error> {
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut at = first.clone();
    for hops in 0.. {
        let host = at.host_str().unwrap_or("");
        let left = (deadline.saturating_duration_since(Instant::now()).as_secs_f64() * 1000.).ceil() as u64;
        if left == 0 {
            return Err(unread(label, host, hops, "it did not answer in time.", None));
        }
        let noting = Arc::new(Noting {
            network: network.clone(),
            left: Duration::from_millis(left),
            location: Mutex::new(None),
        });
        let mut call = Call::new(Method::Get, at.as_str());
        call.headers.push(("accept".into(), "*/*".into()));
        call.headers.push(("user-agent".into(), "madOps".into()));
        if hops == 0
            && let Some(token) = token
        {
            call.headers.push(("authorization".into(), format!("Bearer {token}")));
        }
        call.max_bytes = Some(max);
        call.timeout_ms = Some(left);
        let result = caller_for(noting.clone() as Arc<dyn Network>, &[host])(call).await;
        let location = match result {
            Ok(answer) => return Ok((answer, hops, host.into())),
            Err(e) => noting
                .location
                .lock()
                .unwrap()
                .take()
                .ok_or_else(|| unread(label, host, hops, &e.to_string(), token))?,
        };
        if hops >= 3 {
            return Err(unread(
                label,
                first.host_str().unwrap_or(""),
                hops,
                "it redirected more than 3 times.",
                None,
            ));
        }
        let next = madops_base::urls::join(&at, &location)
            .map_err(|_| unread(label, host, hops, "it redirected to something that is not a web address.", None))?;
        let target = next.host_str().unwrap_or("");
        if next.scheme() != "https" {
            return Err(unread(
                label,
                host,
                hops,
                &format!("it redirected to {target} over {}, not https.", next.scheme()),
                None,
            ));
        }
        if !next.username().is_empty() || next.password().is_some() {
            return Err(unread(
                label,
                host,
                hops,
                &format!("it redirected to {target} with a user name or password in the address."),
                None,
            ));
        }
        if !media_host(target) {
            return Err(unread(
                label,
                host,
                hops,
                &format!("it redirected to {target}, which is not one of Meta's media hosts."),
                None,
            ));
        }
        if token.is_some_and(|t| !t.is_empty() && (next.as_str().contains(t) || decode_uri_component(next.as_str()).contains(t))) {
            return Err(unread(
                label,
                host,
                hops,
                &format!("it redirected to {target} with the account's key in the address."),
                token,
            ));
        }
        at = next;
    }
    unreachable!()
}

fn specific(kind: Option<&str>) -> Option<String> {
    let bare = trim(kind?.split(';').next()?).to_lowercase();
    (!bare.is_empty() && !bare.ends_with("/octet-stream")).then_some(bare)
}

impl Channel {
    pub async fn read_media(&self, r: &MediaAsk) -> Result<Option<ChannelMedia>, Error> {
        static EXT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/([a-zA-Z0-9.+-]{1,10})").unwrap());
        static HTML: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^\s*text/html(?-u:\b)").unwrap());
        let mut url = r.source.url.clone();
        let mut kind = r.source.content_type.clone();
        let token = if self.name == "whatsapp" { r.key.as_deref() } else { None };
        let label = label(self.name);
        if let Some(id) = &r.source.id {
            if token.is_none() || !valid_id(id) {
                return Ok(None);
            }
            let req = Request::get(format!("/{id}")).with(&[("phone_number_id", &r.account)]);
            let got = self
                .meta
                .object(req, token, label, "reading a file the person sent")
                .await
                .map_err(|e| unread(label, "graph.facebook.com", 0, &e.to_string(), token))?;
            url = str(&got["url"]).map(str::to_owned);
            kind = str(&got["mime_type"]).map(str::to_owned).or(kind);
        }
        let Some(url) = url else {
            return Ok(None);
        };
        let first = Url::parse(&url).map_err(|_| Error::other(format!("{label}'s file has an address that is not a web address.")))?;
        let host = first.host_str().unwrap_or("");
        if !media_host(host) {
            return Err(unread(label, host, 0, "it is not one of Meta's media hosts.", None));
        }
        let max = r.max_bytes.filter(|n| *n > 0.).map(|n| (n as usize).min(MAX_BYTES)).unwrap_or(MAX_BYTES);
        let (answer, hops, host) = media_get(internet_network(&self.meta.platform.seams)?, label, first, token, max).await?;
        if !(200..300).contains(&answer.status) {
            return Err(unread(label, &host, hops, &format!("it answered {}.", answer.status), None));
        }
        let received = answer.headers.get("content-type");
        if received.is_some_and(|v| HTML.is_match(v)) {
            let why = match specific(kind.as_deref()).or_else(|| specific(r.source.content_type.as_deref())) {
                Some(named) if named != "text/html" => Some(format!("it answered a web page, not the {named} file named.")),
                None if matches_domain(&host, "facebook.com") => Some("it answered a web page, not a file.".to_owned()),
                _ => None,
            };
            if let Some(why) = why {
                return Err(unread(label, &host, hops, &why, None));
            }
        }
        let content_type = kind.or_else(|| received.cloned()).unwrap_or_else(|| "application/octet-stream".into());
        let file_name = r.source.file_name.clone().unwrap_or_else(|| {
            let ext = EXT.captures(&content_type).and_then(|c| c.get(1)).map(|s| s.as_str()).unwrap_or("bin");
            format!("{}.{ext}", r.source.id.as_deref().unwrap_or("file"))
        });
        Ok(Some(ChannelMedia {
            file_name,
            content_type,
            content_base64: STANDARD.encode(answer.bytes),
        }))
    }
}
