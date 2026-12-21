// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

#![deny(unsafe_code)]

pub mod assets;
pub mod catalogue;
pub mod csv;
pub mod embeddings;
pub mod language;
pub mod records;
pub mod slots;
pub mod transport;

#[napi_derive::napi]
pub const NATIVE_API_VERSION: u32 = 1;
