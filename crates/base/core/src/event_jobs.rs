// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base_schema as z;

pub fn event_job_input() -> z::Schema {
    z::object([
        ("eventId", z::uuid()),
        ("type", z::string().min(1)),
        ("recordKind", z::string().min(1).nullable()),
        ("recordId", z::uuid().nullable()),
        ("missed", z::boolean().optional()),
    ])
}

pub fn takes_event_ids(input: &z::Schema) -> bool {
    let keys = |schema: &z::Schema| {
        let mut names: Vec<String> = schema.shape().unwrap_or(&[]).iter().map(|(k, _)| k.clone()).collect();
        names.sort();
        names.join(",")
    };
    keys(input) == keys(&event_job_input())
}
