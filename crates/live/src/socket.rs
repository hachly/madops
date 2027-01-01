// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, WebSocket};
use madops_base::clock::SharedClock;
use madops_base::identity::crypto::{hmac_sha256, same_bytes};
use madops_base::identity::jwt::{b64url_decode, decode_jwt};
use serde_json::{Value, json};
use tokio::time::{Instant, interval_at, sleep};
use uuid::Uuid;

use crate::hub::{Hub, Subscription};

const PING_SECONDS: u64 = 25;

struct Claims {
    subject: String,
    expires: i64,
    channel: Option<String>,
}

fn verify(secret: &str, token: &str, now: i64) -> Option<Claims> {
    let (input, signature) = token.rsplit_once('.')?;
    let (header, _) = input.split_once('.')?;
    let header: Value = serde_json::from_slice(&b64url_decode(header)?).ok()?;
    if header["alg"] != "HS256"
        || header.get("crit").is_some()
        || !same_bytes(&hmac_sha256(secret.as_bytes(), input.as_bytes()), &b64url_decode(signature)?)
    {
        return None;
    }
    let claims = decode_jwt(token)?;
    let subject = claims.get("sub")?.as_str()?;
    let expires = claims.get("exp")?.as_i64()?.checked_mul(1000)?;
    if subject.is_empty() || expires <= now || claims.get("iat").is_some_and(|v| !v.is_number()) {
        return None;
    }
    if let Some(nbf) = claims.get("nbf")
        && nbf.as_i64()? > now.div_euclid(1000)
    {
        return None;
    }
    let channel = match claims.get("channel") {
        Some(value) => Some(value.as_str()?.to_owned()),
        None => None,
    };
    Some(Claims {
        subject: subject.into(),
        expires,
        channel,
    })
}

pub struct Socket {
    pub hub: Arc<Hub>,
    pub clock: SharedClock,
    pub secret: String,
}

struct Session {
    connection: Option<Claims>,
    following: Option<Subscription>,
    expires: i64,
}

type Refusal = (u16, &'static str);
const BAD_REQUEST: Refusal = (3501, "bad request");
const DENIED: Refusal = (103, "permission denied");

impl Socket {
    async fn command(&self, session: &mut Session, command: &Value) -> Result<Value, Refusal> {
        let now = self.clock.now();
        if let Some(connect) = command.get("connect") {
            let invalid = (3500, "invalid token");
            if session.connection.is_some() {
                return Err(BAD_REQUEST);
            }
            let claims = verify(&self.secret, connect["token"].as_str().ok_or(invalid)?, now).ok_or(invalid)?;
            session.expires = claims.expires;
            session.connection = Some(claims);
            return Ok(json!({ "connect": { "client": Uuid::new_v4().to_string(), "version": "6.10.2", "ping": PING_SECONDS, "pong": true } }));
        }
        let connection = session.connection.as_ref().ok_or(BAD_REQUEST)?;
        let Some(subscribe) = command.get("subscribe") else {
            return Ok(json!({ "error": { "code": 104, "message": "method not found" } }));
        };
        let feed = subscribe["channel"].as_str().ok_or(DENIED)?;
        if let Some(previous) = &session.following {
            if previous.feed == feed {
                return Ok(json!({ "error": { "code": 105, "message": "already subscribed" } }));
            }
            return Err(DENIED);
        }
        let claims = verify(&self.secret, subscribe["token"].as_str().ok_or(DENIED)?, now).ok_or(DENIED)?;
        if connection.expires <= now || claims.subject != connection.subject || claims.channel.as_deref() != Some(feed) {
            return Err(DENIED);
        }
        session.expires = connection.expires.min(claims.expires);
        let sub = self.hub.subscribe(feed).await.map_err(|_| (3000, "the live updates service cannot be reached"))?;
        let reply = json!({ "subscribe": { "recoverable": true, "epoch": sub.epoch, "offset": sub.offset, "positioned": true } });
        session.following = Some(sub);
        Ok(reply)
    }

    async fn receive(&self, socket: &mut WebSocket, session: &mut Session, text: &str) -> Result<(), ()> {
        for line in text.lines().filter(|line| !line.trim().is_empty()) {
            let Ok(command @ Value::Object(_)) = serde_json::from_str(line) else {
                return refuse(socket, None, BAD_REQUEST).await;
            };
            if command.as_object().is_some_and(|fields| fields.is_empty()) {
                continue;
            }
            let id = command.get("id");
            let mut reply = match self.command(session, &command).await {
                Ok(reply) => reply,
                Err(error) => return refuse(socket, id, error).await,
            };
            if let Some(id) = id {
                reply["id"] = id.clone();
            }
            send(socket, reply).await?;
        }
        Ok(())
    }

    pub async fn follow(self: Arc<Self>, mut socket: WebSocket) {
        let period = Duration::from_secs(PING_SECONDS);
        let mut ping = interval_at(Instant::now() + period, period);
        let mut session = Session {
            connection: None,
            following: None,
            expires: self.clock.now() + 10_000,
        };
        loop {
            let remaining = session.expires.saturating_sub(self.clock.now());
            if remaining <= 0 {
                break;
            }
            tokio::select! {
                _ = sleep(Duration::from_millis(remaining as u64)) => break,
                _ = ping.tick() => {
                    if send(&mut socket, json!({})).await.is_err() {
                        break;
                    }
                }
                incoming = socket.recv() => match incoming {
                    Some(Ok(Message::Text(text))) => {
                        if self.receive(&mut socket, &mut session, &text).await.is_err() {
                            return;
                        }
                    }
                    Some(Ok(Message::Binary(_))) => {
                        let _ = refuse(&mut socket, None, BAD_REQUEST).await;
                        return;
                    }
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                    _ => break,
                },
                push = next(&mut session.following) => {
                    let Some(push) = push else { break };
                    if self.clock.now() >= session.expires || send(&mut socket, push).await.is_err() {
                        break;
                    }
                }
            }
        }
        let _ = socket.send(Message::Close(None)).await;
    }
}

async fn next(following: &mut Option<Subscription>) -> Option<Value> {
    let Some(sub) = following else { return std::future::pending().await };
    let (offset, data) = sub.receiver.recv().await.ok()?;
    Some(json!({ "push": { "channel": sub.feed, "pub": { "data": data.sent(), "offset": offset } } }))
}

async fn refuse(socket: &mut WebSocket, id: Option<&Value>, (code, message): Refusal) -> Result<(), ()> {
    let mut reply = json!({ "error": { "code": code, "message": message } });
    if let Some(id) = id {
        reply["id"] = id.clone();
    }
    send(socket, reply).await?;
    let _ = socket
        .send(Message::Close(Some(CloseFrame {
            code: 3500,
            reason: message.into(),
        })))
        .await;
    Err(())
}

async fn send(socket: &mut WebSocket, message: Value) -> Result<(), ()> {
    socket.send(Message::Text(message.to_string().into())).await.map_err(|_| ())
}
