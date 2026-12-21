// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::fmt;

use image::imageops;
use serde::Deserialize;

use super::{Pixels, millions, resize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Axis {
    Horizontal,
    Vertical,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum ImageOperation {
    Crop {
        x: u64,
        y: u64,
        width: u64,
        height: u64,
    },
    Resize {
        width: u64,
        height: u64,
    },
    Rotate {
        degrees: u16,
    },
    Flip {
        axis: Axis,
    },
    Adjust {
        brightness: Option<f64>,
        contrast: Option<f64>,
        saturation: Option<f64>,
    },
    Text {
        text: String,
        x: i64,
        y: i64,
        size: Option<u32>,
        color: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperationError {
    pub index: usize,
    pub message: String,
}

impl fmt::Display for OperationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for OperationError {}

pub fn parse_colour(value: &str) -> Option<[u8; 3]> {
    let digits = value.strip_prefix('#')?;
    if !digits.as_bytes().iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    let rgb = u32::from_str_radix(digits, 16).ok()?;
    match digits.len() {
        3 => Some([((rgb >> 8) & 15) as u8 * 17, ((rgb >> 4) & 15) as u8 * 17, (rgb & 15) as u8 * 17]),
        6 => Some([(rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8]),
        _ => None,
    }
}

fn adjust(image: &mut Pixels, brightness: f64, contrast: f64, saturation: f64) {
    let c = contrast * 2.55;
    let factor = (259.0 * (c + 255.0)) / (255.0 * (259.0 - c));
    let offset = factor * (brightness * 2.55 - 128.0) + 128.0;
    let keep = 1.0 + saturation / 100.0;
    let grey = [0.299, 0.587, 0.114];
    let matrix: [[f64; 3]; 3] = std::array::from_fn(|row| std::array::from_fn(|col| (1.0 - keep) * grey[col] + if row == col { keep } else { 0.0 }));
    for p in image.chunks_exact_mut(4) {
        let r = f64::from(p[0]);
        let g = f64::from(p[1]);
        let b = f64::from(p[2]);
        for (ch, [x, y, z]) in p[..3].iter_mut().zip(matrix) {
            let combined = (r * x + g * y + b * z) as f32;
            *ch = (f64::from(combined) * factor + offset) as u8;
        }
    }
}

fn glyph(ch: char) -> u64 {
    let mut upper = ch.to_uppercase();
    let first = upper.next();
    match first.filter(|_| upper.next().is_none()) {
        Some('A') => 0b01110100011000111111100011000110001,
        Some('B') => 0b11110100011000111110100011000111110,
        Some('C') => 0b01110100011000010000100001000101110,
        Some('D') => 0b11110100011000110001100011000111110,
        Some('E') => 0b11111100001000011110100001000011111,
        Some('F') => 0b11111100001000011110100001000010000,
        Some('G') => 0b01110100011000010111100011000101111,
        Some('H') => 0b10001100011000111111100011000110001,
        Some('I') => 0b01110001000010000100001000010001110,
        Some('J') => 0b00111000100001000010000101001001100,
        Some('K') => 0b10001100101010011000101001001010001,
        Some('L') => 0b10000100001000010000100001000011111,
        Some('M') => 0b10001110111010110101100011000110001,
        Some('N') => 0b10001110011010110011100011000110001,
        Some('O') => 0b01110100011000110001100011000101110,
        Some('P') => 0b11110100011000111110100001000010000,
        Some('Q') => 0b01110100011000110001101011001001101,
        Some('R') => 0b11110100011000111110101001001010001,
        Some('S') => 0b01111100001000001110000010000111110,
        Some('T') => 0b11111001000010000100001000010000100,
        Some('U') => 0b10001100011000110001100011000101110,
        Some('V') => 0b10001100011000110001100010101000100,
        Some('W') => 0b10001100011000110101101011010101010,
        Some('X') => 0b10001100010101000100010101000110001,
        Some('Y') => 0b10001100010101000100001000010000100,
        Some('Z') => 0b11111000010001000100010001000011111,
        Some('0') => 0b01110100011001110101110011000101110,
        Some('1') => 0b00100011000010000100001000010001110,
        Some('2') => 0b01110100010000100010001000100011111,
        Some('3') => 0b11111000100010000010000011000101110,
        Some('4') => 0b00010001100101010010111110001000010,
        Some('5') => 0b11111100001111000001000011000101110,
        Some('6') => 0b00110010001000011110100011000101110,
        Some('7') => 0b11111000010001000100010000100001000,
        Some('8') => 0b01110100011000101110100011000101110,
        Some('9') => 0b01110100011000101111000010001001100,
        Some(' ') => 0b00000000000000000000000000000000000,
        Some('.') => 0b00000000000000000000000000110001100,
        Some(',') => 0b00000000000000000000001100010001000,
        Some('!') => 0b00100001000010000100001000000000100,
        Some('?') => 0b01110100010000100010001000000000100,
        Some('-') => 0b00000000000000011111000000000000000,
        Some(':') => 0b00000011000110000000011000110000000,
        Some('\'') => 0b00100001000100000000000000000000000,
        Some('&') => 0b01100100101010001000101011001001101,
        Some('@') => 0b01110100010000101101101011010101110,
        Some('#') => 0b01010010101111101010111110101001010,
        Some('/') => 0b00000000010001000100010001000000000,
        Some('%') => 0b11000110010001000100010001001100011,
        Some('+') => 0b00000001000010011111001000010000000,
        Some('(') => 0b00010001000100001000010000010000010,
        Some(')') => 0b01000001000001000010000100010001000,
        Some('"') => 0b01010010100101000000000000000000000,
        Some('$') => 0b00100011111010001110001011111000100,
        _ => 0b11111100011000110001100011000111111,
    }
}

fn text(image: &mut Pixels, value: &str, x: u32, y: u32, size: u32, colour: [u8; 3]) {
    let scale = (size.saturating_add(4) / 8).clamp(1, 64);
    let available = (image.width() - x, image.height() - y);
    let columns = available.0.div_ceil(6 * scale) as usize;
    let rows = available.1.div_ceil(9 * scale) as usize;
    let lines: Vec<Vec<u64>> = value.split('\n').take(rows).map(|line| line.chars().take(columns).map(glyph).collect()).collect();
    let width = lines.iter().map(Vec::len).max().unwrap_or_default().max(1) as u32 * 6 * scale;
    let height = lines.len() as u32 * 9 * scale;
    let right = x + width.min(available.0);
    let bottom = y + height.min(available.1);
    let tile_end = |end: u32| end.saturating_add(127) & !127;
    for py in (y & !127)..tile_end(bottom).min(image.height()) {
        for px in (x & !127)..tile_end(right).min(image.width()) {
            let p = image.get_pixel_mut(px, py);
            let alpha = f32::from(p[3]) / 255.;
            for c in &mut p.0[..3] {
                *c = if alpha == 0.0 { 0 } else { ((f32::from(*c) / 255. * alpha / alpha) * 255.) as u8 };
            }
        }
    }
    for (row, line) in lines.iter().enumerate() {
        for (column, mask) in line.iter().enumerate() {
            for i in 0..35 {
                if mask & (1 << (34 - i)) == 0 {
                    continue;
                }
                let x0 = x + (column as u32 * 6 + i % 5) * scale;
                let y0 = y + (row as u32 * 9 + i / 5) * scale;
                for py in y0..(y0 + scale).min(bottom) {
                    for px in x0..(x0 + scale).min(right) {
                        image.get_pixel_mut(px, py).0 = [colour[0], colour[1], colour[2], 255];
                    }
                }
            }
        }
    }
}

pub fn apply_operations(mut image: Pixels, operations: &[ImageOperation], max_pixels: u64) -> Result<Pixels, OperationError> {
    for (index, op) in operations.iter().enumerate() {
        let (w, h) = image.dimensions();
        let error = |message: String| OperationError { index, message };
        let outside = |what: &str| error(format!("{what} falls outside the image, which is {w} by {h} pixels at this step."));
        match *op {
            ImageOperation::Crop { x, y, width, height } => {
                if width == 0 || height == 0 || x.saturating_add(width) > w.into() || y.saturating_add(height) > h.into() {
                    return Err(outside("The crop"));
                }
                image = imageops::crop_imm(&image, x as u32, y as u32, width as u32, height as u32).to_image();
            }
            ImageOperation::Resize { width, height } => {
                if width == 0 || height == 0 || width.saturating_mul(height) > max_pixels || width > u32::MAX.into() || height > u32::MAX.into() {
                    return Err(error(format!("The new size is too large (at most {} million pixels).", millions(max_pixels))));
                }
                image = resize::resize(image, width as u32, height as u32);
            }
            ImageOperation::Rotate { degrees } => match degrees {
                90 => image = imageops::rotate90(&image),
                180 => imageops::rotate180_in_place(&mut image),
                270 => image = imageops::rotate270(&image),
                _ => return Err(error("Invalid rotation angle".into())),
            },
            ImageOperation::Flip { axis } => match axis {
                Axis::Horizontal => imageops::flip_horizontal_in_place(&mut image),
                Axis::Vertical => imageops::flip_vertical_in_place(&mut image),
            },
            ImageOperation::Adjust {
                brightness,
                contrast,
                saturation,
            } => {
                let values = [brightness, contrast, saturation].map(Option::unwrap_or_default);
                if values.iter().any(|v| !(-100.0..=100.0).contains(v)) {
                    return Err(error("Brightness, contrast and saturation each go from -100 to 100.".into()));
                }
                if values == [0.0; 3] {
                    return Err(error(
                        "This adjustment changes nothing: give a brightness, contrast or saturation other than 0.".into(),
                    ));
                }
                adjust(&mut image, values[0], values[1], values[2]);
            }
            ImageOperation::Text {
                text: ref value,
                x,
                y,
                size,
                ref color,
            } => {
                if !(0..i64::from(w)).contains(&x) || !(0..i64::from(h)).contains(&y) {
                    return Err(outside("The text"));
                }
                let colour = parse_colour(color.as_deref().unwrap_or("#000000"))
                    .ok_or_else(|| error("The colour must be written as #rgb or #rrggbb, such as #ff0000.".into()))?;
                text(&mut image, value, x as u32, y as u32, size.unwrap_or(16), colour);
            }
        }
    }
    Ok(image)
}
