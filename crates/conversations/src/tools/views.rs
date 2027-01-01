// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{Ctx, kept};
use madops_base::db::{Db, database_now};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::json::{iso_ms, same_value};
use madops_base::record::access::{is_admin, require_staff};
use madops_base::record::util::{EXAMPLE_ID, acting_user, forbidden};
use madops_base::record::{Place, db_of, invalid, not_found, place_of, record_tool};
use madops_base::tool::{ActionClass, Permission, RoleAction, TakesAway, Tool, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::filter::{InboxTotals, unread_counts};
use crate::objects::{VIEW, change_object, load_object, log_object};
use crate::schemas::{conversation_filter, id, shared_with, view};
use crate::store::MODULE;
use crate::util::{Row, get, id_of, one_of, p, rows_of, s};

fn shared_with_of(row: &Row) -> Value {
    match get(row, "shared_with") {
        Value::Array(items) => Value::Array(items.clone()),
        Value::String(text) if text == "sub-account" => json!("sub-account"),
        _ => json!("nobody"),
    }
}

fn sees(row: &Row, me: Option<&str>) -> bool {
    if me.is_some_and(|me| get(row, "owner_id").as_str() == Some(me)) {
        return true;
    }
    match shared_with_of(row) {
        Value::String(text) => text == "sub-account",
        Value::Array(items) => me.is_some_and(|me| items.iter().any(|i| i.as_str() == Some(me))),
        _ => false,
    }
}

fn filter_of(row: &Row) -> Value {
    match get(row, "filter") {
        Value::Null => json!({}),
        other => other.clone(),
    }
}

fn view_with_count(row: &Row, unread_count: f64) -> Value {
    json!({
        "id": id_of(row),
        "name": s(row, "name"),
        "filter": filter_of(row),
        "ownerId": s(row, "owner_id"),
        "sharedWith": shared_with_of(row),
        "unreadCount": z::number_value(unread_count),
    })
}

async fn view_out(ctx: &Ctx, db: &Db, place: &Place, row: &Row) -> Result<Value, Error> {
    let counts = unread_counts(db, place, ctx, &[filter_of(row)], None).await?;
    Ok(view_with_count(row, counts.first().copied().unwrap_or(0.0)))
}

pub async fn views_for(ctx: &Ctx, db: &Db, place: &Place, totals: &InboxTotals) -> Result<Vec<Value>, Error> {
    let me = acting_user(&ctx.tenant);
    let found = rows_of(
        db,
        "SELECT * FROM conversation_views WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL ORDER BY created_at, id",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str())],
    )
    .await?;
    let visible: Vec<Row> = found.into_iter().filter(|r| sees(r, me.as_deref())).collect();
    let filters: Vec<Value> = visible.iter().map(filter_of).collect();
    let counts = unread_counts(db, place, ctx, &filters, Some(totals.clone())).await?;
    Ok(visible.iter().enumerate().map(|(i, row)| view_with_count(row, counts.get(i).copied().unwrap_or(0.0))).collect())
}

async fn changeable(ctx: &Ctx, db: &Db, place: &Place, id: &str, what: &str) -> Result<Row, Error> {
    let row = load_object(db, place, &VIEW, id, true).await?;
    let me = acting_user(&ctx.tenant);
    let Some(row) = row.filter(|r| get(r, "deleted_at").is_null() && sees(r, me.as_deref())) else {
        return Err(not_found().into());
    };
    if get(&row, "owner_id").as_str() != me.as_deref() && !is_admin(ctx, place, Some(MODULE)).await? {
        return Err(forbidden(format!("Only the User who made this view, or an Admin, may {what} it."), None).into());
    }
    Ok(row)
}

async fn name_taken(db: &Db, place: &Place, owner_id: &str, name: &str, except: Option<&str>) -> Result<(), Error> {
    let clash = one_of(
        db,
        "SELECT 1 FROM conversation_views WHERE sub_account_id = $1 AND account_id = $2 AND owner_id = $3 AND lower(name) = lower($4) AND deleted_at IS NULL AND id <> coalesce($5::uuid, gen_random_uuid())",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(owner_id), p(name), p(except.map(str::to_owned))],
    )
    .await?;
    if clash.is_some() {
        return Err(invalid("name", format!("The name \"{name}\" is taken: you already have a view called that.")).into());
    }
    Ok(())
}

fn views() -> Permission {
    Permission { module: MODULE, action: RoleAction::View }
}

