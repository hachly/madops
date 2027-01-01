// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::LazyLock;

use madops_base::context::{Ctx, kept};
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::record::{EXAMPLE_ID, Place, db_of, forbidden, invalid, not_found, place_of, record_tool, rows, text};
use madops_base::shared::js;
use madops_base::shared::money::format;
use madops_base::tool::{ActionClass, Permission, RoleAction, TakesAway, Tool, UndoRule, handler};
use madops_base::z;
use madops_base::z::Schema;
use regex::Regex;
use serde_json::{Map, Value, json};

use super::checkout::{in_trial, plan_of_price};
use super::common::{ID, MEMBER, instant, money, recurring};
use super::entitlements::{PAYMENT_READ, amount_of};
use super::offers::plans_of;
use super::portal::{business_name, member_part};
use crate::access::member_here;
use crate::portal::Portal;
use crate::store::{Find, MEMBERSHIPS, find_object, member_data};
use crate::util::{iso, texts, unique};

const PAYABLE: [&str; 3] = ["sent", "partly-paid", "overdue"];
pub const RUNNING: [&str; 3] = ["active", "past-due", "paused"];
const CARD_LINK: &str = "payments.card-links.create";
const PREVIEW_CHANGE: &str = "payments.subscriptions.preview-change";
const PAGES: usize = 5;

static DAY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{4}-\d{2}-\d{2}$").expect("day pattern"));

pub async fn all_of(ctx: &Ctx, tool: &str, key: &str, contact_id: &str) -> Result<Vec<Value>, Error> {
    let mut out = Vec::new();
    let mut cursor: Option<Value> = None;
    for _ in 0..PAGES {
        let mut input = Map::new();
        input.insert("contactId".to_owned(), json!(contact_id));
        input.insert("limit".to_owned(), json!(200));
        if let Some(cursor) = &cursor {
            input.insert("cursor".to_owned(), cursor.clone());
        }
        let data = ctx.tools().call(tool, Value::Object(input)).await?.into_result()?;
        if let Some(items) = data.get(key).and_then(Value::as_array) {
            out.extend(items.iter().cloned());
        }
        match data.get("cursor") {
            Some(Value::Null) => break,
            next => cursor = next.cloned(),
        }
    }
    Ok(out)
}

fn decode_component(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = text.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn token_of(url: Option<&str>) -> Option<String> {
    let url = js::trim(url?);
    let colon = url.find(':')?;
    let scheme = &url[..colon];
    if !scheme.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) || !scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-')) {
        return None;
    }
    let mut rest = &url[colon + 1..];
    if let Some(after) = rest.strip_prefix("//") {
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        rest = &after[end..];
    }
    let path = &rest[..rest.find(['?', '#']).unwrap_or(rest.len())];
    let last = path.split('/').filter(|p| !p.is_empty()).last()?;
    decode_component(last)
}

async fn offer_names(db: &Db, place: &Place, price_ids: &[String]) -> Result<BTreeMap<String, String>, Error> {
    if price_ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let found = rows(
        db,
        "SELECT x.price_id, o.name AS offer, p.name AS plan FROM unnest($3::text[]) x(price_id)\n       JOIN membership_objects p ON p.data->>'priceId' = x.price_id OR p.data->'formerPriceIds' ? x.price_id\n       JOIN membership_objects o ON o.sub_account_id = p.sub_account_id AND o.account_id = p.account_id AND o.id = p.parent_id AND o.kind = 'offer'\n      WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.kind = 'plan' ORDER BY coalesce(p.data->>'priceId' = x.price_id, false)",
        &[text(&place.sub_account_id), text(&place.account_id), texts(&unique(price_ids))],
    )
    .await?;
    Ok(found
        .iter()
        .map(|r| {
            let offer = r.string("offer");
            let plan = r.string("plan");
            (r.string("price_id"), if plan.is_empty() || plan == offer { offer } else { format!("{offer}: {plan}") })
        })
        .collect())
}

fn portal_invoice() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("number", z::string()),
        ("status", z::string()),
        ("total", money()),
        ("amountDue", money()),
        ("dueAt", instant().nullable()),
        ("dueOn", z::string()),
        ("issuedOn", z::string()),
        ("payUrl", z::string().nullable()),
    ])
}

