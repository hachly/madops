// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod folders;
mod wire;

use std::{collections::HashSet, future::Future, net::SocketAddr, time::Duration};

use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::DateTime;
use tokio::time::{sleep, timeout};

use folders::{mailbox, quoted};
use wire::{Reply, SOCKET_TIMEOUT, Stream};

type Result<T> = std::result::Result<T, ImapError>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ImapTls {
    Tls,
    StartTls,
    PlaintextLoopback,
}

pub struct ImapOptions<'a> {
    pub address: SocketAddr,
    pub servername: Option<&'a str>,
    pub tls: ImapTls,
    pub ca: Option<&'a [u8]>,
    pub username: &'a str,
    pub password: &'a str,
}

#[derive(Debug)]
pub struct ImapError {
    pub code: &'static str,
    pub server_response_code: Option<String>,
    pub response_text: String,
    pub message: String,
    pub authentication_failed: bool,
}

impl std::fmt::Display for ImapError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if !self.response_text.is_empty() {
            write!(f, "{} ", self.response_text)?;
        }
        f.write_str(&self.message)
    }
}

impl std::error::Error for ImapError {}

impl From<std::io::Error> for ImapError {
    fn from(error: std::io::Error) -> Self {
        use std::io::ErrorKind;
        let code = match error.kind() {
            ErrorKind::ConnectionRefused => "ECONNREFUSED",
            ErrorKind::ConnectionReset => "ECONNRESET",
            ErrorKind::BrokenPipe => "EPIPE",
            ErrorKind::TimedOut => "ETIMEDOUT",
            ErrorKind::HostUnreachable => "EHOSTUNREACH",
            ErrorKind::NetworkUnreachable => "ENETUNREACH",
            _ => "NoConnection",
        };
        Self::new(code, error)
    }
}

impl ImapError {
    fn new(code: &'static str, message: impl ToString) -> Self {
        Self {
            code,
            message: message.to_string(),
            response_text: String::new(),
            server_response_code: None,
            authentication_failed: false,
        }
    }
    fn closed() -> Self {
        Self::new("NoConnection", "Connection not available")
    }
    fn protocol(reason: &str) -> Self {
        Self::new("InvalidResponse", reason)
    }
    fn timeout() -> Self {
        Self::new("ETIMEOUT", "Socket timeout")
    }
    fn tls(reason: impl ToString) -> Self {
        Self::new("ERR_TLS_HANDSHAKE", reason)
    }
    fn throttle_delay(&self) -> Option<u64> {
        let text = self.response_text.to_ascii_lowercase();
        if !text.contains("request is throttled") {
            return None;
        }
        let (_, value) = text.split_once("backoff time")?;
        let digits = value.trim_start_matches(|c: char| c == ':' || c == '=' || c.is_ascii_whitespace());
        if value.len() == digits.len() {
            return None;
        }
        digits.split(|c: char| !c.is_ascii_digit()).next()?.parse::<u64>().ok().filter(|&n| n > 0)
    }
    fn authentication(mut self) -> Self {
        self.authentication_failed = self.code == "CommandFailed" || self.code == "AuthenticationFailure";
        self
    }
}

