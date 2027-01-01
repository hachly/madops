// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, BTreeSet};

use async_trait::async_trait;
use madops_base::context::{ChangeLine, Ctx};
use madops_base::db::{Db, Param, Row, database_now};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::record::state::Restored;
use madops_base::record::{Place, RecordUndoTarget, find_records, hold_records, json_object, not_found, one, rows, text};
use madops_base::tenant::PrincipalKind;
use madops_base::z;
use madops_base::z::Schema;
use serde_json::{Value, json};

use crate::members::{is_member, member_row};
use crate::util::{at, at_opt, big, iso, iso_value, ms_of};

pub const ENTITLEMENT_LINE: &str = "membership-entitlement";

pub const ITEM_KINDS: [&str; 6] = ["course", "community", "channel", "page", "event", "file"];

pub fn item() -> Schema {
    z::object([("kind", z::enumeration(&ITEM_KINDS)), ("id", z::uuid())])
}

pub const SOURCES: [&str; 7] = ["hand", "purchase", "workflow", "import", "store", "level", "app"];

#[derive(Clone, Debug, PartialEq)]
pub struct OfferItem {
    pub kind: String,
    pub id: String,
}

impl OfferItem {
    pub fn of(value: &Value) -> Option<Self> {
        Some(Self { kind: value.get("kind")?.as_str()?.to_owned(), id: value.get("id")?.as_str()?.to_owned() })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct EntitlementRow {
    pub id: String,
    pub contact_id: String,
    pub offer_id: Option<String>,
    pub item_kind: Option<String>,
    pub item_id: Option<String>,
    pub source: String,
    pub source_ref: Option<String>,
    pub plan_id: Option<String>,
    pub granted_by: Value,
    pub starts_at: i64,
    pub ends_at: Option<i64>,
    pub ended_at: Option<i64>,
    pub ended_reason: Option<String>,
    pub surfaces: Value,
    pub version: i64,
    pub created_at: i64,
}

impl EntitlementRow {
    pub fn subscription_id(&self) -> Option<&str> {
        self.surfaces.get("subscriptionId").and_then(Value::as_str).filter(|_| self.source == "purchase")
    }

    pub fn paused(&self) -> Option<&Value> {
        self.surfaces.get("paused").filter(|p| p.is_object())
    }

    pub fn from_row(row: &Row) -> Self {
        let surfaces = row.value("surfaces");
        let mut held = Self {
            id: row.string("id"),
            contact_id: row.string("contact_id"),
            offer_id: row.str("offer_id"),
            item_kind: row.str("item_kind"),
            item_id: row.str("item_id"),
            source: row.string("source"),
            source_ref: row.str("source_ref"),
            plan_id: row.str("plan_id"),
            granted_by: row.value("granted_by"),
            starts_at: ms_of(row, "starts_at"),
            ends_at: row.ms("ends_at"),
            ended_at: row.ms("ended_at"),
            ended_reason: row.str("ended_reason"),
            surfaces: if surfaces.is_object() { surfaces } else { json!({}) },
            version: big(row, "version"),
            created_at: ms_of(row, "created_at"),
        };
        if held.subscription_id().is_some() && !paid_through(&held) {
            held.ends_at = None;
        }
        held
    }
}

const COLUMNS: &str = "e.id, e.contact_id, e.offer_id, e.item_kind, e.item_id, e.source, e.source_ref, e.plan_id, e.granted_by, e.starts_at, e.ends_at, e.ended_at, e.ended_reason, e.surfaces, e.version, e.created_at";

macro_rules! held_now {
    () => {
        "e.ended_at IS NULL AND e.starts_at <= $1::timestamptz AND (e.ends_at IS NULL OR e.ends_at > $1::timestamptz) AND (o.deleted_at IS NULL OR e.ends_at = (e.surfaces ->> 'paidUntil')::timestamptz)"
    };
}
pub(crate) use held_now;

pub fn held_at(e: &EntitlementRow, at_ms: i64) -> bool {
    e.ended_at.is_none() && e.starts_at <= at_ms && e.ends_at.is_none_or(|end| end > at_ms)
}

pub fn opens_at(e: &EntitlementRow, at_ms: i64) -> bool {
    held_at(e, at_ms) && e.paused().is_none()
}

pub fn entitlement_status(e: &EntitlementRow, at_ms: i64) -> String {
    if let Some(reason) = &e.ended_reason {
        return reason.clone();
    }
    if e.ends_at.is_some_and(|end| end <= at_ms) {
        return "expired".to_owned();
    }
    if e.starts_at > at_ms {
        return "scheduled".to_owned();
    }
    if e.paused().is_some() {
        return "paused".to_owned();
    }
    "active".to_owned()
}

pub async fn entitlement_by_id(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<EntitlementRow>, Error> {
    let sql = format!("SELECT {COLUMNS} FROM membership_entitlements e WHERE e.sub_account_id = $1 AND e.account_id = $2 AND e.id = $3 {}", if lock { "FOR UPDATE" } else { "" });
    Ok(one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(id)]).await?.map(|r| EntitlementRow::from_row(&r)))
}

pub async fn unended_item(db: &Db, place: &Place, contact_id: &str, item_id: &str) -> Result<Option<EntitlementRow>, Error> {
    let sql = format!("SELECT {COLUMNS} FROM membership_entitlements e WHERE e.sub_account_id = $1 AND e.account_id = $2 AND e.contact_id = $3 AND e.item_id = $4 AND e.ended_at IS NULL");
    Ok(one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(contact_id), text(item_id)]).await?.map(|r| EntitlementRow::from_row(&r)))
}

