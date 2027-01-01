// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::error::Error;
use madops_base::front::log::report_error;
use madops_base::identity::crypto::{hex, random_bytes, sha256_hex};
use madops_base::js::{encode_uri_component, js_keys, node_base64};
use madops_base::json::{js_number, stringify};
use madops_base::seams::code_runtime::{Network, NetworkRequest, NetworkResponse, ReachError, internet_network};
use madops_base::seams::engine::{
    LookupOptions, LookupResult, ReplyVisibility, SendMedia, SendOptions, SendProvider, SendRequest, SendResult, WriteFailure, failed_after_write,
};
use madops_base::seams::networks::{CallError, str};
use madops_base::shared::{
    js::{NOT_SPACE_CLASS, SPACE_CLASS, len16, trim},
    whatsapp::WHATSAPP_ERRORS,
};
use madops_base::z::string_to_number;
use regex::Regex;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{
    Arc, LazyLock, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;
use tokio::time::Instant;

use super::{
    Meta, digits,
    graph::{Failure, Request, failure},
    label, valid_id,
};

fn refused(reason: impl Into<String>) -> SendResult {
    SendResult::Refused {
        reason: reason.into(),
        code: None,
    }
}

fn send_failure(channel: &str, e: Failure) -> SendResult {
    let label = label(channel);
    let code = e.code_text();
    let said = &e.said;
    if e.revoked() {
        return SendResult::Refused {
            reason: if e.role_lost() {
                format!("The person who connected this Page no longer has a role on it ({said}, code {code}). Somebody who has one has to connect it.")
            } else {
                format!("{label} no longer accepts this account's sign-in ({said}, code {code}); reconnect it.")
            },
            code: Some("revoked".into()),
        };
    }
    if e.limited() {
        return SendResult::Throttled {
            retry_after_seconds: Some(e.retry.unwrap_or(if e.code == Some(131056.) { 10 } else { 60 }) as f64),
        };
    }
    if matches!(e.code, Some(131016. | 133004. | 1200.)) {
        return SendResult::Unavailable {
            reason: None,
            retry_after_seconds: Some(e.retry.unwrap_or(30) as f64),
        };
    }
    let write = WriteFailure {
        status: Some(e.status.into()),
        graph_code: e.code.filter(|n| n.fract() == 0.).map(|n| n as i64),
        cut: None,
    };
    if failed_after_write(&write) || e.code == Some(131000.) {
        return SendResult::Uncertain;
    }
    let reason = if channel == "whatsapp" {
        WHATSAPP_ERRORS
            .iter()
            .find(|(n, _)| Some(*n as f64) == e.code)
            .map(|(_, s)| format!("{s} ({said})"))
    } else if e.sub == Some(2018278.) {
        Some(format!("{label}'s reply window is closed for this person: {said}"))
    } else if e.code == Some(551.) || e.sub == Some(1545041.) {
        Some(format!("This person is not available on {label} right now."))
    } else if e.sub == Some(2018001.) {
        Some(format!("{label} has no such person for this account."))
    } else if e.code == Some(100.) && e.sub == Some(33.) {
        Some(said.clone())
    } else {
        None
    };
    SendResult::Refused {
        reason: reason.unwrap_or_else(|| format!("{label} refused the message: {said}")),
        code: Some(code),
    }
}

fn bare(kind: &str) -> String {
    trim(kind.split(';').next().unwrap_or("")).to_lowercase()
}
fn whatsapp_kind(kind: &str) -> &'static str {
    match bare(kind).as_str() {
        "image/jpeg" | "image/png" => "image",
        "video/mp4" | "video/3gpp" => "video",
        "audio/aac" | "audio/mp4" | "audio/mpeg" | "audio/amr" | "audio/ogg" => "audio",
        _ => "document",
    }
}
fn attachment_kind(kind: &str) -> &'static str {
    let kind = kind.to_lowercase();
    for prefix in ["image", "video", "audio"] {
        if kind.starts_with(&format!("{prefix}/")) {
            return prefix;
        }
    }
    "file"
}

