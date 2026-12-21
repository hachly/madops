// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use madops_base::db::{Database, Param};
use madops_base::ids::uuidv7;
use madops_base::indexmap::IndexSet;
use madops_base::json::stringify;
use madops_base::kit::outbox::{Applied, EventRef, apply_once};
use madops_base::kit::usage::{USAGE_RECORDED, usage_record};
use madops_base::outbox::TOKEN_USAGE_RECORDED;
use serde_json::{Map, Value, json};

use crate::db::{Fail, Pool, R, text};
use crate::money::M;
use crate::prices::{PriceBook, kind_of, token_items};
use crate::slice::{ReserveRequest, ReserveResult, UsageReport};
use crate::wallet::Wallet;

pub const USAGE_CONSUMER: &str = "wallet.usage";

#[derive(Clone, Debug)]
pub struct UsageEventRow {
    pub event_id: String,
    pub account_id: String,
    pub sub_account_id: Option<String>,
    pub data: Value,
    pub raised_at: Option<i64>,
}

const RETRY_MS: [u64; 5] = [1_000, 5_000, 30_000, 120_000, 300_000];
const WINDOW_MS: i64 = 5 * 60_000;
const SWEEP_MS: Duration = Duration::from_millis(5 * 60_000);
const RETENTION_MS: i64 = 8 * 24 * 3_600_000;
const EXPIRY_MS: Duration = Duration::from_millis(30_000);
const OWN_ACCOUNT_PROVIDER: &str = "own-account";

async fn alert(pool: &Pool, kind: &str, row: &UsageEventRow, detail: &[(&str, String)], at: i64) -> R<()> {
    let mut body = Map::new();
    body.insert("event".into(), json!(row.event_id));
    for (k, v) in detail {
        body.insert((*k).to_owned(), json!(v));
    }
    pool.execute(
        "insert into wallet.internal_alert (id, kind, account_id, sub_account_id, detail, created_at) values ($1, $2, $3, $4, $5, $6)",
        &[
            Param::from(uuidv7(at)),
            Param::from(kind),
            Param::from(row.account_id.as_str()),
            Param::from(row.sub_account_id.clone()),
            Param::from(stringify(&Value::Object(body))),
            crate::db::at(at),
        ],
    )
    .await?;
    Ok(())
}

pub async fn ensure_wallet(w: &Wallet, account_id: &str, sub_account_id: &str) -> R<()> {
    let open = w
        .pool
        .query(
            "select kind from wallet.balance_row where (kind = 'account' and account_id = $1) or (kind in ('slice', 'sub_wallet') and account_id = $1 and sub_account_id = $2)",
            &[Param::from(account_id), Param::from(sub_account_id)],
        )
        .await?;
    let has = |kind: &str| open.iter().any(|r| text(r, "kind") == kind);
    if !has("account") {
        w.open_account(account_id, None).await?;
    }
    if !has("slice") {
        w.open_sub_account(account_id, sub_account_id, None).await?;
    }
    if !has("sub_wallet") {
        w.ensure_rebilled_wallet(account_id, sub_account_id, true).await?;
    }
    Ok(())
}

pub type Shown = Option<Vec<Option<(M, String)>>>;

pub async fn shown_prices(w: &Wallet, account_id: &str, sub_account_id: &str, asks: &[(String, f64, Option<f64>)]) -> R<Shown> {
    let terms = w.terms_of(account_id, sub_account_id, None).await?;
    if !terms.values().any(|t| t.rebill) {
        return Ok(None);
    }
    if asks.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let open = w
        .pool
        .query("select 1 from wallet.balance_row where account_id = $1 and sub_account_id = $2 and kind = 'sub_wallet'", &[Param::from(account_id), Param::from(sub_account_id)])
        .await?;
    if open.is_empty() {
        return Ok(Some(
            asks.iter()
                .map(|(item, units, units_out)| {
                    let term = terms.get(kind_of(item).unwrap_or(""));
                    match term {
                        Some(t) if *units == 0.0 && units_out.unwrap_or(0.0) == 0.0 && t.rebill && t.markup_bps.is_some() => Some((0, t.currency.clone())),
                        _ => None,
                    }
                })
                .collect(),
        ));
    }
    w.reload_prices().await?;
    Ok(Some(w.client_prices(sub_account_id, asks).await?))
}

fn provider_of(w: &Wallet, item: &str, version: i64, own_account: bool) -> R<String> {
    let book = w.prices.now();
    if own_account { Ok(book.provider_if_priced(item, version).unwrap_or_else(|| OWN_ACCOUNT_PROVIDER.to_owned())) } else { book.provider(item, version) }
}

