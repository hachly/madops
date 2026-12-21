// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::attention::cap_attention_key;
use madops_base::context::{BusinessEventInput, ChangeLine, Ctx, Place as LinePlace, kept};
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::json::{iso_ms, parse_instant_ms};
use madops_base::record::state::{RecordUndoTarget, Restored};
use madops_base::record::util::Place;
use madops_base::tool::{ActionClass, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, ToolScope, UndoRule};
use madops_base::z;
use serde_json::{Map, Value, json};

use super::balance::EXAMPLE_ID;
use super::common::{
    PRINCIPALS, USD, db_of, derived_id, ensure_platform_connection, failed, forbidden, invalid, live_sub_in_reach, micros_of, migrator, money, money_text, next_midnight, not_copied, sub_in_reach, sub_name,
    text_of, tool_handler, utc_day, utc_month, whole_minor,
};
use super::shapes::{alerts, auto_recharge, cap, id, money as money_shape};
use super::views::{AutoRechargeRow, auto_recharge_id, auto_recharge_out, auto_used_this_month, load_auto_recharge, rebilling_currency, sub_wallet};
use crate::deps::Deps;
use crate::follower::shown_prices;
use crate::money::M;

const UNDO_TOOL: &str = "activity-log.undo";

pub const CAP_KIND: &str = "wallet-cap";
pub const ALERT_KIND: &str = "wallet-alert";
pub const AUTO_RECHARGE_KIND: &str = "wallet-auto-recharge";

fn account_setting() -> Option<(String, RoleAction)> {
    Some(("billing".to_owned(), RoleAction::ManageSettings))
}

fn number_text(v: &Value) -> Option<String> {
    if let Some(i) = v.as_i64() {
        return Some(i.to_string());
    }
    if let Some(u) = v.as_u64() {
        return Some(u.to_string());
    }
    let f = v.as_f64()?;
    if f.fract() == 0.0 && f.abs() < 1e21 {
        return Some(format!("{f:.0}"));
    }
    Some(f.to_string())
}

fn micros(m: Option<&Value>) -> Option<String> {
    m.filter(|m| m.is_object()).and_then(|m| m.get("amountMicros")).and_then(number_text)
}

fn line(ctx: &Ctx, kind: &str, id: &str, before: Option<Map<String, Value>>, after: Map<String, Value>, version_before: Option<i64>, version_after: i64) {
    ctx.activity.change(ChangeLine::new(kind, id, before, Some(after), version_before, version_after));
}

