// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::record::schemas::json_param;
use madops_base::z::{self, Schema};
use serde_json::Value;

pub const SNAPSHOT_KINDS: [&str; 31] = [
    "pipeline",
    "workflow",
    "calendar",
    "form",
    "site",
    "email-template",
    "custom-field",
    "custom-object",
    "custom-value",
    "role",
    "live-ai-agent",
    "snippet",
    "tag",
    "setting",
    "campaign-template",
    "course",
    "dashboard",
    "project-template",
    "ai-skill",
    "document-template",
    "invoice-template",
    "ad-template",
    "knowledge-base",
    "help-article",
    "review-widget",
    "calendar-group",
    "trigger-link",
    "product",
    "membership-offer",
    "chat-widget",
    "review-settings",
];

pub fn id() -> Schema {
    z::uuid()
}

pub fn instant() -> Schema {
    z::bounded_offset_instant()
}

pub fn money() -> Schema {
    z::object([("amountMicros", z::number().int()), ("currency", z::string().length(3))])
}

pub fn item_kind() -> Schema {
    z::enumeration(&SNAPSHOT_KINDS)
}

pub fn binding_kind() -> Schema {
    z::enumeration(&["phone-number", "payment-account", "user", "channel-account", "calendar-connection", "sending-domain"])
}

pub fn snapshot_item() -> Schema {
    z::object([("kind", item_kind()), ("sourceId", id()), ("name", z::string()), ("neededBy", z::array(z::string()))])
}

pub fn snapshot_version() -> Schema {
    z::object([
        ("version", z::number().int().min(1)),
        ("createdAt", instant()),
        ("fromSubAccountId", id().nullable()),
        ("items", z::array(snapshot_item())),
        ("bindings", z::array(z::object([("kind", binding_kind()), ("name", z::string()), ("neededBy", z::array(z::string()))]))),
        ("counts", z::record(z::string(), z::number().int())),
    ])
}

pub fn snapshot() -> Schema {
    z::object([
        ("id", id()),
        ("name", z::string()),
        ("latestVersion", z::number().int().min(1)),
        ("versions", z::array(snapshot_version())),
        ("source", z::object([("kind", z::enumeration(&["own", "shared", "purchased", "starter"])), ("name", z::string().nullable())])),
        ("protected", z::boolean()),
        ("deletedAt", instant().nullable()),
    ])
}

pub fn choice() -> Schema {
    z::union(vec![z::object([("kind", z::string()), ("id", id())]), z::object([("kind", z::string()), ("all", z::literal(true))])])
}

pub fn clash() -> Schema {
    z::object([("kind", item_kind()), ("name", z::string()), ("existingId", id()), ("editedLocally", z::boolean())])
}

pub fn copied() -> Schema {
    z::object([("kind", item_kind()), ("sourceId", id()), ("newId", id()), ("name", z::string()), ("enabled", z::boolean()), ("canSwitchOn", z::boolean().optional().describe("The new item, or the new version of one that is live there, was not live there after the copy: publish it in that Sub-account."))])
}

pub fn job_result() -> Schema {
    z::object([
        ("subAccountId", id()),
        ("status", z::enumeration(&["pending", "done", "failed", "skipped"])),
        ("copied", z::array(copied())),
        ("kept", z::array(z::object([("kind", item_kind()), ("name", z::string())]))),
        ("error", z::string().nullable()),
        ("warnings", z::array(z::string()).default(Value::Array(Vec::new()))),
    ])
}

pub fn job() -> Schema {
    z::object([
        ("jobId", id()),
        ("kind", z::enumeration(&["apply", "update"])),
        ("snapshotId", id().nullable()),
        ("starterId", z::string().nullable()),
        ("version", z::number().int().nullable()),
        ("status", z::enumeration(&["running", "paused", "finished", "failed"])),
        ("attempt", z::number().int().min(1)),
        ("results", z::array(job_result())),
        ("entryId", id().nullable()),
        ("at", instant()),
    ])
}

pub fn skip_item() -> Schema {
    z::union(vec![z::object([("kind", item_kind()), ("sourceId", id())]), z::object([("kind", item_kind()), ("all", z::literal(true))])])
}

pub(crate) fn as_list(value: Option<Value>) -> Option<Value> {
    match value {
        None => None,
        Some(Value::Array(items)) => Some(Value::Array(items)),
        Some(other) => Some(Value::Array(vec![other])),
    }
}

pub fn skip() -> Schema {
    z::preprocess(|value, _| as_list(value), z::array(json_param(skip_item())))
        .optional()
        .describe("Items of the version to leave out: { kind, sourceId } for one (sourceIds from the preview's kinds), or { kind, all: true } for a whole kind. An item that a kept item refers to can only be left out where the Sub-account already has it from this Snapshot; elsewhere the call is refused naming both, so keep it or leave out what needs it too.")
}

pub fn source_kinds() -> Schema {
    z::array(z::object([("kind", item_kind()), ("items", z::array(z::object([("sourceId", id()), ("name", z::string()), ("needs", z::array(id()))])))]))
}

pub fn replace() -> Schema {
    z::array(z::object([("subAccountId", id()), ("kind", item_kind()), ("name", z::string())])).optional()
}

pub fn share_link() -> Schema {
    z::object([
        ("id", id()),
        ("snapshotId", id()),
        ("version", z::number().int().nullable()),
        ("url", z::url()),
        ("token", z::string()),
        ("expiresAt", instant().nullable()),
        ("protected", z::boolean()),
        ("price", money().nullable()),
        ("status", z::enumeration(&["active", "revoked", "expired"])),
    ])
}

pub fn starter() -> Schema {
    z::object([("id", z::string()), ("name", z::string()), ("businessType", z::string()), ("healthcare", z::boolean())])
}
