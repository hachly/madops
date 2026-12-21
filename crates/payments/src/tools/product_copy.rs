// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::{Ctx, kept};
use madops_base::error::Error;
use madops_base::params;
use madops_base::tool::{ActionClass, RoleAction, Tool, ToolNeed, handler};
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};

use crate::common::{catalogue_copy, db_of, invalid, not_found, pay_tool, place_of, sales_account, sql_rows};
use crate::schemas::{EXAMPLE_ID, id, money_input_schema, money_schema, product, product_seo, recurring, usd};
use crate::store::{product_out, product_row};
use crate::tools::catalogue::{add_product, change_product, handle_taken};
use crate::util::{arr, get, n, st};

fn key() -> Schema {
    z::string().min(1).max(100)
}

fn options() -> Schema {
    z::array(z::object([("option", z::string().min(1)), ("values", z::array(z::string().min(1)).min(1))]))
}

fn details_answered() -> Vec<(&'static str, Schema)> {
    vec![
        ("collection", z::string().nullable().default(Value::Null)),
        ("taxCode", z::string().nullable().default(Value::Null)),
        ("seo", product_seo().default(json!({ "title": null, "description": null, "handle": null }))),
    ]
}

fn details_given() -> Vec<(&'static str, Schema)> {
    vec![("collection", z::string().nullable().optional()), ("taxCode", z::string().nullable().optional()), ("seo", product_seo().partial().optional())]
}

