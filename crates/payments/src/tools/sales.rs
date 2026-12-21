// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use madops_base::context::{CallResult, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::json::{iso_ms, same_value, stringify};
use madops_base::kit::{NewPublicToken, add_public_token};
use madops_base::params;
use madops_base::record::{
    CreatedBy, ExportFound, ExportHolds, FileOwner, FindExport, HeldKeys, LoadFields, MadeBy, OwnedFile, PRINCIPALS, Place, SeesObjectsHook, acting_user, add_owned_file, assignment_visibility,
    export_owner, hidden_keys, holds_json, load_fields, may_do, phone_country, read_holds, records_with, to_csv,
};
use madops_base::seams::payment_providers::{CardFieldsRequest, CardSetupRequest, FoundCharge, KeepCard};
use madops_base::shared::email_layout::{EmailBlock, email_blocks_html, email_blocks_text};
use madops_base::shared::js::{to_lower, trim};
use madops_base::shared::phone::normalise_phone;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, PublicToken, RoleAction, SensitiveKind, Sensitivity, Tool, ToolScope, UndoRule, VisitorEntry, handler};
use serde_json::{Map, Value, json};

use crate::card_link_store::{CardLinkAsked, business_name, confirm_card_setup, make_card_link};
use crate::checkout_theme::{business_logo, checkout_theme};
use crate::common::{
    MODULE, Message, Named, PageLinks, RowPlace, SEND_MESSAGE, account_of, business_event, can_take_payments, contact_info, db_of, gave_way, invalid,
    lock_under, log_row, masked_gift_code, next_number, not_found, page_expiry, page_links, pay_tool, payable_on, place_of, provider_error, provider_name,
    provider_of, record_event, retake_under, sales_account, send_to_contact, settings_of, snap, sql_one, sql_rows, staff_and_visitors, still_live, table_of,
    take_referenced, to_payer, visitor_on, visitor_page_on,
};
use crate::coupons::{CouponCustomer, coupon_fits, coupon_for, coupon_off, redeem_coupon, release_coupon};
use crate::deps::{Deps, deps};
use crate::ledger::{ChargeInput, ReceiptAbout, RecordInput, charge, disputes_of, provider_word, receipt, record, refund, refundable_micros};
use crate::listing::{Read, Sorted, contact_words, holds_words, page_of, read, sorted};
use crate::manual_methods::{awaits_by_hand, checkout_status_sql, is_manual_method, keep_release, manual_methods, offered_manual_methods, release_at, release_days_in};
use crate::money::{add, allot, format, is_whole_minor, money, subtract, sum, times};
use crate::processing_fees::{CHECKOUT_FEE_METHODS, confirmed_fee, fee_shown, payer_fee, payer_on_page};
use crate::references::{REPORT_TOOLS, report_paid, report_takes};
use crate::renewals::{keep_renewal, period_after};
use crate::store::{REFUNDING_SQL, card_row, order_line_out, order_out, orders_out, payment_out, payment_row, refunded_of, selling_price, shipping_out, variant_unit};
use crate::tax::{Buyer, TaxBook, TaxBookOptions, buyer_at, sale_tax, start_basis, tax_book};
use crate::tools::subscriptions::{end_unpaid_checkout, end_unpaid_subscription, subscription_created};
use crate::util::{arr, b, day_of_ms, filled, get, ids, is_null, iso, iso_or_empty, js_join, js_string, js_values, n, numf, s, st, strings, unique};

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
    refused: Option<String>,
}

async fn buyer_contact(ctx: &Ctx, customer: &Value) -> Result<BuyerFound, Error> {
    let email = s(customer, "email").map(|e| trim(&e).to_owned()).filter(|e| !e.is_empty());
    let phone = s(customer, "phone").map(|p| trim(&p).to_owned()).filter(|p| !p.is_empty());
    if email.is_none() && phone.is_none() {
        return Ok(BuyerFound { id: None, refused: None });
    }
    let mut ask = Map::new();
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
    ask.insert("fillBlankName".into(), json!(true));
    match ctx.tools().call("contacts.upsert", Value::Object(ask)).await? {
        CallResult::Ok { data, .. } => Ok(BuyerFound { id: s(get(&data, "contact"), "id"), refused: None }),
        CallResult::Err(error) => {
            if error.code != ErrorCode::InvalidInput {
                return Ok(BuyerFound { id: None, refused: None });
            }
            let refused = error.fields.as_ref().and_then(|f| f.first()).map_or_else(|| error.message.clone(), |f| f.message.clone());
            Ok(BuyerFound { id: None, refused: Some(refused) })
        }
    }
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
    sql_one(db, &sql, params![place.sub_account_id.as_str(), place.account_id.as_str(), id.or(token)]).await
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
        "charge": { "name": get(item, "name"), "amountMicros": get(amount, "amountMicros"), "currency": get(amount, "currency"), "reference": get(item, "reference") },
    }))
}

fn own_reference(ctx: &Ctx, reference: &Value, what: &str) -> Result<(), ToolError> {
    let caller = ctx.via.last().map_or("", String::as_str);
    let kind = st(reference, "kind");
    let module = kind.split('.').next().unwrap_or("");
    if module.is_empty() || !caller.starts_with(&format!("{module}.")) {
        let who = if module.is_empty() { "the module it names" } else { module };
        return Err(ToolError::new(ErrorCode::Forbidden, format!("Only {who} {what}, inside its own call; sell a price from the catalogue instead.")));
    }
    Ok(())
}

fn card_agreement(business: &str, recurring: usize, upsells: bool) -> Option<String> {
    let renewals = (recurring > 0).then(|| format!("{} renewals until I cancel", if recurring > 1 { "these subscriptions'" } else { "this subscription's" }));
    let offers = upsells.then(|| "an offer I accept after paying".to_owned());
    if renewals.is_none() && offers.is_none() {
        return None;
    }
    let parts: Vec<String> = [renewals, offers].into_iter().flatten().collect();
    Some(format!("I agree that {} may charge this card for {}.", if business.is_empty() { "this business" } else { business }, parts.join(", and for ")))
}

struct Meta {
    product_id: String,
    recurring: Option<(String, i64)>,
    untaxed: bool,
}

struct Quote {
    lines: Vec<Value>,
    meta: Vec<Meta>,
    items: Vec<Value>,
    changes: Vec<Value>,
    currency: String,
    subtotal: i64,
    discount: i64,
    shipping: Option<i64>,
    tax: i64,
    total: i64,
    options: Vec<Value>,
    coupon: Option<Value>,
    off: Vec<i64>,
    buyer: Buyer,
    book: TaxBook,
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
        })
    }

    fn gone(&self) -> Option<&Value> {
        self.changes.iter().find(|c| matches!(get(c, "kind").as_str(), Some("sold-out" | "removed")))
    }
}

struct QuoteAsk<'a> {
    coupon_code: Option<String>,
    customer: CouponCustomer,
    address: Option<Value>,
    shipping_rate_id: Option<String>,
    pickup: bool,
    lock_stock: bool,
    lock_coupon: bool,
    now: i64,
    deps: &'a Deps,
    payment_account_id: Option<String>,
}

fn change(line_id: &Value, kind: &str, message: String) -> Value {
    json!({ "lineId": line_id, "kind": kind, "message": message })
}

fn couponed(coupon: Option<&Value>, meta: Option<&Meta>) -> bool {
    coupon.is_some_and(|c| {
        let limited = arr(c, "product_ids");
        let product = meta.map_or("", |m| m.product_id.as_str());
        limited.is_empty() || limited.iter().any(|p| p.as_str() == Some(product))
    })
}

