// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::context::{ChangeLine, Ctx};
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::kit::{NewPublicToken, add_public_token};
use madops_base::visibility::RecordVisibility;
use madops_base::record::{Place, RecordUndoTarget, Restored, invalid, json_object, not_found, one, rows, text};
use rand::RngExt;
use serde_json::{Map, Value};

use crate::calendar::with_current_words;
use crate::tools::blocks::require_own_time;

pub mod kinds {
    pub const CALENDAR: &str = "calendar";
    pub const RESOURCE: &str = "calendar-resource";
    pub const SCHEDULE: &str = "calendar-schedule";
    pub const STATUS: &str = "booking-status";
    pub const GROUP: &str = "calendar-group";
    pub const MENU: &str = "calendar-menu";
    pub const LINK: &str = "calendar-link";
    pub const CONNECTION: &str = "calendar-connection";
    pub const CLASH: &str = "calendar-clash";
    pub const EXPORT: &str = "booking-export";
    pub const BLOCK: &str = "calendar-block";
    pub const HANDOVER: &str = "class-handover";
    pub const ALL: [&str; 12] = [CALENDAR, RESOURCE, SCHEDULE, STATUS, GROUP, MENU, LINK, CONNECTION, CLASH, EXPORT, BLOCK, HANDOVER];
}

pub const PAGE_TOKEN: &str = "calendars.page";
pub const CALENDAR_TOKEN: &str = "calendars.calendar";

#[derive(Clone, Debug, PartialEq)]
pub struct Obj {
    pub id: String,
    pub kind: String,
    pub slug: Option<String>,
    pub data: Value,
    pub version: i64,
    pub created_at: String,
    pub deleted_at: Option<String>,
}

impl Obj {
    pub fn str(&self, key: &str) -> Option<&str> {
        self.data.get(key).and_then(Value::as_str)
    }
}

const COLUMNS: &str = "id, kind, slug, CASE WHEN data -> 'followsBusiness' = 'true'::jsonb
    THEN data || coalesce((SELECT jsonb_build_object('timeZone', s.time_zone) FROM client_settings s WHERE s.sub_account_id = calendar_objects.sub_account_id AND s.account_id = calendar_objects.account_id AND s.time_zone <> ''), '{}'::jsonb)
    ELSE data END AS data, version, created_at, deleted_at";

fn to_obj(row: &Row) -> Obj {
    let kind = row.string("kind");
    let mut data = row.value("data");
    if kind == kinds::CALENDAR {
        with_current_words(&mut data);
    }
    Obj {
        id: row.string("id"),
        kind,
        slug: row.str("slug"),
        data,
        version: row.str("version").and_then(|v| v.parse().ok()).unwrap_or(0),
        created_at: row.string("created_at"),
        deleted_at: row.str("deleted_at"),
    }
}

pub fn slug_prefix(kind: &str) -> &'static str {
    match kind {
        kinds::CALENDAR => "c",
        kinds::GROUP => "g",
        kinds::MENU => "m",
        kinds::LINK => "l",
        _ => "x",
    }
}

pub fn new_slug(kind: &str) -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut bytes = [0u8; 24];
    rand::rng().fill(&mut bytes[..]);
    let text: String = bytes.iter().map(|b| ALPHABET[usize::from(*b) % ALPHABET.len()] as char).collect();
    format!("{}-{text}", slug_prefix(kind))
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Find {
    pub lock: bool,
    pub trash: bool,
}

pub const LOCK: Find = Find { lock: true, trash: false };

pub async fn find_object(db: &Db, place: &Place, kind: &str, id: &str, options: Find) -> Result<Option<Obj>, Error> {
    let sql = format!(
        "SELECT {COLUMNS} FROM calendar_objects WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3 AND id = $4 {}",
        if options.lock { "FOR UPDATE" } else { "" }
    );
    let Some(row) = one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(kind), text(id)]).await? else { return Ok(None) };
    let obj = to_obj(&row);
    if obj.deleted_at.is_some() && !options.trash {
        return Ok(None);
    }
    Ok(Some(obj))
}

pub async fn get_object(db: &Db, place: &Place, kind: &str, id: &str, options: Find) -> Result<Obj, Error> {
    find_object(db, place, kind, id, options).await?.ok_or_else(|| not_found().into())
}

pub async fn find_by_slug(db: &Db, place: &Place, slug: &str) -> Result<Option<Obj>, Error> {
    let sql = format!("SELECT {COLUMNS} FROM calendar_objects WHERE sub_account_id = $1 AND account_id = $2 AND slug = $3");
    Ok(one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(slug)]).await?.map(|row| to_obj(&row)))
}

