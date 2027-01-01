// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

use madops_base::db::{Param, Row};
use madops_base::ids::new_id;
use madops_base::indexmap::IndexMap;
use madops_base::json::iso_ms;
use madops_base::seams::declared::billing::PlanMarginsRead;
use madops_base::seams::declared::wallet::SupplierRead;
use madops_base::seams::twilio::Exchange;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::batcher::SliceBatcher;
use crate::db::{Fail, LockKind, Pool, R, Tx, WalletRefusal, at, flag, int, m, opt, pm, text, with_tx};
use crate::ledger::{AccountSpec, Accounts, PROMO, Posting, Q, USD, agency_ledger, code, post};
use crate::money::{M, format_minor};
use crate::prices::{AiCaps, BoughtFromUs, PerUsd, PlanMargins, Prices, RebillTerm, kind_of, plan_price};
use crate::supplier::{IMPORT_VERSIONS_FROM, MOST_WITHDRAWN_BPS, RateDetail, SupplierPricing, WITHDRAW_GUARD_FROM, same_price, stage};
use crate::tools::words::{is_elsewhere, is_part};
use crate::db::lock;

pub const CLEAR: &str = "(b.available >= 0 and (b.kind <> 'slice' or not exists (
  select 1 from wallet.deferred_charge d where d.account_id = b.account_id and d.sub_account_id = b.sub_account_id and d.applied_at is null)))";

pub fn dispute_key(dispute: &str) -> String {
    format!("dispute:{dispute}")
}

pub fn dispute_won_key(dispute: &str) -> String {
    format!("dispute-won:{dispute}")
}

pub fn own_reason(dispute: &str) -> String {
    format!("dispute {dispute}")
}

pub fn reclaimable(slice: &str, idle: &str) -> String {
    format!(
        "coalesce((select sum(i.available) from wallet.balance_row i
              where i.account_id = {slice}.account_id and i.kind = 'slice' and i.sub_account_id <> {slice}.sub_account_id and i.available > 0
                and (i.last_spend_at is null or i.last_spend_at < {idle})
                and not exists (select 1 from wallet.deferred_charge d where d.account_id = i.account_id and d.sub_account_id = i.sub_account_id and d.applied_at is null)), 0)"
    )
}

pub const NOT_OWING: &str = "not exists (select 1 from wallet.deferred_charge d where d.account_id = b.account_id and d.sub_account_id = b.sub_account_id and d.applied_at is null)";

pub fn refusal(code: &'static str, message: impl Into<String>) -> Fail {
    Fail::refusal(code, message)
}

pub fn refusal_with(code: &'static str, message: impl Into<String>, detail: &[(&str, String)]) -> Fail {
    Fail::Refusal(WalletRefusal { code, message: message.into(), detail: detail.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect() })
}

#[derive(Clone, Debug)]
pub struct SubInfo {
    pub account_id: String,
    pub sub_account_id: String,
    pub slice_row: String,
    pub sub_row: Option<String>,
    pub ledger: Option<String>,
}

#[derive(Clone, Debug)]
pub struct AccountInfo {
    pub account_id: String,
    pub row: String,
    pub currency: Option<String>,
}

#[derive(Clone, Copy, Debug)]
pub struct BalanceOwing {
    pub account_row: M,
    pub reserved: M,
    pub owed: M,
    pub short: M,
    pub total: M,
    pub paused: bool,
}

#[derive(Clone, Debug)]
pub struct RefundRequest {
    pub op_key: String,
    pub account_id: String,
    pub payment_ref: String,
    pub amount: M,
    pub state: String,
    pub provider_refund_id: Option<String>,
    pub ask_key: Option<String>,
    pub created_at: i64,
}

pub const REFUND_COLUMNS: &str = "op_key, account_id, payment_ref, amount::text as amount, state, provider_refund_id, ask_key, created_at";

