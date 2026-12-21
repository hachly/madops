// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::{Ctx, OutsideAgain, OutsideOptions};
use madops_base::error::Error;
use madops_base::kit::{UsageWhere, record_usage};
use madops_base::record::invalid;
use madops_base::seams::Seams;
use madops_base::seams::declared::platform::relay_link;
use madops_base::seams::relay::{RelayError, define_seam, relay_connector_of, relay_seam};
use madops_base::tool::{CostEstimate, HeldReservation, ReserveRequest, Spends, estimate_at};
use serde_json::{Value, json};

pub const SEARCH: &str = "prospects.search";

pub fn spends(item: &'static str, description: &'static str) -> Spends {
    Spends {
        estimate: Arc::new(move |_, price| {
            estimate_at(
                price,
                &[(item, 1.)],
                CostEstimate {
                    amount_micros: 0,
                    currency: "USD".into(),
                    description: description.into(),
                },
            )
        }),
        reserve: Some(Arc::new(move |_| {
            Some(ReserveRequest {
                item: item.into(),
                units: 1.,
                sub_account_id: None,
                hold_days: None,
            })
        })),
        when_refused: None,
        named: None,
    }
}

pub fn usage(ctx: &Ctx, key: String, item: &str) -> Result<(), Error> {
    let mut usage = json!({"key":key,"item":item,"quantity":1});
    if let Some(HeldReservation::Reserved { id, .. }) = &ctx.reservation {
        usage["reservationId"] = json!(id);
    }
    record_usage(&ctx.activity, &usage, UsageWhere::default())
}

fn vendor(seams: &Seams) -> Option<String> {
    let standing = relay_link(seams)?.standing_now()?;
    let vendor = standing.prospecting??.vendor;
    standing.seams.contains(&format!("prospecting.data.{vendor}")).then_some(vendor)
}

pub struct Provider {
    pub name: String,
    pub available: bool,
}

pub async fn provider(ctx: &Ctx) -> Result<Provider, Error> {
    let seams = ctx.services.seams();
    #[cfg(feature = "harness")]
    if let Some(bridge) = madops_base::harness::bridge(&seams) {
        let info = madops_base::seams::networks::bridge::call(&*bridge, "fakes/prospecting/provider", vec![])
            .await
            .map_err(|e| Error::other(e.message))?;
        return Ok(Provider {
            name: serde_json::from_value(info["name"].clone())?,
            available: info["available"] == true,
        });
    }
    let current = vendor(&seams);
    Ok(Provider {
        name: format!("relay:{}", current.as_deref().unwrap_or("none")),
        available: current.is_some(),
    })
}

async fn ask(seams: Seams, method: &str, input: Value) -> Result<Value, Error> {
    #[cfg(feature = "harness")]
    if let Some(bridge) = madops_base::harness::bridge(&seams) {
        return madops_base::seams::networks::bridge::call(&*bridge, &format!("fakes/prospecting/{method}"), vec![input])
            .await
            .map_err(|e| Error::other(e.message));
    }
    let Some(vendor) = vendor(&seams) else {
        return Ok(json!({"ok":false, "reason":"No business data provider is set up: this install has none of its own, and its relay offers none."}));
    };
    let seam = define_seam(&format!("prospecting.data.{vendor}"), &["search", "audit"], Default::default());
    let calls = relay_seam(&relay_connector_of(&seams)?, &seam, Default::default());
    match calls.call(method, vec![input]).await {
        Ok(answer) => Ok(answer),
        Err(RelayError::Refusal { reason, .. }) => Ok(json!({"ok":false, "reason":format!("The relay did not look it up: {reason}")})),
        Err(RelayError::Uncertain { .. }) => {
            Ok(json!({"ok":false, "reason":"The relay did not answer, so nothing was looked up or charged here; try again in a moment."}))
        }
        Err(error) => Err(Error::other(error.message())),
    }
}

pub async fn lookup(ctx: &Ctx, method: &'static str, input: Value, field: &str) -> Result<Value, Error> {
    let seams = ctx.services.seams();
    let answer = ctx
        .services
        .outside(
            Box::new(move |_| Box::pin(ask(seams, method, input))),
            Some(OutsideOptions {
                limit_seconds: None,
                again: Ok(OutsideAgain::Reads),
            }),
        )
        .await?;
    if answer["ok"] != true {
        let reason = answer["reason"].as_str().unwrap_or("undefined");
        return Err(invalid(field, format!("The data provider is unavailable: {reason}")).into());
    }
    Ok(answer)
}
