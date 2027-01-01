// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use madops_base::context::{ChangeLine, Ctx, Place as LinePlace, kept};
use madops_base::db::{Db, Param, Row};
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base::ids::new_id;
use madops_base::js::date_parse;
use madops_base::json::iso_ms;
use madops_base::record::Place;
use madops_base::record::state::{Put, RecordUndoTarget, Restored, UndoItem};
use madops_base::record::util::EXAMPLE_ID;
use madops_base::seams::engine::{ScheduledEventInput, cancel_events, due_event, schedule_event, take_due};
use madops_base::shared::local_time::{add_months, date_of, instant_at, offset_at};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::js::Obj;
use crate::pause_history::PauseCause;
use madops_base::shared::wall_clock::time_zone;
use crate::schemas::{id, instant};
use crate::store::{Change, Scope, db_of, find_workflow, save_workflow, scope_of};
use crate::timed::{ZONE_READ, timed_now};
use crate::tools::common::{MODULE, workflow_tool};

pub const PAUSE_KIND: &str = "workflow-scheduled-pause";
pub const PAUSE_TOOL: &str = "workflows.scheduled-pauses.run";
const PAUSE_EVENT: &str = "workflows.scheduled-pause.due";
pub const MOST_PAUSES: usize = 15;
const YEAR_MS: i64 = 366 * 86_400_000;

const NOT_COPIED: &str = "A scheduled pause names workflows of its own Sub-account by id.";

#[derive(Clone, Debug)]
struct PauseRow {
    id: String,
    sub_account_id: String,
    account_id: String,
    name: String,
    starts_at: i64,
    ends_at: i64,
    yearly: bool,
    time_zone: String,
    workflow_ids: Vec<String>,
    paused_ids: Vec<String>,
    version: i64,
    deleted_at: Option<i64>,
}

impl PauseRow {
    fn from_row(row: &Row) -> Self {
        PauseRow {
            id: row.string("id"),
            sub_account_id: row.string("sub_account_id"),
            account_id: row.string("account_id"),
            name: row.string("name"),
            starts_at: row.ms("starts_at").unwrap_or(0),
            ends_at: row.ms("ends_at").unwrap_or(0),
            yearly: row.bool("yearly").unwrap_or(false),
            time_zone: row.string("time_zone"),
            workflow_ids: crate::js::strings(Some(&row.value("workflow_ids"))),
            paused_ids: crate::js::strings(Some(&row.value("paused_ids"))),
            version: row.i64("version").unwrap_or(0),
            deleted_at: row.ms("deleted_at"),
        }
    }
}

const COLUMNS: &str = "id, sub_account_id, account_id, name, starts_at, ends_at, yearly, time_zone, workflow_ids, paused_ids, version, deleted_at";

static SCHEDULED_PAUSE: LazyLock<z::Schema> = LazyLock::new(|| {
    z::object([
        ("id", id()),
        ("name", z::string()),
        ("from", instant()),
        ("to", instant()),
        ("yearly", z::boolean()),
        ("timeZone", z::string()),
        ("workflowIds", z::array(id())),
        ("active", z::boolean()),
        ("pausedWorkflowIds", z::array(id())),
    ])
});

fn pause_out(row: &PauseRow, now: i64) -> Value {
    json!({
        "id": row.id,
        "name": row.name,
        "from": iso_ms(row.starts_at),
        "to": iso_ms(row.ends_at),
        "yearly": row.yearly,
        "timeZone": row.time_zone,
        "workflowIds": row.workflow_ids,
        "active": row.starts_at <= now && now < row.ends_at,
        "pausedWorkflowIds": row.paused_ids,
    })
}

fn state_of(row: &PauseRow) -> Obj {
    let mut out = Obj::new();
    out.insert("id".into(), json!(row.id));
    out.insert("name".into(), json!(row.name));
    out.insert("from".into(), json!(iso_ms(row.starts_at)));
    out.insert("to".into(), json!(iso_ms(row.ends_at)));
    out.insert("yearly".into(), json!(row.yearly));
    out.insert("timeZone".into(), json!(row.time_zone));
    out.insert("workflowIds".into(), json!(row.workflow_ids));
    out.insert("deletedAt".into(), json!(row.deleted_at.map(iso_ms)));
    out
}

