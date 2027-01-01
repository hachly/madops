// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::db::{Param, Row};
use madops_base::ids::new_id;
use madops_base::indexmap::IndexMap;
use madops_base::json::iso_ms;

use crate::db::{LockKind, R, Tx, at, flag, m, opt, pm, text, with_tx};
use crate::ledger::{PROMO, Posting, USD, code, post};
use crate::money::{M, format_minor};
use crate::wallet::{AccountInfo, Group, Limit, LineSpec, Wallet, reclaimable, refusal, refusal_with};

#[derive(Clone, Debug)]
pub struct Actor {
    pub kind: String,
    pub id: String,
}

#[derive(Clone, Copy, Debug)]
pub struct SeqRange {
    pub from: M,
    pub to: M,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PromoLot {
    pub at: i64,
    pub left: M,
}

#[derive(Clone, Debug, Default)]
pub struct PromoNumbers {
    used: M,
    pub(crate) written_off: M,
    pub(crate) lots: Vec<PromoLot>,
}

impl PromoNumbers {
    fn take(&mut self, mut amount: M) -> M {
        let mut taken = 0;
        for lot in &mut self.lots {
            let part = lot.left.min(amount);
            lot.left -= part;
            amount -= part;
            taken += part;
        }
        taken
    }

    pub(crate) fn unspent(&self) -> M {
        self.lots.iter().map(|lot| lot.left).sum()
    }
}

pub struct RefundCap {
    pub available: M,
    pub locked: Vec<(String, M)>,
    pub cap: M,
}

#[derive(Clone, Debug)]
pub struct ReversalItem {
    pub item: String,
    pub amount: M,
    pub op_id: String,
}

impl Wallet {
    pub async fn hour_close(&self, sub_account_id: &str, range: Option<SeqRange>, account_id: Option<&str>) -> R<i64> {
        let info = self.prepared(sub_account_id, account_id).await?;
        let info = &info;
        with_tx(&self.pool, |tx: Tx| async move {
            self.lock_sub(&tx, info, false).await?;
            let cur = tx.one("select posted_through::text from wallet.balance_row where id = $1", &[Param::from(info.slice_row.as_str())]).await?;
            let from = match range {
                Some(r) => r.from,
                None => m(&cur, "posted_through"),
            };
            let g = tx
                .q(
                    "select date_trunc('hour', applied_at, 'UTC') as hr, ledger, kind, item, debit_account_id, credit_account_id, sum(amount)::text as amt, max(seq)::text as mx
           from wallet.line where sub_account_id = $1 and account_id = $4 and seq > $2 and ($3::bigint is null or seq <= $3)
          group by 1, 2, 3, 4, 5, 6 order by 1, 2, 3, 4, 5, 6",
                    &[Param::from(sub_account_id), pm(from), crate::db::pm_opt(range.map(|r| r.to)), Param::from(info.account_id.as_str())],
                )
                .await?;
            let mut mx = from;
            let mut n = 0;
            for r in &g {
                let row_mx = m(r, "mx");
                if row_mx > mx {
                    mx = row_mx;
                }
                let hr = iso_ms(r.ms("hr").unwrap_or(0));
                let item = opt(r, "item");
                let key = format!(
                    "close:{sub_account_id}:{from}:{hr}:{}:{}:{}:{}:{}",
                    text(r, "ledger"),
                    text(r, "kind"),
                    item.clone().unwrap_or_default(),
                    text(r, "debit_account_id"),
                    text(r, "credit_account_id")
                );
                let ins = tx
                    .q(
                        "insert into wallet.transfer (id, op_key, ledger, kind, item, account_id, sub_account_id, debit_account_id, credit_account_id, amount, hour, created_at)
           values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12) on conflict (op_key) do nothing returning id",
                        &[
                            Param::from(new_id()),
                            Param::from(key),
                            Param::from(text(r, "ledger")),
                            Param::from(text(r, "kind")),
                            Param::from(item),
                            Param::from(info.account_id.as_str()),
                            Param::from(sub_account_id),
                            Param::from(text(r, "debit_account_id")),
                            Param::from(text(r, "credit_account_id")),
                            Param::from(text(r, "amt")),
                            Param::from(hr.as_str()),
                            at(self.now()),
                        ],
                    )
                    .await?;
                n += ins.len() as i64;
            }
            if range.is_none() && mx > from {
                tx.q("update wallet.balance_row set posted_through = $2 where id = $1", &[Param::from(info.slice_row.as_str()), pm(mx)]).await?;
            }
            let to = match range {
                Some(r) => r.to,
                None => mx,
            };
            if to > from {
                tx.q(
                    "insert into wallet.hour_close (sub_account_id, account_id, from_seq, to_seq, closed_at) values ($1, $2, $3, $4, $5) on conflict do nothing",
                    &[Param::from(sub_account_id), Param::from(info.account_id.as_str()), pm(from), pm(to), at(self.now())],
                )
                .await?;
            }
            Ok(n)
        })
        .await
    }

