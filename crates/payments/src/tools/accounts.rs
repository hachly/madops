// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::{CallResult, Ctx, kept};
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::front::log::report_error;
use madops_base::kit::{ConnectionGate, NewProviderConnection, add_provider_connection, not_a_guess};
use madops_base::params;
use madops_base::record::util::lock_key;
use madops_base::runtime::operations::hash_input;
use madops_base::seams::payment_providers::{
    Asked, Case, CardFieldsRequest, ChargeAnswer, ChargeRequest, ConnectRequest, FindChargeRequest, FoundCharge, PaymentMatch, PaymentMethodKind, PaymentProvider, ProviderError, ProviderOutcome, ask_provider_checked, opens_in,
};
use madops_base::tenant::TenantContext;
use madops_base::tool::{ActionClass, CostEstimate, RoleAction, SensitiveKind, Sensitivity, Tool, ToolScope, UndoRule, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::common::{RowPlace, account_of, business_event, can_take_payments, db_of, invalid, log_row, method_name, not_found, pay_tool, provider_error, provider_of, snap, sql_one, sql_rows};
use crate::deps::deps;
use crate::ledger::lock_provider_key;
use crate::schemas::{EXAMPLE_ID, country_code, id, money_input_ranged, payment_account};
use crate::standing::{ANSWERS_IN, look, look_soon};
use crate::store::account_out;
use crate::util::{b, get, n, opt, s, st};

fn connections() -> ConnectionGate {
    ConnectionGate { add: "public.payments_connection_add".into(), change: "public.payments_connection_change".into() }
}

fn setting() -> Option<Sensitivity> {
    Some(Sensitivity::always(SensitiveKind::KeysPermissionsPayments))
}

const CLIENT_READ: &str = "clients.get";

async fn place_country(ctx: &Ctx, quiet: bool) -> Result<Option<String>, Error> {
    let Some(id) = ctx.tenant.sub_account_id.clone() else { return Ok(None) };
    match ctx.tools().call(CLIENT_READ, json!({ "id": id })).await? {
        CallResult::Ok { data, .. } => Ok(s(&data, "country")),
        CallResult::Err(error) => {
            if error.code == ErrorCode::UnknownTool {
                return Ok(None);
            }
            if quiet && (error.code == ErrorCode::Forbidden || error.code == ErrorCode::NotFound) {
                return Ok(None);
            }
            Err(error.into())
        }
    }
}

fn listed(items: &[String]) -> String {
    if items.len() <= 1 {
        return items.first().cloned().unwrap_or_default();
    }
    format!("{} and {}", items[..items.len() - 1].join(", "), items[items.len() - 1])
}

async fn not_opened_in(provider: &dyn PaymentProvider, country: &str, others: &[Arc<dyn PaymentProvider>], at_account: bool) -> String {
    let name = madops_base::shared::regions::region_name(country).unwrap_or(country);
    let mut serving = Vec::new();
    for p in others.iter().filter(|p| p.id() != provider.id()) {
        if opens_in(p.as_ref(), country).await == Some(true) {
            serving.push(p.title().to_owned());
        }
    }
    let instead = if serving.is_empty() { String::new() } else { format!("Connect {} instead, which does. ", listed(&serving)) };
    let elsewhere = "If the business is registered in another country, name that country. ";
    let by_hand = if at_account {
        ""
    } else {
        "Meanwhile invoices can still be sent and paid by bank transfer or cash: switch those on with payments.manual-methods.update, then record each payment as it arrives."
    };
    format!("{} does not open accounts for businesses in {name} ({country}). {instead}{elsewhere}{by_hand}", provider.title()).trim().to_owned()
}

fn row_place(ctx: &Ctx) -> RowPlace {
    RowPlace::new(ctx.tenant.sub_account_id.clone(), ctx.tenant.account_id.clone())
}

async fn unfinished(db: &Db, tenant: &TenantContext, provider: &dyn PaymentProvider, country: Option<&str>, named: bool, label: Option<&str>) -> Result<Option<(Value, String)>, Error> {
    let found = sql_rows(
        db,
        "SELECT * FROM payments.accounts p WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2::uuid AND provider = $3 AND status = 'onboarding' AND deleted_at IS NULL
           AND ($4::text IS NULL OR label = $4)
           AND NOT EXISTS (SELECT 1 FROM activity_log_lines l WHERE l.account_id = p.account_id AND l.sub_account_id IS NOT DISTINCT FROM p.sub_account_id
             AND l.record_kind = 'payment-account' AND l.record_id = p.id AND l.after->>'status' = 'ready')
         ORDER BY created_at DESC, id DESC",
        params![tenant.account_id.as_str(), opt(tenant.sub_account_id.clone()), provider.id(), opt(label.map(str::to_owned))],
    )
    .await?;
    for row in found {
        let theirs = st(&row, "provider_account_id");
        if let (Some(country), Some(Ok(held))) = (country, provider.profile(&theirs).await)
            && held.country.map_or(named, |held| held != country)
        {
            continue;
        }
        match provider.onboarding_link(&theirs).await {
            Some(Ok(link)) => return Ok(Some((row, link.onboarding_url))),
            Some(Err(ProviderError::Failed(error))) => return Err(error),
            _ => {}
        }
    }
    Ok(None)
}

async fn connect(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let offered = deps.offered().await?;
    let wanted = st(&input, "provider");
    let Some(provider) = deps.provider(&wanted).await?.filter(|p| p.offered() != Some(false)) else {
        let ids: Vec<&str> = offered.iter().map(|p| p.id()).collect();
        return Err(invalid("provider", format!("There is no payment provider \"{wanted}\" to connect now. The providers on offer are {}.", ids.join(", "))).into());
    };
    let db = db_of(&ctx)?;
    let tenant = &ctx.tenant;
    let place = row_place(&ctx);
    let given_country = s(&input, "country");
    let country = match &given_country {
        Some(c) => Some(c.clone()),
        None => place_country(&ctx, false).await?,
    };
    let country_path = if given_country.is_none() { "provider" } else { "country" };
    if let Some(c) = &country {
        if opens_in(provider.as_ref(), c).await == Some(false) {
            return Err(invalid(country_path, not_opened_in(provider.as_ref(), c, &offered, tenant.sub_account_id.is_none()).await).into());
        }
    }
    let label = s(&input, "label");
    lock_key(db, &["payments.connect", &tenant.account_id, tenant.sub_account_id.as_deref().unwrap_or_default(), provider.id()]).await?;
    if let Some((row, link)) = unfinished(db, tenant, provider.as_ref(), country.as_deref(), given_country.is_some(), label.as_deref()).await? {
        return Ok(kept(&ctx, json!({ "account": account_out(&row), "onboardingUrl": link })));
    }
    let operation = ctx.operation_id.as_deref().ok_or_else(|| Error::other("Connecting a Payment account requires an operation id."))?;
    let key = hash_input("payments.accounts.connect", &json!([tenant.account_id, tenant.sub_account_id, tenant.principal.kind.as_str(), tenant.principal.id, operation]));
    let request = ConnectRequest {
        account_id: tenant.account_id.clone(),
        sub_account_id: tenant.sub_account_id.clone(),
        label: label.clone(),
        country,
        idempotency_key: Some(key),
    };
    let started = match provider.connect(request).await {
        Ok(started) => started,
        Err(ProviderError::Refusal(refusal)) => return Err(invalid(if refusal.code == "country_required" { "country" } else { "provider" }, refusal.message).into()),
        Err(ProviderError::Failed(error)) => return Err(error),
    };
    let others = sql_one(
        db,
        "SELECT count(*) AS n FROM payments.accounts WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2::uuid AND status <> 'disconnected' AND deleted_at IS NULL",
        params![tenant.account_id.as_str(), opt(tenant.sub_account_id.clone())],
    )
    .await?;
    let id = madops_base::ids::new_id();
    db.query(
        "INSERT INTO payments.accounts (account_id, id, sub_account_id, provider, provider_account_id, label, is_default, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, clock_timestamp())",
        params![
            tenant.account_id.as_str(),
            id.as_str(),
            opt(tenant.sub_account_id.clone()),
            provider.id(),
            started.provider_account_id.as_str(),
            opt(label),
            others.as_ref().map_or(0, |o| n(o, "n")) == 0
        ],
    )
    .await?;
    add_provider_connection(
        db,
        &NewProviderConnection { id: None, provider: provider.id().to_owned(), reference: id.clone(), secrets: vec![provider.signing_secret(Some(&started.provider_account_id))] },
        Some(&connections()),
    )
    .await?;
    log_row(&ctx, "payment-account", &place, &id, None).await?;
    let row = account_of(db, tenant, &id, false).await?.ok_or_else(|| Error::other("the Payment account vanished"))?;
    Ok(json!({ "account": account_out(&row), "onboardingUrl": started.onboarding_url }))
}

async fn onboarding(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let row = account_of(db_of(&ctx)?, &ctx.tenant, &st(&input, "id"), false).await?.ok_or_else(not_found)?;
    let status = st(&row, "status");
    if status != "onboarding" {
        return Err(invalid(
            "id",
            if status == "ready" {
                "This Payment account has finished the provider's onboarding already and takes payments."
            } else {
                "This Payment account is disconnected, so its onboarding cannot go on. Connect the provider again instead."
            },
        )
        .into());
    }
    let provider_id = st(&row, "provider");
    let provider = deps.provider(&provider_id).await?;
    let title = provider.as_ref().map_or_else(|| provider_id.clone(), |p| p.title().to_owned());
    let asked = match &provider {
        Some(p) => p.onboarding_link(&st(&row, "provider_account_id")).await,
        None => None,
    };
    match asked {
        None => Err(invalid("id", format!("{title} cannot open this account's onboarding again here. Disconnect it and connect the provider again.")).into()),
        Some(Ok(link)) => Ok(json!({ "onboardingUrl": link.onboarding_url })),
        Some(Err(ProviderError::Refusal(refusal))) => Err(invalid("id", refusal.message).into()),
        Some(Err(ProviderError::Failed(error))) => Err(error),
    }
}

async fn listed_rows(ctx: &Ctx) -> Result<Vec<Value>, Error> {
    sql_rows(
        db_of(ctx)?,
        "SELECT * FROM payments.accounts WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2::uuid AND deleted_at IS NULL ORDER BY created_at, id",
        params![ctx.tenant.account_id.as_str(), opt(ctx.tenant.sub_account_id.clone())],
    )
    .await
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let mut found = listed_rows(&ctx).await?;
    let check = s(&input, "check");
    if let Some(row) = check.as_ref().and_then(|id| found.iter().find(|row| st(row, "id") == *id)) {
        let (platform, provider, theirs) = (deps.platform.clone(), st(row, "provider"), st(row, "provider_account_id"));
        ctx.read_outside(async move {
            let error = match tokio::time::timeout(ANSWERS_IN, look(&platform, &provider, &theirs)).await {
                Ok(Ok(())) => return Ok(()),
                Ok(Err(error)) => error.to_string(),
                Err(late) => late.to_string(),
            };
            report_error("payments.accounts.list", &error);
            Err(invalid("check", "The payment provider has not answered. Try again in a moment.").into())
        })
        .await?;
        found = listed_rows(&ctx).await?;
    }
    let mut accounts = Vec::new();
    for row in &found {
        let provider = deps.provider(&st(row, "provider")).await?;
        let pa = st(row, "provider_account_id");
        if check.is_none() && st(row, "status") != "disconnected" {
            look_soon(&deps.platform, &st(row, "provider"), &pa)?;
        }
        let currencies = match &provider {
            Some(p) => p.currencies(&pa).await.map_err(provider_error)?,
            None => Vec::new(),
        };
        let (name, country) = match &provider {
            Some(p) => match p.profile(&pa).await {
                Some(Ok(held)) => (held.name, held.country),
                _ => (None, None),
            },
            None => (None, None),
        };
        let mut out = crate::util::object(account_out(row));
        out.insert("currencies".into(), json!(currencies));
        out.insert("runsSubscriptions".into(), json!(provider.as_ref().is_some_and(|p| p.subscriptions().is_some())));
        out.insert("name".into(), json!(name));
        out.insert("country".into(), json!(country));
        accounts.push(Value::Object(out));
    }
    Ok(json!({ "accounts": accounts }))
}

async fn providers_list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let country = place_country(&ctx, true).await?;
    let mut providers = Vec::new();
    for p in deps.offered().await? {
        let (has, countries) = match p.countries().await {
            None => (false, None),
            Some(Err(_)) => (true, None),
            Some(Ok(list)) => (true, list),
        };
        let serves = if !has {
            Some(true)
        } else {
            countries.as_ref().map(|list| country.as_ref().is_some_and(|c| list.contains(c)))
        };
        providers.push(json!({
            "id": p.id(),
            "title": p.title(),
            "methods": p.methods().iter().map(|m| method_name(*m)).collect::<Vec<_>>(),
            "needsCountry": p.needs_country() == Some(true),
            "countries": countries,
            "servesCountry": if country.is_none() { Value::Null } else { json!(serves) },
        }));
    }
    Ok(json!({ "country": country, "providers": providers }))
}

