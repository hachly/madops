// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use madops_base::Platform;
use madops_base::context::Ctx;
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::json::iso_ms;
use madops_base::params;
use madops_base::record::hooks::{MergeCheck, RecordMerge, TimelineEntry, TimelineSubject};
use madops_base::record::state::{RecordUndoTarget, Restored};
use madops_base::record::{Place, changed, db_of, may_do, not_found, one, rows};
use madops_base::tool::RoleAction;
use serde_json::{Map, Value, json};

use crate::forms::definition::{delivery_part, field_values, text_of};
use crate::store::number;

pub const FORM_KIND: &str = "sites-form";
pub const SUBMISSION_KIND: &str = "sites-submission";
pub const ANSWERS_CLOSED: &str = "You need access to Contacts to read the answers.";

pub async fn reads_answers(ctx: &Ctx, place: &Place) -> Result<bool, Error> {
    may_do(ctx, place, "contacts", RoleAction::View).await
}
pub const THEME_KIND: &str = "sites-form-theme";
pub const CHECKOUT_KIND: &str = "sites-form-checkout";

#[derive(Clone, Debug)]
pub struct FormRow {
    pub id: String,
    pub project_id: String,
    pub site_key: String,
    pub kind: String,
    pub name: String,
    pub draft: Value,
    pub live: Value,
    pub open: bool,
    pub draft_version: i64,
    pub row_version: i64,
    pub created_at: String,
    pub updated_at: String,
    pub gone: bool,
}

impl FormRow {
    fn from_row(row: &Row) -> Self {
        Self {
            id: row.string("id"),
            project_id: row.string("project_id"),
            site_key: row.string("site_key"),
            kind: row.string("kind"),
            name: row.string("name"),
            draft: row.value("draft"),
            live: row.value("live"),
            open: row.bool("open").unwrap_or(false),
            draft_version: number(row, "draft_version"),
            row_version: number(row, "row_version"),
            created_at: row.string("created_at"),
            updated_at: row.string("updated_at"),
            gone: row.bool("gone") == Some(true),
        }
    }

    pub fn live(&self) -> Option<&Value> {
        (!self.live.is_null()).then_some(&self.live)
    }
}

const SELECT: &str = "SELECT f.id, f.project_id, p.site_key, f.kind, f.name, f.draft, f.live, f.open, f.draft_version, f.version::text AS row_version, f.created_at, f.updated_at, p.deleted_at IS NOT NULL OR p.purged_at IS NOT NULL AS gone
  FROM sites_forms f JOIN sites_projects p ON p.sub_account_id = f.sub_account_id AND p.account_id = f.account_id AND p.id = f.project_id";

fn place_params(place: &Place) -> [Param; 2] {
    [Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())]
}

