// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::indexmap::{IndexMap, IndexSet};
use madops_base::kit::sees_nothing;
use madops_base::db::Param;
use madops_base::record::{Place, db_of, invalid, may_do_in, not_found, rows, text};
use madops_base::shared::js::{slice, to_lower, trim};
use madops_base::tool::RoleAction;
use serde_json::{Map, Value, json};

use crate::common::{MODULE, is_reporting_admin, me};
use crate::registry::Registry;
use crate::store::{REPORT, SCHEDULE, Stored, load, load_where};
use crate::tools::dashboards::{Access, access_of};
use crate::widgets::strings;

pub const SCHEDULE_STATUSES: [&str; 4] = ["active", "paused", "needs-owner", "awaiting-approval"];

pub struct ScheduleAcross {
    pub stored: Stored,
    pub access: Access,
    pub place: Place,
    pub client_name: String,
    pub client_paused: bool,
    pub report_name: String,
    pub sections: Vec<Value>,
    pub recipient_emails: Vec<String>,
}

fn text_of(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str).map(str::to_owned)
}

pub fn section_title(s: &Value, registry: &Registry) -> String {
    let widget = s.get("widget").filter(|w| w.is_object());
    text_of(s.get("title"))
        .or_else(|| widget.and_then(|w| text_of(w.get("title"))))
        .or_else(|| widget.and_then(|w| text_of(w.get("metricName"))))
        .or_else(|| widget.and_then(|w| text_of(w.get("metric"))).and_then(|key| registry.get(&key).map(|def| def.name.clone())))
        .or_else(|| text_of(s.get("text")).map(|words| slice(&words, 0, Some(60))))
        .unwrap_or_else(|| if widget.is_some() { "Figure" } else { "Note" }.to_owned())
}

fn clean_email(email: &str) -> String {
    to_lower(trim(email))
}

pub async fn admin_emails(ctx: &Ctx, sub_account_ids: &[String]) -> Result<HashMap<String, Vec<String>>, Error> {
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    if sub_account_ids.is_empty() {
        return Ok(out);
    }
    let found = rows(
        db_of(ctx)?,
        "SELECT r.sub_account_id, u.email FROM sub_account_user_roles r JOIN users u ON u.account_id = r.account_id AND u.id = r.user_id
      WHERE r.account_id = $1 AND r.sub_account_id = ANY ($2::uuid[]) AND r.built_in IN ('owner', 'admin') AND u.deactivated_at IS NULL
      ORDER BY u.email",
        &[text(&ctx.tenant.account_id), Param::from(sub_account_ids.to_vec())],
    )
    .await?;
    for row in &found {
        out.entry(row.string("sub_account_id")).or_default().push(clean_email(&row.string("email")));
    }
    Ok(out)
}

struct SubAccountSeen {
    id: String,
    name: String,
    paused: bool,
}

async fn sub_accounts_seen(ctx: &Ctx, ids: Option<&[String]>) -> Result<Vec<SubAccountSeen>, Error> {
    let account_id = &ctx.tenant.account_id;
    let sql = format!(
        "SELECT id, name, paused_at IS NOT NULL AS paused FROM sub_accounts WHERE account_id = $1 AND deleted_at IS NULL AND purged_at IS NULL{} ORDER BY id",
        if ids.is_none() { "" } else { " AND id = ANY ($2::uuid[])" }
    );
    let mut params = vec![text(account_id)];
    if let Some(ids) = ids {
        params.push(Param::from(ids.to_vec()));
    }
    let mut subs: Vec<SubAccountSeen> =
        rows(db_of(ctx)?, &sql, &params).await?.iter().map(|r| SubAccountSeen { id: r.string("id"), name: r.string("name"), paused: r.bool("paused") == Some(true) }).collect();
    if let Some(only) = &ctx.visibility.sub_accounts {
        subs.retain(|s| only.contains(&s.id));
    }
    let found: Vec<String> = subs.iter().map(|s| s.id.clone()).collect();
    let sight = ctx.services.visibility_across(&found).await?;
    Ok(subs.into_iter().filter(|s| sight.get(&s.id).is_some_and(|seen| !sees_nothing(seen))).collect())
}

async fn access_there(ctx: &Ctx, place: &Place, report: &Stored, admin: bool) -> Result<Option<Access>, Error> {
    let user = me(ctx);
    let owner = report.state.get("ownerId").and_then(Value::as_str).map(str::to_owned);
    if user.is_some() && owner == user {
        return Ok(Some(Access::Owner));
    }
    if admin {
        return Ok(Some(Access::Edit));
    }
    let mut item = Map::new();
    item.insert("ownerId".into(), owner.map_or(Value::Null, Value::String));
    item.insert("shares".into(), report.state.get("shares").cloned().unwrap_or(json!([])));
    access_of(ctx, place, &item).await
}

pub async fn schedule_across(ctx: &Ctx, client_id: &str, id: &str) -> Result<(Stored, Access, Place), Error> {
    let db = db_of(ctx)?;
    let account_id = ctx.tenant.account_id.clone();
    let stored = load(db, &SCHEDULE, &account_id, id, false).await?;
    let Some(stored) = stored.filter(|s| s.sub_account_id.as_deref() == Some(client_id) && s.state.get("deletedAt").is_some_and(Value::is_null)) else {
        return Err(not_found().into());
    };
    if sub_accounts_seen(ctx, Some(&[client_id.to_owned()])).await?.is_empty() {
        return Err(not_found().into());
    }
    let report_id = match stored.state.get("reportId") {
        Some(Value::String(s)) => s.clone(),
        other => other.map_or("undefined".into(), |v| v.to_string()),
    };
    let report = load(db, &REPORT, &account_id, &report_id, false).await?;
    let Some(report) = report.filter(|r| r.sub_account_id.as_deref() == Some(client_id) && r.state.get("deletedAt").is_some_and(Value::is_null)) else {
        return Err(not_found().into());
    };
    let place = Place::new(client_id.to_owned(), account_id);
    let admin = is_reporting_admin(ctx, &place).await?;
    let Some(access) = access_there(ctx, &place, &report, admin).await? else { return Err(not_found().into()) };
    Ok((stored, access, place))
}