async fn set_default(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let tenant = &ctx.tenant;
    let place = row_place(&ctx);
    let target = account_of(db, tenant, &st(&input, "id"), true).await?.ok_or_else(not_found)?;
    if !can_take_payments(&target) {
        return Err(invalid("id", "This Payment account cannot take payments yet, so it cannot be the default for new sales. Finish the provider's onboarding first.").into());
    }
    if b(&target, "is_default") {
        return Ok(kept(&ctx, account_out(&target)));
    }
    let current = sql_rows(
        db,
        "SELECT id FROM payments.accounts WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2::uuid AND is_default AND deleted_at IS NULL ORDER BY id FOR UPDATE",
        params![tenant.account_id.as_str(), opt(tenant.sub_account_id.clone())],
    )
    .await?;
    for old in &current {
        let old_id = st(old, "id");
        let before = snap(db, "payment-account", &place, &old_id, false).await?;
        db.query("UPDATE payments.accounts SET is_default = false, version = version + 1 WHERE account_id = $1 AND id = $2", params![tenant.account_id.as_str(), old_id.as_str()]).await?;
        log_row(&ctx, "payment-account", &place, &old_id, before.as_ref()).await?;
    }
    let target_id = st(&target, "id");
    let before = snap(db, "payment-account", &place, &target_id, false).await?;
    db.query("UPDATE payments.accounts SET is_default = true, version = version + 1 WHERE account_id = $1 AND id = $2", params![tenant.account_id.as_str(), target_id.as_str()]).await?;
    log_row(&ctx, "payment-account", &place, &target_id, before.as_ref()).await?;
    let row = account_of(db, tenant, &target_id, false).await?.ok_or_else(not_found)?;
    Ok(account_out(&row))
}

