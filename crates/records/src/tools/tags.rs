// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::Arc;

use madops_base::context::{Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, NeedsPerson};
use madops_base::ids::new_id;
use madops_base::kit::AGENT_BULK_LIMIT;
use madops_base::record::{
    AGENT_PRINCIPALS, EXAMPLE_ID, ID, Place, SaveOptions, StateChange, TAG, TagRow, changed, configuration, db_of, ensure_tags, find_records, invalid, kind_hidden, not_found, place_of, record_lines,
    record_tool, require_kind_right, rows, save_states, state_of, tag_names, tag_out, tags_by_ids, tags_by_name, tags_called, text, to_tag, VisibleOptions, visible_record,
};
use madops_base::shared::js;
use madops_base::tool::{ActionClass, Permission, RoleAction, SensitiveKind, TakesAway, Tool, handler};
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};

use crate::types::Records;
use madops_base::json::strings;
use madops_base::json::text_of as str_of;

fn tag_snapshot(tag: &TagRow) -> Value {
    let mut out = tag_out(tag);
    if let Value::Object(map) = &mut out {
        map.insert("deletedAt".into(), tag.deleted_at.clone().map_or(Value::Null, Value::String));
    }
    out
}

fn log_tag(ctx: &Ctx, before: Option<&TagRow>, after: &TagRow) {
    let was = before.map(|b| (tag_snapshot(b), b.version));
    changed(ctx, "tag", &after.id, was.as_ref().map(|(v, n)| (v, *n)), (&tag_snapshot(after), after.version));
}

async fn lock_tag(db: &Db, place: &Place, id: &str) -> Result<TagRow, Error> {
    let found = tags_by_ids(db, place, &[id.to_owned()], true).await?;
    match found.into_iter().next() {
        Some(tag) if tag.deleted_at.is_none() => Ok(tag),
        _ => Err(not_found().into()),
    }
}

async fn name_free(db: &Db, place: &Place, name: &str, except: Option<&str>) -> Result<(), Error> {
    let found = tags_by_name(db, place, &[name.to_owned()]).await?;
    if let Some(clash) = found.get(&js::to_lower(name)) {
        if Some(clash.id.as_str()) != except {
            return Err(invalid("name", format!("A tag named \"{}\" already exists.", clash.name)).into());
        }
    }
    Ok(())
}

pub fn record_tags() -> Schema {
    z::object([("recordId", ID.clone()), ("tags", z::array(z::string()).min(1))])
}

pub fn record_tags_out() -> Schema {
    z::object([("recordId", ID.clone()), ("tags", z::array(TAG.clone()))])
}

async fn tags_out(db: &Db, place: &Place, ids: &[String]) -> Result<Value, Error> {
    Ok(Value::Array(tags_by_ids(db, place, ids, false).await?.iter().map(tag_out).collect()))
}

async fn add(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let names = tag_names(&strings(input.get("tags")), "tags")?;
    let record = visible_record(&ctx, &place, str_of(&input, "recordId"), VisibleOptions { lock: true, trash: false }).await?;
    require_kind_right(&ctx, &place, &record.kind, RoleAction::Edit, None, None).await?;
    let tags = ensure_tags(db, &place, &names, &mut |tag| log_tag(&ctx, None, tag)).await?;
    let mut next = state_of(&record.shared());
    for tag in &tags {
        if !next.tag_ids.contains(&tag.id) {
            next.tag_ids.push(tag.id.clone());
        }
    }
    let ids = next.tag_ids.clone();
    let defs = Records::defs_of(db, &place);
    let lines = save_states(db, &place, &[StateChange { record: record.clone(), next }], &defs, SaveOptions::default()).await?;
    if lines.is_empty() {
        let out = json!({ "recordId": record.id, "tags": tags_out(db, &place, &ids).await? });
        return Ok(kept(&ctx, out));
    }
    record_lines(&ctx, &lines, None);
    Ok(json!({ "recordId": record.id, "tags": tags_out(db, &place, &ids).await? }))
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let names = tag_names(&strings(input.get("tags")), "tags")?;
    let record = visible_record(&ctx, &place, str_of(&input, "recordId"), VisibleOptions { lock: true, trash: false }).await?;
    require_kind_right(&ctx, &place, &record.kind, RoleAction::Edit, None, None).await?;
    let gone: Vec<String> = tags_called(db, &place, &names).await?.values().map(|t| t.id.clone()).collect();
    let mut next = state_of(&record.shared());
    next.tag_ids.retain(|id| !gone.contains(id));
    let ids = next.tag_ids.clone();
    let defs = Records::defs_of(db, &place);
    let lines = save_states(db, &place, &[StateChange { record: record.clone(), next }], &defs, SaveOptions::default()).await?;
    if lines.is_empty() {
        let out = json!({ "recordId": record.id, "tags": tags_out(db, &place, &ids).await? });
        return Ok(kept(&ctx, out));
    }
    record_lines(&ctx, &lines, None);
    Ok(json!({ "recordId": record.id, "tags": tags_out(db, &place, &ids).await? }))
}

