// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::{Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode};
use madops_base::event_jobs::event_job_input;
use madops_base::record::{EXAMPLE_ID, PRINCIPALS, Place, db_of, invalid, not_found, one, place_of, record_tool, rows, text};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, PublicToken, RoleAction, Tool, VisitorEntry, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use super::common::ID;
use super::entitlements::{GrantOptions, grant_offer};
use super::offers::{is_paid, offer_data, plans_of, product_id};
use crate::access::{EntitlementFilter, EntitlementRow, end_entitlement, entitlement_by_id, entitlements_of, log_entitlement};
use crate::portal::{PORTAL_TOKEN, portal_by_slug};
use crate::store::{Find, MEMBERSHIPS, ObjectPatch, ObjectRow, find_object, get_object, log_object, member_data, update_object};
use crate::util::spread;

pub const ORDER_PLACED: &str = "payments.order.placed";
pub const ORDER_PAID: &str = "payments.order.paid";
pub const REFUND_MADE: &str = "payments.refund.made";
pub const DISPUTE: &str = "payments.dispute";
pub const SUBSCRIPTION_ENDED: &str = "payments.subscription.ended";
pub const SUBSCRIPTION_CANCELLED_UNPAID: &str = "payments.subscription.cancelled-unpaid";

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
            (Some(r), Some(own)) => r["interval"] == own["interval"] && same_number(&r["every"], &own["every"]),
            (Some(_), None) => false,
        }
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
            if let Some(recurring) = p.data.get("recurring").filter(|r| madops_base::js::truthy(r)) {
                price.insert("recurring".to_owned(), recurring.clone());
            }
            price
        })
        .collect();
    let own_product = d.get("productId").and_then(Value::as_str).map(str::to_owned);
    let result = match &own_product {
        Some(id) => ctx.tools().call("payments.products.update", json!({ "id": id, "name": offer.name, "prices": prices })).await?,
        None => {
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
        let data = spread(&plan.data, &json!({ "priceId": matched["id"] }));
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

pub struct PlanOfPrice {
    pub plan: ObjectRow,
    pub offer: ObjectRow,
}

pub async fn plan_of_price(db: &Db, place: &Place, price_id: &str) -> Result<Option<PlanOfPrice>, Error> {
    let plan = one(
        db,
        "SELECT id FROM membership_objects WHERE sub_account_id = $1 AND account_id = $2 AND kind = 'plan' AND data->>'priceId' = $3 LIMIT 1",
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

async fn order_of(ctx: &Ctx, id: &str) -> Result<Option<Value>, Error> {
    let read = ctx.tools().call("payments.orders.list", json!({ "ids": [id] })).await?;
    let Some(data) = read.data() else { return Ok(None) };
    Ok(data.get("orders").and_then(Value::as_array).and_then(|orders| orders.iter().find(|o| o["id"].as_str() == Some(id)).cloned()))
}

async fn payment_of(ctx: &Ctx, id: &str) -> Result<Option<Value>, Error> {
    let read = ctx.tools().call("payments.payments.get", json!({ "id": id })).await?;
    Ok(read.data().cloned())
}

async fn upsell_of(db: &Db, place: &Place, offer: &ObjectRow) -> Result<Value, Error> {
    let Some(id) = offer_data(offer)["upsellOfferId"].as_str().map(str::to_owned) else { return Ok(Value::Null) };
    let Some(upsell) = find_object(db, place, "offer", &id, Find::default()).await? else { return Ok(Value::Null) };
    if upsell.status != "published" {
        return Ok(Value::Null);
    }
    let plans = plans_of(db, place, std::slice::from_ref(&upsell.id)).await?;
    let Some(plan) = plans.iter().find(|p| p.status != "withdrawn" && price_id(p).is_some_and(|id| !id.is_empty())) else { return Ok(Value::Null) };
    Ok(json!({ "offerId": upsell.id, "name": upsell.name, "planId": plan.id, "priceId": price_id(plan) }))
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
        let portal = portal_by_slug(db, &place, slug).await?;
        if !portal.enabled() || !portal.published {
            return Err(not_found().into());
        }
    }
    let offer = get_object(db, &place, "offer", input["offerId"].as_str().unwrap_or(""), Find::default()).await?;
    if offer.status != "published" {
        return Err(not_found().into());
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
    let Some(customer) = customer else { return Err(invalid("customer", "Give the buyer’s email.").into()) };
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
    let upsell = upsell_of(db, &place, &offer).await?;
    let mut call = Map::new();
    call.insert("items".to_owned(), json!([{ "priceId": price, "quantity": 1 }]));
    call.insert("customer".to_owned(), Value::Object(details));
    if let Some(code) = input.get("couponCode") {
        call.insert("couponCode".to_owned(), code.clone());
    }
    call.insert("reference".to_owned(), json!({ "kind": "memberships.offer", "id": offer.id }));
    call.insert("shipping".to_owned(), json!(false));
    if !upsell.is_null() {
        call.insert("upsell".to_owned(), json!([upsell["priceId"]]));
    }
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

async fn grant_paid(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let record_kind = input.get("recordKind").and_then(Value::as_str);
    let record_id = input.get("recordId").and_then(Value::as_str);
    let nothing = |skipped: &str| kept(&ctx, json!({ "orderId": if record_kind == Some("order") { input.get("recordId").cloned().unwrap_or(Value::Null) } else { Value::Null }, "granted": 0, "skipped": skipped }));
    let (Some("order"), Some(order_id)) = (record_kind, record_id) else { return Ok(nothing("The event names no order.")) };
    let Some(order) = order_of(&ctx, order_id).await? else { return Ok(nothing("The order is not found.")) };
    if order["status"] != "paid" {
        return Ok(nothing("The order is not paid."));
    }
    let Some(contact_id) = order["contactId"].as_str().map(str::to_owned) else { return Ok(nothing("The order names no buyer.")) };
    let order_id = order["id"].as_str().unwrap_or("").to_owned();
    let mut granted = 0;
    for line in order["lines"].as_array().cloned().unwrap_or_default() {
        let Some(price) = line["priceId"].as_str() else { continue };
        let Some(found) = plan_of_price(db, &place, price).await? else { continue };
        if found.offer.deleted_at.is_some() || found.offer.status != "published" {
            continue;
        }
        let options = GrantOptions { source: "purchase".to_owned(), source_ref: Some(format!("order:{order_id}")), plan_id: Some(found.plan.id.clone()), make_member: true, ..GrantOptions::default() };
        let Some(row) = grant_offer(&ctx, db, &place, &found.offer, &contact_id, options).await? else { continue };
        rows(
            db,
            "UPDATE membership_entitlements SET surfaces = surfaces || jsonb_build_object('paymentIds', $4::jsonb, 'subscriptionId', $5::text) WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            &[
                text(&place.sub_account_id),
                text(&place.account_id),
                text(&row.id),
                text(serde_json::to_string(&order["paymentIds"]).unwrap_or_default()),
                Param::from(order["subscriptionId"].as_str().map(str::to_owned)),
            ],
        )
        .await?;
        granted += 1;
    }
    if granted == 0 {
        return Ok(nothing("Nothing on the order is an Offer not held already."));
    }
    Ok(json!({ "orderId": order_id, "granted": granted, "skipped": null }))
}

async fn end_paid(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nothing = |skipped: &str| kept(&ctx, json!({ "ended": 0, "skipped": skipped }));
    let Some(record_id) = input.get("recordId").and_then(Value::as_str) else { return Ok(nothing("The event names nothing.")) };
    let kind = input.get("type").and_then(Value::as_str).unwrap_or("");
    let found: Vec<EntitlementRow>;
    let reason;
    if kind == REFUND_MADE || kind == DISPUTE {
        let Some(payment) = payment_of(&ctx, record_id).await? else { return Ok(nothing("The payment is not found.")) };
        let Some(order_id) = payment.get("orderId").and_then(Value::as_str).map(str::to_owned) else { return Ok(nothing("The payment paid for no order.")) };
        if kind == DISPUTE {
            if payment.get("dispute").and_then(|d| d.get("lost")) != Some(&Value::Bool(true)) {
                return Ok(nothing("The dispute is not lost."));
            }
        } else if order_of(&ctx, &order_id).await?.as_ref().and_then(|o| o.get("status")).and_then(Value::as_str) != Some("refunded") {
            return Ok(nothing("The order is not refunded in full."));
        }
        found = entitlements_of(db, &place, &EntitlementFilter { source_ref: Some(format!("order:{order_id}")), unended_only: true, ..EntitlementFilter::default() }).await?;
        reason = "refunded";
    } else {
        found = entitlements_of(db, &place, &EntitlementFilter { subscription_id: Some(record_id.to_owned()), unended_only: true, ..EntitlementFilter::default() }).await?;
        reason = "cancelled";
    }
    let mut ended = 0;
    for e in found.iter().filter(|x| x.source == "purchase") {
        let Some(held) = entitlement_by_id(db, &place, &e.id, true).await? else { continue };
        if held.ended_at.is_some() {
            continue;
        }
        let after = end_entitlement(db, &place, &held.id, ctx.now(), reason).await?;
        log_entitlement(&ctx, Some(&held), &after);
        ended += 1;
    }
    if ended == 0 {
        return Ok(nothing("No open purchase is paid by it."));
    }
    Ok(json!({ "ended": ended, "skipped": null }))
}

pub fn tools() -> Vec<Tool> {
    let start_tool = record_tool(Tool {
        name: "memberships.checkout.start",
        title: "Start an Offer's checkout",
        description: "Starts the checkout of a published paid Offer on one of its plans (the first on sale unless planId names another), with the buyer's details, their billing address and a coupon code: Payments' hosted checkout on the Offer's Payment account (else the Sub-account's default), whose tax (worked out from the billing address) and total show before the buyer pays with payments.checkouts.complete (the card only in the provider's hosted fields). Nothing ships, so no shipping is asked. Once the payment succeeds the buyer becomes a Member holding the Offer, with the source 'purchase'; nothing is granted until then. When the Offer names an upsell on sale, the checkout offers it in one click once paid (payments.upsells.accept, with the same card), granted the same way.",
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
    let grant_tool = record_tool(Tool {
        name: "memberships.purchases.grant",
        title: "Grant what an order bought",
        description: "The platform's own job: once Payments places an order and it is paid (at once, or when a payment still processing is settled), each line that is an Offer's plan makes its buyer a Member (with their sign-in link) holding that Offer, with the source 'purchase', the order, its payments and its subscription; once however often the order is told. An unpaid order grants nothing.",
        input: event_job_input(),
        output: z::object([("orderId", ID.clone().nullable()), ("granted", z::number().int()), ("skipped", z::string().nullable())]),
        tables: vec!["membership_entitlements", "membership_members", "membership_links"],
        action_class: ActionClass::Reversible,
        principals: vec![PrincipalKind::System],
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::Edit },
        copy: member_data(),
        on_events: vec![ORDER_PLACED, ORDER_PAID],
        platform_calls: vec!["payments.orders.list"],
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": ORDER_PLACED, "recordKind": "order", "recordId": EXAMPLE_ID })],
        handler: handler(grant_paid),
        ..Tool::default()
    });
    let end_tool = record_tool(Tool {
        name: "memberships.purchases.end",
        title: "End what a refund or an ended subscription paid for",
        description: "The platform's own job: a full refund of a purchase's payment, a dispute of it lost, or the end of its subscription, ends the entitlement it paid for at once, on the web and in the member apps, as 'refunded' (the money went back) or 'cancelled'.",
        input: event_job_input(),
        output: z::object([("ended", z::number().int()), ("skipped", z::string().nullable())]),
        tables: vec!["membership_entitlements"],
        action_class: ActionClass::Reversible,
        principals: vec![PrincipalKind::System],
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::Edit },
        copy: member_data(),
        on_events: vec![REFUND_MADE, DISPUTE, SUBSCRIPTION_ENDED, SUBSCRIPTION_CANCELLED_UNPAID],
        platform_calls: vec!["payments.orders.list", "payments.payments.get"],
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": REFUND_MADE, "recordKind": "refund", "recordId": EXAMPLE_ID })],
        handler: handler(end_paid),
        ..Tool::default()
    });
    vec![start_tool, grant_tool, end_tool]
}
