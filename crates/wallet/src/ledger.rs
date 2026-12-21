// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::Mutex;

use indexmap::IndexMap;
use madops_base::db::{Param, Row};
use madops_base::ids::new_id;
use madops_base::indexmap;

use crate::db::{Fail, Pool, R, Tx, m, nulls, pm};
use crate::money::M;

pub const USD: &str = "USD";
pub const PROMO: &str = "PROMO";

pub fn agency_ledger(account_id: &str, currency: &str) -> String {
    format!("{account_id}-{currency}")
}

pub mod code {
    use super::USD;

    pub fn wallet(a: &str) -> String {
        format!("{a}:wallet")
    }
    pub fn slice(a: &str, s: &str) -> String {
        format!("{a}/{s}:slice")
    }
    pub fn held(a: &str, s: &str) -> String {
        format!("{a}/{s}:held")
    }
    pub fn cw(a: &str, s: &str) -> String {
        format!("{a}/{s}:cw")
    }
    pub fn cw_held(a: &str, s: &str) -> String {
        format!("{a}/{s}:cw-held")
    }
    pub fn usage(item: &str) -> String {
        format!("ours:usage:{item}")
    }
    pub fn cost(provider: &str) -> String {
        format!("ours:cost:{provider}")
    }
    pub fn owed(provider: &str) -> String {
        format!("owed:{provider}")
    }
    pub const PROMO_EXPENSE: &str = "ours:promo-expense";
    pub const REFUNDS_DUE: &str = "ours:refunds-due";
    pub const DISPUTE_FEES: &str = "ours:dispute-fees";
    pub const UNATTRIBUTED: &str = "ours:unattributed";
    pub const STRIPE_OURS: &str = "stripe:ours";
    pub fn agency_payments(a: &str) -> String {
        format!("stripe:{a}")
    }
    pub fn refunded_outside(a: &str) -> String {
        format!("{a}:refunded-outside")
    }
    pub fn rebill(a: &str, item: &str) -> String {
        format!("{a}:rebill:{item}")
    }
    pub const PROMO_ISSUED: &str = "promo:issued";
    pub fn promo(a: &str) -> String {
        format!("{a}:promo")
    }
    pub const PROMO_USED: &str = "promo:used";
    pub fn fixture(ledger: &str) -> String {
        if ledger == USD { "fixture:opening".to_owned() } else { format!("fixture:opening:{ledger}") }
    }
}

#[derive(Clone, Debug)]
pub struct AccountSpec {
    pub code: String,
    pub ledger: String,
    pub kind: String,
    pub account_id: Option<String>,
    pub sub_account_id: Option<String>,
    pub liability_holder: String,
}

impl AccountSpec {
    pub fn new(code: impl Into<String>, ledger: impl Into<String>, kind: &str, liability_holder: impl Into<String>) -> Self {
        Self { code: code.into(), ledger: ledger.into(), kind: kind.to_owned(), account_id: None, sub_account_id: None, liability_holder: liability_holder.into() }
    }

    pub fn of(mut self, account_id: Option<&str>, sub_account_id: Option<&str>) -> Self {
        self.account_id = account_id.map(str::to_owned);
        self.sub_account_id = sub_account_id.map(str::to_owned);
        self
    }
}

#[derive(Clone, Debug)]
pub struct LedgerAccount {
    pub id: String,
    pub ledger: String,
}

#[derive(Clone, Copy)]
pub enum Q<'a> {
    Pool(&'a Pool),
    Tx(&'a Tx),
}

impl Q<'_> {
    pub async fn rows(&self, sql: &str, params: &[Param]) -> R<Vec<Row>> {
        match self {
            Self::Pool(pool) => pool.query(sql, params).await,
            Self::Tx(tx) => tx.q(sql, params).await,
        }
    }

    fn pool(&self) -> &Pool {
        match self {
            Self::Pool(pool) => pool,
            Self::Tx(tx) => &tx.pool,
        }
    }

    fn is_tx(&self) -> bool {
        matches!(self, Self::Tx(_))
    }
}

