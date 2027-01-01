// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use madops_base::context::{CallResult, Ctx, NestedCallOptions, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base::json::{iso_ms, same_value, stringify};
use madops_base::kit::{AttemptRule, NewPublicToken, add_public_token, bearer_text, define_attempt_limit, new_bearer_uuid, not_a_guess, proof_secret};
use madops_base::params;
use madops_base::record::country::place_language;
use madops_base::record::fitting::{Fitting, call_fitting, log_arrival};
use madops_base::record::{
    CreatedBy, contact_news, contact_sight, ExportFound, ExportHolds, FileOwner, FindExport, HeldKeys, LoadFields, MadeBy, OwnedFile, PRINCIPALS, Place, SeesObjectsHook, acting_user, add_owned_file, assignment_visibility,
    export_owner, hidden_keys, holds_json, load_fields, may_do, phone_country, place_country, place_today, place_zone, read_holds, reads_contacts, records_with, standard_values, to_csv,
};
use madops_base::seams::declared::platform::BusinessHoursOf;
use madops_base::seams::payment_providers::{CardSetupRequest, FoundCharge, KeepCard};
use madops_base::shared::email::normalise_email;
use madops_base::shared::email_layout::{EmailBlock, email_action_html, email_blocks_html, email_blocks_text};
use madops_base::shared::postal_address::address_text;
use madops_base::shared::{hidden_addresses, with_other_forms_set};
use madops_base::shared::js::{to_lower, trim};
use madops_base::shared::phone::normalise_phone;
use madops_base::shared::wall_clock::date_of;
use madops_base::shared::{micros_of, written_micros};
use madops_base::shared::words::{labelled, number_said, words};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, AttemptLimit, PublicToken, RoleAction, SensitiveKind, Sensitivity, Tool, ToolScope, UndoRule, VisitorEntry, handler};
use serde_json::{Map, Value, json};

use crate::card_link_store::{CardLinkAsked, ask_for_page, business_name, confirm_card_setup, make_card_link};
use crate::checkout_theme::{BUSINESS_LOOK_CALLS, business_logo, page_theme};
use crate::common::{
    MODULE, Message, Named, ON_CONTACT, PageLinks, RowPlace, SEND_MESSAGE, Sent, Snap, account_of, business_event, can_take_payments, contact_info, db_of, gave_way, given_email, holds_email, invalid,
    is_own_account, lock_under, log_row, logged, masked_gift_code, next_number, not_found, page_expiry, page_links, pay_tool, payable_on, place_of, provider_of, record_event, retake_under, sales_account, settings_of, snap, sql_one, sql_rows, staff_and_visitors, still_live, table_of, take_referenced, tell, to_payer, visitor_on, way_to,
};
use crate::coupons::{CouponCustomer, coupon_fits, coupon_for, coupon_off, coupon_payments, redeem_coupon, release_coupon};
use crate::deliveries::{any_rate, closed_dates, day_problem, delivers_to, delivery_facts, delivery_input, first_day, handed_over, is_delivered, nearness, next_day, told_by_form};
use crate::deps::{Deps, deps};
use crate::ledger::{CARD_METHODS, CARD_WAITS_SQL, ChargeInput, ORDER_PLACED, PAID_BY_HAND, Paid, ReceiptAbout, RecordInput, card_waits, charge, disputes_of, receipt, record, refund, refundable_micros};
use crate::invoicing::sends_receipts;
use crate::listing::{Newest, Read, Sorted, contact_words, holds_words, moments_of, newest_after, page_of, read, sorted};
use crate::manual_methods::{AWAITS_BY_HAND_SQL, awaits_by_hand, checkout_status_sql, is_manual_method, keep_release, manual_methods, offered_manual_methods, release_at, release_days_in};
use crate::money::{add, allot, format, is_whole_minor, money, share, subtract, sum, times};
use crate::net_sales::count_sale;
use crate::processing_fees::{CHECKOUT_FEE_METHODS, confirmed_fee, fee_shown, payer_fee, payer_on_page};
use crate::order_receipt::{paid_parts, payments_words, payments_words_on};
use crate::references::{REPORT_TOOLS, report_paid, report_takes};
use crate::renewals::{DAY_MS, keep_renewal, period_after, queue_trial_reminder};
use crate::returns::{left_to_send, refunded_count};
use crate::sent_links::sent_to;
use crate::store::{REFUNDING_SQL, TAKEN_BACK, card_row, order_emails, order_line_out, delivery_seen, delivery_sight, follow_items, follow_prices, order_out, orders_out, payment_out, payment_row, product_gift_card, product_ships, recurring_of, refunded_of, seen_delivery, sees_emails, selling_price, shipping_out, variant_unit, with_emails};
use crate::tax::{Buyer, Delivered, LineTax, Rate, TaxBook, TaxBookOptions, business_buyer, buyer_at, delivery_tax, or_the_shop, sale_tax, start_basis, tax_book, tax_of, with_tax};
use crate::tracking::{same_number, tracking_url};
use crate::tools::catalogue::price_at;
use crate::tools::checks::{call_off_open, end_awaited_cash};
use crate::tools::gift_cards::{MOST_AT_ONCE, card_lines_micros, gifts_given, gifts_input, issue_sold, presents_of};
use crate::tools::money_tools::gift_code_typed;
use crate::tools::subscriptions::{end_unpaid_checkout, end_unpaid_subscription, subscription_created};
use crate::util::{arr, b, day_of_ms, filled, get, ids, is_null, iso, iso_or_empty, js_join, js_string, js_values, ms_of, n, numf, opt_i64, s, st, strings, unique};

fn row_place(place: &Place) -> RowPlace {
    RowPlace::from(place)
}

fn merged(base: &Value, over: &Value) -> Value {
    let mut out = base.as_object().cloned().unwrap_or_default();
    if let Some(more) = over.as_object() {
        for (k, v) in more {
            out.insert(k.clone(), v.clone());
        }
    }
    Value::Object(out)
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(v)) => *v,
        Some(Value::Number(x)) => x.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Some(Value::String(t)) => !t.is_empty(),
        Some(_) => true,
    }
}

struct BuyerFound {
    id: Option<String>,
    made: bool,
    refused: Option<String>,
}

async fn link_receiver(ctx: &Ctx, place: &Place, customer: &Value) -> Result<Option<String>, Error> {
    let Some(sent_to) = s(customer, "sentTo") else { return Ok(None) };
    if holder(ctx, customer, &["email", "phone"], false).await?.is_some() {
        return Ok(None);
    }
    let named = standard_values(db_of(ctx)?, place, "contact", std::slice::from_ref(&sent_to), &["firstName".to_owned(), "lastName".to_owned()], false).await?;
    let Some(theirs) = named.get(&sent_to).cloned().map(Value::Object) else { return Ok(None) };
    let word = |of: &Value, key: &str| filled(of, key).map(|w| to_lower(trim(&w))).filter(|w| !w.is_empty());
    let same_first = word(&theirs, "firstName").is_some_and(|first| word(customer, "firstName") == Some(first));
    let same_last = word(&theirs, "lastName").zip(word(customer, "lastName")).is_none_or(|(a, b)| a == b);
    Ok((same_first && same_last).then_some(sent_to))
}

async fn gives_access(ctx: &Ctx, row: &Value) -> Result<bool, Error> {
    let upsells = strings(row, "upsell_price_ids").into_iter().map(|id| json!({ "priceId": id }));
    let items: Vec<Value> = arr(row, "items").iter().cloned().chain(upsells).collect();
    Ok(b(&offer_terms(ctx, items.iter(), false, None).await?, "access"))
}

async fn buyer_contact(ctx: &Ctx, place: &Place, customer: &Value, from: &Value, access: bool) -> Result<BuyerFound, Error> {
    let email = s(customer, "email").map(|e| trim(&e).to_owned()).filter(|e| !e.is_empty());
    let phone = s(customer, "phone").map(|p| trim(&p).to_owned()).filter(|p| !p.is_empty());
    if access && email.is_none() {
        return Ok(BuyerFound { id: None, made: false, refused: Some("Give your email to order: what you buy opens with it.".to_owned()) });
    }
    if email.is_none() && phone.is_none() {
        return Ok(BuyerFound { id: None, made: false, refused: None });
    }
    let mut ask = Map::new();
    if access {
        ask.insert("ownEmailOnly".into(), json!(true));
    }
    if truthy(customer.get("firstName")) {
        ask.insert("firstName".into(), get(customer, "firstName").clone());
    }
    if truthy(customer.get("lastName")) {
        ask.insert("lastName".into(), get(customer, "lastName").clone());
    }
    if let Some(email) = email {
        ask.insert("email".into(), json!(email));
    }
    if let Some(phone) = phone {
        ask.insert("phone".into(), json!(phone));
    }
    let mut arrival = get(from, "utm").as_object().cloned().unwrap_or_default();
    arrival.extend([
        ("via".to_owned(), json!("payment")),
        ("page".to_owned(), json!(s(from, "page").filter(|page| page.len() <= 2000))),
        ("clickKind".to_owned(), get(from, "click").clone()),
        ("adId".to_owned(), get(from, "campaignId").clone()),
    ]);
    ask.insert("attribution".into(), Value::Object(arrival));
    if let Some(source) = s(from, "source") {
        let outside = matches!(ctx.tenant.principal.kind, PrincipalKind::Visitor | PrincipalKind::System);
        ask.insert(if outside { "source" } else { "newSource" }.into(), json!(source));
    }
    ask.insert("fillBlankName".into(), json!(true));
    let receiver = if access { None } else { link_receiver(ctx, place, customer).await? };
    match ctx.tenant.principal.kind {
        PrincipalKind::System if receiver.is_some() => return Ok(BuyerFound { id: receiver, made: false, refused: None }),
        PrincipalKind::System => ask.extend([("blanksOnly".to_owned(), json!(true)), ("unproven".to_owned(), json!(true))]),
        _ => ask.extend(receiver.map(|id| ("contactId".to_owned(), json!(id)))),
    }
    let Fitting { result, left_out } = call_fitting(&ctx.tools(), "contacts.upsert", ask, None, NestedCallOptions::default()).await?;
    match result {
        CallResult::Ok { data, .. } => {
            let id = s(get(&data, "contact"), "id");
            if let Some(id) = &id {
                log_arrival(ctx, id, None, &left_out);
            }
            Ok(BuyerFound { id, made: st(&data, "result") == "created", refused: left_out.into_iter().next().map(|l| l.why) })
        }
        CallResult::Err(error) => {
            if error.code != ErrorCode::InvalidInput {
                return Ok(BuyerFound { id: None, made: false, refused: None });
            }
            let refused = error.fields.as_ref().and_then(|f| f.first()).map_or_else(|| error.message.clone(), |f| f.message.clone());
            Ok(BuyerFound { id: None, made: false, refused: Some(refused) })
        }
    }
}

async fn holder(ctx: &Ctx, customer: &Value, keys: &[&str], access: bool) -> Result<Option<String>, Error> {
    let mut ask: Map<String, Value> = keys.iter().filter_map(|key| Some(((*key).to_owned(), json!(filled(customer, key)?)))).collect();
    if !ask.contains_key("email") && !ask.contains_key("phone") {
        return Ok(None);
    }
    ask.insert("ownEmailOnly".into(), json!(access));
    Ok(s(&ctx.tools().call(WHO_IS, Value::Object(ask)).await?.into_result()?, "contactId"))
}

async fn who_buys(ctx: &Ctx, place: &Place, row: &Value) -> Result<CouponCustomer, Error> {
    let mut customer = get(row, "customer").clone();
    let email = s(row, "email").or_else(|| s(&customer, "email")).map(|e| to_lower(trim(&e))).filter(|e| !e.is_empty());
    let mut contact_id = s(row, "contact_id").filter(|_| !b(&customer, "typed"));
    if let (None, Some(order_id)) = (&contact_id, s(row, "order_id")) {
        let order = sql_one(
            db_of(ctx)?,
            "SELECT contact_id FROM payments.orders WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), order_id],
        )
        .await?;
        contact_id = order.and_then(|o| s(&o, "contact_id"));
    }
    if contact_id.is_none() && customer.is_object() {
        customer["email"] = json!(email);
        if filled(&customer, "email").or_else(|| filled(&customer, "phone")).is_some() {
            let access = gives_access(ctx, row).await?;
            contact_id = match holder(ctx, &customer, &["email", "phone", "firstName", "lastName"], access).await? {
                None if !access => link_receiver(ctx, place, &customer).await?,
                found => found,
            };
        }
    }
    Ok(CouponCustomer { email, contact_id })
}

pub fn check_range(from: Option<&str>, to: Option<&str>) -> Result<(), ToolError> {
    if let (Some(from), Some(to)) = (from, to)
        && to < from
    {
        return Err(invalid("to", format!("The range ends ({to}) before it starts ({from}).")));
    }
    Ok(())
}

pub fn link_out(links: &PageLinks, l: &Value) -> Value {
    json!({
        "id": get(l, "id"),
        "name": get(l, "name"),
        "url": links.payment_link(&st(l, "token")),
        "active": get(l, "active"),
        "items": get(l, "items"),
        "paymentAccountId": get(l, "payment_account_id"),
        "createdAt": iso_or_empty(get(l, "created_at")),
    })
}

async fn link_row(db: &Db, place: &Place, id: Option<&str>, token: Option<&str>, lock: bool) -> Result<Option<Value>, Error> {
    let sql = format!(
        "SELECT * FROM payments.links WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND {}{}",
        if id.is_some_and(|i| !i.is_empty()) { "id = $3::uuid" } else { "token = $3" },
        if lock { " FOR UPDATE" } else { "" }
    );
    let mut row = sql_one(db, &sql, params![place.sub_account_id.as_str(), place.account_id.as_str(), id.or(token)]).await?;
    follow_items(db, place, row.iter_mut().collect()).await?;
    Ok(row)
}

async fn check_link_items(db: &Db, place: &Place, items: &[Value]) -> Result<(), Error> {
    let mut currency: Option<String> = None;
    for (i, item) in items.iter().enumerate() {
        let price = selling_price(db, place, &st(item, "priceId")).await?;
        let Some(price) = price.filter(|p| is_null(p, "product_trashed")) else { return Err(not_found().into()) };
        let price_currency = st(&price, "currency");
        if let Some(c) = &currency
            && price_currency != *c
        {
            return Err(invalid(format!("items.{i}.priceId"), format!("Every item of one payment link is in one currency; this price is in {price_currency}, the others in {c}.")).into());
        }
        currency = Some(price_currency);
        if let Some(adjustable) = item.get("adjustable").filter(|a| truthy(Some(a)))
            && numf(get(adjustable, "min")) > numf(get(adjustable, "max"))
        {
            return Err(invalid(format!("items.{i}.adjustable"), "The least is more than the most.").into());
        }
    }
    Ok(())
}

fn charge_item(ctx: &Ctx, item: &Value, at: usize) -> Result<Value, ToolError> {
    own_reference(ctx, get(item, "reference"), "prices a line it sells")?;
    let amount = get(item, "amount");
    let micros = n(amount, "amountMicros");
    if numf(get(amount, "amountMicros")) <= 0.0 || !is_whole_minor(micros, &st(amount, "currency")) {
        return Err(invalid(format!("items.{at}.amount"), "Charge a positive amount in whole minor units, such as cents."));
    }
    Ok(json!({
        "lineId": madops_base::ids::new_id(),
        "priceId": null,
        "variantId": null,
        "quantity": get(item, "quantity"),
        "seenMicros": null,
        "charge": { "name": get(item, "name"), "amountMicros": get(amount, "amountMicros"), "currency": get(amount, "currency"), "reference": get(item, "reference"), "rest": item.get("rest"), "dates": item.get("dates"), "payNow": b(item, "payNow") },
    }))
}

fn pays_now(checkout: &Value) -> bool {
    arr(checkout, "items").iter().any(|i| b(get(i, "charge"), "payNow"))
}

pub fn own_reference(ctx: &Ctx, reference: &Value, what: &str) -> Result<(), ToolError> {
    let caller = ctx.via.last().map_or("", String::as_str);
    let kind = st(reference, "kind");
    let module = kind.split('.').next().unwrap_or("");
    if module.is_empty() || !caller.starts_with(&format!("{module}.")) {
        let who = if module.is_empty() { "the module it names" } else { module };
        return Err(ToolError::new(ErrorCode::Forbidden, format!("Only {who} {what}, inside its own call; sell a price from the catalogue instead.")));
    }
    Ok(())
}

fn renewals(lines: &[Value], currency: &str, said: impl Fn(&Value) -> String) -> Vec<String> {
    let renewal = |l: &Value| {
        let said = said(l);
        let Some(payments) = opt_i64(get(l, "recurring"), "payments") else { return format!("{said} until I cancel") };
        let pays = get(l, "pays");
        let first = opt_i64(pays, "payments").unwrap_or(payments);
        let total = n(pays, "firstMicros") * first + n(pays, "thenMicros") * (payments - first);
        format!("{said}, {payments} payments and {} in total", format(total, currency))
    };
    lines.iter().filter(|l| !is_null(l, "recurring")).map(renewal).collect()
}

fn payments_on_page(line: &Value, currency: &str) -> String {
    payments_words_on("en", line, currency, str::to_owned)
}

fn rest_on_card(items: &[Value]) -> Option<Value> {
    let mut asked = items.iter().map(|i| get(i, "charge")).filter(|c| !is_null(get(c, "rest"), "on"));
    let (Some(charge), None) = (asked.next(), asked.next()) else { return None };
    let amount = get(get(charge, "rest"), "amount");
    Some(json!({ "amountMicros": get(amount, "amountMicros"), "currency": get(amount, "currency"), "reference": get(charge, "reference") }))
}

fn card_agreement(business: &str, renewals: &[String], upsells: bool, rest: Option<&Value>) -> Option<String> {
    let renewals = (!renewals.is_empty()).then(|| renewals.join(" and "));
    let rest = rest.map(|rest| format!("{} before the appointment", format(n(rest, "amountMicros"), &st(rest, "currency"))));
    let offers = upsells.then(|| "for an offer I accept after paying".to_owned());
    if renewals.is_none() && offers.is_none() && rest.is_none() {
        return None;
    }
    let parts: Vec<String> = [renewals, offers, rest].into_iter().flatten().collect();
    Some(format!("I agree that {} may charge this card {}.", if business.is_empty() { "this business" } else { business }, parts.join(", and ")))
}

struct Meta {
    product_id: String,
    recurring: Option<(String, i64)>,
    untaxed: bool,
    gift_card: bool,
    grams: Option<i64>,
}

struct Quote {
    lines: Vec<Value>,
    meta: Vec<Meta>,
    items: Vec<Value>,
    changes: Vec<Value>,
    choices: Vec<Value>,
    currency: String,
    subtotal: i64,
    discount: i64,
    shipping: Option<i64>,
    ships: bool,
    tax: i64,
    delivery_tax: Vec<LineTax>,
    total: i64,
    options: Vec<Value>,
    coupon: Option<Value>,
    coupon_code: Option<String>,
    off: Vec<i64>,
    buyer: Buyer,
    book: TaxBook,
    country: Option<String>,
}

impl Quote {
    fn shown(&self) -> Value {
        json!({
            "lines": self.lines,
            "currency": self.currency,
            "subtotal": self.subtotal,
            "discount": self.discount,
            "shipping": self.shipping,
            "tax": self.tax,
            "total": self.total,
            "options": self.options,
            "changes": self.changes,
            "choices": self.choices,
            "ships": self.ships,
        })
    }

    fn before_delivery(&self) -> i64 {
        let taxed = if self.book.inclusive { 0 } else { self.delivery_tax.iter().map(|t| t.amount_micros).sum() };
        self.total - self.shipping.unwrap_or(0) - taxed
    }

    fn gone(&self) -> Option<&Value> {
        self.changes.iter().find(|c| matches!(get(c, "kind").as_str(), Some("sold-out" | "removed")))
    }

    fn trials(&self) -> Vec<&Value> {
        self.lines.iter().filter(|l| !is_null(l, "trial")).collect()
    }

    fn confirmed(&self, input: &Value, shown: Option<i64>) -> Result<(), ToolError> {
        let total = format(self.total, &self.currency);
        if let Some(confirm) = input.get("confirmTotal").filter(|c| truthy(Some(c))) {
            if numf(get(confirm, "amountMicros")) != self.total as f64 || st(confirm, "currency") != self.currency {
                return Err(invalid("confirmTotal", format!("The total changed: it is now {total}. Confirm the new total to pay.")));
            }
        } else if shown.is_some_and(|shown| shown != self.before_delivery()) {
            return Err(invalid("confirmTotal", format!("The total changed since the checkout started: it is now {total}. Confirm the new total to pay.")));
        }
        let trials = self.trials();
        let seen = arr(input, "confirmTrials");
        let same = |(was, line): (&Value, &&Value)| {
            let pays = get(line, "pays");
            let costs = |shown: &str, now: &str| n(get(was, shown), "amountMicros") == n(pays, now);
            costs("first", "firstMicros") && costs("then", "thenMicros") && n(was, "payments") == n(pays, "payments") && st(was, "paysFrom") <= st(get(line, "trial"), "paysFrom")
        };
        if input.get("confirmTrials").is_none() || (seen.len() == trials.len() && seen.iter().zip(&trials).all(same)) {
            return Ok(());
        }
        if trials.is_empty() {
            return Err(invalid("confirmTrials", "The free trial is no longer offered. Confirm the order without it."));
        }
        let now: Vec<String> = trials.iter().map(|line| format!("{}: {}.", st(line, "description"), payments_on_page(line, &self.currency))).collect();
        Err(invalid("confirmTrials", format!("What is paid after the free trial changed. {} Confirm it to start.", now.join(" "))))
    }

    fn unchosen(&self) -> bool {
        self.choices.iter().any(|c| is_null(c, "variantId") && !arr(c, "variants").is_empty())
    }
}

struct QuoteAsk<'a> {
    row: &'a Value,
    coupon_code: Option<String>,
    stored: bool,
    customer: CouponCustomer,
    address: Option<Value>,
    shipping_rate_id: Option<String>,
    pickup: bool,
    lock_stock: bool,
    lock_coupon: bool,
    now: i64,
    deps: &'a Deps,
    payment_account_id: Option<String>,
    terms: Value,
}

fn change(line_id: &Value, kind: &str, message: String) -> Value {
    json!({ "lineId": line_id, "kind": kind, "message": message })
}

fn couponed(coupon: Option<&Value>, meta: Option<&Meta>) -> bool {
    coupon.is_some_and(|c| {
        let limited = arr(c, "product_ids");
        let product = meta.map_or("", |m| m.product_id.as_str());
        !meta.is_some_and(|m| m.gift_card) && (limited.is_empty() || limited.iter().any(|p| p.as_str() == Some(product)))
    })
}

async fn had_trials(db: &Db, place: &Place, customer: &CouponCustomer, product_ids: &[String]) -> Result<Vec<String>, Error> {
    let own = contact_info(db, place, customer.contact_id.as_deref()).await?.and_then(|c| c.email);
    let mut buyers: Vec<String> = customer.contact_id.iter().cloned().collect();
    for email in own.iter().chain(&customer.email) {
        buyers.extend(records_with(db, place, "contact", "email", email).await?);
    }
    let had = sql_rows(
        db,
        "SELECT DISTINCT p.product_id FROM payments.subscriptions s JOIN payments.prices p ON p.sub_account_id = s.sub_account_id AND p.account_id = s.account_id AND p.id = s.price_id
          WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.contact_id = ANY($3::uuid[]) AND p.product_id = ANY($4::uuid[]) AND s.checkout_id IS NOT NULL AND s.starts_at IS NOT NULL
            AND (s.status <> 'cancelled' OR s.created_told_at IS NOT NULL)",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), ids(&buyers), ids(product_ids)],
    )
    .await?;
    Ok(had.iter().map(|r| st(r, "product_id")).collect())
}

async fn has_bought(db: &Db, place: &Place, contact_id: Option<&str>, product_id: &str) -> Result<bool, Error> {
    let orders = sql_rows(
        db,
        "SELECT o.lines FROM payments.orders o LEFT JOIN payments.checkouts c ON c.sub_account_id = o.sub_account_id AND c.account_id = o.account_id AND c.id = o.checkout_id
          WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.contact_id = $3 AND o.deleted_at IS NULL AND o.lines @> $4::jsonb AND coalesce(c.status, 'paid') IN ('paid', 'recovered')
            AND coalesce((SELECT sum(p.amount_micros) > sum(p.refunded_micros) FROM payments.payments p WHERE p.sub_account_id = o.sub_account_id AND p.account_id = o.account_id AND p.order_id = o.id AND p.status <> 'failed' AND p.deleted_at IS NULL), true)",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), contact_id, stringify(&json!([{ "productId": product_id }]))],
    )
    .await?;
    Ok(orders.iter().flat_map(|o| arr(o, "lines")).any(|l| s(l, "productId").as_deref() == Some(product_id) && n(l, "quantity") > refunded_count(l)))
}

async fn trials_used(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let asked: Vec<String> = arr(&input, "productIds").iter().filter_map(|p| p.as_str().map(str::to_owned)).collect();
    let customer = CouponCustomer { email: None, contact_id: s(&input, "contactId") };
    Ok(json!({ "productIds": had_trials(db_of(&ctx)?, &place_of(&ctx)?, &customer, &asked).await? }))
}

async fn buyers_near(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let who = s(&input, "contactId");
    let (near, about) = if who.is_some() {
        (
            "WITH near AS (SELECT o.checkout_id AS id FROM payments.orders o WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.contact_id = $3 AND o.checkout_id IS NOT NULL
               UNION SELECT c.id FROM payments.checkouts c WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.customer ->> 'sentTo' = $3::text
               UNION SELECT c.id FROM payments.checkouts c WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.phone = ANY ($4::text[])) ",
            "c.id IN (SELECT id FROM near) AND (o.contact_id = $3 OR c.customer ->> 'sentTo' = $3::text OR c.phone = ANY ($4::text[]))",
        )
    } else {
        ("", "($3::uuid IS NULL OR $4::text[] IS NULL) AND c.phone IS NOT NULL")
    };
    let sql = format!(
        "{near}SELECT o.contact_id, c.customer ->> 'sentTo' AS sent_to, c.phone FROM payments.checkouts c JOIN payments.orders o ON o.sub_account_id = c.sub_account_id AND o.account_id = c.account_id AND o.id = c.order_id
          WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.status IN ('paid', 'recovered') AND o.contact_id IS NOT NULL AND {about} ORDER BY c.created_at DESC LIMIT 1000"
    );
    let found = sql_rows(db_of(&ctx)?, &sql, params![place.sub_account_id.as_str(), place.account_id.as_str(), who, list_ids(&input, "phones")]).await?;
    Ok(json!({ "paid": found.iter().map(|r| json!({ "contactId": st(r, "contact_id"), "sentTo": s(r, "sent_to"), "phone": s(r, "phone") })).collect::<Vec<_>>() }))
}

fn in_hand(item: &Value) -> bool {
    !is_null(item, "taken") && !b(get(item, "taken"), "unpaid")
}

pub(super) async fn offer_terms<'a>(ctx: &Ctx, items: impl Iterator<Item = &'a Value>, link: bool, checkout_id: Option<&str>) -> Result<Value, Error> {
    let price_ids = unique(items.filter(|i| !in_hand(i)).filter_map(|i| s(i, "priceId")));
    if price_ids.is_empty() {
        return Ok(Value::Null);
    }
    let place = place_of(ctx)?;
    let rows = sql_rows(
        db_of(ctx)?,
        "SELECT * FROM payments.prices WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) ORDER BY array_position($3::uuid[], id)",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), ids(&price_ids)],
    )
    .await?;
    let prices: Vec<Value> = rows.iter().map(price_at).collect();
    match ctx.tools().call(OFFER_TERMS, json!({ "prices": prices, "link": link, "checkoutId": checkout_id })).await?.into_result() {
        Ok(terms) => Ok(terms),
        Err(error) if matches!(error.code, ErrorCode::UnknownTool | ErrorCode::Forbidden | ErrorCode::NotFound) => Ok(Value::Null),
        Err(error) => Err(error.into()),
    }
}

fn on_sale(ctx: &Ctx, terms: &Value) -> Result<(), Error> {
    let Some(name) = s(terms, "shut") else { return Ok(()) };
    let why = if ctx.tenant.principal.kind == PrincipalKind::Visitor { "" } else { " It opens in the Client Portal, which is closed." };
    Err(invalid("items", format!("\"{name}\" is not on sale right now.{why} Nothing was charged.")).into())
}