fn str_of(u: &Value, key: &str) -> Option<String> {
    u.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn count_of(u: &Value, key: &str) -> Option<M> {
    u.get(key).and_then(Value::as_f64).map(|n| n as M)
}

pub async fn apply_usage(w: &Arc<Wallet>, row: &UsageEventRow) -> R<&'static str> {
    let at = w.now();
    let parsed = usage_record().parse(&row.data);
    let sub = row.sub_account_id.clone().unwrap_or_else(|| row.account_id.clone());
    let exists = row.sub_account_id.is_none() || !w.pool.query("select 1 from sub_accounts where id = $1", &[Param::from(sub.as_str())]).await?.is_empty();
    let u = match (&parsed, exists) {
        (Ok(u), true) => u.clone(),
        _ => {
            let why = match &parsed {
                Err(issues) => issues.iter().map(|i| format!("{} {}", i.path_text(), i.message)).collect::<Vec<_>>().join("; "),
                Ok(_) => "not in a Sub-account of its Account".to_owned(),
            };
            alert(&w.pool, "usage_invalid", row, &[("why", why)], at).await?;
            return Ok("invalid");
        }
    };
    ensure_wallet(w, &row.account_id, &sub).await?;
    let happened_at = match u.get("happenedAt").and_then(Value::as_str) {
        None => row.raised_at.unwrap_or(at),
        Some(text) => madops_base::js::date_parse(text).ok_or_else(|| Fail::other("Invalid time value"))?,
    };
    let item = str_of(&u, "item").unwrap_or_default();
    let key = str_of(&u, "key").unwrap_or_default();
    let own = u.get("ownAccount") == Some(&Value::Bool(true));
    let provider = match str_of(&u, "provider") {
        Some(p) => p,
        None => {
            let priced = token_items(&item).map_or(item.as_str(), |(first, _)| first);
            provider_of(w, priced, w.prices.now().version_at(happened_at)?, own)?
        }
    };
    let quantity = count_of(&u, "quantity").unwrap_or(0);
    let quantity_out = count_of(&u, "quantityOut").unwrap_or(0);
    let report = UsageReport {
        sub_account_id: sub.clone(),
        account_id: Some(row.account_id.clone()),
        op_id: key.clone(),
        provider,
        provider_ref: str_of(&u, "providerRef"),
        reservation_id: None,
        direction: Some(str_of(&u, "direction").unwrap_or_else(|| "outbound".to_owned())),
        item: item.clone(),
        quantity,
        quantity_out: Some(quantity_out),
        quantity_cached: count_of(&u, "quantityCached").unwrap_or(0),
        happened_at: Some(happened_at),
        service_location: str_of(&u, "serviceLocation"),
        jurisdiction: str_of(&u, "jurisdiction"),
    };
    if let Some(replaces) = str_of(&u, "replaces") {
        if !w.credit_usage(&sub, Some(&row.account_id), &replaces).await? {
            return Ok("released");
        }
        if quantity == 0 && quantity_out == 0 {
            return Ok("released");
        }
    }
    let reservation_id = str_of(&u, "reservationId");
    if own {
        return own_account(w, report, reservation_id).await;
    }
    if let Some(rid) = reservation_id {
        return w.settle(UsageReport { reservation_id: Some(rid), ..report }).await;
    }
    if report.direction.as_deref() == Some("inbound") {
        return w.charge(report).await;
    }
    let seen = w.pool.query("select 1 from wallet.usage_event where sub_account_id = $1 and op_id = $2", &[Param::from(sub.as_str()), Param::from(key.as_str())]).await?;
    if !seen.is_empty() {
        return Ok("replay");
    }
    if token_items(&item).is_none() && quantity > 0 {
        let reserved = w
            .reserve(ReserveRequest { sub_account_id: sub.clone(), account_id: Some(row.account_id.clone()), op_id: key.clone(), item: item.clone(), units: quantity, use_floor: false, hold_days: None })
            .await?;
        if let ReserveResult::Held { reservation_id, .. } = reserved {
            return w.settle(UsageReport { reservation_id: Some(reservation_id), ..report }).await;
        }
    }
    w.settle(report).await
}

async fn own_account(w: &Arc<Wallet>, report: UsageReport, reservation_id: Option<String>) -> R<&'static str> {
    if let Some(rid) = reservation_id {
        w.settle(UsageReport {
            op_id: format!("{}:released", report.op_id),
            reservation_id: Some(rid),
            provider_ref: None,
            quantity: 0,
            quantity_out: Some(0),
            ..report.clone()
        })
        .await?;
    }
    Ok(if w.record_without_lines(&report, "own_key").await? { "own_key" } else { "replay" })
}

pub type BoxFut<T> = Pin<Box<dyn Future<Output = T> + Send>>;
pub type ServiceOf = Arc<dyn Fn() -> BoxFut<R<Arc<Wallet>>> + Send + Sync>;
pub type AfterPass = Arc<dyn Fn(Vec<String>, PriceBook) -> BoxFut<()> + Send + Sync>;
pub type OnError = Arc<dyn Fn(String) + Send + Sync>;

#[derive(Default)]
struct Follow {
    failures: HashMap<String, (usize, Instant)>,
    last_sweep: Option<Instant>,
    last_expiry: Option<Instant>,
}

