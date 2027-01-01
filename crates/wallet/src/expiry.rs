// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use chrono::{DateTime, Months};
use madops_base::kit::usage::USAGE_RECORDED;
use madops_base::kit::wallet_page;
use madops_base::context::{CallResult, ChangeLine};
use madops_base::db::Param;
use madops_base::outbox::{ActionInput, AppendOptions, TOKEN_USAGE_RECORDED, append_action};
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::runtime::CallOptions;
use madops_base::seams::declared::billing::PlanStandingRead;
use madops_base::tool::{ActionClass, Surface};
use madops_base::shared::money::format;
use serde_json::{Map, Value, json};

use crate::close::PromoNumbers;
use crate::db::{R, Tx, m, text, with_tx};
use crate::deps::Deps;
use crate::follower::{RETENTION_MS, USAGE_CONSUMER};
use crate::ledger::{AccountSpec, Posting, USD, code};
use crate::money::M;
use crate::wallet::Wallet;

const DAY_MS: i64 = 86_400_000;
const TERMS_FROM: i64 = 1_798_243_200_000;
const PAID_MONTHS: u32 = 12;
const PROMO_DAYS: i64 = 90;
const NOTICE_DAYS: i64 = 30;
const WARN_DAYS: [i64; 3] = [60, 30, 7];
const LATE_DAYS: i64 = 3;
const LEAST: M = 1_000_000;
const STATE_KIND: &str = "wallet-expiry";

const LAST_ACTIVITY: &str = "select greatest(
      (select max(t.created_at) from wallet.transfer t join wallet.ledger_account c on c.id = t.credit_account_id where c.code = $2 and t.kind = 'topup'),
      (select max(u.happened_at) from wallet.usage_event u
        where u.account_id = $1 and u.sub_account_id in (select b.sub_account_id from wallet.balance_row b where b.account_id = $1 and b.kind = 'slice')
          and u.direction = 'outbound' and u.outcome in ('settled', 'charged', 'charged_late', 'deferred') and u.item !~ '[.](month|in)([.]|$)')) as at";

fn expires_after(start: i64) -> i64 {
    DateTime::from_timestamp_millis(start).and_then(|d| d.checked_add_months(Months::new(PAID_MONTHS))).map_or(i64::MAX, |d| d.timestamp_millis())
}

fn day_words(ms: i64) -> String {
    DateTime::from_timestamp_millis(ms).map(|d| d.format("%-d %B %Y").to_string()).unwrap_or_default()
}

#[derive(Clone)]
struct Told {
    start: i64,
    due: i64,
    stage: i64,
    amount: M,
    missed: Vec<String>,
}

fn state_of(told: &Told) -> Map<String, Value> {
    Map::from_iter([
        ("start".to_owned(), json!(told.start)),
        ("due".to_owned(), json!(told.due)),
        ("stage".to_owned(), json!(told.stage)),
        ("amountMicros".to_owned(), json!(told.amount.to_string())),
        ("missed".to_owned(), json!(told.missed)),
    ])
}

impl Wallet {
    async fn last_activity(&self, account_id: &str) -> R<i64> {
        let r = self.pool.first(LAST_ACTIVITY, &[Param::from(account_id), Param::from(code::wallet(account_id))]).await?;
        Ok(r.and_then(|r| r.ms("at")).unwrap_or(0))
    }

    async fn slices(&self, tx: &Tx, account_id: &str) -> R<Vec<String>> {
        let rows = tx.q("select sub_account_id from wallet.balance_row where account_id = $1 and kind = 'slice' order by sub_account_id", &[Param::from(account_id)]).await?;
        Ok(rows.iter().map(|r| text(r, "sub_account_id")).collect())
    }

    async fn kept(&self, tx: &Tx, account_id: &str) -> R<bool> {
        let kept = tx
            .one(
                "select exists (select 1 from wallet.auto_recharge where account_id = $1 and sub_account_id is null and is_on)
                     or exists (select 1 from wallet.refund_request where account_id = $1 and state = 'requested') as kept",
                &[Param::from(account_id)],
            )
            .await?;
        Ok(kept.bool("kept") != Some(false))
    }

