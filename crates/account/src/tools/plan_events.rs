// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::attention::fix_page;
use madops_base::context::{BusinessEventInput, CallResult, ChangeLine, Ctx, NestedCallOptions, Place as LinePlace};
use madops_base::db::{Db, Param, Row};
use madops_base::error::{Error, ErrorCode};
use madops_base::identity::crypto::sha256_hex;
use madops_base::js::date_parse;
use madops_base::json::{iso_ms, stringify};
use madops_base::record::access::role_of;
use madops_base::record::{EXAMPLE_ID, Place, db_of, json_object, kept, one};
use madops_base::roles::allows;
use madops_base::seams::engine::{DueEvent, due_event, take_due};
use madops_base::shared::money::display;
use madops_base::shared::wall_clock::date_of;
use madops_base::shared::words::long_date;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolScope, UndoRule, handler};
use madops_base::z;
use madops_base::{Module, Platform};
use serde_json::{Map, Value, json};

use super::plans::{
    SignupRow, CANCEL_GRACE_MS, PERIOD_END_DUE, PERIOD_END_PLAN_TOOL, PERIOD_END_TOOL, SEATS_PLAN_TOOL, TRIAL_GRACE_MS, complete_signup, coupon_after_paid_period, currency_of, expired_coupon_attention,
    keep_period_ends, locked_signup, plan_period_event, provider_references, provider_terms, signup_approval_attention,
};
use super::reselling::{PRODUCTS, RESALE_KIND, brand_payment_account, our_price, subscription_changed};
use crate::plan_changes::{held_plan, look_up, unsent_price_key};
use crate::plan_store::{SubscriptionRow, SubscriptionState, log_subscription, sub_state, subscribers_plan, subscriptions_by_id, write_subscription};
use crate::seat_renewal::report_unconfirmed_seat_payment;
use crate::shapes::{account_tool, defaults, id};
use crate::store::{ClientRow, DAY_MS, LoadOptions, load_client, log_client, state_of, write_client};
use crate::subscription_access::verified_purchaser;
use crate::subscription_pages::{SUBSCRIPTION_CHANGE, SUBSCRIPTION_PREVIEW, asked_of, change_at_provider, preview_asked};
use crate::subscription_restart::{pause_waits_for, restart_history};

pub const PLAN_EVENTS_TOOL: &str = "client-plans.provider-events.apply";
const PAYMENT_KIND: &str = "plan-payment";

fn str_of(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned)
}

fn int_of(v: Option<&Value>) -> i64 {
    const SAFE: f64 = 9_007_199_254_740_991.0;
    match v {
        Some(Value::Number(n)) => match (n.as_i64(), n.as_f64()) {
            (Some(i), _) if i >= 0 && (i as f64) <= SAFE => i,
            (None, Some(f)) if f.fract() == 0.0 && (0.0..=SAFE).contains(&f) => f as i64,
            _ => 0,
        },
        _ => 0,
    }
}

fn is_uuid(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => c.is_ascii_hexdigit(),
        })
}

fn saved_card(data: &Map<String, Value>) -> Option<String> {
    let method = data.get("savedMethod")?.as_object()?;
    let mut out = Map::new();
    for key in ["token", "brand", "last4", "expMonth", "expYear"] {
        if let Some(v) = method.get(key) {
            out.insert(key.to_owned(), v.clone());
        }
    }
    Some(stringify(&Value::Object(out)))
}

fn ledger_kind(type_: &str) -> Option<&'static str> {
    match type_ {
        "payment.succeeded" => Some("paid"),
        "payment.failed" => Some("failed"),
        "refund.succeeded" => Some("refunded"),
        "dispute.created" => Some("dispute-opened"),
        "dispute.won" => Some("dispute-won"),
        "dispute.lost" => Some("dispute-lost"),
        _ => None,
    }
}

struct EventInput {
    provider: String,
    payment_account_id: String,
    event_id: String,
    type_: String,
    data: Map<String, Value>,
}

impl EventInput {
    fn of(input: &Value) -> Self {
        let text = |k: &str| input.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
        Self {
            provider: text("provider"),
            payment_account_id: text("paymentAccountId"),
            event_id: text("eventId"),
            type_: text("type"),
            data: input.get("data").and_then(Value::as_object).cloned().unwrap_or_default(),
        }
    }

    fn cancels(&self) -> bool {
        self.type_ == "subscription.updated" && matches!(self.str("status").as_deref(), Some("cancelled" | "canceled"))
    }

    fn str(&self, key: &str) -> Option<String> {
        str_of(self.data.get(key))
    }

    fn new_inquiry(&self) -> bool {
        self.type_ == "dispute.inquiry" && self.is("opened")
    }

    fn is(&self, key: &str) -> bool {
        self.data.get(key) == Some(&Value::Bool(true))
    }
}

fn why_unpaid(input: &EventInput, time_zone: &str) -> String {
    let reason = input.str("reason").unwrap_or_else(|| "The payment failed.".to_owned());
    let next = input.str("nextTryAt").and_then(|at| date_parse(&at)).and_then(|at| date_parse(&format!("{}T00:00:00Z", &*date_of(at, time_zone))));
    format!("{reason} {}", next.map_or_else(|| "No other try is planned.".to_owned(), |day| format!("The next try is on {}.", long_date("en", day))))
}

async fn settled(db: &Db, subscription_id: &str, input: &EventInput, kind_of: &str) -> Result<bool, Error> {
    Ok(ledger_kind(&input.type_) == Some("failed") && (input.is("settled") || paid_through(db, subscription_id, input, kind_of).await?))
}

async fn paid_through(db: &Db, subscription_id: &str, input: &EventInput, kind_of: &str) -> Result<bool, Error> {
    let Some(payment_id) = input.str("paymentId") else { return Ok(false) };
    let found = db
        .query(
            "SELECT 1 FROM plan_payments WHERE account_id = tenancy.account_id() AND subscription_kind = $5 AND subscription_id = $1
      AND kind = 'paid' AND provider_payment_id = $2 AND payment_account_id::text = $3 AND provider = $4 LIMIT 1",
            &[Param::from(subscription_id), Param::from(payment_id), Param::from(input.payment_account_id.as_str()), Param::from(input.provider.as_str()), Param::from(kind_of)],
        )
        .await?;
    Ok(!found.is_empty())
}

