// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::context::{BusinessEventInput, CallResult, ChangeLine, Ctx, NestedCallOptions, Place as LinePlace};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::ids::new_id;
use madops_base::js::date_parse;
use madops_base::json::iso_ms;
use madops_base::record::state::{RecordUndoTarget, Restored, UndoItem};
use madops_base::record::{
    ACCOUNT_PLAN_LIMIT, EXAMPLE_ID, PLAN_ROOM_CHECK, PLAN_SEAT_ADD, PRINCIPALS, Place, RoomKind, STAFF_SEAT_PRICE, account_plan_limit, call_reach, db_of, forbidden, invalid,
    json_object, kept, lock_room, not_found, one, rows,
};
use madops_base::seams::copying::stable_id;
use madops_base::seams::engine::{DueEvent, EventAt, ScheduledEventInput, due_event, schedule_event, take_due};
use madops_base::shared::js::{civil_from_days, make_day};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Calls, Permission, RoleAction, SensitiveKind, Sensitivity, Spends, Tool, ToolScope, UndoRule, VisitorEntry, handler};
use madops_base::visibility::RecordVisibility;
use madops_base::words::right_in_words;
use madops_base::z::{self, Schema};
use madops_base::{Module, Platform};
use serde_json::{Map, Value, json};

use super::clients::features_of;
use crate::limits::{contacts_of, limits_in_force, own_contacts_message, own_users_message, plan_limits, plan_usage, seat_use, thousands};
use crate::plan_setup::plan_principal_id;
use crate::plan_store::{
    Made, PlanRow, PlanState, RestartMade, SUBSCRIPTION_KIND, SubscriptionRow, SubscriptionState, all_subscriptions, current_subscription, list_plans, load_plan, log_plan,
    log_subscription, plan_out, plan_state, sub_out, sub_state, subscribers_plan, subscription_restore, subscriptions_by_id, write_plan, write_subscription,
};
use crate::seat_renewal::{SEAT_RECOVERY_TABLE, clear_seat_renewal, pending_seat_renewal, record_seat_renewal_failure, retry_seat_renewal};
use crate::shapes::{account_tool, client, client_plan, defaults, feature_switch, id, interval, money, subscription};
use crate::store::{
    DAY_MS, LoadOptions, PAYMENT_ACCOUNTS, account_name, client_out, find_clients, load, load_client, log_client, raise_client_created, require_brand, require_selling_currency,
    state_of, write_client,
};
use crate::subscription_access::can_manage_client_subscription;
use crate::subscription_pages::{
    ChangeOptions, HeldSubscription, Page, ProviderRefs, SUBSCRIPTION_CHANGE, SUBSCRIPTION_END, SUBSCRIPTION_PAGE, SUBSCRIPTION_RESUME, Terms, change_at_provider, end_at_provider,
    no_page_to_pay, page_or_refuse, provider_page, provider_page_on, request_provider_terms, resume_at_provider,
};
use crate::subscription_restart::{is_pending_restart, keep_restart_quote, restart_history, restartable_ended_subscription};

pub const SEATS_RENEW_TOOL: &str = "client-plans.seats.renew";
pub const HANDOVER_PROVIDER_END: &str = "client-plans.handover.provider-end";
pub const SEATS_PLAN_TOOL: &str = "client-plans.seats.plan";
const SIGNUP_APPROVE: &str = "client-plans.signups.approve";
const SIGNUP_SET_UP: &str = "client-plans.signups.set-up";
const SNAPSHOT_READ: &str = "snapshots.get";
const PLAN_EVENTS: &str = "client-plans.provider-events.apply";
const SEATS_RENEW_DUE: &str = "client-plans.seats-renew-due";
const SEATS_RENEW_BEFORE_MS: i64 = 3_600_000;

pub const PERIOD_END_TOOL: &str = "client-plans.subscriptions.period-end";
pub const PERIOD_END_PLAN_TOOL: &str = "client-plans.subscriptions.period-end.plan";
pub const PERIOD_END_DUE: &str = "client-plans.subscription-period-end-due";
pub const TRIAL_GRACE_MS: i64 = 6 * 3_600_000;
pub const CANCEL_GRACE_MS: i64 = TRIAL_GRACE_MS;

pub fn js_round(x: f64) -> i64 {
    (x + 0.5).floor() as i64
}

pub fn amount(money: &Value) -> i64 {
    money.get("amountMicros").and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64))).unwrap_or(0)
}

pub fn currency_of(money: &Value) -> String {
    money.get("currency").and_then(Value::as_str).unwrap_or_default().to_owned()
}

pub fn with_amount(money: &Value, micros: i64) -> Value {
    let mut out = money.as_object().cloned().unwrap_or_default();
    out.insert("amountMicros".into(), json!(micros));
    Value::Object(out)
}

fn text<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Value::as_str)
}

fn at_sub(id: &str) -> NestedCallOptions {
    NestedCallOptions { sub_account_id: Some(id.to_owned()), ..NestedCallOptions::default() }
}

fn account_event(type_: &str, data: Value) -> BusinessEventInput {
    let mut e = BusinessEventInput::new(type_, json_object(&data));
    e.sub_account = LinePlace::Account;
    e
}

fn require_money(money: &Value, path: &str) -> Result<(), ToolError> {
    if amount(money) < 0 {
        return Err(invalid(&format!("{path}.amountMicros"), "A price cannot be negative."));
    }
    Ok(())
}

async fn plan_on_sale(ctx: &Ctx, id: &str) -> Result<PlanRow, Error> {
    if ctx.tenant.sub_account_id.is_some() {
        return Err(not_found().into());
    }
    let plan = load_plan(db_of(ctx)?, id, false).await?;
    if ctx.tenant.brand_id.as_ref().is_some_and(|b| *b != plan.brand_id) {
        return Err(not_found().into());
    }
    if ctx.tenant.principal.kind == PrincipalKind::Visitor && ctx.tenant.brand_id.is_none() {
        return Err(not_found().into());
    }
    let sale = one(db_of(ctx)?, "SELECT account_signup_on_sale($1) AS available", &[Param::from(id)]).await?;
    if sale.and_then(|r| r.bool("available")) != Some(true) {
        return Err(not_found().into());
    }
    Ok(plan)
}

pub struct BrandPayment {
    pub payment_account_id: Option<String>,
    pub app_host: String,
}

async fn brand_payment_account(ctx: &Ctx, brand_id: &str) -> Result<BrandPayment, Error> {
    let listed = ctx.tools().call("brands.list", json!({})).await?.into_result()?;
    let brand = listed.get("brands").and_then(Value::as_array).and_then(|b| b.iter().find(|b| b.get("id").and_then(Value::as_str) == Some(brand_id)).cloned());
    let Some(brand) = brand else { return Err(not_found().into()) };
    Ok(BrandPayment {
        payment_account_id: brand.get("paymentAccountId").and_then(Value::as_str).map(str::to_owned),
        app_host: brand.get("appHost").and_then(Value::as_str).unwrap_or_default().to_owned(),
    })
}

struct PageTerms<'a> {
    name: &'a str,
    price: &'a Value,
    interval: &'a str,
    setup_fee: Option<&'a Value>,
}

async fn assigned_page(ctx: &Ctx, plan: PageTerms<'_>, subscription_id: &str, payment_account_id: &str, coupon: Option<&Value>, app_host: &str, quantity: i64) -> Result<Option<String>, Error> {
    provider_page(
        ctx,
        &Page {
            payment_account_id: Some(payment_account_id.to_owned()),
            reference: json!({ "kind": "subscription", "id": subscription_id }),
            name: plan.name.to_owned(),
            price: plan.price.clone(),
            quantity,
            interval: plan.interval.to_owned(),
            trial_days: 0,
            setup_fee: plan.setup_fee.cloned(),
            first_charge_at: None,
            coupon: coupon.cloned(),
            email: None,
            return_url: format!("https://{app_host}/"),
            fixed_reference: false,
        },
    )
    .await
}

async fn require_snapshot_source(ctx: &Ctx, snapshot_id: &str) -> Result<(), Error> {
    let read = match ctx.tools().call(SNAPSHOT_READ, json!({ "id": snapshot_id })).await? {
        CallResult::Err(error) if error.code == ErrorCode::NotFound || error.code == ErrorCode::UnknownTool => {
            return Err(invalid("snapshotId", "There is no such Snapshot in this Account.").into());
        }
        CallResult::Err(error) => return Err(error.into()),
        CallResult::Ok { data, .. } => data,
    };
    let reach = call_reach(db_of(ctx)?).await?;
    let name = read.get("name").and_then(Value::as_str).unwrap_or_default();
    let versions = read.get("versions").and_then(Value::as_array).cloned().unwrap_or_default();
    if versions.iter().any(|v| v.get("fromSubAccountId").and_then(Value::as_str).is_some_and(|from| !reach.has(from))) {
        return Err(forbidden(
            format!("{name} was made from a Sub-account outside your reach, so you cannot put it on a plan."),
            Some("Ask someone who reaches that Sub-account, such as the Account's Owner."),
        )
        .into());
    }
    Ok(())
}

pub async fn keep_period_ends(ctx: &Ctx, db: &Db, id: &str, status: &str, current_period_end: Option<&str>, cancel_at: Option<&str>) -> Result<bool, Error> {
    let (kind, at, after) = match (status, current_period_end, cancel_at) {
        ("trialing", Some(end), _) => ("trial", end, TRIAL_GRACE_MS),
        ("cancelling", _, Some(at)) => ("cancel", at, CANCEL_GRACE_MS),
        _ => return Ok(false),
    };
    let mut data = Map::new();
    data.insert("kind".into(), json!(kind));
    data.insert("at".into(), json!(at));
    let when = ctx.now().max(date_parse(at).unwrap_or(0) + after);
    schedule_event(
        db,
        &ScheduledEventInput {
            record_kind: Some(SUBSCRIPTION_KIND.into()),
            record_id: Some(id.to_owned()),
            data: Some(data),
            now: Some(ctx.now()),
            tool: Some(PERIOD_END_TOOL.into()),
            ..ScheduledEventInput::new(format!("client-plans.{kind}-end:{id}"), PERIOD_END_DUE, EventAt::Text(iso_ms(when)))
        },
    )
    .await?;
    Ok(true)
}

pub async fn keep_seats_renew(ctx: &Ctx, db: &Db, per_seat: bool, id: &str, current_period_end: Option<&str>) -> Result<(), Error> {
    let Some(end) = current_period_end.filter(|_| per_seat) else { return Ok(()) };
    let at = ctx.now().max(date_parse(end).unwrap_or(0) - SEATS_RENEW_BEFORE_MS);
    let mut data = Map::new();
    data.insert("periodEnd".into(), json!(end));
    schedule_event(
        db,
        &ScheduledEventInput {
            record_kind: Some(SUBSCRIPTION_KIND.into()),
            record_id: Some(id.to_owned()),
            data: Some(data),
            now: Some(ctx.now()),
            tool: Some(SEATS_RENEW_TOOL.into()),
            ..ScheduledEventInput::new(format!("client-plans.seats-renew:{id}"), SEATS_RENEW_DUE, EventAt::Text(iso_ms(at)))
        },
    )
    .await
}

pub fn seats_charged(per_seat: bool, seats: Option<i64>, users: i64) -> i64 {
    if per_seat { 1.max(seats.unwrap_or(0)).max(users) } else { 1 }
}

pub fn discounted(price: &Value, coupon: Option<&Value>) -> Value {
    let Some(coupon) = coupon else { return price.clone() };
    if let Some(pct) = coupon.get("percentOff").and_then(Value::as_f64) {
        return with_amount(price, js_round((amount(price) as f64 * (100.0 - pct)) / 100.0));
    }
    if let Some(off) = coupon.get("amountOff").filter(|v| !v.is_null()) {
        if currency_of(off) == currency_of(price) {
            return with_amount(price, 0.max(amount(price) - amount(off)));
        }
    }
    price.clone()
}

fn subscription_coupon(base: &Value, coupon: Option<&Value>) -> Option<Value> {
    let coupon = coupon?;
    Some(json!({
        "code": coupon.get("code").cloned().unwrap_or(Value::Null),
        "monthsLeft": coupon.get("months").cloned().unwrap_or(Value::Null),
        "prices": { "base": base, "discounted": discounted(base, Some(coupon)), "offer": coupon },
    }))
}

fn recurring_amounts(unit_price: &Value, quantity: i64, coupon: Option<&Value>) -> (Value, Value) {
    let regular = with_amount(unit_price, amount(unit_price) * quantity);
    let recurring = discounted(&regular, coupon);
    (regular, recurring)
}

fn months_left(coupon: &Value) -> Option<f64> {
    coupon.get("monthsLeft").and_then(Value::as_f64)
}

fn prices_of(coupon: &Value) -> Option<&Value> {
    coupon.get("prices").filter(|p| madops_base::js::truthy(p))
}

fn business_recurring_total(sub: &SubscriptionState, quantity: i64, gross: Option<&Value>) -> Option<Value> {
    let Some(coupon) = &sub.coupon else { return Some(recurring_amounts(sub.charged_price(), quantity, None).0) };
    if months_left(coupon) == Some(0.0) {
        return gross.map(|g| recurring_amounts(g, quantity, None).0);
    }
    if let (Some(gross), Some(offer)) = (gross, prices_of(coupon).and_then(|p| p.get("offer")).filter(|o| madops_base::js::truthy(o))) {
        return Some(recurring_amounts(gross, quantity, Some(offer)).1);
    }
    if quantity == 1 && sub.override_price.is_none() { Some(sub.price.clone()) } else { None }
}

fn before_coupon(sub: &SubscriptionState) -> Result<Value, ToolError> {
    let Some(coupon) = &sub.coupon else { return Ok(sub.price.clone()) };
    if let Some(prices) = prices_of(coupon) {
        return Ok(prices.get("base").cloned().unwrap_or(Value::Null));
    }
    Err(invalid("price", "The original price for this coupon could not be verified. Check the subscription at the payment provider and set an explicit renewal price."))
}

pub fn coupon_after_paid_period(plan_interval: &str, price: &Value, coupon: Option<&Value>) -> (Value, Option<Value>) {
    let Some(c) = coupon else { return (price.clone(), None) };
    let Some(left) = months_left(c).filter(|m| *m > 0.0) else { return (price.clone(), Some(c.clone())) };
    let left = (left - if plan_interval == "year" { 12.0 } else { 1.0 }).max(0.0);
    let next_price = match prices_of(c) {
        Some(prices) if left == 0.0 => prices.get("base").cloned().unwrap_or(Value::Null),
        _ => price.clone(),
    };
    let mut next = c.as_object().cloned().unwrap_or_default();
    next.insert("monthsLeft".into(), json!(left as i64));
    (next_price, Some(Value::Object(next)))
}

pub fn expired_coupon_attention(ctx: &Ctx, id: &str, sub: &SubscriptionState, client_name: &str) {
    let Some(coupon) = &sub.coupon else { return };
    if prices_of(coupon).is_some() || months_left(coupon) != Some(0.0) || sub.override_price.is_some() {
        return;
    }
    ctx.activity.event(account_event(
        "client-plans.provider-not-changed",
        json!({
            "subscriptionId": id,
            "attention": {
                "key": format!("client-plans:coupon-price:{id}"),
                "kind": "client-plans",
                "title": format!("Check the renewal price for {client_name}'s expired coupon"),
                "detail": "Its original price could not be confirmed. Check the subscription at the payment provider.",
                "about": { "kind": "plan-subscription", "id": id },
                "fix": { "label": "Review the renewal price", "tool": null, "input": null, "url": format!("/agency/clients/{}?tab=plan", sub.sub_account_id) },
                "right": { "module": "client-plans", "action": "edit" },
            },
        }),
    ));
}

#[derive(Clone, Debug)]
pub struct ProviderTerms {
    pub name: String,
    pub price: Value,
    pub quantity: i64,
    pub interval: String,
}

impl ProviderTerms {
    pub fn from(&self, from: &'static str) -> Terms {
        Terms { name: self.name.clone(), price: self.price.clone(), quantity: self.quantity, interval: self.interval.clone(), from }
    }
}

pub async fn provider_terms(db: &Db, plan: &PlanRow, sub: &SubscriptionState) -> Result<ProviderTerms, Error> {
    let users = if plan.per_seat { users_of(db, &sub.sub_account_id).await? } else { 0 };
    let price = match &sub.override_price {
        Some(p) => p.clone(),
        None => before_coupon(sub)?,
    };
    Ok(ProviderTerms { name: plan.name.clone(), price, quantity: seats_charged(plan.per_seat, sub.seats_at_renewal.or(sub.seats), users), interval: plan.interval.clone() })
}

pub async fn provider_references(db: &Db, id: &str, sub_account_id: &str, payment_account_id: &str) -> Result<ProviderRefs, Error> {
    let kept_row = one(
        db,
        "SELECT signup_checkout_id, provider_subscription_id, provider_subscription_account_id FROM plan_subscriptions WHERE account_id = tenancy.account_id() AND sub_account_id = $1 AND id = $2",
        &[Param::from(sub_account_id), Param::from(id)],
    )
    .await?;
    let mut references = vec![json!({ "kind": "subscription", "id": id })];
    if let Some(checkout) = kept_row.as_ref().and_then(|r| r.str("signup_checkout_id")).filter(|s| !s.is_empty()) {
        references.push(json!({ "kind": "checkout", "id": checkout }));
    }
    let provider_subscription_id = match &kept_row {
        Some(r) if r.str("provider_subscription_account_id").as_deref() == Some(payment_account_id) => r.str("provider_subscription_id"),
        _ => None,
    };
    Ok(ProviderRefs { references, provider_subscription_id })
}

