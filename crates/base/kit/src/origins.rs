// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base_core::error::{ErrorCode, ToolError};

pub const ORIGIN_REFUSED: &str = "This cannot be called from a page on";

pub fn refused_for_origin(error: &ToolError) -> bool {
    error.code == ErrorCode::Forbidden && error.message.starts_with(ORIGIN_REFUSED)
}

pub fn origin_host(origin: &str) -> Option<String> {
    let url = url::Url::parse(origin).ok()?;
    if url.scheme() != "https" && url.scheme() != "http" {
        return None;
    }
    let host = url.host_str()?;
    Some(match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    }
    .to_lowercase())
}
