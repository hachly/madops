// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;
use std::sync::Arc;

use madops_base::context::{Ctx, kept};
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::js::date_parse;
use madops_base::json::same_value;
use madops_base::record::{EXAMPLE_ID, Place, db_of, invalid, not_found, place_of, record_tool, rows, text};
use madops_base::shared::js;
use madops_base::tool::{ActionClass, RoleAction, SensitiveKind, Sensitivity, Tool, UndoRule, handler};
use madops_base::z;
use madops_base::z::Schema;
use serde_json::{Map, Value, json};

use super::billing::RUNNING;
use super::checkout::{sync_catalogue, withdraw_from_catalogue};
use super::common::{ID, instant, instant_of, money, name_of, recurring};
use super::entitlements::{PAYMENT_READ, subscription_now};
use super::visits::{PLAN_VISITS, check_plan_visits, check_visits_pay, plan_visits, with_visits};
use super::portal::open_to_sell;
use crate::access::{EntitlementFilter, entitlements_of, held_at, item, keep_paid_until, log_entitlement};
use crate::members::{is_member, member_row};
use crate::store::{Find, ListOptions, NewObject, ObjectPatch, ObjectRow, config_copy, find_object, get_object, insert_object, list_objects, log_object, patch_holds, update_object};
use crate::util::{iso, spread, texts, unique};
use crate::store::permission;
use crate::util::given_or as or_was_defined;
use crate::util::present_or as or_was;

pub const CATALOGUE_SYNC: [&str; 2] = ["payments.products.create", "payments.products.update"];
const RENEWALS_STOP: &str = "payments.subscriptions.cancel";
const OFFER_TRASH_CALLS: [&str; 3] = ["payments.products.delete", PAYMENT_READ, RENEWALS_STOP];

pub fn default_offer() -> Value {
    json!({
        "description": "",
        "items": [],
        "opensAt": null,
        "closesAt": null,
        "accessDays": null,
        "hidden": false,
        "oncePerPerson": false,
        "paymentAccountId": null,
        "upsellOfferId": null,
        "physical": false,
        "inAppProducts": { "ios": null, "android": null },
        "mature": false
    })
}

pub fn offer_data(row: &ObjectRow) -> Value {
    let mut out = spread(&default_offer(), &row.data);
    let products = spread(&json!({ "ios": null, "android": null }), row.data.get("inAppProducts").unwrap_or(&Value::Null));
    out["inAppProducts"] = products;
    out
}

pub fn plan_out_schema() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("offerId", ID.clone()),
        ("name", z::string()),
        ("amount", money()),
        ("recurring", recurring().nullable()),
        ("trialDays", z::number().int()),
        ("visits", plan_visits().nullable()),
        ("status", z::enumeration(&["on-sale", "withdrawn"])),
        ("priceId", ID.clone().nullable()),
    ])
}

pub fn offer_out_schema() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("name", z::string()),
        ("description", z::string()),
        ("status", z::enumeration(&["draft", "published"])),
        ("items", z::array(item())),
        ("paid", z::boolean()),
        ("plans", z::array(plan_out_schema())),
        ("opensAt", instant().nullable()),
        ("closesAt", instant().nullable()),
        ("accessDays", z::number().int().nullable()),
        ("hidden", z::boolean()),
        ("oncePerPerson", z::boolean()),
        ("paymentAccountId", ID.clone().nullable()),
        ("upsellOfferId", ID.clone().nullable()),
        ("physical", z::boolean()),
        ("mature", z::boolean()),
        ("inAppProducts", z::object([("ios", z::string().nullable()), ("android", z::string().nullable())])),
        ("productId", ID.clone().nullable()),
        ("version", z::number().int()),
    ])
}

pub fn trial_days(plan: &ObjectRow) -> i64 {
    plan.data.get("trialDays").and_then(Value::as_i64).filter(|_| plan.data.get("recurring").is_some_and(madops_base::js::truthy)).unwrap_or(0)
}

pub fn closes_at(offer: &ObjectRow) -> Option<i64> {
    offer_data(offer)["closesAt"].as_str().and_then(madops_base::js::date_parse)
}

pub fn opens_later(offer: &ObjectRow, now: i64) -> Option<i64> {
    offer_data(offer)["opensAt"].as_str().and_then(madops_base::js::date_parse).filter(|at| *at > now)
}

pub fn closed(offer: &ObjectRow, now: i64) -> bool {
    closes_at(offer).is_some_and(|at| at <= now)
}

pub fn plan_out(row: &ObjectRow) -> Value {
    json!({
        "id": row.id,
        "offerId": row.parent_id.clone().unwrap_or_default(),
        "name": row.name,
        "amount": match row.data.get("amount") { None | Some(Value::Null) => json!({ "amountMicros": 0, "currency": "USD" }), Some(a) => a.clone() },
        "recurring": match row.data.get("recurring") { None => Value::Null, Some(r) => r.clone() },
        "trialDays": trial_days(row),
        "visits": row.data.get("visits").cloned().unwrap_or(Value::Null),
        "status": if row.status == "withdrawn" { "withdrawn" } else { "on-sale" },
        "priceId": row.data.get("priceId").and_then(Value::as_str).filter(|id| !id.is_empty()),
    })
}

