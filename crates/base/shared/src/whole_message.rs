// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

use crate::merge_fields::{MergeFieldUse, MergeGrammar, merge_field_uses};

static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<head\b.*?</head>|<style\b.*?</style>|<title\b.*?</title>|<xml\b.*?</xml>|<!--\[if[^>]*>(?:(?:<!)?-->)?|<!--.*?-->|<![^>]*>|</?([a-z][a-z0-9]*)\b[^>]*>").expect("a fixed pattern"));
static ITEM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(?:[-*+•·–—]|([0-9]{1,3})[.)])\s").expect("a fixed pattern"));
const WAS: char = '\0';
static EMPTIED: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    ["a", "b", "strong", "i", "em", "u", "span", "font", "li", "ul", "ol", "p", "h1", "h2", "h3", "h4", "h5", "h6"]
        .iter()
        .map(|tag| Regex::new(&format!(r"(?i)<{tag}\b[^>]*>(?:\s|&nbsp;)*{WAS}(?:\s|&nbsp;|{WAS})*</{tag}>")).expect("a fixed pattern"))
        .collect()
});

const INLINE: [&str; 14] = ["a", "b", "strong", "i", "em", "u", "s", "span", "font", "small", "sub", "sup", "mark", "code"];
const ENDS: [char; 4] = ['.', '!', '?', '…'];
const ENDS_ALONE: [char; 14] = ['。', '！', '？', '｡', '\u{61f}', '\u{6d4}', '\u{964}', '\u{965}', '\u{589}', '\u{1362}', '\u{1367}', '\u{17d4}', '\u{104b}', '\u{f0d}'];
const CLOSERS: [char; 14] = ['"', '\'', ')', ']', '”', '’', '»', '」', '』', '）', '】', '》', '*', '_'];
const FEW_WORDS: usize = 3;
const SUBJECT_LETTERS: usize = 78;

pub struct WithoutSentences {
    pub text: String,
    pub says: bool,
}

struct Line {
    pieces: Vec<Range<usize>>,
    all: Range<usize>,
}

struct Reader<'a> {
    text: &'a str,
    uses: Vec<MergeFieldUse>,
    tags: Vec<(Range<usize>, bool)>,
}

