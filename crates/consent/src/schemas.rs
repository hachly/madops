// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::record::schemas::{ID, PRINCIPAL_REF, PURPOSE};
use madops_base::shared::email::{is_email, normalise_email};
use madops_base::shared::wall_clock::is_named_time_zone;
use madops_base::z::{self, Schema, Value};

use crate::channels::channel_kind;

pub fn id() -> Schema {
    ID.clone()
}

pub fn purpose() -> Schema {
    PURPOSE.clone()
}

pub fn instant() -> Schema {
    z::bounded_instant()
}

pub fn time_zone() -> Schema {
    z::string().refine(|v| v.as_str().is_some_and(is_named_time_zone), "a named IANA time zone, such as Europe/London")
}

pub fn zoned_instant() -> Schema {
    z::object([("at", instant()), ("timeZone", time_zone())])
}

pub fn phone_number() -> Schema {
    z::string().regex(r"^\+[1-9]\d{6,14}$", Some("a phone number in E.164, such as +14155550100"))
}

pub fn email_address() -> Schema {
    z::string().refine(|v| v.as_str().is_some_and(is_email), "an email address, such as name@example.com").transform(|v| match v.as_str().and_then(normalise_email) {
        Some(email) => Value::String(email),
        None => v,
    })
}

pub fn handle() -> Schema {
    z::object([("channel", channel_kind()), ("value", z::string().trim().min(1).max(320))])
}

pub fn destination() -> Schema {
    z::union(vec![z::object([("phone", phone_number())]), z::object([("email", email_address())]), z::object([("handle", handle())])])
}

pub fn country_code() -> Schema {
    z::string().regex("^[A-Z]{2}$", None)
}

pub fn postal_address() -> Schema {
    z::object([
        ("lines", z::array(z::string()).min(1)),
        ("city", z::string()),
        ("region", z::string().nullable()),
        ("postalCode", z::string().nullable()),
        ("country", country_code()),
    ])
}

pub fn page_input() -> Schema {
    z::object([("cursor", z::string().optional()), ("limit", z::coerce_number().int().min(1).max(200).optional())])
}

pub fn consent_state() -> Schema {
    z::object([
        ("contactId", id().nullable()),
        ("destination", destination().nullable()),
        ("channel", channel_kind()),
        ("purpose", purpose()),
        ("sendingBusinessId", id()),
        ("status", z::enumeration(&["granted", "not-given", "withdrawn"])),
        ("since", instant()),
        ("source", z::string()),
    ])
}

pub fn sending_business() -> Schema {
    z::object([
        ("id", id()),
        ("name", z::string()),
        ("setUp", z::boolean()),
        ("companyNumber", z::string().nullable()),
        ("taxId", z::string().nullable()),
        ("country", country_code().nullable()),
        ("postalAddress", postal_address().nullable()),
        ("subAccountIds", z::array(id())),
        ("trashedSubAccountIds", z::array(id())),
        ("version", z::number().int()),
    ])
}

fn confirmation() -> Schema {
    z::object([("requestedAt", instant()), ("requestWording", z::string()), ("confirmedAt", instant().nullable()), ("reply", z::string().nullable())])
}

fn evidence() -> Schema {
    z::object([
        ("pageUrl", z::string().nullable()),
        ("ipAddress", z::string().nullable()),
        ("userAgent", z::string().nullable()),
        ("reply", z::string().nullable()),
        ("recordingFileId", id().nullable()),
        ("confirmation", confirmation().nullable()),
    ])
}

pub fn ledger_entry() -> Schema {
    z::object([
        ("id", id()),
        ("kind", z::enumeration(&["consent", "withdrawal", "carrier-block", "carrier-unblock", "dnd"])),
        ("sendingBusinessId", id()),
        ("contactId", id().nullable()),
        ("destination", destination().nullable()),
        ("destinationHash", z::string().min(1)),
        ("channel", channel_kind().nullable()),
        ("purpose", purpose().nullable()),
        ("written", z::boolean()),
        ("awaitingConfirmation", z::boolean()),
        ("source", z::string()),
        ("wording", z::string().nullable()),
        ("wordingVersion", z::string().nullable()),
        ("words", z::string().nullable()),
        ("evidence", evidence()),
        ("note", z::string().nullable()),
        ("at", zoned_instant()),
        ("recordedAt", instant()),
        ("recordedBy", PRINCIPAL_REF.clone()),
        ("erased", z::boolean()),
        ("dnd", z::enumeration(&["on", "off"]).optional()),
    ])
}

pub fn evidence_input() -> Schema {
    z::object([
        ("pageUrl", z::string().optional()),
        ("ipAddress", z::string().optional()),
        ("userAgent", z::string().optional()),
        ("reply", z::string().optional()),
        ("recordingFileId", id().optional()),
    ])
}

pub fn decision() -> Schema {
    z::object([
        ("allowed", z::boolean()),
        ("refusal", z::enumeration(&["dnd", "withdrawn", "no-destination"]).nullable()),
        ("message", z::string()),
        ("sendingBusinessId", id()),
        ("rule", z::string().regex("^[a-z0-9-]+$", None).nullable()),
        ("fix", z::string().nullable()),
        ("at", instant()),
    ])
}

fn setting(value: Schema) -> Schema {
    z::object([("value", value), ("setBy", z::enumeration(&["default", "account", "sub-account"])), ("locked", z::boolean())])
}

pub fn setting_input(value: Schema) -> Schema {
    z::object([("value", value), ("locked", z::boolean().optional())])
}

pub fn consent_settings() -> Schema {
    z::object([
        ("id", id()),
        ("scope", z::enumeration(&["account", "sub-account"])),
        ("doubleOptIn", z::object([("sms", setting(z::boolean())), ("email", setting(z::boolean())), ("whatsapp", setting(z::boolean()))])),
        ("informationalOptOutsSpanChannels", setting(z::boolean())),
        ("recordingNotice", setting(z::string())),
        ("aiDisclosure", setting(z::string())),
        ("confirmationRequest", setting(z::string())),
        ("evidenceRetentionYears", setting(z::number().int())),
        ("floor", z::object([("evidenceRetentionYears", z::number().int()), ("recordingNoticeCore", z::string()), ("aiDisclosureCore", z::string())])),
    ])
}
