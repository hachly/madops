// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base_core::error::Error;
use madops_base_core::seams::Seams;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ImageSize {
    pub width: f64,
    pub height: f64,
}

#[async_trait]
pub trait ImageSizes: Send + Sync {
    async fn image_size(&self, bytes: &[u8], content_type: &str) -> Option<ImageSize>;
}

pub fn put_image_sizes(seams: &Seams, sizes: Arc<dyn ImageSizes>) {
    seams.put::<dyn ImageSizes>(sizes);
}

pub fn require_image_sizes(seams: &Seams) -> Result<Arc<dyn ImageSizes>, Error> {
    seams.find::<dyn ImageSizes>().ok_or_else(|| Error::other("No image reader is registered: the media crate provides it"))
}

pub trait MediaLinks: Send + Sync {
    fn folder_query(&self, url: &str, expires_at: i64) -> Option<String>;
    fn file_query(&self, url: &str, expires_at: i64) -> Option<String>;
}

pub fn put_media_links(seams: &Seams, links: Arc<dyn MediaLinks>) {
    seams.put::<dyn MediaLinks>(links);
}

pub fn media_links(seams: &Seams) -> Option<Arc<dyn MediaLinks>> {
    seams.find::<dyn MediaLinks>()
}
