// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;

use crate::html_entities_data::HTML_DECODE_TREE;
use crate::js;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElementKind {
    Tag,
    Script,
    Style,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HtmlElement {
    pub name: String,
    pub kind: ElementKind,
    pub attribs: Vec<(String, String)>,
    pub children: Vec<HtmlNode>,
    pub ended: bool,
}

impl HtmlElement {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attribs.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
    }
}

impl Drop for HtmlElement {
    fn drop(&mut self) {
        let mut pending = std::mem::take(&mut self.children);
        while let Some(node) = pending.pop() {
            if let HtmlNode::Element(mut element) = node {
                pending.append(&mut element.children);
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HtmlNode {
    Text(String),
    Comment(String),
    Directive { name: String, data: String },
    Element(HtmlElement),
}

#[derive(Debug, Clone, Copy, Default)]
pub struct HtmlTextOptions<'a> {
    pub skip: &'a [&'a str],
    pub ignore_href: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HtmlTextError(pub String);

impl std::fmt::Display for HtmlTextError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for HtmlTextError {}

const MAX_INPUT_UNITS: usize = 1 << 24;
const MAX_DEPTH: usize = 2_300;

fn too_deep() -> HtmlTextError {
    HtmlTextError("Maximum call stack size exceeded".to_owned())
}

pub fn parse_html(html: &str) -> Vec<HtmlNode> {
    let units: Vec<u16> = html.encode_utf16().collect();
    parse_units(&units, false)
}

pub fn parse_xml(xml: &str) -> Vec<HtmlNode> {
    let units: Vec<u16> = xml.encode_utf16().collect();
    parse_units(&units, true)
}

pub fn text_content(nodes: &[HtmlNode]) -> String {
    let mut content = String::new();
    let mut pending = vec![nodes.iter()];
    while let Some(level) = pending.last_mut() {
        match level.next() {
            Some(HtmlNode::Element(element)) => pending.push(element.children.iter()),
            Some(HtmlNode::Text(text)) => content.push_str(text),
            Some(_) => {}
            None => { pending.pop(); }
        }
    }
    content
}

pub fn html_to_text(html: &str, options: &HtmlTextOptions<'_>) -> Result<String, HtmlTextError> {
    convert(html, options, false, false)
}

pub fn email_text(html: &str) -> Result<String, HtmlTextError> {
    let text = convert(html, &HtmlTextOptions::default(), true, false)?;
    Ok(js::trim(&text).to_owned())
}

static TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?is)<!--(?:-?>|.*?(?:--!?>|$))|<style[ \t\n\f\r/>].*?(?:</style(?:[ \t\n\f\r/][^>]*)?>|$)|<title[ \t\n\f\r/>].*?(?:</title(?:[ \t\n\f\r/][^>]*)?>|$)|<(/?)([a-z][^ \t\n\f\r/>]*)(?:=[ \t\n\f\r]*"[^"]*"|=[ \t\n\f\r]*'[^']*'|[^>])*>"#).unwrap());
static OPENING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<([a-zA-Z][^ \t\n\f\r/>]*)").unwrap());

pub fn body_end(html: &str) -> Option<usize> {
    let ends = |name: &str| TAG.captures_iter(html).filter(|tag| tag.get(2).is_some_and(|found| &tag[1] == "/" && found.as_str().eq_ignore_ascii_case(name))).last().and_then(|tag| Some(tag.get(0)?.start()));
    ends("body").or_else(|| ends("html"))
}

pub fn end_tags(html: &str) -> String {
    let counts = |name: &str| !is_void(name) && !matches!(name, "html" | "head" | "body");
    let mut open: Vec<String> = Vec::new();
    let in_order = TAG.captures_iter(html).all(|tag| {
        let Some(name) = tag.get(2).map(|name| name.as_str().to_ascii_lowercase()).filter(|name| counts(name)) else { return true };
        if &tag[1] == "/" {
            return open.pop() == Some(name);
        }
        open.push(name);
        true
    });
    if in_order && open.is_empty() {
        return String::new();
    }
    let mut every: BTreeMap<(u8, String), String> = BTreeMap::new();
    for name in OPENING.captures_iter(html).map(|tag| tag[1].to_ascii_lowercase()).filter(|name| counts(name) && name != "p") {
        let turn = match name.as_str() {
            "table" => 0,
            "marquee" => 1,
            "ul" | "ol" | "dl" => 2,
            _ => 3,
        };
        let end = format!("</{name}>");
        every.entry((turn, name)).or_default().push_str(&end);
    }
    let ends: String = every.into_values().collect();
    format!("{ends}<div></div>{ends}")
}

pub fn decoded(value: &str) -> String {
    if !value.contains('&') {
        return value.to_owned();
    }
    match parse_html(&format!("<a title=\"{}\">", value.replace('"', "&quot;"))).first() {
        Some(HtmlNode::Element(a)) => a.attr("title").unwrap_or_default().to_owned(),
        _ => String::new(),
    }
}

pub fn shown_words(html: &str) -> Result<String, HtmlTextError> {
    convert(html, &HtmlTextOptions { skip: &["img"], ignore_href: true }, true, false)
}

pub fn whole_text(html: &str) -> Result<String, HtmlTextError> {
    let text = convert(html, &HtmlTextOptions::default(), true, true)?;
    Ok(js::trim(&text).to_owned())
}

fn convert(html: &str, options: &HtmlTextOptions<'_>, email: bool, whole: bool) -> Result<String, HtmlTextError> {
    let mut units: Vec<u16> = html.encode_utf16().collect();
    units.truncate(MAX_INPUT_UNITS);
    let dom = parse_units(&units, false);
    let mut builder = Builder::new(options, email);
    builder.shown = email && !whole;
    let mut bases = Vec::new();
    if !whole {
        find_bases(&dom, &mut bases)?;
    }
    if bases.is_empty() {
        let nodes: Vec<(&HtmlNode, Option<&str>)> = dom.iter().map(|node| (node, None)).collect();
        builder.walk(&nodes)?;
    } else {
        builder.walk(&bases)?;
    }
    Ok(builder.text())
}

pub fn plain_text(html: &str) -> Result<String, HtmlTextError> {
    let text = html_to_text(html, &HtmlTextOptions { skip: &["img"], ignore_href: true })?;
    Ok(js::trim(&text).to_owned())
}

fn find_bases<'d>(nodes: &'d [HtmlNode], found: &mut Vec<(&'d HtmlNode, Option<&'d str>)>) -> Result<(), HtmlTextError> {
    let mut levels: Vec<(std::slice::Iter<'d, HtmlNode>, Option<&'d str>)> = vec![(nodes.iter(), None)];
    while let Some((siblings, parent)) = levels.last_mut() {
        let parent = *parent;
        let Some(node) = siblings.next() else {
            levels.pop();
            continue;
        };
        let HtmlNode::Element(element) = node else { continue };
        if element.kind != ElementKind::Tag {
            continue;
        }
        if element.name == "body" {
            found.push((node, parent));
        } else {
            if levels.len() > MAX_DEPTH {
                return Err(too_deep());
            }
            levels.push((element.children.iter(), Some(element.name.as_str())));
        }
    }
    Ok(())
}

const TAB: u16 = 9;
const NL: u16 = 10;
const FF: u16 = 12;
const CR: u16 = 13;
const SPACE: u16 = 32;
const BANG: u16 = 33;
const DQ: u16 = 34;
const HASH: u16 = 35;
const AMP: u16 = 38;
const SQ: u16 = 39;
const DASH: u16 = 45;
const SLASH: u16 = 47;
const SEMI: u16 = 59;
const LT: u16 = 60;
const EQ: u16 = 61;
const GT: u16 = 62;
const QM: u16 = 63;
const OPEN_BRACKET: u16 = 91;

const VALUE_LENGTH: u16 = 49152;
const FLAG13: u16 = 8192;
const BRANCH_LENGTH: u16 = 8064;
const JUMP_TABLE: u16 = 127;

fn is_space(c: u16) -> bool {
    matches!(c, SPACE | NL | TAB | FF | CR)
}

fn ends_tag_section(c: u16) -> bool {
    c == SLASH || c == GT || is_space(c)
}

fn is_alpha(c: u16) -> bool {
    (97..=122).contains(&c) || (65..=90).contains(&c)
}

fn is_digit(c: u16) -> bool {
    (48..=57).contains(&c)
}

fn is_hex_letter(c: u16) -> bool {
    (65..=70).contains(&c) || (97..=102).contains(&c)
}

fn is_alphanumeric(c: u16) -> bool {
    is_alpha(c) || is_digit(c)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Text,
    BeforeTagName,
    InTagName,
    InSelfClosingTag,
    BeforeClosingTagName,
    InClosingTagName,
    AfterClosingTagName,
    BeforeAttributeName,
    InAttributeName,
    AfterAttributeName,
    BeforeAttributeValue,
    InAttributeValueDq,
    InAttributeValueSq,
    InAttributeValueNq,
    BeforeDeclaration,
    InDeclaration,
    InProcessingInstruction,
    BeforeComment,
    CdataSequence,
    InSpecialComment,
    InCommentLike,
    BeforeSpecialS,
    BeforeSpecialT,
    SpecialStartSequence,
    InSpecialTag,
    InEntity,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sequence {
    Cdata,
    CdataEnd,
    CommentEnd,
    ScriptEnd,
    StyleEnd,
    TitleEnd,
    TextareaEnd,
    XmpEnd,
}

impl Sequence {
    fn bytes(self) -> &'static [u8] {
        match self {
            Self::Cdata => b"CDATA[",
            Self::CdataEnd => b"]]>",
            Self::CommentEnd => b"-->",
            Self::ScriptEnd => b"</script",
            Self::StyleEnd => b"</style",
            Self::TitleEnd => b"</title",
            Self::TextareaEnd => b"</textarea",
            Self::XmpEnd => b"</xmp",
        }
    }

    fn at(self, index: usize) -> Option<u16> {
        self.bytes().get(index).map(|b| u16::from(*b))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DecodeState {
    EntityStart,
    NumericStart,
    NumericDecimal,
    NumericHex,
    NamedEntity,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DecodeMode {
    Legacy,
    Attribute,
}

fn tree(index: i64) -> u16 {
    usize::try_from(index).ok().and_then(|i| HTML_DECODE_TREE.get(i)).copied().unwrap_or(0)
}

fn determine_branch(current: u16, node_index: i64, c: u16) -> i64 {
    let branch_count = i64::from((current & BRANCH_LENGTH) >> 7);
    let jump_offset = i64::from(current & JUMP_TABLE);
    let c = i64::from(c);
    if branch_count == 0 {
        return if jump_offset != 0 && c == jump_offset { node_index } else { -1 };
    }
    if jump_offset != 0 {
        let value = c - jump_offset;
        return if value < 0 || value >= branch_count { -1 } else { i64::from(tree(node_index + value)) - 1 };
    }
    let packed_key_slots = (branch_count + 1) >> 1;
    let (mut lo, mut hi) = (0i64, branch_count - 1);
    while lo <= hi {
        let mid = (lo + hi) >> 1;
        let packed = tree(node_index + (mid >> 1));
        let key = i64::from((packed >> ((mid & 1) * 8)) & 0xff);
        if key < c {
            lo = mid + 1;
        } else if key > c {
            hi = mid - 1;
        } else {
            return i64::from(tree(node_index + packed_key_slots + mid));
        }
    }
    -1
}

fn replace_code_point(code_point: u64) -> u32 {
    if (0xD800..=0xDFFF).contains(&code_point) || code_point > 0x10_FFFF {
        return 0xFFFD;
    }
    let replaced = match code_point {
        0 => 65533,
        128 => 8364,
        130 => 8218,
        131 => 402,
        132 => 8222,
        133 => 8230,
        134 => 8224,
        135 => 8225,
        136 => 710,
        137 => 8240,
        138 => 352,
        139 => 8249,
        140 => 338,
        142 => 381,
        145 => 8216,
        146 => 8217,
        147 => 8220,
        148 => 8221,
        149 => 8226,
        150 => 8211,
        151 => 8212,
        152 => 732,
        153 => 8482,
        154 => 353,
        155 => 8250,
        156 => 339,
        158 => 382,
        159 => 376,
        other => other,
    };
    u32::try_from(replaced).unwrap_or(0xFFFD)
}

fn code_point_text(code_point: u32) -> char {
    char::from_u32(code_point).unwrap_or('\u{FFFD}')
}

fn is_void(name: &str) -> bool {
    matches!(
        name,
        "area" | "base" | "basefont" | "br" | "col" | "command" | "embed" | "frame" | "hr" | "img" | "input" | "isindex" | "keygen" | "link" | "meta" | "param" | "source" | "track" | "wbr"
    )
}

fn implies_close(name: &str) -> Option<&'static [&'static str]> {
    const FORM: &[&str] = &["input", "option", "optgroup", "select", "button", "datalist", "textarea"];
    const P: &[&str] = &["p"];
    const TABLE_SECTION: &[&str] = &["thead", "tbody"];
    const DDT: &[&str] = &["dd", "dt"];
    const RTP: &[&str] = &["rt", "rp"];
    Some(match name {
        "tr" => &["tr", "th", "td"],
        "th" => &["th"],
        "td" => &["thead", "th", "td"],
        "body" => &["head", "link", "script"],
        "li" => &["li"],
        "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => P,
        "select" | "input" | "output" | "button" | "datalist" | "textarea" => FORM,
        "option" => &["option"],
        "optgroup" => &["optgroup", "option"],
        "dd" | "dt" => DDT,
        "address" | "article" | "aside" | "blockquote" | "details" | "div" | "dl" | "fieldset" | "figcaption" | "figure" | "footer" | "form" | "header" | "hr" | "main" | "nav" | "ol" | "pre" | "section" | "table" | "ul" => P,
        "rt" | "rp" => RTP,
        "tbody" | "tfoot" => TABLE_SECTION,
        _ => return None,
    })
}

fn is_foreign_context(name: &str) -> bool {
    matches!(name, "math" | "svg")
}

fn is_html_integration(name: &str) -> bool {
    matches!(name, "mi" | "mo" | "mn" | "ms" | "mtext" | "annotation-xml" | "foreignobject" | "desc" | "title")
}

fn instruction_name(value: &str, xml: bool) -> String {
    let end = value.find(|c: char| js::is_space(c) || c == '/').unwrap_or(value.len());
    if xml { value[..end].to_owned() } else { js::to_lower(&value[..end]) }
}

struct Parse<'a> {
    xml: bool,
    b: &'a [u16],
    state: State,
    section_start: isize,
    index: isize,
    entity_start: isize,
    base_state: State,
    is_special: bool,
    sequence: Option<Sequence>,
    sequence_index: usize,
    decode_state: DecodeState,
    consumed: usize,
    result: u64,
    tree_index: i64,
    excess: usize,
    decode_mode: DecodeMode,
    run_consumed: usize,
    tagname: String,
    attribname: String,
    attribvalue: String,
    attribs: Option<Vec<(String, String)>>,
    attrib_names: std::collections::HashSet<String>,
    stack: Vec<String>,
    foreign: Vec<bool>,
    root: Vec<HtmlNode>,
    open: Vec<HtmlElement>,
    last_text: bool,
}

fn parse_units(units: &[u16], xml: bool) -> Vec<HtmlNode> {
    let mut parse = Parse {
        xml,
        b: units,
        state: State::Text,
        section_start: 0,
        index: 0,
        entity_start: 0,
        base_state: State::Text,
        is_special: false,
        sequence: None,
        sequence_index: 0,
        decode_state: DecodeState::EntityStart,
        consumed: 1,
        result: 0,
        tree_index: 0,
        excess: 1,
        decode_mode: DecodeMode::Legacy,
        run_consumed: 0,
        tagname: String::new(),
        attribname: String::new(),
        attribvalue: String::new(),
        attribs: None,
        attrib_names: std::collections::HashSet::new(),
        stack: Vec::new(),
        foreign: vec![false],
        root: Vec::new(),
        open: Vec::new(),
        last_text: false,
    };
    if !units.is_empty() {
        parse.parse();
    }
    parse.finish();
    while !parse.open.is_empty() {
        parse.dom_close();
    }
    parse.root
}

impl Parse<'_> {
    fn len(&self) -> isize {
        isize::try_from(self.b.len()).unwrap_or(isize::MAX)
    }

    fn at(&self, index: isize) -> u16 {
        usize::try_from(index).ok().and_then(|i| self.b.get(i)).copied().unwrap_or(0)
    }

    fn slice(&self, start: isize, end: isize) -> String {
        let len = self.len();
        let from = if start < 0 { (len + start).max(0) } else { start.min(len) };
        let to = if end < 0 { (len + end).max(0) } else { end.min(len) };
        if from >= to {
            return String::new();
        }
        String::from_utf16_lossy(&self.b[usize::try_from(from).unwrap_or(0)..usize::try_from(to).unwrap_or(0)])
    }

    fn name(&self, start: isize, end: isize) -> String {
        let value = self.slice(start, end);
        if self.xml { value } else { js::to_lower(&value) }
    }

    fn starts_tag(&self, c: u16) -> bool {
        if self.xml { !ends_tag_section(c) } else { is_alpha(c) }
    }

    fn parse(&mut self) {
        while self.index < self.len() {
            let c = self.at(self.index);
            match self.state {
                State::Text => self.state_text(c),
                State::SpecialStartSequence => self.state_special_start_sequence(c),
                State::InSpecialTag => self.state_in_special_tag(c),
                State::CdataSequence => self.state_cdata_sequence(c),
                State::InAttributeValueDq => self.state_in_attribute_value(c, DQ),
                State::InAttributeName => self.state_in_attribute_name(c),
                State::InCommentLike => self.state_in_comment_like(c),
                State::InSpecialComment => self.state_in_special_comment(c),
                State::BeforeAttributeName => self.state_before_attribute_name(c),
                State::InTagName => self.state_in_tag_name(c),
                State::InClosingTagName => self.state_in_closing_tag_name(c),
                State::BeforeTagName => self.state_before_tag_name(c),
                State::AfterAttributeName => self.state_after_attribute_name(c),
                State::InAttributeValueSq => self.state_in_attribute_value(c, SQ),
                State::BeforeAttributeValue => self.state_before_attribute_value(c),
                State::BeforeClosingTagName => self.state_before_closing_tag_name(c),
                State::AfterClosingTagName => self.state_after_closing_tag_name(c),
                State::BeforeSpecialS => self.state_before_special_s(c),
                State::BeforeSpecialT => self.state_before_special_t(c),
                State::InAttributeValueNq => self.state_in_attribute_value_no_quotes(c),
                State::InSelfClosingTag => self.state_in_self_closing_tag(c),
                State::InDeclaration => self.state_in_declaration(c),
                State::BeforeDeclaration => self.state_before_declaration(c),
                State::BeforeComment => self.state_before_comment(c),
                State::InProcessingInstruction => self.state_in_processing_instruction(c),
                State::InEntity => self.state_in_entity(),
            }
            self.index += 1;
        }
        self.cleanup();
    }

    fn state_text(&mut self, c: u16) {
        if c == LT {
            if self.index > self.section_start {
                self.ontext(self.section_start, self.index);
            }
            self.state = State::BeforeTagName;
            self.section_start = self.index;
        } else if c == AMP {
            self.start_entity();
        }
    }

    fn state_special_start_sequence(&mut self, c: u16) {
        let Some(sequence) = self.sequence else { return };
        let is_end = self.sequence_index == sequence.bytes().len();
        let is_match = if is_end { ends_tag_section(c) } else { Some(c | 0x20) == sequence.at(self.sequence_index) };
        if !is_match {
            self.is_special = false;
        } else if !is_end {
            self.sequence_index += 1;
            return;
        }
        self.sequence_index = 0;
        self.state = State::InTagName;
        self.state_in_tag_name(c);
    }

    fn state_in_special_tag(&mut self, c: u16) {
        let Some(sequence) = self.sequence else { return };
        let length = sequence.bytes().len();
        if self.sequence_index == length {
            if c == GT || is_space(c) {
                let end_of_text = self.index - isize::try_from(length).unwrap_or(0);
                if self.section_start < end_of_text {
                    let actual = self.index;
                    self.index = end_of_text;
                    self.ontext(self.section_start, end_of_text);
                    self.index = actual;
                }
                self.is_special = false;
                self.section_start = end_of_text + 2;
                self.state_in_closing_tag_name(c);
                return;
            }
            self.sequence_index = 0;
        }
        if Some(c | 0x20) == sequence.at(self.sequence_index) {
            self.sequence_index += 1;
        } else if self.sequence_index == 0 {
            if sequence == Sequence::TitleEnd {
                if c == AMP {
                    self.start_entity();
                }
            } else if self.fast_forward_to(LT) {
                self.sequence_index = 1;
            }
        } else {
            self.sequence_index = usize::from(c == LT);
        }
    }

    fn state_cdata_sequence(&mut self, c: u16) {
        if Some(c) == Sequence::Cdata.at(self.sequence_index) {
            self.sequence_index += 1;
            if self.sequence_index == Sequence::Cdata.bytes().len() {
                self.state = State::InCommentLike;
                self.sequence = Some(Sequence::CdataEnd);
                self.sequence_index = 0;
                self.section_start = self.index + 1;
            }
        } else {
            self.sequence_index = 0;
            self.state = State::InDeclaration;
            self.state_in_declaration(c);
        }
    }

    fn fast_forward_to(&mut self, c: u16) -> bool {
        loop {
            self.index += 1;
            if self.index >= self.len() {
                break;
            }
            if self.at(self.index) == c {
                return true;
            }
        }
        self.index = self.len() - 1;
        false
    }

    fn state_in_comment_like(&mut self, c: u16) {
        let Some(sequence) = self.sequence else { return };
        if self.xml && sequence == Sequence::CommentEnd && self.sequence_index == 2 && c == BANG && self.at(self.index + 1) == GT {
            self.oncomment(self.section_start, self.index, 2);
            self.index += 1;
            self.sequence_index = 0;
            self.section_start = self.index + 1;
            self.state = State::Text;
        } else if Some(c) == sequence.at(self.sequence_index) {
            self.sequence_index += 1;
            if self.sequence_index == sequence.bytes().len() {
                if sequence == Sequence::CdataEnd {
                    self.oncdata(self.section_start, self.index, 2);
                } else {
                    self.oncomment(self.section_start, self.index, 2);
                }
                self.sequence_index = 0;
                self.section_start = self.index + 1;
                self.state = State::Text;
            }
        } else if self.sequence_index == 0 {
            if sequence.at(0).is_some_and(|first| self.fast_forward_to(first)) {
                self.sequence_index = 1;
            }
        } else if Some(c) != sequence.at(self.sequence_index - 1) {
            self.sequence_index = 0;
        }
    }

    fn start_special(&mut self, sequence: Sequence, offset: usize) {
        self.is_special = true;
        self.sequence = Some(sequence);
        self.sequence_index = offset;
        self.state = State::SpecialStartSequence;
    }

    fn state_before_tag_name(&mut self, c: u16) {
        if c == BANG {
            self.state = State::BeforeDeclaration;
            self.section_start = self.index + 1;
        } else if c == QM {
            self.state = State::InProcessingInstruction;
            self.section_start = self.index + 1;
        } else if self.starts_tag(c) {
            let lower = c | 0x20;
            self.section_start = self.index;
            self.state = if self.xml {
                State::InTagName
            } else if lower == u16::from(b's') {
                State::BeforeSpecialS
            } else if lower == u16::from(b't') || lower == u16::from(b'x') {
                State::BeforeSpecialT
            } else {
                State::InTagName
            };
        } else if c == SLASH {
            self.state = State::BeforeClosingTagName;
        } else {
            self.state = State::Text;
            self.state_text(c);
        }
    }

    fn state_in_tag_name(&mut self, c: u16) {
        if ends_tag_section(c) {
            self.onopentagname(self.section_start, self.index);
            self.section_start = -1;
            self.state = State::BeforeAttributeName;
            self.state_before_attribute_name(c);
        }
    }

    fn state_before_closing_tag_name(&mut self, c: u16) {
        if is_space(c) {
        } else if c == GT {
            self.state = State::Text;
        } else {
            self.state = if self.starts_tag(c) { State::InClosingTagName } else { State::InSpecialComment };
            self.section_start = self.index;
        }
    }

    fn state_in_closing_tag_name(&mut self, c: u16) {
        if c == GT || is_space(c) || (self.xml && c == SLASH) {
            self.onclosetag(self.section_start, self.index);
            self.section_start = -1;
            self.state = State::AfterClosingTagName;
            self.state_after_closing_tag_name(c);
        }
    }

    fn state_after_closing_tag_name(&mut self, c: u16) {
        if c == GT || self.fast_forward_to(GT) {
            self.state = State::Text;
            self.section_start = self.index + 1;
        }
    }

    fn state_before_attribute_name(&mut self, c: u16) {
        if c == GT {
            self.end_open_tag();
            if self.is_special {
                self.state = State::InSpecialTag;
                self.sequence_index = 0;
            } else {
                self.state = State::Text;
            }
            self.section_start = self.index + 1;
        } else if c == SLASH {
            self.state = State::InSelfClosingTag;
        } else if !is_space(c) {
            self.state = State::InAttributeName;
            self.section_start = self.index;
        }
    }

    fn state_in_self_closing_tag(&mut self, c: u16) {
        if c == GT {
            if self.xml || self.foreign.last().copied().unwrap_or(false) {
                self.close_current_tag();
            } else {
                self.end_open_tag();
            }
            self.state = State::Text;
            self.section_start = self.index + 1;
            self.is_special = false;
        } else if !is_space(c) {
            self.state = State::BeforeAttributeName;
            self.state_before_attribute_name(c);
        }
    }

    fn state_in_attribute_name(&mut self, c: u16) {
        if c == EQ || ends_tag_section(c) {
            self.attribname = self.name(self.section_start, self.index);
            self.section_start = self.index;
            self.state = State::AfterAttributeName;
            self.state_after_attribute_name(c);
        }
    }

    fn state_after_attribute_name(&mut self, c: u16) {
        if c == EQ {
            self.state = State::BeforeAttributeValue;
        } else if c == SLASH || c == GT {
            self.onattribend();
            self.section_start = -1;
            self.state = State::BeforeAttributeName;
            self.state_before_attribute_name(c);
        } else if !is_space(c) {
            self.onattribend();
            self.state = State::InAttributeName;
            self.section_start = self.index;
        }
    }

    fn state_before_attribute_value(&mut self, c: u16) {
        if c == DQ {
            self.state = State::InAttributeValueDq;
            self.section_start = self.index + 1;
        } else if c == SQ {
            self.state = State::InAttributeValueSq;
            self.section_start = self.index + 1;
        } else if !is_space(c) {
            self.section_start = self.index;
            self.state = State::InAttributeValueNq;
            self.state_in_attribute_value_no_quotes(c);
        }
    }

    fn state_in_attribute_value(&mut self, c: u16, quote: u16) {
        if c == quote {
            self.onattribdata(self.section_start, self.index);
            self.section_start = -1;
            self.onattribend();
            self.state = State::BeforeAttributeName;
        } else if c == AMP {
            self.start_entity();
        }
    }

    fn state_in_attribute_value_no_quotes(&mut self, c: u16) {
        if is_space(c) || c == GT {
            self.onattribdata(self.section_start, self.index);
            self.section_start = -1;
            self.onattribend();
            self.state = State::BeforeAttributeName;
            self.state_before_attribute_name(c);
        } else if c == AMP {
            self.start_entity();
        }
    }

    fn state_before_declaration(&mut self, c: u16) {
        if c == OPEN_BRACKET {
            self.state = State::CdataSequence;
            self.sequence_index = 0;
        } else {
            self.state = if c == DASH { State::BeforeComment } else { State::InDeclaration };
        }
    }

    fn state_in_declaration(&mut self, c: u16) {
        if c == GT || self.fast_forward_to(GT) {
            let value = self.slice(self.section_start, self.index);
            let name = instruction_name(&value, self.xml);
            self.dom_directive(format!("!{name}"), format!("!{value}"));
            self.state = State::Text;
            self.section_start = self.index + 1;
        }
    }

    fn state_in_processing_instruction(&mut self, c: u16) {
        let end = if self.xml {
            if c != GT || self.index <= self.section_start || self.at(self.index - 1) != QM {
                return;
            }
            self.index - 1
        } else if c == GT || self.fast_forward_to(GT) {
            self.index
        } else {
            return;
        };
        let value = self.slice(self.section_start, end);
        let name = instruction_name(&value, self.xml);
        self.dom_directive(format!("?{name}"), format!("?{value}"));
        self.state = State::Text;
        self.section_start = self.index + 1;
    }

    fn state_before_comment(&mut self, c: u16) {
        if c == DASH {
            self.state = State::InCommentLike;
            self.sequence = Some(Sequence::CommentEnd);
            self.sequence_index = if self.xml { 0 } else { 2 };
            self.section_start = self.index + 1;
        } else {
            self.state = State::InDeclaration;
        }
    }

    fn state_in_special_comment(&mut self, c: u16) {
        if c == GT || self.fast_forward_to(GT) {
            self.oncomment(self.section_start, self.index, 0);
            self.state = State::Text;
            self.section_start = self.index + 1;
        }
    }

    fn state_before_special_s(&mut self, c: u16) {
        let lower = c | 0x20;
        if lower == u16::from(b'c') {
            self.start_special(Sequence::ScriptEnd, 4);
        } else if lower == u16::from(b't') {
            self.start_special(Sequence::StyleEnd, 4);
        } else {
            self.state = State::InTagName;
            self.state_in_tag_name(c);
        }
    }

    fn state_before_special_t(&mut self, c: u16) {
        let lower = c | 0x20;
        if lower == u16::from(b'i') {
            self.start_special(Sequence::TitleEnd, 4);
        } else if lower == u16::from(b'e') {
            self.start_special(Sequence::TextareaEnd, 4);
        } else if lower == u16::from(b'm') {
            self.start_special(Sequence::XmpEnd, 4);
        } else {
            self.state = State::InTagName;
            self.state_in_tag_name(c);
        }
    }

    fn start_entity(&mut self) {
        self.base_state = self.state;
        self.state = State::InEntity;
        self.entity_start = self.index;
        self.decode_mode = if self.base_state == State::Text || self.base_state == State::InSpecialTag { DecodeMode::Legacy } else { DecodeMode::Attribute };
        self.decode_state = DecodeState::EntityStart;
        self.result = 0;
        self.tree_index = 0;
        self.excess = 1;
        self.consumed = 1;
        self.run_consumed = 0;
    }

    fn state_in_entity(&mut self) {
        let length = self.decode_write(self.index);
        if length >= 0 {
            self.state = self.base_state;
            if length == 0 {
                self.index -= 1;
            }
        } else {
            if self.index < self.len() && self.at(self.index) == AMP {
                self.state = self.base_state;
                self.index -= 1;
                return;
            }
            self.index = self.len() - 1;
        }
    }

    fn cleanup(&mut self) {
        if self.section_start != self.index {
            if self.state == State::Text || (self.state == State::InSpecialTag && self.sequence_index == 0) {
                self.ontext(self.section_start, self.index);
                self.section_start = self.index;
            } else if matches!(self.state, State::InAttributeValueDq | State::InAttributeValueSq | State::InAttributeValueNq) {
                self.onattribdata(self.section_start, self.index);
                self.section_start = self.index;
            }
        }
    }

    fn finish(&mut self) {
        if self.state == State::InEntity {
            self.decode_end();
            self.state = self.base_state;
        }
        self.handle_trailing_data();
        for _ in 0..self.stack.len() {
            self.dom_close();
        }
    }

    fn handle_trailing_data(&mut self) {
        let end = self.len();
        if self.section_start >= end {
            return;
        }
        match self.state {
            State::InCommentLike => {
                if self.sequence == Some(Sequence::CdataEnd) {
                    self.oncdata(self.section_start, end, 0);
                } else {
                    self.oncomment(self.section_start, end, 0);
                }
            }
            State::InTagName
            | State::BeforeAttributeName
            | State::BeforeAttributeValue
            | State::AfterAttributeName
            | State::InAttributeName
            | State::InAttributeValueSq
            | State::InAttributeValueDq
            | State::InAttributeValueNq
            | State::InClosingTagName => {}
            _ => self.ontext(self.section_start, end),
        }
    }

    fn emit_code_point(&mut self, code_point: u32, consumed: usize) {
        let consumed = isize::try_from(consumed).unwrap_or(0);
        let text = self.base_state == State::Text || self.base_state == State::InSpecialTag;
        if self.section_start < self.entity_start {
            if text {
                self.ontext(self.section_start, self.entity_start);
            } else {
                self.onattribdata(self.section_start, self.entity_start);
            }
        }
        self.section_start = self.entity_start + consumed;
        self.index = self.section_start - 1;
        if text {
            self.dom_text(&code_point_text(code_point).to_string());
        } else {
            self.attribvalue.push(code_point_text(code_point));
        }
    }

    fn decode_write(&mut self, offset: isize) -> i64 {
        let offset = usize::try_from(offset).unwrap_or(0);
        match self.decode_state {
            DecodeState::EntityStart => {
                if self.b.get(offset) == Some(&HASH) {
                    self.decode_state = DecodeState::NumericStart;
                    self.consumed += 1;
                    return self.numeric_start(offset + 1);
                }
                if self.xml {
                    for (name, value) in [("amp;", '&'), ("lt;", '<'), ("gt;", '>'), ("apos;", '\''), ("quot;", '"')] {
                        if self.b.get(offset..offset + name.len()).is_some_and(|s| s.iter().copied().eq(name.encode_utf16())) {
                            self.emit_code_point(value as u32, name.len() + 1);
                            return (name.len() + 1) as i64;
                        }
                    }
                    return 0;
                }
                self.decode_state = DecodeState::NamedEntity;
                self.named_entity(offset)
            }
            DecodeState::NumericStart => self.numeric_start(offset),
            DecodeState::NumericDecimal => self.numeric_decimal(offset),
            DecodeState::NumericHex => self.numeric_hex(offset),
            DecodeState::NamedEntity => self.named_entity(offset),
        }
    }

    fn numeric_start(&mut self, offset: usize) -> i64 {
        let Some(&c) = self.b.get(offset) else { return -1 };
        if (c | 0x20) == u16::from(b'x') {
            self.decode_state = DecodeState::NumericHex;
            self.consumed += 1;
            return self.numeric_hex(offset + 1);
        }
        self.decode_state = DecodeState::NumericDecimal;
        self.numeric_decimal(offset)
    }

    fn numeric_hex(&mut self, mut offset: usize) -> i64 {
        while let Some(&c) = self.b.get(offset) {
            if is_digit(c) || is_hex_letter(c) {
                let digit = if c <= u16::from(b'9') { c - u16::from(b'0') } else { (c | 0x20) - u16::from(b'a') + 10 };
                self.result = self.result.saturating_mul(16).saturating_add(u64::from(digit));
                self.consumed += 1;
                offset += 1;
            } else {
                return self.emit_numeric(c, 3);
            }
        }
        -1
    }

    fn numeric_decimal(&mut self, mut offset: usize) -> i64 {
        while let Some(&c) = self.b.get(offset) {
            if is_digit(c) {
                self.result = self.result.saturating_mul(10).saturating_add(u64::from(c - u16::from(b'0')));
                self.consumed += 1;
                offset += 1;
            } else {
                return self.emit_numeric(c, 2);
            }
        }
        -1
    }

    fn emit_numeric(&mut self, last: u16, expected_length: usize) -> i64 {
        if self.consumed <= expected_length || (self.xml && last != SEMI) {
            return 0;
        }
        if last == SEMI {
            self.consumed += 1;
        }
        let value = if self.xml && (128..=159).contains(&self.result) { self.result as u32 } else { replace_code_point(self.result) };
        self.emit_code_point(value, self.consumed);
        i64::try_from(self.consumed).unwrap_or(0)
    }

    fn named_entity(&mut self, mut offset: usize) -> i64 {
        let mut current = tree(self.tree_index);
        let mut value_length = (current & VALUE_LENGTH) >> 14;
        while offset < self.b.len() {
            if value_length == 0 && (current & FLAG13) != 0 {
                let run_length = usize::from((current & BRANCH_LENGTH) >> 7);
                if self.run_consumed == 0 {
                    let first = current & JUMP_TABLE;
                    if self.b[offset] != first {
                        return if self.result == 0 { 0 } else { self.emit_not_terminated() };
                    }
                    offset += 1;
                    self.excess += 1;
                    self.run_consumed += 1;
                }
                while self.run_consumed < run_length {
                    let Some(&c) = self.b.get(offset) else { return -1 };
                    let char_index = self.run_consumed - 1;
                    let packed = tree(self.tree_index + 1 + i64::try_from(char_index >> 1).unwrap_or(0));
                    let expected = if char_index.is_multiple_of(2) { packed & 0xff } else { (packed >> 8) & 0xff };
                    if c != expected {
                        self.run_consumed = 0;
                        return if self.result == 0 { 0 } else { self.emit_not_terminated() };
                    }
                    offset += 1;
                    self.excess += 1;
                    self.run_consumed += 1;
                }
                self.run_consumed = 0;
                self.tree_index += 1 + i64::try_from(run_length >> 1).unwrap_or(0);
                current = tree(self.tree_index);
                value_length = (current & VALUE_LENGTH) >> 14;
            }
            let Some(&c) = self.b.get(offset) else { break };
            if c == SEMI && value_length != 0 && (current & FLAG13) != 0 {
                return self.emit_named(self.tree_index, value_length, self.consumed + self.excess);
            }
            self.tree_index = determine_branch(current, self.tree_index + i64::from(value_length.max(1)), c);
            if self.tree_index < 0 {
                let silent = self.result == 0 || (self.decode_mode == DecodeMode::Attribute && (value_length == 0 || c == EQ || is_alphanumeric(c)));
                return if silent { 0 } else { self.emit_not_terminated() };
            }
            current = tree(self.tree_index);
            value_length = (current & VALUE_LENGTH) >> 14;
            if value_length != 0 {
                if c == SEMI {
                    return self.emit_named(self.tree_index, value_length, self.consumed + self.excess);
                }
                if (current & FLAG13) == 0 {
                    self.result = u64::try_from(self.tree_index).unwrap_or(0);
                    self.consumed += self.excess;
                    self.excess = 0;
                }
            }
            offset += 1;
            self.excess += 1;
        }
        -1
    }

    fn emit_not_terminated(&mut self) -> i64 {
        let result = i64::try_from(self.result).unwrap_or(0);
        let value_length = (tree(result) & VALUE_LENGTH) >> 14;
        self.emit_named(result, value_length, self.consumed);
        i64::try_from(self.consumed).unwrap_or(0)
    }

    fn emit_named(&mut self, result: i64, value_length: u16, consumed: usize) -> i64 {
        if value_length == 1 {
            self.emit_code_point(u32::from(tree(result) & !(VALUE_LENGTH | FLAG13)), consumed);
        } else {
            let first = tree(result + 1);
            let second = tree(result + 2);
            if value_length == 3 && (0xD800..0xDC00).contains(&first) && (0xDC00..0xE000).contains(&second) {
                let code_point = 0x10000 + ((u32::from(first) - 0xD800) << 10) + (u32::from(second) - 0xDC00);
                self.emit_code_point(code_point, consumed);
            } else {
                self.emit_code_point(u32::from(first), consumed);
                if value_length == 3 {
                    self.emit_code_point(u32::from(second), consumed);
                }
            }
        }
        i64::try_from(consumed).unwrap_or(0)
    }

    fn decode_end(&mut self) {
        match self.decode_state {
            DecodeState::NamedEntity => {
                if self.result != 0 && (self.decode_mode != DecodeMode::Attribute || i64::try_from(self.result).unwrap_or(-1) == self.tree_index) {
                    self.emit_not_terminated();
                }
            }
            DecodeState::NumericDecimal => {
                self.emit_numeric(0, 2);
            }
            DecodeState::NumericHex => {
                self.emit_numeric(0, 3);
            }
            DecodeState::NumericStart | DecodeState::EntityStart => {}
        }
    }

    fn ontext(&mut self, start: isize, end: isize) {
        let data = self.slice(start, end);
        self.dom_text(&data);
    }

    fn onopentagname(&mut self, start: isize, end: isize) {
        let name = self.name(start, end);
        self.emit_open_tag(name);
    }

    fn emit_open_tag(&mut self, name: String) {
        if !self.xml && let Some(closes) = implies_close(&name) {
            while self.stack.last().is_some_and(|top| closes.contains(&top.as_str())) {
                self.stack.pop();
                self.dom_close();
            }
        }
        if self.xml || !is_void(&name) {
            self.stack.push(name.clone());
            if !self.xml && is_foreign_context(&name) {
                self.foreign.push(true);
            } else if !self.xml && is_html_integration(&name) {
                self.foreign.push(false);
            }
        }
        self.tagname = name;
        self.attribs = Some(Vec::new());
        self.attrib_names.clear();
    }

    fn end_open_tag(&mut self) {
        if let Some(attribs) = self.attribs.take() {
            let name = self.tagname.clone();
            self.dom_open(name, attribs);
        }
        if !self.xml && is_void(&self.tagname) {
            self.dom_close();
        }
        self.tagname.clear();
    }

    fn onclosetag(&mut self, start: isize, end: isize) {
        let name = self.name(start, end);
        if !self.xml && (is_foreign_context(&name) || is_html_integration(&name)) {
            self.foreign.pop();
        }
        if self.xml || !is_void(&name) {
            if let Some(from_top) = self.stack.iter().rev().position(|open| *open == name) {
                for left in (0..=from_top).rev() {
                    self.stack.pop();
                    if left == 0 && let Some(element) = self.open.last_mut() {
                        element.ended = true;
                    }
                    self.dom_close();
                }
            } else if !self.xml && name == "p" {
                self.emit_open_tag("p".to_owned());
                self.close_current_tag();
            }
        } else if name == "br" {
            self.dom_open("br".to_owned(), Vec::new());
            self.dom_close();
        }
    }

    fn close_current_tag(&mut self) {
        let name = self.tagname.clone();
        self.end_open_tag();
        if self.stack.last() == Some(&name) {
            self.dom_close();
            self.stack.pop();
        }
    }

    fn onattribdata(&mut self, start: isize, end: isize) {
        let data = self.slice(start, end);
        self.attribvalue.push_str(&data);
    }

    fn onattribend(&mut self) {
        let value = std::mem::take(&mut self.attribvalue);
        if let Some(attribs) = self.attribs.as_mut()
            && self.attribname != "__proto__"
            && self.attrib_names.insert(self.attribname.clone())
        {
            attribs.push((self.attribname.clone(), value));
        }
    }

    fn oncomment(&mut self, start: isize, end: isize, offset: isize) {
        let data = self.slice(start, end - offset);
        self.dom_add(HtmlNode::Comment(data));
    }

    fn oncdata(&mut self, start: isize, end: isize, offset: isize) {
        let value = self.slice(start, end - offset);
        if self.xml {
            self.dom_add(HtmlNode::Text(value));
        } else {
            self.dom_add(HtmlNode::Comment(format!("[CDATA[{value}]]")));
        }
    }

    fn children(&mut self) -> &mut Vec<HtmlNode> {
        match self.open.last_mut() {
            Some(element) => &mut element.children,
            None => &mut self.root,
        }
    }

    fn dom_add(&mut self, node: HtmlNode) {
        self.children().push(node);
        self.last_text = false;
    }

    fn dom_text(&mut self, data: &str) {
        if self.last_text
            && let Some(HtmlNode::Text(text)) = self.children().last_mut()
        {
            text.push_str(data);
            return;
        }
        self.dom_add(HtmlNode::Text(data.to_owned()));
        self.last_text = true;
    }

    fn dom_directive(&mut self, name: String, data: String) {
        self.dom_add(HtmlNode::Directive { name, data });
    }

    fn dom_open(&mut self, name: String, attribs: Vec<(String, String)>) {
        let kind = match name.as_str() {
            "script" if !self.xml => ElementKind::Script,
            "style" if !self.xml => ElementKind::Style,
            _ => ElementKind::Tag,
        };
        self.last_text = false;
        self.open.push(HtmlElement { name, kind, attribs, children: Vec::new(), ended: false });
    }

    fn dom_close(&mut self) {
        self.last_text = false;
        if let Some(element) = self.open.pop() {
            self.children().push(HtmlNode::Element(element));
        }
    }
}

fn is_text_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n' | '\u{000C}' | '\u{200B}')
}

