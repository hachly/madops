// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use percent_encoding::{AsciiSet, CONTROLS, percent_decode_str, utf8_percent_encode};
use unicode_normalization::{UnicodeNormalization, char::is_public_assigned};
use url::{ParseError, Url};

const FRAGMENT: &AsciiSet = &CONTROLS.add(b' ').add(b'"').add(b'<').add(b'>').add(b'`');
const QUERY: &AsciiSet = &CONTROLS.add(b' ').add(b'"').add(b'#').add(b'<').add(b'>');
const SPECIAL_QUERY: &AsciiSet = &QUERY.add(b'\'');
const PATH: &AsciiSet = &QUERY.add(b'?').add(b'^').add(b'`').add(b'{').add(b'}');

fn drive(segment: &str) -> bool {
    matches!(segment.as_bytes(), [letter, b':' | b'|'] if letter.is_ascii_alphabetic())
}

fn normal_path(path: &str, file: bool) -> String {
    let mut segments = Vec::new();
    let mut parts = path.strip_prefix('/').unwrap_or(path).split('/').peekable();
    while let Some(segment) = parts.next() {
        match segment {
            ".." | "%2e%2e" | "%2e%2E" | "%2E%2e" | "%2E%2E" | ".%2e" | ".%2E" | "%2e." | "%2E." => {
                if !file || segments.len() != 1 || !drive(segments[0]) {
                    segments.pop();
                }
            }
            "." | "%2e" | "%2E" => {}
            _ => {
                segments.push(segment);
                continue;
            }
        }
        if parts.peek().is_none() {
            segments.push("");
        }
    }
    let mut path = format!("/{}", segments.join("/"));
    if file && segments.first().is_some_and(|s| drive(s)) {
        path.replace_range(2..3, ":");
    }
    utf8_percent_encode(&path, PATH).to_string()
}

fn split_scheme(text: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = text.split_once(':')?;
    if scheme.as_bytes().first()?.is_ascii_alphabetic() && scheme.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')) {
        Some((scheme, rest))
    } else {
        None
    }
}

fn allowed_initial(c: char) -> bool {
    matches!(c as u32,
        0x897..=0x89F | 0x8CA..=0x8D2 | 0xC3C | 0xCF3 | 0xECE | 0x1715 | 0x1AC1..=0x1ADD | 0x1AE0..=0x1AEB | 0x1DFA |
        0x10D40..=0x10D49 | 0x10D69..=0x10D6D | 0x10EFA..=0x10EFF | 0x10F82..=0x10F85 | 0x11070 | 0x11073..=0x11074 |
        0x110C2 | 0x11241 | 0x113B8..=0x113C0 | 0x113C2 | 0x113C5 | 0x113C7..=0x113CA | 0x113CC..=0x113D0 | 0x113D2 |
        0x113E1..=0x113E2 | 0x11B60..=0x11B67 | 0x11F00..=0x11F01 | 0x11F03 | 0x11F34..=0x11F3A | 0x11F3E..=0x11F42 |
        0x11F5A | 0x13440 | 0x13447..=0x13455 | 0x1611E..=0x1612F | 0x1CF00..=0x1CF2D | 0x1CF30..=0x1CF46 | 0x1E08F |
        0x1E2AE | 0x1E4EC..=0x1E4EF | 0x1E5EE..=0x1E5EF | 0x1E6E3 | 0x1E6E6 | 0x1E6EE..=0x1E6EF | 0x1E6F5
    )
}

fn ascii_label(label: &str) -> Result<String, ParseError> {
    let Some(first) = label.chars().next().filter(|c| allowed_initial(*c)) else {
        return idna::domain_to_ascii(label).map_err(|_| ParseError::IdnaError);
    };
    let (mapped, valid) = idna::domain_to_unicode(&format!("-{}", &label[first.len_utf8()..]));
    valid.map_err(|_| ParseError::IdnaError)?;
    let normalized: Vec<_> = std::iter::once(first).chain(mapped.chars().skip(1)).nfc().collect();
    let payload = idna::punycode::encode(&normalized).ok_or(ParseError::IdnaError)?;
    Ok(format!("xn--{payload}"))
}

fn authority(scheme: &str, special: bool, text: &str) -> Result<String, ParseError> {
    if text.ends_with('@') {
        return Err(ParseError::EmptyHost);
    }
    let url = Url::parse(&format!("{scheme}://{text}/"));
    if !special || (url.is_ok() && text.is_ascii() && !text.contains('%')) {
        return url.map(|u| u.authority().to_owned());
    }
    let start = text.rfind('@').map_or(0, |at| at + 1);
    let name = text[start..].split(':').next().unwrap();
    let domain = percent_decode_str(name).decode_utf8().map_err(|_| ParseError::IdnaError)?;
    if !domain.chars().all(is_public_assigned) {
        return Err(ParseError::IdnaError);
    }
    if !matches!(url, Err(ParseError::IdnaError)) {
        let url = url?;
        if !domain.is_ascii() && !idna::domain_to_unicode(url.host_str().unwrap_or_default()).0.chars().all(is_public_assigned) {
            return Err(ParseError::IdnaError);
        }
        return Ok(url.authority().to_owned());
    }

    let ascii = if domain.is_ascii() {
        domain.to_ascii_lowercase()
    } else if domain.chars().any(allowed_initial) {
        domain.split(['.', '。', '．', '｡']).map(ascii_label).collect::<Result<Vec<_>, _>>()?.join(".")
    } else {
        return Err(ParseError::IdnaError);
    };
    if !ascii.split('.').any(|label| label.starts_with("xn--")) {
        return Err(ParseError::IdnaError);
    }
    let masked = ascii.replace("xn--", "xn__");
    let url = Url::parse(&format!("{scheme}://{}{}{}/", &text[..start], masked, &text[start + name.len()..]))?;
    if url.host_str() != Some(&masked) {
        return Err(ParseError::IdnaError);
    }
    let mut authority = url.authority().to_owned();
    let start = authority.rfind('@').map_or(0, |at| at + 1);
    authority.replace_range(start..start + masked.len(), &ascii);
    Ok(authority)
}

