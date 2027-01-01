// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

use async_trait::async_trait;
use chrono::DateTime;
use futures::{
    future::try_join_all,
    stream::{self, StreamExt},
};
use madops_base::{
    error::Error,
    indexmap::IndexMap,
    json::{iso_ms, js_cmp, js_ordered},
    seams::{
        declared::wallet::{
            RateMargin, RatePart, RateRoute, ReadFailed, SupplierRate, SupplierRates, SupplierRead,
            Unpriced,
        },
        twilio::{Exchange, ExchangeRates},
    },
    shared::{
        js::{SPACE_CLASS, is_space, nfkd, slice, trim},
        js_regex::js_regex,
    },
    url::Url,
    z::value_string,
};
use regex::Regex;
use serde_json::Value;
use tokio::sync::OnceCell;

use crate::{
    Twilio,
    billing::entries,
    client::Call,
    fees::{CarrierFees, NO_TEXT_FEE_COUNTRIES, REVIEWED, Sender, own_fee_rates},
    fx::{converted_words, fixed_six, no_rate, price_micros, usd_micros, usd_text},
};

const PRICING: &str = "https://pricing.twilio.com";
const NUMBER_COUNTRIES: &[&str] = &[
    "AR", "AT", "AU", "BE", "BR", "CA", "CH", "CL", "CN", "CO", "CZ", "DE", "DK", "ES", "FI", "FR",
    "GB", "ID", "IE", "IL", "IT", "JP", "MX", "MY", "NL", "NO", "NZ", "PE", "PH", "PL", "PT", "RO",
    "TH", "US", "ZA",
];

type DayRates = OnceCell<Result<ExchangeRates, String>>;

fn micros(v: &Value) -> Result<Option<i64>, Error> {
    if let Some(n) = v.as_f64() {
        return price_micros(&fixed_six(n)).map(Some);
    }
    v.as_str()
        .filter(|s| !trim(s).is_empty())
        .map(price_micros)
        .transpose()
}

fn current(p: &Value) -> Result<Option<i64>, Error> {
    if p.is_null() {
        return Err(Error::other(
            "Cannot read properties of null (reading 'current_price')",
        ));
    }
    match micros(&p["current_price"])? {
        Some(price) => Ok(Some(price)),
        None => micros(&p["base_price"]),
    }
}

#[derive(Default)]
struct Partial {
    rates: Vec<SupplierRate>,
    unpriced: Vec<Unpriced>,
}

impl Partial {
    fn refuse(&mut self, item: impl Into<String>, why: String) {
        self.unpriced.push(Unpriced {
            item: item.into(),
            why,
        });
    }

    fn merge(parts: Vec<Self>) -> Self {
        let count = parts.len();
        let mut by_item = IndexMap::new();
        let mut out = Self::default();
        for part in parts {
            for rate in part.rates {
                let entry = by_item
                    .entry(rate.item.clone())
                    .or_insert_with(|| (0usize, rate.clone()));
                entry.0 += 1;
                if rate.cost > entry.1.cost {
                    entry.1 = rate;
                }
            }
            out.unpriced.extend(part.unpriced);
        }
        let left: HashSet<_> = out.unpriced.iter().map(|u| u.item.clone()).collect();
        for (item, (listed, rate)) in by_item {
            if left.contains(&item) {
                continue;
            }
            if listed < count {
                out.refuse(item, "not priced under every parent account of ours".into());
            } else {
                out.rates.push(rate);
            }
        }
        out
    }
}

struct Scope<'a> {
    country: &'a str,
    product: &'static str,
    key: String,
    path: String,
    at: &'a str,
}

fn part(amount: i64, what: impl Into<String>, source: &str, at: &str) -> RatePart {
    RatePart {
        amount,
        what: what.into(),
        source: source.into(),
        at: at.into(),
    }
}

impl<'a> Scope<'a> {
    fn new(product: &'static str, country: &'a str, at: &'a str) -> Self {
        let api = match product {
            "messaging" => "v1/Messaging",
            "voice" => "v2/Voice",
            _ => "v1/PhoneNumbers",
        };
        Self {
            country,
            product,
            key: format!("{product}:{country}"),
            path: format!("/{api}/Countries/{country}"),
            at,
        }
    }

