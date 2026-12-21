// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use madops_base::context::{ChangeLine, Ctx};
use madops_base::error::{Error, NeedsPerson};
use madops_base::ids::new_id;
use madops_base::json::{iso_ms, stringify};
use madops_base::record::attachments::{CreatedBy, FileOwner, OwnedFile, add_owned_file};
use madops_base::record::exports::{ExportFound, ExportHolds, FindExport, HeldKeys, MadeBy, export_owner};
use madops_base::record::{
    EXAMPLE_ID, ExportCsv, FILTER, ID, ListFields, Place, QueryOptions, Selection, acting_user, check_fields, check_operators, db_of, export_csv, invalid, json_object, list_filter_env,
    not_found, one, place_of, query_records, record_tool, text,
};
use madops_base::tool::{ActionClass, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::deps::Deps;
use crate::store::{KIND, MODULE, load_pipelines};

pub const EXPORT_OWNER: &str = "opportunity-export";

const STANDARD: [&str; 25] = [
    "name",
    "pipelineId",
    "stageId",
    "status",
    "lostReason",
    "value",
    "currency",
    "expectedCloseDate",
    "closedOn",
    "source",
    "contactId",
    "companyId",
    "ownerId",
    "followerIds",
    "tags",
    "createdAt",
    "stageEnteredAt",
    "statusChangedAt",
    "updatedAt",
    "closeDateSlips",
    "closeDateSlipDays",
    "forecastProbability",
    "daysSinceStageChange",
    "daysSinceStatusChange",
    "daysSinceUpdate",
];

fn export_job() -> Schema {
    z::object([("id", ID.clone()), ("status", z::enumeration(&["queued", "running", "finished"])), ("count", z::number().int()), ("fileId", ID.clone().nullable())])
}

fn selection_schema() -> Schema {
    z::union(vec![z::object([("ids", z::array(ID.clone()).max(100_000))]), z::object([("filter", FILTER.clone())])])
}

struct FindOpportunityExport;

#[async_trait]
impl FindExport for FindOpportunityExport {
    async fn find(&self, ctx: &Ctx, place: &Place, owner_id: &str) -> Result<Option<ExportFound>, Error> {
        let job = one(
            db_of(ctx)?,
            "SELECT created_by_kind, created_by_id, created_for, columns FROM opportunity_exports WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            &[text(&place.sub_account_id), text(&place.account_id), text(owner_id)],
        )
        .await?;
        let Some(job) = job else { return Ok(None) };
        let columns: Vec<String> = job.value("columns").as_array().map_or_else(Vec::new, |a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect());
        let own: Vec<String> = columns.iter().filter(|c| !c.starts_with("linked.")).cloned().collect();
        let contact: Vec<String> = columns.iter().filter_map(|c| c.strip_prefix("linked.contact.")).map(str::to_owned).collect();
        let mut fields = vec![(KIND.to_owned(), HeldKeys::Keys(own))];
        if !contact.is_empty() {
            fields.push(("contact".to_owned(), HeldKeys::Keys(contact)));
        }
        Ok(Some(ExportFound {
            made_by: Some(MadeBy { kind: job.str("created_by_kind"), id: job.str("created_by_id"), for_user: job.str("created_for") }),
            holds: Some(ExportHolds { fields: fields.into_iter().collect(), views: None }),
        }))
    }
}

pub fn export_file_owner() -> Arc<dyn FileOwner> {
    export_owner(MODULE, RoleAction::Export, Arc::new(FindOpportunityExport))
}

async fn start(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let selection = input.get("selection").cloned().unwrap_or(Value::Null);
    let columns: Vec<String> = input.get("columns").and_then(Value::as_array).map_or_else(Vec::new, |a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect());
    let filter = selection.get("filter");
    let ids: Option<Vec<String>> = selection.get("ids").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect());
    let env = list_filter_env(db, &place, KIND, &ctx, ListFields { filter, columns: columns.clone(), ..ListFields::default() }).await?;
    check_fields(&env, filter, &[], &[], "selection.filter")?;
    check_operators(&env, filter, "selection.filter")?;
    for (i, column) in columns.iter().enumerate() {
        if column.starts_with("linked.contact.") {
            check_fields(&env, None, std::slice::from_ref(column), &[], &format!("columns.{i}"))?;
            continue;
        }
        let known = STANDARD.contains(&column.as_str()) || env.defs.iter().any(|d| d.deleted_at.is_none() && &d.key == column);
        if !known || env.hidden.contains(column) {
            return Err(invalid(
                &format!("columns.{i}"),
                format!("There is no field \"{column}\". The standard ones are {}, and linked.contact.name, .email, .phone or .tags; others are custom field keys.", STANDARD.join(", ")),
            )
            .into());
        }
    }
    if ctx.not_by_a_person() && !ctx.approved {
        let options = QueryOptions { filter, ids: ids.clone(), count_only: true, path: Some("selection.filter".to_owned()), ..QueryOptions::default() };
        let found = query_records(db, &env, &ctx.visibility, &options).await?;
        return Err(NeedsPerson {
            kind: SensitiveKind::BulkExport,
            message: format!("This exports {} Opportunities, so a person must approve it.", found.count),
            count: Some(found.count.max(0) as u64),
            cost: None,
            later: false,
        }
        .into());
    }
    let mut names: HashMap<String, HashMap<String, String>> = HashMap::new();
    if columns.iter().any(|c| c == "pipelineId" || c == "stageId") {
        let pipelines = load_pipelines(db, &place, None, false).await?;
        names.insert("pipelineId".into(), pipelines.iter().map(|p| (p.id.clone(), p.state.name.clone())).collect());
        names.insert("stageId".into(), pipelines.iter().flat_map(|p| p.state.stages.iter().map(|s| (s.id.clone(), s.name.clone()))).collect());
    }
    let chosen = match (&ids, filter) {
        (Some(ids), _) => Selection::Ids(ids.clone()),
        (None, Some(filter)) => Selection::Filter(filter),
        (None, None) => Selection::Ids(Vec::new()),
    };
    let exported = export_csv(
        db,
        &env,
        ExportCsv {
            columns: columns.clone(),
            selection: chosen,
            standard: STANDARD.iter().map(|s| (*s).to_owned()).collect(),
            dates: vec!["expectedCloseDate".into(), "closedOn".into()],
            names: Some(names),
            contact_counts: None,
            keep_ids: false,
        },
    )
    .await?;
    let id = new_id();
    let day: String = iso_ms(ctx.now()).chars().take(10).collect();
    let files = deps.files()?;
    let file = add_owned_file(
        db,
        &place,
        files.as_ref(),
        OwnedFile {
            owner_kind: EXPORT_OWNER,
            owner_id: &id,
            name: &format!("opportunities-export-{day}.csv"),
            content_type: "text/csv",
            content: &exported.csv,
            created_by: CreatedBy { kind: ctx.tenant.principal.kind.as_str().to_owned(), id: ctx.tenant.principal.id.clone() },
        },
    )
    .await?;
    db.query(
        "INSERT INTO opportunity_exports (sub_account_id, account_id, id, status, count, columns, selection, file_id, created_by_kind, created_by_id, created_for)
         VALUES ($1, $2, $3, 'finished', $4, $5, $6, $7, $8, $9, $10)",
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(&id),
            text(exported.count.to_string()),
            text(stringify(&json!(columns))),
            text(stringify(&selection)),
            text(&file.id),
            text(ctx.tenant.principal.kind.as_str()),
            text(&ctx.tenant.principal.id),
            madops_base::db::Param::from(acting_user(&ctx.tenant)),
        ],
    )
    .await?;
    ctx.activity.change(ChangeLine::new(
        EXPORT_OWNER,
        &id,
        None,
        Some(json_object(&json!({ "count": exported.count, "columns": columns, "selection": selection, "fileId": file.id, "bytes": exported.csv.len() }))),
        None,
        1,
    ));
    Ok(json!({ "id": id, "status": "finished", "count": exported.count, "fileId": file.id }))
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = input.get("id").and_then(Value::as_str).unwrap_or("");
    if !export_file_owner().can_open(&ctx, &place, id, None).await? {
        return Err(not_found().into());
    }
    let job = one(
        db,
        "SELECT id, status, count, file_id FROM opportunity_exports WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(id)],
    )
    .await?;
    let Some(job) = job else { return Err(not_found().into()) };
    Ok(json!({ "id": job.string("id"), "status": job.string("status"), "count": job.value("count"), "fileId": job.value("file_id") }))
}

