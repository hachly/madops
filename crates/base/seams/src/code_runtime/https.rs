// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, LazyLock};
use std::task::Poll;
use std::time::Duration;

use axum::body::Body;
use futures::{FutureExt, StreamExt};
use hyper::body::Body as _;
use hyper::client::conn::http1;
use hyper::ext::ReasonPhrase;
use hyper_util::rt::TokioIo;
use madops_base_core::error::Error;
use rustls::pki_types::ServerName;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use url::Url;

use super::{CONNECTION_HEADERS, NetworkIssue, NetworkRequest, NetworkResponse, ReachError, ReachFailure, bare, fetch_headers, host_of};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

fn failed(error: impl ToString) -> ReachFailure {
    NetworkIssue::new("Error", error.to_string()).into()
}

fn connector(roots: rustls::RootCertStore) -> TlsConnector {
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("TLS versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    TlsConnector::from(Arc::new(config))
}

pub async fn send_pinned_https(address: &str, request: NetworkRequest) -> Result<NetworkResponse, ReachFailure> {
    static TLS: LazyLock<TlsConnector> = LazyLock::new(|| connector(webpki_roots::TLS_SERVER_ROOTS.iter().cloned().collect()));
    send(&TLS, address, request).await
}

fn latin1(bytes: &[u8]) -> String {
    bytes.iter().copied().map(char::from).collect()
}

async fn open(tls: &TlsConnector, name: ServerName<'static>, socket: SocketAddr) -> Result<TlsStream<TcpStream>, NetworkIssue> {
    let opening = async { tls.connect(name, TcpStream::connect(socket).await?).await };
    let error = match tokio::time::timeout(CONNECT_TIMEOUT, opening).await {
        Ok(Ok(secure)) => return Ok(secure),
        Ok(Err(error)) => error,
        Err(_) => ErrorKind::TimedOut.into(),
    };
    let (code, why) = match error.kind() {
        ErrorKind::ConnectionRefused => ("ECONNREFUSED", String::new()),
        ErrorKind::HostUnreachable => ("EHOSTUNREACH", String::new()),
        ErrorKind::NetworkUnreachable => ("ENETUNREACH", String::new()),
        ErrorKind::TimedOut => ("ETIMEDOUT", String::new()),
        _ => ("EPROTO", format!(": {error}")),
    };
    let mut issue = NetworkIssue::new("Error", format!("connect {code} {socket}{why}"));
    issue.code = Some(code.to_owned());
    Err(issue)
}

async fn send(tls: &TlsConnector, address: &str, request: NetworkRequest) -> Result<NetworkResponse, ReachFailure> {
    let ip = address.parse::<IpAddr>().map_err(failed)?;
    let url = Url::parse(&request.url).map_err(failed)?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return Err(failed("Invalid HTTPS address"));
    }
    let name = ServerName::try_from(bare(url.host_str().unwrap_or("")).to_owned()).map_err(failed)?;
    let mut path = url.path().to_owned();
    if let Some(query) = url.query().filter(|q| !q.is_empty()) {
        path.push('?');
        path.push_str(query);
    }
    let mut builder = hyper::Request::builder().method(request.method.as_str()).uri(path).header("host", host_of(&url)).header("connection", "keep-alive");
    for (name, value) in fetch_headers(&request.headers) {
        if !CONNECTION_HEADERS.contains(&name.as_str()) {
            let bytes = value.chars().map(|c| u8::try_from(c as u32)).collect::<Result<Vec<_>, _>>().map_err(failed)?;
            builder = builder.header(name, bytes);
        }
    }
    if request.body.is_some() || !matches!(request.method.as_str(), "GET" | "HEAD" | "DELETE" | "OPTIONS" | "TRACE" | "CONNECT") {
        builder = builder.header("content-length", request.body.as_ref().map_or(0, Vec::len));
    }
    let outgoing = builder.body(Body::from(request.body.unwrap_or_default())).map_err(failed)?;
    let secure = open(tls, name, SocketAddr::new(ip, url.port().unwrap_or(443))).await?;
    let (mut sender, connection) = http1::handshake(TokioIo::new(secure)).await.map_err(failed)?;
    let mut connection = Box::pin(connection.fuse());
    let mut response = std::pin::pin!(sender.send_request(outgoing));
    let response = std::future::poll_fn(|cx| {
        let _ = connection.as_mut().poll(cx);
        response.as_mut().poll(cx)
    }).await.map_err(failed)?;
    let (parts, mut incoming) = response.into_parts();
    let status = parts.status.as_u16();
    let status_text = parts.extensions.get::<ReasonPhrase>().map(|s| latin1(s.as_bytes())).unwrap_or_else(|| parts.status.canonical_reason().unwrap_or("").to_owned());
    let headers = parts.headers.iter().map(|(name, value)| (name.to_string(), latin1(value.as_bytes()))).collect::<Vec<_>>();
    let body = if matches!(status, 101 | 103 | 204 | 205 | 304) {
        futures::stream::empty().boxed()
    } else {
        futures::stream::poll_fn(move |cx| loop {
            let _ = connection.as_mut().poll(cx);
            match std::task::ready!(Pin::new(&mut incoming).poll_frame(cx)) {
                Some(Ok(frame)) => {
                    if let Ok(data) = frame.into_data() {
                        return Poll::Ready(Some(Ok(data.to_vec())));
                    }
                }
                Some(Err(_)) => return Poll::Ready(Some(Err(ReachError::Failed(Error::other("aborted"))))),
                None => return Poll::Ready(None),
            }
        }).boxed()
    };
    Ok(NetworkResponse { status, status_text, headers: fetch_headers(&headers), body })
}