    fn api(&self, amount: i64, what: impl Into<String>) -> RatePart {
        part(amount, what, &format!("{PRICING}{}", self.path), self.at)
    }

    fn rate(
        &self,
        item: String,
        unit: &str,
        label: String,
        parts: Vec<RatePart>,
        route: Option<RateRoute>,
    ) -> Result<SupplierRate, Error> {
        let cost = parts
            .iter()
            .try_fold(0i64, |sum, p| sum.checked_add(p.amount))
            .ok_or_else(|| {
                Error::other(format!(
                    "Twilio gave a price we cannot read: {}",
                    parts[0].amount
                ))
            })?;
        Ok(SupplierRate {
            item,
            cost,
            per: None,
            margin: RateMargin::Usage,
            unit: unit.into(),
            currency: "USD".into(),
            label,
            scope: self.key.clone(),
            route,
            parts,
        })
    }

    fn take(&self, answer: &Value) -> Result<Partial, Error> {
        if answer.is_null() {
            return Err(Error::other(
                "Cannot read properties of null (reading 'country')",
            ));
        }
        let name = answer["country"]
            .as_str()
            .filter(|s| self.product == "messaging" || !s.is_empty())
            .unwrap_or(self.country);
        match self.product {
            "messaging" => self.messaging(answer, name),
            "voice" => self.voice(answer, name),
            _ => self.numbers(answer, name),
        }
    }

    fn numbers(&self, answer: &Value, name: &str) -> Result<Partial, Error> {
        static SEPARATOR: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(&format!("(?:{SPACE_CLASS}|_)+")).unwrap());
        let mut out = Partial::default();
        let country = self.country;
        for p in entries(answer, "phone_number_prices")? {
            let price = current(p)?;
            let number_type = p["number_type"].as_str().unwrap_or_default().to_lowercase();
            let cleaned = SEPARATOR.replace_all(&number_type, "-");
            let kind = match cleaned.as_ref() {
                "tollfree" => "toll-free",
                s @ ("local" | "mobile" | "national" | "toll-free") => s,
                _ => continue,
            };
            let item = format!("number.{kind}.month{}", self.suffix());
            let Some(price) = price.filter(|p| *p > 0) else {
                out.refuse(
                    item,
                    format!("Twilio gives no price for {kind} numbers in {country}"),
                );
                continue;
            };
            out.rates.push(self.rate(
                item,
                "month",
                format!("A month of a {name} {kind} number"),
                vec![self.api(price, "Twilio's price a month")],
                None,
            )?);
        }
        Ok(out)
    }

    fn suffix(&self) -> String {
        if self.country == "US" {
            String::new()
        } else {
            format!(".{}", self.country.to_lowercase())
        }
    }
}

const SENDERS: [Sender; 2] = [Sender::Local, Sender::TollFree];

fn sender_of(value: &Value) -> Option<Sender> {
    let t: String = value
        .as_str()?
        .to_lowercase()
        .chars()
        .filter(|&c| !is_space(c) && c != '_' && c != '-')
        .collect();
    match t.as_str() {
        "local" | "mobile" | "national" => Some(Sender::Local),
        "tollfree" => Some(Sender::TollFree),
        _ => None,
    }
}

