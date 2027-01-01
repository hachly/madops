// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use madops_base::context::{CallResult, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::event_jobs::event_job_input;
use madops_base::ids::new_id;
use madops_base::js::date_parse;
use madops_base::record::country::place_zone;
use madops_base::record::{EXAMPLE_ID, PRINCIPALS, Place, db_of, hidden_calendars_in, invalid, json_param, list_param, not_found, one, place_of, record_tool, refuse_new_hidden_calendars, rows, text};
use madops_base::seams::engine::{due_event, take_due};
use madops_base::shared::wall_clock::{add_days, date_of, start_of_day};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, PublicToken, RoleAction, Tool, VisitorEntry, WhenPaused, handler};
use madops_base::z;
use madops_base::z::Schema;
use serde_json::{Value, json};

use super::checkout::{Kept, after_refund, order_paid, payment_of, plan_of_price, plans_sold, sale_of, sale_paid, sold_at};
use super::common::{ID, held_contacts, instant, locked_contacts, money, recurring, require_contacts, visible_contacts};
use super::entitlements::{PAYMENT_READ, subscription_now};
use super::offers::{offer_data, plans_of};
use super::portal::portal_visitor;
use crate::access::{EntitlementFilter, EntitlementRow, entitlements_of, keep_visit_terms, log_entitlement, member_here};
use crate::portal::{PORTAL_URL_CALLS, part_on, portal_of_place, portal_url};
use crate::store::{Find, ListOptions, MEMBERSHIPS, ObjectRow, find_object, list_objects, member_data};
use crate::util::{event, iso, strings_of, unique};
use crate::visits::{EXPIRE_TOOL, Grant, NewVisits, Terms, VISITS_DUE, VISITS_ENDED, VISITS_ENDING, VISITS_LOW, end, grant, grants_of, grants_where, held_by, hold_visits, lasting, lost_to_refunds, next_key, pays_for, picked, unend, whole_days, write};

const NO_LAST_DAY: &str = "Some visits have no last day in the file, and no Offer here has their pack's name to say how long they last. Ask for the last day of those visits and give it as visitsUntil.";
pub const SUBSCRIPTION_RENEWED: &str = "payments.subscription.renewed";
const SUBSCRIPTION_SWITCHED: &str = "payments.subscription.switched";
const PAYMENT_SUCCEEDED: &str = "payments.payment.succeeded";
const DAY_MS: i64 = 86_400_000;

pub fn plan_visits() -> Schema {
    z::object([
        ("count", z::number().int().min(1).max(10_000).nullable()),
        ("validFor", recurring().nullable().default(Value::Null)),
        ("calendarIds", z::array(ID.clone()).max(200).default(json!([]))),
    ])
}

pub const PLAN_VISITS: &str = "Visits it grants: count (null: unlimited), validFor (how long they last, for a one-time price; a recurring one grants them again for each paid period) and the Calendars they are for (none: every class with a price, so name them where only other Calendars have one).";

pub async fn check_plan_visits(ctx: &Ctx, before: &Value, plan: &Value) -> Result<(), Error> {
    let visits = &plan["visits"];
    if !visits.is_object() {
        return Ok(());
    }
    if plan["recurring"].is_object() != visits["validFor"].is_null() {
        let why = if visits["validFor"].is_null() { "Say how long the visits last." } else { "Visits of a recurring price last until its next payment, so they take no length of their own." };
        return Err(invalid("visits.validFor", why).into());
    }
    if plan["trialDays"].as_f64().unwrap_or(0.0) > 0.0 {
        return Err(invalid("trialDays", "A plan that grants visits has no free trial.").into());
    }
    let place = place_of(&ctx.tenant)?;
    refuse_new_hidden_calendars(ctx, &place, before, plan).await?;
    let hidden = hidden_calendars_in(ctx, &place, &visits["calendarIds"].to_string()).await?;
    for id in visits["calendarIds"].as_array().into_iter().flatten().filter(|id| id.as_str().is_none_or(|id| !hidden.contains_key(id))) {
        if !ctx.tools().call("calendars.get", json!({ "id": id })).await?.ok() {
            return Err(not_found().into());
        }
    }
    Ok(())
}

async fn pay_for_nothing(ctx: &Ctx, visits: &Value) -> Result<bool, Error> {
    if !visits["calendarIds"].as_array().is_some_and(Vec::is_empty) {
        return Ok(false);
    }
    let CallResult::Ok { data, .. } = ctx.tools().call("calendars.list", json!({})).await? else { return Ok(false) };
    let price = |c: &Value| [&c["product"]["price"], &c["payment"]["price"], &c["payment"]["deposit"]].into_iter().find(|p| p.is_object()).and_then(|p| p["amountMicros"].as_f64()).unwrap_or(0.0);
    let mut priced = data["calendars"].as_array().into_iter().flatten().filter(|c| c["payment"].is_object() && c["rental"].is_null() && price(c) > 0.0).peekable();
    Ok(priced.peek().is_some() && priced.all(|c| c["seats"].as_i64().unwrap_or(1) <= 1))
}

pub async fn check_visits_pay(ctx: &Ctx, visits: &Value) -> Result<(), Error> {
    if pay_for_nothing(ctx, visits).await? { Err(invalid("visits.calendarIds", "Choose the calendars these visits pay for.").into()) } else { Ok(()) }
}

pub async fn visits_here(ctx: &Ctx, visits: &Value) -> Result<(Value, bool), Error> {
    let mut out = visits.clone();
    let ids = visits["calendarIds"].as_array().cloned().unwrap_or_default();
    let mut here = Vec::new();
    for id in &ids {
        if ctx.tools().call("calendars.get", json!({ "id": id })).await?.ok() {
            here.push(id.clone());
        }
    }
    let mut all = here.len() == ids.len();
    if out.is_object() {
        out["calendarIds"] = json!(here);
        all = all && !pay_for_nothing(ctx, &out).await?;
    }
    Ok((out, all))
}

pub fn with_visits(data: &Value, visits: &Value, now: i64) -> Value {
    let mut out = data.clone();
    if data.get("visits").unwrap_or(&Value::Null) == visits {
        return out;
    }
    let mut former = data["formerVisits"].as_array().cloned().unwrap_or_default();
    former.push(json!({ "until": iso(now), "visits": data.get("visits").cloned().unwrap_or(Value::Null) }));
    let from = former.len().saturating_sub(20);
    out["formerVisits"] = json!(former[from..]);
    out["visits"] = visits.clone();
    out
}

pub fn visits_at(plan: &ObjectRow, at: i64) -> Value {
    let former = plan.data["formerVisits"].as_array().into_iter().flatten().find(|f| f["until"].as_str().and_then(date_parse).is_some_and(|until| at < until));
    former.map_or_else(|| plan.data.get("visits").cloned().unwrap_or(Value::Null), |f| f["visits"].clone())
}

#[derive(Clone, Copy, Debug)]
pub enum Lasts {
    Terms,
    Until(i64),
    NotYet,
}

#[derive(Clone, Debug)]
pub struct SoldVisits {
    pub terms: Value,
    pub quantity: i64,
    pub paid_by: Option<String>,
    pub lasts: Lasts,
    pub ends_by: Option<i64>,
}

async fn plan_giving(db: &Db, place: &Place, offer_ids: &[String]) -> Result<Option<(String, Value)>, Error> {
    let plans = plans_of(db, place, offer_ids).await?;
    Ok(plans.iter().find(|p| p.status != "withdrawn" && p.data["visits"].is_object()).map(|p| {
        let mut terms = p.data["visits"].clone();
        if terms["validFor"].is_null() {
            terms["validFor"] = p.data["recurring"].clone();
        }
        (p.id.clone(), terms)
    }))
}

