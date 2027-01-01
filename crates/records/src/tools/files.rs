// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use base64::Engine;
use madops_base::context::{Ctx, kept};
use madops_base::db::{Db, Param, Row, database_now};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::ids::new_id;
use madops_base::js::node_base64;
use madops_base::json::iso_ms;
use madops_base::record::attachments::FilePut;
use madops_base::record::exports::{EXPORT_KINDS, export_is_over};
use madops_base::record::{
    EXAMPLE_ID, ID, PRINCIPALS, Place, RecordInfo, SaveOptions, StateChange, VisibleOptions, changed, db_of, forbidden, hidden_file_fields, hidden_files, invalid, iso, load_field, may_do, names_shown, not_found, one,
    place_of, record_lines, record_tool, require_kind_right, rows, save_states, seen_live_ids, state_of, text, visible_record,
};
use madops_base::shared::js;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, TakesAway, Tool, handler};
use madops_base::words::right_in_words;
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::files::{FILE_SIZE_LIMIT_BYTES, base64_size, issue_link};
use crate::schemas::{file_folder, record_file};
use crate::types::Records;
use madops_base::json::str_of;

#[derive(Clone, Debug, PartialEq)]
pub struct FileRow {
    pub id: String,
    pub record_id: String,
    pub name: String,
    pub content_type: String,
    pub size: i64,
    pub folder_id: Option<String>,
    pub field_id: Option<String>,
    pub note_id: Option<String>,
    pub original_id: Option<String>,
    pub erased: bool,
    pub created_at: String,
    pub deleted_at: Option<String>,
    pub version: i64,
}

const COLUMNS: &str = "id, record_id, name, content_type, size, folder_id, field_id, note_id, original_id, erased_at IS NOT NULL AS erased, created_at, deleted_at, version";

fn to_file(row: &Row) -> FileRow {
    FileRow {
        id: row.string("id"),
        record_id: row.string("record_id"),
        name: row.string("name"),
        content_type: row.string("content_type"),
        size: row.i64("size").unwrap_or(0),
        folder_id: row.str("folder_id"),
        field_id: row.str("field_id"),
        note_id: row.str("note_id"),
        original_id: row.str("original_id"),
        erased: row.bool("erased") == Some(true),
        created_at: row.string("created_at"),
        deleted_at: iso(&row.value("deleted_at")),
        version: row.i64("version").unwrap_or(0),
    }
}

pub fn file_out(f: &FileRow) -> Value {
    let mut out = json!({
        "id": f.id,
        "recordId": f.record_id,
        "name": f.name,
        "contentType": f.content_type,
        "size": f.size,
        "folderId": f.folder_id,
        "fieldId": f.field_id,
        "deletedAt": f.deleted_at,
    });
    if f.erased {
        out["erased"] = json!(true);
    }
    out
}

fn file_snapshot(f: &FileRow) -> Value {
    let mut out = file_out(f);
    if let Value::Object(map) = &mut out {
        map.insert("noteId".into(), json!(f.note_id));
    }
    out
}

pub fn log_file(ctx: &Ctx, before: Option<&FileRow>, after: &FileRow) {
    let was = before.map(|b| (file_snapshot(b), b.version));
    changed(ctx, "file", &after.id, was.as_ref().map(|(v, n)| (v, *n)), (&file_snapshot(after), after.version));
}

fn place_params(place: &Place, id: &str) -> [Param; 3] {
    [text(&place.sub_account_id), text(&place.account_id), text(id)]
}

pub async fn load_file(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<FileRow>, Error> {
    let row = one(
        db,
        &format!("SELECT {COLUMNS} FROM record_files WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 {}", if lock { "FOR UPDATE" } else { "" }),
        &place_params(place, id),
    )
    .await?;
    Ok(row.as_ref().map(to_file))
}

pub async fn files_of_notes(db: &Db, place: &Place, note_ids: &[String]) -> Result<Vec<FileRow>, Error> {
    if note_ids.is_empty() {
        return Ok(Vec::new());
    }
    let found = rows(
        db,
        &format!("SELECT {COLUMNS} FROM record_files WHERE sub_account_id = $1 AND account_id = $2 AND note_id = ANY ($3::uuid[]) AND deleted_at IS NULL ORDER BY created_at, id"),
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(note_ids)],
    )
    .await?;
    Ok(found.iter().map(to_file).collect())
}

fn megabytes() -> String {
    madops_base::json::js_number(FILE_SIZE_LIMIT_BYTES as f64 / 1024.0 / 1024.0)
}

