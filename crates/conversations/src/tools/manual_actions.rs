// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::json::iso_ms;
use madops_base::record::util::{EXAMPLE_ID, acting_user};
use madops_base::record::{Place, db_of, invalid, not_found, place_of, record_tool};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::deps::deps_of;
use crate::objects::{MANUAL_ACTION, change_object, load_object, log_object};
use crate::schemas::{id, instant};
use crate::store::{MODULE, sees_contact, visible_sql};
use crate::util::{Row, get, id_of, iso_at, one_of, p, parse_int, rows_of, s};

fn manual_action() -> z::Schema {
    z::object([
        ("id", id()),
        ("contactId", id()),
        ("kind", z::enumeration(&["call", "sms"])),
        ("message", z::string().nullable()),
        ("assigneeId", id().nullable()),
        ("workflowId", id().nullable()),
        ("status", z::enumeration(&["pending", "done", "skipped"])),
        ("doneBy", id().nullable()),
        ("doneAt", instant().nullable()),
        ("createdAt", instant()),
    ])
}

fn action_out(row: &Row) -> Value {
    json!({
        "id": id_of(row),
        "contactId": s(row, "contact_id"),
        "kind": get(row, "kind"),
        "message": get(row, "message"),
        "assigneeId": get(row, "assignee_id"),
        "workflowId": get(row, "workflow_id"),
        "status": get(row, "status"),
        "doneBy": get(row, "done_by"),
        "doneAt": iso_at(row, "done_at"),
        "createdAt": iso_at(row, "created_at").unwrap_or_else(|| iso_ms(0)),
    })
}

async fn live_action(ctx: &Ctx, db: &Db, place: &Place, id: &str) -> Result<Row, Error> {
    let row = load_object(db, place, &MANUAL_ACTION, id, true).await?;
    match row {
        Some(row) if get(&row, "deleted_at").is_null() && sees_contact(ctx, db, place, &s(&row, "contact_id")).await? => Ok(row),
        _ => Err(not_found().into()),
    }
}

fn given(input: &Value, key: &str) -> Option<String> {
    input.get(key).and_then(Value::as_str).map(str::to_owned)
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = given(&input, "contactId").unwrap_or_default();
    if !sees_contact(&ctx, db, &place, &contact_id).await? {
        return Err(not_found().into());
    }
    let kind = given(&input, "kind").unwrap_or_default();
    let message = given(&input, "message");
    if kind == "call" && message.is_some() {
        return Err(invalid("message", "A call has no words to send; leave message out.").into());
    }
    let row = one_of(
        db,
        "INSERT INTO conversation_manual_actions (sub_account_id, account_id, id, contact_id, kind, message, assignee_id, workflow_id, enrollment_id, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) RETURNING *",
        &[
            p(place.sub_account_id.as_str()),
            p(place.account_id.as_str()),
            p(new_id()),
            p(contact_id.as_str()),
            p(kind.as_str()),
            p(message),
            p(given(&input, "assigneeId")),
            p(given(&input, "workflowId")),
            p(given(&input, "enrollmentId")),
            p(iso_ms(deps.now())),
        ],
    )
    .await?
    .ok_or_else(|| Error::other("a new manual action came back empty"))?;
    log_object(&ctx, &MANUAL_ACTION, None, &row);
    Ok(action_out(&row))
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let limit = input.get("limit").and_then(Value::as_f64).map_or(50, |l| l as i64);
    let offset = match given(&input, "cursor") {
        None => Some(0),
        Some(cursor) => parse_int(&cursor),
    };
    let Some(offset) = offset.filter(|o| *o >= 0) else {
        return Err(invalid("cursor", "This cursor is not valid; ask for the first page again.").into());
    };
    let mut params: Vec<Param> = vec![p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(given(&input, "status").unwrap_or_else(|| "pending".to_owned()))];
    let mut conditions = vec![
        "a.sub_account_id = $1".to_owned(),
        "a.account_id = $2".to_owned(),
        "a.status = $3".to_owned(),
        "a.deleted_at IS NULL".to_owned(),
        visible_sql("a.contact_id", &ctx.visibility, &mut params),
    ];
    let push = |params: &mut Vec<Param>, value: String| {
        params.push(p(value));
        format!("${}", params.len())
    };
    if let Some(kind) = given(&input, "kind") {
        conditions.push(format!("a.kind = {}", push(&mut params, kind)));
    }
    if let Some(workflow_id) = given(&input, "workflowId") {
        conditions.push(format!("a.workflow_id = {}", push(&mut params, workflow_id)));
    }
    if let Some(asked) = given(&input, "assigneeId") {
        let who = if asked == "me" { acting_user(&ctx.tenant) } else { Some(asked) };
        conditions.push(match who {
            None => "FALSE".to_owned(),
            Some(who) => format!("a.assignee_id = {}", push(&mut params, who)),
        });
    }
    let found = rows_of(
        db,
        &format!("SELECT a.* FROM conversation_manual_actions a WHERE {} ORDER BY a.created_at, a.id LIMIT {} OFFSET {offset}", conditions.join(" AND "), limit + 1),
        &params,
    )
    .await?;
    let more = found.len() as i64 > limit;
    let actions: Vec<Value> = found.iter().take(limit.max(0) as usize).map(action_out).collect();
    Ok(json!({ "actions": actions, "cursor": if more { Some((offset + limit).to_string()) } else { None } }))
}

