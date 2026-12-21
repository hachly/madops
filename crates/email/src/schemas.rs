// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::record::schemas::ID;
use madops_base::z::{self, Schema};
use serde_json::Value;

pub fn id() -> Schema {
    ID.clone()
}

pub fn instant() -> Schema {
    z::bounded_instant()
}

pub fn money() -> Schema {
    z::object([("amountMicros", z::number().int()), ("currency", z::string())])
}

pub fn purpose() -> Schema {
    z::union(vec![z::literal("marketing"), z::string().regex("^informational:[a-z0-9-]+$", None)])
}

pub const ONE_LINE: &str = r"^[^\p{Cc}]*$";

pub fn header_text() -> Schema {
    z::string().regex_flags(ONE_LINE, "u", Some("Must be one line: no line breaks or other control characters."))
}

pub fn page_input() -> Vec<(&'static str, Schema)> {
    vec![("cursor", z::string().optional()), ("limit", z::coerce_number().int().min(1).max(200).optional())]
}

pub fn dns_record() -> Schema {
    z::object([
        ("kind", z::enumeration(&["spf", "dkim", "dmarc", "mx"])),
        ("host", z::string()),
        ("type", z::enumeration(&["TXT", "CNAME", "MX"])),
        ("value", z::string()),
        ("status", z::enumeration(&["pending", "verified", "missing", "wrong"])),
        ("problem", z::string().nullable()),
        ("publish", z::string().optional().describe("The value to publish instead of value, when the domain already has a record of this kind: its SPF record with ours added.")),
    ])
}

pub fn sender() -> Schema {
    z::object([
        ("id", id()),
        ("address", z::string()),
        ("displayName", z::string()),
        ("replyTo", z::string().nullable()),
        ("photoUrl", z::string().nullable()),
        ("domainId", id().nullable()),
        ("ready", z::boolean()),
        ("isSubAccountDefault", z::boolean()),
        ("isMyDefault", z::boolean()),
        ("forwardingAddress", z::string().nullable().describe("Where the business forwards new mail sent to this address, so it arrives in Conversations as mail to this address; null until the domain is verified.")),
    ])
}

pub fn warm_up() -> Schema {
    z::object([
        ("day", z::number().int().positive()),
        ("dailyLimit", z::number().int().nonnegative()),
        ("usedToday", z::number().int().nonnegative()),
        ("remainingToday", z::number().int().nonnegative()),
        ("schedule", z::array(z::object([("day", z::number().int().positive()), ("limit", z::number().int().nonnegative())]))),
    ])
}

pub fn domain() -> Schema {
    z::object([
        ("id", id()),
        ("domain", z::string()),
        ("replyDomain", z::string()),
        ("status", z::enumeration(&["pending", "verified", "failing"])),
        ("canSend", z::boolean()),
        ("statusReason", z::string().nullable()),
        ("records", z::array(dns_record())),
        ("senders", z::array(sender())),
        ("warmUp", warm_up().nullable()),
        ("checkedAt", instant().nullable()),
        ("createdAt", instant()),
        ("deletedAt", instant().nullable()),
    ])
}

pub fn reply_settings() -> Schema {
    z::object([
        ("forwardCopyTo", z::string().nullable()),
        ("replyDomains", z::array(z::object([("domainId", id()), ("replyDomain", z::string())]))),
        ("neutralReplyDomain", z::string()),
    ])
}

pub const BOUNCE_KINDS: [&str; 7] =
    ["mailbox-does-not-exist", "permanent-other", "unsubscribed-recipient", "tenant-suppressed", "validation-suppressed", "already-suppressed", "temporary"];
pub const EMAIL_STATUSES: [&str; 8] = ["queued", "sent", "delivered", "bounced", "complained", "blocked", "held", "failed"];
pub const BLOCK_REASONS: [&str; 7] = ["consent", "unsubscribed", "suppressed", "wallet-empty", "invalid-address", "health-paused", "warm-up"];

pub fn bounce_kind() -> Schema {
    z::enumeration(&BOUNCE_KINDS)
}

pub fn email_status() -> Schema {
    z::enumeration(&EMAIL_STATUSES)
}

pub fn block_reason() -> Schema {
    z::enumeration(&BLOCK_REASONS)
}

pub fn validation_result() -> Schema {
    z::enumeration(&["valid", "invalid", "risky", "unknown"])
}

pub fn not_sent_to() -> Schema {
    z::object([("role", z::enumeration(&["cc", "bcc"])), ("address", z::string()), ("why", z::string())])
}

pub fn email_record() -> Schema {
    z::object([
        ("id", id()),
        ("messageId", id().nullable()),
        ("contactId", id().nullable()),
        ("from", z::string()),
        ("to", z::array(z::string())),
        ("subject", z::string()),
        ("purpose", purpose()),
        ("topic", z::string().nullable()),
        ("status", email_status()),
        ("blockReason", block_reason().nullable()),
        ("statusDetail", z::string().nullable()),
        ("notSentTo", z::array(not_sent_to())),
        ("replyTo", z::string().nullable()),
        ("providerId", z::string().nullable()),
        ("mailboxId", id().nullable()),
        ("via", z::enumeration(&["ours", "mailbox", "own-provider"])),
        ("test", z::boolean()),
        ("sentAt", instant().nullable()),
        ("dueAt", instant().nullable()),
        ("deliveredAt", instant().nullable()),
        ("openedAt", instant().nullable()),
        ("clickedAt", instant().nullable()),
        ("bounce", z::object([("kind", bounce_kind()), ("at", instant())]).nullable()),
        ("validation", z::object([("result", validation_result()), ("checkedAt", instant())]).nullable()),
    ])
}

