// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::runtime::operations::operation_token;
use madops_base::context::Ctx;
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base::json::stringify;
use madops_base::tenant::PrincipalKind;
use madops_base::record::schemas::json_param;
use madops_base::seams::payment_providers::{
    OptionalCheckoutMethod, PageExpiredRequest, ProviderError, SubscriptionChangeRequest, SubscriptionCheckoutRequest, SubscriptionCheckouts, SubscriptionEndRequest,
    SubscriptionReference, SubscriptionResumeRequest,
};
use madops_base::tool::{ActionClass, RoleAction, Tool, ToolScope, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::common::{pay_tool, provider_error, staff_and_visitors};
use crate::deps::{Deps, deps};
use crate::schemas::{id, instant, money_input_schema};
use crate::util::{get, n, s, st};

const OWNERS: &[&str] = &["client-plans.checkout", "client-plans.assign", "client-plans.restart", "client-plans.subscriptions.move", "reselling.subscribe"];
const ENDERS: &[&str] = &["activity-log.undo", "client-plans.cancel", "client-plans.subscriptions.move", "client-plans.handover.provider-end", "reselling.cancel", "reselling.apps.set"];
const RESUMERS: &[&str] = &["activity-log.undo", "client-plans.restart"];
const CHANGERS: &[&str] = &[
    "client-plans.change",
    "client-plans.price-override.set",
    "client-plans.seats.add",
    "client-plans.seats.renew",
    "client-plans.provider-events.apply",
    "reselling.price.set",
    "reselling.apps.set",
    "activity-log.undo",
];

fn reference() -> Schema {
    z::object([("kind", z::enumeration(&["checkout", "subscription"])), ("id", z::string().min(1).max(100))])
}

fn discount() -> Schema {
    z::object([("percentOff", z::number().int().min(1).max(100).nullable()), ("amountOff", money_input_schema().nullable()), ("months", z::number().int().min(1).max(120).nullable())])
}

fn quantity() -> Schema {
    z::coerce_number().int().min(1).max(100_000)
}

fn provider_subscription_id() -> Schema {
    z::string().min(1).max(200)
}

fn references() -> Schema {
    z::preprocess(
        |value, _| match value {
            None => None,
            Some(Value::Array(items)) => Some(Value::Array(items)),
            Some(other) => Some(Value::Array(vec![other])),
        },
        z::array(json_param(reference())).min(1).max(10),
    )
}

struct Runner {
    subscriptions: Arc<dyn SubscriptionCheckouts>,
    provider_account_id: String,
    payment_account_id: String,
}

async fn account_of(deps: &Deps, ctx: &Ctx, named: Option<String>) -> Result<Option<String>, Error> {
    if named.is_some() {
        return Ok(named);
    }
    match &ctx.tenant.sub_account_id {
        None => Ok(None),
        Some(sub) => deps.selling_account(&ctx.tenant.account_id, sub).await,
    }
}

async fn runner(deps: &Deps, ctx: &Ctx, named: Option<String>, require_ready_seller: bool) -> Result<Option<Runner>, Error> {
    let Some(payment_account_id) = account_of(deps, ctx, named).await? else { return Ok(None) };
    let found = deps.account_payment_account(&ctx.tenant.account_id, &payment_account_id, require_ready_seller).await?;
    let provider = match &found {
        Some(f) => deps.provider(&f.provider).await?,
        None => None,
    };
    let subscriptions = provider.as_ref().and_then(|p| p.subscriptions());
    if let Some(f) = &found {
        if !f.ready && require_ready_seller && subscriptions.as_ref().is_some_and(|s| s.offers(OptionalCheckoutMethod::Change)) {
            let message = "The Payment account for this subscription is unavailable. Restore its readiness and retry the change.";
            return Err(ToolError::new(ErrorCode::InvalidInput, message).with_fields(vec![FieldProblem { path: "paymentAccountId".to_owned(), message: message.to_owned() }]).into());
        }
    }
    match (found, provider, subscriptions) {
        (Some(f), Some(_), Some(subscriptions)) if f.ready => Ok(Some(Runner { subscriptions, provider_account_id: f.provider_account_id, payment_account_id })),
        _ => Ok(None),
    }
}

fn refused(error: ProviderError, path: &str) -> Error {
    match error {
        ProviderError::Refusal(refusal) => ToolError::new(ErrorCode::InvalidInput, format!("The payment provider refused: {}", refusal.message))
            .with_fields(vec![FieldProblem { path: path.to_owned(), message: refusal.message }])
            .into(),
        ProviderError::Failed(error) => error,
    }
}

fn digest16(text: &str) -> String {
    let hex: String = Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    hex[..16].to_owned()
}

fn whole(value: &Value) -> Value {
    match value.as_f64() {
        Some(x) if x.fract() == 0.0 && x.abs() < 9.0e15 => json!(x as i64),
        Some(x) => json!(x),
        None => Value::Null,
    }
}

fn amount(value: &Value) -> Value {
    json!({ "amountMicros": n(value, "amountMicros"), "currency": st(value, "currency") })
}

fn reference_of(value: &Value) -> Result<SubscriptionReference, Error> {
    serde_json::from_value(json!({ "kind": st(value, "kind"), "id": st(value, "id") })).map_err(|e| Error::other(format!("subscription reference: {e}")))
}

fn references_of(input: &Value) -> Result<Vec<SubscriptionReference>, Error> {
    get(input, "references").as_array().map(Vec::as_slice).unwrap_or_default().iter().map(reference_of).collect()
}

fn currency_problem(message: &str, path: &str, currency: &str) -> Error {
    ToolError::new(ErrorCode::InvalidInput, message).with_fields(vec![FieldProblem { path: path.to_owned(), message: format!("It is in {currency}.") }]).into()
}

async fn start(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let named = s(&input, "paymentAccountId");
    let Some(at) = runner(&deps, &ctx, named.clone(), false).await? else {
        return Ok(json!({ "url": null, "paymentAccountId": account_of(&deps, &ctx, named).await? }));
    };
    let price = get(&input, "price");
    let currency = st(price, "currency");
    let discount = get(&input, "discount");
    if !none(discount) && !none(get(discount, "amountOff")) && st(get(discount, "amountOff"), "currency") != currency {
        return Err(currency_problem("An amount off is in the price's own currency.", "discount.amountOff", &currency));
    }
    let setup_fee = get(&input, "setupFee");
    if !none(setup_fee) && st(setup_fee, "currency") != currency {
        return Err(currency_problem("A setup fee is in the price's own currency.", "setupFee", &currency));
    }
    let mut request = json!({
        "providerAccountId": at.provider_account_id,
        "reference": { "kind": st(get(&input, "reference"), "kind"), "id": st(get(&input, "reference"), "id") },
        "name": st(&input, "name"),
        "price": amount(price),
        "quantity": if none(get(&input, "quantity")) { json!(1) } else { whole(get(&input, "quantity")) },
        "interval": st(&input, "interval"),
        "trialDays": if none(get(&input, "trialDays")) { json!(0) } else { whole(get(&input, "trialDays")) },
        "setupFee": if none(setup_fee) { Value::Null } else { amount(setup_fee) },
        "firstChargeAt": get(&input, "firstChargeAt"),
        "discount": if none(discount) {
            Value::Null
        } else {
            json!({
                "percentOff": whole(get(discount, "percentOff")),
                "amountOffMicros": if none(get(discount, "amountOff")) { Value::Null } else { json!(n(get(discount, "amountOff"), "amountMicros")) },
                "months": whole(get(discount, "months")),
            })
        },
        "email": get(&input, "email"),
        "returnUrl": null,
    });
    let fixed = get(&input, "fixedReference") == &Value::Bool(true);
    let terms = if fixed { "restart".to_owned() } else { digest16(&stringify(&request)) };
    request["returnUrl"] = json!(st(&input, "returnUrl"));
    request["idempotencyKey"] = json!(format!("subscription-checkout:{}:{}:{terms}", st(get(&input, "reference"), "kind"), st(get(&input, "reference"), "id")));
    let request: SubscriptionCheckoutRequest = serde_json::from_value(request).map_err(|e| Error::other(format!("subscription checkout request: {e}")))?;
    match at.subscriptions.start(request).await {
        Ok(page) => {
            let mut out = json!({ "url": page.url, "paymentAccountId": at.payment_account_id });
            if fixed {
                out["pageId"] = json!(page.id);
            }
            Ok(out)
        }
        Err(error) => Err(refused(error, "paymentAccountId")),
    }
}

async fn expired(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let Some(at) = runner(&deps, &ctx, s(&input, "paymentAccountId"), false).await? else { return Ok(json!({ "expired": false })) };
    let asked = at
        .subscriptions
        .page_expired(PageExpiredRequest { provider_account_id: at.provider_account_id.clone(), reference: reference_of(get(&input, "reference"))?, page_id: st(&input, "pageId") })
        .await;
    let expired = match asked {
        None => false,
        Some(Ok(expired)) => expired,
        Some(Err(error)) => return Err(provider_error(error)),
    };
    Ok(json!({ "expired": expired }))
}

async fn end(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let Some(at) = runner(&deps, &ctx, s(&input, "paymentAccountId"), false).await? else { return Ok(json!({ "ended": false })) };
    for reference in references_of(&input)? {
        let asked = SubscriptionEndRequest {
            provider_account_id: at.provider_account_id.clone(),
            reference,
            at_period_end: get(&input, "atPeriodEnd") == &Value::Bool(true),
            provider_subscription_id: Some(s(&input, "providerSubscriptionId")),
        };
        if let Err(error) = at.subscriptions.end(asked).await {
            return Err(refused(error, "references"));
        }
    }
    Ok(json!({ "ended": true }))
}

async fn change(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let require_ready = get(&input, "requireReadySeller") == &Value::Bool(true);
    let at = runner(&deps, &ctx, s(&input, "paymentAccountId"), require_ready).await?;
    let Some(at) = at.filter(|at| at.subscriptions.offers(OptionalCheckoutMethod::Change)) else { return Ok(json!({ "changed": null })) };
    let price = amount(get(&input, "price"));
    let quantity = if none(get(&input, "quantity")) { json!(1) } else { whole(get(&input, "quantity")) };
    let terms = digest16(&stringify(&json!([st(&input, "name"), price, quantity, st(&input, "interval"), st(&input, "from")])));
    let operation = ctx.operation_id.as_deref().map_or_else(|| terms.clone(), |id| operation_token(&ctx.tenant, id));
    let mut changed = false;
    for reference in references_of(&input)? {
        let key = format!(
            "subscription-change:{}:{}:{operation}:{terms}",
            serde_json::to_value(reference.kind).ok().and_then(|k| k.as_str().map(str::to_owned)).unwrap_or_default(),
            reference.id
        );
        let asked: SubscriptionChangeRequest = serde_json::from_value(json!({
            "providerAccountId": at.provider_account_id,
            "reference": reference,
            "providerSubscriptionId": s(&input, "providerSubscriptionId"),
            "name": st(&input, "name"),
            "price": price,
            "quantity": quantity,
            "interval": st(&input, "interval"),
            "from": st(&input, "from"),
            "idempotencyKey": key,
        }))
        .map_err(|e| Error::other(format!("subscription change request: {e}")))?;
        match at.subscriptions.change(asked).await {
            None => return Ok(json!({ "changed": null })),
            Some(Ok(answer)) => changed = changed || answer.changed,
            Some(Err(error)) => return Err(refused(error, "references")),
        }
    }
    Ok(json!({ "changed": changed }))
}

async fn resume(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let Some(at) = runner(&deps, &ctx, s(&input, "paymentAccountId"), false).await? else { return Ok(json!({ "resumed": null })) };
    if !at.subscriptions.offers(OptionalCheckoutMethod::Resume) {
        return Err(ToolError::new(ErrorCode::InvalidInput, "This payment provider cannot take back the end of a subscription it runs; start it again instead.")
            .with_fields(vec![FieldProblem { path: "references".to_owned(), message: "Its provider cannot resume it.".to_owned() }])
            .into());
    }
    let mut resumed = false;
    for reference in references_of(&input)? {
        let asked = SubscriptionResumeRequest { provider_account_id: at.provider_account_id.clone(), reference, provider_subscription_id: Some(s(&input, "providerSubscriptionId")) };
        match at.subscriptions.resume(asked).await {
            None => return Err(Error::other("the payment provider stopped offering resume")),
            Some(Ok(answer)) => resumed = resumed || answer.resumed,
            Some(Err(error)) => return Err(refused(error, "references")),
        }
    }
    Ok(json!({ "resumed": resumed }))
}

fn view_tool(name: &'static str, title: &'static str, description: &'static str, input: Schema, output: Schema, nested_in: &[&'static str], principals: Vec<PrincipalKind>, examples: Vec<Value>, handle: madops_base::tool::Handler) -> Tool {
    pay_tool(
        RoleAction::View,
        Tool {
            name,
            title,
            description,
            input,
            output,
            scope: ToolScope::Either,
            tables: vec![],
            action_class: ActionClass::Read,
            principals,
            nested_in: Some(nested_in.to_vec()),
            examples,
            handler: handle,
            ..Tool::default()
        },
    )
}

