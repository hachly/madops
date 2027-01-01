// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;
use std::pin::Pin;

use madops_base_core::context::{CallResult, Caller, Ctx, NestedCallOptions, OutsideAgain, OutsideOptions};
use madops_base_core::error::{Error, ErrorCode};
use madops_base_schema::{self as z, Schema};
use serde_json::{Value, json};

use crate::util::invalid;

pub const RUNNING: &str = "ad-campaigns.running";
pub const RUNNING_IN: &str = "ad-accounts.running";
pub const PAUSE: [&str; 3] = ["ad-campaigns.pause", "ad-sets.pause", "ads.pause"];
pub const PLAN_END_SETTING: &str = "general.plan-end-ads";
const FIELD: &str = "runningAds";

#[derive(Clone, Copy)]
pub enum Whose<'a> {
    Account,
    SubAccounts(&'a [String]),
    ClientPlan(&'a str),
    AdAccount(&'a str),
}

pub fn choice() -> Schema {
    z::enumeration(&["pause", "keep"]).optional().describe(
        "What becomes of the ads made here that still run (ad-campaigns.running): pause pauses each at its network first, and nothing else happens if one can't be paused; keep lets them go on spending in the client's own ad account. Needed only while one runs.",
    )
}

#[derive(Clone)]
struct Ask {
    tool: &'static str,
    input: Value,
    only: Option<Vec<String>>,
}

impl From<Whose<'_>> for Ask {
    fn from(whose: Whose<'_>) -> Self {
        let (tool, input) = match whose {
            Whose::SubAccounts([one]) => (RUNNING, json!({ "subAccountId": one })),
            Whose::ClientPlan(id) => (RUNNING, json!({ "clientPlanId": id })),
            Whose::AdAccount(id) => (RUNNING_IN, json!({ "id": id })),
            _ => (RUNNING, json!({})),
        };
        Self { tool, input, only: if let Whose::SubAccounts(ids) = whose { Some(ids.to_vec()) } else { None } }
    }
}

#[derive(Default)]
struct Found {
    ads: Vec<Value>,
    hidden: u64,
}

impl Found {
    fn is_empty(&self) -> bool {
        self.ads.is_empty() && self.hidden == 0
    }

    fn said(&self) -> Option<String> {
        let places: BTreeSet<&str> = self.ads.iter().map(|ad| text(&ad["subAccount"]["id"])).collect();
        let across = if places.len() > 1 { format!(" in {} Sub-accounts", places.len()) } else { String::new() };
        let named = (!self.ads.is_empty()).then(|| format!("Ads made here still run{across}: {}.", self.ads.iter().map(named).collect::<Vec<_>>().join(", ")));
        let hidden = match self.hidden {
            0 => None,
            1 => Some("1 ad that you may not see still runs.".to_owned()),
            n => Some(format!("{n} ads that you may not see still run.")),
        };
        (!self.is_empty()).then(|| [named, hidden].into_iter().flatten().collect::<Vec<_>>().join(" "))
    }
}

async fn running(tools: &Caller, ask: Ask) -> Result<Found, Error> {
    match tools.call(ask.tool, ask.input).await? {
        CallResult::Ok { data, .. } => {
            let ours = |place: &Value| ask.only.as_ref().is_none_or(|ids| place.as_str().is_some_and(|there| ids.iter().any(|id| id.eq_ignore_ascii_case(there))));
            let mut ads = data["ads"].as_array().cloned().unwrap_or_default();
            ads.retain(|ad| ours(&ad["subAccount"]["id"]));
            let hidden = data["hidden"].as_array().into_iter().flatten().filter(|h| ours(&h["subAccountId"])).filter_map(|h| h["count"].as_u64()).sum();
            Ok(Found { ads, hidden })
        }
        CallResult::Err(error) if error.code == ErrorCode::UnknownTool => Ok(Found::default()),
        CallResult::Err(error) => Err(error.into()),
    }
}

fn text<'a>(value: &'a Value) -> &'a str {
    value.as_str().unwrap_or_default()
}

fn named(campaign: &Value) -> String {
    let budget = &campaign["budget"];
    let every = if text(&budget["kind"]) == "lifetime" { "in total" } else { "a day" };
    let kind = match text(&campaign["what"]) {
        "ad-set" => "Ad set ",
        "ad" => "ad ",
        _ => "",
    };
    format!("{kind}\"{}\" in {} ({}, {} {:.2} {every})", text(&campaign["name"]), text(&campaign["subAccount"]["name"]), text(&campaign["network"]), text(&campaign["currency"]), budget["amountMicros"].as_f64().unwrap_or(0.0) / 1_000_000.0)
}

