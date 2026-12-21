// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::db::Param;
use madops_base::json::iso_ms;
use regex::Regex;

use crate::close::Actor;
use crate::db::{Fail, LockKind, R, Tx, at, flag, int, m, opt, pm, text, with_tx};
use crate::ledger::{AccountSpec, Posting, Q, USD, code, post};
use crate::money::{M, format_minor, round_down_to_minor};
use crate::wallet::{AccountInfo, REFUND_COLUMNS, RefundRequest, Wallet, dispute_key, dispute_won_key, own_reason, refund_request_of, refusal, refusal_with};

#[derive(Clone, Debug, Default)]
pub struct DisputeAsk {
    pub amount: M,
    pub fee: M,
    pub op_id: String,
    pub payment_ref: String,
    pub won: bool,
    pub refund: bool,
    pub dispute: Option<String>,
}

#[derive(Clone, Copy, Debug)]
struct Held {
    disputable: M,
    disputed: M,
    fee_taken: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct AccountRowState {
    pub account_row: M,
    pub paused: bool,
}

#[derive(Clone, Debug, Default)]
pub struct RefundAnswer {
    pub account_id: String,
    pub amount: M,
    pub op_id: String,
    pub payment_ref: String,
    pub paid: bool,
    pub refund: Option<String>,
    pub provider_refund_id: Option<String>,
}

enum Outcome {
    Same,
    Applied,
}

impl Wallet {
    pub async fn refund_legal(&self, account_id: &str, amount: M, op_id: &str, payment_ref: &str, actor: &Actor, legal_reason: &str, ask_key: Option<&str>, entry_tenant: Option<&serde_json::Value>) -> R<(bool, M)> {
        if actor.kind != "operator" {
            return Err(refusal("operators_only", "Only an Operator can make a refund, and only where the law requires it"));
        }
        if madops_base::shared::js::trim(legal_reason).is_empty() {
            return Err(refusal("legal_reason_required", "A refund needs the legal reason that requires it"));
        }
        let acct = self.account(account_id).await?;
        let acct = &acct;
        with_tx(&self.pool, |tx: Tx| async move {
            let cap = self.refund_cap(&tx, acct, account_id, payment_ref).await?;
            let most = round_down_to_minor(cap.cap, self.cfg.currency_decimals).max(0);
            let asked = tx.q("select account_id, payment_ref, amount::text from wallet.transfer where op_key = $1 and kind = 'refund-request'", &[Param::from(op_id)]).await?;
            if let Some(was) = asked.first() {
                if opt(was, "account_id").as_deref() != Some(account_id) {
                    return Err(refusal("unknown_payment", format!("No top-up of this Account was paid by {payment_ref}")));
                }
                return Ok((false, most));
            }
            if amount > most || amount <= 0 {
                return Err(refusal_with("refund_too_large", format!("At most {} can be refunded", self.format_minor(most)), &[("max", most.to_string())]));
            }
            let mut posts = Vec::new();
            let mut have = cap.available;
            for (sub, available) in &cap.locked {
                if have >= amount {
                    break;
                }
                if *available <= 0 {
                    continue;
                }
                posts.push((
                    Posting {
                        op_key: format!("{op_id}:return:{sub}"),
                        ledger: USD.into(),
                        kind: "return".into(),
                        account_id: Some(account_id.into()),
                        sub_account_id: Some(sub.clone()),
                        debit: code::slice(account_id, sub),
                        credit: code::wallet(account_id),
                        amount: *available,
                        ..Posting::default()
                    },
                    Some(0),
                    None,
                ));
                have += available;
            }
            posts.push((
                Posting {
                    op_key: op_id.into(),
                    ledger: USD.into(),
                    kind: "refund-request".into(),
                    account_id: Some(account_id.into()),
                    debit: code::wallet(account_id),
                    credit: code::REFUNDS_DUE.into(),
                    amount,
                    payment_ref: Some(payment_ref.into()),
                    payment_account: Some("pa_ours".into()),
                    principal_kind: Some(actor.kind.clone()),
                    principal_id: Some(actor.id.clone()),
                    reason: Some(legal_reason.into()),
                    ..Posting::default()
                },
                Some(0),
                None,
            ));
            let posted = self.post_now(&tx, posts).await?;
            if posted {
                tx.q(
                    "insert into wallet.refund_request (op_key, account_id, payment_ref, amount, ask_key, created_at, entry_tenant, entry_owed) values ($1, $2, $3, $4, $5, $6, $7::jsonb, $7::jsonb is not null) on conflict (op_key) do nothing",
                    &[
                        Param::from(op_id),
                        Param::from(account_id),
                        Param::from(payment_ref),
                        pm(amount),
                        Param::from(ask_key.unwrap_or(op_id)),
                        at(self.now()),
                        Param::from(entry_tenant.map(madops_base::json::stringify)),
                    ],
                )
                .await?;
            }
            Ok((posted, most))
        })
        .await
    }

