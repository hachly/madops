// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::error::Error;
use madops_base::front::mime::{self, MailThread, MimeMessage, OutgoingAttachment, OutgoingMail};
use madops_base::js::date_parse;
use madops_base::json::iso_ms;
use madops_base::seams::mail_sync::{Bounce, BounceFailure, MailFolder, OrderedMailboxSend, SyncedMail};
use madops_base::shared::email::{EmailVerdict, Header, SenderAuthentication, sent_by_machine};
use madops_base::shared::html_text::{HtmlTextOptions, html_to_text};
use madops_base::shared::js::{slice, trim, trim_start};
use regex::Regex;

pub fn arrived_at(ms: i64, now: i64) -> i64 {
    if ms % 1000 == 0 { ms.max(now.min(ms + 999)) } else { ms }
}

pub fn text_of(html: &str) -> Result<String, Error> {
    let converted = html_to_text(html, &HtmlTextOptions { skip: &["img"], ignore_href: false }).map_err(|e| Error::other(e.to_string()))?;
    Ok(trim(&converted).to_owned())
}

fn addresses(list: impl IntoIterator<Item = String>) -> Vec<String> {
    list.into_iter().filter(|x| x.contains('@')).map(|x| trim(&x).to_lowercase()).collect()
}

fn bracketed(id: Option<&str>) -> Option<String> {
    let id = trim(id?);
    if id.is_empty() {
        None
    } else if id.starts_with('<') {
        Some(id.into())
    } else {
        Some(format!("<{id}>"))
    }
}

fn authentication(header: &str, from: &str) -> Option<SenderAuthentication> {
    static COMMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\([^)]*\)").unwrap());
    static METHOD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^\s*(spf|dkim|dmarc)\s*=\s*([a-z]+)").unwrap());
    static NAMED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:smtp\.mailfrom|header\.d|header\.i|header\.from)\s*=\s*([^\s;]+)").unwrap());
    let domain = from.rsplit_once('@')?.1;
    let mut found = SenderAuthentication::default();
    for part in COMMENT.replace_all(header, " ").split(';') {
        let Some(result) = METHOD.captures(part) else { continue };
        let method = result[1].to_ascii_lowercase();
        let field = match method.as_str() {
            "spf" => &mut found.spf,
            "dkim" => &mut found.dkim,
            _ => &mut found.dmarc,
        };
        if *field == Some(EmailVerdict::Pass) {
            continue;
        }
        let named = NAMED.captures(part).map(|m| m[1].to_lowercase()).unwrap_or_default();
        let of = named.rsplit('@').next().unwrap_or_default();
        let aligned = of == domain || if method == "dmarc" { of.is_empty() } else { of.strip_suffix(domain).is_some_and(|p| p.ends_with('.')) };
        if result[2].eq_ignore_ascii_case("pass") && aligned {
            *field = Some(EmailVerdict::Pass);
        } else if result[2].eq_ignore_ascii_case("fail") {
            *field = Some(EmailVerdict::Fail);
        }
    }
    (found != SenderAuthentication::default()).then_some(found)
}

fn header<'a>(mail: &'a MimeMessage, name: &str) -> Option<&'a str> {
    mail.headers.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
}

fn failed_recipient(block: &str) -> Option<BounceFailure> {
    static FIELD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?im)^(action|final-recipient|original-recipient|status|diagnostic-code):\s*([^\r\n]+)").unwrap());
    static FAILED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^failed\b").unwrap());
    static CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[245]\.[0-9]{1,3}\.[0-9]{1,3}$").unwrap());
    let fields: Vec<_> = FIELD.captures_iter(block).collect();
    let field = |name: &str| fields.iter().find(|m| m[1].eq_ignore_ascii_case(name)).map(|m| trim(&m[2]));
    if !FAILED.is_match(field("action")?) {
        return None;
    }
    let address = field("final-recipient").or_else(|| field("original-recipient"))?;
    let recipient = trim(address.split_once(';').map_or(address, |(_, rest)| rest)).to_lowercase();
    if !recipient.contains('@') {
        return None;
    }
    let status = field("status").filter(|s| CODE.is_match(s)).map(str::to_owned);
    let reason = field("diagnostic-code").map(|s| {
        let text = if s.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("smtp;")) { trim_start(&s[5..]) } else { s };
        slice(text, 0, Some(500))
    });
    Some(BounceFailure { recipient, status, reason })
}

