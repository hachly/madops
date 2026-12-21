// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use serde_json::{Value, json};

const SANS: &str = "ui-sans-serif, system-ui, -apple-system, Segoe UI, Roboto, sans-serif";
const SERIF: &str = "ui-serif, New York, Charter, Georgia, serif";
const CLASSIC_SERIF: &str = "Georgia, Times New Roman, serif";
const ROUNDED: &str = "ui-rounded, SF Pro Rounded, Nunito, system-ui, sans-serif";

fn site(primary: &str, background: &str, text: &str, button_text: &str, heading: &str, body: &str, radius: &str) -> Value {
    json!({
        "colour.primary": primary,
        "colour.background": background,
        "colour.text": text,
        "colour.button-text": button_text,
        "font.heading": heading,
        "font.body": body,
        "radius.button": radius
    })
}

pub fn design_starters() -> Vec<Value> {
    vec![
        json!({
            "id": "clean",
            "name": "Clean",
            "description": "Bright and simple: white card, soft grey page, one blue.",
            "design": { "tokens": { "colour.primary": "#2563eb", "colour.background": "#ffffff", "colour.text": "#1f2937", "colour.button-text": "#ffffff", "page.background": "#f3f4f6", "field.radius": "10px", "button.radius": "10px" } },
            "css": "",
            "siteTokens": site("#2563eb", "#ffffff", "#1f2937", "#ffffff", SANS, SANS, "10px")
        }),
        json!({
            "id": "midnight-gold",
            "name": "Midnight gold",
            "description": "Dark navy with gold and an elegant serif, for premium services.",
            "design": { "tokens": { "colour.primary": "#d4a24c", "colour.background": "#111827", "colour.text": "#f5f1e8", "colour.button-text": "#111827", "page.background": "#0b1020", "font.heading": SERIF, "field.radius": "6px", "button.radius": "6px" } },
            "css": ".ps-title{font-weight:500;letter-spacing:-.01em}.ps-card{border-color:rgba(212,162,76,.35)}",
            "siteTokens": site("#d4a24c", "#0b1020", "#f5f1e8", "#111827", SERIF, SANS, "6px")
        }),
        json!({
            "id": "mint-calm",
            "name": "Mint calm",
            "description": "Soft mint, a friendly serif and rounded buttons, for health and care.",
            "design": { "layout": "one-at-a-time", "tokens": { "colour.primary": "#0e7c66", "colour.background": "#fbfdfb", "colour.text": "#13312a", "colour.button-text": "#ffffff", "page.background": "#e3f1ec", "font.heading": CLASSIC_SERIF, "field.radius": "16px", "button.radius": "999px" } },
            "css": ".ps-title{letter-spacing:-.02em}.ps-option{transition:transform .15s}.ps-option:hover{transform:translateY(-1px)}",
            "siteTokens": site("#0e7c66", "#fbfdfb", "#13312a", "#ffffff", CLASSIC_SERIF, SANS, "999px")
        }),
        json!({
            "id": "bold-pop",
            "name": "Bold pop",
            "description": "Thick outlines, offset shadows and a bright purple, for playful brands.",
            "design": { "layout": "one-at-a-time", "tokens": { "colour.primary": "#7c3aed", "colour.background": "#ffffff", "colour.text": "#111111", "colour.button-text": "#ffffff", "page.background": "#fef3c7", "field.radius": "14px", "button.radius": "14px", "field.border": "#111111" } },
            "css": ".ps-card{border:3px solid #111;box-shadow:8px 8px 0 #111}.ps-title{font-weight:800;letter-spacing:-.03em}.ps-input,.ps-option{border-width:2px;box-shadow:3px 3px 0 #111}.ps-option:has(input:checked){box-shadow:3px 3px 0 #7c3aed}button[type=submit]{border:2px solid #111;box-shadow:4px 4px 0 #111}button[type=submit]:active{transform:translate(2px,2px);box-shadow:2px 2px 0 #111}",
            "siteTokens": site("#7c3aed", "#fffdf5", "#111111", "#ffffff", SANS, SANS, "14px")
        }),
        json!({
            "id": "warm-studio",
            "name": "Warm studio",
            "description": "Cream and terracotta with rounded shapes, for studios and makers.",
            "design": { "tokens": { "colour.primary": "#c2410c", "colour.background": "#fffaf5", "colour.text": "#2b1d14", "colour.button-text": "#ffffff", "page.background": "#f3e8dc", "font.heading": ROUNDED, "field.radius": "14px", "button.radius": "999px" } },
            "css": ".ps-option{border-radius:999px}",
            "siteTokens": site("#c2410c", "#fffaf5", "#2b1d14", "#ffffff", ROUNDED, SANS, "999px")
        }),
        json!({
            "id": "editorial",
            "name": "Editorial",
            "description": "Paper white, black type and underlined fields, like a magazine.",
            "design": { "tokens": { "colour.primary": "#111111", "colour.background": "#fbfaf7", "colour.text": "#111111", "colour.button-text": "#fbfaf7", "page.background": "#fbfaf7", "font.heading": CLASSIC_SERIF, "field.radius": "0px", "button.radius": "0px" }, "card": false },
            "css": ".ps-title{font-size:clamp(30px,5vw,44px);font-weight:400;letter-spacing:-.02em}.ps-input{border-width:0 0 1.5px;border-radius:0;background:transparent;padding-inline:0}.ps-option{background:transparent}",
            "siteTokens": site("#111111", "#fbfaf7", "#111111", "#fbfaf7", CLASSIC_SERIF, SANS, "0px")
        }),
    ]
}
