// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::io::{ErrorKind, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use madops_base_core::error::Error;

use super::store::JournalStore;

const OBJECT: &str = "object-";

fn encode_uri_component(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn decode_uri_component(text: &str) -> Result<String, Error> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = text.get(i + 1..i + 3).ok_or_else(|| Error::other("URI malformed"))?;
            out.push(u8::from_str_radix(hex, 16).map_err(|_| Error::other("URI malformed"))?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| Error::other("URI malformed"))
}

fn io(error: std::io::Error) -> Error {
    Error::other(error.to_string())
}

struct FileStore {
    directory: PathBuf,
    name: String,
}

impl FileStore {
    fn object(&self, key: &str) -> PathBuf {
        self.directory.join(format!("{OBJECT}{}", encode_uri_component(key)))
    }
}

pub fn file_journal_store(directory: &str, name: &str) -> Result<Arc<dyn JournalStore>, Error> {
    if !Path::new(directory).is_absolute() {
        return Err(Error::other("A recovery journal directory must be an absolute path."));
    }
    Ok(Arc::new(FileStore { directory: PathBuf::from(directory), name: name.to_owned() }))
}

#[async_trait]
impl JournalStore for FileStore {
    fn name(&self) -> String {
        self.name.clone()
    }

    async fn put_once(&self, key: &str, body: &str) -> Result<(), Error> {
        let temporary = self.directory.join(format!(".pending-{}", madops_base_core::ids::random_uuid()));
        let object = self.object(key);
        let directory = self.directory.clone();
        let body = body.to_owned();
        tokio::task::spawn_blocking(move || -> Result<(), Error> {
            let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temporary).map_err(io)?;
            let written = (|| -> Result<(), Error> {
                file.write_all(body.as_bytes()).map_err(io)?;
                file.sync_all().map_err(io)?;
                if let Err(error) = std::fs::hard_link(&temporary, &object) {
                    if error.kind() != ErrorKind::AlreadyExists {
                        return Err(io(error));
                    }
                }
                std::fs::File::open(&directory).and_then(|parent| parent.sync_all()).map_err(io)
            })();
            drop(file);
            std::fs::remove_file(&temporary).map_err(io)?;
            written
        })
        .await
        .map_err(|e| Error::other(e.to_string()))?
    }

    async fn list(&self, prefix: &str) -> Result<Vec<String>, Error> {
        let mut keys = Vec::new();
        let mut entries = tokio::fs::read_dir(&self.directory).await.map_err(io)?;
        while let Some(entry) = entries.next_entry().await.map_err(io)? {
            let is_file = entry.file_type().await.map_err(io)?.is_file();
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(encoded) = name.strip_prefix(OBJECT).filter(|_| is_file) else { continue };
            let key = decode_uri_component(encoded)?;
            if key.starts_with(prefix) {
                keys.push(key);
            }
        }
        keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
        Ok(keys)
    }

    async fn get(&self, key: &str) -> Result<Option<String>, Error> {
        match tokio::fs::read_to_string(self.object(key)).await {
            Ok(text) => Ok(Some(text)),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(io(error)),
        }
    }
}
