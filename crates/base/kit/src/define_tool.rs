// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base_core::context::Ctx;
use madops_base_core::tool::{ActionClass, CostEstimate, GuidePrice, RoleAction, Surface, Tool, estimate_at};
use serde_json::Value;

pub const SURFACES: [Surface; 6] = [Surface::Web, Surface::Rest, Surface::Mcp, Surface::Cli, Surface::Workflow, Surface::InAppAssistant];

pub type Estimate = Arc<dyn Fn(&Value, Option<&GuidePrice>) -> CostEstimate + Send + Sync>;

pub fn at_account_price(asks: Vec<(&'static str, f64)>, guide: CostEstimate) -> Estimate {
    Arc::new(move |_input, price| estimate_at(price, &asks, guide.clone()))
}

pub fn not_by_a_person(ctx: &Ctx) -> bool {
    ctx.not_by_a_person()
}

pub fn changes(tool: &Tool) -> bool {
    tool.action_class != ActionClass::Read
}

pub fn is_sensitive(tool: &Tool, input: &Value) -> bool {
    match &tool.sensitive {
        None => false,
        Some(sensitive) => sensitive.applies_to.as_ref().is_none_or(|applies| applies(input)),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Need {
    pub module: String,
    pub action: RoleAction,
    pub for_: String,
}

pub fn needs_of(tool: &Tool, input: &Value) -> Vec<Need> {
    tool.needs
        .iter()
        .filter(|need| need.when.as_ref().is_none_or(|when| when(input)))
        .map(|need| Need { module: need.module.unwrap_or(tool.permission.module).to_owned(), action: need.action, for_: need.for_.to_owned() })
        .collect()
}
