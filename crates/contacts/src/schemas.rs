// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::record::imports::{IMPORT_OUTCOME, IMPORT_STATUS, import_counts};
use madops_base::record::{ID, TAG};
use madops_base::visit_source::{CLICK_KINDS, WAYS};
use madops_base::z::{self, Schema};

use crate::verifier::EMAIL_STATUSES;

pub fn attribution() -> Schema {
    z::object([
        ("source", z::string().nullable()),
        ("medium", z::string().nullable()),
        ("campaign", z::string().nullable()),
        ("term", z::string().nullable()),
        ("content", z::string().nullable()),
        ("via", z::enumeration(&WAYS).nullable().optional().describe("How the Contact arrived; empty when it isn't known.")),
        ("throughId", ID.clone().nullable().optional()),
    ])
}

pub fn arrival() -> Schema {
    attribution().extend([
        ("page", z::string().max(2000).nullable().optional()),
        ("referrer", z::string().max(2000).nullable().optional()),
        ("clickId", z::string().max(500).nullable().optional()),
        ("clickKind", z::enumeration(&CLICK_KINDS).nullable().optional()),
        ("adId", z::string().max(200).nullable().optional()),
    ])
}

pub fn email_status_value() -> Schema {
    z::enumeration(&EMAIL_STATUSES)
}

pub fn import_verification() -> Schema {
    z::object([
        ("status", z::enumeration(&["pending", "waiting", "finished"])),
        ("waiting", z::string().nullable()),
        ("total", z::number().int()),
        ("done", z::number().int()),
        ("deliverable", z::number().int()),
        ("undeliverable", z::number().int()),
        ("risky", z::number().int()),
        ("unknown", z::number().int()),
    ])
}

pub fn contact_value() -> Schema {
    z::object([("value", z::string()), ("label", z::string().nullable()), ("primary", z::boolean())])
}

pub fn phone_lookup() -> Schema {
    z::object([
        ("phone", z::string()),
        ("lineType", z::enumeration(&["mobile", "landline", "voip", "unknown", "invalid"])),
        ("carrier", z::string().nullable()),
        ("checkedAt", z::bounded_instant()),
        ("cost", z::object([("amountMicros", z::number().int()), ("currency", z::string())]).nullable()),
    ])
}

pub fn phone_value() -> Schema {
    contact_value().extend([("lookup", phone_lookup().nullable().optional())])
}

pub const CONTACT_TYPES: [&str; 2] = ["lead", "customer"];

pub fn contact_type() -> Schema {
    z::enumeration(&CONTACT_TYPES)
}

pub fn postal_address() -> Schema {
    z::object([
        ("lines", z::array(z::string()).min(1).max(5)),
        ("city", z::string().max(200)),
        ("region", z::string().max(200).nullable().describe("The state, province or county, such as OH. Give it whenever it is known: sales tax goes by it.")),
        ("postalCode", z::string().max(40).nullable()),
        ("country", z::string().describe("Two-letter country code, such as FR.")),
    ])
}

pub const DND_CHANNELS: [&str; 5] = ["sms", "email", "calls", "whatsapp", "social"];

pub fn handle() -> Schema {
    z::object([
        ("channel", z::string().trim().min(1).max(63).regex("^[a-z][a-z0-9-]*$", Some("A Channel is lower-case letters, digits and dashes, such as telegram."))),
        ("value", z::string().trim().min(1).max(320)),
        ("username", z::string().trim().min(1).max(320).optional().describe("The public name shown while the Contact has no name, email or phone.")),
    ])
}

pub fn contact() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("version", z::number().int()),
        ("firstName", z::string().nullable().optional()),
        ("lastName", z::string().nullable().optional()),
        ("email", z::string().nullable().optional()),
        ("phone", z::string().nullable().optional()),
        ("emails", z::array(contact_value()).optional()),
        ("phones", z::array(phone_value()).optional()),
        ("unconfirmed", z::array(z::string()).optional().describe("Emails and phones that reached the Contact from a form, a message or an ad after they were on file, or from a website chat, which nobody has confirmed are theirs.")),
        ("handles", z::array(handle()).optional()),
        ("type", contact_type().optional()),
        ("city", z::string().nullable().optional()),
        ("companyName", z::string().nullable().optional()),
        ("dateOfBirth", z::string().nullable().optional()),
        ("photoFileId", ID.clone().nullable().optional()),
        ("address", postal_address().nullable().optional()),
        ("timeZone", z::string().nullable().optional()),
        ("source", z::string().nullable().optional()),
        ("dnd", z::array(z::enumeration(&DND_CHANNELS)).optional()),
        ("engagementScore", z::number().int().optional()),
        ("ownerId", ID.clone().nullable()),
        ("followerIds", z::array(ID.clone())),
        ("tags", z::array(TAG.clone())),
        ("fields", z::record(z::string(), z::unknown())),
        ("createdAt", z::bounded_instant()),
        ("deletedAt", z::bounded_instant().nullable()),
        ("lastActivityAt", z::bounded_instant().nullable().optional()),
        ("attribution", attribution().nullable().optional()),
        ("emailStatus", email_status_value().nullable().optional()),
        ("emailCheckedAt", z::bounded_instant().nullable().optional()),
    ])
}

