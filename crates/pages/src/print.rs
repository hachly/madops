// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod billing;
mod certificate;
mod prose;
mod signature;

use std::borrow::Cow;
use std::cell::Cell;

use madops_base::js::date_parse;
use madops_base::json::js_number;
use madops_base::seams::declared::sites::Filled;
use madops_base::seams::pages::{PropType, RenderError, SandboxRefusal, Tokens, style_safe};
use madops_base::shared::js::trim;
use madops_base::shared::words::{long_date, words as said};
use serde_json::{Value, json};

use crate::fonts::standard_text as words;
use crate::render::PrintJob;

const PAGE_WIDTH: f64 = 595.28;
const PROSE_SIDE: u32 = 56;
const GREY: &str = "#6b7280";
const LINE: &str = "#e5e7eb";
const MUTED: &str = "#374151";

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

fn list(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

fn string<'a>(value: &'a Value, fallback: &'a str) -> Cow<'a, str> {
    match value {
        Value::String(s) => Cow::Borrowed(s),
        Value::Number(n) => Cow::Owned(js_number(n.as_f64().unwrap_or_default())),
        _ => Cow::Borrowed(fallback),
    }
}

fn colour(value: &Value, fallback: &str) -> String {
    if style_safe(PropType::Colour, None, value) { trim(text(value)).to_ascii_lowercase() } else { fallback.to_owned() }
}

fn font(family: &str) -> &'static str {
    let name = family.to_lowercase();
    if name.contains("mono") || name.contains("courier") || name.contains("consol") {
        "Courier"
    } else if (name.contains("serif") && !name.contains("sans")) || name.contains("times") || name.contains("georgia") || name.contains("garamond") {
        "Times"
    } else {
        "Helvetica"
    }
}

fn rule(width: f64, weight: f64, colour: &str) -> Value {
    json!({"canvas":[{"type":"line","x1":0,"y1":0,"x2":width,"y2":0,"lineWidth":weight,"lineColor":colour}]})
}

fn stack(blocks: Vec<Value>) -> Value {
    let mut block = json!({});
    block["stack"] = Value::Array(blocks);
    block
}

fn prop<'a>(c: &'a Filled, key: &str) -> &'a Value {
    c.props.get(key).unwrap_or(&Value::Null)
}

pub(crate) fn pages_at_least(body: &[Filled]) -> u32 {
    fn breaks(body: &[Filled]) -> u32 {
        body.iter()
            .map(|c| {
                breaks(&c.children)
                    + match c.type_.as_str() {
                        "page-break" => 1,
                        "prose" => prose::breaks(prop(c, "doc")),
                        _ => 0,
                    }
            })
            .sum()
    }
    1 + breaks(body)
}

fn has_prose(body: &[Filled]) -> bool {
    body.iter().any(|c| c.type_ == "prose" || has_prose(&c.children))
}

struct Job<'a> {
    language: &'static str,
    tokens: &'a Tokens,
    data: &'a Value,
    memory_mb: u64,
    available: Cell<u64>,
}

impl<'a> Job<'a> {
    fn new(job: &'a PrintJob, memory_mb: u64) -> Self {
        Self { language: job.language, tokens: &job.tokens, data: &job.data, memory_mb, available: Cell::new(memory_mb.saturating_mul(1024 * 1024)) }
    }

    fn say(&self, key: &str, values: &[(&str, &str)]) -> String {
        said(self.language, &format!("server.pdf.{key}"), values)
    }

    fn day(&self, at: &Value) -> Option<String> {
        date_parse(at.as_str()?).map(|at| long_date(self.language, at))
    }

    fn page_number(&self, current: u32, count: u32) -> Value {
        words(&self.say("page", &[("page", &current.to_string()), ("pages", &count.to_string())]))
    }

