// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashSet};

use madops_base::error::Error;
use madops_base::seams::declared::billing::PlanMargins;
use madops_base::shared::js::trim;
use madops_base::z::{self, Schema};
use serde_json::Value;

pub const SHIPPED_PLANS: &str = include_str!("../../../packages/modules/billing/plans.json");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccountKind {
    Agency,
    SingleBusiness,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interval {
    Month,
    Year,
}

impl Interval {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Month => "month",
            Self::Year => "year",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "month" => Some(Self::Month),
            "year" => Some(Self::Year),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FoundingCohort {
    pub through_place: i64,
    pub price_micros: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct PlanLimits {
    pub contacts: Option<i64>,
    pub active_workflows: Option<i64>,
    pub sites: Option<i64>,
    pub calendars: Option<i64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlanConfig {
    pub id: String,
    pub name: String,
    pub price_micros: i64,
    pub currency: String,
    pub included_sub_accounts: Option<i64>,
    pub sub_account_limit: Option<i64>,
    pub extra_minimum_micros: Option<i64>,
    pub trial_days: i64,
    pub code: Option<String>,
    pub signup_for: Option<AccountKind>,
    pub limits: PlanLimits,
    pub branding: String,
    pub rebilling: bool,
    pub own_carrier: bool,
    pub founding: Vec<FoundingCohort>,
    pub annual_months: Option<i64>,
    pub margins: Option<PlanMargins>,
}

pub const PLAN_LIMITS: [&str; 8] = [
    "contacts",
    "active-workflows",
    "sites",
    "calendars",
    "brand-domains",
    "branding",
    "rebilling",
    "own-carrier",
];

fn count() -> Schema {
    z::number().int().nonnegative()
}

fn plan_entry() -> Schema {
    z::strict_object([
        ("id", z::string().regex("^[a-z0-9][a-z0-9-]{0,62}$", None)),
        ("name", z::string().trim().min(1).max(100)),
        ("priceMicros", count()),
        ("currency", z::string().regex("^[A-Z]{3}$", None)),
        ("includedSubAccounts", count().nullable().optional()),
        (
            "subAccountLimit",
            z::number().int().positive().nullable().optional(),
        ),
        ("extraMinimumMicros", count().nullable().optional()),
        ("trialDays", count().max(365).optional()),
        ("code", z::string().trim().min(6).optional()),
        (
            "signupFor",
            z::enumeration(&["agency", "single-business"]).optional(),
        ),
        (
            "limits",
            z::strict_object([
                ("contacts", count().nullable().optional()),
                ("activeWorkflows", count().nullable().optional()),
                ("sites", count().nullable().optional()),
                ("calendars", count().nullable().optional()),
            ])
            .optional(),
        ),
        (
            "branding",
            z::enumeration(&["none", "domains", "full"]).optional(),
        ),
        ("rebilling", z::boolean().optional()),
        ("ownCarrier", z::boolean().optional()),
        (
            "founding",
            z::array(z::strict_object([
                ("throughPlace", z::number().int().positive()),
                ("priceMicros", count()),
            ]))
            .optional(),
        ),
        ("launchPriceMicros", count().optional()),
        (
            "margins",
            z::strict_object([
                ("usage", count().max(100_000)),
                ("ai", count().max(100_000)),
            ])
            .optional(),
        ),
    ])
}

fn plan_file() -> Schema {
    z::strict_object([
        ("about", z::string().optional()),
        ("annualMonths", z::number().int().min(1).max(12).optional()),
        ("launchAgencies", count().optional()),
        ("plans", z::array(plan_entry()).min(1)),
    ])
}

fn int(value: &Value, key: &str) -> Option<i64> {
    value.get(key).and_then(Value::as_f64).map(|n| n as i64)
}

pub fn parse_plans(text: &str) -> Result<Vec<PlanConfig>, Error> {
    let raw: Value = serde_json::from_str(text).map_err(|error| Error::other(error.to_string()))?;
    let parsed = plan_file().parse(&raw).map_err(|mut issues| {
        for issue in &mut issues {
            issue.message = z::locale(issue);
        }
        Error::other(format!(
            "billing: the Plans configuration is not valid: {}",
            z::prettify_error(&issues)
        ))
    })?;
    let annual_months = int(&parsed, "annualMonths");
    let launch_agencies = int(&parsed, "launchAgencies");
    let mut plans = Vec::new();
    for entry in parsed
        .get("plans")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
    {
        let code = entry.get("code").and_then(Value::as_str).map(str::to_owned);
        let price_micros = int(&entry, "priceMicros").unwrap_or(0);
        let extra_minimum_micros = int(&entry, "extraMinimumMicros");
        let limits = entry.get("limits");
        let limit = |key: &str| limits.and_then(|l| int(l, key));
        let founding = match entry.get("founding").and_then(Value::as_array) {
            Some(cohorts) => cohorts
                .iter()
                .map(|c| FoundingCohort {
                    through_place: int(c, "throughPlace").unwrap_or(0),
                    price_micros: int(c, "priceMicros").unwrap_or(0),
                })
                .collect(),
            None => match int(&entry, "launchPriceMicros") {
                Some(launch) if launch_agencies.unwrap_or(0) > 0 => vec![FoundingCohort {
                    through_place: launch_agencies.unwrap_or(0),
                    price_micros: launch,
                }],
                _ => Vec::new(),
            },
        };
        plans.push(PlanConfig {
            id: entry
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            name: entry
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            price_micros,
            currency: entry
                .get("currency")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            included_sub_accounts: int(&entry, "includedSubAccounts"),
            sub_account_limit: int(&entry, "subAccountLimit"),
            extra_minimum_micros,
            trial_days: int(&entry, "trialDays").unwrap_or(0),
            code,
            signup_for: match entry.get("signupFor").and_then(Value::as_str) {
                Some("agency") => Some(AccountKind::Agency),
                Some("single-business") => Some(AccountKind::SingleBusiness),
                _ => None,
            },
            limits: PlanLimits {
                contacts: limit("contacts"),
                active_workflows: limit("activeWorkflows"),
                sites: limit("sites"),
                calendars: limit("calendars"),
            },
            branding: entry
                .get("branding")
                .and_then(Value::as_str)
                .unwrap_or("full")
                .to_owned(),
            rebilling: entry
                .get("rebilling")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            own_carrier: entry
                .get("ownCarrier")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            founding,
            annual_months: if price_micros > 0 && extra_minimum_micros.is_none() {
                annual_months
            } else {
                None
            },
            margins: entry.get("margins").map(|m| PlanMargins {
                usage: m.get("usage").and_then(Value::as_f64).unwrap_or(0.0),
                ai: m.get("ai").and_then(Value::as_f64).unwrap_or(0.0),
            }),
        });
    }
    check_plans(&plans)?;
    Ok(plans)
}

pub fn plans_from_settings(settings: &BTreeMap<String, String>) -> Result<Vec<PlanConfig>, Error> {
    let own = settings
        .get("MADOS_BILLING_PLANS")
        .map(|v| trim(v).to_owned())
        .unwrap_or_default();
    let plans = parse_plans(if own.is_empty() { SHIPPED_PLANS } else { &own })?;
    if own.is_empty() && settings.get("MADOS_ENVIRONMENT").map(String::as_str) == Some("selfhost") {
        return Ok(plans
            .into_iter()
            .map(|p| PlanConfig {
                own_carrier: true,
                ..p
            })
            .collect());
    }
    Ok(plans)
}

pub fn offered(plan: &PlanConfig) -> bool {
    plan.code.is_none()
}

fn cheapest<'a>(mut found: Vec<&'a PlanConfig>) -> Option<&'a PlanConfig> {
    found.sort_by_key(|p| p.price_micros);
    found.into_iter().next()
}

pub fn default_plan<'a>(plans: &[&'a PlanConfig]) -> Option<&'a PlanConfig> {
    cheapest(plans.iter().copied().filter(|p| offered(p)).collect())
}

