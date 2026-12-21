// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::tool::Tool;

use crate::deps::Deps;

pub mod contacts;
pub mod core;
pub mod export;
pub mod import;
pub mod kind_scoped;
pub mod list;
pub mod pipelines;
pub mod smart_tags;

pub fn all(deps: &Arc<Deps>) -> Vec<Tool> {
    let mut out = Vec::new();
    out.extend(pipelines::tools());
    out.extend(core::tools());
    out.extend(contacts::tools());
    out.extend(list::tools());
    out.extend(smart_tags::tools());
    out.extend(import::tools(deps));
    out.extend(export::tools(deps));
    out.extend(kind_scoped::tools());
    out
}
