// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use madops_base::context::{Ctx, NestedCallOptions, kept};
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::event_jobs::event_job_input;
use madops_base::js::truthy;
use madops_base::record::kinds::{record_names, standard_values};
use madops_base::record::{EXAMPLE_ID, PRINCIPALS, Place, db_of, hold_records, invalid, not_found, one, place_of, record_tool, rows, text};
use madops_base::shared::js;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::z;
use madops_base::z::Schema;
use serde_json::{Value, json};

use super::common::{ID, MEMBER, actor, instant, locked_contacts, require_contacts};
use super::portal::{business_name, member_part};
use crate::access::member_here;
use crate::files::{NewShare, SHARE_LINE, ShareRow, contact_file, end_share, file_record, hidden_sources, insert_share, live_shares, shared_files};
use crate::members::{is_member, live_member, member_name, member_row};
use crate::portal::{PORTAL_URL_CALLS, portal_action, portal_of_place, portal_url};
use crate::store::{MEMBERSHIPS, member_data};
use crate::util::{iso, unique};

pub const FILES_SHARED: &str = "memberships.portal.files-shared";
pub const FILE_UPLOADED: &str = "memberships.portal.file-uploaded";
pub const FILES_PURPOSE: &str = "informational:portal-files";

const UPLOAD_TYPES: [(&str, &[&str]); 19] = [
    ("application/pdf", &["pdf"]),
    ("image/png", &["png"]),
    ("image/jpeg", &["jpg", "jpeg"]),
    ("image/gif", &["gif"]),
    ("image/webp", &["webp"]),
    ("image/heic", &["heic", "heif"]),
    ("image/heif", &["heic", "heif"]),
    ("text/plain", &["txt"]),
    ("text/csv", &["csv"]),
    ("application/rtf", &["rtf"]),
    ("application/msword", &["doc"]),
    ("application/vnd.ms-excel", &["xls"]),
    ("application/vnd.ms-powerpoint", &["ppt"]),
    ("application/vnd.openxmlformats-officedocument.wordprocessingml.document", &["docx"]),
    ("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet", &["xlsx"]),
    ("application/vnd.openxmlformats-officedocument.presentationml.presentation", &["pptx"]),
    ("application/vnd.oasis.opendocument.text", &["odt"]),
    ("application/vnd.oasis.opendocument.spreadsheet", &["ods"]),
    ("application/vnd.oasis.opendocument.presentation", &["odp"]),
];

static BY_EXTENSION: LazyLock<BTreeMap<&'static str, &'static str>> = LazyLock::new(|| {
    let mut out = BTreeMap::new();
    for (kind, extensions) in UPLOAD_TYPES {
        for e in extensions {
            out.insert(*e, kind);
        }
    }
    out
});

static EXTENSION: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?i-u)\.([a-z0-9]+)$").expect("the extension pattern compiles"));

fn upload_type(name: &str, declared: Option<&str>) -> Result<String, Error> {
    let extension = EXTENSION.captures(js::trim(name)).and_then(|c| c.get(1)).map(|m| m.as_str().to_ascii_lowercase()).unwrap_or_default();
    let kind = js::to_lower(js::trim(declared.unwrap_or("").split(';').next().unwrap_or("")));
    let allowed = "PDF, pictures (PNG, JPEG, GIF, WebP, HEIC), text, CSV and office documents";
    let Some(by_name) = BY_EXTENSION.get(extension.as_str()) else {
        return Err(invalid("contentBase64", &format!("{name} is not a type you can upload here. You can upload {allowed}.")).into());
    };
    let declared_ok = UPLOAD_TYPES.iter().find(|(t, _)| *t == kind).is_some_and(|(_, extensions)| extensions.contains(&extension.as_str()));
    if !kind.is_empty() && kind != "application/octet-stream" && !declared_ok {
        return Err(invalid("contentBase64", &format!("{name} says it is {kind}, which its name does not match. You can upload {allowed}.")).into());
    }
    Ok((*by_name).to_owned())
}

fn base64_bytes(content: &str) -> i64 {
    let clean: String = content.chars().filter(|c| !js::is_space(*c)).collect();
    let padding = if clean.ends_with("==") {
        2
    } else if clean.ends_with('=') {
        1
    } else {
        0
    };
    (((js::len16(&clean) * 3) / 4) as i64 - padding).max(0)
}

