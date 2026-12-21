// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use madops_base::context::{BusinessEventInput, Ctx};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::json::iso_ms;
use madops_base::record::{Place, Taken, changed, db_of, hold_records, json_object, one, opt_text, rows, standard_values, text};
use madops_base::shared::js::{to_lower, trim};
use madops_base::shared::money::share;
use madops_base::shared::wall_clock::months_after;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::store::{AffiliateRow, ProgramRow, int, with_place};

const DAY: i64 = 86_400_000;

pub fn email_hash(email: &str) -> String {
    let digest = Sha256::digest(to_lower(trim(email)).as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

pub const SIGN_UP_SLACK_MS: i64 = 3_600_000;

#[derive(Clone, Debug)]
pub struct Sale {
    pub key: String,
    pub kind: &'static str,
    pub payment_id: Option<String>,
    pub customer_contact_id: Option<String>,
    pub sale_micros: i64,
    pub currency: String,
    pub product_ids: Option<Vec<String>>,
    pub coupon_code: Option<String>,
    pub at: i64,
    pub description: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Earned {
    pub id: String,
    pub affiliate_id: String,
    pub level: i64,
    pub commission_micros: i64,
    pub made: bool,
}

#[derive(Clone, Debug)]
pub struct AffiliateWithProgram {
    pub affiliate: AffiliateRow,
    pub program: ProgramRow,
}

const AFFILIATE_PROGRAM: &str = "SELECT a.id, a.program_id, a.contact_id, a.ref_token, a.coupon, a.parent_affiliate_id, a.status, a.payout_email, a.version::text AS version, a.created_at, a.deleted_at,
  to_jsonb(p.*) AS program FROM affiliates a JOIN affiliate_programs p ON p.sub_account_id = a.sub_account_id AND p.account_id = a.account_id AND p.id = a.program_id";

fn money_error(e: impl std::fmt::Display) -> Error {
    Error::other(e.to_string())
}

async fn with_program(db: &Db, place: &Place, filter: &str, params: Vec<Param>, trash: bool) -> Result<Vec<AffiliateWithProgram>, Error> {
    let live = if trash { "EXISTS (SELECT 1 FROM records r WHERE r.sub_account_id = a.sub_account_id AND r.account_id = a.account_id AND r.id = a.id)" } else { "a.deleted_at IS NULL" };
    let found = rows(db, &format!("{AFFILIATE_PROGRAM} WHERE a.sub_account_id = $1 AND a.account_id = $2 AND {live} AND {filter}"), &with_place(place, params)).await?;
    Ok(found
        .iter()
        .map(|r| {
            let raw = r.to_json();
            AffiliateWithProgram { affiliate: AffiliateRow::of_json(&raw), program: ProgramRow::of_json(raw.get("program").unwrap_or(&Value::Null)) }
        })
        .collect())
}

pub const REFERRAL_KIND: &str = "affiliate-referral";
pub const REFERRAL_RECORDED: &str = "affiliates.referral.recorded";

pub fn referral_saved(ctx: &Ctx, affiliate: &AffiliateRow, id: &str, contact_id: Option<&str>, source: &str, at: &str, expires: &str) {
    changed(
        ctx,
        REFERRAL_KIND,
        id,
        None,
        (&json!({ "affiliateId": affiliate.id, "contactId": contact_id, "source": source, "at": at, "expiresAt": expires, "selfReferral": false }), 1),
    );
    let mut event = BusinessEventInput::new(
        REFERRAL_RECORDED,
        json_object(&json!({ "referralId": id, "affiliateId": affiliate.id, "programId": affiliate.program_id, "affiliateContactId": affiliate.contact_id, "contactId": contact_id, "at": at })),
    );
    if let Some(contact) = contact_id {
        event.record_kind = Some("contact".into());
        event.record_id = Some(contact.to_owned());
    }
    ctx.activity.event(event);
}

pub struct Referral {
    pub affiliate_id: String,
    pub at: i64,
}

pub async fn latest_referral(db: &Db, place: &Place, contact_id: &str, at: i64) -> Result<Option<Referral>, Error> {
    let values = standard_values(db, place, "contact", &[contact_id.to_owned()], &["email".to_owned()], false).await?;
    let email = values.get(contact_id).and_then(|v| v.get("email")).and_then(Value::as_str).filter(|e| !e.is_empty()).map(str::to_owned);
    let made = one(db, "SELECT created_at FROM records WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &with_place(place, vec![text(contact_id)])).await?;
    let row = one(
        db,
        "SELECT affiliate_id, at FROM affiliate_referrals
      WHERE sub_account_id = $1 AND account_id = $2 AND at <= $4 AND expires_at > $4 AND NOT self_referral
        AND (contact_id = $3 OR (contact_id IS NULL AND $5::text IS NOT NULL AND email_hash = $5 AND $6::timestamptz >= at - make_interval(secs => $7)))
      ORDER BY (source = 'link' AND email_hash IS NOT NULL), CASE WHEN source = 'link' AND email_hash IS NOT NULL THEN at END, at DESC, id DESC LIMIT 1",
        &with_place(
            place,
            vec![
                text(contact_id),
                text(&iso_ms(at)),
                opt_text(email.as_deref().map(email_hash)),
                opt_text(made.and_then(|m| m.str("created_at"))),
                Param::from(SIGN_UP_SLACK_MS / 1000),
            ],
        ),
    )
    .await?;
    Ok(row.map(|r| Referral { affiliate_id: r.string("affiliate_id"), at: r.ms("at").unwrap_or(0) }))
}

const CREDITABLE: &str = "a.id = $3 AND a.status = 'active' AND p.deleted_at IS NULL";

async fn credited_affiliate(db: &Db, place: &Place, sale: &Sale) -> Result<Option<AffiliateWithProgram>, Error> {
    let mut candidates: Vec<(AffiliateWithProgram, i64)> = Vec::new();
    if let Some(code) = sale.coupon_code.as_deref().filter(|c| !trim(c).is_empty()) {
        let by_coupon = with_program(db, place, "lower(a.coupon) = lower($3) AND a.status = 'active' AND p.deleted_at IS NULL", vec![text(trim(code))], false).await?.into_iter().next();
        if let Some(a) = by_coupon {
            candidates.push((a, sale.at));
        }
    }
    if let Some(contact_id) = &sale.customer_contact_id {
        if let Some(referral) = latest_referral(db, place, contact_id, sale.at).await? {
            if let Some(a) = with_program(db, place, CREDITABLE, vec![text(&referral.affiliate_id)], false).await?.into_iter().next() {
                candidates.push((a, referral.at));
            }
        }
    }
    candidates.sort_by(|a, b| b.1.cmp(&a.1));
    if let Some((a, _)) = candidates.into_iter().next() {
        return Ok(Some(a));
    }
    let Some(contact_id) = &sale.customer_contact_id else { return Ok(None) };
    let earlier = one(
        db,
        "SELECT c.affiliate_id FROM affiliate_commissions c
       JOIN affiliate_programs p ON p.sub_account_id = c.sub_account_id AND p.account_id = c.account_id AND p.id = c.program_id
      WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.customer_contact_id = $3 AND c.level = 1 AND c.sale_key <> $4 AND c.sale_key NOT LIKE 'contact:%'
        AND c.earned_at <= $5 AND p.duration->>'kind' IN ('months', 'lifetime')
      ORDER BY c.earned_at DESC, c.id DESC LIMIT 1",
        &with_place(place, vec![text(contact_id), text(&sale.key), text(&iso_ms(sale.at))]),
    )
    .await?;
    let Some(earlier) = earlier else { return Ok(None) };
    Ok(with_program(db, place, CREDITABLE, vec![text(&earlier.string("affiliate_id"))], false).await?.into_iter().next())
}

async fn program_pays(db: &Db, place: &Place, affiliate: &AffiliateWithProgram, sale: &Sale) -> Result<bool, Error> {
    let p = &affiliate.program;
    if sale.kind == "sign-up" {
        return Ok(p.commission_per() == "contact" && p.commission_type() == "fixed");
    }
    if p.commission_per() == "contact" {
        return Ok(false);
    }
    if let Some(ids) = &sale.product_ids {
        if !p.product_ids.is_empty() && !ids.iter().any(|id| p.product_ids.contains(id)) {
            return Ok(false);
        }
    }
    let Some(contact_id) = &sale.customer_contact_id else { return Ok(true) };
    if p.duration_kind() == "lifetime" {
        return Ok(true);
    }
    let first = one(
        db,
        "SELECT min(earned_at) AS at FROM affiliate_commissions WHERE sub_account_id = $1 AND account_id = $2 AND program_id = $3 AND customer_contact_id = $4 AND level = 1 AND sale_key <> $5 AND sale_key NOT LIKE 'contact:%'",
        &with_place(place, vec![text(&p.id), text(contact_id), text(&sale.key)]),
    )
    .await?;
    let Some(first) = first.and_then(|r| r.ms("at")) else { return Ok(true) };
    if p.duration_kind() != "months" {
        return Ok(false);
    }
    Ok(sale.at < months_after(first, int(p.duration.get("months").unwrap_or(&Value::Null))))
}

#[derive(Clone, Debug)]
pub enum Rate {
    Bps(Value),
    Fixed { amount_micros: Value, currency: String },
}

impl Rate {
    pub fn to_json(&self) -> Value {
        match self {
            Self::Bps(bps) => json!({ "bps": bps }),
            Self::Fixed { amount_micros, currency } => json!({ "amountMicros": amount_micros, "currency": currency }),
        }
    }
}

fn field(value: &Value, key: &str) -> Value {
    value.get(key).cloned().unwrap_or(Value::Null)
}

async fn rate_of(db: &Db, place: &Place, affiliate: &AffiliateWithProgram) -> Result<Rate, Error> {
    let c = &affiliate.program.commission;
    if affiliate.program.commission_type() == "fixed" {
        return Ok(Rate::Fixed { amount_micros: field(c, "amountMicros"), currency: affiliate.program.commission_currency() });
    }
    let steps = affiliate.program.rate_steps();
    if steps.is_empty() {
        return Ok(Rate::Bps(field(c, "bps")));
    }
    let sales = one(
        db,
        "SELECT count(*)::int AS n FROM affiliate_commissions WHERE sub_account_id = $1 AND account_id = $2 AND affiliate_id = $3 AND level = 1 AND status <> 'reversed'",
        &with_place(place, vec![text(&affiliate.affiliate.id)]),
    )
    .await?;
    let n = sales.and_then(|r| r.i64("n")).unwrap_or(0);
    let passed = steps.iter().filter(|s| n as f64 >= crate::store::num(&field(s, "afterSales"))).last();
    Ok(Rate::Bps(passed.map(|s| field(s, "bps")).filter(|b| !b.is_null()).unwrap_or_else(|| field(c, "bps"))))
}

async fn insert_commission(db: &Db, place: &Place, affiliate: &AffiliateRow, program: &ProgramRow, level: i64, sale: &Sale, rate: &Value, commission_micros: i64) -> Result<Earned, Error> {
    let id = new_id();
    let payable_at = sale.at + program.waiting_days * DAY;
    let made = one(
        db,
        "INSERT INTO affiliate_commissions (sub_account_id, account_id, id, affiliate_id, program_id, level, customer_contact_id, payment_id, sale_key, sale_micros, currency, rate, commission_micros, status, earned_at, payable_at, description)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, 'earned', $14, $15, $16)
     ON CONFLICT (sub_account_id, sale_key, level) DO NOTHING RETURNING id",
        &with_place(
            place,
            vec![
                text(&id),
                text(&affiliate.id),
                text(&program.id),
                Param::from(level),
                opt_text(sale.customer_contact_id.clone()),
                opt_text(sale.payment_id.clone()),
                text(&sale.key),
                Param::from(sale.sale_micros),
                text(&sale.currency),
                Param::json(rate),
                Param::from(commission_micros),
                text(&iso_ms(sale.at)),
                text(&iso_ms(payable_at)),
                opt_text(sale.description.clone()),
            ],
        ),
    )
    .await?;
    if made.is_some() {
        return Ok(Earned { id, affiliate_id: affiliate.id.clone(), level, commission_micros, made: true });
    }
    let was = one(
        db,
        "SELECT id, affiliate_id, commission_micros::text AS commission_micros FROM affiliate_commissions WHERE sub_account_id = $1 AND sale_key = $2 AND level = $3",
        &[text(&place.sub_account_id), text(&sale.key), Param::from(level)],
    )
    .await?;
    Ok(Earned {
        id: was.as_ref().and_then(|w| w.str("id")).unwrap_or(id),
        affiliate_id: was.as_ref().and_then(|w| w.str("affiliate_id")).unwrap_or_else(|| affiliate.id.clone()),
        level,
        commission_micros: was.as_ref().map_or(0, |w| int(&w.value("commission_micros"))),
        made: false,
    })
}

pub async fn take_earners(db: &Db, place: &Place, affiliate_id: &str) -> Result<Vec<String>, Error> {
    let chain = earners_of(db, place, affiliate_id).await?;
    hold_records(db, place, &chain).await?;
    db.query("SELECT 1 FROM affiliates WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", &with_place(place, vec![text(affiliate_id)])).await?;
    Ok(chain)
}

async fn earners_of(db: &Db, place: &Place, affiliate_id: &str) -> Result<Vec<String>, Error> {
    let chain = rows(
        db,
        "WITH RECURSIVE up(id, depth) AS (
       SELECT id, 0 FROM affiliates WHERE sub_account_id = $1 AND account_id = $2 AND id = $3
       UNION ALL
       SELECT a.parent_affiliate_id, up.depth + 1 FROM affiliates a JOIN up ON a.id = up.id
        WHERE a.sub_account_id = $1 AND a.account_id = $2 AND a.parent_affiliate_id IS NOT NULL AND up.depth < 10
     ) SELECT DISTINCT id FROM up",
        &with_place(place, vec![text(affiliate_id)]),
    )
    .await?;
    Ok(chain.iter().map(|r| r.string("id")).collect())
}

pub async fn take_credited(db: &Db, place: &Place, sale: &Sale) -> Result<Taken<Option<String>>, Error> {
    let Some(credited) = credited_affiliate(db, place, sale).await? else {
        return Ok(if credited_affiliate(db, place, sale).await?.is_none() { Taken::Done(None) } else { Taken::MovedSince });
    };
    let id = credited.affiliate.id.clone();
    let chain: HashSet<String> = take_earners(db, place, &id).await?.into_iter().collect();
    if credited_affiliate(db, place, sale).await?.map(|a| a.affiliate.id) != Some(id.clone()) {
        return Ok(Taken::MovedSince);
    }
    Ok(if earners_of(db, place, &id).await?.iter().all(|e| chain.contains(e)) { Taken::Done(Some(id)) } else { Taken::MovedSince })
}

async fn earned_before(db: &Db, place: &Place, sale_key: &str) -> Result<Vec<Earned>, Error> {
    let found = rows(
        db,
        "SELECT id, affiliate_id, level, commission_micros::text AS commission_micros FROM affiliate_commissions WHERE sub_account_id = $1 AND account_id = $2 AND sale_key = $3 ORDER BY level, id",
        &with_place(place, vec![text(sale_key)]),
    )
    .await?;
    Ok(found
        .iter()
        .map(|c| Earned { id: c.string("id"), affiliate_id: c.string("affiliate_id"), level: c.i64("level").unwrap_or(0), commission_micros: int(&c.value("commission_micros")), made: false })
        .collect())
}

pub async fn earn(ctx: &Ctx, place: &Place, sale: &Sale, named: &str) -> Result<Vec<Earned>, Error> {
    let db = db_of(ctx)?;
    let Some(credited) = with_program(db, place, "a.id = $3", vec![text(named)], false).await?.into_iter().next() else { return Ok(Vec::new()) };
    take_earners(db, place, &credited.affiliate.id).await?;
    let before = earned_before(db, place, &sale.key).await?;
    if !before.is_empty() {
        return Ok(before);
    }
    let Some(affiliate) = with_program(db, place, "a.id = $3", vec![text(&credited.affiliate.id)], false).await?.into_iter().next() else { return Ok(Vec::new()) };
    if affiliate.affiliate.status != "active" || affiliate.program.deleted_at.is_some() {
        return Ok(Vec::new());
    }
    if sale.customer_contact_id.is_some() && sale.customer_contact_id.as_deref() == Some(affiliate.affiliate.contact_id.as_str()) {
        return Ok(Vec::new());
    }
    if let (Some(contact_id), Some(code), Some(coupon)) = (&sale.customer_contact_id, &sale.coupon_code, &affiliate.affiliate.coupon) {
        if to_lower(coupon) == to_lower(trim(code)) {
            let referral = one(
                db,
                "INSERT INTO affiliate_referrals (sub_account_id, account_id, id, affiliate_id, contact_id, source, at, expires_at)
       SELECT $1, $2, $3, $4, $5, 'coupon', $6, $6::timestamptz + make_interval(days => $7)
        WHERE NOT EXISTS (SELECT 1 FROM affiliate_referrals WHERE sub_account_id = $1 AND account_id = $2 AND affiliate_id = $4 AND contact_id = $5 AND source = 'coupon' AND at = $6)
       RETURNING id, at, expires_at",
                &with_place(place, vec![text(&new_id()), text(&affiliate.affiliate.id), text(contact_id), text(&iso_ms(sale.at)), Param::from(affiliate.program.referral_window_days)]),
            )
            .await?;
            if let Some(row) = referral {
                referral_saved(ctx, &affiliate.affiliate, &row.string("id"), Some(contact_id), "coupon", &row.string("at"), &row.string("expires_at"));
            }
        }
    }
    if !program_pays(db, place, &affiliate, sale).await? {
        return Ok(Vec::new());
    }
    let rate = rate_of(db, place, &affiliate).await?;
    let first = match &rate {
        Rate::Bps(bps) => share(sale.sale_micros, int(bps), 10_000, &sale.currency).map_err(money_error)?,
        Rate::Fixed { amount_micros, currency } if *currency == sale.currency => int(amount_micros),
        Rate::Fixed { .. } => return Ok(Vec::new()),
    };
    let base = if sale.kind == "sign-up" { first } else { sale.sale_micros };
    let own = insert_commission(db, place, &affiliate.affiliate, &affiliate.program, 1, sale, &rate.to_json(), first).await?;
    if !own.made {
        return earned_before(db, place, &sale.key).await;
    }
    let mut out = vec![own];
    let mut child = affiliate.affiliate.clone();
    for (n, level) in affiliate.program.levels().iter().enumerate() {
        let Some(parent_id) = child.parent_affiliate_id.clone() else { break };
        let Some(parent) = with_program(db, place, "a.id = $3", vec![text(&parent_id)], true).await?.into_iter().next() else { break };
        if parent.affiliate.status == "active" && sale.customer_contact_id.as_deref() != Some(parent.affiliate.contact_id.as_str()) {
            let bps = field(level, "bps");
            let amount = share(base, int(&bps), 10_000, &sale.currency).map_err(money_error)?;
            out.push(insert_commission(db, place, &parent.affiliate, &affiliate.program, n as i64 + 2, sale, &json!({ "bps": bps }), amount).await?);
        }
        child = parent.affiliate;
    }
    Ok(out)
}

#[derive(Clone, Debug)]
pub struct Reversed {
    pub id: String,
    pub affiliate_id: String,
    pub before: i64,
    pub after: i64,
    pub status: String,
}

pub async fn reverse(db: &Db, place: &Place, payment_id: &str, lost_micros: i64, now: &str) -> Result<Vec<Reversed>, Error> {
    let found = rows(
        db,
        "SELECT id, affiliate_id, sale_micros::text, commission_micros::text, reversed_micros::text, status, currency, payout_id FROM affiliate_commissions
      WHERE sub_account_id = $1 AND account_id = $2 AND payment_id = $3 ORDER BY id FOR UPDATE",
        &with_place(place, vec![text(payment_id)]),
    )
    .await?;
    let mut out = Vec::new();
    for c in found {
        let sale = int(&c.value("sale_micros"));
        let commission = int(&c.value("commission_micros"));
        let currency = c.string("currency");
        let target = if sale <= 0 { commission } else { commission.min(share(commission, lost_micros.min(sale), sale, &currency).map_err(money_error)?) };
        let before = int(&c.value("reversed_micros"));
        if target <= before {
            continue;
        }
        let status = c.string("status");
        let status = if target >= commission && status == "earned" && c.str("payout_id").is_none() { "reversed".to_owned() } else { status };
        db.query(
            "UPDATE affiliate_commissions SET reversed_micros = $4, status = $5, reversed_at = $6 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            &with_place(place, vec![text(&c.string("id")), Param::from(target), text(&status), text(now)]),
        )
        .await?;
        out.push(Reversed { id: c.string("id"), affiliate_id: c.string("affiliate_id"), before, after: target, status });
    }
    Ok(out)
}
