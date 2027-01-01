// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::borrow::Cow;
use std::fmt::Write;

use madops_base::shared::words::figures_in;
use unicode_bidi::{BidiInfo, Level};

use super::*;

#[derive(Clone)]
pub(super) struct Style<'a> {
    rtl: bool,
    family: &'a str,
    size: f64,
    bold: bool,
    italics: bool,
    colour: &'a str,
    align: &'a str,
    line_height: f64,
    decoration: &'a str,
    decoration_colour: Option<&'a str>,
    link: Option<&'a str>,
    break_all: bool,
}

impl<'a> Style<'a> {
    pub(super) fn of(rtl: bool) -> Self {
        Self {
            rtl,
            family: "Helvetica",
            size: 10.,
            bold: false,
            italics: false,
            colour: "#000",
            align: "left",
            line_height: 1.,
            decoration: "",
            decoration_colour: None,
            link: None,
            break_all: false,
        }
    }

    pub(super) fn apply(&self, obj: &'a Value) -> Self {
        Self {
            rtl: self.rtl,
            family: obj["font"].as_str().unwrap_or(self.family),
            size: obj["fontSize"].as_f64().unwrap_or(self.size),
            bold: obj["bold"].as_bool().unwrap_or(self.bold),
            italics: obj["italics"].as_bool().unwrap_or(self.italics),
            colour: obj["color"].as_str().unwrap_or(self.colour),
            align: obj["alignment"].as_str().unwrap_or(self.align),
            line_height: obj["lineHeight"].as_f64().unwrap_or(self.line_height),
            decoration: obj["decoration"].as_str().unwrap_or(self.decoration),
            decoration_colour: obj["decorationColor"].as_str().or(self.decoration_colour),
            link: obj["link"].as_str().or(self.link),
            break_all: obj["wordBreak"] == "break-all" || self.break_all,
        }
    }

    fn face(&self) -> Arc<Face> {
        font::face(self.family, self.bold, self.italics)
    }
}

fn list(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn num(v: &Value) -> f64 {
    v.as_f64().unwrap_or_default()
}

pub(super) fn margins(v: &Value) -> [f64; 4] {
    match list(v) {
        [x, y] => [num(x), num(y), num(x), num(y)],
        [a, b, c, d] => [num(a), num(b), num(c), num(d)],
        _ => [num(v); 4],
    }
}

struct Run<'a> {
    text: &'a str,
    style: Style<'a>,
    font: Arc<Face>,
}

fn runs<'a>(value: &'a Value, style: &Style<'a>, out: &mut Vec<Run<'a>>) {
    match value {
        Value::String(s) => out.push(Run { text: s, style: style.clone(), font: style.face() }),
        Value::Array(parts) => {
            for p in parts {
                runs(p, style, out);
            }
        }
        Value::Object(_) => runs(&value["text"], &style.apply(value), out),
        _ => {}
    }
}

fn from_left<'a>(parts: &[(&'a str, usize)], rtl: bool) -> Vec<(usize, Cow<'a, str>, usize)> {
    let text: String = parts.iter().map(|(part, _)| *part).collect();
    let mut end = 0;
    let placed: Vec<_> = parts
        .iter()
        .map(|&(part, index)| {
            end += part.len();
            (end - part.len(), part, index)
        })
        .collect();
    if !text.chars().any(|ch| matches!(ch as u32, 0x590..=0x8ff)) {
        return placed.into_iter().map(|(at, part, index)| (at, part.into(), index)).collect();
    }
    let mut bidi = BidiInfo::new(text.trim_end_matches([' ', '\t']), rtl.then(Level::rtl));
    for figure in figures_in(bidi.text) {
        bidi.levels[figure].fill(Level::new(2).expect("a level"));
    }
    let mut out = Vec::new();
    for paragraph in &bidi.paragraphs {
        let (levels, runs) = bidi.visual_runs(paragraph, paragraph.range.clone());
        for run in runs {
            let backwards = levels[run.start].is_rtl();
            let mut pieces: Vec<_> = placed
                .iter()
                .filter_map(|&(at, part, index)| {
                    let (from, to) = (run.start.max(at), run.end.min(at + part.len()));
                    let piece = (from < to).then(|| &part[from - at..to - at])?;
                    let turned = backwards && !piece.contains(char::is_alphabetic);
                    Some((from, if turned { piece.chars().rev().map(mirrored).collect::<String>().into() } else { piece.into() }, index))
                })
                .collect();
            if backwards {
                pieces.reverse();
            }
            out.extend(pieces);
        }
    }
    out
}

