// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use madops_base::runtime::operations::operation_token;
use madops_base::context::{BusinessEventInput, CallResult, Caller, ChangeLine, Ctx, NeededRight, NestedCallOptions, OutsideAgain, OutsideOptions, kept};
use madops_base::db::{Db, Param, Row};
use madops_base::error::{Error, NeedsPerson};
use madops_base::ids::new_id;
use madops_base::indexmap::IndexMap;
use madops_base::json::iso_ms;
use madops_base::outbox::{ActionInput, AppendOptions, append_action};
use madops_base::record::{EXAMPLE_ID, Place, changed, db_of, invalid, json_object, not_found, one, opt_text, place_of, record_tool, rows, standard_values, text};
use madops_base::runtime::operations::{DERIVED_OPERATION_TTL_MS, derive_operation_id};
use madops_base::shared::js::{to_fixed, trim};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CostEstimate, Permission, RoleAction, SensitiveKind, Sensitivity, Spends, Tool, UndoRule, handler, WhenPaused};
use madops_base::z;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::schemas::{id, money, payout};
use crate::store::{AffiliateFilter, AffiliateRow, MODULE, PAYOUT_KIND, int, list_affiliates, load_affiliate, str_of, with_place};
use crate::tools::affiliates::live_affiliate;
use crate::tools::commissions::{CommissionRow, commission_saved, load_commissions};

pub const PAY_TOOL: &str = "payments.payouts.create";
const RECORD_TOOL: &str = "affiliate-payouts.record";
const PAYOUT_GET: &str = "payments.payouts.get";
const REQUESTED: &str = "affiliates.payout.requested";
const SETTLED: &str = "payments.payout.settled";
static UUID: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$").expect("uuid pattern"));

fn units(micros: i64) -> String {
    to_fixed(micros as f64 / 1_000_000.0, 2).expect("two decimal places")
}

#[derive(Clone, Debug)]
struct PayoutRow {
    id: String,
    affiliate_id: String,
    amount_micros: i64,
    currency: String,
    method: String,
    status: String,
    reason: Option<String>,
    note: Option<String>,
    payment_account_id: Option<String>,
    operation_key: Option<String>,
    clawback_micros: i64,
    created_at: String,
}

impl PayoutRow {
    fn of(row: &Row) -> Self {
        Self {
            id: row.string("id"),
            affiliate_id: row.string("affiliate_id"),
            amount_micros: int(&row.value("amount_micros")),
            currency: row.string("currency"),
            method: row.string("method"),
            status: row.string("status"),
            reason: row.str("reason"),
            note: row.str("note"),
            payment_account_id: row.str("payment_account_id"),
            operation_key: row.str("operation_key"),
            clawback_micros: int(&row.value("clawback_micros")),
            created_at: row.string("created_at"),
        }
    }
}

const PAYOUT: &str = "SELECT id, affiliate_id, amount_micros::text AS amount_micros, currency, method, status, reason, note, payment_account_id, operation_key, clawback_micros::text AS clawback_micros, created_at FROM affiliate_payouts";

async fn payout_rows(db: &Db, place: &Place, filter: &str, params: Vec<Param>) -> Result<Vec<PayoutRow>, Error> {
    let found = rows(db, &format!("{PAYOUT} WHERE sub_account_id = $1 AND account_id = $2 AND {filter}"), &with_place(place, params)).await?;
    Ok(found.iter().map(PayoutRow::of).collect())
}

async fn payouts_out(db: &Db, place: &Place, found: &[PayoutRow]) -> Result<Vec<Value>, Error> {
    if found.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<String> = found.iter().map(|p| p.id.clone()).collect();
    let attached = rows(
        db,
        "SELECT c.id, x.payout_id FROM (
        SELECT id AS commission_id, payout_id FROM affiliate_commissions WHERE sub_account_id = $1 AND account_id = $2 AND payout_id = ANY ($3::uuid[])
        UNION SELECT commission_id, payout_id FROM affiliate_clawbacks WHERE sub_account_id = $1 AND account_id = $2 AND payout_id = ANY ($3::uuid[])
      ) x JOIN affiliate_commissions c ON c.sub_account_id = $1 AND c.account_id = $2 AND c.id = x.commission_id ORDER BY c.earned_at, c.id",
        &with_place(place, vec![Param::array(&ids)]),
    )
    .await?;
    Ok(found
        .iter()
        .map(|p| {
            json!({
                "id": p.id,
                "affiliateId": p.affiliate_id,
                "amount": { "amountMicros": p.amount_micros, "currency": p.currency },
                "method": p.method,
                "status": p.status,
                "reason": p.reason,
                "commissionIds": attached.iter().filter(|c| c.str("payout_id").as_deref() == Some(p.id.as_str())).map(|c| c.string("id")).collect::<Vec<_>>(),
                "createdAt": p.created_at,
            })
        })
        .collect())
}