pub fn refund_request_of(r: &Row) -> RefundRequest {
    RefundRequest {
        op_key: text(r, "op_key"),
        account_id: text(r, "account_id"),
        payment_ref: text(r, "payment_ref"),
        amount: m(r, "amount"),
        state: text(r, "state"),
        provider_refund_id: opt(r, "provider_refund_id"),
        ask_key: opt(r, "ask_key"),
        created_at: r.ms("created_at").unwrap_or(0),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowKind {
    Account,
    Slice,
    SubWallet,
}

impl RowKind {
    fn rank(self) -> u8 {
        match self {
            Self::Account => 0,
            Self::Slice => 1,
            Self::SubWallet => 2,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct RefillResult {
    pub moved: M,
    pub covered: bool,
    pub paused: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LineSpec {
    pub ledger: String,
    pub kind: String,
    pub item: Option<String>,
    pub debit: String,
    pub credit: String,
    #[serde(with = "amount_text")]
    pub amount: M,
    pub op_id: String,
}

mod amount_text {
    use serde::{Deserialize, Deserializer, Serializer};

    use crate::money::M;

    pub fn serialize<S: Serializer>(value: &M, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&value.to_string())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<M, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Ok(match value {
            serde_json::Value::String(text) => crate::money::parse_m(&text),
            serde_json::Value::Number(n) => n.as_i64().map(M::from).unwrap_or(0),
            _ => 0,
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Limit {
    None,
    Fixed(Option<M>),
    Inbound,
    Hold { use_floor: bool, owed: M },
}

pub struct Group {
    pub lines: Vec<LineSpec>,
    pub cause: String,
    pub limit: Limit,
}

struct Move {
    group: usize,
    row: String,
    avail: M,
    res: M,
    limit: Option<M>,
    cause: String,
}

#[derive(Clone, Debug)]
pub struct Applied {
    pub ok: bool,
    pub failed_row: Option<String>,
}

#[derive(Clone)]
pub struct Config {
    pub clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    pub refill_seconds: f64,
    pub refill_min: M,
    pub refill_max: M,
    pub max_share_of_account_bps: i64,
    pub idle_ms: i64,
    pub deadline_ms: i64,
    pub longest_hold_ms: i64,
    pub ai: AiCaps,
    pub slice_floor: M,
    pub sub_floor: M,
    pub inbound_allowance: M,
    pub currency_decimals: u32,
    pub bought_from_us: BoughtFromUs,
    pub margins: Option<Arc<dyn PlanMarginsRead>>,
    pub exchange: Option<Arc<dyn Exchange>>,
}

pub fn default_config(clock: Arc<dyn Fn() -> i64 + Send + Sync>) -> Config {
    Config {
        clock,
        refill_seconds: 6.0,
        refill_min: 100_000,
        refill_max: 500_000_000,
        max_share_of_account_bps: 1_000,
        idle_ms: 30 * 60_000,
        deadline_ms: 15 * 60_000,
        longest_hold_ms: 72 * 3_600_000,
        ai: AiCaps { loops: 3, in_tokens: 8_000, out_tokens: 1_000 },
        slice_floor: -1_000_000,
        sub_floor: -1_000_000,
        inbound_allowance: 1_000_000,
        currency_decimals: 2,
        bought_from_us: Arc::new(|_| true),
        margins: None,
        exchange: None,
    }
}

#[derive(Clone, Debug)]
pub struct RebillSet {
    pub rebill: bool,
    pub markup_bps: Option<i64>,
    pub currency: String,
}

pub type RebillTerms = IndexMap<String, RebillSet>;

#[derive(Clone, Debug)]
pub struct DayRates {
    pub day: String,
    pub per_euro: Vec<(String, String)>,
}

static LAST_RATES: Mutex<Option<DayRates>> = Mutex::new(None);
static STALE_ALERTED_ON: Mutex<Option<String>> = Mutex::new(None);
static SYSTEM_BATCHER: OnceLock<Arc<SliceBatcher>> = OnceLock::new();

const RATES_FRESH_MS: i64 = 7 * 86_400_000;

fn decimal_of(text: Option<&str>) -> Option<(M, M)> {
    let t = madops_base::shared::js::trim(text.unwrap_or(""));
    let (whole, fraction) = match t.split_once('.') {
        Some((w, f)) => (w, f),
        None => (t, ""),
    };
    if whole.is_empty() || !whole.bytes().all(|c| c.is_ascii_digit()) || (t.contains('.') && (fraction.is_empty() || !fraction.bytes().all(|c| c.is_ascii_digit()))) {
        return None;
    }
    let n: M = format!("{whole}{fraction}").parse().ok()?;
    if n > 0 { Some((n, 10_i128.pow(fraction.len() as u32))) } else { None }
}

pub fn per_usd_of(currency: &str, per_euro: &[(String, String)]) -> Option<PerUsd> {
    let c = currency.to_uppercase();
    let get = |k: &str| per_euro.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str());
    let usd = decimal_of(get("USD"))?;
    let other = if c == "EUR" { (1, 1) } else { decimal_of(get(&c))? };
    Some(PerUsd { n: other.0 * usd.1, d: other.1 * usd.0 })
}

pub fn term_of_reservation(rebill: bool, bps: Option<i64>, n: Option<String>, d: Option<String>) -> Option<RebillTerm> {
    if !rebill {
        return None;
    }
    match bps {
        None => Some(RebillTerm::AccountPrice),
        Some(markup_bps) => {
            let per_usd = match (n, d) {
                (Some(n), Some(d)) => Some(Some(PerUsd { n: crate::money::parse_m(&n), d: crate::money::parse_m(&d) })),
                _ => None,
            };
            Some(RebillTerm::Markup { markup_bps, per_usd })
        }
    }
}

pub fn rate_of(term: Option<&RebillTerm>) -> Option<PerUsd> {
    match term {
        Some(RebillTerm::Markup { per_usd: Some(Some(rate)), .. }) => Some(*rate),
        _ => None,
    }
}

pub fn refusal_message(reason: &str) -> String {
    if reason == "unpriced" {
        return "It has no price here now, so nothing was done. It goes once a price for it is in force.".to_owned();
    }
    madops_base::shared::wallet_refusal::wallet_refused(reason, None)
}

pub struct Wallet {
    pub pool: Pool,
    pub cfg: Arc<Config>,
    pub prices: Arc<Prices>,
    pub accounts: Accounts,
    pub(crate) subs: Mutex<HashMap<String, SubInfo>>,
    owners: Mutex<HashMap<String, String>>,
    pub(crate) accts: Mutex<HashMap<String, AccountInfo>>,
    pub(crate) fx_rates: Mutex<HashMap<String, Option<PerUsd>>>,
    pub(crate) floors: Mutex<HashMap<String, M>>,
    pub(crate) inbound_limits: Mutex<HashMap<String, M>>,
    pub(crate) refilling: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    pub(crate) batcher: Arc<SliceBatcher>,
}

impl Wallet {
    pub fn new(pool: Pool, cfg: Arc<Config>, prices: Arc<Prices>) -> Arc<Self> {
        let batcher = if pool.savepoints() { Arc::new(SliceBatcher::new(200)) } else { SYSTEM_BATCHER.get_or_init(|| Arc::new(SliceBatcher::new(200))).clone() };
        Arc::new(Self {
            pool,
            cfg,
            prices,
            accounts: Accounts::default(),
            subs: Mutex::new(HashMap::new()),
            owners: Mutex::new(HashMap::new()),
            accts: Mutex::new(HashMap::new()),
            fx_rates: Mutex::new(HashMap::new()),
            floors: Mutex::new(HashMap::new()),
            inbound_limits: Mutex::new(HashMap::new()),
            refilling: Mutex::new(HashMap::new()),
            batcher,
        })
    }

    pub fn on(&self, db: madops_base::db::Db) -> Arc<Self> {
        Self::new(Pool::on(db), self.cfg.clone(), self.prices.clone())
    }

    pub fn now(&self) -> i64 {
        (self.cfg.clock)()
    }

    pub(crate) fn q(&self) -> Q<'_> {
        Q::Pool(&self.pool)
    }

    pub async fn open_account(&self, account_id: &str, agency_currency: Option<&str>) -> R<()> {
        let a = account_id;
        let ours = |code: String, ledger: &str, kind: &str, account: Option<&str>| AccountSpec::new(code, ledger, kind, "ours").of(account, None);
        self.accounts
            .ensure_many(
                self.q(),
                &[
                    ours(code::PROMO_EXPENSE.into(), USD, "promo_expense", None),
                    ours(code::REFUNDS_DUE.into(), USD, "refunds_due", None),
                    ours(code::DISPUTE_FEES.into(), USD, "dispute_fees", None),
                    ours(code::UNATTRIBUTED.into(), USD, "unattributed", None),
                    ours(code::STRIPE_OURS.into(), USD, "payment_account", None),
                    ours(code::PROMO_ISSUED.into(), PROMO, "promo_issued", None),
                    ours(code::PROMO_USED.into(), PROMO, "promo_used", None),
                    ours(code::wallet(a), USD, "account_wallet", Some(a)),
                    ours(code::promo(a), PROMO, "promo_unspent", Some(a)),
                ],
                &[],
            )
            .await?;
        let w = self.accounts.id(self.q(), &code::wallet(a)).await?;
        self.pool
            .execute(
                "insert into wallet.balance_row (id, kind, account_id, ledger, available_account_id, cause)
       values ($1, 'account', $2, $3, $4, 'open') on conflict do nothing",
                &[Param::from(new_id()), Param::from(a), Param::from(USD), Param::from(w)],
            )
            .await?;
        if let Some(currency) = agency_currency.filter(|c| !c.is_empty()) {
            self.rebilling_ledger(a, currency).await?;
        }
        lock(&self.accts).remove(a);
        Ok(())
    }

    async fn rebilling_ledger(&self, account_id: &str, currency: &str) -> R<String> {
        let ledger = agency_ledger(account_id, currency);
        self.accounts.ensure(self.q(), AccountSpec::new(code::agency_payments(account_id), ledger.clone(), "payment_account", "agency").of(Some(account_id), None)).await?;
        let chosen = self.accounts.get(self.q(), &code::agency_payments(account_id)).await?.ledger;
        if chosen != ledger {
            let have = chosen.get(account_id.len() + 1..).unwrap_or("").to_owned();
            return Err(refusal_with("one_rebilling_currency", format!("This Account rebills in {have}; it cannot also rebill in {currency}"), &[("currency", have)]));
        }
        lock(&self.accts).remove(account_id);
        Ok(ledger)
    }

    pub async fn open_sub_account(&self, account_id: &str, sub_account_id: &str, rebill_currency: Option<&str>) -> R<()> {
        let (a, sub) = (account_id, sub_account_id);
        let mine = |code: String, ledger: &str, kind: &str, holder: &str| AccountSpec::new(code, ledger, kind, holder).of(Some(a), Some(sub));
        let rebill_ledger = match rebill_currency.filter(|c| !c.is_empty()) {
            Some(c) => Some(self.rebilling_ledger(a, c).await?),
            None => None,
        };
        let slice_floor = self.cfg.slice_floor;
        let mut accounts = vec![mine(code::slice(a, sub), USD, "budget_slice", "ours"), mine(code::held(a, sub), USD, "reserved", "ours")];
        if let Some(l) = &rebill_ledger {
            accounts.push(mine(code::cw(a, sub), l, "sub_account_wallet", "agency"));
            accounts.push(mine(code::cw_held(a, sub), l, "reserved", "agency"));
        }
        self.accounts.ensure_many(self.q(), &accounts, &[]).await?;
        let sl = self.accounts.id(self.q(), &code::slice(a, sub)).await?;
        let hd = self.accounts.id(self.q(), &code::held(a, sub)).await?;
        self.pool
            .execute(
                "insert into wallet.balance_row (id, kind, account_id, sub_account_id, ledger, available_account_id, reserved_account_id, floor, inbound_limit, refill_chunk, cause)
       values ($1, 'slice', $2, $3, $4, $5, $6, $7, $8, $9, 'open') on conflict do nothing",
                &[Param::from(new_id()), Param::from(a), Param::from(sub), Param::from(USD), Param::from(sl), Param::from(hd), pm(slice_floor), pm(slice_floor - self.cfg.inbound_allowance), Param::Null],
            )
            .await?;
        if let Some(ledger) = rebill_ledger {
            let cw = self.accounts.id(self.q(), &code::cw(a, sub)).await?;
            let ch = self.accounts.id(self.q(), &code::cw_held(a, sub)).await?;
            let sub_floor = self.cfg.sub_floor;
            self.pool
                .execute(
                    "insert into wallet.balance_row (id, kind, account_id, sub_account_id, ledger, available_account_id, reserved_account_id, floor, inbound_limit, cause)
         values ($1, 'sub_wallet', $2, $3, $4, $5, $6, $7, $8, 'open') on conflict do nothing",
                    &[Param::from(new_id()), Param::from(a), Param::from(sub), Param::from(ledger), Param::from(cw), Param::from(ch), pm(sub_floor), pm(sub_floor - self.cfg.inbound_allowance)],
                )
                .await?;
        }
        lock(&self.subs).remove(&format!("{a}/{sub}"));
        lock(&self.owners).remove(sub);
        Ok(())
    }

    pub async fn publish_prices(&self, version: i64, valid_from: i64, items: &[(String, crate::prices::PriceLine)]) -> R<()> {
        if !items.is_empty() {
            let mut specs = Vec::new();
            for (item, p) in items {
                specs.push(AccountSpec::new(code::usage(item), USD, "usage", "ours"));
                specs.push(AccountSpec::new(code::cost(&p.provider), USD, "cost", "ours"));
                specs.push(AccountSpec::new(code::owed(&p.provider), USD, "provider_liability", format!("provider:{}", p.provider)));
            }
            self.accounts.ensure_many(self.q(), &specs, &[]).await?;
            self.pool
                .execute(
                    "insert into wallet.price_book (version, item, per_units, price, cost, provider, valid_from)
         select $1, item, per_units, price, cost, provider,
                coalesce((select min(valid_from) from wallet.price_book where version = $1), greatest($2, (select $8::timestamptz from wallet.price_book limit 1)))
         from unnest($3::text[], $4::int[], $5::bigint[], $6::bigint[], $7::text[]) as p(item, per_units, price, cost, provider)
         order by item on conflict do nothing",
                    &[
                        Param::from(version),
                        at(valid_from),
                        Param::array(&items.iter().map(|(i, _)| i.clone()).collect::<Vec<_>>()),
                        Param::array(&items.iter().map(|(_, p)| p.per.unwrap_or(1).to_string()).collect::<Vec<_>>()),
                        Param::array(&items.iter().map(|(_, p)| p.price.to_string()).collect::<Vec<_>>()),
                        Param::array(&items.iter().map(|(_, p)| p.cost.to_string()).collect::<Vec<_>>()),
                        Param::array(&items.iter().map(|(_, p)| p.provider.clone()).collect::<Vec<_>>()),
                        at(self.now()),
                    ],
                )
                .await?;
        }
        self.prices.load(&self.pool).await
    }

    pub async fn reload_prices(&self) -> R<()> {
        self.prices.load(&self.pool).await
    }

    pub async fn publish_supplier_rates(&self, read: &SupplierRead, pricing: SupplierPricing) -> R<Value> {
        let now = self.now();
        let read_at = read.read_at.timestamp_millis();
        let unpriced: Vec<Value> = read
            .unpriced
            .iter()
            .map(|u| json!({ "item": u.item, "why": u.why }))
            .chain(read.failed.iter().map(|f| json!({ "item": format!("{}:*", f.scope), "why": f.why })))
            .collect();
        let unpriced = madops_base::json::stringify(&Value::Array(unpriced));
        let record_sql = "insert into wallet.price_import (id, provider, started_at, finished_at, outcome, version, published, withdrawn, confirmed, unpriced, why) values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)";
        let record_args = |outcome: &str, version: Option<i64>, published: usize, withdrawn: usize, confirmed: usize, why: Option<&str>| -> Vec<Param> {
            vec![
                Param::from(new_id()),
                Param::from(read.provider.as_str()),
                at(read_at),
                at(self.now()),
                Param::from(outcome),
                Param::from(version),
                Param::from(published),
                Param::from(withdrawn),
                Param::from(confirmed),
                Param::from(unpriced.as_str()),
                Param::from(why),
            ]
        };
        let refused = |why: &str| json!({ "outcome": "refused", "version": null, "published": 0, "withdrawn": 0, "confirmed": 0, "why": why });
        let staged = match stage(read, pricing) {
            Ok(rates) => rates,
            Err(why) => {
                self.pool.execute(record_sql, &record_args("refused", None, 0, 0, 0, Some(&why))).await?;
                let short = String::from_utf16_lossy(&why.encode_utf16().take(2_000).collect::<Vec<u16>>());
                self.alert(None, "price_import_refused", None, None, &[("provider", read.provider.clone()), ("why", short)]).await?;
                return Ok(refused(&why));
            }
        };
        for r in &staged {
            self.accounts.ensure(self.q(), AccountSpec::new(code::usage(&r.item), USD, "usage", "ours")).await?;
        }
        self.accounts.ensure(self.q(), AccountSpec::new(code::cost(&read.provider), USD, "cost", "ours")).await?;
        self.accounts.ensure(self.q(), AccountSpec::new(code::owed(&read.provider), USD, "provider_liability", format!("provider:{}", read.provider))).await?;
        let complete: HashSet<String> = read.complete.iter().cloned().collect();
        enum Out {
            Stale(String),
            Refused(String),
            Done(Value),
        }
        let (staged, complete, record_args) = (&staged, &complete, &record_args);
        let result = with_tx(&self.pool, |tx: Tx| async move {
            let tx = &tx;
            tx.q("select pg_advisory_xact_lock(hashtext('wallet.price-import'))", &[]).await?;
            let newest = tx.one("select max(started_at) as at from wallet.price_import where provider = $1 and outcome in ('published', 'confirmed')", &[Param::from(read.provider.as_str())]).await?;
            if let Some(newest_at) = newest.ms("at") {
                if newest_at > read_at {
                    return Ok(Out::Stale(format!("a newer read, of {}, was published already", iso_ms(newest_at))));
                }
            }
            let rows = tx
                .q(
                    "select distinct on (item) item, version, per_units, price, cost, detail, withdrawn from (
           select item, version, valid_from, per_units, price::text, cost::text, detail, false as withdrawn from wallet.price_book where source = 'import' and provider = $1
           union all
           select item, version, valid_from, 1, null, null, null, true from wallet.price_withdrawal where provider = $1) x
         order by item, valid_from desc, version desc",
                    &[Param::from(read.provider.as_str())],
                )
                .await?;
            let current: IndexMap<String, &Row> = rows.iter().filter(|x| !flag(x, "withdrawn")).map(|x| (text(x, "item"), x)).collect();
            let changed: Vec<&crate::supplier::StagedRate> = staged
                .iter()
                .filter(|r| match current.get(&r.item) {
                    None => true,
                    Some(c) => {
                        let detail = RateDetail::from_json(&c.value("detail"));
                        let price = crate::db::m_opt(c, "price").unwrap_or(-1);
                        let cost = crate::db::m_opt(c, "cost").unwrap_or(-1);
                        !same_price(r, int(c, "per_units"), price, cost, detail.as_ref())
                    }
                })
                .collect();
            let priced: HashSet<&str> = staged.iter().map(|r| r.item.as_str()).collect();
            let withdraw: Vec<String> = current
                .values()
                .filter(|c| {
                    let item = text(c, "item");
                    !priced.contains(item.as_str()) && RateDetail::from_json(&c.value("detail")).is_some_and(|d| complete.contains(&d.scope))
                })
                .map(|c| text(c, "item"))
                .collect();
            if current.len() as i64 >= WITHDRAW_GUARD_FROM && (withdraw.len() as i128) * 10_000 > (current.len() as i128) * M::from(MOST_WITHDRAWN_BPS) {
                return Ok(Out::Refused(format!("the read would withdraw {} of {} imported prices at once", withdraw.len(), current.len())));
            }
            let mut version: Option<i64> = None;
            if !changed.is_empty() || !withdraw.is_empty() {
                let last = tx
                    .one(
                        "select max(version) as v from (select version from wallet.price_book where version >= $1 union all select version from wallet.price_withdrawal where version >= $1) x",
                        &[Param::from(IMPORT_VERSIONS_FROM)],
                    )
                    .await?;
                let v = IMPORT_VERSIONS_FROM.max(last.i64("v").unwrap_or(IMPORT_VERSIONS_FROM - 1) + 1);
                version = Some(v);
                if !changed.is_empty() {
                    tx.q(
                        "insert into wallet.price_book (version, item, per_units, price, cost, provider, valid_from, source, detail)
             select $1, item, per, price, cost, $2, $3, 'import', detail from unnest($4::text[], $5::int[], $6::bigint[], $7::bigint[], $8::jsonb[]) as t(item, per, price, cost, detail)",
                        &[
                            Param::from(v),
                            Param::from(read.provider.as_str()),
                            at(now),
                            Param::array(&changed.iter().map(|r| r.item.clone()).collect::<Vec<_>>()),
                            Param::array(&changed.iter().map(|r| r.per.to_string()).collect::<Vec<_>>()),
                            Param::array(&changed.iter().map(|r| r.price.to_string()).collect::<Vec<_>>()),
                            Param::array(&changed.iter().map(|r| r.cost.to_string()).collect::<Vec<_>>()),
                            Param::array(&changed.iter().map(|r| madops_base::json::stringify(&r.detail.to_json())).collect::<Vec<_>>()),
                        ],
                    )
                    .await?;
                }
                if !withdraw.is_empty() {
                    tx.q(
                        "insert into wallet.price_withdrawal (version, item, provider, valid_from, why) select $1, item, $2, $3, $4 from unnest($5::text[]) as t(item)",
                        &[
                            Param::from(v),
                            Param::from(read.provider.as_str()),
                            at(now),
                            Param::from(format!("no longer in {}'s price list, read complete at {}", read.provider, iso_ms(read_at))),
                            Param::array(&withdraw),
                        ],
                    )
                    .await?;
                    tx.q("delete from wallet.price_fresh where item = any($1::text[])", &[Param::array(&withdraw)]).await?;
                }
            }
            tx.q(
                "insert into wallet.price_fresh (item, provider, confirmed_at, fresh_until) select item, $2, $3, $4 from unnest($1::text[]) as t(item)
         on conflict (item) do update set provider = excluded.provider, confirmed_at = excluded.confirmed_at, fresh_until = excluded.fresh_until",
                &[Param::array(&staged.iter().map(|r| r.item.clone()).collect::<Vec<_>>()), Param::from(read.provider.as_str()), at(read_at), at(read_at + pricing.fresh_for_ms)],
            )
            .await?;
            let outcome = if version.is_none() { "confirmed" } else { "published" };
            tx.q(record_sql, &record_args(outcome, version, changed.len(), withdraw.len(), staged.len(), None)).await?;
            Ok::<Out, Fail>(Out::Done(json!({ "outcome": outcome, "version": version, "published": changed.len(), "withdrawn": withdraw.len(), "confirmed": staged.len() })))
        })
        .await?;
        match result {
            Out::Stale(why) => {
                self.pool.execute(record_sql, &record_args("refused", None, 0, 0, 0, Some(&why))).await?;
                Ok(refused(&why))
            }
            Out::Refused(why) => {
                self.pool.execute(record_sql, &record_args("refused", None, 0, 0, 0, Some(&why))).await?;
                self.alert(None, "price_import_refused", None, None, &[("provider", read.provider.clone()), ("why", why.clone())]).await?;
                Ok(refused(&why))
            }
            Out::Done(value) => {
                self.prices.load(&self.pool).await?;
                Ok(value)
            }
        }
    }

    pub async fn rates(&self, at_ms: i64, account_id: Option<&str>) -> R<Vec<Value>> {
        let margins = match account_id {
            None => None,
            Some(a) => self.margins_for(a).await?,
        };
        let rows = self
            .pool
            .query(
                "select b.item, b.version, b.valid_from, b.per_units, b.price::text, b.cost::text, b.provider, b.detail, f.fresh_until
         from wallet.price_book b left join wallet.price_fresh f on f.item = b.item
        where b.source = 'import' and b.valid_from <= $1 order by b.item, b.valid_from desc, b.version desc",
                &[at(at_ms)],
            )
            .await?;
        let book = self.prices.now();
        let version = book.version_at(at_ms).ok();
        let mut out = Vec::new();
        let mut done = HashSet::new();
        for r in &rows {
            let item = text(r, "item");
            if !done.insert(item.clone()) {
                continue;
            }
            let Some(version) = version else { continue };
            if !book.imported(&item, version) || !book.in_force(&item, at_ms) {
                continue;
            }
            if book.line(&item, version)?.1 != m(r, "price") {
                continue;
            }
            out.push(json!({
                "item": item,
                "version": int(r, "version"),
                "validFrom": r.ms("valid_from"),
                "per": int(r, "per_units"),
                "price": plan_price(&item, m(r, "price"), m(r, "cost"), margins).to_string(),
                "cost": m(r, "cost").to_string(),
                "provider": text(r, "provider"),
                "freshUntil": r.ms("fresh_until"),
                "detail": r.value("detail"),
            }));
        }
        Ok(out)
    }

    pub(crate) async fn sub(&self, sub_account_id: &str, account_id: Option<&str>, tx: Option<&Tx>) -> R<SubInfo> {
        let a = match account_id {
            Some(a) => a.to_owned(),
            None => self.owner_of(sub_account_id).await?,
        };
        let key = format!("{a}/{sub_account_id}");
        if let Some(hit) = lock(&self.subs).get(&key) {
            return Ok(hit.clone());
        }
        let sql = "select id, kind, account_id, ledger from wallet.balance_row where account_id = $1 and sub_account_id = $2";
        let args = [Param::from(a.as_str()), Param::from(sub_account_id)];
        let rows = match tx {
            Some(tx) => tx.q(sql, &args).await?,
            None => self.pool.query(sql, &args).await?,
        };
        let Some(slice) = rows.iter().find(|x| text(x, "kind") == "slice") else {
            return Err(refusal("not_found", format!("Sub-account {sub_account_id} has no Wallet")));
        };
        let sw = rows.iter().find(|x| text(x, "kind") == "sub_wallet");
        let info = SubInfo {
            account_id: text(slice, "account_id"),
            sub_account_id: sub_account_id.to_owned(),
            slice_row: text(slice, "id"),
            sub_row: sw.map(|x| text(x, "id")),
            ledger: sw.map(|x| text(x, "ledger")),
        };
        lock(&self.subs).insert(key, info.clone());
        Ok(info)
    }

    async fn owner_of(&self, sub_account_id: &str) -> R<String> {
        if let Some(hit) = lock(&self.owners).get(sub_account_id) {
            return Ok(hit.clone());
        }
        let r = self
            .pool
            .first(
                "select coalesce((select account_id from public.sub_accounts where id = $1),
                       (select account_id from wallet.balance_row where kind = 'slice' and sub_account_id = $1 order by account_id limit 1))::text as a",
                &[Param::from(sub_account_id)],
            )
            .await?;
        let Some(a) = r.and_then(|r| opt(&r, "a")) else {
            return Err(refusal("not_found", format!("Sub-account {sub_account_id} has no Wallet")));
        };
        lock(&self.owners).insert(sub_account_id.to_owned(), a.clone());
        Ok(a)
    }

    pub(crate) async fn account(&self, account_id: &str) -> R<AccountInfo> {
        if let Some(hit) = lock(&self.accts).get(account_id) {
            return Ok(hit.clone());
        }
        let row = self.pool.first("select id from wallet.balance_row where account_id = $1 and kind = 'account'", &[Param::from(account_id)]).await?;
        let Some(row) = row else { return Err(refusal("not_found", format!("Account {account_id} has no Wallet"))) };
        let cur = self.pool.first("select ledger from wallet.ledger_account where account_id = $1 and type = 'payment_account' limit 1", &[Param::from(account_id)]).await?;
        let ledger = cur.and_then(|r| opt(&r, "ledger"));
        let info = AccountInfo { account_id: account_id.to_owned(), row: text(&row, "id"), currency: ledger.filter(|l| !l.is_empty()).map(|l| l.get(account_id.len() + 1..).unwrap_or("").to_owned()) };
        lock(&self.accts).insert(account_id.to_owned(), info.clone());
        Ok(info)
    }

    fn row_of(&self, c: &str) -> R<Option<(String, RowKind, bool)>> {
        if let Some(a) = c.strip_suffix(":wallet").filter(|a| is_id(a)) {
            let Some(acct) = lock(&self.accts).get(a).cloned() else { return Err(Fail::other(format!("Account {a} is not loaded"))) };
            return Ok(Some((acct.row, RowKind::Account, true)));
        }
        let Some((head, tail)) = c.rsplit_once(':') else { return Ok(None) };
        if !["slice", "held", "cw", "cw-held"].contains(&tail) {
            return Ok(None);
        }
        let Some((a, s)) = head.split_once('/') else { return Ok(None) };
        if !is_id(a) || !is_id(s) {
            return Ok(None);
        }
        let Some(info) = lock(&self.subs).get(&format!("{a}/{s}")).cloned() else {
            return Err(Fail::other(format!("Sub-account {s} of Account {a} is not loaded")));
        };
        match tail {
            "slice" => Ok(Some((info.slice_row, RowKind::Slice, true))),
            "held" => Ok(Some((info.slice_row, RowKind::Slice, false))),
            _ => {
                let Some(sub_row) = info.sub_row else { return Err(Fail::other(format!("Sub-account {s} has no Sub-account Wallet"))) };
                Ok(Some((sub_row, RowKind::SubWallet, tail == "cw")))
            }
        }
    }

    pub(crate) fn inbound_limit_of(&self, row_id: &str) -> R<M> {
        lock(&self.inbound_limits).get(row_id).copied().ok_or_else(|| Fail::other(format!("no inbound limit loaded for row {row_id}")))
    }

    fn limit_of(&self, limit: Limit, kind: RowKind, row_id: &str) -> R<Option<M>> {
        Ok(match limit {
            Limit::None => None,
            Limit::Fixed(value) => value,
            Limit::Inbound => {
                if kind == RowKind::Slice {
                    Some(self.inbound_limit_of(row_id)?)
                } else {
                    None
                }
            }
            Limit::Hold { use_floor, owed } => {
                let base = if use_floor {
                    lock(&self.floors).get(row_id).copied().ok_or_else(|| Fail::other(format!("no floor loaded for row {row_id}")))?
                } else {
                    0
                };
                if kind == RowKind::Slice { Some(base + owed) } else { Some(base) }
            }
        })
    }

    fn moves_of(&self, group: &Group, index: usize) -> R<Vec<Move>> {
        let mut by_row: IndexMap<String, (RowKind, M, M)> = IndexMap::new();
        let mut add = |c: &str, x: M| -> R<()> {
            let Some((row, kind, available)) = self.row_of(c)? else { return Ok(()) };
            let e = by_row.entry(row).or_insert((kind, 0, 0));
            if available {
                e.1 += x;
            } else {
                e.2 += x;
            }
            Ok(())
        };
        for l in &group.lines {
            add(&l.debit, -l.amount)?;
            add(&l.credit, l.amount)?;
        }
        let mut rows: Vec<(String, (RowKind, M, M))> = by_row.into_iter().filter(|(_, d)| d.1 != 0 || d.2 != 0).collect();
        rows.sort_by_key(|(_, d)| d.0.rank());
        let mut out = Vec::new();
        for (row, (kind, avail, res)) in rows {
            let limit = if avail < 0 { self.limit_of(group.limit, kind, &row)? } else { None };
            out.push(Move { group: index, row, avail, res, limit, cause: group.cause.clone() });
        }
        Ok(out)
    }

    pub(crate) async fn apply_groups(&self, tx: &Tx, groups: &[Group]) -> R<Vec<Applied>> {
        let mut moves = Vec::new();
        for (i, g) in groups.iter().enumerate() {
            moves.extend(self.moves_of(g, i)?);
        }
        let mut out: Vec<Applied> = groups.iter().map(|_| Applied { ok: true, failed_row: None }).collect();
        if moves.is_empty() {
            return Ok(out);
        }
        let r = tx
            .q(
                "select grp, ok, failed_row from wallet.apply_moves($1::int[], $2::uuid[], $3::bigint[], $4::bigint[], $5::bigint[], $6::text[], $7)",
                &[
                    Param::array(&moves.iter().map(|m| m.group.to_string()).collect::<Vec<_>>()),
                    Param::array(&moves.iter().map(|m| m.row.clone()).collect::<Vec<_>>()),
                    Param::array(&moves.iter().map(|m| m.avail.to_string()).collect::<Vec<_>>()),
                    Param::array(&moves.iter().map(|m| m.res.to_string()).collect::<Vec<_>>()),
                    crate::db::nulls(&moves.iter().map(|m| m.limit.map(|l| l.to_string())).collect::<Vec<_>>()),
                    Param::array(&moves.iter().map(|m| m.cause.clone()).collect::<Vec<_>>()),
                    at(self.now()),
                ],
            )
            .await?;
        for x in &r {
            let g = int(x, "grp") as usize;
            if let Some(slot) = out.get_mut(g) {
                *slot = Applied { ok: flag(x, "ok"), failed_row: opt(x, "failed_row") };
            }
        }
        Ok(out)
    }

    pub(crate) async fn write_lines(&self, tx: &Tx, account_id: &str, sub_account_id: &str, lines: &[LineSpec]) -> R<()> {
        if lines.is_empty() {
            return Ok(());
        }
        let specs: Vec<AccountSpec> = lines
            .iter()
            .filter(|l| l.credit == code::rebill(account_id, l.item.as_deref().unwrap_or("")))
            .map(|l| AccountSpec::new(l.credit.clone(), l.ledger.clone(), "rebill", "agency").of(Some(account_id), None))
            .collect();
        let required: Vec<String> = lines.iter().flat_map(|l| [l.debit.clone(), l.credit.clone()]).collect();
        let accounts = self.accounts.ensure_many(Q::Tx(tx), &specs, &required).await?;
        let mut ids = Vec::new();
        let mut debits = Vec::new();
        let mut credits = Vec::new();
        for l in lines {
            ids.push(new_id());
            let (Some(debit), Some(credit)) = (accounts.get(&l.debit), accounts.get(&l.credit)) else { return Err(Fail::other("Could not load all ledger accounts")) };
            debits.push(debit.id.clone());
            credits.push(credit.id.clone());
        }
        tx.q(
            "insert into wallet.line (id, ledger, account_id, sub_account_id, kind, item, debit_account_id, credit_account_id, amount, op_id, applied_at)
       select id, lg, $1, $2, k, it, dr, cr, amt, op, $3
         from unnest($4::uuid[], $5::text[], $6::text[], $7::text[], $8::uuid[], $9::uuid[], $10::bigint[], $11::text[])
           as t(id, lg, k, it, dr, cr, amt, op)",
            &[
                Param::from(account_id),
                Param::from(sub_account_id),
                at(self.now()),
                Param::array(&ids),
                Param::array(&lines.iter().map(|l| l.ledger.clone()).collect::<Vec<_>>()),
                Param::array(&lines.iter().map(|l| l.kind.clone()).collect::<Vec<_>>()),
                crate::db::nulls(&lines.iter().map(|l| l.item.clone()).collect::<Vec<_>>()),
                Param::array(&debits),
                Param::array(&credits),
                Param::array(&lines.iter().map(|l| l.amount.to_string()).collect::<Vec<_>>()),
                Param::array(&lines.iter().map(|l| l.op_id.clone()).collect::<Vec<_>>()),
            ],
        )
        .await?;
        Ok(())
    }

    pub(crate) async fn lock_sub(&self, tx: &Tx, info: &SubInfo, slice_only: bool) -> R<()> {
        let both = info.sub_row.is_some() && !slice_only;
        tx.touch(LockKind::Slice, &info.sub_account_id)?;
        if both {
            tx.touch(LockKind::SubWallet, &info.sub_account_id)?;
        }
        let ids: Vec<String> = match (&info.sub_row, both) {
            (Some(sub_row), true) => vec![info.slice_row.clone(), sub_row.clone()],
            _ => vec![info.slice_row.clone()],
        };
        tx.q("select id from wallet.balance_row where id = any($1::uuid[]) order by case kind when 'slice' then 0 else 1 end for update", &[Param::array(&ids)]).await?;
        Ok(())
    }

    pub(crate) async fn lock_account(&self, tx: &Tx, a: &AccountInfo) -> R<(M, bool)> {
        tx.touch(LockKind::Account, &a.account_id)?;
        let r = tx.one("select available::text, paused from wallet.balance_row where id = $1 for update", &[Param::from(a.row.as_str())]).await?;
        Ok((m(&r, "available"), flag(&r, "paused")))
    }

    pub(crate) async fn post_now(&self, tx: &Tx, items: Vec<(Posting, Option<M>, Option<&str>)>) -> R<bool> {
        let now = iso_ms(self.now());
        let mut groups = Vec::new();
        for (p, limit, cause) in items {
            if !post(tx, &self.accounts, &p, &now).await? {
                continue;
            }
            groups.push(Group {
                cause: cause.map_or_else(|| p.kind.clone(), str::to_owned),
                limit: Limit::Fixed(limit),
                lines: vec![LineSpec { ledger: p.ledger.clone(), kind: p.kind.clone(), item: p.item.clone(), debit: p.debit.clone(), credit: p.credit.clone(), amount: p.amount, op_id: p.op_key.clone() }],
            });
        }
        let res = self.apply_groups(tx, &groups).await?;
        if let Some(bad) = res.iter().position(|x| !x.ok) {
            return Err(Fail::other(format!("wallet: the database refused a posting ({})", groups.get(bad).map_or("?", |g| g.cause.as_str()))));
        }
        Ok(!groups.is_empty())
    }

    pub(crate) async fn alert(&self, tx: Option<&Tx>, kind: &str, account_id: Option<&str>, sub_account_id: Option<&str>, detail: &[(&str, String)]) -> R<()> {
        let mut object = serde_json::Map::new();
        for (k, v) in detail {
            object.insert((*k).to_owned(), Value::String(v.clone()));
        }
        let args = [Param::from(new_id()), Param::from(kind), Param::from(account_id), Param::from(sub_account_id), Param::from(madops_base::json::stringify(&Value::Object(object))), at(self.now())];
        let sql = "insert into wallet.internal_alert (id, kind, account_id, sub_account_id, detail, created_at) values ($1, $2, $3, $4, $5, $6)";
        match tx {
            Some(tx) => {
                tx.q(sql, &args).await?;
            }
            None => {
                self.pool.execute(sql, &args).await?;
            }
        }
        Ok(())
    }

    pub(crate) async fn load_limits(&self, info: &SubInfo) -> R<()> {
        if lock(&self.floors).contains_key(&info.slice_row) {
            return Ok(());
        }
        let r = self
            .pool
            .query("select id, floor::text, inbound_limit::text from wallet.balance_row where account_id = $1 and sub_account_id = $2", &[Param::from(info.account_id.as_str()), Param::from(info.sub_account_id.as_str())])
            .await?;
        for x in &r {
            lock(&self.floors).insert(text(x, "id"), m(x, "floor"));
            lock(&self.inbound_limits).insert(text(x, "id"), m(x, "inbound_limit"));
        }
        Ok(())
    }

    pub(crate) async fn prepared(&self, sub_account_id: &str, account_id: Option<&str>) -> R<SubInfo> {
        let info = self.sub(sub_account_id, account_id, None).await?;
        self.account(&info.account_id).await?;
        self.load_limits(&info).await?;
        Ok(info)
    }

    pub fn holdable(&self, item: &str, at_ms: i64) -> bool {
        let book = self.prices.now();
        match crate::prices::token_items(item) {
            Some((a, b)) => book.in_force(&a, at_ms) && book.in_force(&b, at_ms),
            None => book.in_force(item, at_ms),
        }
    }

    pub async fn estimate(&self, account_id: &str, item: &str, units: M) -> R<M> {
        let margins = self.margins_for(account_id).await?;
        let now = self.now();
        let book = self.prices.now();
        Ok(book.estimate(account_id, item, units, book.version_at(now)?, now, None, margins, self.cfg.ai)?.0)
    }

    pub(crate) async fn is_agency(&self, account_id: &str) -> R<bool> {
        Ok(self.pool.first("select 1 from public.accounts where id = $1 and kind <> 'single-business'", &[Param::from(account_id)]).await?.is_some())
    }

    pub async fn covers(&self, account_id: &str, sub_account_id: &str, item: &str, units: M) -> R<bool> {
        Ok(self.holdable(item, self.now()) && self.short(account_id, &[(sub_account_id.to_owned(), item.to_owned(), units)], M::MAX).await? == [(None, None)])
    }

    pub async fn short(&self, account_id: &str, asks: &[(String, String, M)], most: M) -> R<Vec<(Option<bool>, Option<bool>)>> {
        let now = self.now();
        let mut subs: Vec<&str> = asks.iter().map(|(sub, ..)| sub.as_str()).collect();
        subs.sort_unstable();
        subs.dedup();
        let args = [Param::from(account_id), Param::array(&subs)];
        let rows = self
            .pool
            .query(
                "select s.id as sub, w.id as sub_row, w.ledger, coalesce(l.available, 0)::text as slice, coalesce(w.available, 0)::text as client,
                    (select coalesce(sum(d.slice_amount), 0) from wallet.deferred_charge d where d.account_id = $1 and d.sub_account_id = s.id and d.applied_at is null)::text as owed
               from unnest($2::uuid[]) s(id)
               left join wallet.balance_row l on l.account_id = $1 and l.sub_account_id = s.id and l.kind = 'slice'
               left join wallet.balance_row w on w.account_id = $1 and w.sub_account_id = s.id and w.kind = 'sub_wallet'",
                &args,
            )
            .await?;
        let mut terms: HashMap<String, RebillTerms> = HashMap::new();
        for r in self.pool.query("select s.id as sub, t.item, t.rebill, t.markup_bps, t.currency from unnest($2::uuid[]) s(id), lateral public.rebilling_terms($1, s.id) t", &args).await? {
            terms.entry(text(&r, "sub")).or_default().insert(text(&r, "item"), RebillSet { rebill: flag(&r, "rebill"), markup_bps: r.i64("markup_bps"), currency: text(&r, "currency") });
        }
        let account = self.balance_owing(account_id).await?;
        let margins = self.margins_for(account_id).await?;
        let book = self.prices.now();
        let version = book.version_at(now)?;
        let mut out = Vec::with_capacity(asks.len());
        for (sub, item, units) in asks {
            let Some(here) = rows.iter().find(|r| text(r, "sub") == *sub).filter(|_| self.holdable(item, now)) else {
                out.push((None, None));
                continue;
            };
            let info = SubInfo { account_id: account_id.to_owned(), sub_account_id: sub.clone(), slice_row: String::new(), sub_row: opt(here, "sub_row"), ledger: opt(here, "ledger") };
            self.load_rate(&info).await?;
            let term = terms.get(sub).and_then(|terms| self.term_for(&info, terms, item));
            let (slice, client) = book.estimate(account_id, item, *units, version, now, term.as_ref(), margins, self.cfg.ai)?;
            let (slice, client) = if slice > most { (most, client * most / slice) } else { (slice, client) };
            let free = m(here, "slice") - m(here, "owed") + (account.account_row - account.short).max(0);
            let left = m(here, "client");
            out.push(((term.is_some() && left < client).then_some(left > 0), (account.paused || free < slice).then_some(free > 0)));
        }
        Ok(out)
    }

    pub async fn usage_cost(&self, sub_account_id: &str, item: &str, quantity: M, quantity_out: M) -> R<(M, Option<(M, String)>)> {
        let info = self.prepared(sub_account_id, None).await?;
        self.load_rate(&info).await?;
        let margins = self.margins_for(&info.account_id).await?;
        let now = self.now();
        let book = self.prices.now();
        let version = book.version_at(now)?;
        let terms = self.rebill_terms(&info, None).await?;
        let term = self.term_for(&info, &terms, item);
        let mut ours: M = 0;
        let mut theirs: Option<M> = if term.is_none() { None } else { Some(0) };
        for (b_item, units) in crate::prices::billed_items(item, quantity, quantity_out) {
            let version = book.last_priced(&b_item, version);
            ours += book.ours(&b_item, units, version, margins)?;
            let price = match &term {
                None => None,
                Some(t) => book.their_price(&info.account_id, t, &b_item, units, version, now, margins)?,
            };
            theirs = match (theirs, price) {
                (Some(t), Some(p)) => Some(t + p),
                _ => None,
            };
        }
        let currency = match theirs {
            None => None,
            Some(_) => self.account(&info.account_id).await?.currency,
        };
        Ok((ours, match (theirs, currency) {
            (Some(t), Some(c)) => Some((t, c)),
            _ => None,
        }))
    }

    pub(crate) async fn rebill_terms(&self, info: &SubInfo, tx: Option<&Tx>) -> R<RebillTerms> {
        if info.sub_row.is_none() {
            return Ok(IndexMap::new());
        }
        self.terms_of(&info.account_id, &info.sub_account_id, tx).await
    }

    pub async fn terms_of(&self, account_id: &str, sub_account_id: &str, tx: Option<&Tx>) -> R<RebillTerms> {
        let sql = "select item, rebill, markup_bps, currency from public.rebilling_terms($1, $2)";
        let args = [Param::from(account_id), Param::from(sub_account_id)];
        let rows = match tx {
            Some(tx) => tx.q(sql, &args).await?,
            None => self.pool.query(sql, &args).await?,
        };
        Ok(rows.iter().map(|r| (text(r, "item"), RebillSet { rebill: flag(r, "rebill"), markup_bps: r.i64("markup_bps"), currency: text(r, "currency") })).collect())
    }

    pub async fn per_usd(&self, currency: &str) -> R<Option<PerUsd>> {
        if self.cfg.exchange.is_none() {
            return Ok(Some(PerUsd { n: 1, d: 1 }));
        }
        self.conversion_rate(currency).await
    }

    pub(crate) async fn conversion_rate(&self, currency: &str) -> R<Option<PerUsd>> {
        if currency == USD {
            return Ok(Some(PerUsd { n: 1, d: 1 }));
        }
        let Some(read) = self.cfg.exchange.clone() else {
            return Ok(self.kept_rates(currency).await?.and_then(|rates| per_usd_of(currency, &rates.per_euro)));
        };
        let mut rates: Option<DayRates> = match read.rates().await {
            Ok(got) => {
                let got = DayRates { day: got.day, per_euro: got.per_euro.into_iter().collect() };
                let last_day = lock(&LAST_RATES).as_ref().map(|r| r.day.clone());
                if last_day.as_deref() != Some(got.day.as_str()) {
                    self.keep_rates(&got).await;
                }
                *lock(&LAST_RATES) = Some(got.clone());
                Some(got)
            }
            Err(_) => lock(&LAST_RATES).clone(),
        };
        let mut rate = rates.as_ref().and_then(|r| per_usd_of(currency, &r.per_euro));
        if rate.is_none() {
            if let Some(kept) = self.kept_rates(currency).await? {
                rate = per_usd_of(currency, &kept.per_euro);
                let mut last = lock(&LAST_RATES);
                if last.is_none() {
                    *last = Some(kept.clone());
                }
                rates = Some(kept);
            }
        }
        if let (Some(_), Some(r)) = (rate, &rates) {
            self.alert_stale(&r.day).await;
        }
        lock(&self.fx_rates).insert(currency.to_owned(), rate);
        Ok(rate)
    }

    async fn keep_rates(&self, rates: &DayRates) {
        let per_euro: serde_json::Map<String, Value> = rates.per_euro.iter().map(|(k, v)| (k.clone(), Value::String(v.clone()))).collect();
        let body = madops_base::json::stringify(&Value::Object(per_euro));
        let body = &body;
        let _ = with_tx(&self.pool, |tx: Tx| async move {
            tx.q("insert into wallet.exchange_rate (day, per_euro, read_at) values ($1, $2, $3) on conflict (day) do nothing", &[Param::from(rates.day.as_str()), Param::from(body.as_str()), at(self.now())]).await
        })
        .await;
    }

    async fn kept_rates(&self, currency: &str) -> R<Option<DayRates>> {
        let c = currency.to_uppercase();
        let r = self
            .pool
            .first(
                "select to_char(day, 'YYYY-MM-DD') as day, per_euro from wallet.exchange_rate
        where per_euro ? 'USD' and ($1 = 'EUR' or per_euro ? $1) order by day desc limit 1",
                &[Param::from(c)],
            )
            .await?;
        Ok(r.map(|x| DayRates {
            day: text(&x, "day"),
            per_euro: x.value("per_euro").as_object().map(|o| o.iter().map(|(k, v)| (k.clone(), v.as_str().map_or_else(|| v.to_string(), str::to_owned))).collect()).unwrap_or_default(),
        }))
    }

    async fn alert_stale(&self, day: &str) {
        let now = self.now();
        let Some(day_ms) = madops_base::json::parse_instant_ms(&format!("{day}T00:00:00Z")) else { return };
        if now - day_ms <= RATES_FRESH_MS {
            return;
        }
        let today = iso_ms(now)[..10].to_owned();
        if lock(&STALE_ALERTED_ON).as_deref() == Some(today.as_str()) {
            return;
        }
        let body = madops_base::json::stringify(&json!({ "on": today, "day": day }));
        let (body, today_ref) = (&body, &today);
        let done = with_tx(&self.pool, |tx: Tx| async move {
            tx.q("select pg_advisory_xact_lock(hashtext('wallet.rebill_rate_stale'))", &[]).await?;
            tx.q(
                "insert into wallet.internal_alert (id, kind, account_id, sub_account_id, detail, created_at)
           select $1, 'rebill_rate_stale', null, null, $2, $3
            where not exists (select 1 from wallet.internal_alert a where a.kind = 'rebill_rate_stale' and a.detail ->> 'on' = $4::text)",
                &[Param::from(new_id()), Param::from(body.as_str()), at(now), Param::from(today_ref.as_str())],
            )
            .await
        })
        .await;
        if done.is_ok() {
            *lock(&STALE_ALERTED_ON) = Some(today);
        }
    }

    pub(crate) fn currency_of(info: &SubInfo) -> Option<String> {
        info.ledger.as_ref().map(|l| l.get(info.account_id.len() + 1..).unwrap_or("").to_owned())
    }

    pub(crate) async fn load_rate(&self, info: &SubInfo) -> R<()> {
        let currency = Self::currency_of(info);
        if let (Some(_), Some(c)) = (&info.sub_row, currency) {
            if c != USD {
                self.per_usd(&c).await?;
            }
        }
        Ok(())
    }

    fn rated(&self, info: &SubInfo, term: RebillTerm) -> RebillTerm {
        let RebillTerm::Markup { markup_bps, .. } = term else { return term };
        if self.cfg.exchange.is_none() {
            return term;
        }
        let Some(currency) = Self::currency_of(info) else { return term };
        if currency == USD {
            return term;
        }
        let rate = lock(&self.fx_rates).get(&currency).copied().flatten();
        RebillTerm::Markup { markup_bps, per_usd: Some(rate) }
    }

    pub(crate) fn term_for(&self, info: &SubInfo, terms: &RebillTerms, item: &str) -> Option<RebillTerm> {
        info.sub_row.as_ref()?;
        let set = kind_of(item).and_then(|k| terms.get(k))?;
        match (set.rebill, set.markup_bps) {
            (true, Some(markup_bps)) => Some(self.rated(info, RebillTerm::Markup { markup_bps, per_usd: None })),
            _ => None,
        }
    }

    pub async fn rebilled_prices(&self, sub_account_id: &str, account_id: Option<&str>) -> R<Vec<(String, M)>> {
        let info = self.sub(sub_account_id, account_id, None).await?;
        self.load_rate(&info).await?;
        let margins = self.margins_for(&info.account_id).await?;
        let now = self.now();
        let book = self.prices.now();
        let version = book.version_at(now)?;
        let terms = self.rebill_terms(&info, None).await?;
        let mut out = Vec::new();
        for item in book.items(version) {
            let term = self.term_for(&info, &terms, &item);
            let (per, _) = book.line(&item, version)?;
            let price = match term {
                None => 0,
                Some(t) => book.their_price(&info.account_id, &t, &item, per, version, now, margins)?.unwrap_or(0),
            };
            out.push((item, price));
        }
        Ok(out)
    }

    pub async fn client_prices(&self, sub_account_id: &str, asks: &[(String, f64, Option<f64>)]) -> R<Vec<Option<(M, String)>>> {
        let info = self.sub(sub_account_id, None, None).await?;
        let terms = self.terms_of(&info.account_id, sub_account_id, None).await?;
        self.load_rate(&info).await?;
        let margins = self.margins_for(&info.account_id).await?;
        let now = self.now();
        let book = self.prices.now();
        let version = book.version_at(now)?;
        let currency = Self::currency_of(&info);
        let priced = |term: &RebillTerm, item: &str, units: f64, units_out: Option<f64>| -> R<Option<M>> {
            let mut sum: M = 0;
            let whole = |x: f64| if x.fract() == 0.0 && x.is_finite() { Some(x as M) } else { None };
            let (Some(units), Some(units_out)) = (whole(units), whole(units_out.unwrap_or(0.0))) else { return Ok(None) };
            for (b_item, b_units) in crate::prices::billed_items(item, units, units_out) {
                match book.their_price(&info.account_id, term, &b_item, b_units, version, now, margins)? {
                    None => return Ok(None),
                    Some(p) => sum += p,
                }
            }
            Ok(Some(sum))
        };
        Ok(asks
            .iter()
            .map(|(item, units, units_out)| {
                let term = self.term_for(&info, &terms, item);
                let amount = match term {
                    None => None,
                    Some(t) => priced(&t, item, *units, *units_out).ok().flatten(),
                };
                match (amount, &currency) {
                    (Some(a), Some(c)) => Some((a, c.clone())),
                    _ => None,
                }
            })
            .collect())
    }

    pub async fn markup_prices(&self, account_id: &str, asks: &[(String, M, i64, String)]) -> R<Vec<Option<M>>> {
        let margins = self.margins_for(account_id).await?;
        let now = self.now();
        let mut out = Vec::new();
        for (item, units, markup_bps, currency) in asks {
            let got: R<Option<M>> = async {
                let Some(per_usd) = self.per_usd(currency).await? else { return Ok(None) };
                let term = RebillTerm::Markup { markup_bps: *markup_bps, per_usd: Some(Some(per_usd)) };
                let book = self.prices.now();
                Ok(Some(book.estimate(account_id, item, *units, book.version_at(now)?, now, Some(&term), margins, self.cfg.ai)?.1))
            }
            .await;
            out.push(got.ok().flatten());
        }
        Ok(out)
    }

    pub async fn our_prices(&self, account_id: &str, asks: &[(String, M)]) -> R<Vec<Option<M>>> {
        let margins = self.margins_for(account_id).await?;
        let now = self.now();
        let book = self.prices.now();
        let Ok(version) = book.version_at(now) else { return Ok(asks.iter().map(|_| None).collect()) };
        Ok(asks.iter().map(|(item, units)| book.estimate(account_id, item, *units, version, now, None, margins, self.cfg.ai).ok().map(|e| e.0)).collect())
    }

    pub async fn kind_prices(&self, account_id: &str, kind: &str, markup: Option<(i64, String)>) -> R<Vec<(String, M, M, Option<M>)>> {
        let margins = self.margins_for(account_id).await?;
        let now = self.now();
        let book = self.prices.now();
        let version = book.version_at(now)?;
        let term = match markup {
            None => None,
            Some((markup_bps, currency)) => Some(RebillTerm::Markup { markup_bps, per_usd: Some(self.per_usd(&currency).await?) }),
        };
        let mut out = Vec::new();
        for item in book.items(version) {
            if kind_of(&item) != Some(kind) || is_elsewhere(&item) || is_part(&item) || !book.in_force(&item, now) {
                continue;
            }
            let (per, price) = book.line(&item, version)?;
            if price == 0 {
                continue;
            }
            let theirs = match &term {
                None => None,
                Some(term) => book.their_price(account_id, term, &item, per, version, now, margins)?,
            };
            out.push((item.clone(), per, book.ours(&item, per, version, margins)?, theirs));
        }
        Ok(out)
    }

    pub(crate) async fn margins_for(&self, account_id: &str) -> R<Option<PlanMargins>> {
        let Some(read) = self.cfg.margins.clone() else { return Ok(None) };
        let db = self.pool.db().await?;
        let got = read.margins(account_id, &db).await?;
        Ok(got.map(|g| PlanMargins { usage: g.usage as i64, ai: g.ai as i64 }))
    }

    pub async fn ensure_rebilled_wallet(&self, account_id: &str, sub_account_id: &str, missing: bool) -> R<()> {
        if !missing {
            let open = self.pool.query("select 1 from wallet.balance_row where account_id = $1 and sub_account_id = $2 and kind = 'sub_wallet'", &[Param::from(account_id), Param::from(sub_account_id)]).await?;
            if !open.is_empty() {
                return Ok(());
            }
        }
        let terms = self.terms_of(account_id, sub_account_id, None).await?;
        let Some(rebilled) = terms.values().find(|t| t.rebill).cloned() else { return Ok(()) };
        let chosen = self.pool.first("select ledger from wallet.ledger_account where code = $1", &[Param::from(code::agency_payments(account_id))]).await?;
        let ledger = chosen.and_then(|r| opt(&r, "ledger")).filter(|l| !l.is_empty());
        let wanted = match &ledger {
            Some(l) => l.get(account_id.len() + 1..).unwrap_or("").to_owned(),
            None => rebilled.currency.clone(),
        };
        let currency = self.pool.first("select public.rebilling_currency_choose($1, $2) as c", &[Param::from(account_id), Param::from(wanted)]).await?;
        let c = currency.and_then(|r| opt(&r, "c")).unwrap_or(rebilled.currency);
        self.open_sub_account(account_id, sub_account_id, Some(&c)).await
    }

    pub(crate) async fn reservation_account(&self, sub_account_id: &str, reservation_id: &str) -> R<Option<String>> {
        let r = self.pool.first("select account_id from wallet.reservation where id = $1 and sub_account_id = $2", &[Param::from(reservation_id), Param::from(sub_account_id)]).await?;
        Ok(r.map(|r| text(&r, "account_id")))
    }

    pub async fn mark_attempted(&self, sub_account_id: &str, op_id: &str) -> R<bool> {
        let r = self.pool.query("update wallet.permit set status = 'attempted' where sub_account_id = $1 and op_id = $2 and status = 'queued' returning id", &[Param::from(sub_account_id), Param::from(op_id)]).await?;
        Ok(!r.is_empty())
    }

    pub async fn reservation_open(&self, sub_account_id: &str, reservation_id: &str) -> R<Option<(String, bool, String, f64)>> {
        let r = self
            .pool
            .first(
                "select op_id, (state = any($3::text[]) and members_open > 0) as open, item, units::text from wallet.reservation where id = $1 and sub_account_id = $2",
                &[Param::from(reservation_id), Param::from(sub_account_id), Param::array(&["held", "unknown"])],
            )
            .await?;
        Ok(r.map(|row| (text(&row, "op_id"), flag(&row, "open"), text(&row, "item"), row.f64("units").unwrap_or(0.0))))
    }

    pub async fn record_without_lines(&self, u: &crate::slice::UsageReport, outcome: &str) -> R<bool> {
        let info = self.sub(&u.sub_account_id, u.account_id.as_deref(), None).await?;
        let when = u.happened_at.unwrap_or_else(|| self.now());
        let version = self.prices.now().version_at(when)?;
        let n = self
            .pool
            .execute(
                "insert into wallet.usage_event (id, account_id, sub_account_id, op_id, provider, provider_ref, direction, item, price_version, quantity, outcome,
         service_location, jurisdiction, happened_at, created_at)
       values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15) on conflict do nothing",
                &[
                    Param::from(new_id()),
                    Param::from(info.account_id.as_str()),
                    Param::from(u.sub_account_id.as_str()),
                    Param::from(u.op_id.as_str()),
                    Param::from(u.provider.as_str()),
                    Param::from(u.provider_ref.clone()),
                    Param::from(u.direction.clone().unwrap_or_else(|| "inbound".to_owned())),
                    Param::from(u.item.as_str()),
                    Param::from(version),
                    pm(u.quantity),
                    Param::from(outcome),
                    Param::from(u.service_location.clone()),
                    Param::from(u.jurisdiction.clone()),
                    at(when),
                    at(self.now()),
                ],
            )
            .await?;
        Ok(n > 0)
    }

    pub async fn balance_owing(&self, account_id: &str) -> R<BalanceOwing> {
        let r = self
            .pool
            .first(
                "select main::text as row, av::text, res::text, owed::text, short::text, paused from wallet.account_balances($1)",
                &[Param::from(account_id)],
            )
            .await?;
        let get = |c: &str| r.as_ref().map_or(0, |r| m(r, c));
        let (row, av, res, owed) = (get("row"), get("av"), get("res"), get("owed"));
        Ok(BalanceOwing { account_row: row, reserved: res, owed, short: get("short"), total: row + av + res - owed, paused: r.as_ref().is_some_and(|r| flag(r, "paused")) })
    }

    pub fn format_minor(&self, amount: M) -> String {
        format_minor(amount, self.cfg.currency_decimals, "$")
    }
}

fn is_id(text: &str) -> bool {
    text.len() == 36 && text.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c) || c == b'-')
}