    async fn expire_promo(&self, account_id: &str) -> R<M> {
        let now = self.now();
        let past = |p: &PromoNumbers| -> M { p.lots.iter().filter(|lot| lot.at.max(TERMS_FROM) + PROMO_DAYS * DAY_MS <= now).map(|lot| lot.left).sum() };
        if with_tx(&self.pool, |tx: Tx| async move { Ok(past(&self.promo_numbers(&tx, account_id).await?)) }).await? == 0 {
            return Ok(0);
        }
        let acct = self.account(account_id).await?;
        let acct = &acct;
        with_tx(&self.pool, |tx: Tx| async move {
            self.lock_all(&tx, acct).await?;
            if self.kept(&tx, account_id).await? || usage_waits(&tx, account_id).await? {
                return Ok(0);
            }
            let mut posts = Vec::new();
            let subs = self.slices(&tx, account_id).await?;
            self.take_back(&tx, acct, &subs, now - self.cfg.idle_ms, &mut posts, false).await?;
            self.post_now(&tx, posts).await?;
            let p = self.promo_use(&tx, acct).await?;
            let held = tx
                .one(
                    "select ((select coalesce(sum(reserved), 0) from wallet.balance_row where account_id = $1 and kind = 'slice')
                           + (select coalesce(sum(slice_amount), 0) from wallet.deferred_charge where account_id = $1 and applied_at is null))::text as held",
                    &[Param::from(account_id)],
                )
                .await?;
            let amount = (past(&p) - m(&held, "held")).min(self.lock_account(&tx, acct).await?.0);
            if amount <= 0 {
                return Ok(0);
            }
            self.post_write_off(&tx, account_id, amount, &format!("expired:{account_id}:{}", p.written_off)).await?;
            log(&tx, account_id, "wallet.promotional.expired", vec![ChangeLine::new("wallet-promo-writeoff", account_id, None, Some(amount_line(amount)), None, 1)], format!("{} of promotional credit expired", format(amount, USD))).await?;
            Ok(amount)
        })
        .await
    }

    async fn expire_paid(&self, plans: &dyn PlanStandingRead, account_id: &str, told: &Told, version: Option<i64>) -> R<M> {
        self.accounts.ensure_many(self.q(), &[AccountSpec::new(code::EXPIRED_BALANCE, USD, "expired_balance", "ours")], &[]).await?;
        let acct = self.account(account_id).await?;
        let acct = &acct;
        let now = self.now();
        with_tx(&self.pool, |tx: Tx| async move {
            self.lock_account(&tx, acct).await?;
            let last = tx.one(LAST_ACTIVITY, &[Param::from(account_id), Param::from(code::wallet(account_id))]).await?;
            if last.ms("at").unwrap_or(0) > told.start || self.kept(&tx, account_id).await? || plans.standing(account_id, &tx.db).await?.paid {
                return Ok(0);
            }
            let mut posts = Vec::new();
            let subs = self.slices(&tx, account_id).await?;
            self.take_back(&tx, acct, &subs, now + 1, &mut posts, false).await?;
            self.post_now(&tx, posts).await?;
            let (available, _) = self.lock_account(&tx, acct).await?;
            let amount = told.amount.min(available - self.promo_numbers(&tx, account_id).await?.unspent());
            if amount <= 0 {
                return Ok(0);
            }
            self.post_now(
                &tx,
                vec![(
                    Posting {
                        op_key: format!("balance-expired:{account_id}:{}", version.unwrap_or(0)),
                        ledger: USD.into(),
                        kind: "balance-expired".into(),
                        account_id: Some(account_id.into()),
                        debit: code::wallet(account_id),
                        credit: code::EXPIRED_BALANCE.into(),
                        amount,
                        ..Posting::default()
                    },
                    Some(0),
                    None,
                )],
            )
            .await?;
            let lines = vec![ChangeLine::new("wallet-balance-expired", account_id, None, Some(amount_line(amount)), None, 1), state_line(account_id, (Some(told), version), &Told { due: 0, ..told.clone() })];
            log(&tx, account_id, "wallet.balance.expired", lines, format!("{} expired after {PAID_MONTHS} months without Wallet activity", format(amount, USD))).await?;
            Ok(amount)
        })
        .await
    }
}