async fn quote(db: &Db, place: &Place, items: &[Value], ask: &QuoteAsk<'_>) -> Result<Quote, Error> {
    let settings = settings_of(db, place, false).await?;
    let closed = [strings(&ask.terms, "closed"), strings(&ask.terms, "unsold")].concat();
    let once = strings(&ask.terms, "once");
    let over = |i: &Value| s(i, "priceId").is_some_and(|id| closed.contains(&id));
    let together = !is_null(ask.row, "link_id") || (is_null(ask.row, "cart_id") && items.first().is_some_and(over));
    let ended: Vec<Value> = items.iter().filter(|i| together && over(i)).cloned().collect();
    let items = if ended.is_empty() { items } else { ended.as_slice() };
    let mut lines: Vec<Value> = Vec::new();
    let mut meta: Vec<Meta> = Vec::new();
    let mut kept_items: Vec<Value> = Vec::new();
    let mut changes: Vec<Value> = Vec::new();
    let mut choices: Vec<Value> = Vec::new();
    let mut currency: Option<String> = None;
    let mut variant_ids = unique(items.iter().filter_map(|i| filled(i, "variantId")));
    variant_ids.sort();
    let mut unnamed = unique(items.iter().filter(|i| !ask.lock_stock || !truthy(i.get("variantId"))).filter_map(|i| s(i, "priceId")));
    unnamed.sort();
    let mut variants: HashMap<String, Value> = HashMap::new();
    let mut of_product: HashMap<String, Vec<Value>> = HashMap::new();
    if !variant_ids.is_empty() || !unnamed.is_empty() {
        let sql = format!(
            "SELECT v.* FROM payments.variants v WHERE v.sub_account_id = $1 AND v.account_id = $2 AND v.deleted_at IS NULL
          AND (v.id = ANY ($3::uuid[]) OR v.product_id IN (SELECT p.product_id FROM payments.prices p WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.id = ANY ($4::uuid[])))
        ORDER BY v.id{}",
            if ask.lock_stock { " FOR UPDATE OF v" } else { "" }
        );
        for v in sql_rows(db, &sql, params![place.sub_account_id.as_str(), place.account_id.as_str(), ids(&variant_ids), ids(&unnamed)]).await? {
            of_product.entry(st(&v, "product_id")).or_default().push(v.clone());
            variants.insert(st(&v, "id"), v);
        }
    }
    let mut taken: HashMap<String, i64> = HashMap::new();
    for item in items {
        let line_id = get(item, "lineId");
        let mut quantity = n(item, "quantity");
        let least = if is_null(item, "adjustable") { i64::MAX } else { n(get(item, "adjustable"), "min").max(1) };
        let price = match s(item, "priceId") {
            Some(id) => selling_price(db, place, &id).await?,
            None => None,
        };
        let mut sold = get(item, "taken").clone();
        if !is_null(&sold, "agreedTax") {
            sold["amountMicros"] = json!(n(&sold, "amountMicros") + n(&sold, "taxMicros"));
            sold["tax"] = sold["agreedTax"].take();
        }
        let mut taken_for = Some(&sold).filter(|t| !t.is_null());
        if !sells(price.clone()) && taken_for.is_some() && !in_hand(item) && sql_one(db, "SELECT 1 FROM payments.prices p JOIN payments.products pr ON pr.sub_account_id = p.sub_account_id AND pr.id = p.product_id WHERE p.sub_account_id = $1 AND p.id = $2 AND pr.details->>'giftCard' = 'true'", params![place.sub_account_id.as_str(), s(item, "priceId")]).await?.is_some() {
            taken_for = None;
        }
        let kept_tax = taken_for.map(|t| get(t, "tax")).filter(|tax| !tax.is_null()).map(|tax| {
            let rate = Rate::given(numf(get(tax, "rate")) * 100.0).unwrap_or(Rate::exact(0));
            LineTax { rate_id: None, label: "Tax".to_owned(), rate, inclusive: false, amount_micros: n(get(tax, "amount"), "amountMicros") }
        });
        let on_top = kept_tax.as_ref().filter(|_| !b(&settings, "prices_include_tax")).map_or(0, |tax| tax.amount_micros);
        if let Some(c) = item.get("charge").filter(|c| truthy(Some(c))).or(taken_for.filter(|_| !sells(price.clone()))) {
            let c_currency = st(c, "currency");
            if currency.as_ref().is_some_and(|x| *x != c_currency) {
                return Err(invalid("items", "Every item of one checkout is in one currency.").into());
            }
            currency = Some(c_currency.clone());
            kept_items.push(item.clone());
            let unit = n(c, "amountMicros") - on_top;
            let total = times((unit, &c_currency), numf(get(item, "quantity")), "items")?;
            lines.push(json!({
                "id": line_id,
                "productId": null,
                "priceId": null,
                "variantId": null,
                "description": get(c, "name"),
                "quantity": get(item, "quantity"),
                "fulfilled": 0,
                "unitMicros": unit,
                "totalMicros": total,
            }));
            if let (Some(tax), Some(line)) = (kept_tax, lines.last_mut()) {
                line["tax"] = tax.out();
            }
            let product_id = taken_for.and(price.as_ref()).map_or_else(String::new, |p| st(p, "product_id"));
            meta.push(Meta { product_id, recurring: None, untaxed: true, gift_card: false, grams: None });
            continue;
        }
        let Some(price_id) = s(item, "priceId") else { continue };
        let price = match price {
            Some(p) if is_null(&p, "product_trashed") && b(&p, "active") && !closed.contains(&price_id) => p,
            other => {
                let name = other.as_ref().and_then(|p| s(p, "product_name")).unwrap_or_else(|| "An item".to_owned());
                changes.push(change(line_id, "removed", format!("{name} is no longer sold{}.", if items.len() > 1 { ", so it was removed" } else { "" })));
                continue;
            }
        };
        let product_id = st(&price, "product_id");
        let product = sql_one(
            db,
            "SELECT allow_backorders, details FROM payments.products WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), product_id.as_str()],
        )
        .await?;
        let price_currency = taken_for.map_or_else(|| st(&price, "currency"), |t| st(t, "currency"));
        let gift_card = product.as_ref().is_some_and(product_gift_card);
        let backorders = product.as_ref().is_some_and(|p| b(p, "allow_backorders"));
        let mut unit = n(&price, "amount_micros");
        let mut description = taken_for.map_or_else(|| st(&price, "product_name"), |t| st(t, "name"));
        let own = of_product.get(&product_id).cloned().unwrap_or_default();
        let single = if own.len() == 1 && no_options(&own[0]) { Some(own[0].clone()) } else { None };
        let sorts: &[Value] = if single.is_some() { &[] } else { &own };
        let picked = filled(item, "variantId").filter(|id| !ask.stored || variants.get(id).is_some_and(|v| st(v, "product_id") == product_id));
        if !sorts.is_empty() || !is_null(item, "adjustable") {
            choices.push(json!({
                "lineId": line_id,
                "name": description,
                "quantity": quantity,
                "adjustable": item.get("adjustable").unwrap_or(&Value::Null),
                "variantId": picked,
                "variants": sorts.iter().map(|v| json!({
                    "id": get(v, "id"),
                    "name": js_join(&js_values(get(v, "options")), ", "),
                    "amount": money(taken_for.map_or_else(|| variant_unit(&price, Some(v)), |t| n(t, "amountMicros") - on_top), &price_currency),
                    "left": if backorders || is_null(v, "stock") { Value::Null } else { json!(n(v, "stock").max(0)) },
                })).collect::<Vec<_>>(),
            }));
        }
        let variant: Option<Value> = match picked {
            None => {
                if !is_null(item, "variantId") {
                    changes.push(change(line_id, "removed", format!("The option chosen for {description} is no longer sold.")));
                    continue;
                }
                if !sorts.is_empty() && !in_hand(item) {
                    changes.push(change(line_id, "removed", format!("Choose an option for {description}.")));
                    continue;
                }
                single
            }
            Some(variant_id) => {
                let found = variants.get(&variant_id).cloned();
                if found.as_ref().is_none_or(|v| st(v, "product_id") != product_id) {
                    return Err(not_found().into());
                }
                found
            }
        };
        if let Some(v) = &variant {
            unit = variant_unit(&price, Some(v));
            let options = get(v, "options");
            if options.as_object().is_some_and(|o| !o.is_empty()) {
                description = format!("{description} ({})", js_join(&js_values(options), ", "));
            }
            let variant_id = st(v, "id");
            let left = n(v, "stock") - taken.get(&variant_id).copied().unwrap_or(0);
            if !is_null(v, "stock") && !backorders && left < quantity && !in_hand(item) {
                changes.push(change(line_id, "sold-out", if left > 0 { format!("Only {left} of {description} left in stock.") } else { format!("{description} is sold out.") }));
                if left < least {
                    continue;
                }
                quantity = left;
            }
            *taken.entry(variant_id).or_insert(0) += quantity;
        }
        if let Some(t) = taken_for {
            unit = n(t, "amountMicros") - on_top;
        }
        if gift_card && quantity > MOST_AT_ONCE {
            changes.push(change(line_id, "sold-out", format!("Buy at most {MOST_AT_ONCE} of {description} at once.")));
            if MOST_AT_ONCE < least {
                continue;
            }
            quantity = MOST_AT_ONCE;
        }
        if quantity != n(item, "quantity")
            && let Some(choice) = choices.last_mut()
        {
            choice["quantity"] = json!(quantity);
        }
        if once.contains(&price_id)
            && (quantity > 1 || lines.iter().any(|l| *get(l, "productId") == json!(product_id)) || has_bought(db, place, ask.customer.contact_id.as_deref(), &product_id).await?)
        {
            changes.push(change(line_id, "sold-out", format!("{description} is sold once per person.")));
            continue;
        }
        if currency.as_ref().is_some_and(|x| *x != price_currency) {
            if ask.stored {
                changes.push(change(line_id, "removed", format!("{description} is no longer sold, so it was removed.")));
                continue;
            }
            return Err(invalid("items", "Every item of one checkout is in one currency.").into());
        }
        currency = Some(price_currency.clone());
        if let Some(seen_micros) = item.get("seenMicros").filter(|v| !v.is_null())
            && numf(seen_micros) != unit as f64
        {
            changes.push(change(
                line_id,
                "price",
                format!("{description} now costs {} (it was {}).", format(unit, &price_currency), format(crate::util::num(seen_micros), &price_currency)),
            ));
        }
        kept_items.push(merged(item, &json!({ "quantity": quantity })));
        let line_total = times((unit, &price_currency), quantity as f64, "items")?;
        lines.push(json!({
            "id": line_id,
            "productId": product_id,
            "priceId": get(&price, "id"),
            "variantId": variant.as_ref().map_or(Value::Null, |v| get(v, "id").clone()),
            "description": description,
            "quantity": quantity,
            "fulfilled": 0,
            "unitMicros": unit,
            "totalMicros": line_total,
        }));
        let recurring = s(&price, "interval").filter(|_| taken_for.is_none()).map(|interval| (interval, if is_null(&price, "every") { 1 } else { n(&price, "every") }));
        if let (Some(_), Some(line)) = (&recurring, lines.last_mut()) {
            line["recurring"] = recurring_of(&price);
        }
        if let (Some(tax), Some(line)) = (kept_tax, lines.last_mut()) {
            line["tax"] = tax.out();
        }
        if let (true, Some(line)) = (gift_card, lines.last_mut()) {
            line["giftCard"] = json!(true);
        }
        let ships = product.as_ref().is_none_or(product_ships);
        let weight = product.as_ref().map_or(0, |p| n(get(p, "details"), "weightGrams"));
        meta.push(Meta { product_id, recurring, untaxed: gift_card || in_hand(item), gift_card, grams: ships.then(|| weight.saturating_mul(quantity)) });
    }
    let c = currency.unwrap_or_else(|| "USD".to_owned());
    let totals: Vec<(i64, &str)> = lines.iter().map(|l| (n(l, "totalMicros"), c.as_str())).collect();
    let mut subtotal = sum(&c, &totals, "items")?;
    let mut coupon_code = ask.coupon_code.clone();
    let found = match coupon_for(db, place, coupon_code.as_deref(), ask.lock_coupon, Some(&ask.customer), None, ask.now).await {
        Err(Error::Tool(refused)) if ask.stored => {
            coupon_code = None;
            changes.push(change(&Value::Null, "coupon", refused.message));
            None
        }
        found => found?,
    };
    let coupon = found.filter(|f| coupon_fits(f, &c));
    let mut off = vec![0; lines.len()];
    if let Some(coupon) = &coupon {
        let percent = !is_null(coupon, "percent_off_bps");
        let mut shared = vec![0; lines.len()];
        for (i, l) in lines.iter().enumerate().filter(|(i, _)| couponed(Some(coupon), meta.get(*i))) {
            if percent && !is_null(l, "recurring") {
                off[i] = coupon_off(coupon, n(l, "totalMicros"), &c)?;
            } else {
                shared[i] = n(l, "totalMicros");
            }
        }
        let base = sum(&c, &shared.iter().map(|total| (*total, c.as_str())).collect::<Vec<_>>(), "couponCode")?;
        for (off, part) in off.iter_mut().zip(allot(coupon_off(coupon, base, &c)?, &shared, &c)?) {
            *off += part;
        }
    }
    let mut discount: i64 = off.iter().sum();
    let all = shipping_rates(db, place).await?;
    let to = buyer_at(ask.address.as_ref(), None);
    let ships = meta.iter().any(|m| m.grams.is_some()) || meta.iter().all(|m| m.product_id.is_empty());
    let grams = meta.iter().filter_map(|m| m.grams).fold(0i64, i64::saturating_add);
    let fitting = rates_serving(&all, &c, &to, subtotal - discount - card_lines_micros(&lines), grams);
    let mut shipping: Option<i64> = None;
    if !ask.pickup
        && ships
        && !lines.is_empty()
        && let Some(rate_id) = ask.shipping_rate_id.as_deref().filter(|r| !r.is_empty())
    {
        let Some(rate) = fitting.iter().find(|r| st(r, "id") == rate_id) else {
            let other = all.iter().find(|r| st(r, "id") == rate_id && st(r, "currency") != c);
            let message = match other {
                Some(o) => format!("That shipping rate is in {}, and this order is in {c}.", st(o, "currency")),
                None => "That shipping rate does not deliver to this address.".to_owned(),
            };
            return Err(invalid("shippingRateId", message).into());
        };
        shipping = Some(add((0, &c), (n(rate, "amount_micros"), &st(rate, "currency")), "shippingRateId")?);
    }
    let book = tax_book(db, place, TaxBookOptions { settings: Some(&settings), deps: Some(ask.deps), payment_account_id: ask.payment_account_id.as_deref(), automatic: None }).await?;
    let buyer = if ask.pickup { business_buyer(db, place).await? } else { or_the_shop(db, place, to).await? };
    let mut tax = 0;
    let mut delivered: Vec<Delivered> = Vec::new();
    let mut tried: HashSet<String> = HashSet::new();
    for (i, line) in lines.iter_mut().enumerate() {
        let mine = off.get(i).copied().unwrap_or(0);
        if mine > 0 {
            line["discountMicros"] = json!(mine);
        }
        let agreed = get(line, "tax").clone();
        let rate = Rate::kept(get(&agreed, "rateBps"), get(&agreed, "ratePpm"));
        if mine > 0 && !agreed.is_null() {
            line["tax"]["amountMicros"] = json!(tax_of(n(line, "totalMicros") - mine, rate, book.inclusive, &c)?);
        }
        if meta.get(i).is_some_and(|m| m.untaxed) {
            tax += n(get(line, "tax"), "amountMicros");
            continue;
        }
        let full = n(line, "totalMicros");
        let off = mine;
        let product_id = meta.get(i).map(|m| m.product_id.as_str());
        let mut line_tax = sale_tax(&book, product_id, full - off, &c, None, &buyer).await?;
        if !agreed.is_null() && ask.address.is_none() {
            if line_tax.rate != rate {
                (line_tax.rate_id, line_tax.label, line_tax.rate) = (None, "Tax".to_owned(), rate);
            }
            line_tax.amount_micros = n(get(line, "tax"), "amountMicros");
        }
        if meta.get(i).is_some_and(|m| m.grams.is_some()) {
            delivered.push(Delivered { net: full - off, full, tax: line_tax.clone() });
        }
        let term = |key: &str| arr(&ask.terms, key).iter().find(|t| get(t, "priceId") == get(line, "priceId"));
        let trial_days = term("trials").map_or(0, |t| n(t, "days"));
        let opens = term("opens").and_then(|t| ms_of(get(t, "at")));
        let from = opens.unwrap_or(ask.now);
        let zone = if opens.is_some() || trial_days > 0 { place_zone(db, place).await? } else { String::new() };
        if !is_null(line, "recurring") {
            let taxed = |net: i64, tax: i64| with_tax(net, tax, book.inclusive, &c, "items");
            let first = taxed(full - off, line_tax.amount_micros)?;
            let in_all = opt_i64(get(line, "recurring"), "payments");
            let payments = coupon.as_ref().filter(|_| off > 0).and_then(coupon_payments).filter(|n| in_all.is_none_or(|all| *n < all));
            let then = if payments.is_some() { taxed(full, sale_tax(&book, product_id, full, &c, None, &buyer).await?.amount_micros)? } else { first };
            line["pays"] = json!({ "firstMicros": first, "payments": payments, "thenMicros": then });
        }
        if opens.is_some() {
            line["opens"] = json!({ "at": iso_ms(from), "on": &*date_of(from, &zone) });
        }
        if trial_days > 0 && !is_null(line, "recurring") {
            let offer = product_id.unwrap_or_default().to_owned();
            if !had_trials(db, place, &ask.customer, std::slice::from_ref(&offer)).await?.is_empty() || !tried.insert(offer) {
                changes.push(change(get(line, "id"), "price", format!("The free trial of {} is once per person, so its first payment is today.", st(line, "description"))));
            } else {
                let starts = from + trial_days * DAY_MS;
                line["trial"] = json!({
                    "days": trial_days,
                    "startsAt": iso_ms(starts),
                    "paysFrom": &*date_of(starts, &zone),
                });
                line["totalMicros"] = json!(0);
                subtotal -= full;
                discount -= off;
                continue;
            }
        }
        if let (Some(_), Some((interval, every))) = (opens, meta.get(i).and_then(|m| m.recurring.as_ref())) {
            line["opens"]["renewsOn"] = json!(&*date_of(period_after(from, Some(interval), Some(*every)), &zone));
        }
        if line_tax.rate.ppm() == 0 {
            if !agreed.is_null() {
                line["tax"] = Value::Null;
            }
            continue;
        }
        line["tax"] = line_tax.out();
        tax += line_tax.amount_micros;
    }
    let delivery_tax = delivery_tax(&book, shipping.unwrap_or(0), &delivered, &c, &buyer).await?;
    tax += delivery_tax.iter().map(|t| t.amount_micros).sum::<i64>();
    let after_discount = subtract((subtotal, &c), (discount, &c), "amount")?;
    let total = sum(&c, &[(after_discount, c.as_str()), (shipping.unwrap_or(0), c.as_str()), (if book.inclusive { 0 } else { tax }, c.as_str())], "items")?;
    Ok(Quote { lines, meta, items: kept_items, changes, choices, currency: c, subtotal, discount, shipping, ships, tax, delivery_tax, total, options: fitting, coupon, coupon_code, off, buyer, book, country: place_country(db, place).await? })
}

fn no_options(variant: &Value) -> bool {
    get(variant, "options").as_object().is_none_or(Map::is_empty)
}

async fn shipping_rates(db: &Db, place: &Place) -> Result<Vec<Value>, Error> {
    sql_rows(
        db,
        "SELECT * FROM payments.shipping_rates WHERE sub_account_id = $1 AND account_id = $2 AND active AND deleted_at IS NULL ORDER BY created_at, id",
        params![place.sub_account_id.as_str(), place.account_id.as_str()],
    )
    .await
}

fn rates_serving(all: &[Value], currency: &str, to: &Buyer, goods: i64, grams: i64) -> Vec<Value> {
    let reaches: Vec<&Value> = all.iter().filter(|r| st(r, "currency") == currency && (st(r, "kind") == "pickup" || delivers_to(r, to))).collect();
    let nearest = reaches.iter().filter(|r| st(r, "kind") != "pickup").map(|r| nearness(r)).max().unwrap_or(0);
    reaches
        .into_iter()
        .filter(|r| st(r, "kind") == "pickup" || nearness(r) == nearest)
        .map(|r| {
            let mut rate = r.clone();
            rate["amount_micros"] = json!(shipping_charge(r, goods, grams));
            rate
        })
        .collect()
}

fn shipping_charge(rate: &Value, goods: i64, grams: i64) -> i64 {
    if !is_null(rate, "free_above_micros") && goods >= n(rate, "free_above_micros") {
        return 0;
    }
    let reached = match st(rate, "kind").as_str() {
        "weight" => grams,
        "total" => goods,
        _ => 0,
    };
    let step = arr(rate, "steps").iter().filter(|step| n(step, "from") <= reached).max_by_key(|step| n(step, "from"));
    step.map_or_else(|| n(rate, "amount_micros"), |step| n(step, "amountMicros"))
}

fn payer_says(row: &Value) -> bool {
    b(get(row, "customer"), "typed") || (is_null(row, "contact_id") && is_null(row, "email"))
}

fn typed_email(customer: &Value) -> Option<String> {
    s(customer, "email").map(|e| to_lower(trim(&e))).filter(|e| !e.is_empty())
}

async fn email_given(ctx: &Ctx, place: &Place, email: Option<&str>, contact_id: Option<&str>) -> Result<bool, Error> {
    let Some(email) = email.and_then(normalise_email) else { return Ok(false) };
    if ctx.tenant.principal.kind == PrincipalKind::Visitor {
        return Ok(true);
    }
    let own = contact_info(db_of(ctx)?, place, contact_id).await?.and_then(|c| c.email);
    Ok(own.as_deref().and_then(normalise_email) != Some(email))
}

async fn typed_phone(db: &Db, place: &Place, customer: &Value) -> Result<Option<String>, Error> {
    let Some(phone) = filled(customer, "phone") else { return Ok(None) };
    Ok(normalise_phone(&phone, Some(phone_country(db, place).await?.as_str())))
}

#[allow(clippy::too_many_arguments)]
async fn upsell_quote(ctx: &Ctx, place: &Place, deps: &Deps, row: &Value, price_id: &str, payment_account_id: &str, lock_stock: bool) -> Result<Quote, Error> {
    let items = [json!({ "lineId": madops_base::ids::new_id(), "priceId": price_id, "variantId": null, "quantity": 1, "seenMicros": null })];
    let address = get(get(row, "customer"), "address");
    let terms = offer_terms(ctx, items.iter(), false, None).await?;
    on_sale(ctx, &terms)?;
    let ask = QuoteAsk {
        row,
        coupon_code: None,
        stored: false,
        customer: who_buys(ctx, place, row).await?,
        address: (!address.is_null()).then(|| address.clone()),
        shipping_rate_id: None,
        pickup: false,
        lock_stock,
        lock_coupon: false,
        now: ctx.now(),
        deps,
        payment_account_id: Some(payment_account_id.to_owned()),
        terms,
    };
    quote(db_of(ctx)?, place, &items, &ask).await
}

fn goes_out(row: &Value, ships: bool) -> bool {
    let asks = !is_null(row, "link_id") || !is_null(row, "cart_id") || told_by_form(row);
    ships && asks && b(row, "ships") && arr(row, "items").iter().any(|i| !is_null(i, "priceId") && i.get("charge").is_none())
}

async fn only_country(db: &Db, place: &Place, currency: &str) -> Result<Option<String>, Error> {
    let rates = sql_rows(
        db,
        "SELECT countries FROM payments.shipping_rates WHERE sub_account_id = $1 AND account_id = $2 AND currency = $3 AND kind <> 'pickup' AND active AND deleted_at IS NULL",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), currency],
    )
    .await?;
    let mut countries: Vec<String> = rates.iter().flat_map(|r| strings(r, "countries")).collect();
    countries.dedup();
    let everywhere = rates.iter().any(|r| arr(r, "countries").is_empty());
    Ok(if countries.len() == 1 && !everywhere { countries.pop() } else { None })
}

async fn needs_shipping(db: &Db, place: &Place, row: &Value, currency: &str, ships: bool) -> Result<bool, Error> {
    if !goes_out(row, ships) {
        return Ok(false);
    }
    let rate = sql_one(
        db,
        "SELECT 1 FROM payments.shipping_rates WHERE sub_account_id = $1 AND account_id = $2 AND currency = $3 AND kind <> 'pickup' AND active AND deleted_at IS NULL LIMIT 1",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), currency],
    )
    .await?;
    Ok(rate.is_some())
}

pub async fn take_stock(ctx: &Ctx, place: &Place, lines: &mut [Value]) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let rp = row_place(place);
    let mut sold: Vec<(String, i64)> = Vec::new();
    for l in lines.iter() {
        if let Some(variant_id) = filled(l, "variantId") {
            match sold.iter_mut().find(|(v, _)| *v == variant_id) {
                Some((_, count)) => *count += n(l, "quantity"),
                None => sold.push((variant_id, n(l, "quantity"))),
            }
        }
    }
    sold.sort_by(|a, b| a.0.cmp(&b.0));
    let mut taken: HashMap<String, i64> = HashMap::new();
    for (variant_id, count) in &sold {
        let before = snap(db, "variant", &rp, variant_id, true).await?;
        let stock = before.as_ref().and_then(|b| b.value.get("stock")).filter(|v| v.is_number()).map(crate::util::num);
        taken.insert(variant_id.clone(), stock.map_or(0, |st| st.max(0).min(*count)));
        db.query(
            "UPDATE payments.variants SET stock = CASE WHEN stock IS NULL THEN NULL ELSE GREATEST(stock - $4, 0) END, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), variant_id.as_str(), *count],
        )
        .await?;
        log_row(ctx, "variant", &rp, variant_id, before.as_ref()).await?;
    }
    for line in lines.iter_mut() {
        let Some(variant_id) = filled(line, "variantId") else { continue };
        let left = taken.get(&variant_id).copied().unwrap_or(0);
        let mine = left.min(n(line, "quantity"));
        line["stockTaken"] = json!(mine);
        taken.insert(variant_id, left - mine);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn checkout_out(ctx: &Ctx, deps: &Deps, place: &Place, row: &Value, links: &PageLinks, q: Option<&Value>, choice: &Value) -> Result<Value, Error> {
    Ok(checkout_priced(ctx, deps, place, row, links, q, choice).await?.0)
}

#[allow(clippy::too_many_arguments)]
async fn checkout_priced(ctx: &Ctx, deps: &Deps, place: &Place, row: &Value, links: &PageLinks, q: Option<&Value>, choice: &Value) -> Result<(Value, Value), Error> {
    let db = db_of(ctx)?;
    let status = st(row, "status");
    let mut priced: Option<Value> = q.cloned();
    let placed_order = !is_null(row, "order_id") && (s(row, "shown_status").as_deref() == Some("awaiting-payment") || status == "paid" || status == "recovered");
    if priced.is_none() && placed_order {
        let placed = sql_one(
            db,
            "SELECT * FROM payments.orders WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), st(row, "order_id")],
        )
        .await?;
        if let Some(placed) = placed {
            let c = st(&placed, "currency");
            let totals: Vec<(i64, &str)> = arr(&placed, "lines").iter().map(|l| (n(l, "totalMicros"), c.as_str())).collect();
            let subtotal = sum(&c, &totals, "items")?;
            priced = Some(json!({
                "lines": get(&placed, "lines"),
                "currency": c,
                "subtotal": subtotal,
                "discount": n(&placed, "discount_micros"),
                "shipping": if is_null(&placed, "shipping_micros") { Value::Null } else { json!(n(&placed, "shipping_micros")) },
                "tax": n(&placed, "tax_micros"),
                "total": n(&placed, "total_micros"),
                "options": [],
                "changes": [],
            }));
        }
    }
    let priced = match priced {
        Some(p) => p,
        None => {
            let address = choice.get("address").filter(|a| !a.is_null()).or_else(|| get(row, "customer").get("address").filter(|a| !a.is_null())).cloned();
            let ask = QuoteAsk {
                row,
                coupon_code: if matches!(status.as_str(), "open" | "abandoned" | "failed") { s(row, "coupon_code") } else { None },
                stored: true,
                customer: who_buys(ctx, place, row).await?,
                address,
                shipping_rate_id: s(choice, "shippingRateId"),
                pickup: b(choice, "pickup"),
                lock_stock: false,
                lock_coupon: false,
                now: ctx.now(),
                deps,
                payment_account_id: s(row, "payment_account_id"),
                terms: match choice.get("terms") {
                    Some(terms) => terms.clone(),
                    None => offer_terms(ctx, arr(row, "items").iter(), false, None).await?,
                },
            };
            quote(db, place, arr(row, "items"), &ask).await?.shown()
        }
    };
    let c = st(&priced, "currency");
    let shipping = get(&priced, "shipping");
    let id = st(row, "id");
    let told = s(get(get(row, "customer"), "delivery"), "day");
    let by_day = told.is_some() || arr(&priced, "options").iter().any(|rate| !arr(rate, "days").is_empty());
    let (zone, closed) = if by_day { (place_zone(db, place).await?, closed_dates(ctx, db, place).await?) } else { (String::new(), Vec::new()) };
    let option = |rate: &Value| {
        let mut out = shipping_out(rate);
        let first = first_day(rate, ctx.now(), &zone, &closed, told.as_deref());
        out["closedDays"] = json!(closed.iter().filter(|day| first.as_ref().is_some_and(|first| *day >= first)).collect::<Vec<_>>());
        out["firstDay"] = json!(first);
        out
    };
    let hidden = hidden_addresses(&contact_sight(ctx, place).await?.hidden_fields);
    let out = json!({
        "id": id,
        "status": row.get("shown_status").filter(|v| !v.is_null()).unwrap_or(get(row, "status")),
        "email": if hidden.email { &Value::Null } else { get(row, "email") },
        "phone": if hidden.phone { &Value::Null } else { get(row, "phone") },
        "contactId": get(row, "contact_id"),
        "lines": arr(&priced, "lines").iter().map(|l| order_line_out(l, &c)).collect::<Vec<_>>(),
        "subtotal": money(n(&priced, "subtotal"), &c),
        "discount": money(n(&priced, "discount"), &c),
        "shipping": if shipping.is_null() { Value::Null } else { money(crate::util::num(shipping), &c) },
        "tax": money(n(&priced, "tax"), &c),
        "total": money(n(&priced, "total"), &c),
        "couponCode": if arr(&priced, "changes").iter().any(|c| st(c, "kind") == "coupon") { &Value::Null } else { get(row, "coupon_code") },
        "shippingOptions": arr(&priced, "options").iter().map(option).collect::<Vec<_>>(),
        "changes": get(&priced, "changes"),
        "orderId": get(row, "order_id"),
        "subscriptionId": get(row, "subscription_id"),
        "payUrl": links.checkout(&id),
        "createdAt": iso_or_empty(get(row, "created_at")),
    });
    Ok((out, priced))
}

pub async fn reported_checkout(db: &Db, place: &Place, checkout_id: Option<&str>, order_id: Option<&str>) -> Result<Option<Value>, Error> {
    if checkout_id.is_none_or(str::is_empty) && order_id.is_none_or(str::is_empty) {
        return Ok(None);
    }
    sql_one(
        db,
        "SELECT c.items, c.reference FROM payments.checkouts c WHERE c.sub_account_id = $1 AND c.account_id = $2
          AND (c.id = $3::uuid OR c.id = (SELECT o.checkout_id FROM payments.orders o WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.id = $4::uuid))",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), checkout_id, order_id],
    )
    .await
}

pub async fn checkout_row(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<Value>, Error> {
    let sql = format!(
        "SELECT c.*, {} AS shown_status FROM payments.checkouts c WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.id = $3 AND c.deleted_at IS NULL{}",
        checkout_status_sql(),
        if lock { " FOR UPDATE OF c" } else { "" }
    );
    let Some(mut row) = sql_one(db, &sql, params![place.sub_account_id.as_str(), place.account_id.as_str(), id]).await? else { return Ok(None) };
    if !paid_status(&row) && !waits_payment(&row) {
        let was = get(&row, "items").clone();
        follow_items(db, place, vec![&mut row]).await?;
        row["repriced"] = json!(was.as_array().into_iter().flatten().zip(arr(&row, "items")).any(|(was, now)| is_null(now, "taken") && get(was, "priceId") != get(now, "priceId")));
    }
    Ok(Some(row))
}

pub const CLOSE_TOOL: &str = "payments.checkouts.close";
pub const CLOSE_FOUND_TOOL: &str = "payments.checkouts.close-found";
pub const CLOSED_WAITING: &str = "payments.checkout.closed-waiting";

const OFFERS_SOLD: &str = "memberships.offers.on-checkout";
const REFUND_TERM: &str = "calendars.bookings.payment.term";
pub(super) const OFFER_TERMS: &str = "memberships.checkout.terms";
const WHO_IS: &str = "contacts.match";
pub(super) const PRICED_WITH: [&str; 2] = [OFFER_TERMS, WHO_IS];
const NOT_BY_GIFT_CARD: &str = "A gift card can't pay for another gift card.";
const PAGE_PLACE: &str = "sites.visits.place";
const CLOSED: &str = "This checkout was closed: what it was for was cancelled, so it can no longer be paid.";

pub const UPSELL_TOOL: &str = "payments.upsells.accept";

pub const ABANDON_TOOL: &str = "payments.checkouts.abandon";

const CHECKOUT_FIELDS: [(&str, &str); 5] = [("status", "status"), ("email", "email"), ("phone", "phone"), ("contactId", "contact_id"), ("couponCode", "coupon_code")];

const OBJECT_KEYS: [&str; 12] = [
    "constructor",
    "__defineGetter__",
    "__defineSetter__",
    "hasOwnProperty",
    "__lookupGetter__",
    "__lookupSetter__",
    "isPrototypeOf",
    "propertyIsEnumerable",
    "toString",
    "valueOf",
    "__proto__",
    "toLocaleString",
];

fn filter_fields(filter: &Value, path: &str) -> Result<(), ToolError> {
    if filter.get("all").is_some() {
        for (i, f) in arr(filter, "all").iter().enumerate() {
            filter_fields(f, &format!("{path}.all.{i}"))?;
        }
    } else if filter.get("any").is_some() {
        for (i, f) in arr(filter, "any").iter().enumerate() {
            filter_fields(f, &format!("{path}.any.{i}"))?;
        }
    } else {
        let field = js_string(get(filter, "field"));
        if !CHECKOUT_FIELDS.iter().any(|(k, _)| *k == field) && !OBJECT_KEYS.contains(&field.as_str()) {
            let names: Vec<&str> = CHECKOUT_FIELDS.iter().map(|(k, _)| *k).collect();
            return Err(invalid(format!("{path}.field"), format!("There is no field \"{field}\" on checkouts; filter by {}.", names.join(", "))));
        }
    }
    Ok(())
}

fn matches(row: &Value, filter: &Value) -> bool {
    if filter.get("all").is_some() {
        return arr(filter, "all").iter().all(|f| matches(row, f));
    }
    if filter.get("any").is_some() {
        return arr(filter, "any").iter().any(|f| matches(row, f));
    }
    let field = js_string(get(filter, "field"));
    let raw = if field == "status" {
        row.get("shown_status").filter(|v| !v.is_null()).unwrap_or(get(row, "status"))
    } else {
        match CHECKOUT_FIELDS.iter().find(|(k, _)| *k == field) {
            Some((_, column)) => get(row, column),
            None if OBJECT_KEYS.contains(&field.as_str()) => &Value::Null,
            None => get(row, "id"),
        }
    };
    let value = raw.as_str().unwrap_or("");
    let given = match get(filter, "value") {
        v @ (Value::String(_) | Value::Number(_)) => js_string(v),
        _ => String::new(),
    };
    match get(filter, "op").as_str() {
        Some("is") => value == given,
        Some("is_not") => value != given,
        Some("empty") => value.is_empty(),
        Some("not_empty") => !value.is_empty(),
        Some("contains") => to_lower(value).contains(&to_lower(&given)),
        _ => false,
    }
}

pub struct Seen {
    found: Option<HashMap<String, bool>>,
}

impl Seen {
    pub fn has(&self, id: &str) -> bool {
        self.found.as_ref().is_none_or(|found| found.get(id) != Some(&false))
    }
}

pub async fn seen(ctx: &Ctx, place: &Place, ids: &[Option<String>]) -> Result<Seen, Error> {
    if !ctx.visibility.only_assigned {
        return Ok(Seen { found: None });
    }
    let wanted: Vec<String> = ids.iter().flatten().cloned().collect();
    let found = assignment_visibility(ctx, db_of(ctx)?, place, &wanted).await?;
    Ok(Seen { found: Some(found.into_iter().collect()) })
}

pub fn buyer_rows_seen(kind: &'static str) -> SeesObjectsHook {
    Arc::new(move |ctx: Ctx, place: Place, wanted: Vec<String>| {
        Box::pin(async move {
            if wanted.is_empty() || !may_do(&ctx, &place, MODULE, RoleAction::View).await? {
                return Ok(HashSet::new());
            }
            if kind == "checkout" && !reads_contacts(&ctx, &place).await? {
                return Ok(HashSet::new());
            }
            let found = sql_rows(
                db_of(&ctx)?,
                &format!(
                    "SELECT id::text AS id, contact_id::text AS contact_id FROM payments.{} WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])",
                    table_of(kind)
                ),
                params![place.sub_account_id.as_str(), place.account_id.as_str(), ids(&wanted)],
            )
            .await?;
            let visible = seen(&ctx, &place, &found.iter().map(|r| s(r, "contact_id")).collect::<Vec<_>>()).await?;
            Ok(found.iter().filter(|r| is_null(r, "contact_id") || visible.has(&st(r, "contact_id"))).map(|r| st(r, "id")).collect())
        })
    })
}

fn checkout_filters() -> Vec<(&'static str, madops_base::z::Schema)> {
    vec![
        ("status", crate::schemas::checkout_status().optional()),
        ("filter", madops_base::record::schemas::json_param(madops_base::record::schemas::FILTER.clone()).optional()),
    ]
}

fn order_field(key: &str) -> madops_base::z::Schema {
    crate::schemas::order().field(key).cloned().unwrap_or_else(madops_base::z::unknown)
}

fn order_filters() -> Vec<(&'static str, madops_base::z::Schema)> {
    use madops_base::z;
    vec![
        ("ids", madops_base::record::schemas::list_param(crate::schemas::id()).optional()),
        ("contactId", crate::schemas::id().optional()),
        ("status", order_field("status").optional()),
        ("fulfilment", order_field("fulfilment").optional()),
        ("source", z::string().trim().min(1.0).max(200.0).optional()),
        ("deliveryDay", crate::schemas::local_date().optional().describe("Only what is delivered on this day.")),
    ]
}

fn transaction_filters() -> Vec<(&'static str, madops_base::z::Schema)> {
    use madops_base::z;
    vec![
        ("contactId", crate::schemas::id().optional()),
        ("invoiceId", crate::schemas::id().optional()),
        ("subscriptionId", crate::schemas::id().optional()),
        ("kind", z::enumeration(&["payment", "refund", "payout"]).optional()),
        ("status", crate::schemas::transaction().field("status").cloned().unwrap_or_else(z::unknown).optional()),
        ("method", z::string().trim().min(1.0).max(40.0).optional().describe("The way it was paid: a kind (cash, card), or one of the business's own names; other is what has no name.")),
        ("source", crate::schemas::transaction_source().optional()),
        ("provider", z::string().trim().min(1.0).max(60.0).optional()),
    ]
}

fn order_listed() -> madops_base::z::Schema {
    crate::listing::list_input().omit(&["cursor", "limit"]).extend(order_filters())
}

fn transaction_listed() -> madops_base::z::Schema {
    crate::listing::list_input().omit(&["cursor", "limit"]).extend(transaction_filters())
}

const REFUSED_LATER: &str = "c.status = 'failed' AND EXISTS (SELECT 1 FROM payments.payments p WHERE p.sub_account_id = c.sub_account_id AND p.account_id = c.account_id AND p.id = c.payment_id AND p.payment_account_id IS NOT NULL)";

fn paid_since() -> String {
    format!(
        "EXISTS (SELECT 1 FROM payments.checkouts a JOIN payments.orders o ON o.sub_account_id = a.sub_account_id AND o.account_id = a.account_id AND o.id = a.order_id
      WHERE a.sub_account_id = c.sub_account_id AND a.account_id = c.account_id AND a.status IN ('paid', 'recovered') AND a.deleted_at IS NULL AND o.created_at > c.created_at AND o.contact_id = c.contact_id
        AND NOT EXISTS (SELECT 1 FROM payments.payments p WHERE p.sub_account_id = a.sub_account_id AND p.account_id = a.account_id AND p.id = a.payment_id AND {CARD_WAITS_SQL})
        AND (a.source ->> 'formId' = c.source ->> 'formId'
          OR (c.reference ->> 'kind' IS DISTINCT FROM 'calendars.booking'
            AND EXISTS (SELECT 1 FROM jsonb_array_elements(c.items) i JOIN payments.prices p ON p.sub_account_id = c.sub_account_id AND p.account_id = c.account_id AND p.id::text = i ->> 'priceId'
              WHERE o.lines @> jsonb_build_array(jsonb_build_object('productId', p.product_id))))))"
    )
}

async fn checkouts_listed(ctx: &Ctx, place: &Place, status: Option<&str>, filter: Option<&Value>) -> Result<Vec<Value>, Error> {
    if let Some(filter) = filter {
        filter_fields(filter, "filter")?;
        let hidden = hidden_addresses(&contact_sight(ctx, place).await?.hidden_fields);
        let named = madops_base::record::filter::filter_fields(Some(filter));
        if named.iter().any(|f| (f == "email" && hidden.email) || (f == "phone" && hidden.phone)) {
            return Err(invalid("filter", "Your Role hides Contacts' email addresses and phone numbers, so checkouts cannot be filtered by them.").into());
        }
    }
    let status_sql = checkout_status_sql();
    let wanted = if status == Some("abandoned") { format!("($3 = c.status OR ({REFUSED_LATER})) AND NOT ({})", paid_since()) } else { format!("($3::text IS NULL OR {status_sql} = $3)") };
    let mut all = sql_rows(
        db_of(ctx)?,
        &format!(
            "SELECT c.*, {status_sql} AS shown_status FROM payments.checkouts c WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.deleted_at IS NULL AND {wanted} ORDER BY c.created_at DESC, c.id DESC"
        ),
        params![place.sub_account_id.as_str(), place.account_id.as_str(), status],
    )
    .await?;
    follow_items(db_of(ctx)?, place, all.iter_mut().filter(|row| !paid_status(row) && !waits_payment(row)).collect()).await?;
    let visible = seen(ctx, place, &all.iter().map(|r| s(r, "contact_id")).collect::<Vec<_>>()).await?;
    Ok(all.into_iter().filter(|r| (is_null(r, "contact_id") || visible.has(&st(r, "contact_id"))) && filter.is_none_or(|f| matches(r, f))).collect())
}

fn order_sort() -> Vec<(&'static str, Read)> {
    vec![
        ("number", read(|o| get(o, "number").clone())),
        ("status", read(|o| get(o, "status").clone())),
        ("fulfilment", read(|o| get(o, "fulfilment").clone())),
        ("total", read(|o| get(get(o, "total"), "amountMicros").clone())),
        ("createdAt", read(|o| get(o, "createdAt").clone())),
    ]
}

fn transaction_sort() -> Vec<(&'static str, Read)> {
    vec![
        ("at", read(|t| get(t, "at").clone())),
        ("amount", read(|t| get(get(t, "amount"), "amountMicros").clone())),
        ("status", read(|t| get(t, "status").clone())),
        ("method", read(|t| paid_by(t).clone())),
    ]
}

pub fn list_ids(input: &Value, key: &str) -> Param {
    if input.get(key).is_some_and(Value::is_array) { ids(&strings(input, key)) } else { Param::Null }
}

struct Cut {
    at: Option<String>,
    id: Option<String>,
    limit: i64,
}

fn cut_of(ctx: &Ctx, input: &Value, list: &str, filters: &[&str]) -> Result<Option<Cut>, Error> {
    let sorts = get(input, "sort").as_array().is_some_and(|sort| !sort.is_empty());
    if ctx.visibility.only_assigned || sorts || s(input, "query").is_some_and(|q| !q.is_empty()) || filters.iter().any(|f| !is_null(input, f)) {
        return Ok(None);
    }
    let limit = get(input, "limit").as_i64().unwrap_or(50) + 1;
    Ok(match newest_after(input, list)? {
        Newest::First => Some(Cut { at: None, id: None, limit }),
        Newest::After { at, id } => Some(Cut { at: Some(madops_base::json::iso_ms(at)), id: Some(id), limit }),
        Newest::Nothing => None,
    })
}

async fn orders_listed(ctx: &Ctx, place: &Place, input: &Value, cut: Option<Cut>) -> Result<Sorted, Error> {
    let db = db_of(ctx)?;
    let (from, before) = moments_of(ctx, input).await?;
    let found = sql_rows(
        db,
        "SELECT * FROM payments.orders WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL
       AND ($3::uuid[] IS NULL OR id = ANY ($3::uuid[])) AND ($4::uuid IS NULL OR contact_id = $4)
       AND ($5::timestamptz IS NULL OR created_at >= $5::timestamptz) AND ($6::timestamptz IS NULL OR created_at < $6::timestamptz)
       AND ($7::text IS NULL OR source = $7)
       AND ($11::text IS NULL OR EXISTS (SELECT 1 FROM payments.checkouts c WHERE c.sub_account_id = orders.sub_account_id AND c.account_id = orders.account_id AND c.id = orders.checkout_id AND coalesce(orders.delivery, c.customer)->'delivery'->>'day' = $11))
       AND ($8::timestamptz IS NULL OR (date_trunc('milliseconds', created_at), id) < ($8, $9::uuid))
     ORDER BY date_trunc('milliseconds', created_at) DESC, id DESC LIMIT $10",
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            list_ids(input, "ids"),
            s(input, "contactId"),
            from,
            before,
            s(input, "source"),
            cut.as_ref().and_then(|c| c.at.clone()),
            cut.as_ref().and_then(|c| c.id.clone()),
            cut.as_ref().map(|c| c.limit),
            s(input, "deliveryDay")
        ],
    )
    .await?;
    let contacts: Vec<Option<String>> = found.iter().map(|r| s(r, "contact_id")).collect();
    let visible = seen(ctx, place, &contacts).await?;
    let query = s(input, "query");
    let words = contact_words(ctx, place, &contacts, query.as_deref()).await?;
    let kept_rows: Vec<Value> = found
        .into_iter()
        .filter(|r| {
            if !(is_null(r, "contact_id") || visible.has(&st(r, "contact_id"))) {
                return false;
            }
            let contact_words = words.of(s(r, "contact_id").as_deref());
            let mut texts: Vec<Option<String>> = vec![s(r, "number"), contact_words];
            texts.extend(arr(r, "lines").iter().map(|l| s(l, "description")));
            holds_words(query.as_deref(), &texts.iter().map(Option::as_deref).collect::<Vec<_>>())
        })
        .collect();
    let status = s(input, "status");
    let fulfilment = s(input, "fulfilment");
    let sight = delivery_sight(ctx, place).await?;
    let all: Vec<Value> = orders_out(db, place, &kept_rows)
        .await?
        .into_iter()
        .map(|o| delivery_seen(&sight, o))
        .filter(|o| status.as_ref().is_none_or(|x| s(o, "status").as_ref() == Some(x)) && fulfilment.as_ref().is_none_or(|x| s(o, "fulfilment").as_ref() == Some(x)))
        .collect();
    Ok(sorted(all, input.get("sort"), &order_sort())?)
}

