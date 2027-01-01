// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::context::{ChangeLine, Ctx};
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::json::stringify;
use madops_base::params;
use madops_base::record::state::{RecordUndoTarget, Restored};
use madops_base::record::{Place, db_of, one, rows};
use madops_base::secrets::secrets;
use madops_base::tenant::TenantContext;
use madops_base::tool::RoleAction;
use serde_json::{Map, Value, json};

use crate::state::hide_card;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AiPlace {
    pub account_id: String,
    pub sub_account_id: Option<String>,
}

impl From<&Place> for AiPlace {
    fn from(place: &Place) -> Self {
        Self { account_id: place.account_id.clone(), sub_account_id: place.sub_account().map(str::to_owned) }
    }
}

pub fn ai_place_of(tenant: &TenantContext) -> AiPlace {
    AiPlace { account_id: tenant.account_id.clone(), sub_account_id: tenant.sub_account_id.clone() }
}

pub fn in_place(n: usize) -> String {
    format!("(sub_account_id = ${n} OR (${n}::uuid IS NULL AND sub_account_id IS NULL))")
}

pub const LOG_EXPORT: &str = "agent-log-export";

pub const ITEM_KINDS: [&str; 13] =
    ["chat", "chat-message", "preview", "assistant-settings", "project", "skill", "memory", "memory-settings", "dispatch-link", "dispatch-text", "connector", "agent-review", LOG_EXPORT];

pub fn line_kind(kind: &str) -> String {
    format!("ai.{kind}")
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub id: String,
    pub kind: String,
    pub user_id: Option<String>,
    pub parent_id: Option<String>,
    pub name: Option<String>,
    pub data: Value,
    pub version: i64,
    pub created_at: String,
    pub updated_at: String,
    pub deleted_at: Option<String>,
}

impl Item {
    pub fn text(&self, key: &str) -> Option<&str> {
        self.data.get(key).and_then(Value::as_str)
    }
}

const COLUMNS: &str = "id, kind, user_id, parent_id, name, data, version, created_at, updated_at, deleted_at";

pub fn to_item(row: &Row) -> Item {
    Item {
        id: row.string("id"),
        kind: row.string("kind"),
        user_id: row.str("user_id"),
        parent_id: row.str("parent_id"),
        name: row.str("name"),
        data: row.value("data"),
        version: row.str("version").and_then(|v| v.parse().ok()).or_else(|| row.i64("version")).unwrap_or(0),
        created_at: row.string("created_at"),
        updated_at: row.string("updated_at"),
        deleted_at: row.str("deleted_at"),
    }
}

pub async fn find_item(db: &Db, place: &AiPlace, kind: &str, id: &str, lock: bool, deleted: bool) -> Result<Option<Item>, Error> {
    let row = one(
        db,
        &format!("SELECT {COLUMNS} FROM ai_items WHERE {} AND account_id = $2 AND id = $3 AND kind = $4 {}", in_place(1), if lock { "FOR UPDATE" } else { "" }),
        params![place.sub_account_id.clone(), &place.account_id, id, kind],
    )
    .await?;
    let Some(row) = row else { return Ok(None) };
    let item = to_item(&row);
    Ok(if item.deleted_at.is_some() && !deleted { None } else { Some(item) })
}

pub async fn list_items(db: &Db, place: &AiPlace, kind: &str, where_sql: &str, values: &[Param]) -> Result<Vec<Item>, Error> {
    let mut all = vec![Param::from(place.sub_account_id.clone()), Param::from(place.account_id.as_str()), Param::from(kind)];
    all.extend_from_slice(values);
    let found =
        rows(db, &format!("SELECT {COLUMNS} FROM ai_items WHERE {} AND account_id = $2 AND kind = $3 AND deleted_at IS NULL AND ({where_sql}) ORDER BY created_at, id", in_place(1)), &all).await?;
    Ok(found.iter().map(to_item).collect())
}

fn snapshot(item: &Item) -> Map<String, Value> {
    let mut out = Map::new();
    let mut data = item.data.clone();
    if let Some(map) = data.as_object_mut() {
        map.shift_remove("job");
    }
    if item.kind == "preview" {
        hide_card(&mut data);
    }
    out.insert("data".into(), data);
    out.insert("userId".into(), item.user_id.clone().map_or(Value::Null, Value::String));
    out.insert("parentId".into(), item.parent_id.clone().map_or(Value::Null, Value::String));
    out.insert("name".into(), item.name.clone().map_or(Value::Null, Value::String));
    out.insert("deletedAt".into(), item.deleted_at.clone().map_or(Value::Null, Value::String));
    out
}