pub async fn given_visits(db: &Db, place: &Place, offer: &ObjectRow, ends_by: Option<i64>) -> Result<Option<SoldVisits>, Error> {
    let plan = plan_giving(db, place, std::slice::from_ref(&offer.id)).await?;
    Ok(plan.map(|(_, terms)| SoldVisits { terms, quantity: 1, paid_by: None, lasts: Lasts::Terms, ends_by }))
}

pub struct Holder<'a> {
    pub entitlement_id: &'a str,
    pub contact_id: &'a str,
    pub plan_id: Option<String>,
}

fn terms_from(holder: &Holder<'_>, plan: &Value, paid_by: Option<String>, (from, until): (i64, i64)) -> Terms {
    Terms {
        entitlement_id: Some(holder.entitlement_id.to_owned()),
        plan_id: holder.plan_id.clone(),
        paid_by,
        from,
        until,
        calendar_ids: plan["calendarIds"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect(),
    }
}

pub async fn grant_sold(ctx: &Ctx, db: &Db, place: &Place, holder: &Holder<'_>, sold: &SoldVisits, from: i64) -> Result<bool, Error> {
    if !sold.terms.is_object() || sold.quantity < 1 {
        return Ok(false);
    }
    let ((from, until), key) = match sold.lasts {
        Lasts::Until(end) => (whole_days(db, place, from, end).await?, format!("grant:{}:{end}", holder.entitlement_id)),
        Lasts::Terms => (lasting(db, place, from, &sold.terms["validFor"]).await?, format!("grant:{}", holder.entitlement_id)),
        Lasts::NotYet => return Ok(false),
    };
    let terms = terms_from(holder, &sold.terms, sold.paid_by.clone(), (from, sold.ends_by.map_or(until, |by| until.min(by))));
    let count = sold.terms["count"].as_i64().map(|n| n * sold.quantity);
    Ok(grant(ctx, db, place, holder.contact_id, count, &terms, None, None, key).await?.is_some())
}

async fn bought_by(db: &Db, place: &Place, payment: &Value, order: Option<&Value>) -> Result<Vec<Grant>, Error> {
    let keys: Vec<String> = std::iter::once(paid_by(payment)).chain(order.map(order_paid)).collect();
    grants_where(db, place, "g.paid_by = ANY ($3::text[])", Param::array(&keys)).await
}

async fn ends(db: &Db, place: &Place, payment: &Value, order: Option<&Value>, grants: Vec<Grant>) -> Result<Vec<(Grant, i64, bool)>, Error> {
    let own = paid_by(payment);
    let whole = payment["refunded"] == payment["amount"] || payment["dispute"]["lost"] == true;
    let sold = match order {
        Some(order) => plans_sold(db, place, order).await?,
        None => Vec::new(),
    };
    let ended = |g: &Grant| match order.filter(|_| g.paid_by.as_deref() != Some(own.as_str())) {
        None => (g.left, whole),
        Some(order) => {
            let (kept, each) = match sold.iter().find(|s| g.plan_id.as_deref() == Some(s.of.plan.id.as_str())) {
                Some(s) => (s.kept, visits_at(&s.of.plan, sold_at(order))["count"].as_i64()),
                None => (Kept::of(order, &Value::Null), None),
            };
            (g.over(kept.visits, each), kept.items <= 0)
        }
    };
    Ok(grants
        .into_iter()
        .map(|g| {
            let (many, all) = ended(&g);
            (g, many.max(0), all)
        })
        .collect())
}

async fn ended_by(db: &Db, place: &Place, payment: &Value, order: Option<&Value>) -> Result<Vec<(Grant, i64, bool)>, Error> {
    let mut out = ends(db, place, payment, order, bought_by(db, place, payment, order).await?).await?;
    out.retain(|(g, many, all)| *many > 0 || (*all && !g.refunded && g.count.is_some()));
    Ok(out)
}

async fn hold_each(db: &Db, place: &Place, grants: &[Grant]) -> Result<(), Error> {
    let found: Vec<String> = grants.iter().map(|g| g.contact_id.clone()).collect();
    for contact in unique(&found) {
        hold_visits(db, place, &contact).await?;
    }
    Ok(())
}

pub async fn end_refunded(ctx: &Ctx, db: &Db, place: &Place, payment: &Value, order: Option<&Value>, event_id: &str) -> Result<i64, Error> {
    hold_each(db, place, &bought_by(db, place, payment, order).await?).await?;
    let mut ended = 0;
    for (g, many, all) in ended_by(db, place, payment, order).await? {
        ended += i64::from(end(ctx, db, place, &g, many, all, event_id).await?);
    }
    Ok(ended)
}

pub async fn give_back_refunded(ctx: &Ctx, db: &Db, place: &Place, payment: &Value, order: Option<&Value>, event_id: &str) -> Result<i64, Error> {
    hold_each(db, place, &bought_by(db, place, payment, order).await?).await?;
    let mut lost = lost_to_refunds(db, place, &bought_by(db, place, payment, order).await?.into_iter().filter(|g| g.closed.is_none()).collect::<Vec<_>>()).await?;
    lost.retain(|(g, many)| *many > 0 || g.refunded);
    let own = paid_by(payment);
    let still_back = money_back(payment) || payment["dispute"]["lost"] == true;
    let as_before = lost.iter().filter(|(g, _)| still_back || g.paid_by.as_deref() != Some(own.as_str())).map(|(g, many)| g.with_back(*many)).collect();
    let still = ends(db, place, payment, order, as_before).await?;
    let mut back = 0;
    for (g, many) in lost {
        let (gone, all) = still.iter().find(|(s, ..)| s.id == g.id).map_or((0, false), |(_, n, all)| (*n, *all));
        let many = (many - gone).max(0);
        if many > 0 || (g.refunded && !all) {
            back += i64::from(unend(ctx, db, place, &g, many, event_id).await?);
        }
    }
    Ok(back)
}

async fn refund_check(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some(payment) = payment_of(&ctx, input["paymentId"].as_str().unwrap_or("")).await? else { return Err(not_found().into()) };
    let order = sale_paid(&ctx, &payment).await?;
    let order = match order {
        Some(order) => Some(after_refund(&ctx, order, &payment, &input).await?),
        None => None,
    };
    let ends = ended_by(db, &place, &payment, order.as_ref()).await?;
    let open = || ends.iter().filter(|(g, ..)| g.unused() && g.lasts(ctx.now()));
    Ok(json!({ "visits": open().filter(|(g, ..)| g.count.is_some()).map(|(_, many, _)| many).sum::<i64>(), "unlimited": open().any(|(g, ..)| g.count.is_none()) }))
}

pub fn money_back(payment: &Value) -> bool {
    payment["refunded"]["amountMicros"].as_i64().unwrap_or(0) > 0
}

fn newest(subscription: &Value) -> Option<&Value> {
    subscription["payments"].as_array().into_iter().flatten().find(|p| p["status"] == "succeeded" && p["invoiceId"].is_null())
}

async fn paid_with<'a>(db: &Db, place: &Place, subscription: &'a Value) -> Result<Option<&'a Value>, Error> {
    let Some(payment) = newest(subscription).filter(|p| p["orderId"].is_null()) else { return Ok(None) };
    Ok(grants_where(db, place, "g.paid_by = $3", text(&paid_by(payment))).await?.is_empty().then_some(payment))
}

pub fn paid_by(payment: &Value) -> String {
    format!("payment:{}", payment["id"].as_str().unwrap_or(""))
}

