// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashMap};

use madops_base::context::{BusinessEventInput, ChangeLine, Ctx, Place as LinePlace};
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::kit::reader_as;
use madops_base::record::Place;
use madops_base::record::access::{owners_and_admins, user_access};
use madops_base::record::merge::MergeSpot;
use madops_base::shared::hidden_addresses::hidden_addresses;
use madops_base::tenant::{Principal, PrincipalKind};
use madops_base::tool::RoleAction;
use serde_json::{Value, json};

use crate::definition::{merge_fields, own_fields, render};
use crate::enrollments::{EnrollmentRow, log_as_seen, merge_fields_hidden_from, said_as_seen};
use crate::js::strings;
use crate::sight::Judge;
use crate::store::{db_of, fingerprint, opt_str};
use crate::tools::approvals::HERE;
use crate::tools::common::MODULE;
use crate::tools::enrollments::names_of;
use crate::tools::running::{given_by, subject_reads};
use crate::tools::steps::Values;

pub const APPROVAL_KIND: &str = "workflow-approval-request";
const APPROVAL_REQUESTED: &str = "workflows.approval.requested";

#[derive(Clone, Debug, PartialEq)]
pub struct ApprovalRow {
    pub id: String,
    pub sub_account_id: String,
    pub workflow_id: String,
    pub enrollment_id: String,
    pub status: String,
    pub approver_ids: Value,
    pub subject: String,
    pub decided_by: Value,
    pub comment: Option<String>,
    pub expires_at: Option<String>,
    pub version: i64,
    pub step_id: String,
}

impl ApprovalRow {
    pub fn from_row(row: &Row) -> Self {
        ApprovalRow {
            id: row.string("id"),
            sub_account_id: row.string("sub_account_id"),
            workflow_id: row.string("workflow_id"),
            enrollment_id: row.string("enrollment_id"),
            status: row.string("status"),
            approver_ids: row.value("approver_ids"),
            subject: row.string("subject"),
            decided_by: row.value("decided_by"),
            comment: opt_str(row, "comment"),
            expires_at: opt_str(row, "expires_at"),
            version: row.i64("version").unwrap_or(0),
            step_id: row.string("step_id"),
        }
    }
}

pub const APPROVAL_COLUMNS: &str = "id, sub_account_id, workflow_id, enrollment_id, step_id, status, approver_ids, subject, decided_by, comment, expires_at, version";

pub fn approval_out(row: &ApprovalRow) -> Value {
    json!({
        "id": row.id,
        "workflowId": row.workflow_id,
        "enrollmentId": row.enrollment_id,
        "status": row.status,
        "approverIds": row.approver_ids,
        "subject": row.subject,
        "decidedBy": row.decided_by,
        "comment": row.comment,
    })
}

pub async fn answerers(db: &Db, place: &Place, named: &[String]) -> Result<Vec<String>, Error> {
    let theirs = who_may_answer(db, place, named).await?;
    if !theirs.is_empty() {
        return Ok(theirs);
    }
    who_may_answer(db, place, &owners_and_admins(db, place).await?).await
}

async fn who_may_answer(db: &Db, place: &Place, ids: &[String]) -> Result<Vec<String>, Error> {
    let mut out: Vec<String> = Vec::new();
    for id in ids {
        if !out.contains(id) && user_access(db, place, id).await?.is_some_and(|access| access.may(MODULE, RoleAction::View)) {
            out.push(id.clone());
        }
    }
    Ok(out)
}

pub async fn names_of_users(db: &Db, account_id: &str, ids: &[String]) -> Result<HashMap<String, String>, Error> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let found = db.query("SELECT id, btrim(name) AS name FROM users WHERE account_id = $1 AND id = ANY ($2::uuid[])", &[Param::from(account_id), Param::array(ids)]).await?;
    Ok(found.iter().map(|row| (row.string("id"), row.string("name"))).collect())
}

