// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::LazyLock;

use madops_base::context::{CallResult, Ctx};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::json::{iso_ms, js_cmp};
use madops_base::shared::wall_clock::is_time_zone;
use regex::Regex;
use serde_json::{Value, json};

use crate::js::wall_parts;
use crate::store::WorkflowRow;

#[derive(Clone, Debug, PartialEq)]
pub enum PauseCause {
    Schedule { range_id: String },
    Loop,
}

impl PauseCause {
    fn cause(&self) -> &'static str {
        match self {
            PauseCause::Schedule { .. } => "schedule",
            PauseCause::Loop => "loop",
        }
    }
}

const WHO: &str = "jsonb_build_object('kind', tenancy.principal_kind(), 'id', tenancy.principal_id(), 'onBehalfOf', tenancy.on_behalf_of(), 'cause', $5::text, 'rangeId', $6::text";

pub async fn keep_pause(db: &Db, before: &WorkflowRow, after: &WorkflowRow, why: Option<&PauseCause>, at: i64) -> Result<(), Error> {
    if before.status == after.status || (before.status != "paused" && after.status != "paused") {
        return Ok(());
    }
    let range = match why {
        Some(PauseCause::Schedule { range_id }) => Some(range_id.clone()),
        _ => None,
    };
    let mut values = vec![
        Param::from(&after.account_id),
        Param::from(after.sub_account_id.clone()),
        Param::from(&after.id),
        Param::from(iso_ms(at)),
        Param::from(why.map(|w| w.cause().to_owned())),
        Param::from(range),
    ];
    if after.status == "paused" {
        values.push(Param::from(madops_base::ids::new_id()));
        db.query(
            &format!(
                "INSERT INTO workflow_pauses (account_id, sub_account_id, workflow_id, id, paused_at, paused_by)
       VALUES ($1, $2, $3, $7, $4, {WHO}))
       ON CONFLICT (account_id, workflow_id) WHERE resumed_at IS NULL DO NOTHING"
            ),
            &values,
        )
        .await?;
        return Ok(());
    }
    values.push(Param::from(&after.status));
    db.query(
        &format!(
            "UPDATE workflow_pauses SET resumed_at = $4, resumed_by = {WHO}, 'status', $7::text)
      WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2 AND workflow_id = $3 AND resumed_at IS NULL"
        ),
        &values,
    )
    .await?;
    Ok(())
}

#[derive(Clone, Debug, PartialEq)]
pub struct PauseLine {
    pub at: String,
    pub outcome: &'static str,
    pub reason: String,
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

pub fn short_when(at: i64, zone: &str) -> String {
    let parts = wall_parts(at, zone);
    let hour = parts.hour % 24;
    format!(
        "{} {} {}, {}:{:02} {}",
        WEEKDAYS[parts.weekday as usize % 7],
        parts.day,
        MONTHS[(parts.month as usize).saturating_sub(1) % 12],
        if hour % 12 == 0 { 12 } else { hour % 12 },
        parts.minute,
        if hour < 12 { "am" } else { "pm" }
    )
}

static UUID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$").expect("uuid pattern"));

fn text(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned)
}

async fn zone_here(ctx: &Ctx) -> Result<String, Error> {
    let read = ctx.tools().call("settings.get", json!({ "key": "general.time-zone" })).await?;
    let value = match read {
        CallResult::Ok { data, .. } => data.get("value").cloned(),
        CallResult::Err(_) => None,
    };
    Ok(match value {
        Some(Value::String(zone)) if is_time_zone(&zone) => zone,
        _ => "UTC".to_owned(),
    })
}

fn who_words(who: &Value, users: &HashMap<String, String>, ranges: &HashMap<String, String>) -> String {
    match who.get("cause").and_then(Value::as_str) {
        Some("loop") => return "to stop a loop".to_owned(),
        Some("schedule") => {
            let name = text(who.get("rangeId")).and_then(|range| ranges.get(&range).map(|n| madops_base::z::js_trim(n).to_owned())).filter(|n| !n.is_empty());
            return match name {
                None => "on schedule".to_owned(),
                Some(name) => format!("on schedule ({name})"),
            };
        }
        _ => {}
    }
    let id = text(who.get("id"));
    let behalf = text(who.get("onBehalfOf"));
    let for_user = match behalf.as_ref().and_then(|b| users.get(b)) {
        Some(name) => format!(" for {name}"),
        None => String::new(),
    };
    match who.get("kind").and_then(Value::as_str) {
        Some("user") => format!("by {}", id.and_then(|id| users.get(&id).cloned()).unwrap_or_else(|| "a User".to_owned())),
        Some("in-app-assistant") => format!("by the Assistant{for_user}"),
        Some("connected-assistant") => format!("by a Connected assistant{for_user}"),
        Some("routine") => format!("by a Routine{for_user}"),
        Some("live-ai-agent") => "by an AI agent".to_owned(),
        Some("workflow" | "workflow-ai-step") => "by a workflow".to_owned(),
        Some("app") => "by an App".to_owned(),
        Some("operator") => "by an Operator".to_owned(),
        _ => "automatically".to_owned(),
    }
}

