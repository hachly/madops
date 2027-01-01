// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use base64::{Engine, engine::general_purpose::STANDARD};
use madops_base::Platform;
use madops_base::context::{BusinessEventInput, kept};
use madops_base::db::{Param, Row};
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base::ids::new_id;
use madops_base::json::iso_ms;
use madops_base::front::erasing::{MEDIA_FILES, PORTION_ROWS, Pass, erase_in_portions};
use madops_base::front::paths::decode_uri_component;
use madops_base::params;
use madops_base::record::{CreatedBy, OwnedFile, acting_user, add_owned_file, changed, escape_like, invalid, json_object, not_found, one, rows, text};
use madops_base::shared::js;
use serde_json::{Value, json};

use crate::detect::{Kind, Upload, diagram_svg, read_upload};
use crate::images::image_size;
use crate::references::{FileUse, find_uses};
use crate::store::{FILE, FOLDER, file_state, folder_tree, live_folder, load_file, load_folder, not_purged, purge_at, query_files, require_files, trash_tree};
use crate::{Library, Page};

impl Library {
    async fn uses_of(&self, files: impl IntoIterator<Item = &Row>) -> Result<Vec<Vec<Value>>, Error> {
        let mut found: Vec<FileUse> = files
            .into_iter()
            .map(|row| {
                let owned = row.string("owned_file_id");
                let urls = [Some(self.links.public_url(&self.file_place, &owned)), self.links.previous_public_url(&self.file_place, &owned)];
                FileUse::new(row.string("id"), urls.into_iter().flatten().filter(|url| !url.is_empty()).collect())
            })
            .collect();
        find_uses(&self.ctx, &mut found).await?;
        Ok(found.into_iter().map(FileUse::places).collect())
    }

    async fn ask_if_used(&self, input: &Value, files: &[Row]) -> Result<(), Error> {
        if input["evenIfUsed"] == true {
            return Ok(());
        }
        let live: Vec<&Row> = files.iter().filter(|f| f.value("deleted_at").is_null()).collect();
        let uses = self.uses_of(live.iter().copied()).await.map_err(|error| match error {
            Error::Tool(_) => ToolError::new(ErrorCode::Internal, format!("We couldn't check where {} used. Try again.", if live.len() == 1 { "this file is" } else { "these files are" })).into(),
            error => error,
        })?;
        let places: Vec<String> = live
            .iter()
            .zip(&uses)
            .flat_map(|(file, places)| places.iter().map(|p| format!("{}: {} \"{}\"", file.string("name"), p["kind"].as_str().unwrap_or("").replace('-', " "), p["name"].as_str().unwrap_or(""))))
            .collect();
        if places.is_empty() {
            return Ok(());
        }
        let message = format!("Nothing was deleted: these places would show it missing. {}. Tell the person where it is used; to delete it all the same, send evenIfUsed true.", places.join("; "));
        Err(ToolError::invalid(message).with_fields(places.into_iter().map(|p| FieldProblem::new("evenIfUsed", p)).collect()).into())
    }

    pub async fn add_file(&self, name: &str, file: Upload<'_>, folder: &Value) -> Result<Row, Error> {
        let (db, place, ctx) = (&self.db, &self.place, &self.ctx);
        let (sub, account) = (&place.sub_account_id, &place.account_id);
        let now = iso_ms(ctx.now());
        let id = new_id();
        let principal = &ctx.tenant.principal;
        let owned = add_owned_file(
            db,
            place,
            self.put.as_ref(),
            OwnedFile {
                owner_kind: FILE,
                owner_id: &id,
                name,
                content_type: file.content_type,
                content: &file.content,
                created_by: CreatedBy {
                    kind: principal.kind.as_str().into(),
                    id: principal.id.clone(),
                },
            },
        )
        .await?;
        let key = one(
            db,
            "SELECT storage_key FROM owned_files WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![sub, account, &owned.id],
        )
        .await?
        .ok_or_else(|| Error::other("the file just stored is missing"))?;
        let size = file.content.len();
        let dimensions = if file.kind == Kind::Image {
            image_size(file.content, file.content_type).await
        } else {
            None
        };
        db.query(
            "INSERT INTO media_files (sub_account_id, account_id, id, name, kind, folder_id, file_version, owned_file_id, uploaded_by, created_at)
             VALUES ($1, $2, $3, $4, $5, $6, 1, $7, $8, $9)",
            params![
                sub,
                account,
                &id,
                name,
                file.kind.name(),
                folder,
                owned.id,
                acting_user(&ctx.tenant).unwrap_or_else(|| principal.id.clone()),
                &now
            ],
        )
        .await?;
        db.query(
            "INSERT INTO media_file_versions (sub_account_id, account_id, file_id, version, content_type, size, width, height, storage_key, created_at)
             VALUES ($1, $2, $3, 1, $4, $5, $6, $7, $8, $9)",
            params![
                sub,
                account,
                &id,
                file.content_type,
                size,
                dimensions.map(|s| s.width),
                dimensions.map(|s| s.height),
                key.value("storage_key"),
                &now
            ],
        )
        .await?;
        let row = load_file(db, place, &id, &now, false)
            .await?
            .ok_or_else(|| Error::other("the file just added is missing"))?;
        changed(ctx, FILE, &id, None, (&file_state(&row), 1));
        Ok(row)
    }

