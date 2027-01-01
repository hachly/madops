// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::record::schemas::failed_for;
use madops_base::record::{FILTER, ID, PRINCIPAL_REF, PURPOSE, RECORD_KIND, ahead_choice, ahead_shown};
use madops_base::z::{self, Schema};
use serde_json::Value;

pub fn record_file() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("recordId", ID.clone()),
        ("name", z::string()),
        ("contentType", z::string()),
        ("size", z::number().int()),
        ("folderId", ID.clone().nullable()),
        ("fieldId", ID.clone().nullable()),
        ("deletedAt", z::bounded_instant().nullable()),
        ("erased", z::boolean().optional().describe("The person this file belonged to was erased, and the file with them.")),
    ])
}

pub fn file_folder() -> Schema {
    z::object([("id", ID.clone()), ("recordId", ID.clone()), ("name", z::string()), ("parentId", ID.clone().nullable())])
}

pub fn note() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("recordIds", z::array(ID.clone())),
        ("body", z::string()),
        ("attachments", z::array(z::object([("fileId", ID.clone()), ("name", z::string())]))),
        ("mentionIds", z::array(ID.clone())),
        ("unnotified", z::array(z::object([("userId", ID.clone()), ("reason", z::string())]))),
        ("version", z::number().int()),
        ("createdBy", PRINCIPAL_REF.clone()),
        ("deletedAt", z::bounded_instant().nullable()),
    ])
}

pub fn attachment() -> Schema {
    z::object([("name", z::string().min(1)), ("contentType", z::string().min(1)), ("contentBase64", z::string())])
}

pub const TIMELINE_TYPES: [&str; 15] =
    ["message", "call", "note", "task", "appointment", "payment", "document", "field-change", "review", "review-request", "link-click", "page-view", "opportunity", "tag", "form"];

pub fn link_label() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("name", z::string()),
        ("otherName", z::string()),
        ("fromKind", RECORD_KIND.clone()),
        ("toKind", RECORD_KIND.clone()),
        ("fromMany", z::boolean()),
        ("toMany", z::boolean()),
        ("automatic", z::boolean()),
    ])
}

pub fn link() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("fromId", ID.clone()),
        ("toId", ID.clone()),
        ("labelId", ID.clone()),
        ("primaryFor", z::array(ID.clone()).describe("The ends this link is the primary link of, each for its own side: none, one or both.")),
    ])
}

pub fn conversation_link() -> Schema {
    z::object([("id", ID.clone()), ("conversationId", ID.clone()), ("messageIds", z::array(ID.clone()).nullable()), ("recordId", ID.clone())])
}

pub fn selection() -> Schema {
    z::union(vec![z::object([("ids", z::array(ID.clone()))]), z::object([("filter", FILTER.clone())]), z::object([("smartListId", ID.clone())])])
}

pub fn bulk_action() -> Schema {
    z::discriminated_union(
        "type",
        vec![
            z::object([("type", z::literal("tags.add")), ("tags", z::array(z::string()).min(1))]),
            z::object([("type", z::literal("tags.remove")), ("tags", z::array(z::string()).min(1))]),
            z::object([("type", z::literal("update")), ("field", z::string()), ("value", z::unknown())]),
            z::object([("type", z::literal("delete")), ("appointments", ahead_choice()), ("appointmentsShown", ahead_shown())]),
            z::object([("type", z::literal("enrol")), ("workflowId", ID.clone())]),
            z::object([
                ("type", z::literal("send")),
                ("channel", z::enumeration(&["sms", "email"])),
                ("body", z::string()),
                ("subject", z::string().optional()),
                ("channelAccountId", ID.clone().optional()),
                ("from", z::string().optional()),
                ("fromName", z::string().trim().min(1).max(200).optional()),
                ("replyTo", z::string().max(320).optional()),
                ("emailTemplateId", ID.clone().optional()),
                ("emailTemplateVersion", z::number().int().positive().optional()),
                ("previewText", z::string().max(500).optional()),
                (
                    "variables",
                    z::record(
                        z::string()
                            .regex(
                                r"^[A-Za-z][A-Za-z0-9_]*(\.[A-Za-z0-9_]+)*$",
                                Some("A merge value is named like rss.title: letters, digits and underscores, parts joined by dots."),
                            )
                            .max(100),
                        z::string().max(200_000),
                    )
                    .refine(|values: &Value| values.as_object().is_none_or(|m| m.len() <= 50), "At most 50 merge values.")
                    .optional(),
                ),
                ("purpose", PURPOSE.clone().optional()),
            ]),
            z::object([
                ("type", z::literal("review-request")),
                ("channel", z::enumeration(&["sms", "email", "whatsapp"]).optional()),
                ("message", z::string().trim().min(1).max(1_600).optional()),
                ("override", z::boolean().optional()),
            ]),
        ],
    )
}

pub fn bulk_job() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("kind", RECORD_KIND.clone()),
        ("action", z::object([("type", z::string())]).loose()),
        ("status", z::enumeration(&["scheduled", "queued", "running", "waiting", "finished", "cancelled"])),
        ("total", z::number().int()),
        ("done", z::number().int()),
        ("skipped", z::number().int()),
        ("failed", z::number().int()),
        ("notStarted", z::number().int()),
        ("progress", z::number()),
        ("createdBy", PRINCIPAL_REF.clone()),
        ("startAt", z::bounded_instant().nullable().optional()),
        ("batch", z::object([("size", z::number().int()), ("everyMinutes", z::number().int())]).nullable().optional()),
        ("createdAt", z::bounded_instant().optional()),
        ("finishedAt", z::bounded_instant().nullable().optional()),
        ("waitingFor", z::object([("kind", z::enumeration(&["schedule", "batch", "wallet", "cap", "approval", "paused", "ended"]).describe("ended: it stopped before the end, and detail says why.")), ("detail", z::string())]).nullable().optional()),
        ("reasons", failed_for().optional()),
        ("replied", z::number().int().optional()),
        ("underWay", z::number().int().optional().describe("How many of a send's done messages are still to go out.")),
        ("source", z::object([("module", z::string()), ("id", ID.clone())]).nullable().optional()),
    ])
}

pub fn bulk_result() -> Schema {
    z::object([("recordId", ID.clone()), ("outcome", z::enumeration(&["done", "skipped", "failed", "not-started", "conflict"])), ("reason", z::string().nullable())])
}

pub fn activity_entry() -> Schema {
    z::object([
        ("id", z::guid()),
        ("at", z::bounded_instant()),
        ("action", z::string()),
        ("actionClass", z::enumeration(&["reversible", "compensatable", "irreversible"])),
        ("principal", PRINCIPAL_REF.clone()),
        ("onBehalfOf", z::string().nullable()),
        ("undoOf", z::guid().nullable()),
        ("subAccountId", z::guid().nullable().optional()),
        ("lines", z::array(z::object([("recordKind", z::string()), ("recordId", z::guid()), ("recordName", z::string().optional()), ("before", z::unknown()), ("after", z::unknown())]))),
    ])
}