#[derive(Default)]
struct Inline {
    lines: Vec<Vec<String>>,
    words: Vec<String>,
    stashed_space: bool,
}

impl Inline {
    fn concat_word(&mut self, word: String) {
        match self.words.pop() {
            Some(last) if !last.is_empty() => self.words.push(last + &word),
            _ => self.words.push(word),
        }
    }

    fn start_new_line(&mut self, count: usize) {
        self.lines.push(std::mem::take(&mut self.words));
        for _ in 1..count {
            self.lines.push(Vec::new());
        }
    }

    fn is_empty(&self) -> bool {
        self.lines.is_empty() && self.words.is_empty()
    }

    fn clear(&mut self) {
        self.lines.clear();
        self.words.clear();
    }

    fn text(&self) -> String {
        self.lines.iter().chain(std::iter::once(&self.words)).map(|words| words.join(" ")).collect::<Vec<_>>().join("\n")
    }
}

enum ItemKind {
    Block,
    List { max_prefix: usize, inter_row: usize },
    ListItem { prefix: String },
}

struct Item {
    kind: ItemKind,
    leading: usize,
    inline: Inline,
    raw: String,
    stashed: usize,
    pre: bool,
}

impl Item {
    fn text(&self) -> String {
        if self.inline.is_empty() { self.raw.clone() } else { format!("{}{}", self.raw, self.inline.text()) }
    }

