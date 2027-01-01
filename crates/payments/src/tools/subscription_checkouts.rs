// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::Ctx;
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base::front::log::report_error;
use madops_base::ids::new_id;
use madops_base::json::stringify;
use madops_base::tenant::PrincipalKind;
use madops_base::record::schemas::json_param;
use madops_base::seams::payment_providers::{
    ACCESS_REVOKED, CARD_DECLINED, PAYER_MUST_APPROVE, PROVIDER_BUSY, OptionalCheckoutMethod, PageExpiredRequest, ProviderError, SubscriptionChangeRequest, SubscriptionCheckoutRequest, SubscriptionCheckouts, SubscriptionEndRequest,
    SubscriptionReference, SubscriptionResumeRequest,
};
use madops_base::tool::{ActionClass, RoleAction, Tool, ToolScope, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::common::{pay_tool, provider_error, staff_and_visitors};
use crate::deps::{Deps, deps};
use crate::schemas::{id, instant, money_input_schema, money_schema};
use crate::util::{get, n, s, st};

const OWNERS: &[&str] = &["client-plans.checkout", "client-plans.assign", "client-plans.restart", "client-plans.subscriptions.move", "reselling.subscribe"];
const ENDERS: &[&str] = &["activity-log.undo", "client-plans.assign", "client-plans.cancel", "client-plans.handover.provider-end", "reselling.cancel", "reselling.subscriptions.cancel", "reselling.apps.set"];
const RESUMERS: &[&str] = &["activity-log.undo", "client-plans.restart"];
const PREVIEWERS: &[&str] = &[
    "client-plans.change",
    "client-plans.change.preview",
    "client-plans.price-override.set",
    "client-plans.cancel",
    "client-plans.subscriptions.move",
    "client-plans.subscriptions.period-end",
    "client-plans.seats.add",
    "client-plans.seats.renew",
    "activity-log.undo",
];
const CHANGERS: &[&str] = &[
    "client-plans.change",
    "client-plans.price-override.set",
    "client-plans.seats.add",
    "client-plans.seats.renew",
    "client-plans.provider-events.apply",
    "reselling.price.set",
    "reselling.price.send",
    "reselling.apps.set",
    "activity-log.undo",
];

const UNPRICED: &str = "We couldn't confirm the price, so nothing changed. Try again.";
const UNREACHED: &str = "The payment provider can't be reached now, so nothing changed. Try again.";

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
    ready: bool,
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
    let found = deps.account_payment_account(&ctx.tenant.account_id, &payment_account_id, true).await?;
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
        (Some(f), Some(_), Some(subscriptions)) => Ok(Some(Runner { subscriptions, provider_account_id: f.provider_account_id, payment_account_id, ready: f.ready })),
        _ => Ok(None),
    }
}

async fn reached(deps: &Deps, ctx: &Ctx, named: Option<String>, refusal: &str) -> Result<Option<Runner>, Error> {
    let at = runner(deps, ctx, named.clone(), true).await?.filter(|at| at.ready);
    if at.is_none() && may_run(deps, ctx, named).await? {
        return Err(ToolError::new(ErrorCode::InvalidInput, refusal).with_fields(vec![FieldProblem { path: "paymentAccountId".to_owned(), message: refusal.to_owned() }]).into());
    }
    Ok(at)
}

async fn may_run(deps: &Deps, ctx: &Ctx, named: Option<String>) -> Result<bool, Error> {
    let Some(id) = account_of(deps, ctx, named).await? else { return Ok(false) };
    let Some(kept) = deps.account_payment_account(&ctx.tenant.account_id, &id, true).await? else { return Ok(false) };
    Ok(deps.provider(&kept.provider).await?.is_none_or(|p| p.subscriptions().is_some()))
}

fn unpriced(error: Option<ProviderError>) -> Error {
    match error {
        Some(ProviderError::Refusal(refusal)) if refusal.code != PROVIDER_BUSY => refused(ProviderError::Refusal(refusal), "references"),
        error => {
            if let Some(ProviderError::Failed(error)) = error {
                report_error("payments.subscription-preview", &error.to_string());
            }
            ToolError::new(ErrorCode::InvalidInput, UNPRICED).into()
        }
    }
}

