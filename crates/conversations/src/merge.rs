// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::record::{MergeSpot, contact_merge_text, fill_merge_fields, merge_fields_in};
use madops_base::shared::escape_html;
use regex::{Captures, Regex};
use serde_json::{Map, Value};

pub type Custom<'a> = &'a dyn Fn(&str, &MergeSpot) -> Option<String>;

pub fn no_custom(_field: &str, _spot: &MergeSpot) -> Option<String> {
    None
}

pub fn merge_fields_of(body: &str) -> Vec<String> {
    merge_fields_in(body)
}

fn contact_text(
    contact: &Value,
    field: &str,
    spot: &MergeSpot,
    country: Option<&str>,
) -> Option<String> {
    contact_merge_text(Some(contact), field, Some(spot), country).flatten()
}

pub fn render(body: &str, contact: &Value, custom: Custom<'_>, country: Option<&str>) -> String {
    fill_merge_fields(
        body,
        &|field, spot| custom(field, spot).or_else(|| contact_text(contact, field, spot, country)),
        MergeSpot::default(),
    )
}

pub fn render_html(
    html: &str,
    contact: &Value,
    custom: Custom<'_>,
    country: Option<&str>,
) -> String {
    fill_merge_fields(
        html,
        &|field, spot| {
            custom(field, spot)
                .or_else(|| contact_text(contact, field, spot, country))
                .map(|v| escape_html(&v))
        },
        MergeSpot::default(),
    )
}

pub fn render_sample(text: &str) -> String {
    fill_merge_fields(text, &|_, _| None, MergeSpot::default())
}

static TEMPLATE_VARIABLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{\{\s*([A-Za-z0-9_]+)\s*\}\}").expect("pattern"));

pub fn fill_template(body: &str, variables: &Map<String, Value>) -> String {
    TEMPLATE_VARIABLE
        .replace_all(body, |c: &Captures<'_>| match variables.get(&c[1]) {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Null) | None => c[0].to_owned(),
            Some(other) => crate::util::str_of(other),
        })
        .into_owned()
}
