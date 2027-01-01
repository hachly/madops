// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{Ctx, kept};
use madops_base::db::Db;
use madops_base::error::{Error, ToolError};
use madops_base::json::{iso_ms, same_value, stringify};
use madops_base::params;
use madops_base::record::{Place, place_zone};
use madops_base::seams::engine::due_event;
use madops_base::shared::wall_clock::{date_of, instant_at};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, RoleAction, SensitiveKind, Sensitivity, TakesAway, Tool, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::common::{Named, RowPlace, SEND_MESSAGE, catalogue_copy, contact_info, db_of, due_under, invalid, lock_under, log_row, not_found, pay_tool, place_of, retake_under, settings_of, snap, sql_one, sql_rows};
use crate::deps::{Deps, deps};
use crate::ledger::take_back;
use crate::manual_methods::{AWAITS_BY_HAND_SQL, DAY_MS, MANUAL_METHODS, RELEASE_DAYS_MAX, RELEASE_EVENT, RELEASE_TOOL, is_manual_method, keep_release, manual_method_kind, manual_methods_in, method_name, method_name_input, named_method, own_names_in, recorded_method, release_at, release_days_in};
use crate::references::{REPORT_TOOLS, report_takes};
use crate::schemas::{EXAMPLE_ID, id, local_date, money_input_schema, money_schema, order, payment, sold_tax_schema};
use crate::store::{TAKEN_BACK, invoice_row, order_out, payment_out, payment_row, seen_delivery};
use crate::tools::checks::{call_off_open, settle_payment};
use crate::tools::sales::{checkout_finish, checkout_settled, checkout_start, close_checkouts, order_waiting, own_reference, reference_schema, release_order_stock, reported_checkout, retake_order_stock, seen};
use crate::util::{arr, b, get, js_string, n, s, st};

const INSTRUCTIONS_MAX: i64 = 2000;

const OWN_NAMES_MAX: f64 = 20.0;

