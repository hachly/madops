// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;

use async_trait::async_trait;
use madops_base::context::{ChangeLine, Ctx};
use madops_base::db::{Db, Param, Row, database_now};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::record::country::place_zone;
use madops_base::record::state::{Put, Restored};
use madops_base::record::{Place, RecordUndoTarget, invalid, json_object, lock_key, not_found, one, rows, text};
use madops_base::seams::engine::{ScheduledEventInput, schedule_event};
use madops_base::shared::wall_clock::{add_days, add_months, date_of, start_of_day};
use serde_json::{Value, json};

use crate::tools::common::actor;
use crate::util::{at, at_opt, iso, ms_of};

pub const VISITS_LINE: &str = "membership-visits";
pub const VISITS_LOW: &str = "memberships.visits.low";
pub const VISITS_ENDED: &str = "memberships.visits.ended";
pub const VISITS_ENDING: &str = "memberships.visits.ending";
pub const VISITS_DUE: &str = "memberships.visits.due";
pub const EXPIRE_TOOL: &str = "memberships.visits.expire";
const REFUNDED: &str = "Refunded";
const NOT_REFUNDED: &str = "The refund failed";

pub async fn hold_visits(db: &Db, place: &Place, contact_id: &str) -> Result<(), Error> {
    lock_key(db, &["memberships.visits", &place.sub_account_id, contact_id]).await
}

#[derive(Clone, Debug)]
pub struct Grant {
    pub id: String,
    pub contact_id: String,
    pub name: Option<String>,
    pub offer_id: Option<String>,
    pub subscription_id: Option<String>,
    pub order_id: Option<String>,
    pub entitlement_id: Option<String>,
    pub plan_id: Option<String>,
    pub paid_by: Option<String>,
    pub count: Option<i64>,
    pub from: i64,
    pub until: i64,
    pub calendar_ids: Vec<String>,
    pub left: i64,
    stands: i64,
    pub closed: Option<String>,
    pub refunded: bool,
    pub paused: bool,
}

