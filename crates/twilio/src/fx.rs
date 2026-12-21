// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use madops_base::{
    Platform,
    clock::SharedClock,
    error::Error,
    front::http_client::{FetchOptions, fetch},
    js::date_parse,
    json::js_number,
    seams::{
        declared::wallet::BigInt,
        twilio::{Exchange, ExchangeRates},
    },
    shared::{
        js::{SPACE_CLASS, iso_date, number, parse_iso_midnight, trim},
        money::currency_symbol_en,
    },
};
use regex::Regex;
use tokio::sync::Mutex;

const ECB_DAILY: &str = "https://www.ecb.europa.eu/stats/eurofxref/eurofxref-daily.xml";
const ECB_RECENT: &str = "https://www.ecb.europa.eu/stats/eurofxref/eurofxref-hist-90d.xml";
const ECB_HISTORY: &str = "https://www.ecb.europa.eu/stats/eurofxref/eurofxref-hist.xml";
const RATES_KEPT_MS: i64 = 3 * 3_600_000;
const FAILED_KEPT_MS: i64 = 60_000;
const DAY_MS: i64 = 86_400_000;
const OLDEST_MS: i64 = 7 * DAY_MS;

pub(crate) fn no_rate(currency: &str, why: Option<&str>) -> String {
    let suffix = why.map_or_else(String::new, |why| format!(" ({why})"));
    format!("no exchange rate for {currency} could be read{suffix}")
}

fn days(xml: &str) -> impl Iterator<Item = &str> {
    static DAYS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            &r#"<Cube\s+time=(['"])([0-9]{4}-[0-9]{2}-[0-9]{2})(['"])\s*>"#
                .replace(r"\s", SPACE_CLASS),
        )
        .unwrap()
    });
    DAYS.captures_iter(xml)
        .filter(|m| m[1] == m[3])
        .map(|m| m.get(2).unwrap().as_str())
}

fn parse_ecb(xml: &str) -> Result<ExchangeRates, Error> {
    static RATES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&r#"<Cube\s+currency=(['"])([A-Z]{3})(['"])\s+rate=(['"])([0-9]{1,9}(?:\.[0-9]{1,9})?)(['"])\s*/>"#.replace(r"\s", SPACE_CLASS)).unwrap()
    });
    let days: Vec<_> = days(xml).collect();
    if days.len() != 1 {
        return Err(Error::other(format!(
            "the ECB's feed names {} days, not one",
            days.len()
        )));
    }
    let mut per_euro = BTreeMap::new();
    for m in RATES
        .captures_iter(xml)
        .filter(|m| m[1] == m[3] && m[4] == m[6])
    {
        let currency = &m[2];
        let rate = &m[5];
        if number(rate) <= 0.0
            || per_euro
                .insert(currency.to_owned(), rate.to_owned())
                .is_some()
        {
            return Err(Error::other(format!(
                "the ECB's feed gives {currency} twice or at nothing"
            )));
        }
    }
    if !per_euro.contains_key("USD") {
        return Err(Error::other("the ECB's feed gives no USD rate"));
    }
    Ok(ExchangeRates {
        day: days[0].to_owned(),
        per_euro,
    })
}

fn decimal(text: &str) -> Option<(bool, &str, &str)> {
    let text = trim(text);
    let absolute = text.strip_prefix('-').unwrap_or(text);
    let (whole, fraction) = absolute.split_once('.').unwrap_or((absolute, ""));
    (!whole.is_empty()
        && !absolute.ends_with('.')
        && whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit()))
    .then_some((text.starts_with('-'), whole, fraction))
}

fn ratio(text: &str) -> Option<(BigInt, BigInt)> {
    let (negative, whole, fraction) = decimal(text)?;
    let numerator = format!("{whole}{fraction}").parse::<BigInt>().ok()?;
    Some((
        if negative { -numerator } else { numerator },
        BigInt::from(10).pow(fraction.len() as u32),
    ))
}

