// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::record::schemas::{ID, RECORD_KIND};
use madops_base::shared::EMAIL_VERDICTS;
use madops_base::shared::wall_clock::known_time_zone;
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

pub fn id() -> Schema {
    ID.clone()
}

pub fn instant() -> Schema {
    z::bounded_instant()
}

pub fn hex_color() -> Schema {
    z::string().regex(
        "^#[0-9a-fA-F]{6}$",
        Some("a colour as #rrggbb, such as #2563eb"),
    )
}

pub fn local_date() -> Schema {
    z::bounded_local_date()
}

pub const CHANNEL_KINDS: [&str; 11] = [
    "sms",
    "mms",
    "email",
    "call",
    "whatsapp",
    "facebook",
    "instagram",
    "telegram",
    "tiktok",
    "live-chat",
    "social-comment",
];

pub fn channel_kind() -> Schema {
    z::union(vec![
        z::enumeration(&CHANNEL_KINDS),
        z::string()
            .length(45)
            .regex("^provider:[0-9a-f-]{36}$", None),
    ])
}

pub fn entry_channel() -> Schema {
    z::union(vec![channel_kind(), z::literal(json!("feedback"))])
}

pub fn draft_addresses() -> Schema {
    let line = || z::string().max(20_000.0).nullable();
    z::object([("channel", entry_channel()), ("to", line()), ("cc", line()), ("bcc", line()), ("from", line()), ("subject", line())])
        .describe("Where a draft goes, as its writer left it; null for what nobody chose. cc and bcc hold several addresses with commas between.")
}

pub fn purpose() -> Schema {
    z::union(vec![
        z::literal(json!("marketing")),
        z::string().regex("^informational:[a-z0-9-]+$", None),
    ])
}

pub fn money() -> Schema {
    z::object([
        ("amountMicros", z::number().int()),
        ("currency", z::string().regex("^[A-Z]{3}$", None)),
    ])
}

pub fn page_input() -> Schema {
    z::object([
        ("cursor", z::string().optional()),
        (
            "limit",
            z::coerce_number().int().min(1.0).max(200.0).optional(),
        ),
    ])
}

fn local_time() -> Schema {
    z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", None)
}

pub fn weekday() -> Schema {
    z::enumeration(&["mon", "tue", "wed", "thu", "fri", "sat", "sun"])
}

fn open_window() -> Schema {
    z::object([
        ("opens", local_time()),
        (
            "closes",
            z::union(vec![local_time(), z::literal(json!("24:00"))]),
        ),
    ])
}

pub fn business_hours(time_zone: Schema) -> Schema {
    z::object([
        ("timeZone", time_zone),
        (
            "weekly",
            z::array(z::object([
                ("day", weekday()),
                ("windows", z::array(open_window()).min(1.0)),
            ])),
        ),
        (
            "exceptions",
            z::array(z::object([
                ("date", local_date()),
                ("windows", z::array(open_window())),
            ]))
            .default(json!([])),
        ),
    ])
}

pub fn record_ref() -> Schema {
    z::object([("kind", RECORD_KIND.clone()), ("id", id())])
}

pub fn channel_account_status() -> Schema {
    z::enumeration(&["healthy", "failing", "revoked", "disconnected"])
}

pub fn whatsapp_standing() -> Schema {
    z::object([
        (
            "nameStatus",
            z::enumeration(&[
                "approved",
                "available-without-review",
                "pending-review",
                "declined",
                "expired",
                "none",
            ])
            .nullable(),
        ),
        ("nameRejection", z::string().nullable()),
        (
            "businessVerification",
            z::enumeration(&[
                "verified",
                "pending",
                "not-verified",
                "rejected",
                "expired",
                "revoked",
                "ineligible",
                "failed",
            ])
            .nullable(),
        ),
        ("checkedAt", instant().nullable()),
        ("pinSet", z::boolean().describe("The number was registered with a two-step PIN of ours: channel-accounts.pin.get reads it.")),
    ])
}

