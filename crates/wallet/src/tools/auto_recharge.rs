// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use madops_base::context::BusinessEventInput;
use madops_base::db::{Param, Row};
use madops_base::error::{Error, ErrorCode};
use madops_base::outbox::{ActionInput, AppendOptions, append_action};
use madops_base::roles::{allows, role_of_user};
use madops_base::seams::payment_providers::IDEMPOTENCY_WINDOW_MS;
use madops_base::shared::money::format;
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::{ActionClass, RoleAction};
use serde_json::{Map, json};

use super::common::{USD, m_of, migrator, say, sub_name, text_of, utc_month};
use super::topups::{ASKED_FROM, Charged, ClaimInput, Limit, NO_CARD, NO_PAYMENT_ACCOUNT, TOPUP_COLUMNS, TopUpRow, charge_client_top_up, charge_top_up, claim_in, client_top_up_limit, top_up_row};
use super::views::{Stopped, auto_recharge_id, billing_card_version, stop_ended};
use crate::close::Actor;
use crate::db::{Pool, R, Tx, at, with_tx};
use crate::deps::Deps;
use crate::follower::OnError;
use crate::money::M;

const RETRY_MS: [i64; 4] = [60_000, 5 * 60_000, 15 * 60_000, 60 * 60_000];

fn auto() -> Actor {
    Actor { kind: "system".into(), id: "wallet.auto-recharge".into() }
}

#[derive(Clone)]
pub(crate) struct Target {
    pub(crate) account_id: String,
    pub(crate) sub_account_id: Option<String>,
}

struct Setting {
    is_on: bool,
    threshold: M,
    amount: M,
    monthly_limit: M,
    currency: String,
    stopped_for: Option<String>,
    stopped_at: Option<i64>,
    stopped_card_version: Option<String>,
}

fn setting_of(r: &Row) -> Setting {
    Setting {
        is_on: r.bool("is_on") == Some(true),
        threshold: m_of(r, "threshold"),
        amount: m_of(r, "amount"),
        monthly_limit: m_of(r, "monthly_limit"),
        currency: text_of(r, "currency"),
        stopped_for: r.str("stopped_for"),
        stopped_at: r.ms("stopped_at"),
        stopped_card_version: r.str("stopped_card_version"),
    }
}

const STOP_SQL: &str = "update wallet.auto_recharge set stopped_for = $3, stopped_reason = $4, stopped_at = $5, stopped_card_version = $6 where account_id = $1 and id = $2";

fn stop_params(t: &Target, why: &str, reason: &str, at_ms: i64, card: Option<M>) -> Vec<Param> {
    vec![
        Param::from(t.account_id.as_str()),
        Param::from(auto_recharge_id(&t.account_id, t.sub_account_id.as_deref())),
        Param::from(why),
        Param::from(reason),
        at(at_ms),
        Param::from(card.map(|c| c.to_string())),
    ]
}

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

fn next_month_words(at_ms: i64) -> String {
    let month = utc_month(at_ms);
    let (year, n) = month.split_once('-').map_or((0, 1), |(y, m)| (y.parse::<i32>().unwrap_or(0), m.parse::<usize>().unwrap_or(1)));
    let (year, n) = if n >= 12 { (year + 1, 1) } else { (year, n + 1) };
    format!("1 {} {year}", MONTHS[n - 1])
}

pub(crate) struct Notice {
    pub(crate) kind: &'static str,
    pub(crate) title: String,
    pub(crate) body: String,
}

pub(crate) async fn wallet_words(tx: &Tx, t: &Target) -> R<(String, String)> {
    match &t.sub_account_id {
        None => {
            let r = tx.q("select name from accounts where id = $1", &[Param::from(t.account_id.as_str())]).await?;
            let name = r.first().and_then(|row| row.str("name")).unwrap_or_default();
            Ok((format!("{name}'s Wallet"), "Wallet".to_owned()))
        }
        Some(s) => {
            let r = tx.q("select name from sub_accounts where account_id = $1 and id = $2", &[Param::from(t.account_id.as_str()), Param::from(s.as_str())]).await?;
            let name = r.first().and_then(|row| row.str("name")).unwrap_or_default();
            Ok((format!("{name}'s Sub-account Wallet"), "Sub-account Wallet".to_owned()))
        }
    }
}


