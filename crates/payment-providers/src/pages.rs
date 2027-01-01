// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::identity::crypto::{hmac_sha256, same_bytes};
use madops_base::identity::jwt::b64url;
use madops_base::js::{encode_uri_component, node_base64};
use madops_base::json::{js_number, stringify};
use madops_base::seams::declared::payments::{StripeExtras, StripeInbound, StripePage, StripeScope};
use madops_base::seams::payment_providers::{PayerCheck, PaymentProvider, ProviderError};
use madops_base::shared::{
    CARD_FIELDS_CHECKED, CARD_FIELDS_ERROR, CARD_FIELDS_HEIGHT, CARD_FIELDS_TOKEN, CARD_FIELDS_TOKENIZE, escape_html, format_currency_en,
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::cards::waits_for_payer;
use crate::client::*;
use crate::{PLATFORM, STRIPE_JS, Stripe};

fn page(nonce: &str, html: String) -> StripePage {
    let policy = format!(
        "default-src 'none'; script-src 'nonce-{nonce}' https://js.stripe.com https://*.js.stripe.com; frame-src https://js.stripe.com https://*.js.stripe.com https://hooks.stripe.com; connect-src https://api.stripe.com https://*.stripe.com; img-src https://*.stripe.com data:; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors https:"
    );
    StripePage {
        html,
        headers: [
            ("content-type".into(), "text/html; charset=utf-8".into()),
            ("cache-control".into(), "no-store".into()),
            ("content-security-policy".into(), policy),
            ("referrer-policy".into(), "no-referrer".into()),
        ]
        .into(),
    }
}

fn fields_script(config: Value) -> String {
    let config = stringify(&config).replace('<', "\\u003c");
    format!(
        r#"(() => {{
  const config = {config};
  const asked = new URLSearchParams(location.search);
  const locale = /^(ar|de|en|es|fr|it|nl|pt|ru)$/.test(asked.get('locale') || '') ? asked.get('locale') : 'auto';
  const stripe = Stripe(config.key, config.account ? {{ stripeAccount: config.account, locale }} : {{ locale }});
  const dark = asked.get('theme') === 'dark';
  const accent = /^#[0-9a-fA-F]{{6}}$/.test(asked.get('accent') || '') ? asked.get('accent') : dark ? '#84adff' : '#155eef';
  const ring = 'rgba(' + [1, 3, 5].map((i) => parseInt(accent.slice(i, i + 2), 16)).join(', ') + ', ' + (dark ? 0.3 : 0.18) + ')';
  document.documentElement.style.colorScheme = dark ? 'dark' : 'light';
  const appearance = {{
    theme: dark ? 'night' : 'stripe',
    labels: 'above',
    variables: {{
      colorPrimary: accent,
      colorBackground: dark ? '#171717' : '#ffffff',
      colorText: dark ? '#ebebeb' : '#333333',
      colorTextSecondary: dark ? '#b3b3b3' : '#666666',
      colorTextPlaceholder: dark ? '#9a9a9a' : '#626262',
      colorDanger: dark ? '#f97066' : '#b42318',
      fontFamily: '"Inter", ui-sans-serif, system-ui, -apple-system, "Segoe UI", Roboto, sans-serif',
      fontSizeBase: '14px',
      borderRadius: '8px',
      spacingUnit: '4px',
      gridRowSpacing: '16px',
      gridColumnSpacing: '12px',
    }},
    rules: {{
      '.Label': {{ fontSize: '13px', fontWeight: '500', color: dark ? '#ebebeb' : '#333333', marginBottom: '6px' }},
      '.Input': {{ border: '1px solid ' + (dark ? '#484848' : '#d6d6d6'), boxShadow: '0 1px 2px rgba(16, 24, 40, 0.05)', padding: '10px 12px' }},
      '.Input:focus': {{ borderColor: accent, boxShadow: '0 0 0 4px ' + ring, outline: 'none' }},
      '.Input--invalid': {{ borderColor: dark ? '#f97066' : '#b42318', boxShadow: 'none' }},
    }},
  }};
  const elements = stripe.elements({{ mode: 'setup', currency: config.currency, paymentMethodCreation: 'manual', allowedPaymentMethodTypes: ['card'], appearance }});
  const ownTerms = asked.get('terms') === 'never' ? {{ terms: {{ card: 'never', applePay: 'never', googlePay: 'never' }} }} : config.account ? {{ terms: {{ card: 'never' }} }} : {{}};
  elements.create('payment', {{ layout: 'tabs', wallets: {{ link: 'never' }}, ...ownTerms, ...(config.country ? {{ defaultValues: {{ billingDetails: {{ address: {{ country: config.country }} }} }} }} : {{}}) }}).mount('#fields');
  const answer = (message) => parent.postMessage(message, '*');
  new ResizeObserver(() => answer({{ type: "{CARD_FIELDS_HEIGHT}", height: Math.ceil(document.documentElement.scrollHeight) }})).observe(document.body);
  addEventListener('message', async (event) => {{
    if (event.source !== parent || !event.data || event.data.type !== "{CARD_FIELDS_TOKENIZE}") return;
    const submitted = await elements.submit();
    if (submitted.error) return answer({{ type: "{CARD_FIELDS_ERROR}", message: submitted.error.message }});
    const made = await stripe.createPaymentMethod({{ elements }});
    if (made.error) return answer({{ type: "{CARD_FIELDS_ERROR}", message: made.error.message }});
    answer({{ type: "{CARD_FIELDS_TOKEN}", token: made.paymentMethod.id }});
  }});
}})();"#
    )
}

