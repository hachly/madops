// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::attention::fix_page;
use madops_base::context::{Ctx, kept};
use madops_base::db::Db;
use madops_base::error::{Error, ToolError};
use madops_base::json::stringify;
use madops_base::kit::not_a_guess;
use madops_base::params;
use madops_base::record::Place;
use madops_base::record::schemas::json_param;
use madops_base::seams::engine::due_event;
use madops_base::seams::payment_providers::{CardRequest, ProviderError, SaveCardAnswer};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CostEstimate, RoleAction, Spends, TakesAway, Tool, UndoRule, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::common::{
    RowPlace, SEND_MESSAGE, account_of, business_event, call_error, can_take_payments, db_of, invalid, lock_under, log_row, masked_gift_code, not_found, pay_tool, place_of, provider_of, sales_account,
    snap, sql_one, sql_rows, staff_and_visitors, take_referenced,
};
use crate::deps::deps;
use crate::ledger::{ChargeInput, Paid, ReceiptAbout, booked_since, charge, disputes_of, lost_to_dispute, new_money, not_back_yet, receipt, refund, refund_waits, refundable_micros};
use crate::money::{format, is_whole_minor};
use crate::net_sales::count_sale;
use crate::processing_fees::refund_fee_share;
use crate::schemas::{EXAMPLE_ID, gift_card, id, instant, money_input_schema, money_schema, payment, payment_method_used, payment_status, refund as refund_schema, saved_card, usd};
use crate::returns::{Returning, coupon_products, give_back, returning};
use crate::store::{card_out, card_row, contact_card_row, payment_out, payment_row, refund_out};
use crate::tools::gift_cards::{SoldCards, cut_sold, mark_sent, send_card, sold_cards, taken_off};
use crate::tools::invoices::visible_contact_or_missing;
use crate::tools::sales::{order_by_id, order_locked, own_reference, reference_schema};
use crate::util::{arr, b, filled, get, iso, n, s, st, strings};

pub const DETACH_TOOL: &str = "payments.cards.detach-erased";
const DETACH_BATCH: i64 = 50;
const DETACH_GIVEN_UP: &str = "The payment provider did not remove it. Remove it in the Payment account.";

fn gift_out(g: &Value) -> Value {
    json!({
        "id": get(g, "id"),
        "code": get(g, "code"),
        "initial": { "amountMicros": n(g, "initial_micros"), "currency": get(g, "currency") },
        "balance": { "amountMicros": n(g, "balance_micros"), "currency": get(g, "currency") },
        "contactId": get(g, "contact_id"),
    })
}

pub fn gift_listed(g: &Value) -> Value {
    let code: Vec<char> = st(g, "code").chars().collect();
    let last4: String = code[code.len().saturating_sub(4)..].iter().collect();
    json!({
        "id": get(g, "id"),
        "initial": { "amountMicros": n(g, "initial_micros"), "currency": get(g, "currency") },
        "balance": { "amountMicros": n(g, "balance_micros"), "currency": get(g, "currency") },
        "contactId": get(g, "contact_id"),
        "last4": last4,
        "refunded": { "amountMicros": taken_off(g), "currency": get(g, "currency") },
        "orderId": get(g, "order_id"),
        "orderNumber": get(g, "order_number"),
        "lineId": get(g, "line_id"),
        "sendAt": iso(get(g, "send_at")),
        "sentAt": iso(get(g, "sent_at")),
    })
}

fn gift_masked(g: &Value) -> Value {
    let mut out = gift_out(g);
    out["code"] = json!(masked_gift_code(&st(g, "code")));
    out
}

fn payment_detail() -> Schema {
    z::object([
        ("id", id()),
        ("contactId", id().nullable()),
        ("amount", money_schema()),
        ("newMoney", money_schema().describe("How much of it is money that came in with it: none of a payment made with a gift card, whose money came in when the card was sold.")),
        ("fee", money_schema()),
        ("refunded", money_schema()),
        ("refunding", money_schema().describe("The part of refunded the payment provider has not answered yet.")),
        ("refundable", money_schema()),
        ("refundSum", money_schema().nullable().describe("What the refund asked about would give back, the processing fee's share included; null when none was asked about or it can't be made.")),
        (
            "giftCards",
            z::object([("spent", money_schema()), ("spare", money_schema())])
                .nullable()
                .describe("Where its order sold gift cards: what was spent from them, which can't be refunded, and how much can be refunded before they lose any of their balance."),
        ),
        ("byHand", z::boolean().describe("Taken in cash or outside any provider: its refund only records what staff hand back.")),
        ("tip", money_schema()),
        ("feeRefunded", money_schema()),
        ("itemsRefunded", money_schema().describe("The part of refunded, without the processing fee's share, that went back with items of its order.")),
        ("status", payment_status()),
        ("productIds", z::array(id())),
        ("subscriptionId", id().nullable()),
        ("invoiceId", id().nullable()),
        ("orderId", id().nullable()),
        ("couponCode", z::string().nullable()),
        ("paidAt", instant().nullable()),
        ("paymentAccountId", id().nullable()),
        ("method", payment_method_used()),
        ("duplicate", z::boolean().describe("Taken for something already paid, so it paid for nothing.")),
        (
            "dispute",
            z::object([
                ("stage", z::enumeration(&["inquiry", "closed", "created", "won", "lost"]).describe("An inquiry is the bank's question before a dispute: it takes no money, and closed means it ended without one.")),
                ("lost", z::boolean()),
                ("reason", z::string().optional()),
                ("answerBy", instant().optional().describe("Until when the business can answer, while an answer is awaited.")),
                ("answerLink", z::string().optional().describe("Where the business answers it, at the payment provider.")),
            ])
            .nullable(),
        ),
    ])
}

