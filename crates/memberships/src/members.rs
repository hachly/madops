// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;

use async_trait::async_trait;
use madops_base::context::{ChangeLine, Ctx};
use madops_base::db::{Database, Db, Param, Row, database_now};
use madops_base::error::{Error, ToolError};
use madops_base::identity::authenticate::{MemberLookup, MemberQuery, PortalMember};
use madops_base::indexmap::IndexMap;
use madops_base::permission::{MemberAccess, Source};
use madops_base::record::state::Restored;
use madops_base::record::{Place, RecordUndoTarget, confirmed_addresses, db_of, find_records, json_object, kind_spec, names_shown, not_found, one, rows, standard_values, text};
use madops_base::tenant::{PrincipalKind, TenantContext};
use madops_base::visibility::RecordVisibility;
use serde_json::{Value, json};

use crate::util::{at, at_opt, big, iso_value, ms_of};

pub const MEMBER_LINE: &str = "membership-member";

#[derive(Clone, Debug, PartialEq)]
pub struct MemberRow {
    pub contact_id: String,
    pub status: String,
    pub invited_at: Option<i64>,
    pub invited_by: Value,
    pub joined_at: Option<i64>,
    pub removed_at: Option<i64>,
    pub subject: Option<String>,
    pub invited_email: Option<String>,
    pub sign_in_email: Option<String>,
    pub profile: Value,
    pub permission_version: i64,
    pub version: i64,
    pub created_at: i64,
}

impl MemberRow {
    pub fn from_row(row: &Row) -> Self {
        let profile = row.value("profile");
        Self {
            contact_id: row.string("contact_id"),
            status: row.string("status"),
            invited_at: row.ms("invited_at"),
            invited_by: row.value("invited_by"),
            joined_at: row.ms("joined_at"),
            removed_at: row.ms("removed_at"),
            subject: row.str("subject"),
            invited_email: row.str("invited_email"),
            sign_in_email: row.str("sign_in_email"),
            profile: if profile.is_object() { profile } else { json!({}) },
            permission_version: big(row, "permission_version"),
            version: big(row, "version"),
            created_at: ms_of(row, "created_at"),
        }
    }
}

const COLUMNS: &str = "m.contact_id, m.status, m.invited_at, m.invited_by, m.joined_at, m.removed_at, m.subject, m.invited_email, m.sign_in_email, m.profile, m.permission_version, m.version, m.created_at";

pub fn is_member(row: Option<&MemberRow>) -> bool {
    row.is_some_and(|r| r.status == "invited" || r.status == "active")
}

pub fn is_member_status(status: &str) -> bool {
    status == "invited" || status == "active"
}

pub async fn member_row(db: &Db, place: &Place, contact_id: &str, lock: bool) -> Result<Option<MemberRow>, Error> {
    let sql = format!(
        "SELECT {COLUMNS} FROM membership_members m WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.contact_id = $3 {}",
        if lock { "FOR UPDATE" } else { "" }
    );
    Ok(one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(contact_id)]).await?.map(|r| MemberRow::from_row(&r)))
}

#[derive(Clone, Debug, Default)]
pub struct HolderOptions {
    pub except: Option<String>,
    pub claimed_only: bool,
    pub on_file: bool,
}

pub async fn email_holder(db: &Db, place: &Place, email: &str, options: HolderOptions) -> Result<Option<MemberRow>, Error> {
    let address = madops_base::shared::js::to_lower(madops_base::shared::js::trim(email));
    if address.is_empty() {
        return Ok(None);
    }
    let sql = format!(
        "SELECT {COLUMNS} FROM membership_members m\n      WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.status IN ('invited', 'active') AND ($4::uuid IS NULL OR m.contact_id <> $4::uuid)\n        AND (m.sign_in_email = $3 OR (m.sign_in_email IS NULL AND ((SELECT lower(trim(c.email)) FROM contacts c WHERE c.sub_account_id = m.sub_account_id AND c.account_id = m.account_id AND c.id = m.contact_id) = $3 OR m.invited_email = $3) AND (m.subject IS NOT NULL OR $5 = false)))\n      ORDER BY (m.sign_in_email IS NOT NULL OR m.subject IS NOT NULL) DESC, m.created_at, m.contact_id"
    );
    let found = rows(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(&address), Param::from(options.except.clone()), Param::from(options.claimed_only)]).await?;
    let mut members = found.iter().map(MemberRow::from_row);
    let first = members.next();
    for member in first.clone().into_iter().chain(members) {
        if member.sign_in_email.as_deref() == Some(&address) || confirmed_addresses(db, place, &member.contact_id).await?.contains(&address) {
            return Ok(Some(member));
        }
    }
    Ok(first.filter(|_| options.on_file))
}