fn portal_estimate() -> Schema {
    z::object([("id", ID.clone()), ("number", z::string()), ("version", z::number().int()), ("status", z::string()), ("total", money()), ("startsFrom", money().nullable()), ("expiresOn", z::string()), ("url", z::string().nullable().describe("Its own page, where the Member reads it and accepts or declines."))])
}

fn portal_subscription() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("name", z::string()),
        ("status", z::string()),
        ("amount", money().nullable()),
        ("quantity", z::number().int().describe("How many of the plan they pay for: amount covers them all, a plan's own price is for one.")),
        ("nextQuantity", z::number().int().describe("How many the next renewal is for, also after a switch.")),
        ("recurring", recurring().nullable()),
        ("paymentsMade", z::number().int().nullable().describe("How many of a payment plan's payments are taken; null for a subscription with no end.")),
        ("nextPayment", portal_charge().nullable()),
        ("currentPeriodEnd", instant().nullable()),
        ("cancelAtPeriodEnd", z::boolean()),
        ("resumesOn", z::string().nullable().describe("While paused, the day it starts again by itself.")),
        ("card", z::object([("brand", z::string()), ("last4", z::string())]).nullable()),
        ("mayChangeCard", z::boolean()),
        ("mayCancel", z::boolean()),
        ("resumesOn", z::string().nullable().describe("While paused: the day it goes on by itself, if one is planned.")),
        ("paidDaysLeft", z::number().int().nullable().describe("While paused: the days already paid for that wait for when it resumes; with 0, resuming starts a new period and charges it.")),
        ("resumeCharge", portal_charge().nullable().describe("While paused: the first charge if it resumes now.")),
        ("mayResume", z::boolean()),
        ("offerId", ID.clone().nullable()),
        ("planId", ID.clone().nullable()),
        ("switching", z::object([("planId", ID.clone().nullable()), ("name", z::string()), ("at", instant().nullable().describe("When it changes; null while paused with no day to resume planned: at its next renewal.")), ("mayKeep", z::boolean().describe("Whether the Member may call it off and keep the plan they have."))]).nullable()),
        ("plans", z::array(z::object([("planId", ID.clone()), ("at", instant()), ("total", money()), ("tax", money().nullable().describe("Added on top; null where nothing is.")), ("coupon", z::boolean())])).describe("The first whole charge on each plan they may switch to or keep; a plan whose tax is not known is left out.")),
        ("taxMayBeAdded", z::array(ID.clone()).optional().describe("The plans they may switch to or keep whose tax the payment provider did not say: tax may come on top.")),
    ])
}

fn portal_charge() -> Schema {
    z::object([("at", instant()), ("total", money()), ("taxMayBeAdded", z::boolean().optional().describe("The payment provider did not say the tax, so the total holds none and tax may come on top."))])
}

fn portal_purchase() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("number", z::string()),
        ("items", z::array(z::string())),
        ("total", money()),
        ("status", z::enumeration(&["paid", "partly-refunded", "refunded"])),
        ("boughtAt", instant()),
    ])
}

fn portal_payment() -> Schema {
    z::object([
        ("id", ID.clone().describe("payments.receipts.get answers its receipt.")),
        ("orderId", ID.clone().nullable()),
        ("items", z::array(z::string()).describe("What it paid for.")),
        ("amount", money()),
        ("refunded", money().nullable()),
        ("paidAt", instant()),
    ])
}

fn scheduled(s: &Value) -> Option<&Value> {
    s.get("scheduledChange").filter(|c| madops_base::js::truthy(c))
}

fn may_keep(s: &Value, own_status: &str) -> bool {
    match scheduled(s).and_then(|change| change["plannedBy"].as_str()) {
        Some(by) => by == "member",
        None => own_status != "withdrawn",
    }
}

