// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use axum::{
    body::Body,
    http::{Method, Request},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use madops_base::front::{
    Answer, Incoming, Reply, mime,
    routes::{routes as front_routes, via_front},
    sns::SnsCertificate,
    start::url_host,
};
use madops_base::identity::crypto::{hex, hmac_sha256};
use madops_base::indexmap::IndexSet;
use madops_base::js::{date_parse, node_base64};
use madops_base::json::stringify;
use madops_base::kit::sign_claims;
use madops_base::record::{signature_scan, stage_files};
use madops_base::seams::declared::email::{AwsCall, AwsOutcome};
use madops_base::shared::{
    email::{Header, SenderAuthentication, sender_authentication, sent_by_machine},
    js::number,
};
use madops_base::url::Url;
use madops_base::{Platform, db::Param, error::Error, params};
use regex::Regex;
use serde_json::{Value, json};
use tokio::{
    sync::{OnceCell, Semaphore},
    time::{Duration, Instant},
};

use super::{INBOUND_KEYS, REF_TAG, SUB_TAG, Ses, aws::body_of};
use crate::live::{UUID, notice_secret};
use crate::platform_mail::platform_mail_notice;
use crate::tools::events::html_text_of;

pub const PATH: &str = "/ses/sns";
type Cert = Result<SnsCertificate, (Instant, String)>;
pub(super) type Certificates = Mutex<HashMap<String, Arc<OnceCell<Cert>>>>;
static TOPIC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^arn:aws[a-z-]*:sns:([a-z0-9-]+):[0-9]{12}:[A-Za-z0-9_-]{1,256}$").unwrap());
static CERT_FILE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^/SimpleNotificationService-[0-9a-f]{16,64}\.pem$").unwrap());
static TRACKED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^r-([0-9a-fA-F]{32})$").unwrap());

pub fn routes(platform: &Platform) -> axum::Router {
    let seams = platform.seams.clone();
    let host = Arc::new(move |host: &str| seams.find::<Ses>().and_then(|s| url_host(&s.hook_base)).as_deref() == Some(host));
    let seams = platform.seams.clone();
    front_routes(platform)
        .on(Method::POST, PATH, Some(host), move |request| {
            let ses = seams.find::<Ses>();
            async move {
                match ses {
                    Some(ses) => ses.receive(request).await,
                    None => reply(404),
                }
            }
        })
        .done()
}

fn reply(status: u16) -> Answer {
    Reply::default().empty(status)
}
fn text(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| !s.is_empty())
}
fn tag<'a>(mail: &'a Value, name: &str) -> Option<&'a str> {
    mail["tags"][name][0].as_str()
}

fn read_message(body: &str) -> Option<Value> {
    let m: Value = serde_json::from_str(body).ok()?;
    if !matches!(m["Type"].as_str(), Some("Notification" | "SubscriptionConfirmation" | "UnsubscribeConfirmation")) {
        return None;
    }
    if !matches!(m["SignatureVersion"].as_str(), Some("1" | "2")) {
        return None;
    }
    if ["MessageId", "TopicArn", "Message", "Timestamp", "Signature", "SigningCertURL"].iter().any(|k| !m[k].is_string()) {
        return None;
    }
    if m.get("Subject").is_some_and(|s| !s.is_string()) {
        return None;
    }
    if m["Type"] != "Notification" && (!m["Token"].is_string() || !m["SubscribeURL"].is_string()) {
        return None;
    }
    Some(m)
}

fn string_to_sign(m: &Value) -> String {
    let fields: &[&str] = if m["Type"] == "Notification" {
        &["Message", "MessageId", "Subject", "Timestamp", "TopicArn", "Type"]
    } else {
        &["Message", "MessageId", "SubscribeURL", "Timestamp", "Token", "TopicArn", "Type"]
    };
    fields.iter().filter_map(|&k| m[k].as_str().map(|s| format!("{k}\n{s}\n"))).collect()
}

fn certificate_url(topic: &str, raw: &str) -> Option<Url> {
    let region = TOPIC.captures(topic)?;
    let host = format!("sns.{}.amazonaws.com", &region[1]);
    let url = Url::parse(raw).ok()?;
    if url.scheme() != "https"
        || url.host_str() != Some(&host)
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some_and(|s| !s.is_empty())
        || url.fragment().is_some_and(|s| !s.is_empty())
        || !CERT_FILE.is_match(url.path())
    {
        return None;
    }
    Url::parse(&format!("https://{host}{}", url.path())).ok()
}

