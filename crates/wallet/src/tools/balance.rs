// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::Arc;

use madops_base::context::Ctx;
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::json::iso_ms;
use madops_base::tenant::{PrincipalKind, is_internal_agent};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolScope, UndoRule};
use madops_base::z;
use serde_json::{Map, Value, json};

use super::common::{PRINCIPALS, USD, db_of, decimals_of, failed, invalid, iso_of, m_of, migrator, money, money_text, not_copied, not_found, reach, service, spend_reach, sub_in_reach, sub_name, text_of, tool_handler, utc_month};
use super::shapes::{id, money as money_shape, reservation, wallet_view};
use super::views::{account_spent_since, account_wallet, in_units, sub_auto_recharge, sub_wallet, sub_wallet_out, summary_lines, top_ups_waiting};
use crate::db::Pool;
use crate::deps::Deps;
use crate::money::M;

pub const EXAMPLE_ID: &str = "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b";

fn up_to_minor(amount: M, currency: &str) -> M {
    let step = 10i128.pow(6 - decimals_of(currency));
    let n = amount + step - 1;
    (n / step) * step
}

async fn alert_level_of(db: &Db, account_id: &str, sub_account_id: Option<&str>) -> Result<Value, Error> {
    let r = db
        .query(
            "select level::text, currency from wallet.alert_setting where account_id = $1 and sub_account_id is not distinct from $2::uuid",
            &[Param::from(account_id), Param::from(sub_account_id.map(str::to_owned))],
        )
        .await?;
    Ok(match r.first() {
        Some(row) => match row.str("level") {
            Some(level) => money_text(&level, &text_of(row, "currency")),
            None => Value::Null,
        },
        None => Value::Null,
    })
}

fn summarise(ctx: &Ctx) -> bool {
    let kind = ctx.tenant.principal.kind;
    z::model_call(ctx.surface.as_str(), kind.as_str(), is_internal_agent(kind))
}