impl Grant {
    fn from_row(row: &Row) -> Self {
        let count = row.i64("visits");
        Self {
            id: row.string("id"),
            contact_id: row.string("contact_id"),
            name: row.str("name"),
            offer_id: row.str("offer_id"),
            subscription_id: row.str("subscription_id"),
            order_id: row.str("order_id"),
            entitlement_id: row.str("entitlement_id"),
            plan_id: row.str("plan_id"),
            paid_by: row.str("paid_by"),
            count,
            from: ms_of(row, "valid_from"),
            until: ms_of(row, "valid_until"),
            calendar_ids: row.value("calendar_ids").as_array().map(|ids| ids.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default(),
            left: row.i64("remaining").unwrap_or(0),
            stands: row.i64("stands").unwrap_or(0),
            closed: row.str("closed"),
            refunded: row.bool("refunded") == Some(true),
            paused: row.bool("paused") == Some(true),
        }
    }

    pub fn open(&self) -> bool {
        !self.paused && self.unused()
    }

    pub fn given(&self) -> bool {
        self.count.is_none() || self.stands > 0
    }

    pub fn unused(&self) -> bool {
        self.closed.is_none() && self.left > 0
    }

    pub fn lasts(&self, at: i64) -> bool {
        self.paused || self.until > at
    }

    pub fn over(&self, units: i64, each: Option<i64>) -> i64 {
        match each {
            _ if units <= 0 => self.left.max(0),
            Some(each) if self.count.is_some() => (self.stands - each * units).clamp(0, self.left.max(0)),
            _ => 0,
        }
    }

    pub fn with_back(&self, many: i64) -> Self {
        Self { left: self.left + many, stands: self.stands + many, ..self.clone() }
    }

    pub fn on(&self, start: i64) -> bool {
        self.from <= start && start < self.until
    }

    pub fn takes(&self, calendar_id: &str, paid_class: bool) -> bool {
        if self.calendar_ids.is_empty() { paid_class } else { self.calendar_ids.iter().any(|id| id == calendar_id) }
    }
}

pub async fn grants_where(db: &Db, place: &Place, clause: &str, value: Param) -> Result<Vec<Grant>, Error> {
    let sql = format!(
        "SELECT g.id, g.contact_id, g.entitlement_id, g.plan_id, g.paid_by, g.visits, g.valid_from, coalesce(m.until, g.valid_until) AS valid_until, to_jsonb(g.calendar_ids) AS calendar_ids, e.ended_reason AS closed, coalesce(e.ended_at IS NULL AND e.surfaces ? 'paused' AND coalesce(m.until, g.valid_until) = max(coalesce(m.until, g.valid_until)) OVER (PARTITION BY g.entitlement_id), false) AS paused, o.name, o.id AS offer_id,
            CASE WHEN e.source = 'purchase' THEN e.surfaces ->> 'subscriptionId' END AS subscription_id,
            coalesce(substring(g.paid_by from '^order:(.+)$'), substring(e.source_ref from '^order:(.+)$')) AS order_id,
            CASE WHEN g.visits IS NULL THEN 1 - coalesce(m.ended, 0) ELSE g.visits + coalesce(m.moved, 0) END::bigint AS remaining, (g.visits + coalesce(m.off, 0))::bigint AS stands, coalesce(m.refunded, false) AS refunded
       FROM membership_visits g
       LEFT JOIN membership_entitlements e ON e.sub_account_id = g.sub_account_id AND e.account_id = g.account_id AND e.id = g.entitlement_id
       LEFT JOIN membership_objects p ON p.sub_account_id = g.sub_account_id AND p.account_id = g.account_id AND p.id = g.plan_id
       LEFT JOIN membership_objects o ON o.sub_account_id = g.sub_account_id AND o.account_id = g.account_id AND o.id = coalesce(e.offer_id, p.parent_id)
       LEFT JOIN LATERAL (
         SELECT sum(v.visits) AS moved, sum(CASE WHEN v.op_key LIKE 'unended:%' THEN v.visits ELSE least(v.visits, 0) END) FILTER (WHERE v.kind IN ('ended', 'adjusted')) AS off, count(*) FILTER (WHERE v.kind = 'ended') - count(*) FILTER (WHERE v.kind = 'adjusted') AS ended,
                (array_agg(v.op_key LIKE 'refunded:%' ORDER BY v.created_at DESC, v.id DESC) FILTER (WHERE v.op_key LIKE 'refunded:%' OR v.op_key LIKE 'unended:%'))[1] AS refunded, (array_agg(v.valid_until ORDER BY v.created_at DESC, v.id DESC) FILTER (WHERE v.kind = 'moved'))[1] AS until
           FROM membership_visits v WHERE v.sub_account_id = g.sub_account_id AND v.account_id = g.account_id AND v.grant_id = g.id AND v.kind <> 'grant') m ON true
      WHERE g.sub_account_id = $1 AND g.account_id = $2 AND g.kind = 'grant' AND {clause}
      ORDER BY g.visits IS NOT NULL, coalesce(m.until, g.valid_until), g.created_at, g.id"
    );
    Ok(rows(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), value]).await?.iter().map(Grant::from_row).collect())
}

pub async fn grants_of(db: &Db, place: &Place, contact_ids: &[String]) -> Result<Vec<Grant>, Error> {
    if contact_ids.is_empty() {
        return Ok(Vec::new());
    }
    grants_where(db, place, "g.contact_id = ANY ($3::uuid[])", Param::array(contact_ids)).await
}

pub struct NewVisits<'a> {
    pub kind: &'a str,
    pub contact_id: &'a str,
    pub grant_id: Option<&'a str>,
    pub visits: Option<i64>,
    pub booking_id: Option<&'a str>,
    pub date: Option<&'a str>,
    pub reason: Option<&'a str>,
    pub key: String,
}

#[derive(Clone, Debug, Default)]
pub struct Terms {
    pub entitlement_id: Option<String>,
    pub plan_id: Option<String>,
    pub paid_by: Option<String>,
    pub from: i64,
    pub until: i64,
    pub calendar_ids: Vec<String>,
}

fn state_of(row: &Row) -> Value {
    json!({
        "contactId": row.string("contact_id"),
        "grantId": row.string("grant_id"),
        "kind": row.string("kind"),
        "visits": row.i64("visits"),
        "bookingId": row.str("booking_id"),
        "date": row.str("occurrence_date"),
        "planId": row.str("plan_id"),
        "until": row.ms("valid_until").map(iso),
        "reason": row.str("reason"),
    })
}

