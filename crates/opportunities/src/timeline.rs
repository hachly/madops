// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::json::iso_ms;
use madops_base::record::{Place, TimelineEntry, TimelineSubject, db_of, find_records, may_do, rows, seen_ids, text};
use madops_base::tool::RoleAction;
use serde_json::Value;

use crate::store::{MODULE, load_pipelines, load_rows, money_text};

pub const OPPORTUNITY_TIMELINE: &str = "opportunities-timeline";

fn strict_eq(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(Value::Number(x)), Some(Value::Number(y))) => x.as_f64() == y.as_f64(),
        (Some(x @ (Value::String(_) | Value::Bool(_) | Value::Null)), Some(y)) => x == y,
        _ => false,
    }
}

fn entry(id: String, at: String, ref_id: &str, field: Option<&str>, summary: String) -> TimelineEntry {
    TimelineEntry { id, type_: "opportunity".to_owned(), at, ref_id: Some(ref_id.to_owned()), field: field.map(str::to_owned), summary }
}

pub async fn opportunity_timeline(ctx: Ctx, place: Place, subject: TimelineSubject) -> Result<Vec<TimelineEntry>, Error> {
    let column = match subject.record.kind.as_str() {
        "contact" => "contact_id",
        "company" => "company_id",
        "opportunity" => "id",
        _ => return Ok(Vec::new()),
    };
    if !subject.types.iter().any(|t| t == "opportunity") {
        return Ok(Vec::new());
    }
    if !may_do(&ctx, &place, MODULE, RoleAction::View).await? {
        return Ok(Vec::new());
    }
    let db = db_of(&ctx)?;
    let found = rows(
        db,
        &format!("SELECT id FROM opportunities WHERE sub_account_id = $1 AND account_id = $2 AND {column} = $3 ORDER BY id LIMIT 200"),
        &[text(&place.sub_account_id), text(&place.account_id), text(&subject.record.id)],
    )
    .await?;
    let found_ids: Vec<String> = found.iter().map(|r| r.string("id")).collect();
    let records = find_records(db, &place, &found_ids, false).await?;
    let live: Vec<_> = records.values().filter(|r| r.deleted_at.is_none()).cloned().collect();
    let seen = seen_ids(&ctx, &place, &live).await?;
    let seen_list: Vec<String> = seen.iter().cloned().collect();
    let typed = load_rows(db, &place, &seen_list, false).await?;
    let pipelines = load_pipelines(db, &place, None, false).await?;
    let stage_name: HashMap<String, String> = pipelines.iter().flat_map(|p| p.state.stages.iter().map(|s| (s.id.clone(), s.name.clone()))).collect();
    let ids: Vec<String> = typed.keys().cloned().collect();
    let changes = if ids.is_empty() {
        Vec::new()
    } else {
        rows(
            db,
            "SELECT l.record_id, l.entry_id, l.line, e.at, l.before, l.after FROM activity_log_lines l JOIN activity_log e ON e.account_id = l.account_id AND e.id = l.entry_id
           WHERE l.account_id = $2 AND l.sub_account_id = $1 AND l.record_id = ANY ($3::uuid[]) AND l.after IS NOT NULL AND e.undo_of IS NULL AND NOT EXISTS (SELECT 1 FROM activity_log u WHERE u.account_id = e.account_id AND u.undo_of = e.id)
             AND l.after ? 'status' AND (l.before IS NULL OR l.before ->> 'status' IS DISTINCT FROM l.after ->> 'status' OR l.before ->> 'amountMicros' IS DISTINCT FROM l.after ->> 'amountMicros')
           ORDER BY e.at",
            &[text(&place.sub_account_id), text(&place.account_id), madops_base::db::Param::array(&ids)],
        )
        .await?
    };
    let reason_hidden = ctx.visibility.hidden_fields.iter().any(|f| f == "lostReason");
    let value_hidden = ctx.visibility.hidden_fields.iter().any(|f| f == "value");
    let money = |micros: Option<&Value>, currency: Option<&Value>| match (micros.and_then(Value::as_f64), currency.and_then(Value::as_str)) {
        (Some(m), Some(c)) if micros.is_some_and(Value::is_number) => money_text(m as i64, c),
        _ => String::new(),
    };
    let mut out = Vec::new();
    for record in &live {
        let Some(t) = typed.get(&record.id).map(|r| &r.typed) else { continue };
        if !seen.contains(&record.id) {
            continue;
        }
        let stage_of = |v: &Value| v.get("stageId").and_then(Value::as_str).and_then(|id| stage_name.get(id)).cloned();
        let first = t.stage_history.first();
        let opened_in = first.map(|f| format!(" in {}", stage_of(f).unwrap_or_else(|| "a stage".to_owned()))).unwrap_or_default();
        out.push(entry(format!("opportunity:{}:opened", record.id), record.created_at.clone(), &record.id, None, format!("Opportunity opened: {}{opened_in}", t.name)));
        for (i, mv) in t.stage_history.iter().skip(1).enumerate() {
            out.push(entry(
                format!("opportunity:{}:stage:{i}", record.id),
                mv.get("enteredAt").and_then(Value::as_str).unwrap_or("").to_owned(),
                &record.id,
                Some("stageId"),
                format!("{} moved to {}", t.name, stage_of(mv).unwrap_or_else(|| "another stage".to_owned())),
            ));
        }
        let mut status_logged = false;
        for c in changes.iter().filter(|x| x.string("record_id") == record.id && !x.value("before").is_null()) {
            let at = c.ms("at").map(iso_ms).unwrap_or_default();
            let before = c.value("before");
            let after = c.value("after");
            let entry_id = c.string("entry_id");
            let line = c.i64("line").unwrap_or(0);
            let status = after.get("status");
            if let Some(Value::String(status)) = status {
                if !strict_eq(before.get("status"), after.get("status")) {
                    status_logged = true;
                    let reason = match after.get("lostReason") {
                        Some(Value::String(r)) if status == "lost" && !reason_hidden => format!(": {r}"),
                        _ => String::new(),
                    };
                    let words = if status == "open" { format!("{} reopened", t.name) } else { format!("{} {status}{reason}", t.name) };
                    out.push(entry(format!("opportunity:{}:status:{entry_id}:{line}", record.id), at.clone(), &record.id, Some("status"), words));
                }
            }
            if !value_hidden && !strict_eq(before.get("amountMicros"), after.get("amountMicros")) {
                out.push(entry(
                    format!("opportunity:{}:value:{entry_id}:{line}", record.id),
                    at.clone(),
                    &record.id,
                    Some("value"),
                    format!("{} value changed to {}", t.name, money(after.get("amountMicros"), after.get("currency"))),
                ));
            }
        }
        if let (false, false, Some(closed_on)) = (status_logged, t.status == "open", &t.closed_on) {
            let reason = match &t.lost_reason {
                Some(r) if t.status == "lost" && !r.is_empty() && !reason_hidden => format!(": {r}"),
                _ => String::new(),
            };
            out.push(entry(format!("opportunity:{}:{}", record.id, t.status), format!("{closed_on}T12:00:00.000Z"), &record.id, Some("status"), format!("{} {}{reason}", t.name, t.status)));
        }
    }
    Ok(out)
}