#[derive(Clone, Debug, Default)]
pub struct MailboxStatus {
    pub path: String,
    pub uid_validity: Option<u32>,
    pub uid_next: Option<u32>,
    pub exists: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct FolderCursor {
    pub validity: String,
    pub uid: u32,
    pub since_ms: Option<i64>,
}

pub struct ImapMessage {
    pub uid: u32,
    pub internal_date_ms: Option<i64>,
    pub source: Option<Vec<u8>>,
}

pub struct FolderPull {
    pub messages: Vec<ImapMessage>,
    pub state: FolderCursor,
    pub more: bool,
}

pub struct ImapConnection {
    stream: Stream,
    capabilities: HashSet<String>,
    selected: Option<MailboxStatus>,
    exists_changed: bool,
    sent_path: Option<Option<String>>,
    last_tag: u64,
}

impl ImapConnection {
    pub async fn connect(options: ImapOptions<'_>) -> Result<Self> {
        if options.tls == ImapTls::PlaintextLoopback && !options.address.ip().is_loopback() {
            return Err(ImapError::tls("Server does not support STARTTLS"));
        }
        madops_base_core::outside::before_host(options.servername.unwrap_or(&options.address.ip().to_string())).await;
        let stream = timeout(Duration::from_secs(30), async {
            let stream = Stream::connect(&options).await?;
            if options.tls == ImapTls::Tls {
                stream.secure(&options).await
            } else {
                Ok(stream)
            }
        })
        .await
        .map_err(|_| ImapError::new("CONNECT_TIMEOUT", "Connection timeout"))??;
        let mut client = Self {
            stream,
            capabilities: HashSet::new(),
            selected: None,
            exists_changed: false,
            sent_path: None,
            last_tag: 0,
        };
        let greeting = timeout(Duration::from_secs(16), client.stream.receive())
            .await
            .map_err(|_| ImapError::new("GREETING_TIMEOUT", "Greeting never received"))??;
        let (tag, status, _) = greeting.prefix();
        let authorized = status.eq_ignore_ascii_case("PREAUTH");
        if tag != "*" || (!authorized && !status.eq_ignore_ascii_case("OK")) {
            return Err(greeting.refusal());
        }
        if options.tls == ImapTls::StartTls && authorized {
            return Err(ImapError::tls("STARTTLS is not possible after a PREAUTH greeting"));
        }
        client.capability().await?;
        if options.tls == ImapTls::StartTls {
            if !client.has("STARTTLS") || client.command("STARTTLS", |_| Ok(())).await.is_err() {
                return Err(ImapError::tls("Server does not support STARTTLS"));
            }
            client.stream = timeout(Duration::from_secs(30), client.stream.secure(&options))
                .await
                .map_err(|_| ImapError::tls("STARTTLS timeout"))??;
            client.capability().await?;
        }
        if !authorized {
            client.login(options.username, options.password).await.map_err(ImapError::authentication)?;
            client.capability().await?;
        }
        Ok(client)
    }

    fn has(&self, capability: &str) -> bool {
        self.capabilities.contains(capability)
    }

    async fn capability(&mut self) -> Result<()> {
        let mut caps = HashSet::new();
        self.command("CAPABILITY", |reply| {
            let (_, kind, values) = reply.prefix();
            if kind.eq_ignore_ascii_case("CAPABILITY") {
                caps.extend(values.split_ascii_whitespace().map(str::to_ascii_uppercase));
            }
            Ok(())
        })
        .await?;
        self.capabilities = caps;
        Ok(())
    }

    async fn login(&mut self, user: &str, pass: &str) -> Result<()> {
        if pass.is_empty() {
            return Err(ImapError::new("AuthenticationFailure", "No password configured"));
        }
        let plain = self.has("AUTH=PLAIN");
        if user.contains(['/', '\\']) || !(plain || self.has("AUTH=LOGIN")) {
            if self.has("LOGINDISABLED") {
                return Err(ImapError::new("AuthenticationFailure", "Login is disabled"));
            }
            return self.command(&format!("LOGIN {} {}", quoted(user)?, quoted(pass)?), |_| Ok(())).await;
        }
        let tag = self.start(if plain { "AUTHENTICATE PLAIN" } else { "AUTHENTICATE LOGIN" }).await?;
        let challenge = self.continuation(&tag).await?;
        if plain {
            self.stream.send(STANDARD.encode(format!("\0{user}\0{pass}")).as_bytes()).await?;
        } else {
            let prompt = |s: &str| {
                String::from_utf8_lossy(&STANDARD.decode(s).unwrap_or_default())
                    .trim_end_matches([':', '\0'])
                    .to_ascii_lowercase()
            };
            if !matches!(prompt(&challenge).as_str(), "username" | "user name" | "") {
                return self.cancel_auth(&tag).await;
            }
            self.stream.send(STANDARD.encode(user).as_bytes()).await?;
            if prompt(&self.continuation(&tag).await?) != "password" {
                return self.cancel_auth(&tag).await;
            }
            self.stream.send(STANDARD.encode(pass).as_bytes()).await?;
        }
        self.finish(&tag, |_| Ok(())).await
    }