async fn terms_of(ctx: &Ctx, db: &Db, place: &Place, e: &EntitlementRow, plan: &ObjectRow) -> Result<Value, Error> {
    let was = &e.surfaces["visits"];
    if was["planId"].as_str() == Some(plan.id.as_str()) {
        return Ok(was["terms"].clone());
    }
    if was.is_null() && e.plan_id.as_deref() == Some(plan.id.as_str()) {
        return Ok(Value::Null);
    }
    let terms = visits_at(plan, ctx.now());
    log_entitlement(ctx, Some(e), &keep_visit_terms(db, place, &e.id, &json!({ "planId": plan.id, "terms": terms })).await?);
    Ok(terms)
}

fn period_end(ctx: &Ctx, subscription: &Value) -> Option<i64> {
    let kept = subscription["status"] == "paused" && subscription["paidDaysLeft"].as_i64().unwrap_or(0) > 0;
    subscription["currentPeriodEnd"].as_str().and_then(date_parse).filter(|end| kept || *end > ctx.now())
}

fn length(plan: &ObjectRow) -> i64 {
    let recurring = &plan.data["recurring"];
    let one = match recurring["interval"].as_str() {
        Some("day") => 10_000,
        Some("week") => 70_000,
        Some("year") => 3_652_500,
        _ => 304_375,
    };
    one * recurring["every"].as_i64().unwrap_or(1)
}

async fn switched(ctx: &Ctx, db: &Db, place: &Place, payment_id: &str) -> Result<Result<i64, &'static str>, Error> {
    let paid = payment_of(ctx, payment_id).await?.unwrap_or_default();
    let (Some(id), Some(invoice_id)) = (paid["subscriptionId"].as_str(), paid["invoiceId"].as_str()) else { return Ok(Err("It is no difference between two plans.")) };
    let Some(now) = subscription_now(ctx, Some(db), id).await? else { return Ok(Err("The subscription is not found.")) };
    let Some(until) = period_end(ctx, &now) else { return Ok(Err("The period it paid for is over.")) };
    let Some(payment) = payment_of(ctx, payment_id).await?.filter(|p| !money_back(p)) else { return Ok(Err("Money of this payment went back.")) };
    let found = differences(ctx, id).await?;
    let Some((invoice, issued)) = found.iter().find(|i| i["id"] == invoice_id).and_then(|i| Some((i, i["issuedOn"].as_str()?))) else { return Ok(Err("Its invoice is not found.")) };
    let Some(sold) = plan_of_price(db, place, invoice["lines"][0]["priceId"].as_str().unwrap_or("")).await? else { return Ok(Err("Its price is no Offer's plan.")) };
    let at = start_of_day(issued, &place_zone(db, place).await?);
    let by = paid_by(&payment);
    let granted = top_up(ctx, db, place, id, &Switch { now: &now, plan: &sold.plan, at, until, once: by.clone(), paid_by: Some(by) }).await?;
    Ok(Ok(granted + switched_free(ctx, db, place, id, payment_id).await?.unwrap_or(0)))
}

async fn switched_free(ctx: &Ctx, db: &Db, place: &Place, id: &str, event_id: &str) -> Result<Result<i64, &'static str>, Error> {
    let Some(now) = subscription_now(ctx, Some(db), id).await? else { return Ok(Err("The subscription is not found.")) };
    let Some(until) = period_end(ctx, &now) else { return Ok(Err("The period it paid for is over.")) };
    let Some(sold) = plan_of_price(db, place, now["priceId"].as_str().unwrap_or("")).await? else { return Ok(Err("Its price is no Offer's plan.")) };
    if differences(ctx, id).await?.iter().any(|i| i["status"] != "void" && i["amountDue"]["amountMicros"].as_i64().unwrap_or(0) > 0) {
        return Ok(Err("The difference for an earlier switch is not paid yet."));
    }
    top_up(ctx, db, place, id, &Switch { now: &now, plan: &sold.plan, at: ctx.now(), until, once: format!("switch:{event_id}"), paid_by: None }).await.map(Ok)
}

async fn differences(ctx: &Ctx, id: &str) -> Result<Vec<Value>, Error> {
    let found = ctx.tools().call("payments.invoices.list", json!({ "subscriptionId": id, "limit": 200 })).await?.into_result()?;
    Ok(found["invoices"].as_array().cloned().unwrap_or_default())
}

struct Switch<'a> {
    now: &'a Value,
    plan: &'a ObjectRow,
    at: i64,
    until: i64,
    once: String,
    paid_by: Option<String>,
}

async fn top_up(ctx: &Ctx, db: &Db, place: &Place, id: &str, to: &Switch<'_>) -> Result<i64, Error> {
    let quantity = to.now["quantity"].as_i64().unwrap_or(1);
    let mut granted = 0;
    for e in paid_for(db, place, id, to.now).await? {
        let mut given = grants_where(db, place, "g.entitlement_id = $3", text(&e.id)).await?;
        given.retain(|g| g.from <= to.at && g.lasts(to.at));
        let period = given.iter().map(|g| g.until).max();
        given.retain(|g| Some(g.until) == period);
        let before = given.first().and_then(|g| g.plan_id.clone()).or_else(|| e.surfaces["visits"]["planId"].as_str().map(str::to_owned)).or_else(|| e.plan_id.clone());
        let terms = terms_of(ctx, db, place, &e, to.plan).await?;
        if !terms.is_object() || given.iter().any(|g| g.count.is_none()) {
            continue;
        }
        let by = match &to.paid_by {
            Some(by) => Some(by.clone()),
            None => {
                let by = given.first().map_or_else(|| newest(to.now).map(|p| p["orderId"].as_str().map_or_else(|| paid_by(p), |id| format!("order:{id}"))), |g| g.paid_by.clone());
                if went_back(ctx, db, place, by.as_deref().unwrap_or(""), before.as_deref()).await? {
                    continue;
                }
                by
            }
        };
        let whole = length(to.plan);
        let was = match before {
            Some(id) => find_object(db, place, "plan", &id, Find { lock: false, trash: true }).await?.map_or(whole, |plan| length(&plan)),
            None => whole,
        };
        let count = terms["count"].as_i64().map(|each| (each * quantity * was + whole - 1) / whole - given.iter().filter_map(|g| g.count).sum::<i64>());
        if count.is_some_and(|n| n <= 0) {
            continue;
        }
        let holder = Holder { entitlement_id: &e.id, contact_id: &e.contact_id, plan_id: Some(to.plan.id.clone()) };
        let new = terms_from(&holder, &terms, by, whole_days(db, place, ctx.now().min(to.until), to.until).await?);
        granted += i64::from(grant(ctx, db, place, &e.contact_id, count, &new, None, None, format!("grant:{}:{}", e.id, to.once)).await?.is_some());
    }
    Ok(granted)
}

async fn went_back(ctx: &Ctx, db: &Db, place: &Place, by: &str, plan_id: Option<&str>) -> Result<bool, Error> {
    if let Some(id) = by.strip_prefix("payment:") {
        return Ok(payment_of(ctx, id).await?.is_some_and(|p| money_back(&p)));
    }
    let Some(id) = by.strip_prefix("order:") else { return Ok(false) };
    let Some(order) = sale_of(ctx, "order", id).await? else { return Ok(false) };
    Ok(plans_sold(db, place, &order).await?.iter().any(|s| s.kept.visits <= 0 && plan_id == Some(s.of.plan.id.as_str())))
}

async fn paid_for(db: &Db, place: &Place, id: &str, now: &Value) -> Result<Vec<EntitlementRow>, Error> {
    let mut ids = vec![id.to_owned()];
    ids.extend(now["id"].as_str().map(str::to_owned));
    let mut out = Vec::new();
    for id in unique(&ids) {
        out.extend(entitlements_of(db, place, &EntitlementFilter { subscription_id: Some(id), unended_only: true, ..EntitlementFilter::default() }).await?);
    }
    Ok(out)
}

