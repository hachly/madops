// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::io::Read;
use std::sync::OnceLock;
use std::time::Duration;

use madops_base_core::outside;
use madops_base_core::script::Stopped;
use madops_base_core::urls;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::{Client, Method, Url};

#[derive(Default)]
pub struct FetchOptions {
    pub method: Option<String>,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub timeout_ms: Option<u64>,
    pub stopped: Option<Stopped>,
    pub redirect: Redirect,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub enum Redirect {
    #[default]
    Follow,
    Manual,
    Error,
}

#[derive(Debug)]
pub struct Response {
    pub url: String,
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(self.body.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&self.body)).into_owned()
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FetchError {
    Timeout,
    Aborted,
    Unconnected,
    Failed,
    Terminated,
    GetBody,
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Timeout => "The operation was aborted due to timeout",
            Self::Aborted => "This operation was aborted",
            Self::Unconnected | Self::Failed => "fetch failed",
            Self::Terminated => "terminated",
            Self::GetBody => "Request with GET/HEAD method cannot have body.",
        })
    }
}

impl std::error::Error for FetchError {}

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const CONNECT_TRIES: usize = 3;

fn client() -> Result<&'static Client, FetchError> {
    static CLIENT: OnceLock<Result<Client, FetchError>> = OnceLock::new();
    CLIENT.get_or_init(|| {
        Client::builder()
            .no_proxy()
            .referer(false)
            .retry(reqwest::retry::never())
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .build()
            .map_err(|_| FetchError::Failed)
    }).as_ref().map_err(|e| *e)
}

