// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::front::compression::{crc32, inflate};
use madops_base::js::node_base64;
use madops_base::shared::js::is_space;

pub struct Image {
    pub width: usize,
    pub height: usize,
    pub components: usize,
    pub jpeg: bool,
    pub pixels: Vec<u8>,
    pub alpha: Vec<u8>,
}

pub fn printable(value: &str) -> bool {
    let Some((prefix, raw)) = value.split_once(',') else { return false };
    matches!(prefix.to_ascii_lowercase().as_str(), "data:image/jpeg;base64" | "data:image/jpg;base64" | "data:image/png;base64")
        && !raw.is_empty()
        && raw.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=') || is_space(c))
}

fn u32_at(data: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?) as usize)
}

fn u16_at(data: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_be_bytes(data.get(at..at + 2)?.try_into().ok()?) as usize)
}

struct Png<'a> {
    width: usize,
    height: usize,
    bits: usize,
    kind: u8,
    channels: usize,
    interlaced: bool,
    palette: &'a [u8],
    transparency: &'a [u8],
    idat: Vec<u8>,
}

impl<'a> Png<'a> {
    fn parse(bytes: &'a [u8], header_only: bool) -> Option<Self> {
        if !bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") || bytes.len() < 33 {
            return None;
        }
        let width = u32_at(bytes, 16)?;
        let height = u32_at(bytes, 20)?;
        let bits = bytes[24] as usize;
        let kind = bytes[25];
        let channels = match kind {
            0 if matches!(bits, 1 | 2 | 4 | 8 | 16) => 1,
            2 if matches!(bits, 8 | 16) => 3,
            3 if matches!(bits, 1 | 2 | 4 | 8) => 1,
            4 if matches!(bits, 8 | 16) => 2,
            6 if matches!(bits, 8 | 16) => 4,
            _ => return None,
        };
        if width == 0 || height == 0 || width > 0x7fff_ffff || height > 0x7fff_ffff || bytes[26] != 0 || bytes[27] != 0 || bytes[28] > 1 {
            return None;
        }
        let mut png = Self { width, height, bits, kind, channels, interlaced: bytes[28] == 1, palette: &[], transparency: &[], idat: Vec::new() };
        let mut pos = 8;
        loop {
            let size = u32_at(bytes, pos)?;
            let name = bytes.get(pos + 4..pos + 8)?;
            if name == b"IDAT" && header_only {
                break;
            }
            let end = pos + 8 + size;
            let data = bytes.get(pos + 8..end)?;
            if name == b"IHDR" && crc32(&bytes[pos + 4..end]) as usize != u32_at(bytes, end)? {
                return None;
            }
            match name {
                b"IDAT" => png.idat.extend_from_slice(data),
                b"PLTE" => png.palette = data,
                b"tRNS" => png.transparency = data,
                b"IEND" => {
                    if png.idat.is_empty() {
                        return None;
                    }
                    break;
                }
                _ => {}
            }
            pos = end + 4;
        }
        if kind == 3 && png.palette.is_empty() {
            return None;
        }
        Some(png)
    }

    fn decode(self) -> Option<Image> {
        let pixels = self.width.checked_mul(self.height)?;
        let components = if matches!(self.kind, 0 | 4) { 1 } else { 3 };
        let mut image = Image { width: self.width, height: self.height, components, jpeg: false, pixels: vec![0; pixels * components], alpha: Vec::new() };
        if matches!(self.kind, 4 | 6) || !self.transparency.is_empty() {
            image.alpha.resize(pixels, 255);
        }
        let passes: &[(usize, usize, usize, usize)] =
            if self.interlaced { &[(0, 0, 8, 8), (4, 0, 8, 8), (0, 4, 4, 8), (2, 0, 4, 4), (0, 2, 2, 4), (1, 0, 2, 2), (0, 1, 1, 2)] } else { &[(0, 0, 1, 1)] };
        let stride = (self.channels * self.bits).div_ceil(8);
        let size = passes
            .iter()
            .map(|&(x, y, dx, dy)| {
                let w = self.width.saturating_sub(x).div_ceil(dx);
                if w == 0 { 0 } else { ((w * self.bits * self.channels).div_ceil(8) + 1) * self.height.saturating_sub(y).div_ceil(dy) }
            })
            .sum();
        let mut bytes = inflate(&self.idat, size).ok()?;
        if bytes.len() != size {
            return None;
        }
        let mut pos = 0;
        for &(x0, y0, dx, dy) in passes {
            if x0 >= self.width || y0 >= self.height {
                continue;
            }
            let w = (self.width - x0).div_ceil(dx);
            let width = (w * self.bits * self.channels).div_ceil(8);
            for y in (y0..self.height).step_by(dy) {
                let filter = bytes[pos];
                pos += 1;
                for i in 0..width {
                    let left = if i >= stride { bytes[pos + i - stride] } else { 0 };
                    let up = if y > y0 { bytes[pos + i - width - 1] } else { 0 };
                    let prior = if y > y0 && i >= stride { bytes[pos + i - width - 1 - stride] } else { 0 };
                    let add = match filter {
                        0 => 0,
                        1 => left,
                        2 => up,
                        3 => ((left as u16 + up as u16) / 2) as u8,
                        4 => {
                            let p = left as i32 + up as i32 - prior as i32;
                            let (a, b, c) = ((p - left as i32).abs(), (p - up as i32).abs(), (p - prior as i32).abs());
                            if a <= b && a <= c {
                                left
                            } else if b <= c {
                                up
                            } else {
                                prior
                            }
                        }
                        _ => return None,
                    };
                    bytes[pos + i] = bytes[pos + i].wrapping_add(add);
                }
                let row = &bytes[pos..pos + width];
                for i in 0..w {
                    let index = y * self.width + x0 + i * dx;
                    let sample = |c: usize| {
                        let at = (i * self.channels + c) * self.bits;
                        if self.bits == 16 {
                            u16::from_be_bytes([row[at / 8], row[at / 8 + 1]])
                        } else {
                            (row[at / 8] as u16 >> (8 - self.bits - at % 8)) & ((1 << self.bits) - 1)
                        }
                    };
                    let to_byte = |n: u16| if self.bits == 16 { (n >> 8) as u8 } else { (n * 255 / ((1 << self.bits) - 1)) as u8 };
                    if self.kind == 3 {
                        let pixel = sample(0) as usize;
                        image.pixels[index * 3..index * 3 + 3].copy_from_slice(self.palette.get(pixel * 3..pixel * 3 + 3)?);
                        if let Some(alpha) = self.transparency.get(pixel) {
                            image.alpha[index] = *alpha;
                        }
                    } else {
                        for c in 0..components {
                            image.pixels[index * components + c] = to_byte(sample(c));
                        }
                        if self.channels > components {
                            image.alpha[index] = to_byte(sample(components));
                        } else if !self.transparency.is_empty() && (0..components).all(|c| u16_at(self.transparency, c * 2) == Some(sample(c) as usize)) {
                            image.alpha[index] = 0;
                        }
                    }
                }
                pos += width;
            }
        }
        Some(image)
    }
}

