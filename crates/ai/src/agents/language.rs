// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::path::PathBuf;
use std::sync::OnceLock;

use madops_base::shared::native::LanguageModel;
use serde::Deserialize;

use crate::refusals::js_slice;
use crate::shapes::js_trim;

const PACKED: &str = "packages/modules/ai/dist/language.bin";

#[derive(Deserialize)]
struct Meta {
    languages: Vec<String>,
    averages: Vec<f64>,
    length: u32,
    separator: String,
}

struct Detector {
    model: LanguageModel,
    languages: Vec<String>,
    separators: fancy_regex::Regex,
}

fn packed_file() -> Option<PathBuf> {
    let mut starts: Vec<PathBuf> = Vec::new();
    if let Ok(dir) = std::env::current_dir() {
        starts.push(dir);
    }
    if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from)) {
        starts.push(dir);
    }
    starts.into_iter().find_map(|start| start.ancestors().map(|dir| dir.join(PACKED)).find(|path| path.is_file()))
}

fn load() -> Option<Detector> {
    let source = std::fs::read(packed_file()?).ok()?;
    let split = source.iter().position(|b| *b == b'\n')?;
    let meta: Meta = serde_json::from_slice(&source[..split]).ok()?;
    let model = LanguageModel::new(&source[split + 1..], meta.length, meta.averages).ok()?;
    let separators = fancy_regex::Regex::new(&meta.separator).ok()?;
    Some(Detector { model, languages: meta.languages, separators })
}

static DETECTOR: OnceLock<Option<Detector>> = OnceLock::new();

pub async fn language_of(text: &str) -> Option<String> {
    let detector = DETECTOR.get_or_init(load).as_ref()?;
    let cut = js_slice(text, 1000);
    let spaced = detector.separators.replace_all(&cut, " ");
    let plain = madops_base::shared::js::to_lower(js_trim(&spaced));
    let id = detector.model.detect(&plain)?;
    detector.languages.get(id as usize).cloned()
}
