// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use madops_base::Platform;
use madops_base::db::{Param, TxOptions};
use madops_base::error::Error;
use madops_base::front::reply::Reply;
use madops_base::front::{Answer, Incoming};
use madops_base::js::date_parse;
use madops_base::json::{iso_ms, normalize_numbers, stringify};
use madops_base::seams::code_runtime::{FetchAnswer, FetchRequest, Reach, fetch_headers, internet_network, reach_out};
use madops_base::seams::declared::conversations::{sign_app_webhook, telnyx_text_event};
use madops_base::seams::declared::twilio::{require_carrier_media, staged_media};
use madops_base::secrets::secrets;
use madops_base::shared::js::trim;
use madops_base::url::Url;
use serde_json::{Map, Value, json};

use crate::relay_events::deliver;
use crate::telnyx::{E164, Telnyx, object as record, telnyx_message_error, telnyx_signed};
use crate::telnyx_voice::{Voice, events::receive, find_connection, tenant_of};

const EVENT_KEY: &str = "SELECT p.data->>'secretId' AS secret_id FROM phone.objects n
           JOIN phone.objects c ON (c.account_id,c.sub_account_id)=(n.account_id,n.sub_account_id)
             AND c.kind='own-carrier' AND c.key=n.data->>'ownProviderId'
           JOIN platform_objects p ON (p.account_id,p.sub_account_id)=(n.account_id,n.sub_account_id)
             AND p.id::text=c.key AND p.kind='own-provider'
          WHERE n.account_id=$1 AND n.sub_account_id=$2 AND n.kind='number' AND n.key=$3 AND n.deleted_at IS NULL
            AND n.data->>'status'='active' AND n.data->>'source'='own-provider' AND n.data->>'messagingProfileId'=$4
            AND n.data->'abilities' ? $5 AND c.deleted_at IS NULL AND c.data->>'connectionId'=$6
            AND c.data->>'status'='connected' AND p.deleted_at IS NULL AND p.data->>'provider'='telnyx'
            AND p.data->>'kind'='phone' AND p.data->>'status'='healthy' LIMIT 1";

fn status(code: u16) -> Answer {
    Reply::default().empty(code)
}

fn failed(error: &Error) -> Answer {
    eprintln!("{}", serde_json::json!({ "level": "ERROR", "message": "telnyx", "error": error.to_string() }));
    Reply::default().body(500, Some("text/plain; charset=UTF-8"), b"Internal Server Error".to_vec())
}

fn text(value: Option<&Value>) -> String {
    value.and_then(Value::as_str).unwrap_or("").to_owned()
}

enum Opened {
    Answer(Answer),
    Data(Vec<u8>, Map<String, Value>),
}

fn open(request: &Incoming) -> Opened {
    let json = request.header("content-type").is_some_and(|v| v.to_lowercase().starts_with("application/json"));
    if !json || !request.has_header("telnyx-signature-ed25519") {
        return Opened::Answer(status(403));
    }
    let raw = request.body.clone().map(|b| b.to_vec()).unwrap_or_default();
    if raw.len() > 256 * 1024 {
        return Opened::Answer(status(413));
    }
    match serde_json::from_str::<Value>(&String::from_utf8_lossy(&raw)) {
        Ok(parsed) => Opened::Data(raw, record(normalize_numbers(parsed).get("data"))),
        Err(_) => Opened::Answer(status(403)),
    }
}

async fn event_key(platform: &Platform, account_id: &str, sub_account_id: &str, connection_id: &str, number: &str, profile: &str, ability: &str) -> Result<Option<String>, Error> {
    let tenant = tenant_of(account_id, sub_account_id, "carrier");
    let params = [account_id, sub_account_id, number, profile, ability, connection_id].map(|p| Param::Text(p.to_owned()));
    platform
        .database
        .with_tenant(&tenant, &TxOptions::default(), move |db| async move {
            let rows = db.query(EVENT_KEY, &params).await?;
            let Some(id) = rows.first().and_then(|r| r.str("secret_id")).filter(|id| !id.is_empty()) else { return Ok(None) };
            let value = secrets::get(&db, &id, "platform.own-provider-keys").await?;
            let Some(value) = value.filter(|v| !v.is_empty()) else { return Ok(None) };
            let keys: Value = serde_json::from_str(&value)?;
            Ok(Some(text(keys.get("publicKey"))).filter(|k| !k.is_empty()))
        })
        .await
}

