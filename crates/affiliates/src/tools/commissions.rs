// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::runtime::operations::operation_token;
use madops_base::context::{BusinessEventInput, Ctx};
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::json::parse_instant_ms;
use madops_base::record::{EXAMPLE_ID, Place, VisibleOptions, changed, db_of, invalid, json_object, not_found, opt_text, place_of, record_tool, rows, unseen_ids, visible_record};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::deps::first_names;
use crate::earn::{BACK, Sale, earn, latest_referral, take_earners};
use crate::schemas::{commission_out, commission_status, id, money};
use crate::store::{AffiliateRow, COMMISSION_KIND, MODULE, Take, int, load_program, number_value, str_of, take_referenced, with_place};
use crate::tools::affiliates::live_affiliate;

#[derive(Clone, Debug)]
pub struct CommissionRow {
    pub id: String,
    pub affiliate_id: String,
    pub program_id: String,
    pub level: i64,
    pub customer_contact_id: Option<String>,
    pub payment_id: Option<String>,
    pub sale_key: String,
    pub sale_micros: i64,
    pub currency: String,
    pub rate: Value,
    pub commission_micros: i64,
    pub reversed_micros: i64,
    pub status: String,
    pub earned_at: String,
    pub payable_at: String,
    pub reversed_at: Option<String>,
    pub payout_id: Option<String>,
    pub description: Option<String>,
    pub affiliate_contact_id: Option<String>,
    pub affiliate_gone: bool,
    pub version: i64,
}

impl CommissionRow {
    pub fn of(row: &Row) -> Self {
        let raw = row.to_json();
        let get = |k: &str| raw.get(k).cloned().unwrap_or(Value::Null);
        Self {
            id: str_of(&get("id")).unwrap_or_default(),
            affiliate_id: str_of(&get("affiliate_id")).unwrap_or_default(),
            program_id: str_of(&get("program_id")).unwrap_or_default(),
            level: int(&get("level")),
            customer_contact_id: str_of(&get("customer_contact_id")),
            payment_id: str_of(&get("payment_id")),
            sale_key: str_of(&get("sale_key")).unwrap_or_default(),
            sale_micros: int(&get("sale_micros")),
            currency: str_of(&get("currency")).unwrap_or_default(),
            rate: get("rate"),
            commission_micros: int(&get("commission_micros")),
            reversed_micros: int(&get("reversed_micros")),
            status: str_of(&get("status")).unwrap_or_default(),
            earned_at: str_of(&get("earned_at")).unwrap_or_default(),
            payable_at: str_of(&get("payable_at")).unwrap_or_default(),
            reversed_at: str_of(&get("reversed_at")),
            payout_id: str_of(&get("payout_id")),
            description: str_of(&get("description")),
            affiliate_contact_id: str_of(&get("affiliate_contact_id")),
            affiliate_gone: get("affiliate_gone").as_bool().unwrap_or(false),
            version: int(&get("version")),
        }
    }
}

const COMMISSION: &str = "SELECT id, affiliate_id, program_id, level, customer_contact_id, payment_id, sale_key, sale_micros::text AS sale_micros, currency, rate,
  commission_micros::text AS commission_micros, reversed_micros::text AS reversed_micros, status, earned_at, payable_at, reversed_at, payout_id, description, version::text AS version,
  (SELECT a.contact_id FROM affiliates a WHERE a.sub_account_id = affiliate_commissions.sub_account_id AND a.account_id = affiliate_commissions.account_id AND a.id = affiliate_commissions.affiliate_id) AS affiliate_contact_id,
  NOT EXISTS (SELECT 1 FROM records r WHERE r.sub_account_id = affiliate_commissions.sub_account_id AND r.account_id = affiliate_commissions.account_id AND r.id = affiliate_commissions.affiliate_id AND r.deleted_at IS NULL) AS affiliate_gone
  FROM affiliate_commissions";

pub async fn load_commissions(db: &Db, place: &Place, ids: &[String]) -> Result<Vec<CommissionRow>, Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let found = rows(db, &format!("{COMMISSION} WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) ORDER BY earned_at, id"), &with_place(place, vec![Param::array(ids)])).await?;
    Ok(found.iter().map(CommissionRow::of).collect())
}

pub fn shown_status(status: &str, payable_at: &str, affiliate_gone: bool, now: i64) -> String {
    if status != "earned" {
        return status.to_owned();
    }
    if affiliate_gone {
        return "pending".into();
    }
    if parse_instant_ms(payable_at).is_some_and(|at| at <= now) { "payable".into() } else { "pending".into() }
}

