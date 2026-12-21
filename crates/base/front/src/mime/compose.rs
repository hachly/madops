// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::fmt::Write;

use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::DateTime;
use madops_base_core::{error::Error, js::node_base64};
use madops_base_shared::js::{is_space, trim};
use mail_parser::HeaderForm;

#[derive(Default)]
pub struct OutgoingMail<'a> {
    pub from: &'a str,
    pub from_name: Option<&'a str>,
    pub to: &'a str,
    pub cc: &'a [String],
    pub bcc: &'a [String],
    pub reply_to: Option<&'a str>,
    pub subject: &'a str,
    pub text: &'a str,
    pub html: Option<&'a str>,
    pub headers: Vec<(&'a str, &'a str)>,
    pub media: Vec<OutgoingAttachment<'a>>,
}

pub struct OutgoingAttachment<'a> {
    pub file_name: &'a str,
    pub content_type: &'a str,
    pub content_base64: &'a str,
}

pub struct MailThread<'a> {
    pub message_id: &'a str,
    pub in_reply_to: Option<&'a str>,
    pub references: &'a [String],
    pub date_ms: i64,
    pub keep_bcc: bool,
}

fn needs_encoding(b: u8) -> bool {
    !matches!(b, b'\t' | b'\n' | b'\r' | 32..=127)
}

fn prefer_qp(text: &str) -> bool {
    let mut latin = 0;
    let mut other = 0;
    for c in text.chars() {
        if c.is_ascii_alphabetic() {
            latin += 1;
        } else if !c.is_ascii() || needs_encoding(c as u8) {
            other += c.len_utf16();
        }
    }
    latin > other
}

fn encoded_words(text: &str) -> String {
    let qp = prefer_qp(text);
    let mut out = Vec::new();
    let mut part = String::new();
    let mut flush = |part: &mut String| {
        if qp {
            out.push(format!("=?UTF-8?Q?{part}?="));
        } else {
            out.push(format!("=?UTF-8?B?{}?=", STANDARD.encode(part.as_bytes())));
        }
        part.clear();
    };
    for (i, c) in text.char_indices() {
        if !qp {
            if part.len() + c.len_utf8() > 30 {
                flush(&mut part);
            }
            part.push(c);
            continue;
        }
        let ws = c == ' ' && text.as_bytes().get(i + 1).is_some_and(|b| !matches!(b, b'\n' | b'\r'));
        let literal = c.is_ascii_alphanumeric() || "!*+-/".contains(c);
        let len = if literal || ws { 1 } else { 3 * c.len_utf8() };
        if part.len() + len > 40 {
            flush(&mut part);
        }
        if ws {
            part.push('_');
        } else if literal {
            part.push(c);
        } else {
            for byte in &text.as_bytes()[i..i + c.len_utf8()] {
                let _ = write!(&mut part, "={byte:02X}");
            }
        }
    }
    flush(&mut part);
    out.join(" ")
}

fn text_header(value: &str) -> String {
    let text = value.replace("\r\n", " ").replace(['\r', '\n'], " ");
    if text.bytes().any(|b| needs_encoding(b) || matches!(b, b'"' | 127)) {
        encoded_words(&text)
    } else {
        text
    }
}

fn quote(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

fn name_header(name: &str) -> String {
    if name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b' ' | b'_')) {
        name.to_owned()
    } else if name.bytes().all(|b| (32..=126).contains(&b)) {
        quote(name)
    } else {
        encoded_words(name)
    }
}

