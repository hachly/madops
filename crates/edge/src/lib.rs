// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod cloudflare;
mod dns;
mod relay;

use std::sync::Arc;

use madops_base::seams::declared::account::put_routes_to_agency;
use madops_base::seams::edge::{put_edge, put_system_dns};
use madops_base::shared::js::to_lower;
use madops_base::{Module, Platform};

use cloudflare::CloudflareEdge;
use dns::{AgencyTarget, SystemDns};
use relay::RelayEdge;

fn provide(platform: &Platform) {
    #[cfg(feature = "harness")]
    if let Some(bridge) = madops_base::harness::bridge(&platform.seams) {
        use madops_base::seams::edge::bridged::BridgedDns;
        put_system_dns(&platform.seams, Arc::new(BridgedDns::new(bridge)));
        return;
    }
    put_system_dns(&platform.seams, Arc::new(SystemDns));
    if let Some(target) = platform.env("MADOS_EDGE_TARGET") {
        put_routes_to_agency(&platform.seams, Arc::new(AgencyTarget(to_lower(target))));
    }
    if let (Some(zone), Some(token)) = (platform.env("MADOS_CLOUDFLARE_ZONE_ID"), platform.env("MADOS_CLOUDFLARE_API_TOKEN")) {
        put_edge(&platform.seams, Arc::new(CloudflareEdge::new(zone, token, platform.env("MADOS_EDGE_ORIGIN"))));
    } else {
        put_edge(&platform.seams, Arc::new(RelayEdge::new(&platform.seams)));
    }
}

pub fn module() -> Module {
    let module = Module::new("edge").provide(provide);
    #[cfg(feature = "harness")]
    let module = module.at_start("edge.hostnames", |platform| async move {
        if let Some(bridge) = madops_base::harness::bridge(&platform.seams) {
            put_edge(&platform.seams, Arc::new(RelayEdge::harness(&platform, bridge)));
        }
        Ok(())
    });
    module
}