fn paid_by(t: &Value) -> &Value {
    let name = get(t, "methodName");
    if name.is_null() { get(t, "method") } else { name }
}

async fn transactions_listed(ctx: &Ctx, input: &Value, cut: Option<Cut>) -> Result<Sorted, Error> {
    let in_account = ctx.tenant.sub_account_id.is_none();
    let found = if in_account { account_sales_sold(ctx, input).await? } else { transaction_rows(ctx, &place_of(ctx)?, input, cut).await? };
    let wanted = |key: &str, t: &Value| input.get(key).is_none_or(|v| get(t, key) == v);
    let all: Vec<Value> = found
        .into_iter()
        .filter(|t| {
            wanted("status", t)
                && input.get("method").is_none_or(|v| paid_by(t) == v)
                && wanted("source", t)
                && wanted("provider", t)
                && wanted("invoiceId", t)
                && wanted("subscriptionId", t)
        })
        .collect();
    Ok(sorted(all, input.get("sort"), &transaction_sort())?)
}

pub const EXPORT_OWNER: &str = "payment-export";

struct ExportFind;

#[async_trait]
impl FindExport for ExportFind {
    async fn find(&self, ctx: &Ctx, place: &Place, owner_id: &str) -> Result<Option<ExportFound>, Error> {
        let job = sql_one(
            db_of(ctx)?,
            "SELECT created_by_kind, created_by_id, created_for, params FROM payments.exports WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), owner_id],
        )
        .await?;
        let Some(job) = job.filter(|j| !is_null(j, "created_by_kind")) else { return Ok(None) };
        let given = get(&job, "params");
        let columns = strings(given, "columns");
        let holds = read_holds(get(given, "holds")).unwrap_or_else(|| {
            let mut holds = ExportHolds::default();
            holds.fields.insert("contact".to_owned(), HeldKeys::Keys(columns));
            holds
        });
        Ok(Some(ExportFound { made_by: Some(MadeBy { kind: s(&job, "created_by_kind"), id: s(&job, "created_by_id"), for_user: s(&job, "created_for") }), holds: Some(holds) }))
    }
}

pub fn export_file_owner() -> Arc<dyn FileOwner> {
    export_owner(MODULE, RoleAction::Export, Arc::new(ExportFind))
}

async fn account_sales_sold(ctx: &Ctx, input: &Value) -> Result<Vec<Value>, Error> {
    let (from, before) = moments_of(ctx, input).await?;
    let kind = s(input, "kind");
    if matches!(kind.as_deref(), Some("refund" | "payout")) || input.get("contactId").is_some() {
        return Ok(Vec::new());
    }
    let found = sql_rows(
        db_of(ctx)?,
        "SELECT s.id, s.amount::text, s.currency, s.status, s.payment_account_id, a.provider, s.created_at FROM payments.account_sales s
       LEFT JOIN payments.accounts a ON a.account_id = s.account_id AND a.id = s.payment_account_id
      WHERE s.account_id = $1 AND s.direction = 'sold' AND ($2::timestamptz IS NULL OR s.created_at >= $2::timestamptz) AND ($3::timestamptz IS NULL OR s.created_at < $3::timestamptz)
      ORDER BY s.created_at DESC, s.id DESC",
        params![ctx.tenant.account_id.as_str(), from, before],
    )
    .await?;
    Ok(found
        .iter()
        .map(|r| {
            let status = match st(r, "status").as_str() {
                "paid" => "succeeded",
                "failed" => "failed",
                _ => "pending",
            };
            json!({
                "id": get(r, "id"),
                "kind": "payment",
                "amount": money(n(r, "amount"), &st(r, "currency")),
                "method": "card",
                "methodName": null,
                "status": status,
                "paymentAccountId": get(r, "payment_account_id"),
                "contactId": null,
                "companyId": null,
                "opportunityId": null,
                "invoiceId": null,
                "orderId": null,
                "subscriptionId": null,
                "reference": null,
                "at": iso(get(r, "created_at")),
                "provider": get(r, "provider"),
                "source": "account-sale",
                "refunded": null,
                "refunding": null,
                "refundable": null,
                "tip": null,
                "dispute": null,
                "fee": null,
            })
        })
        .collect())
}

const PAYMENT_SOURCE: &str = "CASE WHEN p.imported THEN 'import' WHEN i.kind = 'payment-link' THEN 'payment-link'
            WHEN i.subscription_id IS NOT NULL THEN 'subscription' WHEN p.invoice_id IS NOT NULL THEN 'invoice'
            WHEN c.link_id IS NOT NULL THEN 'payment-link' WHEN p.checkout_id IS NOT NULL OR p.order_id IS NOT NULL THEN 'checkout'
            WHEN p.subscription_id IS NOT NULL THEN 'subscription' ELSE 'direct' END";
const PAYMENT_JOINS: &str = "LEFT JOIN payments.invoices i ON i.sub_account_id = p.sub_account_id AND i.account_id = p.account_id AND i.id = p.invoice_id
         LEFT JOIN payments.checkouts c ON c.sub_account_id = p.sub_account_id AND c.account_id = p.account_id AND c.id = p.checkout_id";

fn payment_figures(r: &Value, out: &mut Map<String, Value>) {
    if is_null(r, "pay_status") || is_null(r, "pay_amount_micros") {
        for key in ["refunded", "refunding", "refundable", "tip", "dispute"] {
            out.insert(key.into(), Value::Null);
        }
        return;
    }
    let currency = st(r, "currency");
    let or_zero = |key: &str| if is_null(r, key) { json!("0") } else { get(r, key).clone() };
    let refunded = or_zero("pay_refunded_micros");
    let refunding = or_zero("pay_refunding_micros");
    let lost = if s(r, "dispute_stage").as_deref() == Some("lost") { n(r, "dispute_micros") } else { 0 };
    let refundable = refundable_micros(
        &json!({ "status": get(r, "pay_status"), "amount_micros": get(r, "pay_amount_micros"), "refunded_micros": refunded, "fee_micros": or_zero("pay_fee_micros"), "fee_refunded_micros": or_zero("pay_fee_refunded_micros") }),
        lost,
    );
    out.insert("refunded".into(), money(refunded_of(&json!({ "refunded_micros": refunded, "refunding_micros": refunding })), &currency));
    out.insert("refunding".into(), money(crate::util::num(&refunding), &currency));
    out.insert("refundable".into(), money(refundable, &currency));
    out.insert("tip".into(), money(crate::util::num(&or_zero("pay_tip_micros")), &currency));
    out.insert(
        "dispute".into(),
        if is_null(r, "dispute_stage") { Value::Null } else { json!({ "status": get(r, "dispute_stage"), "amount": money(n(r, "dispute_micros"), &currency) }) },
    );
}

const TRANSACTION_KEYS: &str = "SELECT p.id, 'payment' AS kind, p.contact_id, p.invoice_id, p.subscription_id, p.created_at AS at
         FROM payments.payments p WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.deleted_at IS NULL
       UNION ALL
       SELECT r.id, 'refund', p.contact_id, p.invoice_id, p.subscription_id, r.created_at
         FROM payments.refunds r JOIN payments.payments p ON p.sub_account_id = r.sub_account_id AND p.account_id = r.account_id AND p.id = r.payment_id
        WHERE r.sub_account_id = $1 AND r.account_id = $2 AND r.deleted_at IS NULL
       UNION ALL
       SELECT po.id, 'payout', NULL, NULL, NULL, po.created_at
         FROM payments.payouts po WHERE po.sub_account_id = $1 AND po.account_id = $2";

async fn payers_named(ctx: &Ctx, place: &Place, query: Option<&str>, wanted: &str, asked: &[Param]) -> Result<Option<Vec<String>>, Error> {
    if query.is_none_or(str::is_empty) {
        return Ok(None);
    }
    let found = sql_rows(db_of(ctx)?, &format!("SELECT DISTINCT t.contact_id FROM ({TRANSACTION_KEYS}) t WHERE {wanted} AND t.contact_id IS NOT NULL"), asked).await?;
    let payers: Vec<Option<String>> = found.iter().map(|r| s(r, "contact_id")).collect();
    let words = contact_words(ctx, place, &payers, query).await?;
    Ok(Some(payers.into_iter().flatten().filter(|id| holds_words(query, &[words.of(Some(id)).as_deref()])).collect()))
}

async fn transaction_rows(ctx: &Ctx, place: &Place, input: &Value, cut: Option<Cut>) -> Result<Vec<Value>, Error> {
    let (from, before) = moments_of(ctx, input).await?;
    let mut asked: Vec<Param> = vec![
        Param::from(place.sub_account_id.as_str()),
        Param::from(place.account_id.as_str()),
        Param::from(s(input, "kind")),
        Param::from(s(input, "contactId")),
        Param::from(from),
        Param::from(before),
        Param::from(s(input, "invoiceId")),
        Param::from(s(input, "subscriptionId")),
    ];
    let wanted = "($3::text IS NULL OR t.kind = $3) AND ($4::uuid IS NULL OR t.contact_id = $4)
       AND ($5::timestamptz IS NULL OR t.at >= $5::timestamptz) AND ($6::timestamptz IS NULL OR t.at < $6::timestamptz)
       AND ($7::uuid IS NULL OR t.invoice_id = $7) AND ($8::uuid IS NULL OR t.subscription_id = $8)";
    let named = payers_named(ctx, place, s(input, "query").as_deref(), wanted, &asked).await?;
    asked.push(named.as_deref().map_or(Param::Null, ids));
    let wanted = format!("{wanted} AND ($9::uuid[] IS NULL OR t.contact_id = ANY ($9::uuid[]))");
    let page = match cut {
        None => None,
        Some(cut) => {
            let mut values = asked.clone();
            values.extend([Param::from(cut.at), Param::from(cut.id), Param::from(cut.limit)]);
            let found = sql_rows(
                db_of(ctx)?,
                &format!(
                    "SELECT t.id FROM (
       {TRANSACTION_KEYS}
     ) t
     WHERE {wanted} AND ($10::timestamptz IS NULL OR (date_trunc('milliseconds', t.at), t.id) < ($10, $11::uuid))
     ORDER BY date_trunc('milliseconds', t.at) DESC, t.id DESC LIMIT $12"
                ),
                &values,
            )
            .await?;
            Some(found.iter().map(|r| st(r, "id")).collect::<Vec<_>>())
        }
    };
    let on_page = if page.is_some() { "t.id = ANY ($10::uuid[])" } else { "$10::uuid[] IS NULL" };
    let disputes = disputes_of("p.sub_account_id", "p.account_id", "p.id");
    let sql = format!(
        "SELECT t.*, a.provider FROM (
       SELECT p.id, 'payment' AS kind, p.amount_micros, p.currency, p.method, p.method_name,
              CASE WHEN p.status = 'failed' AND p.failure = '{TAKEN_BACK}' THEN 'taken-back' ELSE p.status END AS status, p.payment_account_id, p.contact_id, i.company_id, i.opportunity_id,
              p.invoice_id, p.order_id, p.subscription_id, NULL::text AS reference_module, NULL::uuid AS reference_id, p.created_at AS at,
              {PAYMENT_SOURCE} AS source, p.status AS pay_status, p.amount_micros AS pay_amount_micros, p.refunded_micros AS pay_refunded_micros, {REFUNDING_SQL} AS pay_refunding_micros,
              p.tip_micros AS pay_tip_micros, p.fee_micros AS pay_fee_micros, p.fee_refunded_micros AS pay_fee_refunded_micros, p.fee_micros,
              d.stage AS dispute_stage, d.amount_micros AS dispute_micros
         FROM payments.payments p {PAYMENT_JOINS}
         LEFT JOIN LATERAL ({disputes}) d ON true
        WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.deleted_at IS NULL
       UNION ALL
       SELECT r.id, 'refund', r.amount_micros, r.currency, p.method, p.method_name, r.status, r.payment_account_id, p.contact_id, i.company_id, i.opportunity_id,
              p.invoice_id, p.order_id, p.subscription_id, NULL, NULL, r.created_at,
              {PAYMENT_SOURCE}, NULL, NULL, NULL, NULL, NULL, NULL, NULL, r.fee_micros, NULL, NULL
         FROM payments.refunds r JOIN payments.payments p ON p.sub_account_id = r.sub_account_id AND p.account_id = r.account_id AND p.id = r.payment_id
         {PAYMENT_JOINS}
        WHERE r.sub_account_id = $1 AND r.account_id = $2 AND r.deleted_at IS NULL
       UNION ALL
       SELECT po.id, 'payout', po.amount_micros, po.currency, 'payout', NULL,
              CASE po.status WHEN 'paid' THEN 'succeeded' WHEN 'failed' THEN 'failed' WHEN 'pending' THEN 'pending' ELSE 'processing' END,
              po.payment_account_id, NULL, NULL, NULL, NULL, NULL, NULL, po.reference_module, po.reference_id, po.created_at,
              'payout', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL
         FROM payments.payouts po
        WHERE po.sub_account_id = $1 AND po.account_id = $2
     ) t
     LEFT JOIN payments.accounts a ON a.account_id = $2 AND a.id = t.payment_account_id
     WHERE {wanted} AND {on_page}
     ORDER BY t.at DESC, t.id DESC"
    );
    let mut values = asked;
    values.push(page.as_deref().map_or(Param::Null, ids));
    let found = sql_rows(db_of(ctx)?, &sql, &values).await?;
    let visible = seen(ctx, place, &found.iter().map(|r| s(r, "contact_id")).collect::<Vec<_>>()).await?;
    Ok(found
        .iter()
        .filter(|r| is_null(r, "contact_id") || visible.has(&st(r, "contact_id")))
        .map(|r| {
            let currency = st(r, "currency");
            let reference = if !is_null(r, "reference_module") && !is_null(r, "reference_id") {
                json!({ "module": get(r, "reference_module"), "id": get(r, "reference_id") })
            } else {
                Value::Null
            };
            let mut out = Map::new();
            out.insert("id".into(), get(r, "id").clone());
            out.insert("kind".into(), get(r, "kind").clone());
            out.insert("amount".into(), money(n(r, "amount_micros"), &currency));
            out.insert("method".into(), get(r, "method").clone());
            out.insert("methodName".into(), get(r, "method_name").clone());
            out.insert("status".into(), get(r, "status").clone());
            out.insert("paymentAccountId".into(), get(r, "payment_account_id").clone());
            out.insert("contactId".into(), get(r, "contact_id").clone());
            out.insert("companyId".into(), get(r, "company_id").clone());
            out.insert("opportunityId".into(), get(r, "opportunity_id").clone());
            out.insert("invoiceId".into(), get(r, "invoice_id").clone());
            out.insert("orderId".into(), get(r, "order_id").clone());
            out.insert("subscriptionId".into(), get(r, "subscription_id").clone());
            out.insert("reference".into(), reference);
            out.insert("at".into(), iso_or_empty(get(r, "at")));
            out.insert("provider".into(), get(r, "provider").clone());
            out.insert("source".into(), get(r, "source").clone());
            payment_figures(r, &mut out);
            let fee = if st(r, "kind") == "payout" { Value::Null } else { money(if is_null(r, "fee_micros") { 0 } else { n(r, "fee_micros") }, &currency) };
            out.insert("fee".into(), fee);
            Value::Object(out)
        })
        .collect())
}

pub const ORDER_PAID: &str = "payments.order.paid";

struct PlacedOrder<'a> {
    id: &'a str,
    checkout_id: &'a str,
    contact_id: Option<&'a str>,
    q: &'a Quote,
    pickup: bool,
    coupon_code: Option<String>,
    payment_account_id: Option<String>,
    subscription_id: Option<String>,
    source: Option<&'a str>,
    form_id: Option<String>,
    paid_by: Vec<String>,
    customer: &'a Value,
    bought: bool,
}

async fn place_order(ctx: &Ctx, place: &Place, o: PlacedOrder<'_>) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let q = o.q;
    let number = next_number(db, place, "order", None).await?;
    let mut lines = q.lines.clone();
    for (line, off) in lines.iter_mut().zip(&q.off).filter(|(_, off)| **off > 0) {
        line["discountMicros"] = json!(off);
    }
    db.query(
        "INSERT INTO payments.orders (sub_account_id, account_id, id, number, contact_id, lines, currency, shipping_micros, pickup, tax_micros, discount_micros, total_micros,
       coupon_code, payment_account_id, subscription_id, checkout_id, source, delivery_tax, created_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, clock_timestamp())",
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            o.id,
            number.as_str(),
            o.contact_id,
            stringify(&Value::Array(lines)),
            q.currency.as_str(),
            q.shipping,
            o.pickup,
            q.tax,
            q.discount,
            q.total,
            o.coupon_code.clone(),
            o.payment_account_id.clone(),
            o.subscription_id.clone(),
            o.checkout_id,
            o.source,
            (!q.delivery_tax.is_empty()).then(|| stringify(&q.delivery_tax.iter().map(LineTax::out).collect()))
        ],
    )
    .await?;
    log_row(ctx, "order", &row_place(place), o.id, None).await?;
    for payment_id in &o.paid_by {
        count_sale(ctx, place, payment_id).await?;
    }
    if o.bought
        && let Some(order) = order_by_id(db, place, o.id).await?
    {
        order_placed(ctx, &order, o.customer, o.form_id.as_deref());
    }
    Ok(())
}

fn order_placed(ctx: &Ctx, order: &Value, customer: &Value, form_id: Option<&str>) {
    let id = st(order, "id");
    let currency = st(order, "currency");
    let lines = arr(order, "lines");
    let product_ids = unique(lines.iter().filter_map(|l| s(l, "productId")));
    let told = delivery_facts(&merged(customer, get(order, "delivery")), !is_null(order, "shipping_micros"), b(order, "pickup"));
    let items: Vec<Value> = lines
        .iter()
        .map(|l| json!({ "name": get(l, "description"), "productId": get(l, "productId"), "priceId": get(l, "priceId"), "quantity": get(l, "quantity"), "amount": money(n(l, "totalMicros"), &currency) }))
        .collect();
    let placed = json!({
        "orderId": id,
        "checkoutId": get(order, "checkout_id"),
        "contactId": get(order, "contact_id"),
        "amount": n(order, "total_micros"),
        "currency": currency,
        "productIds": product_ids,
        "productId": product_ids,
        "couponCode": get(order, "coupon_code"),
        "items": items,
        "formId": form_id,
    });
    record_event(ctx, "payments.order.placed", None, "order", &id, merged(&told, &placed));
}

async fn told_only_now(db: &Db, place: &Place, payment: &Value) -> Result<bool, Error> {
    if !CARD_METHODS.contains(&st(payment, "method").as_str()) {
        return Ok(false);
    }
    let by_hand = sql_one(
        db,
        "SELECT 1 AS told FROM payments.payments p WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.order_id = $3 AND p.id <> $4 AND p.payment_account_id IS NULL AND p.method IN ('cash', 'check', 'bank-transfer') LIMIT 1",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), s(payment, "order_id"), st(payment, "id")],
    )
    .await?;
    Ok(by_hand.is_none())
}

fn offer_as_taken(lines: &mut [Value], tax: i64, total: i64, taken: i64, currency: &str) -> Result<i64, Error> {
    let tax = share(tax, taken, total, currency)?;
    if let Some(line) = lines.first_mut() {
        let net = if n(line, "totalMicros") == total { taken } else { taken - tax };
        line["unitMicros"] = json!(net);
        line["totalMicros"] = json!(net);
        if !is_null(line, "tax") {
            line["tax"]["amountMicros"] = json!(tax);
        }
        if !is_null(line, "pays") {
            line["pays"]["firstMicros"] = json!(taken);
        }
    }
    Ok(tax)
}

#[allow(clippy::too_many_arguments)]
async fn order_paid(ctx: &Ctx, place: &Place, order_id: &str, checkout_id: &str, contact_id: Option<&str>, lines: &[Value], amount: i64, currency: &str, payment_id: Option<&str>) -> Result<(), Error> {
    issue_sold(ctx, place, order_id).await?;
    let sold = sql_one(
        db_of(ctx)?,
        "SELECT c.source, (SELECT sum((l ->> 'quantity')::numeric)::int FROM jsonb_array_elements(o.lines) l) AS quantity
           FROM payments.orders o JOIN payments.checkouts c ON c.sub_account_id = o.sub_account_id AND c.account_id = o.account_id AND c.id = o.checkout_id
          WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), order_id],
    )
    .await?
    .unwrap_or(Value::Null);
    let mut data = json!({ "orderId": order_id, "checkoutId": checkout_id, "contactId": contact_id, "amount": money(amount, currency), "currency": currency, "paymentId": payment_id, "paidAt": iso_ms(ctx.now()), "quantity": get(&sold, "quantity"), "from": get(&sold, "source") });
    if let (Some(contact_id), Some(first)) = (contact_id, lines.first()) {
        let rest = if lines.len() > 1 { format!(" and {} more", lines.len() - 1) } else { String::new() };
        data["attention"] = contact_news(MODULE, contact_id, format!("{{about}} bought {}{rest}", st(first, "description")), madops_base::shared::money::format(amount, currency), None);
    }
    record_event(ctx, ORDER_PAID, None, "order", order_id, data);
    Ok(())
}

async fn started_by(db: &Db, place: &Place, checkout_id: &str) -> Result<Vec<String>, Error> {
    let found = sql_rows(
        db,
        "SELECT s.id FROM payments.subscriptions s
      WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.checkout_id = $3 AND s.deleted_at IS NULL
        AND NOT EXISTS (SELECT 1 FROM payments.orders o WHERE o.sub_account_id = s.sub_account_id AND o.account_id = s.account_id AND o.checkout_id = s.checkout_id AND o.source = 'upsell' AND o.subscription_id = s.id)
      ORDER BY s.id",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), checkout_id],
    )
    .await?;
    Ok(found.iter().map(|s_row| st(s_row, "id")).collect())
}

pub async fn order_locked(db: &Db, place: &Place, id: &str) -> Result<Option<Value>, Error> {
    sql_one(
        db,
        "SELECT * FROM payments.orders WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL FOR UPDATE",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id],
    )
    .await
}

