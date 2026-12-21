// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{BusinessEventInput, CallResult, ChangeLine, Ctx, NestedCallOptions, Place as LinePlace};
use madops_base::db::{Db, Param, Row};
use madops_base::error::{Error, ErrorCode};
use madops_base::identity::crypto::sha256_hex;
use madops_base::js::date_parse;
use madops_base::json::{iso_ms, stringify};
use madops_base::record::{EXAMPLE_ID, db_of, json_object, kept, one};
use madops_base::seams::engine::{DueEvent, due_event, take_due};
use madops_base::shared::js::{civil_from_days, make_day};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolScope, UndoRule, handler};
use madops_base::z;
use madops_base::{Module, Platform};
use serde_json::{Map, Value, json};

use super::plans::{
    CANCEL_GRACE_MS, PERIOD_END_DUE, PERIOD_END_TOOL, SEATS_PLAN_TOOL, TRIAL_GRACE_MS, complete_signup, coupon_after_paid_period, currency_of, expired_coupon_attention, held_plan,
    keep_period_ends, locked_signup, provider_references, provider_terms, signup_approval_attention,
};
use super::reselling::{PRODUCTS, RESALE_KIND, brand_payment_account, subscription_changed};
use crate::plan_store::{SubscriptionRow, SubscriptionState, log_subscription, sub_state, subscribers_plan, subscriptions_by_id, write_subscription};
use crate::seat_renewal::report_unconfirmed_seat_payment;
use crate::shapes::{account_tool, defaults, id};
use crate::store::{ClientRow, DAY_MS, LoadOptions, load_client, log_client, state_of, write_client};
use crate::subscription_pages::{ChangeOptions, SUBSCRIPTION_CHANGE, change_at_provider};
use crate::subscription_restart::restart_history;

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

    fn str(&self, key: &str) -> Option<String> {
        str_of(self.data.get(key))
    }
}

