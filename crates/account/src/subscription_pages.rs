// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{CallResult, Ctx};
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::CostEstimate;
use serde_json::{Map, Value, json};

use crate::store::event;

pub const SUBSCRIPTION_PAGE: &str = "payments.subscription-checkouts.start";
pub const SUBSCRIPTION_END: &str = "payments.subscription-checkouts.end";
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

pub async fn end_at_provider(ctx: &Ctx, payment_account_id: Option<&str>, refs: &ProviderRefs, at_period_end: bool) -> Result<(), Error> {
    let mut input = Map::new();
    if let Some(id) = payment_account_id {
        input.insert("paymentAccountId".into(), json!(id));
    }
    named(refs, &mut input);
    input.insert("atPeriodEnd".into(), json!(at_period_end));
    match ctx.tools().call(SUBSCRIPTION_END, Value::Object(input)).await? {
        CallResult::Err(error) if error.code != ErrorCode::UnknownTool => Err(error.into()),
        _ => Ok(()),
    }
}

pub async fn resume_at_provider(ctx: &Ctx, payment_account_id: Option<&str>, refs: &ProviderRefs) -> Result<Option<bool>, Error> {
    let mut input = Map::new();
    if let Some(id) = payment_account_id {
        input.insert("paymentAccountId".into(), json!(id));
    }
    named(refs, &mut input);
    match ctx.tools().call(SUBSCRIPTION_RESUME, Value::Object(input)).await? {
        CallResult::Ok { data, .. } => Ok(data.get("resumed").and_then(Value::as_bool)),
        CallResult::Err(error) if error.code == ErrorCode::UnknownTool => Ok(None),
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
}

#[derive(Clone, Debug, Default)]
pub struct ChangeOptions {
    pub charges: Option<Value>,
    pub held: Option<HeldSubscription>,
    pub require_ready_seller: bool,
}

pub async fn change_at_provider(ctx: &Ctx, payment_account_id: Option<&str>, refs: &ProviderRefs, terms: &Terms, options: ChangeOptions) -> Result<Option<bool>, Error> {
    if let Some(charges) = &options.charges {
        let amount = charges.get("amountMicros").and_then(Value::as_i64).unwrap_or(0);
        if amount > 0 {
            ctx.services
                .costs(CostEstimate {
                    amount_micros: amount,
                    currency: charges.get("currency").and_then(Value::as_str).unwrap_or_default().to_owned(),
                    description: format!("{}: charged to the client's card", terms.name),
                })
                .await?;
        }
    }
    let changed = request_provider_terms(ctx, payment_account_id, refs, terms, options.require_ready_seller && options.held.is_some()).await?;
    if changed == Some(false) {
        if let Some(held) = &options.held {
            not_run_at_provider(ctx, held);
        }
    }
    Ok(changed)
}

pub async fn request_provider_terms(ctx: &Ctx, payment_account_id: Option<&str>, refs: &ProviderRefs, terms: &Terms, require_ready_seller: bool) -> Result<Option<bool>, Error> {
    let mut input = Map::new();
    input.insert("name".into(), json!(terms.name));
    input.insert("price".into(), terms.price.clone());
    input.insert("quantity".into(), json!(terms.quantity));
    input.insert("interval".into(), json!(terms.interval));
    input.insert("from".into(), json!(terms.from));
    if require_ready_seller {
        input.insert("requireReadySeller".into(), json!(true));
    }
    if let Some(id) = payment_account_id {
        input.insert("paymentAccountId".into(), json!(id));
    }
    named(refs, &mut input);
    match ctx.tools().call(SUBSCRIPTION_CHANGE, Value::Object(input)).await? {
        CallResult::Ok { data, .. } => Ok(data.get("changed").and_then(Value::as_bool)),
        CallResult::Err(error) if error.code == ErrorCode::UnknownTool => Ok(None),
        CallResult::Err(error) => Err(error.into()),
    }
}

fn not_run_at_provider(ctx: &Ctx, held: &HeldSubscription) {
    let plan = held.kind == "plan-subscription";
    let module = if plan { "client-plans" } else { "reselling" };
    ctx.activity.event(event(
        &format!("{module}.provider-not-changed"),
        held.sub_account_id.as_deref(),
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
            },
        }),
    ));
}
