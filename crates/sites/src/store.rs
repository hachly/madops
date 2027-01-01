// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::Platform;
use madops_base::context::{BusinessEventInput, ChangeLine, Ctx};
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::json::{JsonObject, iso_ms, same_value};
use madops_base::params;
use madops_base::record::state::{RecordUndoTarget, Restored, UndoItem};
use madops_base::record::{ACCOUNT_PLAN_LIMIT, Place, TRASH_DAYS, changed, json_object, not_found, one, refuse_undo_past_account_plan, rows};
use serde_json::{Value, json};

use crate::format::{Files, SITE_TYPES};
use crate::visitors::consent::{CONNECTED_SINCE, connected_since};
use crate::webinars::tell_moved;

pub const MODULE: &str = "sites";
pub const PROJECT_KIND: &str = "sites-project";
pub const LIVE_KIND: &str = "sites-project-live";
pub const SETTINGS_KIND: &str = "sites-project-settings";
const DAY: i64 = 86_400_000;

#[derive(Clone, Debug)]
pub struct ProjectRow {
    pub id: String,
    pub name: String,
    pub type_: String,
    pub draft_version: i64,
    pub last_version: i64,
    pub live: Value,
    pub site_key: String,
    pub origin: Value,
    pub settings: Value,
    pub row_version: i64,
    pub live_version: i64,
    pub created_at: String,
    pub updated_at: String,
    pub deleted_at: Option<String>,
    pub purge_at: Option<String>,
    pub files: Files,
    pub form_id: Option<String>,
    pub form_name: Option<String>,
    pub published: bool,
    pub domain: Option<String>,
    pub saved_at: String,
    pub saved_by_kind: String,
    pub saved_by_id: String,
    pub on_behalf_of: Option<String>,
}

pub fn number(row: &Row, column: &str) -> i64 {
    row.i64(column).unwrap_or(0)
}

impl ProjectRow {
    pub fn from_row(row: &Row) -> Self {
        Self {
            id: row.string("id"),
            name: row.string("name"),
            type_: row.string("type"),
            draft_version: number(row, "draft_version"),
            last_version: number(row, "last_version"),
            live: row.value("live"),
            site_key: row.string("site_key"),
            origin: row.value("origin"),
            settings: row.value("settings"),
            row_version: number(row, "row_version"),
            live_version: number(row, "live_version"),
            created_at: row.string("created_at"),
            updated_at: row.string("updated_at"),
            deleted_at: row.str("deleted_at"),
            purge_at: row.str("purge_at"),
            files: match row.value("files") {
                Value::Object(files) => files,
                _ => JsonObject::new(),
            },
            form_id: row.str("form_id"),
            form_name: row.str("form_name"),
            published: row.bool("published").unwrap_or(false),
            domain: row.str("domain"),
            saved_at: row.string("saved_at"),
            saved_by_kind: row.string("saved_by_kind"),
            saved_by_id: row.string("saved_by_id"),
            on_behalf_of: row.str("on_behalf_of"),
        }
    }
}

pub const SELECT: &str = "SELECT p.id, p.name, p.type, p.draft_version, p.last_version, p.live, p.site_key, p.origin, p.settings, p.version::text AS row_version, p.live_version::text AS live_version,
    p.created_at, p.updated_at, p.deleted_at, p.purge_at, v.files, v.saved_at, v.saved_by_kind, v.saved_by_id, v.on_behalf_of,
    f.id AS form_id, f.name AS form_name, p.deleted_at IS NULL AND (p.live IS NOT NULL OR (f.open AND f.live IS NOT NULL)) AS published,
    (SELECT CASE WHEN d.root_mode = 'redirect-to-www' THEN 'www.' || d.host ELSE d.host END FROM sites_domains d
      WHERE d.sub_account_id = p.sub_account_id AND d.account_id = p.account_id AND d.project_id = p.id AND d.status = 'verified' ORDER BY d.created_at LIMIT 1) AS domain
  FROM sites_projects p
  LEFT JOIN sites_forms f ON f.sub_account_id = p.sub_account_id AND f.account_id = p.account_id AND f.project_id = p.id
  JOIN sites_versions v ON v.sub_account_id = p.sub_account_id AND v.account_id = p.account_id AND v.project_id = p.id AND v.version = p.draft_version";