fn next_quantity(s: &Value) -> &Value {
    scheduled(s).map_or(&s["quantity"], |change| &change["quantity"])
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = member_here(&ctx, db, &place).await?;
    let portal = member_part(db, &place, "invoices").await?;
    let asked = input.get("invoiceId").and_then(Value::as_str);
    let invoices: Vec<Value> = all_of(&ctx, "payments.invoices.list", "invoices", &contact_id)
        .await?
        .into_iter()
        .filter(|i| i["status"] != "draft")
        .filter(|i| asked.is_none_or(|id| i["id"].as_str() == Some(id)))
        .map(|i| {
            let due_on = i["dueOn"].as_str().unwrap_or("");
            let payable = i["status"].as_str().is_some_and(|s| PAYABLE.contains(&s)) && i["amountDue"]["amountMicros"].as_f64().is_some_and(|n| n > 0.0);
            json!({
                "id": i["id"],
                "number": i["number"],
                "status": i["status"],
                "total": i["total"],
                "amountDue": i["amountDue"],
                "dueAt": if DAY.is_match(due_on) { json!(format!("{due_on}T00:00:00.000Z")) } else { Value::Null },
                "dueOn": i["dueOn"],
                "issuedOn": i["issuedOn"],
                "payUrl": if payable { i["payUrl"].clone() } else { Value::Null },
            })
        })
        .collect();
    if asked.is_some() {
        if invoices.is_empty() {
            return Err(not_found().into());
        }
        return Ok(json!({ "invoices": invoices, "estimates": [], "subscriptions": [], "purchases": [], "payments": [] }));
    }
    let estimates: Vec<Value> = all_of(&ctx, "payments.estimates.list", "estimates", &contact_id)
        .await?
        .into_iter()
        .filter(open_to_member)
        .filter_map(|e| {
            let own = e["recipients"].as_array()?.iter().find(|r| r["contactId"].as_str() == Some(contact_id.as_str()))?;
            Some(json!({ "id": e["id"], "number": e["number"], "version": e["version"], "status": e["status"], "total": e["total"], "startsFrom": e["startsFrom"], "expiresOn": e["expiresOn"], "url": own["url"] }))
        })
        .collect();
    let subscriptions: Vec<Value> = all_of(&ctx, "payments.subscriptions.list", "subscriptions", &contact_id).await?.into_iter().filter(|s| s["contactId"].as_str() == Some(contact_id.as_str())).collect();
    let mut prices = Vec::new();
    for s in &subscriptions {
        prices.push(s["priceId"].as_str().unwrap_or("").to_owned());
        if let Some(change) = scheduled(s) {
            prices.push(change["priceId"].as_str().unwrap_or("").to_owned());
        }
    }
    let names = offer_names(db, &place, &prices).await?;
    let mut out = Vec::new();
    for s in &subscriptions {
        let price = s["priceId"].as_str().unwrap_or("");
        let sells = plan_of_price(db, &place, price).await?;
        let mut switching = match scheduled(s).filter(|change| change["priceId"] != s["priceId"]) {
            Some(change) => {
                let next_price = change["priceId"].as_str().unwrap_or("");
                let next = plan_of_price(db, &place, next_price).await?;
                json!({ "planId": next.map(|n| n.plan.id), "name": names.get(next_price).cloned().unwrap_or_else(|| "Subscription".to_owned()), "at": change["at"], "mayKeep": sells.as_ref().is_some_and(|f| may_keep(s, &f.plan.status)) })
            }
            None => Value::Null,
        };
        let status = s["status"].as_str().unwrap_or("");
        let set_to_end = s["cancelAtPeriodEnd"] == Value::Bool(true);
        let read = if RUNNING.contains(&status) && !set_to_end { ctx.tools().call(PAYMENT_READ, json!({ "id": s["id"] })).await?.into_result()? } else { Value::Null };
        if switching.is_object() && read["scheduledChange"].is_object() {
            switching["at"] = read["scheduledChange"]["at"].clone();
        }
        let charge = |c: &Value| if c.is_null() { Value::Null } else { json!({ "at": c["at"], "total": c["total"], "taxMayBeAdded": c["taxMissing"] == "on-top" && c["tax"]["amountMicros"] == 0 && c["total"]["amountMicros"] != 0 }) };
        let ending = set_to_end || read["accessOver"] == true;
        let runs_on = RUNNING.contains(&status) && !ending;
        let coming = if read["nextCharge"].is_null() { &read["resumeCharge"] } else { &read["nextCharge"] };
        let mut tax_missing = coming["taxMissing"].clone();
        let (mut plans, mut tax_may_be_added) = (Vec::new(), Vec::new());
        for plan in plans_of(db, &place, &sells.iter().filter(|_| runs_on && coming.is_object()).map(|f| f.offer.id.clone()).collect::<Vec<_>>()).await? {
            let own = sells.as_ref().is_some_and(|f| f.plan.id == plan.id);
            if payment_plan(&plan.data) || if own { switching["mayKeep"] != true } else { plan.status == "withdrawn" } {
                continue;
            }
            let mut asked = json!({ "id": s["id"], "quantity": next_quantity(s) });
            if !own {
                asked["priceId"] = plan.data["priceId"].clone();
            } else if s["status"] != "past-due" {
                asked["at"] = json!("period-end");
            }
            let next = if tax_missing.is_null() { ctx.tools().call(PREVIEW_CHANGE, asked).await?.into_result().map_or(Value::Null, |seen| seen["next"].clone()) } else { Value::Null };
            if tax_missing.is_null() {
                tax_missing = next["taxMissing"].clone();
            }
            if !tax_missing.is_null() {
                if tax_missing == "on-top" {
                    tax_may_be_added.push(plan.id);
                }
                continue;
            }
            if next.is_object() && (next["couponCode"].is_null() || (status != "past-due" && next["at"].as_str() > Some(iso(ctx.now()).as_str()))) {
                plans.push(json!({ "planId": plan.id, "at": next["at"], "total": next["total"], "tax": if next["total"] == next["listed"] { Value::Null } else { next["tax"].clone() }, "coupon": !next["couponCode"].is_null() }));
            }
        }
        out.push(json!({
            "id": s["id"],
            "name": names.get(price).cloned().unwrap_or_else(|| "Subscription".to_owned()),
            "status": s["status"],
            "amount": amount_of(s),
            "quantity": s["quantity"],
            "nextQuantity": next_quantity(s),
            "recurring": s["recurring"],
            "paymentsMade": s["paymentsMade"],
            "nextPayment": charge(&read["nextCharge"]),
            "currentPeriodEnd": s["currentPeriodEnd"],
            "cancelAtPeriodEnd": ending,
            "resumesOn": s["resumesOn"],
            "paidDaysLeft": s["paidDaysLeft"],
            "resumeCharge": charge(&read["resumeCharge"]),
            "card": if read["card"].is_null() { Value::Null } else { json!({ "brand": read["card"]["brand"], "last4": read["card"]["last4"] }) },
            "mayChangeCard": runs_on,
            "mayCancel": may_cancel(&portal, &read, ctx.now()) && runs_on,
            "mayResume": portal.setting("membersMayCancel").as_bool() == Some(true) && status == "paused" && !ending,
            "offerId": sells.as_ref().map(|f| f.offer.id.clone()),
            "planId": sells.as_ref().map(|f| f.plan.id.clone()),
            "switching": switching,
            "plans": plans,
            "taxMayBeAdded": tax_may_be_added,
        }));
    }
    let orders: Vec<Value> = all_of(&ctx, "payments.orders.list", "orders", &contact_id).await?.into_iter().filter(|o| o["contactId"].as_str() == Some(contact_id.as_str()) && o["status"] != "unpaid").collect();
    let items_of = |o: &Value| o["lines"].as_array().map(|lines| lines.iter().map(|l| l["description"].clone()).collect::<Vec<Value>>()).unwrap_or_default();
    let purchases: Vec<Value> = orders
        .iter()
        .filter(|o| o["subscriptionId"].is_null() || o["lines"].as_array().is_some_and(|lines| lines.len() > 1))
        .map(|o| json!({ "id": o["id"], "number": o["number"], "items": items_of(o), "total": o["total"], "status": o["status"], "boughtAt": o["createdAt"] }))
        .collect();
    let payments: Vec<Value> = all_of(&ctx, "payments.transactions.list", "transactions", &contact_id)
        .await?
        .into_iter()
        .filter(|p| p["kind"] == "payment" && p["status"] == "succeeded" && p["contactId"].as_str() == Some(contact_id.as_str()))
        .map(|p| {
            let named = |list: &[Value], key: &str, name: &str| list.iter().find(|x| !p[key].is_null() && x["id"] == p[key]).map(|x| vec![x[name].clone()]);
            let items = named(&out, "subscriptionId", "name").or_else(|| named(&invoices, "invoiceId", "number")).or_else(|| orders.iter().find(|o| o["id"] == p["orderId"]).map(items_of));
            json!({ "id": p["id"], "orderId": p["orderId"], "items": items.unwrap_or_default(), "amount": p["amount"], "refunded": p["refunded"], "paidAt": p["at"] })
        })
        .collect();
    Ok(json!({ "invoices": invoices, "estimates": estimates, "subscriptions": out, "purchases": purchases, "payments": payments }))
}

