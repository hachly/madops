// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use madops_base::db::{Database, Param};
use madops_base::ids::new_id;
use madops_base::indexmap::IndexMap;
use madops_base::json::{iso_ms, stringify};
use madops_base::seams::declared::wallet::{BilledRecord, FeeBilling, SupplierRates};
use serde_json::{Map, Value, json};

use crate::db::{Fail, R, at, text};
use crate::deps::Deps;
use crate::money::M;
use crate::recon::{CostRecord, FeeDifference};
use crate::supplier::SupplierPricing;
use crate::wallet::Wallet;
use crate::db::lock;

const LOSS_LOOK_BACK_DAYS: i64 = 14;
const LOSS_REVISIT_DAYS: i64 = 3;
const HOUR_MS: i64 = 3_600_000;
const DAY_MS: i64 = 24 * HOUR_MS;
const LOOK_BACK_DAYS: i64 = 35;
const UNPRICED_DAYS: i64 = 3;
const PARTIAL_AGAIN_MS: i64 = 30 * 60_000;

#[derive(Default)]
pub struct JobsState {
    last: Mutex<(Option<i64>, Option<String>)>,
    running: tokio::sync::Mutex<()>,
}

fn day(at_ms: i64) -> String {
    iso_ms(at_ms)[..10].to_owned()
}

fn day_ms(d: &str) -> i64 {
    madops_base::json::parse_instant_ms(&format!("{d}T00:00:00Z")).unwrap_or(0)
}

fn shift(x: &str, days: i64) -> String {
    day(day_ms(x) + days * DAY_MS)
}

fn why(error: &impl std::fmt::Display) -> String {
    error.to_string()
}

fn unpriced_yet(billed: &[BilledRecord], provider: &str, d: &str, today: &str) -> Option<String> {
    let waiting = billed.iter().find(|r| r.unpriced && day_ms(today) - day_ms(d) < UNPRICED_DAYS * DAY_MS)?;
    Some(format!("{provider} has not priced {} of {d} yet", waiting.reference))
}

