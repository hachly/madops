// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{Ctx, kept};
use madops_base::db::Db;
use madops_base::error::{Error, ToolError};
use madops_base::json::{iso_ms, same_value, stringify};
use madops_base::params;
use madops_base::record::Place;
use madops_base::seams::engine::due_event;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, RoleAction, SensitiveKind, Sensitivity, Tool, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::common::{Named, RowPlace, SEND_MESSAGE, catalogue_copy, db_of, due_under, invalid, log_row, not_found, pay_tool, place_of, retake_under, settings_of, snap, sql_one, sql_rows, today};
use crate::deps::deps;
use crate::manual_methods::{AWAITS_BY_HAND_SQL, MANUAL_METHODS, RELEASE_DAYS_MAX, RELEASE_EVENT, RELEASE_TOOL, keep_release, manual_method_kind, manual_methods_in, release_at, release_days_in};
use crate::references::{REPORT_TOOLS, report_takes};
use crate::schemas::{EXAMPLE_ID, id, local_date, order, payment};
use crate::store::{order_out, payment_out, payment_row};
use crate::tools::checks::settle_payment;
use crate::tools::sales::{order_waiting, release_order_stock, reported_checkout, retake_order_stock, seen};
use crate::util::{arr, b, get, n, s, st};

const INSTRUCTIONS_MAX: i64 = 2000;

fn out_schema() -> Schema {
    z::object([
        ("methods", z::array(z::object([("method", manual_method_kind()), ("on", z::boolean()), ("instructions", z::string())]))),
        ("releaseAfterDays", z::number().int().min(1).max(RELEASE_DAYS_MAX as f64)),
    ])
}

async fn waiting_order(ctx: &Ctx, db: &Db, place: &Place, id: &str) -> Result<Value, Error> {
    let found = retake_under(
        ctx,
        place,
        "order",
        &[id.to_owned()],
        || order_waiting(db, place, id),
        || async {
            let checkout = reported_checkout(db, place, None, Some(id)).await?;
            let named = report_takes(ctx, checkout.as_slice()).await?;
            Ok(Named { also: named.records.into_iter().map(Some).collect(), changes: named.changes })
        },
    )
    .await?;
    let found = found.ok_or_else(not_found)?;
    if let Some(contact_id) = s(get(&found, "order"), "contact_id") {
        if !seen(ctx, place, &[Some(contact_id.clone())]).await?.has(&contact_id) {
            return Err(not_found().into());
        }
    }
    Ok(found)
}

fn not_waiting(order: &Value, paid: bool) -> ToolError {
    let number = st(order, "number");
    invalid(
        "id",
        if paid {
            format!("Order {number} is paid already. To give money back, refund its payment with payments.refunds.create.")
        } else {
            format!("Order {number} waits for no payment by cash, cheque or bank transfer. A card or bank payment is settled by its provider, never by hand.")
        },
    )
}

async fn answer(db: &Db, place: &Place, order_id: &str, payment: &Value) -> Result<Value, Error> {
    let order = sql_one(db, "SELECT * FROM payments.orders WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![place.sub_account_id.as_str(), place.account_id.as_str(), order_id]).await?;
    let now = payment_row(db, place, &st(payment, "id"), false).await?;
    let (Some(order), Some(now)) = (order, now) else { return Err(not_found().into()) };
    Ok(json!({ "order": order_out(db, place, &order).await?, "payment": payment_out(&now) }))
}

async fn get_methods(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let settings = settings_of(db_of(&ctx)?, &place_of(&ctx)?, false).await?;
    Ok(json!({ "methods": manual_methods_in(get(&settings, "manual_methods")), "releaseAfterDays": release_days_in(&settings) }))
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let given = arr(&input, "methods");
    if get(&input, "methods").is_null() && get(&input, "releaseAfterDays").is_null() {
        return Err(invalid("methods", "Name a method to change, or releaseAfterDays.").into());
    }
    for (i, m) in given.iter().enumerate() {
        let method = st(m, "method");
        if given.iter().position(|x| st(x, "method") == method) != Some(i) {
            return Err(invalid(format!("methods.{i}.method"), format!("{method} is listed twice.")).into());
        }
    }
    let settings = settings_of(db, &place, true).await?;
    let current = manual_methods_in(get(&settings, "manual_methods"));
    let next: Vec<Value> = current
        .iter()
        .map(|c| match given.iter().find(|m| st(m, "method") == st(c, "method")) {
            None => c.clone(),
            Some(now) => json!({
                "method": get(c, "method"),
                "on": if get(now, "on").is_null() { get(c, "on").clone() } else { get(now, "on").clone() },
                "instructions": if get(now, "instructions").is_null() { get(c, "instructions").clone() } else { get(now, "instructions").clone() },
            }),
        })
        .collect();
    let days_before = release_days_in(&settings);
    let days = if get(&input, "releaseAfterDays").is_null() { days_before } else { n(&input, "releaseAfterDays") };
    if same_value(&Value::Array(next.clone()), &Value::Array(current.clone())) && days == days_before {
        return Ok(kept(&ctx, json!({ "methods": current, "releaseAfterDays": days_before })));
    }
    let id = match s(&settings, "id") {
        Some(id) => id,
        None => {
            let id = madops_base::ids::new_id();
            db.execute("INSERT INTO payments.settings (sub_account_id, account_id, id) VALUES ($1, $2, $3)", params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str()]).await?;
            id
        }
    };
    let row_place = RowPlace::from(&place);
    let before = snap(db, "payment-settings", &row_place, &id, false).await?;
    db.execute(
        "UPDATE payments.settings SET manual_methods = $3, manual_release_days = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), stringify(&Value::Array(next.clone())), days],
    )
    .await?;
    log_row(&ctx, "payment-settings", &row_place, &id, before.as_ref()).await?;
    if days != days_before {
        let waiting = sql_rows(
            db,
            &format!("SELECT p.order_id, p.created_at FROM payments.payments p WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.order_id IS NOT NULL AND p.deleted_at IS NULL AND {AWAITS_BY_HAND_SQL} ORDER BY p.id"),
            params![place.sub_account_id.as_str(), place.account_id.as_str()],
        )
        .await?;
        for w in &waiting {
            keep_release(&ctx, &st(w, "order_id"), ctx.now().max(release_at(get(w, "created_at"), days))).await?;
        }
    }
    Ok(json!({ "methods": next, "releaseAfterDays": days }))
}

