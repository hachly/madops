// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{Ctx, kept};
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::js::js_keys;
use madops_base::record::{db_of, forbidden, invalid, not_found, rows};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolScope, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::store::{FindOptions, NewObject, PlatformObject, create, find, list, list_all, save, save_as};
use crate::util::{EXAMPLE_ID, PEOPLE, defaults, derived_id, id, platform_tool, require_user, same};

pub const MENU_LAYOUT: &str = "menu-layout";
pub const MENU_PINS: &str = "menu-pins";
pub const MENU_ASSIGNMENTS: &str = "menu-assignments";

const AGENCY: &str = "agency";

fn page_key() -> z::Schema {
    z::string().regex("^[a-z][a-z0-9:._-]{0,79}$", Some("A page key is lower-case letters, digits and : . _ -, such as contacts."))
}

fn label() -> z::Schema {
    z::string().trim().min(1).max(40)
}

fn layout_item() -> z::Schema {
    z::object([("key", page_key()), ("label", label().optional()), ("hidden", z::boolean().default(json!(false)))])
}

fn group() -> z::Schema {
    z::object([
        ("type", z::literal(json!("group"))),
        ("id", z::string().regex("^[a-z0-9-]{1,40}$", Some("A group id is lower-case letters, digits and -, such as crm."))),
        ("label", label()),
        ("hidden", z::boolean().default(json!(false))),
        ("items", z::array(layout_item()).max(40)),
    ])
}

fn entry() -> z::Schema {
    z::discriminated_union(
        "type",
        vec![z::object([("type", z::literal(json!("item"))), ("key", page_key()), ("label", label().optional()), ("hidden", z::boolean().default(json!(false)))]), group()],
    )
}

fn entries() -> z::Schema {
    z::array(entry()).max(40)
}

fn layout() -> z::Schema {
    z::object([("id", id()), ("name", z::string()), ("entries", entries()), ("subAccountIds", z::array(id())), ("version", z::number().int())])
}

fn layout_out(o: &PlatformObject, on: &Map<String, Value>) -> Value {
    let sub_account_ids: Vec<Value> = js_keys(on).into_iter().filter(|sub| on.get(*sub).and_then(Value::as_str) == Some(o.id.as_str())).map(|sub| json!(sub)).collect();
    json!({
        "id": o.id,
        "name": o.get("name").cloned().unwrap_or(Value::Null),
        "entries": o.get("entries").cloned().unwrap_or(Value::Null),
        "subAccountIds": sub_account_ids,
        "version": o.version,
    })
}

async fn assignments_of(ctx: &Ctx, lock: bool) -> Result<Option<PlatformObject>, Error> {
    let db = db_of(ctx)?;
    let found = list(db, MENU_ASSIGNMENTS, "o.sub_account_id IS NULL", &[]).await?.into_iter().next();
    match found {
        Some(found) if lock => find(db, MENU_ASSIGNMENTS, &found.id, FindOptions { lock: true, ..FindOptions::default() }).await,
        other => Ok(other),
    }
}

async fn on_of(ctx: &Ctx) -> Result<Map<String, Value>, Error> {
    let found = assignments_of(ctx, false).await?;
    Ok(match found.as_ref().and_then(|f| f.get("bySubAccount")) {
        Some(Value::Object(map)) => map.clone(),
        _ => Map::new(),
    })
}

fn refuse_repeats(entries: &Value) -> Result<(), Error> {
    let mut keys: Vec<String> = Vec::new();
    let mut groups: Vec<String> = Vec::new();
    for (n, entry) in entries.as_array().into_iter().flatten().enumerate() {
        let is_group = entry.get("type").and_then(Value::as_str) == Some("group");
        if is_group {
            let group = entry.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
            if groups.contains(&group) {
                return Err(invalid(&format!("entries.{n}.id"), &format!("The layout already has a group \"{group}\".")).into());
            }
            groups.push(group);
        }
        let items: Vec<(String, String)> = if is_group {
            entry
                .get("items")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .enumerate()
                .map(|(m, item)| (item.get("key").and_then(Value::as_str).unwrap_or("").to_owned(), format!("entries.{n}.items.{m}.key")))
                .collect()
        } else {
            vec![(entry.get("key").and_then(Value::as_str).unwrap_or("").to_owned(), format!("entries.{n}.key"))]
        };
        for (key, path) in items {
            if keys.contains(&key) {
                return Err(invalid(&path, &format!("The layout already lists the page \"{key}\".")).into());
            }
            keys.push(key);
        }
    }
    Ok(())
}

fn require_account(ctx: &Ctx) -> Result<(), Error> {
    if ctx.tenant.sub_account_id.is_some() {
        return Err(forbidden("A layout is the Account's: change it from the agency view.", None).into());
    }
    Ok(())
}