pub async fn write(ctx: &Ctx, db: &Db, place: &Place, new: NewVisits<'_>, terms: Option<&Terms>, log: bool) -> Result<Option<String>, Error> {
    let id = new_id();
    let row = one(
        db,
        "INSERT INTO membership_visits (sub_account_id, account_id, id, contact_id, grant_id, kind, visits, entitlement_id, plan_id, paid_by, valid_from, valid_until, calendar_ids, booking_id, reason, by_principal, op_key, created_at, occurrence_date)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13::uuid[], $14, $15, $16::jsonb, $17, $18, $19::date)
     ON CONFLICT (sub_account_id, account_id, op_key) DO NOTHING
     RETURNING id, contact_id, grant_id, kind, visits, booking_id, to_char(occurrence_date, 'YYYY-MM-DD') AS occurrence_date, plan_id, valid_until, reason",
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(&id),
            text(new.contact_id),
            text(new.grant_id.unwrap_or(&id)),
            text(new.kind),
            Param::from(new.visits),
            Param::from(terms.and_then(|t| t.entitlement_id.clone())),
            Param::from(terms.and_then(|t| t.plan_id.clone())),
            Param::from(terms.and_then(|t| t.paid_by.clone())),
            at_opt(terms.map(|t| t.from)),
            at_opt(terms.map(|t| t.until)),
            terms.map_or(Param::Null, |t| Param::array(&t.calendar_ids)),
            Param::from(new.booking_id.map(str::to_owned)),
            Param::from(new.reason.map(str::to_owned)),
            Param::json(&actor(ctx)),
            text(&new.key),
            at(ctx.now()),
            Param::from(new.date.map(str::to_owned)),
        ],
    )
    .await?;
    let Some(row) = row else { return Ok(None) };
    if log {
        ctx.activity.change(ChangeLine::new(VISITS_LINE, id.clone(), None, Some(json_object(&state_of(&row))), None, 1));
    }
    if let Some(terms) = terms {
        look_at_end(ctx, db, new.contact_id, &id, terms.until, false).await?;
        let zone = place_zone(db, place).await?;
        let ending = start_of_day(add_days(date_of(terms.until, &zone).as_str(), -7).as_str(), &zone) + 9 * 3_600_000;
        if ending - 86_400_000 > ctx.now().max(terms.from) {
            look_at_end(ctx, db, new.contact_id, &id, ending, true).await?;
        }
    }
    Ok(Some(id))
}

async fn look_at_end(ctx: &Ctx, db: &Db, contact_id: &str, grant_id: &str, at: i64, ending: bool) -> Result<(), Error> {
    let key = if ending { "membership-visits-ending" } else { "membership-visits" };
    let mut due = ScheduledEventInput::new(format!("{key}:{grant_id}"), VISITS_DUE, at);
    due.record_kind = Some("contact".to_owned());
    due.record_id = Some(contact_id.to_owned());
    due.data = Some(json_object(&json!({ "grantId": grant_id, "ending": ending })));
    due.now = Some(ctx.now());
    due.tool = Some(EXPIRE_TOOL.to_owned());
    schedule_event(db, &due).await?;
    Ok(())
}

pub async fn move_end(ctx: &Ctx, db: &Db, place: &Place, contact_id: &str, entitlement_id: &str, paid_until: i64) -> Result<(), Error> {
    hold_visits(db, place, contact_id).await?;
    let (_, until) = whole_days(db, place, paid_until, paid_until).await?;
    let grants = grants_where(db, place, "g.entitlement_id = $3", text(entitlement_id)).await?;
    let period = grants.iter().map(|g| g.until).max();
    for g in grants.iter().filter(|g| Some(g.until) == period && g.until != until && g.closed.is_none()) {
        db.query(
            "INSERT INTO membership_visits (sub_account_id, account_id, id, contact_id, grant_id, kind, visits, valid_until, by_principal, op_key, created_at) VALUES ($1, $2, $3, $4, $5, 'moved', 0, $6, $7::jsonb, $8, $9)",
            &[text(&place.sub_account_id), text(&place.account_id), text(new_id()), text(&g.contact_id), text(&g.id), at(until), Param::json(&actor(ctx)), text(format!("moved:{}", new_id())), at(ctx.now())],
        )
        .await?;
        look_at_end(ctx, db, &g.contact_id, &g.id, until, false).await?;
    }
    Ok(())
}

