// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{HeaderValue, Method as HttpMethod, Request as HttpRequest, Response};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use hmac::{Hmac, KeyInit, Mac};
use madops_base::Platform;
use madops_base::db::Database;
use madops_base::error::Error;
use madops_base::front::routes::via_api;
use madops_base::front::start::whatwg_url;
use madops_base::front::{Answer, Incoming};
use madops_base::js::node_base64;
use madops_base::json::stringify;
use madops_base::kit::find_provider_connection;
use madops_base::record::invalid;
use madops_base::seams::code_runtime::{Network, NetworkRequest, NetworkResponse, ReachError, internet_network};
use madops_base::seams::declared::{Done, Nothing};
use madops_base::seams::declared::conversations::{ChannelError, ChannelMedia, ChannelProvider, ConnectOptions, ConnectResult, Connected, ConnectedAccount, MediaAsk, ReactAsk};
use madops_base::seams::declared::media::ImageSizes;
use madops_base::seams::engine::{LookupOptions, LookupResult, SendOptions, SendProvider, SendRequest, SendResult};
use madops_base::seams::networks::{Call, CallError, Caller, Method, caller_for, obj, str as text};
use madops_base::shared::js::trim;
use regex::Regex;
use serde_json::{Map, Value, json};
use sha2::Sha256;

use crate::util::{Row, get, s};

const HOST: &str = "api.telegram.org";
const DOWNLOAD_LIMIT: f64 = 20.0 * 1024.0 * 1024.0;
pub const TELEGRAM_PATH: &str = "/hooks/telegram";
const RECEIVE_PATH: &str = "/conversations/events/receive";
const SECRET_HEADER: &str = "x-telegram-bot-api-secret-token";

static TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([0-9]+):[a-zA-Z0-9_-]+$").expect("token pattern"));

fn status_only(status: u16) -> Answer {
    Response::builder().status(status).body(Body::empty()).unwrap_or_default()
}

pub async fn telegram_update(platform: Platform, request: Incoming) -> Answer {
    let bot = request.url.path().rsplit('/').next().unwrap_or_default().to_owned();
    let secret = request.headers.get(SECRET_HEADER).cloned();
    let Some(secret) = secret.filter(|value| !value.as_bytes().is_empty()) else {
        return status_only(401);
    };
    if bot.is_empty() || !bot.bytes().all(|b| b.is_ascii_digit()) {
        return status_only(401);
    }
    let raw = String::from_utf8_lossy(request.body.as_deref().unwrap_or_default()).into_owned();
    let payload = raw.strip_prefix('\u{feff}').map(str::to_owned).unwrap_or(raw);
    let body = stringify(&json!({ "provider": "telegram", "connection": bot, "payload": payload }));
    let answer = deliver(&platform, RECEIVE_PATH, body, vec![(SECRET_HEADER, secret)]).await;
    status_only(answer.status().as_u16())
}

pub async fn deliver(platform: &Platform, path: &str, body: String, headers: Vec<(&'static str, HeaderValue)>) -> Answer {
    let Ok(settings) = platform.settings() else {
        return status_only(500);
    };
    let target = format!("{}{path}", settings.hook_base.trim_end_matches('/'));
    let mut delivery = HttpRequest::builder().method(HttpMethod::POST).uri(target).header("content-type", "application/json");
    for (name, value) in headers {
        delivery = delivery.header(name, value);
    }
    let Ok(delivery) = delivery.body(Body::from(body)) else {
        return status_only(500);
    };
    via_api(&platform.seams)(delivery).await
}

fn authority_of(href: &str) -> Option<&str> {
    let after = href.find("://")? + 3;
    let rest = &href[after..];
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    Some(&href[..after + end])
}

pub fn hook_host(hook_base: &str) -> Option<String> {
    let parsed = whatwg_url(hook_base)?;
    let origin = authority_of(&parsed.href)?;
    let authority = &origin[origin.find("://")? + 3..];
    Some(authority.rsplit('@').next().unwrap_or(authority).to_owned())
}

fn form_encoded(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        match byte {
            b'*' | b'-' | b'.' | b'_' | b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z' => out.push(byte as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn js_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) => "null".to_owned(),
        Some(Value::Array(items)) => items.iter().map(|item| if item.is_null() { String::new() } else { js_string(Some(item)) }).collect::<Vec<_>>().join(","),
        Some(Value::Object(_)) => "[object Object]".to_owned(),
        Some(other) => stringify(other),
    }
}

fn js_number(value: Option<&Value>) -> f64 {
    match value {
        None => f64::NAN,
        Some(Value::Null) => 0.0,
        Some(Value::Bool(b)) => f64::from(u8::from(*b)),
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(s)) => {
            let t = trim(s);
            if t.is_empty() { 0.0 } else { madops_base::z::string_to_number(t) }
        }
        Some(_) => f64::NAN,
    }
}

