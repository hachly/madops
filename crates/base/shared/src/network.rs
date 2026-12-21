// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::fmt;
use std::sync::LazyLock;

use regex::Regex;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum IpAddress {
    V4([u8; 4]),
    V6 { parts: [u16; 8], zone_id: Option<String> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IpKind {
    Ipv4,
    Ipv6,
}

const V4_PART: &str = "(0?[0-9]+|0x[a-f0-9]+)";
const ZONE_INDEX: &str = "%[0-9a-z]{1,}";
const V6_PART: &str = "(?:[0-9a-f]+::?)+";

static FOUR_OCTET: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"(?i)^{V4_PART}\.{V4_PART}\.{V4_PART}\.{V4_PART}$")).expect("ipv4 pattern"));
static THREE_OCTET: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"(?i)^{V4_PART}\.{V4_PART}\.{V4_PART}$")).expect("ipv4 pattern"));
static TWO_OCTET: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"(?i)^{V4_PART}\.{V4_PART}$")).expect("ipv4 pattern"));
static LONG_VALUE: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"(?i)^{V4_PART}$")).expect("ipv4 pattern"));
static OCTAL: LazyLock<Regex> = LazyLock::new(|| Regex::new("^0[0-7]+$").expect("octal pattern"));
static HEX: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)^0x[a-f0-9]+$").expect("hex pattern"));
static ZONE: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!("(?i){ZONE_INDEX}")).expect("zone pattern"));
static ZONE_TAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"%[^\n\r\x{2028}\x{2029}]+$").expect("zone tail pattern"));
static NATIVE: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!("(?i)^(::)?({V6_PART})?([0-9a-f]+)?(::)?({ZONE_INDEX})?$")).expect("ipv6 pattern"));
static DEPRECATED_TRANSITIONAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"(?i)^(?:::)({V4_PART}\.{V4_PART}\.{V4_PART}\.{V4_PART}({ZONE_INDEX})?)$")).expect("ipv6 pattern"));
static TRANSITIONAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"(?i)^((?:{V6_PART})|(?:::)(?:{V6_PART})?){V4_PART}\.{V4_PART}\.{V4_PART}\.{V4_PART}({ZONE_INDEX})?$")).expect("ipv6 pattern"));
static CIDR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([^\n\r\x{2028}\x{2029}]+)/([0-9]+)$").expect("cidr pattern"));

fn saturating(text: &str, radix: u32) -> u64 {
    text.chars().filter_map(|c| c.to_digit(radix)).fold(0u64, |n, d| n.saturating_mul(u64::from(radix)).saturating_add(u64::from(d)))
}

fn parse_int_auto(text: &str) -> Option<u64> {
    if HEX.is_match(text) {
        return Some(saturating(&text[2..], 16));
    }
    let b = text.as_bytes();
    if b.first() == Some(&b'0') && b.get(1).is_some_and(u8::is_ascii_digit) {
        return OCTAL.is_match(text).then(|| saturating(text, 8));
    }
    Some(saturating(text, 10))
}

fn octet(text: &str) -> Option<u8> {
    u8::try_from(parse_int_auto(text)?).ok()
}

fn parse_v4(text: &str) -> Option<[u8; 4]> {
    if let Some(m) = FOUR_OCTET.captures(text) {
        return Some([octet(&m[1])?, octet(&m[2])?, octet(&m[3])?, octet(&m[4])?]);
    }
    if let Some(m) = LONG_VALUE.captures(text) {
        let value = parse_int_auto(&m[1])?;
        let value = u32::try_from(value).ok()?;
        return Some(value.to_be_bytes());
    }
    if let Some(m) = TWO_OCTET.captures(text) {
        let value = parse_int_auto(&m[2])?;
        if value > 0xff_ffff {
            return None;
        }
        let [_, b, c, d] = u32::try_from(value).ok()?.to_be_bytes();
        return Some([octet(&m[1])?, b, c, d]);
    }
    if let Some(m) = THREE_OCTET.captures(text) {
        let value = parse_int_auto(&m[3])?;
        if value > 0xffff {
            return None;
        }
        let [_, _, c, d] = u32::try_from(value).ok()?.to_be_bytes();
        return Some([octet(&m[1])?, octet(&m[2])?, c, d]);
    }
    None
}

