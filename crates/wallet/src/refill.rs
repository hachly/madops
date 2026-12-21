// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::db::Param;
use madops_base::ids::{new_id, uuidv7};
use madops_base::json::{iso_ms, js_cmp};

use crate::db::{Fail, LockKind, R, Tx, at, flag, int, m, opt, pm, text, with_tx};
use crate::ledger::{Posting, USD, code};
use crate::money::M;
use crate::slice::{OPEN, arr};
use crate::wallet::{AccountInfo, CLEAR, Group, Limit, LineSpec, NOT_OWING, RefillResult, SubInfo, Wallet, reclaimable};

#[derive(Clone, Copy, Debug)]
pub enum AtLeast {
    Amount(M),
    Any,
}

#[derive(Clone, Debug)]
pub struct Arrears {
    pub wallet: &'static str,
    pub since: i64,
    pub owed: M,
    pub currency: String,
}

impl Wallet {
    pub async fn expire_due(&self, limit: i64) -> R<i64> {
        let now = self.now();
        let r = self
            .pool
            .query(
                "select id, account_id, sub_account_id from wallet.reservation
        where (state = 'held' and deadline < $1) or (state in ('held', 'unknown') and hold_until < $1)
        order by id limit $2",
                &[at(now), Param::from(limit)],
            )
            .await?;
        let mut n = 0;
        for x in &r {
            let (account_id, sub_account_id, id) = (text(x, "account_id"), text(x, "sub_account_id"), text(x, "id"));
            match self.expire_one(&account_id, &sub_account_id, &id).await {
                Ok(true) => n += 1,
                Ok(false) => {}
                Err(error) => {
                    let _ = self.alert(None, "expiry_failed", Some(&account_id), Some(&sub_account_id), &[("reservation", id.clone()), ("why", error.message())]).await;
                }
            }
        }
        Ok(n)
    }