pub async fn load_form(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<FormRow>, Error> {
    if lock {
        db.query("SELECT 1 FROM sites_forms WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", params![&place.sub_account_id, &place.account_id, id]).await?;
    }
    let row = one(db, &format!("{SELECT} WHERE f.sub_account_id = $1 AND f.account_id = $2 AND f.id = $3 AND p.deleted_at IS NULL AND p.purged_at IS NULL"), params![&place.sub_account_id, &place.account_id, id]).await?;
    Ok(row.as_ref().map(FormRow::from_row))
}

pub async fn forms_of(db: &Db, place: &Place, submissions: &[SubmissionRow]) -> Result<HashMap<String, FormRow>, Error> {
    let ids: Vec<&String> = submissions.iter().map(|row| &row.form_id).collect();
    let found = rows(db, &format!("{SELECT} WHERE f.sub_account_id = $1 AND f.account_id = $2 AND f.id = ANY ($3::uuid[])"), params![&place.sub_account_id, &place.account_id, Param::array(&ids)]).await?;
    Ok(found.iter().map(|row| (row.string("id"), FormRow::from_row(row))).collect())
}

pub async fn list_forms(db: &Db, place: &Place) -> Result<Vec<FormRow>, Error> {
    let found = rows(db, &format!("{SELECT} WHERE f.sub_account_id = $1 AND f.account_id = $2 AND p.deleted_at IS NULL AND p.purged_at IS NULL ORDER BY f.created_at, f.id"), &place_params(place)).await?;
    Ok(found.iter().map(FormRow::from_row).collect())
}

pub async fn require_form(db: &Db, place: &Place, id: &str, lock: bool) -> Result<FormRow, Error> {
    load_form(db, place, id, lock).await?.ok_or_else(|| not_found().into())
}

pub async fn public_form(db: &Db, place: &Place, id: &str) -> Result<FormRow, Error> {
    let row = require_form(db, place, id, false).await?;
    db.query("SELECT pg_advisory_xact_lock_shared(hashtextextended('sites-live:' || $1, 0))", params![&row.site_key]).await?;
    crate::store::check_suspension(db, &row.site_key).await?;
    Ok(row)
}

pub async fn forms_using_theme(db: &Db, place: &Place, theme_id: &str) -> Result<Vec<String>, Error> {
    let found = rows(
        db,
        "SELECT id FROM sites_forms WHERE sub_account_id = $1 AND account_id = $2 AND (draft->>'themeId' = $3 OR live->>'themeId' = $3) ORDER BY id",
        params![&place.sub_account_id, &place.account_id, theme_id],
    )
    .await?;
    Ok(found.iter().map(|r| r.string("id")).collect())
}

pub fn form_state_of(row: &FormRow) -> Value {
    json!({ "name": row.name, "kind": row.kind, "projectId": row.project_id, "draft": row.draft, "live": row.live, "open": row.open, "draftVersion": row.draft_version })
}

fn json_or_null(value: &Value) -> Param {
    if value.is_null() { Param::Null } else { Param::json(value) }
}

pub async fn insert_form(db: &Db, place: &Place, id: &str, state: &Value, now: &str) -> Result<(), Error> {
    db.query(
        "INSERT INTO sites_forms (sub_account_id, account_id, id, project_id, kind, name, draft, live, open, draft_version, created_at, updated_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $11)",
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::from(id),
            Param::from(&state["projectId"]),
            Param::from(&state["kind"]),
            Param::from(&state["name"]),
            Param::json(&state["draft"]),
            json_or_null(&state["live"]),
            Param::from(&state["open"]),
            Param::from(&state["draftVersion"]),
            Param::from(now),
        ],
    )
    .await?;
    Ok(())
}

pub async fn save_form(db: &Db, place: &Place, id: &str, state: &Value, now: &str) -> Result<i64, Error> {
    let row = one(
        db,
        "UPDATE sites_forms SET name = $4, draft = $5, live = $6, open = $7, draft_version = $8, updated_at = greatest($9::timestamptz, updated_at + interval '1 millisecond'), version = version + 1
     WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::from(id),
            Param::from(&state["name"]),
            Param::json(&state["draft"]),
            json_or_null(&state["live"]),
            Param::from(&state["open"]),
            Param::from(&state["draftVersion"]),
            Param::from(now),
        ],
    )
    .await?;
    let Some(row) = row else { return Err(Error::other(format!("form {id} vanished during the call"))) };
    Ok(number(&row, "version"))
}

pub async fn change_form(ctx: &Ctx, db: &Db, place: &Place, row: &FormRow, next: &Value, now: &str) -> Result<FormRow, Error> {
    let version = save_form(db, place, &row.id, next, now).await?;
    changed(ctx, FORM_KIND, &row.id, Some((&form_state_of(row), row.row_version)), (next, version));
    load_form(db, place, &row.id, false).await?.ok_or_else(|| Error::other(format!("form {} vanished during the call", row.id)))
}

