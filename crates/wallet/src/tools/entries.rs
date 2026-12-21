// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::ChangeLine;
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::ids::uuidv7;
use madops_base::tenant::{Principal, TenantContext};
use serde_json::{Value, json};

use super::common::{m_of, migrator, text_of};
use super::topups::{TOPUP_COLUMNS, entry_logged, refund_entry_id, refund_line, top_up_entry_id, top_up_line, top_up_row};
use crate::db::{R, at};
use crate::deps::Deps;
use crate::follower::OnError;

const SETTLE_MS: i64 = 2 * 60_000;
const HOURLY_AFTER_MS: i64 = 60 * 60_000;

struct Owed {
    table: &'static str,
    key_column: &'static str,
    key: String,
    op: String,
    account_id: String,
    sub_account_id: Option<String>,
    at: i64,
    tenant: Value,
    tool: &'static str,
    entry_id: String,
    line: ChangeLine,
    alert: &'static str,
}

fn tool_of(kind: &str) -> &'static str {
    if kind == "client-topup" { "wallet.client-topups.create" } else { "wallet.topups.create" }
}

async fn owed(deps: &Deps, settled: i64, now: i64) -> R<Vec<Owed>> {
    let pool = migrator(deps)?;
    let top_ups = pool
        .query(
            &format!(
                "select {TOPUP_COLUMNS}, entry_tenant from wallet.topup
      where entry_owed and posted_at <= $1 and (entry_retry_at is null or entry_retry_at <= $2) order by posted_at limit 100"
            ),
            &[at(settled), at(now)],
        )
        .await?;
    let refunds = pool
        .query(
            "select r.op_key, r.account_id, r.payment_ref, r.amount::text as amount, r.state, r.created_at, r.entry_tenant, t.reason
       from wallet.refund_request r join wallet.transfer t on t.op_key = r.op_key
      where r.entry_owed and r.created_at <= $1 and (r.entry_retry_at is null or r.entry_retry_at <= $2) order by r.created_at limit 100",
            &[at(settled), at(now)],
        )
        .await?;
    let mut out = Vec::new();
    for r in &top_ups {
        let row = top_up_row(r);
        out.push(Owed {
            table: "wallet.topup",
            key_column: "id",
            key: row.id.clone(),
            op: row.op_key.clone(),
            account_id: row.account_id.clone(),
            sub_account_id: row.sub_account_id.clone(),
            at: row.posted_at.unwrap_or(now),
            tenant: r.value("entry_tenant"),
            tool: tool_of(&row.kind),
            entry_id: top_up_entry_id(&row.id),
            line: top_up_line(&row),
            alert: "topup_entry_unlogged",
        });
    }
    for r in &refunds {
        let op_key = text_of(r, "op_key");
        out.push(Owed {
            table: "wallet.refund_request",
            key_column: "op_key",
            key: op_key.clone(),
            op: op_key.clone(),
            account_id: text_of(r, "account_id"),
            sub_account_id: None,
            at: r.ms("created_at").unwrap_or(0),
            tenant: r.value("entry_tenant"),
            tool: "wallet.refunds.legal",
            entry_id: refund_entry_id(&op_key),
            line: refund_line(&op_key, m_of(r, "amount"), &text_of(r, "payment_ref"), &r.str("reason").unwrap_or_default(), &text_of(r, "state")),
            alert: "refund_entry_unlogged",
        });
    }
    Ok(out)
}

async fn log_owed(deps: &Deps, o: &Owed) -> R<()> {
    if !entry_logged(deps, &o.account_id, &o.entry_id).await? {
        let sub = o.tenant.get("subAccountId").and_then(Value::as_str).map(str::to_owned);
        let principal: Principal = serde_json::from_value(o.tenant.get("principal").cloned().unwrap_or(Value::Null))?;
        let tenant = TenantContext::new(o.account_id.clone(), sub, principal, 1);
        deps.platform()?.runtime().log_standing(&tenant, o.tool, &o.entry_id, o.line.clone(), vec![]).await?;
    }
    migrator(deps)?.execute(&format!("update {} set entry_owed = false where {} = $1", o.table, o.key_column), &[Param::from(o.key.as_str())]).await?;
    Ok(())
}

pub async fn sweep_entries(deps: &Deps, on_error: &OnError) -> R<()> {
    let now = deps.now();
    for o in owed(deps, now - SETTLE_MS, now).await? {
        let Err(error) = log_owed(deps, &o).await else { continue };
        let error = Error::from(error);
        on_error(error.to_string());
        if now - o.at > HOURLY_AFTER_MS {
            let pool = migrator(deps)?;
            let detail = json!({ "op": o.op, "why": format!("Error: {error}").chars().take(500).collect::<String>() });
            pool.execute(
                "insert into wallet.internal_alert (id, kind, account_id, sub_account_id, detail, created_at)
               select $1::uuid, $7::text, $2::uuid, $3::uuid, $4::jsonb, $5::timestamptz
                where not exists (select 1 from wallet.internal_alert a where a.kind = $7::text and a.detail ->> 'op' = $6::text)",
                &[
                    Param::from(uuidv7(now)),
                    Param::from(o.account_id.as_str()),
                    Param::from(o.sub_account_id.clone()),
                    Param::from(detail.to_string()),
                    at(now),
                    Param::from(o.op.as_str()),
                    Param::from(o.alert),
                ],
            )
            .await?;
            pool.execute(&format!("update {} set entry_retry_at = $2 where {} = $1", o.table, o.key_column), &[Param::from(o.key.as_str()), at(now + HOURLY_AFTER_MS)]).await?;
        }
    }
    Ok(())
}