fn open_to_member(estimate: &Value) -> bool {
    estimate["status"] != "draft" && estimate["status"] != "withdrawn"
}

async fn decide(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = member_here(&ctx, db, &place).await?;
    member_part(db, &place, "invoices").await?;
    let id = input["id"].as_str().unwrap_or("");
    let estimate = all_of(&ctx, "payments.estimates.list", "estimates", &contact_id).await?.into_iter().find(|e| e["id"].as_str() == Some(id) && open_to_member(e));
    let url = estimate
        .as_ref()
        .and_then(|e| e["recipients"].as_array().and_then(|r| r.iter().find(|r| r["contactId"].as_str() == Some(contact_id.as_str()))))
        .and_then(|r| r["url"].as_str());
    let token = token_of(url);
    let (Some(estimate), Some(token)) = (estimate, token) else { return Err(not_found().into()) };
    let decision = input["decision"].as_str().unwrap_or("");
    let mut call = Map::new();
    call.insert("token".to_owned(), json!(token));
    call.insert("decision".to_owned(), json!(decision));
    if let Some(version) = input.get("version") {
        call.insert("version".to_owned(), version.clone());
    }
    if decision == "decline" {
        if let Some(note) = input.get("note").and_then(Value::as_str).filter(|n| !js::trim(n).is_empty()) {
            call.insert("reason".to_owned(), json!(js::trim(note)));
        }
    }
    let after = match ctx.tools().call("payments.estimates.respond", Value::Object(call)).await?.into_result() {
        Ok(data) => data,
        Err(mut error) => {
            if let Some(fields) = error.fields.as_mut() {
                for f in fields.iter_mut() {
                    f.path = match f.path.as_str() {
                        "token" => "id".to_owned(),
                        "reason" => "note".to_owned(),
                        "optionalLineIds" => "decision".to_owned(),
                        other => other.to_owned(),
                    };
                }
            }
            return Err(error.into());
        }
    };
    Ok(json!({
        "id": estimate["id"],
        "status": if after["status"] == "declined" { "declined" } else { "accepted" },
        "decidedAt": iso(ctx.now()),
        "invoiceId": after.get("invoiceId").cloned().unwrap_or(Value::Null),
    }))
}