async fn quote(db: &Db, place: &Place, items: &[Value], ask: &QuoteAsk<'_>) -> Result<Quote, Error> {
    let settings = settings_of(db, place, false).await?;
    let mut lines: Vec<Value> = Vec::new();
    let mut meta: Vec<Meta> = Vec::new();
    let mut kept_items: Vec<Value> = Vec::new();
    let mut changes: Vec<Value> = Vec::new();
    let mut currency: Option<String> = None;
    let mut variant_ids = unique(items.iter().filter_map(|i| filled(i, "variantId")));
    variant_ids.sort();
    let mut unnamed = unique(items.iter().filter(|i| !truthy(i.get("variantId"))).filter_map(|i| s(i, "priceId")));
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
        let quantity = n(item, "quantity");
        if let Some(c) = item.get("charge").filter(|c| truthy(Some(c))) {
            let c_currency = st(c, "currency");
            if currency.as_ref().is_some_and(|x| *x != c_currency) {
                return Err(invalid("items", "Every item of one checkout is in one currency.").into());
            }
            currency = Some(c_currency.clone());
            kept_items.push(item.clone());
            let total = times((n(c, "amountMicros"), &c_currency), numf(get(item, "quantity")), "items")?;
            lines.push(json!({
                "id": line_id,
                "productId": null,
                "priceId": null,
                "variantId": null,
                "description": get(c, "name"),
                "quantity": get(item, "quantity"),
                "fulfilled": 0,
                "unitMicros": get(c, "amountMicros"),
                "totalMicros": total,
            }));
            meta.push(Meta { product_id: String::new(), recurring: None, untaxed: true });
            continue;
        }
        let Some(price_id) = s(item, "priceId") else { continue };
        let price = selling_price(db, place, &price_id).await?;
        let price = match price {
            Some(p) if is_null(&p, "product_trashed") && b(&p, "active") => p,
            other => {
                let name = other.as_ref().and_then(|p| s(p, "product_name")).unwrap_or_else(|| "An item".to_owned());
                changes.push(change(line_id, "removed", format!("{name} is no longer sold, so it was removed.")));
                continue;
            }
        };
        let product_id = st(&price, "product_id");
        let product = sql_one(
            db,
            "SELECT allow_backorders FROM payments.products WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), product_id.as_str()],
        )
        .await?;
        let mut unit = n(&price, "amount_micros");
        let mut description = st(&price, "product_name");
        let variant: Option<Value> = match filled(item, "variantId") {
            None => {
                let own = of_product.get(&product_id).cloned().unwrap_or_default();
                let single = if own.len() == 1 && get(&own[0], "options").as_object().is_none_or(Map::is_empty) { Some(own[0].clone()) } else { None };
                if single.is_none() && !own.is_empty() && own.iter().any(|v| !is_null(v, "stock")) {
                    changes.push(change(line_id, "removed", format!("{description} comes in several options, each with its own stock: choose one. It was removed.")));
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
            if !is_null(v, "stock") && !product.as_ref().is_some_and(|p| b(p, "allow_backorders")) && left < quantity {
                changes.push(change(line_id, "sold-out", format!("{description} is sold out, so it was removed.")));
                continue;
            }
            *taken.entry(variant_id).or_insert(0) += quantity;
        }
        let price_currency = st(&price, "currency");
        if currency.as_ref().is_some_and(|x| *x != price_currency) {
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
        kept_items.push(item.clone());
        let line_total = times((unit, &price_currency), numf(get(item, "quantity")), "items")?;
        lines.push(json!({
            "id": line_id,
            "productId": product_id,
            "priceId": get(&price, "id"),
            "variantId": variant.as_ref().map_or(Value::Null, |v| get(v, "id").clone()),
            "description": description,
            "quantity": get(item, "quantity"),
            "fulfilled": 0,
            "unitMicros": unit,
            "totalMicros": line_total,
        }));
        let recurring = s(&price, "interval").map(|interval| (interval, if is_null(&price, "every") { 1 } else { n(&price, "every") }));
        meta.push(Meta { product_id, recurring, untaxed: false });
    }
    let c = currency.unwrap_or_else(|| "USD".to_owned());
    let totals: Vec<(i64, &str)> = lines.iter().map(|l| (n(l, "totalMicros"), c.as_str())).collect();
    let subtotal = sum(&c, &totals, "items")?;
    let customer = CouponCustomer { email: ask.customer.email.clone(), contact_id: ask.customer.contact_id.clone() };
    let found = coupon_for(db, place, ask.coupon_code.as_deref(), ask.lock_coupon, Some(&customer), None, ask.now).await?;
    let coupon = found.filter(|f| coupon_fits(f, &c));
    let coupon_totals: Vec<(i64, &str)> = lines.iter().enumerate().filter(|(i, _)| couponed(coupon.as_ref(), meta.get(*i))).map(|(_, l)| (n(l, "totalMicros"), c.as_str())).collect();
    let coupon_base = sum(&c, &coupon_totals, "couponCode")?;
    let discount = match &coupon {
        Some(coupon) => coupon_off(coupon, coupon_base, &c)?,
        None => 0,
    };
    let all = sql_rows(
        db,
        "SELECT * FROM payments.shipping_rates WHERE sub_account_id = $1 AND account_id = $2 AND active AND deleted_at IS NULL ORDER BY created_at, id",
        params![place.sub_account_id.as_str(), place.account_id.as_str()],
    )
    .await?;
    let country = ask.address.as_ref().and_then(|a| s(a, "country"));
    let fitting: Vec<Value> = all
        .iter()
        .filter(|r| {
            let countries = arr(r, "countries");
            st(r, "currency") == c
                && (st(r, "kind") == "pickup"
                    || match &country {
                        Some(k) => countries.is_empty() || countries.iter().any(|x| x.as_str() == Some(k.as_str())),
                        None => countries.is_empty(),
                    })
        })
        .cloned()
        .collect();
    let mut shipping: Option<i64> = None;
    if !ask.pickup
        && let Some(rate_id) = ask.shipping_rate_id.as_deref().filter(|r| !r.is_empty())
    {
        let Some(rate) = fitting.iter().find(|r| st(r, "id") == rate_id) else {
            let other = all.iter().find(|r| st(r, "id") == rate_id && st(r, "currency") != c);
            let message = match other {
                Some(o) => format!("That shipping rate is in {}, and this order is in {c}.", st(o, "currency")),
                None => format!("That shipping rate does not ship to {}.", country.as_deref().unwrap_or("this address")),
            };
            return Err(invalid("shippingRateId", message).into());
        };
        let free = !is_null(rate, "free_above_micros") && subtotal - discount >= n(rate, "free_above_micros");
        shipping = Some(if free { 0 } else { add((0, &c), (n(rate, "amount_micros"), &st(rate, "currency")), "shippingRateId")? });
    }
    let book = tax_book(db, place, TaxBookOptions { settings: Some(&settings), deps: Some(ask.deps), payment_account_id: ask.payment_account_id.as_deref(), automatic: None }).await?;
    let buyer = buyer_at(ask.address.as_ref(), None);
    let mut tax = 0;
    let weights: Vec<i64> = lines.iter().enumerate().map(|(i, l)| if couponed(coupon.as_ref(), meta.get(i)) { n(l, "totalMicros") } else { 0 }).collect();
    let off = allot(discount, &weights, &c)?;
    for (i, line) in lines.iter_mut().enumerate() {
        if meta.get(i).is_some_and(|m| m.untaxed) {
            continue;
        }
        let base = n(line, "totalMicros") - off.get(i).copied().unwrap_or(0);
        let line_tax = sale_tax(&book, meta.get(i).map(|m| m.product_id.as_str()), base, &c, None, &buyer).await?;
        if line_tax.rate_bps == 0 {
            continue;
        }
        line["tax"] = json!({ "label": line_tax.label, "rateBps": line_tax.rate_bps, "amountMicros": line_tax.amount_micros });
        tax += line_tax.amount_micros;
    }
    let after_discount = subtract((subtotal, &c), (discount, &c), "amount")?;
    let total = sum(&c, &[(after_discount, c.as_str()), (shipping.unwrap_or(0), c.as_str()), (if book.inclusive { 0 } else { tax }, c.as_str())], "items")?;
    Ok(Quote { lines, meta, items: kept_items, changes, currency: c, subtotal, discount, shipping, tax, total, options: fitting, coupon, off, buyer, book })
}

fn customer_of(row: &Value) -> CouponCustomer {
    CouponCustomer { email: s(row, "email"), contact_id: s(row, "contact_id") }
}

#[allow(clippy::too_many_arguments)]
async fn upsell_quote(db: &Db, place: &Place, deps: &Deps, row: &Value, price_id: &str, payment_account_id: &str, now: i64, lock_stock: bool) -> Result<Quote, Error> {
    let items = [json!({ "lineId": madops_base::ids::new_id(), "priceId": price_id, "variantId": null, "quantity": 1, "seenMicros": null })];
    let address = get(get(row, "customer"), "address");
    let ask = QuoteAsk {
        coupon_code: None,
        customer: customer_of(row),
        address: (!address.is_null()).then(|| address.clone()),
        shipping_rate_id: None,
        pickup: false,
        lock_stock,
        lock_coupon: false,
        now,
        deps,
        payment_account_id: Some(payment_account_id.to_owned()),
    };
    quote(db, place, &items, &ask).await
}

async fn needs_shipping(db: &Db, place: &Place, row: &Value, currency: &str) -> Result<bool, Error> {
    if (is_null(row, "link_id") && is_null(row, "cart_id")) || !b(row, "ships") || !arr(row, "items").iter().any(|i| !is_null(i, "priceId") && i.get("charge").is_none()) {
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

async fn take_stock(ctx: &Ctx, place: &Place, lines: &mut [Value]) -> Result<(), Error> {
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
pub async fn checkout_out(db: &Db, deps: &Deps, place: &Place, row: &Value, now: i64, links: &PageLinks, q: Option<&Value>, choice: &Value) -> Result<Value, Error> {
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
            let ask = |code: Option<String>| QuoteAsk {
                coupon_code: code,
                customer: customer_of(row),
                address: address.clone(),
                shipping_rate_id: s(choice, "shippingRateId"),
                pickup: b(choice, "pickup"),
                lock_stock: false,
                lock_coupon: false,
                now,
                deps,
                payment_account_id: s(row, "payment_account_id"),
            };
            let code = if matches!(status.as_str(), "open" | "abandoned" | "failed") { s(row, "coupon_code") } else { None };
            match quote(db, place, arr(row, "items"), &ask(code)).await {
                Ok(q) => q.shown(),
                Err(_) => quote(db, place, arr(row, "items"), &ask(None)).await?.shown(),
            }
        }
    };
    let c = st(&priced, "currency");
    let shipping = get(&priced, "shipping");
    let id = st(row, "id");
    Ok(json!({
        "id": id,
        "status": row.get("shown_status").filter(|v| !v.is_null()).unwrap_or(get(row, "status")),
        "email": get(row, "email"),
        "phone": get(row, "phone"),
        "contactId": get(row, "contact_id"),
        "lines": arr(&priced, "lines").iter().map(|l| order_line_out(l, &c)).collect::<Vec<_>>(),
        "subtotal": money(n(&priced, "subtotal"), &c),
        "discount": money(n(&priced, "discount"), &c),
        "shipping": if shipping.is_null() { Value::Null } else { money(crate::util::num(shipping), &c) },
        "tax": money(n(&priced, "tax"), &c),
        "total": money(n(&priced, "total"), &c),
        "couponCode": get(row, "coupon_code"),
        "shippingOptions": arr(&priced, "options").iter().map(shipping_out).collect::<Vec<_>>(),
        "changes": get(&priced, "changes"),
        "orderId": get(row, "order_id"),
        "subscriptionId": get(row, "subscription_id"),
        "payUrl": links.checkout(&id),
        "createdAt": iso_or_empty(get(row, "created_at")),
    }))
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
    sql_one(db, &sql, params![place.sub_account_id.as_str(), place.account_id.as_str(), id]).await
}

pub const CLOSE_TOOL: &str = "payments.checkouts.close";
pub const CLOSE_FOUND_TOOL: &str = "payments.checkouts.close-found";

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
        ("method", z::string().trim().min(1.0).max(40.0).optional()),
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

async fn checkouts_listed(ctx: &Ctx, place: &Place, status: Option<&str>, filter: Option<&Value>) -> Result<Vec<Value>, Error> {
    if let Some(filter) = filter {
        filter_fields(filter, "filter")?;
    }
    let status_sql = checkout_status_sql();
    let all = sql_rows(
        db_of(ctx)?,
        &format!(
            "SELECT c.*, {status_sql} AS shown_status FROM payments.checkouts c WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.deleted_at IS NULL AND ($3::text IS NULL OR {status_sql} = $3) ORDER BY c.created_at DESC, c.id DESC"
        ),
        params![place.sub_account_id.as_str(), place.account_id.as_str(), status],
    )
    .await?;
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
        ("method", read(|t| get(t, "method").clone())),
    ]
}

fn list_ids(input: &Value, key: &str) -> Param {
    if input.get(key).is_some_and(Value::is_array) { ids(&strings(input, key)) } else { Param::Null }
}

async fn orders_listed(ctx: &Ctx, place: &Place, input: &Value) -> Result<Sorted, Error> {
    let db = db_of(ctx)?;
    check_range(s(input, "from").as_deref(), s(input, "to").as_deref())?;
    let found = sql_rows(
        db,
        "SELECT * FROM payments.orders WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL
       AND ($3::uuid[] IS NULL OR id = ANY ($3::uuid[])) AND ($4::uuid IS NULL OR contact_id = $4)
       AND ($5::date IS NULL OR created_at >= $5::date) AND ($6::date IS NULL OR created_at < $6::date + 1)
       AND ($7::text IS NULL OR source = $7)
     ORDER BY created_at DESC, id DESC",
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            list_ids(input, "ids"),
            s(input, "contactId"),
            s(input, "from"),
            s(input, "to"),
            s(input, "source")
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
    let all: Vec<Value> = orders_out(db, place, &kept_rows)
        .await?
        .into_iter()
        .filter(|o| status.as_ref().is_none_or(|x| s(o, "status").as_ref() == Some(x)) && fulfilment.as_ref().is_none_or(|x| s(o, "fulfilment").as_ref() == Some(x)))
        .collect();
    Ok(sorted(all, input.get("sort"), &order_sort())?)
}

async fn transactions_listed(ctx: &Ctx, input: &Value) -> Result<Sorted, Error> {
    let in_account = ctx.tenant.sub_account_id.is_none();
    let found = if in_account { account_sales_sold(ctx, input).await? } else { transaction_rows(ctx, &place_of(ctx)?, input).await? };
    let query = s(input, "query");
    let words = if in_account { None } else { Some(contact_words(ctx, &place_of(ctx)?, &found.iter().map(|t| s(t, "contactId")).collect::<Vec<_>>(), query.as_deref()).await?) };
    let wanted = |key: &str, t: &Value| input.get(key).is_none_or(|v| get(t, key) == v);
    let all: Vec<Value> = found
        .into_iter()
        .filter(|t| {
            wanted("status", t)
                && wanted("method", t)
                && wanted("source", t)
                && wanted("provider", t)
                && wanted("invoiceId", t)
                && wanted("subscriptionId", t)
                && (in_account || holds_words(query.as_deref(), &[words.as_ref().and_then(|w| w.of(s(t, "contactId").as_deref())).as_deref()]))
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
    check_range(s(input, "from").as_deref(), s(input, "to").as_deref())?;
    let kind = s(input, "kind");
    if matches!(kind.as_deref(), Some("refund" | "payout")) || input.get("contactId").is_some() {
        return Ok(Vec::new());
    }
    let found = sql_rows(
        db_of(ctx)?,
        "SELECT s.id, s.amount::text, s.currency, s.status, s.payment_account_id, a.provider, s.created_at FROM payments.account_sales s
       LEFT JOIN payments.accounts a ON a.account_id = s.account_id AND a.id = s.payment_account_id
      WHERE s.account_id = $1 AND s.direction = 'sold' AND ($2::date IS NULL OR s.created_at >= $2::date) AND ($3::date IS NULL OR s.created_at < $3::date + 1)
      ORDER BY s.created_at DESC, s.id DESC",
        params![ctx.tenant.account_id.as_str(), s(input, "from"), s(input, "to")],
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

async fn transaction_rows(ctx: &Ctx, place: &Place, input: &Value) -> Result<Vec<Value>, Error> {
    check_range(s(input, "from").as_deref(), s(input, "to").as_deref())?;
    let disputes = disputes_of("p.sub_account_id", "p.account_id", "p.id");
    let sql = format!(
        "SELECT t.*, a.provider FROM (
       SELECT p.id, 'payment' AS kind, p.amount_micros, p.currency, p.method, p.status, p.payment_account_id, p.contact_id, i.company_id, i.opportunity_id,
              p.invoice_id, p.order_id, p.subscription_id, NULL::text AS reference_module, NULL::uuid AS reference_id, p.created_at AS at,
              {PAYMENT_SOURCE} AS source, p.status AS pay_status, p.amount_micros AS pay_amount_micros, p.refunded_micros AS pay_refunded_micros, {REFUNDING_SQL} AS pay_refunding_micros,
              p.tip_micros AS pay_tip_micros, p.fee_micros AS pay_fee_micros, p.fee_refunded_micros AS pay_fee_refunded_micros, p.fee_micros,
              d.stage AS dispute_stage, d.amount_micros AS dispute_micros
         FROM payments.payments p {PAYMENT_JOINS}
         LEFT JOIN LATERAL ({disputes}) d ON true
        WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.deleted_at IS NULL
       UNION ALL
       SELECT r.id, 'refund', r.amount_micros, r.currency, p.method, r.status, r.payment_account_id, p.contact_id, i.company_id, i.opportunity_id,
              p.invoice_id, p.order_id, p.subscription_id, NULL, NULL, r.created_at,
              {PAYMENT_SOURCE}, NULL, NULL, NULL, NULL, NULL, NULL, NULL, r.fee_micros, NULL, NULL
         FROM payments.refunds r JOIN payments.payments p ON p.sub_account_id = r.sub_account_id AND p.account_id = r.account_id AND p.id = r.payment_id
         {PAYMENT_JOINS}
        WHERE r.sub_account_id = $1 AND r.account_id = $2 AND r.deleted_at IS NULL
       UNION ALL
       -- Money paid out of a Payment account: succeeded once paid, pending while the provider pays
       -- it, processing while it has not answered.
       SELECT po.id, 'payout', po.amount_micros, po.currency, 'payout',
              CASE po.status WHEN 'paid' THEN 'succeeded' WHEN 'failed' THEN 'failed' WHEN 'pending' THEN 'pending' ELSE 'processing' END,
              po.payment_account_id, NULL, NULL, NULL, NULL, NULL, NULL, po.reference_module, po.reference_id, po.created_at,
              'payout', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL
         FROM payments.payouts po
        WHERE po.sub_account_id = $1 AND po.account_id = $2
     ) t
     LEFT JOIN payments.accounts a ON a.account_id = $2 AND a.id = t.payment_account_id
     WHERE ($3::text IS NULL OR t.kind = $3) AND ($4::uuid IS NULL OR t.contact_id = $4)
       AND ($5::date IS NULL OR t.at >= $5::date) AND ($6::date IS NULL OR t.at < $6::date + 1)
     ORDER BY t.at DESC, t.id DESC"
    );
    let found = sql_rows(
        db_of(ctx)?,
        &sql,
        params![place.sub_account_id.as_str(), place.account_id.as_str(), s(input, "kind"), s(input, "contactId"), s(input, "from"), s(input, "to")],
    )
    .await?;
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
}

async fn place_order(ctx: &Ctx, place: &Place, o: PlacedOrder<'_>) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let q = o.q;
    let number = next_number(db, place, "order", None).await?;
    db.query(
        "INSERT INTO payments.orders (sub_account_id, account_id, id, number, contact_id, lines, currency, shipping_micros, pickup, tax_micros, discount_micros, total_micros,
       coupon_code, payment_account_id, subscription_id, checkout_id, source, created_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, clock_timestamp())",
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            o.id,
            number.as_str(),
            o.contact_id,
            stringify(&Value::Array(q.lines.clone())),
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
            o.source
        ],
    )
    .await?;
    log_row(ctx, "order", &row_place(place), o.id, None).await?;
    let product_ids = unique(q.lines.iter().filter_map(|l| l.get("productId").and_then(Value::as_str).map(str::to_owned)));
    let items: Vec<Value> = q
        .lines
        .iter()
        .map(|l| json!({ "name": get(l, "description"), "productId": get(l, "productId"), "priceId": get(l, "priceId"), "quantity": get(l, "quantity"), "amount": money(n(l, "totalMicros"), &q.currency) }))
        .collect();
    record_event(
        ctx,
        "payments.order.placed",
        None,
        "order",
        o.id,
        json!({
            "orderId": o.id,
            "checkoutId": o.checkout_id,
            "contactId": o.contact_id,
            "amount": q.total,
            "currency": q.currency,
            "productIds": product_ids,
            "productId": product_ids,
            "couponCode": o.coupon_code,
            "items": items,
        }),
    );
    Ok(())
}

fn order_paid(ctx: &Ctx, order_id: &str, checkout_id: &str, contact_id: Option<&str>, amount: i64, currency: &str, payment_id: Option<&str>) {
    record_event(
        ctx,
        ORDER_PAID,
        None,
        "order",
        order_id,
        json!({ "orderId": order_id, "checkoutId": checkout_id, "contactId": contact_id, "amount": money(amount, currency), "currency": currency, "paymentId": payment_id }),
    );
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

async fn order_by_id(db: &Db, place: &Place, id: &str) -> Result<Option<Value>, Error> {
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
        let Some(upsold) = upsold else { return Ok(()) };
        if outcome == "succeeded" {
            let total = n(&upsold, "total_micros");
            let contact_id = s(&upsold, "contact_id");
            let currency = st(&upsold, "currency");
            order_paid(ctx, &st(&upsold, "id"), &row_id, contact_id.as_deref(), total, &currency, Some(&payment_id));
            if let Some(subscription_id) = s(&upsold, "subscription_id") {
                subscription_created(ctx, place, &subscription_id).await?;
            }
            receipt(ctx, db, place, ReceiptAbout { kind: "order", id: &st(&upsold, "id") }, contact_id.as_deref(), "your order", total, &currency, None, Some(deps)).await?;
        } else {
            let taken: Vec<Value> = arr(&upsold, "lines").iter().filter(|l| l.get("stockTaken").is_some()).cloned().collect();
            give_back_stock(ctx, place, &taken).await?;
            if let Some(subscription_id) = s(&upsold, "subscription_id") {
                end_unpaid_subscription(ctx, place, &subscription_id).await?;
            }
        }
        return Ok(());
    }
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
        order_paid(ctx, &order_id, &row_id, contact_id.as_deref(), total, &currency, Some(&payment_id));
        for id in started_by(db, place, &row_id).await? {
            subscription_created(ctx, place, &id).await?;
        }
        receipt(ctx, db, place, ReceiptAbout { kind: "order", id: &order_id }, contact_id.as_deref(), "your order", total, &currency, None, Some(deps)).await?;
        return Ok(());
    }
    if st(&row, "status") == "failed" {
        return Ok(());
    }
    let rp = row_place(place);
    let before = snap(db, "checkout", &rp, &row_id, false).await?;
    db.query(
        "UPDATE payments.checkouts SET status = 'failed', failure = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), row_id.as_str(), reason.unwrap_or("The payment failed.")],
    )
    .await?;
    log_row(ctx, "checkout", &rp, &row_id, before.as_ref()).await?;
    end_unpaid_checkout(ctx, place, &row_id).await?;
    release_failed_order(ctx, deps, place, &row, &payment_id, reason.unwrap_or("The payment failed.")).await
}

async fn give_back_stock(ctx: &Ctx, place: &Place, lines: &[Value]) -> Result<(), Error> {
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

async fn write_order_lines(ctx: &Ctx, place: &Place, order_id: &str, lines: Vec<Value>) -> Result<(), Error> {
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
            let held = if is_null(l, "stockTaken") { n(l, "quantity") } else { n(l, "stockTaken") };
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
    let order = sql_one(
        db,
        "SELECT * FROM payments.orders WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL FOR UPDATE",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id],
    )
    .await?;
    let Some(order) = order else { return Ok(None) };
    let payments = sql_rows(
        db,
        "SELECT * FROM payments.payments WHERE sub_account_id = $1 AND account_id = $2 AND order_id = $3 AND deleted_at IS NULL ORDER BY id FOR UPDATE",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), st(&order, "id")],
    )
    .await?;
    let payment = payments.iter().find(|p| awaits_by_hand(p)).cloned().unwrap_or(Value::Null);
    let paid = payments.iter().any(|p| st(p, "status") == "succeeded") && !payments.iter().any(|p| st(p, "status") == "processing");
    Ok(Some(json!({ "order": order, "payment": payment, "paid": paid })))
}

pub fn stock_went_back(order: &Value) -> bool {
    arr(order, "lines").iter().any(|l| released_of(l) > 0)
}

const STILL_WAITS: &str = "This checkout has placed its order, which waits to be paid as its page says.";

async fn paid_later(ctx: &Ctx, deps: &Deps, place: &Place, checkout_id: &str, order_id: &str, payment: &Value, checks: Vec<Value>) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let after = checkout_row(db, place, checkout_id, false).await?;
    let now = order_by_id(db, place, order_id).await?;
    let (Some(after), Some(now)) = (after, now) else { return Err(not_found().into()) };
    Ok(json!({
        "checkout": checkout_out(db, deps, place, &after, ctx.now(), &page_links(deps, place).await?, None, &json!({})).await?,
        "order": order_out(db, place, &now).await?,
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
    let before = snap(db, "payment", &rp, &waiting_id, false).await?;
    db.query(
        "UPDATE payments.payments SET status = 'failed', failure = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), waiting_id.as_str(), "Paid by card instead."],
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
        order_paid(ctx, &order_id, &row_id, contact_id.as_deref(), total, &currency, Some(&payment_id));
        receipt(ctx, db, place, ReceiptAbout { kind: "order", id: &order_id }, contact_id.as_deref(), "your order", total, &currency, None, Some(deps)).await?;
        let paid = json!({ "id": row_id, "items": get(row, "items"), "reference": get(row, "reference"), "orderId": order_id });
        report_paid(ctx, deps, place, &paid, Some(&payment), None).await?;
    }
    let checks = if is_null(&payment, "check") { Vec::new() } else { vec![get(&payment, "check").clone()] };
    paid_later(ctx, deps, place, &row_id, &order_id, &payment, checks).await
}

fn stock_taken(lines: &[Value]) -> Vec<(String, i64)> {
    let mut taken: Vec<(String, i64)> = Vec::new();
    for line in lines {
        let Some(variant_id) = filled(line, "variantId") else { continue };
        let held = if is_null(line, "stockTaken") { n(line, "quantity") } else { n(line, "stockTaken") };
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
        match refund(ctx, deps, place, p, left, Some(reason)).await {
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
    let link_token = add_public_token(db, &NewPublicToken { kind: "payments.link".into(), value: None, expires_at: None, uuid: false }).await?;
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

async fn cart_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let rp = row_place(&place);
    let mut items: Vec<Value> = Vec::new();
    for item in arr(&input, "items") {
        let price = selling_price(db, &place, &st(item, "priceId")).await?;
        let Some(price) = price.filter(|p| is_null(p, "product_trashed") && b(p, "active")) else { return Err(not_found().into()) };
        let mut unit = n(&price, "amount_micros");
        if let Some(variant_id) = filled(item, "variantId") {
            let v = sql_one(
                db,
                "SELECT * FROM payments.variants WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND product_id = $4 AND deleted_at IS NULL",
                params![place.sub_account_id.as_str(), place.account_id.as_str(), variant_id.as_str(), st(&price, "product_id")],
            )
            .await?;
            let Some(v) = v else { return Err(not_found().into()) };
            unit = variant_unit(&price, Some(&v));
        }
        let currency = st(&price, "currency");
        if items.first().is_some_and(|f| st(get(f, "unitAmount"), "currency") != currency) {
            return Err(invalid("items", "Every item of one checkout is in one currency.").into());
        }
        items.push(json!({
            "priceId": get(item, "priceId"),
            "variantId": item.get("variantId").cloned().unwrap_or(Value::Null),
            "quantity": get(item, "quantity"),
            "unitAmount": money(unit, &currency),
        }));
    }
    let currency = items.first().map_or_else(|| "USD".to_owned(), |f| st(get(f, "unitAmount"), "currency"));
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
            let id = add_public_token(db, &NewPublicToken { kind: "payments.cart".into(), value: None, expires_at: expires, uuid: true }).await?;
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

async fn matched_contact(db: &Db, place: &Place, own: Option<&str>, email: Option<&str>, phone: Option<&str>) -> Result<Option<String>, Error> {
    if let Some(id) = own {
        return Ok(Some(id.to_owned()));
    }
    if let Some(email) = email.filter(|e| !e.is_empty())
        && let Some(id) = records_with(db, place, "contact", "email", email).await?.into_iter().next()
    {
        return Ok(Some(id));
    }
    if let Some(phone) = phone.filter(|p| !p.is_empty())
        && let Some(id) = records_with(db, place, "contact", "phone", phone).await?.into_iter().next()
    {
        return Ok(Some(id));
    }
    Ok(None)
}

fn sells(price: Option<Value>) -> bool {
    price.is_some_and(|p| is_null(&p, "product_trashed") && b(&p, "active"))
}

async fn checkout_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let mut items: Vec<Value>;
    let mut link_id: Option<String> = None;
    let mut account_id: Option<String> = None;
    let given_items: &[Value] = arr(&input, "items");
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
            .map(|i| json!({ "lineId": madops_base::ids::new_id(), "priceId": get(i, "priceId"), "variantId": null, "quantity": get(i, "quantity"), "seenMicros": null }))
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
        let cart = sql_one(
            db,
            "SELECT items FROM payments.carts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), cart_id.as_str()],
        )
        .await?;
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
                })
            })
            .collect();
    } else if !given_items.is_empty() {
        items = Vec::new();
        for (at_n, i) in given_items.iter().enumerate() {
            items.push(if i.get("priceId").is_some() {
                json!({ "lineId": madops_base::ids::new_id(), "priceId": get(i, "priceId"), "variantId": i.get("variantId").cloned().unwrap_or(Value::Null), "quantity": get(i, "quantity"), "seenMicros": null })
            } else {
                charge_item(&ctx, i, at_n)?
            });
        }
    } else {
        return Err(invalid("items", "A checkout needs a payment link, a cart or items.").into());
    }
    for item in &items {
        let Some(price_id) = s(item, "priceId") else { continue };
        if !sells(selling_price(db, &place, &price_id).await?) {
            return Err(not_found().into());
        }
    }
    let upsell = unique(strings(&input, "upsell"));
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
    if input.get("returnUrl").is_some() && reference.is_none() {
        return Err(invalid("returnUrl", "Only a checkout another module starts for what it sells says where its pay page returns.").into());
    }
    let own = items.iter().any(|i| i.get("charge").is_some()) || reference.is_some();
    if own {
        let named = s(&input, "paymentAccountId");
        let chosen = match &named {
            None => sales_account(db, &place).await?,
            Some(id) => account_of(db, &ctx.tenant, id, false).await?,
        };
        let usable = chosen.filter(can_take_payments);
        account_id = payable_on(usable, if named.is_none() { "items" } else { "paymentAccountId" }, None)?.and_then(|a| s(&a, "id"));
    }
    let customer = input.get("customer").cloned().unwrap_or_else(|| json!({}));
    let email = s(&customer, "email").map(|e| to_lower(trim(&e)));
    let raw_phone = s(&customer, "phone");
    let phone = match raw_phone.as_deref().filter(|p| !trim(p).is_empty()) {
        Some(p) => {
            let country = phone_country(db, &place).await?;
            normalise_phone(p, Some(country.as_str()))
        }
        None => None,
    };
    let own_contact = if own { s(&input, "contactId") } else { None };
    let contact_id = matched_contact(db, &place, own_contact.as_deref(), email.as_deref(), phone.as_deref()).await?;
    take_referenced(&ctx, &place, std::slice::from_ref(&contact_id), &[]).await?;
    if contact_id.is_some() && matched_contact(db, &place, own_contact.as_deref(), email.as_deref(), phone.as_deref()).await? != contact_id {
        return Err(gave_way().into());
    }
    let address = customer.get("address").filter(|a| !a.is_null()).cloned();
    let ask = QuoteAsk {
        coupon_code: s(&input, "couponCode"),
        customer: CouponCustomer { email: email.clone(), contact_id: contact_id.clone() },
        address,
        shipping_rate_id: None,
        pickup: false,
        lock_stock: false,
        lock_coupon: false,
        now: ctx.now(),
        deps: &deps,
        payment_account_id: account_id.clone(),
    };
    let q = quote(db, &place, &items, &ask).await?;
    let expires = crate::util::ms_of(&page_expiry(db).await?);
    let id = add_public_token(db, &NewPublicToken { kind: "payments.checkout".into(), value: None, expires_at: expires, uuid: true }).await?;
    db.query(
        "INSERT INTO payments.checkouts (sub_account_id, account_id, id, status, email, phone, contact_id, customer, items, coupon_code, link_id, cart_id, payment_account_id,
           shown_total_micros, reference, ships, upsell_price_ids, return_url, created_at)
         VALUES ($1, $2, $3, 'open', $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, clock_timestamp())",
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            id.as_str(),
            email.clone(),
            raw_phone,
            contact_id.clone(),
            stringify(&customer),
            stringify(&Value::Array(q.items.clone())),
            s(&input, "couponCode"),
            link_id,
            s(&input, "cartId"),
            account_id,
            q.total - q.shipping.unwrap_or(0),
            reference.map(stringify),
            input.get("shipping") != Some(&Value::Bool(false)),
            ids(&upsell),
            s(&input, "returnUrl")
        ],
    )
    .await?;
    log_row(&ctx, "checkout", &row_place(&place), &id, None).await?;
    let Some(row) = checkout_row(db, &place, &id, false).await? else { return Err(not_found().into()) };
    checkout_out(db, &deps, &place, &row, ctx.now(), &page_links(&deps, &place).await?, Some(&q.shown()), &json!({})).await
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
}