pub async fn running_on(db: &Db, account_id: &str, payment_account_id: &str) -> Result<i64, Error> {
    let running = sql_one(
        db,
        "SELECT count(*) AS n FROM payments.subscriptions WHERE account_id = $1 AND payment_account_id = $2 AND status <> 'cancelled' AND deleted_at IS NULL",
        params![account_id, payment_account_id],
    )
    .await?;
    Ok(running.as_ref().map_or(0, |r| n(r, "n")))
}

async fn disconnect(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let tenant = &ctx.tenant;
    let place = row_place(&ctx);
    let target = account_of(db, tenant, &st(&input, "id"), true).await?.ok_or_else(not_found)?;
    if st(&target, "status") == "disconnected" {
        return Ok(kept(&ctx, account_out(&target)));
    }
    let target_id = st(&target, "id");
    let count = running_on(db, &tenant.account_id, &target_id).await?;
    if count > 0 {
        let one = count == 1;
        return Err(invalid(
            "id",
            format!(
                "{count} running subscription{} use{} this Payment account. Move or end {} first, then disconnect it.",
                if one { "" } else { "s" },
                if one { "s" } else { "" },
                if one { "it" } else { "them" }
            ),
        )
        .into());
    }
    let before = snap(db, "payment-account", &place, &target_id, false).await?;
    db.query("SELECT payments.account_disconnect($1)", params![target_id.as_str()]).await?;
    log_row(&ctx, "payment-account", &place, &target_id, before.as_ref()).await?;
    let gone = json!({ "paymentAccountId": target_id, "attentionResolved": format!("payments:payment-account:{target_id}") });
    business_event(&ctx, "payments.account.disconnected", tenant.sub_account_id.as_deref(), gone);
    let row = account_of(db, tenant, &target_id, false).await?.ok_or_else(|| ToolError::new(ErrorCode::NotFound, "Not found."))?;
    Ok(account_out(&row))
}