pub fn is_paid(plans: &[ObjectRow]) -> bool {
    plans.iter().any(|p| p.status != "withdrawn" && p.data.get("amount").and_then(|a| a.get("amountMicros")).and_then(Value::as_f64).unwrap_or(0.0) > 0.0)
}

pub async fn plans_of(db: &Db, place: &Place, offer_ids: &[String]) -> Result<Vec<ObjectRow>, Error> {
    if offer_ids.is_empty() {
        return Ok(Vec::new());
    }
    list_objects(db, place, "plan", ListOptions::parents(offer_ids.to_vec())).await
}

pub fn product_id(row: &ObjectRow) -> Option<String> {
    row.data.get("productId").and_then(Value::as_str).map(str::to_owned)
}

pub async fn offer_out(db: &Db, place: &Place, row: &ObjectRow, plans: Option<&[ObjectRow]>) -> Result<Value, Error> {
    let fetched;
    let own = match plans {
        Some(p) => p,
        None => {
            fetched = plans_of(db, place, std::slice::from_ref(&row.id)).await?;
            &fetched[..]
        }
    };
    let d = offer_data(row);
    Ok(json!({
        "id": row.id,
        "name": row.name,
        "description": d["description"],
        "status": if row.status == "published" { "published" } else { "draft" },
        "items": d["items"],
        "paid": is_paid(own),
        "plans": own.iter().filter(|p| p.parent_id.as_deref() == Some(row.id.as_str())).map(plan_out).collect::<Vec<_>>(),
        "opensAt": d["opensAt"],
        "closesAt": d["closesAt"],
        "accessDays": d["accessDays"],
        "hidden": d["hidden"],
        "oncePerPerson": d["oncePerPerson"],
        "paymentAccountId": d["paymentAccountId"],
        "upsellOfferId": d["upsellOfferId"],
        "physical": d["physical"],
        "mature": d["mature"],
        "inAppProducts": d["inAppProducts"],
        "productId": product_id(row),
        "version": row.version,
    }))
}

async fn offer_holders(db: &Db, place: &Place, offer_id: &str, at_ms: i64) -> Result<i64, Error> {
    let open: Vec<_> = entitlements_of(db, place, &EntitlementFilter { offer_id: Some(offer_id.to_owned()), unended_only: true, ..EntitlementFilter::default() })
        .await?
        .into_iter()
        .filter(|e| held_at(e, at_ms))
        .collect();
    let mut holders = 0;
    for contact_id in unique(&open.iter().map(|e| e.contact_id.clone()).collect::<Vec<_>>()) {
        if is_member(member_row(db, place, &contact_id, false).await?.as_ref()) {
            holders += 1;
        }
    }
    Ok(holders)
}

async fn end_paid_periods(ctx: &Ctx, db: &Db, place: &Place, offer_id: &str, at_ms: i64) -> Result<(BTreeSet<String>, i64), Error> {
    let mut kept_ids = BTreeSet::new();
    let mut cancelled = 0;
    let open: Vec<_> = entitlements_of(db, place, &EntitlementFilter { offer_id: Some(offer_id.to_owned()), unended_only: true, ..EntitlementFilter::default() })
        .await?
        .into_iter()
        .filter(|e| held_at(e, at_ms))
        .collect();
    for e in &open {
        let Some(id) = e.subscription_id() else { continue };
        let Some(subscription) = subscription_now(ctx, None, id).await?.filter(|s| s["status"].as_str().is_some_and(|status| RUNNING.contains(&status))) else { continue };
        let mut ending = subscription.clone();
        if subscription["cancelAtPeriodEnd"] != Value::Bool(true) {
            ending = ctx.tools().call(RENEWALS_STOP, json!({ "id": subscription["id"], "at": "period-end" })).await?.into_result()?;
            cancelled += 1;
        }
        let period_end = ending["currentPeriodEnd"].as_str().and_then(date_parse);
        if let Some(period_end) = period_end.filter(|end| subscription["status"] != "past-due" && *end > at_ms) {
            let after = keep_paid_until(db, place, &e.id, e.ends_at.map_or(period_end, |end| end.min(period_end))).await?;
            log_entitlement(ctx, Some(e), &after);
            kept_ids.insert(e.contact_id.clone());
        }
    }
    Ok((kept_ids, cancelled))
}

fn item_key(item: &Value) -> String {
    format!("{}:{}", item["kind"].as_str().unwrap_or(""), item["id"].as_str().unwrap_or(""))
}

pub async fn check_items(ctx: &Ctx, db: &Db, place: &Place, items: &[Value]) -> Result<Vec<Value>, Error> {
    let mut list: Vec<Value> = Vec::new();
    for item in items {
        match list.iter().position(|seen| item_key(seen) == item_key(item)) {
            Some(i) => list[i] = item.clone(),
            None => list.push(item.clone()),
        }
    }
    let own: Vec<&Value> = list.iter().filter(|i| i["kind"] != "file").collect();
    if !own.is_empty() {
        let ids: Vec<String> = own.iter().map(|i| i["id"].as_str().unwrap_or("").to_owned()).collect();
        let found = rows(
            db,
            "SELECT id, kind FROM membership_objects WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND id = ANY ($3::uuid[])",
            &[text(&place.sub_account_id), text(&place.account_id), texts(&ids)],
        )
        .await?;
        for item in &own {
            if !found.iter().any(|f| Some(f.string("id").as_str()) == item["id"].as_str() && Some(f.string("kind").as_str()) == item["kind"].as_str()) {
                return Err(not_found().into());
            }
        }
    }
    for item in list.iter().filter(|i| i["kind"] == "file") {
        let file = ctx.tools().call("media.files.get", json!({ "id": item["id"] })).await?;
        if !file.ok() {
            return Err(not_found().into());
        }
    }
    Ok(list)
}

