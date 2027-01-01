// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use madops_base::{
    Platform,
    db::Param,
    error::Error,
    front::log::report_error,
    indexmap::IndexSet,
    params,
    seams::{
        declared::wallet::{
            self, BigInt, BilledFee, BilledRecord, FeeBilling, ProviderBilling, ProviderFee,
            ProviderRecord,
        },
        twilio::{fee_kind_of, put_exchange},
    },
    z::value_string,
};
use serde_json::Value;

use crate::{
    Twilio,
    client::Call,
    fx::{Ecb, no_rate, price_micros_exact, usd_micros_exact},
};

pub(crate) fn entries<'a>(v: &'a Value, key: &str) -> Result<&'a [Value], Error> {
    let kind = match &v[key] {
        Value::Null | Value::String(_) => return Ok(&[]),
        Value::Array(items) => return Ok(items),
        Value::Bool(b) => format!("boolean {b}"),
        Value::Number(_) => format!("number {}", value_string(&v[key])),
        Value::Object(_) => "object".into(),
    };
    Err(Error::other(format!(
        "{kind} is not iterable (cannot read property Symbol(Symbol.iterator))"
    )))
}

pub(crate) fn provide(platform: &Platform, twilio: Option<Arc<Twilio>>) {
    let seams = &platform.seams;
    #[cfg(feature = "harness")]
    if twilio.is_none()
        && let Some(bridge) = madops_base::harness::bridge(seams)
    {
        if wallet::provider_billing(seams).is_none() {
            wallet::put_provider_billing(
                seams,
                Arc::new(wallet::bridged::BridgedProviderBilling::new(bridge)),
            );
        }
        return;
    }
    put_exchange(seams, Arc::new(Ecb::new(platform)));
    if let Some(twilio) = &twilio {
        wallet::put_own_supplier_rates(seams, twilio.clone());
    }
    wallet::put_provider_billing(seams, Arc::new(Billing(twilio)));
}

#[derive(Clone)]
struct Billing(Option<Arc<Twilio>>);

fn legacy_cost(cost: BigInt) -> Result<i64, Error> {
    i64::try_from(&cost)
        .map_err(|_| Error::other(format!("Twilio gave a price we cannot read: {cost}")))
}

#[async_trait]
impl ProviderBilling for Billing {
    async fn records(&self, provider: &str, day: &str) -> Result<Option<Vec<BilledRecord>>, Error> {
        let Some(records) = self.records_exact(provider, day).await? else {
            return Ok(None);
        };
        let mut out = Vec::with_capacity(records.len());
        for record in records {
            out.push(BilledRecord {
                reference: record.reference,
                parent: record.parent,
                app_leg: record.app_leg,
                unpriced: record.unpriced,
                cost: legacy_cost(record.cost)?,
            });
        }
        Ok(Some(out))
    }

    async fn records_exact(
        &self,
        provider: &str,
        day: &str,
    ) -> Result<Option<Vec<ProviderRecord>>, Error> {
        match &self.0 {
            Some(twilio) if provider == "twilio" => twilio.billed_on(day).await.map(Some),
            _ => Ok(None),
        }
    }

    fn fees(&self) -> Option<Arc<dyn FeeBilling>> {
        Some(Arc::new(self.clone()))
    }
}

#[async_trait]
impl FeeBilling for Billing {
    fn provider(&self) -> &str {
        "twilio"
    }

    fn kind_of(&self, item: &str) -> Option<String> {
        fee_kind_of(item).map(|kind| kind.as_str().into())
    }

    async fn billed(&self, day: &str) -> Result<Option<Vec<BilledFee>>, Error> {
        let Some(fees) = self.billed_exact(day).await? else {
            return Ok(None);
        };
        let mut out = Vec::with_capacity(fees.len());
        for fee in fees {
            out.push(BilledFee {
                sub_account_id: fee.sub_account_id,
                kind: fee.kind,
                cost: legacy_cost(fee.cost)?,
            });
        }
        Ok(Some(out))
    }

    async fn billed_exact(&self, day: &str) -> Result<Option<Vec<ProviderFee>>, Error> {
        let Some(twilio) = &self.0 else {
            return Ok(None);
        };
        let fees = twilio.fees_on(day).await?;
        if fees.is_empty() {
            return Ok(Some(vec![]));
        }
        let accounts: IndexSet<_> = fees.iter().map(|fee| fee.account.as_str()).collect();
        let rows = twilio
            .query(
                "SELECT DISTINCT ON (data ->> 'account') data ->> 'account' AS account, sub_account_id::text
               FROM phone.objects
              WHERE kind = 'carrier-account' AND key = 'twilio' AND deleted_at IS NULL AND sub_account_id IS NOT NULL AND data ->> 'account' = ANY ($1::text[])
              ORDER BY data ->> 'account', created_at",
                &[Param::array(&accounts.into_iter().collect::<Vec<_>>())],
            )
            .await?;
        let subs: HashMap<_, _> = rows
            .iter()
            .map(|row| (row.string("account"), row.string("sub_account_id")))
            .collect();
        let mut billed = vec![];
        for fee in fees {
            if let Some(sub_account_id) = subs.get(&fee.account) {
                billed.push(ProviderFee {
                    sub_account_id: sub_account_id.clone(),
                    kind: fee.kind.as_str().into(),
                    cost: fee.cost,
                });
            }
        }
        Ok(Some(billed))
    }
}

