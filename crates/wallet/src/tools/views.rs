// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::json::iso_ms;
use serde_json::{Value, json};

use super::common::{USD, decimals_of, derived_id, failed, iso_of, m_of, migrator, money, money_text, next_midnight, say, service, text_of, utc_day, utc_month};
use crate::db::{Pool, at};
use crate::deps::Deps;
use crate::money::M;

pub struct SubWallet {
    pub sub_account_id: String,
    pub available: M,
    pub reserved: M,
    pub currency: String,
}

pub fn ledger_currency(ledger: &str, account_id: &str) -> String {
    ledger.get(account_id.len() + 1..).unwrap_or_default().to_owned()
}

pub async fn sub_wallet(migrator: &Pool, account_id: &str, sub_account_id: &str) -> Result<Option<SubWallet>, Error> {
    let r = migrator
        .query(
            "select available::text, reserved::text, ledger from wallet.balance_row where kind = 'sub_wallet' and account_id = $1 and sub_account_id = $2",
            &[Param::from(account_id), Param::from(sub_account_id)],
        )
        .await
        .map_err(failed)?;
    let Some(row) = r.first() else { return Ok(None) };
    Ok(Some(SubWallet {
        sub_account_id: sub_account_id.to_owned(),
        available: m_of(row, "available"),
        reserved: m_of(row, "reserved"),
        currency: ledger_currency(&text_of(row, "ledger"), account_id),
    }))
}

pub fn sub_wallet_out(w: &SubWallet) -> serde_json::Map<String, Value> {
    let mut out = serde_json::Map::new();
    out.insert("subAccountId".into(), json!(w.sub_account_id));
    out.insert("available".into(), money(w.available, &w.currency));
    out.insert("reserved".into(), money(w.reserved, &w.currency));
    out.insert("paused".into(), json!(w.available < 0));
    out
}

pub async fn sub_auto_recharge(deps: &Deps, db: &Db, account_id: &str, sub_account_id: &str) -> Result<Value, Error> {
    let Some(auto) = load_auto_recharge(db, account_id, Some(sub_account_id), false).await? else { return Ok(Value::Null) };
    auto_recharge_now(deps, &migrator(deps)?, account_id, Some(sub_account_id), &auto).await
}

const UNANSWERED_MS: i64 = 3_600_000;

async fn auto_recharge_now(deps: &Deps, pool: &Pool, account_id: &str, sub_account_id: Option<&str>, auto: &AutoRechargeRow) -> Result<Value, Error> {
    let now = deps.now();
    let used = auto_used_this_month(pool, account_id, sub_account_id, now).await?;
    let mut out = auto_recharge_out(auto, used, stop_ended(deps, pool, account_id, sub_account_id, auto, now).await?);
    let unanswered = pool
        .query(
            "select amount::text, currency from wallet.topup
      where account_id = $1 and sub_account_id is not distinct from $2 and op_key like 'auto:%' and state = 'charging' and payment_ref is null and coalesce(claimed_at, created_at) < $3 limit 1",
            &[Param::from(account_id), Param::from(sub_account_id.map(str::to_owned)), at(now - UNANSWERED_MS)],
        )
        .await
        .map_err(failed)?;
    if let Some(top_up) = unanswered.first() {
        out["stoppedReason"] = json!(format!(
            "The payment provider has not said yet whether the last automatic top-up of {} went through, so no other one starts. Top up by hand if the balance runs low.",
            say(m_of(top_up, "amount"), &text_of(top_up, "currency"))
        ));
    }
    Ok(out)
}

pub const WAITING_BY_HAND: &str = "state = 'charging' and payment_ref is null and op_key not like 'auto:%'";

