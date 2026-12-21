// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, OnceLock};

use madops_base::Platform;
use madops_base::context::Ctx;
use madops_base::db::{Database, Param, Row};
use madops_base::error::Error;
use madops_base::pricing;
use madops_base::seams::payment_providers::{PaymentProvider, our_payments_or_own, pays_own};
use sha2::{Digest, Sha256};

use crate::plans::{PlanConfig, plans_from_settings};

pub struct Setup {
    pub off: bool,
    pub from: String,
    pub plans: Arc<Vec<PlanConfig>>,
    pub provider: Arc<dyn PaymentProvider>,
}

pub struct Billing {
    pub platform: Platform,
    setup: OnceLock<Setup>,
    ready: tokio::sync::OnceCell<Result<(), String>>,
    #[cfg(feature = "harness")]
    pub held_ms: std::sync::Mutex<i64>,
}

impl Billing {
    pub fn new(platform: Platform) -> Self {
        Self {
            platform,
            setup: OnceLock::new(),
            ready: tokio::sync::OnceCell::new(),
            #[cfg(feature = "harness")]
            held_ms: std::sync::Mutex::new(0),
        }
    }

    pub fn set_up(&self, setup: Setup) {
        let _ = self.setup.set(setup);
    }

    pub fn is_set_up(&self) -> bool {
        self.setup.get().is_some()
    }
}

pub async fn setup(platform: &Platform) -> Result<Setup, Error> {
    #[cfg(feature = "harness")]
    if let Some(bridge) = madops_base::harness::bridge(&platform.seams) {
        return crate::harness::setup(bridge).await;
    }
    let environment = platform.env("MADOS_ENVIRONMENT").unwrap_or("local");
    let list = pricing::price_list_from(&platform.env, environment, None)?;
    let plans = plans_from_settings(&platform.env)?;
    let plans = pricing::with_margins(plans, &list.plan_margins, |p| (&p.id, &mut p.margins))?;
    Ok(Setup {
        off: platform.settings()?.billing_off || !pays_own(&platform.seams),
        from: production_from(platform),
        plans: Arc::new(plans),
        provider: our_payments_or_own(&platform.seams),
    })
}

fn production_from(platform: &Platform) -> String {
    let product = madops_base::shared::product_name(None);
    let zone = platform
        .env("MADOS_EMAIL_ZONE")
        .map(|v| madops_base::shared::js::trim(v).to_lowercase())
        .filter(|v| !v.is_empty());
    match zone {
        Some(zone) => format!(
            "{product} Billing <billing@send.{}>",
            zone.strip_suffix('.').unwrap_or(&zone)
        ),
        None => format!("{product} Billing <billing@billing.invalid>"),
    }
}

#[derive(Clone)]
pub struct Deps {
    pub platform: Platform,
    pub plans: Option<Arc<Vec<PlanConfig>>>,
    pub provider: Arc<dyn PaymentProvider>,
    pub from: String,
    billing: Arc<Billing>,
}

pub fn billing_of(platform: &Platform) -> Result<Arc<Billing>, Error> {
    platform
        .seams
        .find::<Billing>()
        .ok_or_else(|| Error::other("billing has not started"))
}

pub fn deps_of(billing: &Arc<Billing>) -> Result<Deps, Error> {
    let Some(setup) = billing.setup.get() else {
        return Err(Error::other("billing has not started"));
    };
    Ok(Deps {
        platform: billing.platform.clone(),
        plans: (!setup.off).then(|| setup.plans.clone()),
        provider: setup.provider.clone(),
        from: setup.from.clone(),
        billing: billing.clone(),
    })
}

pub fn deps(ctx: &Ctx) -> Result<Deps, Error> {
    let billing = ctx
        .services
        .seams()
        .find::<Billing>()
        .ok_or_else(|| Error::other("billing has not started"))?;
    deps_of(&billing)
}

impl Deps {
    pub fn now(&self) -> i64 {
        self.platform.now()
    }

