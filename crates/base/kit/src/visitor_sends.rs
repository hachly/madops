// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base_core::context::Ctx;
use madops_base_core::error::{Error, ErrorCode, ToolError};
use madops_base_core::tool::AttemptLimit;
use madops_base_shared::network::visitor_network;
use madops_base_shared::normalise_email;

use crate::attempts::{AttemptRule, Counted, define_attempt_limit};

const HOUR: i64 = 3_600_000;

fn limit(name: &'static str, pause_ms: i64, message: &'static str) -> AttemptLimit {
    define_attempt_limit(name, "place", AttemptRule { slow_after: None, pause_after: 10, pause_ms, quiet_ms: pause_ms }, "skip", "none", message)
}

pub static VISITOR_SENDS: LazyLock<[AttemptLimit; 2]> = LazyLock::new(|| {
    [
        limit("visitor-sends.recipient", 24 * HOUR, "Too many messages were asked for this address or number. Try again tomorrow."),
        limit("visitor-sends.visitor", HOUR, "Too many messages were asked for from here. Try again in an hour."),
    ]
});

pub async fn count_visitor_sends(ctx: &Ctx, recipients: &[String], visitor: Option<Option<String>>) -> Result<Option<ToolError>, Error> {
    let [to_limit, from_limit] = &*VISITOR_SENDS;
    let from = match visitor {
        Some(given) => given,
        None => ctx.client_address.as_deref().filter(|a| !a.is_empty()).map(visitor_network),
    };
    let mut seen: Vec<String> = Vec::new();
    for r in recipients {
        let to = if r.contains('@') { normalise_email(r).unwrap_or_else(|| madops_base_shared::js::trim(r).to_lowercase()) } else { r.chars().filter(|c| c.is_ascii_digit() || *c == '+').collect() };
        if !seen.contains(&to) {
            seen.push(to);
        }
    }
    for to in seen {
        for (counted, key) in [(from_limit, from.clone()), (to_limit, Some(to.clone()))] {
            let Some(key) = key.filter(|k| !k.is_empty()) else { continue };
            let got = ctx.services.count_attempt(counted.name, &key).await?;
            if let Some(Counted::Skipped { wait }) = Counted::from_value(&got) {
                let mut error = ToolError::new(ErrorCode::QuotaExceeded, counted.message);
                error.retry_after_seconds = Some(wait as u64);
                return Ok(Some(error));
            }
        }
    }
    Ok(None)
}