pub const CARD_CHARGE: &str = "Card charge";

fn capped(amount: &Value, description: &str) -> CostEstimate {
    CostEstimate {
        amount_micros: if amount.is_null() { 0 } else { n(amount, "amountMicros") },
        currency: if amount.is_null() { "USD".to_owned() } else { st(amount, "currency") },
        description: description.to_owned(),
    }
}

fn refund_room(payment: &Value, unrefunded: i64, sold: &SoldCards) -> i64 {
    if st(payment, "method") == "gift-card" { unrefunded } else { sold.most().map_or(unrefunded, |most| unrefunded.min(most)) }
}

async fn refund_part(db: &Db, place: &Place, order: Option<Value>, sold: &SoldCards, input: &Value, left: i64) -> Result<(i64, Option<Returning>), Error> {
    let (asked, items) = (get(input, "amount"), arr(input, "items"));
    let back = match order {
        _ if items.is_empty() => None,
        Some(order) => {
            let limited = coupon_products(db, place, std::slice::from_ref(&order)).await?;
            Some(returning(order, items, sold, &limited)?)
        }
        None => return Err(invalid("items", "This payment is not for an order, so refund an amount.").into()),
    };
    let part = match &back {
        _ if !asked.is_null() => n(asked, "amountMicros"),
        Some(back) => back.worth,
        None => left,
    };
    Ok((part, back))
}

async fn refund_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    if ["activity-log.undo", "calendars.bookings.cancel"].iter().all(|tool| ctx.via.iter().any(|via| via == tool)) {
        return Err(invalid("paymentId", "An Undo sends no refund: refund this payment in Payments.").into());
    }
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let payment_id = st(&input, "paymentId");
    let items = arr(&input, "items");
    let of_order = if items.is_empty() { None } else { payment_row(db, &place, &payment_id, false).await?.and_then(|p| filled(&p, "order_id")) };
    let locked = || async {
        let order = match &of_order {
            Some(order_id) => order_locked(db, &place, order_id).await?,
            None => None,
        };
        let payment = payment_row(db, &place, &payment_id, true).await?;
        let sold = sold_cards(db, &place, payment.as_ref().and_then(|p| filled(p, "order_id")).as_deref(), true).await?;
        Ok((order, payment, sold))
    };
    let (order, payment, sold) = lock_under(&ctx, &place, "payment", std::slice::from_ref(&payment_id), locked, &[], &[]).await?;
    let payment = payment.ok_or_else(not_found)?;
    if let Some(contact_id) = s(&payment, "contact_id").filter(|c| !c.is_empty()) {
        visible_contact_or_missing(&ctx, &place, &contact_id, "contact", true).await?;
    }
    let status = st(&payment, "status");
    if status != "succeeded" {
        return Err(invalid("paymentId", format!("This payment is {status}, so there is nothing to refund yet.")).into());
    }
    if let Some(since) = s(&input, "since") {
        let newer = "SELECT 1 AS one FROM payments.refunds WHERE sub_account_id = $1 AND account_id = $2 AND payment_id = $3 AND created_at > $4::timestamptz AND status <> 'failed' AND deleted_at IS NULL LIMIT 1";
        if sql_one(db, newer, params![place.sub_account_id.as_str(), place.account_id.as_str(), payment_id.as_str(), since.as_str()]).await?.is_some() {
            return Err(invalid("since", "Some of this payment went back after that. Look at it in Payments before refunding more.").into());
        }
    }
    let currency = st(&payment, "currency");
    let lost = lost_to_dispute(db, &place, &st(&payment, "id")).await?;
    let unrefunded = refundable_micros(&payment, lost);
    let left = refund_room(&payment, unrefunded, &sold);
    let seen = get(&input, "left");
    let booked = !seen.is_null() && booked_since(&ctx, &place, &payment).await?;
    let (left, unrefunded) = if booked { (n(seen, "amountMicros"), n(seen, "amountMicros")) } else { (left, unrefunded) };
    if !seen.is_null() && (n(seen, "amountMicros") != left || st(seen, "currency") != currency) {
        return Err(invalid("left", format!("What is left of this payment has changed since: {} now. Look at it before refunding more.", format(left, &currency))).into());
    }
    let asked = get(&input, "amount");
    let (amount, back) = refund_part(db, &place, order, &sold, &input, left).await?;
    if !asked.is_null() && st(asked, "currency") != currency {
        return Err(invalid("amount", format!("This payment is in {currency}.")).into());
    }
    if !seen.is_null() && !booked {
        let with_fee = amount + refund_fee_share(&payment, amount);
        let waiting = "SELECT * FROM payments.refunds WHERE sub_account_id = $1 AND account_id = $2 AND payment_id = $3 AND (amount_micros - fee_micros = $4 OR amount_micros = $5) AND status = 'pending' AND provider_refund_id IS NULL AND deleted_at IS NULL ORDER BY created_at LIMIT 1";
        if let Some(open) = sql_one(db, waiting, params![place.sub_account_id.as_str(), place.account_id.as_str(), payment_id.as_str(), amount, with_fee]).await? {
            return Ok(kept(&ctx, json!({ "refund": refund_out(&open), "payment": payment_out(&payment), "earlier": true })));
        }
    }
    if left < unrefunded && (left == 0 || amount > left) {
        return Err(sold.too_much(left, &currency).into());
    }
    if amount <= 0 || !is_whole_minor(amount, &currency) {
        let message = if left == 0 {
            if lost > 0 { "This payment was disputed and lost: the bank already returned it to the payer, so nothing is left to refund." } else { "This payment is refunded in full already." }
        } else {
            "Refund a positive amount in whole minor units, such as cents."
        };
        return Err(invalid("amount", message).into());
    }
    if amount > left {
        return Err(invalid("amount", format!("That is more than is left to refund: {}.", format(left, &currency))).into());
    }
    let cards = back.as_ref().map(|b| b.cards()).unwrap_or_default();
    if !cards.is_empty() && st(&payment, "method") == "gift-card" {
        return Err(invalid("items", "A gift card didn't pay for this gift card: refund it from the order's other payment.").into());
    }
    let pressed = ctx.tenant.principal.kind == PrincipalKind::User && ctx.via.is_empty();
    let done = refund(&ctx, &deps, &place, &payment, amount, s(&input, "reason").as_deref(), pressed).await?;
    cut_sold(&ctx, &place, filled(&payment, "order_id").as_deref(), &done.refund_id, amount, &cards).await?;
    if let Some(back) = back {
        give_back(&ctx, &place, back, &done.refund_id, input.get("restock") != Some(&Value::Bool(false))).await?;
        count_sale(&ctx, &place, &payment_id).await?;
    }
    let row = sql_one(
        db,
        "SELECT * FROM payments.refunds WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), done.refund_id.as_str()],
    )
    .await?
    .ok_or_else(not_found)?;
    let out = json!({ "refund": refund_out(&row), "payment": payment_out(&done.payment) });
    Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
}