fn records_of(billed: Vec<BilledRecord>) -> Vec<CostRecord> {
    billed.into_iter().map(|r| CostRecord { r#ref: r.reference, cost: M::from(r.cost), parent: r.parent.flatten(), app_leg: r.app_leg, unpriced: r.unpriced }).collect()
}

async fn query(database: &Database, sql: &str, params: &[Param]) -> R<Vec<madops_base::db::Row>> {
    let db = Database::borrow(&database.migrator).await?;
    Ok(db.query(sql, params).await?)
}

async fn alert(database: &Database, w: &Wallet, kind: &str, detail: &[(&str, String)]) -> R<()> {
    let mut body = Map::new();
    for (k, v) in detail {
        body.insert((*k).to_owned(), json!(v));
    }
    query(
        database,
        "insert into wallet.internal_alert (id, kind, account_id, sub_account_id, detail, created_at) values ($1, $2, null, null, $3, $4)",
        &[Param::from(new_id()), Param::from(kind), Param::from(stringify(&Value::Object(body))), at(w.now())],
    )
    .await?;
    Ok(())
}

async fn reconcile_due(deps: &Deps, database: &Database, w: &Wallet, today: &str) -> R<()> {
    let Some(billing) = deps.provider_billing() else { return Ok(()) };
    let due = query(
        database,
        "select distinct u.provider, to_char((u.happened_at at time zone 'UTC')::date, 'YYYY-MM-DD') as day
         from wallet.usage_event u
        where u.provider_ref is not null and u.outcome in ('settled', 'charged', 'charged_late', 'deferred')
          and u.happened_at >= ($1::date - $2::int)::timestamp at time zone 'UTC' and u.happened_at < $1::date::timestamp at time zone 'UTC'
          and not exists (select 1 from wallet.reconciled_day r where r.provider = u.provider and r.day = (u.happened_at at time zone 'UTC')::date)
        order by 2, 1",
        &[Param::from(today), Param::from(LOOK_BACK_DAYS)],
    )
    .await?;
    for row in &due {
        let (provider, d) = (text(row, "provider"), text(row, "day"));
        let read: R<_> = async {
            let Some(records) = billing.records(&provider, &d).await? else { return Ok(None) };
            if let Some(why) = unpriced_yet(&records, &provider, &d, today) {
                return Err(Fail::other(why));
            }
            let listed: Vec<String> = records.iter().map(|r| r.reference.clone()).collect();
            let unlisted = query(
                database,
                "select 1 from wallet.usage_event
                where provider = $1 and happened_at >= $2::date and happened_at < $2::date + 1 and provider_ref is not null
                  and outcome in ('settled', 'charged', 'charged_late', 'deferred') and not provider_ref = any($3::text[]) limit 1",
                &[Param::from(provider.as_str()), Param::from(d.as_str()), Param::array(&listed)],
            )
            .await?;
            let before = if unlisted.is_empty() { None } else { billing.records(&provider, &shift(&d, -1)).await? };
            Ok(Some((records, before.unwrap_or_default())))
        }
        .await;
        let (records, before) = match read {
            Ok(Some(read)) => read,
            Ok(None) => continue,
            Err(error) => {
                alert(database, w, "reconciliation_fetch_failed", &[("provider", provider.clone()), ("day", d.clone()), ("why", error.message())]).await?;
                continue;
            }
        };
        w.reconcile_provider(&provider, &d, &records_of(records), &records_of(before), &format!("reconcile:{provider}:{d}")).await?;
    }
    Ok(())
}

#[derive(Clone)]
struct Diff {
    sub_account_id: String,
    kind: String,
    diff: M,
    billed: M,
    booked: M,
}

type Diffs = Option<Arc<IndexMap<String, Diff>>>;

struct FeeDays<'a> {
    fees: &'a dyn FeeBilling,
    w: &'a Wallet,
    read: HashMap<String, Result<Diffs, String>>,
}

impl FeeDays<'_> {
    async fn on(&mut self, x: &str) -> R<Diffs> {
        if let Some(got) = self.read.get(x) {
            return got.clone().map_err(Fail::other);
        }
        let got = self.compute(x).await.map_err(|e| e.message());
        self.read.insert(x.to_owned(), got.clone());
        got.map_err(Fail::other)
    }

    async fn compute(&self, x: &str) -> R<Diffs> {
        let Some(billed) = self.fees.billed(x).await? else { return Ok(None) };
        let mut out: IndexMap<String, Diff> = IndexMap::new();
        fn of<'m>(out: &'m mut IndexMap<String, Diff>, sub_account_id: &str, kind: &str) -> &'m mut Diff {
            out.entry(format!("{sub_account_id}\u{0}{kind}")).or_insert_with(|| Diff { sub_account_id: sub_account_id.to_owned(), kind: kind.to_owned(), diff: 0, billed: 0, booked: 0 })
        }
        for f in &billed {
            let t = of(&mut out, &f.sub_account_id, &f.kind);
            t.diff += M::from(f.cost);
            t.billed += M::from(f.cost);
        }
        for c in self.w.fee_charges(self.fees.provider(), x, x).await? {
            let Some(kind) = self.fees.kind_of(&c.item) else { continue };
            let t = of(&mut out, &c.sub_account_id, &kind);
            t.diff -= c.cost;
            t.booked += c.cost;
        }
        Ok(Some(Arc::new(out)))
    }

    async fn diff_of(&mut self, x: &str, key: &str) -> R<M> {
        Ok(self.on(x).await?.and_then(|d| d.get(key).map(|t| t.diff)).unwrap_or(0))
    }

    async fn pairs_next(&mut self, x: &str, key: &str, start: &str) -> R<bool> {
        let mut run = 0;
        let mut at = x.to_owned();
        while at.as_str() >= start {
            let here = self.diff_of(&at, key).await?;
            if here == 0 || here + self.diff_of(&shift(&at, 1), key).await? != 0 {
                break;
            }
            run += 1;
            at = shift(&at, -1);
        }
        Ok(run % 2 == 1)
    }
}