    pub async fn refund_set_aside(&self, op_key: &str) -> R<Option<(M, Option<String>, Option<String>)>> {
        let r = self.pool.first("select payment_ref, amount::text, reason from wallet.transfer where op_key = $1 and kind = 'refund-request'", &[Param::from(op_key)]).await?;
        Ok(r.map(|row| (m(&row, "amount"), opt(&row, "payment_ref"), opt(&row, "reason"))))
    }

    pub async fn refund_request(&self, op_key: &str) -> R<Option<RefundRequest>> {
        let r = self.pool.first(&format!("select {REFUND_COLUMNS} from wallet.refund_request where op_key = $1"), &[Param::from(op_key)]).await?;
        Ok(r.as_ref().map(refund_request_of))
    }

    pub async fn refunds_to_ask(&self, asked_before: i64, since: i64, limit: i64) -> R<Vec<RefundRequest>> {
        let r = self
            .pool
            .query(
                &format!(
                    "select {REFUND_COLUMNS} from wallet.refund_request
        where state = 'requested' and ask_key is not null and (created_at >= $2 or provider_refund_id is not null) and (asked_at is null or asked_at < $1)
        order by created_at limit $3"
                ),
                &[at(asked_before), at(since), Param::from(limit)],
            )
            .await?;
        Ok(r.iter().map(refund_request_of).collect())
    }

    pub async fn refunds_past_asking(&self, since: i64, limit: i64) -> R<Vec<RefundRequest>> {
        let r = self
            .pool
            .query(
                &format!(
                    "update wallet.refund_request set alerted_at = $2
        where op_key in (select op_key from wallet.refund_request
                          where state = 'requested' and alerted_at is null and (ask_key is null or created_at < $1)
                          order by created_at limit $3)
        returning {REFUND_COLUMNS}"
                ),
                &[at(since), at(self.now()), Param::from(limit)],
            )
            .await?;
        Ok(r.iter().map(refund_request_of).collect())
    }

    pub async fn refund_pending(&self, op_key: &str, provider_refund_id: &str) -> R<()> {
        self.pool
            .execute("update wallet.refund_request set provider_refund_id = coalesce(provider_refund_id, $2) where op_key = $1 and state = 'requested'", &[Param::from(op_key), Param::from(provider_refund_id)])
            .await?;
        Ok(())
    }

    pub async fn refund_asked(&self, op_key: &str) -> R<()> {
        self.pool.execute("update wallet.refund_request set asks = asks + 1, asked_at = $2 where op_key = $1", &[Param::from(op_key), at(self.now())]).await?;
        Ok(())
    }

