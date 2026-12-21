// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::borrow::Cow;
use std::sync::LazyLock;

use madops_base::shared::html_text::{HtmlElement, HtmlNode, parse_html};
use madops_base::shared::js;
use regex::Regex;

const ALLOWED: &[&str] = &[
    "address",
    "article",
    "aside",
    "footer",
    "header",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "hgroup",
    "main",
    "nav",
    "section",
    "blockquote",
    "dd",
    "div",
    "dl",
    "dt",
    "figcaption",
    "figure",
    "hr",
    "li",
    "menu",
    "ol",
    "p",
    "pre",
    "ul",
    "a",
    "abbr",
    "b",
    "bdi",
    "bdo",
    "br",
    "cite",
    "code",
    "data",
    "dfn",
    "em",
    "i",
    "kbd",
    "mark",
    "q",
    "rb",
    "rp",
    "rt",
    "rtc",
    "ruby",
    "s",
    "samp",
    "small",
    "span",
    "strong",
    "sub",
    "sup",
    "time",
    "u",
    "var",
    "wbr",
    "caption",
    "col",
    "colgroup",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "tr",
    "img",
];

fn allowed_url(url: &str) -> bool {
    let mut cleaned = String::with_capacity(url.len());
    let mut comment = None;
    for c in url.chars().filter(|c| *c > ' ') {
        cleaned.push(c);
        if let Some(start) = comment {
            if cleaned.len() >= start + 7 && cleaned.ends_with("-->") {
                cleaned.truncate(start);
                comment = None;
            }
        } else if cleaned.ends_with("<!--") {
            comment = Some(cleaned.len() - 4);
        }
    }
    let Some((scheme, _)) = cleaned.split_once(':') else {
        return true;
    };
    if !scheme.starts_with(|c: char| c.is_ascii_alphabetic()) || !scheme.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'+'))
    {
        return true;
    }
    matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https" | "mailto" | "tel")
}

fn candidate(url: &str, descriptors: &str) -> Option<String> {
    static DENSITY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^-?(?:[0-9]+|[0-9]*\.[0-9]+)(?:[eE][+-]?[0-9]+)?$").unwrap());
    if !allowed_url(url) {
        return None;
    }
    let (mut width, mut height, mut density) = (0.0, 0.0, 0.0);
    for part in descriptors.split_ascii_whitespace() {
        let (digits, kind) = part.split_at_checked(part.len() - 1)?;
        let n = digits.parse::<f64>().ok()?;
        match kind {
            "w" | "h" if density == 0.0 && n > 0.0 && digits.bytes().all(|b| b.is_ascii_digit()) => {
                let field = if kind == "w" { &mut width } else { &mut height };
                if *field != 0.0 {
                    return None;
                }
                *field = n;
            }
            "x" if width == 0.0 && height == 0.0 && density == 0.0 && n >= 0.0 && DENSITY.is_match(digits) => density = n,
            _ => return None,
        }
    }
    let mut out = url.to_owned();
    for (n, unit) in [(width, 'w'), (height, 'h'), (density, 'x')] {
        if n > 0.0 {
            out.push(' ');
            out.push_str(&js::number_string(n));
            out.push(unit);
        }
    }
    Some(out)
}

fn srcset(mut input: &str) -> String {
    let mut candidates = Vec::new();
    loop {
        input = input.trim_start_matches(|c: char| c == ',' || c.is_ascii_whitespace());
        if input.is_empty() {
            break;
        }
        let end = input.find(|c: char| c.is_ascii_whitespace()).unwrap_or(input.len());
        let (url, rest) = input.split_at(end);
        input = rest;
        let mut descriptors = "";
        if !url.ends_with(',') {
            let mut parens = false;
            let end = rest
                .find(|c| {
                    match c {
                        '(' => parens = true,
                        ')' => parens = false,
                        _ => {}
                    }
                    c == ',' && !parens
                })
                .unwrap_or(rest.len());
            (descriptors, input) = rest.split_at(end);
        }
        if let Some(value) = candidate(url.trim_end_matches(','), descriptors) {
            candidates.push(value);
        }
    }
    candidates.join(", ")
}

fn escape(out: &mut String, text: &str, attribute: bool) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if attribute => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
}

fn attributes(out: &mut String, tag: &HtmlElement) {
    for (name, value) in &tag.attribs {
        let filtered;
        let value = match (tag.name.as_str(), name.as_str()) {
            ("img", "srcset") => {
                filtered = srcset(value);
                &filtered
            }
            ("a", "href") | ("img", "src") if allowed_url(value) => value,
            ("a", "name" | "target") | ("img", "alt" | "title" | "width" | "height" | "loading") => value,
            _ => continue,
        };
        if value.is_empty() && name != "alt" {
            continue;
        }
        out.push(' ');
        out.push_str(name);
        out.push_str("=\"");
        escape(out, value, true);
        out.push('"');
    }
}