    async fn upload_to(&self, name: &str, file: Upload<'_>, folder: &Value) -> Result<Value, Error> {
        if let Some(id) = folder.as_str() {
            live_folder(&self.db, &self.place, id, false).await?;
        }
        Ok(self.file_out(&self.add_file(name, file, folder).await?))
    }

    pub async fn file(&self, input: &Value, lock: bool) -> Result<Row, Error> {
        let id = input["id"].as_str().unwrap();
        load_file(&self.db, &self.place, id, &iso_ms(self.ctx.now()), lock)
            .await?
            .ok_or_else(|| not_found().into())
    }

    pub async fn live_file(&self, input: &Value, lock: bool) -> Result<Row, Error> {
        let row = self.file(input, lock).await?;
        if !row.value("deleted_at").is_null() {
            return Err(not_found().into());
        }
        Ok(row)
    }
}

pub async fn upload(mut input: Value, lib: Library) -> Result<Value, Error> {
    let Value::String(content) = input["contentBase64"].take() else {
        unreachable!()
    };
    let name = input["name"].as_str().unwrap();
    let file = read_upload(name, input["contentType"].as_str().unwrap(), content)?;
    lib.upload_to(name, file, &input["folderId"]).await
}

pub async fn copy(input: Value, lib: Library) -> Result<Value, Error> {
    let url = input["url"].as_str().unwrap();
    let own = lib.links.public_url(&lib.file_place, &lib.file_place.sub_account_id);
    if !own.rsplit_once('/').is_some_and(|(host, _)| url.starts_with(host)) {
        return Ok(kept(&lib.ctx, json!({"fileId": null, "publicUrl": url})));
    }
    let found = match &lib.media {
        Some(media) => media.media(url).await?.filter(|file| file.ok()),
        None => None,
    };
    let file = found.ok_or_else(not_found)?;
    let name = file.header("content-disposition").and_then(|said| said.split_once("''")).map_or_else(|| "file".to_owned(), |(_, name)| decode_uri_component(name));
    let read = read_upload(&name, file.header("content-type").unwrap_or_default(), STANDARD.encode(&file.body))?;
    let made = lib.upload_to(&name, read, &Value::Null).await?;
    Ok(json!({"fileId": made["id"], "publicUrl": made["publicUrl"]}))
}

pub async fn create(input: Value, lib: Library) -> Result<Value, Error> {
    let content = input["content"].as_str().unwrap();
    let (ext, mime) = match input["format"].as_str().unwrap() {
        "csv" => (".csv", "text/csv"),
        "document" => (".md", "text/markdown"),
        _ if diagram_svg(content) => (".svg", "image/svg+xml"),
        _ => (".mmd", "text/plain"),
    };
    let mut name = input["name"].as_str().unwrap().to_owned();
    if !name
        .rsplit_once('.')
        .is_some_and(|(_, tail)| (1..=5).contains(&tail.len()) && tail.bytes().all(|b| b.is_ascii_alphanumeric()))
    {
        name.push_str(ext);
    }
    if js::trim(content).is_empty() {
        return Err(invalid("content", "The file is empty.").into());
    }
    let file = read_upload(&name, mime, STANDARD.encode(content)).map_err(|e| invalid("content", e.message))?;
    lib.upload_to(&name, file, &input["folderId"]).await
}