async fn wallet_get(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let account_id = ctx.tenant.account_id.clone();
    let month = utc_month(deps.now());
    let since = madops_base::json::parse_instant_ms(&format!("{month}-01T00:00:00Z")).unwrap_or(0);
    let summarise = summarise(&ctx);
    let pool = migrator(&deps)?;
    let named = input.get("subAccountId").and_then(Value::as_str).map(str::to_owned);
    if let Some(scope) = ctx.tenant.sub_account_id.clone() {
        if named.as_ref().is_some_and(|n| *n != scope) {
            return Err(not_found().into());
        }
        service(&deps)?.ensure_rebilled_wallet(&account_id, &scope, false).await.map_err(failed)?;
        let own = sub_wallet(&pool, &account_id, &scope).await?;
        let w = service(&deps)?;
        let held = w.balance_owing(&account_id).await.map_err(failed)?;
        let account_pays = held.account_row - held.short > 0;
        let slice = pool
            .query(
                "select (b.available - coalesce((select sum(d.slice_amount) from wallet.deferred_charge d
                     where d.account_id = b.account_id and d.sub_account_id = b.sub_account_id and d.applied_at is null), 0))::text as free
             from wallet.balance_row b where b.account_id = $1 and b.kind = 'slice' and b.sub_account_id = $2",
                &[Param::from(account_id.as_str()), Param::from(scope.as_str())],
            )
            .await
            .map_err(failed)?;
        let bought = deps.bought_from_us();
        let pays_here = account_pays || slice.first().map_or(0, |r| m_of(r, "free")) > 0 || !(bought("twilio") || bought("ses"));
        let mut out = Map::new();
        out.insert("account".into(), Value::Null);
        out.insert("accountPays".into(), json!(account_pays));
        out.insert("paysHere".into(), json!(pays_here));
        let db = db_of(&ctx)?;
        match &own {
            Some(own) => {
                let mut sub = sub_wallet_out(own);
                sub.insert("alertLevel".into(), alert_level_of(db, &account_id, Some(&scope)).await?);
                sub.insert("autoRecharge".into(), sub_auto_recharge(&deps, db, &account_id, &scope).await?);
                sub.insert("topUpsWaiting".into(), Value::Array(top_ups_waiting(&pool, &account_id, Some(&scope)).await?));
                out.insert("subAccountWallet".into(), Value::Object(sub));
            }
            None => {
                out.insert("subAccountWallet".into(), Value::Null);
                out.insert(
                    "note".into(),
                    json!(format!(
                        "{} has no Sub-account Wallet: its usage is paid from the Account Wallet, from its Budget slice. Read the balance and the slice at Account scope (with no Sub-account chosen), which an Account Admin or a connection that covers the whole Account can.",
                        sub_name(&pool, &scope).await?
                    )),
                );
            }
        }
        if summarise {
            out.insert("summary".into(), json!({ "month": month, "subAccounts": summary_lines(&pool, &account_id, std::slice::from_ref(&scope), since, false).await? }));
        }
        return Ok(Value::Object(out));
    }
    let ids = reach(&ctx).await?;
    let db = db_of(&ctx)?;
    let mut sub = Value::Null;
    if let Some(named) = &named {
        sub_in_reach(&ctx, named).await?;
        service(&deps)?.ensure_rebilled_wallet(&account_id, named, false).await.map_err(failed)?;
        let Some(found) = sub_wallet(&pool, &account_id, named).await? else {
            let name = sub_name(&pool, named).await?;
            return Err(invalid("subAccountId", &format!("{name} has no Sub-account Wallet: this Account does not rebill {name}, so its usage is paid from its Budget slice.")).into());
        };
        let mut view = sub_wallet_out(&found);
        view.insert("alertLevel".into(), alert_level_of(db, &account_id, Some(named)).await?);
        view.insert("autoRecharge".into(), sub_auto_recharge(&deps, db, &account_id, named).await?);
        view.insert("topUpsWaiting".into(), Value::Array(top_ups_waiting(&pool, &account_id, Some(named)).await?));
        sub = Value::Object(view);
    }
    let mut account = account_wallet(&deps, db, &account_id, &ids).await?;
    let summary = if summarise {
        let left = account["balance"]["amountMicros"].as_f64().map_or(0, |n| n as M);
        let lines = match &named {
            None => summary_lines(&pool, &account_id, &ids, since, true).await?,
            Some(n) => summary_lines(&pool, &account_id, std::slice::from_ref(n), since, true).await?,
        };
        Some(json!({
            "month": month,
            "account": { "left": in_units(left, USD), "spentThisMonth": in_units(account_spent_since(&pool, &account_id, &spend_reach(&ctx, &pool).await?, since).await?, USD) },
            "subAccounts": lines,
        }))
    } else {
        None
    };
    if summarise {
        let slices = account["slices"].as_array().cloned().unwrap_or_default();
        account["slices"] = Value::Array(without_empty_trashed(&pool, &account_id, slices).await?);
    }
    account["alertLevel"] = alert_level_of(db, &account_id, None).await?;
    let mut out = Map::new();
    out.insert("account".into(), account);
    out.insert("subAccountWallet".into(), sub);
    if let Some(summary) = summary {
        out.insert("summary".into(), summary);
    }
    Ok(Value::Object(out))
}

const RESERVATION_COLUMNS: &str = "select id, account_id, sub_account_id, op_id, item, units::text, state, price_version, is_batch, rebill, unit_slice::text, unit_sub::text,
       extensions, created_at, closed_at";

