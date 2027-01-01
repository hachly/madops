// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::z::{self, Schema};

pub fn id() -> Schema {
    z::uuid()
}

pub fn instant() -> Schema {
    z::bounded_offset_instant()
}

pub const ITEM_KINDS: [&str; 17] = [
    "pipeline",
    "workflow",
    "calendar",
    "role",
    "custom-value",
    "setting",
    "email-template",
    "snippet",
    "form",
    "live-ai-agent",
    "dashboard",
    "project-template",
    "ai-skill",
    "campaign-template",
    "document-template",
    "help-article",
    "site",
];

pub fn item_kind() -> Schema {
    z::enumeration(&ITEM_KINDS)
}

pub fn binding() -> Schema {
    z::object([
        ("name", z::string()),
        ("kind", z::enumeration(&["user", "phone-number", "payment-account", "channel-account", "calendar-connection", "sending-domain", "custom-value"])),
        ("value", z::string().nullable()),
    ])
}

pub fn copy() -> Schema {
    z::object([
        ("subAccountId", id()),
        ("objectId", id()),
        ("version", z::number().int().min(1)),
        ("state", z::enumeration(&["following", "overridden"])),
        ("readOnly", z::boolean()),
        ("enabled", z::boolean()),
        ("switchedOff", z::boolean()),
        ("whyOff", z::string().nullable()),
        ("bindings", z::array(binding())),
    ])
}

pub fn saved() -> Schema {
    z::object([("userId", id().nullable()), ("userName", z::string().nullable()), ("subAccountId", id()), ("subAccountName", z::string().nullable())])
}

pub fn shared_item() -> Schema {
    z::object([
        ("id", id()),
        ("kind", item_kind()),
        ("name", z::string()),
        ("version", z::number().int().min(1)),
        ("definition", z::unknown()),
        ("locked", z::boolean()),
        ("saved", saved().nullable()),
        ("copies", z::array(copy())),
    ])
}

pub fn link_result() -> Schema {
    z::object([
        ("subAccountId", id()),
        ("ok", z::boolean()),
        ("copy", copy().nullable()),
        ("clash", z::object([("id", id()), ("name", z::string())]).nullable()),
        ("error", z::object([("code", z::string()), ("message", z::string())]).nullable()),
    ])
}

pub fn change() -> Schema {
    z::object([("path", z::string()), ("description", z::string())])
}

pub fn push_result() -> Schema {
    z::object([
        ("subAccountId", id()),
        ("status", z::enumeration(&["pending", "updated", "skipped", "failed", "rolled-back"])),
        ("reason", z::string().nullable()),
    ])
}

pub fn push() -> Schema {
    z::object([
        ("id", id()),
        ("itemId", id()),
        ("version", z::number().int()),
        ("status", z::enumeration(&["running", "paused", "finished", "rolled-back"])),
        ("stageSize", z::number().int().min(1)),
        ("results", z::array(push_result())),
        ("entryId", id().nullable()),
        ("startedAt", instant()),
    ])
}

pub fn push_preview() -> Schema {
    z::object([("update", z::array(id())), ("skipped", z::array(z::object([("subAccountId", id()), ("reason", z::string())])))])
}
