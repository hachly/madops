// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::context::Ctx;
use madops_base::db::Db;
use madops_base::error::{Error, ToolError};
use madops_base::params;
use madops_base::record::Place;
use madops_base::seams::declared::payments::OrdersDue;
use madops_base::seams::declared::platform::BusinessHoursOf;
use madops_base::shared::postal_address::address_text;
use madops_base::shared::wall_clock::{add_days, date_of, day_in_words, instant_at, weekday_of};
use madops_base::tool::RoleAction;
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::common::{db_of, invalid, place_of, sql_rows};
use crate::returns::left_to_send;
use crate::store::orders_out;
use crate::schemas::{local_date, postal_address, weekday};
use crate::tax::{Buyer, in_place};
use crate::tools::sales::seen;
use crate::util::{arr, filled, get, s, st, strings, unique};

pub const WEEKDAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];
const DAYS_AHEAD: i64 = 365;
const DAYS_CLOSED: i64 = 3 * DAYS_AHEAD;

pub fn postal_code(text: &str) -> String {
    text.split_whitespace().collect::<String>().to_uppercase()
}

fn among(codes: &[String], given: Option<&str>) -> bool {
    let given = postal_code(given.unwrap_or_default());
    codes.iter().any(|code| match code.strip_suffix('*') {
        Some(start) => given.starts_with(start),
        None => given == *code || given.split('-').next() == Some(code),
    })
}

pub fn delivers_to(rate: &Value, to: &Buyer) -> bool {
    let countries = arr(rate, "countries");
    let codes = strings(rate, "postal_codes");
    (countries.is_empty() || countries.iter().any(|x| x.as_str() == to.country.as_deref())) && in_place(rate, to) && (codes.is_empty() || among(&codes, to.postal_code.as_deref()))
}

pub fn nearness(rate: &Value) -> i64 {
    i64::from(!get(rate, "region").is_null()) + 2 * i64::from(!get(rate, "city").is_null()) + 4 * i64::from(!arr(rate, "postal_codes").is_empty())
}

fn comes_on(days: &[String], day: &str) -> bool {
    weekday_of(day).and_then(|n| WEEKDAYS.get(n as usize)).is_some_and(|name| days.iter().any(|d| d == name))
}

pub async fn closed_dates(ctx: &Ctx, db: &Db, place: &Place) -> Result<Vec<String>, Error> {
    let Some(hours) = ctx.services.seams().find::<dyn BusinessHoursOf>() else { return Ok(Vec::new()) };
    let hours = hours.of(db, &place.account_id, &place.sub_account_id, ctx.now()).await?;
    Ok(arr(&hours, "exceptions").iter().filter(|date| arr(date, "windows").is_empty()).filter_map(|date| s(date, "date")).collect())
}

pub fn next_day(rate: &Value, closed: &[String], from: &str) -> Option<String> {
    let days = strings(rate, "days");
    (0..=DAYS_CLOSED).map(|n| add_days(from, n).into_string()).find(|day| (days.is_empty() || comes_on(&days, day)) && !closed.contains(day))
}

pub fn first_day(rate: &Value, now: i64, zone: &str, closed: &[String], told: Option<&str>) -> Option<String> {
    if arr(rate, "days").is_empty() && !told.is_some_and(|day| closed.iter().any(|date| date == day)) {
        return None;
    }
    let today = date_of(now, zone).into_string();
    let late = s(rate, "cutoff").is_some_and(|cutoff| instant_at(&today, &cutoff, zone) <= now);
    let from = add_days(&today, i64::from(late)).into_string();
    Some(next_day(rate, closed, &from).unwrap_or_else(|| add_days(&from, DAYS_CLOSED).into_string()))
}

pub fn any_rate(rates: &[Value], closed: &[String], day: &str) -> Value {
    let days: Vec<&[Value]> = rates.iter().filter(|rate| s(rate, "kind").as_deref() != Some("pickup")).map(|rate| arr(rate, "days")).collect();
    if days.iter().any(|days| days.is_empty()) || !closed.iter().any(|date| date == day) { Value::Null } else { json!({ "days": days.concat() }) }
}

pub fn day_problem(rate: &Value, first: &str, closed: &[String], day: Option<&str>) -> Option<String> {
    let Some(day) = day else { return Some("Choose the day of delivery.".to_owned()) };
    if day < first {
        return Some(format!("The first day of delivery is {}.", day_in_words(first)));
    }
    if day > add_days(first, DAYS_AHEAD).as_str() {
        return Some("Choose a day of delivery within a year.".to_owned());
    }
    let next = next_day(rate, closed, day);
    if next.as_deref() == Some(day) {
        return None;
    }
    let then = next.map_or_else(|| "Choose another day.".to_owned(), |next| format!("The next possible day is {}.", day_in_words(&next)));
    Some(format!("No delivery on {}. {then}", day_in_words(day)))
}

pub struct DueOrders;