async fn renewed(ctx: &Ctx, db: &Db, place: &Place, id: &str) -> Result<Result<i64, &'static str>, Error> {
    let Some(now) = subscription_now(ctx, Some(db), id).await? else { return Ok(Err("The subscription is not found.")) };
    let Some(until) = period_end(ctx, &now) else { return Ok(Err("The period it paid for is over.")) };
    let Some(sold) = plan_of_price(db, place, now["priceId"].as_str().unwrap_or("")).await? else { return Ok(Err("Its price is no Offer's plan.")) };
    let payment = paid_with(db, place, &now).await?;
    if payment.is_some_and(money_back) {
        return Ok(Err("Money of the payment for this period went back."));
    }
    let mut granted = 0;
    for e in paid_for(db, place, id, &now).await? {
        let terms = terms_of(ctx, db, place, &e, &sold.plan).await?;
        let visits = SoldVisits { terms, quantity: now["quantity"].as_i64().unwrap_or(1), paid_by: payment.map(paid_by), lasts: Lasts::Until(until), ends_by: None };
        let holder = Holder { entitlement_id: &e.id, contact_id: &e.contact_id, plan_id: Some(sold.plan.id.clone()) };
        granted += i64::from(grant_sold(ctx, db, place, &holder, &visits, ctx.now()).await?);
    }
    Ok(Ok(granted))
}

async fn renew(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let done = match input["recordId"].as_str() {
        None => Err("The event names nothing."),
        Some(payment) if input["type"] == PAYMENT_SUCCEEDED => switched(&ctx, db, &place, payment).await?,
        Some(subscription) if input["type"] == SUBSCRIPTION_SWITCHED => switched_free(&ctx, db, &place, subscription, input["eventId"].as_str().unwrap_or("")).await?,
        Some(subscription) => renewed(&ctx, db, &place, subscription).await?,
    };
    let out = match done {
        Ok(0) => json!({ "granted": 0, "skipped": "What it pays for grants no visits, or has them already." }),
        Ok(granted) => json!({ "granted": granted, "skipped": null }),
        Err(why) => json!({ "granted": 0, "skipped": why }),
    };
    Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
}

struct Balance {
    left: i64,
    unlimited: bool,
    until: Option<i64>,
}

fn balance(grants: &[Grant], usable: impl Fn(&Grant) -> bool) -> Balance {
    let open: Vec<&Grant> = grants.iter().filter(|g| g.open() && usable(g)).collect();
    let endless = open.iter().filter(|g| g.count.is_none()).map(|g| g.until).max();
    let last = open.iter().map(|g| g.until).max();
    Balance {
        left: open.iter().filter(|g| g.count.is_some()).map(|g| g.left).sum(),
        unlimited: endless.is_some(),
        until: endless.or(last.filter(|at| open.iter().all(|g| g.until == *at))),
    }
}

fn last_day(until: Option<i64>, zone: &str) -> Value {
    until.map_or(Value::Null, |at| json!(date_of(at - 1, zone).into_string()))
}

fn state_of(g: &Grant, now: i64) -> String {
    match &g.closed {
        Some(reason) => reason.clone(),
        None if g.left <= 0 => "used".to_owned(),
        None if g.paused => "paused".to_owned(),
        None if g.until <= now => "expired".to_owned(),
        None if g.from > now => "scheduled".to_owned(),
        None => "open".to_owned(),
    }
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let asked: Vec<String> = input.get("contactIds").and_then(Value::as_array).into_iter().flatten().filter_map(|v| v.as_str().map(str::to_owned)).collect();
    let member = ctx.tenant.principal.kind == PrincipalKind::Member;
    let contacts = if member {
        let own = member_here(&ctx, db, &place).await?;
        if asked.iter().any(|id| *id != own) {
            return Err(not_found().into());
        }
        vec![own]
    } else if ctx.tenant.principal.kind == PrincipalKind::Visitor {
        unique(&asked)
    } else if input.get("contactIds").is_none() {
        let any = rows(
            db,
            "SELECT DISTINCT contact_id FROM membership_visits g WHERE sub_account_id = $1 AND account_id = $2 AND kind = 'grant' AND ($3 OR (
           SELECT count(*) FILTER (WHERE u.op_key LIKE 'undo:' || g.id || ':%') % 2 = 0 OR g.visits + sum(u.visits) <> 0
             FROM membership_visits u WHERE u.sub_account_id = g.sub_account_id AND u.account_id = g.account_id AND u.grant_id = g.id AND u.kind <> 'grant')) ORDER BY contact_id",
            &[text(&place.sub_account_id), text(&place.account_id), Param::from(input.get("history") == Some(&Value::Bool(true)))],
        )
        .await?;
        visible_contacts(&ctx, db, &place, &any.iter().map(|r| r.string("contact_id")).collect::<Vec<_>>()).await?.into_iter().collect()
    } else {
        require_contacts(&ctx, db, &place, &asked).await?
    };
    let zone = place_zone(db, &place).await?;
    let now = ctx.now();
    let all = grants_of(db, &place, &contacts).await?;
    let class = input.get("class").filter(|c| c.is_object());
    let on = class.and_then(|c| c["start"].as_str()).and_then(date_parse);
    let calendar_id = class.and_then(|c| c["calendarId"].as_str()).unwrap_or("");
    let cal = match class {
        None => Value::Null,
        Some(_) => ctx.tools().call("calendars.get", json!({ "id": calendar_id })).await?.into_result()?,
    };
    let sells = cal["payment"].is_object() && cal["rental"].is_null();
    let is_class = cal["seats"].as_i64().unwrap_or(1) > 1;
    let starts: Vec<i64> = class.and_then(|c| c["starts"].as_array()).into_iter().flatten().filter_map(|at| at.as_str().and_then(date_parse)).collect();
    let seats = class.and_then(|c| c["seats"].as_i64()).unwrap_or(1);
    let usable = |g: &Grant| match class {
        None => g.until > now,
        Some(_) => sells && on.is_some_and(|at| g.on(at)) && g.takes(calendar_id, is_class),
    };
    let mut out = Vec::new();
    for contact in &contacts {
        let theirs: Vec<Grant> = all.iter().filter(|g| g.contact_id == *contact).cloned().collect();
        let sum = balance(&theirs, usable);
        out.push(json!({
            "contactId": contact,
            "left": sum.left,
            "unlimited": sum.unlimited,
            "until": last_day(sum.until, &zone),
            "covers": if sells { pays_for(theirs.clone(), calendar_id, is_class, &starts, seats) } else { vec![false; starts.len()] },
            "packs": theirs.iter().filter(|g| (g.open() && usable(g)) || (g.paused && g.unused() && class.is_none())).map(|g| json!({
                "id": g.id,
                "name": g.name,
                "count": g.count,
                "left": g.count.map(|_| g.left),
                "from": date_of(g.from, &zone).into_string(),
                "until": last_day(Some(g.until), &zone),
                "calendarIds": g.calendar_ids,
                "status": state_of(g, now),
            })).collect::<Vec<_>>(),
        }));
    }
    let mut history = Vec::new();
    if input.get("history") == Some(&Value::Bool(true)) {
        let found = rows(
            db,
            "SELECT id, grant_id, kind, visits, booking_id, to_char(occurrence_date, 'YYYY-MM-DD') AS occurrence_date, reason, by_principal, created_at FROM membership_visits
          WHERE sub_account_id = $1 AND account_id = $2 AND grant_id = ANY ($3::uuid[]) AND kind <> 'moved' ORDER BY created_at DESC, id DESC LIMIT 500",
            &[text(&place.sub_account_id), text(&place.account_id), madops_base::db::Param::array(&all.iter().map(|g| g.id.clone()).collect::<Vec<_>>())],
        )
        .await?;
        for row in &found {
            let g = all.iter().find(|g| g.id == row.string("grant_id"));
            let by = row.value("by_principal");
            history.push(json!({
                "id": row.string("id"),
                "contactId": g.map(|g| g.contact_id.clone()),
                "packId": row.string("grant_id"),
                "name": g.and_then(|g| g.name.clone()),
                "offerId": g.and_then(|g| g.offer_id.clone()),
                "kind": row.string("kind"),
                "visits": row.i64("visits"),
                "until": if row.string("kind") == "grant" { last_day(g.map(|g| g.until), &zone) } else { Value::Null },
                "bookingId": row.str("booking_id"),
                "date": row.str("occurrence_date"),
                "reason": if member { None } else { row.str("reason") },
                "by": if member || !by.is_object() { Value::Null } else { json!({ "kind": by["kind"], "id": by["id"] }) },
                "at": iso(row.ms("created_at").unwrap_or(0)),
            }));
        }
    }
    let sold = one(
        db,
        "SELECT 1 AS sold FROM membership_objects WHERE sub_account_id = $1 AND account_id = $2 AND kind = 'plan' AND deleted_at IS NULL AND jsonb_typeof(data->'visits') = 'object' LIMIT 1",
        &[text(&place.sub_account_id), text(&place.account_id)],
    )
    .await?;
    Ok(json!({ "balances": out, "history": history, "sold": sold.is_some() }))
}