async fn live_layout(ctx: &Ctx, id: &str, lock: bool) -> Result<PlatformObject, Error> {
    let found = find(db_of(ctx)?, MENU_LAYOUT, id, FindOptions { lock, ..FindOptions::default() }).await?;
    match found {
        Some(found) if found.sub_account_id.is_none() => Ok(found),
        _ => Err(not_found().into()),
    }
}

fn js_lower(text: &str) -> String {
    text.to_lowercase()
}

async fn refuse_name(ctx: &Ctx, name: &str, except: Option<&str>) -> Result<(), Error> {
    let taken = list_all(db_of(ctx)?, MENU_LAYOUT)
        .await?
        .iter()
        .any(|l| Some(l.id.as_str()) != except && js_lower(l.text("name").unwrap_or("")) == js_lower(name));
    if taken {
        return Err(invalid("name", &format!("A layout named \"{name}\" already exists. Choose another name.")).into());
    }
    Ok(())
}

fn pins_id(account_id: &str, user_id: &str) -> String {
    derived_id(&["menu-pins", account_id, user_id])
}

fn text_of<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Value::as_str)
}

async fn layouts_list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let on = on_of(&ctx).await?;
    let layouts: Vec<Value> = list(db_of(&ctx)?, MENU_LAYOUT, "o.sub_account_id IS NULL", &[]).await?.iter().map(|l| layout_out(l, &on)).collect();
    Ok(json!({ "layouts": layouts }))
}

async fn layout_get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let layout_id = match ctx.tenant.sub_account_id.as_deref() {
        None => None,
        Some(here) => on_of(&ctx).await?.get(here).and_then(Value::as_str).map(str::to_owned),
    };
    let found = match &layout_id {
        None => None,
        Some(layout_id) => find(db_of(&ctx)?, MENU_LAYOUT, layout_id, FindOptions::default()).await?,
    };
    let Some(found) = found.filter(|f| f.sub_account_id.is_none()) else { return Ok(json!({ "layout": null })) };
    Ok(json!({ "layout": {
        "id": found.id,
        "name": found.get("name").cloned().unwrap_or(Value::Null),
        "entries": found.get("entries").cloned().unwrap_or(Value::Null),
        "version": found.version,
    } }))
}

async fn layout_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_account(&ctx)?;
    let entries = input.get("entries").cloned().unwrap_or(Value::Null);
    refuse_repeats(&entries)?;
    let name = text_of(&input, "name").unwrap_or("").to_owned();
    let already = list(db_of(&ctx)?, MENU_LAYOUT, "o.sub_account_id IS NULL", &[])
        .await?
        .into_iter()
        .find(|l| l.text("name") == Some(name.as_str()) && same(l.get("entries").unwrap_or(&Value::Null), &entries));
    if let Some(already) = already {
        let on = on_of(&ctx).await?;
        return Ok(kept(&ctx, layout_out(&already, &on)));
    }
    refuse_name(&ctx, &name, None).await?;
    let made = create(&ctx, NewObject::new(MENU_LAYOUT, json!({ "name": name, "entries": entries })).account()).await?;
    Ok(layout_out(&made, &Map::new()))
}

async fn layout_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_account(&ctx)?;
    let found = live_layout(&ctx, text_of(&input, "id").unwrap_or(""), true).await?;
    if let Some(entries) = input.get("entries") {
        refuse_repeats(entries)?;
    }
    let current = found.text("name").unwrap_or("").to_owned();
    if let Some(name) = text_of(&input, "name") {
        if js_lower(name) != js_lower(&current) {
            refuse_name(&ctx, name, Some(&found.id)).await?;
        }
    }
    let mut data = found.data_map();
    data.insert("name".into(), json!(text_of(&input, "name").unwrap_or(&current)));
    data.insert("entries".into(), input.get("entries").cloned().unwrap_or_else(|| found.get("entries").cloned().unwrap_or(Value::Null)));
    let saved = save(&ctx, &found, Value::Object(data)).await?;
    let on = on_of(&ctx).await?;
    let out = layout_out(&saved, &on);
    Ok(if saved.version == found.version { kept(&ctx, out) } else { out })
}

async fn layout_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_account(&ctx)?;
    let found = live_layout(&ctx, text_of(&input, "id").unwrap_or(""), true).await?;
    let saved = save_as(&ctx, &found, found.data.clone(), Some(true)).await?;
    let on = on_of(&ctx).await?;
    Ok(layout_out(&saved, &on))
}

