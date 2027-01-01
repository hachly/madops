// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::record::{FILTER, ID, IMPORT_OUTCOME, TAG, import_counts};
use madops_base::shared::{MoneyInputRules, money_input_any_currency};
use madops_base::z::{self, Schema};
use serde_json::{Map, Value};

pub fn instant() -> Schema {
    z::bounded_instant()
}

pub fn local_date() -> Schema {
    z::bounded_local_date()
}

pub fn currency() -> Schema {
    z::string().regex("^[A-Z]{3}$", None)
}

pub fn money() -> Schema {
    z::object([("amountMicros", z::number().int()), ("currency", currency())])
}

pub fn money_total() -> Schema {
    z::object([("amountMicros", z::number()), ("currency", currency())])
}

pub fn value_input() -> Schema {
    money_input_any_currency(MoneyInputRules { currency: Some(currency()), min: Some(0), max: None })
        .describe("The value in the Sub-account's currency: amount in dollars, such as 500 or 750.5, or amountMicros in millionths, such as 500000000.")
}

pub fn stage() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("name", z::string()),
        ("color", z::string().nullable()),
        ("probability", z::number().min(0.0).max(100.0).nullable()),
        ("inReports", z::boolean()),
        ("won", z::boolean()),
        ("position", z::number().int()),
    ])
}

pub fn pipeline() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("version", z::number().int()),
        ("name", z::string()),
        ("position", z::number().int()),
        ("stages", z::array(stage()).min(1)),
        ("visibleTo", z::array(ID.clone()).nullable()),
        ("ownProbability", z::boolean()),
        ("deletedAt", instant().nullable()),
    ])
}

pub fn stage_input() -> Schema {
    z::object([
        ("id", ID.clone().optional().describe("Keeps an existing stage (renamed, recoloured, reordered); absent adds a new one.")),
        ("name", z::string().trim().min(1).max(100)),
        (
            "color",
            z::string()
                .trim()
                .min(1)
                .max(40)
                .nullable()
                .optional()
                .describe("A colour name for the stage: blue, green, orange, teal, pink or sand. null clears it; left out keeps it."),
        ),
        ("probability", z::number().nullable().optional().describe("The win probability the forecast weights by, 0 to 100.")),
        (
            "inReports",
            z::boolean().optional().describe(
                "Whether the stage counts in the conversion report (opportunities.report); false leaves out a stage such as \"Archive\". Left out keeps it, true for a new stage.",
            ),
        ),
        (
            "won",
            z::boolean().optional().describe(
                "Whether the stage counts as won: an open Opportunity moved or added to it is marked won. Those already there stay as they are. Left out keeps it, false for a new stage.",
            ),
        ),
    ])
}

pub const STATUSES: [&str; 4] = ["open", "won", "lost", "abandoned"];

pub fn status() -> Schema {
    z::enumeration(&STATUSES)
}

pub fn source() -> Schema {
    z::string().trim().min(1).max(300).describe("Where it came from: a referral, an ad, a walk-in.")
}

pub fn probability() -> Schema {
    z::number().int().min(0.0).max(100.0).describe(
        "Its own win probability, 0 to 100, which the forecast weights by when its pipeline uses each Opportunity's own win %; otherwise its stage's counts.",
    )
}

pub fn at_risk_input() -> Schema {
    z::object([
        ("slipsHigh", z::number().int().min(1.0).max(100.0).optional().describe("High risk once its expected close date moved later this many times.")),
        ("daysHigh", z::number().int().min(1.0).max(3650.0).optional().describe("High risk once it sat in its stage this many days.")),
        ("slipsMedium", z::number().int().min(1.0).max(100.0).optional().describe("Medium risk once its expected close date moved later this many times.")),
        ("daysMedium", z::number().int().min(1.0).max(3650.0).optional().describe("Medium risk once it sat in its stage this many days.")),
    ])
    .describe("When the forecast calls an open Opportunity at risk; low risk is one whose expected close date passed and that meets no other threshold.")
}

