// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::error::Error;
use madops_base::front::log::report_error;
use madops_base::front::mime::{MailThread, OutgoingAttachment, OutgoingMail, build_mail};
use madops_base::front::smtp::{SmtpConnection, SmtpError, SmtpOptions, SmtpTls};
use madops_base::indexmap::IndexMap;
use madops_base::seams::engine::{LookupOptions, LookupResult, SendOptions, SendProvider, SendRequest, SendResult};
use madops_base::shared::js::{number, trim};
use madops_base::{Platform, params};
use regex::Regex;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;
use tokio::time::{Instant, timeout_at};

use crate::live::sent_lookup;

const OWN_HEADERS: &[&str] = &[
    "from",
    "sender",
    "to",
    "cc",
    "bcc",
    "reply-to",
    "subject",
    "message-id",
    "date",
    "mime-version",
    "content-type",
    "content-transfer-encoding",
    "return-path",
    "in-reply-to",
    "references",
    "authorization",
];
static TLS_ERROR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)STARTTLS|certificate|altnames|self[- ]signed").unwrap());

pub struct Smtp {
    platform: Platform,
    pub host: String,
    pub port: u16,
    tls: SmtpTls,
    auth: Option<(String, String)>,
    pub from: String,
    receipts: Mutex<IndexMap<String, (LookupResult, i64)>>,
}

fn refused(reason: impl Into<String>) -> SendResult {
    SendResult::Refused { reason: reason.into(), code: None }
}

fn unavailable(reason: impl Into<String>) -> SendResult {
    SendResult::Unavailable { retry_after_seconds: Some(60.), reason: Some(reason.into()) }
}

fn message_id(reference: &str, from: &str) -> String {
    static OTHER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^A-Za-z0-9!#$%&'*+/=?^_\x60{|}~.-]").unwrap());
    let part = OTHER.replace_all(reference, "-");
    let part = part.trim_matches('.');
    let domain = from.rsplit('@').next().unwrap_or_default();
    format!("<{}@{domain}>", if part.is_empty() { "mados" } else { part })
}

fn deadline_error(limit: i64) -> SmtpError {
    SmtpError { code: "TimedOut", response_code: None, response: None, message: format!("no answer within {limit} ms") }
}