fn object(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

fn caps_changed(sub: &str) -> BusinessEventInput {
    let data = json!({ "subAccountId": sub, "attentionResolved": cap_attention_key(sub) });
    let mut event = BusinessEventInput::new("wallet.caps.changed", object(data));
    event.sub_account = LinePlace::SubAccount(sub.to_owned());
    event
}

#[derive(Clone, Debug)]
struct CapRow {
    daily: Option<String>,
    monthly: Option<String>,
    currency: String,
    client_topups_per_day: Option<String>,
    client_currency: Option<String>,
    version: String,
}

fn cap_id(sub_account_id: &str) -> String {
    derived_id(&["wallet-cap", sub_account_id])
}

async fn load_cap(db: &Db, account_id: &str, sub_account_id: &str, lock: bool) -> Result<Option<CapRow>, Error> {
    let r = db
        .query(
            &format!(
                "select id, sub_account_id, daily::text, monthly::text, currency, client_topups_per_day::text, client_currency, version::text
       from wallet.cap where sub_account_id = $1 and account_id = $2 {}",
                if lock { "for update" } else { "" }
            ),
            &[Param::from(sub_account_id), Param::from(account_id)],
        )
        .await?;
    Ok(r.first().map(|row: &Row| CapRow {
        daily: row.str("daily"),
        monthly: row.str("monthly"),
        currency: text_of(row, "currency"),
        client_topups_per_day: row.str("client_topups_per_day"),
        client_currency: row.str("client_currency"),
        version: text_of(row, "version"),
    }))
}

fn cap_state(sub_account_id: &str, row: Option<&CapRow>) -> Map<String, Value> {
    let amount = |v: Option<&String>, c: &str| v.map_or(Value::Null, |v| money_text(v, c));
    object(json!({
        "subAccountId": sub_account_id,
        "daily": row.map_or(Value::Null, |r| amount(r.daily.as_ref(), &r.currency)),
        "monthly": row.map_or(Value::Null, |r| amount(r.monthly.as_ref(), &r.currency)),
        "clientTopUpsPerDay": row.map_or(Value::Null, |r| amount(r.client_topups_per_day.as_ref(), r.client_currency.as_deref().unwrap_or(USD))),
    }))
}

struct NextCap {
    daily: Option<String>,
    monthly: Option<String>,
    per_day: Option<String>,
    per_day_currency: Option<String>,
}

async fn write_cap(db: &Db, account_id: &str, sub_account_id: &str, s: &NextCap) -> Result<i64, Error> {
    let r = db
        .query(
            "insert into wallet.cap (sub_account_id, account_id, id, daily, monthly, client_topups_per_day, client_currency)
     values ($1, $2, $3, $4, $5, $6, $7)
     on conflict (sub_account_id, account_id) do update
       set daily = excluded.daily, monthly = excluded.monthly, client_topups_per_day = excluded.client_topups_per_day,
           client_currency = excluded.client_currency, version = wallet.cap.version + 1
     returning version::text",
            &[
                Param::from(sub_account_id),
                Param::from(account_id),
                Param::from(cap_id(sub_account_id)),
                Param::from(s.daily.clone()),
                Param::from(s.monthly.clone()),
                Param::from(s.per_day.clone()),
                Param::from(s.per_day_currency.clone()),
            ],
        )
        .await?;
    Ok(r.first().and_then(|row| row.str("version")).and_then(|v| v.parse().ok()).unwrap_or(1))
}

fn day_start(at: i64) -> i64 {
    parse_instant_ms(&format!("{}T00:00:00Z", utc_day(at))).unwrap_or(0)
}

fn month_start(at: i64) -> i64 {
    parse_instant_ms(&format!("{}-01T00:00:00Z", utc_month(at))).unwrap_or(0)
}

async fn spent_since(deps: &Deps, account_id: &str, sub_account_id: &str, since: i64) -> Result<M, Error> {
    let r = migrator(deps)?
        .query(
            "select coalesce(sum(case when l.kind in ('reserve', 'charge') then l.amount else -l.amount end), 0)::text as t
       from wallet.line l
      where l.sub_account_id = $1 and l.account_id = $3 and l.ledger = 'USD' and l.applied_at >= $2
        and (l.kind in ('reserve', 'charge')
          or (l.kind in ('release', 'expire', 'credit') and coalesce(
                (select v.created_at from wallet.usage_event u join wallet.reservation v on v.id = u.reservation_id
                  where u.sub_account_id = l.sub_account_id and u.op_id = l.op_id limit 1),
                (select v.created_at from wallet.reservation v
                  where v.id = case when l.kind = 'expire' then split_part(l.op_id, ':', 2)::uuid end),
                (select min(c.applied_at) from wallet.line c
                  where l.kind = 'credit' and c.sub_account_id = l.sub_account_id and c.account_id = l.account_id and c.op_id = l.op_id and c.kind = 'charge'),
                l.applied_at) >= $2))",
            &[Param::from(sub_account_id), crate::db::at(since), Param::from(account_id)],
        )
        .await
        .map_err(failed)?;
    let t: M = r.first().and_then(|row| row.str("t")).and_then(|t| t.parse().ok()).unwrap_or(0);
    Ok(if t < 0 { 0 } else { t })
}

pub async fn cap_passed(deps: &Deps, account_id: &str, sub_account_id: &str, adding: M) -> Result<Option<&'static str>, Error> {
    let db = migrator(deps)?.db().await.map_err(failed)?;
    let Some(row) = load_cap(&db, account_id, sub_account_id, false).await? else { return Ok(None) };
    drop(db);
    if row.daily.is_none() && row.monthly.is_none() {
        return Ok(None);
    }
    let at = deps.now();
    let limit = |v: &String| v.parse::<M>().unwrap_or(0);
    if let Some(daily) = &row.daily
        && spent_since(deps, account_id, sub_account_id, day_start(at)).await? + adding > limit(daily)
    {
        return Ok(Some("daily_cap"));
    }
    if let Some(monthly) = &row.monthly
        && spent_since(deps, account_id, sub_account_id, month_start(at)).await? + adding > limit(monthly)
    {
        return Ok(Some("monthly_cap"));
    }
    Ok(None)
}