async fn card_save(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let contact_id = st(&input, "contactId");
    take_referenced(&ctx, &place, &[Some(contact_id.clone())], &[]).await?;
    visible_contact_or_missing(&ctx, &place, &contact_id, "contact", false).await?;
    let Some(account) = sales_account(db, &place).await? else {
        return Err(invalid("card", "No Payment account of this Sub-account can take payments yet, so no card can be saved.").into());
    };
    let provider = provider_of(&deps, &st(&account, "provider")).await?;
    let details = match provider.save_card(CardRequest { provider_account_id: st(&account, "provider_account_id"), card: st(&input, "card") }).await {
        Ok(details) => details,
        Err(ProviderError::Refusal(refusal)) => return Err(invalid("card", format!("The provider refused the card: {}", refusal.message)).into()),
        Err(ProviderError::Failed(error)) => return Err(error),
    };
    let SaveCardAnswer::Saved { card } = details else {
        return Err(invalid("card", "The card's bank asks its holder to confirm it first. Send them a link to save it (payments.card-links.create).").into());
    };
    let id = madops_base::ids::new_id();
    db.execute(
        "INSERT INTO payments.cards (sub_account_id, account_id, id, contact_id, payment_account_id, provider_token, brand, last4, exp_month, exp_year, agreement_text, agreement_at, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, clock_timestamp(), clock_timestamp())",
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            id.as_str(),
            contact_id.as_str(),
            st(&account, "id"),
            card.token.as_str(),
            card.brand.as_str(),
            card.last4.as_str(),
            card.exp_month,
            card.exp_year,
            st(&input, "agreement")
        ],
    )
    .await?;
    log_row(&ctx, "saved-card", &RowPlace::from(&place), &id, None).await?;
    let row = card_row(db, &place, &id).await?.ok_or_else(not_found)?;
    Ok(card_out(&row))
}

async fn card_of_rest(db: &Db, place: &Place, of: &Value) -> Result<String, Error> {
    let kept = sql_one(
        db,
        "SELECT l.id, l.card_id FROM payments.checkouts c
           LEFT JOIN payments.card_links l ON l.sub_account_id = c.sub_account_id AND l.account_id = c.account_id AND l.id = c.card_link_id AND l.agreed IS NOT NULL
          WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.status IN ('paid', 'recovered')
            AND c.items @> jsonb_build_array(jsonb_build_object('charge', jsonb_build_object('reference', $3::jsonb))) ORDER BY c.created_at DESC, c.id DESC LIMIT 1",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), stringify(of)],
    )
    .await?;
    let not_kept = invalid("restOf", "No card was kept for it.");
    let kept = kept.filter(|kept| !get(kept, "id").is_null()).ok_or_else(|| not_kept.clone())?;
    Ok(s(&kept, "card_id").ok_or(ToolError { retry_after_seconds: Some(60), ..not_kept })?)
}

pub async fn asked_once(ctx: &Ctx, place: &Place, charge: &Value, contact_id: &str) -> Result<(), Error> {
    if !not_back_yet(ctx, place, &strings(charge, "once")).await? {
        return Ok(());
    }
    let db = db_of(ctx)?;
    let card = card_row(db, place, &card_of_rest(db, place, get(charge, "restOf")).await?).await?;
    if card.is_some_and(|card| st(&card, "contact_id") != contact_id) {
        return Ok(());
    }
    Err(refund_waits("contactId").into())
}