async fn mark_paid(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let found = waiting_order(&ctx, db, &place, &st(&input, "id")).await?;
    let order = get(&found, "order").clone();
    let Some(payment) = Some(get(&found, "payment").clone()).filter(|p| !p.is_null()) else { return Err(not_waiting(&order, b(&found, "paid")).into()) };
    let now = today(ctx.now());
    let paid_on = s(&input, "paidOn");
    if let Some(day) = paid_on.as_ref().filter(|d| d.as_str() > now.as_str()) {
        return Err(invalid("paidOn", format!("An order marked paid was paid already: {day} is after today ({now}).")).into());
    }
    let paid_at = match &paid_on {
        Some(day) if *day != now => madops_base::js::date_parse(&format!("{day}T12:00:00Z")).unwrap_or(0),
        _ => ctx.now(),
    };
    retake_order_stock(&ctx, &place, &order, "staff").await?;
    let row_place = RowPlace::from(&place);
    let payment_id = st(&payment, "id");
    let before = snap(db, "payment", &row_place, &payment_id, false).await?;
    db.execute(
        "UPDATE payments.payments SET created_at = $4, note = COALESCE($5, note), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), payment_id.as_str(), iso_ms(paid_at), s(&input, "note").filter(|n| !n.is_empty())],
    )
    .await?;
    log_row(&ctx, "payment", &row_place, &payment_id, before.as_ref()).await?;
    let dated = payment_row(db, &place, &payment_id, true).await?.ok_or_else(not_found)?;
    settle_payment(&ctx, &deps, &place, &dated, None, true, None).await?;
    answer(db, &place, &st(&order, "id"), &payment).await
}

async fn mark_unpaid(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let found = waiting_order(&ctx, db, &place, &st(&input, "id")).await?;
    let order = get(&found, "order").clone();
    let Some(payment) = Some(get(&found, "payment").clone()).filter(|p| !p.is_null()) else { return Err(not_waiting(&order, b(&found, "paid")).into()) };
    let reason = s(&input, "reason").unwrap_or_else(|| "The order was never paid.".to_owned());
    settle_payment(&ctx, &deps, &place, &payment, None, false, Some(&reason)).await?;
    answer(db, &place, &st(&order, "id"), &payment).await
}

async fn release_unpaid(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let id = get(&input, "data").get("orderId").and_then(Value::as_str).map(str::to_owned);
    let (is_due, found) = due_under(&ctx, &place, &st(&input, "eventId"), "order", id.as_deref(), |oid: String| {
        let place = place.clone();
        async move { order_waiting(db, &place, &oid).await }
    })
    .await?;
    let Some(found) = found.filter(|f| is_due && !get(f, "payment").is_null()) else { return Ok(kept(&ctx, json!({ "released": false }))) };
    let days = release_days_in(&settings_of(db, &place, false).await?);
    let due = release_at(get(get(&found, "payment"), "created_at"), days);
    if ctx.now() < due {
        keep_release(&ctx, &st(get(&found, "order"), "id"), due).await?;
        return Ok(kept(&ctx, json!({ "released": false })));
    }
    let released = release_order_stock(&ctx, &place, get(&found, "order")).await?;
    let out = json!({ "released": released });
    Ok(if released { out } else { kept(&ctx, out) })
}