fn unique(list: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in list {
        if !out.contains(&item) {
            out.push(item);
        }
    }
    out
}

pub async fn pause_lines(ctx: &Ctx, db: &Db, account_id: &str, workflow_id: &str) -> Result<Vec<PauseLine>, Error> {
    let rows = db
        .query("SELECT paused_at, paused_by, resumed_at, resumed_by FROM workflow_pauses WHERE account_id = $1 AND workflow_id = $2 ORDER BY paused_at, id", madops_base::params![account_id, workflow_id])
        .await?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let mut whos: Vec<Value> = Vec::new();
    for row in &rows {
        whos.push(row.value("paused_by"));
        let resumed = row.value("resumed_by");
        if !resumed.is_null() {
            whos.push(resumed);
        }
    }
    let user_ids = unique(
        whos.iter()
            .flat_map(|w| [if w.get("kind").and_then(Value::as_str) == Some("user") { text(w.get("id")) } else { None }, text(w.get("onBehalfOf"))])
            .flatten()
            .filter(|id| UUID.is_match(id))
            .collect(),
    );
    let range_ids = unique(whos.iter().filter_map(|w| text(w.get("rangeId"))).filter(|id| UUID.is_match(id)).collect());
    let mut users: HashMap<String, String> = HashMap::new();
    if !user_ids.is_empty() {
        let found = db.query("SELECT id, name FROM users WHERE account_id = $1 AND id = ANY ($2::uuid[])", &[Param::from(account_id), Param::array(&user_ids)]).await?;
        for user in &found {
            let name = madops_base::z::js_trim(&user.string("name")).to_owned();
            if !name.is_empty() {
                users.insert(user.string("id"), name);
            }
        }
    }
    let mut ranges: HashMap<String, String> = HashMap::new();
    if !range_ids.is_empty() {
        let found = db.query("SELECT id, name FROM workflow_scheduled_pauses WHERE account_id = $1 AND id = ANY ($2::uuid[])", &[Param::from(account_id), Param::array(&range_ids)]).await?;
        for range in &found {
            ranges.insert(range.string("id"), range.string("name"));
        }
    }
    let zone = zone_here(ctx).await?;
    let mut lines: Vec<PauseLine> = Vec::new();
    for row in &rows {
        let paused_at = row.ms("paused_at").unwrap_or(0);
        lines.push(PauseLine { at: iso_ms(paused_at), outcome: "paused", reason: format!("Workflow paused {} · {}", who_words(&row.value("paused_by"), &users, &ranges), short_when(paused_at, &zone)) });
        let resumed_by = row.value("resumed_by");
        let Some(resumed_at) = row.ms("resumed_at") else { continue };
        if resumed_by.is_null() {
            continue;
        }
        let verb = if resumed_by.get("status").and_then(Value::as_str) == Some("published") { "resumed" } else { "unpublished" };
        lines.push(PauseLine { at: iso_ms(resumed_at), outcome: "resumed", reason: format!("Workflow {verb} {} · {}", who_words(&resumed_by, &users, &ranges), short_when(resumed_at, &zone)) });
    }
    lines.sort_by(|a, b| js_cmp(&a.at, &b.at));
    Ok(lines)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Placed {
    pub entry: Value,
    pub n: f64,
}

fn at_of(entry: &Value) -> String {
    entry.get("at").and_then(Value::as_str).unwrap_or("").to_owned()
}

pub fn with_pause_lines(log: &[Value], lines: &[PauseLine], active: bool) -> Vec<Placed> {
    let Some(first) = log.first() else { return log.iter().enumerate().map(|(n, entry)| Placed { entry: entry.clone(), n: n as f64 }).collect() };
    if lines.is_empty() {
        return log.iter().enumerate().map(|(n, entry)| Placed { entry: entry.clone(), n: n as f64 }).collect();
    }
    let from = at_of(first);
    let to = if active { None } else { Some(log.last().map(at_of).unwrap_or_else(|| from.clone())) };
    let within: Vec<&PauseLine> = lines.iter().filter(|line| js_cmp(&line.at, &from).is_ge() && to.as_ref().is_none_or(|to| js_cmp(&line.at, to).is_le())).collect();
    let mut out: Vec<Placed> = Vec::new();
    let mut next = 0;
    for (n, entry) in log.iter().enumerate() {
        let entry_at = at_of(entry);
        while next < within.len() && js_cmp(&within[next].at, &entry_at).is_lt() {
            out.push(Placed { entry: line_entry(within[next]), n: n as f64 - 0.5 });
            next += 1;
        }
        out.push(Placed { entry: entry.clone(), n: n as f64 });
    }
    while next < within.len() {
        out.push(Placed { entry: line_entry(within[next]), n: log.len() as f64 - 0.5 });
        next += 1;
    }
    out
}

fn line_entry(line: &PauseLine) -> Value {
    json!({ "stepId": null, "at": line.at, "outcome": line.outcome, "branch": null, "reason": line.reason, "input": null, "output": null, "messageId": null })
}

pub fn is_pause_line(entry: &Value) -> bool {
    matches!(entry.get("outcome").and_then(Value::as_str), Some("paused" | "resumed"))
}