pub async fn list_objects(db: &Db, place: &Place, kind: &str, trash: Option<bool>, ids: Option<&[String]>) -> Result<Vec<Obj>, Error> {
    let sql = format!(
        "SELECT {COLUMNS} FROM calendar_objects WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3
       AND {}
       AND ($4::uuid[] IS NULL OR id = ANY ($4::uuid[]))
     ORDER BY created_at, id",
        match trash {
            None => "true",
            Some(true) => "deleted_at IS NOT NULL",
            Some(false) => "deleted_at IS NULL",
        }
    );
    let found = rows(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(kind), ids.map_or(Param::Null, Param::array)]).await?;
    Ok(found.iter().map(to_obj).collect())
}

pub async fn insert_object(db: &Db, place: &Place, kind: &str, id: &str, data: &Value, slug: Option<&str>) -> Result<Obj, Error> {
    insert_object_until(db, place, kind, id, data, slug, None).await
}

pub async fn insert_object_until(db: &Db, place: &Place, kind: &str, id: &str, data: &Value, slug: Option<&str>, page_expires_at: Option<i64>) -> Result<Obj, Error> {
    let sql = format!("INSERT INTO calendar_objects (sub_account_id, account_id, kind, id, slug, data) VALUES ($1, $2, $3, $4, $5, $6::jsonb) RETURNING {COLUMNS}");
    let row = one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(kind), text(id), Param::from(slug), Param::json(data)])
        .await?
        .ok_or_else(|| Error::other("a new calendar object came back empty"))?;
    if let Some(slug) = slug {
        add_public_token(db, &NewPublicToken { kind: PAGE_TOKEN.to_owned(), value: Some(slug.to_owned()), expires_at: page_expires_at, plain: true }).await?;
    }
    if kind == kinds::CALENDAR {
        add_public_token(db, &NewPublicToken { kind: CALENDAR_TOKEN.to_owned(), value: Some(id.to_owned()), expires_at: None, plain: true }).await?;
    }
    Ok(to_obj(&row))
}

pub async fn save_object(db: &Db, place: &Place, obj: &Obj, data: &Value) -> Result<Obj, Error> {
    save_object_at(db, place, obj, data, obj.deleted_at.as_deref()).await
}

pub async fn save_object_at(db: &Db, place: &Place, obj: &Obj, data: &Value, deleted_at: Option<&str>) -> Result<Obj, Error> {
    let sql = format!(
        "UPDATE calendar_objects SET data = $4::jsonb, deleted_at = $5, version = version + 1
     WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING {COLUMNS}"
    );
    let row = one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(&obj.id), Param::json(data), Param::from(deleted_at)]).await?.ok_or_else(not_found)?;
    Ok(to_obj(&row))
}

pub fn state_of(obj: &Obj) -> Value {
    let mut out = match &obj.data {
        Value::Object(map) => map.clone(),
        _ => Map::new(),
    };
    if obj.kind == kinds::CONNECTION {
        out.retain(|key, _| !["busy", "changed"].contains(&key.as_str()));
    }
    out.insert("deletedAt".into(), obj.deleted_at.clone().map_or(Value::Null, Value::String));
    Value::Object(out)
}

pub fn log_object(ctx: &Ctx, before: Option<&Obj>, after: &Obj) {
    ctx.activity.change(ChangeLine::new(
        after.kind.clone(),
        after.id.clone(),
        before.map(|b| json_object(&state_of(b))),
        Some(json_object(&state_of(after))),
        before.map(|b| b.version),
        after.version,
    ));
}

fn version_of(row: Option<&Row>) -> i64 {
    row.and_then(|r| r.str("version")).and_then(|v| v.parse().ok()).unwrap_or(0)
}

pub struct ObjectUndo;

#[async_trait]
impl RecordUndoTarget for ObjectUndo {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        object_lock_version(db, place, record_id).await
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, ctx: Option<&Ctx>) -> Result<Restored, Error> {
        if let Some(ctx) = ctx {
            require_own_block(ctx, db, place, record_id, state).await?;
        }
        object_restore(db, place, record_id, state).await
    }

    async fn describe(&self, db: &Db, place: &Place, record_id: &str, _visibility: &RecordVisibility) -> Result<Option<String>, Error> {
        object_describe(db, place, record_id).await
    }
}

