// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::ops::{Deref, DerefMut};

use async_trait::async_trait;
use madops_base::context::{ChangeLine, Ctx, Place as LinePlace};
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::record::state::{RecordUndoTarget, Restored};
use madops_base::record::{Place, json_object, not_found, one, rows};
use madops_base::tool::RoleAction;
use serde_json::{Value, json};

use crate::tools::plan_events::{late_key, sub_account_event, trial_unpaid_key};

pub const RUNNING_SUBSCRIPTION: [&str; 4] = ["awaiting-payment", "trialing", "active", "past-due"];

pub const PLAN_KIND: &str = "client-plan";
pub const SUBSCRIPTION_KIND: &str = "plan-subscription";

fn text(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str).map(str::to_owned)
}

fn null_if_missing(v: Option<&Value>) -> Value {
    v.cloned().unwrap_or(Value::Null)
}

fn opt_value(v: Value) -> Option<Value> {
    if v.is_null() { None } else { Some(v) }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlanState {
    pub brand_id: String,
    pub name: String,
    pub price: Value,
    pub interval: String,
    pub setup_fee: Option<Value>,
    pub trial_days: i64,
    pub per_seat: bool,
    pub seats: Option<i64>,
    pub contacts_limit: Option<i64>,
    pub modules: Vec<String>,
    pub snapshot_id: Option<String>,
    pub approve_signups: bool,
    pub coupons: Value,
}

impl PlanState {
    pub fn to_json(&self) -> Value {
        json!({
            "brandId": self.brand_id,
            "name": self.name,
            "price": self.price,
            "interval": self.interval,
            "setupFee": self.setup_fee,
            "trialDays": self.trial_days,
            "perSeat": self.per_seat,
            "seats": self.seats,
            "contactsLimit": self.contacts_limit,
            "modules": self.modules,
            "snapshotId": self.snapshot_id,
            "approveSignups": self.approve_signups,
            "coupons": self.coupons,
        })
    }

    pub fn from_json(v: &Value) -> Self {
        Self {
            brand_id: text(v.get("brandId")).unwrap_or_default(),
            name: text(v.get("name")).unwrap_or_default(),
            price: null_if_missing(v.get("price")),
            interval: text(v.get("interval")).unwrap_or_default(),
            setup_fee: opt_value(null_if_missing(v.get("setupFee"))),
            trial_days: v.get("trialDays").and_then(Value::as_i64).unwrap_or(0),
            per_seat: v.get("perSeat").and_then(Value::as_bool).unwrap_or(false),
            seats: v.get("seats").and_then(Value::as_i64),
            contacts_limit: v.get("contactsLimit").and_then(Value::as_i64),
            modules: v.get("modules").and_then(Value::as_array).map(|a| a.iter().filter_map(|m| m.as_str().map(str::to_owned)).collect()).unwrap_or_default(),
            snapshot_id: text(v.get("snapshotId")),
            approve_signups: v.get("approveSignups").and_then(Value::as_bool).unwrap_or(false),
            coupons: v.get("coupons").cloned().unwrap_or_else(|| json!([])),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlanRow {
    pub id: String,
    pub version: i64,
    pub created_at: String,
    pub off_sale: bool,
    pub state: PlanState,
}

impl Deref for PlanRow {
    type Target = PlanState;
    fn deref(&self) -> &PlanState {
        &self.state
    }
}

impl DerefMut for PlanRow {
    fn deref_mut(&mut self) -> &mut PlanState {
        &mut self.state
    }
}

pub const PLAN_COLUMNS: &str =
    "id, brand_id, name, price, interval, setup_fee, trial_days, per_seat, seats, contacts_limit, modules, snapshot_id, approve_signups, coupons, version::text AS version, created_at";

pub fn to_plan(r: &Row) -> PlanRow {
    PlanRow {
        id: r.string("id"),
        version: r.i64("version").unwrap_or(0),
        created_at: r.string("created_at"),
        off_sale: r.bool("off_sale").unwrap_or(false),
        state: PlanState {
            brand_id: r.string("brand_id"),
            name: r.string("name"),
            price: r.value("price"),
            interval: r.string("interval"),
            setup_fee: opt_value(r.value("setup_fee")),
            trial_days: r.i64("trial_days").unwrap_or(0),
            per_seat: r.bool("per_seat").unwrap_or(false),
            seats: r.i64("seats"),
            contacts_limit: r.i64("contacts_limit"),
            modules: r.value("modules").as_array().map(|a| a.iter().filter_map(|m| m.as_str().map(str::to_owned)).collect()).unwrap_or_default(),
            snapshot_id: r.str("snapshot_id"),
            approve_signups: r.bool("approve_signups").unwrap_or(false),
            coupons: r.value("coupons"),
        },
    }
}

pub async fn load_plan(db: &Db, id: &str, lock: bool) -> Result<PlanRow, Error> {
    let plan = subscribers_plan(db, id, lock).await?;
    if plan.off_sale {
        return Err(not_found().into());
    }
    Ok(plan)
}

pub async fn subscribers_plan(db: &Db, id: &str, lock: bool) -> Result<PlanRow, Error> {
    let sql = format!(
        "SELECT {PLAN_COLUMNS}, deleted_at IS NOT NULL AS off_sale FROM client_plans WHERE account_id = tenancy.account_id() AND id = $1 {}",
        if lock { "FOR UPDATE" } else { "" }
    );
    match one(db, &sql, &[Param::from(id)]).await? {
        Some(row) => Ok(to_plan(&row)),
        None => Err(not_found().into()),
    }
}

pub async fn list_plans(db: &Db, held: bool) -> Result<Vec<PlanRow>, Error> {
    let sql = format!(
        "SELECT {PLAN_COLUMNS} FROM client_plans WHERE account_id = tenancy.account_id(){} ORDER BY created_at, id",
        if held { "" } else { " AND deleted_at IS NULL" }
    );
    Ok(rows(db, &sql, &[]).await?.iter().map(to_plan).collect())
}

pub fn plan_state(p: &PlanState) -> PlanState {
    p.clone()
}

pub fn plan_out(p: &PlanRow) -> Value {
    json!({
        "id": p.id,
        "brandId": p.brand_id,
        "name": p.name,
        "price": p.price,
        "interval": p.interval,
        "setupFee": p.setup_fee,
        "trialDays": p.trial_days,
        "perSeat": p.per_seat,
        "seats": p.seats,
        "limits": { "contacts": p.contacts_limit },
        "modules": p.modules,
        "snapshotId": p.snapshot_id,
        "approveSignups": p.approve_signups,
        "coupons": p.coupons,
        "createdAt": p.created_at,
    })
}

pub async fn write_plan(db: &Db, id: &str, s: &PlanState) -> Result<i64, Error> {
    let row = one(
        db,
        "INSERT INTO client_plans (account_id, id, brand_id, name, price, interval, setup_fee, trial_days, per_seat, seats, contacts_limit, modules, snapshot_id, approve_signups, coupons)
     VALUES (tenancy.account_id(), $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)
     ON CONFLICT (account_id, id) DO UPDATE SET name = EXCLUDED.name, price = EXCLUDED.price, interval = EXCLUDED.interval, setup_fee = EXCLUDED.setup_fee,
       trial_days = EXCLUDED.trial_days, per_seat = EXCLUDED.per_seat, seats = EXCLUDED.seats, contacts_limit = EXCLUDED.contacts_limit, modules = EXCLUDED.modules,
       snapshot_id = EXCLUDED.snapshot_id, approve_signups = EXCLUDED.approve_signups, coupons = EXCLUDED.coupons, deleted_at = NULL, version = client_plans.version + 1
     RETURNING version::text AS version",
        &[
            Param::from(id),
            Param::from(s.brand_id.as_str()),
            Param::from(s.name.as_str()),
            Param::json(&s.price),
            Param::from(s.interval.as_str()),
            s.setup_fee.as_ref().map_or(Param::Null, Param::json),
            Param::from(s.trial_days),
            Param::from(s.per_seat),
            Param::from(s.seats),
            Param::from(s.contacts_limit),
            Param::array(&s.modules),
            Param::from(s.snapshot_id.clone()),
            Param::from(s.approve_signups),
            Param::json(&s.coupons),
        ],
    )
    .await?;
    Ok(row.and_then(|r| r.i64("version")).unwrap_or(1))
}

pub fn log_plan(ctx: &Ctx, id: &str, before: Option<(&PlanState, i64)>, after: (&PlanState, i64)) {
    let mut line = ChangeLine::new(PLAN_KIND, id, before.map(|(s, _)| json_object(&s.to_json())), Some(json_object(&after.0.to_json())), before.map(|(_, v)| v), after.1);
    line.sub_account = LinePlace::Account;
    ctx.activity.change(line);
}

pub struct PlanUndo;

#[async_trait]
impl RecordUndoTarget for PlanUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        Some(("client-plans".to_owned(), RoleAction::ManageSettings))
    }

    async fn lock_version(&self, db: &Db, _place: &Place, id: &str) -> Result<Option<i64>, Error> {
        let row = one(db, "SELECT version::text AS version FROM client_plans WHERE account_id = tenancy.account_id() AND id = $1 FOR UPDATE", &[Param::from(id)]).await?;
        Ok(row.and_then(|r| r.i64("version")))
    }

    async fn restore(&self, db: &Db, _place: &Place, id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        if state.is_null() {
            let row = one(
                db,
                "UPDATE client_plans SET deleted_at = now(), version = version + 1 WHERE account_id = tenancy.account_id() AND id = $1 RETURNING version::text AS version",
                &[Param::from(id)],
            )
            .await?;
            return Ok(Restored { version: row.and_then(|r| r.i64("version")).unwrap_or(0), ..Restored::default() });
        }
        Ok(Restored { version: write_plan(db, id, &PlanState::from_json(state)).await?, ..Restored::default() })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SubscriptionState {
    pub sub_account_id: String,
    pub client_plan_id: String,
    pub status: String,
    pub price: Value,
    pub override_price: Option<Value>,
    pub seats: Option<i64>,
    pub seats_at_renewal: Option<i64>,
    pub payment_account_id: String,
    pub current_period_end: Option<String>,
    pub cancel_at: Option<String>,
    pub coupon: Option<Value>,
}

impl SubscriptionState {
    pub fn to_json(&self) -> Value {
        json!({
            "subAccountId": self.sub_account_id,
            "clientPlanId": self.client_plan_id,
            "status": self.status,
            "price": self.price,
            "overridePrice": self.override_price,
            "seats": self.seats,
            "seatsAtRenewal": self.seats_at_renewal,
            "paymentAccountId": self.payment_account_id,
            "currentPeriodEnd": self.current_period_end,
            "cancelAt": self.cancel_at,
            "coupon": self.coupon,
        })
    }

    pub fn from_json(v: &Value) -> Self {
        Self {
            sub_account_id: text(v.get("subAccountId")).unwrap_or_default(),
            client_plan_id: text(v.get("clientPlanId")).unwrap_or_default(),
            status: text(v.get("status")).unwrap_or_default(),
            price: null_if_missing(v.get("price")),
            override_price: opt_value(null_if_missing(v.get("overridePrice"))),
            seats: v.get("seats").and_then(Value::as_i64),
            seats_at_renewal: v.get("seatsAtRenewal").and_then(Value::as_i64),
            payment_account_id: text(v.get("paymentAccountId")).unwrap_or_default(),
            current_period_end: text(v.get("currentPeriodEnd")),
            cancel_at: text(v.get("cancelAt")),
            coupon: opt_value(null_if_missing(v.get("coupon"))),
        }
    }

    pub fn charged_price(&self) -> &Value {
        self.override_price.as_ref().unwrap_or(&self.price)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SubscriptionRow {
    pub id: String,
    pub version: i64,
    pub state: SubscriptionState,
    pub open_change: Option<Value>,
}

impl Deref for SubscriptionRow {
    type Target = SubscriptionState;
    fn deref(&self) -> &SubscriptionState {
        &self.state
    }
}

impl DerefMut for SubscriptionRow {
    fn deref_mut(&mut self) -> &mut SubscriptionState {
        &mut self.state
    }
}

pub const SUB_COLUMNS: &str = "id, sub_account_id, client_plan_id, status, price, override_price, seats, seats_at_renewal, payment_account_id, current_period_end, cancel_at,
  CASE WHEN coupon IS NOT NULL THEN coupon || jsonb_build_object('prices', coupon_prices) END AS coupon, version::text AS version, open_change";

pub fn to_sub(r: &Row) -> SubscriptionRow {
    SubscriptionRow {
        id: r.string("id"),
        version: r.i64("version").unwrap_or(0),
        state: SubscriptionState {
            sub_account_id: r.string("sub_account_id"),
            client_plan_id: r.string("client_plan_id"),
            status: r.string("status"),
            price: r.value("price"),
            override_price: opt_value(r.value("override_price")),
            seats: r.i64("seats"),
            seats_at_renewal: r.i64("seats_at_renewal"),
            payment_account_id: r.string("payment_account_id"),
            current_period_end: r.str("current_period_end"),
            cancel_at: r.str("cancel_at"),
            coupon: opt_value(r.value("coupon")),
        },
        open_change: opt_value(r.value("open_change")),
    }
}

pub async fn current_subscription(db: &Db, sub_account_id: &str, lock: bool) -> Result<Option<SubscriptionRow>, Error> {
    let sql = format!(
        "SELECT {SUB_COLUMNS} FROM plan_subscriptions WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND status <> 'ended'
      ORDER BY created_at DESC LIMIT 1 {}",
        if lock { "FOR UPDATE" } else { "" }
    );
    Ok(one(db, &sql, &[Param::from(sub_account_id)]).await?.as_ref().map(to_sub))
}

pub async fn had_period(db: &Db, sub_account_id: &str) -> Result<bool, Error> {
    let sql = "SELECT 1 FROM plan_subscriptions WHERE account_id = tenancy.account_id() AND sub_account_id = $1
        AND (current_period_end IS NOT NULL OR status NOT IN ('awaiting-payment', 'ended')) LIMIT 1";
    Ok(one(db, sql, &[Param::from(sub_account_id)]).await?.is_some())
}

pub async fn running_subscription(db: &Db, sub_account_id: &str) -> Result<Option<SubscriptionRow>, Error> {
    let sql = format!(
        "SELECT {SUB_COLUMNS} FROM plan_subscriptions WHERE account_id = tenancy.account_id() AND sub_account_id = $1
        AND id = public.running_client_subscription(tenancy.account_id(), $1)"
    );
    Ok(one(db, &sql, &[Param::from(sub_account_id)]).await?.as_ref().map(to_sub))
}

pub async fn subscription_by_id(db: &Db, sub_account_id: &str, id: &str) -> Result<Option<SubscriptionRow>, Error> {
    let sql = format!("SELECT {SUB_COLUMNS} FROM plan_subscriptions WHERE account_id = tenancy.account_id() AND sub_account_id = $1 AND id = $2");
    Ok(one(db, &sql, &[Param::from(sub_account_id), Param::from(id)]).await?.as_ref().map(to_sub))
}

pub async fn subscriptions_by_id(db: &Db, ids: &[String]) -> Result<Vec<SubscriptionRow>, Error> {
    let sql = format!("SELECT {SUB_COLUMNS} FROM plan_subscriptions WHERE account_id = tenancy.account_id() AND id = ANY ($1::uuid[]) FOR UPDATE");
    Ok(rows(db, &sql, &[Param::array(ids)]).await?.iter().map(to_sub).collect())
}

pub async fn all_subscriptions(db: &Db) -> Result<Vec<SubscriptionRow>, Error> {
    let sql = format!("SELECT {SUB_COLUMNS} FROM plan_subscriptions WHERE account_id = tenancy.account_id() ORDER BY created_at");
    Ok(rows(db, &sql, &[]).await?.iter().map(to_sub).collect())
}

pub fn sub_state(s: &SubscriptionState) -> SubscriptionState {
    s.clone()
}

pub fn sub_out(s: &SubscriptionRow) -> Value {
    json!({
        "id": s.id,
        "subAccountId": s.sub_account_id,
        "clientPlanId": s.client_plan_id,
        "status": s.status,
        "price": s.charged_price(),
        "seats": s.seats,
        "paymentAccountId": s.payment_account_id,
        "currentPeriodEnd": s.current_period_end,
        "cancelAt": s.cancel_at,
        "coupon": s.coupon.as_ref().map(|c| json!({ "code": c.get("code").cloned().unwrap_or(Value::Null), "monthsLeft": c.get("monthsLeft").cloned().unwrap_or(Value::Null) })),
    })
}

#[derive(Clone, Debug, Default)]
pub struct RestartMade {
    pub from: String,
    pub origin: String,
    pub pause: String,
    pub url: String,
    pub page_id: Option<String>,
    pub check_at: String,
    pub quote: Value,
}

#[derive(Clone, Debug, Default)]
pub struct Made {
    pub signup_checkout_id: Option<String>,
    pub restart: Option<RestartMade>,
}

pub async fn write_subscription(db: &Db, id: &str, s: &SubscriptionState, made: Option<&Made>) -> Result<i64, Error> {
    let coupon = s.coupon.as_ref().map(|c| {
        let mut c = c.as_object().cloned().unwrap_or_default();
        let prices = c.get("prices").cloned().unwrap_or(Value::Null);
        c.insert("prices".into(), prices);
        Value::Object(c)
    });
    let restart = made.and_then(|m| m.restart.as_ref());
    let row = one(
        db,
        "INSERT INTO plan_subscriptions (sub_account_id, account_id, id, client_plan_id, status, price, override_price, seats, seats_at_renewal, payment_account_id, current_period_end, cancel_at, coupon, signup_checkout_id, restart_from_id, restart_origin_id, restart_pause_id, restart_checkout_url, restart_page_id, restart_page_check_at, restart_quote)
     VALUES ($1, tenancy.account_id(), $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20)
     ON CONFLICT (sub_account_id, account_id, id) DO UPDATE SET client_plan_id = EXCLUDED.client_plan_id, status = EXCLUDED.status, price = EXCLUDED.price,
       override_price = EXCLUDED.override_price, seats = EXCLUDED.seats, seats_at_renewal = EXCLUDED.seats_at_renewal, payment_account_id = EXCLUDED.payment_account_id,
       current_period_end = EXCLUDED.current_period_end, cancel_at = EXCLUDED.cancel_at, coupon = $12::jsonb, version = plan_subscriptions.version + 1
     RETURNING version::text AS version",
        &[
            Param::from(s.sub_account_id.as_str()),
            Param::from(id),
            Param::from(s.client_plan_id.as_str()),
            Param::from(s.status.as_str()),
            Param::json(&s.price),
            s.override_price.as_ref().map_or(Param::Null, Param::json),
            Param::from(s.seats),
            Param::from(s.seats_at_renewal),
            Param::from(s.payment_account_id.as_str()),
            Param::from(s.current_period_end.clone()),
            Param::from(s.cancel_at.clone()),
            coupon.as_ref().map_or(Param::Null, Param::json),
            Param::from(made.and_then(|m| m.signup_checkout_id.clone())),
            Param::from(restart.map(|r| r.from.clone())),
            Param::from(restart.map(|r| r.origin.clone())),
            Param::from(restart.map(|r| r.pause.clone())),
            Param::from(restart.map(|r| r.url.clone())),
            Param::from(restart.and_then(|r| r.page_id.clone())),
            Param::from(restart.map(|r| r.check_at.clone())),
            restart.map_or(Param::Null, |r| Param::json(&r.quote)),
        ],
    )
    .await?;
    Ok(row.and_then(|r| r.i64("version")).unwrap_or(1))
}

pub fn subscription_line(id: &str, before: Option<(&SubscriptionState, i64)>, after: (&SubscriptionState, i64)) -> ChangeLine {
    let mut line = ChangeLine::new(SUBSCRIPTION_KIND, id, before.map(|(s, _)| json_object(&s.to_json())), Some(json_object(&after.0.to_json())), before.map(|(_, v)| v), after.1);
    line.sub_account = LinePlace::of(Some(after.0.sub_account_id.clone()));
    line
}

pub fn log_subscription(ctx: &Ctx, id: &str, before: Option<(&SubscriptionState, i64)>, after: (&SubscriptionState, i64)) {
    ctx.activity.change(subscription_line(id, before, after));
    if after.0.status == "ended" && before.is_some_and(|(s, _)| ["past-due", "cancelling"].contains(&s.status.as_str())) {
        ctx.activity.event(sub_account_event("client-plans.payment-closed", &after.0.sub_account_id, json!({ "subscriptionId": id, "attentionResolved": [late_key(id), trial_unpaid_key(id)] })));
    }
}

pub struct SubscriptionUndo;

#[async_trait]
impl RecordUndoTarget for SubscriptionUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        Some(("client-plans".to_owned(), RoleAction::Edit))
    }

    async fn lock_version(&self, db: &Db, _place: &Place, id: &str) -> Result<Option<i64>, Error> {
        let row = one(db, "SELECT version::text AS version FROM plan_subscriptions WHERE account_id = tenancy.account_id() AND id = $1 FOR UPDATE", &[Param::from(id)]).await?;
        Ok(row.and_then(|r| r.i64("version")))
    }

    async fn restore(&self, db: &Db, _place: &Place, id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        subscription_restore(db, id, state).await
    }
}

pub async fn subscription_restore(db: &Db, id: &str, state: &Value) -> Result<Restored, Error> {
    if state.is_null() {
        let found = subscriptions_by_id(db, &[id.to_owned()]).await?;
        let Some(now) = found.into_iter().next() else { return Err(not_found().into()) };
        let ended = SubscriptionState { status: "ended".to_owned(), ..now.state.clone() };
        return Ok(Restored { version: write_subscription(db, id, &ended, None).await?, ..Restored::default() });
    }
    Ok(Restored { version: write_subscription(db, id, &SubscriptionState::from_json(state), None).await?, ..Restored::default() })
}
