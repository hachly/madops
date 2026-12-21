// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{BusinessEventInput, ChangeLine};
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::outbox::{ActionInput, AppendOptions, append_action};
use madops_base::shared::money::format;
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::{ActionClass, RoleAction};
use serde_json::{Map, Value, json};

use super::auto_recharge::{Notice, Target, wallet_admins, wallet_words};
use super::common::{m_of, migrator, text_of};
use crate::db::{Pool, R, Tx, with_tx};
use crate::deps::Deps;
use crate::follower::OnError;
use crate::money::M;

const STATE_KIND: &str = "wallet-low-balance";

struct Watched {
    target: Target,
    id: String,
    level: M,
    currency: String,
}

#[derive(Default)]
struct Told {
    told: bool,
    level: Option<String>,
    version: Option<i64>,
}

async fn balance_of(deps: &Deps, w: &Watched) -> R<Option<M>> {
    match &w.target.sub_account_id {
        None => Ok(Some(deps.service()?.balance_owing(&w.target.account_id).await?.total)),
        Some(s) => {
            let r = migrator(deps)?
                .query(
                    "select available::text from wallet.balance_row where kind = 'sub_wallet' and account_id = $1 and sub_account_id = $2",
                    &[Param::from(w.target.account_id.as_str()), Param::from(s.as_str())],
                )
                .await?;
            Ok(r.first().map(|row| m_of(row, "available")))
        }
    }
}

async fn last_told(pool: &Pool, w: &Watched) -> R<Told> {
    let place = if w.target.sub_account_id.is_some() { "l.sub_account_id = $3" } else { "l.sub_account_id is null" };
    let mut params = vec![Param::from(w.target.account_id.as_str()), Param::from(w.id.as_str())];
    if let Some(s) = &w.target.sub_account_id {
        params.push(Param::from(s.as_str()));
    }
    let r = pool
        .query(
            &format!(
                "select l.after->>'told' as told, l.after->>'level' as level, l.version_after::text as version from activity_log_lines l
                  where l.account_id = $1 and {place} and l.record_kind = '{STATE_KIND}' and l.record_id = $2 order by l.version_after desc limit 1"
            ),
            &params,
        )
        .await?;
    Ok(r.first().map_or_else(Told::default, |row| Told {
        told: row.str("told").as_deref() == Some("true"),
        level: row.str("level"),
        version: row.str("version").and_then(|v| v.parse().ok()),
    }))
}

fn told_at_level(told: &Told, level: M) -> bool {
    told.told && told.level.as_deref() == Some(level.to_string().as_str())
}

async fn low_notice(tx: &Tx, w: &Watched, balance: M) -> R<Notice> {
    let (whose, _) = wallet_words(tx, &w.target).await?;
    Ok(Notice { kind: "wallet.low", title: format!("{whose} is below its alert level"), body: format!("It holds {}", format(balance, &w.currency)) })
}

async fn write(tx: &Tx, w: &Watched, before: &Told, below: bool, balance: M) -> R<()> {
    let state = |told: bool, level: Option<String>| -> Map<String, Value> {
        let mut out = Map::new();
        out.insert("told".into(), json!(told));
        out.insert("level".into(), json!(level));
        out
    };
    let line = ChangeLine::new(
        STATE_KIND,
        w.id.as_str(),
        before.version.map(|_| state(before.told, before.level.clone())),
        Some(state(below, Some(w.level.to_string()))),
        before.version,
        before.version.unwrap_or(0) + 1,
    );
    let mut events = Vec::new();
    let (action, reason) = if below {
        let admins = wallet_admins(tx, &w.target, RoleAction::Create).await?;
        if admins.is_empty() {
            return Ok(());
        }
        let notice = low_notice(tx, w, balance).await?;
        let mut data = Map::new();
        data.insert("subAccountId".into(), json!(w.target.sub_account_id));
        data.insert("level".into(), json!({ "amountMicros": w.level.to_string(), "currency": w.currency }));
        data.insert("notify".into(), json!({ "userIds": admins, "kind": notice.kind, "title": notice.title, "body": notice.body }));
        events.push(BusinessEventInput::new("wallet.balance.low", data));
        ("wallet.balance.low", notice.title)
    } else {
        let (whose, _) = wallet_words(tx, &w.target).await?;
        ("wallet.balance.recovered", format!("{whose} is back at or above its alert level"))
    };
    let tenant = TenantContext::new(w.target.account_id.clone(), w.target.sub_account_id.clone(), Principal::new(PrincipalKind::System, "wallet.alerts"), 1);
    let input = ActionInput {
        action: action.into(),
        action_class: Some(ActionClass::Irreversible),
        lines: vec![line],
        events,
        reason: Some(reason),
        entry_id: None,
        undo_of: None,
        needs: Vec::new(),
    };
    append_action(&tx.db, &tenant, &input, &AppendOptions { tenant_entered: false, continues: None }).await?;
    Ok(())
}

async fn judge(deps: &Deps, w: &Watched) -> R<()> {
    let Some(balance) = balance_of(deps, w).await? else { return Ok(()) };
    let below = balance < w.level;
    let pool = migrator(deps)?;
    let acts = |told: &Told| if below { !told_at_level(told, w.level) } else { told.told };
    if !acts(&last_told(&pool, w).await?) {
        return Ok(());
    }
    with_tx(&pool, |tx: Tx| async move {
        let held = tx
            .q("select 1 from wallet.alert_setting where account_id = $1 and id = $2 and level = $3 for update", &[Param::from(w.target.account_id.as_str()), Param::from(w.id.as_str()), Param::from(w.level.to_string())])
            .await?;
        if held.is_empty() {
            return Ok(());
        }
        let now = last_told(&Pool::on(tx.db.clone()), w).await?;
        if !acts(&now) {
            return Ok(());
        }
        write(&tx, w, &now, below, balance).await
    })
    .await
}

pub async fn check(deps: &Deps, account_ids: Option<&[String]>, on_error: &OnError) -> R<()> {
    let filter = if account_ids.is_some() { "and s.account_id = any($1::uuid[])" } else { "" };
    let sql = format!(
        "select s.account_id::text as account_id, s.sub_account_id::text as sub_account_id, s.id::text as id, s.level::text as level, s.currency
           from wallet.alert_setting s
          where s.level is not null {filter}
            and not exists (select 1 from wallet.auto_recharge a where a.account_id = s.account_id and a.sub_account_id is not distinct from s.sub_account_id and a.is_on)
            and (s.sub_account_id is null or tenancy.sub_account_live(s.account_id, s.sub_account_id))
          order by s.account_id, s.sub_account_id nulls first"
    );
    let params: Vec<Param> = account_ids.map(|ids| vec![Param::array(ids)]).unwrap_or_default();
    let found = migrator(deps)?.query(&sql, &params).await?;
    for r in &found {
        let w = Watched {
            target: Target { account_id: text_of(r, "account_id"), sub_account_id: r.str("sub_account_id") },
            id: text_of(r, "id"),
            level: m_of(r, "level"),
            currency: text_of(r, "currency"),
        };
        if let Err(fail) = judge(deps, &w).await {
            on_error(Error::from(fail).to_string());
        }
    }
    Ok(())
}
