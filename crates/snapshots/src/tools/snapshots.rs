// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use base64::Engine;
use madops_base::context::{Ctx, kept};
use madops_base::db::database_now;
use madops_base::error::{Error, ErrorCode};
use madops_base::ids::new_id;
use madops_base::json::{iso_ms, js_ordered, stringify};
use madops_base::record::{db_of, forbidden, invalid, not_found};
use madops_base::seams::copying::{SetupError, caller_in, is_missing_tool, setup_kind};
use madops_base::shared::templates::{TemplateCard, TemplatePreview, card_matches, template_cards_page, template_list_input};
use madops_base::tool::{ActionClass, Calls, RoleAction, Tool, ToolScope, handler};
use madops_base::z::{self, js_trim};
use serde_json::{Value, json};

use super::{int_of, permission, str_of};
use crate::define::{EXAMPLE_ID, snapshot_tool};
use crate::reach::{require_origin, require_reach};
use crate::schemas::{SNAPSHOT_KINDS, choice, id, item_kind, snapshot, starter};
use crate::snapshot::{capture, check_choice, describe_content, live_snap, no_starter, refusal, snap_out, versions_out};
use crate::starters::{offered, starter_by_id, StarterDef};
use crate::store::{SNAPSHOT_KIND, Snap, VERSION_KIND, Version, list_snaps, load_version, load_versions, log_row, protected_placed, save_snap, save_version};

pub fn tools() -> Vec<Tool> {
    vec![create_tool(), items_tool(), update_tool(), get_tool(), list_tool(), delete_tool(), starters_tool(), copy_tool()]
}

fn as_list(value: Option<Value>) -> Option<Value> {
    match value {
        None => None,
        Some(Value::Array(items)) => Some(Value::Array(items)),
        Some(other) => Some(Value::Array(vec![other])),
    }
}

fn choices(input: &Value, key: &str) -> Option<Vec<Value>> {
    input.get(key).and_then(Value::as_array).cloned()
}

fn new_version(snapshot_id: &str, number: i64, from: Option<String>, choice: Vec<Value>, captured: crate::snapshot::Captured) -> Version {
    Version {
        id: new_id(),
        snapshot_id: snapshot_id.to_owned(),
        version: number,
        from_sub_account_id: from,
        choice: Value::Array(choice),
        items: captured.items,
        bindings: captured.bindings,
        counts: captured.counts,
        content: captured.content,
        deleted_at: None,
        created_at: String::new(),
        row_version: 0,
    }
}

fn new_snap(name: String, source_kind: &str, source_name: Option<String>, protected: bool) -> Snap {
    Snap { id: new_id(), name, latest_version: 1, source_kind: source_kind.to_owned(), source_name, protected, deleted_at: None, row_version: 0 }
}

fn create_tool() -> Tool {
    snapshot_tool(Tool {
        name: "snapshots.create",
        for_agencies: true,
        calls: Some(Calls::Any),
        title: "Make a Snapshot",
        description: "Makes a Snapshot of a Sub-account's setup: the items or whole kinds chosen (pipelines, workflows, Calendars, forms, templates, custom fields, Roles and more), and the items they refer to, each marked with what needs it. It never holds Records, conversations, payments, credentials or connections; phone numbers, Payment accounts and Users become bindings to choose when it is applied.",
        input: z::object([("name", z::string().trim().min(1)), ("fromSubAccountId", id()), ("items", z::array(choice()))]),
        output: snapshot(),
        tables: vec!["snapshots", "snapshot_versions"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Create),
        examples: vec![json!({ "name": "Dental starter", "fromSubAccountId": EXAMPLE_ID, "items": [{ "kind": "pipeline", "all": true }] })],
        handler: handler(create),
        ..Tool::default()
    })
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let from = str_of(&input, "fromSubAccountId").unwrap_or_default().to_owned();
    require_reach(&ctx, std::slice::from_ref(&from)).await?;
    let choice = choices(&input, "items").unwrap_or_default();
    check_choice(&choice)?;
    let captured = capture(&ctx, &from, &choice).await?;
    let snap = save_snap(db, &new_snap(str_of(&input, "name").unwrap_or_default().to_owned(), "own", None, false)).await?;
    let version = save_version(db, &new_version(&snap.id, 1, Some(from), choice, captured)).await?;
    log_row(&ctx, SNAPSHOT_KIND, None, &snap, None)?;
    log_row(&ctx, VERSION_KIND, None, &version, None)?;
    snap_out(&ctx, &snap).await
}