#[derive(Clone, Debug, Default)]
pub struct EntitlementFilter {
    pub contact_ids: Option<Vec<String>>,
    pub offer_id: Option<String>,
    pub source_ref: Option<String>,
    pub subscription_id: Option<String>,
    pub unended_only: bool,
}

pub async fn entitlements_of(db: &Db, place: &Place, filter: &EntitlementFilter) -> Result<Vec<EntitlementRow>, Error> {
    let mut values: Vec<Param> = vec![text(&place.sub_account_id), text(&place.account_id)];
    let mut clauses: Vec<String> = Vec::new();
    if let Some(source_ref) = &filter.source_ref {
        values.push(text(source_ref));
        clauses.push(format!("e.source_ref = ${}", values.len()));
    }
    if let Some(subscription) = &filter.subscription_id {
        values.push(text(subscription));
        clauses.push(format!("e.surfaces ->> 'subscriptionId' = ${}", values.len()));
    }
    if let Some(contacts) = &filter.contact_ids {
        values.push(Param::array(contacts));
        clauses.push(format!("e.contact_id = ANY (${}::uuid[])", values.len()));
    }
    if let Some(offer) = &filter.offer_id {
        values.push(text(offer));
        clauses.push(format!("e.offer_id = ${}", values.len()));
    }
    if filter.unended_only {
        clauses.push("e.ended_at IS NULL".to_owned());
    }
    let sql = format!(
        "SELECT {COLUMNS} FROM membership_entitlements e WHERE e.sub_account_id = $1 AND e.account_id = $2 {} ORDER BY e.created_at DESC, e.id",
        clauses.iter().map(|w| format!("AND {w}")).collect::<Vec<_>>().join(" ")
    );
    Ok(rows(db, &sql, &values).await?.iter().map(EntitlementRow::from_row).collect())
}

#[derive(Clone, Debug)]
pub struct NewEntitlement {
    pub contact_id: String,
    pub offer_id: Option<String>,
    pub item: Option<OfferItem>,
    pub source: String,
    pub source_ref: Option<String>,
    pub plan_id: Option<String>,
    pub granted_by: Value,
    pub starts_at: i64,
    pub ends_at: Option<i64>,
    pub surfaces: Option<Value>,
}