pub async fn get(input: Value, lib: Library) -> Result<Value, Error> {
    let row = lib.file(&input, false).await?;
    let versions = rows(&lib.db, "SELECT version, size::text AS size, width, height, created_at FROM media_file_versions WHERE sub_account_id = $1 AND account_id = $2 AND file_id = $3 AND version = ANY ($4::int[]) ORDER BY version",
        params![&lib.place.sub_account_id,&lib.place.account_id,row.value("id"),row.value("versions")]).await?;
    let mut file = lib.file_out(&row);
    file["link"] = json!(lib.links.issue(&lib.file_place, &row.string("owned_file_id")));
    let asked = lib.ctx.via.is_empty() || lib.ctx.chosen;
    file["usedIn"] = match if asked { lib.uses_of([&row]).await } else { Ok(vec![Vec::new()]) } {
        Ok(mut uses) => json!(uses.remove(0)),
        Err(Error::Tool(_)) => Value::Null,
        Err(error) => return Err(error),
    };
    file["versions"] = Value::Array(
        versions
            .iter()
            .map(|v| {
                json!({
                    "version":v.value("version"),"size":v.i64("size"),"width":v.value("width"),"height":v.value("height"),
                    "createdAt":v.value("created_at"),"current":v.value("version")==row.value("file_version")
                })
            })
            .collect(),
    );
    Ok(file)
}

fn file_page(lib: &Library, page: &Page, found: &[Row]) -> Value {
    let files: Vec<_> = found.iter().take(page.limit).map(|f| lib.file_out(f)).collect();
    json!({"files":files,"cursor":page.cursor(found.len()>page.limit)})
}

pub async fn list(input: Value, lib: Library) -> Result<Value, Error> {
    let (db, place) = (&lib.db, &lib.place);
    let now = iso_ms(lib.ctx.now());
    let trash = input["trash"] == true;
    let ids: Vec<&str> = input["ids"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    if !ids.is_empty() {
        let found = query_files(
            db,
            "f.sub_account_id = $1 AND f.account_id = $2 AND f.deleted_at IS NULL AND f.id = ANY ($3::uuid[])",
            "f.created_at DESC, f.id DESC",
            params![&place.sub_account_id, &place.account_id, &ids[..]],
            ids.len(),
            0,
        )
        .await?;
        return Ok(json!({"files":found.iter().map(|f| lib.file_out(f)).collect::<Vec<_>>(),"cursor":null,"folders":[]}));
    }
    let folder = if trash { None } else { input["folderId"].as_str() };
    let page = Page::read(&input, json!({"list":"media.files.list","trash":trash,"folderId":folder}))?;
    if let Some(id) = folder {
        live_folder(db, place, id, false).await?;
    }
    let (filter, order, arg) = if trash {
        (
            format!(
                "f.sub_account_id = $1 AND f.account_id = $2 AND f.deleted_at IS NOT NULL AND {}",
                not_purged("$3::timestamptz")
            ),
            "f.deleted_at DESC, f.id DESC",
            Some(now.as_str()),
        )
    } else {
        (
            "f.sub_account_id = $1 AND f.account_id = $2 AND f.deleted_at IS NULL AND f.folder_id IS NOT DISTINCT FROM $3::uuid".to_owned(),
            "f.created_at DESC, f.id DESC",
            folder,
        )
    };
    let found = query_files(
        db,
        &filter,
        order,
        params![&place.sub_account_id, &place.account_id, arg],
        page.limit,
        page.offset,
    )
    .await?;
    let folders = if trash {
        Vec::new()
    } else {
        rows(
            db,
            "SELECT id, name, parent_id, version::text AS row_version, deleted_at FROM media_folders
             WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND parent_id IS NOT DISTINCT FROM $3::uuid ORDER BY lower(name), id",
            params![&place.sub_account_id, &place.account_id, folder],
        )
        .await?
    };
    let mut out = file_page(&lib, &page, &found);
    out["folders"] = Value::Array(
        folders
            .iter()
            .map(|r| json!({"id":r.value("id"),"name":r.value("name"),"parentId":r.value("parent_id")}))
            .collect(),
    );
    Ok(out)
}

pub async fn search(input: Value, lib: Library) -> Result<Value, Error> {
    let query = js::trim(input["query"].as_str().unwrap_or_default());
    let page = Page::read(
        &input,
        json!({"list":"media.files.search","query":query,"kind":input["kind"],"folderId":input["folderId"]}),
    )?;
    let mut args = vec![text(&lib.place.sub_account_id), text(&lib.place.account_id)];
    let mut filter = "f.sub_account_id = $1 AND f.account_id = $2 AND f.deleted_at IS NULL".to_owned();
    if !query.is_empty() {
        args.push(text(format!("%{}%", escape_like(query))));
        filter.push_str(&format!(" AND f.name ILIKE ${}", args.len()));
    }
    if let Some(kind) = input["kind"].as_str() {
        args.push(text(kind));
        filter.push_str(&format!(" AND f.kind = ${}", args.len()));
    }
    if let Some(folder) = input["folderId"].as_str() {
        args.push(text(folder));
        filter.push_str(&format!(
            " AND f.folder_id IN (WITH RECURSIVE tree AS (
            SELECT id FROM media_folders WHERE sub_account_id = $1 AND account_id = $2 AND id = ${} AND deleted_at IS NULL
            UNION ALL
            SELECT c.id FROM media_folders c JOIN tree t ON c.parent_id = t.id WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.deleted_at IS NULL
          ) SELECT id FROM tree)",
            args.len()
        ));
    }
    let found = query_files(&lib.db, &filter, "f.created_at DESC, f.id DESC", &args, page.limit, page.offset).await?;
    Ok(file_page(&lib, &page, &found))
}

