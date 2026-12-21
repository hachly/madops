// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use madops_base_core::error::Error;
use madops_base_core::seams::Seams;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatedRoom {
    pub room: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RoomAccess {
    #[default]
    Full,
    Watch,
}

#[async_trait]
pub trait LiveRooms: Send + Sync {
    async fn create_room(&self, name: &str, metadata: &BTreeMap<String, String>) -> Result<CreatedRoom, Error>;
    async fn token(&self, room: &str, identity: &str, access: Option<RoomAccess>) -> Result<String, Error>;
    async fn recording(&self, room: &str, on: bool) -> Result<(), Error>;
    async fn close(&self, room: &str) -> Result<(), Error>;
    async fn recording_file(&self, _room: &str) -> Option<Result<Option<Vec<u8>>, Error>> {
        None
    }
}

pub fn put_live_rooms(seams: &Seams, rooms: Arc<dyn LiveRooms>) {
    seams.put::<dyn LiveRooms>(rooms);
}

pub fn live_rooms(seams: &Seams) -> Option<Arc<dyn LiveRooms>> {
    seams.find::<dyn LiveRooms>()
}

pub fn require_live_rooms(seams: &Seams) -> Result<Arc<dyn LiveRooms>, Error> {
    live_rooms(seams).ok_or_else(|| Error::other("No live rooms are registered: the rooms crate provides them"))
}

#[cfg(feature = "harness")]
pub mod bridged {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use async_trait::async_trait;
    use base64::Engine;
    use madops_base_core::error::Error;
    use madops_base_core::harness::HarnessBridge;
    use serde_json::{Value, json};

    use super::{CreatedRoom, LiveRooms, RoomAccess};
    use crate::networks::bridge::call;

    pub struct BridgedRooms {
        bridge: Arc<dyn HarnessBridge>,
        recording_file: bool,
        prefix: String,
    }

    impl BridgedRooms {
        pub fn new(bridge: Arc<dyn HarnessBridge>, recording_file: bool) -> Self {
            Self::at(bridge, recording_file, "fakes/rooms")
        }

        pub fn at(bridge: Arc<dyn HarnessBridge>, recording_file: bool, prefix: &str) -> Self {
            Self { bridge, recording_file, prefix: prefix.trim_end_matches('/').to_owned() }
        }

        async fn ask(&self, method: &str, args: Vec<Value>) -> Result<Value, Error> {
            call(self.bridge.as_ref(), &format!("{}/{method}", self.prefix), args).await.map_err(|thrown| Error::other(thrown.message))
        }
    }

    #[async_trait]
    impl LiveRooms for BridgedRooms {
        async fn create_room(&self, name: &str, metadata: &BTreeMap<String, String>) -> Result<CreatedRoom, Error> {
            let answer = self.ask("createRoom", vec![json!(name), json!(metadata)]).await?;
            serde_json::from_value(answer).map_err(|e| Error::other(format!("createRoom: the harness answered in another shape: {e}")))
        }
        async fn token(&self, room: &str, identity: &str, access: Option<RoomAccess>) -> Result<String, Error> {
            let mut args = vec![json!(room), json!(identity)];
            if let Some(access) = access {
                args.push(json!(access));
            }
            let answer = self.ask("token", args).await?;
            answer.as_str().map(str::to_owned).ok_or_else(|| Error::other("token: the harness answered no text"))
        }
        async fn recording(&self, room: &str, on: bool) -> Result<(), Error> {
            self.ask("recording", vec![json!(room), json!(on)]).await.map(|_| ())
        }
        async fn close(&self, room: &str) -> Result<(), Error> {
            self.ask("close", vec![json!(room)]).await.map(|_| ())
        }
        async fn recording_file(&self, room: &str) -> Option<Result<Option<Vec<u8>>, Error>> {
            if !self.recording_file {
                return None;
            }
            Some(self.ask("recordingFile", vec![json!(room)]).await.and_then(|answer| match answer {
                Value::Null => Ok(None),
                Value::String(text) => base64::engine::general_purpose::STANDARD.decode(text).map(Some).map_err(|e| Error::other(format!("recordingFile: the harness answered no base64: {e}"))),
                _ => Err(Error::other("recordingFile: the harness answered in another shape")),
            }))
        }
    }
}

pub type ReadRecording = Box<dyn Fn(String) -> futures::future::BoxFuture<'static, Result<Option<Vec<u8>>, Error>> + Send + Sync>;

pub fn recording_reader(env: &BTreeMap<String, String>, media_bucket: &str, bucket: &str) -> ReadRecording {
    if bucket == media_bucket && let Some(dir) = env.get("MADOS_MEDIA_DIR") {
        let dir = dir.clone();
        return Box::new(move |object| {
            let dir = dir.clone();
            Box::pin(async move { file_video_get(&dir, &object).await })
        });
    }
    let storage = madops_base_kit::cloud_storage::CloudStorage::new(bucket);
    Box::new(move |object| {
        let storage = storage.clone();
        Box::pin(async move { storage.get(&object).await })
    })
}

pub async fn file_video_get(dir: &str, key: &str) -> Result<Option<Vec<u8>>, Error> {
    use std::path::{Component, Path, PathBuf};
    fn resolve(base: &Path, path: &str) -> PathBuf {
        let mut out = PathBuf::new();
        for part in base.join(path).components() {
            match part {
                Component::ParentDir => { out.pop(); }
                Component::CurDir => {}
                _ => out.push(part),
            }
        }
        out
    }
    let cwd = std::env::current_dir().map_err(|e| Error::other(e.to_string()))?;
    let root = resolve(&cwd, dir);
    let full = resolve(&root, key);
    if full != root && (root == Path::new("/") || !full.starts_with(&root)) {
        return Err(Error::other(format!("the video key {key} leaves the store's folder")));
    }
    match tokio::fs::read(&full).await {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::IsADirectory => Err(Error::other(format!("EISDIR: illegal operation on a directory, read '{}'", full.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotADirectory => Err(Error::other(format!("ENOTDIR: not a directory, open '{}'", full.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Err(Error::other(format!("EACCES: permission denied, open '{}'", full.display()))),
        Err(e) => Err(Error::other(e.to_string())),
    }
}
