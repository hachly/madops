// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::LazyLock;

use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::record::Place;
use madops_base::record::hooks::{TrashFollower, TrashMove, UndoLine};
use madops_base::seams::engine::{ScheduledEventInput, hold_enrollments, resume_enrollments, schedule_event};
use regex::Regex;
use serde_json::{Map, Value};

pub const RECORD_TRASH_MOVED: &str = "workflows.record.trash-moved";

static UUID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$").expect("uuid pattern"));

pub fn trashed_reason(kind: Option<&str>) -> String {
    let noun = match kind {
        Some("contact") => "Contact",
        Some("company") => "Company",
        Some("opportunity") => "Opportunity",
        _ => "Record",
    };
    format!("Its {noun} is in the trash.")
}

fn unique(ids: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for id in ids {
        if !out.contains(id) {
            out.push(id.clone());
        }
    }
    out
}

async fn active_on(db: &Db, place: &Place, record_ids: &[String]) -> Result<Vec<(String, String)>, Error> {
    if record_ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = db
        .query(
            "SELECT id, workflow_id FROM workflow_enrollments
      WHERE sub_account_id = $1 AND account_id = $2 AND record_id = ANY ($3::uuid[]) AND status = 'active' AND NOT test AND deleted_at IS NULL
      ORDER BY id",
            &[Param::from(&place.sub_account_id), Param::from(&place.account_id), Param::array(&unique(record_ids))],
        )
        .await?;
    Ok(rows.iter().map(|r| (r.string("id"), r.string("workflow_id"))).collect())
}

async fn paused_among(db: &Db, workflow_ids: &[String]) -> Result<HashSet<String>, Error> {
    if workflow_ids.is_empty() {
        return Ok(HashSet::new());
    }
    let found = db.query("SELECT id FROM workflows_paused_among($1::uuid[]) AS id", &[Param::array(&unique(workflow_ids))]).await?;
    Ok(found.iter().map(|r| r.string("id")).collect())
}

pub struct Followed {
    pub held: Vec<String>,
    pub resumed: Vec<String>,
}

pub async fn follow_trash(db: &Db, place: &Place, into: &[String], back: &[String]) -> Result<Followed, Error> {
    let into_ids: Vec<String> = active_on(db, place, into).await?.into_iter().map(|(id, _)| id).collect();
    let held = hold_enrollments(db, &into_ids).await?;
    let out = active_on(db, place, back).await?;
    let workflow_ids: Vec<String> = out.iter().map(|(_, w)| w.clone()).collect();
    let paused = paused_among(db, &workflow_ids).await?;
    let resume: Vec<String> = out.iter().filter(|(_, w)| !paused.contains(w)).map(|(id, _)| id.clone()).collect();
    let resumed = resume_enrollments(db, &resume).await?;
    Ok(Followed { held, resumed })
}

pub async fn enrollments_following_records(db: &Db, place: &Place, moved: &[TrashMove]) -> Result<Vec<TrashFollower>, Error> {
    let into: Vec<String> = moved.iter().filter(|m| m.was.is_none() && m.deleted_at.is_some()).map(|m| m.id.clone()).collect();
    let back: Vec<String> = moved.iter().filter(|m| m.was.is_some() && m.deleted_at.is_none()).map(|m| m.id.clone()).collect();
    if !into.is_empty() || !back.is_empty() {
        follow_trash(db, place, &into, &back).await?;
    }
    Ok(Vec::new())
}

#[derive(PartialEq)]
enum TrashTime {
    Absent,
    At(Option<String>),
}

fn trash_time_of(snapshot: &Value) -> Option<TrashTime> {
    match snapshot {
        Value::Null => Some(TrashTime::Absent),
        Value::Object(state) => match state.get("deletedAt") {
            Some(Value::String(at)) => Some(TrashTime::At(Some(at.clone()))),
            Some(Value::Null) => Some(TrashTime::At(None)),
            _ => None,
        },
        Value::Array(_) => None,
        _ => None,
    }
}

async fn in_own_place(db: &Db, place: &Place) -> Result<bool, Error> {
    let rows = db.query("SELECT tenancy.sub_account_id() IS NOT DISTINCT FROM $1::uuid AS here", &[Param::from(&place.sub_account_id)]).await?;
    Ok(rows.first().and_then(|r| r.bool("here")) == Some(true))
}

pub async fn plan_trash_follow_for_undo(db: &Db, place: &Place, lines: &[UndoLine]) -> Result<(), Error> {
    let ids: Vec<String> = lines
        .iter()
        .filter(|l| {
            let was = trash_time_of(&l.before);
            let now = trash_time_of(&l.after);
            match (was, now) {
                (Some(was), Some(now)) => was != now && UUID.is_match(&l.record_id),
                _ => false,
            }
        })
        .map(|l| l.record_id.clone())
        .collect();
    if ids.is_empty() || !in_own_place(db, place).await? {
        return Ok(());
    }
    let found = db
        .query(
            "SELECT DISTINCT record_id, record_kind FROM workflow_enrollments
      WHERE sub_account_id = $1 AND account_id = $2 AND record_id = ANY ($3::uuid[]) AND status = 'active' AND NOT test AND deleted_at IS NULL
      ORDER BY record_id",
            &[Param::from(&place.sub_account_id), Param::from(&place.account_id), Param::array(&unique(&ids))],
        )
        .await?;
    for f in &found {
        let record_id = f.string("record_id");
        let input = ScheduledEventInput {
            record_kind: Some(f.string("record_kind")),
            record_id: Some(record_id.clone()),
            data: Some(Map::new()),
            now: Some(0),
            ..ScheduledEventInput::new(format!("workflows.record-trash:{record_id}"), RECORD_TRASH_MOVED, 0_i64)
        };
        schedule_event(db, &input).await?;
    }
    Ok(())
}
