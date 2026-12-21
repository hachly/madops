// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::Mutex;

use async_trait::async_trait;
use axum::body::to_bytes;
use madops_base::error::Error;
use madops_base::front::{Answer, Incoming, Reply};
use madops_base::identity::crypto::sha256_hex;
use madops_base::kit::{Algorithm, Encoding, SIGNED_TIMESTAMP_TOLERANCE_MS, signature_matches};
use madops_base::seams::Seams;
use madops_base::seams::declared::relay::relay_event_receiver;
use madops_base::seams::relay::{RELAY_KEY_HEADER, RelayKey, TakenAnswer, TakenBegin, TakenEvents};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const RELAY_EVENT_PATH: &str = "/relay/v1/event";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RelayEvent {
    pub to: String,
    pub body: String,
}

#[derive(Default)]
pub struct MemoryTaken(Mutex<HashMap<String, (String, Option<TakenAnswer>)>>);

#[async_trait]
impl TakenEvents for MemoryTaken {
    async fn begin(&self, id: &str, digest: &str) -> Result<TakenBegin, Error> {
        let mut events = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(match events.get(id) {
            None => {
                events.insert(id.to_owned(), (digest.to_owned(), None));
                TakenBegin::Run
            }
            Some((original, _)) if original != digest => TakenBegin::Different,
            Some((_, Some(answer))) => TakenBegin::Answered(answer.clone()),
            Some((_, None)) => TakenBegin::Running,
        })
    }

    async fn finish(&self, id: &str, answer: Option<TakenAnswer>) -> Result<(), Error> {
        let mut events = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if answer.is_none() {
            events.remove(id);
        } else if let Some(entry) = events.get_mut(id) {
            entry.1 = answer;
        }
        Ok(())
    }
}

pub fn verify_relay(request: &Incoming, body: &str, secrets: &[String], now: i64) -> Option<String> {
    let id = request.header("webhook-id")?;
    let at = request.header("webhook-timestamp")?;
    let signature = request.header("webhook-signature")?;
    let signed = signature.strip_prefix("v1,")?;
    if id.is_empty() || !(1..=12).contains(&at.len()) || !at.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if now.abs_diff(at.parse::<i64>().ok()? * 1000) > SIGNED_TIMESTAMP_TOLERANCE_MS as u64 {
        return None;
    }
    signature_matches(&format!("{id}.{at}.{body}"), signed, secrets, Algorithm::Sha256, Encoding::Base64).then_some(id)
}

pub(crate) fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)).into_owned()
}

pub(crate) fn refusal(status: u16, reason: &str) -> Answer {
    Reply::default().json(status, &json!({ "reason": reason }))
}

pub async fn relay_events(request: &Incoming, key: Option<&RelayKey>, now: i64, receivers: &Seams, taken: Option<&dyn TakenEvents>) -> Result<Answer, Error> {
    let body = text(request.body.as_deref().unwrap_or_default());
    let id = key
        .filter(|k| request.header(RELAY_KEY_HEADER).as_ref() == Some(&k.id))
        .and_then(|k| verify_relay(request, &body, std::slice::from_ref(&k.secret), now));
    let Some(id) = id else {
        return Ok(refusal(401, "The relay key or the signature is not this install's."));
    };
    let parsed = serde_json::from_str::<Value>(&body).unwrap_or(Value::Null);
    let (Some(to), Some(inner)) = (parsed["to"].as_str(), parsed["body"].as_str()) else {
        return Ok(refusal(400, "The body is not a relay event."));
    };
    let Some(receiver) = relay_event_receiver(receivers, to) else {
        return Ok(refusal(404, &format!("This install has no receiver {to}.")));
    };
    let Some(taken) = taken else {
        return Ok(receiver.receive(inner).await);
    };
    match taken.begin(&id, &sha256_hex(&body)).await? {
        TakenBegin::Different => return Ok(refusal(422, "This event id was used for a different event.")),
        TakenBegin::Running => return Ok(refusal(503, "An earlier post of this event is still being taken.")),
        TakenBegin::Answered(answer) => return Ok(Reply::default().body(answer.status, Some("application/json"), answer.body.into_bytes())),
        TakenBegin::Run => {}
    }
    let (parts, stream) = receiver.receive(inner).await.into_parts();
    let status = parts.status.as_u16();
    let bytes = match to_bytes(stream, usize::MAX).await {
        Ok(bytes) => bytes,
        Err(error) => {
            taken.finish(&id, None).await?;
            return Err(Error::other(error.to_string()));
        }
    };
    let body = text(&bytes);
    let saved = (status < 500 && !matches!(status, 401 | 429)).then(|| TakenAnswer { status, body: body.clone() });
    taken.finish(&id, saved).await?;
    let content_type = parts.headers.get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("application/json");
    Ok(Reply::default().body(status, Some(content_type), body.into_bytes()))
}