fn shared_file_out() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("shareId", ID.clone()),
        ("sourceFileId", ID.clone()),
        ("name", z::string()),
        ("contentType", z::string()),
        ("sizeBytes", z::number().int()),
        ("folder", z::string().nullable()),
    ])
}

fn share_out_schema() -> Schema {
    z::object([("id", ID.clone()), ("kind", z::enumeration(&["file", "folder"])), ("targetId", ID.clone()), ("name", z::string()), ("sharedAt", instant())])
}

fn share_out(s: &ShareRow) -> Value {
    json!({ "id": s.id, "kind": s.kind, "targetId": s.target_id, "name": s.name, "sharedAt": iso(s.created_at) })
}

fn targets() -> Schema {
    z::object([
        ("contactId", ID.clone().optional()),
        ("fileIds", z::array(ID.clone()).max(100).optional()),
        ("folderIds", z::array(ID.clone()).max(100).optional()),
        ("fileId", ID.clone().optional()),
        ("folderId", ID.clone().optional()),
    ])
}

struct Named {
    files: Vec<String>,
    folders: Vec<String>,
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value.and_then(Value::as_array).into_iter().flatten().filter_map(|v| v.as_str().map(str::to_owned)).collect()
}

fn targets_of(input: &Value) -> Named {
    let mut files = strings(input.get("fileIds"));
    files.extend(input.get("fileId").and_then(Value::as_str).map(str::to_owned));
    let mut folders = strings(input.get("folderIds"));
    folders.extend(input.get("folderId").and_then(Value::as_str).map(str::to_owned));
    Named { files: unique(&files), folders: unique(&folders) }
}

async fn contact_of(ctx: &Ctx, db: &Db, place: &Place, input: &Value, named: &Named) -> Result<String, Error> {
    let id = match input.get("contactId").and_then(Value::as_str) {
        Some(id) => id.to_owned(),
        None => {
            let first = if let Some(file) = named.files.first() {
                file_record(db, place, "file", file).await?
            } else if let Some(folder) = named.folders.first() {
                file_record(db, place, "folder", folder).await?
            } else {
                None
            };
            match first {
                Some(id) => id,
                None => {
                    if named.files.len() + named.folders.len() == 0 {
                        return Err(invalid("fileIds", "Name the files or folders, or the Member.").into());
                    }
                    return Err(not_found().into());
                }
            }
        }
    };
    Ok(locked_contacts(ctx, db, place, &[id]).await?.into_iter().next().unwrap_or_default())
}

async fn require_member(ctx: &Ctx, db: &Db, place: &Place, contact_id: &str) -> Result<(), Error> {
    let row = member_row(db, place, contact_id, false).await?;
    if is_member(row.as_ref()) {
        return Ok(());
    }
    let names = record_names(db, &place.sub_account_id, &[contact_id.to_owned()], Some(&ctx.visibility)).await?;
    let name = names.get(contact_id).cloned().unwrap_or_else(|| "this contact".to_owned());
    let who = match name.strip_prefix("this ") {
        Some(rest) => format!("This {rest}"),
        None => name,
    };
    Err(invalid("contactId", &format!("{who} is not a Member{}: invite them with memberships.members.invite, then share.", if row.is_none() { " yet" } else { "" })).into())
}

async fn share(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let named = targets_of(&input);
    let contact_id = contact_of(&ctx, db, &place, &input, &named).await?;
    require_member(&ctx, db, &place, &contact_id).await?;
    let asked: Vec<(&str, &String)> = named.files.iter().map(|id| ("file", id)).chain(named.folders.iter().map(|id| ("folder", id))).collect();
    if asked.is_empty() {
        return Err(invalid("fileIds", "Name the files or folders to share.").into());
    }
    let held = live_shares(db, &place, &contact_id, true).await?;
    let mut shared = Vec::new();
    let mut batch_id: Option<String> = None;
    for (kind, id) in asked {
        let Some((found_id, found_name)) = contact_file(db, &place, &contact_id, kind, id).await? else { return Err(not_found().into()) };
        shared.push(json!({ "kind": kind, "id": found_id, "name": found_name }));
        if held.iter().any(|s| s.kind == kind && s.target_id == *id) {
            continue;
        }
        let made = insert_share(
            &ctx,
            db,
            &place,
            NewShare { batch_id: batch_id.clone(), contact_id: contact_id.clone(), kind: kind.to_owned(), target_id: found_id, name: found_name, shared_by: actor(&ctx) },
        )
        .await?;
        if batch_id.is_none() {
            batch_id = Some(made.batch_id);
        }
    }
    let out = json!({ "contactId": contact_id, "shared": shared });
    let Some(batch_id) = batch_id else { return Ok(kept(&ctx, out)) };
    crate::util::event(&ctx, FILES_SHARED, Some((SHARE_LINE, &batch_id)), json!({ "contactId": contact_id }));
    Ok(out)
}