fn check_script(config: Value) -> String {
    let data = stringify(&config).replace('<', "\\u003c");
    format!(
        r#"(() => {{
  const config = {data};
  const framed = window.parent !== window;
  const said = document.getElementById('said');
  const button = document.getElementById('go');
  const tell = (ok, message) => {{
    if (framed) parent.postMessage(ok ? {{ type: "{CARD_FIELDS_CHECKED}", ok: true }} : {{ type: "{CARD_FIELDS_CHECKED}", ok: false, message: message || 'Your bank did not confirm it.' }}, '*');
    said.textContent = ok ? 'Your bank confirmed it. You can close this page.' : (message || 'Your bank did not confirm it.');
    button.hidden = true;
  }};
  if (config.run === 'done') return tell(true);
  if (config.run === 'over') return tell(false, config.message);
  const stripe = Stripe(config.key, config.account ? {{ stripeAccount: config.account }} : {{}});
  const run = async () => {{
    button.disabled = true;
    const answer = config.run === 'confirm'
      ? await stripe.confirmCardPayment(config.secret, {{ payment_method: config.paymentMethod }})
      : await stripe.handleNextAction({{ clientSecret: config.secret }});
    if (answer.error) return tell(false, answer.error.message);
    const intent = answer.paymentIntent || answer.setupIntent;
    const status = intent ? intent.status : null;
    tell(status === 'succeeded' || status === 'processing' || status === 'requires_capture', null);
  }};
  if (framed) run();
  else button.addEventListener('click', run);
}})();"#
    )
}

fn valid_expiry(expiry: &str) -> bool {
    !expiry.is_empty() && expiry.bytes().all(|b| b.is_ascii_digit())
}

impl Stripe {
    fn sign(&self, body: &str) -> String {
        b64url(&hmac_sha256(&self.options.link_key, body.as_bytes()))
    }

    fn link(&self, path: &str, target: &str, days: i64) -> String {
        let expiry = (self.now() + days * 86_400_000).div_euclid(1000);
        let body = format!("{target}.{expiry}");
        format!("{}/{path}/{}.{}", self.options.hooks, b64url(body.as_bytes()), self.sign(&body))
    }

    pub fn check_link(&self, account: &str, intent: &str) -> PayerCheck {
        PayerCheck { url: self.link("check", &format!("{account}.{intent}"), 7) }
    }

    pub fn onboarding_link(&self, account: &str) -> String {
        self.link("onboarding", account, 30)
    }

    fn signed_body(&self, token: &str) -> Option<String> {
        let mut pieces = token.split('.');
        let encoded = pieces.next().filter(|s| !s.is_empty())?;
        let mac = pieces.next().filter(|s| !s.is_empty())?;
        let body = String::from_utf8_lossy(&node_base64(encoded)).into_owned();
        same_bytes(self.sign(&body).as_bytes(), mac.as_bytes()).then_some(body)
    }

    fn current(&self, expiry: &str) -> bool {
        valid_expiry(expiry) && expiry.parse::<f64>().is_ok_and(|n| n * 1000.0 >= self.now() as f64)
    }

    fn check_target(&self, token: &str) -> Option<(String, String)> {
        let body = self.signed_body(token)?;
        let (account, rest) = body.split_once('.')?;
        let (intent, expiry) = rest.split_once('.')?;
        if (account != PLATFORM && !has_id("acct", account)) || !(has_id("pi", intent) || has_id("seti", intent)) || !self.current(expiry) {
            return None;
        }
        Some((account.to_owned(), intent.to_owned()))
    }
}

#[async_trait]
impl StripeExtras for Stripe {
    fn provider(&self) -> Arc<dyn PaymentProvider> {
        Arc::new(self.clone())
    }