pub async fn top_ups_waiting(migrator: &Pool, account_id: &str, sub_account_id: Option<&str>) -> Result<Vec<Value>, Error> {
    let r = migrator
        .query(
            &format!(
                "select id, amount::text, currency, coalesce(claimed_at, created_at) as since, entry_tenant ->> 'operationId' as operation_id from wallet.topup
      where account_id = $1 and sub_account_id is not distinct from $2 and kind = $3 and {WAITING_BY_HAND}
      order by created_at"
            ),
            &[Param::from(account_id), Param::from(sub_account_id.map(str::to_owned)), Param::from(if sub_account_id.is_none() { "topup" } else { "client-topup" })],
        )
        .await
        .map_err(failed)?;
    Ok(r.iter()
        .map(|w| {
            json!({
                "id": text_of(w, "id"),
                "amount": money_text(&text_of(w, "amount"), &text_of(w, "currency")),
                "since": iso_of(w, "since"),
                "operationId": w.str("operation_id"),
            })
        })
        .collect())
}

pub async fn own_top_up_limit(deps: &Deps, migrator: &Pool, account_id: &str, now: i64) -> Result<Option<M>, Error> {
    let new = migrator.first("select 1 from public.accounts where id = $1 and created_at > $2::timestamptz - interval '30 days'", &[Param::from(account_id), at(now)]).await.map_err(failed)?;
    Ok(new.map(|_| deps.limits().top_up_daily))
}

pub async fn used_today(migrator: &Pool, account_id: &str, at: i64) -> Result<M, Error> {
    let r = migrator
        .query(
            "select coalesce(sum(amount), 0)::text as t from wallet.topup
      where account_id = $1 and kind = 'topup' and state in ('charging', 'posted') and day = $2::date",
            &[Param::from(account_id), Param::from(utc_day(at))],
        )
        .await
        .map_err(failed)?;
    Ok(r.first().map_or(0, |row| m_of(row, "t")))
}

#[derive(Clone, Debug)]
pub struct AutoRechargeRow {
    pub id: String,
    pub sub_account_id: Option<String>,
    pub is_on: bool,
    pub threshold: String,
    pub amount: String,
    pub monthly_limit: String,
    pub currency: String,
    pub stopped_reason: Option<String>,
    pub stopped_for: Option<String>,
    pub stopped_at: Option<i64>,
    pub stopped_card_version: Option<String>,
    pub version: String,
}

pub fn auto_recharge_id(account_id: &str, sub_account_id: Option<&str>) -> String {
    derived_id(&["wallet-auto-recharge", account_id, sub_account_id.unwrap_or("account")])
}

pub fn auto_recharge_row(r: &Row) -> AutoRechargeRow {
    AutoRechargeRow {
        id: text_of(r, "id"),
        sub_account_id: r.str("sub_account_id"),
        is_on: r.bool("is_on") == Some(true),
        threshold: text_of(r, "threshold"),
        amount: text_of(r, "amount"),
        monthly_limit: text_of(r, "monthly_limit"),
        currency: text_of(r, "currency"),
        stopped_reason: r.str("stopped_reason"),
        stopped_for: r.str("stopped_for"),
        stopped_at: r.ms("stopped_at"),
        stopped_card_version: r.str("stopped_card_version"),
        version: text_of(r, "version"),
    }
}

pub async fn load_auto_recharge(db: &Db, account_id: &str, sub_account_id: Option<&str>, lock: bool) -> Result<Option<AutoRechargeRow>, Error> {
    let id = auto_recharge_id(account_id, sub_account_id);
    if lock {
        db.query("select wallet.auto_recharge_lock($1)", &[Param::from(id.as_str())]).await?;
    }
    let r = db
        .query(
            "select id, sub_account_id, is_on, threshold::text, amount::text, monthly_limit::text, currency, stopped_reason, stopped_for, stopped_at,
            stopped_card_version::text, version::text
       from wallet.auto_recharge where account_id = $1 and id = $2",
            &[Param::from(account_id), Param::from(id.as_str())],
        )
        .await?;
    Ok(r.first().map(auto_recharge_row))
}

