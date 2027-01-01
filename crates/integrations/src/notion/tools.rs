// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::Ctx;
use madops_base::db::Row;
use madops_base::error::Error;
use madops_base::record::schemas::json_param;
use madops_base::record::{EXAMPLE_ID, ID, db_of, invalid, list_param, not_found, place_of, record_tool};
use madops_base::tool::{ActionClass, CopyRule, RoleAction, Tool};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use super::api::{self, Database};
use super::{add, columns, database_name};
use crate::Setup;
use crate::connections::{allowed, load};
use crate::hub::Hub;
use crate::steps::{self, Step};
use crate::tools::{permission, problems};

const MOST_COLUMNS: usize = 100;
const MOST_LOOKED_UP: usize = 25;
const EXAMPLE_DATABASE: &str = "1a44be12-0953-4631-b498-9e5817518db8";
const TO_READ: &str = "see its databases";

static ADD: Step = Step {
    tool: "notion.pages.create",
    made: "notion-page",
    event: "integrations.notion.added",
    verb: "add pages",
    again: Err("Notion may already have added this page"),
};

fn matched(value: Schema) -> Schema {
    z::object([("id", z::string().max(200).optional()), ("name", z::string().max(2000)), ("value", value)])
}

fn listed() -> Schema {
    z::object([("id", z::string()), ("name", z::string())])
}

pub fn all(setup: &Setup) -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "notion.databases.list",
            title: "List Notion databases",
            description: "The databases of a Notion connection that this Sub-account may add pages to, by the names they have in Notion now. An Admin allows more with notion.connections.update.",
            input: z::object([("connectionId", ID.clone())]),
            output: z::object([("databases", z::array(listed()))]),
            action_class: ActionClass::Read,
            permission: permission(RoleAction::View),
            copy: CopyRule::not_applicable("A read."),
            examples: vec![json!({"connectionId": EXAMPLE_ID})],
            handler: setup.bind(list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "notion.databases.get",
            title: "Read a Notion database's columns",
            description: "The columns of a Notion database this Sub-account may use that notion.pages.create can fill in, as they are in Notion now: each one's id, name and type, the choices it has, and which one is the page's title. Columns Notion works out itself, and those that point to people, files or other pages, are left out.",
            input: z::object([("connectionId", ID.clone()), ("database", database_name())]),
            output: listed().extend([(
                "columns",
                z::array(z::object([
                    ("id", z::string()),
                    ("name", z::string()),
                    ("type", z::enumeration(&columns::CALLED)),
                    ("title", z::boolean()),
                    ("choices", z::array(z::string())),
                    ("newChoices", z::boolean().describe("Whether a choice it does not have yet is added to it.")),
                ])),
            )]),
            action_class: ActionClass::Read,
            permission: permission(RoleAction::View),
            copy: CopyRule::not_applicable("A read."),
            examples: vec![json!({"connectionId": EXAMPLE_ID, "database": EXAMPLE_DATABASE})],
            handler: setup.bind(get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "notion.pages.check",
            title: "Check a saved Notion page",
            description: "Says what is wrong with a Notion page saved to be added later (a workflow step), as things are set up now: a database this Sub-account may not use, a column renamed or removed in Notion, or a fixed value its column does not take. Merge fields are left to when it runs. Nothing is added.",
            input: z::object([
                ("connectionId", z::string().max(200).optional()),
                ("database", z::string().max(200).optional()),
                ("columns", list_param(json_param(matched(z::unknown().optional()))).optional()),
            ]),
            output: problems(),
            action_class: ActionClass::Read,
            permission: permission(RoleAction::View),
            copy: CopyRule::not_applicable("A check, not configuration."),
            examples: vec![json!({"connectionId": EXAMPLE_ID, "database": EXAMPLE_DATABASE, "columns": [{"name": "Name", "value": "{{contact.name}}"}]})],
            handler: setup.bind(check),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: ADD.tool,
            title: "Add a page to Notion",
            description: "Adds a page to a database the Sub-account's Notion connection allows, and answers the page's link. Each of columns names a column and the value it gets (notion.databases.get lists them); empty values are left out. When a column was renamed or removed in Notion it says which and adds nothing.",
            input: z::object([
                ("connectionId", ID.clone()),
                ("database", database_name()),
                (
                    "columns",
                    z::array(matched(z::unknown().optional().describe("Text, a number, a date, yes or no, or several choices as a list.")))
                        .min(1)
                        .max(MOST_COLUMNS),
                ),
            ]),
            output: z::object([("database", z::string()), ("link", z::string()), ("postedAt", z::bounded_offset_instant())]),
            tables: vec!["integration_results"],
            action_class: ActionClass::Irreversible,
            permission: permission(RoleAction::Send),
            copy: CopyRule::not_applicable("A page, not configuration."),
            checked_by: Some("notion.pages.check"),
            examples: vec![json!({"connectionId": EXAMPLE_ID, "database": EXAMPLE_DATABASE, "columns": [{"name": "Name", "value": "Maria Silva"}, {"name": "Email", "value": "maria@example.com"}]})],
            answer_replay: Some(setup.replay(&ADD)),
            handler: setup.make(&ADD, add),
            ..Tool::default()
        }),
    ]
}

