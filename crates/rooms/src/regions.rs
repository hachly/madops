// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, Mutex};

use madops_base::clock::SharedClock;
use madops_base::front::http_client::{FetchOptions, fetch};
use madops_base::js::truthy;
use madops_base::shared::js::{trim, trim_start};
use madops_base::url::Url;
use madops_base::urls;
use serde_json::Value;
use tokio::sync::OnceCell;

pub fn http_url(url: &str) -> Option<Url> {
    match url.strip_prefix("ws") {
        Some(tail) => Url::parse(&format!("http{tail}")).ok(),
        None => Url::parse(url).ok(),
    }
}

pub fn same_host(left: &Url, right: &Url) -> bool {
    left.host() == right.host() && left.port() == right.port()
}

fn max_age(header: &str) -> i64 {
    let Some(age) = header
        .split(',')
        .find_map(|part| trim(part).to_ascii_lowercase().strip_prefix("max-age=").map(str::to_owned))
    else {
        return 0;
    };
    let seconds = trim_start(&age);
    let seconds = seconds.strip_prefix('+').unwrap_or(seconds);
    let end = seconds.bytes().take_while(u8::is_ascii_digit).count();
    seconds[..end].parse::<i64>().unwrap_or(0).saturating_mul(1000)
}

async fn discover(origin: &Url, authorization: &str) -> Option<(Vec<Url>, i64)> {
    let url = urls::join(origin, "/settings/regions").ok()?;
    let response = fetch(
        url.as_str(),
        FetchOptions {
            headers: vec![("Authorization".into(), authorization.to_owned())],
            timeout_ms: Some(2000),
            ..Default::default()
        },
    )
    .await
    .ok()?;
    if !(200..300).contains(&response.status) {
        return None;
    }
    let age = max_age(response.header("cache-control").unwrap_or_default());
    let body: Value = serde_json::from_str(&response.text()).ok()?;
    if body.is_null() {
        return None;
    }
    let mut origins = Vec::new();
    if !body["regions"].is_null() {
        for region in body["regions"].as_array()? {
            if region.is_null() {
                return None;
            }
            if truthy(&region["url"]) {
                let origin = http_url(region["url"].as_str()?)?.origin().ascii_serialization();
                if let Ok(url) = Url::parse(&origin) {
                    origins.push(url);
                }
            }
        }
    }
    Some((origins, age))
}

#[derive(Default)]
pub struct Regions(Mutex<Cache>);

#[derive(Default)]
struct Cache {
    origins: Vec<Url>,
    expires: Option<i64>,
    fetching: Option<Arc<OnceCell<Vec<Url>>>>,
}

impl Regions {
    pub async fn get(&self, origin: &Url, authorization: &str, clock: &SharedClock) -> Vec<Url> {
        let cache = || self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let pending = {
            let mut state = cache();
            if state.expires.is_some_and(|until| clock.now() < until) {
                return state.origins.clone();
            }
            state.fetching.get_or_insert_with(Default::default).clone()
        };
        pending
            .get_or_init(|| async {
                let discovered = discover(origin, authorization).await;
                let mut state = cache();
                state.fetching = None;
                let Some((origins, age)) = discovered else {
                    return state.origins.clone();
                };
                if age > 0 {
                    state.expires = Some(clock.now().saturating_add(age));
                    state.origins = origins.clone();
                }
                origins
            })
            .await
            .clone()
    }
}
