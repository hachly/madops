// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::future::Future;
use std::sync::Arc;

use madops_base::context::Ctx;
use madops_base::db::{Db, Param, Row};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::json::iso_ms;
use madops_base::kit::{ConnectionGate, NewProviderConnection, ensure_provider_connection};
use madops_base::tenant::{PrincipalKind, acting_user_of};
use madops_base::tool::{CopyRule, Handler, handler};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::db::{Fail, Pool};
use crate::deps::Deps;
use crate::money::M;

pub const USD: &str = "USD";
const ZERO_DECIMALS: [&str; 10] = ["JPY", "KRW", "VND", "CLP", "ISK", "HUF", "TWD", "UGX", "XAF", "XOF"];
pub const ASK_AGAIN_MS: i64 = 60_000;

pub const PRINCIPALS: [PrincipalKind; 6] = [PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App];
pub const WITH_OPERATORS: [PrincipalKind; 7] =
    [PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App, PrincipalKind::Operator];

pub fn not_copied() -> CopyRule {
    CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Wallet money and settings belong to one Account.") }
}

pub fn tool_handler<F, Fut>(deps: &Arc<Deps>, f: F) -> Handler
where
    F: Fn(Arc<Deps>, Value, Ctx) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Value, Error>> + Send + 'static,
{
    let deps = deps.clone();
    let f = Arc::new(f);
    handler(move |input, ctx| {
        let deps = deps.clone();
        let f = f.clone();
        async move { f(deps, input, ctx).await }
    })
}

pub fn failed(fail: Fail) -> Error {
    fail.into()
}

pub fn migrator(deps: &Deps) -> Result<Pool, Error> {
    Ok(Pool::system(deps.platform()?.database.clone()))
}

pub fn service(deps: &Deps) -> Result<Arc<crate::wallet::Wallet>, Error> {
    deps.service().map_err(failed)
}

pub fn decimals_of(currency: &str) -> u32 {
    if ZERO_DECIMALS.contains(&currency) { 0 } else { 2 }
}

pub fn whole_minor(amount: M, currency: &str) -> bool {
    let step = 10i128.pow(6 - decimals_of(currency));
    amount % step == 0
}

pub fn num(amount: M) -> Value {
    match i64::try_from(amount) {
        Ok(n) if n.unsigned_abs() <= 9_007_199_254_740_991 => json!(n),
        _ => json!(amount as f64),
    }
}

pub fn money(amount: M, currency: &str) -> Value {
    json!({ "amountMicros": num(amount), "currency": currency })
}

pub fn money_text(amount: &str, currency: &str) -> Value {
    money(amount.parse::<M>().unwrap_or(0), currency)
}

pub fn say(amount: M, currency: &str) -> String {
    let d = decimals_of(currency) as usize;
    let negative = amount < 0;
    let abs = amount.abs();
    let units = abs / 1_000_000;
    let frac: String = format!("{:06}", abs % 1_000_000).chars().take(d).collect();
    let body = if d > 0 { format!("{units}.{frac}") } else { units.to_string() };
    let sign = if negative { "-" } else { "" };
    if currency == USD { format!("{sign}${body}") } else { format!("{sign}{currency} {body}") }
}

pub fn db_of(ctx: &Ctx) -> Result<&Db, Error> {
    ctx.db.as_ref().ok_or_else(|| ToolError::internal("The wallet tools need the call's database transaction.").into())
}

pub fn invalid(path: &str, message: &str) -> ToolError {
    ToolError::invalid(message).with_field(path, message)
}

pub fn not_found() -> ToolError {
    ToolError::not_found("Not found.")
}

pub fn forbidden(message: &str) -> ToolError {
    ToolError::forbidden(message)
}

pub fn outcome_unknown(cause: Option<&str>) -> ToolError {
    let detail = cause.map(|c| format!(" ({c})")).unwrap_or_default();
    let mut error = ToolError::new(
        ErrorCode::OperationInProgress,
        format!("The payment provider has not answered yet{detail}. Nothing was given back or charged twice. Retry later with the same operation_id."),
    );
    error.retry_after_seconds = Some((ASK_AGAIN_MS as u64).div_ceil(1000));
    error
}

pub fn acting_user(ctx: &Ctx) -> Option<String> {
    acting_user_of(&ctx.tenant.principal).map(str::to_owned)
}

fn ids_of(row: Option<&Row>, column: &str) -> Vec<String> {
    match row.map(|r| r.value(column)) {
        Some(Value::Array(items)) => items.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect(),
        _ => Vec::new(),
    }
}

pub async fn reach(ctx: &Ctx) -> Result<Vec<String>, Error> {
    let r = db_of(ctx)?.query("SELECT tenancy.sub_account_ids()::text[] AS ids", &[]).await?;
    Ok(ids_of(r.first(), "ids"))
}

pub async fn sub_in_reach(ctx: &Ctx, sub_account_id: &str) -> Result<(), Error> {
    if let Some(own) = &ctx.tenant.sub_account_id {
        if sub_account_id != own {
            return Err(not_found().into());
        }
        return Ok(());
    }
    if !reach(ctx).await?.iter().any(|id| id == sub_account_id) {
        return Err(not_found().into());
    }
    Ok(())
}