pub fn tools() -> Vec<Tool> {
    let account = "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b";
    let mut with_provider = staff_and_visitors();
    with_provider.push(PrincipalKind::Provider);
    vec![
        view_tool(
            "payments.subscription-checkouts.start",
            "Open a subscription's page at the provider",
            "From inside a Client plan's sign-up or assignment, or a resold product's purchase only: the payment provider's own page where the payer starts a subscription that the provider then runs (each period's charge, its retries and the card kept for them), on the Account's Payment account named (else the one the Brand sells through, answered as paymentAccountId), for the reference its events will name (a checkout's or a subscription's id). Asked again for the same reference, the same page. url is null when that Payment account's provider runs no subscriptions.",
            z::object([
                ("paymentAccountId", id().optional()),
                ("reference", json_param(reference())),
                ("name", z::string().trim().min(1).max(200)),
                ("price", json_param(money_input_schema())),
                ("quantity", quantity().optional()),
                ("interval", z::enumeration(&["month", "year"])),
                ("trialDays", z::coerce_number().int().min(0).max(730).optional()),
                ("setupFee", json_param(money_input_schema()).optional()),
                ("firstChargeAt", instant().optional()),
                ("discount", json_param(discount()).optional()),
                ("email", z::email().optional()),
                ("returnUrl", z::url()),
                ("fixedReference", z::literal(json!(true)).optional().describe("Keep one checkout for this immutable restart reference, including recovery after an uncertain response.")),
            ]),
            z::object([("url", z::string().nullable()), ("paymentAccountId", id().nullable()), ("pageId", z::string().optional())]),
            OWNERS,
            staff_and_visitors(),
            vec![json!({ "paymentAccountId": account, "reference": { "kind": "checkout", "id": "b3d1c0de-0000-4000-8000-000000000001" }, "name": "Pro", "price": { "amountMicros": 99_000_000, "currency": "USD" }, "interval": "month", "returnUrl": "https://app.example.test/" })],
            handler(start),
        ),
        view_tool(
            "payments.subscription-checkouts.expired",
            "Check whether a restart checkout expired unpaid",
            "Checks the exact page, payment account and reference at the provider. Only a positively identified expired and unpaid page can be replaced.",
            z::object([("paymentAccountId", id()), ("reference", json_param(reference())), ("pageId", z::string().min(1).max(300))]),
            z::object([("expired", z::boolean())]),
            &["client-plans.restart"],
            staff_and_visitors(),
            vec![json!({ "paymentAccountId": account, "reference": { "kind": "subscription", "id": "b3d1c0de-0000-4000-8000-000000000001" }, "pageId": "cs_example" })],
            handler(expired),
        ),
        view_tool(
            "payments.subscription-checkouts.end",
            "End a subscription the provider runs",
            "From inside a Client plan's or a resold product's cancel only: tells the payment provider to stop the subscription it runs for the reference (a checkout's or a subscription's id), at the end of the period paid or at once, so it charges nothing more. One the provider holds none of, or a Payment account whose provider runs none, changes nothing.",
            z::object([
                ("paymentAccountId", id().optional()),
                ("references", references()),
                ("providerSubscriptionId", provider_subscription_id().optional()),
                ("atPeriodEnd", z::query_boolean()),
            ]),
            z::object([("ended", z::boolean())]),
            ENDERS,
            staff_and_visitors(),
            vec![json!({ "paymentAccountId": account, "references": [{ "kind": "subscription", "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1c" }], "atPeriodEnd": true })],
            handler(end),
        ),
        view_tool(
            "payments.subscription-checkouts.change",
            "Change what the provider charges for a subscription it runs",
            "From inside a Client plan's change, special price, seat added, seats counted before its renewal or first payment, or a resold product's new price (or its undo) only: tells the payment provider to charge the subscription it runs for the reference (a checkout's or a subscription's id) at new terms: price per unit, quantity (seats), interval and name. from says when: now (what is left of the period paid is worked out again, the difference charged now or kept as a credit for the next charges), next-charge (that difference added to the next charge), or renewal (from the next period, nothing worked out for this one). changed is false when the provider runs none for the reference (not paid yet, or ended), and null when that Payment account's provider runs no subscriptions or cannot change one.",
            z::object([
                ("paymentAccountId", id().optional()),
                ("references", references()),
                ("providerSubscriptionId", provider_subscription_id().optional()),
                ("name", z::string().trim().min(1).max(200)),
                ("price", json_param(money_input_schema())),
                ("quantity", quantity().optional()),
                ("interval", z::enumeration(&["month", "year"])),
                ("from", z::enumeration(&["now", "next-charge", "renewal"])),
                ("requireReadySeller", z::query_boolean().optional()),
            ]),
            z::object([("changed", z::boolean().nullable())]),
            CHANGERS,
            with_provider,
            vec![json!({ "paymentAccountId": account, "references": [{ "kind": "subscription", "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1c" }], "name": "Pro", "price": { "amountMicros": 79_000_000, "currency": "USD" }, "interval": "month", "from": "renewal" })],
            handler(change),
        ),
        view_tool(
            "payments.subscription-checkouts.resume",
            "Take back the end of a subscription the provider runs",
            "From a Client plan restart or the undo of a period-end cancellation: tells the payment provider to go on renewing the subscription it runs for the reference (a checkout's or a subscription's id), as before the cancel. resumed is true when it runs one for the reference that renews again, false when it runs none (ended there, or never started), and null when that Payment account's provider runs no subscriptions. A provider that runs them but cannot take an end back is refused, so the undo is too.",
            z::object([("paymentAccountId", id().optional()), ("references", references()), ("providerSubscriptionId", provider_subscription_id().optional())]),
            z::object([("resumed", z::boolean().nullable())]),
            RESUMERS,
            staff_and_visitors(),
            vec![json!({ "paymentAccountId": account, "references": [{ "kind": "subscription", "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1c" }] })],
            handler(resume),
        ),
    ]
}

fn none(value: &Value) -> bool {
    value.is_null()
}
