// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{Ctx, kept};
use madops_base::error::Error;
use madops_base::json::iso_ms;
use madops_base::params;
use madops_base::record::place_today;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::common::{RowPlace, db_of, invalid, lock_under, log_row, next_number, not_found, pay_tool, place_of, snap, sql_one, sql_rows, staff, take_referenced};
use crate::money::is_whole_minor;
use crate::pricing::{Priced, totals};
use crate::schemas::{currency, id, instant};
use crate::tools::invoices::{insert_invoice, visible_contact_or_missing};
use crate::util::{arr, get, n, s, st, unique};

const REMOVED_BY: &[&str] = &["imports.remove"];
const MAX_SAFE: f64 = 9_007_199_254_740_991.0;

fn priced_json(p: &Priced) -> Value {
    json!({ "lines": p.lines_json(), "currency": p.currency, "subtotal": p.subtotal, "tax": p.tax, "total": p.total, "discount": p.discount })
}

fn paid_ms(text: &str) -> i64 {
    madops_base::js::date_parse(text).unwrap_or(i64::MAX)
}

async fn add(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let contact_id = st(&input, "contactId");
    let external_id = st(&input, "externalId");
    take_referenced(&ctx, &place, &[Some(contact_id.clone())], &[]).await?;
    let done = sql_one(
        db,
        "SELECT id, invoice_id FROM payments.payments WHERE sub_account_id = $1 AND account_id = $2 AND import_key = $3 AND deleted_at IS NULL FOR UPDATE",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), external_id.as_str()],
    )
    .await?;
    if let Some(done) = &done {
        if let Some(invoice_id) = s(done, "invoice_id").filter(|i| !i.is_empty()) {
            return Ok(kept(&ctx, json!({ "invoiceId": invoice_id, "paymentId": get(done, "id") })));
        }
    }
    visible_contact_or_missing(&ctx, &place, &contact_id, "contact", false).await?;
    let amount = n(&input, "amountMicros");
    let cur = st(&input, "currency");
    if !is_whole_minor(amount, &cur) {
        return Err(invalid("amountMicros", "Give the amount in whole minor units, such as cents.").into());
    }
    let paid_at = paid_ms(&st(&input, "paidAt"));
    if paid_at > ctx.now() {
        return Err(invalid("paidAt", "A past payment was paid before now.").into());
    }
    let day = place_today(db, &place, paid_at).await?;
    let line = json!({
        "id": madops_base::ids::new_id(),
        "kind": "item",
        "productId": null,
        "priceId": null,
        "variantId": null,
        "description": s(&input, "description").unwrap_or_else(|| "Imported payment".to_owned()),
        "quantity": 1,
        "unitMicros": amount,
        "discountMicros": null,
        "taxRateBps": 0,
        "taxMicros": 0,
        "totalMicros": amount,
        "optional": false,
    });
    let priced = totals(&[line], &cur)?;
    let invoice = insert_invoice(
        &ctx,
        &place,
        &json!({ "contactId": contact_id, "priced": priced_json(&priced), "issuedOn": day, "dueOn": day, "allowPartial": false, "methods": [], "account": null, "kind": "invoice" }),
    )
    .await?;
    let invoice_id = st(&invoice, "id");
    let row_place = RowPlace::from(&place);
    let before = snap(db, "invoice", &row_place, &invoice_id, true).await?;
    let number = s(&input, "number");
    let taken = match &number {
        None => None,
        Some(number) => sql_one(db, "SELECT 1 FROM payments.invoices WHERE sub_account_id = $1 AND account_id = $2 AND number = $3", params![place.sub_account_id.as_str(), place.account_id.as_str(), number.as_str()]).await?,
    };
    db.execute(
        "UPDATE payments.invoices SET state = 'sent', paid_micros = total_micros, sent_at = $4, number = coalesce($5, number), version = version + 1
          WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), invoice_id.as_str(), iso_ms(paid_at), if taken.is_none() { number } else { None }],
    )
    .await?;
    log_row(&ctx, "invoice", &row_place, &invoice_id, before.as_ref()).await?;
    let payment_id = madops_base::ids::new_id();
    db.execute(
        "INSERT INTO payments.payments (sub_account_id, account_id, id, amount_micros, currency, method, status, contact_id, invoice_id, imported, import_key, created_at)
         VALUES ($1, $2, $3, $4, $5, 'other', 'succeeded', $6, $7, true, $8, $9)",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), payment_id.as_str(), amount, cur.as_str(), contact_id.as_str(), invoice_id.as_str(), external_id.as_str(), iso_ms(paid_at)],
    )
    .await?;
    log_row(&ctx, "payment", &row_place, &payment_id, None).await?;
    Ok(json!({ "invoiceId": invoice_id, "paymentId": payment_id }))
}