fn refused(error: ProviderError, path: &str) -> Error {
    match error {
        ProviderError::Refusal(refusal) if refusal.code == PROVIDER_BUSY => {
            let mut busy = ToolError::new(ErrorCode::QuotaExceeded, refusal.message);
            busy.retry_after_seconds = Some(60);
            busy.into()
        }
        ProviderError::Refusal(refusal) if refusal.code == CARD_DECLINED => {
            ToolError::new(ErrorCode::InvalidInput, "The card was declined, so nothing changed. Change the client's card at the payment provider, then try again.").into()
        }
        ProviderError::Refusal(refusal) if refusal.code == PAYER_MUST_APPROVE => {
            let message = "The client's bank wants them to approve this payment, which can't be done here, so nothing changed. Cancel the plan, then put the client on the new one: they approve the payment on its page.";
            ToolError::new(ErrorCode::InvalidInput, message).into()
        }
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
    let Some(at) = runner(&deps, &ctx, named.clone(), false).await?.filter(|at| at.ready) else {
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
    let Some(at) = runner(&deps, &ctx, s(&input, "paymentAccountId"), false).await?.filter(|at| at.ready) else { return Ok(json!({ "expired": false })) };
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
    let named = s(&input, "paymentAccountId");
    let Some(at) = runner(&deps, &ctx, named.clone(), false).await? else {
        let may_run = may_run(&deps, &ctx, named.clone()).await?;
        return Ok(json!({ "ended": (!may_run).then_some(false), "periodEnd": null, "paymentAccountId": account_of(&deps, &ctx, named).await? }));
    };
    let mut period_end = None;
    for reference in references_of(&input)? {
        let asked = SubscriptionEndRequest {
            provider_account_id: at.provider_account_id.clone(),
            reference,
            at_period_end: get(&input, "atPeriodEnd") == &Value::Bool(true),
            provider_subscription_id: Some(s(&input, "providerSubscriptionId")),
        };
        period_end = match at.subscriptions.end(asked).await {
            Err(ProviderError::Refusal(refusal)) if refusal.code == ACCESS_REVOKED => {
                return Ok(json!({ "ended": null, "noAccess": true, "periodEnd": null, "paymentAccountId": at.payment_account_id }));
            }
            answer => answer.map_err(|error| refused(error, "references"))?.or(period_end),
        };
    }
    Ok(json!({ "ended": true, "periodEnd": period_end, "paymentAccountId": at.payment_account_id }))
}

fn change_requests(at: &Runner, input: &Value) -> Result<Vec<SubscriptionChangeRequest>, Error> {
    let price = amount(get(input, "price"));
    let quantity = if none(get(input, "quantity")) { json!(1) } else { whole(get(input, "quantity")) };
    references_of(input)?
        .into_iter()
        .map(|reference| {
            serde_json::from_value(json!({
                "providerAccountId": at.provider_account_id,
                "reference": reference,
                "providerSubscriptionId": s(input, "providerSubscriptionId"),
                "name": st(input, "name"),
                "price": price,
                "quantity": quantity,
                "interval": st(input, "interval"),
                "from": st(input, "from"),
                "endsCoupon": get(input, "endsCoupon") == &Value::Bool(true),
                "prorationDate": get(input, "prorationDate"),
                "idempotencyKey": format!("subscription-change:{}", new_id()),
            }))
            .map_err(|e| Error::other(format!("subscription change request: {e}")))
        })
        .collect()
}

async fn preview(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let at = reached(&deps, &ctx, s(&input, "paymentAccountId"), UNPRICED).await?;
    let (mut due, mut proration, mut period_end, mut applied) = (0, 0, None, None);
    if let Some(at) = at.filter(|at| at.subscriptions.offers(OptionalCheckoutMethod::Change)) {
        for asked in change_requests(&at, &input)? {
            if let Some(seen) = at.subscriptions.preview(asked).await.ok_or_else(|| unpriced(None))?.map_err(|error| unpriced(Some(error)))? {
                due += seen.due_micros;
                proration += seen.proration_micros;
                period_end = seen.period_end.or(period_end);
                applied = Some(seen.applied && applied.unwrap_or(true));
            }
        }
    }
    let money = |micros: i64| json!({ "amountMicros": micros, "currency": st(get(&input, "price"), "currency") });
    Ok(json!({ "dueNow": money(due), "proration": money(proration), "periodEnd": period_end, "applied": applied == Some(true) }))
}

async fn change(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let at = reached(&deps, &ctx, s(&input, "paymentAccountId"), UNREACHED).await?;
    let Some(at) = at.filter(|at| at.subscriptions.offers(OptionalCheckoutMethod::Change)) else { return Ok(json!({ "changed": null, "periodEnd": null })) };
    let (mut changed, mut period_end) = (false, None);
    for asked in change_requests(&at, &input)? {
        let mut answer = at.subscriptions.change(asked.clone()).await;
        let mut may_have_charged = changed;
        if let Some(Err(ProviderError::Failed(error))) = &answer {
            report_error("payments.subscription-change", &error.to_string());
            may_have_charged = true;
            answer = at.subscriptions.change(asked).await;
        }
        match answer {
            None => return Ok(json!({ "changed": null, "periodEnd": null })),
            Some(Ok(answer)) => {
                changed = changed || answer.changed;
                period_end = answer.period_end.or(period_end);
            }
            Some(Err(error @ ProviderError::Refusal(_))) if !may_have_charged => return Err(refused(error, "references")),
            Some(Err(_)) => {
                let mut unknown = ToolError::new(ErrorCode::OperationInProgress, "The payment provider did not answer, so we don't know yet whether this went through. Try again in a minute.");
                unknown.retry_after_seconds = Some(60);
                return Err(unknown.into());
            }
        }
    }
    Ok(json!({ "changed": changed, "periodEnd": period_end }))
}

async fn resume(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let Some(at) = reached(&deps, &ctx, s(&input, "paymentAccountId"), UNREACHED).await? else { return Ok(json!({ "resumed": null, "paymentUrl": null })) };
    if !at.subscriptions.offers(OptionalCheckoutMethod::Resume) {
        return Err(ToolError::new(ErrorCode::InvalidInput, "This payment provider cannot take back the end of a subscription it runs; start it again instead.")
            .with_fields(vec![FieldProblem { path: "references".to_owned(), message: "Its provider cannot resume it.".to_owned() }])
            .into());
    }
    let (mut resumed, mut payment_url) = (false, None);
    for reference in references_of(&input)? {
        let asked = SubscriptionResumeRequest { provider_account_id: at.provider_account_id.clone(), reference, provider_subscription_id: Some(s(&input, "providerSubscriptionId")), late_payment: input["latePayment"] == true };
        match at.subscriptions.resume(asked).await {
            None => return Err(Error::other("the payment provider stopped offering resume")),
            Some(Ok(answer)) => {
                resumed = resumed || answer.resumed;
                payment_url = answer.pay_url.or(payment_url);
            }
            Some(Err(error)) => return Err(refused(error, "references")),
        }
    }
    Ok(json!({ "resumed": resumed, "paymentUrl": payment_url }))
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

fn change_input() -> Schema {
    z::object([
        ("paymentAccountId", id().optional()),
        ("references", references()),
        ("providerSubscriptionId", provider_subscription_id().optional()),
        ("name", z::string().trim().min(1).max(200)),
        ("price", json_param(money_input_schema())),
        ("quantity", quantity().optional()),
        ("interval", z::enumeration(&["month", "year"])),
        ("from", z::enumeration(&["now", "next-charge", "renewal"])),
        ("endsCoupon", z::query_boolean().optional().describe("Ends the coupon it was sold with, as another plan does.")),
        ("prorationDate", instant().optional().describe("The moment the difference is worked out for: the same in the preview and its change.")),
    ])
}

pub fn tools() -> Vec<Tool> {
    let account = "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b";
    let mut with_provider = staff_and_visitors();
    with_provider.push(PrincipalKind::Provider);
    vec![
        view_tool(
            "payments.subscription-checkouts.start",
            "Open a subscription's page at the provider",
            "From inside a Client plan's sign-up or assignment, or a resold product's purchase only: the payment provider's own page where the payer starts a subscription that the provider then runs (each period's charge, its retries and the card kept for them), on the Account's Payment account named (else the one the Brand sells through, answered as paymentAccountId), for the reference its events will name (a checkout's or a subscription's id). A subscription has one page to pay: asked again, the same page while it is open and its terms stand, else a new one with the old closed, and refused once paid. url is null when that Payment account's provider runs no subscriptions.",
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
            &["client-plans.assign", "client-plans.restart"],
            staff_and_visitors(),
            vec![json!({ "paymentAccountId": account, "reference": { "kind": "subscription", "id": "b3d1c0de-0000-4000-8000-000000000001" }, "pageId": "cs_example" })],
            handler(expired),
        ),
        view_tool(
            "payments.subscription-checkouts.end",
            "End a subscription the provider runs",
            "From inside a Client plan's or a resold product's cancel, or a new plan in place of an unpaid one, only: tells the payment provider to stop the subscription it runs for the reference (a checkout's or a subscription's id), at the end of the period paid or at once, so it charges nothing more. ended is true when the provider runs it no longer, false when there was none to end (no Payment account, or one whose provider runs no subscriptions), and null when the Payment account cannot be reached now, so it may still charge. A Payment account that takes no new payments here is asked all the same. noAccess is true when the provider answers that madOps has no access to it any more, so nothing can be ended from here. periodEnd is when the period paid ends, as the provider says, for one that ends with it. paymentAccountId is the one asked.",
            z::object([
                ("paymentAccountId", id().optional()),
                ("references", references()),
                ("providerSubscriptionId", provider_subscription_id().optional()),
                ("atPeriodEnd", z::query_boolean()),
            ]),
            z::object([("ended", z::boolean().nullable()), ("noAccess", z::boolean().optional()), ("periodEnd", instant().nullable()), ("paymentAccountId", id().nullable())]),
            ENDERS,
            staff_and_visitors(),
            vec![json!({ "paymentAccountId": account, "references": [{ "kind": "subscription", "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1c" }], "atPeriodEnd": true })],
            handler(end),
        ),
        view_tool(
            "payments.subscription-checkouts.preview",
            "Preview what a subscription's change charges",
            "From inside a change to a Client plan or its seats, its preview, or the look at a change left without an answer only: what the payment provider would charge for the same payments.subscription-checkouts.change, which it works out itself; nothing changes. dueNow is what the card pays at once, everything on that invoice counted, and proration the part this change makes, charged at once or with the next charge; below zero, each is a credit off the next charges. Nothing is due when the provider runs no subscription for the reference. applied is true when it runs one that already has these terms. Refused when the provider cannot say.",
            change_input(),
            z::object([("dueNow", money_schema()), ("proration", money_schema()), ("periodEnd", instant().nullable()), ("applied", z::boolean())]),
            PREVIEWERS,
            with_provider.clone(),
            vec![json!({ "paymentAccountId": account, "references": [{ "kind": "subscription", "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1c" }], "name": "Pro", "price": { "amountMicros": 79_000_000, "currency": "USD" }, "interval": "month", "from": "now", "prorationDate": "2027-01-04T10:00:00.000Z" })],
            handler(preview),
        ),
        view_tool(
            "payments.subscription-checkouts.change",
            "Change what the provider charges for a subscription it runs",
            "From inside a Client plan's change, special price, seat added, seats counted before its renewal or first payment, or a resold product's new price (or its undo) only: tells the payment provider to charge the subscription it runs for the reference (a checkout's or a subscription's id) at new terms: price per unit, quantity (seats), interval and name. from says when: now (what is left of the period paid is worked out again, the difference charged now or kept as a credit for the next charges), next-charge (that difference added to the next charge), or renewal (from the next period, nothing worked out for this one). changed is false when the provider runs none for the reference (not paid yet, or ended), and null when that Payment account's provider runs no subscriptions or cannot change one. A Payment account that cannot be reached now is refused, a card that does not pay for the change too, and nothing changes; without an answer the change is in progress, for nobody knows. periodEnd is when the period now paid for ends, as the provider says.",
            change_input(),
            z::object([("changed", z::boolean().nullable()), ("periodEnd", instant().nullable())]),
            CHANGERS,
            with_provider,
            vec![json!({ "paymentAccountId": account, "references": [{ "kind": "subscription", "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1c" }], "name": "Pro", "price": { "amountMicros": 79_000_000, "currency": "USD" }, "interval": "month", "from": "renewal" })],
            handler(change),
        ),
        view_tool(
            "payments.subscription-checkouts.resume",
            "Take back the end of a subscription the provider runs",
            "From a Client plan restart, a late payment of one, or the undo of a period-end cancellation: tells the payment provider to go on renewing the subscription it runs for the reference (a checkout's or a subscription's id), as before the cancel. resumed is true when it runs one for the reference that renews again, false when it runs none (ended there, or never started), and null when that Payment account's provider runs no subscriptions. A provider that runs them but cannot take an end back is refused, so the undo is too. paymentUrl is the provider's own page for a charge of it that did not go through, which can be paid there once, and null when nothing is owed.",
            z::object([("paymentAccountId", id().optional()), ("references", references()), ("providerSubscriptionId", provider_subscription_id().optional()), ("latePayment", z::boolean().optional().describe("Only the page of a late payment: an end set at the provider stays."))]),
            z::object([("resumed", z::boolean().nullable()), ("paymentUrl", z::string().nullable())]),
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