fn out_schema() -> Schema {
    z::object([
        ("methods", z::array(z::object([("method", manual_method_kind()), ("on", z::boolean()), ("instructions", z::string())]))),
        ("ownNames", z::array(z::string())),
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

async fn answer(ctx: &Ctx, db: &Db, place: &Place, order_id: &str, payment: &Value) -> Result<Value, Error> {
    let order = sql_one(db, "SELECT * FROM payments.orders WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![place.sub_account_id.as_str(), place.account_id.as_str(), order_id]).await?;
    let now = payment_row(db, place, &st(payment, "id"), false).await?;
    let (Some(order), Some(now)) = (order, now) else { return Err(not_found().into()) };
    Ok(json!({ "order": seen_delivery(ctx, place, order_out(db, place, &order).await?).await?, "payment": payment_out(&now) }))
}

fn methods_out(settings: &Value) -> Value {
    let stored = get(settings, "manual_methods");
    json!({ "methods": manual_methods_in(stored), "ownNames": own_names_in(stored), "releaseAfterDays": release_days_in(settings) })
}

async fn get_methods(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let settings = settings_of(db_of(&ctx)?, &place_of(&ctx)?, false).await?;
    Ok(methods_out(&settings))
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let given = arr(&input, "methods");
    if ["methods", "ownNames", "releaseAfterDays"].iter().all(|key| get(&input, key).is_null()) {
        return Err(invalid("methods", "Name a method to change, ownNames or releaseAfterDays.").into());
    }
    for (i, m) in given.iter().enumerate() {
        let method = st(m, "method");
        if given.iter().position(|x| st(x, "method") == method) != Some(i) {
            return Err(invalid(format!("methods.{i}.method"), format!("{method} is listed twice.")).into());
        }
    }
    let settings = settings_of(db, &place, true).await?;
    let own_before = own_names_in(get(&settings, "manual_methods"));
    let own: Vec<String> = if get(&input, "ownNames").is_null() { own_before.clone() } else { arr(&input, "ownNames").iter().map(js_string).collect() };
    if let Some(twice) = own.iter().enumerate().position(|(i, name)| own[..i].iter().any(|x| x.to_lowercase() == name.to_lowercase())) {
        return Err(invalid(format!("ownNames.{twice}"), format!("{} is listed twice.", own[twice])).into());
    }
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
    if same_value(&Value::Array(next.clone()), &Value::Array(current)) && own == own_before && days == days_before {
        return Ok(kept(&ctx, methods_out(&settings)));
    }
    let stored: Vec<Value> = next.into_iter().chain(own.iter().map(|name| json!({ "method": "other", "name": name }))).collect();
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
        params![place.sub_account_id.as_str(), place.account_id.as_str(), stringify(&json!(stored)), days],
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
    Ok(methods_out(&json!({ "manual_methods": stored, "manual_release_days": days })))
}

async fn order_of_sale(ctx: &Ctx, deps: &Deps, db: &Db, place: &Place, sale: &Value, method: &str) -> Result<String, Error> {
    let reference = get(sale, "reference");
    own_reference(ctx, reference, "marks what it sells paid")?;
    if let Some(id) = s(sale, "invoice")
        && let Some(invoice) = invoice_row(db, place, &id, false).await?
        && (st(&invoice, "state") != "void" || n(&invoice, "processing_micros") > 0)
    {
        let paid = n(&invoice, "paid_micros") >= n(&invoice, "total_micros");
        return Err(invalid("id", if paid { "The invoice for the rest is paid already." } else { "An invoice for the rest is still open, and you can't see it. Ask someone who can to mark this paid." }).into());
    }
    let closed = close_checkouts(ctx, place, reference, false, false).await?;
    for payment_id in closed.iter().filter_map(|c| s(c, "waiting")).chain(s(sale, "waiting")) {
        call_off_open(ctx, deps, place, &payment_id, false).await?;
    }
    let waiting = sql_one(
        db,
        &format!(
            "SELECT p.order_id FROM payments.checkouts c JOIN payments.payments p ON p.sub_account_id = c.sub_account_id AND p.account_id = c.account_id AND p.id = c.payment_id
              WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.deleted_at IS NULL AND p.deleted_at IS NULL AND p.order_id IS NOT NULL AND {AWAITS_BY_HAND_SQL}
                AND (c.reference = $3::jsonb OR c.items @> jsonb_build_array(jsonb_build_object('charge', jsonb_build_object('reference', $3::jsonb))))
              ORDER BY c.created_at DESC LIMIT 1"
        ),
        params![place.sub_account_id.as_str(), place.account_id.as_str(), stringify(reference)],
    )
    .await?;
    if let Some(waiting) = waiting {
        return Ok(st(&waiting, "order_id"));
    }
    let made = checkout_start(json!({ "items": get(sale, "items"), "reference": reference, "contactId": get(sale, "contactId") }), ctx.clone(), true).await?;
    let method = if is_manual_method(method) { method } else { "cash" };
    let email = contact_info(db, place, s(sale, "contactId").as_deref()).await?.and_then(|c| c.email);
    let customer = email.map_or_else(|| json!({}), |email| json!({ "email": email }));
    let counts_coupon = if b(sale, "discounted") { released_coupon(db, place, reference).await? } else { None };
    let placed = checkout_finish(json!({ "id": get(&made, "id"), "method": method, "customer": customer, "countsCoupon": counts_coupon }), ctx.clone(), true).await?;
    Ok(st(get(&placed, "order"), "id"))
}

async fn released_coupon(db: &Db, place: &Place, reference: &Value) -> Result<Option<String>, Error> {
    let coupon = sql_one(
        db,
        "SELECT k.id FROM (
            SELECT o.coupon_code, p.status FROM payments.checkouts c
              JOIN payments.orders o ON o.sub_account_id = c.sub_account_id AND o.account_id = c.account_id AND o.id = c.order_id
              JOIN payments.payments p ON p.sub_account_id = c.sub_account_id AND p.account_id = c.account_id AND p.id = c.payment_id
             WHERE c.sub_account_id = $1 AND c.account_id = $2 AND o.coupon_code IS NOT NULL
               AND (c.reference = $3::jsonb OR c.items @> jsonb_build_array(jsonb_build_object('charge', jsonb_build_object('reference', $3::jsonb))))
             ORDER BY o.created_at DESC, o.id DESC LIMIT 1) used
          JOIN payments.coupons k ON k.sub_account_id = $1 AND k.account_id = $2 AND upper(k.code) = upper(used.coupon_code) AND k.deleted_at IS NULL
         WHERE used.status = 'failed'",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), stringify(reference)],
    )
    .await?;
    Ok(coupon.and_then(|c| s(&c, "id")))
}

async fn mark_paid(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let method = s(&input, "method");
    let name = named_method(db, &place, &input).await?;
    let id = match (input.get("sale"), s(&input, "id")) {
        (Some(sale), _) => order_of_sale(&ctx, &deps, db, &place, sale, method.as_deref().unwrap_or("cash")).await?,
        (None, Some(id)) => id,
        (None, None) => return Err(invalid("id", "Name the order.").into()),
    };
    let found = waiting_order(&ctx, db, &place, &id).await?;
    let order = get(&found, "order").clone();
    let Some(payment) = Some(get(&found, "payment").clone()).filter(|p| !p.is_null()) else { return Err(not_waiting(&order, b(&found, "paid")).into()) };
    let zone = place_zone(db, &place).await?;
    let today = date_of(ctx.now(), &zone).into_string();
    let paid_on = s(&input, "paidOn");
    if let Some(day) = paid_on.as_ref().filter(|d| d.as_str() > today.as_str()) {
        return Err(invalid("paidOn", format!("An order marked paid was paid already: {day} is after today ({today}).")).into());
    }
    let paid_at = match &paid_on {
        Some(day) if *day != today => instant_at(day, "12:00", &zone),
        _ => ctx.now(),
    };
    retake_order_stock(&ctx, &place, &order, "staff").await?;
    let row_place = RowPlace::from(&place);
    let payment_id = st(&payment, "id");
    let before = snap(db, "payment", &row_place, &payment_id, false).await?;
    db.execute(
        "UPDATE payments.payments SET created_at = $4, note = COALESCE($5, note), method = COALESCE($6, method), method_name = $7, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), payment_id.as_str(), iso_ms(paid_at), s(&input, "note").filter(|n| !n.is_empty()), method, name],
    )
    .await?;
    log_row(&ctx, "payment", &row_place, &payment_id, before.as_ref()).await?;
    let dated = payment_row(db, &place, &payment_id, true).await?.ok_or_else(not_found)?;
    settle_payment(&ctx, &deps, &place, &dated, None, true, None).await?;
    answer(&ctx, db, &place, &st(&order, "id"), &payment).await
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
    answer(&ctx, db, &place, &st(&order, "id"), &payment).await
}

async fn take_payment_back(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let id = st(&input, "id");
    let payment = lock_under(&ctx, &place, "payment", std::slice::from_ref(&id), || payment_row(db, &place, &id, true), &[], &[]).await?.ok_or_else(not_found)?;
    let by_hand = ["payment_account_id", "provider_payment_id", "gift_card_id"].iter().all(|key| get(&payment, key).is_null());
    if !by_hand || st(&payment, "status") != "succeeded" || n(&payment, "refunded_micros") > 0 {
        return Err(invalid("id", "Only a payment staff recorded by hand, with nothing refunded, can be taken back.").into());
    }
    let after = take_back(&ctx, &place, &payment).await?;
    checkout_settled(&ctx, &deps, &place, &after, "failed", Some(TAKEN_BACK)).await?;
    let others = sql_rows(
        db,
        "SELECT id, amount_micros - fee_micros AS micros, currency FROM payments.payments WHERE sub_account_id = $1 AND account_id = $2 AND order_id = $3 AND id <> $4 AND status = 'succeeded' AND NOT duplicate AND deleted_at IS NULL ORDER BY id",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), s(&after, "order_id"), id.as_str()],
    )
    .await?;
    let others: Vec<Value> = others.iter().map(|p| json!({ "id": get(p, "id"), "amount": { "amountMicros": n(p, "micros"), "currency": get(p, "currency") } })).collect();
    Ok(json!({ "payment": payment_out(&after), "others": others }))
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
    if let Some(found) = found.as_ref().filter(|f| is_due && b(f, "byCard")) {
        keep_release(&ctx, &st(get(found, "order"), "id"), ctx.now() + DAY_MS).await?;
        return Ok(kept(&ctx, json!({ "released": false })));
    }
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
                description: "The ways this Sub-account takes payment outside its payment provider: cash, cheque (check) and bank transfer, each switched on or off, with the instructions its payers are shown (where to pay, who to make a cheque out to, the bank details); and ownNames, the business's own names for other ways to be paid (Bizum, Zelle), which staff record payments under. One switched on is offered on invoice pay pages and at checkouts beside the card fields.",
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
                description: "Switches cash, cheque (check) or bank transfer on or off as a way to pay, and sets the instructions payers are shown for it. A method left out stays as it is. ownNames replaces the business's own names for other ways to be paid (Bizum, Zelle, Cash App), offered to staff when they record a payment; payments already recorded under a name taken out keep it. Switched on, it is offered on invoice pay pages and at checkouts: the invoice stays due and the order is placed unpaid until staff record the payment (payments.invoices.record-payment, payments.orders.mark-paid). With one on, invoices can be sent with no Payment account connected. Saving what is already set changes nothing.",
                input: z::object([
                    (
                        "methods",
                        z::array(z::object([("method", manual_method_kind()), ("on", z::boolean().optional()), ("instructions", z::string().trim().max(INSTRUCTIONS_MAX as f64).optional())]))
                            .min(1)
                            .max(methods_max)
                            .optional(),
                    ),
                    ("ownNames", z::array(method_name()).max(OWN_NAMES_MAX).optional()),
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
                description: "For an order placed to be paid by cash, cheque or bank transfer (a checkout completed with a manual method), once the money has come: its waiting payment becomes paid on the day given (paidOn, today when left out, never a day to come) with an optional note, the order is paid, the buyer gets the order's receipt and whatever else was sold with it (an appointment) is told, exactly as when a provider settles a payment. method says how the money came when it was not the way the order names: card-in-person for a card machine at the counter, other with methodName for one of the business's own names. An order is settled whole; part payments are an invoice's (payments.invoices.record-payment). To correct it afterwards, refund the payment with payments.refunds.create, which asks no provider.",
                input: z::object([
                    ("id", id().optional()),
                    (
                        "sale",
                        z::object([("reference", reference_schema()), ("contactId", id()), ("items", z::array(z::object([("priceId", id().optional()), ("name", z::string().trim().min(1).max(500)), ("amount", money_input_schema()), ("tax", sold_tax_schema()), ("reference", reference_schema().optional()), ("quantity", z::whole_number_in(Some(1.0), None).default(1))])).min(1)), ("waiting", id().nullable().optional()), ("invoice", id().nullable().optional()), ("discounted", z::boolean().optional())])
                            .optional()
                            .describe("In place of id, only for the module that sells it, inside its own call: what it sold (an appointment), paid without an order, which is placed and marked paid at once. A card payment for it with no answer yet (on its pay page, or the one waiting names) is called off first, or this is refused. invoice: one sent for it, which must be void. tax: what of the amount is tax. discounted: its price is less a coupon already, whose use counts again if the order that used it was called off."),
                    ),
                    ("method", recorded_method().optional()),
                    ("methodName", method_name_input()),
                    ("paidOn", local_date().optional()),
                    ("note", z::string().trim().max(INSTRUCTIONS_MAX as f64).optional()),
                ]),
                output: z::object([("order", order()), ("payment", payment())]),
                tables: vec!["payments.orders", "payments.payments", "payments.checkouts", "payments.variants", "payments.coupons", "payments.gift_cards", "payments.sequences", "payments.refunds"],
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
                takes_away: TakesAway::Yes,
                includes: REPORT_TOOLS.to_vec(),
                examples: vec![json!({ "id": EXAMPLE_ID, "reason": "The cheque never arrived" })],
                handler: handler(mark_unpaid),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Refund,
            Tool {
                name: "payments.payments.take-back",
                title: "Take back a payment recorded by mistake",
                description: "Only inside the call of the module whose sale it is, as it takes back that the sale was marked paid: the payment staff recorded by hand counts no more, its order is called off, and its invoice is due again. It moves no money and tells the customer nothing.",
                input: z::object([("id", id())]),
                output: z::object([("payment", payment()), ("others", z::array(z::object([("id", id()), ("amount", money_schema())])).describe("What else paid for its order, such as a gift card: it goes back."))]),
                tables: vec!["payments.payments", "payments.invoices", "payments.orders", "payments.checkouts", "payments.variants", "payments.coupons", "payments.gift_cards", "payments.refunds"],
                action_class: ActionClass::Compensatable,
                nested_in: Some(vec!["calendars.bookings.mark-unpaid"]),
                examples: vec![json!({ "id": EXAMPLE_ID })],
                handler: handler(take_payment_back),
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