#[derive(Default)]
pub struct Accounts {
    committed: Mutex<HashMap<usize, HashMap<String, LedgerAccount>>>,
}

impl Accounts {
    fn cached(&self, q: Q<'_>, code: &str) -> Option<LedgerAccount> {
        let pool = q.pool();
        if pool.savepoints() {
            return None;
        }
        self.committed.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&pool.key()).and_then(|m| m.get(code).cloned())
    }

    fn caches(&self, q: Q<'_>) -> bool {
        !q.pool().savepoints()
    }

    fn keep(&self, q: Q<'_>, code: &str, row: &LedgerAccount) {
        if q.is_tx() || !self.caches(q) {
            return;
        }
        self.committed.lock().unwrap_or_else(std::sync::PoisonError::into_inner).entry(q.pool().key()).or_default().insert(code.to_owned(), row.clone());
    }

    pub async fn ensure(&self, q: Q<'_>, a: AccountSpec) -> R<String> {
        if let Some(hit) = self.cached(q, &a.code) {
            return Ok(hit.id);
        }
        let code = a.code.clone();
        let found = self.ensure_many(q, &[a], &[]).await?;
        match found.get(&code) {
            Some(row) => Ok(row.id.clone()),
            None => Err(Fail::other(format!("no ledger account {code}"))),
        }
    }

    pub async fn ensure_many(&self, q: Q<'_>, specs: &[AccountSpec], required: &[String]) -> R<IndexMap<String, LedgerAccount>> {
        let caches = self.caches(q);
        let mut selected: IndexMap<String, LedgerAccount> = IndexMap::new();
        let mut missing: IndexMap<String, AccountSpec> = IndexMap::new();
        for a in specs {
            let hit = caches && self.cached(q, &a.code).is_some();
            if !hit && !missing.contains_key(&a.code) {
                missing.insert(a.code.clone(), a.clone());
            }
        }
        let mut codes: Vec<String> = Vec::new();
        let mut all: indexmap::IndexSet<String> = indexmap::IndexSet::new();
        for a in specs {
            all.insert(a.code.clone());
        }
        for c in required {
            all.insert(c.clone());
        }
        for c in all {
            match self.cached(q, &c) {
                Some(hit) => {
                    selected.insert(c, hit);
                }
                None => codes.push(c),
            }
        }
        if codes.is_empty() {
            return Ok(selected);
        }
        if !missing.is_empty() {
            let accounts: Vec<&AccountSpec> = missing.values().collect();
            let ids: Vec<String> = accounts.iter().map(|_| new_id()).collect();
            q.rows(
                "insert into wallet.ledger_account (id, code, ledger, type, account_id, sub_account_id, liability_holder)
       select * from unnest($1::uuid[], $2::text[], $3::text[], $4::text[], $5::uuid[], $6::uuid[], $7::text[])
       order by 2 on conflict (code) do nothing",
                &[
                    Param::array(&ids),
                    Param::array(&accounts.iter().map(|a| a.code.clone()).collect::<Vec<_>>()),
                    Param::array(&accounts.iter().map(|a| a.ledger.clone()).collect::<Vec<_>>()),
                    Param::array(&accounts.iter().map(|a| a.kind.clone()).collect::<Vec<_>>()),
                    nulls(&accounts.iter().map(|a| a.account_id.clone()).collect::<Vec<_>>()),
                    nulls(&accounts.iter().map(|a| a.sub_account_id.clone()).collect::<Vec<_>>()),
                    Param::array(&accounts.iter().map(|a| a.liability_holder.clone()).collect::<Vec<_>>()),
                ],
            )
            .await?;
        }
        let found = q.rows("select id, code, ledger from wallet.ledger_account where code = any($1::text[])", &[Param::array(&codes)]).await?;
        if found.len() != codes.len() {
            return Err(Fail::other("Could not load all ledger accounts"));
        }
        for row in found {
            let account = LedgerAccount { id: row.string("id"), ledger: row.string("ledger") };
            let code = row.string("code");
            self.keep(q, &code, &account);
            selected.insert(code, account);
        }
        Ok(selected)
    }

    pub async fn id(&self, q: Q<'_>, c: &str) -> R<String> {
        Ok(self.get(q, c).await?.id)
    }

    pub async fn get(&self, q: Q<'_>, c: &str) -> R<LedgerAccount> {
        if let Some(hit) = self.cached(q, c) {
            return Ok(hit);
        }
        let rows = q.rows("select id, ledger from wallet.ledger_account where code = $1", &[Param::from(c)]).await?;
        let Some(first) = rows.into_iter().next() else { return Err(Fail::other(format!("no ledger account {c}"))) };
        let account = LedgerAccount { id: first.string("id"), ledger: first.string("ledger") };
        self.keep(q, c, &account);
        Ok(account)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Posting {
    pub op_key: String,
    pub ledger: String,
    pub kind: String,
    pub item: Option<String>,
    pub account_id: Option<String>,
    pub sub_account_id: Option<String>,
    pub debit: String,
    pub credit: String,
    pub amount: M,
    pub hour: Option<String>,
    pub payment_account: Option<String>,
    pub payment_ref: Option<String>,
    pub liability_holder: Option<String>,
    pub principal_kind: Option<String>,
    pub principal_id: Option<String>,
    pub reason: Option<String>,
}

pub async fn post(tx: &Tx, accounts: &Accounts, p: &Posting, now: &str) -> R<bool> {
    if p.amount <= 0 {
        return Err(Fail::other(format!("a posting must be positive: {} {}", p.op_key, p.amount)));
    }
    let d = accounts.get(Q::Tx(tx), &p.debit).await?;
    let c = accounts.get(Q::Tx(tx), &p.credit).await?;
    if d.ledger != p.ledger || c.ledger != p.ledger {
        return Err(Fail::other(format!("posting {} crosses ledgers: {} ({}) -> {} ({}) in {}", p.op_key, p.debit, d.ledger, p.credit, c.ledger, p.ledger)));
    }
    let rows = tx
        .q(
            "insert into wallet.transfer (id, op_key, ledger, kind, item, account_id, sub_account_id, debit_account_id, credit_account_id, amount,
       hour, payment_account, payment_ref, liability_holder, principal_kind, principal_id, reason, created_at)
     values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18)
     on conflict (op_key) do nothing returning id",
            &[
                Param::from(new_id()),
                Param::from(p.op_key.as_str()),
                Param::from(p.ledger.as_str()),
                Param::from(p.kind.as_str()),
                Param::from(p.item.clone()),
                Param::from(p.account_id.clone()),
                Param::from(p.sub_account_id.clone()),
                Param::from(d.id.as_str()),
                Param::from(c.id.as_str()),
                pm(p.amount),
                Param::from(p.hour.clone()),
                Param::from(p.payment_account.clone()),
                Param::from(p.payment_ref.clone()),
                Param::from(p.liability_holder.clone()),
                Param::from(p.principal_kind.clone()),
                Param::from(p.principal_id.clone()),
                Param::from(p.reason.clone()),
                Param::from(now),
            ],
        )
        .await?;
    Ok(!rows.is_empty())
}

pub struct Balance {
    pub ledger: String,
    pub kind: String,
    pub balance: M,
}

pub async fn posted_balances(q: Q<'_>) -> R<IndexMap<String, Balance>> {
    let rows = q
        .rows(
            "select a.code, a.ledger, a.type,
            (coalesce((select sum(t.amount) from wallet.transfer t where t.credit_account_id = a.id), 0)
           - coalesce((select sum(t.amount) from wallet.transfer t where t.debit_account_id = a.id), 0))::text as balance
       from wallet.ledger_account a",
            &[],
        )
        .await?;
    Ok(rows.iter().map(|r| (r.string("code"), Balance { ledger: r.string("ledger"), kind: r.string("type"), balance: m(r, "balance") })).collect())
}