    pub async fn refund_result(&self, o: &RefundAnswer) -> R<&'static str> {
        let acct = self.account(&o.account_id).await?;
        let named: Option<String> = match &o.refund {
            Some(r) => Some(r.clone()),
            None => Regex::new(r"^(.+):(paid|failed)$").ok().and_then(|re| re.captures(&o.op_id).and_then(|c| c.get(1).map(|x| x.as_str().to_owned()))),
        };
        let credited = std::sync::atomic::AtomicBool::new(false);
        let (acct, named_ref, credited_ref) = (&acct, &named, &credited);
        let result = with_tx(&self.pool, |tx: Tx| async move {
            credited_ref.store(false, std::sync::atomic::Ordering::SeqCst);
            self.lock_account(&tx, acct).await?;
            let done = tx.q("select 1 from wallet.transfer where op_key = $1", &[Param::from(o.op_id.as_str())]).await?;
            if !done.is_empty() {
                return Ok(Outcome::Same);
            }
            let found = tx
                .q(
                    &format!(
                        "select {REFUND_COLUMNS} from wallet.refund_request
            where account_id = $1 and payment_ref = $2 and (op_key = $3 or provider_refund_id = $4)
            order by (op_key = $3) desc limit 1 for update"
                    ),
                    &[Param::from(o.account_id.as_str()), Param::from(o.payment_ref.as_str()), Param::from(named_ref.clone()), Param::from(o.provider_refund_id.clone())],
                )
                .await?;
            let Some(r) = found.first().map(refund_request_of) else {
                return Err(refusal_with("no_open_refund", format!("No refund of {} is open for {}", format_minor(o.amount, 6, "$"), o.payment_ref), &[("open", "0".into())]));
            };
            if r.state != "requested" && (r.state == "paid") == o.paid {
                return Ok(Outcome::Same);
            }
            if r.state != "requested" && !(r.state == "paid" && !o.paid) {
                return Err(refusal_with("no_open_refund", format!("The refund {} was already {}", r.op_key, r.state), &[("open", "0".into())]));
            }
            if o.amount != r.amount {
                return Err(refusal_with(
                    "no_open_refund",
                    format!("The refund {} is for {}, not {}", r.op_key, format_minor(r.amount, 6, "$"), format_minor(o.amount, 6, "$")),
                    &[("open", r.amount.to_string())],
                ));
            }
            let base = |kind: &str, debit: String, credit: String| Posting {
                op_key: o.op_id.clone(),
                ledger: USD.into(),
                kind: kind.into(),
                account_id: Some(o.account_id.clone()),
                debit,
                credit,
                amount: o.amount,
                payment_ref: Some(o.payment_ref.clone()),
                ..Posting::default()
            };
            if r.state == "paid" {
                tx.q(
                    "update wallet.refund_request set state = 'failed', provider_refund_id = coalesce(provider_refund_id, $2), answered_at = $3 where op_key = $1",
                    &[Param::from(r.op_key.as_str()), Param::from(o.provider_refund_id.clone()), at(self.now())],
                )
                .await?;
                self.post_now(&tx, vec![(base("refund-failed", code::STRIPE_OURS.into(), code::wallet(&o.account_id)), None, None)]).await?;
                self.alert(
                    Some(&tx),
                    "refund_failed_after_paid",
                    Some(&o.account_id),
                    None,
                    &[
                        ("op", r.op_key.clone()),
                        ("paymentRef", o.payment_ref.clone()),
                        ("amount", o.amount.to_string()),
                        ("refund", o.provider_refund_id.clone().or(r.provider_refund_id.clone()).unwrap_or_default()),
                    ],
                )
                .await?;
                credited_ref.store(true, std::sync::atomic::Ordering::SeqCst);
                return Ok(Outcome::Applied);
            }
            tx.q(
                "update wallet.refund_request set state = $2, provider_refund_id = coalesce(provider_refund_id, $3), answered_at = $4 where op_key = $1",
                &[Param::from(r.op_key.as_str()), Param::from(if o.paid { "paid" } else { "failed" }), Param::from(o.provider_refund_id.clone()), at(self.now())],
            )
            .await?;
            if o.paid {
                post(&tx, &self.accounts, &base("refund-paid", code::REFUNDS_DUE.into(), code::STRIPE_OURS.into()), &iso_ms(self.now())).await?;
                return Ok(Outcome::Applied);
            }
            self.post_now(&tx, vec![(base("refund-failed", code::REFUNDS_DUE.into(), code::wallet(&o.account_id)), None, None)]).await?;
            credited_ref.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(Outcome::Applied)
        })
        .await;
        match result {
            Ok(out) => {
                if credited.load(std::sync::atomic::Ordering::SeqCst) {
                    self.cover_short_slices(&o.account_id).await?;
                }
                Ok(match out {
                    Outcome::Same => "same",
                    Outcome::Applied => "applied",
                })
            }
            Err(error) => {
                if error.refused().is_some() {
                    self.alert(
                        None,
                        "refund_result_unmatched",
                        Some(&o.account_id),
                        None,
                        &[
                            ("paymentRef", o.payment_ref.clone()),
                            ("amount", o.amount.to_string()),
                            ("paid", o.paid.to_string()),
                            ("op", o.op_id.clone()),
                            ("refund", named.clone().or(o.provider_refund_id.clone()).unwrap_or_default()),
                        ],
                    )
                    .await?;
                }
                Err(error)
            }
        }
    }