fn channel_account_fields() -> Vec<(&'static str, Schema)> {
    vec![
        ("id", id()),
        ("channel", channel_kind()),
        ("name", z::string()),
        ("address", z::string().nullable()),
        ("status", channel_account_status()),
        (
            "connection",
            z::enumeration(&["connected", "needs-reconnecting", "disconnected"]).describe(
                "The status in plain words, and the next step: connected (disconnect it if no longer wanted); needs-reconnecting, as the provider cut it off or a check failed (reconnect it with channel-accounts.connect through its sign-in, or remove it with channel-accounts.disconnect); disconnected, as a person chose (connecting it again brings back the same account).",
            ),
        ),
        ("statusReason", z::string().nullable()),
        ("abilities", z::array(z::string())),
        ("displayName", z::string().nullable()),
        (
            "quality",
            z::object([
                ("rating", z::enumeration(&["high", "medium", "low"])),
                ("messagingLimit", z::number().int().nullable()),
                ("changedAt", instant().nullable()),
            ])
            .nullable(),
        ),
        ("standing", whatsapp_standing().nullable()),
        ("connectedAt", instant()),
        ("disconnectedAt", instant().nullable()),
        ("refusedSendAt", instant().nullable()),
    ]
}

pub fn channel_account() -> Schema {
    z::object(channel_account_fields())
}

pub fn agent_mode() -> Schema {
    z::enumeration(&["off", "always", "outside-hours"])
}

pub fn pre_chat_field() -> Schema {
    z::enumeration(&["name", "email", "phone"])
}

pub fn consent_box() -> Schema {
    z::object([
        ("wording", z::string().trim().min(1.0).max(1_000.0)),
        ("channel", z::enumeration(&["sms", "email"])),
        ("purpose", purpose()),
        ("required", z::boolean()),
        ("ticked", z::boolean()),
    ])
}

pub fn spam_action() -> Schema {
    z::enumeration(&["tag", "tag-dnd-sms", "tag-dnd-email", "tag-dnd-both"])
}

pub fn widget_settings() -> Schema {
    z::object([
        ("allowedHosts", z::array(z::string())),
        ("preChat", z::array(pre_chat_field())),
        ("greeting", z::string().nullable()),
        ("officeHours", business_hours(known_time_zone()).nullable()),
        ("awayMessage", z::string()),
        ("agentMode", agent_mode()),
        ("aiNotice", z::string().nullable()),
        ("color", z::string().nullable()),
        ("attachments", z::boolean()),
        ("rating", z::boolean()),
        ("consent", consent_box().nullable()),
        ("voiceNotes", z::boolean()),
        ("spam", z::boolean()),
        ("spamAction", spam_action()),
        ("open", z::literal(json!(false)).optional()),
    ])
}

pub fn channel_account_detail() -> Schema {
    channel_account().extend([
        ("businessApp", z::boolean()),
        (
            "waiting",
            z::object([("reason", z::string()), ("until", instant().nullable())]).nullable(),
        ),
        ("widget", widget_settings().nullable()),
    ])
}

pub fn channel_ability() -> Schema {
    z::enumeration(&[
        "text",
        "media",
        "templates",
        "buttons",
        "comments",
        "typing",
        "calls",
    ])
}

pub fn channel_info() -> Schema {
    z::object([
        ("channel", channel_kind()),
        ("name", z::string()),
        ("tier", z::enumeration(&["built-in", "app"])),
        ("available", z::boolean().describe("False while no provider for it is set up here: no account of it can be connected.")),
        ("abilities", z::array(channel_ability())),
        ("replyWindowHours", z::number().positive().nullable()),
        ("personWritesFirst", z::boolean()),
        ("unavailableIn", z::array(z::string())),
        ("rules", z::string()),
        ("connectedAccounts", z::number().int().nonnegative()),
    ])
}

