// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod catalogue;
mod csv;
mod embeddings;
mod language;
mod records;
mod slots;

pub use catalogue::*;
pub use csv::*;
pub use embeddings::*;
pub use language::*;
pub use records::*;
pub use slots::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AssetEncoding {
    Br,
    Gzip,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AssetInfo {
    pub encoding: AssetEncoding,
    pub length: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedAsset {
    pub encoding: AssetEncoding,
    pub data: Vec<u8>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<String>,
    pub data: Option<Vec<u8>>,
    pub file: Option<String>,
    pub asset: Option<String>,
}