async fn packs(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nowhere = Ok(json!({ "url": null }));
    let calendar_id = input["calendarId"].as_str().unwrap_or("");
    let offers: Vec<String> = list_objects(db, &place, "offer", ListOptions::status("published")).await?.into_iter().filter(|o| offer_data(o)["hidden"] != Value::Bool(true)).map(|o| o.id).collect();
    let pays = |ids: &Value| ids.as_array().is_some_and(|ids| if ids.is_empty() { input["class"] == true } else { ids.iter().any(|id| id == calendar_id) });
    if !plans_of(db, &place, &offers).await?.iter().any(|p| p.status != "withdrawn" && pays(&p.data["visits"]["calendarIds"])) {
        return nowhere;
    }
    let portal = portal_of_place(db, &place, false).await?;
    if !portal.enabled() || !portal.published {
        return nowhere;
    }
    let books = part_on(&portal, "bookings") && portal.settings["calendarIds"].as_array().is_some_and(|ids| ids.iter().any(|id| id == calendar_id));
    if !books && !part_on(&portal, "catalogue") {
        return nowhere;
    }
    let page = if books { "bookings?shop" } else { "catalogue" };
    Ok(json!({ "url": portal_url(&ctx, &portal).await?.map(|url| format!("{url}/{page}")) }))
}

type Plan = Option<(String, Value)>;

async fn plans_named(db: &Db, place: &Place, names: impl Iterator<Item = String>) -> Result<HashMap<String, Plan>, Error> {
    let word = |text: &str| madops_base::shared::js::to_lower(madops_base::shared::js::trim(text));
    let offers = list_objects(db, place, "offer", ListOptions::default()).await?;
    let mut plans = HashMap::new();
    for name in names {
        if !plans.contains_key(&name) {
            let named: Vec<String> = offers.iter().filter(|o| word(&o.name) == word(&name)).map(|o| o.id.clone()).collect();
            plans.insert(name, if named.is_empty() { None } else { plan_giving(db, place, &named).await? });
        }
    }
    Ok(plans)
}

async fn bring_in_check(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let plans = plans_named(db_of(&ctx)?, &place, strings_of(&input, "names").into_iter()).await?;
    Ok(json!({ "last": plans.values().all(Option::is_some) }))
}

async fn bring_in(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let people = input["people"].as_array().cloned().unwrap_or_default();
    let contact_of = |person: &Value| person["contactId"].as_str().unwrap_or("").to_owned();
    let contacts: Vec<String> = people.iter().map(contact_of).collect();
    locked_contacts(&ctx, db, &place, &contacts).await?;
    let had: HashSet<String> = grants_of(db, &place, &contacts).await?.into_iter().filter(Grant::given).map(|g| g.contact_id).collect();
    let now = ctx.now();
    let zone = place_zone(db, &place).await?;
    let file_name = input["fileName"].as_str().unwrap_or("");
    let packs_of = |person: &Value| person["packs"].as_array().cloned().unwrap_or_default();
    let name_of = |pack: &Value| pack["name"].as_str().unwrap_or("").to_owned();
    let plans = plans_named(db, &place, people.iter().flat_map(packs_of).map(|pack| name_of(&pack))).await?;
    let last_day = |day: &str| start_of_day(add_days(day, 1).as_str(), &zone);
    let given: Vec<bool> = contacts.iter().map(|id| !had.contains(id)).collect();
    for (contact_id, person) in contacts.iter().zip(&people).filter(|(id, _)| !had.contains(*id)) {
        for pack in packs_of(person) {
            let name = name_of(&pack);
            let (plan_id, plan) = plans[&name].clone().unzip();
            let ends = match (pack["until"].as_str(), &plan) {
                (Some(until), _) => last_day(until),
                (None, Some(plan)) => lasting(db, &place, now, &plan["validFor"]).await?.1,
                (None, None) => last_day(input["until"].as_str().ok_or_else(|| invalid("visitsUntil", NO_LAST_DAY))?),
            };
            if ends <= now {
                return Err(invalid("until", "The date must be today or later.").into());
            }
            let terms = Terms { plan_id, from: start_of_day(date_of(now, &zone).as_str(), &zone), until: ends, calendar_ids: plan.map_or_else(Vec::new, |plan| strings_of(&plan, "calendarIds")), ..Terms::default() };
            let reason: String = if name.is_empty() { file_name.to_owned() } else { format!("{name} ({file_name})").chars().take(500).collect() };
            grant(&ctx, db, &place, contact_id, pack["visits"].as_i64(), &terms, None, Some(&reason), format!("import:{}", new_id())).await?;
        }
    }
    let out = json!({ "given": given });
    Ok(if given.contains(&true) { out } else { kept(&ctx, out) })
}

