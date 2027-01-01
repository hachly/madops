// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod catalog;
mod feeds;
mod frames;
mod help;
mod host;
mod later;
mod live;
mod openapi;
mod openapi_areas;
mod public_api;
mod script_keys;
mod scripts;
mod search;
mod templates;

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};

use base64::Engine;
use madops_base::context::Ctx;
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::record::{db_of, one};
use madops_base::shared::js::to_lower;
use madops_base::tool::VisitorEntry;
use madops_base::{Module, Platform};
use regex::Regex;

use crate::util::js_trim;

pub(crate) use scripts::{SCRIPT, may_put_back};

static SCHEME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9+.-]*://").expect("scheme pattern"));
static TAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new("[/?#][^\n\r\u{2028}\u{2029}]*$").expect("tail pattern"));
static PORT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r":[0-9]+$").expect("port pattern"));
static DOT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\.$").expect("dot pattern"));

pub fn host_of(value: &str) -> String {
    let lower = to_lower(js_trim(value));
    let host = SCHEME.replace(&lower, "");
    let host = TAIL.replace(&host, "");
    let host = PORT.replace(&host, "");
    DOT.replace(&host, "").into_owned()
}

pub async fn blocked_hosts(migrator: &Db, hosts: &[String]) -> Result<BTreeMap<String, String>, Error> {
    let mut wanted: Vec<String> = Vec::new();
    for host in hosts.iter().map(|h| host_of(h)) {
        if !wanted.contains(&host) {
            wanted.push(host);
        }
    }
    wanted.retain(|h| !h.is_empty());
    if wanted.is_empty() {
        return Ok(BTreeMap::new());
    }
    let found = migrator
        .query(
            "SELECT h AS host, b.host AS blocked FROM unnest($1::text[]) h
       JOIN public.platform_script_host_blocks b ON h = b.host OR right(h, length(b.host) + 1) = '.' || b.host",
            &[Param::array(&wanted)],
        )
        .await?;
    Ok(found.iter().map(|r| (r.string("host"), r.string("blocked"))).collect())
}

pub(crate) struct Brand {
    pub id: String,
    pub name: String,
}

pub(crate) async fn brand_of(ctx: &Ctx) -> Result<Option<Brand>, Error> {
    let db = db_of(ctx)?;
    let found = match &ctx.tenant.sub_account_id {
        None => one(db, "SELECT id, name FROM brands WHERE account_id = tenancy.account_id() ORDER BY is_default DESC, created_at LIMIT 1", &[]).await?,
        Some(sub) => one(db, "SELECT b.id, b.name FROM sub_accounts s JOIN brands b ON b.account_id = s.account_id AND b.id = s.brand_id WHERE s.id = $1", &[Param::from(sub.as_str())]).await?,
    };
    Ok(found.map(|r| Brand { id: r.string("id"), name: r.string("name") }))
}

pub(crate) async fn place_brand(ctx: &Ctx) -> Result<Option<String>, Error> {
    if ctx.tenant.sub_account_id.is_none() {
        if let Some(brand) = &ctx.tenant.brand_id {
            return Ok(Some(brand.clone()));
        }
    }
    Ok(brand_of(ctx).await?.map(|b| b.id))
}

pub(crate) fn script_key(platform: &Platform) -> Result<String, Error> {
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(platform.key("scripts")?))
}

pub(crate) fn host_visitor() -> VisitorEntry {
    VisitorEntry {
        turnstile: false,
        token: Arc::new(|_| None),
        host: true,
        portal_host: false,
        form_on: None,
        may_call: Vec::new(),
        own_object: false,
        proves: None,
        allowed_hosts: None,
    }
}

pub fn wire(module: Module) -> Module {
    let module = module
        .tools(scripts::tools())
        .tools(catalog::tools())
        .tools(help::tools())
        .tools(search::tools())
        .tools(later::tools())
        .tools(live::tools())
        .tools(templates::tools())
        .provide(|platform| {
            frames::provide(platform);
            host::provide(platform);
            feeds::provide(platform);
        })
        .routes(frames::routes)
        .routes(public_api::routes)
        .worker("surfaces.feeds", 1000, feeds::start);
    #[cfg(feature = "harness")]
    let module = module.harness("settle", feeds::settle);
    module
}
