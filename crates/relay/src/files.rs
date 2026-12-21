// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use async_trait::async_trait;
use axum::body::Bytes;
use axum::http::Method;
use madops_base::clock::SharedClock;
use madops_base::front::{Answer, Incoming, Reply};
use madops_base::identity::crypto::{hex, random_b64url, sha256};
use madops_base::indexmap::IndexMap;
use madops_base::json::{iso_ms, js_number};
use madops_base::seams::relay::{
    BackupDeleted, BackupEncryption, BackupFetched, BackupId, BackupStart, BackupStarted, EncryptionScheme, RelayBackup, RelayError, RelayFilesPort, StageFile,
    StagedFile, Unstage, Unstaged,
};
use regex::Regex;
use serde_json::{Value, json};

pub const RELAY_FILES_PATH: &str = "/files";
const FIFTEEN_MINUTES: i64 = 15 * 60_000;
const GB: usize = 1024 * 1024 * 1024;
const MAX_FILE: usize = 32 * 1024 * 1024;
const MAX_STAGED: usize = 5 * GB;
const MAX_SECONDS: f64 = 7.0 * 86_400.0;
const MAX_FILES: usize = 1_000;

#[derive(Clone, Copy, Default)]
pub enum FileLevel {
    #[default]
    Instant,
    Approved,
}

impl FileLevel {
    fn backup_limits(self) -> (usize, usize) {
        match self {
            Self::Instant => (50 * GB, 100),
            Self::Approved => (1024 * GB, 1_000),
        }
    }
}

#[derive(Clone)]
pub struct StagedEntry {
    pub install_id: String,
    pub name: String,
    pub content_type: String,
    pub content: Bytes,
    pub until: f64,
    pub sub_account_id: Option<String>,
    pub released: bool,
}

#[derive(Clone)]
pub struct Kept {
    pub install_id: String,
    pub backup: RelayBackup,
    pub content: Bytes,
}

enum Kind {
    Staged { content_type: String, seconds: f64, sub_account_id: Option<String> },
    Backup(BackupEncryption),
}

struct Waiting {
    install: String,
    id: String,
    name: String,
    bytes: usize,
    digest: Option<String>,
    until: i64,
    kind: Kind,
}

#[derive(Default)]
struct State {
    uploads: HashMap<String, Waiting>,
    downloads: HashMap<String, (String, i64)>,
    staged: IndexMap<String, StagedEntry>,
    kept: IndexMap<String, Kept>,
}

impl State {
    fn waiting(&mut self, now: i64, install: &str, staged: bool) -> (usize, usize) {
        self.uploads.retain(|_, upload| upload.until >= now);
        let mine = self.uploads.values().filter(|u| u.install == install && matches!(u.kind, Kind::Staged { .. }) == staged);
        mine.fold((0, 0), |(bytes, count), u| (bytes + u.bytes, count + 1))
    }
}

pub type LevelOf = Arc<dyn Fn(&str) -> FileLevel + Send + Sync>;
pub type BalanceOf = Arc<dyn Fn(&str) -> f64 + Send + Sync>;

pub struct FileStore {
    clock: SharedClock,
    url: Arc<dyn Fn() -> String + Send + Sync>,
    level: Option<LevelOf>,
    balance: Option<BalanceOf>,
    state: Mutex<State>,
}

fn looks_unencrypted(bytes: &[u8]) -> bool {
    static DUMP: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^--[ \t\n\r\x0b\x0c\xa0]*\n--[ \t\n\r\x0b\x0c\xa0]*PostgreSQL database (cluster )?dump").unwrap());
    let head: String = bytes.iter().take(64).copied().map(char::from).collect();
    ["\u{1f}\u{8b}", "PK\x03\x04", "PGDMP", "SQLite format 3"].iter().any(|prefix| head.starts_with(prefix)) || DUMP.is_match(&head)
}

fn served_type(content_type: &str) -> bool {
    static SERVED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^((image|video|audio)/[a-z0-9.+-]+|application/pdf|text/(plain|vcard))$").unwrap());
    let lower = content_type.to_lowercase();
    !lower.starts_with("image/svg") && SERVED.is_match(&lower)
}