pub fn check_dates(opens_at: Option<&str>, closes_at: Option<&str>) -> Result<(), Error> {
    let opens = instant_of(opens_at, "opensAt")?;
    let closes = instant_of(closes_at, "closesAt")?;
    if let (Some(opens), Some(closes)) = (opens, closes) {
        if closes <= opens {
            return Err(invalid("closesAt", format!("The Offer would close ({}) before it opens ({}); it must close after it opens.", iso(closes), iso(opens))).into());
        }
    }
    Ok(())
}

fn plan_input_schema() -> Schema {
    z::object([
        ("name", z::string().max(120).optional()),
        ("amount", money()),
        ("recurring", recurring().nullable().optional()),
        ("trialDays", z::number().int().min(0).max(365).optional()),
        ("visits", plan_visits().nullable().optional().describe(PLAN_VISITS)),
    ])
}

pub fn plan_name(input: &Value) -> String {
    if let Some(name) = input.get("name").and_then(Value::as_str) {
        if !js::trim(name).is_empty() {
            return js::trim(name).to_owned();
        }
    }
    let recurring = match input.get("recurring") {
        Some(r @ Value::Object(_)) => r,
        _ => {
            return match (input["visits"].is_object(), input["visits"]["count"].as_i64()) {
                (true, Some(1)) => "1 visit".to_owned(),
                (true, Some(count)) => format!("{count} visits"),
                (true, None) => "Unlimited".to_owned(),
                _ => "One payment".to_owned(),
            };
        }
    };
    if let Some(payments) = recurring["payments"].as_f64() {
        return format!("{} payments", madops_base::json::js_number(payments));
    }
    let interval = recurring["interval"].as_str().unwrap_or("");
    let every = recurring["every"].as_f64().unwrap_or(1.0);
    if every == 1.0 {
        return match interval {
            "day" => "Daily",
            "week" => "Weekly",
            "month" => "Monthly",
            _ => "Yearly",
        }
        .to_owned();
    }
    format!("Every {} {interval}s", madops_base::json::js_number(every))
}

fn trial_fits(recurring: Option<&Value>, trial_days: Option<&Value>) -> Result<(), Error> {
    if trial_days.and_then(Value::as_i64).unwrap_or(0) > 0 && !recurring.is_some_and(madops_base::js::truthy) {
        return Err(invalid("trialDays", "Only a plan that renews can start with a free trial.").into());
    }
    Ok(())
}

fn plan_data(input: &Value) -> Result<Value, Error> {
    trial_fits(input.get("recurring"), input.get("trialDays"))?;
    Ok(json!({
        "amount": input["amount"],
        "recurring": input.get("recurring").cloned().unwrap_or(Value::Null),
        "trialDays": input.get("trialDays").cloned().unwrap_or(json!(0)),
        "visits": input.get("visits").cloned().unwrap_or(Value::Null),
    }))
}

fn items_of(input: &Value, key: &str) -> Option<Vec<Value>> {
    input.get(key).and_then(Value::as_array).cloned()
}

fn delete_warning(name: &str, holders: i64, kept_until_paid: i64, cancelled: i64) -> Option<String> {
    if holders == 0 && cancelled == 0 {
        return None;
    }
    let members = |n: i64| format!("{n} {}", if n == 1 { "Member" } else { "Members" });
    let lost = holders - kept_until_paid;
    let mut parts = vec![format!("{} {} \"{name}\"", members(holders), if holders == 1 { "holds" } else { "hold" })];
    if lost > 0 {
        parts.push(format!("{} lost what it opens", members(lost)));
    }
    if kept_until_paid > 0 {
        parts.push(format!("{} keep{} it until the period their subscription paid ends", members(kept_until_paid), if kept_until_paid == 1 { "s" } else { "" }));
    }
    if cancelled > 0 {
        parts.push(format!(
            "{cancelled} {} cancelled at the end of {} period, so nothing renews",
            if cancelled == 1 { "subscription is" } else { "subscriptions are" },
            if cancelled == 1 { "its" } else { "their" }
        ));
    }
    Some(format!("{}.{}", parts.join("; "), if cancelled == 0 { " Undo gives it back." } else { "" }))
}

