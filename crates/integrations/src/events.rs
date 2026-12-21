// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use axum::http::Method;
use madops_base::clock::SharedClock;
use madops_base::context::{BusinessEventInput, Ctx};
use madops_base::db::{Database, Row};
use madops_base::error::Error;
use madops_base::front::{Answer, Incoming, Reply, hosts::FrontFirst};
use madops_base::kit::{
    Algorithm, Encoding, HmacIngressOptions, SIGNED_TIMESTAMP_TOLERANCE_MS, Timestamp, find_provider_connection, hmac_ingress,
    signature_matches,
};
use madops_base::params;
use madops_base::record::{db_of, json_object, kept, one, place_of};
use madops_base::shared::js::len16;
use madops_base::tool::SignedIngress;
use serde_json::{Value, json};

use crate::{PROVIDER, Setup, connections::COLUMNS};

const TIMESTAMP: &str = "x-slack-request-timestamp";
const SIGNATURE: &str = "x-slack-signature";

pub struct Handshake {
    pub secret: String,
    pub clock: SharedClock,
}

#[async_trait]
impl FrontFirst for Handshake {
    async fn answer(&self, request: &Incoming, _host: &str) -> Option<Answer> {
        if request.method != Method::POST || request.url.path() != "/slack/events/receive" {
            return None;
        }
        let bytes = request.body.as_deref()?;
        let body = String::from_utf8_lossy(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes));
        if len16(&body) > 10_000 || !body.contains("url_verification") {
            return None;
        }
        let parsed: Value = serde_json::from_str(&body).ok()?;
        let challenge = parsed["challenge"].as_str()?;
        if parsed["type"] != "url_verification" || challenge.is_empty() || len16(challenge) > 500 {
            return None;
        }
        let timestamp = request.header(TIMESTAMP)?;
        if timestamp.is_empty() || timestamp.len() > 15 || !timestamp.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let at = timestamp.parse::<i64>().ok()? * 1000;
        if at.abs_diff(self.clock.now()) > SIGNED_TIMESTAMP_TOLERANCE_MS as u64 {
            return None;
        }
        let signature = request.header(SIGNATURE)?;
        if !signature_matches(
            &format!("v0:{timestamp}:{body}"),
            signature.strip_prefix("v0=")?,
            std::slice::from_ref(&self.secret),
            Algorithm::Sha256,
            Encoding::Hex,
        ) {
            return None;
        }
        let mut reply = Reply::default();
        reply.header("cache-control", "no-store");
        Some(reply.body(200, Some("text/plain; charset=utf-8"), challenge.as_bytes().to_vec()))
    }
}

pub fn ingress(setup: Setup) -> SignedIngress {
    let clock = setup.clone();
    hmac_ingress(HmacIngressOptions {
        find: Arc::new(move |provider, reference| {
            let slack = setup.get();
            Box::pin(async move {
                let db = Database::borrow(&slack.platform.database.app).await?;
                let mut found = find_provider_connection(&db, &provider, &reference).await?;
                if let Some(connection) = &mut found
                    && let Some(secret) = slack.signing_secret().await?
                {
                    connection.secrets = vec![secret];
                }
                Ok(found)
            })
        }),
        connection: Arc::new(|input, _| Some((PROVIDER.into(), input["team_id"].as_str()?.to_owned()))),
        accepts: Arc::new(|provider| provider == PROVIDER),
        signed: Arc::new(|_, request| Some(format!("v0:{}:{}", request.headers.get(TIMESTAMP)?, request.body.as_ref()?))),
        signature: Arc::new(|_, request| Some(request.headers.get(SIGNATURE)?.strip_prefix("v0=")?.into())),
        timestamp: Some(Arc::new(|_, request| request.headers.get(TIMESTAMP).cloned().map(Timestamp::Text))),
        event_id: Arc::new(|_, input| input["event_id"].as_str().map(str::to_owned)),
        now: Some(Arc::new(move || clock.get().platform.now())),
        replayed: Some(Arc::new(|mut saved| {
            saved["applied"] = false.into();
            saved
        })),
        algorithm: Algorithm::Sha256,
        encoding: Encoding::Hex,
        quota: None,
        after_region_loss: None,
    })
}

fn message_channel(row: &Row, input: &Value) -> Option<String> {
    let event = &input["event"];
    if input["type"] != "event_callback"
        || event["type"] != "message"
        || event.get("bot_id").is_some()
        || !matches!(event["subtype"].as_str().unwrap_or(""), "" | "me_message" | "thread_broadcast" | "file_share")
    {
        return None;
    }
    let channel = event["channel"].as_str()?;
    let allowed = row.value("channels");
    let channels = allowed.as_array()?;
    if channels.iter().any(|c| c == channel) {
        return Some(channel.into());
    }
    let ids = row.value("channel_ids");
    let (name, _) = ids.as_object()?.iter().find(|(_, id)| *id == channel)?;
    channels.iter().any(|c| c == name).then(|| name.clone())
}

pub async fn receive(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let event_id = input["event_id"].as_str().unwrap_or("");
    let row = one(
        db_of(&ctx)?,
        &format!(
            "SELECT {COLUMNS} FROM slack_connections
         WHERE sub_account_id = $1 AND account_id = $2 AND workspace = $3 AND status = 'connected' ORDER BY connected_at DESC LIMIT 1"
        ),
        params![&place.sub_account_id, &place.account_id, input["team_id"].as_str().unwrap_or("")],
    )
    .await?;
    let Some((row, channel)) = row.as_ref().and_then(|row| message_channel(row, &input).map(|channel| (row, channel))) else {
        return Ok(kept(&ctx, json!({"eventId": event_id, "applied": false, "connectionId": row.map(|row| row.value("id"))})));
    };
    let id = row.string("id");
    ctx.activity.event(BusinessEventInput::new(
        "integrations.slack.message",
        json_object(&json!({
            "connectionId": id, "workspace": row.value("workspace"), "channel": channel,
            "text": input["event"]["text"].as_str().unwrap_or(""), "user": input["event"]["user"],
        })),
    ));
    Ok(json!({"eventId": event_id, "applied": true, "connectionId": id}))
}
