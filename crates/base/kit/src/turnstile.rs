// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use madops_base_core::context::{Ctx, OutsideAgain, OutsideOptions};
use madops_base_core::error::{Error, ErrorCode, ToolError};
use madops_base_core::ids::random_uuid;
use madops_base_schema as z;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub const TURNSTILE_ACTIONS: [&str; 2] = ["signup", "form_submit"];
const SITEVERIFY: &str = "https://challenges.cloudflare.com/turnstile/v0/siteverify";

pub fn turnstile_prompt() -> z::Schema {
    z::object([("siteKey", z::string()), ("action", z::enumeration(&TURNSTILE_ACTIONS)), ("cData", z::string())])
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnstilePrompt {
    pub site_key: String,
    pub action: String,
    pub c_data: String,
}

impl TurnstilePrompt {
    pub fn to_json(&self) -> Value {
        json!({ "siteKey": self.site_key, "action": self.action, "cData": self.c_data })
    }
}

#[async_trait]
pub trait Turnstile: Send + Sync {
    fn site_key(&self) -> String;
    async fn verify(&self, response: &str, hostname: &str, prompt: &TurnstilePrompt) -> Result<bool, Error>;
}

struct Cloudflare {
    site_key: String,
    secret_key: String,
    client: reqwest::Client,
}

pub fn create_turnstile(site_key: &str, secret_key: &str) -> Arc<dyn Turnstile> {
    let client = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap_or_default();
    Arc::new(Cloudflare { site_key: site_key.to_owned(), secret_key: secret_key.to_owned(), client })
}

#[async_trait]
impl Turnstile for Cloudflare {
    fn site_key(&self) -> String {
        self.site_key.clone()
    }

    async fn verify(&self, response: &str, hostname: &str, prompt: &TurnstilePrompt) -> Result<bool, Error> {
        let body = form_urlencoded::Serializer::new(String::new()).append_pair("secret", &self.secret_key).append_pair("response", response).append_pair("idempotency_key", &random_uuid()).finish();
        for _ in 0..2 {
            let sent = self
                .client
                .post(SITEVERIFY)
                .header("content-type", "application/x-www-form-urlencoded;charset=UTF-8")
                .body(body.clone())
                .timeout(Duration::from_millis(4_000))
                .send()
                .await;
            let Ok(reply) = sent else { continue };
            let status = reply.status().as_u16();
            if (300..400).contains(&status) {
                continue;
            }
            if !reply.status().is_success() {
                if status >= 500 || status == 429 {
                    continue;
                }
                return Ok(false);
            }
            let Ok(result) = reply.json::<Value>().await else { continue };
            let text = |key: &str| result.get(key).and_then(Value::as_str).map(str::to_owned);
            return Ok(result.get("success") == Some(&Value::Bool(true))
                && text("hostname").as_deref() == Some(hostname)
                && text("action").as_deref() == Some(prompt.action.as_str())
                && text("cdata").as_deref() == Some(prompt.c_data.as_str()));
        }
        Err(ToolError::new(ErrorCode::Internal, "The visitor check is unavailable. Try again in a moment.").into())
    }
}

pub fn visitor_prompt(service: &dyn Turnstile, ctx: &Ctx, action: &str) -> TurnstilePrompt {
    let tenant = &ctx.tenant;
    let asked = serde_json::to_string(&json!([tenant.account_id, tenant.sub_account_id, tenant.principal.id, action])).unwrap_or_default();
    let c_data = Sha256::digest(asked.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    TurnstilePrompt { site_key: service.site_key(), action: action.to_owned(), c_data }
}

pub async fn require_turnstile(service: Option<Arc<dyn Turnstile>>, ctx: &Ctx, action: &str) -> Result<(), Error> {
    let Some(service) = service else { return Ok(()) };
    if let Some(page) = &ctx.visitor_page {
        if let Some(token) = page.response.as_ref().filter(|t| !t.is_empty() && t.encode_utf16().count() <= 2048) {
            let prompt = visitor_prompt(&*service, ctx, action);
            let (token, hostname) = (token.clone(), page.hostname.clone());
            let checked = ctx
                .services
                .outside(
                    Box::new(move |_| Box::pin(async move { service.verify(&token, &hostname, &prompt).await.map(Value::Bool) })),
                    Some(OutsideOptions { limit_seconds: Some(12), again: Ok(OutsideAgain::ChecksFirst) }),
                )
                .await?;
            if checked == Value::Bool(true) {
                return Ok(());
            }
        }
    }
    Err(ToolError::invalid("Complete the visitor check and try again.").into())
}