async fn reservation_out(pool: &Pool, ctx: &Ctx, row: &Row) -> Result<Value, Error> {
    let id = text_of(row, "id");
    let op_id = text_of(row, "op_id");
    let sub = text_of(row, "sub_account_id");
    let sums = pool
        .query(
            "select ledger, kind, sum(amount)::text as amount from wallet.line
      where sub_account_id = $1
        and (op_id = $2 or op_id like $3 or op_id like $4 or op_id like $5
             or op_id in (select u.op_id from wallet.usage_event u where u.sub_account_id = $1 and u.reservation_id = $6))
      group by ledger, kind",
            &[
                Param::from(sub.as_str()),
                Param::from(op_id.as_str()),
                Param::from(format!("{op_id}:%")),
                Param::from(format!("{id}:ext:%")),
                Param::from(format!("expire:{id}:%")),
                Param::from(id.as_str()),
            ],
        )
        .await
        .map_err(failed)?;
    let is_batch = row.bool("is_batch") == Some(true);
    let units = m_of(row, "units");
    let split = |usd: bool| -> (M, M, M) {
        let (mut reserved, mut settled, mut released) = (0, 0, 0);
        for s in &sums {
            if (text_of(s, "ledger") == USD) != usd {
                continue;
            }
            let a = m_of(s, "amount");
            match text_of(s, "kind").as_str() {
                "reserve" => reserved += a,
                "settle" | "charge" => settled += a,
                "release" | "expire" => released += a,
                _ => {}
            }
        }
        if is_batch {
            reserved = units * m_of(row, if usd { "unit_slice" } else { "unit_sub" });
        }
        (reserved, settled, released)
    };
    let rebill = row.bool("rebill") == Some(true);
    let agency = if rebill {
        match sums.iter().map(|s| text_of(s, "ledger")).find(|l| l != USD) {
            Some(l) => Some(l),
            None => sub_wallet(pool, &text_of(row, "account_id"), &sub).await?.map(|w| w.currency),
        }
    } else {
        None
    };
    let currency = agency.map(|a| match a.rfind('-') {
        Some(at) => a[at + 1..].to_owned(),
        None => a,
    });
    let out = |x: (M, M, M), c: &str| json!({ "reserved": money(x.0, c), "settled": money(x.1, c), "released": money(x.2, c) });
    Ok(json!({
        "id": id,
        "subAccountId": sub,
        "opId": op_id,
        "item": text_of(row, "item"),
        "units": super::common::num(units),
        "state": text_of(row, "state"),
        "priceVersion": row.value("price_version"),
        "slice": if ctx.tenant.sub_account_id.is_none() { out(split(true), USD) } else { Value::Null },
        "subAccountWallet": match (&currency, rebill) { (Some(c), true) => out(split(false), c), _ => Value::Null },
        "extensions": row.value("extensions"),
        "createdAt": iso_of(row, "created_at"),
        "closedAt": iso_of(row, "closed_at"),
    }))
}

async fn without_empty_trashed(pool: &Pool, account_id: &str, slices: Vec<Value>) -> Result<Vec<Value>, Error> {
    let zero = |v: &Value, k: &str| v[k]["amountMicros"].as_f64() == Some(0.0);
    let empty: Vec<String> = slices.iter().filter(|x| zero(x, "available") && zero(x, "reserved")).filter_map(|x| x["subAccountId"].as_str().map(str::to_owned)).collect();
    if empty.is_empty() {
        return Ok(slices);
    }
    let r = pool
        .query("select id from sub_accounts where account_id = $1 and id = any($2::uuid[]) and deleted_at is not null", &[Param::from(account_id), Param::array(&empty)])
        .await
        .map_err(failed)?;
    let trashed: HashSet<String> = r.iter().map(|row| text_of(row, "id")).collect();
    Ok(slices.into_iter().filter(|x| !x["subAccountId"].as_str().is_some_and(|id| trashed.contains(id))).collect())
}

async fn reservations_get(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let pool = migrator(&deps)?;
    let r = pool
        .query(
            &format!("{RESERVATION_COLUMNS}\n           from wallet.reservation where id = $1 and account_id = $2"),
            &[Param::from(input["id"].as_str().unwrap_or_default()), Param::from(ctx.tenant.account_id.as_str())],
        )
        .await
        .map_err(failed)?;
    let Some(row) = r.first() else { return Err(not_found().into()) };
    sub_in_reach(&ctx, &text_of(row, "sub_account_id")).await?;
    reservation_out(&pool, &ctx, row).await
}

async fn settled_get(_deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let found = db_of(&ctx)?.query("SELECT wallet.offered_sub_account_settled($1::uuid) AS settled", &[Param::from(input["subAccountId"].as_str().unwrap_or_default())]).await?;
    match found.first().and_then(|r| r.bool("settled")) {
        Some(answer) => Ok(json!({ "settled": answer })),
        None => Err(not_found().into()),
    }
}

async fn reservations_list(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let named = input.get("subAccountId").and_then(Value::as_str).map(str::to_owned);
    if let Some(n) = &named {
        sub_in_reach(&ctx, n).await?;
    }
    let places = match (&named, &ctx.tenant.sub_account_id) {
        (Some(n), _) => vec![n.clone()],
        (None, Some(own)) => vec![own.clone()],
        (None, None) => reach(&ctx).await?,
    };
    let pool = migrator(&deps)?;
    let r = pool
        .query(
            &format!(
                "{RESERVATION_COLUMNS}
           from wallet.reservation
          where account_id = $1 and sub_account_id = any($2::uuid[]) and state in ('held', 'unknown')
          order by created_at, id
          limit 500"
            ),
            &[Param::from(ctx.tenant.account_id.as_str()), Param::array(&places)],
        )
        .await
        .map_err(failed)?;
    let mut reservations = Vec::new();
    for row in &r {
        reservations.push(reservation_out(&pool, &ctx, row).await?);
    }
    Ok(json!({ "reservations": reservations }))
}