async fn add_order(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let contact_id = st(&input, "contactId");
    let external_id = st(&input, "externalId");
    take_referenced(&ctx, &place, &[Some(contact_id.clone())], &[]).await?;
    let done = sql_one(
        db,
        "SELECT id, order_id FROM payments.payments WHERE sub_account_id = $1 AND account_id = $2 AND import_key = $3 AND deleted_at IS NULL FOR UPDATE",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), external_id.as_str()],
    )
    .await?;
    if let Some(done) = &done {
        if let Some(order_id) = s(done, "order_id").filter(|i| !i.is_empty()) {
            return Ok(kept(&ctx, json!({ "orderId": order_id, "paymentId": get(done, "id") })));
        }
        return Err(invalid("externalId", "This row was imported already as something other than an order.").into());
    }
    visible_contact_or_missing(&ctx, &place, &contact_id, "contact", false).await?;
    let cur = st(&input, "currency");
    let asked = arr(&input, "lines");
    for (i, l) in asked.iter().enumerate() {
        if !is_whole_minor(n(l, "unitAmountMicros"), &cur) {
            return Err(invalid(format!("lines.{i}.unitAmountMicros"), "Give the amount in whole minor units, such as cents.").into());
        }
    }
    let placed_at = paid_ms(&st(&input, "placedAt"));
    if placed_at > ctx.now() {
        return Err(invalid("placedAt", "A past order was placed before now.").into());
    }
    let mut total = 0.0_f64;
    let lines: Vec<Value> = asked
        .iter()
        .map(|l| {
            let quantity = n(l, "quantity");
            let unit = n(l, "unitAmountMicros");
            let line_total = unit as f64 * quantity as f64;
            total += line_total;
            json!({
                "id": madops_base::ids::new_id(),
                "productId": null,
                "priceId": null,
                "variantId": null,
                "description": get(l, "name"),
                "quantity": quantity,
                "fulfilled": quantity,
                "unitMicros": unit,
                "totalMicros": if line_total.abs() <= MAX_SAFE { json!(line_total as i64) } else { json!(line_total) },
            })
        })
        .collect();
    if total <= 0.0 {
        return Err(invalid("lines", "A past order totals more than nothing.").into());
    }
    if total.abs() > MAX_SAFE {
        return Err(invalid("lines", "This order totals more than we can keep.").into());
    }
    let total = total as i64;
    let asked_number = s(&input, "number");
    let taken = match &asked_number {
        None => None,
        Some(number) => sql_one(db, "SELECT 1 FROM payments.orders WHERE sub_account_id = $1 AND account_id = $2 AND number = $3", params![place.sub_account_id.as_str(), place.account_id.as_str(), number.as_str()]).await?,
    };
    let number = match asked_number {
        Some(number) if taken.is_none() => number,
        _ => next_number(db, &place, "order", None).await?,
    };
    let order_id = madops_base::ids::new_id();
    db.execute(
        "INSERT INTO payments.orders (sub_account_id, account_id, id, number, contact_id, lines, currency, total_micros, imported, source, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, true, $9, $10)",
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            order_id.as_str(),
            number.as_str(),
            contact_id.as_str(),
            madops_base::json::stringify(&Value::Array(lines)),
            cur.as_str(),
            total,
            st(&input, "source"),
            iso_ms(placed_at)
        ],
    )
    .await?;
    let row_place = RowPlace::from(&place);
    log_row(&ctx, "order", &row_place, &order_id, None).await?;
    let payment_id = madops_base::ids::new_id();
    db.execute(
        "INSERT INTO payments.payments (sub_account_id, account_id, id, amount_micros, currency, method, status, contact_id, order_id, imported, import_key, created_at)
         VALUES ($1, $2, $3, $4, $5, 'other', 'succeeded', $6, $7, true, $8, $9)",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), payment_id.as_str(), total, cur.as_str(), contact_id.as_str(), order_id.as_str(), external_id.as_str(), iso_ms(placed_at)],
    )
    .await?;
    log_row(&ctx, "payment", &row_place, &payment_id, None).await?;
    Ok(json!({ "orderId": order_id, "paymentId": payment_id }))
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let ids = unique(arr(&input, "ids").iter().filter_map(|v| v.as_str().map(str::to_owned)));
    let held = params![place.sub_account_id.as_str(), place.account_id.as_str(), crate::util::ids(&ids)];
    let found = lock_under(
        &ctx,
        &place,
        "payment",
        &ids,
        || {
            sql_rows(
                db,
                "SELECT id, invoice_id, order_id FROM payments.payments WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND imported AND deleted_at IS NULL ORDER BY id FOR UPDATE",
                held,
            )
        },
        &[],
        &[],
    )
    .await?;
    if found.len() != ids.len() {
        return Err(not_found().into());
    }
    let row_place = RowPlace::from(&place);
    let gone = |v: &Option<crate::common::Snap>, extra: bool| v.as_ref().is_some_and(|s| s.value.get("deleted_at").is_none_or(Value::is_null) && extra);
    for p in &found {
        let pid = st(p, "id");
        let was = snap(db, "payment", &row_place, &pid, true).await?;
        db.execute("UPDATE payments.payments SET deleted_at = clock_timestamp(), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![place.sub_account_id.as_str(), place.account_id.as_str(), pid.as_str()])
            .await?;
        log_row(&ctx, "payment", &row_place, &pid, was.as_ref()).await?;
        if let Some(invoice_id) = s(p, "invoice_id").filter(|i| !i.is_empty()) {
            let inv = snap(db, "invoice", &row_place, &invoice_id, true).await?;
            if gone(&inv, true) {
                db.execute(
                    "UPDATE payments.invoices SET deleted_at = clock_timestamp(), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                    params![place.sub_account_id.as_str(), place.account_id.as_str(), invoice_id.as_str()],
                )
                .await?;
                log_row(&ctx, "invoice", &row_place, &invoice_id, inv.as_ref()).await?;
            }
        }
        if let Some(order_id) = s(p, "order_id").filter(|i| !i.is_empty()) {
            let order = snap(db, "order", &row_place, &order_id, true).await?;
            let imported = order.as_ref().is_some_and(|o| o.value.get("imported") == Some(&Value::Bool(true)));
            if gone(&order, imported) {
                db.execute(
                    "UPDATE payments.orders SET deleted_at = clock_timestamp(), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                    params![place.sub_account_id.as_str(), place.account_id.as_str(), order_id.as_str()],
                )
                .await?;
                log_row(&ctx, "order", &row_place, &order_id, order.as_ref()).await?;
            }
        }
    }
    Ok(json!({ "removed": found.iter().map(|p| get(p, "id").clone()).collect::<Vec<_>>() }))
}

