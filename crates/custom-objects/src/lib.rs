// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod definitions;
mod imports;
mod objects;
mod record_tools;
mod records;
mod templates;
mod tools;

use madops_base::Module;
use madops_base::error::{Error, NeedsPerson};
use madops_base::record::{RecordUndoTarget, register_kinds};
use madops_base::tool::SensitiveKind;
use serde_json::Value;
use std::sync::Arc;

fn string(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
}

fn approve_delete(message: String) -> Error {
    Error::NeedsPerson(NeedsPerson {
        kind: SensitiveKind::BulkDelete,
        message,
        count: None,
        cost: None,
        later: false,
    })
}

pub fn module() -> Module {
    Module::new("custom-objects")
        .tools(tools::definitions())
        .tools(tools::records())
        .tools(tools::imports())
        .keyed::<dyn madops_base::record::FileOwner>(imports::IMPORT_OWNER, madops_base::record::import_file_owner("custom_object_imports"))
        .provide(|_| {
            register_kinds(objects::PREFIX, Arc::new(|db, place, kind| Box::pin(objects::resolve(db, place, kind))));
            madops_base::seams::search::register_search_source(Arc::new(records::RecordSearch));
        })
        .keyed::<dyn RecordUndoTarget>(records::RECORD_LINE, Arc::new(records::RecordUndo))
        .keyed::<dyn RecordUndoTarget>(objects::OBJECT_LINE, Arc::new(objects::ObjectUndo))
}
