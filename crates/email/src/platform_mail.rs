// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use madops_base::Platform;
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::front::log::{Severity, log};
use madops_base::ids::random_uuid;
use madops_base::seams::declared::platform::{MailSent, OutgoingEmail, PlatformMail};
use madops_base::seams::engine::{DEFAULT_SEND_TIMEOUT_MS, MessageTracking, SendMedia, SendOptions, SendRequest, SendResult};
use madops_base::shared::js;
use regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::notices::{Notice, parse_notice};

pub const PLATFORM_MAIL_CONNECTION: &str = "ses:platform";
pub const UNDETERMINED_LIMIT: i64 = 3;
const UNDETERMINED_DAYS: i64 = 14;

pub struct PlatformMailSuppression {
    pub reason: String,
    pub bounce_kind: Option<String>,
    pub at: String,
}

pub async fn platform_mail_notice(system: &Db, payload: &str, html_text: &(dyn Fn(&str) -> String + Send + Sync)) -> Result<(), Error> {
    if let Some(notice) = parse_notice(payload, html_text) {
        if notice.type_ == "bounced" || notice.type_ == "complained" {
            suppress_platform_mail(system, &notice).await?;
        }
    }
    Ok(())
}

fn unique(items: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in items {
        if !out.contains(&item) {
            out.push(item);
        }
    }
    out
}

pub async fn suppress_platform_mail(system: &Db, notice: &Notice) -> Result<usize, Error> {
    let named = unique(notice.recipients.clone().unwrap_or_default().iter().map(|a| js::to_lower(js::trim(a))).filter(|a| a.find('@').is_some_and(|at| at > 0)));
    if notice.type_ == "bounced" && notice.undetermined {
        let listed = undetermined_often(system, &named, notice.feedback_id.as_deref().unwrap_or(&notice.id)).await?;
        if listed.is_empty() {
            return Ok(0);
        }
        system
            .query(
                "INSERT INTO public.email_platform_mail_suppressions (address, reason, bounce_kind, event_id)
       SELECT unnest($1::text[]), 'bounce', 'undetermined', $2
       ON CONFLICT (address) DO UPDATE SET reason = EXCLUDED.reason, bounce_kind = EXCLUDED.bounce_kind, at = EXCLUDED.at, event_id = EXCLUDED.event_id
         WHERE email_platform_mail_suppressions.reason = 'complaint'",
                &[Param::array(&listed), Param::from(notice.id.as_str())],
            )
            .await?;
        return Ok(listed.len());
    }
    let reason = match notice.type_ {
        "complained" => "complaint",
        "bounced" if notice.bounce != Some("temporary") => "bounce",
        _ => return Ok(0),
    };
    if named.is_empty() {
        return Ok(0);
    }
    system
        .query(
            "INSERT INTO public.email_platform_mail_suppressions (address, reason, bounce_kind, event_id)
     SELECT unnest($1::text[]), $2, $3, $4
     ON CONFLICT (address) DO UPDATE SET reason = EXCLUDED.reason, bounce_kind = EXCLUDED.bounce_kind, at = EXCLUDED.at, event_id = EXCLUDED.event_id
       WHERE email_platform_mail_suppressions.reason = 'complaint' AND EXCLUDED.reason = 'bounce'",
            &[Param::array(&named), Param::from(reason), Param::from(if reason == "bounce" { notice.bounce.map(str::to_owned) } else { None }), Param::from(notice.id.as_str())],
        )
        .await?;
    Ok(named.len())
}

async fn undetermined_often(system: &Db, addresses: &[String], event_id: &str) -> Result<Vec<String>, Error> {
    if addresses.is_empty() {
        return Ok(Vec::new());
    }
    system
        .query("INSERT INTO public.email_platform_mail_undetermined (address, event_id) SELECT unnest($1::text[]), $2 ON CONFLICT DO NOTHING", &[Param::array(addresses), Param::from(event_id)])
        .await?;
    let found = system
        .query(
            "SELECT address FROM public.email_platform_mail_undetermined
      WHERE address = ANY ($1::text[]) AND at > now() - make_interval(days => $2)
      GROUP BY address HAVING count(*) >= $3",
            &[Param::array(addresses), Param::from(UNDETERMINED_DAYS), Param::from(UNDETERMINED_LIMIT)],
        )
        .await?;
    Ok(found.into_iter().map(|r| r.string("address")).collect())
}

pub async fn platform_mail_suppressed(system: &Db, addresses: &[String]) -> Result<Vec<(String, PlatformMailSuppression)>, Error> {
    let wanted = unique(addresses.iter().map(|a| js::to_lower(js::trim(a))));
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    let found = system.query("SELECT address, reason, bounce_kind, at FROM public.email_platform_mail_suppressions WHERE address = ANY ($1::text[])", &[Param::array(&wanted)]).await?;
    let mut out: Vec<(String, PlatformMailSuppression)> = Vec::new();
    for r in found {
        let address = r.string("address");
        let entry = PlatformMailSuppression { reason: r.string("reason"), bounce_kind: r.str("bounce_kind"), at: r.string("at") };
        match out.iter_mut().find(|(a, _)| *a == address) {
            Some(slot) => slot.1 = entry,
            None => out.push((address, entry)),
        }
    }
    Ok(out)
}