async fn unshare(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let named = targets_of(&input);
    let contact_id = contact_of(&ctx, db, &place, &input, &named).await?;
    let files: BTreeSet<&String> = named.files.iter().collect();
    let folders: BTreeSet<&String> = named.folders.iter().collect();
    if files.len() + folders.len() == 0 {
        return Err(invalid("fileIds", "Name the files or folders to take out of the portal.").into());
    }
    let ending: Vec<ShareRow> = live_shares(db, &place, &contact_id, true).await?.into_iter().filter(|s| if s.kind == "file" { files.contains(&s.target_id) } else { folders.contains(&s.target_id) }).collect();
    if ending.is_empty() {
        return Ok(kept(&ctx, json!({ "unshared": [] })));
    }
    let mut unshared = Vec::new();
    for s in &ending {
        unshared.push(share_out(&end_share(&ctx, db, &place, s).await?));
    }
    Ok(json!({ "unshared": unshared }))
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let member = ctx.tenant.principal.kind == PrincipalKind::Member;
    let contact_id = if member {
        let contact_id = member_here(&ctx, db, &place).await?;
        if input.get("contactId").and_then(Value::as_str).is_some_and(|c| c != contact_id) {
            return Err(not_found().into());
        }
        member_part(db, &place, "files").await?;
        contact_id
    } else {
        let Some(wanted) = input.get("contactId").and_then(Value::as_str) else { return Err(invalid("contactId", "Name the Member's Contact.").into()) };
        let contact_id = require_contacts(&ctx, db, &place, &[wanted.to_owned()]).await?.into_iter().next().unwrap_or_default();
        live_member(db, &place, &contact_id, false).await?;
        contact_id
    };
    let files = shared_files(db, &place, &contact_id).await?;
    let shares = live_shares(db, &place, &contact_id, false).await?;
    let hidden = if member {
        BTreeSet::new()
    } else {
        let ids: Vec<String> = files.iter().map(|f| f.source_file_id.clone()).chain(shares.iter().filter(|s| s.kind == "file").map(|s| s.target_id.clone())).collect();
        hidden_sources(&ctx, db, &place, &ids).await?
    };
    let files: Vec<Value> = files.iter().filter(|f| !hidden.contains(&f.source_file_id)).map(|f| f.to_json()).collect();
    let shares: Vec<Value> = shares.iter().filter(|s| s.kind != "file" || !hidden.contains(&s.target_id)).map(share_out).collect();
    Ok(json!({ "contactId": contact_id, "files": files, "shares": shares }))
}

async fn link(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = member_here(&ctx, db, &place).await?;
    member_part(db, &place, "files").await?;
    let file_id = input["fileId"].as_str().unwrap_or("");
    if !shared_files(db, &place, &contact_id).await?.iter().any(|f| f.id == file_id) {
        return Err(not_found().into());
    }
    Ok(ctx.tools().call("records.files.link", json!({ "fileId": file_id })).await?.into_result()?)
}

