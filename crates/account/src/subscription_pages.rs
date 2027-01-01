// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{CallResult, Ctx};
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base::js::date_parse;
use madops_base::json::iso_ms;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::CostEstimate;
use serde_json::{Map, Value, json};

use crate::store::event;

pub const SUBSCRIPTION_PAGE: &str = "payments.subscription-checkouts.start";
pub const SUBSCRIPTION_END: &str = "payments.subscription-checkouts.end";
pub const SUBSCRIPTION_PREVIEW: &str = "payments.subscription-checkouts.preview";
pub const SUBSCRIPTION_CHANGE: &str = "payments.subscription-checkouts.change";
pub const SUBSCRIPTION_RESUME: &str = "payments.subscription-checkouts.resume";

#[derive(Clone, Debug, PartialEq)]
pub struct ProviderRefs {
    pub references: Vec<Value>,
    pub provider_subscription_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HeldSubscription {
    pub kind: &'static str,
    pub id: String,
    pub sub_account_id: Option<String>,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    pub payment_account_id: Option<String>,
    pub reference: Value,
    pub name: String,
    pub price: Value,
    pub quantity: i64,
    pub interval: String,
    pub trial_days: i64,
    pub setup_fee: Option<Value>,
    pub first_charge_at: Option<String>,
    pub coupon: Option<Value>,
    pub email: Option<String>,
    pub return_url: String,
    pub fixed_reference: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PageAnswer {
    pub url: Option<String>,
    pub payment_account_id: Option<String>,
    pub page_id: Option<String>,
}

pub async fn provider_page(ctx: &Ctx, page: &Page) -> Result<Option<String>, Error> {
    Ok(provider_page_on(ctx, page).await?.url)
}

pub fn page_or_refuse(ctx: &Ctx, url: Option<String>, payment_account_id: Option<&str>) -> Result<String, ToolError> {
    match url {
        Some(url) => Ok(url),
        None => Err(no_page_to_pay(ctx, payment_account_id)),
    }
}

pub fn no_page_to_pay(ctx: &Ctx, payment_account_id: Option<&str>) -> ToolError {
    if ctx.tenant.principal.kind == PrincipalKind::Visitor {
        return ToolError::new(ErrorCode::InvalidInput, "This business can't take sign-ups online right now.");
    }
    let named = match payment_account_id {
        None => "its Brand has no Payment account".to_owned(),
        Some(id) => format!("the Brand's Payment account {id} takes no subscriptions online"),
    };
    let next = if payment_account_id.is_none() { "Choose a Payment account for the Brand" } else { "Connect a provider that runs subscriptions (Stripe) to the Brand's Payment account" };
    let field = match payment_account_id {
        None => "The Brand sells through no Payment account.".to_owned(),
        Some(id) => format!("Payment account {id} runs no subscription page."),
    };
    ToolError::new(ErrorCode::InvalidInput, format!("There is no page to pay on: {named}. {next}, then try again.")).with_fields(vec![FieldProblem::new("paymentAccountId", field)])
}

fn is_null_or_missing(v: Option<&Value>) -> bool {
    matches!(v, None | Some(Value::Null))
}

pub async fn provider_page_on(ctx: &Ctx, page: &Page) -> Result<PageAnswer, Error> {
    let mut input = Map::new();
    input.insert("reference".into(), page.reference.clone());
    input.insert("name".into(), json!(page.name));
    input.insert("price".into(), page.price.clone());
    input.insert("quantity".into(), json!(page.quantity));
    input.insert("interval".into(), json!(page.interval));
    input.insert("trialDays".into(), json!(page.trial_days));
    input.insert("returnUrl".into(), json!(page.return_url));
    if page.fixed_reference {
        input.insert("fixedReference".into(), json!(true));
    }
    if let Some(id) = &page.payment_account_id {
        input.insert("paymentAccountId".into(), json!(id));
    }
    if let Some(email) = &page.email {
        input.insert("email".into(), json!(email));
    }
    if let Some(fee) = &page.setup_fee {
        if fee.get("amountMicros").and_then(Value::as_f64).unwrap_or(0.0) > 0.0 {
            input.insert("setupFee".into(), fee.clone());
        }
    }
    if let Some(at) = &page.first_charge_at {
        input.insert("firstChargeAt".into(), json!(at));
    }
    if let Some(coupon) = &page.coupon {
        if !is_null_or_missing(coupon.get("percentOff")) || !is_null_or_missing(coupon.get("amountOff")) {
            input.insert(
                "discount".into(),
                json!({
                    "percentOff": coupon.get("percentOff").cloned().unwrap_or(Value::Null),
                    "amountOff": coupon.get("amountOff").cloned().unwrap_or(Value::Null),
                    "months": coupon.get("months").cloned().unwrap_or(Value::Null),
                }),
            );
        }
    }
    match ctx.tools().call(SUBSCRIPTION_PAGE, Value::Object(input)).await? {
        CallResult::Ok { data, .. } => Ok(PageAnswer {
            url: data.get("url").and_then(Value::as_str).map(str::to_owned),
            payment_account_id: data.get("paymentAccountId").and_then(Value::as_str).map(str::to_owned).or_else(|| page.payment_account_id.clone()),
            page_id: data.get("pageId").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned),
        }),
        CallResult::Err(error) if error.code == ErrorCode::UnknownTool => Ok(PageAnswer { url: None, payment_account_id: page.payment_account_id.clone(), page_id: None }),
        CallResult::Err(error) => Err(error.into()),
    }
}

fn named(refs: &ProviderRefs, into: &mut Map<String, Value>) {
    into.insert("references".into(), Value::Array(refs.references.clone()));
    if let Some(id) = &refs.provider_subscription_id {
        into.insert("providerSubscriptionId".into(), json!(id));
    }
}

pub fn has_paid_period(status: &str, period_end: Option<&str>, now: i64) -> bool {
    match status {
        "awaiting-payment" | "pending" => false,
        "past-due" => period_end.and_then(date_parse).is_some_and(|end| end > now),
        _ => true,
    }
}

pub struct ProviderEnd {
    pub settled: bool,
    pub no_access: bool,
    pub period_end: Option<String>,
    pub payment_account_id: Option<String>,
}

pub async fn end_at_provider(ctx: &Ctx, payment_account_id: Option<&str>, refs: &ProviderRefs, at_period_end: bool) -> Result<ProviderEnd, Error> {
    let mut input = Map::new();
    if let Some(id) = payment_account_id {
        input.insert("paymentAccountId".into(), json!(id));
    }
    named(refs, &mut input);
    input.insert("atPeriodEnd".into(), json!(at_period_end));
    match ctx.tools().call(SUBSCRIPTION_END, Value::Object(input)).await? {
        CallResult::Ok { data, .. } => {
            let text = |key: &str| data.get(key).and_then(Value::as_str).map(str::to_owned);
            Ok(ProviderEnd { settled: data.get("ended").is_some_and(Value::is_boolean), no_access: data.get("noAccess") == Some(&Value::Bool(true)), period_end: text("periodEnd"), payment_account_id: text("paymentAccountId") })
        }
        CallResult::Err(error) if error.code == ErrorCode::UnknownTool => Ok(ProviderEnd { settled: true, no_access: false, period_end: None, payment_account_id: None }),
        CallResult::Err(error) => Err(error.into()),
    }
}

#[derive(Default)]
pub struct Resumed {
    pub resumed: Option<bool>,
    pub payment_url: Option<String>,
}

pub async fn resume_at_provider(ctx: &Ctx, payment_account_id: Option<&str>, refs: &ProviderRefs, late_payment: bool) -> Result<Resumed, Error> {
    let mut input = Map::new();
    if let Some(id) = payment_account_id {
        input.insert("paymentAccountId".into(), json!(id));
    }
    named(refs, &mut input);
    if late_payment {
        input.insert("latePayment".into(), json!(true));
    }
    match ctx.tools().call(SUBSCRIPTION_RESUME, Value::Object(input)).await? {
        CallResult::Ok { data, .. } => Ok(Resumed { resumed: data["resumed"].as_bool(), payment_url: data["paymentUrl"].as_str().map(str::to_owned) }),
        CallResult::Err(error) if error.code == ErrorCode::UnknownTool => Ok(Resumed::default()),
        CallResult::Err(error) => Err(error.into()),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Terms {
    pub name: String,
    pub price: Value,
    pub quantity: i64,
    pub interval: String,
    pub from: &'static str,
    pub ends_coupon: bool,
    pub proration_date: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ChangePreview {
    pub due_now: Value,
    pub proration: Value,
    pub period_end: Option<String>,
    pub applied: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Changed {
    pub changed: Option<bool>,
    pub period_end: Option<String>,
}

pub fn asked_of(payment_account_id: Option<&str>, refs: &ProviderRefs, terms: &Terms) -> Value {
    let mut input = Map::new();
    input.insert("name".into(), json!(terms.name));
    input.insert("price".into(), terms.price.clone());
    input.insert("quantity".into(), json!(terms.quantity));
    input.insert("interval".into(), json!(terms.interval));
    input.insert("from".into(), json!(terms.from));
    if terms.ends_coupon {
        input.insert("endsCoupon".into(), json!(true));
    }
    if let Some(at) = &terms.proration_date {
        input.insert("prorationDate".into(), json!(at));
    }
    if let Some(id) = payment_account_id {
        input.insert("paymentAccountId".into(), json!(id));
    }
    named(refs, &mut input);
    Value::Object(input)
}

pub async fn preview_asked(ctx: &Ctx, asked: Value) -> Result<ChangePreview, Error> {
    let currency = asked["price"]["currency"].clone();
    match ctx.tools().call(SUBSCRIPTION_PREVIEW, asked).await? {
        CallResult::Ok { data, .. } => Ok(ChangePreview { due_now: data["dueNow"].clone(), proration: data["proration"].clone(), period_end: data["periodEnd"].as_str().map(str::to_owned), applied: data["applied"] == true }),
        CallResult::Err(error) if error.code == ErrorCode::UnknownTool => {
            let nothing = json!({ "amountMicros": 0, "currency": currency });
            Ok(ChangePreview { due_now: nothing.clone(), proration: nothing, period_end: None, applied: false })
        }
        CallResult::Err(error) => Err(error.into()),
    }
}

pub fn charge_of(name: &str, money: &Value) -> Option<CostEstimate> {
    let amount_micros = money["amountMicros"].as_i64().filter(|amount| *amount > 0)?;
    Some(CostEstimate { amount_micros, currency: money["currency"].as_str().unwrap_or_default().to_owned(), description: format!("{name}: charged to the client's card") })
}

pub async fn change_at_provider(ctx: &Ctx, payment_account_id: Option<&str>, refs: &ProviderRefs, terms: &Terms, held: Option<HeldSubscription>) -> Result<Changed, Error> {
    let mut terms = terms.clone();
    if terms.from == "next-charge" {
        terms.proration_date = Some(iso_ms(ctx.now()));
        let seen = preview_asked(ctx, asked_of(payment_account_id, refs, &terms)).await?;
        if let Some(cost) = charge_of(&terms.name, &seen.proration) {
            ctx.services.costs(cost).await?;
        }
    }
    let done = request_provider_terms(ctx, payment_account_id, refs, &terms).await?;
    if let (Some(false), Some(held)) = (done.changed, &held) {
        not_run_at_provider(ctx, held);
    }
    Ok(done)
}

pub async fn request_provider_terms(ctx: &Ctx, payment_account_id: Option<&str>, refs: &ProviderRefs, terms: &Terms) -> Result<Changed, Error> {
    match ctx.tools().call(SUBSCRIPTION_CHANGE, asked_of(payment_account_id, refs, terms)).await? {
        CallResult::Ok { data, .. } => Ok(Changed { changed: data["changed"].as_bool(), period_end: data["periodEnd"].as_str().map(str::to_owned) }),
        CallResult::Err(error) if error.code == ErrorCode::UnknownTool => Ok(Changed::default()),
        CallResult::Err(error) => Err(error.into()),
    }
}

fn not_run_at_provider(ctx: &Ctx, held: &HeldSubscription) {
    let plan = held.kind == "plan-subscription";
    let module = if plan { "client-plans" } else { "reselling" };
    ctx.activity.event(event(
        &format!("{module}.provider-not-changed"),
        held.sub_account_id.as_deref().or(ctx.tenant.sub_account_id.as_deref()),
        None,
        json!({
            "subscriptionId": held.id,
            "attention": {
                "key": format!("{module}:provider-runs-none:{}", held.id),
                "kind": module,
                "title": format!("The payment provider runs no subscription for {}, so a change did not reach it", held.name),
                "detail": "Check the subscription at the provider",
                "about": { "kind": held.kind, "id": held.id },
                "right": if plan { json!({ "module": module, "action": "edit" }) } else { json!({ "module": module, "action": "manage-settings" }) },
                "forAccount": true,
            },
        }),
    ));
}
