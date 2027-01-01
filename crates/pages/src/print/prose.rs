// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::seams::pages::{Fillable, fillables_in};
use madops_base::shared::js::is_space;
use madops_base::shared::words::{only_left_to_right, right_to_left};
use madops_base::z::JsRegex;
use serde_json::{Value, json};

use super::signature::IMAGE;
use super::{GREY, Job, PAGE_WIDTH, PROSE_SIDE, RenderError, font, list, rule, stack, text, trim};
use crate::fonts::standard_runs;

const RULE: &str = "#d1d5db";
const BODY: f64 = 10.5;
const LINE_HEIGHT: f64 = 1.3;
const AFTER: u32 = 8;
static LINK: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::with_flags(r#"^(https?:\/\/|mailto:|tel:)[^\s<>"]+$"#, "i"));

fn children(node: &Value) -> &[Value] {
    list(&node["content"])
}

pub(super) fn breaks(value: &Value) -> u32 {
    u32::from(value["type"] == "pageBreak") + children(value).iter().map(breaks).sum::<u32>()
}

fn tick_box(checked: bool) -> Value {
    let canvas = if checked {
        json!([
            {"type":"rect","x":0,"y":0.4,"w":9.5,"h":9.5,"r":2,"color":"#1f2937"},
            {"type":"polyline","points":[{"x":2.3,"y":0.4+4.9},{"x":4.1,"y":0.4+6.9},{"x":7.3,"y":0.4+2.7}],"lineWidth":1.4,"lineColor":"#ffffff","lineCap":"round"},
        ])
    } else {
        json!([{"type":"rect","x":0.4,"y":0.8,"w":8.7,"h":8.7,"r":2,"color":"#ffffff","lineWidth":0.8,"lineColor":GREY}])
    };
    json!({"width":15.5,"canvas":canvas})
}

fn inline(job: &Job, field: &Fillable, done: &Value) -> Value {
    let kind = field.kind.as_ref().and_then(Value::as_str).unwrap_or("text");
    let answer = if kind == "date" { job.day(&done["at"]).unwrap_or_default() } else { trim(text(&done["text"])).to_owned() };
    if !answer.is_empty() {
        let mut said = standard_runs(&answer);
        if right_to_left(job.language) && only_left_to_right(&answer) {
            said.insert(0, json!({"text":"\u{200e}"}));
        }
        return json!({"text":said,"decoration":"underline","decorationColor":RULE});
    }
    let label = match trim(&field.label) {
        "" => job.say(
            match kind {
                "date" => "dateSigned",
                "dropdown" => "choice",
                "signature" | "initials" | "checkbox" => kind,
                _ => "text",
            },
            &[],
        ),
        label => label.to_owned(),
    };
    json!({"text":standard_runs(&format!("[{label} ({})]",field.role)),"color":GREY})
}

fn marked_runs(job: &Job, out: &mut Vec<Value>, node: &Value, value: &str) -> Result<(), RenderError> {
    let mut style = json!({});
    let mut decoration = None;
    for mark in list(&node["marks"]) {
        match text(&mark["type"]) {
            "bold" => style["bold"] = json!(true),
            "italic" => style["italics"] = json!(true),
            "underline" => {
                decoration.get_or_insert("underline");
            }
            "strike" => {
                decoration.get_or_insert("lineThrough");
            }
            "link" if LINK.test(text(&mark["attrs"]["href"])) => {
                style["link"] = mark["attrs"]["href"].clone();
                style["color"] = json!(job.primary());
                decoration.get_or_insert("underline");
            }
            _ => {}
        }
    }
    if let Some(decoration) = decoration {
        style["decoration"] = json!(decoration);
    }
    let parts = standard_runs(value);
    if parts.iter().all(|r| r["font"].is_null()) {
        style["text"] = json!(value);
        out.push(style);
    } else {
        job.reserve(parts.len().saturating_mul(text(&style["link"]).len() + 512))?;
        for mut part in parts {
            if let (Some(map), Some(style)) = (part.as_object_mut(), style.as_object()) {
                map.extend(style.clone());
            }
            out.push(part);
        }
    }
    Ok(())
}

struct Line<'a> {
    out: Vec<Value>,
    words: Vec<Value>,
    checkbox: Option<(String, bool)>,
    base: Value,
    align: &'a str,
}

impl Line<'_> {
    fn flush(&mut self, tight: bool) {
        let mut words = std::mem::take(&mut self.words);
        let mut part = self.base.clone();
        if let Some((label, checked)) = self.checkbox.take() {
            let label = trim(&label);
            if !label.is_empty() {
                let mut prefix = vec![json!({"text":standard_runs(label)})];
                if let Some(first) = words.first()
                    && !text(&first["text"]).starts_with(is_space)
                {
                    prefix.push(json!({"text":" "}));
                }
                prefix.append(&mut words);
                words = prefix;
            }
            let mut content = json!({"width":"*","alignment":self.align});
            content["text"] = if words.is_empty() { json!(" ") } else { Value::Array(words) };
            part["columns"] = Value::Array(vec![tick_box(checked), content]);
            part["columnGap"] = json!(0);
        } else {
            if words.iter().all(|w| w["text"].as_str().is_some_and(|said| trim(said).is_empty())) {
                return;
            }
            part["text"] = Value::Array(words);
            part["alignment"] = json!(self.align);
        }
        if tight {
            part["margin"] = json!([0, 0, 0, 0]);
        }
        self.out.push(part);
    }
}

