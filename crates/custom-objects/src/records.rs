// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::context::{ChangeLine, Ctx};
use madops_base::db::{Db, database_now};
use madops_base::error::Error;
use madops_base::indexmap::{IndexMap, IndexSet};
use madops_base::js::js_keys;
use madops_base::json::{JsonObject, iso_ms, stringify};
use madops_base::params;
use madops_base::record::{
    FieldDef, Place, RecordInfo, RecordUndoTarget, Restored, SharedState, StateChange, VisibleOptions, can_see, db_of, find_records, hidden_keys, invalid,
    load_fields, lock_key, lock_records, not_found, one, place_of, require_kind_right, rows, save_states, state_of, tag_out, tags_by_ids, values_by_key,
    visible_record,
};
use madops_base::seams::search::{Keyset, KeysetKind, SearchPlace, SearchSource, SourceIndex};
use madops_base::shared::js::{cmp16, to_lower, trim};
use madops_base::tool::RoleAction;
use madops_base::visibility::RecordVisibility;
use serde_json::{Value, json};
use std::collections::BTreeSet;

use crate::objects::{Object, load, object_id_of};
use crate::string;

pub const RECORD_LINE: &str = "object-record";

pub async fn visible(ctx: &Ctx, p: &Place, id: &str, lock: bool, trash: bool) -> Result<(RecordInfo, Object), Error> {
    let record = visible_record(ctx, p, id, VisibleOptions { lock, trash }).await?;
    let id = object_id_of(&record.kind).ok_or_else(not_found)?;
    let object = load(db_of(ctx)?, p, id, false).await?.ok_or_else(not_found)?;
    Ok((record, object))
}

fn shown_name<'a>(object: &Object, record: &'a RecordInfo, defs: &[FieldDef], hidden: &BTreeSet<String>) -> Option<&'a str> {
    let def = defs.iter().find(|d| d.id == object.name_field_id)?;
    if hidden.contains(&def.key) {
        return None;
    }
    Some(record.fields.get(&def.id).and_then(Value::as_str).unwrap_or(""))
}

pub async fn replay(mut saved: Value, ctx: Ctx) -> Result<Value, Error> {
    let p = place_of(&ctx.tenant)?;
    let (record, object) = visible(&ctx, &p, string(&saved["id"]), false, true).await?;
    let defs = load_fields(db_of(&ctx)?, &p, Some(&record.kind), Default::default()).await?;
    let hidden = hidden_keys(&defs, &ctx.visibility);
    if shown_name(&object, &record, &defs, &hidden).is_none()
        && let Some(map) = saved.as_object_mut()
    {
        map.remove("name");
    }
    if let Some(fields) = saved["fields"].as_object_mut() {
        fields.retain(|key, _| !hidden.contains(key));
    }
    Ok(saved)
}

pub async fn read(ctx: &Ctx, p: &Place, object: &Object, ids: &[String], extra: Option<&IndexMap<String, JsonObject>>) -> Result<Vec<Value>, Error> {
    let found = find_records(db_of(ctx)?, p, ids, false).await?;
    let records: Vec<_> = ids.iter().filter_map(|id| found.get(id)).collect();
    describe(ctx, p, object, &records, extra).await
}

pub async fn describe(
    ctx: &Ctx,
    p: &Place,
    object: &Object,
    records: &[&RecordInfo],
    extra: Option<&IndexMap<String, JsonObject>>,
) -> Result<Vec<Value>, Error> {
    if records.is_empty() {
        return Ok(vec![]);
    }
    let db = db_of(ctx)?;
    let kind = object.kind();
    let defs = load_fields(db, p, Some(&kind), Default::default()).await?;
    let hidden = hidden_keys(&defs, &ctx.visibility);
    let ids: IndexSet<_> = records.iter().flat_map(|r| r.tag_ids.iter().cloned()).collect();
    let tags: IndexMap<_, _> = tags_by_ids(db, p, &ids.into_iter().collect::<Vec<_>>(), false)
        .await?
        .iter()
        .filter(|t| t.deleted_at.is_none())
        .map(|t| (t.id.clone(), tag_out(t)))
        .collect();
    let mut out = Vec::new();
    for record in records.iter().filter(|r| r.kind == kind) {
        let mut fields = values_by_key(&defs, &record.fields, &hidden);
        if let Some(more) = extra.and_then(|m| m.get(&record.id)) {
            fields.extend(more.clone());
        }
        let tags: Vec<_> = record.tag_ids.iter().filter_map(|id| tags.get(id)).collect();
        let mut row = json!({
            "id": record.id, "objectId": object.id, "kind": record.kind, "version": record.version,
            "ownerId": record.owner_id, "followerIds": record.follower_ids, "tags": tags, "fields": fields,
            "createdAt": record.created_at, "deletedAt": record.deleted_at,
        });
        if let Some(name) = shown_name(object, record, &defs, &hidden) {
            row["name"] = json!(name);
        }
        out.push(row);
    }
    Ok(out)
}