const SETUP_NOTICE: &str = "AMAZON_SES_SETUP_NOTIFICATION";

enum Raw {
    Inline(Vec<u8>),
    Stored(String),
    Elsewhere,
    Setup,
    Missing,
}

fn raw_of(event: &Value, bucket: Option<&str>) -> Raw {
    let action = &event["receipt"]["action"];
    if let Some(content) = text(&event["content"]) {
        return Raw::Inline(if action["encoding"] == "BASE64" { node_base64(content) } else { content.as_bytes().to_vec() });
    }
    if text(&event["mail"]["messageId"]) == Some(SETUP_NOTICE) || text(&action["objectKey"]).is_some_and(|key| key.strip_prefix(INBOUND_KEYS) == Some(SETUP_NOTICE)) {
        return Raw::Setup;
    }
    if text(&action["type"]) != Some("S3") {
        return Raw::Missing;
    }
    if text(&action["bucketName"]).is_none_or(|name| Some(name) != bucket) {
        return Raw::Elsewhere;
    }
    let id = text(&event["mail"]["messageId"]).filter(|id| MESSAGE_ID.is_match(id));
    let key = text(&action["objectKey"]);
    match id {
        Some(id) if key.is_some_and(|k| k == id || k.strip_prefix(INBOUND_KEYS) == Some(id)) => Raw::Stored(format!("{INBOUND_KEYS}{id}")),
        _ => Raw::Missing,
    }
}

static MESSAGE_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[A-Za-z0-9]{1,128}$").unwrap());
static STORED_MAIL: Semaphore = Semaphore::const_new(2);
const KEPT_TEXT_BYTES: usize = 512 * 1024;

fn kept_text(text: String) -> String {
    if text.len() <= KEPT_TEXT_BYTES {
        return text;
    }
    let end = (0..=KEPT_TEXT_BYTES).rev().find(|&i| text.is_char_boundary(i)).unwrap_or(0);
    format!("{}…", &text[..end])
}

fn sender_checks(event: &Value, mail: &mime::MimeMessage) -> SenderAuthentication {
    let own = mail.headers.iter().position(|(name, _)| name == "x-ses-receipt").unwrap_or(0);
    let line = |name: &str| mail.headers[..own].iter().find(|(key, _)| key == name).map(|(_, value)| value.split_whitespace().collect::<Vec<_>>().join(" ")).unwrap_or_default();
    let verdict = |field: &str| event["receipt"][field]["status"].as_str().unwrap_or("none");
    let checked = match line("authentication-results").strip_prefix(&format!("amazonses.com; spf={}", line("received-spf"))) {
        Some(signed) => {
            let envelope = event["mail"]["source"].as_str().and_then(|source| source.rsplit_once('@')).map_or("", |(_, domain)| domain);
            format!("spf={} smtp.mailfrom={};{signed}", verdict("spfVerdict"), envelope.replace([';', '(', ' '], "?"))
        }
        None => format!("dmarc={}", verdict("dmarcVerdict")),
    };
    sender_authentication(&checked, &mail.from.as_deref().unwrap_or_default().to_lowercase()).unwrap_or_default()
}

fn received(id: &str, event: &Value, mut parsed: mime::MimeMessage) -> (Value, Vec<String>, Vec<mime::Attachment>) {
    let checked = sender_checks(event, &parsed);
    let files = parsed.sent_files();
    let receipt = &event["receipt"];
    let recipients: Vec<_> = receipt["recipients"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_lowercase).collect();
    let to: IndexSet<_> = recipients.iter().cloned().chain(parsed.to.iter().filter(|s| s.contains('@')).map(|s| s.to_lowercase())).collect();
    let cc: Vec<_> = parsed.cc.into_iter().filter(|s| s.contains('@')).collect();
    let mut verdicts = json!({"spfVerdict":{"status":checked.spf},"dkimVerdict":{"status":checked.dkim},"dmarcVerdict":{"status":checked.dmarc}});
    for field in ["spamVerdict", "virusVerdict"] {
        if let Some(status) = text(&receipt[field]["status"]) {
            verdicts[field] = json!({"status":status});
        }
    }
    let body = kept_text(parsed.text.unwrap_or_default());
    let mut mail = json!({"from":parsed.from.as_deref().or_else(||text(&event["mail"]["source"])).unwrap_or_default(),
        "to":to.into_iter().collect::<Vec<_>>(),"cc":cc,"subject":parsed.subject,"text":body});
    if let Some(html) = parsed.html.filter(|s| !s.is_empty()) {
        mail["html"] = json!(kept_text(html));
    }
    if let Some(name) = parsed.headers.iter().find(|(key, _)| key == "from").and_then(|(_, from)| mime::sender_name(from)) {
        mail["fromName"] = json!(name);
    }
    let asked: Vec<_> = parsed.headers.iter().filter(|(key, _)| key == "reply-to").map(|(_, value)| value).collect();
    if let ([asked], None, None) = (&asked[..], &parsed.in_reply_to, &parsed.references) {
        if let [address] = &mime::addresses(asked)[..] {
            mail["replyTo"] = json!({ "address": address, "name": mime::sender_name(asked) });
        }
    }
    if let Some(id) = parsed.message_id {
        mail["messageId"] = json!(id);
    }
    let headers: Vec<_> = parsed.headers.into_iter().map(|(name, value)| Header { name, value }).collect();
    if sent_by_machine(&headers) {
        mail["automated"] = json!(true);
    }
    (json!({"id":id,"type":"received","receipt":verdicts,"mail":mail}), recipients, files)
}