pub(crate) fn invalid_size(staged: bool) -> RelayError {
    RelayError::refusal(400, if staged { "A staged file declares its size in bytes." } else { "A backup declares its size in bytes." }, None)
}

fn answer(status: u16, body: Value) -> Answer {
    let mut reply = Reply::default();
    reply.header("cache-control", "no-store");
    reply.json(status, &body)
}

fn refused(status: u16, reason: impl Into<String>) -> Answer {
    answer(status, json!({ "reason": reason.into() }))
}

impl FileStore {
    pub fn new(clock: SharedClock, url: Arc<dyn Fn() -> String + Send + Sync>, level: Option<LevelOf>, balance: Option<BalanceOf>) -> Self {
        Self { clock, url, level, balance, state: Mutex::default() }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn staged(&self) -> IndexMap<String, StagedEntry> {
        self.state().staged.clone()
    }

    pub fn kept(&self) -> IndexMap<String, Kept> {
        self.state().kept.clone()
    }

    pub fn port(self: &Arc<Self>, install_id: &str) -> Arc<dyn RelayFilesPort> {
        Arc::new(Port { store: self.clone(), install: install_id.to_owned() })
    }

    fn base(&self) -> String {
        format!("{}{RELAY_FILES_PATH}", (self.url)().trim_end_matches('/'))
    }

    fn more(&self) -> String {
        format!("ask the relay for a higher level at {}/account", (self.url)().trim_end_matches('/'))
    }

    fn upload(&self, key: &str, content: Bytes) -> Answer {
        let waiting = self.state().uploads.remove(key);
        let Some(waiting) = waiting.filter(|u| u.until >= self.clock.now()) else {
            return refused(404, "This is not an address the relay gave, or it was used or is more than 15 minutes old.");
        };
        if content.len() > waiting.bytes {
            return refused(413, "More bytes arrived than were declared.");
        }
        if content.len() < waiting.bytes {
            return refused(400, "Fewer bytes arrived than were declared.");
        }
        let digest = hex(&sha256(&content));
        if waiting.digest.is_some_and(|d| d != digest) {
            return refused(400, "The bytes are not those declared: their SHA-256 differs.");
        }
        let id = waiting.id;
        match waiting.kind {
            Kind::Staged { content_type, seconds, sub_account_id } => {
                let file = StagedEntry {
                    install_id: waiting.install,
                    name: waiting.name,
                    content_type,
                    content,
                    until: self.clock.now() as f64 + seconds * 1000.0,
                    sub_account_id,
                    released: false,
                };
                self.state().staged.insert(id.clone(), file);
            }
            Kind::Backup(encryption) => {
                let clear = match encryption.scheme {
                    EncryptionScheme::AgeV1 => !content.starts_with(b"age-encryption.org/v1"),
                    EncryptionScheme::Other => looks_unencrypted(&content),
                };
                if clear {
                    return refused(400, "A backup is encrypted before it is sent, and this one is not: nothing was kept.");
                }
                let backup = RelayBackup {
                    id: id.clone(),
                    name: waiting.name,
                    bytes: content.len() as f64,
                    sha256: digest.clone(),
                    encryption,
                    created_at: iso_ms(self.clock.now()),
                };
                self.state().kept.insert(id.clone(), Kept { install_id: waiting.install, content, backup });
            }
        }
        answer(200, json!({ "id": id, "bytes": waiting.bytes, "sha256": digest }))
    }

    fn download(&self, key: &str) -> Answer {
        let state = self.state();
        let found = state.downloads.get(key).filter(|(_, until)| *until >= self.clock.now()).and_then(|(id, _)| state.kept.get(id));
        let Some(file) = found else {
            return refused(404, "This is not an address the relay gave, or it is more than 15 minutes old.");
        };
        let mut reply = Reply::default();
        reply.header("cache-control", "no-store");
        reply.body(200, Some("application/octet-stream"), file.content.to_vec())
    }

    fn serve(&self, id: &str) -> Answer {
        let mut state = self.state();
        let missing = || refused(404, "No such file, or its time is up.");
        let Some(file) = state.staged.get(id) else { return missing() };
        if file.until < self.clock.now() as f64 {
            state.staged.shift_remove(id);
            return missing();
        }
        let mut reply = Reply::default();
        reply.header("x-content-type-options", "nosniff");
        reply.header("content-security-policy", "sandbox");
        reply.header("cache-control", "private, max-age=300");
        let shown = if served_type(&file.content_type) {
            &file.content_type
        } else {
            reply.header("content-disposition", "attachment");
            "application/octet-stream"
        };
        reply.body(200, Some(shown), file.content.to_vec())
    }

    pub fn fetch(&self, request: &Incoming) -> Option<Answer> {
        let (_, rest) = request.url.path().rsplit_once("/files/")?;
        let mut parts = rest.split('/');
        let first = parts.next()?;
        let second = parts.next();
        if request.method == Method::PUT && first == "upload" {
            return Some(self.upload(second?, request.body.clone().unwrap_or_default()));
        }
        if request.method != Method::GET {
            return None;
        }
        if let ("backup", Some(key)) = (first, second) {
            return Some(self.download(key));
        }
        Some(self.serve(first))
    }
}

struct Port {
    store: Arc<FileStore>,
    install: String,
}

impl Port {
    fn paid(&self) -> Result<(), RelayError> {
        if self.store.balance.as_ref().is_none_or(|balance| balance(&self.install) > 0.0) {
            return Ok(());
        }
        Err(RelayError::refusal(402, "This install's balance at the relay cannot cover it: top it up at the relay.", Some("balance".into())))
    }