fn payment_plan(s: &Value) -> bool {
    !s["recurring"]["payments"].is_null()
}

fn may_cancel(portal: &Portal, subscription: &Value, now: i64) -> bool {
    in_trial(subscription, now) || (portal.setting("membersMayCancel").as_bool() == Some(true) && !payment_plan(subscription))
}

async fn own_subscription(ctx: &Ctx, contact_id: &str, id: &str) -> Result<Value, Error> {
    all_of(ctx, "payments.subscriptions.list", "subscriptions", contact_id)
        .await?
        .into_iter()
        .find(|s| s["id"].as_str() == Some(id) && s["contactId"].as_str() == Some(contact_id))
        .ok_or_else(|| not_found().into())
}

async fn cancel(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = member_here(&ctx, db, &place).await?;
    let portal = member_part(db, &place, "invoices").await?;
    let subscription = own_subscription(&ctx, &contact_id, input["id"].as_str().unwrap_or("")).await?;
    let read = ctx.tools().call(PAYMENT_READ, json!({ "id": subscription["id"] })).await?.into_result()?;
    if !may_cancel(&portal, &read, ctx.now()) {
        let business = business_name(&ctx, &portal).await?;
        return Err(forbidden(
            format!("Ask {business} to cancel this subscription for you. Nothing was changed."),
            None,
        )
        .into());
    }
    let after = ctx.tools().call("payments.subscriptions.cancel", json!({ "id": subscription["id"], "at": "period-end" })).await?.into_result()?;
    Ok(json!({ "id": after["id"], "status": after["status"], "endsAt": after["currentPeriodEnd"], "cancelAtPeriodEnd": after["cancelAtPeriodEnd"] }))
}