fn per_euro(currency: &str, rates: &ExchangeRates) -> Option<(BigInt, BigInt)> {
    if currency == "EUR" {
        return Some((1.into(), 1.into()));
    }
    ratio(rates.per_euro.get(currency)?).filter(|(n, _)| *n > BigInt::ZERO)
}

fn unreadable(amount: &str) -> Error {
    Error::other(format!("Twilio gave a price we cannot read: {amount}"))
}

pub(crate) fn price_micros_exact(amount: &str) -> Result<BigInt, Error> {
    let (negative, whole, fraction) = decimal(amount).ok_or_else(|| unreadable(amount))?;
    let mut micros = format!("{whole}{fraction:0<6.6}")
        .parse::<BigInt>()
        .map_err(|_| unreadable(amount))?;
    if fraction.bytes().skip(6).any(|b| b != b'0') {
        micros += 1;
    }
    Ok(if negative { -micros } else { micros })
}

pub(crate) fn usd_micros_exact(
    amount: &str,
    currency: &str,
    rates: &ExchangeRates,
) -> Result<Option<BigInt>, Error> {
    let (value, scale) = ratio(amount).ok_or_else(|| unreadable(amount))?;
    let (Some((usd, usd_scale)), Some((other, other_scale))) = (
        per_euro("USD", rates),
        per_euro(&currency.to_uppercase(), rates),
    ) else {
        return Ok(None);
    };
    let numerator = value * usd * other_scale * 1_000_000i32;
    let denominator = scale * usd_scale * other;
    let rounded = if numerator < BigInt::ZERO {
        (numerator - &denominator + 1) / denominator
    } else {
        (numerator + &denominator - 1) / denominator
    };
    Ok(Some(rounded))
}

pub(crate) fn price_micros(amount: &str) -> Result<i64, Error> {
    price_micros_exact(amount)?
        .try_into()
        .map_err(|_| unreadable(amount))
}

pub(crate) fn usd_micros(
    amount: &str,
    currency: &str,
    rates: &ExchangeRates,
) -> Result<Option<i64>, Error> {
    usd_micros_exact(amount, currency, rates)?
        .map(|cost| cost.try_into().map_err(|_| unreadable(amount)))
        .transpose()
}

pub(crate) fn usd_text(micros: i64) -> String {
    let sign = if micros < 0 { "-" } else { "" };
    let magnitude = micros.unsigned_abs();
    format!(
        "{sign}{}.{:06}",
        magnitude / 1_000_000,
        magnitude % 1_000_000
    )
}

pub(crate) fn fixed_six(price: f64) -> String {
    if price.abs() >= 1e21 {
        return js_number(price);
    }
    let bits = price.abs().to_bits();
    let shift = 1075 - (bits >> 52) as i32;
    let scaled = u128::from((bits & ((1 << 52) - 1)) | (1 << 52)) * 1_000_000;
    let rounded = if shift <= 0 {
        scaled << -shift
    } else if shift >= 128 {
        0
    } else {
        (scaled + (1 << (shift - 1))) >> shift
    };
    let sign = if price < 0.0 { "-" } else { "" };
    format!("{sign}{}.{:06}", rounded / 1_000_000, rounded % 1_000_000)
}

pub(crate) fn converted_words(amount: &str, currency: &str, rates: &ExchangeRates) -> String {
    let c = currency.to_uppercase();
    let sign = currency_symbol_en(&c)
        .filter(|s| !s.bytes().all(|b| b.is_ascii_uppercase()))
        .unwrap_or_else(|| format!("{c} "));
    let usd = number(&rates.per_euro["USD"]);
    let other = if c == "EUR" {
        1.0
    } else {
        number(&rates.per_euro[&c])
    };
    let ratio = format!("{:.60e}", usd / other);
    let (digits, exponent) = ratio.split_once('e').unwrap();
    let digits = digits[..8].replace('.', "").parse::<u32>().unwrap();
    let rounded = format!(
        "{}e{}",
        (digits + 5) / 10,
        exponent.parse::<i32>().unwrap() - 5
    );
    let rate = js_number(number(&rounded));
    format!(
        "{sign}{} at the ECB's {rate} USD per {c} of {}",
        trim(amount),
        rates.day
    )
}