impl Ses {
    async fn fetch_certificate(&self, url: &Url) -> Result<SnsCertificate, String> {
        let host = url.host_str().unwrap_or_default();
        let mut why = String::new();
        for wait in [0, 500, 2000] {
            if wait > 0 {
                tokio::time::sleep(Duration::from_millis(wait)).await
            }
            let call = AwsCall {
                host: host.into(),
                method: "GET".into(),
                path: url.path().into(),
                headers: [("host".into(), host.into())].into(),
                body: vec![],
                timeout_ms: 5000,
                may_write: None,
            };
            why = match self.aws.transport.send(call).await {
                AwsOutcome::Answered(a) if a.status == 200 => return SnsCertificate::parse(a.body.as_bytes()).map_err(|e| e.to_string()),
                AwsOutcome::Answered(a) => format!("HTTP {}", a.status),
                AwsOutcome::Uncertain => "uncertain".into(),
                AwsOutcome::NotWritten => "not_written".into(),
            };
        }
        Err(format!("SNS's certificate at {url} could not be read ({why}, three tries)"))
    }

    async fn verify(&self, m: &Value, account: &str) -> Result<(), (u16, String)> {
        let topic = m["TopicArn"].as_str().unwrap();
        if !["events", "inbound"].iter().any(|kind| topic == self.arn("sns", account, &format!("{}-ses-{kind}", self.prefix))) {
            return Err((403, format!("not one of our topics: {topic}")));
        }
        let timestamp = m["Timestamp"].as_str().unwrap();
        let now = self.aws.platform.now();
        if !date_parse(timestamp).is_some_and(|at| at <= now + 300_000 && at >= now - 65 * 60_000) {
            return Err((403, format!("its timestamp {timestamp} is out of range")));
        }
        let raw = m["SigningCertURL"].as_str().unwrap();
        let url = certificate_url(topic, raw).ok_or_else(|| (403, format!("its certificate URL is not SNS's for the topic's Region: {raw}")))?;
        let cell = {
            let mut cache = self.certificates.lock().unwrap();
            cache.retain(|_, entry| !matches!(entry.get(),Some(Err((failed,_))) if failed.elapsed()>=Duration::from_secs(30)));
            cache.entry(url.as_str().into()).or_default().clone()
        };
        let cert = cell
            .get_or_init(|| async { self.fetch_certificate(&url).await.map_err(|e| (Instant::now(), e)) })
            .await
            .as_ref()
            .map_err(|(_, e)| (503, format!("its certificate could not be fetched: {e}")))?;
        if !cert.valid_at(now) {
            self.certificates.lock().unwrap().remove(url.as_str());
            return Err((403, "the certificate is not in date".into()));
        }
        if !cert.verify(m["SignatureVersion"].as_str().unwrap(), &string_to_sign(m), m["Signature"].as_str().unwrap()) {
            return Err((403, "the signature does not match".into()));
        }
        Ok(())
    }

    async fn post(&self, sub: &str, payload: &str, retry: bool) -> Result<Answer, Error> {
        let p = &self.aws.platform;
        let connection = format!("ses:{sub}");
        let signature = hex(&hmac_sha256(notice_secret(p, &connection)?.as_bytes(), payload.as_bytes()));
        let body = stringify(&json!({"provider":"ses","connection":connection,"payload":payload,"signature":signature}));
        let (status, delay) = self.notify(body).await?;
        match status {
            200..=299 => Ok(reply(200)),
            429 => {
                let mut result = Reply::default();
                if let Some(delay) = delay.filter(|s| !s.is_empty()) {
                    result.header("retry-after", delay);
                }
                Ok(result.empty(429))
            }
            404 => Ok(reply(if retry { 503 } else { 200 })),
            409 if delay.is_some() => Ok(reply(503)),
            500.. => Ok(reply(503)),
            _ => {
                self.report(format!("email.events.receive answered an SES notice with {status}")).await;
                Ok(reply(200))
            }
        }
    }

