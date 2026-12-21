// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;
use std::time::Duration;

use base64::{Engine, engine::general_purpose::STANDARD};
use futures::FutureExt;
use hmac::{Hmac, KeyInit, Mac};
use madops_base_core::js::node_base64;
use md5::Md5;
use madops_base_shared::js::trim;
use rustls::pki_types::{CertificateDer, ServerName, pem::PemObject};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::time::timeout;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SmtpTls {
    StartTls,
    Tls,
    Off,
}

pub struct SmtpOptions<'a> {
    pub host: &'a str,
    pub port: u16,
    pub servername: Option<&'a str>,
    pub tls: SmtpTls,
    pub ca: Option<&'a [u8]>,
    pub auth: Option<(&'a str, &'a str)>,
}

#[derive(Clone, Debug)]
pub struct SmtpError {
    pub code: &'static str,
    pub response_code: Option<u16>,
    pub response: Option<String>,
    pub message: String,
}

impl SmtpError {
    fn new(code: &'static str, message: impl ToString) -> Self {
        Self {
            code,
            response_code: None,
            response: None,
            message: message.to_string(),
        }
    }

    fn tls(message: impl ToString) -> Self {
        Self::new("ETLS", message)
    }
}

impl From<std::io::Error> for SmtpError {
    fn from(err: std::io::Error) -> Self {
        Self::new("ESOCKET", err)
    }
}

impl std::fmt::Display for SmtpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SmtpError {}

struct Reply {
    status: u16,
    text: String,
}

impl Reply {
    fn ok(&self) -> bool {
        self.status / 100 == 2
    }

    fn error(self, code: &'static str, reason: &str) -> SmtpError {
        SmtpError {
            code,
            response_code: Some(self.status),
            message: format!("{reason}: {}", self.text),
            response: Some(self.text),
        }
    }
}

trait Wire: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Wire for T {}

pub struct SmtpConnection {
    socket: BufReader<Box<dyn Wire>>,
    capabilities: Vec<String>,
}

pub struct SmtpData(SmtpConnection);

const SOCKET_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_RESPONSE_SIZE: usize = 1024 * 1024;

impl SmtpConnection {
    pub async fn connect(options: SmtpOptions<'_>) -> Result<Self, SmtpError> {
        madops_base_core::outside::before_host(options.host).await;
        let mut connection = timeout(Duration::from_secs(30), async {
            let stream = TcpStream::connect((options.host, options.port)).await?;
            let out = Self {
                socket: BufReader::new(Box::new(stream)),
                capabilities: Vec::new(),
            };
            if options.tls == SmtpTls::Tls {
                out.secure(&options).await
            } else {
                Ok(out)
            }
        })
        .await
        .map_err(|_| SmtpError::new("ETIMEDOUT", "Connection timeout"))??;
        let greeting = timeout(Duration::from_secs(16), connection.reply())
            .await
            .map_err(|_| SmtpError::new("ETIMEDOUT", "Greeting never received"))??;
        if greeting.status != 220 {
            let message = format!("Invalid greeting. response={}", greeting.text);
            return Err(greeting.error("EPROTOCOL", &message));
        }
        let upgrade = options.tls == SmtpTls::StartTls;
        connection.hello(upgrade).await?;
        if upgrade {
            let reply = connection.command("STARTTLS").await?;
            if !reply.ok() {
                return Err(reply.error("ETLS", "Error upgrading connection with STARTTLS"));
            }
            connection = connection.secure(&options).await?;
            connection.hello(true).await?;
        }
        if let Some((user, pass)) = options.auth {
            connection.login(user, pass).await?;
        }
        Ok(connection)
    }

    async fn secure(self, options: &SmtpOptions<'_>) -> Result<Self, SmtpError> {
        let name = ServerName::try_from(options.servername.unwrap_or(options.host).to_owned()).map_err(SmtpError::tls)?;
        let mut roots = rustls::RootCertStore::empty();
        if let Some(ca) = options.ca {
            for der in CertificateDer::pem_slice_iter(ca) {
                roots.add(der.map_err(SmtpError::tls)?).map_err(SmtpError::tls)?;
            }
        } else {
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        }
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(SmtpError::tls)?
            .with_root_certificates(roots)
            .with_no_client_auth();
        let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
        let stream = timeout(SOCKET_TIMEOUT, connector.connect(name, self.socket.into_inner()))
            .await
            .map_err(|_| SmtpError::tls("TLS timeout"))?
            .map_err(SmtpError::tls)?;
        Ok(Self {
            socket: BufReader::new(Box::new(stream)),
            capabilities: Vec::new(),
        })
    }