pub async fn create_folder(input: Value, lib: Library) -> Result<Value, Error> {
    if let Some(parent) = input["parentId"].as_str() {
        live_folder(&lib.db, &lib.place, parent, true).await?;
    }
    let id = new_id();
    lib.db
        .query(
            "INSERT INTO media_folders (sub_account_id, account_id, id, name, parent_id, created_at) VALUES ($1, $2, $3, $4, $5, $6)",
            params![
                &lib.place.sub_account_id,
                &lib.place.account_id,
                &id,
                &input["name"],
                &input["parentId"],
                iso_ms(lib.ctx.now())
            ],
        )
        .await?;
    let state = json!({"name":input["name"],"parentId":input["parentId"],"deletedAt":null});
    changed(&lib.ctx, FOLDER, &id, None, (&state, 1));
    Ok(json!({"id":id,"name":input["name"],"parentId":input["parentId"]}))
}

pub async fn delete_folder(input: Value, lib: Library) -> Result<Value, Error> {
    let id = input["id"].as_str().unwrap();
    let now = iso_ms(lib.ctx.now());
    live_folder(&lib.db, &lib.place, id, true).await?;
    let tree = folder_tree(&lib.db, &lib.place, id).await?;
    lib.ask_if_used(&input, &tree[0].1).await?;
    for line in trash_tree(&lib.db, &lib.place, tree, &now, &purge_at(lib.ctx.now())).await? {
        lib.ctx.activity.change(line);
    }
    Ok(json!({"id":id}))
}

pub async fn rename(input: Value, lib: Library) -> Result<Value, Error> {
    let now = iso_ms(lib.ctx.now());
    let row = load_file(&lib.db, &lib.place, input["id"].as_str().unwrap(), &now, true)
        .await?
        .filter(|r| r.value("deleted_at").is_null())
        .ok_or_else(not_found)?;
    if row.value("name") == input["name"] {
        return Ok(kept(&lib.ctx, lib.file_out(&row)));
    }
    let after = lib.change_file(&row, json!({"name":input["name"]}), &now).await?;
    Ok(lib.file_out(&after))
}

enum Change {
    Move,
    Delete,
    Restore,
}

pub async fn move_files(input: Value, lib: Library) -> Result<Value, Error> {
    change_files(input, lib, Change::Move).await
}

pub async fn delete(input: Value, lib: Library) -> Result<Value, Error> {
    change_files(input, lib, Change::Delete).await
}

pub async fn restore(input: Value, lib: Library) -> Result<Value, Error> {
    change_files(input, lib, Change::Restore).await
}

async fn change_files(input: Value, lib: Library, change: Change) -> Result<Value, Error> {
    let now = iso_ms(lib.ctx.now());
    let mut files = require_files(&lib.db, &lib.place, &input["ids"], &now).await?;
    if matches!(change, Change::Move) {
        if files.iter().any(|f| !f.value("deleted_at").is_null()) {
            return Err(not_found().into());
        }
        if let Some(folder) = input["folderId"].as_str() {
            live_folder(&lib.db, &lib.place, folder, true).await?;
        }
    }
    if matches!(change, Change::Delete) {
        lib.ask_if_used(&input, &files).await?;
    }
    let purge = purge_at(lib.ctx.now());
    let mut made_change = false;
    for file in &mut files {
        let live = file.value("deleted_at").is_null();
        let next = match change {
            Change::Move if file.value("folder_id") != input["folderId"] => json!({"folderId":input["folderId"]}),
            Change::Delete if live => json!({"deletedAt":now,"purgeAt":purge}),
            Change::Restore if !live => {
                let folder = if let Some(folder) = file.str("folder_id") {
                    load_folder(&lib.db, &lib.place, &folder, false, false).await?.map(|r| r.string("id"))
                } else {
                    None
                };
                json!({"deletedAt":null,"purgeAt":null,"folderId":folder})
            }
            _ => continue,
        };
        *file = lib.change_file(file, next, &now).await?;
        made_change = true;
    }
    let files: Vec<_> = files.iter().map(|f| lib.file_out(f)).collect();
    let out = json!({"files":files});
    Ok(if made_change { out } else { kept(&lib.ctx, out) })
}

