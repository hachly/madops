// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Instant;

use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::params;
use madops_base::record::{Place, standard_values};
use madops_base::seams::payment_providers::{PaymentProvider, TaxAddress, tax_ppm_at};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::common::{account_in, invalid, provider_error, sales_account, settings_of};
use crate::deps::Deps;
use crate::money::{add, allot, share};
use crate::regions::same_region;
use crate::store::tax_rates;
use crate::util::{arr, b, get, num, s, st};

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Rate {
    pub rate_bps: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate_ppm: Option<i64>,
}

impl Rate {
    pub fn exact(ppm: i64) -> Self {
        Self { rate_bps: (ppm + 50) / 100, rate_ppm: (ppm % 100 != 0).then_some(ppm) }
    }

    pub fn given(bps: f64) -> Option<Self> {
        let ppm = bps * 100.0;
        ((ppm - ppm.round()).abs() < 1e-6).then(|| Self::exact(ppm.round() as i64))
    }

    pub fn kept(bps: &Value, ppm: &Value) -> Self {
        let whole = Self::exact(num(bps) * 100);
        ppm.as_i64().map(Self::exact).filter(|exact| exact.rate_bps == whole.rate_bps).unwrap_or(whole)
    }

    pub fn of_row(row: &Value) -> Self {
        Self::kept(get(row, "rate_bps"), get(row, "rate_ppm"))
    }

    pub fn of_line(line: &Value) -> Self {
        Self::kept(get(line, "taxRateBps"), get(line, "taxRatePpm"))
    }

    pub fn on_line(self, line: &mut Value) {
        line["taxRateBps"] = json!(self.rate_bps);
        if let Some(ppm) = self.rate_ppm {
            line["taxRatePpm"] = json!(ppm);
        }
    }

    pub fn ppm(self) -> i64 {
        self.rate_ppm.unwrap_or(self.rate_bps * 100)
    }

    pub fn bps(self) -> Value {
        madops_base::json::num(self.ppm() as f64 / 100.0)
    }