async fn declined_notice(tx: &Tx, t: &Target, row: &TopUpRow, no_card: bool, reason: &str) -> R<Notice> {
    let (whose, what) = wallet_words(tx, t).await?;
    let amount = format(row.amount, &row.currency);
    let account = t.sub_account_id.is_none();
    let (title, said) = if no_card {
        (format!("Automatic top-up of the {what} did not run: there is no card"), format!("We could not top up {whose} with {amount}: there is no card on file to charge."))
    } else {
        (format!("Automatic top-up of the {what} stopped: the card was declined"), format!("We could not top up {whose} with {amount}. The payment provider said: {}.", reason.trim().trim_end_matches('.')))
    };
    Ok(Notice {
        kind: if account { "wallet.top-up-declined" } else { "wallet.client-top-up-declined" },
        title,
        body: format!("{said} Nothing was charged, and automatic top-up is off until the card is fixed."),
    })
}

async fn limit_notice(tx: &Tx, t: &Target, limit: M, currency: &str, at_ms: i64) -> R<Notice> {
    let (_, what) = wallet_words(tx, t).await?;
    Ok(Notice {
        kind: "wallet.top-up-limit",
        title: format!("Automatic top-up of the {what} reached its monthly limit"),
        body: format!("The limit is {}, so no more are charged until {}. Raise it, or top up by hand.", format(limit, currency), next_month_words(at_ms)),
    })
}

pub(crate) async fn wallet_admins(tx: &Tx, t: &Target, right: RoleAction) -> R<Vec<String>> {
    let found = match &t.sub_account_id {
        None => {
            tx.q(
                "select r.user_id::text as user_id from account_user_roles r join users u on u.account_id = r.account_id and u.id = r.user_id
                  where r.account_id = $1 and u.deactivated_at is null order by r.user_id",
                &[Param::from(t.account_id.as_str())],
            )
            .await?
        }
        Some(s) => {
            tx.q(
                "select r.user_id::text as user_id from sub_account_user_roles r join users u on u.account_id = r.account_id and u.id = r.user_id
                  where r.account_id = $1 and r.sub_account_id = $2 and u.deactivated_at is null order by r.user_id",
                &[Param::from(t.account_id.as_str()), Param::from(s.as_str())],
            )
            .await?
        }
    };
    let mut admins = Vec::new();
    for row in &found {
        let user_id = text_of(row, "user_id");
        let role = role_of_user(&tx.db, t.sub_account_id.as_deref(), &user_id).await?;
        if role.is_some_and(|role| allows(&role, "billing", right)) {
            admins.push(user_id);
        }
    }
    Ok(admins)
}

enum Stop<'a> {
    Declined { row: &'a TopUpRow, no_card: bool, reason: &'a str },
    Limit { limit: M, currency: &'a str, at_ms: i64 },
}

async fn tell_stopped(tx: &Tx, t: &Target, why: &str, stop: &Stop<'_>) -> Result<(), String> {
    let told = with_tx(&Pool::on(tx.db.clone()), |kept: Tx| async move {
        let notice = match stop {
            Stop::Declined { row, no_card, reason } => declined_notice(&kept, t, row, *no_card, reason).await?,
            Stop::Limit { limit, currency, at_ms } => limit_notice(&kept, t, *limit, currency, *at_ms).await?,
        };
        let mut data = Map::new();
        data.insert("stoppedFor".into(), json!(why));
        tell(&kept, t, ("wallet.auto-recharge.stopped", "wallet.auto-recharge"), RoleAction::ManageSettings, data, notice).await
    })
    .await;
    told.map_err(|fail| format!("wallet: automatic top-up stopped ({why}), but telling the Wallet's admins failed: {}", Error::from(fail)))
}

pub(crate) async fn tell(tx: &Tx, t: &Target, (event, by): (&str, &str), right: RoleAction, mut data: Map<String, serde_json::Value>, notice: Notice) -> R<()> {
    let admins = wallet_admins(tx, t, right).await?;
    if admins.is_empty() {
        return Ok(());
    }
    data.insert("subAccountId".into(), json!(t.sub_account_id));
    data.insert("notify".into(), json!({ "userIds": admins, "kind": notice.kind, "title": notice.title, "body": notice.body }));
    let tenant = TenantContext::new(t.account_id.clone(), t.sub_account_id.clone(), Principal::new(PrincipalKind::System, by), 1);
    let action = ActionInput {
        action: event.into(),
        action_class: Some(ActionClass::Irreversible),
        lines: Vec::new(),
        events: vec![BusinessEventInput::new(event, data)],
        reason: Some(notice.title),
        entry_id: None,
        undo_of: None,
        needs: Vec::new(),
    };
    append_action(&tx.db, &tenant, &action, &AppendOptions { tenant_entered: false, continues: None }).await?;
    Ok(())
}