async fn arrears_get(deps: Arc<Deps>, _input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Some(sub) = ctx.tenant.sub_account_id.clone() else { return Err(not_found().into()) };
    let found = service(&deps)?.arrears_of(&ctx.tenant.account_id, &sub).await.map_err(failed)?;
    Ok(json!({ "arrears": found.iter().map(|a| json!({ "wallet": a.wallet, "since": iso_ms(a.since), "owed": money(up_to_minor(a.owed, &a.currency), &a.currency) })).collect::<Vec<_>>() }))
}

const ROLE_HERE: &str = "
  select u.name, coalesce(r.name, initcap(p.built_in)) as role
    from users u
    left join sub_account_user_roles s on s.account_id = u.account_id and s.user_id = u.id and s.sub_account_id = $2::uuid
    left join account_user_roles a on a.account_id = u.account_id and a.user_id = u.id
    cross join lateral (select case when s.user_id is null or $3 then a.built_in else s.built_in end as built_in,
                               case when s.user_id is null or $3 then a.role_id else s.role_id end as role_id) p
    left join roles r on r.account_id = u.account_id and r.id = p.role_id and r.deleted_at is null
   where u.account_id = $1 and u.deactivated_at is null
     and ($3 or u.reach = 'all' or exists (select 1 from user_reach x where x.account_id = u.account_id and x.user_id = u.id and x.sub_account_id = $2::uuid))
     and permissions.role_allows(p.built_in, p.role_id, u.account_id, 'billing', 'create')
   order by (s.user_id is not null and not $3) desc, coalesce(p.built_in = 'owner', false) desc, coalesce(p.built_in = 'admin', false) desc, lower(u.name), u.id
   limit 20";

async fn topups_people(deps: Arc<Deps>, _input: Value, ctx: Ctx) -> Result<Value, Error> {
    let account_id = ctx.tenant.account_id.clone();
    let here = ctx.tenant.sub_account_id.clone();
    let pool = migrator(&deps)?;
    let own = match &here {
        Some(sub) => sub_wallet(&pool, &account_id, sub).await?.is_some(),
        None => false,
    };
    let rows = pool.query(ROLE_HERE, &[Param::from(account_id.as_str()), Param::from(here), Param::from(!own)]).await.map_err(failed)?;
    Ok(json!({
        "wallet": if own { "sub-account" } else { "account" },
        "people": rows.iter().map(|r| json!({ "name": text_of(r, "name"), "role": text_of(r, "role") })).collect::<Vec<_>>(),
    }))
}

