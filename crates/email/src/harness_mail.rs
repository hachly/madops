// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use axum::{
    body::{Body, to_bytes},
    http::{Method, Request},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use madops_base::front::{Reply, routes::routes as front_routes, start::url_host};
use madops_base::identity::jwt::b64url;
use madops_base::seams::engine::{LookupOptions, LookupResult, SendOptions, SendProvider, SendRequest, SendResult};
use madops_base::seams::mail_sync::{self, mail_sync};
use madops_base::seams::networks::{SignIn, SignInOptions, bridge::call, create_sign_in};
use madops_base::seams::relay::{
    RelayError, RelaySignInPort, SignInEnded, SignInFinish, SignInHandle, SignInNetwork, SignInStart, SignInStarted, SignInStatus, SignedIn, handle_of,
};
use madops_base::{Platform, error::Error};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::OnceCell;

use crate::harness::Bridged;
use crate::live::{LiveMailboxSend, LiveMailboxes, MAILBOX_CALLBACK_PATH};
use crate::providers::MailboxService;

pub struct Mailboxes {
    bridged: Bridged,
    own: LiveMailboxes,
    pub signer: Arc<dyn SignIn>,
    host: String,
    pub via_relay: bool,
    bound: OnceCell<bool>,
}

pub async fn install(platform: &Platform, bridge: &Bridged, sender: Arc<dyn SendProvider>) -> Result<Arc<dyn SendProvider>, Error> {
    let key = b64url(&platform.key("mail-sync-notices")?);
    let config = bridge.ask("mailboxes/describe", vec![json!(key)]).await?;
    let hook_base = config["hookBase"].as_str().unwrap_or_default().to_owned();
    let host = url_host(&hook_base).ok_or_else(|| Error::other("Invalid URL"))?;
    let confirm = bridge.clone();
    let signer = create_sign_in(
        &platform.seams,
        SignInOptions {
            key: platform.key("mailbox-sign-in")?.to_vec(),
            hook_base,
            clock: platform.clock.clone(),
            purpose: Some("mailbox".into()),
            path: Some(MAILBOX_CALLBACK_PATH.into()),
            result_key: None,
            confirmation: Some(Arc::new(move |ask| {
                let confirm = confirm.clone();
                Box::pin(async move { Ok(serde_json::from_value(confirm.ask("mailboxes/confirmation", vec![json!(ask)]).await?)?) })
            })),
        },
    )?;
    let mail =
        Arc::new(Mailboxes { bridged: bridge.clone(), own: LiveMailboxes::new(platform.clone()), signer, host, via_relay: config["viaRelay"] == true, bound: OnceCell::new() });
    platform.seams.put(mail.clone());
    crate::email().set_mailboxes(Some(mail.clone()));
    Ok(Arc::new(MailSend { own: LiveMailboxSend::new(platform.clone()), sender, mail, platform: platform.clone() }))
}

pub fn callback(platform: &Platform) -> axum::Router {
    let for_host = platform.seams.clone();
    let for_callback = platform.seams.clone();
    front_routes(platform)
        .on(Method::GET, &format!("{MAILBOX_CALLBACK_PATH}/:network"), Some(Arc::new(move |host| for_host.find::<Mailboxes>().is_some_and(|m| m.host == host))), move |input| {
            let mail = for_callback.find::<Mailboxes>();
            async move {
                let Some(mail) = mail else { return Reply::default().empty(500) };
                let Ok(mut request) = Request::builder().method(input.method).uri(input.url.as_str()).body(Body::empty()) else { return Reply::default().empty(500) };
                *request.headers_mut() = input.headers;
                mail.signer.callback(request).await
            }
        })
        .done()
}

pub async fn push(platform: Platform, input: Value) -> Result<Value, Error> {
    let mut request = Request::builder().method(input["method"].as_str().unwrap_or("POST")).uri(input["url"].as_str().unwrap_or_default());
    for pair in input["headers"].as_array().into_iter().flatten() {
        request = request.header(pair[0].as_str().unwrap_or_default(), pair[1].as_str().unwrap_or_default());
    }
    let request = request.body(Body::from(madops_base::js::node_base64(input["body"].as_str().unwrap_or_default()))).map_err(|e| Error::other(e.to_string()))?;
    let response = mail_sync(&platform.seams)?.receive(request).await;
    let (parts, body) = response.into_parts();
    let headers: Vec<_> = parts.headers.iter().map(|(k, v)| [k.as_str(), v.to_str().unwrap_or_default()]).collect();
    let body = to_bytes(body, madops_base::front::MAX_BODY_BYTES).await.map_err(|e| Error::other(e.to_string()))?;
    Ok(json!({"status":parts.status.as_u16(),"headers":headers,"body":STANDARD.encode(body)}))
}

impl Mailboxes {
    pub async fn bound(&self) -> bool {
        self.bound.get_or_try_init(|| async { self.ask("bound", vec![]).await.map(|value| value == true) }).await.copied().unwrap_or(false)
    }

    pub async fn ask(&self, method: &str, args: Vec<Value>) -> Result<Value, Error> {
        self.bridged.ask(&format!("mailboxes/{method}"), args).await
    }

    async fn relay<T: DeserializeOwned>(&self, method: &str, args: Vec<Value>) -> Result<T, RelayError> {
        let result = call(self.bridged.bridge.as_ref(), &format!("fakes/email/mailboxRelay/{method}"), args).await.map_err(|e| {
            if e.is("RelayUncertain") {
                RelayError::uncertain(e.message)
            } else if e.is("RelayRefusal") {
                RelayError::refusal(
                    e.fields.get("status").and_then(Value::as_u64).unwrap_or_default() as u16,
                    e.message,
                    e.fields.get("code").and_then(Value::as_str).map(str::to_owned),
                )
            } else {
                RelayError::Other(e.message)
            }
        })?;
        serde_json::from_value(result).map_err(|e| RelayError::Other(e.to_string()))
    }
}