fn changed_label(from: Option<&Value>, to: &Value) -> Option<(String, String)> {
    let from = from.and_then(Value::as_object)?;
    let to = to.as_object()?;
    let before = from.get("name").and_then(Value::as_str)?;
    let after = to.get("name").and_then(Value::as_str)?;
    let rest = |o: &Obj| -> Obj { o.iter().filter(|(k, _)| k.as_str() != "name").map(|(k, v)| (k.clone(), v.clone())).collect() };
    (before != after && rest(from) == rest(to)).then(|| (before.to_owned(), after.to_owned()))
}

async fn rename_pause(db: &Db, place: &Place, id: &str, name: &str) -> Result<PauseRow, Error> {
    let rows = db
        .query(
            &format!("UPDATE workflow_scheduled_pauses SET name = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING {COLUMNS}"),
            &[Param::from(&place.sub_account_id), Param::from(&place.account_id), Param::from(id), Param::from(name)],
        )
        .await?;
    rows.first().map(PauseRow::from_row).ok_or_else(|| Error::other(format!("scheduled pause {id} is gone")))
}

fn log_pause(ctx: &Ctx, before: Option<&PauseRow>, after: &PauseRow) {
    let mut line = ChangeLine::new(PAUSE_KIND, after.id.clone(), before.map(state_of), Some(state_of(after)), before.map(|b| b.version), after.version);
    line.sub_account = LinePlace::of(Some(after.sub_account_id.clone()));
    ctx.activity.change(line);
}

pub fn year_on(at: i64, zone: &str, years: i64) -> i64 {
    let wall = iso_ms(at + offset_at(at, zone));
    instant_at(&add_months(&date_of(at, zone), 12 * years), wall.get(11..19).unwrap_or(""), zone)
}

fn ahead(from: i64, to: i64, zone: &str, now: i64) -> (i64, i64) {
    let (mut f, mut t) = (from, to);
    let mut k = 1;
    while k <= 50 && t <= now {
        (f, t) = (year_on(from, zone, k), year_on(to, zone, k));
        k += 1;
    }
    (f, t)
}

struct Range<'a> {
    at: usize,
    name: String,
    from: i64,
    to: i64,
    yearly: bool,
    zone: &'a str,
    workflow_ids: &'a [String],
}

fn years_of(r: &Range, span: i64) -> Vec<(i64, i64)> {
    if !r.yearly {
        return vec![(r.from, r.to)];
    }
    (-span..=span).map(|k| (year_on(r.from, r.zone, k), year_on(r.to, r.zone, k))).collect()
}

fn overlap(a: &Range, b: &Range) -> bool {
    let (wide, near) = if a.yearly { (a, b) } else { (b, a) };
    let span = ((a.from - b.from).abs() as f64 / YEAR_MS as f64).ceil() as i64 + 1;
    let nears = years_of(near, 1);
    years_of(wide, span).iter().any(|&(af, at)| nears.iter().any(|&(bf, bt)| af < bt && bf < at))
}

fn rule_problems(list: &[Range]) -> Vec<FieldProblem> {
    if list.len() > MOST_PAUSES {
        return vec![FieldProblem::new("pauses", format!("A Sub-account keeps at most {MOST_PAUSES} scheduled pauses."))];
    }
    for a in list {
        for b in list {
            if b.at <= a.at {
                continue;
            }
            let shared: Vec<&String> = a.workflow_ids.iter().filter(|id| b.workflow_ids.contains(id)).collect();
            if !shared.is_empty() && overlap(a, b) {
                let named = if a.name.is_empty() { String::new() } else { format!(" ({})", a.name) };
                let many = if shared.len() == 1 { "a workflow is".to_owned() } else { format!("{} workflows are", shared.len()) };
                return vec![FieldProblem::new(
                    format!("pauses.{}.workflowIds", b.at),
                    format!("This pause overlaps pause {}{named}, and {many} in both; a workflow is in one pause at a time.", a.at + 1),
                )];
            }
        }
    }
    Vec::new()
}

fn event_key(id: &str, edge: &str) -> String {
    format!("workflows.scheduled-pause:{id}:{edge}")
}

