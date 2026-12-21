// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base_core::error::Error;
use madops_base_core::seams::Seams;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilePlace {
    pub account_id: String,
    pub sub_account_id: String,
}

#[async_trait]
pub trait FileReads: Send + Sync {
    async fn get(&self, place: &FilePlace, key: &str) -> Result<Option<Vec<u8>>, Error>;
    async fn size(&self, place: &FilePlace, key: &str) -> Result<Option<f64>, Error>;
    async fn slice(&self, place: &FilePlace, key: &str, from: i64, to: i64) -> Result<Option<Vec<u8>>, Error>;
}

pub fn put_file_reads(seams: &Seams, reads: Arc<dyn FileReads>) {
    seams.put::<dyn FileReads>(reads);
}

pub fn require_file_reads(seams: &Seams) -> Result<Arc<dyn FileReads>, Error> {
    seams.find::<dyn FileReads>().ok_or_else(|| Error::other("No file store is registered: the records crate provides it"))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssuedLink {
    pub url: String,
    pub expires_at: String,
}

pub trait FileLinks: Send + Sync {
    fn issue(&self, place: &FilePlace, file_id: &str) -> IssuedLink;
    fn public_url(&self, place: &FilePlace, file_id: &str) -> String;
    fn previous_public_url(&self, _place: &FilePlace, _file_id: &str) -> Option<String> {
        None
    }
}

pub fn put_file_links(seams: &Seams, links: Arc<dyn FileLinks>) {
    seams.put::<dyn FileLinks>(links);
}

pub fn require_file_links(seams: &Seams) -> Result<Arc<dyn FileLinks>, Error> {
    seams.find::<dyn FileLinks>().ok_or_else(|| Error::other("No file links are registered: the records crate provides them"))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl MediaResponse {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
    }
}

#[async_trait]
pub trait FileMedia: Send + Sync {
    async fn media(&self, url: &str) -> Result<Option<MediaResponse>, Error>;
}

pub fn put_file_media(seams: &Seams, media: Arc<dyn FileMedia>) {
    seams.put::<dyn FileMedia>(media);
}

pub fn file_media(seams: &Seams) -> Option<Arc<dyn FileMedia>> {
    seams.find::<dyn FileMedia>()
}
