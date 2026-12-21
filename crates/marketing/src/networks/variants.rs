// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::db::{Database, TxOptions};
use madops_base::kit::photo::{Photo, PhotoOptions, photo_variant_jpeg};
use madops_base::params;
use madops_base::record::Place;
use madops_base::record::attachments::{CreatedBy, FilePut, OwnedFile, add_owned_file};
use madops_base::seams::code_runtime::Network;
use madops_base::seams::declared::records::{FileLinks, FilePlace};
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use sha2::{Digest, Sha256};

use super::http::{CallError, TroubleKind, trouble};
use super::media::media_reader;

pub const VARIANT_OWNER: &str = "social-image-variant";
const SYSTEM_ID: &str = "social-networks";
const MAX_SOURCE_BYTES: usize = 40 * 1024 * 1024;
const MAX_SIDE: u32 = 1440;
const MAX_PIXELS: u64 = 100_000_000;

pub struct JpegOptions {
    pub max_bytes: usize,
    pub keep: Vec<String>,
}

#[async_trait]
pub trait ImageVariants: Send + Sync {
    async fn jpeg(&self, place: &FilePlace, url: &str, options: JpegOptions) -> Result<String, CallError>;
}

fn u16_be(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from(u16::from_be_bytes(b.get(at..at + 2)?.try_into().ok()?)))
}

fn u16_le(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?)))
}

fn u24_le(b: &[u8], at: usize) -> Option<u64> {
    let p = b.get(at..at + 3)?;
    Some(u64::from(p[0]) | u64::from(p[1]) << 8 | u64::from(p[2]) << 16)
}

fn u32_be(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?)))
}

fn u32_le(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?)))
}

fn jpeg_size(b: &[u8]) -> Option<(u64, u64)> {
    let mut at = 2;
    let mut size = None;
    loop {
        if *b.get(at)? != 0xFF {
            return None;
        }
        while *b.get(at)? == 0xFF {
            at += 1;
        }
        let marker = *b.get(at)?;
        at += 1;
        match marker {
            0xDA => return size,
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => {
                let (height, width) = (u16_be(b, at + 3)?, u16_be(b, at + 5)?);
                if width == 0 || height == 0 {
                    return None;
                }
                size = Some((width, height));
            }
            0xC4 | 0xCC | 0xDB | 0xDC | 0xDD | 0xE0..=0xEF | 0xFE => {}
            _ => return None,
        }
        let length = u16_be(b, at)? as usize;
        if length < 2 || at + length > b.len() {
            return None;
        }
        at += length;
    }
}

fn png_size(b: &[u8]) -> Option<(u64, u64)> {
    if b.get(12..16)? != b"IHDR" || u32_be(b, 8)? != 13 {
        return None;
    }
    let (width, height) = (u32_be(b, 16)?, u32_be(b, 20)?);
    if width == 0 || height == 0 || width > 0x7FFF_FFFF || height > 0x7FFF_FFFF {
        return None;
    }
    let mut at = 8;
    loop {
        let length = u32_be(b, at)? as usize;
        let kind = b.get(at + 4..at + 8)?;
        if !kind.iter().all(u8::is_ascii_alphabetic) {
            return None;
        }
        if kind == b"IDAT" {
            return Some((width, height));
        }
        at = at.checked_add(12)?.checked_add(length)?;
    }
}

fn webp_size(b: &[u8]) -> Option<(u64, u64)> {
    if b.get(8..12)? != b"WEBP" || u32_le(b, 4)? as usize + 8 > b.len() {
        return None;
    }
    let length = u32_le(b, 16)? as usize;
    let payload = b.get(20..20usize.checked_add(length)?)?;
    let size = match b.get(12..16)? {
        b"VP8 " => {
            if payload.get(3..6)? != [0x9D, 0x01, 0x2A] {
                return None;
            }
            (u16_le(payload, 6)? & 0x3FFF, u16_le(payload, 8)? & 0x3FFF)
        }
        b"VP8L" => {
            if *payload.first()? != 0x2F {
                return None;
            }
            let bits = u32_le(payload, 1)?;
            ((bits & 0x3FFF) + 1, ((bits >> 14) & 0x3FFF) + 1)
        }
        b"VP8X" => (u24_le(payload, 4)? + 1, u24_le(payload, 7)? + 1),
        _ => return None,
    };
    (size.0 > 0 && size.1 > 0).then_some(size)
}