    fn into_text(mut self) -> String {
        if !self.inline.is_empty() {
            let inline = self.inline.text();
            self.raw.push_str(&inline);
        }
        std::mem::take(&mut self.raw)
    }

    fn add_text(&mut self, text: String, leading: usize, trailing: usize) {
        if !self.inline.is_empty() {
            let inline = self.inline.text();
            self.raw.push_str(&inline);
        }
        let breaks = self.stashed.max(leading);
        self.inline.clear();
        if self.raw.is_empty() {
            self.raw = text;
            self.leading = breaks;
        } else {
            self.raw.push_str(&"\n".repeat(breaks));
            self.raw.push_str(&text);
        }
        self.stashed = trailing;
    }
}

enum Transform {
    Upper,
    Collect(usize),
}

enum Task<'d> {
    Node(&'d HtmlNode, Option<&'d str>),
    Leave,
    CloseBlock { trailing: usize, quote: bool, upper: bool },
    AnchorEnd { at: usize, href: &'d str },
    ListItem { node: &'d HtmlNode, list: &'d str, prefix: String },
    CloseListItem,
    CloseList { edge: usize },
}

struct Builder<'o> {
    options: &'o HtmlTextOptions<'o>,
    email: bool,
    shown: bool,
    items: Vec<Item>,
    transforms: Vec<Transform>,
    collected: Vec<String>,
    depth: usize,
}

