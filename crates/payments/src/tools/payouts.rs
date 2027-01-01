// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{ChangeLine, Ctx, kept};
use madops_base::error::Error;
use madops_base::json::{JsonObject, iso_ms};
use madops_base::params;
use madops_base::record::Place;
use madops_base::record::util::lock_key;
use madops_base::seams::payment_providers::{Asked, Case, IDEMPOTENCY_WINDOW_MS, OptionalMethod, PayoutRecipient, PayoutRequest, PayoutStatus, ProviderError, ProviderOutcome, ask_provider_checked};
use madops_base::tool::{ActionClass, RoleAction, Tool, UndoRule, handler};
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};

use crate::common::{account_in, db_of, invalid, not_found, pay_tool, place_of, provider_of, record_event, sales_account, sql_one, staff};
use crate::deps::deps;
use crate::money::is_whole_minor;
use crate::schemas::{EXAMPLE_ID, id, instant, money_input_schema, money_schema};
use crate::util::{get, iso, ms_of, n, s, st};

fn payout_answer() -> Schema {
    z::object([("id", id()), ("status", z::enumeration(&["paid", "failed", "unknown"])), ("reason", z::string().nullable()), ("providerPayoutId", z::string().nullable())])
}

fn answer_of(p: &Value) -> Value {
    let status = st(p, "status");
    json!({
        "id": get(p, "id"),
        "status": if status == "paid" || status == "failed" { status } else { "unknown".to_owned() },
        "reason": get(p, "reason"),
        "providerPayoutId": get(p, "provider_payout_id"),
    })
}

fn payout_detail() -> Schema {
    z::object([
        ("id", id()),
        ("status", z::enumeration(&["pending", "unknown", "paid", "failed"])),
        ("reason", z::string().nullable()),
        ("reference", z::object([("module", z::string()), ("id", id())])),
        ("amount", money_schema()),
        ("providerPayoutId", z::string().nullable()),
        ("paymentAccountId", id()),
        ("createdAt", instant()),
        ("settledAt", instant().nullable()),
    ])
}

fn snapshot(p: &Value) -> JsonObject {
    crate::util::object(json!({
        "paymentAccountId": get(p, "payment_account_id"),
        "amount": { "amountMicros": n(p, "amount_micros"), "currency": get(p, "currency") },
        "reference": { "module": get(p, "reference_module"), "id": get(p, "reference_id") },
        "status": get(p, "status"),
        "reason": get(p, "reason"),
        "providerPayoutId": get(p, "provider_payout_id"),
    }))
}

fn payout_key(reference_id: &str) -> String {
    format!("payout:{reference_id}")
}