pub async fn empty(_input: Value, lib: Library) -> Result<Value, Error> {
    let now = iso_ms(lib.ctx.now());
    let (sub, account) = (&lib.place.sub_account_id, &lib.place.account_id);
    let purged = rows(
        &lib.db,
        "UPDATE media_files f SET purged_at = $3, version = f.version + 1
         WHERE f.sub_account_id = $1 AND f.account_id = $2 AND f.deleted_at IS NOT NULL AND f.purged_at IS NULL
         RETURNING f.id, f.name, (f.version - 1)::text AS row_version, f.folder_id, f.file_version, f.deleted_at, f.purge_at, f.versions",
        params![sub, account, &now],
    )
    .await?;
    let ids: Vec<_> = purged.iter().map(|r| r.string("id")).collect();
    if !ids.is_empty() {
        lib.db
            .query(
                r"UPDATE record_file_blobs b SET content = '\x'::bytea FROM media_file_versions v
         WHERE v.sub_account_id = $1 AND v.account_id = $2 AND v.file_id = ANY ($3::uuid[])
           AND b.sub_account_id = v.sub_account_id AND b.account_id = v.account_id AND b.storage_key = v.storage_key",
                params![sub, account, &ids],
            )
            .await?;
        for file in &purged {
            let version = file.i64("row_version").unwrap();
            let before = file_state(file);
            let mut after = before.clone();
            after["purgedAt"] = json!(now);
            changed(&lib.ctx, FILE, &file.string("id"), Some((&before, version)), (&after, version + 1));
        }
    }
    lib.ctx.activity.event(BusinessEventInput::new(
        "media.trash.emptied",
        json_object(&json!({"purged":ids.len(),"fileIds":ids})),
    ));
    Ok(json!({"purged":ids.len()}))
}

pub const TRASH_WORKER: &str = "media.trash";

pub async fn purge_due(platform: Platform, pass: Pass) -> Result<(), Error> {
    let now = iso_ms(platform.now());
    let due = "SELECT f.sub_account_id, f.account_id, f.id,
                 (SELECT sum(k.size) FROM (SELECT DISTINCT v.storage_key, v.size FROM media_file_versions v
                   WHERE v.sub_account_id = f.sub_account_id AND v.account_id = f.account_id AND v.file_id = f.id) k) AS bytes, 0 AS hours, 'its time in the trash is over' AS because
                 FROM media_files f WHERE f.deleted_at IS NOT NULL AND f.purged_at IS NULL AND f.purge_at <= $1::timestamptz ORDER BY f.purge_at";
    let erase = format!(
        r"WITH {PORTION_ROWS}, gone AS (
            UPDATE media_files f SET purged_at = now(), version = f.version + 1 FROM due
             WHERE f.sub_account_id = due.sub_account_id AND f.account_id = due.account_id AND f.id = due.id AND f.deleted_at IS NOT NULL AND f.purged_at IS NULL AND f.purge_at <= '{now}'::timestamptz
            RETURNING f.sub_account_id, f.account_id, f.id)
          UPDATE record_file_blobs b SET content = '\x'::bytea FROM media_file_versions v
            JOIN gone ON v.sub_account_id = gone.sub_account_id AND v.account_id = gone.account_id AND v.file_id = gone.id
           WHERE b.sub_account_id = v.sub_account_id AND b.account_id = v.account_id AND b.storage_key = v.storage_key"
    );
    erase_in_portions(&platform.database, pass, MEDIA_FILES, due, &[Param::from(now)], &erase).await
}

pub async fn content(input: Value, lib: Library) -> Result<Value, Error> {
    let row = lib.live_file(&input, false).await?;
    let bytes = lib.reads.get(&lib.file_place, &row.string("storage_key")).await?.ok_or_else(not_found)?;
    Ok(
        json!({"id":row.value("id"),"name":row.value("name"),"kind":row.value("kind"),"contentType":row.value("content_type"),
        "size":bytes.len(),"contentBase64":STANDARD.encode(bytes)}),
    )
}

pub async fn public_link(input: Value, lib: Library) -> Result<Value, Error> {
    let row = lib.live_file(&input, false).await?;
    if row.string("kind") != "image" {
        return Err(not_found().into());
    }
    Ok(json!({"id":row.value("id"),"publicUrl":lib.file_out(&row)["publicUrl"]}))
}
