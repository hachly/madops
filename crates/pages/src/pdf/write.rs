// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{self, Write};

use chrono::{DateTime, Utc};
use madops_base::front::compression::deflate;
use madops_base::identity::crypto::{hex, sha256};
use madops_base::js::date_parse;

use super::*;

#[derive(Default)]
struct File(Vec<Vec<u8>>);

impl File {
    fn object(&mut self, body: impl Into<Vec<u8>>) -> usize {
        self.0.push(body.into());
        self.0.len()
    }

    fn stream(&mut self, attributes: &str, bytes: &[u8], compress: bool) -> io::Result<usize> {
        let compressed;
        let data = if compress {
            compressed = deflate(bytes)?;
            &compressed[..]
        } else {
            bytes
        };
        let filter = if compress { "/Filter /FlateDecode" } else { "" };
        let mut stream = format!("<< {attributes} {filter} /Length {} >>\nstream\n", data.len()).into_bytes();
        stream.extend_from_slice(data);
        stream.extend_from_slice(b"\nendstream");
        Ok(self.object(stream))
    }

    fn image(&mut self, image: &Image) -> io::Result<usize> {
        let w = image.width;
        let h = image.height;
        let shape = format!("/Type /XObject /Subtype /Image /Width {w} /Height {h} /BitsPerComponent 8");
        let mut attrs = format!(
            "{shape} /ColorSpace /{}",
            match image.components {
                1 => "DeviceGray",
                4 => "DeviceCMYK",
                _ => "DeviceRGB",
            }
        );
        if image.jpeg {
            attrs.push_str(" /Filter /DCTDecode");
        }
        if image.components == 4 {
            attrs.push_str(" /Decode [1 0 1 0 1 0 1 0]");
        }
        if !image.alpha.is_empty() {
            let smask = self.stream(&format!("{shape} /ColorSpace /DeviceGray"), &image.alpha, true)?;
            attrs.push_str(&format!(" /SMask {smask} 0 R"));
        }
        self.stream(&attrs, &image.pixels, !image.jpeg)
    }

    fn font(&mut self, font: &FontUse) -> io::Result<usize> {
        let face = &font.face;
        let name = &face.name;
        if face.bytes.is_empty() {
            return Ok(self.object(format!("<< /Type /Font /Subtype /Type1 /BaseFont /{name} /Encoding /WinAnsiEncoding >>")));
        }
        let subset = font::subset(&face.bytes, font.mapping.keys().copied());
        let (name, bytes) = match &subset {
            Some((postscript, bytes)) => {
                let tag: String = font.id.to_string().bytes().map(|digit| char::from(b'A' + (digit - b'0'))).collect();
                (format!("{tag:Z<6}+{postscript}"), bytes)
            }
            None => (name.clone(), &face.bytes),
        };
        let stream = self.stream(&format!("/Length1 {}", bytes.len()), bytes, true)?;
        let ascent = face.ascent * 1000.;
        let descent = face.descent * 1000.;
        let descriptor=self.object(format!("<< /Type /FontDescriptor /FontName /{name} /Flags 4 /FontBBox [-700 -500 2000 1300] /ItalicAngle 0 /Ascent {ascent:.0} /Descent {descent:.0} /CapHeight {ascent:.0} /StemV 80 /FontFile2 {stream} 0 R >>"));
        let mut unicode="/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n/CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n".to_owned();
        let mut widths = String::new();
        for chunk in font.mapping.iter().collect::<Vec<_>>().chunks(100) {
            let _ = writeln!(unicode, "{} beginbfchar", chunk.len());
            for &(code, ch) in chunk {
                let _ = write!(widths, "{code} [{:.4}] ", face.width(*code) * 1000.);
                let _ = write!(unicode, "<{code:04X}> <");
                for part in ch.encode_utf16(&mut [0; 2]) {
                    let _ = write!(unicode, "{part:04X}");
                }
                unicode.push_str(">\n");
            }
            unicode.push_str("endbfchar\n");
        }
        unicode.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend");
        let cmap = self.stream("", unicode.as_bytes(), true)?;
        let descendant=self.object(format!("<< /Type /Font /Subtype /CIDFontType2 /BaseFont /{name} /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /FontDescriptor {descriptor} 0 R /CIDToGIDMap /Identity /W [{widths}] >>"));
        Ok(self
            .object(format!("<< /Type /Font /Subtype /Type0 /BaseFont /{name} /Encoding /Identity-H /DescendantFonts [{descendant} 0 R] /ToUnicode {cmap} 0 R >>")))
    }

    fn finish(self, root: usize, info: usize) -> io::Result<Vec<u8>> {
        let mut out = b"%PDF-1.3\n%\xff\xff\xff\xff\n".to_vec();
        let count = self.0.len() + 1;
        let mut table = format!("xref\n0 {count}\n0000000000 65535 f \n");
        for (i, obj) in self.0.into_iter().enumerate() {
            let _ = writeln!(table, "{:010} 00000 n ", out.len());
            writeln!(out, "{} 0 obj", i + 1)?;
            out.extend(obj);
            out.extend_from_slice(b"\nendobj\n");
        }
        let start = out.len();
        let id = hex(&sha256(&out));
        let id = &id[..32];
        writeln!(out, "{table}trailer\n<< /Size {count} /Root {root} 0 R /Info {info} 0 R /ID [<{id}> <{id}>] >>\nstartxref\n{start}\n%%EOF")?;
        Ok(out)
    }
}

fn string(text: &str) -> String {
    let mut s = String::from("<");
    if text.is_ascii() {
        for b in text.bytes() {
            let _ = write!(s, "{b:02X}");
        }
    } else {
        s.push_str("FEFF");
        for u in text.encode_utf16() {
            let _ = write!(s, "{u:04X}");
        }
    }
    s.push('>');
    s
}