#[derive(Clone, Debug)]
pub struct SubmissionRow {
    pub id: String,
    pub form_id: String,
    pub contact_id: Option<String>,
    pub answers: Value,
    pub page_url: Option<String>,
    pub source: Value,
    pub status: String,
    pub order_id: Option<String>,
    pub slide: i64,
    pub result: Value,
    pub mapped: Value,
    pub unused: Value,
    pub row_version: i64,
    pub created_at: String,
    pub deleted_at: Option<String>,
}

impl SubmissionRow {
    pub fn from_row(row: &Row) -> Self {
        Self {
            id: row.string("id"),
            form_id: row.string("form_id"),
            contact_id: row.str("contact_id"),
            answers: row.value("answers"),
            page_url: row.str("page_url"),
            source: row.value("source"),
            status: row.string("status"),
            order_id: row.str("order_id"),
            slide: row.i64("slide").unwrap_or(0),
            result: row.value("result"),
            mapped: row.value("mapped"),
            unused: row.value("unused"),
            row_version: number(row, "row_version"),
            created_at: row.string("created_at"),
            deleted_at: row.str("deleted_at"),
        }
    }
}

pub const SUBMISSION_SELECT: &str = "SELECT id, form_id, contact_id, answers, page_url, source, status, order_id, slide, result, mapped, unused, version::text AS row_version, created_at, deleted_at FROM sites_submissions";

pub const UNPAID_SELECT: &str = "SELECT id, form_id, contact_id, answers, page_url, source, 'unpaid' AS status, order_id, 0 AS slide, result, mapped, source -> 'unused' AS unused, version::text AS row_version, created_at, NULL::timestamptz AS deleted_at FROM sites_form_checkouts WHERE paid_at IS NULL";

pub fn mapping_of(definition: &Value, answers: &Map<String, Value>) -> Map<String, Value> {
    let mut out = Map::new();
    for field in field_values(definition) {
        let key = text_of(field, "key").unwrap_or("");
        if let Some(target) = text_of(field, "mapTo").and_then(|m| m.strip_prefix("contact.").or_else(|| delivery_part(m).map(|_| m)))
            && answers.contains_key(key)
        {
            out.insert(key.to_owned(), json!(target));
        }
    }
    out
}

pub fn target_fields(target: &str) -> Vec<String> {
    match delivery_part(target).unwrap_or(target) {
        "name" => vec!["firstName".to_owned(), "lastName".to_owned()],
        "day" | "note" if target.starts_with("delivery.") => Vec::new(),
        field => vec![field.to_owned()],
    }
}

pub async fn load_submission(db: &Db, place: &Place, id: &str, trash: bool, lock: bool) -> Result<Option<SubmissionRow>, Error> {
    let sql = format!(
        "{SUBMISSION_SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 {} {}",
        if trash { "" } else { "AND deleted_at IS NULL" },
        if lock { "FOR UPDATE" } else { "" }
    );
    let row = one(db, &sql, params![&place.sub_account_id, &place.account_id, id]).await?;
    Ok(row.as_ref().map(SubmissionRow::from_row))
}

pub fn submission_state(deleted_at: Option<&str>) -> Value {
    json!({ "deletedAt": deleted_at })
}

pub async fn submission_merge_check(ctx: &Ctx, place: &Place, merge: &RecordMerge) -> Result<MergeCheck, Error> {
    if merge.kind != "contact" {
        return Ok(MergeCheck::default());
    }
    let counted = one(
        db_of(ctx)?,
        "SELECT (SELECT count(*) FROM sites_submissions WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3) AS submissions,
            (SELECT count(*) FROM sites_form_checkouts WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3) AS checkouts",
        params![&place.sub_account_id, &place.account_id, &merge.merged_id],
    )
    .await?;
    let count = |key: &str| counted.as_ref().map_or(0, |r| number(r, key));
    let mut check = MergeCheck::default();
    check.moves.insert("submissions".to_owned(), count("submissions"));
    check.moves.insert("checkouts".to_owned(), count("checkouts"));
    Ok(check)
}

