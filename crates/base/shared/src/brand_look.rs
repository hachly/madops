// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use madops_base_schema::{self as z, Schema};

pub const LOCALE_SOURCE: &str = "^[a-z]{2,3}(-[A-Za-z0-9]{2,8})*$";
pub const COLOUR_SOURCE: &str = "^#[0-9a-fA-F]{6}$";
pub const LAYOUTS: [&str; 2] = ["side", "top"];

pub fn is_locale(text: &str) -> bool {
    let mut pieces = text.split('-');
    let first = pieces.next().unwrap_or("");
    (2..=3).contains(&first.len()) && first.bytes().all(|b| b.is_ascii_lowercase()) && pieces.all(|p| (2..=8).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_alphanumeric()))
}

pub fn is_colour(text: &str) -> bool {
    text.len() == 7 && text.starts_with('#') && text[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Colours {
    pub primary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LayoutKind {
    Side,
    Top,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Layout {
    pub kind: LayoutKind,
    pub collapsed: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Theme {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brand_id: Option<String>,
    pub name: String,
    pub colours: Colours,
    pub logo_url: Option<String>,
    pub favicon_url: Option<String>,
    pub default_locale: String,
    pub terms_url: Option<String>,
    pub privacy_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "present")]
    pub platform_privacy_url: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub google_app_name: Option<String>,
    pub app_host: String,
    pub portal_host: String,
    pub words: Map<String, Value>,
    pub css: String,
}

mod present {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(value: &Option<Option<String>>, serializer: S) -> Result<S::Ok, S::Error> {
        value.as_ref().map_or(None, Option::as_ref).serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Option<String>>, D::Error> {
        Option::<String>::deserialize(deserializer).map(Some)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OpenIn {
    App,
    NewTab,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MenuLink {
    pub url: String,
    pub open_in: OpenIn,
    #[serde(default)]
    pub pass_ids: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MenuItem {
    pub key: String,
    pub label: String,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<MenuLink>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Menu {
    pub brand_id: String,
    pub client_plan_id: Option<String>,
    pub items: Vec<MenuItem>,
    pub allow_ids: bool,
    pub layout: Layout,
}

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