pub fn at_risk() -> Schema {
    z::object([("slipsHigh", z::number().int()), ("daysHigh", z::number().int()), ("slipsMedium", z::number().int()), ("daysMedium", z::number().int())])
}

pub fn owner_setting() -> Vec<(&'static str, Schema)> {
    vec![
        (
            "allowDifferentOwners",
            z::boolean().describe(
                "Whether an Opportunity may have another owner than its primary Contact (true until changed). False keeps them in step: setting either owner sets the other, the Contact's open Opportunities or the Opportunity's primary Contact.",
            ),
        ),
        ("ownerFollowsContact", z::boolean().describe("Whether an Opportunity's new owner starts following its primary Contact (false until changed).")),
        ("contactOwnerFollows", z::boolean().describe("Whether a Contact's new owner starts following every Opportunity it is the primary Contact of (false until changed).")),
    ]
}

pub fn settings_out() -> Schema {
    let mut fields = vec![("severalOpen", z::boolean()), ("atRisk", at_risk())];
    fields.extend(owner_setting());
    z::object(fields)
}

pub fn smart_tag_chip() -> Schema {
    z::object([("id", ID.clone()), ("name", z::string()), ("color", z::string())])
}

pub fn opportunity() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("version", z::number().int()),
        ("name", z::string()),
        ("pipelineId", ID.clone()),
        ("stageId", ID.clone()),
        ("stageEnteredAt", instant()),
        ("stageHistory", z::array(z::object([("stageId", ID.clone()), ("enteredAt", instant())]))),
        ("status", status()),
        (
            "statusChangedAt",
            instant().optional().describe("When its status last changed (when it was added, if never since); left out for a Role that hides the close date, which it tells."),
        ),
        ("lostReason", z::string().nullable().optional()),
        ("value", money().optional()),
        ("ownerId", ID.clone().nullable()),
        ("followerIds", z::array(ID.clone())),
        ("contactId", ID.clone().nullable()),
        ("companyId", ID.clone().nullable()),
        ("expectedCloseDate", local_date().nullable().optional()),
        ("closedOn", local_date().nullable().optional()),
        ("source", z::string().nullable().optional()),
        ("probability", z::number().int().min(0.0).max(100.0).nullable()),
        (
            "forecastProbability",
            z::number().nullable().describe("The win % the forecast weighs it by: its own where its pipeline uses each Opportunity's own, else its stage's (0 when neither has one)."),
        ),
        ("closeDateSlips", z::number().int().optional().describe("How many times its expected close date moved later; left out for a Role that hides the expected close date.")),
        (
            "closeDateSlipDays",
            z::number().int().optional().describe("By how many days in all its expected close date moved later; left out for a Role that hides the expected close date."),
        ),
        ("daysSinceStageChange", z::number().int().describe("Whole days since it entered its stage.")),
        (
            "daysSinceStatusChange",
            z::number().int().optional().describe("Whole days since its status last changed; left out for a Role that hides the close date or the last status change."),
        ),
        ("daysSinceUpdate", z::number().int().describe("Whole days since it last changed.")),
        ("tags", z::array(TAG.clone())),
        (
            "smartTags",
            z::array(smart_tag_chip()).optional().describe(
                "The smart tags it carries now (those whose rule it matches), only when asked for: the column smartTags on opportunities.list, smartTags: true on opportunities.get.",
            ),
        ),
        ("fields", z::record(z::string(), z::unknown())),
        ("createdAt", instant()),
        ("updatedAt", instant().describe("When it last changed: its own fields, owner, followers, tags, custom fields or the trash.")),
        ("deletedAt", instant().nullable()),
    ])
}

pub fn new_values() -> Vec<(&'static str, Schema)> {
    vec![
        ("name", z::string().trim().min(1).max(300)),
        ("pipelineId", ID.clone()),
        ("stageId", ID.clone()),
        ("value", value_input().optional()),
        ("ownerId", ID.clone().optional()),
        ("contactId", ID.clone().optional().describe("The Contact it is for; give a Contact, a Company, or both.")),
        ("companyId", ID.clone().optional().describe("The Company it is for.")),
        ("expectedCloseDate", local_date().optional()),
        ("source", source().optional()),
        ("probability", probability().optional()),
        ("followerIds", z::array(ID.clone()).max(100).optional().describe("Users who follow it: each gets a Notification and hears about changes to it.")),
        ("fields", z::record(z::string(), z::unknown()).optional().describe("Custom field values by key.")),
        ("tags", z::array(z::string()).optional()),
    ]
}