fn waits_payment(row: &Value) -> bool {
    s(row, "shown_status").as_deref() == Some("awaiting-payment")
}

fn paid_status(row: &Value) -> bool {
    matches!(st(row, "status").as_str(), "paid" | "recovered")
}

async fn checkout_complete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let rp = row_place(&place);
    let checkout_id = st(&input, "id");
    let Some(peek) = checkout_row(db, &place, &checkout_id, false).await? else { return Err(not_found().into()) };
    let pays = !waits_payment(&peek) && !paid_status(&peek);
    let empty = json!({});
    let found = if pays && is_null(&peek, "contact_id") { Some(buyer_contact(&ctx, &merged(get(&peek, "customer"), input.get("customer").unwrap_or(&empty))).await?) } else { None };
    let buyer = found.as_ref().and_then(|f| f.id.clone());
    let peek_order = if waits_payment(&peek) { s(&peek, "order_id") } else { None };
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
            let mut also = vec![buyer.clone()];
            also.extend(named.records.into_iter().map(Some));
            Ok::<_, Error>(Named { also, changes: named.changes })
        },
    )
    .await?;
    let Some(row) = row else { return Err(not_found().into()) };
    let row_id = st(&row, "id");
    if waits_payment(&row) {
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
    if st(&row, "status") == "closed" {
        return Err(invalid("id", CLOSED).into());
    }
    if !pays || get(&row, "contact_id") != get(&peek, "contact_id") || !same_value(get(&row, "customer"), get(&peek, "customer")) {
        return Err(gave_way().into());
    }
    if let Some(buyer) = &buyer
        && !still_live(db, &place, buyer).await?
    {
        return Err(gave_way().into());
    }
    let customer = merged(get(&row, "customer"), input.get("customer").unwrap_or(&empty));
    let address = customer.get("address").filter(|a| !a.is_null()).cloned();
    let pickup = b(&input, "pickup");
    let shipping_rate_id = s(&input, "shippingRateId");
    let ask = QuoteAsk {
        coupon_code: s(&row, "coupon_code"),
        customer: customer_of(&row),
        address: address.clone(),
        shipping_rate_id: shipping_rate_id.clone(),
        pickup,
        lock_stock: true,
        lock_coupon: true,
        now: ctx.now(),
        deps: &deps,
        payment_account_id: s(&row, "payment_account_id"),
    };
    let mut q = quote(db, &place, arr(&row, "items"), &ask).await?;
    if let Some(sold_out) = q.gone() {
        return Err(invalid("items", format!("{} Check the order again before paying.", st(sold_out, "message"))).into());
    }
    if q.lines.is_empty() {
        return Err(invalid("items", "Nothing is left to buy.").into());
    }
    if let Some(address) = &address
        && b(&row, "ships")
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
    if needs_shipping(db, &place, &row, &q.currency).await? {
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
    }
    if let Some(confirm) = input.get("confirmTotal").filter(|c| truthy(Some(c))) {
        if numf(get(confirm, "amountMicros")) != q.total as f64 || st(confirm, "currency") != q.currency {
            return Err(invalid("confirmTotal", format!("The total changed: it is now {}. Confirm the new total to pay.", format(q.total, &q.currency))).into());
        }
    } else if !is_null(&row, "shown_total_micros") && n(&row, "shown_total_micros") != q.total - q.shipping.unwrap_or(0) {
        return Err(invalid("confirmTotal", format!("The total changed since the checkout started: it is now {}. Confirm the new total to pay.", format(q.total, &q.currency))).into());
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
        let g = sql_one(
            db,
            "SELECT id, balance_micros, currency FROM payments.gift_cards WHERE sub_account_id = $1 AND account_id = $2 AND code = $3 AND deleted_at IS NULL FOR UPDATE",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), code.as_str()],
        )
        .await?;
        let Some(g) = g.filter(|g| st(g, "currency") == q.currency) else {
            return Err(invalid("giftCardCode", "That gift card code is not valid here.").into());
        };
        let balance = n(&g, "balance_micros");
        gift_card = s(&g, "id");
        from_gift = balance.min(q.total);
        if from_gift < q.total && !card.as_deref().is_some_and(|c| !c.is_empty()) && method.is_none() {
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
        if !offered_manual_methods(db, &place).await?.iter().any(|m| st(m, "method") == *by_hand) {
            return Err(invalid("method", "This way to pay is not offered here.").into());
        }
        if q.meta.iter().any(|m| m.recurring.is_some()) || upsells_offered {
            return Err(invalid("method", "A card is needed for this checkout: it sells something that renews, or an offer charged to the card afterwards.").into());
        }
    } else {
        if rest > 0 && account.is_none() {
            return Err(invalid("card", "This store cannot take card payments yet.").into());
        }
        if rest > 0 && !card.as_deref().is_some_and(|c| !c.is_empty()) {
            return Err(invalid("card", "Enter a card in the payment form.").into());
        }
    }
    let fee = match &account {
        Some(account) if by_hand.is_none() && payer_on_page(&ctx) => payer_fee(account, rest, &q.currency, "card"),
        _ => 0,
    };
    confirmed_fee(fee, &q.currency, input.get("confirmFee"))?;
    let contact_id = s(&row, "contact_id").or_else(|| buyer.clone());
    if contact_id.is_none() && q.meta.iter().any(|m| m.recurring.is_some()) {
        let refused = found.and_then(|f| f.refused).unwrap_or_else(|| "Give an email or a phone number: this checkout sells something that renews.".to_owned());
        return Err(invalid("customer", refused).into());
    }
    let order_id = madops_base::ids::new_id();
    let mut recurring: Vec<Renewing> = Vec::new();
    if contact_id.is_some() && account.is_some() {
        let amount_off = q.coupon.as_ref().is_some_and(|c| !is_null(c, "amount_off_micros"));
        for (i, line) in q.lines.iter().enumerate() {
            let Some(meta) = q.meta.get(i) else { continue };
            let Some((interval, every)) = &meta.recurring else { continue };
            let Some(price_id) = filled(line, "priceId") else { continue };
            recurring.push(Renewing {
                id: madops_base::ids::new_id(),
                price_id,
                product_id: meta.product_id.clone(),
                quantity: get(line, "quantity").clone(),
                unit_micros: n(line, "unitMicros"),
                coupon_off: amount_off.then(|| q.off.get(i).copied().unwrap_or(0)),
                interval: interval.clone(),
                every: *every,
            });
        }
    }
    let subscription_id = recurring.first().map(|r| r.id.clone());
    let mut card_link_id: Option<String> = None;
    let mut keep_card: Option<KeepCard> = None;
    let keeps_with_charge = match (&account, &card) {
        (Some(account), Some(_)) if rest > 0 => provider_of(&deps, &st(account, "provider")).await?.charge_keeps_card() == Some(true),
        _ => false,
    };
    let mut checks: Vec<Value> = Vec::new();
    let agreement = card_agreement(&business_name(db, &place).await?, recurring.len(), upsells_offered);
    if let (Some(agreement), Some(contact), Some(account), Some(card)) = (&agreement, contact_id.as_deref().filter(|c| !c.is_empty()), &account, &card) {
        let link = make_card_link(
            &ctx,
            &deps,
            &place,
            CardLinkAsked { contact_id: contact, account, agreement: Some(agreement.as_str()), subscription: subscription_id.as_deref().map(|id| (id, "card")), agreed: true },
        )
        .await?;
        if keeps_with_charge {
            keep_card = Some(KeepCard { setup_id: st(&link, "setupId") });
        } else {
            let setup = confirm_card_setup(&deps, account, &st(&link, "setupId"), card, "card").await?;
            if let Some(check) = setup.check {
                checks.push(json!({ "url": check.url }));
            }
        }
        card_link_id = s(&link, "id");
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
        let settings = settings_of(db, &place, false).await?;
        keep_release(&ctx, &order_id, release_at(get(&waiting, "created_at"), release_days_in(&settings))).await?;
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
        if payment.is_none() {
            payment = Some(merged(&paid_by_gift, &json!({ "check": null, "held": false })));
        }
    }
    take_stock(&ctx, &place, &mut q.lines).await?;
    if let Some(coupon) = &q.coupon {
        let product_ids: Vec<Value> = q.lines.iter().filter(|l| get(l, "productId").is_string()).map(|l| get(l, "productId").clone()).collect();
        redeem_coupon(&ctx, &place, coupon, &json!({ "orderId": order_id, "contactId": contact_id, "productIds": product_ids, "amount": money(q.total, &q.currency) })).await?;
    }
    let anchor = ctx.now();
    for sub in &recurring {
        let period_end = period_after(anchor, Some(&sub.interval), Some(sub.every));
        let basis = start_basis(db, &place, &q.book, contact_id.as_deref(), &sub.product_id, &q.currency, Some(&q.buyer)).await?;
        db.query(
            "INSERT INTO payments.subscriptions (sub_account_id, account_id, id, contact_id, price_id, quantity, status, payment_account_id, current_period_end, period_anchor, coupon_code, checkout_id, tax_basis, unit_amount_micros, coupon_off_micros, created_at)
           VALUES ($1, $2, $3, $4, $5, $6, 'active', $7, $8, $9, $10, $11, $12::jsonb, $13, $14, clock_timestamp())",
            params![
                place.sub_account_id.as_str(),
                place.account_id.as_str(),
                sub.id.as_str(),
                contact_id.clone(),
                sub.price_id.as_str(),
                &sub.quantity,
                account.as_ref().and_then(|a| s(a, "id")),
                iso_ms(period_end),
                iso_ms(anchor),
                s(&row, "coupon_code"),
                row_id.as_str(),
                stringify(&serde_json::to_value(&basis)?),
                sub.unit_micros,
                sub.coupon_off
            ],
        )
        .await?;
        log_row(&ctx, "subscription", &rp, &sub.id, None).await?;
        keep_renewal(&ctx, &sub.id, period_end).await?;
    }
    place_order(
        &ctx,
        &place,
        PlacedOrder {
            id: &order_id,
            checkout_id: &row_id,
            contact_id: contact_id.as_deref(),
            q: &q,
            pickup,
            coupon_code: s(&row, "coupon_code"),
            payment_account_id: account.as_ref().and_then(|a| s(a, "id")),
            subscription_id: subscription_id.clone(),
            source: None,
        },
    )
    .await?;
    let before = snap(db, "checkout", &rp, &row_id, false).await?;
    db.query(
        "UPDATE payments.checkouts SET status = CASE WHEN status = 'abandoned' THEN 'recovered' ELSE 'paid' END, customer = $4, order_id = $5, subscription_id = $6, payment_id = $7, card_link_id = $8, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            row_id.as_str(),
            stringify(&customer),
            order_id.as_str(),
            subscription_id.clone(),
            payment.as_ref().and_then(|p| s(p, "id")),
            card_link_id
        ],
    )
    .await?;
    log_row(&ctx, "checkout", &rp, &row_id, before.as_ref()).await?;
    let payment_id = payment.as_ref().and_then(|p| s(p, "id"));
    let succeeded = payment.as_ref().is_some_and(|p| st(p, "status") == "succeeded");
    if payment.is_none() || succeeded {
        order_paid(&ctx, &order_id, &row_id, contact_id.as_deref(), q.total, &q.currency, payment_id.as_deref());
        for sub in &recurring {
            subscription_created(&ctx, &place, &sub.id).await?;
        }
        receipt(&ctx, db, &place, ReceiptAbout { kind: "order", id: &order_id }, contact_id.as_deref(), "your order", q.total, &q.currency, None, Some(&deps)).await?;
    }
    let paid = json!({ "id": row_id, "items": q.items, "reference": get(&row, "reference"), "orderId": order_id });
    if succeeded {
        report_paid(&ctx, &deps, &place, &paid, payment.as_ref(), None).await?;
    } else if payment.is_none() && q.total == 0 {
        report_paid(&ctx, &deps, &place, &paid, None, Some((0, q.currency.clone()))).await?;
    }
    let after = checkout_row(db, &place, &row_id, false).await?;
    let order = order_by_id(db, &place, &order_id).await?;
    let (Some(after), Some(order)) = (after, order) else { return Err(not_found().into()) };
    Ok(json!({
        "checkout": checkout_out(db, &deps, &place, &after, ctx.now(), &page_links(&deps, &place).await?, Some(&q.shown()), &json!({})).await?,
        "order": order_out(db, &place, &order).await?,
        "payment": payment.as_ref().map_or(Value::Null, payment_out),
        "checks": checks,
    }))
}