pub async fn order_by_id(db: &Db, place: &Place, id: &str) -> Result<Option<Value>, Error> {
    sql_one(db, "SELECT * FROM payments.orders WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![place.sub_account_id.as_str(), place.account_id.as_str(), id]).await
}

pub async fn checkout_settled(ctx: &Ctx, deps: &Deps, place: &Place, payment: &Value, outcome: &str, reason: Option<&str>) -> Result<(), Error> {
    let Some(checkout_id) = s(payment, "checkout_id") else { return Ok(()) };
    let db = db_of(ctx)?;
    let row = sql_one(
        db,
        "SELECT * FROM payments.checkouts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), checkout_id.as_str()],
    )
    .await?;
    let Some(row) = row else { return Ok(()) };
    let row_id = st(&row, "id");
    let payment_id = st(payment, "id");
    if get(&row, "payment_id") != get(payment, "id") {
        let upsold = match s(payment, "order_id") {
            None => None,
            Some(order_id) => {
                sql_one(
                    db,
                    "SELECT * FROM payments.orders WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND checkout_id = $4 AND source = 'upsell'",
                    params![place.sub_account_id.as_str(), place.account_id.as_str(), order_id.as_str(), row_id.as_str()],
                )
                .await?
            }
        };
        let Some(mut upsold) = upsold else { return Ok(()) };
        if outcome == "succeeded" {
            let total = n(payment, "amount_micros");
            let contact_id = s(&upsold, "contact_id");
            let currency = st(&upsold, "currency");
            let order_total = n(&upsold, "total_micros");
            if total != order_total {
                let mut lines = arr(&upsold, "lines").to_vec();
                let tax = offer_as_taken(&mut lines, n(&upsold, "tax_micros"), order_total, total, &currency)?;
                let (rp, order_id) = (row_place(place), st(&upsold, "id"));
                let before = snap(db, "order", &rp, &order_id, false).await?;
                db.query(
                    "UPDATE payments.orders SET lines = $4, tax_micros = $5, total_micros = $6, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                    params![place.sub_account_id.as_str(), place.account_id.as_str(), order_id.as_str(), stringify(&Value::Array(lines.clone())), tax, total],
                )
                .await?;
                upsold["lines"] = Value::Array(lines);
                upsold["tax_micros"] = json!(tax);
                upsold["total_micros"] = json!(total);
                log_row(ctx, "order", &rp, &order_id, before.as_ref()).await?;
            }
            if told_only_now(db, place, payment).await? {
                order_placed(ctx, &upsold, get(&row, "customer"), None);
            }
            order_paid(ctx, place, &st(&upsold, "id"), &row_id, contact_id.as_deref(), arr(&upsold, "lines"), total, &currency, Some(&payment_id)).await?;
            if let Some(subscription_id) = s(&upsold, "subscription_id") {
                subscription_created(ctx, place, &subscription_id).await?;
            }
            receipt(ctx, db, place, ReceiptAbout { kind: "order", id: &st(&upsold, "id") }, contact_id.as_deref(), Paid::Order, total, &currency, None, Some(deps)).await?;
        } else {
            let taken: Vec<Value> = arr(&upsold, "lines").iter().filter(|l| l.get("stockTaken").is_some()).cloned().collect();
            give_back_stock(ctx, place, &taken).await?;
            if let Some(subscription_id) = s(&upsold, "subscription_id") {
                end_unpaid_subscription(ctx, place, &subscription_id).await?;
            }
        }
        return Ok(());
    }
    let rp = row_place(place);
    if outcome == "succeeded" {
        let order = match s(&row, "order_id") {
            None => None,
            Some(order_id) => order_by_id(db, place, &order_id).await?,
        };
        let Some(order) = order else { return Ok(()) };
        let total = n(&order, "total_micros");
        let contact_id = s(&order, "contact_id");
        let currency = st(&order, "currency");
        let order_id = st(&order, "id");
        if st(&row, "status") == "closed" {
            let before = snap(db, "checkout", &rp, &row_id, false).await?;
            db.query(
                "UPDATE payments.checkouts SET status = 'paid', version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                params![place.sub_account_id.as_str(), place.account_id.as_str(), row_id.as_str()],
            )
            .await?;
            log_row(ctx, "checkout", &rp, &row_id, before.as_ref()).await?;
        }
        if told_only_now(db, place, payment).await? {
            order_placed(ctx, &order, get(&row, "customer"), s(get(&row, "source"), "formId").as_deref());
        }
        order_paid(ctx, place, &order_id, &row_id, contact_id.as_deref(), arr(&order, "lines"), total, &currency, Some(&payment_id)).await?;
        for id in started_by(db, place, &row_id).await? {
            subscription_created(ctx, place, &id).await?;
        }
        receipt(ctx, db, place, ReceiptAbout { kind: "order", id: &order_id }, contact_id.as_deref(), Paid::Order, total, &currency, None, Some(deps)).await?;
        return Ok(());
    }
    if st(&row, "status") == "failed" {
        return Ok(());
    }
    if (!is_closed(&row) || reason == Some(PAID_BY_HAND)) && waits_by_hand_again(ctx, place, &row_id, payment).await? {
        return Ok(());
    }
    let before = snap(db, "checkout", &rp, &row_id, false).await?;
    db.query(
        "UPDATE payments.checkouts SET status = CASE WHEN status = 'closed' THEN status ELSE 'failed' END, failure = $4, contact_id = coalesce(contact_id, $5), failed_at = CASE WHEN status = 'paid' AND $6 THEN now() END, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), row_id.as_str(), reason.unwrap_or("The payment failed."), s(payment, "contact_id"), !is_null(payment, "payment_account_id")],
    )
    .await?;
    log_row(ctx, "checkout", &rp, &row_id, before.as_ref()).await?;
    end_unpaid_checkout(ctx, place, &row_id).await?;
    release_failed_order(ctx, deps, place, &row, &payment_id, reason.unwrap_or("The payment failed.")).await
}

async fn waits_by_hand_again(ctx: &Ctx, place: &Place, checkout_id: &str, card: &Value) -> Result<bool, Error> {
    let db = db_of(ctx)?;
    let rp = row_place(place);
    let waited = sql_one(
        db,
        "SELECT * FROM payments.payments WHERE sub_account_id = $1 AND account_id = $2 AND order_id = $3 AND id <> $4 AND status = 'failed' AND failure = $5 AND deleted_at IS NULL ORDER BY created_at DESC, id DESC LIMIT 1 FOR UPDATE",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), s(card, "order_id"), st(card, "id"), BY_CARD_INSTEAD],
    )
    .await?;
    let Some(waited) = waited else { return Ok(false) };
    let id = st(&waited, "id");
    let before = snap(db, "payment", &rp, &id, false).await?;
    db.query(
        "UPDATE payments.payments SET status = 'processing', failure = NULL, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str()],
    )
    .await?;
    log_row(ctx, "payment", &rp, &id, before.as_ref()).await?;
    let before = snap(db, "checkout", &rp, checkout_id, false).await?;
    db.query(
        "UPDATE payments.checkouts SET payment_id = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), checkout_id, id.as_str()],
    )
    .await?;
    log_row(ctx, "checkout", &rp, checkout_id, before.as_ref()).await?;
    Ok(true)
}

pub async fn give_back_stock(ctx: &Ctx, place: &Place, lines: &[Value]) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let rp = row_place(place);
    for (variant_id, count) in stock_taken(lines) {
        let before = snap(db, "variant", &rp, &variant_id, true).await?;
        let Some(before) = before.filter(|b| b.value.get("stock").is_some_and(|v| !v.is_null())) else { continue };
        if count == 0 {
            continue;
        }
        db.query(
            "UPDATE payments.variants SET stock = stock + $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), variant_id.as_str(), count],
        )
        .await?;
        log_row(ctx, "variant", &rp, &variant_id, Some(&before)).await?;
    }
    Ok(())
}

pub async fn write_order_lines(ctx: &Ctx, place: &Place, order_id: &str, lines: Vec<Value>) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let rp = row_place(place);
    let before = snap(db, "order", &rp, order_id, false).await?;
    db.query(
        "UPDATE payments.orders SET lines = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), order_id, stringify(&Value::Array(lines))],
    )
    .await?;
    log_row(ctx, "order", &rp, order_id, before.as_ref()).await?;
    Ok(())
}

fn released_of(l: &Value) -> i64 {
    if is_null(l, "stockReleased") { 0 } else { n(l, "stockReleased") }
}

pub async fn release_order_stock(ctx: &Ctx, place: &Place, order: &Value) -> Result<bool, Error> {
    let lines = arr(order, "lines");
    if !stock_taken(lines).iter().any(|(_, count)| *count > 0) {
        return Ok(false);
    }
    give_back_stock(ctx, place, lines).await?;
    let next: Vec<Value> = lines
        .iter()
        .map(|l| {
            if !truthy(l.get("variantId")) {
                return l.clone();
            }
            let held = stock_held(l);
            let mut out = l.as_object().cloned().unwrap_or_default();
            out.insert("stockTaken".into(), json!(0));
            out.insert("stockReleased".into(), json!(released_of(l) + held));
            Value::Object(out)
        })
        .collect();
    write_order_lines(ctx, place, &st(order, "id"), next).await?;
    Ok(true)
}

pub async fn retake_order_stock(ctx: &Ctx, place: &Place, order: &Value, by: &str) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let rp = row_place(place);
    let lines = arr(order, "lines");
    let mut wanted: Vec<(String, i64)> = Vec::new();
    for l in lines {
        let Some(variant_id) = filled(l, "variantId") else { continue };
        if released_of(l) <= 0 {
            continue;
        }
        match wanted.iter_mut().find(|(v, _)| *v == variant_id) {
            Some((_, count)) => *count += released_of(l),
            None => wanted.push((variant_id, released_of(l))),
        }
    }
    if wanted.is_empty() {
        return Ok(());
    }
    wanted.sort_by(|a, b| a.0.cmp(&b.0));
    let number = js_string(get(order, "number"));
    let mut taken: HashMap<String, i64> = HashMap::new();
    for (variant_id, count) in &wanted {
        let before = snap(db, "variant", &rp, variant_id, true).await?;
        let Some(before) = before else { continue };
        let Some(stock) = before.value.get("stock").filter(|v| v.is_number()).map(crate::util::num) else { continue };
        if before.value.get("deleted_at").is_some_and(|v| !v.is_null()) {
            continue;
        }
        if stock < *count {
            let product = sql_one(
                db,
                "SELECT p.allow_backorders FROM payments.variants v JOIN payments.products p ON p.sub_account_id = v.sub_account_id AND p.account_id = v.account_id AND p.id = v.product_id WHERE v.sub_account_id = $1 AND v.account_id = $2 AND v.id = $3",
                params![place.sub_account_id.as_str(), place.account_id.as_str(), variant_id.as_str()],
            )
            .await?;
            if !product.as_ref().is_some_and(|p| b(p, "allow_backorders")) {
                let line = lines.iter().find(|l| s(l, "variantId").as_deref() == Some(variant_id.as_str()));
                let named = line.and_then(|l| s(l, "description"));
                if by == "payer" {
                    return Err(invalid(
                        "items",
                        format!(
                            "{} now has {stock} left in stock, fewer than the {count} order {number} needs, so it cannot be paid now.",
                            named.unwrap_or_else(|| "One of the items".to_owned())
                        ),
                    )
                    .into());
                }
                return Err(invalid(
                    "id",
                    format!(
                        "Order {number} needs {count}, but {} has {stock} left in stock. Add stock, or call the order off with payments.orders.mark-unpaid.",
                        named.unwrap_or_else(|| "one of its items".to_owned())
                    ),
                )
                .into());
            }
        }
        taken.insert(variant_id.clone(), stock.min(*count));
        db.query(
            "UPDATE payments.variants SET stock = GREATEST(stock - $4, 0), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), variant_id.as_str(), *count],
        )
        .await?;
        log_row(ctx, "variant", &rp, variant_id, Some(&before)).await?;
    }
    let next: Vec<Value> = lines
        .iter()
        .map(|l| {
            let Some(variant_id) = filled(l, "variantId") else { return l.clone() };
            if released_of(l) == 0 {
                return l.clone();
            }
            let mut out = l.as_object().cloned().unwrap_or_default();
            out.shift_remove("stockReleased");
            let left = taken.get(&variant_id).copied().unwrap_or(0);
            let mine = left.min(released_of(l));
            taken.insert(variant_id, left - mine);
            out.insert("stockTaken".into(), json!(mine));
            Value::Object(out)
        })
        .collect();
    write_order_lines(ctx, place, &st(order, "id"), next).await
}

pub async fn order_waiting(db: &Db, place: &Place, id: &str) -> Result<Option<Value>, Error> {
    let Some(order) = order_locked(db, place, id).await? else { return Ok(None) };
    let payments = sql_rows(
        db,
        "SELECT * FROM payments.payments WHERE sub_account_id = $1 AND account_id = $2 AND order_id = $3 AND deleted_at IS NULL ORDER BY id FOR UPDATE",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), st(&order, "id")],
    )
    .await?;
    let payment = payments.iter().find(|p| awaits_by_hand(p)).cloned().unwrap_or(Value::Null);
    let paid = payments.iter().any(|p| st(p, "status") == "succeeded") && !payments.iter().any(|p| st(p, "status") == "processing");
    let by_card = payment.is_null() && payments.iter().any(|p| st(p, "status") == "processing");
    Ok(Some(json!({ "order": order, "payment": payment, "paid": paid, "byCard": by_card })))
}

pub fn stock_went_back(order: &Value) -> bool {
    arr(order, "lines").iter().any(|l| released_of(l) > 0)
}

const BY_CARD_INSTEAD: &str = "Paid by card instead.";
const STILL_WAITS: &str = "This checkout has placed its order, which waits to be paid as its page says.";

async fn paid_later(ctx: &Ctx, deps: &Deps, place: &Place, checkout_id: &str, order_id: &str, payment: &Value, checks: Vec<Value>) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let after = checkout_row(db, place, checkout_id, false).await?;
    let now = order_by_id(db, place, order_id).await?;
    let (Some(after), Some(now)) = (after, now) else { return Err(not_found().into()) };
    Ok(json!({
        "checkout": checkout_out(ctx, deps, place, &after, &page_links(deps, place).await?, None, &json!({})).await?,
        "order": seen_delivery(ctx, place, order_out(db, place, &now).await?).await?,
        "payment": payment_out(payment),
        "checks": checks,
    }))
}

async fn pay_later(ctx: &Ctx, deps: &Deps, place: &Place, row: &Value, order: &Value, waiting: &Value, input: &Value) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let rp = row_place(place);
    let released = stock_went_back(order);
    let due = n(waiting, "amount_micros");
    let total = n(order, "total_micros");
    let currency = st(order, "currency");
    let number = js_string(get(order, "number"));
    let row_id = st(row, "id");
    let order_id = st(order, "id");
    let waiting_id = st(waiting, "id");
    let card = s(input, "card");
    let method = s(input, "method");
    if card.is_some() && method.is_some() {
        return Err(invalid("method", "Pay by card or by a manual method, not both.").into());
    }
    if card.is_none() && (method.is_none() || !released) {
        return Err(invalid("id", STILL_WAITS).into());
    }
    if input.get("giftCardCode").is_some() {
        return Err(invalid("giftCardCode", format!("Order {number} is placed already, so a gift card cannot be added to it: {} is left to pay.", format(due, &currency))).into());
    }
    if let Some(confirm) = input.get("confirmTotal").filter(|c| truthy(Some(c)))
        && (numf(get(confirm, "amountMicros")) != total as f64 || st(confirm, "currency") != currency)
    {
        return Err(invalid("confirmTotal", format!("Order {number} was placed for {}, and {} of it is left to pay.", format(total, &currency), format(due, &currency))).into());
    }
    let goes = |pickup: bool, address: &Value| if pickup { Some("pickup".to_owned()) } else { address_text(address).map(|a| to_lower(&a)) };
    let asked = goes(b(input, "pickup"), get(get(input, "customer"), "address"));
    if (b(order, "pickup") || !is_null(order, "shipping_micros")) && asked.is_some() && asked != goes(b(order, "pickup"), &merged(get(row, "customer"), get(order, "delivery"))["address"]) {
        return Err(invalid("shippingRateId", format!("Order {number} is already placed with another delivery address, or for pickup. Nothing was charged. Ask the business to change it before you pay.")).into());
    }
    if let Some(method) = method {
        if !offered_manual_methods(db, place).await?.iter().any(|m| st(m, "method") == method) {
            return Err(invalid("method", "This way to pay is not offered here.").into());
        }
        confirmed_fee(0, &currency, input.get("confirmFee"))?;
        retake_order_stock(ctx, place, order, "payer").await?;
        let before = snap(db, "payment", &rp, &waiting_id, false).await?;
        let now = ctx.now();
        db.query(
            "UPDATE payments.payments SET method = $4, created_at = $5, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), waiting_id.as_str(), method.as_str(), iso_ms(now)],
        )
        .await?;
        log_row(ctx, "payment", &rp, &waiting_id, before.as_ref()).await?;
        let settings = settings_of(db, place, false).await?;
        keep_release(ctx, &order_id, release_at(&json!(now), release_days_in(&settings))).await?;
        let Some(held) = payment_row(db, place, &waiting_id, false).await? else { return Err(not_found().into()) };
        return paid_later(ctx, deps, place, &row_id, &order_id, &held, Vec::new()).await;
    }
    let mut account = match filled(row, "payment_account_id") {
        Some(id) => account_of(db, &ctx.tenant, &id, false).await?,
        None => sales_account(db, place).await?,
    };
    if account.as_ref().is_some_and(|a| !can_take_payments(a)) {
        account = None;
    }
    let Some(account) = account else { return Err(invalid("card", "This store cannot take card payments yet.").into()) };
    let fee = if payer_on_page(ctx) { payer_fee(&account, due, &currency, "card") } else { 0 };
    confirmed_fee(fee, &currency, input.get("confirmFee"))?;
    retake_order_stock(ctx, place, order, "payer").await?;
    if released {
        keep_release(ctx, &order_id, ctx.now() + DAY_MS).await?;
    }
    let before = snap(db, "payment", &rp, &waiting_id, false).await?;
    db.query(
        "UPDATE payments.payments SET status = 'failed', failure = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), waiting_id.as_str(), BY_CARD_INSTEAD],
    )
    .await?;
    log_row(ctx, "payment", &rp, &waiting_id, before.as_ref()).await?;
    let contact_id = s(order, "contact_id");
    let mut asked = ChargeInput::new(place, &account);
    asked.amount_micros = due + fee;
    asked.fee_micros = fee;
    asked.currency = currency.clone();
    asked.method = "card".into();
    asked.card = card;
    asked.contact_id = contact_id.clone();
    asked.customer = contact_id.clone().unwrap_or_else(|| row_id.clone());
    asked.description = format!("Order from checkout {row_id}");
    asked.order_id = Some(order_id.clone());
    asked.subscription_id = None;
    asked.checkout_id = Some(row_id.clone());
    asked.path = "card".into();
    let payment = charge(ctx, deps, &asked).await?;
    let payment_id = st(&payment, "id");
    let checkout_before = snap(db, "checkout", &rp, &row_id, false).await?;
    db.query(
        "UPDATE payments.checkouts SET payment_id = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), row_id.as_str(), payment_id.as_str()],
    )
    .await?;
    log_row(ctx, "checkout", &rp, &row_id, checkout_before.as_ref()).await?;
    let account_id = st(&account, "id");
    if s(order, "payment_account_id").as_deref() != Some(account_id.as_str()) {
        let order_before = snap(db, "order", &rp, &order_id, false).await?;
        db.query(
            "UPDATE payments.orders SET payment_account_id = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), order_id.as_str(), account_id.as_str()],
        )
        .await?;
        log_row(ctx, "order", &rp, &order_id, order_before.as_ref()).await?;
    }
    if st(&payment, "status") == "succeeded" {
        order_paid(ctx, place, &order_id, &row_id, contact_id.as_deref(), arr(order, "lines"), total, &currency, Some(&payment_id)).await?;
        receipt(ctx, db, place, ReceiptAbout { kind: "order", id: &order_id }, contact_id.as_deref(), Paid::Order, total, &currency, None, Some(deps)).await?;
        let paid = json!({ "id": row_id, "items": get(row, "items"), "reference": get(row, "reference"), "orderId": order_id });
        report_paid(ctx, deps, place, &paid, Some(&payment), None).await?;
    }
    let checks = if is_null(&payment, "check") { Vec::new() } else { vec![get(&payment, "check").clone()] };
    paid_later(ctx, deps, place, &row_id, &order_id, &payment, checks).await
}

pub fn stock_held(line: &Value) -> i64 {
    if is_null(line, "stockTaken") { n(line, "quantity") } else { n(line, "stockTaken") }
}

fn stock_taken(lines: &[Value]) -> Vec<(String, i64)> {
    let mut taken: Vec<(String, i64)> = Vec::new();
    for line in lines {
        let Some(variant_id) = filled(line, "variantId") else { continue };
        let held = stock_held(line);
        match taken.iter_mut().find(|(v, _)| *v == variant_id) {
            Some((_, count)) => *count += held,
            None => taken.push((variant_id, held)),
        }
    }
    taken.sort_by(|a, b| a.0.cmp(&b.0));
    taken
}

async fn release_failed_order(ctx: &Ctx, deps: &Deps, place: &Place, row: &Value, failed_payment_id: &str, reason: &str) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let order = match s(row, "order_id") {
        None => None,
        Some(order_id) => order_by_id(db, place, &order_id).await?,
    };
    if let Some(order) = order {
        give_back_stock(ctx, place, arr(&order, "lines")).await?;
        release_coupon(ctx, place, s(&order, "coupon_code").as_deref(), &st(&order, "currency")).await?;
    }
    let paid = sql_rows(
        db,
        "SELECT * FROM payments.payments WHERE sub_account_id = $1 AND account_id = $2 AND checkout_id = $3 AND id <> $4 AND status = 'succeeded' AND deleted_at IS NULL ORDER BY id FOR UPDATE",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), st(row, "id"), failed_payment_id],
    )
    .await?;
    for p in &paid {
        let left = refundable_micros(p, 0);
        if left <= 0 {
            continue;
        }
        match refund(ctx, deps, place, p, left, Some(reason), false).await {
            Ok(_) => {}
            Err(Error::Tool(error)) if error.code == ErrorCode::InvalidInput => {
                business_event(
                    ctx,
                    "payments.needs-attention",
                    Some(&place.sub_account_id),
                    json!({
                        "paymentId": get(p, "id"),
                        "message": format!("An order failed, but the {} it took this way could not be given back: {} Refund it by hand.", format(left, &st(p, "currency")), error.message),
                    }),
                );
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn token_of(kind: &str, value: Option<&Value>) -> Option<PublicToken> {
    value.and_then(Value::as_str).map(|v| PublicToken { kind: kind.to_owned(), value: v.to_owned() })
}

fn visitor(token: impl Fn(&Value) -> Option<PublicToken> + Send + Sync + 'static) -> VisitorEntry {
    VisitorEntry { token: Arc::new(token), ..visitor_on("payments.checkout", "id") }
}

fn link_items(items: &[Value]) -> Value {
    Value::Array(items.iter().map(|i| json!({ "priceId": get(i, "priceId"), "quantity": get(i, "quantity"), "adjustable": i.get("adjustable").cloned().unwrap_or(Value::Null) })).collect())
}

async fn link_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let items = arr(&input, "items");
    check_link_items(db, &place, items).await?;
    let account = match filled(&input, "paymentAccountId") {
        Some(id) => {
            let Some(account) = account_of(db, &ctx.tenant, &id, false).await? else { return Err(not_found().into()) };
            payable_on(Some(account.clone()), "paymentAccountId", None)?;
            Some(account)
        }
        None => payable_on(sales_account(db, &place).await?, "paymentAccountId", None)?,
    };
    let id = madops_base::ids::new_id();
    let link_token = add_public_token(db, &NewPublicToken { kind: "payments.link".into(), value: None, expires_at: None, plain: true }).await?;
    db.query(
        "INSERT INTO payments.links (sub_account_id, account_id, id, token, items, payment_account_id, name, created_at) VALUES ($1, $2, $3, $4, $5, $6, $7, clock_timestamp())",
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            id.as_str(),
            link_token.as_str(),
            stringify(&link_items(items)),
            account.as_ref().and_then(|a| s(a, "id")),
            s(&input, "name")
        ],
    )
    .await?;
    log_row(&ctx, "payment-link", &row_place(&place), &id, None).await?;
    let Some(row) = link_row(db, &place, Some(&id), None, false).await? else { return Err(not_found().into()) };
    Ok(link_out(&page_links(&deps, &place).await?, &row))
}

async fn link_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let Some(row) = link_row(db, &place, Some(&st(&input, "id")), None, true).await? else { return Err(not_found().into()) };
    let given = input.get("items").and_then(Value::as_array);
    if let Some(given) = given {
        check_link_items(db, &place, given).await?;
    }
    let items = match given {
        Some(given) => link_items(given),
        None => get(&row, "items").clone(),
    };
    let active = input.get("active").filter(|v| !v.is_null()).cloned().unwrap_or_else(|| get(&row, "active").clone());
    let name = input.get("name").cloned().unwrap_or_else(|| get(&row, "name").clone());
    if active == *get(&row, "active") && name == *get(&row, "name") && same_value(&items, get(&row, "items")) {
        return Ok(kept(&ctx, link_out(&page_links(&deps, &place).await?, &row)));
    }
    let row_id = st(&row, "id");
    let rp = row_place(&place);
    let before = snap(db, "payment-link", &rp, &row_id, false).await?;
    db.query(
        "UPDATE payments.links SET active = $4, items = $5, name = $6, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), row_id.as_str(), &active, stringify(&items), &name],
    )
    .await?;
    log_row(&ctx, "payment-link", &rp, &row_id, before.as_ref()).await?;
    let Some(after) = link_row(db, &place, Some(&row_id), None, false).await? else { return Err(not_found().into()) };
    Ok(link_out(&page_links(&deps, &place).await?, &after))
}

const NOT_SOLD: &str = "This item is no longer sold, or its price has changed.";

async fn cart_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let rp = row_place(&place);
    let mut items: Vec<Value> = Vec::new();
    let mut gone: Vec<FieldProblem> = Vec::new();
    let mut given = arr(&input, "items").to_vec();
    follow_prices(db, &place, given.iter_mut().collect()).await?;
    for (index, item) in given.iter().enumerate() {
        let price = selling_price(db, &place, &st(item, "priceId")).await?;
        let Some(price) = price.filter(|p| is_null(p, "product_trashed") && b(p, "active") && b(p, "in_store")) else {
            gone.push(FieldProblem::new(format!("items.{index}"), NOT_SOLD));
            continue;
        };
        let mut unit = n(&price, "amount_micros");
        if let Some(variant_id) = filled(item, "variantId") {
            let v = sql_one(
                db,
                "SELECT * FROM payments.variants WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND product_id = $4 AND deleted_at IS NULL",
                params![place.sub_account_id.as_str(), place.account_id.as_str(), variant_id.as_str(), st(&price, "product_id")],
            )
            .await?;
            let Some(v) = v else {
                gone.push(FieldProblem::new(format!("items.{index}"), NOT_SOLD));
                continue;
            };
            unit = variant_unit(&price, Some(&v));
        }
        let currency = st(&price, "currency");
        items.push(json!({
            "priceId": get(item, "priceId"),
            "variantId": item.get("variantId").cloned().unwrap_or(Value::Null),
            "quantity": get(item, "quantity"),
            "unitAmount": money(unit, &currency),
        }));
    }
    if !gone.is_empty() {
        return Err(not_found().with_fields(gone).into());
    }
    let currency = items.first().map_or_else(|| "USD".to_owned(), |f| st(get(f, "unitAmount"), "currency"));
    if items.iter().any(|i| st(get(i, "unitAmount"), "currency") != currency) {
        return Err(invalid("items", "Every item of one checkout is in one currency.").into());
    }
    let mut lines: Vec<i64> = Vec::new();
    for i in &items {
        let unit = get(i, "unitAmount");
        lines.push(times((n(unit, "amountMicros"), &st(unit, "currency")), numf(get(i, "quantity")), "items")?);
    }
    let total = money(sum(&currency, &lines.iter().map(|l| (*l, currency.as_str())).collect::<Vec<_>>(), "items")?, &currency);
    let answer = |cart_id: &str| json!({ "id": cart_id, "items": items, "total": total });
    match s(&input, "id") {
        None => {
            let expires = crate::util::ms_of(&page_expiry(db).await?);
            let id = add_public_token(db, &NewPublicToken { kind: "payments.cart".into(), value: Some(new_bearer_uuid()), expires_at: expires, plain: false }).await?;
            db.query(
                "INSERT INTO payments.carts (sub_account_id, account_id, id, items, created_at) VALUES ($1, $2, $3, $4, clock_timestamp())",
                params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str(), stringify(&Value::Array(items.clone()))],
            )
            .await?;
            log_row(&ctx, "cart", &rp, &id, None).await?;
            Ok(answer(&id))
        }
        Some(id) => {
            let before = snap(db, "cart", &rp, &id, true).await?;
            let Some(before) = before.filter(|b| b.value.get("deleted_at") == Some(&Value::Null)) else { return Err(not_found().into()) };
            if same_value(before.value.get("items").unwrap_or(&Value::Null), &Value::Array(items.clone())) {
                return Ok(kept(&ctx, answer(&id)));
            }
            db.query(
                "UPDATE payments.carts SET items = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str(), stringify(&Value::Array(items.clone()))],
            )
            .await?;
            log_row(&ctx, "cart", &rp, &id, Some(&before)).await?;
            Ok(answer(&id))
        }
    }
}

fn sells(price: Option<Value>) -> bool {
    price.is_some_and(|p| is_null(&p, "product_trashed") && b(&p, "active"))
}

async fn came_from(ctx: &Ctx, given: Option<&Value>) -> Result<Option<String>, Error> {
    let Some(given) = given else { return Ok(None) };
    let page = st(given, "page");
    let mut source = madops_base::visit_source::came_from(&page, s(given, "referrer").as_deref());
    if let Some(form_id) = s(given, "formId") {
        source["formId"] = json!(form_id);
    }
    match ctx.tools().call(PAGE_PLACE, json!({ "page": page })).await?.into_result() {
        Ok(Value::Object(place)) => source.as_object_mut().expect("an object").extend(place),
        Ok(_) => {}
        Err(error) if matches!(error.code, ErrorCode::UnknownTool | ErrorCode::Forbidden | ErrorCode::NotFound) => {}
        Err(error) => return Err(error.into()),
    }
    Ok(Some(stringify(&source)))
}

async fn checkout_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    checkout_start(input, ctx, false).await
}

pub async fn checkout_start(input: Value, ctx: Ctx, by_staff: bool) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let mut items: Vec<Value>;
    let mut link_id: Option<String> = None;
    let mut account_id: Option<String> = None;
    let mut given_items = arr(&input, "items").to_vec();
    follow_prices(db, &place, given_items.iter_mut().collect()).await?;
    if let Some(token) = s(&input, "linkToken") {
        let Some(link) = link_row(db, &place, None, Some(&token), false).await? else { return Err(not_found().into()) };
        if !b(&link, "active") {
            return Err(invalid("linkToken", "This payment link no longer works.").into());
        }
        link_id = s(&link, "id");
        account_id = s(&link, "payment_account_id");
        let linked = arr(&link, "items");
        items = linked
            .iter()
            .map(|i| json!({ "lineId": madops_base::ids::new_id(), "priceId": get(i, "priceId"), "variantId": null, "quantity": get(i, "quantity"), "seenMicros": null, "adjustable": i.get("adjustable") }))
            .collect();
        for (at_n, given) in given_items.iter().enumerate() {
            if given.get("priceId").is_none() {
                return Err(invalid(format!("items.{at_n}"), "A payment link sells only its own items.").into());
            }
            let Some(at) = linked.iter().position(|i| get(i, "priceId") == get(given, "priceId")) else {
                return Err(invalid(format!("items.{at_n}.priceId"), "That item is not on this link.").into());
            };
            let one_linked = &linked[at];
            let adjustable = one_linked.get("adjustable").filter(|a| truthy(Some(a)));
            let most = adjustable.map_or_else(|| get(one_linked, "quantity").clone(), |a| get(a, "max").clone());
            let least = adjustable.map_or_else(|| get(one_linked, "quantity").clone(), |a| get(a, "min").clone());
            let quantity = numf(get(given, "quantity"));
            if quantity > numf(&most) || quantity < numf(&least) {
                let message = if adjustable.is_some() {
                    format!("Choose between {} and {}: {} is the most.", js_string(&least), js_string(&most), js_string(&most))
                } else {
                    format!("This link sells exactly {}.", js_string(get(one_linked, "quantity")))
                };
                return Err(invalid(format!("items.{at_n}.quantity"), message).into());
            }
            items[at]["quantity"] = get(given, "quantity").clone();
            if let Some(variant_id) = given.get("variantId").filter(|v| truthy(Some(v))) {
                items[at]["variantId"] = variant_id.clone();
            }
        }
    } else if let Some(cart_id) = s(&input, "cartId") {
        let mut cart = sql_one(
            db,
            "SELECT items FROM payments.carts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), cart_id.as_str()],
        )
        .await?;
        follow_items(db, &place, cart.iter_mut().collect()).await?;
        let Some(cart) = cart else { return Err(not_found().into()) };
        items = arr(&cart, "items")
            .iter()
            .map(|i| {
                json!({
                    "lineId": madops_base::ids::new_id(),
                    "priceId": get(i, "priceId"),
                    "variantId": get(i, "variantId"),
                    "quantity": get(i, "quantity"),
                    "seenMicros": get(get(i, "unitAmount"), "amountMicros"),
                    "adjustable": { "min": 0, "max": null },
                })
            })
            .collect();
    } else if !given_items.is_empty() {
        items = Vec::new();
        let picked = ctx.tenant.principal.kind == PrincipalKind::Visitor && ctx.via.is_empty();
        let adjustable = if picked { json!({ "min": 0, "max": null }) } else { Value::Null };
        for (at_n, i) in given_items.iter().enumerate() {
            items.push(if i.get("priceId").is_some() {
                json!({ "lineId": madops_base::ids::new_id(), "priceId": get(i, "priceId"), "variantId": i.get("variantId").cloned().unwrap_or(Value::Null), "quantity": get(i, "quantity"), "seenMicros": null, "adjustable": adjustable })
            } else {
                charge_item(&ctx, i, at_n)?
            });
            let agreed = get(i, "agreed");
            if !agreed.is_null() {
                own_reference(&ctx, get(agreed, "reference"), "sells at what it agreed")?;
            }
            let sold = if by_staff { i } else { agreed };
            if !sold.is_null()
                && let Some(item) = items.last_mut().filter(|i| !is_null(i, "priceId"))
            {
                item["taken"] = json!({ "name": get(sold, "name"), "amountMicros": get(get(sold, "amount"), "amountMicros"), "currency": get(get(sold, "amount"), "currency"), "tax": get(sold, "tax"), "unpaid": !by_staff });
                if !by_staff && b(get(sold, "tax"), "onTop") {
                    let (kept, tax) = (&mut item["taken"], n(get(get(sold, "tax"), "amount"), "amountMicros"));
                    kept["amountMicros"] = json!(n(kept, "amountMicros") - tax);
                    kept["taxMicros"] = json!(tax);
                    kept["agreedTax"] = kept["tax"].take();
                }
            }
        }
    } else {
        return Err(invalid("items", "A checkout needs a payment link, a cart or items.").into());
    }
    for item in &items {
        let Some(price_id) = s(item, "priceId").filter(|_| is_null(item, "taken")) else { continue };
        if !sells(selling_price(db, &place, &price_id).await?) {
            return Err(not_found().into());
        }
    }
    let mut upsell = now_sold(db, &place, unique(strings(&input, "upsell"))).await?;
    if !upsell.is_empty() && ctx.tenant.principal.kind == PrincipalKind::Visitor && ctx.via.is_empty() {
        return Err(ToolError::new(ErrorCode::Forbidden, "Only the seller offers upsells on a checkout.").into());
    }
    for (at_n, price_id) in upsell.iter().enumerate() {
        if !sells(selling_price(db, &place, price_id).await?) {
            return Err(invalid(format!("upsell.{at_n}"), "That price is not for sale.").into());
        }
    }
    let reference = input.get("reference");
    if let Some(reference) = reference {
        own_reference(&ctx, reference, "starts a checkout for what it sells")?;
    }
    if input.get("shipping").is_some() && reference.is_none() {
        return Err(invalid("shipping", "Only a checkout another module starts for what it sells says whether it ships.").into());
    }
    if input.get("delivery").is_some() && reference.is_none() {
        return Err(invalid("delivery", "Only a checkout another module starts for what it sells hands over the delivery its form asked for.").into());
    }
    let own = items.iter().any(|i| i.get("charge").is_some()) || reference.is_some();
    if input.get("returnUrl").is_some() && !own {
        return Err(invalid("returnUrl", "Only a checkout another module starts for what it sells says where its pay page returns.").into());
    }
    let bearer = new_bearer_uuid();
    let terms = offer_terms(&ctx, items.iter(), true, Some(&bearer)).await?;
    if s(&input, "linkToken").is_none() {
        on_sale(&ctx, &terms)?;
    }
    let return_url = s(&terms, "url").or_else(|| s(&input, "returnUrl"));
    for price_id in strings(&terms, "upsell").into_iter().filter(|_| rest_on_card(&items).is_none()) {
        if !upsell.contains(&price_id) && sells(selling_price(db, &place, &price_id).await?) {
            upsell.push(price_id);
        }
    }
    if own && !by_staff {
        let named = match s(&input, "paymentAccountId") {
            Some(id) if !is_own_account(db, &place, &id).await? => None,
            named => named,
        };
        let chosen = match &named {
            None => sales_account(db, &place).await?,
            Some(id) => account_of(db, &ctx.tenant, id, false).await?,
        };
        let usable = chosen.filter(can_take_payments);
        account_id = payable_on(usable, if named.is_none() { "items" } else { "paymentAccountId" }, None)?.and_then(|a| s(&a, "id"));
    }
    let mut customer = input.get("customer").cloned().unwrap_or_else(|| json!({}));
    if let Some(delivery) = input.get("delivery") {
        if let Some(day) = s(delivery, "day")
            && day < place_today(db, &place, ctx.now()).await?
        {
            return Err(invalid("delivery.day", words("en", "server.form.pastDay", &[])).into());
        }
        let closed = closed_dates(&ctx, db, &place).await?;
        if let Some(day) = s(delivery, "day")
            && let Some(problem) = day_problem(&any_rate(&shipping_rates(db, &place).await?, &closed, &day), &day, &closed, Some(&day))
        {
            return Err(invalid("delivery.day", problem).into());
        }
        handed_over(&mut customer, delivery);
    }
    let mut named = json!({ "customer": customer, "contact_id": null, "link_id": link_id, "cart_id": get(&input, "cartId"), "items": items, "upsell_price_ids": upsell });
    if own && !(ctx.tenant.principal.kind == PrincipalKind::Visitor && gives_access(&ctx, &named).await?) {
        named["contact_id"] = get(&input, "contactId").clone();
    }
    let buyer = who_buys(&ctx, &place, &named).await?;
    take_referenced(&ctx, &place, std::slice::from_ref(&buyer.contact_id), &[]).await?;
    if buyer.contact_id.is_some() && who_buys(&ctx, &place, &named).await?.contact_id != buyer.contact_id {
        return Err(gave_way());
    }
    let (email, contact_id) = (buyer.email.clone(), buyer.contact_id.clone());
    if let (Some(token), Some(mark)) = (s(&input, "linkToken"), s(&input, "linkMark"))
        && let Some(contact) = sent_to(&deps, &token, &mark)?
    {
        customer["sentTo"] = json!(contact);
    }
    if email_given(&ctx, &place, email.as_deref(), contact_id.as_deref()).await? {
        customer["emailGiven"] = json!(true);
    }
    let address = customer.get("address").filter(|a| !a.is_null()).cloned();
    let ask = QuoteAsk {
        row: &named,
        coupon_code: s(&input, "couponCode"),
        stored: false,
        customer: buyer,
        address,
        shipping_rate_id: None,
        pickup: false,
        lock_stock: false,
        lock_coupon: false,
        now: ctx.now(),
        deps: &deps,
        payment_account_id: account_id.clone(),
        terms,
    };
    let q = quote(db, &place, &items, &ask).await?;
    let source = came_from(&ctx, input.get("cameFrom")).await?;
    let expires = crate::util::ms_of(&page_expiry(db).await?);
    let id = add_public_token(db, &NewPublicToken { kind: "payments.checkout".into(), value: Some(bearer), expires_at: expires, plain: false }).await?;
    db.query(
        "INSERT INTO payments.checkouts (sub_account_id, account_id, id, status, email, phone, contact_id, customer, items, coupon_code, link_id, cart_id, payment_account_id,
           shown_total_micros, reference, ships, upsell_price_ids, return_url, source, created_at)
         VALUES ($1, $2, $3, 'open', $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18::jsonb, clock_timestamp())",
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            id.as_str(),
            email,
            typed_phone(db, &place, &customer).await?,
            contact_id,
            stringify(&customer),
            stringify(&Value::Array(items.clone())),
            s(&input, "couponCode"),
            link_id,
            s(&input, "cartId"),
            account_id,
            q.before_delivery(),
            reference.map(stringify),
            input.get("shipping") != Some(&Value::Bool(false)),
            ids(&upsell),
            return_url,
            source
        ],
    )
    .await?;
    log_row(&ctx, "checkout", &row_place(&place), &id, None).await?;
    let Some(row) = checkout_row(db, &place, &id, false).await? else { return Err(not_found().into()) };
    let mut out = checkout_out(&ctx, &deps, &place, &row, &page_links(&deps, &place).await?, Some(&q.shown()), &json!({})).await?;
    out["asksOnPage"] = json!(q.unchosen() || needs_shipping(db, &place, &row, &q.currency, q.ships).await?);
    out["expiresAt"] = json!(expires.map(iso_ms));
    Ok(out)
}