async fn card_fields(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let account_id = ctx.tenant.account_id.clone();
    let here = ctx.tenant.sub_account_id.clone();
    let seller = s(&input, "sellerAccountId");
    let sub = s(&input, "subAccountId");
    if seller.is_none() == sub.is_none() {
        return Err(invalid("sellerAccountId", "Name either sellerAccountId (the Account selling) or subAccountId (whose billing card it is).").into());
    }
    let mut found: Option<(String, String)> = None;
    if let Some(seller) = seller {
        if !ctx.via.iter().any(|v| v == "snapshots.shared.get") {
            return Err(ToolError::new(ErrorCode::Forbidden, "Another Account's card fields open only for a priced share link: ask snapshots.shared.get with the link's token.").into());
        }
        if here.is_some() {
            return Err(invalid("sellerAccountId", "Another Account's sale is paid at Account scope, not from inside a Sub-account.").into());
        }
        if seller == account_id {
            return Err(invalid("sellerAccountId", "An Account does not buy from itself.").into());
        }
        let target = sql_one(db, "SELECT payments.account_sale_target($1) AS t", params![seller.as_str()]).await?.map(|r| get(&r, "t").clone()).filter(|t| !t.is_null());
        let provider_account_id = match &target {
            Some(t) => deps.provider_account_of(&st(t, "paymentAccountId")).await?,
            None => None,
        };
        if let (Some(t), Some(pa)) = (target, provider_account_id) {
            found = Some((st(&t, "provider"), pa));
        }
    } else if let Some(sub) = sub {
        let reached = match &here {
            Some(h) => sub == *h,
            None => sql_one(db, "SELECT $1::uuid = ANY ((SELECT tenancy.sub_account_ids())::uuid[]) AS ok", params![sub.as_str()]).await?.is_some_and(|r| b(&r, "ok")),
        };
        if !reached {
            return Err(not_found().into());
        }
        let live = sql_one(db, "SELECT tenancy.sub_account_live($1, $2) AS live", params![account_id.as_str(), sub.as_str()]).await?.is_some_and(|r| b(&r, "live"));
        if !live {
            return Err(not_found().into());
        }
        if let Some(selling) = deps.selling_account(&account_id, &sub).await? {
            found = deps.account_payment_account(&account_id, &selling, false).await?.map(|a| (a.provider, a.provider_account_id));
        }
    }
    let Some((provider_id, provider_account_id)) = found else { return Ok(json!({ "url": null })) };
    let Some(provider) = deps.provider(&provider_id).await? else { return Ok(json!({ "url": null })) };
    Ok(json!({ "url": provider.card_fields_or_refusal(CardFieldsRequest { provider_account_id, setup_id: String::new() }).map_err(provider_error)?.url }))
}