    fn declare(&self, state: &mut State, id: &str, name: &str, bytes: usize, digest: Option<String>, kind: Kind) -> String {
        let upload = random_b64url(18);
        state.uploads.insert(
            upload.clone(),
            Waiting {
                install: self.install.clone(),
                id: id.to_owned(),
                name: name.to_owned(),
                bytes,
                digest,
                until: self.store.clock.now() + FIFTEEN_MINUTES,
                kind,
            },
        );
        format!("{}/upload/{upload}", self.store.base())
    }

    fn missing_backup() -> RelayError {
        RelayError::refusal(404, "This install keeps no such backup here.", None)
    }
}

#[async_trait]
impl RelayFilesPort for Port {
    async fn stage(&self, input: &StageFile) -> Result<StagedFile, RelayError> {
        if input.bytes.fract() != 0.0 || input.bytes <= 0.0 {
            return Err(invalid_size(true));
        }
        let mut state = self.store.state();
        state.staged.retain(|_, file| file.until >= self.store.clock.now() as f64);
        if input.bytes > MAX_FILE as f64 {
            return Err(RelayError::refusal(
                403,
                format!("A file of {} bytes is larger than this install may stage ({MAX_FILE}): {}.", js_number(input.bytes), self.store.more()),
                None,
            ));
        }
        let waiting = state.waiting(self.store.clock.now(), &self.install, true);
        let (bytes, count) = state
            .staged
            .values()
            .filter(|f| f.install_id == self.install && !f.released)
            .fold(waiting, |(bytes, count), f| (bytes + f.content.len(), count + 1));
        if bytes + input.bytes as usize > MAX_STAGED {
            return Err(RelayError::refusal(
                403,
                format!(
                    "This install has {bytes} bytes staged, and this file would pass the {MAX_STAGED} it may stage at once: wait for staged files to end, or {}.",
                    self.store.more()
                ),
                None,
            ));
        }
        if count >= MAX_FILES {
            return Err(RelayError::refusal(
                403,
                format!(
                    "This install has {count} files staged, the most it may stage at once ({MAX_FILES}): wait for staged files to end, or {}.",
                    self.store.more()
                ),
                Some("limit".into()),
            ));
        }
        self.paid()?;
        let id = format!("f_{}", random_b64url(18));
        let seconds = input.seconds.unwrap_or(3600.0).clamp(60.0, MAX_SECONDS);
        let kind = Kind::Staged { content_type: input.content_type.clone(), seconds, sub_account_id: input.sub_account_id.clone() };
        let upload_url = self.declare(&mut state, &id, &input.name, input.bytes as usize, input.sha256.clone(), kind);
        let url = format!("{}/{id}", self.store.base());
        Ok(StagedFile { id, upload_url, url, expires_at: iso_ms((self.store.clock.now() as f64 + seconds * 1000.0) as i64) })
    }

