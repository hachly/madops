// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::future::Future;
use std::sync::{Arc, OnceLock, RwLock, Weak};

use axum::body::Body;
use axum::extract::ws::WebSocketUpgrade;
use axum::http::{Method, Request as HttpRequest, Response};
use futures::future::BoxFuture;
use madops_base_core::seams::Seams;
use madops_base_runtime::Platform;

use crate::paths::PathPattern;
use crate::{Answer, Front, Incoming};

tokio::task_local! {
    pub(crate) static UPGRADE: std::cell::Cell<Option<WebSocketUpgrade>>;
}

pub fn take_websocket() -> Option<WebSocketUpgrade> {
    UPGRADE.try_with(std::cell::Cell::take).ok().flatten()
}

pub type HostTest = Arc<dyn Fn(&str) -> bool + Send + Sync>;
pub type RouteFetch = Arc<dyn Fn(Incoming) -> BoxFuture<'static, Answer> + Send + Sync>;

pub type AsyncHostTest = Arc<dyn Fn(String) -> BoxFuture<'static, bool> + Send + Sync>;

enum HostFilter {
    Static(HostTest),
    Dynamic(AsyncHostTest),
}

pub struct Route {
    method: Method,
    pattern: PathPattern,
    host: Option<HostFilter>,
    fetch: RouteFetch,
}

#[derive(Default)]
pub struct RouteTable(RwLock<Vec<Arc<Route>>>);

impl RouteTable {
    pub fn of(seams: &Seams) -> Arc<RouteTable> {
        if let Some(table) = seams.find::<RouteTable>() {
            return table;
        }
        let table = Arc::new(RouteTable::default());
        seams.put(table.clone());
        table
    }

    fn matching(&self, method: &Method, path: &str) -> Vec<Arc<Route>> {
        let method = if method == Method::HEAD { Method::GET } else { method.clone() };
        let path = crate::paths::route_path(path);
        let routes = self.0.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        routes.iter().filter(|route| route.method == method && route.pattern.matches_decoded(&path).is_some()).cloned().collect()
    }

    // The web fallback and the request handler must agree on host ownership.
    // matching() releases the table lock before we await any dynamic host lookup.
    async fn resolve(&self, method: &Method, path: &str, host: &(dyn Fn() -> String + Sync)) -> Option<Arc<Route>> {
        let mut known: Option<String> = None;
        for route in self.matching(method, path) {
            let serves = match &route.host {
                None => true,
                Some(HostFilter::Static(test)) => test(known.get_or_insert_with(host)),
                Some(HostFilter::Dynamic(test)) => test(known.get_or_insert_with(host).clone()).await,
            };
            if serves {
                return Some(route);
            }
        }
        None
    }

    pub async fn probe(&self, method: &Method, path: &str, host: &(dyn Fn() -> String + Sync)) -> bool {
        self.resolve(method, path, host).await.is_some()
    }

    pub async fn answer(&self, request: &Incoming, host: &(dyn Fn() -> String + Sync)) -> Option<Answer> {
        let route = self.resolve(&request.method, request.url.path(), host).await?;
        let answer = madops_base_core::money::guarded(async { Ok((route.fetch)(request.clone()).await) }).await;
        Some(answer.unwrap_or_else(|error| crate::handler_failed(&error)))
    }
}

pub struct Routes {
    table: Arc<RouteTable>,
}

pub fn routes(platform: &Platform) -> Routes {
    Routes { table: RouteTable::of(&platform.seams) }
}

impl Routes {
    pub fn on<F, Fut>(self, method: Method, path: &str, host: Option<HostTest>, fetch: F) -> Self
    where
        F: Fn(Incoming) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Answer> + Send + 'static,
    {
        self.register(method, path, host.map(HostFilter::Static), fetch)
    }

    pub fn on_dynamic_host<F, Fut>(self, method: Method, path: &str, host: AsyncHostTest, fetch: F) -> Self
    where
        F: Fn(Incoming) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Answer> + Send + 'static,
    {
        self.register(method, path, Some(HostFilter::Dynamic(host)), fetch)
    }