fn items_tool() -> Tool {
    snapshot_tool(Tool {
        name: "snapshots.items.list",
        calls: Some(Calls::Any),
        title: "List what a Snapshot can take from a Sub-account",
        description: "A Sub-account's setup that a Snapshot can hold, by kind, each item with its id and name, for snapshots.create's items. Kinds no module here can copy yet, or that you may not read there, are left out, and so is what a protected Snapshot placed there, which cannot go in another Snapshot.",
        input: z::object([("subAccountId", id()), ("kinds", z::preprocess(|value, _| as_list(value), z::array(item_kind())).optional())]),
        output: z::object([("kinds", z::array(z::object([("kind", item_kind()), ("items", z::array(z::object([("id", id()), ("name", z::string())])))])))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::Create),
        examples: vec![json!({ "subAccountId": EXAMPLE_ID }), json!({ "subAccountId": EXAMPLE_ID, "kinds": ["pipeline"] })],
        handler: handler(items),
        ..Tool::default()
    })
}

async fn items(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let sub_account_id = str_of(&input, "subAccountId").unwrap_or_default().to_owned();
    require_reach(&ctx, std::slice::from_ref(&sub_account_id)).await?;
    let c = caller_in(&ctx, &sub_account_id, false);
    let shielded = protected_placed(db_of(&ctx)?, &sub_account_id).await?;
    let asked: Option<Vec<String>> = input.get("kinds").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect());
    let wanted: Vec<&str> = SNAPSHOT_KINDS.iter().copied().filter(|k| asked.as_ref().is_none_or(|asked| asked.iter().any(|a| a == k))).collect();
    let mut kinds = Vec::new();
    for kind in wanted {
        let Some(adapter) = setup_kind(kind) else { continue };
        match adapter.list(&c).await {
            Ok(listed) => {
                let items: Vec<Value> = listed.iter().filter(|l| !shielded.contains(&l.id)).map(|l| json!({ "id": l.id, "name": l.name })).collect();
                kinds.push(json!({ "kind": kind, "items": items }));
            }
            Err(error) => {
                let forbidden = matches!(&error, SetupError::Failed(failed) if failed.error.code == ErrorCode::Forbidden);
                if !is_missing_tool(&error) && !forbidden {
                    return Err(refusal(&error));
                }
            }
        }
    }
    Ok(json!({ "kinds": kinds }))
}