    async fn notify(&self, body: String) -> Result<(u16, Option<String>), Error> {
        #[cfg(feature = "harness")]
        if let Some(Some(bridge)) = crate::email().harness.get() {
            let status = bridge.ask("aws/notify", vec![json!(body)]).await?;
            return Ok((status.as_u64().unwrap_or(500) as u16, None));
        }
        let request = Request::post(format!("{}/email/events/receive", self.hook_base.trim_end_matches('/')))
            .header("host", url_host(&self.hook_base).unwrap_or_default())
            .header("content-type", "application/json")
            .body(Body::from(body))
            .map_err(|e| Error::other(e.to_string()))?;
        let response = via_front(&self.aws.platform.seams)(request).await;
        Ok((response.status().as_u16(), response.headers().get("retry-after").and_then(|s| s.to_str().ok()).map(str::to_owned)))
    }

    async fn receivers(&self, recipients: &[String]) -> Result<IndexSet<String>, Error> {
        self.aws
            .platform
            .database
            .system(|db| async move {
                let mut out = IndexSet::new();
                let mut domains = IndexSet::new();
                for address in recipients {
                    let (local, domain) = address.rsplit_once('@').unwrap_or_else(|| (&address[..address.char_indices().last().map_or(0, |(i, _)| i)], address));
                    if let Some(found) = TRACKED.captures(local) {
                        let id = uuid::Uuid::parse_str(&found[1]).unwrap().to_string();
                        let rows = db.query("SELECT sub_account_id FROM email_messages WHERE id = $1 LIMIT 1", params![id]).await?;
                        if let Some(row) = rows.first() {
                            out.insert(row.string("sub_account_id"));
                            continue;
                        }
                    }
                    domains.insert(domain.to_lowercase());
                }
                let rows = db
                    .query(
                        "SELECT coalesce(min(sub_account_id::text) FILTER (WHERE status = 'verified'), min(sub_account_id::text)) AS sub_account_id FROM email_domains
                WHERE reply_domain = ANY($1::text[]) AND deleted_at IS NULL
                GROUP BY reply_domain HAVING count(DISTINCT sub_account_id) FILTER (WHERE status = 'verified') = 1 OR (count(DISTINCT sub_account_id) = 1 AND bool_and(status = 'failing'))",
                        &[Param::array(&domains.into_iter().collect::<Vec<_>>())],
                    )
                    .await?;
                out.extend(rows.into_iter().map(|row| row.string("sub_account_id")));
                Ok(out)
            })
            .await
    }

