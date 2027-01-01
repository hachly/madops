// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::context::{ChangeLine, Ctx};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::json::{JsonObject, same_value};
use madops_base::record::{
    EXAMPLE_ID, ID, LoadFields, PRINCIPALS, Place, RecordUndoTarget, Restored, acting_user, configuration, db_of, derived_id, hidden_keys, invalid, load_fields, not_found, one, owner_of, place_of,
    record_tool, rows, text,
};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::rules::{load_settings, log_settings, settings_out, write_settings};
use crate::schemas::layout;
use crate::store::KIND;
use crate::tools::verify::{CHECK_SETTINGS_TOOL, email_verification};

pub const LAYOUT_KIND: &str = "contact-layout";

#[derive(Clone, Debug, PartialEq)]
struct LayoutState {
    folders: Vec<Value>,
    field_keys: Vec<String>,
    saved: bool,
}

impl LayoutState {
    fn to_json(&self) -> Value {
        json!({ "folders": self.folders, "fieldKeys": self.field_keys, "saved": self.saved })
    }
}

struct LayoutRow {
    id: String,
    state: LayoutState,
    version: i64,
}

fn layout_id(place: &Place, user_id: &str) -> String {
    derived_id(&["contact-layout", &place.account_id, &place.sub_account_id, user_id])
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().map(|l| l.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default()
}

async fn load_layout(db: &Db, place: &Place, user_id: &str, lock: bool) -> Result<LayoutRow, Error> {
    if lock {
        db.query(
            "INSERT INTO contact_layouts (sub_account_id, account_id, id, user_id) VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
            &[text(&place.sub_account_id), text(&place.account_id), text(layout_id(place, user_id)), text(user_id)],
        )
        .await?;
    }
    let row = one(
        db,
        &format!(
            "SELECT id, folders, field_keys, saved, version FROM contact_layouts WHERE sub_account_id = $1 AND account_id = $2 AND user_id = $3 {}",
            if lock { "FOR UPDATE" } else { "" }
        ),
        &[text(&place.sub_account_id), text(&place.account_id), text(user_id)],
    )
    .await?;
    Ok(match row {
        Some(row) => LayoutRow {
            id: row.string("id"),
            state: LayoutState { folders: row.value("folders").as_array().cloned().unwrap_or_default(), field_keys: strings(&row.value("field_keys")), saved: row.bool("saved").unwrap_or(false) },
            version: row.i64("version").unwrap_or(0),
        },
        None => LayoutRow { id: layout_id(place, user_id), state: LayoutState { folders: Vec::new(), field_keys: Vec::new(), saved: false }, version: 0 },
    })
}

async fn write_layout(db: &Db, place: &Place, id: &str, layout: &LayoutState) -> Result<i64, Error> {
    let row = one(
        db,
        "UPDATE contact_layouts SET folders = $4, field_keys = $5, saved = $6, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version",
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(id),
            Param::json(&Value::Array(layout.folders.clone())),
            Param::json(&json!(layout.field_keys)),
            text(layout.saved.to_string()),
        ],
    )
    .await?;
    Ok(row.and_then(|r| r.i64("version")).unwrap_or(0))
}

pub struct LayoutUndo;

#[async_trait]
impl RecordUndoTarget for LayoutUndo {
    fn right(&self) -> Option<(String, RoleAction)> {
        Some(("contacts".to_owned(), RoleAction::View))
    }

    async fn may_undo(&self, ctx: &Ctx, place: &Place, record_id: &str) -> Result<(), Error> {
        let row = one(
            db_of(ctx)?,
            "SELECT user_id FROM contact_layouts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            &[text(&place.sub_account_id), text(&place.account_id), text(record_id)],
        )
        .await?;
        match row {
            Some(row) if row.str("user_id") == acting_user(&ctx.tenant) => Ok(()),
            _ => Err(not_found().into()),
        }
    }

    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        let row = one(
            db,
            "SELECT version FROM contact_layouts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE",
            &[text(&place.sub_account_id), text(&place.account_id), text(record_id)],
        )
        .await?;
        Ok(row.map(|r| r.i64("version").unwrap_or(0)))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let layout = LayoutState {
            folders: state.get("folders").and_then(Value::as_array).cloned().unwrap_or_default(),
            field_keys: state.get("fieldKeys").map(strings).unwrap_or_default(),
            saved: state.get("saved").and_then(Value::as_bool).unwrap_or(false),
        };
        Ok(Restored { version: write_layout(db, place, record_id, &layout).await?, ..Restored::default() })
    }
}

