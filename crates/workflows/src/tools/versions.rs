// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{Ctx, kept};
use madops_base::error::{Error, ToolError};
use madops_base::record::util::{ACCOUNT_PLAN_LIMIT, EXAMPLE_ID};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolScope, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::contracts::recorded_contracts;
use crate::definition::{compare, same, steps_of, triggers_of};
use crate::publishing::undated_once_warnings;
use crate::schemas::{id, problem, version, version_summary as version_summary_schema, workflow};
use crate::store::{Change, db_of, invalid, parse_definition_value, save_workflow, scope_of, version_of, version_summary, versions_of, workflow_or_404};
use crate::tools::common::{MODULE, workflow_tool};
use crate::tools::workflows::{PUBLISHES, PublishFrom, publish_row, show};

fn no_version(path: &str, number: i64) -> ToolError {
    invalid(path, format!("This workflow has no version {number}."))
}

fn str_of<'a>(input: &'a Value, key: &str) -> &'a str {
    input.get(key).and_then(Value::as_str).unwrap_or("")
}

fn number_of(input: &Value, key: &str) -> i64 {
    input.get(key).and_then(Value::as_f64).unwrap_or(0.0) as i64
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let row = workflow_or_404(db, &scope_of(&ctx), str_of(&input, "workflowId"), false, false).await?;
    let versions: Vec<Value> = versions_of(db, &row.account_id, &row.id).await?.iter().map(version_summary).collect();
    Ok(json!({ "versions": versions, "live": row.live_version }))
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let row = workflow_or_404(db, &scope_of(&ctx), str_of(&input, "workflowId"), false, false).await?;
    let number = number_of(&input, "number");
    let Some(found) = version_of(db, &row.account_id, &row.id, number).await? else { return Err(no_version("number", number).into()) };
    let definition = parse_definition_value(&found.definition)?;
    let mut out = version_summary(&found).as_object().cloned().unwrap_or_default();
    out.insert("workflowId".into(), json!(row.id));
    out.insert("definition".into(), definition.clone());
    out.insert("pins".into(), found.pins.clone());
    out.insert("contracts".into(), Value::Object(recorded_contracts(&found.contracts, &definition)));
    Ok(Value::Object(out))
}

async fn compare_versions(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let row = workflow_or_404(db, &scope_of(&ctx), str_of(&input, "workflowId"), false, false).await?;
    let from_number = number_of(&input, "from");
    let Some(from) = version_of(db, &row.account_id, &row.id, from_number).await? else { return Err(no_version("from", from_number).into()) };
    let to_number = number_of(&input, "to");
    let Some(to) = version_of(db, &row.account_id, &row.id, to_number).await? else { return Err(no_version("to", to_number).into()) };
    let mut out = Map::new();
    out.insert("from".into(), version_summary(&from));
    out.insert("to".into(), version_summary(&to));
    if let Value::Object(changes) = compare(&parse_definition_value(&from.definition)?, &parse_definition_value(&to.definition)?) {
        out.extend(changes);
    }
    Ok(Value::Object(out))
}

async fn restore(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let row = workflow_or_404(db, &scope_of(&ctx), str_of(&input, "workflowId"), true, false).await?;
    let number = number_of(&input, "number");
    let Some(found) = version_of(db, &row.account_id, &row.id, number).await? else { return Err(no_version("number", number).into()) };
    let definition = parse_definition_value(&found.definition)?;
    let draft = parse_definition_value(&row.draft)?;
    if same(Some(&definition), Some(&draft)) {
        return Ok(kept(&ctx, show(&ctx, &row).await?));
    }
    let mut revisions = Map::new();
    for item in steps_of(&definition).iter().chain(triggers_of(&definition).iter()) {
        revisions.insert(item.get("id").and_then(Value::as_str).unwrap_or("").to_owned(), json!(row.revision + 1));
    }
    let next = save_workflow(&ctx, &row, Change { draft: Some(definition), step_revisions: Some(Value::Object(revisions)), revise: true, ..Change::default() }).await?;
    show(&ctx, &next).await
}

