// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use axum::body::Body;
use axum::http::{Method, Request as HttpRequest, StatusCode};
use hmac::{Hmac, KeyInit, Mac};
use madops_base::Platform;
use madops_base::error::Error;
use madops_base::front::log::{Severity, log};
use madops_base::front::paths::decode_uri_component;
use madops_base::front::routes::{routes, via_api};
use madops_base::front::origin_host;
use madops_base::front::start::whatwg_url;
use madops_base::identity::request::js_host;
use madops_base::front::{Answer, Incoming, Reply};
use madops_base::kit::ingress::timestamped_signature_matches;
use madops_base::params;
use madops_base::seams::declared::payments::{StripeExtras, StripePage, StripeScope, stripe};
use madops_base::seams::payment_providers::{PaymentProvider, ProviderEvent};
use madops_base::urls;
use regex::Regex;
use serde_json::{Value, json};
use sha2::Sha256;

use crate::standing::{look_soon, read_and_hand_on};
use crate::tools::events::{STILL_TO_RECORD, event_payment_account};

pub const STRIPE_HOOKS: &str = "/hooks/stripe";

static ACCOUNT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(acct_[A-Za-z0-9_]+|platform)$").expect("account pattern"));
static CURRENCY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-zA-Z]{3}$").expect("currency pattern"));
static COUNTRY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Z]{2}$").expect("country pattern"));

struct WebhookSecrets {
    account: Option<String>,
    connect: Option<String>,
}

fn webhook_secrets(platform: &Platform) -> WebhookSecrets {
    let read = |name: &str| platform.env(name).map(str::to_owned);
    WebhookSecrets { account: read("MADOS_STRIPE_WEBHOOK_SECRET"), connect: read("MADOS_STRIPE_CONNECT_WEBHOOK_SECRET") }
}

pub async fn stripe_signed(body: &str, header: Option<&str>, secret: &str, now: i64) -> Result<bool, Error> {
    let mut timestamp = "";
    let mut signatures = Vec::new();
    for part in header.unwrap_or("").split(',') {
        let Some(at) = part.find('=') else { continue };
        let name = madops_base::front::log::js_trim(&part[..at]);
        let value = madops_base::front::log::js_trim(&part[at + 1..]);
        if name == "t" {
            timestamp = value;
        } else if name == "v1" && !value.is_empty() && signatures.len() < 8 {
            signatures.push(value);
        }
    }
    Ok(timestamped_signature_matches(timestamp, body, &signatures, secret, now))
}

fn page(status: u16, title: &str, text: Option<&str>) -> Answer {
    let mut reply = Reply::default();
    reply.header("cache-control", "no-store");
    reply.header("content-security-policy", "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'");
    reply.header("referrer-policy", "no-referrer");
    let html = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>{title}</title></head><body style=\"font:16px system-ui,sans-serif;max-width:32rem;margin:4rem auto;padding:0 1rem\"><h1 style=\"font-size:1.25rem\">{title}</h1>{}</body></html>",
        text.map(|t| format!("<p>{t}</p>")).unwrap_or_default()
    );
    reply.body(status, Some("text/html; charset=utf-8"), html.into_bytes())
}

fn answer_json(status: u16, body: Value) -> Answer {
    let mut reply = Reply::default();
    reply.header("cache-control", "no-store");
    reply.json(status, &body)
}

fn served(page: StripePage) -> Answer {
    let mut reply = Reply::default();
    for (name, value) in page.headers {
        reply.header(&name, value);
    }
    reply.body(200, Some("text/plain;charset=UTF-8"), page.html.into_bytes())
}

fn moved(to: &str) -> Answer {
    let mut reply = Reply::default();
    reply.header("location", to);
    reply.header("cache-control", "no-store");
    reply.header("referrer-policy", "no-referrer");
    reply.empty(302)
}

fn failed() -> Answer {
    Reply::default().body(500, Some("text/plain; charset=UTF-8"), b"Internal Server Error".to_vec())
}

pub(crate) fn hmac_hex(secret: &str, text: &str) -> String {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(secret.as_bytes()).expect("HMAC takes a key of any length");
    mac.update(text.as_bytes());
    mac.finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) async fn deliver(platform: &Platform, envelope: String) -> Answer {
    let base = format!("{}/", hook_base(platform).trim_end_matches('/'));
    let Some(url) = urls::url_join(&base, "payments/events/receive") else { return failed() };
    let request = HttpRequest::builder().method(Method::POST).uri(url).header("content-type", "application/json").body(Body::from(envelope));
    let answer = match request {
        Ok(request) => via_api(&platform.seams)(request).await,
        Err(_) => return failed(),
    };
    if answer.status() != StatusCode::CONFLICT {
        return answer;
    }
    let (mut parts, body) = answer.into_parts();
    let Ok(body) = axum::body::to_bytes(body, usize::MAX).await else { return failed() };
    if serde_json::from_slice::<Value>(&body).is_ok_and(|said| said["error"]["reason"] == STILL_TO_RECORD) {
        parts.status = StatusCode::TOO_EARLY;
    }
    Answer::from_parts(parts, Body::from(body))
}