fn sub_blocks(b: &[u8], mut at: usize) -> Option<usize> {
    loop {
        let length = *b.get(at)? as usize;
        at += 1 + length;
        if length == 0 {
            return Some(at);
        }
    }
}

fn gif_size(b: &[u8]) -> Option<(u64, u64)> {
    let size = (u16_le(b, 6)?, u16_le(b, 8)?);
    let flags = *b.get(10)?;
    let mut at = 13 + if flags & 0x80 != 0 { 3 << ((flags & 7) + 1) } else { 0 };
    loop {
        match *b.get(at)? {
            0x21 => at = sub_blocks(b, at + 2)?,
            0x2C => {
                let flags = *b.get(at + 9)?;
                let table = if flags & 0x80 != 0 { 3 << ((flags & 7) + 1) } else { 0 };
                sub_blocks(b, at + 10 + table + 1)?;
                return Some(size);
            }
            _ => return None,
        }
    }
}

fn tiff_ok(b: &[u8], little: bool) -> bool {
    let read32 = if little { u32_le } else { u32_be };
    let read16 = if little { u16_le } else { u16_be };
    read32(b, 4).is_some_and(|at| at >= 8 && read16(b, at as usize).is_some_and(|entries| entries > 0))
}

const HEIF_BRANDS: [&[u8]; 10] = [b"ftypheic", b"ftypheix", b"ftyphevc", b"ftypheim", b"ftypheis", b"ftyphevm", b"ftyphevs", b"ftypmif1", b"ftypmsf1", b"ftypavif"];

fn svg_ok(b: &[u8]) -> bool {
    let text = b.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(b);
    let mut at = text.iter().position(|c| !matches!(c, b' ' | b'\t' | b'\r' | b'\n')).unwrap_or(text.len());
    loop {
        let rest = &text[at..];
        let skip = if rest.starts_with(b"<?") {
            rest.windows(2).position(|w| w == b"?>").map(|p| p + 2)
        } else if rest.starts_with(b"<!--") {
            rest.windows(3).position(|w| w == b"-->").map(|p| p + 3)
        } else if rest.starts_with(b"<!") {
            rest.iter().position(|c| *c == b'>').map(|p| p + 1)
        } else {
            return rest.starts_with(b"<svg") && matches!(rest.get(4), Some(b' ' | b'\t' | b'\r' | b'\n' | b'/' | b'>'));
        };
        let Some(skip) = skip else { return false };
        at += skip;
        at += text[at..].iter().position(|c| !matches!(c, b' ' | b'\t' | b'\r' | b'\n')).unwrap_or(text.len() - at);
    }
}

pub fn image_format(b: &[u8]) -> Option<&'static str> {
    let within = |size: Option<(u64, u64)>| size.is_some_and(|(w, h)| w * h <= MAX_PIXELS);
    if b.starts_with(&[0xFF, 0xD8]) {
        within(jpeg_size(b)).then_some("jpeg")
    } else if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        within(png_size(b)).then_some("png")
    } else if b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP") {
        within(webp_size(b)).then_some("webp")
    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        within(gif_size(b)).then_some("gif")
    } else if b.starts_with(b"II*\0") || b.starts_with(b"MM\0*") {
        tiff_ok(b, b[0] == b'I').then_some("tiff")
    } else if b.len() >= 12 && u32_be(b, 0).is_some_and(|l| l % 4 == 0) && HEIF_BRANDS.contains(&&b[4..12]) {
        Some("heif")
    } else {
        svg_ok(b).then_some("svg")
    }
}