struct Renewing {
    id: String,
    price_id: String,
    product_id: String,
    quantity: Value,
    unit_micros: i64,
    coupon_off: Option<i64>,
    interval: String,
    every: i64,
    payments: Option<i64>,
    opens: Option<i64>,
    starts: Option<i64>,
}

fn renewing(q: &Quote) -> Vec<Renewing> {
    let amount_off = q.coupon.as_ref().is_some_and(|c| !is_null(c, "amount_off_micros"));
    let mut recurring = Vec::new();
    for (i, (line, meta)) in q.lines.iter().zip(&q.meta).enumerate() {
        let (Some((interval, every)), Some(price_id)) = (&meta.recurring, filled(line, "priceId")) else { continue };
        recurring.push(Renewing {
            id: madops_base::ids::new_id(),
            price_id,
            product_id: meta.product_id.clone(),
            quantity: get(line, "quantity").clone(),
            unit_micros: n(line, "unitMicros"),
            coupon_off: amount_off.then(|| q.off.get(i).copied().unwrap_or(0)),
            interval: interval.clone(),
            every: *every,
            payments: opt_i64(get(line, "recurring"), "payments"),
            opens: ms_of(get(get(line, "opens"), "at")),
            starts: ms_of(get(get(line, "trial"), "startsAt")),
        });
    }
    recurring
}

#[allow(clippy::too_many_arguments)]
async fn start_subscriptions(
    ctx: &Ctx,
    place: &Place,
    q: &Quote,
    recurring: &[Renewing],
    contact_id: Option<&str>,
    account: Option<&Value>,
    card_id: Option<&str>,
    checkout_id: &str,
) -> Result<(), Error> {
    let db = db_of(ctx)?;
    for sub in recurring {
        let anchor = sub.starts.or(sub.opens).unwrap_or_else(|| ctx.now());
        let period_end = sub.starts.unwrap_or_else(|| period_after(anchor, Some(&sub.interval), Some(sub.every)));
        let terms = json!({ "priceId": sub.price_id, "currency": q.currency, "interval": sub.interval, "every": sub.every, "payments": sub.payments });
        let basis = start_basis(db, place, &q.book, contact_id, &sub.product_id, &q.currency, Some(&q.buyer)).await?;
        db.query(
            "INSERT INTO payments.subscriptions (sub_account_id, account_id, id, contact_id, price_id, quantity, status, payment_account_id, current_period_end, period_anchor, coupon_code, checkout_id, tax_basis, unit_amount_micros, coupon_off_micros, coupon_from, starts_at, payment_method_id, terms, created_at)
           VALUES ($1, $2, $3, $4, $5, $6, 'active', $7, $8, $9, $10, $11, $12::jsonb, $13, $14, $15, $16, $17, $18::jsonb, clock_timestamp())",
            params![
                place.sub_account_id.as_str(),
                place.account_id.as_str(),
                sub.id.as_str(),
                contact_id,
                sub.price_id.as_str(),
                &sub.quantity,
                account.and_then(|a| s(a, "id")),
                iso_ms(period_end),
                iso_ms(anchor),
                q.coupon_code.clone(),
                checkout_id,
                stringify(&serde_json::to_value(&basis)?),
                sub.unit_micros,
                sub.coupon_off,
                i64::from(sub.starts.is_some()),
                sub.starts.map(iso_ms),
                card_id,
                stringify(&terms)
            ],
        )
        .await?;
        log_row(ctx, "subscription", &row_place(place), &sub.id, None).await?;
        keep_renewal(ctx, &sub.id, period_end).await?;
        if let Some(ends) = sub.starts {
            queue_trial_reminder(ctx, &sub.id, ends).await?;
        }
    }
    Ok(())
}

fn waits_payment(row: &Value) -> bool {
    s(row, "shown_status").as_deref() == Some("awaiting-payment")
}

fn is_closed(row: &Value) -> bool {
    st(row, "status") == "closed" || !is_null(row, "given_away_at")
}

fn paid_status(row: &Value) -> bool {
    matches!(st(row, "status").as_str(), "paid" | "recovered")
}

async fn keep_typed(ctx: &Ctx, place: &Place, contact_id: &str, customer: &Value) -> Result<(), Error> {
    if ctx.tenant.principal.kind != PrincipalKind::Visitor {
        return Ok(());
    }
    let held = standard_values(db_of(ctx)?, place, "contact", &[contact_id.to_owned()], &["address".to_owned(), "email".to_owned()], false).await?;
    let Some(held) = held.get(contact_id) else { return Ok(()) };
    let mut fill = Map::new();
    if let Some(email) = typed_email(customer).filter(|_| held.get("email").and_then(Value::as_str).is_none_or(str::is_empty)) {
        fill.insert("email".into(), json!(email));
    }
    let address = get(customer, "address");
    if arr(address, "lines").iter().any(|l| l.as_str().is_some_and(|l| !trim(l).is_empty())) && !held.get("address").is_some_and(Value::is_object) {
        fill.insert("address".into(), address.clone());
        fill.extend(filled(address, "city").map(|city| ("city".to_owned(), json!(city))));
    }
    if fill.is_empty() {
        return Ok(());
    }
    fill.extend([("contactId".to_owned(), json!(contact_id)), ("fillBlankName".to_owned(), json!(true))]);
    let _ = ctx.tools().call("contacts.upsert", Value::Object(fill)).await?;
    Ok(())
}

const CODES_TRIED: &str = "payments.checkout-code";

fn codes_tried() -> AttemptLimit {
    define_attempt_limit(
        CODES_TRIED,
        "place",
        AttemptRule { slow_after: None, pause_after: 10, pause_ms: 15 * 60_000, quiet_ms: 60 * 60_000 },
        "refuse",
        "give-back",
        "Too many codes were tried. Try again in a few minutes, or pay without one.",
    )
}

fn tried_from(ctx: &Ctx) -> &str {
    ctx.client_address.as_deref().filter(|a| !a.is_empty()).unwrap_or("no address")
}

async fn code_tried(ctx: &Ctx) -> Result<(), Error> {
    if ctx.tenant.principal.kind == PrincipalKind::Visitor {
        ctx.services.count_attempt(CODES_TRIED, tried_from(ctx)).await?;
    }
    Ok(())
}

async fn code_held(ctx: &Ctx) -> Result<(), Error> {
    if ctx.tenant.principal.kind == PrincipalKind::Visitor {
        ctx.services.passed_attempt(CODES_TRIED, tried_from(ctx)).await?;
    }
    Ok(())
}

async fn gift_card_held(db: &Db, place: &Place, code: &str, lock: bool) -> Result<Option<Value>, Error> {
    sql_one(
        db,
        &format!(
            "SELECT id, balance_micros, currency FROM payments.gift_cards WHERE sub_account_id = $1 AND account_id = $2 AND code = $3 AND deleted_at IS NULL{}",
            if lock { " FOR UPDATE" } else { "" }
        ),
        params![place.sub_account_id.as_str(), place.account_id.as_str(), gift_code_typed(code)],
    )
    .await
}

async fn checkout_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let rp = row_place(&place);
    let checkout_id = st(&input, "id");
    let row = lock_under(&ctx, &place, "checkout", std::slice::from_ref(&checkout_id), || checkout_row(db, &place, &checkout_id, true), &[], &[]).await?;
    let Some(row) = row else { return Err(not_found().into()) };
    if waits_payment(&row) || paid_status(&row) {
        return Err(invalid("id", "This checkout has placed its order already.").into());
    }
    if is_closed(&row) {
        return Err(invalid("id", CLOSED).into());
    }
    let mut items = arr(&row, "items").to_vec();
    for (at_n, given) in arr(&input, "items").iter().enumerate() {
        let Some(item) = items.iter_mut().find(|i| get(i, "lineId") == get(given, "lineId")) else {
            return Err(invalid(format!("items.{at_n}.lineId"), "That item is not in this checkout.").into());
        };
        if let Some(variant_id) = given.get("variantId").filter(|v| *v != get(item, "variantId")) {
            if is_null(item, "priceId") {
                return Err(invalid(format!("items.{at_n}.variantId"), "This item comes in one kind only.").into());
            }
            item["variantId"] = variant_id.clone();
            item["seenMicros"] = Value::Null;
        }
        if let Some(quantity) = given.get("quantity").filter(|q| *q != get(item, "quantity")) {
            let adjustable = get(item, "adjustable");
            if adjustable.is_null() {
                return Err(invalid(format!("items.{at_n}.quantity"), "The quantity of this item is fixed.").into());
            }
            let least = n(adjustable, "min");
            if numf(quantity) < least as f64 {
                return Err(invalid(format!("items.{at_n}.quantity"), format!("Take at least {least}.")).into());
            }
            if !is_null(adjustable, "max") && numf(quantity) > numf(get(adjustable, "max")) {
                return Err(invalid(format!("items.{at_n}.quantity"), format!("Take at most {}.", js_string(get(adjustable, "max")))).into());
            }
            item["quantity"] = quantity.clone();
        }
    }
    items.retain(|i| n(i, "quantity") > 0);
    if items.is_empty() {
        return Err(invalid("items", "Keep at least one item.").into());
    }
    let mut customer = get(&row, "customer").clone();
    let (mut email, mut phone) = (s(&row, "email"), s(&row, "phone"));
    let said: Vec<(&str, String)> = ["email", "phone", "firstName", "lastName"].into_iter().filter_map(|key| Some((key, trim(&s(&input, key)?).to_owned()))).collect();
    if payer_says(&row) && said.iter().any(|(key, value)| s(&customer, key).unwrap_or_default() != *value) {
        customer["typed"] = json!(true);
        for (key, value) in said {
            customer[key] = json!(value);
        }
        email = typed_email(&customer);
        customer["emailGiven"] = json!(email.is_some());
        phone = typed_phone(db, &place, &customer).await?;
    }
    let typed = s(&input, "code").map(|c| trim(&c).to_owned()).filter(|c| !c.is_empty());
    let held = match &typed {
        Some(code) => {
            code_tried(&ctx).await?;
            gift_card_held(db, &place, code, false).await?
        }
        None => None,
    };
    let coupon_code = match input.get("code") {
        Some(_) if held.is_none() => typed.clone(),
        _ => s(&row, "coupon_code"),
    };
    let buyer = who_buys(&ctx, &place, &merged(&row, &json!({ "customer": customer, "email": email }))).await?;
    let newly = typed.is_some() && held.is_none();
    if newly {
        coupon_for(db, &place, typed.as_deref(), false, Some(&buyer), Some("code"), ctx.now()).await?;
    }
    let ask = QuoteAsk {
        row: &row,
        coupon_code,
        stored: !newly,
        customer: buyer,
        address: get(&customer, "address").is_object().then(|| get(&customer, "address").clone()),
        shipping_rate_id: None,
        pickup: false,
        lock_stock: false,
        lock_coupon: false,
        now: ctx.now(),
        deps: &deps,
        payment_account_id: s(&row, "payment_account_id"),
        terms: offer_terms(&ctx, arr(&row, "items").iter(), false, None).await?,
    };
    if typed.is_some() {
        code_held(&ctx).await?;
    }
    let q = quote(db, &place, &items, &ask).await?;
    for item in items.iter_mut().filter(|_| input.get("items").is_some()) {
        if let Some(sold) = q.items.iter().find(|i| get(i, "lineId") == get(item, "lineId")) {
            item["quantity"] = get(sold, "quantity").clone();
        }
    }
    if newly && q.off.iter().all(|off| *off == 0) && q.lines.iter().any(|l| n(l, "unitMicros") > 0) {
        return Err(invalid("code", format!("The code {} takes nothing off this order.", typed.unwrap_or_default())).into());
    }
    let gift_card = match &held {
        Some(g) if st(g, "currency") != q.currency => return Err(invalid("code", format!("That gift card is in {}, and this order is in {}.", st(g, "currency"), q.currency)).into()),
        Some(g) if n(g, "balance_micros") <= 0 => return Err(invalid("code", "Nothing is left on that gift card.").into()),
        Some(_) if q.total <= card_lines_micros(&q.lines) => return Err(invalid("code", NOT_BY_GIFT_CARD).into()),
        Some(g) => json!({ "balance": money(n(g, "balance_micros"), &q.currency) }),
        None => Value::Null,
    };
    let row_id = st(&row, "id");
    let links = page_links(&deps, &place).await?;
    if same_value(&Value::Array(items.clone()), get(&row, "items")) && same_value(&customer, get(&row, "customer")) && q.coupon_code == s(&row, "coupon_code") {
        return Ok(kept(&ctx, json!({ "checkout": checkout_out(&ctx, &deps, &place, &row, &links, Some(&q.shown()), &json!({})).await?, "giftCard": gift_card })));
    }
    let before = snap(db, "checkout", &rp, &row_id, false).await?;
    db.query(
        "UPDATE payments.checkouts SET items = $4, customer = $5, coupon_code = $6, shown_total_micros = $7, email = $8, phone = $9, version = version + 1,
           created_at = CASE WHEN email IS NULL AND phone IS NULL AND coalesce($8, $9) IS NOT NULL THEN clock_timestamp() ELSE created_at END
         WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), row_id.as_str(), stringify(&Value::Array(items)), stringify(&customer), q.coupon_code.clone(), q.total, email, phone],
    )
    .await?;
    log_row(&ctx, "checkout", &rp, &row_id, before.as_ref()).await?;
    let Some(after) = checkout_row(db, &place, &row_id, false).await? else { return Err(not_found().into()) };
    Ok(json!({ "checkout": checkout_out(&ctx, &deps, &place, &after, &links, Some(&q.shown()), &json!({})).await?, "giftCard": gift_card }))
}

async fn checkout_complete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    checkout_finish(input, ctx, false).await
}

pub async fn checkout_finish(input: Value, ctx: Ctx, by_staff: bool) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let rp = row_place(&place);
    let checkout_id = st(&input, "id");
    let Some(peek) = checkout_row(db, &place, &checkout_id, false).await? else { return Err(not_found().into()) };
    let pays = !waits_payment(&peek) && !paid_status(&peek);
    let empty = json!({});
    let asks = pays && (is_null(&peek, "contact_id") || payer_says(&peek));
    let access = asks && gives_access(&ctx, &peek).await?;
    let found = if asks { Some(buyer_contact(&ctx, &place, &merged(get(&peek, "customer"), input.get("customer").unwrap_or(&empty)), get(&peek, "source"), access).await?) } else { None };
    let buyer = found.as_ref().and_then(|f| f.id.clone());
    if pays
        && let Some(contact_id) = buyer.clone().or_else(|| s(&peek, "contact_id"))
        && !b(&input, "pickup")
        && !told_by_form(&peek)
    {
        keep_typed(&ctx, &place, &contact_id, &merged(get(&peek, "customer"), input.get("customer").unwrap_or(&empty))).await?;
    }
    let peek_order = if waits_payment(&peek) { s(&peek, "order_id") } else { None };
    let payer = s(&peek, "contact_id").or_else(|| buyer.clone()).filter(|_| pays);
    let (waiting, row) = retake_under(
        &ctx,
        &place,
        "checkout",
        std::slice::from_ref(&checkout_id),
        || async {
            let waiting = match &peek_order {
                Some(order_id) => order_waiting(db, &place, order_id).await?,
                None => None,
            };
            Ok::<_, Error>((waiting, checkout_row(db, &place, &checkout_id, true).await?))
        },
        || async {
            let named = report_takes(&ctx, std::slice::from_ref(&peek)).await?;
            let changes = named.changes.into_iter().chain(payer.clone()).collect();
            Ok::<_, Error>(Named { also: named.records.into_iter().map(Some).collect(), changes })
        },
    )
    .await?;
    let Some(row) = row else { return Err(not_found().into()) };
    let row_id = st(&row, "id");
    if waits_payment(&row) && is_null(&row, "given_away_at") {
        let Some(waiting) = waiting.filter(|w| !is_null(w, "payment")) else {
            return Err(invalid("id", "This checkout changed while it was being paid. Open its page again.").into());
        };
        if get(&row, "order_id") != get(get(&waiting, "order"), "id") || get(&row, "payment_id") != get(get(&waiting, "payment"), "id") {
            return Err(invalid("id", "This checkout changed while it was being paid. Open its page again.").into());
        }
        return pay_later(&ctx, &deps, &place, &row, get(&waiting, "order"), get(&waiting, "payment"), &input).await;
    }
    if paid_status(&row) {
        return Err(invalid("id", "This checkout is already paid.").into());
    }
    if is_closed(&row) {
        return Err(invalid("id", CLOSED).into());
    }
    if !pays || get(&row, "contact_id") != get(&peek, "contact_id") || !same_value(get(&row, "customer"), get(&peek, "customer")) {
        return Err(gave_way());
    }
    if let Some(buyer) = &buyer
        && !still_live(db, &place, buyer).await?
    {
        return Err(gave_way());
    }
    let terms = offer_terms(&ctx, arr(&row, "items").iter(), true, None).await?;
    on_sale(&ctx, &terms)?;
    let made = found.as_ref().filter(|f| f.made).map_or_else(|| json!({}), |f| json!({ "made": f.id }));
    let told = merged(get(&row, "customer"), &made);
    let mut customer = merged(&told, input.get("customer").unwrap_or(&empty));
    if let Some(email) = typed_email(get(&input, "customer")) {
        let who = buyer.clone().or_else(|| s(&row, "contact_id"));
        customer["emailGiven"] = json!(email_given(&ctx, &place, Some(&email), who.as_deref()).await?);
        if let Some(customer) = customer.as_object_mut() {
            customer.shift_remove("mailTo");
        }
    }
    let guests = !access && settings_of(db, &place, false).await?.get("guest_checkout").and_then(Value::as_bool).unwrap_or(true);
    let refused = found.and_then(|f| f.refused);
    if !guests && is_null(&row, "contact_id") && (buyer.is_none() || refused.is_some()) {
        return Err(invalid("customer", refused.unwrap_or_else(|| "Give an email or a phone number to order.".to_owned())).into());
    }
    let mut paying = who_buys(&ctx, &place, &merged(&row, &json!({ "customer": customer, "email": typed_email(&customer).or_else(|| s(&row, "email")) }))).await?;
    paying.contact_id = buyer.clone().or(paying.contact_id);
    let payer_email = paying.email.clone();
    let address = customer.get("address").filter(|a| !a.is_null()).cloned();
    let mut pickup = b(&input, "pickup");
    let shipping_rate_id = s(&input, "shippingRateId");
    let ask = QuoteAsk {
        row: &row,
        coupon_code: s(&row, "coupon_code"),
        stored: true,
        customer: paying,
        address: address.clone(),
        shipping_rate_id: shipping_rate_id.clone(),
        pickup,
        lock_stock: true,
        lock_coupon: true,
        now: ctx.now(),
        deps: &deps,
        payment_account_id: s(&row, "payment_account_id"),
        terms,
    };
    let mut q = quote(db, &place, arr(&row, "items"), &ask).await?;
    if let Some(id) = s(&input, "countsCoupon") {
        q.coupon = sql_one(db, "SELECT * FROM payments.coupons WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", params![place.sub_account_id.as_str(), place.account_id.as_str(), id]).await?;
        q.coupon_code = q.coupon.as_ref().and_then(|c| s(c, "code"));
    }
    let seen_total = match input.get("confirmTotal").filter(|c| truthy(Some(c))) {
        Some(confirm) => numf(get(confirm, "amountMicros")) == q.total as f64,
        None => !is_null(&row, "shown_total_micros") && n(&row, "shown_total_micros") == q.before_delivery(),
    };
    let main_gone = !is_null(&row, "reference") && arr(&row, "items").first().map(|i| get(i, "lineId")) != q.lines.first().map(|l| get(l, "id"));
    let same = |i: &Value, line: &Value| get(i, "lineId") == get(line, "id") && n(i, "quantity") == n(line, "quantity");
    let unseen = match input.get("confirmItems").and_then(Value::as_array) {
        Some(seen) => seen.len() != q.lines.len() || !q.lines.iter().all(|l| seen.iter().any(|i| same(i, l))),
        None => !q.lines.iter().all(|l| arr(&row, "items").iter().any(|i| same(i, l))),
    };
    if let Some(sold_out) = q.gone().filter(|_| q.unchosen() || q.lines.is_empty() || !seen_total || main_gone || unseen) {
        let told = st(sold_out, "message");
        return Err(invalid("items", if q.lines.is_empty() { told } else { format!("{told} Check the order again before paying.") }).into());
    }
    if q.lines.is_empty() {
        return Err(invalid("items", "Nothing is left to buy.").into());
    }
    if unseen {
        return Err(invalid("items", "The order changed. Check it again before paying.").into());
    }
    if let Some(address) = address.as_ref().filter(|_| !told_by_form(&row))
        && b(&row, "ships")
        && q.ships
        && !truthy(input.get("pickup"))
        && input.get("shippingRateId").is_none()
    {
        let ships = q.options.iter().filter(|r| st(r, "kind") != "pickup").count();
        let message = if ships > 0 {
            "Choose how to ship the order.".to_owned()
        } else {
            format!("We do not ship to {}; choose pickup if it is offered.", address.get("country").map_or_else(|| "undefined".to_owned(), js_string))
        };
        return Err(invalid("shippingRateId", message).into());
    }
    if needs_shipping(db, &place, &row, &q.currency, q.ships).await? {
        if pickup && !q.options.iter().any(|r| st(r, "kind") == "pickup") {
            return Err(invalid("pickup", "Pickup is not offered here: choose how to ship the order.").into());
        }
        if !pickup && !q.options.iter().any(|r| shipping_rate_id.as_deref() == Some(st(r, "id").as_str()) && st(r, "kind") != "pickup") {
            return Err(invalid("shippingRateId", "Choose how to ship the order, or pickup where it is offered.").into());
        }
        let addressed = address.as_ref().is_some_and(|a| arr(a, "lines").iter().any(|l| !trim(l.as_str().unwrap_or("")).is_empty()) && !trim(&st(a, "city")).is_empty());
        if !pickup && !addressed {
            return Err(invalid("customer", "Give the address to ship the order to.").into());
        }
        let (zone, closed) = (place_zone(db, &place).await?, closed_dates(&ctx, db, &place).await?);
        let told = s(get(&customer, "delivery"), "day");
        let day = s(&input, "deliveryDay").or_else(|| told.clone());
        if let Some(rate) = q.options.iter().find(|r| !pickup && shipping_rate_id.as_deref() == Some(st(r, "id").as_str()))
            && let Some(first) = first_day(rate, ctx.now(), &zone, &closed, told.as_deref())
        {
            if let Some(problem) = day_problem(rate, &first, &closed, day.as_deref()) {
                return Err(invalid("deliveryDay", problem).into());
            }
            customer["delivery"] = merged(get(&customer, "delivery"), &json!({ "day": day }));
        }
    } else if address.is_none() && goes_out(&row, q.ships) && q.options.iter().any(|r| st(r, "kind") == "pickup") {
        pickup = true;
    }
    q.confirmed(&input, (!is_null(&row, "shown_total_micros")).then(|| n(&row, "shown_total_micros")))?;
    if b(&row, "repriced") && (is_null(&input, "confirmTotal") || (is_null(&input, "confirmAgreement") && q.meta.iter().any(|m| m.recurring.is_some()))) {
        return Err(invalid("confirmTotal", "A price changed since the checkout started. Open it again and confirm the total, and what renews, to pay.").into());
    }
    if q.meta.iter().any(|m| m.gift_card) && (!by_staff || payer_email.is_some()) {
        customer["gifts"] = gifts_given(&ctx, &place, &input, &q.lines, payer_email.as_deref()).await?;
    }
    let mut account = match filled(&row, "payment_account_id") {
        Some(id) => account_of(db, &ctx.tenant, &id, false).await?,
        None => sales_account(db, &place).await?,
    };
    if account.as_ref().is_some_and(|a| !can_take_payments(a)) {
        account = None;
    }
    let card = s(&input, "card");
    let method = s(&input, "method");
    let mut gift_card: Option<String> = None;
    let mut from_gift = 0;
    if let Some(code) = filled(&input, "giftCardCode") {
        code_tried(&ctx).await?;
        let Some(g) = gift_card_held(db, &place, &code, true).await?.filter(|g| st(g, "currency") == q.currency) else {
            return Err(invalid("giftCardCode", "That gift card code is not valid here.").into());
        };
        code_held(&ctx).await?;
        let balance = n(&g, "balance_micros");
        gift_card = s(&g, "id");
        let payable = q.total - card_lines_micros(&q.lines);
        if payable <= 0 {
            return Err(invalid("giftCardCode", NOT_BY_GIFT_CARD).into());
        }
        from_gift = balance.min(payable);
        if let Some(confirm) = input.get("confirmGiftCard").filter(|c| truthy(Some(c)))
            && numf(get(confirm, "amountMicros")) != from_gift as f64
        {
            return Err(invalid("giftCardCode", format!("The gift card now pays {}. Check what is left to pay.", format(from_gift, &q.currency))).into());
        }
        if from_gift < q.total && !card.as_deref().is_some_and(|c| !c.is_empty()) && method.is_none() {
            if from_gift == payable {
                return Err(invalid("giftCardCode", format!("{NOT_BY_GIFT_CARD} Pay the other {} another way.", format(q.total - payable, &q.currency))).into());
            }
            return Err(invalid("giftCardCode", format!("The gift card has {} left, not enough for {}: pay the rest another way.", format(balance, &q.currency), format(q.total, &q.currency))).into());
        }
    }
    let rest = q.total - from_gift;
    let by_hand = method.clone().filter(|_| rest > 0);
    let upsells_offered = !arr(&row, "upsell_price_ids").is_empty();
    if let Some(by_hand) = &by_hand {
        if card.is_some() {
            return Err(invalid("method", "Pay by card or by a manual method, not both.").into());
        }
        if (ctx.tenant.principal.kind == PrincipalKind::Visitor && pays_now(&row)) || (!by_staff && !offered_manual_methods(db, &place).await?.iter().any(|m| st(m, "method") == *by_hand)) {
            return Err(invalid("method", "This way to pay is not offered here.").into());
        }
        if q.meta.iter().any(|m| m.recurring.is_some()) {
            return Err(invalid("method", "A card is needed for this checkout: it sells something that renews.").into());
        }
    } else {
        let needs_card = rest > 0 || !q.trials().is_empty();
        if needs_card && account.is_none() {
            return Err(invalid("card", "This store cannot take card payments yet.").into());
        }
        if needs_card && !card.as_deref().is_some_and(|c| !c.is_empty()) {
            return Err(invalid("card", "Enter a card in the payment form.").into());
        }
    }
    let fee = match &account {
        Some(account) if by_hand.is_none() && payer_on_page(&ctx) => payer_fee(account, rest, &q.currency, "card"),
        _ => 0,
    };
    confirmed_fee(fee, &q.currency, input.get("confirmFee"))?;
    let contact_id = buyer.clone().or_else(|| s(&row, "contact_id"));
    if !matches!(get(&customer, "emailGiven"), Value::Null | Value::Bool(false)) {
        let kept = holds_email(db, &place, contact_id.as_deref(), payer_email.as_deref().unwrap_or_default()).await?;
        customer["emailGiven"] = if kept { json!(ON_CONTACT) } else { json!(true) };
    }
    if contact_id.is_none() && q.meta.iter().any(|m| m.recurring.is_some()) {
        let refused = refused.unwrap_or_else(|| "Give an email or a phone number: this checkout sells something that renews.".to_owned());
        return Err(invalid("customer", refused).into());
    }
    let order_id = madops_base::ids::new_id();
    let mut recurring = if contact_id.is_some() && account.is_some() { renewing(&q) } else { Vec::new() };
    let mut card_link_id: Option<String> = None;
    let mut keep_card: Option<KeepCard> = None;
    let keeps_with_charge = match (&account, &card) {
        (Some(account), Some(_)) if rest > 0 => provider_of(&deps, &st(account, "provider")).await?.charge_keeps_card() == Some(true),
        _ => false,
    };
    let mut checks: Vec<Value> = Vec::new();
    let sold = if recurring.is_empty() { &[] } else { q.lines.as_slice() };
    let mut only_for = rest_on_card(arr(&row, "items")).filter(|_| recurring.is_empty() && !upsells_offered);
    if let Some(said) = s(&input, "confirmAgreement") {
        let days = |said: String, (was, line): (&Value, &Value)| said.replace(&st(was, "paysFrom"), &st(get(line, "trial"), "paysFrom"));
        let said = arr(&input, "confirmTrials").iter().zip(q.trials()).fold(said, days);
        let now = renewals(sold, &q.currency, |l| payments_on_page(l, &q.currency)).join(" and ");
        let rest = said.split_once(" may charge this card ").and_then(|(_, said)| said.strip_prefix(now.as_str()));
        if !now.is_empty() && !rest.is_some_and(|rest| rest == "." || rest.starts_with(", and ")) {
            return Err(invalid("confirmAgreement", "How this renews changed since the page was opened. Check it again before paying.").into());
        }
    }
    let mut agreement = card_agreement(&business_name(db, &place).await?, &renewals(sold, &q.currency, |l| payments_words("en", l, &q.currency, q.country.as_deref())), upsells_offered, only_for.as_ref());
    if only_for.is_some() && !(payer_on_page(&ctx) && s(&input, "confirmAgreement") == agreement) {
        (only_for, agreement) = (None, None);
    }
    let kept = match s(&row, "card_link_id").filter(|_| b(&input, "checked")) {
        Some(id) => {
            sql_one(
                db,
                "SELECT id, provider_setup_id AS \"setupId\", subscription_id, card_id, contact_id, payment_account_id, agreement_text FROM payments.card_links
                  WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE",
                params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str()],
            )
            .await?
        }
        None => None,
    };
    let kept = kept.filter(|k| s(k, "contact_id") == contact_id && s(k, "payment_account_id") == account.as_ref().and_then(|a| s(a, "id")) && s(k, "agreement_text") == agreement);
    if let (Some(first), Some(id)) = (recurring.first_mut(), kept.as_ref().and_then(|k| s(k, "subscription_id"))) {
        first.id = id;
    }
    let subscription_id = recurring.first().map(|r| r.id.clone());
    let card_id = kept.as_ref().and_then(|k| s(k, "card_id"));
    if let (Some(agreement), Some(contact), Some(account), Some(card)) = (&agreement, contact_id.as_deref().filter(|c| !c.is_empty()), &account, &card) {
        let link = match kept {
            Some(kept) => kept,
            None => {
                make_card_link(
                    &ctx,
                    &deps,
                    &place,
                    CardLinkAsked { contact_id: contact, account, agreement: Some(agreement.as_str()), subscription: subscription_id.as_deref().map(|id| (id, "card")), agreed: true, only_for: only_for.clone() },
                )
                .await?
            }
        };
        card_link_id = s(&link, "id");
        if keeps_with_charge {
            keep_card = Some(KeepCard { setup_id: st(&link, "setupId") });
        } else if let Some(check) = confirm_card_setup(&deps, account, &st(&link, "setupId"), card, "card").await?.check {
            let before = snap(db, "checkout", &rp, &row_id, false).await?;
            db.query(
                "UPDATE payments.checkouts SET card_link_id = $4, customer = $5, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                params![place.sub_account_id.as_str(), place.account_id.as_str(), row_id.as_str(), card_link_id, stringify(&told)],
            )
            .await?;
            log_row(&ctx, "checkout", &rp, &row_id, before.as_ref()).await?;
            return Ok(json!({
                "checkout": checkout_out(&ctx, &deps, &place, &row, &page_links(&deps, &place).await?, Some(&q.shown()), &json!({})).await?,
                "order": null,
                "payment": null,
                "checks": [{ "url": check.url }],
            }));
        }
    }
    let mut payment: Option<Value> = None;
    if let Some(by_hand) = &by_hand {
        let waiting = record(
            &ctx,
            &place,
            RecordInput {
                provider_payment_id: None,
                payment_account_id: None,
                amount_micros: rest,
                currency: q.currency.clone(),
                method: by_hand.clone(),
                status: "processing".into(),
                contact_id: contact_id.clone(),
                invoice_id: None,
                order_id: Some(order_id.clone()),
                subscription_id: None,
                checkout_id: Some(row_id.clone()),
                note: None,
                ..RecordInput::default()
            },
        )
        .await?;
        payment = Some(merged(&waiting, &json!({ "check": null, "held": false })));
        if !by_staff {
            let settings = settings_of(db, &place, false).await?;
            keep_release(&ctx, &order_id, release_at(get(&waiting, "created_at"), release_days_in(&settings))).await?;
        }
    } else if rest > 0
        && let Some(account) = &account
    {
        let mut asked = ChargeInput::new(&place, account);
        asked.amount_micros = rest + fee;
        asked.fee_micros = fee;
        asked.currency = q.currency.clone();
        asked.method = "card".into();
        asked.card = card.clone();
        asked.keep_card = keep_card;
        asked.contact_id = contact_id.clone();
        asked.customer = contact_id.clone().unwrap_or_else(|| row_id.clone());
        asked.description = format!("Order from checkout {row_id}");
        asked.order_id = Some(order_id.clone());
        asked.subscription_id = subscription_id.clone();
        asked.checkout_id = Some(row_id.clone());
        asked.path = "card".into();
        let charged_now = charge(&ctx, &deps, &asked).await?;
        if !is_null(&charged_now, "check") {
            checks.push(get(&charged_now, "check").clone());
        }
        payment = Some(charged_now);
    }
    let mut paid_by: Vec<String> = payment.iter().map(|p| st(p, "id")).collect();
    if let Some(gift_id) = gift_card.as_deref().filter(|_| from_gift > 0) {
        let before = snap(db, "gift-card", &rp, gift_id, false).await?;
        db.query(
            "UPDATE payments.gift_cards SET balance_micros = balance_micros - $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), gift_id, from_gift],
        )
        .await?;
        log_row(&ctx, "gift-card", &rp, gift_id, before.as_ref()).await?;
        let paid_by_gift = record(
            &ctx,
            &place,
            RecordInput {
                provider_payment_id: None,
                payment_account_id: None,
                amount_micros: from_gift,
                currency: q.currency.clone(),
                method: "gift-card".into(),
                status: "succeeded".into(),
                contact_id: contact_id.clone(),
                invoice_id: None,
                order_id: Some(order_id.clone()),
                subscription_id: None,
                checkout_id: Some(row_id.clone()),
                note: Some(format!("Gift card {}", masked_gift_code(&s(&input, "giftCardCode").unwrap_or_default()))),
                gift_card_id: Some(gift_id.to_owned()),
                ..RecordInput::default()
            },
        )
        .await?;
        paid_by.push(st(&paid_by_gift, "id"));
        if payment.is_none() {
            payment = Some(merged(&paid_by_gift, &json!({ "check": null, "held": false })));
        }
    }
    take_stock(&ctx, &place, &mut q.lines).await?;
    if let Some(coupon) = &q.coupon {
        let product_ids: Vec<Value> = q.lines.iter().filter(|l| get(l, "productId").is_string()).map(|l| get(l, "productId").clone()).collect();
        redeem_coupon(&ctx, &place, coupon, &json!({ "orderId": order_id, "contactId": contact_id, "productIds": product_ids, "amount": money(q.total, &q.currency) })).await?;
    }
    start_subscriptions(&ctx, &place, &q, &recurring, contact_id.as_deref(), account.as_ref(), card_id.as_deref(), &row_id).await?;
    place_order(
        &ctx,
        &place,
        PlacedOrder {
            id: &order_id,
            checkout_id: &row_id,
            contact_id: contact_id.as_deref(),
            q: &q,
            pickup,
            coupon_code: q.coupon_code.clone(),
            payment_account_id: account.as_ref().and_then(|a| s(a, "id")),
            subscription_id: subscription_id.clone(),
            source: None,
            form_id: s(get(&row, "source"), "formId"),
            paid_by,
            customer: &customer,
            bought: payment.as_ref().is_none_or(|p| !card_waits(p)),
        },
    )
    .await?;
    let rate = match &shipping_rate_id {
        Some(id) if !pickup => q.options.iter().find(|r| st(r, "id") == *id).filter(|_| q.shipping.is_some()),
        _ => q.options.iter().find(|r| pickup && st(r, "kind") == "pickup"),
    };
    if let Some(rate) = rate {
        customer["shippingRate"] = get(rate, "label").clone();
    }
    let before = snap(db, "checkout", &rp, &row_id, false).await?;
    db.query(
        "UPDATE payments.checkouts SET status = CASE WHEN status = 'abandoned' THEN 'recovered' ELSE 'paid' END, customer = $4, order_id = $5, subscription_id = $6, payment_id = $7, card_link_id = $8, items = $9, email = $10, coupon_code = $11, phone = $12, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            row_id.as_str(),
            stringify(&customer),
            order_id.as_str(),
            subscription_id.clone(),
            payment.as_ref().and_then(|p| s(p, "id")),
            card_link_id,
            stringify(&Value::Array(q.items.clone())),
            payer_email,
            q.coupon_code.clone(),
            typed_phone(db, &place, &customer).await?
        ],
    )
    .await?;
    log_row(&ctx, "checkout", &rp, &row_id, before.as_ref()).await?;
    let payment_id = payment.as_ref().and_then(|p| s(p, "id"));
    let succeeded = payment.as_ref().is_some_and(|p| st(p, "status") == "succeeded");
    if payment.is_none() || succeeded {
        order_paid(&ctx, &place, &order_id, &row_id, contact_id.as_deref(), &q.lines, q.total, &q.currency, payment_id.as_deref()).await?;
        for sub in &recurring {
            subscription_created(&ctx, &place, &sub.id).await?;
        }
        receipt(&ctx, db, &place, ReceiptAbout { kind: "order", id: &order_id }, contact_id.as_deref(), Paid::Order, q.total, &q.currency, None, Some(&deps)).await?;
    } else if by_hand.is_some() && !by_staff {
        receipt(&ctx, db, &place, ReceiptAbout { kind: ORDER_PLACED, id: &order_id }, contact_id.as_deref(), Paid::Order, q.total, &q.currency, None, None).await?;
    }
    let paid = json!({ "id": row_id, "items": q.items, "reference": get(&row, "reference"), "orderId": order_id });
    if succeeded || (by_hand.is_some() && !by_staff) {
        report_paid(&ctx, &deps, &place, &paid, payment.as_ref(), None).await?;
    } else if payment.is_none() && q.total == 0 {
        report_paid(&ctx, &deps, &place, &paid, None, Some((0, q.currency.clone()))).await?;
    }
    let after = checkout_row(db, &place, &row_id, false).await?;
    let order = order_by_id(db, &place, &order_id).await?;
    let (Some(after), Some(order)) = (after, order) else { return Err(not_found().into()) };
    Ok(json!({
        "checkout": checkout_out(&ctx, &deps, &place, &after, &page_links(&deps, &place).await?, Some(&q.shown()), &json!({})).await?,
        "order": seen_delivery(&ctx, &place, order_out(db, &place, &order).await?).await?,
        "payment": payment.as_ref().map_or(Value::Null, payment_out),
        "checks": checks,
    }))
}

