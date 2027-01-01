// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use madops_base::context::{Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::json::same_value;
use madops_base::record::{
    EXAMPLE_ID, FILTER, FilterEnv, FilterEnvOptions, ID, Place, RECORD_KIND, Reader, SMART_LIST, SMART_LIST_COLUMNS, SORT, SmartListRow, Sort, acting_user, changed, check_fields, db_of, fields_read, filter_env, filter_read,
    forbidden, invalid, is_admin, list_out, list_viewer, load_smart_list, needs_a_value, not_found, one, owner_of, place_of, record_tool, require_staff, row_version, rows, saved_filter_env, sees_list, text,
    to_smart_list, without_value,
};
use madops_base::shared::js;
use madops_base::tool::{ActionClass, Permission, RoleAction, TakesAway, Tool, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::types::Records;
use madops_base::json::strings;

async fn visible_list(ctx: &Ctx, place: &Place, id: &str, lock: bool) -> Result<SmartListRow, Error> {
    match load_smart_list(db_of(ctx)?, place, id, lock).await? {
        Some(list) if sees_list(&list, &list_viewer(&ctx.tenant, None)) => Ok(list),
        _ => Err(not_found().into()),
    }
}

async fn may_change(ctx: &Ctx, place: &Place, list: &SmartListRow) -> Result<(), Error> {
    if acting_user(&ctx.tenant).as_deref() == Some(list.owner_id.as_str()) {
        return Ok(());
    }
    if is_admin(ctx, place, None).await? {
        return Ok(());
    }
    Err(forbidden("Only the User who saved this smart list, or an Admin, may change it. Save your own copy instead.", None).into())
}

async fn shown_out(ctx: &Ctx, place: &Place, list: &SmartListRow) -> Result<Value, Error> {
    let mut out = list_out(list);
    if let Some(filter) = &list.filter {
        out["filter"] = filter_read(fields_read(ctx, place, &list.kind).await?.as_ref(), filter);
    }
    Ok(out)
}

fn log(ctx: &Ctx, before: Option<&SmartListRow>, after: &SmartListRow) {
    let was = before.map(|b| (list_out(b), b.version));
    changed(ctx, "smart-list", &after.id, was.as_ref().map(|(v, n)| (v, *n)), (&list_out(after), after.version));
}

async fn name_free(db: &Db, place: &Place, owner_id: &str, kind: &str, name: &str, except: Option<&str>) -> Result<(), Error> {
    let clash = one(
        db,
        "SELECT id, name FROM smart_lists WHERE sub_account_id = $1 AND account_id = $2 AND owner_id = $3 AND kind = $4 AND lower(name) = lower($5) AND deleted_at IS NULL",
        &[text(&place.sub_account_id), text(&place.account_id), text(owner_id), text(kind), text(name)],
    )
    .await?;
    if let Some(clash) = clash {
        if Some(clash.string("id").as_str()) != except {
            return Err(invalid("name", format!("You already have a smart list named \"{}\".", clash.string("name"))).into());
        }
    }
    Ok(())
}

fn saved(row: Option<madops_base::db::Row>) -> Result<SmartListRow, Error> {
    row.as_ref().map(to_smart_list).ok_or_else(|| Error::other("Cannot read properties of undefined (reading 'id')"))
}

async fn save(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let owner_id = owner_of(&ctx.tenant)?;
    let id = input.get("id").and_then(Value::as_str);
    let name = input.get("name").and_then(Value::as_str).unwrap_or("").to_owned();
    let kind = input.get("kind").and_then(Value::as_str).unwrap_or("contact").to_owned();
    let filter = input.get("filter").cloned().unwrap_or(Value::Null);
    let columns = strings(input.get("columns"));
    let sort: Vec<Value> = input.get("sort").and_then(Value::as_array).cloned().unwrap_or_default();
    let columns_value = json!(columns);
    let sort_value = Value::Array(sort.clone());
    let env = filter_env(db, &place, &kind, Reader::Context(&ctx), FilterEnvOptions::default()).await?;
    let stored = match id {
        None => None,
        Some(id) => load_smart_list(db, &place, id, false).await?,
    };
    let keeps_filter = stored.as_ref().is_some_and(|s| same_value(s.filter.as_ref().unwrap_or(&Value::Null), &filter));
    let sorts: Vec<Sort> = sort.iter().map(Sort::from_value).collect();
    let env = if keeps_filter { saved_filter_env(&env) } else { env };
    let broken = check_fields(&env, Some(&filter).filter(|f| !f.is_null()), &columns, &sorts, "filter")?;
    if !broken.is_empty() {
        return Err(invalid("filter", format!("These fields were deleted: {}.", broken.join(", "))).into());
    }
    let known = stored.as_ref().and_then(|s| s.filter.as_ref()).map(without_value).unwrap_or_default();
    if let Some(lacking) = without_value(&filter).into_iter().find(|lacking| !known.iter().any(|kept| same_value(kept, lacking))) {
        let word = |key: &str| lacking.get(key).and_then(Value::as_str).unwrap_or("");
        return Err(needs_a_value(word("op"), word("field")).into());
    }
    let Some(id) = id else {
        name_free(db, &place, &owner_id, &kind, &name, None).await?;
        let made = one(
            db,
            &format!(
                "INSERT INTO smart_lists (sub_account_id, account_id, id, kind, name, owner_id, filter, columns, sort)
           VALUES ($1, $2, $3, $4, $5, $6, $7::jsonb, $8::jsonb, $9::jsonb) RETURNING {SMART_LIST_COLUMNS}"
            ),
            &[
                text(&place.sub_account_id),
                text(&place.account_id),
                text(new_id()),
                text(&kind),
                text(&name),
                text(&owner_id),
                Param::json(&filter),
                Param::json(&columns_value),
                Param::json(&sort_value),
            ],
        )
        .await?;
        let list = saved(made)?;
        log(&ctx, None, &list);
        return Ok(list_out(&list));
    };
    let before = visible_list(&ctx, &place, id, true).await?;
    may_change(&ctx, &place, &before).await?;
    if before.kind != kind {
        return Err(invalid("kind", "A smart list keeps its kind; save a new one instead.").into());
    }
    name_free(db, &place, &before.owner_id, &before.kind, &name, Some(&before.id)).await?;
    let same = before.name == name
        && same_value(before.filter.as_ref().unwrap_or(&Value::Null), &filter)
        && same_value(&json!(before.columns), &columns_value)
        && same_value(&Value::Array(before.sort.clone()), &sort_value);
    if same {
        return Ok(kept(&ctx, list_out(&before)));
    }
    let row = one(
        db,
        &format!(
            "UPDATE smart_lists SET name = $4, filter = $5::jsonb, columns = $6::jsonb, sort = $7::jsonb, version = version + 1
         WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING {SMART_LIST_COLUMNS}"
        ),
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(&before.id),
            text(&name),
            Param::json(&filter),
            Param::json(&columns_value),
            Param::json(&sort_value),
        ],
    )
    .await?;
    let after = saved(row)?;
    log(&ctx, Some(&before), &after);
    Ok(list_out(&after))
}