pub async fn contact_email(db: &Db, place: &Place, contact_id: &str) -> Result<Option<Value>, Error> {
    let found = standard_values(db, place, "contact", &[contact_id.to_owned()], &["email".to_owned()], false).await?;
    Ok(found.get(contact_id).and_then(|v| v.get("email")).cloned())
}

pub async fn own_email(db: &Db, place: &Place, contact_id: &str) -> Result<Option<String>, Error> {
    Ok(confirmed_addresses(db, place, contact_id).await?.into_iter().find(|a| a.contains('@')))
}

pub fn nobody_confirmed(address: &str) -> String {
    format!("Nobody has confirmed that {address} is theirs.")
}

pub async fn keep_invited_email(db: &Db, place: &Place, contact_id: &str) -> Result<Option<String>, Error> {
    let email = own_email(db, place, contact_id).await?;
    let moved = one(
        db,
        "WITH ended AS (
           UPDATE membership_links l SET used_at = now() FROM membership_members m
            WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.contact_id = $3 AND m.invited_email IS DISTINCT FROM $4
              AND l.sub_account_id = $1 AND l.account_id = $2 AND l.contact_id = $3 AND l.sent_at IS NOT NULL AND l.used_at IS NULL)
         UPDATE membership_members SET invited_email = $4 WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND invited_email IS DISTINCT FROM $4 RETURNING invited_email",
        &[text(&place.sub_account_id), text(&place.account_id), text(contact_id), Param::from(email)],
    )
    .await?;
    Ok(moved.and_then(|row| row.str("invited_email")))
}

pub async fn signs_in_as(db: &Db, place: &Place, contact_id: &str) -> Result<String, Error> {
    if is_member(member_row(db, place, contact_id, false).await?.as_ref()) {
        return Ok(contact_id.to_owned());
    }
    let holder = match own_email(db, place, contact_id).await? {
        Some(e) => email_holder(db, place, &e, HolderOptions { except: Some(contact_id.to_owned()), ..HolderOptions::default() }).await?,
        None => None,
    };
    Ok(holder.map_or_else(|| contact_id.to_owned(), |h| h.contact_id))
}

pub async fn live_member(db: &Db, place: &Place, contact_id: &str, lock: bool) -> Result<MemberRow, Error> {
    let row = member_row(db, place, contact_id, lock).await?;
    match row {
        Some(r) if is_member_status(&r.status) => Ok(r),
        _ => Err(ToolError::not_found("This person is not a Member of the portal.").into()),
    }
}

#[derive(Clone, Debug)]
pub struct MemberWrite {
    pub status: String,
    pub invited_at: Option<i64>,
    pub invited_by: Value,
    pub joined_at: Option<i64>,
    pub removed_at: Option<i64>,
    pub profile: Value,
}

pub async fn put_member(db: &Db, place: &Place, contact_id: &str, at_ms: i64, next: MemberWrite) -> Result<MemberRow, Error> {
    let sql = format!(
        "INSERT INTO membership_members AS m (sub_account_id, account_id, contact_id, status, invited_at, invited_by, joined_at, removed_at, profile, created_at, updated_at)\n     VALUES ($1, $2, $3, $4, $5, $6::jsonb, $7, $8, $9::jsonb, $10, $10)\n     ON CONFLICT (sub_account_id, account_id, contact_id) DO UPDATE SET\n       status = EXCLUDED.status, invited_at = EXCLUDED.invited_at, invited_by = EXCLUDED.invited_by, joined_at = EXCLUDED.joined_at,\n       removed_at = EXCLUDED.removed_at, profile = EXCLUDED.profile, updated_at = EXCLUDED.updated_at, version = m.version + 1\n     RETURNING {COLUMNS}"
    );
    let row = one(
        db,
        &sql,
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(contact_id),
            text(&next.status),
            at_opt(next.invited_at),
            Param::json(&next.invited_by),
            at_opt(next.joined_at),
            at_opt(next.removed_at),
            Param::json(&next.profile),
            at(at_ms),
        ],
    )
    .await?;
    row.map(|r| MemberRow::from_row(&r)).ok_or_else(|| Error::other("a Member row came back empty"))
}

