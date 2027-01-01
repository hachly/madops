// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::db::{Param, Row};
use madops_base::error::Error;
use madops_base::ids::uuidv7;
use madops_base::seams::payment_providers::{IDEMPOTENCY_WINDOW_MS, NOTHING_IS_FINAL_MS};
use serde_json::json;

use super::common::{ASK_AGAIN_MS, migrator, text_of};
use super::topups::{ASKED_FROM, HOLDS_NONE, TOPUP_COLUMNS, ask_refund, charge_client_top_up, charge_top_up, top_up_row};
use crate::close::Actor;
use crate::db::{R, at};
use crate::deps::Deps;
use crate::follower::OnError;

async fn alert(deps: &Deps, kind: &str, account_id: &str, sub_account_id: Option<&str>, detail: serde_json::Value) -> R<()> {
    migrator(deps)?
        .execute(
            "insert into wallet.internal_alert (id, kind, account_id, sub_account_id, detail, created_at) values ($1, $2, $3, $4, $5, $6)",
            &[Param::from(uuidv7(deps.now())), Param::from(kind), Param::from(account_id), Param::from(sub_account_id.map(str::to_owned)), Param::from(detail.to_string()), at(deps.now())],
        )
        .await?;
    Ok(())
}

async fn refunds(deps: &Deps, on_error: &OnError, asked_before: i64) -> R<()> {
    let w = deps.service()?;
    for r in w.refunds_to_ask(asked_before, 100).await? {
        if let Err(error) = ask_refund(deps, &w, &r).await {
            on_error(Error::from(error).to_string());
        }
    }
    for r in w.refunds_past_asking(NOTHING_IS_FINAL_MS, 100).await? {
        let why = if r.ask_key.is_none() { "asked before its key was kept" } else { "past the provider idempotency window" };
        alert(deps, "refund_outcome_unknown", &r.account_id, None, json!({ "op": r.op_key, "paymentRef": r.payment_ref, "amount": r.amount.to_string(), "why": why })).await?;
    }
    Ok(())
}

async fn charge(deps: &Deps, on_error: &OnError, r: &Row) {
    let row = top_up_row(r);
    let actor = Actor { kind: text_of(r, "principal_kind"), id: text_of(r, "principal_id") };
    let auto = row.op_key.starts_with("auto:");
    let out = if row.kind == "topup" {
        charge_top_up(deps, &row, &actor, if auto { "Automatic Wallet top-up" } else { "Wallet top-up" }).await
    } else {
        charge_client_top_up(deps, &row, &actor, if auto { "Automatic Sub-account Wallet top-up" } else { "Sub-account Wallet top-up" }).await
    };
    if let Err(error) = out {
        on_error(Error::from(error).to_string());
    }
}

async fn top_ups(deps: &Deps, on_error: &OnError, since: i64, before: i64) -> R<()> {
    let pool = migrator(deps)?;
    let kept = pool
        .query(&format!("select {TOPUP_COLUMNS} from wallet.topup where state = 'charging' and payment_ref is not null order by created_at limit 100"), &[])
        .await?;
    for row in &kept {
        charge(deps, on_error, row).await;
    }
    let due = pool
        .query(
            &format!(
                "select {TOPUP_COLUMNS} from wallet.topup
        where state = 'charging' and op_key not like 'auto:%' and {ASKED_FROM} < $1 and {ASKED_FROM} >= $2
        order by created_at limit 100"
            ),
            &[at(before), at(since)],
        )
        .await?;
    for row in &due {
        charge(deps, on_error, row).await;
    }
    let past = pool
        .query(
            &format!(
                "select {TOPUP_COLUMNS} from wallet.topup t
        where t.state = 'charging' and {ASKED_FROM} < $1
          and not exists (select 1 from wallet.internal_alert a where a.kind = 'topup_outcome_unknown' and a.detail ->> 'op' = t.op_key and (a.detail ->> 'found' is distinct from $2 or t.charge_ref is not null))
        order by t.created_at limit 100"
            ),
            &[at(since), Param::from(HOLDS_NONE)],
        )
        .await?;
    for row in &past {
        charge(deps, on_error, row).await;
    }
    Ok(())
}

pub async fn sweep_pending(deps: &Deps, on_error: &OnError) {
    let now = deps.now();
    let since = now - IDEMPOTENCY_WINDOW_MS;
    let before = now - ASK_AGAIN_MS;
    if let Err(error) = refunds(deps, on_error, before).await {
        on_error(Error::from(error).to_string());
    }
    if let Err(error) = top_ups(deps, on_error, since, before).await {
        on_error(Error::from(error).to_string());
    }
}