async fn card_charge(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let contact_id = s(&input, "contactId");
    let rest_of = input.get("restOf").filter(|of| !of.is_null());
    let card_id = match rest_of {
        Some(of) => {
            own_reference(&ctx, of, "charges the rest of what it sold")?;
            Some(card_of_rest(db, &place, of).await?)
        }
        None => s(&input, "paymentMethodId"),
    };
    if card_id.is_none() && contact_id.is_none() {
        return Err(invalid("paymentMethodId", "Name the saved card, or the Contact whose saved card to charge.").into());
    }
    if card_id.is_none() {
        take_referenced(&ctx, &place, &[contact_id.clone()], &[]).await?;
    }
    if let (None, Some(contact)) = (&card_id, &contact_id) {
        visible_contact_or_missing(&ctx, &place, contact, "contact", false).await?;
    }
    let card = match &card_id {
        Some(card_id) => lock_under(&ctx, &place, "saved-card", std::slice::from_ref(card_id), || card_row(db, &place, card_id), &[], &[]).await?,
        None => contact_card_row(db, &place, contact_id.as_deref().unwrap_or_default()).await?,
    };
    if card.is_none() && card_id.is_none() {
        return Err(invalid("contactId", "The Contact has no saved payment method.").into());
    }
    let card = card.ok_or_else(not_found)?;
    let card_contact = st(&card, "contact_id");
    visible_contact_or_missing(&ctx, &place, &card_contact, "contact", false).await?;
    if !get(&card, "removed_at").is_null() {
        return Err(invalid("paymentMethodId", "That card was removed.").into());
    }
    if rest_of.is_some() && contact_id.as_ref() != Some(&card_contact) {
        return Err(invalid("contactId", "The card is another Contact's by now.").into());
    }
    let amount = get(&input, "amount");
    let (micros, currency) = (n(amount, "amountMicros"), st(amount, "currency"));
    if micros <= 0 || !is_whole_minor(micros, &currency) {
        return Err(invalid("amount", "Charge a positive amount in whole minor units, such as cents.").into());
    }
    let account = account_of(db, &ctx.tenant, &st(&card, "payment_account_id"), false).await?;
    let Some(account) = account.filter(can_take_payments) else {
        return Err(invalid("paymentMethodId", "The Payment account holding that card cannot take payments.").into());
    };
    let description = s(&input, "description").unwrap_or_else(|| CARD_CHARGE.to_owned());
    let payment = charge(
        &ctx,
        &deps,
        &ChargeInput {
            amount_micros: micros,
            currency: currency.clone(),
            method: "card".into(),
            saved_card: Some(card.clone()),
            contact_id: Some(card_contact.clone()),
            customer: card_contact.clone(),
            description: description.clone(),
            path: "paymentMethodId".into(),
            once: s(&input, "once").filter(|_| ctx.tenant.principal.kind == PrincipalKind::System),
            rest_of: rest_of.cloned(),
            ..ChargeInput::new(&place, &account)
        },
    )
    .await?;
    if b(&payment, "again") && !ctx.activity.recorded() {
        return Ok(kept(&ctx, payment_out(&payment)));
    }
    if st(&payment, "status") == "succeeded" {
        let payment_id = st(&payment, "id");
        receipt(&ctx, db, &place, ReceiptAbout { kind: "payment", id: &payment_id }, Some(&card_contact), Paid::For(&description), micros, &currency, None, None).await?;
    }
    Ok(payment_out(&payment))
}

async fn card_remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let card_id = st(&input, "id");
    let held = params![place.sub_account_id.as_str(), place.account_id.as_str(), card_id.as_str()];
    let card = lock_under(
        &ctx,
        &place,
        "saved-card",
        std::slice::from_ref(&card_id),
        || {
            sql_one(
                db,
                "SELECT * FROM payments.cards WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL FOR UPDATE",
                held,
            )
        },
        &[],
        &[],
    )
    .await?
    .ok_or_else(not_found)?;
    visible_contact_or_missing(&ctx, &place, &st(&card, "contact_id"), "contact", false).await?;
    if !get(&card, "removed_at").is_null() {
        return Ok(kept(&ctx, card_out(&card)));
    }
    let row_place = RowPlace::from(&place);
    let id = st(&card, "id");
    let before = snap(db, "saved-card", &row_place, &id, false).await?;
    db.execute(
        "UPDATE payments.cards SET removed_at = clock_timestamp(), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str()],
    )
    .await?;
    log_row(&ctx, "saved-card", &row_place, &id, before.as_ref()).await?;
    let row = card_row(db, &place, &id).await?.ok_or_else(not_found)?;
    Ok(card_out(&row))
}

pub fn gift_code() -> String {
    let mut bytes = [0u8; 6];
    rand::fill(&mut bytes[..]);
    let hex: String = bytes.iter().map(|b| format!("{b:02X}")).collect();
    let groups: Vec<&str> = (0..3).map(|i| &hex[i * 4..i * 4 + 4]).collect();
    format!("GIFT-{}", groups.join("-"))
}

pub fn gift_code_typed(typed: &str) -> String {
    let kept: String = typed.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_uppercase();
    match kept.strip_prefix("GIFT").filter(|digits| digits.len() == 12) {
        Some(digits) => format!("GIFT-{}-{}-{}", &digits[..4], &digits[4..8], &digits[8..]),
        None => typed.trim().to_uppercase(),
    }
}

