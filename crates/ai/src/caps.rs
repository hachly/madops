// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::json::iso_ms;
use madops_base::params;
use madops_base::record::{Place, db_of, one, place_currency, rows};
use madops_base::seams::declared::platform::AccountTimeZone;
use madops_base::shared::wall_clock::{LocalUnit, date_of, period_of};
use madops_base::tool::CostEstimate;
use serde_json::Value;

use crate::gateway::{money, pricing};

const UNIT: i64 = 1_000_000;
const DEFAULT_DAILY_CAP_MICROS: i64 = 25 * UNIT;

#[derive(Clone, Debug, PartialEq)]
pub struct AgentCap {
    pub agent_id: String,
    pub daily_cap: Option<Value>,
    pub spent_today: Value,
    pub resets_at: String,
    pub capped: bool,
    pub rate_missing: bool,
    pub version: i64,
}

async fn in_currency(ctx: &Ctx, micros: i64, from: &str, to: &str) -> Result<Option<i64>, Error> {
    if from == to || micros == 0 {
        return Ok(Some(micros));
    }
    let Some(pricing) = pricing(ctx) else { return Ok(None) };
    pricing.convert_micros(micros, from, to).await
}

pub async fn agent_cap(ctx: &Ctx, place: &Place, agent_id: &str, lock: bool, estimate: Option<&CostEstimate>) -> Result<AgentCap, Error> {
    let db = db_of(ctx)?;
    let zone = match ctx.services.seams().find::<dyn AccountTimeZone>() {
        Some(zones) => zones.of(db, &place.account_id).await?,
        None => "UTC".to_owned(),
    };
    let day = period_of(&date_of(ctx.now(), &zone), LocalUnit::Day, &zone, 0);
    let cap = one(
        db,
        &format!("SELECT daily_cap_micros::text, currency, version::text FROM ai_agent_caps WHERE sub_account_id = $1 AND account_id = $2 AND agent_id = $3{}", if lock { " FOR UPDATE" } else { "" }),
        params![&place.sub_account_id, &place.account_id, agent_id],
    )
    .await?;
    let (daily, currency) = match &cap {
        None => {
            let currency = place_currency(db, place).await?;
            match in_currency(ctx, DEFAULT_DAILY_CAP_MICROS, "USD", &currency).await? {
                Some(local) => {
                    let rounded = (local.saturating_add(UNIT - 1) / UNIT) * UNIT;
                    (Some(DEFAULT_DAILY_CAP_MICROS.max(rounded)), currency)
                }
                None => (Some(DEFAULT_DAILY_CAP_MICROS), "USD".to_owned()),
            }
        }
        Some(row) => (row.i64("daily_cap_micros"), row.string("currency")),
    };
    let spent = rows(
        db,
        "SELECT sum(cost_micros)::text AS micros, cost_currency FROM ai_calls
      WHERE sub_account_id = $1 AND account_id = $2 AND agent_id = $3 AND NOT own_key AND NOT waived AND at >= to_timestamp($4 / 1000.0) AND at < to_timestamp($5 / 1000.0)
      GROUP BY cost_currency",
        params![&place.sub_account_id, &place.account_id, agent_id, day.from, day.to],
    )
    .await?;
    let mut total = Some(0_i64);
    for row in spent {
        let micros = row.i64("micros").unwrap_or(0);
        let converted = in_currency(ctx, micros, &row.string("cost_currency"), &currency).await?;
        total = total.zip(converted).map(|(sum, cost)| sum.saturating_add(cost));
    }
    let adding = match estimate {
        Some(cost) => in_currency(ctx, cost.amount_micros, &cost.currency, &currency).await?,
        None => Some(0),
    };
    let capped = daily.is_some_and(|limit| match (total, adding) {
        (Some(spent), Some(next)) => spent >= limit || spent.saturating_add(next) > limit,
        _ => true,
    });
    Ok(AgentCap {
        agent_id: agent_id.to_owned(),
        daily_cap: daily.map(|m| money(m, &currency)),
        spent_today: total.map_or(Value::Null, |spent| money(spent, &currency)),
        resets_at: iso_ms(day.to),
        capped,
        rate_missing: total.is_none() || adding.is_none(),
        version: cap.as_ref().and_then(|c| c.str("version")).and_then(|v| v.parse().ok()).unwrap_or(0),
    })
}
