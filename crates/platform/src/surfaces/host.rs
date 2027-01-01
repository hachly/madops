// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use axum::response::Response;
use madops_base::Platform;
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::front::{Answer, Reply};
use madops_base::identity::APP_HOST_ORDER;
use madops_base::identity::crypto::sha256_hex;
use madops_base::seams::declared::platform::{PublicScript, ScriptHost, put_script_host};
use madops_base::shared::js::to_lower;
use regex::Regex;

use super::blocked_hosts;
use crate::util::migrator;

const SCRIPT_SECONDS: u32 = 300;
const MISSING_SECONDS: u32 = 60;
static ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$").expect("script id pattern"));

fn reply(seconds: u32) -> Reply {
    let mut reply = Reply::default();
    reply.header("content-type", "application/javascript; charset=utf-8");
    reply.header("cache-control", format!("public, max-age={seconds}"));
    reply.header("x-content-type-options", "nosniff");
    reply.header("access-control-allow-origin", "*");
    reply.header("cross-origin-resource-policy", "cross-origin");
    reply
}

fn missing() -> Answer {
    reply(MISSING_SECONDS).body(404, None, b"/* not found */\n".to_vec())
}

struct Host {
    platform: Platform,
    scheme: &'static str,
}

impl Host {
    async fn found(&self, script: &dyn PublicScript, file: &str) -> Result<Answer, Error> {
        let id = match file.strip_suffix(".js") {
            Some(stem) => to_lower(stem),
            None => String::new(),
        };
        if !ID.is_match(&id) {
            return Ok(missing());
        }
        let db = migrator(&self.platform).await?;
        let found = db
            .query(
                &format!("SELECT h.host FROM tenancy.public_tokens t
           JOIN public.sub_accounts s ON s.id = t.sub_account_id AND s.account_id = t.account_id AND s.deleted_at IS NULL
           JOIN identity.hosts h ON h.account_id = s.account_id AND h.brand_id = s.brand_id AND h.kind = 'app' AND h.removed_at IS NULL
          WHERE t.kind = $1 AND t.token_sha256 = $2
          ORDER BY {APP_HOST_ORDER} LIMIT 1"),
                &[Param::from(script.token_kind()), Param::from(sha256_hex(&id))],
            )
            .await?;
        let Some(host) = found.first().map(|r| r.string("host")) else { return Ok(missing()) };
        if !blocked_hosts(&db, std::slice::from_ref(&host)).await?.is_empty() {
            return Ok(missing());
        }
        Ok(reply(SCRIPT_SECONDS).body(200, None, script.source(&format!("{}://{host}", self.scheme), &id).into_bytes()))
    }
}

#[async_trait]
impl ScriptHost for Host {
    async fn serve(&self, script: &dyn PublicScript, file: &str) -> Response {
        match self.found(script, file).await {
            Ok(answer) => answer,
            Err(error) => {
                madops_base::front::log::report_error("script host", &error.to_string());
                Reply::default().body(500, Some("text/plain; charset=UTF-8"), b"Internal Server Error".to_vec())
            }
        }
    }
}

pub fn provide(platform: &Platform) {
    put_script_host(&platform.seams, Arc::new(Host { platform: platform.clone(), scheme: "https" }));
}