    fn reserve(&self, bytes: usize) -> Result<(), RenderError> {
        let left = self.available.get().checked_sub(bytes as u64).ok_or_else(|| SandboxRefusal::new(format!("The render passed the memory limit of {} MB.", self.memory_mb)))?;
        self.available.set(left);
        Ok(())
    }

    fn text_colour(&self) -> &str {
        self.tokens.colour_text.as_deref().unwrap_or("#1f2937")
    }

    fn primary(&self) -> &str {
        self.tokens.colour_primary.as_deref().unwrap_or("#2563eb")
    }

    fn body_font(&self) -> &'static str {
        font(self.tokens.font_body.as_deref().unwrap_or(""))
    }

    fn blocks<'b>(&self, children: impl IntoIterator<Item = &'b Filled>, page: Option<(u32, u32)>) -> Result<Vec<Value>, RenderError> {
        let mut out = Vec::new();
        for c in children {
            if let Some(block) = self.block(c, page)? {
                out.push(block);
            }
        }
        Ok(out)
    }

    fn block(&self, c: &Filled, page: Option<(u32, u32)>) -> Result<Option<Value>, RenderError> {
        let p = |key: &str| prop(c, key);
        let align = match text(p("align")) {
            "center" => "center",
            "right" => "right",
            _ => "left",
        };
        let block = match c.type_.as_str() {
            "section" => {
                let mut part = stack(self.blocks(&c.children, page)?);
                part["margin"] = json!([0, 0, 0, p("padding").as_f64().unwrap_or(8.0)]);
                part
            }
            "columns" => {
                let mut columns = Vec::new();
                for child in &c.children {
                    let items = if child.type_ == "column" { child.children.as_slice() } else { std::slice::from_ref(child) };
                    let mut column = stack(self.blocks(items, page)?);
                    column["width"] = json!("*");
                    columns.push(column);
                }
                let mut part = json!({"columnGap":p("gap").as_f64().unwrap_or(16.0)});
                part["columns"] = Value::Array(columns);
                part
            }
            "column" => stack(self.blocks(&c.children, page)?),
            "heading" | "text" => {
                let heading = c.type_ == "heading";
                let family = if heading { &self.tokens.font_heading } else { &self.tokens.font_body };
                let mut part = json!({
                    "text":words(&string(p("text"),"")),
                    "color":colour(p("colour"),self.text_colour()),
                    "font":font(&string(p("font"),family.as_deref().unwrap_or(""))),
                    "alignment":align,
                    "margin":[0,if heading {2} else {0},0,6],
                });
                if heading {
                    let level = p("level").as_f64().unwrap_or(1.0).round().clamp(1.0, 3.0) as usize;
                    part["fontSize"] = json!([18, 14, 12][level - 1]);
                    part["bold"] = json!(true);
                }
                part
            }
            "image" => {
                let src = text(p("src"));
                if !src.starts_with("data:image/") {
                    return Ok(None);
                }
                json!({"image":src,"fit":[p("width").as_f64().unwrap_or(515.0).min(515.0),400],"margin":[0,4,0,8]})
            }
            "divider" => {
                let mut part = rule(515.0, 0.75, &colour(p("colour"), self.tokens.colour_accent.as_deref().unwrap_or(LINE)));
                part["margin"] = json!([0, 6, 0, 6]);
                part
            }
            "spacer" => json!({"text":"","margin":[0,p("height").as_f64().unwrap_or(16.0).min(400.0),0,0]}),
            "page-break" => json!({"text":"","pageBreak":"after"}),
            "page-number" => {
                let Some((current, count)) = page else { return Ok(None) };
                json!({"text":self.page_number(current,count),"fontSize":9,"color":GREY,"alignment":align})
            }
            "line-items" => self.line_items()?,
            "totals" => return self.totals(),
            "field" => {
                let Some(value) = p("value").as_str() else { return Ok(None) };
                json!({"columns":[{"width":160,"text":words(&string(p("label"),"")),"color":GREY},{"width":"*","text":words(value)}],"margin":[0,0,0,4]})
            }
            "signature" | "initials" | "signed-date" => self.sign_line(&c.type_, &string(p("signer"), ""))?,
            "prose" => self.prose(prop(c, "doc"))?,
            _ => {
                let children = self.blocks(&c.children, page)?;
                if children.is_empty() {
                    return Ok(None);
                }
                stack(children)
            }
        };
        Ok(Some(block))
    }
}