pub(crate) async fn hand_on(platform: &Platform, provider: &dyn PaymentProvider, payment_account_id: &str, provider_account_id: &str, event: &ProviderEvent) -> Result<Answer, Error> {
    let payload = madops_base::json::stringify(&serde_json::to_value(event).map_err(|e| Error::other(e.to_string()))?);
    let signature = hmac_hex(&provider.signing_secret(Some(provider_account_id)), &payload);
    let envelope = json!({ "provider": provider.id(), "paymentAccountId": payment_account_id, "payload": payload, "signature": signature });
    Ok(deliver(platform, madops_base::json::stringify(&envelope)).await)
}

async fn is_account_host(platform: &Platform, provider: &str, provider_account_id: &str, host: &str) -> Result<bool, Error> {
    let (provider, provider_account_id, host) = (provider.to_owned(), provider_account_id.to_owned(), host.to_lowercase());
    platform
        .database
        .system(|db| async move {
            let found = db
                .query(
                    "SELECT 1 FROM payments.accounts a JOIN identity.hosts h ON h.account_id = a.account_id AND h.kind = 'app' AND h.removed_at IS NULL
            WHERE a.provider = $1 AND a.provider_account_id = $2 AND a.deleted_at IS NULL AND h.host = $3 LIMIT 1",
                    params![provider.as_str(), provider_account_id.as_str(), host.as_str()],
                )
                .await?;
            Ok::<_, Error>(!found.is_empty())
        })
        .await
}

async fn payment_account_of(platform: &Platform, provider: &str, provider_account_id: &str) -> Result<Option<String>, Error> {
    let (provider, provider_account_id) = (provider.to_owned(), provider_account_id.to_owned());
    platform.database.system(|db| async move { event_payment_account(&db, &provider, &provider_account_id).await }).await
}

async fn event(platform: &Platform, extras: &Arc<dyn StripeExtras>, scope: StripeScope, request: &Incoming) -> Result<Answer, Error> {
    let secrets = webhook_secrets(platform);
    let secret = match scope {
        StripeScope::Account => secrets.account,
        StripeScope::Connect => secrets.connect,
    };
    let Some(secret) = secret else { return Ok(answer_json(404, json!({ "error": "This Stripe endpoint is not set up here." }))) };
    let body = madops_base::front::rest::body_text(request);
    if !stripe_signed(&body, request.header("stripe-signature").as_deref(), &secret, platform.now()).await? {
        return Ok(answer_json(400, json!({ "error": "The signature does not match." })));
    }
    let Ok(parsed) = serde_json::from_str::<Value>(&body) else { return Ok(answer_json(400, json!({ "error": "The body is not JSON." }))) };
    let Some(inbound) = extras.read_event(&parsed, scope).await.map_err(crate::common::provider_error)? else {
        return Ok(answer_json(200, json!({ "received": true, "applied": false })));
    };
    let provider = extras.provider();
    let payment_account_id = if inbound.provider_account_id == "platform" {
        Some("platform".to_owned())
    } else {
        payment_account_of(platform, provider.id(), &inbound.provider_account_id).await?
    };
    let Some(payment_account_id) = payment_account_id else {
        log(Severity::Warning, "stripe event for no Payment account", json!({ "eventId": inbound.event.id, "type": inbound.event.type_, "providerAccountId": inbound.provider_account_id }));
        return Ok(answer_json(200, json!({ "received": true, "applied": false })));
    };
    let answer = if inbound.event.type_ == "account.updated" {
        match read_and_hand_on(platform, provider.as_ref(), &inbound.provider_account_id, Some(&inbound.event)).await {
            Ok(Some(answer)) => answer,
            Ok(None) => return Ok(answer_json(200, json!({ "received": true, "applied": false }))),
            Err(error) => {
                log(Severity::Warning, "stripe account not read", json!({ "eventId": inbound.event.id, "paymentAccountId": payment_account_id, "error": error.to_string() }));
                return Ok(answer_json(503, json!({ "error": "Not applied yet; send it again." })));
            }
        }
    } else {
        hand_on(platform, provider.as_ref(), &payment_account_id, &inbound.provider_account_id, &inbound.event).await?
    };
    let status = answer.status().as_u16();
    if (200..300).contains(&status) {
        return Ok(answer_json(200, json!({ "received": true })));
    }
    if status == 425 {
        return Ok(answer_json(425, json!({ "error": "Not applied yet; send it again." })));
    }
    let said = axum::body::to_bytes(answer.into_body(), usize::MAX).await.map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    if status == 401 || status == 404 {
        log(Severity::Warning, "stripe event taken by no one", json!({ "eventId": inbound.event.id, "type": inbound.event.type_, "paymentAccountId": payment_account_id, "status": status }));
        return Ok(answer_json(200, json!({ "received": true, "applied": false })));
    }
    log(
        Severity::Warning,
        "stripe event not applied yet",
        json!({ "eventId": inbound.event.id, "type": inbound.event.type_, "paymentAccountId": payment_account_id, "status": status, "answer": madops_base::shared::js::slice(&said, 0, Some(500)) }),
    );
    Ok(answer_json(503, json!({ "error": "Not applied yet; send it again." })))
}