pub async fn grant(ctx: &Ctx, db: &Db, place: &Place, contact_id: &str, count: Option<i64>, terms: &Terms, booking_id: Option<&str>, reason: Option<&str>, key: String) -> Result<Option<String>, Error> {
    write(ctx, db, place, NewVisits { kind: "grant", contact_id, grant_id: None, visits: count, booking_id, date: None, reason, key }, Some(terms), true).await
}

pub async fn end(ctx: &Ctx, db: &Db, place: &Place, grant: &Grant, many: i64, all: bool, event_id: &str) -> Result<bool, Error> {
    let visits = if grant.count.is_none() { 0 } else { -many };
    let new = NewVisits { kind: "ended", contact_id: &grant.contact_id, grant_id: Some(&grant.id), visits: Some(visits), booking_id: None, date: None, reason: Some(REFUNDED), key: format!("{}:{}:{event_id}", if all { "refunded" } else { "ended" }, grant.id) };
    Ok(write(ctx, db, place, new, None, true).await?.is_some())
}

pub async fn unend(ctx: &Ctx, db: &Db, place: &Place, grant: &Grant, many: i64, event_id: &str) -> Result<bool, Error> {
    let visits = if grant.count.is_none() { 0 } else { many };
    let new = NewVisits { kind: "adjusted", contact_id: &grant.contact_id, grant_id: Some(&grant.id), visits: Some(visits), booking_id: None, date: None, reason: Some(NOT_REFUNDED), key: format!("unended:{}:{event_id}", grant.id) };
    Ok(write(ctx, db, place, new, None, true).await?.is_some())
}

pub async fn lost_to_refunds(db: &Db, place: &Place, grants: &[Grant]) -> Result<Vec<(Grant, i64)>, Error> {
    let ids: Vec<String> = grants.iter().map(|g| g.id.clone()).collect();
    let found = rows(
        db,
        "SELECT v.grant_id, CASE WHEN g.visits IS NULL THEN count(*) FILTER (WHERE v.kind = 'ended') - count(*) FILTER (WHERE v.kind = 'adjusted') ELSE -sum(v.visits) END::bigint AS lost
       FROM membership_visits v JOIN membership_visits g ON g.sub_account_id = v.sub_account_id AND g.account_id = v.account_id AND g.id = v.grant_id
      WHERE v.sub_account_id = $1 AND v.account_id = $2 AND v.grant_id = ANY ($3::uuid[]) AND v.kind IN ('ended', 'adjusted')
        AND EXISTS (SELECT 1 FROM membership_visits r WHERE r.sub_account_id = v.sub_account_id AND r.account_id = v.account_id AND r.grant_id = v.grant_id
                       AND ((r.kind = 'ended' AND r.reason = $4) OR r.op_key LIKE 'unended:%') AND (r.id = v.id OR v.op_key LIKE 'undo:' || r.id || ':%'))
      GROUP BY v.grant_id, g.visits",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(&ids), text(REFUNDED)],
    )
    .await?;
    let lost: BTreeMap<String, i64> = found.iter().map(|r| (r.string("grant_id"), r.i64("lost").unwrap_or(0))).collect();
    Ok(grants.iter().map(|g| (g.clone(), lost.get(&g.id).copied().unwrap_or(0))).collect())
}

pub async fn whole_days(db: &Db, place: &Place, from: i64, until: i64) -> Result<(i64, i64), Error> {
    let zone = place_zone(db, place).await?;
    Ok((start_of_day(date_of(from, &zone).as_str(), &zone), start_of_day(add_days(date_of(until, &zone).as_str(), 1).as_str(), &zone)))
}

pub async fn lasting(db: &Db, place: &Place, from: i64, valid_for: &Value) -> Result<(i64, i64), Error> {
    let zone = place_zone(db, place).await?;
    let day = date_of(from, &zone);
    let every = valid_for["every"].as_i64().unwrap_or(1);
    let last = match valid_for["interval"].as_str() {
        Some("day") => add_days(day.as_str(), every - 1),
        Some("week") => add_days(day.as_str(), every * 7 - 1),
        Some("year") => add_months(day.as_str(), every * 12),
        _ => add_months(day.as_str(), every),
    };
    Ok((start_of_day(day.as_str(), &zone), start_of_day(add_days(last.as_str(), 1).as_str(), &zone)))
}