struct Address {
    scheme: String,
    authority: Option<String>,
    path: String,
    query: Option<String>,
    fragment: Option<String>,
}

impl Address {
    fn parse(text: &str, base: Option<&Self>) -> Result<Self, ParseError> {
        let text = text.trim_matches(|c| c <= ' ').replace(['\t', '\n', '\r'], "");
        let (scheme, rest, explicit) = match split_scheme(&text) {
            Some((scheme, rest)) => (scheme.to_ascii_lowercase(), rest, true),
            None => {
                let base = base.ok_or(ParseError::RelativeUrlWithoutBase)?;
                if base.authority.is_none() && !base.path.starts_with('/') && !text.starts_with('#') {
                    return Err(ParseError::RelativeUrlWithCannotBeABaseBase);
                }
                (base.scheme.clone(), text.as_str(), false)
            }
        };
        let file = scheme == "file";
        let special = file || matches!(scheme.as_str(), "http" | "https" | "ftp" | "ws" | "wss");
        let base = base.filter(|b| !explicit || (special && b.scheme == scheme));
        let (rest, fragment) = rest.split_once('#').map_or((rest, None), |(path, f)| (path, Some(utf8_percent_encode(f, FRAGMENT).to_string())));
        let (rest, query) = rest.split_once('?').map_or((rest, None), |(path, q)| (path, Some(utf8_percent_encode(q, if special { SPECIAL_QUERY } else { QUERY }).to_string())));
        let mut url = Self { scheme, authority: None, path: String::new(), query, fragment };
        let path = if special { rest.replace('\\', "/") } else { rest.to_owned() };
        if path.starts_with("//") || (base.is_none() && special && !file) {
            let after_slashes = if special && !file { path.trim_start_matches('/') } else { &path[2..] };
            let (host, tail) = after_slashes.split_at(after_slashes.find('/').unwrap_or(after_slashes.len()));
            if file && drive(host) {
                url.authority = Some(String::new());
                url.path = normal_path(after_slashes, true);
            } else {
                url.authority = Some(authority(&url.scheme, special, host)?);
                if !tail.is_empty() || special {
                    url.path = normal_path(tail, file);
                }
            }
        } else if let Some(base) = base {
            url.authority = base.authority.clone();
            if path.is_empty() {
                url.path = base.path.clone();
                url.query = url.query.or_else(|| base.query.clone());
            } else {
                url.path = base.relative_path(&path, file);
            }
        } else if file || path.starts_with('/') {
            url.authority = file.then(String::new);
            url.path = normal_path(&path, file);
        } else {
            url.path = utf8_percent_encode(&path, CONTROLS).to_string();
            if url.path.ends_with(' ') {
                url.path.pop();
                url.path.push_str("%20");
            }
        }
        Ok(url)
    }

    fn relative_path(&self, path: &str, file: bool) -> String {
        if file {
            let root = self.path.split('/').nth(1).unwrap_or_default();
            let tail = path.strip_prefix('/').unwrap_or(path);
            if drive(tail.split('/').next().unwrap()) {
                return normal_path(path, true);
            }
            if drive(root) && (path.starts_with('/') || self.path.len() == 3) {
                return normal_path(&format!("/{root}/{tail}"), true);
            }
        }
        if path.starts_with('/') {
            return normal_path(path, file);
        }
        let parent = self.path.rsplit_once('/').map_or("", |(dir, _)| dir);
        normal_path(&format!("{parent}/{path}"), file)
    }

    fn href(self) -> String {
        let mut href = self.scheme;
        href.push(':');
        if let Some(authority) = self.authority {
            href.push_str("//");
            href.push_str(&authority);
        } else if self.path.starts_with("//") {
            href.push_str("/.");
        }
        href.push_str(&self.path);
        if let Some(query) = self.query {
            href.push('?');
            href.push_str(&query);
        }
        if let Some(fragment) = self.fragment {
            href.push('#');
            href.push_str(&fragment);
        }
        href
    }
}

pub fn url_join(base: &str, reference: &str) -> Option<String> {
    let base = Address::parse(base, None).ok()?;
    Some(Address::parse(reference, Some(&base)).ok()?.href())
}

pub fn url_pathname(text: &str) -> Option<String> {
    Some(Address::parse(text, None).ok()?.path)
}

pub fn join(base: &Url, reference: &str) -> Result<Url, ParseError> {
    let base = Address {
        scheme: base.scheme().to_owned(),
        authority: base.has_authority().then(|| base.authority().to_owned()),
        path: base.path().to_owned(),
        query: base.query().map(str::to_owned),
        fragment: None,
    };
    Url::parse(&Address::parse(reference, Some(&base))?.href())
}