async fn live_folders(db: &Db, place: &Place) -> Result<Vec<String>, Error> {
    let found = rows(
        db,
        "SELECT id FROM field_folders WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3 AND deleted_at IS NULL ORDER BY is_default DESC, position, id",
        &[text(&place.sub_account_id), text(&place.account_id), text(KIND)],
    )
    .await?;
    Ok(found.iter().map(|r| r.string("id")).collect())
}

fn folder_id(f: &Value) -> &str {
    f.get("id").and_then(Value::as_str).unwrap_or("")
}

fn applied(layout: &LayoutState, live: &[String]) -> Value {
    let kept: Vec<Value> = if layout.saved { layout.folders.iter().filter(|f| live.iter().any(|id| id == folder_id(f))).cloned().collect() } else { Vec::new() };
    let mut folders = kept.clone();
    for id in live {
        if !kept.iter().any(|f| folder_id(f) == id) {
            folders.push(json!({ "id": id, "hidden": false }));
        }
    }
    json!({ "folders": folders, "saved": layout.saved })
}

fn object(value: Value) -> Option<JsonObject> {
    match value {
        Value::Object(map) => Some(map),
        _ => Some(Map::new()),
    }
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = load_settings(db, &place, true).await?;
    let duplicates = input.get("duplicates").and_then(Value::as_str).unwrap_or(&before.duplicates).to_owned();
    let match_first = input.get("matchFirst").and_then(Value::as_str).unwrap_or(&before.match_first).to_owned();
    if duplicates == before.duplicates && match_first == before.match_first {
        ctx.activity.keep();
        return Ok(settings_out(&before));
    }
    let version = write_settings(db, &place, &duplicates, &match_first).await?;
    let mut after = before.clone();
    after.duplicates = duplicates.clone();
    after.match_first = match_first.clone();
    after.version = version;
    log_settings(&ctx, &before, &after);
    Ok(json!({ "duplicates": duplicates, "matchFirst": match_first }))
}

async fn get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let mut out = settings_out(&load_settings(db_of(&ctx)?, &place_of(&ctx.tenant)?, false).await?);
    let verification = email_verification(&ctx).await?;
    out["emailVerification"] = json!({ "available": verification.0, "priceMicros": verification.1 });
    Ok(out)
}

async fn layout_set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let user_id = owner_of(&ctx.tenant)?;
    let live = live_folders(db, &place).await?;
    let given: Vec<Value> = input.get("folders").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut seen: Vec<String> = Vec::new();
    for (i, f) in given.iter().enumerate() {
        let id = folder_id(f);
        if !live.iter().any(|l| l == id) {
            return Err(invalid(format!("folders.{i}.id"), format!("There is no field folder {id}.")).into());
        }
        if seen.iter().any(|s| s == id) {
            return Err(invalid(format!("folders.{i}.id"), format!("The folder {id} is named twice.")).into());
        }
        seen.push(id.to_owned());
    }
    let field_keys = input.get("fieldKeys").map(strings).unwrap_or_default();
    if !field_keys.is_empty() {
        let defs = load_fields(db, &place, Some(KIND), LoadFields::default()).await?;
        let hidden = hidden_keys(&defs, &ctx.visibility);
        for (i, key) in field_keys.iter().enumerate() {
            if hidden.contains(key) || !defs.iter().any(|d| &d.key == key) {
                return Err(invalid(format!("fieldKeys.{i}"), format!("There is no field \"{key}\".")).into());
            }
        }
    }
    let before = load_layout(db, &place, &user_id, true).await?;
    let next = LayoutState {
        folders: given.iter().map(|f| json!({ "id": folder_id(f), "hidden": f.get("hidden").and_then(Value::as_bool).unwrap_or(false) })).collect(),
        field_keys,
        saved: true,
    };
    if same_value(&before.state.to_json(), &next.to_json()) {
        ctx.activity.keep();
        return Ok(applied(&before.state, &live));
    }
    let version = write_layout(db, &place, &before.id, &next).await?;
    ctx.activity.change(ChangeLine::new(LAYOUT_KIND, &before.id, object(before.state.to_json()), object(next.to_json()), Some(before.version), version));
    Ok(applied(&next, &live))
}