async fn layout_assign(input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_account(&ctx)?;
    let db = db_of(&ctx)?;
    let given: Vec<String> = input.get("subAccountIds").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
    let mut asked: Vec<String> = Vec::new();
    for sub in &given {
        if !asked.contains(sub) {
            asked.push(sub.clone());
        }
    }
    let ours: Vec<String> = rows(
        db,
        "SELECT id FROM sub_accounts WHERE account_id = tenancy.account_id() AND id = ANY($1::uuid[]) AND tenancy.sub_account_live(account_id, id)",
        &[Param::array(&asked)],
    )
    .await?
    .iter()
    .map(|r| r.string("id"))
    .collect();
    if let Some(missing) = given.iter().position(|id| !ours.contains(id)) {
        return Err(invalid(&format!("subAccountIds.{missing}"), "That is not a Sub-account of this Account.").into());
    }
    let layout_id = text_of(&input, "layoutId").map(str::to_owned);
    if let Some(layout_id) = &layout_id {
        live_layout(&ctx, layout_id, false).await?;
    }
    let before = assignments_of(&ctx, true).await?;
    let mut by_sub_account = match before.as_ref().and_then(|b| b.get("bySubAccount")) {
        Some(Value::Object(map)) => map.clone(),
        _ => Map::new(),
    };
    for sub in &asked {
        match &layout_id {
            None => {
                by_sub_account.shift_remove(sub);
            }
            Some(layout_id) => {
                by_sub_account.insert(sub.clone(), json!(layout_id));
            }
        }
    }
    let changed = match &before {
        None => {
            if by_sub_account.is_empty() {
                false
            } else {
                let made = NewObject::new(MENU_ASSIGNMENTS, json!({ "bySubAccount": by_sub_account }))
                    .with_id(derived_id(&["menu-assignments", &ctx.tenant.account_id]))
                    .account();
                create(&ctx, made).await?;
                true
            }
        }
        Some(before) => save(&ctx, before, json!({ "bySubAccount": by_sub_account })).await?.version != before.version,
    };
    let out = json!({ "layoutId": layout_id, "subAccountIds": asked });
    Ok(if changed { out } else { kept(&ctx, out) })
}

async fn pins_of(ctx: &Ctx, me: &str) -> Result<Option<PlatformObject>, Error> {
    let account_id = ctx.tenant.account_id.clone();
    find(db_of(ctx)?, MENU_PINS, &pins_id(&account_id, me), FindOptions { account_id: Some(&account_id), ..FindOptions::default() }).await
}

fn place_of(ctx: &Ctx) -> String {
    ctx.tenant.sub_account_id.clone().unwrap_or_else(|| AGENCY.to_owned())
}

async fn pins_get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let me = require_user(&ctx.tenant)?;
    let found = pins_of(&ctx, &me).await?;
    let place = place_of(&ctx);
    let pins = found.as_ref().and_then(|f| f.get("places")).and_then(|p| p.get(&place)).cloned().unwrap_or_else(|| json!([]));
    Ok(json!({ "pins": pins }))
}

async fn pins_set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let me = require_user(&ctx.tenant)?;
    let mut pins: Vec<String> = Vec::new();
    for pin in input.get("pins").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        if !pins.iter().any(|p| p == pin) {
            pins.push(pin.to_owned());
        }
    }
    let found = pins_of(&ctx, &me).await?;
    let place = place_of(&ctx);
    let mut places = match found.as_ref().filter(|f| f.deleted_at.is_none()).and_then(|f| f.get("places")) {
        Some(Value::Object(map)) => map.clone(),
        _ => Map::new(),
    };
    if pins.is_empty() {
        places.shift_remove(&place);
    } else {
        places.insert(place, json!(pins));
    }
    let Some(found) = found else {
        let made = NewObject::new(MENU_PINS, json!({ "places": places })).with_id(pins_id(&ctx.tenant.account_id, &me)).account().of_user(me);
        create(&ctx, made).await?;
        return Ok(json!({ "pins": pins }));
    };
    let saved = save_as(&ctx, &found, json!({ "places": places }), Some(false)).await?;
    let out = json!({ "pins": pins });
    Ok(if saved.version == found.version && saved.deleted_at == found.deleted_at { kept(&ctx, out) } else { out })
}

