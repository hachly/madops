// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::sync::{Arc, LazyLock, Mutex};

use madops_base::front::compression::inflate;

use crate::fonts::{self, ASSETS};

fn be16(data: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([data[at], data[at + 1]])
}
fn be32(data: &[u8], at: usize) -> usize {
    u32::from_be_bytes(data[at..at + 4].try_into().unwrap()) as usize
}

fn directory(version: &[u8], n: u16) -> Vec<u8> {
    let power = 1u16 << n.ilog2();
    let mut out = version.to_vec();
    for num in [n, power * 16, n.ilog2() as u16, n * 16 - power * 16] {
        out.extend(num.to_be_bytes());
    }
    out.resize(12 + 16 * n as usize, 0);
    out
}

fn unpack(bytes: &[u8]) -> Option<Vec<u8>> {
    let n = be16(bytes, 12);
    let mut out = directory(&bytes[4..8], n);
    for i in 0..n as usize {
        let row = &bytes[44 + 20 * i..44 + 20 * (i + 1)];
        let offset = be32(row, 4);
        let len = be32(row, 8);
        let size = be32(row, 12);
        let data = bytes.get(offset..offset + len)?;
        let pos = out.len() as u32;
        let table = &mut out[12 + 16 * i..12 + 16 * (i + 1)];
        table[..4].copy_from_slice(&row[..4]);
        table[4..8].copy_from_slice(&row[16..20]);
        table[8..12].copy_from_slice(&pos.to_be_bytes());
        table[12..16].copy_from_slice(&row[12..16]);
        if len < size {
            out.extend(inflate(data, size).ok()?);
        } else {
            out.extend(data);
        }
        out.resize(out.len().next_multiple_of(4), 0);
    }
    Some(out)
}

pub struct Face {
    pub name: String,
    pub bytes: Vec<u8>,
    pub ascent: f64,
    pub descent: f64,
    pub widths: Vec<f64>,
    glyphs: HashMap<char, u16>,
    kern: HashMap<(u16, u16), f64>,
}