    pub async fn repair_hour_closes(&self, account_id: Option<&str>) -> R<Vec<(String, SeqRange, i64)>> {
        let broken = self
            .pool
            .query(
                "select b.account_id, b.sub_account_id, b.posted_through::text from wallet.balance_row b
        where b.kind = 'slice' and b.posted_through > 0 and ($1::uuid is null or b.account_id = $1)
          and (coalesce((select max(c.to_seq) from wallet.hour_close c where c.sub_account_id = b.sub_account_id and c.account_id = b.account_id), 0) < b.posted_through
            or exists (select 1 from wallet.hour_close c where c.sub_account_id = b.sub_account_id and c.account_id = b.account_id and c.from_seq > 0
                        and not exists (select 1 from wallet.hour_close p where p.sub_account_id = c.sub_account_id and p.account_id = c.account_id and p.to_seq = c.from_seq)))
        order by b.sub_account_id, b.account_id",
                &[Param::from(account_id)],
            )
            .await?;
        let mut repaired = Vec::new();
        for b in &broken {
            let (a, sub) = (text(b, "account_id"), text(b, "sub_account_id"));
            let ranges = self
                .pool
                .query("select from_seq::text, to_seq::text from wallet.hour_close where sub_account_id = $1 and account_id = $2 order by from_seq", &[Param::from(sub.as_str()), Param::from(a.as_str())])
                .await?;
            let mut gaps = Vec::new();
            let mut cursor: M = 0;
            for r in &ranges {
                let (f, t) = (m(r, "from_seq"), m(r, "to_seq"));
                if f > cursor {
                    gaps.push(SeqRange { from: cursor, to: f });
                }
                if t > cursor {
                    cursor = t;
                }
            }
            let through = m(b, "posted_through");
            if through > cursor {
                gaps.push(SeqRange { from: cursor, to: through });
            }
            for gap in gaps {
                let Some(posted) = self.close_or_alert(&a, &sub, Some(gap)).await? else { break };
                repaired.push((sub.clone(), gap, posted));
                if posted > 0 {
                    self.alert(None, "reconciliation_hour_close_repaired", Some(&a), Some(&sub), &[("from", gap.from.to_string()), ("to", gap.to.to_string()), ("postings", posted.to_string())]).await?;
                }
            }
        }
        Ok(repaired)
    }

    async fn close_or_alert(&self, account_id: &str, sub_account_id: &str, range: Option<SeqRange>) -> R<Option<i64>> {
        match self.hour_close(sub_account_id, range, Some(account_id)).await {
            Ok(n) => Ok(Some(n)),
            Err(error) => {
                let mut detail = vec![("why", error.message())];
                if let Some(r) = range {
                    detail.push(("from", r.from.to_string()));
                    detail.push(("to", r.to.to_string()));
                }
                self.alert(None, "hour_close_failed", Some(account_id), Some(sub_account_id), &detail).await?;
                Ok(None)
            }
        }
    }

