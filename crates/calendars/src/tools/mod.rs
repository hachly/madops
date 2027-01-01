// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub mod blocks;
pub mod bookings;
pub mod by_hand;
pub mod calendars;
pub mod classes;
pub mod common;
pub mod confirmations;
pub mod connections;
pub mod details;
pub mod elsewhere;
pub mod erased;
pub mod history;
pub mod manage;
pub mod notices;
pub mod pages;
pub mod people;
pub mod reminders;
pub mod resources;
pub mod rest;
pub mod settings;
pub mod trash;
pub mod visits;
pub mod waitlist;

pub fn all() -> Vec<madops_base::tool::Tool> {
    let mut tools = Vec::new();
    tools.extend(calendars::tools());
    tools.extend(resources::tools());
    tools.extend(blocks::tools());
    tools.extend(bookings::tools());
    tools.extend(by_hand::tools());
    tools.extend(classes::tools());
    tools.extend(details::tools());
    tools.extend(manage::tools());
    tools.extend(settings::tools());
    tools.extend(notices::tools());
    tools.extend(pages::tools());
    tools.extend(connections::tools());
    tools.extend(confirmations::tools());
    tools.extend(history::tools());
    tools.extend(reminders::tools());
    tools.extend(rest::tools());
    tools.extend(elsewhere::tools());
    tools.extend(trash::tools());
    tools.extend(waitlist::tools());
    tools.extend(erased::tools());
    tools
}
