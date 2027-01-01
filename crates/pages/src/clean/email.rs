// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::cell::{Cell, RefCell};

use lol_html::html_content::{Comment, ContentType, Element};
use lol_html::{RewriteStrSettings, doc_comments, element, rewrite_str, text};
use madops_base::shared::html_text::decoded;

const GONE: &[&str] = &[
    "script", "iframe", "frame", "frameset", "object", "embed", "applet", "portal", "noscript", "template", "base", "input", "select", "textarea", "xmp", "plaintext", "noembed", "noframes", "svg", "math",
];
const ADDRESSES: &[&str] = &["href", "src", "background", "poster", "data", "cite", "action", "formaction", "longdesc", "lowsrc", "dynsrc", "codebase"];
const LINKED: &[&str] = &["stylesheet", "preconnect", "dns-prefetch", "icon", "shortcut", "canonical"];
const ENDS: &[&str] = &["", ">", "\">", "'>", "-->", "</style>", "</title>", "</script>", "</noscript>", "</textarea>", "</iframe>", "</xmp>", "</noembed>", "</noframes>"];

type Depth = u8;

pub(crate) fn clean_email_html(html: &str) -> String {
    settled(html, 0).unwrap_or_else(|| super::clean_html(html))
}

fn settled(html: &str, depth: Depth) -> Option<String> {
    let mut html = closed(html, depth)?;
    for _ in 0..8 {
        let next = closed(&html, depth)?;
        if next == html {
            return Some(html);
        }
        html = next;
    }
    None
}

fn closed(html: &str, depth: Depth) -> Option<String> {
    let mark = (0..).map(|n| format!("end{n}")).find(|mark| !html.contains(mark.as_str()))?;
    ENDS.iter().find_map(|end| pass(&format!("{html}{end}<!--{mark}-->"), &mark, depth))
}

fn pass(html: &str, mark: &str, depth: Depth) -> Option<String> {
    let ended = Cell::new(false);
    let hidden = RefCell::new(String::new());
    let settings = RewriteStrSettings::new()
        .with_enable_esi_tags(false)
        .append_element_content_handler(element!("*", |el| {
            clean_element(el, depth);
            Ok(())
        }))
        .append_element_content_handler(text!("noscript", |chunk| {
            if depth == 1 {
                hidden.borrow_mut().push_str(chunk.as_str());
                if chunk.last_in_text_node() {
                    chunk.replace(&settled(&hidden.take(), 2).unwrap_or_default(), ContentType::Html);
                } else {
                    chunk.remove();
                }
            }
            Ok(())
        }))
        .append_document_content_handler(doc_comments!(|comment| {
            if comment.text() == mark {
                ended.set(true);
                comment.remove();
            } else {
                clean_comment(comment, depth);
            }
            Ok(())
        }));
    rewrite_str(html, settings).ok().filter(|_| ended.get())
}

fn clean_comment(comment: &mut Comment, depth: Depth) {
    let text = comment.text();
    if depth > 0 {
        if text.contains('<') {
            comment.remove();
        }
        return;
    }
    let Some((condition, rest)) = text.split_once('>').filter(|(condition, _)| condition.trim_start().to_ascii_lowercase().starts_with("[if")) else { return };
    if !rest.as_bytes().windows(2).any(|two| two[0] == b'<' && two[1].is_ascii_alphabetic()) {
        return;
    }
    let (inner, end) = rest.to_ascii_lowercase().rfind("<![endif]").map_or((rest, ""), |at| rest.split_at(at));
    let cleaned = settled(inner, 1);
    if cleaned.as_deref() != Some(inner) && !cleaned.is_some_and(|inner| comment.set_text(&format!("{condition}>{inner}{end}")).is_ok()) {
        comment.remove();
    }
}

fn clean_element(el: &mut Element, depth: Depth) {
    let name = el.tag_name();
    let tag = name.rsplit(':').next().unwrap_or_default();
    let said = |attribute: &str| decoded(&el.get_attribute(attribute).unwrap_or_default()).to_lowercase();
    if (GONE.contains(&tag) && !(tag == "noscript" && depth == 1))
        || (tag == "meta" && said("http-equiv").contains("refresh"))
        || (tag == "link" && !said("rel").split_whitespace().all(|rel| LINKED.contains(&rel)))
    {
        el.remove();
        return;
    }
    if tag == "form" {
        el.remove_and_keep_content();
        return;
    }
    let unsafe_ones: Vec<String> = el.attributes().iter().filter(|a| !allowed(&a.name(), &a.value())).map(|a| a.name()).collect();
    for attribute in &unsafe_ones {
        el.remove_attribute(attribute);
    }
}

fn allowed(name: &str, value: &str) -> bool {
    let name = name.rsplit(':').next().unwrap_or_default();
    if name.starts_with("on") {
        return false;
    }
    if !ADDRESSES.contains(&name) {
        return true;
    }
    let address: String = decoded(value).chars().filter(|c| *c > ' ' && !c.is_control()).collect::<String>().to_lowercase();
    match address.split_once(':') {
        Some(("javascript" | "vbscript" | "file", _)) => false,
        Some(("data", rest)) => name != "href" && rest.starts_with("image/"),
        _ => true,
    }
}