async fn require_own_block(ctx: &Ctx, db: &Db, place: &Place, id: &str, state: &Value) -> Result<(), Error> {
    let Some(me) = ctx.visibility.viewer_id.as_deref().filter(|_| ctx.visibility.only_assigned) else { return Ok(()) };
    let found = one(
        db,
        "SELECT data, (SELECT coalesce(e.on_behalf_of, e.principal_id) = $5 FROM activity_log_lines l JOIN activity_log e ON e.account_id = l.account_id AND e.id = l.entry_id
             WHERE l.account_id = $2 AND l.sub_account_id = $1 AND l.record_kind = $4 AND l.record_id = $3 ORDER BY l.version_after DESC LIMIT 1) AS by_me
           FROM calendar_objects WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND kind = $4",
        &[text(&place.sub_account_id), text(&place.account_id), text(id), text(kinds::BLOCK), text(me)],
    )
    .await?;
    let Some(found) = found else { return Ok(()) };
    let by_me = found.bool("by_me") == Some(true);
    for block in [found.value("data"), state.clone()].iter().filter(|b| b.is_object()) {
        if !by_me || block["userId"].is_string() {
            require_own_time(ctx, block)?;
        }
    }
    Ok(())
}

pub async fn object_lock_version(db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
    let row = one(db, "SELECT version FROM calendar_objects WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", &[text(&place.sub_account_id), text(&place.account_id), text(id)]).await?;
    Ok(row.map(|r| version_of(Some(&r))))
}

pub async fn object_restore(db: &Db, place: &Place, id: &str, state: &Value) -> Result<Restored, Error> {
    let Value::Object(state) = state else {
        let row = one(
            db,
            "UPDATE calendar_objects SET deleted_at = coalesce(deleted_at, now()), version = version + 1
         WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version",
            &[text(&place.sub_account_id), text(&place.account_id), text(id)],
        )
        .await?;
        return Ok(Restored { version: version_of(row.as_ref()), ..Restored::default() });
    };
    let mut data = state.clone();
    let deleted_at = data.remove("deletedAt");
    let row = one(
        db,
        "UPDATE calendar_objects SET data = $4::jsonb, deleted_at = $5, version = version + 1
       WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version, kind",
        &[text(&place.sub_account_id), text(&place.account_id), text(id), Param::json(&Value::Object(data.clone())), Param::from(deleted_at.as_ref().and_then(Value::as_str))],
    )
    .await?;
    if row.as_ref().and_then(|r| r.str("kind")).as_deref() == Some(kinds::CALENDAR) {
        restore_page_slug(db, place, id, data.get("customSlug").and_then(Value::as_str)).await?;
    }
    Ok(Restored { version: version_of(row.as_ref()), ..Restored::default() })
}

pub async fn object_describe(db: &Db, place: &Place, id: &str) -> Result<Option<String>, Error> {
    let row = one(db, "SELECT data->>'name' AS name FROM calendar_objects WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[text(&place.sub_account_id), text(&place.account_id), text(id)]).await?;
    Ok(row.and_then(|r| r.str("name")).filter(|n| !n.is_empty()).map(|name| format!("it is now \"{name}\"")))
}

pub struct Claim {
    pub taken: bool,
    pub suggestion: Option<String>,
}

pub async fn claim_page_slug(db: &Db, calendar_id: &str, slug: Option<&str>) -> Result<Claim, Error> {
    let row = one(db, "SELECT taken, suggestion FROM calendars_page_slug_claim($1, $2)", &[text(calendar_id), Param::from(slug)]).await?;
    Ok(Claim { taken: row.as_ref().and_then(|r| r.bool("taken")) == Some(true), suggestion: row.and_then(|r| r.str("suggestion")) })
}

async fn restore_page_slug(db: &Db, place: &Place, calendar_id: &str, slug: Option<&str>) -> Result<(), Error> {
    let now = one(
        db,
        "SELECT slug FROM calendar_page_slugs WHERE sub_account_id = $1 AND account_id = $2 AND calendar_id = $3 AND current",
        &[text(&place.sub_account_id), text(&place.account_id), text(calendar_id)],
    )
    .await?;
    if now.and_then(|r| r.str("slug")).as_deref() == slug {
        return Ok(());
    }
    let claim = claim_page_slug(db, calendar_id, slug).await?;
    if claim.taken {
        return Err(invalid("customSlug", format!("The custom link {} was taken in this Brand since, so it cannot be put back.", slug.unwrap_or(""))).into());
    }
    Ok(())
}

pub fn same_value(a: &Value, b: &Value) -> bool {
    madops_base::json::same_value(a, b)
}

pub async fn lock_keys(db: &Db, keys: &[String]) -> Result<(), Error> {
    let mut sorted: Vec<&String> = keys.iter().collect();
    sorted.sort_by(|a, b| madops_base::json::js_cmp(a, b));
    sorted.dedup();
    for key in sorted {
        db.query("SELECT pg_advisory_xact_lock(hashtextextended('calendars:' || $1, 0))", &[text(key)]).await?;
    }
    Ok(())
}
