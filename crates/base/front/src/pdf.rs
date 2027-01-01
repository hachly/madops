// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::rc::Rc;

use lopdf::content::Content;
use lopdf::{Dictionary, Document, LoadOptions, Object};
use madops_base_core::error::Error;

const LIMIT: usize = 64 * 1024 * 1024;

#[derive(Clone, Copy)]
enum Encoding {
    Standard,
    WinAnsi,
}

fn show(text: &mut String, bytes: &[u8], encoding: Encoding) {
    for &byte in bytes {
        if matches!(encoding, Encoding::WinAnsi) {
            match byte {
                0..=31 => {}
                127 => text.push('•'),
                128..=159 => text.push("€•‚ƒ„…†‡ˆ‰Š‹Œ•Ž••‘’“”•–—˜™š›œ•žŸ".chars().nth((byte - 128) as usize).unwrap_or('•')),
                173 => text.push('-'),
                181 => text.push('μ'),
                _ => text.push(byte as char),
            }
            continue;
        }
        let c = match byte {
            39 => '’',
            96 => '‘',
            9..=13 | 32..=126 | 161..=163 | 165 | 167 | 171 | 182 | 187 | 191 => byte as char,
            174 => { text.push_str("fi"); continue; }
            175 => { text.push_str("fl"); continue; }
            164 => '⁄',
            166 => 'ƒ',
            168 => '¤',
            169 => '\'',
            170 => '“',
            172 => '‹',
            173 => '›',
            177 => '–',
            178 => '†',
            179 => '‡',
            180 => '·',
            183 => '•',
            184 => '‚',
            185 => '„',
            186 => '”',
            188 => '…',
            189 => '‰',
            193 => '`',
            194 => '´',
            195 => 'ˆ',
            196 => '˜',
            197 => '¯',
            198 => '˘',
            199 => '˙',
            200 => '¨',
            202 => '˚',
            203 => '¸',
            205 => '˝',
            206 => '˛',
            207 => 'ˇ',
            208 => '—',
            225 => 'Æ',
            227 => 'ª',
            232 => 'Ł',
            233 => 'Ø',
            234 => 'Œ',
            235 => 'º',
            241 => 'æ',
            245 => 'ı',
            248 => 'ł',
            249 => 'ø',
            250 => 'œ',
            251 => 'ß',
            _ => continue,
        };
        text.push(c);
    }
}

enum Font<'a> {
    Simple(Encoding),
    Mapped(lopdf::Encoding<'a>),
}

impl<'a> Font<'a> {
    fn load(doc: &'a Document, dict: &'a Dictionary) -> Option<Self> {
        if !dict.has(b"ToUnicode") {
            match dict.get(b"Encoding") {
                Ok(Object::Name(name)) if name == b"WinAnsiEncoding" => return Some(Self::Simple(Encoding::WinAnsi)),
                Ok(Object::Name(name)) if name == b"StandardEncoding" => return Some(Self::Simple(Encoding::Standard)),
                Err(_) => return Some(Self::Simple(Encoding::Standard)),
                _ => {}
            }
        }
        Some(Self::Mapped(dict.get_font_encoding_with_limit(doc, LIMIT).ok()?))
    }

    fn write(&self, text: &mut String, bytes: &[u8]) -> Option<()> {
        match self {
            Self::Simple(encoding) => show(text, bytes, *encoding),
            Self::Mapped(map) => {
                for c in map.bytes_to_string(bytes).ok()?.chars() {
                    match c {
                        'µ' => text.push('μ'),
                        'Ω' => text.push('Ω'),
                        'ﬀ'..='ﬆ' | '\u{fb20}'..='\u{fdfb}' => text.push_str(&madops_base_shared::js::nfkd(&c.to_string())),
                        _ => text.push(c),
                    }
                }
            }
        }
        (text.len() <= LIMIT).then_some(())
    }
}

struct Pages<'a> {
    doc: &'a Document,
    fonts: HashMap<*const Dictionary, Rc<Font<'a>>>,
    remaining: usize,
}