fn mirrored(ch: char) -> char {
    match ch {
        '(' => ')',
        ')' => '(',
        '[' => ']',
        ']' => '[',
        '«' => '»',
        '»' => '«',
        other => other,
    }
}

#[derive(Default)]
struct Line<'a> {
    parts: Vec<(&'a str, usize)>,
    width: f64,
}

impl<'a> Line<'a> {
    fn flush(&mut self, lines: &mut Vec<Row>, width: f64, runs: &[Run<'a>], block: &Style) {
        if self.parts.is_empty() {
            return;
        }
        let mut height: f64 = 0.;
        let mut top: f64 = 0.;
        let mut end = self.width;
        for (text, index) in self.parts.iter().rev() {
            let r = &runs[*index];
            let stripped = text.trim_end_matches([' ', '\t']);
            end -= r.font.advance(&text[stripped.len()..]) * r.style.size;
            if !stripped.is_empty() {
                break;
            }
        }
        for &(_, index) in &self.parts {
            let r = &runs[index];
            height = height.max((r.font.ascent - r.font.descent) * r.style.size * r.style.line_height);
            top = top.max(r.font.ascent * r.style.size);
        }
        let start = match block.align {
            "right" => width - end,
            "center" => (width - end) / 2.,
            _ => 0.,
        };
        let mut along = 0.;
        let mut items = Vec::new();
        for (at, text, index) in from_left(&std::mem::take(&mut self.parts), block.rtl) {
            let r = &runs[index];
            let style = &r.style;
            let text: String = text.chars().filter(|ch| !font::direction_mark(*ch)).collect();
            if text.is_empty() {
                continue;
            }
            let w = r.font.advance(&text) * style.size;
            let x = start + if block.rtl { end - along - w } else { along };
            let mark = Item {
                x,
                y: top,
                mark: Mark::Text {
                    text: text.into(),
                    face: r.font.clone(),
                    size: style.size,
                    colour: style.colour.into(),
                    link: style.link.map(str::to_owned),
                    width: w,
                },
            };
            items.push((at, mark));
            if !style.decoration.is_empty() {
                let y = if style.decoration == "lineThrough" { top - style.size * 0.3 } else { top + style.size * 0.12 };
                items.push((at, line(x, y, w, 0., style.size / 16., style.decoration_colour.unwrap_or(style.colour))));
            }
            along += w;
        }
        self.width = 0.;
        items.sort_by_key(|(at, _)| *at);
        lines.push(Row { height, items: items.into_iter().map(|(_, item)| item).collect(), ..Default::default() });
    }
}

fn separate(ch: char) -> bool {
    matches!(ch as u32,0x05be|0x3040..=0x30ff|0x3400..=0x9fff|0xac00..=0xd7af|0xf900..=0xfaff)
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split_inclusive(|ch| matches!(ch, ' ' | '\t' | '-' | '/' | '\u{200b}') || separate(ch))
}

fn text_rows(v: &Value, style: &Style, width: f64) -> Vec<Row> {
    let mut spans = Vec::new();
    runs(v, style, &mut spans);
    let mut lines = Vec::new();
    let mut line = Line::default();
    for (i, span) in spans.iter().enumerate() {
        let measure = |s: &str| span.font.advance(s) * span.style.size;
        if span.text.is_empty() {
            line.parts.push(("", i));
        }
        for (n, text) in span.text.split('\n').enumerate() {
            if n > 0 {
                if line.parts.is_empty() {
                    line.parts.push(("", i));
                }
                line.flush(&mut lines, width, &spans, style);
            }
            let text = text.trim_end_matches('\r');
            let mut start = 0;
            for word in words(text) {
                let raw = word.trim_end_matches([' ', '\t']);
                if line.width + measure(raw) > width + 0.00001 && (!line.parts.is_empty() || start != 0) {
                    line.flush(&mut lines, width, &spans, style);
                }
                let advance = measure(word);
                if advance > width + 0.00001 && (span.style.break_all || !raw.is_empty()) {
                    let mut begin = 0;
                    for (j, c) in word.char_indices() {
                        let next = span.font.width(span.font.code(c)) * span.style.size;
                        if j > begin && line.width + next > width && !c.is_whitespace() {
                            line.parts.push((&word[begin..j], i));
                            line.flush(&mut lines, width, &spans, style);
                            begin = j;
                        }
                        line.width += next;
                    }
                    line.parts.push((&word[begin..], i));
                } else {
                    line.width += advance;
                    if let Some((prev, j)) = line.parts.last_mut()
                        && *j == i
                        && !prev.is_empty()
                        && !prev.ends_with(separate)
                        && !word.ends_with(separate)
                    {
                        *prev = &text[start - prev.len()..start + word.len()];
                    } else {
                        line.parts.push((word, i));
                    }
                }
                start += word.len();
            }
        }
    }
    line.flush(&mut lines, width, &spans, style);
    lines
}

fn canvas(values: &Value) -> Row {
    let mut row = Row::default();
    for v in list(values) {
        let mut path = String::new();
        let x = num(&v["x"]);
        let y = num(&v["y"]);
        let mut height = 0.;
        let width;
        match v["type"].as_str().unwrap_or_default() {
            "line" => {
                let (x1, y1, x2, y2) = (num(&v["x1"]), num(&v["y1"]), num(&v["x2"]), num(&v["y2"]));
                path = format!("{x1:.4} {y1:.4} m {x2:.4} {y2:.4} l");
                height = y1.max(y2);
                width = x1 + x2;
            }
            "ellipse" | "rect" => {
                let ellipse = v["type"] == "ellipse";
                let r = if ellipse { num(&v["r1"]) } else { num(&v["r"]) };
                let w = if ellipse { 2. * r } else { num(&v["w"]) };
                let h = if ellipse { 2. * r } else { num(&v["h"]) };
                let k = r * (1. - 0.55228475);
                let a = w - r;
                let b = h - r;
                let c = w - k;
                let d = h - k;
                path = format!(
                    "{r} 0 m {a} 0 l {c} 0 {w} {k} {w} {r} c {w} {b} l {w} {d} {c} {h} {a} {h} c {r} {h} l {k} {h} 0 {d} 0 {b} c 0 {r} l 0 {k} {k} 0 {r} 0 c h"
                );
                height = y + h;
                width = if ellipse { 0. } else { w };
                if ellipse {
                    path = format!("1 0 0 1 {} {} cm {path}", -r, -r);
                    height -= r;
                }
            }
            "polyline" => {
                if v["lineCap"] == "round" {
                    path.push_str("1 J ");
                }
                let points = || list(&v["points"]).iter().map(|p| num(&p["x"]));
                width = points().fold(f64::MAX, f64::min) + points().fold(0., f64::max);
                for (i, p) in list(&v["points"]).iter().enumerate() {
                    let (px, py) = (num(&p["x"]), num(&p["y"]));
                    let _ = write!(path, "{px} {py} {} ", if i == 0 { "m" } else { "l" });
                    height = f64::max(height, py);
                }
            }
            _ => continue,
        }
        row.items.push(Item {
            x,
            y,
            mark: Mark::Path {
                path,
                fill: v["color"].as_str().map(str::to_owned),
                stroke: v["lineColor"].as_str().map(str::to_owned),
                weight: v["lineWidth"].as_f64().unwrap_or(1.),
                width,
            },
        });
        row.height = row.height.max(height);
    }
    row
}

fn setting<'a>(layout: &'a Value, name: &str, i: usize) -> &'a Value {
    let v = &layout[name];
    if v.is_array() { &v[i] } else { v }
}