async fn settle(input: Value, ctx: Ctx, status: &'static str) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = live_action(&ctx, db, &place, &given(&input, "id").unwrap_or_default()).await?;
    let current = s(&row, "status");
    if current == status {
        return Ok(kept(&ctx, action_out(&row)));
    }
    if current != "pending" {
        let what = if s(&row, "kind") == "call" { "call" } else { "text" };
        return Err(invalid("id", format!("This {what} was already {current}.")).into());
    }
    let mut set = Map::new();
    set.insert("status".into(), json!(status));
    set.insert("done_by".into(), json!(acting_user(&ctx.tenant)));
    set.insert("done_at".into(), json!(iso_ms(deps.now())));
    Ok(action_out(&change_object(&ctx, db, &place, &MANUAL_ACTION, &row, &set).await?))
}

async fn complete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    settle(input, ctx, "done").await
}

async fn skip(input: Value, ctx: Ctx) -> Result<Value, Error> {
    settle(input, ctx, "skipped").await
}

fn edits() -> Permission {
    Permission { module: MODULE, action: RoleAction::Edit }
}

fn settle_tool(name: &'static str, title: &'static str, description: &'static str, handled: madops_base::tool::Handler) -> Tool {
    record_tool(Tool {
        name,
        title,
        description,
        input: z::object([("id", id())]),
        output: manual_action(),
        tables: vec!["conversation_manual_actions"],
        action_class: ActionClass::Reversible,
        permission: edits(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handled,
        ..Tool::default()
    })
}

pub fn tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "conversations.manual-actions.create",
            title: "Queue a manual call or text",
            description: "Use this to queue a call to place or a text to send by hand to a Contact (a workflow's manual action step does), for a User (assigneeId; none: anyone may take it). A text's words are kept as given: a workflow fills its own, and any merge field left fills once when the text is sent.",
            input: z::object([
                ("contactId", id()),
                ("kind", z::enumeration(&["call", "sms"])),
                ("message", z::string().max(10_000.0).optional()),
                ("assigneeId", id().optional()),
                ("workflowId", id().optional()),
                ("enrollmentId", id().optional()),
            ]),
            output: manual_action(),
            tables: vec!["conversation_manual_actions"],
            action_class: ActionClass::Reversible,
            permission: edits(),
            examples: vec![json!({ "contactId": EXAMPLE_ID, "kind": "call" }), json!({ "contactId": EXAMPLE_ID, "kind": "sms", "message": "Hi {{contact.first_name|there}}, just checking in." })],
            handler: handler(create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "conversations.manual-actions.list",
            title: "List manual calls and texts",
            description: "Use this to see the calls and texts waiting to be done by hand (pending by default, oldest first), optionally of one kind, workflow or User (assigneeId, or 'me'), for the Contacts the caller sees.",
            input: z::object([
                ("status", z::enumeration(&["pending", "done", "skipped"]).optional()),
                ("kind", z::enumeration(&["call", "sms"]).optional()),
                ("workflowId", id().optional()),
                ("assigneeId", z::union(vec![id(), z::literal(json!("me"))]).optional()),
                ("cursor", z::string().optional()),
                ("limit", z::coerce_number().int().min(1.0).max(200.0).optional()),
            ]),
            output: z::object([("actions", z::array(manual_action())), ("cursor", z::string().nullable())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            examples: vec![json!({}), json!({ "kind": "call", "assigneeId": "me" })],
            handler: handler(list),
            ..Tool::default()
        }),
        settle_tool(
            "conversations.manual-actions.complete",
            "Mark a manual call or text done",
            "Use this once the call was placed or the text sent by hand: it leaves the queue as done, by the caller. Undo puts it back.",
            handler(complete),
        ),
        settle_tool("conversations.manual-actions.skip", "Skip a manual call or text", "Use this to take a call or text out of the queue without doing it. Undo puts it back.", handler(skip)),
    ]
}
