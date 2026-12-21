// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base_core::json::JsonObject;
use madops_base_schema::js_trim;
use madops_base_shared::DEFAULT_TOKENS as DEFAULT_TOKEN_VALUES;
use madops_base_shared::url::{WEB_SCHEMES, safe_url};
use serde::{Deserialize, Serialize};

use super::format::{TOKENS, is_font_family, is_hex_colour};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tokens {
    #[serde(rename = "colour.primary")]
    pub colour_primary: Option<String>,
    #[serde(rename = "colour.accent")]
    pub colour_accent: Option<String>,
    #[serde(rename = "colour.background")]
    pub colour_background: Option<String>,
    #[serde(rename = "colour.text")]
    pub colour_text: Option<String>,
    #[serde(rename = "font.body")]
    pub font_body: Option<String>,
    #[serde(rename = "font.heading")]
    pub font_heading: Option<String>,
    pub logo: Option<String>,
}

impl Tokens {
    pub fn get(&self, name: &str) -> Option<&Option<String>> {
        Some(match name {
            "colour.primary" => &self.colour_primary,
            "colour.accent" => &self.colour_accent,
            "colour.background" => &self.colour_background,
            "colour.text" => &self.colour_text,
            "font.body" => &self.font_body,
            "font.heading" => &self.font_heading,
            "logo" => &self.logo,
            _ => return None,
        })
    }

    fn slot(&mut self, name: &str) -> Option<&mut Option<String>> {
        Some(match name {
            "colour.primary" => &mut self.colour_primary,
            "colour.accent" => &mut self.colour_accent,
            "colour.background" => &mut self.colour_background,
            "colour.text" => &mut self.colour_text,
            "font.body" => &mut self.font_body,
            "font.heading" => &mut self.font_heading,
            "logo" => &mut self.logo,
            _ => return None,
        })
    }
}

pub fn default_tokens() -> Tokens {
    let mut out = Tokens { colour_primary: None, colour_accent: None, colour_background: None, colour_text: None, font_body: None, font_heading: None, logo: None };
    for (name, value) in DEFAULT_TOKEN_VALUES {
        if let Some(slot) = out.slot(name) {
            *slot = value.map(str::to_owned);
        }
    }
    out
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrandColours {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrandTheme {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub colours: Option<BrandColours>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo_url: Option<String>,
}

fn given(value: Option<&String>) -> Option<&String> {
    value.filter(|v| !v.is_empty())
}

pub fn resolve_tokens(theme: Option<&BrandTheme>, overrides: Option<&JsonObject>) -> Tokens {
    let mut out = default_tokens();
    let colours = theme.and_then(|t| t.colours.as_ref());
    if let Some(primary) = given(colours.and_then(|c| c.primary.as_ref())) {
        out.colour_primary = Some(primary.to_lowercase());
    }
    if let Some(accent) = given(colours.and_then(|c| c.accent.as_ref())) {
        out.colour_accent = Some(accent.to_lowercase());
    }
    if let Some(background) = given(colours.and_then(|c| c.background.as_ref())) {
        out.colour_background = Some(background.to_lowercase());
    }
    if let Some(logo) = given(theme.and_then(|t| t.logo_url.as_ref())) {
        out.logo = Some(logo.clone());
    }
    for name in TOKENS {
        if let Some(own) = overrides.and_then(|o| o.get(name)).and_then(|v| v.as_str())
            && !js_trim(own).is_empty()
            && let Some(slot) = out.slot(name)
        {
            *slot = Some(if name.starts_with("colour.") { js_trim(own).to_lowercase() } else { js_trim(own).to_owned() });
        }
    }
    let defaults = default_tokens();
    for name in TOKENS {
        let safe = match out.get(name).and_then(Option::as_deref) {
            None => true,
            Some(value) if name.starts_with("colour.") => is_hex_colour(value),
            Some(value) if name.starts_with("font.") => is_font_family(value),
            Some(value) => safe_url(value, WEB_SCHEMES).is_some(),
        };
        if !safe && let (Some(slot), Some(fallback)) = (out.slot(name), defaults.get(name)) {
            *slot = fallback.clone();
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Warning {
    pub code: String,
    pub message: String,
    pub path: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FillSpot {
    pub in_link: bool,
    pub as_data: bool,
    pub in_query: bool,
}

pub trait Fill: Send + Sync {
    fn value(&self, field: &str, spot: &FillSpot) -> Option<String>;
    fn known(&self, field: &str) -> bool;
    fn html(&self, _field: &str) -> Option<String> {
        None
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct NoFill;

impl Fill for NoFill {
    fn value(&self, _field: &str, _spot: &FillSpot) -> Option<String> {
        None
    }

    fn known(&self, _field: &str) -> bool {
        true
    }
}

pub const NO_FILL: NoFill = NoFill;
