// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::{sync::Arc, time::Duration};

use rustls::pki_types::{CertificateDer, ServerName, pem::PemObject};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::time::timeout;

use super::{ImapError, ImapOptions, Result};

const MAX_LITERAL: usize = 64 * 1024 * 1024;
const MAX_RESPONSE: usize = 128 * 1024 * 1024;
pub(super) const SOCKET_TIMEOUT: Duration = Duration::from_secs(300);

trait Io: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Io for T {}

pub(super) struct Stream(BufReader<Box<dyn Io>>);

pub(super) struct Reply {
    pub line: String,
    literals: Vec<Vec<u8>>,
}

impl Reply {
    pub fn prefix(&self) -> (&str, &str, &str) {
        let mut parts = self.line.splitn(3, ' ');
        (
            parts.next().unwrap_or_default(),
            parts.next().unwrap_or_default(),
            parts.next().unwrap_or_default(),
        )
    }

    pub fn refusal(&self) -> ImapError {
        let (_, _, mut response) = self.prefix();
        let mut error = ImapError::new("CommandFailed", "Command failed");
        if let Some((code, rest)) = response.strip_prefix('[').and_then(|v| v.split_once(']')) {
            error.server_response_code = code.split_ascii_whitespace().next().map(str::to_ascii_uppercase);
            response = rest;
        }
        error.response_text = response.trim().to_owned();
        error
    }

    pub fn fields(&self) -> Fields<'_> {
        Fields { rest: self.line.as_str() }
    }

    pub fn data(&mut self, field: &str) -> Option<Vec<u8>> {
        if field == "NIL" {
            return None;
        }
        if let Some(index) = field.strip_prefix('\0') {
            return self.literals.get_mut(index.parse::<usize>().ok()?).map(std::mem::take);
        }
        Some(field.as_bytes().to_vec())
    }
}

pub(super) struct Fields<'a> {
    rest: &'a str,
}

impl Iterator for Fields<'_> {
    type Item = String;

    fn next(&mut self) -> Option<String> {
        let token = self.rest.trim_start_matches([' ', '\t']);
        if let Some(s) = token.strip_prefix('"') {
            let mut escaped = false;
            let mut value = String::new();
            for (offset, c) in s.char_indices() {
                if escaped {
                    value.push(c);
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == '"' {
                    self.rest = &s[offset + 1..];
                    return Some(value);
                } else {
                    value.push(c);
                }
            }
            self.rest = "";
            None
        } else if !token.is_empty() {
            let end = token.find([' ', '\t', '(', ')']).unwrap_or(token.len()).max(1);
            self.rest = &token[end..];
            Some(token[..end].to_owned())
        } else {
            None
        }
    }
}

impl Stream {
    pub async fn connect(options: &ImapOptions<'_>) -> Result<Self> {
        let stream = TcpStream::connect(options.address).await?;
        stream.set_nodelay(true)?;
        Ok(Self(BufReader::new(Box::new(stream))))
    }

    pub async fn secure(self, options: &ImapOptions<'_>) -> Result<Self> {
        if !self.0.buffer().is_empty() {
            return Err(ImapError::new(
                "STARTTLS_INJECTION",
                "Server sent data after the STARTTLS response and before the TLS handshake; possible plaintext-injection attack",
            ));
        }
        let name = match options.servername {
            Some(host) => ServerName::try_from(host.to_owned()).map_err(ImapError::tls)?,
            None => ServerName::IpAddress(options.address.ip().into()),
        };
        let mut roots = rustls::RootCertStore::empty();
        if let Some(raw) = options.ca {
            for cert in CertificateDer::pem_slice_iter(raw) {
                roots.add(cert.map_err(ImapError::tls)?).map_err(ImapError::tls)?;
            }
        } else {
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        }
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(ImapError::tls)?
            .with_root_certificates(roots)
            .with_no_client_auth();
        let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
        let stream = connector.connect(name, self.0.into_inner()).await.map_err(ImapError::tls)?;
        Ok(Self(BufReader::new(Box::new(stream))))
    }

    pub async fn send(&mut self, line: &[u8]) -> Result<()> {
        timeout(SOCKET_TIMEOUT, async {
            self.0.write_all(line).await?;
            self.0.write_all(b"\r\n").await?;
            self.0.flush().await?;
            Ok(())
        })
        .await
        .map_err(|_| ImapError::timeout())?
    }

    pub async fn readable(&mut self) -> Result<()> {
        if self.0.fill_buf().await?.is_empty() {
            Err(ImapError::closed())
        } else {
            Ok(())
        }
    }

    pub async fn receive(&mut self) -> Result<Reply> {
        timeout(SOCKET_TIMEOUT, self.read()).await.map_err(|_| ImapError::timeout())?
    }

    async fn read(&mut self) -> Result<Reply> {
        let mut line = String::new();
        let mut literals = Vec::new();
        let mut room = MAX_RESPONSE;
        let mut buf = Vec::new();
        loop {
            buf.clear();
            let count = (&mut self.0).take((room + 1) as u64).read_until(b'\n', &mut buf).await?;
            if count > room {
                return Err(ImapError::new("ResponseTooLarge", "IMAP response is too large"));
            }
            if !buf.ends_with(b"\n") {
                return Err(ImapError::closed());
            }
            if buf.contains(&0) {
                return Err(ImapError::protocol("Invalid IMAP response"));
            }
            room -= count;
            let text = String::from_utf8_lossy(&buf);
            let text = text.trim_end_matches(['\r', '\n']);
            let Some((start, len)) = text
                .strip_suffix('}')
                .and_then(|s| s.rsplit_once('{'))
                .filter(|(_, n)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            else {
                line.push_str(text);
                return Ok(Reply { line, literals });
            };
            let size = len
                .parse::<usize>()
                .ok()
                .filter(|&n| n <= room && n <= MAX_LITERAL)
                .ok_or_else(|| ImapError::new("LiteralTooLarge", "IMAP literal is too large"))?;
            if literals.len() >= 1024 {
                return Err(ImapError::protocol("Too many IMAP literals"));
            }
            line.push_str(start.strip_suffix('~').unwrap_or(start));
            line.push('\0');
            line.push_str(&literals.len().to_string());
            let mut bytes = Vec::new();
            if (&mut self.0).take(size as u64).read_to_end(&mut bytes).await? != size {
                return Err(ImapError::closed());
            }
            room -= size;
            literals.push(bytes);
        }
    }
}