fn definition_of(money: Schema, details: Vec<(&'static str, Schema)>) -> Schema {
    let mut shape = vec![("name", z::string().trim().min(1)), ("description", z::string().nullable().default(Value::Null)), ("allowBackorders", z::boolean().default(false))];
    shape.extend(details);
    shape.push(("prices", z::array(z::object([("key", key().optional()), ("amount", money.clone()), ("recurring", recurring().nullable().default(Value::Null))]))));
    shape.push(("options", options().default(json!([]))));
    shape.push((
        "variants",
        z::array(z::object([
            ("options", z::record(z::string(), z::string())),
            ("stock", z::whole_number_in(Some(0.0), None).nullable().default(Value::Null)),
            ("price", money.nullable().default(Value::Null)),
        ]))
        .default(json!([])),
    ));
    z::object(shape)
}

pub fn product_definition() -> Schema {
    definition_of(money_schema(), details_answered())
}

fn product_definition_input() -> Schema {
    definition_of(money_input_schema(), details_given())
}

async fn export_product(ctx: &Ctx, id: &str) -> Result<Value, Error> {
    let place = place_of(ctx)?;
    let db = db_of(ctx)?;
    let row = product_row(db, &place, id, false, false).await?.ok_or_else(not_found)?;
    let p = product_out(db, &place, &row, Some(&ctx.visibility)).await?;
    let prices: Vec<Value> = arr(&p, "prices")
        .iter()
        .filter(|x| get(x, "active").as_bool() == Some(true))
        .map(|x| json!({ "key": get(x, "id"), "amount": get(x, "amount"), "recurring": get(x, "recurring") }))
        .collect();
    let variants: Vec<Value> = arr(&p, "variants").iter().map(|v| json!({ "options": get(v, "options"), "stock": get(v, "stock"), "price": get(v, "price") })).collect();
    Ok(json!({
        "name": get(&p, "name"),
        "description": get(&p, "description"),
        "allowBackorders": get(&p, "allowBackorders"),
        "collection": get(&p, "collection"),
        "taxCode": get(&p, "taxCode"),
        "seo": get(&p, "seo"),
        "prices": prices,
        "options": get(&p, "options"),
        "variants": variants,
    }))
}

fn same_cycle(a: &Value, row: &Value) -> bool {
    if a.is_null() {
        return get(row, "interval").is_null();
    }
    let every = if get(row, "every").is_null() { 1 } else { n(row, "every") };
    !get(row, "interval").is_null() && get(row, "interval") == get(a, "interval") && get(a, "every").as_f64() == Some(every as f64)
}

fn variants_of(definition: &Value) -> Value {
    Value::Array(
        arr(definition, "variants")
            .iter()
            .map(|v| {
                let mut out = Map::new();
                out.insert("options".into(), get(v, "options").clone());
                out.insert("stock".into(), get(v, "stock").clone());
                if !get(v, "price").is_null() {
                    out.insert("price".into(), get(v, "price").clone());
                }
                Value::Object(out)
            })
            .collect(),
    )
}

async fn export_tool(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let id = st(&input, "id");
    let definition = export_product(&ctx, &id).await?;
    Ok(json!({ "id": id, "definition": definition }))
}

async fn copy(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let source = input.get("id").filter(|v| !v.is_null());
    let given = input.get("definition").filter(|v| !v.is_null());
    if source.is_none() == given.is_none() {
        return Err(invalid(if source.is_none() { "definition" } else { "id" }, "Name the product to copy (id) or give its definition, not both.").into());
    }
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let definition = match given {
        Some(d) => d.clone(),
        None => export_product(&ctx, source.and_then(Value::as_str).unwrap_or_default()).await?,
    };
    let definition_name = st(&definition, "name");
    let name = match input.get("name").and_then(Value::as_str) {
        Some(name) => name.to_owned(),
        None if source.is_none() => definition_name.clone(),
        None => format!("{definition_name} (copy)"),
    };
    let keys: Vec<String> = arr(&definition, "prices")
        .iter()
        .enumerate()
        .map(|(i, p)| p.get("key").and_then(Value::as_str).map_or_else(|| format!("price-{i}"), str::to_owned))
        .collect();
    let into = input.get("into").and_then(Value::as_str);
    let mut changed = true;
    let seo_given = definition.get("seo");
    let handle_free = match seo_given.and_then(|s| s.get("handle")).and_then(Value::as_str) {
        Some(handle) => !handle_taken(db, &place, handle, into).await?,
        None => true,
    };
    let seo = seo_given.map(|s| {
        let mut out = Map::new();
        if let Some(title) = s.get("title") {
            out.insert("title".into(), title.clone());
        }
        if let Some(description) = s.get("description") {
            out.insert("description".into(), description.clone());
        }
        if let Some(handle) = s.get("handle").filter(|_| handle_free) {
            out.insert("handle".into(), handle.clone());
        }
        Value::Object(out)
    });
    let mut details = Map::new();
    if let Some(collection) = definition.get("collection") {
        details.insert("collection".into(), collection.clone());
    }
    if let Some(tax_code) = definition.get("taxCode") {
        details.insert("taxCode".into(), tax_code.clone());
    }
    if let Some(seo) = seo {
        details.insert("seo".into(), seo);
    }
    let id: String;
    let price_ids: Vec<Value>;
    match into {
        None => {
            let mut add = Map::new();
            add.insert("name".into(), json!(name));
            if !get(&definition, "description").is_null() {
                add.insert("description".into(), get(&definition, "description").clone());
            }
            let prices: Vec<Value> = arr(&definition, "prices")
                .iter()
                .map(|p| {
                    let mut price = Map::new();
                    price.insert("amount".into(), get(p, "amount").clone());
                    if !get(p, "recurring").is_null() {
                        price.insert("recurring".into(), get(p, "recurring").clone());
                    }
                    Value::Object(price)
                })
                .collect();
            add.insert("prices".into(), Value::Array(prices));
            add.insert("allowBackorders".into(), get(&definition, "allowBackorders").clone());
            add.extend(details);
            let made = add_product(&ctx, &Value::Object(add)).await?;
            id = st(&made, "id");
            price_ids = arr(&made, "priceIds").to_vec();
            if !arr(&definition, "options").is_empty() || !arr(&definition, "variants").is_empty() {
                change_product(&ctx, &json!({ "id": id, "options": get(&definition, "options"), "variants": variants_of(&definition) })).await?;
            }
        }
        Some(into) => {
            let product = product_row(db, &place, into, true, false).await?.ok_or_else(not_found)?;
            let product_id = st(&product, "id");
            let own = sql_rows(
                db,
                "SELECT * FROM payments.prices WHERE sub_account_id = $1 AND account_id = $2 AND product_id = $3 AND deleted_at IS NULL",
                params![place.sub_account_id.as_str(), place.account_id.as_str(), product_id.as_str()],
            )
            .await?;
            let parts = input.get("parts");
            let prices: Vec<Value> = arr(&definition, "prices")
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    let wanted = parts.and_then(|parts| parts.get(keys.get(i).map_or("", String::as_str)));
                    let earlier = wanted.and_then(|w| own.iter().find(|row| get(row, "id") == w));
                    let mut price = Map::new();
                    if let Some(earlier) = earlier.filter(|e| same_cycle(get(p, "recurring"), e)) {
                        price.insert("id".into(), get(earlier, "id").clone());
                    }
                    price.insert("amount".into(), get(p, "amount").clone());
                    if !get(p, "recurring").is_null() {
                        price.insert("recurring".into(), get(p, "recurring").clone());
                    }
                    price.insert("active".into(), json!(true));
                    Value::Object(price)
                })
                .collect();
            let mut change = Map::new();
            change.insert("id".into(), json!(product_id));
            change.insert("name".into(), json!(name));
            change.insert("description".into(), get(&definition, "description").clone());
            change.insert("prices".into(), Value::Array(prices));
            change.insert("options".into(), get(&definition, "options").clone());
            change.insert("variants".into(), variants_of(&definition));
            change.insert("allowBackorders".into(), get(&definition, "allowBackorders").clone());
            change.extend(details);
            let done = change_product(&ctx, &Value::Object(change)).await?;
            id = st(&done, "id");
            price_ids = arr(&done, "priceIds").to_vec();
            changed = n(&done, "changes") > 0;
        }
    }
    let row = product_row(db, &place, &id, false, false).await?.ok_or_else(not_found)?;
    let account = sales_account(db, &place).await?;
    let mut parts = Map::new();
    for (i, key) in keys.iter().enumerate() {
        if let Some(price_id) = price_ids.get(i) {
            parts.insert(key.clone(), price_id.clone());
        }
    }
    let parts: Map<String, Value> = madops_base::js::js_keys(&parts).into_iter().map(|k| (k.clone(), parts[k].clone())).collect();
    let mut out = crate::util::object(product_out(db, &place, &row, Some(&ctx.visibility)).await?);
    out.insert("parts".into(), Value::Object(parts));
    out.insert("paymentAccountId".into(), account.as_ref().map_or(Value::Null, |a| get(a, "id").clone()));
    let warnings: Vec<String> = match account {
        None => vec![format!("No Payment account here is ready to take payments, so \"{}\" sells nowhere until one is connected in Payments.", crate::util::js_string(get(&row, "name")))],
        Some(_) => Vec::new(),
    };
    out.insert("warnings".into(), json!(warnings));
    let out = Value::Object(out);
    Ok(if changed { out } else { kept(&ctx, out) })
}

