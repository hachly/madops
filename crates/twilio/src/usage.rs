// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::{
    error::Error,
    indexmap::IndexMap,
    js::date_parse,
    params,
    seams::{
        declared::wallet::BigInt,
        twilio::{ExchangeRates, FeeKind},
    },
    shared::js::number,
    z::value_string,
};
use serde_json::Value;

use crate::{
    Twilio,
    fx::{fixed_six, no_rate, price_micros_exact, usd_micros_exact},
};

fn category(record: &Value, day: &str) -> Result<Option<FeeKind>, Error> {
    if record.is_null() {
        return Err(Error::other(
            "Cannot read properties of null (reading 'category')",
        ));
    }
    if record["start_date"].as_str() != Some(day) {
        return Ok(None);
    }
    Ok(match record["category"].as_str().unwrap_or_default() {
        "phonenumbers-local"
        | "phonenumbers-mobile"
        | "phonenumbers-tollfree"
        | "phonenumbers-setups" => Some(FeeKind::NumberMonth),
        "a2p-registration-fees" => Some(FeeKind::A2p),
        "failed-message-processing-fee" => Some(FeeKind::FailedMessages),
        _ => None,
    })
}

pub(crate) struct AccountFee {
    pub(crate) account: String,
    pub(crate) kind: FeeKind,
    pub(crate) cost: BigInt,
    count: f64,
}

fn fees_of(
    account: &str,
    day: &str,
    records: &[Value],
    rates: Option<&ExchangeRates>,
) -> Result<Vec<AccountFee>, Error> {
    let end = date_parse(&format!("{day}T00:00:00Z")).map(|start| start + 86_400_000);
    let mut fees = IndexMap::new();
    for record in records {
        let Some(kind) = category(record, day)? else {
            continue;
        };
        let category = value_string(&record["category"]);
        let as_of = record["as_of"].as_str().and_then(date_parse);
        if !as_of.zip(end).is_some_and(|(at, end)| at >= end) {
            let shown = record
                .get("as_of")
                .map_or_else(|| "undefined".into(), value_string);
            return Err(Error::other(format!(
                "Twilio's {category} usage of {day} in {account} is up to date only as of {shown}"
            )));
        }
        let unit = record["price_unit"]
            .as_str()
            .unwrap_or("USD")
            .to_uppercase();
        let price = match record["price"].as_f64() {
            Some(n) => fixed_six(n),
            None => record["price"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or("0")
                .to_owned(),
        };
        let cost = if unit == "USD" {
            Some(price_micros_exact(&price)?)
        } else if let Some(rates) = rates {
            usd_micros_exact(&price, &unit, rates)?
        } else {
            None
        }
        .ok_or_else(|| {
            Error::other(format!(
                "Twilio priced its {category} usage of {day} in {unit}, not USD, and {}",
                no_rate(&unit, None)
            ))
        })?;
        let count = record["count"]
            .as_f64()
            .or_else(|| record["count"].as_str().map(number).filter(|n| !n.is_nan()))
            .unwrap_or_default();
        let fee = fees.entry(kind).or_insert_with(|| AccountFee {
            account: account.to_owned(),
            kind,
            cost: BigInt::ZERO,
            count: 0.0,
        });
        fee.cost += cost;
        fee.count += count;
    }
    Ok(fees.into_values().collect())
}

impl Twilio {
    pub(crate) async fn fees_on(&self, day: &str) -> Result<Vec<AccountFee>, Error> {
        let rows = self
            .query(
                "SELECT account_sid FROM twilio.accounts WHERE account_sid <> parent_sid
             UNION SELECT account_sid FROM twilio.numbers
             UNION SELECT account_sid FROM twilio.reviews
             EXCEPT SELECT account_sid FROM twilio.accounts
              WHERE account_sid = parent_sid OR created_at >= ($1::date + 1)::timestamp AT TIME ZONE 'UTC'
             ORDER BY account_sid",
                params![day],
            )
            .await?;
        let parents = self.parents();
        let mut day_rates = None;
        let mut out = vec![];
        for row in rows {
            let account = row.string("account_sid");
            if parents.contains(&account.as_str()) {
                continue;
            }
            let path = format!(
                "/2010-04-01/Accounts/{account}/Usage/Records/Daily.json?StartDate={day}&EndDate={day}&IncludeSubaccounts=false&PageSize=1000"
            );
            let records = self.billing_pages(path, "usage_records").await?;
            for record in &records {
                if day_rates.is_some() {
                    break;
                }
                if category(record, day)?.is_none() {
                    continue;
                }
                let Some(unit) = record["price_unit"]
                    .as_str()
                    .map(str::to_uppercase)
                    .filter(|u| u != "USD")
                else {
                    continue;
                };
                day_rates = Some(self.prices.exchange.rates_on(day).await.map_err(|error| {
                    Error::other(format!(
                        "Twilio priced the usage of {day} in {account} in {unit}, not USD, and {}",
                        no_rate(&unit, Some(&error.to_string()))
                    ))
                })?);
            }
            out.extend(fees_of(&account, day, &records, day_rates.as_ref())?);
        }
        Ok(out)
    }
}