    async fn cancel_auth(&mut self, tag: &str) -> Result<()> {
        self.stream.send(b"*").await?;
        self.finish(tag, |_| Ok(())).await?;
        Err(ImapError::protocol("Invalid authentication challenge"))
    }

    async fn start(&mut self, line: &str) -> Result<String> {
        self.last_tag += 1;
        let tag = format!("A{:X}", self.last_tag);
        self.stream.send(format!("{tag} {line}").as_bytes()).await?;
        Ok(tag)
    }

    async fn next(&mut self, tag: &str) -> Result<Option<Reply>> {
        let reply = self.stream.receive().await?;
        let (prefix, kind, rest) = reply.prefix();
        if prefix == tag {
            if kind.eq_ignore_ascii_case("OK") {
                return Ok(None);
            }
            if kind.eq_ignore_ascii_case("NO") || kind.eq_ignore_ascii_case("BAD") {
                let mut err = reply.refusal();
                if let Some(delay) = err.throttle_delay() {
                    err.code = "ETHROTTLE";
                    sleep(Duration::from_millis(delay.min(150_000))).await;
                }
                return Err(err);
            }
            return Err(ImapError::protocol("Invalid tagged IMAP status"));
        }
        if prefix == "+" {
            return Ok(Some(reply));
        }
        if prefix != "*" {
            return Err(ImapError::protocol("Invalid IMAP tag"));
        }
        if kind.eq_ignore_ascii_case("BYE") {
            let mut err = reply.refusal();
            err.code = "NoConnection";
            return Err(err);
        }
        if let Some(selected) = self.selected.as_mut() {
            if rest.eq_ignore_ascii_case("EXISTS")
                && let Ok(count) = kind.parse()
            {
                self.exists_changed |= selected.exists != Some(count);
                selected.exists = Some(count);
            } else if rest.eq_ignore_ascii_case("EXPUNGE") {
                selected.exists = selected.exists.map(|n| n.saturating_sub(1));
            }
        }
        Ok(Some(reply))
    }

    async fn continuation(&mut self, tag: &str) -> Result<String> {
        while let Some(reply) = self.next(tag).await? {
            if let Some(data) = reply.line.strip_prefix('+') {
                return Ok(data.trim().to_owned());
            }
        }
        Err(ImapError::protocol("Missing IMAP continuation"))
    }

    async fn finish(&mut self, tag: &str, mut untagged: impl FnMut(Reply) -> Result<()>) -> Result<()> {
        while let Some(reply) = self.next(tag).await? {
            if reply.line.starts_with('+') {
                return Err(ImapError::protocol("Unexpected IMAP continuation"));
            }
            untagged(reply)?;
        }
        Ok(())
    }

    async fn command(&mut self, command: &str, untagged: impl FnMut(Reply) -> Result<()>) -> Result<()> {
        let tag = self.start(command).await?;
        self.finish(&tag, untagged).await
    }

    fn utf8(&self) -> bool {
        self.has("IMAP4REV2")
    }
    fn path(&self, folder: &str) -> Result<String> {
        mailbox(folder, self.utf8())
    }

