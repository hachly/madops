// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::shared::html_text::{HtmlElement, HtmlNode, parse_html, parse_xml};
use madops_base::shared::js;
use regex::Regex;
use serde_json::Value;

pub enum Event<'a> {
    Open(&'a HtmlElement),
    Text(&'a str),
    Close(&'a str),
}

fn heading(tag: &str) -> bool {
    matches!(tag, "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
}

fn space(ch: u8) -> bool {
    matches!(ch, b' ' | b'\r' | b'\n' | b'\t' | 12)
}

fn boundary(ch: u8) -> bool {
    space(ch) || matches!(ch, b'>' | b'/')
}

fn tag_end(bytes: &[u8], mut at: usize) -> Option<(usize, bool)> {
    let mut slash = false;
    while let Some(&ch) = bytes.get(at) {
        if ch == b'>' {
            return Some((at + 1, slash));
        }
        at += 1;
        if space(ch) {
            continue;
        }
        slash = ch == b'/';
        if ch == b'=' {
            while bytes.get(at).is_some_and(|&c| space(c)) {
                at += 1;
            }
            match *bytes.get(at)? {
                quote @ (b'"' | b'\'') => {
                    at += 1;
                    at += bytes[at..].iter().position(|&c| c == quote)? + 1;
                }
                _ => {
                    at += bytes[at..].iter().position(|&c| space(c) || c == b'>')?;
                }
            }
        }
    }
    None
}

fn raw_end(text: &str, tag: &str) -> usize {
    if tag != "plaintext" {
        for (at, _) in text.match_indices("</") {
            let end = at + 2 + tag.len();
            if text.as_bytes().get(end).is_some_and(|&ch| boundary(ch)) && text[at + 2..end].eq_ignore_ascii_case(tag) {
                return at;
            }
        }
    }
    text.len()
}

static COMMENT_END: LazyLock<Regex> = LazyLock::new(|| Regex::new("^(-?>)|--!?>").expect("end of HTML comment"));

fn markup(mut text: &str, xml: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut open: Vec<(&str, bool, bool)> = Vec::new();
    let mut form = None;
    while let Some(start) = text.find('<') {
        out.push_str(&text[..start]);
        text = &text[start..];
        if let Some(comment) = text.strip_prefix("<!--") {
            let Some(end) = COMMENT_END.find(comment) else { break };
            out.push_str("<!-- -->");
            text = &comment[end.end()..];
            continue;
        }
        let foreign = open.last().is_some_and(|(_, foreign, _)| *foreign);
        if let Some(cdata) = text.strip_prefix("<![CDATA[") {
            let (data, rest) = cdata.split_once("]]>").unwrap_or((cdata, ""));
            if xml || foreign {
                out.push_str(&data.replace('&', "&amp;").replace('<', "&lt;"));
            }
            text = rest;
            continue;
        }
        if text.starts_with("<!") || text.starts_with("<?") {
            let Some((_, rest)) = text.split_once('>') else { break };
            text = rest;
            continue;
        }
        let closing = text.starts_with("</");
        let from = if closing { 2 } else { 1 };
        if !text.as_bytes().get(from).is_some_and(u8::is_ascii_alphabetic) {
            out.push('<');
            text = &text[1..];
            continue;
        }
        let Some(length) = text.as_bytes()[from..].iter().position(|&c| boundary(c)) else { break };
        let at = from + length;
        let name = &text[from..at];
        let lower = js::to_lower(name);
        let tag = if !xml && !foreign && lower == "image" { "img" } else { &lower };
        if closing {
            let Some((_, rest)) = text[at..].split_once('>') else { break };
            text = rest;
            let mut escaped = !xml && tag.starts_with("x:");
            if let Some(pos) = open.iter().rposition(|(n, _, _)| n.eq_ignore_ascii_case(name)) {
                escaped = open[pos].2;
                open.truncate(pos);
                if form.is_some_and(|depth| depth >= pos) {
                    form = None;
                }
            }
            out.push_str("</");
            if escaped {
                out.push_str("x:");
            }
            out.push_str(tag);
            out.push('>');
            continue;
        }
        let Some((end, slash)) = tag_end(text.as_bytes(), at) else { break };
        let attrs = &text[at..end - 1];
        text = &text[end..];
        if xml {
            out.push('<');
            out.push_str(tag);
            out.push_str(attrs);
            out.push('>');
            continue;
        }
        if tag == "form" && form.is_some() {
            continue;
        }
        if matches!(tag, "select" | "input" | "output" | "button" | "datalist" | "textarea") {
            while open
                .last()
                .is_some_and(|(name, _, _)| matches!(name.to_ascii_lowercase().as_str(), "option" | "optgroup" | "select" | "button" | "datalist" | "textarea"))
            {
                open.pop();
            }
        }
        if let Some(&(previous, _, _)) = open.last()
            && ((tag == "a" && previous.eq_ignore_ascii_case("a")) || (heading(tag) && heading(&previous.to_ascii_lowercase())))
        {
            out.push_str("</");
            out.push_str(previous);
            out.push('>');
            open.pop();
        }
        let raw = !foreign && matches!(tag, "script" | "style" | "title" | "textarea" | "xmp" | "iframe" | "noembed" | "noframes" | "plaintext");
        let escaped = tag.starts_with("x:") || tag == "textarea" || (foreign && matches!(tag, "script" | "style" | "title" | "xmp"));
        out.push('<');
        if escaped {
            out.push_str("x:");
        }
        out.push_str(tag);
        out.push_str(if slash { attrs.trim_end().strip_suffix('/').unwrap_or(attrs) } else { attrs });
        out.push('>');
        let inside = match tag {
            "svg" | "math" => true,
            "mi" | "mo" | "mn" | "ms" | "mtext" | "annotation-xml" | "foreignobject" | "desc" | "title" => false,
            _ => foreign,
        };
        let void = [
            "area", "base", "basefont", "br", "col", "command", "embed", "frame", "hr", "img", "input", "isindex", "keygen", "link", "meta", "param", "source",
            "track", "wbr",
        ];
        if !void.contains(&tag) {
            if slash && inside {
                out.push_str(if escaped { "</x:" } else { "</" });
                out.push_str(tag);
                out.push('>');
            } else {
                if tag == "form" {
                    form = Some(open.len());
                }
                open.push((name, inside, escaped));
            }
        }
        if raw {
            let (content, rest) = text.split_at(raw_end(text, tag));
            match tag {
                "textarea" => out.push_str(&content.replace('<', "&lt;")),
                "iframe" | "noembed" | "noframes" | "plaintext" => out.push_str(&content.replace('&', "&amp;").replace('<', "&lt;")),
                _ => out.push_str(content),
            }
            text = rest;
        }
    }
    out.push_str(text);
    out
}

pub fn document(text: &str, xml: bool) -> Vec<HtmlNode> {
    let normalized = markup(text, xml);
    if xml {
        return parse_xml(&normalized);
    }
    let mut nodes = parse_html(&normalized);
    if normalized.contains("<x:") {
        let mut pending: Vec<_> = nodes.iter_mut().collect();
        while let Some(node) = pending.pop() {
            if let HtmlNode::Element(element) = node {
                if element.name.starts_with("x:") {
                    element.name.drain(..2);
                }
                pending.extend(element.children.iter_mut());
            }
        }
    }
    nodes
}

pub fn events(nodes: &[HtmlNode]) -> impl Iterator<Item = Event<'_>> {
    let mut levels = vec![(nodes.iter(), None)];
    std::iter::from_fn(move || {
        loop {
            match levels.last_mut()?.0.next() {
                Some(HtmlNode::Element(element)) => {
                    levels.push((element.children.iter(), Some(element.name.as_str())));
                    return Some(Event::Open(element));
                }
                Some(HtmlNode::Text(text)) => return Some(Event::Text(text)),
                Some(_) => continue,
                None => return levels.pop()?.1.map(Event::Close),
            }
        }
    })
}

pub fn escaped(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

pub(crate) fn trimmed(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => js::trim(s).to_owned(),
        _ => String::new(),
    }
}