async fn refs_of(db: &Db, sub: &SubscriptionRow) -> Result<ProviderRefs, Error> {
    provider_references(db, &sub.id, &sub.sub_account_id, &sub.payment_account_id).await
}

const HELD: [&str; 4] = ["trialing", "active", "past-due", "cancelling"];

pub fn held_plan(id: &str, status: &str, client_name: &str) -> Option<HeldSubscription> {
    HELD.contains(&status).then(|| HeldSubscription { kind: "plan-subscription", id: id.to_owned(), sub_account_id: None, name: format!("{client_name}'s Client plan") })
}

async fn restore_provider_seats(ctx: &Ctx, sub: &SubscriptionRow, seats: Option<i64>, seats_at_renewal: Option<i64>) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let plan = subscribers_plan(db, &sub.client_plan_id, false).await?;
    if !plan.per_seat {
        return Ok(());
    }
    let next = provider_terms(db, &plan, &sub.state).await?;
    let previous = provider_terms(db, &plan, &SubscriptionState { seats, seats_at_renewal, ..sub.state.clone() }).await?;
    if previous.quantity == next.quantity {
        return Ok(());
    }
    let paid_seats_changed = seats != sub.seats;
    let client = load_client(db, &sub.sub_account_id, LoadOptions { lock: false, trash: true }).await?;
    let refs = refs_of(db, sub).await?;
    change_at_provider(
        ctx,
        Some(&sub.payment_account_id),
        &refs,
        &next.from(if paid_seats_changed { "next-charge" } else { "renewal" }),
        ChangeOptions {
            charges: paid_seats_changed.then(|| charged_for(&previous, &next, period_left(&sub.status, sub.current_period_end.as_deref(), &plan.interval, ctx.now()))),
            require_ready_seller: true,
            held: held_plan(&sub.id, &sub.status, &client.name),
        },
    )
    .await?;
    Ok(())
}

fn same_override(first: Option<&Value>, second: Option<&Value>) -> bool {
    let a = |m: Option<&Value>| m.and_then(|m| m.get("amountMicros")).and_then(Value::as_f64);
    let c = |m: Option<&Value>| m.and_then(|m| m.get("currency")).cloned();
    a(first) == a(second) && c(first) == c(second)
}

async fn set_override_at_renewal(ctx: &Ctx, id: &str, sub: &SubscriptionState, client_name: &str) -> Result<(), Error> {
    if sub.status == "awaiting-payment" {
        return Ok(());
    }
    let db = db_of(ctx)?;
    let plan = subscribers_plan(db, &sub.client_plan_id, false).await?;
    let refs = provider_references(db, id, &sub.sub_account_id, &sub.payment_account_id).await?;
    let terms = provider_terms(db, &plan, sub).await?;
    let changed = change_at_provider(
        ctx,
        Some(&sub.payment_account_id),
        &refs,
        &terms.from("renewal"),
        ChangeOptions { held: held_plan(id, &sub.status, client_name), require_ready_seller: true, ..ChangeOptions::default() },
    )
    .await?;
    if changed == Some(true) && sub.override_price.is_some() && sub.coupon.as_ref().is_some_and(|c| months_left(c) == Some(0.0) && prices_of(c).is_none()) {
        ctx.activity.event(account_event("client-plans.renewal-price-confirmed", json!({ "subscriptionId": id, "attentionResolved": format!("client-plans:coupon-price:{id}") })));
    }
    Ok(())
}

pub struct PlanSubscriptionUndo;

#[async_trait]
impl RecordUndoTarget for PlanSubscriptionUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        crate::plan_store::SubscriptionUndo.account()
    }

    fn includes(&self) -> Vec<String> {
        vec![SUBSCRIPTION_END.to_owned(), SUBSCRIPTION_RESUME.to_owned(), SUBSCRIPTION_CHANGE.to_owned()]
    }

    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        crate::plan_store::SubscriptionUndo.lock_version(db, place, id).await
    }

    async fn describe(&self, db: &Db, place: &Place, id: &str, visibility: &RecordVisibility) -> Result<Option<String>, Error> {
        crate::plan_store::SubscriptionUndo.describe(db, place, id, visibility).await
    }

    async fn may_undo(&self, ctx: &Ctx, _place: &Place, id: &str) -> Result<(), Error> {
        let found = subscriptions_by_id(db_of(ctx)?, &[id.to_owned()]).await?;
        let Some(sub) = found.first() else { return Ok(()) };
        let over = sub.status == "cancelling" && sub.cancel_at.as_deref().and_then(date_parse).is_some_and(|at| at <= ctx.now());
        if sub.status == "ended" || over {
            return Err(invalid("entryId", "This Client plan subscription has ended, so the change cannot be undone; assign the plan again instead.").into());
        }
        Ok(())
    }

    async fn restore(&self, db: &Db, _place: &Place, id: &str, state: &Value, was: Option<&Value>, ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let field = |v: Option<&Value>, key: &str| v.filter(|v| !v.is_null()).and_then(|v| v.get(key)).cloned().unwrap_or(Value::Null);
        let changes_standing = state.is_null() || field(Some(state), "status") != field(was, "status") || field(Some(state), "cancelAt") != field(was, "cancelAt");
        if changes_standing {
            let allowed = match ctx {
                Some(ctx) => can_manage_client_subscription(ctx, db, Some(id)).await?,
                None => false,
            };
            if !allowed {
                return Err(forbidden("Only an authorized manager of this Client plan can undo a change to it.", None).into());
            }
        }
        subscription_restore(db, id, state).await
    }

    async fn after_undo(&self, ctx: &Ctx, _place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        let db = db_of(ctx)?;
        for item in items {
            let Some(previous) = item.was.as_ref().filter(|w| !w.is_null()) else { continue };
            let found = subscriptions_by_id(db, std::slice::from_ref(&item.record_id)).await?;
            let Some(sub) = found.into_iter().next() else { continue };
            if HELD.contains(&sub.status.as_str()) {
                let seats = previous.get("seats");
                let at_renewal = previous.get("seatsAtRenewal");
                let override_before = previous.get("overridePrice");
                match (seats, at_renewal) {
                    (Some(seats), Some(at_renewal)) if *seats != json!(sub.seats) || *at_renewal != json!(sub.seats_at_renewal) => {
                        restore_provider_seats(ctx, &sub, seats.as_i64(), at_renewal.as_i64()).await?;
                    }
                    _ => {
                        if override_before.is_some_and(|before| !same_override(Some(before).filter(|v| !v.is_null()), sub.override_price.as_ref())) {
                            let client = load_client(db, &sub.sub_account_id, LoadOptions { lock: false, trash: true }).await?;
                            set_override_at_renewal(ctx, &sub.id, &sub.state, &client.name).await?;
                        }
                    }
                }
            }
            let previous_status = previous.get("status").and_then(Value::as_str);
            if previous_status == Some("awaiting-payment") {
                if sub.status == "ended" {
                    end_at_provider(ctx, Some(&sub.payment_account_id), &refs_of(db, &sub).await?, false).await?;
                }
                continue;
            }
            if previous_status != Some("cancelling") || sub.status == "cancelling" || sub.status == "ended" {
                continue;
            }
            let resumed = resume_at_provider(ctx, Some(&sub.payment_account_id), &refs_of(db, &sub).await?).await?;
            if resumed == Some(false) {
                return Err(invalid("entryId", "The payment provider no longer runs this subscription, so its cancel cannot be taken back; assign the plan again instead.").into());
            }
        }
        Ok(())
    }
}

const SIGNUP_WINDOW_SECONDS: i64 = 3600;
const SIGNUPS_PER_ADDRESS: i64 = 20;
const SIGNUPS_PER_BRAND: i64 = 500;

async fn signup_allowed(db: &Db, brand_id: &str, opened_from: Option<&str>) -> Result<(), Error> {
    let counted = one(
        db,
        "SELECT count(*) AS brand,
            count(*) FILTER (WHERE $2::text IS NOT NULL AND s.opened_from = $2) AS address,
            min(s.created_at) FILTER (WHERE $2::text IS NULL OR s.opened_from = $2) AS oldest, now() AS now
       FROM plan_signups s JOIN client_plans p ON p.account_id = s.account_id AND p.id = s.client_plan_id
      WHERE s.account_id = tenancy.account_id() AND p.brand_id = $1 AND s.created_at > now() - make_interval(secs => $3)",
        &[Param::from(brand_id), Param::from(opened_from.map(str::to_owned)), Param::from(SIGNUP_WINDOW_SECONDS)],
    )
    .await?;
    let count = |key: &str| counted.as_ref().and_then(|r| r.i64(key)).unwrap_or(0);
    let over_brand = count("brand") >= SIGNUPS_PER_BRAND;
    let over_address = opened_from.is_some() && count("address") >= SIGNUPS_PER_ADDRESS;
    if !over_brand && !over_address {
        return Ok(());
    }
    let now = counted.as_ref().and_then(|r| r.ms("now")).unwrap_or(0);
    let oldest = counted.as_ref().and_then(|r| r.ms("oldest")).unwrap_or(now);
    let retry = 1.max(((oldest + SIGNUP_WINDOW_SECONDS * 1000 - now) as f64 / 1000.0).ceil() as i64);
    let mut error = ToolError::new(ErrorCode::QuotaExceeded, format!("Too many sign-ups at once; try again in {retry} seconds."));
    error.retry_after_seconds = Some(retry as u64);
    Err(error.into())
}

#[derive(Clone, Debug)]
pub struct SignupRow {
    pub checkout_terms: Option<Value>,
    pub id: String,
    pub client_plan_id: String,
    pub business_name: String,
    pub email: String,
    pub coupon_code: Option<String>,
    pub checkout_id: String,
    pub payment_account_id: Option<String>,
    pub paid_at: Option<String>,
    pub sub_account_id: Option<String>,
    pub set_up_at: Option<String>,
}

const SIGNUP_COLUMNS: &str = "id, client_plan_id, business_name, email, coupon_code, checkout_terms, checkout_id, payment_account_id, paid_at, sub_account_id, set_up_at";

fn to_signup(r: &madops_base::db::Row) -> SignupRow {
    let terms = r.value("checkout_terms");
    SignupRow {
        checkout_terms: (!terms.is_null()).then_some(terms),
        id: r.string("id"),
        client_plan_id: r.string("client_plan_id"),
        business_name: r.string("business_name"),
        email: r.string("email"),
        coupon_code: r.str("coupon_code"),
        checkout_id: r.string("checkout_id"),
        payment_account_id: r.str("payment_account_id"),
        paid_at: r.str("paid_at"),
        sub_account_id: r.str("sub_account_id"),
        set_up_at: r.str("set_up_at"),
    }
}

pub async fn locked_signup(db: &Db, by_id: bool, value: &str) -> Result<Option<SignupRow>, Error> {
    let filter = if by_id { "id = $1::uuid" } else { "checkout_id = $1" };
    Ok(one(db, &format!("SELECT {SIGNUP_COLUMNS}\n       FROM plan_signups WHERE account_id = tenancy.account_id() AND {filter} FOR UPDATE"), &[Param::from(value)])
        .await?
        .as_ref()
        .map(to_signup))
}

fn first_period_end(interval: &str, now: i64) -> String {
    if interval != "year" {
        return iso_ms(now + 30 * DAY_MS);
    }
    let days = now.div_euclid(DAY_MS);
    let time = now.rem_euclid(DAY_MS);
    let (year, month, day) = civil_from_days(days);
    iso_ms(make_day(year + 1, month - 1, day) * DAY_MS + time)
}

fn with_terms(plan: &PlanRow, terms: Option<&Value>) -> PlanRow {
    let mut out = plan.clone();
    let Some(terms) = terms.and_then(Value::as_object) else { return out };
    if let Some(v) = terms.get("name") {
        out.state.name = v.as_str().unwrap_or_default().to_owned();
    }
    if let Some(v) = terms.get("price") {
        out.state.price = v.clone();
    }
    if let Some(v) = terms.get("interval") {
        out.state.interval = v.as_str().unwrap_or_default().to_owned();
    }
    if let Some(v) = terms.get("perSeat") {
        out.state.per_seat = v.as_bool().unwrap_or(false);
    }
    if let Some(v) = terms.get("seats") {
        out.state.seats = v.as_i64();
    }
    if let Some(v) = terms.get("trialDays") {
        out.state.trial_days = v.as_i64().unwrap_or(0);
    }
    if let Some(v) = terms.get("setupFee") {
        out.state.setup_fee = (!v.is_null()).then(|| v.clone());
    }
    if let Some(v) = terms.get("coupons") {
        out.state.coupons = v.clone();
    }
    out
}

fn coupons(plan: &PlanState) -> Vec<Value> {
    plan.coupons.as_array().cloned().unwrap_or_default()
}

fn coupon_code(c: &Value) -> &str {
    c.get("code").and_then(Value::as_str).unwrap_or_default()
}

pub async fn complete_signup(ctx: &Ctx, signup: &SignupRow, set_up: bool) -> Result<(Value, String), Error> {
    let db = db_of(ctx)?;
    let current_plan = subscribers_plan(db, &signup.client_plan_id, false).await?;
    let plan = with_terms(&current_plan, signup.checkout_terms.as_ref());
    let Some(payment_account_id) = &signup.payment_account_id else { return Err(invalid("signupId", "This sign-up has no Payment account.").into()) };
    let made = new_id();
    let terms = signup.checkout_terms.as_ref().map_or(Param::Null, |t| Param::from(madops_base::json::stringify(t)));
    if let Err(error) = db.query("SELECT account_create_signup_sub_account($1, $2, $3::jsonb)", &[Param::from(signup.id.as_str()), Param::from(made.as_str()), terms]).await {
        if error.constraint() == Some("paid_signup_workspace_capacity") {
            return Err(invalid("signupId", error.message().to_owned()).into());
        }
        return Err(error.into());
    }
    let row = load(db, &made).await?;
    log_client(ctx, &made, None, (Some(&state_of(&row)), row.version), false);
    raise_client_created(ctx, &made);
    let client = client_out(&row);
    let found = signup.coupon_code.as_ref().and_then(|code| coupons(&plan).into_iter().find(|c| coupon_code(c) == code));
    let id = new_id();
    let trial = plan.trial_days > 0;
    let mut state = SubscriptionState {
        sub_account_id: row.id.clone(),
        client_plan_id: plan.id.clone(),
        status: if trial { "trialing" } else { "active" }.to_owned(),
        price: discounted(&plan.price, found.as_ref()),
        override_price: None,
        seats: plan.seats,
        seats_at_renewal: None,
        payment_account_id: payment_account_id.clone(),
        current_period_end: Some(if trial { iso_ms(ctx.now() + plan.trial_days * DAY_MS) } else { first_period_end(&plan.interval, ctx.now()) }),
        cancel_at: None,
        coupon: match &found {
            Some(c) if signup.checkout_terms.is_none() => Some(json!({ "code": coupon_code(c), "monthsLeft": c.get("months").cloned().unwrap_or(Value::Null), "prices": null })),
            _ => subscription_coupon(&plan.price, found.as_ref()),
        },
    };
    if plan.trial_days == 0 {
        let (price, coupon) = coupon_after_paid_period(&plan.interval, &state.price, state.coupon.as_ref());
        state.price = price;
        state.coupon = coupon;
    }
    let version = write_subscription(db, &id, &state, Some(&Made { signup_checkout_id: Some(signup.checkout_id.clone()), restart: None })).await?;
    log_subscription(ctx, &id, None, (&state, version));
    expired_coupon_attention(ctx, &id, &state, &row.name);
    db.query("SELECT account_record_signup_payment($1)", &[Param::from(signup.id.as_str())]).await?;
    if plan.per_seat {
        ctx.tools().call_with(SEATS_PLAN_TOOL, json!({ "subscriptionId": id }), at_sub(&row.id)).await?;
    }
    if state.status == "trialing" {
        ctx.tools().call_with(PERIOD_END_PLAN_TOOL, json!({ "subscriptionId": id }), at_sub(&row.id)).await?;
    }
    if set_up {
        let missing = set_up_signup(ctx, signup, plan.snapshot_id.as_deref(), &row.id).await?;
        if let Some(first) = missing.into_iter().next() {
            return Err(first.into());
        }
    }
    let mut client = client;
    if let Value::Object(map) = &mut client {
        map.insert("clientPlanId".into(), json!(plan.id));
    }
    Ok((client, id))
}

async fn set_up_signup(ctx: &Ctx, signup: &SignupRow, snapshot_id: Option<&str>, sub_account_id: &str) -> Result<Vec<ToolError>, Error> {
    let mut refused = Vec::new();
    if let Some(snapshot) = snapshot_id.filter(|s| !s.is_empty()) {
        if let CallResult::Err(error) = ctx.tools().call("snapshots.apply", json!({ "id": snapshot, "subAccountIds": [sub_account_id] })).await? {
            refused.push(error);
        }
    }
    match ctx.tools().call_with("users.invite", json!({ "email": signup.email, "role": { "builtIn": "admin" } }), at_sub(sub_account_id)).await? {
        CallResult::Ok { data, .. } => {
            let parsed = z::object([("id", id())]).parse(&data).map_err(|_| Error::other("users.invite answered without an invitation id"))?;
            let invitation = parsed.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
            db_of(ctx)?.query("SELECT account_bind_purchaser_invitation($1, $2)", &[Param::from(signup.id.as_str()), Param::from(invitation)]).await?;
        }
        CallResult::Err(error) => refused.push(error),
    }
    Ok(refused)
}

