// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod common;
mod invitations;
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
use madops_base::record::RecordUndoTarget;
use madops_base::record::hooks::{KindHooks, register_kind_hooks};

pub use preferences::{PROFILE, clock_for, phones_of, preferences_of, sees_phone_objects, time_zone_for};
pub use session::{session_of, session_out};

pub fn wire(module: Module) -> Module {
    let mut module = module
        .tools(vec![
            invitations::invite_tool(),
            invitations::owner_invite_tool(),
            invitations::cancel_tool(),
            invitations::list_tool(),
            invitations::open_tool(),
            invitations::passkey_tool(),
            invitations::accept_tool(),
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
                &crate::store::line_kind(PROFILE),
                KindHooks { read_by: Some("users.get".to_owned()), sees_logged: Some(Arc::new(|ctx, ids| Box::pin(sees_phone_objects(ctx, ids)))), ..KindHooks::default() },
                "platform",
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