pub async fn insert_entitlement(db: &Db, place: &Place, at_ms: i64, e: NewEntitlement) -> Result<EntitlementRow, Error> {
    let sql = format!(
        "INSERT INTO membership_entitlements AS e (sub_account_id, account_id, id, contact_id, offer_id, item_kind, item_id, source, source_ref, plan_id, granted_by, starts_at, ends_at, surfaces, created_at)\n     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11::jsonb, $12, $13, $14::jsonb, $15) RETURNING {COLUMNS}"
    );
    let granted_by = if e.granted_by.is_null() { json!({}) } else { e.granted_by.clone() };
    let row = one(
        db,
        &sql,
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(new_id()),
            text(&e.contact_id),
            Param::from(e.offer_id.clone()),
            Param::from(e.item.as_ref().map(|i| i.kind.clone())),
            Param::from(e.item.as_ref().map(|i| i.id.clone())),
            text(&e.source),
            Param::from(e.source_ref.clone()),
            Param::from(e.plan_id.clone()),
            Param::json(&granted_by),
            at(e.starts_at),
            at_opt(e.ends_at),
            Param::json(&e.surfaces.clone().unwrap_or_else(|| json!({}))),
            at(at_ms),
        ],
    )
    .await?;
    row.map(|r| EntitlementRow::from_row(&r)).ok_or_else(|| Error::other("a new entitlement came back empty"))
}

pub async fn end_entitlement(db: &Db, place: &Place, id: &str, at_ms: i64, reason: &str) -> Result<Option<EntitlementRow>, Error> {
    let sql = format!(
        "UPDATE membership_entitlements e SET ended_at = $4, ended_reason = $5, version = e.version + 1\n      WHERE e.sub_account_id = $1 AND e.account_id = $2 AND e.id = $3 AND e.ended_at IS NULL RETURNING {COLUMNS}"
    );
    Ok(one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(id), at(at_ms), text(reason)]).await?.map(|r| EntitlementRow::from_row(&r)))
}

pub async fn reopen_refunded(db: &Db, place: &Place, id: &str) -> Result<Option<EntitlementRow>, Error> {
    let sql = format!(
        "UPDATE membership_entitlements e SET ended_at = NULL, ended_reason = NULL, version = e.version + 1\n      WHERE e.sub_account_id = $1 AND e.account_id = $2 AND e.id = $3 AND e.ended_reason = 'refunded' RETURNING {COLUMNS}"
    );
    Ok(one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(id)]).await?.map(|r| EntitlementRow::from_row(&r)))
}

pub async fn keep_paid_until(db: &Db, place: &Place, id: &str, until: i64) -> Result<EntitlementRow, Error> {
    let sql = format!(
        "UPDATE membership_entitlements e SET ends_at = $4, surfaces = e.surfaces || jsonb_build_object('paidUntil', $5::text), version = e.version + 1\n      WHERE e.sub_account_id = $1 AND e.account_id = $2 AND e.id = $3 RETURNING {COLUMNS}"
    );
    let row = one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(id), at(until), text(iso(until))]).await?;
    row.map(|r| EntitlementRow::from_row(&r)).ok_or_else(|| not_found().into())
}

pub async fn pay_by(db: &Db, place: &Place, id: &str, subscription_id: &str) -> Result<EntitlementRow, Error> {
    let sql = format!(
        "UPDATE membership_entitlements e SET surfaces = e.surfaces || jsonb_build_object('subscriptionId', $4::text), version = e.version + 1\n      WHERE e.sub_account_id = $1 AND e.account_id = $2 AND e.id = $3 RETURNING {COLUMNS}"
    );
    let row = one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(id), text(subscription_id)]).await?;
    row.map(|r| EntitlementRow::from_row(&r)).ok_or_else(|| not_found().into())
}

pub async fn keep_visit_terms(db: &Db, place: &Place, id: &str, visits: &Value) -> Result<EntitlementRow, Error> {
    let sql = format!(
        "UPDATE membership_entitlements e SET surfaces = e.surfaces || jsonb_build_object('visits', $4::jsonb), version = e.version + 1\n      WHERE e.sub_account_id = $1 AND e.account_id = $2 AND e.id = $3 RETURNING {COLUMNS}"
    );
    let row = one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(id), Param::json(visits)]).await?;
    row.map(|r| EntitlementRow::from_row(&r)).ok_or_else(|| not_found().into())
}