pub async fn spend_reach(ctx: &Ctx, migrator: &Pool) -> Result<Vec<String>, Error> {
    if let Some(own) = &ctx.tenant.sub_account_id {
        return Ok(vec![own.clone()]);
    }
    let r = db_of(ctx)?.query("SELECT tenancy.sub_account_ids()::text[] AS ids, tenancy.whole_account() AS whole", &[]).await?;
    let ids = ids_of(r.first(), "ids");
    if r.first().and_then(|row| row.bool("whole")) != Some(true) {
        return Ok(ids);
    }
    let charged = migrator
        .query(
            "select distinct sub_account_id::text from wallet.balance_row where account_id = $1 and kind in ('slice', 'sub_wallet') and sub_account_id is not null",
            &[Param::from(ctx.tenant.account_id.as_str())],
        )
        .await
        .map_err(failed)?;
    let mut out: madops_base::indexmap::IndexSet<String> = ids.into_iter().collect();
    for c in &charged {
        out.insert(c.string("sub_account_id"));
    }
    Ok(out.into_iter().collect())
}

pub async fn live_sub_in_reach(ctx: &Ctx, sub_account_id: &str) -> Result<(), Error> {
    sub_in_reach(ctx, sub_account_id).await?;
    let r = db_of(ctx)?.query("SELECT tenancy.sub_account_live($1, $2) AS live", &[Param::from(ctx.tenant.account_id.as_str()), Param::from(sub_account_id)]).await?;
    if r.first().and_then(|row| row.bool("live")) != Some(true) {
        return Err(invalid("subAccountId", "That Sub-account is in the trash: nothing of its Wallet is charged or changed until it is restored.").into());
    }
    Ok(())
}

pub async fn sub_name(migrator: &Pool, sub_account_id: &str) -> Result<String, Error> {
    let r = migrator.query("SELECT name FROM sub_accounts WHERE id = $1", &[Param::from(sub_account_id)]).await.map_err(failed)?;
    Ok(r.first().and_then(|row| row.str("name")).unwrap_or_else(|| "This Sub-account".to_owned()))
}

pub fn derived_id(parts: &[&str]) -> String {
    let mut h: Vec<u8> = Sha256::digest(parts.join("\u{0}").as_bytes()).to_vec();
    h[6] = (h[6] & 0x0f) | 0x80;
    h[8] = (h[8] & 0x3f) | 0x80;
    let x: String = h[..16].iter().map(|b| format!("{b:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &x[0..8], &x[8..12], &x[12..16], &x[16..20], &x[20..32])
}

pub fn utc_day(at: i64) -> String {
    iso_ms(at)[..10].to_owned()
}

pub fn utc_month(at: i64) -> String {
    iso_ms(at)[..7].to_owned()
}

pub fn next_midnight(at: i64) -> i64 {
    (at.div_euclid(86_400_000) + 1) * 86_400_000
}

pub fn require_operator(ctx: &Ctx, what: &str) -> Result<(), ToolError> {
    if ctx.tenant.principal.kind != PrincipalKind::Operator {
        return Err(forbidden(&format!("Only an Operator can {what}, and only with the Account's approval for the case. Ask support to open one.")));
    }
    Ok(())
}

pub async fn ensure_platform_connection(deps: &Deps, ctx: &Ctx) -> Result<(), Error> {
    let Some(events) = deps.platform_events() else { return Ok(()) };
    if ctx.tenant.sub_account_id.is_some() {
        return Ok(());
    }
    ensure_provider_connection(
        db_of(ctx)?,
        &NewProviderConnection { id: None, provider: events.provider, reference: format!("platform:{}", ctx.tenant.account_id), secrets: vec![events.secret] },
        Some(&ConnectionGate { add: "public.wallet_connection_add".into(), change: "public.wallet_connection_change".into() }),
    )
    .await
}

pub fn text_of(row: &Row, column: &str) -> String {
    row.str(column).unwrap_or_default()
}

pub fn m_of(row: &Row, column: &str) -> M {
    row.str(column).and_then(|t| t.parse::<M>().ok()).unwrap_or(0)
}

pub fn iso_of(row: &Row, column: &str) -> Value {
    row.ms(column).map_or(Value::Null, |ms| json!(iso_ms(ms)))
}

pub fn principal_of(ctx: &Ctx) -> crate::close::Actor {
    crate::close::Actor { kind: ctx.tenant.principal.kind.as_str().to_owned(), id: ctx.tenant.principal.id.clone() }
}

pub fn entry_tenant(ctx: &Ctx) -> Value {
    json!({ "subAccountId": ctx.tenant.sub_account_id, "principal": ctx.tenant.principal })
}

pub fn provider_fail(error: madops_base::seams::payment_providers::ProviderError) -> Fail {
    match error {
        madops_base::seams::payment_providers::ProviderError::Failed(error) => Fail::Error(error),
        madops_base::seams::payment_providers::ProviderError::Refusal(refusal) => Fail::Error(Error::other(refusal.message)),
    }
}

pub fn micros_of(amount: &Value) -> M {
    match &amount["amountMicros"] {
        Value::Number(n) => n.as_i64().map_or_else(|| n.as_f64().unwrap_or(0.0) as M, M::from),
        _ => 0,
    }
}