async fn paid_through(db: &Db, subscription_id: &str, payment_id: Option<&str>, input: &EventInput) -> Result<bool, Error> {
    let Some(payment_id) = payment_id else { return Ok(false) };
    let found = db
        .query(
            "SELECT 1 FROM plan_payments WHERE account_id = tenancy.account_id() AND subscription_kind = 'plan' AND subscription_id = $1
      AND kind = 'paid' AND provider_payment_id = $2 AND payment_account_id::text = $3 AND provider = $4 LIMIT 1",
            &[Param::from(subscription_id), Param::from(payment_id), Param::from(input.payment_account_id.as_str()), Param::from(input.provider.as_str())],
        )
        .await?;
    Ok(!found.is_empty())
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

fn add_year(ms: i64) -> i64 {
    let days = ms.div_euclid(DAY_MS);
    let time = ms.rem_euclid(DAY_MS);
    let (year, month, day) = civil_from_days(days);
    make_day(year + 1, month - 1, day) * DAY_MS + time
}

async fn next_period_end(db: &Db, sub: &SubscriptionRow, now: i64, data: &Map<String, Value>) -> Result<String, Error> {
    if let Some(said) = str_of(data.get("periodEnd")).and_then(|s| date_parse(&s)) {
        return Ok(iso_ms(said));
    }
    let plan = one(db, "SELECT interval FROM client_plans WHERE account_id = tenancy.account_id() AND id = $1", &[Param::from(sub.client_plan_id.as_str())]).await?;
    let from = now.max(sub.current_period_end.as_deref().map_or(0, |end| date_parse(end).unwrap_or(0)));
    let end = if plan.and_then(|p| p.str("interval")).as_deref() == Some("year") { add_year(from) } else { from + 30 * DAY_MS };
    Ok(iso_ms(end))
}

async fn move_to(ctx: &Ctx, db: &Db, sub: &SubscriptionRow, next: &SubscriptionState) -> Result<(), Error> {
    if stringify(&sub.state.to_json()) == stringify(&sub_state(next).to_json()) {
        return Ok(());
    }
    let version = write_subscription(db, &sub.id, next, None).await?;
    log_subscription(ctx, &sub.id, Some((&sub.state, sub.version)), (next, version));
    Ok(())
}

fn account_event(type_: &str, data: Value) -> BusinessEventInput {
    let mut e = BusinessEventInput::new(type_, json_object(&data));
    e.sub_account = LinePlace::Account;
    e
}

fn sub_account_event(type_: &str, sub_account_id: &str, data: Value) -> BusinessEventInput {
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
        change_at_provider(ctx, Some(&sub.payment_account_id), &refs, &terms.from("renewal"), ChangeOptions { held: held_plan(id, &sub.status, client_name), ..ChangeOptions::default() }).await
    }
    .await;
    if let Err(error) = tried {
        ctx.activity.event(account_event(
            "client-plans.provider-not-changed",
            json!({
                "subscriptionId": id,
                "attention": {
                    "key": format!("client-plans:provider-price:{id}"),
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

fn trial_unpaid_key(subscription_id: &str) -> String {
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

async fn signup_event(ctx: &Ctx, db: &Db, input: &EventInput, checkout_id: &str) -> Result<Value, Error> {
    let signup = locked_signup(db, false, checkout_id).await?;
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
            ctx.activity.event(account_event("client-plans.signup.capacity-refused", json!({ "signupId": signup.id, "clientPlanId": signup.client_plan_id, "checkoutId": checkout_id })));
        }
        return Ok(give_back(ctx, "The agency could not open a business for this payment.", fresh));
    }
    let Some(plan) = plan.filter(|_| outcome.as_deref() == Some("paid")) else { return Ok(not_applied(ctx)) };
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
            "SELECT id, product_key, status, price, next_price, cancel_at, payment_account_id, version::text AS version FROM resale_subscriptions
      WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND {by} = $2 FOR UPDATE"
        ),
        &[Param::from(client.id.as_str()), Param::from(value)],
    )
    .await?;
    let Some(row) = row else { return Ok(None) };
    let row_id = row.string("id");
    let product_key = row.string("product_key");
    let status = row.string("status");
    if input.type_ == "payment.succeeded" && status == "ended" {
        return Ok(Some(give_back(ctx, &format!("{product_key} had ended before this payment."), false)));
    }
    let taken_by = match row.str("payment_account_id") {
        Some(p) => Some(p),
        None => brand_payment_account(ctx, &client.brand_id).await?,
    };
    if taken_by.as_deref() != Some(input.payment_account_id.as_str()) {
        return Ok(Some(not_applied(ctx)));
    }
    keep_provider_id(db, "resale", &row_id, input).await?;
    let money = ledger_kind(&input.type_);
    let price = row.value("price");
    let next_price = row.value("next_price");
    let currency = price.get("currency").and_then(Value::as_str).unwrap_or("USD").to_owned();
    let recorded = match money {
        None => false,
        Some(kind) => record_payment(ctx, db, &row_id, LinePlace::SubAccount(client.id.clone()), &currency, input, kind, "resale").await?,
    };
    if money.is_some() && !recorded {
        return Ok(Some(not_applied(ctx)));
    }
    if money.is_some() && about_payment(&input.type_) {
        return Ok(Some(applied()));
    }
    let canceled = input.type_ == "subscription.updated" && input.str("status").as_deref() == Some("canceled");
    let attention = format!("reselling:subscription:{row_id}");
    let charged = if input.type_ == "payment.succeeded" && status != "ended" { charge_our_price(ctx, db, input, &client, &product_key, &row_id, &currency).await? } else { false };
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
    } else if input.type_ == "payment.failed" && status == "active" {
        next = Some(("past-due".to_owned(), price.clone(), next_price.clone(), cancel_at.clone()));
        ctx.activity.event(sub_account_event(
            "reselling.payment-failed",
            &client.id,
            json!({
                "subscriptionId": row_id,
                "attention": {
                    "key": attention,
                    "kind": "reselling",
                    "title": format!("The payment for {product_key} failed; the provider retries it"),
                    "detail": "Update the card on file before the retries run out",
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

async fn charge_our_price(ctx: &Ctx, db: &Db, input: &EventInput, client: &ClientRow, product_key: &str, subscription_id: &str, currency: &str) -> Result<bool, Error> {
    let Some(product) = PRODUCTS.iter().find(|p| p.key == product_key) else { return Ok(false) };
    let priced = one(
        db,
        "SELECT interval FROM resale_prices WHERE account_id = tenancy.account_id() AND product_key = $1 AND brand_id = $2",
        &[Param::from(product_key), Param::from(client.brand_id.as_str())],
    )
    .await?;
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
                "price": { "amountMicros": product.our_price_micros, "currency": "USD" },
                "interval": priced.and_then(|p| p.str("interval")).unwrap_or_else(|| "month".to_owned()),
            }),
        )
        .await?;
    match result {
        CallResult::Err(error) if error.code == ErrorCode::UnknownTool => Ok(false),
        CallResult::Err(error) => Err(error.into()),
        CallResult::Ok { data, .. } => Ok(!matches!(data.get("invoice"), Some(Value::Null))),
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
    let held = if named.is_none() { held_subscription(db, &input.data).await? } else { None };
    if let (None, None, Some(checkout)) = (&named, &held, &checkout_id) {
        if let Some(resale) = resale_event(&ctx, db, &input, "checkout_id", checkout).await? {
            return Ok(resale);
        }
        return signup_event(&ctx, db, &input, checkout).await;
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
    let earlier = other_account && about_payment(&input.type_) && paid_through(db, &sub.id, input.str("paymentId").as_deref(), &input).await?;
    if other_account && !earlier {
        return Ok(if input.type_ == "payment.succeeded" {
            give_back(&ctx, "Its Client plan subscription had moved to another Payment account before this payment.", false)
        } else {
            not_applied(&ctx)
        });
    }
    if !earlier {
        keep_provider_id(db, "plan", &sub.id, &input).await?;
    }
    let kind = ledger_kind(&input.type_);
    let canceled = input.type_ == "subscription.updated" && input.str("status").as_deref() == Some("canceled");
    if kind.is_none() && !canceled {
        return Ok(not_applied(&ctx));
    }
    if let Some(kind) = kind {
        if !record_payment(&ctx, db, &sub.id, LinePlace::SubAccount(sub.sub_account_id.clone()), &currency_of(&sub.price), &input, kind, "plan").await? {
            return Ok(not_applied(&ctx));
        }
    }
    if kind == Some("paid") && sub.status == "ended" {
        return Ok(give_back(&ctx, "Its Client plan had ended before this payment.", true));
    }
    if kind == Some("paid") && sub.status == "cancelling" {
        if let Some(cancel_at) = &sub.cancel_at {
            let period_end = next_period_end(db, &sub, ctx.now(), &input.data).await?;
            if let (Some(end), Some(at)) = (date_parse(&period_end), date_parse(cancel_at)) {
                if end > at {
                    return Ok(give_back(&ctx, "Its Client plan was cancelled to end before the period this payment is for.", true));
                }
            }
        }
    }
    let attention = format!("client-plans:subscription:{}", sub.id);
    let client = load_client(db, &sub.sub_account_id, LoadOptions { lock: false, trash: true }).await?;
    if kind == Some("paid") {
        let history = if sub.status == "awaiting-payment" { restart_history(db, &client.id, &sub.id).await? } else { None };
        if row_text(&history, "restart_pause_id").is_some() {
            let result = one(
                db,
                "SELECT account_resume_paid_restart($1, $2, $3, $4) AS refusal",
                &[Param::from(client.id.as_str()), Param::from(sub.id.as_str()), Param::from(input.provider.as_str()), Param::from(input.event_id.as_str())],
            )
            .await?;
            let refusal = result.as_ref().map(|r| r.str("refusal"));
            if refusal.as_ref().is_none_or(Option::is_some) {
                let ended = SubscriptionState { status: "ended".to_owned(), cancel_at: Some(iso_ms(ctx.now())), ..sub_state(&sub.state) };
                move_to(&ctx, db, &sub, &ended).await?;
                let reason = refusal.flatten().unwrap_or_else(|| "The business could not be reopened.".to_owned());
                return Ok(give_back(&ctx, &reason, true));
            }
            let resumed = crate::store::ClientState { paused_at: None, ..state_of(&client.state) };
            let version = write_client(db, &client.id, &resumed).await?;
            log_client(&ctx, &client.id, Some((&client.state, client.version)), (Some(&resumed), version), true);
        }
        let period_end = next_period_end(db, &sub, ctx.now(), &input.data).await?;
        let renewal = sub.current_period_end.as_deref().is_some_and(|end| match (date_parse(&period_end), date_parse(end)) {
            (Some(next), Some(now)) => next > now,
            _ => false,
        });
        if renewal {
            let payment_id = input.str("paymentId").unwrap_or_else(|| input.event_id.clone());
            let currency = input.str("currency").unwrap_or_else(|| currency_of(&sub.price));
            report_unconfirmed_seat_payment(&ctx, &sub, &payment_id, int_of(input.data.get("amountMicros")), &currency).await?;
        }
        let mut paid_up = SubscriptionState {
            status: if sub.status == "cancelling" { "cancelling" } else { "active" }.to_owned(),
            current_period_end: Some(match &sub.current_period_end {
                Some(end) if !renewal => end.clone(),
                _ => period_end.clone(),
            }),
            ..sub_state(&sub.state)
        };
        if renewal {
            paid_up.seats = sub.seats_at_renewal.or(sub.seats);
            paid_up.seats_at_renewal = None;
        }
        let next = if sub.current_period_end.is_none() || renewal {
            let plan = subscribers_plan(db, &sub.client_plan_id, false).await?;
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
            ctx.tools().call_with(SEATS_PLAN_TOOL, json!({ "subscriptionId": sub.id }), place).await?.into_result()?;
        }
        if sub.status == "past-due" {
            ctx.activity.event(account_event("client-plans.payment-recovered", json!({ "subscriptionId": sub.id, "attentionResolved": attention })));
            ctx.activity.event(sub_account_event("client-plans.payment-recovered", &sub.sub_account_id, json!({ "subscriptionId": sub.id, "attentionResolved": trial_unpaid_key(&sub.id) })));
        }
        if sub.current_period_end.is_none() && sub.override_price.is_some() {
            special_price_at_provider(&ctx, db, &sub.id, &next, input.str("providerSubscriptionId"), &client.name).await?;
        }
    } else if kind == Some("failed") && ["active", "past-due", "trialing"].contains(&sub.status.as_str()) {
        move_to(&ctx, db, &sub, &SubscriptionState { status: "past-due".to_owned(), ..sub_state(&sub.state) }).await?;
        ctx.activity.event(account_event(
            "client-plans.payment-failed",
            json!({
                "subscriptionId": sub.id,
                "attention": {
                    "key": attention,
                    "kind": "client-plans",
                    "title": format!("{}'s Client plan payment failed; the provider retries it", client.name),
                    "about": { "kind": "plan-subscription", "id": sub.id },
                    "right": { "module": "client-plans", "action": "edit" },
                },
            }),
        ));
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
        description: "For the payment provider's signed events only, handed on by payments.events.receive: a Client plan subscription's payment makes it active for its next period, a failed one past due while the provider retries, a refund is recorded against the payment it returns, and a subscription the provider cancelled ends and pauses its Sub-account. A paid sign-up's checkout makes its Sub-account (or waits for approval), and a resold product's subscription goes on, past due or off the same way. Each event applies once.",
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
    let kind = event.data.get("kind").and_then(Value::as_str).filter(|k| *k == "trial" || *k == "cancel").map(str::to_owned);
    let (Some(kind), Some(at)) = (kind, event.data.get("at").and_then(Value::as_str).map(str::to_owned)) else { return Ok(kept(&ctx, none)) };
    let client = load_client(db, &here, LoadOptions { lock: true, trash: true }).await?;
    let sub = subscriptions_by_id(db, &[record_id]).await?.into_iter().find(|s| s.sub_account_id == here);
    let Some(sub) = sub.filter(|s| {
        if kind == "trial" { s.status == "trialing" && s.current_period_end.as_deref() == Some(at.as_str()) } else { s.status == "cancelling" && s.cancel_at.as_deref() == Some(at.as_str()) }
    }) else {
        return Ok(kept(&ctx, none));
    };
    let grace = if kind == "trial" { TRIAL_GRACE_MS } else { CANCEL_GRACE_MS };
    if date_parse(&at).is_some_and(|ms| ms + grace > ctx.now()) {
        keep_period_ends(&ctx, db, &sub.id, &sub.status, sub.current_period_end.as_deref(), sub.cancel_at.as_deref()).await?;
        return Ok(kept(&ctx, none));
    }
    if kind == "cancel" {
        end_subscription(&ctx, db, &sub, &client).await?;
        return Ok(json!({ "subscriptionId": sub.id, "status": "ended" }));
    }
    move_to(&ctx, db, &sub, &SubscriptionState { status: "past-due".to_owned(), ..sub_state(&sub.state) }).await?;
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
        title: "Move a Client plan on at its trial's end or its cancelAt",
        description: "For the platform's timers only: a trial whose first charge the payment provider has not reported some hours after it ended goes past due, with a Needs attention item; a cancelled Client plan whose cancelAt has come ends and its Sub-account pauses, as the provider's own cancel does (which then changes nothing). A subscription that moved on meanwhile is left as it is.",
        input: due_event(),
        output: z::object([("subscriptionId", id().nullable()), ("status", z::string().nullable())]),
        scope: ToolScope::SubAccount,
        principals: vec![PrincipalKind::System],
        tables: vec!["plan_subscriptions", "client_settings"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("What the provider would have reported; its next event moves the subscription again, and a plan that ended is assigned again."),
        permission: Permission { module: "client-plans", action: RoleAction::Edit },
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
