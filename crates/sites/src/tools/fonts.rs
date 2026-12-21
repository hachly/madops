// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use madops_base::Module;
use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::front::compression::{brotli_decompress, inflate_raw};
use madops_base::js::node_base64;
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, db_of, place_of, record_tool};
use madops_base::shared::js;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z;
use regex::Regex;
use serde_json::{Value, json};

use crate::deps::{deps, now_iso};
use crate::format::{MAX_ASSET_BYTES, Problem, STYLE_FILE, styles_of, write_json};
use crate::save::{SaveOptions, refuse, save_files};
use crate::store::{LoadOptions, MODULE, require_project};

const TINY_FONT: &str = "AAEAAAACACAAAQAAaGVhZAAAAAAAAAAsAAAANm1heHAAAAAAAAAAZAAAACAAAQAAAAEAAAAAAABfDzz1AAAD6AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAABAAAAAQAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

static FAMILY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9 _-]{1,64}$").expect("family"));
static NOT_SLUG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^a-z0-9]+").expect("slug"));

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Option<&[u8]> {
        let end = self.at.checked_add(n)?;
        let out = self.bytes.get(self.at..end)?;
        self.at = end;
        Some(out)
    }

    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|b| u16::from_be_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Option<u32> {
        self.take(4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn tag(&mut self) -> Option<Vec<u8>> {
        self.take(4).map(<[u8]>::to_vec)
    }

    fn base128(&mut self) -> Option<u32> {
        let mut result: u32 = 0;
        for _ in 0..5 {
            let code = self.u8()?;
            if result & 0xe000_0000 != 0 {
                return None;
            }
            result = (result << 7) | u32::from(code & 0x7f);
            if code & 0x80 == 0 {
                return Some(result);
            }
        }
        None
    }
}

struct Entry {
    tag: Vec<u8>,
    offset: usize,
    stored: usize,
    length: usize,
}

const MAXP_SIZE: usize = 32;
const HEAD_SIZE: usize = 54;

fn last<'a>(entries: &'a [Entry], tag: &[u8]) -> Option<&'a Entry> {
    entries.iter().rev().find(|e| e.tag == tag).filter(|e| e.length > 0)
}

fn read_at(bytes: &[u8], offset: usize, size: usize, field: usize) -> Option<u16> {
    let table = bytes.get(offset..offset.checked_add(size)?)?;
    Some(u16::from_be_bytes([table[field], table[field + 1]]))
}

fn sfnt_holds_glyphs(bytes: &[u8], entries: &[Entry]) -> bool {
    let glyphs = last(entries, b"maxp").and_then(|e| read_at(bytes, e.offset, MAXP_SIZE, 4));
    let units = last(entries, b"head").and_then(|e| read_at(bytes, e.offset, HEAD_SIZE, 18));
    glyphs.is_some_and(|n| n > 0) && units.is_some_and(|n| n > 0)
}

fn sfnt_entries(bytes: &[u8]) -> Option<Vec<Entry>> {
    let mut r = Reader { bytes, at: 4 };
    let count = r.u16()?;
    r.take(6)?;
    let mut out = Vec::new();
    for _ in 0..count {
        let tag = r.tag()?;
        r.u32()?;
        let offset = r.u32()? as usize;
        let length = r.u32()? as usize;
        out.push(Entry { tag, offset, stored: length, length });
    }
    Some(out)
}