pub fn linked_offer() -> Schema {
    z::object([
        ("channel", channel_kind()),
        ("name", z::string()),
        ("externalId", z::string()),
    ])
}

pub const MESSAGE_STATUSES: [&str; 11] = [
    "scheduled",
    "queued",
    "sent",
    "delivered",
    "read",
    "undelivered",
    "failed",
    "blocked",
    "cancelled",
    "received",
    "complained",
];

pub fn message_status() -> Schema {
    z::enumeration(&MESSAGE_STATUSES)
}

pub fn attachment() -> Schema {
    z::object([
        ("id", id()),
        ("fileId", id().nullable()),
        ("fileName", z::string()),
        ("contentType", z::string()),
        ("sizeBytes", z::number().int().nonnegative()),
        ("blocked", z::boolean()),
    ])
}

pub fn call_entry() -> Schema {
    z::object([
        ("callId", id()),
        ("direction", z::enumeration(&["inbound", "outbound"])),
        ("result", z::string()),
        (
            "durationSeconds",
            z::number().int().nonnegative().nullable(),
        ),
        ("answeredBy", id().nullable()),
        ("answeredAt", instant().optional()),
        ("recording", z::boolean()),
        ("transcript", z::string().nullable()),
        ("outcome", z::string().nullable()),
        ("notes", z::string().nullable().optional()),
        ("spam", z::boolean()),
        ("logged", z::boolean()),
        (
            "recordingState",
            z::enumeration(&[
                "none",
                "kept",
                "stopped",
                "expired",
                "not-consented",
                "failed",
            ]),
        ),
        ("recordingUnavailable", z::literal(json!(true)).optional()),
        ("noVoicemail", z::literal(json!(true)).optional()),
        ("transcriptNote", z::string().nullable()),
        ("byAiAgent", z::boolean().nullable().default(Value::Null)),
        ("aiAgentName", z::string().optional()),
    ])
}

fn author() -> Schema {
    z::object([("kind", z::string()), ("id", z::string()), ("name", z::string().nullable().default(Value::Null))]).nullable()
}

fn verdict() -> Schema {
    z::enumeration(&EMAIL_VERDICTS).nullable()
}

pub fn sender_authentication() -> Schema {
    z::object([
        ("spf", verdict()),
        ("dkim", verdict()),
        ("dmarc", verdict()),
    ])
}

pub fn not_sent_to() -> Schema {
    z::object([
        ("role", z::enumeration(&["cc", "bcc"])),
        ("address", z::string()),
        ("why", z::string()),
    ])
}

pub const SHARED_KINDS: [&str; 11] = [
    "post",
    "reel",
    "story",
    "story-reply",
    "story-mention",
    "link",
    "location",
    "ad",
    "page",
    "product",
    "referral",
];

pub fn message_shared() -> Schema {
    z::object([
        ("kind", z::enumeration(&SHARED_KINDS)),
        ("title", z::string().nullable()),
        ("url", z::string().nullable()),
        ("adRef", z::string().optional().describe("The id at its network of the ad the conversation was started from.")),
    ])
}