async fn plan(db: &Db, given: PauseRow) -> Result<PauseRow, Error> {
    cancel_events(db, &format!("workflows.scheduled-pause:{}:%", given.id)).await?;
    let now = timed_now();
    if given.deleted_at.is_some() {
        return Ok(given);
    }
    let mut row = given;
    if row.yearly && row.ends_at <= now {
        let (from, to) = ahead(row.starts_at, row.ends_at, &row.time_zone, now);
        let rows = db
            .query(
                &format!("UPDATE workflow_scheduled_pauses SET starts_at = $4, ends_at = $5 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING {COLUMNS}"),
                &[Param::from(&row.sub_account_id), Param::from(&row.account_id), Param::from(&row.id), Param::from(iso_ms(from)), Param::from(iso_ms(to))],
            )
            .await?;
        if let Some(next) = rows.first() {
            row = PauseRow::from_row(next);
        }
    }
    if row.ends_at <= now {
        return Ok(row);
    }
    for edge in ["start", "end"] {
        let at = if edge == "start" { row.starts_at.max(now) } else { row.ends_at };
        let mut data = Map::new();
        data.insert("pauseId".into(), json!(row.id));
        data.insert("edge".into(), json!(edge));
        let input = ScheduledEventInput { now: Some(now), tool: Some(PAUSE_TOOL.to_owned()), data: Some(data), ..ScheduledEventInput::new(event_key(&row.id, edge), PAUSE_EVENT, at) };
        schedule_event(db, &input).await?;
    }
    Ok(row)
}

fn scope_at(row: &PauseRow) -> Scope {
    Scope { account_id: row.account_id.clone(), sub_account_id: Some(row.sub_account_id.clone()) }
}

async fn resume_paused(ctx: &Ctx, row: &PauseRow) -> Result<(), Error> {
    let db = db_of(ctx)?;
    for id in &row.paused_ids {
        let workflow = find_workflow(db, &scope_at(row), id, true, false).await?;
        if let Some(workflow) = workflow.filter(|w| w.status == "paused") {
            save_workflow(ctx, &workflow, Change { status: Some("published".to_owned()), ..Change::default() }).await?;
        }
    }
    Ok(())
}

async fn pauses_here(db: &Db, account_id: &str, sub_account_id: Option<&str>, lock: bool) -> Result<Vec<PauseRow>, Error> {
    let rows = db
        .query(
            &format!("SELECT {COLUMNS} FROM workflow_scheduled_pauses WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL ORDER BY starts_at, id {}", if lock { "FOR UPDATE" } else { "" }),
            &[Param::from(sub_account_id), Param::from(account_id)],
        )
        .await?;
    Ok(rows.iter().map(PauseRow::from_row).collect())
}

fn ranges_of(rows: &[PauseRow]) -> Vec<Range<'_>> {
    rows.iter()
        .enumerate()
        .map(|(at, row)| Range { at, name: row.name.clone(), from: row.starts_at, to: row.ends_at, yearly: row.yearly, zone: &row.time_zone, workflow_ids: &row.workflow_ids })
        .collect()
}

pub struct ScheduledPauseUndo;

