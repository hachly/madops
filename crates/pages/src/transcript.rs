// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::seams::pages::{TRANSCRIPT_TEXT_LIMIT, TranscriptEntry, TranscriptJob, TranscriptSection};
use madops_base::shared::js::{self, len16, trim};
use serde_json::{Value, json};

use crate::fonts::{drawn, fallback, runs};

pub(crate) fn printable(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut missing = false;
    for ch in text.replace("\r\n", "\n").replace('\r', "\n").chars() {
        if matches!(ch as u32, 0x061c | 0x200c..=0x200f | 0x202a..=0x202e | 0x2060..=0x2069 | 0xfe00..=0xfe0f | 0xfeff | 0xe0100..=0xe01ef) {
            continue;
        }
        if drawn(ch) || (!ch.is_control() && fallback(ch).is_some()) {
            if ch == '\t' {
                result.push_str("    ");
            } else {
                result.push(ch);
            }
            missing = false;
        } else if !ch.is_control() && !missing {
            result.push('\u{fffd}');
            missing = true;
        }
    }
    result
}

fn rich(text: &str) -> Value {
    let parts = runs(text, |c| if drawn(c) { None } else { fallback(c) });
    if parts.len() <= 1 && parts.first().is_none_or(|p| p.get("font").is_none()) { Value::String(text.into()) } else { Value::Array(parts) }
}

fn cut(text: &str, limit: usize) -> &str {
    let mut length = 0;
    for (i, ch) in text.char_indices() {
        length += ch.len_utf16();
        if length > limit {
            return &text[..i];
        }
    }
    text
}

fn capped(text: &str) -> String {
    let n = len16(text);
    if n <= TRANSCRIPT_TEXT_LIMIT {
        return text.into();
    }
    let digits = (n - TRANSCRIPT_TEXT_LIMIT).to_string();
    let mut count = String::new();
    for (index, ch) in digits.char_indices() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            count.push(',');
        }
        count.push(ch);
    }
    format!("{}…\n[{count} more characters not shown here]", cut(text, TRANSCRIPT_TEXT_LIMIT))
}

fn broken(text: &str) -> String {
    let mut out = String::new();
    for part in text.split_inclusive(js::is_space) {
        if js::trim_end(part).chars().count() < 200 {
            out.push_str(part);
            continue;
        }
        for (i, c) in part.chars().enumerate() {
            if i != 0 && i % 80 == 0 && !js::is_space(c) {
                out.push('\n');
            }
            out.push(c);
        }
    }
    out
}

fn short(text: &str) -> String {
    let t = printable(text);
    if len16(&t) > 500 { broken(&format!("{}…", cut(&t, 500))) } else { broken(&t) }
}

fn body(text: &str) -> String {
    static BLANK: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"\n[ \t]*(\n[ \t]*)+").unwrap());
    trim(&broken(&BLANK.replace_all(&printable(&capped(text)), "\n\n"))).to_owned()
}

fn lines(text: &str) -> usize {
    if text.is_empty() { 0 } else { text.split('\n').count() }
}

fn lead(text: &str) -> (String, String) {
    if let Some((i, _)) = text.match_indices('\n').nth(9)
        && len16(&text[..i]) < 500
    {
        return (js::trim_end(&text[..i]).into(), js::trim_start(&text[i + 1..]).into());
    }
    if len16(text) <= 1500 {
        return (text.into(), String::new());
    }
    let window = js::slice(text, 500, Some(1000));
    let at = if let Some(i) = window.find('\n') {
        500 + len16(&window[..i])
    } else if let Some(((i, _), _)) = window.char_indices().zip(window.chars().skip(1)).find(|((_, c), next)| matches!(*c, '.' | '!' | '?') && js::is_space(*next)) {
        501 + len16(&window[..i])
    } else {
        js::units(text).iter().take(501).rposition(|u| *u == 32).filter(|n| *n > 0).unwrap_or(500)
    };
    (js::trim_end(&js::slice(text, 0, Some(at as i64))).into(), js::trim_start(&js::slice(text, at as i64, None)).into())
}

const GREY: &str = "#6b6b6b";
const INK: &str = "#1f1f1f";
const LINE: &str = "#e3e3e3";

fn grey(text: &str, margin: [u32; 4]) -> Value {
    json!({"text":rich(&short(text)),"fontSize":8.25,"color":GREY,"margin":margin})
}

fn quote(words: &str, label: Option<&str>) -> Value {
    let mut parts = Vec::new();
    if let Some(label) = label {
        parts.push(grey(label, [0, 0, 0, 2]));
    }
    parts.push(json!({"text":rich(words),"color":"#3d3d3d","lineHeight":1.3}));
    json!({"table":{"widths":[471.28],"body":[[{"stack":parts}]]},
        "layout":{"hLineWidth":0,"vLineWidth":[1.5,0],"vLineColor":LINE,"paddingLeft":10,"paddingRight":0,"paddingTop":0,"paddingBottom":0},
        "margin":[0,if label.is_some(){6}else{0},0,0]})
}