async fn checkout_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let listed = checkouts_listed(&ctx, &place, s(&input, "status").as_deref(), input.get("filter")).await?;
    let shown = page_of(&listed, &input, "payments.checkouts", |c| get(c, "created_at").clone(), false, None)?;
    let mut out = Vec::new();
    let links = page_links(&deps, &place).await?;
    let terms = json!({ "terms": offer_terms(&ctx, shown.rows.iter().flat_map(|r| arr(r, "items")), false, None).await? });
    let reads = reads_contacts(&ctx, &place).await?;
    for r in &shown.rows {
        let mut one = checkout_out(&ctx, &deps, &place, r, &links, None, &terms).await?;
        one["reference"] = get(r, "reference").clone();
        if !reads {
            one["id"] = Value::Null;
            one["payUrl"] = Value::Null;
        }
        out.push(one);
    }
    Ok(json!({ "checkouts": out, "cursor": shown.cursor }))
}

async fn sees_money(ctx: &Ctx, action: RoleAction) -> Result<bool, Error> {
    Ok(!PRINCIPALS.contains(&ctx.tenant.principal.kind) || ctx.services.may_do(MODULE, RoleAction::View).await? || ctx.services.may_do(MODULE, action).await?)
}

fn to_send_only(mut order: Value) -> Value {
    for key in ["shipping", "tax", "discount", "total", "couponCode", "refundedAtProvider", "refundedAsAmount", "paymentAccountId", "subscriptionId"] {
        order[key] = Value::Null;
    }
    order["paymentIds"] = json!([]);
    order["giftCards"] = json!([]);
    if order["delivery"]["rateNow"].is_object() {
        order["delivery"]["rateNow"]["price"] = Value::Null;
    }
    for line in order["lines"].as_array_mut().into_iter().flatten() {
        for key in ["unitAmount", "total", "paid", "recurring"] {
            line[key] = Value::Null;
        }
    }
    order
}

async fn order_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let cut = cut_of(&ctx, &input, "payments.orders", &["status", "fulfilment"])?;
    let money_shown = sees_money(&ctx, RoleAction::View).await?;
    if !money_shown && let Some(at) = arr(&input, "sort").iter().position(|s| st(s, "field") == "total") {
        return Err(invalid(format!("sort.{at}.field"), "Your Role does not show what orders cost.").into());
    }
    let place = place_of(&ctx)?;
    let listed = orders_listed(&ctx, &place, &input, cut).await?;
    let paged = page_of(&listed.rows, &input, "payments.orders", |o| get(o, "createdAt").clone(), false, listed.order.as_ref())?;
    let rows = with_emails(&ctx, &place, paged.rows).await?;
    let orders: Vec<Value> = if money_shown { rows } else { rows.into_iter().map(to_send_only).collect() };
    Ok(json!({ "orders": orders, "cursor": paged.cursor }))
}

async fn order_fulfil(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let money_shown = sees_money(&ctx, RoleAction::Edit).await?;
    let order = fulfil(input, ctx).await?;
    Ok(if money_shown { order } else { to_send_only(order) })
}

async fn order_in_hand(ctx: &Ctx, place: &Place, id: &str) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let order = lock_under(
        ctx,
        place,
        "order",
        &[id.to_owned()],
        || async {
            sql_one(db, "SELECT * FROM payments.orders WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL FOR UPDATE", params![place.sub_account_id.as_str(), place.account_id.as_str(), id]).await
        },
        &[],
        &[],
    )
    .await?;
    let Some(order) = order else { return Err(not_found().into()) };
    if let Some(contact_id) = s(&order, "contact_id")
        && !seen(ctx, place, &[Some(contact_id.clone())]).await?.has(&contact_id)
    {
        return Err(not_found().into());
    }
    Ok(order)
}

async fn fulfil(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let rp = row_place(&place);
    let order = order_in_hand(&ctx, &place, &st(&input, "id")).await?;
    let sending = arr(&input, "lines");
    let tracked = input.get("tracking").filter(|t| t.is_object());
    if sending.is_empty() && tracked.is_none() {
        return Err(invalid("lines", "Say which items went out, or give their tracking number.").into());
    }
    let booked: Vec<Value> = arr(&order_out(db, &place, &order).await?, "lines").iter().filter(|l| b(l, "booking")).map(|l| get(l, "id").clone()).collect();
    let mut lines: Vec<Value> = arr(&order, "lines").to_vec();
    for (i, given) in sending.iter().enumerate() {
        let Some(line) = lines.iter_mut().find(|l| get(l, "id") == get(given, "lineId")) else {
            return Err(invalid(format!("lines.{i}.lineId"), "That line is not on this order.").into());
        };
        if booked.contains(get(line, "id")) {
            return Err(invalid(format!("lines.{i}.lineId"), "That line is a booked time: there is nothing to send.").into());
        }
        if n(given, "quantity") > left_to_send(line) {
            let quantity = n(line, "quantity");
            let gone: Vec<String> = [(n(line, "fulfilled"), "fulfilled"), (refunded_count(line), "refunded")].iter().filter(|(count, _)| *count > 0).map(|(count, how)| format!(", and {count} are {how} already")).collect();
            return Err(invalid(format!("lines.{i}.quantity"), format!("Only {quantity} {} ordered{}.", if quantity == 1 { "was" } else { "were" }, gone.join(""))).into());
        }
        let next = n(line, "fulfilled") + n(given, "quantity");
        line["fulfilled"] = json!(next);
    }
    let order_id = st(&order, "id");
    let contact = if b(&input, "notify") { contact_info(db, &place, s(&order, "contact_id").as_deref()).await? } else { None };
    let kept_tracking = get(&order, "tracking").clone();
    let mut news = !sending.is_empty();
    let mut tracking = match tracked {
        Some(t) => {
            let number = trim(&st(t, "number")).to_owned();
            let mut parcels: Vec<Value> = match arr(&kept_tracking, "all") {
                [] if kept_tracking.is_null() => Vec::new(),
                [] => vec![kept_tracking.clone()],
                every => every.to_vec(),
            };
            let is = |parcel: &Value, number: &str| same_number(&st(parcel, "number"), number);
            let instead = filled(t, "replaces");
            if instead.as_ref().is_some_and(|old| !parcels.iter().any(|p| is(p, old))) {
                return Err(invalid("tracking.replaces", "This order has no such tracking number.").into());
            }
            let told = parcels.iter().any(|p| is(p, &number) && b(p, "told"));
            news = news || !told;
            parcels.retain(|p| !is(p, &number) && instead.as_ref().is_none_or(|old| !is(p, old)));
            let sent = json!({ "carrier": filled(t, "carrier"), "number": number, "told": told });
            parcels.push(sent.clone());
            merged(&sent, &json!({ "all": parcels }))
        }
        None => kept_tracking.clone(),
    };
    let whole = |list: &[Value]| list.iter().all(|l| left_to_send(l) == 0 || booked.contains(get(l, "id")));
    let given = given_email(db, &place, &order_id, s(&order, "contact_id").as_deref()).await?;
    if let Some((contact, way)) = contact.filter(|_| news).and_then(|c| given.map(|to| ("email", to)).or_else(|| way_to(&c)).map(|way| (c, way))) {
        let language = place_language(db, &place).await?;
        let items: Vec<(String, String)> = sending
            .iter()
            .filter_map(|given| lines.iter().find(|l| get(l, "id") == get(given, "lineId")).map(|l| (js_string(get(l, "description")), words(language, "server.order.quantity", &[("quantity", &number_said(language, &js_string(get(given, "quantity"))))]))))
            .collect();
        let number = st(&order, "number");
        let said = if b(&order, "pickup") { ready_said(&ctx, &place, language, &number, items, whole(&lines)).await? } else { shipped_said(language, &number, items, tracked, whole(&lines)) };
        let mail = Message { contact_id: contact.id, channel: "email".into(), to: None, subject: said.subject, body: said.text.clone(), key: Some(format!("shipped:{order_id}")), email: Some((said.text, said.html)), action: said.action };
        let sent = tell(&ctx, way, mail, said.short).await;
        match sent {
            Ok(sent) if sent.sent => {
                if tracked.is_some() {
                    tracking["told"] = json!(true);
                    if let Some(parcel) = tracking["all"].as_array_mut().and_then(|all| all.last_mut()) {
                        parcel["told"] = json!(true);
                    }
                }
            }
            Ok(Sent { reason, .. }) => eprintln!("{}", json!({ "level": "WARN", "message": "Shipping update not sent", "orderId": order_id, "reason": reason })),
            Err(error) => eprintln!("{}", json!({ "level": "WARN", "message": "Shipping update not sent", "orderId": order_id, "reason": error.to_string() })),
        }
    }
    if sending.is_empty() && same_value(&tracking, &kept_tracking) {
        return Ok(kept(&ctx, seen_delivery(&ctx, &place, order_out(db, &place, &order).await?).await?));
    }
    let before = snap(db, "order", &rp, &order_id, false).await?;
    db.query(
        "UPDATE payments.orders SET lines = $4, tracking = $5, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            order_id.as_str(),
            stringify(&Value::Array(lines.clone())),
            if tracking.is_null() { None } else { Some(stringify(&tracking)) }
        ],
    )
    .await?;
    log_row(&ctx, "order", &rp, &order_id, before.as_ref()).await?;
    if whole(&lines) && !whole(arr(&order, "lines")) {
        record_event(&ctx, "payments.order.fulfilled", None, "order", &order_id, json!({ "orderId": order_id, "number": get(&order, "number"), "contactId": get(&order, "contact_id") }));
    }
    let Some(after) = order_by_id(db, &place, &order_id).await? else { return Err(not_found().into()) };
    seen_delivery(&ctx, &place, order_out(db, &place, &after).await?).await
}

async fn own_card_unsent(db: &Db, place: &Place, checkout_id: &str) -> Result<Option<Value>, Error> {
    sql_one(
        db,
        "SELECT found.waits FROM (
           SELECT NOT EXISTS (SELECT 1 FROM payments.gift_cards g WHERE g.sub_account_id = o.sub_account_id AND g.account_id = o.account_id AND g.order_id = o.id AND g.line_id::text = l ->> 'id')
                  AND EXISTS (SELECT 1 FROM payments.payments p WHERE p.sub_account_id = o.sub_account_id AND p.account_id = o.account_id AND p.order_id = o.id AND p.status = 'processing' AND p.deleted_at IS NULL) AS waits,
                  EXISTS (SELECT 1 FROM payments.gift_cards g WHERE g.sub_account_id = o.sub_account_id AND g.account_id = o.account_id AND g.order_id = o.id AND g.line_id::text = l ->> 'id'
                             AND g.email IS NOT NULL AND g.sent_at IS NULL AND g.balance_micros > 0 AND g.deleted_at IS NULL) AS unsent
             FROM payments.checkouts k
             JOIN payments.orders o ON o.sub_account_id = k.sub_account_id AND o.account_id = k.account_id AND o.checkout_id = k.id AND o.deleted_at IS NULL, jsonb_array_elements(o.lines) l
            WHERE k.sub_account_id = $1 AND k.account_id = $2 AND k.id = $3 AND k.email IS NOT NULL AND l -> 'giftCard' = 'true' AND (l ->> 'unitMicros')::bigint > 0
              AND NOT coalesce(k.customer -> 'gifts', '[]') @> jsonb_build_array(jsonb_build_object('lineId', l -> 'id'))) found
          WHERE found.waits OR found.unsent ORDER BY found.waits DESC LIMIT 1",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), checkout_id],
    )
    .await
}

async fn correct_email(ctx: &Ctx, place: &Place, id: &str, email: &str) -> Result<bool, Error> {
    let db = db_of(ctx)?;
    if !sees_emails(ctx, place).await? {
        return Err(invalid("email", "Your Role does not show this, so you can't change it.").into());
    }
    let Some(email) = normalise_email(email) else { return Err(invalid("email", "This is not an email address.").into()) };
    if let Some(checkout_id) = order_by_id(db, place, id).await?.and_then(|o| s(&o, "checkout_id")) {
        lock_under(ctx, place, "checkout", std::slice::from_ref(&checkout_id), || checkout_row(db, place, &checkout_id, true), &[], &[]).await?;
    }
    let order = order_in_hand(ctx, place, id).await?;
    let Some(checkout_id) = s(&order, "checkout_id") else {
        return Err(invalid("email", format!("Order {} came without a checkout, so its mail goes to its Contact.", st(&order, "number"))).into());
    };
    if is_null(&order, "contact_id") {
        return Err(invalid("email", format!("Order {} has no Contact, so no mail about it is sent.", st(&order, "number"))).into());
    }
    let now = order_emails(db, place, &[(s(&order, "contact_id"), Some(checkout_id.clone()))]).await?.pop().flatten();
    if now.as_deref() == Some(email.as_str()) {
        return Ok(false);
    }
    if let Some(card) = own_card_unsent(db, place, &checkout_id).await? {
        let next = if b(&card, "waits") { "Mark the order as never paid and place it again with the right email." } else { "Send it first." };
        return Err(invalid("email", format!("This order has a gift card that hasn't been sent yet. {next}")).into());
    }
    let given = if holds_email(db, place, s(&order, "contact_id").as_deref(), &email).await? { json!(ON_CONTACT) } else { json!(true) };
    let rp = row_place(place);
    let order_with = async |email: &Option<String>| -> Result<Option<Snap>, Error> {
        let mut order = snap(db, "order", &rp, id, false).await?;
        if let Some(order) = order.as_mut() {
            order.value.insert("email".into(), json!(email));
        }
        Ok(order)
    };
    let (order_before, before) = (order_with(&now).await?, snap(db, "checkout", &rp, &checkout_id, false).await?);
    db.query(
        "UPDATE payments.checkouts SET customer = customer || $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), checkout_id.as_str(), stringify(&json!({ "mailTo": { "email": email, "given": given } }))],
    )
    .await?;
    db.query("UPDATE payments.orders SET version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![place.sub_account_id.as_str(), place.account_id.as_str(), id]).await?;
    if let Some(after) = order_with(&Some(email)).await? {
        logged(ctx, "order", id, rp.sub_account_id.as_deref(), order_before.as_ref(), &after);
    }
    log_row(ctx, "checkout", &rp, &checkout_id, before.as_ref()).await?;
    Ok(true)
}

async fn order_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let money_shown = sees_money(&ctx, RoleAction::Edit).await?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    match (s(&input, "email"), input.get("delivery")) {
        (Some(email), None) => {
            let id = st(&input, "id");
            let corrected = correct_email(&ctx, &place, &id, &email).await?;
            let Some(order) = order_by_id(db, &place, &id).await? else { return Err(not_found().into()) };
            let mut out = with_emails(&ctx, &place, vec![seen_delivery(&ctx, &place, order_out(db, &place, &order).await?).await?]).await?.remove(0);
            if !money_shown {
                out = to_send_only(out);
            }
            return Ok(if corrected { out } else { kept(&ctx, out) });
        }
        (None, Some(_)) => {}
        _ => return Err(invalid("email", "Change either the delivery or the email.").into()),
    }
    let rp = row_place(&place);
    let order = order_in_hand(&ctx, &place, &st(&input, "id")).await?;
    let order_id = st(&order, "id");
    let number = st(&order, "number");
    let (shipped, pickup) = (!is_null(&order, "shipping_micros"), b(&order, "pickup"));
    let checkout = match s(&order, "checkout_id") {
        Some(id) => checkout_row(db, &place, &id, false).await?,
        None => None,
    };
    let Some(checkout) = checkout.filter(|c| is_delivered(get(c, "customer"), shipped, pickup)) else {
        return Err(invalid("id", format!("Order {number} has no delivery to change.")).into());
    };
    if arr(&order, "lines").iter().all(|l| left_to_send(l) == 0) || st(&order_out(db, &place, &order).await?, "status") == "refunded" {
        return Err(invalid("id", format!("Order {number} has nothing left to send, so its delivery can't be changed.")).into());
    }
    let given = get(&input, "delivery");
    let kept_from = with_other_forms_set(&ctx.visibility.hidden_fields);
    let hidden = |keys: &[&str]| keys.iter().any(|key| kept_from.contains(*key));
    for (key, fields) in [("name", &["firstName", "lastName"][..]), ("phone", &["phone"][..]), ("address", &["address"][..])] {
        if given.get(key).is_some() && hidden(fields) {
            return Err(invalid(format!("delivery.{key}"), "Your Role does not show this, so you can't change it.").into());
        }
    }
    let had = &merged(get(&checkout, "customer"), get(&order, "delivery"));
    let mut own = json!({ "address": get(had, "address") });
    let mut delivery = merged(get(had, "delivery"), &json!({}));
    for key in ["name", "phone", "day", "note"].into_iter().filter(|key| given.get(key).is_some()) {
        delivery[key] = json!(filled(given, key));
    }
    if let Some(phone) = filled(given, "phone") {
        delivery["phone"] = json!(normalise_phone(&phone, Some(phone_country(db, &place).await?.as_str())).unwrap_or(phone));
    }
    let zone = place_zone(db, &place).await?;
    let new_day = filled(given, "day").filter(|day| filled(get(had, "delivery"), "day").as_ref() != Some(day));
    if new_day.as_ref().is_some_and(|day| day.as_str() < &*date_of(ctx.now(), &zone)) {
        return Err(invalid("delivery.day", words("en", "server.form.pastDay", &[])).into());
    }
    let moved = given.get("address").filter(|to| !same_value(to, get(had, "address")));
    if let Some(to) = moved {
        if pickup {
            return Err(invalid("delivery.address", format!("Order {number} is picked up, so it has no address.")).into());
        }
        if arr(to, "lines").iter().all(|l| trim(l.as_str().unwrap_or("")).is_empty()) || trim(&st(to, "city")).is_empty() {
            return Err(invalid("delivery.address", "Give the street and the city.").into());
        }
        own["address"] = to.clone();
    }
    let mut problems: Vec<(Value, String)> = Vec::new();
    let mut by = Value::Null;
    if shipped && (moved.is_some() || new_day.is_some()) {
        let currency = st(&order, "currency");
        let paid = n(&order, "shipping_micros");
        let serving = rates_for_order(db, &place, &order, get(&own, "address")).await?;
        let before = buyer_at(Some(get(had, "address")), None);
        let same = serving.iter().find(|r| get(r, "label") == get(had, "shippingRate") && delivers_to(r, &before)).or_else(|| serving.iter().find(|r| n(r, "amount_micros") == paid));
        let rate = same.or(serving.first());
        if moved.is_some() {
            delivery["rateNow"] = match (same, rate) {
                (Some(_), _) => Value::Null,
                (None, Some(r)) => json!({ "name": get(r, "label"), "price": money(n(r, "amount_micros"), &currency) }),
                (None, None) => json!({ "name": null, "price": null }),
            };
            if same.is_none() {
                let said = match rate {
                    Some(r) if money_shown => format!("Delivery to this address is {}, {}, and this order paid {}. Nothing is charged or refunded.", st(r, "label"), format(n(r, "amount_micros"), &currency), format(paid, &currency)),
                    Some(r) => format!("Delivery to this address is {}, at another price than this order paid. Nothing is charged or refunded.", st(r, "label")),
                    None => "None of your shipping rates delivers to this address.".to_owned(),
                };
                let price = if money_shown { get(&delivery["rateNow"], "price") } else { &Value::Null };
                problems.push((json!({ "code": "rate", "name": delivery["rateNow"]["name"], "price": price }), said));
            }
        }
        by = rate.cloned().unwrap_or_default();
    }
    if let Some(day) = filled(&delivery, "day").filter(|_| new_day.is_some() || (moved.is_some() && !by.is_null())) {
        let closed = closed_dates(&ctx, db, &place).await?;
        if let Some(first) = first_day(&by, ctx.now(), &zone, &closed, Some(&day)) {
            let next = next_day(&by, &closed, &day);
            problems.extend(day_problem(&by, &first, &closed, Some(&day)).map(|said| (json!({ "code": "day", "day": day, "first": first, "next": next }), said)));
        }
    }
    own["delivery"] = delivery;
    let (own_row, checkout_id) = ([place.sub_account_id.as_str(), place.account_id.as_str()], st(&checkout, "id"));
    let others = if moved.is_some() || new_day.is_some() {
        sql_rows(db, "SELECT * FROM payments.orders WHERE sub_account_id = $1 AND account_id = $2 AND checkout_id = $3 AND id <> $4 AND deleted_at IS NULL", params![own_row[0], own_row[1], checkout_id.as_str(), order_id.as_str()]).await?
    } else {
        Vec::new()
    };
    for other in others.iter().filter(|other| arr(other, "lines").iter().any(|l| left_to_send(l) > 0)) {
        let to = merged(get(&checkout, "customer"), get(other, "delivery"));
        let goes = is_delivered(&to, !is_null(other, "shipping_micros"), b(other, "pickup"));
        let differs = !same_value(get(&to, "address"), get(&own, "address")) || get(get(&to, "delivery"), "day") != get(get(&own, "delivery"), "day");
        if goes && differs && st(&order_out(db, &place, other).await?, "status") != "refunded" {
            let number = st(other, "number");
            problems.push((json!({ "code": "other-order", "number": number }), format!("Order {number} was bought with this one and still goes to its old address or day: change it too.")));
        }
    }
    if !problems.is_empty() && !b(&input, "anyway") {
        let (codes, said): (Vec<Value>, Vec<String>) = problems.into_iter().unzip();
        return Err(ToolError { problems: Some(codes), ..invalid("anyway", said.join(" ")) }.into());
    }
    let shown = |order: Value| if money_shown { order } else { to_send_only(order) };
    if same_value(&merged(had, &own), &merged(had, &json!({ "address": get(had, "address"), "delivery": merged(get(had, "delivery"), &json!({})) }))) {
        return Ok(kept(&ctx, shown(seen_delivery(&ctx, &place, order_out(db, &place, &order).await?).await?)));
    }
    let before = snap(db, "order", &rp, &order_id, false).await?;
    db.query("UPDATE payments.orders SET delivery = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![own_row[0], own_row[1], order_id.as_str(), stringify(&own)]).await?;
    log_row(&ctx, "order", &rp, &order_id, before.as_ref()).await?;
    let Some(after) = order_by_id(db, &place, &order_id).await? else { return Err(not_found().into()) };
    Ok(shown(seen_delivery(&ctx, &place, order_out(db, &place, &after).await?).await?))
}

async fn rates_for_order(db: &Db, place: &Place, order: &Value, address: &Value) -> Result<Vec<Value>, Error> {
    let lines = arr(order, "lines");
    let product_ids = unique(lines.iter().filter_map(|l| s(l, "productId")));
    let products = sql_rows(
        db,
        "SELECT id, details FROM payments.products WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), ids(&product_ids)],
    )
    .await?;
    let weight = |l: &Value| products.iter().find(|p| get(p, "id") == get(l, "productId")).filter(|p| product_ships(p)).map_or(0, |p| n(get(p, "details"), "weightGrams"));
    let grams = lines.iter().fold(0i64, |sum, l| sum.saturating_add(weight(l).saturating_mul(n(l, "quantity"))));
    let goods = lines.iter().map(|l| n(l, "totalMicros")).sum::<i64>() - n(order, "discount_micros") - card_lines_micros(lines);
    let serving = rates_serving(&shipping_rates(db, place).await?, &st(order, "currency"), &buyer_at(Some(address), None), goods, grams);
    Ok(serving.into_iter().filter(|r| st(r, "kind") != "pickup").collect())
}

struct OrderSaid {
    subject: String,
    short: String,
    text: String,
    html: String,
    action: Option<(String, String)>,
}

fn shipped_said(language: &str, number: &str, items: Vec<(String, String)>, tracking: Option<&Value>, whole: bool) -> OrderSaid {
    let say = |key: &str| words(language, key, &[("number", number)]);
    let subject = say(match (items.is_empty(), whole) {
        (true, _) => "server.order.trackingSubject",
        (_, true) => "server.order.shippedSubject",
        _ => "server.order.partShippedSubject",
    });
    let mut rows = items;
    let mut action = None;
    let mut short = subject.clone();
    if let Some(t) = tracking {
        let carrier = st(t, "carrier");
        if !trim(&carrier).is_empty() {
            rows.push((say("server.order.carrier"), carrier.clone()));
        }
        rows.push((say("server.order.trackingNumber"), st(t, "number")));
        action = tracking_url(&carrier, &st(t, "number")).map(|url| (say("server.order.track"), url));
        let (label, value) = action.clone().unwrap_or_else(|| (say("server.order.trackingNumber"), trim(&format!("{carrier} {}", st(t, "number"))).to_owned()));
        short.push_str(&format!(". {}", labelled(language, &label, &value)));
    }
    let blocks = [EmailBlock::Rows { rows }];
    let (mut text, mut html) = (email_blocks_text(language, &blocks), email_blocks_html(language, &blocks));
    if let Some((label, url)) = &action {
        text.push_str(&format!("\n\n{}", labelled(language, label, url)));
        html.push_str(&email_action_html(label, url));
    }
    OrderSaid { subject, short, text, html, action }
}

async fn ready_said(ctx: &Ctx, place: &Place, language: &str, number: &str, items: Vec<(String, String)>, whole: bool) -> Result<OrderSaid, Error> {
    let db = db_of(ctx)?;
    let row = sql_one(db, "SELECT address - 'country' AS address FROM client_settings WHERE sub_account_id = $1 AND account_id = $2", params![place.sub_account_id.as_str(), place.account_id.as_str()]).await?;
    let hours = match ctx.services.seams().find::<dyn BusinessHoursOf>() {
        Some(hours) => hours.in_words(db, &place.account_id, &place.sub_account_id, ctx.now()).await?,
        None => None,
    };
    let field = |key: &str, value: Option<String>| value.map(|value| EmailBlock::Field { label: words(language, key, &[]), value, url: None });
    let address = row.and_then(|r| address_text(get(&r, "address")));
    let subject = words(language, if whole { "server.order.readySubject" } else { "server.order.partReadySubject" }, &[("number", number)]);
    let short = [Some(subject.clone()), address.as_ref().map(|address| labelled(language, &words(language, "server.order.collectFrom", &[]), address))].into_iter().flatten().collect::<Vec<_>>().join(". ");
    let blocks: Vec<EmailBlock> = [Some(EmailBlock::Rows { rows: items }), field("server.order.collectFrom", address), field("server.order.openHours", hours)].into_iter().flatten().collect();
    Ok(OrderSaid {
        subject,
        short,
        text: email_blocks_text(language, &blocks),
        html: email_blocks_html(language, &blocks),
        action: None,
    })
}

async fn transactions_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let cut = if ctx.tenant.sub_account_id.is_none() { None } else { cut_of(&ctx, &input, "payments.transactions", &["status", "method", "source", "provider"])? };
    let listed = transactions_listed(&ctx, &input, cut).await?;
    let paged = page_of(&listed.rows, &input, "payments.transactions", |t| get(t, "at").clone(), false, listed.order.as_ref())?;
    Ok(json!({ "transactions": paged.rows, "cursor": paged.cursor }))
}