fn only_money(input: &EventInput) -> bool {
    match ledger_kind(&input.type_) {
        Some("paid") => paid_until(input).is_none() || input.is("laterOwed"),
        kind => kind.is_some_and(|kind| kind != "failed"),
    }
}

fn about_payment(type_: &str) -> bool {
    type_ == "refund.succeeded" || type_.starts_with("dispute.")
}

async fn subscription_id_of(db: &Db, input: &EventInput) -> Result<Option<(String, String)>, Error> {
    if let Some(named) = input.str("subscriptionId") {
        return Ok(is_uuid(&named).then(|| (named, "plan".to_owned())));
    }
    let Some(payment) = input.str("paymentId").filter(|_| about_payment(&input.type_)) else { return Ok(None) };
    let found = db
        .query(
            "SELECT DISTINCT subscription_id, subscription_kind FROM plan_payments
      WHERE account_id = tenancy.account_id() AND payment_account_id::text = $1 AND provider = $2
        AND provider_payment_id = $3 AND kind = 'paid' LIMIT 2",
            &[Param::from(input.payment_account_id.as_str()), Param::from(input.provider.as_str()), Param::from(payment)],
        )
        .await?;
    if found.len() != 1 {
        return Ok(None);
    }
    Ok(Some((found[0].string("subscription_id"), found[0].string("subscription_kind"))))
}

async fn locked_subscription(db: &Db, id: &str) -> Result<Option<SubscriptionRow>, Error> {
    let found = one(db, "SELECT sub_account_id FROM plan_subscriptions WHERE account_id = tenancy.account_id() AND id = $1", &[Param::from(id)]).await?;
    let Some(found) = found else { return Ok(None) };
    load_client(db, &found.string("sub_account_id"), LoadOptions { lock: true, trash: true }).await?;
    Ok(subscriptions_by_id(db, &[id.to_owned()]).await?.into_iter().next())
}

fn paid_until(input: &EventInput) -> Option<i64> {
    input.str("periodEnd").and_then(|end| date_parse(&end))
}

fn paid_and_had(ctx: &Ctx, input: &EventInput, ended_at: Option<&str>, recorded_until: Option<&str>) -> bool {
    let (Some(end), Some(recorded)) = (ended_at.and_then(date_parse), recorded_until.and_then(date_parse)) else { return false };
    let Some(paid) = input.str("paidAt").and_then(|at| date_parse(&at)) else { return false };
    let until = paid_until(input).or(Some(recorded).filter(|until| paid <= *until));
    paid <= end && until.is_some_and(|until| until <= end.min(ctx.now()))
}

async fn move_to(ctx: &Ctx, db: &Db, sub: &SubscriptionRow, next: &SubscriptionState) -> Result<(), Error> {
    if stringify(&sub.state.to_json()) == stringify(&sub_state(next).to_json()) {
        return Ok(());
    }
    let version = write_subscription(db, &sub.id, next, None).await?;
    log_subscription(ctx, &sub.id, Some((&sub.state, sub.version)), (next, version));
    Ok(())
}

pub fn account_event(type_: &str, data: Value) -> BusinessEventInput {
    let mut e = BusinessEventInput::new(type_, json_object(&data));
    e.sub_account = LinePlace::Account;
    e
}

pub fn sub_account_event(type_: &str, sub_account_id: &str, data: Value) -> BusinessEventInput {
    let mut e = BusinessEventInput::new(type_, json_object(&data));
    e.sub_account = LinePlace::of(Some(sub_account_id.to_owned()));
    e
}

async fn special_price_at_provider(ctx: &Ctx, db: &Db, id: &str, sub: &SubscriptionState, provider_subscription_id: Option<String>, client_name: &str) -> Result<(), Error> {
    let plan = subscribers_plan(db, &sub.client_plan_id, false).await?;
    let tried = async {
        let mut refs = provider_references(db, id, &sub.sub_account_id, &sub.payment_account_id).await?;
        refs.provider_subscription_id = refs.provider_subscription_id.or(provider_subscription_id);
        let terms = provider_terms(db, &plan, sub).await?;
        change_at_provider(ctx, Some(&sub.payment_account_id), &refs, &terms.from("renewal"), held_plan(id, &sub.status, client_name)).await
    }
    .await;
    if let Err(error) = tried {
        if error.in_progress() || error.as_tool().is_some_and(|e| e.code == ErrorCode::QuotaExceeded) {
            return Err(error);
        }
        ctx.activity.event(account_event(
            "client-plans.provider-not-changed",
            json!({
                "subscriptionId": id,
                "attention": {
                    "key": unsent_price_key(id),
                    "kind": "client-plans",
                    "title": format!("{client_name}'s special price did not reach the payment provider, which still charges the plan's price"),
                    "detail": format!("{error} Set it again to send it."),
                    "about": { "kind": "plan-subscription", "id": id },
                    "right": { "module": "client-plans", "action": "edit" },
                },
            }),
        ));
    }
    Ok(())
}

async fn end_subscription(ctx: &Ctx, db: &Db, sub: &SubscriptionRow, client: &ClientRow) -> Result<(), Error> {
    let ended = SubscriptionState { status: "ended".to_owned(), cancel_at: Some(sub.cancel_at.clone().unwrap_or_else(|| iso_ms(ctx.now()))), ..sub_state(&sub.state) };
    move_to(ctx, db, sub, &ended).await?;
    if client.paused_at.is_none() && client.deleted_at.is_none() {
        let paused = crate::store::ClientState { paused_at: Some(iso_ms(ctx.now())), ..state_of(&client.state) };
        let v = write_client(db, &client.id, &paused).await?;
        log_client(ctx, &client.id, Some((&client.state, client.version)), (Some(&paused), v), true);
    }
    Ok(())
}

pub fn late_key(subscription_id: &str) -> String {
    format!("client-plans:subscription:{subscription_id}")
}

pub fn trial_unpaid_key(subscription_id: &str) -> String {
    format!("client-plans:trial-unpaid:{subscription_id}")
}

fn applied() -> Value {
    json!({ "applied": true })
}

fn not_applied(ctx: &Ctx) -> Value {
    kept(ctx, json!({ "applied": false }))
}

fn give_back(ctx: &Ctx, reason: &str, applied: bool) -> Value {
    let out = json!({ "applied": applied, "refund": { "reason": reason } });
    if applied { out } else { kept(ctx, out) }
}