    pub fn percent(self) -> f64 {
        self.ppm() as f64 / 10_000.0
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Buyer {
    pub country: Option<String>,
    pub region: Option<String>,
    pub city: Option<String>,
    pub postal_code: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub own_postcode: bool,
}

pub fn no_buyer() -> Buyer {
    Buyer::default()
}

fn text(v: Option<&Value>) -> Option<String> {
    let t = madops_base::shared::js::trim(v?.as_str()?);
    (!t.is_empty()).then(|| t.to_owned())
}

pub fn buyer_at(address: Option<&Value>, city: Option<&str>) -> Buyer {
    let field = |k: &str| address.and_then(|a| a.get(k));
    let country = text(field("country"));
    Buyer {
        country: country.map(|c| c.to_uppercase()),
        region: text(field("region")),
        city: text(field("city")).or_else(|| city.and_then(|c| text(Some(&json!(c))))),
        postal_code: text(field("postalCode")),
        own_postcode: field("ownPostcode").is_some_and(|v| v == &Value::Bool(true)),
    }
}

pub async fn business_buyer(db: &Db, place: &Place) -> Result<Buyer, Error> {
    let rows = db
        .query(
            "SELECT address, country FROM client_settings WHERE sub_account_id = $1 AND account_id = $2",
            params![place.sub_account_id.as_str(), place.account_id.as_str()],
        )
        .await?;
    let Some(row) = rows.first().map(|r| r.to_json()) else { return Ok(no_buyer()) };
    let mut buyer = buyer_at(Some(get(&row, "address")), None);
    if buyer.country.is_none() {
        buyer.country = text(row.get("country")).map(|c| c.to_uppercase());
    }
    Ok(buyer)
}

pub async fn contact_buyer(db: &Db, place: &Place, contact_id: Option<&str>) -> Result<Buyer, Error> {
    billed_buyer(db, place, None, contact_id).await
}

pub async fn billed_buyer(db: &Db, place: &Place, company_id: Option<&str>, contact_id: Option<&str>) -> Result<Buyer, Error> {
    or_the_shop(db, place, billed_place(db, place, company_id, contact_id).await?).await
}

pub async fn billed_place(db: &Db, place: &Place, company_id: Option<&str>, contact_id: Option<&str>) -> Result<Buyer, Error> {
    if let Some(company_id) = company_id {
        let company = record_place(db, place, "company", company_id).await?.0;
        if company.country.is_some() || company.region.is_some() {
            return Ok(company);
        }
    }
    Ok(contact_place(db, place, contact_id).await?.0)
}

pub async fn contact_buyer_as_given(db: &Db, place: &Place, contact_id: &str) -> Result<Buyer, Error> {
    let buyer = contact_place(db, place, Some(contact_id)).await?.0;
    if buyer.country.is_some() { Ok(buyer) } else { or_the_shop(db, place, buyer).await }
}

pub async fn or_the_shop(db: &Db, place: &Place, buyer: Buyer) -> Result<Buyer, Error> {
    if buyer.country.is_some() && buyer.region.is_some() {
        return Ok(buyer);
    }
    let shop = business_buyer(db, place).await?;
    if let Some(country) = &buyer.country
        && (shop.region.is_none() || !same(shop.country.as_deref(), country))
    {
        return Ok(buyer);
    }
    let near = if buyer.country.is_some() { buyer.postal_code.is_none() } else { buyer.region.is_none() || same_region(buyer.region.as_deref(), shop.region.as_deref().unwrap_or_default()) };
    Ok(Buyer {
        country: shop.country,
        own_postcode: buyer.region.is_none() && shop.region.is_some() && buyer.postal_code.is_some(),
        region: buyer.region.or(shop.region),
        city: buyer.city.or(shop.city.filter(|_| near)),
        postal_code: buyer.postal_code.or(shop.postal_code.filter(|_| near)),
    })
}

async fn contact_place(db: &Db, place: &Place, contact_id: Option<&str>) -> Result<(Buyer, Option<String>), Error> {
    match contact_id {
        Some(contact_id) => record_place(db, place, "contact", contact_id).await,
        None => Ok((no_buyer(), None)),
    }
}

async fn record_place(db: &Db, place: &Place, kind: &str, id: &str) -> Result<(Buyer, Option<String>), Error> {
    let found = standard_values(db, place, kind, &[id.to_owned()], &["address".to_owned(), "city".to_owned()], kind == "company").await?;
    let values = found.get(id);
    let raw = values.and_then(|v| v.get("address"));
    let address = raw.filter(|r| r.is_object());
    let city = text(values.and_then(|v| v.get("city")));
    let buyer = buyer_at(address, city.as_deref());
    let kept = match address {
        Some(a) if text(a.get("country")).is_some() => Some(key(&buyer_at(Some(a), None))),
        _ => None,
    };
    Ok((buyer, kept))
}

fn key(buyer: &Buyer) -> String {
    madops_base::json::stringify(&json!([
        buyer.country,
        buyer.region.as_ref().map(|r| r.to_lowercase()),
        buyer.city.as_ref().map(|c| c.to_lowercase()),
        buyer.postal_code.as_ref().map(|p| p.to_uppercase()),
    ]))
}

fn same(a: Option<&str>, b: &str) -> bool {
    a.is_some_and(|a| a.to_lowercase() == b.to_lowercase())
}

pub fn in_place(rate: &Value, buyer: &Buyer) -> bool {
    s(rate, "region").is_none_or(|region| same_region(buyer.region.as_deref(), &region)) && s(rate, "city").is_none_or(|city| same(buyer.city.as_deref(), &city))
}

fn fits(rate: &Value, product_id: Option<&str>, buyer: &Buyer) -> i64 {
    let products = arr(rate, "product_ids");
    if !products.is_empty() && product_id.is_none_or(|p| !products.iter().any(|x| x.as_str() == Some(p))) {
        return -1;
    }
    let country = s(rate, "country");
    let region = s(rate, "region");
    let city = s(rate, "city");
    if let Some(country) = &country {
        if buyer.country.is_some() && !same(buyer.country.as_deref(), country) {
            return -1;
        }
        if !in_place(rate, buyer) {
            return -1;
        }
        if region.is_none() && city.is_none() && buyer.country.is_none() {
            return -1;
        }
    }
    (if products.is_empty() { 0 } else { 8 }) + (if city.is_some() { 4 } else { 0 }) + (if region.is_some() { 2 } else { 0 }) + (if country.is_some() { 1 } else { 0 })
}

pub fn rate_for<'a>(rates: &'a [Value], product_id: Option<&str>, buyer: &Buyer) -> Option<&'a Value> {
    let mut best = None;
    let mut score = -1;
    for rate in rates {
        let s = fits(rate, product_id, buyer);
        if s > score {
            best = Some(rate);
            score = s;
        }
    }
    best
}

const AUTO_RATE_MS: u128 = 10 * 60_000;
const AUTO_RATES_KEPT: usize = 5_000;

struct AutoRates {
    order: VecDeque<String>,
    kept: HashMap<String, (Instant, i64)>,
}

