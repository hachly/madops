// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use madops_base::context::{Ctx, kept};
use madops_base::db::Db;
use madops_base::error::{Error, ToolError};
use madops_base::record::util::{ACCOUNT_PLAN_LIMIT, EXAMPLE_ID};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolScope, UndoRule, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::contracts::recorded_contracts;
use crate::definition::{bindings_for, compare, references, same_work};
use crate::points::{Point, point_of, points_of};
use crate::publishing::{undated_once_warnings, with_checks_answered};
use crate::schemas::{definition, id, instant, principal_ref, problem, version, version_summary as version_summary_schema, workflow};
use crate::store::{Change, WorkflowRow, db_of, invalid, parse_definition_value, save_workflow, scope_of, version_of, version_summary, versions_of, workflow_or_404};
use crate::tools::common::{MODULE, workflow_tool};
use crate::tools::workflows::{PUBLISHES, PublishFrom, inside_of, inside_schema, publish_row, require_unlocked, show};
use madops_base::json::text_of as str_of;

fn no_version(path: &str, number: i64) -> ToolError {
    invalid(path, format!("This workflow has no version {number}."))
}

fn number_of(input: &Value, key: &str) -> i64 {
    input.get(key).and_then(Value::as_f64).unwrap_or(0.0) as i64
}

async fn point_or_refuse(db: &Db, row: &WorkflowRow, id: &str) -> Result<Point, Error> {
    point_of(db, row, id).await?.ok_or_else(|| invalid("point", "This workflow has no such saved point. They are kept for 30 days.").into())
}

async fn asked_for(db: &Db, row: &WorkflowRow, input: &Value, key: &str) -> Result<(Value, Value), Error> {
    match (input.get("point").and_then(Value::as_str), input.get(key)) {
        (Some(id), None) => Ok((parse_definition_value(&point_or_refuse(db, row, id).await?.definition)?, Value::Null)),
        (None, Some(_)) => {
            let number = number_of(input, key);
            let Some(found) = version_of(db, &row.account_id, &row.id, number).await? else { return Err(no_version(key, number).into()) };
            Ok((parse_definition_value(&found.definition)?, version_summary(&found)))
        }
        _ => Err(invalid(key, format!("Give either {key}, a version, or point, a saved point.")).into()),
    }
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let row = workflow_or_404(db, &scope_of(&ctx), str_of(&input, "workflowId"), false, false).await?;
    let versions: Vec<Value> = versions_of(db, &row.account_id, &row.id).await?.iter().map(version_summary).collect();
    let draft = parse_definition_value(&row.draft)?;
    let points: Vec<Value> = points_of(db, &row).await?.iter().filter(|point| !same_work(&point.definition, &draft)).map(Point::summary).collect();
    Ok(json!({ "versions": versions, "live": row.live_version, "points": points }))
}

async fn get_point(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let row = workflow_or_404(db, &scope_of(&ctx), str_of(&input, "workflowId"), false, false).await?;
    let point = point_or_refuse(db, &row, str_of(&input, "point")).await?;
    let mut out = point.summary();
    out["workflowId"] = json!(row.id);
    out["definition"] = parse_definition_value(&point.definition)?;
    Ok(out)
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
    let (before, from) = asked_for(db, &row, &input, "from").await?;
    let (after, to) = match input.get("to") {
        Some(to) => asked_for(db, &row, &json!({ "to": to }), "to").await?,
        None => (parse_definition_value(&row.draft)?, Value::Null),
    };
    let mut out = Map::new();
    out.insert("from".into(), from);
    out.insert("to".into(), to);
    if let Value::Object(changes) = compare(&before, &after) {
        out.extend(changes);
    }
    Ok(Value::Object(out))
}

async fn restore(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let row = workflow_or_404(db, &scope_of(&ctx), str_of(&input, "workflowId"), true, false).await?;
    require_unlocked(&row)?;
    let (definition, _) = asked_for(db, &row, &input, "number").await?;
    let draft = parse_definition_value(&row.draft)?;
    if same_work(&definition, &draft) {
        return Ok(kept(&ctx, show(&ctx, &row).await?));
    }
    let mut bindings = row.bindings.clone();
    if input.get("point").is_some() {
        let now = references(&draft);
        let stands: HashSet<String> = references(&definition).into_iter().filter(|r| now.iter().any(|n| n.key == r.key && n.value == r.value)).map(|r| r.key).collect();
        let standing = |b: &Value| stands.contains(str_of(b, "key"));
        bindings.retain(standing);
        bindings.extend(bindings_for(&definition).into_iter().filter(|b| !standing(b)));
    }
    let next = save_workflow(&ctx, &row, Change { draft: Some(definition), replaces: true, bindings: Some(bindings), ..Change::default() }).await?;
    show(&ctx, &next).await
}

async fn rollback(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let row = workflow_or_404(db, &scope_of(&ctx), str_of(&input, "workflowId"), false, false).await?;
    require_unlocked(&row)?;
    let number = number_of(&input, "number");
    let Some(old) = version_of(db, &row.account_id, &row.id, number).await? else { return Err(no_version("number", number).into()) };
    let asked = if row.live_version == Some(number) { Vec::new() } else { vec![(parse_definition_value(&old.definition)?, None)] };
    with_checks_answered(&ctx, &asked, roll_back(&ctx, &row, number)).await
}