async fn record_payment(ctx: &Ctx, db: &Db, id: &str, place: LinePlace, sub_currency: &str, input: &EventInput, kind: &str, kind_of: &str) -> Result<bool, Error> {
    let amount = int_of(input.data.get("amountMicros"));
    let currency = input.str("currency").unwrap_or_else(|| sub_currency.to_owned());
    let recorded = one(
        db,
        "SELECT account_record_subscription_money($1, $2, $3, $4, $5, $6, $7, $8, $9) AS id",
        &[
            Param::from(kind_of),
            Param::from(id),
            Param::from(input.provider.as_str()),
            Param::from(input.event_id.as_str()),
            Param::from(kind),
            Param::from(input.str("paymentId")),
            Param::from(input.str("refundId")),
            Param::from(amount),
            Param::from(currency.as_str()),
        ],
    )
    .await?;
    let Some(made) = recorded.and_then(|r| r.str("id")) else { return Ok(false) };
    let mut after = Map::new();
    after.insert("subscriptionId".into(), json!(id));
    if kind_of == "resale" {
        after.insert("resold".into(), json!(true));
    }
    after.insert("kind".into(), json!(kind));
    after.insert("amount".into(), json!({ "amountMicros": amount, "currency": currency }));
    after.insert("providerPaymentId".into(), json!(input.str("paymentId")));
    let mut line = ChangeLine::new(PAYMENT_KIND, &made, None, Some(after), None, 1);
    line.sub_account = place;
    ctx.activity.change(line);
    Ok(true)
}

async fn about_the_kept(db: &Db, table: &str, id: &str, input: &EventInput) -> Result<bool, Error> {
    let Some(named) = input.str("providerSubscriptionId").filter(|_| input.type_ != "payment.succeeded") else { return Ok(true) };
    let left = if table == "plan_subscriptions" { "provider_subscription_account_id" } else { "NULL" };
    let kept = one(db, &format!("SELECT provider_subscription_id AS id, {left} IS NOT NULL AS moved FROM {table} WHERE account_id = tenancy.account_id() AND id = $1"), &[Param::from(id)]).await?;
    let Some(kept) = kept else { return Ok(true) };
    Ok(kept.str("id").map_or(!input.cancels() || kept.bool("moved") != Some(true), |kept| kept == named))
}

async fn keep_provider_id(db: &Db, kind: &str, id: &str, input: &EventInput) -> Result<(), Error> {
    if let Some(provider_id) = input.str("providerSubscriptionId") {
        db.query(
            "SELECT account_keep_provider_subscription($1, $2, $3, $4)",
            &[Param::from(kind), Param::from(id), Param::from(input.provider.as_str()), Param::from(provider_id)],
        )
        .await?;
    }
    Ok(())
}

async fn signup_event(ctx: &Ctx, db: &Db, input: &EventInput, signup: Option<SignupRow>) -> Result<Value, Error> {
    let Some(signup) = signup.filter(|s| s.payment_account_id.as_deref() == Some(input.payment_account_id.as_str()) && input.type_ == "payment.succeeded") else {
        return Ok(not_applied(ctx));
    };
    let plan = one(
        db,
        "SELECT name, approve_signups, snapshot_id, price FROM client_plans WHERE account_id = tenancy.account_id() AND id = $1",
        &[Param::from(signup.client_plan_id.as_str())],
    )
    .await?;
    let currency = input
        .str("currency")
        .or_else(|| plan.as_ref().and_then(|p| p.value("price").get("currency").and_then(Value::as_str).map(str::to_owned)))
        .unwrap_or_else(|| "USD".to_owned());
    let paid = one(
        db,
        "SELECT account_accept_signup_payment($1, $2, $3, $4, $5, $6, $7::jsonb) AS outcome",
        &[
            Param::from(signup.id.as_str()),
            Param::from(input.provider.as_str()),
            Param::from(input.event_id.as_str()),
            Param::from(input.str("paymentId")),
            Param::from(int_of(input.data.get("amountMicros"))),
            Param::from(currency),
            Param::from(saved_card(&input.data)),
        ],
    )
    .await?;
    let outcome = paid.and_then(|r| r.str("outcome"));
    if matches!(outcome.as_deref(), Some("capacity-refused") | Some("return-payment")) {
        let fresh = outcome.as_deref() == Some("capacity-refused");
        if fresh {
            ctx.activity.event(account_event("client-plans.signup.capacity-refused", json!({ "signupId": signup.id, "clientPlanId": signup.client_plan_id, "checkoutId": signup.checkout_id })));
        }
        return Ok(give_back(ctx, "The agency could not open a business for this payment.", fresh));
    }
    let paid_again = outcome.as_deref() == Some("paid-again");
    let Some(plan) = plan.filter(|_| paid_again || outcome.as_deref() == Some("paid")) else { return Ok(not_applied(ctx)) };
    let paid_period_end = paid_until(input).map(iso_ms);
    db.query(
        "UPDATE plan_signups SET paid_period_end = greatest(paid_period_end, $2::timestamptz) WHERE account_id = tenancy.account_id() AND id = $1",
        &[Param::from(signup.id.as_str()), Param::from(paid_period_end.clone())],
    )
    .await?;
    if paid_again {
        ctx.activity.event(account_event("client-plans.signup.paid-again", json!({ "signupId": signup.id, "clientPlanId": signup.client_plan_id })));
        return Ok(applied());
    }
    if plan.bool("approve_signups") == Some(true) {
        ctx.activity.event(account_event(
            "client-plans.signup.paid",
            json!({ "signupId": signup.id, "clientPlanId": signup.client_plan_id, "approvalNeeded": true, "attention": signup_approval_attention(&signup, &plan.string("name")) }),
        ));
        return Ok(applied());
    }
    let made = if plan.str("snapshot_id").is_none() {
        let mut paid_signup = signup.clone();
        paid_signup.paid_at = Some(iso_ms(ctx.now()));
        paid_signup.paid_period_end = paid_period_end;
        Some(complete_signup(ctx, &paid_signup, false).await?)
    } else {
        None
    };
    if let Some((_, subscription_id)) = &made {
        keep_provider_id(db, "plan", subscription_id, input).await?;
    }
    let sub_account_id = made.as_ref().and_then(|(client, _)| client.get("id").cloned()).unwrap_or(Value::Null);
    ctx.activity.event(account_event(
        "client-plans.signup.paid",
        json!({ "signupId": signup.id, "clientPlanId": signup.client_plan_id, "approvalNeeded": false, "subAccountId": sub_account_id, "setUp": true }),
    ));
    Ok(applied())
}

