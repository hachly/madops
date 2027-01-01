// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::LazyLock;

use madops_base::error::{Error, FieldProblem, ToolError};
use madops_base::z::{self, Schema};
use regex::Regex;
use serde_json::Value;

use crate::page_fields::text_of;

pub const AS_IT_IS: &str = "withPlaceholders";
const NAMED: usize = 6;

static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[[^\]\[\n]{2,60}\]").expect("a fixed pattern"));

pub fn placeholders_in(text: &str) -> impl Iterator<Item = &str> {
    PLACEHOLDER.find_iter(text).map(|found| found.as_str()).filter(|words| words.contains(char::is_alphabetic))
}

pub fn as_it_is() -> (&'static str, Schema) {
    (AS_IT_IS, z::boolean().optional().describe("Puts text still in [square brackets] online as it is. Only when the User has seen the places this tool named and asks for that."))
}

pub fn places_in<'a>(pages: impl IntoIterator<Item = (&'a str, &'a str)>) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut places = Vec::new();
    for (name, html) in pages {
        let text = text_of(html);
        let left: Vec<&str> = placeholders_in(&text).filter(|words| seen.insert((*words).to_owned())).collect();
        if !left.is_empty() {
            let more = if left.len() > NAMED { format!(" and {} more", left.len() - NAMED) } else { String::new() };
            places.push(format!("{name}: {}{more}.", left[..left.len().min(NAMED)].join(", ")));
        }
    }
    places
}

pub fn hold(input: &Value, places: &[String]) -> Result<(), Error> {
    if places.is_empty() || input[AS_IT_IS] == true {
        return Ok(());
    }
    let message = format!("Text in [square brackets] is still to be filled in. {}", places.join(" "));
    Err(ToolError::invalid(&message)
        .with_fields(vec![FieldProblem::new(AS_IT_IS, &message)])
        .with_next("Nothing went online. Fill each in with a fact you have, or take it out, then publish. withPlaceholders: true puts them online as they are: only when the User has seen this list and asks for that.")
        .into())
}
