// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub const ORIGIN_REFUSED: &str = "This cannot be called from a page on";

pub fn origin_host(origin: &str) -> Option<String> {
    let url = reqwest::Url::parse(origin).ok()?;
    if url.scheme() != "https" && url.scheme() != "http" {
        return None;
    }
    let host = url.host_str()?;
    Some(
        match url.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_owned(),
        }
        .to_lowercase(),
    )
}