impl Twilio {
    pub(crate) async fn billing_pages(
        &self,
        mut path: String,
        key: &str,
    ) -> Result<Vec<Value>, Error> {
        let mut out = vec![];
        while !path.is_empty() {
            let mut page = self.request(Call::new("GET", path)).await?;
            if let Some(items) = page.get_mut(key).and_then(Value::as_array_mut) {
                out.append(items);
            } else if key == "usage_records" {
                entries(&page, key)?;
            }
            path = page["next_page_uri"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
        }
        Ok(out)
    }

    async fn billed_on(&self, day: &str) -> Result<Vec<ProviderRecord>, Error> {
        let rows = self
            .query(
                "SELECT account_sid FROM (
                SELECT account_sid FROM twilio.accounts WHERE parent_sid <> account_sid
                UNION SELECT account_sid FROM twilio.numbers
                UNION SELECT account_sid FROM twilio.sends WHERE created_at >= $1::date AND created_at < $1::date + 1
                UNION SELECT account_sid FROM twilio.calls WHERE created_at >= $1::date AND created_at < $1::date + 1) ours
              WHERE account_sid NOT IN (SELECT account_sid FROM twilio.accounts WHERE parent_sid = account_sid)",
                params![day],
            )
            .await?;
        let mut accounts: IndexSet<_> = self.parents().into_iter().map(str::to_owned).collect();
        accounts.extend(rows.iter().map(|row| row.string("account_sid")));
        let joined: HashMap<String, String> = self
            .query("SELECT call_sid, substr(joins, 6) AS parent FROM twilio.calls WHERE joins LIKE 'call-%'", &[])
            .await?
            .iter()
            .map(|row| (row.string("call_sid"), row.string("parent")))
            .collect();
        let mut records = vec![];
        let mut day_rates = None;
        for account in accounts {
            for (endpoint, key, what) in [
                ("Messages.json?DateSent", "messages", "message"),
                ("Calls.json?StartTime", "calls", "call"),
            ] {
                let path = format!("/2010-04-01/Accounts/{account}/{endpoint}={day}&PageSize=1000");
                for item in self.billing_pages(path, key).await? {
                    if item.is_null() {
                        return Err(Error::other(
                            "Cannot read properties of null (reading 'sid')",
                        ));
                    }
                    let Some(sid) = item["sid"].as_str() else {
                        continue;
                    };
                    let price = item["price"].as_str().filter(|price| !price.is_empty());
                    if price.is_none()
                        && matches!(
                            item["status"].as_str(),
                            Some("failed" | "canceled" | "busy" | "no-answer")
                        )
                    {
                        continue;
                    }
                    let unpriced = price.is_none();
                    let price = price.unwrap_or("0");
                    let unit = item["price_unit"].as_str().filter(|_| !unpriced).unwrap_or("USD").to_uppercase();
                    let cost = if unit == "USD" {
                        price_micros_exact(price)?
                    } else {
                        let refused = |why: Option<&str>| {
                            Error::other(format!(
                                "Twilio priced {what} {sid} in {unit}, not USD, and {}",
                                no_rate(&unit, why)
                            ))
                        };
                        let rates = match &day_rates {
                            Some(rates) => rates,
                            None => day_rates.insert(
                                self.prices
                                    .exchange
                                    .rates_on(day)
                                    .await
                                    .map_err(|error| refused(Some(&error.to_string())))?,
                            ),
                        };
                        usd_micros_exact(price, &unit, rates)?.ok_or_else(|| refused(None))?
                    };
                    let parent = item["parent_call_sid"]
                        .as_str()
                        .filter(|sid| !sid.is_empty())
                        .map(str::to_owned)
                        .or_else(|| joined.get(sid).cloned());
                    records.push(ProviderRecord {
                        reference: sid.to_owned(),
                        cost: if cost < BigInt::ZERO { -cost } else { cost },
                        parent: Some(parent),
                        account: Some(account.clone()),
                        app_leg: item["direction"].as_str().is_some_and(|way| way.starts_with("outbound"))
                            && item["to"].as_str().is_some_and(|to| to.starts_with("client:") || to.starts_with("sip:")),
                        unpriced,
                    });
                }
            }
            if self.parents().contains(&account.as_str()) {
                continue;
            }
            let numbers = format!("/2010-04-01/Accounts/{account}/IncomingPhoneNumbers.json?PageSize=1000");
            for held in self.billing_pages(numbers, "incoming_phone_numbers").await? {
                let number = held["phone_number"].as_str().unwrap_or_default();
                if self.number(number).await?.is_none_or(|known| known.account_sid != account) {
                    report_error("twilio", &format!("twilio: {number} in {account} is paid for every month, but madOps does not know it"));
                }
            }
        }
        Ok(records)
    }
}
