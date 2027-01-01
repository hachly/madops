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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published: Option<PublishedLimits>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishedLimits {
    pub at: i64,
    pub hidden: Vec<String>,
}

impl RecordVisibility {
    pub fn is_limited(&self, id: &str, created_at: i64) -> bool {
        self.published.as_ref().is_none_or(|then| created_at >= then.at || then.hidden.iter().any(|one| one == id))
    }
}

pub fn sees_everything() -> RecordVisibility {
    RecordVisibility { viewer_id: None, only_assigned: false, hidden_fields: Vec::new(), modules_off: None, record_ids: None, sub_accounts: None, published: None }
}

pub fn sees_nothing() -> RecordVisibility {
    RecordVisibility { only_assigned: true, ..sees_everything() }
}

pub fn seen_by_both(one: RecordVisibility, other: RecordVisibility) -> RecordVisibility {
    if one.only_assigned && other.only_assigned && one.viewer_id != other.viewer_id {
        return sees_nothing();
    }
    let both = |a: &[String], b: &[String]| {
        let mut all = a.to_vec();
        all.extend(b.iter().filter(|x| !a.contains(x)).cloned());
        all
    };
    let hidden_fields = both(&one.hidden_fields, &other.hidden_fields);
    let modules_off = match (&one.modules_off, &other.modules_off) {
        (None, None) => None,
        (a, b) => Some(both(a.as_deref().unwrap_or_default(), b.as_deref().unwrap_or_default())),
    };
    let narrower = if other.only_assigned && !one.only_assigned { other } else { one };
    RecordVisibility { hidden_fields, modules_off, published: None, ..narrower }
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