pub fn check_size(content_base64: &str, path: &str) -> Result<Vec<u8>, Error> {
    if base64_size(content_base64) > FILE_SIZE_LIMIT_BYTES as i64 {
        return Err(invalid(path, format!("A file may hold at most {} MB.", megabytes())).into());
    }
    Ok(node_base64(content_base64))
}

pub struct NewFile<'a> {
    pub name: &'a str,
    pub content_type: &'a str,
    pub content: &'a [u8],
    pub folder_id: Option<String>,
    pub field_id: Option<String>,
    pub note_id: Option<String>,
}

pub async fn save_file(records: &Records, db: &Db, place: &Place, ctx: &Ctx, record: &RecordInfo, file: NewFile<'_>) -> Result<FileRow, Error> {
    let id = new_id();
    let key = format!("{}/{}/{}", place.sub_account_id, record.id, id);
    records.files().put(db, place, &key, file.content).await?;
    let made = one(
        db,
        &format!(
            "INSERT INTO record_files (sub_account_id, account_id, id, record_id, name, content_type, size, folder_id, field_id, note_id, storage_key,
       created_by_kind, created_by_id)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13) RETURNING {COLUMNS}"
        ),
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(&id),
            text(&record.id),
            text(js::slice(file.name, 0, Some(255))),
            text(file.content_type),
            Param::from(file.content.len()),
            file.folder_id.as_deref().map_or(Param::Null, text),
            file.field_id.as_deref().map_or(Param::Null, text),
            file.note_id.as_deref().map_or(Param::Null, text),
            text(&key),
            text(ctx.tenant.principal.kind.as_str()),
            text(&ctx.tenant.principal.id),
        ],
    )
    .await?
    .ok_or_else(|| Error::other("an inserted file came back empty"))?;
    let saved = to_file(&made);
    log_file(ctx, None, &saved);
    Ok(saved)
}

#[derive(Clone, Debug, PartialEq)]
pub struct FolderRow {
    pub id: String,
    pub record_id: String,
    pub name: String,
    pub parent_id: Option<String>,
    pub deleted_at: Option<String>,
    pub version: i64,
}

const FOLDER_COLUMNS: &str = "id, record_id, name, parent_id, deleted_at, version";

fn to_folder(r: &Row) -> FolderRow {
    FolderRow {
        id: r.string("id"),
        record_id: r.string("record_id"),
        name: r.string("name"),
        parent_id: r.str("parent_id"),
        deleted_at: iso(&r.value("deleted_at")),
        version: r.i64("version").unwrap_or(0),
    }
}

fn folder_out(f: &FolderRow) -> Value {
    json!({ "id": f.id, "recordId": f.record_id, "name": f.name, "parentId": f.parent_id })
}

fn folder_snapshot(f: &FolderRow) -> Value {
    json!({ "id": f.id, "recordId": f.record_id, "name": f.name, "parentId": f.parent_id, "deletedAt": f.deleted_at })
}

fn log_folder(ctx: &Ctx, before: Option<&FolderRow>, after: &FolderRow) {
    let was = before.map(|b| (folder_snapshot(b), b.version));
    changed(ctx, "file-folder", &after.id, was.as_ref().map(|(v, n)| (v, *n)), (&folder_snapshot(after), after.version));
}

