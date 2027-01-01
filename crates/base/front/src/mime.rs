// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod compose;
pub use compose::{MailThread, OutgoingAttachment, OutgoingMail, build_mail};

use std::borrow::Cow;
use std::fmt::Write;

use madops_base_core::error::Error;
use madops_base_core::{js::date_parse, json::iso_ms};
use madops_base_kit::images::image_size;
use madops_base_shared::js::trim;
use mail_parser::{Charset, HeaderForm, MessageParser, MessagePart};

#[derive(Default)]
pub struct MimeMessage {
    pub headers: Vec<(String, String)>,
    pub from: Option<String>,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub subject: String,
    pub message_id: Option<String>,
    pub in_reply_to: Option<String>,
    pub references: Option<String>,
    pub date: Option<String>,
    pub text: Option<String>,
    pub html: Option<String>,
    pub attachments: Vec<Attachment>,
}

pub struct Attachment {
    pub filename: Option<String>,
    pub mime_type: String,
    pub content: Vec<u8>,
    pub content_id: Option<String>,
}

const LOGO_HEIGHT: u32 = 130;

pub fn is_sent_file(name: Option<&str>, mime_type: &str, content: &[u8], in_text: bool) -> bool {
    let picture = mime_type.starts_with("image/");
    let for_programs = matches!(mime_type, "application/pgp-signature" | "application/pkcs7-signature" | "application/x-pkcs7-signature")
        || (name.is_none_or(|name| trim(name).is_empty()) && !picture && mime_type != "message/rfc822");
    !(for_programs || picture && in_text && image_size(content, mime_type).is_some_and(|(_, height)| height < LOGO_HEIGHT))
}

impl MimeMessage {
    pub fn sent_files(&mut self) -> Vec<Attachment> {
        let html = self.html.as_deref().unwrap_or_default();
        let mut files = std::mem::take(&mut self.attachments);
        files.retain(|a| is_sent_file(a.filename.as_deref(), &a.mime_type, &a.content, a.content_id.as_deref().is_some_and(|id| html.contains(&format!("cid:{id}")))));
        files
    }
}

pub fn sender_name(value: &str) -> Option<String> {
    let parsed = HeaderForm::Addresses.parse(value.as_bytes());
    let name = parsed.value().as_address()?.mailboxes().next()?.name()?.trim().to_owned();
    Some(name).filter(|name| !name.is_empty() && !name.contains('@'))
}

pub fn addresses(value: &str) -> Vec<String> {
    let parsed = HeaderForm::Addresses.parse(value.as_bytes());
    parsed.value().as_address().into_iter().flat_map(|list| list.mailboxes())
        .filter_map(|address| address.address().map(str::to_owned)).collect()
}

fn words(value: &str) -> String {
    if !value.contains("=?") {
        return value.to_owned();
    }
    let parsed = HeaderForm::Text.parse(value.as_bytes());
    parsed.value().as_text().unwrap_or(value).to_owned()
}

fn header_fields(raw: &[u8]) -> Vec<(String, String)> {
    let mut fields: Vec<(String, String)> = Vec::new();
    for line in raw.split(|&b| b == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() {
            break;
        }
        let line = String::from_utf8_lossy(line);
        if line.starts_with([' ', '\t']) && let Some((_, value)) = fields.last_mut() {
            value.push_str(&line);
        } else if let Some((key, value)) = line.split_once(':') {
            fields.push((key.to_ascii_lowercase(), value.to_owned()));
        } else {
            break;
        }
    }
    for (_, value) in &mut fields {
        *value = value.trim_matches([' ', '\t']).replace('\r', " ");
    }
    fields
}

fn flowed(text: &str, del_space: bool) -> String {
    let mut out = String::new();
    let mut previous = None;
    for (i, line) in text.split('\n').enumerate() {
        let after = line.trim_start_matches('>');
        let depth = line.len() - after.len();
        let content = after.strip_prefix(' ').unwrap_or(after);
        if previous == Some(depth) && content != "-- " {
            if del_space {
                out.pop();
            }
            out.push_str(content);
        } else {
            if i > 0 {
                out.push('\n');
            }
            out.push_str(if depth == 0 { content } else { line });
        }
        previous = (content.ends_with(' ') && content != "-- ").then_some(depth);
    }
    out
}

fn text_of(part: MessagePart<'_>) -> String {
    let kind = part.content_type();
    let encoding = kind.and_then(|k| k.attribute("charset")).and_then(|s| Charset::from_label(s.as_bytes())).unwrap_or_default();
    let data = part.decoded();
    let text = encoding.decode(&data);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text).replace("\r\n", "\n");
    if part.is_content_type("text", "plain") && kind.and_then(|k| k.attribute("format")).is_some_and(|s| s.eq_ignore_ascii_case("flowed")) {
        return flowed(&text, kind.and_then(|k| k.attribute("delsp")).is_some_and(|s| s.eq_ignore_ascii_case("yes")));
    }
    text
}