pub async fn auto_used_this_month(migrator: &Pool, account_id: &str, sub_account_id: Option<&str>, at: i64) -> Result<M, Error> {
    let r = migrator
        .query(
            "select coalesce(sum(amount), 0)::text as t from wallet.topup
      where account_id = $1 and sub_account_id is not distinct from $2 and op_key like 'auto:%' and state = 'posted'
        and to_char(day, 'YYYY-MM') = $3",
            &[Param::from(account_id), Param::from(sub_account_id.map(str::to_owned)), Param::from(utc_month(at))],
        )
        .await
        .map_err(failed)?;
    Ok(r.first().map_or(0, |row| m_of(row, "t")))
}

pub struct Stopped<'a> {
    pub stopped_for: Option<&'a str>,
    pub stopped_at: Option<i64>,
    pub stopped_card_version: Option<&'a str>,
}

impl<'a> From<&'a AutoRechargeRow> for Stopped<'a> {
    fn from(r: &'a AutoRechargeRow) -> Self {
        Self { stopped_for: r.stopped_for.as_deref(), stopped_at: r.stopped_at, stopped_card_version: r.stopped_card_version.as_deref() }
    }
}

pub async fn stop_ended<'a>(deps: &Deps, migrator: &Pool, account_id: &str, sub_account_id: Option<&str>, s: impl Into<Stopped<'a>>, at: i64) -> Result<bool, Error> {
    let s = s.into();
    let (Some(stopped_for), Some(since)) = (s.stopped_for, s.stopped_at) else { return Ok(false) };
    if stopped_for == "limit" {
        return Ok(utc_month(since) != utc_month(at));
    }
    if stopped_for == "daily_limit" {
        return Ok(utc_day(since) != utc_day(at) || (sub_account_id.is_none() && own_top_up_limit(deps, migrator, account_id, at).await?.is_none()));
    }
    if let Some(sub) = sub_account_id {
        let stopped: M = s.stopped_card_version.unwrap_or("0").parse().unwrap_or(0);
        return Ok(billing_card_version(migrator, account_id, sub).await? > stopped);
    }
    let card = match deps.platform_payments().card(account_id).await {
        None => None,
        Some(Ok(card)) => Some(card),
        Some(Err(error)) => return Err(Error::other(error.to_string())),
    };
    let Some(card) = card.filter(|c| c.on_file) else { return Ok(false) };
    Ok(stopped_for == "no_card" || card.changed_at.is_some_and(|changed| changed > since as f64))
}

pub async fn billing_card_version(migrator: &Pool, account_id: &str, sub_account_id: &str) -> Result<M, Error> {
    let r = migrator
        .query("select version::text as v from wallet.billing_card where sub_account_id = $1 and account_id = $2", &[Param::from(sub_account_id), Param::from(account_id)])
        .await
        .map_err(failed)?;
    Ok(r.first().map_or(0, |row| m_of(row, "v")))
}

pub fn auto_recharge_out(row: &AutoRechargeRow, used: M, ended: bool) -> Value {
    let c = row.currency.as_str();
    json!({
        "subAccountId": row.sub_account_id,
        "on": row.is_on,
        "threshold": money_text(&row.threshold, c),
        "amount": money_text(&row.amount, c),
        "monthlyLimit": money_text(&row.monthly_limit, c),
        "usedThisMonth": super::common::money(used, c),
        "stoppedReason": if ended { None } else { row.stopped_reason.clone() },
    })
}

