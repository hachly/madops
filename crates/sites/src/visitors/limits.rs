// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::kit::{AttemptRule, define_attempt_limit};
use madops_base::tool::AttemptLimit;

pub const TRACKING_ADDRESS: &str = "sites.tracking-address";
pub const TRACKING_KEY: &str = "sites.tracking-key";
pub const IDENTIFY_ADDRESS: &str = "sites.tracking-identify";

fn rule(pause_after: i64, pause_ms: i64, quiet_ms: i64) -> AttemptRule {
    AttemptRule { slow_after: None, pause_after, pause_ms, quiet_ms }
}

pub fn tracking_address() -> AttemptLimit {
    define_attempt_limit(TRACKING_ADDRESS, "place", rule(120, 60_000, 60_000), "refuse", "none", "Too many tracking calls from here: try again in a minute.")
}

pub fn tracking_key() -> AttemptLimit {
    define_attempt_limit(TRACKING_KEY, "place", rule(6_000, 60_000, 60_000), "refuse", "none", "This website sent more tracking calls than a minute takes: try again in a minute.")
}

pub fn identify_address() -> AttemptLimit {
    define_attempt_limit(IDENTIFY_ADDRESS, "place", rule(20, 3_600_000, 3_600_000), "refuse", "none", "Too many visitors were named from here: try again in an hour.")
}

pub fn tracking_limits() -> Vec<AttemptLimit> {
    vec![tracking_address(), tracking_key()]
}

pub async fn count_tracking(ctx: &Ctx, ceiling: bool) -> Result<(), Error> {
    let minute = (ctx.now() as f64 / 60_000.0).floor() as i64;
    if let Some(address) = ctx.client_address.as_deref().filter(|a| !a.is_empty()) {
        ctx.services.count_attempt(TRACKING_ADDRESS, &format!("{minute}\n{address}")).await?;
    }
    if ceiling {
        ctx.services.count_attempt(TRACKING_KEY, &minute.to_string()).await?;
    }
    Ok(())
}

pub const BANDWIDTH_PER_DAY: i64 = 10_000_000_000;

pub fn upload_limit() -> AttemptLimit {
    define_attempt_limit("sites.upload", "place", rule(30, 60_000, 60_000), "refuse", "none", "Too many uploads. Try again in a minute.")
}