pub struct UsageFollower {
    database: Database,
    service: ServiceOf,
    after_pass: Option<AfterPass>,
    on_error: OnError,
    stopped: AtomicBool,
    running: tokio::sync::Mutex<()>,
    state: Mutex<Follow>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl UsageFollower {
    pub fn new(database: Database, service: ServiceOf, after_pass: Option<AfterPass>, on_error: OnError) -> Arc<Self> {
        Arc::new(Self { database, service, after_pass, on_error, stopped: AtomicBool::new(false), running: tokio::sync::Mutex::new(()), state: Mutex::new(Follow::default()) })
    }

    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
    }

    fn stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    pub async fn run_once(&self) -> R<usize> {
        let _turn = self.running.lock().await;
        self.pass().await
    }

    async fn pass(&self) -> R<usize> {
        let w = (self.service)().await?;
        w.reload_prices().await?;
        let now = Instant::now();
        let (due, back) = {
            let mut st = lock(&self.state);
            let due: Vec<String> = st.failures.iter().filter(|(_, (_, next))| *next > now).map(|(id, _)| id.clone()).collect();
            let sweep = st.last_sweep.is_none_or(|at| now.duration_since(at) >= SWEEP_MS);
            if sweep {
                st.last_sweep = Some(now);
            }
            (due, if sweep { RETENTION_MS } else { WINDOW_MS })
        };
        let events = {
            let db = Database::borrow(&self.database.migrator).await?;
            db.query(
                "select e.event_id, e.account_id, e.sub_account_id, e.data, e.created_at from outbox_events e
        where e.created_at >= now() - make_interval(secs => $4::double precision / 1000) and e.kind = 'business' and e.event_type in ($1, $5) and not (e.event_id = any($3::uuid[]))
          and not exists (select 1 from outbox_receipts r where r.consumer = $2 and r.event_id = e.event_id)
        order by e.created_at, e.seq limit 100",
                &[Param::from(USAGE_RECORDED), Param::from(USAGE_CONSUMER), Param::array(&due), Param::from(back), Param::from(TOKEN_USAGE_RECORDED)],
            )
            .await?
        };
        let mut applied = 0;
        let mut debited: IndexSet<String> = IndexSet::new();
        for e in &events {
            if self.stopped() {
                break;
            }
            let row = UsageEventRow {
                event_id: text(e, "event_id"),
                account_id: text(e, "account_id"),
                sub_account_id: e.str("sub_account_id"),
                data: e.value("data"),
                raised_at: e.ms("created_at"),
            };
            let caught: Arc<Mutex<Option<Fail>>> = Arc::new(Mutex::new(None));
            let event = EventRef { event_id: row.event_id.clone(), account_id: row.account_id.clone(), sub_account_id: row.sub_account_id.clone() };
            let bound = w.clone();
            let held = caught.clone();
            let applying = row.clone();
            let done = apply_once(&self.database.migrator, USAGE_CONSUMER, &event, move |tx| async move {
                match apply_usage(&bound.on(tx), &applying).await {
                    Ok(_) => Ok(()),
                    Err(fail) => {
                        let error = madops_base::error::Error::other(fail.message());
                        *lock(&held) = Some(fail);
                        Err(error)
                    }
                }
            })
            .await;
            match done {
                Ok(outcome) => {
                    if outcome == Applied::Applied {
                        applied += 1;
                        debited.insert(row.account_id.clone());
                    }
                    lock(&self.state).failures.remove(&row.event_id);
                }
                Err(error) => {
                    let first = {
                        let mut st = lock(&self.state);
                        let f = st.failures.entry(row.event_id.clone()).or_insert((0, Instant::now()));
                        f.0 += 1;
                        f.1 = Instant::now() + Duration::from_millis(RETRY_MS[f.0.min(RETRY_MS.len()) - 1]);
                        f.0 == 1
                    };
                    let fail = lock(&caught).take();
                    let why = match &fail {
                        Some(Fail::Refusal(refusal)) => format!("{}: {}", refusal.code, refusal.message),
                        Some(other) => other.message(),
                        None => match &error {
                            madops_base::error::Error::Db(db) => db.message().to_owned(),
                            other => other.to_string(),
                        },
                    };
                    if first {
                        let _ = alert(&Pool::system(self.database.clone()), "usage_not_applied", &row, &[("why", why.clone())], w.now()).await;
                    }
                    if !self.stopped() {
                        (self.on_error)(why);
                    }
                }
            }
        }
        let expire = {
            let mut st = lock(&self.state);
            let now = Instant::now();
            let due = st.last_expiry.is_none_or(|at| now.duration_since(at) >= EXPIRY_MS) && !self.stopped();
            if due {
                st.last_expiry = Some(now);
            }
            due
        };
        if expire {
            w.expire_due(1000).await?;
        }
        if let Some(after) = &self.after_pass
            && !self.stopped()
        {
            after(debited.into_iter().collect(), w.prices.now()).await;
        }
        Ok(applied)
    }
}