async fn change_card(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = member_here(&ctx, db, &place).await?;
    member_part(db, &place, "invoices").await?;
    let subscription = own_subscription(&ctx, &contact_id, input["id"].as_str().unwrap_or("")).await?;
    let link = ctx.tools().call(CARD_LINK, json!({ "contactId": contact_id, "subscriptionId": subscription["id"], "channels": [] })).await?.into_result()?;
    Ok(json!({ "url": link["url"] }))
}

fn confirmed(input: &Value, now: &Value) -> Result<(), Error> {
    let shown = &input["confirmTotal"];
    if shown.is_null() || now.is_null() || (shown["amountMicros"].as_f64() == now["amountMicros"].as_f64() && shown["currency"] == now["currency"]) {
        return Ok(());
    }
    let total = format(now["amountMicros"].as_i64().unwrap_or(0), now["currency"].as_str().unwrap_or(""));
    Err(invalid("confirmTotal", format!("The total changed: it is now {total}. Confirm the new total to pay.")).into())
}

async fn resume(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = member_here(&ctx, db, &place).await?;
    let portal = member_part(db, &place, "invoices").await?;
    let subscription = own_subscription(&ctx, &contact_id, input["id"].as_str().unwrap_or("")).await?;
    if portal.setting("membersMayCancel").as_bool() != Some(true) {
        let business = business_name(&ctx, &portal).await?;
        return Err(forbidden(format!("Ask {business} to resume this subscription for you. Nothing was changed."), None).into());
    }
    let out = |s: &Value| json!({ "id": s["id"], "status": s["status"], "currentPeriodEnd": s["currentPeriodEnd"] });
    if subscription["status"] != "paused" {
        return Ok(kept(&ctx, out(&subscription)));
    }
    if !input["confirmTotal"].is_null() {
        let read = ctx.tools().call(PAYMENT_READ, json!({ "id": subscription["id"] })).await?.into_result()?;
        confirmed(&input, &read["resumeCharge"]["total"])?;
    }
    let after = ctx.tools().call("payments.subscriptions.pause", json!({ "id": subscription["id"], "action": "resume" })).await?.into_result()?;
    Ok(out(&after))
}

async fn switch_plan(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = member_here(&ctx, db, &place).await?;
    member_part(db, &place, "invoices").await?;
    let subscription = own_subscription(&ctx, &contact_id, input["id"].as_str().unwrap_or("")).await?;
    let sells = plan_of_price(db, &place, subscription["priceId"].as_str().unwrap_or("")).await?;
    let plan = find_object(db, &place, "plan", input["planId"].as_str().unwrap_or(""), Find::default()).await?;
    let (Some(sells), Some(plan)) = (sells, plan) else { return Err(not_found().into()) };
    let Some(price) = plan.data.get("priceId").and_then(Value::as_str).map(str::to_owned) else { return Err(not_found().into()) };
    if plan.parent_id.as_deref() != Some(sells.offer.id.as_str()) || (plan.status == "withdrawn" && plan.id != sells.plan.id) {
        return Err(not_found().into());
    }
    let status = subscription["status"].as_str().unwrap_or("");
    if !RUNNING.contains(&status) || subscription["cancelAtPeriodEnd"] == Value::Bool(true) {
        return Err(invalid("id", "This subscription is ending or has ended, so its plan cannot change; buy the plan you want instead.").into());
    }
    if payment_plan(&subscription) || payment_plan(&plan.data) {
        return Err(invalid("planId", "A payment plan is paid to its last payment, so it cannot be switched.").into());
    }
    let out = |s: &Value| {
        json!({
            "id": s["id"],
            "status": s["status"],
            "currentPeriodEnd": s["currentPeriodEnd"],
            "switching": match scheduled(s) { Some(change) => json!({ "planId": plan.id, "at": change["at"] }), None => Value::Null },
        })
    };
    let wanted = if plan.id == sells.plan.id { Value::Null } else { json!(price) };
    let pending = scheduled(&subscription).and_then(|c| c.get("priceId")).filter(|id| **id != subscription["priceId"]).cloned().unwrap_or(Value::Null);
    let quantity = next_quantity(&subscription);
    let each = if wanted.is_null() { &subscription["unitAmount"] } else { &plan.data["amount"] };
    confirmed(&input, &amount_of(&json!({ "unitAmount": each, "quantity": quantity })))?;
    if pending == wanted {
        return Ok(kept(&ctx, out(&subscription)));
    }
    if wanted.is_null() && !may_keep(&subscription, &sells.plan.status) {
        return Err(invalid("planId", "Only the business can call this change off, so ask them if you want to keep your plan.").into());
    }
    let mut change = json!({ "id": subscription["id"], "at": "period-end", "quantity": quantity });
    if !wanted.is_null() {
        change["priceId"] = wanted;
    }
    let changed = ctx.tools().call("payments.subscriptions.update", change).await?.into_result()?;
    Ok(out(&changed["subscription"]))
}