fn response_headers(headers: &HeaderMap) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for key in headers.keys() {
        let name = key.as_str();
        let values = headers.get_all(key).iter().map(|value| value.as_bytes().iter().copied().map(char::from).collect::<String>());
        if name == "set-cookie" {
            out.extend(values.map(|v| (name.to_owned(), v)));
        } else {
            out.push((name.to_owned(), values.collect::<Vec<_>>().join(", ")));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn decode(mut body: Vec<u8>, encoding: &str) -> Result<Vec<u8>, FetchError> {
    use flate2::read::{DeflateDecoder, MultiGzDecoder, ZlibDecoder};
    let codes: Vec<_> = encoding.split(',').map(str::trim).collect();
    if body.is_empty() || codes.iter().any(|c| !matches!(*c, "gzip" | "x-gzip" | "deflate" | "br")) {
        return Ok(body);
    }
    for code in codes.into_iter().rev() {
        let mut out = Vec::new();
        match code {
            "gzip" | "x-gzip" => MultiGzDecoder::new(body.as_slice()).read_to_end(&mut out),
            "br" => brotli::Decompressor::new(body.as_slice(), 4096).read_to_end(&mut out),
            _ if body.first().is_some_and(|byte| byte & 15 == 8) => ZlibDecoder::new(body.as_slice()).read_to_end(&mut out),
            _ => DeflateDecoder::new(body.as_slice()).read_to_end(&mut out),
        }.map_err(|_| FetchError::Terminated)?;
        body = out;
    }
    Ok(body)
}

async fn connected(request: reqwest::RequestBuilder) -> Result<reqwest::Response, reqwest::Error> {
    for _ in 1..CONNECT_TRIES {
        let Some(again) = request.try_clone() else { break };
        match again.send().await {
            Err(error) if error.is_connect() && error.is_timeout() => {}
            answered => return answered,
        }
    }
    request.send().await
}

async fn send(text: &str, options: FetchOptions) -> Result<Response, FetchError> {
    use FetchError::Failed;
    let mut url = Url::parse(text).map_err(|_| Failed)?;
    let mut method = Method::from_bytes(options.method.as_deref().unwrap_or("GET").as_bytes()).map_err(|_| Failed)?;
    match method.as_str().to_ascii_uppercase().as_str() {
        "CONNECT" | "TRACE" | "TRACK" => return Err(Failed),
        normal @ ("DELETE" | "GET" | "HEAD" | "OPTIONS" | "POST" | "PUT") => method = Method::from_bytes(normal.as_bytes()).map_err(|_| Failed)?,
        _ => {}
    }
    let mut body = options.body;
    if body.is_some() && matches!(method, Method::GET | Method::HEAD) {
        return Err(FetchError::GetBody);
    }
    let mut headers = HeaderMap::new();
    for (name, value) in options.headers {
        let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| Failed)?;
        let text = value.trim_matches([' ', '\t', '\r', '\n']);
        let bytes: Vec<_> = text.chars().map(|c| u8::try_from(c).map_err(|_| Failed)).collect::<Result<_, _>>()?;
        let value = HeaderValue::from_bytes(&bytes).map_err(|_| Failed)?;
        headers.append(name, value);
    }
    for (key, value) in [("accept", "*/*"), ("accept-language", "*"), ("user-agent", "node"), ("sec-fetch-mode", "cors")] {
        headers.entry(key).or_insert(HeaderValue::from_static(value));
    }
    outside::leave().await;
    for redirects in 0..=20 {
        if !matches!(url.scheme(), "http" | "https") || !url.username().is_empty() || url.password().is_some() {
            return Err(Failed);
        }
        url.set_fragment(None);
        let mut sent = headers.clone();
        let encodings = if headers.contains_key("range") { "identity" } else if url.scheme() == "https" { "br, gzip, deflate" } else { "gzip, deflate" };
        sent.entry("accept-encoding").or_insert(HeaderValue::from_static(encodings));
        if matches!(method, Method::POST | Method::PUT | Method::PATCH) && body.as_ref().is_none_or(Vec::is_empty) {
            sent.entry("content-length").or_insert(HeaderValue::from_static("0"));
        }
        let mut request = client()?.request(method.clone(), url.clone()).headers(sent);
        if let Some(bytes) = &body {
            request = request.body(bytes.clone());
        }
        let response = connected(request).await.map_err(|error| if redirects == 0 && error.is_connect() { FetchError::Unconnected } else { Failed })?;
        let status = response.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308) && options.redirect != Redirect::Manual {
            if options.redirect == Redirect::Error {
                return Err(Failed);
            }
            if let Some(location) = response.headers().get("location") {
                let next = urls::join(&url, location.to_str().map_err(|_| Failed)?).map_err(|_| Failed)?;
                if redirects == 20 {
                    return Err(Failed);
                }
                if url.origin() != next.origin() {
                    for key in ["authorization", "proxy-authorization", "cookie", "host"] {
                        headers.remove(key);
                    }
                }
                if (matches!(status, 301 | 302) && method == Method::POST) || (status == 303 && !matches!(method, Method::GET | Method::HEAD)) {
                    method = Method::GET;
                    body = None;
                    for key in ["content-length", "content-type", "content-encoding", "content-language", "content-location"] {
                        headers.remove(key);
                    }
                }
                url = next;
                continue;
            }
        }
        let headers = response_headers(response.headers());
        let encoding = headers.iter().find(|(key, _)| key == "content-encoding").map(|(_, value)| value.to_ascii_lowercase()).unwrap_or_default();
        let body = response.bytes().await.map_err(|_| FetchError::Terminated)?;
        let body = if encoding.is_empty() || body.is_empty() {
            body.to_vec()
        } else {
            tokio::task::spawn_blocking(move || decode(body.to_vec(), &encoding))
                .await
                .map_err(|_| FetchError::Terminated)??
        };
        return Ok(Response { status, url: url.into(), headers, body });
    }
    Err(Failed)
}

pub async fn fetch(url: &str, mut options: FetchOptions) -> Result<Response, FetchError> {
    let stop = options.stopped.take();
    let abort = async move {
        if let Some(mut stop) = stop && stop.wait_for(|value| *value).await.is_ok() {
            return;
        }
        std::future::pending::<()>().await
    };
    let timeout_ms = options.timeout_ms;
    let deadline = async move {
        if let Some(ms) = timeout_ms {
            tokio::time::sleep(Duration::from_millis(ms)).await;
        } else {
            std::future::pending::<()>().await
        }
    };
    tokio::select! {
        biased;
        () = abort => Err(FetchError::Aborted),
        () = deadline => Err(FetchError::Timeout),
        result = send(url, options) => result,
    }
}
