// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::fmt::Write;
use std::io::Write as _;

use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::DateTime;
use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::shared::qr_matrix as matrix;
use madops_base::front::compression::{crc32, deflate};
use madops_base::record::{db_of, not_found, place_of};
use serde_json::{Value, json};

use crate::{
    links::colour,
    store::{SCAN_PATH, address, load},
};

const MARGIN: usize = 4;
const SIZE: usize = 512;

struct Code<'a> {
    cells: Vec<Vec<bool>>,
    foreground: &'a str,
    background: &'a str,
}

fn rgb(colour: &str) -> [u8; 3] {
    let digits = &colour[1..];
    let width = digits.len() / 3;
    std::array::from_fn(|i| {
        let value = u8::from_str_radix(&digits[i * width..(i + 1) * width], 16).unwrap();
        if width == 1 { value * 17 } else { value }
    })
}

impl Code<'_> {
    fn span(&self) -> usize {
        self.cells.len() + 2 * MARGIN
    }

    fn dark(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        self.cells.iter().enumerate().flat_map(|(r, row)| {
            row.iter()
                .enumerate()
                .filter_map(move |(c, &dark)| dark.then_some((c + MARGIN, r + MARGIN)))
        })
    }

    fn png(&self) -> Result<Vec<u8>, Error> {
        let mut file = b"\x89PNG\r\n\x1a\n".to_vec();
        let side = (SIZE as u32).to_be_bytes();
        chunk(
            &mut file,
            b"IHDR",
            &[side.as_slice(), &side, &[8, 6, 0, 0, 0]].concat(),
        );
        chunk(&mut file, b"pHYs", &[0, 0, 11, 19, 0, 0, 11, 19, 1]);
        let rgba = |colour| {
            let [r, g, b] = rgb(colour);
            [r, g, b, 255]
        };
        let foreground = rgba(self.foreground);
        let background = rgba(self.background);
        let mut pixels = Vec::with_capacity(SIZE * (SIZE * 4 + 1));
        let module = |p: usize| ((2 * p + 1) * self.span() / (SIZE * 2)).checked_sub(MARGIN);
        for y in 0..SIZE {
            pixels.push(0);
            let row = module(y).and_then(|r| self.cells.get(r));
            for x in 0..SIZE {
                let dark = row
                    .and_then(|r| r.get(module(x)?))
                    .copied()
                    .unwrap_or(false);
                pixels.extend_from_slice(if dark { &foreground } else { &background });
            }
        }
        let compressed = deflate(&pixels).map_err(|e| Error::other(e.to_string()))?;
        for part in compressed.chunks(8192) {
            chunk(&mut file, b"IDAT", part);
        }
        chunk(&mut file, b"IEND", &[]);
        Ok(file)
    }

    fn pdf(&self, now: i64) -> Result<Vec<u8>, Error> {
        let span = self.span();
        let scale = 250.0 / span as f64;
        let paint = |s| {
            let [r, g, b] = rgb(s).map(|v| v as f64 / 255.0);
            format!("/DeviceRGB cs\n{r} {g} {b} scn")
        };
        let mut content = format!(
            "1 0 0 -1 0 419.53 cm\nq\n1 0 0 1 23.82 24 cm\nq\n0 0 250 250 re W n\n{scale:.6} 0 0 {scale:.6} 0 0 cm\nq\n{}\n0 0 {span} {span} re f\nQ\nq\n{}\n",
            paint(self.background),
            paint(self.foreground)
        );
        for (x, y) in self.dark() {
            writeln!(content, "{x} {y} 1 1 re").unwrap();
        }
        content.push_str("f\nQ\nQ\nQ\n");
        let date = DateTime::from_timestamp_millis(now)
            .unwrap_or_default()
            .format("%Y%m%d%H%M%SZ")
            .to_string();
        let compressed = deflate(content.as_bytes()).map_err(|e| Error::other(e.to_string()))?;
        let mut stream = format!(
            "<< /Length {} /Filter /FlateDecode >>\nstream\n",
            compressed.len()
        )
        .into_bytes();
        stream.extend(compressed);
        stream.extend_from_slice(b"\nendstream");
        let info = format!(
            "<< /Title (QR code) /Producer (pdfmake) /Creator (pdfmake) /CreationDate (D:{date}) >>"
        );
        let objects: [&[u8];5] = [
            b"<< /Type /Catalog /Pages 2 0 R >>",
            b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 297.64 419.53] /Resources << >> /Contents 4 0 R >>",
            &stream,
            info.as_bytes()
        ];
        let mut pdf = b"%PDF-1.3\n%\xff\xff\xff\xff\n".to_vec();
        let mut xref = String::from("xref\n0 6\n0000000000 65535 f \n");
        for (i, obj) in objects.iter().enumerate() {
            writeln!(xref, "{:010} 00000 n ", pdf.len()).unwrap();
            writeln!(pdf, "{} 0 obj", i + 1).unwrap();
            pdf.extend_from_slice(obj);
            pdf.extend_from_slice(b"\nendobj\n");
        }
        let offset = pdf.len();
        writeln!(
            pdf,
            "{xref}trailer\n<< /Size 6 /Root 1 0 R /Info 5 0 R >>\nstartxref\n{offset}\n%%EOF"
        )
        .unwrap();
        Ok(pdf)
    }
}

fn chunk(file: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
    file.extend((data.len() as u32).to_be_bytes());
    let start = file.len();
    file.extend(tag);
    file.extend(data);
    file.extend(crc32(&file[start..]).to_be_bytes());
}

pub async fn render(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = load(
        db_of(&ctx)?,
        &place_of(&ctx.tenant)?,
        input["id"].as_str().unwrap_or_default(),
        false,
    )
    .await?
    .filter(|r| r.value("deleted_at").is_null())
    .ok_or_else(not_found)?;
    let encodes = address(&row, SCAN_PATH);
    let style = row.value("style");
    let code = Code {
        cells: matrix::encode(&encodes, style["logo"] == true)
            .ok_or_else(|| Error::other("code length overflow"))?,
        foreground: style["foreground"]
            .as_str()
            .filter(|v| colour(v))
            .unwrap_or("#000000"),
        background: style["background"]
            .as_str()
            .filter(|v| colour(v))
            .unwrap_or("#ffffff"),
    };
    let (mime, bytes) = match input["format"].as_str() {
        Some("svg") => ("image/svg+xml", matrix::svg(&code.cells, code.foreground, code.background)),
        Some("png") => ("image/png", code.png()?),
        _ => ("application/pdf", code.pdf(ctx.now())?),
    };
    Ok(json!({"contentType":mime,"contentBase64":STANDARD.encode(bytes),"encodes":encodes}))
}
