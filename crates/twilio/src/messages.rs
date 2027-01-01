// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::LazyLock;

use async_trait::async_trait;
use madops_base::error::Error;
use madops_base::identity::crypto::sha256_hex;
use madops_base::js::{date_parse, encode_uri_component, node_base64};
use madops_base::params;
use madops_base::seams::declared::twilio::CarrierMedia;
use madops_base::seams::engine::{LookupOptions, LookupResult, SendOptions, SendProvider, SendRequest, SendResult, WriteFailure, failed_after_write};
use regex::Regex;
use serde_json::{Value, json};

use crate::Twilio;
use crate::client::{Call, TwilioError};
use crate::paths::{ASKED_AGAIN, MEDIA_PATH, TEXT_STATUS_PATH};
use crate::store::SENDS_KEPT_DAYS;

pub static E164: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\+[1-9][0-9]{6,14}$").unwrap());
pub static SENDER_REF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^sender-name:[0-9a-f-]{36}$").unwrap());
const PAGE_SIZE: usize = 50;

fn outcome(error: TwilioError) -> SendResult {
    if error.not_written {
        return SendResult::NotWritten;
    }
    if error.status == 429 || matches!(error.code.as_deref(), Some("20429" | "14107" | "21611" | "30022")) {
        return SendResult::Throttled {
            retry_after_seconds: error.retry_after_seconds,
        };
    }
    if error.status == 0
        || failed_after_write(&WriteFailure {
            status: Some(error.status.into()),
            ..Default::default()
        })
    {
        return SendResult::Uncertain;
    }
    SendResult::Refused {
        reason: error.message,
        code: error.code,
    }
}

impl Twilio {
    pub(crate) async fn sent(&self, reference: &str, account: &str, sid: &str) {
        let _ = self
            .execute("UPDATE twilio.sends SET provider_id = $3 WHERE ref = $1 AND account_sid = $2", params![reference, account, sid])
            .await;
    }

    async fn other_sends(&self, sids: Vec<&str>, reference: &str) -> Result<HashSet<String>, Error> {
        if sids.is_empty() {
            return Ok(HashSet::new());
        }
        let rows = self
            .query(
                "SELECT provider_id FROM twilio.sends WHERE provider_id = ANY ($1::text[]) AND ref <> $2",
                params![sids.as_slice(), reference],
            )
            .await?;
        Ok(rows.iter().map(|r| r.string("provider_id")).collect())
    }
}

#[async_trait]
impl SendProvider for Twilio {
    fn retry_without_receipt(&self) -> Option<bool> {
        Some(true)
    }