pub fn template_values() -> Schema {
    z::record(
        z::string().trim().min(1).max(100).regex_flags("^[a-z0-9_.-]+$", "i", Some("a merge field name, such as rss.title")),
        z::string().max(200_000),
    )
    .refine(|values| values.as_object().is_none_or(|o| o.len() <= 50), "At most 50 merge values.")
}

pub static RSS_HTML: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?i)^rss\.(?:[a-z0-9_-]+\.)*html$").expect("a fixed pattern"));

pub fn spam_warning() -> Schema {
    z::object([("code", z::string()), ("message", z::string()), ("fix", z::string()), ("blocking", z::boolean())])
}

pub fn preferences() -> Schema {
    z::object([("address", z::string()), ("subscribed", z::array(z::string())), ("pendingConfirmation", z::boolean())])
}

pub fn suppression() -> Schema {
    z::object([
        ("id", id()),
        ("address", z::string()),
        ("scope", z::enumeration(&["platform", "sending-business"])),
        ("reason", z::enumeration(&["bounce", "complaint", "unsubscribe"])),
        ("bounceKind", bounce_kind().nullable()),
        ("at", instant()),
        ("expiresAt", instant().nullable()),
        ("expired", z::boolean()),
        ("clearable", z::boolean()),
        ("clearedAt", instant().nullable()),
    ])
}

pub fn domain_health() -> Schema {
    z::object([
        ("domainId", id().nullable()),
        ("domain", z::string()),
        ("sent", z::number().int().nonnegative()),
        ("deliveryRate", z::number().min(0).max(1)),
        ("bounceRate", z::number().min(0).max(1)),
        ("complaintRate", z::number().min(0).max(1)),
        ("limits", z::object([("bounceRate", z::number()), ("complaintRate", z::number())])),
        ("marketing", z::enumeration(&["active", "paused"])),
        ("pausedReason", z::string().nullable()),
    ])
}

pub fn email_event() -> Schema {
    z::object([
        ("id", id()),
        ("type", z::enumeration(&["accepted", "delivered", "deferred", "bounced", "complained", "unsubscribed", "opened", "clicked"])),
        ("at", instant()),
        ("automated", z::boolean()),
        ("bounceKind", bounce_kind().nullable()),
        ("url", z::string().nullable()),
    ])
}

pub fn validation_settings() -> Schema {
    z::object([
        ("enabled", z::boolean()),
        ("risky", z::enumeration(&["send", "skip"])),
        ("recheckAfterDays", z::number().int().positive()),
        ("available", z::boolean()),
        ("priceMicros", z::number().int().nullable()),
    ])
}

pub fn mailbox() -> Schema {
    z::object([
        ("id", id()),
        ("ownerId", id()),
        ("provider", z::enumeration(&["gmail", "outlook", "imap"])),
        ("address", z::string()),
        ("visibility", z::enumeration(&["private", "shared"])),
        ("status", z::enumeration(&["connected", "needs-reconnect", "disconnected"])),
        ("statusReason", z::string().nullable()),
        ("connectedAt", instant()),
        ("disconnectedAt", instant().nullable()),
        ("sendOnly", z::boolean()),
    ])
}

fn leaf() -> Schema {
    z::object([("type", z::string().min(1)), ("props", z::record(z::string(), z::unknown()))])
}

pub static COMPONENT: LazyLock<Schema> = LazyLock::new(|| {
    z::lazy(|| {
        z::object([
            ("type", z::string().min(1)),
            ("props", z::record(z::string(), z::unknown())),
            ("children", z::array(z::union(vec![COMPONENT.clone(), leaf()])).optional()),
        ])
    })
});

pub fn component() -> Schema {
    COMPONENT.clone()
}

pub fn render_check() -> Schema {
    z::object([
        ("client", z::string()),
        ("device", z::enumeration(&["desktop", "mobile"])),
        ("mode", z::enumeration(&["light", "dark"])),
        ("passed", z::boolean()),
        ("problem", z::string().nullable()),
    ])
}

pub fn template_draft() -> Schema {
    z::object([
        ("name", z::string()),
        ("subject", z::string()),
        ("document", z::array(component())),
        ("version", z::number().int().positive().describe("The published version the draft was made from.")),
        ("savedAt", instant()),
    ])
}

pub fn template() -> Schema {
    z::object([
        ("id", id()),
        ("name", z::string()),
        ("subject", z::string()),
        ("document", z::array(component())),
        ("version", z::number().int().positive()),
        (
            "draft",
            template_draft().nullable().describe("Changes kept as a draft and not yet published (email-templates.drafts.save); sends use the published template."),
        ),
        ("detachedBlockIds", z::array(id())),
        ("usesBrandStyles", z::boolean()),
        ("checks", z::array(render_check())),
        ("updatedAt", instant()),
    ])
}

pub fn block() -> Schema {
    z::object([
        ("id", id()),
        ("name", z::string()),
        ("document", z::array(component())),
        ("usedBy", z::array(z::object([("id", id()), ("name", z::string())]))),
        ("version", z::number().int().positive()),
    ])
}

pub fn attachment() -> Schema {
    z::object([("fileName", z::string()), ("contentType", z::string()), ("contentBase64", z::string())])
}

pub fn page(key: &str, item: Schema) -> Schema {
    z::object([(key, z::array(item)), ("cursor", z::string().nullable())])
}

pub fn values_of(value: &Value) -> Vec<(String, String)> {
    value.as_object().map(|o| o.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_owned())).collect()).unwrap_or_default()
}