async fn fees_due(deps: &Deps, database: &Database, w: &Wallet, today: &str) -> R<()> {
    let Some(fees) = deps.provider_billing().and_then(|b| b.fees()) else { return Ok(()) };
    let provider = format!("{}:fees", fees.provider());
    let today_at = day_ms(today);
    let last = day(today_at - 2 * DAY_MS);
    let rows = query(database, "select to_char(min(day), 'YYYY-MM-DD') as first from wallet.reconciled_day where provider = $1", &[Param::from(provider.as_str())]).await?;
    let floor = day(today_at - LOOK_BACK_DAYS * DAY_MS);
    let first = rows.first().and_then(|r| r.str("first")).unwrap_or_else(|| shift(&last, -1));
    let start = if first > floor { first } else { floor };
    let due = query(
        database,
        "select to_char(d, 'YYYY-MM-DD') as day from generate_series($1::date, $2::date, interval '1 day') d
        where not exists (select 1 from wallet.reconciled_day r where r.provider = $3 and r.day = d::date) order by d",
        &[Param::from(start.as_str()), Param::from(last.as_str()), Param::from(provider.as_str())],
    )
    .await?;
    let mut days = FeeDays { fees: fees.as_ref(), w, read: HashMap::new() };
    for row in &due {
        let d = text(row, "day");
        let mut differences: Vec<FeeDifference> = Vec::new();
        let tried: R<bool> = async {
            let on = days.on(&d).await?;
            let next = days.on(&shift(&d, 1)).await?;
            let (Some(on), Some(_)) = (on, next) else { return Ok(false) };
            for (key, t) in on.iter() {
                if t.diff == 0 || days.pairs_next(&shift(&d, -1), key, &start).await? || days.pairs_next(&d, key, &start).await? {
                    continue;
                }
                differences.push(FeeDifference { sub_account_id: t.sub_account_id.clone(), kind: t.kind.clone(), billed: t.billed, booked: t.booked });
            }
            Ok(true)
        }
        .await;
        match tried {
            Ok(false) => return Ok(()),
            Ok(true) => {}
            Err(error) => {
                alert(database, w, "reconciliation_fetch_failed", &[("provider", provider.clone()), ("day", d.clone()), ("why", error.message())]).await?;
                continue;
            }
        }
        w.reconcile_fees(fees.provider(), &d, &differences, &format!("reconcile-fees:{}:{d}", fees.provider())).await?;
    }
    Ok(())
}

async fn import_is_due(database: &Database, source: &Arc<dyn SupplierRates>, now: i64, every_ms: i64) -> R<bool> {
    let last = query(
        database,
        "select started_at as at, exists (select 1 from jsonb_array_elements(unpriced) e where e ->> 'item' like '%:*') as partial,
                exists (select 1 from unnest($2::text[]) as e(item) where not exists (select 1 from wallet.price_fresh f where f.item = e.item)) as lacking
         from wallet.price_import where provider = $1 and outcome in ('published', 'confirmed') order by started_at desc limit 1",
        &[Param::from(source.provider()), Param::array(&source.expects())],
    )
    .await?;
    let Some(row) = last.first() else { return Ok(true) };
    let age = now - row.ms("at").unwrap_or(0);
    Ok(age >= every_ms || row.bool("lacking") == Some(true) || (row.bool("partial") == Some(true) && age >= PARTIAL_AGAIN_MS))
}

async fn import_one(database: &Database, w: &Wallet, source: &Arc<dyn SupplierRates>, pricing: SupplierPricing, now: i64) -> R<()> {
    let provider = source.provider().to_owned();
    let claim = Database::borrow(&database.migrator).await?;
    let got = claim.query("select pg_try_advisory_lock(hashtext('wallet.price-import:' || $1)) as ok", &[Param::from(provider.as_str())]).await;
    let got = match got {
        Ok(rows) => rows,
        Err(error) => {
            claim.release(true).await;
            return Err(error.into());
        }
    };
    if got.first().and_then(|r| r.bool("ok")) != Some(true) {
        claim.release(true).await;
        return Ok(());
    }
    let done: R<()> = async {
        if !import_is_due(database, source, now, pricing.every_ms).await? {
            return Ok(());
        }
        let read = match source.read().await {
            Ok(read) => read,
            Err(error) => {
                let why = why(&error);
                query(
                    database,
                    "insert into wallet.price_import (id, provider, started_at, finished_at, outcome, why) values ($1, $2, $3, $4, 'failed', $5)",
                    &[Param::from(new_id()), Param::from(provider.as_str()), at(now), at(w.now()), Param::from(why.as_str())],
                )
                .await?;
                alert(database, w, "price_import_failed", &[("provider", provider.clone()), ("why", why)]).await?;
                return Ok(());
            }
        };
        if !read.failed.is_empty() {
            let scopes: String = read.failed.iter().map(|f| format!("{}: {}", f.scope, f.why)).collect::<Vec<_>>().join("; ");
            let scopes: String = madops_base::shared::js::slice(&scopes, 0, Some(2_000));
            alert(database, w, "price_import_partial", &[("provider", provider.clone()), ("scopes", scopes)]).await?;
        }
        w.publish_supplier_rates(&read, pricing).await?;
        Ok(())
    }
    .await;
    let _ = claim.query("select pg_advisory_unlock(hashtext('wallet.price-import:' || $1))", &[Param::from(provider.as_str())]).await;
    claim.release(true).await;
    done
}

