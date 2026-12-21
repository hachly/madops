// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use crate::assets::Assets;
use http_body_util::{BodyExt, Limited};
use hyper::{
    Request, Response, StatusCode,
    body::{Body, Buf, Bytes, Frame, Incoming, SizeHint},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use napi::{
    Status,
    bindgen_prelude::{Buffer, ClassInstance, FnArgs, Promise},
    threadsafe_function::{ThreadsafeFunction, ThreadsafeFunctionCallMode},
};
use napi_derive::napi;
use std::{
    convert::Infallible,
    future::Future,
    io,
    net::{IpAddr, SocketAddr},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    thread,
    time::Duration,
};
use tokio::{
    net::TcpListener,
    sync::{broadcast, oneshot, watch},
    task::JoinSet,
};

type Callback<T, U> = ThreadsafeFunction<T, U, T, Status, false>;
type Dispatch = Callback<HttpRequest, Promise<HttpResponse>>;
type Read = Callback<bool, Promise<Option<Buffer>>>;
type Closed = Callback<(), ()>;
type Chunk = Pin<Box<dyn Future<Output = napi::Result<Option<Buffer>>> + Send>>;

// Method, request target, peer IP, header pairs and body.
type HttpRequest = FnArgs<(String, String, String, String, Option<Buffer>)>;

#[napi(object, object_to_js = false)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<String>,
    pub data: Option<Buffer>,
    pub file: Option<String>,
    pub asset: Option<String>,
    pub read: Option<Read>,
}

#[derive(Default)]
struct Output {
    data: Option<Bytes>,
    read: Option<Arc<Read>>,
    pending: Option<Chunk>,
}

impl Drop for Output {
    fn drop(&mut self) {
        if let Some(read) = self.read.take() {
            read.call(true, ThreadsafeFunctionCallMode::NonBlocking);
        }
    }
}

impl Body for Output {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        if let Some(bytes) = self.data.take() {
            return Poll::Ready(Some(Ok(Frame::data(bytes))));
        }
        let Some(read) = &self.read else {
            return Poll::Ready(None);
        };
        if self.pending.is_none() {
            let pull = Arc::clone(read);
            self.pending = Some(Box::pin(async move {
                pull.call_async_catch(false).await?.await
            }));
        }
        let Some(next) = &mut self.pending else {
            return Poll::Ready(None);
        };
        let result = std::task::ready!(next.as_mut().poll(cx));
        self.pending = None;
        match result {
            Ok(Some(chunk)) => Poll::Ready(Some(Ok(Frame::data(Bytes::from_owner(chunk))))),
            Ok(None) => {
                self.read = None;
                Poll::Ready(None)
            }
            Err(_) => Poll::Ready(Some(Err(io::Error::other("response stream ended early")))),
        }
    }

    fn is_end_stream(&self) -> bool {
        self.data.is_none() && self.read.is_none()
    }

    fn size_hint(&self) -> SizeHint {
        if self.read.is_some() {
            SizeHint::default()
        } else {
            SizeHint::with_exact(self.data.as_ref().map_or(0, |b| b.len() as u64))
        }
    }
}

fn failure(status: StatusCode, message: &'static str) -> Response<Output> {
    let mut body = Output::default();
    body.data = Some(Bytes::from_static(message.as_bytes()));
    let mut response = Response::new(body);
    *response.status_mut() = status;
    response.headers_mut().insert(
        hyper::header::CONTENT_TYPE,
        hyper::header::HeaderValue::from_static("text/plain"),
    );
    response
}

fn internal() -> Response<Output> {
    failure(StatusCode::INTERNAL_SERVER_ERROR, "internal error")
}

struct Handler {
    callback: Dispatch,
    assets: Option<Assets>,
    // A disconnected client can leave an accepted write running without a connection.
    _active: oneshot::Sender<()>,
}

async fn answer(request: HttpRequest, handler: Arc<Handler>) -> Response<Output> {
    let Ok(callback) = handler.callback.call_async_catch(request).await else {
        return internal();
    };
    let Ok(reply) = callback.await else {
        return internal();
    };
    let mut builder = Response::builder().status(reply.status);
    for [key, value] in reply.headers.as_chunks::<2>().0 {
        if value.is_ascii() {
            builder = builder.header(key.as_str(), value.as_str());
        } else {
            let Ok(bytes) = value
                .chars()
                .map(u8::try_from)
                .collect::<Result<Vec<_>, _>>()
            else {
                return internal();
            };
            builder = builder.header(key.as_str(), bytes);
        }
    }
    let mut body = Output::default();
    body.read = reply.read.map(Arc::new);
    body.data = if let Some(path) = reply.asset {
        let codec = builder
            .headers_ref()
            .and_then(|headers| headers.get(hyper::header::CONTENT_ENCODING))
            .and_then(|value| value.to_str().ok());
        let Some(data) = codec.and_then(|name| handler.assets.as_ref()?.bytes(&path, name)) else {
            return internal();
        };
        Some(data.clone())
    } else if let Some(file) = reply.file {
        match tokio::fs::read(file).await {
            Ok(data) => Some(data.into()),
            Err(_) => return internal(),
        }
    } else {
        reply.data.map(Bytes::from_owner)
    };
    builder.body(body).unwrap_or_else(|_| internal())
}