impl Scope<'_> {
    fn messaging(&self, answer: &Value, name: &str) -> Result<Partial, Error> {
        let mut out = Partial::default();
        let country = self.country;
        let suffix = self.suffix();
        let day = &self.at[..10];
        let mut networks: HashMap<Sender, IndexMap<&str, i64>> = HashMap::new();
        for n in entries(answer, "outbound_sms_prices")? {
            if n.is_null() {
                return Err(Error::other(
                    "Cannot read properties of null (reading 'carrier')",
                ));
            }
            let carrier = n["carrier"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or("Unknown network");
            for p in entries(n, "prices")? {
                if p.is_null() {
                    return Err(Error::other(
                        "Cannot read properties of null (reading 'number_type')",
                    ));
                }
                if let (Some(sender), Some(price)) = (sender_of(&p["number_type"]), current(p)?) {
                    let top = networks
                        .entry(sender)
                        .or_default()
                        .entry(carrier)
                        .or_default();
                    *top = (*top).max(price);
                }
            }
        }
        let mut inbound = HashMap::<Sender, i64>::new();
        for p in entries(answer, "inbound_sms_prices")? {
            if p.is_null() {
                return Err(Error::other(
                    "Cannot read properties of null (reading 'number_type')",
                ));
            }
            if let (Some(sender), Some(price)) = (sender_of(&p["number_type"]), current(p)?) {
                let top = inbound.entry(sender).or_default();
                *top = (*top).max(price);
            }
        }
        if day >= REVIEWED && NO_TEXT_FEE_COUNTRIES.contains(&country) {
            let top = SENDERS
                .iter()
                .filter_map(|s| networks.get(s))
                .flatten()
                .min_by_key(|(_, price)| -**price);
            if let Some((carrier, &price)) = top {
                out.rates.push(self.rate(
                    format!("sms.out{suffix}"),
                    "segment",
                    format!("A text segment sent to {name}"),
                    vec![self.api(
                        price,
                        format!("Twilio's price to {carrier}, the dearest network there (no carrier fees listed)"),
                    )],
                    None,
                )?);
            }
            if let Some(&price) = inbound.values().max() {
                out.rates.push(self.rate(
                    format!("sms.in{suffix}"),
                    "segment",
                    format!("A text segment received on a number in {name}"),
                    vec![self.api(price, "Twilio's inbound price (no carrier fees listed)")],
                    None,
                )?);
            }
            return Ok(out);
        }
        let Some(fees) = CarrierFees::on(day, country) else {
            for sender in SENDERS {
                let tail = if sender == Sender::TollFree {
                    ".tollfree"
                } else {
                    ""
                };
                if networks.contains_key(&sender) {
                    out.refuse(
                        format!("sms.out{suffix}{tail}"),
                        format!(
                            "the fee table does not know the carrier fees of texts to {country}"
                        ),
                    );
                }
                if inbound.contains_key(&sender) {
                    out.refuse(
                        format!("sms.in{suffix}{tail}"),
                        format!(
                            "the fee table does not know the carrier fees of texts in {country}"
                        ),
                    );
                }
            }
            return Ok(out);
        };
        for (product, noun, unit) in [
            ("sms", "A text segment", "segment"),
            ("mms", "An MMS", "message"),
        ] {
            let mms = product == "mms";
            let out_item = format!("{product}.out{suffix}");
            let in_item = format!("{product}.in{suffix}");
            let mut best = None;
            let mut top = None;
            for sender in SENDERS {
                let from = sender.name();
                for (&carrier, &price) in networks.get(&sender).into_iter().flatten() {
                    let fee = fees.outbound(carrier);
                    let base = if mms { sender.mms_base(true) } else { price };
                    let add = fee.amount(sender, mms, true);
                    let sum = i128::from(base) + i128::from(add);
                    if best.as_ref().is_none_or(|(n, _)| sum > *n) {
                        let base = if mms {
                            part(
                                base,
                                format!("Twilio's MMS price from a {from} number"),
                                fees.source,
                                REVIEWED,
                            )
                        } else {
                            self.api(
                                base,
                                format!("Twilio's base price to {carrier} from a {from} number"),
                            )
                        };
                        let network = fee
                            .name
                            .map_or_else(|| "Other carriers’".into(), |name| format!("{name}’s"));
                        best = Some((
                            sum,
                            vec![
                                base,
                                part(
                                    add,
                                    format!("{network} carrier fee ({carrier})"),
                                    fees.source,
                                    REVIEWED,
                                ),
                            ],
                        ));
                    }
                }
                let base = if mms {
                    part(
                        sender.mms_base(false),
                        format!("Twilio's inbound MMS price on a {from} number"),
                        fees.source,
                        REVIEWED,
                    )
                } else if let Some(&price) = inbound.get(&sender) {
                    self.api(price, format!("Twilio's inbound price on a {from} number"))
                } else {
                    continue;
                };
                let fee = fees.inbound(sender, mms);
                let add = fee.amount(sender, mms, false);
                let sum = i128::from(base.amount) + i128::from(add);
                if top.as_ref().is_none_or(|(n, _)| sum > *n) {
                    let network = fee.name.unwrap_or("other carriers");
                    top = Some((
                        sum,
                        vec![
                            base,
                            part(
                                add,
                                format!("the dearest inbound carrier fee ({network})"),
                                fees.source,
                                REVIEWED,
                            ),
                        ],
                    ));
                }
            }
            if let Some((_, parts)) = best {
                out.rates.push(self.rate(
                    out_item,
                    unit,
                    format!("{noun} sent to {name}"),
                    parts,
                    None,
                )?);
            } else {
                out.refuse(
                    out_item,
                    if mms {
                        format!("the fee table has no MMS price in {country}")
                    } else {
                        format!("Twilio lists no network for texts to {country}")
                    },
                );
            }
            if let Some((_, parts)) = top {
                out.rates.push(self.rate(
                    in_item,
                    unit,
                    format!("{noun} received on a {name} number"),
                    parts,
                    None,
                )?);
            } else {
                let what = if mms { "MMS" } else { "texts" };
                out.refuse(
                    in_item,
                    format!("no price for {what} received on a number in {country}"),
                );
            }
        }
        Ok(out)
    }
}