async fn balance_in(tx: &Tx, account_id: &str) -> R<M> {
    let r = tx
        .one(
            "select (coalesce((select sum(available + case when kind = 'slice' then reserved else 0 end) from wallet.balance_row where account_id = $1 and kind in ('account', 'slice')), 0)
             - coalesce((select sum(slice_amount) from wallet.deferred_charge where account_id = $1 and applied_at is null), 0))::text as t",
            &[Param::from(account_id)],
        )
        .await?;
    Ok(m_of(&r, "t"))
}

async fn sub_balance_in(tx: &Tx, account_id: &str, sub_account_id: &str) -> R<Option<M>> {
    let r = tx
        .q("select (available + reserved)::text as t from wallet.balance_row where kind = 'sub_wallet' and account_id = $1 and sub_account_id = $2", &[Param::from(account_id), Param::from(sub_account_id)])
        .await?;
    Ok(r.first().map(|row| m_of(row, "t")))
}

pub struct AutoRecharger {
    deps: Arc<Deps>,
    on_error: OnError,
    retries: Mutex<HashMap<String, (usize, i64)>>,
}

impl AutoRecharger {
    pub fn new(deps: Arc<Deps>, on_error: OnError) -> Arc<Self> {
        Arc::new(Self { deps, on_error, retries: Mutex::new(HashMap::new()) })
    }