#[derive(Clone, Debug, Default)]
pub struct NewItem {
    pub kind: &'static str,
    pub data: Value,
    pub user_id: Option<String>,
    pub parent_id: Option<String>,
    pub name: Option<String>,
    pub id: Option<String>,
    pub secret_hash: Option<String>,
}

pub async fn create_item(ctx: &Ctx, input: NewItem, quiet: bool) -> Result<Item, Error> {
    let db = db_of(ctx)?;
    let place = ai_place_of(&ctx.tenant);
    let row = one(
        db,
        &format!(
            "INSERT INTO ai_items (sub_account_id, account_id, id, kind, user_id, parent_id, name, data, secret_hash, created_at, updated_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8::jsonb, $9, to_timestamp($10 / 1000.0), to_timestamp($10 / 1000.0))
     RETURNING {COLUMNS}"
        ),
        params![
            place.sub_account_id.clone(),
            &place.account_id,
            input.id.clone().unwrap_or_else(new_id),
            input.kind,
            input.user_id.clone(),
            input.parent_id.clone(),
            input.name.clone(),
            Param::Text(stringify(&input.data)),
            input.secret_hash.clone(),
            ctx.now()
        ],
    )
    .await?
    .ok_or_else(|| Error::other("ai_items insert returned no row"))?;
    let made = to_item(&row);
    if !quiet {
        record_made(ctx, &made);
    }
    Ok(made)
}

pub fn record_made(ctx: &Ctx, made: &Item) {
    ctx.activity.change(ChangeLine::new(line_kind(&made.kind), made.id.clone(), None, Some(snapshot(made)), None, made.version));
}

#[derive(Clone, Debug, Default)]
pub struct SaveOptions {
    pub deleted: Option<bool>,
    pub name: Option<Option<String>>,
    pub user_id: Option<Option<String>>,
    pub secret_hash: Option<Option<String>>,
    pub quiet: bool,
}

pub async fn save_item(ctx: &Ctx, before: &Item, data: Value, options: SaveOptions) -> Result<Item, Error> {
    let deleted = options.deleted.unwrap_or(before.deleted_at.is_some());
    let name = options.name.clone().unwrap_or_else(|| before.name.clone());
    let user_id = options.user_id.clone().unwrap_or_else(|| before.user_id.clone());
    let unchanged = same_value(&data, &before.data) && deleted == before.deleted_at.is_some() && name == before.name && user_id == before.user_id;
    if unchanged && options.secret_hash.is_none() {
        return Ok(before.clone());
    }
    let place = ai_place_of(&ctx.tenant);
    let row = one(
        db_of(ctx)?,
        &format!(
            "UPDATE ai_items SET data = $4::jsonb, name = $5, user_id = $10,
       deleted_at = CASE WHEN $6 THEN coalesce(deleted_at, to_timestamp($8 / 1000.0)) ELSE NULL END,
       secret_hash = CASE WHEN $7 THEN $9 ELSE secret_hash END,
       version = version + 1, updated_at = to_timestamp($8 / 1000.0)
     WHERE {} AND account_id = $2 AND id = $3 RETURNING {COLUMNS}",
            in_place(1)
        ),
        params![
            place.sub_account_id.clone(),
            &place.account_id,
            &before.id,
            Param::Text(stringify(&data)),
            name.clone(),
            deleted,
            options.secret_hash.is_some(),
            ctx.now(),
            options.secret_hash.clone().flatten(),
            user_id.clone()
        ],
    )
    .await?
    .ok_or_else(|| Error::other("ai_items update returned no row"))?;
    let after = to_item(&row);
    if !options.quiet && !unchanged {
        ctx.activity.change(ChangeLine::new(line_kind(&before.kind), before.id.clone(), Some(snapshot(before)), Some(snapshot(&after)), Some(before.version), after.version));
    }
    Ok(after)
}

pub async fn secret_of(db: &Db, place: &AiPlace, id: &str) -> Result<Option<String>, Error> {
    let row = one(db, &format!("SELECT secret_hash FROM ai_items WHERE {} AND account_id = $2 AND id = $3", in_place(1)), params![place.sub_account_id.clone(), &place.account_id, id]).await?;
    Ok(row.and_then(|r| r.str("secret_hash")))
}