pub async fn list_payouts(db: &Db, place: &Place, affiliate_ids: Option<&[String]>) -> Result<Vec<Value>, Error> {
    let found = payout_rows(db, place, "($3::uuid[] IS NULL OR affiliate_id = ANY ($3::uuid[])) ORDER BY created_at DESC, id DESC LIMIT 500", vec![affiliate_ids.map_or(Param::Null, Param::array)]).await?;
    payouts_out(db, place, &found).await
}

struct Due {
    commission: CommissionRow,
    due_micros: i64,
}

async fn payable(db: &Db, place: &Place, affiliate_id: &str, now: &str) -> Result<(Vec<CommissionRow>, Vec<Due>), Error> {
    let owed = rows(
        db,
        "SELECT id FROM affiliate_commissions WHERE sub_account_id = $1 AND account_id = $2 AND affiliate_id = $3 AND status = 'earned' AND payout_id IS NULL
        AND payable_at <= $4 AND commission_micros > reversed_micros ORDER BY earned_at, id FOR UPDATE",
        &with_place(place, vec![text(affiliate_id), text(now)]),
    )
    .await?;
    db.query(
        "SELECT 1 FROM affiliate_commissions WHERE sub_account_id = $1 AND account_id = $2 AND affiliate_id = $3 AND status = 'paid' AND reversed_micros > deducted_micros FOR UPDATE",
        &with_place(place, vec![text(affiliate_id)]),
    )
    .await?;
    let back = rows(
        db,
        "SELECT c.id, (c.reversed_micros - c.deducted_micros - coalesce(sum(k.amount_micros) FILTER (WHERE p.status <> 'failed'), 0))::text AS due
       FROM affiliate_commissions c
       LEFT JOIN affiliate_clawbacks k ON k.sub_account_id = c.sub_account_id AND k.account_id = c.account_id AND k.commission_id = c.id
       LEFT JOIN affiliate_payouts p ON p.sub_account_id = k.sub_account_id AND p.account_id = k.account_id AND p.id = k.payout_id
      WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.affiliate_id = $3 AND c.status = 'paid' AND c.reversed_micros > c.deducted_micros
      GROUP BY c.id, c.reversed_micros, c.deducted_micros
     HAVING c.reversed_micros - c.deducted_micros - coalesce(sum(k.amount_micros) FILTER (WHERE p.status <> 'failed'), 0) > 0",
        &with_place(place, vec![text(affiliate_id)]),
    )
    .await?;
    let dues: IndexMap<String, i64> = back.iter().map(|r| (r.string("id"), int(&r.value("due")))).collect();
    let back_ids: Vec<String> = back.iter().map(|r| r.string("id")).collect();
    let loaded = load_commissions(db, place, &back_ids).await?;
    let owed_ids: Vec<String> = owed.iter().map(|r| r.string("id")).collect();
    let owed = load_commissions(db, place, &owed_ids).await?;
    Ok((owed, loaded.into_iter().map(|commission| Due { due_micros: dues.get(&commission.id).copied().unwrap_or(0), commission }).collect()))
}

fn net(c: &CommissionRow) -> i64 {
    c.commission_micros - c.reversed_micros
}

async fn attach(db: &Db, place: &Place, ids: &[String], payout_id: &str) -> Result<(), Error> {
    if ids.is_empty() {
        return Ok(());
    }
    db.query(
        "UPDATE affiliate_commissions SET payout_id = $4, deducted_micros = reversed_micros WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])",
        &with_place(place, vec![Param::array(ids), text(payout_id)]),
    )
    .await?;
    Ok(())
}

async fn take_back(db: &Db, place: &Place, dues: &[&Due], payout_id: &str, now: &str) -> Result<(), Error> {
    for d in dues {
        db.query(
            "INSERT INTO affiliate_clawbacks (sub_account_id, account_id, payout_id, commission_id, amount_micros, created_at) VALUES ($1, $2, $3, $4, $5, $6)",
            &with_place(place, vec![text(payout_id), text(&d.commission.id), Param::from(d.due_micros), text(now)]),
        )
        .await?;
    }
    Ok(())
}

fn by_currency(list: Vec<CommissionRow>) -> IndexMap<String, Vec<CommissionRow>> {
    let mut out: IndexMap<String, Vec<CommissionRow>> = IndexMap::new();
    for c in list {
        out.entry(c.currency.clone()).or_default().push(c);
    }
    out
}

async fn recipient_of(db: &Db, place: &Place, affiliate: &AffiliateRow) -> Result<Option<Value>, Error> {
    let values = standard_values(db, place, "contact", std::slice::from_ref(&affiliate.contact_id), &["firstName".to_owned(), "lastName".to_owned(), "email".to_owned()], false).await?;
    let values = values.get(&affiliate.contact_id).cloned().unwrap_or_default();
    let text_of = |k: &str| values.get(k).and_then(Value::as_str).map(|v| trim(v).to_owned()).unwrap_or_default();
    let email = match &affiliate.payout_email {
        Some(email) => email.clone(),
        None => {
            let found = text_of("email");
            if found.is_empty() {
                return Ok(None);
            }
            found
        }
    };
    let name = [text_of("firstName"), text_of("lastName")].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ");
    let name = if name.is_empty() { email.clone() } else { name };
    Ok(Some(json!({ "name": name, "email": email })))
}

