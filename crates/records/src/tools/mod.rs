// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::tool::Tool;

use crate::types::Records;

pub mod activity;
pub mod any;
pub mod asked;
pub mod bulk;
pub mod fields;
pub mod files;
pub mod kind_names;
pub mod links;
pub mod merge_fields;
pub mod notes;
pub mod people;
pub mod purged_files;
pub mod retention;
pub mod smart_lists;
pub mod tags;
pub mod trash;

pub fn all(records: &Arc<Records>) -> Vec<Tool> {
    [
        people::tools(records),
        tags::tools(records),
        smart_lists::tools(records),
        fields::tools(records),
        merge_fields::tools(records),
        files::tools(records),
        notes::tools(records),
        links::tools(records),
        bulk::tools(records),
        asked::tools(records),
        activity::activity_tools(records.clone()),
        any::tools(records),
        trash::tools(records),
        retention::tools(records),
    ]
    .into_iter()
    .flatten()
    .map(|tool| Tool { any_kind: true, ..tool })
    .collect()
}
