// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use regex::Regex;

use crate::words::{figures_in, only_left_to_right, right_to_left};

pub fn html_language(language: &str) -> String {
    format!("lang=\"{}\"{}", escape_html(language), if right_to_left(language) { " dir=\"rtl\"" } else { "" })
}

pub fn figures_kept(reversed: bool, html: String) -> String {
    static PIECES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?is)<!--.*?-->|<(?:style|script|title|textarea|select)\b.*?</(?:style|script|title|textarea|select)>|<[^>]*>|[^<]+").expect("html pieces pattern")
    });
    if !reversed {
        return html;
    }
    let mut out = String::with_capacity(html.len());
    for piece in PIECES.find_iter(&html).map(|piece| piece.as_str()) {
        if !piece.starts_with('<') && only_left_to_right(piece) {
            out.push_str(&format!("\u{200e}{piece}\u{200e}"));
            continue;
        }
        let mut from = 0;
        for figure in figures_in(if piece.starts_with('<') { "" } else { piece }) {
            out.push_str(&piece[from..figure.start]);
            out.push_str(&format!("<span dir=\"ltr\">{}</span>", &piece[figure.clone()]));
            from = figure.end;
        }
        out.push_str(&piece[from..]);
    }
    out
}

pub const FRAME_GROWS: &str = "addEventListener('message',function(e){var d=e.data;if(d&&d.type==='ps-height'&&d.height>0)document.querySelectorAll('iframe').forEach(function(f){if(f.contentWindow===e.source){f.style.minHeight='0';f.style.height=Math.ceil(d.height)+'px'}})})";

pub fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}