async fn gift_issue(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let amount = get(&input, "amount");
    let (micros, currency) = (n(amount, "amountMicros"), st(amount, "currency"));
    if micros <= 0 {
        return Err(invalid("amount", "A gift card holds more than nothing.").into());
    }
    if !is_whole_minor(micros, &currency) {
        return Err(invalid("amount", "A gift card holds whole minor units, such as cents.").into());
    }
    let contact_id = s(&input, "contactId");
    take_referenced(&ctx, &place, &[contact_id.clone()], &[]).await?;
    if let Some(contact) = contact_id.as_ref().filter(|c| !c.is_empty()) {
        visible_contact_or_missing(&ctx, &place, contact, "contact", false).await?;
    }
    let id = madops_base::ids::new_id();
    let code = gift_code();
    db.execute(
        "INSERT INTO payments.gift_cards (sub_account_id, account_id, id, code, initial_micros, balance_micros, currency, contact_id, email, created_at)
         VALUES ($1, $2, $3, $4, $5, $5, $6, $7, $8, clock_timestamp())",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str(), code.as_str(), micros, currency.as_str(), contact_id.clone(), s(&input, "email")],
    )
    .await?;
    log_row(&ctx, "gift-card", &RowPlace::from(&place), &id, None).await?;
    let row = sql_one(db, "SELECT * FROM payments.gift_cards WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str()])
        .await?
        .ok_or_else(not_found)?;
    let holder = match (contact_id.filter(|c| !c.is_empty()), s(&input, "email").filter(|e| !e.trim().is_empty())) {
        (None, Some(email)) => s(get(&call_error(ctx.tools().call("contacts.upsert", json!({ "email": email.trim(), "blanksOnly": true })).await?)?, "contact"), "id"),
        (held, _) => held,
    };
    if let Some(holder) = holder {
        match send_card(&ctx, &place, &row, &holder, Some(format!("gift-card:{id}"))).await {
            Ok(sent) if sent.sent => mark_sent(&ctx, &place, &id).await?,
            Ok(_) => {}
            Err(error) => eprintln!("{}", json!({ "level": "WARN", "message": "Gift card code not sent", "giftCardId": id, "reason": error.to_string() })),
        }
    }
    Ok(gift_out(&row))
}

async fn gift_redeem(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let code = gift_code_typed(&st(&input, "code"));
    let by_code = |lock: &'static str| {
        let code = code.clone();
        let place = place.clone();
        async move {
            sql_one(
                db,
                &format!("SELECT * FROM payments.gift_cards WHERE sub_account_id = $1 AND account_id = $2 AND code = $3 AND deleted_at IS NULL{lock}"),
                params![place.sub_account_id.as_str(), place.account_id.as_str(), code.as_str()],
            )
            .await
        }
    };
    let seen = by_code("").await?.ok_or_else(not_found)?;
    let card = lock_under(&ctx, &place, "gift-card", &[st(&seen, "id")], || by_code(" FOR UPDATE"), &[], &[]).await?.ok_or_else(not_found)?;
    if let Some(contact) = s(&card, "contact_id") {
        visible_contact_or_missing(&ctx, &place, &contact, "contact", true).await?;
    }
    let balance = n(&card, "balance_micros");
    let currency = st(&card, "currency");
    let amount = get(&input, "amount");
    let micros = n(amount, "amountMicros");
    if st(amount, "currency") != currency {
        return Err(invalid("amount", format!("This gift card is in {currency}.")).into());
    }
    if micros <= 0 || !is_whole_minor(micros, &currency) {
        return Err(invalid("amount", "Redeem a positive amount in whole minor units, such as cents.").into());
    }
    if micros > balance {
        return Err(invalid("amount", format!("That is more than is left on the card: {}.", format(balance, &currency))).into());
    }
    let row_place = RowPlace::from(&place);
    let id = st(&card, "id");
    let before = snap(db, "gift-card", &row_place, &id, false).await?;
    db.execute(
        "UPDATE payments.gift_cards SET balance_micros = balance_micros - $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str(), micros],
    )
    .await?;
    log_row(&ctx, "gift-card", &row_place, &id, before.as_ref()).await?;
    let row = sql_one(db, "SELECT * FROM payments.gift_cards WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str()])
        .await?
        .ok_or_else(not_found)?;
    Ok(gift_masked(&row))
}

async fn payment_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let asked = st(&input, "id");
    let refunded = sql_one(
        db,
        "SELECT payment_id FROM payments.refunds WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), asked.as_str()],
    )
    .await?;
    let payment_id = refunded.as_ref().and_then(|r| s(r, "payment_id")).unwrap_or(asked);
    let payment = payment_row(db, &place, &payment_id, false).await?.ok_or_else(not_found)?;
    if let Some(contact) = s(&payment, "contact_id").filter(|c| !c.is_empty()) {
        visible_contact_or_missing(&ctx, &place, &contact, "contact", true).await?;
    }
    let about = sql_one(
        db,
        &format!(
            "SELECT coalesce((SELECT array_agg(DISTINCT x.pid ORDER BY x.pid) FROM (
                    SELECT nullif(l->>'productId', '')::uuid AS pid FROM payments.orders o, jsonb_array_elements(o.lines) l
                     WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.id = $3
                    UNION ALL
                    SELECT nullif(l->>'productId', '')::uuid FROM payments.invoices i, jsonb_array_elements(i.lines) l
                     WHERE i.sub_account_id = $1 AND i.account_id = $2 AND i.id = $4
                    UNION ALL
                    SELECT pr.product_id FROM payments.subscriptions s
                      JOIN payments.prices pr ON pr.sub_account_id = s.sub_account_id AND pr.account_id = s.account_id AND pr.id = s.price_id
                     WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.id = $5) x WHERE x.pid IS NOT NULL), '{{}}') AS product_ids,
                coalesce((SELECT o.coupon_code FROM payments.orders o WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.id = $3),
                         (SELECT c.coupon_code FROM payments.checkouts c WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.id = $6),
                         (SELECT s.coupon_code FROM payments.subscriptions s WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.id = $5)) AS coupon_code,
                (SELECT coalesce(sum(r.amount_micros - r.fee_micros), 0)::bigint FROM payments.refunds r
                  WHERE r.sub_account_id = $1 AND r.account_id = $2 AND r.payment_id = $7 AND r.status <> 'failed' AND r.deleted_at IS NULL
                    AND r.id::text IN (SELECT f->>'id' FROM payments.orders o, jsonb_array_elements(o.lines) l, jsonb_array_elements(l->'refunds') f
                                        WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.id = $3 AND jsonb_typeof(l->'refunds') = 'array')) AS items_refunded,
                (SELECT to_jsonb(x) FROM ({}) x) AS dispute",
            disputes_of("$1", "$2", "$7")
        ),
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            s(&payment, "order_id"),
            s(&payment, "invoice_id"),
            s(&payment, "subscription_id"),
            s(&payment, "checkout_id"),
            st(&payment, "id")
        ],
    )
    .await?;
    let out = payment_out(&payment);
    let currency = get(&payment, "currency").clone();
    let money = |micros: i64| json!({ "amountMicros": micros, "currency": currency });
    let lost = lost_to_dispute(db, &place, &st(&payment, "id")).await?;
    let sold = sold_cards(db, &place, filled(&payment, "order_id").as_deref(), false).await?;
    let dispute = about.as_ref().map_or(Value::Null, |a| get(a, "dispute").clone());
    let refundable = refund_room(&payment, refundable_micros(&payment, lost), &sold);
    let mut refund_sum = Value::Null;
    if let Some(refund) = input.get("refund") {
        let order = match filled(&payment, "order_id") {
            Some(order_id) => order_by_id(db, &place, &order_id).await?,
            None => None,
        };
        let left = if get(refund, "left").is_null() { refundable } else { n(get(refund, "left"), "amountMicros") };
        if let Ok((part, _)) = refund_part(db, &place, order, &sold, refund, left).await
            && part > 0
        {
            refund_sum = money(part + refund_fee_share(&payment, part));
        }
    }
    Ok(json!({
        "id": out["id"],
        "contactId": out["contactId"],
        "amount": out["amount"],
        "newMoney": money(new_money(&payment, n(&payment, "amount_micros"))),
        "fee": money(n(&payment, "fee_micros")),
        "refunded": money(n(&payment, "refunded_micros")),
        "refunding": money(n(&payment, "refunding_micros")),
        "refundable": money(refundable),
        "refundSum": refund_sum,
        "giftCards": if sold.cards.is_empty() || st(&payment, "method") == "gift-card" { Value::Null } else { json!({ "spent": money(sold.spent), "spare": money(sold.spare()) }) },
        "duplicate": b(&payment, "duplicate"),
        "byHand": st(&payment, "method") != "gift-card" && s(&payment, "provider_payment_id").is_none_or(|id| id.is_empty()),
        "tip": money(n(&payment, "tip_micros")),
        "feeRefunded": money(n(&payment, "fee_refunded_micros")),
        "itemsRefunded": money(about.as_ref().map_or(0, |a| n(a, "items_refunded"))),
        "status": out["status"],
        "productIds": about.as_ref().map_or(json!([]), |a| if get(a, "product_ids").is_null() { json!([]) } else { get(a, "product_ids").clone() }),
        "subscriptionId": out["subscriptionId"],
        "invoiceId": out["invoiceId"],
        "orderId": out["orderId"],
        "couponCode": about.as_ref().map_or(Value::Null, |a| get(a, "coupon_code").clone()),
        "paidAt": if st(&payment, "status") == "succeeded" { out["createdAt"].clone() } else { Value::Null },
        "paymentAccountId": out["paymentAccountId"],
        "method": out["method"],
        "dispute": s(&dispute, "stage").map_or(Value::Null, |stage| {
            let mut out = json!({ "stage": stage, "lost": stage == "lost" });
            for (key, value) in [("reason", get(&dispute, "reason").clone()), ("answerBy", iso(get(&dispute, "answer_by"))), ("answerLink", get(&dispute, "answer_link").clone())] {
                if !value.is_null() {
                    out[key] = value;
                }
            }
            out
        }),
    }))
}

