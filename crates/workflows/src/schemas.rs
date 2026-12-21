// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::LazyLock;

use madops_base::kit::tool_name;
use madops_base::record::schemas::{FILTER, ID, PRINCIPAL_REF, RECORD_KIND, list_param};
use madops_base::shared::is_named_time_zone;
use madops_base::z::{self, PathItem, RefineParams, Schema};
use serde_json::{Value, json};

pub const FORMAT: i64 = 1;
pub const FORMATS_READ: [i64; 1] = [1];

pub fn id() -> Schema {
    ID.clone()
}
pub fn filter() -> Schema {
    FILTER.clone()
}
pub fn principal_ref() -> Schema {
    PRINCIPAL_REF.clone()
}
pub fn record_kind() -> Schema {
    RECORD_KIND.clone()
}

pub fn instant() -> Schema {
    z::bounded_instant()
}
pub fn local_date() -> Schema {
    z::bounded_local_date()
}
pub fn local_time() -> Schema {
    z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", None)
}
pub fn weekday() -> Schema {
    z::enumeration(&["mon", "tue", "wed", "thu", "fri", "sat", "sun"])
}
pub fn currency() -> Schema {
    z::string().regex("^[A-Z]{3}$", None)
}
pub fn money() -> Schema {
    z::object([("amountMicros", z::number().int()), ("currency", currency())])
}
pub fn time_zone() -> Schema {
    z::string().refine(|v| v.as_str().is_some_and(is_named_time_zone), "a named IANA time zone, such as Europe/London")
}
pub const CHANNEL_KINDS: [&str; 11] = ["sms", "mms", "email", "call", "whatsapp", "facebook", "instagram", "telegram", "tiktok", "live-chat", "social-comment"];
pub fn channel_kind() -> Schema {
    z::union(vec![z::enumeration(&CHANNEL_KINDS), z::string().regex("^provider:[0-9a-f-]{36}$", None)])
}
pub const PURPOSE_PATTERN: &str = "^informational:[a-z0-9-]+$";
pub fn is_purpose_text(text: &str) -> bool {
    text.strip_prefix("informational:").is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'))
}
pub fn purpose() -> Schema {
    z::union(vec![z::literal("marketing"), z::string().regex(PURPOSE_PATTERN, None)])
}
pub fn page_input() -> Schema {
    z::object([("cursor", z::string().optional()), ("limit", z::coerce_number().int().min(1).max(200).optional())])
}
pub fn item_result() -> Schema {
    z::object([("id", id()), ("ok", z::boolean()), ("error", z::object([("code", z::string()), ("message", z::string())]).nullable())])
}
pub fn record_ref() -> Schema {
    z::object([("kind", record_kind()), ("id", id())])
}

pub fn key() -> Schema {
    z::string().regex("^[A-Za-z0-9_-]{1,64}$", None)
}

pub fn trigger() -> Schema {
    z::object([
        ("id", key()),
        ("name", z::string().trim().max(100).optional()),
        ("kind", z::string().min(1)),
        ("options", z::record(z::string(), z::unknown()).default(json!({}))),
        ("filter", filter().nullable().default(Value::Null)),
        ("start", key().nullable()),
    ])
}

fn base() -> Vec<(&'static str, Schema)> {
    vec![("id", key()), ("name", z::string().optional()), ("disabled", z::boolean().default(false)), ("next", key().nullable().optional())]
}

fn step(kind: &'static str, fields: Vec<(&'static str, Schema)>) -> Schema {
    let mut all = base();
    all.push(("kind", z::literal(kind)));
    all.extend(fields);
    z::loose_object(all)
}

pub fn branch() -> Schema {
    z::loose_object([("id", key()), ("name", z::string().optional()), ("next", key().nullable().optional())])
}