async fn checkout_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let listed = checkouts_listed(&ctx, &place, s(&input, "status").as_deref(), input.get("filter")).await?;
    let shown = page_of(&listed, &input, "payments.checkouts", |c| get(c, "created_at").clone(), false, None)?;
    let mut out = Vec::new();
    let links = page_links(&deps, &place).await?;
    for r in &shown.rows {
        out.push(checkout_out(db, &deps, &place, r, ctx.now(), &links, None, &json!({})).await?);
    }
    Ok(json!({ "checkouts": out, "cursor": shown.cursor }))
}

async fn order_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let listed = orders_listed(&ctx, &place_of(&ctx)?, &input).await?;
    let paged = page_of(&listed.rows, &input, "payments.orders", |o| get(o, "createdAt").clone(), false, listed.order.as_ref())?;
    Ok(json!({ "orders": paged.rows, "cursor": paged.cursor }))
}

async fn order_fulfil(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let rp = row_place(&place);
    let id = st(&input, "id");
    let order = lock_under(
        &ctx,
        &place,
        "order",
        std::slice::from_ref(&id),
        || async { sql_one(db, "SELECT * FROM payments.orders WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL FOR UPDATE", params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str()]).await },
        &[],
        &[],
    )
    .await?;
    let Some(order) = order else { return Err(not_found().into()) };
    if let Some(contact_id) = s(&order, "contact_id")
        && !seen(&ctx, &place, &[Some(contact_id.clone())]).await?.has(&contact_id)
    {
        return Err(not_found().into());
    }
    let mut lines: Vec<Value> = arr(&order, "lines").to_vec();
    for (i, given) in arr(&input, "lines").iter().enumerate() {
        let Some(line) = lines.iter_mut().find(|l| get(l, "id") == get(given, "lineId")) else {
            return Err(invalid(format!("lines.{i}.lineId"), "That line is not on this order.").into());
        };
        let fulfilled = numf(get(line, "fulfilled"));
        let quantity = numf(get(line, "quantity"));
        let more = numf(get(given, "quantity"));
        if fulfilled + more > quantity {
            let already = if fulfilled != 0.0 && !fulfilled.is_nan() { format!(", and {} are fulfilled already", js_string(get(line, "fulfilled"))) } else { String::new() };
            return Err(invalid(format!("lines.{i}.quantity"), format!("Only {} {} ordered{already}.", js_string(get(line, "quantity")), if quantity == 1.0 { "was" } else { "were" })).into());
        }
        let next = n(line, "fulfilled") + n(given, "quantity");
        line["fulfilled"] = json!(next);
    }
    let tracking = match input.get("tracking").filter(|t| truthy(Some(t))) {
        Some(t) => json!({ "carrier": t.get("carrier").cloned().unwrap_or(Value::Null), "number": get(t, "number") }),
        None => get(&order, "tracking").clone(),
    };
    let order_id = st(&order, "id");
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
    let whole = |list: &[Value]| list.iter().all(|l| numf(get(l, "fulfilled")) >= numf(get(l, "quantity")));
    if whole(&lines) && !whole(arr(&order, "lines")) {
        record_event(&ctx, "payments.order.fulfilled", None, "order", &order_id, json!({ "orderId": order_id, "contactId": get(&order, "contact_id") }));
    }
    if b(&input, "notify") {
        if let Some(contact) = contact_info(db, &place, s(&order, "contact_id").as_deref()).await?.filter(|c| c.email.is_some()) {
            let shipped: Vec<(String, String)> = arr(&input, "lines")
                .iter()
                .filter_map(|given| lines.iter().find(|l| get(l, "id") == get(given, "lineId")).map(|l| (js_string(get(l, "description")), js_string(get(given, "quantity")))))
                .collect();
            let said = shipped_email(&st(&order, "number"), &shipped, input.get("tracking").filter(|t| truthy(Some(t))), whole(&lines));
            let sent = send_to_contact(
                &ctx,
                Message { contact_id: contact.id, channel: "email".into(), to: contact.email, subject: said.0, body: said.1.clone(), key: Some(format!("shipped:{order_id}")), email: Some((said.1, said.2)), action: None },
            )
            .await;
            if let Err(error) = sent {
                eprintln!("{}", json!({ "level": "WARN", "message": "Shipping update not emailed", "orderId": order_id, "reason": error.to_string() }));
            }
        }
    }
    let Some(after) = order_by_id(db, &place, &order_id).await? else { return Err(not_found().into()) };
    order_out(db, &place, &after).await
}

