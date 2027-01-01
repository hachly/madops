// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

use async_trait::async_trait;
use madops_base::error::Error;
use madops_base::kit::cloud_storage::CloudStorage;
use madops_base::seams::rooms::file_video_get;

#[async_trait]
pub trait VideoStore: Send + Sync {
    async fn put(&self, key: &str, content: &[u8], content_type: &str) -> Result<(), Error>;
    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, Error>;
    async fn list(&self, folder: &str) -> Result<Vec<(String, u64)>, Error>;
    async fn remove(&self, prefix: &str) -> Result<(), Error>;
}

pub fn video_prefix(sub_account_id: &str, video_id: &str) -> String {
    format!("sub-accounts/{sub_account_id}/videos/{video_id}/")
}

pub fn stream_prefix(sub_account_id: &str, video_id: &str) -> String {
    format!("{}hls/", video_prefix(sub_account_id, video_id))
}

pub fn source_key(sub_account_id: &str, video_id: &str) -> String {
    format!("{}source", video_prefix(sub_account_id, video_id))
}

pub fn audio_key(sub_account_id: &str, video_id: &str) -> String {
    format!("{}audio.m4a", video_prefix(sub_account_id, video_id))
}

#[derive(Default)]
pub struct MemoryVideoStore {
    objects: Mutex<BTreeMap<String, (Vec<u8>, String)>>,
}

#[async_trait]
impl VideoStore for MemoryVideoStore {
    async fn put(&self, key: &str, content: &[u8], content_type: &str) -> Result<(), Error> {
        self.objects.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(key.to_owned(), (content.to_vec(), content_type.to_owned()));
        Ok(())
    }

    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, Error> {
        Ok(self.objects.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(key).map(|(c, _)| c.clone()))
    }

    async fn list(&self, folder: &str) -> Result<Vec<(String, u64)>, Error> {
        let objects = self.objects.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(objects.iter().filter(|(key, _)| key.starts_with(folder)).map(|(key, (content, _))| (key.clone(), content.len() as u64)).collect())
    }

    async fn remove(&self, prefix: &str) -> Result<(), Error> {
        self.objects.lock().unwrap_or_else(std::sync::PoisonError::into_inner).retain(|key, _| !key.starts_with(prefix));
        Ok(())
    }
}

fn resolve(base: &Path, key: &str) -> PathBuf {
    let mut out: Vec<std::ffi::OsString> = Vec::new();
    let joined = if Path::new(key).is_absolute() { PathBuf::from(key) } else { base.join(key) };
    for part in joined.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(p) => out.push(p.to_owned()),
            _ => {}
        }
    }
    let mut path = PathBuf::from("/");
    for p in out {
        path.push(p);
    }
    path
}

fn under(dir: &str, key: &str) -> Result<PathBuf, Error> {
    let cwd = std::env::current_dir().map_err(|e| Error::other(e.to_string()))?;
    let root = resolve(&cwd, dir);
    let full = resolve(&root, key);
    if full != root && (root == Path::new("/") || !full.starts_with(&root)) {
        return Err(Error::other(format!("the video key {key} leaves the store's folder")));
    }
    Ok(full)
}

pub struct FileVideoStore {
    pub dir: String,
}

#[async_trait]
impl VideoStore for FileVideoStore {
    async fn put(&self, key: &str, content: &[u8], _content_type: &str) -> Result<(), Error> {
        let full = under(&self.dir, key)?;
        if let Some(parent) = full.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(|e| Error::other(e.to_string()))?;
        }
        tokio::fs::write(&full, content).await.map_err(|e| Error::other(e.to_string()))
    }

    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, Error> {
        file_video_get(&self.dir, key).await
    }

    async fn list(&self, folder: &str) -> Result<Vec<(String, u64)>, Error> {
        let failed = |e: std::io::Error| Error::other(e.to_string());
        let mut found = Vec::new();
        let mut folders = vec![folder.trim_end_matches('/').to_owned()];
        while let Some(folder) = folders.pop() {
            let mut entries = match tokio::fs::read_dir(under(&self.dir, &folder)?).await {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                entries => entries.map_err(failed)?,
            };
            while let Some(entry) = entries.next_entry().await.map_err(failed)? {
                let key = format!("{folder}/{}", entry.file_name().to_string_lossy());
                let meta = entry.metadata().await.map_err(failed)?;
                if meta.is_dir() {
                    folders.push(key);
                } else {
                    found.push((key, meta.len()));
                }
            }
        }
        Ok(found)
    }

    async fn remove(&self, prefix: &str) -> Result<(), Error> {
        let full = under(&self.dir, prefix)?;
        let removed = match tokio::fs::metadata(&full).await {
            Ok(meta) if meta.is_dir() => tokio::fs::remove_dir_all(&full).await,
            Ok(_) => tokio::fs::remove_file(&full).await,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        };
        removed.map_err(|e| Error::other(e.to_string()))
    }
}

pub struct CloudVideoStore(pub CloudStorage);

#[async_trait]
impl VideoStore for CloudVideoStore {
    async fn put(&self, key: &str, content: &[u8], content_type: &str) -> Result<(), Error> {
        self.0.put(key, content, content_type).await
    }

    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, Error> {
        self.0.get(key).await
    }

    async fn list(&self, folder: &str) -> Result<Vec<(String, u64)>, Error> {
        self.0.list(folder).await
    }

    async fn remove(&self, prefix: &str) -> Result<(), Error> {
        self.0.remove(prefix).await
    }
}