const MOST: i64 = 1_000_000_000_000;

pub const SALE_KEY: &str = "account-sale:";

async fn account_sale(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let account_id = ctx.tenant.account_id.clone();
    let seller = st(&input, "sellerAccountId");
    let reference = st(&input, "reference");
    let description = st(&input, "description");
    let amount_micros = n(get(&input, "amount"), "amountMicros");
    let currency = st(get(&input, "amount"), "currency");
    if seller == account_id {
        return Err(invalid("sellerAccountId", "An Account does not buy from itself.").into());
    }
    let found = sql_one(db, "SELECT payments.account_sale_target($1) AS t", params![seller.as_str()]).await?.map(|r| get(&r, "t").clone()).filter(|t| !t.is_null());
    let provider_account_id = match &found {
        Some(t) => deps.provider_account_of(&st(t, "paymentAccountId")).await?,
        None => None,
    };
    let (Some(target), Some(provider_account_id)) = (found, provider_account_id) else {
        return Err(invalid("sellerAccountId", "The seller has no working Payment account to take this payment.").into());
    };
    let payment_account_id = st(&target, "paymentAccountId");
    let paid = sql_one(
        db,
        "SELECT status, provider_payment_id, amount::text, currency, created_at < now() - interval '1 hour' AS old FROM payments.account_sales
          WHERE account_id = $1 AND counterparty_account_id = $2 AND direction = 'bought' AND reference = $3",
        params![account_id.as_str(), seller.as_str(), reference.as_str()],
    )
    .await?;
    let provider = provider_of(&deps, &st(&target, "provider")).await?;
    let key = format!("{SALE_KEY}{account_id}:{reference}");
    lock_provider_key(db, &payment_account_id, &key).await?;
    if let Some(paid) = paid {
        let status = st(&paid, "status");
        let check = if status == "pending" {
            let lookup = FindChargeRequest {
                provider_account_id: provider_account_id.clone(),
                idempotency_key: key.clone(),
                payment_id: None,
                any_amount: false,
                expected: PaymentMatch { customer: Some(account_id.clone()), amount_micros: n(&paid, "amount"), currency: st(&paid, "currency") },
            };
            match provider.find_charge(lookup).await {
                Some(Ok(Some(FoundCharge::ActionRequired { check, .. }))) => Some(check.url),
                Some(Ok(Some(FoundCharge::Succeeded { id, .. }))) if st(&paid, "provider_payment_id") == key => {
                    deps.sale_taken(&seller, &key, &id).await?;
                    return Ok(kept(&ctx, json!({ "status": "paid", "providerPaymentId": id })));
                }
                Some(Ok(Some(FoundCharge::Failed { reason, .. }))) if st(&paid, "provider_payment_id") == key => {
                    deps.sale_never_taken(&seller, &key).await?;
                    return Err(invalid("card", format!("The payment was refused: {reason}")).into());
                }
                Some(Ok(None)) if b(&paid, "old") && st(&paid, "provider_payment_id") == key => {
                    deps.sale_never_taken(&seller, &key).await?;
                    return Err(invalid("reference", "The payment provider never received this payment, so nothing was taken.").into());
                }
                _ => None,
            }
        } else {
            None
        };
        let mut out = json!({ "status": status, "providerPaymentId": get(&paid, "provider_payment_id") });
        if let Some(url) = check {
            out["check"] = json!({ "url": url });
        }
        return Ok(kept(&ctx, out));
    }
    let request = ChargeRequest {
        provider_account_id: provider_account_id.clone(),
        amount_micros,
        currency: currency.clone(),
        method: PaymentMethodKind::Card,
        card: Some(st(&input, "card")),
        saved_token: None,
        customer: account_id.clone(),
        description: description.clone(),
        sub_account_id: None,
        idempotency_key: key.clone(),
        keep_card: None,
        wallet_top_up: false,
        invoice_id: None,
    };
    ctx.services.costs(CostEstimate { amount_micros, currency: currency.clone(), description: description.clone() }).await?;
    let charged = match ask_provider_checked(Asked::Never, Case { what: "charge", provider: provider.id(), reference: &key }, || provider.charge(request.clone())).await? {
        ProviderOutcome::Done(charged) => charged,
        ProviderOutcome::Declined(refusal) => return Err(invalid("card", format!("The payment was refused: {}", refusal.message)).into()),
        ProviderOutcome::Unknown => ChargeAnswer::Processing { id: key },
    };
    deps.record_sale_charge(crate::deps::SaleCharge {
        seller_account_id: seller.clone(),
        payment_account_id: payment_account_id.clone(),
        provider_payment_id: charged.id().to_owned(),
        buyer_account_id: account_id.clone(),
        reference: reference.clone(),
        amount_micros,
        currency: currency.clone(),
    })
    .await?;
    let status = if matches!(charged, ChargeAnswer::Succeeded { .. }) { "paid" } else { "pending" };
    let id = madops_base::ids::new_id();
    db.query(
        "INSERT INTO payments.account_sales (account_id, id, counterparty_account_id, direction, amount, currency, description, reference, payment_account_id, provider_payment_id, status)
         VALUES ($1, $2, $3, 'bought', $4, $5, $6, $7, $8, $9, $10)",
        params![
            account_id.as_str(),
            id.as_str(),
            seller.as_str(),
            amount_micros.to_string(),
            currency.as_str(),
            description.as_str(),
            reference.as_str(),
            payment_account_id.as_str(),
            charged.id(),
            status
        ],
    )
    .await?;
    db.query(
        "SELECT payments.account_sale_sold($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        params![
            seller.as_str(),
            madops_base::ids::new_id(),
            amount_micros.to_string(),
            currency.as_str(),
            description.as_str(),
            reference.as_str(),
            payment_account_id.as_str(),
            charged.id(),
            "pending"
        ],
    )
    .await?;
    log_row(&ctx, "account-sale", &RowPlace::new(None, account_id.clone()), &id, None).await?;
    let mut out = json!({ "status": status, "providerPaymentId": charged.id() });
    if let ChargeAnswer::ActionRequired { check, .. } = &charged {
        out["check"] = json!({ "url": check.url });
    }
    Ok(out)
}

