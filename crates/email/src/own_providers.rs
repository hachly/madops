// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};

use crate::{
    live::sent_lookup,
    own_email::own_email_credentials,
    ses::{
        aws::{Aws, Credentials, body_of},
        from_mailbox, reply_name, send_body, send_result,
    },
};
use async_trait::async_trait;
use base64::{Engine, engine::general_purpose::STANDARD};
use madops_base::js::{encode_uri_component, node_base64};
use madops_base::json::stringify;
use madops_base::seams::declared::email::{AwsAnswer, AwsCall, AwsOutcome, require_aws_transport};
use madops_base::seams::declared::platform::{OwnProviderCheck, OwnProviderChecked, OwnProviderKind, OwnProviderVerdict, add_own_provider_check, own_provider_silent, says_nothing_of_keys};
use madops_base::seams::engine::{LookupOptions, LookupResult, SendOptions, SendProvider, SendRequest, SendResult, WriteFailure, add_send_provider, failed_after_write};
use madops_base::shared::js::{number, trim};
use madops_base::{Platform, error::Error};
use regex::Regex;
use serde_json::{Value, json};

type Keys = BTreeMap<String, String>;
const NO_KEYS: &str = "Not sent: reconnect this email provider and select the verified sending domain.";

#[derive(Clone, Copy, PartialEq)]
enum Provider {
    Ses,
    Mailgun,
    Sendgrid,
}

impl Provider {
    fn id(self) -> &'static str {
        match self {
            Self::Ses => "amazon-ses",
            Self::Mailgun => "mailgun",
            Self::Sendgrid => "sendgrid",
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::Ses => "Amazon SES",
            Self::Mailgun => "Mailgun",
            Self::Sendgrid => "SendGrid",
        }
    }
    fn region(self, keys: &Keys) -> Option<String> {
        static REGION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z]{2}(-[a-z0-9]+)+-[1-9][0-9]?$").unwrap());
        let default = if self == Self::Ses { "us-east-1" } else { "us" };
        let region = keys.get("region").map(|s| trim(s)).filter(|s| !s.is_empty()).unwrap_or(default).to_lowercase();
        let valid = if self == Self::Ses { REGION.is_match(&region) } else { matches!(region.as_str(), "us" | "eu") };
        valid.then_some(region)
    }
}

struct OwnEmail {
    platform: Platform,
    provider: Provider,
}

pub fn register(platform: &Platform) {
    for provider in [Provider::Ses, Provider::Mailgun, Provider::Sendgrid] {
        let service = Arc::new(OwnEmail { platform: platform.clone(), provider });
        add_send_provider(&platform.seams, &format!("email:{}", provider.id()), service.clone());
        add_own_provider_check(&platform.seams, service);
    }
}

fn sendgrid_body(r: &SendRequest) -> Value {
    let addresses = |list: &[String]| Value::Array(list.iter().map(|email| json!({"email":email})).collect());
    let mut personalization = json!({"to":[{"email":r.to}]});
    if let Some(cc) = r.cc.as_ref().filter(|v| !v.is_empty()) {
        personalization["cc"] = addresses(cc);
    }
    if let Some(bcc) = r.bcc.as_ref().filter(|v| !v.is_empty()) {
        personalization["bcc"] = addresses(bcc);
    }
    let mut from = json!({"email":r.from});
    if let Some(name) = r.from_name.as_ref().filter(|s| !s.is_empty()) {
        from["name"] = json!(name);
    }
    let mut content = vec![];
    let html = r.html.as_ref().filter(|s| !s.is_empty());
    if !r.body.is_empty() || html.is_none() {
        content.push(json!({"type":"text/plain","value":if r.body.is_empty(){" "}else{&r.body}}));
    }
    if let Some(html) = html {
        content.push(json!({"type":"text/html","value":html}));
    }
    let mut body = json!({"personalizations":[personalization],"from":from,"subject":r.subject.as_deref().unwrap_or_default(),"content":content});
    if let Some(reply) = r.reply_to.as_ref().filter(|s| !s.is_empty()) {
        body["reply_to"] = match reply_name(r) {
            Some(name) => json!({"email":reply,"name":name}),
            None => json!({"email":reply}),
        };
    }
    if let Some(headers) = &r.headers {
        body["headers"] = json!(headers);
    }
    if let Some(media) = r.media.as_ref().filter(|v| !v.is_empty()) {
        body["attachments"] =
            Value::Array(media.iter().map(|file| json!({"filename":file.file_name,"type":file.content_type,"content":file.content_base64,"disposition":"attachment"})).collect());
    }
    if let Some(t) = &r.tracking {
        body["tracking_settings"] = json!({"click_tracking":{"enable":t.clicks,"enable_text":t.clicks},"open_tracking":{"enable":t.opens}});
    }
    body
}