    pub async fn hour_close_all(&self, account_id: Option<&str>) -> R<i64> {
        let r = self
            .pool
            .query(
                "select b.account_id, b.sub_account_id from wallet.balance_row b
        where b.kind = 'slice' and ($1::uuid is null or b.account_id = $1)
          and exists (select 1 from wallet.line l where l.sub_account_id = b.sub_account_id and l.account_id = b.account_id and l.seq > b.posted_through)
        order by b.sub_account_id, b.account_id",
                &[Param::from(account_id)],
            )
            .await?;
        let mut n = 0;
        for x in &r {
            n += self.close_or_alert(&text(x, "account_id"), &text(x, "sub_account_id"), None).await?.unwrap_or(0);
        }
        let accts = self.pool.query("select distinct account_id from wallet.transfer where ledger = 'PROMO' and kind = 'promo-grant' and ($1::uuid is null or account_id = $1) order by account_id", &[Param::from(account_id)]).await?;
        for x in &accts {
            let a = text(x, "account_id");
            let posted: R<PromoNumbers> = async {
                let acct = self.account(&a).await?;
                let acct = &acct;
                with_tx(&self.pool, |tx: Tx| async move { self.promo_use(&tx, acct).await }).await
            }
            .await;
            if let Err(error) = posted {
                self.alert(None, "promo_use_failed", Some(&a), None, &[("why", error.message())]).await?;
            }
        }
        Ok(n)
    }

