// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Response, StatusCode};
use madops_base::Platform;
use madops_base::front::paths::decode_uri_component;
use madops_base::front::{Answer, Incoming};

use super::cdn::CdnSigner;
use super::storage::VideoStore;

fn type_of(key: &str) -> &'static str {
    let base = key.rsplit('/').next().unwrap_or(key);
    let ext = match base.rfind('.') {
        Some(0) | None => "",
        Some(i) => &base[i..],
    };
    match ext {
        ".m3u8" => "application/vnd.apple.mpegurl",
        ".ts" => "video/mp2t",
        ".m4s" => "video/iso.segment",
        ".mp4" => "video/mp4",
        ".jpg" => "image/jpeg",
        ".vtt" => "text/vtt",
        _ => "application/octet-stream",
    }
}

fn plain(status: StatusCode, text: &'static str) -> Answer {
    Response::builder().status(status).header("content-type", "text/plain;charset=UTF-8").body(Body::from(text)).unwrap_or_default()
}

#[derive(Clone)]
pub struct MediaServer {
    pub store: Arc<dyn VideoStore>,
    pub signer: Arc<CdnSigner>,
    pub platform: Platform,
}

impl MediaServer {
    pub fn host(&self) -> String {
        self.signer.host.clone()
    }

    pub async fn fetch(&self, request: Incoming) -> Answer {
        if request.method != Method::GET && request.method != Method::HEAD {
            return plain(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed");
        }
        if !self.signer.verify(&request, self.platform.now()) {
            return plain(StatusCode::FORBIDDEN, "Forbidden");
        }
        let key = decode_uri_component(request.url.path().trim_start_matches('/'));
        if key.split('/').any(|p| p == "..") {
            return plain(StatusCode::FORBIDDEN, "Forbidden");
        }
        let body = match self.store.get(&key).await {
            Ok(Some(body)) => body,
            Ok(None) => return plain(StatusCode::NOT_FOUND, "Not found"),
            Err(_) => return plain(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error"),
        };
        let size = body.len();
        let content = if request.method == Method::HEAD { Body::empty() } else { Body::from(body) };
        let mut builder = Response::builder()
            .status(StatusCode::OK)
            .header("content-type", type_of(&key))
            .header("cache-control", "private, max-age=60")
            .header("x-content-type-options", "nosniff")
            .header("access-control-allow-origin", "*");
        if request.method != Method::HEAD {
            builder = builder.header("content-length", size);
        }
        builder.body(content).unwrap_or_default()
    }
}