fn woff_holds_glyphs(bytes: &[u8]) -> bool {
    let mut r = Reader { bytes, at: 12 };
    let Some(count) = r.u16() else { return false };
    if r.take(30).is_none() {
        return false;
    }
    let mut entries = Vec::new();
    for _ in 0..count {
        let read = (|| Some(Entry { tag: r.tag()?, offset: r.u32()? as usize, stored: r.u32()? as usize, length: { let length = r.u32()? as usize; r.u32()?; length } }))();
        let Some(entry) = read else { return false };
        entries.push(entry);
    }
    let table = |tag: &[u8], size: usize, field: usize| {
        let entry = last(&entries, tag)?;
        if entry.stored < entry.length {
            let data = bytes.get(entry.offset..entry.offset.checked_add(entry.stored)?)?;
            let decoded = inflate_raw(data.get(2..)?, entry.length).ok()?;
            return read_at(&decoded, 0, size, field);
        }
        read_at(bytes, entry.offset, size, field)
    };
    table(b"maxp", MAXP_SIZE, 4).is_some_and(|n| n > 0) && table(b"head", HEAD_SIZE, 18).is_some_and(|n| n > 0)
}

const KNOWN_TAGS: [&str; 63] = [
    "cmap", "head", "hhea", "hmtx", "maxp", "name", "OS/2", "post", "cvt ", "fpgm", "glyf", "loca", "prep", "CFF ", "VORG", "EBDT", "EBLC", "gasp", "hdmx", "kern", "LTSH", "PCLT", "VDMX", "vhea", "vmtx", "BASE", "GDEF", "GPOS", "GSUB", "EBSC", "JSTF",
    "MATH", "CBDT", "CBLC", "COLR", "CPAL", "SVG ", "sbix", "acnt", "avar", "bdat", "bloc", "bsln", "cvar", "fdsc", "feat", "fmtx", "fvar", "gvar", "hsty", "just", "lcar", "mort", "morx", "opbd", "prop", "trak", "Zapf", "Silf", "Glat", "Gloc", "Feat", "Sill",
];

fn woff2_holds_glyphs(bytes: &[u8]) -> bool {
    let mut r = Reader { bytes, at: 12 };
    let Some(count) = r.u16() else { return false };
    let header = (|| {
        r.take(6)?;
        let compressed = r.u32()? as usize;
        r.take(24)?;
        Some(compressed)
    })();
    let Some(compressed) = header else { return false };
    let mut entries = Vec::new();
    let mut offset: usize = 0;
    for _ in 0..count {
        let read = (|| {
            let flags = r.u8()?;
            let tag = if flags & 0x3f == 0x3f { r.tag()? } else { KNOWN_TAGS[usize::from(flags & 0x3f)].as_bytes().to_vec() };
            let length = r.base128()? as usize;
            let version = (flags >> 6) & 0x03;
            let transformed = if tag == b"glyf" || tag == b"loca" { version == 0 } else { version != 0 };
            let stored = if transformed { r.base128()? as usize } else { length };
            let entry = Entry { tag, offset, stored, length };
            offset = offset.checked_add(stored)?;
            Some(entry)
        })();
        let Some(entry) = read else { return false };
        entries.push(entry);
    }
    let Some(data) = r.take(compressed) else { return false };
    brotli_decompress(data, offset).is_ok_and(|tables| sfnt_holds_glyphs(&tables, &entries))
}

pub fn font_format_of(bytes: &[u8]) -> Option<&'static str> {
    let signature = bytes.get(0..4)?;
    match signature {
        b"wOF2" => woff2_holds_glyphs(bytes).then_some("woff2"),
        b"wOFF" => woff_holds_glyphs(bytes).then_some("woff"),
        b"OTTO" => sfnt_entries(bytes).is_some_and(|e| sfnt_holds_glyphs(bytes, &e)).then_some("otf"),
        b"true" | [0, 1, 0, 0] => sfnt_entries(bytes).is_some_and(|e| sfnt_holds_glyphs(bytes, &e)).then_some("ttf"),
        _ => None,
    }
}

fn slug(family: &str) -> String {
    let dashed = NOT_SLUG.replace_all(&family.to_lowercase(), "-").into_owned();
    let trimmed = dashed.trim_matches('-');
    let cut: String = trimmed.chars().take(60).collect();
    if cut.is_empty() { "font".to_owned() } else { cut }
}