pub fn tools() -> Vec<Tool> {
    let max_safe = MAX_SAFE;
    vec![
        pay_tool(
            RoleAction::Create,
            Tool {
                name: "payments.history.add",
                title: "Import a past payment",
                description: "For an Import: a payment a Contact made before, as history. It adds an invoice paid on that date by a payment marked imported, shown in the Contact's invoices and payments; no provider is asked, no card is charged, no receipt is sent and nothing is charged to the Wallet. A row imported again (the same externalId) adds nothing, unless the import that brought it in was removed.",
                input: z::object([
                    ("contactId", id()),
                    ("amountMicros", z::number().int().positive().max(max_safe)),
                    ("currency", currency()),
                    ("paidAt", instant()),
                    ("description", z::string().trim().min(1).max(500).optional()),
                    ("number", z::string().trim().min(1).max(40).optional()),
                    ("externalId", z::string().trim().min(1).max(200)),
                ]),
                output: z::object([("invoiceId", id()), ("paymentId", id())]),
                tables: vec!["payments.invoices", "payments.payments", "payments.sequences"],
                action_class: ActionClass::Reversible,
                principals: vec![PrincipalKind::Import],
                history: true,
                examples: vec![json!({ "contactId": "00000000-0000-7000-8000-000000000001", "amountMicros": 25_000_000, "currency": "USD", "paidAt": "2026-01-15T12:00:00Z", "externalId": "inv-1001" })],
                handler: handler(add),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Create,
            Tool {
                name: "payments.orders.history.add",
                title: "Import a past order",
                description: "For an Import: an order a Contact placed before, as history. It adds the order with its lines, marked imported with the import's source and paid on its date by a payment marked imported, shown in the Contact's orders and payments; no provider is asked, no card is charged, no receipt is sent, nothing is charged to the Wallet and no order trigger fires. A row imported again (the same externalId) adds nothing, unless the import that brought it in was removed.",
                input: z::object([
                    ("contactId", id()),
                    ("placedAt", instant()),
                    ("currency", currency()),
                    (
                        "lines",
                        z::array(z::object([
                            ("name", z::string().trim().min(1).max(500)),
                            ("quantity", z::number().int().min(1).max(1_000_000)),
                            ("unitAmountMicros", z::number().int().min(0).max(max_safe)),
                        ]))
                        .min(1)
                        .max(200),
                    ),
                    ("number", z::string().trim().min(1).max(40).optional()),
                    ("source", z::string().trim().min(1).max(200)),
                    ("externalId", z::string().trim().min(1).max(200)),
                ]),
                output: z::object([("orderId", id()), ("paymentId", id())]),
                tables: vec!["payments.orders", "payments.payments", "payments.sequences"],
                action_class: ActionClass::Reversible,
                principals: vec![PrincipalKind::Import],
                history: true,
                examples: vec![json!({ "contactId": "00000000-0000-7000-8000-000000000001", "placedAt": "2026-01-15T12:00:00Z", "currency": "USD", "lines": [{ "name": "Starter kit", "quantity": 1, "unitAmountMicros": 49_000_000 }], "source": "OtherCRM", "externalId": "order-1001" })],
                handler: handler(add_order),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Delete,
            Tool {
                name: "payments.history.remove",
                title: "Remove imported payments",
                description: "For removing an Import: puts the imported payments named, and the invoices or orders they paid, in the trash. Refunds nothing and sends nothing; a payment that was not imported is not found.",
                input: z::object([("ids", z::array(id()).min(1).max(500))]),
                output: z::object([("removed", z::array(id()))]),
                tables: vec!["payments.invoices", "payments.orders", "payments.payments"],
                action_class: ActionClass::Reversible,
                nested_in: Some(REMOVED_BY.to_vec()),
                principals: staff(),
                examples: vec![json!({ "ids": ["00000000-0000-7000-8000-000000000001"] })],
                handler: handler(remove),
                ..Tool::default()
            },
        ),
    ]
}