fn edit() -> Permission {
    Permission { module: MEMBERSHIPS, action: RoleAction::Edit }
}

pub fn tools() -> Vec<Tool> {
    let list_tool = record_tool(Tool {
        name: "memberships.portal.invoices.list",
        title: "List my invoices, estimates, subscriptions and purchases",
        description: "A signed-in Member's own invoices (sent ones, with Payments' page to pay each while something is due), estimates (each with its own page to read and answer it), subscriptions (with their price, how often it is charged, when the next payment is and what it comes to with tax, whether they may cancel each, and while one is paused the paid days it keeps, when its next charge is if it goes on by itself on a planned day, what resuming now charges and whether they may resume it; a payment plan says how many of its payments are taken, and only the business ends one early, except during its free trial) one-time purchases (paid orders, with what was refunded) and payments received from them (each with its receipt, by payments.receipts.get), newest first. A subscription also says the card it is paid with and, while paused, the day it starts again. With invoiceId, just that invoice, which is not found unless it is the Member's own. Not found while the portal's invoices part is off.",
        input: z::object([("invoiceId", ID.clone().optional())]),
        output: z::object([("invoices", z::array(portal_invoice())), ("estimates", z::array(portal_estimate())), ("subscriptions", z::array(portal_subscription())), ("purchases", z::array(portal_purchase())), ("payments", z::array(portal_payment()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::View },
        principals: MEMBER.to_vec(),
        copy: member_data(),
        includes: vec!["payments.invoices.list", "payments.estimates.list", "payments.subscriptions.list", "payments.subscriptions.get", PREVIEW_CHANGE, "payments.orders.list", "payments.transactions.list"],
        examples: vec![json!({}), json!({ "invoiceId": EXAMPLE_ID })],
        handler: handler(list),
        ..Tool::default()
    });
    let decide_tool = record_tool(Tool {
        name: "memberships.portal.estimates.decide",
        title: "Accept or decline my estimate",
        description: "A signed-in Member accepts or declines an estimate the business sent them, as they would on its own page: the first answer wins, the business sees who answered and when, and accepting may make the invoice it promised. One whose total depends on what they choose (startsFrom) is accepted on its own page only. A note goes with a decline as its reason. Not found unless it is the Member's own.",
        input: z::object([("id", ID.clone()), ("decision", z::enumeration(&["accept", "decline"])), ("version", z::number().int().optional().describe("To accept: the estimate's version the Member was shown. Refused when it changed since, or when it is left out.")), ("note", z::string().max(2000).optional())]),
        output: z::object([("id", ID.clone()), ("status", z::enumeration(&["accepted", "declined"])), ("decidedAt", instant()), ("invoiceId", ID.clone().nullable())]),
        tables: vec!["payments.estimates", "payments.invoices", "payments.sequences"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("An estimate's answer is the customer's; the business makes a new estimate instead."),
        permission: edit(),
        principals: MEMBER.to_vec(),
        copy: member_data(),
        includes: vec!["payments.estimates.list", "payments.estimates.respond"],
        examples: vec![json!({ "id": EXAMPLE_ID, "decision": "accept", "version": 2 })],
        handler: handler(decide),
        ..Tool::default()
    });
    let cancel_tool = record_tool(Tool {
        name: "memberships.portal.subscriptions.cancel",
        title: "Cancel my subscription",
        description: "A signed-in Member cancels one of their own subscriptions where the business lets Members cancel, or whose free trial still runs: it ends at the end of the period paid for, and what it opens stays open until then. Otherwise it is refused with how to ask the business instead, and nothing changes. Not found unless it is the Member's own.",
        input: z::object([("id", ID.clone())]),
        output: z::object([("id", ID.clone()), ("status", z::string()), ("endsAt", instant()), ("cancelAtPeriodEnd", z::boolean())]),
        tables: vec!["payments.subscriptions"],
        action_class: ActionClass::Compensatable,
        takes_away: TakesAway::Yes,
        undo: UndoRule::none("The business starts the subscription again for the Member, or the Member buys the Offer again."),
        permission: edit(),
        principals: MEMBER.to_vec(),
        copy: member_data(),
        includes: vec!["payments.subscriptions.list", PAYMENT_READ, "payments.subscriptions.cancel"],
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(cancel),
        ..Tool::default()
    });
    let switch_tool = record_tool(Tool {
        name: "memberships.portal.subscriptions.switch",
        title: "Switch my plan",
        description: "A signed-in Member moves one of their own subscriptions to another plan of the same Offer (monthly to yearly, say). Nothing is charged now and their access goes on without a gap: the new plan starts at their next renewal date, charged then at its price. Switching back to the current plan before then calls the switch off. Not found unless it is the Member's own and the plan is one on sale of the Offer it pays for, or the one they have. A change the business planned is not called off here.",
        input: z::object([("id", ID.clone()), ("planId", ID.clone()), ("confirmTotal", money().optional().describe("What the plan was shown to cost, for all of their quantity; refused when it changed since."))]),
        output: z::object([("id", ID.clone()), ("status", z::string()), ("currentPeriodEnd", instant()), ("switching", z::object([("planId", ID.clone()), ("at", instant().nullable())]).nullable())]),
        tables: vec!["payments.subscriptions"],
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("Switch back to the earlier plan before the renewal, which calls the switch off."),
        permission: edit(),
        principals: MEMBER.to_vec(),
        copy: member_data(),
        includes: vec!["payments.subscriptions.list", "payments.subscriptions.update"],
        examples: vec![json!({ "id": EXAMPLE_ID, "planId": EXAMPLE_ID })],
        handler: handler(switch_plan),
        ..Tool::default()
    });
    let card_tool = record_tool(Tool {
        name: "memberships.portal.subscriptions.change-card",
        title: "Change my card",
        description: "Answers a link where a signed-in Member saves another card for one of their own running subscriptions, in the provider's hosted fields; the card saved becomes the subscription's and pays it at once when it is past due. Nothing is sent. Not found unless it is the Member's own.",
        input: z::object([("id", ID.clone())]),
        output: z::object([("url", z::string())]),
        tables: vec!["payments.card_links"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A link made cannot be taken back; unused, it stops working by itself."),
        permission: edit(),
        principals: MEMBER.to_vec(),
        copy: member_data(),
        includes: vec!["payments.subscriptions.list", CARD_LINK],
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(change_card),
        ..Tool::default()
    });
    let resume_tool = record_tool(Tool {
        name: "memberships.portal.subscriptions.resume",
        title: "Resume my subscription",
        description: "A signed-in Member resumes one of their own paused subscriptions where the business lets Members cancel: what it pays for opens again, and the next charge comes after the paid days that were left. With none left a new period starts and their card is charged for it at once (resumeCharge says how much). Otherwise it is refused with how to ask the business instead, and nothing changes. Not found unless it is the Member's own.",
        input: z::object([("id", ID.clone()), ("confirmTotal", money().optional().describe("What resuming was shown to charge now (resumeCharge); refused when it changed since."))]),
        output: z::object([("id", ID.clone()), ("status", z::string()), ("currentPeriodEnd", instant())]),
        tables: vec!["payments.subscriptions"],
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("The business pauses it again for the Member."),
        permission: edit(),
        principals: MEMBER.to_vec(),
        copy: member_data(),
        includes: vec!["payments.subscriptions.list", PAYMENT_READ, "payments.subscriptions.pause", "brands.theme.get"],
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(resume),
        ..Tool::default()
    });
    vec![list_tool, decide_tool, cancel_tool, resume_tool, switch_tool, card_tool]
}
