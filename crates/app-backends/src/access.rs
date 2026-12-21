// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::db::Db;
use madops_base::error::{Error, ToolError};
use madops_base::record::{Place, forbidden, not_found, one, text};
use madops_base::tenant::PrincipalKind;

use crate::store::{BackendRow, TableDef, project_of};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Caller {
    Staff,
    App,
    AppUser { user_id: String },
    Visitor,
}

pub async fn caller_of(ctx: &Ctx, db: &Db, place: &Place, backend: &BackendRow, now: &str) -> Result<Caller, Error> {
    let principal = &ctx.tenant.principal;
    if matches!(principal.kind, PrincipalKind::Visitor | PrincipalKind::Member) {
        let project = project_of(db, place, &backend.project_id, now).await?;
        if project != Some(true) {
            return Err(not_found().into());
        }
        if principal.kind == PrincipalKind::Visitor {
            return Ok(Caller::Visitor);
        }
        let user = one(
            db,
            "SELECT id FROM app_backend_users WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND project_id = $4 AND status = 'active'",
            &[text(&place.sub_account_id), text(&place.account_id), text(&principal.id), text(&backend.project_id)],
        )
        .await?;
        let Some(user) = user else { return Err(not_found().into()) };
        return Ok(Caller::AppUser { user_id: user.string("id") });
    }
    if principal.kind == PrincipalKind::App {
        if principal.id == backend.app_id {
            return Ok(Caller::App);
        }
        let other = one(db, "SELECT project_id FROM app_backends WHERE account_id = $1 AND app_id = $2", &[text(&place.account_id), text(&principal.id)]).await?;
        if other.is_some() {
            return Err(not_found().into());
        }
    }
    Ok(Caller::Staff)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    All,
    Own,
    None,
}

pub fn reach(rule: &str, caller: &Caller) -> Reach {
    if matches!(caller, Caller::Staff | Caller::App) {
        return Reach::All;
    }
    let app_user = matches!(caller, Caller::AppUser { .. });
    match rule {
        "app-users" if !app_user => Reach::None,
        "own-row" if app_user => Reach::Own,
        "own-row" | "staff" => Reach::None,
        _ => Reach::All,
    }
}

fn rule_words(rule: &str) -> &'static str {
    match rule {
        "anyone" => "anyone",
        "app-users" => "signed-in app users",
        "own-row" => "each row's own app user",
        "staff" => "the Sub-account's staff",
        _ => "undefined",
    }
}

pub fn refused_by(table: &TableDef, caller: &Caller) -> ToolError {
    let sign_in = if *caller == Caller::Visitor && table.access != "staff" { " Sign in to the app first." } else { "" };
    forbidden(format!("The table \"{}\" is open only to {}.{sign_in}", table.name, rule_words(&table.access)), None)
}

pub fn table_of(backend: &BackendRow, name: &str) -> Result<TableDef, ToolError> {
    backend.table_defs().into_iter().find(|t| t.name == name).ok_or_else(not_found)
}
