// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, LazyLock};

use madops_base::context::Ctx;
use madops_base::db::Db;
use madops_base::error::{Error, ToolError};
use madops_base::record::fields::{LoadFields, load_fields};
use madops_base::record::kinds::standard_fields;
use madops_base::record::{PRINCIPALS, Place, UNDO_TOOL, configuration};
use madops_base::reservations::Reservations;
use madops_base::runtime::contracts::StepContracts;
use madops_base::seams::code_runtime::{CodeRuntime, Network};
use madops_base::seams::engine::WORKFLOW_CONTACT_COPY;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, GuidePrice, RoleAction, SensitiveKind, Tool, UndoRule};
use regex::Regex;

use crate::schemas::is_purpose_text;
use crate::store::{Scope, invalid};

pub const MODULE: &str = "workflows";

pub const APP_ACTION_SIGNING: &str = "workflows.app-action-signing";

pub fn workflow_tool(mut tool: Tool) -> Tool {
    if tool.principals.is_empty() {
        tool.principals = PRINCIPALS.to_vec();
    }
    if tool.copy == CopyRule::not_applicable("") {
        tool.copy = configuration();
    }
    if tool.undo == UndoRule::none("Reads change nothing.") {
        tool.undo = match tool.action_class {
            ActionClass::Reversible => UndoRule::by(UNDO_TOOL),
            ActionClass::Read => UndoRule::none("Reads change nothing."),
            _ => UndoRule::none("Its effects are corrected by a new action, not undone."),
        };
    }
    tool
}

pub fn step_contracts() -> Arc<dyn StepContracts> {
    madops_base::runtime::contracts::step_contracts(&crate::platform().seams)
}

pub fn hook_base() -> String {
    crate::platform().settings().map(|s| s.hook_base.clone()).unwrap_or_default()
}

pub fn catalogue() -> Vec<Arc<Tool>> {
    crate::platform().catalogue()
}

pub fn code_runtime() -> Option<Arc<dyn CodeRuntime>> {
    madops_base::seams::code_runtime::code_runtime(&crate::platform().seams)
}

pub fn network() -> Option<Arc<dyn Network>> {
    madops_base::seams::code_runtime::network_of(&crate::platform().seams)
}

pub fn guide_price() -> Option<GuidePrice> {
    crate::platform().seams.find::<dyn Reservations>().and_then(|r| r.guide_price())
}

pub fn place_of(scope: &Scope) -> Place {
    Place::new(scope.sub_account_id.clone().unwrap_or_default(), scope.account_id.clone())
}

pub async fn may_do(ctx: &Ctx, scope: &Scope, module: &str, action: RoleAction) -> Result<bool, Error> {
    if scope.sub_account_id == ctx.tenant.sub_account_id {
        return ctx.services.may_do(module, action).await;
    }
    madops_base::record::access::may_do(ctx, &place_of(scope), module, action).await
}

pub fn check_type(type_: &str, path: &str) -> Result<String, ToolError> {
    if type_ == "marketing" || is_purpose_text(type_) {
        return Ok(type_.to_owned());
    }
    Err(invalid(path, format!("The type must be marketing or informational:<category>, such as informational:reminders; \"{type_}\" is neither.")))
}

static ERASES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(^|\.)erase$|\.erasures?\b").expect("erase pattern"));

pub fn closed_tool_reason(name: &str) -> Option<String> {
    if name == WORKFLOW_CONTACT_COPY {
        return Some("Use the Copy Contact action in an Account workflow and choose its destination business.".to_owned());
    }
    if ERASES.is_match(name) {
        return Some(format!("{name} erases data for good, and a workflow may never run it."));
    }
    let tools = catalogue();
    let Some(tool) = tools.iter().find(|t| t.name == name) else {
        return Some(format!("{name} is not a tool a workflow can call here; workflows.tools.list lists the tools a workflow may call."));
    };
    if !tool.principals.contains(&PrincipalKind::Workflow) {
        return Some(format!("{name} cannot run in a workflow; workflows.tools.list lists the tools a workflow may call."));
    }
    if tool.sensitive.as_ref().is_some_and(|s| s.kind == SensitiveKind::Permanent) {
        return Some(format!("{name} is permanent, and a workflow may never run it."));
    }
    None
}

pub async fn date_fields_of(db: &Db, scope: &Scope) -> Result<HashMap<String, BTreeSet<String>>, Error> {
    let mut out: HashMap<String, BTreeSet<String>> = HashMap::new();
    if scope.sub_account_id.is_none() {
        return Ok(out);
    }
    for field in load_fields(db, &place_of(scope), None, LoadFields::default()).await?.into_iter().filter(|f| f.type_ == "date") {
        out.entry(field.kind).or_default().insert(field.key);
    }
    Ok(out)
}

pub async fn field_keys_of(db: &Db, scope: &Scope, kind: &str) -> Result<Option<Vec<String>>, Error> {
    if scope.sub_account_id.is_none() {
        return Ok(None);
    }
    let mut out: Vec<String> = Vec::new();
    for key in standard_fields(kind) {
        if !out.contains(&key) {
            out.push(key);
        }
    }
    for field in load_fields(db, &place_of(scope), Some(kind), LoadFields::default()).await? {
        if !out.contains(&field.key) {
            out.push(field.key.clone());
        }
    }
    Ok(Some(out))
}
