// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use madops_base::db::{Param, Row};
use madops_base::ids::new_id;
use madops_base::indexmap::{IndexMap, IndexSet};
use madops_base::json::iso_ms;

use crate::db::{R, Tx, at, flag, int, m, opt, pm, text, with_tx};
use crate::ledger::{Posting, USD, code, post};
use crate::money::M;
use crate::prices::billed_items;
use crate::slice::arr;
use crate::wallet::Wallet;

#[derive(Clone, Debug)]
pub struct CostRecord {
    pub r#ref: String,
    pub cost: M,
    pub parent: Option<String>,
    pub app_leg: bool,
    pub unpriced: bool,
}

#[derive(Clone, Debug)]
pub struct FeeCharge {
    pub sub_account_id: String,
    pub item: String,
    pub cost: M,
}

#[derive(Clone, Debug)]
pub struct FeeDifference {
    pub sub_account_id: String,
    pub kind: String,
    pub billed: M,
    pub booked: M,
}

impl Wallet {
    pub async fn reconcile_provider(&self, provider: &str, day: &str, records: &[CostRecord], before: &[CostRecord], op_key: &str) -> R<(M, M, Vec<String>)> {
        let root = |rec: &CostRecord| rec.parent.clone().unwrap_or_else(|| rec.r#ref.clone());
        let refs: Vec<String> = records.iter().flat_map(|rec| [rec.r#ref.clone(), root(rec)]).collect();
        let ours = self
            .pool
            .query(
                "select u.provider_ref, u.item, u.price_version, u.quantity::text, u.quantity_out::text,
               u.happened_at >= $2::date and u.happened_at < $2::date + 1 as today, l.item as leg_item, l.price_version as leg_version, l.quantity::text as leg_quantity
          from wallet.usage_event u
          left join wallet.usage_event l on l.sub_account_id = u.sub_account_id and l.op_id = u.op_id || ':app' and l.provider = u.provider and l.provider_ref is null
           and l.outcome in ('settled', 'charged', 'charged_late', 'deferred')
         where u.provider = $1 and (u.happened_at >= $2::date and u.happened_at < $2::date + 1 or u.provider_ref = any($3::text[])) and u.provider_ref is not null
           and u.outcome in ('settled', 'charged', 'charged_late', 'deferred')",
                &[Param::from(provider), Param::from(day), arr(&refs)],
            )
            .await?;
        let by_ref: IndexMap<String, &Row> = ours.iter().map(|r| (text(r, "provider_ref"), r)).collect();
        let book = self.prices.now();
        let mut adjust: M = 0;
        let mut absorbed: M = 0;
        let mut seen: HashSet<String> = HashSet::new();
        let mut unattributed: Vec<String> = Vec::new();
        let calls: IndexMap<String, &Row> = records
            .iter()
            .flat_map(|rec| [rec.r#ref.clone(), root(rec)].map(|r| (root(rec), r)))
            .filter_map(|(call, r)| Some((call, *by_ref.get(&r)?)))
            .filter(|(_, u)| opt(u, "leg_item").is_some())
            .collect();
        let app_legs: HashSet<&str> = records.iter().chain(before).filter(|rec| rec.app_leg).map(|rec| rec.r#ref.as_str()).collect();
        let mut legs: HashSet<String> = HashSet::new();
        for rec in records {
            if rec.unpriced {
                seen.insert(rec.r#ref.clone());
                continue;
            }
            let Some(u) = by_ref.get(&rec.r#ref) else {
                if rec.cost > 0
                    && let Some(call) = calls.get(&root(rec))
                    && rec.app_leg != app_legs.contains(text(call, "provider_ref").as_str())
                    && legs.insert(root(rec))
                {
                    adjust += rec.cost - book.cost(&text(call, "leg_item"), m(call, "leg_quantity"), int(call, "leg_version"))?;
                    continue;
                }
                absorbed += rec.cost;
                unattributed.push(rec.r#ref.clone());
                continue;
            };
            seen.insert(rec.r#ref.clone());
            let mut booked: M = 0;
            for (b_item, b_units) in billed_items(&text(u, "item"), m(u, "quantity"), m(u, "quantity_out")) {
                booked += book.cost(&b_item, b_units, int(u, "price_version"))?;
            }
            adjust += rec.cost - booked;
        }
        seen.extend(before.iter().map(|rec| rec.r#ref.clone()));
        let missing: Vec<String> = by_ref.iter().filter(|(r, u)| flag(u, "today") && !seen.contains(*r)).map(|(r, _)| r.clone()).collect();
        let (unattributed_ref, missing_ref) = (&unattributed, &missing);
        with_tx(&self.pool, |tx: Tx| async move {
            let now = iso_ms(self.now());
            for r in unattributed_ref {
                tx.q("insert into wallet.reconciliation_open (provider, provider_ref, day, reason) values ($1, $2, $3, 'unattributed') on conflict do nothing", &[Param::from(provider), Param::from(r.as_str()), Param::from(day)]).await?;
            }
            for r in missing_ref {
                tx.q("insert into wallet.reconciliation_open (provider, provider_ref, day, reason) values ($1, $2, $3, 'missing at provider') on conflict do nothing", &[Param::from(provider), Param::from(r.as_str()), Param::from(day)]).await?;
            }
            for r in records.iter().filter(|r| r.unpriced) {
                tx.q("insert into wallet.reconciliation_open (provider, provider_ref, day, reason) values ($1, $2, $3, 'never priced') on conflict do nothing", &[Param::from(provider), Param::from(r.r#ref.as_str()), Param::from(day)]).await?;
            }
            let posting = |key: String, kind: &str, debit: String, credit: String, amount: M| Posting { op_key: key, ledger: USD.into(), kind: kind.into(), debit, credit, amount, ..Posting::default() };
            if adjust > 0 {
                post(&tx, &self.accounts, &posting(format!("{op_key}:cost-adjust"), "cost-adjust", code::cost(provider), code::owed(provider), adjust), &now).await?;
            }
            if adjust < 0 {
                post(&tx, &self.accounts, &posting(format!("{op_key}:cost-adjust"), "cost-adjust", code::owed(provider), code::cost(provider), -adjust), &now).await?;
            }
            if absorbed > 0 {
                post(&tx, &self.accounts, &posting(format!("{op_key}:absorb"), "absorb", code::UNATTRIBUTED.into(), code::owed(provider), absorbed), &now).await?;
            }
            if adjust != 0 || absorbed > 0 || !missing_ref.is_empty() {
                self.alert(
                    Some(&tx),
                    "reconciliation_mismatch",
                    None,
                    None,
                    &[("provider", provider.into()), ("day", day.into()), ("adjust", adjust.to_string()), ("absorbed", absorbed.to_string()), ("missing", missing_ref.len().to_string())],
                )
                .await?;
            }
            tx.q(
                "insert into wallet.reconciled_day (provider, day, op_key, adjust, absorbed, missing, ran_at) values ($1, $2, $3, $4, $5, $6, $7)
         on conflict (provider, day) do update set op_key = excluded.op_key, adjust = excluded.adjust, absorbed = excluded.absorbed, missing = excluded.missing, ran_at = excluded.ran_at",
                &[Param::from(provider), Param::from(day), Param::from(op_key), pm(adjust), pm(absorbed), Param::from(missing_ref.len()), Param::from(now.as_str())],
            )
            .await?;
            Ok(())
        })
        .await?;
        Ok((adjust, absorbed, missing))
    }

    pub async fn fee_charges(&self, provider: &str, from: &str, to: &str) -> R<Vec<FeeCharge>> {
        let r = self
            .pool
            .query(
                "select sub_account_id::text, item, price_version, quantity::text, quantity_out::text
         from wallet.usage_event
        where provider = $1 and provider_ref is null and outcome in ('settled', 'charged', 'charged_late', 'deferred')
          and happened_at >= $2::date::timestamp at time zone 'UTC' and happened_at < ($3::date + 1)::timestamp at time zone 'UTC'
        order by happened_at, op_id",
                &[Param::from(provider), Param::from(from), Param::from(to)],
            )
            .await?;
        let book = self.prices.now();
        let mut out = Vec::new();
        for u in &r {
            let item = text(u, "item");
            let mut cost: M = 0;
            for (b_item, b_units) in billed_items(&item, m(u, "quantity"), m(u, "quantity_out")) {
                cost += book.cost(&b_item, b_units, int(u, "price_version"))?;
            }
            out.push(FeeCharge { sub_account_id: text(u, "sub_account_id"), item, cost });
        }
        Ok(out)
    }

    pub async fn reconcile_fees(&self, provider: &str, day: &str, differences: &[FeeDifference], op_key: &str) -> R<()> {
        let provider = format!("{provider}:fees");
        let adjust: M = differences.iter().map(|x| x.billed - x.booked).sum();
        let provider = &provider;
        with_tx(&self.pool, |tx: Tx| async move {
            for x in differences {
                self.alert(
                    Some(&tx),
                    "reconciliation_fee_mismatch",
                    None,
                    Some(&x.sub_account_id),
                    &[
                        ("provider", provider.clone()),
                        ("day", day.into()),
                        ("kind", x.kind.clone()),
                        ("billed", x.billed.to_string()),
                        ("booked", x.booked.to_string()),
                        ("adjust", (x.billed - x.booked).to_string()),
                    ],
                )
                .await?;
            }
            tx.q(
                "insert into wallet.reconciled_day (provider, day, op_key, adjust, absorbed, missing, ran_at) values ($1, $2, $3, $4, 0, $5, $6)
         on conflict (provider, day) do update set op_key = excluded.op_key, adjust = excluded.adjust, absorbed = 0, missing = excluded.missing, ran_at = excluded.ran_at",
                &[Param::from(provider.as_str()), Param::from(day), Param::from(op_key), pm(adjust), Param::from(differences.len()), at(self.now())],
            )
            .await?;
            Ok(())
        })
        .await
    }

    pub async fn loss_check(&self, provider: &str, day: &str, records: &[CostRecord], aggregate: Option<M>) -> R<()> {
        let mut unique: IndexMap<String, &CostRecord> = IndexMap::new();
        for r in records {
            unique.insert(r.r#ref.clone(), r);
        }
        let records: Vec<&CostRecord> = unique.values().copied().collect();
        let today: IndexMap<String, M> = records.iter().map(|r| (r.r#ref.clone(), r.cost)).collect();
        let roots: Vec<String> = records.iter().map(|r| r.parent.clone().unwrap_or_else(|| r.r#ref.clone())).collect::<IndexSet<_>>().into_iter().collect();
        let now = self.now();
        let (records, today, roots) = (&records, &today, &roots);
        with_tx(&self.pool, |tx: Tx| async move {
            if !records.is_empty() {
                tx.q(
                    "insert into wallet.loss_record (provider, ref, parent, day, cost) select $1, ref, parent, $2::date, cost from unnest($3::text[], $4::text[], $5::bigint[]) as t(ref, parent, cost)
           on conflict (provider, ref) do update set parent = excluded.parent, day = excluded.day, cost = excluded.cost",
                    &[
                        Param::from(provider),
                        Param::from(day),
                        arr(&records.iter().map(|r| r.r#ref.clone()).collect::<Vec<_>>()),
                        crate::db::nulls(&records.iter().map(|r| r.parent.clone()).collect::<Vec<_>>()),
                        arr(&records.iter().map(|r| r.cost).collect::<Vec<_>>()),
                    ],
                )
                .await?;
            }
            let kept = if roots.is_empty() {
                Vec::new()
            } else {
                tx.q("select coalesce(parent, ref) as root, ref, cost::text from wallet.loss_record where provider = $1 and (ref = any($2::text[]) or parent = any($2::text[]))", &[Param::from(provider), arr(roots)]).await?
            };
            let mut trees: IndexMap<String, (M, IndexSet<String>)> = IndexMap::new();
            for r in &kept {
                let root = text(r, "root");
                let t = trees.entry(root.clone()).or_insert_with(|| (0, IndexSet::from([root.clone()])));
                t.0 += m(r, "cost");
                t.1.insert(text(r, "ref"));
            }
            let all_refs: Vec<String> = trees.values().flat_map(|t| t.1.iter().cloned()).collect::<IndexSet<_>>().into_iter().collect();
            let used = if all_refs.is_empty() {
                Vec::new()
            } else {
                tx.q(
                    "select l.id, l.account_id, l.sub_account_id, l.op_id, u.provider_ref, l.item, l.price_version from wallet.usage_event u
               join wallet.usage_event l on l.id = u.id
                 or l.sub_account_id = u.sub_account_id and l.op_id = u.op_id || ':app' and l.provider = u.provider and l.provider_ref is null
              where u.provider = $1 and u.provider_ref = any($2::text[])
                and u.outcome in ('settled', 'charged', 'charged_late', 'deferred', 'released') and l.outcome in ('settled', 'charged', 'charged_late', 'deferred', 'released')
              order by u.happened_at, u.id, l.provider_ref is null, l.id",
                    &[Param::from(provider), arr(&all_refs)],
                )
                .await?
            };
            let mut by_ref: IndexMap<String, Vec<&Row>> = IndexMap::new();
            for u in &used {
                by_ref.entry(text(u, "provider_ref")).or_default().push(u);
            }
            let charges = if used.is_empty() {
                Vec::new()
            } else {
                tx.q(
                    "select u.id,
                    (coalesce((select sum(case when l.kind = 'credit' then -l.amount else l.amount end) from wallet.line l where l.sub_account_id = u.sub_account_id and l.op_id = u.op_id and l.ledger = 'USD' and l.kind in ('settle', 'charge', 'credit')), 0)
                   + coalesce((select sum(d.slice_amount) from wallet.deferred_charge d where d.usage_event_id = u.id and d.applied_at is null), 0))::text as charged
               from wallet.usage_event u where u.id = any($1::uuid[])",
                    &[arr(&used.iter().map(|u| text(u, "id")).collect::<Vec<_>>())],
                )
                .await?
            };
            let charged_of: IndexMap<String, M> = charges.iter().map(|c| (text(c, "id"), m(c, "charged"))).collect();
            let mut unattributed = aggregate.unwrap_or(0);
            let mut counted = 0;
            let mut below_cost = 0;
            for (root, (cost, refs)) in &trees {
                let mut uniq: IndexMap<String, &Row> = IndexMap::new();
                for r in refs {
                    for u in by_ref.get(r).map(Vec::as_slice).unwrap_or(&[]) {
                        uniq.insert(text(u, "id"), u);
                    }
                }
                let Some(first) = uniq.values().next().copied() else {
                    for r in refs {
                        let Some(c) = today.get(r) else { continue };
                        unattributed += c;
                        tx.q("insert into wallet.reconciliation_open (provider, provider_ref, day, reason) values ($1, $2, $3, 'unattributed') on conflict do nothing", &[Param::from(provider), Param::from(r.as_str()), Param::from(day)]).await?;
                    }
                    continue;
                };
                counted += 1;
                let charged: M = uniq.keys().map(|id| charged_of.get(id).copied().unwrap_or(0)).sum();
                let shortfall = if *cost > charged { cost - charged } else { 0 };
                let row = tx
                    .one(
                        "insert into wallet.loss_check (provider, provider_ref, day, account_id, sub_account_id, usage_id, item, price_version, refs, charged, cost, shortfall, first_seen, last_seen)
           values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $13)
           on conflict (provider, provider_ref) do update
             set usage_id = excluded.usage_id, item = excluded.item, price_version = excluded.price_version, refs = excluded.refs,
                 charged = excluded.charged, cost = excluded.cost, shortfall = excluded.shortfall, last_seen = excluded.last_seen
           returning alerted::text",
                        &[
                            Param::from(provider),
                            Param::from(root.as_str()),
                            Param::from(day),
                            Param::from(text(first, "account_id")),
                            Param::from(text(first, "sub_account_id")),
                            Param::from(text(first, "id")),
                            Param::from(text(first, "item")),
                            Param::from(int(first, "price_version")),
                            Param::from(refs.len()),
                            pm(charged),
                            pm(*cost),
                            pm(shortfall),
                            at(now),
                        ],
                    )
                    .await?;
                if shortfall > 0 {
                    below_cost += 1;
                }
                if shortfall > m(&row, "alerted") {
                    self.alert(
                        Some(&tx),
                        "charge_below_cost",
                        Some(&text(first, "account_id")),
                        Some(&text(first, "sub_account_id")),
                        &[
                            ("provider", provider.into()),
                            ("ref", root.clone()),
                            ("usageRef", text(first, "provider_ref")),
                            ("op", text(first, "op_id")),
                            ("day", day.into()),
                            ("item", text(first, "item")),
                            ("priceVersion", int(first, "price_version").to_string()),
                            ("charged", charged.to_string()),
                            ("cost", cost.to_string()),
                            ("shortfall", shortfall.to_string()),
                        ],
                    )
                    .await?;
                    tx.q("update wallet.loss_check set alerted = $3 where provider = $1 and provider_ref = $2", &[Param::from(provider), Param::from(root.as_str()), pm(shortfall)]).await?;
                }
            }
            tx.q(
                "insert into wallet.loss_checked_day (provider, day, checked_at, records, charges, below_cost, unattributed) values ($1, $2, $3, $4, $5, $6, $7)
         on conflict (provider, day) do update set checked_at = excluded.checked_at, records = excluded.records, charges = excluded.charges,
           below_cost = excluded.below_cost, unattributed = excluded.unattributed",
                &[Param::from(provider), Param::from(day), at(now), Param::from(records.len()), Param::from(counted), Param::from(below_cost), pm(unattributed)],
            )
            .await?;
            tx.q(
                "insert into wallet.internal_alert (id, kind, account_id, sub_account_id, detail, created_at)
         select $1, 'day_below_cost', null, null, jsonb_build_object('provider', $2::text, 'day', $3::text, 'shortfall', sum(c.shortfall)::text), $4
           from wallet.loss_check c where c.provider = $2::text and c.day = $3::text::date and c.shortfall > 0
         having sum(c.shortfall) > 1000000
            and not exists (select 1 from wallet.internal_alert a where a.kind = 'day_below_cost' and a.detail ->> 'provider' = $2::text and a.detail ->> 'day' = $3::text)",
                &[Param::from(new_id()), Param::from(provider), Param::from(day), at(now)],
            )
            .await?;
            Ok(())
        })
        .await
    }
}
