// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use madops_base::context::{ChangeLine, Ctx};
use madops_base::db::{Param, Row};
use madops_base::error::Error;
use madops_base::ids::uuidv7;
use madops_base::indexmap::IndexMap;
use madops_base::json::iso_ms;
use madops_base::record::csv::to_csv;
use madops_base::record::cursor::{ListAfter, ListPosition, input_key, read_cursor, read_position, write_cursor, write_list_position};
use madops_base::record::hooks::{KindHooks, register_kind_hooks};
use madops_base::shared::{micros_of, written_micros};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, ToolScope, UndoRule};
use madops_base::z;
use serde_json::{Value, json};

use super::balance::EXAMPLE_ID;
use super::common::{
    PRINCIPALS, USD, WITH_OPERATORS, db_of, derived_id, invalid, iso_of, m_of, migrator, money, money_text, not_copied, not_found, principal_of, reach, require_operator, spend_reach, sub_in_reach,
    text_of, tool_handler,
};
use super::shapes::{export_job, id, instant, local_date, money as money_shape, page, page_input, reconciliation_item, usage_event};
use super::views::{number_value, rebilling_currency};
use super::words::{item_name, words};
use crate::close::{Actor, ReversalItem};
use crate::db::{Fail, Pool, at};
use crate::deps::Deps;
use crate::follower::shown_prices;
use crate::money::M;
use crate::prices::{REBILL_KINDS, kind_of};
use madops_base::json::string_of as opt_str;

const REQUEST_COLUMNS: &str = "r.id, r.account_id, r.sub_account_id, r.usage_ids, r.amount::text as amount, r.reason, r.state, r.failure, r.principal_id, r.created_at, r.answered_at";
const STUCK_MS: i64 = 10 * 60_000;

fn ids_of(row: &Row, column: &str) -> Vec<String> {
    match row.value(column) {
        Value::Array(items) => items.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect(),
        _ => Vec::new(),
    }
}

fn sorted(mut ids: Vec<String>) -> Vec<String> {
    ids.sort();
    ids
}

fn same_set(a: &[String], b: &[String]) -> bool {
    a.len() == b.len() && sorted(a.to_vec()) == sorted(b.to_vec())
}

pub fn error_text(error: &Error) -> String {
    format!("Error: {error}").chars().take(500).collect()
}

pub enum ReversalPass {
    Follower,
    #[cfg(feature = "harness")]
    Sweep,
}

pub async fn apply_reversals(deps: &Deps, on_error: &(dyn Fn(String) + Send + Sync), pass: ReversalPass) -> Result<(), Fail> {
    let pool = migrator(deps)?;
    let due = match pass {
        #[cfg(feature = "harness")]
        ReversalPass::Follower if deps.poll_only() => " and r.created_at <= now() - interval '250 milliseconds'",
        _ => "",
    };
    let rows = pool.query(&format!("select {REQUEST_COLUMNS} from wallet.reversal_request r where r.state = 'requested'{due} order by r.created_at limit 50"), &[]).await?;
    for r in &rows {
        let account_id = text_of(r, "account_id");
        let request_id = text_of(r, "id");
        let attempt = async {
            let held = pool
                .query(
                    "select usage_id, sub_account_id, item, amount::text as amount from wallet.reversal_usage where account_id = $1 and request_id = $2 order by usage_id",
                    &[Param::from(account_id.as_str()), Param::from(request_id.as_str())],
                )
                .await?;
            let w = deps.service()?;
            let subs: BTreeSet<String> = held.iter().map(|c| text_of(c, "sub_account_id")).collect();
            for sub in &subs {
                w.hour_close(sub, None, Some(&account_id)).await?;
            }
            let items: Vec<ReversalItem> = held.iter().map(|c| ReversalItem { item: text_of(c, "item"), amount: m_of(c, "amount"), op_id: format!("reversal:{}", text_of(c, "usage_id")) }).collect();
            w.reversals(&account_id, &items, &Actor { kind: "operator".into(), id: text_of(r, "principal_id") }, Some("the Account"), &text_of(r, "reason"), Some(&request_id)).await?;
            Ok::<(), Fail>(())
        };
        match attempt.await {
            Ok(()) => {}
            Err(Fail::Refusal(refusal)) => {
                pool.execute(
                    "with f as (update wallet.reversal_request set state = 'failed', failure = $3, answered_at = $4 where account_id = $1 and id = $2 and state = 'requested' returning account_id, id, sub_account_id),
                  d as (delete from wallet.reversal_usage u using f where u.account_id = f.account_id and u.request_id = f.id)
             insert into wallet.internal_alert (id, kind, account_id, sub_account_id, detail, created_at)
             select $5::uuid, 'reversal_refused', f.account_id, f.sub_account_id, jsonb_build_object('request', f.id, 'why', $3::text), $4 from f",
                    &[Param::from(account_id.as_str()), Param::from(request_id.as_str()), Param::from(refusal.message.as_str()), at(deps.now()), Param::from(uuidv7(deps.now()))],
                )
                .await?;
            }
            Err(error) => {
                let error: Error = error.into();
                on_error(error.to_string());
                if deps.now() - r.ms("created_at").unwrap_or(0) > STUCK_MS {
                    let detail = json!({ "request": request_id, "why": error_text(&error) });
                    pool.execute(
                        "insert into wallet.internal_alert (id, kind, account_id, sub_account_id, detail, created_at)
                 select $1::uuid, 'reversal_not_applied', $2::uuid, $3::uuid, $4::jsonb, $5::timestamptz
                  where not exists (select 1 from wallet.internal_alert a where a.kind = 'reversal_not_applied' and a.detail ->> 'request' = $6::text)",
                        &[Param::from(uuidv7(deps.now())), Param::from(account_id.as_str()), Param::from(r.str("sub_account_id")), Param::from(detail.to_string()), at(deps.now()), Param::from(request_id.as_str())],
                    )
                    .await?;
                }
            }
        }
    }
    Ok(())
}