async fn cap_out(deps: &Deps, account_id: &str, sub_account_id: &str, row: Option<&CapRow>, ours: bool) -> Result<Value, Error> {
    let at = deps.now();
    let amount = |v: Option<&String>, c: &str| v.filter(|_| ours).map_or(Value::Null, |v| money_text(v, c));
    let spent_today = if ours { money(spent_since(deps, account_id, sub_account_id, day_start(at)).await?, USD) } else { Value::Null };
    let spent_month = if ours { money(spent_since(deps, account_id, sub_account_id, month_start(at)).await?, USD) } else { Value::Null };
    Ok(json!({
        "subAccountId": sub_account_id,
        "daily": row.map_or(Value::Null, |r| amount(r.daily.as_ref(), &r.currency)),
        "monthly": row.map_or(Value::Null, |r| amount(r.monthly.as_ref(), &r.currency)),
        "spentToday": spent_today,
        "spentThisMonth": spent_month,
        "resetsAt": iso_ms(next_midnight(at)),
        "clientTopUpsPerDay": row.and_then(|r| r.client_topups_per_day.as_ref().map(|v| money_text(v, r.client_currency.as_deref().unwrap_or(USD)))).unwrap_or(Value::Null),
    }))
}

fn version_of(r: &[Row], column: &str) -> i64 {
    r.first().and_then(|row| row.str(column)).and_then(|v| v.parse().ok()).unwrap_or(0)
}

pub struct CapUndo;

#[async_trait]
impl RecordUndoTarget for CapUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        account_setting()
    }

    async fn lock_version(&self, db: &Db, _place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        let r = db.query("select version::text from wallet.cap where id = $1 for update", &[Param::from(record_id)]).await?;
        Ok(Some(version_of(&r, "version")))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let empty = json!({});
        let s = if state.is_null() { &empty } else { state };
        let r = db.query("select sub_account_id from wallet.cap where id = $1", &[Param::from(record_id)]).await?;
        let sub = match s.get("subAccountId").and_then(Value::as_str) {
            Some(sub) => Some(sub.to_owned()),
            None => r.first().and_then(|row| row.str("sub_account_id")),
        };
        let Some(sub) = sub.filter(|s| !s.is_empty()) else { return Ok(Restored { version: 0, ..Restored::default() }) };
        let per_day = s.get("clientTopUpsPerDay");
        if let Some(ctx) = ctx {
            ctx.activity.event(caps_changed(&sub));
        }
        let next = NextCap {
            daily: micros(s.get("daily")),
            monthly: micros(s.get("monthly")),
            per_day: micros(per_day),
            per_day_currency: per_day.and_then(|p| p.get("currency")).and_then(Value::as_str).map(str::to_owned),
        };
        Ok(Restored { version: write_cap(db, &place.account_id, &sub, &next).await?, ..Restored::default() })
    }
}

fn alert_id(account_id: &str, sub_account_id: Option<&str>) -> String {
    derived_id(&["wallet-alert", account_id, sub_account_id.unwrap_or("account")])
}

struct AlertRow {
    level: Option<String>,
    version: String,
}

