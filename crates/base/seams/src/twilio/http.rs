// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, VecDeque};
use std::error::Error as _;
use std::fmt;
use std::io::ErrorKind;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use axum::body::Body;
use hyper::body::Body as _;
use hyper::client::conn::http1;
use hyper::header::{HeaderName, HeaderValue};
use hyper::{HeaderMap, Request};
use hyper_util::rt::TokioIo;
use rustls::pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpStream, lookup_host};
use tokio::time::{Instant, sleep, timeout, timeout_at};
use tokio_rustls::TlsConnector;
use url::{Position, Url};

use crate::declared::email::MayWrite;

const CONNECT_TRY: Duration = Duration::from_secs(4);
const DEFAULT_MAX_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone)]
pub struct HttpRequest {
    pub method: String,
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub body: Option<Vec<u8>>,
    pub timeout_ms: u64,
    pub before_write: Option<MayWrite>,
    pub max_bytes: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpAnswer {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransportError {
    NotWritten(String),
    Unanswered(String),
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotWritten(text) | Self::Unanswered(text) => f.write_str(text),
        }
    }
}

impl std::error::Error for TransportError {}

fn connector(roots: rustls::RootCertStore) -> TlsConnector {
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("TLS versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols.push(b"http/1.1".to_vec());
    TlsConnector::from(Arc::new(config))
}

trait Socket: AsyncRead + AsyncWrite + Unpin + Send {}
impl<S: AsyncRead + AsyncWrite + Unpin + Send> Socket for S {}

async fn connect(host: &str, port: u16) -> Result<TcpStream, String> {
    let addresses = lookup_host((host, port)).await.map_err(|e| {
        if e.kind() == ErrorKind::WouldBlock || e.to_string().contains("Temporary failure") {
            format!("getaddrinfo EAI_AGAIN {host}")
        } else {
            format!("getaddrinfo ENOTFOUND {host}")
        }
    })?;
    let mut families = [VecDeque::new(), VecDeque::new()];
    let mut preferred = None;
    for addr in addresses {
        let v6 = addr.is_ipv6();
        let family = &mut families[usize::from(v6 != *preferred.get_or_insert(v6))];
        if !family.contains(&addr) {
            family.push_back(addr);
        }
    }
    let multiple = families[0].len() + families[1].len() > 1;
    while let Some(addr) = families[0].pop_front().or_else(|| families[1].pop_front()) {
        families.swap(0, 1);
        if !families.iter().all(VecDeque::is_empty) {
            if let Ok(Ok(socket)) = timeout(Duration::from_millis(500), TcpStream::connect(addr)).await {
                return Ok(socket);
            }
            continue;
        }
        return TcpStream::connect(addr).await.map_err(|error| {
            if multiple {
                return String::new();
            }
            let code = match error.kind() {
                ErrorKind::ConnectionRefused => "ECONNREFUSED",
                ErrorKind::HostUnreachable => "EHOSTUNREACH",
                ErrorKind::NetworkUnreachable => "ENETUNREACH",
                ErrorKind::TimedOut => "ETIMEDOUT",
                ErrorKind::PermissionDenied => "EACCES",
                ErrorKind::AddrNotAvailable => "EADDRNOTAVAIL",
                _ => return error.to_string(),
            };
            format!("connect {code} {}:{port}", addr.ip())
        });
    }
    Err(format!("getaddrinfo ENOTFOUND {host}"))
}

async fn open_once(tls: &TlsConnector, url: &Url) -> Result<Box<dyn Socket>, String> {
    let host = url.host_str().unwrap_or_default().trim_matches(['[', ']']);
    let port = url.port_or_known_default().unwrap_or(80);
    let socket = connect(host, port).await?;
    if url.scheme() == "http" {
        return Ok(Box::new(socket));
    }
    let name = ServerName::try_from(host.to_owned()).map_err(|e| e.to_string())?;
    let secure = tls.connect(name, socket).await.map_err(|e| match e.kind() {
        ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset => {
            "Client network socket disconnected before secure TLS connection was established".into()
        }
        _ => e.to_string(),
    })?;
    Ok(Box::new(secure))
}

async fn open(tls: &TlsConnector, url: &Url, deadline: Instant) -> Result<Box<dyn Socket>, TransportError> {
    let mut pause = Duration::from_millis(250);
    let mut tries = 0;
    loop {
        tries += 1;
        let limit = deadline.min(Instant::now() + CONNECT_TRY);
        let result = timeout_at(limit, open_once(tls, url)).await;
        let (wait, reason) = match result {
            Ok(Ok(socket)) => return Ok(socket),
            Ok(Err(message)) if Instant::now() < deadline => (pause, message),
            _ => (Duration::ZERO, "the connection did not open in time".to_owned()),
        };
        if Instant::now() + wait >= deadline {
            return Err(TransportError::NotWritten(if tries == 1 { reason } else { format!("{reason} ({tries} tries)") }));
        }
        if !wait.is_zero() {
            sleep(wait).await;
            pause = (pause * 2).min(CONNECT_TRY / 2);
        }
    }
}

fn request(url: &Url, input: HttpRequest) -> Result<Request<Body>, TransportError> {
    let path = if url.query() == Some("") { url.path() } else { &url[Position::BeforePath..Position::AfterQuery] };
    let mut builder = Request::builder()
        .method(input.method.as_str())
        .uri(path)
        .header("host", &url[Position::BeforeHost..Position::AfterPort])
        .header("connection", "close");
    if let Some(headers) = builder.headers_mut() {
        for (key, value) in input.headers {
            let name = HeaderName::from_bytes(key.as_bytes()).map_err(|e| TransportError::NotWritten(e.to_string()))?;
            let bytes = value.chars().map(u8::try_from).collect::<Result<Vec<_>, _>>().map_err(|e| TransportError::NotWritten(e.to_string()))?;
            let value = HeaderValue::from_bytes(&bytes).map_err(|e| TransportError::NotWritten(e.to_string()))?;
            headers.insert(name, value);
        }
        if input.body.is_some() || input.method == "POST" {
            headers.insert("content-length", HeaderValue::from(input.body.as_ref().map_or(0, Vec::len)));
        }
    }
    builder.body(Body::from(input.body.unwrap_or_default())).map_err(|e| TransportError::NotWritten(e.to_string()))
}

fn response_headers(headers: &HeaderMap) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for name in headers.keys() {
        let key = name.as_str();
        let single = matches!(
            key,
            "age"
                | "authorization"
                | "content-length"
                | "content-type"
                | "etag"
                | "expires"
                | "from"
                | "host"
                | "if-modified-since"
                | "if-unmodified-since"
                | "last-modified"
                | "location"
                | "max-forwards"
                | "proxy-authorization"
                | "referer"
                | "retry-after"
                | "server"
                | "user-agent"
        );
        let mut text = String::new();
        for (i, value) in headers.get_all(name).iter().enumerate() {
            if i != 0 {
                if single {
                    break;
                }
                text.push_str(if key == "cookie" { "; " } else { ", " });
            }
            text.extend(value.as_bytes().iter().copied().map(char::from));
        }
        out.insert(key.to_owned(), text);
    }
    out
}