fn signup_attention_key(signup_id: &str) -> String {
    format!("client-plans:signup:{signup_id}")
}

fn signup_attention(signup: &SignupRow, plan_name: &str, detail: &str, retry: bool) -> Value {
    json!({
        "key": signup_attention_key(&signup.id),
        "kind": "client-plans",
        "title": format!("{}'s paid sign-up to '{plan_name}' is not set up", signup.business_name),
        "detail": detail,
        "about": { "kind": "plan-signup", "id": signup.id },
        "fix": if retry {
            json!({ "label": "Set it up again", "tool": "client-plans.signups.retry", "input": { "signupId": signup.id }, "url": null })
        } else {
            json!({ "label": "Open the plan", "tool": null, "input": null, "url": null })
        },
        "right": { "module": "client-plans", "action": "edit" },
    })
}

pub fn signup_approval_attention(signup: &SignupRow, plan_name: &str) -> Value {
    json!({
        "key": signup_attention_key(&signup.id),
        "kind": "client-plans",
        "title": format!("{}'s paid sign-up to '{plan_name}' waits for your approval", signup.business_name),
        "detail": format!("Approving it makes {}'s Sub-account on '{plan_name}', loads the plan's Snapshot and invites {} as its Admin.", signup.business_name, signup.email),
        "about": { "kind": "plan-signup", "id": signup.id },
        "fix": { "label": "Approve", "tool": SIGNUP_APPROVE, "input": { "signupId": signup.id }, "url": null },
        "right": { "module": "client-plans", "action": "edit" },
    })
}

fn queue_set_up(ctx: &Ctx, signup: &SignupRow) {
    ctx.activity.event(account_event("client-plans.signup.retried", json!({ "signupId": signup.id, "clientPlanId": signup.client_plan_id, "setUp": true })));
}

async fn waiting_signups(db: &Db, plan_id: &str) -> Result<Vec<SignupRow>, Error> {
    Ok(rows(
        db,
        &format!(
            "SELECT {SIGNUP_COLUMNS}\n       FROM plan_signups WHERE account_id = tenancy.account_id() AND client_plan_id = $1 AND paid_at IS NOT NULL AND set_up_at IS NULL ORDER BY created_at LIMIT 100"
        ),
        &[Param::from(plan_id)],
    )
    .await?
    .iter()
    .map(to_signup)
    .collect())
}

pub fn monthly_micros(price: &Value, interval: &str) -> i64 {
    if interval == "year" { js_round(amount(price) as f64 / 12.0) } else { amount(price) }
}

pub fn period_left(status: &str, current_period_end: Option<&str>, interval: &str, now: i64) -> Option<f64> {
    if status == "trialing" {
        return None;
    }
    let end = current_period_end.and_then(date_parse).unwrap_or(now);
    let days = if interval == "year" { 365 } else { 30 };
    Some(((end - now) as f64 / (days * DAY_MS) as f64).clamp(0.0, 1.0))
}

pub fn charged_for(was: &ProviderTerms, now: &ProviderTerms, left: Option<f64>) -> Value {
    let currency = currency_of(&now.price);
    let Some(left) = left else { return json!({ "amountMicros": 0, "currency": currency }) };
    let each = |t: &ProviderTerms| (amount(&t.price) * t.quantity) as f64;
    let owed = if was.interval == now.interval { (each(now) - each(was)) * left } else { each(now) - each(was) * left };
    json!({ "amountMicros": 0.max(js_round(owed)), "currency": currency })
}

struct OneMore {
    holders: i64,
    paid: i64,
    seats: i64,
    adds: bool,
}

async fn seats_with_one_more(db: &Db, per_seat: bool, sub_account_id: &str, seats: Option<i64>) -> Result<OneMore, Error> {
    let used = seat_use(db, sub_account_id).await?;
    let holders = used.users + used.waiting + 1;
    let paid = seats_charged(per_seat, seats, 0);
    Ok(OneMore { holders, paid, seats: paid.max(holders), adds: holders > paid })
}

async fn extra_seat_price(db: &Db, plan: Option<&PlanRow>, current: Option<&SubscriptionRow>) -> Result<Option<Value>, Error> {
    let (Some(current), Some(plan)) = (current, plan) else { return Ok(None) };
    if !plan.per_seat || current.status == "ended" || current.status == "awaiting-payment" {
        return Ok(None);
    }
    if !seats_with_one_more(db, plan.per_seat, &current.sub_account_id, current.seats).await?.adds {
        return Ok(None);
    }
    Ok(Some(json!({ "price": current.charged_price(), "interval": plan.interval })))
}

fn renewal_holders(users: i64, waiting: i64) -> i64 {
    1.max(users + waiting)
}

async fn users_of(db: &Db, sub_account_id: &str) -> Result<i64, Error> {
    Ok(seat_use(db, sub_account_id).await?.users)
}

fn sub_row(id: &str, version: i64, state: &SubscriptionState) -> SubscriptionRow {
    SubscriptionRow { id: id.to_owned(), version, state: state.clone() }
}

fn permission(module: &'static str, action: RoleAction) -> Permission {
    Permission { module, action }
}

fn sub_field(key: &str) -> Schema {
    subscription().field(key).cloned().unwrap_or_else(z::unknown)
}

fn plan_limits_input() -> Schema {
    z::object([("contacts", z::number().int().min(1).optional())]).optional()
}

fn no_token() -> Arc<dyn Fn(&Value) -> Option<madops_base::tool::PublicToken> + Send + Sync> {
    Arc::new(|_| None)
}

fn visitor(may_call: Vec<&'static str>) -> VisitorEntry {
    VisitorEntry {
        turnstile: false,
        token: no_token(),
        host: true,
        portal_host: false,
        form_on: None,
        may_call,
        own_object: false,
        proves: None,
        allowed_hosts: None,
    }
}

fn find_coupon(plan: &PlanState, code: &str) -> Option<Value> {
    let wanted = code.to_lowercase();
    coupons(plan).into_iter().find(|c| coupon_code(c).to_lowercase() == wanted)
}

fn kept_sub(sub: &SubscriptionRow) -> Value {
    sub_out(sub)
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let brand_id = text(&input, "brandId").unwrap_or_default().to_owned();
    require_brand(&ctx, &brand_id, "brandId").await?;
    let price = input.get("price").cloned().unwrap_or(Value::Null);
    require_money(&price, "price")?;
    require_selling_currency(&ctx, &brand_id, &currency_of(&price), "price.currency").await?;
    let setup_fee = input.get("setupFee").cloned();
    if let Some(fee) = &setup_fee {
        require_money(fee, "setupFee")?;
        require_selling_currency(&ctx, &brand_id, &currency_of(fee), "setupFee.currency").await?;
    }
    if let Some(snapshot) = text(&input, "snapshotId") {
        require_snapshot_source(&ctx, snapshot).await?;
    }
    let id = new_id();
    let state = PlanState {
        brand_id,
        name: text(&input, "name").unwrap_or_default().to_owned(),
        price,
        interval: text(&input, "interval").unwrap_or_default().to_owned(),
        setup_fee,
        trial_days: input.get("trialDays").and_then(Value::as_i64).unwrap_or(0),
        per_seat: input.get("perSeat").and_then(Value::as_bool).unwrap_or(false),
        seats: input.get("seats").and_then(Value::as_i64),
        contacts_limit: input.get("limits").and_then(|l| l.get("contacts")).and_then(Value::as_i64),
        modules: super::texts(&input, "modules"),
        snapshot_id: text(&input, "snapshotId").map(str::to_owned),
        approve_signups: input.get("approveSignups").and_then(Value::as_bool).unwrap_or(false),
        coupons: json!([]),
    };
    let version = write_plan(db, &id, &state).await?;
    db.query("SELECT account_plan_set_up($1)", &[Param::from(id.as_str())]).await?;
    log_plan(&ctx, &id, None, (&state, version));
    Ok(plan_out(&load_plan(db, &id, false).await?))
}

fn create_tool() -> Tool {
    account_tool(Tool {
        name: "client-plans.create",
        for_agencies: true,
        title: "Build a Client plan",
        description: "A plan a Brand sells its Sub-accounts: a price per month or year (per seat when perSeat), a setup fee, a trial, seats, a Contacts limit, the modules switched on, a Snapshot applied at sign-up (made from Sub-accounts you reach), and whether sign-ups wait for the Account's approval.",
        input: z::object([
            ("brandId", id()),
            ("name", z::string().trim().min(1)),
            ("price", money()),
            ("interval", interval()),
            ("setupFee", money().optional()),
            ("trialDays", z::number().int().min(0).optional()),
            ("perSeat", z::boolean().optional()),
            ("seats", z::number().int().min(1).optional()),
            ("limits", plan_limits_input()),
            ("modules", z::array(z::string()).optional()),
            ("snapshotId", id().optional()),
            ("approveSignups", z::boolean().optional()),
        ]),
        output: client_plan(),
        tables: vec!["client_plans"],
        action_class: ActionClass::Reversible,
        permission: permission("client-plans", RoleAction::ManageSettings),
        includes: vec![PAYMENT_ACCOUNTS, SNAPSHOT_READ],
        examples: vec![json!({ "brandId": EXAMPLE_ID, "name": "Pro", "price": { "amountMicros": 99_000_000, "currency": "USD" }, "interval": "month" })],
        handler: handler(create),
        ..defaults()
    })
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let id = text(&input, "id").unwrap_or_default().to_owned();
    let before = load_plan(db, &id, true).await?;
    if let Some(price) = input.get("price") {
        require_money(price, "price")?;
        let sells = currency_of(&before.price);
        if currency_of(price) != sells {
            return Err(invalid("price.currency", format!("This plan sells in {sells}.")).into());
        }
    }
    let mut next = plan_state(&before.state);
    if let Some(v) = text(&input, "name") {
        next.name = v.to_owned();
    }
    if let Some(v) = input.get("price") {
        next.price = v.clone();
    }
    if let Some(v) = input.get("trialDays").and_then(Value::as_i64) {
        next.trial_days = v;
    }
    if let Some(v) = input.get("seats").and_then(Value::as_i64) {
        next.seats = Some(v);
    }
    if let Some(v) = input.get("limits").and_then(|l| l.get("contacts")).and_then(Value::as_i64) {
        next.contacts_limit = Some(v);
    }
    if input.get("modules").is_some() {
        next.modules = super::texts(&input, "modules");
    }
    if let Some(v) = input.get("approveSignups").and_then(Value::as_bool) {
        next.approve_signups = v;
    }
    if madops_base::json::stringify(&plan_state(&before.state).to_json()) == madops_base::json::stringify(&next.to_json()) {
        return Ok(kept(&ctx, plan_out(&before)));
    }
    let version = write_plan(db, &id, &next).await?;
    db.query("SELECT account_plan_set_up($1)", &[Param::from(id.as_str())]).await?;
    if !next.approve_signups {
        for waiting in waiting_signups(db, &id).await? {
            queue_set_up(&ctx, &waiting);
        }
    }
    log_plan(&ctx, &id, Some((&before.state, before.version)), (&next, version));
    Ok(plan_out(&load_plan(db, &id, false).await?))
}

fn update_tool() -> Tool {
    account_tool(Tool {
        name: "client-plans.update",
        for_agencies: true,
        title: "Change a Client plan",
        description: "Changes a Client plan. A price change applies to new subscribers only; existing subscriptions keep theirs.",
        input: z::object([
            ("id", id()),
            ("name", z::string().trim().min(1).optional()),
            ("price", money().optional()),
            ("trialDays", z::number().int().min(0).optional()),
            ("seats", z::number().int().min(1).optional()),
            ("limits", plan_limits_input()),
            ("modules", z::array(z::string()).optional()),
            ("approveSignups", z::boolean().optional()),
        ]),
        output: client_plan(),
        tables: vec!["client_plans"],
        action_class: ActionClass::Reversible,
        sensitive: Some(Sensitivity::always(SensitiveKind::KeysPermissionsPayments)),
        permission: permission("client-plans", RoleAction::ManageSettings),
        examples: vec![json!({ "id": EXAMPLE_ID, "name": "Pro Plus" })],
        handler: handler(update),
        ..defaults()
    })
}

async fn add_coupon(input: Value, ctx: Ctx) -> Result<Value, Error> {
    if input.get("percentOff").is_none() == input.get("amountOff").is_none() {
        return Err(invalid("percentOff", "Give either percentOff or amountOff, not both or neither.").into());
    }
    let db = db_of(&ctx)?;
    let before = load_plan(db, text(&input, "clientPlanId").unwrap_or_default(), true).await?;
    let code = text(&input, "code").unwrap_or_default().to_owned();
    if find_coupon(&before.state, &code).is_some() {
        return Err(invalid("code", format!("The plan already has a coupon {code}.")).into());
    }
    let mut next = plan_state(&before.state);
    let mut list = coupons(&before.state);
    list.push(json!({
        "id": new_id(),
        "code": code,
        "percentOff": input.get("percentOff").cloned().unwrap_or(Value::Null),
        "amountOff": input.get("amountOff").cloned().unwrap_or(Value::Null),
        "months": input.get("months").cloned().unwrap_or(Value::Null),
    }));
    next.coupons = Value::Array(list);
    let version = write_plan(db, &before.id, &next).await?;
    log_plan(&ctx, &before.id, Some((&before.state, before.version)), (&next, version));
    Ok(plan_out(&load_plan(db, &before.id, false).await?))
}

fn coupon_tool() -> Tool {
    account_tool(Tool {
        name: "client-plans.coupons.create",
        for_agencies: true,
        title: "Add a coupon to a Client plan",
        description: "A code that takes a percentage or an amount off the plan, for some billing months or for ever.",
        input: z::object([
            ("clientPlanId", id()),
            ("code", z::string().trim().min(1)),
            ("percentOff", z::number().int().min(1).max(100).optional()),
            ("amountOff", money().optional()),
            ("months", z::number().int().min(1).optional()),
        ]),
        output: client_plan(),
        tables: vec!["client_plans"],
        action_class: ActionClass::Reversible,
        permission: permission("client-plans", RoleAction::ManageSettings),
        examples: vec![json!({ "clientPlanId": EXAMPLE_ID, "code": "WELCOME", "percentOff": 20, "months": 3 })],
        handler: handler(add_coupon),
        ..defaults()
    })
}

