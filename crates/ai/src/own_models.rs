// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::models::{ListedModel, TEXT_LEVELS, model_name};

fn base_of(id: &str) -> &str {
    id.strip_prefix("ft:").and_then(|rest| rest.split(':').next()).unwrap_or(id)
}

fn openai_text(id: &str) -> bool {
    static TEXT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(gpt-|chat-latest$|codex-|o[0-9])").expect("pattern"));
    static OTHER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"audio|realtime|live|image|tts|transcribe|translate|search|embed|moderation|deep-research|computer-use|^gpt-oss|^gpt-3|^gpt-4(-|$)|^o1-(mini|preview)|^gpt-5\.[24]-pro").expect("pattern")
    });
    let base = base_of(id);
    TEXT.is_match(base) && !OTHER.is_match(base)
}

pub fn openai_levels(id: &str) -> &'static [&'static str] {
    static THINKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(gpt-([5-9]|[1-9][0-9])([.-]|$)|o[0-9]|codex-)").expect("pattern"));
    let base = base_of(id);
    if !THINKS.is_match(base) || base.contains("chat-latest") {
        &[]
    } else if base.starts_with("gpt-5-pro") {
        &TEXT_LEVELS[2..]
    } else if base.starts_with("gpt-") && base.contains("-pro") {
        &TEXT_LEVELS[1..]
    } else {
        &TEXT_LEVELS
    }
}

fn anthropic_levels(model: &Value) -> Vec<String> {
    let effort = &model["capabilities"]["effort"];
    TEXT_LEVELS.iter().filter(|level| effort["supported"] == true && effort[**level]["supported"] != false).map(|l| (*l).to_owned()).collect()
}

fn data_of(listed: &Value) -> &[Value] {
    listed["data"].as_array().map(Vec::as_slice).unwrap_or_default()
}

fn model_of(provider: &str, model: &Value) -> Option<(i64, ListedModel)> {
    let id = model["id"].as_str()?;
    Some(if provider == "anthropic" {
        let at = model["created_at"].as_str().and_then(madops_base::js::date_parse).unwrap_or(0);
        let name = model["display_name"].as_str().map_or_else(|| model_name(id), str::to_owned);
        (at, ListedModel { id: id.to_owned(), name, levels: anthropic_levels(model) })
    } else {
        let name = if id.starts_with("ft:") || id.starts_with('o') { id.to_owned() } else { model_name(id) };
        let levels = openai_levels(id).iter().map(|l| (*l).to_owned()).collect();
        (model["created"].as_i64().unwrap_or(0), ListedModel { id: id.to_owned(), name, levels })
    })
}

pub fn own_model(provider: &str, listed: &Value, id: &str) -> Option<ListedModel> {
    data_of(listed).iter().find(|m| m["id"] == id).and_then(|m| model_of(provider, m)).map(|(_, m)| m)
}

pub fn own_models(provider: &str, listed: &Value) -> Vec<ListedModel> {
    static DATED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"-[0-9]{4}-[0-9]{2}-[0-9]{2}$").expect("pattern"));
    let ids: BTreeSet<&str> = data_of(listed).iter().filter_map(|m| m["id"].as_str()).collect();
    let offered = |m: &&Value| {
        let id = m["id"].as_str().unwrap_or_default();
        if provider == "anthropic" { m["capabilities"]["structured_outputs"]["supported"] != false } else { openai_text(id) && !DATED.find(id).is_some_and(|date| ids.contains(&id[..date.start()])) }
    };
    let mut found: Vec<(i64, ListedModel)> = data_of(listed).iter().filter(offered).filter_map(|m| model_of(provider, m)).collect();
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
    found.into_iter().map(|(_, m)| m).collect()
}