fn trimmed_or_null(value: &str) -> Param {
    let trimmed = js::trim(value);
    if trimmed.is_empty() { Param::Null } else { text(trimmed) }
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let names = tag_names(&[str_of(&input, "name").to_owned()], "name")?;
    let Some(name) = names.into_iter().next() else { return Err(invalid("name", "A tag needs a name.").into()) };
    name_free(db, &place, &name, None).await?;
    let made = rows(
        db,
        "INSERT INTO tags (sub_account_id, account_id, id, name, color, category) VALUES ($1, $2, $3, $4, $5, $6)
         RETURNING id, name, color, category, version, deleted_at",
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(new_id()),
            text(&name),
            input.get("color").and_then(Value::as_str).map_or(Param::Null, text),
            input.get("category").and_then(Value::as_str).map_or(Param::Null, trimmed_or_null),
        ],
    )
    .await?;
    let tag = to_tag(made.first().ok_or_else(|| Error::other("The tag was not saved."))?);
    log_tag(&ctx, None, &tag);
    Ok(tag_out(&tag))
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = lock_tag(db, &place, str_of(&input, "id")).await?;
    let mut name = before.name.clone();
    if let Some(given) = input.get("name").and_then(Value::as_str) {
        name = tag_names(&[given.to_owned()], "name")?.into_iter().next().unwrap_or(name);
        name_free(db, &place, &name, Some(&before.id)).await?;
    }
    let color = match input.get("color") {
        None => before.color.clone(),
        Some(value) => value.as_str().map(str::to_owned),
    };
    let category = match input.get("category") {
        None => before.category.clone(),
        Some(value) => value.as_str().map(js::trim).filter(|c| !c.is_empty()).map(str::to_owned),
    };
    if name == before.name && color == before.color && category == before.category {
        return Ok(kept(&ctx, tag_out(&before)));
    }
    let saved = rows(
        db,
        "UPDATE tags SET name = $4, color = $5, category = $6, version = version + 1
         WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING id, name, color, category, version, deleted_at",
        &[text(&place.sub_account_id), text(&place.account_id), text(&before.id), text(&name), color.clone().map_or(Param::Null, text), category.clone().map_or(Param::Null, text)],
    )
    .await?;
    let after = to_tag(saved.first().ok_or_else(|| Error::other("The tag was not saved."))?);
    log_tag(&ctx, Some(&before), &after);
    Ok(tag_out(&after))
}

