// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::runtime::contracts::{Shipped, StepContracts};
use serde_json::Value;

use crate::definition::steps_of;

pub type Contracts = serde_json::Map<String, Value>;

pub fn contracts_for(definition: &Value, shipped: &dyn StepContracts) -> Contracts {
    let mut out = Contracts::new();
    for step in steps_of(definition) {
        let kind = step.get("kind").and_then(Value::as_str).unwrap_or("").to_owned();
        if !out.get(&kind).is_some_and(|v| !v.is_null()) {
            out.insert(kind.clone(), Value::from(shipped.newest(&kind)));
        }
    }
    out
}

pub fn recorded_contracts(recorded: &Value, definition: &Value) -> Contracts {
    if let Value::Object(map) = recorded {
        return map.clone();
    }
    let mut out = Contracts::new();
    for step in steps_of(definition) {
        out.insert(step.get("kind").and_then(Value::as_str).unwrap_or("").to_owned(), Value::from(1));
    }
    out
}

pub async fn deploy_check(migrator: &Db, shipped: &Shipped) -> Result<(), Error> {
    let rows = migrator
        .query(
            "SELECT c.key AS kind, c.value::int AS contract, count(*)::text AS versions
       FROM workflow_versions v
       CROSS JOIN LATERAL jsonb_each_text(coalesce(v.contracts,
         (SELECT jsonb_object_agg(s->>'kind', 1) FROM jsonb_array_elements(coalesce(v.definition->'steps', '[]')) s))) c
      WHERE EXISTS (SELECT 1 FROM workflows w WHERE w.account_id = v.account_id AND w.id = v.workflow_id AND w.deleted_at IS NULL
                      AND w.live_version = v.number AND w.status IN ('published', 'paused'))
         OR EXISTS (SELECT 1 FROM workflow_enrollments e WHERE e.account_id = v.account_id AND e.workflow_id = v.workflow_id
                      AND e.version = v.number AND e.status = 'active')
      GROUP BY 1, 2 ORDER BY 1, 2",
            &[],
        )
        .await?;
    let missing: Vec<String> = rows
        .iter()
        .filter(|r| {
            let kind = r.string("kind");
            let contract = r.i64("contract").unwrap_or(0);
            !shipped.get(&kind).map_or(contract == 1, |s| s.handlers.contains(&contract))
        })
        .map(|m| {
            let versions = m.string("versions");
            format!(
                "{} step contract {} (recorded by {} live version{} or versions with active Enrollments)",
                m.string("kind"),
                m.i64("contract").unwrap_or(0),
                versions,
                if versions == "1" { "" } else { "s" }
            )
        })
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    Err(Error::other(format!("This deploy cannot start: its code no longer handles {}. Ship a handler for it, or wait until nothing runs on it.", missing.join(", "))))
}