pub fn present(at: &str) -> String {
    format!("p.purged_at IS NULL AND (p.purge_at IS NULL OR p.purge_at > {at})")
}

#[derive(Clone, Copy, Debug, Default)]
pub struct LoadOptions {
    pub lock: bool,
    pub trash: bool,
}

pub async fn load_project(db: &Db, place: &Place, id: &str, now: &str, options: LoadOptions) -> Result<Option<ProjectRow>, Error> {
    if options.lock {
        db.query("SELECT 1 FROM sites_projects WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", params![&place.sub_account_id, &place.account_id, id]).await?;
    }
    let sql = format!(
        "{SELECT} WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.id = $3 AND {} {}",
        present("$4::timestamptz"),
        if options.trash { "" } else { "AND p.deleted_at IS NULL" }
    );
    Ok(one(db, &sql, params![&place.sub_account_id, &place.account_id, id, now]).await?.as_ref().map(ProjectRow::from_row))
}

pub async fn require_project(db: &Db, place: &Place, id: &str, now: &str, options: LoadOptions) -> Result<ProjectRow, Error> {
    load_project(db, place, id, now, options).await?.ok_or_else(|| not_found().into())
}

pub struct ListFilter {
    pub types: Option<Vec<String>>,
    pub published: Option<bool>,
    pub search: Option<String>,
    pub trash: bool,
    pub inserts: Option<String>,
}

pub async fn list_projects(db: &Db, place: &Place, now: &str, filter: &ListFilter, limit: i64, offset: i64) -> Result<Vec<ProjectRow>, Error> {
    let sql = format!(
        "SELECT * FROM ({SELECT} WHERE p.sub_account_id = $1 AND p.account_id = $2 AND {}
       AND (p.deleted_at IS NOT NULL) = $4
       AND ($5::text[] IS NULL OR p.type = ANY ($5::text[]))
       AND ($7::text IS NULL OR coalesce(f.name, p.name) ILIKE '%' || $7 || '%')
       AND ($8::text IS NULL OR f.draft::text ~* $8 OR f.live::text ~* $8)) AS p
     WHERE $6::boolean IS NULL OR p.published = $6
     ORDER BY {}, p.id DESC LIMIT {} OFFSET {offset}",
        present("$3::timestamptz"),
        if filter.trash { "p.deleted_at DESC" } else { "p.updated_at DESC" },
        limit + 1
    );
    let types = filter.types.as_ref().map_or(Param::Null, |types| Param::array(types));
    let found = rows(db, &sql, &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(now), Param::from(filter.trash), types, Param::from(filter.published), Param::from(filter.search.clone()), Param::from(filter.inserts.clone())]).await?;
    Ok(found.iter().map(ProjectRow::from_row).collect())
}

pub fn state_of(row: &ProjectRow) -> Value {
    json!({
        "name": row.name,
        "type": row.type_,
        "draftVersion": row.draft_version,
        "lastVersion": row.last_version,
        "live": row.live,
        "origin": row.origin,
        "deletedAt": row.deleted_at,
        "purgeAt": row.purge_at,
    })
}

pub fn purge_at_from(now: i64) -> String {
    iso_ms(now + TRASH_DAYS * DAY)
}

#[derive(Clone, Debug)]
pub struct VersionRow {
    pub version: i64,
    pub name: String,
    pub files: Files,
    pub note: String,
    pub changed: Vec<String>,
    pub restored_from: Option<i64>,
    pub saved_by_kind: String,
    pub saved_by_id: String,
    pub on_behalf_of: Option<String>,
    pub saved_at: String,
}

impl VersionRow {
    fn from_row(row: &Row) -> Self {
        Self {
            version: number(row, "version"),
            name: row.string("name"),
            files: match row.value("files") {
                Value::Object(files) => files,
                _ => JsonObject::new(),
            },
            note: row.string("note"),
            changed: row.value("changed").as_array().map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default(),
            restored_from: row.i64("restored_from"),
            saved_by_kind: row.string("saved_by_kind"),
            saved_by_id: row.string("saved_by_id"),
            on_behalf_of: row.str("on_behalf_of"),
            saved_at: row.string("saved_at"),
        }
    }
}

