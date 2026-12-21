// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{Ctx, kept};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::record::{db_of, invalid, place_of};
use madops_base::tool::{Tool, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::defs;
use crate::schemas::{business_hours, id, resource, time_zone};
use crate::store::{Find, LOCK, Obj, get_object, insert_object, kinds, list_objects, log_object, same_value, save_object, save_object_at};
use crate::time::{Hours, hours_problem};
use crate::tools::common::str_of;

pub fn resource_out(obj: &Obj) -> Value {
    json!({
        "id": obj.id,
        "name": obj.data.get("name"),
        "timeZone": obj.data.get("timeZone"),
        "hours": obj.data.get("hours"),
        "deletedAt": obj.deleted_at,
    })
}

fn check_hours(hours: &Value) -> Result<(), Error> {
    if let Some((path, message)) = Hours::from_value(hours).and_then(|h| hours_problem(&h, "hours")) {
        return Err(invalid(path, message).into());
    }
    Ok(())
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let hours = input.get("hours").cloned().unwrap_or(Value::Null);
    check_hours(&hours)?;
    let data = json!({ "name": input.get("name"), "timeZone": input.get("timeZone"), "hours": hours });
    let made = insert_object(db, &place, kinds::RESOURCE, &new_id(), &data, None).await?;
    log_object(&ctx, None, &made);
    Ok(resource_out(&made))
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let current = get_object(db, &place, kinds::RESOURCE, str_of(&input, "id").unwrap_or(""), LOCK).await?;
    let pick = |key: &str| input.get(key).cloned().or_else(|| current.data.get(key).cloned()).unwrap_or(Value::Null);
    let next = json!({ "name": pick("name"), "timeZone": pick("timeZone"), "hours": pick("hours") });
    check_hours(next.get("hours").unwrap_or(&Value::Null))?;
    if same_value(&next, &current.data) {
        return Ok(kept(&ctx, resource_out(&current)));
    }
    let saved = save_object(db, &place, &current, &next).await?;
    log_object(&ctx, Some(&current), &saved);
    Ok(resource_out(&saved))
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let current = get_object(db, &place, kinds::RESOURCE, str_of(&input, "id").unwrap_or(""), LOCK).await?;
    let at = madops_base::json::iso_ms(ctx.now());
    let saved = save_object_at(db, &place, &current, &current.data, Some(&at)).await?;
    log_object(&ctx, Some(&current), &saved);
    Ok(resource_out(&saved))
}

async fn list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let found = list_objects(db_of(&ctx)?, &place_of(&ctx.tenant)?, kinds::RESOURCE, Some(false), None).await?;
    Ok(json!({ "resources": found.iter().map(resource_out).collect::<Vec<_>>() }))
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let found = get_object(db_of(&ctx)?, &place_of(&ctx.tenant)?, kinds::RESOURCE, str_of(&input, "id").unwrap_or(""), Find::default()).await?;
    Ok(resource_out(&found))
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            input: z::object([("name", z::string().trim().min(1).message("Give the Resource a name.").max(200)), ("timeZone", time_zone()), ("hours", business_hours())]),
            output: resource(),
            handler: handler(create),
            ..defs::calendars_resources_create()
        },
        Tool {
            input: z::object([
                ("id", id()),
                ("name", z::string().trim().min(1).max(200).optional()),
                ("timeZone", time_zone().optional()),
                ("hours", business_hours().optional()),
            ]),
            output: resource(),
            handler: handler(update),
            ..defs::calendars_resources_update()
        },
        Tool { input: z::object([("id", id())]), output: resource(), handler: handler(remove), ..defs::calendars_resources_delete() },
        Tool { input: z::object([("id", id())]), output: resource(), handler: handler(get), ..defs::calendars_resources_get() },
        Tool { input: z::object([]), output: z::object([("resources", z::array(resource()))]), handler: handler(list), ..defs::calendars_resources_list() },
    ]
}
