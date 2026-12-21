// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::record::one;
use serde_json::{Value, json};

use crate::plan_store::{PlanRow, SubscriptionRow, current_subscription, subscribers_plan};

#[derive(Clone, Debug, PartialEq, Default)]
pub struct OwnLimits {
    pub users: Option<i64>,
    pub contacts: Option<i64>,
}

impl OwnLimits {
    pub fn to_json(&self) -> Value {
        json!({ "users": self.users, "contacts": self.contacts })
    }
}

pub const NO_LIMITS: OwnLimits = OwnLimits { users: None, contacts: None };

pub fn limits_of(stored: &Value) -> OwnLimits {
    OwnLimits { users: stored.get("users").and_then(Value::as_i64), contacts: stored.get("contacts").and_then(Value::as_i64) }
}

#[derive(Clone, Debug, PartialEq)]
pub struct LimitParts {
    pub own: Option<i64>,
    pub plan: Option<i64>,
    pub in_force: Option<i64>,
}

impl LimitParts {
    pub fn to_json(&self) -> Value {
        json!({ "own": self.own, "plan": self.plan, "inForce": self.in_force })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ClientLimits {
    pub users: LimitParts,
    pub contacts: LimitParts,
}

impl ClientLimits {
    pub fn to_json(&self) -> Value {
        json!({ "users": self.users.to_json(), "contacts": self.contacts.to_json() })
    }
}

pub struct Applied {
    pub sub: SubscriptionRow,
    pub plan: PlanRow,
}

pub async fn applied_plan(db: &Db, sub_account_id: &str) -> Result<Option<Applied>, Error> {
    let Some(sub) = current_subscription(db, sub_account_id, false).await? else { return Ok(None) };
    if sub.status == "awaiting-payment" || sub.status == "ended" {
        return Ok(None);
    }
    let plan = subscribers_plan(db, &sub.client_plan_id, false).await?;
    Ok(Some(Applied { sub, plan }))
}

pub fn plan_limits(applied: Option<&Applied>) -> OwnLimits {
    match applied {
        None => NO_LIMITS,
        Some(a) => OwnLimits { users: if a.plan.per_seat { None } else { a.sub.seats }, contacts: a.plan.contacts_limit },
    }
}

pub fn limits_in_force(own: &OwnLimits, plan: &OwnLimits) -> ClientLimits {
    ClientLimits {
        users: LimitParts { own: own.users, plan: plan.users, in_force: own.users.or(plan.users) },
        contacts: LimitParts { own: own.contacts, plan: plan.contacts, in_force: own.contacts.or(plan.contacts) },
    }
}

pub async fn client_limits(db: &Db, id: &str, own: &OwnLimits) -> Result<ClientLimits, Error> {
    Ok(limits_in_force(own, &plan_limits(applied_plan(db, id).await?.as_ref())))
}

pub struct SeatUse {
    pub users: i64,
    pub waiting: i64,
}

pub async fn seat_use(db: &Db, sub_account_id: &str) -> Result<SeatUse, Error> {
    let row = one(db, "SELECT users, waiting FROM account_plan_seats(tenancy.account_id(), $1)", &[Param::from(sub_account_id)]).await?;
    Ok(SeatUse { users: row.as_ref().and_then(|r| r.i64("users")).unwrap_or(0), waiting: row.as_ref().and_then(|r| r.i64("waiting")).unwrap_or(0) })
}

const CONTACT_COUNT: &str = "SELECT sum(live)::int AS n FROM record_counts WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND kind = 'contact'";

pub struct PlanUsage {
    pub users: i64,
    pub waiting: i64,
    pub contacts: i64,
}

pub async fn plan_usage(db: &Db, sub_account_id: &str) -> Result<PlanUsage, Error> {
    let row = one(db, &format!("SELECT users, waiting, ({CONTACT_COUNT}) AS contacts FROM account_plan_seats(tenancy.account_id(), $1)"), &[Param::from(sub_account_id)]).await?;
    Ok(PlanUsage {
        users: row.as_ref().and_then(|r| r.i64("users")).unwrap_or(0),
        waiting: row.as_ref().and_then(|r| r.i64("waiting")).unwrap_or(0),
        contacts: row.as_ref().and_then(|r| r.i64("contacts")).unwrap_or(0),
    })
}

pub async fn contacts_of(db: &Db, sub_account_id: &str) -> Result<i64, Error> {
    let row = one(db, CONTACT_COUNT, &[Param::from(sub_account_id)]).await?;
    Ok(row.and_then(|r| r.i64("n")).unwrap_or(0))
}

pub fn thousands(n: i64) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if n < 0 { format!("-{out}") } else { out }
}

fn count(n: i64, word: &str) -> String {
    format!("{} {word}{}", thousands(n), if n == 1 { "" } else { "s" })
}

pub fn own_users_message(account: &str, client: &str, limit: i64) -> String {
    let taken = if limit == 1 { "it is".to_owned() } else { format!("all {limit} are") };
    format!(
        "{account} set a limit of {} for {client}, and {taken} taken by its Users and the invitations still waiting. Remove a User or cancel an invitation, or ask {account} to raise the limit.",
        count(limit, "User")
    )
}

pub fn own_contacts_message(account: &str, client: &str, limit: i64) -> String {
    format!("{account} set a limit of {} for {client}, and the limit is reached. Delete Contacts, or ask {account} to raise the limit.", count(limit, "Contact"))
}