fn text(max: i64) -> Schema {
    z::string().max(max)
}

pub fn new_values() -> Vec<(&'static str, Schema)> {
    vec![
        ("firstName", z::string().trim().max(200).optional()),
        ("lastName", text(200).trim().optional()),
        (
            "email",
            text(320)
                .regex(r"^\s*$|^\s*[^@\s]+@[^@\s.]+(\.[^@\s.]+)+\s*$", Some("This is not a valid email address."))
                .optional()
                .describe("Lower-cased when stored."),
        ),
        ("phone", text(40).optional().describe("Stored in E.164, with the Sub-account's country when it has no country code.")),
        ("type", contact_type().optional()),
        ("city", text(200).optional()),
        ("companyName", text(200).optional()),
        ("dateOfBirth", z::string().optional().describe("YYYY-MM-DD")),
        ("address", postal_address().optional()),
        ("timeZone", z::string().optional().describe("IANA name, such as Europe/Paris.")),
        ("source", text(200).optional().describe("Where the Contact came from, such as \"webinar\" or \"facebook-ad\": its first and latest source until a visit is recorded.")),
        ("fields", z::record(z::string(), z::unknown()).optional().describe("Custom field values by key.")),
    ]
}

pub fn value_input() -> Schema {
    z::object([("value", z::string().max(320)), ("label", z::string().max(100).nullable().optional()), ("primary", z::boolean().optional())])
}

pub fn addresses() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("email", z::string().nullable()),
        ("phone", z::string().nullable()),
        ("emails", z::array(contact_value())),
        ("phones", z::array(contact_value())),
        ("handles", z::array(handle())),
        ("dnd", z::array(z::enumeration(&DND_CHANNELS))),
        ("address", postal_address().nullable()),
        ("timeZone", z::string().nullable()),
    ])
}

pub fn holders() -> Schema {
    z::object([
        ("address", z::string()),
        ("holders", z::array(z::object([("id", ID.clone()), ("dnd", z::array(z::enumeration(&DND_CHANNELS))), ("seen", z::boolean())]))),
        ("contactId", ID.clone().nullable()),
        ("owner", ID.clone().nullable()),
    ])
}

pub fn duplicate_pair() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("contactIds", z::tuple(vec![ID.clone(), ID.clone()])),
        ("shared", z::array(z::object([("field", z::string()), ("value", z::string())]))),
        ("score", z::number()),
    ])
}

pub fn duplicate_group() -> Schema {
    z::object([
        ("field", z::string().describe("What the Contacts share: email, phone or handle.")),
        ("value", z::string()),
        ("contactIds", z::array(ID.clone()).describe("Every Contact you may see that holds the value, the one to keep first: a named Contact before an unnamed one, then the oldest.")),
    ])
}

pub fn layout() -> Schema {
    z::object([("folders", z::array(z::object([("id", ID.clone()), ("hidden", z::boolean())]))), ("saved", z::boolean())])
}

pub fn import_job() -> Schema {
    let mut shape: Vec<(&'static str, Schema)> =
        vec![("id", ID.clone()), ("status", IMPORT_STATUS.clone()), ("mode", z::enumeration(&["add", "update", "add-update"]))];
    shape.extend(import_counts());
    shape.extend([
        ("warned", z::number().int()),
        ("rejectedFileId", ID.clone().nullable()),
        ("undone", z::boolean()),
        ("optOuts", z::number().int().optional().describe("How many opt-outs this import wrote in Consent: undoing it takes back these and no other.")),
        ("verification", import_verification().nullable().optional()),
        (
            "results",
            z::array(z::object([
                ("row", z::number().int()),
                ("outcome", IMPORT_OUTCOME.clone()),
                ("contactId", ID.clone().nullable()),
                ("name", z::string().nullable().optional().describe("Whom the row is about, for one that was updated, rejected or warned about.")),
                ("reason", z::string().nullable()),
                ("warnings", z::array(z::string()).optional()),
            ]))
            .optional(),
        ),
    ]);
    z::object(shape)
}

pub fn import_listed() -> Schema {
    import_job().omit(&["results"]).extend([
        ("fileName", z::string()),
        ("createdBy", z::object([("kind", z::string()), ("id", z::string())])),
        ("createdAt", z::bounded_instant()),
    ])
}

pub fn export_job() -> Schema {
    z::object([("id", ID.clone()), ("status", z::enumeration(&["queued", "running", "finished"])), ("count", z::number().int()), ("fileId", ID.clone().nullable())])
}
