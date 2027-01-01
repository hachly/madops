// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::record::attachments::FileOwner;
use madops_base::record::{KindHooks, RecordUndoTarget, register_kind_hooks};
use madops_base::runtime::JournalFlush;
use madops_base::{Module, Platform};

pub mod contact;
pub mod deps;
pub mod rules;
pub mod schemas;
pub mod score;
pub mod store;
pub mod tools;
pub mod values;
pub mod verifier;

fn register_hooks() {
    register_kind_hooks(
        store::VALUES_HOOK,
        KindHooks { before_undo_lock: Some(Arc::new(|db, place, lines| Box::pin(async move { store::lock_undo_values(&db, &place, &lines).await }))), ..KindHooks::default() },
        "",
    );
    register_kind_hooks(tools::settings::LAYOUT_KIND, KindHooks { private: true, ..KindHooks::default() }, "");
    register_kind_hooks(
        score::SCORE_KIND,
        KindHooks {
            logged_as: Some(Arc::new(|_ctx, _place, snapshot, hidden| Box::pin(async move { Ok(score::score_logged_as(snapshot, &hidden)) }))),
            hidden_with: Some("engagementScore".to_owned()),
            ..KindHooks::default()
        },
        "contacts",
    );
}

fn tools(deps: &Arc<deps::Deps>) -> Vec<madops_base::tool::Tool> {
    let mut all = tools::core::core_tools();
    all.push(tools::copy::copy_contact());
    all.extend(tools::list::list_tools());
    all.extend(tools::settings::settings_tools());
    all.extend(tools::merge::merge_tools());
    all.extend(tools::same::same_tools());
    all.extend(tools::io::io_tools(deps));
    all.extend(tools::opt_outs::opt_out_tools());
    all.extend(tools::privacy::privacy_tools());
    all.extend(tools::verify::verify_tools());
    all.extend(tools::score::score_tools());
    all
}

const ERASURE_POLL_MS: u64 = 1000;

async fn erasures(platform: Platform) -> Result<(), madops_base::error::Error> {
    let await_journal = platform.seams.find::<dyn JournalFlush>().is_some();
    tools::privacy::erasure_pass(&platform, await_journal).await
}

pub fn module() -> Module {
    let deps = deps::Deps::new();
    let providing = deps.clone();
    let mut module = Module::new("contacts").tools(madops_base::cloud::setup("contacts", &["contactsImported"], &[], &[], None, false))
        .tools(tools(&deps))
        .provide(move |platform| {
            providing.set(platform);
            register_hooks();
        })
        .keyed::<dyn RecordUndoTarget>(store::KIND, Arc::new(store::ContactUndo))
        .keyed::<dyn RecordUndoTarget>(rules::SETTINGS_KIND, Arc::new(rules::SettingsUndo))
        .keyed::<dyn RecordUndoTarget>(tools::settings::LAYOUT_KIND, Arc::new(tools::settings::LayoutUndo))
        .keyed::<dyn RecordUndoTarget>(tools::merge::PAIR_KIND, Arc::new(tools::merge::PairUndo))
        .keyed::<dyn RecordUndoTarget>(tools::io::IMPORT_KIND, tools::io::import_undo_target())
        .keyed::<dyn RecordUndoTarget>(score::SCORE_RULES_KIND, Arc::new(score::ScoreRulesUndo))
        .keyed::<dyn RecordUndoTarget>(score::SCORE_KIND, Arc::new(tools::score::ScoreUndo));
    for (owner, files) in tools::io::contact_file_owners() {
        module = module.keyed::<dyn FileOwner>(owner, files);
    }
    let module = module.every_role("contacts.erasures", ERASURE_POLL_MS, erasures);
    #[cfg(feature = "harness")]
    let module = module.harness("settle", |platform, _input| async move {
        tools::privacy::erasure_pass(&platform, false).await?;
        Ok(serde_json::json!({}))
    });
    module
}
