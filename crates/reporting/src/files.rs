// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::record::csv::to_csv;
use serde_json::Value;

fn clean(text: &str) -> String {
    let mut out = String::new();
    for unit in text.encode_utf16() {
        match unit {
            0x20..=0x7e => {
                let c = char::from(unit as u8);
                if matches!(c, '\\' | '(' | ')') {
                    out.push('\\');
                }
                out.push(c);
            }
            _ => out.push('?'),
        }
    }
    out
}

pub fn pdf_of(title: &str, lines: &[String]) -> Vec<u8> {
    let mut all: Vec<String> = vec![title.to_owned(), String::new()];
    all.extend(lines.iter().cloned());
    let mut pages: Vec<Vec<String>> = all.chunks(60).map(<[String]>::to_vec).collect();
    if pages.is_empty() {
        pages.push(vec![title.to_owned()]);
    }
    let mut objects: Vec<String> = Vec::new();
    let add = |objects: &mut Vec<String>, body: String| {
        objects.push(body);
        objects.len()
    };
    let catalog = add(&mut objects, String::new());
    let tree = add(&mut objects, String::new());
    let font = add(&mut objects, "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into());
    let mut kids: Vec<usize> = Vec::new();
    for page in &pages {
        let text = page.iter().enumerate().map(|(i, line)| format!("BT /F1 {} Tf 50 {} Td ({}) Tj ET", if i == 0 { 14 } else { 10 }, 790 - (i as i64) * 12, clean(line))).collect::<Vec<_>>().join("\n");
        let content = add(&mut objects, format!("<< /Length {} >>\nstream\n{text}\nendstream", text.len()));
        let kid = add(&mut objects, format!("<< /Type /Page /Parent {tree} 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 {font} 0 R >> >> /Contents {content} 0 R >>"));
        kids.push(kid);
    }
    objects[catalog - 1] = format!("<< /Type /Catalog /Pages {tree} 0 R >>");
    objects[tree - 1] = format!("<< /Type /Pages /Kids [{}] /Count {} >>", kids.iter().map(|k| format!("{k} 0 R")).collect::<Vec<_>>().join(" "), kids.len());
    let mut out = String::from("%PDF-1.4\n");
    let mut offsets: Vec<usize> = Vec::new();
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.push_str(&format!("{} 0 obj\n{body}\nendobj\n", i + 1));
    }
    let xref = out.len();
    out.push_str(&format!("xref\n0 {}\n0000000000 65535 f \n{}", objects.len() + 1, offsets.iter().map(|o| format!("{o:0>10} 00000 n \n")).collect::<String>()));
    out.push_str(&format!("trailer\n<< /Size {} /Root {catalog} 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1));
    out.into_bytes()
}

pub fn csv_of(rows: &[Vec<Value>]) -> Vec<u8> {
    to_csv(rows).into_bytes()
}
