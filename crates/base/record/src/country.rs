// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::LazyLock;

use madops_base_core::db::{Db, Param};
use madops_base_core::error::Error;
use madops_base_schema::{self as z, Schema};
use madops_base_shared::phone::{DEFAULT_PHONE_COUNTRY, dialable_phone, example_phone};
use madops_base_shared::wall_clock::{business_locale, date_of, is_time_zone};
use madops_base_shared::words::language_of;
use madops_base_shared::{MoneyTextError, NumberFormat, micros_of_text, number_format_of};

use regex::Regex;
use serde_json::Value;

use crate::util::{Place, invalid, one, rows, text};

pub async fn place_currency(db: &Db, place: &Place) -> Result<String, Error> {
    Ok(place_currency_set(db, place).await?.unwrap_or_else(|| "USD".to_owned()))
}

pub async fn place_currency_set(db: &Db, place: &Place) -> Result<Option<String>, Error> {
    let row = one(db, "SELECT currency FROM client_settings WHERE sub_account_id = $1 AND account_id = $2", &[text(&place.sub_account_id), text(&place.account_id)]).await?;
    Ok(row.and_then(|r| r.str("currency")))
}

pub const ACCOUNT_CURRENCY: &str = "(SELECT coalesce(o.currency, a.currency, 'USD') FROM accounts a
    LEFT JOIN client_settings o ON o.account_id = a.id AND o.sub_account_id = a.operating_business_id WHERE a.id = tenancy.account_id())";

pub async fn business_name(db: &Db, place: &Place) -> Result<String, Error> {
    let row = one(
        db,
        "SELECT coalesce(nullif(btrim(s.name), ''), b.name) AS name FROM sub_accounts s LEFT JOIN brands b ON b.account_id = s.account_id AND b.id = s.brand_id WHERE s.id = $1 AND s.account_id = $2",
        &[text(&place.sub_account_id), text(&place.account_id)],
    )
    .await?;
    Ok(row.map(|r| r.string("name")).unwrap_or_default())
}

pub async fn place_country(db: &Db, place: &Place) -> Result<Option<String>, Error> {
    let row = one(db, "SELECT country FROM client_settings WHERE sub_account_id = $1 AND account_id = $2", &[text(&place.sub_account_id), text(&place.account_id)]).await?;
    Ok(row.and_then(|r| r.str("country")))
}

pub async fn place_zone(db: &Db, place: &Place) -> Result<String, Error> {
    let row = one(db, "SELECT time_zone FROM client_settings WHERE sub_account_id = $1 AND account_id = $2", &[text(&place.sub_account_id), text(&place.account_id)]).await?;
    Ok(row.and_then(|r| r.str("time_zone")).filter(|z| is_time_zone(z)).unwrap_or_else(|| "UTC".to_owned()))
}

pub async fn place_today(db: &Db, place: &Place, now: i64) -> Result<String, Error> {
    Ok(date_of(now, &place_zone(db, place).await?).into_string())
}

pub async fn account_zone(db: &Db, account_id: &str) -> Result<String, Error> {
    let row = one(
        db,
        "SELECT data ->> 'value' AS zone FROM platform_objects
      WHERE account_id = $1 AND sub_account_id IS NULL AND kind = 'setting' AND deleted_at IS NULL AND data ->> 'key' = 'general.time-zone'",
        &[text(account_id)],
    )
    .await?;
    Ok(row.and_then(|r| r.str("zone")).filter(|z| is_time_zone(z)).unwrap_or_else(|| "UTC".to_owned()))
}

pub async fn chosen_language(db: &Db, place: &Place) -> Result<Option<String>, Error> {
    let row = one(
        db,
        "WITH setting AS (
       SELECT o.sub_account_id, o.data ->> 'value' AS value, coalesce((o.data ->> 'locked')::boolean, false) AS locked
         FROM platform_objects o
        WHERE o.account_id = $2 AND o.kind = 'setting' AND o.deleted_at IS NULL AND o.data ->> 'key' = 'general.language'
          AND (o.sub_account_id = $1 OR o.sub_account_id IS NULL)
     )
     SELECT coalesce(
       (SELECT value FROM setting WHERE sub_account_id IS NOT NULL AND NOT EXISTS (SELECT 1 FROM setting WHERE sub_account_id IS NULL AND locked)),
       (SELECT value FROM setting WHERE sub_account_id IS NULL)
     ) AS language",
        &[text(&place.sub_account_id), text(&place.account_id)],
    )
    .await?;
    Ok(row.and_then(|r| r.str("language")))
}