struct Page<'a> {
    title: &'a str,
    header: Option<&'a Filled>,
    footer: Option<&'a Filled>,
    prose: bool,
    side: u32,
    width: f64,
}

impl<'a> Page<'a> {
    fn new(body: &'a [Filled], title: &'a str) -> Self {
        let header = body.iter().find(|c| c.type_ == "page-header");
        let footer = body.iter().find(|c| c.type_ == "page-footer");
        let prose = has_prose(body);
        let side = if prose { PROSE_SIDE } else { 40 };
        Self { title, header, footer, prose, side, width: PAGE_WIDTH - 2.0 * f64::from(side) }
    }

    fn repeat(&self, job: &Job<'_>, current: u32, count: u32) -> Result<(Value, Value), RenderError> {
        let side = self.side;
        let part = |c: &Filled, top: u32| -> Result<Value, RenderError> {
            let mut block = stack(job.blocks(&c.children, Some((current, count)))?);
            block["margin"] = json!([side, top, side, 0]);
            Ok(block)
        };
        let header = if let Some(c) = self.header {
            part(c, 24)?
        } else if self.prose {
            let mut line = rule(self.width, 0.5, LINE);
            line["margin"] = json!([0, 4, 0, 0]);
            json!({"stack":[{"text":words(self.title),"fontSize":8,"color":GREY},line],"margin":[side,30,side,0]})
        } else {
            Value::Null
        };
        let footer = if let Some(c) = self.footer {
            part(c, 12)?
        } else if self.prose {
            json!({"text":job.page_number(current,count),"fontSize":8,"color":GREY,"alignment":"right","margin":[side,22,side,0]})
        } else {
            Value::Null
        };
        Ok((header, footer))
    }
}

pub(crate) fn repeat(job: &PrintJob, current: u32, count: u32, memory_mb: u64) -> Result<(Value, Value), RenderError> {
    Page::new(&job.body, &job.title).repeat(&Job::new(job, memory_mb), current, count)
}

pub(crate) fn definition(print: &PrintJob, current: u32, count: u32, memory_mb: u64) -> Result<Value, RenderError> {
    let PrintJob { body, title, data, .. } = print;
    let page = Page::new(body, title);
    let job = Job::new(print, memory_mb);
    let (header, footer) = page.repeat(&job, current, count)?;
    let mut parts: Vec<_> = body.iter().filter(|c| !matches!(c.type_.as_str(), "page-header" | "page-footer")).collect();
    while parts.last().is_some_and(|c| c.type_ == "page-break") {
        parts.pop();
    }
    let mut content = job.blocks(parts, None)?;
    if !data["certificate"].is_null() {
        content.extend(certificate::page(&job, &data["certificate"], page.width));
    }
    let top = if page.header.is_some() {
        96
    } else if page.prose {
        68
    } else {
        40
    };
    let bottom = if page.footer.is_some() {
        64
    } else if page.prose {
        56
    } else {
        40
    };
    let mut result = json!({
        "info":{"title":title,"producer":"pdfmake","creator":"pdfmake"},
        "language":job.language,
        "pageSize":"A4",
        "pageMargins":[page.side,top,page.side,bottom],
        "defaultStyle":{"font":job.body_font(),"fontSize":10,"color":job.text_colour()},
    });
    if !header.is_null() {
        result["header"] = header;
    }
    result["footer"] = footer;
    result["content"] = Value::Array(content);
    Ok(result)
}