    pub(crate) async fn promo_numbers(&self, q: &Tx, account_id: &str) -> R<PromoNumbers> {
        let rows = q
            .q(
                "with ev as (select id, kind, amount, created_at, lead(created_at) over (order by created_at, id) as next from wallet.transfer
                      where ledger = 'PROMO' and kind in ('promo-grant', 'promo-writeoff') and account_id = $1),
            reversed as (select e.sub_account_id, e.op_id, sum(t.amount) as amount
                    from wallet.transfer t join wallet.usage_event e on e.id = substr(t.op_key, 10)::uuid
                   where t.account_id = $1 and t.ledger = 'USD' and t.kind = 'reversal' group by 1, 2),
            l as (select l.sub_account_id, l.op_id, l.kind, l.applied_at as at, l.amount,
                         sum(l.amount) filter (where l.kind = 'credit') over (partition by l.sub_account_id, l.op_id) as back,
                         sum(l.amount) filter (where l.kind <> 'credit') over (partition by l.sub_account_id, l.op_id order by l.applied_at desc, l.seq desc) as charged
                    from wallet.line l
                   where l.sub_account_id in (select b.sub_account_id from wallet.balance_row b where b.account_id = $1 and b.kind = 'slice')
                     and l.account_id = $1 and l.ledger = 'USD' and l.kind in ('settle', 'charge', 'credit')
                     and exists (select 1 from ev) and l.applied_at >= (select min(created_at) from ev)),
            u as (select l.at, greatest(0, least(l.amount, l.charged - coalesce(l.back, 0) - coalesce(r.amount, 0))) as amount
                    from l left join reversed r on r.sub_account_id = l.sub_account_id and r.op_id = l.op_id where l.kind <> 'credit')
       select ev.kind, ev.amount::text, ev.created_at, coalesce(sum(u.amount), 0)::text as used
         from ev left join u on u.at >= ev.created_at and (ev.next is null or u.at < ev.next)
        group by ev.id, ev.kind, ev.amount, ev.created_at order by ev.created_at, ev.id",
                &[Param::from(account_id)],
            )
            .await?;
        let mut p = PromoNumbers::default();
        for row in &rows {
            let amount = m(row, "amount");
            if text(row, "kind") == "promo-grant" {
                p.lots.push(PromoLot { at: row.ms("created_at").unwrap_or(0), left: amount });
            } else {
                p.written_off += amount;
                p.take(amount);
            }
            p.used += p.take(m(row, "used"));
        }
        Ok(p)
    }

    pub async fn promotional(&self, account_id: &str) -> R<(M, bool)> {
        with_tx(&self.pool, |tx: Tx| async move {
            let p = self.promo_numbers(&tx, account_id).await?;
            Ok((p.unspent(), p.written_off > 0))
        })
        .await
    }

    pub async fn promo_write_off(&self, account_id: &str, op_id: &str) -> R<M> {
        if self.promotional(account_id).await?.0 == 0 {
            return Ok(0);
        }
        let acct = self.account(account_id).await?;
        let acct = &acct;
        with_tx(&self.pool, |tx: Tx| async move {
            self.lock_all(&tx, acct).await?;
            let left = self.promo_use(&tx, acct).await?.unspent();
            if left > 0 {
                self.post_write_off(&tx, account_id, left, op_id).await?;
            }
            Ok(left)
        })
        .await
    }

    pub(crate) async fn post_write_off(&self, tx: &Tx, account_id: &str, amount: M, op_id: &str) -> R<()> {
        self.post_now(
            tx,
            vec![
                (
                    Posting { op_key: format!("promo-writeoff:{op_id}:usd"), ledger: USD.into(), kind: "promo-writeoff".into(), account_id: Some(account_id.into()), debit: code::wallet(account_id), credit: code::PROMO_EXPENSE.into(), amount, ..Posting::default() },
                    None,
                    None,
                ),
                (
                    Posting { op_key: format!("promo-writeoff:{op_id}:promo"), ledger: PROMO.into(), kind: "promo-writeoff".into(), account_id: Some(account_id.into()), debit: code::promo(account_id), credit: code::PROMO_ISSUED.into(), amount, ..Posting::default() },
                    None,
                    None,
                ),
            ],
        )
        .await?;
        Ok(())
    }

    pub(crate) async fn promo_use(&self, tx: &Tx, acct: &AccountInfo) -> R<PromoNumbers> {
        self.lock_account(tx, acct).await?;
        let account_id = acct.account_id.as_str();
        let p = self.promo_numbers(tx, account_id).await?;
        let was = tx.one("select coalesce(sum(case when kind = 'promo-use' then amount else -amount end), 0)::text as posted, count(*)::text as uses from wallet.transfer where ledger = 'PROMO' and kind in ('promo-use', 'promo-unuse') and account_id = $1", &[Param::from(account_id)]).await?;
        let amount = p.used - m(&was, "posted");
        if amount != 0 {
            let (account, used) = (code::promo(account_id), code::PROMO_USED.to_owned());
            let (kind, debit, credit) = if amount > 0 { ("promo-use", account, used) } else { ("promo-unuse", used, account) };
            post(
                tx,
                &self.accounts,
                &Posting { op_key: format!("{kind}:{account_id}:{}:{}", m(&was, "uses"), p.used), ledger: PROMO.into(), kind: kind.into(), account_id: Some(account_id.into()), debit, credit, amount: amount.abs(), ..Posting::default() },
                &iso_ms(self.now()),
            )
            .await?;
        }
        Ok(p)
    }

    pub async fn top_up(&self, account_id: &str, amount: M, op_id: &str, payment_ref: &str, actor: &Actor, payment_account: Option<&str>) -> R<bool> {
        let acct = self.account(account_id).await?;
        let acct = &acct;
        let fresh = with_tx(&self.pool, |tx: Tx| async move {
            self.lock_account(&tx, acct).await?;
            let f = self
                .post_now(
                    &tx,
                    vec![(
                        Posting {
                            op_key: op_id.into(),
                            ledger: USD.into(),
                            kind: "topup".into(),
                            account_id: Some(account_id.into()),
                            debit: code::STRIPE_OURS.into(),
                            credit: code::wallet(account_id),
                            amount,
                            payment_account: Some(payment_account.unwrap_or("pa_ours").into()),
                            payment_ref: Some(payment_ref.into()),
                            liability_holder: Some("ours".into()),
                            principal_kind: Some(actor.kind.clone()),
                            principal_id: Some(actor.id.clone()),
                            ..Posting::default()
                        },
                        None,
                        None,
                    )],
                )
                .await?;
            tx.q("update wallet.balance_row set paused = false where id = $1 and paused and available >= 0", &[Param::from(acct.row.as_str())]).await?;
            Ok(f)
        })
        .await?;
        self.cover_short_slices(account_id).await?;
        Ok(fresh)
    }

    pub async fn cover_short_all(&self, limit: i64) -> R<usize> {
        let r = self
            .pool
            .query(
                &format!(
                    "with owing as (
         select b.account_id, b.sub_account_id from wallet.arrears x join wallet.balance_row b on b.id = x.row_id and b.kind = 'slice'
         union
         select d.account_id, d.sub_account_id from wallet.deferred_charge d where d.applied_at is null),
       need as (
         select o.account_id, o.sub_account_id, b.available, {} as idle,
                coalesce((select sum(d.slice_amount) from wallet.deferred_charge d
                           where d.account_id = o.account_id and d.sub_account_id = o.sub_account_id and d.applied_at is null), 0) as deferred
           from owing o join wallet.balance_row b on b.account_id = o.account_id and b.sub_account_id = o.sub_account_id and b.kind = 'slice')
       select n.account_id, n.sub_account_id from need n
         join wallet.balance_row a on a.account_id = n.account_id and a.kind = 'account' and not a.paused
        where (n.deferred - n.available > 0 and a.available + n.idle >= n.deferred - n.available) or (n.deferred > 0 and n.deferred <= n.available)
        order by n.account_id, n.sub_account_id limit $1",
                    reclaimable("b", "$2")
                ),
                &[Param::from(limit), at(self.now() - self.cfg.idle_ms)],
            )
            .await?;
        for x in &r {
            let (a, sub) = (text(x, "account_id"), text(x, "sub_account_id"));
            if let Err(error) = self.cover_short(&a, &sub, false).await {
                self.alert(None, "cover_short_failed", Some(&a), Some(&sub), &[("why", error.message())]).await?;
            }
        }
        Ok(r.len())
    }

    pub(crate) async fn cover_short_slices(&self, account_id: &str) -> R<()> {
        let neg = self
            .pool
            .query(
                "select b.sub_account_id, b.available::text from wallet.balance_row b
         left join wallet.arrears x on x.row_id = b.id
        where b.account_id = $1 and b.kind = 'slice'
          and (b.available < 0 or exists (select 1 from wallet.deferred_charge d where d.account_id = b.account_id and d.sub_account_id = b.sub_account_id and d.applied_at is null))
        order by x.since nulls last, b.sub_account_id",
                &[Param::from(account_id)],
            )
            .await?;
        for r in &neg {
            self.cover_short(account_id, &text(r, "sub_account_id"), true).await?;
        }
        Ok(())
    }

    async fn cover_short(&self, account_id: &str, sub_account_id: &str, partly: bool) -> R<()> {
        let owed = self
            .pool
            .first(
                "select coalesce(sum(slice_amount), 0)::text as t from wallet.deferred_charge where account_id = $1 and sub_account_id = $2 and applied_at is null",
                &[Param::from(account_id), Param::from(sub_account_id)],
            )
            .await?;
        let owed = owed.map_or(0, |r| m(&r, "t"));
        self.refill(account_id, sub_account_id, Some(owed), partly).await?;
        self.apply_deferred(sub_account_id, Some(account_id)).await?;
        self.clear_arrears(None, Some((account_id, sub_account_id))).await
    }

    async fn slice_state(&self, account_id: &str, sub_account_id: &str) -> R<Option<(M, M, bool)>> {
        let r = self
            .pool
            .first(
                "select b.available::text, b.reserved::text,
                exists (select 1 from wallet.deferred_charge d where d.account_id = b.account_id and d.sub_account_id = b.sub_account_id and d.applied_at is null) as deferred
           from wallet.balance_row b where b.account_id = $1 and b.kind = 'slice' and b.sub_account_id = $2",
                &[Param::from(account_id), Param::from(sub_account_id)],
            )
            .await?;
        Ok(r.map(|x| (m(&x, "available"), m(&x, "reserved"), flag(&x, "deferred"))))
    }

    pub async fn close_slice(&self, account_id: &str, sub_account_id: &str) -> R<(M, M)> {
        let before = self.slice_state(account_id, sub_account_id).await?;
        let Some((available, reserved, deferred)) = before else { return Ok((0, 0)) };
        if available == 0 && reserved == 0 && !deferred {
            return Ok((0, 0));
        }
        if reserved != 0 {
            let open = self
                .pool
                .query("select id from wallet.reservation where account_id = $1 and sub_account_id = $2 and state in ('held', 'unknown') order by id", &[Param::from(account_id), Param::from(sub_account_id)])
                .await?;
            for r in &open {
                self.expire_one(account_id, sub_account_id, &text(r, "id")).await?;
            }
        }
        if available < 0 || deferred {
            self.cover_short(account_id, sub_account_id, true).await?;
        }
        let acct = self.account(account_id).await?;
        let acct = &acct;
        let returned = with_tx(&self.pool, |tx: Tx| async move {
            self.lock_account(&tx, acct).await?;
            let mut posts = Vec::new();
            let total = self.take_back(&tx, acct, &[sub_account_id.to_owned()], self.now() + 1, &mut posts, true).await?;
            if !posts.is_empty() {
                self.post_now(&tx, posts).await?;
            }
            Ok(total)
        })
        .await?;
        let after = self.slice_state(account_id, sub_account_id).await?;
        Ok((returned, after.map_or(0, |a| a.0) + after.map_or(0, |a| a.1)))
    }

    pub async fn client_top_up(&self, sub_account_id: &str, account_id: Option<&str>, amount: M, op_id: &str, payment_ref: &str, actor: &Actor) -> R<bool> {
        let info = self.prepared(sub_account_id, account_id).await?;
        let (Some(sub_row), Some(ledger)) = (info.sub_row.clone(), info.ledger.clone().filter(|l| !l.is_empty())) else {
            return Err(refusal("no_sub_account_wallet", "This Sub-account has no Sub-account Wallet: its Account does not rebill it"));
        };
        let (info, sub_row, ledger) = (&info, &sub_row, &ledger);
        with_tx(&self.pool, |tx: Tx| async move {
            tx.touch(LockKind::SubWallet, &info.sub_account_id)?;
            tx.q("select 1 from wallet.balance_row where id = $1 for update", &[Param::from(sub_row.as_str())]).await?;
            self.post_now(
                &tx,
                vec![(
                    Posting {
                        op_key: op_id.into(),
                        ledger: ledger.clone(),
                        kind: "client-topup".into(),
                        account_id: Some(info.account_id.clone()),
                        sub_account_id: Some(info.sub_account_id.clone()),
                        debit: code::agency_payments(&info.account_id),
                        credit: code::cw(&info.account_id, &info.sub_account_id),
                        amount,
                        payment_account: Some(format!("pa_{}", info.account_id)),
                        payment_ref: Some(payment_ref.into()),
                        liability_holder: Some("agency".into()),
                        principal_kind: Some(actor.kind.clone()),
                        principal_id: Some(actor.id.clone()),
                        ..Posting::default()
                    },
                    None,
                    None,
                )],
            )
            .await
        })
        .await
    }

    pub async fn promo_grant(&self, account_id: &str, amount: M, op_id: &str, actor: &Actor, reason: Option<&str>) -> R<bool> {
        let acct = self.account(account_id).await?;
        let acct = &acct;
        let fresh = with_tx(&self.pool, |tx: Tx| async move {
            self.lock_account(&tx, acct).await?;
            let by = |p: Posting| Posting { principal_kind: Some(actor.kind.clone()), principal_id: Some(actor.id.clone()), reason: reason.map(str::to_owned), ..p };
            self.post_now(
                &tx,
                vec![
                    (by(Posting { op_key: format!("{op_id}:usd"), ledger: USD.into(), kind: "promo-grant".into(), account_id: Some(account_id.into()), debit: code::PROMO_EXPENSE.into(), credit: code::wallet(account_id), amount, ..Posting::default() }), None, None),
                    (by(Posting { op_key: format!("{op_id}:promo"), ledger: PROMO.into(), kind: "promo-grant".into(), account_id: Some(account_id.into()), debit: code::PROMO_ISSUED.into(), credit: code::promo(account_id), amount, ..Posting::default() }), None, None),
                ],
            )
            .await
        })
        .await?;
        self.cover_short_slices(account_id).await?;
        Ok(fresh)
    }

    pub async fn credit_usage(&self, sub_account_id: &str, account_id: Option<&str>, op_id: &str) -> R<bool> {
        let info = self.sub(sub_account_id, account_id, None).await?;
        let info = &info;
        with_tx(&self.pool, |tx: Tx| async move {
            let (a, sub) = (info.account_id.as_str(), info.sub_account_id.as_str());
            self.lock_sub(&tx, info, false).await?;
            let used = tx.q("select outcome from wallet.usage_event where sub_account_id = $1 and account_id = $2 and op_id = $3", &[Param::from(sub), Param::from(a), Param::from(op_id)]).await?;
            let outcome = used.first().map(|r| text(r, "outcome")).unwrap_or_default();
            if !["settled", "charged", "charged_late"].contains(&outcome.as_str()) {
                return Ok(false);
            }
            let credited = tx.q("select 1 from wallet.line where sub_account_id = $1 and account_id = $2 and op_id = $3 and kind = 'credit' limit 1", &[Param::from(sub), Param::from(a), Param::from(op_id)]).await?;
            if !credited.is_empty() {
                return Ok(true);
            }
            let charged = tx
                .q(
                    "select l.ledger, l.item, d.code as debit, c.code as credit, l.amount::text as amount from wallet.line l
           join wallet.ledger_account d on d.id = l.debit_account_id join wallet.ledger_account c on c.id = l.credit_account_id
          where l.sub_account_id = $1 and l.account_id = $2 and l.op_id = $3 and l.kind in ('charge', 'settle') order by l.seq",
                    &[Param::from(sub), Param::from(a), Param::from(op_id)],
                )
                .await?;
            let back: Vec<LineSpec> = charged
                .iter()
                .map(|l| {
                    let debit = text(l, "debit");
                    LineSpec {
                        ledger: text(l, "ledger"),
                        kind: "credit".into(),
                        item: opt(l, "item"),
                        debit: text(l, "credit"),
                        credit: if debit == code::held(a, sub) {
                            code::slice(a, sub)
                        } else if debit == code::cw_held(a, sub) {
                            code::cw(a, sub)
                        } else {
                            debit
                        },
                        amount: m(l, "amount"),
                        op_id: op_id.into(),
                    }
                })
                .collect();
            if back.is_empty() {
                return Ok(false);
            }
            self.apply_groups(&tx, &[Group { lines: back.clone(), cause: "credit".into(), limit: Limit::None }]).await?;
            self.write_lines(&tx, a, sub, &back).await?;
            Ok(true)
        })
        .await
    }

    pub async fn reversals(&self, account_id: &str, items: &[ReversalItem], actor: &Actor, approved_by: Option<&str>, reason: &str, request_id: Option<&str>) -> R<bool> {
        if actor.kind != "operator" {
            return Err(refusal("operators_only", "Only an Operator can reverse a charge"));
        }
        let Some(approved_by) = approved_by.filter(|a| !a.is_empty()) else {
            return Err(refusal("approval_required", "A reversal needs the Account's approval"));
        };
        let acct = self.account(account_id).await?;
        let mut by_item: IndexMap<String, M> = IndexMap::new();
        for x in items {
            *by_item.entry(x.item.clone()).or_insert(0) += x.amount;
        }
        let (acct, by_item) = (&acct, &by_item);
        let reversed = with_tx(&self.pool, |tx: Tx| async move {
            self.lock_account(&tx, acct).await?;
            for (item, amount) in by_item {
                let charged = tx
                    .one(
                        "select (coalesce(sum(case when t.credit_account_id = a.id then t.amount else 0 end), 0)
                 - coalesce(sum(case when t.debit_account_id = a.id and t.kind = 'reversal' then t.amount else 0 end), 0))::text as net
             from wallet.transfer t join wallet.ledger_account a on a.code = $2 and a.id in (t.credit_account_id, t.debit_account_id)
            where t.account_id = $1",
                        &[Param::from(account_id), Param::from(code::usage(item))],
                    )
                    .await?;
                let net = m(&charged, "net");
                if *amount > net {
                    return Err(refusal_with("reversal_too_large", format!("Only {} was charged for {item}", format_minor(net, 6, "$")), &[("charged", text(&charged, "net"))]));
                }
            }
            let posts = items
                .iter()
                .map(|x| {
                    (
                        Posting {
                            op_key: x.op_id.clone(),
                            ledger: USD.into(),
                            kind: "reversal".into(),
                            item: Some(x.item.clone()),
                            account_id: Some(account_id.into()),
                            debit: code::usage(&x.item),
                            credit: code::wallet(account_id),
                            amount: x.amount,
                            principal_kind: Some(actor.kind.clone()),
                            principal_id: Some(actor.id.clone()),
                            reason: Some(format!("{reason}; approved by {approved_by}")),
                            ..Posting::default()
                        },
                        None,
                        None,
                    )
                })
                .collect();
            let posted = self.post_now(&tx, posts).await?;
            if let Some(request_id) = request_id {
                tx.q(
                    "update wallet.reversal_request set state = 'applied', answered_at = $3 where account_id = $1 and id = $2 and state = 'requested'",
                    &[Param::from(account_id), Param::from(request_id), at(self.now())],
                )
                .await?;
            }
            Ok(posted)
        })
        .await?;
        self.cover_short_slices(account_id).await?;
        Ok(reversed)
    }

    pub(crate) async fn lock_all(&self, tx: &Tx, acct: &AccountInfo) -> R<(M, Vec<(String, M)>)> {
        let account_id = acct.account_id.as_str();
        let (available, _) = self.lock_account(tx, acct).await?;
        let slices = tx.q("select sub_account_id from wallet.balance_row where account_id = $1 and kind = 'slice' order by sub_account_id", &[Param::from(account_id)]).await?;
        for x in &slices {
            let sub = text(x, "sub_account_id");
            tx.touch(LockKind::Slice, &sub)?;
            self.sub(&sub, Some(account_id), Some(tx)).await?;
        }
        let locked: Vec<Row> = tx.q("select sub_account_id, available::text from wallet.balance_row where account_id = $1 and kind = 'slice' order by sub_account_id for update", &[Param::from(account_id)]).await?;
        Ok((available, locked.iter().map(|x| (text(x, "sub_account_id"), m(x, "available"))).collect()))
    }

    pub(crate) async fn refund_cap(&self, tx: &Tx, acct: &AccountInfo, account_id: &str, payment_ref: &str) -> R<RefundCap> {
        let (available, locked) = self.lock_all(tx, acct).await?;
        let deferred = tx.one("select coalesce(sum(slice_amount), 0)::text as t from wallet.deferred_charge where account_id = $1 and applied_at is null", &[Param::from(account_id)]).await?;
        let slice_avail: M = locked.iter().map(|(_, available)| available).sum::<M>() - m(&deferred, "t");
        let unspent = self.promo_numbers(tx, account_id).await?.unspent();
        let pay = tx
            .one(
                "select coalesce(sum(amount) filter (where kind = 'topup'), 0)::text as paid,
            (coalesce(sum(amount) filter (where kind in ('refund-request', 'provider-refund', 'provider-refund-spent')), 0) - coalesce(sum(amount) filter (where kind = 'refund-failed'), 0))::text as refunded
         from wallet.transfer where account_id = $1 and payment_ref = $2",
                &[Param::from(account_id), Param::from(payment_ref)],
            )
            .await?;
        let paid = m(&pay, "paid");
        if paid == 0 {
            return Err(refusal("unknown_payment", format!("No top-up of this Account was paid by {payment_ref}")));
        }
        let cap = (available + slice_avail - unspent).min(paid - m(&pay, "refunded"));
        Ok(RefundCap { available, locked, cap })
    }

    pub async fn refundable_left(&self, account_id: &str, payment_ref: &str) -> R<M> {
        let acct = self.account(account_id).await?;
        let acct = &acct;
        with_tx(&self.pool, |tx: Tx| async move { Ok(self.refund_cap(&tx, acct, account_id, payment_ref).await?.cap.max(0)) }).await
    }
}
