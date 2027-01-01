// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

#[cfg(feature = "harness")]
mod bridged;
mod common;
pub(crate) mod company;
pub(crate) use common::{SIGN_IN, install_host, signup_hosts};
pub(crate) use reset::refused_password;
pub mod connect_steps;
mod mfa;
mod reset;
pub mod reset_entries;
mod sessions;
mod signup;
mod texts;

use madops_base::{Module, Platform};

fn provide(platform: &Platform) {
    #[cfg(feature = "harness")]
    if let Some(bridge) = madops_base::harness::bridge(&platform.seams) {
        platform.seams.put::<dyn madops_base::identity::PasswordService>(std::sync::Arc::new(bridged::BridgedPasswords::new(bridge)));
    }
    #[cfg(not(feature = "harness"))]
    let _ = platform;
}

pub fn wire(module: Module) -> Module {
    #[cfg(feature = "harness")]
    let module = module.harness("email-confirmation", bridged::confirmation_token);
    module.provide(provide).tools([
        mfa::enrol_tool(),
        mfa::passkey_options_tool(),
        mfa::list_tool(),
        mfa::remove_tool(),
        mfa::require_tool(),
        company::connect_tool(),
        company::check_tool(),
        company::recheck_tool(),
        company::enforce_tool(),
        company::disconnect_tool(),
        company::keep_tool(),
        company::list_tool(),
        mfa::social_link_tool(),
        sessions::sessions_create_tool(),
        sessions::requests_get_tool(),
        sessions::connect_approve_tool(),
        sessions::sign_in_get_tool(),
        sessions::external_start_tool(),
        sessions::passkey_challenge_tool(),
        reset::reset_request_tool(),
        reset::reset_open_tool(),
        reset::reset_complete_tool(),
        reset::confirmation_get_tool(),
        reset::confirmation_send_tool(),
        reset::confirmation_complete_tool(),
        reset::first_password_get_tool(),
        reset::first_password_set_tool(),
        signup::signup_providers_tool(),
        signup::signup_start_tool(),
        signup::signup_read_tool(),
        signup::signup_check_tool(),
        signup::sign_back_providers_tool(),
        signup::sign_back_start_tool(),
        signup::sign_back_read_tool(),
        signup::sign_back_choose_tool(),
    ])
}