fn pending_value(row: &PayoutRow) -> Value {
    json!({
        "affiliateId": row.affiliate_id,
        "amountMicros": row.amount_micros,
        "currency": row.currency,
        "method": row.method,
        "status": "pending",
        "reason": null,
        "clawbackMicros": row.clawback_micros,
    })
}

async fn record_pending(ctx: &Ctx, pending: &[PayoutRow]) -> Result<(), Error> {
    if pending.is_empty() {
        return Ok(());
    }
    let mut action = ActionInput {
        action: "affiliate-payouts.create".into(),
        action_class: Some(ActionClass::Irreversible),
        needs: vec![NeededRight { module: MODULE.into(), action: "manage-settings".into(), sub_account_id: ctx.tenant.sub_account_id.clone() }],
        ..ActionInput::default()
    };
    for p in pending {
        action.lines.push(ChangeLine::new(PAYOUT_KIND, &p.id, None, Some(json_object(&pending_value(p))), None, 1));
        let mut event = BusinessEventInput::new(REQUESTED, json_object(&json!({ "payoutId": p.id })));
        event.record_kind = Some(PAYOUT_KIND.into());
        event.record_id = Some(p.id.clone());
        action.events.push(event);
    }
    append_action(db_of(ctx)?, &ctx.tenant, &action, &AppendOptions { tenant_entered: true, continues: None }).await?;
    Ok(())
}

async fn request_payout(tools: &Caller, row: &PayoutRow) -> Result<Answer, Error> {
    let recipient: Option<Value> = row.note.as_deref().map(serde_json::from_str).transpose().map_err(|e| Error::other(format!("Invalid payout recipient: {e}")))?;
    let Some(recipient) = recipient.filter(|r| !r.is_null()) else {
        return Ok(Answer::failed("The affiliate has no email address to be paid at: add a payout email."));
    };
    let mut ask = json!({
        "recipient": recipient,
        "amount": { "amountMicros": row.amount_micros, "currency": row.currency },
        "description": "Affiliate commissions",
        "reference": { "module": "affiliates", "id": row.id },
    });
    if let Some(account) = &row.payment_account_id {
        ask["paymentAccountId"] = json!(account);
    }
    let result = tools.call_with(PAY_TOOL, ask, NestedCallOptions { key: Some(row.id.clone()), ..NestedCallOptions::default() }).await?;
    let answer = answer_of(&result);
    if let CallResult::Err(error) = result {
        if answer.status == "unknown" {
            return Err(Error::Tool(error));
        }
    }
    Ok(answer)
}

struct Logged<'a> {
    id: &'a str,
    affiliate_id: &'a str,
    amount_micros: i64,
    currency: &'a str,
    method: &'a str,
    status: &'a str,
    reason: Option<&'a str>,
    clawback_micros: i64,
}

fn log_payout(ctx: &Ctx, row: Logged<'_>, before: Option<Value>) {
    let value = json!({
        "affiliateId": row.affiliate_id,
        "amountMicros": row.amount_micros,
        "currency": row.currency,
        "method": row.method,
        "status": row.status,
        "reason": row.reason,
        "clawbackMicros": row.clawback_micros,
    });
    changed(ctx, PAYOUT_KIND, row.id, before.as_ref().map(|b| (b, 1)), (&value, 1));
}

async fn mark_paid(ctx: &Ctx, db: &Db, place: &Place, payout_id: &str) -> Result<(), Error> {
    let ids = rows(db, "SELECT id FROM affiliate_commissions WHERE sub_account_id = $1 AND account_id = $2 AND payout_id = $3 AND status <> 'paid'", &with_place(place, vec![text(payout_id)])).await?;
    let ids: Vec<String> = ids.iter().map(|r| r.string("id")).collect();
    let before = load_commissions(db, place, &ids).await?;
    if before.is_empty() {
        return Ok(());
    }
    let before_ids: Vec<String> = before.iter().map(|c| c.id.clone()).collect();
    db.query("UPDATE affiliate_commissions SET status = 'paid' WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])", &with_place(place, vec![Param::array(&before_ids)])).await?;
    for c in load_commissions(db, place, &before_ids).await? {
        commission_saved(ctx, &c, before.iter().find(|b| b.id == c.id));
    }
    Ok(())
}

async fn release(db: &Db, place: &Place, payout_id: &str) -> Result<(), Error> {
    db.query(
        "UPDATE affiliate_commissions SET payout_id = NULL, deducted_micros = 0, status = CASE WHEN reversed_micros >= commission_micros THEN 'reversed' ELSE 'earned' END
      WHERE sub_account_id = $1 AND account_id = $2 AND payout_id = $3 AND status <> 'paid'",
        &with_place(place, vec![text(payout_id)]),
    )
    .await?;
    Ok(())
}