pub fn plan_for_kind<'a>(plans: &[&'a PlanConfig], kind: AccountKind) -> Option<&'a PlanConfig> {
    plans
        .iter()
        .copied()
        .find(|plan| offered(plan) && plan.signup_for == Some(kind))
        .or_else(|| default_plan(plans))
}

pub fn check_plans(plans: &[PlanConfig]) -> Result<(), Error> {
    if plans.is_empty() {
        return Err(Error::other("billing: no Plans are configured"));
    }
    let mut ids = HashSet::new();
    for plan in plans {
        if !ids.insert(plan.id.clone()) {
            return Err(Error::other(format!(
                "billing: two Plans are configured with the id \"{}\"",
                plan.id
            )));
        }
        let mut amounts = vec![plan.price_micros, plan.extra_minimum_micros.unwrap_or(0)];
        amounts.extend(plan.founding.iter().map(|c| c.price_micros));
        for amount in amounts {
            if !(0..=madops_base::shared::money::MAX_SAFE_INTEGER).contains(&amount)
                || amount % 10_000 != 0
            {
                return Err(Error::other(format!(
                    "billing: Plan \"{}\" has an amount that is not whole cents",
                    plan.id
                )));
            }
        }
        for (i, cohort) in plan.founding.iter().enumerate() {
            let before = i.checked_sub(1).and_then(|b| plan.founding.get(b));
            if let Some(before) = before
                && cohort.through_place <= before.through_place
            {
                return Err(Error::other(format!(
                    "billing: Plan \"{}\" has founding cohorts out of order: each ends at a later place than the one before",
                    plan.id
                )));
            }
            if let Some(before) = before
                && cohort.price_micros < before.price_micros
            {
                return Err(Error::other(format!(
                    "billing: Plan \"{}\" has a founding cohort cheaper than the one before it",
                    plan.id
                )));
            }
            if cohort.price_micros >= plan.price_micros {
                return Err(Error::other(format!(
                    "billing: Plan \"{}\" has a founding price that is not below its price",
                    plan.id
                )));
            }
        }
        if plan.sub_account_limit.is_some_and(|limit| limit < 1) {
            return Err(Error::other(format!(
                "billing: Plan \"{}\" has a Sub-account limit below 1",
                plan.id
            )));
        }
        if plan
            .code
            .as_deref()
            .is_some_and(|code| trim(code).chars().map(char::len_utf16).sum::<usize>() < 6)
        {
            return Err(Error::other(format!(
                "billing: Plan \"{}\" has a code shorter than 6 characters",
                plan.id
            )));
        }
    }
    Ok(())
}