async fn usage_waits(tx: &Tx, account_id: &str) -> R<bool> {
    let waits = tx
        .q(
            "select 1 from outbox_events e
              where e.created_at >= now() - make_interval(secs => $2::double precision / 1000) and e.kind = 'business' and e.event_type in ($3, $4) and e.account_id = $1
                and not exists (select 1 from outbox_receipts r where r.consumer = $5 and r.event_id = e.event_id) limit 1",
            &[Param::from(account_id), Param::from(RETENTION_MS), Param::from(USAGE_RECORDED), Param::from(TOKEN_USAGE_RECORDED), Param::from(USAGE_CONSUMER)],
        )
        .await?;
    Ok(!waits.is_empty())
}

fn amount_line(amount: M) -> Map<String, Value> {
    Map::from_iter([("amountMicros".to_owned(), json!(amount.to_string())), ("currency".to_owned(), json!(USD))])
}

async fn log(tx: &Tx, account_id: &str, action: &str, lines: Vec<ChangeLine>, reason: String) -> R<()> {
    let tenant = TenantContext::new(account_id, None, Principal::new(PrincipalKind::System, "wallet.expiry"), 1);
    let input = ActionInput { action: action.into(), action_class: Some(ActionClass::Irreversible), lines, events: Vec::new(), reason: Some(reason), entry_id: None, undo_of: None, needs: Vec::new() };
    append_action(&tx.db, &tenant, &input, &AppendOptions { tenant_entered: false, continues: None }).await?;
    Ok(())
}

fn state_line(account_id: &str, (was, version): (Option<&Told>, Option<i64>), told: &Told) -> ChangeLine {
    ChangeLine::new(STATE_KIND, account_id, was.map(state_of), Some(state_of(told)), version, version.unwrap_or(0) + 1)
}

async fn last_told(w: &Wallet, account_id: &str) -> R<(Option<Told>, Option<i64>)> {
    let r = w
        .pool
        .first(
            &format!("select l.after, l.version_after::text as version from activity_log_lines l where l.account_id = $1 and l.sub_account_id is null and l.record_kind = '{STATE_KIND}' and l.record_id = $1 order by l.version_after desc limit 1"),
            &[Param::from(account_id)],
        )
        .await?;
    let Some(r) = r else { return Ok((None, None)) };
    let after = r.value("after");
    let get = |k: &str| after[k].as_i64();
    let amount = after["amountMicros"].as_str().and_then(|a| a.parse().ok()).unwrap_or(0);
    let missed = after["missed"].as_array().into_iter().flatten().filter_map(|id| id.as_str().map(str::to_owned)).collect();
    let told = get("start").zip(get("due")).zip(get("stage")).map(|((start, due), stage)| Told { start, due, stage, amount, missed });
    Ok((told, r.str("version").and_then(|v| v.parse().ok())))
}

async fn warn(deps: &Deps, w: &Wallet, account_id: &str, amount: M, mut told: Told, before: (Option<&Told>, Option<i64>)) -> R<()> {
    let owners = w
        .pool
        .query(
            "select u.id::text as id from account_user_roles r join users u on u.account_id = r.account_id and u.id = r.user_id
              where r.account_id = $1 and r.built_in = 'owner' and u.deactivated_at is null order by u.id",
            &[Param::from(account_id)],
        )
        .await?;
    let day = day_words(told.due);
    let body = format!(
        "Your Account is not on a paid Plan and its Wallet has had no activity for a long time. The unused balance of {} expires on {day}. Expired balance cannot be restored or refunded.\n\nTo keep it, before that day top up, use the Wallet for a text, call, email or AI, or move to a paid Plan. Phone number rent and messages you receive do not count.",
        format(amount, USD)
    );
    let mut sent = false;
    let mut failed = None;
    let only = std::mem::take(&mut told.missed);
    for owner in &owners {
        let id = text(owner, "id");
        if !only.is_empty() && !only.contains(&id) {
            continue;
        }
        let mut call = CallOptions::new(TenantContext::new(account_id, None, Principal::new(PrincipalKind::System, "due-events"), 1), Surface::Workflow);
        call.operation_id = Some(json!(format!("wallet-expiry-{}-{id}", w.now().div_euclid(DAY_MS))));
        let input = json!({ "to": { "userId": id }, "subject": format!("Your Wallet balance expires on {day}"), "text": body, "purpose": "informational:warning", "action": { "label": "Open the Wallet", "page": wallet_page(None) } });
        match deps.platform()?.runtime().run("account-emails.send", input, call).await {
            CallResult::Ok { data, .. } => sent |= data["outcome"] == "sent",
            CallResult::Err(error) => {
                told.missed.push(id);
                failed = Some(error);
            }
        }
    }
    if sent {
        let line = state_line(account_id, before, &told);
        let (line, reason) = (&line, &format!("Owners were told that the unused balance expires on {day}"));
        with_tx(&w.pool, |tx: Tx| async move { log(&tx, account_id, "wallet.balance.expiring", vec![line.clone()], reason.clone()).await }).await?;
    }
    failed.map_or(Ok(()), |error| Err(error.into()))
}