async fn upload(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = member_here(&ctx, db, &place).await?;
    let portal = member_part(db, &place, "files").await?;
    let uploads = &portal.settings["uploads"];
    let limit = uploads["limitMb"].as_f64().unwrap_or(0.0);
    let name = input["name"].as_str().unwrap_or("").to_owned();
    let content = input["contentBase64"].as_str().unwrap_or("");
    let size = base64_bytes(content);
    if size as f64 > limit * 1024.0 * 1024.0 {
        return Err(invalid("contentBase64", &format!("{name} is larger than this portal's upload limit of {} MB; nothing was stored.", madops_base::json::js_number(limit))).into());
    }
    if size == 0 {
        return Err(invalid("contentBase64", &format!("{name} is empty; nothing was stored.")).into());
    }
    let content_type = upload_type(&name, input.get("contentType").and_then(Value::as_str))?;
    let mut folder_id: Option<String> = None;
    if let Some(picked) = uploads["folderId"].as_str() {
        let folder = one(
            db,
            "SELECT record_id, name FROM record_file_folders WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            &[text(&place.sub_account_id), text(&place.account_id), text(picked)],
        )
        .await?;
        if let Some(folder) = folder {
            if folder.string("record_id") == contact_id {
                folder_id = Some(picked.to_owned());
            } else {
                let mine = rows(
                    db,
                    "SELECT id FROM record_file_folders WHERE sub_account_id = $1 AND account_id = $2 AND record_id = $3 AND parent_id IS NULL AND lower(name) = lower($4) AND deleted_at IS NULL ORDER BY id LIMIT 1",
                    &[text(&place.sub_account_id), text(&place.account_id), text(&contact_id), text(folder.string("name"))],
                )
                .await?;
                if let Some(mine) = mine.first() {
                    folder_id = Some(mine.string("id"));
                } else {
                    let made = ctx.tools().call("records.files.folders.create", json!({ "recordId": contact_id, "name": folder.string("name") })).await?.into_result()?;
                    folder_id = made["id"].as_str().map(str::to_owned);
                }
            }
        }
    }
    let mut request = json!({ "recordId": contact_id, "name": name, "contentType": content_type, "contentBase64": content });
    if let Some(folder_id) = &folder_id {
        request["folderId"] = json!(folder_id);
    }
    let file = ctx.tools().call("records.files.upload", request).await?.into_result()?;
    crate::util::event(&ctx, FILE_UPLOADED, Some(("contact", &contact_id)), json!({ "contactId": contact_id, "fileId": file["id"], "name": file["name"] }));
    Ok(json!({ "fileId": file["id"], "name": file["name"], "sizeBytes": file["size"], "folderId": file.get("folderId").cloned().unwrap_or(Value::Null) }))
}

async fn tell(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nothing = |skipped: &str| Ok(kept(&ctx, json!({ "sent": false, "skipped": skipped })));
    let Some(batch_id) = input.get("recordId").and_then(Value::as_str).filter(|_| input["recordKind"] == SHARE_LINE) else { return nothing("The event names no share.") };
    let source = one(
        db,
        "SELECT contact_id FROM membership_file_shares WHERE sub_account_id = $1 AND account_id = $2 AND batch_id = $3 AND deleted_at IS NULL LIMIT 1",
        &[text(&place.sub_account_id), text(&place.account_id), text(batch_id)],
    )
    .await?;
    let Some(source) = source else { return nothing("The shares are gone.") };
    let contact_id = source.string("contact_id");
    hold_records(db, &place, std::slice::from_ref(&contact_id)).await?;
    let shares = rows(
        db,
        "SELECT name FROM membership_file_shares WHERE sub_account_id = $1 AND account_id = $2 AND batch_id = $3 AND contact_id = $4 AND deleted_at IS NULL ORDER BY created_at, id",
        &[text(&place.sub_account_id), text(&place.account_id), text(batch_id), text(&contact_id)],
    )
    .await?;
    if shares.is_empty() {
        return nothing("The shares are gone.");
    }
    let portal = portal_of_place(db, &place, false).await?;
    if !truthy(&portal.settings["enabled"]) || !portal.published || !truthy(&portal.settings["parts"]["files"]) {
        return nothing("The portal does not show files.");
    }
    let reach = standard_values(db, &place, "contact", std::slice::from_ref(&contact_id), &["email".to_owned()], false).await?;
    let email = reach.get(&contact_id).and_then(|r| r.get("email")).and_then(Value::as_str).unwrap_or("");
    if email.is_empty() {
        return nothing("The Member has no email.");
    }
    let name = business_name(&ctx, &portal).await?;
    let what = if shares.len() == 1 { format!("\"{}\"", shares[0].string("name")) } else { format!("{} items", shares.len()) };
    let url = portal_url(&ctx, &portal).await?.unwrap_or_default();
    let base = url.strip_suffix('/').unwrap_or(&url);
    let body = format!("{name} shared {what} with you.\n\nOpen your files: {base}/files");
    let subject = format!("{name} shared {} with you", if shares.len() == 1 { "a file" } else { "files" });
    let result = ctx
        .tools()
        .call_with(
            "conversations.send",
            json!({ "contactId": contact_id, "channel": "email", "subject": subject, "body": body, "purpose": FILES_PURPOSE, "system": portal_action(&if base.is_empty() { String::new() } else { format!("{base}/files") }, "Open your files") }),
            NestedCallOptions { key: Some(format!("files-shared-{batch_id}")), ..NestedCallOptions::default() },
        )
        .await?;
    match result.into_result() {
        Ok(_) => Ok(json!({ "sent": true, "skipped": null })),
        Err(error) => Ok(json!({ "sent": false, "skipped": error.message })),
    }
}

