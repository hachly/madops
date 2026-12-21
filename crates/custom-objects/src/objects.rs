// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::context::Ctx;
use madops_base::db::{Db, Param, Row, database_now};
use madops_base::error::Error;
use madops_base::json::iso_ms;
use madops_base::params;
use madops_base::record::{
    KindSpec, Place, RecordUndoTarget, Restored, UndoItem, changed, db_of, default_folder_id, field_out, invalid, load_fields, load_folders, not_found,
    one, row_iso, row_version, rows,
};
use madops_base::shared::js::to_lower;
use madops_base::visibility::RecordVisibility;
use regex::Regex;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::{Arc, LazyLock};

use crate::strings;

pub const OBJECT_LINE: &str = "custom-object";
pub const PREFIX: &str = "custom:";

pub fn kind_of(id: &str) -> String {
    format!("{PREFIX}{id}")
}

pub fn object_id_of(kind: &str) -> Option<&str> {
    static ID: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$").unwrap());
    kind.strip_prefix(PREFIX).filter(|id| ID.is_match(id))
}

pub async fn resolve(db: Db, place: Place, kind: String) -> Result<Option<Arc<KindSpec>>, Error> {
    let Some(id) = object_id_of(&kind) else { return Ok(None) };
    let Some(row) = one(
        &db,
        "SELECT key, singular, plural, name_field_id, rights_module FROM custom_objects WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![&place.sub_account_id, &place.account_id, id],
    )
    .await?
    else {
        return Ok(None);
    };
    let field = row.string("name_field_id");
    if field.len() != 36 || !field.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f' | b'-')) {
        return Ok(None);
    }
    Ok(Some(Arc::new(KindSpec {
        module: row.string("rights_module"),
        word: to_lower(&row.string("singular")),
        words: to_lower(&row.string("plural")),
        state_name: Some(format!("(s.fields ->> '{field}')")),
        name_field_id: Some(field),
        key: Some(row.string("key")),
        ..KindSpec::default()
    })))
}

#[derive(Clone)]
pub struct Object {
    pub id: String,
    pub key: String,
    pub singular: String,
    pub plural: String,
    pub icon: Option<String>,
    pub name_field_id: String,
    pub rights_module: String,
    pub link_label_ids: Vec<String>,
    pub unique: Vec<String>,
    pub deleted_at: Option<String>,
    pub version: i64,
}

const SELECT: &str = "SELECT o.id, o.key, o.singular, o.plural, o.icon, o.name_field_id, o.rights_module, o.link_label_ids, o.deleted_at, o.version,
  ARRAY(SELECT f.field_id::text FROM custom_object_fields f WHERE f.sub_account_id = o.sub_account_id AND f.account_id = o.account_id
        AND f.object_id = o.id AND f.is_unique ORDER BY f.field_id) AS unique_ids
  FROM custom_objects o WHERE o.sub_account_id = $1 AND o.account_id = $2";

impl Object {
    fn from_row(r: &Row) -> Self {
        Self {
            id: r.string("id"),
            key: r.string("key"),
            singular: r.string("singular"),
            plural: r.string("plural"),
            icon: r.str("icon"),
            name_field_id: r.string("name_field_id"),
            rights_module: r.string("rights_module"),
            link_label_ids: strings(&r.value("link_label_ids")),
            unique: strings(&r.value("unique_ids")),
            deleted_at: row_iso(r, "deleted_at"),
            version: row_version(r, "version"),
        }
    }

    pub fn kind(&self) -> String {
        kind_of(&self.id)
    }

    fn snapshot(&self) -> Value {
        json!({"key": self.key, "singular": self.singular, "plural": self.plural, "icon": self.icon,
            "nameFieldId": self.name_field_id, "rightsModule": self.rights_module, "linkLabelIds": self.link_label_ids,
            "unique": self.unique, "deletedAt": self.deleted_at})
    }

    pub fn log(&self, ctx: &Ctx, before: Option<&Object>) {
        let was = before.map(|o| (o.snapshot(), o.version));
        changed(ctx, OBJECT_LINE, &self.id, was.as_ref().map(|(v, n)| (v, *n)), (&self.snapshot(), self.version));
    }