fn raw_text(html: &str) -> Cow<'_, str> {
    static SPECIAL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i-u)<(?:plaintext|noembed|noframes|iframe|title|textarea|script|style|xmp)[\t\n\f\r />]|</[a-z][a-z0-9-]*/").unwrap()
    });
    if !SPECIAL.is_match(html) {
        return Cow::Borrowed(html);
    }
    static TAG: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?is)<!--.*?--!?>|<(/?)([a-z][a-z0-9-]*)(?:[ \t\n\r\f/](?:[^>"']|"[^"]*"|'[^']*')*)?>"#).unwrap());
    static END: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i-u)</(noembed|noframes|iframe|script|style|xmp|textarea|title)[\t\n\f\r />]").unwrap());
    let mut out = String::with_capacity(html.len());
    let mut at = 0;
    while let Some(tag) = TAG.captures_at(html, at) {
        let whole = tag.get(0).unwrap();
        out.push_str(&html[at..whole.start()]);
        at = whole.end();
        let Some(name) = tag.get(2) else {
            out.push_str(whole.as_str());
            continue;
        };
        let name = name.as_str().to_ascii_lowercase();
        if &tag[1] == "/" {
            out.push_str(&format!("</{name}>"));
            continue;
        }
        if name == "plaintext" {
            escape(&mut out, &html[at..], false);
            at = html.len();
            break;
        }
        let raw = matches!(name.as_str(), "noembed" | "noframes" | "iframe");
        if !raw && !matches!(name.as_str(), "script" | "style" | "textarea" | "xmp" | "title") {
            out.push_str(whole.as_str());
            continue;
        }
        let body = &html[at..];
        let end = END
            .captures_iter(body)
            .find(|c| c[1].eq_ignore_ascii_case(&name))
            .map_or(body.len(), |c| c.get(0).unwrap().start());
        out.push_str(&format!("<{name}>"));
        if raw {
            escape(&mut out, &body[..end], false);
        } else {
            out.push_str(&body[..end]);
        }
        at += end;
    }
    out.push_str(&html[at..]);
    Cow::Owned(out)
}

fn sanitize(html: &str, text_only: bool, depth: usize) -> String {
    let nodes = parse_html(&raw_text(html));
    let mut levels: Vec<(_, Option<&str>)> = vec![(nodes.iter(), None)];
    let mut out = String::with_capacity(html.len());
    while let Some((siblings, close)) = levels.last_mut() {
        let Some(node) = siblings.next() else {
            if let Some(name) = close {
                out.push_str("</");
                out.push_str(name);
                out.push('>');
            }
            levels.pop();
            continue;
        };
        match node {
            HtmlNode::Text(text) => {
                if text_only {
                    out.push_str(text);
                } else {
                    escape(&mut out, text, false);
                }
            }
            HtmlNode::Element(tag) => {
                let name = tag.name.as_str();
                if text_only && name == "br" {
                    out.push(' ');
                    continue;
                }
                if matches!(name, "script" | "style" | "textarea" | "option" | "xmp") {
                    continue;
                }
                if name == "iframe"
                    && depth < 8
                    && let [HtmlNode::Text(text)] = tag.children.as_slice()
                {
                    out.push_str(&sanitize(text, text_only, depth + 1));
                    continue;
                }
                let allowed = !text_only && ALLOWED.contains(&name);
                if allowed {
                    const HEADINGS: &[&str] = &["h1", "h2", "h3", "h4", "h5", "h6"];
                    if let Some(parent) = *close
                        && ((name == "a" && parent == "a") || (HEADINGS.contains(&name) && HEADINGS.contains(&parent)))
                    {
                        out.push_str(&format!("</{parent}>"));
                        *close = None;
                    }
                    out.push('<');
                    out.push_str(name);
                    attributes(&mut out, tag);
                    if matches!(name, "img" | "br" | "hr" | "col") {
                        out.push_str(" />");
                        continue;
                    }
                    out.push('>');
                }
                levels.push((tag.children.iter(), allowed.then_some(name)));
            }
            _ => {}
        }
    }
    out
}

pub fn clean_body(html: &str) -> String {
    sanitize(html, false, 0)
}

pub fn text_of(html: &str) -> String {
    static BREAK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i-u)</(p|div|h[1-6]|li)>").unwrap());
    let spaced = BREAK.replace_all(html, " $0");
    let text = sanitize(&spaced, true, 0);
    text.split(js::is_space).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ")
}