static AUTO_RATES: LazyLock<Mutex<AutoRates>> = LazyLock::new(|| Mutex::new(AutoRates { order: VecDeque::new(), kept: HashMap::new() }));

#[derive(Clone)]
pub struct AutoTax {
    pub label: String,
    provider: Arc<dyn PaymentProvider>,
    provider_account_id: String,
    on_delivery: bool,
    refused: Arc<Mutex<Option<String>>>,
    unanswered: Arc<AtomicBool>,
}

fn tax_address(buyer: &Buyer) -> Option<TaxAddress> {
    let region = buyer.region.clone().filter(|_| !buyer.own_postcode);
    buyer.country.as_ref().map(|country| TaxAddress { country: country.clone(), region, postal_code: buyer.postal_code.clone() })
}

impl AutoTax {
    pub fn refusal(&self) -> Option<String> {
        self.refused.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    pub fn unanswered(&self) -> bool {
        self.unanswered.load(Ordering::Relaxed)
    }

    async fn rate_at(&self, delivery: bool, buyer: &Buyer, currency: &str) -> Result<Rate, Error> {
        let address = tax_address(buyer);
        let address_json = address.as_ref().map_or(Value::Null, |a| json!({ "country": a.country, "region": a.region, "postalCode": a.postal_code }));
        let k = madops_base::json::stringify(&json!([self.provider.id(), self.provider_account_id, currency, address_json, delivery]));
        {
            let rates = AUTO_RATES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some((at, ppm)) = rates.kept.get(&k) {
                if at.elapsed().as_millis() < AUTO_RATE_MS {
                    return Ok(Rate::exact(*ppm));
                }
            }
        }
        let ppm = tax_ppm_at(self.provider.as_ref(), delivery, currency, address, Some(Some(self.provider_account_id.clone()))).await.map_err(|error| {
            self.unanswered.store(true, Ordering::Relaxed);
            if let Some(refusal) = error.refusal().filter(|r| !r.passes()) {
                *self.refused.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(refusal.message.clone());
            }
            provider_error(error)
        })?;
        let mut rates = AUTO_RATES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if rates.kept.len() >= AUTO_RATES_KEPT {
            if let Some(first) = rates.order.pop_front() {
                rates.kept.remove(&first);
            }
        }
        if rates.kept.insert(k.clone(), (Instant::now(), ppm)).is_some() {
            rates.order.retain(|o| o != &k);
        }
        rates.order.push_back(k);
        Ok(Rate::exact(ppm))
    }
}

#[derive(Clone)]
pub struct TaxBook {
    pub rates: Vec<Value>,
    pub inclusive: bool,
    pub automatic: Option<AutoTax>,
}

#[derive(Default)]
pub struct TaxBookOptions<'a> {
    pub settings: Option<&'a Value>,
    pub deps: Option<&'a Deps>,
    pub payment_account_id: Option<&'a str>,
    pub automatic: Option<bool>,
}

pub async fn tax_book(db: &Db, place: &Place, options: TaxBookOptions<'_>) -> Result<TaxBook, Error> {
    let settings = match options.settings {
        Some(s) => s.clone(),
        None => settings_of(db, place, false).await?,
    };
    let mut automatic = None;
    if options.automatic.unwrap_or_else(|| b(&settings, "automatic_tax")) {
        if let Some(deps) = options.deps {
            let account = match options.payment_account_id {
                None => sales_account(db, place).await?,
                Some(id) => account_in(db, &place.account_id, Some(&place.sub_account_id), id, false).await?,
            };
            let provider = match &account {
                Some(a) => deps.provider(&st(a, "provider")).await?,
                None => None,
            };
            match (&account, provider) {
                (Some(account), Some(provider)) if provider.offers(madops_base::seams::payment_providers::OptionalMethod::Tax) => {
                    automatic = Some(AutoTax { label: format!("{} tax", provider.title()), provider_account_id: st(account, "provider_account_id"), on_delivery: taxes_delivery(&settings), provider, refused: Arc::default(), unanswered: Arc::default() });
                }
                _ if options.automatic == Some(true) => {
                    return Err(invalid(
                        "automaticTax",
                        if account.is_some() {
                            "This Payment account's provider does not work tax out, so tax here comes from the tax rates."
                        } else {
                            "Automatic tax needs a ready Payment account whose provider works tax out."
                        },
                    )
                    .into());
                }
                _ => {}
            }
        }
    }
    Ok(TaxBook { rates: tax_rates(db, place).await?, inclusive: b(&settings, "prices_include_tax"), automatic })
}

