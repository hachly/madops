// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod common;
pub(crate) mod invitations;
mod leaving;
mod operator_settings;
mod operators;
mod preferences;
mod roles;
mod session;
mod session_ends;
mod staff;
mod undo;
mod users;

use std::sync::Arc;

use madops_base::Module;
use madops_base::kit::approvals::{APPROVAL_KIND, approval_logged_as};
use madops_base::record::RecordUndoTarget;
use madops_base::record::hooks::{AccountLoggedAsHook, KindHooks, SeesLoggedHook, register_kind_hooks};

use crate::auth::reset_entries::SESSIONS_ENDED;
use crate::store::{USER_KINDS, line_kind};

pub use preferences::{PROFILE, clock_for, phones_of, preferences_of, sees_phone_objects, time_zone_for};

pub fn wire(module: Module) -> Module {
    let mut module = module
        .tools(vec![
            invitations::invite_tool(),
            invitations::owner_invite_tool(),
            invitations::cancel_tool(),
            invitations::list_tool(),
            invitations::link_tool(),
            invitations::open_tool(),
            invitations::passkey_tool(),
            invitations::accept_tool(),
            invitations::join_tool(),
            leaving::holdings_tool(),
            leaving::hand_over_tool(),
            leaving::hand_over_here_tool(),
            leaving::connections_here_tool(),
            users::remove_tool(),
            users::restore_tool(),
            users::role_set_tool(),
            users::reach_set_tool(),
            users::preferences_set_tool(),
            users::preferences_get_tool(),
            roles::create_tool(),
            roles::update_tool(),
            roles::delete_tool(),
            roles::list_tool(),
            staff::list_tool(),
            staff::get_tool(),
            staff::update_tool(),
            session::session_tool(),
            session::boot_tool(),
            operators::invite_tool(),
            operators::list_tool(),
            operator_settings::get_tool(),
            operator_settings::set_tool(),
        ])
        .provide(|_platform| {
            register_kind_hooks(
                &line_kind(PROFILE),
                KindHooks { read_by: Some("users.get".to_owned()), sees_logged: Some(Arc::new(|ctx, ids| Box::pin(sees_phone_objects(ctx, ids)))), ..KindHooks::default() },
                "platform",
            );
            let hook = |kind: &str, in_reach: SeesLoggedHook, account_logged_as: Option<AccountLoggedAsHook>| {
                register_kind_hooks(kind, KindHooks { in_reach: Some(in_reach), account_logged_as, ..KindHooks::default() }, "platform.people");
            };
            for kind in ["platform.user", "platform.user-role", "platform.user-name", SESSIONS_ENDED] {
                hook(kind, Arc::new(|ctx, ids| Box::pin(common::people_in_reach(ctx, ids))), None);
            }
            hook(
                "platform.user-reach",
                Arc::new(|ctx, ids| Box::pin(common::people_in_reach(ctx, ids))),
                Some(Arc::new(|ctx, snapshot| Box::pin(common::reach_logged_as(ctx, snapshot)))),
            );
            hook(
                &line_kind(common::INVITATION),
                Arc::new(|ctx, ids| Box::pin(common::invitations_in_reach(ctx, ids))),
                Some(Arc::new(|ctx, snapshot| Box::pin(common::invitation_logged_as(ctx, snapshot)))),
            );
            for kind in USER_KINDS.iter().chain(&["grant", "notification"]) {
                hook(&line_kind(kind), Arc::new(|ctx, ids| Box::pin(common::owners_in_reach(ctx, ids))), None);
            }
            register_kind_hooks(
                APPROVAL_KIND,
                KindHooks {
                    private: true,
                    in_reach: Some(Arc::new(|ctx, ids| Box::pin(common::approvals_in_reach(ctx, ids)))),
                    logged_as: Some(Arc::new(|ctx, _place, snapshot, _hidden| Box::pin(approval_logged_as(ctx, snapshot)))),
                    account_logged_as: Some(Arc::new(|ctx, snapshot| Box::pin(approval_logged_as(ctx, snapshot)))),
                    ..KindHooks::default()
                },
                "platform.people",
            );
        })
        .worker("platform.session-ends", 5_000, |platform| async move {
            session_ends::settle(&platform).await;
            Ok(())
        });
    for (kind, target) in undo::people_undo_targets() {
        module = module.keyed::<dyn RecordUndoTarget>(kind, target);
    }
    #[cfg(feature = "harness")]
    let module = module
        .harness("settle", |platform, _input| async move {
            session_ends::settle(&platform).await;
            Ok(serde_json::json!({}))
        })
        .harness("advance", |platform, input| async move {
            session_ends::advance(&platform, &input).await?;
            Ok(serde_json::json!({}))
        });
    module
}
