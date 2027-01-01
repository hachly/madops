// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::tool::Tool;

pub mod bulk;
pub mod channels;
pub mod comments;
pub mod dispatch;
pub mod events;
pub mod inbox;
pub mod manual_actions;
pub mod messages;
pub mod moving;
pub mod notices;
pub mod portal;
pub mod profiles;
pub mod reactions;
pub mod responses;
pub mod retention;
pub mod same_account;
pub mod snippets;
pub mod team_chats;
pub mod templates;
pub mod texting_stats;
pub mod tickets;
pub mod views;
pub mod visitor;
pub mod widgets;
pub mod workflow_messages;

pub fn all() -> Vec<Tool> {
    let mut out = Vec::new();
    out.extend(channels::tools());
    out.extend(same_account::tools());
    out.extend(messages::tools());
    out.extend(moving::tools());
    out.extend(notices::tools());
    out.extend(dispatch::tools());
    out.extend(bulk::tools());
    out.extend(events::tools());
    out.extend(reactions::tools());
    out.extend(profiles::tools());
    out.extend(inbox::tools());
    out.extend(responses::tools());
    out.extend(texting_stats::tools());
    out.extend(workflow_messages::tools());
    out.extend(manual_actions::tools());
    out.extend(team_chats::tools());
    out.extend(views::tools());
    out.extend(comments::tools());
    out.extend(snippets::tools());
    out.extend(snippets::social_tools());
    out.extend(tickets::tools());
    out.extend(portal::tools());
    out.extend(templates::tools());
    out.extend(visitor::tools());
    out.extend(widgets::tools());
    out.extend(retention::tools());
    out.extend(crate::history::tools());
    out
}
