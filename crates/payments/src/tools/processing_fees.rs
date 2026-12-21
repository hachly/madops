// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{Ctx, kept};
use madops_base::error::Error;
use madops_base::params;
use madops_base::tool::{ActionClass, RoleAction, SensitiveKind, Sensitivity, Tool, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::common::{RowPlace, account_of, db_of, invalid, log_row, method_name, not_found, pay_tool, place_of, provider_of, snap, sql_rows};
use crate::deps::{Deps, deps};
use crate::money::is_whole_minor;
use crate::processing_fees::{FEE_BPS_MAX, FEE_METHODS, ProcessingFee, SURCHARGE_NOTICE, processing_fee_of, surcharge_check};
use crate::schemas::{EXAMPLE_ID, id, money_input_schema, money_schema, payment_method_kind};
use crate::util::{get, is_null, n, st};

fn fee_method() -> Schema {
    z::enumeration(&FEE_METHODS)
}

fn fee_out_schema() -> Schema {
    z::object([
        ("paymentAccountId", id()),
        ("label", z::string().nullable()),
        ("provider", z::string()),
        ("offers", z::array(payment_method_kind())),
        ("on", z::boolean()),
        ("basisPoints", z::number().int()),
        ("flat", money_schema().nullable()),
        ("methods", z::array(fee_method())),
    ])
}

async fn fee_out(deps: &Deps, account: &Value, fee: &ProcessingFee) -> Result<Value, Error> {
    let offers: Vec<&str> = match deps.provider(&st(account, "provider")).await? {
        Some(p) => p.methods().iter().map(|m| method_name(*m)).collect(),
        None => Vec::new(),
    };
    Ok(json!({
        "paymentAccountId": get(account, "id"),
        "label": get(account, "label"),
        "provider": get(account, "provider"),
        "offers": offers,
        "on": fee.on,
        "basisPoints": fee.basis_points,
        "flat": fee.flat.as_ref().map(|(a, c)| json!({ "amountMicros": a, "currency": c })),
        "methods": fee.methods,
    }))
}

async fn get_fees(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let accounts = sql_rows(
        db_of(&ctx)?,
        "SELECT * FROM payments.accounts WHERE account_id = $1 AND sub_account_id = $2 AND deleted_at IS NULL AND status <> 'disconnected' ORDER BY created_at, id",
        params![place.account_id.as_str(), place.sub_account_id.as_str()],
    )
    .await?;
    let mut fees = Vec::with_capacity(accounts.len());
    for a in &accounts {
        fees.push(fee_out(&deps, a, &processing_fee_of(Some(a))).await?);
    }
    Ok(json!({ "fees": fees, "notice": SURCHARGE_NOTICE }))
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    if ["on", "basisPoints", "flat", "methods"].iter().all(|k| input.get(*k).is_none()) {
        return Err(invalid("on", "Name something to change: on, basisPoints, flat or methods.").into());
    }
    let flat = input.get("flat");
    if let Some(flat) = flat.filter(|f| f.is_object()) {
        if n(flat, "amountMicros") < 0 || !is_whole_minor(n(flat, "amountMicros"), &st(flat, "currency")) {
            return Err(invalid("flat", "A flat fee is an amount of 0 or more in whole minor units, such as cents; 0 or null takes it off.").into());
        }
    }
    let account_id = st(&input, "paymentAccountId");
    let account = account_of(db, &ctx.tenant, &account_id, true).await?;
    let Some(account) = account.filter(|a| !is_null(a, "sub_account_id") && st(a, "status") != "disconnected") else { return Err(not_found().into()) };
    let current = processing_fee_of(Some(&account));
    let next = ProcessingFee {
        on: input.get("on").and_then(Value::as_bool).unwrap_or(current.on),
        basis_points: input.get("basisPoints").and_then(Value::as_i64).unwrap_or(current.basis_points),
        flat: match flat {
            None => current.flat.clone(),
            Some(Value::Null) => None,
            Some(f) if n(f, "amountMicros") == 0 => None,
            Some(f) => Some((n(f, "amountMicros"), st(f, "currency"))),
        },
        methods: match input.get("methods") {
            None => current.methods.clone(),
            Some(_) => crate::util::unique(crate::util::strings(&input, "methods")),
        },
    };
    let provider = provider_of(&deps, &st(&account, "provider")).await?;
    let offers: Vec<&str> = provider.methods().iter().map(|m| method_name(*m)).collect();
    let missing: Vec<&str> = next.methods.iter().map(String::as_str).filter(|m| !offers.contains(m)).collect();
    if !missing.is_empty() {
        return Err(invalid("methods", format!("This Payment account's provider does not take {}; it takes {}.", missing.join(", "), offers.join(", "))).into());
    }
    if next.on && next.basis_points == 0 && next.flat.is_none() {
        return Err(invalid("basisPoints", "A fee switched on needs a share (basisPoints) or a flat amount.").into());
    }
    let warnings = surcharge_check(&next);
    if next == current {
        return Ok(kept(&ctx, json!({ "fee": fee_out(&deps, &account, &current).await?, "warnings": warnings })));
    }
    let id = st(&account, "id");
    let row_place = RowPlace::new(Some(place.sub_account_id.clone()), place.account_id.clone());
    let before = snap(db, "payment-account", &row_place, &id, false).await?;
    db.query(
        "UPDATE payments.accounts SET processing_fee = $3, version = version + 1 WHERE account_id = $1 AND id = $2",
        params![place.account_id.as_str(), id.as_str(), madops_base::json::stringify(&next.to_json())],
    )
    .await?;
    log_row(&ctx, "payment-account", &row_place, &id, before.as_ref()).await?;
    let after = account_of(db, &ctx.tenant, &id, false).await?.ok_or_else(not_found)?;
    Ok(json!({ "fee": fee_out(&deps, &after, &processing_fee_of(Some(&after))).await?, "warnings": warnings }))
}

pub fn tools() -> Vec<Tool> {
    vec![
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.processing-fees.get",
                title: "Read the processing fees",
                description: "The processing fee each of this Sub-account's Payment accounts passes on to payers, off unless switched on: a share of the amount in basis points (250 is 2.5%) and/or a flat amount, on the methods it names (cards by default); the whole fee is never more than 10% of the amount paid, so the lesser is charged. A payer bears it only on a hosted page (an invoice's pay page, a checkout's, a payment link's or a cart's), shown before paying and on the receipt as its own line; never on a renewal, staff's charge of a saved card, a document paid as it is signed, an upsell, a manual method or a gift card's part. The notice says where passing fees on is restricted.",
                input: z::object([]),
                output: z::object([("fees", z::array(fee_out_schema())), ("notice", z::string())]),
                tables: vec![],
                action_class: ActionClass::Read,
                examples: vec![json!({})],
                handler: handler(get_fees),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::ManageSettings,
            Tool {
                name: "payments.processing-fees.update",
                title: "Change a processing fee",
                description: "Sets the processing fee a Payment account passes on to payers on its hosted pages (an invoice's pay page, a checkout's, a payment link's, a cart's): on or off, a share of the amount paid now in basis points (0 to 1000, so at most 10%; 250 is 2.5%) worked out after a discount, with tax and before a tip, rounded half up to the minor unit, and/or a flat amount (whole minor units, 0 or more, added only to payments in its currency; 0 or null takes it off), on the methods named (from the ones its provider takes; cards by default). The whole fee, share and flat amount together, is never more than 10% of the amount paid (rounded half up to the minor unit): a payer is charged the lesser, and their page and receipt show that figure. Payers see it before paying and confirm it. A part left out stays as it is. Passing fees on is restricted in some places: switching one on answers that warning (warnings). Saving what is already set changes nothing.",
                input: z::object([
                    ("paymentAccountId", id()),
                    ("on", z::boolean().optional()),
                    ("basisPoints", z::number().int().min(0).max(FEE_BPS_MAX).optional()),
                    ("flat", money_input_schema().nullable().optional()),
                    ("methods", z::array(fee_method()).min(1).optional()),
                ]),
                output: z::object([("fee", fee_out_schema()), ("warnings", z::array(z::string()))]),
                tables: vec!["payments.accounts"],
                action_class: ActionClass::Reversible,
                sensitive: Some(Sensitivity::always(SensitiveKind::KeysPermissionsPayments)),
                examples: vec![json!({ "paymentAccountId": EXAMPLE_ID, "on": true, "basisPoints": 300 })],
                handler: handler(update),
                ..Tool::default()
            },
        ),
    ]
}