async fn may_withdraw(db: &Db, place: &Place, plan: &ObjectRow) -> Result<(), Error> {
    let Some(parent) = plan.parent_id.as_ref() else { return Ok(()) };
    if plan.status == "withdrawn" {
        return Ok(());
    }
    let offer = get_object(db, place, "offer", parent, Find::default()).await?;
    if offer.status != "published" {
        return Ok(());
    }
    let plans = plans_of(db, place, std::slice::from_ref(&offer.id)).await?;
    if !is_paid(&plans) {
        return Ok(());
    }
    if !plans.iter().any(|p| p.id != plan.id && p.status != "withdrawn") {
        return Err(invalid(
            "id",
            format!("\"{}\" is published and paid: a paid Offer needs at least one plan on sale. Add another plan first, or take the Offer back to draft.", offer.name),
        )
        .into());
    }
    Ok(())
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let at_ms = ctx.now();
    let name = name_of(input["name"].as_str().unwrap_or(""), "name")?;
    check_dates(input.get("opensAt").and_then(Value::as_str), input.get("closesAt").and_then(Value::as_str))?;
    let items = check_items(&ctx, db, &place, &items_of(&input, "items").unwrap_or_default()).await?;
    let mut data = default_offer();
    data["description"] = input.get("description").cloned().unwrap_or(json!(""));
    data["items"] = json!(items);
    data["opensAt"] = input.get("opensAt").cloned().unwrap_or(Value::Null);
    data["closesAt"] = input.get("closesAt").cloned().unwrap_or(Value::Null);
    data["accessDays"] = input.get("accessDays").cloned().unwrap_or(Value::Null);
    data["hidden"] = input.get("hidden").cloned().unwrap_or(json!(false));
    data["oncePerPerson"] = input.get("oncePerPerson").cloned().unwrap_or(json!(false));
    data["physical"] = input.get("physical").cloned().unwrap_or(json!(false));
    let offer = insert_object(db, &place, at_ms, NewObject { status: Some("draft".to_owned()), name: Some(name), ..NewObject::new("offer", data) }).await?;
    log_object(&ctx, None, &offer);
    let mut plans = Vec::new();
    for (i, p) in input.get("plans").and_then(Value::as_array).cloned().unwrap_or_default().iter().enumerate() {
        check_plan_visits(&ctx, &Value::Null, &plan_data(p)?).await?;
        check_visits_pay(&ctx, &p["visits"]).await?;
        let plan = insert_object(
            db,
            &place,
            at_ms,
            NewObject { parent_id: Some(offer.id.clone()), position: Some(i as i64), status: Some("on-sale".to_owned()), name: Some(plan_name(p)), ..NewObject::new("plan", plan_data(p)?) },
        )
        .await?;
        log_object(&ctx, None, &plan);
        plans.push(plan);
    }
    offer_out(db, &place, &offer, Some(&plans)).await
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = get_object(db, &place, "offer", input["id"].as_str().unwrap_or(""), Find { lock: true, trash: false }).await?;
    let was = offer_data(&before);
    let was_items: Vec<Value> = was["items"].as_array().cloned().unwrap_or_default();
    let mut items = items_of(&input, "items").unwrap_or_else(|| was_items.clone());
    if let Some(add) = items_of(&input, "addItems") {
        items.extend(add);
    }
    if let Some(remove) = items_of(&input, "removeItems") {
        items.retain(|i| !remove.iter().any(|r| r["kind"] == i["kind"] && r["id"] == i["id"]));
    }
    let changed_items = !same_value(&json!(items), &json!(was_items));
    let fresh: Vec<Value> = items.iter().filter(|i| !was_items.iter().any(|w| w["kind"] == i["kind"] && w["id"] == i["id"])).cloned().collect();
    if !fresh.is_empty() {
        check_items(&ctx, db, &place, &fresh).await?;
    }
    if changed_items {
        let keys = unique(&items.iter().map(item_key).collect::<Vec<_>>());
        items = keys.iter().filter_map(|key| items.iter().find(|i| item_key(i) == *key).cloned()).collect();
    }
    let mut next = was.clone();
    next["description"] = or_was(&input, "description", &was);
    next["items"] = json!(items);
    next["opensAt"] = or_was(&input, "opensAt", &was);
    next["closesAt"] = or_was(&input, "closesAt", &was);
    next["accessDays"] = or_was(&input, "accessDays", &was);
    next["hidden"] = or_was_defined(&input, "hidden", &was);
    next["oncePerPerson"] = or_was_defined(&input, "oncePerPerson", &was);
    next["physical"] = or_was_defined(&input, "physical", &was);
    next["mature"] = or_was_defined(&input, "mature", &was);
    next["paymentAccountId"] = or_was(&input, "paymentAccountId", &was);
    next["upsellOfferId"] = or_was(&input, "upsellOfferId", &was);
    let asked_products = input.get("inAppProducts").cloned().unwrap_or(Value::Null);
    next["inAppProducts"] = json!({
        "ios": or_was(&asked_products, "ios", &was["inAppProducts"]),
        "android": or_was(&asked_products, "android", &was["inAppProducts"]),
    });
    check_dates(next["opensAt"].as_str(), next["closesAt"].as_str())?;
    if let Some(upsell) = next["upsellOfferId"].as_str() {
        if next["upsellOfferId"] != was["upsellOfferId"] {
            if upsell == before.id {
                return Err(invalid("upsellOfferId", "An Offer cannot be its own upsell.").into());
            }
            get_object(db, &place, "offer", upsell, Find::default()).await?;
        }
    }
    if !next["paymentAccountId"].is_null() && next["paymentAccountId"] != was["paymentAccountId"] {
        let accounts = ctx.tools().call("payments.accounts.list", json!({})).await?;
        let listed: Vec<Value> = accounts.data().and_then(|d| d.get("accounts")).and_then(Value::as_array).cloned().unwrap_or_default();
        if !listed.iter().any(|a| a["id"] == next["paymentAccountId"]) {
            return Err(not_found().into());
        }
    }
    let mut patch = ObjectPatch { data: Some(next), ..ObjectPatch::default() };
    if let Some(name) = input.get("name").and_then(Value::as_str) {
        patch.name = Some(name_of(name, "name")?);
    }
    if patch_holds(&before, &patch) {
        return Ok(kept(&ctx, offer_out(db, &place, &before, None).await?));
    }
    let after = update_object(db, &place, &before, ctx.now(), patch).await?;
    log_object(&ctx, Some(&before), &after);
    let mut out = offer_out(db, &place, &after, None).await?;
    if closes_at(&after).is_some() && closes_at(&after) != closes_at(&before) {
        let held = entitlements_of(db, &place, &EntitlementFilter { offer_id: Some(after.id.clone()), unended_only: true, ..EntitlementFilter::default() }).await?;
        let paying = held.iter().filter(|e| held_at(e, ctx.now())).filter_map(|e| e.subscription_id()).collect::<BTreeSet<_>>().len();
        if paying > 0 {
            let who = if paying == 1 { "1 Member pays".to_owned() } else { format!("{paying} Members pay") };
            out["warning"] = json!(format!("{who} for \"{}\" by subscription. They keep what they have paid for; once it closes, their next payment is not taken and the subscription ends.", after.name));
        }
    }
    Ok(out)
}