fn mailgun_body(r: &SendRequest) -> (String, Vec<u8>) {
    let boundary = format!("----formdata-undici-0{:011}", rand::random::<u64>() % 100_000_000_000);
    let mut fields = vec![
        ("from".to_owned(), from_mailbox(r.from.as_deref().unwrap_or_default(), r.from_name.as_deref())),
        ("to".into(), r.to.clone()),
        ("subject".into(), r.subject.clone().unwrap_or_default()),
    ];
    let html = r.html.as_ref().filter(|s| !s.is_empty());
    if !r.body.is_empty() || html.is_none() {
        fields.push(("text".into(), if r.body.is_empty() { " ".into() } else { r.body.clone() }));
    }
    if let Some(html) = html {
        fields.push(("html".into(), html.clone()));
    }
    for (key, values) in [("cc", &r.cc), ("bcc", &r.bcc)] {
        fields.extend(values.iter().flatten().map(|v| (key.into(), v.clone())));
    }
    if let Some(reply) = r.reply_to.as_ref().filter(|s| !s.is_empty()) {
        fields.push(("h:Reply-To".into(), from_mailbox(reply, reply_name(r))));
    }
    for (name, value) in crate::live::headers_of(r) {
        let key = format!("h:{name}");
        let value = value.as_str().unwrap_or_default().to_owned();
        if let Some(entry) = fields.iter_mut().find(|(k, _)| *k == key) {
            entry.1 = value;
        } else {
            fields.push((key, value));
        }
    }
    if let Some(tracking) = &r.tracking {
        let flag = |v| if v { "yes" } else { "no" };
        fields.push(("o:tracking-clicks".into(), flag(tracking.clicks).into()));
        fields.push(("o:tracking-opens".into(), flag(tracking.opens).into()));
    }
    let mut body = vec![];
    let escape = |s: &str| s.replace('\n', "%0A").replace('\r', "%0D").replace('"', "%22");
    let crlf = |s: &str| s.replace("\r\n", "\n").replace('\r', "\n").replace('\n', "\r\n");
    for (name, value) in fields {
        body.extend(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"\r\n\r\n{}\r\n", escape(&crlf(&name)), crlf(&value)).bytes());
    }
    for file in r.media.iter().flatten() {
        let kind = if !file.content_type.is_empty() && file.content_type.bytes().all(|b| (32..=126).contains(&b)) {
            file.content_type.to_ascii_lowercase()
        } else {
            "application/octet-stream".into()
        };
        let name = escape(&file.file_name);
        let filename = if name.is_empty() { String::new() } else { format!("; filename=\"{name}\"") };
        body.extend(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"attachment\"{filename}\r\nContent-Type: {kind}\r\n\r\n").bytes());
        body.extend(node_base64(&file.content_base64));
        body.extend(b"\r\n");
    }
    body.extend(format!("--{boundary}--\r\n").bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

impl OwnEmail {
    async fn ask(&self, keys: &Keys, region: &str, send: Option<(&SendRequest, &SendOptions)>) -> Result<AwsOutcome, Error> {
        let transport = require_aws_transport(&self.platform.seams)?;
        let method = if send.is_some() { "POST" } else { "GET" };
        let timeout_ms = send.map_or(10_000, |(_, write)| write.timeout_ms.max(0) as u64);
        let may_write = send.map(|(_, write)| write.may_write.clone());
        if self.provider == Provider::Ses {
            let credentials = Credentials {
                access_key_id: keys.get("accessKeyId").cloned().unwrap_or_default(),
                secret_access_key: keys.get("secretAccessKey").cloned().unwrap_or_default(),
                session_token: keys.get("sessionToken").cloned(),
            };
            let aws = Aws { platform: self.platform.clone(), region: region.into(), credentials, transport, china: region.starts_with("cn-") };
            let (path, body) = match send {
                Some((r, _)) => ("/v2/email/outbound-emails", stringify(&send_body(r, None))),
                None => ("/v2/email/account", String::new()),
            };
            return Ok(aws.send("ses", method, path, &body, timeout_ms, may_write).await);
        }
        let eu = if region == "eu" { "eu." } else { "" };
        let key = keys.get("apiKey").map_or("undefined", String::as_str);
        let mailgun = self.provider == Provider::Mailgun;
        let (host, auth) = if mailgun {
            (format!("api.{eu}mailgun.net"), format!("Basic {}", STANDARD.encode(format!("api:{key}"))))
        } else {
            (format!("api.{eu}sendgrid.com"), format!("Bearer {key}"))
        };
        let mut headers = BTreeMap::from([("authorization".into(), auth)]);
        let (path, body) = if let Some((r, _)) = send {
            let (path, kind, body) = if mailgun {
                let (kind, body) = mailgun_body(r);
                let domain = r.from.as_deref().unwrap_or_default().rsplit('@').next().unwrap_or_default();
                (format!("/v3/{}/messages", encode_uri_component(domain)), kind, body)
            } else {
                ("/v3/mail/send".into(), "application/json".into(), stringify(&sendgrid_body(r)).into_bytes())
            };
            headers.insert("content-type".into(), kind);
            (path, body)
        } else {
            ((if mailgun { "/v4/domains?limit=1" } else { "/v3/scopes" }).into(), vec![])
        };
        Ok(transport.send(AwsCall { host, method: method.into(), headers, path, body, may_write, timeout_ms }).await)
    }

    fn sent(&self, a: AwsAnswer) -> SendResult {
        let status = a.status;
        let refused = || SendResult::Refused {
            reason: format!("Not sent: {} refused the email (HTTP {status}). Check the connection and sending domain.", self.provider.name()),
            code: Some(status.to_string()),
        };
        if self.provider == Provider::Ses {
            return match send_result(&a) {
                SendResult::Refused { .. } => refused(),
                result => result,
            };
        }
        if status == 429 {
            let delay = a.headers.get("retry-after").map(|s| number(s)).filter(|s| s.is_finite() && *s > 0.);
            return SendResult::Throttled { retry_after_seconds: delay };
        }
        if status == 408 || failed_after_write(&WriteFailure { status: Some(status.into()), ..Default::default() }) {
            return SendResult::Uncertain;
        }
        if !(200..300).contains(&status) {
            return refused();
        }
        let id = if self.provider == Provider::Mailgun { body_of(&a.body)["id"].as_str().map(str::to_owned) } else { a.headers.get("x-message-id").cloned() };
        SendResult::Sent { provider_id: id.filter(|s| !s.is_empty()), recipient: None }
    }
}

#[async_trait]
impl OwnProviderCheck for OwnEmail {
    fn claims(&self, kind: OwnProviderKind, provider: &str) -> bool {
        kind == OwnProviderKind::Email && provider == self.provider.id()
    }
    async fn verify(&self, _: &str, keys: &Keys, _: Option<&str>) -> Result<OwnProviderVerdict, Error> {
        let name = self.provider.name();
        let Some(region) = self.provider.region(keys) else { return Ok(OwnProviderVerdict::refused(format!("Check the {name} region."))) };
        let AwsOutcome::Answered(a) = self.ask(keys, &region, None).await? else { return Err(own_provider_silent(name)) };
        if says_nothing_of_keys(a.status) {
            return Err(own_provider_silent(name));
        }
        if a.status != 200 {
            let permission = match self.provider {
                Provider::Ses => "ses:GetAccount",
                Provider::Mailgun => "permission to list sending domains",
                Provider::Sendgrid => "permission to read the active API key’s scopes",
            };
            return Ok(OwnProviderVerdict::refused(format!("{name} refused the account check (HTTP {}). Check the region, credentials and {permission}.", a.status)));
        }
        let info = body_of(&a.body);
        let ready = match self.provider {
            Provider::Ses => info["SendingEnabled"] == true,
            Provider::Sendgrid => info["scopes"].as_array().is_some_and(|scopes| scopes.iter().any(|s| s == "mail.send")),
            Provider::Mailgun => info["items"].is_array(),
        };
        Ok(if ready {
            OwnProviderVerdict::Ok(OwnProviderChecked::default())
        } else {
            OwnProviderVerdict::refused(format!("{name} has not confirmed this account's email sending access. Check its permissions and sending status."))
        })
    }
}

#[async_trait]
impl SendProvider for OwnEmail {
    fn timeout_ms(&self) -> Option<i64> {
        Some(15_000)
    }
    fn retry_without_receipt(&self) -> Option<bool> {
        Some(false)
    }
    async fn send(&self, r: &SendRequest, write: &SendOptions) -> Result<SendResult, Error> {
        let refused = |reason: &str| Ok(SendResult::Refused { reason: reason.into(), code: None });
        if r.account.as_deref().is_none_or(str::is_empty)
            || r.sub_account_id.as_deref().is_none_or(str::is_empty)
            || !r.from.as_ref().is_some_and(|s| s.contains('@'))
            || r.channel != format!("email:{}", self.provider.id())
        {
            return refused(NO_KEYS);
        }
        if r.media.iter().flatten().any(|file| file.content_base64.is_empty()) {
            return refused("Not sent: an attachment carries no content.");
        }
        let keys = match own_email_credentials(&self.platform, self.provider.id(), r).await {
            Ok(Some(keys)) => serde_json::from_value::<Keys>(keys).ok(),
            Ok(None) => return refused(NO_KEYS),
            Err(_) => None,
        };
        let Some(keys) = keys else {
            return Ok(SendResult::Unavailable { reason: Some("The email provider connection could not be read. Try again shortly.".into()), retry_after_seconds: None });
        };
        let Some(region) = self.provider.region(&keys) else { return refused(NO_KEYS) };
        Ok(match self.ask(&keys, &region, Some((r, write))).await? {
            AwsOutcome::Answered(a) => self.sent(a),
            AwsOutcome::NotWritten => SendResult::NotWritten,
            AwsOutcome::Uncertain => SendResult::Uncertain,
        })
    }
    async fn lookup(&self, reference: &str, _: Option<&LookupOptions>) -> Result<LookupResult, Error> {
        Ok(sent_lookup(&self.platform, reference).await)
    }
}