async fn load_folder(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<FolderRow>, Error> {
    let row = one(
        db,
        &format!("SELECT {FOLDER_COLUMNS} FROM record_file_folders WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 {}", if lock { "FOR UPDATE" } else { "" }),
        &place_params(place, id),
    )
    .await?;
    Ok(row.as_ref().map(to_folder))
}

async fn folder_of(db: &Db, place: &Place, record_id: &str, id: &str, path: &str) -> Result<FolderRow, Error> {
    match load_folder(db, place, id, false).await? {
        Some(folder) if folder.deleted_at.is_none() && folder.record_id == record_id => Ok(folder),
        _ => Err(invalid(path, "There is no such folder in this Record's files.").into()),
    }
}

async fn folder_name_free(db: &Db, place: &Place, record_id: &str, parent_id: Option<&str>, name: &str, except: Option<&str>) -> Result<(), Error> {
    let clash = one(
        db,
        "SELECT id, name FROM record_file_folders WHERE sub_account_id = $1 AND account_id = $2 AND record_id = $3 AND parent_id IS NOT DISTINCT FROM $4
       AND lower(name) = lower($5) AND deleted_at IS NULL",
        &[text(&place.sub_account_id), text(&place.account_id), text(record_id), parent_id.map_or(Param::Null, text), text(name)],
    )
    .await?;
    if let Some(clash) = clash {
        if Some(clash.string("id").as_str()) != except {
            return Err(invalid("name", format!("A folder named \"{}\" is already there.", clash.string("name"))).into());
        }
    }
    Ok(())
}

async fn visible_file(ctx: &Ctx, place: &Place, file_id: &str, lock: bool) -> Result<(FileRow, RecordInfo), Error> {
    let file = match load_file(db_of(ctx)?, place, file_id, lock).await? {
        Some(file) if file.deleted_at.is_none() => file,
        _ => return Err(not_found().into()),
    };
    let record = visible_record(ctx, place, &file.record_id, VisibleOptions { lock, trash: false }).await?;
    if !hidden_files(ctx, place, std::slice::from_ref(&file.id)).await?.is_empty() {
        return Err(not_found().into());
    }
    Ok((file, record))
}

async fn readable_file(ctx: &Ctx, place: &Place, file_id: &str, lock: bool) -> Result<(FileRow, RecordInfo), Error> {
    let found = visible_file(ctx, place, file_id, lock).await?;
    if found.0.erased {
        return Err(invalid("fileId", "This file was erased with the person it belonged to.").into());
    }
    Ok(found)
}

fn opt(value: Option<&str>) -> Param {
    value.map_or(Param::Null, text)
}

async fn set_file_columns(db: &Db, place: &Place, id: &str, folder_id: Param, deleted_at: Param) -> Result<FileRow, Error> {
    let saved = one(
        db,
        &format!("UPDATE record_files SET folder_id = $4, deleted_at = $5, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING {COLUMNS}"),
        &[text(&place.sub_account_id), text(&place.account_id), text(id), folder_id, deleted_at],
    )
    .await?
    .ok_or_else(|| Error::other("a file went missing while it was written"))?;
    Ok(to_file(&saved))
}

async fn goes_on(ctx: &Ctx, place: &Place, input: &Value) -> Result<(RecordInfo, Option<String>, Option<String>), Error> {
    let db = db_of(ctx)?;
    let record = visible_record(ctx, place, str_of(input, "recordId").unwrap_or(""), VisibleOptions { lock: true, trash: false }).await?;
    require_kind_right(ctx, place, &record.kind, RoleAction::Edit, None, None).await?;
    let folder_id = str_of(input, "folderId").map(str::to_owned);
    let field_id = str_of(input, "fieldId").map(str::to_owned);
    if let Some(folder_id) = &folder_id {
        folder_of(db, place, &record.id, folder_id, "folderId").await?;
    }
    if let Some(field_id) = &field_id {
        let def = load_field(db, place, field_id, false).await?;
        let refused = match &def {
            None => true,
            Some(def) => def.deleted_at.is_some() || def.kind != record.kind || def.type_ != "file" || hidden_file_fields(ctx, place, &record.kind).await?.contains(&def.id),
        };
        if refused {
            return Err(invalid("fieldId", "There is no file field of this kind with that id.").into());
        }
    }
    Ok((record, folder_id, field_id))
}

async fn fill_field(ctx: &Ctx, place: &Place, record: &RecordInfo, field_id: Option<&str>, file_id: &str) -> Result<(), Error> {
    let Some(field_id) = field_id else { return Ok(()) };
    let db = db_of(ctx)?;
    let mut next = state_of(&record.shared());
    next.fields.insert(field_id.to_owned(), Value::String(file_id.to_owned()));
    let defs_of = Records::defs_of(db, place);
    let lines = save_states(db, place, &[StateChange { record: record.clone(), next }], &defs_of, SaveOptions::default()).await?;
    record_lines(ctx, &lines, None);
    Ok(())
}

async fn upload(records: Arc<Records>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let content = check_size(str_of(&input, "contentBase64").unwrap_or(""), "contentBase64")?;
    let (record, folder_id, field_id) = goes_on(&ctx, &place, &input).await?;
    let file = save_file(
        &records,
        db,
        &place,
        &ctx,
        &record,
        NewFile {
            name: str_of(&input, "name").unwrap_or(""),
            content_type: str_of(&input, "contentType").unwrap_or(""),
            content: &content,
            folder_id,
            field_id: field_id.clone(),
            note_id: None,
        },
    )
    .await?;
    fill_field(&ctx, &place, &record, field_id.as_deref(), &file.id).await?;
    Ok(file_out(&file))
}

async fn attach(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let (source, from) = readable_file(&ctx, &place, str_of(&input, "fileId").unwrap_or(""), true).await?;
    let (record, folder_id, field_id) = goes_on(&ctx, &place, &input).await?;
    if record.id == from.id {
        return Err(invalid("fileId", "This file is already on that Record.").into());
    }
    let original = source.original_id.as_deref().unwrap_or(&source.id);
    let there = one(
        db,
        &format!(
            "SELECT {COLUMNS} FROM record_files WHERE sub_account_id = $1 AND account_id = $2 AND record_id = $3 AND (id = $4 OR original_id = $4)
       AND field_id IS NOT DISTINCT FROM $5 AND deleted_at IS NULL ORDER BY created_at, id LIMIT 1"
        ),
        &[text(&place.sub_account_id), text(&place.account_id), text(&record.id), text(original), opt(field_id.as_deref())],
    )
    .await?;
    let file = match &there {
        Some(there) => to_file(there),
        None => {
            let made = one(
                db,
                &format!(
                    "INSERT INTO record_files (sub_account_id, account_id, id, record_id, name, content_type, size, folder_id, field_id, storage_key, original_id, created_by_kind, created_by_id)
     SELECT sub_account_id, account_id, $4, $5, name, content_type, size, $6, $7, storage_key, $8, $9, $10
       FROM record_files WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING {COLUMNS}"
                ),
                &[
                    text(&place.sub_account_id),
                    text(&place.account_id),
                    text(&source.id),
                    text(new_id()),
                    text(&record.id),
                    opt(folder_id.as_deref()),
                    opt(field_id.as_deref()),
                    text(original),
                    text(ctx.tenant.principal.kind.as_str()),
                    text(&ctx.tenant.principal.id),
                ],
            )
            .await?
            .ok_or_else(|| Error::other("an inserted file came back empty"))?;
            let made = to_file(&made);
            log_file(&ctx, None, &made);
            made
        }
    };
    fill_field(&ctx, &place, &record, field_id.as_deref(), &file.id).await?;
    let out = file_out(&file);
    Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
}

async fn owned_file(records: &Records, ctx: &Ctx, place: &Place, file_id: &str) -> Result<Row, Error> {
    let owned = one(
        db_of(ctx)?,
        "SELECT owner_kind, owner_id, name, content_type, storage_key, deleted_at IS NOT NULL AS gone FROM owned_files WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND (deleted_at IS NULL OR owner_kind = ANY ($4::text[]) AND name <> 'erased')",
        &[text(&place.sub_account_id), text(&place.account_id), text(file_id), Param::array(&EXPORT_KINDS)],
    )
    .await?;
    let Some(owned) = owned else { return Err(not_found().into()) };
    let owners = records.file_owners();
    let Some(owner) = owners.get(&owned.string("owner_kind")) else { return Err(not_found().into()) };
    if !owner.can_open(ctx, place, &owned.string("owner_id"), Some(file_id)).await? {
        return Err(not_found().into());
    }
    if let Some((module, action)) = owner.right() {
        if !may_do(ctx, place, &module, action).await? {
            return Err(forbidden(format!("Your Role does not allow you to {}, which opening this file needs.", right_in_words(&module, action.as_str())), None).into());
        }
    }
    if owned.bool("gone") == Some(true) {
        return Err(ToolError::new(ErrorCode::NotFound, export_is_over()).into());
    }
    Ok(owned)
}

async fn link(records: Arc<Records>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let db = db_of(&ctx)?;
    let file_id = str_of(&input, "fileId").unwrap_or("");
    if load_file(db, &place, file_id, false).await?.is_none() {
        owned_file(&records, &ctx, &place, file_id).await?;
        return Ok(serde_json::to_value(issue_link(&*records.links(), &place, file_id)).unwrap_or(Value::Null));
    }
    let (file, _) = readable_file(&ctx, &place, file_id, false).await?;
    Ok(serde_json::to_value(issue_link(&*records.links(), &place, &file.id)).unwrap_or(Value::Null))
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let (file, record) = visible_file(&ctx, &place, str_of(&input, "fileId").unwrap_or(""), true).await?;
    require_kind_right(&ctx, &place, &record.kind, RoleAction::Edit, None, None).await?;
    let now = iso_ms(database_now(db).await?);
    let after = set_file_columns(db, &place, &file.id, opt(file.folder_id.as_deref()), text(now)).await?;
    log_file(&ctx, Some(&file), &after);
    let others = rows(
        db,
        "SELECT DISTINCT record_id FROM record_files WHERE sub_account_id = $1 AND account_id = $2 AND (id = $3 OR original_id = $3) AND record_id <> $4 AND deleted_at IS NULL",
        &[text(&place.sub_account_id), text(&place.account_id), text(file.original_id.as_deref().unwrap_or(&file.id)), text(&record.id)],
    )
    .await?;
    let seen = seen_live_ids(&ctx, &place, &others.iter().map(|r| r.string("record_id")).collect::<Vec<_>>()).await?;
    let names = names_shown(&ctx, &place, &seen).await?;
    let mut out = file_out(&after);
    out["alsoOn"] = names.values().filter(|name| !name.is_empty()).cloned().collect();
    Ok(out)
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let record = visible_record(&ctx, &place, str_of(&input, "recordId").unwrap_or(""), VisibleOptions::default()).await?;
    let files: Vec<FileRow> = rows(
        db,
        &format!("SELECT {COLUMNS} FROM record_files WHERE sub_account_id = $1 AND account_id = $2 AND record_id = $3 AND deleted_at IS NULL ORDER BY created_at, id"),
        &place_params(&place, &record.id),
    )
    .await?
    .iter()
    .map(to_file)
    .collect();
    let folders = rows(
        db,
        &format!("SELECT {FOLDER_COLUMNS} FROM record_file_folders WHERE sub_account_id = $1 AND account_id = $2 AND record_id = $3 AND deleted_at IS NULL ORDER BY lower(name)"),
        &place_params(&place, &record.id),
    )
    .await?;
    let hidden = hidden_files(&ctx, &place, &files.iter().map(|f| f.id.clone()).collect::<Vec<_>>()).await?;
    let folders: Vec<FolderRow> = folders.iter().map(to_folder).collect();
    let listed = |id: Option<String>| id.filter(|id| folders.iter().any(|f| f.id == *id));
    let files: Vec<Value> = files.iter().filter(|f| !hidden.contains(&f.id)).map(|f| file_out(&FileRow { folder_id: listed(f.folder_id.clone()), ..f.clone() })).collect();
    let folders: Vec<Value> = folders.iter().map(|f| folder_out(&FolderRow { parent_id: listed(f.parent_id.clone()), ..f.clone() })).collect();
    Ok(json!({ "files": files, "folders": folders }))
}

async fn content(records: Arc<Records>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let db = db_of(&ctx)?;
    let file_id = str_of(&input, "fileId").unwrap_or("");
    let file = if load_file(db, &place, file_id, false).await?.is_some() {
        readable_file(&ctx, &place, file_id, false).await?;
        one(db, "SELECT name, content_type, storage_key FROM record_files WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &place_params(&place, file_id)).await?.ok_or_else(not_found)?
    } else {
        owned_file(&records, &ctx, &place, file_id).await?
    };
    let Some(bytes) = records.files().get_at(&place, &file.string("storage_key")).await? else { return Err(not_found().into()) };
    Ok(json!({
        "id": file_id,
        "name": file.string("name"),
        "contentType": file.string("content_type"),
        "size": bytes.len(),
        "contentBase64": base64::engine::general_purpose::STANDARD.encode(&bytes),
    }))
}

async fn folder_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let record = visible_record(&ctx, &place, str_of(&input, "recordId").unwrap_or(""), VisibleOptions { lock: true, trash: false }).await?;
    require_kind_right(&ctx, &place, &record.kind, RoleAction::Edit, None, None).await?;
    let parent_id = match str_of(&input, "parentId") {
        None => None,
        Some(parent) => Some(folder_of(db, &place, &record.id, parent, "parentId").await?.id),
    };
    let name = str_of(&input, "name").unwrap_or("");
    folder_name_free(db, &place, &record.id, parent_id.as_deref(), name, None).await?;
    let made = one(
        db,
        &format!("INSERT INTO record_file_folders (sub_account_id, account_id, id, record_id, name, parent_id) VALUES ($1, $2, $3, $4, $5, $6) RETURNING {FOLDER_COLUMNS}"),
        &[text(&place.sub_account_id), text(&place.account_id), text(new_id()), text(&record.id), text(name), parent_id.as_deref().map_or(Param::Null, text)],
    )
    .await?
    .ok_or_else(|| Error::other("an inserted folder came back empty"))?;
    let folder = to_folder(&made);
    log_folder(&ctx, None, &folder);
    Ok(folder_out(&folder))
}

async fn lock_folder(ctx: &Ctx, place: &Place, id: &str) -> Result<FolderRow, Error> {
    let folder = match load_folder(db_of(ctx)?, place, id, true).await? {
        Some(folder) if folder.deleted_at.is_none() => folder,
        _ => return Err(not_found().into()),
    };
    let record = visible_record(ctx, place, &folder.record_id, VisibleOptions { lock: true, trash: false }).await?;
    require_kind_right(ctx, place, &record.kind, RoleAction::Edit, None, None).await?;
    Ok(folder)
}

async fn folder_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = lock_folder(&ctx, &place, str_of(&input, "id").unwrap_or("")).await?;
    let mut parent_id = before.parent_id.clone();
    if let Some(given) = input.get("parentId") {
        parent_id = match given.as_str() {
            None => None,
            Some(parent) => Some(folder_of(db, &place, &before.record_id, parent, "parentId").await?.id),
        };
        let mut at = parent_id.clone();
        while let Some(current) = at {
            if current == before.id {
                return Err(invalid("parentId", "A folder cannot move inside itself.").into());
            }
            at = load_folder(db, &place, &current, false).await?.and_then(|f| f.parent_id);
        }
    }
    let name = str_of(&input, "name").map_or_else(|| before.name.clone(), str::to_owned);
    if name == before.name && parent_id == before.parent_id {
        return Ok(kept(&ctx, folder_out(&before)));
    }
    folder_name_free(db, &place, &before.record_id, parent_id.as_deref(), &name, Some(&before.id)).await?;
    let after = restore_file_folder(db, &place, &before.id, text(&name), opt(parent_id.as_deref()), Param::Null).await?;
    log_folder(&ctx, Some(&before), &after);
    Ok(folder_out(&after))
}