pub async fn still(ctx: &Ctx, whose: Whose<'_>) -> Result<Option<String>, Error> {
    Ok(running(&ctx.tools(), whose.into()).await?.said())
}

async fn asked(ctx: &Ctx, ask: &Ask, input: &Value, act: &str) -> Result<Found, Error> {
    let wanted = input.get(FIELD).and_then(Value::as_str);
    let found = if wanted == Some("keep") { Found::default() } else { running(&ctx.tools(), ask.clone()).await? };
    if found.hidden > 0 {
        return Err(invalid(FIELD, format!("{} Nothing was {act}: someone who may see them has to pause them first, or say that they go on spending (runningAds keep; {} counts them).", found.said().unwrap_or_default(), ask.tool)).into());
    }
    if wanted != Some("pause")
        && let Some(said) = found.said()
    {
        return Err(invalid(FIELD, format!("{said} Say whether to pause them (runningAds pause) or let them go on spending in the client's own ad account (runningAds keep).")).with_next(PAUSE[0]).into());
    }
    Ok(found)
}

pub async fn ask(ctx: &Ctx, whose: Whose<'_>, input: &Value, act: &str) -> Result<(), Error> {
    asked(ctx, &whose.into(), input, act).await.map(|_| ())
}

type Work = Pin<Box<dyn Future<Output = Result<(), Error>> + Send>>;

pub async fn settle(ctx: &Ctx, whose: Whose<'_>, input: &Value, act: &str) -> Result<bool, Error> {
    settle_then(ctx, whose, input, act, None).await
}

pub async fn settle_then(ctx: &Ctx, whose: Whose<'_>, input: &Value, act: &str, last: Option<Work>) -> Result<bool, Error> {
    if matches!(whose, Whose::SubAccounts([])) {
        return Ok(false);
    }
    let ask = Ask::from(whose);
    let found = asked(ctx, &ask, input, act).await?;
    if found.is_empty() && last.is_none() {
        return Ok(false);
    }
    let pauses = !found.is_empty();
    let act = act.to_owned();
    let work = move |tools: Caller| async move {
        let (mut refused, mut paused) = (Vec::new(), Vec::new());
        for campaign in &found.ads {
            if campaign["unanswered"] == true {
                let network = text(&campaign["network"]);
                refused.push(format!("{}: {network} never answered its publish, so it may run there. Publish it again to find it, or look in {network}'s own ad manager.", named(campaign)));
                continue;
            }
            let tool = match text(&campaign["what"]) {
                "ad-set" => PAUSE[1],
                "ad" => PAUSE[2],
                _ => PAUSE[0],
            };
            let options = NestedCallOptions {
                sub_account_id: campaign["subAccount"]["id"].as_str().map(str::to_owned),
                key: Some(format!("pause:{}", text(&campaign["id"]))),
                ..NestedCallOptions::default()
            };
            let why = match tools.call_with(tool, json!({ "id": campaign["id"], "paused": true }), options).await {
                Ok(CallResult::Ok { .. }) => {
                    paused.push(campaign);
                    continue;
                }
                Ok(CallResult::Err(error)) if error.code != ErrorCode::Internal => error.message,
                _ => format!("{} gave no answer.", text(&campaign["network"])),
            };
            refused.push(format!("{}: {why}", named(campaign)));
        }
        let left = if paused.is_empty() { Found::default() } else { running(&tools, ask).await.map_err(|e| e.to_string())? };
        paused.retain(|campaign| {
            let runs = left.ads.iter().any(|ad| ad["id"] == campaign["id"]);
            if runs {
                refused.push(format!("{}: it was started again.", named(campaign)));
            }
            !runs
        });
        let nothing = if paused.is_empty() { format!("Nothing was {act}") } else { format!("Paused now: {}. Nothing more was done", paused.into_iter().map(named).collect::<Vec<_>>().join(", ")) };
        if !refused.is_empty() {
            return Ok(Some(format!("{nothing}, because not every ad could be paused. {} Try again, or go on without pausing.", refused.join(" "))));
        }
        if let Some(still) = left.said() {
            return Ok(Some(format!("{nothing}, because ads started meanwhile. {still} Try again.")));
        }
        if let Some(last) = last {
            last.await.map_err(|e| e.to_string())?;
        }
        Ok::<_, String>(None)
    };
    let stopped = ctx.outside_result(work, Some(OutsideOptions { limit_seconds: Some(600), again: Ok(OutsideAgain::ChecksFirst) })).await?.map_err(Error::other)?;
    match stopped {
        Some(why) => Err(invalid(FIELD, why).into()),
        None => Ok(pauses),
    }
}
