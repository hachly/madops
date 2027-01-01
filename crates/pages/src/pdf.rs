// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod font;
mod layout;
mod write;

use std::collections::HashMap;
use std::sync::Arc;

use madops_base::error::Error;
use madops_base::seams::pages::{RenderError, SandboxLimits, SandboxRefusal};
use madops_base::shared::words::right_to_left;
use serde_json::Value;

use crate::image::{self, Image};
use font::Face;

const WIDTH: f64 = 595.28;
const HEIGHT: f64 = 841.89;

#[derive(Clone)]
enum Mark {
    Text { text: String, face: Arc<Face>, size: f64, colour: String, link: Option<String>, width: f64 },
    Path { path: String, fill: Option<String>, stroke: Option<String>, weight: f64, width: f64 },
    Picture { index: usize, width: f64, height: f64 },
}

#[derive(Clone)]
struct Item {
    x: f64,
    y: f64,
    mark: Mark,
}

impl Item {
    fn mirror(&mut self) {
        let (Mark::Text { width, .. } | Mark::Path { width, .. } | Mark::Picture { width, .. }) = &self.mark;
        self.x = WIDTH - self.x - width;
    }
}

fn line(x: f64, y: f64, w: f64, h: f64, weight: f64, colour: &str) -> Item {
    Item { x, y, mark: Mark::Path { path: format!("0 0 m {w:.4} {h:.4} l"), stroke: Some(colour.into()), fill: None, weight, width: w } }
}

fn fill(x: f64, y: f64, w: f64, h: f64, colour: &str) -> Item {
    Item { x, y, mark: Mark::Path { path: format!("0 0 {w:.4} {h:.4} re"), fill: Some(colour.into()), stroke: None, weight: 0., width: w } }
}

#[derive(Default, Clone)]
struct Row {
    items: Vec<Item>,
    columns: Vec<Vec<Row>>,
    height: f64,
    before: f64,
    after: f64,
    new_page: bool,
    repeat: Option<Arc<Row>>,
}

impl Row {
    fn move_by(&mut self, x: f64, y: f64) {
        for row in self.columns.iter_mut().flatten() {
            row.move_by(x, y);
        }
        for item in &mut self.items {
            item.x += x;
            item.y += y;
        }
    }

    fn total(&self) -> f64 {
        self.before + self.height + self.after
    }

    fn append(&mut self, mut row: Row, x: f64, y: f64) {
        self.height = self.height.max(y + row.total());
        row.move_by(x, y + row.before);
        self.items.extend(row.items);
        for column in row.columns {
            self.items.extend(Self::stack(column).items);
        }
    }

    fn stack(rows: Vec<Row>) -> Self {
        let mut out = Self::default();
        for row in rows {
            out.append(row, 0., out.height);
        }
        out
    }
}

struct Layout {
    images: Vec<Image>,
    sources: HashMap<String, usize>,
    memory: u64,
    limits: SandboxLimits,
    started: std::time::Instant,
}

impl Layout {
    fn charge(&mut self, bytes: u64) -> Result<(), RenderError> {
        self.memory = self.memory.saturating_add(bytes);
        if self.memory > self.limits.memory_mb.saturating_mul(1048576) {
            return Err(SandboxRefusal::new(format!("The render passed the memory limit of {} MB.", self.limits.memory_mb)).into());
        }
        if self.started.elapsed().as_millis() >= self.limits.time_ms as u128 {
            return Err(SandboxRefusal::new(format!("The render passed the time limit of {} seconds.", (self.limits.time_ms as f64 / 1000.).round())).into());
        }
        Ok(())
    }

