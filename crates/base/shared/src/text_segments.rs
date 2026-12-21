// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use serde::{Deserialize, Serialize};

use crate::js;
use crate::phone::phone_possible_countries;
use crate::phone_parse::parse;

const GSM_BASIC: &str = "@£$¥èéùìòÇ\nØø\rÅåΔ_ΦΓΛΩΠΨΣΘΞÆæßÉ !\"#¤%&'()*+,-./0123456789:;<=>?¡ABCDEFGHIJKLMNOPQRSTUVWXYZÄÖÑÜ§¿abcdefghijklmnopqrstuvwxyzäöñüà";
const GSM_EXTENSION: &str = "^{}\\[~]|€\u{0C}";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextEncoding {
    #[serde(rename = "gsm-7")]
    Gsm7,
    #[serde(rename = "ucs-2")]
    Ucs2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextSegments {
    pub segments: usize,
    pub encoding: TextEncoding,
}

fn toll_free(from: &str) -> bool {
    let Some(rest) = from.strip_prefix("+18") else { return false };
    rest.len() == 9 && ["00", "33", "44", "55", "66", "77", "88"].contains(&&rest[..2]) && rest[2..].bytes().all(|b| b.is_ascii_digit())
}

pub fn text_segments(body: &str, from: Option<&str>) -> TextSegments {
    if body.is_empty() {
        return TextSegments { segments: 0, encoding: TextEncoding::Gsm7 };
    }
    let gsm = body.chars().all(|c| GSM_BASIC.contains(c) || GSM_EXTENSION.contains(c));
    let encoding = if gsm { TextEncoding::Gsm7 } else { TextEncoding::Ucs2 };
    let units: Vec<usize> = body.chars().map(|c| if gsm { if GSM_EXTENSION.contains(c) { 2 } else { 1 } } else { c.len_utf16() }).collect();
    let total: usize = units.iter().sum();
    let (single, part, toll_free_part) = if gsm { (160, 153, 152) } else { (70, 67, 66) };
    let part = if from.is_some_and(toll_free) { toll_free_part } else { part };
    if total <= single {
        return TextSegments { segments: 1, encoding };
    }
    let mut segments = 1;
    let mut used = 0;
    for u in units {
        if used + u > part {
            segments += 1;
            used = 0;
        }
        used += u;
    }
    TextSegments { segments, encoding }
}

pub const TEXT_ITEM: &str = "sms.out";
pub const MMS_ITEM: &str = "mms.out";

pub fn text_country_of(phone: &str) -> Option<String> {
    let parsed = parse(js::trim(phone), None)?;
    let country = match parsed.country {
        Some(c) => c,
        None => phone_possible_countries(phone).into_iter().next()?,
    };
    Some(match country.as_str() {
        "GG" | "JE" | "IM" => "GB".to_owned(),
        "AX" => "FI".to_owned(),
        _ => country,
    })
}

pub fn text_item(to: Option<&str>, base: &str) -> String {
    let Some(to) = to else { return base.to_owned() };
    match text_country_of(to) {
        Some(c) if c == "US" => base.to_owned(),
        country => format!("{base}.{}", country.as_deref().unwrap_or("ZZ").to_lowercase()),
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextCharge {
    pub item: String,
    pub units: usize,
}

pub fn text_charge(body: &str, to: Option<&str>, from: Option<&str>) -> TextCharge {
    TextCharge { item: text_item(to, TEXT_ITEM), units: text_segments(body, from).segments.max(1) }
}

pub fn with_footer(body: &str, footer: Option<&str>) -> String {
    match footer {
        None | Some("") => body.to_owned(),
        Some(f) => {
            if js::trim(body).is_empty() {
                f.to_owned()
            } else {
                format!("{body}\n\n{f}")
            }
        }
    }
}