impl<'o> Builder<'o> {
    fn new(options: &'o HtmlTextOptions<'o>, email: bool) -> Self {
        let root = Item { kind: ItemKind::Block, leading: 1, inline: Inline::default(), raw: String::new(), stashed: 0, pre: false };
        Self { options, email, shown: false, items: vec![root], transforms: Vec::new(), collected: Vec::new(), depth: 0 }
    }

    fn top(&mut self) -> &mut Item {
        let last = self.items.len() - 1;
        &mut self.items[last]
    }

    fn text(&self) -> String {
        self.items.first().map(Item::text).unwrap_or_default()
    }

    fn transform(&mut self, word: &str) -> String {
        let mut word = word.to_owned();
        for transform in self.transforms.iter().rev() {
            match transform {
                Transform::Upper => word = word.to_uppercase(),
                Transform::Collect(at) => {
                    if !word.is_empty()
                        && let Some(text) = self.collected.get_mut(*at)
                    {
                        text.push_str(&word);
                    }
                }
            }
        }
        word
    }

    fn add_line_break(&mut self) {
        let top = self.top();
        if top.pre {
            top.raw.push('\n');
        } else {
            top.inline.start_new_line(1);
        }
    }

    fn add_inline(&mut self, text: &str, no_transform: bool) {
        let top = self.top();
        if top.pre {
            top.raw.push_str(text);
            return;
        }
        if text.is_empty() || (top.stashed > 0 && text.chars().all(is_text_space)) {
            return;
        }
        if top.stashed > 0 {
            let count = top.stashed;
            top.inline.start_new_line(count);
        }
        let words: Vec<String> = text.split(is_text_space).filter(|word| !word.is_empty()).map(|word| if no_transform { word.to_owned() } else { self.transform(word) }).collect();
        let leading = text.starts_with(is_text_space);
        let trailing = text.ends_with(is_text_space);
        let top = self.top();
        let stashed_space = top.inline.stashed_space;
        let any = !words.is_empty();
        for (at, word) in words.into_iter().enumerate() {
            if at == 0 && !(stashed_space || leading) {
                top.inline.concat_word(word);
            } else {
                top.inline.words.push(word);
            }
        }
        top.inline.stashed_space = (stashed_space && !any) || trailing;
        top.stashed = 0;
    }