async fn judge(deps: &Deps, w: &Wallet, account_id: &str) -> R<()> {
    w.expire_promo(account_id).await?;
    let Some(plans) = deps.plan_standing() else { return Ok(()) };
    let plan = plans.standing(account_id, &w.pool.db().await?).await?;
    if plan.paid {
        return Ok(());
    }
    let now = w.now();
    let start = w.last_activity(account_id).await?.max(plan.ended_at.unwrap_or(0)).max(TERMS_FROM);
    let expires = expires_after(start);
    if now < expires - WARN_DAYS[0] * DAY_MS {
        return Ok(());
    }
    let b = w.balance_owing(account_id).await?;
    let amount = b.total - w.promotional(account_id).await?.0;
    if amount < LEAST || b.reserved != 0 || b.owed != 0 || b.short != 0 || b.paused {
        return Ok(());
    }
    let (was, version) = last_told(w, account_id).await?;
    let before = (was.as_ref(), version);
    let told = was.clone().filter(|t| t.start == start && now < t.due + LATE_DAYS * DAY_MS && amount <= t.amount);
    let Some(told) = told else {
        let soonest = now + (NOTICE_DAYS + 1) * DAY_MS;
        let first = Told { start, due: expires.max(soonest), stage: WARN_DAYS[usize::from(expires <= soonest)], amount, missed: Vec::new() };
        return warn(deps, w, account_id, amount, first, before).await;
    };
    if now >= told.due {
        w.expire_paid(plans.as_ref(), account_id, &told, version).await?;
        return Ok(());
    }
    let stage = WARN_DAYS.into_iter().filter(|days| told.due - now <= days * DAY_MS).min();
    match stage {
        Some(stage) if stage < told.stage => warn(deps, w, account_id, amount, Told { stage, missed: Vec::new(), ..told }, before).await,
        _ if !told.missed.is_empty() => warn(deps, w, account_id, amount, told, before).await,
        _ => Ok(()),
    }
}

pub async fn run(deps: &Deps) -> R<()> {
    let mut last = deps.expired_on.lock().await;
    let today = deps.now().div_euclid(DAY_MS);
    if *last == Some(today) || deps.plan_standing().is_none() {
        return Ok(());
    }
    let w = &*deps.service()?;
    let accounts = w
        .pool
        .query(
            "select b.account_id from wallet.balance_row b join accounts a on a.id = b.account_id
              where b.kind = 'account' and a.kind <> 'install' and a.closed_at is null and a.purged_at is null
                and not exists (select 1 from wallet.auto_recharge r where r.account_id = b.account_id and r.sub_account_id is null and r.is_on)
                and not exists (select 1 from wallet.refund_request q where q.account_id = b.account_id and q.state = 'requested')
              order by b.account_id",
            &[],
        )
        .await?;
    for row in &accounts {
        let id = text(row, "account_id");
        if let Err(error) = judge(deps, w, &id).await {
            w.alert(None, "wallet_expiry_failed", Some(&id), None, &[("why", error.message())]).await?;
        }
    }
    *last = Some(today);
    Ok(())
}