fn shipped_email(number: &str, shipped: &[(String, String)], tracking: Option<&Value>, whole: bool) -> (String, String, String) {
    let subject = if whole { format!("Your order {number} has shipped") } else { format!("Part of your order {number} has shipped") };
    let mut rows: Vec<(String, String)> = shipped.iter().map(|(item, quantity)| (item.clone(), format!("Quantity {quantity}"))).collect();
    if let Some(t) = tracking {
        if let Some(carrier) = s(t, "carrier").filter(|c| !trim(c).is_empty()) {
            rows.push(("Carrier".into(), carrier));
        }
        rows.push(("Tracking number".into(), st(t, "number")));
    }
    let blocks = vec![EmailBlock::Rows { rows }];
    (subject, email_blocks_text(&blocks), email_blocks_html(&blocks))
}

async fn transactions_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let listed = transactions_listed(&ctx, &input).await?;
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

async fn export_read(kind: ExportKind, ctx: &Ctx, place: &Place, given: &Value, hidden: &std::collections::BTreeSet<String>) -> Result<(Vec<String>, Vec<Vec<Value>>), Error> {
    match kind {
        ExportKind::Checkouts => {
            let mut columns = vec!["id".to_owned(), "status".to_owned()];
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
            let columns = ["id", "number", "createdAt", "contactId", "totalMicros", "currency"].map(str::to_owned).to_vec();
            let rows = orders_listed(ctx, place, given)
                .await?
                .rows
                .iter()
                .map(|o| vec![get(o, "id").clone(), get(o, "number").clone(), get(o, "createdAt").clone(), get(o, "contactId").clone(), get(get(o, "total"), "amountMicros").clone(), get(get(o, "total"), "currency").clone()])
                .collect();
            Ok((columns, rows))
        }
        ExportKind::Transactions => {
            let columns = ["id", "kind", "at", "amountMicros", "currency", "method", "status", "paymentAccountId", "contactId", "invoiceId", "orderId", "feeMicros"].map(str::to_owned).to_vec();
            let rows = transactions_listed(ctx, given)
                .await?
                .rows
                .iter()
                .map(|t| {
                    let fee = get(t, "fee");
                    vec![
                        get(t, "id").clone(),
                        get(t, "kind").clone(),
                        get(t, "at").clone(),
                        get(get(t, "amount"), "amountMicros").clone(),
                        get(get(t, "amount"), "currency").clone(),
                        get(t, "method").clone(),
                        get(t, "status").clone(),
                        get(t, "paymentAccountId").clone(),
                        get(t, "contactId").clone(),
                        get(t, "invoiceId").clone(),
                        get(t, "orderId").clone(),
                        if fee.is_null() { json!(0) } else { get(fee, "amountMicros").clone() },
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
    let hidden = hidden_keys(&load_fields(db, &place, Some("contact"), LoadFields::default()).await?, &ctx.visibility);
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
    let due = sql_rows(
        db,
        &format!(
            "SELECT * FROM payments.checkouts WHERE sub_account_id = $1 AND account_id = $2 AND status = 'open' AND deleted_at IS NULL
           AND (email IS NOT NULL OR phone IS NOT NULL) AND created_at < now() - payments.abandon_after()
         ORDER BY created_at LIMIT {ABANDON_BATCH} FOR UPDATE SKIP LOCKED"
        ),
        params![place.sub_account_id.as_str(), place.account_id.as_str()],
    )
    .await?;
    if due.is_empty() {
        return Ok(kept(&ctx, json!({ "abandoned": 0 })));
    }
    for row in &due {
        let row_id = st(row, "id");
        let before = snap(db, "checkout", &rp, &row_id, false).await?;
        db.query(
            "UPDATE payments.checkouts SET status = 'abandoned', version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), row_id.as_str()],
        )
        .await?;
        log_row(&ctx, "checkout", &rp, &row_id, before.as_ref()).await?;
        let shown = checkout_out(db, &deps, &place, row, ctx.now(), &page_links(&deps, &place).await?, None, &json!({})).await?;
        let price_ids: Vec<Value> = arr(row, "items").iter().map(|i| get(i, "priceId").clone()).collect();
        record_event(
            &ctx,
            "payments.checkout.abandoned",
            None,
            "checkout",
            &row_id,
            json!({ "checkoutId": row_id, "contactId": get(row, "contact_id"), "email": get(row, "email"), "phone": get(row, "phone"), "amount": get(&shown, "total"), "priceIds": price_ids }),
        );
    }
    Ok(json!({ "abandoned": due.len() }))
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
    let mut fields_url: Option<String> = None;
    let mut card_provider: Option<String> = None;
    if let Some(account) = &account {
        let provider = provider_of(&deps, &st(account, "provider")).await?;
        card_provider = Some(provider_name(provider.as_ref()));
        let customer = s(&row, "contact_id").or_else(|| s(&row, "email")).unwrap_or_else(|| row_id.clone());
        let setup = provider
            .start_card_setup(CardSetupRequest { provider_account_id: st(account, "provider_account_id"), customer, idempotency_key: format!("checkout-page:{row_id}") })
            .await
            .map_err(provider_error)?;
        fields_url = Some(provider.card_fields_or_refusal(CardFieldsRequest { provider_account_id: st(account, "provider_account_id"), setup_id: setup.setup_id }).map_err(provider_error)?.url);
    }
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
    let kinds: HashSet<String> = recurring.iter().map(|r| st(r, "id")).collect();
    let business = business_name(db, &place).await?;
    let every_manual = manual_methods(db, &place, false).await?;
    let manual: Vec<Value> = every_manual.iter().filter(|m| b(m, "on")).map(|m| json!({ "method": get(m, "method"), "instructions": get(m, "instructions") })).collect();
    let held_by = match &payment {
        Some(p) if st(p, "status") == "processing" && !is_null(p, "payment_account_id") => account_of(db, &ctx.tenant, &st(p, "payment_account_id"), false).await?,
        _ => None,
    };
    let word = match (&payment, &held_by) {
        (Some(p), Some(held_by)) => {
            let provider = provider_of(&deps, &st(held_by, "provider")).await?;
            provider_word(&provider, held_by, p, true).await.ok().flatten()
        }
        _ => None,
    };
    let upsell_ids = strings(&row, "upsell_price_ids");
    let upsells = if paid_status(&row) && !is_null(&row, "card_link_id") && !upsell_ids.is_empty() {
        sql_rows(
            db,
            "SELECT pr.id, p.name, pr.amount_micros::text, pr.currency, pr.interval FROM payments.prices pr
                 JOIN payments.products p ON p.sub_account_id = pr.sub_account_id AND p.account_id = pr.account_id AND p.id = pr.product_id
                WHERE pr.sub_account_id = $1 AND pr.account_id = $2 AND pr.id = ANY($3::uuid[]) AND pr.active AND pr.deleted_at IS NULL AND p.deleted_at IS NULL
                  AND NOT EXISTS (SELECT 1 FROM payments.orders o WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.checkout_id = $4 AND o.source = 'upsell' AND o.deleted_at IS NULL
                                    AND o.lines @> jsonb_build_array(jsonb_build_object('priceId', pr.id::text)))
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
            Some(on) => upsell_quote(db, &place, &deps, &row, &st(u, "id"), &st(on, "payment_account_id"), ctx.now(), false).await.ok(),
            None => None,
        };
        let Some(q) = q else { continue };
        if q.lines.is_empty() || q.gone().is_some() {
            continue;
        }
        offers.push(json!({ "priceId": get(u, "id"), "name": get(u, "name"), "amount": money(q.total, &q.currency), "interval": get(u, "interval") }));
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
    let choice = if open { Value::Object(choice) } else { json!({}) };
    let shown_checkout = checkout_out(db, &deps, &place, &row, ctx.now(), &page_links(&deps, &place).await?, None, &choice).await?;
    let total = get(&shown_checkout, "total");
    let total_currency = st(total, "currency");
    let theme = checkout_theme(db, &place).await?;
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
    let agreement = if open { card_agreement(&business, price_ids.iter().filter(|id| kinds.contains(*id)).count(), !upsell_ids.is_empty()) } else { None };
    let ask_payer = open && is_null(&row, "contact_id") && is_null(&row, "email");
    let ships = open && needs_shipping(db, &place, &row, &total_currency).await?;
    let check = match &word {
        Some(FoundCharge::ActionRequired { check, .. }) => json!({ "url": check.url }),
        _ => Value::Null,
    };
    let shown_manual = if (open && kinds.is_empty() && upsell_ids.is_empty()) || released { manual } else { Vec::new() };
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
        "processingFee": processing_fee,
        "fieldsUrl": fields_url,
        "provider": card_provider,
        "returnUrl": get(&row, "return_url"),
        "agreement": agreement,
        "askPayer": ask_payer,
        "ships": ships,
        "check": check,
        "manualMethods": shown_manual,
        "awaiting": awaiting,
        "upsells": offers,
    }))
}

async fn upsell_accept(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let rp = row_place(&place);
    let checkout_id = st(&input, "checkoutId");
    let row = lock_under(&ctx, &place, "checkout", std::slice::from_ref(&checkout_id), || checkout_row(db, &place, &checkout_id, true), &[], &[]).await?;
    let Some(row) = row else { return Err(not_found().into()) };
    let row_id = st(&row, "id");
    if ctx.tenant.principal.kind != PrincipalKind::Visitor {
        let buyer = match s(&row, "contact_id") {
            Some(contact_id) => Some(contact_id),
            None => match s(&row, "order_id") {
                None => None,
                Some(order_id) => sql_one(
                    db,
                    "SELECT contact_id FROM payments.orders WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                    params![place.sub_account_id.as_str(), place.account_id.as_str(), order_id.as_str()],
                )
                .await?
                .and_then(|o| s(&o, "contact_id")),
            },
        };
        if let Some(buyer) = buyer
            && !seen(&ctx, &place, &[Some(buyer.clone())]).await?.has(&buyer)
        {
            return Err(not_found().into());
        }
    }
    let upsell_ids = strings(&row, "upsell_price_ids");
    let named = s(&input, "priceId");
    let price_id = named.clone().or_else(|| upsell_ids.first().cloned());
    let Some(price_id) = price_id.filter(|p| upsell_ids.contains(p)) else {
        let message = if upsell_ids.is_empty() { "This checkout offers no upsell." } else { "This checkout does not offer that as an upsell." };
        return Err(invalid(if named.is_none() { "checkoutId" } else { "priceId" }, message).into());
    };
    let done = sql_one(
        db,
        "SELECT * FROM payments.orders WHERE sub_account_id = $1 AND account_id = $2 AND checkout_id = $3 AND source = 'upsell' AND lines @> jsonb_build_array(jsonb_build_object('priceId', $4::text)) AND deleted_at IS NULL",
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
        let out = json!({ "order": order_out(db, &place, &done).await?, "payment": paid_with.as_ref().map_or(Value::Null, payment_out), "subscriptionId": get(&done, "subscription_id") });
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
    let (Some(contact_id), Some(card_link_id)) = (contact_id.filter(|_| main.as_ref().is_some_and(|m| st(m, "status") == "succeeded")), card_link_id) else {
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
    let mut q = upsell_quote(db, &place, &deps, &row, &price_id, &account_id, ctx.now(), true).await?;
    let gone = q.gone().map(|g| st(g, "message"));
    if gone.is_some() || q.lines.is_empty() {
        return Err(invalid("priceId", gone.unwrap_or_else(|| "That upsell is no longer for sale.".to_owned())).into());
    }
    let order_id = madops_base::ids::new_id();
    let cycle = q.meta.first().and_then(|m| m.recurring.clone());
    let subscription_id = cycle.as_ref().map(|_| madops_base::ids::new_id());
    let payment = if q.total > 0 {
        let mut asked = ChargeInput::new(&place, &account);
        asked.amount_micros = q.total;
        asked.currency = q.currency.clone();
        asked.method = "card".into();
        asked.saved_token = s(&card, "provider_token");
        asked.contact_id = Some(contact_id.clone());
        asked.customer = contact_id.clone();
        asked.description = format!("Upsell from checkout {row_id}");
        asked.order_id = Some(order_id.clone());
        asked.subscription_id = subscription_id.clone();
        asked.checkout_id = Some(row_id.clone());
        asked.path = "checkoutId".into();
        asked.idempotency_key = Some(format!("upsell:{row_id}:{price_id}"));
        Some(charge(&ctx, &deps, &asked).await?)
    } else {
        None
    };
    if let (Some(subscription_id), Some((interval, every)), Some(line)) = (&subscription_id, &cycle, q.lines.first().filter(|l| filled(l, "priceId").is_some())) {
        let anchor = ctx.now();
        let period_end = period_after(anchor, Some(interval), Some(*every));
        let product_id = q.meta.first().map(|m| m.product_id.clone()).unwrap_or_default();
        let basis = start_basis(db, &place, &q.book, Some(&contact_id), &product_id, &q.currency, Some(&q.buyer)).await?;
        db.query(
            "INSERT INTO payments.subscriptions (sub_account_id, account_id, id, contact_id, price_id, quantity, status, payment_account_id, payment_method_id, current_period_end, period_anchor, checkout_id, tax_basis, unit_amount_micros, created_at)
           VALUES ($1, $2, $3, $4, $5, $6, 'active', $7, $8, $9, $10, $11, $12::jsonb, $13, clock_timestamp())",
            params![
                place.sub_account_id.as_str(),
                place.account_id.as_str(),
                subscription_id.as_str(),
                contact_id.as_str(),
                get(line, "priceId"),
                get(line, "quantity"),
                account_id.as_str(),
                st(&card, "id"),
                iso_ms(period_end),
                iso_ms(anchor),
                row_id.as_str(),
                stringify(&serde_json::to_value(&basis)?),
                n(line, "unitMicros")
            ],
        )
        .await?;
        log_row(&ctx, "subscription", &rp, subscription_id, None).await?;
        keep_renewal(&ctx, subscription_id, period_end).await?;
    }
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
        },
    )
    .await?;
    if payment.as_ref().is_none_or(|p| st(p, "status") == "succeeded") {
        order_paid(&ctx, &order_id, &row_id, Some(&contact_id), q.total, &q.currency, payment.as_ref().and_then(|p| s(p, "id")).as_deref());
        if let (Some(subscription_id), Some(_)) = (&subscription_id, &cycle) {
            subscription_created(&ctx, &place, subscription_id).await?;
        }
        receipt(&ctx, db, &place, ReceiptAbout { kind: "order", id: &order_id }, Some(&contact_id), "your order", q.total, &q.currency, None, Some(&deps)).await?;
    }
    let Some(order) = order_by_id(db, &place, &order_id).await? else { return Err(not_found().into()) };
    Ok(json!({ "order": order_out(db, &place, &order).await?, "payment": payment.as_ref().map_or(Value::Null, payment_out), "subscriptionId": subscription_id }))
}

async fn checkout_close(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let rp = row_place(&place);
    let reference = get(&input, "reference");
    own_reference(&ctx, reference, "closes the checkouts of what it sells")?;
    let found = sql_rows(
        db,
        "SELECT c.id FROM payments.checkouts c
            WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.deleted_at IS NULL AND c.status IN ('open', 'abandoned')
              AND c.created_at > now() - (payments.page_expiry() - now())
              AND (c.reference = $3::jsonb OR c.items @> jsonb_build_array(jsonb_build_object('charge', jsonb_build_object('reference', $3::jsonb))))
            ORDER BY c.id FOR UPDATE",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), stringify(&json!({ "kind": get(reference, "kind"), "id": get(reference, "id") }))],
    )
    .await?;
    for f in &found {
        let id = st(f, "id");
        let before = snap(db, "checkout", &rp, &id, false).await?;
        db.query(
            "UPDATE payments.checkouts SET status = 'closed', version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str()],
        )
        .await?;
        log_row(&ctx, "checkout", &rp, &id, before.as_ref()).await?;
    }
    let out = json!({ "closed": found.len() });
    Ok(if found.is_empty() { kept(&ctx, out) } else { out })
}

fn reference_schema() -> madops_base::z::Schema {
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
            input: z::object([("reference", reference_schema())]),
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
    use crate::schemas::{EXAMPLE_ID, bank_check, checkout, checkout_page as checkout_page_schema, checkout_status, customer, id, link_item, money_input_schema, money_schema, order, page, page_input, payment, payment_link, postal_address, transaction};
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
                visitor: Some(visitor(|input: &Value| {
                    if let Some(token) = input.get("linkToken") {
                        return token_of("payments.link", Some(token));
                    }
                    if let Some(cart) = input.get("cartId") {
                        return token_of("payments.cart", Some(cart));
                    }
                    arr(input, "items").first().and_then(|i| i.get("priceId")).and_then(|p| token_of("payments.price", Some(p)))
                })),
                title: "Start a checkout",
                description: "A visitor starts a checkout from a payment link (its token), a store cart, or the items an order form sells (bumps are further items), with their details and a coupon code. It shows what changed since the cart was filled. Another module selling its own item (an appointment) starts one nested, with lines it prices itself and the reference Payments reports the payment to.",
                input: z::object([
                    ("linkToken", z::string().optional()),
                    ("cartId", id().optional()),
                    (
                        "items",
                        z::array(z::union(vec![
                            z::object([("priceId", id()), ("variantId", id().optional()), ("quantity", z::whole_number_in(Some(1.0), None).default(1))]),
                            z::object([
                                ("amount", money_input_schema()),
                                ("name", z::string().trim().min(1).max(500)),
                                ("reference", reference_schema()),
                                ("quantity", z::whole_number_in(Some(1.0), None).default(1)),
                            ]),
                        ]))
                        .optional(),
                    ),
                    ("customer", customer().optional()),
                    ("couponCode", z::string().optional()),
                    ("reference", reference_schema().optional()),
                    ("shipping", z::boolean().optional()),
                    ("paymentAccountId", id().optional()),
                    ("contactId", id().optional()),
                    ("upsell", z::array(id()).min(1).max(10).optional()),
                    ("returnUrl", z::url_with(Some("^https$"), None).max(2000).optional()),
                ]),
                output: checkout(),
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
                name: "payments.checkouts.complete",
                visitor: Some(VisitorEntry { may_call: [&["contacts.upsert"][..], &REPORT_TOOLS[..]].concat(), ..visitor_on("payments.checkout", "id") }),
                title: "Pay a checkout",
                description: "Checks stock, prices, the coupon, shipping and tax again, then charges the card (or a gift card), makes the order, starts a subscription for a recurring price and sends a receipt. A total that changed since the payer saw it is refused until they confirm it. A payment link's or a cart's checkout that sells what ships, where the store has a shipping rate, needs a shippingRateId and the customer's address, or pickup where a pickup rate is offered. Where the store's Payment account passes on a processing fee for cards, the payer's card on the page (a visitor's call) is charged the fee on top of what it pays (the total less a gift card's part; never more than 10% of it), which the payer confirms (confirmFee) as the page shows it for the card (one lower now is charged as it is now, one higher refused); a manual method and a staff caller bear none, and the order's total never includes it. A repeat of the same checkout charges once. When the card's bank asks the payer for its own check (3D Secure), the payment waits for it: `checks` lists the provider's pages to show the payer in turn (the card kept for renewals first, then the payment), and payments.checkout-pages.checked then settles it on the provider's word. With method (cash, check or bank-transfer, one the Sub-account has switched on) in place of a card, nothing is charged: the order is placed unpaid with a payment that waits, the payer is shown how to pay, and staff mark it paid or call it off (payments.orders.mark-paid, payments.orders.mark-unpaid); a checkout that sells a recurring price or an upsell needs a card. An order that waits that way can still be paid here later, as it was placed (nothing is priced again): with a card at any time, charged for what is left to pay; or, once it gave its stock back after waiting too long, with method again, which holds the stock for the same days anew. Either takes back the stock it gave up first, and is refused naming the item when too few are left.",
                input: z::object([
                    ("id", id()),
                    ("card", z::string().optional()),
                    ("method", crate::manual_methods::manual_method_kind().optional()),
                    ("giftCardCode", z::string().optional()),
                    ("shippingRateId", id().optional()),
                    ("pickup", z::boolean().optional()),
                    ("customer", customer().optional()),
                    ("confirmTotal", money_input_schema().optional()),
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
                includes: [&[SEND_MESSAGE][..], &REPORT_TOOLS[..]].concat(),
                principals: staff_and_visitors(),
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
                description: "Checkouts, newest first: open, awaiting-payment (its order waits to be paid by cash, cheque or bank transfer), paid, failed, abandoned and recovered, with a filter on their fields.",
                input: page_input().extend(checkout_filters()),
                output: page("checkouts", checkout()),
                tables: vec![],
                action_class: ActionClass::Read,
                examples: vec![json!({ "status": "abandoned" })],
                handler: handler(checkout_list),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.orders.list",
                title: "List orders",
                description: "Orders, newest first, with where each came from (source: none for a checkout's own order, upsell, or an import's name), by id, Contact, date (from, to), status, fulfilment, source, or words in the number, an item's description or the Contact's name or email; sort by number, status, fulfilment, total or createdAt. An id from another Sub-account is simply absent, as for one that never existed.",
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
                description: "Marks items of an order fulfilled, with a tracking number; with notify, emails the customer once what shipped, its carrier and tracking number, and the order number.",
                input: z::object([
                    ("id", id()),
                    ("lines", z::array(z::object([("lineId", id()), ("quantity", z::whole_number_in(Some(1.0), None))])).min(1)),
                    ("tracking", z::object([("carrier", z::string().optional()), ("number", z::string().min(1))]).optional()),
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
            "Exports to CSV the orders payments.orders.list shows for the same filters (ids, Contact, dates, status, fulfilment, source, words) in the same order. Every bulk export by an agent waits for a person.",
        ),
        export_tool(
            "payments.transactions.export",
            ExportKind::Transactions,
            transaction_listed(),
            "Export transactions",
            "Exports to CSV the payments, refunds and payouts payments.transactions.list shows for the same filters (Contact, invoice, subscription, dates, kind, status, method, source, provider, words) in the same order. Every bulk export by an agent waits for a person.",
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: ABANDON_TOOL,
                title: "Mark abandoned checkouts",
                description: "For the platform's timers only: marks this Sub-account's checkouts that have an email or a phone and stayed unpaid past their quiet period abandoned, 200 a run, each once, and raises payments.checkout.abandoned for each. A payment after makes one recovered.",
                input: madops_base::seams::engine::due_event(),
                output: z::object([("abandoned", z::number().int().nonnegative())]),
                tables: vec!["payments.checkouts"],
                action_class: ActionClass::Irreversible,
                undo: UndoRule::none("An abandoned checkout closes as recovered when it is paid."),
                principals: vec![PrincipalKind::System],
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
                visitor: Some(visitor_on("payments.checkout", "checkoutId")),
                title: "Accept a one-click upsell",
                description: "Within an hour of paying a checkout by card, buys one of the prices it offers as upsells (upsell on payments.checkouts.create, which only the seller names; priceId, else the first offered), one of it, on the card it was paid with, which the payer agreed to as they paid, with nothing typed again: priced from the catalogue then with tax from the checkout's address, charged once, as an order of its own (placed and paid) with its receipt, and a subscription on that card for a recurring price. Accepting the same price again answers the order it made.",
                input: z::object([("checkoutId", id()), ("priceId", id().optional()), ("quantity", z::whole_number_in(Some(1.0), Some(100.0)).optional())]),
                output: z::object([("order", order()), ("payment", payment().nullable()), ("subscriptionId", id().nullable())]),
                tables: vec!["payments.orders", "payments.payments", "payments.subscriptions", "payments.sequences", "payments.variants"],
                action_class: ActionClass::Irreversible,
                undo: UndoRule::none("An upsell paid is refunded with payments.refunds.create, and its subscription cancelled; the receipt sent stays sent."),
                includes: vec![SEND_MESSAGE],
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
                visitor: Some(visitor_page_on("payments.checkout", "checkoutId")),
                title: "Open a checkout's pay page",
                description: "What a checkout's hosted pay page shows (its payUrl): who sells, its lines, discount, shipping, tax and total, the payment provider's own card fields while it is unpaid and its store can take cards (the card is typed only there, then paid with payments.checkouts.complete), the words the payer agrees to by paying when the card is kept for its subscriptions' renewals or an upsell (agreement), where the page sends the payer once it is paid, and the bank check its payment still waits for when the provider holds it for the payer (check; then payments.checkout-pages.checked). While a payment link's or a cart's checkout is unpaid and sells what ships where the store has a shipping rate (ships), the payer gives the address and chooses a rate or pickup: sent here (address, shippingRateId, pickup), the checkout is priced with them (its shipping options, shipping, tax and total), the total they then confirm when paying.",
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
            vec!["calendars.bookings.cancel"],
            "Close the checkouts of a cancelled sale",
            "Only inside the call of the module whose sale it is, as it cancels it: closes every checkout not paid yet (open or abandoned, its page still live) with a line or a reference naming what it sells, so its pay page and payments.checkouts.complete refuse it from then on. One paid, already closed, or with its payment on its way stays as it is. Answers how many it closed.",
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