async fn delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = lock_tag(db, &place, str_of(&input, "id")).await?;
    let tagged: Vec<String> = rows(
        db,
        "SELECT record_id FROM record_tags WHERE sub_account_id = $1 AND account_id = $2 AND tag_id = $3 ORDER BY record_id",
        &[text(&place.sub_account_id), text(&place.account_id), text(&before.id)],
    )
    .await?
    .iter()
    .map(|r| r.string("record_id"))
    .collect();
    if tagged.len() as u64 > AGENT_BULK_LIMIT as u64 && ctx.not_by_a_person() && !ctx.approved {
        return Err(NeedsPerson {
            kind: SensitiveKind::BulkDelete,
            message: format!("This tag is on {} Records, more than {AGENT_BULK_LIMIT}, so a person must approve deleting it.", tagged.len()),
            count: None,
            cost: None,
            later: false,
        }
        .into());
    }
    let found = find_records(db, &place, &tagged, true).await?;
    let changes: Vec<StateChange> = found
        .values()
        .map(|record| {
            let mut next = state_of(&record.shared());
            next.tag_ids = record.tag_ids.iter().filter(|t| **t != before.id).cloned().collect();
            StateChange { record: record.clone(), next }
        })
        .collect();
    let defs = Records::defs_of(db, &place);
    let lines = save_states(db, &place, &changes, &defs, SaveOptions::default()).await?;
    let saved = rows(
        db,
        "UPDATE tags SET deleted_at = now(), version = version + 1
         WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING id, name, color, category, version, deleted_at",
        &[text(&place.sub_account_id), text(&place.account_id), text(&before.id)],
    )
    .await?;
    let after = to_tag(saved.first().ok_or_else(|| Error::other("The tag was not saved."))?);
    log_tag(&ctx, Some(&before), &after);
    record_lines(&ctx, &lines, None);
    Ok(json!({ "id": before.id, "removedFrom": lines.len() }))
}

async fn list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let found = rows(
        db,
        "WITH used AS MATERIALIZED (
           SELECT rt.tag_id, r.kind, count(*)::int AS n FROM record_tags rt
             JOIN records r ON r.sub_account_id = rt.sub_account_id AND r.account_id = rt.account_id AND r.id = rt.record_id AND r.deleted_at IS NULL
            WHERE rt.sub_account_id = $1 AND rt.account_id = $2
              AND (NOT $3::boolean OR ($4::uuid IS NOT NULL AND (
                EXISTS (SELECT 1 FROM record_state s WHERE s.sub_account_id = r.sub_account_id AND s.account_id = r.account_id AND s.record_id = r.id AND s.owner_id = $4::uuid)
                OR EXISTS (SELECT 1 FROM record_followers f WHERE f.sub_account_id = r.sub_account_id AND f.account_id = r.account_id AND f.record_id = r.id AND f.user_id = $4::uuid))))
            GROUP BY rt.tag_id, r.kind)
         SELECT t.id, t.name, t.color, t.category, t.version, t.deleted_at,
                (SELECT jsonb_object_agg(u.kind, u.n) FROM used u WHERE u.tag_id = t.id) AS usage,
                ARRAY(SELECT n FROM unnest(t.former_names) n WHERE public.tag_called($1, $2, n) = t.id) AS former_names
         FROM tags t WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.deleted_at IS NULL ORDER BY lower(t.name)",
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            Param::from(ctx.visibility.only_assigned),
            ctx.visibility.viewer_id.as_deref().map_or(Param::Null, text),
        ],
    )
    .await?;
    let mut hidden: HashMap<String, bool> = HashMap::new();
    for kind in found.iter().filter_map(|row| row.value("usage").as_object().cloned()).flat_map(|usage| usage.into_iter().map(|(kind, _)| kind)) {
        if !hidden.contains_key(&kind) {
            let hides = kind_hidden(&ctx, &place, &kind).await?;
            hidden.insert(kind, hides);
        }
    }
    let tags: Vec<Value> = found
        .iter()
        .map(|row| {
            let mut out = tag_out(&to_tag(row));
            let usage = match row.value("usage") {
                Value::Object(map) => Value::Object(map.into_iter().filter(|(kind, _)| hidden.get(kind) == Some(&false)).collect()),
                _ => Value::Object(Map::new()),
            };
            if let Value::Object(map) = &mut out {
                map.insert("usage".into(), usage);
                if let former @ Value::Array(names) = &row.value("former_names")
                    && !names.is_empty()
                {
                    map.insert("formerNames".into(), former.clone());
                }
            }
            out
        })
        .collect();
    Ok(json!({ "tags": tags }))
}