fn bounce_of(mail: &MimeMessage) -> Result<Option<Bounce>, Error> {
    static REPORT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^\s*multipart/report\b").unwrap());
    static DELIVERY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)report-type\s*=\s*"?delivery-status"#).unwrap());
    static BREAK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\r?\n\s*\r?\n").unwrap());
    let kind = header(mail, "content-type").unwrap_or_default();
    if !REPORT.is_match(kind) || !DELIVERY.is_match(kind) {
        return Ok(None);
    }
    let part = |types: &[&str]| {
        mail.attachments
            .iter()
            .find(|a| types.iter().any(|t| a.mime_type.eq_ignore_ascii_case(t)))
            .map(|a| String::from_utf8_lossy(a.content.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&a.content)))
    };
    let Some(report) = part(&["message/delivery-status"]) else { return Ok(None) };
    let failed: Vec<_> = BREAK.split(&report).filter_map(failed_recipient).collect();
    if failed.is_empty() {
        return Ok(None);
    }
    let original = part(&["message/rfc822", "text/rfc822-headers", "message/rfc822-headers"]);
    let original = original.map(|s| mime::parse(s.as_bytes())).transpose()?;
    let id = bracketed(original.as_ref().and_then(|m| m.message_id.as_deref())).or_else(|| bracketed(mail.in_reply_to.as_deref()));
    Ok(id.map(|message_id| Bounce { message_id, failed }))
}

fn parsed(raw: &[u8]) -> Result<(MimeMessage, Option<Bounce>), Error> {
    let mut mail = mime::parse(raw)?;
    if mail.text.is_none()
        && let Some(html) = &mail.html
    {
        mail.text = Some(text_of(html)?);
    }
    let bounce = bounce_of(&mail)?;
    Ok((mail, bounce))
}

pub fn read(raw: &[u8], folder: MailFolder, now: i64) -> SyncedMail {
    static IDS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^<>\s\x{feff}]+>").unwrap());
    let (mail, bounce) = parsed(raw).unwrap_or_default();
    let from = addresses(mail.from.clone()).into_iter().next().unwrap_or_default();
    let authentication = header(&mail, "authentication-results").and_then(|h| authentication(h, &from));
    let headers: Vec<_> = mail.headers.into_iter().map(|(name, value)| Header { name, value }).collect();
    let references: Vec<_> = IDS.find_iter(mail.references.as_deref().unwrap_or_default()).map(|m| m.as_str().to_owned()).collect();
    let cc = addresses(mail.cc);
    let bcc = addresses(mail.bcc);
    SyncedMail {
        id: String::new(),
        folder,
        from,
        to: addresses(mail.to),
        cc: (!cc.is_empty()).then_some(cc),
        bcc: (!bcc.is_empty()).then_some(bcc),
        authentication,
        bounce,
        automated: sent_by_machine(&headers).then_some(true),
        subject: mail.subject,
        text: mail.text.unwrap_or_default(),
        html: Some(mail.html),
        at: iso_ms(mail.date.as_deref().and_then(date_parse).unwrap_or(now)),
        thread_id: None,
        message_id: bracketed(mail.message_id.as_deref()),
        in_reply_to: bracketed(mail.in_reply_to.as_deref()),
        references: (!references.is_empty()).then_some(references),
        ours: None,
    }
}

pub struct Outgoing<'a> {
    pub from: &'a str,
    pub message_id: String,
    mail: &'a OrderedMailboxSend,
    references: Vec<String>,
    now: i64,
}

impl<'a> Outgoing<'a> {
    pub fn new(mail: &'a OrderedMailboxSend, address: &'a str, now: i64) -> Self {
        let from = mail.from.as_deref().unwrap_or(address);
        let domain = from.split('@').nth(1).unwrap_or("mail.invalid");
        let message_id = format!("<{}@{domain}>", mail.ref_);
        let answers = mail.answers.as_ref();
        let mut references = answers.and_then(|a| a.references.clone()).unwrap_or_default();
        if let Some(id) = answers.and_then(|a| a.message_id.as_ref()).filter(|id| !id.is_empty()) {
            references.push(id.clone());
        }
        Self { from, message_id, mail, references, now }
    }

    pub fn build(&self, keep_bcc: bool) -> Result<Vec<u8>, Error> {
        let mail = self.mail;
        let content = OutgoingMail {
            from: self.from,
            from_name: mail.from_name.as_deref(),
            to: &mail.to,
            cc: mail.cc.as_deref().unwrap_or_default(),
            bcc: mail.bcc.as_deref().unwrap_or_default(),
            reply_to: mail.reply_to.as_deref(),
            subject: mail.subject.as_deref().unwrap_or_default(),
            text: &mail.body,
            html: mail.html.as_deref(),
            headers: mail.headers.iter().flatten().map(|(k, v)| (k.as_str(), v.as_str())).collect(),
            media: mail.media.iter().flatten().map(|m| OutgoingAttachment { file_name: &m.file_name, content_type: &m.content_type, content_base64: &m.content_base64 }).collect(),
        };
        let thread = MailThread {
            message_id: &self.message_id,
            in_reply_to: mail.answers.as_ref().and_then(|a| a.message_id.as_deref()),
            references: &self.references,
            date_ms: self.now,
            keep_bcc,
        };
        mime::build_mail(&content, &thread)
    }
}