    pub async fn write(&self, db: &Db, place: &Place) -> Result<Self, Error> {
        db.query(
            "UPDATE custom_objects SET singular = $4, plural = $5, icon = $6, link_label_ids = $7::uuid[], deleted_at = $8, version = version + 1
            WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![
                &place.sub_account_id,
                &place.account_id,
                &self.id,
                &self.singular,
                &self.plural,
                self.icon.as_deref(),
                &self.link_label_ids,
                self.deleted_at.as_deref()
            ],
        )
        .await?;
        db.query(
            "UPDATE custom_object_fields SET is_unique = (field_id = ANY ($4::uuid[])) WHERE sub_account_id = $1 AND account_id = $2 AND object_id = $3",
            params![&place.sub_account_id, &place.account_id, &self.id, &self.unique],
        )
        .await?;
        load(db, place, &self.id, false)
            .await?
            .ok_or_else(|| Error::other(format!("the custom object {} is gone", self.id)))
    }

    pub async fn out(&self, db: &Db, place: &Place) -> Result<Value, Error> {
        let kind = self.kind();
        let defs = load_fields(db, place, Some(&kind), Default::default()).await?;
        let folders = load_folders(db, place, &kind, false).await?;
        let default_id = default_folder_id(place, &kind);
        let key = one(
            db,
            "SELECT key FROM field_definitions WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![&place.sub_account_id, &place.account_id, &self.name_field_id],
        )
        .await?
        .map(|row| row.string("key"))
        .unwrap_or_default();
        let fields: Vec<_> = defs
            .iter()
            .map(|d| {
                let mut out = field_out(d);
                out["unique"] = json!(self.unique.contains(&d.id));
                out
            })
            .collect();
        let mut names = Vec::new();
        if !folders.iter().any(|f| f.id == default_id) {
            names.push(json!({"id": default_id, "name": "General"}));
        }
        names.extend(folders.iter().map(|f| json!({"id": f.id, "name": f.name})));
        Ok(
            json!({"id": self.id, "kind": kind, "key": self.key, "singular": self.singular, "plural": self.plural, "icon": self.icon,
            "nameFieldKey": key, "rightsModule": self.rights_module, "fields": fields, "folders": names,
            "linkLabelIds": self.link_label_ids, "deletedAt": self.deleted_at}),
        )
    }
}