fn upload(channel: &str, account: &str, file: &SendMedia) -> Request {
    let boundary = format!("----madops{}", hex(&random_bytes(12)));
    let mut form = String::new();
    let mut field = |name: &str, value: &str| {
        form.push_str(&format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
        ))
    };
    let (mut req, name) = if channel == "whatsapp" {
        field("messaging_product", "whatsapp");
        field("type", &file.content_type);
        (Request::post(format!("/{account}/media")), "file")
    } else {
        field(
            "message",
            &stringify(&json!({"attachment":{"type":attachment_kind(&file.content_type),"payload":{"is_reusable":true}}})),
        );
        let mut req = Request::post("/me/message_attachments");
        if channel == "instagram" {
            req = req.with(&[("platform", "instagram")]);
        }
        (req, "filedata")
    };
    let filename = file.file_name.replace(['"', '\r', '\n', '\\'], "_");
    form.push_str(&format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"\r\nContent-Type: {}\r\n\r\n",
        file.content_type
    ));
    let mut bytes = form.into_bytes();
    bytes.extend(node_base64(&file.content_base64));
    bytes.extend(format!("\r\n--{boundary}--\r\n").as_bytes());
    req.call.bytes = Some(bytes);
    req.call
        .headers
        .push(("content-type".into(), format!("multipart/form-data; boundary={boundary}")));
    req.within(120_000)
}

enum Stage {
    Pending,
    Ready(String),
    Failed(SendResult),
}

type Stages = Arc<Mutex<HashMap<String, (Instant, Stage)>>>;

pub struct Sender {
    meta: Arc<Meta>,
    staged: Stages,
}

impl Sender {
    pub fn new(meta: Arc<Meta>) -> Self {
        Self {
            meta,
            staged: Default::default(),
        }
    }

    fn stage(&self, channel: &str, account: &str, token: &str, file: &SendMedia, key: String, now: Instant) {
        let staged = self.staged.clone();
        let meta = self.meta.clone();
        let req = upload(channel, account, file);
        let token = token.to_owned();
        let field = if channel == "whatsapp" { "id" } else { "attachment_id" };
        let label = label(channel);
        let filename = file.file_name.clone();
        tokio::spawn(async move {
            let answer = match meta.request(req, &token).await {
                Ok(answer) => answer,
                Err(e) => {
                    staged.lock().unwrap().remove(&key);
                    report_error("conversations.meta", &e.to_string());
                    return;
                }
            };
            let state = if let Some(e) = failure(&answer) {
                let code = if e.revoked() { Some("revoked".into()) } else { e.code.map(js_number) };
                Stage::Failed(SendResult::Refused {
                    reason: format!("{label} did not take {filename}: {}", e.said),
                    code,
                })
            } else if let Some(id) = str(&answer.json()[field]) {
                Stage::Ready(id.into())
            } else {
                Stage::Failed(refused(format!("{label} gave no id for {filename}.")))
            };
            staged.lock().unwrap().insert(key, (now, state));
        });
    }

    fn staged_ids(&self, channel: &str, account: &str, token: &str, files: &[SendMedia]) -> Result<Vec<String>, SendResult> {
        let now = Instant::now();
        let mut staged = self.staged.lock().unwrap();
        staged.retain(|_, (at, _)| now.duration_since(*at) <= Duration::from_secs(6 * 3600));
        let mut ids = vec![];
        for file in files {
            let key = format!("{channel}:{account}:{}", sha256_hex(&file.content_base64));
            match staged.get(&key).map(|(_, s)| s) {
                None => {
                    staged.insert(key.clone(), (now, Stage::Pending));
                    self.stage(channel, account, token, file, key, now);
                }
                Some(Stage::Pending) => {}
                Some(Stage::Ready(id)) => ids.push(id.clone()),
                Some(Stage::Failed(result)) => {
                    let result = result.clone();
                    staged.remove(&key);
                    return Err(result);
                }
            }
        }
        if ids.len() != files.len() {
            Err(SendResult::Unavailable {
                retry_after_seconds: Some(2.),
                reason: None,
            })
        } else {
            Ok(ids)
        }
    }
}