pub async fn place_locale(db: &Db, place: &Place) -> Result<Option<String>, Error> {
    let country = place_country(db, place).await?;
    let language = chosen_language(db, place).await?;
    Ok(match country {
        Some(country) => business_locale(language.as_deref(), Some(&country)),
        None => Some(language_of(language.as_deref())).filter(|l| *l != "en").map(str::to_owned),
    })
}

async fn user_choices(db: &Db, account_id: &str, user_ids: &[String], key: &'static str) -> Result<HashMap<String, String>, Error> {
    if user_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let found = rows(
        db,
        "SELECT p.user_id::text AS user_id, p.data ->> $3 AS chosen FROM platform_objects p
      WHERE p.account_id = $1 AND p.kind = 'preferences' AND p.user_id = ANY ($2::uuid[]) AND p.sub_account_id IS NULL AND p.deleted_at IS NULL",
        &[text(account_id), Param::array(user_ids), text(key)],
    )
    .await?;
    Ok(found.iter().filter_map(|r| Some((r.string("user_id"), r.str("chosen")?))).collect())
}

pub async fn user_time_zones(db: &Db, account_id: &str, user_ids: &[String]) -> Result<HashMap<String, String>, Error> {
    let mut zones = user_choices(db, account_id, user_ids, "timeZone").await?;
    zones.retain(|_, zone| is_time_zone(zone));
    Ok(zones)
}

pub async fn user_languages(db: &Db, account_id: &str, user_ids: &[String]) -> Result<HashMap<String, String>, Error> {
    user_choices(db, account_id, user_ids, "language").await
}

pub async fn place_language(db: &Db, place: &Place) -> Result<&'static str, Error> {
    Ok(language_of(place_locale(db, place).await?.as_deref()))
}

pub async fn reader_language(db: &Db, account_id: &str, brand_id: Option<&str>, user_id: Option<&str>) -> Result<&'static str, Error> {
    if let Some(user_id) = user_id
        && let Some(chosen) = user_languages(db, account_id, &[user_id.to_owned()]).await?.remove(user_id)
    {
        return Ok(language_of(Some(&chosen)));
    }
    let found = db
        .query(
            "SELECT s.default_locale FROM brands b JOIN brand_settings s ON s.account_id = b.account_id AND s.brand_id = b.id
              WHERE b.account_id = $1 AND ($2::text IS NULL OR b.id::text = $2) ORDER BY b.is_default DESC, b.created_at LIMIT 1",
            &[Param::from(account_id), Param::from(brand_id)],
        )
        .await?;
    Ok(language_of(found.first().and_then(|r| r.str("default_locale")).as_deref()))
}

pub async fn phone_country(db: &Db, place: &Place) -> Result<String, Error> {
    Ok(place_country(db, place).await?.unwrap_or_else(|| DEFAULT_PHONE_COUNTRY.to_owned()))
}

pub fn typed_phone() -> Schema {
    z::string()
        .trim()
        .min(1)
        .message("Give a phone number, or leave it out.")
        .max(40)
        .message("That phone number is too long.")
        .describe("A phone number, with its country code or as written in the business's country; kept in E.164.")
}

pub async fn read_phones(db: &Db, place: &Place, input: &mut Value, path: &str) -> Result<(), Error> {
    static E164: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\+[1-9][0-9]{6,14}$").expect("a pattern"));
    let mut typed: Vec<(String, &mut Value)> = match input.pointer_mut(&format!("/{}", path.replace('.', "/"))) {
        Some(Value::Array(list)) => list.iter_mut().enumerate().map(|(i, phone)| (format!("{path}.{i}"), phone)).collect(),
        Some(phone) => vec![(path.to_owned(), phone)],
        None => return Ok(()),
    };
    typed.retain(|(_, phone)| phone.as_str().is_some_and(|phone| !E164.is_match(phone)));
    if typed.is_empty() {
        return Ok(());
    }
    let country = phone_country(db, place).await?;
    for (path, phone) in typed {
        let written = phone.as_str().unwrap_or_default();
        let Some(read) = dialable_phone(written, Some(&country)) else {
            return Err(invalid(path, format!("{written} is not a valid phone number. Check the digits, or write it with its country code, such as {}.", example_phone(Some(&country)))).into());
        };
        *phone = Value::String(read);
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq)]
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
