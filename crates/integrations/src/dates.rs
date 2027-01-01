// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{CallResult, Ctx};
use madops_base::error::Error;
use madops_base::js::date_read;
use madops_base::record::invalid;
use madops_base::shared::wall_clock::{add_days, date_of, is_local_date, is_time_zone};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

pub const ZONE_READ: &str = "settings.get";
const MOST_DAYS: f64 = 3650.0;

pub fn date() -> Schema {
    z::string().max(100).optional()
}

pub fn days() -> Schema {
    z::number().int().min(0.0).max(MOST_DAYS).optional()
}

async fn zone(ctx: &Ctx) -> Result<String, Error> {
    let read = ctx.tools().call(ZONE_READ, json!({"key": "general.time-zone"})).await?;
    let zone = match read {
        CallResult::Ok { data, .. } => data["value"].as_str().filter(|zone| is_time_zone(zone)).map(str::to_owned),
        CallResult::Err(_) => None,
    };
    Ok(zone.unwrap_or_else(|| "UTC".into()))
}

pub async fn named_day(ctx: &Ctx, input: &Value, date: &'static str, days: &'static str) -> Result<Option<String>, Error> {
    if let Some(said) = input[date].as_str().map(str::trim).filter(|said| !said.is_empty()) {
        if is_local_date(said) {
            return Ok(Some(said.to_owned()));
        }
        let (at, zoned) = date_read(said).ok_or_else(|| invalid(date, format!("\"{said}\" is not a date.")))?;
        let zone = if zoned { zone(ctx).await? } else { "UTC".into() };
        return Ok(Some(date_of(at, &zone).to_string()));
    }
    match input[days].as_i64() {
        Some(days) => Ok(Some(add_days(&today(ctx).await?, days).to_string())),
        None => Ok(None),
    }
}

pub async fn today(ctx: &Ctx) -> Result<String, Error> {
    Ok(date_of(ctx.now(), &zone(ctx).await?).to_string())
}
