// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use madops_base::context::{Ctx, kept};
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::params;
use madops_base::record::Place;
use madops_base::seams::payment_providers::{ListProductsRequest, ProviderError, ProviderPrice};
use madops_base::tool::{ActionClass, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::common::{account_of, can_take_payments, catalogue_copy, db_of, invalid, log_place, not_found, pay_tool, place_of, provider_of, sales_account, snap_place, sql_one, sql_rows};
use crate::deps::deps;
use crate::money::is_whole_minor;
use crate::schemas::id;
use crate::tools::catalogue::{add_product, change_product};
use crate::util::{arr, get, n, num, s, st};

fn key_of(account: &Value, id: &str) -> String {
    format!("{}:{}:{id}", st(account, "provider"), st(account, "provider_account_id"))
}

fn price_in(p: &ProviderPrice) -> Value {
    let mut out = Map::new();
    out.insert("amount".into(), json!({ "amountMicros": p.amount_micros, "currency": p.currency }));
    if let Some(recurring) = &p.recurring {
        out.insert("recurring".into(), json!({ "interval": recurring.interval, "every": recurring.every }));
    }
    Value::Object(out)
}

async fn keep(ctx: &Ctx, db: &Db, place: &Place, kind: &str, id: &str, key: &str) -> Result<(), Error> {
    let before = snap_place(db, kind, place, id).await?;
    db.query(
        &format!(
            "UPDATE payments.{} SET import_key = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            if kind == "product" { "products" } else { "prices" }
        ),
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id, key],
    )
    .await?;
    log_place(ctx, kind, place, id, before.as_ref()).await?;
    Ok(())
}

async fn import_products(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let account_id = s(&input, "paymentAccountId");
    let account = match &account_id {
        None => sales_account(db, &place).await?,
        Some(id) => account_of(db, &ctx.tenant, id, false).await?,
    };
    let Some(account) = account else {
        if account_id.is_some() {
            return Err(not_found().into());
        }
        return Err(invalid("paymentAccountId", "This Sub-account has no ready Payment account to import products from: connect one in Payments first.").into());
    };
    if !can_take_payments(&account) {
        return Err(invalid("paymentAccountId", "That Payment account is not ready, so its products cannot be read yet.").into());
    }
    let provider = provider_of(&deps, &st(&account, "provider")).await?;
    let cursor = s(&input, "cursor");
    let request = ListProductsRequest { provider_account_id: st(&account, "provider_account_id"), cursor: cursor.clone(), limit: Some(n(&input, "limit")) };
    let page = match provider.list_products(request).await {
        None => return Err(invalid("paymentAccountId", format!("{} keeps no catalogue that can be imported here.", provider.title())).into()),
        Some(Ok(page)) => page,
        Some(Err(ProviderError::Refusal(refusal))) => {
            return Err(invalid(if cursor.is_none() { "paymentAccountId" } else { "cursor" }, format!("{} would not list the products: {}", provider.title(), refusal.message)).into());
        }
        Some(Err(ProviderError::Failed(error))) => return Err(error),
    };
    let mut products: Vec<Value> = Vec::new();
    let mut skipped: Vec<Value> = Vec::new();
    for theirs in &page.products {
        let prices: Vec<&ProviderPrice> = theirs.prices.iter().filter(|p| p.amount_micros >= 0 && is_whole_minor(p.amount_micros, &p.currency)).collect();
        let product_key = key_of(&account, &theirs.id);
        let ours = sql_one(
            db,
            "SELECT id, name, trashed_at FROM payments.products WHERE sub_account_id = $1 AND account_id = $2 AND import_key = $3 AND deleted_at IS NULL FOR UPDATE",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), product_key.as_str()],
        )
        .await?;
        let Some(ours) = ours else {
            if prices.is_empty() {
                let reason = if theirs.prices.is_empty() { "It has no price on sale with a fixed amount." } else { "Its prices are not whole amounts of their currency." };
                skipped.push(json!({ "providerProductId": theirs.id, "name": theirs.name, "reason": reason }));
                continue;
            }
            let mut add = Map::new();
            add.insert("name".into(), json!(theirs.name));
            if let Some(description) = &theirs.description {
                add.insert("description".into(), json!(description));
            }
            add.insert("prices".into(), Value::Array(prices.iter().map(|p| price_in(p)).collect()));
            let made = add_product(&ctx, &Value::Object(add)).await?;
            let made_id = st(&made, "id");
            keep(&ctx, db, &place, "product", &made_id, &product_key).await?;
            let price_ids = arr(&made, "priceIds");
            for (i, price) in prices.iter().enumerate() {
                if let Some(id) = price_ids.get(i).and_then(Value::as_str) {
                    keep(&ctx, db, &place, "price", id, &key_of(&account, &price.id)).await?;
                }
            }
            products.push(json!({ "id": made_id, "providerProductId": theirs.id, "name": theirs.name, "result": "created", "pricesAdded": prices.len() }));
            continue;
        };
        let ours_id = st(&ours, "id");
        let known = sql_rows(
            db,
            "SELECT * FROM payments.prices WHERE sub_account_id = $1 AND account_id = $2 AND product_id = $3 ORDER BY position, id",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), ours_id.as_str()],
        )
        .await?;
        let keys: HashSet<String> = known.iter().filter_map(|p| s(p, "import_key")).collect();
        let fresh: Vec<&&ProviderPrice> = prices.iter().filter(|p| !keys.contains(&key_of(&account, &p.id))).collect();
        if fresh.is_empty() || !get(&ours, "trashed_at").is_null() {
            products.push(json!({ "id": ours_id, "providerProductId": theirs.id, "name": get(&ours, "name"), "result": "unchanged", "pricesAdded": 0 }));
            continue;
        }
        let on_sale: Vec<&Value> = known.iter().filter(|p| get(p, "deleted_at").is_null() && get(p, "active").as_bool() == Some(true)).collect();
        let mut listed: Vec<Value> = on_sale
            .iter()
            .map(|p| {
                let mut price = Map::new();
                price.insert("id".into(), get(p, "id").clone());
                price.insert("amount".into(), json!({ "amountMicros": num(get(p, "amount_micros")), "currency": get(p, "currency") }));
                if !get(p, "interval").is_null() {
                    price.insert("recurring".into(), json!({ "interval": get(p, "interval"), "every": if get(p, "every").is_null() { 1 } else { n(p, "every") } }));
                }
                price.insert("active".into(), json!(true));
                Value::Object(price)
            })
            .collect();
        listed.extend(fresh.iter().map(|p| price_in(p)));
        let changed = change_product(&ctx, &json!({ "id": ours_id, "prices": listed })).await?;
        let price_ids = arr(&changed, "priceIds");
        for (i, price) in fresh.iter().enumerate() {
            if let Some(id) = price_ids.get(on_sale.len() + i).and_then(Value::as_str) {
                keep(&ctx, db, &place, "price", id, &key_of(&account, &price.id)).await?;
            }
        }
        products.push(json!({ "id": ours_id, "providerProductId": theirs.id, "name": get(&ours, "name"), "result": "prices-added", "pricesAdded": fresh.len() }));
    }
    let any_changed = products.iter().any(|p| get(p, "result").as_str() != Some("unchanged"));
    let out = json!({ "products": products, "skipped": skipped, "cursor": page.cursor });
    Ok(if any_changed { out } else { kept(&ctx, out) })
}

