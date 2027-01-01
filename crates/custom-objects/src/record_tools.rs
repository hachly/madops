// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::db::database_now;
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::indexmap::IndexSet;
use madops_base::json::{JsonObject, iso_ms, same_value, stringify};
use madops_base::params;
use madops_base::record::{
    ListFields, Place, QueryOptions, Sort, apply_values, changed, check_fields, check_operators, check_required, db_of, default_owner, ensure_tags, fills_in,
    find_records, forbidden, hidden_keys, invalid, json_object, linked_columns, list_counting, list_filter_env, list_key, list_viewer, load_fields,
    may_do, not_found, one, place_of, query_records, read_position, record_lines, require_kind_right, require_staff, resolve_kind, resolve_smart_list,
    state_of, tag_names, tag_out, write_position,
};
use madops_base::tenant::{INTERNAL_AGENTS, acting_user_of};
use madops_base::tool::RoleAction;
use madops_base::words::right_in_words;
use serde_json::{Value, json};
use std::collections::BTreeSet;

use crate::objects::{Object, load, object_for};
use crate::records::{RECORD_LINE, describe, describe_values, read, refuse_taken, save, snapshot, visible};
use crate::{approve_delete, string, strings};

const AGENT_DELETE_LIMIT: i64 = 100;
const DEFAULT_LIMIT: i64 = 50;

async fn read_one(ctx: &Ctx, p: &Place, object: &Object, id: &str, missing: Option<&str>) -> Result<Value, Error> {
    read(ctx, p, object, &[id.to_owned()], None)
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| match missing {
            Some(message) => Error::other(message),
            None => not_found().into(),
        })
}

fn event(ctx: &Ctx, event: &str, object: &Object, id: &str) {
    let mut business = BusinessEventInput::new(event, json_object(&json!({"objectId": object.id, "recordId": id})));
    business.record_kind = Some(object.kind());
    business.record_id = Some(id.into());
    ctx.activity.event(business);
}

pub async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let p = place_of(&ctx.tenant)?;
    let object = object_for(db, &p, string(&input["objectId"]), false).await?;
    let kind = object.kind();
    require_kind_right(&ctx, &p, &kind, RoleAction::Create, Some("custom-objects"), Some(RoleAction::Create)).await?;
    let defs = load_fields(db, &p, Some(&kind), Default::default()).await?;
    let hidden = hidden_keys(&defs, &ctx.visibility);
    let fields = apply_values(&defs, &JsonObject::new(), &json_object(&input["fields"]), &hidden, "fields")?;
    if fills_in(&ctx) {
        check_required(&defs, &fields, "fields", None)?;
    }
    refuse_taken(&ctx, &p, &object, &defs, &fields, &[], "fields").await?;
    let owner = input["ownerId"].as_str();
    if let Some(user) = owner {
        require_staff(db, &p, user, "ownerId").await?;
    }
    let names = tag_names(&strings(&input["tags"]), "tags")?;
    let id = new_id();
    db.query(
        "INSERT INTO records (sub_account_id, account_id, kind, id) VALUES ($1, $2, $3, $4)",
        params![&p.sub_account_id, &p.account_id, &kind, &id],
    )
    .await?;
    db.query(
        "INSERT INTO record_state (sub_account_id, account_id, record_id, kind) VALUES ($1, $2, $3, $4)",
        params![&p.sub_account_id, &p.account_id, &id, &kind],
    )
    .await?;
    let tags = ensure_tags(db, &p, &names, &mut |tag| {
        let mut out = tag_out(tag);
        out["deletedAt"] = json!(tag.deleted_at);
        changed(&ctx, "tag", &tag.id, None, (&out, tag.version));
    })
    .await?;
    let record = find_records(db, &p, std::slice::from_ref(&id), true)
        .await?
        .shift_remove(&id)
        .ok_or_else(|| Error::other("a new Record has no identity row"))?;
    let mut next = state_of(&record.shared());
    next.owner_id = owner.map(str::to_owned).or_else(|| default_owner(&ctx));
    next.tag_ids = tags.into_iter().map(|t| t.id).collect::<BTreeSet<_>>().into_iter().collect();
    next.fields = fields;
    let after = snapshot(&object.id, &next);
    let lines = save(db, &p, record, next, &defs).await?;
    changed(&ctx, RECORD_LINE, &id, None, (&after, lines.first().map_or(1, |l| l.version_after)));
    event(&ctx, "custom-objects.records.created", &object, &id);
    read_one(&ctx, &p, &object, &id, Some("a new Record came back empty")).await
}