    pub fn plans(&self) -> &[PlanConfig] {
        self.plans.as_deref().map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn plan_of(&self, id: Option<&str>) -> Option<&PlanConfig> {
        let id = id?;
        self.plans.as_deref()?.iter().find(|p| p.id == id)
    }

    pub async fn sql(&self, sql: &str, params: &[Param]) -> Result<Vec<Row>, Error> {
        let db = Database::borrow(&self.platform.database.migrator).await?;
        Ok(db.query(sql, params).await?)
    }

    pub async fn sql_count(&self, sql: &str, params: &[Param]) -> Result<u64, Error> {
        let db = Database::borrow(&self.platform.database.migrator).await?;
        Ok(db.execute(sql, params).await?)
    }

    pub fn on_error(&self, source: &str, message: &str) {
        on_error(&self.platform, source, message);
    }

    pub async fn ready(&self) -> Result<(), Error> {
        let deps = self.clone();
        let done = self
            .billing
            .ready
            .get_or_init(|| async move {
                let made = match &deps.plans {
                    Some(plans) => match mirror_plans(&deps, plans).await {
                        Ok(()) => set_clock(&deps).await,
                        Err(error) => Err(error),
                    },
                    None => release_feature_limits(&deps, &[]).await,
                };
                made.map_err(|error| {
                    deps.on_error("billing.plans", &error.to_string());
                    error.to_string()
                })
            })
            .await;
        done.clone().map_err(Error::other)
    }
}

pub fn on_error(platform: &Platform, source: &str, message: &str) {
    #[cfg(feature = "harness")]
    if madops_base::harness::bridge(&platform.seams).is_some() {
        madops_base::front::harness::unexpected(message, source);
        return;
    }
    let _ = platform;
    madops_base::front::log::report_error(&format!("billing {source}"), message);
}

async fn mirror_plans(deps: &Deps, plans: &[PlanConfig]) -> Result<(), Error> {
    for p in plans {
        let code = p.code.as_ref().map(|code| {
            Sha256::digest(code.as_bytes())
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        });
        let founding: Vec<serde_json::Value> = p.founding.iter().map(|c| serde_json::json!({ "throughPlace": c.through_place, "priceMicros": c.price_micros })).collect();
        deps.sql(
            "INSERT INTO billing.plans (id, name, price_micros, currency, included_sub_accounts, trial_days, sub_account_limit, code_sha256, launch_price_micros, extra_minimum_micros, branding, rebilling, founding, annual_months)
       VALUES ($1, $2, $3, $4, $5, $6, $7, $8, NULL, $9, $10, $11, $12::jsonb, $13)
       ON CONFLICT (id) DO UPDATE SET name = excluded.name, price_micros = excluded.price_micros, currency = excluded.currency,
         included_sub_accounts = excluded.included_sub_accounts, trial_days = excluded.trial_days, sub_account_limit = excluded.sub_account_limit, code_sha256 = excluded.code_sha256,
         launch_price_micros = excluded.launch_price_micros, extra_minimum_micros = excluded.extra_minimum_micros, branding = excluded.branding, rebilling = excluded.rebilling,
         founding = excluded.founding, annual_months = excluded.annual_months",
            &[
                Param::from(p.id.as_str()),
                Param::from(p.name.as_str()),
                Param::from(p.price_micros),
                Param::from(p.currency.as_str()),
                opt_int(p.included_sub_accounts),
                Param::from(p.trial_days),
                opt_int(p.sub_account_limit),
                code.map_or(Param::Null, Param::from),
                opt_int(p.extra_minimum_micros),
                Param::from(p.branding.as_str()),
                Param::from(p.rebilling),
                Param::Text(madops_base::json::stringify(&serde_json::Value::Array(founding))),
                opt_int(p.annual_months),
            ],
        )
        .await?;
        if !p.founding.is_empty() {
            deps.sql("INSERT INTO billing.founding_offers (plan_id) VALUES ($1) ON CONFLICT (plan_id) DO NOTHING", &[Param::from(p.id.as_str())]).await?;
        }
    }
    let ids: Vec<String> = plans.iter().map(|p| p.id.clone()).collect();
    release_feature_limits(deps, &ids).await
}

async fn release_feature_limits(deps: &Deps, configured: &[String]) -> Result<(), Error> {
    deps.sql("UPDATE billing.plans SET branding = 'full', rebilling = true WHERE NOT (id = ANY ($1::text[])) AND (branding <> 'full' OR NOT rebilling)", &[Param::array(configured)]).await?;
    Ok(())
}

pub async fn set_clock(deps: &Deps) -> Result<(), Error> {
    deps.sql(
        "INSERT INTO billing.clock (id, offset_ms) VALUES (1, round($1::double precision - extract(epoch FROM clock_timestamp()) * 1000)::bigint)
     ON CONFLICT (id) DO UPDATE SET offset_ms = excluded.offset_ms",
        &[Param::from(deps.now())],
    )
    .await?;
    Ok(())
}

pub fn opt_int(value: Option<i64>) -> Param {
    value.map_or(Param::Null, Param::from)
}

#[cfg(feature = "harness")]
pub fn settings_map(value: &serde_json::Value) -> std::collections::BTreeMap<String, String> {
    value
        .as_object()
        .map(|o| {
            o.iter()
                .filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.to_owned())))
                .collect()
        })
        .unwrap_or_default()
}