fn member_state(m: &MemberRow) -> Value {
    json!({
        "status": m.status,
        "invitedAt": iso_value(m.invited_at),
        "invitedBy": m.invited_by,
        "joinedAt": iso_value(m.joined_at),
        "removedAt": iso_value(m.removed_at),
        "profile": m.profile,
    })
}

pub fn log_member(ctx: &Ctx, before: Option<&MemberRow>, after: &MemberRow) {
    ctx.activity.change(ChangeLine::new(
        MEMBER_LINE,
        after.contact_id.clone(),
        before.map(|b| json_object(&member_state(b))),
        Some(json_object(&member_state(after))),
        before.map(|b| b.version),
        after.version,
    ));
}

pub fn member_out(m: &MemberRow, name: Option<String>) -> Value {
    json!({
        "contactId": m.contact_id,
        "name": name,
        "status": m.status,
        "invitedAt": iso_value(m.invited_at),
        "joinedAt": iso_value(m.joined_at),
        "removedAt": iso_value(m.removed_at),
    })
}

pub struct MemberUndo;

fn date_of(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(str::to_owned)
}

#[async_trait]
impl RecordUndoTarget for MemberUndo {
    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        let row = one(db, "SELECT version FROM membership_members WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 FOR UPDATE", &[text(&place.sub_account_id), text(&place.account_id), text(id)]).await?;
        Ok(row.map(|r| big(&r, "version")))
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let current = member_row(db, place, id, false).await?.ok_or_else(not_found)?;
        let s = if state.is_null() { json!({ "status": "removed", "invitedAt": null, "invitedBy": null, "joinedAt": null, "removedAt": null, "profile": current.profile }) } else { state.clone() };
        let status = s.get("status").and_then(Value::as_str).filter(|v| ["invited", "active", "removed", "deleted"].contains(v)).unwrap_or("removed").to_owned();
        let leaving = status == "removed" || status == "deleted";
        let removed_at = match date_of(s.get("removedAt")) {
            Some(d) => Param::from(d),
            None if leaving => at(database_now(db).await?),
            None => Param::Null,
        };
        let profile = match s.get("profile") {
            Some(p @ Value::Object(_)) => p.clone(),
            _ => json!({}),
        };
        let row = one(
            db,
            "UPDATE membership_members SET status = $4, invited_at = $5, invited_by = $6::jsonb, joined_at = $7, removed_at = $8, profile = $9::jsonb, updated_at = now(),\n         version = version + 1\n        WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 RETURNING version",
            &[
                text(&place.sub_account_id),
                text(&place.account_id),
                text(id),
                text(&status),
                Param::from(date_of(s.get("invitedAt"))),
                Param::json(s.get("invitedBy").unwrap_or(&Value::Null)),
                Param::from(date_of(s.get("joinedAt"))),
                removed_at,
                Param::json(&profile),
            ],
        )
        .await?
        .ok_or_else(not_found)?;
        Ok(Restored { version: big(&row, "version"), ..Restored::default() })
    }

    async fn describe(&self, db: &Db, place: &Place, id: &str, _visibility: &RecordVisibility) -> Result<Option<String>, Error> {
        let row = member_row(db, place, id, false).await?;
        Ok(Some(row.map_or_else(String::new, |r| format!("the Member is now {}", r.status))))
    }
}

pub async fn contact_name(ctx: &Ctx, place: &Place, contact_id: &str) -> Result<Option<String>, Error> {
    Ok(contact_names(ctx, place, &[contact_id.to_owned()]).await?.swap_remove(contact_id))
}

pub async fn contact_names(ctx: &Ctx, place: &Place, contact_ids: &[String]) -> Result<IndexMap<String, String>, Error> {
    let db = db_of(ctx)?;
    let found = find_records(db, place, contact_ids, false).await?;
    let live: Vec<String> = contact_ids.iter().filter(|id| found.get(id.as_str()).is_some_and(|r| r.kind == "contact" && r.deleted_at.is_none())).cloned().collect();
    let mut names = names_shown(ctx, place, &live).await?;
    let unnamed = format!("this {}", kind_spec("contact").word);
    names.retain(|_, name| *name != unnamed);
    Ok(names)
}

pub async fn member_name(db: &Db, place: &Place, contact_id: &str) -> Result<Option<String>, Error> {
    let shown = Shown::member(contact_id);
    Ok(shown_names(db, place, std::slice::from_ref(&shown)).await?.get(&shown.key()).cloned().flatten())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    pub kind: &'static str,
    pub id: String,
}