    fn retries(&self) -> std::sync::MutexGuard<'_, HashMap<String, (usize, i64)>> {
        self.retries.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    async fn claim_run_in(&self, tx: &Tx, t: &Target) -> R<Option<TopUpRow>> {
        let deps = &self.deps;
        let at_ms = deps.now();
        let account_id = t.account_id.as_str();
        let sub = t.sub_account_id.as_deref();
        let id = auto_recharge_id(account_id, sub);
        tx.q("select pg_advisory_xact_lock(hashtextextended('wallet.auto-recharge:' || $1, 0))", &[Param::from(sub.unwrap_or(account_id))]).await?;
        let found = tx
            .q(
                "select is_on, threshold::text, amount::text, monthly_limit::text, currency, stopped_for, stopped_at, stopped_card_version::text
             from wallet.auto_recharge where account_id = $1 and id = $2 and sub_account_id is not distinct from $3 for update",
                &[Param::from(account_id), Param::from(id.as_str()), Param::from(sub.map(str::to_owned))],
            )
            .await?;
        let Some(setting) = found.first().map(setting_of) else { return Ok(None) };
        if !setting.is_on {
            return Ok(None);
        }
        if setting.stopped_for.is_some() {
            let stopped = Stopped { stopped_for: setting.stopped_for.as_deref(), stopped_at: setting.stopped_at, stopped_card_version: setting.stopped_card_version.as_deref() };
            if !stop_ended(deps, &migrator(deps)?, account_id, sub, stopped, at_ms).await? {
                return Ok(None);
            }
            tx.q(
                "update wallet.auto_recharge set stopped_for = null, stopped_reason = null, stopped_at = null, stopped_card_version = null where account_id = $1 and id = $2",
                &[Param::from(account_id), Param::from(id.as_str())],
            )
            .await?;
        }
        if sub.is_none() {
            let row = tx.q("select paused from wallet.balance_row where account_id = $1 and kind = 'account'", &[Param::from(account_id)]).await?;
            if row.first().and_then(|r| r.bool("paused")) == Some(true) {
                return Ok(None);
            }
        }
        let running = tx
            .q(
                "select id from wallet.topup where account_id = $1 and sub_account_id is not distinct from $2 and op_key like 'auto:%' and state = 'charging' limit 1",
                &[Param::from(account_id), Param::from(sub.map(str::to_owned))],
            )
            .await?;
        if !running.is_empty() {
            return Ok(None);
        }
        let balance = match sub {
            None => Some(balance_in(tx, account_id).await?),
            Some(s) => sub_balance_in(tx, account_id, s).await?,
        };
        match balance {
            None => return Ok(None),
            Some(b) if b >= setting.threshold => return Ok(None),
            Some(_) => {}
        }
        if let Some(s) = sub
            && tx.q("select 1 from public.rebilling_terms($1, $2) where rebill and markup_bps is not null limit 1", &[Param::from(account_id), Param::from(s)]).await?.is_empty()
        {
            return Ok(None);
        }
        let amount = setting.amount;
        let limit = setting.monthly_limit;
        let used = tx
            .one(
                "select coalesce(sum(amount), 0)::text as t from wallet.topup
          where account_id = $1 and sub_account_id is not distinct from $2 and op_key like 'auto:%' and state in ('charging', 'posted') and to_char(day, 'YYYY-MM') = $3",
                &[Param::from(account_id), Param::from(sub.map(str::to_owned)), Param::from(utc_month(at_ms))],
            )
            .await?;
        if m_of(&used, "t") + amount > limit {
            let reason = format!(
                "This month's automatic top-ups have reached the monthly limit of {}, so no more are charged until next month; paid actions stop when the balance runs out. Raise the limit or top up by hand.",
                say(limit, &setting.currency)
            );
            tx.q(STOP_SQL, &stop_params(t, "limit", &reason, at_ms, None)).await?;
            if let Err(said) = tell_stopped(tx, t, "limit", &Stop::Limit { limit, currency: &setting.currency, at_ms }).await {
                (self.on_error)(said);
            }
            return Ok(None);
        }
        let prefix = match sub {
            None => format!("auto:{account_id}:"),
            Some(s) => format!("auto:{account_id}:{s}:"),
        };
        let n = tx.one("select count(*)::text as n from wallet.topup where op_key like $1 || '%' and sub_account_id is not distinct from $2", &[Param::from(prefix.as_str()), Param::from(sub.map(str::to_owned))]).await?;
        let op_key = format!("{prefix}{}", n.str("n").and_then(|n| n.parse::<i64>().ok()).unwrap_or(0) + 1);
        let claimed = match sub {
            None => {
                let tax = amount * M::from(deps.limits().top_up_tax_bps) / 10_000 / 10_000 * 10_000;
                let o = ClaimInput {
                    op_key,
                    account_id: account_id.to_owned(),
                    sub_account_id: None,
                    kind: "topup",
                    amount,
                    tax,
                    currency: USD.to_owned(),
                    liability: "ours",
                    actor: auto(),
                    entry_tenant: None,
                    by_hand: false,
                    another: false,
                };
                claim_in(tx, deps, &o, &Limit { most: deps.limits().top_up_daily, what: "This Account's top-up limit".to_owned(), currency: USD.to_owned() }).await
            }
            Some(s) => {
                let o = ClaimInput {
                    op_key,
                    account_id: account_id.to_owned(),
                    sub_account_id: Some(s.to_owned()),
                    kind: "client-topup",
                    amount,
                    tax: 0,
                    currency: setting.currency.clone(),
                    liability: "account",
                    actor: auto(),
                    entry_tenant: None,
                    by_hand: false,
                    another: false,
                };
                let limit = client_top_up_limit(deps, account_id, s, &setting.currency).await?;
                claim_in(tx, deps, &o, &limit).await
            }
        };
        match claimed {
            Ok(row) => Ok(Some(row)),
            Err(fail) => {
                let Some(error) = fail.tool().filter(|e| e.code == ErrorCode::QuotaExceeded).cloned() else { return Err(fail) };
                let whose = if sub.is_none() { "the Account's daily top-up limit" } else { "the daily limit for client top-ups" };
                let reason = format!("Automatic top-up would pass {whose}, so it waits until tomorrow (UTC). {}", error.message);
                tx.q(STOP_SQL, &stop_params(t, "daily_limit", &reason, at_ms, None)).await?;
                Ok(None)
            }
        }
    }

    async fn claim_run(&self, t: &Target) -> R<Option<TopUpRow>> {
        let pool = migrator(&self.deps)?;
        with_tx(&pool, |tx: Tx| async move { self.claim_run_in(&tx, t).await }).await
    }