pub(crate) fn media_url(link: &str) -> Option<Url> {
    let url = Url::parse(link).ok()?;
    (url.scheme() == "https" && url.username().is_empty() && url.password().is_none() && url.port().is_none()).then_some(url)
}

pub(crate) async fn download(platform: &Platform, url: &Url, limit: usize, timeout_ms: u64) -> Result<Option<FetchAnswer>, Error> {
    let reach = Reach {
        network: internet_network(&platform.seams)?,
        allow_hosts: [url.host_str().unwrap_or_default().to_owned()].into(),
        blocked: Vec::new(),
        max_response_bytes: limit,
        timeout_ms: Some(timeout_ms),
        stopped: None,
    };
    let request = FetchRequest { url: url.to_string(), method: "GET".into(), headers: Vec::new(), body: None };
    let file = reach_out(&reach, request).await?;
    Ok((file.status == 200 && !file.body.is_empty() && file.body.len() <= limit).then_some(file))
}

async fn received_media(platform: &Platform, items: &[Value]) -> (Vec<Value>, bool) {
    let mut media = Vec::new();
    let mut missed = items.len() > 10;
    let mut remaining = 5 * 1024 * 1024;
    for item in items.iter().take(10) {
        let Some(url) = media_url(&text(item.get("url"))) else {
            missed = true;
            continue;
        };
        if remaining == 0 || item.get("size").and_then(Value::as_f64).is_some_and(|size| size > remaining as f64) {
            missed = true;
            continue;
        }
        let Ok(Some(file)) = download(platform, &url, remaining, 10_000).await else {
            missed = true;
            continue;
        };
        let mime = fetch_headers(&file.headers).into_iter().find(|(name, _)| name == "content-type")
            .map(|(_, value)| value).filter(|v| !v.is_empty()).unwrap_or_else(|| text(item.get("content_type")));
        let content_type = mime.split(';').next().map(trim).filter(|s| !s.is_empty()).unwrap_or("application/octet-stream");
        let mut name: String = url.path().rsplit('/').next().unwrap_or_default().chars().take(180)
            .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '_' }).collect();
        if name.is_empty() {
            name = format!("media-{}", media.len() + 1);
        }
        media.push(json!({ "fileName": name, "contentType": content_type, "contentBase64": STANDARD.encode(&file.body) }));
        remaining -= file.body.len();
    }
    (media, missed)
}

