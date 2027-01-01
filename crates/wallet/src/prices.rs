// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use madops_base::db::Param;
use madops_base::indexmap::IndexMap;
use madops_base::json::{iso_ms, js_cmp};
use madops_base::shared::phone::{phone_calling_code, phone_country};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::db::{Fail, Pool, R, m};
use crate::money::{M, ceil_div};
use crate::supplier::{IMPORT_VERSIONS_FROM, price_at};

#[derive(Clone, Debug, PartialEq)]
pub struct PriceLine {
    pub per: Option<i64>,
    pub price: M,
    pub cost: M,
    pub provider: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Route {
    pub service: String,
    pub destination_prefixes: Vec<String>,
    pub origination_prefixes: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Book,
    Import,
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub per: M,
    pub price: M,
    pub cost: M,
    pub provider: String,
    pub source: Source,
    pub route: Option<Route>,
    pub scope: Option<String>,
}

#[derive(Clone, Debug)]
struct Step {
    pos: usize,
    entry: Option<Arc<Entry>>,
}

#[derive(Clone, Copy, Debug)]
pub struct AiCaps {
    pub loops: i64,
    pub in_tokens: i64,
    pub out_tokens: i64,
}

pub const AI: &str = "ai";
pub const AI_PRO: &str = "ai.pro";

pub fn token_items(item: &str) -> Option<(String, String)> {
    let model = item.starts_with(madops_base::pricing::MODEL_ITEMS) && ![".in", ".out", ".cached"].iter().any(|part| item.ends_with(part));
    (model || matches!(item, AI | AI_PRO | madops_base::pricing::NEON_ITEM)).then(|| (format!("{item}.in"), format!("{item}.out")))
}

pub const REBILL_KINDS: [&str; 6] = ["texts", "calls", "email", "ai", "numbers", "registrations"];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlanMargins {
    pub usage: i64,
    pub ai: i64,
}

pub fn plan_price(item: &str, price: M, cost: M, margins: Option<PlanMargins>) -> M {
    let Some(margins) = margins else { return price };
    let kind = kind_of(item);
    let bps = match kind {
        Some("ai") => Some(margins.ai),
        Some("texts" | "calls" | "numbers") => Some(margins.usage),
        _ => None,
    };
    match bps {
        None => price,
        Some(bps) => price.max(price_at(cost, bps)),
    }
}

pub fn kind_of(item: &str) -> Option<&'static str> {
    if item.starts_with("sms.") || item.starts_with("mms.") || item == "lookup" {
        return Some("texts");
    }
    if item.starts_with("voice.") {
        return Some("calls");
    }
    if item == AI || item.starts_with("ai.") {
        return Some("ai");
    }
    if item.starts_with("email.") {
        return Some("email");
    }
    if item.starts_with("number.") {
        return Some("numbers");
    }
    if item.starts_with("a2p.") {
        return Some("registrations");
    }
    None
}