async fn adjust(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = input["contactId"].as_str().unwrap_or("").to_owned();
    held_contacts(&ctx, db, &place, std::slice::from_ref(&contact_id)).await?;
    hold_visits(db, &place, &contact_id).await?;
    let visits = input["visits"].as_i64().unwrap_or(0);
    let reason = madops_base::shared::js::trim(input["reason"].as_str().unwrap_or(""));
    if visits == 0 {
        return Err(invalid("visits", "Give a number other than 0.").into());
    }
    if reason.is_empty() {
        return Err(invalid("reason", "Say why.").into());
    }
    let now = ctx.now();
    let zone = place_zone(db, &place).await?;
    let pack = input.get("packId").and_then(Value::as_str);
    let mut counted: Vec<Grant> = grants_of(db, &place, std::slice::from_ref(&contact_id)).await?;
    counted.retain(|g| g.count.is_some() && g.closed.is_none() && g.lasts(now) && pack.map_or(!g.paused, |id| g.id == id));
    if pack.is_some() && counted.is_empty() {
        return Err(not_found().into());
    }
    if let Some(until) = input.get("until").and_then(Value::as_str) {
        if visits < 0 || pack.is_some() {
            return Err(invalid("until", "Only new visits take an end date.").into());
        }
        let from = start_of_day(date_of(now, &zone).as_str(), &zone);
        let ends = start_of_day(add_days(until, 1).as_str(), &zone);
        if ends <= now {
            return Err(invalid("until", "The date must be today or later.").into());
        }
        let terms = Terms { from, until: ends, ..Terms::default() };
        grant(&ctx, db, &place, &contact_id, Some(visits), &terms, None, Some(reason), format!("adjust:{}", new_id())).await?;
    } else if visits > 0 {
        let Some(g) = counted.last() else { return Err(invalid("until", "Give the last day of these visits.").into()) };
        let new = NewVisits { kind: "adjusted", contact_id: &contact_id, grant_id: Some(&g.id), visits: Some(visits), booking_id: None, date: None, reason: Some(reason), key: format!("adjust:{}", new_id()) };
        write(&ctx, db, &place, new, None, true).await?;
    } else {
        let left: i64 = counted.iter().map(|g| g.left.max(0)).sum();
        let mut need = -visits;
        if need > left {
            return Err(invalid("visits", format!("Only {left} {} left to take back.", if left == 1 { "visit is" } else { "visits are" })).into());
        }
        for g in counted.iter().filter(|g| g.left > 0) {
            let n = g.left.min(need);
            if n > 0 {
                need -= n;
                let new = NewVisits { kind: "adjusted", contact_id: &contact_id, grant_id: Some(&g.id), visits: Some(-n), booking_id: None, date: None, reason: Some(reason), key: format!("adjust:{}", new_id()) };
                write(&ctx, db, &place, new, None, true).await?;
            }
        }
    }
    let sum = balance(&grants_of(db, &place, std::slice::from_ref(&contact_id)).await?, |g| g.until > now);
    Ok(json!({ "contactId": contact_id, "left": sum.left, "unlimited": sum.unlimited, "until": last_day(sum.until, &zone) }))
}

struct Seat<'a> {
    booking_id: &'a str,
    date: Option<&'a str>,
    contact_id: &'a str,
    calendar_id: &'a str,
    paid_class: bool,
    start: i64,
    seats: i64,
    again: bool,
}

async fn take(ctx: &Ctx, db: &Db, place: &Place, seat: &Seat<'_>) -> Result<Option<Vec<Grant>>, Error> {
    let grants = grants_of(db, place, &[seat.contact_id.to_owned()]).await?;
    let Some(from) = picked(&grants, seat.calendar_id, seat.paid_class, seat.start, seat.seats, seat.again) else { return Ok(None) };
    let key = next_key(db, place, seat.booking_id).await?;
    for (i, (g, n)) in from.iter().enumerate() {
        let new = NewVisits { kind: "used", contact_id: &g.contact_id, grant_id: Some(&g.id), visits: Some(-n), booking_id: Some(seat.booking_id), date: seat.date, reason: None, key: format!("{key}:{i}") };
        write(ctx, db, place, new, None, true).await?;
    }
    Ok(Some(from.into_iter().map(|(g, _)| g).collect()))
}

async fn give_back(ctx: &Ctx, db: &Db, place: &Place, seat: &Seat<'_>, always: bool) -> Result<i64, Error> {
    let booking_id = seat.booking_id;
    let mut held: Vec<(Grant, i64)> = Vec::new();
    for (grant_id, n) in held_by(db, place, booking_id, seat.date).await? {
        held.extend(grants_where(db, place, "g.id = $3", text(&grant_id)).await?.into_iter().next().map(|g| (g, n)));
    }
    let refunded = |g: &Grant| g.refunded || g.closed.as_deref() == Some("refunded");
    held.sort_by_key(|(g, _)| (g.count.is_none(), refunded(g)));
    let mut wanted = seat.seats;
    for (_, n) in &mut held {
        *n = (*n).min(wanted);
        wanted -= *n;
    }
    held.retain(|(_, n)| *n > 0);
    let mut given = 0;
    if held.is_empty() {
        return Ok(0);
    }
    let key = next_key(db, place, booking_id).await?;
    for (i, (g, n)) in held.iter().enumerate() {
        let gone = g.closed.is_some() || !g.lasts(ctx.now());
        if refunded(g) {
            continue;
        }
        let new = NewVisits { kind: "back", contact_id: &g.contact_id, grant_id: Some(&g.id), visits: Some(*n), booking_id: Some(booking_id), date: seat.date, reason: None, key: format!("{key}:{i}") };
        write(ctx, db, place, new, None, true).await?;
        given += if g.count.is_some() { *n } else { 0 };
        if always && gone && g.count.is_some() {
            let (from, until) = whole_days(db, place, ctx.now(), ctx.now() + g.until - g.from - DAY_MS).await?;
            let terms = Terms { plan_id: g.plan_id.clone(), paid_by: Some(format!("returned:{booking_id}")), from, until, calendar_ids: g.calendar_ids.clone(), ..Terms::default() };
            grant(ctx, db, place, seat.contact_id, Some(*n), &terms, Some(booking_id), None, format!("{key}:{i}:again")).await?;
        }
    }
    Ok(given)
}

async fn apply(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let zone = place_zone(db, &place).await?;
    let booking_id = input["bookingId"].as_str().unwrap_or("");
    let contact_id = input["contactId"].as_str().unwrap_or("");
    let calendar_id = input["calendarId"].as_str().unwrap_or("");
    let paid_class = input["class"] == true;
    if input["do"] != "give-back" {
        hold_visits(db, &place, contact_id).await?;
    }
    let mut covered: Vec<usize> = Vec::new();
    let mut from: Vec<Grant> = Vec::new();
    let mut given = 0;
    let mut start = 0;
    for (i, class) in input["classes"].as_array().into_iter().flatten().enumerate() {
        let at = class["start"].as_str().and_then(date_parse).ok_or_else(|| Error::other("a class has no start"))?;
        let seat = Seat { booking_id, date: class["date"].as_str(), contact_id, calendar_id, paid_class, start: at, seats: input["seats"].as_i64().unwrap_or(1), again: class["again"] == true };
        let held = held_by(db, &place, booking_id, seat.date).await?;
        let missing = seat.seats - held.values().sum::<i64>();
        let mut pays = !held.is_empty() && (missing <= 0 || input["do"] != "take");
        let mut used = None;
        match input["do"].as_str() {
            Some("take") if !pays => {
                used = take(&ctx, db, &place, &Seat { seats: missing, ..seat }).await?;
                pays = used.is_some();
            }
            Some("move") if pays => {
                let mut fits = true;
                for id in held.keys() {
                    let g = grants_where(db, &place, "g.id = $3", text(id)).await?.into_iter().next();
                    fits = fits && g.is_some_and(|g| g.on(at) && g.takes(calendar_id, paid_class));
                }
                if !fits {
                    let grants = grants_of(db, &place, &[contact_id.to_owned()]).await?;
                    pays = picked(&grants, calendar_id, paid_class, at, seat.seats, seat.again).is_some();
                    if pays {
                        give_back(&ctx, db, &place, &seat, false).await?;
                        used = take(&ctx, db, &place, &seat).await?;
                    }
                }
            }
            Some("give-back") => given += give_back(&ctx, db, &place, &seat, input["always"] == true).await?,
            _ => {}
        }
        if start == 0 || used.is_some() {
            start = at;
        }
        from = used.unwrap_or(from);
        if pays {
            covered.push(i);
        }
    }
    let now = ctx.now();
    let grants = grants_of(db, &place, &[contact_id.to_owned()]).await?;
    let sum = balance(&grants, |g| g.until > now);
    if let Some(last) = from.last().filter(|_| !sum.unlimited && sum.left <= 1) {
        visits_event(&ctx, if sum.left == 0 { VISITS_ENDED } else { VISITS_LOW }, last, contact_id, Some(sum.left), Some(booking_id), start);
    }
    let of = balance(&grants, |g| g.on(start) && g.takes(calendar_id, paid_class));
    let unlimited = from.iter().any(|g| g.count.is_none());
    let out = json!({
        "covered": covered,
        "back": given,
        "left": if unlimited { Value::Null } else { json!(of.left) },
        "until": last_day(from.first().map(|g| g.until).filter(|_| unlimited).or(of.until), &zone),
    });
    Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
}