    async fn send(&self, request: &SendRequest, options: &SendOptions) -> Result<SendResult, Error> {
        let from = request.from.as_deref().or(request.account.as_deref()).unwrap_or_default();
        let named_ref = request.account.as_deref().filter(|s| SENDER_REF.is_match(s));
        let named = if let Some(reference) = named_ref {
            let Some(sender) = self.stored_sender(reference).await?.filter(|n| n.name == from) else {
                return Ok(SendResult::Refused {
                    reason: format!("Not sent: the sender name {from} is not held in our carrier account, so it cannot text."),
                    code: None,
                });
            };
            Some(sender)
        } else {
            None
        };
        if named.is_none() && !E164.is_match(from) {
            return Ok(SendResult::Refused {
                reason: "Not sent: a text goes from one of our numbers, and none was named.".into(),
                code: None,
            });
        }
        if !E164.is_match(&request.to) {
            return Ok(SendResult::Refused {
                reason: format!("Not sent: {} is not a phone number in international form.", request.to),
                code: None,
            });
        }
        let account = if let Some(named) = &named {
            named.account_sid.clone()
        } else if let Some(held) = self.number(from).await?.filter(|n| n.number_sid.is_some()) {
            held.account_sid
        } else {
            return Ok(SendResult::Refused {
                reason: format!("Not sent: {from} is not held in our carrier account, so it cannot text."),
                code: None,
            });
        };
        let mut links = Vec::new();
        for file in request.media.iter().flatten() {
            if let Some(url) = file.url.as_ref().filter(|url| url.starts_with("https://")) {
                links.push(url.clone());
            }
            if !file.content_base64.is_empty() {
                let token = self.store.put_media(&file.content_type, &node_base64(&file.content_base64)).await?;
                links.push(format!("{}{MEDIA_PATH}/{token}", self.hook_base));
            }
        }
        self.execute(
            "INSERT INTO twilio.sends (ref, account_sid, from_number, to_number, body_sha256) VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (ref) DO UPDATE SET account_sid = EXCLUDED.account_sid, from_number = EXCLUDED.from_number, to_number = EXCLUDED.to_number,
           body_sha256 = EXCLUDED.body_sha256, provider_id = NULL, created_at = now()",
            params![&request.reference, &account, from, &request.to, sha256_hex(&request.body)],
        )
        .await?;
        self.sweep().await?;
        let sender = named_ref.map(|r| format!("&sender={}", encode_uri_component(r))).unwrap_or_default();
        let query = format!("?ref={}{sender}", encode_uri_component(&request.reference));
        let mut call = Call::new("POST", format!("/2010-04-01/Accounts/{account}/Messages.json"))
            .form(json!({
                "MessagingServiceSid":named.map(|n|n.service_sid),
                "From":from,
                "To":request.to,
                "Body":request.body,
                "MediaUrl":links,
                "StatusCallback":format!("{}{TEXT_STATUS_PATH}{query}{ASKED_AGAIN}",self.hook_base)
            }))
            .timeout(options.timeout_ms.max(0) as u64);
        call.before_write = Some(options.may_write.clone());
        let answer = match self.request(call).await {
            Ok(value) => value,
            Err(error) => return Ok(outcome(error)),
        };
        let Some(sid) = answer["sid"].as_str().filter(|s| !s.is_empty()) else {
            return Ok(SendResult::Uncertain);
        };
        self.sent(&request.reference, &account, sid).await;
        Ok(SendResult::Sent {
            provider_id: Some(sid.to_owned()),
            recipient: None,
        })
    }

    async fn lookup(&self, reference: &str, options: Option<&LookupOptions>) -> Result<LookupResult, Error> {
        let rows = self.query("SELECT * FROM twilio.sends WHERE ref = $1", params![reference]).await?;
        let Some(row) = rows.first() else {
            let forgotten = options.is_some_and(|o| self.platform.now() - o.attempt_at > i64::from(SENDS_KEPT_DAYS - 1) * 86_400_000);
            return Ok(if forgotten { LookupResult::Unknown } else { LookupResult::Bool(false) });
        };
        if let Some(sid) = row.str("provider_id") {
            return Ok(LookupResult::ProviderId(sid));
        }
        let call = Call::new("GET", format!("/2010-04-01/Accounts/{}/Messages.json", row.string("account_sid")))
            .query(json!({"From":row.string("from_number"),"To":row.string("to_number"),"PageSize":PAGE_SIZE}));
        let Ok(page) = self.request(call).await else { return Ok(LookupResult::Null) };
        let Some(recorded) = row.ms("created_at") else {
            return Ok(LookupResult::Null);
        };
        let hash = row.string("body_sha256");
        let Some(messages) = page["messages"].as_array() else {
            return Ok(LookupResult::Unknown);
        };
        let made = |message: &Value| message["date_created"].as_str().and_then(date_parse);
        let mut unknown = !page["next_page_uri"].is_null() && !messages.iter().filter_map(made).any(|at| at < recorded - 6_000);
        let mut near = Vec::new();
        for message in messages {
            let Some(at) = made(message) else {
                unknown = true;
                continue;
            };
            if !(recorded - 6_000..=recorded + 120_000).contains(&at) {
                continue;
            }
            let (Some(sid), Some(body)) = (message["sid"].as_str().filter(|s| !s.is_empty()), message["body"].as_str()) else {
                unknown = true;
                continue;
            };
            near.push((sid, sha256_hex(body) == hash && at >= recorded.div_euclid(1000) * 1000));
        }
        let Ok(others) = self.other_sends(near.iter().map(|(sid, _)| *sid).collect(), reference).await else {
            return Ok(LookupResult::Null);
        };
        for (sid, this) in near {
            if others.contains(sid) {
                continue;
            }
            if this {
                self.sent(reference, &row.string("account_sid"), sid).await;
                return Ok(LookupResult::ProviderId(sid.to_owned()));
            }
            unknown = true;
        }
        Ok(if unknown { LookupResult::Unknown } else { LookupResult::Bool(false) })
    }
}
