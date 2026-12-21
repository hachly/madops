// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::context::Ctx;
use madops_base::db::Db;
use madops_base::error::{Error, ToolError};
use madops_base::params;
use madops_base::record::{Place, RecordUndoTarget, Restored, UndoItem};
use madops_base::seams::engine::{ScheduledEventInput, cancel_events, schedule_event};
use serde_json::{Map, Value, json};

use crate::common::{RowUndo, db_of, invalid, log_place, record_event, snap_place, sql_one};
use crate::money::share;
use crate::util::{arr, get, iso, is_null, ms_of, n, num, opt, s, st};

#[derive(Clone, Debug, Default)]
pub struct CouponCustomer {
    pub email: Option<String>,
    pub contact_id: Option<String>,
}

pub fn coupon_fits(coupon: &Value, currency: &str) -> bool {
    is_null(coupon, "amount_off_micros") || st(coupon, "currency") == currency
}

pub fn coupon_off(coupon: &Value, base: i64, currency: &str) -> Result<i64, ToolError> {
    if !is_null(coupon, "percent_off_bps") {
        return share(base, n(coupon, "percent_off_bps"), 10_000, currency);
    }
    Ok(base.min(num(get(coupon, "amount_off_micros"))))
}

pub fn coupon_covers(coupon: &Value, count: i64) -> bool {
    if count == 0 {
        return true;
    }
    let duration = st(coupon, "duration");
    duration == "forever" || (duration == "repeating" && count <= n(coupon, "cycles"))
}

pub async fn redeem_coupon(ctx: &Ctx, place: &Place, coupon: &Value, use_: &Value) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let coupon_id = st(coupon, "id");
    let before = snap_place(db, "coupon", place, &coupon_id).await?;
    let row = sql_one(
        db,
        "UPDATE payments.coupons SET redemptions = redemptions + 1, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING redemptions",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), coupon_id.as_str()],
    )
    .await?
    .ok_or_else(|| Error::other("the coupon being redeemed disappeared"))?;
    log_place(ctx, "coupon", place, &coupon_id, before.as_ref()).await?;
    let limited = arr(coupon, "product_ids");
    let mut product_ids: Vec<Value> = Vec::new();
    for id in arr(use_, "productIds") {
        if (limited.is_empty() || limited.contains(id)) && !product_ids.contains(id) {
            product_ids.push(id.clone());
        }
    }
    let mut data: Map<String, Value> = use_.as_object().cloned().unwrap_or_default();
    data.insert("productIds".into(), Value::Array(product_ids));
    data.insert("code".into(), get(coupon, "code").clone());
    data.insert("couponId".into(), json!(coupon_id));
    data.insert("redemptions".into(), get(&row, "redemptions").clone());
    data.insert("maxRedemptions".into(), get(coupon, "max_redemptions").clone());
    let data = Value::Object(data);
    let (kind, record) = match s(use_, "orderId") {
        Some(order) if use_.get("orderId").is_some() => ("order", order),
        _ => ("subscription", st(use_, "subscriptionId")),
    };
    record_event(ctx, "payments.coupon.redeemed", None, kind, &record, data.clone());
    if get(&row, "redemptions") == get(coupon, "max_redemptions") {
        record_event(ctx, "payments.coupon.exhausted", None, "coupon", &coupon_id, data);
    }
    Ok(())
}

fn expiry_key(id: &str) -> String {
    format!("payments.coupon-expiry:{id}")
}

pub async fn keep_coupon_expiry(ctx: &Ctx, row: &Value, previous_end: Option<Option<i64>>) -> Result<(), Error> {
    let now = ctx.now();
    let id = st(row, "id");
    let Some(ends) = ms_of(get(row, "ends_at")) else {
        if matches!(previous_end, Some(Some(_))) {
            cancel_events(db_of(ctx)?, &expiry_key(&id)).await?;
        }
        return Ok(());
    };
    if ends < now && (previous_end.is_none() || matches!(previous_end, Some(Some(p)) if p < now)) {
        return Ok(());
    }
    let mut data = Map::new();
    data.insert("couponId".into(), json!(id));
    data.insert("code".into(), get(row, "code").clone());
    data.insert("productIds".into(), get(row, "product_ids").clone());
    data.insert("endsAt".into(), json!(madops_base::json::iso_ms(ends)));
    let input = ScheduledEventInput {
        record_kind: Some("coupon".into()),
        record_id: Some(id.clone()),
        data: Some(data),
        now: Some(now),
        ..ScheduledEventInput::new(expiry_key(&id), "payments.coupon.expired", (ends + 1).max(now))
    };
    schedule_event(db_of(ctx)?, &input).await
}

struct CouponUndo(RowUndo);

#[async_trait]
impl RecordUndoTarget for CouponUndo {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        self.0.lock_version_of(db, place, record_id).await
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        self.0.restore_row(db, place, record_id, state).await
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        for item in items {
            let row = sql_one(
                db_of(ctx)?,
                "SELECT * FROM payments.coupons WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL",
                params![place.sub_account_id.as_str(), place.account_id.as_str(), item.record_id.as_str()],
            )
            .await?;
            match row {
                None => {
                    cancel_events(db_of(ctx)?, &expiry_key(&item.record_id)).await?;
                }
                Some(row) => {
                    let prior = item.was.as_ref().filter(|w| w.is_object()).and_then(|w| w.get("ends_at"));
                    let previous = match prior {
                        Some(Value::String(text)) => Some(Some(madops_base::js::date_parse(text).unwrap_or(i64::MIN))),
                        Some(Value::Null) => Some(None),
                        _ => None,
                    };
                    keep_coupon_expiry(ctx, &row, previous).await?;
                }
            }
        }
        Ok(())
    }
}