pub async fn pause_entitlement(db: &Db, place: &Place, id: &str, paused: Option<&Value>) -> Result<EntitlementRow, Error> {
    let sql = format!(
        "UPDATE membership_entitlements e SET surfaces = (e.surfaces - 'paused') || $4::jsonb, starts_at = e.starts_at, version = e.version + 1\n      WHERE e.sub_account_id = $1 AND e.account_id = $2 AND e.id = $3 RETURNING {COLUMNS}"
    );
    let set = paused.map_or_else(|| json!({}), |paused| json!({ "paused": paused }));
    let row = one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(id), Param::json(&set)]).await?;
    row.map(|r| EntitlementRow::from_row(&r)).ok_or_else(|| not_found().into())
}

pub fn paid_through(e: &EntitlementRow) -> bool {
    match e.ends_at {
        Some(end) => e.surfaces.get("paidUntil").and_then(Value::as_str) == Some(iso(end).as_str()),
        None => false,
    }
}

fn entitlement_state(e: &EntitlementRow) -> Value {
    json!({
        "contactId": e.contact_id,
        "offerId": e.offer_id,
        "itemKind": e.item_kind,
        "itemId": e.item_id,
        "source": e.source,
        "sourceRef": e.source_ref,
        "planId": e.plan_id,
        "grantedBy": e.granted_by,
        "startsAt": iso(e.starts_at),
        "endsAt": iso_value(e.ends_at),
        "endedAt": iso_value(e.ended_at),
        "endedReason": e.ended_reason,
        "subscriptionId": e.subscription_id(),
        "paused": e.paused(),
    })
}

pub fn log_entitlement(ctx: &Ctx, before: Option<&EntitlementRow>, after: &EntitlementRow) {
    ctx.activity.change(ChangeLine::new(
        ENTITLEMENT_LINE,
        after.id.clone(),
        before.map(|b| json_object(&entitlement_state(b))),
        Some(json_object(&entitlement_state(after))),
        before.map(|b| b.version),
        after.version,
    ));
}

pub struct EntitlementUndo;

#[async_trait]
impl RecordUndoTarget for EntitlementUndo {
    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        let row = one(db, "SELECT version FROM membership_entitlements WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", &[text(&place.sub_account_id), text(&place.account_id), text(id)]).await?;
        Ok(row.map(|r| big(&r, "version")))
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let current = entitlement_by_id(db, place, id, false).await?.ok_or_else(not_found)?;
        let ended_at: Option<Param> = if state.is_null() {
            Some(match current.ended_at {
                Some(e) => at(e),
                None => at(database_now(db).await?),
            })
        } else {
            match state.get("endedAt") {
                Some(Value::String(s)) if !s.is_empty() => Some(text(s)),
                _ => None,
            }
        };
        let reason = if state.is_null() { Some(current.ended_reason.clone().unwrap_or_else(|| "revoked".to_owned())) } else { state.get("endedReason").and_then(Value::as_str).map(str::to_owned) };
        if let (None, Some(item)) = (&ended_at, &current.item_id)
            && unended_item(db, place, &current.contact_id, item).await?.is_some_and(|o| o.id != id)
        {
            return Err(not_found().into());
        }
        let ends_at = if state.is_null() {
            at_opt(current.ends_at)
        } else {
            match state.get("endsAt") {
                Some(Value::String(s)) if !s.is_empty() => text(s),
                _ => Param::Null,
            }
        };
        let ended_reason = if ended_at.is_none() { Param::Null } else { Param::from(reason) };
        let row = one(
            db,
            "UPDATE membership_entitlements SET ended_at = $4, ended_reason = $5, ends_at = $6, version = version + 1\n        WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version",
            &[text(&place.sub_account_id), text(&place.account_id), text(id), ended_at.unwrap_or(Param::Null), ended_reason, ends_at],
        )
        .await?
        .ok_or_else(not_found)?;
        Ok(Restored { version: big(&row, "version"), ..Restored::default() })
    }
}