fn clear_last_margin(blocks: &mut [Value]) {
    if let Some(last) = blocks.last_mut() {
        last["margin"] = json!([0, 0, 0, 0]);
    }
}

impl Job<'_> {
    fn line_blocks(&self, node: &Value, base: Value) -> Result<Vec<Value>, RenderError> {
        let align = match text(&node["attrs"]["textAlign"]) {
            a @ ("center" | "right" | "justify") => a,
            _ => "left",
        };
        let mut line = Line { out: Vec::new(), words: Vec::new(), checkbox: None, base, align };
        for child in children(node) {
            match text(&child["type"]) {
                "fillable" => {
                    let Some(f) = fillables_in(child).into_iter().next() else { continue };
                    let done = &self.data["fields"][&f.id];
                    match f.kind.as_ref().and_then(Value::as_str) {
                        Some(kind @ ("signature" | "initials")) => {
                            line.flush(true);
                            line.out.push(self.signature(kind == "initials", done, &f.role, &f.label)?);
                        }
                        Some("checkbox") => {
                            line.flush(true);
                            line.checkbox = Some((f.label, done["checked"] == true));
                        }
                        _ => line.words.push(inline(self, &f, done)),
                    }
                }
                "hardBreak" => line.words.push(json!({"text":"\n"})),
                "text" => {
                    if let Some(value) = child["text"].as_str() {
                        marked_runs(self, &mut line.words, child, value)?;
                    }
                }
                _ => {}
            }
        }
        line.flush(false);
        if line.out.is_empty() {
            line.base["text"] = json!(" ");
            line.out.push(line.base);
        }
        Ok(line.out)
    }

    fn table_block(&self, node: &Value, width: f64) -> Result<Option<Value>, RenderError> {
        let rows: Vec<_> = children(node).iter().filter(|r| r["type"] == "tableRow").collect();
        let mut grid = vec![Vec::<Value>::new(); rows.len()];
        let mut columns = 0;
        for (r, row) in rows.iter().enumerate() {
            let mut c = 0;
            for cell in children(row) {
                while grid[r].get(c).is_some_and(|v| !v.is_null()) {
                    c += 1;
                }
                let span = |key: &str| cell["attrs"][key].as_f64().unwrap_or(1.0).clamp(1.0, 20.0) as usize;
                let across = span("colspan");
                let down = span("rowspan").min(rows.len() - r);
                let end = c + across;
                if end > columns {
                    self.reserve((end - columns).saturating_mul(rows.len()).saturating_mul(256))?;
                    columns = end;
                }
                let mut kids = self.prose_blocks(children(cell), (width / 2.0).max(40.0), 0)?;
                clear_last_margin(&mut kids);
                if kids.is_empty() {
                    kids.push(json!({"text":" "}));
                }
                let mut block = stack(kids);
                if cell["type"] == "tableHeader" {
                    block["fillColor"] = json!("#f3f4f6");
                    block["bold"] = json!(true);
                }
                if across > 1 {
                    block["colSpan"] = json!(across);
                }
                if down > 1 {
                    block["rowSpan"] = json!(down);
                }
                for line in &mut grid[r..r + down] {
                    if line.len() < end {
                        line.resize(end, Value::Null);
                    }
                    for value in &mut line[c..end] {
                        *value = json!({});
                    }
                }
                grid[r][c] = block;
                c = end;
            }
        }
        if columns == 0 {
            return Ok(None);
        }
        let body = grid
            .into_iter()
            .map(|mut line| {
                line.resize(columns, Value::Null);
                for cell in &mut line {
                    if cell.is_null() {
                        *cell = json!({"text":""});
                    }
                }
                Value::Array(line)
            })
            .collect();
        let header = rows[0]["content"].as_array().is_some_and(|cells| cells.iter().all(|c| c["type"] == "tableHeader"));
        let mut block = json!({
            "table":{"headerRows":u32::from(header),"dontBreakRows":true,"widths":vec!["*";columns]},
            "layout":{"hLineWidth":0.5,"vLineWidth":0.5,"hLineColor":RULE,"vLineColor":RULE,"paddingTop":5,"paddingBottom":5,"paddingLeft":6,"paddingRight":6},
            "margin":[0,2,0,AFTER+2],
        });
        block["table"]["body"] = Value::Array(body);
        Ok(Some(block))
    }

    fn list_block(&self, node: &Value, width: f64, depth: usize) -> Result<Value, RenderError> {
        let mut items = Vec::new();
        for item in children(node) {
            let mut kids = self.prose_blocks(children(item), width - 18.0, depth + 1)?;
            for kid in &mut kids {
                if kid.get("ul").is_none() && kid.get("ol").is_none() {
                    kid["margin"] = json!([0, 0, 0, 3]);
                }
            }
            items.push(if kids.len() == 1 { kids.remove(0) } else { stack(kids) });
        }
        let margin = if depth > 0 { [4, 1, 0, 2] } else { [6, 0, 0, AFTER] };
        if node["type"] == "orderedList" {
            let start = node["attrs"]["start"].as_f64().filter(|x| x.fract() == 0.0).unwrap_or(1.0) as u32;
            let marker = 8.0 + 5.5 * (start as usize + items.len()).to_string().len() as f64;
            let entries = items
                .into_iter()
                .enumerate()
                .map(|(i, item)| {
                    let number = json!({"width":marker,"text":format!("{}.",start as usize+i),"color":GREY,"fontSize":BODY,"lineHeight":LINE_HEIGHT});
                    let mut content = stack(vec![item]);
                    content["width"] = json!("*");
                    let mut row = json!({"columnGap":2});
                    row["columns"] = Value::Array(vec![number, content]);
                    row
                })
                .collect();
            let mut result = stack(entries);
            result["margin"] = json!(margin);
            Ok(result)
        } else {
            let mut result = json!({"markerColor":GREY,"fontSize":BODY,"margin":margin});
            if depth > 0 {
                result["type"] = json!("circle");
            }
            result["ul"] = Value::Array(items);
            Ok(result)
        }
    }

    fn prose_blocks(&self, nodes: &[Value], width: f64, depth: usize) -> Result<Vec<Value>, RenderError> {
        let mut result = Vec::new();
        for node in nodes {
            match text(&node["type"]) {
                "paragraph" => {
                    let base = json!({"font":self.body_font(),"color":self.text_colour(),"fontSize":BODY,"lineHeight":LINE_HEIGHT,"margin":[0,0,0,AFTER]});
                    result.extend(self.line_blocks(node, base)?);
                }
                "heading" => {
                    let (size, top, bottom) = match node["attrs"]["level"].as_f64() {
                        Some(2.0) => (14.0, 12, 6),
                        Some(3.0) => (11.5, 10, 4),
                        _ => (20.0, 0, 10),
                    };
                    let family = self.tokens.font_heading.as_deref().or(self.tokens.font_body.as_deref()).unwrap_or("");
                    let base = json!({"font":font(family),"color":self.text_colour(),"bold":true,"fontSize":size,"lineHeight":1.15,"margin":[0,top,0,bottom]});
                    result.extend(self.line_blocks(node, base)?);
                }
                "bulletList" | "orderedList" => result.push(self.list_block(node, width, depth)?),
                "blockquote" => {
                    let mut kids = self.prose_blocks(children(node), width - 16.0, depth)?;
                    clear_last_margin(&mut kids);
                    let mut quote = json!({
                        "table":{"widths":["*"],"body":[[{"color":"#4b5563","italics":true}]]},
                        "layout":{"hLineWidth":0,"vLineWidth":[2,0],"vLineColor":RULE,"paddingLeft":12,"paddingRight":0,"paddingTop":2,"paddingBottom":2},
                        "margin":[0,2,0,AFTER+2]
                    });
                    quote["table"]["body"][0][0]["stack"] = Value::Array(kids);
                    result.push(quote);
                }
                "table" => result.extend(self.table_block(node, width)?),
                "image" => {
                    let src = text(&node["attrs"]["src"]);
                    if IMAGE.test(src) {
                        let fit = node["attrs"]["width"].as_f64().filter(|w| *w > 0.0).unwrap_or(width).min(width);
                        result.push(json!({"image":src,"fit":[fit,400],"margin":[0,4,0,AFTER+2]}));
                    }
                }
                "horizontalRule" => {
                    let mut part = rule(width, 0.5, RULE);
                    part["margin"] = json!([0, 6, 0, 12]);
                    result.push(part);
                }
                "pageBreak" => result.push(json!({"text":"","pageBreak":"after"})),
                "lineItems" if !list(&self.data["lines"]).is_empty() => result.push(self.line_items()?),
                "totals" => result.extend(self.totals()?),
                _ => {}
            }
        }
        Ok(result)
    }

    pub(super) fn prose(&self, doc: &Value) -> Result<Value, RenderError> {
        let mut blocks = self.prose_blocks(children(doc), PAGE_WIDTH - 2.0 * f64::from(PROSE_SIDE), 0)?;
        while blocks.last().is_some_and(|b| b["pageBreak"] == "after") {
            blocks.pop();
        }
        Ok(stack(blocks))
    }
}