impl Reader<'_> {
    fn field_at(&self, at: usize) -> Option<&MergeFieldUse> {
        self.uses.iter().find(|u| u.index <= at && at < u.index + u.whole.len())
    }

    fn tag_at(&self, at: usize) -> Option<&(Range<usize>, bool)> {
        let before = self.tags.partition_point(|(range, _)| range.start <= at);
        self.tags[..before].last().filter(|(range, _)| range.contains(&at))
    }

    fn is_break(&self, at: usize, c: char) -> bool {
        if self.tags.is_empty() { c == '\n' } else { self.tag_at(at).is_some_and(|(_, inline)| !inline) }
    }

    fn read(&self, range: Range<usize>) -> String {
        let mut out = String::new();
        for (i, c) in self.text[range.clone()].char_indices() {
            let at = range.start + i;
            match self.field_at(at) {
                Some(field) if field.index == at || i == 0 => out.push('\u{fffc}'),
                Some(_) => {}
                None if self.tag_at(at).is_none() => out.push(c),
                None => {}
            }
        }
        out.replace("&nbsp;", " ")
    }

    fn lines(&self) -> Vec<Line> {
        let mut out = Vec::new();
        let mut start = 0;
        let mut end = 0;
        for (at, c) in self.text.char_indices().filter(|(at, _)| self.field_at(*at).is_none()).chain([(self.text.len(), '\n')]) {
            if at == self.text.len() || self.is_break(at, c) {
                if at >= end {
                    out.push(Line { pieces: self.pieces(start..at), all: start..at });
                }
                end = at + self.tag_at(at).map_or(c.len_utf8(), |(range, _)| range.end - at);
                start = end;
            }
        }
        out
    }

    fn pieces(&self, line: Range<usize>) -> Vec<Range<usize>> {
        let mut out = Vec::new();
        let mut start = line.start;
        for (i, c) in self.text[line.clone()].char_indices() {
            let at = line.start + i;
            if at < start || self.field_at(at).is_some() || self.tag_at(at).is_some() {
                continue;
            }
            if let Some(end) = self.sentence_end(start, at, c, line.end) {
                out.push(start..end);
                start = end;
            }
        }
        if start < line.end {
            out.push(start..line.end);
        }
        out
    }

    fn sentence_end(&self, start: usize, at: usize, c: char, line_end: usize) -> Option<usize> {
        let alone = ENDS_ALONE.contains(&c);
        if !alone && !ENDS.contains(&c) {
            return None;
        }
        let mut end = at + c.len_utf8();
        while end < line_end {
            let next = self.text[end..].chars().next()?;
            match self.tag_at(end) {
                Some((range, _)) if self.text[range.clone()].starts_with("</") => end = range.end,
                None if CLOSERS.contains(&next) || ENDS.contains(&next) || ENDS_ALONE.contains(&next) => end += next.len_utf8(),
                _ => break,
            }
        }
        if alone || end >= line_end {
            return Some(end);
        }
        let rest = self.read(end..line_end);
        if !rest.starts_with(char::is_whitespace) {
            return None;
        }
        let next = rest.trim_start().chars().next();
        if c != '.' {
            return Some(end);
        }
        let before = self.read(start..at);
        let word = before.rsplit(char::is_whitespace).next().unwrap_or("");
        let runs_on = next.is_some_and(|n| n.is_lowercase() || n.is_numeric());
        let item = before.trim().chars().all(char::is_numeric);
        let short = word.starts_with(char::is_uppercase) && word.chars().count() <= 4;
        (!runs_on && !item && !short).then_some(end)
    }

    fn few_words(&self, piece: &Range<usize>) -> bool {
        let read = self.read(piece.clone());
        if read.split(|c: char| !c.is_alphanumeric()).any(|word| word == "STOP") {
            return true;
        }
        let fields: Vec<String> = self.uses.iter().filter(|u| piece.contains(&u.index)).map(|u| u.field.to_lowercase()).collect();
        let linked = read.contains("://") || fields.iter().any(|f| f.contains("link") || f.contains("url"));
        let written = read.split_whitespace().filter(|word| !word.contains("://") && word.chars().any(char::is_alphanumeric)).count();
        if linked {
            return written == 0;
        }
        let unspaced = read.chars().filter(|c| matches!(*c, '\u{e00}'..='\u{eff}' | '\u{1000}'..='\u{109f}' | '\u{1780}'..='\u{17ff}' | '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}')).count();
        fields.iter().all(|f| f.contains("name")) && (written + fields.len()).max(unspaced / 2) <= FEW_WORDS
    }

    fn item(&self, line: &Line) -> bool {
        let read = self.read(line.all.clone());
        let listed = || {
            let before = self.text[..line.all.start].rfind('<').map_or("", |at| &self.text[at..line.all.start]);
            before.to_ascii_lowercase().starts_with("<li")
        };
        ITEM.is_match(&read) || (!self.tags.is_empty() && listed())
    }

    fn blank(&self, line: &Line) -> bool {
        self.read(line.all.clone()).trim().is_empty()
    }

    fn number(&self, line: &Line) -> Option<(Range<usize>, usize)> {
        let found = ITEM.captures(&self.text[line.all.clone()])?.get(1)?;
        Some((line.all.start + found.start()..line.all.start + found.end(), found.as_str().parse().ok()?))
    }
}

pub fn without_sentences(text: &str, gone: impl Fn(&MergeFieldUse) -> bool, grammar: MergeGrammar, html: bool) -> WithoutSentences {
    let uses = merge_field_uses(text, grammar);
    let holed: Vec<usize> = uses.iter().filter(|u| gone(u)).map(|u| u.index).collect();
    if holed.is_empty() {
        return WithoutSentences { text: text.to_owned(), says: true };
    }
    let tags = if html { TAG.captures_iter(text).filter_map(|c| Some((c.get(0)?.range(), c.get(1).map_or(c[0].starts_with("<!"), |tag| INLINE.contains(&tag.as_str().to_ascii_lowercase().as_str()))))).collect() } else { Vec::new() };
    let reader = Reader { text, uses, tags };
    let lines = reader.lines();
    let mut kept: Vec<Vec<bool>> = lines.iter().map(|line| line.pieces.iter().map(|piece| !holed.iter().any(|at| piece.contains(at))).collect()).collect();
    for i in (0..lines.len()).rev() {
        let announces = lines[i].pieces.last().is_some_and(|piece| reader.read(piece.clone()).trim_end().ends_with([':', '：']));
        let mut after = (i + 1..lines.len()).filter(|n| !reader.blank(&lines[*n])).peekable();
        let listed = after.peek().is_some_and(|n| reader.item(&lines[*n]));
        let mut told = after.take_while(|n| listed && reader.item(&lines[*n]) || !listed).take(if listed { usize::MAX } else { 1 }).peekable();
        if announces && told.peek().is_some() && told.all(|n| kept[n].iter().all(|k| !k)) {
            if let Some(last) = kept[i].last_mut() {
                *last = false;
            }
        }
    }
    for (line, kept) in lines.iter().zip(&mut kept) {
        for (at, piece) in line.pieces.iter().enumerate().rev().skip(1) {
            kept[at] &= kept[at + 1] || !reader.few_words(piece) || !reader.read(piece.clone()).trim_end().ends_with(['?', '？', '\u{61f}']);
        }
    }
    let says = says(&reader, &lines, &kept);
    WithoutSentences { text: if html { joined_html(&reader, &lines, &kept) } else { joined(&reader, &lines, &kept) }, says }
}

