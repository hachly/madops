// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use axum::http::Method;
use madops_base::Platform;
use madops_base::db::Param;
use madops_base::front::{Answer, Incoming, Reply};
use madops_base::js::node_base64;
use serde_json::Value;

use crate::deps::{hosts_of, migrator};
use crate::store::read_image_link;

fn plain(status: u16, text: &str) -> Answer {
    Reply::default().body(status, Some("text/plain;charset=UTF-8"), text.as_bytes().to_vec())
}

async fn fetch(platform: Platform, request: Incoming) -> Answer {
    if request.method != Method::GET {
        return plain(405, "Method not allowed");
    }
    match image(&platform, &request).await {
        Ok(Some(answer)) => answer,
        Ok(None) => plain(404, "Not found"),
        Err(error) => {
            madops_base::front::log::report_error("brands.images", &error.to_string());
            Reply::default().body(500, Some("text/plain; charset=UTF-8"), b"Internal Server Error".to_vec())
        }
    }
}

async fn image(platform: &Platform, request: &Incoming) -> Result<Option<Answer>, madops_base::error::Error> {
    let token = request.url.path().rsplit('/').next().unwrap_or_default();
    let hosts = hosts_of(platform)?;
    let Some((account, brand, which)) = read_image_link(&hosts.key, token) else { return Ok(None) };
    let column = if which == "logo" { "logo" } else { "favicon" };
    let row = migrator(platform)
        .await?
        .query_opt(
            &format!("SELECT {column} AS image FROM brand_settings WHERE account_id = $1 AND brand_id = $2 AND deleted_at IS NULL"),
            &[Param::from(account.as_str()), Param::from(brand.as_str())],
        )
        .await?;
    let image = row.map(|r| r.value("image")).unwrap_or(Value::Null);
    if image.is_null() {
        return Ok(None);
    }
    let content_type = image.get("contentType").and_then(Value::as_str).unwrap_or_default().to_owned();
    let bytes = node_base64(image.get("contentBase64").and_then(Value::as_str).unwrap_or_default());
    let mut reply = Reply::default();
    reply.header("content-type", content_type.clone());
    reply.header("x-content-type-options", "nosniff");
    reply.header("cache-control", "private, max-age=600");
    if content_type == "image/svg+xml" {
        reply.header("content-disposition", "attachment");
    }
    Ok(Some(reply.body(200, None, bytes)))
}

pub fn routes(platform: &Platform) -> axum::Router {
    let serving = platform.clone();
    madops_base::front::routes::routes(platform).on(Method::GET, "/brand-images/*", None, move |request: Incoming| fetch(serving.clone(), request)).done()
}
