// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};

use madops_base::context::Ctx;
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::record::{Place as RecordPlace, db_of, one, place_country, rows};
use madops_base::roles::allows;
use madops_base::shared::wall_clock::{Clock, clock_of};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::RoleAction;
use serde_json::{Map, Value, json};

use crate::store::{FindOptions, find, list};
use crate::util::{derived_id, role_here};

pub const PREFERENCES: &str = "preferences";
pub const PROFILE: &str = "user-profile";
pub const LANGUAGES: [&str; 20] = ["en", "es", "fr", "de", "pt", "it", "nl", "pl", "sv", "da", "fi", "nb", "tr", "ja", "ko", "zh", "ar", "he", "fa", "ur"];
const RTL: [&str; 4] = ["ar", "he", "fa", "ur"];
pub const PREFERENCE_KEYS: [&str; 5] = ["language", "timeZone", "dateFormat", "numberFormat", "clock"];
pub const VIDEO_SEEN: &str = "onboardingVideoSeen";

pub fn default_preferences() -> Map<String, Value> {
    let mut out = Map::new();
    out.insert("language".into(), json!("en"));
    out.insert("timeZone".into(), json!("UTC"));
    out.insert("dateFormat".into(), json!("month-day-year"));
    out.insert("numberFormat".into(), json!("en"));
    out.insert(VIDEO_SEEN.into(), json!(false));
    out
}

pub fn preferences_id(account_id: &str, user_id: &str) -> String {
    derived_id(&["preferences", account_id, user_id])
}

pub fn profile_id(account_id: &str, user_id: &str) -> String {
    derived_id(&["user-profile", account_id, user_id])
}

pub fn base_language(locale: &str) -> &str {
    locale.split('-').next().unwrap_or(locale)
}

pub fn spread(onto: &mut Map<String, Value>, from: &Value) {
    if let Value::Object(map) = from {
        for (key, value) in map {
            onto.insert(key.clone(), value.clone());
        }
    }
}

pub fn preferences_answer(user_id: &str, stored: &Map<String, Value>, business: Clock) -> Value {
    let mut shown = default_preferences();
    spread(&mut shown, &Value::Object(stored.clone()));
    let clock = match stored.get("clock") {
        None | Some(Value::Null) => json!(business.as_str()),
        Some(value) => value.clone(),
    };
    shown.insert("clock".into(), clock);
    let mut saved = Map::new();
    for key in PREFERENCE_KEYS {
        saved.insert(key.into(), json!(stored.get(key).is_some()));
    }
    let language = shown.get("language").and_then(Value::as_str).unwrap_or_default().to_owned();
    let mut out = Map::new();
    out.insert("userId".into(), json!(user_id));
    for (key, value) in shown {
        out.insert(key, value);
    }
    out.insert("direction".into(), json!(if RTL.contains(&base_language(&language)) { "rtl" } else { "ltr" }));
    out.insert("saved".into(), Value::Object(saved));
    Value::Object(out)
}

pub async fn phones_of(db: &Db, user_ids: &[String]) -> Result<HashMap<String, String>, Error> {
    if user_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let found = list(db, PROFILE, "o.user_id = ANY ($2::uuid[])", &[Param::array(user_ids)]).await?;
    let mut out = HashMap::new();
    for object in found {
        let phone = object.text("phone").filter(|p| !p.is_empty());
        if let (Some(phone), Some(user_id)) = (phone, object.user_id.as_ref()) {
            out.insert(user_id.clone(), phone.to_owned());
        }
    }
    Ok(out)
}

pub async fn manages_staff(ctx: &Ctx) -> Result<bool, Error> {
    Ok(role_here(ctx).await?.is_some_and(|role| allows(&role, "users", RoleAction::ManageSettings)))
}

pub async fn sees_phone_objects(ctx: Ctx, ids: Vec<String>) -> Result<HashSet<String>, Error> {
    let me = (ctx.tenant.principal.kind == PrincipalKind::User).then(|| ctx.tenant.principal.id.clone());
    let all = manages_staff(&ctx).await?;
    let found = rows(
        db_of(&ctx)?,
        "SELECT x.id, coalesce(o.user_id::text, (
         SELECT coalesce(l.after ->> 'userId', l.before ->> 'userId') FROM activity_log_lines l
          WHERE l.account_id = tenancy.account_id() AND l.record_id = x.id AND coalesce(l.after ->> 'userId', l.before ->> 'userId') IS NOT NULL LIMIT 1)) AS user_id
       FROM unnest($1::uuid[]) AS x(id) LEFT JOIN platform_objects o ON o.account_id = tenancy.account_id() AND o.id = x.id",
        &[Param::array(&ids)],
    )
    .await?;
    Ok(found
        .iter()
        .filter(|row| {
            let user_id = row.str("user_id");
            all || (user_id.is_some() && user_id == me)
        })
        .map(|row| row.string("id"))
        .collect())
}

pub async fn stored_preferences(db: &Db, account_id: &str, user_id: &str) -> Result<Map<String, Value>, Error> {
    let found = find(db, PREFERENCES, &preferences_id(account_id, user_id), FindOptions { account_id: Some(account_id), ..FindOptions::default() }).await?;
    Ok(found.map(|object| object.data_map()).unwrap_or_default())
}

pub async fn preferences_of(db: &Db, account_id: &str, user_id: &str) -> Result<Map<String, Value>, Error> {
    let mut out = default_preferences();
    spread(&mut out, &Value::Object(stored_preferences(db, account_id, user_id).await?));
    Ok(out)
}

pub async fn business_clock(db: &Db, account_id: &str, sub_account_id: Option<&str>) -> Result<Clock, Error> {
    let Some(sub) = sub_account_id else { return Ok(Clock::H12) };
    let country = place_country(db, &RecordPlace::new(sub, account_id)).await?;
    Ok(clock_of(country.as_deref()).unwrap_or(Clock::H12))
}

fn clock_named(value: Option<&Value>) -> Option<Clock> {
    match value.and_then(Value::as_str) {
        Some("12h") => Some(Clock::H12),
        Some("24h") => Some(Clock::H24),
        _ => None,
    }
}

pub async fn clock_for(db: &Db, account_id: &str, user_id: &str, sub_account_id: Option<&str>) -> Result<Clock, Error> {
    match clock_named(preferences_of(db, account_id, user_id).await?.get("clock")) {
        Some(clock) => Ok(clock),
        None => business_clock(db, account_id, sub_account_id).await,
    }
}

pub async fn time_zone_for(db: &Db, account_id: &str, user_id: &str, sub_account_id: Option<&str>) -> Result<String, Error> {
    if let Some(Value::String(chosen)) = stored_preferences(db, account_id, user_id).await?.get("timeZone") {
        return Ok(chosen.clone());
    }
    let place = match sub_account_id {
        None => None,
        Some(sub) => one(db, "SELECT time_zone FROM client_settings WHERE sub_account_id = $1 AND account_id = $2", &[Param::from(sub), Param::from(account_id)]).await?,
    };
    Ok(place.and_then(|row| row.str("time_zone")).unwrap_or_else(|| "UTC".to_owned()))
}