async fn import_due(deps: &Deps, database: &Database, w: &Wallet, now: i64) -> R<()> {
    let Some((sources, pricing)) = deps.supplier()? else { return Ok(()) };
    for source in &sources {
        if !import_is_due(database, source, now, pricing.every_ms).await? {
            continue;
        }
        import_one(database, w, source, pricing, now).await?;
    }
    Ok(())
}

async fn loss_due(deps: &Deps, database: &Database, w: &Wallet, today: &str) -> R<()> {
    let Some(billing) = deps.provider_billing() else { return Ok(()) };
    let Some((sources, _)) = deps.supplier()? else { return Ok(()) };
    for source in &sources {
        let provider = source.provider().to_owned();
        let checked = query(
            database,
            "select to_char(day, 'YYYY-MM-DD') as day, to_char((checked_at at time zone 'UTC')::date, 'YYYY-MM-DD') as on from wallet.loss_checked_day
          where provider = $1 and day >= $2::date - $3::int",
            &[Param::from(provider.as_str()), Param::from(today), Param::from(LOSS_LOOK_BACK_DAYS)],
        )
        .await?;
        let last_on: HashMap<String, String> = checked.iter().map(|r| (text(r, "day"), text(r, "on"))).collect();
        for back in (1..=LOSS_LOOK_BACK_DAYS).rev() {
            let d = day(day_ms(today) - back * 86_400_000);
            if let Some(on) = last_on.get(&d)
                && (on == today || day_ms(on) - day_ms(&d) >= LOSS_REVISIT_DAYS * DAY_MS)
            {
                continue;
            }
            let records = match billing.records(&provider, &d).await {
                Ok(records) => records,
                Err(error) => {
                    alert(database, w, "loss_check_fetch_failed", &[("provider", provider.clone()), ("day", d.clone()), ("why", why(&error))]).await?;
                    continue;
                }
            };
            let Some(records) = records else { continue };
            if let Some(why) = unpriced_yet(&records, &provider, &d, today) {
                alert(database, w, "loss_check_fetch_failed", &[("provider", provider.clone()), ("day", d.clone()), ("why", why)]).await?;
                continue;
            }
            let priced = records.into_iter().filter(|r| !r.unpriced).collect();
            w.loss_check(&provider, &d, &records_of(priced), None).await?;
        }
    }
    Ok(())
}

async fn pass(deps: &Deps) -> R<()> {
    let w = deps.service()?;
    let database = deps.platform()?.database.clone();
    w.cover_short_all(500).await?;
    w.clear_arrears(None, None).await?;
    let now = deps.now();
    let hour = now.div_euclid(HOUR_MS);
    let today = day(now);
    if lock(&deps.jobs.last).0 == Some(hour) {
        return Ok(());
    }
    w.reload_prices().await?;
    import_due(deps, &database, &w, now).await?;
    w.hour_close_all(None).await?;
    if lock(&deps.jobs.last).1.as_deref() != Some(today.as_str()) {
        reconcile_due(deps, &database, &w, &today).await?;
        fees_due(deps, &database, &w, &today).await?;
        loss_due(deps, &database, &w, &today).await?;
        w.repair_hour_closes(None).await?;
        lock(&deps.jobs.last).1 = Some(today.clone());
    }
    lock(&deps.jobs.last).0 = Some(hour);
    Ok(())
}

pub async fn run(deps: &Deps) -> R<()> {
    let _turn = deps.jobs.running.lock().await;
    pass(deps).await
}