async fn folder_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = lock_folder(&ctx, &place, str_of(&input, "id").unwrap_or("")).await?;
    let files = rows(
        db,
        &format!("SELECT {COLUMNS} FROM record_files WHERE sub_account_id = $1 AND account_id = $2 AND folder_id = $3 AND deleted_at IS NULL ORDER BY id FOR UPDATE"),
        &place_params(&place, &before.id),
    )
    .await?;
    for row in &files {
        let file = to_file(row);
        let after = set_file_columns(db, &place, &file.id, opt(before.parent_id.as_deref()), Param::Null).await?;
        log_file(&ctx, Some(&file), &after);
    }
    let children = rows(
        db,
        &format!("SELECT {FOLDER_COLUMNS} FROM record_file_folders WHERE sub_account_id = $1 AND account_id = $2 AND parent_id = $3 AND deleted_at IS NULL ORDER BY id FOR UPDATE"),
        &place_params(&place, &before.id),
    )
    .await?;
    for row in &children {
        let child = to_folder(row);
        let after = restore_file_folder(db, &place, &child.id, text(&child.name), opt(before.parent_id.as_deref()), Param::Null).await?;
        log_folder(&ctx, Some(&child), &after);
    }
    let now = iso_ms(database_now(db).await?);
    let after = restore_file_folder(db, &place, &before.id, text(&before.name), opt(before.parent_id.as_deref()), text(now)).await?;
    log_folder(&ctx, Some(&before), &after);
    let moved: Vec<String> = files.iter().map(|f| f.string("id")).collect();
    Ok(json!({ "id": before.id, "movedFileIds": moved }))
}