fn pad(layout: &Value, name: &str, i: usize) -> f64 {
    if let Some(n) = setting(layout, name, i).as_f64() {
        return n;
    }
    match name {
        "paddingLeft" if layout == "noBorders" && i == 0 => 0.,
        "paddingLeft" | "paddingRight" => 4.,
        "paddingTop" | "paddingBottom" => 2.,
        _ => 0.,
    }
}

fn right_padding(layout: &Value, i: usize, count: usize) -> f64 {
    if layout == "noBorders" && i + 1 == count { 0. } else { pad(layout, "paddingRight", i) }
}

fn natural(v: &Value, style: &Style) -> f64 {
    let style = style.apply(v);
    let [l, _, r, _] = margins(&v["margin"]);
    l + r
        + if v["table"].is_object() {
            let table = &v["table"];
            let layout = &v["layout"];
            list(&table["widths"])
                .iter()
                .enumerate()
                .map(|(i, w)| {
                    w.as_f64().unwrap_or_else(|| list(&table["body"]).iter().map(|row| natural(&row[i], &style)).fold(0., f64::max))
                        + pad(layout, "paddingLeft", i)
                        + right_padding(layout, i, list(&table["widths"]).len())
                })
                .sum::<f64>()
        } else if v["stack"].is_array() {
            list(&v["stack"]).iter().map(|item| natural(item, &style)).fold(0., f64::max)
        } else {
            let mut spans = Vec::new();
            runs(if v.is_string() { v } else { &v["text"] }, &style, &mut spans);
            spans.iter().flat_map(|span| words(span.text).map(|word| span.font.advance(word) * span.style.size)).sum::<f64>()
        }
}