struct Filter {
    subs: Vec<String>,
    item: Option<String>,
    from: Option<String>,
    to: Option<String>,
    released: bool,
}

async fn usage_filter(deps: &Deps, ctx: &Ctx, input: &Value) -> Result<Filter, Error> {
    let (from, to) = (opt_str(input, "from"), opt_str(input, "to"));
    if let (Some(f), Some(t)) = (&from, &to)
        && t < f
    {
        return Err(invalid("to", &format!("The range ends before it starts: {t} is before {f}.")).into());
    }
    let item = opt_str(input, "item");
    let released = input.get("released").and_then(Value::as_bool).unwrap_or(true);
    if let Some(sub) = opt_str(input, "subAccountId") {
        sub_in_reach(ctx, &sub).await?;
        return Ok(Filter { subs: vec![sub], item, from, to, released });
    }
    Ok(Filter { subs: spend_reach(ctx, &migrator(deps)?).await?, item, from, to, released })
}

const USAGE_ROWS: &str = "
  with c as (
    select l.sub_account_id, l.op_id,
           coalesce(sum(case when l.kind = 'credit' then -l.amount else l.amount end) filter (where l.ledger = 'USD'), 0) as charge,
           coalesce(sum(case when l.kind = 'credit' then -l.amount else l.amount end) filter (where l.ledger <> 'USD'), 0) as client_charge
      from wallet.line l
     where l.sub_account_id = any($2::uuid[]) and l.kind in ('settle', 'charge', 'credit')
     group by l.sub_account_id, l.op_id)
  select u.id, u.sub_account_id, u.op_id, u.item, u.direction, u.quantity::text, u.quantity_out::text, u.price_version, u.outcome,
         u.provider_ref, u.happened_at, to_char(u.happened_at at time zone 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') as happened_exact,
         coalesce(c.charge, 0)::text as charge, coalesce(c.client_charge, 0)::text as client_charge,
         exists (select 1 from wallet.balance_row b where b.kind = 'sub_wallet' and b.account_id = $1 and b.sub_account_id = u.sub_account_id) as rebilled,
         (select jsonb_build_object('id', r.id, 'status', r.state, 'failure', r.failure) from wallet.reversal_request r
           where r.account_id = u.account_id and u.id = any(r.usage_ids) order by r.created_at desc limit 1) as reversal
    from wallet.usage_event u
    left join c on c.sub_account_id = u.sub_account_id and c.op_id = u.op_id
   where u.account_id = $1 and u.sub_account_id = any($2::uuid[])
     and ($3::text is null or u.item = $3)
     and ($4::date is null or u.happened_at >= $4::date)
     and ($5::date is null or u.happened_at < $5::date + 1)
     and ($6::boolean or u.outcome not in ('released', 'rejected'))";

fn usage_sql() -> String {
    format!("{USAGE_ROWS}\n   order by u.happened_at, u.id")
}

fn usage_page_sql() -> String {
    format!("{USAGE_ROWS}\n     and ($7::timestamptz is null or (u.happened_at, u.id) < ($7::timestamptz, $8::uuid))\n   order by u.happened_at desc, u.id desc\n   limit $9")
}

fn usage_totals_sql() -> String {
    format!(
        "
  select count(*)::int as count, coalesce(sum(t.charge::numeric), 0)::text as charge,
         coalesce(sum(t.client_charge::numeric) filter (where t.rebilled), 0)::text as client_charge, coalesce(bool_or(t.rebilled), false) as rebilled
    from ({USAGE_ROWS}) t"
    )
}

const MARGIN_SQL: &str = "
  with c as (
    select l.sub_account_id, l.op_id,
           coalesce(sum(case when l.kind = 'credit' then -l.amount else l.amount end) filter (where l.ledger = 'USD'), 0) as charge,
           coalesce(sum(case when l.kind = 'credit' then -l.amount else l.amount end) filter (where l.ledger <> 'USD'), 0) as client_charge,
           bool_or(l.ledger <> 'USD') as rebilled
      from wallet.line l
     where l.sub_account_id = any($2::uuid[]) and l.kind in ('settle', 'charge', 'credit')
     group by l.sub_account_id, l.op_id)
  select u.sub_account_id, to_char(u.happened_at at time zone 'UTC', $5) as period, u.item,
         sum(u.quantity)::text as units, sum(coalesce(c.charge, 0))::text as charge, sum(coalesce(c.client_charge, 0))::text as client_charge,
         coalesce(c.rebilled, false) as rebilled
    from wallet.usage_event u
    left join c on c.sub_account_id = u.sub_account_id and c.op_id = u.op_id
   where u.account_id = $1 and u.sub_account_id = any($2::uuid[])
     and u.happened_at >= $3::date and u.happened_at < $4::date + 1
   group by u.sub_account_id, period, u.item, coalesce(c.rebilled, false)
   order by period, u.sub_account_id, u.item, rebilled";

const SUMMARY_BY: [&str; 3] = ["sub-account", "item", "month"];
const SUMMARY_MONTHS: i64 = 13;

fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ => {
            if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 {
                29
            } else {
                28
            }
        }
    }
}