pub async fn booked_with(db: &Db, place: &Place, entitlement_ids: &[String]) -> Result<Vec<String>, Error> {
    if entitlement_ids.is_empty() {
        return Ok(Vec::new());
    }
    let found = rows(
        db,
        "SELECT v.booking_id FROM membership_visits g JOIN membership_visits v ON v.sub_account_id = g.sub_account_id AND v.account_id = g.account_id AND v.grant_id = g.id
      WHERE g.sub_account_id = $1 AND g.account_id = $2 AND g.entitlement_id = ANY ($3::uuid[]) AND v.kind IN ('used', 'back') GROUP BY v.booking_id HAVING sum(v.visits) <> 0",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(entitlement_ids)],
    )
    .await?;
    Ok(found.iter().map(|r| r.string("booking_id")).collect())
}

pub async fn held_by(db: &Db, place: &Place, booking_id: &str, date: Option<&str>) -> Result<BTreeMap<String, i64>, Error> {
    let found = rows(
        db,
        "SELECT grant_id, -sum(visits)::bigint AS held FROM membership_visits WHERE sub_account_id = $1 AND account_id = $2 AND booking_id = $3 AND occurrence_date IS NOT DISTINCT FROM $4::date AND kind IN ('used', 'back') GROUP BY grant_id HAVING sum(visits) <> 0",
        &[text(&place.sub_account_id), text(&place.account_id), text(booking_id), Param::from(date.map(str::to_owned))],
    )
    .await?;
    Ok(found.iter().map(|r| (r.string("grant_id"), r.i64("held").unwrap_or(0))).collect())
}

pub async fn counted_by_date(db: &Db, place: &Place, booking_id: &str) -> Result<Value, Error> {
    let found = rows(
        db,
        "SELECT to_char(v.occurrence_date, 'YYYY-MM-DD') AS date, -sum(v.visits)::bigint AS held
       FROM membership_visits v JOIN membership_visits g ON g.sub_account_id = v.sub_account_id AND g.account_id = v.account_id AND g.id = v.grant_id
      WHERE v.sub_account_id = $1 AND v.account_id = $2 AND v.booking_id = $3 AND v.occurrence_date IS NOT NULL AND v.kind IN ('used', 'back') AND g.visits IS NOT NULL GROUP BY 1",
        &[text(&place.sub_account_id), text(&place.account_id), text(booking_id)],
    )
    .await?;
    Ok(found.iter().map(|r| (r.string("date"), json!(r.i64("held").unwrap_or(0)))).collect::<serde_json::Map<_, _>>().into())
}

pub async fn next_key(db: &Db, place: &Place, booking_id: &str) -> Result<String, Error> {
    let found = one(db, "SELECT count(*)::bigint AS n FROM membership_visits WHERE sub_account_id = $1 AND account_id = $2 AND booking_id = $3", &[text(&place.sub_account_id), text(&place.account_id), text(booking_id)]).await?;
    Ok(format!("booking:{booking_id}:{}", found.and_then(|r| r.i64("n")).unwrap_or(0)))
}

pub fn picked(grants: &[Grant], calendar_id: &str, paid_class: bool, start: i64, seats: i64, again: bool) -> Option<Vec<(Grant, i64)>> {
    let mut need = seats;
    let mut free = !again;
    let mut out = Vec::new();
    for g in grants.iter().filter(|g| g.open() && g.on(start) && g.takes(calendar_id, paid_class)) {
        let n = if g.count.is_some() { g.left.min(need) } else { i64::from(free && need > 0) };
        if n > 0 {
            free = free && g.count.is_some();
            need -= n;
            out.push((g.clone(), n));
        }
    }
    (need == 0).then_some(out)
}

pub fn pays_for(mut grants: Vec<Grant>, calendar_id: &str, paid_class: bool, starts: &[i64], seats: i64) -> Vec<bool> {
    let mut out = Vec::new();
    for start in starts {
        let from = picked(&grants, calendar_id, paid_class, *start, seats, false);
        for (used, n) in from.iter().flatten().filter(|(g, _)| g.count.is_some()) {
            for g in grants.iter_mut().filter(|g| g.id == used.id) {
                g.left -= n;
            }
        }
        out.push(from.is_some());
    }
    out
}

pub struct VisitsUndo;

struct Line {
    kind: String,
    grant_id: String,
    contact_id: String,
    visits: Option<i64>,
    booking_id: Option<String>,
    date: Option<String>,
    undone: i64,
}