pub async fn load(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<Object>, Error> {
    let args = params![&place.sub_account_id, &place.account_id, id];
    if lock {
        db.query(
            "SELECT 1 FROM custom_objects WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE",
            args,
        )
        .await?;
    }
    Ok(one(db, &format!("{SELECT} AND o.id = $3"), args).await?.as_ref().map(Object::from_row))
}

pub async fn live(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<Object>, Error> {
    Ok(load(db, place, id, lock).await?.filter(|o| o.deleted_at.is_none()))
}

pub async fn object_for(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Object, Error> {
    live(db, place, id, lock).await?.ok_or_else(|| not_found().into())
}

pub async fn by_key(db: &Db, place: &Place, key: &str) -> Result<Option<Object>, Error> {
    Ok(
        one(db, &format!("{SELECT} AND o.key = $3"), params![&place.sub_account_id, &place.account_id, key])
            .await?
            .as_ref()
            .map(Object::from_row),
    )
}

pub async fn list(db: &Db, place: &Place, trash: bool) -> Result<Vec<Object>, Error> {
    let condition = if trash { "NOT NULL" } else { "NULL" };
    Ok(rows(
        db,
        &format!("{SELECT} AND o.deleted_at IS {condition} ORDER BY lower(o.plural), o.id"),
        params![&place.sub_account_id, &place.account_id],
    )
    .await?
    .iter()
    .map(Object::from_row)
    .collect())
}

pub async fn add_fields(db: &Db, place: &Place, id: &str, fields: &[(String, bool)]) -> Result<(), Error> {
    if !fields.is_empty() {
        let fields: Vec<_> = fields.iter().map(|(id, unique)| json!({"field_id": id, "is_unique": unique})).collect();
        db.query(
            "INSERT INTO custom_object_fields (sub_account_id, account_id, object_id, field_id, is_unique)
            SELECT $1, $2, $3, x.field_id, x.is_unique FROM jsonb_to_recordset($4::jsonb) AS x(field_id uuid, is_unique boolean) ON CONFLICT DO NOTHING",
            params![&place.sub_account_id, &place.account_id, id, Param::json(&Value::Array(fields))],
        )
        .await?;
    }
    Ok(())
}

pub async fn shares_values(db: &Db, place: &Place, object: &Object, field: &str, choices: bool) -> Result<bool, Error> {
    let row = one(
        db,
        "SELECT count(*) AS n FROM (SELECT CASE WHEN $5 THEN ARRAY(SELECT jsonb_array_elements_text(s.fields -> $4) ORDER BY 1)::text
            ELSE lower(btrim(s.fields ->> $4)) END AS v FROM record_state s
       JOIN records r ON r.sub_account_id = s.sub_account_id AND r.account_id = s.account_id AND r.id = s.record_id AND r.deleted_at IS NULL
       WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.kind = $3 AND s.fields ? $4 GROUP BY 1 HAVING count(*) > 1) d",
        params![&place.sub_account_id, &place.account_id, object.kind(), field, choices],
    )
    .await?;
    Ok(row.and_then(|r| r.i64("n")).unwrap_or(0) > 0)
}

pub struct ObjectUndo;

#[async_trait]
impl RecordUndoTarget for ObjectUndo {
    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        Ok(load(db, place, id, true).await?.map(|o| o.version))
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, state: &Value, _: Option<&Value>, _: Option<&Ctx>) -> Result<Restored, Error> {
        let mut object = load(db, place, id, true)
            .await?
            .ok_or_else(|| Error::other(format!("the custom object {id} is gone")))?;
        if state.is_null() {
            if object.deleted_at.is_none() {
                object.deleted_at = Some(iso_ms(database_now(db).await?));
            }
        } else {
            if let Some(s) = state["singular"].as_str() {
                object.singular = s.into();
            }
            if let Some(s) = state["plural"].as_str() {
                object.plural = s.into();
            }
            if let Some(icon) = state.get("icon") {
                object.icon = icon.as_str().map(str::to_owned);
            }
            if state["linkLabelIds"].is_array() {
                object.link_label_ids = strings(&state["linkLabelIds"]);
            }
            if state["unique"].is_array() {
                object.unique = strings(&state["unique"]);
            }
            object.deleted_at = state["deletedAt"].as_str().map(str::to_owned);
        }
        Ok(Restored {
            version: object.write(db, place).await?.version,
            ..Restored::default()
        })
    }

    async fn describe(&self, db: &Db, place: &Place, id: &str, _: &RecordVisibility) -> Result<Option<String>, Error> {
        Ok(Some(match load(db, place, id, false).await? {
            Some(o) => format!(
                "it is now {} / {}{}",
                o.singular,
                o.plural,
                if o.deleted_at.is_some() { ", in the trash" } else { "" }
            ),
            None => "it is gone".into(),
        }))
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        let db = db_of(ctx)?;
        for id in items.iter().map(|i| &i.record_id).collect::<BTreeSet<_>>() {
            let Some(o) = load(db, place, id, false).await? else { continue };
            if o.deleted_at.is_some() {
                if one(
                    db,
                    "SELECT 1 FROM records WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3 AND deleted_at IS NULL LIMIT 1",
                    params![&place.sub_account_id, &place.account_id, o.kind()],
                )
                .await?
                .is_some()
                {
                    return Err(invalid(
                        "entryId",
                        format!(
                            "This change cannot be undone: {0} has Records. Delete {0} instead, which takes its Records with it.",
                            o.plural
                        ),
                    )
                    .into());
                }
                continue;
            }
            let defs = load_fields(db, place, Some(&o.kind()), Default::default()).await?;
            for field in &o.unique {
                let def = defs.iter().find(|d| &d.id == field);
                if shares_values(db, place, &o, field, def.is_some_and(|d| d.type_ == "multiple-choice")).await? {
                    let name = def.map_or("a field", |d| d.name.as_str());
                    return Err(invalid(
                        "entryId",
                        format!(
                            "This change cannot be undone: Records of {} share values of {name}, so it cannot be unique until they differ.",
                            o.plural
                        ),
                    )
                    .into());
                }
            }
        }
        Ok(())
    }
}