impl Shown {
    pub fn member(id: &str) -> Self {
        Self { kind: "member", id: id.to_owned() }
    }

    pub fn user(id: &str) -> Self {
        Self { kind: "user", id: id.to_owned() }
    }

    pub fn key(&self) -> String {
        format!("{}:{}", self.kind, self.id)
    }
}

pub fn shown_key(kind: &str, id: &str) -> String {
    format!("{kind}:{id}")
}

pub async fn shown_names(db: &Db, place: &Place, people: &[Shown]) -> Result<BTreeMap<String, Option<String>>, Error> {
    let mut out = BTreeMap::new();
    let contact_ids = crate::util::unique(&people.iter().filter(|p| p.kind == "member").map(|p| p.id.clone()).collect::<Vec<_>>());
    let user_ids = crate::util::unique(&people.iter().filter(|p| p.kind == "user").map(|p| p.id.clone()).collect::<Vec<_>>());
    if !contact_ids.is_empty() {
        let live = find_records(db, place, &contact_ids, false).await?;
        let found = rows(
            db,
            "SELECT id, first_name, last_name FROM contacts WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])",
            &[text(&place.sub_account_id), text(&place.account_id), Param::array(&contact_ids)],
        )
        .await?;
        let names: BTreeMap<String, String> = found
            .iter()
            .map(|c| {
                let parts: Vec<String> = [c.str("first_name"), c.str("last_name")].into_iter().map(|v| v.map(|s| madops_base::shared::js::trim(&s).to_owned()).unwrap_or_default()).filter(|v| !v.is_empty()).collect();
                (c.string("id"), parts.join(" "))
            })
            .collect();
        for id in &contact_ids {
            let name = match live.get(id) {
                Some(record) if record.kind == "contact" && record.deleted_at.is_none() => names.get(id).cloned().unwrap_or_default(),
                _ => String::new(),
            };
            out.insert(shown_key("member", id), if name.is_empty() { None } else { Some(name) });
        }
    }
    if !user_ids.is_empty() {
        let found = rows(db, "SELECT id, name FROM users WHERE account_id = $1 AND id = ANY ($2::uuid[])", &[text(&place.account_id), Param::array(&user_ids)]).await?;
        let names: BTreeMap<String, String> = found.iter().map(|u| (u.string("id"), u.string("name"))).collect();
        for id in &user_ids {
            out.insert(shown_key("user", id), names.get(id).cloned());
        }
    }
    Ok(out)
}

pub struct MemberSubjects {
    pub database: Database,
}

#[async_trait]
impl MemberLookup for MemberSubjects {
    async fn find(&self, query: &MemberQuery) -> Result<Option<PortalMember>, Error> {
        let db = Database::borrow(&self.database.app).await?;
        let found = db
            .query(
                "SELECT account_id, brand_id, sub_account_id, contact_id, permission_version, sessions_ended_at FROM memberships_member_subject($1, $2)",
                &[text(&query.host), text(&query.subject)],
            )
            .await?;
        let found: Vec<&Row> = found.iter().filter(|r| r.string("account_id") == query.account_id && r.string("brand_id") == query.brand_id).collect();
        if found.len() != 1 {
            return Ok(None);
        }
        let row = found[0];
        Ok(Some(PortalMember {
            sub_account_id: row.string("sub_account_id"),
            contact_id: row.string("contact_id"),
            permission_version: big(row, "permission_version"),
            sessions_from: row.ms("sessions_ended_at"),
        }))
    }
}

pub struct MemberSource {
    pub database: Database,
}

#[async_trait]
impl Source<MemberAccess> for MemberSource {
    async fn find(&self, tenant: &TenantContext) -> Result<Option<MemberAccess>, Error> {
        if tenant.principal.kind != PrincipalKind::Member {
            return Ok(None);
        }
        let db = Database::borrow(&self.database.migrator).await?;
        let found = db
            .query(
                "SELECT sub_account_id, status, permission_version FROM membership_members WHERE account_id = $1 AND contact_id::text = $2",
                &[text(&tenant.account_id), text(&tenant.principal.id)],
            )
            .await?;
        let Some(row) = found.first() else { return Ok(None) };
        Ok(Some(MemberAccess { sub_account_id: row.string("sub_account_id"), active: is_member_status(&row.string("status")), permission_version: big(row, "permission_version") }))
    }
}