fn slug(text: &str) -> String {
    let mut out = String::new();
    let mut separate = false;
    for c in nfkd(&text.to_lowercase()).chars() {
        if ('\u{0300}'..='\u{036f}').contains(&c) {
            continue;
        }
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            if separate {
                out.push('-');
            }
            separate = false;
            out.push(c);
        } else {
            separate = !out.is_empty();
        }
    }
    out
}

fn prefixes(value: &Value, upper: bool) -> Vec<String> {
    let mut out: Vec<_> = value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            if upper {
                s.to_uppercase()
            } else {
                s.to_owned()
            }
        })
        .collect();
    out.sort_by(|a, b| js_cmp(a, b));
    out
}

struct Group {
    words: String,
    rest: Option<String>,
    dest: Vec<String>,
    orig: Vec<String>,
    price: i64,
}

impl Group {
    fn any(&self) -> bool {
        self.orig[0] == "ALL"
    }

    fn label<'a>(&'a self, name: &'a str) -> &'a str {
        if self.words.is_empty() {
            name
        } else {
            &self.words
        }
    }

    fn suffix(&self) -> String {
        if let Some(rest) = self.rest.as_ref().filter(|s| !s.is_empty()) {
            return rest.clone();
        }
        let full = slug(&self.words);
        if full.is_empty() {
            format!("p{}", self.dest[0])
        } else {
            full
        }
    }
}

fn unique(used: &mut HashSet<String>, stem: &str) -> String {
    let mut item = slice(stem, 0, Some(60));
    let mut n = 2;
    while !used.insert(item.clone()) {
        item = format!("{}-{n}", slice(stem, 0, Some(56)));
        n += 1;
    }
    item
}

fn route(destination_prefixes: Vec<String>, origination_prefixes: Vec<String>) -> RateRoute {
    RateRoute {
        service: "voice.out".into(),
        destination_prefixes,
        origination_prefixes,
    }
}

