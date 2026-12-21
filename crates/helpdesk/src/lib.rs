// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::Module;
use madops_base::record::RecordUndoTarget;
use madops_base::tool::{CopyRule, Permission, RoleAction};

mod articles;
mod centre;
mod html;
mod search;
mod store;

const CENTRE: &str = "help-centre";

fn permission(action: RoleAction) -> Permission {
    Permission { module: CENTRE, action }
}

fn copy_rule() -> CopyRule {
    CopyRule::not_applicable("A Sub-account's own help content, not configuration.")
}

pub fn module() -> Module {
    Module::new("helpdesk")
        .tools(articles::tools())
        .tools(centre::tools())
        .keyed::<dyn RecordUndoTarget>(store::ARTICLE, Arc::new(store::ArticleUndo))
        .keyed::<dyn RecordUndoTarget>(CENTRE, Arc::new(centre::CentreUndo))
}