pub fn tools(_records: &Arc<Records>) -> Vec<Tool> {
    let add = record_tool(Tool {
        name: "records.tags.add",
        title: "Tag a Record",
        asked_as: vec!["add a tag", "tag a contact", "tag a customer"],
        description: "Use this to add tags to a Contact or other Record. A new tag name joins the Sub-account's tags (tags.list), and names match in any letter case. For an Opportunity, use opportunities.tags.add.",
        input: record_tags(),
        output: record_tags_out(),
        tables: vec!["record_tags", "record_state", "tags"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "contacts", action: RoleAction::Edit },
        principals: AGENT_PRINCIPALS.to_vec(),
        examples: vec![json!({ "recordId": EXAMPLE_ID, "tags": ["vip"] })],
        mcp_core: true,
        handler: handler(add),
        ..Tool::default()
    });
    let remove = record_tool(Tool {
        name: "records.tags.remove",
        title: "Untag a Record",
        mcp_core: true,
        description: "Use this to remove tags from a Contact or other Record. The tags stay in the Sub-account's tags (tags.list). For an Opportunity, use opportunities.tags.remove.",
        input: record_tags(),
        output: record_tags_out(),
        tables: vec!["record_tags", "record_state"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "contacts", action: RoleAction::Edit },
        principals: AGENT_PRINCIPALS.to_vec(),
        examples: vec![json!({ "recordId": EXAMPLE_ID, "tags": ["vip"] })],
        handler: handler(remove),
        ..Tool::default()
    });
    let create = record_tool(Tool {
        name: "tags.create",
        title: "Add a tag to the library",
        description: "Adds a tag to the Sub-account's tag library, with an optional colour and category.",
        input: z::object([("name", z::string().trim().min(1)), ("color", z::string().optional()), ("category", z::string().optional())]),
        output: TAG.clone(),
        tables: vec!["tags"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "contacts", action: RoleAction::ManageSettings },
        copy: configuration(),
        examples: vec![json!({ "name": "vip", "color": "gold" })],
        handler: handler(create),
        ..Tool::default()
    });
    let update = record_tool(Tool {
        name: "tags.update",
        title: "Change a tag",
        description: "Renames a tag, changes its colour, or moves it into a category (a new category name makes the category; null takes it out). Every Record with the tag shows the change.",
        input: z::object([
            ("id", ID.clone()),
            ("name", z::string().trim().min(1).optional()),
            ("color", z::string().nullable().optional()),
            ("category", z::string().nullable().optional()),
        ]),
        output: TAG.clone(),
        tables: vec!["tags"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "contacts", action: RoleAction::ManageSettings },
        copy: configuration(),
        examples: vec![json!({ "id": EXAMPLE_ID, "category": "Events" })],
        handler: handler(update),
        ..Tool::default()
    });
    let delete = record_tool(Tool {
        name: "tags.delete",
        title: "Delete a tag",
        description: "Deletes a tag from the library and takes it off every Record that has it, in one step that can be undone.",
        input: z::object([("id", ID.clone())]),
        output: z::object([("id", ID.clone()), ("removedFrom", z::number().int())]),
        tables: vec!["tags", "record_tags", "record_state"],
        action_class: ActionClass::Reversible,
        takes_away: TakesAway::Yes,
        permission: Permission { module: "contacts", action: RoleAction::ManageSettings },
        copy: configuration(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(delete),
        ..Tool::default()
    });
    let list = record_tool(Tool {
        name: "tags.list",
        title: "List tags",
        mcp_core: true,
        description: "Use this to see the Sub-account's tags, with how many Contacts and other Records carry each. A renamed tag still answers to its earlier names (formerNames).",
        input: z::object([]),
        output: z::object([("tags", z::array(TAG.clone().extend([("usage", z::record(z::string(), z::number().int())), ("formerNames", z::array(z::string()).optional())])))]),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: Permission { module: "contacts", action: RoleAction::View },
        any_role: true,
        examples: vec![json!({})],
        handler: handler(list),
        ..Tool::default()
    });
    vec![add, remove, create, update, delete, list]
}