async fn roll_back(ctx: &Ctx, seen: &WorkflowRow, number: i64) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let row = workflow_or_404(db, &scope_of(ctx), &seen.id, true, false).await?;
    require_unlocked(&row)?;
    if row.revision != seen.revision {
        return Err(invalid("workflowId", format!("The draft changed while version {number} was being checked, and going back would replace it. Look at the draft, then try again.")).into());
    }
    let Some(old) = version_of(db, &row.account_id, &row.id, number).await? else { return Err(no_version("number", number).into()) };
    if row.live_version == Some(number) {
        let out = json!({ "workflow": show(ctx, &row).await?, "version": version_summary(&old), "warnings": [] });
        return Ok(kept(ctx, out));
    }
    let definition = parse_definition_value(&old.definition)?;
    let contracts = Value::Object(recorded_contracts(&old.contracts, &definition));
    let (next, summary) = publish_row(ctx, &row, Some(PublishFrom { definition: definition.clone(), copied_from: old.number, pins: old.pins.clone(), contracts }), false).await?;
    let mut out = json!({ "workflow": show(ctx, &next).await?, "version": summary, "warnings": undated_once_warnings(ctx, &definition).await? });
    if let Some(inside) = inside_of(db, &next).await? {
        out["inside"] = inside;
    }
    Ok(out)
}

fn point() -> z::Schema {
    z::object([("id", id()), ("editedAt", instant()), ("editedBy", principal_ref()), ("onBehalfOf", id().nullable())])
}

pub fn tools() -> Vec<Tool> {
    let list_tool = workflow_tool(Tool {
        name: "workflows.versions.list",
        title: "List Workflow versions",
        description: "Every published version of a workflow, newest first, with who published it, when and how; and in points the saved points of its draft, which were never published: the draft as somebody left it, kept for 30 days whenever someone else, an AI or a later editing session (after 30 minutes without a change) starts to change it, or something else is put in its place. One that is the same as the draft now is left out.",
        input: z::object([("workflowId", id())]),
        output: z::object([("versions", z::array(version_summary_schema())), ("live", z::number().int().nullable()), ("points", z::array(point()))]),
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
    let point_tool = workflow_tool(Tool {
        name: "workflows.points.get",
        title: "Read a saved point of a draft",
        description: "One saved point of a workflow's draft (workflows.versions.list names them): its definition, and who left the draft like that and when. It was never published and can't be rolled back to; workflows.versions.restore puts it in the draft.",
        input: z::object([("workflowId", id()), ("point", id())]),
        output: point().extend([("workflowId", id()), ("definition", definition())]),
        scope: ToolScope::Either,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({ "workflowId": EXAMPLE_ID, "point": EXAMPLE_ID })],
        handler: handler(get_point),
        ..Tool::default()
    });
    let compare_tool = workflow_tool(Tool {
        name: "workflows.versions.compare",
        title: "Compare two versions",
        description: "The steps added, removed and changed between two versions, with the fields that changed. Give point instead of from to start from a saved point, and leave out to to compare with the draft as it is now.",
        input: z::object([("workflowId", id()), ("from", z::coerce_number().int().optional()), ("point", id().optional()), ("to", z::coerce_number().int().optional())]),
        output: z::object([
            ("from", version_summary_schema().nullable()),
            ("to", version_summary_schema().nullable()),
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
        description: "Puts an earlier version's definition, or a saved point's (point instead of number), into the draft, replacing any unpublished changes (undo or the saved point kept of them brings them back); the live version stays until the draft is published.",
        input: z::object([("workflowId", id()), ("number", z::number().int().optional()), ("point", id().optional()), ("confirm", z::boolean().default(false))]),
        output: workflow(),
        scope: ToolScope::Either,
        tables: vec!["workflows", "workflow_draft_points"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        examples: vec![json!({ "workflowId": EXAMPLE_ID, "number": 1 })],
        handler: handler(restore),
        ..Tool::default()
    });
    let rollback_tool = workflow_tool(Tool {
        name: "workflows.rollback",
        title: "Roll back to a version",
        description: "Makes an earlier version live again as a new version that copies it, and puts it in the draft, replacing any unpublished changes; the people inside go on with it from the step where they are, as when publishing (inside.words says so). It is a publish: it needs the right to publish, and the version passes every check a publish makes, with the publisher's rights for each step. An internal assistant's rollback waits for a person's approval.",
        input: z::object([("workflowId", id()), ("number", z::number().int())]),
        output: z::object([("workflow", workflow()), ("version", version_summary_schema()), ("warnings", z::array(problem())), ("inside", inside_schema().optional())]),
        scope: ToolScope::Either,
        tables: vec!["workflows", "workflow_versions", "workflow_enrollments", "workflow_attention", "workflow_draft_points"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::none("Roll back to the version you want instead."),
        permission: Permission { module: MODULE, action: RoleAction::Publish },
        sensitive: Some(PUBLISHES),
        includes: vec!["settings.get", ACCOUNT_PLAN_LIMIT],
        examples: vec![json!({ "workflowId": EXAMPLE_ID, "number": 1 })],
        handler: handler(rollback),
        ..Tool::default()
    });
    vec![list_tool, get_tool, point_tool, compare_tool, restore_tool, rollback_tool]
}