pub async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let p = place_of(&ctx.tenant)?;
    let (record, object) = visible(&ctx, &p, string(&input["id"]), false, false).await?;
    describe(&ctx, &p, &object, &[&record], None)
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| not_found().into())
}

pub async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let p = place_of(&ctx.tenant)?;
    let (record, object) = visible(&ctx, &p, string(&input["id"]), true, false).await?;
    require_kind_right(&ctx, &p, &record.kind, RoleAction::Edit, Some("custom-objects"), Some(RoleAction::Edit)).await?;
    let defs = load_fields(db, &p, Some(&record.kind), Default::default()).await?;
    let hidden = hidden_keys(&defs, &ctx.visibility);
    if let Some(version) = input.get("version")
        && version.as_f64() != Some(record.version as f64)
    {
        return Err(invalid(
            "version",
            format!(
                "This Record was changed since version {}: it is now version {}, with {}. Read it again and save your change on top.",
                stringify(version),
                record.version,
                describe_values(&defs, &record.fields, &hidden)
            ),
        )
        .into());
    }
    let fields = apply_values(&defs, &record.fields, &json_object(&input["fields"]), &hidden, "fields")?;
    check_required(&defs, &fields, "fields", Some(&record.fields))?;
    let changes = fields
        .iter()
        .filter(|(id, value)| record.fields.get(*id).is_none_or(|old| !same_value(old, value)))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    refuse_taken(&ctx, &p, &object, &defs, &changes, std::slice::from_ref(&record.id), "fields").await?;
    let id = record.id.clone();
    let version = record.version;
    let mut next = state_of(&record.shared());
    let before = snapshot(&object.id, &next);
    next.fields = fields;
    let after = snapshot(&object.id, &next);
    let lines = save(db, &p, record, next, &defs).await?;
    let Some(line) = lines.first() else {
        return Ok(kept(&ctx, read_one(&ctx, &p, &object, &id, None).await?));
    };
    changed(&ctx, RECORD_LINE, &id, Some((&before, version)), (&after, line.version_after));
    event(&ctx, "custom-objects.records.updated", &object, &id);
    read_one(&ctx, &p, &object, &id, Some("an edited Record came back empty")).await
}

async fn check_limit(ctx: &Ctx, p: &Place) -> Result<(), Error> {
    let Some(sponsor) = acting_user_of(&ctx.tenant.principal) else {
        return Ok(());
    };
    if ctx.not_by_a_person() && !ctx.approved {
        let agents: Vec<_> = INTERNAL_AGENTS.iter().map(|a| a.as_str().to_owned()).collect();
        let counted = one(
            db_of(ctx)?,
            "SELECT count(*) AS n FROM activity_log
           WHERE account_id = $1 AND action = 'custom-objects.records.delete' AND on_behalf_of = $2 AND principal_kind = ANY ($3::text[])
             AND at > now() - interval '30 days' AND undo_of IS NULL",
            params![&p.account_id, sponsor, agents],
        )
        .await?;
        let done = counted.and_then(|r| r.i64("n")).unwrap_or(0);
        if done >= AGENT_DELETE_LIMIT {
            return Err(approve_delete(format!(
                "Agents acting for this User deleted {done} custom object Records in the last 30 days. The limit is {AGENT_DELETE_LIMIT}, so a person must approve each further delete."
            )));
        }
    }
    Ok(())
}