fn entry(e: &TranscriptEntry, mut head: Vec<Value>, out: &mut Vec<Value>) {
    let who = rich(&short(&e.who));
    let meta = rich(&format!("   {}", short(&e.meta)));
    if e.activity == Some(true) {
        head.push(json!({"text":[{"text":who,"bold":true},{"text":rich(&format!("   {}",short(&e.text)))},{"text":meta}],"fontSize":8.25,"color":GREY}));
        out.push(json!({"stack":head,"unbreakable":true,"margin":[0,0,0,8]}));
        return;
    }
    head.push(json!({"text":[{"text":who,"bold":true,"color":INK},{"text":meta,"color":GREY,"fontSize":8.25}],"fontSize":9}));
    for line in e.details.iter().flatten() {
        head.push(grey(line, [0, 1, 0, 0]));
    }
    if let Some(flag) = e.flag.as_deref().filter(|f| !f.is_empty()) {
        head.push(json!({"text":rich(&short(flag)),"fontSize":8.25,"color":"#b42318","margin":[0,1,0,0]}));
    }
    let subject = e.subject.as_deref().filter(|f| !f.is_empty());
    if let Some(subject) = subject {
        head.push(json!({"text":rich(&short(subject)),"bold":true,"margin":[0,4,0,0]}));
    }
    let mut rest = Vec::new();
    let text = body(&e.text);
    let quoted = e.quote.as_ref().map(|q| body(&q.text)).unwrap_or_default();
    let whole = len16(&text) + len16(&quoted) <= 1500 && lines(&text) + lines(&quoted) <= 24;
    let with_head = len16(&text) <= 1500 && lines(&text) <= 24;
    if !text.is_empty() {
        let (first, more) = if whole { (text, String::new()) } else { lead(&text) };
        head.push(json!({"text":rich(&first),"margin":[0,if subject.is_some(){2}else{4},0,0],"lineHeight":1.3}));
        if !more.is_empty() {
            rest.push(json!({"text":rich(&more),"lineHeight":1.3}));
        }
    }
    if let Some(q) = &e.quote
        && !quoted.is_empty()
    {
        let (first, more) = if whole || !with_head { (quoted, String::new()) } else { lead(&quoted) };
        (if with_head { &mut head } else { &mut rest }).push(quote(&first, Some(&q.label)));
        if !more.is_empty() {
            rest.push(quote(&more, None));
        }
    }
    if let Some(files) = e.files.as_ref().filter(|f| !f.is_empty()) {
        (if rest.is_empty() { &mut head } else { &mut rest }).push(grey(&format!("Files: {}", files.join(", ")), [0, 4, 0, 0]));
    }
    out.push(json!({"stack":head,"unbreakable":true,"margin":[0,0,0,if rest.is_empty(){14}else{0}]}));
    if !rest.is_empty() {
        out.push(json!({"stack":rest,"margin":[0,0,0,14]}));
    }
}

fn section(s: &TranscriptSection, first: bool, out: &mut Vec<Value>) {
    let mut before = vec![json!({"text":rich(&short(&s.heading)),"fontSize":15,"bold":true,"color":INK,"margin":[0,if first{0}else{22},0,3]})];
    for line in &s.lines {
        before.push(grey(line, [0, 1, 0, 0]));
    }
    before.push(json!({"canvas":[{"type":"line","x1":0,"y1":0,"x2":483.28,"y2":0,"lineWidth":0.5,"lineColor":LINE}],"margin":[0,10,0,12]}));
    if s.days.is_empty() {
        before.push(grey(&s.empty, [0, 1, 0, 0]));
        out.push(json!({"stack":before,"unbreakable":true,"margin":[0,0,0,14]}));
    } else {
        for day in &s.days {
            before.push(json!({"text":rich(&short(&day.label)),"fontSize":8.25,"bold":true,"color":GREY,"margin":[0,2,0,10]}));
            for e in &day.entries {
                entry(e, std::mem::take(&mut before), out);
            }
        }
    }
}

pub(crate) fn footer(job: &TranscriptJob, current: u32, count: u32) -> Value {
    json!({"columns":[{"text":rich(&short(&job.footer)),"width":"*"},{"text":format!("Page {current} of {count}"),"width":"auto","alignment":"right"}],
        "fontSize":7.5,"color":GREY,"margin":[56,24,56,0]})
}

pub(crate) fn definition(job: &TranscriptJob) -> Value {
    let mut content = job.intro.iter().map(|line| grey(line, [0, 0, 0, 1])).collect::<Vec<_>>();
    content.push(json!({"text":"","margin":[0,0,0,18]}));
    for (i, s) in job.sections.iter().enumerate() {
        section(s, i == 0, &mut content);
    }
    if let Some(last) = content.last_mut() {
        last["margin"][3] = json!(0);
    }
    json!({"info":{"title":short(&job.title)},"pageMargins":[56,52,56,56],"defaultStyle":{"font":"Roboto","fontSize":9.75,"color":INK},"content":content})
}
