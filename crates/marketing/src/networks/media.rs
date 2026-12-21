// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use madops_base::seams::code_runtime::Network;
use regex::Regex;

use super::http::{Call, CallError, Method, TroubleKind, fetch_once, trouble};

pub const READ_PART: usize = 16 * 1024 * 1024;
pub const WHOLE_MAX: usize = 2 * READ_PART;

static OVER_THE: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)over the").expect("over the"));
static TOTAL: LazyLock<Regex> = LazyLock::new(|| Regex::new("/([0-9]+)$").expect("total"));

#[derive(Clone)]
pub struct MediaFile {
    pub url: String,
    pub total: usize,
    pub content_type: String,
    pub whole: Option<Arc<Vec<u8>>>,
}

pub struct Whole {
    pub bytes: Vec<u8>,
    pub content_type: String,
}

#[derive(Clone)]
pub struct MediaReader {
    network: Arc<dyn Network>,
    whole_max: usize,
}

fn mb(bytes: usize) -> String {
    madops_base::json::js_number((bytes as f64 / 1024.0 / 1024.0).round())
}

pub fn media_reader(network: Arc<dyn Network>, whole_max: Option<usize>) -> MediaReader {
    MediaReader { network, whole_max: whole_max.unwrap_or(WHOLE_MAX) }
}

fn ranged(url: &str, range: String, max_bytes: usize) -> Call {
    let mut c = Call::new(Method::Get, url);
    c.headers = vec![("range".into(), range), ("accept".into(), "*/*".into())];
    c.max_bytes = Some(max_bytes);
    c.timeout_ms = Some(120_000);
    c
}

impl MediaReader {
    async fn measure_capped(&self, url: &str, what: &str, cap: usize) -> Result<MediaFile, CallError> {
        let answer = match fetch_once(&self.network, ranged(url, "bytes=0-0".into(), cap.min(self.whole_max))).await {
            Ok(answer) => answer,
            Err(CallError::Unreached(unreached)) if OVER_THE.is_match(&unreached.message) => {
                if cap < self.whole_max {
                    return Err(trouble(TroubleKind::Refused, format!("{what} holds a file larger than {} MB.", mb(cap))));
                }
                return Err(trouble(
                    TroubleKind::Refused,
                    format!("{what} sends the whole file at once rather than in parts, and it is larger than {} MB: put it in the media library, which serves it in parts, or use a host that does.", mb(self.whole_max)),
                ));
            }
            Err(error) => return Err(error),
        };
        let content_type = answer.headers.get("content-type").cloned().unwrap_or_else(|| "application/octet-stream".into());
        if answer.status == 206 {
            let range = answer.headers.get("content-range").cloned().unwrap_or_default();
            let total = TOTAL.captures(&range).and_then(|m| m[1].parse::<f64>().ok()).filter(|t| t.is_finite() && *t > 0.0);
            let Some(total) = total else { return Err(trouble(TroubleKind::Refused, format!("{what} did not say how large the file is."))) };
            return Ok(MediaFile { url: url.to_owned(), total: total as usize, content_type, whole: None });
        }
        if answer.status == 200 {
            if answer.bytes.is_empty() {
                return Err(trouble(TroubleKind::Refused, format!("{what} answered with nothing.")));
            }
            return Ok(MediaFile { url: url.to_owned(), total: answer.bytes.len(), content_type, whole: Some(Arc::new(answer.bytes)) });
        }
        Err(trouble(if answer.status >= 500 { TroubleKind::Unavailable } else { TroubleKind::Refused }, format!("{what} answered {}.", answer.status)))
    }

    pub async fn measure(&self, url: &str, what: Option<&str>) -> Result<MediaFile, CallError> {
        self.measure_capped(url, what.unwrap_or("The video's address"), self.whole_max).await
    }

    pub async fn part(&self, file: &MediaFile, from: usize, to: usize) -> Result<Vec<u8>, CallError> {
        if let Some(whole) = &file.whole {
            let end = to.min(whole.len());
            return Ok(whole.get(from.min(end)..end).map(<[u8]>::to_vec).unwrap_or_default());
        }
        let answer = fetch_once(&self.network, ranged(&file.url, format!("bytes={from}-{}", to.saturating_sub(1)), READ_PART + 1024)).await?;
        if answer.status != 206 || answer.bytes.len() != to - from {
            return Err(trouble(TroubleKind::Unavailable, "The media's address did not send the part asked for."));
        }
        Ok(answer.bytes)
    }

    pub async fn into(&self, file: &MediaFile, target: &mut [u8], offset: usize) -> Result<(), CallError> {
        if offset + file.total > target.len() {
            return Err(super::http::plain("The file does not fit where it is put."));
        }
        let mut at = 0;
        while at < file.total {
            let got = self.part(file, at, file.total.min(at + READ_PART)).await?;
            target[offset + at..offset + at + got.len()].copy_from_slice(&got);
            at += READ_PART;
        }
        Ok(())
    }

    pub async fn whole(&self, url: &str, max: usize, what: Option<&str>) -> Result<Whole, CallError> {
        let what = what.unwrap_or("The media's address");
        let file = self.measure_capped(url, what, max).await?;
        if file.total > max {
            return Err(trouble(TroubleKind::Refused, format!("{what} holds a file larger than {} MB.", mb(max))));
        }
        if let Some(whole) = &file.whole {
            return Ok(Whole { bytes: whole.as_ref().clone(), content_type: file.content_type });
        }
        let mut bytes = vec![0u8; file.total];
        self.into(&file, &mut bytes, 0).await?;
        Ok(Whole { bytes, content_type: file.content_type })
    }
}
