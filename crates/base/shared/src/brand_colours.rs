// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::fmt;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrandColourError(pub String);

impl fmt::Display for BrandColourError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BrandColourError {}

type Error = BrandColourError;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    Light,
    Dark,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BrandProblem {
    pub theme: Theme,
    pub foreground: String,
    pub background: String,
    pub ratio: f64,
    pub min: f64,
    pub note: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BrandThemeColours {
    pub accent: Option<String>,
    pub accent_text: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BrandColours {
    pub light: Option<BrandThemeColours>,
    pub dark: Option<BrandThemeColours>,
}

struct Rule {
    foreground: &'static str,
    background: &'static str,
    min: f64,
    note: &'static str,
}

const BRAND_RULES: [Rule; 4] = [
    Rule { foreground: "accent-text", background: "accent", min: 4.5, note: "Button labels" },
    Rule { foreground: "accent", background: "surface", min: 3.0, note: "Checked boxes, bars and dots" },
    Rule { foreground: "accent", background: "bg", min: 3.0, note: "Unread dots" },
    Rule { foreground: "accent", background: "accent-soft", min: 3.0, note: "Checked boxes in selected rows" },
];

const LIGHT: [(&str, &str); 6] = [("bg", "#f1f1f1"), ("surface", "#ffffff"), ("text", "#333333"), ("accent", "#155eef"), ("accent-text", "#ffffff"), ("accent-soft", "#eff4ff")];
const DARK: [(&str, &str); 6] = [("bg", "#141414"), ("surface", "#171717"), ("text", "#ebebeb"), ("accent", "#155eef"), ("accent-text", "#ffffff"), ("accent-soft", "#121b33")];

pub fn is_hex_colour(text: &str) -> bool {
    text.len() == 7 && text.starts_with('#') && text[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

fn channel(hex: &str, offset: usize) -> f64 {
    let c = f64::from(u8::from_str_radix(&hex[offset..offset + 2], 16).unwrap_or(0)) / 255.0;
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn luminance(hex: &str) -> f64 {
    0.2126 * channel(hex, 1) + 0.7152 * channel(hex, 3) + 0.0722 * channel(hex, 5)
}

pub fn contrast_ratio(a: &str, b: &str) -> f64 {
    let (x, y) = (luminance(a), luminance(b));
    let (hi, lo) = if x >= y { (x, y) } else { (y, x) };
    (hi + 0.05) / (lo + 0.05)
}

fn resolve(theme: Theme, name: &str, brand: &BrandThemeColours) -> String {
    if name == "accent" {
        if let Some(accent) = brand.accent.as_deref().filter(|a| !a.is_empty()) {
            return accent.to_lowercase();
        }
    }
    if name == "accent-text" {
        if let Some(text) = brand.accent_text.as_deref().filter(|a| !a.is_empty()) {
            return text.to_lowercase();
        }
    }
    let set = if theme == Theme::Light { &LIGHT } else { &DARK };
    set.iter().find(|(n, _)| *n == name).map(|(_, v)| (*v).to_owned()).unwrap_or_default()
}

fn round_to_2(ratio: f64) -> f64 {
    (ratio * 100.0 + 0.5).floor() / 100.0
}

pub fn check_brand_colours(brand: &BrandColours) -> Result<Vec<BrandProblem>, Error> {
    let mut problems = Vec::new();
    for theme in [Theme::Light, Theme::Dark] {
        let set = if theme == Theme::Light { brand.light.clone() } else { brand.dark.clone() }.unwrap_or_default();
        for value in [&set.accent, &set.accent_text].into_iter().flatten() {
            if !is_hex_colour(value) {
                return Err(BrandColourError(format!("A Brand colour must be a six-digit hex colour; got {}", serde_json::to_string(value).unwrap_or_default())));
            }
        }
        for rule in &BRAND_RULES {
            let ratio = contrast_ratio(&resolve(theme, rule.foreground, &set), &resolve(theme, rule.background, &set));
            if ratio < rule.min {
                problems.push(BrandProblem { theme, foreground: rule.foreground.to_owned(), background: rule.background.to_owned(), ratio: round_to_2(ratio), min: rule.min, note: rule.note.to_owned() });
            }
        }
    }
    Ok(problems)
}

const ACCENT_WORDS: [&str; 2] = ["#ffffff", "#333333"];

fn on_words(problem: &BrandProblem) -> bool {
    problem.foreground == "accent-text" || problem.background == "accent-text"
}

fn accent_reading(accent: &str) -> Result<Result<&'static str, BrandProblem>, Error> {
    let mut closest: Option<BrandProblem> = None;
    for text in ACCENT_WORDS {
        let problems = check_brand_colours(&BrandColours { light: Some(BrandThemeColours { accent: Some(accent.to_owned()), accent_text: Some(text.to_owned()) }), dark: None })?;
        if let Some(fixed) = problems.iter().find(|p| !on_words(p)) {
            return Ok(Err(fixed.clone()));
        }
        let Some(words) = problems.iter().find(|p| on_words(p)) else { return Ok(Ok(text)) };
        if closest.as_ref().is_none_or(|c| words.ratio > c.ratio) {
            closest = Some(words.clone());
        }
    }
    closest.map(Err).ok_or_else(|| BrandColourError("The tokens name no words to put on an accent".to_owned()))
}

pub fn accent_problem(accent: &str) -> Result<Option<BrandProblem>, Error> {
    Ok(accent_reading(accent)?.err())
}

pub fn readable_accent_text(accent: &str) -> Result<Option<&'static str>, Error> {
    if !is_hex_colour(accent) {
        return Ok(None);
    }
    Ok(accent_reading(accent)?.ok())
}