pub fn message() -> Schema {
    z::object([
        ("id", id()),
        ("conversationId", id()),
        ("contactId", id()),
        (
            "kind",
            z::enumeration(&["message", "comment", "call", "voicemail", "feedback"]),
        ),
        (
            "direction",
            z::enumeration(&["inbound", "outbound", "internal"]),
        ),
        ("channel", entry_channel()),
        ("channelAccountId", id().nullable()),
        ("from", z::string().nullable()),
        (
            "otherAddress",
            z::string()
                .optional()
                .describe("Whose email it is when the address is not one of the Contact's own: someone else may have written it, or got it, which proves nothing about who they are."),
        ),
        ("to", z::array(z::string())),
        ("cc", z::array(z::string())),
        ("bcc", z::array(z::string())),
        ("notSentTo", z::array(not_sent_to())),
        ("subject", z::string().nullable()),
        ("body", z::string()),
        ("attachments", z::array(attachment())),
        ("status", message_status()),
        ("statusDetail", z::string().nullable()),
        ("statusReason", z::string().nullable()),
        (
            "statusHistory",
            z::array(z::object([("status", message_status()), ("at", instant())])),
        ),
        ("replyTo", z::string().nullable()),
        ("mailboxId", id().nullable()),
        ("purpose", purpose().nullable()),
        ("bulkJobId", id().nullable().describe("The bulk send it was part of.")),
        ("at", instant()),
        ("scheduledFor", instant().nullable()),
        ("author", author()),
        ("writtenByAi", z::boolean()),
        ("aiAgentName", z::string().nullable()),
        (
            "comment",
            z::object([
                ("postId", z::string()),
                ("hidden", z::boolean()),
                ("privateReplyId", id().nullable()),
            ])
            .nullable(),
        ),
        (
            "inReplyTo",
            z::object([
                ("kind", z::string()),
                ("externalId", z::string()),
                ("quote", z::string().optional().describe("The words of the message it answers; empty when that has none.")),
                ("gone", z::literal(json!(true)).optional().describe("The message it answers was deleted or unsent.")),
                (
                    "message",
                    z::object([
                        ("id", id()),
                        ("direction", z::enumeration(&["inbound", "outbound", "internal"])),
                        ("author", author()),
                        ("writtenByAi", z::boolean()),
                        ("aiAgentName", z::string().nullable()),
                        ("shared", message_shared().nullable()),
                        ("attachments", z::array(attachment())),
                    ])
                    .optional()
                    .describe("The message it answers, when it is in this Conversation."),
                ),
            ])
            .nullable(),
        ),
        ("shared", message_shared().nullable()),
        (
            "reactions",
            z::array(z::object([
                ("by", z::enumeration(&["contact", "business"])),
                ("emoji", z::string()),
            ])),
        ),
        ("reactionRefused", z::string().optional().describe("The business's last reaction, which the network refused after it had taken it; empty when that was taking one back.")),
        (
            "edits",
            z::array(z::object([("body", z::string()), ("at", instant())])),
        ),
        ("unsentAt", instant().nullable()),
        (
            "commentReply",
            z::enumeration(&["public", "private"]).nullable(),
        ),
        ("providerTag", z::string().nullable()),
        ("authentication", sender_authentication().nullable()),
        ("call", call_entry().nullable()),
        ("rating", z::number().int().min(1.0).max(5.0).nullable()),
        ("ticketId", id().nullable()),
        ("editedAt", instant().nullable()),
        ("deletedAt", instant().nullable()),
    ])
}

pub fn contact_profile() -> Schema {
    z::object([
        ("channel", z::enumeration(&["facebook", "instagram"])),
        ("channelAccountId", id()),
        ("found", z::boolean()),
        ("name", z::string().nullable()),
        ("username", z::string().nullable()),
        ("pictureUrl", z::string().nullable()),
        ("profileUrl", z::string().nullable()),
        ("followerCount", z::number().int().nonnegative().nullable()),
        ("verified", z::boolean().nullable()),
        ("followsYou", z::boolean().nullable()),
        ("youFollow", z::boolean().nullable()),
    ])
}

pub fn comment_post() -> Schema {
    z::object([
        ("found", z::boolean()),
        ("text", z::string().nullable()),
        ("imageUrl", z::string().nullable()),
        ("video", z::boolean()),
        ("url", z::string().nullable()),
        ("commentUrl", z::string().nullable()),
        ("commentMessageId", id().nullable()),
    ])
}

pub fn conversation_status() -> Schema {
    z::enumeration(&["open", "snoozed", "closed", "spam"])
}