pub async fn events(platform: Platform, request: Incoming) -> Answer {
    let (raw, data) = match open(&request) {
        Opened::Answer(answer) => return answer,
        Opened::Data(raw, data) => (raw, data),
    };
    let payload = record(data.get("payload"));
    let kind = text(data.get("event_type"));
    let inbound = kind == "message.received";
    if !inbound && kind != "message.sent" && kind != "message.finalized" {
        return status(403);
    }
    let direction = if inbound { "inbound" } else { "outbound" };
    let channel = text(payload.get("type"));
    if payload.get("direction").and_then(Value::as_str) != Some(direction) || !matches!(channel.as_str(), "SMS" | "MMS") {
        return status(403);
    }
    let recipient = match payload.get("to") {
        Some(Value::Array(to)) if to.len() == 1 => record(to.first()),
        _ => Map::new(),
    };
    let to = text(recipient.get("phone_number"));
    let from = text(record(payload.get("from")).get("phone_number"));
    let number = if inbound { to.clone() } else { from.clone() };
    let organization = text(payload.get("organization_id"));
    let profile = text(payload.get("messaging_profile_id"));
    let event_id = text(data.get("id"));
    let provider_id = text(payload.get("id"));
    let ids = [&organization, &profile, &event_id, &provider_id];
    if !ids.iter().all(|id| !id.is_empty() && id.encode_utf16().count() <= 200) || !E164.is_match(&to) || from.is_empty() || (!inbound && !E164.is_match(&from)) {
        return status(403);
    }
    let checked = async {
        let Some(account) = find_connection(&platform, "telnyx", &organization).await? else { return Ok(status(403)) };
        let Some(sub_account_id) = account.sub_account_id.as_deref().filter(|s| !s.is_empty()) else { return Ok(status(403)) };
        let ability = if channel == "MMS" { "mms" } else { "sms" };
        let public_key = event_key(&platform, &account.account_id, sub_account_id, &account.id, &number, &profile, ability).await?;
        let Some(public_key) = public_key else { return Ok(status(403)) };
        let now = platform.now();
        if !telnyx_signed(&raw, &request, &public_key, now) {
            return Ok(status(403));
        }
        let Some(line) = find_connection(&platform, "twilio", &number).await? else { return Ok(status(403)) };
        let Some(secret) = line.secrets.first().filter(|s| !s.is_empty()) else { return Ok(status(403)) };
        if line.account_id != account.account_id || line.sub_account_id != account.sub_account_id {
            return Ok(status(403));
        }

        let mut event = json!({ "carrier": "telnyx", "organization": organization, "number": number, "eventId": event_id, "providerId": provider_id });
        if inbound {
            let items = payload.get("media").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
            let (media, missed) = received_media(&platform, items).await;
            let received = text(payload.get("received_at"));
            let time = if received.is_empty() { text(data.get("occurred_at")) } else { received };
            event["kind"] = json!("message");
            event["from"] = json!(from);
            event["text"] = json!(text(payload.get("text")));
            event["at"] = json!(date_parse(&time).map(iso_ms));
            event["media"] = Value::Array(media);
            event["missedMedia"] = json!(missed);
        } else {
            let result = match text(recipient.get("status")).as_str() {
                "sent" => "sent",
                "delivered" => "delivered",
                "sending_failed" => "failed",
                "delivery_failed" => "undelivered",
                _ => return Ok(status(204)),
            };
            let error = telnyx_message_error(if matches!(result, "failed" | "undelivered") { payload.get("errors") } else { None });
            let telnyx = Telnyx { platform: platform.clone() };
            event["kind"] = json!("status");
            event["status"] = json!(result);
            event["to"] = json!(to);
            event["ref"] = json!(telnyx.receipt_ref(&text(payload.get("webhook_url")), &profile, &from, &to));
            event["errorCode"] = json!(error.code);
            event["reason"] = json!(error.reason);
        }
        let parsed = telnyx_text_event().parse(&event).map_err(|issues| Error::other(issues.into_iter().map(|i| i.message).collect::<Vec<_>>().join("; ")))?;
        let body = stringify(&parsed);
        let signature = sign_app_webhook(secret, &body, now.div_euclid(1000));
        let envelope = stringify(&json!({ "provider": "telnyx", "connection": number, "payload": body, "signature": signature }));
        let answer = deliver(&platform, "/conversations/events/receive", &envelope).await;
        Ok(status(match answer.status().as_u16() {
            200..=299 => 204,
            429 | 500.. => 503,
            _ => 403,
        }))
    };
    checked.await.unwrap_or_else(|error: Error| failed(&error))
}

pub async fn voice(platform: Platform, request: Incoming) -> Answer {
    let (raw, body) = match open(&request) {
        Opened::Answer(answer) => return answer,
        Opened::Data(raw, body) => (raw, body),
    };
    match receive(&Voice::new(&platform), &request, &raw, Value::Object(body)).await {
        Ok(code) => status(code),
        Err(error) => failed(&error),
    }
}

pub async fn media(platform: Platform, request: Incoming) -> Answer {
    let token = request.url.path().strip_prefix("/telnyx/media/").unwrap_or("").to_owned();
    let found = async { require_carrier_media(&platform.seams)?.media(&token).await };
    match found.await {
        Ok(file) => staged_media(file),
        Err(error) => failed(&error),
    }
}
