// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TokenValues {
    pub colour_primary: &'static str,
    pub colour_accent: &'static str,
    pub colour_background: &'static str,
    pub colour_text: &'static str,
    pub font_body: &'static str,
    pub font_heading: &'static str,
    pub logo: Option<&'static str>,
}

pub const DEFAULT_TOKEN_VALUES: TokenValues = TokenValues {
    colour_primary: "#2563eb",
    colour_accent: "#6b7280",
    colour_background: "#ffffff",
    colour_text: "#1f2937",
    font_body: "Helvetica, Arial, sans-serif",
    font_heading: "Helvetica, Arial, sans-serif",
    logo: None,
};

pub const DEFAULT_TOKENS: [(&str, Option<&str>); 7] = [
    ("colour.primary", Some("#2563eb")),
    ("colour.accent", Some("#6b7280")),
    ("colour.background", Some("#ffffff")),
    ("colour.text", Some("#1f2937")),
    ("font.body", Some("Helvetica, Arial, sans-serif")),
    ("font.heading", Some("Helvetica, Arial, sans-serif")),
    ("logo", None),
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Padding {
    pub text: [u32; 2],
    pub button: [u32; 2],
    pub image: [u32; 2],
    pub divider: [u32; 2],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Heading {
    pub sizes: [u32; 3],
    pub line_height: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextLook {
    pub size: u32,
    pub line_height: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FooterLook {
    pub size: u32,
    pub colour: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ButtonLook {
    pub size: u32,
    pub radius: u32,
    pub inner_padding: [u32; 2],
    pub colour: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReviewLook {
    pub star: &'static str,
    pub star_size: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProductLook {
    pub name: u32,
    pub price: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpacerLook {
    pub height: u32,
    pub most: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FallbackLook {
    pub text: &'static str,
    pub primary: &'static str,
    pub accent: &'static str,
    pub background: &'static str,
    pub font: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DarkLook {
    pub background: &'static str,
    pub text: &'static str,
    pub muted: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EmailLook {
    pub width: u32,
    pub section_padding: u32,
    pub padding: Padding,
    pub heading: Heading,
    pub text: TextLook,
    pub footer: FooterLook,
    pub button: ButtonLook,
    pub divider_width: u32,
    pub logo_width: u32,
    pub review: ReviewLook,
    pub faq_gap: u32,
    pub product: ProductLook,
    pub spacer: SpacerLook,
    pub fallback: FallbackLook,
    pub dark: DarkLook,
    pub phone_width: u32,
    pub phone_break: u32,
}

pub const EMAIL_LOOK: EmailLook = EmailLook {
    width: 600,
    section_padding: 8,
    padding: Padding { text: [8, 24], button: [12, 24], image: [8, 24], divider: [12, 24] },
    heading: Heading { sizes: [26, 22, 18], line_height: 1.3 },
    text: TextLook { size: 16, line_height: 1.5 },
    footer: FooterLook { size: 12, colour: "#6b7280" },
    button: ButtonLook { size: 16, radius: 6, inner_padding: [12, 20], colour: "#ffffff" },
    divider_width: 1,
    logo_width: 160,
    review: ReviewLook { star: "#f5a623", star_size: 28 },
    faq_gap: 16,
    product: ProductLook { name: 18, price: 16 },
    spacer: SpacerLook { height: 16, most: 400 },
    fallback: FallbackLook { text: "#1f2937", primary: "#2563eb", accent: "#e5e7eb", background: "#ffffff", font: "Helvetica, Arial, sans-serif" },
    dark: DarkLook { background: "#111827", text: "#f3f4f6", muted: "#9ca3af" },
    phone_width: 375,
    phone_break: 480,
};