fn expand_v6(text: &str, wanted: usize) -> Option<(Vec<Option<u32>>, Option<String>)> {
    if text.find("::") != text.rfind("::") {
        return None;
    }
    let mut text = text.to_owned();
    let zone_id = ZONE.find(&text).map(|m| m.as_str()[1..].to_owned());
    if zone_id.is_some() {
        text = ZONE_TAIL.replace(&text, "").into_owned();
    }
    let mut colons = text.matches(':').count() as i64;
    if text.starts_with("::") {
        colons -= 1;
    }
    if text.ends_with("::") {
        colons -= 1;
    }
    if colons >= wanted as i64 {
        return None;
    }
    let replacement = format!(":{}", "0:".repeat((wanted as i64 - colons) as usize));
    text = text.replacen("::", &replacement, 1);
    if text.starts_with(':') {
        text.remove(0);
    }
    if text.ends_with(':') {
        text.pop();
    }
    let parts = text.split(':').map(|p| if p.len() > 4 || p.is_empty() { None } else { u32::from_str_radix(p, 16).ok() }).collect();
    Some((parts, zone_id))
}

fn js_parse_int(text: &str) -> Option<u64> {
    let lower = text.to_ascii_lowercase();
    match lower.strip_prefix("0x") {
        Some(hex) if !hex.is_empty() => Some(saturating(hex, 16)),
        _ => text.bytes().all(|b| b.is_ascii_digit()).then(|| saturating(text, 10)),
    }
}

fn parse_v6_parts(text: &str) -> Option<(Vec<Option<u32>>, Option<String>)> {
    if let Some(m) = DEPRECATED_TRANSITIONAL.captures(text) {
        return parse_v6_parts(&format!("::ffff:{}", &m[1]));
    }
    if NATIVE.is_match(text) {
        return expand_v6(text, 8);
    }
    let m = TRANSITIONAL.captures(text)?;
    let zone = m.get(6).map_or("", |z| z.as_str());
    let mut prefix = m[1].to_owned();
    if !prefix.ends_with("::") {
        prefix.pop();
    }
    let (mut parts, zone_id) = expand_v6(&format!("{prefix}{zone}"), 6)?;
    let mut octets = [0u32; 4];
    for (i, o) in octets.iter_mut().enumerate() {
        let v = js_parse_int(&m[i + 2])?;
        if v > 255 {
            return None;
        }
        *o = v as u32;
    }
    parts.push(Some(octets[0] << 8 | octets[1]));
    parts.push(Some(octets[2] << 8 | octets[3]));
    Some((parts, zone_id))
}

fn parse_v6(text: &str) -> Option<IpAddress> {
    if !text.contains(':') {
        return None;
    }
    let (parts, zone_id) = parse_v6_parts(text)?;
    if parts.len() != 8 {
        return None;
    }
    let mut out = [0u16; 8];
    for (o, p) in out.iter_mut().zip(parts) {
        *o = u16::try_from(p?).ok()?;
    }
    Some(IpAddress::V6 { parts: out, zone_id: zone_id.filter(|z| !z.is_empty()) })
}

const V4_RANGES: &[(&str, [u8; 4], u32)] = &[
    ("unspecified", [0, 0, 0, 0], 8),
    ("broadcast", [255, 255, 255, 255], 32),
    ("multicast", [224, 0, 0, 0], 4),
    ("linkLocal", [169, 254, 0, 0], 16),
    ("loopback", [127, 0, 0, 0], 8),
    ("carrierGradeNat", [100, 64, 0, 0], 10),
    ("private", [10, 0, 0, 0], 8),
    ("private", [172, 16, 0, 0], 12),
    ("private", [192, 168, 0, 0], 16),
    ("reserved", [192, 0, 0, 0], 24),
    ("reserved", [192, 0, 2, 0], 24),
    ("reserved", [192, 88, 99, 0], 24),
    ("reserved", [198, 18, 0, 0], 15),
    ("reserved", [198, 51, 100, 0], 24),
    ("reserved", [203, 0, 113, 0], 24),
    ("reserved", [240, 0, 0, 0], 4),
    ("as112", [192, 175, 48, 0], 24),
    ("as112", [192, 31, 196, 0], 24),
    ("amt", [192, 52, 193, 0], 24),
];