#[derive(Clone, Debug)]
struct Answer {
    status: String,
    reason: Option<String>,
    payments_payout_id: Option<String>,
}

impl Answer {
    fn unknown() -> Self {
        Self { status: "unknown".into(), reason: None, payments_payout_id: None }
    }

    fn failed(reason: &str) -> Self {
        Self { status: "failed".into(), reason: Some(reason.into()), payments_payout_id: None }
    }

    fn to_json(&self) -> Value {
        json!({ "status": self.status, "reason": self.reason, "paymentsPayoutId": self.payments_payout_id })
    }

    fn from_json(value: &Value) -> Self {
        Self {
            status: value.get("status").and_then(Value::as_str).unwrap_or("unknown").to_owned(),
            reason: value.get("reason").and_then(str_of),
            payments_payout_id: value.get("paymentsPayoutId").and_then(str_of),
        }
    }
}

fn answer_of(result: &CallResult) -> Answer {
    match result {
        CallResult::Err(error) => {
            let code = error.code.as_str();
            if code == "not_found" || code == "unknown_tool" {
                return Answer::failed("No Payment account here can pay out: connect one whose provider supports payouts, or record the payment made elsewhere.");
            }
            if ["invalid_input", "forbidden", "quota_exceeded"].contains(&code) {
                return Answer { status: "failed".into(), reason: Some(error.message.clone()), payments_payout_id: None };
            }
            Answer::unknown()
        }
        CallResult::Ok { data, .. } => {
            let status = match data.get("status").and_then(Value::as_str) {
                Some(s @ ("paid" | "failed")) => s.to_owned(),
                _ => "unknown".to_owned(),
            };
            Answer { status, reason: data.get("reason").and_then(Value::as_str).map(str::to_owned), payments_payout_id: data.get("id").and_then(Value::as_str).map(str::to_owned) }
        }
    }
}

async fn settle(ctx: &Ctx, db: &Db, place: &Place, row: &PayoutRow, answer: &Answer) -> Result<(), Error> {
    if answer.status == "unknown" {
        return Ok(());
    }
    let now = iso_ms(ctx.now());
    db.query(
        "UPDATE affiliate_payouts SET status = $4, reason = $5, note = NULL, payments_payout_id = coalesce($6, payments_payout_id), settled_at = $7 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &with_place(place, vec![text(&row.id), text(&answer.status), opt_text(answer.reason.clone()), opt_text(answer.payments_payout_id.clone()), text(&now)]),
    )
    .await?;
    let before = Some(pending_value(row));
    log_payout(
        ctx,
        Logged {
            id: &row.id,
            affiliate_id: &row.affiliate_id,
            amount_micros: row.amount_micros,
            currency: &row.currency,
            method: &row.method,
            status: &answer.status,
            reason: answer.reason.as_deref(),
            clawback_micros: row.clawback_micros,
        },
        before,
    );
    let key = format!("affiliate-payout:{}", row.affiliate_id);
    if answer.status == "paid" {
        mark_paid(ctx, db, place, &row.id).await?;
        let affiliate = load_affiliate(db, place, &row.affiliate_id, false).await?;
        ctx.activity.event(BusinessEventInput::new(
            "affiliates.payout.paid",
            json_object(&json!({
                "payoutId": row.id,
                "affiliateId": row.affiliate_id,
                "programId": affiliate.as_ref().map(|a| a.program_id.clone()),
                "affiliateContactId": affiliate.as_ref().map(|a| a.contact_id.clone()),
                "amountMicros": row.amount_micros,
                "currency": row.currency,
                "paidAt": iso_ms(ctx.now()),
                "attentionResolved": key,
            })),
        ));
        return Ok(());
    }
    release(db, place, &row.id).await?;
    let reason = answer.reason.clone().unwrap_or_else(|| "the provider refused it".into());
    let reason = reason.strip_suffix('.').unwrap_or(&reason);
    ctx.activity.event(BusinessEventInput::new(
        "affiliates.payout.failed",
        json_object(&json!({
            "payoutId": row.id,
            "affiliateId": row.affiliate_id,
            "reason": answer.reason,
            "attention": {
                "key": key,
                "kind": "affiliate-payout",
                "title": "An affiliate payout failed",
                "detail": format!("The payout of {} {} was not paid: {reason}. Its commissions are payable again.", units(row.amount_micros), row.currency),
                "about": { "kind": "affiliate-payout", "id": row.id },
                "fix": { "label": "Pay again", "tool": "affiliate-payouts.create", "input": { "affiliateIds": [row.affiliate_id] }, "url": null },
                "right": { "module": MODULE, "action": "manage-settings" },
            },
        })),
    ));
    Ok(())
}