#[async_trait]
impl OrdersDue for DueOrders {
    async fn on(&self, ctx: &Ctx, days: &[String]) -> Result<Vec<(String, i64)>, Error> {
        if days.is_empty() || !ctx.services.may_do("orders", RoleAction::View).await? {
            return Ok(Vec::new());
        }
        let place = place_of(ctx)?;
        let found = sql_rows(
            db_of(ctx)?,
            "SELECT o.*, coalesce(o.delivery, c.customer)->'delivery'->>'day' AS day FROM payments.orders o JOIN payments.checkouts c ON c.id = o.checkout_id AND c.sub_account_id = o.sub_account_id AND c.account_id = o.account_id WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.deleted_at IS NULL AND coalesce(o.delivery, c.customer)->'delivery'->>'day' = ANY ($3::text[])
               AND (NOT EXISTS (SELECT 1 FROM payments.payments p WHERE p.sub_account_id = o.sub_account_id AND p.account_id = o.account_id AND p.order_id = o.id AND p.deleted_at IS NULL AND p.status = 'failed')
                 OR EXISTS (SELECT 1 FROM payments.payments p WHERE p.sub_account_id = o.sub_account_id AND p.account_id = o.account_id AND p.order_id = o.id AND p.deleted_at IS NULL AND p.status <> 'failed'))",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), days.to_vec()],
        )
        .await?;
        let visible = seen(ctx, &place, &found.iter().map(|row| s(row, "contact_id")).collect::<Vec<_>>()).await?;
        let told = orders_out(db_of(ctx)?, &place, &found).await?;
        let due: Vec<String> = found
            .iter()
            .zip(&told)
            .filter(|(row, told)| st(told, "status") != "refunded" && s(row, "contact_id").is_none_or(|id| visible.has(&id)) && arr(row, "lines").iter().any(|line| left_to_send(line) > 0))
            .filter_map(|(row, _)| s(row, "day"))
            .collect();
        Ok(days.iter().map(|day| (day.clone(), due.iter().filter(|d| *d == day).count() as i64)).filter(|(_, orders)| *orders > 0).collect())
    }
}

pub fn delivery_of(customer: &Value, pickup: bool) -> Value {
    let given = get(customer, "delivery");
    let buyer = Some(["firstName", "lastName"].iter().filter_map(|key| filled(customer, key)).collect::<Vec<_>>().join(" ")).filter(|name| !name.is_empty());
    let recipient = filled(given, "name");
    json!({
        "phone": filled(given, "phone").or_else(|| filled(customer, "phone").filter(|_| recipient.is_none())),
        "name": recipient.or_else(|| buyer.clone()),
        "buyer": buyer,
        "rate": get(customer, "shippingRate"),
        "address": if pickup { &Value::Null } else { get(customer, "address") },
        "day": get(given, "day"),
        "note": get(given, "note"),
        "rateNow": get(given, "rateNow"),
    })
}

pub fn is_delivered(customer: &Value, shipped: bool, pickup: bool) -> bool {
    shipped || pickup || get(customer, "delivery").is_object()
}

pub fn delivery_facts(customer: &Value, shipped: bool, pickup: bool) -> Value {
    if !is_delivered(customer, shipped, pickup) {
        return json!({});
    }
    let to = delivery_of(customer, pickup);
    json!({ "deliveryName": to["name"], "deliveryPhone": to["phone"], "deliveryAddress": address_text(&to["address"]), "deliveryDay": to["day"], "deliveryNote": to["note"] })
}

pub fn told_by_form(checkout: &Value) -> bool {
    !get(checkout, "reference").is_null() && get(get(checkout, "customer"), "delivery").is_object()
}

pub fn handed_over(customer: &mut Value, delivery: &Value) {
    let mut kept = delivery.clone();
    if let Some(address) = kept.as_object_mut().and_then(|parts| parts.shift_remove("address")) {
        customer["address"] = address;
    }
    customer["delivery"] = kept;
}

pub fn delivery_input() -> Schema {
    z::object([
        ("name", z::string().trim().optional()),
        ("phone", z::string().trim().optional()),
        ("address", postal_address().optional()),
        ("day", local_date().optional()),
        ("note", z::string().trim().optional()),
    ])
}

pub fn served(input: &Value, row: &Value, pickup: bool) -> Result<(Vec<String>, Vec<String>, Option<String>), ToolError> {
    let codes: Vec<String> = match input.get("postalCodes") {
        Some(_) => unique(strings(input, "postalCodes").iter().map(|code| postal_code(code)).filter(|code| !code.trim_end_matches('*').is_empty())),
        None => strings(row, "postal_codes"),
    };
    let days: Vec<String> = match input.get("days") {
        Some(_) => WEEKDAYS.iter().filter(|day| arr(input, "days").iter().any(|d| d == *day)).map(|day| (*day).to_owned()).collect(),
        None => strings(row, "days"),
    };
    let cutoff = if input.get("cutoff").is_some() { s(input, "cutoff") } else { s(row, "cutoff") };
    if pickup && !(codes.is_empty() && days.is_empty() && cutoff.is_none()) {
        return Err(invalid("kind", "ZIP codes, days and a last time to order are for delivery, not for pickup."));
    }
    if cutoff.is_some() && days.is_empty() {
        return Err(invalid("cutoff", "A last time to order the same day needs the days of delivery."));
    }
    Ok((codes, days, cutoff))
}

pub fn served_input() -> Vec<(&'static str, Schema)> {
    vec![
        ("postalCodes", z::array(z::string().trim().min(1).max(20)).max(2000).optional().describe("The ZIP or postal codes it delivers to, * at the end for every code that starts so (97*). None: everywhere in its countries.")),
        ("days", z::array(weekday()).max(7).optional().describe("The days of the week it delivers. The buyer then chooses the day before paying. None: no day is asked.")),
        ("cutoff", z::string().regex("^([01][0-9]|2[0-3]):[0-5][0-9]$", Some("a time as 14:00")).nullable().optional().describe("The time, in the business's time zone, after which an order no longer comes the same day.")),
    ]
}