static NAMED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"^\s*(?:"((?:[^"\\]|\\.)*)"|([^<]*?))\s*<([^<>]+)>\s*$"#).expect("a fixed pattern"));

pub struct OwnPlatformMail {
    platform: Platform,
}

impl OwnPlatformMail {
    pub fn new(platform: Platform) -> Self {
        Self { platform }
    }
}

fn reference_of(key: Option<&str>, to: &str) -> String {
    match key {
        None => format!("platform:{}", random_uuid()),
        Some(key) => {
            let digest = Sha256::digest(js::to_lower(js::trim(to)).as_bytes());
            let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
            format!("platform:{key}:{}", &hex[..24])
        }
    }
}

#[async_trait]
impl PlatformMail for OwnPlatformMail {
    async fn send(&self, mail: &OutgoingEmail) -> Result<MailSent, Error> {
        let mut unconfirmed: Vec<String> = Vec::new();
        let Some(provider) = crate::live::email_send_now(&self.platform) else {
            return Err(Error::other("No email provider is set up here: set up SES (MADOS_SES_*) or SMTP (MADOS_SMTP_*), or connect a relay."));
        };
        let named = NAMED.captures(&mail.from);
        let from_name = match &named {
            None => String::new(),
            Some(found) => match found.get(1) {
                Some(quoted) => serde_json::from_str::<String>(&format!("\"{}\"", quoted.as_str())).map_err(|error| Error::other(error.to_string()))?,
                None => found.get(2).map_or("", |m| m.as_str()).to_owned(),
            },
        };
        let from_name = js::trim(&from_name).to_owned();
        let from = named.as_ref().and_then(|found| found.get(3)).map_or(mail.from.clone(), |m| m.as_str().to_owned());
        let wanted = mail.to.clone();
        let stopped = self.platform.database.system(|db| async move { platform_mail_suppressed(&db, &wanted).await }).await?;
        for to in &mail.to {
            let lowered = js::to_lower(js::trim(to));
            if let Some((_, hit)) = stopped.iter().find(|(address, _)| *address == lowered) {
                log(Severity::Info, "platform mail not sent: the address is suppressed", json!({ "reason": hit.reason }));
                continue;
            }
            let reference = reference_of(mail.key.as_deref(), to);
            let asked = Arc::new(AtomicBool::new(false));
            let flag = asked.clone();
            let request = SendRequest {
                reference: reference.clone(),
                channel: "email".into(),
                to: to.clone(),
                from: Some(from.clone()),
                from_name: if from_name.is_empty() { None } else { Some(from_name.clone()) },
                subject: Some(mail.subject.clone()),
                body: mail.text.clone(),
                html: Some(mail.html.clone()),
                purpose: "transactional".into(),
                tracking: Some(MessageTracking { opens: false, clicks: false }),
                sub_account_id: mail.sub_account_id.clone(),
                headers: mail.headers.as_ref().map(|h| h.iter().map(|(k, v)| (k.clone(), Value::String(v.clone()))).collect()),
                media: mail.attachments.as_ref().map(|list| {
                    list.iter()
                        .map(|a| SendMedia { file_name: a.file_name.clone(), content_type: a.content_type.clone(), content_base64: a.content_base64.clone(), url: None })
                        .collect()
                }),
                ..SendRequest::default()
            };
            let options = SendOptions {
                timeout_ms: provider.timeout_ms().unwrap_or(DEFAULT_SEND_TIMEOUT_MS),
                may_write: Arc::new(move || {
                    flag.store(true, Ordering::SeqCst);
                    true
                }),
            };
            let result = match provider.send(&request, &options).await {
                Ok(result) => result,
                Err(error) if !asked.load(Ordering::SeqCst) => return Err(error),
                Err(_) => SendResult::Uncertain,
            };
            let written = asked.load(Ordering::SeqCst);
            if matches!(result, SendResult::Uncertain) || (matches!(result, SendResult::NotWritten) && written) {
                log(Severity::Warning, "platform mail may have gone: kept as sent, unconfirmed, and not sent again", json!({ "ref": reference }));
                unconfirmed.push(to.clone());
                continue;
            }
            let shown = match &result {
                SendResult::Sent { .. } => continue,
                SendResult::Refused { reason, .. } => return Err(ToolError::new(ErrorCode::InvalidInput, format!("The platform's email to {to} was refused: {reason}")).into()),
                SendResult::Unavailable { reason: Some(reason), .. } => reason.clone(),
                SendResult::Unavailable { reason: None, .. } => "unavailable".into(),
                SendResult::Throttled { .. } => "throttled".into(),
                SendResult::NotWritten => "not_written".into(),
                SendResult::Uncertain => "uncertain".into(),
            };
            return Err(Error::other(format!("The platform's email to {to} did not go: {shown}")));
        }
        Ok(MailSent { unconfirmed })
    }
}
