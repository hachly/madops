// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;

use madops_base::context::Ctx;
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::js::date_parse;
use madops_base::record::{Place, find_records, hold_records, invalid, lock_records, not_found, principal_ref};
use madops_base::record::hooks::seen_ids;
use madops_base::shared::js;
use madops_base::tenant::PrincipalKind;
use madops_base::z;
use madops_base::z::Schema;
use serde_json::{Value, json};

pub use madops_base::record::schemas::ID;

use crate::util::unique;

pub fn instant() -> Schema {
    z::bounded_offset_instant()
}

pub fn currency() -> Schema {
    z::string().regex("^[A-Z]{3}$", None)
}

pub fn money() -> Schema {
    z::object([("amountMicros", z::big_whole_number_in(Some(0.0), None)), ("currency", currency())])
}

pub fn browser_time_zone() -> Schema {
    z::string().max(64).refine(|v: &Value| v.as_str().is_some_and(madops_base::shared::wall_clock::is_time_zone), "a named IANA time zone, such as Europe/Paris")
}

pub fn recurring() -> Schema {
    z::object([
        ("interval", z::enumeration(&["day", "week", "month", "year"])),
        ("every", z::whole_number_in(Some(1.0), Some(36.0)).default(1)),
        ("payments", z::whole_number_in(Some(2.0), Some(120.0)).optional().describe("For a payment plan: how many payments it takes in all, the first one included. It ends by itself after the last, and what it opened stays open as the Offer says. Left out, it renews until cancelled.")),
    ])
}

pub const MEMBER: [PrincipalKind; 1] = [PrincipalKind::Member];

pub fn actor(ctx: &Ctx) -> Value {
    let reference = principal_ref(&ctx.tenant);
    match &ctx.tenant.principal.on_behalf_of {
        Some(behalf) => {
            let mut out = reference;
            out["onBehalfOf"] = json!(behalf);
            out
        }
        None => reference,
    }
}

pub fn instant_of(value: Option<&str>, path: &str) -> Result<Option<i64>, Error> {
    let Some(value) = value else { return Ok(None) };
    match date_parse(value) {
        Some(at) => Ok(Some(at)),
        None => Err(invalid(path, format!("{value} is not a date and time.")).into()),
    }
}

pub fn name_of(value: &str, path: &str) -> Result<String, Error> {
    let name = js::trim(value);
    if name.is_empty() {
        return Err(invalid(path, "The name needs text; it cannot be empty or only spaces.").into());
    }
    Ok(name.to_owned())
}

pub async fn visible_contacts(ctx: &Ctx, db: &Db, place: &Place, ids: &[String]) -> Result<BTreeSet<String>, Error> {
    if ids.is_empty() {
        return Ok(BTreeSet::new());
    }
    let found = find_records(db, place, &unique(ids), false).await?;
    let live: Vec<_> = found.values().filter(|r| r.kind == "contact" && r.deleted_at.is_none()).cloned().collect();
    if ctx.tenant.principal.kind == PrincipalKind::Member {
        return Ok(live.iter().map(|r| r.id.clone()).collect());
    }
    Ok(seen_ids(ctx, place, &live).await?.into_iter().collect())
}

pub async fn held_contacts(ctx: &Ctx, db: &Db, place: &Place, ids: &[String]) -> Result<Vec<String>, Error> {
    hold_records(db, place, &unique(ids)).await?;
    require_contacts(ctx, db, place, ids).await
}

pub async fn locked_contacts(ctx: &Ctx, db: &Db, place: &Place, ids: &[String]) -> Result<Vec<String>, Error> {
    lock_records(db, place, &unique(ids)).await?;
    require_contacts(ctx, db, place, ids).await
}

pub async fn require_contacts(ctx: &Ctx, db: &Db, place: &Place, ids: &[String]) -> Result<Vec<String>, Error> {
    let wanted = unique(ids);
    let seen = visible_contacts(ctx, db, place, &wanted).await?;
    for id in &wanted {
        if !seen.contains(id) {
            return Err(not_found().into());
        }
    }
    Ok(wanted)
}
