// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::Arc;

use madops_base::context::Ctx;
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::kit::reader_as;
use madops_base::record::{Place, Sight, Where, db_of, is_admin, may_do, not_found, place_of, rows, text};
use madops_base::tenant::{Principal, PrincipalKind};
use madops_base::tool::RoleAction;
use serde_json::{Value, json};

use crate::store::{Obj, kinds};
use crate::tools::bookings::strings_of;
use crate::tools::calendars::{CALENDARS, live_calendar};

pub async fn hidden_calendars(ctx: &Ctx, db: &Db, place: &Place) -> Result<Vec<String>, Error> {
    use PrincipalKind::{Import, LiveAiAgent, Member, Operator, Provider, System, Visitor};
    if matches!(ctx.tenant.principal.kind, Import | LiveAiAgent | Member | Operator | Provider | System | Visitor) {
        return Ok(Vec::new());
    }
    let hidden = rows(
        db,
        "SELECT id, created_at FROM calendar_objects WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3 AND jsonb_typeof(data->'visibleTo') = 'array'
           AND NOT coalesce(data->'visibleTo' ? $4 OR data#>'{assignment,userIds}' ? $4, false)",
        &[text(&place.sub_account_id), text(&place.account_id), text(kinds::CALENDAR), Param::from(ctx.visibility.viewer_id.clone())],
    )
    .await?;
    let hidden: Vec<String> = hidden.iter().filter(|r| ctx.visibility.is_limited(&r.string("id"), r.ms("created_at").unwrap_or(0))).map(|r| r.string("id")).collect();
    Ok(if hidden.is_empty() || is_admin(ctx, place, Some(CALENDARS)).await? { Vec::new() } else { hidden })
}

pub async fn seen_calendar(ctx: &Ctx, db: &Db, place: &Place, id: &str) -> Result<Obj, Error> {
    let cal = live_calendar(db, place, id, false).await?;
    if hidden_calendars(ctx, db, place).await?.contains(&cal.id) {
        return Err(not_found().into());
    }
    Ok(cal)
}

pub async fn told_too(ctx: &Ctx, cal: &Obj) -> Result<Vec<String>, Error> {
    let (db, place) = (db_of(ctx)?, place_of(&ctx.tenant)?);
    let mut told = strings_of(cal.data.get("tellUserIds"));
    if cal.data["visibleTo"].is_array() {
        for user in std::mem::take(&mut told) {
            if let Some(reader) = reader_as(ctx, Principal::new(PrincipalKind::User, &user), "calendars.get").await? {
                if !hidden_calendars(&reader, db, &place).await?.contains(&cal.id) {
                    told.push(user);
                }
            }
        }
    }
    Ok(told)
}

pub async fn objects_seen(ctx: Ctx, place: Place, ids: Vec<String>) -> Result<HashSet<String>, Error> {
    if !may_do(&ctx, &place, CALENDARS, RoleAction::View).await? {
        return Ok(HashSet::new());
    }
    let db = db_of(&ctx)?;
    let hidden = hidden_calendars(&ctx, db, &place).await?;
    let mut seen: HashSet<String> = ids.iter().cloned().collect();
    if hidden.is_empty() {
        return Ok(seen);
    }
    let found = rows(
        db,
        "SELECT id FROM calendar_objects WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND (id = ANY ($4::uuid[]) OR data->>'calendarId' = ANY ($4::text[]))
         UNION ALL SELECT id FROM calendar_waitlist WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND calendar_id = ANY ($4::uuid[])",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(&ids), Param::array(&hidden)],
    )
    .await?;
    for row in &found {
        seen.remove(&row.string("id"));
    }
    Ok(seen)
}

pub async fn booking_sight(ctx: Ctx, place: Place) -> Result<Sight, Error> {
    let hidden = hidden_calendars(&ctx, db_of(&ctx)?, &place).await?;
    if hidden.is_empty() {
        return Ok(Sight::default());
    }
    let viewer = ctx.visibility.viewer_id.clone();
    let limit: Where = Arc::new(move |param: &mut dyn FnMut(Value) -> String| {
        let (sub, account) = (param(json!(place.sub_account_id)), param(json!(place.account_id)));
        let (viewer, hidden) = (param(json!(viewer)), param(json!(hidden)));
        format!(
            "r.id NOT IN (SELECT b.id FROM bookings b WHERE b.sub_account_id = {sub}::uuid AND b.account_id = {account}::uuid
               AND b.calendar_id = ANY ({hidden}::uuid[]) AND NOT coalesce({viewer}::uuid = ANY (b.user_ids), false))"
        )
    });
    Ok(Sight { where_: Some(limit), owned: None })
}