pub async fn versions_of(db: &Db, place: &Place, project_id: &str, limit: i64, offset: i64) -> Result<Vec<VersionRow>, Error> {
    let sql = format!(
        "SELECT version, name, '{{}}'::jsonb AS files, note, changed, restored_from, saved_by_kind, saved_by_id, on_behalf_of, saved_at FROM sites_versions
     WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND deleted_at IS NULL ORDER BY version DESC LIMIT {} OFFSET {offset}",
        limit + 1
    );
    Ok(rows(db, &sql, params![&place.sub_account_id, &place.account_id, project_id]).await?.iter().map(VersionRow::from_row).collect())
}

pub async fn version_of(db: &Db, place: &Place, project_id: &str, version: i64) -> Result<Option<VersionRow>, Error> {
    let found = one(
        db,
        "SELECT version, name, files, note, changed, restored_from, saved_by_kind, saved_by_id, on_behalf_of, saved_at FROM sites_versions
     WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND version = $4 AND deleted_at IS NULL",
        params![&place.sub_account_id, &place.account_id, project_id, version],
    )
    .await?;
    Ok(found.as_ref().map(VersionRow::from_row))
}

#[derive(Clone, Debug)]
pub struct Publisher {
    pub kind: String,
    pub id: String,
    pub on_behalf_of: Option<String>,
}

impl Publisher {
    pub fn to_json(&self) -> Value {
        json!({ "kind": self.kind, "id": self.id, "onBehalfOf": self.on_behalf_of })
    }
}

pub struct NewVersion<'a> {
    pub version: i64,
    pub name: &'a str,
    pub files: &'a Files,
    pub note: &'a str,
    pub changed: &'a [String],
    pub restored_from: Option<i64>,
    pub by: &'a Publisher,
    pub at: &'a str,
}

pub async fn check_storage(db: &Db, place: &Place, project_id: &str, files: &Files, reserve: bool) -> Result<(), Error> {
    let stored = one(
        db,
        "SELECT sites_storage_problem($1,$2,$3,sites_stored_bytes($4::jsonb),$5) AS problem",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(project_id), Param::json(&Value::Object(files.clone())), Param::from(reserve)],
    )
    .await?;
    if let Some(problem) = stored.and_then(|r| r.str("problem")) {
        return Err(crate::save::refuse_one("files", problem));
    }
    Ok(())
}

pub async fn insert_version(db: &Db, place: &Place, project_id: &str, v: &NewVersion<'_>) -> Result<(), Error> {
    if v.files.contains_key("static.upload") {
        check_storage(db, place, project_id, v.files, true).await?;
    }
    db.query(
        "INSERT INTO sites_versions (sub_account_id, account_id, project_id, version, name, files, note, changed, restored_from, saved_by_kind, saved_by_id, on_behalf_of, saved_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)",
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::from(project_id),
            Param::from(v.version),
            Param::from(v.name),
            Param::json(&Value::Object(v.files.clone())),
            Param::from(v.note),
            Param::array(v.changed),
            Param::from(v.restored_from),
            Param::from(v.by.kind.as_str()),
            Param::from(v.by.id.as_str()),
            Param::from(v.by.on_behalf_of.clone()),
            Param::from(v.at),
        ],
    )
    .await?;
    Ok(())
}

pub fn json_param(value: &Value) -> Param {
    if value.is_null() { Param::Null } else { Param::json(value) }
}

pub async fn insert_project(db: &Db, place: &Place, id: &str, site_key: &str, state: &Value, now: &str) -> Result<(), Error> {
    db.query(
        "INSERT INTO sites_projects (sub_account_id, account_id, id, name, type, draft_version, last_version, live, site_key, origin, created_at, updated_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $11)",
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::from(id),
            Param::from(&state["name"]),
            Param::from(&state["type"]),
            Param::from(&state["draftVersion"]),
            Param::from(&state["lastVersion"]),
            json_param(&state["live"]),
            Param::from(site_key),
            Param::json(&state["origin"]),
            Param::from(now),
        ],
    )
    .await?;
    Ok(())
}