    fn register<F, Fut>(self, method: Method, path: &str, host: Option<HostFilter>, fetch: F) -> Self
    where
        F: Fn(Incoming) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Answer> + Send + 'static,
    {
        let fetch: RouteFetch = Arc::new(move |request| Box::pin(fetch(request)));
        let route = Route { method, pattern: PathPattern::of(path), host, fetch };
        self.table.0.write().unwrap_or_else(std::sync::PoisonError::into_inner).push(Arc::new(route));
        self
    }

    pub fn get<F, Fut>(self, path: &str, fetch: F) -> Self
    where
        F: Fn(Incoming) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Answer> + Send + 'static,
    {
        self.on(Method::GET, path, None, fetch)
    }

    pub fn websocket<F>(self, path: &str, upgrade: F) -> Self
    where
        F: Fn(Incoming, WebSocketUpgrade) -> Answer + Send + Sync + 'static,
    {
        self.get(path, move |request| {
            std::future::ready(match take_websocket() {
                Some(ws) => upgrade(request, ws),
                None => crate::Reply::default().empty(400),
            })
        })
    }

    pub fn post<F, Fut>(self, path: &str, fetch: F) -> Self
    where
        F: Fn(Incoming) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Answer> + Send + 'static,
    {
        self.on(Method::POST, path, None, fetch)
    }

    pub fn done(self) -> axum::Router {
        axum::Router::new()
    }
}

#[derive(Default)]
pub struct FrontHandle(OnceLock<Weak<Front>>);

impl FrontHandle {
    pub fn of(seams: &Seams) -> Arc<FrontHandle> {
        if let Some(handle) = seams.find::<FrontHandle>() {
            return handle;
        }
        let handle = Arc::new(FrontHandle::default());
        seams.put(handle.clone());
        handle
    }

    pub fn set(&self, front: &Arc<Front>) {
        let _ = self.0.set(Arc::downgrade(front));
    }

    pub fn front(&self) -> Option<Arc<Front>> {
        self.0.get().and_then(Weak::upgrade)
    }
}

pub fn via_front(seams: &Seams) -> madops_base_kit::Api {
    let handle = FrontHandle::of(seams);
    Arc::new(move |request: HttpRequest<Body>| {
        let handle = handle.clone();
        Box::pin(async move {
            let Some(front) = handle.front() else {
                return Response::builder().status(503).body(Body::empty()).unwrap_or_default();
            };
            let (parts, body) = request.into_parts();
            let host = parts.headers.get("host").and_then(|h| h.to_str().ok()).unwrap_or("localhost").to_owned();
            let target = if parts.uri.scheme().is_some() { parts.uri.to_string() } else { format!("http://{host}{}", parts.uri) };
            let Ok(url) = reqwest::Url::parse(&target) else {
                return Response::builder().status(400).body(Body::empty()).unwrap_or_default();
            };
            let bytes = axum::body::to_bytes(body, crate::MAX_BODY_BYTES).await.unwrap_or_default();
            let body = if parts.method == Method::GET || parts.method == Method::HEAD { None } else { Some(bytes) };
            front.answer(Incoming { method: parts.method, url, headers: parts.headers, peer: None, body }).await
        })
    })
}

pub fn via_api(seams: &Seams) -> madops_base_kit::Api {
    let handle = FrontHandle::of(seams);
    Arc::new(move |request: HttpRequest<Body>| {
        let handle = handle.clone();
        Box::pin(async move {
            let Some(front) = handle.front() else {
                return Response::builder().status(503).body(Body::empty()).unwrap_or_default();
            };
            let (parts, body) = request.into_parts();
            let host = parts.headers.get("host").and_then(|h| h.to_str().ok()).unwrap_or("localhost").to_owned();
            let target = if parts.uri.scheme().is_some() { parts.uri.to_string() } else { format!("http://{host}{}", parts.uri) };
            let Ok(url) = reqwest::Url::parse(&target) else {
                return Response::builder().status(400).body(Body::empty()).unwrap_or_default();
            };
            let bytes = axum::body::to_bytes(body, crate::MAX_BODY_BYTES).await.unwrap_or_default();
            let body = if parts.method == Method::GET || parts.method == Method::HEAD { None } else { Some(bytes) };
            front.api(Incoming { method: parts.method, url, headers: parts.headers, peer: None, body }).await
        })
    })
}
