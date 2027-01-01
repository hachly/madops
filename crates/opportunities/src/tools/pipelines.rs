// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, NeedsPerson};
use madops_base::ids::new_id;
use madops_base::json::{iso_ms, js_cmp, js_number, same_value};
use madops_base::record::{
    EXAMPLE_ID, ID, Place, SaveOptions, StateChange, WORKFLOW_USAGE, configuration, db_of, find_records, invalid, json_object, one, place_of, record_lines, record_tool,
    require_staff, rows, save_states, state_of, text, workflows_using,
};
use madops_base::shared::js;
use madops_base::error::ToolError;
use madops_base::tool::{ActionClass, Permission, RoleAction, SensitiveKind, Sensitivity, TakesAway, Tool, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::opportunity::move_to_stages;
use crate::schemas::{pipeline, pipeline_delete_result, stage_input};
use crate::store::{
    MODULE, PipelineRow, PipelineState, StageRow, admin_here, fixed_defs, insert_pipeline, load_pipelines, log_pipeline, pipeline_out, sees_pipeline, visible_pipeline,
    write_pipeline,
};
use madops_base::json::list_of;
use madops_base::json::text_of as str_of;

const SETTINGS: Permission = Permission { module: MODULE, action: RoleAction::ManageSettings };
const AGENT_PIPELINE_LIMIT: usize = 20;

fn checked_stages(given: &[Value], current: &[StageRow]) -> Result<Vec<StageRow>, ToolError> {
    if given.is_empty() {
        return Err(invalid("stages", "A pipeline needs at least one stage."));
    }
    let mut seen: HashSet<String> = HashSet::new();
    let mut ids: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for (i, s) in given.iter().enumerate() {
        let name = js::trim(s.get("name").and_then(Value::as_str).unwrap_or("")).to_owned();
        let key = js::to_lower(&name);
        if seen.contains(&key) {
            return Err(invalid(format!("stages.{i}.name"), format!("Two stages are named \"{name}\"; stage names are unique within a pipeline.")));
        }
        seen.insert(key);
        if let Some(p) = s.get("probability").and_then(Value::as_f64) {
            if !(0.0..=100.0).contains(&p) || !p.is_finite() {
                return Err(invalid(format!("stages.{i}.probability"), format!("A win probability runs from 0 to 100; {} is outside it.", js_number(p))));
            }
        }
        let id = s.get("id").and_then(Value::as_str);
        let existing = id.and_then(|id| current.iter().find(|c| c.id == id));
        if let Some(id) = id {
            if existing.is_none() {
                return Err(invalid(format!("stages.{i}.id"), format!("There is no stage {id} in this pipeline; leave the id out to add a stage.")));
            }
            if ids.contains(id) {
                return Err(invalid(format!("stages.{i}.id"), format!("The stage {id} is given twice.")));
            }
            ids.insert(id.to_owned());
        }
        out.push(StageRow {
            id: id.map_or_else(new_id, str::to_owned),
            name,
            color: match s.get("color") {
                None => existing.map_or(Value::Null, |e| e.color.clone()),
                Some(c) => c.clone(),
            },
            probability: match s.get("probability") {
                None => existing.map_or(Value::Null, |e| e.probability.clone()),
                Some(p) => p.clone(),
            },
            in_reports: match s.get("inReports").and_then(Value::as_bool) {
                Some(b) => b,
                None => existing.is_none_or(|e| e.in_reports),
            },
            won: s.get("won").and_then(Value::as_bool).unwrap_or_else(|| existing.is_some_and(|e| e.won)),
        });
    }
    Ok(out)
}

async fn held_by_stage(db: &Db, place: &Place, pipeline_id: &str) -> Result<HashMap<String, Vec<String>>, Error> {
    let found = rows(
        db,
        "SELECT id, stage_id FROM opportunities WHERE sub_account_id = $1 AND account_id = $2 AND pipeline_id = $3 ORDER BY id",
        &[text(&place.sub_account_id), text(&place.account_id), text(pipeline_id)],
    )
    .await?;
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    for row in found {
        out.entry(row.string("stage_id")).or_default().push(row.string("id"));
    }
    Ok(out)
}

pub async fn live_opportunities(db: &Db, place: &Place, pipeline_id: &str) -> Result<Vec<String>, Error> {
    let found = rows(
        db,
        "SELECT o.id FROM opportunities o JOIN records r ON r.sub_account_id = o.sub_account_id AND r.account_id = o.account_id AND r.id = o.id
       WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.pipeline_id = $3 AND r.deleted_at IS NULL ORDER BY o.id",
        &[text(&place.sub_account_id), text(&place.account_id), text(pipeline_id)],
    )
    .await?;
    Ok(found.iter().map(|r| r.string("id")).collect())
}

fn reordered(live: &[&PipelineRow], id: &str, place: i64) -> (bool, HashMap<String, i64>) {
    let others: Vec<&&PipelineRow> = live.iter().filter(|p| p.id != id).collect();
    let at = usize::try_from(place.max(0)).unwrap_or(usize::MAX).min(others.len());
    let mut order: Vec<String> = others[..at].iter().map(|p| p.id.clone()).collect();
    order.push(id.to_owned());
    order.extend(others[at..].iter().map(|p| p.id.clone()));
    let moved = order.iter().enumerate().any(|(i, pid)| live.get(i).map(|p| &p.id) != Some(pid));
    (moved, order.into_iter().enumerate().map(|(i, pid)| (pid, i as i64)).collect())
}

fn event(ctx: &Ctx, type_: &str, pipeline_id: &str, data: Value) {
    let mut out = json_object(&json!({ "pipelineId": pipeline_id }));
    for (k, v) in json_object(&data) {
        out.insert(k, v);
    }
    ctx.activity.event(BusinessEventInput::new(type_, out));
}

fn names_of(stages: &[StageRow]) -> String {
    stages.iter().map(|s| s.name.clone()).collect::<Vec<_>>().join(", ")
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let stages = checked_stages(&list_of(&input, "stages"), &[])?;
    let last = one(
        db,
        "SELECT max(position) AS n FROM pipelines WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL",
        &[text(&place.sub_account_id), text(&place.account_id)],
    )
    .await?;
    let n = last.and_then(|r| r.i64("n")).unwrap_or(-1);
    let id = new_id();
    let state = PipelineState { name: str_of(&input, "name").to_owned(), position: n + 1, stages, visible_to: None, add_panel: None, own_probability: false, deleted_at: None };
    let version = insert_pipeline(db, &place, &id, &state).await?;
    log_pipeline(&ctx, &id, None, (&state, version));
    event(&ctx, "pipelines.created", &id, json!({}));
    Ok(pipeline_out(&PipelineRow { id, version, created_at: ctx.now(), state }))
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let position = input.get("position").and_then(Value::as_i64);
    if position.is_some() {
        rows(db, "SELECT id FROM pipelines WHERE sub_account_id = $1 AND account_id = $2 ORDER BY id FOR UPDATE", &[text(&place.sub_account_id), text(&place.account_id)]).await?;
    }
    let all = if position.is_none() { Vec::new() } else { load_pipelines(db, &place, None, false).await? };
    let p = visible_pipeline(&ctx, &place, str_of(&input, "id"), true, false).await?;
    if let Some(version) = input.get("version").and_then(Value::as_i64) {
        if version != p.version {
            return Err(invalid(
                "version",
                format!("\"{}\" was changed since version {version}: it is now version {}, with the stages {}.", p.state.name, p.version, names_of(&p.state.stages)),
            )
            .into());
        }
    }
    let mut next = p.state.clone();
    if let Some(name) = input.get("name").and_then(Value::as_str) {
        next.name = name.to_owned();
    }
    let order = position.map(|at| {
        let live: Vec<&PipelineRow> = all.iter().filter(|x| x.state.deleted_at.is_none()).collect();
        reordered(&live, &p.id, at)
    });
    let shifted: Vec<&PipelineRow> = match &order {
        Some((true, positions)) => all.iter().filter(|x| x.id != p.id && x.state.deleted_at.is_none() && positions.get(&x.id) != Some(&x.state.position)).collect(),
        _ => Vec::new(),
    };
    if let Some((true, positions)) = &order {
        next.position = positions.get(&p.id).copied().unwrap_or(p.state.position);
    }
    if let Some(own) = input.get("ownProbability").and_then(Value::as_bool) {
        next.own_probability = own;
    }
    let mut moves: Vec<(String, String)> = Vec::new();
    if let Some(given) = input.get("stages").and_then(Value::as_array) {
        next.stages = checked_stages(given, &p.state.stages)?;
        let kept_ids: HashSet<String> = next.stages.iter().map(|s| s.id.clone()).collect();
        let removed: Vec<&StageRow> = p.state.stages.iter().filter(|s| !kept_ids.contains(&s.id)).collect();
        let held = held_by_stage(db, &place, &p.id).await?;
        let move_to = input.get("moveTo").and_then(Value::as_object).cloned().unwrap_or_default();
        for (from, to) in &move_to {
            let to = to.as_str().unwrap_or("");
            if !removed.iter().any(|s| s.id == *from) {
                return Err(invalid(format!("moveTo.{from}"), format!("{from} is not a stage this change removes.")).into());
            }
            if !kept_ids.contains(to) {
                return Err(invalid(format!("moveTo.{from}"), format!("{to} is not a stage the pipeline keeps; choose one of {}.", names_of(&next.stages))).into());
            }
        }
        for stage in removed {
            let ids = held.get(&stage.id).cloned().unwrap_or_default();
            if ids.is_empty() {
                continue;
            }
            let Some(to) = move_to.get(&stage.id).and_then(Value::as_str) else {
                return Err(invalid(
                    "moveTo",
                    format!(
                        "The stage \"{}\" holds {} Opportunit{}; choose a stage to move {} to.",
                        stage.name,
                        ids.len(),
                        if ids.len() == 1 { "y" } else { "ies" },
                        if ids.len() == 1 { "it" } else { "them" }
                    ),
                )
                .with_next("Give moveTo: each removed stage's id with the id of a kept stage.")
                .into());
            };
            for id in ids {
                match moves.iter_mut().find(|(k, _)| *k == id) {
                    Some(slot) => slot.1 = to.to_owned(),
                    None => moves.push((id, to.to_owned())),
                }
            }
        }
    }
    let changed = !same_value(&next.to_json(), &p.state.to_json());
    if !changed && shifted.is_empty() {
        return Ok(kept(&ctx, pipeline_out(&p)));
    }
    if !moves.is_empty() {
        move_to_stages(&ctx, db, &place, &p.id, &next.stages, &moves).await?;
    }
    let version = if changed { write_pipeline(db, &place, &p.id, &next).await? } else { p.version };
    if changed {
        log_pipeline(&ctx, &p.id, Some((&p.state, p.version)), (&next, version));
    }
    for other in &shifted {
        let mut after = other.state.clone();
        if let Some((_, positions)) = &order {
            after.position = positions.get(&other.id).copied().unwrap_or(other.state.position);
        }
        let written = write_pipeline(db, &place, &other.id, &after).await?;
        log_pipeline(&ctx, &other.id, Some((&other.state, other.version)), (&after, written));
    }
    let mut data = json_object(&json!({ "moved": moves.len() }));
    if !shifted.is_empty() {
        data.insert("renumbered".into(), json!(shifted.len()));
    }
    event(&ctx, "pipelines.updated", &p.id, Value::Object(data));
    Ok(pipeline_out(&PipelineRow { version, state: next, ..p }))
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let p = visible_pipeline(&ctx, &place, str_of(&input, "id"), true, false).await?;
    let ids = live_opportunities(db, &place, &p.id).await?;
    if input.get("preview").and_then(Value::as_bool) == Some(true) {
        event(&ctx, "pipelines.delete-previewed", &p.id, json!({ "opportunities": ids.len() }));
        let used: Vec<Value> = workflows_using(&ctx, "pipeline", &p.id).await?.iter().map(|u| u.to_json()).collect();
        return Ok(json!({ "pipeline": pipeline_out(&p), "opportunities": ids.len(), "usedBy": used, "deleted": false }));
    }
    if ids.len() > AGENT_PIPELINE_LIMIT && ctx.not_by_a_person() && !ctx.approved {
        return Err(NeedsPerson {
            kind: SensitiveKind::BulkDelete,
            message: format!("\"{}\" holds {} Opportunities, more than {AGENT_PIPELINE_LIMIT}, so a person must approve deleting it.", p.state.name, ids.len()),
            count: None,
            cost: None,
            later: false,
        }
        .into());
    }
    let at = iso_ms(ctx.now());
    let records = find_records(db, &place, &ids, true).await?;
    let changes: Vec<StateChange> = records.values().map(|record| StateChange { record: record.clone(), next: madops_base::record::SharedState { deleted_at: Some(at.clone()), ..state_of(&record.shared()) } }).collect();
    let none = fixed_defs(Vec::new());
    let lines = save_states(db, &place, &changes, &none, SaveOptions::default()).await?;
    record_lines(&ctx, &lines, None);
    let next = PipelineState { deleted_at: Some(at), ..p.state.clone() };
    let version = write_pipeline(db, &place, &p.id, &next).await?;
    log_pipeline(&ctx, &p.id, Some((&p.state, p.version)), (&next, version));
    event(&ctx, "pipelines.deleted", &p.id, json!({ "opportunities": ids.len() }));
    Ok(json!({ "pipeline": pipeline_out(&PipelineRow { version, state: next, ..p }), "opportunities": ids.len(), "usedBy": [], "deleted": true }))
}

async fn restore(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let p = visible_pipeline(&ctx, &place, str_of(&input, "id"), true, true).await?;
    let found = rows(
        db,
        "SELECT o.id FROM opportunities o JOIN records r ON r.sub_account_id = o.sub_account_id AND r.account_id = o.account_id AND r.id = o.id
           WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.pipeline_id = $3 AND r.deleted_at = $4 ORDER BY o.id",
        &[text(&place.sub_account_id), text(&place.account_id), text(&p.id), Param::from(p.state.deleted_at.clone())],
    )
    .await?;
    let ids: Vec<String> = found.iter().map(|r| r.string("id")).collect();
    let records = find_records(db, &place, &ids, true).await?;
    let changes: Vec<StateChange> = records.values().map(|record| StateChange { record: record.clone(), next: madops_base::record::SharedState { deleted_at: None, ..state_of(&record.shared()) } }).collect();
    let none = fixed_defs(Vec::new());
    let lines = save_states(db, &place, &changes, &none, SaveOptions::default()).await?;
    record_lines(&ctx, &lines, None);
    let next = PipelineState { deleted_at: None, ..p.state.clone() };
    let version = write_pipeline(db, &place, &p.id, &next).await?;
    log_pipeline(&ctx, &p.id, Some((&p.state, p.version)), (&next, version));
    event(&ctx, "pipelines.restored", &p.id, json!({ "opportunities": ids.len() }));
    Ok(pipeline_out(&PipelineRow { version, state: next, ..p }))
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    Ok(pipeline_out(&visible_pipeline(&ctx, &place, str_of(&input, "id"), false, false).await?))
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let admin = admin_here(&ctx, &place).await?;
    let all = load_pipelines(db, &place, None, false).await?;
    let trash = input.get("trash").and_then(Value::as_bool) == Some(true);
    let shown: Vec<Value> = all.iter().filter(|p| p.state.deleted_at.is_some() == trash && sees_pipeline(p, &ctx.visibility, admin)).map(pipeline_out).collect();
    Ok(json!({ "pipelines": shown }))
}

async fn visibility(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let p = visible_pipeline(&ctx, &place, str_of(&input, "id"), true, false).await?;
    let given: Option<Vec<String>> = input.get("userIds").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect());
    let users: Option<Vec<String>> = given.as_ref().map(|list| {
        let mut out: Vec<String> = Vec::new();
        for id in list {
            if !out.contains(id) {
                out.push(id.clone());
            }
        }
        out.sort_by(|a, b| js_cmp(a, b));
        out
    });
    if let (Some(users), Some(given)) = (&users, &given) {
        for (i, user_id) in users.iter().enumerate() {
            let at = given.iter().position(|g| g == user_id).unwrap_or(i);
            require_staff(db, &place, user_id, &format!("userIds.{at}")).await?;
        }
    }
    let before = p.state.clone();
    let next = PipelineState { visible_to: users.clone(), ..before.clone() };
    let before_sorted = before.visible_to.clone().map(|mut v| {
        v.sort_by(|a, b| js_cmp(a, b));
        v
    });
    if same_value(&json!(before_sorted), &json!(users)) {
        return Ok(kept(&ctx, pipeline_out(&p)));
    }
    let version = write_pipeline(db, &place, &p.id, &next).await?;
    log_pipeline(&ctx, &p.id, Some((&before, p.version)), (&next, version));
    event(&ctx, "pipelines.visibility-changed", &p.id, json!({}));
    Ok(pipeline_out(&PipelineRow { version, state: next, ..p }))
}