async fn held_subscription(db: &Db, data: &Map<String, Value>) -> Result<Option<String>, Error> {
    let provider_id = str_of(data.get("providerSubscriptionId"));
    let checkout_id = str_of(data.get("checkoutId"));
    if provider_id.is_none() && checkout_id.is_none() {
        return Ok(None);
    }
    let found = one(
        db,
        "SELECT id FROM plan_subscriptions WHERE account_id = tenancy.account_id() AND (provider_subscription_id = $1 OR signup_checkout_id = $2)
      ORDER BY provider_subscription_id = $1 DESC NULLS LAST, created_at DESC LIMIT 1",
        &[Param::from(provider_id), Param::from(checkout_id)],
    )
    .await?;
    Ok(found.and_then(|r| r.str("id")))
}

fn same_resale(a: (&str, &Value, &Value), b: (&str, &Value, &Value)) -> bool {
    stringify(&json!([a.0, a.1, a.2])) == stringify(&json!([b.0, b.1, b.2]))
}

async fn resale_event(ctx: &Ctx, db: &Db, input: &EventInput, by: &str, value: &str) -> Result<Option<Value>, Error> {
    if by == "id" && !is_uuid(value) {
        return Ok(None);
    }
    let found = one(db, &format!("SELECT sub_account_id FROM resale_subscriptions WHERE account_id = tenancy.account_id() AND {by} = $1"), &[Param::from(value)]).await?;
    let Some(found) = found else { return Ok(None) };
    let client = load_client(db, &found.string("sub_account_id"), LoadOptions { lock: true, trash: true }).await?;
    let row = one(
        db,
        &format!(
            "SELECT id, product_key, status, price, next_price, current_period_end, cancel_at, payment_account_id, version::text AS version FROM resale_subscriptions
      WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND {by} = $2 FOR UPDATE"
        ),
        &[Param::from(client.id.as_str()), Param::from(value)],
    )
    .await?;
    let Some(row) = row else { return Ok(None) };
    let row_id = row.string("id");
    let product_key = row.string("product_key");
    let status = row.string("status");
    if input.type_ == "payment.succeeded" && status == "ended" && !paid_and_had(ctx, input, row.str("cancel_at").as_deref(), row.str("current_period_end").as_deref()) {
        return Ok(Some(give_back(ctx, &format!("{product_key} had ended before this payment."), false)));
    }
    let taken_by = match row.str("payment_account_id") {
        Some(p) => Some(p),
        None => brand_payment_account(ctx, &client.brand_id).await?,
    };
    if taken_by.as_deref() != Some(input.payment_account_id.as_str()) || !about_the_kept(db, "resale_subscriptions", &row_id, input).await? {
        return Ok(Some(not_applied(ctx)));
    }
    if input.new_inquiry() {
        return Ok(Some(kept(ctx, applied())));
    }
    keep_provider_id(db, "resale", &row_id, input).await?;
    let money = ledger_kind(&input.type_);
    let price = row.value("price");
    let next_price = row.value("next_price");
    let currency = price.get("currency").and_then(Value::as_str).unwrap_or("USD").to_owned();
    if settled(db, &row_id, input, "resale").await? {
        return Ok(Some(not_applied(ctx)));
    }
    let recorded = match money {
        None => false,
        Some(kind) => record_payment(ctx, db, &row_id, LinePlace::SubAccount(client.id.clone()), &currency, input, kind, "resale").await?,
    };
    if money.is_some() && !recorded {
        return Ok(Some(not_applied(ctx)));
    }
    if only_money(input) {
        if input.is("laterOwed") {
            charge_our_price(ctx, input, &client, &product_key, &row_id, &currency).await?;
        }
        return Ok(Some(applied()));
    }
    if let Some(end) = paid_until(input).filter(|_| input.type_ == "payment.succeeded") {
        db.query(
            "UPDATE resale_subscriptions SET current_period_end = greatest(current_period_end, $3::timestamptz) WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND id = $2",
            &[Param::from(client.id.as_str()), Param::from(row_id.as_str()), Param::from(iso_ms(end))],
        )
        .await?;
    }
    let canceled = input.cancels();
    let attention = format!("reselling:subscription:{row_id}");
    let charged = if input.type_ == "payment.succeeded" { charge_our_price(ctx, input, &client, &product_key, &row_id, &currency).await? } else { false };
    let cancel_at = row.str("cancel_at");
    let mut next: Option<(String, Value, Value, Option<String>)> = None;
    if input.type_ == "payment.succeeded" && status != "ended" {
        let renewal = status == "active" || status == "past-due";
        let next_status = if status == "cancelling" { "cancelling" } else { "active" }.to_owned();
        next = Some(if renewal && !next_price.is_null() {
            (next_status, next_price.clone(), Value::Null, cancel_at.clone())
        } else {
            (next_status, price.clone(), next_price.clone(), cancel_at.clone())
        });
        if status == "past-due" {
            ctx.activity.event(sub_account_event("reselling.payment-recovered", &client.id, json!({ "subscriptionId": row_id, "attentionResolved": attention })));
        }
    } else if input.type_ == "payment.failed" && (status == "active" || status == "past-due") {
        next = Some(("past-due".to_owned(), price.clone(), next_price.clone(), cancel_at.clone()));
        ctx.activity.event(sub_account_event(
            "reselling.payment-failed",
            &client.id,
            json!({
                "subscriptionId": row_id,
                "attention": {
                    "key": attention,
                    "kind": "reselling",
                    "title": format!("The payment for {product_key} failed"),
                    "detail": format!("{} Update the card on file.", why_unpaid(input, &client.time_zone)),
                    "about": { "kind": RESALE_KIND, "id": row_id },
                    "right": { "module": "reselling", "action": "manage-settings" },
                },
            }),
        ));
    } else if canceled && status != "ended" {
        next = Some(("ended".to_owned(), price.clone(), next_price.clone(), Some(cancel_at.clone().unwrap_or_else(|| iso_ms(ctx.now())))));
    }
    let Some((next_status, next_paid, next_next, next_cancel)) = next.filter(|n| !same_resale((&n.0, &n.1, &n.2), (&status, &price, &next_price))) else {
        return Ok(Some(if charged || recorded { applied() } else { not_applied(ctx) }));
    };
    let written = one(
        db,
        "UPDATE resale_subscriptions SET status = $3, price = $4, next_price = $5, cancel_at = $6, version = version + 1
      WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND id = $2 RETURNING version::text AS version",
        &[
            Param::from(client.id.as_str()),
            Param::from(row_id.as_str()),
            Param::from(next_status.as_str()),
            Param::from(stringify(&next_paid)),
            Param::from((!next_next.is_null()).then(|| stringify(&next_next))),
            Param::from(next_cancel),
        ],
    )
    .await?;
    let before_version = row.i64("version").unwrap_or(0);
    let mut line = ChangeLine::new(
        RESALE_KIND,
        &row_id,
        Some(json_object(&json!({ "status": status, "price": price, "nextPrice": next_price }))),
        Some(json_object(&json!({ "status": next_status, "price": next_paid, "nextPrice": next_next }))),
        Some(before_version),
        written.and_then(|w| w.i64("version")).unwrap_or(before_version),
    );
    line.sub_account = LinePlace::of(Some(client.id.clone()));
    ctx.activity.change(line);
    if next_status != status {
        subscription_changed(ctx, &row_id, &product_key, &next_status, &client.id);
    }
    Ok(Some(applied()))
}

