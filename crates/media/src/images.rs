// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::context::kept;
use madops_base::db::Row;
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::json::iso_ms;
use madops_base::kit::images::{self, EDITABLE_TEXT, ImageOperation};
use madops_base::params;
use madops_base::record::{invalid, one};
use madops_base::seams::declared::media::{ImageSize, ImageSizes};
use serde_json::{Value, json};

use crate::Library;
use crate::detect::{Kind, Upload};
use crate::store::FILE;

const MAX_PIXELS: u64 = 40_000_000;

pub struct Sizes;

#[async_trait]
impl ImageSizes for Sizes {
    async fn image_size(&self, bytes: &[u8], content_type: &str) -> Option<ImageSize> {
        image_size(bytes.to_vec(), content_type).await
    }
}

pub async fn image_size(bytes: Vec<u8>, content_type: &str) -> Option<ImageSize> {
    let content_type = content_type.to_owned();
    let (width, height) = tokio::task::spawn_blocking(move || images::image_size(&bytes, &content_type)).await.ok()??;
    Some(ImageSize {
        width: width.into(),
        height: height.into(),
    })
}

struct Version {
    content_type: String,
    size: i64,
    width: Option<i64>,
    height: Option<i64>,
    storage_key: String,
}

async fn add_version(lib: &Library, row: &Row, version: Version) -> Result<Row, Error> {
    let now = iso_ms(lib.ctx.now());
    let (sub, account, id) = (&lib.place.sub_account_id, &lib.place.account_id, row.string("id"));
    let next = one(
        &lib.db,
        "SELECT coalesce(max(version), 0) + 1 AS n FROM media_file_versions WHERE sub_account_id = $1 AND account_id = $2 AND file_id = $3",
        params![sub, account, &id],
    )
    .await?;
    let n = next.and_then(|r| r.i64("n")).unwrap_or_else(|| row.i64("file_version").unwrap() + 1);
    lib.db
        .query(
            "INSERT INTO media_file_versions (sub_account_id, account_id, file_id, version, content_type, size, width, height, storage_key, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
            params![
                sub,
                account,
                &id,
                n,
                version.content_type,
                version.size,
                version.width,
                version.height,
                version.storage_key,
                &now
            ],
        )
        .await?;
    let mut versions = row.value("versions");
    versions.as_array_mut().unwrap().push(json!(n));
    lib.change_file(row, json!({"fileVersion":n,"versions":versions}), &now).await
}

pub async fn edit(mut input: Value, lib: Library) -> Result<Value, Error> {
    let row = lib.live_file(&input, true).await?;
    let name = row.string("name");
    if row.string("kind") != "image" {
        return Err(invalid("id", format!("{name} is not an image: only images can be edited here.")).into());
    }
    let content_type = row.string("content_type");
    if !images::editable(&content_type) {
        return Err(invalid(
            "id",
            format!("{name} is {content_type}, which the editor cannot open yet: it opens {EDITABLE_TEXT} images."),
        )
        .into());
    }
    let id = row.string("id");
    let bytes = lib
        .reads
        .get(&lib.file_place, &row.string("storage_key"))
        .await?
        .ok_or_else(|| Error::other(format!("the bytes of media file {id} are missing")))?;
    let operations: Vec<ImageOperation> = serde_json::from_value(input["operations"].take())?;
    let mime = content_type.clone();
    let (content, width, height) = tokio::task::spawn_blocking(move || -> Result<_, Error> {
        let image = images::decode(&mime, &bytes, MAX_PIXELS).map_err(|e| invalid("id", e.0))?;
        drop(bytes);
        let result = images::apply_operations(image, &operations, MAX_PIXELS).map_err(|e| invalid(format!("operations.{}", e.index), e.message))?;
        let content = if mime == "image/jpeg" {
            images::encode_editor_jpeg(&result)
        } else {
            images::encode(&mime, &result)
        }
        .map_err(|e| Error::other(e.0))?;
        Ok((content, result.width(), result.height()))
    })
    .await
    .map_err(|e| Error::other(e.to_string()))??;
    if input["saveAs"] == "new-file" {
        let file = Upload {
            kind: Kind::Image,
            content_type: &content_type,
            content,
        };
        let added = lib.add_file(input["name"].as_str().unwrap_or(&name), file, &row.value("folder_id")).await?;
        return Ok(lib.file_out(&added));
    }
    let storage_key = format!("{}/{FILE}/{id}/{}", lib.place.sub_account_id, new_id());
    lib.put.put(&lib.db, &lib.place, &storage_key, &content).await?;
    let version = Version {
        content_type,
        size: content.len() as i64,
        width: Some(width.into()),
        height: Some(height.into()),
        storage_key,
    };
    Ok(lib.file_out(&add_version(&lib, &row, version).await?))
}

pub async fn restore_version(input: Value, lib: Library) -> Result<Value, Error> {
    let row = lib.live_file(&input, true).await?;
    let number = input["version"].as_f64().unwrap() as i64;
    let wanted = one(&lib.db, "SELECT content_type, size::text AS size, width, height, storage_key FROM media_file_versions WHERE sub_account_id = $1 AND account_id = $2 AND file_id = $3 AND version = $4 AND $4 = ANY ($5::int[])",
         params![&lib.place.sub_account_id,&lib.place.account_id,row.value("id"),number,row.value("versions")]).await?
         .ok_or_else(|| invalid("version",format!("{} has no version {number}.",row.string("name"))))?;
    if Some(number) == row.i64("file_version") {
        return Ok(kept(&lib.ctx, lib.file_out(&row)));
    }
    let version = Version {
        content_type: wanted.string("content_type"),
        size: wanted.i64("size").unwrap(),
        width: wanted.i64("width"),
        height: wanted.i64("height"),
        storage_key: wanted.string("storage_key"),
    };
    Ok(lib.file_out(&add_version(&lib, &row, version).await?))
}