impl Smtp {
    pub fn from_env(platform: &Platform) -> Result<Option<Self>, Error> {
        let set = |name: &str| platform.env(name).map(trim).filter(|s| !s.is_empty());
        let Some(host) = set("MADOS_SMTP_HOST") else {
            return Ok(None);
        };
        if !host.bytes().all(|b| b.is_ascii_alphanumeric() || b".:[]-".contains(&b)) {
            return Err(Error::other(format!("MADOS_SMTP_HOST is not a host name or address: {host}")));
        }
        let port = set("MADOS_SMTP_PORT")
            .map(|s| {
                let port = number(s);
                if !(1.0..=65535.).contains(&port) || port.fract() != 0. {
                    return Err(Error::other(format!("MADOS_SMTP_PORT is not a port: {s}")));
                }
                Ok(port as u16)
            })
            .transpose()?;
        let tls = match set("MADOS_SMTP_TLS").map(str::to_lowercase).as_deref() {
            Some("off") => SmtpTls::Off,
            Some("tls") => SmtpTls::Tls,
            None if port == Some(465) => SmtpTls::Tls,
            None | Some("starttls") => SmtpTls::StartTls,
            Some(text) => {
                return Err(Error::other(format!("MADOS_SMTP_TLS is starttls, tls or off, not {text}")));
            }
        };
        let port = port.unwrap_or(match tls {
            SmtpTls::Tls => 465,
            SmtpTls::Off => 25,
            SmtpTls::StartTls => 587,
        });
        let auth = match (set("MADOS_SMTP_USER"), platform.env("MADOS_SMTP_PASSWORD").filter(|s| !s.is_empty())) {
            (None, None) => None,
            (Some(user), Some(pass)) => Some((user.to_owned(), pass.to_owned())),
            _ => {
                return Err(Error::other("MADOS_SMTP_USER and MADOS_SMTP_PASSWORD are set together or not at all"));
            }
        };
        let from = set("MADOS_SMTP_FROM").ok_or_else(|| Error::other("MADOS_SMTP_FROM is not set: SMTP sends every email from that address, one your SMTP server sends from"))?;
        let valid = Regex::new(r#"^[^\s\u{feff}@<>"(),;:]+@[a-zA-Z0-9]([a-zA-Z0-9-]*[a-zA-Z0-9])?(\.[a-zA-Z0-9]([a-zA-Z0-9-]*[a-zA-Z0-9])?)*$"#).unwrap();
        if !valid.is_match(from) {
            return Err(Error::other(format!("MADOS_SMTP_FROM is not an email address: {from}")));
        }
        Ok(Some(Self { platform: platform.clone(), host: host.into(), port, tls, auth, from: from.to_lowercase(), receipts: Mutex::default() }))
    }

    async fn keep(&self, reference: &str, message_id: &str) -> Result<(), Error> {
        self.platform
            .database
            .system(|db| async move {
                db.query(
                    "INSERT INTO public.email_smtp_sends (ref, message_id, state) VALUES ($1, $2, 'sending')
                ON CONFLICT (ref) DO UPDATE SET message_id = EXCLUDED.message_id, state = 'sending', at = now()",
                    params![reference, message_id],
                )
                .await?;
                Ok(())
            })
            .await
    }

    async fn mark(&self, reference: &str, state: Option<&str>) {
        let result = self
            .platform
            .database
            .system(|db| async move {
                if let Some(state) = state {
                    db.query("UPDATE public.email_smtp_sends SET state = $2 WHERE ref = $1", params![reference, state]).await?;
                } else {
                    db.query("DELETE FROM public.email_smtp_sends WHERE ref = $1", params![reference]).await?;
                }
                Ok(())
            })
            .await;
        if let Err(error) = result {
            report_error("email.smtp", &error.to_string())
        }
    }

    fn remember(&self, reference: &str, result: LookupResult) {
        let now = self.platform.now();
        let mut receipts = self.receipts.lock().unwrap();
        let expired = receipts.values().take_while(|(_, at)| now - *at > 86_400_000).count();
        receipts.drain(..expired);
        receipts.shift_remove(reference);
        receipts.insert(reference.into(), (result, now));
    }

    fn compose(&self, r: &SendRequest, id: &str) -> Result<Vec<u8>, Error> {
        let chosen = trim(r.from.as_deref().unwrap_or_default()).to_lowercase();
        let reply_to = r
            .reply_to
            .as_deref()
            .filter(|a| !crate::ses::is_tracked_reply(a))
            .or_else(|| (!chosen.is_empty() && chosen != self.from && !chosen.starts_with("noreply@") && !chosen.starts_with("no-reply@")).then_some(chosen.as_str()));
        let headers = crate::live::headers_of(r)
            .filter_map(|(key, value)| {
                if key.is_empty() || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') || OWN_HEADERS.contains(&key.to_ascii_lowercase().as_str()) {
                    return None;
                }
                Some((key.as_str(), value.as_str()?))
            })
            .collect();
        let media = r.media.iter().flatten().map(|f| OutgoingAttachment { file_name: &f.file_name, content_type: &f.content_type, content_base64: &f.content_base64 }).collect();
        let mail = OutgoingMail {
            from: &self.from,
            from_name: r.from_name.as_deref(),
            to: &r.to,
            cc: r.cc.as_deref().unwrap_or_default(),
            bcc: &[],
            reply_to,
            subject: r.subject.as_deref().unwrap_or_default(),
            text: &r.body,
            html: r.html.as_deref(),
            headers,
            media,
        };
        build_mail(&mail, &MailThread { message_id: id, in_reply_to: None, references: &[], date_ms: self.platform.now(), keep_bcc: false })
    }

    fn outcome(&self, error: SmtpError, reference: &str, asked: bool, streamed: bool) -> SendResult {
        let SmtpError { response_code: reply, code, message: reason, .. } = error;
        let for_now = reply.is_some_and(|n| (400..500).contains(&n));
        if !for_now && (matches!(reply, Some(530 | 534 | 535)) || matches!(code, "EAUTH" | "ENOAUTH")) {
            report_error("email.smtp", &format!("the SMTP server refused our sign-in: {reason}"));
            return SendResult::Refused { reason: "our SMTP sign-in was not accepted".into(), code: Some(reply.map_or_else(|| code.into(), |n| n.to_string())) };
        }
        if !asked && (code == "ETLS" || TLS_ERROR.is_match(&reason)) {
            report_error("email.smtp", &format!("the SMTP server could not be reached securely: {reason}"));
            return unavailable(format!("The SMTP server could not be reached securely: {reason}"));
        }
        if let Some(reply) = reply.filter(|n| *n >= 400) {
            self.receipts.lock().unwrap().shift_remove(reference);
            if reply < 500 {
                return unavailable(format!("The SMTP server could not take it for now: {reason}"));
            }
            return SendResult::Refused { reason: format!("The SMTP server refused it: {reason}"), code: Some(reply.to_string()) };
        }
        if !asked {
            return if code == "TimedOut" { SendResult::NotWritten } else { unavailable(format!("The SMTP server could not be reached: {reason}")) };
        }
        if streamed { SendResult::Uncertain } else { unavailable(format!("The SMTP server stopped answering: {reason}")) }
    }
}