async fn charge_our_price(ctx: &Ctx, input: &EventInput, client: &ClientRow, product_key: &str, subscription_id: &str, currency: &str) -> Result<bool, Error> {
    let Some(product) = PRODUCTS.iter().find(|p| p.key == product_key) else { return Ok(false) };
    let interval = if paid_until(input).is_some_and(|end| end > ctx.now() + 180 * DAY_MS) { "year" } else { "month" };
    let payment_id = input.str("paymentId");
    let charge_reference = match payment_id.filter(|p| !p.chars().all(|c| c == ' ')) {
        None => input.event_id.clone(),
        Some(payment_id) => {
            let parts = json!([
                ctx.tenant.account_id,
                input.payment_account_id,
                subscription_id,
                payment_id,
                int_of(input.data.get("amountMicros")),
                input.str("currency").unwrap_or_else(|| currency.to_owned()),
            ]);
            format!("receipt-{}", sha256_hex(&stringify(&parts)))
        }
    };
    let result = ctx
        .tools()
        .call(
            "billing.resale.charge",
            json!({
                "provider": input.provider,
                "eventId": charge_reference,
                "subAccountId": client.id,
                "product": product.title,
                "price": our_price(product, interval),
                "interval": interval,
            }),
        )
        .await?;
    match result {
        CallResult::Err(error) if error.code == ErrorCode::UnknownTool => Ok(false),
        CallResult::Err(error) => Err(error.into()),
        CallResult::Ok { data, .. } => Ok(!matches!(data.get("invoice"), Some(Value::Null))),
    }
}

async fn ask_to_pay(ctx: &Ctx, db: &Db, sub: &SubscriptionRow, client: &ClientRow, event: &str, what: &str, why: Option<String>, mailed: Option<String>) -> Result<(), Error> {
    let plan = subscribers_plan(db, &sub.client_plan_id, false).await?.name.clone();
    let mut purchaser = verified_purchaser(db, &client.id, &sub.id).await?;
    if let Some(id) = &purchaser {
        let role = role_of(db, &Place::new(client.id.clone(), ctx.tenant.account_id.clone()), id).await?;
        purchaser = purchaser.filter(|_| role.is_some_and(|role| allows(&role, "client-plans", RoleAction::View)));
    }
    let payers = db
        .query(
            "SELECT r.user_id::text AS id FROM sub_account_user_roles r JOIN users u ON u.account_id = r.account_id AND u.id = r.user_id
      WHERE r.account_id = tenancy.account_id() AND r.sub_account_id = $1 AND (r.built_in = 'owner' OR r.user_id::text = $2) AND u.deactivated_at IS NULL ORDER BY r.user_id",
            &[Param::from(client.id.as_str()), Param::from(purchaser)],
        )
        .await?
        .iter()
        .map(|r| r.string("id"))
        .collect::<Vec<_>>();
    let locked = client.paused_at.is_some() && pause_waits_for(db, client, "past-due").await?.is_none();
    let sees = match (locked, payers.is_empty()) {
        (true, _) => "It is paused, so it can pay once you resume it.",
        (_, true) => "Nobody there can pay it yet. Send them the payment link from the client's Plan.",
        _ => "The client can pay it in Billing. You can also send them the payment link from the client's Plan.",
    };
    let detail = why.into_iter().chain(["Pay it in Billing, with any card.".to_owned()]).collect::<Vec<_>>().join(" ");
    let mut data = json!({
        "subscriptionId": sub.id,
        "attention": {
            "key": late_key(&sub.id),
            "kind": "client-plans",
            "title": format!("{}: the payment for {plan} {what}", client.name),
            "detail": detail,
            "accountSees": sees,
            "about": { "kind": "plan-subscription", "id": sub.id },
            "fix": { "label": "Open Billing", "tool": null, "input": null, "url": fix_page(Some(&client.id), "settings/billing") },
            "right": { "module": "client-plans", "action": "edit" },
        },
    });
    if let Some(amount) = mailed.filter(|_| !locked) {
        data["notify"] = json!({
            "userIds": payers,
            "kind": "client-plans.payment-failed",
            "title": format!("Your payment for {plan} {what}"),
            "body": format!("{amount} for {} is still open. You can pay it now, with any card.", client.name),
        });
    }
    ctx.activity.event(sub_account_event(event, &client.id, data));
    Ok(())
}

async fn tell_payment_failed(ctx: &Ctx, db: &Db, sub: &SubscriptionRow, client: &ClientRow, input: &EventInput) -> Result<(), Error> {
    let tries = one(
        db,
        "SELECT count(*) AS tries FROM plan_payments WHERE account_id = tenancy.account_id() AND subscription_kind = 'plan' AND subscription_id = $1
      AND kind = 'failed' AND provider = $2 AND provider_payment_id = $3",
        &[Param::from(sub.id.as_str()), Param::from(input.provider.as_str()), Param::from(input.str("paymentId"))],
    )
    .await?
    .and_then(|r| r.i64("tries"));
    let amount = display(int_of(input.data.get("amountMicros")), &input.str("currency").unwrap_or_else(|| currency_of(&sub.price)));
    ask_to_pay(ctx, db, sub, client, "client-plans.payment-failed", "did not go through", Some(why_unpaid(input, &client.time_zone)), tries.is_none_or(|tries| tries <= 1).then_some(amount)).await
}