async fn payout_by_reference(ctx: &Ctx, place: &Place, module: &str, id: &str) -> Result<Option<Value>, Error> {
    sql_one(
        db_of(ctx)?,
        "SELECT * FROM payments.payouts WHERE sub_account_id = $1 AND account_id = $2 AND reference_module = $3 AND reference_id = $4 FOR UPDATE",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), module, id],
    )
    .await
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let now = ctx.now();
    let reference = get(&input, "reference");
    lock_key(db, &["payments.payout", &place.sub_account_id, &st(reference, "module"), &st(reference, "id")]).await?;
    let mut row = payout_by_reference(&ctx, &place, &st(reference, "module"), &st(reference, "id")).await?;
    if let Some(r) = &row {
        if st(r, "status") != "unknown" || ctx.via.iter().any(|name| name == "affiliate-payouts.settle") || now - ms_of(get(r, "created_at")).unwrap_or(0) >= IDEMPOTENCY_WINDOW_MS {
            return Ok(kept(&ctx, answer_of(r)));
        }
    }
    let account = match (&row, s(&input, "paymentAccountId")) {
        (Some(r), _) => account_in(db, &place.account_id, Some(&place.sub_account_id), &st(r, "payment_account_id"), false).await?,
        (None, Some(named)) => account_in(db, &place.account_id, Some(&place.sub_account_id), &named, false).await?,
        (None, None) => sales_account(db, &place).await?,
    };
    let Some(account) = account.filter(|a| st(a, "status") == "ready") else {
        return Err(invalid("paymentAccountId", "There is no ready Payment account here to pay out from.").into());
    };
    let provider = provider_of(&deps, &st(&account, "provider")).await?;
    if !provider.offers(OptionalMethod::Payout) {
        return Err(invalid("paymentAccountId", "This Payment account cannot pay out: its provider does not make payouts.").into());
    }
    let made = row.is_none();
    if row.is_none() {
        let amount = get(&input, "amount");
        if n(amount, "amountMicros") <= 0 || !is_whole_minor(n(amount, "amountMicros"), &st(amount, "currency")) {
            return Err(invalid("amount", "Pay out a positive amount in whole minor units, such as cents.").into());
        }
        let new_id = madops_base::ids::new_id();
        let recipient = get(&input, "recipient");
        row = sql_one(
            db,
            "INSERT INTO payments.payouts (sub_account_id, account_id, id, payment_account_id, recipient_name, recipient_email, amount_micros, currency, description, reference_module, reference_id, status, created_at)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, 'unknown', $12) RETURNING *",
            params![
                place.sub_account_id.as_str(),
                place.account_id.as_str(),
                new_id.as_str(),
                st(&account, "id"),
                st(recipient, "name"),
                st(recipient, "email"),
                n(amount, "amountMicros"),
                st(amount, "currency"),
                st(&input, "description"),
                st(reference, "module"),
                st(reference, "id"),
                iso_ms(now)
            ],
        )
        .await?;
    }
    let Some(before) = row else { return Err(Error::other("the payout vanished as it was made")) };
    let request = PayoutRequest {
        provider_account_id: st(&account, "provider_account_id"),
        recipient: PayoutRecipient { name: st(&before, "recipient_name"), email: st(&before, "recipient_email") },
        amount_micros: n(&before, "amount_micros"),
        currency: st(&before, "currency"),
        description: st(&before, "description"),
        idempotency_key: payout_key(&st(&before, "reference_id")),
    };
    let answer = ask_provider_checked(if made { Asked::Never } else { Asked::Before }, Case { what: "payout", provider: provider.id(), reference: &request.idempotency_key }, || {
        let provider = provider.clone();
        let request = request.clone();
        async move { provider.payout(request).await.unwrap_or_else(|| Err(ProviderError::Failed(Error::other("the provider makes no payouts")))) }
    })
    .await?;
    let (status, reason, reference_id): (&str, Option<String>, Option<String>) = match answer {
        ProviderOutcome::Done(value) => (if value.status == PayoutStatus::Paid { "paid" } else { "pending" }, None, Some(value.id)),
        ProviderOutcome::Declined(refusal) => ("failed", Some(refusal.message), None),
        ProviderOutcome::Unknown => ("unknown", None, None),
    };
    let after = sql_one(
        db,
        "UPDATE payments.payouts SET status = $4, reason = $5, provider_payout_id = coalesce($6, provider_payout_id),
                settled_at = CASE WHEN $4 IN ('paid', 'failed') THEN $7::timestamptz ELSE settled_at END, version = version + 1
          WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING *",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), st(&before, "id"), status, reason, reference_id, iso_ms(now)],
    )
    .await?
    .ok_or_else(|| Error::other("the payout vanished as it was answered"))?;
    ctx.activity.change(ChangeLine::new(
        "payout",
        st(&after, "id"),
        if made { None } else { Some(snapshot(&before)) },
        Some(snapshot(&after)),
        if made { None } else { Some(n(&before, "version")) },
        n(&after, "version"),
    ));
    Ok(answer_of(&after))
}

async fn get_payout(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let p = sql_one(
        db_of(&ctx)?,
        "SELECT * FROM payments.payouts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), st(&input, "id")],
    )
    .await?
    .ok_or_else(not_found)?;
    Ok(json!({
        "id": get(&p, "id"),
        "status": get(&p, "status"),
        "reason": get(&p, "reason"),
        "reference": { "module": get(&p, "reference_module"), "id": get(&p, "reference_id") },
        "amount": { "amountMicros": n(&p, "amount_micros"), "currency": get(&p, "currency") },
        "providerPayoutId": get(&p, "provider_payout_id"),
        "paymentAccountId": get(&p, "payment_account_id"),
        "createdAt": iso(get(&p, "created_at")),
        "settledAt": iso(get(&p, "settled_at")),
    }))
}