#[derive(Clone, Debug, PartialEq)]
pub struct LineTax {
    pub rate_id: Option<String>,
    pub label: String,
    pub rate: Rate,
    pub inclusive: bool,
    pub amount_micros: i64,
}

impl LineTax {
    pub fn out(&self) -> Value {
        let mut out = json!({ "label": self.label, "rateBps": self.rate.rate_bps, "amountMicros": self.amount_micros });
        if let Some(ppm) = self.rate.rate_ppm {
            out["ratePpm"] = json!(ppm);
        }
        out
    }
}

pub fn tax_of(amount_micros: i64, rate: Rate, inclusive: bool, currency: &str) -> Result<i64, madops_base::error::ToolError> {
    let ppm = rate.ppm();
    if ppm == 0 || amount_micros <= 0 {
        return Ok(0);
    }
    share(amount_micros, ppm, if inclusive { 1_000_000 + ppm } else { 1_000_000 }, currency)
}

pub fn with_tax(amount_micros: i64, tax_micros: i64, inclusive: bool, currency: &str, path: &str) -> Result<i64, madops_base::error::ToolError> {
    if inclusive { Ok(amount_micros) } else { add((amount_micros, currency), (tax_micros, currency), path) }
}

pub struct BookRate {
    pub rate_id: Option<String>,
    pub label: String,
    pub rate: Rate,
    pub source: &'static str,
}

async fn book_rate(book: &TaxBook, product_id: Option<&str>, buyer: &Buyer, currency: &str) -> Result<BookRate, Error> {
    if let Some(auto) = &book.automatic {
        return Ok(BookRate { rate_id: None, label: auto.label.clone(), rate: auto.rate_at(false, buyer, currency).await?, source: "automatic" });
    }
    let rate = rate_for(&book.rates, product_id, buyer);
    Ok(BookRate {
        rate_id: rate.and_then(|r| s(r, "id")),
        label: rate.map_or_else(String::new, |r| st(r, "label")),
        rate: rate.map_or(Rate::exact(0), Rate::of_row),
        source: "rates",
    })
}

pub async fn sale_tax(book: &TaxBook, product_id: Option<&str>, amount_micros: i64, currency: &str, rate: Option<&Value>, buyer: &Buyer) -> Result<LineTax, Error> {
    let (rate_id, label, rate) = match rate {
        None => {
            let r = book_rate(book, product_id, buyer, currency).await?;
            (r.rate_id, r.label, r.rate)
        }
        Some(r) => (s(r, "id"), st(r, "label"), Rate::of_row(r)),
    };
    let amount_micros = tax_of(amount_micros, rate, book.inclusive, currency)?;
    Ok(LineTax { rate_id, label, rate, inclusive: book.inclusive, amount_micros })
}

pub fn taxes_delivery(settings: &Value) -> bool {
    get(settings, "automatic_tax_on_delivery") != &Value::Bool(false)
}

pub struct Delivered {
    pub net: i64,
    pub full: i64,
    pub tax: LineTax,
}

