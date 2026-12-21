// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub mod agency;
pub mod brands;
pub mod calls;
pub mod campaigns;
pub mod events;
pub mod forwarding;
pub mod menus;
pub mod numbers;
pub mod own_carrier;
pub mod registrations;
pub mod retention;
pub mod senders;
pub mod settings;
pub mod softphone;
pub mod whatsapp;

use madops_base::tool::Tool;

pub fn all() -> Vec<Tool> {
    let mut out = Vec::new();
    out.extend(numbers::tools());
    out.extend(registrations::tools());
    out.extend(brands::tools());
    out.extend(campaigns::tools());
    out.extend(calls::tools());
    out.extend(settings::tools());
    out.extend(menus::tools());
    out.extend(events::tools());
    out.extend(whatsapp::tools());
    out.extend(own_carrier::tools());
    out.extend(softphone::tools());
    out.extend(forwarding::tools());
    out.extend(retention::tools());
    out.extend(agency::tools());
    out.extend(senders::tools());
    out.extend(crate::months::tools());
    out
}