    async fn read_event(&self, event: &Value, scope: StripeScope) -> Result<Option<StripeInbound>, ProviderError> {
        self.event(event, scope).await
    }

    async fn onboarding(&self, token: &str, back: Option<&str>) -> Result<Option<String>, ProviderError> {
        let Some(account) = self.onboarding_account(token) else { return Ok(None) };
        let query = back.filter(|s| !s.is_empty()).map(|s| format!("?back={}", encode_uri_component(s))).unwrap_or_default();
        let hooks = &self.options.hooks;
        let link = self
            .post_json(
                "/v2/core/account_links",
                None,
                json!({
                    "account": account,
                    "use_case": {"type": "account_onboarding", "account_onboarding": {
                        "refresh_url": format!("{hooks}/onboarding/{token}{query}"),
                        "return_url": format!("{hooks}/onboarded/{token}{query}"),
                    }},
                }),
            )
            .await?;
        Ok(text(&link["url"]).map(str::to_owned))
    }

    fn onboarding_account(&self, token: &str) -> Option<String> {
        let body = self.signed_body(token)?;
        let (account, expiry) = body.split_once('.')?;
        (has_id("acct", account) && self.current(expiry)).then(|| account.to_owned())
    }

    fn fields_page(&self, account: &str, currency: &str, country: Option<&str>) -> StripePage {
        let nonce = Uuid::new_v4().simple().to_string();
        let script = fields_script(json!({
            "key": self.options.publishable_key,
            "account": (account != PLATFORM).then_some(account),
            "currency": currency.to_lowercase(),
            "country": country,
        }));
        let html = format!(
            r#"<!doctype html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<style>body{{margin:0;padding:4px;font:14px system-ui,sans-serif;background:transparent}}</style>
<script src="{STRIPE_JS}" nonce="{nonce}"></script></head><body><div id="fields"></div>
<script nonce="{nonce}">{script}</script></body></html>"#
        );
        page(&nonce, html)
    }

    async fn check_page(&self, token: &str) -> Result<Option<StripePage>, ProviderError> {
        let Some((account, intent_id)) = self.check_target(token) else { return Ok(None) };
        let setup = intent_id.starts_with("seti_");
        let path = if setup { "setup_intents" } else { "payment_intents" };
        let intent = match self.read(&account, &format!("/v1/{path}/{intent_id}")).await {
            Err(ProviderError::Refusal(refusal)) if !refusal.of_this_try() => return Ok(None),
            answer => answer?,
        };
        let error = if intent["last_payment_error"].is_null() { &intent["last_setup_error"] } else { &intent["last_payment_error"] };
        let run = match text(&intent["status"]) {
            Some("succeeded" | "processing" | "requires_capture") => "done",
            Some("requires_action") => "next",
            _ if !setup && waits_for_payer(&intent) => "confirm",
            _ => "over",
        };
        let what = if setup {
            "Your bank asks you to confirm the card you are saving.".to_owned()
        } else {
            let currency = text(&intent["currency"]).unwrap_or("usd").to_uppercase();
            let major = from_stripe_amount(&intent["amount"], &currency) / 1_000_000.0;
            let amount = format_currency_en(major, &currency).unwrap_or_else(|| format!("{} {currency}", js_number(major)));
            let description = text(&intent["description"]).map(|s| format!(" for {s}")).unwrap_or_default();
            format!("Your bank asks you to confirm a payment of {amount}{description}.")
        };
        let what = escape_html(&what);
        let message = if run != "over" {
            None
        } else if intent["status"] == "canceled" {
            Some("This payment was called off, so it can no longer be confirmed.")
        } else {
            Some(why_failed(error, "This can no longer be confirmed."))
        };
        let nonce = Uuid::new_v4().simple().to_string();
        let script = check_script(json!({
            "key": self.options.publishable_key,
            "account": (account != PLATFORM).then_some(&account),
            "secret": if matches!(run, "next" | "confirm") { text(&intent["client_secret"]) } else { None },
            "run": run,
            "paymentMethod": if run == "confirm" { id_of(&error["payment_method"]).or_else(|| id_of(&intent["payment_method"])) } else { None },
            "message": message,
        }));
        let html = format!(
            r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Confirm with your bank</title>
<style>body{{margin:0;padding:12px;font:15px system-ui,sans-serif;max-width:32rem}}button{{font:inherit;padding:8px 14px}}</style>
<script src="{STRIPE_JS}" nonce="{nonce}"></script></head><body><p>{what}</p><p id="said" role="status" aria-live="polite"></p><button id="go" type="button">Confirm with your bank</button>
<script nonce="{nonce}">{script}</script></body></html>"#
        );
        Ok(Some(page(&nonce, html)))
    }
}