#[async_trait]
impl RecordUndoTarget for ScheduledPauseUndo {
    fn includes(&self) -> Vec<String> {
        vec!["settings.get".to_owned()]
    }

    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        let rows = db
            .query(
                "SELECT version FROM workflow_scheduled_pauses WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE",
                &[Param::from(&place.sub_account_id), Param::from(&place.account_id), Param::from(record_id)],
            )
            .await?;
        Ok(rows.first().and_then(|r| r.i64("version")))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        if let Some((before, after)) = changed_label(was, state) {
            let row = rename_pause(db, place, record_id, &after).await?;
            let named = |name: String| {
                let mut o = Obj::new();
                o.insert("name".into(), json!(name));
                o
            };
            return Ok(Restored { version: row.version, also_changed: None, put: Some(Put { before: Some(named(before)), after: Some(named(after)) }) });
        }
        let mut values = vec![Param::from(&place.sub_account_id), Param::from(&place.account_id), Param::from(record_id)];
        let sql = if state.is_null() {
            format!("UPDATE workflow_scheduled_pauses SET deleted_at = now(), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING {COLUMNS}")
        } else {
            let text = |k: &str| state.get(k).and_then(Value::as_str).map(str::to_owned);
            values.extend([
                Param::from(text("name")),
                Param::from(text("from")),
                Param::from(text("to")),
                Param::from(state.get("yearly").and_then(Value::as_bool)),
                Param::from(text("timeZone")),
                Param::array(&crate::js::strings(state.get("workflowIds"))),
                Param::from(text("deletedAt")),
            ]);
            format!(
                "UPDATE workflow_scheduled_pauses SET name = $4, starts_at = $5, ends_at = $6, yearly = $7, time_zone = $8, workflow_ids = $9, deleted_at = $10, version = version + 1
            WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING {COLUMNS}"
            )
        };
        let rows = db.query(&sql, &values).await?;
        Ok(Restored { version: rows.first().and_then(|r| r.i64("version")).unwrap_or(0), also_changed: None, put: None })
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        let ranges: Vec<&UndoItem> = items.iter().filter(|item| !matches!(&item.was, Some(Value::Object(was)) if was.contains_key("name") && was.len() == 1)).collect();
        if ranges.is_empty() {
            return Ok(());
        }
        let db = db_of(ctx)?;
        let live = pauses_here(db, &place.account_id, Some(&place.sub_account_id), true).await?;
        if let Some(problem) = rule_problems(&ranges_of(&live)).into_iter().next() {
            return Err(Error::Tool(ToolError::new(ErrorCode::InvalidInput, problem.message.clone()).with_fields(vec![FieldProblem::new("entryId", problem.message)])));
        }
        for item in ranges {
            let rows = db
                .query(
                    &format!("SELECT {COLUMNS} FROM workflow_scheduled_pauses WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE"),
                    &[Param::from(&place.sub_account_id), Param::from(&place.account_id), Param::from(&item.record_id)],
                )
                .await?;
            let Some(row) = rows.first().map(PauseRow::from_row) else { continue };
            let cleared = db
                .query(
                    &format!("UPDATE workflow_scheduled_pauses SET paused_ids = '{{}}' WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING {COLUMNS}"),
                    &[Param::from(&place.sub_account_id), Param::from(&place.account_id), Param::from(&item.record_id)],
                )
                .await?;
            resume_paused(ctx, &row).await?;
            plan(db, cleared.first().map(PauseRow::from_row).unwrap_or(row)).await?;
        }
        Ok(())
    }
}

pub fn undo_targets() -> Vec<(&'static str, Arc<dyn RecordUndoTarget>)> {
    vec![(PAUSE_KIND, Arc::new(ScheduledPauseUndo))]
}

async fn list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let rows = pauses_here(db_of(&ctx)?, &ctx.tenant.account_id, ctx.tenant.sub_account_id.as_deref(), false).await?;
    Ok(json!({ "pauses": rows.iter().map(|row| pause_out(row, timed_now())).collect::<Vec<_>>(), "most": MOST_PAUSES }))
}

struct Wanted {
    at: usize,
    id: Option<String>,
    name: Option<String>,
    from_ms: i64,
    to_ms: i64,
    yearly: bool,
    zone: String,
    workflow_ids: Vec<String>,
}

