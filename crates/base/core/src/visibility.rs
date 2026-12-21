// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordVisibility {
    pub viewer_id: Option<String>,
    pub only_assigned: bool,
    pub hidden_fields: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modules_off: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record_ids: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_accounts: Option<Vec<String>>,
}

pub fn sees_everything() -> RecordVisibility {
    RecordVisibility { viewer_id: None, only_assigned: false, hidden_fields: Vec::new(), modules_off: None, record_ids: None, sub_accounts: None }
}

pub fn sees_nothing() -> RecordVisibility {
    RecordVisibility { only_assigned: true, ..sees_everything() }
}

pub fn is_blind(visibility: &RecordVisibility) -> bool {
    visibility.only_assigned && visibility.viewer_id.is_none() && visibility.record_ids.as_ref().is_none_or(Vec::is_empty)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecordAssignment {
    pub id: Option<String>,
    pub owner_ids: Vec<String>,
    pub follower_ids: Vec<String>,
}

pub fn is_record_visible(visibility: &RecordVisibility, record: &RecordAssignment) -> bool {
    if let (Some(id), Some(ids)) = (&record.id, &visibility.record_ids) {
        if ids.contains(id) {
            return true;
        }
    }
    if !visibility.only_assigned {
        return true;
    }
    let Some(viewer) = &visibility.viewer_id else { return false };
    record.owner_ids.contains(viewer) || record.follower_ids.contains(viewer)
}
