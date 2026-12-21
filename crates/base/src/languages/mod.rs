// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::OnceLock;

use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;

mod data;

fn lookup<T: Copy>(table: &[(&str, T)], key: &str) -> Option<T> {
    table.binary_search_by_key(&key, |&(name, _)| name).ok().map(|i| table[i].1)
}

struct Dictionary {
    packed: &'static str,
    names: OnceLock<Names>,
}

impl Dictionary {
    const fn new(packed: &'static str) -> Self {
        Self { packed, names: OnceLock::new() }
    }

    fn names(&self) -> &Names {
        self.names.get_or_init(|| {
            let packed = STANDARD.decode(self.packed).expect("language data");
            let bytes = crate::front::compression::brotli_decompress(&packed, 128 * 1024).expect("language table");
            serde_json::from_slice(&bytes).expect("language names")
        })
    }
}

#[derive(Deserialize)]
struct Names {
    open: String,
    join: String,
    close: String,
    labels: Vec<String>,
}

impl Names {
    fn label(&self, key: &str) -> Option<&str> {
        let name = &self.labels[data::KEYS.binary_search(&key).ok()?];
        (!name.is_empty()).then_some(name)
    }
}

struct Language {
    language: String,
    script: Option<String>,
    region: Option<String>,
    variants: Vec<String>,
}

fn letters(s: &str) -> bool {
    s.bytes().all(|c| c.is_ascii_alphabetic())
}

fn script_name(s: &str) -> String {
    let mut name = s.to_ascii_lowercase();
    name[..1].make_ascii_uppercase();
    if name == "Qaai" { "Zinh".to_owned() } else { name }
}

impl Language {
    fn parse(code: &str, locale: bool) -> Option<Self> {
        let lower = code.to_ascii_lowercase();
        let mut parts = lower.split('-').peekable();
        let raw = parts.next()?;
        if !matches!(raw.len(), 2 | 3 | 5..=8) || !letters(raw) {
            return None;
        }
        let canonical = if locale && code == "bh" { raw } else { lookup(data::LANGUAGE_ALIASES, raw).unwrap_or(raw) };
        let mut alias = canonical.split('-');
        let mut language = alias.next()?.to_owned();
        let extra = alias.next();
        let mut script = parts
            .next_if(|s| s.len() == 4 && letters(s))
            .map(script_name)
            .or_else(|| extra.filter(|s| s.len() == 4).map(str::to_owned));
        let mut region = parts
            .next_if(|s| crate::shared::regions::is_region_code(s))
            .map(|s| {
                let region = s.to_ascii_uppercase();
                lookup(data::REGION_ALIASES, &region).map_or_else(
                    || region.clone(),
                    |default| lookup(data::REGION_ALIASES, &format!("{language}-{region}")).unwrap_or(default).to_owned(),
                )
            })
            .or_else(|| extra.filter(|s| s.len() != 4).map(str::to_owned));
        if language == "sgn" {
            if let Some(alias) = region.as_ref().and_then(|r| lookup(data::SIGN_LANGUAGES, r)) {
                language = alias.to_owned();
                region = None;
            }
        }
        let mut variants = Vec::new();
        while let Some(part) = parts.next() {
            if part.len() == 1 && part.as_bytes()[0].is_ascii_alphanumeric() {
                if locale {
                    if parts.peek().is_none() || parts.any(|s| s.is_empty() || s.len() > 8 || !s.bytes().all(|c| c.is_ascii_alphanumeric())) {
                        return None;
                    }
                    break;
                }
                if part == "u" && parts.eq(["va", "posix"]) {
                    variants.push("POSIX".to_owned());
                    break;
                }
                return None;
            }
            if !(matches!(part.len(), 5..=8) || (part.len() == 4 && part.as_bytes()[0].is_ascii_digit())) || !part.bytes().all(|c| c.is_ascii_alphanumeric()) {
                return None;
            }
            variants.push(part.to_ascii_uppercase());
        }
        if script.is_none() && region.is_none() {
            if let Some(first) = variants.first().filter(|v| v.len() > 4 && letters(&v[..4]) && v.as_bytes()[4].is_ascii_digit()) {
                script = Some(script_name(&first[..4]));
                variants.clear();
            }
        }
        variants.sort_unstable();
        if variants.windows(2).any(|w| w[0] == w[1]) {
            return None;
        }
        let heploc = variants.iter().any(|v| v == "HEPLOC");
        variants.retain_mut(|v| {
            let replacement = match (language.as_str(), v.as_str()) {
                ("hy", "AREVMDA") => "hyw",
                ("aa", "SAAHO") => "ssy",
                ("no", "BOKMAL") => "nb",
                ("no", "NYNORSK") => "nn",
                ("zh", "HAKKA") => "hak",
                ("zh", "XIANG") => "hsn",
                (_, "AREVMDA" | "AREVELA" | "SAAHO" | "BOKMAL" | "NYNORSK" | "GUOYU" | "HAKKA" | "XIANG") => return false,
                (_, "HEPBURN") if heploc => return false,
                (_, "HEPLOC") => {
                    *v = "ALALC97".into();
                    return true;
                }
                (_, "POLYTONI") => {
                    *v = "POLYTON".into();
                    return true;
                }
                _ => return true,
            };
            language = replacement.into();
            false
        });
        Some(Self {
            language,
            script,
            region,
            variants,
        })
    }

    fn tag(&self) -> String {
        let mut tag = self.language.clone();
        for value in self.script.iter().chain(self.region.iter()) {
            tag.push('-');
            tag.push_str(value);
        }
        tag
    }

    fn names(&self) -> &'static Names {
        let tag = self.tag();
        let mut key = tag.as_str();
        let index = loop {
            if let Some(i) = lookup(data::LOCALES, key) {
                break i;
            }
            let Some((prefix, _)) = key.rsplit_once('-') else {
                break lookup(data::LOCALES, "en").expect("English names");
            };
            key = prefix;
        };
        data::DICTIONARIES[index].names()
    }
}

pub fn language_name(locale: &str, code: &str, fallback: &str) -> Option<String> {
    let use_code = match fallback {
        "code" => true,
        "none" => false,
        _ => return None,
    };
    let names = Language::parse(locale, true)?.names();
    let code = Language::parse(code, false)?;
    let mut details = Vec::new();
    let dialect = names.label(&code.tag());
    let name = match dialect {
        Some(label) => label,
        None => {
            for part in code.script.iter().chain(code.region.iter()) {
                details.push(names.label(part).or_else(|| use_code.then_some(part.as_str()))?);
            }
            names
                .label(&code.language)
                .or_else(|| use_code.then_some(if code.language == "und" { "root" } else { &code.language }))?
        }
    };
    let variant = code.variants.join("_");
    if !variant.is_empty() {
        details.push(names.label(&variant).or_else(|| use_code.then_some(variant.as_str()))?);
    }
    if details.is_empty() {
        return Some(name.to_owned());
    }
    Some(format!("{name}{}{}{}", names.open, details.join(&names.join), names.close))
}
