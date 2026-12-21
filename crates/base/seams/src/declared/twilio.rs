// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use hmac::{Hmac, KeyInit, Mac};
use madops_base_core::error::Error;
use madops_base_core::seams::Seams;
use regex::Regex;
use sha2::Sha256;

pub fn number_secret(key: &[u8], number: &str) -> String {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(key).expect("HMAC takes a key of any length");
    mac.update(format!("twilio-number\u{0}{number}").as_bytes());
    mac.finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedFile {
    pub content_type: String,
    pub content: Vec<u8>,
}

#[async_trait]
pub trait CarrierMedia: Send + Sync {
    async fn put_media(&self, content_type: &str, content: &[u8]) -> Result<String, Error>;
    async fn media(&self, token: &str) -> Result<Option<StagedFile>, Error>;
}

pub fn put_carrier_media(seams: &Seams, media: Arc<dyn CarrierMedia>) {
    seams.put::<dyn CarrierMedia>(media);
}

pub fn require_carrier_media(seams: &Seams) -> Result<Arc<dyn CarrierMedia>, Error> {
    seams.find::<dyn CarrierMedia>().ok_or_else(|| Error::other("No carrier media store is registered: the twilio crate provides it"))
}

static SHOWN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(image/(jpeg|jpg|png|gif|bmp|tiff|heic|heif|webp)|video/[a-z0-9.-]+|audio/[a-z0-9.-]+|application/pdf|text/(vcard|x-vcard))$").expect("the shown pattern compiles"));

pub fn staged_media(file: Option<StagedFile>) -> Response {
    let mut response = match file {
        None => {
            let mut response = Response::new(Body::empty());
            *response.status_mut() = StatusCode::NOT_FOUND;
            response
        }
        Some(file) => {
            let kind = madops_base_schema::js_trim(file.content_type.split(';').next().unwrap_or_default()).to_lowercase();
            let shown = SHOWN.is_match(&kind);
            let written = if file.content_type.contains(',') { kind.clone() } else { file.content_type.clone() };
            let mut response = Response::new(Body::from(file.content));
            let headers = response.headers_mut();
            let content_type = if shown { written } else { "application/octet-stream".to_owned() };
            if let Ok(value) = HeaderValue::from_str(content_type.trim_matches([' ', '\t', '\n', '\r'])) {
                headers.insert(header::CONTENT_TYPE, value);
            }
            if !shown {
                headers.insert(header::CONTENT_DISPOSITION, HeaderValue::from_static("attachment"));
            }
            response
        }
    };
    let headers = response.headers_mut();
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'none'; sandbox"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-store"));
    headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    response
}