async fn move_file(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let (file, record) = visible_file(&ctx, &place, str_of(&input, "fileId").unwrap_or(""), true).await?;
    require_kind_right(&ctx, &place, &record.kind, RoleAction::Edit, None, None).await?;
    let folder_id = match str_of(&input, "folderId") {
        None => None,
        Some(folder) => Some(folder_of(db, &place, &record.id, folder, "folderId").await?.id),
    };
    if folder_id == file.folder_id {
        return Ok(kept(&ctx, file_out(&file)));
    }
    let after = set_file_columns(db, &place, &file.id, opt(folder_id.as_deref()), Param::Null).await?;
    log_file(&ctx, Some(&file), &after);
    Ok(file_out(&after))
}

const EDIT: Permission = Permission { module: "contacts", action: RoleAction::Edit };
const VIEW: Permission = Permission { module: "contacts", action: RoleAction::View };

pub fn tools(records: &Arc<Records>) -> Vec<Tool> {
    let uploading = records.clone();
    let upload_tool = record_tool(Tool {
        name: "records.files.upload",
        title: "Upload a file to a Record",
        description: "Uploads a file (at most 25 MB) to a Record, optionally into one of its folders or into one of its file custom fields.",
        input: z::object([
            ("recordId", ID.clone()),
            ("name", z::string().min(1)),
            ("contentType", z::string().trim().min(1)),
            ("contentBase64", z::string()),
            ("folderId", ID.clone().optional()),
            ("fieldId", ID.clone().optional()),
        ]),
        output: record_file(),
        tables: vec!["record_files", "record_file_blobs", "record_state"],
        action_class: ActionClass::Reversible,
        permission: EDIT,
        examples: vec![json!({ "recordId": EXAMPLE_ID, "name": "brief.pdf", "contentType": "application/pdf", "contentBase64": "JVBERi0xLjQK" })],
        handler: handler(move |input, ctx| upload(uploading.clone(), input, ctx)),
        ..Tool::default()
    });

    let attach_tool = record_tool(Tool {
        name: "records.files.attach",
        title: "Put a file on another Record too",
        description: "Puts a file that is already on one Record, such as a photo the Contact sent, on another Record too, optionally into one of its folders or one of its file custom fields. It stays one stored file: deleting it on one Record leaves it on the other, and erasing the person it belongs to erases it on both.",
        input: z::object([("fileId", ID.clone()), ("recordId", ID.clone()), ("folderId", ID.clone().optional()), ("fieldId", ID.clone().optional())]),
        output: record_file(),
        tables: vec!["record_files", "record_state"],
        action_class: ActionClass::Reversible,
        permission: EDIT,
        examples: vec![json!({ "fileId": EXAMPLE_ID, "recordId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1c" })],
        handler: handler(attach),
        ..Tool::default()
    });

    let linking = records.clone();
    let link_tool = record_tool(Tool {
        name: "records.files.link",
        title: "Open a file",
        description: "A short-lived link (at most 15 minutes) to one file, on the file host, issued after checking that the caller may see its Record, or, for a file of another object (an import's rejected rows, an export), that object. An export's file is kept for 30 days.",
        input: z::object([("fileId", ID.clone())]),
        output: z::object([("url", z::url()), ("expiresAt", z::bounded_instant())]),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: VIEW,
        examples: vec![json!({ "fileId": EXAMPLE_ID })],
        handler: handler(move |input, ctx| link(linking.clone(), input, ctx)),
        ..Tool::default()
    });

    let remove_tool = record_tool(Tool {
        name: "records.files.delete",
        title: "Delete a file",
        description: "Moves a file to the trash, where it can be restored for 90 days. Where the same file is also on other Records, it stays there (alsoOn: their names).",
        input: z::object([("fileId", ID.clone())]),
        output: record_file().extend([("alsoOn", z::array(z::string()))]),
        tables: vec!["record_files"],
        action_class: ActionClass::Reversible,
        takes_away: TakesAway::Yes,
        permission: EDIT,
        examples: vec![json!({ "fileId": EXAMPLE_ID })],
        handler: handler(remove),
        ..Tool::default()
    });

    let list_tool = record_tool(Tool {
        name: "records.files.list",
        title: "List a Record's files",
        description: "A Record's files and file folders, out of the trash.",
        input: z::object([("recordId", ID.clone())]),
        output: z::object([("files", z::array(record_file())), ("folders", z::array(file_folder()))]),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: VIEW,
        examples: vec![json!({ "recordId": EXAMPLE_ID })],
        handler: handler(list),
        ..Tool::default()
    });

    let reading = records.clone();
    let mut principals = PRINCIPALS.to_vec();
    principals.push(PrincipalKind::LiveAiAgent);
    let content_tool = record_tool(Tool {
        name: "records.files.content",
        title: "Read a Record file's bytes",
        description: "The bytes of a file on a Record the caller sees, or of a file sent with an email they see, for a tool that works on them (an AI agent reading a photo the Contact sent); it runs only inside those tools. A file in the trash is not found.",
        input: z::object([("fileId", ID.clone())]),
        output: z::object([("id", ID.clone()), ("name", z::string()), ("contentType", z::string()), ("size", z::number().int().nonnegative()), ("contentBase64", z::string())]),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: VIEW,
        principals,
        nested_in: Some(vec!["live-ai-agents.turns.run", "ai.generate", "ai.text.draft"]),
        examples: vec![json!({ "fileId": EXAMPLE_ID })],
        handler: handler(move |input, ctx| content(reading.clone(), input, ctx)),
        ..Tool::default()
    });

    let folder_create_tool = record_tool(Tool {
        name: "records.files.folders.create",
        title: "Add a file folder",
        description: "Adds a folder to a Record's files, at the top or inside another folder.",
        input: z::object([("recordId", ID.clone()), ("name", z::string().trim().min(1)), ("parentId", ID.clone().optional())]),
        output: file_folder(),
        tables: vec!["record_file_folders"],
        action_class: ActionClass::Reversible,
        permission: EDIT,
        examples: vec![json!({ "recordId": EXAMPLE_ID, "name": "Contracts" })],
        handler: handler(folder_create),
        ..Tool::default()
    });

    let folder_update_tool = record_tool(Tool {
        name: "records.files.folders.update",
        title: "Change a file folder",
        description: "Renames a file folder or moves it into another folder of the same Record (null: to the top).",
        input: z::object([("id", ID.clone()), ("name", z::string().trim().min(1).optional()), ("parentId", ID.clone().nullable().optional())]),
        output: file_folder(),
        tables: vec!["record_file_folders"],
        action_class: ActionClass::Reversible,
        permission: EDIT,
        examples: vec![json!({ "id": EXAMPLE_ID, "name": "Signed contracts" })],
        handler: handler(folder_update),
        ..Tool::default()
    });

    let folder_delete_tool = record_tool(Tool {
        name: "records.files.folders.delete",
        title: "Delete a file folder",
        description: "Deletes a file folder. Its files and folders move up one level and are kept.",
        input: z::object([("id", ID.clone())]),
        output: z::object([("id", ID.clone()), ("movedFileIds", z::array(ID.clone()))]),
        tables: vec!["record_file_folders", "record_files"],
        action_class: ActionClass::Reversible,
        takes_away: TakesAway::Yes,
        permission: EDIT,
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(folder_delete),
        ..Tool::default()
    });

    let move_tool = record_tool(Tool {
        name: "records.files.move",
        title: "Move a file",
        description: "Moves a file into one of its Record's folders, or to the top with null.",
        input: z::object([("fileId", ID.clone()), ("folderId", ID.clone().nullable())]),
        output: record_file(),
        tables: vec!["record_files"],
        action_class: ActionClass::Reversible,
        permission: EDIT,
        examples: vec![json!({ "fileId": EXAMPLE_ID, "folderId": null })],
        handler: handler(move_file),
        ..Tool::default()
    });

    vec![upload_tool, attach_tool, link_tool, remove_tool, list_tool, content_tool, folder_create_tool, folder_update_tool, folder_delete_tool, move_tool]
}

