// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::VecDeque;
use std::sync::Arc;

use axum::body::{Body, Bytes};
use chrono::{DateTime, Datelike, Timelike};
use flate2::{Compress, Compression, Crc, FlushCompress, Status};
use madops_base::Platform;
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::front::{Answer, Incoming, Reply};
use madops_base::js::encode_uri_component;
use madops_base::kit::{read_claims, sign_public};
use madops_base::roles::{BuiltInRole, role_of_user};
use madops_base::seams::declared::records::{FilePlace, FileReads, require_file_reads};
use serde_json::{Value, json};

const PATH: &str = "/data-exports/";
const LINK_MS: i64 = 10 * 60_000;
const SLICE: i64 = 4 << 20;
const BIG: u64 = 0xffff_ffff;
const NO_LINK: (u16, &str) = (404, "This link no longer works. Open the export again for a new one.");

pub fn path_of(platform: &Platform, account_id: &str, export_id: &str, name: &str, now: i64) -> Result<String, Error> {
    let claims = json!({ "a": account_id, "i": export_id, "n": name, "e": now + LINK_MS });
    Ok(format!("{PATH}{}", sign_public(&platform.key("data-exports")?, &claims)))
}

struct Part {
    entry: i64,
    position: i64,
    name: String,
    content: Option<Vec<u8>>,
    original: Option<(FilePlace, String)>,
}

struct Entry {
    name: String,
    offset: u64,
    crc: Crc,
    packer: Compress,
    number: i64,
}

struct Archive {
    platform: Platform,
    files: Arc<dyn FileReads>,
    account_id: String,
    export_id: String,
    at: (i64, i64),
    waiting: VecDeque<Part>,
    original: Option<(FilePlace, String, i64, i64)>,
    parts: i64,
    missing: Vec<String>,
    entry: Option<Entry>,
    stamp: [u8; 4],
    directory: Vec<u8>,
    entries: u64,
    sent: u64,
    done: bool,
}

fn zip_time(ms: i64) -> [u8; 4] {
    let at = DateTime::from_timestamp_millis(ms).unwrap_or_default();
    let time = (at.hour() << 11) | (at.minute() << 5) | (at.second() >> 1);
    let date = (((at.year().max(1980) - 1980) as u32) << 9) | (at.month() << 5) | at.day();
    (time | (date << 16)).to_le_bytes()
}

fn put(out: &mut Vec<u8>, parts: &[&[u8]]) {
    parts.iter().for_each(|part| out.extend_from_slice(part));
}

fn pack(packer: &mut Compress, data: &[u8], flush: FlushCompress, out: &mut Vec<u8>) -> Result<(), Error> {
    let start = packer.total_in();
    loop {
        out.reserve(64 << 10);
        let status = packer.compress_vec(&data[(packer.total_in() - start) as usize..], out, flush).map_err(|e| Error::other(e.to_string()))?;
        let taken = (packer.total_in() - start) as usize == data.len();
        if status == Status::StreamEnd || (matches!(flush, FlushCompress::None) && taken && out.len() < out.capacity()) {
            return Ok(());
        }
    }
}

impl Archive {
    async fn load(&mut self) -> Result<(), Error> {
        let db = madops_base::db::Database::borrow(&self.platform.database.migrator).await?;
        let found = db
            .query(
                "SELECT entry, position, sub_account_id, name, content, storage_key FROM data_export_parts
                  WHERE account_id = $1 AND export_id = $2 AND (entry, position) > ($3, $4) ORDER BY entry, position LIMIT 8",
                &[Param::from(self.account_id.as_str()), Param::from(self.export_id.as_str()), Param::from(self.at.0), Param::from(self.at.1)],
            )
            .await?;
        for row in &found {
            let part = Part {
                entry: row.i64("entry").unwrap_or(0),
                position: row.i64("position").unwrap_or(0),
                name: row.string("name"),
                content: row.get::<Option<Vec<u8>>>("content").ok().flatten(),
                original: row.str("storage_key").map(|key| (FilePlace { account_id: self.account_id.clone(), sub_account_id: row.string("sub_account_id") }, key)),
            };
            self.at = (part.entry, part.position);
            self.waiting.push_back(part);
        }
        Ok(())
    }

    fn open(&mut self, part: &Part, out: &mut Vec<u8>) {
        let name = part.name.as_bytes();
        let level = if part.original.is_some() { Compression::none() } else { Compression::fast() };
        self.entry = Some(Entry { name: part.name.clone(), offset: self.sent + out.len() as u64, crc: Crc::new(), packer: Compress::new(level, false), number: part.entry });
        put(out, &[&0x0403_4b50u32.to_le_bytes(), &20u16.to_le_bytes(), &0x0808u16.to_le_bytes(), &8u16.to_le_bytes(), &self.stamp, &[0; 12], &(name.len() as u16).to_le_bytes(), &[0; 2], name]);
    }