async fn upload(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let family = input["family"].as_str().unwrap_or("").to_owned();
    if !FAMILY.is_match(&family) {
        return Err(refuse(&[Problem::new("family", "A font family name uses letters, digits, spaces, hyphens and underscores, such as Acme Serif.")]));
    }
    let all = deps(&ctx)?;
    let bytes = node_base64(input["contentBase64"].as_str().unwrap_or(""));
    let format = if bytes.len() >= 12 { font_format_of(&bytes) } else { None };
    let Some(format) = format else {
        let name = input["fileName"].as_str().filter(|n| !n.is_empty()).unwrap_or("The file");
        return Err(refuse(&[Problem::new("contentBase64", format!("{name} is not a valid font file: its bytes are not a WOFF2, WOFF, TrueType or OpenType font. Nothing was stored."))]));
    };
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(&ctx);
    let row = require_project(db, &place, input["projectId"].as_str().unwrap_or(""), &now, LoadOptions { lock: true, trash: false }).await?;
    let styles = styles_of(&row.files);
    let asset = format!("assets/fonts/{}.{format}", slug(&family));
    let url = format!("/{asset}");
    let mut files = row.files.clone();
    files.insert(asset.clone(), Value::String(STANDARD.encode(&bytes)));
    let current: Vec<Value> = styles["fonts"].as_array().cloned().unwrap_or_default();
    let lower = js::to_lower(&family);
    let before = current.iter().position(|f| f["family"].as_str().is_some_and(|name| js::to_lower(name) == lower));
    let entry = json!({ "family": family, "url": url });
    let fonts: Vec<Value> = match before {
        Some(at) => current.iter().enumerate().map(|(i, f)| if i == at { entry.clone() } else { f.clone() }).collect(),
        None => current.iter().cloned().chain(std::iter::once(entry.clone())).collect(),
    };
    if let Some(old) = before.and_then(|at| current[at]["url"].as_str())
        && old != url
        && old.starts_with("/assets/fonts/")
        && !fonts.iter().any(|f| f["url"].as_str() == Some(old))
    {
        files.shift_remove(&old[1..]);
    }
    if fonts.len() > 20 {
        return Err(refuse(&[Problem::new("family", "A project holds at most 20 fonts.")]));
    }
    let mut next = styles.clone();
    next["fonts"] = Value::Array(fonts);
    files.insert(STYLE_FILE.to_owned(), Value::String(write_json(&next)));
    save_files(&ctx, &all.renderer, db, &place, &row, &files, &now, SaveOptions { summary: format!("Uploaded the font {family}"), ..SaveOptions::default() }).await?;
    Ok(json!({ "family": family, "url": url, "format": format }))
}

pub fn tools() -> Vec<Tool> {
    vec![record_tool(Tool {
        name: "sites.fonts.upload",
        title: "Upload a font",
        description: "Uploads a font file (WOFF2, WOFF, TrueType or OpenType, read from its bytes, never from its name or type) as the project's own, as one version: tokens such as font.heading or font.body may then name its family, and every page loads it. A file that is not a font is refused and nothing is stored; uploading a family again replaces its file.",
        input: z::object([
            ("projectId", ID.clone()),
            ("family", z::string().trim().min(1).max(64)),
            ("fileName", z::string().max(255)),
            ("contentType", z::string().max(255)),
            ("contentBase64", z::string().max(MAX_ASSET_BYTES as i64)),
        ]),
        output: z::object([("family", z::string()), ("url", z::string()), ("format", z::enumeration(&["woff2", "woff", "ttf", "otf"]))]),
        tables: vec!["sites_projects", "sites_versions"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        examples: vec![json!({ "projectId": EXAMPLE_ID, "family": "Acme Serif", "fileName": "acme-serif.ttf", "contentType": "font/ttf", "contentBase64": TINY_FONT })],
        handler: handler(upload),
        ..Tool::default()
    })]
}

pub fn wire(module: Module) -> Module {
    module.tools(tools())
}
