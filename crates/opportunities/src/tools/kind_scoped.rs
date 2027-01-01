// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::Arc;

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::record::{
    AGENT_BULK_LIMIT, AGENT_PRINCIPALS, EXAMPLE_ID, FILTER, FOLLOWERS_OUT, ID, OWNER_OUT, PRINCIPAL_REF, PURPOSE, RECORD_ID, RECORD_KIND, TAG, USER_ID, db_of, find_records,
    follow_on_records, json_param, not_found, place_of, record_tool, rows, text,
};
use madops_base::tool::{ActionClass, Permission, RoleAction, SensitiveKind, Sensitivity, TakesAway, Tool, UndoRule, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::nested::call_tool;
use crate::store::{KIND, MODULE};

fn selection() -> Schema {
    z::union(vec![z::object([("ids", z::array(ID.clone()))]), z::object([("filter", FILTER.clone())]), z::object([("smartListId", ID.clone())])])
}

fn bulk_action() -> Schema {
    z::discriminated_union(
        "type",
        vec![
            z::object([("type", z::literal("tags.add")), ("tags", z::array(z::string()).min(1))]),
            z::object([("type", z::literal("tags.remove")), ("tags", z::array(z::string()).min(1))]),
            z::object([("type", z::literal("update")), ("field", z::string()), ("value", z::unknown())]),
            z::object([("type", z::literal("delete"))]),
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

fn bulk_job() -> Schema {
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
        ("waitingFor", z::object([("kind", z::enumeration(&["schedule", "batch", "wallet", "cap", "approval", "paused"])), ("detail", z::string())]).nullable().optional()),
        ("replied", z::number().int().optional()),
        ("underWay", z::number().int().optional().describe("How many of a send's done messages are still to go out.")),
        ("source", z::object([("module", z::string()), ("id", ID.clone())]).nullable().optional()),
    ])
}

fn bulk_result() -> Schema {
    z::object([("recordId", ID.clone()), ("outcome", z::enumeration(&["done", "skipped", "failed", "not-started", "conflict"])), ("reason", z::string().nullable())])
}

fn hh_mm() -> Schema {
    z::string().regex(r"^([01]\d|2[0-3]):[0-5]\d$", Some("A time of day written HH:MM."))
}

fn send_window() -> Schema {
    z::object([
        ("days", z::array(z::number().int().min(0).max(6)).min(1).max(7).describe("The weekdays it may send on: 0 Sunday to 6 Saturday.")),
        ("opens", hh_mm()),
        ("closes", hh_mm()),
        ("timeZone", z::string().min(1).max(64).describe("The IANA time zone its hours are read in (the Sub-account's, as the caller names it).")),
    ])
    .describe("A send goes only inside these hours on these weekdays; a batch due outside waits for the next opening.")
}

fn kind_bulk_input() -> Schema {
    z::object([
        ("selection", selection()),
        ("action", bulk_action()),
        ("batch", z::object([("size", z::number().int().min(1).max(100_000)), ("everyMinutes", z::number().int().min(1).max(366 * 24 * 60))]).optional()),
        ("startAt", z::bounded_offset_instant().optional()),
        ("window", send_window().optional()),
        (
            "zones",
            z::array(z::object([("zone", z::string().min(1).max(64)), ("at", z::bounded_offset_instant().optional()), ("ids", z::array(ID.clone()).min(1).max(100_000))])).max(500).optional(),
        ),
    ])
}

fn destructive(action: &Value) -> bool {
    match action.get("type").and_then(Value::as_str) {
        Some("delete" | "tags.remove") => true,
        Some("update") => action.get("value") == Some(&Value::Null),
        _ => false,
    }
}

fn with_kind(input: Value) -> Value {
    let mut out = input.as_object().cloned().unwrap_or_default();
    out.insert("kind".into(), json!(KIND));
    Value::Object(out)
}

async fn of_kind(ctx: &Ctx, record_id: &str) -> Result<(), Error> {
    let found = find_records(db_of(ctx)?, &place_of(&ctx.tenant)?, &[record_id.to_owned()], false).await?;
    match found.get(record_id) {
        Some(record) if record.kind == KIND => Ok(()),
        _ => Err(not_found().into()),
    }
}

fn id_of(input: &Value, key: &str) -> String {
    input.get(key).and_then(Value::as_str).unwrap_or("").to_owned()
}

async fn start(input: Value, ctx: Ctx) -> Result<Value, Error> {
    call_tool(&ctx, "records.bulk.start", with_kind(input), None).await
}

async fn preview(input: Value, ctx: Ctx) -> Result<Value, Error> {
    call_tool(&ctx, "records.bulk.preview", with_kind(input), None).await
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let job = call_tool(&ctx, "records.bulk.get", input, None).await?;
    if job.get("kind").and_then(Value::as_str) != Some(KIND) {
        return Err(not_found().into());
    }
    Ok(job)
}

async fn cancel(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let job = call_tool(&ctx, "records.bulk.get", json!({ "id": id_of(&input, "id") }), None).await?;
    if job.get("kind").and_then(Value::as_str) != Some(KIND) {
        return Err(not_found().into());
    }
    call_tool(&ctx, "records.bulk.cancel", input, None).await
}

async fn undo(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let lines = rows(
        db,
        "SELECT record_id, bool_and(coalesce(before->>'sharedState', '') = 'true' AND coalesce(after->>'sharedState', '') = 'true'
                   AND (before - 'ownerId' - 'followerIds') = (after - 'ownerId' - 'followerIds')) AS shared
         FROM activity_log_lines WHERE account_id = $1 AND sub_account_id = $2 AND entry_id = $3 GROUP BY record_id",
        &[text(&place.account_id), text(&place.sub_account_id), text(id_of(&input, "entryId"))],
    )
    .await?;
    let ids: Vec<String> = lines.iter().map(|r| r.string("record_id")).collect();
    let found: Vec<_> = find_records(db, &place, &ids, false).await?.into_values().collect();
    let mine: Vec<String> = found.iter().filter(|r| r.kind == KIND).map(|r| r.id.clone()).collect();
    if mine.is_empty() {
        return Err(not_found().into());
    }
    let others: Vec<_> = found.iter().filter(|r| r.kind != KIND).collect();
    if !others.is_empty() {
        let along = follow_on_records(db, &place, KIND, &mine).await?;
        let shared: HashSet<String> = lines.iter().filter(|r| r.bool("shared") == Some(true)).map(|r| r.string("record_id")).collect();
        if others.iter().any(|r| !along.contains(&r.id) || !shared.contains(&r.id)) {
            return Err(not_found().into());
        }
    }
    call_tool(&ctx, "activity-log.undo", input, None).await
}

async fn scoped(name: &'static str, input: Value, ctx: Ctx) -> Result<Value, Error> {
    of_kind(&ctx, &id_of(&input, "recordId")).await?;
    call_tool(&ctx, name, input, None).await
}

fn right(action: RoleAction) -> Permission {
    Permission { module: MODULE, action }
}

pub fn tools() -> Vec<Tool> {
    let bulk = record_tool(Tool {
        name: "opportunities.bulk.start",
        title: "Change many Opportunities at once",
        description: "Use this to tag, untag, set one field on or delete many Opportunities (chosen by id, matching a filter, or a smart list) in a background job, as records.bulk.start does for this kind alone. A caller with a list of tools also needs the one that does the same to one Opportunity, such as opportunities.delete. Follow it with opportunities.bulk.get, which with results names the Activity log entries that undo it.",
        input: kind_bulk_input(),
        output: bulk_job(),
        tables: vec!["bulk_jobs", "bulk_job_items", "asked_selections"],
        action_class: ActionClass::Compensatable,
        takes_away: TakesAway::when(|input| input["action"]["type"] == "delete"),
        permission: right(RoleAction::Edit),
        includes: vec!["records.bulk.start"],
        sensitive: Some(Sensitivity {
            kind: SensitiveKind::BulkDelete,
            applies_to: Some(Arc::new(|input: &Value| {
                destructive(input.get("action").unwrap_or(&Value::Null)) && input.pointer("/selection/ids").and_then(Value::as_array).is_some_and(|ids| ids.len() > AGENT_BULK_LIMIT)
            })),
            agents_only: false,
            agents_at_run_time: true,
        }),
        examples: vec![json!({ "selection": { "filter": { "field": "status", "op": "is", "value": "open" } }, "action": { "type": "tags.add", "tags": ["hot"] } })],
        handler: handler(start),
        ..Tool::default()
    });
    let preview = record_tool(Tool {
        name: "opportunities.bulk.preview",
        title: "Count Opportunities a bulk change would touch",
        description: "How many Opportunities a bulk change would touch (chosen, matching a filter, or a smart list), as records.bulk.preview answers for this kind alone.",
        input: z::object([("selection", json_param(selection())), ("action", json_param(bulk_action()).optional()), ("withIds", z::query_boolean().optional())]),
        output: z::object([("count", z::number().int()), ("recordIds", z::array(z::uuid()).optional())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: right(RoleAction::View),
        includes: vec!["records.bulk.preview"],
        examples: vec![json!({ "selection": { "filter": { "field": "status", "op": "is", "value": "open" } } })],
        handler: handler(preview),
        ..Tool::default()
    });
    let get = record_tool(Tool {
        name: "opportunities.bulk.get",
        title: "Read a bulk change of Opportunities",
        description: "A bulk job on Opportunities: its status and counts, and with results each one's outcome and the job's own Activity log entries (entryIds, newest first): undo each, in that order, with opportunities.undo to take the whole job back. A job on another kind answers not found.",
        input: z::object([("id", ID.clone()), ("results", z::query_boolean().optional())]),
        output: bulk_job().extend([("results", z::array(bulk_result()).optional()), ("entryIds", z::array(ID.clone()).optional())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: right(RoleAction::View),
        includes: vec!["records.bulk.get"],
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(get),
        ..Tool::default()
    });
    let cancel = record_tool(Tool {
        name: "opportunities.bulk.cancel",
        title: "Cancel a bulk change of Opportunities",
        description: "Stops a bulk job on Opportunities between batches, or a scheduled one before it starts, as records.bulk.cancel does. Opportunities already changed keep the change; the rest are listed as not started.",
        input: z::object([("id", ID.clone())]),
        output: bulk_job(),
        tables: vec!["bulk_jobs"],
        action_class: ActionClass::Compensatable,
        takes_away: TakesAway::Yes,
        permission: right(RoleAction::Edit),
        includes: vec!["records.bulk.get", "records.bulk.cancel"],
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(cancel),
        ..Tool::default()
    });
    let undo = record_tool(Tool {
        name: "opportunities.undo",
        title: "Undo a change to Opportunities",
        description: "Undoes one Activity log entry that changed Opportunities as a new entry, as activity-log.undo does. Use it to undo a change made with an opportunities.* tool.",
        input: z::object([("entryId", ID.clone())]),
        output: z::object([("entryId", ID.clone()), ("undoOf", ID.clone()), ("conflicts", z::array(z::object([("recordId", ID.clone()), ("reason", z::string())])))]),
        tables: vec!["activity_log", "record_state", "record_tags", "record_followers", "tags", "field_definitions", "smart_lists", "record_notes", "record_files", "record_links"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("opportunities.undo"),
        permission: right(RoleAction::Edit),
        includes: vec!["activity-log.undo"],
        examples: vec![json!({ "entryId": EXAMPLE_ID })],
        handler: handler(undo),
        ..Tool::default()
    });
    let tags = |add: bool| {
        let name = if add { "opportunities.tags.add" } else { "opportunities.tags.remove" };
        let inner = if add { "records.tags.add" } else { "records.tags.remove" };
        record_tool(Tool {
            name,
            title: if add { "Tag an Opportunity" } else { "Untag an Opportunity" },
            principals: AGENT_PRINCIPALS.to_vec(),
            description: if add { "Use this to add tags to an Opportunity; a new tag name joins the Sub-account's tags." } else { "Use this to take tags off an Opportunity." },
            input: z::object([("recordId", ID.clone()), ("tags", z::array(z::string()).min(1))]),
            output: z::object([("recordId", ID.clone()), ("tags", z::array(TAG.clone()))]),
            tables: if add { vec!["record_tags", "record_state", "tags"] } else { vec!["record_tags", "record_state"] },
            action_class: ActionClass::Reversible,
            permission: right(RoleAction::Edit),
            includes: vec![inner],
            examples: vec![json!({ "recordId": EXAMPLE_ID, "tags": ["hot"] })],
            handler: handler(move |input, ctx| scoped(inner, input, ctx)),
            ..Tool::default()
        })
    };
    let owner = record_tool(Tool {
        name: "opportunities.owner.set",
        title: "Set the owner of an Opportunity",
        description: "Use this to make a staff User (id from users.list) the owner of an Opportunity, or to clear the owner with ownerId null.",
        input: z::object([("recordId", RECORD_ID.clone()), ("ownerId", USER_ID.clone().nullable())]),
        output: OWNER_OUT.clone(),
        tables: vec!["record_state", "record_followers"],
        action_class: ActionClass::Reversible,
        permission: right(RoleAction::Edit),
        includes: vec!["records.owner.set"],
        examples: vec![json!({ "recordId": EXAMPLE_ID, "ownerId": EXAMPLE_ID })],
        handler: handler(|input, ctx| scoped("records.owner.set", input, ctx)),
        ..Tool::default()
    });
    let followers = |add: bool| {
        let name = if add { "opportunities.followers.add" } else { "opportunities.followers.remove" };
        let inner = if add { "records.followers.add" } else { "records.followers.remove" };
        record_tool(Tool {
            name,
            title: if add { "Add followers to an Opportunity" } else { "Remove followers from an Opportunity" },
            description: if add { "Adds staff Users who work in the Sub-account as followers of an Opportunity." } else { "Use this to take staff Users (userIds) off an Opportunity's followers, so they stop getting its Notifications; its other followers stay." },
            input: z::object([("recordId", RECORD_ID.clone()), ("userIds", z::array(USER_ID.clone()).min(1))]),
            output: FOLLOWERS_OUT.clone(),
            tables: vec!["record_followers", "record_state"],
            action_class: ActionClass::Reversible,
            permission: right(RoleAction::Edit),
            includes: vec![inner],
            examples: vec![json!({ "recordId": EXAMPLE_ID, "userIds": [EXAMPLE_ID] })],
            handler: handler(move |input, ctx| scoped(inner, input, ctx)),
            ..Tool::default()
        })
    };
    vec![bulk, preview, get, cancel, undo, tags(true), tags(false), owner, followers(true), followers(false)]
}
