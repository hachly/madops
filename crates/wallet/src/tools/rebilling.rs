// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::context::Ctx;
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::record::state::{RecordUndoTarget, Restored};
use madops_base::record::util::Place;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolScope, UndoRule};
use madops_base::z;
use serde_json::{Value, json};

use super::common::{PRINCIPALS, invalid, migrator, money, not_copied, tool_handler};
use super::shapes::{currency, id, money as money_shape};
use super::views::sub_wallet;
use crate::deps::Deps;
use crate::prices::{REBILL_KINDS, kind_of};

pub const REBILLING_KIND: &str = "wallet-rebilling";

const OPENED: i64 = 1;

async fn apply(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let account_id = ctx.tenant.account_id.clone();
    let Some(sub_account_id) = ctx.tenant.sub_account_id.clone() else { return Err(invalid("subAccountId", "Rebilling applies in one Sub-account.").into()) };
    ctx.activity.keep();
    let w = deps.service()?;
    let cur = input["currency"].as_str().unwrap_or_default().to_owned();
    let marked = input["kinds"].as_array().is_some_and(|kinds| kinds.iter().any(|k| !k["markupBps"].is_null()));
    if marked && w.per_usd(&cur).await?.is_none() {
        return Err(invalid(
            "currency",
            &format!(
                "No exchange rate for {cur} can be read now. Rebill in US dollars, or in a currency the European Central Bank publishes."
            ),
        )
        .into());
    }
    let open = sub_wallet(&migrator(&deps)?, &account_id, &sub_account_id).await?.is_some();
    if open {
        w.reload_prices().await?;
    }
    let prices = if open { w.rebilled_prices(&sub_account_id, Some(&account_id)).await? } else { Vec::new() };
    Ok(json!({
        "subAccountId": sub_account_id,
        "currency": cur,
        "prices": prices.iter().map(|(item, price)| json!({ "item": item, "kind": kind_of(item), "price": money(*price, &cur) })).collect::<Vec<_>>(),
    }))
}

pub fn rebilling_tools(deps: &Arc<Deps>) -> Vec<Tool> {
    let kind_price = z::object([("kind", z::enumeration(&REBILL_KINDS)), ("markupBps", z::number().int().gte(10_000).lte(1_000_000).nullable())]);
    let price = z::object([("item", z::string()), ("kind", z::enumeration(&REBILL_KINDS).nullable()), ("price", money_shape())]);
    vec![Tool {
        name: "wallet.rebilling.apply",
        title: "Apply a Sub-account's rebilling to the Wallet",
        description: "Answers a Sub-account's prices now, which the Wallet works out at each charge from the rebilling setting that wins for the Sub-account; its Sub-account Wallet opens from the committed setting when first read or spent. Only rebilling.set calls it, nested in the Sub-account it rebills.",
        input: z::object([("currency", currency()), ("kinds", z::array(kind_price).min(1))]),
        output: z::object([("subAccountId", id()), ("currency", currency()), ("prices", z::array(price))]),
        scope: ToolScope::SubAccount,
        nested_in: Some(vec!["rebilling.set", "clients.bulk.step"]),
        tables: vec!["wallet.balance_row"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        principals: PRINCIPALS.to_vec(),
        permission: Permission { module: "billing", action: RoleAction::ManageSettings },
        copy: not_copied(),
        examples: vec![json!({ "currency": "USD", "kinds": [{ "kind": "texts", "markupBps": 20_000 }] })],
        handler: tool_handler(deps, apply),
        ..Tool::default()
    }]
}

pub struct RebillingUndo(pub Arc<Deps>);

#[async_trait]
impl RecordUndoTarget for RebillingUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        Some(("billing".to_owned(), RoleAction::ManageSettings))
    }

    async fn lock_version(&self, _db: &Db, place: &Place, _record_id: &str) -> Result<Option<i64>, Error> {
        if place.sub_account_id.is_empty() {
            return Ok(None);
        }
        Ok(sub_wallet(&migrator(&self.0)?, &place.account_id, &place.sub_account_id).await?.map(|_| OPENED))
    }

    async fn restore(&self, _db: &Db, _place: &Place, _record_id: &str, _state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        Ok(Restored { version: OPENED, ..Restored::default() })
    }
}
