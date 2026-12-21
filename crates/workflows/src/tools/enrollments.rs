// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures::future::BoxFuture;
use madops_base::context::{CallResult, ChangeLine, Ctx, NestedCallOptions, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, NeedsPerson};
use madops_base::ids::new_id;
use madops_base::indexmap::{IndexMap, IndexSet};
use madops_base::js::date_parse;
use madops_base::json::{iso_ms, stringify};
use madops_base::kit::setup_problem;
use madops_base::record::Place;
use madops_base::record::asked::unseen_ids;
use madops_base::record::csv::to_csv;
use madops_base::record::hooks::{seen_ids, sees_record};
use madops_base::record::kinds::record_names;
use madops_base::record::schemas::list_param;
use madops_base::record::state::{RecordInfo, find_records, take_records};
use madops_base::record::util::{ACCOUNT_PLAN_LIMIT, AGENT_PRINCIPALS, EXAMPLE_ID, derived_id};
use madops_base::seams::engine::retry_enrollments;
use madops_base::tenant::{PrincipalKind, is_internal_agent};
use madops_base::tool::{ActionClass, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, ToolScope, UndoRule, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::catalogue::SENDING_KINDS;
use crate::definition::{steps_of, triggers_of};
use crate::enrollments::{ENROLLMENT_COLUMNS, EnrollmentRow, end_enrollments, find_enrollments, log_as_seen, log_enrollment, log_entry, next_run_of, to_enrollment, with_engine_state};
use crate::js::{Obj, num_value};
use crate::pause_history::{is_pause_line, pause_lines, with_pause_lines};
use crate::running::{ChosenRecord, LOOP_REASON, ManualStart, RecordOf, start_by_hand};
use crate::schemas::{enrollment, enrollment_detail, enrollment_listed, enrollment_status, id, instant, item_result, key, log_entry as log_entry_schema, log_filter, log_row, message_stats, page_input, version_summary as version_summary_schema, workflow, workflow_problem};
use crate::store::{Scope, db_of, find_workflow, invalid, not_found, parse_definition_value, scope_of, version_of, version_summary, versions_of, workflow_or_404};
use crate::tools::ab_tests::{end_test, test_results};
use crate::tools::common::{MODULE, place_of, workflow_tool};
use crate::tools::workflows::{PUBLISHES, show};

pub const WALLET_FUNDED: &str = "workflows.wallet-waits.retry";

pub fn wallet_problem(reason: &str) -> bool {
    reason.to_lowercase().contains("wallet")
}

fn str_of<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn strings_of(value: Option<&Value>) -> Vec<String> {
    crate::js::strings(value)
}

async fn retry_waiting(ctx: &Ctx, waiting: &[EnrollmentRow], why: &str) -> Result<Vec<Value>, Error> {
    let db = db_of(ctx)?;
    let mut results = Vec::new();
    for row in waiting {
        let mut log = row.log.clone();
        log.push(log_entry(ctx.now(), row.current_step_id.as_deref(), "waiting", Some(why), Obj::new()));
        let updated = db
            .query(
                &format!(
                    "UPDATE workflow_enrollments e SET waiting_on = NULL, log = $4, row_version = row_version + 1 FROM workflows w
        WHERE w.account_id = e.account_id AND w.id = e.workflow_id AND e.sub_account_id = $1 AND e.account_id = $2 AND e.id = $3 RETURNING {ENROLLMENT_COLUMNS}"
                ),
                &[Param::from(&row.sub_account_id), Param::from(&row.account_id), Param::from(&row.id), Param::from(stringify(&Value::Array(log)))],
            )
            .await?;
        if let Some(first) = updated.first() {
            log_enrollment(ctx, Some(row), &EnrollmentRow::from_row(first));
        }
        results.push(json!({ "id": row.id, "ok": true, "error": null }));
    }
    let ids: Vec<String> = waiting.iter().map(|r| r.id.clone()).collect();
    retry_enrollments(db, &ids).await?;
    Ok(results)
}

fn started_by(ctx: &Ctx) -> Value {
    let kind = ctx.tenant.principal.kind;
    let id = ctx.tenant.principal.id.clone();
    let principal = json!({ "kind": kind.as_str(), "id": id });
    let mut base = Map::new();
    base.insert("principal".into(), principal);
    base.insert("triggerId".into(), Value::Null);
    base.insert("eventId".into(), Value::Null);
    base.insert("workflowId".into(), Value::Null);
    let said = if kind == PrincipalKind::Workflow || kind == PrincipalKind::WorkflowAiStep {
        base.insert("workflowId".into(), json!(id.split('/').next().unwrap_or("")));
        "workflow"
    } else if kind == PrincipalKind::App {
        "app"
    } else if kind == PrincipalKind::LiveAiAgent {
        "live-ai-agent"
    } else if is_internal_agent(kind) {
        "connected-assistant"
    } else {
        "user"
    };
    base.insert("kind".into(), json!(said));
    Value::Object(base)
}

pub const IN_REACH: &str = "e.sub_account_id = ANY ((SELECT tenancy.sub_account_ids())::uuid[]) AND tenancy.sub_account_live(e.account_id, e.sub_account_id)";

async fn enrollment_or_404(ctx: &Ctx, id: &str, lock: bool) -> Result<EnrollmentRow, Error> {
    let db = db_of(ctx)?;
    let scope = scope_of(ctx);
    let rows = find_enrollments(db, &format!("e.account_id = $1 AND {IN_REACH} AND e.id = $2 {}", if lock { "FOR UPDATE OF e" } else { "" }), &[Param::from(&scope.account_id), Param::from(id)], true).await?;
    match rows.into_iter().next() {
        Some(row) if sees_enrolled(ctx, &row).await? => Ok(row),
        _ => Err(not_found().into()),
    }
}

pub async fn sees_enrolled(ctx: &Ctx, row: &EnrollmentRow) -> Result<bool, Error> {
    let Some(record_id) = &row.record_id else { return Ok(true) };
    let place = Place::new(row.sub_account_id.clone(), row.account_id.clone());
    Ok(!unseen_ids(ctx, &place, std::slice::from_ref(record_id)).await?.contains(record_id))
}

const WORKFLOW_MESSAGES: &str = "conversations.workflow-messages.report";

const LOG_EXPORT_LIMIT: usize = 10_000;

fn page_size(limit: Option<f64>) -> usize {
    limit.unwrap_or(50.0).max(1.0).min(200.0) as usize
}

fn is_uuid_text(text: &str) -> bool {
    let parts: Vec<&str> = text.split('-').collect();
    let lengths = [8, 4, 4, 4, 12];
    parts.len() == 5 && parts.iter().zip(lengths).all(|(p, n)| p.len() == n && p.chars().all(|c| c.is_ascii_hexdigit()))
}

fn enrollment_after(cursor: Option<&str>) -> Result<Option<String>, Error> {
    let Some(cursor) = cursor else { return Ok(None) };
    if !is_uuid_text(cursor) {
        return Err(invalid("cursor", "This cursor is not valid; ask for the first page again.").into());
    }
    Ok(Some(cursor.to_owned()))
}

struct LogKey {
    at: String,
    enrollment_id: String,
    n: f64,
}

#[derive(Clone)]
struct LogLine {
    entry: Value,
    enrollment_id: String,
    record: Value,
    version: i64,
    sub_account_id: String,
    n: f64,
}

impl LogLine {
    fn at(&self) -> &str {
        str_of(&self.entry, "at").unwrap_or("")
    }
}

fn log_cursor(line: &LogLine) -> String {
    URL_SAFE_NO_PAD.encode(stringify(&json!([line.at(), line.enrollment_id, num_value(line.n)])))
}

fn log_key_of(cursor: &str) -> Result<LogKey, Error> {
    let cleaned: String = cursor.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    let decoded = URL_SAFE_NO_PAD.decode(cleaned.as_bytes()).ok().and_then(|bytes| String::from_utf8(bytes).ok()).and_then(|text| serde_json::from_str::<Value>(&text).ok());
    if let Some(Value::Array(parts)) = decoded
        && let (Some(Value::String(at)), Some(Value::String(enrollment_id)), Some(Value::Number(n))) = (parts.first(), parts.get(1), parts.get(2))
    {
        return Ok(LogKey { at: at.clone(), enrollment_id: enrollment_id.clone(), n: n.as_f64().unwrap_or(0.0) });
    }
    Err(invalid("cursor", "This cursor is not valid; ask for the first page again.").into())
}

fn log_before(key: &LogKey, line: &LogLine) -> bool {
    if line.at() != key.at {
        return line.at() < key.at.as_str();
    }
    if line.enrollment_id != key.enrollment_id {
        return line.enrollment_id < key.enrollment_id;
    }
    line.n < key.n
}

pub const LOG_EXPORT_KIND: &str = "workflow-log-export";

async fn seen_rows(ctx: &Ctx, rows: Vec<EnrollmentRow>) -> Result<Vec<EnrollmentRow>, Error> {
    let mut unseen: HashSet<String> = HashSet::new();
    let mut by_sub: IndexMap<&str, Vec<&EnrollmentRow>> = IndexMap::new();
    for row in &rows {
        if row.record_id.is_some() {
            by_sub.entry(&row.sub_account_id).or_default().push(row);
        }
    }
    let scope = scope_of(ctx);
    for (sub_account_id, mine) in by_sub {
        let account_id = mine.first().map(|r| r.account_id.clone()).unwrap_or_else(|| scope.account_id.clone());
        let ids: Vec<String> = mine.iter().filter_map(|r| r.record_id.clone()).collect();
        let hidden = unseen_ids(ctx, &Place::new(sub_account_id.to_owned(), account_id), &ids).await?;
        for row in mine {
            if row.record_id.as_ref().is_some_and(|r| hidden.contains(r)) {
                unseen.insert(row.id.clone());
            }
        }
    }
    Ok(rows.into_iter().filter(|row| !unseen.contains(&row.id)).collect())
}

fn date_order(from: Option<&str>, to: Option<&str>) -> Result<(), Error> {
    if let (Some(from), Some(to)) = (from.filter(|s| !s.is_empty()), to.filter(|s| !s.is_empty()))
        && let (Some(from), Some(to)) = (date_parse(from), date_parse(to))
        && from > to
    {
        return Err(invalid("from", "The date filter starts after it ends: \"from\" is later than \"to\".").into());
    }
    Ok(())
}

async fn record_seen_or_404(ctx: &Ctx, scope: &Scope, record_id: Option<&str>) -> Result<(), Error> {
    let (Some(record_id), Some(sub)) = (record_id, &scope.sub_account_id) else { return Ok(()) };
    let place = Place::new(sub.clone(), scope.account_id.clone());
    let found = find_records(db_of(ctx)?, &place, &[record_id.to_owned()], false).await?;
    match found.get(record_id) {
        Some(record) if sees_record(ctx, &place, record).await? => Ok(()),
        _ => Err(not_found().into()),
    }
}

fn holds_of(step_id: Option<&str>, outcome: Option<&str>) -> Option<String> {
    if step_id.is_none() && outcome.is_none() {
        return None;
    }
    let mut hold = Map::new();
    if let Some(step_id) = step_id {
        hold.insert("stepId".into(), json!(step_id));
    }
    if let Some(outcome) = outcome {
        hold.insert("outcome".into(), json!(outcome));
    }
    Some(stringify(&json!([hold])))
}

async fn log_rows(ctx: &Ctx, input: &Value) -> Result<Vec<LogLine>, Error> {
    let db = db_of(ctx)?;
    let scope = scope_of(ctx);
    date_order(str_of(input, "from"), str_of(input, "to"))?;
    let workflow_id = str_of(input, "workflowId").unwrap_or("");
    let workflow = workflow_or_404(db, &scope, workflow_id, false, false).await?;
    record_seen_or_404(ctx, &scope, str_of(input, "recordId")).await?;
    let outcomes: Option<Vec<String>> = input.get("outcome").map(|o| strings_of(Some(o))).filter(|o| !o.is_empty());
    let only = outcomes.as_ref().filter(|o| o.len() == 1).and_then(|o| o.first().cloned());
    let kept_outcome = only.filter(|o| !is_pause_line(&json!({ "outcome": o })));
    let step_id = str_of(input, "stepId");
    let holds = holds_of(step_id, kept_outcome.as_deref());
    let pauses = if step_id.is_none() { pause_lines(ctx, db, &workflow.account_id, &workflow.id).await? } else { Vec::new() };
    let rows = find_enrollments(
        db,
        &format!(
            "e.account_id = $1 AND {IN_REACH} AND e.workflow_id = $2 AND ($3::uuid IS NULL OR e.id = $3) AND ($4::uuid IS NULL OR e.record_id = $4)
       AND ($5::timestamptz IS NULL OR e.started_at <= $5) AND ($6::timestamptz IS NULL OR e.ended_at IS NULL OR e.ended_at >= $6::timestamptz - interval '1 day') AND ($7::jsonb IS NULL OR e.log @> $7::jsonb)"
        ),
        &[
            Param::from(&scope.account_id),
            Param::from(workflow_id),
            Param::from(str_of(input, "enrollmentId")),
            Param::from(str_of(input, "recordId")),
            Param::from(str_of(input, "to")),
            Param::from(str_of(input, "from")),
            Param::from(holds),
        ],
        true,
    )
    .await?;
    let from = str_of(input, "from").map(|f| date_parse(f));
    let to = str_of(input, "to").map(|t| date_parse(t));
    let mut lines: Vec<LogLine> = Vec::new();
    for row in seen_rows(ctx, rows).await? {
        let record = match (&row.record_kind, &row.record_id) {
            (Some(kind), Some(id)) => json!({ "kind": kind, "id": id }),
            _ => Value::Null,
        };
        let seen = log_as_seen(ctx, &row).await?;
        for placed in with_pause_lines(&seen, &pauses, row.status == "active") {
            let entry = placed.entry;
            if let Some(step_id) = step_id
                && str_of(&entry, "stepId") != Some(step_id)
            {
                continue;
            }
            if let Some(outcomes) = &outcomes
                && !str_of(&entry, "outcome").is_some_and(|o| outcomes.iter().any(|x| x == o))
            {
                continue;
            }
            let at = str_of(&entry, "at").and_then(date_parse);
            if let Some(at) = at {
                if let Some(Some(from)) = from
                    && at < from
                {
                    continue;
                }
                if let Some(Some(to)) = to
                    && at > to
                {
                    continue;
                }
            }
            lines.push(LogLine { entry, enrollment_id: row.id.clone(), record: record.clone(), version: row.version, sub_account_id: row.sub_account_id.clone(), n: placed.n });
        }
    }
    lines.sort_by(|a, b| {
        if a.at() != b.at() {
            return b.at().cmp(a.at());
        }
        if a.enrollment_id != b.enrollment_id {
            return b.enrollment_id.cmp(&a.enrollment_id);
        }
        b.n.partial_cmp(&a.n).unwrap_or(std::cmp::Ordering::Equal)
    });
    Ok(lines)
}

async fn with_names(ctx: &Ctx, lines: &[LogLine]) -> Result<Vec<Value>, Error> {
    let db = db_of(ctx)?;
    let mut names: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut by_sub: IndexMap<&str, IndexSet<&str>> = IndexMap::new();
    for line in lines {
        if let Some(id) = str_of(&line.record, "id") {
            by_sub.entry(&line.sub_account_id).or_default().insert(id);
        }
    }
    for (sub_account_id, ids) in by_sub {
        let unique: Vec<String> = ids.into_iter().map(str::to_owned).collect();
        for (id, name) in record_names(db, sub_account_id, &unique, Some(&ctx.visibility)).await? {
            names.insert(id, name);
        }
    }
    Ok(lines
        .iter()
        .map(|line| {
            let mut out = line.entry.as_object().cloned().unwrap_or_default();
            out.insert("enrollmentId".into(), json!(line.enrollment_id));
            out.insert("record".into(), line.record.clone());
            let name = str_of(&line.record, "id").and_then(|id| names.get(id).cloned());
            out.insert("recordName".into(), json!(name));
            Value::Object(out)
        })
        .collect())
}

fn live_sends<'a>(db: &'a Db, scope: &'a Scope, definition: &'a Value, seen: &'a mut HashSet<String>) -> BoxFuture<'a, Result<bool, Error>> {
    Box::pin(async move {
        let steps = steps_of(definition);
        let enabled = |s: &Value| s.get("disabled") != Some(&Value::Bool(true));
        if steps.iter().any(|s| str_of(s, "kind").is_some_and(|k| SENDING_KINDS.contains(&k)) && enabled(s)) {
            return Ok(true);
        }
        for step in &steps {
            if str_of(step, "kind") != Some("workflow") || str_of(step, "action") != Some("add") || !enabled(step) {
                continue;
            }
            let ids: Vec<String> = strings_of(step.get("workflowIds")).into_iter().filter(|id| !seen.contains(id)).collect();
            for id in ids {
                seen.insert(id.clone());
                let row = find_workflow(db, scope, &id, false, false).await?;
                let live = match &row {
                    Some(row) if row.status == "published" && row.live_version.is_some() => version_of(db, &row.account_id, &row.id, row.live_version.unwrap_or(0)).await?,
                    _ => None,
                };
                if let Some(live) = live {
                    let inner = parse_definition_value(&empty_or(Some(&live.definition)))?;
                    if live_sends(db, scope, &inner, seen).await? {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    })
}

fn empty_or(value: Option<&Value>) -> Value {
    match value {
        Some(v) if !v.is_null() => v.clone(),
        _ => Value::Object(Map::new()),
    }
}

async fn live_definition(db: &Db, row: &crate::store::WorkflowRow) -> Result<Value, Error> {
    let live = version_of(db, &row.account_id, &row.id, row.live_version.unwrap_or(0)).await?;
    parse_definition_value(&empty_or(live.as_ref().map(|l| &l.definition)))
}

async fn enrol(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let scope = scope_of(&ctx);
    let ids: Vec<String> = strings_of(input.get("recordIds")).into_iter().collect::<IndexSet<_>>().into_iter().collect();
    let place = place_of(&scope);
    take_records(db, &place, &ids, &[]).await?;
    let row = workflow_or_404(db, &scope, str_of(&input, "workflowId").unwrap_or(""), true, true).await?;
    if row.deleted_at.is_some() {
        return Err(setup_problem(invalid("workflowId", format!("The target workflow {} was deleted (it is in the trash); restore it or choose another workflow.", row.name))).into());
    }
    if row.status == "paused" {
        return Err(invalid("workflowId", "This workflow is paused; resume it before enrolling Records.").into());
    }
    let Some(live_version) = row.live_version.filter(|_| row.status == "published") else {
        return Err(invalid("workflowId", "This workflow is not published; publish it before enrolling Records.").into());
    };
    let definition = live_definition(db, &row).await?;
    let sends = live_sends(db, &scope, &definition, &mut HashSet::new()).await?;
    if sends && ids.len() > 1 && ctx.not_by_a_person() && !ctx.approved {
        return Err(Error::NeedsPerson(NeedsPerson { kind: SensitiveKind::BulkSend, message: format!("Enrolling {} Records in a workflow that sends is a bulk send.", ids.len()), count: None, cost: None, later: false }));
    }
    let records = find_records(db, &place, &ids, false).await?;
    let infos: Vec<RecordInfo> = records.values().cloned().collect();
    let seen = seen_ids(&ctx, &place, &infos).await?;
    for id in &ids {
        match records.get(id) {
            Some(record) if record.deleted_at.is_none() && seen.contains(id) => {}
            _ => return Err(not_found().into()),
        }
    }
    let existing = find_enrollments(
        db,
        "e.account_id = $1 AND e.sub_account_id = $2 AND e.workflow_id = $3 AND e.record_id = ANY($4::uuid[]) AND NOT e.test",
        &[Param::from(&scope.account_id), Param::from(scope.sub_account_id.clone()), Param::from(&row.id), Param::array(&ids)],
        false,
    )
    .await?;
    let previously: HashSet<String> = existing.iter().filter_map(|e| e.record_id.clone()).collect();
    let active: HashSet<String> = existing.iter().filter(|e| e.status == "active").filter_map(|e| e.record_id.clone()).collect();
    let reentry = definition.get("settings").and_then(|s| s.get("reentry")).and_then(Value::as_bool).unwrap_or(false);
    let mut reasons = HashMap::new();
    let mut chosen: Vec<ChosenRecord> = Vec::new();
    let start = triggers_of(&definition).first().and_then(|t| str_of(t, "start").map(str::to_owned)).or_else(|| steps_of(&definition).first().and_then(|s| str_of(s, "id").map(str::to_owned)));
    for id in &ids {
        if active.contains(id) {
            reasons.insert(id, "already active");
        } else if previously.contains(id) && !reentry {
            reasons.insert(id, "already went through, and the workflow does not allow re-entry");
        } else {
            let mut extra = Obj::new();
            extra.insert("input".into(), json!({ "recordId": id }));
            chosen.push(ChosenRecord {
                record: RecordOf { id: id.clone(), kind: records.get(id).map(|r| r.kind.clone()).unwrap_or_else(|| "contact".to_owned()) },
                started: log_entry(ctx.now(), None, "started", Some("Added by hand."), extra),
            });
        }
    }
    let made = start_by_hand(&ctx, &ManualStart { workflow_id: row.id.clone(), version: live_version, definition: definition.clone(), started_by: started_by(&ctx), start }, &chosen).await?;
    let enrolled: Vec<String> = made.iter().filter_map(|e| e.record_id.clone()).collect();
    let accepted: HashSet<_> = enrolled.iter().collect();
    let skipped: Vec<Value> = ids
        .iter()
        .filter(|id| !accepted.contains(id))
        .map(|record_id| {
            let reason = reasons.get(record_id).copied().unwrap_or(LOOP_REASON);
            json!({ "recordId": record_id, "reason": reason })
        })
        .collect();
    if made.is_empty() && !ctx.activity.recorded() {
        return Ok(kept(&ctx, json!({ "enrolled": enrolled, "skipped": skipped, "enrollments": [] })));
    }
    Ok(json!({ "enrolled": enrolled, "skipped": skipped, "enrollments": made.iter().map(to_enrollment).collect::<Vec<_>>() }))
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let scope = scope_of(&ctx);
    date_order(str_of(&input, "from"), str_of(&input, "to"))?;
    if let Some(workflow_id) = str_of(&input, "workflowId") {
        workflow_or_404(db, &scope, workflow_id, false, false).await?;
    }
    record_seen_or_404(&ctx, &scope, str_of(&input, "recordId")).await?;
    let step_id = str_of(&input, "stepId");
    let outcome = str_of(&input, "outcome");
    let holds = holds_of(step_id, outcome);
    let size = page_size(input.get("limit").and_then(Value::as_f64));
    let mut after = enrollment_after(str_of(&input, "cursor"))?;
    if let Some(cursor) = &after {
        let found = db.query(&format!("SELECT 1 FROM workflow_enrollments e WHERE e.account_id = $1 AND {IN_REACH} AND e.id = $2"), &[Param::from(&scope.account_id), Param::from(cursor)]).await?;
        if found.is_empty() {
            return Err(invalid("cursor", "This cursor is not valid; ask for the first page again.").into());
        }
    }
    let statuses: Option<Vec<String>> = input.get("status").filter(|s| !s.is_null()).map(|s| strings_of(Some(s)));
    let version = input.get("version").and_then(Value::as_f64).map(|v| (v as i64).to_string());
    let mut seen: Vec<EnrollmentRow> = Vec::new();
    loop {
        let rows = find_enrollments(
            db,
            &format!(
                "e.account_id = $1 AND {IN_REACH} AND ($2::uuid IS NULL OR e.workflow_id = $2) AND ($3::uuid IS NULL OR e.record_id = $3)
             AND ($4::int IS NULL OR e.version = $4) AND ($5::timestamptz IS NULL OR e.started_at >= $5) AND ($6::timestamptz IS NULL OR e.started_at <= $6)
             AND (w.sub_account_id IS NOT DISTINCT FROM $7 OR $7::uuid IS NOT NULL) AND ($8::text[] IS NULL OR e.status = ANY ($8::text[])) AND ($9::jsonb IS NULL OR e.log @> $9::jsonb)
             AND ($10::uuid IS NULL OR (e.started_at, e.id) < (SELECT c.started_at, c.id FROM workflow_enrollments c WHERE c.account_id = $1 AND c.id = $10))
           ORDER BY e.started_at DESC, e.id DESC LIMIT $11"
            ),
            &[
                Param::from(&scope.account_id),
                Param::from(str_of(&input, "workflowId")),
                Param::from(str_of(&input, "recordId")),
                Param::from(version.clone()),
                Param::from(str_of(&input, "from")),
                Param::from(str_of(&input, "to")),
                Param::from(scope.sub_account_id.clone()),
                match &statuses {
                    Some(statuses) => Param::array(statuses),
                    None => Param::from(None::<String>),
                },
                Param::from(holds.clone()),
                Param::from(after.clone()),
                Param::from((size + 1).to_string()),
            ],
            false,
        )
        .await?;
        let last = rows.last().map(|r| r.id.clone());
        let count = rows.len();
        seen.extend(seen_rows(&ctx, rows).await?);
        if seen.len() > size || count <= size || last.is_none() {
            break;
        }
        after = last;
    }
    let page: Vec<EnrollmentRow> = seen.iter().take(size).cloned().collect();
    let cursor = if seen.len() > size { page.last().map(|r| r.id.clone()) } else { None };
    let mut enrollments = Vec::new();
    for row in with_engine_state(db, page).await? {
        let mut out = to_enrollment(&row).as_object().cloned().unwrap_or_default();
        out.insert("nextRunAt".into(), json!(next_run_of(&row)));
        if let Some(step_id) = step_id {
            let last = row.log.iter().rposition(|l| str_of(l, "stepId") == Some(step_id) && (outcome.is_none() || str_of(l, "outcome") == outcome));
            let step = match last {
                Some(at) => log_as_seen(&ctx, &row).await?.get(at).cloned(),
                None => None,
            };
            out.insert("step".into(), step.unwrap_or(Value::Null));
        }
        enrollments.push(Value::Object(out));
    }
    Ok(json!({ "enrollments": enrollments, "cursor": cursor }))
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = enrollment_or_404(&ctx, str_of(&input, "id").unwrap_or(""), false).await?;
    let lines = pause_lines(&ctx, db_of(&ctx)?, &row.account_id, &row.workflow_id).await?;
    let mut out = to_enrollment(&row).as_object().cloned().unwrap_or_default();
    out.insert("nextRunAt".into(), json!(next_run_of(&row)));
    let seen = log_as_seen(&ctx, &row).await?;
    out.insert("log".into(), Value::Array(with_pause_lines(&seen, &lines, row.status == "active").into_iter().map(|p| p.entry).collect()));
    Ok(Value::Object(out))
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let mut results: Vec<Value> = Vec::new();
    let mut ended = 0;
    let reason = if ctx.tenant.principal.kind == PrincipalKind::Workflow { "removed by workflow" } else { "removed by hand" };
    for id in strings_of(input.get("ids")) {
        let row = match enrollment_or_404(&ctx, &id, true).await {
            Ok(row) => row,
            Err(_) => {
                results.push(json!({ "id": id, "ok": false, "error": { "code": "not_found", "message": "Not found." } }));
                continue;
            }
        };
        if row.status != "active" {
            results.push(json!({ "id": id, "ok": true, "error": null }));
            continue;
        }
        end_enrollments(&ctx, std::slice::from_ref(&row), reason).await?;
        ended += 1;
        results.push(json!({ "id": id, "ok": true, "error": null }));
    }
    let any_ok = results.iter().any(|r| r.get("ok") == Some(&Value::Bool(true)));
    if ended == 0 && any_ok {
        return Ok(kept(&ctx, json!({ "results": results })));
    }
    if !any_ok {
        let said: Vec<String> = results.iter().map(|r| crate::js::string(r.get("error").and_then(|e| e.get("message")))).collect();
        return Err(invalid("ids", format!("Nothing to remove: {}.", said.join(", "))).into());
    }
    Ok(json!({ "results": results }))
}

fn waits_on_problem(row: &EnrollmentRow) -> bool {
    row.status == "active" && str_of(&row.waiting_on, "kind") == Some("problem")
}

async fn retry(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let scope = scope_of(&ctx);
    let rows: Vec<EnrollmentRow> = if input.get("ids").is_some_and(|v| !v.is_null()) {
        let mut rows = Vec::new();
        for id in strings_of(input.get("ids")) {
            rows.push(enrollment_or_404(&ctx, &id, true).await?);
        }
        rows
    } else {
        let Some(workflow_id) = str_of(&input, "workflowId") else { return Err(invalid("ids", "Name the Enrollments to retry, or a workflow.").into()) };
        workflow_or_404(db, &scope, workflow_id, false, false).await?;
        find_enrollments(
            db,
            &format!("e.account_id = $1 AND {IN_REACH} AND e.workflow_id = $2 AND e.status = 'active' AND ($3::text IS NULL OR e.current_step_id = $3) FOR UPDATE OF e"),
            &[Param::from(&scope.account_id), Param::from(workflow_id), Param::from(str_of(&input, "stepId"))],
            true,
        )
        .await?
    };
    let waiting: Vec<EnrollmentRow> = rows.into_iter().filter(waits_on_problem).collect();
    if waiting.is_empty() {
        return Ok(kept(&ctx, json!({ "results": [] })));
    }
    Ok(json!({ "results": retry_waiting(&ctx, &waiting, "Retried after a fix.").await? }))
}

async fn wallet_funded(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let rows = find_enrollments(
        db_of(&ctx)?,
        &format!("e.account_id = $1 AND {IN_REACH} AND e.status = 'active' AND e.waiting_on->>'kind' = 'problem' FOR UPDATE OF e"),
        &[Param::from(&scope_of(&ctx).account_id)],
        true,
    )
    .await?;
    let waiting: Vec<EnrollmentRow> = rows.into_iter().filter(|r| !r.waiting_on.is_null() && wallet_problem(&crate::js::string(r.waiting_on.get("reason")))).collect();
    if waiting.is_empty() {
        return Ok(kept(&ctx, json!({ "results": [] })));
    }
    Ok(json!({ "results": retry_waiting(&ctx, &waiting, "The Wallet was topped up: tried again.").await? }))
}

async fn logs(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let entries = log_rows(&ctx, &input).await?;
    let size = page_size(input.get("limit").and_then(Value::as_f64));
    let key = match str_of(&input, "cursor") {
        Some(cursor) => Some(log_key_of(cursor)?),
        None => None,
    };
    let from = match &key {
        None => Some(0),
        Some(key) => entries.iter().position(|line| log_before(key, line)),
    };
    let rest: &[LogLine] = match from {
        Some(at) => &entries[at..],
        None => &[],
    };
    let page: Vec<LogLine> = rest.iter().take(size).cloned().collect();
    let cursor = if rest.len() > size { page.last().map(log_cursor) } else { None };
    Ok(json!({ "entries": with_names(&ctx, &page).await?, "cursor": cursor }))
}

async fn logs_export(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let all = log_rows(&ctx, &input).await?;
    let limited: Vec<LogLine> = all.iter().take(LOG_EXPORT_LIMIT).cloned().collect();
    let rows = with_names(&ctx, &limited).await?;
    let workflow_id = str_of(&input, "workflowId").unwrap_or("");
    let row = workflow_or_404(db, &scope_of(&ctx), workflow_id, false, false).await?;
    let mut step_names: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for version in versions_of(db, &row.account_id, &row.id).await? {
        let definition = parse_definition_value(&version.definition)?;
        for step in steps_of(&definition) {
            let name = match step.get("name") {
                Some(Value::String(name)) => name.clone(),
                _ => str_of(&step, "kind").unwrap_or("").to_owned(),
            };
            step_names.insert(format!("{}|{}", version.number, str_of(&step, "id").unwrap_or("")), name);
        }
    }
    let mut version_of_enrollment: std::collections::HashMap<String, i64> = std::collections::HashMap::new();
    for line in &all {
        version_of_enrollment.insert(line.enrollment_id.clone(), line.version);
    }
    let text = |v: Option<&Value>| -> String {
        match v {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Null) | None => String::new(),
            Some(other) => crate::js::string(Some(other)),
        }
    };
    let mut table: Vec<Vec<Value>> = vec![["Executed on", "Record", "Record id", "Step", "Step id", "Outcome", "Branch", "Reason", "Enrollment id"].iter().map(|h| json!(h)).collect()];
    for r in &rows {
        let enrollment_id = str_of(r, "enrollmentId").unwrap_or("");
        let step = match r.get("stepId") {
            Some(Value::Null) => {
                if is_pause_line(r) {
                    "Workflow".to_owned()
                } else {
                    "Trigger".to_owned()
                }
            }
            other => {
                let step_id = crate::js::string(other);
                let version = version_of_enrollment.get(enrollment_id).map(|v| v.to_string()).unwrap_or_default();
                step_names.get(&format!("{version}|{step_id}")).cloned().unwrap_or(step_id)
            }
        };
        table.push(vec![
            r.get("at").cloned().unwrap_or(Value::Null),
            json!(text(r.get("recordName"))),
            json!(text(r.get("record").and_then(|x| x.get("id")))),
            json!(step),
            json!(text(r.get("stepId"))),
            r.get("outcome").cloned().unwrap_or(Value::Null),
            json!(text(r.get("branch"))),
            json!(text(r.get("reason"))),
            json!(enrollment_id),
        ]);
    }
    let csv = to_csv(&table);
    let or_null = |k: &str| input.get(k).cloned().unwrap_or(Value::Null);
    let mut after = Map::new();
    after.insert("workflowId".into(), json!(workflow_id));
    for k in ["enrollmentId", "stepId", "outcome", "recordId", "from", "to"] {
        after.insert(k.into(), or_null(k));
    }
    after.insert("count".into(), json!(rows.len()));
    ctx.activity.change(ChangeLine::new(LOG_EXPORT_KIND, new_id(), None, Some(after), None, 1));
    let day: String = iso_ms(ctx.now()).chars().take(10).collect();
    Ok(json!({ "fileName": format!("workflow-log-{day}.csv"), "csv": csv, "count": rows.len(), "truncated": all.len() > rows.len() }))
}

async fn problems(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    if let Some(workflow_id) = str_of(&input, "workflowId") {
        workflow_or_404(db, &scope_of(&ctx), workflow_id, false, false).await?;
    }
    let rows = find_enrollments(
        db,
        &format!("e.account_id = $1 AND {IN_REACH} AND ($2::uuid IS NULL OR e.workflow_id = $2) AND e.status = 'active' AND e.waiting_on->>'kind' = 'problem'"),
        &[Param::from(&scope_of(&ctx).account_id), Param::from(str_of(&input, "workflowId"))],
        true,
    )
    .await?;
    struct Group {
        key: String,
        workflow_id: String,
        step_id: Option<String>,
        message: String,
        waiting: i64,
        last_at: Option<String>,
    }
    let mut grouped: Vec<Group> = Vec::new();
    for row in &rows {
        let message = match row.waiting_on.get("reason") {
            Some(Value::String(reason)) => reason.clone(),
            _ => "A step cannot run.".to_owned(),
        };
        let key = format!("{}|{}|{}", row.workflow_id, row.current_step_id.as_deref().unwrap_or(""), message);
        let at = row.log.last().and_then(|l| str_of(l, "at")).map(str::to_owned);
        match grouped.iter_mut().find(|g| g.key == key) {
            Some(found) => {
                found.waiting += 1;
                if let Some(at) = at
                    && found.last_at.as_ref().is_none_or(|last| at > *last)
                {
                    found.last_at = Some(at);
                }
            }
            None => grouped.push(Group { key, workflow_id: row.workflow_id.clone(), step_id: row.current_step_id.clone(), message, waiting: 1, last_at: at }),
        }
    }
    let problems: Vec<Value> = grouped
        .iter()
        .map(|p| {
            let publish = p.message.to_lowercase().contains("publish");
            let fix = if publish {
                "An Admin must publish the workflow again."
            } else if wallet_problem(&p.message) {
                "Top up the Wallet."
            } else {
                "Fix what the message names, then retry the waiting Enrollments."
            };
            json!({
                "id": derived_id(&[&p.key]),
                "workflowId": p.workflow_id,
                "stepId": p.step_id,
                "message": p.message,
                "waiting": p.waiting,
                "lastAt": p.last_at,
                "fix": fix,
                "wallet": !publish && wallet_problem(&p.message),
            })
        })
        .collect();
    Ok(json!({ "problems": problems }))
}

async fn stats(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let row = workflow_or_404(db, &scope_of(&ctx), str_of(&input, "workflowId").unwrap_or(""), false, false).await?;
    let mut definition = parse_definition_value(&row.draft)?;
    let version = input.get("version").and_then(Value::as_f64).map(|v| v as i64);
    if let Some(number) = version {
        let Some(found) = version_of(db, &row.account_id, &row.id, number).await? else { return Err(invalid("version", format!("This workflow has no version {number}.")).into()) };
        definition = parse_definition_value(&found.definition)?;
    } else if let Some(live) = row.live_version {
        let found = version_of(db, &row.account_id, &row.id, live).await?;
        definition = parse_definition_value(found.as_ref().map(|f| &f.definition).unwrap_or(&row.draft))?;
    }
    let rows = find_enrollments(
        db,
        &format!("e.account_id = $1 AND {IN_REACH} AND e.workflow_id = $2 AND NOT e.test AND ($3::int IS NULL OR e.version = $3) AND ($4::timestamptz IS NULL OR e.started_at >= $4) AND ($5::timestamptz IS NULL OR e.started_at <= $5)"),
        &[Param::from(&row.account_id), Param::from(&row.id), Param::from(version.map(|v| v.to_string())), Param::from(str_of(&input, "from")), Param::from(str_of(&input, "to"))],
        true,
    )
    .await?;
    let steps: Vec<Value> = steps_of(&definition)
        .iter()
        .map(|step| {
            let step_id = str_of(step, "id");
            let (mut entered, mut waiting, mut done, mut skipped, mut stopped) = (0, 0, 0, 0, 0);
            for e in &rows {
                let mine: Vec<&Value> = e.log.iter().filter(|l| str_of(l, "stepId") == step_id).collect();
                if !mine.is_empty() || e.current_step_id.as_deref() == step_id {
                    entered += 1;
                }
                if e.status == "active" && e.current_step_id.as_deref() == step_id {
                    waiting += 1;
                }
                let last = mine.last().and_then(|l| str_of(l, "outcome"));
                if matches!(last, Some("done") | Some("branched")) {
                    done += 1;
                }
                if matches!(last, Some("skipped") | Some("switched-off")) {
                    skipped += 1;
                }
                if matches!(last, Some("stopped") | Some("failed")) {
                    stopped += 1;
                }
            }
            json!({ "stepId": step_id, "entered": entered, "waiting": waiting, "done": done, "skipped": skipped, "stopped": stopped })
        })
        .collect();
    let triggers: Vec<Value> = triggers_of(&definition)
        .iter()
        .map(|t| {
            let id = t.get("id").cloned().unwrap_or(Value::Null);
            let enrolled = rows.iter().filter(|e| e.started_by.get("triggerId") == Some(&id) || (id.is_null() && e.started_by.get("triggerId").is_none())).count();
            json!({ "id": id, "kind": t.get("kind").cloned().unwrap_or(Value::Null), "description": t.get("kind").cloned().unwrap_or(Value::Null), "enrolled": enrolled })
        })
        .collect();
    let tests: Vec<Value> = steps_of(&definition)
        .iter()
        .filter(|s| str_of(s, "kind") == Some("ab-test"))
        .map(|step| {
            let mut out = Map::new();
            out.insert("stepId".into(), step.get("id").cloned().unwrap_or(Value::Null));
            if let Value::Object(results) = test_results(&rows, step) {
                out.extend(results);
            }
            Value::Object(out)
        })
        .collect();
    let count = |status: &str| rows.iter().filter(|e| e.status == status).count();
    Ok(json!({
        "triggers": triggers,
        "steps": steps,
        "totals": { "enrolled": rows.len(), "active": count("active"), "finished": count("finished"), "ended": count("ended") },
        "tests": tests,
    }))
}

async fn message_stats_of(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let scope = scope_of(&ctx);
    date_order(str_of(&input, "from"), str_of(&input, "to"))?;
    let mut ids: Vec<String> = Vec::new();
    for id in strings_of(input.get("workflowIds")) {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    let mut workflows = Vec::new();
    for id in ids {
        workflow_or_404(db, &scope, &id, false, true).await?;
        let mut ask = Map::new();
        ask.insert("workflowId".into(), json!(id));
        for k in ["from", "to"] {
            if let Some(v) = input.get(k) {
                ask.insert(k.into(), v.clone());
            }
        }
        let answer = ctx.tools().call_with(WORKFLOW_MESSAGES, Value::Object(ask), NestedCallOptions { key: Some(id.clone()), ..NestedCallOptions::default() }).await?;
        match answer {
            CallResult::Ok { data, .. } => {
                let mut out = Map::new();
                out.insert("workflowId".into(), json!(id));
                if let Value::Object(fields) = data {
                    out.extend(fields);
                }
                workflows.push(Value::Object(out));
            }
            CallResult::Err(error) if error.code == ErrorCode::UnknownTool || error.code == ErrorCode::Forbidden => workflows.push(json!({ "workflowId": id, "email": null, "sms": null })),
            CallResult::Err(error) => return Err(Error::Tool(error)),
        }
    }
    Ok(json!({ "workflows": workflows }))
}

async fn ab_end(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let row = workflow_or_404(db, &scope_of(&ctx), str_of(&input, "workflowId").unwrap_or(""), true, false).await?;
    let not_run = || -> Error { invalid("workflowId", "This workflow is not published, so its A/B test has not run.").into() };
    let Some(live_number) = row.live_version else { return Err(not_run()) };
    let Some(live) = version_of(db, &row.account_id, &row.id, live_number).await? else { return Err(not_run()) };
    let definition = parse_definition_value(&live.definition)?;
    let step_id = str_of(&input, "stepId").unwrap_or("");
    let step = steps_of(&definition).into_iter().find(|s| str_of(s, "id") == Some(step_id));
    let Some(step) = step.filter(|s| str_of(s, "kind") == Some("ab-test")) else { return Err(invalid("stepId", format!("The live version has no A/B test {step_id}.")).into()) };
    let winner = str_of(&input, "winner").unwrap_or("");
    let found = step.get("branches").and_then(Value::as_array).and_then(|b| b.iter().find(|b| str_of(b, "id") == Some(winner))).and_then(|b| str_of(b, "id").map(str::to_owned));
    let Some(winner_id) = found else { return Err(invalid("winner", format!("The test has no path {winner}.")).into()) };
    let reached = find_enrollments(
        db,
        "e.account_id = $1 AND e.workflow_id = $2 AND NOT e.test AND e.log @> $3::jsonb",
        &[Param::from(&row.account_id), Param::from(&row.id), Param::from(stringify(&json!([{ "stepId": step_id }])))],
        true,
    )
    .await?;
    if reached.is_empty() {
        return Err(invalid("stepId", "Nobody has reached this test yet, so it has no results to choose a winner from.").into());
    }
    let (saved, version) = end_test(&ctx, &row, &live, &step, &winner_id, false).await?;
    Ok(json!({ "workflow": show(&ctx, &saved).await?, "version": version_summary(&version) }))
}

async fn check(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let row = workflow_or_404(db, &scope_of(&ctx), str_of(&input, "workflowId").unwrap_or(""), false, false).await?;
    let name = row.name.clone();
    if row.status == "paused" {
        return Ok(json!({ "name": name, "enrols": false, "reason": "This workflow is paused; resume it before enrolling Records.", "sends": false }));
    }
    if row.status != "published" || row.live_version.is_none() {
        return Ok(json!({ "name": name, "enrols": false, "reason": "This workflow is not published; publish it before enrolling Records.", "sends": false }));
    }
    let definition = live_definition(db, &row).await?;
    let sends = live_sends(db, &scope_of(&ctx), &definition, &mut HashSet::new()).await?;
    Ok(json!({ "name": name, "enrols": true, "reason": null, "sends": sends }))
}

pub fn tools() -> Vec<Tool> {
    let enrol_tool = workflow_tool(Tool {
        name: "workflows.enrol",
        title: "Enrol Records in a workflow",
        description: "Adds Records to a published workflow by hand, on its live version. A Record already active in it is skipped; one that finished it enrols again only when the workflow allows re-entry. An internal agent enrolling several Records in a workflow that sends needs a person's approval.",
        input: z::object([("workflowId", id()), ("recordIds", z::array(id()).min(1))]),
        output: z::object([("enrolled", z::array(id())), ("skipped", z::array(z::object([("recordId", id()), ("reason", z::string())]))), ("enrollments", z::array(enrollment()))]),
        tables: vec!["workflow_enrollments"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        principals: AGENT_PRINCIPALS.to_vec(),
        examples: vec![json!({ "workflowId": EXAMPLE_ID, "recordIds": [EXAMPLE_ID] })],
        handler: handler(enrol),
        ..Tool::default()
    });
    let list_tool = workflow_tool(Tool {
        name: "workflows.enrollments.list",
        title: "List Enrollments",
        description: "Enrollments (enrollment history), newest first, a page at a time (cursor): a workflow's, or every workflow one Record entered, filtered by status, version, a step the log reached (with an outcome) and when they started (from and to). An active one waiting on a time says when its next step runs (nextRunAt).",
        input: page_input().extend([
            ("workflowId", id().optional()),
            ("recordId", id().optional()),
            ("status", list_param(enrollment_status()).optional()),
            ("version", z::coerce_number().int().optional()),
            ("stepId", key().optional()),
            ("outcome", z::string().optional()),
            ("from", instant().optional()),
            ("to", instant().optional()),
        ]),
        output: z::object([("enrollments", z::array(enrollment_listed().extend([("step", log_entry_schema().nullable().optional())]))), ("cursor", z::string().nullable())]),
        scope: ToolScope::Either,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({ "workflowId": EXAMPLE_ID }), json!({ "workflowId": EXAMPLE_ID, "status": ["active"], "from": "2026-11-01T00:00:00Z", "limit": 25 })],
        handler: handler(list),
        ..Tool::default()
    });
    let get_tool = workflow_tool(Tool {
        name: "workflows.enrollments.get",
        title: "Read an Enrollment",
        description: "One Enrollment: where it is, what it waits on and when its next step runs (nextRunAt), how it started and ended, and its step log, with a line (outcome paused or resumed) where its workflow was paused or resumed while it ran.",
        input: z::object([("id", id())]),
        output: enrollment_detail().extend([("nextRunAt", instant().nullable())]),
        scope: ToolScope::Either,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        includes: vec!["settings.get"],
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(get),
        ..Tool::default()
    });
    let remove_tool = workflow_tool(Tool {
        name: "workflows.enrollments.remove",
        title: "Remove Records from a workflow",
        description: "Ends active Enrollments with the reason 'removed by hand'; no further step runs. One result per Enrollment. An ended Enrollment is never resumed: enrol the Record again to start it from the beginning.",
        input: z::object([("ids", z::array(id()).min(1))]),
        output: z::object([("results", z::array(item_result()))]),
        tables: vec!["workflow_enrollments"],
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("An ended Enrollment is never resumed; enrol the Record again (workflows.enrol) to start it from the beginning."),
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        examples: vec![json!({ "ids": [EXAMPLE_ID] })],
        handler: handler(remove),
        ..Tool::default()
    });
    let retry_tool = workflow_tool(Tool {
        name: "workflows.enrollments.retry",
        title: "Retry Enrollments",
        description: "Runs again the step Enrollments wait at because of a problem, once the problem is fixed: chosen Enrollments, or every one of a workflow (at a step).",
        input: z::object([("ids", z::array(id()).optional()), ("workflowId", id().optional()), ("stepId", key().optional())]),
        output: z::object([("results", z::array(item_result()))]),
        tables: vec!["workflow_enrollments"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        examples: vec![json!({ "ids": [EXAMPLE_ID] })],
        handler: handler(retry),
        ..Tool::default()
    });
    let wallet_tool = workflow_tool(Tool {
        name: WALLET_FUNDED,
        title: "Retry the steps that wait for the Wallet",
        description: "Runs again at once every step that waits for the Wallet to cover it, in the Sub-accounts the caller reaches, once a top-up funded it. Only a Wallet top-up calls it; one the Wallet still cannot cover waits again.",
        input: z::object([]),
        output: z::object([("results", z::array(item_result()))]),
        scope: ToolScope::Either,
        tables: vec!["workflow_enrollments"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        nested_in: Some(vec!["wallet.topups.create", "wallet.client-topups.create"]),
        examples: vec![json!({})],
        handler: handler(wallet_funded),
        ..Tool::default()
    });
    let logs_tool = workflow_tool(Tool {
        name: "workflows.logs.list",
        title: "List a workflow's step log",
        description: "A workflow's step log (its execution log), newest first: each step an Enrollment ran or skipped, with its outcome, and the Record it ran for, named, and a line (outcome paused or resumed) in each Enrollment's log where the workflow was paused or resumed while it ran. Filter by Enrollment, step, outcome, Record (recordId) and time (from and to, UTC instants); a page at a time (cursor). Shown as the caller's Role sees it.",
        input: page_input().extend(log_filter().shape().unwrap_or(&[]).iter().map(|(k, s)| (k.as_str(), s.clone())).collect::<Vec<_>>()),
        output: z::object([("entries", z::array(log_row())), ("cursor", z::string().nullable())]),
        scope: ToolScope::Either,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        includes: vec!["settings.get"],
        examples: vec![json!({ "workflowId": EXAMPLE_ID }), json!({ "workflowId": EXAMPLE_ID, "outcome": ["failed"], "from": "2026-11-01T00:00:00Z" })],
        handler: handler(logs),
        ..Tool::default()
    });
    let export_tool = workflow_tool(Tool {
        name: "workflows.logs.export",
        title: "Export a workflow's step log",
        description: "Exports a workflow's step log as a CSV, with workflows.logs.list's filters and sight (every match, newest first, at most 10,000): executed on, Record, step, outcome, branch and reason; never a step's input or output. The file comes back in the answer (fileName, csv). An export is a disclosure, so an internal agent waits for a person's approval.",
        input: log_filter(),
        output: z::object([("fileName", z::string()), ("csv", z::string()), ("count", z::number().int()), ("truncated", z::boolean())]),
        scope: ToolScope::Either,
        tables: vec!["workflow_enrollments"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("An export is a disclosure; it cannot be taken back."),
        sensitive: Some(Sensitivity { kind: SensitiveKind::BulkExport, applies_to: None, agents_only: false, agents_at_run_time: false }),
        permission: Permission { module: MODULE, action: RoleAction::Export },
        includes: vec!["settings.get"],
        examples: vec![json!({ "workflowId": EXAMPLE_ID }), json!({ "workflowId": EXAMPLE_ID, "from": "2026-11-01T00:00:00Z", "to": "2026-11-30T23:59:59Z" })],
        handler: handler(logs_export),
        ..Tool::default()
    });
    let problems_tool = workflow_tool(Tool {
        name: "workflows.problems.list",
        title: "List workflow problems",
        description: "What stops steps from running, one per problem (never one per Enrollment), each with the fix in plain words and how many Enrollments wait on it.",
        input: z::object([("workflowId", id().optional())]),
        output: z::object([("problems", z::array(workflow_problem()))]),
        scope: ToolScope::Either,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({ "workflowId": EXAMPLE_ID })],
        handler: handler(problems),
        ..Tool::default()
    });
    let stats_tool = workflow_tool(Tool {
        name: "workflows.stats.get",
        title: "Read a workflow's stats",
        description: "Counts per trigger and per step (entered, waiting, done, skipped, stopped), totals, and each A/B test's paths with their goal rate and confidence. Test runs never count.",
        input: z::object([("workflowId", id()), ("from", instant().optional()), ("to", instant().optional()), ("version", z::coerce_number().int().optional())]),
        output: z::object([
            ("triggers", z::array(z::object([("id", key()), ("kind", z::string()), ("description", z::string()), ("enrolled", z::number().int())]))),
            ("steps", z::array(z::object([("stepId", key()), ("entered", z::number().int()), ("waiting", z::number().int()), ("done", z::number().int()), ("skipped", z::number().int()), ("stopped", z::number().int())]))),
            ("totals", z::object([("enrolled", z::number().int()), ("active", z::number().int()), ("finished", z::number().int()), ("ended", z::number().int())])),
            ("tests", z::array(z::object([("stepId", key()), ("paths", z::array(z::object([("branch", key()), ("count", z::number().int()), ("goalRate", z::number()), ("confidence", z::number())]))), ("winner", key().nullable())]))),
        ]),
        scope: ToolScope::Either,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({ "workflowId": EXAMPLE_ID })],
        handler: handler(stats),
        ..Tool::default()
    });
    let messages_tool = workflow_tool(Tool {
        name: "workflows.messages.stats",
        title: "Read what workflows' messages came to",
        description: "For each workflow named (at most 50), what the emails and texts its steps sent came to, in a period (from and to, by when each was sent): emails sent, delivered, opened, clicked, replied, bounced and failed, texts sent, delivered, clicked and failed. A figure nobody tracks, or one the caller may not read (no view in Conversations or Email), is null. Test runs' messages count as sent messages do.",
        input: z::object([
            ("workflowIds", list_param(id()).refine(|ids| ids.as_array().is_some_and(|ids| !ids.is_empty() && ids.len() <= 50), "Name between 1 and 50 workflows.")),
            ("from", instant().optional()),
            ("to", instant().optional()),
        ]),
        output: z::object([("workflows", z::array(message_stats()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({ "workflowIds": [EXAMPLE_ID] }), json!({ "workflowIds": [EXAMPLE_ID], "from": "2026-11-01T00:00:00Z" })],
        handler: handler(message_stats_of),
        ..Tool::default()
    });
    let ab_end_tool = workflow_tool(Tool {
        name: "workflows.ab-tests.end",
        title: "End an A/B test",
        description: "Publishes a new version that sends everyone to the winning path; Enrollments already on a path keep it. An internal assistant needs a person's approval.",
        input: z::object([("workflowId", id()), ("stepId", key()), ("winner", key())]),
        output: z::object([("workflow", workflow()), ("version", version_summary_schema())]),
        scope: ToolScope::Either,
        tables: vec!["workflows", "workflow_versions"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Publish },
        sensitive: Some(PUBLISHES),
        includes: vec![ACCOUNT_PLAN_LIMIT],
        examples: vec![json!({ "workflowId": EXAMPLE_ID, "stepId": "test1", "winner": "a" })],
        handler: handler(ab_end),
        ..Tool::default()
    });
    let check_tool = workflow_tool(Tool {
        name: "workflows.enrol.check",
        title: "Check a workflow before a bulk enrolment",
        description: "For records.bulk.start only: whether a workflow is published and takes Records by hand now (and why not), and whether its live version sends messages.",
        input: z::object([("workflowId", id())]),
        output: z::object([("name", z::string()), ("enrols", z::boolean()), ("reason", z::string().nullable()), ("sends", z::boolean())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        nested_in: Some(vec!["records.bulk.start"]),
        examples: vec![json!({ "workflowId": EXAMPLE_ID })],
        handler: handler(check),
        ..Tool::default()
    });
    vec![enrol_tool, list_tool, get_tool, remove_tool, retry_tool, wallet_tool, logs_tool, export_tool, problems_tool, stats_tool, messages_tool, ab_end_tool, check_tool]
}
