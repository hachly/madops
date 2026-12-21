// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::context::Ctx;
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::js::date_parse;
use madops_base::json::iso_ms;
use madops_base::record::{Place, RecordUndoTarget, Restored, db_of};
use madops_base::seams::engine::{EventAt, ScheduledEventInput, schedule_event};
use madops_base::shared::recurrence::{RecurrenceBeside, RecurrenceStart, next_recurrence, parse_recurrence};
use madops_base::tool::RoleAction;
use serde_json::{Map, Value, json};

use crate::deps::Deps;
use crate::store::{SCHEDULE, UndoTarget, load};

pub const RUN_TOOL: &str = "reports.schedules.run";
pub const ROLLUP_RUN_TOOL: &str = "reports.schedules.rollup.run";
pub const RUN_EVENT: &str = "reports.schedule-due";

fn run_event(schedule_id: &str, at: &str, now: i64, account: bool) -> ScheduledEventInput {
    let mut data = Map::new();
    data.insert("scheduleId".into(), json!(schedule_id));
    ScheduledEventInput {
        key: format!("reports.schedule-run:{schedule_id}"),
        kind: RUN_EVENT.into(),
        record_kind: Some(SCHEDULE.kind.into()),
        record_id: Some(schedule_id.into()),
        data: Some(data),
        at: EventAt::Text(at.into()),
        now: Some(now),
        tool: Some(if account { ROLLUP_RUN_TOOL } else { RUN_TOOL }.into()),
    }
}

pub async fn keep_run(ctx: &Ctx, schedule_id: &str, at: Option<&str>, db: Option<&Db>, rollup: bool) -> Result<(), Error> {
    let account = db.is_none() && ctx.tenant.sub_account_id.is_none();
    let Some(at) = at else { return Ok(()) };
    if account && !rollup {
        return Ok(());
    }
    let db = match db {
        Some(db) => db,
        None => db_of(ctx)?,
    };
    schedule_event(db, &run_event(schedule_id, at, ctx.now(), account)).await
}

async fn in_place(db: &Db, sub_account_id: Option<&str>, event: &ScheduledEventInput) -> Result<(), Error> {
    let here = db.query_opt("SELECT tenancy.sub_account_id()::text AS id", &[]).await?.and_then(|r| r.str("id"));
    let Some(sub) = sub_account_id.filter(|s| here.as_deref() != Some(*s)) else { return schedule_event(db, event).await };
    let entered = db.query_opt("SELECT tenancy.enter_sub_account($1::uuid)::boolean AS ok", &[Param::from(sub)]).await?.and_then(|r| r.bool("ok"));
    if entered != Some(true) {
        return Err(Error::other(format!("report schedule's Sub-account {sub} is not in this undo's reach")));
    }
    let planned = schedule_event(db, event).await;
    db.query_opt("SELECT tenancy.leave_sub_account()::boolean AS ok", &[]).await?;
    planned
}

pub fn next_after(rule: &Value, now: i64, otherwise: &str) -> Option<String> {
    let text = rule.get("rule").and_then(Value::as_str).unwrap_or("");
    let Ok(read) = parse_recurrence(text, &RecurrenceBeside::default()) else { return Some(otherwise.to_owned()) };
    let start = RecurrenceStart {
        date: rule.get("startsOn").and_then(Value::as_str).unwrap_or("").to_owned(),
        time: rule.get("startsAt").and_then(Value::as_str).unwrap_or("08:00").to_owned(),
        time_zone: rule.get("timeZone").and_then(Value::as_str).unwrap_or("").to_owned(),
    };
    next_recurrence(&read, &start, now + 1).map(|next| iso_ms(next.at))
}

pub struct ScheduleUndo {
    pub deps: Arc<Deps>,
    pub base: UndoTarget,
}

impl ScheduleUndo {
    pub fn new(deps: Arc<Deps>) -> Self {
        Self { deps, base: UndoTarget { spec: &SCHEDULE, empty: None, account: Some((crate::common::MODULE, RoleAction::Edit)) } }
    }

    fn now(&self, ctx: Option<&Ctx>) -> i64 {
        ctx.map(Ctx::now).or_else(|| self.deps.platform().ok().map(madops_base::Platform::now)).unwrap_or(0)
    }
}

#[async_trait]
impl RecordUndoTarget for ScheduleUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        self.base.account()
    }

    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        self.base.lock_version(db, place, record_id).await
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, was: Option<&Value>, ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let now = self.now(ctx);
        let mut put_back = state.clone();
        if let Some(object) = state.as_object() {
            let due = object.get("nextRunAt").and_then(Value::as_str);
            let rule = object.get("rule").filter(|r| r.is_object());
            let deleted = object.get("deletedAt").is_some_and(madops_base::js::truthy);
            if object.get("status").and_then(Value::as_str) == Some("active") && !deleted {
                if let (Some(due), Some(rule)) = (due, rule) {
                    if date_parse(due).is_some_and(|at| at <= now) {
                        let mut next = object.clone();
                        next.insert("nextRunAt".into(), next_after(rule, now, due).map_or(Value::Null, Value::String));
                        put_back = Value::Object(next);
                    }
                }
            }
        }
        let out = self.base.restore(db, place, record_id, &put_back, was, ctx).await?;
        let back = load(db, &SCHEDULE, &place.account_id, record_id, false).await?;
        if let Some(back) = back {
            let at = back.state.get("nextRunAt").and_then(Value::as_str);
            let runs = back.sub_account_id.is_some() || back.state.get("clientIds").is_some_and(Value::is_array);
            let live = back.state.get("deletedAt").is_some_and(Value::is_null) && back.state.get("status").and_then(Value::as_str) == Some("active");
            if let (true, true, Some(at)) = (runs, live, at) {
                in_place(db, back.sub_account_id.as_deref(), &run_event(record_id, at, now, back.sub_account_id.is_none())).await?;
            }
        }
        Ok(out)
    }
}