pub fn sorted(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by(|a, b| madops_base::json::js_cmp(a, b));
            Value::Object(keys.into_iter().map(|k| (k.clone(), sorted(&map[k]))).collect())
        }
        other => other.clone(),
    }
}

pub fn same_value(a: &Value, b: &Value) -> bool {
    stringify(&sorted(a)) == stringify(&sorted(b))
}

pub fn card_input(card_id: &str) -> String {
    format!("ai.card-input.{card_id}")
}

pub async fn delete_card_inputs(db: &Db, account_id: &str, card_id: &str) -> Result<(), Error> {
    delete_sealed(db, account_id, &card_input(card_id)).await
}

pub async fn delete_sealed(db: &Db, account_id: &str, purpose: &str) -> Result<(), Error> {
    for row in db.query("SELECT id::text FROM secrets.secrets WHERE account_id = $1 AND purpose = $2", params![account_id, purpose]).await? {
        secrets::delete(db, &row.string("id")).await?;
    }
    Ok(())
}

pub struct ItemUndo {
    kind: &'static str,
}

fn sub_param(place: &Place) -> Option<String> {
    place.sub_account().map(str::to_owned)
}

#[async_trait]
impl RecordUndoTarget for ItemUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        Some(("contacts".into(), RoleAction::View))
    }

    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        let row =
            one(db, &format!("SELECT version::text FROM ai_items WHERE {} AND account_id = $2 AND id = $3 FOR UPDATE", in_place(1)), params![sub_param(place), &place.account_id, record_id]).await?;
        Ok(Some(row.and_then(|r| r.str("version")).and_then(|v| v.parse().ok()).unwrap_or(0)))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        if state.is_null() {
            let gone = one(db, &format!("DELETE FROM ai_items WHERE {} AND account_id = $2 AND id = $3 RETURNING data", in_place(1)), params![sub_param(place), &place.account_id, record_id]).await?;
            let held = gone.map(|r| r.value("data")).unwrap_or_default();
            for sealed in ["keySecretId", "accessId"].into_iter().filter_map(|key| held[key].as_str()) {
                secrets::delete(db, sealed).await?;
            }
            if self.kind == "preview" {
                delete_card_inputs(db, &place.account_id, record_id).await?;
            }
            return Ok(Restored { version: 0, ..Restored::default() });
        }
        let text = |k: &str| state.get(k).and_then(Value::as_str).map(str::to_owned);
        let row = one(
            db,
            "INSERT INTO ai_items (sub_account_id, account_id, id, kind, user_id, parent_id, name, data, deleted_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8::jsonb, $9::timestamptz)
         ON CONFLICT (account_id, id) DO UPDATE SET data = EXCLUDED.data, name = EXCLUDED.name, user_id = EXCLUDED.user_id, deleted_at = EXCLUDED.deleted_at,
           version = ai_items.version + 1, updated_at = now()
         RETURNING version::text",
            params![
                sub_param(place),
                &place.account_id,
                record_id,
                self.kind,
                text("userId"),
                text("parentId"),
                text("name"),
                Param::Text(stringify(state.get("data").filter(|d| !d.is_null()).unwrap_or(&json!({})))),
                text("deletedAt")
            ],
        )
        .await?;
        Ok(Restored { version: row.and_then(|r| r.str("version")).and_then(|v| v.parse().ok()).unwrap_or(0), ..Restored::default() })
    }
}

pub fn item_undo_targets() -> Vec<(String, Arc<dyn RecordUndoTarget>)> {
    ITEM_KINDS.iter().map(|kind| (line_kind(kind), Arc::new(ItemUndo { kind }) as Arc<dyn RecordUndoTarget>)).collect()
}

pub async fn touch_item(ctx: &Ctx, id: &str) -> Result<(), Error> {
    let place = ai_place_of(&ctx.tenant);
    db_of(ctx)?
        .query(
            &format!("UPDATE ai_items SET updated_at = to_timestamp($4 / 1000.0) WHERE {} AND account_id = $2 AND id = $3", in_place(1)),
            params![place.sub_account_id.clone(), &place.account_id, id, ctx.now()],
        )
        .await?;
    Ok(())
}