pub async fn payout_settled(ctx: &Ctx, place: &Place, account: &Value, type_: &str, data: &Map<String, Value>) -> Result<bool, Error> {
    let provider_id = data.get("payoutId").and_then(Value::as_str).map(str::to_owned);
    let key = data.get("idempotencyKey").and_then(Value::as_str).and_then(|k| k.strip_prefix("payout:")).map(str::to_owned);
    if provider_id.is_none() && key.is_none() {
        return Ok(false);
    }
    let paid = type_ == "payout.paid";
    let reason = if paid {
        None
    } else {
        Some(data.get("reason").and_then(Value::as_str).filter(|r| !r.is_empty()).unwrap_or("The payment provider could not make the payout.").to_owned())
    };
    let db = db_of(ctx)?;
    let before = sql_one(
        db,
        "SELECT * FROM payments.payouts WHERE sub_account_id = $1 AND account_id = $2 AND payment_account_id = $3 AND status IN ('unknown', 'pending')
        AND (provider_payout_id = $4 OR ($5::text IS NOT NULL AND reference_id::text = $5)) FOR UPDATE",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), st(account, "id"), provider_id.clone(), key],
    )
    .await?;
    let Some(before) = before else { return Ok(false) };
    let after = sql_one(
        db,
        "UPDATE payments.payouts SET status = $4, reason = $5, provider_payout_id = coalesce(provider_payout_id, $6), settled_at = statement_timestamp(), version = version + 1
      WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING *",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), st(&before, "id"), if paid { "paid" } else { "failed" }, reason, provider_id],
    )
    .await?;
    let Some(after) = after else { return Ok(false) };
    let after_id = st(&after, "id");
    ctx.activity.change(ChangeLine::new("payout", after_id.clone(), Some(snapshot(&before)), Some(snapshot(&after)), Some(n(&before, "version")), n(&after, "version")));
    record_event(
        ctx,
        "payments.payout.settled",
        Some(&place.sub_account_id),
        "payout",
        &after_id,
        json!({ "payoutId": after_id, "reference": { "module": get(&after, "reference_module"), "id": get(&after, "reference_id") }, "status": get(&after, "status"), "reason": get(&after, "reason") }),
    );
    Ok(true)
}

pub fn tools() -> Vec<Tool> {
    vec![
        pay_tool(
            RoleAction::Refund,
            Tool {
                name: "payments.payouts.create",
                title: "Pay money out",
                description: "Pays money out of a Payment account that can pay out (the one named, else the one new sales use) to someone by name and email, for the module that owes it (an affiliate's commissions). Asked again with the same reference, it answers the same payout and pays nothing more, even after a timeout. Answers paid, failed with the provider's reason, or unknown while the provider has not said (its signed event settles it).",
                input: z::object([
                    ("paymentAccountId", id().optional()),
                    ("recipient", z::object([("name", z::string().trim().min(1).max(200)), ("email", z::email())])),
                    ("amount", money_input_schema()),
                    ("description", z::string().trim().min(1).max(500)),
                    ("reference", z::object([("module", z::enumeration(&["affiliates"])), ("id", id())])),
                ]),
                output: payout_answer(),
                tables: vec!["payments.payouts"],
                action_class: ActionClass::Irreversible,
                undo: UndoRule::none("Money paid out cannot be taken back."),
                nested_in: Some(vec!["affiliate-payouts.create", "affiliate-payouts.settle"]),
                principals: staff(),
                examples: vec![json!({ "recipient": { "name": "Ada Lovelace", "email": "ada@example.com" }, "amount": { "amountMicros": 25_000_000, "currency": "USD" }, "description": "Affiliate commissions", "reference": { "module": "affiliates", "id": "00000000-0000-7000-8000-000000000001" } })],
                handler: handler(create),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.payouts.get",
                title: "Get a payout",
                description: "Reads one payout as it stands now: paid, failed with the provider's reason, pending (the provider is paying it, and its signed event settles it) or unknown (the provider has not answered yet), its amount, the Payment account it is paid from, the provider's payout id, and the module's own payout it pays (its reference).",
                input: z::object([("id", id())]),
                output: payout_detail(),
                tables: vec![],
                action_class: ActionClass::Read,
                examples: vec![json!({ "id": EXAMPLE_ID })],
                handler: handler(get_payout),
                ..Tool::default()
            },
        ),
    ]
}