pub fn tools() -> Vec<Tool> {
    let account_listed = payment_account().extend([
        ("currencies", z::array(z::string())),
        ("runsSubscriptions", z::boolean()),
        ("name", z::string().nullable()),
        ("country", z::string().nullable()),
    ]);
    vec![
        pay_tool(
            RoleAction::ManageSettings,
            Tool {
                name: "payments.accounts.connect",
                title: "Connect a Payment account",
                description: "Connects a payment provider's account through the provider's own onboarding: for the Sub-account the call runs in, or at Account scope for the Account. The account starts in onboarding and takes payments once the provider says it is ready. The provider opens it in the business's country: the one given, else the Sub-account's; at Account scope only the one given (Stripe refuses without one). A provider that opens no accounts for businesses in that country, as the provider itself lists them (Stripe in Georgia, say; payments.providers.list's servesCountry), is refused before any onboarding opens, saying what the business can do instead; any other refusal is the provider's own, in its words. payments.accounts.onboarding gives a fresh link while it is onboarding.",
                input: z::object([("provider", z::string().min(1.0)), ("label", z::string().trim().min(1.0).optional()), ("country", country_code().optional())]),
                output: z::object([("account", payment_account()), ("onboardingUrl", z::url())]),
                scope: ToolScope::Either,
                tables: vec!["payments.accounts"],
                action_class: ActionClass::Reversible,
                sensitive: setting(),
                includes: vec![CLIENT_READ],
                examples: vec![json!({ "provider": "fake" })],
                handler: handler(connect),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::ManageSettings,
            Tool {
                name: "payments.accounts.onboarding",
                title: "Continue a Payment account's onboarding",
                description: "A fresh link into the provider's own onboarding for a Payment account still in onboarding, for the Sub-account the call runs in or at Account scope the Account's own: the way back when the first link was closed or expired. It changes nothing.",
                input: z::object([("id", id())]),
                output: z::object([("onboardingUrl", z::url())]),
                scope: ToolScope::Either,
                tables: vec![],
                action_class: ActionClass::Read,
                sensitive: setting(),
                examples: vec![json!({ "id": EXAMPLE_ID })],
                handler: handler(onboarding),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.accounts.list",
                title: "List Payment accounts",
                description: "The Payment accounts of the Sub-account the call runs in, or at Account scope the Account's own, oldest first, each with the currencies its provider takes payments in, whether its provider runs subscriptions itself (runsSubscriptions: a Client plan's or resold product's page needs it), and the business name and country (ISO 3166-1 alpha-2) the provider holds for it, each null while the provider holds none (an onboarding not finished). check asks the provider first how the Payment account of that id stands now.",
                input: z::object([("check", id().optional())]),
                output: z::object([("accounts", z::array(account_listed))]),
                scope: ToolScope::Either,
                tables: vec![],
                action_class: ActionClass::Read,
                examples: vec![json!({})],
                handler: handler(list),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.providers.list",
                title: "List payment providers",
                description: "The payment providers a Payment account can be connected through (payments.accounts.connect takes the id), each with the payment methods its accounts take, whether it needs the business's country to connect (needsCountry: at Account scope nothing fills it), the countries whose businesses it opens accounts for, as the provider lists them (countries; null for any, or while its list cannot be read), and whether it opens one in the Sub-account's country (servesCountry; null at Account scope, while the Sub-account names no country, or while the provider's list cannot be read). country is the Sub-account's country, null when it has none.",
                input: z::object([]),
                output: z::object([
                    ("country", country_code().nullable()),
                    (
                        "providers",
                        z::array(z::object([
                            ("id", z::string()),
                            ("title", z::string()),
                            ("methods", z::array(z::string())),
                            ("needsCountry", z::boolean()),
                            ("countries", z::array(z::string()).nullable()),
                            ("servesCountry", z::boolean().nullable()),
                        ])),
                    ),
                ]),
                scope: ToolScope::Either,
                tables: vec![],
                action_class: ActionClass::Read,
                includes: vec![CLIENT_READ],
                examples: vec![json!({})],
                handler: handler(providers_list),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::ManageSettings,
            Tool {
                name: "payments.accounts.set-default",
                title: "Make a Payment account the default",
                description: "New sales of the place use this Payment account. Payments, refunds and subscriptions already taken stay on the account that took them.",
                input: z::object([("id", id())]),
                output: payment_account(),
                scope: ToolScope::Either,
                tables: vec!["payments.accounts"],
                action_class: ActionClass::Reversible,
                sensitive: setting(),
                examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
                handler: handler(set_default),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::ManageSettings,
            Tool {
                name: "payments.accounts.disconnect",
                title: "Disconnect a Payment account",
                description: "Stops a Payment account taking new payments. An account that running subscriptions use cannot be disconnected until they are moved or ended. Undo cannot reconnect it: its readiness is the provider's word, so connect it again instead.",
                input: z::object([("id", id())]),
                output: payment_account(),
                scope: ToolScope::Either,
                tables: vec!["payments.accounts"],
                action_class: ActionClass::Compensatable,
                undo: UndoRule::none("A disconnected Payment account is connected again with payments.accounts.connect, not undone: whether it may take payments is the provider's word."),
                sensitive: setting(),
                examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
                handler: handler(disconnect),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.card-fields.get",
                title: "Open the card fields of a Payment account",
                description: "Use this to open a payment provider's own card fields, in a frame, for the Payment account a card is for. With sellerAccountId, the Account that sells to this one, asked only inside snapshots.shared.get for a priced share link (the token goes to snapshots.purchase as its card); with subAccountId, the Payment account that Sub-account's Brand sells through (the token goes to wallet.billing-card.set). The page asks the frame for a token with the CARD_FIELDS_* messages; the card number never reaches us. url is null when there is no working Payment account there.",
                input: z::object([("sellerAccountId", id().optional()), ("subAccountId", id().optional())]),
                output: z::object([("url", z::string().nullable())]),
                scope: ToolScope::Either,
                tables: vec![],
                action_class: ActionClass::Read,
                examples: vec![json!({ "subAccountId": EXAMPLE_ID })],
                handler: handler(card_fields),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Create,
            Tool {
                name: "payments.account-sales.charge",
                title: "Pay another Account's sale",
                description: "Pays another Account for what it sells this Account, through the seller Account's own Payment account, from inside the purchase that sells it (snapshots.purchase, at the listing's price): it is never called on its own. A declined card charges nothing and answers why. The same reference answers the first payment again and charges nothing.",
                input: z::object([
                    ("sellerAccountId", id()),
                    ("amount", money_input_ranged(Some(0), Some(MOST))),
                    ("card", not_a_guess(z::string().min(1.0))),
                    ("description", z::string().min(1.0)),
                    ("reference", z::string().min(1.0)),
                ]),
                output: z::object([("status", z::enumeration(&["paid", "pending"])), ("providerPaymentId", z::string()), ("check", z::object([("url", z::string())]).optional())]),
                scope: ToolScope::Account,
                tables: vec!["payments.account_sales"],
                action_class: ActionClass::Compensatable,
                sensitive: Some(Sensitivity::always(SensitiveKind::MoneyAboveCap)),
                nested_in: Some(vec!["snapshots.purchase"]),
                examples: vec![json!({ "sellerAccountId": EXAMPLE_ID, "amount": { "amountMicros": 49_000_000, "currency": "USD" }, "card": "tok_fake_visa", "description": "Dental starter", "reference": "example-purchase" })],
                handler: handler(account_sale),
                ..Tool::default()
            },
        ),
    ]
}