    fn close(&mut self, out: &mut Vec<u8>) -> Result<(), Error> {
        let Some(mut entry) = self.entry.take() else { return Ok(()) };
        pack(&mut entry.packer, &[], FlushCompress::Finish, out)?;
        let (packed, size) = (entry.packer.total_out(), entry.packer.total_in());
        if packed >= BIG || size >= BIG {
            return Err(Error::other(format!("{} is too large for the archive", entry.name)));
        }
        let sums = [entry.crc.sum().to_le_bytes(), (packed as u32).to_le_bytes(), (size as u32).to_le_bytes()].concat();
        put(out, &[&0x0807_4b50u32.to_le_bytes(), &sums]);
        let far = entry.offset >= BIG;
        let name = entry.name.as_bytes();
        let version: u16 = if far { 45 } else { 20 };
        put(
            &mut self.directory,
            &[&0x0201_4b50u32.to_le_bytes(), &version.to_le_bytes(), &version.to_le_bytes(), &0x0808u16.to_le_bytes(), &8u16.to_le_bytes(), &self.stamp, &sums, &(name.len() as u16).to_le_bytes(), &(if far { 12u16 } else { 0 }).to_le_bytes(), &[0; 10], &(entry.offset.min(BIG) as u32).to_le_bytes(), name],
        );
        if far {
            put(&mut self.directory, &[&1u16.to_le_bytes(), &8u16.to_le_bytes(), &entry.offset.to_le_bytes()]);
        }
        self.entries += 1;
        Ok(())
    }

    fn end(&mut self, out: &mut Vec<u8>) {
        let (start, size) = (self.sent + out.len() as u64, self.directory.len() as u64);
        out.append(&mut self.directory);
        if start >= BIG || size >= BIG || self.entries >= 0xffff {
            let at = start + size;
            put(out, &[&0x0606_4b50u32.to_le_bytes(), &44u64.to_le_bytes(), &45u16.to_le_bytes(), &45u16.to_le_bytes(), &[0; 8], &self.entries.to_le_bytes(), &self.entries.to_le_bytes(), &size.to_le_bytes(), &start.to_le_bytes()]);
            put(out, &[&0x0706_4b50u32.to_le_bytes(), &[0; 4], &at.to_le_bytes(), &1u32.to_le_bytes()]);
        }
        let count = (self.entries.min(0xffff) as u16).to_le_bytes();
        put(out, &[&0x0605_4b50u32.to_le_bytes(), &[0; 4], &count, &count, &(size.min(BIG) as u32).to_le_bytes(), &(start.min(BIG) as u32).to_le_bytes(), &[0; 2]]);
    }

    fn feed(&mut self, data: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        let Some(entry) = self.entry.as_mut() else { return Ok(()) };
        entry.crc.update(data);
        pack(&mut entry.packer, data, FlushCompress::None, out)
    }

    async fn next(&mut self) -> Result<Option<Bytes>, Error> {
        let mut out = Vec::new();
        while out.is_empty() {
            if self.done {
                return Ok(None);
            }
            if let Some((place, key, at, size)) = self.original.take() {
                let to = size.min(at + SLICE);
                let slice = self.files.slice(&place, &key, at, to).await?.filter(|slice| slice.len() as i64 == to - at).ok_or_else(|| Error::other("A file of the export changed while it was being sent."))?;
                self.feed(&slice, &mut out)?;
                if to < size {
                    self.original = Some((place, key, to, size));
                }
                continue;
            }
            if self.waiting.is_empty() {
                self.load().await?;
            }
            let Some(mut part) = self.waiting.pop_front() else {
                self.close(&mut out)?;
                if self.parts != 0 {
                    return Err(Error::other(format!("Parts of export {} are gone.", self.export_id)));
                }
                if !self.missing.is_empty() {
                    let part = Part { entry: 0, position: 0, name: "Missing files.txt".into(), content: None, original: None };
                    let text = format!("These files were deleted after this export was made:\r\n{}\r\n", self.missing.join("\r\n"));
                    self.open(&part, &mut out);
                    self.feed(text.as_bytes(), &mut out)?;
                    self.close(&mut out)?;
                }
                self.end(&mut out);
                self.done = true;
                break;
            };
            self.parts -= 1;
            if let Some((place, key)) = part.original.clone() {
                let Some(size) = self.files.size(&place, &key).await? else {
                    self.missing.push(part.name);
                    continue;
                };
                self.original = Some((place, key, 0, size as i64)).filter(|(_, _, _, size)| *size > 0);
            }
            if self.entry.as_ref().is_none_or(|entry| entry.number != part.entry) {
                self.close(&mut out)?;
                self.open(&part, &mut out);
            }
            if let Some(content) = part.content.take() {
                self.feed(&content, &mut out)?;
            }
        }
        self.sent += out.len() as u64;
        Ok(Some(out.into()))
    }
}