async fn save(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some(me) = acting_user(&ctx.tenant) else {
        return Err(forbidden("Views belong to a User; this principal has none.", None).into());
    };
    let name = input.get("name").and_then(Value::as_str).unwrap_or_default().to_owned();
    let filter = input.get("filter").cloned().unwrap_or_else(|| json!({}));
    let Some(view_id) = input.get("id").and_then(Value::as_str) else {
        name_taken(db, &place, &me, &name, None).await?;
        let row = one_of(
            db,
            "INSERT INTO conversation_views (sub_account_id, account_id, id, owner_id, name, filter) VALUES ($1, $2, $3, $4, $5, $6::jsonb) RETURNING *",
            &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(new_id()), p(me.as_str()), p(name.as_str()), crate::util::js(&filter)],
        )
        .await?
        .ok_or_else(|| Error::other("a new view came back empty"))?;
        log_object(&ctx, &VIEW, None, &row);
        return view_out(&ctx, db, &place, &row).await;
    };
    let row = changeable(&ctx, db, &place, view_id, "change").await?;
    name_taken(db, &place, &s(&row, "owner_id"), &name, Some(&id_of(&row))).await?;
    if get(&row, "name").as_str() == Some(name.as_str()) && same_value(get(&row, "filter"), &filter) {
        let out = view_out(&ctx, db, &place, &row).await?;
        return Ok(kept(&ctx, out));
    }
    let mut set = Map::new();
    set.insert("name".into(), json!(name));
    set.insert("filter".into(), filter);
    let after = change_object(&ctx, db, &place, &VIEW, &row, &set).await?;
    view_out(&ctx, db, &place, &after).await
}

async fn share(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = changeable(&ctx, db, &place, input.get("id").and_then(Value::as_str).unwrap_or_default(), "share").await?;
    let with = input.get("with").cloned().unwrap_or(Value::Null);
    let next = match &with {
        Value::Array(items) => {
            for (i, user) in items.iter().enumerate() {
                require_staff(db, &place, user.as_str().unwrap_or_default(), &format!("with.{i}")).await?;
            }
            let mut ids: Vec<String> = items.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect();
            ids.sort();
            ids.dedup();
            json!(ids)
        }
        other => other.clone(),
    };
    if same_value(&shared_with_of(&row), &next) {
        let out = view_out(&ctx, db, &place, &row).await?;
        return Ok(kept(&ctx, out));
    }
    let mut set = Map::new();
    set.insert("shared_with".into(), next);
    let after = change_object(&ctx, db, &place, &VIEW, &row, &set).await?;
    view_out(&ctx, db, &place, &after).await
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = changeable(&ctx, db, &place, input.get("id").and_then(Value::as_str).unwrap_or_default(), "delete").await?;
    let mut set = Map::new();
    set.insert("deleted_at".into(), json!(iso_ms(database_now(db).await?)));
    let after = change_object(&ctx, db, &place, &VIEW, &row, &set).await?;
    view_out(&ctx, db, &place, &after).await
}

pub fn tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "conversations.views.save",
            title: "Save an inbox view",
            description: "Saves a filter of the inbox under a name, as a new view or a change to one of yours (with its id). Views start private.",
            input: z::object([("id", id().optional()), ("name", z::string().trim().min(1.0).max(200.0)), ("filter", conversation_filter())]),
            output: view(),
            tables: vec!["conversation_views"],
            action_class: ActionClass::Reversible,
            permission: views(),
            examples: vec![json!({ "name": "Unread texts", "filter": { "unread": true, "channel": "sms" } })],
            handler: handler(save),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "conversations.views.share",
            title: "Share an inbox view",
            description: "Sets who sees a view: nobody else, the whole Sub-account, or chosen Users. Its maker or an Admin may share it.",
            input: z::object([("id", id()), ("with", shared_with())]),
            output: view(),
            tables: vec!["conversation_views"],
            action_class: ActionClass::Reversible,
            permission: views(),
            examples: vec![json!({ "id": EXAMPLE_ID, "with": "sub-account" })],
            handler: handler(share),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "conversations.views.delete",
            title: "Delete an inbox view",
            description: "Deletes a view for everyone who sees it. Its maker or an Admin may delete it; undo brings it back, shared as before.",
            input: z::object([("id", id())]),
            output: view(),
            tables: vec!["conversation_views"],
            action_class: ActionClass::Reversible,
            takes_away: TakesAway::Yes,
            permission: views(),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(remove),
            ..Tool::default()
        }),
    ]
}