#[async_trait]
impl RelaySignInPort for Mailboxes {
    async fn networks(&self) -> Result<Vec<SignInNetwork>, RelayError> {
        self.relay("networks", vec![]).await
    }
    async fn start(&self, input: &SignInStart) -> Result<SignInStarted, RelayError> {
        self.relay("start", vec![json!(input)]).await
    }
    async fn finish(&self, input: &SignInFinish) -> Result<SignedIn, RelayError> {
        self.relay("finish", vec![json!(input)]).await
    }
    async fn status(&self, input: &SignInHandle) -> Result<SignInStatus, RelayError> {
        self.relay("status", vec![json!(input)]).await
    }
    async fn disconnect(&self, input: &SignInHandle) -> Result<SignInEnded, RelayError> {
        self.relay("disconnect", vec![json!(input)]).await
    }
}

fn ours(reference: &str) -> bool {
    reference.starts_with("cred_ms_")
}

#[async_trait]
impl MailboxService for Mailboxes {
    async fn name(&self) -> Option<String> {
        self.own.name().await
    }
    async fn offers(&self, method: &str) -> bool {
        self.own.offers(method).await
    }
    async fn sign_in_link(&self, provider: &str, place: &Value, origin: Option<&str>) -> Option<Result<Value, Error>> {
        self.own.sign_in_link(provider, place, origin).await
    }
    async fn sign_in(&self, provider: &str, credentials: &Value, place: Option<&Value>) -> Result<Value, Error> {
        let answer = self.own.sign_in(provider, credentials, place).await?;
        if self.bound().await && answer["ok"] == true && answer["credentialRef"].as_str().is_some_and(ours) {
            self.ask("connected", vec![json!(provider), answer.clone()]).await?;
        }
        Ok(answer)
    }
    async fn send_only(&self, reference: &str) -> Option<bool> {
        self.own.send_only(reference).await
    }
    async fn signing_secret(&self, reference: &str) -> Option<Result<String, Error>> {
        if ours(reference) {
            return self.own.signing_secret(reference).await;
        }
        Some(self.ask("signingSecret", vec![json!(reference)]).await.map(|v| v.as_str().unwrap_or_default().into()))
    }
    async fn release(&self, reference: &str) -> Option<Result<(), Error>> {
        if handle_of(Some(reference)).is_some() {
            return self.own.release(reference).await;
        }
        if ours(reference) && self.bound().await {
            if let Some(Err(error)) = self.own.release(reference).await {
                return Some(Err(error));
            }
            return Some(self.ask("released", vec![json!(reference)]).await.map(|_| ()));
        }
        Some(self.ask("release", vec![json!(reference)]).await.map(|_| ()))
    }
    async fn changes(&self, reference: &str, cursor: Option<&str>) -> Option<Result<Value, Error>> {
        if ours(reference) && self.bound().await {
            let answer = self.own.changes(reference, cursor).await?;
            if matches!(&answer,Ok(v) if v["ok"]==false && v["reason"]=="revoked") {
                if let Err(error) = self.ask("revoked", vec![json!(reference)]).await {
                    return Some(Err(error));
                }
            }
            return Some(answer);
        }
        Some(self.ask("changes", vec![json!(reference), json!(cursor)]).await)
    }
    async fn backlog(&self, reference: &str) -> Option<f64> {
        if ours(reference) && self.bound().await {
            return self.own.backlog(reference).await;
        }
        self.ask("backlog", vec![json!(reference)]).await.ok().and_then(|v| v.as_f64())
    }
    async fn reconcile(&self) -> Option<Result<(), Error>> {
        if self.bound().await {
            if let Some(Err(error)) = self.own.reconcile().await {
                return Some(Err(error));
            }
            return Some(self.ask("reconcileImap", vec![]).await.map(|_| ()));
        }
        Some(self.ask("reconcile", vec![]).await.map(|_| ()))
    }
}

struct MailSend {
    platform: Platform,
    mail: Arc<Mailboxes>,
    own: LiveMailboxSend,
    sender: Arc<dyn SendProvider>,
}

#[async_trait]
impl SendProvider for MailSend {
    fn timeout_ms(&self) -> Option<i64> {
        self.sender.timeout_ms()
    }
    fn retry_without_receipt(&self) -> Option<bool> {
        self.sender.retry_without_receipt()
    }
    async fn send(&self, r: &SendRequest, options: &SendOptions) -> Result<SendResult, Error> {
        if r.account.as_deref().is_some_and(ours) && self.mail.bound().await {
            return self.own.send(r, options).await;
        }
        self.sender.send(r, options).await
    }
    async fn lookup(&self, reference: &str, options: Option<&LookupOptions>) -> Result<LookupResult, Error> {
        if self.mail.bound().await {
            let sync = mail_sync(&self.platform.seams)?;
            let found = sync.lookup(reference, options.map(|o| mail_sync::LookupOptions { attempt_at: o.attempt_at })).await?;
            if found != LookupResult::Bool(false) {
                return Ok(found);
            }
            return Ok(LookupResult::from_value(&self.mail.ask("fallbackLookup", vec![json!(reference)]).await?));
        }
        self.sender.lookup(reference, options).await
    }
}