pub async fn follow_submission_merge(ctx: &Ctx, place: &Place, merge: &RecordMerge) -> Result<(), Error> {
    if merge.kind != "contact" {
        return Ok(());
    }
    let db = db_of(ctx)?;
    let found = rows(
        db,
        "SELECT id, deleted_at, version::text AS version FROM sites_submissions WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 ORDER BY id FOR UPDATE",
        params![&place.sub_account_id, &place.account_id, &merge.merged_id],
    )
    .await?;
    for row in &found {
        let id = row.string("id");
        let version = number(row, "version");
        let moved = one(
            db,
            "UPDATE sites_submissions SET contact_id = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
            params![&place.sub_account_id, &place.account_id, &id, &merge.kept_id],
        )
        .await?;
        let state = submission_state(row.str("deleted_at").as_deref());
        let mut before = state.clone();
        before["contactId"] = json!(merge.merged_id);
        let mut after = state;
        after["contactId"] = json!(merge.kept_id);
        changed(ctx, SUBMISSION_KIND, &id, Some((&before, version)), (&after, moved.map_or(version + 1, |m| number(&m, "version"))));
    }
    let waiting = rows(
        db,
        "SELECT id, version::text AS version FROM sites_form_checkouts WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 ORDER BY id FOR UPDATE",
        params![&place.sub_account_id, &place.account_id, &merge.merged_id],
    )
    .await?;
    for row in &waiting {
        let id = row.string("id");
        let version = number(row, "version");
        let moved = one(
            db,
            "UPDATE sites_form_checkouts SET contact_id = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
            params![&place.sub_account_id, &place.account_id, &id, &merge.kept_id],
        )
        .await?;
        changed(ctx, CHECKOUT_KIND, &id, Some((&json!({ "contactId": merge.merged_id }), version)), (&json!({ "contactId": merge.kept_id }), moved.map_or(version + 1, |m| number(&m, "version"))));
    }
    Ok(())
}

async fn lock_version_of(db: &Db, table: &str, place: &Place, id: &str) -> Result<Option<i64>, Error> {
    let row = one(db, &format!("SELECT version::text AS version FROM {table} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE"), params![&place.sub_account_id, &place.account_id, id]).await?;
    Ok(row.map(|r| number(&r, "version")))
}

pub struct FormTarget(pub Platform);
pub struct SubmissionTarget;
pub struct CheckoutTarget;
pub struct ThemeTarget;

#[async_trait]
impl RecordUndoTarget for FormTarget {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        lock_version_of(db, "sites_forms", place, record_id).await
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let at = one(db, "SELECT now() AS now", &[]).await?.and_then(|r| r.str("now")).unwrap_or_else(|| iso_ms(self.0.now()));
        if state.is_null() {
            let touched = one(db, "UPDATE sites_forms SET version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version", params![&place.sub_account_id, &place.account_id, record_id]).await?;
            return Ok(Restored { version: touched.map_or(1, |r| number(&r, "version")), ..Restored::default() });
        }
        Ok(Restored { version: save_form(db, place, record_id, state, &at).await?, ..Restored::default() })
    }
}

#[async_trait]
impl RecordUndoTarget for SubmissionTarget {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        lock_version_of(db, "sites_submissions", place, record_id).await
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let row = if state.is_null() {
            one(db, "UPDATE sites_submissions SET deleted_at = now(), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version", params![&place.sub_account_id, &place.account_id, record_id]).await?
        } else {
            let deleted_at = state.get("deletedAt").filter(|v| !v.is_null()).cloned().map_or(Param::Null, |v| Param::from(&v));
            let contact_id = state.get("contactId").filter(|v| !v.is_null()).cloned().map_or(Param::Null, |v| Param::from(&v));
            one(
                db,
                "UPDATE sites_submissions SET deleted_at = $4::timestamptz, contact_id = coalesce($5::uuid, contact_id), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
                &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(record_id), deleted_at, contact_id],
            )
            .await?
        };
        let Some(row) = row else { return Err(Error::other(format!("submission {record_id} is gone"))) };
        Ok(Restored { version: number(&row, "version"), ..Restored::default() })
    }
}

