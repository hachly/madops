// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashSet, VecDeque};

use madops_base_core::db::{Database, Param};
use madops_base_core::error::Error;
use madops_base_core::permission::also_allowed_by;
use serde_json::{Value, json};

use crate::Registry;

fn tool_rights(registry: &Registry) -> Vec<Value> {
    let mut rows = Vec::new();
    for tool in registry.tools() {
        let mut rights = HashSet::new();
        let mut seen = HashSet::from([tool.name]);
        let mut queue = VecDeque::from([tool.clone()]);
        while let Some(next) = queue.pop_front() {
            let module = next.permission.module;
            let action = next.permission.action.as_str();
            if rights.insert((module, action)) {
                let own = next.name == tool.name;
                rows.push(json!({"tool": tool.name, "module": module, "action": action, "own": own, "also": also_allowed_by(tool.name).filter(|_| own)}));
            }
            for &name in &next.includes {
                if seen.insert(name) && let Some(inner) = registry.get(name) {
                    queue.push_back(inner);
                }
            }
        }
    }
    rows
}

pub async fn sync_tool_rights(database: &Database, registry: &Registry) -> Result<usize, Error> {
    let names: Vec<_> = registry.tools().iter().map(|tool| tool.name).collect();
    let rows = tool_rights(registry);
    database.system(|db| async move {
        db.execute("DELETE FROM tool_rights WHERE tool = ANY ($1::text[])", &[Param::array(&names)]).await?;
        let count = rows.len();
        db.execute(
            "INSERT INTO tool_rights (tool, module, action, own, also)
             SELECT r.tool, r.module, r.action, r.own, r.also FROM jsonb_to_recordset($1::jsonb) AS r(tool text, module text, action text, own boolean, also text)
             ON CONFLICT DO NOTHING",
            &[Param::json(&Value::Array(rows))],
        ).await?;
        Ok(count)
    }).await
}