pub fn tools() -> Vec<Tool> {
    let methods_max = MANUAL_METHODS.len() as f64;
    let mut paid_includes = vec![SEND_MESSAGE];
    paid_includes.extend(REPORT_TOOLS);
    vec![
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.manual-methods.get",
                title: "Read the manual payment methods",
                description: "The ways this Sub-account takes payment outside its payment provider: cash, cheque (check) and bank transfer, each switched on or off, with the instructions its payers are shown (where to pay, who to make a cheque out to, the bank details). One switched on is offered on invoice pay pages and at checkouts beside the card fields.",
                input: z::object([]),
                output: out_schema(),
                tables: vec![],
                action_class: ActionClass::Read,
                copy: catalogue_copy(),
                examples: vec![json!({})],
                handler: handler(get_methods),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::ManageSettings,
            Tool {
                name: "payments.manual-methods.update",
                title: "Change the manual payment methods",
                description: "Switches cash, cheque (check) or bank transfer on or off as a way to pay, and sets the instructions payers are shown for it. A method left out stays as it is. Switched on, it is offered on invoice pay pages and at checkouts: the invoice stays due and the order is placed unpaid until staff record the payment (payments.invoices.record-payment, payments.orders.mark-paid). With one on, invoices can be sent with no Payment account connected. Saving what is already set changes nothing.",
                input: z::object([
                    (
                        "methods",
                        z::array(z::object([("method", manual_method_kind()), ("on", z::boolean().optional()), ("instructions", z::string().trim().max(INSTRUCTIONS_MAX as f64).optional())]))
                            .min(1)
                            .max(methods_max)
                            .optional(),
                    ),
                    ("releaseAfterDays", z::number().int().min(1).max(RELEASE_DAYS_MAX as f64).optional()),
                ]),
                output: out_schema(),
                tables: vec!["payments.settings"],
                action_class: ActionClass::Reversible,
                copy: catalogue_copy(),
                sensitive: Some(Sensitivity::always(SensitiveKind::KeysPermissionsPayments)),
                examples: vec![json!({ "methods": [{ "method": "bank-transfer", "on": true, "instructions": "Pay Acme Dental, sort code 12-34-56, account 12345678, with your invoice number as the reference." }] })],
                handler: handler(update),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: "payments.orders.mark-paid",
                title: "Mark an order paid by hand",
                description: "For an order placed to be paid by cash, cheque or bank transfer (a checkout completed with a manual method), once the money has come: its waiting payment becomes paid on the day given (paidOn, today when left out, never a day to come) with an optional note, the order is paid, the buyer gets the order's receipt and whatever else was sold with it (an appointment) is told, exactly as when a provider settles a payment. An order is settled whole; part payments are an invoice's (payments.invoices.record-payment). To correct it afterwards, refund the payment with payments.refunds.create, which asks no provider.",
                input: z::object([("id", id()), ("paidOn", local_date().optional()), ("note", z::string().trim().max(INSTRUCTIONS_MAX as f64).optional())]),
                output: z::object([("order", order()), ("payment", payment())]),
                tables: vec!["payments.orders", "payments.payments", "payments.checkouts", "payments.variants"],
                action_class: ActionClass::Compensatable,
                includes: paid_includes,
                examples: vec![json!({ "id": EXAMPLE_ID, "note": "Paid in cash at the counter" })],
                handler: handler(mark_paid),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: "payments.orders.mark-unpaid",
                title: "Call off an order never paid by hand",
                description: "For an order placed to be paid by cash, cheque or bank transfer whose money never came: its waiting payment fails with the reason given, its checkout fails, and the order gives back what it took (its stock, its coupon use, and a part a gift card paid goes back on the card), exactly as when a provider says a payment failed. Nothing was received, so nothing is refunded. It cannot be undone; the buyer can pay the checkout again.",
                input: z::object([("id", id()), ("reason", z::string().trim().min(1).max(500).optional())]),
                output: z::object([("order", order()), ("payment", payment())]),
                tables: vec!["payments.orders", "payments.payments", "payments.checkouts", "payments.variants", "payments.coupons", "payments.gift_cards", "payments.refunds"],
                action_class: ActionClass::Compensatable,
                includes: REPORT_TOOLS.to_vec(),
                examples: vec![json!({ "id": EXAMPLE_ID, "reason": "The cheque never arrived" })],
                handler: handler(mark_unpaid),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: RELEASE_TOOL,
                title: "Call off an order left unpaid by hand",
                description: "For the engine's timers only: an order placed to be paid by cash, cheque or bank transfer and still unpaid after the days the manual payment methods' settings name (releaseAfterDays, 7 unless changed) gives its stock back, and nothing else: it stays unpaid and can still be paid (payments.orders.mark-paid takes the stock again while enough is left) or called off (payments.orders.mark-unpaid). One paid or called off meanwhile is left as it is, and one the settings now give longer waits until then.",
                input: due_event(),
                output: z::object([("released", z::boolean())]),
                tables: vec!["payments.orders", "payments.variants"],
                action_class: ActionClass::Compensatable,
                principals: vec![PrincipalKind::System],
                examples: vec![json!({ "eventId": EXAMPLE_ID, "type": RELEASE_EVENT, "recordKind": "order", "recordId": EXAMPLE_ID, "data": { "orderId": EXAMPLE_ID }, "activityId": null, "occurredAt": "2027-02-04T00:00:00.000Z" })],
                handler: handler(release_unpaid),
                ..Tool::default()
            },
        ),
    ]
}