pub fn tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "pipelines.create",
            title: "Create a pipeline",
            description: "Creates a pipeline, last in the list of pipelines, with a name and its stages in board order, each with a name, an optional colour name, an optional win probability (0 to 100) the forecast weights by, whether it counts in the conversion report (inReports, true unless given) and whether it counts as won (won: an open Opportunity moved there is marked won). Stage names are unique within a pipeline; stages are kept by id.",
            input: z::object([("name", z::string().trim().min(1).max(200)), ("stages", z::array(stage_input()).max(50))]),
            output: pipeline(),
            tables: vec!["pipelines"],
            action_class: ActionClass::Reversible,
            permission: SETTINGS,
            copy: configuration(),
            examples: vec![json!({ "name": "Sales", "stages": [{ "name": "New" }, { "name": "Proposal", "probability": 50 }, { "name": "Negotiation" }] })],
            handler: handler(create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "pipelines.update",
            title: "Change a pipeline",
            description: "Renames a pipeline, moves it to another place in the list of pipelines (position, 0 for first; the others close up around it in the same change), chooses whether its forecast weights by each Opportunity's own win probability (ownProbability), or replaces its stages with a new list in order: give an existing stage's id to keep it (renamed, recoloured, reordered, a new win probability, in or out of reports, counting as won), leave the id out to add one, and leave a stage out to remove it. A removed stage that holds Opportunities needs a kept stage for them in moveTo; the move is part of the same change.",
            input: z::object([
                ("id", ID.clone()),
                ("version", z::number().int().optional().describe("The version you saw; a newer stored version refuses the save.")),
                ("name", z::string().trim().min(1).max(200).optional()),
                ("position", z::number().int().min(0.0).optional().describe("Its place in the list of pipelines, 0 for first; a number past the end puts it last.")),
                ("stages", z::array(stage_input()).max(50).optional()),
                ("moveTo", z::record(z::string(), ID.clone()).optional().describe("For each removed stage that holds Opportunities: the kept stage they move to.")),
                (
                    "ownProbability",
                    z::boolean().optional().describe(
                        "True: the forecast weights each Opportunity by its own win probability (opportunities.update's probability), and by its stage's where it has none. False: by its stage's.",
                    ),
                ),
            ]),
            output: pipeline(),
            tables: vec!["pipelines", "opportunities", "records"],
            action_class: ActionClass::Reversible,
            permission: SETTINGS,
            copy: configuration(),
            examples: vec![json!({ "id": EXAMPLE_ID, "name": "Sales 2027" })],
            handler: handler(update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "pipelines.delete",
            title: "Delete a pipeline",
            description: "Moves a pipeline and its Opportunities to the trash, where they can be restored together for 90 days. preview: true answers what the delete would do (how many Opportunities, and the workflows, forms and Shared items that use it) and changes nothing. For an agent, a pipeline holding more than 20 Opportunities needs a person's approval.",
            input: z::object([("id", ID.clone()), ("preview", z::boolean().default(json!(false)))]),
            output: pipeline_delete_result(),
            tables: vec!["pipelines", "records"],
            action_class: ActionClass::Reversible,
            takes_away: TakesAway::Yes,
            permission: SETTINGS,
            includes: vec![WORKFLOW_USAGE],
            sensitive: Some(Sensitivity { kind: SensitiveKind::BulkDelete, applies_to: Some(Arc::new(|_: &Value| false)), agents_only: false, agents_at_run_time: false }),
            copy: configuration(),
            examples: vec![json!({ "id": EXAMPLE_ID, "preview": true }), json!({ "id": EXAMPLE_ID })],
            handler: handler(remove),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "pipelines.restore",
            title: "Restore a pipeline",
            description: "Brings a pipeline back from the trash with the Opportunities that went there with it, in the stages they were in.",
            input: z::object([("id", ID.clone())]),
            output: pipeline(),
            tables: vec!["pipelines", "records"],
            action_class: ActionClass::Reversible,
            permission: SETTINGS,
            copy: configuration(),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(restore),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "pipelines.get",
            title: "Read a pipeline",
            description: "A pipeline and its stages in board order. One that is deleted, or limited to other Users, is not found.",
            input: z::object([("id", ID.clone())]),
            output: pipeline(),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "pipelines.list",
            title: "List pipelines",
            description: "Use this to see the pipelines and their stages in order, with the ids opportunities.create, opportunities.list and opportunities.move take. trash: true lists deleted ones instead.",
            input: z::object([("trash", z::query_boolean().optional())]),
            output: z::object([("pipelines", z::array(pipeline()))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            examples: vec![json!({}), json!({ "trash": true })],
            mcp_core: true,
            handler: handler(list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "pipelines.visibility.set",
            title: "Limit who sees a pipeline",
            description: "Limits a pipeline to chosen Users, or opens it to every User again with null. Others then see neither the pipeline nor its Opportunities anywhere, except Opportunities they own. Admins always see every pipeline.",
            input: z::object([("id", ID.clone()), ("userIds", z::array(ID.clone()).max(500).nullable())]),
            output: pipeline(),
            tables: vec!["pipelines"],
            action_class: ActionClass::Reversible,
            permission: SETTINGS,
            copy: configuration(),
            examples: vec![json!({ "id": EXAMPLE_ID, "userIds": null })],
            handler: handler(visibility),
            ..Tool::default()
        }),
    ]
}