async fn load_alert(db: &Db, account_id: &str, sub_account_id: Option<&str>) -> Result<Option<AlertRow>, Error> {
    let r = db
        .query(
            "select id, sub_account_id, level::text, currency, version::text from wallet.alert_setting where account_id = $1 and id = $2 for update",
            &[Param::from(account_id), Param::from(alert_id(account_id, sub_account_id))],
        )
        .await?;
    Ok(r.first().map(|row| AlertRow { level: row.str("level"), version: text_of(row, "version") }))
}

async fn write_alert(db: &Db, account_id: &str, sub_account_id: Option<&str>, level: Option<String>, currency: &str) -> Result<i64, Error> {
    let r = db
        .query(
            "insert into wallet.alert_setting (account_id, id, sub_account_id, level, currency) values ($1, $2, $3, $4, $5)
     on conflict (account_id, id) do update set level = excluded.level, currency = excluded.currency, version = wallet.alert_setting.version + 1
     returning version::text",
            &[Param::from(account_id), Param::from(alert_id(account_id, sub_account_id)), Param::from(sub_account_id.map(str::to_owned)), Param::from(level), Param::from(currency)],
        )
        .await?;
    Ok(r.first().and_then(|row| row.str("version")).and_then(|v| v.parse().ok()).unwrap_or(1))
}

pub struct AlertUndo;

#[async_trait]
impl RecordUndoTarget for AlertUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        account_setting()
    }

    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        let r = db
            .query("select version::text from wallet.alert_setting where account_id = $1 and id = $2 for update", &[Param::from(place.account_id.as_str()), Param::from(record_id)])
            .await?;
        Ok(Some(version_of(&r, "version")))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        if state.is_null() {
            let r = db
                .query("select sub_account_id, currency from wallet.alert_setting where account_id = $1 and id = $2", &[Param::from(place.account_id.as_str()), Param::from(record_id)])
                .await?;
            let Some(row) = r.first() else { return Ok(Restored { version: 0, ..Restored::default() }) };
            let sub = row.str("sub_account_id");
            return Ok(Restored { version: write_alert(db, &place.account_id, sub.as_deref(), None, &text_of(row, "currency")).await?, ..Restored::default() });
        }
        let sub = state.get("subAccountId").and_then(Value::as_str);
        let level = state.get("level");
        let currency = level.and_then(|l| l.get("currency")).and_then(Value::as_str).unwrap_or(USD);
        Ok(Restored { version: write_alert(db, &place.account_id, sub, micros(level), currency).await?, ..Restored::default() })
    }
}

fn auto_state(sub_account_id: Option<&str>, row: Option<&AutoRechargeRow>) -> Option<Map<String, Value>> {
    let row = row?;
    Some(object(json!({
        "subAccountId": sub_account_id,
        "on": row.is_on,
        "threshold": money_text(&row.threshold, &row.currency),
        "amount": money_text(&row.amount, &row.currency),
        "monthlyLimit": money_text(&row.monthly_limit, &row.currency),
    })))
}

struct NextAuto {
    on: bool,
    threshold: String,
    amount: String,
    monthly_limit: String,
    currency: String,
}

async fn write_auto(db: &Db, account_id: &str, sub_account_id: Option<&str>, s: &NextAuto) -> Result<i64, Error> {
    let found = db
        .query(
            "select wallet.auto_recharge_set($1, $2, $3, $4, $5, $6, $7)::text as v",
            &[
                Param::from(auto_recharge_id(account_id, sub_account_id)),
                Param::from(sub_account_id.map(str::to_owned)),
                Param::from(s.on),
                Param::from(s.threshold.as_str()),
                Param::from(s.amount.as_str()),
                Param::from(s.monthly_limit.as_str()),
                Param::from(s.currency.as_str()),
            ],
        )
        .await;
    match found {
        Ok(r) => Ok(r.first().and_then(|row| row.str("v")).and_then(|v| v.parse().ok()).unwrap_or(1)),
        Err(error) if error.code() == Some("42501") => Err(forbidden(if sub_account_id.is_none() {
            "Automatic top-up of the Account Wallet is changed by its Owners and Admins (or a Role that manages billing settings) who reach every Sub-account."
        } else {
            "This Sub-account Wallet's automatic top-up is changed by staff whose Role manages billing settings."
        })
        .into()),
        Err(error) => Err(error.into()),
    }
}