async fn runs_at_provider(ctx: &Ctx, db: &Db, sub: &SubscriptionRow) -> Result<Option<bool>, Error> {
    let plan = subscribers_plan(db, &sub.client_plan_id, false).await?;
    let asked = async {
        let terms = provider_terms(db, &plan, &sub.state).await?.from("renewal");
        let refs = provider_references(db, &sub.id, &sub.sub_account_id, &sub.payment_account_id).await?;
        preview_asked(ctx, asked_of(Some(&sub.payment_account_id), &refs, &terms)).await
    };
    match asked.await {
        Ok(seen) => Ok(Some(seen.period_end.is_some())),
        Err(Error::Tool(_)) => Ok(None),
        Err(error) => Err(error),
    }
}

fn row_text(row: &Option<Row>, key: &str) -> Option<String> {
    row.as_ref().and_then(|r| r.str(key)).filter(|v| !v.is_empty())
}

async fn apply(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let input = EventInput::of(&input);
    let checkout_id = input.str("checkoutId");
    let named = input.str("subscriptionId");
    let provider_id = input.str("providerSubscriptionId");
    let mut held = if named.is_none() { held_subscription(db, &input.data).await? } else { None };
    if let (None, None, Some(checkout)) = (&named, &held, &checkout_id) {
        if let Some(resale) = resale_event(&ctx, db, &input, "checkout_id", checkout).await? {
            return Ok(resale);
        }
        let signup = locked_signup(db, false, checkout).await?;
        if signup.as_ref().is_some_and(|s| s.sub_account_id.is_some()) {
            held = held_subscription(db, &input.data).await?;
        }
        if held.is_none() {
            return signup_event(&ctx, db, &input, signup).await;
        }
    }
    let found = match &held {
        Some(id) => Some((id.clone(), "plan".to_owned())),
        None => subscription_id_of(db, &input).await?,
    };
    let subscription_id = found.as_ref().map(|(id, _)| id.clone());
    let sub = match &found {
        Some((id, kind)) if kind != "resale" => locked_subscription(db, id).await?,
        _ => None,
    };
    if sub.is_none() {
        if let Some(subscription_id) = &subscription_id {
            if let Some(resale) = resale_event(&ctx, db, &input, "id", subscription_id).await? {
                return Ok(resale);
            }
        }
    }
    if sub.is_none() && subscription_id.is_none() {
        if let Some(provider_id) = &provider_id {
            if let Some(resale) = resale_event(&ctx, db, &input, "provider_subscription_id", provider_id).await? {
                return Ok(resale);
            }
        }
    }
    if sub.is_none() && input.type_ == "payment.succeeded" {
        let moved = one(
            db,
            "SELECT id, currency FROM public.account_handed_over_subscription($1, $2, $3)",
            &[Param::from(named.clone().or_else(|| subscription_id.clone())), Param::from(provider_id.clone()), Param::from(checkout_id.clone())],
        )
        .await?;
        if let Some(moved) = moved {
            let currency = moved.str("currency").or_else(|| input.str("currency")).unwrap_or_else(|| "USD".to_owned());
            let fresh = record_payment(&ctx, db, &moved.string("id"), LinePlace::Account, &currency, &input, "paid", "plan").await?;
            return Ok(give_back(&ctx, "Its Sub-account was handed over to another Account before this payment.", fresh));
        }
    }
    let Some(sub) = sub else { return Ok(not_applied(&ctx)) };
    let other_account = sub.payment_account_id != input.payment_account_id;
    let earlier = other_account && about_payment(&input.type_) && paid_through(db, &sub.id, &input, "plan").await?;
    if other_account && !earlier {
        return Ok(if input.type_ == "payment.succeeded" {
            give_back(&ctx, "Its Client plan subscription had moved to another Payment account before this payment.", false)
        } else {
            not_applied(&ctx)
        });
    }
    if !earlier {
        if !about_the_kept(db, "plan_subscriptions", &sub.id, &input).await? {
            return Ok(not_applied(&ctx));
        }
        keep_provider_id(db, "plan", &sub.id, &input).await?;
    }
    let kind = ledger_kind(&input.type_);
    let canceled = input.cancels();
    if kind.is_none() && !canceled {
        return Ok(if input.new_inquiry() { kept(&ctx, applied()) } else { not_applied(&ctx) });
    }
    if settled(db, &sub.id, &input, "plan").await? {
        return Ok(not_applied(&ctx));
    }
    if let Some(kind) = kind {
        if !record_payment(&ctx, db, &sub.id, LinePlace::SubAccount(sub.sub_account_id.clone()), &currency_of(&sub.price), &input, kind, "plan").await? {
            return Ok(not_applied(&ctx));
        }
    }
    if kind == Some("paid") && sub.status == "ended" {
        let had = paid_and_had(&ctx, &input, sub.cancel_at.as_deref(), sub.current_period_end.as_deref());
        return Ok(if had { applied() } else { give_back(&ctx, "Its Client plan had ended before this payment.", true) });
    }
    let period_end = paid_until(&input).unwrap_or(0);
    if kind == Some("paid") && sub.status == "cancelling" && sub.cancel_at.as_deref().and_then(date_parse).is_some_and(|at| period_end > at) {
        return Ok(give_back(&ctx, "Its Client plan was cancelled to end before the period this payment is for.", true));
    }
    if only_money(&input) {
        return Ok(applied());
    }
    let attention = late_key(&sub.id);
    let client = load_client(db, &sub.sub_account_id, LoadOptions { lock: false, trash: true }).await?;
    if kind == Some("paid") {
        let history = if sub.status == "awaiting-payment" { restart_history(db, &client.id, &sub.id).await? } else { None };
        let late_pause = sub.status == "past-due" && pause_waits_for(db, &client, "past-due").await?.is_some();
        let restarted = row_text(&history, "restart_pause_id").is_some();
        let assigned = sub.status == "awaiting-payment" && !restarted && pause_waits_for(db, &client, "ended").await?.is_some();
        let mut still_paused = None;
        if late_pause || restarted || assigned {
            let result = one(
                db,
                "SELECT account_resume_paid_restart($1, $2, $3, $4) AS refusal, account_room_for_restart($1) AS room",
                &[Param::from(client.id.as_str()), Param::from(sub.id.as_str()), Param::from(input.provider.as_str()), Param::from(input.event_id.as_str())],
            )
            .await?;
            let refusal = result.as_ref().map(|r| r.str("refusal"));
            let refused = refusal.as_ref().is_none_or(Option::is_some);
            let no_room = result.as_ref().and_then(|r| r.bool("room")) == Some(false);
            if refused && (restarted || (assigned && no_room)) {
                let ended = SubscriptionState { status: "ended".to_owned(), cancel_at: Some(iso_ms(ctx.now())), ..sub_state(&sub.state) };
                move_to(&ctx, db, &sub, &ended).await?;
                let reason = refusal.flatten().unwrap_or_else(|| "The business could not be reopened.".to_owned());
                return Ok(give_back(&ctx, &reason, true));
            }
            if refused {
                still_paused = refusal.flatten();
            } else {
                let resumed = crate::store::ClientState { paused_at: None, ..state_of(&client.state) };
                let version = write_client(db, &client.id, &resumed).await?;
                log_client(&ctx, &client.id, Some((&client.state, client.version)), (Some(&resumed), version), true);
            }
        }
        let plan = subscribers_plan(db, &sub.client_plan_id, false).await?;
        let ours = sub.current_period_end.as_deref().and_then(date_parse);
        let renewal = ours.is_some_and(|ours| ours != period_end);
        if renewal {
            let payment_id = input.str("paymentId").unwrap_or_else(|| input.event_id.clone());
            let currency = input.str("currency").unwrap_or_else(|| currency_of(&sub.price));
            report_unconfirmed_seat_payment(&ctx, &sub, &client.name, &payment_id, int_of(input.data.get("amountMicros")), &currency).await?;
        }
        let trial = sub.status == "awaiting-payment" && input.is("trial");
        let mut paid_up = SubscriptionState {
            status: if sub.status == "cancelling" || (sub.status == "trialing" && ours == Some(period_end)) { sub.status.clone() } else { (if trial { "trialing" } else { "active" }).to_owned() },
            current_period_end: Some(iso_ms(period_end)),
            ..sub_state(&sub.state)
        };
        if renewal {
            paid_up.seats = sub.seats_at_renewal.or(sub.seats);
            paid_up.seats_at_renewal = None;
        }
        let next = if !trial && (sub.current_period_end.is_none() || renewal) {
            let (price, coupon) = coupon_after_paid_period(&plan.interval, &paid_up.price, paid_up.coupon.as_ref());
            SubscriptionState { price, coupon, ..paid_up }
        } else {
            paid_up
        };
        if sub.coupon.as_ref().is_some_and(|c| c.get("monthsLeft").and_then(Value::as_f64) != Some(0.0)) {
            expired_coupon_attention(&ctx, &sub.id, &next, &client.name);
        }
        move_to(&ctx, db, &sub, &next).await?;
        if next.current_period_end != sub.current_period_end {
            let place = NestedCallOptions { sub_account_id: Some(sub.sub_account_id.clone()), ..NestedCallOptions::default() };
            ctx.tools().call_with(SEATS_PLAN_TOOL, json!({ "subscriptionId": sub.id }), place.clone()).await?.into_result()?;
            if trial {
                ctx.tools().call_with(PERIOD_END_PLAN_TOOL, json!({ "subscriptionId": sub.id }), place).await?.into_result()?;
            }
        }
        if sub.status == "past-due" {
            ctx.activity.event(account_event("client-plans.payment-recovered", json!({ "subscriptionId": sub.id, "attentionResolved": attention })));
            let mut recovered = json!({ "subscriptionId": sub.id, "attentionResolved": [attention, trial_unpaid_key(&sub.id)] });
            if let Some(reason) = still_paused {
                recovered["attentionResolved"] = json!(trial_unpaid_key(&sub.id));
                recovered["attention"] = json!({
                    "key": attention,
                    "kind": "client-plans",
                    "title": format!("{} has paid and is still paused", client.name),
                    "detail": reason,
                    "about": { "kind": "plan-subscription", "id": sub.id },
                    "right": { "module": "clients", "action": "edit" },
                });
            }
            ctx.activity.event(sub_account_event("client-plans.payment-recovered", &sub.sub_account_id, recovered));
        }
        if sub.current_period_end.is_none() && sub.override_price.is_some() {
            special_price_at_provider(&ctx, db, &sub.id, &next, input.str("providerSubscriptionId"), &client.name).await?;
        }
    } else if kind == Some("failed") && ["active", "past-due", "trialing"].contains(&sub.status.as_str()) {
        move_to(&ctx, db, &sub, &SubscriptionState { status: "past-due".to_owned(), ..sub_state(&sub.state) }).await?;
        tell_payment_failed(&ctx, db, &sub, &client, &input).await?;
    } else if canceled && sub.status != "ended" {
        end_subscription(&ctx, db, &sub, &client).await?;
    } else if kind.is_none() {
        return Ok(not_applied(&ctx));
    }
    Ok(applied())
}