fn add_months(day: &str, months: i64) -> String {
    let mut parts = day.split('-').map(|p| p.parse::<i64>().unwrap_or(0));
    let y = parts.next().unwrap_or(0);
    let m = parts.next().unwrap_or(1);
    let d = parts.next().unwrap_or(1);
    let index = y * 12 + (m - 1) + months;
    let (fy, fm) = (index.div_euclid(12), index.rem_euclid(12) + 1);
    format!("{fy:04}-{fm:02}-{:02}", d.min(days_in_month(fy, fm)))
}

fn filter_params(account_id: &str, f: &Filter) -> Vec<Param> {
    vec![Param::from(account_id), Param::array(&f.subs), Param::from(f.item.clone()), Param::from(f.from.clone()), Param::from(f.to.clone()), Param::from(f.released)]
}

fn usage_out(row: &Row, ours: bool, client_currency: Option<&str>) -> Value {
    let outcome = text_of(row, "outcome");
    let rebilled = row.bool("rebilled") == Some(true);
    let num = |c: &str| number_value(row.str(c).and_then(|t| t.parse::<f64>().ok()).unwrap_or(0.0));
    json!({
        "id": text_of(row, "id"),
        "subAccountId": text_of(row, "sub_account_id"),
        "opId": text_of(row, "op_id"),
        "item": text_of(row, "item"),
        "direction": text_of(row, "direction"),
        "units": num("quantity"),
        "unitsOut": num("quantity_out"),
        "priceVersion": row.value("price_version"),
        "outcome": outcome,
        "charge": if ours { money_text(&text_of(row, "charge"), USD) } else { Value::Null },
        "clientCharge": match (rebilled, client_currency) { (true, Some(c)) => money_text(&text_of(row, "client_charge"), c), _ => Value::Null },
        "ownProvider": outcome == "own_key",
        "providerRef": row.str("provider_ref"),
        "happenedAt": iso_of(row, "happened_at"),
        "reversal": if ours { row.value("reversal") } else { Value::Null },
    })
}

async fn reads_ours(deps: &Deps, ctx: &Ctx) -> Result<bool, Error> {
    let Some(sub) = &ctx.tenant.sub_account_id else { return Ok(true) };
    let w = deps.service()?;
    Ok(shown_prices(&w, &ctx.tenant.account_id, sub, &[]).await?.is_none())
}

async fn usage_list(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let f = usage_filter(&deps, &ctx, &input).await?;
    let ours = ctx.tenant.sub_account_id.is_none();
    let pool = migrator(&deps)?;
    let client_currency = rebilling_currency(&pool, &ctx.tenant.account_id).await?;
    let key = input_key("wallet.usage.list", &input);
    let position = read_position(input.get("cursor").and_then(Value::as_str), &key)?;
    let limit = input.get("limit").and_then(Value::as_i64).unwrap_or(50);
    let filter = filter_params(&ctx.tenant.account_id, &f);
    let mut page = filter.clone();
    page.push(Param::from(position.after.as_ref().map(|a| a.at.clone())));
    page.push(Param::from(position.after.as_ref().map(|a| a.id.clone())));
    page.push(Param::from(limit + 1));
    let found = pool.query(&usage_page_sql(), &page).await?;
    let rows = &found[..found.len().min(usize::try_from(limit).unwrap_or(0))];
    let totals = pool.first(&usage_totals_sql(), &filter).await?;
    let rebilled = totals.as_ref().and_then(|t| t.bool("rebilled")) == Some(true);
    let cursor = match rows.last() {
        Some(last) if found.len() > rows.len() => json!(write_list_position(
            &ListPosition {
                offset: position.offset + i64::try_from(rows.len()).unwrap_or(0),
                as_of: None,
                after: Some(ListAfter { at: text_of(last, "happened_exact"), id: text_of(last, "id") }),
                count: None,
            },
            &key
        )),
        _ => Value::Null,
    };
    let count = totals.as_ref().and_then(|t| t.i64("count")).unwrap_or(0);
    let charge = totals.as_ref().and_then(|t| t.str("charge")).unwrap_or_else(|| "0".into());
    let client_charge = totals.as_ref().and_then(|t| t.str("client_charge")).unwrap_or_else(|| "0".into());
    Ok(json!({
        "usage": rows.iter().map(|r| usage_out(r, ours, client_currency.as_deref())).collect::<Vec<_>>(),
        "cursor": cursor,
        "totals": {
            "count": count,
            "charge": if ours { money_text(&charge, USD) } else { Value::Null },
            "clientCharge": match (rebilled, &client_currency) { (true, Some(c)) => money_text(&client_charge, c), _ => Value::Null },
        },
    }))
}

struct MarginRow {
    sub_account_id: String,
    period: String,
    item: String,
    units: M,
    charge: M,
    client_charge: M,
    rebilled: bool,
}