#[async_trait]
impl SendProvider for Smtp {
    fn timeout_ms(&self) -> Option<i64> {
        Some(30_000)
    }
    fn retry_without_receipt(&self) -> Option<bool> {
        Some(true)
    }

    async fn send(&self, r: &SendRequest, options: &SendOptions) -> Result<SendResult, Error> {
        if r.channel != "email" {
            return Ok(refused(format!("SMTP sends email, not {}.", r.channel)));
        }
        if !r.from.as_ref().is_some_and(|f| f.contains('@')) {
            return Ok(refused("Not sent: it names no sender address."));
        }
        if r.media.iter().flatten().any(|f| f.content_base64.is_empty()) {
            return Ok(refused("Not sent: an attachment carries no content."));
        }
        let reference = &r.reference;
        let id = message_id(reference, &self.from);
        let raw = match self.compose(r, &id) {
            Ok(bytes) => bytes,
            Err(error) => {
                report_error("email.smtp", &error.to_string());
                return Ok(refused(format!("Not sent: it could not be put together as an email: {error}")));
            }
        };
        let recipients = std::iter::once(&r.to).chain(r.cc.iter().flatten()).chain(r.bcc.iter().flatten()).cloned().collect::<Vec<_>>();
        let limit = (options.timeout_ms - 500).max(1000);
        let deadline = Instant::now() + Duration::from_millis(limit as u64);
        let connect = SmtpConnection::connect(SmtpOptions {
            host: &self.host,
            port: self.port,
            tls: self.tls,
            auth: self.auth.as_ref().map(|(user, pass)| (user.as_str(), pass.as_str())),
            ca: None,
            servername: None,
        });
        let connection = match timeout_at(deadline, connect).await.unwrap_or_else(|_| Err(deadline_error(limit))) {
            Ok(connection) => connection,
            Err(error) => return Ok(self.outcome(error, reference, false, false)),
        };
        if !(options.may_write)() {
            return Ok(SendResult::NotWritten);
        }
        let data = match timeout_at(deadline, connection.envelope(&self.from, &recipients)).await.unwrap_or_else(|_| Err(deadline_error(limit))) {
            Ok(data) => data,
            Err(error) => return Ok(self.outcome(error, reference, true, false)),
        };
        let mut keep = std::pin::pin!(self.keep(reference, &id));
        let mut pending = Some(data);
        let kept = match timeout_at(deadline, &mut keep).await {
            Ok(result) => result,
            Err(_) => {
                pending.take();
                keep.await
            }
        };
        if let Err(error) = kept {
            report_error("email.smtp", &error.to_string());
            return Ok(unavailable("Not sent: it could not be recorded before its content went."));
        }
        let Some(data) = pending else {
            self.mark(reference, None).await;
            return Ok(self.outcome(deadline_error(limit), reference, true, false));
        };
        let result = match timeout_at(deadline, data.send(&raw)).await.unwrap_or_else(|_| Err(deadline_error(limit))) {
            Ok(_) => SendResult::Sent { provider_id: Some(id.clone()), recipient: None },
            Err(error) => self.outcome(error, reference, true, true),
        };
        let state = match result {
            SendResult::Sent { .. } => {
                self.remember(reference, LookupResult::ProviderId(id.clone()));
                Some("taken")
            }
            SendResult::Uncertain => {
                self.remember(reference, LookupResult::Unknown);
                Some("uncertain")
            }
            _ => None,
        };
        self.mark(reference, state).await;
        Ok(result)
    }

    async fn lookup(&self, reference: &str, _: Option<&LookupOptions>) -> Result<LookupResult, Error> {
        if let Some((result, _)) = self.receipts.lock().unwrap().get(reference) {
            return Ok(result.clone());
        }
        let saved = self
            .platform
            .database
            .system(|db| async move {
                Ok(db.query("SELECT message_id, state FROM public.email_smtp_sends WHERE ref = $1", params![reference]).await?.into_iter().next())
            })
            .await;
        Ok(match saved {
            Ok(Some(row)) if row.string("state") == "taken" => LookupResult::ProviderId(row.string("message_id")),
            Ok(Some(_)) => LookupResult::Unknown,
            Err(_) => LookupResult::Null,
            Ok(None) => sent_lookup(&self.platform, reference).await,
        })
    }
}