async fn expire(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nothing = || Ok(kept(&ctx, json!({ "ended": false })));
    if !take_due(db, input["eventId"].as_str().unwrap_or("")).await? {
        return nothing();
    }
    let Some(id) = input["data"]["grantId"].as_str() else { return nothing() };
    let Some(g) = grants_where(db, &place, "g.id = $3", text(id)).await?.into_iter().next().filter(Grant::open) else { return nothing() };
    if input["data"]["ending"] == true {
        if g.subscription_id.is_some() || g.until <= ctx.now() {
            return nothing();
        }
        visits_event(&ctx, VISITS_ENDING, &g, &g.contact_id, g.count.map(|_| g.left), None, g.until - 60_000);
        return Ok(json!({ "ended": false }));
    }
    let sum = balance(&grants_of(db, &place, std::slice::from_ref(&g.contact_id)).await?, |other| other.until > ctx.now() && other.id != g.id);
    if sum.left > 0 || sum.unlimited {
        return nothing();
    }
    visits_event(&ctx, VISITS_ENDED, &g, &g.contact_id, g.count.map(|_| g.left), None, g.until);
    Ok(json!({ "ended": true }))
}

fn visits_event(ctx: &Ctx, type_: &str, last: &Grant, contact_id: &str, left: Option<i64>, booking_id: Option<&str>, start: i64) {
    let data = json!({
        "contactId": contact_id, "left": left, "offerId": last.offer_id, "subscriptionId": last.subscription_id, "orderId": last.order_id,
        "bookingId": booking_id, "start": iso(start),
    });
    event(ctx, type_, Some(("contact", contact_id)), data);
}

fn permission(action: RoleAction) -> Permission {
    Permission { module: MEMBERSHIPS, action }
}

pub const VISITS_APPLY: &str = "memberships.visits.apply";
const APPLIED_BY: [&str; 5] = ["calendars.bookings.create", "calendars.bookings.cancel", "calendars.bookings.reschedule", "calendars.bookings.update", "calendars.classes.cancel"];