pub struct AutoRechargeUndo;

#[async_trait]
impl RecordUndoTarget for AutoRechargeUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        account_setting()
    }

    async fn lock_version(&self, db: &Db, _place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        let r = db.query("select wallet.auto_recharge_lock($1)::text as v", &[Param::from(record_id)]).await?;
        Ok(Some(version_of(&r, "v")))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        if state.is_null() {
            let r = db
                .query(
                    "select sub_account_id, threshold::text, amount::text, monthly_limit::text, currency from wallet.auto_recharge where account_id = $1 and id = $2",
                    &[Param::from(place.account_id.as_str()), Param::from(record_id)],
                )
                .await?;
            let Some(row) = r.first() else { return Ok(Restored { version: 0, ..Restored::default() }) };
            let sub = row.str("sub_account_id");
            let next = NextAuto { on: false, threshold: text_of(row, "threshold"), amount: text_of(row, "amount"), monthly_limit: text_of(row, "monthly_limit"), currency: text_of(row, "currency") };
            return Ok(Restored { version: write_auto(db, &place.account_id, sub.as_deref(), &next).await?, ..Restored::default() });
        }
        let sub = state.get("subAccountId").and_then(Value::as_str);
        let Some(currency) = state.get("threshold").and_then(|t| t.get("currency")).and_then(Value::as_str) else {
            return Err(Error::other("Cannot read properties of undefined (reading 'currency')"));
        };
        let next = NextAuto {
            on: state.get("on") == Some(&Value::Bool(true)),
            threshold: micros(state.get("threshold")).unwrap_or_else(|| "1".into()),
            amount: micros(state.get("amount")).unwrap_or_else(|| "1".into()),
            monthly_limit: micros(state.get("monthlyLimit")).unwrap_or_else(|| "1".into()),
            currency: currency.to_owned(),
        };
        Ok(Restored { version: write_auto(db, &place.account_id, sub, &next).await?, ..Restored::default() })
    }
}

async fn setting_wallet(deps: &Deps, ctx: &Ctx, sub_account_id: Option<&str>) -> Result<(Option<String>, String), Error> {
    let Some(sub) = sub_account_id.map(str::to_owned).or_else(|| ctx.tenant.sub_account_id.clone()) else { return Ok((None, USD.to_owned())) };
    live_sub_in_reach(ctx, &sub).await?;
    deps.service()?.ensure_rebilled_wallet(&ctx.tenant.account_id, &sub, false).await?;
    let pool = migrator(deps)?;
    let Some(w) = sub_wallet(&pool, &ctx.tenant.account_id, &sub).await? else {
        let name = sub_name(&pool, &sub).await?;
        return Err(invalid("subAccountId", &format!("{name} has no Sub-account Wallet: the Account does not rebill {name}.")).into());
    };
    Ok((Some(sub), w.currency))
}

async fn caps_get(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let sub = input["subAccountId"].as_str().unwrap_or_default().to_owned();
    sub_in_reach(&ctx, &sub).await?;
    let ours = ctx.tenant.sub_account_id.is_none() || {
        let w = deps.service()?;
        shown_prices(&w, &ctx.tenant.account_id, &sub, &[]).await?.is_none()
    };
    let row = load_cap(db_of(&ctx)?, &ctx.tenant.account_id, &sub, false).await?;
    cap_out(&deps, &ctx.tenant.account_id, &sub, row.as_ref(), ours).await
}

fn amount_text(m: &Value) -> String {
    m.get("amountMicros").and_then(number_text).unwrap_or_default()
}