pub async fn delivery_tax(book: &TaxBook, delivery: i64, goods: &[Delivered], currency: &str, buyer: &Buyer) -> Result<Vec<LineTax>, Error> {
    let Some(first) = goods.first().filter(|_| delivery > 0) else { return Ok(Vec::new()) };
    let mut taxes: Vec<LineTax> = Vec::new();
    if let Some(auto) = &book.automatic {
        if auto.on_delivery {
            taxes.push(LineTax { rate: auto.rate_at(true, buyer, currency).await?, amount_micros: delivery, ..first.tax.clone() });
        }
    } else {
        let by = |cost: fn(&Delivered) -> i64| goods.iter().map(cost).collect::<Vec<_>>();
        let weights = [by(|g| g.net), by(|g| g.full)].into_iter().find(|w| w.iter().any(|cost| *cost > 0)).unwrap_or_else(|| by(|_| 1));
        for (good, part) in goods.iter().zip(allot(delivery, &weights, currency)?) {
            if !book.rates.iter().any(|rate| s(rate, "id") == good.tax.rate_id && b(rate, "on_delivery")) {
                continue;
            }
            match taxes.iter_mut().find(|t| t.rate_id == good.tax.rate_id) {
                Some(same) => same.amount_micros += part,
                None => taxes.push(LineTax { amount_micros: part, ..good.tax.clone() }),
            }
        }
    }
    for tax in &mut taxes {
        tax.amount_micros = tax_of(tax.amount_micros, tax.rate, book.inclusive, currency)?;
    }
    taxes.retain(|tax| tax.amount_micros > 0);
    Ok(taxes)
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaxBasis {
    pub buyer: Buyer,
    pub contact_address: Option<String>,
    pub inclusive: bool,
    pub source: String,
    pub rate_id: Option<String>,
    pub label: String,
    #[serde(flatten)]
    pub rate: Rate,
}

pub async fn start_basis(db: &Db, place: &Place, book: &TaxBook, contact_id: Option<&str>, product_id: &str, currency: &str, buyer: Option<&Buyer>) -> Result<TaxBasis, Error> {
    let (known, address) = contact_place(db, place, contact_id).await?;
    let buyer = match buyer {
        Some(buyer) => buyer.clone(),
        None => or_the_shop(db, place, known).await?,
    };
    let rate = book_rate(book, Some(product_id), &buyer, currency).await?;
    Ok(TaxBasis { buyer, contact_address: address, inclusive: book.inclusive, source: rate.source.to_owned(), rate_id: rate.rate_id, label: rate.label, rate: rate.rate })
}

pub fn basis_of(kept: &Value) -> Option<TaxBasis> {
    if !kept.is_object() {
        return None;
    }
    let inclusive = kept.get("inclusive").and_then(Value::as_bool)?;
    let buyer = kept.get("buyer").filter(|b| b.is_object())?;
    Some(TaxBasis {
        buyer: buyer_at(Some(buyer), None),
        contact_address: get(kept, "contactAddress").as_str().map(str::to_owned),
        inclusive,
        source: if get(kept, "source").as_str() == Some("automatic") { "automatic".into() } else { "rates".into() },
        rate_id: get(kept, "rateId").as_str().map(str::to_owned),
        label: get(kept, "label").as_str().unwrap_or_default().to_owned(),
        rate: Rate::kept(get(kept, "rateBps"), get(kept, "ratePpm")),
    })
}

pub async fn charge_basis(db: &Db, place: &Place, book: &TaxBook, row: &Value, product_id: &str, currency: &str) -> Result<TaxBasis, Error> {
    let kept = basis_of(get(row, "tax_basis"));
    let contact_id = s(row, "contact_id");
    let (contact_buyer, address) = contact_place(db, place, contact_id.as_deref()).await?;
    let buyer = match &kept {
        None => checkout_buyer(db, place, s(row, "checkout_id").as_deref()).await?.unwrap_or_else(|| contact_buyer.clone()),
        Some(k) if address.is_some() && address != k.contact_address => {
            if k.buyer.region.is_some() { or_the_shop(db, place, contact_buyer.clone()).await? } else { contact_buyer.clone() }
        }
        Some(k) => k.buyer.clone(),
    };
    let inclusive = kept.as_ref().map_or(book.inclusive, |k| k.inclusive);
    if let Some(k) = &kept {
        if book.automatic.is_some() && k.source == "automatic" && key(&k.buyer) == key(&buyer) {
            return Ok(TaxBasis { buyer, contact_address: address, inclusive, source: "automatic".into(), rate_id: None, label: k.label.clone(), rate: k.rate });
        }
    }
    match book_rate(book, Some(product_id), &buyer, currency).await {
        Ok(rate) => Ok(TaxBasis { buyer, contact_address: address, inclusive, source: rate.source.to_owned(), rate_id: rate.rate_id, label: rate.label, rate: rate.rate }),
        Err(error) => match kept {
            Some(k) if book.automatic.is_some() => Ok(TaxBasis { buyer, contact_address: address, inclusive, source: k.source, rate_id: k.rate_id, label: k.label, rate: k.rate }),
            _ => Err(error),
        },
    }
}

async fn checkout_buyer(db: &Db, place: &Place, checkout_id: Option<&str>) -> Result<Option<Buyer>, Error> {
    let Some(checkout_id) = checkout_id else { return Ok(None) };
    let rows = db
        .query(
            "SELECT customer -> 'address' AS address FROM payments.checkouts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), checkout_id],
        )
        .await?;
    let address = rows.first().map(|r| r.to_json()).map(|r| get(&r, "address").clone()).unwrap_or(Value::Null);
    if address.is_null() || text(address.get("country")).is_none() {
        return Ok(None);
    }
    Ok(Some(buyer_at(Some(&address), None)))
}

pub fn basis_tax(basis: &TaxBasis, amount_micros: i64, currency: &str) -> Result<LineTax, madops_base::error::ToolError> {
    Ok(LineTax {
        rate_id: basis.rate_id.clone(),
        label: basis.label.clone(),
        rate: basis.rate,
        inclusive: basis.inclusive,
        amount_micros: tax_of(amount_micros, basis.rate, basis.inclusive, currency)?,
    })
}