#[async_trait]
impl RecordUndoTarget for CheckoutTarget {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        lock_version_of(db, "sites_form_checkouts", place, record_id).await
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let Some(contact_id) = state.get("contactId").and_then(Value::as_str) else {
            return Err(Error::other(format!("a waiting form checkout's line names no Contact to put back ({record_id})")));
        };
        let row = one(
            db,
            "UPDATE sites_form_checkouts SET contact_id = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
            params![&place.sub_account_id, &place.account_id, record_id, contact_id],
        )
        .await?;
        let Some(row) = row else { return Err(Error::other(format!("waiting form checkout {record_id} is gone"))) };
        Ok(Restored { version: number(&row, "version"), ..Restored::default() })
    }
}

#[async_trait]
impl RecordUndoTarget for ThemeTarget {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        lock_version_of(db, "sites_form_themes", place, record_id).await
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        if state.is_null() {
            let gone = one(db, "UPDATE sites_form_themes SET deleted_at = now(), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version", params![&place.sub_account_id, &place.account_id, record_id]).await?;
            return Ok(Restored { version: gone.map_or(1, |r| number(&r, "version")), ..Restored::default() });
        }
        let row = one(
            db,
            "UPDATE sites_form_themes SET name = $4, tokens = $5, deleted_at = NULL, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(record_id), Param::from(&state["name"]), Param::json(&state["tokens"])],
        )
        .await?;
        Ok(Restored { version: row.map_or(1, |r| number(&r, "version")), ..Restored::default() })
    }
}

pub fn form_undo_targets(platform: &Platform) -> Vec<(&'static str, Arc<dyn RecordUndoTarget>)> {
    vec![(FORM_KIND, Arc::new(FormTarget(platform.clone()))), (SUBMISSION_KIND, Arc::new(SubmissionTarget)), (CHECKOUT_KIND, Arc::new(CheckoutTarget)), (THEME_KIND, Arc::new(ThemeTarget))]
}

const ANSWERS_ENTRY: &str = "form";

pub async fn answers_timeline(ctx: &Ctx, place: &Place, subject: &TimelineSubject) -> Result<Vec<TimelineEntry>, Error> {
    if subject.record.kind != "contact" || !subject.types.iter().any(|t| t == ANSWERS_ENTRY) {
        return Ok(Vec::new());
    }
    let found = rows(
        db_of(ctx)?,
        "SELECT s.id, s.unused, f.project_id, f.name, s.updated_at AS finished_at FROM sites_submissions s
       JOIN sites_forms f ON f.sub_account_id = s.sub_account_id AND f.account_id = s.account_id AND f.id = s.form_id
      WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.contact_id = $3 AND s.status = 'finished' AND s.deleted_at IS NULL
      ORDER BY s.updated_at DESC, s.id DESC LIMIT 200",
        params![&place.sub_account_id, &place.account_id, &subject.record.id],
    )
    .await?;
    let name_hidden = ctx.visibility.hidden_fields.iter().any(|f| matches!(f.as_str(), "name" | "firstName" | "lastName"));
    Ok(found
        .iter()
        .map(|s| {
            let unused = s.value("unused");
            let other = unused.as_array().into_iter().flatten().filter_map(|u| u["reason"].as_str()).find(|r| !name_hidden && r.starts_with(crate::tools::submit::OTHER_NAME));
            let form = madops_base::shared::js::slice(&format!("Submitted {}", s.string("name")), 0, Some(140));
            let summary = other.map_or_else(|| form.clone(), |other| format!("{form}. {other}"));
            TimelineEntry { id: format!("{ANSWERS_ENTRY}:{}:{}", s.string("project_id"), s.string("id")), type_: ANSWERS_ENTRY.to_owned(), at: s.string("finished_at"), ref_id: Some(s.string("id")), field: None, summary }
        })
        .collect())
}