    fn picture(&mut self, src: &str, fit: &Value) -> Result<Row, RenderError> {
        let index = if let Some(i) = self.sources.get(src) {
            *i
        } else {
            let image = image::decode(src, self.limits.memory_mb.saturating_mul(1048576)).ok_or_else(|| Error::other("The render failed: Invalid image"))?;
            self.charge((image.pixels.len() + image.alpha.len() + src.len()) as u64)?;
            let index = self.images.len();
            self.images.push(image);
            self.sources.insert(src.into(), index);
            index
        };
        let image = &self.images[index];
        let scale = (fit[0].as_f64().unwrap_or(0.) / image.width as f64).min(fit[1].as_f64().unwrap_or(0.) / image.height as f64);
        let width = scale * image.width as f64;
        let height = scale * image.height as f64;
        Ok(Row { items: vec![Item { x: 0., y: 0., mark: Mark::Picture { index, width, height } }], height, ..Default::default() })
    }
}

struct Sheet {
    pages: Vec<Row>,
    left: f64,
    top: f64,
    end: f64,
}

#[derive(Clone, Copy)]
struct Cursor {
    page: usize,
    y: f64,
}

impl Sheet {
    fn next(&mut self, cur: &mut Cursor) {
        cur.page += 1;
        cur.y = self.top;
        if cur.page == self.pages.len() {
            self.pages.push(Row::default());
        }
    }

    fn flow(&mut self, cur: &mut Cursor, rows: Vec<Row>) {
        for mut row in rows {
            if row.new_page {
                self.next(cur);
            }
            if cur.y + row.before > self.end {
                self.next(cur);
            } else {
                cur.y += row.before;
            }
            if !row.columns.is_empty() {
                let start = *cur;
                for column in row.columns {
                    let mut last = start;
                    self.flow(&mut last, column);
                    if last.page > cur.page || (last.page == cur.page && last.y > cur.y) {
                        *cur = last;
                    }
                }
                if cur.y + row.after > self.end {
                    self.next(cur);
                } else {
                    cur.y += row.after;
                }
                continue;
            }
            if cur.y > self.top && cur.y + row.height > self.end + 0.0001 {
                self.next(cur);
                if let Some(header) = row.repeat.take() {
                    self.pages[cur.page].append((*header).clone(), self.left, cur.y);
                    cur.y += header.total();
                }
            }
            let after = row.after;
            let height = row.height;
            row.before = 0.;
            self.pages[cur.page].append(row, self.left, cur.y);
            cur.y += height;
            if cur.y + after > self.end && after > 0. {
                self.next(cur);
            } else {
                cur.y += after;
            }
        }
    }
}

pub(crate) fn draw(
    definition: Value,
    saved_at: &str,
    limits: SandboxLimits,
    repeat: impl Fn(u32, u32) -> Result<(Value, Value), RenderError>,
) -> Result<(Vec<u8>, u32), RenderError> {
    let mut layout = Layout { images: Vec::new(), sources: HashMap::new(), memory: 0, limits, started: std::time::Instant::now() };
    let rtl = right_to_left(definition["language"].as_str().unwrap_or(""));
    let style = layout::Style::of(rtl).apply(&definition["defaultStyle"]);
    let [left, top, right, bottom] = layout::margins(&definition["pageMargins"]);
    let mut sheet = Sheet { pages: vec![Row::default()], left, top, end: HEIGHT - bottom };
    let mut cursor = Cursor { page: 0, y: top };
    for block in definition["content"].as_array().into_iter().flatten() {
        sheet.flow(&mut cursor, layout.block(block, WIDTH - left - right, &style)?);
    }
    let mut pages = sheet.pages;
    let count = pages.len() as u32;
    for (i, page) in pages.iter_mut().enumerate() {
        let (header, footer) = repeat(i as u32 + 1, count)?;
        for (part, y, room) in [(&header, 0., top), (&footer, HEIGHT - bottom, bottom)] {
            if part.is_null() {
                continue;
            }
            let row = Row::stack(layout.block(part, WIDTH, &style)?);
            if row.height <= room {
                page.append(row, 0., y);
            }
        }
        if rtl {
            page.items.iter_mut().for_each(Item::mirror);
        }
    }
    let title = definition["info"]["title"].as_str().unwrap_or_default();
    Ok((write::pdf(pages, layout.images, title, saved_at).map_err(|e| Error::other(format!("The render failed: {e}")))?, count))
}
