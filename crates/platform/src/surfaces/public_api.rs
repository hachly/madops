// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use axum::body::{Body, Bytes};
use axum::http::Method;
use futures::stream;
use madops_base::Platform;
use madops_base::error::Error;
use madops_base::front::compression::GzipEnd;
use madops_base::front::hosts::{NOT_WEB_HOST_MS, WEB_HOST_MS};
use madops_base::front::log::report_error;
use madops_base::front::routes::{AsyncHostTest, routes as route_table};
use madops_base::front::web::takes_gzip;
use madops_base::front::{Answer, Incoming, Reply};
use madops_base::identity::crypto::sha256_hex;
use madops_base::identity::{ProxyTrust, request_origin};
use madops_base::json::stringify;
use madops_base::kit::open_to_apps;
use madops_base::params;
use serde_json::Value;
use tokio::sync::OnceCell;

use super::openapi::{Asked, Edition, document, within_a_scope};
use crate::keys::API_VERSION;
use crate::util::migrator;

const FILES: [(&str, Edition); 2] = [("/openapi.json", Edition::V31), ("/openapi-3.0.json", Edition::V30)];
const BRAND: &str = "\u{e000}";
const HOST: &str = "\u{e001}";
const HOSTS_KEPT: usize = 10_000;

#[derive(Clone)]
struct Here {
    brand: String,
    host: String,
}

struct Made {
    start: String,
    end: Bytes,
    gzip: GzipEnd,
    tag: String,
}

struct PublicApi {
    platform: Platform,
    made: [OnceCell<Made>; 2],
    hosts: Mutex<HashMap<String, (i64, Option<Here>)>>,
}

fn make(platform: &Platform, edition: Edition) -> Result<Made, Error> {
    let mut tools: Vec<_> = platform.catalogue().into_iter().filter(|tool| open_to_apps(tool) && within_a_scope(tool)).collect();
    tools.sort_by_key(|tool| tool.name);
    let text = stringify(&document(&Asked { tools: &tools, brand: BRAND, host: HOST, version: API_VERSION, edition, approvals: false }));
    let split = text.rfind([BRAND, HOST].map(|mark| mark.chars().next().unwrap_or_default())).map_or(0, |at| at + BRAND.len());
    let (start, end) = text.split_at(split);
    let gzip = GzipEnd::new(end.as_bytes()).map_err(|error| Error::other(error.to_string()))?;
    Ok(Made { start: start.to_owned(), end: Bytes::copy_from_slice(end.as_bytes()), gzip, tag: sha256_hex(&text)[..16].to_owned() })
}

fn in_json(text: &str) -> String {
    let quoted = stringify(&Value::String(text.to_owned()));
    quoted[1..quoted.len() - 1].to_owned()
}

impl PublicApi {
    async fn read(&self, host: &str) -> Result<Option<Here>, Error> {
        let main = self.platform.settings().ok().and_then(|settings| settings.app_hosts.first().map(|host| host.trim().to_lowercase())).unwrap_or_default();
        let found = migrator(&self.platform)
            .await?
            .query_opt(
                "SELECT b.name, EXISTS (SELECT 1 FROM identity.host_brand($2) m WHERE m.kind = 'app' AND m.account_id = h.account_id AND m.brand_id = h.brand_id) AS own
                   FROM identity.host_brand($1) h JOIN public.brands b ON b.account_id = h.account_id AND b.id = h.brand_id WHERE h.kind = 'app' LIMIT 1",
                params![host, main.as_str()],
            )
            .await?;
        Ok(found.map(|row| Here { brand: row.string("name"), host: if row.bool("own") == Some(true) { main } else { host.to_owned() } }))
    }

    async fn here(&self, host: &str) -> Option<Here> {
        let host = host.to_lowercase();
        let now = self.platform.now();
        if let Some((at, here)) = self.hosts.lock().unwrap_or_else(PoisonError::into_inner).get(&host)
            && now - at < if here.is_some() { WEB_HOST_MS } else { NOT_WEB_HOST_MS }
        {
            return here.clone();
        }
        let here = self.read(&host).await.inspect_err(|error| report_error("platform.public-api", &error.to_string())).ok()?;
        let mut hosts = self.hosts.lock().unwrap_or_else(PoisonError::into_inner);
        if hosts.len() >= HOSTS_KEPT {
            hosts.clear();
        }
        hosts.insert(host, (now, here.clone()));
        here
    }

    async fn made(&self, at: usize) -> Result<&Made, Error> {
        self.made[at]
            .get_or_try_init(|| async {
                let platform = self.platform.clone();
                tokio::task::spawn_blocking(move || make(&platform, FILES[at].1)).await.map_err(|error| Error::other(error.to_string()))?
            })
            .await
    }

    async fn answer(&self, request: &Incoming, at: usize) -> Result<Answer, Error> {
        let trust = self.platform.seams.find::<ProxyTrust>();
        let host = trust.and_then(|trust| request_origin(request, &trust)).map(|origin| origin.host).unwrap_or_default();
        let Some(here) = self.here(&host).await else { return Ok(Reply::default().empty(404)) };
        let made = self.made(at).await?;
        let start = made.start.replace(BRAND, &in_json(&here.brand)).replace(HOST, &in_json(&here.host));
        let tag = format!("W/\"{}-{}\"", made.tag, &sha256_hex(&start)[..16]);
        let mut reply = Reply::default();
        for (name, value) in [("access-control-allow-origin", "*"), ("cache-control", "public, max-age=300"), ("etag", &tag), ("vary", "Accept-Encoding"), ("x-content-type-options", "nosniff")] {
            reply.header(name, value);
        }
        if request.header("if-none-match").is_some_and(|held| held.split(',').any(|one| one.trim() == tag)) {
            return Ok(reply.empty(304));
        }
        reply.header("content-type", "application/json");
        let parts = if request.header("accept-encoding").is_some_and(|accept| takes_gzip(&accept)) {
            reply.header("content-encoding", "gzip");
            made.gzip.after(start.as_bytes()).to_vec()
        } else {
            vec![Bytes::from(start), made.end.clone()]
        };
        reply.header("content-length", parts.iter().map(Bytes::len).sum::<usize>().to_string());
        Ok(reply.empty(200).map(|_| Body::from_stream(stream::iter(parts.into_iter().map(Ok::<_, std::convert::Infallible>)))))
    }
}

pub fn routes(platform: &Platform) -> axum::Router {
    let api = Arc::new(PublicApi { platform: platform.clone(), made: Default::default(), hosts: Mutex::default() });
    let mut table = route_table(platform);
    for (at, (path, _)) in FILES.into_iter().enumerate() {
        let (asked, api) = (api.clone(), api.clone());
        let ours: AsyncHostTest = Arc::new(move |host| {
            let api = asked.clone();
            Box::pin(async move { api.here(&host).await.is_some() })
        });
        table = table.on_dynamic_host(Method::GET, path, ours, move |request| {
            let api = api.clone();
            async move {
                api.answer(&request, at).await.unwrap_or_else(|error| {
                    report_error("platform.public-api", &error.to_string());
                    Reply::default().empty(500)
                })
            }
        });
    }
    table.done()
}
