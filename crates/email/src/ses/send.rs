// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use base64::{Engine, engine::general_purpose::STANDARD};
use madops_base::json::stringify;
use madops_base::seams::declared::email::{AwsAnswer, AwsOutcome};
use madops_base::seams::engine::{LookupOptions, LookupResult, SendOptions, SendProvider, SendRequest, SendResult, WriteFailure, failed_after_write};
use madops_base::shared::js::number;
use madops_base::{error::Error, params};
use serde_json::{Value, json};
use std::sync::atomic::Ordering;
use tokio::time::{Duration, Instant, timeout};

use super::{
    CREDENTIALS_REFUSED, PURPOSE_TAG, REF_TAG, SUB_TAG, Ses,
    aws::{body_of, error_code, error_message},
    domain_valid,
};
use crate::live::UUID;

static TRACKED_REPLY: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)^r-[0-9a-f]{32}@").unwrap());

pub(crate) fn is_tracked_reply(address: &str) -> bool {
    TRACKED_REPLY.is_match(address)
}

pub(crate) fn reply_name(r: &SendRequest) -> Option<&str> {
    r.reply_to.as_deref().filter(|a| is_tracked_reply(a)).and(r.from_name.as_deref()).filter(|n| !n.is_empty())
}

pub(crate) fn from_mailbox(address: &str, name: Option<&str>) -> String {
    let Some(name) = name.filter(|s| !s.is_empty()) else { return address.to_owned() };
    if name.bytes().all(|b| (32..=126).contains(&b)) {
        format!("\"{}\" <{address}>", name.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        format!("=?UTF-8?B?{}?= <{address}>", STANDARD.encode(name))
    }
}

fn tag_value(value: &str) -> String {
    let tag: String = value
        .encode_utf16()
        .take(256)
        .map(|u| match char::from_u32(u as u32) {
            Some(c) if c.is_ascii_alphanumeric() || c == '_' || c == '-' => c,
            _ => '-',
        })
        .collect();
    if tag.is_empty() { "-".into() } else { tag }
}

pub(crate) fn send_body(r: &SendRequest, names: Option<(&Ses, Option<&str>)>) -> Value {
    let mut dest = json!({"ToAddresses":[r.to]});
    if let Some(cc) = r.cc.as_ref().filter(|c| !c.is_empty()) {
        dest["CcAddresses"] = json!(cc);
    }
    if let Some(bcc) = r.bcc.as_ref().filter(|c| !c.is_empty()) {
        dest["BccAddresses"] = json!(bcc);
    }
    let mut result = json!({"FromEmailAddress":from_mailbox(r.from.as_deref().unwrap_or_default(),r.from_name.as_deref()),"Destination":dest});
    if let Some(reply) = r.reply_to.as_deref().filter(|s| !s.is_empty()) {
        result["ReplyToAddresses"] = json!([from_mailbox(reply, reply_name(r))]);
    }
    let text = |s: &str| json!({"Data":s,"Charset":"UTF-8"});
    let mut body = json!({});
    let html = r.html.as_deref().filter(|s| !s.is_empty());
    if !r.body.is_empty() || html.is_none() {
        body["Text"] = text(if r.body.is_empty() { " " } else { &r.body });
    }
    if let Some(html) = html {
        body["Html"] = text(html);
    }
    let mut simple = json!({"Subject":text(r.subject.as_deref().unwrap_or_default()),"Body":body});
    let headers: Vec<_> = crate::live::headers_of(r).filter(|(k, _)| !k.to_ascii_lowercase().starts_with("x-ses-")).map(|(k, v)| json!({"Name":k,"Value":v})).collect();
    if !headers.is_empty() {
        simple["Headers"] = Value::Array(headers);
    }
    if let Some(files) = r.media.as_ref().filter(|v| !v.is_empty()) {
        simple["Attachments"]=Value::Array(files.iter().map(|file|json!({"FileName":file.file_name,"ContentType":file.content_type,"ContentDisposition":"ATTACHMENT","ContentTransferEncoding":"BASE64","RawContent":file.content_base64})).collect());
    }
    result["Content"] = json!({"Simple":simple});
    if let Some((ses, _)) = names {
        result["ConfigurationSetName"] = json!(if r.purpose == "marketing" { &ses.marketing } else { &ses.transactional });
    }
    if let Some(tracking) = &r.tracking {
        let enabled = |v| if v { "ENABLED" } else { "DISABLED" };
        result["ConfigurationOverrides"] = json!({"Tracking":{"OpenTrackingEnabled":enabled(tracking.opens),"ClickTrackingEnabled":enabled(tracking.clicks)}});
    }
    if let Some((_, tenant)) = names {
        result["EmailTags"] = json!([{"Name":SUB_TAG,"Value":tag_value(r.sub_account_id.as_deref().unwrap_or_default())},{"Name":REF_TAG,"Value":tag_value(&r.reference)},{"Name":PURPOSE_TAG,"Value":tag_value(&r.purpose)}]);
        if let Some(tenant) = tenant {
            result["TenantName"] = json!(tenant);
        }
    }
    result
}

pub(crate) fn send_result(a: &AwsAnswer) -> SendResult {
    let status = a.status;
    let delay = a.headers.get("retry-after").map(|s| number(s)).filter(|n| n.is_finite() && *n >= 0.).map(f64::ceil);
    if (200..300).contains(&status) {
        return match body_of(&a.body)["MessageId"].as_str().filter(|s| !s.is_empty()) {
            Some(id) => SendResult::Sent { provider_id: Some(id.into()), recipient: None },
            None => SendResult::Uncertain,
        };
    }
    let code = error_code(a);
    let refuse = |reason: String| SendResult::Refused { reason, code: Some(if code.is_empty() { status.to_string() } else { code.clone() }) };
    if status == 429 || matches!(code.as_str(), "TooManyRequestsException" | "ThrottlingException" | "Throttling") {
        return SendResult::Throttled { retry_after_seconds: delay };
    }
    if matches!(status, 401 | 403) {
        return refuse(CREDENTIALS_REFUSED.into());
    }
    if status == 503 || code == "LimitExceededException" {
        return SendResult::Unavailable { retry_after_seconds: Some(delay.unwrap_or(if code == "LimitExceededException" { 600. } else { 60. })), reason: None };
    }
    if failed_after_write(&WriteFailure { status: Some(status.into()), ..Default::default() }) {
        return SendResult::Uncertain;
    }
    refuse(format!("SES refused it: {}", error_message(a)))
}

fn our_keys_refused() -> SendResult {
    SendResult::Unavailable { retry_after_seconds: Some(300.), reason: Some(CREDENTIALS_REFUSED.into()) }
}

impl Ses {
    async fn keep(&self, reference: &str) -> Result<(), Error> {
        let db = &self.aws.platform.database;
        db.system(|db| async move {
            db.query("INSERT INTO public.email_ses_sends (ref) VALUES ($1) ON CONFLICT (ref) DO UPDATE SET at = now()", params![reference]).await?;
            Ok(())
        })
        .await?;
        if self.kept.fetch_add(1, Ordering::Relaxed) % 200 == 0 {
            let result = db
                .system(|db| async move {
                    db.query("DELETE FROM public.email_ses_sends WHERE at < now() - make_interval(days => $1)", params![7]).await?;
                    Ok(())
                })
                .await;
            if let Err(e) = result {
                self.report(e).await
            }
        }
        Ok(())
    }

    async fn forget(&self, reference: &str) {
        let result = self
            .aws
            .platform
            .database
            .system(|db| async move {
                db.query("DELETE FROM public.email_ses_sends WHERE ref = $1", params![reference]).await?;
                Ok(())
            })
            .await;
        if let Err(e) = result {
            self.report(e).await
        }
    }
}

#[async_trait]
impl SendProvider for Ses {
    fn timeout_ms(&self) -> Option<i64> {
        Some(15_000)
    }
    fn retry_without_receipt(&self) -> Option<bool> {
        Some(false)
    }

    async fn send(&self, r: &SendRequest, options: &SendOptions) -> Result<SendResult, Error> {
        let duration = Duration::from_millis(options.timeout_ms.max(0) as u64);
        let deadline = Instant::now() + duration;
        let refuse = |reason: String| Ok(SendResult::Refused { reason, code: None });
        if r.channel != "email" {
            return refuse(format!("SES sends email, not {}.", r.channel));
        }
        let from = r.from.as_deref().unwrap_or_default();
        let domain = from.rsplit('@').next().unwrap_or_default().to_lowercase();
        if !from.contains('@') || !domain_valid(&domain) {
            return refuse("Not sent: it names no sender address SES can send from.".into());
        }
        let tenant = if let Some(sub) = r.sub_account_id.as_ref() {
            if !UUID.is_match(sub) {
                return refuse("Not sent: it names no Sub-account to send for.".into());
            }
            let ses = self.clone();
            let (id, name) = (sub.clone(), domain.clone());
            let preparing = tokio::spawn(async move { ses.tenant_with(&id, &name).await });
            match timeout(duration / 2, preparing).await {
                Err(_) => return Ok(SendResult::Unavailable { retry_after_seconds: Some(5.), reason: Some("Our sending provider was still setting this Sub-account up.".into()) }),
                Ok(result) => match result.map_err(|e| Error::other(e.to_string()))? {
                    Ok(tenant) => Some(tenant),
                    Err(e) if e.code == "NotFoundException" => {
                        return Ok(SendResult::Refused {
                            reason: format!("Not sent: our sending provider holds no {domain} yet. Run the domain's check again, then send it again."),
                            code: Some(e.code),
                        });
                    }
                    Err(e) => {
                        self.report(&e).await;
                        if matches!(e.status, 401 | 403) {
                            return Ok(our_keys_refused());
                        }
                        return Ok(SendResult::Unavailable { retry_after_seconds: Some(60.), reason: None });
                    }
                },
            }
        } else {
            None
        };
        let body = stringify(&send_body(r, Some((self, tenant.as_deref()))));
        if let Err(e) = self.keep(&r.reference).await {
            self.report(e).await;
            return Ok(SendResult::Unavailable { retry_after_seconds: Some(60.), reason: Some("Not sent: it could not be recorded before it went.".into()) });
        }
        let remaining = deadline.saturating_duration_since(Instant::now()).as_millis().max(1000) as u64;
        let result = match self.aws.send("ses", "POST", "/v2/email/outbound-emails", &body, remaining, Some(options.may_write.clone())).await {
            AwsOutcome::NotWritten => SendResult::NotWritten,
            AwsOutcome::Uncertain => SendResult::Uncertain,
            AwsOutcome::Answered(a) => {
                if matches!(a.status, 401 | 403) {
                    self.report(format!("SES refused our credentials ({}): {}", a.status, error_message(&a))).await;
                    our_keys_refused()
                } else {
                    send_result(&a)
                }
            }
        };
        if !matches!(result, SendResult::Uncertain) {
            self.forget(&r.reference).await;
        }
        Ok(result)
    }

    async fn lookup(&self, reference: &str, options: Option<&LookupOptions>) -> Result<LookupResult, Error> {
        let attempt = options.map_or(0, |o| o.attempt_at);
        let result = self
            .aws
            .platform
            .database
            .system(|db| async move {
                let mut args = params![reference, attempt].to_vec();
                let id = if UUID.is_match(reference) {
                    args.push(reference.into());
                    "(SELECT provider_id FROM email_messages WHERE id = $3::uuid LIMIT 1)"
                } else {
                    "NULL::text"
                };
                let sql = format!(
                    "SELECT {id} AS provider_id,
                (SELECT extract(epoch FROM now() - greatest(at, to_timestamp($2::float8 / 1000)))::float8 FROM public.email_ses_sends WHERE ref = $1::text) AS kept_s"
                );
                let rows = db.query(&sql, &args).await?;
                let Some(row) = rows.first() else { return Ok(LookupResult::Bool(false)) };
                if let Some(id) = row.str("provider_id") {
                    return Ok(LookupResult::ProviderId(id));
                }
                Ok(match row.f64("kept_s") {
                    None => LookupResult::Bool(false),
                    Some(s) if s < 600. => LookupResult::Null,
                    Some(_) => LookupResult::Unknown,
                })
            })
            .await;
        Ok(result.unwrap_or(LookupResult::Null))
    }
}