fn whatsapp_parts(r: &SendRequest, ids: &[String], text: Option<&str>, files: &[SendMedia]) -> Vec<Request> {
    let base = json!({"messaging_product":"whatsapp","recipient_type":"individual","to":digits(&r.to),"biz_opaque_callback_data":r.reference});
    let path = format!("/{}/messages", r.account.as_deref().unwrap_or(""));
    let part = |kind: &str, data: Value| {
        let mut body = base.clone();
        body["type"] = json!(kind);
        body[kind] = data;
        Request::post(&path).json(body)
    };
    if let Some(t) = &r.template {
        let mut keys = js_keys(&t.variables);
        let positional = keys.iter().all(|k| !k.is_empty() && k.bytes().all(|b| b.is_ascii_digit()));
        if positional {
            keys.sort_by(|a, b| string_to_number(a).total_cmp(&string_to_number(b)));
        }
        let mut template = json!({"name":t.name,"language":{"code":t.language.as_deref().unwrap_or("en")}});
        if !keys.is_empty() {
            let parameters: Vec<_> = keys
                .iter()
                .map(|k| {
                    if positional {
                        json!({"type":"text","text":t.variables[*k]})
                    } else {
                        json!({"type":"text","parameter_name":k,"text":t.variables[*k]})
                    }
                })
                .collect();
            template["components"] = json!([{"type":"body","parameters":parameters}]);
        }
        return vec![part("template", template)];
    }
    let mut parts = vec![];
    let mut caption = text;
    for (file, id) in files.iter().zip(ids) {
        let kind = whatsapp_kind(&file.content_type);
        let mut data = json!({"id":id});
        if kind != "audio"
            && let Some(t) = caption.take()
        {
            data["caption"] = json!(t);
        }
        if kind == "document" {
            data["filename"] = json!(file.file_name);
        }
        parts.push(part(kind, data));
    }
    if let Some(t) = caption {
        let lower = t.to_ascii_lowercase();
        parts.insert(
            0,
            part(
                "text",
                json!({"body":t,"preview_url":lower.contains("http://")||lower.contains("https://")}),
            ),
        );
    }
    parts
}

fn parts(r: &SendRequest, ids: &[String], files: &[SendMedia]) -> Vec<Request> {
    let text = (!trim(&r.body).is_empty()).then_some(r.body.as_str());
    if r.channel == "whatsapp" {
        return whatsapp_parts(r, ids, text, files);
    }
    if r.reply == Some(ReplyVisibility::Public) {
        let edge = if r.channel == "facebook" { "comments" } else { "replies" };
        return vec![Request::post(format!("/{}/{edge}", encode_uri_component(&r.to))).form("message", &r.body)];
    }
    let comment = r
        .answers
        .as_ref()
        .filter(|_| r.reply == Some(ReplyVisibility::Private))
        .map(|a| &a.provider_id);
    let recipient = if let Some(id) = comment {
        json!({"comment_id":id})
    } else {
        json!({"id":r.to})
    };
    let part = |mut message: Value| {
        let mut body = json!({"recipient":recipient});
        if let Some(tag) = r.tag.as_ref().filter(|_| comment.is_none()) {
            body["messaging_type"] = json!("MESSAGE_TAG");
            body["tag"] = json!(tag);
        } else {
            body["messaging_type"] = json!("RESPONSE");
        }
        if r.channel == "facebook" {
            message["metadata"] = json!(r.reference);
        }
        body["message"] = message;
        Request::post("/me/messages").json(body)
    };
    let mut parts = vec![];
    if let Some(t) = text {
        parts.push(part(json!({"text":t})));
    }
    for (i, file) in files.iter().enumerate() {
        if comment.is_some() && !parts.is_empty() {
            break;
        }
        let mut payload = json!({});
        if let Some(id) = ids.get(i) {
            payload["attachment_id"] = json!(id);
        }
        parts.push(part(json!({"attachment":{"type":attachment_kind(&file.content_type),"payload":payload}})));
    }
    parts
}

struct Guard {
    network: Arc<dyn Network>,
    options: SendOptions,
    refused: AtomicBool,
}

#[async_trait]
impl Network for Guard {
    async fn lookup(&self, host: &str) -> Result<Vec<String>, ReachError> {
        self.network.lookup(host).await
    }
    async fn send(&self, address: &str, request: NetworkRequest) -> Result<NetworkResponse, ReachError> {
        if !(self.options.may_write)() {
            self.refused.store(true, Ordering::Relaxed);
            return Err(ReachError::Failed(Error::other("the send may no longer be written")));
        }
        self.network.send(address, request).await
    }
}

fn count(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn bearer(r: &SendRequest) -> Option<&str> {
    static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!("^(?i:Bearer){SPACE_CLASS}+({NOT_SPACE_CLASS}+)$")).expect("bearer token"));
    let (_, header) = r.headers.as_ref()?.iter().find(|(name, _)| name.eq_ignore_ascii_case("authorization"))?;
    RE.captures(header.as_str()?)?.get(1).map(|m| m.as_str())
}

#[async_trait]
impl SendProvider for Sender {
    fn timeout_ms(&self) -> Option<i64> {
        Some(20_000)
    }
    fn retry_without_receipt(&self) -> Option<bool> {
        Some(false)
    }