pub async fn trash(input: Value, ctx: Ctx, restore: bool) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let p = place_of(&ctx.tenant)?;
    let (record, object) = visible(&ctx, &p, string(&input["id"]), true, true).await?;
    if restore && object.deleted_at.is_some() {
        return Err(not_found().into());
    }
    require_kind_right(&ctx, &p, &record.kind, RoleAction::Delete, Some("custom-objects"), Some(RoleAction::Delete)).await?;
    if restore == record.deleted_at.is_none() {
        return Ok(kept(&ctx, read_one(&ctx, &p, &object, &record.id, None).await?));
    }
    let id = record.id.clone();
    let mut next = state_of(&record.shared());
    let (name, missing) = if restore {
        let defs = load_fields(db, &p, Some(&record.kind), Default::default()).await?;
        refuse_taken(&ctx, &p, &object, &defs, &record.fields, std::slice::from_ref(&id), "id").await?;
        next.deleted_at = None;
        ("custom-objects.records.restored", "a restored Record came back empty")
    } else {
        check_limit(&ctx, &p).await?;
        next.deleted_at = Some(iso_ms(database_now(db).await?));
        ("custom-objects.records.deleted", "a deleted Record came back empty")
    };
    let lines = save(db, &p, record, next, &[]).await?;
    record_lines(&ctx, &lines, None);
    event(&ctx, name, &object, &id);
    read_one(&ctx, &p, &object, &id, Some(missing)).await
}

pub async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let p = place_of(&ctx.tenant)?;
    let trash = input["trash"] == true;
    let object = load(db, &p, string(&input["objectId"]), false)
        .await?
        .filter(|o| o.deleted_at.is_none() || trash)
        .ok_or_else(not_found)?;
    let kind = object.kind();
    let spec = resolve_kind(db, &p, &kind).await?;
    if trash && !may_do(&ctx, &p, &spec.module, RoleAction::Delete).await? {
        return Err(forbidden(
            format!(
                "Your Role does not allow you to {}, which the trash needs.",
                right_in_words(&spec.module, "delete")
            ),
            None,
        )
        .into());
    }
    let smart = input["smartListId"].as_str();
    let given = ListFields {
        filter: input.get("filter"),
        columns: strings(&input["columns"]),
        sort: Sort::list(input.get("sort")),
        smart_list_id: smart.map(str::to_owned),
    };
    let env = list_filter_env(db, &p, &kind, &ctx, given.clone()).await?;
    let mut filter = given.filter.cloned();
    let mut sort = input["sort"].as_array().cloned().unwrap_or_default();
    let mut columns = given.columns.clone();
    let mut broken = Vec::new();
    if let Some(id) = smart {
        let viewer = list_viewer(&ctx.tenant, Some(ctx.visibility.viewer_id.clone()));
        let resolved = resolve_smart_list(db, &p, id, &viewer, &ctx.visibility)
            .await?
            .filter(|r| r.list.kind == kind)
            .ok_or_else(not_found)?
            .readable(&env)?;
        broken.extend(resolved.broken);
        if let Some(saved) = resolved.list.filter {
            filter = Some(match filter {
                Some(f) => json!({"all": [saved, f]}),
                None => saved,
            });
        }
        if sort.is_empty() {
            sort = resolved.list.sort;
        }
        columns = resolved.list.columns.into_iter().chain(columns).collect::<IndexSet<_>>().into_iter().collect();
    }
    broken.extend(check_fields(&env, given.filter, &given.columns, &given.sort, "filter")?);
    check_operators(&env, given.filter, "filter")?;
    let key = list_key(&json!({"objectId": object.id, "filter": filter, "sort": sort, "trash": trash, "smartListId": smart}));
    let position = read_position(input["cursor"].as_str(), &key)?;
    let options = QueryOptions {
        filter: filter.as_ref(),
        sort: sort.iter().map(Sort::from_value).collect(),
        limit: Some(input["limit"].as_f64().map_or(DEFAULT_LIMIT, |n| n as i64)),
        offset: Some(position.offset),
        as_of: position.as_of,
        trash,
        uncounted: list_counting(input["count"].as_bool()),
        ..Default::default()
    };
    let result = query_records(db, &env, &ctx.visibility, &options).await?;
    if !broken.is_empty() || !result.broken.is_empty() {
        return Ok(json!({"records": [], "count": 0, "cursor": null}));
    }
    let extra = linked_columns(db, &env, &result.ids, &columns).await?;
    let records = read(&ctx, &p, &object, &result.ids, Some(&extra)).await?;
    let cursor = result
        .next
        .map(|next| write_position(next.offset, &key, &next.as_of.unwrap_or_else(|| iso_ms(ctx.now()))));
    Ok(json!({"records": records, "count": result.count, "cursor": cursor}))
}