pub async fn account_wallet(deps: &Deps, db: &Db, account_id: &str, reach_ids: &[String]) -> Result<Value, Error> {
    let w = service(deps)?;
    let pool = migrator(deps)?;
    let b = w.balance_owing(account_id).await.map_err(failed)?;
    let ids = Param::array(reach_ids);
    let slices = pool
        .query(
            "select b.sub_account_id, coalesce(s.name, 'A Sub-account') as name, b.available::text, b.reserved::text,
            coalesce((select sum(d.slice_amount) from wallet.deferred_charge d
                       where d.account_id = b.account_id and d.sub_account_id = b.sub_account_id and d.applied_at is null), 0)::text as owed
       from wallet.balance_row b
       left join sub_accounts s on s.account_id = b.account_id and s.id = b.sub_account_id
      where b.account_id = $1 and b.kind = 'slice' and b.sub_account_id = any($2::uuid[]) order by b.sub_account_id",
            &[Param::from(account_id), ids.clone()],
        )
        .await
        .map_err(failed)?;
    let purged = pool
        .query(
            "select b.sub_account_id, b.available::text, b.reserved::text, b.ledger, coalesce(b.purged_name, 'A purged Sub-account') as name
       from wallet.balance_row b
      where b.account_id = $1 and b.kind = 'sub_wallet' and (b.available <> 0 or b.reserved <> 0)
        and not exists (select 1 from sub_accounts s where s.account_id = b.account_id and s.id = b.sub_account_id and s.purged_at is null)
        and not exists (select 1 from sub_accounts l where l.account_id = $1 and l.deleted_at is null and l.id <> all($2::uuid[]))
      order by name, b.sub_account_id",
            &[Param::from(account_id), ids],
        )
        .await
        .map_err(failed)?;
    let purged_ids: Vec<String> = purged.iter().map(|p| text_of(p, "sub_account_id")).collect();
    let top_ups = pool
        .query(
            "select sub_account_id, payment_ref, posted_at, amount::text, currency from wallet.topup
      where account_id = $1 and kind = 'client-topup' and state = 'posted' and payment_ref is not null and posted_at is not null and sub_account_id = any($2::uuid[])
      order by posted_at desc, id",
            &[Param::from(account_id), Param::array(&purged_ids)],
        )
        .await
        .map_err(failed)?;
    let (unspent, written_off) = w.promotional(account_id).await.map_err(failed)?;
    let at = deps.now();
    let auto = load_auto_recharge(db, account_id, None, false).await?;
    let usd = |x: M| money(x, USD);
    let auto_out = match &auto {
        None => Value::Null,
        Some(a) => auto_recharge_now(deps, &pool, account_id, None, a).await?,
    };
    Ok(json!({
        "balance": usd(b.total),
        "row": usd(b.account_row),
        "reserved": usd(b.reserved),
        "owed": usd(b.owed),
        "slices": slices.iter().map(|s| json!({
            "subAccountId": text_of(s, "sub_account_id"),
            "name": text_of(s, "name"),
            "available": usd(m_of(s, "available")),
            "reserved": usd(m_of(s, "reserved")),
            "owed": usd(m_of(s, "owed")),
        })).collect::<Vec<_>>(),
        "purged": purged.iter().map(|p| {
            let currency = ledger_currency(&text_of(p, "ledger"), account_id);
            let sub = text_of(p, "sub_account_id");
            json!({
                "subAccountId": sub,
                "name": text_of(p, "name"),
                "available": money(m_of(p, "available"), &currency),
                "reserved": money(m_of(p, "reserved"), &currency),
                "topUps": top_ups.iter().filter(|t| text_of(t, "sub_account_id") == sub).map(|t| json!({
                    "paymentId": text_of(t, "payment_ref"),
                    "postedAt": iso_of(t, "posted_at"),
                    "amount": money_text(&text_of(t, "amount"), &text_of(t, "currency")),
                })).collect::<Vec<_>>(),
            })
        }).collect::<Vec<_>>(),
        "paused": b.paused,
        "promotional": { "unspent": usd(if unspent < 0 { 0 } else { unspent }), "writtenOff": written_off },
        "topUpLimit": { "daily": own_top_up_limit(deps, &pool, account_id, at).await?.map_or(Value::Null, usd), "usedToday": usd(used_today(&pool, account_id, at).await?), "resetsAt": iso_ms(next_midnight(at)) },
        "topUpsWaiting": top_ups_waiting(&pool, account_id, None).await?,
        "autoRecharge": auto_out,
    }))
}