async fn line_of(db: &Db, place: &Place, id: &str) -> Result<Option<Line>, Error> {
    let row = one(
        db,
        "SELECT v.kind, v.grant_id, g.contact_id, v.visits, v.booking_id, to_char(v.occurrence_date, 'YYYY-MM-DD') AS occurrence_date,
            (SELECT count(*) FROM membership_visits u WHERE u.sub_account_id = v.sub_account_id AND u.account_id = v.account_id AND u.grant_id = v.grant_id AND u.op_key LIKE 'undo:' || v.id || ':%')::bigint AS undone
       FROM membership_visits v JOIN membership_visits g ON g.sub_account_id = v.sub_account_id AND g.account_id = v.account_id AND g.id = v.grant_id
      WHERE v.sub_account_id = $1 AND v.account_id = $2 AND v.id = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(id)],
    )
    .await?;
    Ok(row.map(|r| Line {
        kind: r.string("kind"),
        grant_id: r.string("grant_id"),
        contact_id: r.string("contact_id"),
        visits: r.i64("visits"),
        booking_id: r.str("booking_id"),
        date: r.str("occurrence_date"),
        undone: r.i64("undone").unwrap_or(0),
    }))
}

const SPENT: &str = "Those visits were used or ended since. Nothing was undone.";

#[async_trait]
impl RecordUndoTarget for VisitsUndo {
    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        let Some(line) = line_of(db, place, id).await? else { return Ok(None) };
        hold_visits(db, place, &line.contact_id).await?;
        Ok(line_of(db, place, id).await?.map(|l| l.undone + 1))
    }

    fn goes_with(&self, after: &Value) -> Option<String> {
        after["bookingId"].as_str().map(str::to_owned)
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, state: &Value, was: Option<&Value>, ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let line = line_of(db, place, id).await?.ok_or_else(not_found)?;
        let grant = grants_where(db, place, "g.id = $3", text(&line.grant_id)).await?.into_iter().next().ok_or_else(not_found)?;
        let back = state.is_null() || state["undone"] == true;
        let sign = if back { -1 } else { 1 };
        let (kind, visits) = match (line.kind.as_str(), back) {
            ("grant", true) => {
                if grant.entitlement_id.is_none() && grant.count.is_some_and(|count| grant.left < count) {
                    return Err(invalid("entryId", SPENT).into());
                }
                ("ended", if grant.count.is_none() { 0 } else { -grant.left.max(0) })
            }
            ("grant", false) => {
                let ended = one(
                    db,
                    "SELECT visits FROM membership_visits WHERE sub_account_id = $1 AND account_id = $2 AND op_key = $3",
                    &[text(&place.sub_account_id), text(&place.account_id), text(format!("undo:{id}:{}", line.undone))],
                )
                .await?;
                ("adjusted", -ended.and_then(|r| r.i64("visits")).unwrap_or(0))
            }
            ("used", true) => ("back", -line.visits.unwrap_or(0)),
            ("back", true) => ("used", -line.visits.unwrap_or(0)),
            ("ended", true) => ("adjusted", -line.visits.unwrap_or(0)),
            (kind, _) => (kind, sign * line.visits.unwrap_or(0)),
        };
        if grant.count.is_some() && kind != "ended" && grant.left + visits < 0 {
            return Err(invalid("entryId", SPENT).into());
        }
        let (now, by) = match ctx {
            Some(ctx) => (ctx.now(), actor(ctx)),
            None => (database_now(db).await?, Value::Null),
        };
        db.query(
            "INSERT INTO membership_visits (sub_account_id, account_id, id, contact_id, grant_id, kind, visits, booking_id, by_principal, op_key, created_at, occurrence_date) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9::jsonb, $10, $11, $12::date)",
            &[
                text(&place.sub_account_id),
                text(&place.account_id),
                text(new_id()),
                text(&line.contact_id),
                text(&line.grant_id),
                text(kind),
                Param::from(visits),
                Param::from(line.booking_id.clone().filter(|_| line.kind != "grant")),
                if by.is_null() { Param::Null } else { Param::json(&by) },
                text(format!("undo:{id}:{}", line.undone + 1)),
                at(now),
                Param::from(line.date.clone()),
            ],
        )
        .await?;
        let mut after = json_object(was.unwrap_or(&Value::Null));
        after.insert("undone".to_owned(), json!(back));
        Ok(Restored { version: line.undone + 2, put: Some(Put { before: was.map(json_object), after: Some(after) }), ..Restored::default() })
    }
}