pub fn draft_of(state: &Value) -> Value {
    json!({
        "name": state["name"],
        "type": state["type"],
        "draftVersion": state["draftVersion"],
        "lastVersion": state["lastVersion"],
        "origin": state["origin"],
        "deletedAt": state["deletedAt"],
        "purgeAt": state["purgeAt"],
    })
}

pub async fn save_project(db: &Db, place: &Place, id: &str, state: &Value, now: &str) -> Result<i64, Error> {
    let row = one(
        db,
        "UPDATE sites_projects SET name = $4, type = $5, draft_version = $6, last_version = greatest(last_version, $7, $6), origin = $8,
       deleted_at = $9, purge_at = $10, updated_at = greatest($11::timestamptz, updated_at + interval '1 millisecond'), settings = coalesce($12, settings), version = version + 1
     WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::from(id),
            Param::from(&state["name"]),
            Param::from(&state["type"]),
            Param::from(&state["draftVersion"]),
            Param::from(&state["lastVersion"]),
            Param::json(&state["origin"]),
            Param::from(&state["deletedAt"]),
            Param::from(&state["purgeAt"]),
            Param::from(now),
            json_param(&state["settings"]),
        ],
    )
    .await?;
    let Some(row) = row else { return Err(Error::other(format!("sites project {id} vanished during the call"))) };
    Ok(number(&row, "version"))
}

pub async fn require_serving(db: &Db, key: &str) -> Result<(), Error> {
    db.query("SELECT pg_advisory_xact_lock(hashtextextended('sites-live:' || $1, 0))", &[Param::from(key)]).await?;
    check_suspension(db, key).await
}

pub async fn check_suspension(db: &Db, key: &str) -> Result<(), Error> {
    if !db.query("SELECT 1 FROM sites_suspensions WHERE site_key = $1 AND suspended", &[Param::from(key)]).await?.is_empty() {
        return Err(madops_base::record::forbidden("An Operator has suspended this Site.", None).into());
    }
    Ok(())
}

pub async fn publication(ctx: &Ctx, row: &ProjectRow, live: &Value) -> Result<(), Error> {
    let signals = live.get("signals").cloned().unwrap_or(json!([]));
    let notify = row.live.is_null() || crate::format::nodes(Some(&signals)).iter().any(|s| !crate::format::nodes(row.live.get("signals")).contains(s));
    let notice = if notify {
        let deps = crate::deps::deps(ctx)?;
        let place = madops_base::record::place_of(&ctx.tenant)?;
        let domains = rows(
            madops_base::record::db_of(ctx)?,
            "SELECT CASE WHEN root_mode = 'redirect-to-www' THEN 'www.' || host ELSE host END AS host FROM sites_domains
            WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND purpose = 'site' AND status = 'verified' ORDER BY host",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(row.id.as_str())],
        )
        .await?;
        let mut addresses = vec![crate::deps::site_url(&deps, &row.site_key)];
        addresses.extend(domains.iter().map(|d| format!("https://{}/", d.string("host"))));
        json!({"address": addresses.join(", "), "publisher": live["publishedBy"], "signals": signals,
               "reason": if row.live.is_null() { "Site went live" } else { "New review signal" }})
    } else {
        Value::Null
    };
    let data = json!({ "projectId": row.id, "version": live["version"], "buildId": live["buildId"], "operatorSite": notice });
    ctx.activity.event(BusinessEventInput {
        record_kind: Some(PROJECT_KIND.to_owned()),
        record_id: Some(row.id.clone()),
        ..BusinessEventInput::new("sites.project.published", data.as_object().cloned().unwrap_or_default())
    });
    Ok(())
}