enum Failure {
    Unreached(String),
    Refused(String),
}

impl Failure {
    fn message(&self) -> &str {
        match self {
            Self::Unreached(message) | Self::Refused(message) => message,
        }
    }
}

impl From<Failure> for Error {
    fn from(failure: Failure) -> Self {
        Error::other(failure.message().to_owned())
    }
}

fn endpoint(token: &str, method: &str) -> String {
    format!("https://{HOST}/bot{token}/{method}")
}

fn caller(platform: &Platform) -> Result<Caller, Error> {
    Ok(caller_for(internet_network(&platform.seams)?, &[HOST]))
}

async fn ask(call: &Caller, token: &str, method: &str, body: Value) -> Result<Value, Failure> {
    let answer = call(Call { json: Some(body), ..Call::new(Method::Post, endpoint(token, method)) }).await.ok();
    let parsed = answer.as_ref().map(|a| a.json()).unwrap_or(Value::Null);
    let body = obj(&parsed);
    let Some(answer) = answer else {
        return Err(Failure::Unreached(format!("Telegram did not answer {method}.")));
    };
    if answer.status >= 500 || (answer.status == 200 && !body.get("ok").is_some_and(Value::is_boolean)) {
        return Err(Failure::Unreached(format!("Telegram did not answer {method}.")));
    }
    if answer.status == 401 {
        return Err(Failure::Refused("Telegram rejected this token. Reconnect the bot with its current token from BotFather.".to_owned()));
    }
    if answer.status != 200 || body.get("ok") != Some(&Value::Bool(true)) {
        return Err(Failure::Refused(format!("Telegram refused {method} (HTTP {}).", answer.status)));
    }
    Ok(body.get("result").cloned().unwrap_or(Value::Null))
}

fn hook_origin(platform: &Platform) -> Result<String, Error> {
    let base = whatwg_url(&platform.settings()?.hook_base).ok_or_else(|| Error::other("Invalid URL"))?;
    Ok(authority_of(&base.href).ok_or_else(|| Error::other("Invalid URL"))?.to_owned())
}

fn own_hook(platform: &Platform, token: &str) -> Result<Option<String>, Error> {
    let Some(bot) = TOKEN.captures(token).and_then(|c| c.get(1)) else { return Ok(None) };
    Ok(Some(format!("{}{TELEGRAM_PATH}/{}", hook_origin(platform)?, bot.as_str())))
}

pub async fn read_webhook(platform: &Platform, token: &str) -> Result<Value, ChannelError> {
    let Some(ours) = own_hook(platform, token)? else { return Ok(Value::Null) };
    let answer = caller(platform)?(Call { json: Some(json!({})), ..Call::new(Method::Post, endpoint(token, "getWebhookInfo")) }).await;
    let answer = answer.map_err(|_| Error::other("Telegram did not answer getWebhookInfo."))?;
    let parsed = answer.json();
    match (answer.status, obj(&parsed).get("result").and_then(|info| info.get("url")).and_then(Value::as_str)) {
        (401, _) => Ok(json!({ "status": "revoked", "reason": "Telegram no longer accepts this bot's token." })),
        (200, Some(url)) if url.split('?').next() == Some(ours.as_str()) => Ok(json!({ "status": "healthy", "reason": null })),
        (200, Some(url)) => {
            let reason = whatwg_url(url).map_or_else(|| "Telegram no longer sends this bot's messages here.".to_owned(), |url| format!("This bot's messages go to {} now, not here.", url.hostname));
            Ok(json!({ "status": "healthy", "reason": reason }))
        }
        (status, _) => Err(Error::other(format!("Telegram refused getWebhookInfo (HTTP {status}).")).into()),
    }
}