pub struct Request {
    pub row: ApprovalRow,
    pub workflow_name: String,
    pub status: &'static str,
    pub shown: Option<String>,
    pub asked_at: Option<String>,
    pub decided_at: Option<String>,
}

pub fn own_subject(row: &ApprovalRow, run: &EnrollmentRow) -> String {
    own_fields(json!(row.subject), run.record_kind.as_deref()).as_str().unwrap_or_default().to_owned()
}

pub async fn show_request(reader: &Ctx, request: &Request, run: &EnrollmentRow, (values, contact_id): &(Values, Option<String>)) -> Result<Value, Error> {
    let db = db_of(reader)?;
    let row = &request.row;
    let place = Place::new(run.sub_account_id.clone(), run.account_id.clone());
    let asks = own_subject(row, run);
    let judge = Judge::new(reader, place.clone(), BTreeMap::new());
    let unseen = match (&run.record_kind, &run.record_id) {
        (Some(kind), Some(id)) => !judge.sees(kind, id).await?,
        _ => false,
    };
    let hides = merge_fields_hidden_from(reader, run, contact_id.as_deref()).await?;
    let log = log_as_seen(reader, run).await?;
    let addresses = hidden_addresses(&reader.visibility.hidden_fields);
    let step_hidden = |name: &str| name.strip_prefix("steps.").and_then(|rest| rest.split(['.', '|']).next()).is_some_and(|id| given_by(&log, id).map(|e| e["output"].clone()) != given_by(&run.log, id).map(|e| said_as_seen(&e["output"], &addresses)));
    let limited = contact_id.is_none() && (!judge.may("contacts").await? || !reader.visibility.hidden_fields.is_empty() || reader.visibility.only_assigned);
    let hides = |name: &str| unseen || (limited && name.starts_with("contact.")) || hides(name) || step_hidden(name);
    let plain = || render(&asks, &|_: &str, _: Option<&MergeSpot>| None, false);
    let subject = match (request.status, &request.shown) {
        ("waiting", _) => render(&asks, &|name: &str, spot: Option<&MergeSpot>| if hides(name) { None } else { values(name, spot) }, false),
        (_, Some(shown)) if !merge_fields(&json!({ "kind": "approval", "subject": asks })).iter().any(|name| hides(name)) => shown.clone(),
        _ => plain(),
    };
    let subject = said_as_seen(&json!(subject), &addresses).as_str().unwrap_or_default().to_owned();
    let subject = subject.split_whitespace().collect::<Vec<_>>().join(" ");
    let subject = if subject.is_empty() { request.workflow_name.clone() } else { subject };
    let record = run.record_id.as_deref().filter(|_| !unseen).zip(run.record_kind.as_deref());
    let record_name = names_of(reader, std::iter::once((run.sub_account_id.as_str(), record.map(|(id, _)| id)))).await?.into_values().next();
    let record = record.filter(|_| record_name.is_some()).map(|(id, kind)| json!({ "kind": kind, "id": id }));
    let asked = answerers(db, &place, &strings(Some(&row.approver_ids))).await?;
    let decider = row.decided_by.get("id").and_then(Value::as_str);
    let people = names_of_users(db, &run.account_id, &asked.iter().cloned().chain(decider.map(str::to_owned)).collect::<Vec<_>>()).await?;
    Ok(json!({
        "id": row.id,
        "subAccountId": row.sub_account_id,
        "workflowId": row.workflow_id,
        "workflowName": request.workflow_name,
        "enrollmentId": row.enrollment_id,
        "status": request.status,
        "seen": fingerprint(&json!([row.id, subject, record_name]).to_string()),
        "subject": subject,
        "record": record,
        "recordName": record_name,
        "approvers": asked.iter().filter_map(|id| people.get(id)).collect::<Vec<_>>(),
        "decider": decider.and_then(|id| people.get(id)),
        "comment": row.comment,
        "createdAt": request.asked_at,
        "expiresAt": row.expires_at,
        "decidedAt": request.decided_at,
    }))
}