pub fn conversation() -> Schema {
    z::object([
        ("id", id()),
        ("contactId", id()),
        ("channel", entry_channel()),
        ("channelAccountId", id().nullable()),
        ("replyChannel", z::enumeration(&["sms", "email"]).nullable().describe("The Channel a live chat visitor asked to be answered on; a reply goes there unless it names another.")),
        ("status", conversation_status()),
        ("snoozedUntil", instant().nullable()),
        ("starred", z::boolean()),
        ("unreadCount", z::number().int().nonnegative()),
        ("assigneeId", id().nullable()),
        (
            "lastMessage",
            z::object([
                ("id", id()),
                ("kind", z::string()),
                ("direction", z::string()),
                ("body", z::string().describe("Its text; an email with no text of its own reads as its subject.")),
                ("at", instant()),
                ("status", message_status().optional()),
                (
                    "call",
                    z::object([
                        ("direction", z::enumeration(&["inbound", "outbound"])),
                        ("result", z::string()),
                        (
                            "durationSeconds",
                            z::number().int().nonnegative().nullable(),
                        ),
                    ])
                    .nullable(),
                ),
                ("byAi", z::boolean()),
                ("aiAgentName", z::string().nullable()),
                ("author", author()),
                ("files", z::number().int().nonnegative()),
                ("shared", z::enumeration(&SHARED_KINDS).nullable()),
            ])
            .nullable(),
        ),
        ("lastActivityAt", instant()),
        ("openTicketId", id().nullable()),
        ("waitingSince", instant().nullable()),
        (
            "sla",
            z::enumeration(&["none", "within", "due-soon", "overdue"]),
        ),
        ("contactVerified", z::boolean()),
        ("alsoMatchedContactIds", z::array(id())),
        (
            "draft",
            z::object([
                ("id", id().optional()),
                ("body", z::string()),
                ("savedAt", instant()),
                ("suggested", z::boolean()),
                ("lastMessageId", id().nullable().optional().describe("The newest message there when your draft was begun, or the one the suggested reply answers, to send it with.")),
            ])
            .nullable(),
        ),
        ("createdAt", instant()),
        ("deletedAt", instant().nullable()),
    ])
}

pub fn conversation_filter() -> Schema {
    z::object([
        ("contactId", id().optional()),
        ("unread", z::boolean().optional()),
        ("channel", channel_kind().optional()),
        ("channelAccountId", id().optional()),
        ("assignee", z::string().optional()),
        ("status", conversation_status().optional()),
        ("starred", z::boolean().optional()),
        ("openTicket", z::boolean().optional()),
        ("tags", z::array(z::string()).optional()),
        ("followed", z::boolean().optional()),
        (
            "lastDirection",
            z::enumeration(&["inbound", "outbound"]).optional(),
        ),
        (
            "sla",
            z::enumeration(&["waiting", "due-soon", "overdue"]).optional(),
        ),
        ("lastActivityAfter", instant().optional()),
        ("lastActivityBefore", instant().optional()),
    ])
}

pub fn shared_with() -> Schema {
    z::union(vec![
        z::literal(json!("nobody")),
        z::literal(json!("sub-account")),
        z::array(id()),
    ])
}

pub fn view() -> Schema {
    z::object([
        ("id", id()),
        ("name", z::string()),
        ("filter", conversation_filter()),
        ("ownerId", id()),
        ("sharedWith", shared_with()),
        ("unreadCount", z::number().int().nonnegative()),
    ])
}

pub fn comment() -> Schema {
    z::object([
        ("id", id()),
        ("conversationId", id()),
        ("body", z::string()),
        ("authorId", id()),
        ("internal", z::literal(json!(true))),
        ("mentionIds", z::array(id())),
        ("unreachedMentionIds", z::array(id())),
        ("createdAt", instant()),
        ("editedAt", instant().nullable()),
        ("deletedAt", instant().nullable()),
    ])
}