pub async fn save_live(db: &Db, place: &Place, id: &str, live: &Value, now: &str) -> Result<i64, Error> {
    let row = one(
        db,
        "UPDATE sites_projects SET live = $4, live_version = live_version + 1, updated_at = greatest($5::timestamptz, updated_at + interval '1 millisecond')
     WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING live_version::text AS version",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(id), json_param(live), Param::from(now)],
    )
    .await?;
    let Some(row) = row else { return Err(Error::other(format!("sites project {id} vanished during the call"))) };
    Ok(number(&row, "version"))
}

pub async fn change_project(ctx: &Ctx, db: &Db, place: &Place, row: &ProjectRow, next: &Value, now: &str) -> Result<ProjectRow, Error> {
    let mut was = draft_of(&state_of(row));
    let mut draft = draft_of(next);
    if let Some(settings) = next.get("settings") {
        was["settings"] = row.settings.clone();
        draft["settings"] = settings.clone();
    }
    if !same_value(&was, &draft) {
        let version = save_project(db, place, &row.id, &draft, now).await?;
        changed(ctx, PROJECT_KIND, &row.id, Some((&was, row.row_version)), (&draft, version));
    }
    if !same_value(&row.live, &next["live"]) {
        let version = save_live(db, place, &row.id, &next["live"], now).await?;
        changed(ctx, LIVE_KIND, &row.id, Some((&json!({ "live": row.live }), row.live_version)), (&json!({ "live": next["live"] }), version));
    }
    load_project(db, place, &row.id, now, LoadOptions { lock: false, trash: true }).await?.ok_or_else(|| Error::other(format!("sites project {} vanished during the call", row.id)))
}

pub async fn set_settings(ctx: &Ctx, db: &Db, place: &Place, row: &ProjectRow, settings: &Value, now: &str) -> Result<(), Error> {
    let saved = one(
        db,
        "UPDATE sites_projects SET settings = $4, updated_at = greatest($5::timestamptz, updated_at + interval '1 millisecond'), version = version + 1
     WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(row.id.as_str()), Param::json(settings), Param::from(now)],
    )
    .await?;
    changed(ctx, SETTINGS_KIND, &row.id, Some((&row.settings, row.row_version)), (settings, saved.as_ref().map_or(0, |r| number(r, "version"))));
    Ok(())
}

pub async fn start_settings(db: &Db, place: &Place, id: &str, settings: &Value) -> Result<(), Error> {
    db.query(
        "UPDATE sites_projects SET settings = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(id), Param::json(settings)],
    )
    .await?;
    Ok(())
}

pub struct ProjectTarget(pub Platform);
pub struct LiveTarget(pub Platform);
pub struct SettingsTarget;

fn at(platform: &Platform) -> String {
    iso_ms(platform.now())
}