fn unique(list: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    list.into_iter().filter(|id| seen.insert(id.clone())).collect()
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let scope = scope_of(&ctx);
    let sub = scope.sub_account_id.clone().unwrap_or_default();
    let now = timed_now();
    let given = input.get("pauses").and_then(Value::as_array).cloned().unwrap_or_default();
    let wanted: Vec<Wanted> = given
        .iter()
        .enumerate()
        .map(|(at, p)| Wanted {
            at,
            id: p.get("id").and_then(Value::as_str).map(str::to_owned),
            name: p.get("name").and_then(Value::as_str).map(str::to_owned),
            from_ms: p.get("from").and_then(Value::as_str).and_then(date_parse).unwrap_or(0),
            to_ms: p.get("to").and_then(Value::as_str).and_then(date_parse).unwrap_or(0),
            yearly: p.get("yearly").and_then(Value::as_bool).unwrap_or(false),
            zone: p.get("timeZone").and_then(Value::as_str).unwrap_or("UTC").to_owned(),
            workflow_ids: unique(crate::js::strings(p.get("workflowIds"))),
        })
        .collect();
    let mut problems: Vec<FieldProblem> = Vec::new();
    for p in &wanted {
        if p.to_ms <= p.from_ms {
            problems.push(FieldProblem::new(format!("pauses.{}.to", p.at), "A pause ends after it starts."));
        } else if p.yearly && p.to_ms - p.from_ms >= 365 * 86_400_000 {
            problems.push(FieldProblem::new(format!("pauses.{}.to", p.at), "A yearly pause is shorter than a year."));
        } else if !p.yearly && p.to_ms <= now && p.id.is_none() {
            problems.push(FieldProblem::new(format!("pauses.{}.to", p.at), "This pause is already over; give it a time ahead, or make it yearly."));
        }
    }
    let ids: Vec<String> = wanted.iter().filter_map(|p| p.id.clone()).collect();
    if unique(ids.clone()).len() != ids.len() {
        problems.push(FieldProblem::new("pauses", "Two pauses carry the same id."));
    }
    if problems.is_empty() {
        let ranges: Vec<Range> = wanted
            .iter()
            .map(|p| Range { at: p.at, name: p.name.clone().unwrap_or_default(), from: p.from_ms, to: p.to_ms, yearly: p.yearly, zone: &p.zone, workflow_ids: &p.workflow_ids })
            .collect();
        if let Some(rule) = rule_problems(&ranges).into_iter().next() {
            problems.push(rule);
        }
    }
    let named = unique(wanted.iter().flat_map(|p| p.workflow_ids.clone()).collect());
    let known = db
        .query(
            "SELECT id FROM workflows WHERE account_id = $1 AND sub_account_id = $2 AND id = ANY ($3::uuid[]) AND deleted_at IS NULL",
            &[Param::from(&scope.account_id), Param::from(&sub), Param::array(&named)],
        )
        .await?;
    let here: HashSet<String> = known.iter().map(|r| r.string("id")).collect();
    for p in &wanted {
        if p.workflow_ids.iter().any(|id| !here.contains(id)) {
            problems.push(FieldProblem::new(format!("pauses.{}.workflowIds", p.at), "One of these workflows is not found in this Sub-account."));
        }
    }
    let old = pauses_here(db, &ctx.tenant.account_id, ctx.tenant.sub_account_id.as_deref(), true).await?;
    for p in &wanted {
        if let Some(id) = &p.id
            && !old.iter().any(|row| &row.id == id)
        {
            problems.push(FieldProblem::new(format!("pauses.{}.id", p.at), "This pause is not found; leave its id out to add it."));
        }
    }
    if let Some(first) = problems.first() {
        let message = first.message.clone();
        return Err(Error::Tool(ToolError::new(ErrorCode::InvalidInput, message).with_fields(problems)));
    }

    let place = Place { sub_account_id: sub.clone(), account_id: scope.account_id.clone() };
    let mut changed = false;
    for row in &old {
        if wanted.iter().any(|p| p.id.as_deref() == Some(row.id.as_str())) {
            continue;
        }
        let rows = db
            .query(
                &format!("UPDATE workflow_scheduled_pauses SET deleted_at = now(), paused_ids = '{{}}', version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING {COLUMNS}"),
                &[Param::from(&sub), Param::from(&scope.account_id), Param::from(&row.id)],
            )
            .await?;
        resume_paused(&ctx, row).await?;
        if let Some(next) = rows.first() {
            let planned = plan(db, PauseRow::from_row(next)).await?;
            log_pause(&ctx, Some(row), &planned);
            changed = true;
        }
    }
    for p in &wanted {
        let was = p.id.as_ref().and_then(|id| old.iter().find(|row| &row.id == id));
        let same_range = was.is_some_and(|was| {
            was.starts_at == p.from_ms
                && was.ends_at == p.to_ms
                && was.yearly == p.yearly
                && was.time_zone == p.zone
                && was.workflow_ids.len() == p.workflow_ids.len()
                && was.workflow_ids.iter().all(|id| p.workflow_ids.contains(id))
        });
        if let Some(was) = was
            && same_range
        {
            let name = p.name.clone().unwrap_or_default();
            if was.name != name {
                let renamed = rename_pause(db, &place, &was.id, &name).await?;
                log_pause(&ctx, Some(was), &renamed);
                changed = true;
            }
            continue;
        }
        let values = [
            Param::from(&sub),
            Param::from(&scope.account_id),
            Param::from(was.map(|w| w.id.clone()).unwrap_or_else(new_id)),
            Param::from(p.name.clone().unwrap_or_default()),
            Param::from(iso_ms(p.from_ms)),
            Param::from(iso_ms(p.to_ms)),
            Param::from(p.yearly),
            Param::from(&p.zone),
            Param::array(&p.workflow_ids),
        ];
        let sql = if was.is_some() {
            format!(
                "UPDATE workflow_scheduled_pauses SET name = $4, starts_at = $5, ends_at = $6, yearly = $7, time_zone = $8, workflow_ids = $9, paused_ids = '{{}}', version = version + 1
                WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING {COLUMNS}"
            )
        } else {
            format!("INSERT INTO workflow_scheduled_pauses (sub_account_id, account_id, id, name, starts_at, ends_at, yearly, time_zone, workflow_ids) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING {COLUMNS}")
        };
        let rows = db.query(&sql, &values).await?;
        let Some(next) = rows.first().map(PauseRow::from_row) else { continue };
        if let Some(was) = was {
            resume_paused(&ctx, was).await?;
        }
        let planned = plan(db, next).await?;
        log_pause(&ctx, was, &planned);
        changed = true;
    }
    let rows = pauses_here(db, &ctx.tenant.account_id, ctx.tenant.sub_account_id.as_deref(), false).await?;
    let out = json!({ "pauses": rows.iter().map(|row| pause_out(row, now)).collect::<Vec<_>>(), "most": MOST_PAUSES });
    Ok(if changed { out } else { kept(&ctx, out) })
}

