// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::attention::fix_page;
use madops_base::context::{Ctx, kept};
use madops_base::error::Error;
use madops_base::params;
use madops_base::seams::engine::due_event;
use madops_base::seams::payment_providers::{CardRequest, ProviderError, SaveCardAnswer};
use madops_base::shared::email_layout::{EmailBlock, email_blocks_html, email_blocks_text};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CostEstimate, RoleAction, Spends, Tool, UndoRule, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::card_link_store::business_name;
use crate::common::{
    Message, RowPlace, SEND_MESSAGE, account_of, business_event, can_take_payments, contact_info, db_of, invalid, lock_under, log_row, masked_gift_code, not_found, pay_tool, place_of, provider_of, sales_account,
    send_to_contact, snap, sql_one, sql_rows, take_referenced,
};
use crate::deps::deps;
use crate::ledger::{ChargeInput, ReceiptAbout, charge, disputes_of, lost_to_dispute, receipt, refund, refundable_micros};
use crate::money::{format, is_whole_minor};
use crate::schemas::{EXAMPLE_ID, gift_card, id, instant, money_input_schema, money_schema, payment, refund as refund_schema, saved_card, usd};
use crate::store::{card_out, card_row, contact_card_row, payment_out, payment_row, refund_out};
use crate::tools::invoices::visible_contact_or_missing;
use crate::util::{b, get, n, s, st};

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
        ("fee", money_schema()),
        ("refunded", money_schema()),
        ("refundable", money_schema()),
        ("tip", money_schema()),
        ("feeRefunded", money_schema()),
        ("status", z::enumeration(&["processing", "succeeded", "failed"])),
        ("productIds", z::array(id())),
        ("subscriptionId", id().nullable()),
        ("invoiceId", id().nullable()),
        ("orderId", id().nullable()),
        ("couponCode", z::string().nullable()),
        ("paidAt", instant().nullable()),
        ("paymentAccountId", id().nullable()),
        ("dispute", z::object([("stage", z::enumeration(&["created", "won", "lost"])), ("lost", z::boolean())]).nullable()),
    ])
}

const CARD_CHARGE: &str = "Card charge";

fn capped(amount: &Value, description: &str) -> CostEstimate {
    CostEstimate {
        amount_micros: if amount.is_null() { 0 } else { n(amount, "amountMicros") },
        currency: if amount.is_null() { "USD".to_owned() } else { st(amount, "currency") },
        description: description.to_owned(),
    }
}