fn apply_tool() -> Tool {
    account_tool(Tool {
        name: PLAN_EVENTS_TOOL,
        title: "Apply a payment provider's event to a Client plan subscription",
        description: "For the payment provider's signed events only, handed on by payments.events.receive: a Client plan subscription's payment makes it active for its next period (the first, on a page with a free trial, starts the trial), a failed one past due while the provider retries, a refund is recorded against the payment it returns, and a subscription the provider cancelled ends and pauses its Sub-account. A paid sign-up's checkout makes its Sub-account (or waits for approval), and a resold product's subscription goes on, past due or off the same way. Each event applies once.",
        input: z::object([
            ("provider", z::string().min(1)),
            ("paymentAccountId", z::string().min(1)),
            ("eventId", z::string().min(1)),
            ("type", z::string().min(1)),
            ("data", z::record(z::string(), z::unknown())),
        ]),
        output: z::object([("applied", z::boolean()), ("refund", z::object([("reason", z::string())]).optional())]),
        tables: vec!["plan_subscriptions", "plan_payments", "client_settings", "plan_signups", "resale_subscriptions"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("What the payment provider reported happened at the provider; a later event of its moves the subscription again."),
        principals: vec![PrincipalKind::Provider],
        permission: Permission { module: "client-plans", action: RoleAction::Edit },
        includes: vec![SUBSCRIPTION_CHANGE],
        examples: vec![json!({
            "provider": "fake",
            "paymentAccountId": EXAMPLE_ID,
            "eventId": "evt_1",
            "type": "payment.succeeded",
            "data": { "subscriptionId": EXAMPLE_ID, "paymentId": "pay_1", "amountMicros": 99_000_000, "currency": "USD" },
        })],
        handler: handler(apply),
        ..defaults()
    })
}

async fn period_end(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let event: DueEvent = serde_json::from_value(input).map_err(|e| Error::other(e.to_string()))?;
    let none = json!({ "subscriptionId": event.record_id, "status": null });
    let here = ctx.tenant.sub_account_id.clone();
    if !take_due(db, &event.event_id).await? {
        return Ok(kept(&ctx, none));
    }
    let (Some(record_id), Some(here)) = (event.record_id.clone(), here) else { return Ok(kept(&ctx, none)) };
    let kind = event.data.get("kind").and_then(Value::as_str).filter(|k| ["trial", "renewal", "cancel", "change"].contains(k)).unwrap_or_default().to_owned();
    let at = event.data.get("at").and_then(Value::as_str).unwrap_or_default().to_owned();
    let client = load_client(db, &here, LoadOptions { lock: true, trash: true }).await?;
    let sub = subscriptions_by_id(db, &[record_id]).await?.into_iter().find(|s| s.sub_account_id == here);
    if let (Some(sub), "change") = (&sub, kind.as_str()) {
        return look_up(&ctx, db, sub.clone(), event.data.get("tries").and_then(Value::as_i64).unwrap_or(0)).await;
    }
    let Some(sub) = sub.filter(|s| match kind.as_str() {
        "trial" => s.status == "trialing" && s.current_period_end.as_deref() == Some(at.as_str()),
        "renewal" => s.status == "active" && s.current_period_end.as_deref() == Some(at.as_str()),
        "cancel" => s.status == "cancelling" && s.cancel_at.as_deref() == Some(at.as_str()),
        _ => false,
    }) else {
        return Ok(kept(&ctx, none));
    };
    let grace = if kind == "cancel" { CANCEL_GRACE_MS } else { TRIAL_GRACE_MS };
    if date_parse(&at).is_some_and(|ms| ms + grace > ctx.now()) {
        keep_period_ends(&ctx, db, &sub.id, &sub.status, sub.current_period_end.as_deref(), sub.cancel_at.as_deref()).await?;
        return Ok(kept(&ctx, none));
    }
    if kind == "cancel" {
        end_subscription(&ctx, db, &sub, &client).await?;
        return Ok(json!({ "subscriptionId": sub.id, "status": "ended" }));
    }
    let runs = runs_at_provider(&ctx, db, &sub).await?;
    if kind == "renewal" && runs != Some(false) {
        plan_period_event(&ctx, db, &sub.id, "renewal", json!({ "kind": "renewal", "at": at }), ctx.now() + DAY_MS).await?;
        return Ok(kept(&ctx, none));
    }
    move_to(&ctx, db, &sub, &SubscriptionState { status: "past-due".to_owned(), ..sub_state(&sub.state) }).await?;
    if runs == Some(false) {
        let plan = subscribers_plan(db, &sub.client_plan_id, false).await?;
        let cost = provider_terms(db, &plan, &sub.state).await?.cost;
        ask_to_pay(&ctx, db, &sub, &client, "client-plans.payment-due", "is due", None, Some(display(int_of(cost.get("amountMicros")), &currency_of(&cost)))).await?;
        return Ok(json!({ "subscriptionId": sub.id, "status": "past-due" }));
    }
    ctx.activity.event(sub_account_event(
        "client-plans.trial-unpaid",
        &here,
        json!({
            "subscriptionId": sub.id,
            "attention": {
                "key": trial_unpaid_key(&sub.id),
                "kind": "client-plans",
                "title": format!("{}'s trial ended and the payment provider has reported no payment for it", client.name),
                "detail": "Its Client plan is past due until the provider reports its first charge paid.",
                "about": { "kind": "plan-subscription", "id": sub.id },
                "right": { "module": "client-plans", "action": "edit" },
            },
        }),
    ));
    Ok(json!({ "subscriptionId": sub.id, "status": "past-due" }))
}

fn period_end_tool() -> Tool {
    account_tool(Tool {
        name: PERIOD_END_TOOL,
        title: "Move a Client plan on at the end of its trial, paid period or cancelAt",
        description: "For the platform's timers only: a trial whose first charge the payment provider has not reported some hours after it ended goes past due, with a Needs attention item; so does a subscription that moved to another Payment account, once its paid period is over and the provider runs none for it there, and its Owner or verified purchaser is asked to pay; a cancelled Client plan whose cancelAt has come ends and its Sub-account pauses, as the provider's own cancel does (which then changes nothing); a change of plan that the payment provider did not answer is looked up there, and saved here if it was made. A subscription that moved on meanwhile is left as it is.",
        input: due_event(),
        output: z::object([("subscriptionId", id().nullable()), ("status", z::string().nullable())]),
        scope: ToolScope::SubAccount,
        principals: vec![PrincipalKind::System],
        tables: vec!["plan_subscriptions", "client_settings"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("What the provider would have reported; its next event moves the subscription again, and a plan that ended is assigned again."),
        permission: Permission { module: "client-plans", action: RoleAction::Edit },
        platform_calls: vec![SUBSCRIPTION_PREVIEW],
        examples: vec![json!({
            "eventId": EXAMPLE_ID,
            "type": PERIOD_END_DUE,
            "recordKind": "plan-subscription",
            "recordId": EXAMPLE_ID,
            "data": { "kind": "cancel", "at": "2027-01-04T10:00:00.000Z" },
            "activityId": null,
            "occurredAt": "2027-01-04T10:00:00.000Z",
        })],
        handler: handler(period_end),
        ..defaults()
    })
}

pub fn tools() -> Vec<Tool> {
    vec![apply_tool(), period_end_tool()]
}

pub fn register(module: Module) -> Module {
    module
}

pub fn provide(_platform: &Platform) {}
