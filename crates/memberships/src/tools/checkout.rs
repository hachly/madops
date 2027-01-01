// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::attention::app_link;
use madops_base::context::{Ctx, kept};
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode};
use madops_base::event_jobs::event_job_input;
use madops_base::js;
use madops_base::ids::new_id;
use madops_base::json::iso_ms;
use madops_base::record::{EXAMPLE_ID, PRINCIPALS, Place, db_of, invalid, json_param, not_found, one, place_of, record_tool, rows, text};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, PublicToken, RoleAction, Tool, VisitorEntry, handler, WhenPaused};
use madops_base::z;
use madops_base::z::Schema;
use serde_json::{Map, Value, json};

use super::billing::all_of;
use super::common::{ID, instant, instant_of, money};
use super::entitlements::{GrantOptions, PAYMENT_READ, close, follow_pause, grant_offer, hold_purchase, subscription_now};
use super::offers::{closed, is_paid, offer_data, opens_later, plans_of, product_id, trial_days};
use super::portal::{open_to_sell, portal_visitor};
use super::visits::{Lasts, SoldVisits, end_refunded, give_back_refunded, money_back, paid_by, visits_at};
use crate::access::{EntitlementFilter, EntitlementRow, entitlements_of, item, keep_paid_until, log_entitlement, opens_at, pay_by, reopen_refunded};
use crate::members::{member_row, signs_in_as};
use crate::portal::{PORTAL_TOKEN, PORTAL_URL_CALLS, Portal, brand_portal_host, part_on, portal_by_slug, portal_of_place, portal_url};
use crate::store::{Find, MEMBERSHIPS, ObjectPatch, ObjectRow, find_object, get_object, log_object, member_data, update_object};
use crate::util::{at, at_opt, sha256_hex, spread};
use crate::visits::booked_with;

const PAID: &str = "paid";
const REFUNDED: &str = "refunded";
pub const ORDER_PAID: &str = "payments.order.paid";
const INVOICE_PAID: &str = "payments.invoice.paid";
pub const REFUND_MADE: &str = "payments.refund.made";
pub const REFUND_SETTLED: &str = "payments.refund.settled";
pub const DISPUTE: &str = "payments.dispute";
pub const SUBSCRIPTION_CREATED: &str = "payments.subscription.created";
pub const SUBSCRIPTION_ENDED: &str = "payments.subscription.ended";
pub const SUBSCRIPTION_CANCELLED: &str = "payments.subscription.cancelled";
pub const SUBSCRIPTION_CANCELLED_UNPAID: &str = "payments.subscription.cancelled-unpaid";
pub const SUBSCRIPTION_MOVED: &str = "payments.subscription.moved";
const SUBSCRIPTION_PAUSED: &str = "payments.subscription.paused";
const SUBSCRIPTION_RESUMED: &str = "payments.subscription.resumed";

const DAY_MS: i64 = 86_400_000;
const CHECKOUT_PAGE: &str = "payments.checkout-pages.get";

fn same_number(a: &Value, b: &Value) -> bool {
    a == b || (a.as_f64().is_some() && a.as_f64() == b.as_f64())
}

fn same_price(p: &Value, plan: &Value) -> bool {
    let amount = plan.get("amount").filter(|a| !a.is_null());
    let plan_recurring = plan.get("recurring").filter(|r| !r.is_null());
    let price_recurring = p.get("recurring").filter(|r| !r.is_null());
    amount.is_some_and(|a| a.get("amountMicros").is_some_and(|m| same_number(m, &p["amount"]["amountMicros"])))
        && amount.is_some_and(|a| a["currency"] == p["amount"]["currency"])
        && price_recurring.is_none() == plan_recurring.is_none()
        && match (price_recurring, plan_recurring) {
            (None, _) => true,
            (Some(r), Some(own)) => r["interval"] == own["interval"] && same_number(&r["every"], &own["every"]) && same_number(&r["payments"], &own["payments"]),
            (Some(_), None) => false,
        }
}

async fn at_price(price: Value, ctx: Ctx) -> Result<Value, Error> {
    let id = price["id"].as_str().unwrap_or("");
    let found = plan_of_price(db_of(&ctx)?, &place_of(&ctx.tenant)?, id).await?.filter(|PlanOfPrice { plan, offer }| {
        let on_sale = is_paid(std::slice::from_ref(plan)) && offer.status == "published";
        let fits = if price["active"] == true { same_price(&price, &plan.data) } else { !on_sale };
        price_id(plan) == Some(id) && plan.deleted_at.is_none() && offer.deleted_at.is_none() && !fits
    });
    Ok(json!({ "offer": found.map(|found| found.offer.name) }))
}

fn price_id(plan: &ObjectRow) -> Option<&str> {
    plan.data.get("priceId").and_then(Value::as_str)
}