const V6_RANGES: &[(&str, [u16; 8], u32)] = &[
    ("unspecified", [0, 0, 0, 0, 0, 0, 0, 0], 128),
    ("linkLocal", [0xfe80, 0, 0, 0, 0, 0, 0, 0], 10),
    ("multicast", [0xff00, 0, 0, 0, 0, 0, 0, 0], 8),
    ("loopback", [0, 0, 0, 0, 0, 0, 0, 1], 128),
    ("uniqueLocal", [0xfc00, 0, 0, 0, 0, 0, 0, 0], 7),
    ("ipv4Mapped", [0, 0, 0, 0, 0, 0xffff, 0, 0], 96),
    ("deprecatedSiteLocal", [0xfec0, 0, 0, 0, 0, 0, 0, 0], 10),
    ("discard", [0x100, 0, 0, 0, 0, 0, 0, 0], 64),
    ("rfc6145", [0, 0, 0, 0, 0xffff, 0, 0, 0], 96),
    ("rfc6052", [0x64, 0xff9b, 0, 0, 0, 0, 0, 0], 96),
    ("rfc6052", [0x64, 0xff9b, 0x1, 0, 0, 0, 0, 0], 48),
    ("6to4", [0x2002, 0, 0, 0, 0, 0, 0, 0], 16),
    ("teredo", [0x2001, 0, 0, 0, 0, 0, 0, 0], 32),
    ("benchmarking", [0x2001, 0x2, 0, 0, 0, 0, 0, 0], 48),
    ("amt", [0x2001, 0x3, 0, 0, 0, 0, 0, 0], 32),
    ("as112v6", [0x2001, 0x4, 0x112, 0, 0, 0, 0, 0], 48),
    ("as112v6", [0x2620, 0x4f, 0x8000, 0, 0, 0, 0, 0], 48),
    ("deprecatedOrchid", [0x2001, 0x10, 0, 0, 0, 0, 0, 0], 28),
    ("orchid2", [0x2001, 0x20, 0, 0, 0, 0, 0, 0], 28),
    ("droneRemoteIdProtocolEntityTags", [0x2001, 0x30, 0, 0, 0, 0, 0, 0], 28),
    ("segmentRouting", [0x5f00, 0, 0, 0, 0, 0, 0, 0], 16),
    ("reserved", [0x2001, 0, 0, 0, 0, 0, 0, 0], 23),
    ("reserved", [0x2001, 0xdb8, 0, 0, 0, 0, 0, 0], 32),
    ("reserved", [0x3fff, 0, 0, 0, 0, 0, 0, 0], 20),
];

fn match_cidr(first: &[u32], second: &[u32], part_size: u32, bits: u32) -> bool {
    let mut left = bits as i64;
    let mut part = 0;
    while left > 0 {
        let shift = (i64::from(part_size) - left).max(0) as u32;
        let a = first.get(part).copied().unwrap_or(0);
        let b = second.get(part).copied().unwrap_or(0);
        if a >> shift != b >> shift {
            return false;
        }
        left -= i64::from(part_size);
        part += 1;
    }
    true
}

impl IpAddress {
    pub fn parse(text: &str) -> Option<Self> {
        parse_v6(text).or_else(|| parse_v4(text).map(Self::V4))
    }

    pub fn process(text: &str) -> Option<Self> {
        let address = Self::parse(text)?;
        if let Self::V6 { parts, .. } = &address
            && address.range() == "ipv4Mapped"
        {
            let [high, low] = [parts[6], parts[7]];
            return Some(Self::V4([(high >> 8) as u8, (high & 0xff) as u8, (low >> 8) as u8, (low & 0xff) as u8]));
        }
        Some(address)
    }

    pub fn kind(&self) -> IpKind {
        match self {
            Self::V4(_) => IpKind::Ipv4,
            Self::V6 { .. } => IpKind::Ipv6,
        }
    }