fn update_tool() -> Tool {
    snapshot_tool(Tool {
        name: "snapshots.update",
        calls: Some(Calls::Any),
        title: "Make a new Snapshot version",
        description: "Makes a new version of a Snapshot from its Sub-account as it is now, with the same choice of items unless items names another; earlier versions stay and can still be applied. With only a name, renames it.",
        input: z::object([("id", id()), ("name", z::string().trim().min(1).optional()), ("items", z::array(choice()).optional())]),
        output: snapshot(),
        tables: vec!["snapshots", "snapshot_versions"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        examples: vec![json!({ "id": EXAMPLE_ID }), json!({ "id": EXAMPLE_ID, "name": "Dental starter, spring" })],
        handler: handler(update),
        ..Tool::default()
    })
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let before = live_snap(&ctx, str_of(&input, "id").unwrap_or_default(), true).await?;
    let name = str_of(&input, "name").map(str::to_owned);
    let asked = choices(&input, "items");
    if let (Some(name), None) = (&name, &asked) {
        if *name == before.name {
            let out = snap_out(&ctx, &before).await?;
            return Ok(kept(&ctx, out));
        }
        let snap = save_snap(db, &Snap { name: name.clone(), ..before.clone() }).await?;
        log_row(&ctx, SNAPSHOT_KIND, Some(&before), &snap, None)?;
        return snap_out(&ctx, &snap).await;
    }
    let all = load_versions(db, &before.id, true).await?;
    let last = all.iter().rev().find(|v| v.deleted_at.is_none()).or_else(|| all.last());
    let Some((last, from)) = last.and_then(|l| l.from_sub_account_id.clone().map(|from| (l, from))) else {
        return Err(invalid(
            "id",
            format!("{} was not made from a Sub-account here, so there is nothing to make it again from. Apply it, then make a Snapshot of that Sub-account.", before.name),
        )
        .into());
    };
    let choice = asked.unwrap_or_else(|| last.choice.as_array().cloned().unwrap_or_default());
    check_choice(&choice)?;
    require_reach(&ctx, std::slice::from_ref(&from)).await?;
    let captured = capture(&ctx, &from, &choice).await?;
    let number = all.iter().map(|v| v.version).max().unwrap_or(0) + 1;
    let version = save_version(db, &new_version(&before.id, number, Some(from), choice, captured)).await?;
    let snap = save_snap(db, &Snap { name: name.unwrap_or_else(|| before.name.clone()), latest_version: number, ..before.clone() }).await?;
    log_row(&ctx, SNAPSHOT_KIND, Some(&before), &snap, None)?;
    log_row(&ctx, VERSION_KIND, None, &version, None)?;
    snap_out(&ctx, &snap).await
}

fn get_tool() -> Tool {
    snapshot_tool(Tool {
        name: "snapshots.get",
        title: "Read a Snapshot",
        description: "A Snapshot with its versions, each with its items, bindings and counts. With files, also its versioned export in the public formats, one file per item; a protected copy's files are never given, nor those of a Snapshot made from a Sub-account outside your reach.",
        input: z::object([("id", id()), ("files", z::query_boolean().optional())]),
        output: snapshot().extend([("files", z::array(z::object([("path", z::string()), ("contentBase64", z::string())])).nullable())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(get),
        ..Tool::default()
    })
}

fn indent(out: &mut String, depth: usize) {
    out.push('\n');
    out.push_str(&"  ".repeat(depth));
}

fn write_pretty(out: &mut String, value: &Value, depth: usize) {
    match value {
        Value::Array(items) if !items.is_empty() => {
            out.push('[');
            for (n, item) in items.iter().enumerate() {
                if n > 0 {
                    out.push(',');
                }
                indent(out, depth + 1);
                write_pretty(out, item, depth + 1);
            }
            indent(out, depth);
            out.push(']');
        }
        Value::Object(map) if !map.is_empty() => {
            out.push('{');
            for (n, (key, item)) in map.iter().enumerate() {
                if n > 0 {
                    out.push(',');
                }
                indent(out, depth + 1);
                out.push_str(&stringify(&Value::String(key.clone())));
                out.push_str(": ");
                write_pretty(out, item, depth + 1);
            }
            indent(out, depth);
            out.push('}');
        }
        other => out.push_str(&stringify(other)),
    }
}

fn file_content(value: &Value) -> String {
    let mut out = String::new();
    write_pretty(&mut out, &js_ordered(value.clone()), 0);
    out.push('\n');
    base64::engine::general_purpose::STANDARD.encode(out.as_bytes())
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let snap = live_snap(&ctx, str_of(&input, "id").unwrap_or_default(), false).await?;
    let mut out = snap_out(&ctx, &snap).await?;
    if input.get("files").and_then(Value::as_bool) != Some(true) {
        out["files"] = Value::Null;
        return Ok(out);
    }
    if snap.protected {
        return Err(forbidden(
            format!("{} was shared protected: it can be applied, but its files cannot be exported.", snap.name),
            Some("Read it without files, or apply it with snapshots.apply; only the Account that shared it can export its files."),
        )
        .into());
    }
    let versions = load_versions(db_of(&ctx)?, &snap.id, false).await?;
    let from: Vec<Option<String>> = versions.iter().map(|v| v.from_sub_account_id.clone()).collect();
    require_origin(&ctx, &snap.name, &from, "export its files").await?;
    let whole = json!({ "format": 1, "name": snap.name, "latestVersion": snap.latest_version, "versions": versions_out(&versions) });
    let mut files = vec![json!({ "path": "snapshot.json", "contentBase64": file_content(&whole) })];
    for v in &versions {
        for (n, item) in v.content_list().iter().enumerate() {
            let kind = item.get("kind").and_then(Value::as_str).unwrap_or_default();
            files.push(json!({ "path": format!("v{}/{kind}/{:03}.json", v.version, n + 1), "contentBase64": file_content(item) }));
        }
    }
    out["files"] = Value::Array(files);
    Ok(out)
}

fn list_tool() -> Tool {
    snapshot_tool(Tool {
        name: "snapshots.list",
        title: "List the Account's Snapshots",
        description: "The Account's Snapshots, made here, imported, bought or copied from a starter, each with its versions and source.",
        input: z::object([]),
        output: z::object([("snapshots", z::array(snapshot()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        examples: vec![json!({})],
        handler: handler(list),
        ..Tool::default()
    })
}

async fn list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let mut out = Vec::new();
    for snap in list_snaps(db_of(&ctx)?).await? {
        out.push(snap_out(&ctx, &snap).await?);
    }
    Ok(json!({ "snapshots": out }))
}

fn delete_tool() -> Tool {
    snapshot_tool(Tool {
        name: "snapshots.delete",
        title: "Delete a Snapshot",
        description: "Moves a Snapshot to the trash, or deletes one version of it. Sub-accounts it was applied to never change. Undo brings it back with its versions.",
        input: z::object([("id", id()), ("version", z::number().int().optional())]),
        output: snapshot(),
        tables: vec!["snapshots", "snapshot_versions"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Delete),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(delete),
        ..Tool::default()
    })
}

async fn delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let before = live_snap(&ctx, str_of(&input, "id").unwrap_or_default(), true).await?;
    let Some(wanted) = int_of(&input, "version") else {
        let snap = save_snap(db, &Snap { deleted_at: Some(iso_ms(database_now(db).await?)), ..before.clone() }).await?;
        log_row(&ctx, SNAPSHOT_KIND, Some(&before), &snap, None)?;
        return snap_out(&ctx, &snap).await;
    };
    let version = match load_version(db, &before.id, wanted, true).await? {
        Some(v) if v.deleted_at.is_none() => v,
        _ => return Err(not_found().into()),
    };
    let live: Vec<Version> = load_versions(db, &before.id, false).await?.into_iter().filter(|v| v.version != version.version).collect();
    let Some(last) = live.last() else {
        return Err(invalid("version", format!("Version {} is the only one left; delete the Snapshot instead.", version.version)).into());
    };
    let gone = save_version(db, &Version { deleted_at: Some(iso_ms(database_now(db).await?)), ..version.clone() }).await?;
    log_row(&ctx, VERSION_KIND, Some(&version), &gone, None)?;
    if before.latest_version != last.version {
        let snap = save_snap(db, &Snap { latest_version: last.version, ..before.clone() }).await?;
        log_row(&ctx, SNAPSHOT_KIND, Some(&before), &snap, None)?;
        return snap_out(&ctx, &snap).await;
    }
    snap_out(&ctx, &before).await
}

fn starters_tool() -> Tool {
    snapshot_tool(Tool {
        name: "snapshots.starters.list",
        scope: ToolScope::Either,
        title: "List starter Snapshots",
        description: "Our starter Snapshots, one per business type, that any Account can apply or copy. Healthcare starters are not offered yet. Also as template cards (cards: category is the business type).",
        input: template_list_input(),
        output: z::object([("starters", z::array(starter()))]).extend(template_cards_page().shape().unwrap_or_default().iter().map(|(k, s)| (k.as_str(), s.clone()))),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        examples: vec![json!({})],
        handler: handler(starters),
        ..Tool::default()
    })
}

fn card(s: &StarterDef) -> TemplateCard {
    TemplateCard {
        id: s.id.to_owned(),
        kind: "snapshot-starter".into(),
        name: s.name.to_owned(),
        description: Some(format!("Our starter Snapshot for {}.", s.business_type)),
        category: Some(s.business_type.to_owned()),
        tags: Vec::new(),
        source: "built-in".into(),
        updated_at: None,
        preview: TemplatePreview::None,
        saved: None,
    }
}

async fn starters(input: Value, _ctx: Ctx) -> Result<Value, Error> {
    let found: Vec<&StarterDef> = offered().into_iter().filter(|s| card_matches(&card(s), str_of(&input, "query"), str_of(&input, "category"), str_of(&input, "source"))).collect();
    Ok(json!({
        "starters": found.iter().map(|s| json!({ "id": s.id, "name": s.name, "businessType": s.business_type, "healthcare": s.healthcare })).collect::<Vec<_>>(),
        "cards": found.iter().map(|s| card(s)).collect::<Vec<_>>(),
        "nextCursor": null,
    }))
}

fn copy_tool() -> Tool {
    snapshot_tool(Tool {
        name: "snapshots.copy",
        title: "Copy a starter into the Account",
        description: "Copies one of our starter Snapshots into the Account's Snapshots, at version 1, naming the starter as its source; without a name it is called after the starter with \"(your copy)\", so it is never mistaken for the starter. The copy never changes when we update the starter.",
        input: z::object([("starterId", z::string()), ("name", z::string().optional())]),
        output: snapshot(),
        tables: vec!["snapshots", "snapshot_versions"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Create),
        examples: vec![json!({ "starterId": "plumbing" })],
        handler: handler(copy),
        ..Tool::default()
    })
}

async fn copy(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let starter_id = str_of(&input, "starterId").unwrap_or_default();
    let s = starter_by_id(starter_id).ok_or_else(|| no_starter(starter_id))?;
    let captured = describe_content(&s.content);
    let name = str_of(&input, "name").map(js_trim).filter(|n| !n.is_empty()).map_or_else(|| format!("{} (your copy)", s.name), str::to_owned);
    let snap = save_snap(db, &new_snap(name, "starter", Some(s.name.to_owned()), false)).await?;
    let version = save_version(db, &new_version(&snap.id, 1, None, Vec::new(), captured)).await?;
    log_row(&ctx, SNAPSHOT_KIND, None, &snap, None)?;
    log_row(&ctx, VERSION_KIND, None, &version, None)?;
    snap_out(&ctx, &snap).await
}