pub async fn tell_webhook(platform: &Platform, account: &Row, told: &Value) -> Result<(), ChannelError> {
    if told.is_null() || (told["status"] == *get(account, "status") && told["reason"] == *get(account, "status_reason")) {
        return Ok(());
    }
    let bot = s(account, "external_id");
    let db = Database::borrow(&platform.database.app).await.map_err(Error::from)?;
    let secret = find_provider_connection(&db, "telegram", &bot).await?.and_then(|c| c.secrets.into_iter().next());
    let Some(secret) = secret.and_then(|secret| HeaderValue::from_str(&secret).ok()) else { return Ok(()) };
    let payload = stringify(&json!({ "bot": bot, "at": platform.now(), "account": told }));
    let answer = deliver(platform, RECEIVE_PATH, stringify(&json!({ "provider": "telegram", "connection": bot, "payload": payload })), vec![(SECRET_HEADER, secret)]).await;
    if answer.status().as_u16() >= 400 {
        return Err(Error::other(format!("The report was refused (HTTP {}).", answer.status().as_u16())).into());
    }
    Ok(())
}

pub struct TelegramConnector {
    platform: Platform,
}

impl TelegramConnector {
    pub fn new(platform: Platform) -> Self {
        Self { platform }
    }

    async fn connect_with(&self, credentials: &BTreeMap<String, String>, options: &ConnectOptions) -> Result<ConnectResult, Error> {
        let token = trim(credentials.get("token").map(String::as_str).unwrap_or_default()).to_owned();
        let Some(place) = options.place.as_ref().filter(|_| TOKEN.is_match(&token)) else {
            return Ok(Done::refused("Paste the bot token from BotFather."));
        };
        let call = caller(&self.platform)?;
        let got = ask(&call, &token, "getMe", json!({})).await.unwrap_or(Value::Null);
        let bot = obj(&got);
        let id = js_string(bot.get("id"));
        if bot.get("is_bot") != Some(&Value::Bool(true)) || id != token.split(':').next().unwrap_or_default() {
            return Ok(Done::refused("Telegram could not verify the bot token with getMe."));
        }
        if credentials.get("replace").map(String::as_str) != Some("true") {
            let info = match ask(&call, &token, "getWebhookInfo", json!({})).await {
                Ok(info) => info,
                Err(failure) => return Ok(Done::refused(failure.message())),
            };
            let current = obj(&info).get("url").and_then(text).unwrap_or_default();
            if !current.is_empty() && !current.starts_with(&format!("{}{TELEGRAM_PATH}/", hook_origin(&self.platform)?)) {
                let host = whatwg_url(current).map_or_else(|| "another tool".to_owned(), |url| url.hostname);
                return Err(invalid(
                    "credentials.replace",
                    format!("This bot's messages go to {host} now. Connecting it here ends that, and disconnecting it later won't bring it back."),
                )
                .into());
            }
        }
        let address = bot.get("username").and_then(text).map(|username| format!("@{username}"));
        let name = bot.get("first_name").and_then(text).map(str::to_owned).or_else(|| address.clone()).unwrap_or_else(|| id.clone());
        let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(&self.platform.key("telegram-webhook")?).map_err(|e| Error::other(e.to_string()))?;
        mac.update(format!("{}/{id}", place.sub_account_id).as_bytes());
        let webhook_secret = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
        let account = ConnectedAccount {
            channel: "telegram".to_owned(),
            external_id: id,
            name: name.clone(),
            address,
            display_name: Some(name),
            abilities: vec!["text".to_owned(), "media".to_owned()],
            key: Some(token),
            webhook_secret: Some(webhook_secret),
            business_app: None,
            quality: None,
            standing: None,
            direction: None,
        };
        Ok(Done::Ok(Connected { accounts: vec![account], offered: Vec::new(), signed_in: None }))
    }

