// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode};
use madops_base::record::{Place, place_country};
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};

use crate::common::settings_of;

pub const BUTTON_TEXT_MAX: i64 = 40;
pub const LOGO_URL_MAX: i64 = 2000;
pub const AMOUNT_PLACEHOLDER: &str = "{amount}";
pub const PUBLIC_PROFILE: &str = "clients.public-profile.get";
pub const PUBLIC_LINK: &str = "media.files.public-link";
pub const SITE_LOOK: &str = "sites.look.get";
pub const BUSINESS_LOOK_CALLS: [&str; 3] = [PUBLIC_PROFILE, PUBLIC_LINK, SITE_LOOK];

pub fn theme_colour() -> Schema {
    z::string()
        .trim()
        .regex_flags("^#[0-9a-f]{6}$", "i", Some("A colour is six-digit hex, such as #1a73e8."))
        .transform(|v| match v {
            Value::String(s) => Value::String(s.to_lowercase()),
            other => other,
        })
}

fn https_picture(value: &str) -> bool {
    if madops_base::shared::url::safe_url(value, &["https"]).as_deref() != Some(value) {
        return false;
    }
    madops_base::url::Url::parse(value).is_ok_and(|url| url.scheme() == "https" && url.username().is_empty() && url.password().is_none() && url.has_host())
}

pub fn logo_url() -> Schema {
    z::string().trim().max(LOGO_URL_MAX).refine(
        |v| v.as_str().is_some_and(https_picture),
        "A logo is the full https address of a picture, starting https:// and its host, such as one from the media library.",
    )
}

fn placeholders(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = value;
    while let Some(start) = rest.find('{') {
        let after = &rest[start + 1..];
        match after.find('}') {
            Some(end) => {
                out.push(format!("{{{}}}", &after[..end]));
                rest = &after[end + 1..];
            }
            None => break,
        }
    }
    out
}

pub fn button_text() -> Schema {
    z::string()
        .trim()
        .min(1)
        .max(BUTTON_TEXT_MAX)
        .refine(
            |v| v.as_str().is_some_and(|s| placeholders(s).iter().all(|p| p == AMOUNT_PLACEHOLDER)),
            &format!("The only placeholder the pay button's words take is {AMOUNT_PLACEHOLDER}."),
        )
        .refine(|v| v.as_str().is_some_and(|s| s.split(AMOUNT_PLACEHOLDER).count() <= 2), &format!("{AMOUNT_PLACEHOLDER} can be used once."))
}

pub fn checkout_theme_schema() -> Schema {
    z::object([
        ("accent", z::string().nullable()),
        ("background", z::string().nullable()),
        ("logoUrl", z::string().nullable()),
        ("buttonText", z::string().nullable()),
    ])
}

pub fn page_theme_schema() -> Schema {
    checkout_theme_schema().extend([("country", z::string().nullable())])
}

pub fn unreadable_accent(accent: &str) -> Result<Option<String>, Error> {
    let Some(problem) = madops_base::shared::brand_colours::accent_problem(accent).map_err(|e| Error::other(e.0))? else { return Ok(None) };
    let ratio = madops_base::json::js_number(problem.ratio);
    let min = madops_base::json::js_number(problem.min);
    if problem.foreground == "accent-text" || problem.background == "accent-text" {
        return Ok(Some(format!("No words can be read on {accent}: the pay button's words, light or dark, reach {ratio}:1 on it at best, and need {min}:1. Choose a darker accent.")));
    }
    let against = match problem.background.as_str() {
        "surface" => "the page's card".to_owned(),
        "bg" => "the page's background".to_owned(),
        "accent-soft" => "a selected row".to_owned(),
        other => format!("the {other} colour"),
    };
    let note = problem.note.to_lowercase();
    Ok(Some(format!("{accent} is too light against {against}: {ratio}:1, where {note} need {min}:1. Choose a darker accent.")))
}

fn part(schema: Schema, value: Option<&Value>) -> Value {
    match value {
        Some(v) => schema.parse(v).unwrap_or(Value::Null),
        None => Value::Null,
    }
}

pub fn theme_in(stored: &Value) -> Value {
    let kept = stored.as_object().cloned().unwrap_or_default();
    json!({
        "accent": part(theme_colour(), kept.get("accent")),
        "background": part(theme_colour(), kept.get("background")),
        "logoUrl": part(logo_url(), kept.get("logoUrl")),
        "buttonText": part(button_text(), kept.get("buttonText")),
    })
}

pub fn theme_stored(theme: &Value) -> Value {
    let mut out = Map::new();
    if let Some(map) = theme.as_object() {
        for (k, v) in map {
            if let Value::String(_) = v {
                out.insert(k.clone(), v.clone());
            }
        }
    }
    Value::Object(out)
}

pub async fn checkout_theme(db: &Db, place: &Place) -> Result<Value, Error> {
    let settings = settings_of(db, place, false).await?;
    Ok(theme_in(settings.get("checkout_theme").unwrap_or(&Value::Null)))
}

pub async fn site_accent(ctx: &Ctx) -> Result<Value, Error> {
    let found = read_of(ctx, SITE_LOOK, json!({})).await?.and_then(|look| look.get("colour").and_then(Value::as_str).map(str::to_lowercase));
    Ok(match found {
        Some(colour) if unreadable_accent(&colour)?.is_none() => json!(colour),
        _ => Value::Null,
    })
}

pub async fn page_theme(ctx: &Ctx, db: &Db, place: &Place) -> Result<Value, Error> {
    let mut theme = checkout_theme(db, place).await?;
    if theme["accent"].is_null() {
        theme["accent"] = site_accent(ctx).await?;
    }
    theme["country"] = json!(place_country(db, place).await?);
    Ok(theme)
}

async fn read_of(ctx: &Ctx, tool: &str, input: Value) -> Result<Option<Value>, Error> {
    ctx.tools().call(tool, input).await?.answered()
}

pub async fn business_logo(ctx: &Ctx, db: &Db, place: &Place) -> Result<Value, Error> {
    let settings = settings_of(db, place, false).await?;
    let on_invoices = part(logo_url(), settings.get("invoicing").and_then(|i| i.get("business")).and_then(|b| b.get("logoUrl")));
    if !on_invoices.is_null() {
        return Ok(on_invoices);
    }
    let Some(file) = read_of(ctx, PUBLIC_PROFILE, json!({})).await?.and_then(|p| p.get("logoFileId").and_then(Value::as_str).map(str::to_owned)) else { return Ok(Value::Null) };
    Ok(ctx.tools().call(PUBLIC_LINK, json!({ "id": file })).await?.answered_or(&[ErrorCode::NotFound])?.and_then(|l| l.get("publicUrl").filter(|u| u.is_string()).cloned()).unwrap_or(Value::Null))
}

pub fn provider_schema() -> Schema {
    z::string().nullable().describe("The payment provider whose card fields the page shows (its name, such as Stripe), for the payer to know who takes their card; null while it shows none.")
}

pub fn business_logo_schema() -> Schema {
    z::string().nullable().describe("The business's own logo for the page's head when the checkout theme sets none: the invoice logo, else the Sub-account's logo (Business profile); null when it has neither, and the page shows the business's name.")
}