async fn share(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = visible_list(&ctx, &place, input.get("id").and_then(Value::as_str).unwrap_or(""), true).await?;
    may_change(&ctx, &place, &before).await?;
    let given = strings(input.get("userIds"));
    for (i, user_id) in given.iter().enumerate() {
        require_staff(db, &place, user_id, &format!("userIds.{i}")).await?;
    }
    let mut seen = HashSet::new();
    let mut user_ids: Vec<String> = given.into_iter().filter(|id| seen.insert(id.clone()) && *id != before.owner_id).collect();
    user_ids.sort_by(|a, b| js::cmp16(a, b));
    let whole = input.get("wholeSubAccount").and_then(Value::as_bool).unwrap_or(false);
    if same_value(&json!(user_ids), &json!(before.shared_user_ids)) && whole == before.shared_sub_account {
        return Ok(kept(&ctx, shown_out(&ctx, &place, &before).await?));
    }
    let row = one(
        db,
        &format!(
            "UPDATE smart_lists SET shared_user_ids = $4::uuid[], shared_sub_account = $5, version = version + 1
         WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING {SMART_LIST_COLUMNS}"
        ),
        &[text(&place.sub_account_id), text(&place.account_id), text(&before.id), Param::array(&user_ids), Param::from(whole)],
    )
    .await?;
    let after = saved(row)?;
    log(&ctx, Some(&before), &after);
    shown_out(&ctx, &place, &after).await
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = visible_list(&ctx, &place, input.get("id").and_then(Value::as_str).unwrap_or(""), true).await?;
    may_change(&ctx, &place, &before).await?;
    let row = one(
        db,
        &format!("UPDATE smart_lists SET deleted_at = now(), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING {SMART_LIST_COLUMNS}"),
        &[text(&place.sub_account_id), text(&place.account_id), text(&before.id)],
    )
    .await?;
    let after = saved(row)?;
    log(&ctx, Some(&before), &after);
    shown_out(&ctx, &place, &after).await
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let found = rows(
        db,
        &format!(
            "SELECT {SMART_LIST_COLUMNS} FROM smart_lists WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND ($3::text IS NULL OR kind = $3)
           AND (owner_id = $4 OR shared_sub_account OR $4 = ANY (shared_user_ids))
         ORDER BY lower(name), id"
        ),
        &[text(&place.sub_account_id), text(&place.account_id), input.get("kind").and_then(Value::as_str).map_or(Param::Null, text), Param::from(acting_user(&ctx.tenant))],
    )
    .await?;
    let mut read: HashMap<String, Option<FilterEnv>> = HashMap::new();
    let mut lists = Vec::new();
    for list in found.iter().map(to_smart_list) {
        let mut out = list_out(&list);
        if let Some(filter) = &list.filter {
            if !read.contains_key(&list.kind) {
                read.insert(list.kind.clone(), fields_read(&ctx, &place, &list.kind).await?);
            }
            out["filter"] = filter_read(read.get(&list.kind).and_then(Option::as_ref), filter);
        }
        lists.push(out);
    }
    Ok(json!({ "smartLists": lists }))
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let list = visible_list(&ctx, &place, input.get("id").and_then(Value::as_str).unwrap_or(""), false).await?;
    shown_out(&ctx, &place, &list).await
}