#[derive(Clone, Copy)]
enum ExportKind {
    Checkouts,
    Orders,
    Transactions,
}

impl ExportKind {
    fn as_str(self) -> &'static str {
        match self {
            ExportKind::Checkouts => "checkouts",
            ExportKind::Orders => "orders",
            ExportKind::Transactions => "transactions",
        }
    }
}

fn decimal_of(money: &Value) -> Value {
    s(money, "currency").map_or(Value::Null, |currency| json!(written_micros(micros_of(get(money, "amountMicros")) as i64, &currency)))
}

async fn export_read(kind: ExportKind, ctx: &Ctx, place: &Place, given: &Value, hidden: &std::collections::BTreeSet<String>) -> Result<(Vec<String>, Vec<Vec<Value>>), Error> {
    match kind {
        ExportKind::Checkouts => {
            let mut columns = vec!["id".to_owned(), "status".to_owned()];
            if !reads_contacts(ctx, place).await? {
                columns.remove(0);
            }
            columns.extend(["email", "phone"].into_iter().filter(|f| !hidden.contains(*f)).map(str::to_owned));
            columns.push("createdAt".to_owned());
            let list = checkouts_listed(ctx, place, s(given, "status").as_deref(), given.get("filter")).await?;
            let rows = list
                .iter()
                .map(|c| {
                    columns
                        .iter()
                        .map(|column| match column.as_str() {
                            "createdAt" => iso(get(c, "created_at")),
                            "email" => get(c, "email").clone(),
                            "phone" => get(c, "phone").clone(),
                            "status" => c.get("shown_status").filter(|v| !v.is_null()).unwrap_or(get(c, "status")).clone(),
                            _ => get(c, "id").clone(),
                        })
                        .collect()
                })
                .collect();
            Ok((columns, rows))
        }
        ExportKind::Orders => {
            let columns = ["id", "number", "createdAt", "contactId", "total", "currency"].map(str::to_owned).to_vec();
            let rows = orders_listed(ctx, place, given, None)
                .await?
                .rows
                .iter()
                .map(|o| vec![get(o, "id").clone(), get(o, "number").clone(), get(o, "createdAt").clone(), get(o, "contactId").clone(), decimal_of(get(o, "total")), get(get(o, "total"), "currency").clone()])
                .collect();
            Ok((columns, rows))
        }
        ExportKind::Transactions => {
            let columns = ["id", "kind", "at", "amount", "currency", "method", "status", "paymentAccountId", "contactId", "invoiceId", "orderId", "fee"].map(str::to_owned).to_vec();
            let rows = transactions_listed(ctx, given, None)
                .await?
                .rows
                .iter()
                .map(|t| {
                    vec![
                        get(t, "id").clone(),
                        get(t, "kind").clone(),
                        get(t, "at").clone(),
                        decimal_of(get(t, "amount")),
                        get(get(t, "amount"), "currency").clone(),
                        paid_by(t).clone(),
                        get(t, "status").clone(),
                        get(t, "paymentAccountId").clone(),
                        get(t, "contactId").clone(),
                        get(t, "invoiceId").clone(),
                        get(t, "orderId").clone(),
                        decimal_of(get(t, "fee")),
                    ]
                })
                .collect();
            Ok((columns, rows))
        }
    }
}

async fn export_run(kind: ExportKind, given: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let hidden = hidden_keys(&load_fields(db, &place, Some("contact"), LoadFields::default()).await?, &contact_sight(&ctx, &place).await?);
    let (columns, lines) = export_read(kind, &ctx, &place, &given, &hidden).await?;
    let mut csv: Vec<Vec<Value>> = vec![columns.iter().map(|c| json!(c)).collect()];
    csv.extend(lines);
    let id = madops_base::ids::new_id();
    let content = to_csv(&csv);
    let count = csv.len() - 1;
    let by = &ctx.tenant.principal;
    let file = match deps.files() {
        Some(files) => Some(
            add_owned_file(
                db,
                &place,
                files.as_ref(),
                OwnedFile {
                    owner_kind: EXPORT_OWNER,
                    owner_id: &id,
                    name: &format!("{}-export-{}.csv", kind.as_str(), day_of_ms(ctx.now())),
                    content_type: "text/csv",
                    content: content.as_bytes(),
                    created_by: CreatedBy { kind: by.kind.as_str().to_owned(), id: by.id.clone() },
                },
            )
            .await?,
        ),
        None => None,
    };
    let mut kept_params = given.as_object().cloned().unwrap_or_default();
    kept_params.insert("columns".into(), json!(columns));
    let mut holds = ExportHolds::default();
    holds.fields.insert("contact".to_owned(), HeldKeys::Keys(columns.iter().filter(|c| *c == "email" || *c == "phone").cloned().collect()));
    kept_params.insert("holds".into(), holds_json(&holds));
    db.query(
        "INSERT INTO payments.exports (sub_account_id, account_id, id, kind, status, count, params, csv, file_id, created_by_kind, created_by_id, created_for, created_at)
           VALUES ($1, $2, $3, $4, 'finished', $5, $6, $7, $8, $9, $10, $11, clock_timestamp())",
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            id.as_str(),
            kind.as_str(),
            count as i64,
            stringify(&Value::Object(kept_params)),
            if file.is_some() { None } else { Some(content.clone()) },
            file.as_ref().map(|f| f.id.clone()),
            by.kind.as_str(),
            by.id.as_str(),
            acting_user(&ctx.tenant)
        ],
    )
    .await?;
    log_row(&ctx, "payment-export", &row_place(&place), &id, None).await?;
    Ok(json!({ "id": id, "status": "finished", "count": count, "fileId": file.map(|f| f.id) }))
}

fn export_tool(name: &'static str, kind: ExportKind, input: madops_base::z::Schema, title: &'static str, description: &'static str) -> Tool {
    pay_tool(
        RoleAction::Export,
        Tool {
            name,
            title,
            description,
            input,
            output: crate::schemas::export_job(),
            tables: vec!["payments.exports", "owned_files"],
            action_class: ActionClass::Irreversible,
            sensitive: Some(Sensitivity::always(SensitiveKind::BulkExport)),
            examples: vec![json!({})],
            handler: handler(move |input, ctx| export_run(kind, input, ctx)),
            ..Tool::default()
        },
    )
}

const ABANDON_BATCH: i64 = 200;

async fn checkout_abandon(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx)?;
    let rp = row_place(&place);
    let left = |lock: &str| {
        format!(
            "SELECT * FROM payments.checkouts WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND (email IS NOT NULL OR phone IS NOT NULL)
           AND ((status = 'open' AND created_at < now() - payments.abandon_after()) OR (status = 'failed' AND failed_at < now() - payments.abandon_after()))
         ORDER BY created_at LIMIT {ABANDON_BATCH} {lock}"
        )
    };
    let mut who: HashMap<String, (Value, Option<String>)> = HashMap::new();
    for row in sql_rows(db, &left(""), params![place.sub_account_id.as_str(), place.account_id.as_str()]).await? {
        let contact = match s(&row, "contact_id") {
            Some(contact) => Some(contact),
            None => buyer_contact(&ctx, &place, &merged(get(&row, "customer"), &json!({ "email": get(&row, "email"), "phone": get(&row, "phone") })), get(&row, "source"), gives_access(&ctx, &row).await?).await?.id,
        };
        who.insert(st(&row, "id"), (get(&row, "customer").clone(), contact));
    }
    let mut due = sql_rows(db, &left("FOR UPDATE SKIP LOCKED"), params![place.sub_account_id.as_str(), place.account_id.as_str()]).await?;
    due.retain(|row| who.get(&st(row, "id")).is_some_and(|(customer, _)| same_value(customer, get(row, "customer"))));
    if due.is_empty() {
        return Ok(kept(&ctx, json!({ "abandoned": 0 })));
    }
    follow_items(db, &place, due.iter_mut().collect()).await?;
    for row in &due {
        let row_id = st(row, "id");
        let contact_id = who.get(&row_id).and_then(|(_, contact)| contact.clone());
        let before = snap(db, "checkout", &rp, &row_id, false).await?;
        db.query(
            "UPDATE payments.checkouts SET status = 'abandoned', contact_id = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), row_id.as_str(), contact_id.clone()],
        )
        .await?;
        log_row(&ctx, "checkout", &rp, &row_id, before.as_ref()).await?;
        let bought = sql_one(
            db,
            &format!("SELECT 1 AS paid FROM payments.checkouts c WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.id = $3 AND {}", paid_since()),
            params![place.sub_account_id.as_str(), place.account_id.as_str(), row_id.as_str()],
        )
        .await?;
        if bought.is_some() {
            continue;
        }
        let shown = checkout_out(&ctx, &deps, &place, row, &page_links(&deps, &place).await?, None, &json!({})).await?;
        let items: Vec<String> = arr(&shown, "lines").iter().map(|l| format!("{}{}", if n(l, "quantity") > 1 { format!("{} x ", n(l, "quantity")) } else { String::new() }, st(l, "description"))).collect();
        let price_ids: Vec<Value> = arr(row, "items").iter().map(|i| get(i, "priceId").clone()).collect();
        let by_product = st(get(row, "reference"), "kind") != "calendars.booking";
        let product_ids = unique(arr(&shown, "lines").iter().filter(|_| by_product).filter_map(|l| s(l, "productId")));
        record_event(
            &ctx,
            "payments.checkout.abandoned",
            None,
            "checkout",
            &row_id,
            json!({ "checkoutId": row_id, "contactId": contact_id, "email": get(row, "email"), "phone": get(row, "phone"), "amount": get(&shown, "total"), "priceIds": price_ids, "productIds": product_ids, "items": items.join(", "), "payUrl": get(&shown, "payUrl"), "formId": s(get(row, "source"), "formId") }),
        );
    }
    Ok(json!({ "abandoned": due.len() }))
}

fn nothing_sold(priced: &Value) -> bool {
    arr(priced, "lines").is_empty() && arr(priced, "choices").is_empty() && arr(priced, "changes").iter().any(|c| st(c, "kind") == "removed")
}

async fn sold_items(ctx: &Ctx, db: &Db, place: &Place, row: &Value, open: bool, price_ids: &[String]) -> Result<Vec<Value>, Error> {
    let no_card = !is_null(row, "order_id") && is_null(row, "card_link_id");
    let charges = arr(row, "items").iter().map(|i| (i, get(i, "charge"))).filter(|(_, c)| !is_null(c, "rest") || !is_null(c, "dates"));
    let mut charged: Vec<Value> = charges.map(|(i, c)| json!({ "lineId": get(i, "lineId"), "description": null, "imageUrl": null, "rest": if no_card && !is_null(get(c, "rest"), "on") { &Value::Null } else { get(c, "rest") }, "dates": arr(c, "dates") })).collect();
    for sold in charged.iter_mut().filter(|sold| open && !is_null(sold, "rest")) {
        let item = arr(row, "items").iter().find(|i| get(i, "lineId") == get(sold, "lineId"));
        let Some(about) = item.map(|i| get(get(i, "charge"), "reference")).filter(|about| st(about, "kind") == "calendars.booking") else { continue };
        let said = ctx.tools().call(REFUND_TERM, json!({ "bookingId": get(about, "id") })).await?.into_result().unwrap_or_default();
        for part in ["on", "refund"].into_iter().filter(|part| !is_null(&said, part)) {
            sold["rest"][part] = get(&said, part).clone();
        }
    }
    if price_ids.is_empty() {
        return Ok(charged);
    }
    let products = sql_rows(
        db,
        "SELECT pr.id::text AS price_id, p.description, p.details ->> 'imageUrl' AS image_url FROM payments.prices pr
           JOIN payments.products p ON p.sub_account_id = pr.sub_account_id AND p.account_id = pr.account_id AND p.id = pr.product_id
          WHERE pr.sub_account_id = $1 AND pr.account_id = $2 AND pr.id = ANY($3::uuid[])",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), ids(price_ids)],
    )
    .await?;
    let variant_ids: Vec<String> = arr(row, "items").iter().filter_map(|i| filled(i, "variantId")).collect();
    let variants = sql_rows(
        db,
        "SELECT id::text AS id, image_url FROM payments.variants WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY($3::uuid[])",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), ids(&variant_ids)],
    )
    .await?;
    let offers = ctx.tools().call(OFFERS_SOLD, json!({ "priceIds": price_ids })).await?.into_result().map(|data| arr(&data, "items").to_vec()).unwrap_or_default();
    Ok(arr(row, "items")
        .iter()
        .filter_map(|item| {
            let price = filled(item, "priceId")?;
            let product = products.iter().find(|p| st(p, "price_id") == price);
            let offer = offers.iter().find(|o| st(o, "priceId") == price);
            let variant = filled(item, "variantId").and_then(|id| variants.iter().find(|v| st(v, "id") == id));
            let of = |theirs: &str, ours: &str| offer.and_then(|o| filled(o, theirs)).or_else(|| variant.and_then(|v| filled(v, ours))).or_else(|| product.and_then(|p| filled(p, ours)));
            Some(json!({ "lineId": get(item, "lineId"), "description": of("description", "description"), "imageUrl": of("imageUrl", "image_url"), "rest": null, "dates": [] }))
        })
        .chain(charged)
        .collect())
}

async fn checkout_page(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let Some(row) = checkout_row(db, &place, &st(&input, "checkoutId"), false).await? else { return Err(not_found().into()) };
    let row_id = st(&row, "id");
    let open = matches!(st(&row, "status").as_str(), "open" | "abandoned" | "failed");
    let payment = match s(&row, "payment_id") {
        None => None,
        Some(payment_id) => payment_row(db, &place, &payment_id, false).await?,
    };
    let by_hand_payment = payment.as_ref().is_some_and(|p| awaits_by_hand(p) && is_manual_method(&st(p, "method")));
    let waits = waits_payment(&row) && by_hand_payment;
    let waiting_order = match s(&row, "order_id") {
        Some(order_id) if waits => {
            sql_one(
                db,
                "SELECT * FROM payments.orders WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL",
                params![place.sub_account_id.as_str(), place.account_id.as_str(), order_id.as_str()],
            )
            .await?
        }
        _ => None,
    };
    let released = waiting_order.as_ref().is_some_and(stock_went_back);
    let mut account = if open || waits {
        match filled(&row, "payment_account_id") {
            Some(id) => account_of(db, &ctx.tenant, &id, false).await?,
            None => sales_account(db, &place).await?,
        }
    } else {
        None
    };
    if account.as_ref().is_some_and(|a| !can_take_payments(a)) {
        account = None;
    }
    let held_by = match &payment {
        Some(p) if st(p, "status") == "processing" && !is_null(p, "payment_account_id") && st(&row, "status") != "closed" => account_of(db, &ctx.tenant, &st(p, "payment_account_id"), false).await?,
        _ => None,
    };
    let card = match &account {
        Some(account) => {
            let customer = s(&row, "contact_id").unwrap_or_else(|| row_id.clone());
            let idempotency_key = format!("checkout-page:{row_id}:{customer}");
            let request = CardSetupRequest { provider_account_id: st(account, "provider_account_id"), customer, idempotency_key };
            Some((provider_of(&deps, &st(account, "provider")).await?, request))
        }
        None => None,
    };
    let pending = match (&payment, held_by) {
        (Some(p), Some(held_by)) => Some((provider_of(&deps, &st(&held_by, "provider")).await?, held_by, p.clone())),
        _ => None,
    };
    let (fields, word) = ask_for_page(&ctx, card, pending).await?;
    if fields.is_none() {
        account = None;
    }
    let (fields_url, card_provider) = fields.unzip();
    let price_ids: Vec<String> = arr(&row, "items").iter().filter_map(|i| s(i, "priceId")).collect();
    let recurring = if price_ids.is_empty() {
        Vec::new()
    } else {
        sql_rows(
            db,
            "SELECT id FROM payments.prices WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY($3::uuid[]) AND interval IS NOT NULL",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), ids(&price_ids)],
        )
        .await?
    };
    let items_sold = sold_items(&ctx, db, &place, &row, open, &price_ids).await?;
    let once = |id: &str| arr(&row, "items").iter().any(|i| st(i, "priceId") == id && !is_null(i, "taken"));
    let kinds: HashSet<String> = recurring.iter().map(|r| st(r, "id")).filter(|id| !once(id)).collect();
    let business = business_name(db, &place).await?;
    let every_manual = manual_methods(db, &place, false).await?;
    let manual: Vec<Value> = every_manual.iter().filter(|m| b(m, "on")).map(|m| json!({ "method": get(m, "method"), "instructions": get(m, "instructions") })).collect();
    let upsell_ids = now_sold(db, &place, strings(&row, "upsell_price_ids")).await?;
    let upsells = if paid_status(&row) && !is_null(&row, "card_link_id") && !upsell_ids.is_empty() {
        sql_rows(
            db,
            "SELECT pr.id, p.name, pr.amount_micros::text, pr.currency, pr.interval, pr.every, pr.payments FROM payments.prices pr
                 JOIN payments.products p ON p.sub_account_id = pr.sub_account_id AND p.account_id = pr.account_id AND p.id = pr.product_id
                WHERE pr.sub_account_id = $1 AND pr.account_id = $2 AND pr.id = ANY($3::uuid[]) AND pr.active AND pr.deleted_at IS NULL AND p.deleted_at IS NULL
                  AND NOT EXISTS (SELECT 1 FROM payments.orders o JOIN payments.prices b ON b.sub_account_id = o.sub_account_id AND b.account_id = o.account_id AND coalesce(b.first_price_id, b.id) = coalesce(pr.first_price_id, pr.id)
                                   WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.checkout_id = $4 AND o.source = 'upsell' AND o.deleted_at IS NULL
                                    AND o.lines @> jsonb_build_array(jsonb_build_object('priceId', b.id::text)))
                ORDER BY array_position($3::uuid[], pr.id)",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), ids(&upsell_ids), row_id.as_str()],
        )
        .await?
    } else {
        Vec::new()
    };
    let kept_on = match s(&row, "card_link_id") {
        Some(card_link_id) if !upsells.is_empty() => {
            sql_one(
                db,
                "SELECT payment_account_id FROM payments.card_links WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                params![place.sub_account_id.as_str(), place.account_id.as_str(), card_link_id.as_str()],
            )
            .await?
        }
        _ => None,
    };
    let mut offers: Vec<Value> = Vec::new();
    for u in &upsells {
        let q = match &kept_on {
            Some(on) => upsell_quote(&ctx, &place, &deps, &row, &st(u, "id"), &st(on, "payment_account_id"), false).await.ok(),
            None => None,
        };
        let Some(q) = q else { continue };
        if q.lines.is_empty() || q.gone().is_some() {
            continue;
        }
        let line = order_line_out(&q.lines[0], &q.currency);
        offers.push(json!({ "priceId": get(u, "id"), "name": get(u, "name"), "amount": money(q.total, &q.currency), "interval": get(u, "interval"), "opens": get(&line, "opens"), "trial": get(&line, "trial"), "recurring": recurring_of(u) }));
    }
    let mut choice = Map::new();
    if let Some(address) = input.get("address").filter(|a| truthy(Some(a))) {
        choice.insert("address".into(), address.clone());
    }
    if let Some(rate) = input.get("shippingRateId").filter(|r| truthy(Some(r))) {
        choice.insert("shippingRateId".into(), rate.clone());
    }
    if truthy(input.get("pickup")) {
        choice.insert("pickup".into(), json!(true));
    }
    let terms = if open { offer_terms(&ctx, arr(&row, "items").iter(), false, None).await? } else { Value::Null };
    choice.insert("terms".into(), terms.clone());
    let choice = if open { Value::Object(choice) } else { json!({}) };
    let (shown_checkout, priced) = checkout_priced(&ctx, &deps, &place, &row, &page_links(&deps, &place).await?, None, &choice).await?;
    let total = get(&shown_checkout, "total");
    let total_currency = st(total, "currency");
    let theme = page_theme(&ctx, db, &place).await?;
    let paid = match s(&row, "order_id") {
        Some(order_id) => {
            let parts = paid_parts(db, &place, &order_id).await?;
            json!({ "giftCard": money(parts.gift_card, &total_currency), "fee": money(parts.fee, &total_currency) })
        }
        None => Value::Null,
    };
    let processing_fee = match &account {
        Some(account) => {
            let base = match &payment {
                Some(p) if waits => n(p, "amount_micros"),
                _ => n(total, "amountMicros"),
            };
            fee_shown(Some(account), base, &total_currency, &CHECKOUT_FEE_METHODS)
        }
        None => Value::Null,
    };
    let agreement = if open { card_agreement(&business, &renewals(arr(&priced, "lines"), &total_currency, |l| payments_on_page(l, &total_currency)), !upsell_ids.is_empty(), rest_on_card(arr(&row, "items")).filter(|_| upsell_ids.is_empty() && arr(&priced, "lines").iter().all(|l| is_null(l, "recurring"))).as_ref()) } else { None };
    let ask_payer = open && payer_says(&row);
    let payer = |key: &str| filled(get(&row, "customer"), key).filter(|_| ask_payer).or_else(|| filled(&row, key).filter(|_| ask_payer));
    let ships = open && needs_shipping(db, &place, &row, &total_currency, b(&priced, "ships")).await?;
    let told = get(&row, "customer");
    let check = match &word {
        Some(FoundCharge::ActionRequired { check, .. }) => json!({ "url": check.url }),
        _ => Value::Null,
    };
    let shown_manual = if (open && kinds.is_empty() && !pays_now(&row)) || released { manual } else { Vec::new() };
    let awaiting = match &payment {
        Some(p) if by_hand_payment => {
            let method = st(p, "method");
            let instructions = every_manual.iter().find(|m| st(m, "method") == method).map_or_else(|| json!(""), |m| get(m, "instructions").clone());
            json!({ "method": method, "instructions": instructions, "released": released })
        }
        _ => Value::Null,
    };
    Ok(json!({
        "business": business,
        "businessLogoUrl": business_logo(&ctx, db, &place).await?,
        "theme": theme,
        "checkout": shown_checkout,
        "sold": items_sold,
        "processingFee": processing_fee,
        "fieldsUrl": fields_url,
        "provider": card_provider,
        "returnUrl": get(&row, "return_url"),
        "agreement": agreement,
        "askPayer": ask_payer,
        "payer": { "firstName": payer("firstName"), "lastName": payer("lastName"), "email": payer("email"), "phone": payer("phone") },
        "ships": ships,
        "deliverTo": if ships && told_by_form(&row) { json!({ "address": get(told, "address"), "day": get(get(told, "delivery"), "day") }) } else { Value::Null },
        "shipsOnlyTo": if ships { only_country(db, &place, &total_currency).await? } else { None },
        "check": check,
        "manualMethods": shown_manual,
        "onSale": get(&terms, "shut").is_null() && !(open && nothing_sold(&priced)),
        "awaiting": awaiting,
        "upsells": offers,
        "choices": if open { get(&priced, "choices").clone() } else { json!([]) },
        "orderNumber": match s(&row, "order_id") {
            Some(order_id) => order_by_id(db, &place, &order_id).await?.map_or(Value::Null, |o| get(&o, "number").clone()),
            None => Value::Null,
        },
        "processing": check.is_null() && payment.as_ref().is_some_and(|p| st(p, "status") == "processing"),
        "receipt": sends_receipts(&settings_of(db, &place, false).await?),
        "paid": paid,
        "presents": if open { json!([]) } else { presents_of(get(&row, "customer")) },
    }))
}

async fn now_sold(db: &Db, place: &Place, ids: Vec<String>) -> Result<Vec<String>, Error> {
    let mut items: Vec<Value> = ids.iter().map(|id| json!({ "priceId": id })).collect();
    follow_prices(db, place, items.iter_mut().collect()).await?;
    Ok(unique(items.iter().map(|item| st(item, "priceId"))))
}

async fn upsell_key(db: &Db, place: &Place, checkout_id: &str, price_id: &str) -> Result<String, Error> {
    let key = format!("upsell:{checkout_id}:{price_id}");
    let refused = sql_one(
        db,
        "SELECT count(*) AS n FROM payments.payments WHERE sub_account_id = $1 AND account_id = $2 AND checkout_id = $3 AND status = 'failed' AND order_id IS NULL AND (provider_key = $4 OR provider_key LIKE $4 || ':%')",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), checkout_id, key.as_str()],
    )
    .await?
    .map_or(0, |row| n(&row, "n"));
    Ok(if refused == 0 { key } else { format!("{key}:{refused}") })
}

async fn upsell_accept(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let checkout_id = st(&input, "checkoutId");
    let row = lock_under(&ctx, &place, "checkout", std::slice::from_ref(&checkout_id), || checkout_row(db, &place, &checkout_id, true), &[], &[]).await?;
    let Some(row) = row else { return Err(not_found().into()) };
    let row_id = st(&row, "id");
    if ctx.tenant.principal.kind != PrincipalKind::Visitor {
        if let Some(buyer) = who_buys(&ctx, &place, &row).await?.contact_id
            && !seen(&ctx, &place, &[Some(buyer.clone())]).await?.has(&buyer)
        {
            return Err(not_found().into());
        }
    }
    let mut upsell_ids = strings(&row, "upsell_price_ids");
    upsell_ids.extend(now_sold(db, &place, upsell_ids.clone()).await?);
    let named = s(&input, "priceId");
    let price_id = named.clone().or_else(|| upsell_ids.first().cloned());
    let Some(price_id) = price_id.filter(|p| upsell_ids.contains(p)) else {
        let message = if upsell_ids.is_empty() { "This checkout offers no upsell." } else { "This checkout does not offer that as an upsell." };
        return Err(invalid(if named.is_none() { "checkoutId" } else { "priceId" }, message).into());
    };
    let done = sql_one(
        db,
        "SELECT o.* FROM payments.orders o JOIN payments.prices a ON a.sub_account_id = o.sub_account_id AND a.account_id = o.account_id AND a.id = $4::uuid
           JOIN payments.prices b ON b.sub_account_id = a.sub_account_id AND b.account_id = a.account_id AND coalesce(b.first_price_id, b.id) = coalesce(a.first_price_id, a.id)
          WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.checkout_id = $3 AND o.source = 'upsell' AND o.lines @> jsonb_build_array(jsonb_build_object('priceId', b.id::text)) AND o.deleted_at IS NULL LIMIT 1",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), row_id.as_str(), price_id.as_str()],
    )
    .await?;
    if let Some(done) = done {
        let paid_with = sql_one(
            db,
            "SELECT * FROM payments.payments WHERE sub_account_id = $1 AND account_id = $2 AND order_id = $3 AND deleted_at IS NULL ORDER BY created_at, id LIMIT 1",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), st(&done, "id")],
        )
        .await?;
        let out = json!({ "order": seen_delivery(&ctx, &place, order_out(db, &place, &done).await?).await?, "payment": paid_with.as_ref().map_or(Value::Null, payment_out), "subscriptionId": get(&done, "subscription_id") });
        return Ok(kept(&ctx, out));
    }
    if !paid_status(&row) {
        return Err(invalid("checkoutId", "Pay the checkout first: an upsell comes after paying.").into());
    }
    let main = match s(&row, "payment_id") {
        None => None,
        Some(payment_id) => payment_row(db, &place, &payment_id, false).await?,
    };
    let paid_order = sql_one(
        db,
        "SELECT contact_id, clock_timestamp() - created_at <= interval '1 hour' AS fresh FROM payments.orders WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), s(&row, "order_id")],
    )
    .await?;
    let contact_id = paid_order.as_ref().and_then(|o| s(o, "contact_id"));
    let card_link_id = s(&row, "card_link_id");
    let (Some(contact_id), Some(card_link_id)) = (contact_id.filter(|_| main.as_ref().is_none_or(|m| st(m, "status") == "succeeded")), card_link_id) else {
        return Err(invalid("checkoutId", "This checkout was not paid by a card that was kept, so an upsell cannot go on it.").into());
    };
    if !paid_order.as_ref().is_some_and(|o| b(o, "fresh")) {
        return Err(invalid("checkoutId", "An upsell can be accepted only within an hour of paying.").into());
    }
    let link = sql_one(
        db,
        "SELECT card_id, contact_id, payment_account_id FROM payments.card_links WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), card_link_id.as_str()],
    )
    .await?;
    let Some((link, card_id)) = link.and_then(|l| s(&l, "card_id").map(|c| (l, c))) else {
        return Err(invalid("checkoutId", "The payment provider has not finished saving the card yet. Try again in a moment.").into());
    };
    let card = card_row(db, &place, &card_id).await?;
    let Some(card) = card.filter(|c| is_null(c, "removed_at") && s(c, "contact_id").as_deref() == Some(contact_id.as_str()) && get(c, "payment_account_id") == get(&link, "payment_account_id")) else {
        return Err(invalid("checkoutId", "The card this checkout was paid with is no longer saved.").into());
    };
    let account = account_of(db, &ctx.tenant, &st(&card, "payment_account_id"), false).await?;
    let Some(account) = account.filter(can_take_payments) else {
        return Err(invalid("checkoutId", "The Payment account that holds the card cannot take payments now.").into());
    };
    if input.get("quantity").map_or(1.0, numf) != 1.0 {
        return Err(invalid("quantity", "An upsell is bought as it was offered: one.").into());
    }
    let account_id = st(&account, "id");
    let mut q = upsell_quote(&ctx, &place, &deps, &row, &price_id, &account_id, true).await?;
    let gone = q.gone().map(|g| st(g, "message"));
    if gone.is_some() || q.lines.is_empty() {
        return Err(invalid("priceId", gone.unwrap_or_else(|| "That upsell is no longer for sale.".to_owned())).into());
    }
    q.confirmed(&input, None)?;
    let order_id = madops_base::ids::new_id();
    let recurring = renewing(&q);
    let subscription_id = recurring.first().map(|r| r.id.clone());
    let payment = if q.total > 0 {
        let mut asked = ChargeInput::new(&place, &account);
        asked.amount_micros = q.total;
        asked.currency = q.currency.clone();
        asked.method = "card".into();
        asked.saved_card = Some(card.clone());
        asked.contact_id = Some(contact_id.clone());
        asked.customer = contact_id.clone();
        asked.description = format!("Upsell from checkout {row_id}");
        asked.order_id = Some(order_id.clone());
        asked.subscription_id = subscription_id.clone();
        asked.checkout_id = Some(row_id.clone());
        asked.path = "checkoutId".into();
        asked.idempotency_key = Some(upsell_key(db, &place, &row_id, &price_id).await?);
        Some(charge(&ctx, &deps, &asked).await?)
    } else {
        None
    };
    start_subscriptions(&ctx, &place, &q, &recurring, Some(&contact_id), Some(&account), Some(&card_id), &row_id).await?;
    take_stock(&ctx, &place, &mut q.lines).await?;
    place_order(
        &ctx,
        &place,
        PlacedOrder {
            id: &order_id,
            checkout_id: &row_id,
            contact_id: Some(&contact_id),
            q: &q,
            pickup: false,
            coupon_code: None,
            payment_account_id: Some(account_id.clone()),
            subscription_id: subscription_id.clone(),
            source: Some("upsell"),
            form_id: None,
            paid_by: payment.iter().map(|p| st(p, "id")).collect(),
            customer: get(&row, "customer"),
            bought: payment.as_ref().is_none_or(|p| !card_waits(p)),
        },
    )
    .await?;
    if payment.as_ref().is_none_or(|p| st(p, "status") == "succeeded") {
        order_paid(&ctx, &place, &order_id, &row_id, Some(&contact_id), &q.lines, q.total, &q.currency, payment.as_ref().and_then(|p| s(p, "id")).as_deref()).await?;
        if let Some(subscription_id) = &subscription_id {
            subscription_created(&ctx, &place, subscription_id).await?;
        }
        receipt(&ctx, db, &place, ReceiptAbout { kind: "order", id: &order_id }, Some(&contact_id), Paid::Order, q.total, &q.currency, None, Some(&deps)).await?;
    }
    let Some(order) = order_by_id(db, &place, &order_id).await? else { return Err(not_found().into()) };
    Ok(json!({ "order": seen_delivery(&ctx, &place, order_out(db, &place, &order).await?).await?, "payment": payment.as_ref().map_or(Value::Null, payment_out), "subscriptionId": subscription_id }))
}