async fn notify(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some(contact_id) = input.get("recordId").and_then(Value::as_str).filter(|_| input["recordKind"] == "contact") else {
        return Ok(kept(&ctx, json!({ "notified": 0, "skipped": "The event names no Contact." })));
    };
    let file = one(
        db,
        "SELECT id, name FROM record_files WHERE sub_account_id = $1 AND account_id = $2 AND record_id = $3 AND created_by_kind = 'member' AND created_by_id = $3::text AND deleted_at IS NULL ORDER BY created_at DESC, id DESC LIMIT 1",
        &[text(&place.sub_account_id), text(&place.account_id), text(contact_id)],
    )
    .await?;
    let Some(file) = file else { return Ok(kept(&ctx, json!({ "notified": 0, "skipped": "The file is gone." }))) };
    let owners = rows(
        db,
        "SELECT owner_id AS id FROM record_state WHERE sub_account_id = $1 AND account_id = $2 AND record_id = $3 AND owner_id IS NOT NULL\n         UNION SELECT user_id FROM record_followers WHERE sub_account_id = $1 AND account_id = $2 AND record_id = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(contact_id)],
    )
    .await?;
    let staff = if owners.is_empty() {
        rows(
            db,
            "SELECT u.id FROM users u WHERE u.account_id = $2 AND u.deactivated_at IS NULL\n               AND (u.reach = 'all' OR EXISTS (SELECT 1 FROM user_reach r WHERE r.account_id = u.account_id AND r.user_id = u.id AND r.sub_account_id = $1))\n             ORDER BY u.id LIMIT 20",
            &[text(&place.sub_account_id), text(&place.account_id)],
        )
        .await?
    } else {
        owners
    };
    if staff.is_empty() {
        return Ok(kept(&ctx, json!({ "notified": 0, "skipped": "No User to tell." })));
    }
    let who = member_name(db, &place, contact_id).await?.unwrap_or_else(|| "A Member".to_owned());
    let file_id = file.string("id");
    let sent = ctx
        .tools()
        .call_with(
            "notifications.send",
            json!({
                "userIds": staff.iter().map(|s| s.string("id")).collect::<Vec<_>>(),
                "kind": "portal-upload",
                "title": format!("{who} uploaded a file"),
                "body": file.string("name"),
                "recordId": contact_id,
            }),
            NestedCallOptions { key: Some(format!("portal-upload-{file_id}")), ..NestedCallOptions::default() },
        )
        .await?;
    match sent.into_result() {
        Ok(_) => Ok(json!({ "notified": staff.len(), "skipped": null })),
        Err(error) => Ok(json!({ "notified": 0, "skipped": error.message })),
    }
}

