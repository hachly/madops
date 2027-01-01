// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;
use madops_base_schema::{self as z, Schema};

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::html::{escape_html, figures_kept};
use crate::js;
use crate::url::{WEB_SCHEMES, safe_url};
use crate::words::{direction, labelled, language_of, right_to_left};

pub const SYSTEM_EMAIL_ACTION_LABEL_MAX: usize = 80;
pub const SYSTEM_EMAIL_ACTION_URL_MAX: usize = 4_000;
pub const SYSTEM_EMAIL_LANG_SOURCE: &str = "^[a-z]{2,3}(-[A-Za-z0-9]{2,8})*$";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemEmailAction {
    pub label: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub quiet: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemEmailInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<SystemEmailAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lang: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heading: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<Vec<EmailBlock>>,
}

pub fn system_email_allowed(principal_kind: &str, via: &[String], chosen: bool) -> bool {
    principal_kind == "system" || (!via.is_empty() && !chosen)
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmailBrand {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub colour: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum EmailBlock {
    Heading { text: String },
    Text { text: String },
    Html { html: String, text: String },
    Button { label: String, url: String },
    Rows { rows: Vec<(String, String)> },
    Quote {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
    },
    Note { text: String },
    Card {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        place: Option<String>,
        blocks: Vec<EmailBlock>,
    },
    Choices { items: Vec<String> },
    Figure { label: String, value: String },
    Field {
        label: String,
        value: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
    },
    Person {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    Sender {
        name: String,
        at: String,
        source: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        picture: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mark: Option<String>,
    },
    Message {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        quote: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
    Photos { photos: Vec<EmailPhoto>, alt: String },
    File {
        tile: FileTile,
        label: String,
        detail: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
    },
    Code { code: String },
    Ticket { weekday: String, day: String, month: String, title: String, lines: Vec<String> },
    Image {
        url: String,
        alt: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        href: Option<String>,
    },
    Link { label: String, url: String },
    Links { links: Vec<EmailLink> },
    Video { poster: String, url: String, label: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailPhoto {
    pub url: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileTile {
    Play,
    Word(String),
}

impl EmailBlock {
    pub fn is_card_detail(&self) -> bool {
        matches!(
            self,
            Self::Text { .. } | Self::Note { .. } | Self::Rows { .. } | Self::Quote { .. } | Self::Choices { .. } | Self::Figure { .. } | Self::Field { .. } | Self::Person { .. } | Self::Code { .. } | Self::Ticket { .. }
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailLink {
    pub label: String,
    pub url: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailFooter {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub links: Option<Vec<EmailLink>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutEmail {
    pub brand: EmailBrand,
    pub subject: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preheader: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lang: Option<String>,
    pub body: Vec<EmailBlock>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    pub footer: EmailFooter,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaidOutEmail {
    pub subject: String,
    pub text: String,
    pub html: String,
}

const FONT: &str = "-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,'Helvetica Neue',Arial,sans-serif";
const WIDTH: &str = "560";
const INK: &str = "#171717";
const SOFT: &str = "#525252";
const MUTED: &str = "#737373";
const RULE: &str = "#ebebed";
const PAGE: &str = "#f4f4f5";
const PANEL: &str = "#ffffff";
const EDGE: &str = "#e7e7ea";
const CARD: &str = "#fafafa";
const SAID: &str = "#f4f4f6";
const FACE: &str = "#e6eaf2";
const DARK_SAID: &str = "#26262a";
const DARK_PAGE: &str = "#0f0f10";
const DARK_PANEL: &str = "#19191b";
const DARK_EDGE: &str = "#2a2a2d";
const DARK_CARD: &str = "#212123";
const DARK_INK: &str = "#ededed";
const DARK_SOFT: &str = "#a1a1a6";
const DARK_MUTED: &str = "#8b8b91";
const DARK_RULE: &str = "#2e2e31";
const DEFAULT_COLOUR: &str = "#111827";

fn fill(template: &str, values: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len() * 2);
    let mut rest = template;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        match after.find('}') {
            Some(end) => {
                let key = &after[..end];
                let found = values.iter().find(|(k, _)| *k == key).map(|(_, v)| *v).or(match key {
                    "FONT" => Some(FONT),
                    "INK" => Some(INK),
                    "SOFT" => Some(SOFT),
                    "MUTED" => Some(MUTED),
                    "RULE" => Some(RULE),
                    "PAGE" => Some(PAGE),
                    "PANEL" => Some(PANEL),
                    "EDGE" => Some(EDGE),
                    "CARD" => Some(CARD),
                    "SAID" => Some(SAID),
                    "FACE" => Some(FACE),
                    "DARK.said" => Some(DARK_SAID),
                    "WIDTH" => Some(WIDTH),
                    "DARK.page" => Some(DARK_PAGE),
                    "DARK.panel" => Some(DARK_PANEL),
                    "DARK.edge" => Some(DARK_EDGE),
                    "DARK.card" => Some(DARK_CARD),
                    "DARK.ink" => Some(DARK_INK),
                    "DARK.soft" => Some(DARK_SOFT),
                    "DARK.muted" => Some(DARK_MUTED),
                    "DARK.rule" => Some(DARK_RULE),
                    _ => None,
                });
                match found {
                    Some(v) => out.push_str(v),
                    None => out.push_str(&rest[start..start + 2 + end + 1]),
                }
                rest = &after[end + 1..];
            }
            None => {
                out.push_str(&rest[start..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

fn is_colour(text: &str) -> bool {
    text.len() == 7 && text.starts_with('#') && text[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

fn luminance(hex: &str) -> f64 {
    let channel = |i: usize| {
        let c = f64::from(u8::from_str_radix(&hex[i..i + 2], 16).unwrap_or(0)) / 255.0;
        if c <= 0.03928 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * channel(1) + 0.7152 * channel(3) + 0.0722 * channel(5)
}

fn contrast(a: &str, b: &str) -> f64 {
    let (x, y) = (luminance(a), luminance(b));
    let (hi, lo) = if x >= y { (x, y) } else { (y, x) };
    (hi + 0.05) / (lo + 0.05)
}

fn lighter(hex: &str) -> String {
    let channel = |i: usize| {
        let c = f64::from(u8::from_str_radix(&hex[i..i + 2], 16).unwrap_or(0));
        (c + (255.0 - c) * 0.45).round() as u8
    };
    format!("#{:02x}{:02x}{:02x}", channel(1), channel(3), channel(5))
}

struct Look {
    start: &'static str,
    end: &'static str,
    button: String,
    label: &'static str,
    link: String,
    dark_link: String,
    fades_in_dark: bool,
}

fn look_of(given: Option<&str>, language: &str) -> Look {
    let button = given.filter(|g| !g.is_empty() && is_colour(g)).map_or_else(|| DEFAULT_COLOUR.to_owned(), str::to_lowercase);
    let label = if contrast(&button, "#ffffff") >= contrast(&button, INK) { "#ffffff" } else { INK };
    let link = if contrast(&button, PANEL) >= 4.5 { button.clone() } else { INK.to_owned() };
    let dark_link = if link == INK || contrast(&button, DARK_PANEL) >= 4.5 { if link == INK { DARK_INK.to_owned() } else { button.clone() } } else { lighter(&button) };
    let fades_in_dark = contrast(&button, DARK_PANEL) < 2.0;
    let (start, end) = if right_to_left(language) { ("right", "left") } else { ("left", "right") };
    Look { start, end, button, label, link, dark_link, fades_in_dark }
}

static PARAGRAPH_BREAK: LazyLock<Regex> = LazyLock::new(|| Regex::new("\n[ \t]*\n").expect("paragraph pattern"));
static SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!("{}+", js::SPACE_CLASS)).expect("spaces pattern"));
static BREAKS: LazyLock<Regex> = LazyLock::new(|| Regex::new("[\r\n]+").expect("breaks pattern"));
static LANG: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[A-Za-z]{2,3}(-[A-Za-z0-9]{2,8})*$").expect("lang pattern"));

fn paragraphs_of(text: &str) -> Vec<String> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    PARAGRAPH_BREAK.split(&text).map(|p| js::trim(p).to_owned()).filter(|p| !p.is_empty()).collect()
}

fn lines(text: &str) -> String {
    escape_html(text).replace('\n', "<br>")
}

fn initials_of(name: &str) -> String {
    name.split_whitespace().filter_map(|w| w.chars().next().filter(|c| c.is_alphabetic())).take(2).flat_map(char::to_uppercase).collect()
}

fn word_style(text: &str) -> &'static str {
    if text.split([' ', '\n']).any(|word| word.chars().count() > 14) { "overflow-wrap:anywhere;word-break:break-word" } else { "overflow-wrap:break-word;word-break:normal" }
}

fn rows_html(rows: &[(String, String)], c: &Look, first_rule: bool) -> String {
    let inner: String = rows
        .iter()
        .enumerate()
        .map(|(i, (label, value))| {
            let rule = if i > 0 || first_rule { "border-top:1px solid ${RULE};" } else { "" };
            fill(
                &format!(
                    r#"<tr><td class="ml-muted ml-rule" valign="top" style="{rule}padding:10px 0;padding-${{end}}:12px;font-family:${{FONT}};font-size:13px;line-height:20px;color:${{MUTED}};${{label_words}}">${{label}}</td><td class="ml-ink ml-rule" valign="top" align="${{end}}" style="{rule}padding:10px 0;font-family:${{FONT}};font-size:14px;line-height:20px;color:${{INK}};text-align:${{end}};${{value_words}}">${{value}}</td></tr>"#
                ),
                &[("label", &lines(label)), ("value", &lines(value)), ("end", c.end), ("label_words", word_style(label)), ("value_words", word_style(value))],
            )
        })
        .collect();
    format!(r#"<table role="presentation" width="100%" cellpadding="0" cellspacing="0" border="0">{inner}</table>"#)
}

fn card_html(place: Option<&str>, blocks: &[EmailBlock], c: &Look) -> String {
    let place = place.map(js::trim).filter(|p| !p.is_empty());
    let mut inner = String::new();
    if let Some(place) = place {
        inner.push_str(&fill(
            r#"<table role="presentation" cellpadding="0" cellspacing="0" border="0"><tr><td valign="middle" style="width:8px;font-size:0;line-height:0"><div style="width:8px;height:8px;border-radius:4px;background-color:${dot}"></div></td><td class="ml-muted" style="padding:0;padding-${start}:8px;font-family:${FONT};font-size:12px;line-height:16px;color:${MUTED}">${place}</td></tr></table>"#,
            &[("dot", &c.button), ("place", &escape_html(place)), ("start", c.start)],
        ));
    }
    let mut first = true;
    for block in blocks.iter().filter(|b| !matches!(b, EmailBlock::Card { .. })) {
        let html = match block {
            EmailBlock::Rows { rows } => rows_html(rows, c, !first),
            other => block_html(other, c, true),
        };
        if html.is_empty() {
            continue;
        }
        let top = match (first, place.is_some(), block) {
            (true, false, _) => 0,
            (true, true, _) => 16,
            (false, _, EmailBlock::Rows { .. }) => 8,
            _ => 12,
        };
        inner.push_str(&format!(r#"<div style="padding:{top}px 0 0">{html}</div>"#));
        first = false;
    }
    if inner.is_empty() {
        return String::new();
    }
    fill(
        r#"<table role="presentation" width="100%" cellpadding="0" cellspacing="0" border="0"><tr><td class="ml-card ml-rule" bgcolor="${CARD}" style="background-color:${CARD};border:1px solid ${RULE};border-radius:12px;padding:20px">${inner}</td></tr></table>"#,
        &[("inner", &inner)],
    )
}

fn sender_html(name: &str, at: &str, source: &str, picture: Option<&str>, mark: Option<&str>, c: &Look) -> String {
    let initials = initials_of(name);
    let initials = if initials.is_empty() { "#".to_owned() } else { initials };
    let face = match picture.and_then(|p| safe_url(p, &["https"])) {
        Some(src) => fill(
            r#"<img src="${src}" alt="${initials}" width="48" height="48" style="display:block;width:48px;height:48px;border-radius:24px;object-fit:cover;font-family:${FONT};font-size:16px;line-height:48px;font-weight:600;text-align:center;color:#3d4a60">"#,
            &[("src", &escape_html(&src)), ("initials", &escape_html(&initials))],
        ),
        None => escape_html(&initials),
    };
    let mark = mark.and_then(|m| safe_url(m, &["https"])).map_or_else(String::new, |src| {
        fill(r#"<td valign="middle" width="16" style="width:16px;font-size:0;line-height:0;padding:0;padding-${end}:6px"><img src="${src}" alt="" width="16" height="16" style="display:block;width:16px;height:16px"></td>"#, &[("src", &escape_html(&src)), ("end", c.end)])
    });
    fill(
        r#"<table role="presentation" width="100%" cellpadding="0" cellspacing="0" border="0"><tr><td width="48" valign="top" style="width:48px"><table role="presentation" cellpadding="0" cellspacing="0" border="0"><tr><td class="ml-avatar" width="48" height="48" align="center" valign="middle" bgcolor="${FACE}" style="width:48px;height:48px;border-radius:24px;background-color:${FACE};color:#3d4a60;font-family:${FONT};font-size:16px;line-height:48px;font-weight:600;text-align:center">${face}</td></tr></table></td><td valign="middle" style="padding:0;padding-${start}:14px"><table role="presentation" width="100%" cellpadding="0" cellspacing="0" border="0"><tr><td class="ml-ink" valign="top" style="font-family:${FONT};font-size:18px;line-height:24px;font-weight:600;letter-spacing:-0.1px;color:${INK};overflow-wrap:anywhere">${name}</td><td class="ml-muted" valign="top" align="${end}" style="padding:0;padding-${start}:12px;font-family:${FONT};font-size:13px;line-height:24px;color:${MUTED};white-space:nowrap;text-align:${end}">${at}</td></tr></table><table role="presentation" cellpadding="0" cellspacing="0" border="0" style="margin:3px 0 0"><tr>${mark}<td class="ml-soft" valign="middle" style="font-family:${FONT};font-size:14px;line-height:20px;color:${SOFT};overflow-wrap:anywhere">${source}</td></tr></table></td></tr></table>"#,
        &[("face", &face), ("start", c.start), ("end", c.end), ("name", &escape_html(name)), ("at", &escape_html(at)), ("mark", &mark), ("source", &escape_html(source))],
    )
}

fn message_html(text: &str, label: Option<&str>, quote: Option<&str>, title: Option<&str>, c: &Look) -> String {
    let shown = |t: Option<&str>| t.map(js::trim).filter(|t| !t.is_empty()).map(str::to_owned);
    let mut inner: Vec<String> = Vec::new();
    let (label, quote) = (shown(label), shown(quote));
    let label_only = label.is_some() && quote.is_none();
    if label.is_some() || quote.is_some() {
        let label = label.map_or_else(String::new, |l| fill(r#"<div class="ml-muted" style="font-family:${FONT};font-size:13px;line-height:20px;color:${MUTED}">${label}</div>"#, &[("label", &escape_html(&l))]));
        let barred = quote.is_some();
        let quote = quote.map_or_else(String::new, |q| {
            fill(r#"<div class="ml-soft" style="font-family:${FONT};font-size:14px;line-height:20px;color:${SOFT};overflow-wrap:anywhere">${quote}</div>"#, &[("quote", &lines(&q))])
        });
let bar = if barred { "padding:0;padding-${start}:12px;border-${start}:3px solid #d6d6da" } else { "padding:0" };
        inner.push(fill(&format!(r#"<div class="ml-mark" style="{bar}">${{label}}${{quote}}</div>"#), &[("start", c.start), ("label", &label), ("quote", &quote)]));
    }
    if let Some(title) = shown(title) {
        inner.push(fill(r#"<div class="ml-ink" style="font-family:${FONT};font-size:16px;line-height:24px;font-weight:600;color:${INK};overflow-wrap:anywhere">${title}</div>"#, &[("title", &escape_html(&title))]));
    }
    inner.extend(paragraphs_of(text).iter().map(|p| {
        fill(r#"<div class="ml-ink" style="font-family:${FONT};font-size:16px;line-height:25px;color:${INK};overflow-wrap:anywhere;word-break:break-word">${p}</div>"#, &[("p", &lines(p))])
    }));
    if inner.is_empty() {
        return String::new();
    }
    let inner: String = inner.iter().enumerate().map(|(i, html)| format!(r#"<div style="padding:{}px 0 0">{html}</div>"#, match i { 0 => 0, 1 if label_only => 4, _ => 12 })).collect();
    fill(
        r#"<table role="presentation" width="100%" cellpadding="0" cellspacing="0" border="0"><tr><td class="ml-said" bgcolor="${SAID}" style="background-color:${SAID};border-radius:14px;padding:16px 18px;text-align:${start}">${inner}</td></tr></table>"#,
        &[("inner", &inner), ("start", c.start)],
    )
}

const PHOTO_HEIGHT: u32 = 260;
const PHOTO_WIDTH: u32 = 480;

fn fitted(photo: &EmailPhoto, wide: u32, high: u32) -> (u32, u32) {
    let (w, h) = (f64::from(photo.width.max(1)), f64::from(photo.height.max(1)));
    let scale = (f64::from(wide) / w).min(f64::from(high) / h).min(1.0);
    (((w * scale).round() as u32).max(1), ((h * scale).round() as u32).max(1))
}

fn photos_html(photos: &[EmailPhoto], alt: &str) -> String {
    let shown: Vec<(String, &EmailPhoto)> = photos.iter().filter_map(|p| Some((safe_url(&p.url, &["https"])?, p))).take(4).collect();
    let photo = |(src, photo): &(String, &EmailPhoto), wide: u32, high: u32| {
        let (width, height) = fitted(photo, wide, high);
        fill(
            r#"<img class="ml-photo" src="${src}" alt="${alt}" width="${width}" height="${height}" style="display:block;width:100%;max-width:${width}px;height:auto;border-radius:12px;background-color:#ececef;font-family:${FONT};font-size:14px;line-height:22px;color:${SOFT}">"#,
            &[("src", &escape_html(src)), ("alt", &escape_html(alt)), ("width", &width.to_string()), ("height", &height.to_string())],
        )
    };
    match shown.as_slice() {
        [] => String::new(),
        [one] => photo(one, PHOTO_WIDTH, PHOTO_HEIGHT),
        many => {
            let rows: String = many
                .chunks(2)
                .enumerate()
                .map(|(i, pair)| {
                    let top = if i == 0 { 0 } else { 8 };
                    let cell = |n: usize| {
                        let sides = if n == 0 { "4px 0 0" } else { "0 0 4px" };
                        format!(r#"<td width="50%" valign="top" style="width:50%;padding:{top}px {sides}">{}</td>"#, pair.get(n).map_or_else(String::new, |p| photo(p, PHOTO_WIDTH / 2, PHOTO_HEIGHT)))
                    };
                    format!("<tr>{}{}</tr>", cell(0), cell(1))
                })
                .collect();
            format!(r#"<table role="presentation" width="100%" cellpadding="0" cellspacing="0" border="0">{rows}</table>"#)
        }
    }
}

fn file_html(tile: &FileTile, label: &str, detail: &str, c: &Look) -> String {
    let mark = match tile {
        FileTile::Play => fill(r#"<div class="ml-play-mark" style="display:inline-block;width:0;height:0;margin-left:3px;border-top:7px solid transparent;border-bottom:7px solid transparent;border-left:11px solid ${label}"></div>"#, &[("label", c.label)]),
        FileTile::Word(word) => fill(r#"<span class="ml-tile-word" style="font-family:${FONT};font-size:11px;line-height:40px;font-weight:700;letter-spacing:0.3px;color:${label}">${word}</span>"#, &[("label", c.label), ("word", &escape_html(word))]),
    };
    let detail = if js::trim(detail).is_empty() {
        String::new()
    } else {
        fill(r#"<div class="ml-muted" style="font-family:${FONT};font-size:13px;line-height:18px;color:${MUTED}">${detail}</div>"#, &[("detail", &escape_html(detail))])
    };
    fill(
        r#"<table role="presentation" width="100%" cellpadding="0" cellspacing="0" border="0"><tr><td class="ml-said" bgcolor="${SAID}" style="background-color:${SAID};border-radius:14px;padding:12px 14px"><table role="presentation" cellpadding="0" cellspacing="0" border="0"><tr><td width="40" valign="middle" style="width:40px"><table role="presentation" cellpadding="0" cellspacing="0" border="0"><tr><td class="${fades}" width="40" height="40" align="center" valign="middle" bgcolor="${button}" style="width:40px;height:40px;border-radius:20px;background-color:${button};line-height:0;text-align:center">${mark}</td></tr></table></td><td valign="middle" style="padding:0;padding-${start}:12px"><div class="ml-ink" style="font-family:${FONT};font-size:15px;line-height:20px;font-weight:600;color:${INK};overflow-wrap:anywhere">${name}</div>${detail}</td></tr></table></td></tr></table>"#,
        &[("fades", if c.fades_in_dark { "ml-play-fades" } else { "" }), ("button", &c.button), ("mark", &mark), ("start", c.start), ("name", &escape_html(label)), ("detail", &detail)],
    )
}

fn block_html(block: &EmailBlock, c: &Look, inside: bool) -> String {
    let (tone, colour, size) = if inside { ("ml-ink", INK, "font-size:16px;line-height:24px;font-weight:500") } else { ("ml-soft", SOFT, "font-size:15px;line-height:24px") };
    match block {
        EmailBlock::Heading { text } => fill(
            r#"<h1 class="ml-ink ml-h1" style="margin:0;font-family:${FONT};font-size:24px;line-height:32px;font-weight:600;letter-spacing:-0.2px;color:${INK}">${text}</h1>"#,
            &[("text", &escape_html(text))],
        ),
        EmailBlock::Text { text } => paragraphs_of(text)
            .iter()
            .enumerate()
            .map(|(i, p)| {
                fill(
                    r#"<p class="${tone}" style="margin:${top} 0 0;font-family:${FONT};${size};color:${colour};overflow-wrap:anywhere;word-break:break-word">${p}</p>"#,
                    &[("tone", tone), ("top", if i == 0 { "0" } else { "16px" }), ("size", size), ("colour", colour), ("p", &lines(p))],
                )
            })
            .collect::<Vec<_>>()
            .join("\n"),
        EmailBlock::Html { html, .. } if js::trim(html).is_empty() => String::new(),
        EmailBlock::Html { html, .. } => fill(
            r#"<div class="${tone}" style="margin:0;font-family:${FONT};font-size:15px;line-height:24px;color:${colour};overflow-wrap:anywhere;word-break:break-word">${html}</div>"#,
            &[("tone", tone), ("colour", colour), ("html", html)],
        ),
        EmailBlock::Button { label, url } => {
            let Some(url) = safe_url(url, WEB_SCHEMES) else { return String::new() };
            let href = escape_html(&url);
            let fades = if c.fades_in_dark { " ml-button-fades" } else { "" };
            fill(
                r#"<table role="presentation" class="ml-button-table" cellpadding="0" cellspacing="0" border="0"><tr><td class="ml-button${fades}" bgcolor="${button}" style="border-radius:8px;background-color:${button};mso-padding-alt:12px 20px"><a href="${href}" target="_blank" class="ml-button-label" style="display:inline-block;padding:12px 20px;font-family:${FONT};font-size:15px;line-height:20px;font-weight:600;color:${label};text-decoration:none;border-radius:8px">${text}</a></td></tr></table>"#,
                &[("fades", fades), ("button", &c.button), ("href", &href), ("label", c.label), ("text", &escape_html(label))],
            )
        }
        EmailBlock::Rows { rows } if inside => rows_html(rows, c, false),
        EmailBlock::Rows { .. } => card_html(None, std::slice::from_ref(block), c),
        EmailBlock::Quote { text, label } => {
            let head = label.as_deref().map_or_else(String::new, |l| {
                fill(r#"<div class="ml-muted" style="margin:0 0 6px;font-family:${FONT};font-size:13px;line-height:20px;color:${MUTED}">${label}</div>"#, &[("label", &escape_html(l))])
            });
            let body = fill(
                r#"<div class="ml-ink ml-rule" style="margin:0;padding:2px 0;padding-${start}:14px;border-${start}:3px solid ${RULE};font-family:${FONT};font-size:15px;line-height:24px;color:${INK}">${text}</div>"#,
                &[("text", &lines(js::trim(text))), ("start", c.start)],
            );
            format!("{head}{body}")
        }
        EmailBlock::Note { text } => fill(r#"<div class="ml-muted" style="margin:0;font-family:${FONT};font-size:13px;line-height:20px;color:${MUTED}">${text}</div>"#, &[("text", &lines(text))]),
        EmailBlock::Card { place, blocks } => card_html(place.as_deref(), blocks, c),
        EmailBlock::Choices { items } => {
            let inner: String = items
                .iter()
                .enumerate()
                .map(|(i, item)| {
                    let rule = if i > 0 { "border-top:1px solid ${RULE};" } else { "" };
                    fill(
                        &format!(
                            r#"<tr><td class="ml-rule" width="16" valign="top" style="{rule}width:16px;padding:14px 0 0"><div class="ml-choice" style="width:12px;height:12px;border:1.5px solid #b4b4ba;border-radius:8px"></div></td><td class="ml-ink ml-rule" style="{rule}padding:12px 0;padding-${{start}}:10px;font-family:${{FONT}};font-size:14px;line-height:20px;color:${{INK}}">${{item}}</td></tr>"#
                        ),
                        &[("item", &lines(item)), ("start", c.start)],
                    )
                })
                .collect();
            format!(r#"<table role="presentation" width="100%" cellpadding="0" cellspacing="0" border="0">{inner}</table>"#)
        }
        EmailBlock::Figure { label, value } => fill(
            r#"<div class="ml-muted" style="font-family:${FONT};font-size:13px;line-height:20px;color:${MUTED}">${label}</div><div class="ml-ink" style="margin:4px 0 0;font-family:${FONT};font-size:32px;line-height:40px;font-weight:600;font-variant-numeric:tabular-nums;color:${INK}">${value}</div>"#,
            &[("label", &escape_html(label)), ("value", &escape_html(value))],
        ),
        EmailBlock::Field { label, value, url } => {
            let shown = match url.as_deref().and_then(|u| safe_url(u, WEB_SCHEMES)) {
                Some(href) => fill(r#"<a href="${href}" target="_blank" class="ml-ink" style="color:${INK};text-decoration:none">${value}</a>"#, &[("href", &escape_html(&href)), ("value", &escape_html(value))]),
                None => escape_html(value),
            };
            fill(
                r#"<div class="ml-muted" style="font-family:${FONT};font-size:13px;line-height:20px;color:${MUTED}">${label}</div><div class="ml-ink" style="margin:2px 0 0;font-family:${FONT};font-size:17px;line-height:24px;font-weight:500;color:${INK};overflow-wrap:anywhere;word-break:break-word">${value}</div>"#,
                &[("label", &escape_html(label)), ("value", &shown)],
            )
        }
        EmailBlock::Person { name, detail } => {
            let initials = initials_of(name);
            let avatar = if initials.is_empty() {
                String::new()
            } else {
                fill(
                    r#"<td class="ml-avatar" width="40" height="40" align="center" valign="middle" style="width:40px;height:40px;border-radius:20px;background-color:#e6eaf2;color:#3d4a60;font-family:${FONT};font-size:14px;line-height:40px;font-weight:600;text-align:center">${initials}</td>"#,
                    &[("initials", &escape_html(&initials))],
                )
            };
            let pad = if avatar.is_empty() { "0" } else { "12px" };
            let detail = detail.as_deref().filter(|d| !d.is_empty()).map_or_else(String::new, |d| {
                fill(r#"<div class="ml-muted" style="font-family:${FONT};font-size:13px;line-height:20px;color:${MUTED};overflow-wrap:anywhere">${detail}</div>"#, &[("detail", &escape_html(d))])
            });
            fill(
                r#"<table role="presentation" cellpadding="0" cellspacing="0" border="0"><tr>${avatar}<td valign="middle" style="padding:0;padding-${start}:${pad}"><div class="ml-ink" style="font-family:${FONT};font-size:15px;line-height:20px;font-weight:600;color:${INK}">${name}</div>${detail}</td></tr></table>"#,
                &[("avatar", &avatar), ("pad", pad), ("start", c.start), ("name", &escape_html(name)), ("detail", &detail)],
            )
        }
        EmailBlock::Sender { name, at, source, picture, mark } => sender_html(name, at, source, picture.as_deref(), mark.as_deref(), c),
        EmailBlock::Message { text, label, quote, title } => message_html(text, label.as_deref(), quote.as_deref(), title.as_deref(), c),
        EmailBlock::Photos { photos, alt } => photos_html(photos, alt),
        EmailBlock::File { tile, label, detail, url } => {
            let row = file_html(tile, label, detail, c);
            match url.as_deref().and_then(|u| safe_url(u, WEB_SCHEMES)) {
                Some(url) => format!(r#"<a href="{}" target="_blank" style="display:block;color:inherit;text-decoration:none">{row}</a>"#, escape_html(&url)),
                None => row,
            }
        }
        EmailBlock::Code { code } => fill(
            r#"<div class="ml-ink" style="font-family:${FONT};font-size:32px;line-height:40px;font-weight:600;letter-spacing:8px;font-variant-numeric:tabular-nums;color:${INK}">${code}</div>"#,
            &[("code", &escape_html(code))],
        ),
        EmailBlock::Ticket { weekday, day, month, title, lines: details } => {
            let title = if js::trim(title).is_empty() {
                String::new()
            } else {
                fill(r#"<div class="ml-ink" style="font-family:${FONT};font-size:16px;line-height:24px;font-weight:600;color:${INK}">${title}</div>"#, &[("title", &escape_html(title))])
            };
            let details: String = details
                .iter()
                .filter(|l| !l.is_empty())
                .map(|l| fill(r#"<div class="ml-soft" style="font-family:${FONT};font-size:14px;line-height:22px;color:${SOFT}">${line}</div>"#, &[("line", &escape_html(l))]))
                .collect();
            fill(
                r#"<table role="presentation" width="100%" cellpadding="0" cellspacing="0" border="0"><tr><td class="ml-tile ml-rule" align="center" valign="top" bgcolor="${PANEL}" style="width:64px;min-width:64px;background-color:${PANEL};border:1px solid ${RULE};border-radius:10px;padding:8px 8px;text-align:center;white-space:nowrap"><div class="ml-muted" style="font-family:${FONT};font-size:12px;line-height:16px;color:${MUTED}">${weekday}</div><div class="ml-accent" style="font-family:${FONT};font-size:28px;line-height:34px;font-weight:600;font-variant-numeric:tabular-nums;color:${accent}">${day}</div><div class="ml-muted" style="font-family:${FONT};font-size:12px;line-height:16px;color:${MUTED}">${month}</div></td><td valign="top" style="padding:2px 0 0;padding-${start}:16px">${title}${details}</td></tr></table>"#,
                &[("start", c.start), ("weekday", &escape_html(weekday)), ("day", &escape_html(day)), ("month", &escape_html(month)), ("accent", &c.link), ("title", &title), ("details", &details)],
            )
        }
        EmailBlock::Image { url, alt, href } => {
            let Some(src) = safe_url(url, &["https"]) else { return String::new() };
            let image = fill(
                r#"<img src="${src}" alt="${alt}" width="${WIDTH}" class="ml-rule" style="display:block;width:100%;max-width:${WIDTH}px;height:auto;border:1px solid ${RULE};border-radius:12px;outline:none;text-decoration:none">"#,
                &[("src", &escape_html(&src)), ("alt", &escape_html(alt))],
            );
            match href.as_deref().and_then(|h| safe_url(h, WEB_SCHEMES)) {
                Some(link) => format!(r#"<a href="{}" target="_blank" style="display:block;text-decoration:none">{image}</a>"#, escape_html(&link)),
                None => image,
            }
        }
        EmailBlock::Link { label, url } => {
            let Some(url) = safe_url(url, WEB_SCHEMES) else { return String::new() };
            fill(
                r#"<div style="margin:0;font-family:${FONT};font-size:14px;line-height:20px"><a href="${href}" target="_blank" class="ml-accent" style="color:${accent};font-weight:600;text-decoration:none">${label}</a></div>"#,
                &[("href", &escape_html(&url)), ("accent", &c.link), ("label", &escape_html(label))],
            )
        }
        EmailBlock::Video { poster, url, label } => {
            let Some(url) = safe_url(url, WEB_SCHEMES) else { return String::new() };
            let href = escape_html(&url);
            let image = safe_url(poster, &["https"]).map_or_else(String::new, |src| {
                fill(
                    r#"<tr><td style="padding:0;font-size:0;line-height:0"><a href="${href}" target="_blank" style="display:block;text-decoration:none"><img src="${src}" alt="${alt}" width="${WIDTH}" style="display:block;width:100%;max-width:${WIDTH}px;height:auto;border:0;border-radius:11px 11px 0 0;outline:none;text-decoration:none"></a></td></tr>"#,
                    &[("href", &href), ("src", &escape_html(&src)), ("alt", &escape_html(label))],
                )
            });
            let rounded = if image.is_empty() { "border-radius:11px" } else { "border-radius:0 0 11px 11px" };
            let bar = fill(
                r#"<tr><td class="ml-card" bgcolor="${CARD}" style="background-color:${CARD};${rounded};padding:14px 16px"><a href="${href}" target="_blank" style="display:block;text-decoration:none"><table role="presentation" cellpadding="0" cellspacing="0" border="0"><tr><td class="${fades}" width="32" height="32" align="center" valign="middle" bgcolor="${button}" style="width:32px;height:32px;border-radius:16px;background-color:${button};font-size:0;line-height:0"><div class="ml-play-mark" style="display:inline-block;width:0;height:0;margin-left:3px;border-top:6px solid transparent;border-bottom:6px solid transparent;border-left:10px solid ${label_colour}"></div></td><td class="ml-ink" valign="middle" style="padding:0;padding-${start}:12px;font-family:${FONT};font-size:15px;line-height:20px;font-weight:600;color:${INK}">${label}</td></tr></table></a></td></tr>"#,
                &[("start", c.start), ("rounded", rounded), ("href", &href), ("fades", if c.fades_in_dark { "ml-play-fades" } else { "" }), ("button", &c.button), ("label_colour", c.label), ("label", &escape_html(label))],
            );
            fill(
                r#"<table role="presentation" width="100%" cellpadding="0" cellspacing="0" border="0" class="ml-rule" style="border:1px solid ${RULE};border-radius:12px;border-collapse:separate">${image}${bar}</table>"#,
                &[("image", &image), ("bar", &bar)],
            )
        }
        EmailBlock::Links { links } => {
            let shown: Vec<String> = links
                .iter()
                .filter_map(|l| safe_url(&l.url, &["http", "https", "mailto"]).map(|url| (l, url)))
                .map(|(l, url)| fill(r#"<a href="${href}" target="_blank" class="ml-soft" style="color:${SOFT};text-decoration:underline">${label}</a>"#, &[("href", &escape_html(&url)), ("label", &escape_html(&l.label))]))
                .collect();
            if shown.is_empty() {
                return String::new();
            }
            fill(r#"<div class="ml-soft" style="margin:0;font-family:${FONT};font-size:13px;line-height:20px;color:${SOFT}">${links}</div>"#, &[("links", &shown.join(" &nbsp;&middot;&nbsp; "))])
        }
    }
}

fn block_text(language: &str, block: &EmailBlock) -> String {
    let pair = |label: &str, value: &str| labelled(language, label, value);
    match block {
        EmailBlock::Heading { text } | EmailBlock::Note { text } | EmailBlock::Html { text, .. } | EmailBlock::Code { code: text } => js::trim(text).to_owned(),
        EmailBlock::Text { text } => paragraphs_of(text).join("\n\n"),
        EmailBlock::Button { label, url } | EmailBlock::Link { label, url } => safe_url(url, WEB_SCHEMES).map_or_else(String::new, |_| pair(label, url)),
        EmailBlock::Rows { rows } => rows.iter().map(|(l, v)| pair(l, v)).collect::<Vec<_>>().join("\n"),
        EmailBlock::Quote { text, label } => {
            let head = label.as_deref().map_or_else(String::new, |l| format!("{}\n", js::trim_end(&pair(l, ""))));
            let quoted = js::trim(text).split('\n').map(|l| format!("> {}", l.strip_suffix('\r').unwrap_or(l))).collect::<Vec<_>>().join("\n");
            format!("{head}{quoted}")
        }
        EmailBlock::Card { place, blocks } => place.iter().cloned().chain(blocks.iter().map(|b| block_text(language, b))).filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n"),
        EmailBlock::Choices { items } => items.iter().map(|i| format!("- {i}")).collect::<Vec<_>>().join("\n"),
        EmailBlock::Figure { label, value } => pair(label, value),
        EmailBlock::Field { label, value, url } => match url.as_deref().filter(|u| safe_url(u, WEB_SCHEMES).is_some()) {
            Some(url) => pair(label, url),
            None => pair(label, value),
        },
        EmailBlock::Person { name, detail } => [Some(name.clone()), detail.clone()].into_iter().flatten().filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n"),
        EmailBlock::Sender { name, at, source, .. } => format!("{name}\n{source}\n{at}"),
        EmailBlock::Message { text, label, quote, title } => {
            let quoted = quote.as_deref().map(|q| js::trim(q).split('\n').map(|l| format!("> {l}")).collect::<Vec<_>>().join("\n"));
            [label.clone(), quoted, title.clone(), Some(paragraphs_of(text).join("\n\n"))].into_iter().flatten().filter(|t| !js::trim(t).is_empty()).collect::<Vec<_>>().join("\n")
        }
        EmailBlock::Photos { photos, alt } => if photos.len() > 1 { format!("[{alt} x {}]", photos.len()) } else { format!("[{alt}]") },
        EmailBlock::File { label, detail, .. } => format!("[{}]", [label.as_str(), detail.as_str()].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(", ")),
        EmailBlock::Ticket { weekday, day, month, title, lines } => {
            std::iter::once(title.clone()).chain(std::iter::once(format!("{weekday} {day} {month}"))).chain(lines.iter().cloned()).filter(|t| !js::trim(t).is_empty()).collect::<Vec<_>>().join("\n")
        }
        EmailBlock::Image { .. } => String::new(),
        EmailBlock::Video { url, label, .. } => safe_url(url, WEB_SCHEMES).map_or_else(String::new, |_| pair(label, url)),
        EmailBlock::Links { links } => links.iter().filter(|l| safe_url(&l.url, &["http", "https", "mailto"]).is_some()).map(|l| pair(&l.label, &l.url)).collect::<Vec<_>>().join("\n"),
    }
}

fn gap(prev: Option<&EmailBlock>, next: &EmailBlock) -> u32 {
    match (prev, next) {
        (None, EmailBlock::Sender { .. }) => 28,
        (None, _) => 32,
        (Some(EmailBlock::Sender { .. }), _) => 20,
        (Some(EmailBlock::Message { .. } | EmailBlock::Photos { .. } | EmailBlock::File { .. }), EmailBlock::Message { .. } | EmailBlock::Photos { .. } | EmailBlock::File { .. }) => 8,
        (Some(EmailBlock::Message { .. } | EmailBlock::Photos { .. } | EmailBlock::File { .. }), EmailBlock::Note { .. }) => 12,
        (Some(EmailBlock::Heading { .. }), EmailBlock::Text { .. } | EmailBlock::Html { .. }) => 8,
        (Some(_), EmailBlock::Note { .. }) => 16,
        (Some(EmailBlock::Text { .. } | EmailBlock::Html { .. } | EmailBlock::Quote { .. }), EmailBlock::Text { .. } | EmailBlock::Html { .. } | EmailBlock::Quote { .. }) => 16,
        (Some(_), EmailBlock::Link { .. }) => 20,
        _ => 24,
    }
}

fn header_html(brand: &EmailBrand, c: &Look) -> String {
    let logo = brand.logo_url.as_deref().filter(|l| !l.is_empty()).and_then(|l| safe_url(l, &["https"]));
    let name = fill(r#"<span class="ml-ink" style="font-family:${FONT};font-size:17px;line-height:24px;font-weight:600;color:${INK}">${name}</span>"#, &[("name", &escape_html(&brand.name))]);
    match logo {
        Some(logo) => fill(
            r#"<table role="presentation" cellpadding="0" cellspacing="0" border="0"><tr><td class="ml-logo" style="border-radius:8px"><img src="${src}" alt="" height="28" style="display:block;height:28px;width:auto;max-width:200px;border:0;outline:none;text-decoration:none"></td><td style="padding:0;padding-${start}:10px;vertical-align:middle">${name}</td></tr></table>"#,
            &[("src", &escape_html(&logo)), ("name", &name), ("start", c.start)],
        ),
        None => format!(r#"<div>{name}</div>"#),
    }
}

fn links_of(footer: &EmailFooter) -> Vec<EmailLink> {
    footer.links.iter().flatten().filter_map(|l| safe_url(&l.url, &["http", "https", "mailto"]).map(|url| EmailLink { label: l.label.clone(), url })).collect()
}

fn footer_html(footer: &EmailFooter) -> String {
    let from = footer.from.clone().unwrap_or_default();
    let mut parts = Vec::new();
    if !from.is_empty() {
        parts.push(format!(r#"<div style="margin:0 0 6px">{}</div>"#, from.iter().map(|f| lines(f)).collect::<Vec<_>>().join("<br>")));
    }
    let links = links_of(footer);
    if !links.is_empty() {
        let shown: Vec<String> = links
            .iter()
            .map(|l| fill(r#"<a href="${href}" target="_blank" class="ml-muted" style="color:${MUTED};text-decoration:underline">${label}</a>"#, &[("href", &escape_html(&l.url)), ("label", &escape_html(&l.label))]))
            .collect();
        parts.push(format!(r#"<div style="margin:0">{}</div>"#, shown.join(" &nbsp;&middot;&nbsp; ")));
    }
    parts.concat()
}

fn footer_text(footer: &EmailFooter) -> String {
    footer
        .from
        .clone()
        .unwrap_or_default()
        .into_iter()
        .chain(links_of(footer).into_iter().map(|l| format!("{}: {}", l.label, l.url)))
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn preheader_html(preheader: &str) -> String {
    let pad = "&#847;&zwnj;&nbsp;".repeat(60);
    fill(r#"<div style="display:none;font-size:1px;line-height:1px;max-height:0;max-width:0;opacity:0;overflow:hidden;mso-hide:all;color:${PAGE}">${text}${pad}</div>"#, &[("text", &escape_html(preheader)), ("pad", &pad)])
}

const STYLE: &str = r#"<style>
:root{color-scheme:light dark;supported-color-schemes:light dark}
body{margin:0;padding:0;width:100%;-webkit-text-size-adjust:100%;-ms-text-size-adjust:100%}
table,td{border-collapse:separate;mso-table-lspace:0pt;mso-table-rspace:0pt}
img{border:0;outline:none;text-decoration:none;-ms-interpolation-mode:bicubic}
a{color:${c.link}}
@media only screen and (max-width:600px){
.ml-outer{padding:12px 8px 24px !important}
.ml-panel{padding:28px 20px !important}
.ml-foot{padding:20px 20px 0 !important}
.ml-h1{font-size:22px !important;line-height:30px !important}
.ml-button-table{width:100% !important}
.ml-button,.ml-button-label{display:block !important;text-align:center !important}
}
@media (prefers-color-scheme:dark){
.ml-page{background-color:${DARK.page} !important}
.ml-panel{background-color:${DARK.panel} !important;border-color:${DARK.edge} !important}
.ml-card{background-color:${DARK.card} !important}
.ml-tile{background-color:${DARK.panel} !important}
.ml-ink,.ml-ink p,.ml-ink h1,.ml-ink td,.ml-ink div{color:${DARK.ink} !important}
.ml-soft,.ml-soft a{color:${DARK.soft} !important}
.ml-muted,.ml-muted a,td.ml-muted{color:${DARK.muted} !important}
.ml-rule{border-color:${DARK.rule} !important}
.ml-accent{color:${c.dark_link} !important}
.ml-avatar{background-color:#2c313c !important;color:#c9d6ee !important}
.ml-choice{border-color:#5a5a60 !important}
.ml-said{background-color:${DARK.said} !important}
.ml-mark{border-color:#4a4a50 !important}
.ml-photo{background-color:${DARK.said} !important}
.ml-logo{background-color:#ffffff !important;padding:6px 10px !important}
.ml-button-fades{background-color:${DARK.ink} !important}
.ml-button-fades a{color:${DARK.page} !important}
.ml-play-fades{background-color:${DARK.ink} !important}
.ml-play-fades .ml-play-mark{border-left-color:${DARK.page} !important}
.ml-play-fades .ml-tile-word{color:${DARK.page} !important}
}
[data-ogsc] .ml-page{background-color:${DARK.page} !important}
[data-ogsc] .ml-panel{background-color:${DARK.panel} !important}
[data-ogsc] .ml-card{background-color:${DARK.card} !important}
[data-ogsc] .ml-said{background-color:${DARK.said} !important}
[data-ogsc] .ml-ink,[data-ogsc] .ml-ink p,[data-ogsc] .ml-ink h1,[data-ogsc] .ml-ink td{color:${DARK.ink} !important}
[data-ogsc] .ml-soft{color:${DARK.soft} !important}
[data-ogsc] .ml-muted,[data-ogsc] .ml-muted a{color:${DARK.muted} !important}
[data-ogsc] .ml-logo{background-color:#ffffff !important;padding:6px 10px !important}
</style>
<!--[if mso]><style>body,table,td,div,p,a,h1{font-family:'Segoe UI',Arial,sans-serif !important}</style><![endif]-->"#;

const PAGE_HTML: &str = r#"<!doctype html>
<html lang="${lang}" dir="${direction}" xmlns:o="urn:schemas-microsoft-com:office:office">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<meta http-equiv="X-UA-Compatible" content="IE=edge">
<meta name="x-apple-disable-message-reformatting">
<meta name="format-detection" content="telephone=no,date=no,address=no,email=no">
<meta name="color-scheme" content="light dark">
<meta name="supported-color-schemes" content="light dark">
<title>${subject}</title>
<!--[if mso]><noscript><xml><o:OfficeDocumentSettings><o:PixelsPerInch>96</o:PixelsPerInch></o:OfficeDocumentSettings></xml></noscript><![endif]-->
${style}
</head>
<body class="ml-page" style="margin:0;padding:0;background-color:${PAGE}">
${preheader}
<table role="presentation" width="100%" cellpadding="0" cellspacing="0" border="0" class="ml-page" bgcolor="${PAGE}" style="background-color:${PAGE}">
<tr><td align="center" class="ml-outer" style="padding:40px 16px 48px">
<!--[if mso]><table role="presentation" width="${WIDTH}" align="center" cellpadding="0" cellspacing="0" border="0"><tr><td><![endif]-->
<table role="presentation" width="100%" cellpadding="0" cellspacing="0" border="0" style="max-width:${WIDTH}px;margin:0 auto">
<tr><td class="ml-panel" bgcolor="${PANEL}" style="background-color:${PANEL};border:1px solid ${EDGE};border-radius:16px;padding:40px;text-align:${start}">
${header}
<table role="presentation" width="100%" cellpadding="0" cellspacing="0" border="0">
${body}
</table>
</td></tr>
${footer}</table>
<!--[if mso]></td></tr></table><![endif]-->
</td></tr>
</table>
</body>
</html>"#;

pub const EMAIL_ACTION_MARK: &str = "<!--email-action-->";
pub const EMAIL_ACTION_END: &str = "<!--/email-action-->";

pub fn email_action_html(label: &str, url: &str) -> String {
    let inner = safe_url(url, WEB_SCHEMES).map_or_else(String::new, |href| format!(r#"<p><a href="{}">{}</a></p>"#, escape_html(&href), escape_html(label)));
    format!("{EMAIL_ACTION_MARK}{inner}{EMAIL_ACTION_END}")
}

pub fn email_blocks_html(language: &str, blocks: &[EmailBlock]) -> String {
    let c = look_of(None, language);
    let mut out: Vec<String> = Vec::new();
    let mut prev: Option<&EmailBlock> = None;
    for block in blocks {
        let html = block_html(block, &c, false);
        if html.is_empty() {
            continue;
        }
        let top = if prev.is_none() { 0 } else { gap(prev, block) };
        out.push(format!(r#"<div style="padding:{top}px 0 0">{html}</div>"#));
        prev = Some(block);
    }
    out.join("\n")
}

pub fn email_blocks_text(language: &str, blocks: &[EmailBlock]) -> String {
    blocks.iter().map(|b| block_text(language, b)).filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n\n")
}

pub fn layout_email(email: &LayoutEmail) -> LaidOutEmail {
    let lang = email.lang.as_deref().filter(|l| LANG.is_match(l)).unwrap_or("en");
    let c = look_of(email.brand.colour.as_deref(), lang);
    let language = language_of(Some(lang));
    let subject = js::trim(&BREAKS.replace_all(&email.subject, " ")).to_owned();
    let mut body = String::new();
    let mut prev: Option<&EmailBlock> = None;
    for block in &email.body {
        let html = block_html(block, &c, false);
        if html.is_empty() {
            continue;
        }
        body.push_str(&format!("<tr><td style=\"padding:{}px 0 0\">{html}</td></tr>\n", gap(prev, block)));
        prev = Some(block);
    }
    let first_words = email
        .body
        .iter()
        .filter(|b| matches!(b, EmailBlock::Text { .. } | EmailBlock::Html { .. } | EmailBlock::Note { .. }))
        .flat_map(|b| paragraphs_of(&block_text(language, b)))
        .map(|p| SPACES.split(&p).filter(|w| !w.contains("://")).collect::<Vec<_>>().join(" "))
        .find(|t| !js::trim(t).is_empty())
        .unwrap_or_default();
    let preheader_source = email.preheader.clone().unwrap_or(first_words);
    let preheader = js::slice(js::trim(&SPACES.replace_all(&preheader_source, " ")), 0, Some(140));
    let style = fill(STYLE, &[("c.link", &c.link), ("c.dark_link", &c.dark_link)]);
    let footer_shown = footer_html(&email.footer);
    let footer_row = if footer_shown.is_empty() {
        String::new()
    } else {
        fill(
            "<tr><td class=\"ml-muted ml-foot\" style=\"padding:20px 40px 0;font-family:${FONT};font-size:12px;line-height:18px;color:${MUTED};text-align:${start}\">${footer}</td></tr>\n",
            &[("footer", &footer_shown), ("start", c.start)],
        )
    };
    let preheader_shown = if preheader.is_empty() { String::new() } else { preheader_html(&preheader) };
    let html = fill(
        PAGE_HTML,
        &[
            ("lang", &escape_html(lang)),
            ("direction", direction(lang)),
            ("start", c.start),
            ("subject", &escape_html(&subject)),
            ("style", &style),
            ("preheader", &preheader_shown),
            ("header", &header_html(&email.brand, &c)),
            ("body", &body),
            ("footer", &footer_row),
        ],
    );
    let html = figures_kept(right_to_left(lang), html);
    let words = match &email.text {
        None => email_blocks_text(language, &email.body),
        Some(t) => js::trim(t).to_owned(),
    };
    let footer = footer_text(&email.footer);
    let footer = if footer.is_empty() { footer } else { format!("--\n{footer}") };
    let text = [words, footer].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n\n");
    LaidOutEmail { subject, text, html }
}

pub fn system_email_input() -> Schema {
    z::object([
        (
            "action",
            z::object([("label", z::string().trim().min(1).max(SYSTEM_EMAIL_ACTION_LABEL_MAX)), ("url", z::url().max(SYSTEM_EMAIL_ACTION_URL_MAX)), ("quiet", z::boolean().optional())]).optional(),
        ),
        ("lang", z::string().regex(SYSTEM_EMAIL_LANG_SOURCE, None).optional()),
        ("heading", z::string().trim().min(1).max(200).optional()),
        ("card", z::array(z::any()).max(120).optional()),
    ])
}
