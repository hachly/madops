// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures::future::BoxFuture;
use madops_base_core::error::Error;
use serde_json::Value;

#[async_trait]
pub trait JournalStore: Send + Sync {
    fn name(&self) -> String;
    async fn put_once(&self, name: &str, body: &str) -> Result<(), Error>;
    async fn list(&self, prefix: &str) -> Result<Vec<String>, Error>;
    async fn get(&self, name: &str) -> Result<Option<String>, Error>;
}

pub type TokenSource = Arc<dyn Fn() -> BoxFuture<'static, Result<String, Error>> + Send + Sync>;

const METADATA_TOKEN: &str = "http://metadata.google.internal/computeMetadata/v1/instance/service-accounts/default/token";

pub fn metadata_token() -> TokenSource {
    let held: Arc<Mutex<Option<(String, Instant)>>> = Arc::new(Mutex::new(None));
    let client = reqwest::Client::new();
    Arc::new(move || {
        let held = held.clone();
        let client = client.clone();
        Box::pin(async move {
            let now = Instant::now();
            if let Some((value, until)) = held.lock().unwrap_or_else(PoisonError::into_inner).clone() {
                if until > now {
                    return Ok(value);
                }
            }
            let answer = client.get(METADATA_TOKEN).header("metadata-flavor", "Google").timeout(Duration::from_millis(5_000)).send().await.map_err(|e| Error::other(e.to_string()))?;
            if !answer.status().is_success() {
                return Err(Error::other(format!("the metadata server gave no token ({})", answer.status().as_u16())));
            }
            let token: Value = answer.json().await.map_err(|e| Error::other(e.to_string()))?;
            let Some(value) = token.get("access_token").and_then(Value::as_str).map(str::to_owned) else { return Err(Error::other("the metadata server gave no token")) };
            let expires = token.get("expires_in").and_then(Value::as_f64).unwrap_or(300.0);
            let until = now + Duration::from_secs_f64((expires - 60.0).max(0.0));
            *held.lock().unwrap_or_else(PoisonError::into_inner) = Some((value.clone(), until));
            Ok(value)
        })
    })
}

pub(crate) fn encode_uri_component(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

struct Gcs {
    bucket: String,
    name: String,
    token: TokenSource,
    timeout: Duration,
    client: reqwest::Client,
}

impl Gcs {
    async fn call(&self, request: reqwest::RequestBuilder) -> Result<reqwest::Response, Error> {
        let token = (self.token)().await?;
        request.header("authorization", format!("Bearer {token}")).timeout(self.timeout).send().await.map_err(|e| Error::other(e.to_string()))
    }
}

#[async_trait]
impl JournalStore for Gcs {
    fn name(&self) -> String {
        self.name.clone()
    }

    async fn put_once(&self, name: &str, body: &str) -> Result<(), Error> {
        let url = format!("https://storage.googleapis.com/upload/storage/v1/b/{}/o?uploadType=media&name={}&ifGenerationMatch=0", encode_uri_component(&self.bucket), encode_uri_component(name));
        let answer = self.call(self.client.post(url).header("content-type", "application/json").body(body.to_owned())).await?;
        let status = answer.status().as_u16();
        if answer.status().is_success() || status == 412 {
            return Ok(());
        }
        let text = answer.text().await.unwrap_or_default();
        let cut = String::from_utf16_lossy(&text.encode_utf16().take(200).collect::<Vec<u16>>());
        Err(Error::other(format!("{} answered {status} storing {name}: {cut}", self.bucket)))
    }

    async fn list(&self, prefix: &str) -> Result<Vec<String>, Error> {
        let mut names = Vec::new();
        let mut page: Option<String> = None;
        loop {
            let mut url = format!("https://storage.googleapis.com/storage/v1/b/{}/o?prefix={}&fields=items(name),nextPageToken", encode_uri_component(&self.bucket), encode_uri_component(prefix));
            if let Some(token) = page.as_ref().filter(|t| !t.is_empty()) {
                url.push_str(&format!("&pageToken={}", encode_uri_component(token)));
            }
            let answer = self.call(self.client.get(url)).await?;
            if !answer.status().is_success() {
                return Err(Error::other(format!("{} answered {} listing {prefix}", self.bucket, answer.status().as_u16())));
            }
            let listed: Value = answer.json().await.map_err(|e| Error::other(e.to_string()))?;
            for item in listed.get("items").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default() {
                if let Some(name) = item.get("name").and_then(Value::as_str) {
                    names.push(name.to_owned());
                }
            }
            page = listed.get("nextPageToken").and_then(Value::as_str).map(str::to_owned);
            if page.as_ref().is_none_or(String::is_empty) {
                break;
            }
        }
        names.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
        Ok(names)
    }

    async fn get(&self, name: &str) -> Result<Option<String>, Error> {
        let url = format!("https://storage.googleapis.com/storage/v1/b/{}/o/{}?alt=media", encode_uri_component(&self.bucket), encode_uri_component(name));
        let answer = self.call(self.client.get(url)).await?;
        if answer.status().as_u16() == 404 {
            return Ok(None);
        }
        if !answer.status().is_success() {
            return Err(Error::other(format!("{} answered {} reading {name}", self.bucket, answer.status().as_u16())));
        }
        answer.text().await.map(Some).map_err(|e| Error::other(e.to_string()))
    }
}

pub fn gcs_journal_store(bucket: &str, token: TokenSource, timeout_ms: Option<u64>, name: Option<&str>) -> Arc<dyn JournalStore> {
    Arc::new(Gcs {
        bucket: bucket.to_owned(),
        name: name.unwrap_or(bucket).to_owned(),
        token,
        timeout: Duration::from_millis(timeout_ms.unwrap_or(5_000)),
        client: reqwest::Client::new(),
    })
}

pub struct MemoryJournalStore {
    name: String,
    pub objects: Mutex<BTreeMap<String, String>>,
}

pub fn memory_journal_store(name: Option<&str>) -> Arc<MemoryJournalStore> {
    Arc::new(MemoryJournalStore { name: name.unwrap_or("memory").to_owned(), objects: Mutex::new(BTreeMap::new()) })
}

#[async_trait]
impl JournalStore for MemoryJournalStore {
    fn name(&self) -> String {
        self.name.clone()
    }

    async fn put_once(&self, name: &str, body: &str) -> Result<(), Error> {
        self.objects.lock().unwrap_or_else(PoisonError::into_inner).entry(name.to_owned()).or_insert_with(|| body.to_owned());
        Ok(())
    }

    async fn list(&self, prefix: &str) -> Result<Vec<String>, Error> {
        let mut names: Vec<String> = self.objects.lock().unwrap_or_else(PoisonError::into_inner).keys().filter(|k| k.starts_with(prefix)).cloned().collect();
        names.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
        Ok(names)
    }

    async fn get(&self, name: &str) -> Result<Option<String>, Error> {
        Ok(self.objects.lock().unwrap_or_else(PoisonError::into_inner).get(name).cloned())
    }
}