    async fn reply(&mut self) -> Result<Reply, SmtpError> {
        let mut bytes = Vec::new();
        let mut limited = (&mut self.socket).take((MAX_RESPONSE_SIZE + 1) as u64);
        loop {
            let start = bytes.len();
            let got = timeout(SOCKET_TIMEOUT, limited.read_until(b'\n', &mut bytes))
                .await
                .map_err(|_| SmtpError::new("ETIMEDOUT", "Timeout"))??;
            if got == 0 {
                return Err(SmtpError::new("ECONNECTION", "The SMTP server closed the connection."));
            }
            if bytes.len() > MAX_RESPONSE_SIZE {
                return Err(SmtpError::new("EPROTOCOL", "SMTP response is too large"));
            }
            if bytes.get(start + 3) != Some(&b'-') {
                break;
            }
        }
        let text = String::from_utf8_lossy(&bytes).trim_end().replace("\r\n", "\n");
        let status = text
            .get(..3)
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| SmtpError::new("EPROTOCOL", "Invalid SMTP response"))?;
        Ok(Reply { status, text })
    }

    async fn send_bytes(&mut self, bytes: &[u8]) -> Result<(), SmtpError> {
        timeout(SOCKET_TIMEOUT, async {
            self.socket.write_all(bytes).await?;
            self.socket.flush().await
        })
        .await
        .map_err(|_| SmtpError::new("ETIMEDOUT", "Timeout"))??;
        Ok(())
    }

    async fn command(&mut self, line: &str) -> Result<Reply, SmtpError> {
        self.send_bytes(format!("{line}\r\n").as_bytes()).await?;
        self.reply().await
    }

    async fn hello(&mut self, require_tls: bool) -> Result<(), SmtpError> {
        let reply = self.command("EHLO [127.0.0.1]").await?;
        if reply.status == 421 || (!reply.ok() && require_tls) {
            let failure = if reply.status == 421 {
                "Server terminates connection"
            } else {
                "EHLO failed but HELO does not support required STARTTLS"
            };
            let message = format!("{failure}. response={}", reply.text);
            return Err(reply.error("ECONNECTION", &message));
        }
        if !reply.ok() {
            let reply = self.command("HELO [127.0.0.1]").await?;
            if !reply.ok() {
                let message = format!("Invalid HELO. response={}", reply.text);
                return Err(reply.error("EPROTOCOL", &message));
            }
        } else {
            self.capabilities = reply.text.lines().filter_map(|line| line.get(4..)).map(str::to_ascii_uppercase).collect();
        }
        Ok(())
    }

    async fn login(&mut self, user: &str, password: &str) -> Result<(), SmtpError> {
        let methods: Vec<&str> = self
            .capabilities
            .iter()
            .filter_map(|s| s.strip_prefix("AUTH ").or_else(|| s.strip_prefix("AUTH=")))
            .flat_map(|s| s.split([' ', '\t', '=']))
            .collect();
        let method = ["PLAIN", "LOGIN", "CRAM-MD5"].into_iter().find(|item| methods.contains(item)).unwrap_or("PLAIN");
        if user.is_empty() || password.is_empty() {
            return Err(SmtpError::new("EAUTH", format!("Missing credentials for \"{method}\"")));
        }
        if method == "CRAM-MD5" {
            let prompt = self.command("AUTH CRAM-MD5").await?;
            let challenge = prompt.text.strip_prefix("334").and_then(|part| part.strip_prefix(char::is_whitespace)).map(str::trim_start);
            let Some(challenge) = challenge.filter(|s| !s.is_empty() && !s.contains(['\r', '\n'])) else {
                return Err(prompt.error("EAUTH", "Invalid login sequence while waiting for server challenge string"));
            };
            let mut bytes = node_base64(challenge);
            for byte in &mut bytes {
                *byte &= 0x7f;
            }
            let mut mac = Hmac::<Md5>::new_from_slice(password.as_bytes()).expect("HMAC accepts any key length");
            mac.update(&bytes);
            let response = STANDARD.encode(format!("{user} {}", madops_base_identity::crypto::hex(&mac.finalize().into_bytes())));
            let reply = self.command(&response).await?;
            if !reply.text.strip_prefix("235").is_some_and(|part| part.starts_with(char::is_whitespace)) {
                return Err(reply.error("EAUTH", "Invalid login sequence while waiting for \"235\""));
            }
            return Ok(());
        }
        let mut reply = if method == "LOGIN" {
            let prompt = self.command("AUTH LOGIN").await?;
            if prompt.status != 334 {
                return Err(prompt.error("EAUTH", "Invalid login sequence while waiting for \"334 VXNlcm5hbWU6\""));
            }
            let prompt = self.command(&STANDARD.encode(user)).await?;
            if prompt.status != 334 {
                return Err(prompt.error("EAUTH", "Invalid login sequence while waiting for \"334 UGFzc3dvcmQ6\""));
            }
            self.command(&STANDARD.encode(password)).await?
        } else {
            let encoded = STANDARD.encode(format!("\0{user}\0{password}"));
            self.command(&format!("AUTH PLAIN {encoded}")).await?
        };
        if reply.status == 334 {
            reply = self.command("").await?;
        }
        if !reply.ok() {
            return Err(reply.error("EAUTH", "Invalid login"));
        }
        Ok(())
    }

    pub async fn envelope(mut self, from: &str, recipients: &[String]) -> Result<SmtpData, SmtpError> {
        let from = trim(from);
        if recipients.is_empty() {
            return Err(SmtpError::new("EENVELOPE", "No recipients defined"));
        }
        if from.contains(['\r', '\n', '<', '>']) {
            return Err(SmtpError::new("EENVELOPE", format!("Invalid sender {}", serde_json::Value::from(from))));
        }
        let mut utf8 = !from.is_ascii();
        for recipient in recipients {
            let address = trim(recipient);
            if address.is_empty() || address.contains(['\r', '\n', '<', '>']) {
                return Err(SmtpError::new(
                    "EENVELOPE",
                    format!("Invalid recipient {}", serde_json::Value::from(address)),
                ));
            }
            utf8 |= !address.is_ascii();
        }
        let arg = if utf8 && self.capabilities.iter().any(|s| s == "SMTPUTF8") {
            " SMTPUTF8"
        } else {
            ""
        };
        let mail = format!("MAIL FROM:<{from}>{arg}");
        let pipelined = self.capabilities.iter().any(|s| s == "PIPELINING");
        let rcpt = |s: &String| format!("RCPT TO:<{}>", trim(s));
        let reply = if pipelined {
            let lines = recipients.iter().map(rcpt).collect::<Vec<_>>().join("\r\n");
            self.command(&format!("{mail}\r\n{lines}\r\nDATA")).await?
        } else {
            self.command(&mail).await?
        };
        if !reply.ok() {
            let reason = if !arg.is_empty() && reply.status == 550 && !from.is_ascii() {
                "Internationalized mailbox name not allowed"
            } else {
                "Mail command failed"
            };
            return Err(reply.error("EENVELOPE", reason));
        }
        let mut accepted = false;
        let mut refused = None;
        for recipient in recipients {
            let reply = if pipelined {
                self.reply().await?
            } else {
                self.command(&rcpt(recipient)).await?
            };
            if reply.ok() {
                accepted = true;
            } else if refused.as_ref().is_none_or(|r: &Reply| r.status >= 500) {
                refused = Some(reply);
            }
        }
        if !accepted && let Some(reply) = refused {
            return Err(reply.error("EENVELOPE", "Can't send mail - all recipients were rejected"));
        }
        let reply = if pipelined { self.reply().await? } else { self.command("DATA").await? };
        if !matches!(reply.status / 100, 2 | 3) {
            return Err(reply.error("EENVELOPE", "Data command failed"));
        }
        Ok(SmtpData(self))
    }

    pub async fn quit(mut self) {
        let _ = self.send_bytes(b"QUIT\r\n").await;
    }
}

impl SmtpData {
    pub async fn send(mut self, raw: &[u8]) -> Result<String, SmtpError> {
        let mut out = Vec::with_capacity(raw.len() + 5);
        let mut line_start = true;
        let mut previous = None;
        for &byte in raw {
            if byte == b'\r' || byte == b'\n' {
                if !(byte == b'\n' && previous == Some(b'\r')) {
                    out.extend_from_slice(b"\r\n");
                }
                line_start = true;
            } else {
                if line_start && byte == b'.' {
                    out.push(b'.');
                }
                out.push(byte);
                line_start = false;
            }
            previous = Some(byte);
        }
        if !line_start || raw.is_empty() {
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(b".\r\n");
        self.0.send_bytes(&out).await?;
        let reply = self.0.reply().await?;
        if !reply.ok() {
            return Err(reply.error("EMESSAGE", "Message failed"));
        }
        let _ = self.0.quit().now_or_never();
        Ok(reply.text)
    }
}