fn jpeg(bytes: &[u8]) -> Option<(usize, usize, usize)> {
    if !bytes.starts_with(b"\xff\xd8") {
        return None;
    }
    let mut pos = 2;
    let mut dims = None;
    while bytes.get(pos) == Some(&255) {
        while bytes.get(pos) == Some(&255) {
            pos += 1;
        }
        let marker = *bytes.get(pos)?;
        pos += 1;
        let len = u16_at(bytes, pos)?;
        if len < 2 || pos + len > bytes.len() {
            return None;
        }
        if marker == 0xda {
            return dims;
        }
        if matches!(marker,0xc0..=0xc3|0xc5..=0xc7|0xc9..=0xcb|0xcd..=0xcf) {
            let w = u16_at(bytes, pos + 5)?;
            let h = u16_at(bytes, pos + 3)?;
            let n = *bytes.get(pos + 7)? as usize;
            if w == 0 || h == 0 || !matches!(n, 1 | 3 | 4) || len < 8 + 3 * n {
                return None;
            }
            dims = Some((w, h, n));
        }
        pos += len;
    }
    None
}

fn decode_src(src: &str) -> Option<Vec<u8>> {
    Some(node_base64(src.split_once(',')?.1))
}

pub fn decoded_size(src: &str) -> Option<u64> {
    let bytes = decode_src(src)?;
    let (width, height, channels) = if let Some(d) = jpeg(&bytes) {
        d
    } else {
        let png = Png::parse(&bytes, true)?;
        (png.width, png.height, if png.kind == 6 || !png.transparency.is_empty() { 4 } else { 3 })
    };
    Some((width as u64 * height as u64).saturating_mul(channels.max(3) as u64))
}

pub fn decode(src: &str, limit: u64) -> Option<Image> {
    let bytes = decode_src(src)?;
    if let Some((width, height, components)) = jpeg(&bytes) {
        return Some(Image { width, height, components, jpeg: true, pixels: bytes, alpha: Vec::new() });
    }
    let png = Png::parse(&bytes, false)?;
    if (png.width as u64 * png.height as u64).saturating_mul(3) > limit {
        return None;
    }
    png.decode()
}