fn branches(extra: Vec<(&'static str, Schema)>) -> Schema {
    z::array(branch().extend(extra)).min(1)
}

pub fn target() -> Schema {
    z::union(vec![z::literal("record"), z::object([("linked", z::object([("labelId", id().optional()), ("kind", record_kind().optional())]))])])
}

fn turns_assignee() -> Schema {
    z::union(vec![z::literal("owner"), z::object([("userId", id())]), z::object([("turns", z::array(id()).min(1))])])
}

fn review_channel() -> Schema {
    z::enumeration(&["sms", "email", "whatsapp"])
}

fn review_request_schema(with_base: bool) -> Schema {
    let mut all = if with_base { base() } else { Vec::new() };
    all.extend([
        ("kind", z::literal("review-request")),
        ("channel", review_channel().optional()),
        ("channels", z::array(review_channel()).min(1).max(3).optional()),
        ("sourceId", id().optional()),
        ("collectorId", id().optional()),
        ("channelAccountId", id().optional()),
    ]);
    z::loose_object(all)
        .refine_with(
            |step| step.is_some_and(|s| s.get("channel").is_some() || s.get("channels").is_some()),
            RefineParams { message: Some("Choose at least one channel for the review request.".to_owned()), path: vec![PathItem::Key("channels".to_owned())], abort: false, params: None },
        )
        .meta(json!({ "allOf": [{ "anyOf": [{ "required": ["channels"] }, { "required": ["channel"] }] }] }))
}

fn wait_within() -> Schema {
    z::object([("amount", z::number().int().positive()), ("unit", z::enumeration(&["minutes", "hours", "days"]))])
}

fn step_schemas() -> Vec<Schema> {
    vec![
        step(
            "send",
            vec![
                ("channel", channel_kind()),
                ("channelAccountId", id().optional()),
                ("from", z::string().optional()),
                ("fromName", z::string().optional()),
                ("to", target().optional()),
                ("address", z::string().optional()),
                ("body", z::string().optional()),
                ("subject", z::string().optional()),
                ("emailTemplateId", id().optional()),
                ("templateId", id().optional()),
                ("variables", z::record(z::string(), z::string()).optional()),
                ("attachmentIds", z::array(id()).optional()),
                ("mediaFileIds", z::array(id()).optional()),
                ("cc", z::array(z::string()).optional()),
                ("bcc", z::array(z::string()).optional()),
                ("previewText", z::string().optional()),
            ],
        ),
        step("channel-window", vec![("channel", channel_kind()), ("channelAccountId", id().optional()), ("branches", branches(vec![]))]),
        step(
            "interactive",
            vec![
                ("channel", channel_kind()),
                ("channelAccountId", id().optional()),
                ("body", z::string().min(1)),
                ("choices", z::array(z::string().min(1)).min(1)),
                ("waitMinutes", z::number().int().positive()),
                ("branches", branches(vec![])),
            ],
        ),
        step("comment-reply", vec![("publicReply", z::string().optional()), ("privateMessage", z::string().optional())]),
        step(
            "call",
            vec![
                ("channelAccountId", id()),
                ("ringFirst", z::union(vec![z::literal("owner"), z::object([("userId", id())])])),
                ("detectVoicemail", z::boolean().default(true)),
                ("branches", branches(vec![])),
            ],
        ),
        step("ai-call", vec![("agentId", id()), ("channelAccountId", id().optional()), ("branches", branches(vec![]))]),
        step("voicemail-drop", vec![("channelAccountId", id()), ("recordingId", id())]),
        step("phone-menu", vec![("transferTo", z::object([("option", z::string())]))]),
        step(
            "notify",
            vec![
                ("to", z::array(z::union(vec![z::literal("owner"), z::literal("followers"), z::object([("userId", id())])])).min(1)),
                ("title", z::string().min(1)),
                ("body", z::string().optional()),
                ("sms", z::boolean().optional()),
            ],
        ),
        step(
            "task",
            vec![
                ("title", z::string().min(1)),
                ("description", z::string().optional()),
                ("assignee", turns_assignee()),
                (
                    "otherwise",
                    id().optional().describe("With \"assignee\": \"owner\", the User who gets the Task when the Record has no owner, as new Contacts usually have none. Without it such a Record gets no Task: the step is skipped and Needs attention says so."),
                ),
                ("dueIn", z::object([("amount", z::number().int().nonnegative()), ("unit", z::enumeration(&["minutes", "hours", "days"]))]).optional()),
            ],
        ),
        step("manual-action", vec![("action", z::enumeration(&["call", "sms"])), ("message", z::string().optional()), ("assignee", turns_assignee().optional())]),
        step("tags", vec![("action", z::enumeration(&["add", "remove"])), ("tags", z::array(z::string()).min(1)), ("target", target().optional())]),
        step("copy-contact", vec![("toSubAccountId", id())]),
        step(
            "update",
            vec![
                ("target", target().optional()),
                (
                    "changes",
                    z::array(z::object([
                        ("field", z::string().min(1)),
                        ("op", z::enumeration(&["set", "clear", "add", "copy"])),
                        ("value", z::unknown().optional()),
                        ("from", z::string().optional()),
                    ]))
                    .min(1),
                ),
            ],
        ),
        step(
            "find-create",
            vec![
                ("recordKind", record_kind()),
                ("by", z::object([("field", z::string()), ("value", z::string())])),
                ("create", z::record(z::string(), z::unknown()).optional()),
                ("link", z::object([("labelId", id())]).optional()),
                ("branches", branches(vec![]).optional()),
            ],
        ),
        step(
            "assign",
            vec![
                ("action", z::enumeration(&["owner", "clear-owner", "add-followers", "remove-followers"])),
                ("userIds", z::array(id()).optional()),
                ("turns", z::boolean().default(false)),
                ("keepExisting", z::boolean().default(false)),
            ],
        ),
        step("note", vec![("body", z::string().min(1)), ("target", target().optional())]),
        step("delete", vec![("target", target().optional())]),
        step(
            "opportunity",
            vec![
                ("pipelineId", id()),
                ("stageId", id().optional()),
                ("status", z::enumeration(&["open", "won", "lost", "abandoned"]).optional()),
                ("value", z::object([("amountMicros", z::number().int()), ("currency", currency().optional())]).optional()),
                ("ownerId", id().optional()),
                ("opportunityName", z::string().optional()),
                ("source", z::string().optional()),
                ("allowSeveral", z::boolean().default(false)),
                ("action", z::enumeration(&["upsert", "remove"]).optional()),
            ],
        ),
        step(
            "book-appointment",
            vec![
                ("calendarId", id()),
                ("when", z::enumeration(&["next-open", "given"]).default("next-open")),
                ("start", z::string().trim().min(1).optional()),
                ("status", z::string().trim().min(1).optional()),
            ],
        ),
        step(
            "appointment-status",
            vec![("appointment", z::enumeration(&["trigger", "next"]).default("trigger")), ("calendarId", id().optional()), ("status", z::string().trim().min(1))],
        ),
        review_request_schema(true),
        step(
            "invoice",
            vec![
                ("document", z::enumeration(&["invoice", "estimate", "recurring-invoice"])),
                ("items", z::array(z::object([("productId", id().optional()), ("name", z::string()), ("unitPrice", money()), ("quantity", z::number().int().positive())])).min(1)),
                ("dueInDays", z::number().int().nonnegative().optional()),
                ("channels", z::array(z::enumeration(&["email", "sms"])).min(1)),
            ],
        ),
        step(
            "charge",
            vec![
                ("amount", z::union(vec![money(), z::object([("field", z::string()), ("currency", z::string())])])),
                ("description", z::string().optional()),
                ("branches", branches(vec![])),
            ],
        ),
        step("offer-access", vec![("action", z::enumeration(&["grant", "revoke"])), ("offerId", id())]),
        step("badge", vec![("action", z::enumeration(&["award", "revoke"])), ("badgeId", id())]),
        step("channel-access", vec![("action", z::enumeration(&["grant", "revoke"])), ("channelId", id())]),
        step(
            "affiliate",
            vec![
                ("action", z::enumeration(&["add", "update", "remove", "refer", "record-sale"])),
                ("campaignId", id()),
                ("amount", money().optional()),
                ("affiliateId", z::string().min(1).optional()),
                ("status", z::enumeration(&["active", "paused"]).optional()),
                ("coupon", z::string().min(1).optional()),
                ("payoutEmail", z::string().min(1).optional()),
            ],
        ),
        step(
            "webhook",
            vec![
                ("method", z::enumeration(&["GET", "POST", "PUT", "PATCH", "DELETE"])),
                ("url", z::string().url()),
                ("headers", z::record(z::string(), z::string()).default(json!({}))),
                ("body", z::unknown().optional()),
                ("credentialId", id().optional()),
                ("safeToRepeat", z::boolean().default(false)),
                ("branches", branches(vec![]).optional()),
            ],
        ),
        step(
            "workflow",
            vec![("action", z::enumeration(&["add", "remove", "remove-from-all-others"])), ("workflowIds", z::array(id()).optional()), ("target", target().optional())],
        ),
        step(
            "approval",
            vec![
                ("approverIds", z::array(id()).min(1)),
                ("subject", z::string().min(1)),
                ("waitHours", z::number().positive()),
                ("about", z::enumeration(&["run", "post"]).optional()),
                ("branches", branches(vec![])),
            ],
        ),
        step("tool", vec![("tool", tool_name(Some(z::string().min(1)))), ("input", z::record(z::string(), z::unknown()).default(json!({})))]),
        step("app-action", vec![("appId", id()), ("action", z::string()), ("fields", z::record(z::string(), z::unknown()).default(json!({})))]),
        step(
            "wait",
            vec![
                ("for", z::object([("amount", z::number().int()), ("unit", z::enumeration(&["seconds", "minutes", "hours", "days"]))]).optional()),
                (
                    "until",
                    z::object([
                        ("at", instant().optional()),
                        ("weekday", weekday().optional()),
                        ("time", local_time().optional()),
                        ("field", z::object([("name", z::string()), ("offsetDays", z::number().int())]).optional()),
                        ("appointment", z::object([("offsetMinutes", z::number().int())]).optional()),
                        (
                            "recurring",
                            z::object([
                                ("every", z::enumeration(&["day", "week", "month"])),
                                ("days", z::array(weekday()).min(1).optional()),
                                ("dayOfMonth", z::number().int().min(1).max(31).optional()),
                                ("time", local_time()),
                                ("closes", local_time().optional()),
                            ])
                            .optional(),
                        ),
                    ])
                    .optional(),
                ),
                (
                    "event",
                    z::object([
                        ("kind", z::enumeration(&["reply", "email-open", "task-completed", "appointment-booked", "user-reply", "link-click"])),
                        ("within", wait_within()),
                        ("linkId", id().optional()),
                    ])
                    .optional(),
                ),
                ("advanceWindow", z::object([("days", z::array(weekday()).min(1).optional()), ("opens", local_time()), ("closes", local_time())]).optional()),
                ("conditions", z::object([("filter", filter()), ("within", wait_within().optional())]).optional()),
                ("branches", branches(vec![]).optional()),
            ],
        ),
        step("if-else", vec![("branches", branches(vec![("condition", filter().optional())]))]),
        step("goto", vec![("target", key())]),
        step("split", vec![("branches", branches(vec![("percent", z::number().int().min(0).max(100))]))]),
        step(
            "ab-test",
            vec![
                ("goal", z::object([("event", z::enumeration(&["reply", "click", "booking"])), ("withinDays", z::number().int().positive())])),
                ("autoEnd", z::boolean().default(false)),
                ("branches", branches(vec![("percent", z::number().int().min(0).max(100))])),
            ],
        ),
        step("router", vec![("value", z::string().min(1)), ("branches", branches(vec![("values", z::array(z::string()).optional())]))]),
        step("loop", vec![("over", z::string().optional()), ("times", z::number().int().positive().optional()), ("body", key())]),
        step(
            "goal",
            vec![
                ("condition", z::object([("tag", z::string().optional()), ("event", z::enumeration(&["booking", "click", "reply"]).optional())])),
                ("whenUnmet", z::enumeration(&["wait", "continue", "end"])),
            ],
        ),
        step(
            "formatter",
            vec![
                ("op", z::string().min(1)),
                ("inputs", z::array(z::string()).min(1)),
                ("options", z::record(z::string(), z::unknown()).default(json!({}))),
                ("output", z::string().min(1)),
                ("writeTo", z::string().optional()),
            ],
        ),
        step(
            "code",
            vec![
                ("language", z::literal("javascript")),
                ("source", z::string().min(1)),
                ("inputs", z::record(z::string(), z::string()).default(json!({}))),
                ("allowHosts", z::array(z::string()).default(json!([]))),
                ("secrets", z::record(z::string(), id()).default(json!({}))),
                ("branches", branches(vec![]).optional()),
            ],
        ),
        step(
            "ai",
            vec![
                ("task", z::enumeration(&["summarise", "translate", "classify", "extract", "decide", "write", "agent", "media"])),
                ("model", z::string().optional()),
                ("prompt", z::string().optional()),
                ("source", z::string().optional()),
                ("memory", z::boolean().default(false)),
                (
                    "fields",
                    z::array(z::object([("name", z::string()), ("type", z::enumeration(&["text", "number", "date", "money"])), ("writeTo", z::string().optional())])).optional(),
                ),
                (
                    "agent",
                    z::object([
                        ("liveAgentId", id().optional()),
                        ("tools", z::array(z::string()).default(json!([]))),
                        ("mcpServerIds", z::array(id()).default(json!([]))),
                        ("webSearch", z::boolean().default(false)),
                        ("skillIds", z::array(id()).default(json!([]))),
                        ("maxToolCalls", z::number().int().positive().default(20)),
                    ])
                    .optional(),
                ),
                ("media", z::object([("mode", z::enumeration(&["image", "video", "describe"])), ("seconds", z::number().int().positive().optional())]).optional()),
                ("writeTo", z::string().optional()),
                ("spendingCap", money().refine(|m| m.get("amountMicros").and_then(Value::as_f64).is_some_and(|n| n >= 0.0), "A spending cap is zero or more.").optional()),
                ("branches", branches(vec![]).optional()),
            ],
        ),
        step(
            "find-opportunity",
            vec![
                ("pipelineId", id().optional()),
                ("stageId", id().optional()),
                ("status", z::enumeration(&["any", "open", "won", "lost", "abandoned"])),
                ("branches", branches(vec![]).optional()),
            ],
        ),
        step("conversation", vec![("action", z::enumeration(&["mark-read", "mark-unread", "close", "reopen", "star", "unstar"]))]),
        step(
            "log-call",
            vec![
                ("direction", z::enumeration(&["outbound", "inbound"])),
                ("number", z::string().optional()),
                ("at", z::string().optional()),
                ("durationSeconds", z::union(vec![z::number().int().nonnegative(), z::string()]).default(0)),
                ("outcome", z::string().optional()),
                ("note", z::string().optional()),
            ],
        ),
        step(
            "drip",
            vec![
                ("batchSize", z::number().int().positive().max(100_000)),
                ("every", z::object([("amount", z::number().int().positive()), ("unit", z::enumeration(&["minutes", "hours", "days"]))])),
            ],
        ),
    ]
}

fn kind_of(schema: &Schema) -> String {
    schema
        .field("kind")
        .and_then(|kind| match kind.def() {
            z::Def::Literal(values) => values.first().and_then(Value::as_str).map(str::to_owned),
            _ => None,
        })
        .unwrap_or_default()
}

pub static STEP_SCHEMAS: LazyLock<Vec<Schema>> = LazyLock::new(step_schemas);

pub static STEP: LazyLock<Schema> = LazyLock::new(|| z::discriminated_union("kind", STEP_SCHEMAS.clone()));

pub static STEP_KINDS: LazyLock<Vec<String>> = LazyLock::new(|| STEP_SCHEMAS.iter().map(kind_of).collect());

pub static STEP_SCHEMA: LazyLock<BTreeMap<String, Schema>> = LazyLock::new(|| STEP_SCHEMAS.iter().map(|s| (kind_of(s), s.clone())).collect());

pub fn step_shared() -> Schema {
    z::object(base())
}

pub static STEP_OWN: LazyLock<BTreeMap<String, Schema>> = LazyLock::new(|| {
    STEP_SCHEMAS
        .iter()
        .map(|s| {
            let kind = kind_of(s);
            let own = if kind == "review-request" { review_request_schema(false) } else { s.clone().omit(&["id", "name", "disabled", "next"]) };
            (kind, own)
        })
        .collect()
});

pub fn settings_default() -> Value {
    json!({
        "reentry": false,
        "endOnReply": false,
        "timeZone": "contact",
        "senders": { "channelAccountIds": {}, "email": null, "fromName": null },
        "quietDates": [],
        "continueOnCancel": false,
        "markAsRead": false,
        "allowMultipleOpportunities": false,
    })
}

pub fn settings() -> Schema {
    z::object([
        ("reentry", z::boolean().default(false)),
        ("endOnReply", z::boolean().default(false)),
        ("timeZone", z::union(vec![z::literal("contact"), z::literal("sub-account"), time_zone()]).default("contact")),
        (
            "senders",
            z::object([
                ("channelAccountIds", z::record(z::string(), id()).default(json!({}))),
                ("email", z::string().nullable().default(Value::Null)),
                ("fromName", z::string().trim().max(200).message("A From name is at most 200 characters.").nullable().default(Value::Null)),
            ])
            .default(json!({ "channelAccountIds": {}, "email": null, "fromName": null })),
        ),
        ("quietDates", z::array(local_date()).default(json!([]))),
        ("continueOnCancel", z::boolean().default(false)),
        ("markAsRead", z::boolean().default(false)),
        ("allowMultipleOpportunities", z::boolean().default(false)),
    ])
}

pub static SETTINGS: LazyLock<Schema> = LazyLock::new(settings);

pub static DEFINITION: LazyLock<Schema> = LazyLock::new(|| {
    z::object([
        ("format", z::number().int().default(FORMAT)),
        ("triggers", z::array(trigger()).default(json!([]))),
        ("steps", z::array(STEP.clone()).default(json!([]))),
        ("settings", SETTINGS.clone().default(settings_default())),
    ])
});

pub fn definition() -> Schema {
    DEFINITION.clone()
}

pub fn definition_example() -> Value {
    json!({
        "format": 1,
        "triggers": [{ "id": "t1", "kind": "tag.added", "options": { "tag": "new-enquiry" }, "filter": null, "start": "s1" }],
        "steps": [
            { "id": "s1", "kind": "wait", "for": { "amount": 2, "unit": "days" }, "next": "s6" },
            { "id": "s6", "kind": "drip", "batchSize": 50, "every": { "amount": 1, "unit": "hours" }, "next": "s2" },
            { "id": "s2", "kind": "find-opportunity", "status": "open", "next": "s3" },
            { "id": "s3", "kind": "conversation", "action": "mark-read", "next": "s4" },
            { "id": "s4", "kind": "log-call", "direction": "outbound", "durationSeconds": 300, "note": "Called about the enquiry", "next": "s5" },
            { "id": "s5", "kind": "tags", "action": "add", "tags": ["followed-up"], "next": null },
        ],
        "settings": {},
    })
}

pub fn definition_input() -> Schema {
    z::loose_object([
        ("format", z::number().int().optional()),
        ("triggers", z::array(z::record(z::string(), z::unknown())).optional()),
        ("steps", z::array(z::record(z::string(), z::unknown())).optional()),
        ("settings", z::record(z::string(), z::unknown()).optional()),
    ])
}

pub const STICKY_COLOURS: [&str; 6] = ["yellow", "blue", "green", "orange", "teal", "pink"];
pub fn sticky_colour() -> Schema {
    z::enumeration(&STICKY_COLOURS)
}

pub fn notes() -> Schema {
    z::object([
        ("workflow", z::string().nullable()),
        ("steps", z::record(z::string(), z::string())),
        ("sticky", z::array(z::object([("id", id()), ("text", z::string()), ("nearStepId", key().nullable()), ("color", sticky_colour().optional())]))),
    ])
}

pub const BINDING_KINDS: [&str; 11] = ["channel-account", "email-sender", "calendar", "user", "credential", "workflow", "payment-account", "pipeline", "form", "template", "other"];
pub fn binding() -> Schema {
    z::object([
        ("key", z::string()),
        ("kind", z::enumeration(&BINDING_KINDS)),
        ("stepId", key().nullable()),
        ("triggerId", key().nullable()),
        ("label", z::string()),
        ("value", id().nullable()),
    ])
}

pub fn workflow_status() -> Schema {
    z::enumeration(&["draft", "published", "paused", "unpublished"])
}

pub fn version_kind() -> Schema {
    z::enumeration(&["publish", "rollback", "ab-test-end", "shared-push", "undo"])
}
fn version_summary_fields() -> Vec<(&'static str, Schema)> {
    vec![
        ("number", z::number().int()),
        ("publishedAt", instant()),
        ("publishedBy", principal_ref()),
        ("onBehalfOf", id().nullable()),
        ("kind", version_kind()),
        ("copiedFrom", z::number().int().nullable()),
    ]
}
pub fn version_summary() -> Schema {
    z::object(version_summary_fields())
}

pub fn workflow() -> Schema {
    z::object([
        ("id", id()),
        ("name", z::string()),
        ("type", purpose()),
        ("subAccountId", id().nullable()),
        ("folderId", id().nullable()),
        ("folderPath", z::array(z::string())),
        ("status", workflow_status()),
        ("liveVersion", z::number().int().nullable()),
        ("hasDraftChanges", z::boolean()),
        ("revision", z::number().int()),
        ("draft", definition()),
        ("bindings", z::array(binding())),
        ("notes", notes()),
        ("lastPublished", version_summary().nullable()),
        ("inboundWebhooks", z::array(z::object([("triggerId", key()), ("url", z::string().nullable())]))),
        ("shared", z::object([("itemId", id()), ("following", z::boolean()), ("locked", z::boolean())]).nullable()),
        ("counts", z::object([("active", z::number().int()), ("finished", z::number().int())])),
        ("createdAt", instant()),
        ("deletedAt", instant().nullable()),
    ])
}

pub fn problem() -> Schema {
    z::object([("stepId", key().nullable()), ("triggerId", key().nullable()), ("path", z::string()), ("message", z::string())])
}

pub fn workflow_summary() -> Schema {
    let whole = workflow();
    let picked: Vec<(&str, Schema)> = ["id", "name", "type", "status", "folderId", "folderPath", "liveVersion", "lastPublished", "counts", "createdAt", "deletedAt"]
        .into_iter()
        .filter_map(|k| whole.field(k).map(|s| (k, s.clone())))
        .collect();
    z::object(picked)
        .extend([
            ("triggers", z::array(z::object([("id", key()), ("kind", z::string())]))),
            ("updatedAt", instant()),
            ("updatedBy", principal_ref().nullable()),
            ("deletedBy", principal_ref().nullable()),
        ])
}

pub fn version() -> Schema {
    version_summary().extend([
        ("workflowId", id()),
        ("definition", definition()),
        ("pins", z::array(z::object([("kind", z::string()), ("id", id()), ("version", z::number().int())]))),
        ("contracts", z::record(z::string(), z::number().int()).optional()),
    ])
}

pub fn folder() -> Schema {
    z::object([("id", id()), ("name", z::string()), ("parentId", id().nullable()), ("path", z::array(z::string()))])
}

pub const LOG_OUTCOMES: [&str; 11] = ["started", "done", "skipped", "waiting", "branched", "stopped", "failed", "switched-off", "ended", "paused", "resumed"];
pub fn log_outcome() -> Schema {
    z::enumeration(&LOG_OUTCOMES)
}
fn log_entry_fields() -> Vec<(&'static str, Schema)> {
    vec![
        ("stepId", key().nullable()),
        ("at", instant()),
        ("outcome", log_outcome()),
        ("branch", key().nullable()),
        ("reason", z::string().nullable()),
        ("input", z::unknown()),
        ("output", z::unknown()),
        ("messageId", id().nullable()),
        ("contract", z::number().int().nullable().optional()),
        ("visitorData", z::literal(true).optional()),
        ("printed", z::array(z::string()).optional()),
    ]
}
pub fn log_entry() -> Schema {
    z::object(log_entry_fields())
}

pub fn log_filter() -> Schema {
    z::object([
        ("workflowId", id()),
        ("enrollmentId", id().optional()),
        ("stepId", key().optional()),
        ("outcome", list_param(log_outcome()).optional()),
        ("recordId", id().optional()),
        ("from", instant().optional()),
        ("to", instant().optional()),
    ])
}

pub fn log_row() -> Schema {
    log_entry().extend([("enrollmentId", id()), ("record", record_ref().nullable()), ("recordName", z::string().nullable())])
}

pub const STARTED_BY_KINDS: [&str; 9] = ["trigger", "user", "app", "workflow", "live-ai-agent", "connected-assistant", "shared-item", "schedule", "test"];
pub fn started_by() -> Schema {
    z::object([
        ("kind", z::enumeration(&STARTED_BY_KINDS)),
        ("principal", principal_ref().nullable()),
        ("triggerId", key().nullable()),
        ("eventId", z::string().nullable()),
        ("workflowId", id().nullable()),
    ])
}

pub fn waiting_on() -> Schema {
    z::object([
        ("kind", z::enumeration(&["wait", "event", "send-window", "paused", "problem", "approval", "provider"])),
        ("until", instant().nullable()),
        ("reason", z::string()),
        ("requestId", id().nullable()),
    ])
}

pub fn enrollment_status() -> Schema {
    z::enumeration(&["active", "finished", "ended"])
}
pub fn enrollment() -> Schema {
    z::object([
        ("id", id()),
        ("workflowId", id()),
        ("workflowName", z::string()),
        ("version", z::number().int()),
        ("record", record_ref().nullable()),
        ("status", enrollment_status()),
        ("currentStepId", key().nullable()),
        ("waitingOn", waiting_on().nullable()),
        ("startedBy", started_by()),
        ("startedAt", instant()),
        ("endedAt", instant().nullable()),
        ("endReason", z::string().nullable()),
        ("endedBy", principal_ref().nullable()),
        ("test", z::boolean()),
    ])
}
pub fn enrollment_detail() -> Schema {
    enrollment().extend([("log", z::array(log_entry()))])
}
pub fn enrollment_listed() -> Schema {
    enrollment().extend([("nextRunAt", instant().nullable())])
}

pub fn message_stats() -> Schema {
    z::object([
        ("workflowId", id()),
        (
            "email",
            z::object([
                ("sent", z::number().int()),
                ("delivered", z::number().int()),
                ("opened", z::number().int().nullable()),
                ("clicked", z::number().int().nullable()),
                ("replied", z::number().int()),
                ("bounced", z::number().int()),
                ("failed", z::number().int()),
            ])
            .nullable(),
        ),
        (
            "sms",
            z::object([("sent", z::number().int()), ("delivered", z::number().int()), ("clicked", z::number().int().nullable()), ("failed", z::number().int())]).nullable(),
        ),
    ])
}

pub fn workflow_problem() -> Schema {
    z::object([
        ("id", id()),
        ("workflowId", id()),
        ("stepId", key().nullable()),
        ("message", z::string()),
        ("fix", z::string()),
        ("waiting", z::number().int()),
        ("wallet", z::boolean()),
        ("lastAt", instant().nullable()),
    ])
}

pub fn test_step_result() -> Schema {
    z::object([
        ("stepId", key()),
        ("outcome", log_outcome()),
        ("branch", key().nullable()),
        ("reason", z::string().nullable()),
        ("reads", z::unknown()),
        ("changes", z::array(z::object([("tool", z::string()), ("input", z::unknown())]))),
        ("sends", z::array(z::object([("channel", channel_kind()), ("to", z::string()), ("body", z::string())]))),
        ("output", z::unknown()),
    ])
}

pub fn test_run() -> Schema {
    z::object([
        ("id", id()),
        ("workflowId", id()),
        ("recordId", id()),
        ("real", z::boolean()),
        ("status", z::enumeration(&["running", "finished", "waiting"])),
        ("steps", z::array(test_step_result())),
    ])
}

pub fn trigger_kind() -> Schema {
    z::object([
        ("kind", z::string()),
        ("module", z::string()),
        ("description", z::string()),
        ("facts", z::array(z::object([("name", z::string()), ("type", z::string())]))),
        ("options", z::array(z::object([("name", z::string()), ("type", z::string()), ("required", z::boolean())]))),
        ("noRecord", z::boolean()),
    ])
}

pub fn trigger_listed() -> Schema {
    trigger_kind().partial_keys(&["module", "facts", "options", "noRecord"])
}

pub fn send_window() -> Schema {
    z::object([
        ("purpose", purpose()),
        ("window", z::object([("opens", local_time()), ("closes", local_time())]).nullable()),
        ("capPerDay", z::number().int().positive().nullable()),
        ("lockedByAccount", z::boolean()),
    ])
}

pub fn approval_request() -> Schema {
    z::object([
        ("id", id()),
        ("workflowId", id()),
        ("enrollmentId", id()),
        ("status", z::enumeration(&["waiting", "approved", "rejected", "expired"])),
        ("approverIds", z::array(id())),
        ("subject", z::string()),
        ("decidedBy", principal_ref().nullable()),
        ("comment", z::string().nullable()),
    ])
}

pub const SIGNATURE_HEADER: &str = "x-mados-signature";

pub fn use_schema() -> Schema {
    z::object([("workflowId", id()), ("workflowName", z::string()), ("stepId", key().nullable()), ("triggerId", key().nullable())])
}
pub const USE_KINDS: [&str; 12] = ["tag", "form", "calendar", "template", "field", "smart-list", "workflow", "channel-account", "connection", "custom-value", "pipeline", "record-kind"];
pub fn use_kind() -> Schema {
    z::enumeration(&USE_KINDS)
}