    fn open_block(&mut self, leading: usize, pre: bool) {
        let pre = pre || self.top().pre;
        self.items.push(Item { kind: ItemKind::Block, leading, inline: Inline::default(), raw: String::new(), stashed: 0, pre });
    }

    fn close_block(&mut self, trailing: usize, quote: bool) {
        let Some(block) = self.items.pop() else { return };
        let (leading, stashed) = (block.leading, block.stashed);
        let mut text = block.into_text();
        if quote {
            text = text.trim_matches('\n').split('\n').map(|line| format!("> {line}")).collect::<Vec<_>>().join("\n");
        }
        self.top().add_text(text, leading, stashed.max(trailing));
    }

    fn walk<'d>(&mut self, nodes: &[(&'d HtmlNode, Option<&'d str>)]) -> Result<(), HtmlTextError> {
        let mut tasks: Vec<Task<'d>> = nodes.iter().rev().map(|(node, parent)| Task::Node(node, *parent)).collect();
        while let Some(task) = tasks.pop() {
            match task {
                Task::Node(HtmlNode::Text(data), _) => self.add_inline(data, false),
                Task::Node(HtmlNode::Element(element), parent) if element.kind == ElementKind::Tag => self.enter(element, parent, &mut tasks)?,
                Task::Node(..) => {}
                Task::Leave => self.depth -= 1,
                Task::CloseBlock { trailing, quote, upper } => {
                    if upper {
                        self.transforms.pop();
                    }
                    self.close_block(trailing, quote);
                }
                Task::AnchorEnd { at, href } => {
                    self.transforms.pop();
                    let text = self.collected.get(at).cloned().unwrap_or_default();
                    self.collected.truncate(at);
                    if !(self.email && text == href) {
                        let shown = if text.is_empty() { href.to_owned() } else if self.email { format!(" {href}") } else { format!(" [{href}]") };
                        self.add_inline(&shown, true);
                    }
                }
                Task::ListItem { node, list, prefix } => {
                    let pre = self.top().pre;
                    self.items.push(Item { kind: ItemKind::ListItem { prefix }, leading: 1, inline: Inline::default(), raw: String::new(), stashed: 0, pre });
                    tasks.push(Task::CloseListItem);
                    tasks.push(Task::Node(node, Some(list)));
                }
                Task::CloseListItem => self.close_list_item(),
                Task::CloseList { edge } => {
                    if let Some(list) = self.items.pop() {
                        let leading = list.leading;
                        let text = list.into_text();
                        if !text.is_empty() {
                            self.top().add_text(text, leading, edge);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn enter<'d>(&mut self, element: &'d HtmlElement, parent: Option<&'d str>, tasks: &mut Vec<Task<'d>>) -> Result<(), HtmlTextError> {
        if self.depth >= MAX_DEPTH {
            return Err(too_deep());
        }
        self.depth += 1;
        tasks.push(Task::Leave);
        let name = element.name.as_str();
        let hidden = || element.attr("style").is_some_and(|css| css.split_whitespace().collect::<String>().to_ascii_lowercase().contains("display:none"));
        if self.options.skip.contains(&name) || (self.shown && hidden()) {
            return Ok(());
        }
        let children = |tasks: &mut Vec<Task<'d>>| tasks.extend(element.children.iter().rev().map(|child| Task::Node(child, Some(name))));
        match name {
            "a" => {
                let href = if self.options.ignore_href {
                    ""
                } else {
                    let raw = element.attr("href").unwrap_or_default();
                    let href = raw.strip_prefix("mailto:").unwrap_or(raw);
                    if href.starts_with('#') { "" } else { href }
                };
                if !href.is_empty() {
                    let at = self.collected.len();
                    self.collected.push(String::new());
                    self.transforms.push(Transform::Collect(at));
                    tasks.push(Task::AnchorEnd { at, href });
                }
                children(tasks);
            }
            "tr" if self.email => {
                self.open_block(2, false);
                tasks.push(Task::CloseBlock { trailing: 2, quote: false, upper: false });
                children(tasks);
            }
            "article" | "aside" | "div" | "footer" | "form" | "header" | "main" | "nav" | "section" | "p" | "table" | "blockquote" | "pre" => {
                let edge = match name {
                    "p" if self.email => 1,
                    "p" | "table" | "blockquote" | "pre" => 2,
                    _ => 1,
                };
                self.open_block(edge, name == "pre");
                tasks.push(Task::CloseBlock { trailing: edge, quote: name == "blockquote", upper: false });
                children(tasks);
            }
            "br" => self.add_line_break(),
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                let leading = if self.email { 1 } else if matches!(name, "h1" | "h2" | "h3") { 3 } else { 2 };
                self.open_block(leading, false);
                if !self.email {
                    self.transforms.push(Transform::Upper);
                }
                tasks.push(Task::CloseBlock { trailing: if self.email { 1 } else { 2 }, quote: false, upper: !self.email });
                children(tasks);
            }
            "hr" => {
                self.open_block(2, false);
                self.add_inline(&"-".repeat(40), false);
                self.close_block(2, false);
            }
            "img" if self.email => {
                let alt = js::trim(element.attr("alt").unwrap_or_default());
                if !alt.is_empty() {
                    self.add_inline(&format!("[{alt}]"), false);
                }
            }
            "img" => {
                let alt = element.attr("alt").unwrap_or_default();
                let src = element.attr("src").unwrap_or_default();
                let text = if src.is_empty() {
                    alt.to_owned()
                } else if alt.is_empty() {
                    format!("[{src}]")
                } else {
                    format!("{alt} [{src}]")
                };
                self.add_inline(&text, true);
            }
            "ol" | "ul" => self.list(element, parent, tasks)?,
            "wbr" => {}
            _ => children(tasks),
        }
        Ok(())
    }

    fn list<'d>(&mut self, element: &'d HtmlElement, parent: Option<&str>, tasks: &mut Vec<Task<'d>>) -> Result<(), HtmlTextError> {
        let nested = parent == Some("li");
        let ordered = element.name == "ol";
        let mut next = js::number(element.attr("start").filter(|start| !start.is_empty()).unwrap_or("1"));
        let kind = element.attr("type").unwrap_or("1");
        let mut items: Vec<(&HtmlNode, String)> = Vec::new();
        let mut max_prefix = 0;
        for child in &element.children {
            if let HtmlNode::Text(data) = child
                && data.chars().all(js::is_space)
            {
                continue;
            }
            if !matches!(child, HtmlNode::Element(item) if item.name == "li") {
                items.push((child, String::new()));
                continue;
            }
            let prefix = if ordered {
                let index = list_index(next, kind)?;
                next += 1.0;
                format!(" {index}. ")
            } else {
                " * ".to_owned()
            };
            let prefix = if nested { js::trim_start(&prefix).to_owned() } else { prefix };
            max_prefix = max_prefix.max(js::len16(&prefix));
            items.push((child, prefix));
        }
        if items.is_empty() {
            return Ok(());
        }
        let edge = if nested { 1 } else { 2 };
        let pre = self.top().pre;
        self.items.push(Item { kind: ItemKind::List { max_prefix, inter_row: 1 }, leading: edge, inline: Inline::default(), raw: String::new(), stashed: 0, pre });
        tasks.push(Task::CloseList { edge });
        tasks.extend(items.into_iter().rev().map(|(node, prefix)| Task::ListItem { node, list: element.name.as_str(), prefix }));
        Ok(())
    }

    fn close_list_item(&mut self) {
        let Some(item) = self.items.pop() else { return };
        let ItemKind::ListItem { prefix } = &item.kind else { return };
        let list = self.top();
        let ItemKind::List { max_prefix, inter_row } = list.kind else { return };
        let width = js::len16(prefix).max(max_prefix);
        let padded = format!("{prefix}{}", " ".repeat(width - js::len16(prefix)));
        let (leading, stashed) = (item.leading, item.stashed);
        let text = format!("{padded}{}", item.into_text().replace('\n', &format!("\n{}", " ".repeat(width))));
        list.add_text(text, leading, stashed.max(inter_row));
    }
}

fn to_int32(value: f64) -> i64 {
    if !value.is_finite() {
        return 0;
    }
    let wrapped = value.trunc().rem_euclid(4_294_967_296.0);
    let wrapped = if wrapped >= 2_147_483_648.0 { wrapped - 4_294_967_296.0 } else { wrapped };
    wrapped as i64
}

fn char_code(value: f64) -> char {
    let unit = if value.is_finite() { value.trunc().rem_euclid(65_536.0) as u32 } else { 0 };
    char::from_u32(unit).unwrap_or('\u{FFFD}')
}

fn letters(mut number: f64, base: char) -> String {
    let mut digits = Vec::new();
    loop {
        number -= 1.0;
        digits.push(number % 26.0);
        number = to_int32(number / 26.0) as f64;
        if number <= 0.0 {
            break;
        }
    }
    digits.iter().rev().map(|digit| char_code(f64::from(u32::from(base)) + digit)).collect()
}

enum JsValue {
    Text(String),
    Undefined,
}

fn add(left: JsValue, right: JsValue) -> String {
    match (left, right) {
        (JsValue::Text(a), JsValue::Text(b)) => a + &b,
        (JsValue::Text(a), JsValue::Undefined) => a + "undefined",
        (JsValue::Undefined, JsValue::Text(b)) => format!("undefined{b}"),
        (JsValue::Undefined, JsValue::Undefined) => "NaN".to_owned(),
    }
}

fn roman(number: f64) -> Result<String, HtmlTextError> {
    const ONES: [&str; 4] = ["I", "X", "C", "M"];
    const FIVES: [&str; 3] = ["V", "L", "D"];
    let one = |at: usize| ONES.get(at).map_or(JsValue::Undefined, |s| JsValue::Text((*s).to_owned()));
    let five = |at: usize| FIVES.get(at).map_or(JsValue::Undefined, |s| JsValue::Text((*s).to_owned()));
    let mut parts = Vec::new();
    for (at, c) in js::number_string(number).chars().rev().enumerate() {
        let digit = c.to_digit(10).map(f64::from);
        let below_four = digit.is_some_and(|v| v % 5.0 < 4.0);
        let part = if below_four {
            let v = digit.unwrap_or(0.0);
            let left = if v < 5.0 { JsValue::Text(String::new()) } else { five(at) };
            let JsValue::Text(unit) = one(at) else {
                return Err(HtmlTextError("Cannot read properties of undefined (reading 'repeat')".to_owned()));
            };
            add(left, JsValue::Text(unit.repeat((v % 5.0) as usize)))
        } else {
            let under_five = digit.is_some_and(|v| v < 5.0);
            add(one(at), if under_five { five(at) } else { one(at + 1) })
        };
        parts.push(part);
    }
    Ok(parts.iter().rev().map(String::as_str).collect())
}

fn list_index(number: f64, kind: &str) -> Result<String, HtmlTextError> {
    Ok(match kind {
        "a" => letters(number, 'a'),
        "A" => letters(number, 'A'),
        "i" => roman(number)?.to_lowercase(),
        "I" => roman(number)?,
        _ => js::number_string(number),
    })
}