async fn caps_update(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    ensure_platform_connection(&deps, &ctx).await?;
    let sub = input["subAccountId"].as_str().unwrap_or_default().to_owned();
    live_sub_in_reach(&ctx, &sub).await?;
    let names = [("daily", "The daily cap"), ("monthly", "The monthly cap"), ("clientTopUpsPerDay", "The daily limit for client top-ups")];
    for (key, name) in names {
        let Some(m) = input.get(key).filter(|m| !m.is_null()) else { continue };
        if micros_of(m) < 0 {
            return Err(invalid(key, &format!("{name} cannot be negative (the cap given is {} millionths).", amount_text(m))).into());
        }
        if key != "clientTopUpsPerDay" && m.get("currency").and_then(Value::as_str) != Some(USD) {
            return Err(invalid(key, &format!("{name} is at our prices, in USD.")).into());
        }
    }
    let per_day_in = input.get("clientTopUpsPerDay").filter(|m| !m.is_null());
    if let Some(per_day) = per_day_in {
        let currency = rebilling_currency(&migrator(&deps)?, &ctx.tenant.account_id).await?.unwrap_or_else(|| USD.to_owned());
        if per_day.get("currency").and_then(Value::as_str) != Some(currency.as_str()) {
            return Err(invalid("clientTopUpsPerDay", &format!("The daily limit for client top-ups is in the Account's rebilling currency, {currency}.")).into());
        }
        if !whole_minor(micros_of(per_day), &currency) {
            return Err(invalid("clientTopUpsPerDay", "The daily limit for client top-ups is a whole number of minor units.").into());
        }
    }
    let db = db_of(&ctx)?;
    let account_id = ctx.tenant.account_id.clone();
    let before = load_cap(db, &account_id, &sub, true).await?;
    let pick = |key: &str, old: Option<&String>| -> Option<String> {
        match input.get(key) {
            None => old.cloned(),
            Some(Value::Null) => None,
            Some(m) => Some(amount_text(m)),
        }
    };
    let next = NextCap {
        daily: pick("daily", before.as_ref().and_then(|b| b.daily.as_ref())),
        monthly: pick("monthly", before.as_ref().and_then(|b| b.monthly.as_ref())),
        per_day: pick("clientTopUpsPerDay", before.as_ref().and_then(|b| b.client_topups_per_day.as_ref())),
        per_day_currency: match input.get("clientTopUpsPerDay") {
            None => before.as_ref().and_then(|b| b.client_currency.clone()),
            Some(m) => m.get("currency").and_then(Value::as_str).map(str::to_owned),
        },
    };
    if let Some(b) = &before
        && next.daily == b.daily
        && next.monthly == b.monthly
        && next.per_day == b.client_topups_per_day
    {
        return Ok(kept(&ctx, cap_out(&deps, &account_id, &sub, before.as_ref(), true).await?));
    }
    if before.is_none() && next.daily.is_none() && next.monthly.is_none() && next.per_day.is_none() {
        return Ok(kept(&ctx, cap_out(&deps, &account_id, &sub, None, true).await?));
    }
    let version = write_cap(db, &account_id, &sub, &next).await?;
    let after = load_cap(db, &account_id, &sub, false).await?;
    line(
        &ctx,
        CAP_KIND,
        &cap_id(&sub),
        before.as_ref().map(|b| cap_state(&sub, Some(b))),
        cap_state(&sub, after.as_ref()),
        before.as_ref().map(|b| b.version.parse().unwrap_or(0)),
        version,
    );
    ctx.activity.event(caps_changed(&sub));
    cap_out(&deps, &account_id, &sub, after.as_ref(), true).await
}