pub fn tools(_records: &Arc<Records>) -> Vec<Tool> {
    let view = Permission { module: "contacts", action: RoleAction::View };
    let save = record_tool(Tool {
        name: "records.smart-lists.save",
        title: "Save a smart list",
        description: "Saves the current filters, columns and sort of a list of Records as a named smart list, private to the caller until shared. With an id, changes that smart list.",
        input: z::object([
            ("id", ID.clone().optional()),
            ("name", z::string().trim().min(1)),
            ("kind", RECORD_KIND.clone().default(json!("contact"))),
            ("filter", FILTER.clone().nullable().default(Value::Null)),
            ("columns", z::array(z::string()).default(json!([]))),
            ("sort", z::array(SORT.clone()).default(json!([]))),
        ]),
        output: SMART_LIST.clone(),
        tables: vec!["smart_lists"],
        action_class: ActionClass::Reversible,
        permission: view,
        examples: vec![json!({ "name": "VIP clients", "filter": { "field": "tags", "op": "is", "value": "vip" }, "columns": ["email"] })],
        handler: handler(save),
        ..Tool::default()
    });
    let share = record_tool(Tool {
        name: "records.smart-lists.share",
        title: "Share a smart list",
        description: "Shares a smart list with chosen Users or the whole Sub-account (both empty makes it private). Each sees only the Records their own Role lets them see.",
        input: z::object([
            ("id", ID.clone()),
            ("userIds", z::array(ID.clone()).default(json!([]))),
            ("wholeSubAccount", z::boolean().default(json!(false)).describe("Share with every User of the Sub-account.")),
        ]),
        output: SMART_LIST.clone(),
        tables: vec!["smart_lists"],
        action_class: ActionClass::Reversible,
        permission: view,
        examples: vec![json!({ "id": EXAMPLE_ID, "userIds": [EXAMPLE_ID] })],
        handler: handler(share),
        ..Tool::default()
    });
    let remove = record_tool(Tool {
        name: "records.smart-lists.delete",
        title: "Delete a smart list",
        description: "Deletes a smart list for everyone it is shared with. No Record changes.",
        input: z::object([("id", ID.clone())]),
        output: SMART_LIST.clone(),
        tables: vec!["smart_lists"],
        action_class: ActionClass::Reversible,
        takes_away: TakesAway::Yes,
        permission: view,
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(remove),
        ..Tool::default()
    });
    let list = record_tool(Tool {
        name: "records.smart-lists.list",
        title: "List smart lists",
        description: "The caller's smart lists and those shared with them, optionally of one kind.",
        input: z::object([("kind", RECORD_KIND.clone().optional())]),
        output: z::object([("smartLists", z::array(SMART_LIST.clone()))]),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: view,
        examples: vec![json!({ "kind": "contact" })],
        handler: handler(list),
        ..Tool::default()
    });
    let get = record_tool(Tool {
        name: "records.smart-lists.get",
        title: "Get a smart list",
        description: "One smart list the caller owns or that is shared with them.",
        input: z::object([("id", ID.clone())]),
        output: SMART_LIST.clone(),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: view,
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(get),
        ..Tool::default()
    });
    vec![save, share, remove, list, get]
}

pub async fn restore_smart_list(db: &Db, place: &Place, id: &str, state: Option<&Map<String, Value>>) -> Result<i64, Error> {
    let Some(state) = state else {
        let row = one(
            db,
            "UPDATE smart_lists SET deleted_at = now(), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version",
            &[text(&place.sub_account_id), text(&place.account_id), text(id)],
        )
        .await?;
        return Ok(row.as_ref().map_or(0, |r| row_version(r, "version")));
    };
    let present = |key: &str| state.get(key).filter(|v| !v.is_null());
    let shared = present("sharedWith").cloned().unwrap_or_else(|| json!({ "userIds": [], "subAccount": false }));
    let row = one(
        db,
        "UPDATE smart_lists SET name = $4, filter = $5::jsonb, columns = $6::jsonb, sort = $7::jsonb, shared_user_ids = $8::uuid[],
       shared_sub_account = $9, deleted_at = $10, version = version + 1
     WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version",
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(id),
            Param::from_value(state.get("name").unwrap_or(&Value::Null)),
            Param::json(present("filter").unwrap_or(&Value::Null)),
            Param::json(present("columns").unwrap_or(&json!([]))),
            Param::json(present("sort").unwrap_or(&json!([]))),
            Param::from_value(shared.get("userIds").unwrap_or(&Value::Null)),
            Param::from_value(shared.get("subAccount").unwrap_or(&Value::Null)),
            Param::from_value(present("deletedAt").unwrap_or(&Value::Null)),
        ],
    )
    .await?;
    Ok(row.as_ref().map_or(0, |r| row_version(r, "version")))
}
