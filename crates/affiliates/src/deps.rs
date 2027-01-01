// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use madops_base::Platform;
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::record::{Place, one, rows, standard_values};
use madops_base::seams::declared::brands::brands;
use madops_base::shared::links::{LinkHost, LinkPlace, link_origin};
use serde_json::Value;

use crate::store::{AffiliateRow, JOIN_PATH, REF_PATH, int, place_params, with_place};

pub const FALLBACK_ORIGIN: &str = "https://localhost";

#[derive(Default)]
pub struct Deps {
    platform: OnceLock<Platform>,
}

impl Deps {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn set(&self, platform: &Platform) {
        let _ = self.platform.set(platform.clone());
    }

    pub fn platform(&self) -> Result<&Platform, Error> {
        self.platform.get().ok_or_else(|| Error::other("affiliates are not ready"))
    }

    pub fn now(&self) -> i64 {
        self.platform.get().map_or(0, Platform::now)
    }

    pub fn link_host(&self) -> Option<Arc<dyn LinkHost>> {
        self.platform.get().and_then(|p| brands(&p.seams)).map(|b| b.link_host(true))
    }

    pub async fn origin(&self, place: &Place) -> String {
        let host = self.link_host();
        let place = LinkPlace { account_id: place.account_id.clone(), sub_account_id: Some(place.sub_account_id.clone()), brand_id: None };
        link_origin(host.as_deref(), &place, FALLBACK_ORIGIN).await
    }
}

pub struct Links {
    pub referral_url: String,
    pub recruit_url: String,
}

pub async fn links_of(deps: &Deps, place: &Place, affiliate: &AffiliateRow) -> Links {
    let origin = deps.origin(place).await;
    Links { referral_url: format!("{origin}{REF_PATH}{}", affiliate.ref_token), recruit_url: format!("{origin}{JOIN_PATH}{}", affiliate.ref_token) }
}

pub async fn first_names(db: &Db, place: &Place, ids: &[String]) -> Result<HashMap<String, Option<String>>, Error> {
    let unique = crate::store::unique(ids.iter().cloned());
    let values = if unique.is_empty() { Default::default() } else { standard_values(db, place, "contact", &unique, &["firstName".to_owned()], false).await? };
    Ok(unique
        .into_iter()
        .map(|id| {
            let name = values.get(&id).and_then(|v| v.get("firstName")).and_then(Value::as_str).filter(|n| !n.is_empty()).map(str::to_owned);
            (id, name)
        })
        .collect())
}

#[derive(Clone, Debug)]
pub struct Totals {
    pub sales: i64,
    pub owed_micros: i64,
    pub paid_micros: i64,
    pub currency: String,
}

pub async fn totals_of(db: &Db, place: &Place, affiliate_ids: &[String]) -> Result<HashMap<String, Totals>, Error> {
    if affiliate_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let found = rows(
        db,
        "SELECT affiliate_id,
                count(*) FILTER (WHERE level = 1 AND status <> 'reversed' AND sale_key NOT LIKE '%:back:%')::int AS sales,
                coalesce(sum(commission_micros - reversed_micros) FILTER (WHERE status = 'earned'), 0)::text AS owed,
                coalesce(sum(commission_micros - deducted_micros - coalesce((SELECT sum(k.amount_micros) FROM affiliate_clawbacks k
                    JOIN affiliate_payouts p ON p.sub_account_id = k.sub_account_id AND p.account_id = k.account_id AND p.id = k.payout_id
                   WHERE k.sub_account_id = c.sub_account_id AND k.account_id = c.account_id AND k.commission_id = c.id AND p.status = 'paid'), 0)) FILTER (WHERE status = 'paid'), 0)::text AS paid,
                min(currency) AS currency
           FROM affiliate_commissions c WHERE sub_account_id = $1 AND account_id = $2 AND affiliate_id = ANY ($3::uuid[]) GROUP BY affiliate_id",
        &with_place(place, vec![Param::array(affiliate_ids)]),
    )
    .await?;
    Ok(found
        .iter()
        .map(|r| {
            (
                r.string("affiliate_id"),
                Totals { sales: int(&r.value("sales")), owed_micros: int(&r.value("owed")), paid_micros: int(&r.value("paid")), currency: r.str("currency").unwrap_or_else(|| "USD".into()) },
            )
        })
        .collect())
}

pub async fn currency_here(db: &Db, place: &Place) -> Result<String, Error> {
    let row = one(db, "SELECT currency FROM affiliate_commissions WHERE sub_account_id = $1 AND account_id = $2 LIMIT 1", &place_params(place)).await?;
    Ok(row.and_then(|r| r.str("currency")).unwrap_or_else(|| "USD".into()))
}
