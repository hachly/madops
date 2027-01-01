// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base_core::json::JsonObject;
use madops_base_shared::with_other_forms;

use crate::rights::Role;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Visibility {
    pub viewer_id: Option<String>,
    pub only_assigned: bool,
    pub hidden_fields: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Assignment {
    pub owner_ids: Vec<String>,
    pub follower_ids: Vec<String>,
}

pub fn visibility_of(role: &Role, viewer_id: Option<String>) -> Visibility {
    let mut hidden_fields: Vec<String> = Vec::new();
    for field in &role.hidden_fields {
        if !hidden_fields.contains(field) {
            hidden_fields.push(field.clone());
        }
    }
    Visibility { viewer_id, only_assigned: role.only_assigned, hidden_fields }
}

pub fn can_see_record(visibility: &Visibility, record: &Assignment) -> bool {
    if !visibility.only_assigned {
        return true;
    }
    let Some(viewer) = &visibility.viewer_id else { return false };
    record.owner_ids.contains(viewer) || record.follower_ids.contains(viewer)
}

pub fn without_hidden_fields(visibility: &Visibility, fields: &JsonObject) -> JsonObject {
    let hidden = with_other_forms(&visibility.hidden_fields);
    fields.iter().filter(|(key, _)| !hidden.contains(key)).map(|(k, v)| (k.clone(), v.clone())).collect()
}