async fn ready(platform: &Platform, claims: &Value) -> Result<Result<(Archive, String), (u16, &'static str)>, Error> {
    let text = |key: &str| claims.get(key).and_then(Value::as_str).unwrap_or("").to_owned();
    let (account_id, export_id) = (text("a"), text("i"));
    let db = madops_base::db::Database::borrow(&platform.database.migrator).await?;
    let found = db
        .query_opt(
            "SELECT (extract(epoch FROM now()) * 1000)::bigint AS now, o.updated_at, o.sub_account_id, u.id::text AS asked_by, (o.data ->> 'partsMade')::bigint AS parts,
                    (SELECT count(*) FROM data_export_parts p WHERE p.account_id = o.account_id AND p.export_id = o.id) AS held
               FROM platform_objects o JOIN users u ON u.account_id = o.account_id AND u.id::text = o.data ->> 'requestedBy' AND u.deactivated_at IS NULL
              WHERE o.account_id = $1 AND o.id = $2 AND o.kind = 'data-export' AND o.deleted_at IS NULL AND o.data ->> 'status' = 'ready' AND (o.data ->> 'expiresAt')::timestamptz > now()",
            &[Param::from(account_id.as_str()), Param::from(export_id.as_str())],
        )
        .await?;
    let Some(found) = found.filter(|row| claims.get("e").and_then(Value::as_i64).is_some_and(|until| row.i64("now").is_some_and(|now| now <= until))) else { return Ok(Err(NO_LINK)) };
    let role = role_of_user(&db, found.str("sub_account_id").as_deref(), &found.string("asked_by")).await?;
    if role.is_none_or(|role| role.built_in != Some(BuiltInRole::Owner)) {
        return Ok(Err(NO_LINK));
    }
    let parts = found.i64("held").unwrap_or(0);
    if found.i64("parts") != Some(parts) {
        return Ok(Err((410, "Part of this export is gone. Make a new one.")));
    }
    let archive = Archive {
        files: require_file_reads(&platform.seams)?,
        platform: platform.clone(),
        account_id,
        export_id,
        at: (0, 0),
        waiting: VecDeque::new(),
        original: None,
        parts,
        missing: Vec::new(),
        entry: None,
        stamp: zip_time(found.ms("updated_at").unwrap_or(0)),
        directory: Vec::new(),
        entries: 0,
        sent: 0,
        done: false,
    };
    Ok(Ok((archive, text("n"))))
}

async fn fetch(platform: Platform, request: Incoming) -> Answer {
    let claims = platform.key("data-exports").ok().and_then(|key| read_claims(&key, request.url.path().strip_prefix(PATH).unwrap_or("")));
    let found = match &claims {
        Some(claims) => ready(&platform, claims).await,
        None => Ok(Err(NO_LINK)),
    };
    let plain = |status: u16, text: &str| Reply::default().body(status, Some("text/plain;charset=UTF-8"), text.as_bytes().to_vec());
    let (archive, name) = match found {
        Ok(Ok(found)) => found,
        Ok(Err((status, text))) => return plain(status, text),
        Err(error) => {
            madops_base::front::log::report_error("data-exports", &error.to_string());
            return plain(500, "The export could not be opened.");
        }
    };
    let mut reply = Reply::default();
    reply.header("content-disposition", format!("attachment; filename*=UTF-8''{}", encode_uri_component(&name)));
    reply.header("x-content-type-options", "nosniff");
    reply.header("cache-control", "private, no-store");
    reply.header("referrer-policy", "no-referrer");
    let mut answer = reply.body(200, Some("application/zip"), Vec::new());
    let head = request.method == axum::http::Method::HEAD;
    if !head {
        *answer.body_mut() = Body::from_stream(futures::stream::unfold(Some(archive), |archive| async {
            let mut archive = archive?;
            match archive.next().await {
                Ok(None) => None,
                Ok(Some(bytes)) => Some((Ok(bytes), Some(archive))),
                Err(error) => {
                    madops_base::front::log::report_error("data-exports", &error.to_string());
                    Some((Err(std::io::Error::other("The export stopped.")), None))
                }
            }
        }));
    }
    answer
}

pub fn routes(platform: &Platform) -> axum::Router {
    let serving = platform.clone();
    madops_base::front::routes::routes(platform).get(&format!("{PATH}*"), move |request| fetch(serving.clone(), request)).done()
}