async fn checkout(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let is_visitor = ctx.tenant.principal.kind == PrincipalKind::Visitor;
    let plan = plan_on_sale(&ctx, text(&input, "clientPlanId").unwrap_or_default()).await?;
    let coupon_given = text(&input, "couponCode");
    let found = coupon_given.and_then(|code| find_coupon(&plan.state, code));
    if let (Some(code), None) = (coupon_given, &found) {
        return Err(invalid("couponCode", format!("There is no coupon {code} on this plan.")).into());
    }
    let brand = brand_payment_account(&ctx, &plan.brand_id).await?;
    let Some(payment_account_id) = brand.payment_account_id else { return Err(no_page_to_pay(&ctx, None).into()) };
    let address = if is_visitor { ctx.client_address.clone() } else { None };
    let opened_from = address.map(|a| madops_base::identity::crypto::sha256_hex(&format!("plan-signup\n{a}")));
    if is_visitor {
        signup_allowed(db, &plan.brand_id, opened_from.as_deref()).await?;
    }
    let checkout_id = uuid::Uuid::new_v4().to_string();
    let signup_id = new_id();
    let email = text(&input, "email").unwrap_or_default().to_lowercase();
    let created = one(
        db,
        "INSERT INTO plan_signups (account_id, id, client_plan_id, business_name, email, coupon_code, checkout_id, payment_account_id, opened_from, checkout_plan_version)
         VALUES (tenancy.account_id(), $1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING checkout_terms",
        &[
            Param::from(signup_id.as_str()),
            Param::from(plan.id.as_str()),
            Param::from(text(&input, "businessName").unwrap_or_default()),
            Param::from(email.as_str()),
            Param::from(found.as_ref().map(|c| coupon_code(c).to_owned())),
            Param::from(checkout_id.as_str()),
            Param::from(payment_account_id.as_str()),
            Param::from(opened_from),
            Param::from(plan.version),
        ],
    )
    .await?;
    let terms = created.map(|r| r.value("checkout_terms")).filter(|t| madops_base::js::truthy(t));
    let Some(terms) = terms else { return Err(Error::other("The signup is missing its checkout terms.")) };
    let coupon = terms.get("coupons").and_then(Value::as_array).and_then(|c| c.first()).cloned();
    if let (Some(code), None) = (coupon_given, &coupon) {
        return Err(invalid("couponCode", format!("There is no coupon {code} on this plan.")).into());
    }
    let per_seat = terms.get("perSeat").and_then(Value::as_bool).unwrap_or(false);
    let quantity = seats_charged(per_seat, terms.get("seats").and_then(Value::as_i64), 0);
    let unit = terms.get("price").cloned().unwrap_or(Value::Null);
    let (regular, recurring) = recurring_amounts(&unit, quantity, coupon.as_ref());
    let trial_days = terms.get("trialDays").and_then(Value::as_i64).unwrap_or(0);
    let setup_fee = terms.get("setupFee").filter(|v| !v.is_null()).cloned();
    let first_period = if trial_days > 0 { 0 } else { amount(&recurring) };
    let amount_due = with_amount(&regular, first_period + setup_fee.as_ref().map_or(0, amount));
    let name = terms.get("name").and_then(Value::as_str).unwrap_or_default().to_owned();
    let interval_ = terms.get("interval").and_then(Value::as_str).unwrap_or_default().to_owned();
    let renewal = json!({
        "name": name,
        "interval": interval_,
        "regularTotal": regular,
        "recurringTotal": recurring,
        "seats": if per_seat { json!({ "quantity": quantity, "unitPrice": unit }) } else { Value::Null },
        "trialDays": trial_days,
        "setupFee": terms.get("setupFee").cloned().unwrap_or(Value::Null),
        "coupon": coupon.as_ref().map_or(Value::Null, |c| json!({ "code": c.get("code").cloned().unwrap_or(Value::Null), "months": c.get("months").cloned().unwrap_or(Value::Null) })),
    });
    ctx.activity.event(account_event("client-plans.signup.started", json!({ "signupId": signup_id, "clientPlanId": plan.id, "checkoutId": checkout_id })));
    let page = provider_page(
        &ctx,
        &Page {
            payment_account_id: Some(payment_account_id.clone()),
            reference: json!({ "kind": "checkout", "id": checkout_id }),
            name,
            price: unit,
            quantity,
            interval: interval_,
            trial_days,
            setup_fee,
            first_charge_at: None,
            coupon,
            email: Some(email),
            return_url: format!("https://{}/", brand.app_host),
            fixed_reference: false,
        },
    )
    .await?;
    let url = page_or_refuse(&ctx, page, Some(&payment_account_id))?;
    Ok(json!({ "checkoutId": checkout_id, "checkoutUrl": url, "amountDue": amount_due, "renewal": renewal, "paymentAccountId": payment_account_id, "signupId": signup_id }))
}

fn checkout_tool() -> Tool {
    let mut principals = PRINCIPALS.to_vec();
    principals.push(PrincipalKind::Visitor);
    account_tool(Tool {
        name: "client-plans.checkout",
        for_agencies: true,
        title: "Buy a Client plan",
        description: "A visitor on a Brand's sign-up page buys a Client plan through the Brand's Payment account: checkoutUrl is the payment provider's own page for a subscription it runs (each period charged, retried and kept on the card there), when its provider runs them. Nothing is created until the provider reports the payment (or the trial starts); then the Sub-account is made in the Brand under businessName, the plan's Snapshot applied, and the first User invited at email.",
        input: z::object([
            ("clientPlanId", id()),
            ("businessName", z::string().trim().min(1).max(200)),
            ("email", z::email()),
            ("couponCode", z::string().max(100).optional()),
        ]),
        output: z::object([
            ("checkoutId", z::string()),
            ("checkoutUrl", z::url()),
            ("amountDue", money()),
            (
                "renewal",
                z::object([
                    ("name", z::string()),
                    ("interval", interval()),
                    ("regularTotal", money()),
                    ("recurringTotal", money()),
                    ("seats", z::object([("quantity", z::number().int()), ("unitPrice", money())]).nullable()),
                    ("trialDays", z::number().int()),
                    ("setupFee", money().nullable()),
                    ("coupon", z::object([("code", z::string()), ("months", z::number().int().nullable())]).nullable()),
                ]),
            ),
            ("paymentAccountId", id()),
            ("signupId", id()),
        ]),
        scope: ToolScope::Account,
        from_sub_account: Some("A Client plan is bought on its Brand's sign-up page, or by the Account's staff at Account scope; to put an existing Sub-account on a plan, use client-plans.assign from Account scope."),
        principals,
        visitor: Some(visitor(vec!["brands.list", SUBSCRIPTION_PAGE])),
        includes: vec![SUBSCRIPTION_PAGE],
        tables: vec!["plan_signups"],
        action_class: ActionClass::Compensatable,
        spends: Some(Spends {
            estimate: Arc::new(|_, _| madops_base::tool::CostEstimate {
                amount_micros: 0,
                currency: "USD".to_owned(),
                description: "The first payment goes to the Brand, not the caller.".to_owned(),
            }),
            reserve: None,
            when_refused: None,
            named: None,
        }),
        permission: permission("client-plans", RoleAction::View),
        examples: vec![json!({ "clientPlanId": EXAMPLE_ID, "businessName": "Dunmore", "email": "owner@dunmore.example" })],
        handler: handler(checkout),
        ..defaults()
    })
}

fn is_not_found(error: &Error) -> bool {
    error.as_tool().is_some_and(|e| e.code == ErrorCode::NotFound)
}

async fn signup_page(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let gone = json!({ "status": "gone" });
    let plan = match plan_on_sale(&ctx, text(&input, "clientPlanId").unwrap_or_default()).await {
        Ok(plan) => plan,
        Err(error) if is_not_found(&error) => return Ok(gone),
        Err(error) => return Err(error),
    };
    match brand_payment_account(&ctx, &plan.brand_id).await {
        Ok(brand) if brand.payment_account_id.is_none() => return Ok(gone),
        Ok(_) => {}
        Err(error) if is_not_found(&error) => return Ok(gone),
        Err(error) => return Err(error),
    }
    Ok(json!({ "status": "valid" }))
}

fn signup_page_tool() -> Tool {
    let mut principals = PRINCIPALS.to_vec();
    principals.push(PrincipalKind::Visitor);
    account_tool(Tool {
        name: "client-plans.signup-page.get",
        for_agencies: true,
        title: "Check a Client plan's sign-up link",
        description: "For a Brand's sign-up page: whether its Client plan can be bought there now (valid), or not (gone: no such plan, deleted, another Brand's, or the Brand takes no payments online). It says nothing else about the plan, and changes nothing; client-plans.checkout buys it.",
        input: z::object([("clientPlanId", id())]),
        output: z::object([("status", z::enumeration(&["valid", "gone"]))]),
        scope: ToolScope::Either,
        principals,
        visitor: Some(visitor(vec!["brands.list"])),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: permission("client-plans", RoleAction::View),
        examples: vec![json!({ "clientPlanId": EXAMPLE_ID })],
        handler: handler(signup_page),
        ..defaults()
    })
}

fn set_up_done(signup_id: &str) -> BusinessEventInput {
    account_event("client-plans.signup.set-up", json!({ "signupId": signup_id, "attentionResolved": signup_attention_key(signup_id) }))
}

async fn mark_set_up(db: &Db, signup_id: &str) -> Result<(), Error> {
    db.query("UPDATE plan_signups SET set_up_at = now(), version = version + 1 WHERE account_id = tenancy.account_id() AND id = $1", &[Param::from(signup_id)]).await?;
    Ok(())
}

async fn approve(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let Some(signup) = locked_signup(db, true, text(&input, "signupId").unwrap_or_default()).await? else { return Err(not_found().into()) };
    if signup.paid_at.is_none() {
        return Err(invalid("signupId", "This sign-up is not paid yet.").into());
    }
    if let Some(sub_account_id) = &signup.sub_account_id {
        return Ok(kept(&ctx, client_out(&load_client(db, sub_account_id, LoadOptions { lock: false, trash: true }).await?)));
    }
    let plan = subscribers_plan(db, &signup.client_plan_id, false).await?;
    if !plan.approve_signups {
        return Err(invalid("signupId", format!("'{}' asks no approval: its sign-ups are set up on their own.", plan.name)).into());
    }
    let (client, _) = complete_signup(&ctx, &signup, true).await?;
    mark_set_up(db, &signup.id).await?;
    ctx.activity.event(set_up_done(&signup.id));
    Ok(client)
}

fn approve_tool() -> Tool {
    account_tool(Tool {
        name: SIGNUP_APPROVE,
        for_agencies: true,
        calls: Some(Calls::Only(vec!["snapshots.apply", "users.invite"])),
        title: "Approve a sign-up",
        description: "Approves a paid sign-up for a plan that asks for approval, which creates its Sub-account in the Brand on the plan, applies the plan's Snapshot and invites its first User.",
        input: z::object([("signupId", id())]),
        output: client(),
        tables: vec!["plan_signups", "sub_accounts", "client_settings", "plan_subscriptions"],
        action_class: ActionClass::Reversible,
        permission: permission("client-plans", RoleAction::Edit),
        examples: vec![json!({ "signupId": EXAMPLE_ID })],
        handler: handler(approve),
        ..defaults()
    })
}

async fn set_up(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let found = locked_signup(db, true, text(&input, "signupId").unwrap_or_default()).await?;
    let Some(signup) = found.filter(|s| s.paid_at.is_some() && ctx.tenant.principal.id == plan_principal_id(&s.client_plan_id)) else {
        return Err(not_found().into());
    };
    if signup.set_up_at.is_some() {
        return Ok(kept(&ctx, json!({ "subAccountId": signup.sub_account_id, "done": true })));
    }
    let plan = subscribers_plan(db, &signup.client_plan_id, false).await?;
    let mut refused: Vec<String> = Vec::new();
    let mut sub_account_id = signup.sub_account_id.clone();
    if sub_account_id.is_none() {
        let may = one(db, "SELECT tenancy.caller_may('clients', 'create') AS ok", &[]).await?;
        if may.and_then(|r| r.bool("ok")) == Some(true) {
            let (client, _) = complete_signup(&ctx, &signup, false).await?;
            sub_account_id = client.get("id").and_then(Value::as_str).map(str::to_owned);
        } else {
            refused.push("create in Clients".to_owned());
        }
    }
    if let Some(sub) = &sub_account_id {
        for error in set_up_signup(&ctx, &signup, plan.snapshot_id.as_deref(), sub).await? {
            refused.push(error.message);
        }
    }
    if refused.is_empty() {
        ctx.activity.event(set_up_done(&signup.id));
    } else {
        let detail = format!(
            "The Role of whoever set up '{}' does not allow it: {}. An Admin saves the plan again, then finishes {} by hand.",
            plan.name,
            refused.join("; "),
            signup.business_name
        );
        ctx.activity.event(account_event("client-plans.signup.not-set-up", json!({ "signupId": signup.id, "attention": signup_attention(&signup, &plan.name, &detail, false) })));
    }
    mark_set_up(db, &signup.id).await?;
    Ok(json!({ "subAccountId": sub_account_id, "done": refused.is_empty() }))
}

fn set_up_tool() -> Tool {
    account_tool(Tool {
        name: SIGNUP_SET_UP,
        calls: Some(Calls::Only(vec!["snapshots.apply", "users.invite"])),
        title: "Set up a paid sign-up's Sub-account",
        description: "For the platform's job after a paid sign-up of a plan that asks no approval, acting as the plan's Account workflow principal with the Role of whoever set the plan up: makes the Sub-account (for a plan with a Snapshot, which loads into it first), loads the Snapshot and invites the client as its Admin. A right that Role lacks is raised in Needs attention for an Admin. Each sign-up is set up once.",
        input: z::object([("signupId", id())]),
        output: z::object([("subAccountId", id().nullable()), ("done", z::boolean())]),
        principals: vec![PrincipalKind::Workflow],
        tables: vec!["plan_signups", "plan_subscriptions"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A Sub-account set up stays; its Snapshot and invitation are undone from their own Activity log entries."),
        permission: permission("client-plans", RoleAction::View),
        examples: vec![json!({ "signupId": EXAMPLE_ID })],
        handler: handler(set_up),
        ..defaults()
    })
}

async fn stuck(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let found = locked_signup(db, true, text(&input, "signupId").unwrap_or_default()).await?;
    let Some(signup) = found.filter(|s| s.paid_at.is_some() && s.set_up_at.is_none()) else { return Ok(kept(&ctx, json!({ "raised": false }))) };
    let plan = one(db, "SELECT name FROM client_plans WHERE account_id = tenancy.account_id() AND id = $1", &[Param::from(signup.client_plan_id.as_str())]).await?;
    let plan_name = plan.and_then(|r| r.str("name")).unwrap_or_else(|| "its plan".to_owned());
    let reason = text(&input, "reason").unwrap_or_default();
    let detail = format!(
        "{} ({}) paid, and nothing was set up: {reason} The payment is kept. Give the plan a set-up Role by saving it again as an Admin, or retry once that Role is fixed.",
        signup.business_name, signup.email
    );
    ctx.activity.event(account_event(
        "client-plans.signup.stuck",
        json!({ "signupId": signup.id, "reason": reason, "attention": signup_attention(&signup, &plan_name, &detail, true) }),
    ));
    Ok(json!({ "raised": true }))
}

fn stuck_tool() -> Tool {
    account_tool(Tool {
        name: "client-plans.signups.stuck",
        for_agencies: true,
        title: "Report a paid sign-up that could not be set up",
        description: "For the platform's job only: a paid sign-up whose set-up was refused before it ran is raised in Needs attention for an Admin, naming the plan and the client, with a retry. Its payment stays recorded.",
        input: z::object([("signupId", id()), ("reason", z::string().max(500))]),
        output: z::object([("raised", z::boolean())]),
        principals: vec![PrincipalKind::System],
        tables: vec!["plan_signups"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A Needs attention item goes when the sign-up is set up."),
        permission: permission("client-plans", RoleAction::View),
        examples: vec![json!({ "signupId": EXAMPLE_ID, "reason": "The Role of whoever set up this plan was deleted." })],
        handler: handler(stuck),
        ..defaults()
    })
}

async fn retry(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let Some(signup) = locked_signup(db, true, text(&input, "signupId").unwrap_or_default()).await? else { return Err(not_found().into()) };
    if signup.paid_at.is_none() {
        return Err(invalid("signupId", "This sign-up is not paid yet.").into());
    }
    if signup.set_up_at.is_some() {
        return Ok(kept(&ctx, json!({ "queued": false })));
    }
    let plan = subscribers_plan(db, &signup.client_plan_id, false).await?;
    if plan.approve_signups {
        return Err(invalid("signupId", format!("'{}' asks for approval: approve the sign-up with client-plans.signups.approve.", plan.name)).into());
    }
    let may = one(db, "SELECT account_plan_role_may($1, 'client-plans', 'view') AS ok", &[Param::from(plan.id.as_str())]).await?;
    if may.and_then(|r| r.bool("ok")) != Some(true) {
        let detail = format!(
            "{} ({}) paid, and nothing was set up: '{}' has no set-up Role that may view Client plans. The payment is kept. Save the plan again as an Admin, which sets it up.",
            signup.business_name, signup.email, plan.name
        );
        ctx.activity.event(account_event("client-plans.signup.stuck", json!({ "signupId": signup.id, "attention": signup_attention(&signup, &plan.name, &detail, true) })));
        return Ok(json!({ "queued": false }));
    }
    queue_set_up(&ctx, &signup);
    Ok(json!({ "queued": true }))
}

fn retry_tool() -> Tool {
    account_tool(Tool {
        name: "client-plans.signups.retry",
        for_agencies: true,
        title: "Set up a paid sign-up again",
        description: "Runs a paid sign-up's set-up again, as the Client plan with the Role of whoever set it up: for one that was refused or stopped part-way and is not set up yet.",
        input: z::object([("signupId", id())]),
        output: z::object([("queued", z::boolean())]),
        tables: vec!["plan_signups"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("The set-up runs as the plan; what it makes is undone from its own entries."),
        permission: permission("client-plans", RoleAction::Edit),
        examples: vec![json!({ "signupId": EXAMPLE_ID })],
        handler: handler(retry),
        ..defaults()
    })
}

fn page_terms(plan: &PlanRow) -> PageTerms<'_> {
    PageTerms { name: &plan.name, price: &plan.price, interval: &plan.interval, setup_fee: plan.setup_fee.as_ref() }
}

async fn assign(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let client = load_client(db, text(&input, "subAccountId").unwrap_or_default(), LoadOptions { lock: true, trash: false }).await?;
    let plan = load_plan(db, text(&input, "clientPlanId").unwrap_or_default(), false).await?;
    if plan.brand_id != client.brand_id {
        return Err(invalid("clientPlanId", "Only the plans of the Sub-account's own Brand apply to it.").into());
    }
    let coupon_given = text(&input, "couponCode");
    let found = coupon_given.and_then(|code| find_coupon(&plan.state, code));
    if let (Some(code), None) = (coupon_given, &found) {
        return Err(invalid("couponCode", format!("There is no coupon {code} on this plan.")).into());
    }
    let current = current_subscription(db, &client.id, true).await?;
    if let Some(current) = &current {
        let same_coupon = match &found {
            None => true,
            Some(c) => current.coupon.as_ref().is_some_and(|cc| cc.get("code").and_then(Value::as_str) == Some(coupon_code(c))),
        };
        if current.status != "cancelling" && current.client_plan_id == plan.id && same_coupon {
            let brand = brand_payment_account(&ctx, &plan.brand_id).await?;
            let mut page: Option<String> = None;
            if current.status == "awaiting-payment" {
                let prices = current.coupon.as_ref().and_then(prices_of).cloned();
                let offer = prices.as_ref().and_then(|p| p.get("offer")).filter(|o| madops_base::js::truthy(o)).cloned();
                if current.coupon.is_some() && offer.is_none() {
                    return Err(invalid("couponCode", "The terms of the coupon on this unpaid assignment could not be verified. Use its original payment link.").into());
                }
                let users = if plan.per_seat { users_of(db, &current.sub_account_id).await? } else { 0 };
                let quantity = seats_charged(plan.per_seat, current.seats, users);
                let base = prices.as_ref().and_then(|p| p.get("base")).filter(|b| !b.is_null()).cloned().unwrap_or_else(|| current.price.clone());
                page = assigned_page(
                    &ctx,
                    PageTerms { price: &base, ..page_terms(&plan) },
                    &current.id,
                    &current.payment_account_id,
                    offer.as_ref(),
                    &brand.app_host,
                    quantity,
                )
                .await?;
            }
            let url = if current.status == "awaiting-payment" {
                page_or_refuse(&ctx, page, Some(&current.payment_account_id))?
            } else {
                format!("https://{}/pay/{}", brand.app_host, current.id)
            };
            return Ok(kept(&ctx, json!({ "subscription": kept_sub(current), "paymentRequestUrl": url })));
        }
        if current.status != "cancelling" {
            return Err(invalid("subAccountId", format!("{} is already on a plan; change it with client-plans.change.", client.name)).into());
        }
    }
    let brand = brand_payment_account(&ctx, &plan.brand_id).await?;
    let Some(payment_account_id) = brand.payment_account_id.clone() else {
        return Err(invalid("clientPlanId", "The plan's Brand has no Payment account to take payments yet; choose one first.").into());
    };
    if let Some(current) = &current {
        let ended = SubscriptionState {
            status: "ended".to_owned(),
            cancel_at: Some(current.cancel_at.clone().unwrap_or_else(|| iso_ms(ctx.now()))),
            ..sub_state(&current.state)
        };
        let version = write_subscription(db, &current.id, &ended, None).await?;
        log_subscription(&ctx, &current.id, Some((&current.state, current.version)), (&ended, version));
    }
    let id = new_id();
    let state = SubscriptionState {
        sub_account_id: client.id.clone(),
        client_plan_id: plan.id.clone(),
        status: "awaiting-payment".to_owned(),
        price: discounted(&plan.price, found.as_ref()),
        override_price: None,
        seats: plan.seats,
        seats_at_renewal: None,
        payment_account_id: payment_account_id.clone(),
        current_period_end: None,
        cancel_at: None,
        coupon: subscription_coupon(&plan.price, found.as_ref()),
    };
    let version = write_subscription(db, &id, &state, None).await?;
    log_subscription(&ctx, &id, None, (&state, version));
    let quantity = provider_terms(db, &plan, &state).await?.quantity;
    let page = assigned_page(&ctx, page_terms(&plan), &id, &payment_account_id, found.as_ref(), &brand.app_host, quantity).await?;
    Ok(json!({ "subscription": sub_out(&sub_row(&id, version, &state)), "paymentRequestUrl": page_or_refuse(&ctx, page, Some(&payment_account_id))? }))
}

fn assign_tool() -> Tool {
    account_tool(Tool {
        name: "client-plans.assign",
        for_agencies: true,
        title: "Put a Sub-account on a Client plan",
        description: "Puts an existing Sub-account on a plan of its Brand, awaiting payment. It answers the address of the payment provider's own page for the subscription (paymentRequestUrl) for the caller to pass on to the client: nothing is sent to the client and nothing is charged by this call. The plan applies once the provider reports the payment.",
        input: z::object([("subAccountId", id()), ("clientPlanId", id()), ("couponCode", z::string().optional())]),
        output: z::object([("subscription", subscription()), ("paymentRequestUrl", z::url())]),
        includes: vec![SUBSCRIPTION_PAGE],
        tables: vec!["plan_subscriptions"],
        action_class: ActionClass::Reversible,
        permission: permission("client-plans", RoleAction::Edit),
        examples: vec![json!({ "subAccountId": EXAMPLE_ID, "clientPlanId": EXAMPLE_ID })],
        handler: handler(assign),
        ..defaults()
    })
}

fn modules_on(features: &[Value]) -> Vec<(String, bool)> {
    features
        .iter()
        .map(|f| (f.get("module").and_then(Value::as_str).unwrap_or_default().to_owned(), f.get("on").and_then(Value::as_bool).unwrap_or(false)))
        .collect()
}

async fn change(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let client = load_client(db, text(&input, "subAccountId").unwrap_or_default(), LoadOptions { lock: true, trash: false }).await?;
    let plan = load_plan(db, text(&input, "clientPlanId").unwrap_or_default(), false).await?;
    if plan.brand_id != client.brand_id {
        return Err(invalid("clientPlanId", "The Sub-account can use only its own Brand's plans.").into());
    }
    let current = current_subscription(db, &client.id, true).await?;
    let Some(current) = current.filter(|c| ["active", "trialing", "past-due"].contains(&c.status.as_str())) else {
        return Err(invalid("subAccountId", format!("{} is on no plan.", client.name)).into());
    };
    if current.client_plan_id == plan.id {
        return Ok(kept(&ctx, json!({ "subscription": kept_sub(&current), "proration": { "amountMicros": 0, "currency": currency_of(&plan.price) }, "switchedOff": [] })));
    }
    let old = subscribers_plan(db, &current.client_plan_id, false).await?;
    let left = period_left(&current.status, current.current_period_end.as_deref(), &old.interval, ctx.now());
    let proration = json!({
        "amountMicros": js_round((monthly_micros(&plan.price, &plan.interval) - monthly_micros(&current.price, &old.interval)) as f64 * left.unwrap_or(0.0)),
        "currency": currency_of(&plan.price),
    });
    let before = modules_on(&features_of(db, &client.features, client.client_plan_id.as_deref()).await?);
    let coupon = current.coupon.as_ref().map(|c| {
        let mut c = c.as_object().cloned().unwrap_or_default();
        c.insert("prices".into(), json!({ "base": plan.price, "discounted": plan.price }));
        Value::Object(c)
    });
    let next = SubscriptionState { client_plan_id: plan.id.clone(), price: plan.price.clone(), seats: plan.seats, override_price: None, coupon, ..sub_state(&current.state) };
    let version = write_subscription(db, &current.id, &next, None).await?;
    log_subscription(&ctx, &current.id, Some((&current.state, current.version)), (&next, version));
    let after = modules_on(&features_of(db, &client.features, Some(&plan.id)).await?);
    let switched_off: Vec<String> =
        after.iter().filter(|(module, on)| !on && before.iter().find(|(b, _)| b == module).is_some_and(|(_, was)| *was)).map(|(module, _)| module.clone()).collect();
    if amount(&proration) != 0 {
        let mut data = json!({ "subscriptionId": current.id });
        if let (Value::Object(d), Value::Object(p)) = (&mut data, &proration) {
            d.extend(p.clone());
        }
        ctx.activity.event(crate::store::event("client-plans.proration", Some(&client.id), None, data));
    }
    let terms = provider_terms(db, &plan, &next).await?;
    let was = provider_terms(db, &old, &current.state).await?;
    let refs = provider_references(db, &current.id, &next.sub_account_id, &next.payment_account_id).await?;
    change_at_provider(
        &ctx,
        Some(&current.payment_account_id),
        &refs,
        &terms.from(if left.is_none() { "renewal" } else { "now" }),
        ChangeOptions { charges: Some(charged_for(&was, &terms, left)), held: held_plan(&current.id, &current.status, &client.name), require_ready_seller: false },
    )
    .await?;
    Ok(json!({ "subscription": sub_out(&sub_row(&current.id, version, &next)), "proration": proration, "switchedOff": switched_off }))
}

fn change_tool() -> Tool {
    account_tool(Tool {
        name: "client-plans.change",
        for_agencies: true,
        title: "Change a Sub-account's Client plan",
        description: "Moves a Sub-account to another plan of its Brand from now, charging or crediting the proration: what is left of the period paid, at the new plan's price less the old one's. The payment provider that runs its subscription charges a dearer plan's difference at once, and keeps a cheaper one's as a credit off the next charges. In a trial nothing was paid, so nothing is prorated and the new plan's price is charged from the trial's end. A downgrade switches off the modules the new plan lacks and keeps their data.",
        input: z::object([("subAccountId", id()), ("clientPlanId", id())]),
        output: z::object([("subscription", subscription()), ("proration", money()), ("switchedOff", z::array(z::string()))]),
        tables: vec!["plan_subscriptions", "client_settings"],
        action_class: ActionClass::Compensatable,
        sensitive: Some(Sensitivity::always(SensitiveKind::KeysPermissionsPayments)),
        permission: permission("client-plans", RoleAction::Edit),
        includes: vec![SUBSCRIPTION_CHANGE],
        examples: vec![json!({ "subAccountId": EXAMPLE_ID, "clientPlanId": EXAMPLE_ID })],
        handler: handler(change),
        ..defaults()
    })
}

async fn override_price(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let sub_account_id = text(&input, "subAccountId").unwrap_or_default();
    let client = load(db, sub_account_id).await?;
    let Some(current) = current_subscription(db, sub_account_id, true).await? else { return Err(not_found().into()) };
    let price = input.get("price").filter(|p| !p.is_null()).cloned();
    if let Some(price) = &price {
        require_money(price, "price")?;
        let charged = currency_of(&current.price);
        if currency_of(price) != charged {
            return Err(invalid("price.currency", format!("The subscription is charged in {charged}.")).into());
        }
    }
    if same_override(current.override_price.as_ref(), price.as_ref()) {
        return Ok(kept(&ctx, kept_sub(&current)));
    }
    let next = SubscriptionState { override_price: price, ..sub_state(&current.state) };
    let version = write_subscription(db, &current.id, &next, None).await?;
    log_subscription(&ctx, &current.id, Some((&current.state, current.version)), (&next, version));
    set_override_at_renewal(&ctx, &current.id, &next, &client.name).await?;
    Ok(sub_out(&sub_row(&current.id, version, &next)))
}

fn override_tool() -> Tool {
    account_tool(Tool {
        name: "client-plans.price-override.set",
        for_agencies: true,
        title: "Give one Sub-account its own price",
        description: "A special price for one Sub-account's subscription from its next renewal (each seat's, on a plan priced per seat; a coupon still running comes off it); null clears it. The payment provider that runs the subscription charges it from then.",
        input: z::object([("subAccountId", id()), ("price", money().nullable())]),
        output: subscription(),
        tables: vec!["plan_subscriptions"],
        action_class: ActionClass::Reversible,
        sensitive: Some(Sensitivity::always(SensitiveKind::KeysPermissionsPayments)),
        permission: permission("client-plans", RoleAction::Edit),
        includes: vec![SUBSCRIPTION_CHANGE],
        examples: vec![json!({ "subAccountId": EXAMPLE_ID, "price": null })],
        handler: handler(override_price),
        ..defaults()
    })
}

fn here_or_named(ctx: &Ctx, sub_account_id: &str) -> NestedCallOptions {
    if ctx.tenant.sub_account_id.is_none() { at_sub(sub_account_id) } else { NestedCallOptions::default() }
}

async fn restart(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let sub_account_id = text(&input, "subAccountId").unwrap_or_default().to_owned();
    let subscription_id = text(&input, "subscriptionId").unwrap_or_default().to_owned();
    if ctx.tenant.sub_account_id.as_ref().is_some_and(|here| *here != sub_account_id) {
        return Err(not_found().into());
    }
    let client = load_client(db, &sub_account_id, LoadOptions { lock: true, trash: false }).await?;
    let current = current_subscription(db, &client.id, true).await?;
    let ended = if client.paused_at.is_none() { None } else { restartable_ended_subscription(db, &client).await? };
    if client.paused_at.is_some() && ended.is_none() {
        return Err(forbidden("This business was paused separately from its Client plan.", None).into());
    }
    let Some(requested) = restart_history(db, &client.id, &subscription_id).await? else { return Err(not_found().into()) };
    if !can_manage_client_subscription(&ctx, db, Some(&subscription_id)).await? {
        return Err(forbidden("Only an authorized manager of this Client plan can restart it.", None).into());
    }
    let history = match &current {
        Some(current) => restart_history(db, &client.id, &current.id).await?,
        None => None,
    };
    let history_text = |key: &str| history.as_ref().and_then(|h| h.str(key));
    if let Some(current) = &current {
        if current.id != subscription_id && history_text("restart_from_id").as_deref() != Some(subscription_id.as_str()) && history_text("restart_pause_id").as_deref() != Some(subscription_id.as_str())
        {
            return Err(not_found().into());
        }
    }
    if let Some(ended) = &ended {
        if let Some(current) = &current {
            let url = history_text("restart_checkout_url").filter(|u| !u.is_empty());
            if current.status != "awaiting-payment" || history_text("restart_pause_id").as_deref() != Some(ended.id.as_str()) || url.is_none() {
                return Err(not_found().into());
            }
            let mut expired = false;
            let page_id = history_text("restart_page_id").filter(|p| !p.is_empty());
            let check_at = history.as_ref().and_then(|h| h.ms("restart_page_check_at"));
            if let (Some(page_id), Some(check_at)) = (page_id, check_at) {
                if check_at <= ctx.now() {
                    let checked = ctx
                        .tools()
                        .call(
                            "payments.subscription-checkouts.expired",
                            json!({ "paymentAccountId": current.payment_account_id, "reference": { "kind": "subscription", "id": current.id }, "pageId": page_id }),
                        )
                        .await?
                        .into_result()?;
                    expired = checked.get("expired").and_then(Value::as_bool).unwrap_or(false);
                }
            }
            if !expired {
                return Ok(kept(&ctx, json!({ "subscription": sub_out(current), "paymentRequestUrl": url })));
            }
            let closed = SubscriptionState { status: "ended".to_owned(), cancel_at: Some(iso_ms(ctx.now())), ..sub_state(&current.state) };
            let version = write_subscription(db, &current.id, &closed, None).await?;
            log_subscription(&ctx, &current.id, Some((&current.state, current.version)), (&closed, version));
        }
        if subscription_id != ended.id && requested.str("restart_pause_id").as_deref() != Some(ended.id.as_str()) {
            return Err(not_found().into());
        }
        let room = one(db, "SELECT account_room_for_restart($1) AS available", &[Param::from(client.id.as_str())]).await?;
        if room.and_then(|r| r.bool("available")) != Some(true) {
            return Err(invalid("subAccountId", "The Account’s Plan has no room to reopen this business.").into());
        }
        let plan = load_plan(db, &ended.client_plan_id, false).await?;
        if plan.brand_id != client.brand_id {
            return Err(not_found().into());
        }
        let attempt = one(
            db,
            "SELECT id FROM plan_subscriptions p
          WHERE account_id = tenancy.account_id() AND sub_account_id = $1 AND restart_pause_id = $2
            AND NOT EXISTS (SELECT 1 FROM plan_subscriptions n WHERE n.account_id = p.account_id AND n.sub_account_id = p.sub_account_id AND n.restart_from_id = p.id)
          LIMIT 1",
            &[Param::from(client.id.as_str()), Param::from(ended.id.as_str())],
        )
        .await?;
        let from = attempt.and_then(|r| r.str("id")).unwrap_or_else(|| ended.id.clone());
        let id = stable_id(&["client-plan-restart", &ctx.tenant.account_id, &client.id, &from]);
        let base = SubscriptionState { price: ended.override_price.clone().unwrap_or_else(|| plan.price.clone()), coupon: None, ..ended.state.clone() };
        let terms = provider_terms(db, &plan, &base).await?;
        let theme = ctx.tools().call_with("brands.theme.get", json!({}), here_or_named(&ctx, &client.id)).await?.into_result()?;
        let host = theme.get("appHost").and_then(Value::as_str).unwrap_or_default().to_owned();
        let offer = json!({
            "name": terms.name,
            "price": terms.price,
            "quantity": terms.quantity,
            "interval": terms.interval,
            "seats": ended.seats_at_renewal.or(ended.seats),
            "paymentAccountId": ended.payment_account_id,
            "returnUrl": format!("https://{host}/s/{}/settings/billing", client.id),
        });
        let quote = keep_restart_quote(crate::services::platform_of(&ctx).as_ref(), &ctx.tenant.account_id, &client.id, &id, &offer).await?;
        let q_text = |key: &str| quote.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        let page = provider_page_on(
            &ctx,
            &Page {
                name: q_text("name"),
                price: quote.get("price").cloned().unwrap_or(Value::Null),
                quantity: quote.get("quantity").and_then(Value::as_i64).unwrap_or(0),
                interval: q_text("interval"),
                payment_account_id: quote.get("paymentAccountId").and_then(Value::as_str).map(str::to_owned),
                reference: json!({ "kind": "subscription", "id": id }),
                fixed_reference: true,
                setup_fee: None,
                trial_days: 0,
                first_charge_at: None,
                coupon: None,
                email: None,
                return_url: q_text("returnUrl"),
            },
        )
        .await?;
        let url = page_or_refuse(&ctx, page.url, Some(&ended.payment_account_id))?;
        let next = SubscriptionState {
            status: "awaiting-payment".to_owned(),
            current_period_end: None,
            cancel_at: None,
            seats: quote.get("seats").and_then(Value::as_i64),
            payment_account_id: q_text("paymentAccountId"),
            seats_at_renewal: None,
            price: quote.get("price").cloned().unwrap_or(Value::Null),
            override_price: None,
            coupon: None,
            ..sub_state(&ended.state)
        };
        let origin = restart_history(db, &client.id, &ended.id).await?.and_then(|h| h.str("restart_origin_id")).unwrap_or_else(|| ended.id.clone());
        let made = Made {
            signup_checkout_id: None,
            restart: Some(RestartMade { from, origin, pause: ended.id.clone(), url: url.clone(), page_id: page.page_id, check_at: iso_ms(ctx.now() + DAY_MS), quote }),
        };
        let version = write_subscription(db, &id, &next, Some(&made)).await?;
        log_subscription(&ctx, &id, None, (&next, version));
        return Ok(json!({ "subscription": sub_out(&sub_row(&id, version, &next)), "paymentRequestUrl": url }));
    }
    let Some(current) = current else { return Err(not_found().into()) };
    if current.status != "cancelling" {
        if current.status == "awaiting-payment" {
            return Err(invalid("subscriptionId", "This Client plan is still awaiting its first payment.").into());
        }
        return Ok(kept(&ctx, json!({ "subscription": sub_out(&current), "paymentRequestUrl": null })));
    }
    let Some(cancel_at) = current.cancel_at.clone().filter(|at| date_parse(at).is_some_and(|ms| ms > ctx.now())) else {
        return Err(invalid("subscriptionId", "The paid period has ended.").into());
    };
    let previous = one(
        db,
        "SELECT before->>'status' AS status FROM activity_log_lines
          WHERE account_id = tenancy.account_id() AND sub_account_id = $1 AND record_kind = 'plan-subscription' AND record_id = $2
            AND after->>'status' = 'cancelling' AND before->>'status' IN ('trialing','active','past-due')
            AND (after->>'cancelAt')::timestamptz = $3
          ORDER BY version_after DESC LIMIT 1",
        &[Param::from(client.id.as_str()), Param::from(current.id.as_str()), Param::from(cancel_at.as_str())],
    )
    .await?;
    let Some(previous) = previous.and_then(|r| r.str("status")) else {
        return Err(invalid("subscriptionId", "The state before cancellation could not be verified.").into());
    };
    let resumed = resume_at_provider(&ctx, Some(&current.payment_account_id), &refs_of(db, &current).await?).await?;
    if resumed != Some(true) {
        return Err(invalid("subscriptionId", "The payment provider could not confirm that this subscription will renew.").into());
    }
    let next = SubscriptionState { status: previous, cancel_at: None, ..sub_state(&current.state) };
    let version = write_subscription(db, &current.id, &next, None).await?;
    log_subscription(&ctx, &current.id, Some((&current.state, current.version)), (&next, version));
    if next.status == "trialing" {
        ctx.tools().call_with(PERIOD_END_PLAN_TOOL, json!({ "subscriptionId": current.id }), here_or_named(&ctx, &client.id)).await?.into_result()?;
    }
    Ok(json!({ "subscription": sub_out(&sub_row(&current.id, version, &next)), "paymentRequestUrl": null }))
}

fn restart_tool() -> Tool {
    account_tool(Tool {
        name: "client-plans.restart",
        for_agencies: true,
        title: "Restart a business’s Client plan",
        description: "Resumes the named subscription before its cancellation takes effect, without a new checkout or a charge. Once its cancellation paused this business, opens a payment page for a fresh subscription in the same workspace. It stays paused until its provider confirms payment.",
        scope: ToolScope::Either,
        input: z::object([("subAccountId", id()), ("subscriptionId", id())]),
        output: z::object([("subscription", subscription()), ("paymentRequestUrl", madops_base::bearer::bearer_text(z::url()).nullable())]),
        not_shown_once: vec!["paymentRequestUrl"],
        tables: vec!["plan_subscriptions"],
        action_class: ActionClass::Compensatable,
        sensitive: Some(Sensitivity::always(SensitiveKind::KeysPermissionsPayments)),
        permission: permission("client-plans", RoleAction::View),
        includes: vec![SUBSCRIPTION_RESUME, SUBSCRIPTION_PAGE, "payments.subscription-checkouts.expired", "brands.theme.get", PERIOD_END_PLAN_TOOL],
        examples: vec![json!({ "subAccountId": EXAMPLE_ID, "subscriptionId": EXAMPLE_ID })],
        handler: handler(restart),
        ..defaults()
    })
}

async fn subscription_get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Some(id) = ctx.tenant.sub_account_id.clone() else { return Err(not_found().into()) };
    let db = db_of(&ctx)?;
    let client = load(db, &id).await?;
    let current = current_subscription(db, &id, false).await?;
    let paused = client.paused_at.is_some();
    let ended = if paused { restartable_ended_subscription(db, &client).await? } else { None };
    if paused {
        let refuse = match (&ended, &current) {
            (None, _) => true,
            (Some(ended), Some(current)) => !is_pending_restart(db, &current.id, &ended.id).await?,
            (Some(_), None) => false,
        };
        if refuse {
            return Err(forbidden("Billing recovery is unavailable for this paused business.", None).into());
        }
    }
    let Some(shown) = current.as_ref().or(ended.as_ref()) else { return Ok(json!({ "subscription": null })) };
    let may_manage = can_manage_client_subscription(&ctx, db, Some(ended.as_ref().map_or(shown.id.as_str(), |e| e.id.as_str()))).await?;
    if paused && !may_manage {
        return Err(forbidden("Only a manager of the subscription can open billing in this paused business.", None).into());
    }
    let plan = subscribers_plan(db, &shown.client_plan_id, false).await?;
    let quote = if shown.status == "awaiting-payment" {
        restart_history(db, &id, &shown.id).await?.map(|h| h.value("restart_quote")).filter(|q| !q.is_null())
    } else {
        None
    };
    let quote_quantity = quote.as_ref().and_then(|q| q.get("quantity")).filter(|v| !v.is_null()).and_then(Value::as_i64);
    let quantity = match quote_quantity {
        Some(q) => q,
        None if plan.per_seat => seats_charged(plan.per_seat, shown.seats_at_renewal.or(shown.seats), users_of(db, &id).await?),
        None => 1,
    };
    let quote_price = quote.as_ref().and_then(|q| q.get("price")).filter(|v| !v.is_null()).cloned();
    let gross = quote_price.clone().or_else(|| shown.override_price.clone()).or_else(|| match &shown.coupon {
        Some(c) => prices_of(c).and_then(|p| p.get("base")).filter(|b| !b.is_null()).cloned(),
        None => Some(shown.price.clone()),
    });
    let recurring_total = match (&quote, &quote_price) {
        (Some(_), price) => Some(recurring_amounts(price.as_ref().unwrap_or(&Value::Null), quantity, None).0),
        (None, _) => business_recurring_total(&shown.state, quantity, gross.as_ref()),
    };
    let still_cancelling = shown.status == "cancelling" && shown.cancel_at.as_deref().and_then(date_parse).is_some_and(|at| at > ctx.now());
    let restart_id = match &ended {
        Some(ended) if !plan.off_sale || current.is_some() => Some(ended.id.clone()),
        _ if still_cancelling => Some(shown.id.clone()),
        _ => None,
    };
    let quote_text = |key: &str| quote.as_ref().and_then(|q| q.get(key)).filter(|v| !v.is_null()).cloned();
    Ok(json!({ "subscription": {
        "id": shown.id,
        "planName": quote_text("name").unwrap_or_else(|| json!(plan.name)),
        "interval": quote_text("interval").unwrap_or_else(|| json!(plan.interval)),
        "unitPrice": sub_out(shown).get("price").cloned().unwrap_or(Value::Null),
        "renewalSeatPrice": if plan.per_seat { gross.clone().unwrap_or(Value::Null) } else { Value::Null },
        "recurringTotal": recurring_total,
        "quantity": quantity,
        "perSeat": plan.per_seat,
        "status": shown.status,
        "currentPeriodEnd": shown.current_period_end,
        "cancelAt": shown.cancel_at,
        "canCancel": may_manage && !paused && shown.status != "cancelling",
        "restartSubscriptionId": if may_manage { restart_id } else { None },
    } }))
}

fn subscription_get_tool() -> Tool {
    account_tool(Tool {
        name: "client-plans.subscription.get",
        for_agencies: true,
        title: "Read this business's Client plan subscription",
        description: "Use this to see the recurring Client plan price, term, status and cancellation date for the current Sub-account. It names the subscription the caller may restart or keep, and says whether they may cancel it.",
        input: z::object([]),
        output: z::object([(
            "subscription",
            z::object([
                ("id", id()),
                ("planName", z::string()),
                ("interval", interval()),
                ("unitPrice", money()),
                ("renewalSeatPrice", money().nullable()),
                ("recurringTotal", money().nullable()),
                ("quantity", z::number().int()),
                ("perSeat", z::boolean()),
                ("status", sub_field("status")),
                ("currentPeriodEnd", sub_field("currentPeriodEnd")),
                ("cancelAt", sub_field("cancelAt")),
                ("canCancel", z::boolean()),
                ("restartSubscriptionId", id().nullable()),
            ])
            .nullable(),
        )]),
        scope: ToolScope::SubAccount,
        principals: PRINCIPALS.to_vec(),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: permission("client-plans", RoleAction::View),
        examples: vec![json!({})],
        handler: handler(subscription_get),
        ..defaults()
    })
}

async fn cancel(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let sub = ctx.tenant.sub_account_id.clone();
    let sub_account_id = text(&input, "subAccountId").unwrap_or_default().to_owned();
    if sub.as_ref().is_some_and(|here| *here != sub_account_id) {
        return Err(not_found().into());
    }
    let client = load_client(db, &sub_account_id, LoadOptions { lock: true, trash: false }).await?;
    let current = current_subscription(db, &client.id, true).await?;
    if !can_manage_client_subscription(&ctx, db, current.as_ref().map(|c| c.id.as_str())).await? {
        return Err(forbidden(
            format!(
                "Only the Account's staff who may {}, the Sub-account's Owner, or its verified purchaser may cancel this Client plan.",
                right_in_words("client-plans", "edit")
            ),
            None,
        )
        .into());
    }
    let Some(current) = current else { return Err(invalid("subAccountId", format!("{} is on no plan.", client.name)).into()) };
    if text(&input, "subscriptionId").is_some_and(|wanted| wanted != current.id) {
        return Err(invalid("subscriptionId", "This subscription changed. Read the current plan before cancelling.").into());
    }
    if current.status == "cancelling" {
        return Ok(kept(&ctx, kept_sub(&current)));
    }
    let ending = current.status == "awaiting-payment" || current.current_period_end.is_none();
    let next = if ending {
        SubscriptionState { status: "ended".to_owned(), cancel_at: Some(iso_ms(ctx.now())), ..sub_state(&current.state) }
    } else {
        SubscriptionState { status: "cancelling".to_owned(), cancel_at: current.current_period_end.clone(), ..sub_state(&current.state) }
    };
    let version = write_subscription(db, &current.id, &next, None).await?;
    log_subscription(&ctx, &current.id, Some((&current.state, current.version)), (&next, version));
    end_at_provider(&ctx, Some(&current.payment_account_id), &refs_of(db, &current).await?, !ending).await?;
    if !ending {
        let place = if sub.is_none() { at_sub(&client.id) } else { NestedCallOptions::default() };
        ctx.tools().call_with(PERIOD_END_PLAN_TOOL, json!({ "subscriptionId": current.id }), place).await?.into_result()?;
    }
    if ending && current.status != "awaiting-payment" && client.paused_at.is_none() {
        let paused = crate::store::ClientState { paused_at: Some(iso_ms(ctx.now())), ..state_of(&client.state) };
        let v = write_client(db, &client.id, &paused).await?;
        log_client(&ctx, &client.id, Some((&client.state, client.version)), (Some(&paused), v), true);
    }
    Ok(sub_out(&sub_row(&current.id, version, &next)))
}

fn cancel_tool() -> Tool {
    account_tool(Tool {
        name: "client-plans.cancel",
        for_agencies: true,
        title: "Cancel a Sub-account's Client plan",
        description: "Ends the subscription at the period's end, then pauses the Sub-account; nothing is deleted. Undone before that end, it renews as before, at the payment provider that runs it too; one not paid yet ends at once, and that cannot be undone. Account staff with billing access, the business Owner, or the verified purchaser may cancel.",
        input: z::object([("subAccountId", id()), ("subscriptionId", id().optional().describe("The subscription the person confirmed, when known."))]),
        output: subscription(),
        scope: ToolScope::Either,
        tables: vec!["plan_subscriptions", "client_settings"],
        action_class: ActionClass::Reversible,
        permission: permission("client-plans", RoleAction::View),
        includes: vec![SUBSCRIPTION_END],
        examples: vec![json!({ "subAccountId": EXAMPLE_ID })],
        handler: handler(cancel),
        ..defaults()
    })
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let plans = list_plans(db_of(&ctx)?, false).await?;
    let brand = text(&input, "brandId");
    Ok(json!({ "plans": plans.iter().filter(|p| brand.is_none_or(|b| p.brand_id == b)).map(plan_out).collect::<Vec<_>>() }))
}

fn list_tool() -> Tool {
    account_tool(Tool {
        name: "client-plans.list",
        for_agencies: true,
        title: "List the Account's Client plans",
        description: "The Client plans the Account's Brands sell, oldest first, with their prices, trials, seats, limits, modules, Snapshot and coupons. brandId narrows them to one Brand's.",
        input: z::object([("brandId", id().optional())]),
        output: z::object([("plans", z::array(client_plan()))]),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: permission("client-plans", RoleAction::View),
        examples: vec![json!({}), json!({ "brandId": EXAMPLE_ID })],
        handler: handler(list),
        ..defaults()
    })
}

async fn seats_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let Some(id) = text(&input, "subAccountId").map(str::to_owned).or_else(|| ctx.tenant.sub_account_id.clone()) else {
        return Err(invalid("subAccountId", "Name the Sub-account.").into());
    };
    if ctx.tenant.sub_account_id.as_ref().is_some_and(|here| *here != id) {
        return Err(not_found().into());
    }
    let client = load(db, &id).await?;
    let current = current_subscription(db, &id, false).await?;
    let applies = current.clone().filter(|c| c.status != "awaiting-payment");
    let plan = match &applies {
        Some(a) => Some(subscribers_plan(db, &a.client_plan_id, false).await?),
        None => None,
    };
    let usage = plan_usage(db, &id).await?;
    let projected = renewal_holders(usage.users, usage.waiting);
    let applied = match (&applies, &plan) {
        (Some(sub), Some(plan)) => Some(crate::limits::Applied { sub: sub.clone(), plan: plan.clone() }),
        _ => None,
    };
    let limits = limits_in_force(&client.limits, &plan_limits(applied.as_ref()));
    let seats_at_renewal = applies.as_ref().and_then(|a| a.seats_at_renewal).or_else(|| {
        let per_seat = plan.as_ref().is_some_and(|p| p.per_seat);
        (per_seat && Some(projected) != applies.as_ref().and_then(|a| a.seats)).then_some(projected)
    });
    Ok(json!({
        "subAccountId": id,
        "clientPlanId": applies.as_ref().map(|a| a.client_plan_id.clone()),
        "subscription": current.as_ref().map(sub_out),
        "users": { "used": usage.users, "limit": limits.users.in_force },
        "contacts": { "used": usage.contacts, "limit": limits.contacts.in_force },
        "seatsAtRenewal": seats_at_renewal,
        "seatPrice": extra_seat_price(db, plan.as_ref(), applies.as_ref()).await?,
        "features": features_of(db, &client.features, client.client_plan_id.as_deref()).await?,
    }))
}

fn seats_get_tool() -> Tool {
    account_tool(Tool {
        name: "client-plans.seats.get",
        title: "Read a Sub-account's seats and limits",
        description: "A Sub-account's plan, subscription, Users and Contacts in use against its limits, and its modules switched on or off. From a Sub-account session the id may be left out.",
        input: z::object([("subAccountId", id().optional())]),
        output: z::object([
            ("subAccountId", id()),
            ("clientPlanId", id().nullable()),
            ("subscription", subscription().nullable()),
            ("users", z::object([("used", z::number().int()), ("limit", z::number().int().nullable())])),
            ("contacts", z::object([("used", z::number().int()), ("limit", z::number().int().nullable())])),
            ("seatsAtRenewal", z::number().int().nullable()),
            ("seatPrice", STAFF_SEAT_PRICE.clone()),
            ("features", z::array(feature_switch())),
        ]),
        scope: ToolScope::Either,
        principals: PRINCIPALS.to_vec(),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: permission("client-plans", RoleAction::View),
        examples: vec![json!({ "subAccountId": EXAMPLE_ID }), json!({})],
        handler: handler(seats_get),
        ..defaults()
    })
}

async fn seat_quote(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Some(id) = ctx.tenant.sub_account_id.clone() else { return Err(not_found().into()) };
    let db = db_of(&ctx)?;
    let current = current_subscription(db, &id, false).await?;
    let plan = match &current {
        Some(c) => Some(subscribers_plan(db, &c.client_plan_id, false).await?),
        None => None,
    };
    Ok(json!({ "seatPrice": extra_seat_price(db, plan.as_ref(), current.as_ref()).await? }))
}

fn seat_quote_tool() -> Tool {
    account_tool(Tool {
        name: "client-plans.seats.quote",
        title: "Read the price of inviting one staff User",
        description: "The extra recurring price of inviting one User to this Sub-account now, or none when the invitation uses an included seat. A staff manager can check before inviting someone.",
        input: z::object([]),
        output: z::object([("seatPrice", STAFF_SEAT_PRICE.clone())]),
        scope: ToolScope::SubAccount,
        principals: PRINCIPALS.to_vec(),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: permission("users", RoleAction::ManageSettings),
        examples: vec![json!({})],
        handler: handler(seat_quote),
        ..defaults()
    })
}

async fn move_subscriptions(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let ids = super::texts(&input, "subscriptionIds");
    let target_id = text(&input, "paymentAccountId").unwrap_or_default().to_owned();
    let found = subscriptions_by_id(db, &ids).await?;
    for id in &ids {
        if !found.iter().any(|s| s.id == *id) {
            return Err(ToolError::new(ErrorCode::NotFound, format!("Subscription {id} was not found.")).into());
        }
    }
    let listed = ctx.tools().call(PAYMENT_ACCOUNTS, json!({})).await?;
    let accounts = match &listed {
        CallResult::Ok { data, .. } => data.get("accounts").and_then(Value::as_array).cloned().unwrap_or_default(),
        CallResult::Err(_) => Vec::new(),
    };
    let target = accounts.iter().find(|a| a.get("id").and_then(Value::as_str) == Some(target_id.as_str()) && a.get("subAccountId").is_some_and(Value::is_null));
    let Some(target) = target else { return Err(not_found().into()) };
    if target.get("canTakePayments").and_then(Value::as_bool) != Some(true) {
        return Err(invalid("paymentAccountId", format!("Payment account {target_id} cannot take payments yet.")).into());
    }
    let mut out = Vec::new();
    let mut moved: Vec<SubscriptionRow> = Vec::new();
    for s in &found {
        if s.payment_account_id == target_id || s.status == "ended" {
            out.push(sub_out(s));
            continue;
        }
        let next = SubscriptionState { payment_account_id: target_id.clone(), ..sub_state(&s.state) };
        let version = write_subscription(db, &s.id, &next, None).await?;
        log_subscription(&ctx, &s.id, Some((&s.state, s.version)), (&next, version));
        out.push(sub_out(&sub_row(&s.id, version, &next)));
        moved.push(s.clone());
    }
    if !ctx.activity.recorded() {
        return Ok(kept(&ctx, json!({ "subscriptions": out, "paymentRequests": [] })));
    }
    let mut payment_requests = Vec::new();
    let mut hosts: Vec<(String, String)> = Vec::new();
    for s in &moved {
        let paid_up = (s.status == "active" || s.status == "trialing") && s.current_period_end.as_deref().and_then(date_parse).is_some_and(|end| end > ctx.now());
        end_at_provider(&ctx, Some(&s.payment_account_id), &refs_of(db, s).await?, paid_up || s.status == "cancelling").await?;
        if s.status == "cancelling" {
            continue;
        }
        let plan = subscribers_plan(db, &s.client_plan_id, false).await?;
        let client = load_client(db, &s.sub_account_id, LoadOptions { lock: false, trash: true }).await?;
        let app_host = match hosts.iter().find(|(brand, _)| *brand == client.brand_id) {
            Some((_, host)) => host.clone(),
            None => brand_payment_account(&ctx, &client.brand_id).await?.app_host,
        };
        hosts.retain(|(brand, _)| *brand != client.brand_id);
        hosts.push((client.brand_id.clone(), app_host.clone()));
        let terms = provider_terms(db, &plan, &s.state).await?;
        let code = s.coupon.as_ref().and_then(|c| c.get("code")).and_then(Value::as_str);
        let coupon = s.coupon.as_ref().and_then(|_| coupons(&plan.state).into_iter().find(|c| Some(coupon_code(c)) == code));
        let coupon = coupon.map(|mut c| {
            let months = s.coupon.as_ref().and_then(|sc| sc.get("monthsLeft")).filter(|m| !m.is_null()).cloned().or_else(|| c.get("months").cloned()).unwrap_or(Value::Null);
            if let Value::Object(map) = &mut c {
                map.insert("months".into(), months);
            }
            c
        });
        let url = provider_page(
            &ctx,
            &Page {
                payment_account_id: Some(target_id.clone()),
                reference: json!({ "kind": "subscription", "id": s.id }),
                name: terms.name,
                price: terms.price,
                quantity: terms.quantity,
                interval: terms.interval,
                trial_days: 0,
                setup_fee: if s.status == "awaiting-payment" { plan.setup_fee.clone() } else { None },
                first_charge_at: if paid_up { s.current_period_end.clone() } else { None },
                coupon,
                email: None,
                return_url: format!("https://{app_host}/"),
                fixed_reference: false,
            },
        )
        .await?;
        if let Some(url) = url {
            payment_requests.push(json!({ "subscriptionId": s.id, "url": url }));
        }
    }
    Ok(json!({ "subscriptions": out, "paymentRequests": payment_requests }))
}

fn move_tool() -> Tool {
    account_tool(Tool {
        name: "client-plans.subscriptions.move",
        for_agencies: true,
        title: "Move subscriptions to another Payment account",
        description: "Moves running Client plan subscriptions to another of the Account's Payment accounts; past payments stay with the account that took them. A card is kept by the Payment account that took it, so where a payment provider runs the subscription, the old account stops charging at the end of the period paid (at once for one not paid up), and each client gives its card on the new account's page (paymentRequests), which charges nothing before then. A subscription set to end is not started again there.",
        input: z::object([("subscriptionIds", z::array(id()).min(1)), ("paymentAccountId", id())]),
        output: z::object([("subscriptions", z::array(subscription())), ("paymentRequests", z::array(z::object([("subscriptionId", id()), ("url", z::url())])))]),
        tables: vec!["plan_subscriptions"],
        action_class: ActionClass::Compensatable,
        sensitive: Some(Sensitivity::always(SensitiveKind::KeysPermissionsPayments)),
        permission: permission("client-plans", RoleAction::ManageSettings),
        includes: vec![SUBSCRIPTION_END, SUBSCRIPTION_PAGE],
        examples: vec![json!({ "subscriptionIds": [EXAMPLE_ID], "paymentAccountId": EXAMPLE_ID })],
        handler: handler(move_subscriptions),
        ..defaults()
    })
}

fn add_to(totals: &mut Vec<(String, i64)>, currency: &str, micros: i64) {
    match totals.iter_mut().find(|(c, _)| c == currency) {
        Some((_, total)) => *total += micros,
        None => totals.push((currency.to_owned(), micros)),
    }
}

fn last_day_of(month: &str) -> String {
    let year: i64 = month.get(0..4).and_then(|y| y.parse().ok()).unwrap_or(1970);
    let month_no: i64 = month.get(5..7).and_then(|m| m.parse().ok()).unwrap_or(1);
    let ms = madops_base::shared::js::date_utc(year, month_no, 0, 0, 0, 0);
    iso_ms(ms)[0..10].to_owned()
}

async fn revenue(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let month = text(&input, "month").unwrap_or_default().to_owned();
    let now = iso_ms(ctx.now())[0..7].to_owned();
    if madops_base::json::js_cmp(&month, &now) == std::cmp::Ordering::Greater {
        return Err(invalid("month", format!("{month} has not started yet.")).into());
    }
    let db = db_of(&ctx)?;
    let subs = all_subscriptions(db).await?;
    let in_reach = find_clients(db, &subs.iter().map(|s| s.sub_account_id.clone()).collect::<Vec<_>>()).await?;
    let has = |id: &str| in_reach.contains_key(id);
    let plans = list_plans(db, true).await?;
    let mut mrr: Vec<(String, i64)> = Vec::new();
    let mut lines = Vec::new();
    let mut trials = Vec::new();
    let mut cancellations = Vec::new();
    for s in &subs {
        if !has(&s.sub_account_id) {
            continue;
        }
        let plan = plans.iter().rev().find(|p| p.id == s.client_plan_id);
        if s.status == "trialing" {
            trials.push(json!({ "subAccountId": s.sub_account_id }));
        }
        if let Some(at) = s.cancel_at.as_ref().filter(|at| !at.is_empty() && s.status == "cancelling") {
            cancellations.push(json!({ "subAccountId": s.sub_account_id, "at": at }));
        }
        let Some(plan) = plan.filter(|_| ["active", "past-due", "cancelling"].contains(&s.status.as_str())) else { continue };
        let monthly = monthly_micros(&s.price, &plan.interval);
        let currency = currency_of(&s.price);
        add_to(&mut mrr, &currency, monthly);
        lines.push(json!({
            "subAccountId": s.sub_account_id,
            "source": "client-plan",
            "mrr": { "amountMicros": monthly, "currency": currency },
            "movement": "steady",
            "how": if plan.interval == "year" { format!("a twelfth of the yearly price of {}", plan.name) } else { format!("the monthly price of {}", plan.name) },
        }));
    }
    let resale = rows(db, "SELECT sub_account_id, price, status FROM resale_subscriptions WHERE account_id = tenancy.account_id() AND status IN ('active', 'past-due', 'cancelling')", &[]).await?;
    for r in &resale {
        let price = r.value("price");
        add_to(&mut mrr, &currency_of(&price), amount(&price));
        lines.push(json!({ "subAccountId": r.string("sub_account_id"), "source": "resale", "mrr": price, "movement": "steady", "how": "the monthly price of a resold product" }));
    }
    let mut net: Vec<(String, i64)> = Vec::new();
    let from = format!("{month}-01");
    let last = last_day_of(&month);
    if let CallResult::Ok { data, .. } = ctx.tools().call("payments.transactions.list", json!({ "from": from, "to": last, "limit": 200 })).await? {
        for t in data.get("transactions").and_then(Value::as_array).cloned().unwrap_or_default() {
            let kind = t.get("kind").and_then(Value::as_str).unwrap_or_default();
            if kind == "payout" {
                continue;
            }
            let sign = if kind == "refund" { -1 } else { 1 };
            let paid = t.get("amount").cloned().unwrap_or(Value::Null);
            add_to(&mut net, &currency_of(&paid), sign * amount(&paid));
        }
    }
    let ledger = rows(
        db,
        "SELECT sub_account_id, kind, amount_micros::text, currency FROM plan_payments
          WHERE account_id = tenancy.account_id() AND repeats_paid_receipt IS NULL AND subscription_kind = 'plan' AND kind IN ('paid', 'failed', 'refunded') AND at >= $1::date AND at < ($2::date + 1) ORDER BY at",
        &[Param::from(from.as_str()), Param::from(last.as_str())],
    )
    .await?;
    let mut failed_payments = Vec::new();
    let mut refunds = Vec::new();
    for p in &ledger {
        let sub_account_id = p.string("sub_account_id");
        if !has(&sub_account_id) {
            continue;
        }
        let kind = p.string("kind");
        let currency = p.string("currency");
        let micros = p.i64("amount_micros").unwrap_or(0);
        let paid = json!({ "amountMicros": micros, "currency": currency });
        if kind == "failed" {
            failed_payments.push(json!({ "subAccountId": sub_account_id, "amount": paid }));
        } else {
            add_to(&mut net, &currency, if kind == "refunded" { -micros } else { micros });
        }
        if kind == "refunded" {
            refunds.push(json!({ "subAccountId": sub_account_id, "amount": paid }));
        }
    }
    let money_of = |mut totals: Vec<(String, i64)>| {
        totals.sort_by(|a, b| madops_base::collate::locale_compare(&a.0, &b.0));
        totals.into_iter().map(|(currency, micros)| json!({ "amountMicros": micros, "currency": currency })).collect::<Vec<_>>()
    };
    Ok(json!({
        "month": month,
        "mrr": money_of(mrr),
        "net": money_of(net),
        "lines": lines,
        "trials": trials,
        "failedPayments": failed_payments,
        "refunds": refunds,
        "cancellations": cancellations,
    }))
}

fn revenue_tool() -> Tool {
    account_tool(Tool {
        name: "revenue.get",
        title: "Read the Account's recurring revenue",
        description: "One month that has started (YYYY-MM): monthly recurring revenue per currency (a yearly price counts a twelfth) from Client plans and resold products, the month's net payments, each line's movement and how it was worked out, trials, failed payments, refunds and cancellations, for Sub-accounts in reach.",
        input: z::object([("month", z::bounded_month())]),
        output: z::object([
            ("month", z::string()),
            ("mrr", z::array(money())),
            ("net", z::array(money())),
            (
                "lines",
                z::array(z::object([
                    ("subAccountId", id()),
                    ("source", z::enumeration(&["client-plan", "resale"])),
                    ("mrr", money()),
                    ("movement", z::enumeration(&["new", "expanded", "contracted", "lost", "steady"])),
                    ("how", z::string()),
                ])),
            ),
            ("trials", z::array(z::object([("subAccountId", id())]))),
            ("failedPayments", z::array(z::object([("subAccountId", id()), ("amount", money())]))),
            ("refunds", z::array(z::object([("subAccountId", id()), ("amount", money())]))),
            ("cancellations", z::array(z::object([("subAccountId", id()), ("at", z::bounded_instant())]))),
        ]),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: permission("client-plans", RoleAction::View),
        examples: vec![json!({ "month": "2026-11" })],
        handler: handler(revenue),
        ..defaults()
    })
}

fn no_room(seat_price: Value) -> Value {
    json!({ "left": null, "message": null, "seatPrice": seat_price })
}

struct Cap {
    left: i64,
    message: String,
}

async fn room(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let Some(id) = ctx.tenant.sub_account_id.clone() else { return Ok(no_room(Value::Null)) };
    let kind = text(&input, "kind").unwrap_or_default();
    let client = load(db, &id).await?;
    let own = if kind == "user" { client.limits.users } else { client.limits.contacts };
    let current = current_subscription(db, &id, false).await?;
    let plan = match &current {
        Some(sub) if sub.status != "awaiting-payment" && sub.status != "ended" => Some(subscribers_plan(db, &sub.client_plan_id, false).await?),
        _ => None,
    };
    if kind == "user" {
        let seat_price = extra_seat_price(db, plan.as_ref(), current.as_ref()).await?.and_then(|p| p.get("price").cloned()).unwrap_or(Value::Null);
        let Some(own) = own else {
            let (Some(current), Some(plan)) = (&current, &plan) else { return Ok(no_room(seat_price)) };
            let Some(seats) = current.seats.filter(|_| !plan.per_seat) else { return Ok(no_room(seat_price)) };
            lock_room(db, &id, RoomKind::User).await?;
            let used = seat_use(db, &id).await?;
            return Ok(json!({
                "left": 0.max(seats - used.users - used.waiting),
                "message": format!(
                    "{}'s plan '{}' has {seats} seats, and all {seats} are taken by its Users and the invitations still waiting. Remove a User or cancel an invitation, or move {} to a plan with more seats.",
                    client.name, plan.name, client.name
                ),
                "seatPrice": null,
            }));
        };
        lock_room(db, &id, RoomKind::User).await?;
        let used = seat_use(db, &id).await?;
        return Ok(json!({ "left": 0.max(own - used.users - used.waiting), "message": own_users_message(&account_name(db).await?, &client.name, own), "seatPrice": seat_price }));
    }
    let ours = account_plan_limit(&ctx, "contacts").await?;
    let theirs = own.or(plan.as_ref().and_then(|p| p.contacts_limit));
    if theirs.is_none() && ours.limit.is_none() {
        return Ok(no_room(Value::Null));
    }
    lock_room(db, &id, RoomKind::Contact).await?;
    let held = contacts_of(db, &id).await?;
    let mut caps: Vec<Cap> = Vec::new();
    if let Some(own) = own {
        caps.push(Cap { left: own - held, message: own_contacts_message(&account_name(db).await?, &client.name, own) });
    } else if let Some((plan, limit)) = plan.as_ref().and_then(|p| p.contacts_limit.map(|l| (p, l))) {
        caps.push(Cap {
            left: limit - held,
            message: format!(
                "{}'s plan '{}' allows {} Contacts, and the limit is reached. Delete Contacts, or move {} to a plan with a higher limit.",
                client.name,
                plan.name,
                thousands(limit),
                client.name
            ),
        });
    }
    if let Some(limit) = ours.limit {
        caps.push(Cap { left: limit - held, message: ours.message });
    }
    let Some(tight) = caps.into_iter().reduce(|a, b| if b.left <= a.left { b } else { a }) else {
        return Err(Error::other("Reduce of empty array with no initial value"));
    };
    let mut out = Map::new();
    out.insert("seatPrice".into(), Value::Null);
    out.insert("left".into(), json!(0.max(tight.left)));
    if tight.left < 0 {
        out.insert("overLimit".into(), Value::Bool(true));
    }
    out.insert("message".into(), Value::String(tight.message));
    Ok(Value::Object(out))
}

fn room_tool() -> Tool {
    account_tool(Tool {
        name: PLAN_ROOM_CHECK,
        title: "Check the Sub-account's plan has room",
        description: "Whether the Sub-account's limit in force allows one more User or one more Contact, and if not, a message naming the limit and who set it. The limit in force is the Sub-account's own (clients.limits.set), else its Client plan's (its seats, its Contact limit), else none; Contacts are held to the Account's own Plan's limit too (billing.limits.check: Free's 1,000), whatever the Sub-account's limits give it, and past it the message says which Plan allows more. Restoring Contacts checks the same limit.",
        input: z::object([("kind", z::enumeration(&["user", "contact"]))]),
        output: z::object([
            ("left", z::number().int().nullable()),
            ("overLimit", z::boolean().optional()),
            ("message", z::string().nullable()),
            ("seatPrice", money().nullable()),
        ]),
        scope: ToolScope::SubAccount,
        principals: PRINCIPALS.to_vec(),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        nested_in: Some(vec!["users.invite", "contacts.create", "contacts.upsert", "contacts.upsert.holders", "contacts.import.start", "contacts.restore", "activity-log.undo"]),
        includes: vec![ACCOUNT_PLAN_LIMIT],
        permission: permission("client-plans", RoleAction::View),
        examples: vec![json!({ "kind": "user" })],
        handler: handler(room),
        ..defaults()
    })
}

async fn seat_add(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let none = json!({ "seats": null });
    let Some(id) = ctx.tenant.sub_account_id.clone() else { return Ok(kept(&ctx, none)) };
    let Some(current) = current_subscription(db, &id, true).await?.filter(|c| c.status != "awaiting-payment" && c.status != "ended") else {
        return Ok(kept(&ctx, none));
    };
    let plan = subscribers_plan(db, &current.client_plan_id, false).await?;
    if !plan.per_seat {
        return Ok(kept(&ctx, none));
    }
    let one_more = seats_with_one_more(db, plan.per_seat, &current.sub_account_id, current.seats).await?;
    if let (true, Some(expected)) = (one_more.adds, input.get("expectedSeatPrice")) {
        let price = current.charged_price();
        let refused = match expected {
            Value::Null => true,
            e => {
                let wanted = e.get("price").cloned().unwrap_or(Value::Null);
                e.get("interval").and_then(Value::as_str) != Some(plan.interval.as_str()) || currency_of(&wanted) != currency_of(price) || amount(&wanted) < amount(price)
            }
        };
        if refused {
            return Err(invalid("expectedSeatPrice", "The price of this seat changed. Review the current price before inviting them.").into());
        }
    }
    let at_renewal = match current.seats_at_renewal {
        None => None,
        Some(n) if n >= one_more.holders => Some(n),
        Some(_) if one_more.holders < one_more.seats => Some(one_more.holders),
        Some(_) => None,
    };
    if !one_more.adds && at_renewal == current.seats_at_renewal {
        return Ok(kept(&ctx, json!({ "seats": one_more.paid })));
    }
    let next = SubscriptionState { seats: if one_more.adds { Some(one_more.seats) } else { current.seats }, seats_at_renewal: at_renewal, ..sub_state(&current.state) };
    let version = write_subscription(db, &current.id, &next, None).await?;
    log_subscription(&ctx, &current.id, Some((&current.state, current.version)), (&next, version));
    let terms = provider_terms(db, &plan, &next).await?;
    let refs = refs_of(db, &current).await?;
    let charges = if one_more.adds {
        let was = provider_terms(db, &plan, &current.state).await?;
        Some(charged_for(&was, &terms, period_left(&current.status, current.current_period_end.as_deref(), &plan.interval, ctx.now())))
    } else {
        None
    };
    let client_name = load(db, &id).await?.name.clone();
    change_at_provider(
        &ctx,
        Some(&current.payment_account_id),
        &refs,
        &terms.from(if one_more.adds { "next-charge" } else { "renewal" }),
        ChangeOptions { require_ready_seller: true, charges, held: held_plan(&current.id, &current.status, &client_name) },
    )
    .await?;
    Ok(json!({ "seats": next.seats.unwrap_or(one_more.paid) }))
}

fn seat_add_tool() -> Tool {
    account_tool(Tool {
        name: PLAN_SEAT_ADD,
        title: "Add a seat for a new User",
        description: "On a Client plan priced per seat, takes a seat on the Sub-account's subscription for a User being invited: a seat it has paid for that its Users and waiting invitations leave free, at no charge, or else one more seat, at the plan's price per seat. Only inviting a User asks it.",
        input: z::object([("expectedSeatPrice", STAFF_SEAT_PRICE.clone().optional())]),
        output: z::object([("seats", z::number().int().nullable())]),
        scope: ToolScope::SubAccount,
        principals: PRINCIPALS.to_vec(),
        tables: vec!["plan_subscriptions"],
        action_class: ActionClass::Reversible,
        nested_in: Some(vec!["users.invite"]),
        permission: permission("users", RoleAction::ManageSettings),
        includes: vec![SUBSCRIPTION_CHANGE],
        examples: vec![json!({})],
        handler: handler(seat_add),
        ..defaults()
    })
}

fn due_of(input: Value) -> Result<DueEvent, Error> {
    serde_json::from_value(input).map_err(|e| Error::other(e.to_string()))
}

async fn handover_provider_end(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let event = due_of(input)?;
    if !take_due(db, &event.event_id).await? {
        return Ok(kept(&ctx, json!({ "ended": 0 })));
    }
    let listed = event.data.get("subscriptions").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut ended = 0;
    for s in &listed {
        let (Some(id), Some(payment_account_id)) = (s.get("id").and_then(Value::as_str), s.get("paymentAccountId").and_then(Value::as_str)) else { continue };
        let references = s.get("references").and_then(Value::as_array).cloned().unwrap_or_default();
        let provider_subscription_id = s.get("providerSubscriptionId").and_then(Value::as_str).map(str::to_owned);
        end_at_provider(&ctx, Some(payment_account_id), &ProviderRefs { references, provider_subscription_id }, false).await?;
        let mut line = ChangeLine::new(
            "plan-subscription-at-provider",
            id,
            Some(json_object(&json!({ "runningAtProvider": true }))),
            Some(json_object(&json!({ "runningAtProvider": false, "handedOver": true }))),
            Some(1),
            2,
        );
        line.sub_account = LinePlace::Account;
        ctx.activity.change(line);
        ended += 1;
    }
    if ended == 0 {
        return Ok(kept(&ctx, json!({ "ended": 0 })));
    }
    Ok(json!({ "ended": ended }))
}

fn handover_provider_end_tool() -> Tool {
    account_tool(Tool {
        name: HANDOVER_PROVIDER_END,
        title: "End handed-over Client plans at the payment provider",
        description: "For the platform's timers only: once a Sub-account was handed over to another Account, ends at the payment provider each Client plan subscription the handover ended here, at once, so the client is charged nothing more by this Account.",
        input: due_event(),
        output: z::object([("ended", z::number().int().nonnegative())]),
        scope: ToolScope::Account,
        principals: vec![PrincipalKind::System],
        tables: vec!["plan_subscriptions"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A handover is not undone; the receiving Account sells its own plan to the client."),
        permission: permission("client-plans", RoleAction::Edit),
        platform_calls: vec![SUBSCRIPTION_END],
        examples: vec![json!({
            "eventId": EXAMPLE_ID,
            "type": "client-plans.handover-provider-end",
            "recordKind": null,
            "recordId": null,
            "data": { "handoverId": EXAMPLE_ID, "subscriptions": [] },
            "activityId": null,
            "occurredAt": "2027-01-04T09:00:00.000Z",
        })],
        handler: handler(handover_provider_end),
        ..defaults()
    })
}

async fn seats_renew(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let event = due_of(input)?;
    let none = json!({ "subscriptionId": event.record_id, "seatsAtRenewal": null });
    if !take_due(db, &event.event_id).await? {
        return Ok(kept(&ctx, none));
    }
    let Some(record_id) = event.record_id.clone() else { return Ok(kept(&ctx, none)) };
    let Some(here) = ctx.tenant.sub_account_id.clone() else { return Ok(kept(&ctx, none)) };
    let client = load_client(db, &here, LoadOptions { lock: true, trash: true }).await?;
    let Some(sub) = subscriptions_by_id(db, &[record_id]).await?.into_iter().find(|s| s.sub_account_id == here) else { return Ok(kept(&ctx, none)) };
    let recovering = event.data.get("recovering") == Some(&Value::Bool(true));
    let pending = pending_seat_renewal(db, &sub).await?;
    if recovering && pending.is_none() {
        return Ok(kept(&ctx, none));
    }
    let same_period = match (event.data.get("periodEnd"), &sub.current_period_end) {
        (Some(Value::String(wanted)), Some(end)) => wanted == end,
        (Some(Value::Null), None) => true,
        _ => false,
    };
    if !recovering && !same_period {
        return Ok(kept(&ctx, none));
    }
    let plan = subscribers_plan(db, &sub.client_plan_id, false).await?;
    let period_end = sub.current_period_end.clone().filter(|e| !e.is_empty());
    let running = ["active", "trialing", "past-due"].contains(&sub.status.as_str());
    let other_account = pending.as_ref().is_some_and(|p| p.payment_account_id != sub.payment_account_id);
    let Some(period_end) = period_end.filter(|_| running && plan.per_seat && !other_account) else {
        if pending.is_none() {
            return Ok(kept(&ctx, none));
        }
        clear_seat_renewal(&ctx, &sub).await?;
        return Ok(json!({ "subscriptionId": sub.id, "seatsAtRenewal": null }));
    };
    let end_ms = date_parse(&period_end);
    let past_end = end_ms.is_some_and(|end| ctx.now() >= end);
    if past_end && pending.is_some() {
        return Ok(kept(&ctx, none));
    }
    let used = seat_use(db, &sub.sub_account_id).await?;
    let held = renewal_holders(used.users, used.waiting);
    let at_renewal = if held < sub.seats.unwrap_or(0) { Some(held) } else { None };
    if at_renewal == sub.seats_at_renewal {
        if pending.is_some() {
            clear_seat_renewal(&ctx, &sub).await?;
        } else {
            ctx.activity.keep();
        }
        return Ok(json!({ "subscriptionId": sub.id, "seatsAtRenewal": at_renewal }));
    }
    if past_end {
        record_seat_renewal_failure(&ctx, &sub, &client.name, held, pending.as_ref(), "unavailable", "The scheduled seat count ran after the billing period ended. Check the invoice for that period.").await?;
        return Ok(json!({ "subscriptionId": sub.id, "seatsAtRenewal": sub.seats_at_renewal }));
    }
    let next = SubscriptionState { seats_at_renewal: at_renewal, ..sub_state(&sub.state) };
    let wanted = at_renewal.unwrap_or_else(|| held.max(sub.seats.unwrap_or(0)));
    let asked = async {
        let terms = provider_terms(db, &plan, &next).await?;
        request_provider_terms(&ctx, Some(&sub.payment_account_id), &refs_of(db, &sub).await?, &terms.from("renewal"), true).await
    }
    .await;
    let changed = match asked {
        Ok(changed) => changed,
        Err(Error::Tool(error)) => {
            let on_account = error.fields.as_ref().is_some_and(|fields| fields.iter().any(|f| f.path == "paymentAccountId"));
            let unavailable = on_account || !matches!(error.code, ErrorCode::InvalidInput | ErrorCode::Forbidden | ErrorCode::NotFound);
            record_seat_renewal_failure(&ctx, &sub, &client.name, wanted, pending.as_ref(), if unavailable { "unavailable" } else { "refused" }, &error.message).await?;
            return Ok(json!({ "subscriptionId": sub.id, "seatsAtRenewal": sub.seats_at_renewal }));
        }
        Err(other) => return Err(other),
    };
    if changed != Some(true) {
        let detail = if changed == Some(false) { "The provider did not find the running subscription." } else { "This payment provider did not confirm the change." };
        record_seat_renewal_failure(&ctx, &sub, &client.name, wanted, pending.as_ref(), "unsupported", detail).await?;
        return Ok(json!({ "subscriptionId": sub.id, "seatsAtRenewal": sub.seats_at_renewal }));
    }
    let version = write_subscription(db, &sub.id, &next, None).await?;
    log_subscription(&ctx, &sub.id, Some((&sub.state, sub.version)), (&next, version));
    if pending.is_some() {
        clear_seat_renewal(&ctx, &sub).await?;
    }
    Ok(json!({ "subscriptionId": sub.id, "seatsAtRenewal": at_renewal }))
}

fn seats_renew_tool() -> Tool {
    account_tool(Tool {
        name: SEATS_RENEW_TOOL,
        title: "Count the seats a per-seat plan's renewal charges",
        description: "For the platform's timers only: an hour before a Client plan priced per seat renews, sets its renewal to the seats its Users and waiting invitations hold then, when that is fewer than it has (a User removed drops a seat there), and the payment provider that runs it charges that many from the renewal.",
        input: due_event(),
        output: z::object([("subscriptionId", id().nullable()), ("seatsAtRenewal", z::number().int().nullable())]),
        scope: ToolScope::SubAccount,
        principals: vec![PrincipalKind::System],
        tables: vec!["plan_subscriptions", SEAT_RECOVERY_TABLE],
        action_class: ActionClass::Reversible,
        permission: permission("client-plans", RoleAction::Edit),
        platform_calls: vec![SUBSCRIPTION_CHANGE],
        examples: vec![json!({
            "eventId": EXAMPLE_ID,
            "type": SEATS_RENEW_DUE,
            "recordKind": "plan-subscription",
            "recordId": EXAMPLE_ID,
            "data": { "periodEnd": "2027-01-04T10:00:00.000Z" },
            "activityId": null,
            "occurredAt": "2027-01-04T09:00:00.000Z",
        })],
        handler: handler(seats_renew),
        ..defaults()
    })
}

async fn sub_here(ctx: &Ctx, db: &Db, subscription_id: &str) -> Result<Option<SubscriptionRow>, Error> {
    let Some(here) = ctx.tenant.sub_account_id.clone() else { return Ok(None) };
    Ok(subscriptions_by_id(db, &[subscription_id.to_owned()]).await?.into_iter().find(|s| s.sub_account_id == here))
}

async fn seats_plan(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let Some(sub) = sub_here(&ctx, db, text(&input, "subscriptionId").unwrap_or_default()).await?.filter(|s| s.status != "ended") else {
        return Ok(json!({ "planned": false }));
    };
    let plan = subscribers_plan(db, &sub.client_plan_id, false).await?;
    keep_seats_renew(&ctx, db, plan.per_seat, &sub.id, sub.current_period_end.as_deref()).await?;
    if plan.per_seat && pending_seat_renewal(db, &sub).await?.is_some() {
        retry_seat_renewal(&ctx, &sub, 5 * 60_000).await?;
    }
    Ok(json!({ "planned": plan.per_seat && sub.current_period_end.is_some() }))
}

fn seats_plan_tool() -> Tool {
    let mut principals = PRINCIPALS.to_vec();
    principals.push(PrincipalKind::Provider);
    account_tool(Tool {
        name: SEATS_PLAN_TOOL,
        title: "Plan the seat count before a per-seat plan's renewal",
        description: "Only as part of applying the payment provider's event for a Client plan's new period paid, or of making a paid sign-up's Sub-account (its first period): keeps the one due event an hour before that period ends, in the subscription's Sub-account, at which its renewal's seats are counted (client-plans.seats.renew). A plan not priced per seat plans nothing.",
        input: z::object([("subscriptionId", id())]),
        output: z::object([("planned", z::boolean())]),
        scope: ToolScope::SubAccount,
        principals,
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: permission("client-plans", RoleAction::View),
        nested_in: Some(vec![PLAN_EVENTS, SIGNUP_APPROVE, SIGNUP_SET_UP]),
        examples: vec![json!({ "subscriptionId": EXAMPLE_ID })],
        handler: handler(seats_plan),
        ..defaults()
    })
}

async fn period_end_plan(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let planned = match sub_here(&ctx, db, text(&input, "subscriptionId").unwrap_or_default()).await? {
        Some(sub) => keep_period_ends(&ctx, db, &sub.id, &sub.status, sub.current_period_end.as_deref(), sub.cancel_at.as_deref()).await?,
        None => false,
    };
    Ok(json!({ "planned": planned }))
}

fn period_end_plan_tool() -> Tool {
    let mut principals = PRINCIPALS.to_vec();
    principals.push(PrincipalKind::Provider);
    account_tool(Tool {
        name: PERIOD_END_PLAN_TOOL,
        title: "Plan a Client plan's end of trial or cancel",
        description: "Only as part of making a paid sign-up's Sub-account on a plan with a trial, or of cancelling a Client plan to end with its period: keeps the due event, in the subscription's Sub-account, at which client-plans.subscriptions.period-end moves it on if the payment provider has said nothing by then (a trial goes past due some hours after its end; a cancelled plan ends at its cancelAt and its Sub-account pauses).",
        input: z::object([("subscriptionId", id())]),
        output: z::object([("planned", z::boolean())]),
        scope: ToolScope::SubAccount,
        principals,
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: permission("client-plans", RoleAction::View),
        nested_in: Some(vec![PLAN_EVENTS, SIGNUP_APPROVE, SIGNUP_SET_UP, "client-plans.cancel"]),
        examples: vec![json!({ "subscriptionId": EXAMPLE_ID })],
        handler: handler(period_end_plan),
        ..defaults()
    })
}

pub fn tools() -> Vec<Tool> {
    vec![
        create_tool(),
        update_tool(),
        list_tool(),
        coupon_tool(),
        checkout_tool(),
        signup_page_tool(),
        approve_tool(),
        set_up_tool(),
        stuck_tool(),
        retry_tool(),
        assign_tool(),
        change_tool(),
        override_tool(),
        subscription_get_tool(),
        cancel_tool(),
        restart_tool(),
        seats_get_tool(),
        seat_quote_tool(),
        move_tool(),
        revenue_tool(),
        room_tool(),
        seat_add_tool(),
        seats_renew_tool(),
        seats_plan_tool(),
        period_end_plan_tool(),
        handover_provider_end_tool(),
    ]
}

pub fn register(module: Module) -> Module {
    module.keyed::<dyn RecordUndoTarget>(SUBSCRIPTION_KIND, Arc::new(PlanSubscriptionUndo))
}

pub fn provide(_platform: &Platform) {}
