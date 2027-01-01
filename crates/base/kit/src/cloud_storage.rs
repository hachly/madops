// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::time::Duration;

use madops_base_core::error::Error;
use serde_json::Value;

use crate::journal::encode_uri_component;
use crate::journal::{TokenSource, metadata_token};

pub const CLOUD_STORAGE_ORIGIN: &str = "https://storage.googleapis.com";
pub const CLOUD_STORAGE_TIMEOUT_MS: u64 = 120_000;

#[derive(Clone)]
pub struct CloudStorage {
    bucket: String,
    origin: String,
    token: TokenSource,
    timeout: Duration,
    client: reqwest::Client,
}

fn failed(error: &reqwest::Error) -> Error {
    Error::other(if error.is_timeout() { "The operation was aborted due to timeout" } else { "fetch failed" })
}

impl CloudStorage {
    pub fn new(bucket: &str) -> Self {
        Self::with(bucket, metadata_token(), None, None)
    }

    pub fn with(bucket: &str, token: TokenSource, timeout_ms: Option<u64>, origin: Option<&str>) -> Self {
        Self {
            bucket: encode_uri_component(bucket),
            origin: origin.unwrap_or(CLOUD_STORAGE_ORIGIN).trim_end_matches('/').to_owned(),
            token,
            timeout: Duration::from_millis(timeout_ms.unwrap_or(CLOUD_STORAGE_TIMEOUT_MS)),
            client: reqwest::Client::new(),
        }
    }

    async fn bearer(&self) -> Result<String, Error> {
        let token = (self.token)().await?;
        if token.is_empty() {
            return Err(Error::other("no access token for Cloud Storage"));
        }
        Ok(format!("Bearer {token}"))
    }

    async fn send(&self, request: reqwest::RequestBuilder) -> Result<reqwest::Response, Error> {
        madops_base_core::outside::leave().await;
        let bearer = self.bearer().await?;
        request.header("authorization", bearer).timeout(self.timeout).send().await.map_err(|e| failed(&e))
    }

    pub async fn put(&self, key: &str, content: &[u8], content_type: &str) -> Result<(), Error> {
        let url = format!("{}/upload/storage/v1/b/{}/o?uploadType=media&name={}", self.origin, self.bucket, encode_uri_component(key));
        let bearer = self.bearer().await?;
        let answer = self
            .client
            .post(url)
            .header("authorization", bearer)
            .header("content-type", content_type)
            .body(content.to_vec())
            .timeout(self.timeout)
            .send()
            .await
            .map_err(|e| failed(&e))?;
        if !answer.status().is_success() {
            return Err(Error::other(format!("Cloud Storage refused {key}: {}", answer.status().as_u16())));
        }
        Ok(())
    }

    pub async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, Error> {
        let url = format!("{}/storage/v1/b/{}/o/{}?alt=media", self.origin, self.bucket, encode_uri_component(key));
        let answer = self.send(self.client.get(url)).await?;
        let status = answer.status().as_u16();
        if status == 404 {
            return Ok(None);
        }
        if !answer.status().is_success() {
            return Err(Error::other(format!("Cloud Storage refused {key}: {status}")));
        }
        Ok(Some(answer.bytes().await.map_err(|e| failed(&e))?.to_vec()))
    }

    pub async fn list(&self, prefix: &str) -> Result<Vec<(String, u64)>, Error> {
        let mut found = Vec::new();
        let mut page_token: Option<String> = None;
        loop {
            let next = page_token.as_deref().map_or_else(String::new, |token| format!("&pageToken={}", encode_uri_component(token)));
            let url = format!("{}/storage/v1/b/{}/o?prefix={}&fields=items(name,size),nextPageToken{next}", self.origin, self.bucket, encode_uri_component(prefix));
            let list = self.send(self.client.get(url)).await?;
            if !list.status().is_success() {
                return Err(Error::other(format!("Cloud Storage refused to list {prefix}: {}", list.status().as_u16())));
            }
            let bytes = list.bytes().await.map_err(|e| failed(&e))?;
            let page: Value = serde_json::from_slice(&bytes).map_err(|e| Error::other(e.to_string()))?;
            for item in page.get("items").and_then(Value::as_array).into_iter().flatten() {
                if let Some(name) = item.get("name").and_then(Value::as_str) {
                    found.push((name.to_owned(), item.get("size").and_then(Value::as_str).and_then(|size| size.parse().ok()).unwrap_or(0)));
                }
            }
            page_token = page.get("nextPageToken").and_then(Value::as_str).filter(|token| !token.is_empty()).map(str::to_owned);
            if page_token.is_none() {
                return Ok(found);
            }
        }
    }

    pub async fn remove(&self, prefix: &str) -> Result<(), Error> {
        for (name, _) in self.list(prefix).await? {
            let url = format!("{}/storage/v1/b/{}/o/{}", self.origin, self.bucket, encode_uri_component(&name));
            let gone = self.send(self.client.delete(url)).await?;
            let status = gone.status().as_u16();
            if !gone.status().is_success() && status != 404 {
                return Err(Error::other(format!("Cloud Storage refused to delete {name}: {status}")));
            }
        }
        Ok(())
    }
}