pub fn coupon_undo_target() -> Arc<dyn RecordUndoTarget> {
    Arc::new(CouponUndo(RowUndo { kind: "coupon" }))
}

pub async fn release_coupon(ctx: &Ctx, place: &Place, code: Option<&str>, currency: &str) -> Result<(), Error> {
    let Some(code) = code.filter(|c| !c.is_empty()) else { return Ok(()) };
    let db = db_of(ctx)?;
    let coupon = sql_one(
        db,
        "SELECT * FROM payments.coupons WHERE sub_account_id = $1 AND account_id = $2 AND upper(code) = upper($3) AND deleted_at IS NULL FOR UPDATE",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), code],
    )
    .await?;
    let Some(coupon) = coupon else { return Ok(()) };
    if !coupon_fits(&coupon, currency) || n(&coupon, "redemptions") <= 0 {
        return Ok(());
    }
    let id = st(&coupon, "id");
    let before = snap_place(db, "coupon", place, &id).await?;
    db.query(
        "UPDATE payments.coupons SET redemptions = greatest(redemptions - 1, 0), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str()],
    )
    .await?;
    log_place(ctx, "coupon", place, &id, before.as_ref()).await?;
    Ok(())
}

async fn uses_by(db: &Db, place: &Place, coupon: &Value, customer: &CouponCustomer) -> Result<i64, Error> {
    let since = s(coupon, "created_at").unwrap_or_else(|| "1970-01-01T00:00:00.000Z".to_owned());
    let used = sql_one(
        db,
        "SELECT (
        SELECT count(*) FROM payments.checkouts c
         WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.status IN ('paid', 'recovered') AND c.deleted_at IS NULL AND upper(c.coupon_code) = upper($3)
           AND c.created_at >= $4 AND ((c.email IS NOT NULL AND c.email = $5) OR (c.contact_id IS NOT NULL AND c.contact_id = $6::uuid))
      ) + (
        SELECT count(*) FROM payments.subscriptions s
         WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.deleted_at IS NULL AND upper(s.coupon_code) = upper($3)
           AND s.created_at >= $4 AND $6::uuid IS NOT NULL AND s.contact_id = $6::uuid AND s.checkout_id IS NULL
           AND NOT EXISTS (SELECT 1 FROM payments.checkouts k WHERE k.sub_account_id = s.sub_account_id AND k.account_id = s.account_id AND k.subscription_id = s.id)
      ) AS n",
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            st(coupon, "code"),
            since,
            opt(customer.email.clone()),
            opt(customer.contact_id.clone())
        ],
    )
    .await?;
    Ok(used.map_or(0, |u| n(&u, "n")))
}

pub async fn coupon_for(db: &Db, place: &Place, code: Option<&str>, lock: bool, customer: Option<&CouponCustomer>, path: Option<&str>, now: i64) -> Result<Option<Value>, Error> {
    let Some(code) = code.filter(|c| !c.is_empty()) else { return Ok(None) };
    let path = path.unwrap_or("couponCode");
    let sql = format!(
        "SELECT * FROM payments.coupons WHERE sub_account_id = $1 AND account_id = $2 AND upper(code) = upper($3) AND deleted_at IS NULL{}",
        if lock { " FOR UPDATE" } else { "" }
    );
    let coupon = sql_one(db, &sql, params![place.sub_account_id.as_str(), place.account_id.as_str(), code]).await?;
    let Some(coupon) = coupon.filter(|c| crate::util::b(c, "active")) else { return Err(invalid(path, format!("The code {code} is not valid.")).into()) };
    let day = |k: &str| iso(get(&coupon, k)).as_str().map(|t| t.chars().take(10).collect::<String>()).unwrap_or_else(|| "undefined".into());
    if ms_of(get(&coupon, "starts_at")).is_some_and(|at| at > now) {
        return Err(invalid(path, format!("The code {code} starts on {}.", day("starts_at"))).into());
    }
    if ms_of(get(&coupon, "ends_at")).is_some_and(|at| at < now) {
        return Err(invalid(path, format!("The code {code} ended on {}.", day("ends_at"))).into());
    }
    if !is_null(&coupon, "max_redemptions") && n(&coupon, "redemptions") >= n(&coupon, "max_redemptions") {
        return Err(invalid(path, format!("The code {code} has reached its limit of {} uses.", n(&coupon, "max_redemptions"))).into());
    }
    if !is_null(&coupon, "per_customer") {
        let none = CouponCustomer::default();
        let customer = customer.unwrap_or(&none);
        if customer.email.is_none() && customer.contact_id.is_none() {
            return Err(invalid(path, format!("The code {code} is limited per customer: give your email address to use it.")).into());
        }
        let per = n(&coupon, "per_customer");
        if uses_by(db, place, &coupon, customer).await? >= per {
            let times = if per == 1 { "once".to_owned() } else { format!("{per} times") };
            return Err(invalid(path, format!("The code {code} can be used {times} per customer, and you have used it already.")).into());
        }
    }
    Ok(Some(coupon))
}

pub const COUPON_STATES: [&str; 4] = ["active", "scheduled", "expired", "off"];

pub fn coupon_state(c: &Value, now: i64) -> &'static str {
    if ms_of(get(c, "ends_at")).is_some_and(|at| at < now) {
        return "expired";
    }
    if ms_of(get(c, "starts_at")).is_some_and(|at| at > now) {
        return "scheduled";
    }
    if crate::util::b(c, "active") { "active" } else { "off" }
}