pub fn new_contact() -> Schema {
    z::object([
        ("firstName", z::string().trim().max(200).optional()),
        ("lastName", z::string().trim().max(200).optional()),
        ("email", z::string().trim().max(320).optional()),
        ("phone", z::string().trim().max(40).optional()),
    ])
    .refine(
        |c: &Value| ["firstName", "lastName", "email", "phone"].iter().any(|k| c.get(*k).and_then(Value::as_str).is_some_and(|s| !s.is_empty())),
        "Give the new Contact a name, an email or a phone.",
    )
}

pub fn new_contact_input(c: &Value) -> Map<String, Value> {
    let mut out = Map::new();
    if let Some(map) = c.as_object() {
        for (k, v) in map {
            if let Some(s) = v.as_str() {
                if !s.is_empty() {
                    out.insert(k.clone(), Value::String(s.to_owned()));
                }
            }
        }
    }
    out
}

pub fn stage_total() -> Schema {
    z::object([("stageId", ID.clone()), ("count", z::number().int()), ("total", money_total().optional())])
}

pub fn add_panel() -> Schema {
    z::object([("pipelineId", ID.clone()), ("fields", z::array(z::object([("key", z::string()), ("required", z::boolean())])))])
}

pub fn forecast_month() -> Schema {
    z::object([("month", z::bounded_month()), ("open", money_total()), ("weighted", money_total()), ("won", money_total())])
}

pub fn status_total() -> Schema {
    z::object([("count", z::number().int()), ("total", money_total())])
}

pub fn risk_tier() -> Schema {
    z::object([
        ("count", z::number().int()),
        ("value", money_total()),
        (
            "opportunities",
            z::array(z::object([
                ("id", ID.clone()),
                ("name", z::string()),
                ("slips", z::number().int().optional()),
                ("daysInStage", z::number().int()),
                ("overdue", z::boolean().optional()),
            ])),
        ),
    ])
}

pub fn fix_group() -> Schema {
    z::object([("count", z::number().int()), ("opportunities", z::array(z::object([("id", ID.clone()), ("name", z::string())])))])
}

pub fn import_job() -> Schema {
    let mut fields: Vec<(&str, Schema)> = vec![("id", ID.clone()), ("status", z::enumeration(&["queued", "running", "finished", "cancelled"]))];
    fields.extend(import_counts());
    fields.push(("contactsAdded", z::number().int()));
    fields.push(("rejectedFileId", ID.clone().nullable()));
    fields.push((
        "results",
        z::array(z::object([
            ("row", z::number().int()),
            ("outcome", IMPORT_OUTCOME.clone()),
            ("opportunityId", ID.clone().nullable()),
            ("contactId", ID.clone().nullable()),
            ("reason", z::string().nullable()),
        ]))
        .optional(),
    ));
    z::object(fields)
}

pub fn pipeline_delete_result() -> Schema {
    z::object([
        ("pipeline", pipeline()),
        ("opportunities", z::number().int()),
        ("usedBy", z::array(z::object([("kind", z::string()), ("id", ID.clone()), ("name", z::string())]))),
        ("deleted", z::boolean()),
    ])
}

pub fn smart_tag() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("version", z::number().int()),
        ("name", z::string()),
        ("description", z::string()),
        ("color", z::string().describe("blue, green, orange, teal, pink or sand.")),
        ("pipelineId", ID.clone().nullable().describe("The one pipeline it applies to; null for every pipeline.")),
        ("filter", FILTER.clone().describe("The rule: the Opportunities matching it carry the smart tag. Money is in millionths, as it is kept.")),
        ("deletedAt", instant().nullable()),
    ])
}