async fn receive(
    request: Request<Incoming>,
    peer: IpAddr,
    handler: Arc<Handler>,
    limit: usize,
) -> Result<Response<Output>, Infallible> {
    let (parts, stream) = request.into_parts();
    // NUL is forbidden in HTTP field names and values.
    let mut headers = String::with_capacity(parts.headers.len() * 32);
    for (key, value) in &parts.headers {
        if !headers.is_empty() {
            headers.push('\0');
        }
        headers.push_str(key.as_str());
        headers.push('\0');
        if let Ok(text) = value.to_str() {
            headers.push_str(text);
        } else {
            headers.extend(value.as_bytes().iter().copied().map(char::from));
        }
    }
    let body = if matches!(parts.method, hyper::Method::GET | hyper::Method::HEAD) {
        None
    } else {
        match tokio::time::timeout(
            Duration::from_secs(300),
            Limited::new(stream, limit).collect(),
        )
        .await
        {
            Ok(Ok(body)) => {
                let mut chunks = body.aggregate();
                let size = chunks.remaining();
                let mut join = move || Vec::from(chunks.copy_to_bytes(size));
                let data = if size <= 256 * 1024 {
                    join()
                } else {
                    let Ok(data) = tokio::task::spawn_blocking(join).await else {
                        return Ok(internal());
                    };
                    data
                };
                Some(data.into())
            }
            Ok(Err(error)) if error.is::<http_body_util::LengthLimitError>() => {
                return Ok(failure(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "request body too large",
                ));
            }
            Ok(Err(_)) => return Ok(failure(StatusCode::BAD_REQUEST, "bad request")),
            Err(_) => return Ok(failure(StatusCode::REQUEST_TIMEOUT, "request timeout")),
        }
    };
    let request = HttpRequest::from((
        parts.method.to_string(),
        parts.uri.to_string(),
        peer.to_string(),
        headers,
        body,
    ));
    // A client disconnect must not interrupt a write that has reached the application.
    Ok(tokio::spawn(answer(request, handler))
        .await
        .unwrap_or_else(|_| internal()))
}

async fn run(
    listener: TcpListener,
    callback: Dispatch,
    assets: Option<Assets>,
    limit: usize,
    mut shutdown: oneshot::Receiver<Closed>,
    disconnect: broadcast::Sender<()>,
) {
    let (active, drained) = oneshot::channel();
    let handler = Arc::new(Handler {
        callback,
        assets,
        _active: active,
    });
    let mut connections = JoinSet::new();
    let (stop, stopped) = watch::channel(false);
    let done = loop {
        tokio::select! {
            biased;
            done = &mut shutdown => break done,
            Some(_) = connections.join_next(), if !connections.is_empty() => (),
            accepted = listener.accept() => {
                let Ok((stream, peer)) = accepted else {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                };
                let _ = stream.set_nodelay(true);
                let mut stopped = stopped.clone();
                let mut abort = disconnect.subscribe();
                let handler = Arc::clone(&handler);
                connections.spawn(async move {
                    let service = service_fn(move |req| receive(req, peer.ip(), Arc::clone(&handler), limit));
                    let connection = http1::Builder::new()
                        .timer(TokioTimer::new())
                        .header_read_timeout(Duration::from_secs(630))
                        .max_buf_size(16 * 1024)
                        .max_headers(2000)
                        .serve_connection(TokioIo::new(stream), service);
                    tokio::pin!(connection);
                    tokio::select! {
                        _ = &mut connection => (),
                        _ = abort.recv() => (),
                        _ = stopped.changed() => {
                            connection.as_mut().graceful_shutdown();
                            tokio::select! {
                                _ = connection => (),
                                _ = abort.recv() => (),
                            }
                        }
                    }
                });
            }
        }
    };
    drop(listener);
    let _ = stop.send(true);
    while connections.join_next().await.is_some() {}
    drop(handler);
    let _ = drained.await;
    if let Ok(callback) = done {
        callback.call((), ThreadsafeFunctionCallMode::NonBlocking);
    }
}

#[napi]
pub struct HttpListener {
    port: u16,
    shutdown: Option<oneshot::Sender<Closed>>,
    disconnect: broadcast::Sender<()>,
}

#[napi]
impl HttpListener {
    #[napi(getter)]
    pub fn port(&self) -> u16 {
        self.port
    }

    #[napi]
    pub fn close_all_connections(&self) {
        let _ = self.disconnect.send(());
    }

    #[napi]
    pub fn close(&mut self, done: Closed) {
        if let Some(tx) = self.shutdown.take() {
            if let Err(done) = tx.send(done) {
                done.call((), ThreadsafeFunctionCallMode::NonBlocking);
            }
        } else {
            done.call((), ThreadsafeFunctionCallMode::NonBlocking);
        }
    }
}

#[napi]
pub fn listen_http(
    host: String,
    port: u16,
    limit: u32,
    callback: Dispatch,
    assets: Option<ClassInstance<'_, Assets>>,
) -> napi::Result<HttpListener> {
    let assets = assets.map(|v| (*v).clone());
    let address: IpAddr = host
        .parse()
        .map_err(|_| napi::Error::from_reason("invalid listen address"))?;
    let bound = std::net::TcpListener::bind(SocketAddr::new(address, port))?;
    bound.set_nonblocking(true)?;
    let port = bound.local_addr()?.port();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(4)
        .enable_all()
        .thread_name("madops-http")
        .build()?;
    let listener = {
        let _guard = runtime.enter();
        TcpListener::from_std(bound)?
    };
    let (tx, rx) = oneshot::channel();
    let (disconnect, _) = broadcast::channel(1);
    let abort = disconnect.clone();
    thread::Builder::new()
        .name("madops-listener".to_owned())
        .spawn(move || {
            runtime.block_on(run(listener, callback, assets, limit as usize, rx, abort));
        })?;
    Ok(HttpListener {
        port,
        shutdown: Some(tx),
        disconnect,
    })
}