fn state_of(c: &CommissionRow) -> Value {
    json!({
        "affiliateId": c.affiliate_id,
        "programId": c.program_id,
        "level": c.level,
        "customerContactId": c.customer_contact_id,
        "paymentId": c.payment_id,
        "saleMicros": c.sale_micros,
        "currency": c.currency,
        "commissionMicros": c.commission_micros,
        "reversedMicros": c.reversed_micros,
        "status": c.status,
        "payoutId": c.payout_id,
    })
}

pub const COMMISSION_SAVED: &str = "affiliates.commission.saved";

pub fn commission_saved(ctx: &Ctx, after: &CommissionRow, before: Option<&CommissionRow>) {
    let was = before.map(state_of);
    changed(ctx, COMMISSION_KIND, &after.id, was.as_ref().zip(before.map(|b| b.version)), (&state_of(after), after.version));
    commission_event(ctx, after, before.is_none());
}

pub fn commission_event(ctx: &Ctx, after: &CommissionRow, made: bool) {
    let mut event = BusinessEventInput::new(
        COMMISSION_SAVED,
        json_object(&json!({
            "commissionId": after.id,
            "made": made,
            "affiliateId": after.affiliate_id,
            "programId": after.program_id,
            "affiliateContactId": after.affiliate_contact_id,
            "level": after.level,
            "saleKind": if after.sale_key.starts_with("contact:") { "sign-up" } else if after.sale_key.contains(BACK) { "refund-failed" } else { "sale" },
            "customerContactId": after.customer_contact_id,
            "paymentId": after.payment_id,
            "currency": after.currency,
            "saleMicros": after.sale_micros,
            "commissionMicros": after.commission_micros,
            "reversedMicros": after.reversed_micros,
            "status": after.status,
            "earnedAt": after.earned_at,
            "reversedAt": after.reversed_at,
            "payoutId": after.payout_id,
        })),
    );
    if let Some(customer) = &after.customer_contact_id {
        event.record_kind = Some("contact".into());
        event.record_id = Some(customer.clone());
    }
    ctx.activity.event(event);
}

pub const COMMISSION_REVERSED: &str = "affiliates.commission.reversed";

pub fn commission_reversed(ctx: &Ctx, after: &CommissionRow, before: &CommissionRow, at: &str) {
    let commission = after.commission_micros;
    let delta = after.reversed_micros - before.reversed_micros;
    if delta == 0 {
        return;
    }
    let sale = after.sale_micros;
    let sale_lost = if commission > 0 { crate::store::js_round(sale as f64 * delta as f64 / commission as f64) } else { 0.0 };
    ctx.activity.event(BusinessEventInput::new(
        COMMISSION_REVERSED,
        json_object(&json!({
            "commissionId": after.id,
            "affiliateId": after.affiliate_id,
            "programId": after.program_id,
            "affiliateContactId": after.affiliate_contact_id,
            "level": after.level,
            "currency": after.currency,
            "saleMicros": number_value(-sale_lost),
            "commissionMicros": -delta,
            "at": at,
        })),
    ));
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Names {
    Seen,
    All,
}

fn rate_out(rate: &Value) -> Value {
    if let Some(bps) = rate.get("bps") {
        return json!({ "percent": number_value(crate::store::num(bps) / 100.0) });
    }
    json!({ "amount": { "amountMicros": rate.get("amountMicros").cloned().unwrap_or(Value::Null), "currency": rate.get("currency").cloned().unwrap_or(Value::Null) } })
}

pub async fn commissions_out(ctx: &Ctx, found: &[CommissionRow], names: Names) -> Result<Vec<Value>, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let customers = crate::store::unique(found.iter().filter_map(|c| c.customer_contact_id.clone()));
    let hidden = if names == Names::All { Default::default() } else { unseen_ids(ctx, &place, &customers).await? };
    let shown: Vec<String> = customers.into_iter().filter(|id| !hidden.contains(id)).collect();
    let first = first_names(db, &place, &shown).await?;
    let now = ctx.now();
    Ok(found
        .iter()
        .map(|c| {
            json!({
                "id": c.id,
                "affiliateId": c.affiliate_id,
                "programId": c.program_id,
                "level": c.level,
                "customerFirstName": c.customer_contact_id.as_ref().and_then(|id| first.get(id).cloned().flatten()),
                "amount": { "amountMicros": c.sale_micros, "currency": c.currency },
                "commission": { "amountMicros": c.commission_micros - c.reversed_micros, "currency": c.currency },
                "rate": rate_out(&c.rate),
                "status": shown_status(&c.status, &c.payable_at, c.affiliate_gone, now),
                "earnedAt": c.earned_at,
                "payableAt": c.payable_at,
                "paymentId": c.payment_id,
                "payoutId": c.payout_id,
            })
        })
        .collect())
}