fn sizes(specs: &[&Value], available: f64, auto: impl Fn(usize) -> f64) -> Vec<f64> {
    let mut left = available;
    let mut stars = 0;
    let mut widths = Vec::new();
    for (i, spec) in specs.iter().enumerate() {
        let width = if let Some(n) = spec.as_f64() {
            n
        } else if *spec == "auto" {
            auto(i)
        } else {
            stars += 1;
            -1.
        };
        left -= width.max(0.);
        widths.push(width);
    }
    for width in &mut widths {
        if *width < 0. {
            *width = (left / stars.max(1) as f64).max(1.);
        }
    }
    widths
}

impl Layout {
    fn table(&mut self, v: &Value, width: f64, style: &Style) -> Result<Vec<Row>, RenderError> {
        let layout = &v["layout"];
        let table = &v["table"];
        let rows = list(&table["body"]);
        let specs = list(&table["widths"]).iter().collect::<Vec<_>>();
        let count = specs.len();
        let vert = |i| pad(layout, "vLineWidth", i);
        let horiz = |i| pad(layout, "hLineWidth", i);
        let left = |i| pad(layout, "paddingLeft", i);
        let right = |i| right_padding(layout, i, count);
        let space = (0..count).map(|i| left(i) + right(i) + vert(i)).sum::<f64>() + vert(count);
        let widths = sizes(&specs, width - space, |i| rows.iter().filter(|row| num(&row[i]["colSpan"]) <= 1.).map(|row| natural(&row[i], style)).fold(0., f64::max));
        let mut offsets = vec![0.];
        for (i, w) in widths.iter().enumerate() {
            offsets.push(offsets[i] + vert(i) + left(i) + w + right(i));
        }
        let mut result = Vec::new();
        let mut repeat = None;
        let mut spans = vec![0; count];
        for (n, row) in rows.iter().enumerate() {
            let top = pad(layout, "paddingTop", n);
            let bottom = pad(layout, "paddingBottom", n);
            let mut cells = Vec::new();
            let mut height = num(&table["heights"][n]);
            let mut i = 0;
            while i < count {
                if spans[i] > n {
                    i += 1;
                    continue;
                }
                let cell = &row[i];
                let end = (i + num(&cell["colSpan"]).max(1.).min(count as f64) as usize).min(count);
                let x = offsets[i] + vert(i) + left(i);
                let w = offsets[end] - right(end - 1) - x;
                let parts = self.block(cell, w, style)?;
                if count == 1 && parts.len() > 1 && table["dontBreakRows"] != true && parts.iter().map(Row::total).sum::<f64>() > HEIGHT - 112. {
                    for mut fragment in parts {
                        let mut frame = Row::default();
                        let h = fragment.total();
                        fragment.move_by(x, 0.);
                        frame.append(fragment, 0., 0.);
                        if vert(0) > 0. {
                            frame.items.push(line(vert(0) / 2., 0., 0., h, vert(0), layout["vLineColor"].as_str().unwrap_or("#000")));
                        }
                        result.push(frame);
                    }
                    i = end;
                    continue;
                }
                let block = Row::stack(parts);
                height = height.max(block.total());
                spans[i..end].fill(n + num(&cell["rowSpan"]).max(1.).min(rows.len() as f64) as usize);
                cells.push((i, end, block));
                i = end;
            }
            let lead = |cell: &Row| cell.items.iter().find_map(|item| if let Mark::Text { size, .. } = item.mark { Some((size, item.y)) } else { None });
            let leads: Vec<_> = cells.iter().filter_map(|(_, _, cell)| lead(cell)).collect();
            for (_, _, cell) in &mut cells {
                if let Some((size, y)) = lead(cell) {
                    let down = leads.iter().filter(|(other, _)| *other == size).map(|(_, lowest)| lowest - y).fold(0., f64::max);
                    cell.move_by(0., down);
                    cell.height += down;
                    height = height.max(cell.total());
                }
            }
            let start = if n == 0 { horiz(n) } else { 0. };
            let h = start + top + height + bottom;
            let mut group = Row { height: h + horiz(n + 1), repeat: repeat.clone(), ..Default::default() };
            for (i, end, cell) in cells {
                let x = offsets[i];
                if let Some(colour) = row[i]["fillColor"].as_str().or_else(|| setting(layout, "fillColor", n).as_str()) {
                    group.items.push(fill(x, 0., offsets[end] - x, h, colour));
                }
                let y = if row[i]["verticalAlignment"] == "bottom" { height - cell.total() } else { 0. };
                group.append(cell, x + vert(i) + left(i), start + top + y);
                if vert(i) > 0. {
                    group.items.push(line(x + vert(i) / 2., 0., 0., h, vert(i), setting(layout, "vLineColor", i).as_str().unwrap_or("#000")));
                }
            }
            if vert(count) > 0. {
                group.items.push(line(offsets[count] + vert(count) / 2., 0., 0., h, vert(count), layout["vLineColor"].as_str().unwrap_or("#000")));
            }
            for (k, y) in [(n, 0.), (n + 1, h)] {
                if (y != 0. || n == 0) && horiz(k) > 0. {
                    group.items.push(line(
                        0.,
                        y + horiz(k) / 2.,
                        offsets[count] + vert(count),
                        0.,
                        horiz(k),
                        setting(layout, "hLineColor", k).as_str().unwrap_or("#000"),
                    ));
                }
            }
            if n == 0 && table["headerRows"] == 1 {
                repeat = Some(Arc::new(group.clone()));
            }
            result.push(group);
        }
        Ok(result)
    }