fn address(address: &str, name: &str) -> String {
    let cleaned = address.replace(|c: char| c.is_ascii_control() || matches!(c, '<' | '>'), " ");
    let cleaned = trim(&cleaned);
    let (user, domain) = cleaned.rsplit_once('@').unwrap_or((cleaned, ""));
    let mut domain = domain.to_lowercase();
    if user.is_ascii()
        && !domain.is_ascii()
        && let Ok(url) = reqwest::Url::parse(&format!("https://{domain}/"))
        && let Some(host) = url.host_str()
    {
        domain = host.to_owned();
    }
    let valid = user.split('.').all(|s| {
        !s.is_empty()
            && s.chars()
                .all(|c| !c.is_ascii() || c.is_ascii_alphanumeric() || "!#$%&'*+-/=?^_`{|}~".contains(c))
    });
    let local = if valid || (user.starts_with('"') && user.ends_with('"')) {
        user.to_owned()
    } else {
        quote(user)
    };
    let mail = if domain.is_empty() { local } else { format!("{local}@{domain}") };
    if !name.is_empty() {
        format!("{} <{mail}>", name_header(name))
    } else if !valid || domain.is_empty() || domain.contains(|c| is_space(c) || "\"(),:;<>@[\\]".contains(c)) {
        format!("<{mail}>")
    } else {
        mail
    }
}

