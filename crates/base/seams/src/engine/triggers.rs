// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base_core::tenant::{Principal, PrincipalKind};
use madops_base_schema as z;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const ENGINE_WAKE: &str = "engine";
pub const DISPATCHER_WAKE: &str = "dispatcher";

pub static TRIGGERS: LazyLock<Principal> = LazyLock::new(|| Principal::new(PrincipalKind::System, "triggers"));
pub static DUE_EVENTS: LazyLock<Principal> = LazyLock::new(|| Principal::new(PrincipalKind::System, "due-events"));
pub static EVENTS: LazyLock<Principal> = LazyLock::new(|| Principal::new(PrincipalKind::System, "events"));

pub const STEP_TRIES: i64 = 20;
pub fn backoff(attempts: i64, hint: Option<f64>) -> f64 {
    hint.unwrap_or_default().max(2f64.powi(attempts.clamp(1, 9) as i32).min(300.))
}
pub const RECORDS_CHANGED: &str = "records.changed";
pub const HOOK_EVENT: &str = "workflows.inbound-webhook.received";
pub const HOOK_TOOL: &str = "workflows.inbound-webhooks.enrol";
pub const IMPORT_EVENTS: [&str; 2] = ["platform.import.started", "platform.import.continued"];
pub const IMPORT_TOOL: &str = "imports.run";
pub const TRIGGER_TOOL: &str = "workflows.triggers.fire";
pub const DEFAULT_SEND_TIMEOUT_MS: i64 = 15_000;

pub fn due_event() -> z::Schema {
    z::object([
        ("eventId", z::uuid()),
        ("type", z::string().min(1)),
        ("recordKind", z::string().nullable()),
        ("recordId", z::uuid().nullable()),
        ("data", z::record(z::string(), z::unknown())),
        ("activityId", z::uuid().nullable()),
        ("occurredAt", z::string()),
        ("missed", z::boolean().optional()),
    ])
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DueEvent {
    pub event_id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub record_kind: Option<String>,
    pub record_id: Option<String>,
    pub data: Map<String, Value>,
    pub activity_id: Option<String>,
    pub occurred_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missed: Option<bool>,
}