    pub(crate) async fn expire_one(&self, account_id: &str, sub_account_id: &str, reservation_id: &str) -> R<bool> {
        let info = self.prepared(sub_account_id, Some(account_id)).await?;
        let info = &info;
        with_tx(&self.pool, |tx: Tx| async move {
            let now = self.now();
            tx.touch(LockKind::Operation, reservation_id)?;
            let rows = tx
                .q(
                    "select id, op_id, state, item, price_version, priced_at, slice_amount::text, sub_amount::text, unit_slice::text, unit_sub::text,
                is_batch, members_open, uses_floor, extensions, rebill, rebill_bps, deadline, hold_until
           from wallet.reservation where id = $1 for update skip locked",
                    &[Param::from(reservation_id)],
                )
                .await?;
            let Some(r) = rows.first() else { return Ok(false) };
            let state_was = text(r, "state");
            if !OPEN.contains(&state_was.as_str()) {
                return Ok(false);
            }
            let past_deadline = r.ms("deadline").unwrap_or(0) < now;
            let past_hold = r.ms("hold_until").unwrap_or(0) < now;
            if !past_deadline && !past_hold {
                return Ok(false);
            }
            let id = text(r, "id");
            let is_batch = flag(r, "is_batch");
            let mut release_slice: M = 0;
            let mut release_sub: M = 0;
            let mut members_closed: i64 = 0;
            if past_deadline {
                let cancelled = tx.q("update wallet.permit set status = 'cancelled' where reservation_id = $1 and status = 'queued' returning id", &[Param::from(id.as_str())]).await?;
                members_closed += cancelled.len() as i64;
                if is_batch {
                    release_slice += cancelled.len() as M * m(r, "unit_slice");
                    release_sub += cancelled.len() as M * m(r, "unit_sub");
                } else if !cancelled.is_empty() {
                    release_slice += m(r, "slice_amount");
                    release_sub += m(r, "sub_amount");
                }
            }
            let open = int(r, "members_open") - members_closed;
            let state = if past_hold && open > 0 {
                let unmatched = tx.q("update wallet.permit set status = 'released' where reservation_id = $1 and status = 'attempted' returning id", &[Param::from(id.as_str())]).await?;
                members_closed += unmatched.len() as i64;
                release_slice = m(r, "slice_amount");
                release_sub = m(r, "sub_amount");
                "released_unmatched"
            } else if open == 0 {
                "expired"
            } else {
                "unknown"
            };
            self.lock_sub(&tx, info, false).await?;
            let (a, sub) = (info.account_id.as_str(), info.sub_account_id.as_str());
            let item = text(r, "item");
            let op = format!("expire:{id}:{}", iso_ms(now));
            let mut lines = Vec::new();
            if release_slice > 0 {
                lines.push(LineSpec { ledger: USD.into(), kind: "expire".into(), item: Some(item.clone()), debit: code::held(a, sub), credit: code::slice(a, sub), amount: release_slice, op_id: op.clone() });
            }
            if let Some(ledger) = info.ledger.as_ref().filter(|l| !l.is_empty()) {
                if release_sub > 0 {
                    lines.push(LineSpec { ledger: ledger.clone(), kind: "expire".into(), item: Some(item.clone()), debit: code::cw_held(a, sub), credit: code::cw(a, sub), amount: release_sub, op_id: op.clone() });
                }
            }
            let res = self.apply_groups(&tx, &[Group { lines: lines.clone(), cause: "expire".into(), limit: Limit::None }]).await?;
            if !res.first().is_some_and(|x| x.ok) {
                return Err(Fail::other("wallet: the database refused an expiry"));
            }
            self.write_lines(&tx, a, sub, &lines).await?;
            tx.q(
                "update wallet.reservation set state = $2, slice_amount = slice_amount - $3, sub_amount = sub_amount - $4, members_open = members_open - $5,
                closed_at = case when $2 in ('expired', 'released_unmatched') then $6::timestamptz else closed_at end
          where id = $1",
                &[Param::from(id.as_str()), Param::from(state), pm(release_slice), pm(release_sub), Param::from(members_closed), at(now)],
            )
            .await?;
            Ok(state != state_was || release_slice > 0 || release_sub > 0)
        })
        .await
    }

    async fn chunk_for(&self, info: &SubInfo) -> R<M> {
        let x = self.pool.first("select refill_chunk::text, spend_rate::text, last_spend_at from wallet.balance_row where id = $1", &[Param::from(info.slice_row.as_str())]).await?;
        if let Some(chunk) = x.as_ref().and_then(|x| opt(x, "refill_chunk")).filter(|c| !c.is_empty()) {
            return Ok(crate::money::parse_m(&chunk));
        }
        let mut rate: M = 0;
        if let Some(last) = x.as_ref().and_then(|x| x.ms("last_spend_at")) {
            let dt = ((self.now() - last) as f64 / 1000.0).max(0.0);
            let spend: f64 = x.as_ref().and_then(|x| opt(x, "spend_rate")).and_then(|s| s.parse().ok()).unwrap_or(0.0);
            rate = (spend * (-dt / 60.0).exp()).floor() as M;
        }
        let want = rate * ((self.cfg.refill_seconds * 1000.0).round() as M) / 60_000;
        Ok(if want < self.cfg.refill_min {
            self.cfg.refill_min
        } else if want > self.cfg.refill_max {
            self.cfg.refill_max
        } else {
            want
        })
    }

