// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod email;
mod fragment;
mod style;

pub(crate) use email::clean_email_html;
use madops_base::shared::LINK_SCHEMES;
use madops_base::shared::html_text::{HtmlElement, HtmlNode, parse_html};

const TAGS: &[&str] = &[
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
    "font",
    "center",
    "big",
];

fn attribute(tag: &str, name: &str, value: &str) -> bool {
    match name {
        "align" | "valign" | "bgcolor" | "role" | "border" | "cellpadding" | "cellspacing" => true,
        "face" => tag == "font",
        "alt" => tag == "img",
        _ if value.is_empty() => false,
        "class" | "style" | "width" | "height" | "color" | "dir" | "lang" | "title" | "colspan" | "rowspan" | "id" => true,
        "name" | "target" | "rel" => tag == "a",
        "href" => tag == "a" && allowed_url(value, LINK_SCHEMES),
        "src" => tag == "img" && allowed_url(value, &["http", "https", "data"]),
        "size" => tag == "font",
        _ => false,
    }
}

fn allowed_url(value: &str, schemes: &[&str]) -> bool {
    let mut url = String::new();
    let mut comment = None;
    for c in value.chars().filter(|c| *c > ' ') {
        url.push(c);
        if let Some(start) = comment {
            if url.len() >= start + 7 && url.ends_with("-->") {
                url.truncate(start);
                comment = None;
            }
        } else if url.ends_with("<!--") {
            comment = Some(url.len() - 4);
        }
    }
    if matches!(url.as_bytes(), [b'/' | b'\\', b'/' | b'\\', ..]) {
        return false;
    }
    let Some((scheme, _)) = url.split_once(':') else { return true };
    if !scheme.starts_with(|c: char| c.is_ascii_alphabetic()) || !scheme.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'-' | b'.')) {
        return true;
    }
    schemes.iter().any(|allowed| scheme.eq_ignore_ascii_case(allowed))
}

fn escape(out: &mut String, text: &str, quoted: bool) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if quoted => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
}

fn open(out: &mut String, tag: &str, element: &HtmlElement) {
    out.push('<');
    out.push_str(tag);
    for (name, raw) in &element.attribs {
        if !attribute(tag, name, raw) {
            continue;
        }
        let style;
        let value = if name == "style" {
            let Some(css) = style::filter(raw) else { continue };
            style = css;
            &style
        } else {
            raw
        };
        out.push(' ');
        out.push_str(name);
        if !value.is_empty() || name == "alt" {
            out.push_str("=\"");
            escape(out, value, true);
            out.push('"');
        }
    }
    out.push_str(if matches!(tag, "img" | "br" | "hr" | "col") { " />" } else { ">" });
}

fn close(out: &mut String, tag: &str) {
    out.push_str("</");
    out.push_str(tag);
    out.push('>');
}

pub(crate) fn clean_html(html: &str) -> String {
    clean(html, 0)
}

fn clean(html: &str, iframe_depth: u8) -> String {
    let dom = parse_html(&fragment::normalize(html));
    let mut out = String::with_capacity(html.len());
    let mut stack = vec![(dom.iter(), "")];
    while let Some((nodes, parent)) = stack.last_mut() {
        match nodes.next() {
            Some(HtmlNode::Text(words)) if *parent == "x-iframe" && iframe_depth < 8 => out.push_str(&clean(words, iframe_depth + 1)),
            Some(HtmlNode::Text(words)) => escape(&mut out, words, false),
            Some(HtmlNode::Element(element)) => {
                let tag = element.name.as_str();
                if matches!(tag, "script" | "style" | "textarea" | "option" | "xmp") {
                    continue;
                }
                if TAGS.contains(&tag) {
                    open(&mut out, tag, element);
                    if matches!(tag, "img" | "br" | "hr" | "col") {
                        continue;
                    }
                }
                stack.push((element.children.iter(), tag));
            }
            None => {
                if TAGS.contains(parent) {
                    close(&mut out, parent);
                }
                stack.pop();
            }
            _ => {}
        }
    }
    out
}
