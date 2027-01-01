// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base_schema::{self as z, Schema};

pub const LOCALE_SOURCE: &str = "^[a-z]{2,3}(-[A-Za-z0-9]{2,8})*$";
pub const COLOUR_SOURCE: &str = "^#[0-9a-fA-F]{6}$";
pub const LAYOUTS: [&str; 2] = ["side", "top"];

pub fn locale() -> Schema {
    z::string().regex(LOCALE_SOURCE, None)
}

pub fn colour() -> Schema {
    z::string().regex(COLOUR_SOURCE, None)
}

pub fn colours() -> Schema {
    z::object([("primary", colour()), ("accent", colour().optional()), ("background", colour().optional())])
}

pub fn layout() -> Schema {
    z::object([("kind", z::enumeration(&LAYOUTS)), ("collapsed", z::boolean())])
}

pub fn theme() -> Schema {
    z::object([
        ("brandId", z::uuid().optional()),
        ("name", z::string()),
        ("colours", colours()),
        ("logoUrl", z::string().nullable()),
        ("faviconUrl", z::string().nullable()),
        ("defaultLocale", locale()),
        ("termsUrl", z::string().nullable()),
        ("privacyUrl", z::string().nullable()),
        ("platformPrivacyUrl", z::string().nullable().optional()),
        ("googleAppName", z::string().optional()),
        ("appHost", z::string()),
        ("portalHost", z::string()),
        ("words", z::record(z::string(), z::record(z::string(), z::string()))),
        ("css", z::string()),
    ])
}

pub fn menu_item() -> Schema {
    z::object([
        ("key", z::string().min(1)),
        ("label", z::string().min(1)),
        ("hidden", z::boolean().default(false)),
        ("link", z::object([("url", z::string()), ("openIn", z::enumeration(&["app", "new-tab"])), ("passIds", z::boolean().default(false))]).optional()),
    ])
}

pub fn menu() -> Schema {
    z::object([("brandId", z::uuid()), ("clientPlanId", z::uuid().nullable()), ("items", z::array(menu_item())), ("allowIds", z::boolean()), ("layout", layout())])
}