    async fn disputed_of(&self, tx: &Tx, payment_ref: &str, ledger: &str) -> R<Held> {
        let r = tx
            .one(
                "select coalesce(sum(amount) filter (where kind in ('topup', 'client-topup')), 0)::text as paid,
              (coalesce(sum(amount) filter (where kind in ('refund-request', 'provider-refund', 'provider-refund-spent')), 0) - coalesce(sum(amount) filter (where kind = 'refund-failed'), 0))::text as refunded,
              (coalesce(sum(amount) filter (where kind = 'dispute'), 0) - coalesce(sum(amount) filter (where kind = 'dispute-won'), 0))::text as disputed,
              count(*) filter (where kind = 'dispute-fee')::int as fees
         from wallet.transfer where payment_ref = $1 and ledger = $2",
                &[Param::from(payment_ref), Param::from(ledger)],
            )
            .await?;
        Ok(Held { disputable: m(&r, "paid") - m(&r, "refunded"), disputed: m(&r, "disputed"), fee_taken: int(&r, "fees") > 0 })
    }

    async fn dispute_take(&self, tx: &Tx, held: Held, o: &DisputeAsk, account_id: &str, sub_account_id: Option<&str>) -> R<M> {
        if o.refund {
            return Ok(o.amount.min(held.disputable - held.disputed));
        }
        if o.amount > held.disputable {
            self.alert(Some(tx), "dispute_above_payment", Some(account_id), sub_account_id, &[("paymentRef", o.payment_ref.clone()), ("amount", o.amount.to_string()), ("disputable", held.disputable.to_string())]).await?;
        }
        Ok(o.amount.min(held.disputable) - held.disputed)
    }

    async fn hold_early_win(&self, tx: &Tx, o: &DisputeAsk, ledger: &str, account_id: &str, sub_account_id: Option<&str>) -> R<bool> {
        let ever = tx.q("select 1 from wallet.transfer where payment_ref = $1 and ledger = $2 and kind = 'dispute' limit 1", &[Param::from(o.payment_ref.as_str()), Param::from(ledger)]).await?;
        if !ever.is_empty() || o.amount <= 0 {
            return Ok(false);
        }
        tx.q(
            "insert into wallet.dispute_win_held (op_key, payment_ref, ledger, account_id, sub_account_id, amount, received_at) values ($1, $2, $3, $4, $5, $6, $7) on conflict (op_key) do nothing",
            &[Param::from(o.op_id.as_str()), Param::from(o.payment_ref.as_str()), Param::from(ledger), Param::from(account_id), Param::from(sub_account_id), pm(o.amount), at(self.now())],
        )
        .await?;
        Ok(true)
    }