async fn alerts_update(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    ensure_platform_connection(&deps, &ctx).await?;
    let level_in = input.get("level").filter(|l| !l.is_null());
    if let Some(l) = level_in
        && micros_of(l) < 0
    {
        return Err(invalid("level", &format!("The alert level cannot be negative (the level given is {} millionths).", amount_text(l))).into());
    }
    let (sub, currency) = setting_wallet(&deps, &ctx, input.get("subAccountId").and_then(Value::as_str)).await?;
    if let Some(l) = level_in
        && l.get("currency").and_then(Value::as_str) != Some(currency.as_str())
    {
        return Err(invalid("level", &format!("The alert level is in this Wallet's currency, {currency}.")).into());
    }
    let db = db_of(&ctx)?;
    let account_id = ctx.tenant.account_id.clone();
    let before = load_alert(db, &account_id, sub.as_deref()).await?;
    let level = level_in.map(amount_text);
    let state = |l: Option<&String>| object(json!({ "subAccountId": sub, "level": l.map_or(Value::Null, |l| money_text(l, &currency)) }));
    if before.as_ref().and_then(|b| b.level.clone()) == level {
        return Ok(kept(&ctx, Value::Object(state(level.as_ref()))));
    }
    let version = write_alert(db, &account_id, sub.as_deref(), level.clone(), &currency).await?;
    line(
        &ctx,
        ALERT_KIND,
        &alert_id(&account_id, sub.as_deref()),
        before.as_ref().map(|b| state(b.level.as_ref())),
        state(level.as_ref()),
        before.as_ref().map(|b| b.version.parse().unwrap_or(0)),
        version,
    );
    Ok(Value::Object(state(level.as_ref())))
}

async fn auto_recharge_update(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    ensure_platform_connection(&deps, &ctx).await?;
    let (sub, currency) = setting_wallet(&deps, &ctx, input.get("subAccountId").and_then(Value::as_str)).await?;
    for key in ["amount", "threshold", "monthlyLimit"] {
        let m = &input[key];
        let given = m.get("currency").and_then(Value::as_str).unwrap_or_default();
        if given != currency {
            return Err(invalid(key, &format!("Automatic top-up is in this Wallet's currency, {currency}.")).into());
        }
        let amount = micros_of(m);
        if amount <= 0 || !whole_minor(amount, given) {
            let what = if key == "monthlyLimit" { "monthly limit" } else { key };
            return Err(invalid(key, &format!("The {what} must be a positive whole number of cents.")).into());
        }
    }
    let db = db_of(&ctx)?;
    let account_id = ctx.tenant.account_id.clone();
    let before = load_auto_recharge(db, &account_id, sub.as_deref(), true).await?;
    let next = NextAuto {
        on: input["on"] == Value::Bool(true),
        threshold: amount_text(&input["threshold"]),
        amount: amount_text(&input["amount"]),
        monthly_limit: amount_text(&input["monthlyLimit"]),
        currency: currency.clone(),
    };
    let pool = migrator(&deps)?;
    if let Some(b) = &before
        && b.is_on == next.on
        && b.threshold == next.threshold
        && b.amount == next.amount
        && b.monthly_limit == next.monthly_limit
        && b.stopped_reason.is_none()
    {
        let used = auto_used_this_month(&pool, &account_id, sub.as_deref(), deps.now()).await?;
        return Ok(kept(&ctx, auto_recharge_out(b, used, false)));
    }
    let version = write_auto(db, &account_id, sub.as_deref(), &next).await?;
    let Some(after) = load_auto_recharge(db, &account_id, sub.as_deref(), false).await? else { return Err(Error::other("wallet: automatic top-up was not saved")) };
    line(
        &ctx,
        AUTO_RECHARGE_KIND,
        &after.id,
        auto_state(sub.as_deref(), before.as_ref()),
        auto_state(sub.as_deref(), Some(&after)).unwrap_or_default(),
        before.as_ref().map(|b| b.version.parse().unwrap_or(0)),
        version,
    );
    let used = auto_used_this_month(&pool, &account_id, sub.as_deref(), deps.now()).await?;
    Ok(auto_recharge_out(&after, used, false))
}