pub fn offer_items(data: &Value) -> Vec<OfferItem> {
    data.get("items").and_then(Value::as_array).map(|items| items.iter().filter_map(OfferItem::of).collect()).unwrap_or_default()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Opened {
    pub offers: BTreeSet<String>,
    pub paused: BTreeMap<String, Value>,
    pub items: BTreeMap<String, BTreeSet<String>>,
    pub since: BTreeMap<String, i64>,
}

pub fn opens(opened: &Opened, kind: &str, id: &str) -> bool {
    opened.items.get(kind).is_some_and(|set| set.contains(id))
}

pub async fn opened_for(db: &Db, place: &Place, contact_id: &str, at_ms: i64) -> Result<Opened, Error> {
    Ok(opened_for_each(db, place, &[contact_id.to_owned()], at_ms).await?.remove(contact_id).unwrap_or_default())
}

pub async fn opened_for_each(db: &Db, place: &Place, contact_ids: &[String], at_ms: i64) -> Result<BTreeMap<String, Opened>, Error> {
    let mut out: BTreeMap<String, Opened> = contact_ids.iter().map(|id| (id.clone(), Opened::default())).collect();
    if contact_ids.is_empty() {
        return Ok(out);
    }
    let live: Vec<EntitlementRow> =
        entitlements_of(db, place, &EntitlementFilter { contact_ids: Some(contact_ids.to_vec()), unended_only: true, ..EntitlementFilter::default() }).await?.into_iter().filter(|e| held_at(e, at_ms)).collect();
    let offer_ids = crate::util::unique(&live.iter().filter_map(|e| e.offer_id.clone()).collect::<Vec<_>>());
    let offers = if offer_ids.is_empty() {
        Vec::new()
    } else {
        rows(
            db,
            "SELECT id, data, deleted_at IS NOT NULL AS trashed FROM membership_objects WHERE sub_account_id = $1 AND account_id = $2 AND kind = 'offer' AND id = ANY ($3::uuid[])",
            &[text(&place.sub_account_id), text(&place.account_id), Param::array(&offer_ids)],
        )
        .await?
    };
    let by_id: BTreeMap<String, (Value, bool)> = offers.iter().map(|o| (o.string("id"), (o.value("data"), o.bool("trashed").unwrap_or(false)))).collect();
    for e in &live {
        let Some(opened) = out.get_mut(&e.contact_id) else { continue };
        let from = e.starts_at;
        let mut add = |item: &OfferItem| {
            opened.items.entry(item.kind.clone()).or_default().insert(item.id.clone());
            let was = opened.since.get(&item.id).copied();
            if was.is_none_or(|w| from < w) {
                opened.since.insert(item.id.clone(), from);
            }
        };
        if let Some(offer_id) = &e.offer_id {
            let Some((data, trashed)) = by_id.get(offer_id) else { continue };
            if *trashed && !paid_through(e) {
                continue;
            }
            if let Some(paused) = e.paused() {
                opened.paused.insert(offer_id.clone(), paused["until"].clone());
                continue;
            }
            opened.offers.insert(offer_id.clone());
            for item in offer_items(data) {
                add(&item);
            }
        } else if let (Some(kind), Some(id)) = (&e.item_kind, &e.item_id) {
            add(&OfferItem { kind: kind.clone(), id: id.clone() });
        }
    }
    for opened in out.values_mut() {
        opened.paused.retain(|offer, _| !opened.offers.contains(offer));
    }
    Ok(out)
}

pub async fn member_here(ctx: &Ctx, db: &Db, place: &Place) -> Result<String, Error> {
    if ctx.tenant.principal.kind != PrincipalKind::Member {
        return Err(not_found().into());
    }
    let id = ctx.tenant.principal.id.clone();
    let found = find_records(db, place, std::slice::from_ref(&id), false).await?;
    match found.get(&id) {
        Some(record) if record.kind == "contact" && record.deleted_at.is_none() => {}
        _ => return Err(not_found().into()),
    }
    let row = member_row(db, place, &id, false).await?;
    if row.is_some() && !is_member(row.as_ref()) {
        return Err(not_found().into());
    }
    Ok(id)
}

pub async fn held_member_here(ctx: &Ctx, db: &Db, place: &Place, others: &[String]) -> Result<String, Error> {
    if ctx.tenant.principal.kind != PrincipalKind::Member {
        return Err(not_found().into());
    }
    let mut ids = vec![ctx.tenant.principal.id.clone()];
    ids.extend(others.iter().cloned());
    hold_records(db, place, &ids).await?;
    member_here(ctx, db, place).await
}