pub fn tools() -> Vec<Tool> {
    let share_tool = record_tool(Tool {
        name: "memberships.portal.files.share",
        title: "Share files with a Member's portal",
        description: "Shares some of a Contact's own files, or folders with what they hold now, with that Contact's Client Portal (the Contact named, or the one the files are on); they must be a Member. The Member gets one email saying files were shared (one they can turn off) and opens each through a short-lived link. Files already shared are kept. Undo takes them out of the portal at once, and links already issued stop working.",
        input: targets(),
        output: z::object([("contactId", ID.clone()), ("shared", z::array(z::object([("kind", z::enumeration(&["file", "folder"])), ("id", ID.clone()), ("name", z::string())])))]),
        tables: vec!["membership_file_shares", "owned_files"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "contacts", action: RoleAction::Edit },
        copy: member_data(),
        examples: vec![json!({ "fileId": EXAMPLE_ID }), json!({ "folderId": EXAMPLE_ID }), json!({ "contactId": EXAMPLE_ID, "folderIds": [EXAMPLE_ID] })],
        handler: handler(share),
        ..Tool::default()
    });
    let unshare_tool = record_tool(Tool {
        name: "memberships.portal.files.unshare",
        title: "Take files out of a Member's portal",
        description: "Takes shared files or folders out of a Contact's Client Portal at once; links already issued for them stop working. Ones not shared are kept. Undo shares them again.",
        input: targets(),
        output: z::object([("unshared", z::array(share_out_schema()))]),
        tables: vec!["membership_file_shares", "owned_files"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "contacts", action: RoleAction::Edit },
        copy: member_data(),
        examples: vec![json!({ "fileId": EXAMPLE_ID }), json!({ "contactId": EXAMPLE_ID, "fileIds": [EXAMPLE_ID] })],
        handler: handler(unshare),
        ..Tool::default()
    });
    let list_tool = record_tool(Tool {
        name: "memberships.portal.files.list",
        title: "List a Member's portal files",
        description: "The files shared with a Member's portal, each with the folder it sits in, and the shares that hold them. A signed-in Member reads their own (not found while the portal's files part is off); staff name the Member's Contact.",
        input: z::object([("contactId", ID.clone().optional())]),
        output: z::object([("contactId", ID.clone()), ("files", z::array(shared_file_out())), ("shares", z::array(share_out_schema()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::View },
        principals: [PRINCIPALS.as_slice(), MEMBER.as_slice()].concat(),
        copy: member_data(),
        examples: vec![json!({ "contactId": EXAMPLE_ID })],
        handler: handler(list),
        ..Tool::default()
    });
    let link_tool = record_tool(Tool {
        name: "memberships.portal.files.link",
        title: "Open a shared file",
        description: "A signed-in Member's short-lived link (minutes) to one file shared with them, by its id in their portal files. It works only while the file stays shared with them.",
        input: z::object([("fileId", ID.clone())]),
        output: z::object([("url", z::string()), ("expiresAt", instant())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::View },
        principals: MEMBER.to_vec(),
        copy: member_data(),
        includes: vec!["records.files.link"],
        examples: vec![json!({ "fileId": EXAMPLE_ID })],
        handler: handler(link),
        ..Tool::default()
    });
    let upload_tool = record_tool(Tool {
        name: "memberships.portal.files.upload",
        title: "Upload a document to the portal",
        description: "A signed-in Member uploads a document or picture into their own Contact's files, in the folder the business picked for portal uploads, within the portal's size limit; anything that could run is refused. Staff get a Notification. Not found while the portal's files part is off.",
        input: z::object([("name", z::string().trim().min(1).max(255)), ("contentType", z::string().max(200).optional()), ("contentBase64", z::string())]),
        output: z::object([("fileId", ID.clone()), ("name", z::string()), ("sizeBytes", z::number().int()), ("folderId", ID.clone().nullable())]),
        tables: vec!["record_files", "record_file_blobs", "record_file_folders"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::Create },
        principals: MEMBER.to_vec(),
        copy: member_data(),
        includes: vec!["records.files.upload", "records.files.folders.create"],
        examples: vec![json!({ "name": "ID.pdf", "contentType": "application/pdf", "contentBase64": "JVBERi0xLjQK" })],
        handler: handler(upload),
        ..Tool::default()
    });
    let tell_tool = record_tool(Tool {
        name: "memberships.portal.files.tell",
        title: "Tell a Member files were shared",
        description: "The platform's own job: once staff share files with a Member's portal, sends the Member one email saying so, with a link to their portal files, in its own informational category (portal files) they can turn off; once per share.",
        input: event_job_input(),
        output: z::object([("sent", z::boolean()), ("skipped", z::string().nullable())]),
        tables: vec!["messages"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A message sent cannot be taken back."),
        principals: vec![PrincipalKind::System],
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::View },
        copy: member_data(),
        on_events: vec![FILES_SHARED],
        platform_calls: [&["conversations.send"], PORTAL_URL_CALLS.as_slice()].concat(),
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": FILES_SHARED, "recordKind": SHARE_LINE, "recordId": EXAMPLE_ID })],
        handler: handler(tell),
        ..Tool::default()
    });
    let notify_tool = record_tool(Tool {
        name: "memberships.portal.files.notify",
        title: "Tell staff a Member uploaded a file",
        description: "The platform's own job: once a Member uploads a file through the portal, sends a Notification to the Users who own or follow their Contact (or, when none do, the Sub-account's Users, at most 20); once per upload.",
        input: event_job_input(),
        output: z::object([("notified", z::number().int()), ("skipped", z::string().nullable())]),
        tables: vec!["platform_notifications"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A Notification sent cannot be taken back."),
        principals: vec![PrincipalKind::System],
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::View },
        copy: member_data(),
        on_events: vec![FILE_UPLOADED],
        platform_calls: vec!["notifications.send"],
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": FILE_UPLOADED, "recordKind": "contact", "recordId": EXAMPLE_ID })],
        handler: handler(notify),
        ..Tool::default()
    });
    vec![share_tool, unshare_tool, list_tool, link_tool, upload_tool, tell_tool, notify_tool]
}
