// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{CallResult, Ctx};
use madops_base::error::{Error, ErrorCode};
use madops_base::json::iso_ms;
use madops_base::shared::calling_hours::outside_calling_hours;
pub use madops_base::shared::wall_clock::in_words;
use serde_json::{Value, json};

use crate::enrollments::EnrollmentRow;
use crate::program::{HELD, Pinned};
use crate::send_windows::windows_of;
use crate::store::{Scope, db_of};
use crate::timed::timed_now;
use crate::tools::acting::{Done, plain};

pub const SEND_WINDOW_CHECK: &str = "conversations.send-window.check";

pub struct Shut {
    pub until: String,
    pub reason: String,
}

pub async fn window_shut(ctx: &Ctx, row: &EnrollmentRow, contact_id: Option<&str>, pinned: &Pinned) -> Result<Option<Shut>, Error> {
    let purpose = if pinned.type_.is_empty() { "marketing" } else { pinned.type_.as_str() };
    let quiet = pinned.definition.get("settings").and_then(|s| s.get("quietDates")).filter(|q| q.as_array().is_some_and(|q| !q.is_empty()));
    let scope = Scope { account_id: row.account_id.clone(), sub_account_id: Some(row.sub_account_id.clone()) };
    let rules = windows_of(db_of(ctx)?, &scope).await?.into_iter().find(|w| w.get("purpose").and_then(Value::as_str) == Some(purpose));
    if quiet.is_none() && rules.is_none_or(|r| r["window"].is_null() && r["capPerDay"].is_null()) {
        return Ok(None);
    }
    let mut ask = json!({ "purpose": purpose, "quietDates": quiet.cloned().unwrap_or_else(|| json!([])), "at": iso_ms(timed_now()) });
    if let Some(id) = contact_id {
        ask["contactId"] = json!(id);
    }
    match ctx.tools().call(SEND_WINDOW_CHECK, ask).await? {
        CallResult::Ok { data, .. } => Ok(data["until"].as_str().map(|until| Shut { until: until.to_owned(), reason: data["reason"].as_str().unwrap_or_default().to_owned() })),
        CallResult::Err(error) => Err(error.into()),
    }
}

pub async fn window_wait(ctx: &Ctx, row: &EnrollmentRow, contact_id: Option<&str>, pinned: &Pinned, step: &Value, extra: Done) -> Result<Option<Done>, Error> {
    Ok(window_shut(ctx, row, contact_id, pinned).await?.map(|shut| opens_again(shut, step, extra)))
}

pub async fn calling_hours_wait(ctx: &Ctx, contact_id: Option<&str>, what: &str) -> Result<Option<Shut>, Error> {
    let Some(id) = contact_id else { return Ok(None) };
    let contact = match ctx.tools().call("contacts.get", json!({ "id": id })).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(error) if error.code == ErrorCode::NotFound => return Ok(None),
        CallResult::Err(error) => return Err(error.into()),
    };
    let outside = outside_calling_hours(&contact, timed_now()).map_err(|e| Error::other(e.to_string()))?;
    Ok(outside.map(|outside| Shut { until: iso_ms(outside.until), reason: outside.words(what) }))
}

pub fn opens_again(shut: Shut, step: &Value, extra: Done) -> Done {
    let step_id = step.get("id").and_then(Value::as_str);
    let base = plain(step_id, "waiting", Some(shut.reason.clone()));
    Done {
        waiting: json!({ "kind": "send-window", "until": shut.until, "reason": shut.reason, "requestId": null }),
        until: Some(shut.until),
        engine_branch: Some(HELD.wait.to_owned()),
        outcome: base.outcome,
        reason: base.reason,
        next: base.next,
        ..extra
    }
}
