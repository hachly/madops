// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use serde::{Deserialize, Serialize};

use crate::js;

const MARK: &str = "\n\nDetails: ";

pub fn with_details(plain: &str, theirs: Option<&str>) -> String {
    let said = js::trim(theirs.unwrap_or(""));
    if said.is_empty() || said == js::trim(plain) { plain.to_owned() } else { format!("{plain}{MARK}{said}") }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SplitDetails {
    pub plain: String,
    pub details: Option<String>,
}

pub fn split_details(message: &str) -> SplitDetails {
    match message.find(MARK) {
        None => SplitDetails { plain: message.to_owned(), details: None },
        Some(at) => SplitDetails { plain: message[..at].to_owned(), details: Some(message[at + MARK.len()..].to_owned()) },
    }
}