    pub async fn refill(&self, account_id: &str, sub_account_id: &str, required: Option<M>, at_least: Option<AtLeast>) -> R<RefillResult> {
        let gate = {
            let mut refilling = self.refilling.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            refilling.entry(sub_account_id.to_owned()).or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))).clone()
        };
        let _turn = gate.lock().await;
        self.refill_once(account_id, sub_account_id, required, at_least).await
    }

    async fn refill_once(&self, account_id: &str, sub_account_id: &str, required: Option<M>, at_least: Option<AtLeast>) -> R<RefillResult> {
        let info = self.prepared(sub_account_id, None).await?;
        let acct = self.account(account_id).await?;
        let peek = self.pool.first("select available::text from wallet.balance_row where id = $1", &[Param::from(info.slice_row.as_str())]).await?;
        let seen = peek.map_or(0, |r| m(&r, "available"));
        if let Some(required) = required {
            if seen >= required {
                return Ok(RefillResult { moved: 0, returned: 0, covered: true, paused: false });
            }
        }
        let mut chunk = self.chunk_for(&info).await?;
        if let Some(required) = required {
            if chunk < required - seen {
                chunk = required - seen;
            }
        }
        let share_bps: i64 = if !self.has_own_chunk(&info).await? { self.cfg.max_share_of_account_bps } else { 10_000 };
        let (info, acct) = (&info, &acct);
        with_tx(&self.pool, |tx: Tx| async move {
            let now = self.now();
            let (available, paused) = self.lock_account(&tx, acct).await?;
            if paused {
                return Ok(RefillResult { moved: 0, returned: 0, covered: false, paused: true });
            }
            let mut posts: Vec<(Posting, Option<M>, Option<&str>)> = Vec::new();
            let mut returned: M = 0;
            let target = info.sub_account_id.clone();
            if available < chunk {
                let idle_before = now - self.cfg.idle_ms;
                let candidates = tx
                    .q(
                        &format!(
                            "select sub_account_id from wallet.balance_row b
            where account_id = $1 and kind = 'slice' and sub_account_id <> $2 and available > 0 and (last_spend_at is null or last_spend_at < $3) and {NOT_OWING}
            order by sub_account_id"
                        ),
                        &[Param::from(account_id), Param::from(target.as_str()), at(idle_before)],
                    )
                    .await?;
                let ids: Vec<String> = candidates.iter().map(|c| text(c, "sub_account_id")).collect();
                let below: Vec<String> = ids.iter().filter(|x| js_cmp(x, &target) == std::cmp::Ordering::Less).cloned().collect();
                let above: Vec<String> = ids.iter().filter(|x| js_cmp(x, &target) == std::cmp::Ordering::Greater).cloned().collect();
                returned += self.take_back(&tx, acct, &below, idle_before, &mut posts, false).await?;
                self.lock_sub(&tx, info, true).await?;
                returned += self.take_back(&tx, acct, &above, idle_before, &mut posts, false).await?;
            } else {
                self.lock_sub(&tx, info, true).await?;
            }
            if !posts.is_empty() {
                self.post_now(&tx, posts).await?;
            }
            let sl = tx.one("select available::text from wallet.balance_row where id = $1", &[Param::from(info.slice_row.as_str())]).await?;
            let sl_available = m(&sl, "available");
            let short = match required {
                None => 1,
                Some(required) => required - sl_available,
            };
            if short <= 0 {
                return Ok(RefillResult { moved: 0, returned, covered: true, paused: false });
            }
            let least = match (at_least, required) {
                (None, _) | (_, None) => short,
                (Some(AtLeast::Any), _) => 1,
                (Some(AtLeast::Amount(n)), _) => 1.max(short.min(n - sl_available)),
            };
            let mv = tx
                .q(
                    "with a as (
           select least($2::bigint, available, greatest($3::bigint, available * $4 / 10000)) as mv
             from wallet.balance_row where id = $1)
         select mv::text from a where mv >= $5 and mv > 0",
                    &[Param::from(acct.row.as_str()), pm(chunk.max(short)), pm(short), Param::from(share_bps), pm(least)],
                )
                .await?;
            let amount = mv.first().map_or(0, |r| m(r, "mv"));
            if amount > 0 {
                self.post_now(
                    &tx,
                    vec![(
                        Posting {
                            op_key: format!("refill:{target}:{}", uuidv7(now)),
                            ledger: USD.into(),
                            kind: "refill".into(),
                            account_id: Some(account_id.to_owned()),
                            sub_account_id: Some(target.clone()),
                            debit: code::wallet(account_id),
                            credit: code::slice(account_id, &target),
                            amount,
                            ..Posting::default()
                        },
                        Some(0),
                        None,
                    )],
                )
                .await?;
            }
            Ok(RefillResult { moved: amount, returned, covered: false, paused: false })
        })
        .await
    }

    async fn has_own_chunk(&self, info: &SubInfo) -> R<bool> {
        let r = self.pool.first("select refill_chunk is not null as c from wallet.balance_row where id = $1", &[Param::from(info.slice_row.as_str())]).await?;
        Ok(r.is_some_and(|r| flag(&r, "c")))
    }

    pub(crate) async fn take_back(&self, tx: &Tx, acct: &AccountInfo, sub_ids: &[String], idle_before: i64, posts: &mut Vec<(Posting, Option<M>, Option<&str>)>, owing: bool) -> R<M> {
        if sub_ids.is_empty() {
            return Ok(0);
        }
        for id in sub_ids {
            tx.touch(LockKind::Slice, id)?;
        }
        let got = tx
            .q(
                &format!(
                    "select sub_account_id, available::text from wallet.balance_row b
        where kind = 'slice' and account_id = $1 and sub_account_id = any($2::uuid[]) and available > 0 and (last_spend_at is null or last_spend_at < $3)
          {}
        order by sub_account_id for update of b skip locked",
                    if owing { String::new() } else { format!("and {NOT_OWING}") }
                ),
                &[Param::from(acct.account_id.as_str()), arr(sub_ids), at(idle_before)],
            )
            .await?;
        let mut total: M = 0;
        for g in &got {
            let amount = m(g, "available");
            let sub = text(g, "sub_account_id");
            self.sub(&sub, Some(&acct.account_id), Some(tx)).await?;
            posts.push((
                Posting {
                    op_key: format!("return:{sub}:{}", new_id()),
                    ledger: USD.into(),
                    kind: "return".into(),
                    account_id: Some(acct.account_id.clone()),
                    sub_account_id: Some(sub.clone()),
                    debit: code::slice(&acct.account_id, &sub),
                    credit: code::wallet(&acct.account_id),
                    amount,
                    ..Posting::default()
                },
                Some(0),
                None,
            ));
            total += amount;
        }
        Ok(total)
    }

    pub async fn return_idle(&self, account_id: &str) -> R<M> {
        let acct = self.account(account_id).await?;
        let acct = &acct;
        with_tx(&self.pool, |tx: Tx| async move {
            let idle_before = self.now() - self.cfg.idle_ms;
            self.lock_account(&tx, acct).await?;
            let c = tx
                .q(
                    &format!(
                        "select sub_account_id from wallet.balance_row b where account_id = $1 and kind = 'slice' and available > 0
            and (last_spend_at is null or last_spend_at < $2) and {NOT_OWING} order by sub_account_id"
                    ),
                    &[Param::from(account_id), at(idle_before)],
                )
                .await?;
            let mut posts = Vec::new();
            let ids: Vec<String> = c.iter().map(|x| text(x, "sub_account_id")).collect();
            let total = self.take_back(&tx, acct, &ids, idle_before, &mut posts, false).await?;
            if !posts.is_empty() {
                self.post_now(&tx, posts).await?;
            }
            Ok(total)
        })
        .await
    }

    pub async fn apply_deferred(&self, sub_account_id: &str, account_id: Option<&str>) -> R<i64> {
        let info = self.prepared(sub_account_id, account_id).await?;
        let info = &info;
        with_tx(&self.pool, |tx: Tx| async move {
            self.lock_sub(&tx, info, false).await?;
            let rows = tx
                .q(
                    "select usage_event_id, lines from wallet.deferred_charge where account_id = $1 and sub_account_id = $2 and applied_at is null order by created_at, usage_event_id",
                    &[Param::from(info.account_id.as_str()), Param::from(sub_account_id)],
                )
                .await?;
            let mut n = 0;
            for d in &rows {
                let lines: Vec<LineSpec> = serde_json::from_value(d.value("lines")).map_err(|e| Fail::other(format!("a deferred charge has unreadable lines: {e}")))?;
                let res = self.apply_groups(&tx, &[Group { lines: lines.clone(), cause: "charge".into(), limit: Limit::Inbound }]).await?;
                if !res.first().is_some_and(|x| x.ok) {
                    break;
                }
                self.write_lines(&tx, &info.account_id, sub_account_id, &lines).await?;
                tx.q("update wallet.deferred_charge set applied_at = $2 where usage_event_id = $1", &[Param::from(text(d, "usage_event_id")), at(self.now())]).await?;
                n += 1;
            }
            Ok(n)
        })
        .await
    }

    pub(crate) async fn mark_arrears(&self, tx: &Tx, account_id: &str, sub_account_id: &str, at_ms: i64, kinds: &[&str]) -> R<()> {
        tx.q(
            &format!(
                "insert into wallet.arrears (row_id, account_id, sub_account_id, since)
       select b.id, b.account_id, b.sub_account_id, $3 from wallet.balance_row b
        where b.account_id = $1 and b.sub_account_id = $2 and b.kind = any($4::text[]) and not {CLEAR}
       on conflict (row_id) do nothing"
            ),
            &[Param::from(account_id), Param::from(sub_account_id), at(at_ms), arr(kinds)],
        )
        .await?;
        Ok(())
    }

    pub async fn clear_arrears(&self, tx: Option<&Tx>, place: Option<(&str, &str)>) -> R<()> {
        let sql = format!(
            "delete from wallet.arrears a using wallet.balance_row b
                  where b.id = a.row_id and ($1::uuid is null or (b.account_id = $1 and b.sub_account_id = $2)) and {CLEAR}"
        );
        let args = [Param::from(place.map(|p| p.0)), Param::from(place.map(|p| p.1))];
        match tx {
            Some(tx) => {
                tx.q(&sql, &args).await?;
            }
            None => {
                self.pool.execute(&sql, &args).await?;
            }
        }
        Ok(())
    }

    pub async fn arrears_of(&self, account_id: &str, sub_account_id: &str) -> R<Vec<Arrears>> {
        let r = self
            .pool
            .query(
                &format!(
                    "select b.kind, a.since, b.ledger,
              (case when b.kind = 'slice'
                 then greatest(0, greatest(0, coalesce((select sum(d.slice_amount) from wallet.deferred_charge d
                        where d.account_id = b.account_id and d.sub_account_id = b.sub_account_id and d.applied_at is null), 0) - b.available)
                      - coalesce((select case when r.paused then least(r.available, 0) else r.available + {} end
                                    from wallet.balance_row r where r.account_id = b.account_id and r.kind = 'account'), 0))
                 else greatest(0, -b.available) end)::text as owed
         from wallet.arrears a join wallet.balance_row b on b.id = a.row_id
        where b.account_id = $1 and b.sub_account_id = $2 and not {CLEAR}
        order by a.since, b.kind",
                    reclaimable("b", "$3")
                ),
                &[Param::from(account_id), Param::from(sub_account_id), at(self.now() - self.cfg.idle_ms)],
            )
            .await?;
        Ok(r.iter()
            .map(|x| {
                let kind = text(x, "kind");
                Arrears {
                    wallet: if kind == "sub_wallet" { "sub-account" } else { "account" },
                    since: x.ms("since").unwrap_or(0),
                    owed: m(x, "owed"),
                    currency: if kind == "sub_wallet" { text(x, "ledger").get(account_id.len() + 1..).unwrap_or("").to_owned() } else { USD.to_owned() },
                }
            })
            .collect())
    }
}