async fn rollback(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let row = workflow_or_404(db, &scope_of(&ctx), str_of(&input, "workflowId"), true, false).await?;
    let number = number_of(&input, "number");
    let Some(old) = version_of(db, &row.account_id, &row.id, number).await? else { return Err(no_version("number", number).into()) };
    if row.live_version == Some(number) {
        let out = json!({ "workflow": show(&ctx, &row).await?, "version": version_summary(&old), "warnings": [] });
        return Ok(kept(&ctx, out));
    }
    let definition = parse_definition_value(&old.definition)?;
    let contracts = Value::Object(recorded_contracts(&old.contracts, &definition));
    let (next, summary) = publish_row(&ctx, &row, Some(PublishFrom { definition: definition.clone(), copied_from: old.number, pins: old.pins.clone(), contracts })).await?;
    Ok(json!({ "workflow": show(&ctx, &next).await?, "version": summary, "warnings": undated_once_warnings(&ctx, &definition).await? }))
}

pub fn tools() -> Vec<Tool> {
    let list_tool = workflow_tool(Tool {
        name: "workflows.versions.list",
        title: "List Workflow versions",
        description: "Every published version of a workflow, newest first, with who published it, when and how.",
        input: z::object([("workflowId", id())]),
        output: z::object([("versions", z::array(version_summary_schema())), ("live", z::number().int().nullable())]),
        scope: ToolScope::Either,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({ "workflowId": EXAMPLE_ID })],
        handler: handler(list),
        ..Tool::default()
    });
    let get_tool = workflow_tool(Tool {
        name: "workflows.versions.get",
        title: "Read a Workflow version",
        description: "One published version: its definition, what it pins, and who published it.",
        input: z::object([("workflowId", id()), ("number", z::coerce_number().int())]),
        output: version(),
        scope: ToolScope::Either,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({ "workflowId": EXAMPLE_ID, "number": 1 })],
        handler: handler(get),
        ..Tool::default()
    });
    let compare_tool = workflow_tool(Tool {
        name: "workflows.versions.compare",
        title: "Compare two versions",
        description: "The steps added, removed and changed between two versions, with the fields that changed.",
        input: z::object([("workflowId", id()), ("from", z::coerce_number().int()), ("to", z::coerce_number().int())]),
        output: z::object([
            ("from", version_summary_schema()),
            ("to", version_summary_schema()),
            ("added", z::array(z::object([("stepId", z::string()), ("kind", z::string())]))),
            ("removed", z::array(z::object([("stepId", z::string()), ("kind", z::string())]))),
            ("changed", z::array(z::object([("stepId", z::string()), ("kind", z::string()), ("fields", z::array(z::string()))]))),
        ]),
        scope: ToolScope::Either,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({ "workflowId": EXAMPLE_ID, "from": 1, "to": 2 })],
        handler: handler(compare_versions),
        ..Tool::default()
    });
    let restore_tool = workflow_tool(Tool {
        name: "workflows.versions.restore",
        title: "Restore a version into the draft",
        description: "Puts an earlier version's definition into the draft, replacing any unpublished changes (undo brings them back); the live version stays until the draft is published.",
        input: z::object([("workflowId", id()), ("number", z::number().int()), ("confirm", z::boolean().default(false))]),
        output: workflow(),
        scope: ToolScope::Either,
        tables: vec!["workflows"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        examples: vec![json!({ "workflowId": EXAMPLE_ID, "number": 1 })],
        handler: handler(restore),
        ..Tool::default()
    });
    let rollback_tool = workflow_tool(Tool {
        name: "workflows.rollback",
        title: "Roll back to a version",
        description: "Makes an earlier version live again as a new version that copies it; running Enrollments keep their version. It is a publish: it needs the right to publish, and the version passes every check a publish makes, with the publisher's rights for each step. An internal assistant's rollback waits for a person's approval.",
        input: z::object([("workflowId", id()), ("number", z::number().int())]),
        output: z::object([("workflow", workflow()), ("version", version_summary_schema()), ("warnings", z::array(problem()))]),
        scope: ToolScope::Either,
        tables: vec!["workflows", "workflow_versions", "workflow_attention"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Publish },
        sensitive: Some(PUBLISHES),
        includes: vec!["settings.get", ACCOUNT_PLAN_LIMIT],
        examples: vec![json!({ "workflowId": EXAMPLE_ID, "number": 1 })],
        handler: handler(rollback),
        ..Tool::default()
    });
    vec![list_tool, get_tool, compare_tool, restore_tool, rollback_tool]
}
