// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::Platform;
use madops_base::db::{Database, Db};
use madops_base::error::Error;
use madops_base::front::{Answer, Incoming, Reply};
use madops_base::kit::images::{ImageOperation, apply_operations, decode, encode_editor_jpeg};
use madops_base::kit::photo::{Photo, PhotoOptions, photo_variant_jpeg};
use madops_base::kit::{read_claims, sign_claims};
use madops_base::record::Place;
use madops_base::seams::declared::records::{FilePlace, require_file_reads};
use serde_json::{Value, json};

use crate::util::{one_of, p, s};

pub const PATH: &str = "/mail-pictures/";
const KEY: &str = "mail-pictures";
const KEPT_MS: i64 = 30 * 86_400_000;
const MAX_PIXELS: u64 = 40_000_000;
const MAX_BYTES: f64 = 25.0 * 1024.0 * 1024.0;

const MARKS: [(&str, &[u8]); 5] = [
    ("instagram", include_bytes!("marks/instagram.png")),
    ("whatsapp", include_bytes!("marks/whatsapp.png")),
    ("facebook", include_bytes!("marks/facebook.png")),
    ("sms", include_bytes!("marks/sms.png")),
    ("email", include_bytes!("marks/email.png")),
];

#[derive(Clone, Copy, PartialEq)]
pub enum Shape {
    Face,
    Whole,
    Tile,
}

impl Shape {
    fn key(self) -> &'static str {
        match self {
            Self::Face => "face",
            Self::Whole => "whole",
            Self::Tile => "tile",
        }
    }

    fn of(key: &str) -> Option<Self> {
        [Self::Face, Self::Whole, Self::Tile].into_iter().find(|shape| shape.key() == key)
    }

    fn side(self) -> u32 {
        match self {
            Self::Face => 192,
            Self::Whole => 960,
            Self::Tile => 640,
        }
    }
}

pub fn mark_link(platform: &Platform, channel: &str) -> Option<String> {
    let name = match channel {
        "mms" => "sms",
        other => other,
    };
    MARKS.iter().any(|(mark, _)| *mark == name).then(|| format!("{}{PATH}{name}.png", origin(platform)))
}

fn origin(platform: &Platform) -> String {
    platform.settings().map(|s| s.file_origin.clone()).unwrap_or_default()
}

pub async fn picture_link(platform: &Platform, db: &Db, place: &Place, message_id: &str, file_id: &str, shape: Shape) -> Result<Option<(String, u32, u32)>, Error> {
    let Some(key) = file_of(db, place, message_id, file_id, shape).await? else { return Ok(None) };
    let Some(photo) = picture(platform, place, &key, shape).await? else { return Ok(None) };
    let claims = json!({ "a": place.account_id, "s": place.sub_account_id, "m": message_id, "f": file_id, "k": shape.key(), "x": platform.now() + KEPT_MS });
    Ok(Some((format!("{}{PATH}{}", origin(platform), sign_claims(&platform.key(KEY)?, &claims)), photo.width, photo.height)))
}

async fn file_of(db: &Db, place: &Place, message_id: &str, file_id: &str, shape: Shape) -> Result<Option<String>, Error> {
    let holds = if shape == Shape::Face {
        "EXISTS (SELECT 1 FROM contacts k WHERE k.sub_account_id = m.sub_account_id AND k.account_id = m.account_id AND k.id = m.contact_id AND k.photo_file_id = $4)"
    } else {
        "EXISTS (SELECT 1 FROM message_attachments t WHERE t.sub_account_id = m.sub_account_id AND t.account_id = m.account_id AND t.message_id = m.id AND t.id = ANY (m.attachment_ids) AND t.file_id = $4 AND NOT t.blocked AND t.deleted_at IS NULL)"
    };
    let found = one_of(
        db,
        &format!(
            "SELECT f.storage_key FROM messages m
               JOIN conversations c ON c.sub_account_id = m.sub_account_id AND c.account_id = m.account_id AND c.id = m.conversation_id AND c.deleted_at IS NULL
               JOIN records r ON r.sub_account_id = m.sub_account_id AND r.account_id = m.account_id AND r.id = m.contact_id AND r.deleted_at IS NULL
               JOIN LATERAL (
                 SELECT storage_key FROM record_files WHERE sub_account_id = $1 AND account_id = $2 AND id = $4 AND deleted_at IS NULL AND erased_at IS NULL
                 UNION ALL SELECT storage_key FROM owned_files WHERE sub_account_id = $1 AND account_id = $2 AND id = $4 AND deleted_at IS NULL LIMIT 1) f ON true
              WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.id = $3 AND m.deleted_at IS NULL AND m.unsent_at IS NULL AND {holds}"
        ),
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(message_id), p(file_id)],
    )
    .await?;
    Ok(found.map(|file| s(&file, "storage_key")))
}

