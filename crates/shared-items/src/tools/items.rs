// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use madops_base::context::{CallResult, Ctx};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::ids::new_id;
use madops_base::indexmap::IndexSet;
use madops_base::json::JsonObject;
use madops_base::kit::{COPIES_LIST, COPIES_LIST_MOST, COPY_DRIFT, PLACING_TOOLS};
use madops_base::record::{db_of, forbidden, invalid, json_object, json_param, kept, list_param, not_found, place_of, require_right};
use madops_base::seams::copying::{Exported, SetupCaller, SetupError, SetupKind, TouchedChange, caller_in, is_missing_object, not_copyable, objects_touched, part_prints, refusal_of, setup_kind};
use madops_base::shared::js::trim;
use madops_base::tenant::{PrincipalKind, acting_user_of};
use madops_base::tool::{ActionClass, Calls, Permission, RoleAction, Tool, ToolScope, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use super::{bool_of, str_of, strings_of, unique};
use crate::define::{EXAMPLE_ID, MODULE, PRINCIPALS, defaults, shared_tool};
use crate::item::{
    Chosen, Failure, ask_for_permission_kinds, clash_in, copy_differences, copy_out, failure_of, item_out, live_item, log_preview, make_copy, place_version, reaches_saved, require_reach, require_saved_in_reach, saving,
    version_to_copy, wanted_in,
};
use crate::schemas::{ITEM_KINDS, change, copy, id, item_kind, link_result, saved, shared_item};
use crate::store::{
    BindingValue, CopyRow, ItemRow, account_name, copies_of_kinds, copies_of_objects, definitions_at, latest_held_back, load_copy, load_item, load_items, log_copy,
    log_item, save_copy, save_item, save_version, saved_names,
};

fn example_definition() -> Value {
    json!({ "stages": [{ "key": "new", "name": "New" }, { "key": "won", "name": "Won" }] })
}

fn kind_problem(kind: &str) -> Option<String> {
    let why = not_copyable(kind).or_else(|| kind.strip_suffix('s').and_then(not_copyable));
    if let Some(why) = why {
        return Some(why.to_owned());
    }
    if !ITEM_KINDS.contains(&kind) {
        return Some(format!("\"{kind}\" cannot be linked: Shared items hold {}.", ITEM_KINDS.join(", ")));
    }
    None
}

pub fn check_definition(kind: &str, setting_key: Option<&str>, definition: Option<&Value>) -> Result<JsonObject, ToolError> {
    let Some(Value::Object(definition)) = definition else { return Err(invalid("definition", format!("A {kind} definition is an object."))) };
    if let Some(found) = setup_kind(kind) {
        let checked = match setting_key {
            None => Value::Object(definition.clone()),
            Some(key) => {
                let mut with_key = definition.clone();
                with_key.insert("key".into(), Value::String(key.to_owned()));
                Value::Object(with_key)
            }
        };
        if let Some(problem) = found.check(&checked) {
            return Err(invalid("definition", problem));
        }
    }
    Ok(definition.clone())
}

fn nothing_done(what: &str, failures: &[Failure]) -> ToolError {
    let code = match failures.first() {
        Some(first) if matches!(first.code, ErrorCode::Forbidden | ErrorCode::NotFound) => first.code,
        _ => ErrorCode::InvalidInput,
    };
    let messages: Vec<_> = failures.iter().map(|f| f.message.as_str()).collect::<IndexSet<_>>().into_iter().collect();
    ToolError::new(code, format!("{what}: {}", messages.join(" ")))
}

fn may_change_locked(ctx: &Ctx) -> bool {
    ctx.via.iter().any(|tool| PLACING_TOOLS.contains(&tool.as_str()))
}

fn sharable(kind: &str) -> Result<Arc<dyn SetupKind>, ToolError> {
    if let Some(problem) = kind_problem(kind) {
        return Err(invalid("kind", problem));
    }
    setup_kind(kind).ok_or_else(|| invalid("kind", format!("No module here shares {kind}s yet.")))
}

pub fn read_refusal(error: SetupError) -> Result<ToolError, Error> {
    let failure = failure_of(error)?;
    let code = if matches!(failure.code, ErrorCode::Forbidden | ErrorCode::NotFound) { failure.code } else { ErrorCode::InvalidInput };
    Ok(ToolError::new(code, failure.message))
}

async fn saved_from(ctx: &Ctx, sub_account_id: &str) -> Result<Value, Error> {
    let user_id = acting_user_of(&ctx.tenant.principal).map(str::to_owned);
    let (user_name, sub_account_name) = saved_names(db_of(ctx)?, user_id.as_deref(), sub_account_id).await?;
    Ok(json!({ "userId": user_id, "userName": user_name, "subAccountId": sub_account_id, "subAccountName": sub_account_name }))
}

fn changes_param() -> Schema {
    list_param(json_param(z::object([("recordKind", z::string()), ("recordId", z::string()), ("fields", z::array(z::string()))])))
}

fn touched_changes(input: &Value) -> Option<Vec<TouchedChange>> {
    input.get("changes").map(|changes| serde_json::from_value(changes.clone()).unwrap_or_default())
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let kind = str_of(&input, "kind").unwrap_or_default().to_owned();
    if let Some(problem) = kind_problem(&kind) {
        return Err(invalid("kind", problem).into());
    }
    let setting_key = if kind == "setting" { Some(str_of(&input, "key").map(trim).unwrap_or_default().to_owned()) } else { None };
    if setting_key.as_deref() == Some("") {
        return Err(invalid("key", "A setting is linked under its key, such as \"contacts.duplicates\".").into());
    }
    if input.get("from").is_none() == input.get("definition").is_none() {
        return Err(invalid("definition", "Give the definition, or from (the Sub-account object to make it from), one of them.").into());
    }
    let mut given = input.get("definition").cloned();
    let mut saved = Value::Null;
    if let Some(from) = input.get("from") {
        let sub_account_id = str_of(from, "subAccountId").unwrap_or_default().to_owned();
        let object_id = str_of(from, "objectId").unwrap_or_default().to_owned();
        require_reach(&ctx, std::slice::from_ref(&sub_account_id)).await?;
        let found = sharable(&kind)?;
        let source = caller_in(&ctx, &sub_account_id, false);
        match read_taken(found.as_ref(), &source, &object_id).await {
            Ok(taken) => given = Some(Value::Object(taken.definition)),
            Err(error) => return Err(read_refusal(error)?.into()),
        }
        saved = saved_from(&ctx, &sub_account_id).await?;
    }
    let definition = check_definition(&kind, setting_key.as_deref(), given.as_ref())?;
    let item = save_item(
        db,
        &ItemRow {
            id: new_id(),
            kind: kind.clone(),
            name: str_of(&input, "name").unwrap_or_default().to_owned(),
            setting_key,
            version: 1,
            locked: false,
            linked: Vec::new(),
            saved,
            row_version: 0,
            deleted_at: None,
        },
    )
    .await?;
    save_version(db, &item.id, 1, &definition).await?;
    log_item(&ctx, None, &item);
    let link = unique(strings_of(&input, "link").unwrap_or_default());
    if link.is_empty() {
        return item_out(&ctx, &item).await;
    }
    match ctx.tools().call("shared-items.link", json!({ "id": item.id, "subAccountIds": link })).await? {
        CallResult::Ok { data, .. } => Ok(data.get("item").cloned().unwrap_or(Value::Null)),
        CallResult::Err(error) => {
            let refused = ToolError::new(error.code, format!("The item was not made: {}", error.message));
            Err(match error.next {
                Some(next) if !next.is_empty() => refused.with_next(next),
                _ => refused,
            }
            .into())
        }
    }
}

fn create_tool() -> Tool {
    shared_tool(Tool {
        name: "shared-items.create",
        calls: Some(Calls::Any),
        title: "Make a Shared item",
        description: "Makes a Shared item in Account scope: a pipeline, workflow, Calendar, Role, custom value, setting, site, form or template the Account builds once and links to chosen Sub-accounts. Give its definition in the kind's own format (such as { stages: [{ key, name }] } for a pipeline), or from: a Sub-account's own object to make it from, which is how Save as template works (a site's project id or a form's id); the item then keeps who saved it and from which Sub-account (saved). link links it to those Sub-accounts in the same call, as shared-items.link does. Phone numbers, Payment accounts, domains and Contacts cannot be linked.",
        input: z::object([
            ("kind", z::string()),
            ("name", z::string().trim().min(1)),
            ("definition", z::unknown().optional()),
            ("key", z::string().optional()),
            (
                "from",
                z::object([("subAccountId", id()), ("objectId", id())])
                    .optional()
                    .describe("A Sub-account's own object to make the item from, in place of definition: a site's project id or a form's id (shared-items.sources.list names them)."),
            ),
            ("link", z::array(id()).max(500).optional().describe("Sub-accounts to link the new item to at once, each getting its own copy.")),
        ]),
        output: shared_item(),
        tables: vec!["shared_items", "shared_item_versions"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Create },
        examples: vec![
            json!({ "kind": "pipeline", "name": "Sales", "definition": example_definition() }),
            json!({ "kind": "site", "name": "Dental funnel", "from": { "subAccountId": EXAMPLE_ID, "objectId": EXAMPLE_ID }, "link": [EXAMPLE_ID] }),
        ],
        handler: handler(create),
        ..defaults()
    })
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let item = live_item(&ctx, str_of(&input, "id").unwrap_or_default(), false).await?;
    item_out(&ctx, &item).await
}

fn get_tool() -> Tool {
    shared_tool(Tool {
        name: "shared-items.get",
        title: "Read a Shared item",
        description: "A Shared item, its latest definition and its linked copies in the Sub-accounts you reach, with each copy's version, state and bindings. The definition is null for an item saved from a Sub-account outside your reach (saved), or with no known source unless you reach every Sub-account: such an item you cannot link to a new Sub-account, push or return to following, though you may choose the bindings of its following copies in the Sub-accounts you reach.",
        input: z::object([("id", id())]),
        output: shared_item(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(get),
        ..defaults()
    })
}

fn chosen_for(input: &Value, sub_account_id: &str) -> Chosen {
    input.get("bindings").and_then(|b| b.get(sub_account_id)).and_then(Value::as_object).cloned().unwrap_or_default()
}

fn rechosen(chosen: &Chosen, asked: &[BindingValue]) -> bool {
    chosen.iter().any(|(name, value)| asked.iter().find(|b| b.name == *name).is_none_or(|b| value.as_str() != b.value.as_deref()))
}

async fn link(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let sub_account_ids = unique(strings_of(&input, "subAccountIds").unwrap_or_default());
    let preview = bool_of(&input, "preview");
    let before = live_item(&ctx, str_of(&input, "id").unwrap_or_default(), true).await?;
    require_reach(&ctx, &sub_account_ids).await?;
    let mut existing: HashMap<String, Option<CopyRow>> = HashMap::new();
    for sub_account_id in &sub_account_ids {
        existing.insert(sub_account_id.clone(), load_copy(db, sub_account_id, &before.id, true).await?);
    }
    let live_in = |sub_account_id: &str| existing.get(sub_account_id).and_then(Option::as_ref).filter(|c| c.state != "unlinked");
    let in_reach = reaches_saved(&ctx, &before).await?;
    if sub_account_ids.iter().any(|sub_account_id| live_in(sub_account_id).is_none()) {
        require_saved_in_reach(&ctx, &before, "link it").await?;
    }
    if !preview {
        ask_for_permission_kinds(&ctx, &before.kind, "Linking a Role")?;
    }
    let definition = version_to_copy(&ctx, &before, None).await?;
    let latest = Some(&definition).filter(|_| in_reach);
    let held_back = latest_held_back(db, &before).await?;
    let mut results: Vec<Value> = Vec::new();
    let mut failures: Vec<Failure> = Vec::new();
    let mut linked: BTreeSet<String> = before.linked.iter().cloned().collect();
    let mut rebound = 0;
    for sub_account_id in &sub_account_ids {
        let live = live_in(sub_account_id);
        let earlier = existing.get(sub_account_id).and_then(Option::as_ref);
        let mut reuse = None;
        if let Some(copy) = earlier.filter(|c| c.state == "unlinked" && before.kind == "pipeline") {
            let kind = sharable(&before.kind)?;
            match pipeline_unchanged(&ctx, &before, kind.as_ref(), copy, preview).await {
                Ok(true) => reuse = Some(copy),
                Ok(false) => {}
                Err(error) if is_missing_object(&error) => {}
                Err(error) => {
                    let failure = failure_of(error)?;
                    results.push(json!({ "subAccountId": sub_account_id, "ok": false, "copy": null, "clash": null, "error": failure.to_json() }));
                    failures.push(failure);
                    continue;
                }
            }
        }
        let clash = clash_in(&ctx, &before, sub_account_id, live.or(reuse).map(|c| c.object_id.as_str())).await?;
        let chosen = chosen_for(&input, sub_account_id);
        if let Some(live) = live.filter(|c| c.state == "overridden" && !preview && !chosen.is_empty()) {
            let failure = Failure::invalid("This copy is overridden, so it keeps its own choices. Return it to following with them (shared-items.follow), or change them in the copy itself.");
            results.push(json!({ "subAccountId": sub_account_id, "ok": false, "copy": copy_out(&before, live), "clash": clash, "error": failure.to_json() }));
            failures.push(failure);
            continue;
        }
        let (version, asked) = live.map(|live| saving(&before, live, latest, held_back)).unwrap_or_default();
        if let Some(live) = live.filter(|_| !preview && rechosen(&chosen, &asked)) {
            match place_version(&ctx, &before, live, version, None, &chosen, true).await? {
                Err(failure) => {
                    results.push(json!({ "subAccountId": sub_account_id, "ok": false, "copy": copy_out(&before, live), "clash": clash, "error": failure.to_json() }));
                    failures.push(failure);
                }
                Ok(placed) => {
                    rebound += 1;
                    results.push(json!({ "subAccountId": sub_account_id, "ok": true, "copy": copy_out(&before, &placed), "clash": clash, "error": null }));
                }
            }
            continue;
        }
        if let Some(live) = live {
            results.push(json!({ "subAccountId": sub_account_id, "ok": true, "copy": copy_out(&before, live), "clash": clash, "error": null }));
            continue;
        }
        if preview {
            results.push(json!({ "subAccountId": sub_account_id, "ok": true, "copy": null, "clash": clash, "error": null }));
            continue;
        }
        let made = match reuse {
            Some(copy) => place_version(&ctx, &before, copy, before.version, Some("following"), &chosen, false).await?,
            None => make_copy(&ctx, &before, &definition, sub_account_id, &chosen, earlier).await?,
        };
        match made {
            Err(failure) => {
                results.push(json!({ "subAccountId": sub_account_id, "ok": false, "copy": null, "clash": clash, "error": failure.to_json() }));
                failures.push(failure);
            }
            Ok(made) => {
                linked.insert(sub_account_id.clone());
                results.push(json!({ "subAccountId": sub_account_id, "ok": true, "copy": copy_out(&before, &made), "clash": clash, "error": null }));
            }
        }
    }
    if preview {
        log_preview(&ctx, "shared-items.link.previewed", &before, json!({ "subAccountIds": sub_account_ids }));
        return Ok(json!({ "item": item_out(&ctx, &before).await?, "results": results }));
    }
    if linked.len() == before.linked.len() {
        if rebound > 0 {
            return Ok(json!({ "item": item_out(&ctx, &before).await?, "results": results }));
        }
        if !failures.is_empty() {
            return Err(nothing_done("Nothing was linked", &failures).into());
        }
        return Ok(kept(&ctx, json!({ "item": item_out(&ctx, &before).await?, "results": results })));
    }
    let linked = linked.into_iter().collect();
    let item = save_item(db, &ItemRow { linked, ..before.clone() }).await?;
    log_item(&ctx, Some(&before), &item);
    Ok(json!({ "item": item_out(&ctx, &item).await?, "results": results }))
}

fn link_tool() -> Tool {
    shared_tool(Tool {
        name: "shared-items.link",
        calls: Some(Calls::Any),
        nested_authority: Some(true),
        title: "Link a Shared item to Sub-accounts",
        description: "Links a Shared item to chosen Sub-accounts in your reach: each gets its own copy, made by the item's module, that follows the item's updates. A site's copy is a template card in the Sub-account's library instead: nothing is made there until someone starts a project from it. Bindings such as a User to book are chosen per Sub-account by name; a copy stays off until they are. Anyone who reaches a Sub-account may choose its following copy's bindings: one that was missing also brings the latest version there, and an overridden copy refuses them (shared-items.follow takes them); a new copy needs the Sub-account the item was saved from in your reach (every Sub-account, for an item with no known source). With preview, names each Sub-account's own item of the same name and changes nothing. Linking a Role needs a person's approval when an agent does it.",
        input: z::object([
            ("id", id()),
            ("subAccountIds", z::array(id()).min(1)),
            ("bindings", z::record(z::string(), z::record(z::string(), z::string())).optional()),
            ("preview", z::boolean().optional()),
        ]),
        output: z::object([("item", shared_item()), ("results", z::array(link_result()))]),
        tables: vec!["shared_items", "shared_item_copies"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Create },
        examples: vec![json!({ "id": EXAMPLE_ID, "subAccountIds": [EXAMPLE_ID] })],
        handler: handler(link),
        ..defaults()
    })
}

async fn unlink(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let sub_account_ids = unique(strings_of(&input, "subAccountIds").unwrap_or_default());
    let before = live_item(&ctx, str_of(&input, "id").unwrap_or_default(), true).await?;
    require_reach(&ctx, &sub_account_ids).await?;
    let mut gone = HashSet::new();
    for sub_account_id in &sub_account_ids {
        let Some(copy) = load_copy(db, sub_account_id, &before.id, true).await? else { continue };
        if copy.state == "unlinked" {
            continue;
        }
        let next = save_copy(db, &CopyRow { state: "unlinked".to_owned(), ..copy.clone() }).await?;
        log_copy(&ctx, Some(&copy), &next);
        gone.insert(sub_account_id);
    }
    if gone.is_empty() {
        return Ok(kept(&ctx, item_out(&ctx, &before).await?));
    }
    let item = save_item(db, &ItemRow { linked: before.linked.iter().filter(|s| !gone.contains(*s)).cloned().collect(), ..before.clone() }).await?;
    log_item(&ctx, Some(&before), &item);
    item_out(&ctx, &item).await
}

fn unlink_tool() -> Tool {
    shared_tool(Tool {
        name: "shared-items.unlink",
        title: "Unlink a Shared item from Sub-accounts",
        description: "Unlinks a Shared item from chosen Sub-accounts. Each copy stays where it is, with its id, as the Sub-account's own item, and no longer follows the item.",
        input: z::object([("id", id()), ("subAccountIds", z::array(id()).min(1))]),
        output: shared_item(),
        tables: vec!["shared_items", "shared_item_copies"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        examples: vec![json!({ "id": EXAMPLE_ID, "subAccountIds": [EXAMPLE_ID] })],
        handler: handler(unlink),
        ..defaults()
    })
}

async fn lock(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let locked = bool_of(&input, "locked");
    let before = live_item(&ctx, str_of(&input, "id").unwrap_or_default(), true).await?;
    let current = item_out(&ctx, &before).await?;
    let overridden: Vec<Value> = current
        .get("copies")
        .and_then(Value::as_array)
        .map(|copies| copies.iter().filter(|c| c.get("state").and_then(Value::as_str) == Some("overridden")).filter_map(|c| c.get("subAccountId").cloned()).collect())
        .unwrap_or_default();
    if bool_of(&input, "preview") {
        log_preview(&ctx, "shared-items.lock.previewed", &before, json!({ "locked": locked }));
        return Ok(json!({ "item": current, "overridden": overridden }));
    }
    if before.locked == locked {
        return Ok(kept(&ctx, json!({ "item": current, "overridden": overridden })));
    }
    let item = save_item(db, &ItemRow { locked, ..before.clone() }).await?;
    log_item(&ctx, Some(&before), &item);
    Ok(json!({ "item": item_out(&ctx, &item).await?, "overridden": overridden }))
}

fn lock_tool() -> Tool {
    shared_tool(Tool {
        name: "shared-items.lock",
        title: "Lock or unlock a Shared item",
        description: "Locks a Shared item so its copies cannot be edited or overridden, or unlocks it. Locking never discards an override: an overridden copy stays as it is, read-only. With preview, names the Sub-accounts whose overridden copies stay, and changes nothing.",
        input: z::object([("id", id()), ("locked", z::boolean()), ("preview", z::boolean().optional())]),
        output: z::object([("item", shared_item()), ("overridden", z::array(id()))]),
        tables: vec!["shared_items"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        examples: vec![json!({ "id": EXAMPLE_ID, "locked": true })],
        handler: handler(lock),
        ..defaults()
    })
}

async fn override_copy(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let item = live_item(&ctx, str_of(&input, "id").unwrap_or_default(), false).await?;
    let copy = match load_copy(db, &place.sub_account_id, &item.id, true).await? {
        Some(copy) if copy.state != "unlinked" => copy,
        _ => return Err(not_found().into()),
    };
    let module = setup_kind(&item.kind).map_or_else(|| MODULE.to_owned(), |k| k.module().to_owned());
    require_right(&ctx, &place, &module, RoleAction::ManageSettings, "overriding this copy").await?;
    if item.locked {
        let account = account_name(db).await?;
        return Err(forbidden(
            format!("{account} locked this item, so its copy here cannot be overridden or edited."),
            Some(&format!("Ask {account}'s staff to unlock the item (shared-items.lock) or to change the item itself; its copy here changes only through its pushes.")),
        )
        .into());
    }
    if copy.state == "overridden" {
        return Ok(kept(&ctx, copy_out(&item, &copy)));
    }
    let note = if ctx.via.is_empty() {
        "Overridden here: it keeps its own changes and no longer takes the Account's updates."
    } else {
        "Stopped following the Account's updates: it was changed here, so it keeps its own changes."
    };
    let next = save_copy(db, &CopyRow { state: "overridden".to_owned(), note: Some(note.to_owned()), ..copy.clone() }).await?;
    log_copy(&ctx, Some(&copy), &next);
    Ok(copy_out(&item, &next))
}

fn override_tool() -> Tool {
    shared_tool(Tool {
        name: "shared-items.override",
        title: "Override this Sub-account's copy",
        description: "Overrides this Sub-account's copy of a Shared item: it stops following the Account's updates and keeps its own changes, which its module's tools then make. Needs the right to manage settings in the copy's module, and is refused when the Account locked the item.",
        scope: ToolScope::SubAccount,
        input: z::object([("id", id())]),
        output: copy(),
        tables: vec!["shared_item_copies"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(override_copy),
        ..defaults()
    })
}

async fn follow(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let sub_account_id = str_of(&input, "subAccountId").unwrap_or_default().to_owned();
    let item = live_item(&ctx, str_of(&input, "id").unwrap_or_default(), false).await?;
    require_reach(&ctx, std::slice::from_ref(&sub_account_id)).await?;
    let copy = match load_copy(db, &sub_account_id, &item.id, true).await? {
        Some(copy) if copy.state != "unlinked" => copy,
        _ => return Err(not_found().into()),
    };
    let chosen = input.get("bindings").and_then(Value::as_object).cloned().unwrap_or_default();
    if copy.state == "following" {
        if !chosen.is_empty() {
            return Err(invalid("bindings", "This copy follows already: choose for it with shared-items.link.").into());
        }
        return Ok(kept(&ctx, json!({ "copy": copy_out(&item, &copy), "lost": [] })));
    }
    require_saved_in_reach(&ctx, &item, "return a copy to following it").await?;
    let Some(kind) = setup_kind(&item.kind) else { return Err(invalid("id", format!("No module here changes {}s yet.", item.kind)).into()) };
    let version = if latest_held_back(db, &item).await? { copy.version } else { item.version };
    let wanted = wanted_in(&ctx, &item, kind.as_ref(), &copy.sub_account_id, version).await?;
    let mut lost: Vec<Value> = Vec::new();
    if !kind.card_only() {
        match kind.export(&caller_in(&ctx, &copy.sub_account_id, false), &copy.object_id).await {
            Ok(current) => lost = copy_differences(kind.as_ref(), &copy, &current.definition, &wanted, version)
                .iter()
                .map(|c| json!({ "path": c.path, "description": c.description }))
                .collect(),
            Err(error) => {
                let failure = failure_of(error)?;
                let code = if failure.code == ErrorCode::Forbidden { ErrorCode::Forbidden } else { ErrorCode::InvalidInput };
                return Err(ToolError::new(code, failure.message).into());
            }
        }
    }
    if bool_of(&input, "preview") {
        log_preview(&ctx, "shared-items.follow.previewed", &item, json!({ "subAccountId": copy.sub_account_id }));
        return Ok(json!({ "copy": copy_out(&item, &copy), "lost": lost }));
    }
    match place_version(&ctx, &item, &copy, version, Some("following"), &chosen, false).await? {
        Err(failure) => Err(nothing_done("The copy could not follow again", &[failure]).into()),
        Ok(placed) => Ok(json!({ "copy": copy_out(&item, &placed), "lost": lost })),
    }
}

fn follow_tool() -> Tool {
    shared_tool(Tool {
        name: "shared-items.follow",
        calls: Some(Calls::Any),
        nested_authority: Some(true),
        title: "Return a copy to following",
        description: "Returns a Sub-account's overridden copy to following the Shared item: it takes the latest version, and its local changes are lost. Bindings it has no answer for yet are given by name (bindings). With preview, lists the local changes it would lose and changes nothing.",
        input: z::object([("id", id()), ("subAccountId", id()), ("bindings", z::record(z::string(), z::string()).optional()), ("preview", z::boolean().optional())]),
        output: z::object([("copy", copy()), ("lost", z::array(change()))]),
        tables: vec!["shared_item_copies"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        examples: vec![json!({ "id": EXAMPLE_ID, "subAccountId": EXAMPLE_ID })],
        handler: handler(follow),
        ..defaults()
    })
}

fn with_workflow() -> Vec<PrincipalKind> {
    let mut principals = PRINCIPALS.to_vec();
    principals.push(PrincipalKind::Workflow);
    principals
}

async fn copy_of(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let sub_account_id = place_of(&ctx.tenant)?.sub_account_id;
    let object_id = str_of(&input, "objectId").unwrap_or_default().to_owned();
    let mut asked = vec![object_id.clone()];
    if let Some(changes) = touched_changes(&input) {
        asked.extend(objects_touched(&sub_account_id, &changes));
    }
    let found = copies_of_objects(db, &sub_account_id, &asked, false, false).await?;
    let guarded = found.iter().find(|f| f.locked);
    let shown = guarded.or_else(|| found.iter().find(|f| f.copy.object_id == object_id)).or_else(|| found.first());
    let Some(shown) = shown else { return Ok(json!({ "linked": false, "locked": false, "following": false, "mayEdit": true })) };
    let out = json!({ "linked": true, "itemId": shown.copy.item_id, "locked": shown.locked, "following": shown.copy.state == "following" });
    let mut out = json_object(&out);
    let Some(guarded) = guarded.filter(|_| !may_change_locked(&ctx)) else {
        out.insert("mayEdit".into(), Value::Bool(true));
        return Ok(Value::Object(out));
    };
    let reason = format!("{} locked the Shared item {}, so its copy here cannot be edited.", account_name(db).await?, guarded.item_name);
    out.insert("mayEdit".into(), Value::Bool(false));
    out.insert("reason".into(), Value::String(reason));
    Ok(Value::Object(out))
}

fn copy_of_tool() -> Tool {
    shared_tool(Tool {
        name: "shared-items.copies.get",
        title: "Is this object a Shared item copy",
        description: "Whether an object of this Sub-account (a pipeline, workflow, Calendar, Role, setting...) is a linked copy of a Shared item, which item, whether the Account locked it and whether it still follows the item's updates, and whether an edit through its module's own tools may change it now (mayEdit, with the reason when not): a locked copy changes only through Shared items' pushes. The tool layer asks it after every write to a kind Shared items link, with the changes the write made (changes), and refuses the write when mayEdit is false.",
        scope: ToolScope::SubAccount,
        principals: with_workflow(),
        input: z::object([("objectId", id()), ("changes", changes_param().optional())]),
        output: z::object([
            ("linked", z::boolean()),
            ("itemId", id().optional()),
            ("locked", z::boolean()),
            ("following", z::boolean()),
            ("mayEdit", z::boolean()),
            ("reason", z::string().optional()),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({ "objectId": EXAMPLE_ID })],
        handler: handler(copy_of),
        ..defaults()
    })
}

async fn copies_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let object_ids = strings_of(&input, "objectIds");
    let kinds = strings_of(&input, "kinds");
    if object_ids.is_none() == kinds.is_none() {
        return Err(invalid("objectIds", "Name the objects to ask about (objectIds), or the item kinds whose copies to list (kinds), one of them.").into());
    }
    if object_ids.as_ref().is_some_and(|ids| ids.len() > COPIES_LIST_MOST) {
        return Err(invalid("objectIds", format!("Name at most {COPIES_LIST_MOST} objects a call; ask again for the rest.")).into());
    }
    let definitions = input.get("definitions") == Some(&Value::Bool(true));
    if definitions && object_ids.is_none() {
        return Err(invalid("definitions", "Definitions come only for the objects named (objectIds).").into());
    }
    let db = db_of(&ctx)?;
    let sub_account_id = place_of(&ctx.tenant)?.sub_account_id;
    let found = match &kinds {
        Some(kinds) => copies_of_kinds(db, &sub_account_id, kinds).await?,
        None => copies_of_objects(db, &sub_account_id, &object_ids.unwrap_or_default(), false, false).await?,
    };
    let cards: Vec<&CopyRow> = found.iter().filter(|f| setup_kind(&f.item_kind).is_some_and(|k| k.card_only())).map(|f| &f.copy).collect();
    let mut shown = definitions_at(db, &cards).await?;
    if definitions && let Some(site) = setup_kind("site") {
        for definition in shown.values_mut() {
            *definition = Value::Object(site.fitted(&caller_in(&ctx, &sub_account_id, false), &json_object(definition)).await.map_err(|error| refusal_of(&error))?.0);
        }
    }
    let copies: Vec<Value> = found
        .iter()
        .map(|f| {
            let definition = shown.get(&f.copy.id);
            let type_ = definition.and_then(|d| setup_kind(&f.item_kind).filter(|k| k.card_only()).and_then(|k| k.card_type_of(&json_object(d))));
            let mut out = json_object(&json!({
                "objectId": f.copy.object_id,
                "itemId": f.copy.item_id,
                "kind": f.item_kind,
                "name": f.item_name,
                "locked": f.locked,
                "following": f.copy.state == "following",
                "saved": f.saved,
            }));
            if let Some(type_) = type_ {
                out.insert("type".into(), Value::String(type_));
            }
            if let (true, Some(definition)) = (definitions, definition) {
                out.insert("definition".into(), definition.clone());
            }
            Value::Object(out)
        })
        .collect();
    Ok(json!({ "copies": copies }))
}

fn copies_list_tool() -> Tool {
    shared_tool(Tool {
        name: COPIES_LIST,
        title: "Which objects are Shared item copies",
        description: "Use this to tell which objects of this Sub-account are linked copies of the Account's Shared items: of the objects named (objectIds, at most 500 a call), or every copy of some item kinds (kinds, such as site and form for templates the Account saved, at most 500, newest item first). Each copy comes with its item's id, kind and name, whether the Account locked it, whether it still follows the item's updates, and who saved the item from which Sub-account (saved). A site's copy is a template card only, with no object here: its objectId is the card's id and type its project type (such as funnel); with definitions and objectIds, each such card comes with the definition it shows, which a project started from it takes. Objects that are no copy are left out.",
        scope: ToolScope::SubAccount,
        principals: with_workflow(),
        input: z::object([
            ("objectIds", list_param(id()).optional()),
            ("kinds", list_param(item_kind()).optional()),
            (
                "definitions",
                z::preprocess(
                    |value, _| match value {
                        Some(Value::String(text)) if text == "true" => Some(Value::Bool(true)),
                        Some(Value::String(text)) if text == "false" => Some(Value::Bool(false)),
                        other => other,
                    },
                    z::boolean(),
                )
                .optional(),
            ),
        ]),
        output: z::object([(
            "copies",
            z::array(z::object([
                ("objectId", id()),
                ("itemId", id()),
                ("kind", item_kind()),
                ("name", z::string()),
                ("locked", z::boolean()),
                ("following", z::boolean()),
                ("saved", saved().nullable()),
                ("type", z::string().optional()),
                ("definition", z::unknown().optional()),
            ])),
        )]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({ "objectIds": [EXAMPLE_ID] }), json!({ "kinds": ["site", "form"] })],
        handler: handler(copies_list),
        ..defaults()
    })
}

async fn pipeline_unchanged(ctx: &Ctx, item: &ItemRow, kind: &dyn SetupKind, copy: &CopyRow, preview: bool) -> Result<bool, SetupError> {
    if !preview {
        caller_in(ctx, &copy.sub_account_id, kind.own_right())
            .call_value("pipelines.update", json!({ "id": copy.object_id }), Some(&format!("relink:{}", copy.object_id)))
            .await?;
    }
    Ok(drifted(ctx, item, kind, copy).await?.0.is_empty())
}

async fn drifted(ctx: &Ctx, item: &ItemRow, kind: &dyn SetupKind, copy: &CopyRow) -> Result<(Vec<String>, String), SetupError> {
    let current = kind.export(&caller_in(ctx, &copy.sub_account_id, false), &copy.object_id).await?;
    let followed = wanted_in(ctx, item, kind, &copy.sub_account_id, copy.version).await?;
    let mut changes: Vec<String> = copy_differences(kind, copy, &current.definition, &followed, copy.version).into_iter().map(|c| c.description).collect();
    if item.setting_key.is_none() && current.name != item.name {
        changes.push(format!("It is called \"{}\" here, where the item is called \"{}\".", current.name, item.name));
    }
    Ok((changes, json!(part_prints(&kind.untold(&current.definition, &followed))).to_string()))
}

async fn drift(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let sub_account_id = place_of(&ctx.tenant)?.sub_account_id;
    let mut asked = strings_of(&input, "objectIds").unwrap_or_default();
    if let Some(changes) = touched_changes(&input) {
        asked.extend(objects_touched(&sub_account_id, &changes));
    }
    let mut copies: Vec<Value> = Vec::new();
    for found in copies_of_objects(db, &sub_account_id, &asked, false, false).await? {
        if found.locked || found.copy.state != "following" {
            continue;
        }
        let Some(item) = load_item(db, &found.copy.item_id, false).await? else { continue };
        let Some(kind) = setup_kind(&item.kind) else { continue };
        if kind.part_overrides() || kind.card_only() {
            continue;
        }
        let (changes, content) = match drifted(&ctx, &item, kind.as_ref(), &found.copy).await {
            Ok(found) => found,
            Err(_) if input.get("changes").is_some() => (vec!["It could not be compared with the item.".to_owned()], String::new()),
            Err(_) => continue,
        };
        copies.push(json!({ "objectId": found.copy.object_id, "itemId": item.id, "changes": changes, "content": content }));
    }
    Ok(json!({ "copies": copies }))
}

fn drift_tool() -> Tool {
    shared_tool(Tool {
        name: COPY_DRIFT,
        title: "Read how copies differ from their version",
        description: "For the objects named that are this Sub-account's copies still following an unlocked Shared item, how each differs from the version it follows, in words (its kind's own comparison, as shared-items.follow's preview lists them) and a print of what else the next push would overwrite. A kind whose copy keeps its own changes part by part (a Live AI agent) is left out. The tool layer asks it around a person's edit of such an object, to tell whether that edit made the copy its own.",
        scope: ToolScope::SubAccount,
        principals: with_workflow(),
        input: z::object([("objectIds", list_param(id())), ("changes", changes_param().optional())]),
        output: z::object([("copies", z::array(z::object([("objectId", id()), ("itemId", id()), ("changes", z::array(z::string())), ("content", z::string())])))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({ "objectIds": [EXAMPLE_ID] })],
        handler: handler(drift),
        ..defaults()
    })
}

async fn list_items(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let mut items: Vec<Value> = Vec::new();
    for item in load_items(db_of(&ctx)?, str_of(&input, "kind")).await? {
        items.push(item_out(&ctx, &item).await?);
    }
    Ok(json!({ "items": items }))
}

fn list_tool() -> Tool {
    shared_tool(Tool {
        name: "shared-items.list",
        title: "List Shared items",
        description: "The Account's Shared items, oldest first, optionally of one kind: each as shared-items.get reads it, with its latest definition and its linked copies in the Sub-accounts you reach.",
        input: z::object([("kind", item_kind().optional())]),
        output: z::object([("items", z::array(shared_item()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({}), json!({ "kind": "pipeline" })],
        handler: handler(list_items),
        ..defaults()
    })
}

async fn sources(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let sub_account_id = str_of(&input, "subAccountId").unwrap_or_default().to_owned();
    require_reach(&ctx, std::slice::from_ref(&sub_account_id)).await?;
    let kind = sharable(str_of(&input, "kind").unwrap_or_default())?;
    match kind.list(&caller_in(&ctx, &sub_account_id, false)).await {
        Ok(listed) => Ok(json!({ "objects": listed.iter().map(|o| json!({ "id": o.id, "name": o.name })).collect::<Vec<_>>() })),
        Err(error) => Err(read_refusal(error)?.into()),
    }
}

fn sources_tool() -> Tool {
    shared_tool(Tool {
        name: "shared-items.sources.list",
        calls: Some(Calls::Any),
        title: "List what a Shared item can be made from",
        description: "The objects of one kind in a Sub-account you reach, by name, such as its pipelines or workflows: what a Shared item can be made from. shared-items.sources.get reads one's definition for shared-items.create.",
        input: z::object([("subAccountId", id()), ("kind", item_kind())]),
        output: z::object([("objects", z::array(z::object([("id", z::string()), ("name", z::string())])))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({ "subAccountId": EXAMPLE_ID, "kind": "pipeline" })],
        handler: handler(sources),
        ..defaults()
    })
}

async fn read_taken(kind: &dyn SetupKind, from: &SetupCaller, object_id: &str) -> Result<Exported, SetupError> {
    kind.taken(from, kind.export(from, object_id).await?).await
}

async fn source(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let sub_account_id = str_of(&input, "subAccountId").unwrap_or_default().to_owned();
    require_reach(&ctx, std::slice::from_ref(&sub_account_id)).await?;
    let kind_name = str_of(&input, "kind").unwrap_or_default().to_owned();
    let kind = sharable(&kind_name)?;
    let from = caller_in(&ctx, &sub_account_id, false);
    match read_taken(kind.as_ref(), &from, str_of(&input, "objectId").unwrap_or_default()).await {
        Ok(taken) => Ok(json!({ "kind": kind_name, "name": taken.name, "definition": taken.definition })),
        Err(error) => Err(read_refusal(error)?.into()),
    }
}

fn source_tool() -> Tool {
    shared_tool(Tool {
        name: "shared-items.sources.get",
        calls: Some(Calls::Any),
        title: "Read what a Shared item would be made from",
        description: "One object of a Sub-account you reach (a pipeline, workflow, Calendar...) as a Shared item's definition in its kind's own format, with its name: what shared-items.create takes to make an item from it, or shared-items.publish to make it the next version.",
        input: z::object([("subAccountId", id()), ("kind", item_kind()), ("objectId", id())]),
        output: z::object([("kind", item_kind()), ("name", z::string()), ("definition", z::unknown())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({ "subAccountId": EXAMPLE_ID, "kind": "pipeline", "objectId": EXAMPLE_ID })],
        handler: handler(source),
        ..defaults()
    })
}

pub fn item_tools() -> Vec<Tool> {
    vec![
        create_tool(),
        get_tool(),
        list_tool(),
        sources_tool(),
        source_tool(),
        link_tool(),
        unlink_tool(),
        lock_tool(),
        override_tool(),
        follow_tool(),
        copy_of_tool(),
        copies_list_tool(),
        drift_tool(),
    ]
}