pub fn phone_fee(item: &str) -> bool {
    matches!(kind_of(item), Some("numbers" | "registrations"))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PerUsd {
    pub n: M,
    pub d: M,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RebillTerm {
    Markup { markup_bps: i64, per_usd: Option<Option<PerUsd>> },
    AccountPrice,
}

#[derive(Default)]
struct Snapshot {
    steps: IndexMap<String, Vec<Step>>,
    versions: Vec<(i64, i64)>,
    positions: HashMap<i64, usize>,
    fresh: HashMap<String, i64>,
    scopes: IndexMap<String, usize>,
    first_imported: HashMap<String, usize>,
}

const APP_LEG: &str = "voice.app";

static SNAPSHOT: Mutex<Option<(String, Arc<Snapshot>)>> = Mutex::new(None);

const REVISION: &str = "select concat_ws('/', (select count(*) from wallet.price_book where version < $1), (select count(*) from wallet.price_import)) as revision";

fn shared_list(country: &str) -> &str {
    match country {
        "CA" => "US",
        "JE" | "GG" | "IM" => "GB",
        other => other,
    }
}

pub type BoughtFromUs = Arc<dyn Fn(&str) -> bool + Send + Sync>;

#[derive(Clone)]
pub struct PriceBook {
    snap: Arc<Snapshot>,
    agency: Arc<HashMap<String, Vec<(i64, M, String)>>>,
    bought_from_us: BoughtFromUs,
}

pub struct Prices {
    book: std::sync::RwLock<PriceBook>,
}

impl Prices {
    pub fn new(bought_from_us: BoughtFromUs) -> Self {
        Self { book: std::sync::RwLock::new(PriceBook::new(bought_from_us)) }
    }

    pub fn now(&self) -> PriceBook {
        self.book.read().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    pub async fn load(&self, pool: &Pool) -> R<()> {
        let loaded = self.now().loaded(pool).await?;
        *self.book.write().unwrap_or_else(std::sync::PoisonError::into_inner) = loaded;
        Ok(())
    }
}

pub fn no_price_book(t: i64) -> Fail {
    Fail::other(format!("no price book in force at {}", iso_ms(t)))
}

fn digits(text: &str) -> String {
    text.chars().filter(char::is_ascii_digit).collect()
}

impl PriceBook {
    pub fn new(bought_from_us: BoughtFromUs) -> Self {
        Self { snap: Arc::new(Snapshot::default()), agency: Arc::new(HashMap::new()), bought_from_us }
    }

    async fn build(pool: &Pool) -> R<Snapshot> {
        let rows = pool
            .query(
                "select version, item, per_units, price::text, cost::text, provider, valid_from, source, detail->'route' as route, detail->>'scope' as scope from wallet.price_book
       union all
       select version, item, 1, '0', '0', provider, valid_from, 'withdrawn', null, null from wallet.price_withdrawal",
                &[],
            )
            .await?;
        let mut vs: IndexMap<i64, i64> = IndexMap::new();
        for x in &rows {
            vs.insert(x.i64("version").unwrap_or(0), x.ms("valid_from").unwrap_or(0));
        }
        let mut versions: Vec<(i64, i64)> = vs.into_iter().collect();
        versions.sort_by(|a, b| a.1.cmp(&b.1).then(a.0.cmp(&b.0)));
        let positions: HashMap<i64, usize> = versions.iter().enumerate().map(|(i, (v, _))| (*v, i)).collect();
        let mut ordered: Vec<(&madops_base::db::Row, usize)> = rows.iter().map(|x| (x, positions.get(&x.i64("version").unwrap_or(0)).copied().unwrap_or(0))).collect();
        ordered.sort_by_key(|(_, pos)| *pos);
        let mut imported: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut steps: IndexMap<String, Vec<Step>> = IndexMap::new();
        let mut scopes: IndexMap<String, usize> = IndexMap::new();
        let mut first_imported: HashMap<String, usize> = HashMap::new();
        for (x, pos) in ordered {
            let source = x.string("source");
            let item = x.string("item");
            let scope = x.str("scope");
            if source == "import" {
                if let Some(scope) = &scope {
                    if !scopes.contains_key(scope) {
                        scopes.insert(scope.clone(), pos);
                    }
                }
                first_imported.entry(item.clone()).or_insert(pos);
            }
            if source == "book" && imported.contains(&item) {
                continue;
            }
            if source != "book" {
                imported.insert(item.clone());
            }
            let entry = if source == "withdrawn" {
                None
            } else {
                let import = source == "import";
                let route = if import { serde_json::from_value::<Route>(x.value("route")).ok() } else { None };
                Some(Arc::new(Entry {
                    per: M::from(x.i64("per_units").unwrap_or(1)),
                    price: m(x, "price"),
                    cost: m(x, "cost"),
                    provider: x.string("provider"),
                    source: if import { Source::Import } else { Source::Book },
                    route,
                    scope: if import { scope } else { None },
                }))
            };
            steps.entry(item).or_default().push(Step { pos, entry });
        }
        let fr = pool.query("select item, fresh_until from wallet.price_fresh", &[]).await?;
        let fresh: HashMap<String, i64> = fr.iter().map(|x| (x.string("item"), x.ms("fresh_until").unwrap_or(0))).collect();
        Ok(Snapshot { steps, versions, positions, fresh, scopes, first_imported })
    }

    async fn loaded(mut self, pool: &Pool) -> R<Self> {
        let revision = pool.first(REVISION, &[Param::from(IMPORT_VERSIONS_FROM)]).await?.map(|r| r.string("revision")).unwrap_or_default();
        let kept = if pool.savepoints() { None } else { SNAPSHOT.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone() };
        let snapshot = match kept {
            Some((at, snapshot)) if at == revision => snapshot,
            _ => {
                let built = Arc::new(Self::build(pool).await?);
                if !pool.savepoints() {
                    *SNAPSHOT.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some((revision, built.clone()));
                }
                built
            }
        };
        self.snap = snapshot;
        let ag = pool.query("select account_id, item, valid_from, currency, price::text from wallet.agency_price order by valid_from", &[]).await?;
        let mut agency: HashMap<String, Vec<(i64, M, String)>> = HashMap::new();
        for x in &ag {
            let key = format!("{}:{}", x.string("account_id"), x.string("item"));
            agency.entry(key).or_default().push((x.ms("valid_from").unwrap_or(0), m(x, "price"), x.string("currency")));
        }
        self.agency = Arc::new(agency);
        Ok(self)
    }

    pub fn version_at(&self, t: i64) -> R<i64> {
        let mut v = None;
        for (version, from) in &self.snap.versions {
            if *from <= t {
                v = Some(*version);
            }
        }
        v.ok_or_else(|| no_price_book(t))
    }

    fn found(&self, item: &str, version: i64) -> Option<Arc<Entry>> {
        let pos = *self.snap.positions.get(&version)?;
        let mut e = None;
        for step in self.snap.steps.get(item).map(Vec::as_slice).unwrap_or(&[]) {
            if step.pos > pos {
                break;
            }
            e = step.entry.clone();
        }
        e
    }

    pub fn last_priced(&self, item: &str, version: i64) -> i64 {
        let (None, Some(pos)) = (self.found(item, version), self.snap.positions.get(&version)) else { return version };
        let steps = self.snap.steps.get(item).map(Vec::as_slice).unwrap_or(&[]);
        let last = steps.iter().rev().find(|step| step.pos <= *pos && step.entry.is_some());
        last.and_then(|step| self.snap.versions.get(step.pos)).map_or(version, |(version, _)| *version)
    }

    pub fn entry(&self, item: &str, version: i64) -> R<Arc<Entry>> {
        self.found(item, version).ok_or_else(|| Fail::other(format!("no price for {item} in price book version {version}")))
    }

    pub fn items(&self, version: i64) -> Vec<String> {
        self.snap.steps.keys().filter(|item| self.found(item, version).is_some()).cloned().collect()
    }

    pub fn prices(&self, item: &str, version: i64) -> bool {
        self.found(item, version).is_some()
    }

    pub fn in_force(&self, item: &str, at: i64) -> bool {
        let Ok(version) = self.version_at(at) else { return false };
        let Some(e) = self.found(item, version) else { return false };
        if e.source == Source::Book {
            return true;
        }
        self.snap.fresh.get(item).is_some_and(|until| at < *until)
    }

    pub fn imported_under(&self, prefix: &str, at: i64) -> Vec<String> {
        let Ok(version) = self.version_at(at) else { return Vec::new() };
        self.snap.steps.keys().filter(|item| item.starts_with(prefix) && self.found(item, version).is_some_and(|e| e.source == Source::Import) && self.in_force(item, at)).cloned().collect()
    }

    pub fn route_item(&self, service: &str, to: &str, from: Option<&str>, at: i64) -> Option<String> {
        let dest = digits(to);
        let orig = from.map(digits).unwrap_or_default();
        if dest.is_empty() {
            return None;
        }
        let plus = format!("+{dest}");
        let dest_country = phone_country(&plus);
        let shared = if dest.starts_with('1') && !["US", "CA"].contains(&dest_country.as_deref().unwrap_or("US")) { 1 } else { 0 };
        let code_length = phone_calling_code(&plus).map(|c| c.chars().count()).unwrap_or(0);
        let other_country = |scope: Option<&str>| -> bool {
            let c = scope.and_then(|s| s.strip_prefix("voice:"));
            match (c, dest_country.as_deref()) {
                (Some(c), Some(d)) => shared_list(c) != shared_list(d),
                _ => false,
            }
        };
        let version = self.version_at(at).ok()?;
        let longest_of = |prefixes: &[String], digits: &str| -> i64 {
            prefixes.iter().fold(-1, |n, p| if !digits.is_empty() && digits.starts_with(p.as_str()) && (p.chars().count() as i64) > n { p.chars().count() as i64 } else { n })
        };
        struct Found {
            item: String,
            dest_len: i64,
            orig_len: i64,
            price: M,
        }
        let mut found: Vec<Found> = Vec::new();
        for (item, steps) in &self.snap.steps {
            if !steps.iter().any(|s| s.entry.as_ref().and_then(|e| e.route.as_ref()).is_some_and(|r| r.service == service)) {
                continue;
            }
            let Some(e) = self.found(item, version) else { continue };
            let Some(route) = &e.route else { continue };
            if route.service != service || !self.in_force(item, at) {
                continue;
            }
            let dest_len = longest_of(&route.destination_prefixes, &dest);
            if dest_len < 0 || dest_len <= shared || (dest_len <= code_length as i64 && other_country(e.scope.as_deref())) {
                continue;
            }
            let orig_len = if route.origination_prefixes.iter().any(|p| p.to_uppercase() == "ALL") { 0 } else { longest_of(&route.origination_prefixes, &orig) };
            found.push(Found { item: item.clone(), dest_len, orig_len, price: ceil_div(e.price, e.per) });
        }
        let longest = found.iter().fold(-1, |n, f| n.max(f.dest_len));
        let mut best: Option<&Found> = None;
        for f in &found {
            if f.dest_len != longest || f.orig_len < 0 {
                continue;
            }
            let better = match best {
                None => true,
                Some(b) => f.orig_len > b.orig_len || (f.orig_len == b.orig_len && (f.price > b.price || (f.price == b.price && js_cmp(&f.item, &b.item) == std::cmp::Ordering::Less))),
            };
            if better {
                best = Some(f);
            }
        }
        best.map(|b| b.item.clone())
    }

    pub fn imports_any(&self, prefix: &str, at: i64) -> bool {
        let Ok(version) = self.version_at(at) else { return false };
        self.snap.steps.keys().any(|item| item.starts_with(prefix) && self.found(item, version).is_some_and(|e| e.source == Source::Import) && self.in_force(item, at))
    }

    pub fn imported_scope(&self, scope: &str, at: i64) -> bool {
        let Ok(version) = self.version_at(at) else { return false };
        let Some(pos) = self.snap.positions.get(&version).copied() else { return false };
        let kind = scope.strip_suffix('*').filter(|_| scope.ends_with(":*"));
        self.snap.scopes.iter().any(|(s, from)| *from <= pos && match kind { None => s == scope, Some(k) => s.starts_with(k) })
    }

    pub fn leg_apart(&self, item: &str, at: i64) -> bool {
        let Ok(version) = self.version_at(at) else { return true };
        let Some(pos) = self.snap.positions.get(&version).copied() else { return true };
        let mut step: Option<&Step> = None;
        for s in self.snap.steps.get(item).map(Vec::as_slice).unwrap_or(&[]) {
            if s.pos > pos {
                break;
            }
            step = Some(s);
        }
        let Some(step) = step else { return true };
        let Some(entry) = &step.entry else { return true };
        if entry.source == Source::Book {
            return true;
        }
        self.snap.first_imported.get(APP_LEG).is_some_and(|apart| step.pos >= *apart)
    }

    pub fn line(&self, item: &str, version: i64) -> R<(M, M)> {
        let e = self.entry(item, version)?;
        Ok((e.per, e.price))
    }

    pub fn has_agency_price(&self, account_id: &str, item: &str) -> bool {
        self.agency.get(&format!("{account_id}:{}", self.agency_item(account_id, item))).is_some_and(|l| !l.is_empty())
    }

    pub fn agency_item(&self, account_id: &str, item: &str) -> String {
        if self.agency.get(&format!("{account_id}:{item}")).is_some_and(|l| !l.is_empty()) {
            return item.to_owned();
        }
        for base in ["number.local.month", "number.mobile.month", "number.national.month", "number.toll-free.month"] {
            if let Some(rest) = item.strip_prefix(base).and_then(|r| r.strip_prefix('.')) {
                if rest.len() == 2 && rest.chars().all(|c| c.is_ascii_lowercase()) {
                    return base.to_owned();
                }
            }
        }
        for base in ["sms.out", "sms.in", "mms.out", "mms.in", "voice.out", "voice.in"] {
            if item.strip_prefix(base).is_some_and(|r| r.starts_with('.')) {
                return base.to_owned();
            }
        }
        item.to_owned()
    }

    pub fn provider(&self, item: &str, version: i64) -> R<String> {
        Ok(self.entry(item, version)?.provider.clone())
    }

    pub fn provider_if_priced(&self, item: &str, version: i64) -> Option<String> {
        self.found(item, version).map(|e| e.provider.clone())
    }

    pub fn imported(&self, item: &str, version: i64) -> bool {
        self.found(item, version).is_some_and(|e| e.source == Source::Import)
    }

    pub fn ours(&self, item: &str, units: M, version: i64, margins: Option<PlanMargins>) -> R<M> {
        let e = self.entry(item, version)?;
        if !(self.bought_from_us)(&e.provider) {
            return Ok(0);
        }
        Ok(ceil_div(units * plan_price(item, e.price, e.cost, margins), e.per))
    }

    pub fn cost(&self, item: &str, units: M, version: i64) -> R<M> {
        let e = self.entry(item, version)?;
        Ok(ceil_div(units * e.cost, e.per))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn their_price(&self, account_id: &str, term: &RebillTerm, item: &str, units: M, version: i64, t: i64, margins: Option<PlanMargins>) -> R<Option<M>> {
        match term {
            RebillTerm::Markup { markup_bps, per_usd } => {
                let e = self.entry(item, version)?;
                if matches!(per_usd, Some(None)) {
                    return Ok(None);
                }
                let ours = plan_price(item, e.price, e.cost, margins);
                let unit = match per_usd {
                    Some(Some(rate)) => ceil_div(ours * rate.n, rate.d),
                    _ => ours,
                };
                Ok(Some(ceil_div(units * ceil_div(unit * M::from(*markup_bps), 10_000), e.per)))
            }
            RebillTerm::AccountPrice => {
                if self.has_agency_price(account_id, item) {
                    Ok(Some(self.agency_price(account_id, item, units, version, t)?))
                } else {
                    Ok(None)
                }
            }
        }
    }

    pub fn agency_price(&self, account_id: &str, item: &str, units: M, version: i64, t: i64) -> R<M> {
        let list = self.agency.get(&format!("{account_id}:{}", self.agency_item(account_id, item)));
        let mut p = None;
        for (from, price, _) in list.map(Vec::as_slice).unwrap_or(&[]) {
            if *from <= t {
                p = Some(*price);
            }
        }
        let Some(p) = p else { return Err(Fail::other(format!("Account {account_id} has no price for {item} at {}", iso_ms(t)))) };
        Ok(ceil_div(units * p, self.entry(item, version)?.per))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn estimate(&self, account_id: &str, item: &str, units: M, version: i64, at: i64, rebill: Option<&RebillTerm>, margins: Option<PlanMargins>, ai: AiCaps) -> R<(M, M)> {
        let theirs = |item: &str, units: M| -> R<M> {
            match rebill {
                None => Ok(0),
                Some(term) => Ok(self.their_price(account_id, term, item, units, version, at, margins)?.unwrap_or(0)),
            }
        };
        if let Some((input, output)) = token_items(item) {
            let calls = units * M::from(ai.loops);
            let in_t = M::from(ai.in_tokens);
            let out_t = M::from(ai.out_tokens);
            let slice = calls * (self.ours(&input, in_t, version, margins)? + self.ours(&output, out_t, version, margins)?);
            return Ok((slice, calls * (theirs(&input, in_t)? + theirs(&output, out_t)?)));
        }
        Ok((self.ours(item, units, version, margins)?, theirs(item, units)?))
    }
}

pub fn billed_items(item: &str, quantity: M, quantity_out: M) -> Vec<(String, M)> {
    if let Some((a, b)) = token_items(item) {
        return [(a, quantity), (b, quantity_out)].into_iter().filter(|(_, u)| *u > 0).collect();
    }
    if quantity > 0 { vec![(item.to_owned(), quantity)] } else { Vec::new() }
}

pub fn route_json(route: &Route) -> Value {
    serde_json::to_value(route).unwrap_or(Value::Null)
}
