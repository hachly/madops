// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use super::{close, escape};

const RAW: &[&str] = &["script", "style", "textarea", "xmp", "title", "noembed", "noframes", "plaintext", "iframe"];

fn space(c: u8) -> bool {
    matches!(c, b'\t' | b'\n' | b'\r' | b' ' | 12)
}

fn boundary(c: u8) -> bool {
    space(c) || matches!(c, b'/' | b'>')
}

fn tag_end(input: &str) -> Option<(usize, bool)> {
    let bytes = input.as_bytes();
    let mut pos = 0;
    let mut slash = false;
    while let Some(&c) = bytes.get(pos) {
        if c == b'>' {
            return Some((pos + 1, slash));
        }
        pos += 1;
        if space(c) {
            continue;
        }
        slash = c == b'/';
        if slash {
            continue;
        }
        while bytes.get(pos).is_some_and(|&b| !boundary(b) && b != b'=') {
            pos += 1;
        }
        while bytes.get(pos).is_some_and(|&b| space(b)) {
            pos += 1;
        }
        if bytes.get(pos) != Some(&b'=') {
            continue;
        }
        pos += 1;
        while bytes.get(pos).is_some_and(|&b| space(b)) {
            pos += 1;
        }
        if let Some(&quote @ (b'\'' | b'"')) = bytes.get(pos) {
            pos += 1;
            pos += bytes[pos..].iter().position(|&b| b == quote)? + 1;
        } else {
            while bytes.get(pos).is_some_and(|&b| b != b'>' && !space(b)) {
                pos += 1;
            }
        }
    }
    None
}

fn raw_end(text: &str, tag: &str) -> usize {
    if tag != "plaintext" {
        for (at, _) in text.match_indices("</") {
            let bytes = &text.as_bytes()[at + 2..];
            if bytes.get(tag.len()).is_some_and(|b| boundary(*b)) && bytes[..tag.len()].eq_ignore_ascii_case(tag.as_bytes()) {
                return at;
            }
        }
    }
    text.len()
}

fn comment_end(text: &str) -> usize {
    if text.starts_with('>') {
        return 1;
    }
    if text.starts_with("->") {
        return 2;
    }
    for (i, _) in text.match_indices('>') {
        if text[..i].ends_with("--") || text[..i].ends_with("--!") {
            return i + 1;
        }
    }
    text.len()
}

fn heading(tag: &str) -> bool {
    matches!(tag, "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
}

fn void(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "basefont"
            | "br"
            | "col"
            | "command"
            | "embed"
            | "frame"
            | "hr"
            | "img"
            | "input"
            | "isindex"
            | "keygen"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Context {
    Html,
    Svg,
    Math,
}

fn context(tag: &str, parent: Context) -> Context {
    match tag {
        "math" => Context::Math,
        "svg" => Context::Svg,
        "foreignobject" if parent != Context::Svg => parent,
        "mi" | "mo" | "mn" | "ms" | "mtext" | "annotation-xml" | "foreignobject" | "desc" | "title" => Context::Html,
        _ => parent,
    }
}

fn alias(tag: &str) -> String {
    if matches!(tag, "svg" | "math") || tag.starts_with("x-") { format!("x-{tag}") } else { tag.to_owned() }
}

fn after_close<'a>(out: &mut String, text: &'a str) -> &'a str {
    if let Some((_, rest)) = text.split_once('>') {
        return rest;
    }
    if let Some(c) = text.chars().next_back() {
        let last = if c.len_utf16() == 1 { c } else { char::REPLACEMENT_CHARACTER };
        escape(out, last.encode_utf8(&mut [0; 4]), false);
    }
    ""
}

pub(super) fn normalize(mut html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut open: Vec<(String, Context)> = Vec::new();
    let mut form = None;
    while let Some(at) = html.find('<') {
        out.push_str(&html[..at]);
        html = &html[at + 1..];
        let parent_context = open.last().map_or(Context::Html, |tag| tag.1);
        let foreign = parent_context != Context::Html;
        if let Some(comment) = html.strip_prefix("!--") {
            html = &comment[comment_end(comment)..];
            out.push_str("<!---->");
            continue;
        }
        if let Some(cdata) = html.strip_prefix("![CDATA[") {
            let Some((text, after)) = cdata.split_once("]]>") else { return out };
            if foreign && open.last().is_some_and(|(name, _)| name == "iframe") {
                out.push_str("<x-iframe>");
                escape(&mut out, text, false);
                out.push_str("</x-iframe>");
            } else if foreign {
                escape(&mut out, text, false);
            } else {
                out.push_str("<!---->");
            }
            html = after;
            continue;
        }
        let closing = html.starts_with('/');
        let name = if closing { &html[1..] } else { html };
        if !name.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) {
            if html.starts_with(['!', '?']) || (closing && !name.is_empty()) {
                html = html.split_once('>').map_or("", |(_, rest)| rest);
                out.push_str("<!---->");
            } else {
                out.push_str("&lt;");
            }
            continue;
        }
        let Some(i) = name.bytes().position(boundary) else {
            if !closing && !foreign && RAW.iter().any(|raw| raw.starts_with(&name.to_ascii_lowercase())) {
                out.push_str(name);
            }
            return out;
        };
        let mut tag = name[..i].to_ascii_lowercase();
        if tag == "image" && !foreign {
            tag = "img".to_owned();
        }
        html = &name[i..];
        if closing {
            if let Some(pos) = open.iter().rposition(|(t, _)| *t == tag) {
                open.truncate(pos);
                if form.is_some_and(|i| i >= pos) {
                    form = None;
                }
            }
            close(&mut out, &alias(&tag));
            html = after_close(&mut out, html);
            continue;
        }
        if heading(&tag) {
            while open.last().is_some_and(|(t, _)| t == "p") {
                open.pop();
            }
        }
        if let Some((parent, _)) = open.last()
            && ((heading(parent) && heading(&tag)) || (parent == "a" && tag == "a"))
        {
            close(&mut out, parent);
            open.pop();
        }
        let Some((end, slash)) = tag_end(html) else {
            out.push('<');
            out.push_str(name);
            return out;
        };
        let attrs = &html[..end];
        html = &html[end..];
        if tag == "form" && form.is_some() {
            out.push_str("<!---->");
            continue;
        }
        if !foreign && RAW.contains(&tag.as_str()) {
            let end = raw_end(html, &tag);
            let raw = &html[..end];
            let wrapper = if tag == "iframe" { "x-iframe" } else { &tag };
            out.push('<');
            out.push_str(wrapper);
            out.push('>');
            match tag.as_str() {
                "script" | "style" | "textarea" | "xmp" => {}
                "title" => out.push_str(raw),
                _ => escape(&mut out, raw, false),
            }
            close(&mut out, wrapper);
            html = after_close(&mut out, &html[end..]);
            continue;
        }
        let name = alias(&tag);
        out.push('<');
        out.push_str(&name);
        if foreign && RAW.contains(&tag.as_str()) {
            out.push_str("/>");
        } else {
            out.push_str(attrs);
        }
        if void(&tag) {
            continue;
        }
        let nested = context(&tag, parent_context);
        if slash && nested != Context::Html {
            close(&mut out, &name);
            continue;
        }
        if tag == "form" {
            form = Some(open.len());
        }
        open.push((tag, nested));
    }
    out.push_str(html);
    out
}
