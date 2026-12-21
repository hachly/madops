// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

macro_rules! with_deps {
    ($deps:expr, $f:ident) => {{
        let deps = $deps.clone();
        madops_base::tool::handler(move |input, ctx| $f(input, ctx, deps.clone()))
    }};
}

pub mod deps;
pub mod earn;
pub mod merge;
pub mod metrics;
pub mod schemas;
pub mod serve;
pub mod store;
pub mod tools;

use std::sync::Arc;

use axum::http::Method;
use madops_base::record::hooks::{BeforeUndoLockHook, KindHooks, MergeCheckHook, MergedHook, register_kind_hooks};
use madops_base::record::state::RecordUndoTarget;

pub fn module() -> madops_base::Module {
    let deps = deps::Deps::new();
    let provided = deps.clone();
    let served = deps.clone();
    madops_base::Module::new("affiliates")
        .tools(tools::all(&deps))
        .provide(move |platform| {
            provided.set(platform);
            let merged: MergedHook = Arc::new(|ctx, place, merge| Box::pin(merge::follow_affiliate_merge(ctx, place, merge)));
            let merge_check: MergeCheckHook = Arc::new(|ctx, place, merge| Box::pin(merge::check_affiliate_merge(ctx, place, merge)));
            let before_undo_lock: BeforeUndoLockHook = Arc::new(|db, place, lines| Box::pin(store::hold_undo_programs(db, place, lines)));
            register_kind_hooks(store::AFFILIATE_KIND, KindHooks { merged: Some(merged), merge_check: Some(merge_check), before_undo_lock: Some(before_undo_lock), ..KindHooks::default() }, "");
            madops_base::seams::declared::reporting::add_metrics(&platform.seams, metrics::affiliate_metrics());
        })
        .keyed::<dyn RecordUndoTarget>(store::PROGRAM_KIND, Arc::new(store::ProgramUndo(deps.clone())))
        .keyed::<dyn RecordUndoTarget>(store::AFFILIATE_KIND, Arc::new(store::AffiliateUndo(deps.clone())))
        .keyed::<dyn RecordUndoTarget>(merge::CONTACT_MERGE_KIND, Arc::new(merge::ContactMergeUndo))
        .keyed::<dyn RecordUndoTarget>(earn::REFERRAL_KIND, Arc::new(merge::ReferralUndo))
        .keyed::<dyn RecordUndoTarget>(store::COMMISSION_KIND, Arc::new(merge::CommissionUndo))
        .routes(move |platform| {
            let mut table = madops_base::front::routes::routes(platform);
            for path in [store::REF_PATH, store::JOIN_PATH] {
                let platform = platform.clone();
                let deps = served.clone();
                table = table.on(Method::GET, &format!("{path}*"), None, move |request| serve::fetch(platform.clone(), deps.clone(), request));
            }
            table.done()
        })
}
