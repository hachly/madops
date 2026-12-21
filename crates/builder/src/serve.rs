// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use axum::http::Method;
use madops_base::Platform;
use madops_base::db::Database;
use madops_base::error::Error;
use madops_base::front::{Answer, Incoming, Reply, hosts::LiveHosts, routes::routes, start::url_host};
use madops_base::identity::{crypto::sha256_hex, request::js_host};
use madops_base::json::iso_ms;
use madops_base::params;

use crate::SitesDomain;
use crate::render::Previews;

fn missing() -> Answer {
    let mut reply = Reply::default();
    reply.header("cache-control", "no-store");
    reply.header("x-content-type-options", "nosniff");
    reply.body(404, Some("text/plain; charset=utf-8"), b"Not found.".to_vec())
}

fn failed(error: Error) -> Answer {
    eprintln!("{error}");
    Reply::default().body(500, Some("text/plain; charset=UTF-8"), b"Internal Server Error".to_vec())
}

async fn preview(request: Incoming, database: Database, previews: Arc<Previews>, host: String) -> Result<Answer, Error> {
    if js_host(&request.url) != host {
        return Ok(missing());
    }
    let Some(token) =
        request.url.path().strip_prefix("/p/").filter(|t| t.len() == 43 && t.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
    else {
        return Ok(missing());
    };
    let db = Database::borrow(&database.migrator).await?;
    let found = db.query_opt("SELECT content_type, body FROM builder_previews WHERE token_hash = $1 AND expires_at > $2 AND tenancy.sub_account_live(account_id, sub_account_id)",
        params![sha256_hex(token), iso_ms(previews.clock.now())]).await?;
    let Some(row) = found else { return Ok(missing()) };
    let mut reply = Reply::default();
    reply.header("content-type", row.string("content_type"));
    reply.header("content-security-policy", "sandbox; default-src 'none'; img-src https: http: data:; style-src 'unsafe-inline'; font-src https: data:");
    reply.header("x-robots-tag", "noindex, nofollow");
    reply.header("cache-control", "private, no-store");
    reply.header("referrer-policy", "no-referrer");
    reply.header("x-content-type-options", "nosniff");
    Ok(if request.method == Method::HEAD { reply.empty(200) } else { reply.body(200, None, row.inner().get("body")) })
}

pub struct Sites {
    pub database: Database,
    pub domain: Arc<SitesDomain>,
}

impl Sites {
    fn key(&self, host: &str) -> Option<String> {
        let name = host.to_lowercase();
        let key = name.split(':').next()?.strip_suffix(&self.domain.0)?.strip_suffix('.')?;
        ((8..=40).contains(&key.len()) && key.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())).then(|| key.to_owned())
    }

    async fn fetch(&self, request: Incoming) -> Result<Answer, Error> {
        let Some(key) = self.key(&js_host(&request.url)) else { return Ok(missing()) };
        let path = match request.url.path() {
            "/" => "index.html",
            path => path.strip_prefix('/').unwrap_or(path),
        };
        let db = Database::borrow(&self.database.migrator).await?;
        let found = db
            .query_opt(
                "SELECT b.files FROM builder_projects p
           JOIN builder_builds b ON b.sub_account_id = p.sub_account_id AND b.account_id = p.account_id AND b.id = (p.live->>'buildId')::uuid
           WHERE p.site_key = $1 AND p.deleted_at IS NULL AND p.live IS NOT NULL AND tenancy.sub_account_live(p.account_id, p.sub_account_id)",
                params![key],
            )
            .await?;
        let Some(files) = found.map(|row| row.value("files")) else { return Ok(missing()) };
        let file = &files[path];
        let Some(body) = file["body"].as_str() else { return Ok(missing()) };
        let mut reply = Reply::default();
        reply.header("content-type", file["contentType"].as_str().unwrap_or_default());
        reply.header("cache-control", "no-cache");
        reply.header("x-content-type-options", "nosniff");
        reply.header("referrer-policy", "strict-origin-when-cross-origin");
        Ok(if request.method == Method::HEAD { reply.empty(200) } else { reply.body(200, None, body.as_bytes().to_vec()) })
    }
}

#[async_trait]
impl LiveHosts for Sites {
    async fn live(&self, name: &str) -> Result<bool, Error> {
        let Some(key) = self.key(name) else { return Ok(false) };
        let db = Database::borrow(&self.database.migrator).await?;
        let live = db.query_opt("SELECT 1 FROM builder_projects WHERE site_key = $1 AND deleted_at IS NULL AND live IS NOT NULL AND tenancy.sub_account_live(account_id, sub_account_id)",
            params![key]).await?;
        Ok(live.is_some())
    }
}

pub fn hosts(platform: &Platform) -> axum::Router {
    let previews = platform.seams.get::<Previews>().expect("builder preview origin");
    let host = url_host(&previews.origin).expect("builder preview host");
    let test = host.clone();
    let database = platform.database.clone();
    let sites = platform.seams.get::<Sites>().expect("builder sites domain");
    let matches = sites.clone();
    routes(platform)
        .on(Method::GET, "*", Some(Arc::new(move |given| given == test)), move |request| {
            let response = preview(request, database.clone(), previews.clone(), host.clone());
            async move { response.await.unwrap_or_else(failed) }
        })
        .on(Method::GET, "*", Some(Arc::new(move |given| matches.key(given).is_some())), move |request| {
            let sites = sites.clone();
            async move { sites.fetch(request).await.unwrap_or_else(failed) }
        })
        .done()
}