    async fn event(&self, m: &Value, body: &str) -> Result<Answer, Error> {
        let event = body_of(m["Message"].as_str().unwrap());
        let kind = text(&event["eventType"]).or_else(|| text(&event["notificationType"]));
        let id = m["MessageId"].as_str().unwrap();
        if kind == Some("Received") {
            let source = raw_of(&event, self.inbound_bucket.as_deref());
            let stored = matches!(source, Raw::Stored(_));
            let _permit = if stored { Some(STORED_MAIL.acquire().await.unwrap()) } else { None };
            let raw = match source {
                Raw::Inline(raw) => raw,
                Raw::Stored(key) => match self.aws.object(self.inbound_bucket.as_deref().unwrap_or_default(), &key).await {
                    Ok(raw) => raw,
                    Err(error) => {
                        self.report(format!("SES stored received mail at {key}, and reading it failed: {}", error.message)).await;
                        return Ok(reply(503));
                    }
                },
                Raw::Elsewhere => {
                    self.report("SES stored received mail in a bucket this install does not read (MADOS_SES_INBOUND_BUCKET): SNS will try again").await;
                    return Ok(reply(503));
                }
                Raw::Setup => return Ok(reply(200)),
                Raw::Missing => {
                    self.report("SES received mail its notification neither carries nor names in our bucket (over the SNS action's 150 KB?)").await;
                    return Ok(reply(200));
                }
            };
            let parsed = mime::parse(&raw)?;
            drop(raw);
            let (mut payload, recipients, attachments) = received(id, &event, parsed);
            let mut parts = Vec::new();
            let mut files = Vec::new();
            if stored || attachments.len() > 10 {
                for a in attachments {
                    let name = a.filename.filter(|name| !name.trim().is_empty()).unwrap_or_else(|| "attachment".into());
                    let blocked = payload["receipt"]["virusVerdict"]["status"] == "FAIL" || signature_scan(&a.content, &name) == "infected";
                    files.push(json!({"fileName":name, "contentType":a.mime_type, "sizeBytes":a.content.len(), "blocked":blocked}));
                    parts.push(a.content);
                }
            } else {
                payload["mail"]["attachments"] = Value::Array(attachments.into_iter().map(|a| {
                    json!({"fileName":a.filename.as_deref().unwrap_or("attachment"),"contentType":a.mime_type,"contentBase64":STANDARD.encode(a.content)})
                }).collect());
            }
            let parts = Arc::new(parts);
            let mut again = reply(200);
            for sub in self.receivers(&recipients).await? {
                let _staged = if files.is_empty() {
                    None
                } else {
                    let reference = sign_claims(&self.aws.platform.key("inbound-files")?, &json!({
                        "sub":sub, "event":id, "files":files
                    }));
                    let staged = stage_files(&reference, &parts);
                    payload["mail"]["storedAttachments"] = Value::String(reference);
                    Some(staged)
                };
                let answer = self.post(&sub, &stringify(&payload), false).await?;
                if answer.status() != 200 && (again.status() == 200 || answer.status() == 503) {
                    again = answer;
                }
            }
            return Ok(again);
        }
        let mail = &event["mail"];
        let reference = tag(mail, REF_TAG);
        if reference.is_some_and(|s| s.starts_with("platform-")) {
            self.aws.platform.database.system(|db| async move { platform_mail_notice(&db, body, &html_text_of()).await }).await?;
            return Ok(reply(200));
        }
        let (Some(sub), Some(reference)) = (tag(mail, SUB_TAG).filter(|s| UUID.is_match(s)), reference.filter(|s| UUID.is_match(s))) else { return Ok(reply(200)) };
        match kind {
            Some("Send") => {
                let Some(provider_id) = text(&mail["messageId"]) else { return Ok(reply(200)) };
                let payload = stringify(&json!({"id":id,"type":"sent","providerId":provider_id,"ref":reference,"at":text(&mail["timestamp"])}));
                self.post(sub, &payload, true).await
            }
            Some("Bounce" | "Complaint" | "Delivery" | "DeliveryDelay" | "Open" | "Click") => self.post(sub, body, true).await,
            _ => Ok(reply(200)),
        }
    }

    async fn receive(&self, request: Incoming) -> Answer {
        const MAX: usize = 1024 * 1024;
        if request.header("content-length").is_some_and(|s| number(&s) > MAX as f64) {
            return reply(413);
        }
        let bytes = request.body.as_deref().unwrap_or_default();
        let decoded = String::from_utf8_lossy(bytes);
        let body = decoded.strip_prefix('\u{feff}').unwrap_or(&decoded);
        if body.encode_utf16().count() > MAX {
            return reply(413);
        }
        let Some(m) = read_message(body) else { return reply(400) };
        if request.header("x-amz-sns-message-type").as_deref() != m["Type"].as_str() {
            return reply(400);
        }
        let account = match self.account_id().await {
            Ok(account) => account,
            Err(error) => {
                self.report(error).await;
                return reply(503);
            }
        };
        if let Err((status, reason)) = self.verify(&m, account).await {
            self.report(format!("refused an SNS message: {reason}")).await;
            return reply(status);
        }
        let topic = m["TopicArn"].as_str().unwrap();
        match m["Type"].as_str() {
            Some("SubscriptionConfirmation") => {
                let params = [("TopicArn", topic), ("Token", m["Token"].as_str().unwrap()), ("AuthenticateOnUnsubscribe", "true")];
                match self.aws.query("sns", "ConfirmSubscription", &params).await {
                    Ok(_) => reply(200),
                    Err(e) if e.code == "AuthorizationError" && e.message.to_ascii_lowercase().contains("already confirmed") => reply(200),
                    Err(e) => {
                        self.report(e).await;
                        reply(503)
                    }
                }
            }
            Some("UnsubscribeConfirmation") => {
                self.report(format!("SNS unsubscribed our endpoint from {topic}; the next setup subscribes it again")).await;
                reply(200)
            }
            _ => match self.event(&m, body).await {
                Ok(answer) => answer,
                Err(error) => {
                    self.report(error).await;
                    reply(503)
                }
            },
        }
    }
}
