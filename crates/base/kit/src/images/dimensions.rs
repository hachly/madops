// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::io::Cursor;

use image::{ImageDecoder, ImageReader};
use quick_xml::{Reader, XmlVersion, events::Event};

use crate::photo::{orientation_of, turns};

pub fn image_size(bytes: &[u8], content_type: &str) -> Option<(u32, u32)> {
    let (w, h) = if content_type == "image/bmp" {
        (
            i32::from_le_bytes(bytes.get(18..22)?.try_into().ok()?).unsigned_abs(),
            i32::from_le_bytes(bytes.get(22..26)?.try_into().ok()?).unsigned_abs(),
        )
    } else if bytes.starts_with(b"GIF89a") || bytes.starts_with(b"GIF87a") {
        gif(bytes)?
    } else if bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") {
        tiff(bytes)?
    } else if bytes.get(4..8) == Some(b"ftyp") {
        heif(bytes)?
    } else {
        let reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
        if reader.format().is_none() {
            return svg(bytes).filter(|(w, h)| *w > 0 && *h > 0);
        }
        let mut decoder = reader.into_decoder().ok()?;
        let (w, h) = decoder.dimensions();
        if turns(orientation_of(decoder.exif_metadata().ok().flatten())) {
            (h, w)
        } else {
            (w, h)
        }
    };
    (w > 0 && h > 0).then_some((w, h))
}

pub(super) fn gif(bytes: &[u8]) -> Option<(u32, u32)> {
    let word = |at| Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?) as u32);
    let palette = |flags: u8| if flags & 128 == 0 { 0 } else { 6usize << (flags & 7) };
    let skip_blocks = |mut at: usize| loop {
        let len = usize::from(*bytes.get(at)?);
        at += len + 1;
        if len == 0 {
            return Some(at);
        }
    };
    let mut pos = 13 + palette(*bytes.get(10)?);
    while *bytes.get(pos)? == 0x21 {
        pos = skip_blocks(pos + 2)?;
    }
    if *bytes.get(pos)? != 0x2c {
        return None;
    }
    let right = word(pos + 1)? + word(pos + 5)?;
    let bottom = word(pos + 3)? + word(pos + 7)?;
    skip_blocks(pos + 11 + palette(*bytes.get(pos + 9)?))?;
    let (w, h) = (word(6)?, word(8)?);
    if w == 0 || h == 0 || w > 2048 || h > 2048 || matches!((w, h), (640, 480) | (800, 600) | (1024, 768) | (1280, 1024) | (1600, 1200)) {
        return Some((right, bottom));
    }
    Some((w.max(right), h.max(bottom)))
}

fn tiff(bytes: &[u8]) -> Option<(u32, u32)> {
    let little = bytes[0] == b'I';
    let short = if little { u16::from_le_bytes } else { u16::from_be_bytes };
    let long = if little { u32::from_le_bytes } else { u32::from_be_bytes };
    let offset = long(bytes.get(4..8)?.try_into().ok()?) as usize;
    let data = bytes.get(offset..)?;
    let count = short(data.get(..2)?.try_into().ok()?) as usize;
    let mut width = 0;
    let mut height = 0;
    let mut turned = false;
    let mut pixels = false;
    for entry in data.get(2..2 + 12 * count)?.chunks_exact(12) {
        let tag = short(entry[..2].try_into().ok()?);
        if matches!(tag, 273 | 324) {
            pixels = true;
        }
        if long(entry[4..8].try_into().ok()?) != 1 {
            continue;
        }
        let n = match short(entry[2..4].try_into().ok()?) {
            3 => short(entry[8..10].try_into().ok()?) as u32,
            4 => long(entry[8..12].try_into().ok()?),
            _ => continue,
        };
        match tag {
            256 => width = n,
            257 => height = n,
            274 => turned = (5..=8).contains(&n),
            _ => {}
        }
    }
    pixels.then_some(if turned { (height, width) } else { (width, height) })
}