pub fn settings_tools(deps: &Arc<Deps>) -> Vec<Tool> {
    let billing = |action| Permission { module: "billing", action };
    let payments = || Some(Sensitivity::always(SensitiveKind::KeysPermissionsPayments));
    let usd = |micros: i64| json!({ "amountMicros": micros, "currency": "USD" });
    vec![
        Tool {
            name: "wallet.caps.get",
            title: "Read spending caps",
            description: "Reads a Sub-account's daily and monthly spending caps at our prices, what it reserved and spent against them today and this month, when the daily cap resets, and the most its client may top up per day. The caps and spend are at our prices, so they read null for the staff of a Sub-account the Account rebills.",
            input: z::object([("subAccountId", id())]),
            output: cap(),
            scope: ToolScope::Either,
            tables: vec![],
            action_class: ActionClass::Read,
            undo: UndoRule::none("A read changes nothing."),
            principals: PRINCIPALS.to_vec(),
            permission: billing(RoleAction::View),
            copy: not_copied(),
            examples: vec![json!({ "subAccountId": EXAMPLE_ID })],
            handler: tool_handler(deps, caps_get),
            ..Tool::default()
        },
        Tool {
            name: "wallet.caps.update",
            title: "Set spending caps",
            description: "Sets a Sub-account's daily and monthly spending caps at our prices, and the most its client may top up per day. Only the Account caps a Sub-account; null removes a cap. Paid actions past a cap are refused before they reserve.",
            input: z::object([("subAccountId", id()), ("daily", money_shape().nullable().optional()), ("monthly", money_shape().nullable().optional()), ("clientTopUpsPerDay", money_shape().nullable().optional())]),
            output: cap(),
            scope: ToolScope::Account,
            from_sub_account: Some("Only the Account caps a Sub-account's spending; a Sub-account's own staff cannot change its caps."),
            tables: vec!["wallet.cap"],
            action_class: ActionClass::Reversible,
            undo: UndoRule::by(UNDO_TOOL),
            principals: PRINCIPALS.to_vec(),
            permission: billing(RoleAction::ManageSettings),
            sensitive: payments(),
            copy: not_copied(),
            examples: vec![json!({ "subAccountId": EXAMPLE_ID, "daily": usd(10_000_000) })],
            handler: tool_handler(deps, caps_update),
            ..Tool::default()
        },
        Tool {
            name: "wallet.alerts.update",
            title: "Set the low-balance level",
            description: "Sets the balance below which the Wallet's admins get a Needs attention item with a top-up button: the Account Wallet's at Account scope, or with subAccountId that Sub-account Wallet's (its own Admins may set it). Null turns it off.",
            input: z::object([("subAccountId", id().optional()), ("level", money_shape().nullable())]),
            output: alerts(),
            scope: ToolScope::Either,
            tables: vec!["wallet.alert_setting"],
            action_class: ActionClass::Reversible,
            undo: UndoRule::by(UNDO_TOOL),
            principals: PRINCIPALS.to_vec(),
            permission: billing(RoleAction::ManageSettings),
            copy: not_copied(),
            examples: vec![json!({ "level": usd(20_000_000) })],
            handler: tool_handler(deps, alerts_update),
            ..Tool::default()
        },
        Tool {
            name: "wallet.auto-recharge.update",
            title: "Set automatic top-up",
            description: "Sets automatic top-up: when the Wallet drops below the threshold, the amount is charged to its saved card, never past the monthly limit. The Account Wallet's at Account scope, charged to the Account's card on file; with subAccountId, that Sub-account Wallet's, charged to its client's billing card (wallet.billing-card.set) at the Payment account its Brand sells through. It never raises its own amount or limit.",
            input: z::object([("subAccountId", id().optional()), ("on", z::boolean()), ("threshold", money_shape()), ("amount", money_shape()), ("monthlyLimit", money_shape())]),
            output: auto_recharge(),
            scope: ToolScope::Either,
            tables: vec!["wallet.auto_recharge"],
            action_class: ActionClass::Reversible,
            undo: UndoRule::by(UNDO_TOOL),
            principals: PRINCIPALS.to_vec(),
            permission: billing(RoleAction::ManageSettings),
            sensitive: payments(),
            copy: not_copied(),
            examples: vec![json!({ "on": true, "threshold": usd(10_000_000), "amount": usd(50_000_000), "monthlyLimit": usd(200_000_000) })],
            handler: tool_handler(deps, auto_recharge_update),
            ..Tool::default()
        },
    ]
}