async fn margin_rows(pool: &Pool, account_id: &str, f: &Filter, from: &str, to: &str, format: &str) -> Result<Vec<MarginRow>, Error> {
    let found = pool
        .query(MARGIN_SQL, &[Param::from(account_id), Param::array(&f.subs), Param::from(from), Param::from(to), Param::from(format)])
        .await?;
    Ok(found
        .iter()
        .map(|r| MarginRow {
            sub_account_id: text_of(r, "sub_account_id"),
            period: text_of(r, "period"),
            item: text_of(r, "item"),
            units: m_of(r, "units"),
            charge: m_of(r, "charge"),
            client_charge: m_of(r, "client_charge"),
            rebilled: r.bool("rebilled") == Some(true),
        })
        .collect())
}

async fn rebilling_usage(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let f = usage_filter(&deps, &ctx, &input).await?;
    let pool = migrator(&deps)?;
    let client_currency = rebilling_currency(&pool, &ctx.tenant.account_id).await?;
    let from = opt_str(&input, "from").unwrap_or_default();
    let to = opt_str(&input, "to").unwrap_or_default();
    let format = if input.get("by").and_then(Value::as_str) == Some("month") { "YYYY-MM" } else { "YYYY-MM-DD" };
    let wanted = opt_str(&input, "kind");
    let found = margin_rows(&pool, &ctx.tenant.account_id, &f, &from, &to, format).await?;
    let mut rows: IndexMap<String, (String, String, &'static str, M, M, Option<M>)> = IndexMap::new();
    for r in &found {
        let Some(kind) = kind_of(&r.item) else { continue };
        if wanted.as_deref().is_some_and(|w| w != kind) {
            continue;
        }
        let key = format!("{}:{}:{kind}:{}", r.sub_account_id, r.period, r.rebilled);
        let row = rows.entry(key).or_insert_with(|| (r.sub_account_id.clone(), r.period.clone(), kind, 0, 0, None));
        row.3 += r.units;
        row.4 += r.charge;
        if r.rebilled && client_currency.is_some() {
            row.5 = Some(row.5.unwrap_or(0) + r.client_charge);
        }
    }
    Ok(json!({
        "rows": rows.values().map(|(sub, period, kind, units, cost, charged)| json!({
            "subAccountId": sub,
            "period": period,
            "kind": kind,
            "units": super::common::num(*units),
            "cost": money(*cost, USD),
            "charged": match (charged, &client_currency) { (Some(c), Some(cur)) => money(*c, cur), _ => Value::Null },
        })).collect::<Vec<_>>(),
    }))
}

async fn usage_summary(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let f = usage_filter(&deps, &ctx, &input).await?;
    let from = opt_str(&input, "from").unwrap_or_default();
    let to = opt_str(&input, "to").unwrap_or_default();
    let by = opt_str(&input, "by").unwrap_or_default();
    let end = add_months(&from, SUMMARY_MONTHS);
    if to >= end {
        return Err(invalid("to", &format!("A summary covers {SUMMARY_MONTHS} months at most: end the range before {end}.")).into());
    }
    let ours = ctx.tenant.sub_account_id.is_none();
    let pool = migrator(&deps)?;
    let client_currency = rebilling_currency(&pool, &ctx.tenant.account_id).await?;
    let found = margin_rows(&pool, &ctx.tenant.account_id, &f, &from, &to, "YYYY-MM").await?;
    let mut rows: IndexMap<String, (M, M, Option<M>)> = IndexMap::new();
    let mut total: M = 0;
    for r in &found {
        let key = match by.as_str() {
            "sub-account" => r.sub_account_id.clone(),
            "month" => r.period.clone(),
            _ => kind_of(&r.item).unwrap_or("other").to_owned(),
        };
        let row = rows.entry(key).or_insert((0, 0, None));
        row.0 += r.units;
        row.1 += r.charge;
        total += r.charge;
        if r.rebilled && client_currency.is_some() {
            row.2 = Some(row.2.unwrap_or(0) + r.client_charge);
        }
    }
    let our_order = reads_ours(&deps, &ctx).await?;
    let weight = |r: &(M, M, Option<M>)| if our_order { r.1 } else { r.2.unwrap_or(0) };
    let mut entries: Vec<(String, (M, M, Option<M>))> = rows.into_iter().collect();
    entries.sort_by(|(ka, a), (kb, b)| {
        if by == "month" || weight(a) == weight(b) {
            return if ka < kb { Ordering::Less } else { Ordering::Greater };
        }
        if weight(a) > weight(b) { Ordering::Less } else { Ordering::Greater }
    });
    Ok(json!({
        "by": by,
        "from": from,
        "to": to,
        "rows": entries.iter().map(|(key, (units, charge, client))| json!({
            "key": key,
            "units": units.to_string(),
            "charge": if ours { money(*charge, USD) } else { Value::Null },
            "clientCharge": match (client, &client_currency) { (Some(c), Some(cur)) => money(*c, cur), _ => Value::Null },
        })).collect::<Vec<_>>(),
        "total": if ours { money(total, USD) } else { Value::Null },
    }))
}

async fn usage_export(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let f = usage_filter(&deps, &ctx, &input).await?;
    let ours = ctx.tenant.sub_account_id.is_none();
    let pool = migrator(&deps)?;
    let client_currency = rebilling_currency(&pool, &ctx.tenant.account_id).await?;
    let found = pool.query(&usage_sql(), &filter_params(&ctx.tenant.account_id, &f)).await?;
    let rows: Vec<Value> = found.iter().map(|r| usage_out(r, ours, client_currency.as_deref())).collect();
    let named = pool.query("select id, name from sub_accounts where account_id = $1 and id = any($2::uuid[]) and purged_at is null", &[Param::from(ctx.tenant.account_id.as_str()), Param::array(&f.subs)]).await?;
    let names: HashMap<String, String> = named.iter().map(|r| (text_of(r, "id"), text_of(r, "name"))).collect();
    let amount = |money: &Value| money["currency"].as_str().map_or(Value::Null, |currency| json!(written_micros(micros_of(&money["amountMicros"]) as i64, currency)));
    let header = [
        "id", "subAccountId", "subAccount", "opId", "item", "itemName", "direction", "units", "unitsOut", "priceVersion", "outcome", "charge", "clientCharge", "currency", "clientCurrency", "providerRef",
        "happenedAt",
    ];
    let mut lines: Vec<Vec<Value>> = vec![header.iter().map(|h| json!(h)).collect()];
    for u in &rows {
        lines.push(vec![
            u["id"].clone(),
            u["subAccountId"].clone(),
            json!(names.get(u["subAccountId"].as_str().unwrap_or_default()).map_or(words("wallet.spend.removed"), String::as_str)),
            u["opId"].clone(),
            u["item"].clone(),
            json!(item_name(u["item"].as_str().unwrap_or_default())),
            u["direction"].clone(),
            u["units"].clone(),
            u["unitsOut"].clone(),
            u["priceVersion"].clone(),
            u["outcome"].clone(),
            amount(&u["charge"]),
            amount(&u["clientCharge"]),
            u["charge"]["currency"].clone(),
            u["clientCharge"]["currency"].clone(),
            u["providerRef"].clone(),
            u["happenedAt"].clone(),
        ]);
    }
    let now = deps.now();
    let export_id = uuidv7(now);
    let p = principal_of(&ctx);
    let sub = opt_str(&input, "subAccountId").or_else(|| ctx.tenant.sub_account_id.clone());
    let csv = to_csv(&lines);
    let (from, to) = (opt_str(&input, "from"), opt_str(&input, "to"));
    let count = i64::try_from(rows.len()).unwrap_or(0);
    db_of(&ctx)?
        .query(
            "insert into wallet.usage_export (account_id, id, sub_account_id, from_day, to_day, row_count, csv, principal_kind, principal_id, created_at)
         values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
            &[
                Param::from(ctx.tenant.account_id.as_str()),
                Param::from(export_id.as_str()),
                Param::from(sub.clone()),
                Param::from(from.clone()),
                Param::from(to.clone()),
                Param::from(count),
                Param::from(csv.as_str()),
                Param::from(p.kind.as_str()),
                Param::from(p.id.as_str()),
                at(now),
            ],
        )
        .await?;
    let mut after = json!({ "subAccountId": sub, "item": opt_str(&input, "item"), "from": from, "to": to, "count": count });
    if !f.released {
        after["released"] = json!(false);
    }
    ctx.activity.change(ChangeLine::new("wallet-usage-export", export_id.clone(), None, after.as_object().cloned(), None, 1));
    let range = if from.is_some() || to.is_some() {
        format!("-{}-to-{}", from.as_deref().unwrap_or("start"), to.as_deref().unwrap_or("now"))
    } else {
        format!("-{}", &iso_ms(now)[..10])
    };
    Ok(json!({ "id": export_id, "status": "finished", "count": count, "fileId": null, "fileName": format!("usage{range}.csv"), "csv": csv }))
}

async fn reversals_create(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_operator(&ctx, "reverse a charge")?;
    let account_id = opt_str(&input, "accountId").unwrap_or_default();
    if account_id != ctx.tenant.account_id {
        return Err(not_found().into());
    }
    let reason = opt_str(&input, "reason").unwrap_or_default();
    let given: Vec<String> = input["usageIds"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default();
    let unique: Vec<String> = given.into_iter().collect::<BTreeSet<_>>().into_iter().collect();
    let answer = |id: &str, amount: &str, usage_ids: Vec<String>, state: &str, failure: Option<String>| {
        json!({ "id": id, "amount": money_text(amount, USD), "usageIds": sorted(usage_ids), "status": state, "failure": failure })
    };
    let pool = migrator(&deps)?;
    let held = pool
        .query(
            &format!(
                "select distinct {REQUEST_COLUMNS} from wallet.reversal_request r join wallet.reversal_usage h on h.account_id = r.account_id and h.request_id = r.id
            where h.account_id = $1 and h.usage_id = any($2::uuid[])"
            ),
            &[Param::from(account_id.as_str()), Param::array(&unique)],
        )
        .await?;
    if let [same] = held.as_slice()
        && same_set(&ids_of(same, "usage_ids"), &unique)
        && text_of(same, "reason") == reason
    {
        ctx.activity.keep();
        return Ok(answer(&text_of(same, "id"), &text_of(same, "amount"), ids_of(same, "usage_ids"), &text_of(same, "state"), same.str("failure")));
    }
    if !held.is_empty() {
        let which = if held.len() == 1 { "some of these usage events" } else { "these usage events" };
        let listed: Vec<String> = held.iter().map(|r| format!("{}, {}", text_of(r, "id"), text_of(r, "state"))).collect();
        return Err(invalid("usageIds", &format!("A reversal of {which} was already asked for ({}).", listed.join("; "))).into());
    }
    let request_id = uuidv7(deps.now());
    let asked = match db_of(&ctx)?.query("select wallet.reversal_ask($1, $2::uuid[], $3)::text as total", &[Param::from(request_id.as_str()), Param::array(&unique), Param::from(reason.as_str())]).await {
        Ok(r) => r.first().and_then(|row| row.str("total")).unwrap_or_else(|| "0".into()),
        Err(error) => {
            if matches!(error.code(), Some("22000" | "23505")) {
                return Err(invalid("usageIds", error.message()).into());
            }
            return Err(error.into());
        }
    };
    let total: M = asked.parse().unwrap_or(0);
    let after = json!({ "amount": money(total, USD), "usageIds": unique, "reason": reason, "status": "requested" });
    ctx.activity.change(ChangeLine::new("wallet-reversal", request_id.clone(), None, after.as_object().cloned(), None, 1));
    Ok(answer(&request_id, &total.to_string(), unique, "requested", None))
}

async fn reversals_get(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let in_sub = ctx.tenant.sub_account_id.clone();
    if in_sub.is_some() && ctx.tenant.principal.kind != PrincipalKind::Operator {
        return Err(not_found().into());
    }
    let r = migrator(&deps)?
        .first(
            &format!("select {REQUEST_COLUMNS} from wallet.reversal_request r where r.account_id = $1 and r.id = $2"),
            &[Param::from(ctx.tenant.account_id.as_str()), Param::from(input["id"].as_str().unwrap_or_default())],
        )
        .await?;
    let Some(r) = r else { return Err(not_found().into()) };
    let hidden = match r.str("sub_account_id") {
        None => in_sub.is_some(),
        Some(sub) => !reach(&ctx).await?.contains(&sub),
    };
    if hidden {
        return Err(not_found().into());
    }
    Ok(json!({
        "id": text_of(&r, "id"),
        "amount": money_text(&text_of(&r, "amount"), USD),
        "usageIds": sorted(ids_of(&r, "usage_ids")),
        "reason": text_of(&r, "reason"),
        "status": text_of(&r, "state"),
        "failure": r.str("failure"),
        "askedAt": iso_of(&r, "created_at"),
        "answeredAt": iso_of(&r, "answered_at"),
    }))
}

async fn reconciliation_list(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_operator(&ctx, "read the reconciliation with providers")?;
    let day = opt_str(&input, "day");
    let pool = migrator(&deps)?;
    let open = pool
        .query(
            "select o.provider, o.provider_ref, to_char(o.day, 'YYYY-MM-DD') as day, o.reason, o.created_at, u.id as usage_id,
                (select sum(case when l.kind = 'credit' then -l.amount else l.amount end) from wallet.line l where l.sub_account_id = u.sub_account_id and l.op_id = u.op_id and l.ledger = 'USD' and l.kind in ('settle', 'charge', 'credit'))::text as amount
           from wallet.reconciliation_open o
           left join wallet.usage_event u on u.provider = o.provider and u.provider_ref = o.provider_ref
          where ($1::date is null or o.day = $1::date) order by o.day, o.provider, o.provider_ref",
            &[Param::from(day.clone())],
        )
        .await?;
    let mut items: Vec<Value> = open
        .iter()
        .map(|o| {
            let provider = text_of(o, "provider");
            let provider_ref = text_of(o, "provider_ref");
            json!({
                "id": derived_id(&["wallet-reconciliation", &provider, &provider_ref]),
                "day": text_of(o, "day"),
                "provider": provider,
                "kind": match text_of(o, "reason").as_str() { "unattributed" => "unattributed", "never priced" => "never-priced", _ => "missing" },
                "usageId": o.str("usage_id"),
                "providerRef": provider_ref,
                "amount": money_text(&o.str("amount").unwrap_or_else(|| "0".into()), USD),
                "providerStatus": null,
                "openSince": iso_of(o, "created_at"),
            })
        })
        .collect();
    let below = pool
        .query(
            "select provider, provider_ref, to_char(day, 'YYYY-MM-DD') as day, usage_id, shortfall::text, first_seen from wallet.loss_check
          where shortfall > 0 and ($1::date is null or day = $1::date) order by day, provider, provider_ref",
            &[Param::from(day.clone())],
        )
        .await?;
    for b in &below {
        let (provider, provider_ref, d) = (text_of(b, "provider"), text_of(b, "provider_ref"), text_of(b, "day"));
        items.push(json!({
            "id": derived_id(&["wallet-loss-check", &provider, &provider_ref, &d]),
            "day": d,
            "provider": provider,
            "kind": "below-cost",
            "usageId": b.str("usage_id"),
            "providerRef": provider_ref,
            "amount": money_text(&text_of(b, "shortfall"), USD),
            "providerStatus": null,
            "openSince": iso_of(b, "first_seen"),
        }));
    }
    if input.get("open") != Some(&json!(true)) {
        let adjusted = pool
            .query(
                "select provider, to_char(day, 'YYYY-MM-DD') as day, adjust::text from wallet.reconciled_day
            where adjust <> 0 and right(provider, 5) <> ':fees' and ($1::date is null or day = $1::date) order by day, provider",
                &[Param::from(day.clone())],
            )
            .await?;
        for t in &adjusted {
            let (provider, d) = (text_of(t, "provider"), text_of(t, "day"));
            items.push(json!({
                "id": derived_id(&["wallet-reconciliation-adjust", &provider, &d]),
                "day": d,
                "provider": provider,
                "kind": "cost-adjust",
                "usageId": null,
                "providerRef": null,
                "amount": money_text(&text_of(t, "adjust"), USD),
                "providerStatus": null,
                "openSince": null,
            }));
        }
    }
    let key = input_key("wallet.reconciliation.list", &input);
    let from = match input.get("cursor").and_then(Value::as_str) {
        None => 0,
        Some(cursor) => read_cursor(cursor, &key)?,
    };
    let limit = input.get("limit").and_then(Value::as_i64).unwrap_or(50);
    let len = i64::try_from(items.len()).unwrap_or(0);
    let start = usize::try_from(from.min(len)).unwrap_or(0);
    let end = usize::try_from((from + limit).min(len)).unwrap_or(0).max(start);
    Ok(json!({ "items": items[start..end].to_vec(), "cursor": if from + limit < len { json!(write_cursor(from + limit, &key)) } else { Value::Null } }))
}

pub fn register_reversal_hooks(deps: &Arc<Deps>) {
    let deps = deps.clone();
    register_kind_hooks(
        "wallet-reversal",
        KindHooks {
            logged_as: Some(Arc::new(move |ctx, _place, line, _hidden| {
                let deps = deps.clone();
                Box::pin(async move {
                    if reads_ours(&deps, &ctx).await? {
                        return Ok(line);
                    }
                    let Value::Object(mut out) = line else { return Ok(line) };
                    out.insert("amount".into(), Value::Null);
                    Ok(Value::Object(out))
                })
            })),
            ..KindHooks::default()
        },
        "wallet",
    );
}

pub fn usage_tools(deps: &Arc<Deps>) -> Vec<Tool> {
    let read = || UndoRule::none("A read changes nothing.");
    let billing = |action| Permission { module: "billing", action };
    let status = || z::enumeration(&["requested", "applied", "failed"]);
    vec![
        Tool {
            name: "wallet.usage.list",
            title: "List usage and charges",
            description: "Lists usage events (texts, calls, AI replies), newest first, a page at a time (pass the cursor for the next), with units, the price book version and what each was charged: at our prices for Account staff, and at the Account's prices when it rebills the Sub-account. Totals cover the whole filter and equal the ledger's postings. Days are UTC. released: false leaves out attempts that used nothing and cost nothing (outcome released, or rejected in older data: a text or email that failed before it went out, an AI step that never ran), as the Wallet page does; they are listed by default.",
            input: page_input().extend([
                ("subAccountId", id().optional()),
                ("item", z::string().optional()),
                ("from", local_date().optional()),
                ("to", local_date().optional()),
                ("released", z::query_boolean().optional()),
            ]),
            output: page("usage", usage_event()).extend([("totals", z::object([("count", z::number().int()), ("charge", money_shape().nullable()), ("clientCharge", money_shape().nullable())]))]),
            scope: ToolScope::Either,
            tables: vec![],
            action_class: ActionClass::Read,
            undo: read(),
            principals: PRINCIPALS.to_vec(),
            permission: billing(RoleAction::View),
            copy: not_copied(),
            examples: vec![json!({})],
            handler: tool_handler(deps, usage_list),
            ..Tool::default()
        },
        Tool {
            name: "wallet.usage.summary",
            title: "Sum usage and charges",
            description: "Sums usage and its charges over a range of UTC days (13 months at most), by Sub-account, by kind of usage (texts, calls, email, ai, numbers, registrations, other) or by month (YYYY-MM): units, our charge (Account staff only) and the client's charge when rebilled. Use it to see where spend goes; use wallet.usage.list for the events themselves.",
            input: z::object([("from", local_date()), ("to", local_date()), ("subAccountId", id().optional()), ("by", z::enumeration(&SUMMARY_BY))]),
            output: z::object([
                ("by", z::enumeration(&SUMMARY_BY)),
                ("from", local_date()),
                ("to", local_date()),
                ("rows", z::array(z::object([("key", z::string()), ("units", z::string()), ("charge", money_shape().nullable()), ("clientCharge", money_shape().nullable())]))),
                ("total", money_shape().nullable()),
            ]),
            scope: ToolScope::Either,
            tables: vec![],
            action_class: ActionClass::Read,
            undo: read(),
            principals: PRINCIPALS.to_vec(),
            permission: billing(RoleAction::View),
            copy: not_copied(),
            examples: vec![json!({ "from": "2026-11-01", "to": "2026-11-30", "by": "sub-account" })],
            handler: tool_handler(deps, usage_summary),
            ..Tool::default()
        },
        Tool {
            name: "wallet.rebilling.usage",
            title: "Sum usage for the rebilling margin",
            description: "Usage per Sub-account in reach, UTC day or month and kind of usage (texts, calls, email, AI, numbers, registrations): units, what it cost the Account at our prices and what the client was charged at the Account's prices (null for usage it was not charged for, which is a row of its own), from the usage events and the ledger. Nested in rebilling.report only.",
            input: z::object([
                ("from", local_date()),
                ("to", local_date()),
                ("subAccountId", id().optional()),
                ("kind", z::enumeration(&REBILL_KINDS).optional()),
                ("by", z::enumeration(&["day", "month"]).optional()),
            ]),
            output: z::object([(
                "rows",
                z::array(z::object([
                    ("subAccountId", id()),
                    ("period", z::string()),
                    ("kind", z::enumeration(&REBILL_KINDS)),
                    ("units", z::number().int()),
                    ("cost", money_shape()),
                    ("charged", money_shape().nullable()),
                ])),
            )]),
            scope: ToolScope::Account,
            tables: vec![],
            action_class: ActionClass::Read,
            undo: read(),
            principals: PRINCIPALS.to_vec(),
            permission: Permission { module: "rebilling", action: RoleAction::View },
            nested_in: Some(vec!["rebilling.report"]),
            copy: not_copied(),
            examples: vec![json!({ "from": "2026-11-01", "to": "2026-11-05" })],
            handler: tool_handler(deps, rebilling_usage),
            ..Tool::default()
        },
        Tool {
            name: "wallet.usage.export",
            title: "Export usage and charges",
            description: "Exports usage events and their charges as a CSV, with wallet.usage.list's filters and rules (every match, not one page), released included: the file comes back in the answer (fileName, csv) for the person who asked, at Account scope and in a Sub-account alike. charge and clientCharge are exact decimals in the currency beside them, and each row names its Sub-account (subAccount) and item (itemName). Every export is a disclosure, so an internal agent waits for a person's approval.",
            input: z::object([
                ("subAccountId", id().optional()),
                ("item", z::string().optional()),
                ("from", local_date().optional()),
                ("to", local_date().optional()),
                ("released", z::boolean().optional()),
            ]),
            output: export_job().extend([("fileName", z::string()), ("csv", z::string())]),
            scope: ToolScope::Either,
            tables: vec!["wallet.usage_export"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("An export is a disclosure; it cannot be taken back."),
            principals: PRINCIPALS.to_vec(),
            permission: billing(RoleAction::Export),
            sensitive: Some(Sensitivity::always(SensitiveKind::BulkExport)),
            copy: not_copied(),
            examples: vec![json!({})],
            handler: tool_handler(deps, usage_export),
            ..Tool::default()
        },
        Tool {
            name: "wallet.reversals.create",
            title: "Reverse charges we caused",
            description: "An Operator, with the Account's approval for the case, asks for charges our fault caused to be reversed back to the Account row, as a new entry. The request is recorded at once and the Wallet applies it within seconds: status says requested, applied or failed (with why), as wallet.reversals.get reads and wallet.usage.list shows on each usage event. An Owner asks support for one.",
            input: z::object([("accountId", id()), ("usageIds", z::array(id()).min(1)), ("reason", z::string().trim().min(1))]),
            output: z::object([("id", id()), ("amount", money_shape()), ("usageIds", z::array(id())), ("status", status()), ("failure", z::string().nullable())]),
            scope: ToolScope::Either,
            tables: vec!["wallet.reversal_request", "wallet.reversal_usage"],
            action_class: ActionClass::Compensatable,
            undo: UndoRule::none("A reversal is a correction; it is not undone."),
            principals: WITH_OPERATORS.to_vec(),
            permission: billing(RoleAction::Edit),
            copy: not_copied(),
            examples: vec![json!({ "accountId": EXAMPLE_ID, "usageIds": [EXAMPLE_ID], "reason": "Sent twice by a bug" })],
            handler: tool_handler(deps, reversals_create),
            ..Tool::default()
        },
        Tool {
            name: "wallet.reversals.get",
            title: "Get a service reversal",
            description: "Reads a service reversal asked for with wallet.reversals.create: its amount, usage events and reason, and its status: requested until the Wallet applies it, within seconds, then applied, or failed with why. For Operators and Account staff.",
            input: z::object([("id", id())]),
            output: z::object([
                ("id", id()),
                ("amount", money_shape()),
                ("usageIds", z::array(id())),
                ("reason", z::string()),
                ("status", status()),
                ("failure", z::string().nullable()),
                ("askedAt", instant()),
                ("answeredAt", instant().nullable()),
            ]),
            scope: ToolScope::Either,
            tables: vec![],
            action_class: ActionClass::Read,
            undo: read(),
            principals: WITH_OPERATORS.to_vec(),
            permission: billing(RoleAction::View),
            copy: not_copied(),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: tool_handler(deps, reversals_get),
            ..Tool::default()
        },
        Tool {
            name: "wallet.reconciliation.list",
            title: "List the reconciliation with providers",
            description: "Operators only: the daily reconciliation of our usage against each provider, with ids and amounts and never message text or Contact details. Customers never see it.",
            input: page_input().extend([("day", local_date().optional()), ("open", z::boolean().optional())]),
            output: page("items", reconciliation_item()),
            scope: ToolScope::Either,
            tables: vec![],
            action_class: ActionClass::Read,
            undo: read(),
            principals: WITH_OPERATORS.to_vec(),
            permission: Permission { module: "operations", action: RoleAction::View },
            copy: not_copied(),
            examples: vec![json!({})],
            handler: tool_handler(deps, reconciliation_list),
            ..Tool::default()
        },
    ]
}