pub fn tools() -> Vec<Tool> {
    vec![pay_tool(
        RoleAction::Create,
        Tool {
            name: "payments.products.import",
            title: "Import products from the payment provider",
            description: "Brings in the products a Payment account already has at its provider (Stripe), a page at a time: each product on sale there with its prices on sale, in their own currency, one-time or recurring with their interval. A product imported before is not made again and keeps its name, description and prices as they are here; it only gains the prices the provider has added since. A price that is tiered, metered or has no fixed amount is left out, and a product with no price to bring is skipped, with the reason. Nothing changes at the provider. Pass the cursor answered to bring the next page; null means all were read.",
            input: z::object([
                ("paymentAccountId", id().optional().describe("The Payment account to import from; left out, the one new sales use.")),
                ("cursor", z::string().min(1).max(200).optional()),
                ("limit", z::whole_number_in(Some(1.0), Some(50.0)).default(20)),
            ]),
            output: z::object([
                (
                    "products",
                    z::array(z::object([
                        ("id", id()),
                        ("providerProductId", z::string()),
                        ("name", z::string()),
                        ("result", z::enumeration(&["created", "prices-added", "unchanged"])),
                        ("pricesAdded", z::number().int()),
                    ])),
                ),
                ("skipped", z::array(z::object([("providerProductId", z::string()), ("name", z::string()), ("reason", z::string())]))),
                ("cursor", z::string().nullable()),
            ]),
            tables: vec!["payments.products", "payments.prices", "records", "record_state"],
            action_class: ActionClass::Reversible,
            copy: catalogue_copy(),
            examples: vec![json!({})],
            handler: handler(import_products),
            ..Tool::default()
        },
    )]
}
