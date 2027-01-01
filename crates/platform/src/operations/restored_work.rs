// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{BusinessEventInput, Ctx};
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::json::iso_ms;
use madops_base::record::{db_of, invalid, rows};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::store::by_definer;
use crate::util::{EXAMPLE_ID, defaults, id, instant, platform_tool};

fn item() -> z::Schema {
    z::object([
        ("id", z::guid()),
        ("subAccountId", id()),
        ("kind", z::enumeration(&["send", "step", "due"])),
        ("what", z::string()),
        ("charges", z::boolean()),
        ("restoredAt", instant()),
    ])
}

fn choose() -> z::Schema {
    z::object([("ids", z::array(z::guid()).min(1).max(1000).optional()), ("all", z::boolean().optional())])
}

fn chosen(input: &Value) -> Result<Option<Vec<String>>, Error> {
    let all = input.get("all") == Some(&Value::Bool(true));
    let ids = input.get("ids").and_then(Value::as_array);
    if all && ids.is_some() {
        return Err(invalid("ids", "Name the items, or choose all, not both.").into());
    }
    if !all && ids.is_none() {
        return Err(invalid("ids", "Name the items to act on, or choose all.").into());
    }
    Ok(if all { None } else { ids.map(|ids| ids.iter().filter_map(Value::as_str).map(str::to_owned).collect()) })
}

async fn list_handler(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let found = rows(
        db_of(&ctx)?,
        "SELECT id, sub_account_id, kind, what, charges, restored_at FROM engine.restored_work
          WHERE account_id = tenancy.account_id() AND sub_account_id = ANY ((SELECT tenancy.sub_account_ids())::uuid[])
          ORDER BY restored_at, kind, id LIMIT 1000",
        &[],
    )
    .await?;
    let items: Vec<Value> = found
        .iter()
        .map(|r| {
            json!({
                "id": r.string("id"),
                "subAccountId": r.string("sub_account_id"),
                "kind": r.string("kind"),
                "what": r.string("what"),
                "charges": r.bool("charges"),
                "restoredAt": r.ms("restored_at").map(iso_ms),
            })
        })
        .collect();
    Ok(json!({ "items": items }))
}

async fn act(input: &Value, ctx: &Ctx, function: &str, event: &str) -> Result<i64, Error> {
    let ids = chosen(input)?;
    let all = ids.is_none();
    let found = db_of(ctx)?.query(&format!("SELECT engine.{function}($1::uuid[]) AS n"), &[Param::from(ids)]).await.map_err(|error| by_definer(error, "ids"))?;
    let count = found.first().and_then(|r| r.i64("n")).unwrap_or(0);
    if count == 0 {
        ctx.activity.keep();
    } else {
        let mut data = Map::new();
        data.insert("count".into(), json!(count));
        data.insert("all".into(), json!(all));
        ctx.activity.event(BusinessEventInput::new(event, data));
    }
    Ok(count)
}

async fn resume_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let resumed = act(&input, &ctx, "restored_work_resume", "restored-work.resumed").await?;
    Ok(json!({ "resumed": resumed }))
}

async fn drop_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let dropped = act(&input, &ctx, "restored_work_drop", "restored-work.dropped").await?;
    Ok(json!({ "dropped": dropped }))
}

pub fn tools() -> Vec<Tool> {
    let manage = Permission { module: "settings", action: RoleAction::ManageSettings };
    vec![
        platform_tool(Tool {
            name: "restored-work.list",
            title: "List work a restore brought back",
            description: "Lists the sends, workflow steps and reminders a restore of this Sub-account brought back from a backup, held so nothing runs on its own: each says what it would do and whether it charges the Wallet. Resume or drop each.",
            input: z::object([]),
            output: z::object([("items", z::array(item()))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: manage,
            examples: vec![json!({})],
            handler: handler(list_handler),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "restored-work.resume",
            title: "Resume work a restore brought back",
            description: "Puts held sends, workflow steps or reminders a restore brought back into their queues, due now: a send checks consent and charges as it leaves, as any send does. Name them, or choose all of them here.",
            input: choose(),
            output: z::object([("resumed", z::number().int())]),
            tables: vec!["engine.restored_work", "engine.dispatch", "engine.pending", "engine.scheduled_event", "engine.event_retry", "engine.held_event"],
            action_class: ActionClass::Irreversible,
            permission: manage,
            examples: vec![json!({ "ids": [EXAMPLE_ID] })],
            handler: handler(resume_handler),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "restored-work.drop",
            title: "Drop work a restore brought back",
            description: "Drops held sends, workflow steps or reminders a restore brought back: they never run. Name them, or choose all of them here.",
            input: choose(),
            output: z::object([("dropped", z::number().int())]),
            tables: vec!["engine.restored_work"],
            action_class: ActionClass::Irreversible,
            permission: manage,
            examples: vec![json!({ "ids": [EXAMPLE_ID] })],
            handler: handler(drop_handler),
            ..defaults()
        }),
    ]
}
