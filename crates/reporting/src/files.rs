// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use chrono::NaiveDate;
use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::json::{iso_ms, js_number};
use madops_base::record::csv::to_csv;
use madops_base::seams::Seams;
use madops_base::seams::pages::{BrandTheme, Document, NO_FILL, PrintOptions, RenderError, render_pdf, resolve_tokens};
use madops_base::shared::email_layout::EmailBlock;
use madops_base::shared::money::micros_of;
use madops_base::shared::money_text::written_micros;
use madops_base::shared::words::{labelled, long_day, money_said, number_said};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::widgets::str_of;
use crate::words::{said, say};

const MOST_PRINTED: usize = 1_500;
const MOST_LISTED: usize = 40;
const MOST_MAILED: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Place,
    Heading,
    Text,
    Figure,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Part {
    pub kind: Kind,
    pub title: String,
    pub note: String,
    pub unit: String,
    pub total: Option<Value>,
    pub compared: Option<String>,
    pub dated: bool,
    pub columns: Vec<String>,
    pub rows: Vec<(Vec<String>, Value)>,
}

impl Part {
    pub fn words(kind: Kind, title: impl Into<String>) -> Self {
        Self { kind, title: title.into(), note: String::new(), unit: String::new(), total: None, compared: None, dated: false, columns: Vec::new(), rows: Vec::new() }
    }
}

pub fn day_words(language: &str, date: &str) -> String {
    if language != "en" {
        return long_day(language, date, None);
    }
    NaiveDate::parse_from_str(date, "%Y-%m-%d").map_or_else(|_| date.to_owned(), |day| day.format("%-d %b %Y").to_string())
}

fn rounded(value: f64, places: i32) -> f64 {
    let scale = 10_f64.powi(places);
    (value * scale).round() / scale
}

fn grouped(value: f64) -> String {
    let text = js_number(value);
    let (whole, rest) = text.split_at(text.find('.').unwrap_or(text.len()));
    let digits = whole.trim_start_matches('-');
    if digits.len() < 4 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return text;
    }
    let mut out = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    format!("{}{out}{rest}", if whole.starts_with('-') { "-" } else { "" })
}

fn amounts(figure: &Value) -> Vec<(Value, String)> {
    let currency = str_of(figure, "currency").filter(|c| !c.is_empty());
    match (currency, figure["byCurrency"].as_array()) {
        (Some(currency), _) if !figure["value"].is_null() => vec![(figure["value"].clone(), currency.to_owned())],
        (_, Some(by)) if figure["value"].is_null() => by.iter().map(|m| (m["amountMicros"].clone(), str_of(m, "currency").unwrap_or("").to_owned())).collect(),
        _ => Vec::new(),
    }
}

pub fn figure_words(language: &str, figure: &Value, unit: &str) -> String {
    if unit == "money" {
        let all: Vec<String> = amounts(figure).iter().map(|(amount, currency)| money_said(language, micros_of(amount) as i64, currency)).collect();
        if !all.is_empty() {
            return all.join(", ");
        }
    }
    let Some(value) = figure["value"].as_f64() else { return "—".to_owned() };
    let number = |value: f64, places: i32| number_said(language, &grouped(rounded(value, places)));
    match unit {
        "money" => number(value / 1_000_000.0, 2),
        "ratio" => format!("{}{}%", number(value * 100.0, 1), if matches!(language, "de" | "es" | "fr" | "ru" | "uk") { "\u{a0}" } else { "" }),
        "seconds" if value >= 3_600.0 => say(language, "{count} hr", &[("count", &number(value / 3_600.0, 1))]),
        "seconds" => say(language, "{count} min", &[("count", &number(value / 60.0, 1))]),
        _ => number(value, 2),
    }
}

pub fn is_nothing(figure: &Value) -> bool {
    let none = |v: &Value| v.as_f64().is_none_or(|n| n == 0.0);
    if figure["value"].is_null() { figure["byCurrency"].as_array().is_none_or(|all| all.iter().all(|m| none(&m["amountMicros"]))) } else { none(&figure["value"]) }
}

fn total_words(language: &str, part: &Part) -> Option<String> {
    let total = figure_words(language, part.total.as_ref()?, &part.unit);
    Some(part.compared.as_ref().map_or(total.clone(), |compared| format!("{total} ({compared})")))
}