    async fn webhook_with(&self, token: &str, account_id: &str, secret: Option<&str>) -> Result<(), Error> {
        let Some(ours) = own_hook(&self.platform, token)? else {
            return Err(Error::other("Reconnect with the bot token from BotFather."));
        };
        let href = format!("{ours}?account={}", form_encoded(account_id));
        let call = caller(&self.platform)?;
        let read = || async {
            let info = ask(&call, token, "getWebhookInfo", json!({})).await?;
            match obj(&info).get("url") {
                Some(Value::String(current)) => Ok::<String, Error>(current.clone()),
                _ => Err(Error::other("Telegram did not give the current webhook address.")),
            }
        };
        if secret.is_none() && read().await? != href {
            return Ok(());
        }
        let method = if secret.is_none() { "deleteWebhook" } else { "setWebhook" };
        let params = match secret {
            None => json!({}),
            Some(secret) => json!({ "url": href, "secret_token": secret, "allowed_updates": ["message", "edited_message"], "max_connections": 1 }),
        };
        match ask(&call, token, method, params).await {
            Ok(_) => Ok(()),
            Err(Failure::Refused(message)) => Err(Error::other(message)),
            Err(Failure::Unreached(_)) => {
                let expected = if secret.is_none() { String::new() } else { href.clone() };
                if read().await? != expected {
                    return Err(Error::other(format!("Telegram did not confirm the webhook after {method}.")));
                }
                Ok(())
            }
        }
    }

    async fn media_with(&self, request: &MediaAsk) -> Result<Option<ChannelMedia>, Error> {
        let Some(key) = request.key.as_deref().filter(|key| !key.is_empty() && TOKEN.is_match(key)) else {
            return Ok(None);
        };
        let Some(source_id) = request.source.id.as_deref().filter(|id| !id.is_empty()) else {
            return Ok(None);
        };
        let call = caller(&self.platform)?;
        let got = ask(&call, key, "getFile", json!({ "file_id": source_id })).await?;
        let file = obj(&got);
        let path = file.get("file_path").and_then(text);
        let limit = request.max_bytes.unwrap_or(DOWNLOAD_LIMIT).min(DOWNLOAD_LIMIT);
        let Some(path) = path.filter(|_| !(js_number(file.get("file_size")) > limit)) else {
            return Ok(None);
        };
        let answer = call(Call { max_bytes: Some(limit.max(0.0) as usize), ..Call::new(Method::Get, format!("https://{HOST}/file/bot{key}/{path}")) }).await.ok();
        let Some(answer) = answer.filter(|a| a.status == 200) else {
            return Ok(None);
        };
        let content_type = answer
            .headers
            .get("content-type")
            .cloned()
            .or_else(|| request.source.content_type.clone())
            .unwrap_or_else(|| "application/octet-stream".to_owned());
        Ok(Some(ChannelMedia { file_name: request.source.file_name.clone().unwrap_or_else(|| "file".to_owned()), content_type, content_base64: STANDARD.encode(&answer.bytes) }))
    }

    async fn react_with(&self, request: &ReactAsk) -> Result<Done<Nothing>, Error> {
        let Some((key, (chat, message))) = request.key.as_deref().zip(request.message_id.split_once(':')) else {
            return Ok(Done::refused("Telegram has no sign-in for this account here; reconnect it."));
        };
        let reaction: Vec<Value> = request.emoji.iter().map(|emoji| json!({ "type": "emoji", "emoji": emoji.replace('\u{fe0f}', "") })).collect();
        let body = json!({ "chat_id": chat, "message_id": message.parse::<i64>().unwrap_or_default(), "reaction": reaction });
        match ask(&caller(&self.platform)?, key, "setMessageReaction", body).await {
            Ok(_) => Ok(Done::Ok(Nothing {})),
            Err(failure @ Failure::Unreached(_)) => Err(failure.into()),
            Err(Failure::Refused(_)) => Ok(Done::refused("Telegram did not take the reaction: the bot may be blocked, or the message gone.")),
        }
    }
}