fn html_of(text: &str) -> String {
    let mut html = "<div>".to_owned();
    for c in trim(text).chars() {
        match c {
            '\n' => html.push_str("<br />"),
            '<' | '>' | '"' | '\'' | '?' | '&' => { let _ = write!(html, "&#x{:02X};", c as u32); }
            _ => html.push(c),
        }
    }
    html.push_str("</div>");
    html
}

#[derive(Default)]
struct Body {
    plain: Vec<String>,
    html: Vec<String>,
}

fn join(parts: Vec<String>) -> Option<String> {
    let text = parts.join("\n");
    (!text.is_empty()).then_some(text)
}

pub fn parse(raw: &[u8]) -> Result<MimeMessage, Error> {
    if raw.is_empty() {
        return Ok(MimeMessage::default());
    }
    let mut input = Cow::Borrowed(raw);
    if !raw.ends_with(b"\n") {
        input.to_mut().push(b'\n');
    }
    let Some(parsed) = MessageParser::new().parse(input.as_ref()) else {
        return Ok(MimeMessage { text: Some(String::from_utf8_lossy(&input).replace("\r\n", "\n")), ..Default::default() });
    };
    if parsed.parts().len() > 10_000 {
        return Err(Error::other("Maximum number of MIME parts exceeded"));
    }
    let headers = header_fields(parsed.root_part().raw_headers());
    let header = |name: &str| headers.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str());
    let decoded = |name| header(name).filter(|s| !s.is_empty()).map(words);
    let list = |name: &str| headers.iter().filter(|(key, _)| key == name).flat_map(|(_, s)| addresses(s)).collect();
    let mut mail = MimeMessage {
        from: header("from").and_then(|s| addresses(s).into_iter().next()),
        to: list("to"),
        cc: list("cc"),
        bcc: list("bcc"),
        subject: decoded("subject").unwrap_or_default(),
        message_id: decoded("message-id"),
        in_reply_to: decoded("in-reply-to"),
        references: decoded("references"),
        date: header("date").map(|s| date_parse(s).map(iso_ms).unwrap_or_else(|| s.to_owned())),
        headers,
        ..Default::default()
    };
    let mut bodies = Vec::<Body>::new();
    let mut alternatives = std::collections::HashMap::new();
    for part in parsed.root().parts() {
        if part.raw_headers().len() > 2 * 1024 * 1024 {
            return Err(Error::other("Maximum header size exceeded"));
        }
        if part.is_multipart() {
            continue;
        }
        let mime_type = part.content_type().and_then(|k| k.subtype().map(|sub| format!("{}/{sub}", k.ctype()).to_ascii_lowercase())).unwrap_or_else(|| "text/plain".into());
        if matches!(mime_type.as_str(), "text/plain" | "text/html") && !part.content_disposition().is_some_and(|d| d.is_attachment()) {
            let group = std::iter::successors(part.parent(), |p| p.parent()).find(|p| p.is_content_type("multipart", "alternative")).unwrap_or(part);
            let index = *alternatives.entry(group.id()).or_insert_with(|| {
                bodies.push(Body::default());
                bodies.len() - 1
            });
            let body = &mut bodies[index];
            let entries = if mime_type == "text/plain" { &mut body.plain } else { &mut body.html };
            entries.push(text_of(part));
        } else {
            let content = if matches!(mime_type.as_str(), "text/calendar" | "application/ics") {
                format!("{}\n", text_of(part).trim_end_matches('\n')).into_bytes()
            } else {
                part.decoded().into_owned()
            };
            let filename = part.attachment_name().filter(|s| !s.is_empty()).map(words);
            let content_id = part.content_id().map(|id| id.trim_matches(['<', '>']).to_owned()).filter(|id| !id.is_empty());
            mail.attachments.push(Attachment { filename, mime_type, content, content_id });
        }
    }
    let has_text = bodies.iter().any(|body| !body.plain.is_empty());
    let has_html = bodies.iter().any(|body| !body.html.is_empty());
    let mut plain = Vec::new();
    let mut html = Vec::new();
    for body in bodies {
        if has_text && body.plain.is_empty() {
            plain.extend(body.html.iter().map(|s| mail_parser::html_to_text(s)));
        }
        if has_html && body.html.is_empty() {
            html.extend(body.plain.iter().map(|s| html_of(s)));
        }
        plain.extend(body.plain);
        html.extend(body.html);
    }
    mail.text = join(plain);
    mail.html = join(html);
    Ok(mail)
}