    async fn early_wins_back(&self, tx: &Tx, account_id: &str, payment_ref: &str, ledger: &str, amount: M) -> R<M> {
        let won = tx
            .q(
                "with w as (update wallet.dispute_win_held set applied_at = $4
                   where account_id = $1 and payment_ref = $2 and ledger = $3 and applied_at is null and op_key not like 'dispute-won:%' returning amount)
       select sum(amount)::text as t from w",
                &[Param::from(account_id), Param::from(payment_ref), Param::from(ledger), at(self.now())],
            )
            .await?;
        Ok(won.first().map_or(0, |r| m(r, "t")).min(amount.max(0)))
    }

    async fn one_dispute(&self, tx: &Tx, dispute: &str, ledger: &str) -> R<(M, M, bool)> {
        let r = tx
            .one(
                "select coalesce((select amount from wallet.transfer where op_key = $1 and ledger = $3), 0)::text as took,
              coalesce((select amount from wallet.transfer where op_key = $2 and ledger = $3), 0)::text as won,
              exists (select 1 from wallet.dispute_win_held where op_key = $2 and ledger = $3) as held",
                &[Param::from(dispute_key(dispute)), Param::from(dispute_won_key(dispute)), Param::from(ledger)],
            )
            .await?;
        Ok((m(&r, "took"), m(&r, "won"), flag(&r, "held")))
    }

    async fn legacy_dispute(&self, tx: &Tx, payment_ref: &str, ledger: &str) -> R<(M, M)> {
        let r = tx
            .one(
                "select coalesce(sum(amount) filter (where kind = 'dispute'), 0)::text as took, coalesce(sum(amount) filter (where kind = 'dispute-won'), 0)::text as won
         from wallet.transfer where payment_ref = $1 and ledger = $2 and kind in ('dispute', 'dispute-won') and reason is null",
                &[Param::from(payment_ref), Param::from(ledger)],
            )
            .await?;
        let took = m(&r, "took");
        Ok((took, took - m(&r, "won")))
    }

    async fn one_dispute_takes(&self, tx: &Tx, o: &DisputeAsk, dispute: &str, held: Held, ledger: &str, account_id: &str, sub_account_id: Option<&str>) -> R<Option<M>> {
        let (took, _, win_held) = self.one_dispute(tx, dispute, ledger).await?;
        if took > 0 {
            return Ok(None);
        }
        if win_held {
            tx.q("update wallet.dispute_win_held set applied_at = coalesce(applied_at, $2) where op_key = $1", &[Param::from(dispute_won_key(dispute)), at(self.now())]).await?;
            return Ok(Some(0));
        }
        let (legacy_took, legacy_holds) = self.legacy_dispute(tx, &o.payment_ref, ledger).await?;
        if legacy_holds > 0 && legacy_took == o.amount {
            return Ok(None);
        }
        if o.amount > held.disputable {
            self.alert(Some(tx), "dispute_above_payment", Some(account_id), sub_account_id, &[("paymentRef", o.payment_ref.clone()), ("amount", o.amount.to_string()), ("disputable", held.disputable.to_string())]).await?;
        }
        Ok(Some(o.amount.min((held.disputable - held.disputed).max(0))))
    }

    async fn one_dispute_won(&self, tx: &Tx, o: &DisputeAsk, dispute: &str, ledger: &str, account_id: &str, sub_account_id: Option<&str>) -> R<Option<(M, bool)>> {
        let (took, won, _) = self.one_dispute(tx, dispute, ledger).await?;
        if took == 0 {
            let (legacy_took, legacy_holds) = self.legacy_dispute(tx, &o.payment_ref, ledger).await?;
            if legacy_holds > 0 && legacy_took == o.amount {
                return Ok(Some((legacy_holds, true)));
            }
            if o.amount > 0 {
                tx.q(
                    "insert into wallet.dispute_win_held (op_key, payment_ref, ledger, account_id, sub_account_id, amount, received_at) values ($1, $2, $3, $4, $5, $6, $7) on conflict (op_key) do nothing",
                    &[Param::from(dispute_won_key(dispute)), Param::from(o.payment_ref.as_str()), Param::from(ledger), Param::from(account_id), Param::from(sub_account_id), pm(o.amount), at(self.now())],
                )
                .await?;
            }
            return Ok(None);
        }
        Ok(Some(((took - won).max(0), false)))
    }

    pub async fn dispute_platform(&self, account_id: &str, o: &DisputeAsk) -> R<AccountRowState> {
        let acct = self.account(account_id).await?;
        if o.won {
            return self.dispute_platform_won(&acct, account_id, o).await;
        }
        let kind = if o.refund { "provider-refund" } else { "dispute" };
        let own: Option<&str> = if o.refund { None } else { o.dispute.as_deref() };
        let acct = &acct;
        with_tx(&self.pool, |tx: Tx| async move {
            let (available, paused) = self.lock_account(&tx, acct).await?;
            let same = AccountRowState { account_row: available, paused };
            if (o.refund || own.is_some()) && !tx.q("select 1 from wallet.transfer where op_key = $1", &[Param::from(o.op_id.as_str())]).await?.is_empty() {
                return Ok(same);
            }
            let slices = tx.q("select sub_account_id from wallet.balance_row where account_id = $1 and kind = 'slice' order by sub_account_id", &[Param::from(account_id)]).await?;
            for x in &slices {
                let sub = text(x, "sub_account_id");
                tx.touch(LockKind::Slice, &sub)?;
                self.sub(&sub, Some(account_id), Some(&tx)).await?;
            }
            let locked = tx
                .q("select sub_account_id, available::text, reserved::text from wallet.balance_row where account_id = $1 and kind = 'slice' order by sub_account_id for update", &[Param::from(account_id)])
                .await?;
            let held = self.disputed_of(&tx, &o.payment_ref, USD).await?;
            let own_takes = match own {
                None => Some(0),
                Some(d) => self.one_dispute_takes(&tx, o, d, held, USD, account_id, None).await?,
            };
            let Some(own_takes) = own_takes else { return Ok(same) };
            let taken = if own.is_none() { self.dispute_take(&tx, held, o, account_id, None).await? } else { own_takes };
            let amount = if o.refund || own.is_some() { taken } else { taken - self.early_wins_back(&tx, account_id, &o.payment_ref, USD, taken).await? };
            let fee_due = own.is_some() || !held.fee_taken;
            let fee_post = || Posting {
                op_key: format!("{}:fee", o.op_id),
                ledger: USD.into(),
                kind: "dispute-fee".into(),
                account_id: Some(account_id.into()),
                debit: code::DISPUTE_FEES.into(),
                credit: code::STRIPE_OURS.into(),
                amount: o.fee,
                payment_ref: Some(o.payment_ref.clone()),
                ..Posting::default()
            };
            if amount <= 0 {
                if (taken > 0 || own.is_some()) && o.fee > 0 && fee_due {
                    self.post_now(&tx, vec![(fee_post(), None, None)]).await?;
                }
                return Ok(same);
            }
            let balance = available + locked.iter().map(|x| m(x, "available") + m(x, "reserved")).sum::<M>();
            let negative = balance - amount < 0;
            let mut posts = Vec::new();
            let mut row = available;
            for x in &locked {
                let av = m(x, "available");
                if av <= 0 {
                    continue;
                }
                if !negative && row - amount >= 0 {
                    break;
                }
                let take = if negative { av } else { av.min(amount - row) };
                let sub = text(x, "sub_account_id");
                posts.push((
                    Posting {
                        op_key: format!("{}:return:{sub}", o.op_id),
                        ledger: USD.into(),
                        kind: "return".into(),
                        account_id: Some(account_id.into()),
                        sub_account_id: Some(sub.clone()),
                        debit: code::slice(account_id, &sub),
                        credit: code::wallet(account_id),
                        amount: take,
                        ..Posting::default()
                    },
                    Some(0),
                    None,
                ));
                row += take;
            }
            if !posts.is_empty() {
                self.post_now(&tx, posts).await?;
            }
            if row - amount < 0 {
                tx.q("update wallet.balance_row set paused = true where id = $1", &[Param::from(acct.row.as_str())]).await?;
            }
            let mut after = vec![(
                Posting {
                    op_key: o.op_id.clone(),
                    ledger: USD.into(),
                    kind: kind.into(),
                    account_id: Some(account_id.into()),
                    debit: code::wallet(account_id),
                    credit: code::STRIPE_OURS.into(),
                    amount,
                    payment_account: Some("pa_ours".into()),
                    payment_ref: Some(o.payment_ref.clone()),
                    reason: own.map(own_reason),
                    ..Posting::default()
                },
                None,
                Some(kind),
            )];
            if o.fee > 0 && fee_due {
                after.push((fee_post(), None, None));
            }
            self.post_now(&tx, after).await?;
            self.stop_auto_recharge(&tx, account_id, None, if o.refund { "was refunded at the payment provider" } else { "was disputed" }).await?;
            Ok(AccountRowState { account_row: row - amount, paused: row - amount < 0 })
        })
        .await
    }

    async fn stop_auto_recharge(&self, tx: &Tx, account_id: &str, sub_account_id: Option<&str>, what: &str) -> R<()> {
        let again = if sub_account_id.is_none() { "once the card on file is replaced in billing" } else { "once the client's card is replaced (wallet.billing-card.set)" };
        tx.q(
            "update wallet.auto_recharge set stopped_for = 'disputed', stopped_reason = $3, stopped_at = $4,
              stopped_card_version = case when $2::uuid is null then null else (select c.version from wallet.billing_card c where c.sub_account_id = $2::uuid and c.account_id = $1) end
        where account_id = $1 and sub_account_id is not distinct from $2::uuid and is_on",
            &[
                Param::from(account_id),
                Param::from(sub_account_id),
                Param::from(format!(
                    "Automatic top-up stopped: a top-up of this Wallet {what} and was taken back, so the card is not charged again on its own. It starts again {again}, or when automatic top-up is saved again."
                )),
                at(self.now()),
            ],
        )
        .await?;
        Ok(())
    }

    async fn dispute_platform_won(&self, acct: &AccountInfo, account_id: &str, o: &DisputeAsk) -> R<AccountRowState> {
        let r = with_tx(&self.pool, |tx: Tx| async move {
            let (available, paused) = self.lock_account(&tx, acct).await?;
            let same = AccountRowState { account_row: available, paused };
            let amount;
            let mut reason: Option<String> = None;
            if let Some(dispute) = o.dispute.as_deref() {
                let Some((back, legacy)) = self.one_dispute_won(&tx, o, dispute, USD, account_id, None).await? else { return Ok(same) };
                amount = back;
                reason = if legacy { None } else { Some(own_reason(dispute)) };
            } else {
                if self.hold_early_win(&tx, o, USD, account_id, None).await? {
                    return Ok(same);
                }
                amount = o.amount.min(self.disputed_of(&tx, &o.payment_ref, USD).await?.disputed);
            }
            if amount > 0 {
                self.post_now(
                    &tx,
                    vec![(
                        Posting {
                            op_key: o.op_id.clone(),
                            ledger: USD.into(),
                            kind: "dispute-won".into(),
                            account_id: Some(account_id.into()),
                            debit: code::STRIPE_OURS.into(),
                            credit: code::wallet(account_id),
                            amount,
                            payment_account: Some("pa_ours".into()),
                            payment_ref: Some(o.payment_ref.clone()),
                            reason,
                            ..Posting::default()
                        },
                        None,
                        Some("dispute"),
                    )],
                )
                .await?;
            }
            let after = tx.one("update wallet.balance_row set paused = paused and available < 0 where id = $1 returning available::text, paused", &[Param::from(acct.row.as_str())]).await?;
            Ok(AccountRowState { account_row: m(&after, "available"), paused: flag(&after, "paused") })
        })
        .await?;
        self.cover_short_slices(account_id).await?;
        Ok(r)
    }

    pub async fn dispute_client(&self, sub_account_id: &str, account_id: Option<&str>, o: &DisputeAsk) -> R<()> {
        let info = self.prepared(sub_account_id, account_id).await?;
        let (Some(sub_row), Some(ledger)) = (info.sub_row.clone(), info.ledger.clone().filter(|l| !l.is_empty())) else {
            return Err(refusal("no_sub_account_wallet", "This Sub-account has no Sub-account Wallet"));
        };
        let a = info.account_id.clone();
        if o.refund {
            self.accounts.ensure(Q::Pool(&self.pool), AccountSpec::new(code::refunded_outside(&a), ledger.clone(), "agency_expense", "agency").of(Some(&a), None)).await?;
        }
        let (info, sub_row, ledger, a) = (&info, &sub_row, &ledger, &a);
        with_tx(&self.pool, |tx: Tx| async move {
            let ledger = ledger.as_str();
            let a = a.as_str();
            tx.touch(LockKind::SubWallet, &info.sub_account_id)?;
            let locked = tx
                .one(
                    "select b.available::text, not exists (select 1 from public.sub_accounts s where s.account_id = b.account_id and s.id = b.sub_account_id and s.purged_at is null) as purged
           from wallet.balance_row b where b.id = $1 for update of b",
                    &[Param::from(sub_row.as_str())],
                )
                .await?;
            let own: Option<&str> = if o.refund { None } else { o.dispute.as_deref() };
            if (o.refund || (own.is_some() && !o.won)) && !tx.q("select 1 from wallet.transfer where op_key = $1", &[Param::from(o.op_id.as_str())]).await?.is_empty() {
                return Ok(());
            }
            if o.won && own.is_none() && self.hold_early_win(&tx, o, ledger, a, Some(sub_account_id)).await? {
                return Ok(());
            }
            let held = self.disputed_of(&tx, &o.payment_ref, ledger).await?;
            let own_won: Option<Option<(M, bool)>> = match own {
                Some(d) if o.won => Some(self.one_dispute_won(&tx, o, d, ledger, a, Some(sub_account_id)).await?),
                _ => None,
            };
            if matches!(own_won, Some(None)) {
                return Ok(());
            }
            let own_amount: Option<M> = match (own, own_won) {
                (None, _) => Some(0),
                (Some(_), Some(Some((amount, _)))) => Some(amount),
                (Some(d), _) => self.one_dispute_takes(&tx, o, d, held, ledger, a, Some(sub_account_id)).await?,
            };
            let Some(own_amount) = own_amount else { return Ok(()) };
            let reason = match (own, own_won) {
                (None, _) | (_, Some(Some((_, true)))) => None,
                (Some(d), _) => Some(own_reason(d)),
            };
            let taken = if own.is_some() {
                if o.won { 0 } else { own_amount }
            } else if o.won {
                0
            } else {
                self.dispute_take(&tx, held, o, a, Some(sub_account_id)).await?
            };
            let refunded = if flag(&locked, "purged") { taken.min(m(&locked, "available").max(0)) } else { taken };
            let amount = if own.is_some() {
                own_amount
            } else if o.won {
                o.amount.min(held.disputed)
            } else if o.refund {
                refunded
            } else {
                taken - self.early_wins_back(&tx, a, &o.payment_ref, ledger, taken).await?
            };
            let spent = if o.refund && !o.won { taken - refunded } else { 0 };
            if spent > 0 {
                self.post_now(
                    &tx,
                    vec![(
                        Posting {
                            op_key: format!("{}:spent", o.op_id),
                            ledger: ledger.into(),
                            kind: "provider-refund-spent".into(),
                            account_id: Some(a.into()),
                            sub_account_id: Some(sub_account_id.into()),
                            debit: code::refunded_outside(a),
                            credit: code::agency_payments(a),
                            amount: spent,
                            payment_account: Some(format!("pa_{a}")),
                            payment_ref: Some(o.payment_ref.clone()),
                            ..Posting::default()
                        },
                        None,
                        None,
                    )],
                )
                .await?;
            }
            if amount <= 0 {
                return Ok(());
            }
            let kind = if o.refund { "provider-refund" } else { "dispute" };
            let p = if o.won {
                Posting {
                    op_key: o.op_id.clone(),
                    ledger: ledger.into(),
                    kind: "dispute-won".into(),
                    account_id: Some(a.into()),
                    sub_account_id: Some(sub_account_id.into()),
                    debit: code::agency_payments(a),
                    credit: code::cw(a, sub_account_id),
                    amount,
                    payment_account: Some(format!("pa_{a}")),
                    payment_ref: Some(o.payment_ref.clone()),
                    reason,
                    ..Posting::default()
                }
            } else {
                Posting {
                    op_key: o.op_id.clone(),
                    ledger: ledger.into(),
                    kind: kind.into(),
                    account_id: Some(a.into()),
                    sub_account_id: Some(sub_account_id.into()),
                    debit: code::cw(a, sub_account_id),
                    credit: code::agency_payments(a),
                    amount,
                    payment_account: Some(format!("pa_{a}")),
                    payment_ref: Some(o.payment_ref.clone()),
                    reason,
                    ..Posting::default()
                }
            };
            self.post_now(&tx, vec![(p, None, Some(if o.won { "dispute" } else { kind }))]).await?;
            if !o.won {
                self.stop_auto_recharge(&tx, a, Some(sub_account_id), if o.refund { "was refunded at the payment provider" } else { "was disputed" }).await?;
            }
            Ok(())
        })
        .await
    }

    pub async fn dispute_by_payment(&self, o: &DisputeAsk) -> R<&'static str> {
        let fund = self
            .pool
            .first("select kind, account_id, sub_account_id from wallet.transfer where payment_ref = $1 and kind in ('topup', 'client-topup') limit 1", &[Param::from(o.payment_ref.as_str())])
            .await?;
        let Some(fund) = fund else {
            self.alert(None, "dispute_unmatched", None, None, &[("paymentRef", o.payment_ref.clone()), ("amount", o.amount.to_string())]).await?;
            return Ok("unmatched");
        };
        let account_id = text(&fund, "account_id");
        if text(&fund, "kind") == "client-topup" {
            if let Some(sub) = opt(&fund, "sub_account_id").filter(|s| !s.is_empty()) {
                self.dispute_client(&sub, Some(&account_id), o).await?;
                return Ok("client");
            }
        }
        self.dispute_platform(&account_id, o).await?;
        Ok("platform")
    }
}

pub fn not_found_refusal(e: &Fail) -> bool {
    e.refused().is_some_and(|r| r.code == "not_found")
}