pub fn snippet() -> Schema {
    z::object([
        ("id", id()),
        ("name", z::string()),
        ("body", z::string()),
        ("subject", z::string().nullable()),
        ("folder", z::string().nullable()),
        ("mergeFields", z::array(z::string())),
        ("createdAt", instant()),
    ])
}

pub fn ticket_status() -> Schema {
    z::enumeration(&["open", "waiting", "solved", "closed"])
}

pub fn priority() -> Schema {
    z::enumeration(&["low", "normal", "high", "urgent"])
}

pub fn target_state() -> Schema {
    z::enumeration(&["none", "running", "paused", "met", "breached"])
}

pub fn ticket() -> Schema {
    let target = || {
        z::object([
            ("state", target_state()),
            ("dueAt", instant().nullable()),
            ("at", instant().nullable()),
        ])
    };
    z::object([
        ("id", id()),
        ("conversationId", id()),
        ("contactId", id()),
        ("subject", z::string()),
        ("status", ticket_status()),
        ("priority", priority()),
        ("assigneeId", id().nullable()),
        ("tags", z::array(z::string())),
        ("fields", z::record(z::string(), z::unknown())),
        ("links", z::array(record_ref())),
        ("messageIds", z::array(id())),
        (
            "sla",
            z::object([("response", target()), ("resolution", target())]),
        ),
        ("createdAt", instant()),
        ("solvedAt", instant().nullable()),
        ("deletedAt", instant().nullable()),
    ])
}

pub fn sla_target() -> Schema {
    z::object([
        ("priority", priority()),
        ("responseMinutes", z::number().int().positive()),
        ("resolutionMinutes", z::number().int().positive().nullable()),
    ])
}

pub fn sla_policy() -> Schema {
    z::object([
        (
            "conversationResponseMinutes",
            z::number().int().positive().nullable(),
        ),
        (
            "conversationDueSoonMinutes",
            z::number().int().positive().nullable(),
        ),
        (
            "conversationChannelMinutes",
            z::record(z::string(), z::number().int().positive()),
        ),
        ("countAutomation", z::boolean()),
        ("countAi", z::boolean()),
        ("tickets", z::array(sla_target())),
        ("hours", business_hours(known_time_zone())),
        ("warnMinutes", z::number().int().positive()),
    ])
}

pub fn button() -> Schema {
    z::object([
        (
            "kind",
            z::enumeration(&["reply", "url", "phone", "opt-out"]),
        ),
        ("text", z::string().min(1.0)),
        ("value", z::string().optional()),
    ])
}

pub fn variable() -> Schema {
    z::object([
        ("name", z::string().min(1.0)),
        ("sample", z::string().optional()),
    ])
}

pub fn header() -> Schema {
    z::object([
        (
            "kind",
            z::enumeration(&["text", "image", "video", "document"]),
        ),
        ("text", z::string().optional()),
        ("fileId", id().optional()),
    ])
}

pub fn card() -> Schema {
    z::object([
        ("header", header()),
        ("body", z::string()),
        ("buttons", z::array(button())),
    ])
}

pub fn template() -> Schema {
    z::object([
        ("id", id()),
        ("channelAccountId", id()),
        ("name", z::string()),
        (
            "category",
            z::enumeration(&["utility", "marketing", "authentication"]),
        ),
        ("purpose", purpose()),
        ("language", z::string()),
        ("nameFallback", z::string().nullable().describe("What a blank holding the first name says for a Contact without one, unless you write another word: \"there\" in English. Null where there is no word for the template's language.")),
        (
            "status",
            z::enumeration(&["draft", "pending", "approved", "rejected", "paused"]),
        ),
        ("rejectionReason", z::string().nullable()),
        ("categoryChanged", z::boolean()),
        ("header", header().nullable()),
        ("body", z::string()),
        ("variables", z::array(variable())),
        ("buttons", z::array(button())),
        ("cards", z::array(card())),
    ])
}
