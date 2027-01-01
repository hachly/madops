// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub mod calls;
pub mod catalogue;
pub mod deps;
pub mod erasures;
pub mod export_pdf;
pub mod filter;
pub mod fold;
#[cfg(feature = "harness")]
pub mod harness;
pub mod hears;
pub mod history;
pub mod mail_pictures;
mod leaving;
mod moving;
pub mod merge;
pub mod objects;
pub mod page_fields;
pub mod providers;
pub mod relay_channels;
pub mod schemas;
pub mod search;
pub mod send_hours;
pub mod sla;
mod standing;
pub mod store;
pub mod telegram;
pub mod tickets;
pub mod timeline;
pub mod tools;
pub mod util;
pub mod waiting;
pub mod webhooks;
pub mod widget;

pub mod wiring;

pub fn module() -> madops_base::Module {
    wiring::module(madops_base::Module::new("conversations").tools(madops_base::cloud::setup("conversations", &["channel"], &["metaMessaging"], &["channelIssues"], Some("failedMessages"), true)).tools(tools::all()))
}