pub enum Source {
    Keep,
    Convert(&'static str),
}

pub fn source_of(bytes: &[u8], options: &JpegOptions) -> Result<Source, CallError> {
    let Some(format) = image_format(bytes) else { return Err(trouble(TroubleKind::Refused, "An image of the post could not be read as a picture.")) };
    if (format == "jpeg" || options.keep.iter().any(|k| k == format)) && bytes.len() <= options.max_bytes {
        return Ok(Source::Keep);
    }
    Ok(Source::Convert(format))
}

pub fn to_jpeg(bytes: &[u8], format: &str, max_bytes: usize) -> Result<Photo, CallError> {
    let mut content = None;
    for quality in [88, 78, 65] {
        let Ok(photo) = photo_variant_jpeg(bytes, &PhotoOptions { max_pixels: MAX_PIXELS, side: MAX_SIDE, quality }) else {
            return Err(trouble(TroubleKind::Refused, format!("An image of the post ({format}) could not be turned into a JPEG.")));
        };
        let fits = photo.content.len() <= max_bytes;
        content = Some(photo);
        if fits {
            break;
        }
    }
    content.filter(|photo| photo.content.len() <= max_bytes).ok_or_else(|| trouble(TroubleKind::Refused, "An image of the post is too large even as a JPEG."))
}

pub fn uuid_of(text: &str) -> String {
    let h: String = Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    format!("{}-{}-5{}-a{}-{}", &h[0..8], &h[8..12], &h[13..16], &h[17..20], &h[20..32])
}

struct Variants {
    network: Arc<dyn Network>,
    database: Database,
    files: Arc<dyn FilePut>,
    links: Arc<dyn FileLinks>,
}

pub fn image_variants(network: Arc<dyn Network>, database: Database, files: Arc<dyn FilePut>, links: Arc<dyn FileLinks>) -> Arc<dyn ImageVariants> {
    Arc::new(Variants { network, database, files, links })
}

#[async_trait]
impl ImageVariants for Variants {
    async fn jpeg(&self, place: &FilePlace, url: &str, options: JpegOptions) -> Result<String, CallError> {
        let source = media_reader(self.network.clone(), None).whole(url, MAX_SOURCE_BYTES, Some("An image's address")).await?;
        let format = match source_of(&source.bytes, &options)? {
            Source::Keep => return Ok(url.to_owned()),
            Source::Convert(format) => format,
        };
        let owner = uuid_of(&format!("{}:{}", place.sub_account_id, url));
        let tenant = TenantContext::new(place.account_id.clone(), Some(place.sub_account_id.clone()), Principal { kind: PrincipalKind::System, id: SYSTEM_ID.into(), on_behalf_of: None }, 1);
        let (files, links, place, bytes) = (self.files.clone(), self.links.clone(), place.clone(), source.bytes);
        let made = self
            .database
            .with_tenant(&tenant, &TxOptions::default(), move |db| async move {
                let known = db
                    .query(
                        "SELECT id FROM owned_files WHERE sub_account_id = $1 AND account_id = $2 AND owner_kind = $3 AND owner_id = $4 AND deleted_at IS NULL ORDER BY created_at DESC LIMIT 1",
                        &params![place.sub_account_id.clone(), place.account_id.clone(), VARIANT_OWNER, owner.clone()],
                    )
                    .await?;
                if let Some(reuse) = known.first().map(|row| row.string("id")) {
                    return Ok(Ok(links.issue(&place, &reuse).url));
                }
                let encoded = tokio::task::spawn_blocking(move || to_jpeg(&bytes, format, options.max_bytes)).await.map_err(|e| madops_base::error::Error::other(e.to_string()))?;
                let photo = match encoded {
                    Ok(photo) => photo,
                    Err(refused) => return Ok(Err(refused)),
                };
                let stored = add_owned_file(
                    &db,
                    &Place::new(place.sub_account_id.clone(), place.account_id.clone()),
                    files.as_ref(),
                    OwnedFile {
                        owner_kind: VARIANT_OWNER,
                        owner_id: &owner,
                        name: "image.jpg",
                        content_type: "image/jpeg",
                        content: &photo.content,
                        created_by: CreatedBy { kind: "system".into(), id: SYSTEM_ID.into() },
                    },
                )
                .await?;
                Ok(Ok(links.issue(&place, &stored.id).url))
            })
            .await
            .map_err(CallError::Other)?;
        made
    }
}
