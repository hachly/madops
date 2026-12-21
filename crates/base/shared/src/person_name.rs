// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use serde::{Deserialize, Serialize};

use crate::js;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SplitName {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_name: Option<String>,
}

pub fn split_name(whole: &str) -> SplitName {
    let words: Vec<&str> = whole.split(js::is_space).filter(|w| !w.is_empty()).collect();
    let Some((first, rest)) = words.split_first() else { return SplitName::default() };
    SplitName { first_name: Some((*first).to_owned()), last_name: (!rest.is_empty()).then(|| rest.join(" ")) }
}