#[async_trait]
impl RecordUndoTarget for ProjectTarget {
    fn includes(&self) -> Vec<String> {
        vec![ACCOUNT_PLAN_LIMIT.to_owned()]
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        let from_trash: Vec<String> = items
            .iter()
            .filter(|i| i.was.as_ref().and_then(|was| was.as_object()).is_some_and(|was| was.get("deletedAt").is_some_and(|d| !d.is_null())))
            .map(|i| i.record_id.clone())
            .collect();
        if from_trash.is_empty() {
            return Ok(());
        }
        let db = madops_base::record::db_of(ctx)?;
        let live = |ids: Option<Vec<String>>| async move {
            let found = one(
                db,
                "SELECT count(*)::int AS n FROM sites_projects WHERE sub_account_id = $1 AND account_id = $2 AND type = ANY ($3::text[]) AND deleted_at IS NULL AND ($4::uuid[] IS NULL OR id = ANY ($4::uuid[]))",
                &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::array(&SITE_TYPES), ids.as_ref().map_or(Param::Null, |ids| Param::array(ids))],
            )
            .await?;
            Ok::<i64, Error>(found.and_then(|r| r.i64("n")).unwrap_or(0))
        };
        let back = live(Some(from_trash)).await?;
        refuse_undo_past_account_plan(ctx, &place.account_id, Some(&place.sub_account_id), "sites", back, || live(None)).await
    }

    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        let row = load_project(db, place, record_id, &at(&self.0), LoadOptions { lock: true, trash: true }).await?;
        Ok(row.map(|r| r.row_version))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let now = at(&self.0);
        let Some(row) = load_project(db, place, record_id, &now, LoadOptions { lock: true, trash: true }).await? else {
            return Err(Error::other(format!("sites project {record_id} is gone")));
        };
        let next = if state.is_null() {
            let mut draft = draft_of(&state_of(&row));
            draft["deletedAt"] = json!(row.deleted_at.clone().unwrap_or_else(|| now.clone()));
            draft["purgeAt"] = json!(row.purge_at.clone().unwrap_or_else(|| purge_at_from(self.0.now())));
            draft
        } else {
            let mut draft = draft_of(state);
            if let Some(settings) = state.get("settings") {
                draft["settings"] = put_back(settings, ctx);
            }
            draft
        };
        let last_kept = if state.is_null() { json!(0) } else { next["draftVersion"].clone() };
        db.query(
            "UPDATE sites_versions SET deleted_at = CASE WHEN version > $4 THEN coalesce(deleted_at, $5::timestamptz) ELSE NULL END
           WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND (version > $4 OR version = $4)",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(record_id), Param::from(&last_kept), Param::from(now.as_str())],
        )
        .await?;
        let version = save_project(db, place, record_id, &next, &now).await?;
        if !state.is_null() || row.live.is_null() {
            return Ok(Restored { version, ..Restored::default() });
        }
        let live_version = save_live(db, place, record_id, &Value::Null, &now).await?;
        let line = ChangeLine::new(LIVE_KIND, record_id, Some(json_object(&json!({ "live": row.live }))), Some(json_object(&json!({ "live": null }))), Some(row.live_version), live_version);
        Ok(Restored { version, also_changed: Some(vec![line]), put: None })
    }
}

#[async_trait]
impl RecordUndoTarget for LiveTarget {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        let row = load_project(db, place, record_id, &at(&self.0), LoadOptions { lock: true, trash: true }).await?;
        Ok(row.map(|r| r.live_version))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let live = if state.is_null() { Value::Null } else { state.get("live").cloned().unwrap_or(Value::Null) };
        if !live.is_null() {
            let row = require_project(db, place, record_id, &at(&self.0), LoadOptions { lock: true, trash: true }).await?;
            require_serving(db, &row.site_key).await?;
            if let Some(ctx) = ctx {
                publication(ctx, &row, &live).await?;
            }
        }
        Ok(Restored { version: save_live(db, place, record_id, &live, &at(&self.0)).await?, ..Restored::default() })
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        for item in items {
            tell_moved(ctx, place, &item.record_id).await?;
        }
        Ok(())
    }
}

fn put_back(state: &Value, ctx: Option<&Ctx>) -> Value {
    let mut settings = if state.is_null() { json!({}) } else { state.clone() };
    if connected_since(&settings).is_some() {
        settings[CONNECTED_SINCE] = json!(ctx.map(crate::deps::now_iso));
    }
    settings
}

#[async_trait]
impl RecordUndoTarget for SettingsTarget {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        let row = one(db, "SELECT version::text AS version FROM sites_projects WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", params![&place.sub_account_id, &place.account_id, record_id]).await?;
        Ok(row.map(|r| number(&r, "version")))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let settings = put_back(state, ctx);
        let row = one(
            db,
            "UPDATE sites_projects SET settings = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(record_id), Param::json(&settings)],
        )
        .await?;
        let Some(row) = row else { return Err(Error::other(format!("sites project {record_id} is gone"))) };
        Ok(Restored { version: number(&row, "version"), ..Restored::default() })
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        for item in items {
            tell_moved(ctx, place, &item.record_id).await?;
        }
        Ok(())
    }
}

pub fn undo_targets(platform: &Platform) -> Vec<(&'static str, Arc<dyn RecordUndoTarget>)> {
    vec![(PROJECT_KIND, Arc::new(ProjectTarget(platform.clone()))), (LIVE_KIND, Arc::new(LiveTarget(platform.clone()))), (SETTINGS_KIND, Arc::new(SettingsTarget))]
}