#[async_trait]
impl ChannelProvider for TelegramConnector {
    async fn connect(&self, credentials: &BTreeMap<String, String>, options: &ConnectOptions) -> Option<Result<ConnectResult, Error>> {
        Some(self.connect_with(credentials, options).await)
    }

    async fn webhook(&self, key: &str, channel_account_id: &str, secret: Option<&str>) -> Option<Result<(), Error>> {
        Some(self.webhook_with(key, channel_account_id, secret).await)
    }

    async fn react(&self, request: &ReactAsk) -> Option<Result<Done<Nothing>, Error>> {
        Some(self.react_with(request).await)
    }

    async fn media(&self, request: &MediaAsk) -> Option<Result<Option<ChannelMedia>, Error>> {
        Some(self.media_with(request).await)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FileKind {
    Photo,
    Video,
    Audio,
    Voice,
    Document,
}

impl FileKind {
    fn name(self) -> &'static str {
        match self {
            Self::Photo => "photo",
            Self::Video => "video",
            Self::Audio => "audio",
            Self::Voice => "voice",
            Self::Document => "document",
        }
    }

    fn method(self) -> &'static str {
        match self {
            Self::Photo => "sendPhoto",
            Self::Video => "sendVideo",
            Self::Audio => "sendAudio",
            Self::Voice => "sendVoice",
            Self::Document => "sendDocument",
        }
    }
}

async fn file_kind(sizes: Option<&Arc<dyn ImageSizes>>, content_type: &str, bytes: &[u8]) -> FileKind {
    let lowered = content_type.to_lowercase();
    match lowered.split(';').next().unwrap_or_default() {
        "image/jpeg" | "image/png" => {
            if bytes.len() > 10 * 1024 * 1024 {
                return FileKind::Document;
            }
            let size = match sizes {
                Some(sizes) => sizes.image_size(bytes, content_type).await,
                None => None,
            };
            if let Some(size) = size {
                if size.width + size.height > 10000.0 || size.width.max(size.height) > 20.0 * size.width.min(size.height) {
                    return FileKind::Document;
                }
            }
            FileKind::Photo
        }
        "video/mp4" => FileKind::Video,
        "audio/mpeg" | "audio/mp4" => FileKind::Audio,
        "audio/ogg" => FileKind::Voice,
        _ => FileKind::Document,
    }
}

enum FormValue {
    Text(String),
    File { bytes: Vec<u8>, content_type: String, file_name: String },
}

fn line_breaks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push_str("\r\n");
            }
            '\n' => out.push_str("\r\n"),
            other => out.push(other),
        }
    }
    out
}

fn escaped(text: &str) -> String {
    text.replace('\n', "%0A").replace('\r', "%0D").replace('"', "%22")
}

fn blob_type(content_type: &str) -> String {
    if content_type.chars().all(|c| ('\u{20}'..='\u{7e}').contains(&c)) { content_type.to_ascii_lowercase() } else { String::new() }
}

fn multipart(fields: &[(String, FormValue)]) -> (String, Vec<u8>) {
    let mut seed = [0u8; 8];
    rand::fill(&mut seed[..]);
    let boundary = format!("----formdata-undici-0{:011}", u64::from_le_bytes(seed) % 100_000_000_000);
    let prefix = format!("--{boundary}\r\nContent-Disposition: form-data");
    let mut out = Vec::new();
    for (name, value) in fields {
        let name = escaped(&line_breaks(name));
        match value {
            FormValue::Text(value) => out.extend_from_slice(format!("{prefix}; name=\"{name}\"\r\n\r\n{}\r\n", line_breaks(value)).as_bytes()),
            FormValue::File { bytes, content_type, file_name } => {
                let file = if file_name.is_empty() { String::new() } else { format!("; filename=\"{}\"", escaped(file_name)) };
                let kind = blob_type(content_type);
                let kind = if kind.is_empty() { "application/octet-stream".to_owned() } else { kind };
                out.extend_from_slice(format!("{prefix}; name=\"{name}\"{file}\r\nContent-Type: {kind}\r\n\r\n").as_bytes());
                out.extend_from_slice(bytes);
                out.extend_from_slice(b"\r\n");
            }
        }
    }
    out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), out)
}