pub fn first_said(text: &str, grammar: MergeGrammar) -> Option<String> {
    let reader = Reader { text, uses: merge_field_uses(text, grammar), tags: Vec::new() };
    let found = reader.lines().into_iter().flat_map(|line| line.pieces).find(|piece| !reader.few_words(piece) && !reader.read(piece.clone()).contains("://"))?;
    let said = text[found].trim().trim_end_matches('.');
    if said.chars().count() <= SUBJECT_LETTERS || said.contains("{{") {
        return Some(said.to_owned());
    }
    let cut: String = said.chars().take(SUBJECT_LETTERS).collect();
    Some(format!("{}…", cut.rsplit_once(char::is_whitespace).map_or(cut.as_str(), |(words, _)| words)))
}

fn says(reader: &Reader, lines: &[Line], kept: &[Vec<bool>]) -> bool {
    let all: Vec<(usize, &Range<usize>, bool)> = lines
        .iter()
        .enumerate()
        .flat_map(|(n, line)| line.pieces.iter().zip(&kept[n]).map(move |(piece, kept)| (n, piece, *kept)))
        .filter(|(_, piece, _)| !reader.read((*piece).clone()).trim().is_empty())
        .collect();
    let comma = |piece: &Range<usize>| reader.read(piece.clone()).trim_end().ends_with([',', '，', '、', '،']);
    let ended = |piece: &Range<usize>| reader.read(piece.clone()).trim_end().ends_with(|c| ENDS.contains(&c) || ENDS_ALONE.contains(&c));
    let greeting = all.first().is_some_and(|(_, piece, _)| reader.few_words(piece) || comma(piece));
    let signed = (1..all.len()).rev().find(|n| comma(all[*n].1) && reader.few_words(all[*n].1) && all[*n + 1..].iter().all(|(_, piece, _)| !ended(piece)));
    let mut end = signed.unwrap_or(all.len());
    while end > 0 && all[end - 1].2 && reader.few_words(all[end - 1].1) {
        end -= 1;
    }
    all.iter().take(end).skip(usize::from(greeting)).any(|(_, _, kept)| *kept)
}

fn joined(reader: &Reader, lines: &[Line], kept: &[Vec<bool>]) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut dropped = false;
    let mut gone_items = 0;
    for (line, kept) in lines.iter().zip(kept) {
        let blank = reader.blank(line);
        let number = reader.number(line);
        if !blank && number.is_none() {
            gone_items = 0;
        }
        if !blank && kept.iter().all(|k| !k) {
            dropped = true;
            gone_items += usize::from(number.is_some());
            continue;
        }
        if blank && dropped && out.last().is_none_or(|last| last.trim().is_empty()) {
            continue;
        }
        let words: String = line.pieces.iter().zip(kept).filter(|(_, kept)| **kept).map(|(piece, _)| &reader.text[piece.clone()]).collect();
        let words = if kept.first() == Some(&false) { words.trim_start().to_owned() } else { words };
        out.push(match number {
            Some((at, n)) if gone_items > 0 && kept.first() == Some(&true) => {
                let at = at.start - line.all.start..at.end - line.all.start;
                format!("{}{}{}", &words[..at.start], n.saturating_sub(gone_items), &words[at.end..])
            }
            _ if kept.last() == Some(&false) => words.trim_end().to_owned(),
            _ => words,
        });
    }
    while dropped && out.last().is_some_and(|last| last.trim().is_empty()) {
        out.pop();
    }
    out.join("\n")
}

fn joined_html(reader: &Reader, lines: &[Line], kept: &[Vec<bool>]) -> String {
    let mut out = String::new();
    let mut at = 0;
    for (piece, kept) in lines.iter().zip(kept).flat_map(|(line, kept)| line.pieces.iter().zip(kept)) {
        out.push_str(&reader.text[at..piece.start]);
        at = piece.end;
        if *kept {
            out.push_str(&reader.text[piece.clone()]);
        } else {
            reader.tags.iter().filter(|(range, _)| piece.contains(&range.start)).for_each(|(range, _)| out.extend(["\0", &reader.text[range.clone()]]));
            out.push(WAS);
        }
    }
    out.push_str(&reader.text[at..]);
    loop {
        let next = EMPTIED.iter().fold(out.clone(), |html, tag| tag.replace_all(&html, WAS.to_string()).into_owned());
        if next == out {
            return out.replace(WAS, "");
        }
        out = next;
    }
}