async fn post(platform: Platform, request: Incoming) -> Answer {
    let Some(extras) = stripe(&platform.seams) else { return failed() };
    let path = request.url.path().strip_prefix(STRIPE_HOOKS).unwrap_or("").to_owned();
    if path == "/events/connect" || path == "/events/account" {
        let scope = if path == "/events/connect" { StripeScope::Connect } else { StripeScope::Account };
        return match event(&platform, &extras, scope, &request).await {
            Ok(answer) => answer,
            Err(error) => {
                log(Severity::Error, "stripe event failed", json!({ "error": error.to_string() }));
                answer_json(500, json!({ "error": "Not applied; send it again." }))
            }
        };
    }
    answer_json(404, json!({ "error": "Not found." }))
}

fn provider_message(error: &madops_base::seams::payment_providers::ProviderError) -> String {
    match error {
        madops_base::seams::payment_providers::ProviderError::Refusal(refusal) => refusal.message.clone(),
        madops_base::seams::payment_providers::ProviderError::Failed(error) => error.to_string(),
    }
}

fn query(request: &Incoming, name: &str) -> Option<String> {
    request.url.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.into_owned())
}

async fn get(platform: Platform, request: Incoming) -> Answer {
    let Some(extras) = stripe(&platform.seams) else { return failed() };
    let path = request.url.path().strip_prefix(STRIPE_HOOKS).unwrap_or("").to_owned();
    if path == "/fields" {
        let account = query(&request, "account").unwrap_or_default();
        let currency = query(&request, "currency").unwrap_or_else(|| "usd".to_owned());
        if !ACCOUNT.is_match(&account) || !CURRENCY.is_match(&currency) {
            return page(404, "Not found", None);
        }
        let country = query(&request, "country").unwrap_or_default();
        return served(extras.fields_page(&account, &currency, COUNTRY.is_match(&country).then_some(country.as_str())));
    }
    if let Some(token) = path.strip_prefix("/check/") {
        return match extras.check_page(&decode_uri_component(token)).await {
            Err(error) => {
                log(Severity::Warning, "stripe check page failed", json!({ "error": provider_message(&error) }));
                page(503, "Your bank check could not be opened", Some("Reload this page in a moment"))
            }
            Ok(None) => page(404, "This link has expired", Some("Ask the business for a new link to confirm your payment")),
            Ok(Some(check)) => served(check),
        };
    }
    let back = query(&request, "back");
    if let Some(token) = path.strip_prefix("/onboarding/") {
        return match extras.onboarding(&decode_uri_component(token), back.as_deref()).await {
            Err(_) => failed(),
            Ok(None) => page(404, "This link has expired", Some("Open Payment accounts in settings and choose Continue setup for a fresh link")),
            Ok(Some(to)) => moved(&to),
        };
    }
    if path == "/onboarded" || path.starts_with("/onboarded/") {
        let account = path.strip_prefix("/onboarded/").and_then(|token| extras.onboarding_account(&decode_uri_component(token)));
        if let Some(account) = &account
            && let Err(error) = look_soon(&platform, extras.provider().id(), account)
        {
            log(Severity::Warning, "Payment account not read again", json!({ "error": error.to_string() }));
        }
        let to = back.as_deref().filter(|b| !b.is_empty()).and_then(whatwg_url);
        if let (Some(account), Some(to)) = (account, to)
            && to.protocol == "https:"
            && let Ok(url) = urls::join(&request.url, &to.href)
        {
            match is_account_host(&platform, extras.provider().id(), &account, &js_host(&url)).await {
                Ok(true) => return moved(&to.href),
                Ok(false) => {}
                Err(_) => return failed(),
            }
        }
        return page(200, "Stripe has your details", Some("You can close this tab"));
    }
    page(404, "Not found", None)
}

pub fn stripe_routes(platform: &Platform) -> axum::Router {
    let at = platform.clone();
    let on_hook_host: madops_base::front::routes::HostTest = Arc::new(move |host: &str| origin_host(&hook_base(&at)).is_some_and(|hook| host == hook) && stripe(&at.seams).is_some());
    let (posting, getting) = (platform.clone(), platform.clone());
    routes(platform)
        .on(Method::POST, &format!("{STRIPE_HOOKS}/*"), Some(on_hook_host.clone()), move |request| post(posting.clone(), request))
        .on(Method::GET, &format!("{STRIPE_HOOKS}/*"), Some(on_hook_host), move |request| get(getting.clone(), request))
        .done()
}

fn hook_base(platform: &Platform) -> String {
    platform.settings().map(|s| s.hook_base.clone()).unwrap_or_default()
}