fn unanswered(error: hyper::Error) -> TransportError {
    let cause = error.source().and_then(|source| source.downcast_ref::<std::io::Error>()).map(std::io::Error::kind);
    let message = if error.is_incomplete_message() || error.is_closed() || cause == Some(ErrorKind::UnexpectedEof) {
        "socket hang up".into()
    } else if cause == Some(ErrorKind::ConnectionReset) {
        "read ECONNRESET".into()
    } else if error.is_parse_too_large() {
        "Parse Error: Header overflow".into()
    } else if error.is_parse() && error.to_string() == "invalid HTTP version parsed" {
        "Parse Error: Expected HTTP/, RTSP/ or ICE/".into()
    } else {
        error.to_string()
    };
    TransportError::Unanswered(message)
}

async fn exchange(socket: Box<dyn Socket>, request: Request<Body>, max: usize) -> Result<HttpAnswer, TransportError> {
    let (mut sender, connection) = http1::handshake(TokioIo::new(socket)).await.map_err(unanswered)?;
    let response = async {
        let (parts, mut incoming) = sender.send_request(request).await.map_err(unanswered)?.into_parts();
        let mut body = Vec::new();
        while let Some(frame) = std::future::poll_fn(|cx| std::pin::Pin::new(&mut incoming).poll_frame(cx)).await {
            if let Ok(data) = frame.map_err(|_| TransportError::Unanswered("aborted".into()))?.into_data() {
                if data.len() > max - body.len() {
                    return Err(TransportError::Unanswered(format!("the carrier's answer was over {max} bytes")));
                }
                body.extend_from_slice(&data);
            }
        }
        Ok(HttpAnswer { status: parts.status.as_u16(), headers: response_headers(&parts.headers), body })
    };
    tokio::pin!(response);
    tokio::select! {
        result = &mut response => result,
        _ = connection => response.await,
    }
}

async fn send(tls: &TlsConnector, mut input: HttpRequest) -> Result<HttpAnswer, TransportError> {
    let url = Url::parse(&input.url).map_err(|_| TransportError::NotWritten("Invalid URL".into()))?;
    madops_base_core::outside::before_host(url.host_str().unwrap_or_default()).await;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(TransportError::NotWritten(format!("{}: is not a protocol the carrier's API answers on", url.scheme())));
    }
    let deadline = Instant::now() + Duration::from_millis(input.timeout_ms);
    let socket = open(tls, &url, deadline).await?;
    let max = input.max_bytes.unwrap_or(DEFAULT_MAX_BYTES);
    let before_write = input.before_write.take();
    let outgoing = request(&url, input)?;
    if before_write.is_some_and(|check| !check()) {
        return Err(TransportError::NotWritten("the send was held back before anything was written".into()));
    }
    timeout_at(deadline, exchange(socket, outgoing, max))
        .await
        .map_err(|_| TransportError::Unanswered("the carrier did not answer in time".into()))?
}

pub async fn socket_transport(request: HttpRequest) -> Result<HttpAnswer, TransportError> {
    static TLS: LazyLock<TlsConnector> = LazyLock::new(|| connector(webpki_roots::TLS_SERVER_ROOTS.iter().cloned().collect()));
    send(&TLS, request).await
}