async fn picture(platform: &Platform, place: &Place, key: &str, shape: Shape) -> Result<Option<Photo>, Error> {
    let reads = require_file_reads(&platform.seams)?;
    let at = FilePlace { account_id: place.account_id.clone(), sub_account_id: place.sub_account_id.clone() };
    if reads.size(&at, key).await?.is_none_or(|size| size > MAX_BYTES) {
        return Ok(None);
    }
    let Some(bytes) = reads.get(&at, key).await? else { return Ok(None) };
    tokio::task::spawn_blocking(move || drawn(&bytes, shape)).await.map_err(|e| Error::other(e.to_string()))
}

fn drawn(bytes: &[u8], shape: Shape) -> Option<Photo> {
    let photo = photo_variant_jpeg(bytes, &PhotoOptions { max_pixels: MAX_PIXELS, side: shape.side(), quality: 82 }).ok()?;
    if shape == Shape::Whole {
        return Some(photo);
    }
    let (across, down) = if shape == Shape::Face { (1, 1) } else { (4, 3) };
    let unit = (photo.width / across).min(photo.height / down).max(1);
    let (width, height) = ((unit * across).min(photo.width), (unit * down).min(photo.height));
    let crop = ImageOperation::Crop { x: u64::from((photo.width - width) / 2), y: u64::from((photo.height - height) / 2), width: width.into(), height: height.into() };
    let cropped = apply_operations(decode("image/jpeg", &photo.content, MAX_PIXELS).ok()?, &[crop], MAX_PIXELS).ok()?;
    Some(Photo { content: encode_editor_jpeg(&cropped).ok()?, width, height })
}

fn shown(content_type: &str, kept: &str, bytes: Vec<u8>) -> Answer {
    let mut reply = Reply::default();
    reply.header("content-type", content_type);
    reply.header("x-content-type-options", "nosniff");
    reply.header("cache-control", kept);
    reply.header("referrer-policy", "no-referrer");
    reply.body(200, None, bytes)
}

pub async fn fetch(platform: Platform, request: Incoming) -> Answer {
    match found(&platform, &request).await {
        Ok(Some(answer)) => answer,
        Ok(None) => Reply::default().body(404, Some("text/plain;charset=UTF-8"), b"Not found".to_vec()),
        Err(error) => {
            madops_base::front::log::report_error("conversations.mail-pictures", &error.to_string());
            Reply::default().body(500, Some("text/plain;charset=UTF-8"), b"Internal Server Error".to_vec())
        }
    }
}

async fn found(platform: &Platform, request: &Incoming) -> Result<Option<Answer>, Error> {
    let token = request.url.path().strip_prefix(PATH).unwrap_or_default();
    if let Some((_, bytes)) = token.strip_suffix(".png").and_then(|name| MARKS.iter().find(|(mark, _)| *mark == name)) {
        return Ok(Some(shown("image/png", "public, max-age=604800", bytes.to_vec())));
    }
    let Some(claims) = read_claims(&platform.key(KEY)?, token) else { return Ok(None) };
    let part = |key: &str| claims.get(key).and_then(Value::as_str);
    let (Some(account), Some(sub), Some(message), Some(file), Some(shape)) = (part("a"), part("s"), part("m"), part("f"), part("k").and_then(Shape::of)) else { return Ok(None) };
    if claims.get("x").and_then(Value::as_f64).is_none_or(|until| until <= platform.now() as f64) {
        return Ok(None);
    }
    let db = Database::borrow(&platform.database.migrator).await?;
    if one_of(&db, "SELECT 1 WHERE tenancy.sub_account_live($1, $2)", &[p(account), p(sub)]).await?.is_none() {
        return Ok(None);
    }
    let place = Place::new(sub.to_owned(), account.to_owned());
    let key = file_of(&db, &place, message, file, shape).await?;
    drop(db);
    let Some(key) = key else { return Ok(None) };
    let photo = picture(platform, &place, &key, shape).await?;
    Ok(photo.map(|photo| shown("image/jpeg", "private, no-store", photo.content)))
}