fn be32(bytes: &[u8]) -> Option<u32> {
    Some(u32::from_be_bytes(bytes.get(..4)?.try_into().ok()?))
}

fn boxes(mut bytes: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    std::iter::from_fn(move || {
        let size = be32(bytes)? as usize;
        let (header, end) = match size {
            0 => (8, bytes.len()),
            1 => (16, usize::try_from(u64::from_be_bytes(bytes.get(8..16)?.try_into().ok()?)).ok()?),
            _ => (8, size),
        };
        let data = bytes.get(header..end)?;
        let tag = &bytes[4..8];
        bytes = &bytes[end..];
        Some((tag, data))
    })
}

fn get_box<'a>(data: &'a [u8], name: &[u8]) -> Option<&'a [u8]> {
    boxes(data).find(|(tag, _)| *tag == name).map(|(_, d)| d)
}

fn heif(bytes: &[u8]) -> Option<(u32, u32)> {
    let meta = get_box(bytes, b"meta")?.get(4..)?;
    let primary = get_box(meta, b"pitm")?;
    let id = if *primary.first()? == 0 {
        u16::from_be_bytes(primary.get(4..6)?.try_into().ok()?) as u32
    } else {
        be32(primary.get(4..)?)?
    };
    let props = get_box(meta, b"iprp")?;
    let index = get_box(props, b"ipma")?;
    let wide = index.get(3)? & 1 == 1;
    let mut entries = index.get(8..)?;
    for _ in 0..be32(&index[4..])? {
        let (item, n) = if index[0] == 0 {
            (u16::from_be_bytes(entries.get(..2)?.try_into().ok()?) as u32, 2)
        } else {
            (be32(entries)?, 4)
        };
        let step = if wide { 2 } else { 1 };
        let size = *entries.get(n)? as usize * step;
        let data = entries.get(n + 1..n + 1 + size)?;
        entries = entries.get(n + 1 + size..)?;
        if item != id {
            continue;
        }
        let indices: std::collections::HashSet<usize> = data
            .chunks_exact(step)
            .map(|v| {
                if wide {
                    (u16::from_be_bytes([v[0], v[1]]) & 0x7fff) as usize
                } else {
                    (v[0] & 127) as usize
                }
            })
            .collect();
        let mut dimensions = None;
        let mut turn = false;
        for (i, (tag, value)) in boxes(get_box(props, b"ipco")?).enumerate() {
            if !indices.contains(&(i + 1)) {
                continue;
            }
            match tag {
                b"ispe" => dimensions = Some((be32(value.get(4..)?)?, be32(value.get(8..)?)?)),
                b"irot" => turn = value.first()? & 1 == 1,
                _ => {}
            }
        }
        let (w, h) = dimensions?;
        return Some(if turn { (h, w) } else { (w, h) });
    }
    None
}

type Attributes = HashMap<String, String>;

fn length(text: &str, em: f64) -> Option<f64> {
    let raw = text.trim();
    let value = raw.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let unit = &raw[value.len()..];
    let ratio = match unit.to_ascii_lowercase().as_str() {
        "" | "px" | "pt" => 1.0,
        "in" => 72.0,
        "cm" => 72.0 / 2.54,
        "mm" => 72.0 / 25.4,
        "pc" => 12.0,
        "em" => em,
        "ex" => em * 0.5,
        _ => return None,
    };
    let n = value.parse::<f64>().ok()? * ratio;
    n.is_finite().then_some(n)
}

fn svg_view(attrs: &Attributes) -> Option<(f64, f64)> {
    let em = attrs.get("font-size").and_then(|s| length(s, 12.)).unwrap_or(12.);
    let dimension = |key| length(attrs.get(key)?, em).filter(|n| *n >= 0.);
    let w = dimension("width");
    let h = dimension("height");
    if let (Some(w), Some(h)) = (w, h) {
        return Some((w, h));
    }
    let mut vb = attrs
        .get("viewBox")?
        .split(|c: char| c == ',' || c.is_ascii_whitespace())
        .filter(|s| !s.is_empty())
        .map(str::parse::<f64>);
    let _x = vb.next()?.ok()?;
    let _y = vb.next()?.ok()?;
    let vw = vb.next()?.ok()?;
    let vh = vb.next()?.ok()?;
    if vb.next().is_some() || vw <= 0. || vh <= 0. {
        return None;
    }
    Some((w.unwrap_or_else(|| h.unwrap_or(vh) * vw / vh), h.unwrap_or_else(|| w.unwrap_or(vw) * vh / vw)))
}