async fn publish(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = get_object(db, &place, "offer", input["id"].as_str().unwrap_or(""), Find { lock: true, trash: false }).await?;
    let status = if input.get("published") == Some(&Value::Bool(false)) { "draft" } else { "published" };
    if before.status == status {
        return Ok(kept(&ctx, offer_out(db, &place, &before, None).await?));
    }
    if status == "published" && offer_data(&before)["items"].as_array().is_none_or(Vec::is_empty) {
        let plans = plans_of(db, &place, std::slice::from_ref(&before.id)).await?;
        if !is_paid(&plans) && !plans.iter().any(|p| p.status != "withdrawn" && p.data["visits"].is_object()) {
            return Err(invalid(
                "id",
                format!("\"{}\" opens nothing and sells nothing yet: an Offer needs at least one item (a course, community, channel, member page, event or file), a paid plan or visits before it is published.", before.name),
            )
            .into());
        }
    }
    let after = update_object(db, &place, &before, ctx.now(), ObjectPatch { status: Some(status.to_owned()), ..ObjectPatch::default() }).await?;
    log_object(&ctx, Some(&before), &after);
    if status == "published" {
        if is_paid(&plans_of(db, &place, std::slice::from_ref(&after.id)).await?) {
            open_to_sell(&ctx, db, &place).await?;
        }
        sync_catalogue(&ctx, db, &place, &after.id).await?;
    } else {
        withdraw_from_catalogue(&ctx, &after, "draft").await?;
    }
    let now = find_object(db, &place, "offer", &after.id, Find::default()).await?.unwrap_or(after);
    offer_out(db, &place, &now, None).await
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let at_ms = ctx.now();
    let before = get_object(db, &place, "offer", input["id"].as_str().unwrap_or(""), Find { lock: true, trash: false }).await?;
    let holders = offer_holders(db, &place, &before.id, at_ms).await?;
    let (kept_ids, cancelled) = end_paid_periods(&ctx, db, &place, &before.id, at_ms).await?;
    let after = update_object(db, &place, &before, at_ms, ObjectPatch { deleted_at: Some(Some(at_ms)), ..ObjectPatch::default() }).await?;
    log_object(&ctx, Some(&before), &after);
    withdraw_from_catalogue(&ctx, &after, "trash").await?;
    let kept_until_paid = kept_ids.len() as i64;
    Ok(json!({
        "id": after.id,
        "deletedAt": iso(at_ms),
        "holders": holders,
        "keptUntilPaid": kept_until_paid,
        "subscriptionsCancelled": cancelled,
        "warning": delete_warning(&before.name, holders, kept_until_paid, cancelled),
    }))
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let offer = get_object(db, &place, "offer", input["id"].as_str().unwrap_or(""), Find::default()).await?;
    offer_out(db, &place, &offer, None).await
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let options = match input.get("status").and_then(Value::as_str) {
        Some(status) => ListOptions::status(status),
        None => ListOptions::default(),
    };
    let offers = list_objects(db, &place, "offer", options).await?;
    let plans = plans_of(db, &place, &offers.iter().map(|o| o.id.clone()).collect::<Vec<_>>()).await?;
    let mut out = Vec::new();
    for offer in &offers {
        out.push(offer_out(db, &place, offer, Some(&plans)).await?);
    }
    Ok(json!({ "offers": out }))
}

async fn plan_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let offer = get_object(db, &place, "offer", input["offerId"].as_str().unwrap_or(""), Find { lock: true, trash: false }).await?;
    let siblings = plans_of(db, &place, std::slice::from_ref(&offer.id)).await?;
    check_plan_visits(&ctx, &Value::Null, &plan_data(&input)?).await?;
    check_visits_pay(&ctx, &input["visits"]).await?;
    let plan = insert_object(
        db,
        &place,
        ctx.now(),
        NewObject { parent_id: Some(offer.id.clone()), position: Some(siblings.len() as i64), status: Some("on-sale".to_owned()), name: Some(plan_name(&input)), ..NewObject::new("plan", plan_data(&input)?) },
    )
    .await?;
    log_object(&ctx, None, &plan);
    sync_catalogue(&ctx, db, &place, &offer.id).await?;
    let now = find_object(db, &place, "plan", &plan.id, Find::default()).await?.unwrap_or(plan);
    Ok(plan_out(&now))
}