pub fn balance_tools(deps: &Arc<Deps>) -> Vec<Tool> {
    let read = || UndoRule::none("A read changes nothing.");
    let billing_view = || Permission { module: "billing", action: RoleAction::View };
    vec![
        Tool {
            name: "wallet.get",
            title: "Read the Wallet",
            description: "Use this to see how much money is left and who pays, with this month's spend. At Account scope with no input, its summary gives the Account Wallet's balance and spend and, for each Sub-account, who pays, what is left and what it spent, in the currency's own unit. The rest is in millionths: the Account Wallet's row, every Budget slice, what is reserved, today's top-up limit and automatic top-up, and with subAccountId that Sub-account's Sub-account Wallet too. From a Sub-account: its own Sub-account Wallet only.",
            asked_as: vec!["how much is left", "who pays", "wallet balance", "balance", "money left"],
            input: z::object([("subAccountId", id().optional())]),
            output: wallet_view(),
            scope: ToolScope::Either,
            tables: vec![],
            action_class: ActionClass::Read,
            undo: read(),
            principals: PRINCIPALS.to_vec(),
            permission: billing_view(),
            copy: not_copied(),
            examples: vec![json!({})],
            handler: tool_handler(deps, wallet_get),
            ..Tool::default()
        },
        Tool {
            name: "wallet.topups.people",
            title: "Name who can top up the Wallet",
            description: "Names the people who can top up the Wallet that pays for usage here, with their Role, so someone who cannot see the Wallet knows whom to ask: in a Sub-account with its own Sub-account Wallet, those who may top it up there (wallet.client-topups.create); otherwise every Owner, Admin and Role of the Account that may top up the Account Wallet (wallet.topups.create). Names and Roles only, the Sub-account's own people first, then Owners, at most 20.",
            input: z::object([]),
            output: z::object([("wallet", z::enumeration(&["account", "sub-account"])), ("people", z::array(z::object([("name", z::string()), ("role", z::string())])))]),
            scope: ToolScope::Either,
            tables: vec![],
            action_class: ActionClass::Read,
            undo: read(),
            principals: PRINCIPALS.to_vec(),
            permission: Permission { module: "contacts", action: RoleAction::View },
            copy: not_copied(),
            examples: vec![json!({})],
            handler: tool_handler(deps, topups_people),
            ..Tool::default()
        },
        Tool {
            name: "wallet.reservations.get",
            title: "Read a reservation",
            description: "Reads one reservation of a paid operation: what it held, what settled and what was released, on the Budget slice at our prices (Account staff only) and on the Sub-account Wallet at the Account's prices.",
            input: z::object([("id", id())]),
            output: reservation(),
            scope: ToolScope::Either,
            tables: vec![],
            action_class: ActionClass::Read,
            undo: read(),
            principals: PRINCIPALS.to_vec(),
            permission: billing_view(),
            copy: not_copied(),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: tool_handler(deps, reservations_get),
            ..Tool::default()
        },
        Tool {
            name: "wallet.reservations.list",
            title: "List open reservations",
            description: "The reservations still open (held, or unknown while a provider's answer is awaited), oldest first: the money each holds back from what the Wallet can spend, on the Budget slice at our prices (Account staff only) and on the Sub-account Wallet at the Account's prices. In a Sub-account its own; at Account scope every Sub-account in reach, or the one named.",
            input: z::object([("subAccountId", id().optional())]),
            output: z::object([("reservations", z::array(reservation()))]),
            scope: ToolScope::Either,
            tables: vec![],
            action_class: ActionClass::Read,
            undo: read(),
            principals: PRINCIPALS.to_vec(),
            permission: billing_view(),
            copy: not_copied(),
            examples: vec![json!({}), json!({ "subAccountId": EXAMPLE_ID })],
            handler: tool_handler(deps, reservations_list),
            ..Tool::default()
        },
        Tool {
            name: "wallet.settled.get",
            title: "Ask whether a Sub-account's Wallet is settled",
            description: "Whether a Sub-account offered to this Account in a handover (or one of its own) has a Sub-account Wallet balance still to settle with its client: yes or no, never an amount.",
            input: z::object([("subAccountId", id())]),
            output: z::object([("settled", z::boolean())]),
            scope: ToolScope::Account,
            tables: vec![],
            action_class: ActionClass::Read,
            undo: read(),
            principals: PRINCIPALS.to_vec(),
            permission: billing_view(),
            copy: not_copied(),
            examples: vec![json!({ "subAccountId": EXAMPLE_ID })],
            handler: tool_handler(deps, settled_get),
            ..Tool::default()
        },
        Tool {
            name: "wallet.arrears.get",
            title: "Ask whether a Sub-account's Wallets are in arrears",
            description: "For the platform's jobs only: whether the Sub-account's Wallets owe carrier fees (a number's month, an A2P fee) they could not pay, as a charge waiting deferred or a balance below zero, and since when without a break: the Account's Wallet (through the Sub-account's Budget slice) and the Sub-account Wallet, oldest first, each with the least a top-up of it must bring to pay them off (`owed`, rounded up to the currency's minor unit). Paid off in full, a Wallet is no longer in arrears.",
            input: z::object([]),
            output: z::object([("arrears", z::array(z::object([("wallet", z::enumeration(&["account", "sub-account"])), ("since", z::string()), ("owed", money_shape())])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            undo: read(),
            principals: vec![PrincipalKind::System],
            settles: true,
            permission: billing_view(),
            copy: not_copied(),
            examples: vec![json!({})],
            handler: tool_handler(deps, arrears_get),
            ..Tool::default()
        },
    ]
}