async fn lock_payee(db: &Db, place: &Place, affiliate_id: &str) -> Result<bool, Error> {
    let row = one(db, "SELECT deleted_at FROM affiliates WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", &with_place(place, vec![text(affiliate_id)])).await?;
    Ok(row.is_some_and(|r| r.str("deleted_at").is_none()))
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let now = iso_ms(ctx.now());
    let operation = ctx.operation_id.as_deref().map_or_else(new_id, |id| operation_token(&ctx.tenant, id));
    let payment_account_id = input.get("paymentAccountId").and_then(Value::as_str).map(str::to_owned);
    let mut affiliates: Vec<AffiliateRow> = Vec::new();
    match input.get("affiliateIds").and_then(Value::as_array) {
        Some(ids) => {
            let ids = crate::store::unique(ids.iter().filter_map(Value::as_str).map(str::to_owned));
            for id in ids {
                affiliates.push(live_affiliate(&ctx, &id, false).await?);
            }
        }
        None => affiliates.extend(list_affiliates(db_of(&ctx)?, &place, AffiliateFilter::default()).await?),
    }
    let db = db_of(&ctx)?;
    let mut locked = affiliates;
    locked.sort_by(|a, b| madops_base::json::js_cmp(&a.id, &b.id));
    let mut planned = Vec::new();
    let mut pending = Vec::new();
    let agent = ctx.not_by_a_person();
    let approved_currency = ctx.cost_estimate.as_ref().filter(|c| agent && ctx.approved && c.amount_micros > 0).map(|c| c.currency.as_str());
    for affiliate in &locked {
        if !lock_payee(db, &place, &affiliate.id).await? {
            continue;
        }
        let mine = payout_rows(db, &place, "affiliate_id = $3 AND operation_key = $4 || currency AND status = 'pending'", vec![text(&affiliate.id), text(format!("{operation}:{}:", affiliate.id))]).await?;
        for p in &mine {
            if approved_currency.is_some_and(|c| c != p.currency) {
                continue;
            }
            let mut row = p.clone();
            if row.note.is_none() {
                row.note = Some(json!(recipient_of(db, &place, affiliate).await?).to_string());
            }
            planned.push(row);
        }
        if !mine.is_empty() {
            continue;
        }
        let (owed, back) = payable(db, &place, &affiliate.id, &now).await?;
        for (currency, list) in by_currency(owed) {
            if approved_currency.is_some_and(|c| c != currency) {
                continue;
            }
            let gross: i64 = list.iter().map(net).sum();
            let dues: Vec<&Due> = back.iter().filter(|d| d.commission.currency == currency).collect();
            let taken_back: i64 = dues.iter().map(|d| d.due_micros).sum();
            let amount = gross - taken_back;
            if amount <= 0 {
                continue;
            }
            let id = new_id();
            let recipient = json!(recipient_of(db, &place, affiliate).await?).to_string();
            let row = db.query_opt(
                "INSERT INTO affiliate_payouts (sub_account_id, account_id, id, affiliate_id, amount_micros, currency, method, status, payment_account_id, operation_key, clawback_micros, created_at, note)
             VALUES ($1, $2, $3, $4, $5, $6, 'provider', 'pending', $7, $8, $9, $10, $11) RETURNING *",
                &with_place(
                    &place,
                    vec![
                        text(&id),
                        text(&affiliate.id),
                        Param::from(amount),
                        text(&currency),
                        opt_text(payment_account_id.clone()),
                        text(format!("{operation}:{}:{currency}", affiliate.id)),
                        Param::from(taken_back),
                        text(&now),
                        text(&recipient),
                    ],
                ),
            )
            .await?;
            let ids: Vec<String> = list.iter().map(|c| c.id.clone()).collect();
            attach(db, &place, &ids, &id).await?;
            take_back(db, &place, &dues, &id, &now).await?;
            let payout = PayoutRow::of(&row.ok_or_else(|| Error::other("The affiliate payout vanished as it was made."))?);
            pending.push(payout.clone());
            planned.push(payout);
        }
    }
    if planned.is_empty() {
        return Ok(kept(&ctx, json!({ "payouts": [] })));
    }
    let mut totals: IndexMap<&str, (i64, usize)> = IndexMap::new();
    for p in &planned {
        let (amount, count) = totals.entry(&p.currency).or_default();
        *amount += p.amount_micros;
        *count += 1;
    }
    for (&currency, &(amount_micros, count)) in &totals {
        let mut cost = CostEstimate { amount_micros, currency: currency.to_owned(), description: format!("Pays {count} affiliate payout{}", plural(count)) };
        if agent && !ctx.approved {
            let mut message = format!("Paying {count} affiliate payout{} of {} {currency} in all needs a person to approve it.", plural(count), units(amount_micros));
            if totals.len() > 1 {
                let other = totals.iter().skip(1).map(|(c, (amount, _))| format!("{} {c}", units(*amount))).collect::<Vec<_>>().join(" and ");
                let separate = format!(" Use a new operation id and approval for each remaining currency ({other}).");
                message.push_str(&separate);
                cost.description.push('.');
                cost.description.push_str(&separate);
            }
            return Err(Error::NeedsPerson(NeedsPerson {
                kind: SensitiveKind::KeysPermissionsPayments,
                message,
                count: Some(count as u64),
                cost: Some(cost),
                later: false,
            }));
        }
        if !agent && totals.len() > 1 {
            ctx.services.costs(cost).await?;
        } else if ctx.cost_estimate.as_ref().map_or(0, |c| c.amount_micros) < amount_micros {
            return Err(Error::CostKnown(cost));
        }
    }
    record_pending(&ctx, &pending).await?;
    let ids: Vec<String> = planned.iter().map(|p| p.id.clone()).collect();
    let answers = ctx
        .services
        .outside(
            Box::new(move |tools| {
                Box::pin(async move {
                    let mut out = Map::new();
                    for p in planned {
                        out.insert(p.id.clone(), request_payout(&tools, &p).await?.to_json());
                    }
                    Ok(Value::Object(out))
                })
            }),
            Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::KeptAnswers) }),
        )
        .await?;
    let db = db_of(&ctx)?;
    for id in &ids {
        let answer = answers.get(id).map_or_else(Answer::unknown, Answer::from_json);
        if answer.status == "unknown" {
            continue;
        }
        let row = payout_rows(db, &place, "id = $3 FOR UPDATE", vec![text(id)]).await?.into_iter().next();
        if let Some(row) = row.filter(|r| r.status == "pending") {
            settle(&ctx, db, &place, &row, &answer).await?;
        }
    }
    let settled = payout_rows(db, &place, "id = ANY ($3::uuid[]) ORDER BY created_at, id", vec![Param::array(&ids)]).await?;
    if !ctx.activity.recorded() {
        ctx.activity.keep();
    }
    Ok(json!({ "payouts": payouts_out(db, &place, &settled).await? }))
}