pub fn tools() -> Vec<Tool> {
    let date = z::bounded_local_date;
    let list_tool = record_tool(Tool {
        name: "memberships.visits.list",
        title: "List visits left",
        description: "The visits people have left from their class packs and memberships, in the order they are used, and with history: true what granted, used, gave back, corrected and ended them, newest first. With class (a Calendar and a start) only the visits that can pay for that class count; covers then says which of its starts (a series' appointments, in time order) visits would pay for, with seats places in each. Without contactIds: everyone who was ever granted some. Those of a paused membership (status paused) wait until it resumes and count as none left. A Member reads their own.",
        input: z::object([
            ("contactIds", z::array(ID.clone()).max(200).optional()),
            ("class", json_param(z::object([("calendarId", ID.clone()), ("start", instant()), ("starts", z::array(instant()).max(200).optional()), ("seats", z::number().int().min(1).max(10_000).optional())])).optional()),
            ("history", z::boolean().optional()),
        ]),
        output: z::object([
            (
                "balances",
                z::array(z::object([
                    ("contactId", ID.clone()),
                    ("left", z::number().int()),
                    ("unlimited", z::boolean()),
                    ("until", date().nullable().describe("The last day, when they all end on the same one.")),
                    ("covers", z::array(z::boolean())),
                    (
                        "packs",
                        z::array(z::object([
                            ("id", ID.clone()),
                            ("name", z::string().nullable()),
                            ("count", z::number().int().nullable()),
                            ("left", z::number().int().nullable()),
                            ("from", date()),
                            ("until", date()),
                            ("calendarIds", z::array(ID.clone())),
                            ("status", z::string()),
                        ])),
                    ),
                ])),
            ),
            (
                "history",
                z::array(z::object([
                    ("id", ID.clone()),
                    ("contactId", ID.clone()),
                    ("packId", ID.clone()),
                    ("name", z::string().nullable()),
                    ("offerId", ID.clone().nullable()),
                    ("kind", z::enumeration(&["grant", "used", "back", "adjusted", "ended"])),
                    ("visits", z::number().int().nullable()),
                    ("until", date().nullable()),
                    ("bookingId", ID.clone().nullable()),
                    ("date", date().nullable().describe("Which appointment of a series, by its original date.")),
                    ("reason", z::string().nullable()),
                    ("by", z::object([("kind", z::string()), ("id", z::string())]).nullable()),
                    ("at", instant()),
                ])),
            ),
            ("sold", z::boolean().describe("Whether an Offer here grants visits.")),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        principals: [PRINCIPALS.as_slice(), &[PrincipalKind::Member, PrincipalKind::Visitor]].concat(),
        visitor: Some(VisitorEntry { token: Arc::new(|_| None), ..portal_visitor() }),
        copy: member_data(),
        includes: vec!["calendars.get"],
        examples: vec![json!({ "contactIds": [EXAMPLE_ID], "history": true }), json!({ "class": { "calendarId": EXAMPLE_ID, "start": "2027-03-01T18:00:00Z" } })],
        handler: handler(list),
        ..Tool::default()
    });
    let refund_tool = record_tool(Tool {
        name: "memberships.visits.refund-check",
        title: "See which visits a refund ends",
        description: "Before a refund (payments.refunds.create, with the same paymentId, items and amount): how many visits not used yet it would end. Naming items ends theirs; an amount alone ends them only where nothing else was sold; all the money back ends them all.",
        input: z::object([
            ("paymentId", ID.clone()),
            ("items", list_param(json_param(z::object([("lineId", ID.clone()), ("quantity", z::number().int().min(1))]))).optional()),
            ("amount", json_param(money()).optional()),
        ]),
        output: z::object([("visits", z::number().int()), ("unlimited", z::boolean())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        principals: PRINCIPALS.to_vec(),
        copy: member_data(),
        includes: vec!["payments.payments.get", "payments.orders.list", "payments.invoices.list"],
        examples: vec![json!({ "paymentId": EXAMPLE_ID, "items": [{ "lineId": EXAMPLE_ID, "quantity": 1 }] })],
        handler: handler(refund_check),
        ..Tool::default()
    });
    let packs_tool = record_tool(Tool {
        name: "memberships.visits.packs",
        title: "Where to use or buy a class pack",
        description: "For a Calendar's booking page: the Client Portal's address where a Member books it with a visit or buys a pack. Null when no Offer on sale grants visits for it, or the portal is off or unpublished. class: whether the Calendar is a class (more than one seat).",
        input: z::object([("calendarId", ID.clone()), ("class", z::boolean())]),
        output: z::object([("url", z::string().nullable())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        principals: [PRINCIPALS.as_slice(), &[PrincipalKind::Visitor]].concat(),
        visitor: Some(VisitorEntry {
            token: Arc::new(|input: &Value| input["calendarId"].as_str().map(|id| PublicToken { kind: "calendars.calendar".to_owned(), value: id.to_owned() })),
            may_call: vec!["brands.theme.get"],
            ..portal_visitor()
        }),
        includes: PORTAL_URL_CALLS.to_vec(),
        copy: member_data(),
        examples: vec![json!({ "calendarId": EXAMPLE_ID, "class": true })],
        handler: handler(packs),
        ..Tool::default()
    });
    let adjust_tool = record_tool(Tool {
        name: "memberships.visits.adjust",
        title: "Add or take back visits",
        description: "Adds visits to a Contact, or takes them back (a negative number), with a reason. Without packId they go to the pack that ends last, and come from the one that ends first, a paused membership's left out; until (the last day) makes new visits for every class with a price. People who move here with visits left come in with contacts.import.start, which adds them. It is logged, and undo puts them back.",
        input: z::object([
            ("contactId", ID.clone()),
            ("visits", z::number().int().min(-1000).max(1000)),
            ("reason", z::string().min(1).max(500)),
            ("packId", ID.clone().optional()),
            ("until", date().optional()),
        ]),
        output: z::object([("contactId", ID.clone()), ("left", z::number().int()), ("unlimited", z::boolean()), ("until", date().nullable())]),
        tables: vec!["membership_visits"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        copy: member_data(),
        examples: vec![
            json!({ "contactId": EXAMPLE_ID, "visits": 4, "until": "2035-06-30", "reason": "Four left at the old studio" }),
            json!({ "contactId": EXAMPLE_ID, "visits": 1, "reason": "The heating was off" }),
        ],
        handler: handler(adjust),
        ..Tool::default()
    });
    let bring_in_tool = record_tool(Tool {
        name: "memberships.visits.import",
        title: "Add the visits imported Contacts have left",
        description: "For contacts.import.start only: gives up to 1,000 Contacts the visits they have left on packs bought elsewhere, each until its last day. A pack with the name of an Offer is for that Offer's classes and, without a last day, lasts as long as it does from today; any other is for every class with a price and, without a last day, lasts until the one for all of them (until), which is refused when missing. given says, in the order asked, who got them: whoever has or had visits here gets none.",
        input: z::object([
            (
                "people",
                z::array(z::object([
                    ("contactId", ID.clone()),
                    ("packs", z::array(z::object([("visits", z::number().int().min(1).max(1000)), ("name", z::string().optional()), ("until", date().optional())])).min(1)),
                ]))
                .min(1)
                .max(1000),
            ),
            ("until", date().optional()),
            ("fileName", z::string().max(500)),
        ]),
        output: z::object([("given", z::array(z::boolean()))]),
        tables: vec!["membership_visits"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        nested_in: Some(vec!["contacts.import.start"]),
        copy: member_data(),
        examples: vec![json!({ "people": [{ "contactId": EXAMPLE_ID, "packs": [{ "visits": 6, "name": "10 classes", "until": "2035-06-30" }] }], "fileName": "members.csv" })],
        handler: handler(bring_in),
        ..Tool::default()
    });
    let bring_in_check_tool = record_tool(Tool {
        name: "memberships.visits.import-check",
        title: "Check the packs of imported visits",
        description: "For contacts.import.check only: whether each of these packs, by name, is an Offer here that says how long its visits last.",
        input: z::object([("names", z::array(z::string()).min(1).max(1000))]),
        output: z::object([("last", z::boolean())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::Edit),
        nested_in: Some(vec!["contacts.import.check"]),
        examples: vec![json!({ "names": ["10 classes"] })],
        handler: handler(bring_in_check),
        ..Tool::default()
    });
    let apply_tool = record_tool(Tool {
        name: VISITS_APPLY,
        title: "Use or give back a visit for a booking",
        description: "From inside calendars.bookings and calendars.classes only: takes the visits a class costs from the Contact who books it (unlimited first, then what ends first), gives them back when it is cancelled, or moves them with it. classes: the class, or a series' appointments (date: the original one of each), the earliest first. covered: those that visits pay for, by their place in classes.",
        input: z::object([
            ("do", z::enumeration(&["take", "move", "give-back"])),
            ("bookingId", ID.clone()),
            ("contactId", ID.clone()),
            ("calendarId", ID.clone()),
            (
                "classes",
                z::array(z::object([
                    ("date", date().nullable()),
                    ("start", instant()),
                    ("again", z::boolean().optional().describe("Another booking of theirs in this class is paid by a visit already.")),
                ]))
                .min(1)
                .max(200),
            ),
            ("seats", z::number().int().min(1).max(10_000)),
            ("class", z::boolean()),
            ("always", z::boolean().optional()),
        ]),
        output: z::object([("covered", z::array(z::number().int())), ("back", z::number().int()), ("left", z::number().int().nullable()), ("until", date().nullable())]),
        tables: vec!["membership_visits"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        principals: [PRINCIPALS.as_slice(), &[PrincipalKind::Member, PrincipalKind::Visitor, PrincipalKind::LiveAiAgent]].concat(),
        visitor: Some(VisitorEntry { token: Arc::new(|_| None), ..portal_visitor() }),
        nested_in: Some(APPLIED_BY.to_vec()),
        copy: member_data(),
        examples: vec![json!({ "do": "take", "bookingId": EXAMPLE_ID, "contactId": EXAMPLE_ID, "calendarId": EXAMPLE_ID, "classes": [{ "date": null, "start": "2027-03-01T18:00:00Z" }], "seats": 1, "class": true })],
        handler: handler(apply),
        ..Tool::default()
    });
    let renew_tool = record_tool(Tool {
        name: "memberships.visits.renew",
        title: "Grant a paid period's visits",
        description: "The platform's own job: once a subscription's next period is paid, or costs nothing, grants the visits its plan was sold with, once for each period. Once a plan is switched within a period, and any difference is paid, grants what the new plan gives in that period more than was given in it. A failed payment, a retry, a pause, a resume or a payment with money back grants nothing.",
        input: event_job_input(),
        output: z::object([("granted", z::number().int()), ("skipped", z::string().nullable())]),
        tables: vec!["membership_visits", "membership_entitlements"],
        action_class: ActionClass::Reversible,
        principals: vec![PrincipalKind::System],
        permission: permission(RoleAction::Edit),
        copy: member_data(),
        on_events: vec![SUBSCRIPTION_RENEWED, SUBSCRIPTION_SWITCHED, PAYMENT_SUCCEEDED],
        when_paused: Some(WhenPaused::Hold),
        platform_calls: vec![PAYMENT_READ, "payments.payments.get", "payments.invoices.list", "payments.orders.list"],
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": SUBSCRIPTION_RENEWED, "recordKind": "subscription", "recordId": EXAMPLE_ID })],
        handler: handler(renew),
        ..Tool::default()
    });
    let expire_tool = record_tool(Tool {
        name: EXPIRE_TOOL,
        title: "Say that visits end or ran out of time",
        description: "The platform's own job. When the last day of some visits is over, raises memberships.visits.ended if visits were left on them and their Contact has no others. A week before, raises memberships.visits.ending if some are left and no subscription renews them.",
        input: due_event(),
        output: z::object([("ended", z::boolean())]),
        tables: vec!["membership_visits"],
        action_class: ActionClass::Reversible,
        principals: vec![PrincipalKind::System],
        permission: permission(RoleAction::View),
        copy: member_data(),
        examples: vec![json!({
            "eventId": EXAMPLE_ID,
            "type": VISITS_DUE,
            "recordKind": "contact",
            "recordId": EXAMPLE_ID,
            "data": { "grantId": EXAMPLE_ID },
            "activityId": null,
            "occurredAt": "2026-11-09T09:00:00.000Z"
        })],
        handler: handler(expire),
        ..Tool::default()
    });
    vec![list_tool, refund_tool, packs_tool, adjust_tool, bring_in_tool, bring_in_check_tool, apply_tool, renew_tool, expire_tool]
}