    fn columns(&mut self, v: &Value, width: f64, style: &Style) -> Result<Vec<Row>, RenderError> {
        let columns = list(&v["columns"]);
        let gap = num(&v["columnGap"]);
        let specs = columns.iter().map(|c| &c["width"]).collect::<Vec<_>>();
        let widths = sizes(&specs, width - gap * columns.len().saturating_sub(1) as f64, |i| natural(&columns[i], style));
        let mut x = 0.;
        let mut group = Row::default();
        for (item, w) in columns.iter().zip(widths) {
            let mut column = self.block(item, w, style)?;
            for row in &mut column {
                row.move_by(x, 0.);
            }
            group.height = group.height.max(column.iter().map(Row::total).sum());
            group.columns.push(column);
            x += w + gap;
        }
        Ok(vec![group])
    }

    pub(super) fn block(&mut self, v: &Value, width: f64, parent: &Style) -> Result<Vec<Row>, RenderError> {
        let style = parent.apply(v);
        let [l, t, r, b] = margins(&v["margin"]);
        let width = (width - l - r).max(1.);
        self.charge(160)?;
        let mut rows = if v.is_string() || !v["text"].is_null() {
            text_rows(if v.is_string() { v } else { &v["text"] }, &style, width)
        } else if v["stack"].is_array() {
            let mut rows = Vec::new();
            for item in list(&v["stack"]) {
                rows.extend(self.block(item, width, &style)?);
            }
            rows
        } else if v["columns"].is_array() {
            self.columns(v, width, &style)?
        } else if v["table"].is_object() {
            self.table(v, width, &style)?
        } else if let Some(src) = v["image"].as_str() {
            vec![self.picture(src, &v["fit"])?]
        } else if v["canvas"].is_array() {
            vec![canvas(&v["canvas"])]
        } else if v["ul"].is_array() {
            let mut rows = Vec::new();
            let face = style.face();
            let indent = style.size * face.advance("9. ");
            let radius = style.size / 6.;
            let colour = v["markerColor"].as_str().unwrap_or(style.colour);
            let paint = if v["type"] == "circle" { "lineColor" } else { "color" };
            let marker = canvas(&serde_json::json!([{
                "type":"ellipse", "x":radius, "y":style.size * face.ascent - 2. * radius, "r1":radius, (paint):colour
            }]));
            for item in list(&v["ul"]) {
                let mut child = self.block(item, (width - indent).max(1.), &style)?;
                for row in &mut child {
                    row.move_by(indent, 0.);
                }
                if let Some(row) = child.iter_mut().find(|row| row.items.iter().any(|item| matches!(item.mark, Mark::Text { .. }))) {
                    row.items.extend_from_slice(&marker.items);
                }
                rows.extend(child);
            }
            rows
        } else {
            Vec::new()
        };
        if rows.is_empty() {
            rows.push(Row::default());
        }
        if v["unbreakable"] == true {
            rows = vec![Row::stack(rows)];
        }
        if let Some(first) = rows.first_mut() {
            first.before += t;
            first.new_page |= v["pageBreak"] == "before";
        }
        if let Some(last) = rows.last_mut() {
            last.after += b;
        }
        if l != 0. {
            for row in &mut rows {
                row.move_by(l, 0.);
            }
        }
        if v["pageBreak"] == "after" {
            rows.push(Row { new_page: true, ..Default::default() });
        }
        Ok(rows)
    }
}