async fn payments_refundable(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let (place, db) = (place_of(&ctx)?, db_of(&ctx)?);
    let mut sum: Option<(i64, Value)> = None;
    for id in arr(&input, "ids").iter().filter_map(Value::as_str) {
        let payment = payment_row(db, &place, id, false).await?.filter(|p| sum.as_ref().is_none_or(|(_, currency)| currency == get(p, "currency")));
        let Some(payment) = payment else { return Ok(json!({ "refundable": null })) };
        let sold = sold_cards(db, &place, filled(&payment, "order_id").as_deref(), false).await?;
        let left = refund_room(&payment, refundable_micros(&payment, lost_to_dispute(db, &place, id).await?), &sold);
        sum = Some((sum.map_or(0, |(sum, _)| sum) + left, get(&payment, "currency").clone()));
    }
    Ok(json!({ "refundable": sum.map(|(micros, currency)| json!({ "amountMicros": micros, "currency": currency })) }))
}

async fn card_detach(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let due = sql_rows(
        db,
        &format!(
            "SELECT id, payment_account_id, detach_token, detach_queued_at < now() - interval '7 days' AS given_up FROM payments.cards
          WHERE sub_account_id = $1 AND account_id = $2 AND detach_token IS NOT NULL AND detach_next_at <= now()
          ORDER BY detach_next_at, id LIMIT {DETACH_BATCH} FOR UPDATE SKIP LOCKED"
        ),
        params![place.sub_account_id.as_str(), place.account_id.as_str()],
    )
    .await?;
    if due.is_empty() {
        return Ok(kept(&ctx, json!({ "removed": 0, "waiting": 0 })));
    }
    let clear = |id: String| {
        let place = place.clone();
        async move {
            db.execute(
                "UPDATE payments.cards SET detach_token = NULL, detach_queued_at = NULL, detach_next_at = NULL, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str()],
            )
            .await
        }
    };
    let mut removed = 0;
    let mut waiting = 0;
    for card in &due {
        let card_id = st(card, "id");
        let account = sql_one(db, "SELECT provider, provider_account_id FROM payments.accounts WHERE account_id = $1 AND id = $2", params![place.account_id.as_str(), st(card, "payment_account_id")]).await?;
        let provider = match &account {
            Some(a) => deps.provider(&st(a, "provider")).await?,
            None => None,
        };
        let (Some(account), Some(provider)) = (account, provider.filter(|p| p.offers(madops_base::seams::payment_providers::OptionalMethod::DetachCard))) else {
            clear(card_id).await?;
            removed += 1;
            continue;
        };
        let answer = provider.detach_card(CardRequest { provider_account_id: st(&account, "provider_account_id"), card: st(card, "detach_token") }).await.unwrap_or(Ok(()));
        match answer.as_ref().err().map(ProviderError::refusal) {
            None => {
                clear(card_id).await?;
                removed += 1;
            }
            Some(Some(refusal)) if !refusal.of_this_try() => {
                clear(card_id).await?;
                removed += 1;
            }
            Some(_) if b(card, "given_up") => {
                clear(card_id.clone()).await?;
                business_event(
                    &ctx,
                    "payments.needs-attention",
                    Some(&place.sub_account_id),
                    json!({
                        "cardId": card_id,
                        "message": DETACH_GIVEN_UP,
                        "attention": {
                            "key": format!("card-not-removed:{card_id}"),
                            "kind": "card-not-removed",
                            "title": "An erased Contact's saved card is still at the payment provider",
                            "detail": DETACH_GIVEN_UP,
                            "about": { "kind": "payment-account", "id": get(card, "payment_account_id") },
                            "fix": { "label": "Open payment settings", "tool": null, "input": null, "url": fix_page(Some(&place.sub_account_id), "settings/payment-accounts") },
                            "deadline": null,
                            "right": { "module": "payments", "action": "manage-settings" },
                        },
                    }),
                );
            }
            Some(_) => {
                db.execute(
                    "UPDATE payments.cards SET detach_tries = detach_tries + 1, detach_next_at = now() + payments.charge_look_gap(now() - detach_queued_at) WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                    params![place.sub_account_id.as_str(), place.account_id.as_str(), card_id.as_str()],
                )
                .await?;
                waiting += 1;
            }
        }
    }
    let out = json!({ "removed": removed, "waiting": waiting });
    if removed + waiting > 0 {
        business_event(&ctx, "payments.cards.detach-processed", Some(&place.sub_account_id), out.clone());
    }
    Ok(out)
}