impl Scope<'_> {
    fn voice_groups(&self, answer: &Value, name: &str) -> Result<Vec<Group>, Error> {
        static FROM: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(&r"(?i)\s*[-–:,]\s*from\s+[^-–:,]*$".replace(r"\s", SPACE_CLASS)).unwrap()
        });
        let country_name = js_regex(
            &format!(r"^.*?\b{}\b\s*[-–:,]?\s*", regex::escape(name)),
            "i",
        )
        .map_err(Error::other)?;
        let mut groups = vec![];
        let valid =
            |p: &String| (1..=15).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit());
        for g in entries(answer, "outbound_prefix_prices")? {
            let Some(price) = current(g)? else { continue };
            let dest = prefixes(&g["destination_prefixes"], false);
            let mut orig = prefixes(&g["origination_prefixes"], true);
            if orig.is_empty() || orig.iter().any(|s| s == "ALL" || s == "ROW") {
                orig = vec!["ALL".into()];
            }
            if dest.is_empty()
                || !dest.iter().all(valid)
                || !orig.iter().all(|p| p == "ALL" || valid(p))
            {
                continue;
            }
            let words = FROM.replace(g["friendly_name"].as_str().unwrap_or_default(), "");
            let words = trim(&words).to_owned();
            let rest = country_name
                .find(&words)
                .map_err(|e| Error::other(e.to_string()))?
                .map(|m| slug(&words[m.end()..]));
            groups.push(Group {
                words,
                rest,
                dest,
                orig,
                price,
            });
        }
        Ok(groups)
    }

    fn voice(&self, answer: &Value, name: &str) -> Result<Partial, Error> {
        let mut out = Partial::default();
        let country = self.country;
        let cc = country.to_lowercase();
        let base = format!("voice.out{}", self.suffix());
        let groups = self.voice_groups(answer, name)?;
        let shortest = groups
            .iter()
            .flat_map(|g| &g.dest)
            .map(String::len)
            .min()
            .unwrap_or(99);
        let named_base = groups.iter().any(|g| g.rest.as_deref() == Some(""));
        let mut by_dest: IndexMap<String, Vec<usize>> = IndexMap::new();
        let mut any_at: HashMap<&str, usize> = HashMap::new();
        for (i, g) in groups.iter().enumerate() {
            by_dest.entry(g.dest.join(",")).or_default().push(i);
            if g.any() {
                for p in &g.dest {
                    let index = any_at.entry(p).or_insert(i);
                    if g.price > groups[*index].price {
                        *index = i;
                    }
                }
            }
        }
        let mut lists: Vec<_> = by_dest
            .into_iter()
            .map(|(key, list)| {
                let named = list
                    .iter()
                    .copied()
                    .min_by(|&a, &b| {
                        groups[b]
                            .any()
                            .cmp(&groups[a].any())
                            .then_with(|| groups[b].price.cmp(&groups[a].price))
                            .then_with(|| js_cmp(&groups[a].words, &groups[b].words))
                    })
                    .unwrap();
                (key, list, named)
            })
            .collect();
        lists.sort_by(|a, b| {
            js_cmp(&groups[a.2].words, &groups[b.2].words).then_with(|| a.0.cmp(&b.0))
        });
        let mut used = HashSet::new();
        for (_, list, index) in lists {
            let named = &groups[index];
            let is_base = if named_base {
                named.rest.as_deref() == Some("")
            } else {
                named.dest.iter().any(|p| p.len() == shortest)
            };
            let stem = if is_base {
                base.clone()
            } else {
                format!("voice.out.{cc}.{}", named.suffix())
            };
            let stem = slice(&stem, 0, Some(56));
            let item = unique(&mut used, stem.trim_end_matches(['.', '-']));
            let mut routes: IndexMap<Option<usize>, Vec<String>> = IndexMap::new();
            if named.any() {
                routes.insert(Some(index), named.dest.clone());
            } else {
                for p in &named.dest {
                    if any_at.contains_key(p.as_str()) {
                        continue;
                    }
                    let cover = (1..p.len())
                        .rev()
                        .find_map(|n| any_at.get(&p[..n]).copied());
                    routes.entry(cover).or_default().push(p.clone());
                }
            }
            for (k, (cover, dest)) in routes.into_iter().enumerate() {
                let top = &groups[cover.unwrap_or(index)];
                let to = top.label(name);
                let callers = if cover.is_none() {
                    " (from any number: the most of its caller routes)"
                } else {
                    ""
                };
                let details = if cover.is_none() {
                    " for the dearest of its caller routes"
                } else {
                    ""
                };
                let id = if k == 0 {
                    item.clone()
                } else {
                    unique(&mut used, &format!("{item}-any{}", k + 1))
                };
                out.rates.push(self.rate(
                    id,
                    "minute",
                    format!("A call minute to {to}{callers}"),
                    vec![self.api(top.price, format!("Twilio's price to {to}{details}"))],
                    Some(route(dest, vec!["ALL".into()])),
                )?);
            }
            let mut callers: Vec<_> = list
                .iter()
                .map(|&i| &groups[i])
                .filter(|g| !g.any())
                .collect();
            callers.sort_by(|a, b| {
                a.orig
                    .join(",")
                    .cmp(&b.orig.join(","))
                    .then_with(|| b.price.cmp(&a.price))
            });
            for g in callers {
                let id = unique(&mut used, &format!("{item}.o{}", g.orig[0]));
                let to = g.label(name);
                let numbers = g.orig[..g.orig.len().min(3)].join(", +");
                let more = if g.orig.len() > 3 { "…" } else { "" };
                out.rates.push(self.rate(
                    id,
                    "minute",
                    format!("A call minute to {to} from a number starting +{numbers}{more}"),
                    vec![self.api(
                        g.price,
                        format!("Twilio's price to {to} from those numbers"),
                    )],
                    Some(route(g.dest.clone(), g.orig.clone())),
                )?);
            }
        }
        if groups.is_empty() {
            out.refuse(
                base,
                format!("Twilio lists no price for calls to {country}"),
            );
        }
        for p in entries(answer, "inbound_call_prices")? {
            let Some(price) = current(p)? else { continue };
            let kind = slug(p["number_type"].as_str().unwrap_or_default()).replace('-', "");
            if kind.is_empty() {
                continue;
            }
            let item = match (country, kind.as_str()) {
                ("US", "local") => "voice.in".into(),
                ("US", "tollfree") => "voice.tollfree.in".into(),
                _ => format!("voice.in.{cc}.{kind}"),
            };
            let kind = if kind == "tollfree" {
                "toll-free"
            } else {
                &kind
            };
            out.rates.push(self.rate(
                item,
                "minute",
                format!("A call minute in on a {name} {kind} number"),
                vec![self.api(price, format!("Twilio's inbound price on a {kind} number"))],
                None,
            )?);
        }
        Ok(out)
    }
}