pub fn shown(value: &Value) -> String {
    value.as_str().map(str::to_owned).unwrap_or_else(|| stringify(value))
}

pub fn describe_values(defs: &[FieldDef], fields: &JsonObject, hidden: &BTreeSet<String>) -> String {
    let values = values_by_key(defs, fields, hidden);
    js_keys(&values)
        .into_iter()
        .filter(|key| !values[*key].is_null())
        .map(|key| format!("{key} {}", shown(&values[key])))
        .collect::<Vec<_>>()
        .join("; ")
}

pub async fn value_holder(db: &Db, p: &Place, object: &Object, def: &FieldDef, value: &Value, except: &[String]) -> Result<Option<String>, Error> {
    let field = &def.id;
    let choices = def.type_ == "multiple-choice";
    let key = if let Some(items) = value.as_array().filter(|_| choices) {
        let mut selected: Vec<_> = items.iter().map(string).collect();
        selected.sort_unstable_by(|a, b| cmp16(a, b));
        stringify(&json!(selected))
    } else if let Some(s) = value.as_str() {
        to_lower(trim(s))
    } else {
        stringify(value)
    };
    lock_key(db, &["custom-objects.unique", &p.sub_account_id, field, &key]).await?;
    let found = one(db, "SELECT s.record_id AS id FROM record_state s JOIN records r ON r.sub_account_id = s.sub_account_id AND r.account_id = s.account_id AND r.id = s.record_id AND r.deleted_at IS NULL
     WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.kind = $3 AND s.fields ? $4
       AND CASE WHEN $7 THEN (s.fields -> $4) @> $5::text::jsonb AND (s.fields -> $4) <@ $5::text::jsonb
                WHEN jsonb_typeof(s.fields -> $4) = 'string' THEN lower(btrim(s.fields ->> $4)) = $5
                ELSE (s.fields -> $4)::text = $5 END
       AND NOT (s.record_id = ANY ($6::uuid[]))
     LIMIT 1", params![&p.sub_account_id, &p.account_id, object.kind(), field, key, except, choices]).await?;
    Ok(found.map(|r| r.string("id")))
}

pub fn seen(ctx: &Ctx, record: &RecordInfo) -> bool {
    can_see(ctx, Some(&record.id), record.owner_id.as_deref(), &record.follower_ids)
}

pub async fn refuse_taken(
    ctx: &Ctx,
    p: &Place,
    object: &Object,
    defs: &[FieldDef],
    values: &JsonObject,
    except: &[String],
    path: &str,
) -> Result<(), Error> {
    let db = db_of(ctx)?;
    for field in &object.unique {
        let Some(def) = defs.iter().find(|d| &d.id == field) else { continue };
        let Some(value) = values.get(field).filter(|v| !v.is_null() && *v != "") else {
            continue;
        };
        let Some(holder) = value_holder(db, p, object, def, value, except).await? else {
            continue;
        };
        let records = find_records(db, p, std::slice::from_ref(&holder), false).await?;
        let shown = shown(value);
        let field = &def.name;
        let message = if let Some(record) = records.get(&holder).filter(|r| seen(ctx, r)) {
            let name = shown_name(object, record, defs, &hidden_keys(defs, &ctx.visibility))
                .filter(|s| !s.is_empty())
                .unwrap_or("another Record");
            format!("The {field} \"{shown}\" is taken: {name} ({holder}) has it, and {field} is unique.")
        } else {
            format!("The {field} \"{shown}\" is taken by another {}, and {field} is unique.", object.singular)
        };
        return Err(invalid(format!("{path}.{}", def.key), message).into());
    }
    Ok(())
}

pub fn snapshot(object_id: &str, state: &SharedState) -> Value {
    let mut out = json!({"objectId": object_id});
    if let (Some(map), Value::Object(values)) = (out.as_object_mut(), state_of(state).to_json()) {
        map.extend(values);
    }
    out
}

pub async fn save(db: &Db, p: &Place, record: RecordInfo, next: SharedState, defs: &[FieldDef]) -> Result<Vec<ChangeLine>, Error> {
    save_states(
        db,
        p,
        &[StateChange { record, next }],
        &|_| {
            let defs = defs.to_vec();
            Box::pin(async move { Ok(defs) })
        },
        Default::default(),
    )
    .await
}

pub struct RecordUndo;

#[async_trait]
impl RecordUndoTarget for RecordUndo {
    async fn may_undo(&self, ctx: &Ctx, p: &Place, id: &str) -> Result<(), Error> {
        if let Some(record) = find_records(db_of(ctx)?, p, &[id.to_owned()], false).await?.get(id) {
            require_kind_right(ctx, p, &record.kind, RoleAction::Edit, None, None).await?;
        }
        Ok(())
    }

    async fn lock_version(&self, db: &Db, p: &Place, id: &str) -> Result<Option<i64>, Error> {
        Ok(lock_records(db, p, &[id.to_owned()]).await?.get(id).copied())
    }

    async fn restore(&self, db: &Db, p: &Place, id: &str, state: &Value, _: Option<&Value>, _: Option<&Ctx>) -> Result<Restored, Error> {
        let record = find_records(db, p, &[id.to_owned()], true)
            .await?
            .shift_remove(id)
            .ok_or_else(|| Error::other(format!("the Record {id} is gone")))?;
        let mut next = state_of(&record.shared());
        if state.is_null() {
            if next.deleted_at.is_none() {
                next.deleted_at = Some(iso_ms(database_now(db).await?));
            }
        } else {
            let saved = SharedState::from_json(state);
            if state.get("ownerId").is_some() {
                next.owner_id = saved.owner_id;
            }
            if !state["followerIds"].is_null() {
                next.follower_ids = saved.follower_ids;
            }
            if !state["tagIds"].is_null() {
                next.tag_ids = saved.tag_ids;
            }
            if !state["fields"].is_null() {
                next.fields = saved.fields;
            }
            next.deleted_at = saved.deleted_at;
        }
        let defs = load_fields(db, p, Some(&record.kind), Default::default()).await?;
        let version = record.version;
        let lines = save(db, p, record, next, &defs).await?;
        let version = match lines.first() {
            Some(line) => line.version_after,
            None => one(
                db,
                "UPDATE records SET version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version",
                params![&p.sub_account_id, &p.account_id, id],
            )
            .await?
            .and_then(|row| row.i64("version"))
            .unwrap_or(version + 1),
        };
        Ok(Restored {
            version,
            ..Restored::default()
        })
    }

    async fn describe(&self, db: &Db, p: &Place, id: &str, visibility: &RecordVisibility) -> Result<Option<String>, Error> {
        let Some(record) = find_records(db, p, &[id.to_owned()], false).await?.shift_remove(id) else {
            return Ok(Some("it is gone".into()));
        };
        let defs = load_fields(db, p, Some(&record.kind), Default::default()).await?;
        Ok(Some(format!(
            "it is now {}",
            describe_values(&defs, &record.fields, &hidden_keys(&defs, visibility))
        )))
    }
}

pub struct RecordSearch;

#[async_trait]
impl SearchSource for RecordSearch {
    fn index(&self) -> SourceIndex {
        SourceIndex::Records
    }
    fn takes(&self, kind: &str) -> bool {
        kind == RECORD_LINE
    }

    async fn documents(&self, db: &Db, place: &SearchPlace, _: &str, ids: &[String], hidden: &[String]) -> Result<Vec<JsonObject>, Error> {
        let p = Place::new(&place.sub_account_id, &place.account_id);
        let found = rows(
            db,
            "SELECT id, kind FROM records WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])",
            params![&p.sub_account_id, &p.account_id, ids],
        )
        .await?;
        let mut by_kind: IndexMap<String, Vec<String>> = IndexMap::new();
        for row in found {
            by_kind.entry(row.string("kind")).or_default().push(row.string("id"));
        }
        let mut docs = vec![];
        for (kind, ids) in by_kind {
            docs.extend(madops_base::record::record_documents(db, &p, &kind, &ids, hidden).await?);
        }
        Ok(docs)
    }

    async fn every(&self, _: &Db, _: Option<&Keyset>, _: i64, _: Option<&str>) -> Result<Vec<KeysetKind>, Error> {
        Ok(vec![])
    }
}