type History = Arc<BTreeMap<String, String>>;

fn history(xml: &str) -> Result<History, Error> {
    let mut index = BTreeMap::new();
    for block in xml.split_inclusive("</Cube>") {
        let mut names = days(block);
        let Some(day) = names.next() else { continue };
        if !block.ends_with("</Cube>") || names.next().is_some() {
            return Err(Error::other(format!(
                "the ECB's feed is incomplete for {day}"
            )));
        }
        if index.insert(day.to_owned(), block.to_owned()).is_some() {
            return Err(Error::other(format!("the ECB's feed gives {day} twice")));
        }
    }
    if index.is_empty() {
        return Err(Error::other("the ECB's feed names no days"));
    }
    Ok(Arc::new(index))
}

struct Kept<T> {
    until: i64,
    value: Result<T, String>,
}

pub(crate) struct Ecb {
    clock: SharedClock,
    latest: Mutex<Option<Kept<ExchangeRates>>>,
    recent: Mutex<Option<Kept<History>>>,
    archive: Mutex<Option<Kept<History>>>,
}

impl Ecb {
    pub(crate) fn new(platform: &Platform) -> Self {
        Self {
            clock: platform.clock.clone(),
            latest: Mutex::new(None),
            recent: Mutex::new(None),
            archive: Mutex::new(None),
        }
    }

    async fn read(url: &str) -> Result<String, Error> {
        let response = fetch(
            url,
            FetchOptions {
                headers: vec![("accept".into(), "application/xml, text/xml".into())],
                timeout_ms: Some(15_000),
                ..Default::default()
            },
        )
        .await
        .map_err(|error| Error::other(format!("the ECB's feed could not be read: {error}")))?;
        if !(200..300).contains(&response.status) {
            return Err(Error::other(format!(
                "the ECB's feed answered {}",
                response.status
            )));
        }
        Ok(response.text())
    }

    async fn cached<T: Clone>(
        &self,
        cache: &Mutex<Option<Kept<T>>>,
        load: impl Future<Output = Result<T, Error>>,
    ) -> Result<T, Error> {
        let mut kept = cache.lock().await;
        let now = self.clock.now();
        if let Some(entry) = kept.as_ref().filter(|e| now < e.until) {
            return entry.value.clone().map_err(Error::other);
        }
        let mut until = now + RATES_KEPT_MS;
        let value = load.await;
        if value.is_err() {
            until = until.min(self.clock.now() + FAILED_KEPT_MS);
        }
        *kept = Some(Kept {
            until,
            value: value.as_ref().cloned().map_err(|e| e.to_string()),
        });
        value
    }

    pub(crate) async fn rates_on(&self, day: &str) -> Result<ExchangeRates, Error> {
        let at = parse_iso_midnight(day)
            .filter(|&at| iso_date(at) == day)
            .ok_or_else(|| Error::other(format!("invalid billing date {day}")))?;
        let (cache, url) = if self.clock.now() - at + OLDEST_MS < 90 * DAY_MS {
            (&self.recent, ECB_RECENT)
        } else {
            (&self.archive, ECB_HISTORY)
        };
        let days = self
            .cached(cache, async { history(&Self::read(url).await?) })
            .await?;
        for back in 0..=OLDEST_MS / DAY_MS {
            if let Some(block) = days.get(&iso_date(at - back * DAY_MS)) {
                return parse_ecb(block);
            }
        }
        Err(Error::other(format!(
            "the ECB's feed gives no rates on or within a week before {day}"
        )))
    }
}

#[async_trait]
impl Exchange for Ecb {
    async fn rates(&self) -> Result<ExchangeRates, Error> {
        self.cached(&self.latest, async {
            let rates = parse_ecb(&Self::read(ECB_DAILY).await?)?;
            if date_parse(&format!("{}T00:00:00Z", rates.day))
                .is_some_and(|at| self.clock.now() - at > OLDEST_MS)
            {
                return Err(Error::other(format!(
                    "the ECB's newest rates are of {}, over a week ago",
                    rates.day
                )));
            }
            Ok(rates)
        })
        .await
    }
}