fn bounds(shape: &[u8], attrs: &Attributes) -> Option<[f64; 4]> {
    let coord = |name: &str| {
        attrs.get(name)
            .and_then(|s| {
                if let Some(percent) = s.trim().strip_suffix('%') {
                    Some(percent.parse::<f64>().ok()? / 100.)
                } else {
                    length(s, 12.)
                }
            })
            .unwrap_or_default()
    };
    let (x, y, w, h) = match shape {
        b"rect" | b"image" => (coord("x"), coord("y"), coord("width"), coord("height")),
        b"circle" | b"ellipse" => {
            let (rx, ry) = if shape == b"circle" {
                (coord("r"), coord("r"))
            } else {
                (coord("rx"), coord("ry"))
            };
            (coord("cx") - rx, coord("cy") - ry, rx * 2., ry * 2.)
        }
        _ => return None,
    };
    (w > 0. && h > 0.).then_some([x, y, x + w, y + h])
}

pub(crate) fn svg(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut xml = Reader::from_str(std::str::from_utf8(bytes).ok()?);
    xml.config_mut().expand_empty_elements = true;
    let mut root = false;
    let mut depth = 0usize;
    let mut view = None;
    let mut rect: Option<[f64; 4]> = None;
    loop {
        match xml.read_event().ok()? {
            Event::Start(element) => {
                let name = element.name();
                if depth == 0 {
                    if root || name.as_ref() != b"svg" {
                        return None;
                    }
                    root = true;
                }
                depth += 1;
                let mut attrs = Attributes::new();
                for attr in element.attributes() {
                    let attr = attr.ok()?;
                    let key = std::str::from_utf8(attr.key.as_ref()).ok()?;
                    if (view.is_none()
                        && matches!(
                            key,
                            "width" | "height" | "viewBox" | "font-size" | "style" | "x" | "y" | "cx" | "cy" | "r" | "rx" | "ry"
                        ))
                        || (depth == 1 && key == "xmlns")
                    {
                        attrs.insert(
                            key.into(),
                            attr.decoded_and_normalized_value(XmlVersion::Implicit1_0, xml.decoder()).ok()?.into_owned(),
                        );
                    }
                }
                if let Some(style) = attrs.remove("style") {
                    for (k, v) in style.split(';').filter_map(|kv| kv.split_once(':')) {
                        attrs.insert(k.trim().to_lowercase(), v.trim().into());
                    }
                }
                if depth == 1 {
                    if attrs.get("xmlns").is_some_and(|s| s != "http://www.w3.org/2000/svg") {
                        return None;
                    }
                    view = svg_view(&attrs);
                } else if view.is_none()
                    && let Some([x, y, r, b]) = bounds(name.as_ref(), &attrs)
                {
                    rect = Some(match rect {
                        Some([a, c, d, e]) => [x.min(a), y.min(c), r.max(d), b.max(e)],
                        None => [x, y, r, b],
                    });
                }
            }
            Event::Text(text) if depth == 0 && !text.decode().ok()?.trim().is_empty() => return None,
            Event::End(_) => depth = depth.checked_sub(1)?,
            Event::Eof if depth == 0 => break,
            Event::Eof => return None,
            _ => {}
        }
    }
    let (w, h) = view.or_else(|| rect.map(|[x, y, r, b]| (r - x, b - y)))?;
    let (w, h) = (w.round() as u32, h.round() as u32);
    (w <= i32::MAX as u32 && h <= i32::MAX as u32).then_some((w, h))
}