pub async fn tell_answerers(ctx: &Ctx, asked: &[(String, &EnrollmentRow)], to: &str) -> Result<usize, Error> {
    let mut news: Vec<(String, Vec<(ApprovalRow, String, String)>)> = Vec::new();
    let mut told = 0;
    for (id, run) in asked {
        let people = newly_asked(ctx, id, run).await?;
        told += usize::from(!people.is_empty());
        for (person, asks) in people {
            match news.iter_mut().find(|(there, _)| *there == person) {
                Some((_, all)) => all.push(asks),
                None => news.push((person, vec![asks])),
            }
        }
    }
    for (person, all) in news {
        let (row, workflow_name, subject) = &all[0];
        let (title, body) = match all.len() {
            1 => (format!("Your approval is needed: {subject}"), workflow_name.as_str()),
            many => (format!("{many} requests need your approval"), ""),
        };
        let data = json!({
            "requestId": row.id,
            "workflowId": row.workflow_id,
            "enrollmentId": row.enrollment_id,
            "notify": { to: [person], "kind": "workflow", "title": title, "body": body, "recordId": row.id, "recordKind": "approval" },
        });
        let mut event = BusinessEventInput::new(APPROVAL_REQUESTED, data.as_object().cloned().unwrap_or_default());
        event.sub_account = LinePlace::of(Some(row.sub_account_id.clone()));
        ctx.activity.event(event);
    }
    Ok(told)
}

async fn newly_asked(ctx: &Ctx, id: &str, run: &EnrollmentRow) -> Result<Vec<(String, (ApprovalRow, String, String))>, Error> {
    let db = db_of(ctx)?;
    let place = Place::new(run.sub_account_id.clone(), run.account_id.clone());
    let asked = db
        .query(&format!("SELECT {APPROVAL_COLUMNS} FROM workflow_approval_requests WHERE sub_account_id = $1 AND account_id = $2 AND id = $3"), &[Param::from(&run.sub_account_id), Param::from(&run.account_id), Param::from(id)])
        .await?;
    let Some(row) = asked.first().map(ApprovalRow::from_row) else { return Ok(Vec::new()) };
    let told = answerers(db, &place, &strings(Some(&row.approver_ids))).await?;
    let new = db
        .query(
            "UPDATE workflow_approval_requests r SET told_ids = r.told_ids || $4::uuid[] FROM workflows w
              WHERE r.sub_account_id = $1 AND r.account_id = $2 AND r.id = $3 AND r.status = 'waiting' AND cardinality($4::uuid[]) > 0 AND NOT r.told_ids && $4::uuid[] AND w.account_id = r.account_id AND w.id = r.workflow_id
              RETURNING w.name",
            &[Param::from(&row.sub_account_id), Param::from(&run.account_id), Param::from(&row.id), Param::array(&told)],
        )
        .await?;
    let Some(workflow_name) = new.first().map(|w| w.string("name")) else { return Ok(Vec::new()) };
    let reads = subject_reads(ctx, run, &row).await?;
    let request = Request { row, workflow_name: workflow_name.clone(), status: "waiting", shown: None, asked_at: None, decided_at: None };
    let mut out = Vec::new();
    for id in told {
        let theirs = match reader_as(ctx, Principal::new(PrincipalKind::User, id.clone()), HERE).await? {
            Some(reader) => show_request(&reader, &request, run, &reads).await?["subject"].as_str().unwrap_or_default().to_owned(),
            None => workflow_name.clone(),
        };
        out.push((id, (request.row.clone(), workflow_name.clone(), theirs)));
    }
    Ok(out)
}

pub fn log_approval(ctx: &Ctx, before: Option<&ApprovalRow>, after: &ApprovalRow) {
    let mut line = ChangeLine::new(APPROVAL_KIND, after.id.clone(), before.and_then(|b| approval_out(b).as_object().cloned()), approval_out(after).as_object().cloned(), before.map(|b| b.version), after.version);
    line.sub_account = LinePlace::of(Some(after.sub_account_id.clone()));
    ctx.activity.change(line);
}