fn convert(
    value: &mut Value,
    currency: &str,
    day: &ExchangeRates,
    was: &mut HashMap<i64, String>,
) -> Result<(), Error> {
    match value {
        Value::Array(items) => {
            for v in items {
                convert(v, currency, day, was)?;
            }
        }
        Value::Object(map) => {
            for (key, v) in map {
                if key == "base_price" || key == "current_price" {
                    let text = v.as_f64().map(fixed_six).or_else(|| {
                        v.as_str()
                            .map(trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                    });
                    if let Some(text) = text
                        && let Some(usd) = usd_micros(&text, currency, day)?
                    {
                        was.insert(usd, text);
                        *v = Value::String(usd_text(usd));
                        continue;
                    }
                }
                convert(v, currency, day, was)?;
            }
        }
        _ => {}
    }
    Ok(())
}

impl Scope<'_> {
    async fn in_usd(
        &self,
        answer: Value,
        client: &Twilio,
        day_rates: &DayRates,
    ) -> Result<Partial, Error> {
        let unit = &answer["price_unit"];
        if unit.is_null() || unit.as_str().is_some_and(|u| u.to_uppercase() == "USD") {
            return self.take(&answer);
        }
        let currency = value_string(unit).to_uppercase();
        let day = day_rates
            .get_or_init(|| async {
                client
                    .prices
                    .exchange
                    .rates()
                    .await
                    .map_err(|e| e.to_string())
            })
            .await
            .as_ref()
            .map_err(|why| {
                Error::other(format!(
                    "Twilio priced it in {currency}, not USD, and {}",
                    no_rate(&currency, Some(why))
                ))
            })?;
        if usd_micros("1", &currency, day)?.is_none() {
            return Err(Error::other(format!(
                "Twilio priced it in {currency}, not USD, and {} (the ECB's rates of {} list none)",
                no_rate(&currency, None),
                day.day
            )));
        }
        let mut answer = js_ordered(answer);
        let mut was = HashMap::new();
        convert(&mut answer, &currency, day, &mut was)?;
        let mut out = self.take(&answer)?;
        for rate in &mut out.rates {
            for part in &mut rate.parts {
                if part.source.starts_with(PRICING)
                    && let Some(text) = was.get(&part.amount)
                {
                    part.what
                        .push_str(&format!(" ({})", converted_words(text, &currency, day)));
                }
            }
        }
        Ok(out)
    }

    async fn read(&self, client: &Twilio, day_rates: &DayRates) -> Result<Partial, Error> {
        let answers = try_join_all(client.parents().into_iter().map(|parent| async move {
            let call = Call::new("GET", &self.path).host("pricing").parent(parent);
            match client.request(call).await {
                Ok(answer) => Ok(Some(answer)),
                Err(error) if error.status == 404 => Ok(None),
                Err(error) => Err(Error::from(error)),
            }
        }))
        .await?;
        if answers.iter().all(Option::is_none) {
            let mut out = Partial::default();
            out.refuse(
                &self.key,
                format!(
                    "Twilio prices nothing for it (its Pricing API has no {})",
                    self.path
                ),
            );
            return Ok(out);
        }
        let mut parts = vec![];
        for answer in answers {
            parts.push(match answer {
                Some(answer) => self.in_usd(answer, client, day_rates).await?,
                None => Partial::default(),
            });
        }
        Ok(Partial::merge(parts))
    }
}