const LEEWAY_MS: i64 = 60_000;

async fn run(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let none = |ctx: &Ctx| kept(ctx, json!({ "paused": [], "resumed": [] }));
    if !take_due(db, input.get("eventId").and_then(Value::as_str).unwrap_or("")).await? {
        return Ok(none(&ctx));
    }
    let data = input.get("data").cloned().unwrap_or(Value::Null);
    let pause_id = data.get("pauseId").and_then(Value::as_str).map(str::to_owned);
    let edge = data.get("edge").and_then(Value::as_str);
    let (Some(sub), Some(pause_id)) = (ctx.tenant.sub_account_id.clone(), pause_id) else { return Ok(none(&ctx)) };
    let rows = db
        .query(
            &format!("SELECT {COLUMNS} FROM workflow_scheduled_pauses WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL FOR UPDATE"),
            &[Param::from(&sub), Param::from(&ctx.tenant.account_id), Param::from(&pause_id)],
        )
        .await?;
    let Some(row) = rows.first().map(PauseRow::from_row) else { return Ok(none(&ctx)) };
    let now = timed_now();
    let why = || Some(PauseCause::Schedule { range_id: row.id.clone() });
    if edge == Some("start") {
        if now + LEEWAY_MS < row.starts_at || now >= row.ends_at {
            return Ok(none(&ctx));
        }
        let mut paused: Vec<String> = Vec::new();
        for id in &row.workflow_ids {
            let workflow = find_workflow(db, &scope_at(&row), id, true, false).await?;
            let Some(workflow) = workflow.filter(|w| w.status == "published") else { continue };
            save_workflow(&ctx, &workflow, Change { status: Some("paused".to_owned()), why: why(), ..Change::default() }).await?;
            paused.push(id.clone());
        }
        if paused.is_empty() {
            return Ok(none(&ctx));
        }
        let all = unique(row.paused_ids.iter().chain(paused.iter()).cloned().collect());
        db.query(
            "UPDATE workflow_scheduled_pauses SET paused_ids = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            &[Param::from(&sub), Param::from(&row.account_id), Param::from(&row.id), Param::array(&all)],
        )
        .await?;
        return Ok(json!({ "paused": paused, "resumed": [] }));
    }
    if now + LEEWAY_MS < row.ends_at {
        plan(db, row).await?;
        return Ok(none(&ctx));
    }
    let (from, to) = if row.yearly { ahead(row.starts_at, row.ends_at, &row.time_zone, now + LEEWAY_MS) } else { (row.starts_at, (row.starts_at + 1).max(row.ends_at.min(now))) };
    let next = db
        .query(
            &format!("UPDATE workflow_scheduled_pauses SET paused_ids = '{{}}', starts_at = $4, ends_at = $5 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING {COLUMNS}"),
            &[Param::from(&sub), Param::from(&row.account_id), Param::from(&row.id), Param::from(iso_ms(from)), Param::from(iso_ms(to))],
        )
        .await?;
    let mut resumed: Vec<String> = Vec::new();
    for id in &row.paused_ids {
        let workflow = find_workflow(db, &scope_at(&row), id, true, false).await?;
        let Some(workflow) = workflow.filter(|w| w.status == "paused") else { continue };
        save_workflow(&ctx, &workflow, Change { status: Some("published".to_owned()), why: why(), ..Change::default() }).await?;
        resumed.push(id.clone());
    }
    if let Some(next) = next.first() {
        plan(db, PauseRow::from_row(next)).await?;
    }
    Ok(if resumed.is_empty() && !row.yearly { none(&ctx) } else { json!({ "paused": [], "resumed": resumed }) })
}

