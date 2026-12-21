// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::Platform;
use madops_base::context::Ctx;
use madops_base::db::{Database, Db};
use madops_base::error::Error;
use madops_base::seams::edge::{EdgeProvider, find_edge};
use madops_base::shared::domain_name::UNSET_NEUTRAL_DOMAIN;

pub struct BrandsPlatform(pub Platform);

pub fn put_platform(platform: &Platform) {
    platform.seams.put(Arc::new(BrandsPlatform(platform.clone())));
}

pub fn platform_of(ctx: &Ctx) -> Result<Platform, Error> {
    ctx.services.seams().find::<BrandsPlatform>().map(|p| p.0.clone()).ok_or_else(|| Error::other("The brands module is not composed."))
}

#[derive(Clone, Debug)]
pub struct BrandHosts {
    pub neutral_domain: String,
    pub image_origin: String,
    pub key: [u8; 32],
    pub edge_target: Option<String>,
}

pub fn neutral_domain(platform: &Platform) -> String {
    platform.settings().ok().and_then(|s| s.neutral_domain.clone()).unwrap_or_else(|| UNSET_NEUTRAL_DOMAIN.to_owned())
}

pub fn hosts_of(platform: &Platform) -> Result<BrandHosts, Error> {
    let neutral_domain = neutral_domain(platform);
    let edge_target = find_edge(&platform.seams)
        .and_then(|edge| edge.target().flatten())
        .or_else(|| platform.env("MADOS_EDGE_TARGET").map(str::to_owned))
        .map(|target| target.trim().trim_end_matches('.').to_lowercase())
        .filter(|target| !target.is_empty());
    Ok(BrandHosts { image_origin: format!("https://images.{neutral_domain}"), key: platform.key("brand-images")?, neutral_domain, edge_target })
}

pub fn hosts(ctx: &Ctx) -> Result<BrandHosts, Error> {
    hosts_of(&platform_of(ctx)?)
}

fn set(platform: &Platform, name: &str) -> bool {
    platform.env(name).is_some_and(|v| !v.is_empty())
}

pub fn edge(platform: &Platform) -> Option<Arc<dyn EdgeProvider>> {
    if !(set(platform, "MADOS_CLOUDFLARE_ZONE_ID") && set(platform, "MADOS_CLOUDFLARE_API_TOKEN")) {
        return None;
    }
    find_edge(&platform.seams)
}

pub async fn migrator(platform: &Platform) -> Result<Db, Error> {
    Ok(Database::borrow(&platform.database.migrator).await?)
}

pub fn report(platform: &Platform, message: &str) {
    madops_base::front::signals::Failures::of(&platform.seams).count();
    madops_base::front::log::report_error("brands.hosts", message);
    #[cfg(feature = "harness")]
    madops_base::front::harness::unexpected(message, "brands.hosts (worker)");
}
