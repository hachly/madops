// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{ChangeLine, Ctx, Place as LinePlace};
use madops_base::db::Db;
use madops_base::error::{Error, ToolError};
use madops_base::record::{Place, invalid, json_object, read_phones};
use madops_base::tenant::TenantContext;
use serde_json::{Value, json};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scope {
    pub account_id: String,
    pub sub_account_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubPlace {
    pub account_id: String,
    pub sub_account_id: String,
}

impl SubPlace {
    pub fn scope(&self) -> Scope {
        Scope { account_id: self.account_id.clone(), sub_account_id: Some(self.sub_account_id.clone()) }
    }

    pub fn place(&self) -> Place {
        Place::new(self.sub_account_id.clone(), self.account_id.clone())
    }
}

pub fn scope_of(tenant: &TenantContext) -> Scope {
    Scope { account_id: tenant.account_id.clone(), sub_account_id: tenant.sub_account_id.clone() }
}

pub fn sub_of(tenant: &TenantContext) -> Result<SubPlace, ToolError> {
    match &tenant.sub_account_id {
        Some(sub) => Ok(SubPlace { account_id: tenant.account_id.clone(), sub_account_id: sub.clone() }),
        None => Err(invalid("subAccountId", "Choose a Sub-account: this runs in one.")),
    }
}

pub async fn read_destination(db: &Db, place: &SubPlace, input: &mut Value) -> Result<(), Error> {
    read_phones(db, &Place { account_id: place.account_id.clone(), sub_account_id: place.sub_account_id.clone() }, input, "destination.phone").await
}

pub fn db_of(ctx: &Ctx) -> Result<&Db, Error> {
    ctx.db.as_ref().ok_or_else(|| Error::other("Consent runs on the database; give the runtime one."))
}

pub fn log_object(ctx: &Ctx, kind: &str, id: &str, before: Option<(&Value, i64)>, after: (&Value, i64), sub_account_id: Option<Option<&str>>) {
    let mut line = ChangeLine::new(kind, id, before.map(|(value, _)| json_object(value)), Some(json_object(after.0)), before.map(|(_, version)| version), after.1);
    if let Some(sub) = sub_account_id {
        line.sub_account = LinePlace::of(sub.map(str::to_owned));
    }
    ctx.activity.change(line);
}

pub fn principal_of(ctx: &Ctx) -> Value {
    json!({ "kind": ctx.tenant.principal.kind.as_str(), "id": ctx.tenant.principal.id })
}

pub struct Page {
    pub start: usize,
    pub end: usize,
    pub cursor: Option<String>,
}

pub fn page_of(len: usize, input: &Value) -> Page {
    let offset = input.get("cursor").and_then(Value::as_str).map_or(0.0, madops_base::shared::js::number);
    let offset = if offset.is_nan() { 0.0 } else { offset };
    let limit = input.get("limit").and_then(Value::as_f64).unwrap_or(50.0);
    let end = offset + limit;
    let total = len as f64;
    let relative = |at: f64| {
        let at = at.trunc();
        let at = if at < 0.0 { (total + at).max(0.0) } else { at.min(total) };
        at as usize
    };
    let (start, stop) = (relative(offset), relative(end));
    Page { start, end: stop.max(start), cursor: (end < total).then(|| madops_base::json::js_number(end)) }
}