impl Twilio {
    async fn voice_countries(&self, parent: &str) -> Result<Vec<String>, Error> {
        let mut out = vec![];
        let mut path = "/v2/Voice/Countries?PageSize=1000".to_owned();
        for _ in 0..20 {
            let answer = self
                .request(Call::new("GET", path).host("pricing").parent(parent))
                .await?;
            for c in entries(&answer, "countries")? {
                if c.is_null() {
                    return Err(Error::other(
                        "Cannot read properties of null (reading 'iso_country')",
                    ));
                }
                if let Some(code) = c["iso_country"]
                    .as_str()
                    .filter(|s| s.len() == 2 && s.bytes().all(|b| b.is_ascii_uppercase()))
                {
                    out.push(code.to_owned());
                }
            }
            let Some(next) = answer["meta"]["next_page_url"]
                .as_str()
                .filter(|s| !s.is_empty())
            else {
                break;
            };
            let url = Url::parse(next).map_err(|_| Error::other("Invalid URL"))?;
            path = url.path().to_owned();
            if let Some(query) = url.query().filter(|q| !q.is_empty()) {
                path.push('?');
                path.push_str(query);
            }
        }
        Ok(out)
    }
}

#[async_trait]
impl SupplierRates for Twilio {
    fn provider(&self) -> &str {
        "twilio"
    }

    fn expects(&self) -> Vec<String> {
        own_fee_rates(&iso_ms(self.platform.now())[..10]).into_iter().map(|r| r.item).collect()
    }

    async fn read(&self) -> Result<SupplierRead, Error> {
        let now = self.platform.now();
        let at = iso_ms(now);
        let read_at = DateTime::from_timestamp_millis(now)
            .ok_or_else(|| Error::other("Invalid time value"))?;
        let mut read = SupplierRead {
            provider: "twilio".into(),
            read_at,
            rates: own_fee_rates(&at[..10]),
            complete: vec!["fees".into()],
            unpriced: vec![],
            failed: vec![],
        };
        let voice: BTreeSet<_> =
            match try_join_all(self.parents().into_iter().map(|p| self.voice_countries(p))).await {
                Ok(lists) => lists.into_iter().flatten().collect(),
                Err(error) => {
                    read.failed.push(ReadFailed {
                        scope: "voice:*".into(),
                        why: format!("the list of countries could not be read: {error}"),
                    });
                    BTreeSet::new()
                }
            };
        let scopes = ["US", "CA"]
            .into_iter()
            .chain(NO_TEXT_FEE_COUNTRIES.iter().copied())
            .map(|c| Scope::new("messaging", c, &at))
            .chain(voice.iter().map(|c| Scope::new("voice", c, &at)))
            .chain(
                NUMBER_COUNTRIES
                    .iter()
                    .map(|c| Scope::new("numbers", c, &at)),
            );
        let day_rates = DayRates::new();
        let work: Vec<_> = scopes
            .enumerate()
            .map(|(index, scope)| {
                let day = &day_rates;
                async move {
                    let result = scope.read(self, day).await;
                    (index, scope.key, result)
                }
            })
            .collect();
        let mut results: Vec<_> = stream::iter(work).buffer_unordered(8).collect().await;
        results.sort_by_key(|r| r.0);
        for (_, scope, result) in results {
            match result {
                Err(error) => read.failed.push(ReadFailed {
                    scope,
                    why: error.to_string(),
                }),
                Ok(part) => {
                    for rate in part.rates {
                        if rate.cost > 0 {
                            read.rates.push(rate);
                        } else {
                            read.unpriced.push(Unpriced {
                                item: rate.item,
                                why: format!("Twilio gives a price of nothing for it ({scope})"),
                            });
                        }
                    }
                    read.unpriced.extend(part.unpriced);
                    read.complete.push(scope);
                }
            }
        }
        let mut seen = HashSet::new();
        read.unpriced.retain(|u| seen.insert(u.item.clone()));
        Ok(read)
    }
}