pub async fn sync_catalogue(ctx: &Ctx, db: &Db, place: &Place, offer_id: &str) -> Result<(), Error> {
    let offer = get_object(db, place, "offer", offer_id, Find { lock: true, trash: false }).await?;
    let plans = plans_of(db, place, std::slice::from_ref(&offer.id)).await?;
    if offer.status != "published" || !is_paid(&plans) {
        return Ok(());
    }
    let on_sale: Vec<&ObjectRow> = plans.iter().filter(|p| p.status != "withdrawn").collect();
    let d = offer_data(&offer);
    let prices: Vec<Map<String, Value>> = on_sale
        .iter()
        .map(|p| {
            let mut price = Map::new();
            if let Some(id) = price_id(p).filter(|id| !id.is_empty()) {
                price.insert("id".to_owned(), json!(id));
            }
            price.insert("amount".to_owned(), p.data.get("amount").filter(|a| !a.is_null()).cloned().unwrap_or_else(|| json!({ "amountMicros": 0, "currency": "USD" })));
            price.insert("recurring".to_owned(), p.data.get("recurring").filter(|r| r.is_object()).map_or(Value::Null, |r| spread(&json!({ "payments": null }), r)));
            price
        })
        .collect();
    let own_product = d.get("productId").and_then(Value::as_str).map(str::to_owned);
    let result = match &own_product {
        Some(id) => ctx.tools().call("payments.products.update", json!({ "id": id, "name": offer.name, "prices": prices })).await?,
        None => {
            open_to_sell(ctx, db, place).await?;
            let mut input = Map::new();
            input.insert("name".to_owned(), json!(offer.name));
            if let Some(description) = d["description"].as_str().filter(|s| !s.is_empty()) {
                input.insert("description".to_owned(), json!(description));
            }
            let fresh: Vec<Value> = prices
                .iter()
                .map(|p| {
                    let mut out = Map::new();
                    out.insert("amount".to_owned(), p["amount"].clone());
                    if let Some(recurring) = p.get("recurring") {
                        out.insert("recurring".to_owned(), recurring.clone());
                    }
                    Value::Object(out)
                })
                .collect();
            input.insert("prices".to_owned(), json!(fresh));
            ctx.tools().call("payments.products.create", Value::Object(input)).await?
        }
    };
    let product = match result.into_result() {
        Ok(data) => data,
        Err(error) if error.code == ErrorCode::UnknownTool => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let mut free: Vec<Value> = product["prices"].as_array().map(|a| a.iter().filter(|p| p["active"] == Value::Bool(true)).cloned().collect()).unwrap_or_default();
    for plan in &on_sale {
        let held = match price_id(plan) {
            Some(id) => free.iter().position(|p| p["id"].as_str() == Some(id) && same_price(p, &plan.data)),
            None => None,
        };
        let Some(index) = held.or_else(|| free.iter().position(|p| same_price(p, &plan.data))) else { continue };
        let matched = free.remove(index);
        if plan.data.get("priceId") == matched.get("id") {
            continue;
        }
        let mut former = plan.data["formerPriceIds"].as_array().cloned().unwrap_or_default();
        former.extend(price_id(plan).map(|id| json!(id)));
        let data = spread(&plan.data, &json!({ "priceId": matched["id"], "formerPriceIds": former }));
        let after = update_object(db, place, plan, ctx.now(), ObjectPatch { data: Some(data), ..ObjectPatch::default() }).await?;
        log_object(ctx, Some(plan), &after);
    }
    if d.get("productId") != product.get("id") {
        let data = spread(&offer.data, &json!({ "productId": product["id"] }));
        let after = update_object(db, place, &offer, ctx.now(), ObjectPatch { data: Some(data), ..ObjectPatch::default() }).await?;
        log_object(ctx, Some(&offer), &after);
    }
    Ok(())
}

pub async fn withdraw_from_catalogue(ctx: &Ctx, offer: &ObjectRow, how: &str) -> Result<(), Error> {
    let Some(product) = product_id(offer) else { return Ok(()) };
    let result = if how == "trash" {
        ctx.tools().call("payments.products.delete", json!({ "id": product })).await?
    } else {
        ctx.tools().call("payments.products.update", json!({ "id": product, "prices": [] })).await?
    };
    match result.into_result() {
        Ok(_) => Ok(()),
        Err(error) if matches!(error.code, ErrorCode::UnknownTool | ErrorCode::NotFound) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

#[derive(Clone, Debug)]
pub struct PlanOfPrice {
    pub plan: ObjectRow,
    pub offer: ObjectRow,
}

pub async fn plan_of_price(db: &Db, place: &Place, price_id: &str) -> Result<Option<PlanOfPrice>, Error> {
    let plan = one(
        db,
        "SELECT id FROM membership_objects WHERE sub_account_id = $1 AND account_id = $2 AND kind = 'plan' AND (data->>'priceId' = $3 OR data->'formerPriceIds' ? $3) ORDER BY (data->>'priceId' = $3) DESC NULLS LAST, deleted_at IS NOT NULL, status = 'withdrawn' LIMIT 1",
        &[text(&place.sub_account_id), text(&place.account_id), text(price_id)],
    )
    .await?;
    let Some(plan) = plan else { return Ok(None) };
    let trash = Find { lock: false, trash: true };
    let Some(row) = find_object(db, place, "plan", &plan.string("id"), trash).await? else { return Ok(None) };
    let offer = match &row.parent_id {
        Some(parent) => find_object(db, place, "offer", parent, trash).await?,
        None => None,
    };
    Ok(offer.map(|offer| PlanOfPrice { plan: row, offer }))
}

fn bought() -> Schema {
    let trial = z::object([("paysFrom", z::bounded_local_date()), ("first", money()), ("payments", z::number().int().nullable()), ("then", money())]);
    let line = z::object([("id", ID.clone()), ("description", z::string()), ("quantity", z::number().int()), ("trial", trial.nullable()), ("opens", z::object([("on", z::bounded_local_date())]).nullable())]);
    z::object([("processing", z::boolean()), ("receipt", z::boolean()), ("paid", z::object([("fee", money())]).nullable()), ("checkout", z::object([("total", money()), ("lines", z::array(line))]))])
        .describe("What the checkout sold, as payments.checkout-pages.get gives it: null until it is paid or its payment is on its way.")
}

async fn read_payments(ctx: &Ctx, tool: &str, input: Value) -> Result<Option<Value>, Error> {
    match ctx.tools().call(tool, input).await?.into_result() {
        Ok(data) => Ok(Some(data)),
        Err(error) if matches!(error.code, ErrorCode::NotFound | ErrorCode::Forbidden | ErrorCode::UnknownTool) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub async fn payment_of(ctx: &Ctx, id: &str) -> Result<Option<Value>, Error> {
    read_payments(ctx, "payments.payments.get", json!({ "id": id })).await
}

pub async fn sale_paid(ctx: &Ctx, payment: &Value) -> Result<Option<Value>, Error> {
    if payment["duplicate"] == true {
        return Ok(None);
    }
    let (kind, id) = match (payment["orderId"].as_str(), payment["invoiceId"].as_str().filter(|_| payment["subscriptionId"].is_null())) {
        (Some(id), _) => ("order", id),
        (None, Some(id)) => ("invoice", id),
        _ => return Ok(None),
    };
    sale_of(ctx, kind, id).await
}

pub async fn sale_of(ctx: &Ctx, kind: &str, id: &str) -> Result<Option<Value>, Error> {
    let Some(data) = read_payments(ctx, &format!("payments.{kind}s.list"), json!({ "ids": [id] })).await? else { return Ok(None) };
    let Some(mut sale) = data[format!("{kind}s")].as_array().and_then(|sales| sales.iter().find(|s| s["id"].as_str() == Some(id)).cloned()) else { return Ok(None) };
    if kind == "invoice" {
        let micros = |key: &str| sale[key]["amountMicros"].as_i64().unwrap_or(0);
        let returned = micros("amountRefunded") + micros("amountRefunding");
        let back = micros("amountPaid") > 0 && returned >= micros("amountPaid");
        if back {
            sale["status"] = json!("refunded");
        }
        if returned > 0 {
            sale["refundedAsAmount"] = sale["amountRefunded"].clone();
        }
        if let Some(lines) = sale["lines"].as_array_mut() {
            lines.retain(|line| line["optional"] != true);
        }
    }
    sale["paidFor"] = json!(format!("{kind}:{id}"));
    Ok(Some(sale))
}

async fn upsell_of(db: &Db, place: &Place, offer: &ObjectRow, now: i64) -> Result<Value, Error> {
    let Some(id) = offer_data(offer)["upsellOfferId"].as_str().map(str::to_owned) else { return Ok(Value::Null) };
    let Some(upsell) = find_object(db, place, "offer", &id, Find::default()).await? else { return Ok(Value::Null) };
    if upsell.status != "published" || closed(&upsell, now) {
        return Ok(Value::Null);
    }
    let plans = plans_of(db, place, std::slice::from_ref(&upsell.id)).await?;
    let Some(plan) = plans.iter().find(|p| p.status != "withdrawn" && price_id(p).is_some_and(|id| !id.is_empty())) else { return Ok(Value::Null) };
    Ok(json!({ "offerId": upsell.id, "name": upsell.name, "planId": plan.id, "priceId": price_id(plan) }))
}

async fn way_in(ctx: &Ctx, portal: &Portal, checkout_id: Option<&str>) -> Result<Option<String>, Error> {
    let url = if ctx.tenant.principal.kind == PrincipalKind::Visitor {
        match brand_portal_host(ctx).await? {
            Some(host) => Some(app_link(&host, &format!("/portal/{}", portal.slug))?),
            None => None,
        }
    } else {
        portal_url(ctx, portal).await?
    };
    Ok(url.map(|url| checkout_id.map_or_else(|| url.clone(), |id| format!("{url}?{PAID}={id}"))))
}

async fn terms(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let asked = input["prices"].as_array().map_or(&[][..], Vec::as_slice);
    let prices: Vec<&str> = asked.iter().filter_map(|p| p["id"].as_str()).collect();
    let paying = input["link"] == true;
    let mut sold: Option<ObjectRow> = None;
    let mut trials = Vec::new();
    let mut opens = Vec::new();
    let mut gone = Vec::new();
    let mut unsold = Vec::new();
    let mut once = Vec::new();
    let mut upsell: Vec<Value> = Vec::new();
    for (price, now) in prices.iter().zip(asked) {
        let Some(found) = plan_of_price(db, &place, price).await? else { continue };
        let open = found.offer.deleted_at.is_none() && found.offer.status == "published";
        if !open || found.plan.deleted_at.is_some() || found.plan.status == "withdrawn" || price_id(&found.plan) != Some(*price) || !same_price(now, &found.plan.data) {
            unsold.push(*price);
        }
        if !open {
            continue;
        }
        if closed(&found.offer, ctx.now()) {
            gone.push(*price);
        }
        if offer_data(&found.offer)["oncePerPerson"] == true {
            once.push(*price);
        }
        if trial_days(&found.plan) > 0 {
            trials.push(json!({ "priceId": price, "days": trial_days(&found.plan) }));
        }
        if paying {
            let next = upsell_of(db, &place, &found.offer, ctx.now()).await?;
            if next["priceId"].as_str().is_some_and(|id| !prices.contains(&id)) && !upsell.contains(&next["priceId"]) {
                upsell.push(next["priceId"].clone());
            }
        }
        if let Some(at) = opens_later(&found.offer, ctx.now()) {
            opens.push(json!({ "priceId": price, "at": iso_ms(at) }));
        }
        sold.get_or_insert(found.offer);
    }
    let (mut url, mut shut, access) = (None, None, sold.is_some());
    if let Some(offer) = sold {
        let portal = portal_of_place(db, &place, false).await?;
        shut = (!portal.open()).then_some(offer.name);
        if paying {
            url = way_in(&ctx, &portal, input["checkoutId"].as_str()).await?;
        }
    }
    Ok(json!({ "access": access, "url": url, "trials": trials, "opens": opens, "closed": gone, "unsold": unsold, "once": once, "shut": shut, "upsell": upsell }))
}

fn billing_address() -> z::Schema {
    z::object([
        ("lines", z::array(z::string().max(200)).min(1).max(4)),
        ("city", z::string().max(100)),
        ("region", z::string().max(100).nullable().optional()),
        ("postalCode", z::string().max(20).nullable().optional()),
        ("country", z::string().regex("^[A-Z]{2}$", Some("a two-letter country code, such as FR"))),
    ])
}

async fn start(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    if let Some(slug) = input.get("portal").and_then(Value::as_str) {
        let portal = portal_by_slug(db, &place, slug).await?.ok_or_else(not_found)?;
        if !portal.open() {
            return Err(not_found().into());
        }
    }
    let offer = get_object(db, &place, "offer", input["offerId"].as_str().unwrap_or(""), Find::default()).await?;
    if offer.status != "published" {
        return Err(not_found().into());
    }
    if closed(&offer, ctx.now()) {
        return Err(invalid("offerId", format!("\"{}\" is not on sale right now.", offer.name)).into());
    }
    let plans: Vec<ObjectRow> = plans_of(db, &place, std::slice::from_ref(&offer.id)).await?.into_iter().filter(|p| p.status != "withdrawn").collect();
    if !is_paid(&plans) {
        return Err(invalid("offerId", format!("\"{}\" is free: it is granted, not bought.", offer.name)).into());
    }
    let plan = match input.get("planId").and_then(Value::as_str) {
        None => plans.first(),
        Some(id) => plans.iter().find(|p| p.id == id),
    };
    let Some(plan) = plan else { return Err(not_found().into()) };
    let Some(price) = price_id(plan) else { return Err(invalid("planId", "This plan is not on sale yet; publish the Offer again to put it on sale.").into()) };
    let member = if ctx.tenant.principal.kind == PrincipalKind::Member { Some(ctx.tenant.principal.id.clone()) } else { None };
    let mut customer = input.get("customer").cloned();
    if customer.is_none() {
        if let Some(member) = &member {
            let email = one(db, "SELECT email FROM contacts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[text(&place.sub_account_id), text(&place.account_id), text(member)]).await?;
            if let Some(email) = email.and_then(|r| r.str("email")).filter(|e| !e.is_empty()) {
                customer = Some(json!({ "email": email }));
            }
        }
    }
    let asked = (ctx.tenant.principal.kind == PrincipalKind::Visitor).then(|| json!({}));
    let Some(customer) = customer.or(asked) else { return Err(invalid("customer", "Give the buyer’s email.").into()) };
    let mut details = match &customer {
        Value::Object(map) => map.clone(),
        _ => Map::new(),
    };
    let address = details.remove("address");
    if let Some(address) = address {
        details.insert(
            "address".to_owned(),
            json!({
                "lines": address["lines"],
                "city": address["city"],
                "region": address.get("region").cloned().unwrap_or(Value::Null),
                "postalCode": address.get("postalCode").cloned().unwrap_or(Value::Null),
                "country": address["country"],
            }),
        );
    }
    let payment_account = offer_data(&offer)["paymentAccountId"].clone();
    let upsell = upsell_of(db, &place, &offer, ctx.now()).await?;
    let mut call = Map::new();
    call.insert("items".to_owned(), json!([{ "priceId": price, "quantity": 1 }]));
    call.insert("customer".to_owned(), Value::Object(details));
    if let Some(code) = input.get("couponCode") {
        call.insert("couponCode".to_owned(), code.clone());
    }
    call.insert("reference".to_owned(), json!({ "kind": "memberships.offer", "id": offer.id }));
    call.insert("shipping".to_owned(), json!(false));
    if !payment_account.is_null() {
        call.insert("paymentAccountId".to_owned(), payment_account);
    }
    if let Some(member) = &member {
        call.insert("contactId".to_owned(), json!(member));
    }
    let made = ctx.tools().call("payments.checkouts.create", Value::Object(call)).await?;
    let checkout = match made.into_result() {
        Ok(data) => data,
        Err(error) => {
            let own = ["portal", "offerId", "planId", "customer", "couponCode"];
            let field = if error.code == ErrorCode::InvalidInput { error.fields.as_ref().and_then(|f| f.first()).map(|f| f.path.split('.').next().unwrap_or("").to_owned()) } else { None };
            if let Some(field) = field {
                if !own.contains(&field.as_str()) {
                    return Err(invalid("offerId", error.message.clone()).into());
                }
            }
            return Err(error.into());
        }
    };
    Ok(json!({ "checkoutId": checkout["id"], "offerId": offer.id, "planId": plan.id, "upsell": upsell, "checkout": checkout }))
}

fn began_free(subscription: &Value) -> bool {
    !subscription["orderId"].is_null() && !subscription["startsAt"].is_null()
}

pub fn in_trial(subscription: &Value, now: i64) -> bool {
    let waits = subscription["status"] == "paused" && subscription["startsAt"] == subscription["currentPeriodEnd"];
    began_free(subscription) && (waits || instant_of(subscription["startsAt"].as_str(), "startsAt").ok().flatten().is_some_and(|at| at > now))
}

async fn access_over(db: &Db, place: &Place, held: &[EntitlementRow], sold: &[String], at: i64) -> Result<Option<Value>, Error> {
    let mut over = None;
    for id in sold {
        let Some(offer) = find_object(db, place, "offer", id, Find { lock: false, trash: true }).await? else { continue };
        let gone = offer.deleted_at.is_some() || closed(&offer, at);
        let own: Vec<&EntitlementRow> = held.iter().filter(|e| e.offer_id.as_deref() == Some(id.as_str())).collect();
        if !gone && (own.is_empty() || own.iter().any(|e| e.ended_at.is_none() && e.ends_at.is_none_or(|end| end > at + DAY_MS))) {
            return Ok(None);
        }
        let contact_ids = held.first().map(|e| vec![e.contact_id.clone()]).unwrap_or_default();
        let theirs = EntitlementFilter { contact_ids: Some(contact_ids), offer_id: Some(id.clone()), unended_only: true, ..EntitlementFilter::default() };
        let still = entitlements_of(db, place, &theirs).await?.iter().any(|e| opens_at(e, at));
        over = Some(json!({ "offer": offer.name, "closed": gone, "held": still }));
    }
    Ok(over)
}

async fn check_access(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let at = instant_of(input["at"].as_str(), "at")?.unwrap_or_else(|| ctx.now());
    let sold: Vec<String> = rows(
        db,
        "SELECT id FROM membership_objects WHERE sub_account_id = $1 AND account_id = $2 AND kind = 'offer' AND data->>'productId' = $3 ORDER BY id",
        &[text(&place.sub_account_id), text(&place.account_id), text(input["productId"].as_str().unwrap_or(""))],
    )
    .await?
    .iter()
    .map(|r| r.string("id"))
    .collect();
    let held = entitlements_of(db, &place, &EntitlementFilter { subscription_id: input["subscriptionId"].as_str().map(str::to_owned), ..EntitlementFilter::default() }).await?;
    let over = access_over(db, &place, &held, &sold, at).await?;
    let portal = if input["link"] == true && !sold.is_empty() { portal_of_place(db, &place, false).await.ok().filter(|p| part_on(p, "invoices") && p.setting("membersMayCancel") == true) } else { None };
    let url = match portal {
        Some(portal) => portal_url(&ctx, &portal).await?.map(|url| format!("{url}/billing")),
        None => None,
    };
    let open: Vec<&EntitlementRow> = held.iter().filter(|e| e.ended_at.is_none()).collect();
    let booked = if input["booked"] == true { booked_classes(&ctx, db, &place, &open).await? } else { Vec::new() };
    Ok(json!({ "over": over, "opens": !open.is_empty(), "booked": booked, "url": url }))
}

async fn booked_classes(ctx: &Ctx, db: &Db, place: &Place, held: &[&EntitlementRow]) -> Result<Vec<Value>, Error> {
    let ids = booked_with(db, place, &held.iter().map(|e| e.id.clone()).collect::<Vec<_>>()).await?;
    let Some(holder) = held.first().filter(|_| !ids.is_empty()) else { return Ok(Vec::new()) };
    let asked = json!({ "filter": "upcoming", "contactId": holder.contact_id, "limit": 200 });
    let Ok(found) = ctx.tools().call("calendars.bookings.list", asked).await?.into_result() else { return Ok(Vec::new()) };
    Ok(found["bookings"].as_array().into_iter().flatten().filter(|b| ids.iter().any(|id| b["id"] == id.as_str())).map(|b| b["start"].clone()).collect())
}

fn first_payment(subscription: &Value) -> Option<&Value> {
    let free = began_free(subscription);
    subscription["payments"].as_array().filter(|p| p.len() < 200)?.iter().rfind(|p| p["status"] != "failed" && (!free || p["orderId"].is_null()))
}

#[derive(Clone, Copy, Default)]
pub struct Kept {
    pub items: i64,
    pub visits: i64,
}

impl Kept {
    pub fn of(order: &Value, line: &Value) -> Self {
        let back = order["status"] == "refunded" || order["disputeLost"] == true;
        let items = if back { 0 } else { (line["quantity"].as_i64().unwrap_or(i64::MAX) - line["refunded"].as_i64().unwrap_or(0)).max(0) };
        let alone = order["lines"].as_array().is_some_and(|lines| lines.len() == 1);
        Self { items, visits: if alone && !order["refundedAsAmount"].is_null() { 0 } else { items } }
    }
}

pub struct Sold {
    pub of: PlanOfPrice,
    pub kept: Kept,
}

pub async fn plans_sold(db: &Db, place: &Place, order: &Value) -> Result<Vec<Sold>, Error> {
    let mut out: Vec<Sold> = Vec::new();
    for line in order["lines"].as_array().into_iter().flatten() {
        let Some(of) = plan_of_price(db, place, line["priceId"].as_str().unwrap_or("")).await? else { continue };
        let kept = Kept::of(order, line);
        match out.iter_mut().find(|s| s.of.plan.id == of.plan.id) {
            Some(same) => same.kept = Kept { items: same.kept.items + kept.items, visits: same.kept.visits + kept.visits },
            None => out.push(Sold { of, kept }),
        }
    }
    Ok(out)
}

pub fn kept_of(order: &Value, sold: &[Sold], plan_id: Option<&str>) -> Kept {
    sold.iter().find(|s| plan_id == Some(s.of.plan.id.as_str())).map_or_else(|| Kept::of(order, &Value::Null), |s| s.kept)
}

pub async fn after_refund(ctx: &Ctx, mut order: Value, payment: &Value, refund: &Value) -> Result<Value, Error> {
    let items = refund["items"].as_array().filter(|items| !items.is_empty());
    for line in order["lines"].as_array_mut().into_iter().flatten() {
        let more: i64 = items.into_iter().flatten().filter(|item| item["lineId"] == line["id"]).filter_map(|item| item["quantity"].as_i64()).sum();
        line["refunded"] = json!(line["refunded"].as_i64().unwrap_or(0) + more);
    }
    if items.is_none() {
        order["refundedAsAmount"] = payment["refundable"].clone();
    }
    let most = payment["refundable"]["amountMicros"].as_i64().unwrap_or(0);
    let mut all = refund["amount"]["amountMicros"].as_i64().map_or(items.is_none(), |amount| amount >= most) && payment["giftCards"]["spent"]["amountMicros"].as_i64().unwrap_or(0) == 0;
    for id in order["paymentIds"].as_array().into_iter().flatten().filter_map(Value::as_str).filter(|id| payment["id"] != **id) {
        all = all && payment_of(ctx, id).await?.is_some_and(|other| other["status"] != "succeeded" || other["refunded"] == other["amount"]);
    }
    if order["paidFor"].as_str().is_some_and(|sale| sale.starts_with("invoice:")) {
        let micros = |key: &str| order[key]["amountMicros"].as_i64().unwrap_or(0);
        all = micros("amountRefunded") + micros("amountRefunding") + refund["amount"]["amountMicros"].as_i64().unwrap_or(most) >= micros("amountPaid");
    }
    if all {
        order["status"] = json!("refunded");
    }
    Ok(order)
}

pub fn sold_at(sale: &Value) -> i64 {
    sale["createdAt"].as_str().and_then(js::date_parse).unwrap_or(i64::MAX)
}

pub fn order_paid(order: &Value) -> String {
    order["paidFor"].as_str().unwrap_or("").to_owned()
}

struct Bought {
    of: PlanOfPrice,
    visits: i64,
    subscription: Option<String>,
    lasts: Lasts,
}

async fn grant_paid(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let kind = input.get("recordKind").and_then(Value::as_str);
    let order_id = if kind == Some("order") { input["recordId"].clone() } else { Value::Null };
    let nothing = |skipped: &str| kept(&ctx, json!({ "orderId": order_id, "granted": 0, "skipped": skipped }));
    let Some(id) = input.get("recordId").and_then(Value::as_str) else { return Ok(nothing("The event names nothing.")) };
    hold_purchase(db, id).await?;
    let mut started: Vec<String> = Vec::new();
    let mut bought: Vec<Bought> = Vec::new();
    let mut lines: Vec<Sold> = Vec::new();
    let sale = if let Some(kind) = kind.filter(|k| matches!(*k, "order" | "invoice")) {
        let Some(order) = sale_of(&ctx, kind, id).await? else { return Ok(nothing("The sale is not found.")) };
        if !(order["status"] == "paid" || order["status"] == "partly-refunded") || order["disputeLost"] == true {
            return Ok(nothing("The sale is not paid."));
        }
        lines = plans_sold(db, &place, &order).await?;
        let once = lines.iter().filter(|s| s.kept.items > 0 && !js::truthy(&s.of.plan.data["recurring"]));
        bought.extend(once.map(|s| Bought { of: s.of.clone(), visits: s.kept.visits, subscription: None, lasts: Lasts::Terms }));
        if let (Some(buyer), false) = (order["contactId"].as_str(), order["subscriptionId"].is_null()) {
            let theirs = all_of(&ctx, "payments.subscriptions.list", "subscriptions", buyer).await?;
            started.extend(theirs.iter().filter(|s| s["orderId"] == order["id"]).filter_map(|s| s["id"].as_str().map(str::to_owned)));
        }
        order
    } else {
        let Some(alone) = read_payments(&ctx, PAYMENT_READ, json!({ "id": id })).await? else { return Ok(nothing("The subscription is not found.")) };
        if !alone["orderId"].is_null() || first_payment(&alone).is_some_and(|p| p["refunded"] == p["amount"]) {
            return Ok(nothing("Its order grants it, or its first payment is refunded."));
        }
        started.push(id.to_owned());
        alone
    };
    for id in &started {
        if let Some(now) = subscription_now(&ctx, Some(db), id).await?.filter(|s| s["status"] != "cancelled") {
            let starts = now["startsAt"].as_str().and_then(js::date_parse).is_none_or(|at| at <= ctx.now());
            let Some(of) = plan_of_price(db, &place, now["priceId"].as_str().unwrap_or("")).await?.filter(|s| js::truthy(&s.plan.data["recurring"])) else { continue };
            let kept = kept_of(&sale, &lines, Some(&of.plan.id));
            if kept.items == 0 {
                continue;
            }
            bought.push(Bought {
                of,
                visits: if first_payment(&sale).is_some_and(money_back) { 0 } else { kept.visits.min(now["quantity"].as_i64().unwrap_or(1)) },
                subscription: now["id"].as_str().map(str::to_owned),
                lasts: now["currentPeriodEnd"].as_str().and_then(js::date_parse).filter(|_| starts && now["status"] == "active").map_or(Lasts::NotYet, Lasts::Until),
            });
        }
    }
    let Some(buyer) = sale["contactId"].as_str() else { return Ok(nothing("It names no buyer.")) };
    let paid_by = match (sale["paidFor"].as_str(), first_payment(&sale)) {
        (Some(_), _) => Some(order_paid(&sale)),
        (None, Some(payment)) => Some(paid_by(payment)),
        _ => None,
    };
    let buyer = &signs_in_as(db, &place, buyer).await?;
    let new = member_row(db, &place, buyer, true).await?.is_none();
    let began = ctx.now();
    let mut granted = 0;
    for Bought { of: sold, visits, subscription, lasts } in bought {
        if sold.offer.deleted_at.is_some() || sold.offer.status != "published" {
            continue;
        }
        let terms = visits_at(&sold.plan, sold_at(&sale));
        let visits = terms.is_object().then(|| SoldVisits { terms, quantity: visits, paid_by: paid_by.clone(), lasts, ends_by: None });
        let options = GrantOptions {
            source: "purchase".to_owned(),
            source_ref: Some(format!("{}:{id}", kind.unwrap_or("subscription"))),
            subscription_id: subscription,
            plan_id: Some(sold.plan.id.clone()),
            make_member: true,
            visits,
            ..GrantOptions::default()
        };
        granted += i64::from(grant_offer(&ctx, db, &place, &sold.offer, buyer, options).await?.is_some());
    }
    if granted == 0 {
        return Ok(nothing("Nothing it bought is an Offer on sale not recorded yet."));
    }
    welcome_buyer(&ctx, db, &place, buyer, &sale, new, began).await?;
    for id in &started {
        if let Some(now) = subscription_now(&ctx, Some(db), id).await?.filter(|s| s["status"] == "paused") {
            follow_pause(&ctx, db, &place, &now).await?;
        }
    }
    Ok(json!({ "orderId": order_id, "granted": granted, "skipped": null }))
}

async fn made_them(ctx: &Ctx, db: &Db, place: &Place, contact_id: &str, order: &Value) -> Result<bool, Error> {
    if order["madeContact"] != true || order["contactId"] != contact_id {
        return Ok(false);
    }
    let made = one(db, "SELECT created_at FROM records WHERE sub_account_id = $1 AND account_id = $2 AND kind = 'contact' AND id = $3", &[text(&place.sub_account_id), text(&place.account_id), text(contact_id)]).await?.and_then(|r| r.ms("created_at"));
    Ok(made.is_some_and(|made| made >= ctx.now() - 60 * 60_000))
}

async fn welcome_buyer(ctx: &Ctx, db: &Db, place: &Place, contact_id: &str, order: &Value, new: bool, began: i64) -> Result<(), Error> {
    let Some(checkout_id) = order["checkoutId"].as_str() else { return Ok(()) };
    let by_email = !new || !made_them(ctx, db, place, contact_id, order).await?;
    db.query(
        "INSERT INTO membership_links (sub_account_id, account_id, id, contact_id, purpose, link_sha256, expires_at, sent_at, used_at, created_at) VALUES ($1, $2, $3, $4, 'invite', $5, $6, $7, $8, $7) ON CONFLICT (link_sha256) DO NOTHING",
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(new_id()),
            text(contact_id),
            text(sha256_hex(checkout_id)),
            at(ctx.now() + 60 * 60_000),
            at(began),
            at_opt(by_email.then(|| ctx.now())),
        ],
    )
    .await?;
    Ok(())
}

async fn bought_with(ctx: &Ctx, checkout_id: &str) -> Result<Value, Error> {
    let Some(page) = ctx.tools().call(CHECKOUT_PAGE, json!({ "checkoutId": checkout_id })).await?.into_result().ok() else { return Ok(Value::Null) };
    let checkout = &page["checkout"];
    if !(page["processing"] == true || matches!(checkout["status"].as_str(), Some("paid" | "recovered"))) {
        return Ok(Value::Null);
    }
    let line = |l: &Value| {
        let (trial, opens) = (&l["trial"], &l["opens"]);
        json!({
            "id": l["id"],
            "description": l["description"],
            "quantity": l["quantity"],
            "trial": if trial.is_null() { Value::Null } else { json!({ "paysFrom": trial["paysFrom"], "first": trial["first"], "payments": trial["payments"], "then": trial["then"] }) },
            "opens": if opens.is_null() { Value::Null } else { json!({ "on": opens["on"] }) },
        })
    };
    let lines: Vec<Value> = checkout["lines"].as_array().into_iter().flatten().map(line).collect();
    let paid = &page["paid"];
    Ok(json!({ "processing": page["processing"], "receipt": page["receipt"], "paid": if paid.is_null() { Value::Null } else { json!({ "fee": paid["fee"] }) }, "checkout": { "total": checkout["total"], "lines": lines } }))
}

async fn welcome(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let portal = portal_by_slug(db, &place, input["portal"].as_str().unwrap_or("")).await?.ok_or_else(not_found)?;
    let paid = bought_with(&ctx, input["checkoutId"].as_str().unwrap_or("")).await?;
    let link = one(
        db,
        "SELECT contact_id, expires_at, used_at, created_at FROM membership_links WHERE sub_account_id = $1 AND account_id = $2 AND link_sha256 = $3 AND purpose = 'invite'",
        &[text(&place.sub_account_id), text(&place.account_id), text(sha256_hex(input["checkoutId"].as_str().unwrap_or("")))],
    )
    .await?;
    let Some(link) = link else { return Ok(json!({ "ready": false, "choosesPassword": false, "opens": null, "bought": paid })) };
    let bought = rows(
        db,
        "SELECT DISTINCT o.id, o.data->'items' AS items FROM membership_entitlements e JOIN membership_objects o ON o.sub_account_id = e.sub_account_id AND o.account_id = e.account_id AND o.id = e.offer_id\n      WHERE e.sub_account_id = $1 AND e.account_id = $2 AND e.contact_id = $3 AND e.source = 'purchase' AND e.created_at >= $4 AND e.ended_at IS NULL",
        &[text(&place.sub_account_id), text(&place.account_id), text(link.string("contact_id")), at(link.ms("created_at").unwrap_or(0))],
    )
    .await?;
    let opens = match bought.as_slice() {
        [offer] => match offer.value("items").as_array().map(Vec::as_slice) {
            Some([item]) => ["course", "community", "page"].iter().zip(["courses", "communities", "pages"]).find(|(kind, part)| item["kind"] == **kind && part_on(&portal, part)).map_or(Value::Null, |_| item.clone()),
            _ => Value::Null,
        },
        _ => Value::Null,
    };
    let choosing = link.ms("used_at").is_none() && link.ms("expires_at").unwrap_or(0) > ctx.now();
    Ok(json!({ "ready": true, "choosesPassword": choosing, "opens": opens, "bought": paid }))
}

async fn returned(ctx: &Ctx, db: &Db, place: &Place, payment: &Value, order: Option<&Value>, kept: bool) -> Result<Vec<EntitlementRow>, Error> {
    let held_by = |filter: EntitlementFilter| async move {
        let mut held = entitlements_of(db, place, &EntitlementFilter { unended_only: !kept, ..filter }).await?;
        held.retain(|e| !kept || e.ended_reason.as_deref() == Some(REFUNDED));
        Ok::<_, Error>(held)
    };
    let bought = |source: String| EntitlementFilter { source_ref: Some(source), ..EntitlementFilter::default() };
    let runs = |subscription: Option<&Value>| subscription.is_none_or(|s| s["status"] != "cancelled");
    if let Some(order) = order {
        let sold = plans_sold(db, place, order).await?;
        let mut out = Vec::new();
        for held in held_by(bought(order_paid(order))).await? {
            if (kept_of(order, &sold, held.plan_id.as_deref()).items > 0) != kept {
                continue;
            }
            let subscription = match held.subscription_id() {
                Some(subscription) => subscription_now(ctx, Some(db), subscription).await?,
                None => None,
            };
            if !subscription.as_ref().is_some_and(began_free) && (!kept || runs(subscription.as_ref())) {
                out.push(held);
            }
        }
        return Ok(out);
    }
    let Some(id) = payment["subscriptionId"].as_str().filter(|_| payment["orderId"].is_null()) else { return Ok(Vec::new()) };
    if (payment["refunded"] == payment["amount"] || payment["dispute"]["lost"] == true) == kept {
        return Ok(Vec::new());
    }
    let paid = read_payments(ctx, PAYMENT_READ, json!({ "id": id })).await?;
    let Some(paid) = paid.filter(|s| first_payment(s).is_some_and(|p| p["id"] == payment["id"])) else { return Ok(Vec::new()) };
    if kept && !runs(subscription_now(ctx, Some(db), id).await?.as_ref()) {
        return Ok(Vec::new());
    }
    if began_free(&paid) {
        return held_by(EntitlementFilter { subscription_id: Some(id.to_owned()), ..EntitlementFilter::default() }).await;
    }
    held_by(bought(format!("subscription:{id}"))).await
}

async fn held_payment(ctx: &Ctx, db: &Db, id: &str) -> Result<Option<(Value, Option<Value>)>, Error> {
    let Some(payment) = payment_of(ctx, id).await? else { return Ok(None) };
    if let Some(bought) = ["orderId", "subscriptionId", "invoiceId"].into_iter().find_map(|key| payment[key].as_str()) {
        hold_purchase(db, bought).await?;
    }
    let order = sale_paid(ctx, &payment).await?;
    Ok(Some((payment, order)))
}

async fn reopen_paid(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nothing = |skipped: &str| kept(&ctx, json!({ "reopened": 0, "visits": 0, "skipped": skipped }));
    let Some(id) = input["recordId"].as_str() else { return Ok(nothing("The event names nothing.")) };
    let Some((payment, order)) = held_payment(&ctx, db, id).await? else { return Ok(nothing("The payment is not found.")) };
    let mut reopened = 0;
    for held in returned(&ctx, db, &place, &payment, order.as_ref(), true).await? {
        let Some(mut after) = reopen_refunded(db, &place, &held.id).await? else { continue };
        let subscription = match held.subscription_id() {
            Some(id) => subscription_now(&ctx, Some(db), id).await?,
            None => None,
        };
        if let Some(end) = subscription.and_then(|s| s["currentPeriodEnd"].as_str().and_then(js::date_parse)) {
            after = keep_paid_until(db, &place, &held.id, held.ends_at.map_or(end, |own| own.min(end))).await?;
        }
        log_entitlement(&ctx, Some(&held), &after);
        if let Some(subscription) = after.subscription_id()
            && let Some(now) = subscription_now(&ctx, Some(db), subscription).await?
        {
            follow_pause(&ctx, db, &place, &now).await?;
        }
        reopened += 1;
    }
    let visits = give_back_refunded(&ctx, db, &place, &payment, order.as_ref(), input["eventId"].as_str().unwrap_or("")).await?;
    if reopened == 0 && visits == 0 {
        return Ok(nothing("The refund ended nothing that is kept after all."));
    }
    Ok(json!({ "reopened": reopened, "visits": visits, "skipped": null }))
}

async fn end_paid(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nothing = |skipped: &str| kept(&ctx, json!({ "ended": 0, "skipped": skipped }));
    let Some(id) = input.get("recordId").and_then(Value::as_str) else { return Ok(nothing("The event names nothing.")) };
    let mut runs_as = None;
    let mut visits = 0;
    let refund = input["type"] == REFUND_MADE || input["type"] == DISPUTE;
    let paid_for = if refund {
        let Some((payment, order)) = held_payment(&ctx, db, id).await? else { return Ok(nothing("The payment is not found.")) };
        let over = returned(&ctx, db, &place, &payment, order.as_ref(), false).await?;
        if (input["type"] == REFUND_MADE && money_back(&payment)) || payment["dispute"]["lost"] == true {
            visits = end_refunded(&ctx, db, &place, &payment, order.as_ref(), input["eventId"].as_str().unwrap_or("")).await?;
        }
        over
    } else {
        let Some(now) = subscription_now(&ctx, Some(db), id).await? else { return Ok(nothing("The subscription is not found.")) };
        runs_as = now["id"].as_str().filter(|_| now["status"] != "cancelled").map(str::to_owned);
        entitlements_of(db, &place, &EntitlementFilter { subscription_id: Some(id.to_owned()), unended_only: true, ..EntitlementFilter::default() }).await?
    };
    if visits > 0 && paid_for.is_empty() {
        return Ok(json!({ "ended": 0, "skipped": null }));
    }
    if paid_for.is_empty() || runs_as.as_deref() == Some(id) {
        return Ok(nothing("No open purchase ends with it."));
    }
    let Some(now) = runs_as else {
        let ended = close(&ctx, db, &place, &paid_for, if refund { REFUNDED } else { "cancelled" }).await?;
        return Ok(json!({ "ended": ended.len(), "skipped": null }));
    };
    for held in paid_for {
        log_entitlement(&ctx, Some(&held), &pay_by(db, &place, &held.id, &now).await?);
    }
    Ok(json!({ "ended": 0, "skipped": null }))
}

async fn pause_paid(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = match input.get("recordId").and_then(Value::as_str) {
        Some(id) => subscription_now(&ctx, Some(db), id).await?,
        None => None,
    };
    let changed = match &now {
        Some(now) => follow_pause(&ctx, db, &place, now).await?,
        None => 0,
    };
    let out = json!({ "changed": changed });
    Ok(if changed > 0 { out } else { kept(&ctx, out) })
}

pub fn tools() -> Vec<Tool> {
    let start_tool = record_tool(Tool {
        name: "memberships.checkout.start",
        title: "Start an Offer's checkout",
        description: "Starts the checkout of a published paid Offer on one of its plans (the first on sale unless planId names another), with the buyer's details (a visitor may leave them for the pay page), their billing address and a coupon code: Payments' hosted checkout on the Offer's Payment account (else the Sub-account's default), whose tax (worked out from the billing address) and total show before the buyer pays with payments.checkouts.complete (the card only in the provider's hosted fields). Nothing ships, so no shipping is asked. A plan with a free trial costs nothing today: the card is kept, access opens at once and the first payment is taken on the day the trial ends (each line's trial says when and how much); a buyer who already had one of this Offer pays from today. Once the payment succeeds the buyer becomes a Member holding the Offer, with the source 'purchase', and the pay page leads on to the Client Portal; nothing is granted until then. When the Offer names an upsell on sale, the checkout offers it in one click once paid (payments.upsells.accept, with the same card), granted the same way.",
        input: z::object([
            ("portal", z::string().min(1).max(100).optional()),
            ("offerId", ID.clone()),
            ("planId", ID.clone().optional()),
            (
                "customer",
                z::object([
                    ("email", z::string().max(320)),
                    ("firstName", z::string().max(100).optional()),
                    ("lastName", z::string().max(100).optional()),
                    ("phone", z::string().max(40).optional()),
                    ("address", billing_address().optional()),
                ])
                .optional(),
            ),
            ("couponCode", z::string().max(100).optional()),
        ]),
        output: z::object([
            ("checkoutId", ID.clone()),
            ("offerId", ID.clone()),
            ("planId", ID.clone()),
            ("upsell", z::object([("offerId", ID.clone()), ("name", z::string()), ("planId", ID.clone()), ("priceId", ID.clone())]).nullable()),
            ("checkout", z::record(z::string(), z::unknown())),
        ]),
        tables: vec!["payments.checkouts"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::Create },
        principals: [PRINCIPALS.as_slice(), &[PrincipalKind::Member, PrincipalKind::Visitor]].concat(),
        visitor: Some(VisitorEntry {
            turnstile: false,
            token: Arc::new(|input: &Value| input.get("portal").and_then(Value::as_str).map(|value| PublicToken { kind: PORTAL_TOKEN.to_owned(), value: value.to_owned() })),
            host: false,
            portal_host: false,
            form_on: None,
            may_call: vec!["payments.checkouts.create"],
            own_object: false,
            proves: None,
            allowed_hosts: None,
        }),
        includes: vec!["payments.checkouts.create"],
        copy: member_data(),
        examples: vec![
            json!({ "offerId": EXAMPLE_ID, "customer": { "email": "cy@example.com" } }),
            json!({ "portal": "a5e7905efe404975a8dddcd4", "offerId": EXAMPLE_ID, "customer": { "email": "cy@example.com" } }),
        ],
        handler: handler(start),
        ..Tool::default()
    });
    let terms_tool = record_tool(Tool {
        name: "memberships.checkout.terms",
        title: "On what terms Offers are sold now",
        description: "From inside Payments' checkout and new subscription tools only, each time they price a sale: whether one of the prices it sells is a published Offer's plan (access), and of them, those with a free trial, with its days, those whose Offer opens later, with when, those whose Offer has closed, those that are or were a plan's and that no published Offer sells at today (unsold), and the name of one nobody can buy now because the Client Portal it opens in is off or unpublished (shut): it is shown, never sold. With link, as a checkout starts and as it is paid, also the price each of those Offers names as its upsell and the Client Portal's address its buyer goes on to.",
        input: z::object([("prices", z::array(json_param(z::object([("id", ID.clone()), ("amount", json_param(money())), ("recurring", z::unknown().optional()), ("active", z::boolean())])))), ("link", z::boolean().optional()), ("checkoutId", z::string().nullable().optional())]),
        output: z::object([
            ("access", z::boolean()),
            ("url", z::string().nullable()),
            ("trials", z::array(z::object([("priceId", ID.clone()), ("days", z::number().int())]))),
            ("opens", z::array(z::object([("priceId", ID.clone()), ("at", instant())]))),
            ("closed", z::array(ID.clone())),
            ("unsold", z::array(ID.clone())),
            ("once", z::array(ID.clone())),
            ("shut", z::string().nullable()),
            ("upsell", z::array(ID.clone())),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::View },
        principals: [PRINCIPALS.as_slice(), &[PrincipalKind::Member, PrincipalKind::Visitor]].concat(),
        visitor: Some(VisitorEntry { token: Arc::new(|_| None), may_call: vec!["brands.theme.get"], ..portal_visitor() }),
        nested_in: Some(vec![
            "payments.checkouts.create",
            "payments.checkouts.update",
            "payments.checkouts.complete",
            "payments.checkouts.list",
            "payments.checkouts.abandon",
            "payments.checkout-pages.get",
            "payments.checkout-pages.checked",
            "payments.upsells.accept",
            "payments.subscriptions.create",
            "payments.subscriptions.preview",
        ]),
        includes: PORTAL_URL_CALLS.to_vec(),
        copy: member_data(),
        examples: vec![json!({ "prices": [{ "id": EXAMPLE_ID, "amount": { "amountMicros": 10_000_000, "currency": "USD" }, "recurring": null, "active": true }] })],
        handler: handler(terms),
        ..Tool::default()
    });
    let at_price_tool = record_tool(Tool {
        name: "memberships.offers.plans.at-price",
        title: "Whether an Offer sells at a price",
        description: "From inside Payments' product tools and Undo only, where a price changes or stops selling: names the Offer whose plan holds that price and would no longer match its amount or interval, or would lose it while on sale.",
        input: z::object([("id", ID.clone()), ("amount", json_param(money()).optional()), ("recurring", z::unknown().optional()), ("active", z::boolean())]),
        output: z::object([("offer", z::string().nullable())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::View },
        nested_in: Some(vec!["payments.products.update", "payments.products.copy", "payments.products.delete", "activity-log.undo", "activity-log.check-undone"]),
        copy: member_data(),
        examples: vec![json!({ "id": EXAMPLE_ID, "active": false })],
        handler: handler(at_price),
        ..Tool::default()
    });
    let access_tool = record_tool(Tool {
        name: "memberships.purchases.access",
        title: "Whether a subscription still opens its Offer",
        description: "From inside Payments' subscription tools only, before a renewal is charged or shown: names the Offer the subscription pays for when its access will have ended for good by then (the Offer closed or was deleted, or what it paid for ended; held says whether its holder still has the Offer another way), says whether it opens anything to its holder, which a pause closes, with booked, when the classes to come start that its visits pay for, and with link, gives the Client Portal page where its holder can cancel it (null while the portal does not let them).",
        input: z::object([("subscriptionId", ID.clone()), ("productId", ID.clone()), ("at", instant()), ("link", z::boolean().optional()), ("booked", z::boolean().optional())]),
        output: z::object([("over", z::object([("offer", z::string()), ("closed", z::boolean()), ("held", z::boolean())]).nullable()), ("opens", z::boolean()), ("booked", z::array(instant())), ("url", z::string().nullable())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::View },
        principals: [PRINCIPALS.as_slice(), &[PrincipalKind::Member, PrincipalKind::Provider, PrincipalKind::Visitor]].concat(),
        visitor: Some(VisitorEntry { token: Arc::new(|_| None), ..portal_visitor() }),
        nested_in: Some(vec!["payments.subscriptions.renew", "payments.subscriptions.replan", "payments.subscriptions.retry", "payments.subscriptions.get", "payments.subscriptions.pause", "payments.subscriptions.preview-change", "payments.events.receive", "payments.card-links.page", "payments.card-links.confirm"]),
        includes: [PORTAL_URL_CALLS.as_slice(), &["calendars.bookings.list"]].concat(),
        copy: member_data(),
        examples: vec![json!({ "subscriptionId": EXAMPLE_ID, "productId": EXAMPLE_ID, "at": "2027-02-04T00:00:00.000Z" })],
        handler: handler(check_access),
        ..Tool::default()
    });
    let grant_tool = record_tool(Tool {
        name: "memberships.purchases.grant",
        title: "Grant what an order or an invoice bought",
        description: "The platform's own job: once an order or an invoice is paid in full, or a subscription staff started without an order, each Offer it bought makes its buyer a Member (with their sign-in link by email, and a password to choose on the page they paid from when nobody held that account) with an entitlement of its own, also where they hold the Offer already; once however often it is told. The Offer stays open while one of their entitlements to it does. A plan that grants visits gives those it was sold with. An unpaid order grants nothing.",
        input: event_job_input(),
        output: z::object([("orderId", ID.clone().nullable()), ("granted", z::number().int()), ("skipped", z::string().nullable())]),
        tables: vec!["membership_entitlements", "membership_members", "membership_links", "membership_visits"],
        action_class: ActionClass::Reversible,
        principals: vec![PrincipalKind::System],
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::Edit },
        copy: member_data(),
        on_events: vec![ORDER_PAID, INVOICE_PAID, SUBSCRIPTION_CREATED],
        when_paused: Some(WhenPaused::Hold),
        platform_calls: vec![
            "payments.orders.list",
            "payments.invoices.list",
            "payments.subscriptions.list",
            PAYMENT_READ,
        ],
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": ORDER_PAID, "recordKind": "order", "recordId": EXAMPLE_ID })],
        handler: handler(grant_paid),
        ..Tool::default()
    });
    let welcome_tool = record_tool(Tool {
        name: "memberships.checkout.welcome",
        title: "Read what a buyer does after paying",
        description: "For the portal's page a paid checkout leads on to, by that checkout's id, which only its payer holds: whether what it bought is granted yet (ready), whether its buyer chooses a password right there (choosesPassword: memberships.auth.sign-in with the checkout's id as its link, once, within an hour), the one thing it opens, to land on, and what they bought, to say it went through. The password is chosen there only when this purchase made them a Contact and a Member; anyone on file before signs in or uses the link emailed to them.",
        input: z::object([("portal", z::string().min(1).max(100)), ("checkoutId", z::string().min(10).max(200))]),
        output: z::object([("ready", z::boolean()), ("choosesPassword", z::boolean()), ("opens", item().nullable()), ("bought", bought().nullable())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::View },
        principals: vec![PrincipalKind::Visitor],
        visitor: Some(VisitorEntry { may_call: vec![CHECKOUT_PAGE], ..portal_visitor() }),
        copy: member_data(),
        includes: vec![CHECKOUT_PAGE],
        examples: vec![json!({ "portal": "a5e7905efe404975a8dddcd4", "checkoutId": EXAMPLE_ID })],
        handler: handler(welcome),
        ..Tool::default()
    });
    let end_tool = record_tool(Tool {
        name: "memberships.purchases.end",
        title: "End what a refund or an ended subscription paid for",
        description: "The platform's own job: a full refund of a purchase's payment (after a free trial, the first one), a dispute of it lost, or the end of its subscription, ends the entitlement it paid for at once, on the web and in the member apps, as 'refunded' (the money went back) or 'cancelled'. A refund that names the order's items ends what those gave, and no more; an amount alone ends only the visits not used yet, and only where nothing else was sold. A subscription moved to another Payment account goes on paying for it.",
        input: event_job_input(),
        output: z::object([("ended", z::number().int()), ("skipped", z::string().nullable())]),
        tables: vec!["membership_entitlements", "membership_visits"],
        action_class: ActionClass::Reversible,
        principals: vec![PrincipalKind::System],
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::Edit },
        copy: member_data(),
        on_events: vec![REFUND_MADE, DISPUTE, SUBSCRIPTION_ENDED, SUBSCRIPTION_CANCELLED, SUBSCRIPTION_CANCELLED_UNPAID, SUBSCRIPTION_MOVED],
        when_paused: Some(WhenPaused::Hold),
        platform_calls: vec!["payments.orders.list", "payments.invoices.list", "payments.payments.get", PAYMENT_READ],
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": REFUND_MADE, "recordKind": "refund", "recordId": EXAMPLE_ID })],
        handler: handler(end_paid),
        ..Tool::default()
    });
    let pause_tool = record_tool(Tool {
        name: "memberships.purchases.pause",
        title: "Close what a paused subscription pays for",
        description: "The platform's own job: while a subscription is paused, what it pays for is closed to its holder, on the web and in the member apps, and opens again once it goes on; its visits last until the paid days that were kept end. Their progress, posts and certificates stay, and so does what they hold another way.",
        input: event_job_input(),
        output: z::object([("changed", z::number().int())]),
        tables: vec!["membership_entitlements", "membership_visits"],
        action_class: ActionClass::Reversible,
        principals: vec![PrincipalKind::System],
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::Edit },
        copy: member_data(),
        on_events: vec![SUBSCRIPTION_PAUSED, SUBSCRIPTION_RESUMED],
        when_paused: Some(WhenPaused::Hold),
        platform_calls: vec![PAYMENT_READ],
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": SUBSCRIPTION_PAUSED, "recordKind": "subscription", "recordId": EXAMPLE_ID })],
        handler: handler(pause_paid),
        ..Tool::default()
    });
    let reopen_tool = record_tool(Tool {
        name: "memberships.purchases.reopen",
        title: "Give back what a failed refund ended",
        description: "The platform's own job: when the payment provider says a refund failed after all, the access and the visits it ended come back as they were, once, less what the money that is still back ends. A subscription cancelled since stays ended.",
        input: event_job_input(),
        output: z::object([("reopened", z::number().int()), ("visits", z::number().int()), ("skipped", z::string().nullable())]),
        tables: vec!["membership_entitlements", "membership_visits"],
        action_class: ActionClass::Reversible,
        principals: vec![PrincipalKind::System],
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::Edit },
        copy: member_data(),
        on_events: vec![REFUND_SETTLED],
        when_paused: Some(WhenPaused::Hold),
        platform_calls: vec!["payments.orders.list", "payments.invoices.list", "payments.payments.get", PAYMENT_READ],
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": REFUND_SETTLED, "recordKind": "refund", "recordId": EXAMPLE_ID })],
        handler: handler(reopen_paid),
        ..Tool::default()
    });
    vec![start_tool, terms_tool, at_price_tool, access_tool, grant_tool, welcome_tool, end_tool, pause_tool, reopen_tool]
}