async fn checkout_close(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let reference = get(&input, "reference");
    if ctx.via.last().is_none_or(|caller| caller != "activity-log.undo") {
        own_reference(&ctx, reference, "closes the checkouts of what it sells")?;
    }
    let (place, given_away) = (place_of(&ctx)?, b(&input, "givenAway"));
    let by_platform = ctx.tenant.principal.kind == PrincipalKind::System;
    let mut closed = close_checkouts(&ctx, &place, reference, !by_platform, given_away).await?;
    closed.retain(|c| given_away || st(c, "status") != "closed");
    for (checkout, payment_id) in closed.iter().filter_map(|c| Some((c, s(c, "waiting")?))) {
        if is_null(checkout, "payment_account_id") {
            end_awaited_cash(&ctx, &*deps(&ctx)?, &place, &payment_id, given_away).await?;
        } else if given_away {
            call_off_open(&ctx, &*deps(&ctx)?, &place, &payment_id, true).await?;
        }
    }
    let closed = closed.len();
    let out = json!({ "closed": closed });
    Ok(if closed == 0 { kept(&ctx, out) } else { out })
}

pub async fn close_checkouts(ctx: &Ctx, place: &Place, reference: &Value, cash: bool, given_away: bool) -> Result<Vec<Value>, Error> {
    let db = db_of(ctx)?;
    let rp = row_place(place);
    let found = sql_rows(
        db,
        &format!(
            "SELECT c.id, c.status, p.id AS waiting, p.payment_account_id FROM payments.checkouts c
             LEFT JOIN payments.payments p ON p.sub_account_id = c.sub_account_id AND p.account_id = c.account_id AND p.id = c.payment_id
               AND p.status = 'processing' AND p.deleted_at IS NULL AND (p.payment_account_id IS NOT NULL OR ($4 AND {AWAITS_BY_HAND_SQL}))
            WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.deleted_at IS NULL AND (c.status IN ('open', 'abandoned', 'failed') OR (c.status IN ('paid', 'recovered', 'closed') AND p.id IS NOT NULL) OR ($5 AND c.status = 'closed' AND c.given_away_at IS NULL))
              AND (c.created_at > now() - (payments.page_expiry() - now()) OR ($5 AND p.id IS NOT NULL))
              AND (c.reference = $3::jsonb OR c.items @> jsonb_build_array(jsonb_build_object('charge', jsonb_build_object('reference', $3::jsonb))))
            ORDER BY c.id FOR UPDATE OF c"
        ),
        params![place.sub_account_id.as_str(), place.account_id.as_str(), stringify(&json!({ "kind": get(reference, "kind"), "id": get(reference, "id") })), cash, given_away],
    )
    .await?;
    for f in found.iter().filter(|f| given_away || st(f, "status") != "closed") {
        let id = st(f, "id");
        let before = snap(db, "checkout", &rp, &id, false).await?;
        db.query(
            "UPDATE payments.checkouts SET status = 'closed', given_away_at = coalesce(given_away_at, CASE WHEN $4 THEN now() END), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str(), given_away],
        )
        .await?;
        log_row(ctx, "checkout", &rp, &id, before.as_ref()).await?;
        if let Some(payment_id) = s(f, "waiting") {
            record_event(ctx, CLOSED_WAITING, None, "payment", &payment_id, json!({ "checkoutId": id, "paymentId": payment_id }));
        }
    }
    Ok(found)
}

pub fn reference_schema() -> madops_base::z::Schema {
    use madops_base::z;
    z::object([("kind", z::string().regex(r"^[a-z-]+\.[a-z-]+$", None)), ("id", crate::schemas::id())])
}

fn close_tool(name: &'static str, principals: Vec<PrincipalKind>, nested_in: Vec<&'static str>, title: &'static str, description: &'static str) -> Tool {
    use madops_base::z;
    pay_tool(
        RoleAction::Edit,
        Tool {
            name,
            title,
            description,
            input: z::object([("reference", reference_schema()), ("givenAway", z::boolean().optional().describe("What it sells goes to someone else: no page of it opens again, and a payment still with the payer's bank is called off, or this is refused; one that went through stays."))]),
            output: z::object([("closed", z::number().int().nonnegative())]),
            tables: vec!["payments.checkouts"],
            action_class: ActionClass::Reversible,
            principals,
            nested_in: Some(nested_in),
            examples: vec![json!({ "reference": { "kind": "calendars.booking", "id": crate::schemas::EXAMPLE_ID } })],
            handler: handler(checkout_close),
            ..Tool::default()
        },
    )
}

pub fn tools() -> Vec<Tool> {
    use crate::schemas::{EXAMPLE_ID, bank_check, checkout, checkout_page as checkout_page_schema, checkout_status, customer, id, link_item, local_date, money_input_schema, money_schema, order, page, page_input, payment, payment_link, postal_address, sold_tax_schema, transaction, trial_terms};
    use madops_base::record::schemas::{FILTER, json_param};
    use madops_base::z;
    let close_principals = {
        let mut all = PRINCIPALS.to_vec();
        all.push(PrincipalKind::Visitor);
        all.push(PrincipalKind::LiveAiAgent);
        all
    };
    vec![
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.trials.used",
                title: "Which free trials a person has had",
                description: "From inside memberships.catalogue.list only: of these products, those whose free trial this Contact has had, counted by their email as the checkout counts it.",
                input: z::object([("contactId", id()), ("productIds", z::array(id()))]),
                output: z::object([("productIds", z::array(id()))]),
                tables: vec![],
                action_class: ActionClass::Read,
                principals: vec![PrincipalKind::User, PrincipalKind::Member],
                nested_in: Some(vec!["memberships.catalogue.list"]),
                examples: vec![json!({ "contactId": EXAMPLE_ID, "productIds": [EXAMPLE_ID] })],
                handler: handler(trials_used),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.buyers.near",
                title: "Who a purchase ties a Contact to",
                description: "From inside the likely duplicates of Contacts only: the latest 1,000 paid checkouts with a phone, each with who paid, the Contact its payment link had been sent to and the phone typed; with contactId, those that name this Contact or one of these phones.",
                input: z::object([("contactId", id().optional()), ("phones", z::array(z::string()).optional())]),
                output: z::object([("paid", z::array(z::object([("contactId", id()), ("sentTo", z::string().nullable()), ("phone", z::string().nullable())])))]),
                tables: vec![],
                action_class: ActionClass::Read,
                nested_in: Some(vec!["contacts.get", "contacts.duplicates.maybe", "contacts.duplicates.list", "contacts.duplicates.dismiss"]),
                examples: vec![json!({ "contactId": EXAMPLE_ID, "phones": [] })],
                handler: handler(buyers_near),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Create,
            Tool {
                name: "payments.links.create",
                title: "Make a payment link",
                description: "Makes a shareable payment page for catalogue items, optionally letting the buyer choose the quantity between a least and a most, on a Payment account (the default for new sales unless named), with a name staff pick it by.",
                input: z::object([("name", z::string().trim().min(1).max(200).optional()), ("items", z::array(link_item()).min(1)), ("paymentAccountId", id().optional())]),
                output: payment_link(),
                tables: vec!["payments.links"],
                action_class: ActionClass::Reversible,
                examples: vec![json!({ "name": "Whitening deposit", "items": [{ "priceId": EXAMPLE_ID, "quantity": 1 }] })],
                handler: handler(link_create),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: "payments.links.update",
                title: "Change a payment link",
                description: "Switches a payment link off or on, renames it, or changes its items. A link switched off says it no longer works; name null takes its name away.",
                input: z::object([
                    ("id", id()),
                    ("name", z::string().trim().min(1).max(200).nullable().optional()),
                    ("active", z::boolean().optional()),
                    ("items", z::array(link_item()).min(1).optional()),
                ]),
                output: payment_link(),
                tables: vec!["payments.links"],
                action_class: ActionClass::Reversible,
                examples: vec![json!({ "id": EXAMPLE_ID, "active": false })],
                handler: handler(link_update),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Create,
            Tool {
                name: "payments.carts.update",
                visitor: Some(visitor(|input: &Value| match input.get("id") {
                    Some(id) => token_of("payments.cart", Some(id)),
                    None => arr(input, "items").first().and_then(|i| token_of("payments.price", i.get("priceId"))),
                })),
                title: "Fill a store cart",
                description: "A visitor's store cart: with no id it starts one. The items given replace the cart's items, each at the price it has now.",
                input: z::object([
                    ("id", id().optional()),
                    ("items", z::array(z::object([("priceId", id()), ("variantId", id().optional()), ("quantity", z::whole_number_in(Some(1.0), None))]))),
                ]),
                output: z::object([
                    ("id", id()),
                    ("items", z::array(z::object([("priceId", id()), ("variantId", id().nullable()), ("quantity", z::number().int()), ("unitAmount", money_schema())]))),
                    ("total", money_schema()),
                ]),
                tables: vec!["payments.carts"],
                action_class: ActionClass::Reversible,
                principals: staff_and_visitors(),
                examples: vec![json!({ "items": [] })],
                handler: handler(cart_update),
                ..Tool::default()
            },
        ),
        to_payer(pay_tool(
            RoleAction::Create,
            Tool {
                name: "payments.checkouts.create",
                visitor: Some(VisitorEntry {
                    may_call: [&PRICED_WITH[..], &[PAGE_PLACE]].concat(),
                    ..visitor(|input: &Value| {
                        if let Some(token) = input.get("linkToken") {
                            return token_of("payments.link", Some(token));
                        }
                        if let Some(cart) = input.get("cartId") {
                            return token_of("payments.cart", Some(cart));
                        }
                        arr(input, "items").first().and_then(|i| i.get("priceId")).and_then(|p| token_of("payments.price", Some(p)))
                    })
                }),
                includes: [&PRICED_WITH[..], &[PAGE_PLACE]].concat(),
                title: "Start a checkout",
                description: "A visitor starts a checkout from a payment link (its token), a store cart, or the items an order form sells (bumps are further items), with their details and a coupon code. It shows what changed since the cart was filled. Another module selling its own item (an appointment) starts one nested, with lines it prices itself and the reference Payments reports the payment to. The price of an Offer's plan with a free trial costs nothing today, and its first payment is taken on the day the trial ends (the line's trial says when and how much); a buyer who already had one of that Offer pays from today. An Offer that has closed is no longer sold. A checkout that sells an Offer, however it is started, offers that Offer's upsell once paid and leads its buyer on to the Client Portal; it is refused while the portal is closed. cameFrom is the page the buyer came from, with the campaign, ad or affiliate parameters of its address, and what led them there (referrer): the checkout keeps it, and every payment and refund of the sale counts there in reports.",
                input: z::object([
                    ("linkToken", bearer_text(z::string()).optional()),
                    ("linkMark", z::string().max(60).optional().describe("The c of a payment link's address: the mark of the Contact a message sent it to. The order is theirs when the payer gives their name, and an email and phone no other Contact has.")),
                    ("cartId", id().optional()),
                    (
                        "items",
                        z::array(z::union(vec![
                            z::object([("priceId", id()), ("variantId", id().optional()), ("quantity", z::whole_number_in(Some(1.0), None).default(1)), ("agreed", z::object([("name", z::string().trim().min(1).max(500)), ("amount", money_input_schema()), ("tax", sold_tax_schema().describe("What of the amount is tax. It stays, whatever the rate is now.")), ("reference", reference_schema())]).optional().describe("Only from the module that sells it, inside its own call: what it was agreed to be sold for, once, whatever its price is now."))]),
                            z::object([
                                ("amount", money_input_schema()),
                                ("name", z::string().trim().min(1).max(500)),
                                ("reference", reference_schema()),
                                ("quantity", z::whole_number_in(Some(1.0), None).default(1)),
                                ("rest", crate::schemas::rest_to_pay().optional()),
                                ("dates", z::array(crate::schemas::local_date()).max(400).optional().describe("The days it pays for, as those of a series of appointments: the payer sees them.")),
                                ("payNow", z::boolean().optional().describe("The payer pays it online there and then: cash, cheque and transfer are not offered to them.")),
                            ]),
                        ]))
                        .optional(),
                    ),
                    ("customer", customer().optional()),
                    ("couponCode", z::string().optional()),
                    ("reference", reference_schema().optional()),
                    ("shipping", z::boolean().optional()),
                    ("delivery", delivery_input().optional().describe("Who gets the order, where, on which day and the words for its card, as the form of the module that sells it asked.")),
                    ("paymentAccountId", id().optional()),
                    ("contactId", id().optional()),
                    ("upsell", z::array(id()).min(1).max(10).optional()),
                    ("returnUrl", z::url_with(Some("^https$"), None).max(2000).optional()),
                    ("cameFrom", z::object([("page", z::string().max(2000)), ("referrer", z::string().max(2000).optional()), ("formId", id().optional())]).optional()),
                ]),
                output: checkout().extend([
                    ("asksOnPage", z::boolean().describe("Its pay page still has to ask the buyer how to deliver it or which option they want, also when nothing is left to pay.")),
                    ("expiresAt", crate::schemas::instant().describe("Until when its page takes the payment.")),
                ]),
                tables: vec!["payments.checkouts"],
                action_class: ActionClass::Reversible,
                principals: staff_and_visitors(),
                examples: vec![json!({ "items": [{ "priceId": EXAMPLE_ID, "quantity": 1 }], "customer": { "email": "ada@example.com" } })],
                handler: handler(checkout_create),
                ..Tool::default()
            },
        )),
        to_payer(pay_tool(
            RoleAction::Create,
            Tool {
                name: "payments.checkouts.update",
                visitor: Some(VisitorEntry { may_call: PRICED_WITH.to_vec(), ..visitor_on("payments.checkout", "id") }),
                includes: PRICED_WITH.to_vec(),
                title: "Change an open checkout",
                description: "What the payer chooses on the pay page before paying: which option of a product, how many (within what the seller allows; 0 takes a cart's item out), and a code. A coupon's code is kept on the checkout and taken off its total; code null takes it away. A gift card's code changes nothing here: giftCard answers what is left on it, and it is spent by paying with it (payments.checkouts.complete, giftCardCode). email, phone, firstName and lastName are the payer's as they type them: they are kept on the checkout, so one left unpaid can be followed up, and a coupon limited per customer and a free trial, one per person, are priced for them. The total answered is without shipping.",
                input: z::object([
                    ("id", id()),
                    ("items", z::array(z::object([("lineId", id()), ("variantId", id().optional()), ("quantity", z::whole_number_in(Some(0.0), None).optional())])).max(200).optional()),
                    ("code", proof_secret(z::string().max(100), None).nullable().optional()),
                    ("email", z::string().max(320).optional()),
                    ("phone", z::string().max(64).optional()),
                    ("firstName", z::string().max(200).optional()),
                    ("lastName", z::string().max(200).optional()),
                ]),
                output: z::object([("checkout", checkout()), ("giftCard", z::object([("balance", money_schema())]).nullable())]),
                tables: vec!["payments.checkouts"],
                action_class: ActionClass::Reversible,
                principals: staff_and_visitors(),
                attempt_limits: vec![codes_tried()],
                examples: vec![json!({ "id": EXAMPLE_ID, "code": "SPRING10" })],
                handler: handler(checkout_update),
                ..Tool::default()
            },
        )),
        to_payer(pay_tool(
            RoleAction::Create,
            Tool {
                name: "payments.checkouts.complete",
                visitor: Some(VisitorEntry { may_call: [&["contacts.upsert"][..], &PRICED_WITH[..], &REPORT_TOOLS[..]].concat(), ..visitor_on("payments.checkout", "id") }),
                title: "Pay a checkout",
                description: "Checks stock, prices, the coupon, shipping and tax again, then charges the card (or a gift card), makes the order, starts a subscription for a recurring price and sends a receipt. A recurring price with a free trial needs a card, which is kept and not charged for it: its subscription runs at once, and its first payment is taken on the day the trial ends. An Offer that closed since is refused. A total, or what is paid after a trial, that changed since the payer saw it is refused until they confirm it. A checkout of a payment link, a cart or a form that asks for delivery, where it sells what ships and the store has a shipping rate, needs a shippingRateId and the customer's address, a deliveryDay where that rate delivers on certain days, or pickup where a pickup rate is offered. Where the store's Payment account passes on a processing fee for cards, the payer's card on the page (a visitor's call) is charged the fee on top of what it pays (the total less a gift card's part; never more than 10% of it), which the payer confirms (confirmFee) as the page shows it for the card (one lower now is charged as it is now, one higher refused); a manual method and a staff caller bear none, and the order's total never includes it. A repeat of the same checkout charges once. When the card's bank asks the payer for its own check (3D Secure), the payment waits for it: `checks` lists the provider's pages to show the payer in turn (the card kept for renewals first, then the payment), and payments.checkout-pages.checked then settles it on the provider's word. Where nothing is charged today, nothing starts before the card is kept: the answer has checks and no order, and the same call with checked, once the payer passed the bank's check, places it. With method (cash, check or bank-transfer, one the Sub-account has switched on) in place of a card, nothing is charged: the order is placed unpaid with a payment that waits, the payer is shown how to pay, and staff mark it paid or call it off (payments.orders.mark-paid, payments.orders.mark-unpaid); a checkout that sells a recurring price needs a card, and an upsell is offered only to who paid by one. An order that waits that way can still be paid here later, as it was placed (nothing is priced again): with a card at any time, charged for what is left to pay; or, once it gave its stock back after waiting too long, with method again, which holds the stock for the same days anew. Either takes back the stock it gave up first, and is refused naming the item when too few are left.",
                input: z::object([
                    ("id", id()),
                    ("card", not_a_guess(z::string()).optional()),
                    ("method", crate::manual_methods::manual_method_kind().optional()),
                    ("giftCardCode", proof_secret(z::string(), None).optional()),
                    ("shippingRateId", id().optional()),
                    ("pickup", z::boolean().optional()),
                    ("deliveryDay", local_date().optional().describe("The day the buyer chose, where the shipping rate delivers on certain days.")),
                    ("customer", customer().optional()),
                    ("gifts", gifts_input().optional()),
                    ("confirmTotal", money_input_schema().optional()),
                    (
                        "confirmItems",
                        z::array(z::object([("lineId", id()), ("quantity", z::number().int())]))
                            .optional()
                            .describe("The lines as the payer was shown them; refused when a line or its quantity is another one now. Needed when a line was cut to what is left in stock."),
                    ),
                    ("confirmTrials", z::array(trial_terms(money_input_schema())).optional().describe("Each line's free trial as the payer was shown it, in order; refused when what is paid after one, or an earlier first day, changed since.")),
                    ("checked", z::boolean().optional().describe("The payer has passed the bank's check this checkout answered with no order: send the same card again with it, to place the order.")),
                    ("confirmAgreement", z::string().optional().describe("The agreement the payer was shown beside the card (payments.checkout-pages.get's agreement), word for word, or empty when it had none: refused when what renews is something else now, and a card is kept for the rest of a deposit only with it.")),
                    ("confirmGiftCard", money_input_schema().optional().describe("What the payer was shown the gift card pays; refused when it pays another amount now.")),
                    (
                        "confirmFee",
                        money_input_schema().optional().describe(
                            "The processing fee the payer was shown for the card (payments.checkout-pages.get's processingFee), where the store's Payment account passes one on for cards: needed to pay by card when there is one, and refused when the card's fee is now more (it went up since). A fee that went down or was switched off since, or a manual method's (none), is charged as it is now, the lower.",
                        ),
                    ),
                ]),
                output: z::object([("checkout", checkout()), ("order", order().nullable()), ("payment", payment().nullable()), ("checks", z::array(bank_check()))]),
                tables: vec![
                    "payments.checkouts",
                    "payments.orders",
                    "payments.payments",
                    "payments.variants",
                    "payments.gift_cards",
                    "payments.coupons",
                    "payments.subscriptions",
                    "payments.sequences",
                    "payments.refunds",
                    "payments.card_links",
                ],
                action_class: ActionClass::Compensatable,
                includes: [&[SEND_MESSAGE][..], &PRICED_WITH[..], &REPORT_TOOLS[..]].concat(),
                principals: staff_and_visitors(),
                attempt_limits: vec![codes_tried()],
                examples: vec![json!({ "id": EXAMPLE_ID, "card": "tok_fake_visa" })],
                handler: handler(checkout_complete),
                ..Tool::default()
            },
        )),
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.checkouts.list",
                title: "List checkouts",
                description: "Checkouts, newest first: open, awaiting-payment (its order waits to be paid by cash, cheque or bank transfer), paid, failed, abandoned and recovered, with a filter on their fields. abandoned also gives those whose payment was refused later (they say failed), and leaves out what the same person has bought since: the same form sent again and paid, or one of its products. For a form's checkout, reference names its answers: sites.submissions.of-contact reads them by that id.",
                input: page_input().extend(checkout_filters()),
                output: page("checkouts", checkout().extend([("id", id().nullable()), ("payUrl", z::string().nullable()), ("reference", reference_schema().nullable().describe("What it pays for: a form's answers (sites.submission), an appointment or an offer."))])),
                tables: vec![],
                action_class: ActionClass::Read,
                examples: vec![json!({ "status": "abandoned" })],
                includes: PRICED_WITH.to_vec(),
                handler: handler(checkout_list),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.orders.list",
                title: "List orders",
                description: "Orders, newest first, with where each came from (source: none for a checkout's own order, upsell, or an import's name), by id, Contact, date (from, to), status, fulfilment, source, day of delivery, or words in the number, an item's description or the Contact's name or email; sort by number, status, fulfilment, total or createdAt. An id from another Sub-account is simply absent, as for one that never existed.",
                input: crate::listing::list_input().extend(order_filters()),
                output: page("orders", order()),
                tables: vec![],
                action_class: ActionClass::Read,
                examples: vec![json!({})],
                handler: handler(order_list),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: "payments.orders.fulfil",
                title: "Fulfil an order",
                description: "Marks items of an order fulfilled: sent, or ready to collect when the order is a pickup. tracking adds a parcel's number, then or later (leave lines out), and with replaces puts it in place of a wrong one. With notify, tells the customer by email what went out and its tracking link, or that the order is ready with the business's address and hours, and in short by text when they have no email address; a tracking number they were told is not sent again on its own.",
                input: z::object([
                    ("id", id()),
                    ("lines", z::array(z::object([("lineId", id()), ("quantity", z::whole_number_in(Some(1.0), None))])).default(json!([]))),
                    ("tracking", z::object([("carrier", z::string().optional()), ("number", z::string().trim().min(1)), ("replaces", z::string().optional())]).optional()),
                    ("notify", z::boolean().default(false)),
                ]),
                output: order(),
                tables: vec!["payments.orders"],
                action_class: ActionClass::Reversible,
                includes: vec![SEND_MESSAGE],
                examples: vec![json!({ "id": EXAMPLE_ID, "lines": [{ "lineId": EXAMPLE_ID, "quantity": 1 }] })],
                handler: handler(order_fulfil),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: "payments.orders.update",
                title: "Change an order's delivery or email",
                description: "Changes who gets an order, where, on which day and the words for its card, until everything in it is sent. What is left out stays; an empty text clears it, and an address replaces the whole address. The packing slip and the list by day of delivery follow. Nobody is told, and nothing is charged or refunded: where the new address costs another price to deliver to or no shipping rate serves it, or the rate doesn't deliver on that day, it is refused with that reason, and saved when sent again with anyway, which a person decides. email corrects where the order's own mail (receipt, shipping, refunds) goes from now on, also once everything is sent, and for the orders bought in the same checkout: nothing already sent goes again, and neither the Contact nor a booking's messages change.",
                input: z::object([("id", id()), ("delivery", delivery_input().optional()), ("email", z::string().trim().max(320).optional().describe("Where this order's mail goes from now on. Give it without delivery.")), ("anyway", z::boolean().default(false).describe("Saves it although the delivery costs another price there, isn't served or doesn't come that day."))]),
                output: order(),
                tables: vec!["payments.orders", "payments.checkouts"],
                action_class: ActionClass::Reversible,
                examples: vec![json!({ "id": EXAMPLE_ID, "delivery": { "name": "Jess Hart", "note": "Happy birthday" } })],
                handler: handler(order_update),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.transactions.list",
                title: "List transactions",
                description: "Payments, refunds and payouts (money paid out of a Payment account, such as an affiliate's commissions, with the module's own payout it pays as its reference) from the payments ledger, newest first, with their Payment account and its provider, method, status, Contact and where each came from (source); a payment also answers what was refunded, what can still be refunded, the tip and the processing fee inside its amount and its dispute; a refund answers the share of a processing fee it gave back. By date (from, to), Contact, invoice, kind, status, method, source, provider, or words in the Contact's name or email; sort by at, amount, status or method. A Role limited to assigned Records shows only its Contacts' transactions. From Account scope, the payments other Accounts made the Account itself (a Snapshot it sold).",
                input: crate::listing::list_input().extend(transaction_filters()),
                output: page("transactions", transaction()),
                scope: ToolScope::Either,
                tables: vec![],
                action_class: ActionClass::Read,
                examples: vec![json!({}), json!({ "status": "succeeded", "method": "card" })],
                handler: handler(transactions_list),
                ..Tool::default()
            },
        ),
        export_tool(
            "payments.checkouts.export",
            ExportKind::Checkouts,
            z::object([("status", checkout_status().default("abandoned")), ("filter", json_param(FILTER.clone()).optional())]),
            "Export checkouts",
            "Exports to CSV the checkouts payments.checkouts.list shows for the same status (abandoned unless named) and filter. Every bulk export by an agent waits for a person.",
        ),
        export_tool(
            "payments.orders.export",
            ExportKind::Orders,
            order_listed(),
            "Export orders",
            "Exports to CSV the orders payments.orders.list shows for the same filters (ids, Contact, dates, status, fulfilment, source, words) in the same order, totals as decimals in their currency. Every bulk export by an agent waits for a person.",
        ),
        export_tool(
            "payments.transactions.export",
            ExportKind::Transactions,
            transaction_listed(),
            "Export transactions",
            "Exports to CSV the payments, refunds and payouts payments.transactions.list shows for the same filters (Contact, invoice, subscription, dates, kind, status, method, source, provider, words) in the same order, amounts and fees as decimals in their currency. Every bulk export by an agent waits for a person.",
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: ABANDON_TOOL,
                title: "Mark abandoned checkouts",
                description: "For the platform's timers only: marks this Sub-account's checkouts that have an email or a phone and stayed unpaid past their quiet period, also after the provider refused their payment, abandoned, 200 a run, each once, finds or adds the Contact who typed them, and raises payments.checkout.abandoned for each. A payment after makes one recovered.",
                input: madops_base::seams::engine::due_event(),
                output: z::object([("abandoned", z::number().int().nonnegative())]),
                tables: vec!["payments.checkouts"],
                action_class: ActionClass::Irreversible,
                undo: UndoRule::none("An abandoned checkout closes as recovered when it is paid."),
                principals: vec![PrincipalKind::System],
                platform_calls: [&["contacts.upsert"][..], &PRICED_WITH[..]].concat(),
                examples: vec![json!({
                    "eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b",
                    "type": "payments.checkouts-abandon",
                    "recordKind": null,
                    "recordId": null,
                    "data": {},
                    "activityId": null,
                    "occurredAt": "2027-02-04T00:00:00.000Z",
                })],
                handler: handler(checkout_abandon),
                ..Tool::default()
            },
        ),
        to_payer(pay_tool(
            RoleAction::Create,
            Tool {
                name: UPSELL_TOOL,
                visitor: Some(VisitorEntry { may_call: PRICED_WITH.to_vec(), ..visitor_on("payments.checkout", "checkoutId") }),
                title: "Accept a one-click upsell",
                description: "Within an hour of paying a checkout by card, buys one of the prices it offers as upsells (upsell on payments.checkouts.create, which only the seller names; priceId, else the first offered), one of it, on the card it was paid with, which the payer agreed to as they paid, with nothing typed again: priced from the catalogue then with tax from the checkout's address, charged once, as an order of its own (placed and paid) with its receipt, and a subscription on that card for a recurring price. An Offer's plan with a free trial costs nothing today, as at a checkout, and one whose Offer has closed is refused. Accepting the same price again answers the order it made.",
                input: z::object([
                    ("checkoutId", id()),
                    ("priceId", id().optional()),
                    ("quantity", z::whole_number_in(Some(1.0), Some(100.0)).optional()),
                    ("confirmTotal", money_input_schema().optional().describe("What the payer was shown it costs today; refused when it changed since.")),
                    ("confirmTrials", z::array(trial_terms(money_input_schema())).optional().describe("Its free trial as the payer was shown it; refused when what is paid after it, or an earlier first day, changed since.")),
                ]),
                output: z::object([("order", order()), ("payment", payment().nullable()), ("subscriptionId", id().nullable())]),
                tables: vec!["payments.orders", "payments.payments", "payments.subscriptions", "payments.sequences", "payments.variants", "payments.gift_cards"],
                action_class: ActionClass::Irreversible,
                undo: UndoRule::none("An upsell paid is refunded with payments.refunds.create, and its subscription cancelled; the receipt sent stays sent."),
                includes: [&[SEND_MESSAGE][..], &PRICED_WITH[..]].concat(),
                principals: vec![PrincipalKind::User, PrincipalKind::Visitor],
                examples: vec![json!({ "checkoutId": EXAMPLE_ID })],
                handler: handler(upsell_accept),
                ..Tool::default()
            },
        )),
        to_payer(pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.checkout-pages.get",
                visitor: Some(VisitorEntry { may_call: [&BUSINESS_LOOK_CALLS[..], &[OFFERS_SOLD, REFUND_TERM], &PRICED_WITH[..]].concat(), ..visitor_on("payments.checkout", "checkoutId") }),
                includes: [&BUSINESS_LOOK_CALLS[..], &PRICED_WITH[..]].concat(),
                title: "Open a checkout's pay page",
                description: "What a checkout's hosted pay page shows (its payUrl): who sells, its lines with what each sells (sold), discount, shipping, tax and total, the payment provider's own card fields while it is unpaid and its store can take cards (the card is typed only there, then paid with payments.checkouts.complete), the words the payer agrees to by paying when the card is kept for its subscriptions' renewals or an upsell (agreement), where the page sends the payer once it is paid, and the bank check its payment still waits for when the provider holds it for the payer (check; then payments.checkout-pages.checked). While the checkout of a payment link, a cart or a form that asks for delivery is unpaid and sells what ships where the store has a shipping rate (ships), the payer gives the address and chooses a rate or pickup: sent here (address, shippingRateId, pickup), the checkout is priced with them (its shipping options, shipping, tax and total), the total they then confirm when paying. choices says what the payer can still choose, with payments.checkouts.update: a product's option and how many.",
                input: z::object([
                    ("checkoutId", id()),
                    ("address", json_param(postal_address()).optional().describe("Where the payer ships it, which an open checkout is priced at (its shipping options and tax).")),
                    ("shippingRateId", id().optional().describe("The shipping rate the payer chose (one of the checkout's shippingOptions), priced into an open checkout's total.")),
                    ("pickup", z::query_boolean().optional().describe("The payer picks it up, where a pickup rate is offered.")),
                ]),
                output: checkout_page_schema(),
                tables: vec![],
                action_class: ActionClass::Read,
                principals: staff_and_visitors(),
                examples: vec![json!({ "checkoutId": EXAMPLE_ID })],
                handler: handler(checkout_page),
                ..Tool::default()
            },
        )),
        close_tool(
            CLOSE_TOOL,
            close_principals,
            vec!["calendars.bookings.cancel", "calendars.bookings.create", "calendars.bookings.update", "calendars.classes.cancel", "calendars.bookings.mark-unpaid", "activity-log.undo"],
            "Close the checkouts of a cancelled sale",
            "Only inside the call of the module whose sale it is, as it cancels it or its price changes: closes every checkout not paid yet (open or abandoned, its page still live) with a line or a reference naming what it sells, so its pay page and payments.checkouts.complete refuse it from then on. One that waits for cash closes too, and that cash is no longer awaited. One paid, already closed, or with its card payment on its way stays as it is. Answers how many it closed.",
        ),
        close_tool(
            CLOSE_FOUND_TOOL,
            vec![PrincipalKind::System],
            vec!["calendars.bookings.erased.follow"],
            "Close the checkouts of a sale the platform cancelled",
            "Only inside the platform's own job of the module whose sale it is, as it cancels it (an erased Contact's bookings): closes every checkout not paid yet (open or abandoned, its page still live) with a line or a reference naming what it sells, so its pay page and payments.checkouts.complete refuse it from then on. One paid, already closed, or with its payment on its way stays as it is. Answers how many it closed.",
        ),
    ]
}