pub fn tools() -> Vec<Tool> {
    vec![
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.products.export",
                title: "Export a product",
                description: "A product as Snapshots carry it: its name, description, prices on sale (in their own currency, one-time or recurring; none when nothing is on sale), options, variants with their stock and price, and whether it takes backorders. Never its sales, tags, custom-field values, SKUs or the Payment account it sells through. payments.products.copy makes a product from it.",
                input: z::object([("id", id())]),
                output: z::object([("id", id()), ("definition", product_definition())]),
                tables: vec![],
                action_class: ActionClass::Read,
                copy: catalogue_copy(),
                examples: vec![json!({ "id": EXAMPLE_ID })],
                handler: handler(export_tool),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Create,
            Tool {
                name: "payments.products.copy",
                title: "Copy a product",
                description: "Makes a product here, on sale at once: a copy of one of this Sub-account's products (id), or from a definition payments.products.export answered (a Snapshot's), with its prices in their own currency, options and variants (each with a SKU of its own). It sells through this Sub-account's Payment account (paymentAccountId), and warnings says when none is ready yet. With into, the definition replaces that product's name, description, prices, options and variants instead (a Snapshot applied again): parts names the prices it copied before by key, which it keeps, and a new amount on a price already sold makes a new price while the old one stops selling, as payments.products.update does; that needs edit in Payments. Undo takes the copy away.",
                input: z::object([
                    ("id", id().optional()),
                    ("definition", product_definition_input().optional()),
                    ("name", z::string().trim().min(1).optional()),
                    ("into", id().optional().describe("A product of this Sub-account to change to match the definition, instead of making one.")),
                    ("parts", z::record(key(), id()).optional().describe("With into: the product's own price ids from before, by the definition's price keys, so those prices are kept.")),
                ]),
                output: product().extend([("parts", z::record(z::string(), id())), ("paymentAccountId", id().nullable()), ("warnings", z::array(z::string()))]),
                tables: vec!["payments.products", "payments.prices", "payments.variants", "records", "record_state"],
                action_class: ActionClass::Reversible,
                needs: vec![ToolNeed { action: RoleAction::Edit, module: None, for_: "changing a product (into)", when: Some(Arc::new(|input: &Value| input.get("into").is_some())) }],
                copy: catalogue_copy(),
                examples: vec![
                    json!({ "id": EXAMPLE_ID }),
                    json!({ "definition": { "name": "Starter kit", "prices": [{ "amount": usd(49.0) }, { "amount": usd(19.0), "recurring": { "interval": "month", "every": 1 } }] } }),
                ],
                handler: handler(copy),
                ..Tool::default()
            },
        ),
    ]
}