impl<'a> Pages<'a> {
    fn resource(&self, resources: &'a Dictionary, kind: &[u8], name: &[u8]) -> Option<&'a Object> {
        resources.get_deref(kind, self.doc).ok()?.as_dict().ok()?.get_deref(name, self.doc).ok()
    }

    fn font(&mut self, resources: &'a Dictionary, name: &[u8]) -> Option<Rc<Font<'a>>> {
        let Some(Object::Dictionary(dict)) = self.resource(resources, b"Font", name) else {
            return Some(Rc::new(Font::Simple(Encoding::Standard)));
        };
        let id = std::ptr::from_ref(dict);
        if let Some(font) = self.fonts.get(&id) {
            return Some(font.clone());
        }
        let font = Rc::new(Font::load(self.doc, dict)?);
        self.fonts.insert(id, font.clone());
        Some(font)
    }

    fn extract(&mut self, content: &[u8], resources: &'a Dictionary, mut font: Option<Rc<Font<'a>>>, depth: u8, text: &mut String) -> Option<()> {
        if depth > 32 {
            return None;
        }
        self.remaining = self.remaining.checked_sub(content.len())?;
        let mut stack = Vec::new();
        let mut in_text = false;
        for item in Content::decode_iter(content) {
            let op = item.ok()?;
            let args = &op.operands;
            match op.operator.as_str() {
                "q" => {
                    if stack.len() >= 65_536 {
                        return None;
                    }
                    stack.push(font.clone());
                }
                "Q" => font = stack.pop().unwrap_or(font),
                "Do" => {
                    let name = args.first()?.as_name().ok()?;
                    let Some(Object::Stream(form)) = self.resource(resources, b"XObject", name) else { continue };
                    if form.dict.get(b"Subtype").and_then(Object::as_name).ok() == Some(b"Form") {
                        let nested = form.dict.get_deref(b"Resources", self.doc).and_then(Object::as_dict).unwrap_or(resources);
                        let bytes = form.get_plain_content_with_limit(self.remaining).ok()?;
                        text.push(' ');
                        self.extract(&bytes, nested, font.clone(), depth + 1, text)?;
                        text.push(' ');
                    }
                }
                "BT" => in_text = true,
                "ET" => { in_text = false; text.push(' '); }
                "Tf" => font = Some(self.font(resources, args.first()?.as_name().ok()?)?),
                _ if !in_text => {}
                "Td" | "TD" | "Tm" | "T*" => text.push(' '),
                "Tj" | "'" | "\"" => {
                    if op.operator != "Tj" {
                        text.push(' ');
                    }
                    font.as_ref()?.write(text, args.last()?.as_str().ok()?)?;
                }
                "TJ" => {
                    for part in args.first()?.as_array().ok()? {
                        if let Ok(bytes) = part.as_str() {
                            font.as_ref()?.write(text, bytes)?;
                        } else if part.as_float().ok()? <= -100.0 {
                            text.push(' ');
                        }
                    }
                }
                _ => {}
            }
        }
        Some(())
    }
}

fn read(bytes: &[u8]) -> Option<String> {
    let doc = Document::load_mem_with_options(bytes, LoadOptions::with_max_decompressed_size(LIMIT)).ok()?;
    doc.catalog().ok()?.get_deref(b"Pages", &doc).ok()?.as_dict().ok()?;
    let mut pages = Pages { doc: &doc, fonts: HashMap::new(), remaining: LIMIT };
    let mut result = String::new();
    let empty = Dictionary::new();
    for (index, id) in doc.page_iter().enumerate() {
        let (direct, inherited) = doc.get_page_resources(id).ok()?;
        let resources = direct.or_else(|| inherited.first().and_then(|&r| doc.get_dictionary(r).ok())).unwrap_or(&empty);
        let bytes = doc.get_page_content_with_limit(id, pages.remaining).ok()?;
        let mut text = String::new();
        pages.extract(&bytes, resources, None, 0, &mut text)?;
        if index != 0 {
            result.push_str("\n\n");
        }
        for (i, word) in text.split(madops_base_shared::js::is_space).filter(|word| !word.is_empty()).enumerate() {
            if i != 0 {
                result.push(' ');
            }
            result.push_str(word);
        }
        if result.len() > LIMIT {
            return None;
        }
    }
    Some(result)
}

pub fn pdf_pages(bytes: &[u8]) -> Option<usize> {
    Some(Document::load_mem_with_options(bytes, LoadOptions::with_max_decompressed_size(LIMIT)).ok()?.page_iter().count())
}

pub fn pdf_text(bytes: &[u8]) -> Result<String, Error> {
    read(bytes).ok_or_else(|| Error::other("Invalid PDF structure."))
}