pub fn tools() -> Vec<Tool> {
    let page = || z::object([("pauses", z::array(SCHEDULED_PAUSE.clone())), ("most", z::number().int())]);
    let list_tool = workflow_tool(Tool {
        name: "workflows.scheduled-pauses.list",
        title: "List scheduled pauses",
        description: "Use this to read the Sub-account's scheduled pauses: each date and time range (once or every year), the workflows it pauses, and whether it is running now.",
        input: z::object([]),
        output: page(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        copy: CopyRule::not_applicable(NOT_COPIED),
        examples: vec![json!({})],
        handler: handler(list),
        ..Tool::default()
    });
    let update_tool = workflow_tool(Tool {
        name: "workflows.scheduled-pauses.update",
        title: "Set the scheduled pauses",
        description: "Use this to set the Sub-account's scheduled pauses, all of them at once: up to 15 date and time ranges (from, to; yearly repeats one every year at the same local date and time in timeZone), each naming the workflows it pauses (ids from workflows.list). During a range its published workflows are paused as workflows.pause does, and they resume at its end. A range left out is removed; one with its id is changed; no workflow may be in two ranges that overlap.",
        input: z::object([(
            "pauses",
            z::array(z::object([
                ("id", id().optional()),
                ("name", z::string().trim().max(200).optional()),
                ("from", instant()),
                ("to", instant()),
                ("yearly", z::boolean().optional()),
                ("timeZone", time_zone().optional()),
                ("workflowIds", z::array(id()).min(1).max(500)),
            ]))
            .max(MOST_PAUSES),
        )]),
        output: page(),
        tables: vec!["workflow_scheduled_pauses", "workflows", "workflow_pauses"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::ManageSettings },
        includes: vec!["settings.get"],
        copy: CopyRule::not_applicable(NOT_COPIED),
        examples: vec![json!({ "pauses": [{ "name": "Christmas closing", "from": "2026-12-24T17:00:00.000Z", "to": "2026-12-27T08:00:00.000Z", "yearly": true, "timeZone": "Europe/London", "workflowIds": [EXAMPLE_ID] }] })],
        handler: handler(update),
        ..Tool::default()
    });
    let run_tool = workflow_tool(Tool {
        name: PAUSE_TOOL,
        title: "Start or end a scheduled pause",
        description: "Pauses the workflows of a scheduled pause at its start, and resumes the ones it paused at its end; a yearly pause then moves a year on. The engine hands it each due event; only the platform calls it.",
        input: due_event(),
        output: z::object([("paused", z::array(id())), ("resumed", z::array(id()))]),
        tables: vec!["workflow_scheduled_pauses", "workflows", "workflow_pauses"],
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("A workflow a scheduled pause paused is resumed with workflows.resume; one it resumed is paused with workflows.pause."),
        principals: vec![PrincipalKind::System],
        permission: Permission { module: MODULE, action: RoleAction::View },
        platform_calls: vec![ZONE_READ],
        copy: CopyRule::not_applicable(NOT_COPIED),
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": PAUSE_EVENT, "recordKind": null, "recordId": null, "data": { "pauseId": EXAMPLE_ID, "edge": "start" }, "activityId": null, "occurredAt": "2026-12-24T17:00:00.000Z" })],
        handler: handler(run),
        ..Tool::default()
    });
    vec![list_tool, update_tool, run_tool]
}