    fn units(&self) -> (Vec<u32>, u32) {
        match self {
            Self::V4(o) => (o.iter().map(|x| u32::from(*x)).collect(), 8),
            Self::V6 { parts, .. } => (parts.iter().map(|x| u32::from(*x)).collect(), 16),
        }
    }

    pub fn matches(&self, range: &Self, bits: u32) -> bool {
        if self.kind() != range.kind() {
            return false;
        }
        let (a, size) = self.units();
        let (b, _) = range.units();
        match_cidr(&a, &b, size, bits)
    }

    pub fn range(&self) -> &'static str {
        match self {
            Self::V4(_) => V4_RANGES.iter().find(|(_, o, bits)| self.matches(&Self::V4(*o), *bits)).map_or("unicast", |(name, ..)| name),
            Self::V6 { .. } => V6_RANGES.iter().find(|(_, p, bits)| self.matches(&Self::V6 { parts: *p, zone_id: None }, *bits)).map_or("unicast", |(name, ..)| name),
        }
    }
}

impl fmt::Display for IpAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::V4([a, b, c, d]) => write!(f, "{a}.{b}.{c}.{d}"),
            Self::V6 { parts, zone_id } => {
                let normalized: Vec<String> = parts.iter().map(|p| format!("{p:x}")).collect();
                let text = normalized.join(":");
                let mut best: Option<(usize, usize)> = None;
                let groups: Vec<bool> = parts.iter().map(|p| *p == 0).collect();
                let mut i = 0;
                while i < groups.len() {
                    if groups[i] {
                        let start = i;
                        while i < groups.len() && groups[i] {
                            i += 1;
                        }
                        if i - start >= 2 && best.is_none_or(|(_, len)| i - start > len) {
                            best = Some((start, i - start));
                        }
                    } else {
                        i += 1;
                    }
                }
                let shown = match best {
                    None => text,
                    Some((start, len)) => format!("{}::{}", normalized[..start].join(":"), normalized[start + len..].join(":")),
                };
                match zone_id {
                    Some(z) => write!(f, "{shown}%{z}"),
                    None => f.write_str(&shown),
                }
            }
        }
    }
}

pub fn is_ip_address(text: &str) -> bool {
    IpAddress::parse(text).is_some()
}

pub fn parse_cidr(text: &str) -> Option<(IpAddress, u32)> {
    let m = CIDR.captures(text)?;
    let digits = m[2].trim_start_matches('0');
    let bits: u32 = if digits.is_empty() { 0 } else { digits.parse().unwrap_or(u32::MAX) };
    if bits <= 128
        && let Some(v6) = parse_v6(&m[1])
    {
        return Some((v6, bits));
    }
    if bits <= 32 {
        return parse_v4(&m[1]).map(|o| (IpAddress::V4(o), bits));
    }
    None
}

static GLOBAL_UNICAST_V6: LazyLock<(IpAddress, u32)> = LazyLock::new(|| parse_cidr("2000::/3").expect("global unicast range"));

pub fn is_public_address(address: &str, blocked: &[(IpAddress, u32)]) -> bool {
    let Some(parsed) = IpAddress::process(address) else { return false };
    if parsed.range() != "unicast" {
        return false;
    }
    if parsed.kind() == IpKind::Ipv6 && !parsed.matches(&GLOBAL_UNICAST_V6.0, GLOBAL_UNICAST_V6.1) {
        return false;
    }
    !blocked.iter().any(|(range, bits)| range.kind() == parsed.kind() && parsed.matches(range, *bits))
}

pub fn visitor_network(address: &str) -> String {
    let plain = address.split('%').next().unwrap_or(address);
    match IpAddress::process(plain) {
        None => plain.to_owned(),
        Some(IpAddress::V4(o)) => IpAddress::V4(o).to_string(),
        Some(IpAddress::V6 { parts, .. }) => format!("{}::/64", parts[..4].iter().map(|p| format!("{p:x}")).collect::<Vec<_>>().join(":")),
    }
}

pub fn is_loopback_address(address: &str) -> bool {
    IpAddress::process(address).is_some_and(|a| a.range() == "loopback")
}