    async fn unstage(&self, input: &Unstage) -> Result<Unstaged, RelayError> {
        let mut state = self.store.state();
        state.staged.retain(|_, file| file.until >= self.store.clock.now() as f64);
        let declared = state.uploads.iter().find(|(_, w)| matches!(w.kind, Kind::Staged { .. }) && w.id == input.id);
        if state.staged.get(&input.id).is_some_and(|file| file.install_id != self.install) || declared.is_some_and(|(_, w)| w.install != self.install) {
            return Err(RelayError::refusal(404, "This install has staged no such file here.", None));
        }
        if let Some(key) = declared.map(|(key, _)| key.clone()) {
            state.uploads.remove(&key);
        }
        if input.sent == Some(true) {
            if let Some(file) = state.staged.get_mut(&input.id) {
                file.released = true;
            }
        } else {
            state.staged.shift_remove(&input.id);
        }
        Ok(Unstaged { unstaged: true })
    }

    async fn backup_start(&self, input: &BackupStart) -> Result<BackupStarted, RelayError> {
        let (most_bytes, most) = self.store.level.as_ref().map(|f| f(&self.install)).unwrap_or_default().backup_limits();
        if input.bytes.fract() != 0.0 || input.bytes <= 0.0 {
            return Err(invalid_size(false));
        }
        let mut state = self.store.state();
        let waiting = state.waiting(self.store.clock.now(), &self.install, false);
        let (bytes, count) =
            state.kept.values().filter(|f| f.install_id == self.install).fold(waiting, |(bytes, count), f| (bytes + f.content.len(), count + 1));
        if bytes as f64 + input.bytes > most_bytes as f64 {
            return Err(RelayError::refusal(
                403,
                format!(
                    "This install keeps {bytes} bytes of backups, and this one would pass the {most_bytes} it may keep: delete a backup it no longer needs, or {}.",
                    self.store.more()
                ),
                None,
            ));
        }
        if count >= most {
            return Err(RelayError::refusal(
                403,
                format!("This install keeps {count} backups, the most it may keep ({most}): delete a backup it no longer needs, or {}.", self.store.more()),
                Some("limit".into()),
            ));
        }
        self.paid()?;
        let id = format!("b_{}", random_b64url(18));
        let upload_url = self.declare(&mut state, &id, &input.name, input.bytes as usize, Some(input.sha256.clone()), Kind::Backup(input.encryption.clone()));
        Ok(BackupStarted { id, upload_url })
    }

    async fn backups(&self) -> Result<Vec<RelayBackup>, RelayError> {
        Ok(self.store.state().kept.values().filter(|f| f.install_id == self.install).map(|f| f.backup.clone()).collect())
    }

    async fn backup_fetch(&self, input: &BackupId) -> Result<BackupFetched, RelayError> {
        let mut state = self.store.state();
        let found = state.kept.get(&input.id).filter(|f| f.install_id == self.install).ok_or_else(Self::missing_backup)?;
        let download = random_b64url(18);
        let until = self.store.clock.now() + FIFTEEN_MINUTES;
        let result = BackupFetched {
            url: format!("{}/backup/{download}", self.store.base()),
            expires_at: iso_ms(until),
            bytes: found.backup.bytes,
            sha256: found.backup.sha256.clone(),
        };
        state.downloads.insert(download, (input.id.clone(), until));
        Ok(result)
    }

    async fn backup_delete(&self, input: &BackupId) -> Result<BackupDeleted, RelayError> {
        let mut state = self.store.state();
        if state.kept.get(&input.id).is_some_and(|f| f.install_id == self.install) {
            state.kept.shift_remove(&input.id);
        }
        Ok(BackupDeleted { deleted: true })
    }
}