async fn row_of(hub: &Hub, ctx: &Ctx, id: &Value) -> Result<Row, Error> {
    Ok(load(db_of(ctx)?, hub, &place_of(&ctx.tenant)?, id.as_str().unwrap_or_default(), false).await?.ok_or_else(not_found)?)
}

async fn shown(hub: &Arc<Hub>, ctx: &Ctx, row: &Row) -> Result<Vec<Database>, Error> {
    let allowed: Vec<String> = allowed(row).iter().map(|one| one.there().to_owned()).collect();
    let mut all = steps::read(hub, ctx, row, TO_READ, move |hub, tokens| {
        let allowed = allowed.clone();
        async move {
            let Some(mut found) = api::databases(&hub, &tokens.access).await? else { return Ok(None) };
            found.retain(|one| allowed.contains(&one.id));
            let missing: Vec<&String> = allowed.iter().filter(|id| !found.iter().any(|one| one.id == **id)).take(MOST_LOOKED_UP).collect();
            for id in missing {
                let Some(source) = api::source(&hub, &tokens.access, id).await? else { return Ok(None) };
                found.extend(source.map(|(database, _)| database));
            }
            Ok(Some(found))
        }
    })
    .await?;
    all.sort_by_key(|one| one.name.to_lowercase());
    Ok(all)
}

async fn list(hub: Arc<Hub>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = row_of(&hub, &ctx, &input["connectionId"]).await?;
    Ok(json!({"databases": shown(&hub, &ctx, &row).await?}))
}

async fn source(hub: &Arc<Hub>, ctx: &Ctx, row: &Row, id: &str) -> Result<Option<(Database, Value)>, Error> {
    let id = id.to_owned();
    steps::read(hub, ctx, row, TO_READ, move |hub, tokens| {
        let id = id.clone();
        async move { api::source(&hub, &tokens.access, &id).await }
    })
    .await
}

async fn get(hub: Arc<Hub>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = row_of(&hub, &ctx, &input["connectionId"]).await?;
    let asked = steps::place_in(&row, input["database"].as_str().unwrap_or_default()).map_err(|problem| invalid("database", problem))?;
    let (database, found) = source(&hub, &ctx, &row, asked.there()).await?.ok_or_else(|| api::gone(None))?;
    let mut columns = columns::read(&found);
    columns.sort_by_key(|one| !one.is_title());
    Ok(json!({"id": database.id, "name": database.name, "columns": columns.iter().filter_map(columns::Column::out).collect::<Vec<_>>()}))
}

async fn check(hub: Arc<Hub>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let known = steps::check(hub.clone(), "", input.clone(), ctx.clone()).await?;
    let fixed = |key: &str| input[key].as_str().is_some_and(|value| !value.contains("{{"));
    if known["problems"] != json!([]) || !fixed("connectionId") || !fixed("database") || ID.parse(&input["connectionId"]).is_err() {
        return Ok(known);
    }
    let id = input["connectionId"].as_str().unwrap_or_default();
    let Some(row) = load(db_of(&ctx)?, &hub, &place_of(&ctx.tenant)?, id, false).await? else { return Ok(known) };
    let Ok(asked) = steps::place_in(&row, input["database"].as_str().unwrap_or_default()) else { return Ok(known) };
    let Ok(found) = source(&hub, &ctx, &row, asked.there()).await else { return Ok(known) };
    let Some((database, found)) = found else {
        return Ok(json!({"problems": [{"path": "database", "message": api::gone(None).to_string()}]}));
    };
    let wrong = columns::fill(&columns::read(&found), &input["columns"], &database.name, true).err().unwrap_or_default();
    Ok(json!({"problems": wrong.iter().map(|one| json!({"path": format!("columns.{}", one.index), "message": one.message})).collect::<Vec<_>>()}))
}