pub fn tools() -> Vec<Tool> {
    vec![
        platform_tool(Tool {
            name: "menu.layouts.list",
            title: "List menu layouts",
            description: "The Account's menu layouts: each one's name, groups and pages in order, and the Sub-accounts that use it. A Sub-account on none shows the Default layout.",
            input: z::object([]),
            output: z::object([("layouts", z::array(layout()))]),
            tables: vec![],
            action_class: ActionClass::Read,
            scope: ToolScope::Account,
            permission: Permission { module: "brands", action: RoleAction::View },
            examples: vec![json!({})],
            handler: handler(layouts_list),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "menu.layout.get",
            title: "Read your menu layout",
            description: "The menu layout of the Sub-account you are in: its name, groups and pages in order, or null when it shows the Default layout. Pages hidden here still open for whoever may open them; the menu also leaves out what your Brand hides and what your Role cannot see.",
            input: z::object([]),
            output: z::object([("layout", layout().omit(&["subAccountIds"]).nullable())]),
            tables: vec![],
            action_class: ActionClass::Read,
            scope: ToolScope::SubAccount,
            permission: Permission { module: "settings", action: RoleAction::View },
            caller_own: true,
            examples: vec![json!({})],
            handler: handler(layout_get),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "menu.layouts.create",
            for_agencies: true,
            title: "Add a menu layout",
            description: "Saves a named menu layout: groups (each a name and its pages in order, hidden or shown) and pages on their own, by page key (contacts, calendars, media, marketplace). It applies to no Sub-account until menu.layouts.assign. Hiding a page changes no rights.",
            input: z::object([("name", label()), ("entries", entries())]),
            output: layout(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Reversible,
            scope: ToolScope::Account,
            permission: Permission { module: "brands", action: RoleAction::ManageSettings },
            examples: vec![json!({ "name": "Dental clinics", "entries": [{ "type": "item", "key": "home" }, { "type": "group", "id": "crm", "label": "Patients", "items": [{ "key": "contacts" }, { "key": "calendars" }] }] })],
            handler: handler(layout_create),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "menu.layouts.update",
            for_agencies: true,
            title: "Change a menu layout",
            description: "Renames a menu layout or replaces its groups and pages: rename, reorder, hide or show a group or page, move a page to another group, add or remove one. Every Sub-account on it shows the change at once. Hiding a page changes no rights.",
            input: z::object([("id", id()), ("name", label().optional()), ("entries", entries().optional())]),
            output: layout(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Reversible,
            scope: ToolScope::Account,
            permission: Permission { module: "brands", action: RoleAction::ManageSettings },
            examples: vec![json!({ "id": EXAMPLE_ID, "name": "Dental clinics" })],
            handler: handler(layout_update),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "menu.layouts.delete",
            for_agencies: true,
            title: "Delete a menu layout",
            description: "Deletes a menu layout. The Sub-accounts on it show the Default layout; undo brings the layout back with them on it.",
            input: z::object([("id", id())]),
            output: layout(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Reversible,
            scope: ToolScope::Account,
            permission: Permission { module: "brands", action: RoleAction::ManageSettings },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(layout_delete),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "menu.layouts.assign",
            for_agencies: true,
            title: "Apply a menu layout to Sub-accounts",
            description: "Puts the named Sub-accounts on a menu layout, taking them off any other, or back on the Default layout with layoutId null. Each Sub-account must be one of this Account's. Their Users see it on their next page.",
            input: z::object([("layoutId", id().nullable()), ("subAccountIds", z::array(id()).min(1).max(1000))]),
            output: z::object([("layoutId", id().nullable()), ("subAccountIds", z::array(id()))]),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Reversible,
            scope: ToolScope::Account,
            permission: Permission { module: "brands", action: RoleAction::ManageSettings },
            examples: vec![json!({ "layoutId": EXAMPLE_ID, "subAccountIds": [EXAMPLE_ID] }), json!({ "layoutId": null, "subAccountIds": [EXAMPLE_ID] })],
            handler: handler(layout_assign),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "menu.pins.get",
            title: "Read your pinned pages",
            description: "The pages you pinned to the top of the menu where you are (this Sub-account, or the agency view), in order, by page key.",
            input: z::object([]),
            output: z::object([("pins", z::array(page_key()))]),
            tables: vec![],
            action_class: ActionClass::Read,
            principals: PEOPLE.to_vec(),
            permission: Permission { module: "settings", action: RoleAction::View },
            caller_own: true,
            examples: vec![json!({})],
            handler: handler(pins_get),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "menu.pins.set",
            title: "Pin pages to your menu",
            description: "Replaces the pages you pin to the top of the menu where you are (this Sub-account, or the agency view), in order, by page key: at most 20. An empty list unpins all. Only you see your pins; pinning changes no rights.",
            input: z::object([("pins", z::array(page_key()).max(20))]),
            output: z::object([("pins", z::array(page_key()))]),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Reversible,
            principals: PEOPLE.to_vec(),
            permission: Permission { module: "settings", action: RoleAction::View },
            examples: vec![json!({ "pins": ["contacts", "calendars"] }), json!({ "pins": [] })],
            handler: handler(pins_set),
            ..defaults()
        }),
    ]
}