    pub async fn sent(&mut self) -> Result<Option<String>> {
        if let Some(path) = &self.sent_path {
            return Ok(path.clone());
        }
        let mut best = folders::Sent::default();
        let utf8 = self.utf8();
        let special = self.has("SPECIAL-USE") || self.has("XLIST") || utf8;
        let verb = if self.has("XLIST") && !self.has("SPECIAL-USE") { "XLIST" } else { "LIST" };
        self.command(&format!("{verb} \"\" \"*\""), |reply| {
            if reply.prefix().1.eq_ignore_ascii_case(verb) {
                best.consider(reply, utf8, special);
            }
            Ok(())
        })
        .await?;
        let path = best.path();
        self.sent_path = Some(path.clone());
        Ok(path)
    }

    pub async fn select(&mut self, path: &str) -> Result<MailboxStatus> {
        if let Some(selected) = self.selected.as_ref().filter(|s| s.path == path) {
            return Ok(selected.clone());
        }
        let command = format!("SELECT {}", self.path(path)?);
        let mut status = MailboxStatus {
            path: path.to_owned(),
            ..Default::default()
        };
        self.selected = None;
        self.command(&command, |reply| {
            let (_, kind, rest) = reply.prefix();
            if rest.eq_ignore_ascii_case("EXISTS") {
                status.exists = kind.parse().ok();
            }
            if kind.eq_ignore_ascii_case("OK")
                && let Some((code, value)) = rest
                    .strip_prefix('[')
                    .and_then(|s| s.split_once(']'))
                    .and_then(|(pair, _)| pair.split_once(' '))
            {
                match code.to_ascii_uppercase().as_str() {
                    "UIDVALIDITY" => status.uid_validity = value.parse().ok(),
                    "UIDNEXT" => status.uid_next = value.parse().ok(),
                    _ => {}
                }
            }
            Ok(())
        })
        .await?;
        self.selected = Some(status.clone());
        Ok(status)
    }

    pub async fn status(&mut self, path: &str) -> Result<MailboxStatus> {
        if path == "INBOX"
            && let Some(selected) = self.selected.as_ref().filter(|s| s.path == path)
        {
            return Ok(selected.clone());
        }
        let mut status = MailboxStatus {
            path: path.to_owned(),
            ..Default::default()
        };
        self.command(&format!("STATUS {} (UIDNEXT UIDVALIDITY)", self.path(path)?), |reply| {
            if reply.prefix().1.eq_ignore_ascii_case("STATUS") {
                let mut fields = reply.fields().skip(4);
                while let (Some(key), Some(value)) = (fields.next(), fields.next()) {
                    match key.to_ascii_uppercase().as_str() {
                        "UIDVALIDITY" => status.uid_validity = value.parse().ok(),
                        "UIDNEXT" => status.uid_next = value.parse().ok(),
                        _ => {}
                    }
                }
            }
            Ok(())
        })
        .await?;
        Ok(status)
    }

    async fn search(&mut self, after: u32, since: Option<i64>) -> Result<Vec<u32>> {
        const MAX_RESULTS: usize = 1 << 24;
        let mut query = format!("UID SEARCH UID {}:*", u64::from(after) + 1);
        if let Some(ms) = since {
            let date = DateTime::from_timestamp_millis(ms).ok_or_else(|| ImapError::protocol("Invalid date"))?;
            query.push_str(&format!(" SINCE {}", date.format("%d-%b-%Y")));
        }
        let mut expanded = self.selected.as_ref().and_then(|s| s.exists).unwrap_or_default() as usize;
        let mut found = Vec::new();
        let answer = self
            .command(&query, |reply| {
                let (_, kind, values) = reply.prefix();
                if kind.eq_ignore_ascii_case("SEARCH") {
                    found.extend(
                        values
                            .split_ascii_whitespace()
                            .filter_map(|s| s.parse::<u32>().ok())
                            .take(MAX_RESULTS - found.len()),
                    );
                } else if kind.eq_ignore_ascii_case("ESEARCH") {
                    let mut fields = values.split_ascii_whitespace();
                    if fields.any(|s| s.eq_ignore_ascii_case("ALL"))
                        && let Some(set) = fields.next()
                    {
                        for part in set.split(',') {
                            let (a, b) = part.split_once(':').unwrap_or((part, part));
                            if let (Ok(a), Ok(b)) = (a.parse::<u32>(), b.parse::<u32>())
                                && a > 0
                                && b > 0
                            {
                                let count = expanded.min(MAX_RESULTS - found.len()).min(a.abs_diff(b) as usize + 1);
                                found.extend((a.min(b)..=a.max(b)).take(count));
                                expanded -= count;
                            }
                        }
                    }
                }
                Ok(())
            })
            .await;
        if let Err(err) = answer {
            if err.code == "CommandFailed" {
                return Ok(Vec::new());
            }
            return Err(err);
        }
        found.retain(|&uid| uid > after);
        found.sort_unstable();
        found.dedup();
        Ok(found)
    }