#[derive(Default)]
pub struct CommissionFilter<'a> {
    pub affiliate_id: Option<&'a str>,
    pub program_id: Option<&'a str>,
    pub affiliate_ids: Option<&'a [String]>,
}

pub async fn list_commissions(db: &Db, place: &Place, filter: CommissionFilter<'_>) -> Result<Vec<CommissionRow>, Error> {
    let found = rows(
        db,
        &format!(
            "{COMMISSION} WHERE sub_account_id = $1 AND account_id = $2 AND ($3::uuid IS NULL OR affiliate_id = $3) AND ($4::uuid IS NULL OR program_id = $4) AND ($5::uuid[] IS NULL OR affiliate_id = ANY ($5::uuid[]))
     ORDER BY earned_at DESC, id DESC LIMIT 1000"
        ),
        &with_place(place, vec![opt_text(filter.affiliate_id), opt_text(filter.program_id), filter.affiliate_ids.map_or(Param::Null, Param::array)]),
    )
    .await?;
    Ok(found.iter().map(CommissionRow::of).collect())
}

const MAX_SAFE: f64 = 9_007_199_254_740_991.0;

pub fn in_program(affiliate: &AffiliateRow, input: &Value) -> Result<(), Error> {
    if input.get("programId").and_then(Value::as_str).is_some_and(|program| program != affiliate.program_id) {
        return Err(invalid("affiliateId", "This affiliate is in another program.").into());
    }
    Ok(())
}

async fn add(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let amount = input.get("amount").cloned().unwrap_or(Value::Null);
    let amount_micros = crate::store::num(amount.get("amountMicros").unwrap_or(&Value::Null));
    let currency = amount.get("currency").and_then(Value::as_str).unwrap_or("").to_owned();
    if !(amount_micros.fract() == 0.0 && amount_micros.abs() <= MAX_SAFE) || amount_micros <= 0.0 {
        return Err(invalid("amount", "A sale is an amount more than zero.").into());
    }
    let contact_id = input.get("contactId").and_then(Value::as_str).map(str::to_owned);
    if let Some(contact_id) = &contact_id {
        take_referenced(db, &place, Take { contacts: std::slice::from_ref(contact_id), ..Take::default() }).await?;
        if visible_record(&ctx, &place, contact_id, VisibleOptions::default()).await?.kind != "contact" {
            return Err(not_found().into());
        }
    }
    let at = ctx.now();
    let affiliate_id = match input.get("affiliateId").and_then(Value::as_str) {
        Some(id) => id.to_owned(),
        None => {
            let Some(contact_id) = &contact_id else {
                return Err(invalid("affiliateId", "Name the affiliate (affiliateId), or the customer (contactId) whose referrer earns.").into());
            };
            let program_id = input.get("programId").and_then(Value::as_str);
            match latest_referral(db, &place, contact_id, at, program_id).await? {
                Some(referral) => referral.affiliate_id,
                None if program_id.is_some() => return Err(invalid("contactId", "No affiliate of this program referred this Contact within its referral window.").into()),
                None => return Err(invalid("contactId", "No affiliate referred this Contact within their program's referral window.").into()),
            }
        }
    };
    take_earners(db, &place, &affiliate_id).await?;
    let affiliate = live_affiliate(&ctx, &affiliate_id, false).await?;
    in_program(&affiliate, &input)?;
    if affiliate.status == "paused" {
        return Err(invalid("affiliateId", "This affiliate is paused: a sale earns them nothing until they are active again.").into());
    }
    if affiliate.status == "removed" {
        return Err(invalid("affiliateId", "This affiliate was removed: a sale earns them nothing.").into());
    }
    let program = load_program(db, &place, &affiliate.program_id, false).await?;
    let Some(program) = program.filter(|p| p.deleted_at.is_none()) else {
        return Err(invalid("affiliateId", "This affiliate's program was deleted: a sale earns nothing.").into());
    };
    if contact_id.as_deref() == Some(affiliate.contact_id.as_str()) {
        return Err(invalid("contactId", "An affiliate earns nothing on their own purchase.").into());
    }
    let key = format!("manual:{}", ctx.operation_id.as_deref().map_or_else(|| format!("{}:{at}", affiliate.id), |id| operation_token(&ctx.tenant, id)));
    let sale = Sale {
        key,
        kind: "sale",
        payment_id: None,
        customer_contact_id: contact_id.clone(),
        sale_micros: amount_micros as i64,
        currency: currency.clone(),
        product_ids: None,
        coupon_code: None,
        at,
        description: input.get("description").and_then(Value::as_str).map(str::to_owned),
    };
    let made = earn(&ctx, &place, &sale, &affiliate.id).await?;
    let Some(own) = made.iter().find(|e| e.level == 1) else {
        if program.commission_per() == "contact" {
            return Err(invalid("affiliateId", "This program pays per new Contact, not per sale.").into());
        }
        if program.commission_type() == "fixed" && program.commission_currency() != currency {
            return Err(invalid("amount", format!("This program pays in {}; the sale is in {currency}.", program.commission_currency())).into());
        }
        return Err(invalid("contactId", "This customer's commissions have ended under the program's terms.").into());
    };
    let fresh: Vec<String> = made.iter().filter(|e| e.made).map(|e| e.id.clone()).collect();
    for c in load_commissions(db, &place, &fresh).await? {
        commission_saved(&ctx, &c, None);
    }
    let mine = load_commissions(db, &place, std::slice::from_ref(&own.id)).await?.into_iter().next().ok_or_else(|| Error::other(format!("commission {} vanished as it was made", own.id)))?;
    commissions_out(&ctx, &[mine], Names::Seen).await?.into_iter().next().ok_or_else(|| Error::other(format!("commission {} has no answer", own.id)))
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let affiliate_id = input.get("affiliateId").and_then(Value::as_str);
    if let Some(id) = affiliate_id {
        live_affiliate(&ctx, id, false).await?;
    }
    let found = list_commissions(db, &place, CommissionFilter { affiliate_id, program_id: input.get("programId").and_then(Value::as_str), affiliate_ids: None }).await?;
    let now = ctx.now();
    let shown: Vec<CommissionRow> = match input.get("status").and_then(Value::as_str) {
        None => found,
        Some(status) => found.into_iter().filter(|c| shown_status(&c.status, &c.payable_at, c.affiliate_gone, now) == status).collect(),
    };
    Ok(json!({ "commissions": commissions_out(&ctx, &shown, Names::Seen).await? }))
}