fn more_in_pdf(language: &str, left: usize) -> String {
    format!("• {}", say(language, "{count} more in the PDF", &[("count", &left.to_string())]))
}

pub fn mail_lines(language: &str, about: &str, parts: &[Part]) -> Vec<String> {
    let gap = |out: &mut Vec<String>| {
        if out.last().is_some_and(|line| !line.is_empty()) {
            out.push(String::new());
        }
    };
    let mut out: Vec<String> = Vec::new();
    if !about.is_empty() {
        out.push(about.to_owned());
        gap(&mut out);
    }
    let mut in_place = false;
    for part in parts {
        in_place |= part.kind == Kind::Place;
        if matches!(part.kind, Kind::Place | Kind::Heading) {
            gap(&mut out);
        }
        match part.kind {
            Kind::Place | Kind::Heading | Kind::Text => out.push(part.title.clone()),
            Kind::Figure => {
                let listed = !(in_place || part.dated || part.rows.is_empty());
                if listed {
                    gap(&mut out);
                }
                out.push(labelled(language, &part.title, &total_words(language, part).unwrap_or_else(|| part.note.clone())));
                if !listed {
                    continue;
                }
                let shown = part.rows.len().min(MOST_MAILED);
                out.extend(part.rows[..shown].iter().map(|(names, figure)| format!("• {}", labelled(language, &names.join(" · "), &figure_words(language, figure, &part.unit)))));
                if shown < part.rows.len() {
                    out.push(more_in_pdf(language, part.rows.len() - shown));
                }
                gap(&mut out);
            }
        }
    }
    out
}

pub fn used(parts: Vec<Part>) -> Vec<Part> {
    let unused = |part: &Part| part.kind == Kind::Figure && part.compared.is_none() && part.rows.is_empty() && part.total.as_ref().is_some_and(is_nothing);
    if !parts.iter().any(|part| part.kind == Kind::Figure && !unused(part)) {
        return parts;
    }
    parts.into_iter().filter(|part| !unused(part)).collect()
}

pub fn mail_card(language: &str, parts: &[Part]) -> Vec<EmailBlock> {
    let mut out: Vec<EmailBlock> = Vec::new();
    for part in parts {
        if part.kind != Kind::Figure {
            out.push(EmailBlock::Text { text: part.title.clone() });
            continue;
        }
        let total = part.total.as_ref().map_or_else(|| part.note.clone(), |total| figure_words(language, total, &part.unit));
        let mut rows = vec![(part.title.clone(), part.compared.iter().fold(total, |total, compared| format!("{total}\n{compared}")))];
        if !part.dated {
            rows.extend(part.rows.iter().take(MOST_MAILED).map(|(names, figure)| (format!("• {}", names.join(" · ")), figure_words(language, figure, &part.unit))));
            if part.rows.len() > MOST_MAILED {
                rows.push((more_in_pdf(language, part.rows.len() - MOST_MAILED), String::new()));
            }
        }
        match out.last_mut() {
            Some(EmailBlock::Rows { rows: before }) => before.extend(rows),
            _ => out.push(EmailBlock::Rows { rows }),
        }
    }
    out
}

pub fn csv_of(language: &str, parts: &[Part]) -> Vec<u8> {
    let mut out: Vec<Vec<Value>> = vec![["Item", "Name", "Value", "Currency"].iter().map(|c| json!(said(language, c))).collect()];
    for part in parts.iter().filter(|part| part.kind == Kind::Figure) {
        let (item, scale) = match part.unit.as_str() {
            "ratio" => (format!("{} (%)", part.title), 100.0),
            "seconds" => (say(language, "{title} (minutes)", &[("title", &part.title)]), 1.0 / 60.0),
            _ => (part.title.clone(), 1.0),
        };
        let mut add = |name: &str, figure: &Value| {
            let money = amounts(figure);
            if part.unit == "money" && !money.is_empty() {
                out.extend(money.iter().map(|(amount, currency)| vec![json!(item), json!(name), json!(written_micros(micros_of(amount) as i64, currency)), json!(currency)]));
            } else {
                let value = figure["value"].as_f64().map(|value| if scale == 1.0 { value } else { rounded(value * scale, 2) });
                out.push(vec![json!(item), json!(name), json!(value), Value::Null]);
            }
        };
        if let Some(total) = &part.total {
            add(&said(language, "Total"), total);
        }
        for (names, figure) in &part.rows {
            add(&names.join(" · "), figure);
        }
    }
    to_csv(&out).into_bytes()
}