    async fn fetch(&mut self, uids: &[u32], messages: &mut Vec<ImapMessage>) -> Result<()> {
        let start = messages.len();
        for attempt in 0..4 {
            match self.fetch_once(uids, messages).await {
                Err(err) if err.code == "ETHROTTLE" && attempt < 3 => {
                    let delay = err.throttle_delay().unwrap_or_default();
                    let remaining = delay.max(1000 << attempt) - delay.min(150_000);
                    messages.truncate(start);
                    sleep(Duration::from_millis(remaining.min(300_000))).await;
                }
                result => return result,
            }
        }
        unreachable!()
    }

    async fn fetch_once(&mut self, uids: &[u32], messages: &mut Vec<ImapMessage>) -> Result<()> {
        let start = messages.len();
        let set = uids.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
        let result = self
            .command(&format!("UID FETCH {set} (UID INTERNALDATE BODY.PEEK[])"), |mut reply| {
                if !reply
                    .prefix()
                    .2
                    .split_ascii_whitespace()
                    .next()
                    .is_some_and(|s| s.eq_ignore_ascii_case("FETCH"))
                {
                    return Ok(());
                }
                let mut fields = reply.fields().skip(4);
                let mut uid = None;
                let mut internal_date_ms = None;
                let mut data = None;
                while let Some(field) = fields.next() {
                    match field.to_ascii_uppercase().as_str() {
                        "UID" => uid = fields.next().and_then(|s| s.parse::<u32>().ok()),
                        "INTERNALDATE" => {
                            internal_date_ms = fields
                                .next()
                                .and_then(|s| DateTime::parse_from_str(s.trim(), "%e-%b-%Y %H:%M:%S %z").ok())
                                .map(|v| v.timestamp_millis())
                        }
                        "BODY[]" | "RFC822" => data = fields.next(),
                        _ => {}
                    }
                }
                if let Some(uid) = uid.filter(|n| uids.contains(n)) {
                    if messages.len() - start >= 1_000_000 {
                        return Err(ImapError::new("TooManyResponses", "FETCH returned more than 1000000 messages"));
                    }
                    let source = data.and_then(|field| reply.data(&field));
                    messages.push(ImapMessage { uid, internal_date_ms, source });
                }
                Ok(())
            })
            .await;
        if let Some(selected) = &mut self.selected
            && let Some(uid) = messages[start..].iter().map(|m| m.uid).max()
        {
            selected.uid_next = Some(selected.uid_next.unwrap_or_default().max(uid.saturating_add(1)));
        }
        match result {
            Err(err) if err.code == "CommandFailed" && err.response_text.contains("Some of the requested messages no longer exist") => Ok(()),
            other => other,
        }
    }