struct SendCall {
    method: &'static str,
    json: Option<Value>,
    content_type: Option<String>,
    bytes: Option<Vec<u8>>,
}

async fn send_call(sizes: Option<&Arc<dyn ImageSizes>>, request: &SendRequest) -> SendCall {
    let mut files = Vec::new();
    for file in request.media.as_deref().unwrap_or_default() {
        let bytes = node_base64(&file.content_base64);
        let kind = file_kind(sizes, &file.content_type, &bytes).await;
        files.push((file, bytes, kind));
    }
    let Some(first_kind) = files.first().map(|(_, _, kind)| *kind) else {
        return SendCall { method: "sendMessage", json: Some(json!({ "chat_id": request.to, "text": request.body })), content_type: None, bytes: None };
    };
    let mut fields: Vec<(String, FormValue)> = vec![("chat_id".to_owned(), FormValue::Text(request.to.clone()))];
    let album = files.len() > 1;
    let documents = album
        && !(files.iter().all(|(_, _, kind)| matches!(kind, FileKind::Photo | FileKind::Video)) || files.iter().all(|(_, _, kind)| *kind == FileKind::Audio));
    let mut media = Vec::new();
    for (i, (file, bytes, file_type)) in files.into_iter().enumerate() {
        let kind = if documents { FileKind::Document } else { file_type };
        let field = if album { format!("file{i}") } else { kind.name().to_owned() };
        fields.push((field.clone(), FormValue::File { bytes, content_type: file.content_type.clone(), file_name: file.file_name.clone() }));
        let mut item = Map::new();
        item.insert("type".into(), Value::String(kind.name().to_owned()));
        item.insert("media".into(), Value::String(format!("attach://{field}")));
        if i == 0 {
            item.insert("caption".into(), Value::String(request.body.clone()));
        }
        media.push(Value::Object(item));
    }
    if album {
        fields.push(("media".to_owned(), FormValue::Text(stringify(&Value::Array(media)))));
    } else {
        fields.push(("caption".to_owned(), FormValue::Text(request.body.clone())));
    }
    let (content_type, bytes) = multipart(&fields);
    SendCall { method: if album { "sendMediaGroup" } else { first_kind.method() }, json: None, content_type: Some(content_type), bytes: Some(bytes) }
}

struct Guarded {
    network: Arc<dyn Network>,
    may_write: Arc<dyn Fn() -> bool + Send + Sync>,
    wrote: Arc<AtomicBool>,
}

#[async_trait]
impl Network for Guarded {
    async fn lookup(&self, host: &str) -> Result<Vec<String>, ReachError> {
        self.network.lookup(host).await
    }

    async fn send(&self, address: &str, request: NetworkRequest) -> Result<NetworkResponse, ReachError> {
        if !(self.may_write)() {
            return Err(ReachError::Failed(Error::other("The send lease ended.")));
        }
        self.wrote.store(true, Ordering::SeqCst);
        self.network.send(address, request).await
    }
}

pub struct TelegramSender {
    platform: Platform,
}

impl TelegramSender {
    pub fn new(platform: Platform) -> Self {
        Self { platform }
    }
}

fn refused(reason: impl Into<String>, code: Option<String>) -> SendResult {
    SendResult::Refused { reason: reason.into(), code }
}

