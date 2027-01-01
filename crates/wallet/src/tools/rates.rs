// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::json::iso_ms;
use madops_base::pricing::VOICE_ITEMS;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolScope, UndoRule};
use madops_base::z;
use serde_json::{Value, json};

use super::common::{PRINCIPALS, USD, money_text, not_copied, tool_handler};
use crate::deps::Deps;
use crate::prices::kind_of;

fn rate_out() -> z::Schema {
    z::object([
        ("item", z::string().describe("The price book item usage is charged as: sms.out, voice.out.us.alaska, number.local.month.gb")),
        ("kind", z::enumeration(&["texts", "calls", "email", "ai", "numbers", "registrations", "other"]).describe("What it is for, as rebilling groups usage")),
        ("label", z::string().describe("The route in words")),
        ("unit", z::string().describe("What one unit is: segment, message, minute, month, fee, lookup or drop")),
        ("per", z::number().int().describe("How many units the price is for")),
        ("price", z::object([("amountMicros", z::number().int()), ("currency", z::string())]).describe("Our price for `per` units, carrier fees included, in millionths of US dollars")),
        ("effectiveFrom", z::string().describe("When this price took effect")),
        ("holdsUntil", z::string().nullable().describe("Until when it prices new usage unless the import confirms it again")),
        (
            "route",
            z::object([("destinationPrefixes", z::array(z::string())), ("callerPrefixes", z::array(z::string()))])
                .nullable()
                .describe("A call route's number prefixes: the destination's, and the caller's (ALL for any)"),
        ),
    ])
}

async fn list(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let w = deps.service()?;
    w.reload_prices().await?;
    let at = w.now();
    let item_start = input.get("item").and_then(Value::as_str);
    let kind = input.get("kind").and_then(Value::as_str);
    let rates: Vec<Value> = w
        .rates(at, Some(&ctx.tenant.account_id))
        .await?
        .into_iter()
        .filter(|r| {
            let item = r["item"].as_str().unwrap_or_default();
            !item.starts_with(VOICE_ITEMS) && item_start.is_none_or(|s| item.starts_with(s)) && kind.is_none_or(|k| kind_of(item) == Some(k))
        })
        .map(|r| {
            let item = r["item"].as_str().unwrap_or_default();
            let detail = &r["detail"];
            let route = &detail["route"];
            json!({
                "item": item,
                "kind": kind_of(item).unwrap_or("other"),
                "label": detail["label"],
                "unit": detail["unit"],
                "per": r["per"],
                "price": money_text(r["price"].as_str().unwrap_or("0"), USD),
                "effectiveFrom": r["validFrom"].as_i64().map(iso_ms),
                "holdsUntil": r["freshUntil"].as_i64().map(iso_ms),
                "route": if route.is_null() { Value::Null } else { json!({ "destinationPrefixes": route["destinationPrefixes"], "callerPrefixes": route["originationPrefixes"] }) },
            })
        })
        .collect();
    Ok(json!({ "rates": rates, "asOf": iso_ms(at) }))
}

pub fn rate_tools(deps: &Arc<Deps>) -> Vec<Tool> {
    vec![Tool {
        name: "wallet.rates.list",
        title: "List usage rates",
        description: "Use this to see what usage costs from the Wallet now: every rate we publish for texts, MMS, call minutes, a number’s month, A2P fees and lookups, at the price to this Account (its Plan’s margins), in millionths of US dollars, carrier fees included, each with its route, the date it took effect and until when it holds. A route with no rate here has no price, and its usage is refused. What a minute with an AI agent costs is in live-ai-agents.voices.list. Narrow it by kind or by an item’s start (sms.out).",
        asked_as: vec!["rates", "price list", "usage prices", "what does a text cost", "call price", "number price"],
        input: z::object([("kind", z::enumeration(&["texts", "calls", "numbers", "registrations"]).optional()), ("item", z::string().max(96).optional().describe("Only items starting with this"))]),
        output: z::object([("rates", z::array(rate_out())), ("asOf", z::string())]),
        scope: ToolScope::Account,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("A read changes nothing."),
        principals: PRINCIPALS.to_vec(),
        permission: Permission { module: "billing", action: RoleAction::View },
        copy: not_copied(),
        examples: vec![json!({}), json!({ "kind": "texts" })],
        handler: tool_handler(deps, list),
        ..Tool::default()
    }]
}