    pub async fn pull(&mut self, path: &str, cursor: Option<&FolderCursor>, room: usize, since_fresh_ms: i64) -> Result<FolderPull> {
        let status = self.select(path).await?;
        let validity = status.uid_validity.map_or_else(|| "undefined".into(), |n| n.to_string());
        let previous = cursor.filter(|c| c.validity == validity);
        let uid = previous.map_or(0, |c| c.uid);
        let since = previous.map_or(Some(since_fresh_ms), |c| c.since_ms);
        let uids = self.search(uid, since).await?;
        let top = status.uid_next.unwrap_or(1).saturating_sub(1).max(*uids.last().unwrap_or(&0));
        let take = &uids[..room.min(uids.len())];
        let more = take.len() < uids.len();
        let mut messages = Vec::new();
        for chunk in take.chunks(50) {
            self.fetch(chunk, &mut messages).await?;
        }
        messages.retain(|message| !matches!((since,message.internal_date_ms),(Some(start),Some(at)) if at<start));
        messages.sort_by_key(|message| message.uid);
        let state = FolderCursor {
            validity,
            uid: if more { take.last().copied().unwrap_or(uid) } else { uid.max(top) },
            since_ms: if more { since } else { None },
        };
        Ok(FolderPull { messages, state, more })
    }

    pub async fn append_sent(&mut self, path: &str, raw: &[u8], date_ms: i64) -> Result<()> {
        let date = DateTime::from_timestamp_millis(date_ms).ok_or_else(|| ImapError::protocol("Invalid date"))?;
        let limit = self.capabilities.iter().find_map(|cap| cap.strip_prefix("APPENDLIMIT=")?.parse::<usize>().ok());
        if let Some(size) = limit.filter(|&max| raw.len() > max) {
            let mut err = ImapError::new("AppendLimit", format!("Message content too big for APPENDLIMIT={size}"));
            err.server_response_code = Some("APPENDLIMIT".into());
            return Err(err);
        }
        let binary = if self.has("BINARY") && raw.contains(&0) { "~" } else { "" };
        let tag = self
            .start(&format!(
                "APPEND {} (\\Seen) \"{}\" {binary}{{{}}}",
                self.path(path)?,
                date.format("%d-%b-%Y %H:%M:%S +0000"),
                raw.len()
            ))
            .await?;
        self.continuation(&tag).await?;
        self.stream.send(raw).await?;
        self.finish(&tag, |_| Ok(())).await
    }

    pub async fn idle_until(&mut self, stop: impl Future<Output = ()>) -> Result<bool> {
        self.select("INBOX").await?;
        if std::mem::take(&mut self.exists_changed) {
            return Ok(true);
        }
        tokio::pin!(stop);
        tokio::select! {
            _=&mut stop=>return Ok(false),
            _=sleep(Duration::from_secs(1))=>{}
        }
        loop {
            if !self.has("IDLE") && !self.utf8() {
                self.command("NOOP", |_| Ok(())).await?;
                if std::mem::take(&mut self.exists_changed) {
                    return Ok(true);
                }
                tokio::select! {
                    _=&mut stop=>return Ok(false),
                    _=sleep(Duration::from_secs(120))=>continue,
                }
            }
            let tag = self.start("IDLE").await?;
            self.continuation(&tag).await?;
            let mut stopped = false;
            let mut complete = false;
            while !self.exists_changed {
                tokio::select! {
                    _=&mut stop=>{ stopped=true;break; }
                    ready=timeout(SOCKET_TIMEOUT,self.stream.readable())=>{
                        match ready {
                            Ok(result)=>result?,
                            Err(_)=>break,
                        }
                        if self.next(&tag).await?.is_none(){ complete=true;break; }
                    }
                }
            }
            if !complete {
                self.stream.send(b"DONE").await?;
                self.finish(&tag, |_| Ok(())).await?;
            }
            if stopped || self.exists_changed {
                return Ok(std::mem::take(&mut self.exists_changed));
            }
            self.command("NOOP", |_| Ok(())).await?;
        }
    }

    pub async fn logout(mut self) {
        let _ = timeout(Duration::from_secs(10), self.command("LOGOUT", |_| Ok(()))).await;
    }
}