pub fn is_free(plan: &PlanConfig) -> bool {
    plan.price_micros == 0 && plan.extra_minimum_micros.is_none()
}

pub fn interval_months(interval: Interval) -> i64 {
    if interval == Interval::Year { 12 } else { 1 }
}

pub fn period_price(plan: &PlanConfig, monthly: i64, interval: Interval) -> i64 {
    if interval == Interval::Year {
        monthly * plan.annual_months.unwrap_or(12)
    } else {
        monthly
    }
}

pub fn founding_price_at(plan: &PlanConfig, place: i64) -> Option<i64> {
    plan.founding
        .iter()
        .find(|c| c.through_place >= place)
        .map(|c| c.price_micros)
}

pub fn price_for(plan: &PlanConfig, founding_price_micros: Option<i64>) -> i64 {
    match founding_price_micros {
        None => plan.price_micros,
        Some(founding) => founding.min(plan.price_micros),
    }
}

pub fn limit_of(plan: &PlanConfig, limit: &str) -> Option<i64> {
    match limit {
        "contacts" => plan.limits.contacts,
        "active-workflows" => plan.limits.active_workflows,
        "sites" => plan.limits.sites,
        "calendars" => plan.limits.calendars,
        "brand-domains" => (plan.branding == "none").then_some(0),
        "branding" => (plan.branding != "full").then_some(0),
        "rebilling" => (!plan.rebilling).then_some(0),
        _ => (!plan.own_carrier).then_some(0),
    }
}

pub fn plan_above<'a>(plans: &'a [PlanConfig], limit: &str, count: i64) -> Option<&'a PlanConfig> {
    cheapest(
        plans
            .iter()
            .filter(|p| offered(p) && limit_of(p, limit).is_none_or(|n| n > count))
            .collect(),
    )
}

pub fn plan_allowing(plans: &[PlanConfig], count: i64) -> Option<&PlanConfig> {
    cheapest(
        plans
            .iter()
            .filter(|p| offered(p) && p.sub_account_limit.is_none_or(|limit| limit >= count))
            .collect(),
    )
}