async fn plan_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = get_object(db, &place, "plan", input["id"].as_str().unwrap_or(""), Find { lock: true, trash: false }).await?;
    let mut data = match &before.data {
        Value::Object(map) => map.clone(),
        _ => Map::new(),
    };
    if let Some(amount) = input.get("amount") {
        data.insert("amount".to_owned(), amount.clone());
    }
    if let Some(days) = input.get("trialDays") {
        trial_fits(before.data.get("recurring"), Some(days))?;
        data.insert("trialDays".to_owned(), days.clone());
    }
    let mut data = Value::Object(data);
    if let Some(visits) = input.get("visits") {
        check_visits_pay(&ctx, visits).await?;
        data = with_visits(&data, visits, ctx.now());
    }
    if input.get("visits").is_some() || input.get("trialDays").is_some() {
        check_plan_visits(&ctx, &before.data, &data).await?;
    }
    let mut patch = ObjectPatch { data: Some(data), ..ObjectPatch::default() };
    if let Some(name) = input.get("name").and_then(Value::as_str) {
        patch.name = Some(name_of(name, "name")?);
    }
    match input.get("onSale") {
        Some(Value::Bool(true)) => patch.status = Some("on-sale".to_owned()),
        Some(Value::Bool(false)) => {
            may_withdraw(db, &place, &before).await?;
            patch.status = Some("withdrawn".to_owned());
        }
        _ => {}
    }
    if patch_holds(&before, &patch) {
        return Ok(kept(&ctx, plan_out(&before)));
    }
    let after = update_object(db, &place, &before, ctx.now(), patch).await?;
    log_object(&ctx, Some(&before), &after);
    if let Some(parent) = &after.parent_id {
        sync_catalogue(&ctx, db, &place, parent).await?;
    }
    let now = find_object(db, &place, "plan", &after.id, Find::default()).await?.unwrap_or(after);
    Ok(plan_out(&now))
}

async fn plan_withdraw(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = get_object(db, &place, "plan", input["id"].as_str().unwrap_or(""), Find { lock: true, trash: false }).await?;
    if input.get("delete") == Some(&Value::Bool(true)) {
        let paying = rows(
            db,
            "SELECT count(*)::text AS n FROM membership_entitlements WHERE sub_account_id = $1 AND account_id = $2 AND plan_id = $3 AND ended_at IS NULL AND source = 'purchase'",
            &[text(&place.sub_account_id), text(&place.account_id), text(&before.id)],
        )
        .await?;
        let n: i64 = paying.first().and_then(|r| r.str("n")).and_then(|n| n.parse().ok()).unwrap_or(0);
        if n > 0 {
            return Err(invalid(
                "id",
                format!(
                    "{n} {} on \"{}\", so it cannot be deleted. Withdraw it from sale instead: they keep it, and nobody new can buy it.",
                    if n == 1 { "Member still pays" } else { "Members still pay" },
                    before.name
                ),
            )
            .into());
        }
        may_withdraw(db, &place, &before).await?;
        let after = update_object(db, &place, &before, ctx.now(), ObjectPatch { deleted_at: Some(Some(ctx.now())), ..ObjectPatch::default() }).await?;
        log_object(&ctx, Some(&before), &after);
        if let Some(parent) = &after.parent_id {
            sync_catalogue(&ctx, db, &place, parent).await?;
        }
        return Ok(plan_out(&after));
    }
    if before.status == "withdrawn" {
        return Ok(kept(&ctx, plan_out(&before)));
    }
    may_withdraw(db, &place, &before).await?;
    let after = update_object(db, &place, &before, ctx.now(), ObjectPatch { status: Some("withdrawn".to_owned()), ..ObjectPatch::default() }).await?;
    log_object(&ctx, Some(&before), &after);
    if let Some(parent) = &after.parent_id {
        sync_catalogue(&ctx, db, &place, parent).await?;
    }
    Ok(plan_out(&after))
}

async fn money_held(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let held = rows(
        db_of(&ctx)?,
        "SELECT EXISTS (SELECT 1 FROM membership_objects WHERE sub_account_id = $1 AND account_id = $2 AND kind = 'plan' AND (data #>> '{amount,amountMicros}')::numeric > 0) AS held",
        &[text(&place.sub_account_id), text(&place.account_id)],
    )
    .await?;
    Ok(json!({ "held": held.first().and_then(|r| r.bool("held")) == Some(true) }))
}

fn offer_input_fields() -> Vec<(&'static str, Schema)> {
    vec![
        ("opensAt", instant().nullable().optional()),
        ("closesAt", instant().nullable().optional()),
        ("accessDays", z::number().int().min(1).max(36500).nullable().optional()),
        ("hidden", z::boolean().optional()),
        ("oncePerPerson", z::boolean().optional().describe("Nobody buys it twice, such as an intro offer.")),
        ("physical", z::boolean().optional()),
    ]
}

