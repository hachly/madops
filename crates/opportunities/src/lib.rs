// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::record::attachments::FileOwner;
use madops_base::record::{KindHooks, RecordUndoTarget, register_kind_hooks};

pub mod bulk;
pub mod deps;
pub mod import_jobs;
pub mod leaving;
pub mod nested;
pub mod opportunity;
pub mod schemas;
pub mod smart_tags;
pub mod store;
pub mod timeline;
pub mod tools;

use store::{CARDS_KIND, KIND, MODULE, PIPELINE_KIND, SETTINGS_KIND};

fn register_hooks() {
    register_kind_hooks(
        KIND,
        KindHooks {
            sees: Some(Arc::new(|ctx, place, records| Box::pin(store::sees(ctx, place, records)))),
            query_admin: Some(MODULE.to_owned()),
            query: Some(Arc::new(|ctx, place, admin| {
                Box::pin(async move {
                    Ok(if admin { madops_base::record::Sight::default() } else { madops_base::record::Sight { where_: Some(store::pipeline_limit(&ctx.visibility, &place)), owned: None } })
                })
            })),
            leaving: Some(madops_base::record::Leaving {
                held: Arc::new(|db, account_id, users| Box::pin(leaving::held(db, account_id, users))),
                give: Arc::new(|ctx, place, to| Box::pin(leaving::give(ctx, place, to))),
            }),
            followers: Some(Arc::new(|db, place, moved| Box::pin(store::trash_followers(db, place, moved)))),
            owner_changed: Some(Arc::new(|db, place, changes| Box::pin(store::owner_follow_ons(db, place, changes)))),
            owner_partners: Some(Arc::new(|db, place, ids| Box::pin(store::owner_partners(db, place, ids)))),
            follow_ons_of: Some(Arc::new(|db, place, ids| Box::pin(async move { Ok(store::follow_ons_of(db, place, ids).await?.into_iter().collect()) }))),
            merged: Some(Arc::new(|ctx, place, merge| Box::pin(opportunity::follow_opportunity_merge(ctx, place, merge)))),
            merge_check: Some(Arc::new(|ctx, place, merge| Box::pin(async move { madops_base::record::count_moves(&ctx, &place, &merge, &[("opportunities", opportunity::MOVING)]).await }))),
            before_undo_lock: Some(Arc::new(|db, place, lines| Box::pin(opportunity::hold_undo_pipelines(db, place, lines)))),
            defined: Some(Arc::new(|db, place| Box::pin(smart_tags::defined_smart_tags(db, place)))),
            bulk: Some(bulk::opportunity_bulk()),
            said_changes: Some(Arc::new(|db, place, before, after, hidden| Box::pin(timeline::said_changes(db, place, before, after, hidden)))),
            ..KindHooks::default()
        },
        "",
    );
    register_kind_hooks(PIPELINE_KIND, KindHooks { sees_objects: Some(Arc::new(|ctx, place, ids| Box::pin(async move { store::pipelines_seen(&ctx, &place, &ids).await }))), ..KindHooks::default() }, "");
    register_kind_hooks(CARDS_KIND, KindHooks { private: true, ..KindHooks::default() }, "");
    register_kind_hooks(
        timeline::OPPORTUNITY_TIMELINE,
        KindHooks { timeline: Some(Arc::new(|ctx, place, subject| Box::pin(timeline::opportunity_timeline(ctx, place, subject)))), ..KindHooks::default() },
        "",
    );
}

pub fn module() -> madops_base::Module {
    let deps = deps::Deps::new();
    let providing = deps.clone();
    madops_base::Module::new("opportunities")
        .tools(tools::all(&deps))
        .provide(move |platform| {
            providing.set(platform);
            register_hooks();
            madops_base::seams::engine::add_scoped_batch_source(&platform.seams, Arc::new(import_jobs::OpportunityImportJobs));
        })
        .keyed::<dyn RecordUndoTarget>(KIND, Arc::new(store::OpportunityUndo))
        .keyed::<dyn RecordUndoTarget>(PIPELINE_KIND, Arc::new(store::PipelineUndo))
        .keyed::<dyn RecordUndoTarget>(SETTINGS_KIND, Arc::new(store::SettingsUndo))
        .keyed::<dyn RecordUndoTarget>(CARDS_KIND, Arc::new(store::CardsUndo))
        .keyed::<dyn RecordUndoTarget>(smart_tags::SMART_TAG_KIND, Arc::new(smart_tags::SmartTagUndo))
        .keyed::<dyn FileOwner>(tools::import::IMPORT_OWNER, tools::import::import_owner())
        .keyed::<dyn FileOwner>(tools::export::EXPORT_OWNER, tools::export::export_file_owner())
}
