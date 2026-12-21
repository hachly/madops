// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use madops_base_core::db::{Db, Param};
use madops_base_core::error::Error;
use madops_base_shared::phone::DEFAULT_PHONE_COUNTRY;
use madops_base_shared::wall_clock::{business_locale, is_time_zone};
use madops_base_shared::{MoneyTextError, NumberFormat, micros_of_text, number_format_of};

use crate::util::{Place, one, rows, text};

pub async fn place_currency(db: &Db, place: &Place) -> Result<String, Error> {
    Ok(place_currency_set(db, place).await?.unwrap_or_else(|| "USD".to_owned()))
}

pub async fn place_currency_set(db: &Db, place: &Place) -> Result<Option<String>, Error> {
    let row = one(db, "SELECT currency FROM client_settings WHERE sub_account_id = $1 AND account_id = $2", &[text(&place.sub_account_id), text(&place.account_id)]).await?;
    Ok(row.and_then(|r| r.str("currency")))
}

pub async fn place_country(db: &Db, place: &Place) -> Result<Option<String>, Error> {
    let row = one(db, "SELECT country FROM client_settings WHERE sub_account_id = $1 AND account_id = $2", &[text(&place.sub_account_id), text(&place.account_id)]).await?;
    Ok(row.and_then(|r| r.str("country")))
}

pub async fn place_locale(db: &Db, place: &Place) -> Result<Option<String>, Error> {
    let Some(country) = place_country(db, place).await? else { return Ok(None) };
    let row = one(
        db,
        "WITH setting AS (
       SELECT o.sub_account_id, o.data ->> 'value' AS value, coalesce((o.data ->> 'locked')::boolean, false) AS locked
         FROM platform_objects o
        WHERE o.account_id = $2 AND o.kind = 'setting' AND o.deleted_at IS NULL AND o.data ->> 'key' = 'general.language'
          AND (o.sub_account_id = $1 OR o.sub_account_id IS NULL)
     ), owners AS (
       SELECT r.user_id, 0 AS rank, r.assigned_at FROM sub_account_user_roles r WHERE r.sub_account_id = $1 AND r.account_id = $2 AND r.built_in = 'owner'
       UNION ALL
       SELECT r.user_id, 1 AS rank, r.assigned_at FROM account_user_roles r WHERE r.account_id = $2 AND r.built_in = 'owner'
     )
     SELECT coalesce(
       (SELECT value FROM setting WHERE sub_account_id IS NOT NULL AND NOT EXISTS (SELECT 1 FROM setting WHERE sub_account_id IS NULL AND locked)),
       (SELECT value FROM setting WHERE sub_account_id IS NULL),
       (SELECT p.data ->> 'language' FROM owners w
          JOIN users u ON u.account_id = $2 AND u.id = w.user_id AND u.deactivated_at IS NULL
          JOIN platform_objects p ON p.account_id = $2 AND p.kind = 'preferences' AND p.user_id = w.user_id AND p.sub_account_id IS NULL AND p.deleted_at IS NULL
         WHERE p.data ->> 'language' IS NOT NULL
         ORDER BY w.rank, w.assigned_at, w.user_id LIMIT 1)
     ) AS language",
        &[text(&place.sub_account_id), text(&place.account_id)],
    )
    .await?;
    Ok(business_locale(row.and_then(|r| r.str("language")).as_deref(), Some(&country)))
}

pub async fn user_time_zones(db: &Db, account_id: &str, user_ids: &[String]) -> Result<HashMap<String, String>, Error> {
    if user_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let found = rows(
        db,
        "SELECT p.user_id::text AS user_id, p.data ->> 'timeZone' AS zone FROM platform_objects p
      WHERE p.account_id = $1 AND p.kind = 'preferences' AND p.user_id = ANY ($2::uuid[]) AND p.sub_account_id IS NULL AND p.deleted_at IS NULL",
        &[text(account_id), Param::array(user_ids)],
    )
    .await?;
    Ok(found.iter().filter_map(|r| Some((r.string("user_id"), r.str("zone").filter(|z| is_time_zone(z))?))).collect())
}

pub async fn phone_country(db: &Db, place: &Place) -> Result<String, Error> {
    Ok(place_country(db, place).await?.unwrap_or_else(|| DEFAULT_PHONE_COUNTRY.to_owned()))
}

pub struct PlaceMoneyText {
    pub currency: String,
    pub format: NumberFormat,
}

impl PlaceMoneyText {
    pub fn read(&self, text: &str) -> Result<i64, MoneyTextError> {
        micros_of_text(text, &self.currency, Some(&self.format))
    }
}

pub async fn place_money_text(db: &Db, place: &Place, currency: Option<&str>) -> Result<PlaceMoneyText, Error> {
    let row = one(db, "SELECT country, currency FROM client_settings WHERE sub_account_id = $1 AND account_id = $2", &[text(&place.sub_account_id), text(&place.account_id)]).await?;
    let stored = row.as_ref().and_then(|r| r.str("currency"));
    let country = row.as_ref().and_then(|r| r.str("country"));
    Ok(PlaceMoneyText { currency: currency.map(str::to_owned).or(stored).unwrap_or_else(|| "USD".to_owned()), format: number_format_of(country.as_deref()) })
}