fn layout_owners() -> Vec<PrincipalKind> {
    PRINCIPALS.into_iter().filter(|kind| *kind != PrincipalKind::App).collect()
}

async fn layout_get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let user_id = owner_of(&ctx.tenant)?;
    Ok(applied(&load_layout(db, &place, &user_id, false).await?.state, &live_folders(db, &place).await?))
}

pub fn settings_tools() -> Vec<Tool> {
    let rules = || z::object([("duplicates", z::enumeration(&["allowed", "not-allowed"])), ("matchFirst", z::enumeration(&["email", "phone"]))]);
    let update = record_tool(Tool {
        name: "contacts.settings.update",
        title: "Set the duplicate rules",
        description: "Whether two Contacts may hold the same email or phone in this Sub-account, and which an upsert or import matches first. A new Sub-account allows duplicates and matches email first.",
        input: z::object([("duplicates", z::enumeration(&["allowed", "not-allowed"]).optional()), ("matchFirst", z::enumeration(&["email", "phone"]).optional())]),
        output: rules(),
        tables: vec!["contact_settings"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "contacts", action: RoleAction::ManageSettings },
        copy: configuration(),
        examples: vec![json!({ "duplicates": "not-allowed" }), json!({ "matchFirst": "phone" }), json!({ "duplicates": "allowed", "matchFirst": "email" })],
        handler: handler(update),
        ..Tool::default()
    });

    let get = record_tool(Tool {
        name: "contacts.settings.get",
        title: "Read the duplicate rules",
        description: "Whether two Contacts may hold the same email or phone in this Sub-account, and which an upsert or import matches first; and whether email verification is available here (contacts.emails.verify, an import's verifyEmails), with its price per address in millionths of USD.",
        input: z::object([]),
        output: rules().extend([("emailVerification", z::object([("available", z::boolean()), ("priceMicros", z::number().int().nullable())]))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "contacts", action: RoleAction::View },
        includes: vec![CHECK_SETTINGS_TOOL],
        examples: vec![json!({})],
        handler: handler(get),
        ..Tool::default()
    });

    let layout_set = record_tool(Tool {
        name: "contacts.layout.set",
        title: "Arrange your Contact page",
        description: "Your own Contact page layout: field folders in order, each shown or hidden. Folders you leave out follow in their default order. It never changes what other Users see, and it cannot show fields your Role hides.",
        input: z::object([
            ("folders", z::array(z::object([("id", ID.clone()), ("hidden", z::boolean().default(false))])).max(200)),
            ("fieldKeys", z::array(z::string()).max(500).optional()),
        ]),
        output: layout(),
        tables: vec!["contact_layouts"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "contacts", action: RoleAction::View },
        examples: vec![json!({ "folders": [] }), json!({ "folders": [{ "id": EXAMPLE_ID, "hidden": true }] })],
        principals: layout_owners(),
        handler: handler(layout_set),
        ..Tool::default()
    });

    let layout_get = record_tool(Tool {
        name: "contacts.layout.get",
        title: "Read your Contact page layout",
        description: "Your Contact page layout as it applies now: your folders in your order, those deleted since left out, the rest after them. saved says whether you saved one; until then the default applies.",
        input: z::object([]),
        output: layout(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "contacts", action: RoleAction::View },
        examples: vec![json!({})],
        principals: layout_owners(),
        handler: handler(layout_get),
        ..Tool::default()
    });

    vec![update, get, layout_set, layout_get]
}
