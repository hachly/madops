// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use madops_base::context::Ctx;
use madops_base::db::Db;
use madops_base::error::{Error, ToolError};
use madops_base::record::{Place, invalid, one, place_of, reads_contacts, text};
use madops_base::seams::declared::brands::require_brands;
use madops_base::tenant::PrincipalKind;
use serde_json::Value;

use crate::booking::{BookingView, sees_amounts};
use crate::store::{Find, Obj, find_by_slug, find_object, kinds};
use crate::time::{local_of, resolve_local};

pub fn is_visitor(ctx: &Ctx) -> bool {
    ctx.tenant.principal.kind == PrincipalKind::Visitor
}

pub fn visitor_answer(ctx: &Ctx, answer: Value) -> Value {
    if !is_visitor(ctx) || !ctx.via.is_empty() {
        return answer;
    }
    let Value::Object(mut out) = answer else { return answer };
    out.insert("contactId".into(), Value::Null);
    if let Some(Value::Array(visit)) = out.get_mut("visit") {
        for b in visit.iter_mut() {
            if let Value::Object(map) = b {
                map.insert("contactId".into(), Value::Null);
            }
        }
    }
    Value::Object(out)
}

pub fn self_service(ctx: &Ctx) -> bool {
    matches!(ctx.tenant.principal.kind, PrincipalKind::Visitor | PrincipalKind::Member)
}

pub fn open_slots_only(ctx: &Ctx) -> bool {
    self_service(ctx) || ctx.tenant.principal.kind == PrincipalKind::LiveAiAgent
}

pub struct Start {
    pub at: i64,
    pub path: &'static str,
}

pub fn start_of(input: &Value, zone: &str) -> Result<Start, Error> {
    if let Some(start) = input.get("start").and_then(Value::as_str) {
        return Ok(Start { at: madops_base::js::date_parse(start).unwrap_or(i64::MIN), path: "start" });
    }
    if let Some(local) = input.get("local").filter(|l| l.is_object()) {
        let date = local.get("date").and_then(Value::as_str).unwrap_or("");
        let time = local.get("time").and_then(Value::as_str).unwrap_or("");
        let offset = local.get("offset").and_then(Value::as_str);
        let resolved = resolve_local(date, time, zone, offset);
        if !resolved.exists {
            return Err(invalid("local.time", format!("{time} does not exist on {date} in {zone}: the clocks change then. Pick another time.")).into());
        }
        if let Some(offset) = offset {
            if local_of(resolved.at, zone).offset != offset {
                return Err(invalid("local.offset", format!("{time} on {date} in {zone} is never at UTC{offset}.")).into());
            }
        }
        return Ok(Start { at: resolved.at, path: "local" });
    }
    Err(invalid("start", "Give the start, as an instant or as a local date and time.").into())
}

pub async fn link_problem(db: &Db, place: &Place, link: &Obj, now: i64) -> Result<Option<&'static str>, Error> {
    if link.deleted_at.is_some() {
        return Ok(Some("This link no longer works."));
    }
    if link.data.get("usedAt").is_some_and(|v| !v.is_null()) {
        let sql = "SELECT 1 AS one FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND link_id = $3 HAVING bool_and(status = 'cancelled' OR (status = 'held' AND hold_expires_at <= now())) AND (array_agg(status ORDER BY created_at DESC))[1] = 'held'";
        if one(db, sql, &[text(&place.sub_account_id), text(&place.account_id), text(&link.id)]).await?.is_none() {
            return Ok(Some("This link was used and no longer works."));
        }
    }
    if let Some(expires) = link.data.get("expiresAt").and_then(Value::as_str) {
        if madops_base::js::date_parse(expires).is_some_and(|at| at <= now) {
            return Ok(Some("This link expired and no longer works."));
        }
    }
    Ok(None)
}

pub async fn find_link(db: &Db, place: &Place, token: &str) -> Result<Option<Obj>, Error> {
    Ok(find_by_slug(db, place, token).await?.filter(|found| found.kind == kinds::LINK))
}

pub async fn menu_of(db: &Db, place: &Place) -> Result<Option<Obj>, Error> {
    let found = db
        .query(
            "SELECT id FROM calendar_objects WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3 AND deleted_at IS NULL LIMIT 1",
            &[text(&place.sub_account_id), text(&place.account_id), text(kinds::MENU)],
        )
        .await?;
    match found.first().and_then(|r| r.str("id")) {
        Some(id) => find_object(db, place, kinds::MENU, &id, Find::default()).await,
        None => Ok(None),
    }
}

pub fn add_ons_of(cal: &Value, calendar_id: &str, menu: Option<&Obj>) -> Vec<Value> {
    let mut out: Vec<Value> = cal.get("rental").and_then(|r| r.get("addOns")).and_then(Value::as_array).cloned().unwrap_or_default();
    if let Some(menu) = menu {
        let services = menu.data.get("categories").and_then(Value::as_array).into_iter().flatten().flat_map(|c| c.get("services").and_then(Value::as_array).cloned().unwrap_or_default());
        if let Some(service) = services.into_iter().find(|s| s.get("calendarId").and_then(Value::as_str) == Some(calendar_id)) {
            out.extend(service.get("addOns").and_then(Value::as_array).cloned().unwrap_or_default());
        }
    }
    out
}

pub fn pick_add_ons(available: &[Value], ids: &[Value], path: &str) -> Result<Vec<Value>, Error> {
    let mut out = Vec::new();
    for (i, id) in ids.iter().enumerate() {
        match available.iter().find(|a| a.get("id") == Some(id)) {
            Some(found) => out.push(found.clone()),
            None => return Err(invalid(format!("{path}.{i}"), "No such add-on on this Calendar.").into()),
        }
    }
    Ok(out)
}

pub fn pass_on(error: ToolError) -> Error {
    Error::Tool(error)
}

pub async fn booking_origin(ctx: &Ctx) -> Result<Option<String>, Error> {
    let brands = require_brands(&ctx.services.seams())?;
    let host = brands.app_host(&ctx.tenant.account_id, ctx.tenant.sub_account_id.as_deref(), false).await?;
    Ok(host.filter(|h| !h.is_empty()).map(|h| format!("https://{h}")))
}

pub async fn booking_view(ctx: &Ctx) -> Result<BookingView, Error> {
    let place = place_of(&ctx.tenant)?;
    Ok(BookingView {
        origin: booking_origin(ctx).await?,
        amounts: sees_amounts(ctx, &place).await?,
        contacts: reads_contacts(ctx, &place).await?,
        me: ctx.visibility.viewer_id.clone(),
        mine: HashSet::new(),
    })
}

pub async fn whole_links(ctx: &Ctx, mut out: Value) -> Result<Value, Error> {
    let Some(origin) = booking_origin(ctx).await? else { return Ok(out) };
    let mut whole = |of: &mut Value| {
        for key in ["link", "url"] {
            if let Some(path) = of.get(key).and_then(Value::as_str).filter(|path| path.starts_with("/book/")) {
                of[key] = Value::String(format!("{origin}{path}"));
            }
        }
    };
    whole(&mut out);
    for key in ["calendars", "groups"] {
        out.get_mut(key).and_then(Value::as_array_mut).into_iter().flatten().for_each(&mut whole);
    }
    Ok(out)
}

pub fn str_of<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}