fn refund_items() -> Schema {
    z::array(z::object([("lineId", id()), ("quantity", z::whole_number_in(Some(1.0), None))]))
}

fn amount_spends(named: Option<bool>) -> Spends {
    Spends {
        estimate: Arc::new(move |input: &Value, _| capped(get(input, "amount"), &s(input, "description").unwrap_or_else(|| CARD_CHARGE.to_owned()))),
        reserve: None,
        when_refused: None,
        named: Some(match named {
            Some(always) => Arc::new(move |_: &Value| always),
            None => Arc::new(|input: &Value| !get(input, "amount").is_null()),
        }),
    }
}

pub fn tools() -> Vec<Tool> {
    vec![
        pay_tool(
            RoleAction::Refund,
            Tool {
                name: "payments.refunds.create",
                title: "Refund a payment",
                description: "Refunds a payment in full or in part on the Payment account that took it, whatever the default is now. With no amount, everything left, or what the buyer paid for the items named. items: the items of the payment's order that come back (lineId and quantity, never more than are left to refund of each), each counted once; those kept in stock go back in stock, unless restock is false. A payment that carried a processing fee gives back the fee's share of the amount on top (the fee times the amount over what it paid besides the fee, rounded half up; the refund that leaves nothing gives back the rest), so the amount is of what it paid besides the fee. since: when the amount was worked out, as an item in Needs attention gives it; refused when some of the payment went back after that. left: what payments.payments.get gave as refundable when the refund was decided; refused when that has changed, so two people don't refund the same twice. With left, the same amount asked for again while the payment provider hasn't answered the first gives back that first refund, with earlier: no second one is made. A refund cannot be undone. The customer sees the optional reason on the refund receipt. Leave out internal notes. Where the order sold gift cards, what was spent from them can't be refunded, and what is refunded for them comes off their balance.",
                input: z::object([
                    ("paymentId", id()),
                    ("amount", money_input_schema().optional()),
                    ("since", instant().optional()),
                    ("left", money_input_schema().optional()),
                    ("items", refund_items().optional()),
                    ("restock", z::boolean().optional()),
                    ("reason", z::string().optional()),
                ])
                .refine_with(
                    |v| v.is_none_or(|v| !get(v, "amount").is_null() || !v.get("items").and_then(Value::as_array).is_some_and(Vec::is_empty)),
                    z::RefineParams { message: Some("Name at least one item to refund, or leave items out to refund everything left.".into()), path: vec!["items".into()], ..Default::default() },
                ),
                output: z::object([("refund", refund_schema()), ("payment", payment()), ("earlier", z::boolean().optional())]),
                tables: vec!["payments.refunds", "payments.payments", "payments.invoices", "payments.gift_cards", "payments.orders", "payments.variants"],
                action_class: ActionClass::Compensatable,
                includes: vec![SEND_MESSAGE],
                spends: Some(Spends { estimate: Arc::new(|_: &Value, _| capped(&Value::Null, "Money refunded")), ..amount_spends(None) }),
                examples: vec![json!({ "paymentId": EXAMPLE_ID })],
                handler: handler(refund_create),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: "payments.cards.save",
                title: "Save a card",
                description: "Saves a Contact's card from a token of the provider's hosted fields, never a card number, with the wording of their agreement to future charges and its time.",
                input: z::object([("contactId", id()), ("card", not_a_guess(z::string().min(1))), ("agreement", z::string().min(1))]),
                output: saved_card(),
                tables: vec!["payments.cards"],
                action_class: ActionClass::Reversible,
                examples: vec![json!({ "contactId": EXAMPLE_ID, "card": "tok_fake_visa", "agreement": "I agree to future charges." })],
                handler: handler(card_save),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: "payments.cards.charge",
                title: "Charge a saved card",
                description: "Charges a Contact's saved card an amount they agreed to, on the Payment account that holds the card: the card named (paymentMethodId), or the Contact's newest saved card (contactId), as a workflow's charge step does. The description is optional (\"Card charge\" when left out). An agent above its Grant's money cap waits for a person.",
                input: z::object([("paymentMethodId", id().optional()), ("contactId", id().optional()), ("amount", money_input_schema()), ("description", z::string().trim().min(1).optional()), ("once", z::platform_field(z::string()).optional()), ("restOf", z::platform_field(reference_schema().describe("What it is the rest of: the card its deposit kept is charged, and no other.")).optional())]),
                output: payment(),
                tables: vec!["payments.payments", "payments.card_links"],
                action_class: ActionClass::Compensatable,
                includes: vec![SEND_MESSAGE],
                spends: Some(amount_spends(Some(true))),
                examples: vec![json!({ "paymentMethodId": EXAMPLE_ID, "amount": usd(25.0), "description": "Agreed monthly service" })],
                handler: handler(card_charge),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: "payments.cards.remove",
                title: "Remove a saved card",
                description: "Removes a saved card, so nothing more is charged on it.",
                input: z::object([("id", id())]),
                output: saved_card(),
                tables: vec!["payments.cards"],
                action_class: ActionClass::Reversible,
                takes_away: TakesAway::Yes,
                examples: vec![json!({ "id": EXAMPLE_ID })],
                handler: handler(card_remove),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: DETACH_TOOL,
                title: "Remove erased Contacts' cards at the provider",
                description: "For the platform's timers only: asks the payment provider to remove each saved card of an erased Contact of this Sub-account (50 a run), so the provider keeps no card for it, and clears the card's token held for that. A provider that no longer knows the card has nothing left to remove. One with no answer is asked again later; after 7 days of none its token is cleared all the same and Needs attention says to remove the card in the Payment account.",
                input: due_event(),
                output: z::object([("removed", z::number().int().nonnegative()), ("waiting", z::number().int().nonnegative())]),
                tables: vec!["payments.cards"],
                action_class: ActionClass::Irreversible,
                undo: UndoRule::none("A card removed at the provider cannot be put back; the Contact it was saved for is erased."),
                principals: vec![PrincipalKind::System],
                examples: vec![json!({ "eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": "payments.cards-detach", "recordKind": null, "recordId": null, "data": {}, "activityId": null, "occurredAt": "2027-02-04T00:00:00.000Z" })],
                handler: handler(card_detach),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Create,
            Tool {
                name: "payments.gift-cards.issue",
                title: "Issue a gift card",
                description: "Issues a gift card for an amount, to a Contact or an email address, with a code to pay with at checkout or at the counter. The Contact, or the email address (added as a Contact when none has it), gets the code once, by email, or by text when the Contact has no email address.",
                input: z::object([("amount", money_input_schema()), ("contactId", id().optional()), ("email", z::string().optional())]),
                output: gift_card(),
                tables: vec!["payments.gift_cards"],
                action_class: ActionClass::Compensatable,
                includes: vec![SEND_MESSAGE, "contacts.upsert"],
                shown_once: vec!["code"],
                examples: vec![json!({ "amount": usd(50.0) })],
                handler: handler(gift_issue),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: "payments.gift-cards.redeem",
                title: "Redeem a gift card",
                description: "Takes an amount off a gift card at the counter. The balance never goes below zero.",
                input: z::object([("code", not_a_guess(z::string())), ("amount", money_input_schema()), ("orderId", id().optional())]),
                output: gift_card(),
                tables: vec!["payments.gift_cards"],
                action_class: ActionClass::Compensatable,
                examples: vec![json!({ "code": "GIFT-0000-0000-0000", "amount": usd(10.0) })],
                handler: handler(gift_redeem),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.payments.get",
                title: "Get a payment",
                description: "Reads one payment from the payments ledger as it stands now: its Contact, amount and what is refunded, its status, the products it paid for, its subscription, invoice and order, the coupon used, when it was paid, its Payment account, and its dispute as the provider last said. id is the payment's, or a refund's (then it answers the payment that refund was made on). A Role limited to assigned Records reads only its Contacts' payments.",
                input: z::object([
                    ("id", id()),
                    ("refund", json_param(z::object([("amount", money_input_schema().optional()), ("items", refund_items().optional()), ("left", money_input_schema().optional())])).optional().describe("A refund as payments.refunds.create takes it, to read what it would give back in refundSum; nothing is refunded.")),
                ]),
                output: payment_detail(),
                tables: vec![],
                action_class: ActionClass::Read,
                examples: vec![json!({ "id": EXAMPLE_ID })],
                handler: handler(payment_get),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.payments.refundable",
                title: "Read what is left to refund of an appointment's payments",
                description: "For Calendars only, when it reads or cancels an appointment: what is still refundable of these payments of the appointment together, as one sum. Null when one of them can't be found.",
                input: z::object([("ids", z::array(id()).max(100))]),
                output: z::object([("refundable", money_schema().nullable())]),
                tables: vec![],
                action_class: ActionClass::Read,
                principals: staff_and_visitors(),
                nested_in: Some(vec!["calendars.bookings.get", "calendars.bookings.manage-get", "calendars.bookings.cancel"]),
                examples: vec![json!({ "ids": [EXAMPLE_ID] })],
                handler: handler(payments_refundable),
                ..Tool::default()
            },
        ),
    ]
}