async fn restore_file_folder(db: &Db, place: &Place, id: &str, name: Param, parent_id: Param, deleted_at: Param) -> Result<FolderRow, Error> {
    let saved = one(
        db,
        &format!(
            "UPDATE record_file_folders SET name = $4, parent_id = $5, deleted_at = $6, version = version + 1
     WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING {FOLDER_COLUMNS}"
        ),
        &[text(&place.sub_account_id), text(&place.account_id), text(id), name, parent_id, deleted_at],
    )
    .await?
    .ok_or_else(|| Error::other("a folder went missing while it was written"))?;
    Ok(to_folder(&saved))
}

fn state_param(state: &Map<String, Value>, key: &str) -> Param {
    state.get(key).map_or(Param::Null, Param::from_value)
}

pub async fn restore_file(db: &Db, place: &Place, id: &str, state: Option<&Map<String, Value>>) -> Result<i64, Error> {
    let Some(before) = load_file(db, place, id, true).await? else { return Ok(0) };
    let after = match state {
        None => set_file_columns(db, place, id, opt(before.folder_id.as_deref()), text(iso_ms(database_now(db).await?))).await?,
        Some(state) => set_file_columns(db, place, id, state_param(state, "folderId"), state_param(state, "deletedAt")).await?,
    };
    Ok(after.version)
}

pub async fn restore_folder_snapshot(db: &Db, place: &Place, id: &str, state: Option<&Map<String, Value>>) -> Result<i64, Error> {
    let Some(before) = load_folder(db, place, id, true).await? else { return Ok(0) };
    let after = match state {
        None => restore_file_folder(db, place, id, text(&before.name), opt(before.parent_id.as_deref()), text(iso_ms(database_now(db).await?))).await?,
        Some(state) => restore_file_folder(db, place, id, state_param(state, "name"), state_param(state, "parentId"), state_param(state, "deletedAt")).await?,
    };
    Ok(after.version)
}

pub async fn file_version(db: &Db, place: &Place, table: &str, id: &str) -> Result<Option<i64>, Error> {
    let row = one(db, &format!("SELECT version FROM {table} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE"), &place_params(place, id)).await?;
    Ok(row.and_then(|r| r.i64("version")))
}