pub fn tools() -> Vec<Tool> {
    let create_tool = record_tool(Tool {
        name: "memberships.offers.create",
        title: "Create an Offer",
        description: "Creates an Offer, as a draft that nobody can buy or be granted until it is published: what it opens (courses, communities, channels, member pages, events and files, by id), its pricing plans (none for a free Offer), and when it opens and closes (a date, or a number of days after each Member's access begins).",
        input: z::object(
            [
                vec![
                    ("name", z::string().max(200)),
                    ("description", z::string().max(5000).optional()),
                    ("items", z::array(item()).max(200).optional()),
                    ("plans", z::array(plan_input_schema()).max(10).optional()),
                ],
                offer_input_fields(),
            ]
            .concat(),
        ),
        output: offer_out_schema(),
        tables: vec!["membership_objects"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Create),
        copy: config_copy(),
        examples: vec![
            json!({ "name": "Gold", "plans": [{ "amount": { "amountMicros": 49_000_000, "currency": "USD" }, "recurring": { "interval": "month", "every": 1 } }] }),
            json!({ "name": "Welcome" }),
        ],
        handler: handler(create),
        ..Tool::default()
    });
    let update_tool = record_tool(Tool {
        name: "memberships.offers.update",
        title: "Change an Offer",
        description: "Changes an Offer: its name, description and items (the whole list, or items to add and remove), when it opens and closes, whether the catalogue hides it, the Payment account its checkout uses, its upsell, and its store products. A published Offer's new items open at once for everyone who holds it. Once an Offer has closed, a subscription paying for it is not charged again: it ends when its next payment comes due, and what was paid for stays open until then; setting a closing day says how many Members that is, as a warning. Changing the Payment account is a payment setting, so an internal agent needs a person's approval.",
        input: z::object(
            [
                vec![
                    ("id", ID.clone()),
                    ("name", z::string().max(200).optional()),
                    ("description", z::string().max(5000).optional()),
                    ("items", z::array(item()).max(200).optional()),
                    ("addItems", z::array(item()).max(200).optional()),
                    ("removeItems", z::array(item()).max(200).optional()),
                ],
                offer_input_fields(),
                vec![
                    ("mature", z::boolean().optional()),
                    ("paymentAccountId", ID.clone().nullable().optional()),
                    ("upsellOfferId", ID.clone().nullable().optional()),
                    ("inAppProducts", z::object([("ios", z::string().max(200).nullable().optional()), ("android", z::string().max(200).nullable().optional())]).optional()),
                ],
            ]
            .concat(),
        ),
        output: offer_out_schema().extend([("warning", z::string().optional())]),
        tables: vec!["membership_objects"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::none("Change the Offer back instead."),
        permission: permission(RoleAction::Edit),
        sensitive: Some(Sensitivity { applies_to: Some(Arc::new(|input: &Value| input.get("paymentAccountId").is_some())), ..Sensitivity::always(SensitiveKind::KeysPermissionsPayments) }),
        copy: config_copy(),
        examples: vec![json!({ "id": EXAMPLE_ID, "hidden": true }), json!({ "id": EXAMPLE_ID, "addItems": [{ "kind": "course", "id": EXAMPLE_ID }] })],
        handler: handler(update),
        ..Tool::default()
    });
    let publish_tool = record_tool(Tool {
        name: "memberships.offers.publish",
        title: "Publish an Offer",
        description: "Publishes a draft Offer, so it can be bought and granted (a free one needs at least one item or a plan that grants visits, a paid one a plan on sale; a paid Offer with no items publishes too, and its buyers find nothing to open in the portal; a paid one publishes the Client Portal too when it is off, since buyers open it there), or takes it back to draft (published: false): nobody new can buy or be granted it, its prices in Payments' catalogue stop selling until it is published again, and those who hold it keep it.",
        input: z::object([("id", ID.clone()), ("published", z::boolean().optional())]),
        output: offer_out_schema(),
        tables: vec!["membership_objects", "membership_portals"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::none("Publish the Offer again, or take it back to draft, instead."),
        permission: permission(RoleAction::Edit),
        includes: CATALOGUE_SYNC.to_vec(),
        copy: config_copy(),
        examples: vec![json!({ "id": EXAMPLE_ID }), json!({ "id": EXAMPLE_ID, "published": false })],
        handler: handler(publish),
        ..Tool::default()
    });
    let remove_tool = record_tool(Tool {
        name: "memberships.offers.delete",
        title: "Delete an Offer",
        description: "Sends an Offer to the trash: it is no longer listed, sold or granted (a workflow's grant step skips it, saying why), and its product in Payments' catalogue goes to the trash with it, so nothing sells it. A Member paying for it by a subscription keeps what it opens until the end of the period they paid, and that subscription is cancelled at that period's end, so it renews no more; everyone else who holds it loses what it opened at once, since access always reads the Offer as it is now. Their entitlements stay, so undo puts the Offer back, its product on sale and their access with it, and turns the cancelled subscriptions' renewals back on; once one of those periods has ended, undo refuses, saying so, and they are started again in Payments. The answer says how many Members held it and how many subscriptions it cancels, as a warning; nothing blocks the delete.",
        input: z::object([("id", ID.clone())]),
        output: z::object([
            ("id", ID.clone()),
            ("deletedAt", instant()),
            ("holders", z::number().int()),
            ("keptUntilPaid", z::number().int()),
            ("subscriptionsCancelled", z::number().int()),
            ("warning", z::string().nullable()),
        ]),
        tables: vec!["membership_objects"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Delete),
        includes: OFFER_TRASH_CALLS.to_vec(),
        copy: config_copy(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(remove),
        ..Tool::default()
    });
    let get_tool = record_tool(Tool {
        name: "memberships.offers.get",
        title: "Read an Offer",
        description: "An Offer with its items, plans, dates and settings.",
        input: z::object([("id", ID.clone())]),
        output: offer_out_schema(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        copy: config_copy(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(get),
        ..Tool::default()
    });
    let list_tool = record_tool(Tool {
        name: "memberships.offers.list",
        title: "List Offers",
        description: "The Sub-account's Offers, drafts and published, with their items and plans.",
        input: z::object([("status", z::enumeration(&["draft", "published"]).optional())]),
        output: z::object([("offers", z::array(offer_out_schema()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        copy: config_copy(),
        examples: vec![json!({}), json!({ "status": "published" })],
        handler: handler(list),
        ..Tool::default()
    });
    let plan_create_tool = record_tool(Tool {
        name: "memberships.offers.plans.create",
        title: "Add a pricing plan to an Offer",
        description: "Adds a pricing plan to an Offer (a price, monthly, yearly or one payment, on one that renews an optional free trial (the buyer pays nothing until it ends), and the visits it grants, so booking a class takes a visit instead of money). Every plan opens the same items through the same entitlement.",
        input: z::object([
            ("offerId", ID.clone()),
            ("name", z::string().max(120).optional()),
            ("amount", money()),
            ("recurring", recurring().nullable().optional()),
            ("trialDays", z::number().int().min(0).max(365).optional()),
            ("visits", plan_visits().nullable().optional().describe(PLAN_VISITS)),
        ]),
        output: plan_out_schema(),
        tables: vec!["membership_objects", "membership_portals"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        includes: CATALOGUE_SYNC.to_vec(),
        copy: config_copy(),
        examples: vec![
            json!({ "offerId": EXAMPLE_ID, "amount": { "amountMicros": 490_000_000, "currency": "USD" }, "recurring": { "interval": "year", "every": 1 } }),
            json!({ "offerId": EXAMPLE_ID, "amount": { "amountMicros": 120_000_000, "currency": "USD" }, "visits": { "count": 10, "validFor": { "interval": "month", "every": 3 }, "calendarIds": [EXAMPLE_ID] } }),
        ],
        handler: handler(plan_create),
        ..Tool::default()
    });
    let plan_update_tool = record_tool(Tool {
        name: "memberships.offers.plans.update",
        title: "Change a pricing plan",
        description: "Changes a plan's name, price, free trial or the visits it grants, or puts a withdrawn plan back on sale. A new price or other visits apply to new purchases only: Members already paying keep what they bought.",
        input: z::object([
            ("id", ID.clone()),
            ("name", z::string().max(120).optional()),
            ("amount", money().optional()),
            ("trialDays", z::number().int().min(0).max(365).optional()),
            ("visits", plan_visits().nullable().optional().describe(PLAN_VISITS)),
            ("onSale", z::boolean().optional()),
        ]),
        output: plan_out_schema(),
        tables: vec!["membership_objects", "membership_portals"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::none("Change the plan back instead."),
        permission: permission(RoleAction::Edit),
        includes: CATALOGUE_SYNC.to_vec(),
        copy: config_copy(),
        examples: vec![json!({ "id": EXAMPLE_ID, "amount": { "amountMicros": 59_000_000, "currency": "USD" } }), json!({ "id": EXAMPLE_ID, "trialDays": 7 })],
        handler: handler(plan_update),
        ..Tool::default()
    });
    let plan_withdraw_tool = record_tool(Tool {
        name: "memberships.offers.plans.withdraw",
        title: "Withdraw or delete a pricing plan",
        description: "Withdraws a plan from sale: nobody new buys it, and Members paying on it keep it. With delete: true it is deleted instead, which is refused while Members still pay on it (withdraw it instead). A published paid Offer keeps at least one plan on sale.",
        input: z::object([("id", ID.clone()), ("delete", z::boolean().optional())]),
        output: plan_out_schema(),
        tables: vec!["membership_objects"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::none("Put the plan back on sale instead, or add it again if it was deleted."),
        permission: permission(RoleAction::Edit),
        includes: CATALOGUE_SYNC.to_vec(),
        copy: config_copy(),
        examples: vec![json!({ "id": EXAMPLE_ID }), json!({ "id": EXAMPLE_ID, "delete": true })],
        handler: handler(plan_withdraw),
        ..Tool::default()
    });
    let money_held_tool = record_tool(Tool {
        name: "memberships.money-held.get",
        title: "Check Offers for prices",
        description: "Whether any of this Sub-account's Offers has a plan with a price in its currency, withdrawn and trashed ones too. Its currency can change only while none has (clients.update asks this as part of itself).",
        input: z::object([]),
        output: z::object([("held", z::boolean())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        copy: config_copy(),
        examples: vec![json!({})],
        handler: handler(money_held),
        ..Tool::default()
    });
    vec![create_tool, update_tool, publish_tool, remove_tool, get_tool, list_tool, plan_create_tool, plan_update_tool, plan_withdraw_tool, money_held_tool]
}
