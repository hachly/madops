// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::record::{contact_name_field, merge_spot_at};
use madops_base::seams::pages::Fill;
use madops_base::shared::{LINK_SCHEMES, MarkPart, MarkRun, MergeGrammar, WEB_SCHEMES, escape_html as esc, js, mark_link, mark_parts, replace_merge_fields, safe_url, without_merge_fields};
use regex::{Captures, Regex};

use crate::fill::spot;

static SCHEME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[\t\n\r ]*[A-Za-z][A-Za-z0-9+.\-]*:").unwrap());
static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x{E000}([0-9]+)\x{E001}").unwrap());
const SIGNS: [char; 3] = ['\u{e000}', '\u{e001}', '\u{e002}'];

pub(super) fn link(value: &str, merged: bool) -> Option<String> {
    safe_url(value, if merged { WEB_SCHEMES } else { LINK_SCHEMES }).filter(|s| !s.split_once(':').is_some_and(|(_, rest)| rest.is_empty()))
}

pub(super) fn merged(text: &str) -> bool {
    text.contains("{{") && !SCHEME.is_match(text)
}

struct Protected {
    text: String,
    values: Vec<String>,
}

impl Protected {
    fn new(written: &str, fill: &dyn Fill) -> Self {
        let mut values = Vec::new();
        let blank = |field: &str| fill.value(field, &spot(&Default::default())).is_none_or(|s| js::trim(&s).is_empty());
        let source = without_merge_fields(&written.replace(SIGNS, ""), |found| found.fallback.is_none() && contact_name_field(&found.field) && blank(&found.field), MergeGrammar::default());
        let text = replace_merge_fields(
            &source,
            |part| {
                let at = spot(&merge_spot_at(&source, part.index));
                if let Some(value) = fill.value(&part.field, &at).filter(|s| !js::trim(s).is_empty()) {
                    let i = values.len();
                    values.push(value.replace(SIGNS, ""));
                    format!("\u{e000}{i}\u{e001}")
                } else {
                    format!("\u{e002}{}", js::trim(part.fallback.as_deref().unwrap_or("")))
                }
            },
            MergeGrammar::default(),
        );
        Self { text, values }
    }

    fn restore(&self, text: &str) -> String {
        PLACEHOLDER.replace_all(text, |caps: &Captures<'_>| caps[1].parse::<usize>().ok().and_then(|i| self.values.get(i)).map_or("", String::as_str)).replace(SIGNS, "")
    }

    fn run(&self, run: &MarkRun) -> String {
        let mut html = if !run.text.is_empty() && run.text.bytes().all(|b| b == b' ') { "&nbsp;".repeat(run.text.len()) } else { esc(&self.restore(&run.text)) };
        if run.bold {
            html = format!("<strong>{html}</strong>");
        }
        if run.italic {
            html = format!("<em>{html}</em>");
        }
        if let Some(raw) = &run.href {
            let merged = raw.contains(['\u{e000}', '\u{e002}']) && !SCHEME.is_match(raw);
            if let Some(href) = link(&mark_link(&self.restore(raw)), merged) {
                html = format!(r#"<a href="{}" style="color:inherit;text-decoration:underline">{html}</a>"#, esc(&href));
            }
        }
        html
    }
}

pub(super) fn html(written: &str, fill: &dyn Fill) -> String {
    let protected = Protected::new(written, fill);
    let line = |runs: &Vec<MarkRun>| runs.iter().map(|run| protected.run(run)).collect::<String>();
    let mut out = String::new();
    for part in mark_parts(&protected.text) {
        let (tag, items) = match part {
            MarkPart::Lines { lines } => {
                out.push_str(&lines.iter().map(line).collect::<Vec<_>>().join("<br>"));
                continue;
            }
            MarkPart::Bullets { items } => ("ul", items),
            MarkPart::Numbers { items } => ("ol", items),
        };
        out.push_str(&format!(r#"<{tag} style="margin:0;padding-inline-start:24px">"#));
        for item in items {
            out.push_str(&format!("<li>{}</li>", line(&item)));
        }
        out.push_str(&format!("</{tag}>"));
    }
    out
}
