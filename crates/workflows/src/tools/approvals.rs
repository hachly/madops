// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use madops_base::context::{Ctx, NestedCallOptions};
use madops_base::db::{Param, Row};
use madops_base::error::{Error, ErrorCode};
use madops_base::js::date_parse;
use madops_base::json::iso_ms;
use madops_base::record::Place;
use madops_base::tool::{ActionClass, Calls, Exposure, Permission, RoleAction, Tool, ToolScope, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::approvals::{APPROVAL_COLUMNS, ApprovalRow, Request, answerers, show_request};
use crate::enrollments::find_enrollments;
use crate::schemas::{id, instant, record_ref};
use crate::store::{db_of, opt_str};
use crate::tools::common::{MODULE, workflow_tool};
use crate::tools::enrollments::IN_REACH;
use crate::tools::running::{SUBJECT_READS, subject_reads};

const STATUSES: [&str; 5] = ["waiting", "approved", "rejected", "expired", "withdrawn"];
pub const HERE: &str = "workflows.approvals.here";

async fn rows_where(ctx: &Ctx, where_: &str, more: &[Param]) -> Result<Vec<Row>, Error> {
    let columns = APPROVAL_COLUMNS.split(", ").map(|c| format!("r.{c}")).collect::<Vec<_>>().join(", ");
    let sql = format!(
        "SELECT {columns}, r.shown, r.created_at, r.decided_at, w.name AS workflow_name, e.status = 'active' AND e.deleted_at IS NULL AND e.current_step_id = r.step_id AS here
           FROM workflow_approval_requests r
           JOIN workflow_enrollments e ON e.sub_account_id = r.sub_account_id AND e.account_id = r.account_id AND e.id = r.enrollment_id
           JOIN workflows w ON w.account_id = r.account_id AND w.id = r.workflow_id
          WHERE r.account_id = $1 AND {IN_REACH} AND {where_}"
    );
    let mut params = vec![Param::from(&ctx.tenant.account_id)];
    params.extend_from_slice(more);
    db_of(ctx)?.query(&sql, &params).await.map_err(Into::into)
}

async fn theirs(ctx: &Ctx, rows: Vec<Row>) -> Result<Vec<Row>, Error> {
    let me = ctx.tenant.principal.on_behalf_of.clone().unwrap_or_else(|| ctx.tenant.principal.id.clone());
    let mut may: HashMap<(String, String), bool> = HashMap::new();
    let mut out = Vec::new();
    for r in rows {
        let row = ApprovalRow::from_row(&r);
        let key = (row.sub_account_id.clone(), row.approver_ids.to_string());
        if !may.contains_key(&key) {
            let place = Place::new(row.sub_account_id.clone(), ctx.tenant.account_id.clone());
            may.insert(key.clone(), answerers(db_of(ctx)?, &place, &crate::js::strings(Some(&row.approver_ids))).await?.contains(&me));
        }
        if may[&key] || row.decided_by.get("id").and_then(Value::as_str) == Some(me.as_str()) {
            out.push(r);
        }
    }
    Ok(out)
}

fn request_of(ctx: &Ctx, r: &Row) -> Request {
    let row = ApprovalRow::from_row(r);
    let past = row.expires_at.as_deref().and_then(date_parse).is_some_and(|at| at <= ctx.now());
    let status = match row.status.as_str() {
        "approved" => "approved",
        "rejected" => "rejected",
        _ if past => "expired",
        "waiting" if r.bool("here") == Some(true) => "waiting",
        _ => "withdrawn",
    };
    Request { workflow_name: r.string("workflow_name"), status, shown: opt_str(r, "shown"), asked_at: opt_str(r, "created_at"), decided_at: opt_str(r, "decided_at"), row }
}

pub async fn shown_one(ctx: &Ctx, id: &str) -> Result<Option<Value>, Error> {
    let rows = theirs(ctx, rows_where(ctx, "r.id = $2", &[Param::from(id)]).await?).await?;
    Ok(shown(ctx, &rows).await?.pop())
}

async fn shown(ctx: &Ctx, rows: &[Row]) -> Result<Vec<Value>, Error> {
    let runs: Vec<String> = rows.iter().map(|r| r.string("enrollment_id")).collect();
    let runs = find_enrollments(db_of(ctx)?, &format!("e.account_id = $1 AND {IN_REACH} AND e.id = ANY ($2::uuid[])"), &[Param::from(&ctx.tenant.account_id), Param::array(&runs)], false).await?;
    let mut out = Vec::new();
    for r in rows {
        let request = request_of(ctx, r);
        let Some(run) = runs.iter().find(|run| run.id == request.row.enrollment_id) else { continue };
        let reads = subject_reads(ctx, run, &request.row).await?;
        out.push(show_request(ctx, &request, run, &reads).await?);
    }
    Ok(out)
}

fn size_of(input: &Value) -> usize {
    input.get("limit").and_then(Value::as_i64).unwrap_or(50).clamp(1, 200) as usize
}

async fn list_here(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let size = size_of(&input);
    let text = |key: &str| input.get(key).and_then(Value::as_str).map(str::to_owned);
    let mut after = text("cursor");
    let mut found: Vec<Row> = Vec::new();
    loop {
        let mut rows = rows_where(
            &ctx,
            "($2::uuid IS NULL OR r.id < $2::uuid) AND ($3::uuid IS NULL OR r.enrollment_id = $3::uuid)
             AND (NOT $4 OR (r.status = 'waiting' AND r.expires_at > $5::timestamptz AND e.status = 'active' AND e.deleted_at IS NULL AND e.current_step_id = r.step_id))
             ORDER BY r.id DESC LIMIT 101",
            &[Param::from(after.clone()), Param::from(text("enrollmentId")), Param::from(text("status").is_some()), Param::from(iso_ms(ctx.now()))],
        )
        .await?;
        after = (rows.len() > 100).then(|| rows[99].string("id"));
        rows.truncate(100);
        found.extend(theirs(&ctx, rows).await?);
        if found.len() > size || after.is_none() {
            break;
        }
    }
    let cursor = (found.len() > size).then(|| found[size - 1].string("id"));
    found.truncate(size);
    Ok(json!({ "requests": shown(&ctx, &found).await?, "cursor": cursor }))
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let size = size_of(&input);
    let places = db_of(&ctx)?
        .query(
            &format!("SELECT DISTINCT e.sub_account_id FROM workflow_approval_requests e WHERE e.account_id = $1 AND {IN_REACH} AND ($2 = false OR e.status = 'waiting')"),
            &[Param::from(&ctx.tenant.account_id), Param::from(input.get("status").is_some())],
        )
        .await?;
    let (mut requests, mut more) = (Vec::new(), false);
    for place in places {
        let there = NestedCallOptions { sub_account_id: Some(place.string("sub_account_id")), ..NestedCallOptions::default() };
        let mut read = match ctx.tools().call_with(HERE, input.clone(), there).await?.into_result() {
            Err(refused) if matches!(refused.code, ErrorCode::Forbidden | ErrorCode::NotFound) => continue,
            read => read?,
        };
        more |= !read["cursor"].is_null();
        requests.append(read["requests"].as_array_mut().unwrap_or(&mut Vec::new()));
    }
    requests.sort_by(|a, b| b["id"].as_str().cmp(&a["id"].as_str()));
    more |= requests.len() > size;
    requests.truncate(size);
    let cursor = requests.last().filter(|_| more).map(|last| last["id"].clone());
    Ok(json!({ "requests": requests, "cursor": cursor }))
}

fn request() -> z::Schema {
    z::object([
        ("id", id()),
        ("subAccountId", id()),
        ("workflowId", id()),
        ("workflowName", z::string()),
        ("enrollmentId", id()),
        ("status", z::enumeration(&STATUSES)),
        ("seen", z::string().describe("Stands for the words shown here. Give it to workflows.approvals.decide, so the answer counts for them alone.")),
        ("subject", z::string()),
        ("record", record_ref().nullable()),
        ("recordName", z::string().nullable()),
        ("approvers", z::array(z::string())),
        ("decider", z::string().nullable()),
        ("comment", z::string().nullable()),
        ("createdAt", instant()),
        ("expiresAt", instant().nullable()),
        ("decidedAt", instant().nullable()),
    ])
}

pub fn tools() -> Vec<Tool> {
    let input = z::object([
        ("status", z::enumeration(&["waiting"]).optional().describe("Only those still waiting for an answer.")),
        ("enrollmentId", id().optional()),
        ("cursor", id().optional()),
        ("limit", z::coerce_number().int().min(1).max(200).optional()),
    ]);
    let here = Tool {
        name: HERE,
        calls: Some(Calls::Only(SUBJECT_READS.clone())),
        title: "List one Sub-account's approval requests",
        description: "What workflows.approvals.list reads in each Sub-account, with the Role held there.",
        input,
        exposure: Exposure::Unlisted { reason: "Reads one Sub-account's part of workflows.approvals.list." },
        output: z::object([("requests", z::array(request())), ("cursor", z::string().nullable())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({ "status": "waiting" })],
        handler: handler(list_here),
        ..Tool::default()
    };
    let list = Tool {
        name: "workflows.approvals.list",
        calls: Some(Calls::Only(vec![HERE])),
        title: "List approval steps' requests",
        description: "Lists what workflows' approval steps ask the User to approve or reject, newest first: the subject filled in with what the User may see now, the Record it is about, who may answer, by when, and who answered. It shows those the User may answer or answered; when nobody a step names can answer any more, its requests go to the business's Owner and Admins. A person answers with workflows.approvals.decide.",
        scope: ToolScope::Either,
        exposure: Exposure::All,
        handler: handler(list),
        ..here.clone()
    };
    vec![workflow_tool(here), workflow_tool(list)]
}