fn address_header(text: &str) -> String {
    let parsed = HeaderForm::Addresses.parse(text.as_bytes());
    let Some(addresses) = parsed.value().as_address() else {
        return String::new();
    };
    addresses
        .groups()
        .map(|(group, members)| {
            let people = members
                .filter_map(|a| Some(address(a.address()?, a.name().unwrap_or_default())))
                .collect::<Vec<_>>()
                .join(", ");
            match group {
                Some(label) => format!("{}:{people};", name_header(label)),
                None => people,
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn bracket(s: &str) -> String {
    let mut value = s.replace("\r\n", " ").replace(['\r', '\n'], " ");
    value.retain(|c| !c.is_ascii_control() || c == '\t');
    if !value.starts_with('<') {
        value.insert(0, '<');
    }
    if !value.ends_with('>') {
        value.push('>');
    }
    value
}

fn references(s: &str) -> String {
    let mut within = false;
    let ids: String = s
        .chars()
        .filter(|&c| {
            if c == '<' || c == '>' {
                within = c == '<';
            }
            !within || !is_space(c)
        })
        .collect();
    ids.split(is_space).filter(|s| !s.is_empty()).map(bracket).collect::<Vec<_>>().join(" ")
}

fn key_name(key: &str) -> String {
    let mut key = key.to_ascii_lowercase();
    key.retain(|c| !c.is_ascii_control() && !is_space(c) && c != ':');
    match key.as_str() {
        "x-smtpapi" => return "X-SMTPAPI".into(),
        "content-features" => return "Content-features".into(),
        "otp-token" => return "OTP-Token".into(),
        _ => {}
    }
    let mut parts = key.split('-').peekable();
    let mut result = String::new();
    while let Some(part) = parts.next() {
        let first = result.is_empty();
        if !first {
            result.push('-');
        }
        if first && matches!(part, "mime" | "dkim" | "arc" | "bimi") || !first && parts.peek().is_none() && matches!(part, "spf" | "fbl" | "id" | "md5") {
            result.push_str(&part.to_ascii_uppercase());
        } else if let Some((letter, tail)) = part.split_at_checked(1) {
            result.push_str(&letter.to_ascii_uppercase());
            result.push_str(tail);
        } else {
            result.push_str(part);
        }
    }
    result
}

fn header(output: &mut Vec<u8>, key: &str, value: &str) {
    if key.is_empty() || trim(value).is_empty() {
        return;
    }
    let line = format!("{key}: {value}");
    let mut rest = line.as_str();
    while !rest.is_empty() {
        let mut n = 0;
        let mut width = 0;
        for c in rest.chars() {
            n += c.len_utf8();
            width += c.len_utf16();
            if width >= 76 {
                break;
            }
        }
        if width >= 76 {
            let last = rest[..n].trim_end_matches(|c| !is_space(c)).trim_end_matches(is_space).len();
            n = if last > 0 {
                last
            } else {
                n + rest[n..].find(is_space).unwrap_or(rest.len() - n)
            };
        }
        output.extend_from_slice(rest[..n].as_bytes());
        output.extend_from_slice(b"\r\n");
        rest = &rest[n..];
    }
}

fn body_qp(text: &str) -> Vec<u8> {
    let mut output = Vec::with_capacity(text.len());
    let mut data = String::new();
    let mut start = 0;
    let split = text.trim_end_matches([' ', '\t']).len();
    for end in [split, text.len()] {
        while start < end {
            let next = end.min(start + 65_536);
            for i in start..next {
                let b = text.as_bytes()[i];
                let trailing = matches!(b, b' ' | b'\t') && text.as_bytes().get(i + 1).is_none_or(|c| matches!(c, b'\r' | b'\n'));
                if b == b'=' || b == 127 || needs_encoding(b) || trailing {
                    let _ = write!(&mut data, "={b:02X}");
                } else {
                    data.push(b as char);
                }
            }
            start = next;
            if data.len() > 76 {
                let wrapped = wrap_qp(&data);
                let done = wrapped.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
                output.extend_from_slice(&wrapped[..done]);
                data.clear();
                data.push_str(std::str::from_utf8(&wrapped[done..]).expect("quoted printable is ASCII"));
            }
        }
    }
    output.extend_from_slice(data.as_bytes());
    output
}

fn wrap_qp(mut rest: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(rest.len());
    while !rest.is_empty() {
        let line = &rest[..rest.len().min(76)];
        let margin = line.len().saturating_sub(25);
        let mut cut = line.len();
        if let Some(n) = line.find("\r\n") {
            cut = n + 2;
        } else if let Some(n) = line[margin..].rfind('\n') {
            cut = margin + n + 1;
        } else if cut > 51
            && let Some(n) = line[margin..].rfind([' ', '\t', '.', ',', '!', '?'])
        {
            cut = margin + n + 1;
        } else {
            if let Some(n) = line.rfind('=')
                && n + 3 > cut
            {
                cut = n;
            }
            if cut < rest.len() {
                while cut > 3 && line.as_bytes()[cut - 3] == b'=' {
                    let byte = u8::from_str_radix(&line[cut - 2..cut], 16).unwrap_or(0);
                    if byte < 128 {
                        break;
                    }
                    cut -= 3;
                    if byte >= 192 {
                        break;
                    }
                }
            }
        }
        if cut < rest.len() && !line[..cut].ends_with('\n') {
            if cut == 76 {
                cut -= if line.as_bytes()[cut - 3] == b'=' { 3 } else { 1 };
            }
            out.extend_from_slice(&rest.as_bytes()[..cut]);
            out.extend_from_slice(b"=\r\n");
        } else {
            out.extend_from_slice(&rest.as_bytes()[..cut]);
        }
        rest = &rest[cut..];
    }
    out
}

fn body_base64(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() * 4 / 3 + 4);
    for block in data.chunks(57) {
        if !out.is_empty() {
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(STANDARD.encode(block).as_bytes());
    }
    out
}

fn parameter(value: &str) -> String {
    if value.is_empty() || value.starts_with('-') || value.contains(|c| is_space(c) || "'\"\\;:/=(),<>@[]?".contains(c)) {
        quote(value)
    } else {
        value.to_owned()
    }
}

fn file_disposition(filename: &str) -> String {
    if !filename.contains("=?") && filename.bytes().all(|c| (32..=126).contains(&c) && c != b'"') {
        if filename.len() < 75 {
            return format!("filename={}", parameter(filename));
        }
        return filename
            .as_bytes()
            .chunks(50)
            .enumerate()
            .map(|(i, bytes)| format!("filename*{i}={}", parameter(std::str::from_utf8(bytes).unwrap_or_default())))
            .collect::<Vec<_>>()
            .join("; ");
    }
    let mut fields = Vec::new();
    let mut part = "utf-8''".to_owned();
    let mut encoded = true;
    for c in filename.chars() {
        let mut unit = String::new();
        let literal = c.is_ascii_alphanumeric() || "!.-_~".contains(c);
        if literal || (c == ' ' && !encoded) {
            unit.push(c);
        } else {
            for b in c.encode_utf8(&mut [0; 4]).bytes() {
                let _ = write!(&mut unit, "%{b:02X}");
            }
        }
        if !encoded && !literal && c != ' ' {
            let escaped = part.replace(' ', "%20");
            if escaped.len() + unit.len() < 50 {
                encoded = true;
                part = escaped;
            } else {
                fields.push(format!("filename*{}={}", fields.len(), parameter(&part)));
                encoded = true;
                part.clear();
            }
        }
        if part.len() + unit.len() >= 50 {
            let suffix = if encoded { "*" } else { "" };
            fields.push(format!("filename*{}{suffix}={}", fields.len(), if encoded { part } else { parameter(&part) }));
            encoded = !literal && c != ' ';
            part = if c == ' ' { " ".to_owned() } else { unit };
        } else {
            part.push_str(&unit);
        }
    }
    let suffix = if encoded { "*" } else { "" };
    fields.push(format!("filename*{}{suffix}={}", fields.len(), if encoded { part } else { parameter(&part) }));
    fields.join("; ")
}

struct Part {
    kind: String,
    encoding: &'static str,
    disposition: Option<String>,
    body: Vec<u8>,
}

impl Part {
    fn text(kind: &str, text: &str) -> Self {
        let (encoding, body) = if text.is_empty() {
            ("", Vec::new())
        } else if text.len() <= 128 * 1024 && !text.bytes().any(needs_encoding) && text.split(['\r', '\n']).all(|s| s.len() <= 76) {
            ("7bit", text.as_bytes().to_owned())
        } else if prefer_qp(text) {
            ("quoted-printable", body_qp(text))
        } else {
            ("base64", body_base64(text.as_bytes()))
        };
        Self {
            kind: if text.is_empty() { kind.into() } else { format!("{kind}; charset=utf-8") },
            encoding,
            disposition: None,
            body,
        }
    }

    fn attachment(data: &OutgoingAttachment<'_>, index: usize) -> Self {
        let raw = node_base64(data.content_base64);
        let mut kind: String = data.content_type.chars().filter(|c| !c.is_ascii_control()).collect();
        let message = kind.to_ascii_lowercase().starts_with("message/");
        let (encoding, body) = if message {
            let seven = raw.iter().all(|b| (1..128).contains(b)) && raw.split(|b| matches!(b, b'\r' | b'\n')).all(|s| s.len() <= 998);
            (if seven { "7bit" } else { "8bit" }, raw)
        } else {
            ("base64", body_base64(&raw))
        };
        let mut disposition = if message { "inline" } else { "attachment" }.to_owned();
        let default;
        let filename = if data.file_name.is_empty() && !message {
            let ext = match kind.as_str() {
                "text/plain" => "txt",
                "image/jpeg" => "jpg",
                "application/octet-stream" => "bin",
                _ => kind.split('/').nth(1).unwrap_or("bin"),
            };
            default = format!("attachment-{}.{ext}", index + 1);
            &default
        } else {
            data.file_name
        };
        if !filename.is_empty() {
            let name = if filename.bytes().any(|b| b.is_ascii_control()) {
                encoded_words(filename)
            } else {
                text_header(filename)
            };
            let _ = write!(&mut kind, "; name={}", parameter(&name));
            let _ = write!(&mut disposition, "; {}", file_disposition(filename));
        }
        Self {
            kind,
            encoding,
            disposition: Some(disposition),
            body,
        }
    }

    fn multipart(kind: &str, boundary: &str, parts: Vec<Self>) -> Self {
        let mut body = Vec::new();
        for part in parts {
            body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
            header(&mut body, "Content-Type", &part.kind);
            header(&mut body, "Content-Transfer-Encoding", part.encoding);
            if let Some(disposition) = &part.disposition {
                header(&mut body, "Content-Disposition", disposition);
            }
            body.extend_from_slice(b"\r\n");
            body.extend_from_slice(&part.body);
            body.extend_from_slice(b"\r\n");
        }
        body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        Self {
            kind: format!("multipart/{kind}; boundary=\"{boundary}\""),
            encoding: "",
            disposition: None,
            body,
        }
    }
}

pub fn build_mail(mail: &OutgoingMail<'_>, thread: &MailThread<'_>) -> Result<Vec<u8>, Error> {
    let date = DateTime::from_timestamp_millis(thread.date_ms).ok_or_else(|| Error::other("Invalid date"))?;
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let boundary = |index| format!("--_NmP-{}-Part_{index}", &nonce[..16]);
    let mut parts = Vec::new();
    if !mail.text.is_empty() {
        parts.push(Part::text("text/plain", mail.text));
    }
    if let Some(html) = mail.html.filter(|s| !s.is_empty()) {
        parts.push(Part::text("text/html", html));
    }
    if parts.len() > 1 {
        let index = if mail.media.is_empty() { 1 } else { 2 };
        parts = vec![Part::multipart("alternative", &boundary(index), parts)];
    }
    parts.extend(mail.media.iter().enumerate().map(|(i, m)| Part::attachment(m, i)));
    let root = if parts.len() > 1 {
        Part::multipart("mixed", &boundary(1), parts)
    } else {
        parts.pop().unwrap_or_else(|| Part::text("text/plain", ""))
    };
    let mut headers = Vec::new();
    if let Some(disposition) = &root.disposition {
        headers.push(("Content-Transfer-Encoding".into(), root.encoding.into()));
        headers.push(("Content-Disposition".into(), disposition.to_owned()));
    }
    for &(key, value) in &mail.headers {
        let key = key_name(key);
        let value = match key.as_str() {
            "From" | "Sender" | "To" | "Cc" | "Reply-To" | "Bcc" => address_header(value),
            "Message-ID" | "Content-ID" | "In-Reply-To" => bracket(value),
            "References" => references(value),
            _ => text_header(value),
        };
        headers.push((key, value));
    }
    let mut set = |key: &str, value: String| {
        if value.is_empty() {
            return;
        }
        let mut pending = Some(value);
        headers.retain_mut(|(k, old)| {
            if k != key {
                return true;
            }
            if let Some(new) = pending.take() {
                *old = new;
                true
            } else {
                false
            }
        });
        if let Some(value) = pending {
            headers.push((key.to_owned(), value));
        }
    };
    set(
        "From",
        match mail.from_name.filter(|s| !s.is_empty()) {
            Some(name) => address(mail.from, name),
            None => address_header(mail.from),
        },
    );
    set("To", address_header(mail.to));
    set("Cc", address_header(&mail.cc.join(", ")));
    set("Bcc", address_header(&mail.bcc.join(", ")));
    if let Some(reply) = mail.reply_to {
        set("Reply-To", address_header(reply));
    }
    if let Some(id) = thread.in_reply_to.filter(|s| !s.is_empty()) {
        set("In-Reply-To", bracket(id));
    }
    set("References", references(&thread.references.join(" ")));
    set("Subject", text_header(mail.subject));
    set("Message-ID", bracket(thread.message_id));
    set("Date", date.format("%a, %d %b %Y %H:%M:%S +0000").to_string());
    set("Content-Transfer-Encoding", root.encoding.into());
    if !headers.iter().any(|(key, _)| key == "MIME-Version") {
        headers.push(("MIME-Version".into(), "1.0".into()));
    }
    let mut out = Vec::new();
    for (key, value) in headers {
        if key != "Bcc" || thread.keep_bcc {
            header(&mut out, &key, &value);
        }
    }
    header(&mut out, "Content-Type", &root.kind);
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(&root.body);
    if out.ends_with(b"\r") {
        out.push(b'\n');
    } else if !out.ends_with(b"\n") {
        out.extend_from_slice(b"\r\n");
    }
    Ok(out)
}