fn cmap(bytes: &[u8]) -> HashMap<char, u16> {
    let mut glyphs = HashMap::new();
    for n in 0..be16(bytes, 2) as usize {
        let sub = &bytes[be32(bytes, 8 + n * 8)..];
        match be16(sub, 0) {
            4 => {
                let count = be16(sub, 6) as usize / 2;
                for i in 0..count {
                    let end = be16(sub, 14 + i * 2);
                    let start = be16(sub, 16 + (count + i) * 2);
                    let delta = be16(sub, 16 + (2 * count + i) * 2);
                    let at = 16 + (3 * count + i) * 2;
                    let offset = be16(sub, at) as usize;
                    for code in start..=end {
                        let raw = if offset == 0 { code } else { be16(sub, at + offset + 2 * (code - start) as usize) };
                        let glyph = raw.wrapping_add(delta);
                        if glyph != 0
                            && let Some(ch) = char::from_u32(code as u32)
                        {
                            glyphs.insert(ch, glyph);
                        }
                    }
                }
            }
            12 => {
                for i in 0..be32(sub, 12) {
                    let at = 16 + 12 * i;
                    let start = be32(sub, at);
                    let end = be32(sub, at + 4);
                    let glyph = be32(sub, at + 8);
                    for n in start..=end {
                        if let Some(ch) = char::from_u32(n as u32) {
                            glyphs.insert(ch, (glyph + n - start) as u16);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    glyphs
}

fn font_tables(bytes: &[u8]) -> BTreeMap<&[u8], &[u8]> {
    let mut tables = BTreeMap::new();
    for n in 0..be16(bytes, 4) as usize {
        let r = &bytes[12 + n * 16..28 + n * 16];
        let at = be32(r, 8);
        tables.insert(&r[..4], &bytes[at..at + be32(r, 12)]);
    }
    tables
}

fn postscript_name(table: &[u8]) -> Option<String> {
    let start = be16(table, 4) as usize;
    for entry in table.get(6..start)?.chunks_exact(12) {
        if be16(entry, 6) != 6 || !matches!(be16(entry, 0), 0 | 3) {
            continue;
        }
        let offset = start + be16(entry, 10) as usize;
        let raw = table.get(offset..offset + be16(entry, 8) as usize)?;
        let name = String::from_utf16(&raw.chunks_exact(2).map(|pair| be16(pair, 0)).collect::<Vec<_>>()).ok()?;
        if !name.is_empty() && name.bytes().all(|b| b.is_ascii_graphic() && !b"()<>[]{}/%#".contains(&b)) {
            return Some(name);
        }
    }
    None
}

fn checksum(bytes: &[u8]) -> u32 {
    bytes.chunks(4).fold(0_u32, |sum, word| {
        let mut buf = [0; 4];
        buf[..word.len()].copy_from_slice(word);
        sum.wrapping_add(u32::from_be_bytes(buf))
    })
}

fn outlines(tables: &BTreeMap<&[u8], &[u8]>, used: impl Iterator<Item = u16>) -> Option<(Vec<u8>, Vec<u8>)> {
    let glyf = tables.get(&b"glyf"[..])?;
    let loca = tables.get(&b"loca"[..])?;
    let long = be16(tables.get(&b"head"[..])?, 50) == 1;
    let count = be16(tables.get(&b"maxp"[..])?, 4) as usize;
    let stride = if long { 4 } else { 2 };
    let at = |i: usize| if long { be32(loca, 4 * i) } else { be16(loca, 2 * i) as usize * 2 };
    if loca.len() < (count + 1) * stride {
        return None;
    }
    let mut keep = vec![false; count];
    let mut pending: Vec<_> = std::iter::once(0).chain(used).map(usize::from).collect();
    while let Some(i) = pending.pop() {
        if std::mem::replace(keep.get_mut(i)?, true) {
            continue;
        }
        let glyph = glyf.get(at(i)..at(i + 1))?;
        if glyph.is_empty() || be16(glyph, 0) != 0xffff {
            continue;
        }
        let mut pos = 10;
        loop {
            let record = glyph.get(pos..pos + 4)?;
            let flags = be16(record, 0);
            pending.push(be16(record, 2) as usize);
            if flags & 0x20 == 0 {
                break;
            }
            pos += 4 + if flags & 1 != 0 { 4 } else { 2 };
            pos += match flags & 0xc8 {
                0x08 => 2,
                0x40 => 4,
                0x80 => 8,
                _ => 0,
            };
        }
    }
    let mut shapes = Vec::new();
    let mut offsets = vec![0; stride];
    for (i, needed) in keep.into_iter().enumerate() {
        if needed {
            shapes.extend_from_slice(glyf.get(at(i)..at(i + 1))?);
        }
        if long {
            offsets.extend((shapes.len() as u32).to_be_bytes());
        } else {
            offsets.extend(((shapes.len() / 2) as u16).to_be_bytes());
        }
    }
    Some((shapes, offsets))
}

pub(super) fn subset(bytes: &[u8], used: impl Iterator<Item = u16>) -> Option<(String, Vec<u8>)> {
    let tables = font_tables(bytes);
    let name = postscript_name(tables.get(&b"name"[..])?)?;
    let (shapes, offsets) = outlines(&tables, used)?;
    let mut head = tables.get(&b"head"[..])?.to_vec();
    head[8..12].fill(0);
    let mut keep = BTreeMap::new();
    for tag in [b"OS/2", b"cmap", b"cvt ", b"fpgm", b"gasp", b"hhea", b"hmtx", b"maxp", b"name", b"post", b"prep"] {
        if let Some(&data) = tables.get(&tag[..]) {
            keep.insert(tag, data);
        }
    }
    keep.insert(b"glyf", &shapes);
    keep.insert(b"loca", &offsets);
    keep.insert(b"head", &head);
    let mut out = directory(&bytes[..4], keep.len() as u16);
    let mut adjustment = 0;
    for (i, (tag, table)) in keep.into_iter().enumerate() {
        let start = out.len();
        if tag == b"head" {
            adjustment = start + 8;
        }
        let row = &mut out[12 + 16 * i..28 + 16 * i];
        row[..4].copy_from_slice(tag);
        row[4..8].copy_from_slice(&checksum(table).to_be_bytes());
        row[8..12].copy_from_slice(&(start as u32).to_be_bytes());
        row[12..16].copy_from_slice(&(table.len() as u32).to_be_bytes());
        out.extend_from_slice(table);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    let fix = 0xb1b0afbau32.wrapping_sub(checksum(&out));
    out[adjustment..adjustment + 4].copy_from_slice(&fix.to_be_bytes());
    Some((name, out))
}

fn ttf(name: &str, bytes: Vec<u8>) -> Option<Face> {
    let tables = font_tables(&bytes);
    let em = be16(tables[&b"head"[..]], 18) as f64;
    let header = tables[&b"hhea"[..]];
    let widths = tables[&b"hmtx"[..]];
    let glyphs = cmap(tables[&b"cmap"[..]]);
    let ascent = be16(header, 4) as i16 as f64 / em;
    let descent = be16(header, 6) as i16 as f64 / em;
    let widths = (0..be16(header, 34) as usize).map(|i| be16(widths, 4 * i) as f64 / em).collect();
    Some(Face { name: name.into(), bytes, ascent, descent, widths, glyphs, kern: HashMap::new() })
}

fn standard(name: &str) -> Face {
    let path = ASSETS.join("pdfmake/../pdfkit/js/data").join(format!("{name}.afm"));
    let afm = fs::read_to_string(path).unwrap_or_default();
    let mut glyphs = HashMap::new();
    for n in 0u16..256 {
        let c = if (128..160).contains(&n) {
            "€\u{81}‚ƒ„…†‡ˆ‰Š‹Œ\u{8d}Ž\u{8f}\u{90}‘’“”•–—˜™š›œ\u{9d}žŸ".chars().nth(n as usize - 128).unwrap()
        } else {
            n as u8 as char
        };
        glyphs.insert(c, n);
    }
    let mut widths = vec![if name.starts_with("Courier") { 0.6 } else { 0.556 }; 256];
    let (mut ascent, mut descent) = (0.718, -0.207);
    let mut codes = HashMap::new();
    let mut kern = HashMap::new();
    let extra = "Euro - quotesinglbase florin quotedblbase ellipsis dagger daggerdbl circumflex perthousand Scaron guilsinglleft OE - Zcaron - - quoteleft quoteright quotedblleft quotedblright bullet endash emdash tilde trademark scaron guilsinglright oe - zcaron Ydieresis space exclamdown cent sterling currency yen brokenbar section dieresis copyright ordfeminine guillemotleft logicalnot hyphen registered macron degree plusminus twosuperior threesuperior acute mu paragraph periodcentered cedilla onesuperior ordmasculine guillemotright onequarter onehalf threequarters questiondown Agrave Aacute Acircumflex Atilde Adieresis Aring AE Ccedilla Egrave Eacute Ecircumflex Edieresis Igrave Iacute Icircumflex Idieresis Eth Ntilde Ograve Oacute Ocircumflex Otilde Odieresis multiply Oslash Ugrave Uacute Ucircumflex Udieresis Yacute Thorn germandbls agrave aacute acircumflex atilde adieresis aring ae ccedilla egrave eacute ecircumflex edieresis igrave iacute icircumflex idieresis eth ntilde ograve oacute ocircumflex otilde odieresis divide oslash ugrave uacute ucircumflex udieresis yacute thorn ydieresis";
    for (i, word) in extra.split_ascii_whitespace().enumerate() {
        codes.insert(word, 128 + i as u16);
    }
    codes.insert("quotesingle", 39);
    codes.insert("grave", 96);
    for line in afm.lines() {
        let mut words = line.split_ascii_whitespace();
        match words.next() {
            Some("Ascender") => ascent = words.next().and_then(|s| s.parse::<f64>().ok()).unwrap_or(718.) / 1000.,
            Some("Descender") => descent = words.next().and_then(|s| s.parse::<f64>().ok()).unwrap_or(-207.) / 1000.,
            Some("C") => {
                let Some(n) = words.next().and_then(|s| s.parse::<i32>().ok()) else { continue };
                let Some(width) = words.nth(2).and_then(|s| s.parse::<f64>().ok()) else { continue };
                let Some(word) = words.nth(2) else { continue };
                if (32..127).contains(&n) && n != 39 && n != 96 {
                    codes.insert(word, n as u16);
                }
                if let Some(&code) = codes.get(word) {
                    widths[code as usize] = width / 1000.;
                }
            }
            Some("KPX") => {
                if let (Some(&a), Some(&b), Some(value)) =
                    (words.next().and_then(|s| codes.get(s)), words.next().and_then(|s| codes.get(s)), words.next().and_then(|s| s.parse::<f64>().ok()))
                {
                    kern.insert((a, b), value / 1000.);
                }
            }
            _ => {}
        }
    }
    widths[160] = widths[32];
    widths[173] = widths[45];
    Face { name: name.into(), bytes: Vec::new(), ascent, descent, widths, glyphs, kern }
}

fn forms(ch: char) -> Option<(u32, bool)> {
    Some(match ch as u32 {
        0x622 => (0xfe81, false),
        0x623 => (0xfe83, false),
        0x624 => (0xfe85, false),
        0x625 => (0xfe87, false),
        0x626 => (0xfe89, true),
        0x627 => (0xfe8d, false),
        0x628 => (0xfe8f, true),
        0x629 => (0xfe93, false),
        0x62a => (0xfe95, true),
        0x62b => (0xfe99, true),
        0x62c => (0xfe9d, true),
        0x62d => (0xfea1, true),
        0x62e => (0xfea5, true),
        0x62f => (0xfea9, false),
        0x630 => (0xfeab, false),
        0x631 => (0xfead, false),
        0x632 => (0xfeaf, false),
        0x633 => (0xfeb1, true),
        0x634 => (0xfeb5, true),
        0x635 => (0xfeb9, true),
        0x636 => (0xfebd, true),
        0x637 => (0xfec1, true),
        0x638 => (0xfec5, true),
        0x639 => (0xfec9, true),
        0x63a => (0xfecd, true),
        0x641 => (0xfed1, true),
        0x642 => (0xfed5, true),
        0x643 => (0xfed9, true),
        0x644 => (0xfedd, true),
        0x645 => (0xfee1, true),
        0x646 => (0xfee5, true),
        0x647 => (0xfee9, true),
        0x648 => (0xfeed, false),
        0x649 => (0xfeef, true),
        0x64a => (0xfef1, true),
        0x671 => (0xfb50, false),
        0x679 => (0xfb66, true),
        0x67a => (0xfb5e, true),
        0x67b => (0xfb52, true),
        0x67e => (0xfb56, true),
        0x67f => (0xfb62, true),
        0x680 => (0xfb5a, true),
        0x683 => (0xfb76, true),
        0x684 => (0xfb72, true),
        0x686 => (0xfb7a, true),
        0x687 => (0xfb7e, true),
        0x688 => (0xfb88, false),
        0x68c => (0xfb84, false),
        0x68d => (0xfb82, false),
        0x68e => (0xfb86, false),
        0x691 => (0xfb8c, false),
        0x698 => (0xfb8a, false),
        0x6a4 => (0xfb6a, true),
        0x6a6 => (0xfb6e, true),
        0x6a9 => (0xfb8e, true),
        0x6ad => (0xfbd3, true),
        0x6af => (0xfb92, true),
        0x6b1 => (0xfb9a, true),
        0x6b3 => (0xfb96, true),
        0x6ba => (0xfb9e, false),
        0x6bb => (0xfba0, true),
        0x6be => (0xfbaa, true),
        0x6c0 => (0xfba4, false),
        0x6c1 => (0xfba6, true),
        0x6c5 => (0xfbe0, false),
        0x6c6 => (0xfbd9, false),
        0x6c7 => (0xfbd7, false),
        0x6c8 => (0xfbdb, false),
        0x6c9 => (0xfbe2, false),
        0x6cb => (0xfbde, false),
        0x6cc => (0xfbfc, true),
        0x6d0 => (0xfbe4, true),
        0x6d2 => (0xfbae, false),
        0x6d3 => (0xfbb0, false),
        _ => return None,
    })
}

pub fn direction_mark(ch: char) -> bool {
    matches!(ch, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

impl Face {
    pub fn visual(&self, text: &str) -> Option<Vec<(char, u16)>> {
        if text.is_ascii() || !text.chars().find(|ch| ch.is_alphabetic()).is_some_and(|ch| matches!(ch as u32, 0x590..=0x8ff)) {
            return None;
        }
        let groups = madops_base::shared::segment::graphemes(text).collect::<Vec<_>>();
        let first = |s: &&str| s.chars().next().and_then(forms);
        let mut glyphs = Vec::new();
        for (i, group) in groups.iter().enumerate().rev() {
            let mut letters = group.chars();
            let Some(ch) = letters.next().filter(|ch| !direction_mark(*ch)) else { continue };
            let code = forms(ch)
                .and_then(|(start, can_join)| {
                    let last = i > 0 && first(&groups[i - 1]).is_some_and(|(_, joins)| joins);
                    let next = can_join && groups.get(i + 1).and_then(first).is_some();
                    let form = char::from_u32(start + u32::from(last) + 2 * u32::from(next))?;
                    self.glyphs.get(&form).copied()
                })
                .unwrap_or_else(|| self.code(ch));
            glyphs.push((ch, code));
            glyphs.extend(letters.filter(|c| !direction_mark(*c)).map(|c| (c, self.code(c))));
        }
        Some(glyphs)
    }

    pub fn code(&self, ch: char) -> u16 {
        self.glyphs.get(&ch).copied().unwrap_or(0)
    }
    pub fn width(&self, code: u16) -> f64 {
        if self.bytes.is_empty() && code == 0 { 0. } else { self.widths.get(code as usize).or_else(|| self.widths.last()).copied().unwrap_or_default() }
    }
    pub fn kerning(&self, a: u16, b: u16) -> f64 {
        self.kern.get(&(a, b)).copied().unwrap_or_default()
    }
    pub fn advance(&self, s: &str) -> f64 {
        let mut previous = 0;
        let width = |n| {
            let w = self.width(n) + self.kerning(previous, n);
            previous = n;
            w
        };
        if let Some(glyphs) = self.visual(s) { glyphs.into_iter().map(|(_, n)| n).map(width).sum() } else { s.chars().filter(|ch| !direction_mark(*ch)).map(|ch| self.code(ch)).map(width).sum() }
    }
}

pub fn face(family: &str, bold: bool, italics: bool) -> Arc<Face> {
    static CACHE: LazyLock<Mutex<HashMap<String, Arc<Face>>>> = LazyLock::new(Default::default);
    let kind = usize::from(bold) + 2 * usize::from(italics);
    let name = match family {
        "Times" => ["Times-Roman", "Times-Bold", "Times-Italic", "Times-BoldItalic"][kind],
        "Courier" => ["Courier", "Courier-Bold", "Courier-Oblique", "Courier-BoldOblique"][kind],
        "Roboto" => ["Roboto-Regular", "Roboto-Medium", "Roboto-Italic", "Roboto-MediumItalic"][kind],
        "Helvetica" => ["Helvetica", "Helvetica-Bold", "Helvetica-Oblique", "Helvetica-BoldOblique"][kind],
        _ => family,
    };
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(font) = cache.get(name) {
        return font.clone();
    }
    let face = match family {
        "Roboto" => fs::read(ASSETS.join("pdfmake/fonts/Roboto").join(format!("{name}.ttf"))).ok().and_then(|data| ttf(name, data)),
        "Helvetica" | "Courier" | "Times" => Some(standard(name)),
        _ => fonts::file(family).and_then(|path| fs::read(path).ok()).and_then(|data| unpack(&data)).and_then(|data| ttf(name, data)),
    };
    let face = Arc::new(face.unwrap_or_else(|| standard("Helvetica")));
    cache.insert(name.into(), face.clone());
    face
}