async fn record(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now_ms = ctx.now();
    let now = iso_ms(now_ms);
    let affiliate = live_affiliate(&ctx, input.get("affiliateId").and_then(Value::as_str).unwrap_or(""), false).await?;
    if !lock_payee(db, &place, &affiliate.id).await? {
        return Err(not_found().into());
    }
    let amount = input.get("amount").filter(|a| a.is_object());
    let want = amount.map(|a| int(a.get("amountMicros").unwrap_or(&Value::Null)));
    if want.is_some_and(|w| w <= 0) {
        return Err(invalid("amount", "A payment is an amount more than zero.").into());
    }
    let (owed, back) = payable(db, &place, &affiliate.id, &now).await?;
    let currency = amount
        .and_then(|a| a.get("currency"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| owed.first().map(|c| c.currency.clone()))
        .unwrap_or_else(|| "USD".into());
    let list: Vec<CommissionRow> = owed.into_iter().filter(|c| c.currency == currency).collect();
    let dues: Vec<&Due> = back.iter().filter(|d| d.commission.currency == currency).collect();
    let taken_back: i64 = dues.iter().map(|d| d.due_micros).sum();
    let all = list.iter().map(net).sum::<i64>() - taken_back;
    let request = derive_operation_id(&ctx.tenant, RECORD_TOOL, &input);
    if all <= 0 {
        let recent = payout_rows(
            db,
            &place,
            "affiliate_id = $3 AND created_at > $4 ORDER BY created_at DESC, id DESC LIMIT 1",
            vec![text(&affiliate.id), text(iso_ms(now_ms - DERIVED_OPERATION_TTL_MS))],
        )
        .await?;
        if let Some(last) = recent.first()
            && last.method == "outside"
            && last.status == "paid"
            && last.operation_key == Some(format!("{request}:{}", last.id))
            && let Some(payout) = payouts_out(db, &place, &recent).await?.pop()
        {
            return Ok(kept(&ctx, payout));
        }
        return Err(invalid(if want.is_none() { "affiliateId" } else { "amount" }, format!("Nothing is payable to this affiliate in {currency}.")).into());
    }
    let mut taken: Vec<&CommissionRow> = list.iter().collect();
    if let Some(want) = want {
        if want > all {
            return Err(invalid("amount", format!("That is more than is payable: {} {currency}.", units(all))).into());
        }
        taken = Vec::new();
        let mut sum = -taken_back;
        for c in &list {
            if sum >= want {
                break;
            }
            sum += net(c);
            taken.push(c);
        }
        if sum != want {
            let mut running = -taken_back;
            let sums: Vec<String> = list
                .iter()
                .filter_map(|c| {
                    running += net(c);
                    (running > 0).then(|| units(running))
                })
                .collect();
            return Err(invalid("amount", format!("A payment covers whole commissions, oldest first: {} {currency}{}.", sums[..sums.len().min(6)].join(", "), if sums.len() > 6 { ", ..." } else { "" })).into());
        }
    }
    let total = taken.iter().map(|c| net(c)).sum::<i64>() - taken_back;
    let id = new_id();
    db.query(
        "INSERT INTO affiliate_payouts (sub_account_id, account_id, id, affiliate_id, amount_micros, currency, method, status, note, created_at, settled_at, operation_key, clawback_micros)
         VALUES ($1, $2, $3, $4, $5, $6, 'outside', 'paid', $7, $8, $8, $9, $10)",
        &with_place(
            &place,
            vec![text(&id), text(&affiliate.id), Param::from(total), text(&currency), opt_text(input.get("note").and_then(Value::as_str)), text(&now), text(format!("{request}:{id}")), Param::from(taken_back)],
        ),
    )
    .await?;
    let taken_ids: Vec<String> = taken.iter().map(|c| c.id.clone()).collect();
    attach(db, &place, &taken_ids, &id).await?;
    take_back(db, &place, &dues, &id, &now).await?;
    log_payout(
        &ctx,
        Logged { id: &id, affiliate_id: &affiliate.id, amount_micros: total, currency: &currency, method: "outside", status: "paid", reason: None, clawback_micros: taken_back },
        None,
    );
    mark_paid(&ctx, db, &place, &id).await?;
    ctx.activity.event(BusinessEventInput::new(
        "affiliates.payout.paid",
        json_object(&json!({
            "payoutId": id,
            "affiliateId": affiliate.id,
            "programId": affiliate.program_id,
            "affiliateContactId": affiliate.contact_id,
            "amountMicros": total,
            "currency": currency,
            "paidAt": iso_ms(ctx.now()),
        })),
    ));
    let made = payout_rows(db, &place, "id = $3", vec![text(&id)]).await?;
    payouts_out(db, &place, &made).await?.into_iter().next().ok_or_else(|| Error::other(format!("payout {id} vanished as it was made")))
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let affiliate_id = input.get("affiliateId").and_then(Value::as_str).map(str::to_owned);
    if let Some(id) = &affiliate_id {
        live_affiliate(&ctx, id, false).await?;
    }
    let ids: Option<Vec<String>> = affiliate_id.map(|id| vec![id]);
    Ok(json!({ "payouts": list_payouts(db, &place, ids.as_deref()).await? }))
}

struct PaymentsPayout {
    id: String,
    status: String,
    reason: Option<String>,
    module: String,
    reference_id: String,
}

fn payments_payout(data: &Value) -> Result<PaymentsPayout, Error> {
    let bad = || Error::other("payments.payouts.get answered a payout of an unexpected shape");
    let id = data.get("id").and_then(Value::as_str).ok_or_else(bad)?;
    let status = data.get("status").and_then(Value::as_str).filter(|s| ["pending", "unknown", "paid", "failed"].contains(s)).ok_or_else(bad)?;
    let reason = match data.get("reason") {
        Some(Value::Null) => None,
        Some(Value::String(r)) => Some(r.clone()),
        _ => return Err(bad()),
    };
    let reference = data.get("reference").filter(|r| r.is_object()).ok_or_else(bad)?;
    let module = reference.get("module").and_then(Value::as_str).ok_or_else(bad)?;
    let reference_id = reference.get("id").and_then(Value::as_str).ok_or_else(bad)?;
    Ok(PaymentsPayout { id: id.to_owned(), status: status.to_owned(), reason, module: module.to_owned(), reference_id: reference_id.to_owned() })
}

async fn settle_tool(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Some(record_id) = input.get("recordId").and_then(Value::as_str) else { return Ok(kept(&ctx, json!({ "settled": false }))) };
    if input["type"] == REQUESTED && input["recordKind"] == PAYOUT_KIND {
        let db = db_of(&ctx)?;
        let place = place_of(&ctx.tenant)?;
        let row = payout_rows(db, &place, "id = $3 AND method = 'provider' AND status = 'pending' FOR UPDATE", vec![text(record_id)]).await?.into_iter().next();
        let Some(row) = row.filter(|r| r.note.is_some()) else { return Ok(kept(&ctx, json!({ "settled": false }))) };
        let answer = request_payout(&ctx.tools(), &row).await?;
        settle(&ctx, db, &place, &row, &answer).await?;
        let result = json!({ "settled": answer.status != "unknown" });
        return Ok(if ctx.activity.recorded() { result } else { kept(&ctx, result) });
    }
    let read = ctx.tools().call(PAYOUT_GET, json!({ "id": record_id })).await?;
    let data = match read {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(error) if error.code.as_str() == "not_found" => return Ok(kept(&ctx, json!({ "settled": false }))),
        CallResult::Err(error) => return Err(Error::Tool(error)),
    };
    let payout = payments_payout(&data)?;
    if payout.module != "affiliates" || !UUID.is_match(&payout.reference_id) || (payout.status != "paid" && payout.status != "failed") {
        return Ok(kept(&ctx, json!({ "settled": false })));
    }
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = payout_rows(db, &place, "id = $3 FOR UPDATE", vec![text(&payout.reference_id)]).await?.into_iter().next();
    let Some(row) = row.filter(|r| r.status == "pending") else { return Ok(kept(&ctx, json!({ "settled": false }))) };
    settle(&ctx, db, &place, &row, &Answer { status: payout.status, reason: payout.reason, payments_payout_id: Some(payout.id) }).await?;
    Ok(json!({ "settled": true }))
}

pub fn tools() -> Vec<Tool> {
    let settled = record_tool(Tool {
        name: "affiliate-payouts.settle",
        title: "Settle an affiliate payout",
        description: "The platform resumes a pending affiliate payout or reads its settlement from Payments using the event's record id. A paid payout marks its commissions paid. A failed payout returns them to payable and appears in Needs attention.",
        input: madops_base::event_jobs::event_job_input(),
        output: z::object([("settled", z::boolean())]),
        tables: vec!["affiliate_payouts", "affiliate_commissions"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("The provider paid or refused the payout; undo cannot change that."),
        principals: vec![PrincipalKind::System],
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        on_events: vec![REQUESTED, SETTLED],
        when_paused: Some(WhenPaused::Hold),
        platform_calls: vec![PAY_TOOL, PAYOUT_GET],
        examples: vec![json!({ "eventId": "00000000-0000-7000-8000-000000000000", "type": SETTLED, "recordKind": "payout", "recordId": "00000000-0000-7000-8000-000000000000" })],
        handler: handler(settle_tool),
        ..Tool::default()
    });
    let create = record_tool(Tool {
        name: "affiliate-payouts.create",
        title: "Pay affiliates",
        description: "Pays affiliates their payable commissions (earned at least the program's waiting days ago, less refunds, and less refunds of commissions already paid) in one batch through a Payment account that supports payouts: every affiliate with something payable, or those named. One payout per affiliate and currency. An agent needs a separate approval and operation id for each currency. Retried with the same operation id, it pays once, even after a timeout. A refused payout returns its commissions to payable and shows in Needs attention with the provider's reason.",
        input: z::object([("affiliateIds", z::array(id()).min(1).max(500).optional()), ("paymentAccountId", id().optional())]),
        output: z::object([("payouts", z::array(payout()))]),
        tables: vec!["affiliate_payouts", "affiliate_commissions", "affiliate_clawbacks"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Money paid out is not taken back by undo."),
        permission: Permission { module: MODULE, action: RoleAction::ManageSettings },
        sensitive: Some(Sensitivity { kind: SensitiveKind::KeysPermissionsPayments, applies_to: None, agents_only: false, agents_at_run_time: true }),
        includes: vec![PAY_TOOL],
        spends: Some(Spends {
            estimate: Arc::new(|_, _| CostEstimate { amount_micros: 0, currency: "USD".into(), description: "The payable commissions paid out".into() }),
            reserve: None,
            when_refused: None,
            named: None,
        }),
        examples: vec![json!({}), json!({ "affiliateIds": [EXAMPLE_ID] })],
        handler: handler(create),
        ..Tool::default()
    });
    let record = record_tool(Tool {
        name: RECORD_TOOL,
        title: "Record a payout made elsewhere",
        description: "Records that an affiliate was paid outside the app (a bank transfer): their oldest payable commissions are marked paid up to the amount (all of them when no amount is given), less what refunds of commissions already paid take back, and no money moves. More than is payable, or an amount that is not a sum of their oldest payable commissions, is refused saying what it could be.",
        input: z::object([("affiliateId", id()), ("amount", money().optional()), ("note", z::string().trim().max(1000).optional())]),
        output: payout(),
        tables: vec!["affiliate_payouts", "affiliate_commissions", "affiliate_clawbacks"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A payment made elsewhere happened; record a correction instead."),
        permission: Permission { module: MODULE, action: RoleAction::ManageSettings },
        sensitive: Some(Sensitivity { kind: SensitiveKind::KeysPermissionsPayments, applies_to: None, agents_only: false, agents_at_run_time: false }),
        examples: vec![json!({ "affiliateId": EXAMPLE_ID }), json!({ "affiliateId": EXAMPLE_ID, "amount": { "amountMicros": 75_000_000, "currency": "USD" }, "note": "Bank transfer" })],
        handler: handler(record),
        ..Tool::default()
    });
    let list = record_tool(Tool {
        name: "affiliate-payouts.list",
        title: "List affiliate payouts",
        description: "Payouts to affiliates, newest first, or one affiliate's: paid through a Payment account or recorded as paid elsewhere, pending, paid or failed with the reason, and the commissions each paid.",
        input: z::object([("affiliateId", id().optional())]),
        output: z::object([("payouts", z::array(payout()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({}), json!({ "affiliateId": EXAMPLE_ID })],
        handler: handler(list),
        ..Tool::default()
    });
    vec![settled, create, record, list]
}