pub fn tools() -> Vec<Tool> {
    let add = record_tool(Tool {
        name: "affiliates.sales.add",
        title: "Add a sale for an affiliate",
        description: "Adds a sale by hand, so the affiliate's commission is worked out under their program, with the recruiters above them earning their levels. Name the affiliate (affiliateId), or only the customer (contactId) to credit whoever referred them last, in one program (programId) or any. A paused or removed affiliate, a customer no one referred, an affiliate's own purchase, or a sale past the program's months earns nothing and is refused saying why. Answers the commission the affiliate earned.",
        input: z::object([("affiliateId", id().optional()), ("programId", id().optional()), ("amount", money()), ("contactId", id().optional()), ("description", z::string().trim().max(500).optional())]),
        output: commission_out(),
        tables: vec!["affiliate_commissions", "affiliate_referrals"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A commission is money owed; correct it by a refund of the sale, never by undo."),
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        examples: vec![
            json!({ "affiliateId": EXAMPLE_ID, "amount": { "amountMicros": 100_000_000, "currency": "USD" } }),
            json!({ "contactId": EXAMPLE_ID, "amount": { "amountMicros": 100_000_000, "currency": "USD" } }),
        ],
        handler: handler(add),
        ..Tool::default()
    });
    let list = record_tool(Tool {
        name: "affiliates.commissions.list",
        title: "List commissions",
        description: "Commissions, newest first: one affiliate's (affiliateId) or one program's (programId), and by status (pending until the waiting period ends, payable, paid, reversed). Each shows the sale, the commission left after any reversal, the rate it was earned at, and the customer's first name.",
        input: z::object([("affiliateId", id().optional()), ("programId", id().optional()), ("status", commission_status().optional())]),
        output: z::object([("commissions", z::array(commission_out()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({}), json!({ "affiliateId": EXAMPLE_ID, "status": "payable" })],
        handler: handler(list),
        ..Tool::default()
    });
    vec![add, list]
}