async fn refund_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let payment_id = st(&input, "paymentId");
    let payment = lock_under(&ctx, &place, "payment", std::slice::from_ref(&payment_id), || payment_row(db, &place, &payment_id, true), &[], &[]).await?;
    let payment = payment.ok_or_else(not_found)?;
    if let Some(contact_id) = s(&payment, "contact_id").filter(|c| !c.is_empty()) {
        visible_contact_or_missing(&ctx, &place, &contact_id, "contact", true).await?;
    }
    let status = st(&payment, "status");
    if status != "succeeded" {
        return Err(invalid("paymentId", format!("This payment is {status}, so there is nothing to refund yet.")).into());
    }
    let currency = st(&payment, "currency");
    let lost = lost_to_dispute(db, &place, &st(&payment, "id")).await?;
    let left = refundable_micros(&payment, lost);
    let asked = get(&input, "amount");
    let amount = if asked.is_null() { left } else { n(asked, "amountMicros") };
    if !asked.is_null() && st(asked, "currency") != currency {
        return Err(invalid("amount", format!("This payment is in {currency}.")).into());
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
    let done = refund(&ctx, &deps, &place, &payment, amount, s(&input, "reason").as_deref()).await?;
    let row = sql_one(
        db,
        "SELECT * FROM payments.refunds WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), done.refund_id.as_str()],
    )
    .await?
    .ok_or_else(not_found)?;
    Ok(json!({ "refund": refund_out(&row), "payment": payment_out(&done.payment) }))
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

async fn card_charge(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let card_id = s(&input, "paymentMethodId");
    let contact_id = s(&input, "contactId");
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
            saved_token: s(&card, "provider_token"),
            contact_id: Some(card_contact.clone()),
            customer: card_contact.clone(),
            description: description.clone(),
            path: "paymentMethodId".into(),
            ..ChargeInput::new(&place, &account)
        },
    )
    .await?;
    if b(&payment, "again") && !ctx.activity.recorded() {
        return Ok(kept(&ctx, payment_out(&payment)));
    }
    if st(&payment, "status") == "succeeded" {
        let payment_id = st(&payment, "id");
        receipt(&ctx, db, &place, ReceiptAbout { kind: "payment", id: &payment_id }, Some(&card_contact), &description, micros, &currency, None, None).await?;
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

fn gift_code() -> String {
    let mut bytes = [0u8; 6];
    rand::fill(&mut bytes[..]);
    let hex: String = bytes.iter().map(|b| format!("{b:02X}")).collect();
    let groups: Vec<&str> = (0..3).map(|i| &hex[i * 4..i * 4 + 4]).collect();
    format!("GIFT-{}", groups.join("-"))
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
    if let Some(contact) = contact_info(db, &place, contact_id.as_deref().filter(|c| !c.is_empty())).await? {
        let to = contact.email.or_else(|| s(&input, "email").filter(|e| !e.trim().is_empty()));
        if to.is_some() {
            let said = gift_card_email(&business_name(db, &place).await?, &code, &madops_base::shared::money::format(micros, &currency));
            let sent = send_to_contact(
                &ctx,
                Message { contact_id: contact.id, channel: "email".into(), to, subject: said.0, body: said.1.clone(), key: Some(format!("gift-card:{id}")), email: Some((said.1, said.2)), action: None },
            )
            .await;
            if let Err(error) = sent {
                eprintln!("{}", json!({ "level": "WARN", "message": "Gift card code not emailed", "giftCardId": id, "reason": error.to_string() }));
            }
        }
    }
    Ok(gift_out(&row))
}

fn gift_card_email(business: &str, code: &str, amount: &str) -> (String, String, String) {
    let (subject, pay) = if business.is_empty() {
        (format!("Your {amount} gift card"), "To use it, give this code when you pay.".to_owned())
    } else {
        (format!("{business} sent you a {amount} gift card"), format!("To use it, give this code when you pay {business}."))
    };
    let blocks = [
        EmailBlock::Rows { rows: vec![("Gift card code".into(), code.to_owned()), ("Value".into(), amount.to_owned())] },
        EmailBlock::Text { text: pay },
        EmailBlock::Note { text: "Keep this email safe: anyone who has the code can spend the card.".into() },
    ];
    (subject, email_blocks_text(&blocks), email_blocks_html(&blocks))
}

async fn gift_redeem(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let code = st(&input, "code");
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
                (SELECT x.stage FROM ({}) x) AS stage",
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
    let stage = about.as_ref().and_then(|a| s(a, "stage")).filter(|s| !s.is_empty());
    Ok(json!({
        "id": out["id"],
        "contactId": out["contactId"],
        "amount": out["amount"],
        "fee": money(n(&payment, "fee_micros")),
        "refunded": money(n(&payment, "refunded_micros")),
        "refundable": money(refundable_micros(&payment, lost)),
        "tip": money(n(&payment, "tip_micros")),
        "feeRefunded": money(n(&payment, "fee_refunded_micros")),
        "status": out["status"],
        "productIds": about.as_ref().map_or(json!([]), |a| if get(a, "product_ids").is_null() { json!([]) } else { get(a, "product_ids").clone() }),
        "subscriptionId": out["subscriptionId"],
        "invoiceId": out["invoiceId"],
        "orderId": out["orderId"],
        "couponCode": about.as_ref().map_or(Value::Null, |a| get(a, "coupon_code").clone()),
        "paidAt": if st(&payment, "status") == "succeeded" { out["createdAt"].clone() } else { Value::Null },
        "paymentAccountId": out["paymentAccountId"],
        "dispute": stage.map_or(Value::Null, |stage| json!({ "stage": stage, "lost": stage == "lost" })),
    }))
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
        match answer {
            Ok(()) | Err(ProviderError::Refusal(_)) => {
                clear(card_id).await?;
                removed += 1;
            }
            Err(ProviderError::Failed(_)) if b(card, "given_up") => {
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
            Err(ProviderError::Failed(_)) => {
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

fn amount_spends(description: Option<&'static str>, named: Option<bool>) -> Spends {
    Spends {
        estimate: Arc::new(move |input: &Value, _| capped(get(input, "amount"), &description.map_or_else(|| s(input, "description").unwrap_or_else(|| CARD_CHARGE.to_owned()), str::to_owned))),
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
                description: "Refunds a payment in full or in part on the Payment account that took it, whatever the default is now. With no amount, everything left. A payment that carried a processing fee gives back the fee's share of the amount on top (the fee times the amount over what it paid besides the fee, rounded half up; the refund that leaves nothing gives back the rest), so the amount is of what it paid besides the fee. A refund cannot be undone. The customer sees the optional reason on the refund receipt. Leave out internal notes.",
                input: z::object([("paymentId", id()), ("amount", money_input_schema().optional()), ("reason", z::string().optional())]),
                output: z::object([("refund", refund_schema()), ("payment", payment())]),
                tables: vec!["payments.refunds", "payments.payments", "payments.invoices", "payments.gift_cards"],
                action_class: ActionClass::Compensatable,
                includes: vec![SEND_MESSAGE],
                spends: Some(amount_spends(Some("Money refunded"), None)),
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
                input: z::object([("contactId", id()), ("card", z::string().min(1)), ("agreement", z::string().min(1))]),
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
                input: z::object([("paymentMethodId", id().optional()), ("contactId", id().optional()), ("amount", money_input_schema()), ("description", z::string().trim().min(1).optional())]),
                output: payment(),
                tables: vec!["payments.payments"],
                action_class: ActionClass::Compensatable,
                includes: vec![SEND_MESSAGE],
                spends: Some(amount_spends(None, Some(true))),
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
                description: "Issues a gift card for an amount, to a Contact or an email address, with a code to pay with at checkout or at the counter. A Contact with an email address is emailed the code, once.",
                input: z::object([("amount", money_input_schema()), ("contactId", id().optional()), ("email", z::string().optional())]),
                output: gift_card(),
                tables: vec!["payments.gift_cards"],
                action_class: ActionClass::Compensatable,
                includes: vec![SEND_MESSAGE],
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
                input: z::object([("code", z::string()), ("amount", money_input_schema()), ("orderId", id().optional())]),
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
                input: z::object([("id", id())]),
                output: payment_detail(),
                tables: vec![],
                action_class: ActionClass::Read,
                examples: vec![json!({ "id": EXAMPLE_ID })],
                handler: handler(payment_get),
                ..Tool::default()
            },
        ),
    ]
}