    async fn send(&self, r: &SendRequest, options: &SendOptions) -> Result<SendResult, Error> {
        let channel = r.channel.as_str();
        let max = match channel {
            "whatsapp" => 4096,
            "facebook" => 2000,
            "instagram" => 1000,
            _ => return Ok(refused(format!("{channel} is not one of Meta's Channels."))),
        };
        let label = label(channel);
        let (Some(token), Some(account)) = (bearer(r), r.account.as_deref().filter(|s| valid_id(s))) else {
            return Ok(refused(format!("{label} has no sign-in for this account here; reconnect it.")));
        };
        let files = r.media.as_deref().unwrap_or_default();
        let len = len16(&r.body);
        if len > max {
            return Ok(refused(format!(
                "{label} takes up to {} characters in a message; this one has {}.",
                count(max),
                count(len)
            )));
        }
        if channel == "instagram"
            && files
                .iter()
                .any(|f| attachment_kind(&f.content_type) == "file" && bare(&f.content_type) != "application/pdf")
        {
            return Ok(refused("Instagram takes pictures, videos, audio and PDFs in messages, not other files."));
        }
        let public = r.reply == Some(ReplyVisibility::Public);
        if public && !files.is_empty() {
            return Ok(refused(format!("A public reply to a comment on {label} carries text only.")));
        }
        if r.template.is_none() && trim(&r.body).is_empty() && files.is_empty() {
            return Ok(refused("The message is empty."));
        }
        let ids = if !files.is_empty() && r.template.is_none() {
            match self.staged_ids(channel, account, token, files) {
                Ok(ids) => ids,
                Err(result) => return Ok(result),
            }
        } else {
            vec![]
        };
        let parts = parts(r, &ids, files);
        let reference = &r.reference;
        let total = parts.len();
        let partial = |confirmed: usize| {
            refused(format!(
                "{label} confirmed only {confirmed} of {total} parts. Check which parts arrived before sending again"
            ))
        };
        if let Err(e) = self.meta.asked(reference, channel, account, total > 1).await {
            report_error("conversations.meta", &e.to_string());
            return Ok(SendResult::NotWritten);
        }
        let mut first = None;
        let mut recipient = None;
        for (i, req) in parts.into_iter().enumerate() {
            let guard = Arc::new(Guard {
                network: internet_network(&self.meta.platform.seams)?,
                options: options.clone(),
                refused: AtomicBool::new(false),
            });
            let answer = match self
                .meta
                .request_via(guard.clone(), req.within(options.timeout_ms.max(0) as u64), Some(token))
                .await
            {
                Ok(a) => a,
                Err(e) => {
                    if i > 0 {
                        report_error(
                            "conversations.meta",
                            &format!("{label}: part {} of message {reference} did not go: {e}", i + 1),
                        );
                        return Ok(partial(i));
                    }
                    if guard.refused.load(Ordering::Relaxed) {
                        return Ok(SendResult::NotWritten);
                    }
                    return Ok(match e {
                        CallError::Unreached(u) if u.before => SendResult::unconnected(label),
                        _ => SendResult::Uncertain,
                    });
                }
            };
            if let Some(e) = failure(&answer) {
                if i == 0 {
                    return Ok(send_failure(channel, e));
                }
                report_error(
                    "conversations.meta",
                    &format!("{label}: part {} of message {reference} was refused: {}", i + 1, e.said),
                );
                return Ok(partial(i));
            }
            let body = answer.json();
            let id = if channel == "whatsapp" {
                str(&body["messages"][0]["id"])
            } else if public {
                str(&body["id"])
            } else {
                str(&body["message_id"])
            };
            if i == 0 {
                first = id.map(str::to_owned);
                if r.reply == Some(ReplyVisibility::Private) {
                    recipient = str(&body["recipient_id"]).map(str::to_owned);
                }
                if channel == "whatsapp"
                    && let Some(wa) = str(&body["contacts"][0]["wa_id"])
                    && (7..=15).contains(&wa.len())
                    && !wa.starts_with('0')
                    && valid_id(wa)
                    && wa != digits(&r.to)
                {
                    recipient = Some(format!("+{wa}"));
                }
                if let Some(id) = id
                    && let Err(e) = self.meta.named(reference, account, id).await
                {
                    report_error("conversations.meta", &e.to_string());
                }
            }
            if !public
                && let Some(id) = id
                && let Err(e) = self.meta.part(account, id, reference).await
            {
                report_error("conversations.meta", &e.to_string());
            }
        }
        if total > 1
            && let Err(e) = self.meta.complete(reference, account).await
        {
            report_error("conversations.meta", &e.to_string());
        }
        Ok(SendResult::Sent {
            provider_id: first,
            recipient,
        })
    }

    async fn lookup(&self, reference: &str, options: Option<&LookupOptions>) -> Result<LookupResult, Error> {
        self.meta.lookup_send(reference, options.map(|o| o.attempt_at).unwrap_or_default()).await
    }
}