fn colour(value: &str) -> String {
    let hex = value.trim_start_matches('#');
    let n = u32::from_str_radix(hex, 16).unwrap_or_default();
    let (r, g, b) = if hex.len() == 3 { ((n >> 8) * 17, ((n >> 4) & 15) * 17, (n & 15) * 17) } else { ((n >> 16) & 255, (n >> 8) & 255, n & 255) };
    format!("{:.6} {:.6} {:.6}", r as f64 / 255., g as f64 / 255., b as f64 / 255.)
}

struct FontUse {
    face: Arc<Face>,
    mapping: BTreeMap<u16, char>,
    id: usize,
}

fn page(file: &mut File, fonts: &mut BTreeMap<String, FontUse>, page: Row) -> io::Result<(usize, String)> {
    let mut commands = String::new();
    let mut annotations = String::new();
    for Item { x, y, mark } in page.items {
        let y = HEIGHT - y;
        match mark {
            Mark::Text { text, face, size, colour: fill, link, width } => {
                let id = fonts.len() + 1;
                let font = fonts.entry(face.name.clone()).or_insert_with(|| FontUse { face: face.clone(), mapping: BTreeMap::new(), id });
                let _ = write!(commands, "{} rg BT /F{} {size:.4} Tf 1 0 0 1 {x:.4} {y:.4} Tm [<", colour(&fill), font.id);
                let mut previous = 0;
                let mut emit = |ch: char, code: u16| {
                    let adjust = -1000.0 * face.kerning(previous, code);
                    if adjust != 0. {
                        let _ = write!(commands, ">{adjust:.3}<");
                    }
                    previous = code;
                    if face.bytes.is_empty() {
                        if code == 0 {
                            for unit in ch.encode_utf16(&mut [0; 2]) {
                                let _ = write!(commands, "{unit:X}");
                            }
                        } else {
                            let _ = write!(commands, "{code:X}");
                        }
                    } else {
                        font.mapping.entry(code).or_insert(ch);
                        let _ = write!(commands, "{code:04X}");
                    }
                };
                if let Some(glyphs) = face.visual(&text) {
                    for (ch, code) in glyphs {
                        emit(ch, code);
                    }
                } else {
                    for ch in text.chars() {
                        emit(ch, face.code(ch));
                    }
                }
                commands.push_str(">] TJ ET\n");
                if let Some(href) = link {
                    let annotation = file.object(format!(
                        "<< /Type /Annot /Subtype /Link /Rect [{x:.4} {:.4} {:.4} {:.4}] /Border [0 0 0] /A << /S /URI /URI {} >> >>",
                        y + face.descent * size,
                        x + width,
                        y + face.ascent * size,
                        string(&href)
                    ));
                    let _ = write!(annotations, " {annotation} 0 R");
                }
            }
            Mark::Picture { index, width, height } => {
                let _ = writeln!(commands, "q {width:.4} 0 0 {height:.4} {x:.4} {:.4} cm /I{index} Do Q", y - height);
            }
            Mark::Path { path, fill, stroke, weight, .. } => {
                let _ = write!(commands, "q 1 0 0 -1 {x:.4} {y:.4} cm {weight:.4} w ");
                if let Some(c) = &fill {
                    let _ = write!(commands, "{} rg ", colour(c));
                }
                if let Some(c) = &stroke {
                    let _ = write!(commands, "{} RG ", colour(c));
                }
                let op = if fill.is_none() {
                    "S"
                } else if stroke.is_none() {
                    "f"
                } else {
                    "B"
                };
                let _ = writeln!(commands, "{path} {op} Q");
            }
        }
    }
    Ok((file.stream("", commands.as_bytes(), true)?, annotations))
}

pub(super) fn pdf(pages: Vec<Row>, images: Vec<Image>, title: &str, saved_at: &str) -> io::Result<Vec<u8>> {
    let mut file = File::default();
    let mut fonts = BTreeMap::new();
    let mut streams = Vec::new();
    for row in pages {
        streams.push(page(&mut file, &mut fonts, row)?);
    }
    let mut resources = "<< /Font <<".to_string();
    for font in fonts.values() {
        let _ = write!(resources, " /F{} {} 0 R", font.id, file.font(font)?);
    }
    resources.push_str(" >> /XObject <<");
    for (index, image) in images.iter().enumerate() {
        let _ = write!(resources, " /I{index} {} 0 R", file.image(image)?);
    }
    resources.push_str(" >> >>");
    let resources = file.object(resources);
    let count = streams.len();
    let parent = file.0.len() + count + 1;
    let mut kids = String::new();
    for (stream, annotations) in streams {
        let annots = if annotations.is_empty() { String::new() } else { format!(" /Annots [{annotations}]") };
        let id = file.object(format!(
            "<< /Type /Page /Parent {parent} 0 R /MediaBox [0 0 {WIDTH} {HEIGHT}] /Resources {resources} 0 R /Contents {stream} 0 R{annots} >>"
        ));
        let _ = write!(kids, " {id} 0 R");
    }
    file.object(format!("<< /Type /Pages /Count {count} /Kids [{kids}] >>"));
    let root = file.object(format!("<< /Type /Catalog /Pages {parent} 0 R >>"));
    let date = date_parse(saved_at).and_then(DateTime::<Utc>::from_timestamp_millis).map(|d| d.format("D:%Y%m%d%H%M%SZ").to_string()).unwrap_or_default();
    let info = file.object(format!("<< /Title {} /Producer (pdfmake) /Creator (pdfmake) /CreationDate ({date}) /ModDate ({date}) >>", string(title)));
    file.finish(root, info)
}
