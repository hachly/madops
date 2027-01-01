// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{Ctx, kept};
use madops_base::error::Error;
use madops_base::json::same_value;
use madops_base::params;
use madops_base::tool::{ActionClass, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::checkout_theme::{button_text, checkout_theme, checkout_theme_schema, logo_url, site_accent, theme_colour, theme_in, theme_stored, unreadable_accent};
use crate::common::{catalogue_copy, db_of, invalid, log_place, pay_tool, place_of, settings_of, snap_place};
use crate::util::s;

const PARTS: [&str; 4] = ["accent", "background", "logoUrl", "buttonText"];

async fn get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let mut theme = checkout_theme(db_of(&ctx)?, &place_of(&ctx)?).await?;
    theme["siteAccent"] = site_accent(&ctx).await?;
    Ok(theme)
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    if PARTS.iter().all(|part| input.get(*part).is_none()) {
        return Err(invalid("accent", "Name a part to change: accent, background, logoUrl or buttonText.").into());
    }
    if let Some(accent) = s(&input, "accent").filter(|a| !a.is_empty()) {
        if let Some(unreadable) = unreadable_accent(&accent)? {
            return Err(invalid("accent", unreadable).into());
        }
    }
    let settings = settings_of(db, &place, true).await?;
    let current = theme_in(settings.get("checkout_theme").unwrap_or(&Value::Null));
    let mut next = current.clone();
    for part in PARTS {
        if let Some(given) = input.get(part) {
            next[part] = given.clone();
        }
    }
    if same_value(&next, &current) {
        return Ok(kept(&ctx, current));
    }
    let id = match s(&settings, "id") {
        Some(id) => id,
        None => {
            let id = madops_base::ids::new_id();
            db.query("INSERT INTO payments.settings (sub_account_id, account_id, id) VALUES ($1, $2, $3)", params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str()]).await?;
            id
        }
    };
    let before = snap_place(db, "payment-settings", &place, &id).await?;
    db.query(
        "UPDATE payments.settings SET checkout_theme = $3, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), madops_base::json::stringify(&theme_stored(&next))],
    )
    .await?;
    log_place(&ctx, "payment-settings", &place, &id, before.as_ref()).await?;
    Ok(next)
}

pub fn tools() -> Vec<Tool> {
    vec![
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.checkout-theme.get",
                includes: vec![crate::checkout_theme::SITE_LOOK],
                title: "Read the checkout theme",
                description: "How this Sub-account's hosted pages look beside its Brand's own look: a checkout's or payment link's pay page, an invoice's, an estimate's, a card link's and a document to sign. Each part is null where the Brand's stands: the accent colour (that of the Site published last, siteAccent, else the Brand's primary colour), the page background (the Brand's background), the logo (the Brand's logo) and the pay button's words (\"Pay {amount}\").",
                input: z::object([]),
                output: checkout_theme_schema().extend([("siteAccent", z::string().nullable())]),
                tables: vec![],
                action_class: ActionClass::Read,
                copy: catalogue_copy(),
                examples: vec![json!({})],
                handler: handler(get),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::ManageSettings,
            Tool {
                name: "payments.checkout-theme.update",
                title: "Change the checkout theme",
                description: "Sets how this Sub-account's hosted pages (pay pages for checkouts, payment links and invoices; estimates, card links and documents to sign) look beside its Brand's look: an accent colour and a page background (six-digit hex), a logo (an https address of a picture, such as one from the media library) and the pay button's words ({amount} stands for what it pays, at most 40 characters). A part left out stays as it is; null gives it back to the Brand. No CSS is taken. The words on the accent are light or dark, whichever reads; an accent neither reads on (or too pale to show on the page's card) is refused, naming the contrast it fails. Saving what is already set changes nothing.",
                input: z::object([
                    ("accent", theme_colour().nullable().optional()),
                    ("background", theme_colour().nullable().optional()),
                    ("logoUrl", logo_url().nullable().optional()),
                    ("buttonText", button_text().nullable().optional()),
                ]),
                output: checkout_theme_schema(),
                tables: vec!["payments.settings"],
                action_class: ActionClass::Reversible,
                copy: catalogue_copy(),
                examples: vec![json!({ "accent": "#0b6e4f", "background": "#f4f1ea", "buttonText": "Complete my order, {amount}" })],
                handler: handler(update),
                ..Tool::default()
            },
        ),
    ]
}