#[async_trait]
impl SendProvider for TelegramSender {
    async fn send(&self, request: &SendRequest, options: &SendOptions) -> Result<SendResult, Error> {
        let authorization = request.headers.as_ref().and_then(|h| h.get("authorization")).and_then(Value::as_str);
        let token = authorization.map(|a| a.strip_prefix("Bearer ").unwrap_or(a).to_owned()).unwrap_or_default();
        if !TOKEN.is_match(&token) || request.account.as_deref() != token.split(':').next() {
            return Ok(refused("Reconnect this Telegram bot with its BotFather token.", None));
        }
        let count = request.media.as_ref().map_or(0, Vec::len);
        let limit = if count > 0 { 1024 } else { 4096 };
        if request.body.chars().count() > limit {
            return Ok(refused(format!("Telegram takes up to {limit} characters {}.", if count > 0 { "in a caption" } else { "in a message" }), None));
        }
        if count > 10 {
            return Ok(refused("Telegram takes up to ten files in an album.", None));
        }
        let sizes = self.platform.seams.find::<dyn ImageSizes>();
        let made = send_call(sizes.as_ref(), request).await;
        let wrote = Arc::new(AtomicBool::new(false));
        let guarded: Arc<dyn Network> = Arc::new(Guarded { network: internet_network(&self.platform.seams)?, may_write: options.may_write.clone(), wrote: wrote.clone() });
        let call = caller_for(guarded, &[HOST]);
        let mut asked = Call::new(Method::Post, endpoint(&token, made.method));
        asked.timeout_ms = Some(u64::try_from(options.timeout_ms).unwrap_or(0));
        asked.json = made.json;
        if let Some(content_type) = made.content_type {
            asked.headers.push(("content-type".to_owned(), content_type));
        }
        asked.bytes = made.bytes;
        let answer = match call(asked).await {
            Ok(answer) => answer,
            Err(CallError::Unreached(u)) if u.before => return Ok(SendResult::unconnected("Telegram")),
            Err(_) => return Ok(if wrote.load(Ordering::SeqCst) { SendResult::Uncertain } else { SendResult::NotWritten }),
        };
        let parsed = answer.json();
        let body = obj(&parsed);
        if answer.status >= 500 {
            return Ok(SendResult::Uncertain);
        }
        if answer.status == 429 {
            let after = body.get("parameters").map(obj).and_then(|p| p.get("retry_after")).and_then(Value::as_f64);
            return Ok(SendResult::Throttled { retry_after_seconds: after });
        }
        if body.get("ok") == Some(&Value::Bool(false)) {
            let reason = body.get("description").and_then(text).unwrap_or("Telegram refused the message.").replace(&token, "…");
            let code = if answer.status == 401 {
                "revoked".to_owned()
            } else {
                match body.get("error_code") {
                    Some(Value::Number(n)) => stringify(&Value::Number(n.clone())),
                    _ => answer.status.to_string(),
                }
            };
            return Ok(refused(reason, Some(code)));
        }
        let result = body.get("result").cloned().unwrap_or(Value::Null);
        let first = match &result {
            Value::Array(items) => items.first().cloned().unwrap_or(Value::Null),
            other => other.clone(),
        };
        let id = obj(&first).get("message_id").cloned();
        match id {
            Some(Value::Number(id)) if body.get("ok") == Some(&Value::Bool(true)) => {
                Ok(SendResult::Sent { provider_id: Some(format!("{}:{}", request.to, stringify(&Value::Number(id)))), recipient: None })
            }
            _ => Ok(SendResult::Uncertain),
        }
    }

    async fn lookup(&self, _reference: &str, _options: Option<&LookupOptions>) -> Result<LookupResult, Error> {
        Ok(LookupResult::Unknown)
    }
}

pub struct LiveChatSender;

#[async_trait]
impl SendProvider for LiveChatSender {
    async fn send(&self, _request: &SendRequest, _options: &SendOptions) -> Result<SendResult, Error> {
        Ok(SendResult::Sent { provider_id: None, recipient: None })
    }

    async fn lookup(&self, _reference: &str, _options: Option<&LookupOptions>) -> Result<LookupResult, Error> {
        Ok(LookupResult::Bool(true))
    }
}

pub fn is_hook_host(platform: &Platform, host: &str) -> bool {
    platform.settings().ok().and_then(|settings| hook_host(&settings.hook_base)).is_some_and(|hook| hook == host)
}
