// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::path::PathBuf;
use std::sync::LazyLock;

use serde_json::{Value, json};

pub(crate) static ASSETS: LazyLock<PathBuf> = LazyLock::new(|| {
    let package = "packages/platform/pages/node_modules";
    for path in [std::env::current_dir(), std::env::current_exe()].into_iter().flatten() {
        for dir in path.ancestors() {
            let assets = dir.join(package);
            if assets.join("@fontsource").is_dir() {
                return assets;
            }
        }
    }
    PathBuf::from(package)
});

struct Face {
    name: String,
    file: PathBuf,
    ranges: Vec<(u32, u32)>,
}

fn ranges(spec: &str) -> Vec<(u32, u32)> {
    spec.split(',')
        .filter_map(|part| {
            let range = part.trim().trim_start_matches("U+");
            let (a, b) = range.split_once('-').unwrap_or((range, range));
            Some((u32::from_str_radix(a, 16).ok()?, u32::from_str_radix(b, 16).ok()?))
        })
        .collect()
}

fn subsets(prefix: &str, packages: &[(&str, &[&str])]) -> Vec<Face> {
    let mut out = Vec::new();
    for (package, take) in packages {
        let base = ASSETS.join("@fontsource").join(package);
        let css = std::fs::read_to_string(base.join("400.css")).unwrap_or_default();
        for face in css.split("@font-face").skip(1) {
            let Some(file) = face.split("url(./").skip(1).filter_map(|s| s.split_once(')')).map(|(p, _)| p).find(|p| p.ends_with(".woff")) else { continue };
            if !take.is_empty() && !take.iter().any(|key| file.ends_with(&format!("-{key}-400-normal.woff"))) {
                continue;
            }
            let Some((range, _)) = face.split_once("unicode-range:").and_then(|(_, s)| s.split_once(';')) else { continue };
            out.push(Face { name: format!("{prefix}{}", out.len()), file: base.join(file), ranges: ranges(range) });
        }
    }
    out
}

static FONTS: LazyLock<Vec<Face>> = LazyLock::new(|| {
    subsets(
        "F",
        &[
            ("noto-emoji", &[]),
            ("noto-sans", &["latin", "latin-ext", "cyrillic", "cyrillic-ext", "greek", "greek-ext", "vietnamese"]),
            ("noto-sans-arabic", &["arabic"]),
            ("noto-sans-hebrew", &["hebrew"]),
            ("noto-sans-georgian", &["georgian-georgian"]),
            ("noto-sans-armenian", &["armenian-armenian"]),
        ],
    )
});
static HAND: LazyLock<Vec<Face>> = LazyLock::new(|| subsets("Hand", &[("dancing-script", &["latin", "latin-ext", "vietnamese"])]));

pub(crate) fn file(name: &str) -> Option<PathBuf> {
    FONTS.iter().chain(HAND.iter()).find(|f| f.name == name).map(|f| f.file.clone())
}

fn coverage(fonts: &'static [Face]) -> Vec<(u32, u32, &'static str)> {
    let mut blocks = Vec::new();
    for face in fonts {
        for &(a, b) in &face.ranges {
            blocks.push((a, b, face.name.as_str()));
        }
    }
    blocks
}

static FALLBACK: LazyLock<Vec<Option<&str>>> = LazyLock::new(|| {
    let mut map = Vec::new();
    for (a, b, name) in coverage(&FONTS) {
        if b as usize >= map.len() {
            map.resize(b as usize + 1, None);
        }
        for slot in &mut map[a as usize..=b as usize] {
            slot.get_or_insert(name);
        }
    }
    map
});

pub(crate) fn fallback(c: char) -> Option<&'static str> {
    FALLBACK.get(c as usize).copied().flatten()
}

pub(crate) fn runs(text: &str, pick: impl Fn(char) -> Option<&'static str>) -> Vec<Value> {
    let mut result = Vec::new();
    let mut start = 0;
    let mut current: Option<&str> = None;
    let mut add = |part: &str, font: Option<&str>| {
        if !part.is_empty() {
            result.push(match font {
                Some(name) => json!({"text":part,"font":name}),
                None => json!({"text":part}),
            });
        }
    };
    for (i, ch) in text.char_indices() {
        let font = pick(ch);
        if font != current {
            add(&text[start..i], current);
            current = font;
            start = i;
        }
    }
    add(&text[start..], current);
    result
}

pub(crate) fn signature_runs(text: &str) -> Vec<Value> {
    runs(text, |ch| {
        HAND.iter().find(|face| face.ranges.iter().any(|&(a, b)| (a..=b).contains(&(ch as u32)))).map(|face| face.name.as_str()).or_else(|| fallback(ch))
    })
}

pub(crate) fn standard_runs(text: &str) -> Vec<Value> {
    runs(text, |ch| {
        if matches!(ch,' '..='~' | '\u{a0}'..='\u{ff}') || "€‚ƒ„…†‡ˆ‰Š‹ŒŽ‘’“”•–—˜™š›œžŸ".contains(ch) {
            None
        } else {
            fallback(ch)
        }
    })
}

pub(crate) fn standard_text(text: &str) -> Value {
    let parts = standard_runs(text);
    if parts.iter().all(|v| v.get("font").is_none()) { Value::String(text.into()) } else { Value::Array(parts) }
}

static DRAWN: LazyLock<Vec<(u32, u32)>> = LazyLock::new(|| {
    ranges(
        "9,a,20-7e,a0-17f,18f,192,1a0-1a1,1af-1b0,1f0,1fa-1ff,218-21b,237,259,2bc,2c6-2c7,2c9,2d8-2dd,2f3,300-301,303,309,30f,323,384-38a,38c,38e-3a1,3a3-3ce,3d1-3d2,3d6,400-486,488-513,1e00-1e01,1e3e-1e3f,1e80-1e85,1e9e,1ea0-1ef9,1f4d,2000-200b,2010-2011,2013-2015,2017-201e,2020-2022,2025-2027,2030,2032-2033,2039-203a,203c,2044,2070,2074-208e,20a3-20a4,20a6-20ac,20b1,20b9-20ba,20bc-20bd,20c1,2105,2113,2116,2122,2126,212e,215b-215e,2202,2206,220f,2211-2212,221a,221e,222b,2248,2260,2264-2265,25a0,25ca-25cb,25cf,fb01-fb04",
    )
});

pub(crate) fn drawn(c: char) -> bool {
    let n = c as u32;
    DRAWN.get(DRAWN.partition_point(|&(_, b)| b < n)).is_some_and(|&(a, _)| a <= n)
}