pub async fn schedules_across(ctx: &Ctx, status: Option<&str>, search: Option<&str>) -> Result<Vec<ScheduleAcross>, Error> {
    if ctx.tenant.sub_account_id.is_some() {
        return Err(invalid("wholeAccount", "From a Sub-account only its own schedules are listed: leave wholeAccount out, or list every Sub-account's from the Account.").into());
    }
    let db = db_of(ctx)?;
    let account_id = ctx.tenant.account_id.clone();
    let places = sub_accounts_seen(ctx, None).await?;
    if places.is_empty() {
        return Ok(Vec::new());
    }
    let by_id: IndexMap<String, SubAccountSeen> = places.into_iter().map(|p| (p.id.clone(), p)).collect();
    let place_ids: Vec<String> = by_id.keys().cloned().collect();
    let mut params = vec![Param::from(place_ids.clone())];
    if let Some(status) = status {
        params.push(text(status));
    }
    let schedules = load_where(
        db,
        &SCHEDULE,
        &account_id,
        &format!("sub_account_id = ANY ($2::uuid[]) AND deleted_at IS NULL{}", if status.is_none() { "" } else { " AND status = $3" }),
        params,
        None,
    )
    .await?;
    if schedules.is_empty() {
        return Ok(Vec::new());
    }
    let report_of = |s: &Stored| s.state.get("reportId").and_then(Value::as_str).unwrap_or("").to_owned();
    let report_ids: IndexSet<String> = schedules.iter().map(report_of).collect();
    let reports: HashMap<String, Stored> =
        load_where(db, &REPORT, &account_id, "id = ANY ($2::uuid[]) AND deleted_at IS NULL", vec![Param::from(report_ids.into_iter().collect::<Vec<_>>())], None).await?.into_iter().map(|r| (r.id.clone(), r)).collect();
    let as_places: Vec<Place> = place_ids.iter().map(|id| Place::new(id.clone(), account_id.clone())).collect();
    let admins = may_do_in(ctx, &as_places, MODULE, RoleAction::ManageSettings).await?;
    let recipients_of = |s: &Stored| s.state.get("recipients").cloned().unwrap_or(Value::Null);
    let user_ids: IndexSet<String> = schedules.iter().flat_map(|s| strings(recipients_of(s).get("userIds"))).collect();
    let users: HashMap<String, String> = rows(
        db,
        "SELECT id, email FROM users WHERE account_id = $1 AND id = ANY ($2::uuid[]) AND deactivated_at IS NULL",
        &[text(&account_id), Param::from(user_ids.into_iter().collect::<Vec<_>>())],
    )
    .await?
    .iter()
    .map(|u| (u.string("id"), clean_email(&u.string("email"))))
    .collect();
    let with_admins: IndexSet<String> =
        schedules.iter().filter(|s| recipients_of(s).get("admins").and_then(Value::as_bool) == Some(true)).map(|s| s.sub_account_id.clone().unwrap_or_default()).collect();
    let owners = admin_emails(ctx, &with_admins.into_iter().filter(|id| !id.is_empty()).collect::<Vec<_>>()).await?;
    let search = search.map(|s| to_lower(trim(s))).unwrap_or_default();
    let mut out = Vec::new();
    for stored in schedules {
        let Some(sub) = stored.sub_account_id.as_ref().and_then(|id| by_id.get(id)) else { continue };
        let Some(report) = reports.get(&report_of(&stored)).filter(|r| r.sub_account_id.as_deref() == Some(sub.id.as_str())) else { continue };
        let place = Place::new(sub.id.clone(), account_id.clone());
        let Some(access) = access_there(ctx, &place, report, admins.contains(&sub.id)).await? else { continue };
        let recipients = recipients_of(&stored);
        let mut emails: IndexSet<String> = IndexSet::new();
        for id in strings(recipients.get("userIds")) {
            if let Some(email) = users.get(&id) {
                emails.insert(email.clone());
            }
        }
        for email in strings(recipients.get("emails")) {
            emails.insert(clean_email(&email));
        }
        if recipients.get("admins").and_then(Value::as_bool) == Some(true) {
            for email in owners.get(&sub.id).into_iter().flatten() {
                emails.insert(email.clone());
            }
        }
        let recipient_emails: Vec<String> = emails.into_iter().collect();
        if !search.is_empty() && !to_lower(&sub.name).contains(&search) && !recipient_emails.iter().any(|e| e.contains(&search)) {
            continue;
        }
        let sections = report.state.get("sections").and_then(Value::as_array).cloned().unwrap_or_default();
        out.push(ScheduleAcross {
            access,
            place,
            client_name: sub.name.clone(),
            client_paused: sub.paused,
            report_name: report.state.get("name").and_then(Value::as_str).unwrap_or("").to_owned(),
            sections,
            recipient_emails,
            stored,
        });
    }
    Ok(out)
}