    async fn charge(&self, t: &Target, row: &TopUpRow) -> R<()> {
        let deps = &self.deps;
        let pool = migrator(deps)?;
        let card = match &t.sub_account_id {
            None => None,
            Some(s) => Some(billing_card_version(&pool, &t.account_id, s).await?),
        };
        let out = match &t.sub_account_id {
            None => charge_top_up(deps, row, &auto(), "Automatic Wallet top-up").await?,
            Some(_) => charge_client_top_up(deps, row, &auto(), "Automatic Sub-account Wallet top-up").await?,
        };
        self.retries().remove(&row.id);
        let Charged::Refused(refused) = out else { return Ok(()) };
        let no_card = refused.code == NO_CARD || refused.code == NO_PAYMENT_ACCOUNT;
        let why = if no_card { "no_card" } else { "declined" };
        let said = match &t.sub_account_id {
            None => {
                if no_card {
                    "Automatic top-up did not run: there is no card on file to charge. It starts again as soon as a card is added in billing.".to_owned()
                } else {
                    format!("Automatic top-up stopped: the card was declined ({}). Nothing was charged. It starts again as soon as the card is replaced in billing.", refused.reason)
                }
            }
            Some(s) => {
                let name = sub_name(&pool, s).await?;
                if no_card {
                    format!("Automatic top-up of {name}'s Sub-account Wallet did not run: {} Nothing was charged. It starts again as soon as a card is added (wallet.billing-card.set).", refused.reason)
                } else {
                    format!(
                        "Automatic top-up of {name}'s Sub-account Wallet stopped: the card was declined ({}). Nothing was charged. It starts again as soon as the card is replaced (wallet.billing-card.set).",
                        refused.reason
                    )
                }
            }
        };
        let at_ms = deps.now();
        let reason = refused.reason.clone();
        with_tx(&pool, |tx: Tx| {
            let said = said.clone();
            let reason = reason.clone();
            async move {
                let was = tx
                    .q("select stopped_for from wallet.auto_recharge where account_id = $1 and id = $2 for update", &[Param::from(t.account_id.as_str()), Param::from(auto_recharge_id(&t.account_id, t.sub_account_id.as_deref()))])
                    .await?;
                tx.q(STOP_SQL, &stop_params(t, why, &said, at_ms, card)).await?;
                if was.first().and_then(|r| r.str("stopped_for")).as_deref() != Some(why)
                    && let Err(said) = tell_stopped(&tx, t, why, &Stop::Declined { row, no_card, reason: &reason }).await
                {
                    (self.on_error)(said);
                }
                Ok(())
            }
        })
        .await
    }

    async fn run(&self, t: &Target) -> R<()> {
        if let Some(row) = self.claim_run(t).await? {
            self.charge(t, &row).await?;
        }
        Ok(())
    }

    async fn run_all(&self, targets: &[Target]) {
        for t in targets {
            if let Err(error) = self.run(t).await {
                (self.on_error)(Error::from(error).to_string());
            }
        }
    }

    async fn on_for(&self, account_ids: Option<&[String]>) -> R<Vec<Target>> {
        let filter = if account_ids.is_some() { "and account_id = any($1::uuid[])" } else { "" };
        let sql = format!(
            "select account_id, sub_account_id from wallet.auto_recharge where is_on {filter}
          and (sub_account_id is null or tenancy.sub_account_live(account_id, sub_account_id)) order by account_id, sub_account_id nulls first"
        );
        let params: Vec<Param> = account_ids.map(|ids| vec![Param::array(ids)]).unwrap_or_default();
        let r = migrator(&self.deps)?.query(&sql, &params).await?;
        Ok(r.iter().map(|x| Target { account_id: text_of(x, "account_id"), sub_account_id: x.str("sub_account_id") }).collect())
    }

    pub async fn check(&self, account_ids: &[String]) -> R<()> {
        let mut seen = BTreeSet::new();
        let ids: Vec<String> = account_ids.iter().filter(|id| seen.insert(id.as_str())).cloned().collect();
        if !ids.is_empty() {
            let targets = self.on_for(Some(&ids)).await?;
            self.run_all(&targets).await;
        }
        Ok(())
    }

    pub async fn sweep(&self) -> R<()> {
        let at_ms = self.deps.now();
        let stuck = migrator(&self.deps)?
            .query(
                &format!(
                    "select {TOPUP_COLUMNS} from wallet.topup
          where state = 'charging' and op_key like 'auto:%' and {ASKED_FROM} < $1 and {ASKED_FROM} >= $2 order by created_at limit 100"
                ),
                &[at(at_ms - RETRY_MS[0]), at(at_ms - IDEMPOTENCY_WINDOW_MS)],
            )
            .await?;
        for r in &stuck {
            let row = top_up_row(r);
            let due = self.retries().get(&row.id).copied();
            if due.is_some_and(|(_, next)| next > at_ms) {
                continue;
            }
            let t = Target { account_id: row.account_id.clone(), sub_account_id: row.sub_account_id.clone() };
            if let Err(error) = self.charge(&t, &row).await {
                let tries = due.map_or(0, |(tries, _)| tries) + 1;
                self.retries().insert(row.id.clone(), (tries, at_ms + RETRY_MS[tries.min(RETRY_MS.len() - 1)]));
                (self.on_error)(Error::from(error).to_string());
            }
        }
        let targets = self.on_for(None).await?;
        self.run_all(&targets).await;
        Ok(())
    }
}