pub fn tools(deps: &Arc<Deps>) -> Vec<Tool> {
    let starting = deps.clone();
    vec![
        record_tool(Tool {
            name: "opportunities.export.start",
            title: "Export Opportunities to a CSV file",
            description: "Exports the chosen or filtered Opportunities with the chosen columns (standard fields such as name, stageId, status, value, or custom field keys) to a CSV file, opened through records.files.link. Stages and pipelines are written by name and values in the currency's units. It leaves out Opportunities you may not see and fields your Role hides, and is logged as a bulk export. For agents, every bulk export needs a person's approval.",
            input: z::object([("selection", selection_schema()), ("columns", z::array(z::string()).min(1).max(200))]),
            output: export_job(),
            tables: vec!["opportunity_exports", "owned_files"],
            action_class: ActionClass::Irreversible,
            permission: Permission { module: MODULE, action: RoleAction::Export },
            sensitive: Some(Sensitivity { kind: SensitiveKind::BulkExport, applies_to: None, agents_only: false, agents_at_run_time: true }),
            examples: vec![json!({ "selection": { "filter": { "field": "status", "op": "is", "value": "open" } }, "columns": ["name", "stageId", "value"] })],
            handler: handler(move |input, ctx| start(starting.clone(), input, ctx)),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "opportunities.export.get",
            title: "Read an Opportunity export's progress",
            description: "An export's status, count and file. Only whoever ran it, or an agent acting for the same User, may read it.",
            input: z::object([("id", ID.clone())]),
            output: export_job(),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(get),
            ..Tool::default()
        }),
    ]
}