fn text_node(text: &str) -> Vec<Value> {
    let text = text.replace("{{", "{ {");
    if text.trim().is_empty() { Vec::new() } else { vec![json!({ "type": "text", "text": text })] }
}

fn heading(level: u8, text: &str) -> Value {
    json!({ "type": "heading", "attrs": { "level": level }, "content": text_node(text) })
}

fn paragraph(text: &str, align: &str) -> Value {
    json!({ "type": "paragraph", "attrs": { "textAlign": align }, "content": text_node(text) })
}

fn table_row(cell: &str, texts: &[String]) -> Value {
    let last = texts.len() - 1;
    let cells: Vec<Value> = texts.iter().enumerate().map(|(i, text)| json!({ "type": cell, "content": [paragraph(text, if i == last { "right" } else { "left" })] })).collect();
    json!({ "type": "tableRow", "content": cells })
}

fn printed(language: &str, title: &str, about: &str, parts: &[Part]) -> Value {
    let mut content = vec![heading(1, title)];
    if !about.is_empty() {
        content.push(paragraph(about, "left"));
    }
    let mut room = MOST_PRINTED;
    for (i, part) in parts.iter().enumerate() {
        let takes = 2 + part.title.lines().count();
        if room < takes {
            content.push(paragraph(&say(language, "{count} more parts of this report don't fit in this PDF.", &[("count", &(parts.len() - i).to_string())]), "left"));
            break;
        }
        room -= takes;
        match part.kind {
            Kind::Place => content.extend([json!({ "type": "horizontalRule" }), heading(1, &part.title)]),
            Kind::Heading => content.push(heading(2, &part.title)),
            Kind::Text => content.extend(part.title.lines().map(|line| paragraph(line, "left"))),
            Kind::Figure => {
                content.push(heading(3, &part.title));
                content.extend(total_words(language, part).iter().chain(Some(&part.note).filter(|note| !note.is_empty())).map(|words| paragraph(words, "left")));
                let rows: Vec<_> = part.rows.iter().filter(|(_, figure)| !(part.dated && is_nothing(figure))).collect();
                let shown = rows.len().min(if part.dated { room } else { room.min(MOST_LISTED) });
                room -= shown;
                if shown > 0 {
                    let mut table = vec![table_row("tableHeader", &[part.columns.as_slice(), &[said(language, "Value")]].concat())];
                    table.extend(rows[..shown].iter().map(|(names, figure)| table_row("tableCell", &[names.as_slice(), &[figure_words(language, figure, &part.unit)]].concat())));
                    content.push(json!({ "type": "table", "content": table }));
                }
                let left = [(rows.len() > shown).then(|| say(language, "And {count} more.", &[("count", &(rows.len() - shown).to_string())])), (shown > 0 && rows.len() < part.rows.len()).then(|| said(language, "Dates with nothing are left out."))];
                content.extend(left.iter().flatten().map(|words| paragraph(words, "left")));
            }
        }
    }
    json!({ "format": 1, "kind": "print", "body": [{ "type": "prose", "props": { "doc": { "type": "doc", "content": content } } }] })
}

pub async fn theme_of(ctx: &Ctx) -> Result<Option<BrandTheme>, Error> {
    let read = ctx.tools().call("brands.theme.get", json!({})).await?;
    Ok(read.data().and_then(|data| serde_json::from_value(data.clone()).ok()))
}

pub async fn pdf_of(seams: &Seams, language: &'static str, theme: Option<&BrandTheme>, owner: Option<String>, now: i64, title: &str, about: &str, parts: &[Part]) -> Result<Vec<u8>, Error> {
    let document: Document = serde_json::from_value(printed(language, title, about, parts)).map_err(|e| Error::other(e.to_string()))?;
    let options = PrintOptions {
        title: title.to_owned(),
        language,
        saved_at: Some(iso_ms(now)),
        tokens: resolve_tokens(theme, None),
        fill: Arc::new(NO_FILL),
        data: None,
        base: None,
        field: None,
        image: None,
        sandbox: None,
        max_pages: None,
        owner,
    };
    let rendered = render_pdf(seams, &document, options).await.map_err(|e| match e {
        RenderError::Failed(error) => error,
        refusal => Error::other(refusal.to_string()),
    })?;
    Ok(rendered.bytes)
}
