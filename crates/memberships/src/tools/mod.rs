// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub mod app;
pub mod assessments;
pub mod auth;
pub mod billing;
pub mod bookings;
pub mod catalogue;
pub mod certificates;
pub mod checkout;
pub mod common;
pub mod communities;
pub mod course_copy;
pub mod courses;
pub mod covers;
pub mod deletion;
pub mod dms;
pub mod entitlements;
pub mod events;
pub mod files;
pub mod learn;
pub mod members;
pub mod moderation;
pub mod offer_copy;
pub mod offers;
pub mod pages;
pub mod points;
pub mod portal;
pub mod posts;
pub mod videos;
pub mod visits;

use madops_base::tool::Tool;

pub fn all() -> Vec<Tool> {
    [
        portal::tools(),
        members::tools(),
        crate::headcount::tools(),
        offers::tools(),
        offer_copy::tools(),
        entitlements::tools(),
        courses::tools(),
        course_copy::tools(),
        covers::tools(),
        learn::tools(),
        videos::tools(),
        communities::tools(),
        posts::tools(),
        moderation::tools(),
        dms::tools(),
        points::tools(),
        events::tools(),
        certificates::tools(),
        auth::tools(),
        checkout::tools(),
        catalogue::tools(),
        assessments::tools(),
        deletion::tools(),
        billing::tools(),
        files::tools(),
        bookings::tools(),
        pages::tools(),
        app::tools(),
        visits::tools(),
    ]
    .into_iter()
    .flatten()
    .collect()
}