pub async fn rebilling_currency(migrator: &Pool, account_id: &str) -> Result<Option<String>, Error> {
    let chosen = migrator.query("select public.rebilling_currency_of($1) as c", &[Param::from(account_id)]).await.map_err(failed)?;
    if let Some(c) = chosen.first().and_then(|r| r.str("c")).filter(|c| !c.is_empty()) {
        return Ok(Some(c));
    }
    let r = migrator.query("select ledger from wallet.ledger_account where code = $1", &[Param::from(format!("stripe:{account_id}"))]).await.map_err(failed)?;
    Ok(r.first().and_then(|row| row.str("ledger")).filter(|l| !l.is_empty()).map(|l| ledger_currency(&l, account_id)))
}

pub fn in_units(amount: M, currency: &str) -> Value {
    let d = decimals_of(currency);
    let step = 10f64.powi(6 - d as i32);
    let scaled = js_round(amount as f64 / step) / 10f64.powi(d as i32);
    json!({ "amount": number_value(scaled), "currency": currency })
}

pub fn js_round(x: f64) -> f64 {
    (x + 0.5).floor()
}

pub fn number_value(x: f64) -> Value {
    if x.fract() == 0.0 && x.abs() < 9_007_199_254_740_992.0 { json!(x as i64) } else { json!(x) }
}

pub async fn summary_lines(migrator: &Pool, account_id: &str, ids: &[String], since: i64, with_slices: bool) -> Result<Vec<Value>, Error> {
    let rows = migrator
        .query(
            "select s.id, s.name, sl.available::text as slice, w.available::text as wallet, w.ledger
       from sub_accounts s
       left join wallet.balance_row sl on sl.account_id = s.account_id and sl.sub_account_id = s.id and sl.kind = 'slice'
       left join wallet.balance_row w on w.account_id = s.account_id and w.sub_account_id = s.id and w.kind = 'sub_wallet'
      where s.account_id = $1 and s.id = any($2::uuid[]) and s.deleted_at is null
      order by s.name, s.id",
            &[Param::from(account_id), Param::array(ids)],
        )
        .await
        .map_err(failed)?;
    let row_ids: Vec<String> = rows.iter().map(|r| text_of(r, "id")).collect();
    let spent = migrator
        .query(
            "select l.sub_account_id, l.ledger, sum(case when l.kind = 'credit' then -l.amount else l.amount end)::text as t from wallet.line l
      where l.account_id = $1 and l.sub_account_id = any($2::uuid[]) and l.kind in ('settle', 'charge', 'credit') and l.applied_at >= $3
      group by 1, 2",
            &[Param::from(account_id), Param::array(&row_ids), crate::db::at(since)],
        )
        .await
        .map_err(failed)?;
    let spent_on = |id: &str, ledger: &str| -> M { spent.iter().find(|x| text_of(x, "sub_account_id") == id && text_of(x, "ledger") == ledger).map_or(0, |x| m_of(x, "t")) };
    Ok(rows
        .iter()
        .map(|row| {
            let id = text_of(row, "id");
            let name = text_of(row, "name");
            if let (Some(wallet), Some(ledger)) = (row.str("wallet"), row.str("ledger")) {
                let currency = ledger_currency(&ledger, account_id);
                return json!({
                    "id": id, "name": name, "paidBy": "sub-account",
                    "wallet": in_units(wallet.parse().unwrap_or(0), &currency),
                    "spentThisMonth": in_units(spent_on(&id, &ledger), &currency),
                });
            }
            if !with_slices {
                return json!({ "id": id, "name": name, "paidBy": "account" });
            }
            json!({
                "id": id, "name": name, "paidBy": "account",
                "slice": in_units(row.str("slice").and_then(|s| s.parse().ok()).unwrap_or(0), USD),
                "spentThisMonth": in_units(spent_on(&id, USD), USD),
            })
        })
        .collect())
}

pub async fn account_spent_since(migrator: &Pool, account_id: &str, ids: &[String], since: i64) -> Result<M, Error> {
    let r = migrator
        .query(
            "select wallet.spent_since($1,$2,$3)::text as t",
            &[Param::from(account_id), Param::array(ids), crate::db::at(since)],
        )
        .await
        .map_err(failed)?;
    Ok(r.first().map_or(0, |row| m_of(row, "t")))
}
