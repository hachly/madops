// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::front::http_client::{FetchOptions, fetch};
use madops_base::js::js_keys;
use madops_base::json::{js_number, normalize_numbers, stringify};
use madops_base::seams::payment_providers::{ACCESS_REVOKED, CARD_DECLINED, KEYS_REFUSED, PAYER_MUST_APPROVE, PROVIDER_BUSY, PROVIDER_UNAVAILABLE, ProviderError, ProviderRefusal};
use madops_base::shared::money::{charge_step, minor_unit};
use madops_base::url::form_urlencoded::Serializer;
use serde_json::{Value, json};

use crate::{PLATFORM, Stripe};

pub const MAX_SAFE: i64 = 9_007_199_254_740_991;

pub fn text(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| !s.is_empty())
}

pub fn id_of(v: &Value) -> Option<&str> {
    text(v).or_else(|| text(&v["id"]))
}

pub fn list(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

pub fn prorates(line: &Value) -> bool {
    line["parent"]["subscription_item_details"]["proration"] == true || line["parent"]["invoice_item_details"]["proration"] == true
}

pub fn paid_until(lines: &[Value]) -> Option<f64> {
    let charged = lines.iter().filter(|line| line["parent"]["subscription_item_details"]["proration_details"]["credited_items"].is_null());
    let mut periods: Vec<(f64, f64)> = charged.filter_map(|line| Some((line["period"]["start"].as_f64().unwrap_or(0.0), line["period"]["end"].as_f64()?))).collect();
    periods.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    periods.last().map(|(_, end)| *end)
}

pub fn has_id(prefix: &str, id: &str) -> bool {
    id.strip_prefix(prefix).and_then(|s| s.strip_prefix('_')).is_some_and(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'))
}

pub fn stripe_id<'a>(prefix: &str, id: &'a str) -> Result<&'a str, ProviderError> {
    if has_id(prefix, id) { Ok(id) } else { Err(refused("invalid_request", "The payment provider does not know this payment.")) }
}

pub fn required_id(v: &Value, kind: &str) -> Result<String, ProviderError> {
    text(&v["id"]).map(str::to_owned).ok_or_else(|| ProviderError::failed(format!("Stripe answered a {kind} with no id")))
}

pub fn metadata_query(key: &str, value: &str) -> String {
    let escaped = value.replace('\\', "\\\\").replace('\'', "\\'");
    format!("metadata['{key}']:'{escaped}'")
}

pub fn refused(code: &str, message: impl Into<String>) -> ProviderError {
    ProviderRefusal::new(code, message).into()
}

pub fn decline_code(error: &Value) -> Option<&str> {
    text(&error["decline_code"]).or_else(|| text(&error["code"]))
}

pub fn why_failed<'a>(error: &'a Value, unsaid: &'a str) -> &'a str {
    match text(&error["code"]) {
        Some("payment_intent_authentication_failure" | "setup_intent_authentication_failure") => "The bank did not confirm this payment. Try again, or use another card.",
        _ => text(&error["message"]).unwrap_or(unsaid),
    }
}

pub fn authentication_required(error: &Value) -> bool {
    error["code"] == "authentication_required" || error["decline_code"] == "authentication_required"
}

fn unit(code: &str) -> i64 {
    match code {
        "ISK" | "UGX" => 10_000,
        "MGA" => 1_000_000,
        _ => minor_unit(code),
    }
}

pub fn to_stripe_amount(micros: i64, currency: &str) -> Result<i64, ProviderError> {
    let code = currency.to_uppercase();
    if !(1..=MAX_SAFE).contains(&micros) || micros % charge_step(&code) != 0 {
        let shown = js_number(micros as f64 / 1_000_000.0);
        return Err(refused("invalid_amount", format!("The payment provider cannot take {shown} {code} exactly.")));
    }
    Ok(micros / unit(&code))
}

pub fn safe_integer(value: &Value) -> Option<i64> {
    value.as_f64().filter(|n| n.fract() == 0.0 && n.abs() <= MAX_SAFE as f64).map(|n| n as i64)
}

pub fn from_stripe_amount(amount: &Value, currency: &str) -> f64 {
    safe_integer(amount).unwrap_or(0) as f64 * unit(&currency.to_uppercase()) as f64
}

pub fn received(intent: &Value, currency: &str) -> f64 {
    let amount = &intent["amount_received"];
    from_stripe_amount(if amount.is_null() { &intent["amount"] } else { amount }, currency)
}

fn stripe_form(params: &Value) -> String {
    fn append(out: &mut Serializer<'_, String>, name: &str, value: &Value) {
        match value {
            Value::Object(fields) => {
                for key in js_keys(fields) {
                    if fields[key].is_null() {
                        continue;
                    }
                    let field = if name.is_empty() { key.clone() } else { format!("{name}[{key}]") };
                    append(out, &field, &fields[key]);
                }
            }
            Value::Array(items) => {
                for (index, item) in items.iter().enumerate() {
                    append(out, &format!("{name}[{index}]"), item);
                }
            }
            Value::String(s) => {
                out.append_pair(name, s);
            }
            Value::Null => {
                out.append_pair(name, "");
            }
            _ => {
                out.append_pair(name, &stringify(value));
            }
        }
    }
    let mut out = Serializer::new(String::new());
    append(&mut out, "", params);
    out.finish()
}

fn error_of(status: u16, error: &Value) -> ProviderError {
    let kind = text(&error["type"]);
    if status >= 500 || status == 409 || matches!(kind, Some("idempotency_error" | "api_error")) {
        let suffix = kind.map(|k| format!(" ({k})")).unwrap_or_default();
        return ProviderError::failed(format!("Stripe answered {status}{suffix}"));
    }
    let code = decline_code(error);
    match status {
        403 if code == Some("account_invalid") => refused(ACCESS_REVOKED, "This Payment account is no longer connected; nothing was charged."),
        401 | 403 => refused(PROVIDER_UNAVAILABLE, KEYS_REFUSED),
        429 => refused(PROVIDER_BUSY, "The payment provider is busy; nothing was charged. Try again in a moment."),
        400 | 402 | 404 => refused(code.unwrap_or("invalid_request"), text(&error["message"]).unwrap_or("The payment provider refused.")),
        _ => ProviderError::failed(format!("Stripe answered {status}")),
    }
}

enum Request<'a> {
    Get,
    Delete,
    Form(Option<&'a str>),
    Json(Option<&'a str>),
}

impl Stripe {
    async fn request(&self, ask: Request<'_>, account: &str, path: &str, fields: Value) -> Result<Value, ProviderError> {
        madops_base::outside::my_turn().await;
        let mut headers =
            vec![("authorization".into(), format!("Bearer {}", self.options.secret_key)), ("stripe-version".into(), self.options.version.clone())];
        if account != PLATFORM {
            headers.push(("stripe-account".into(), account.to_owned()));
        }
        if let Request::Form(Some(key)) | Request::Json(Some(key)) = ask {
            headers.push(("idempotency-key".into(), key.to_owned()));
        }
        let mut url = format!("{}{path}", self.options.api);
        let (method, body) = match ask {
            Request::Get | Request::Delete => {
                let query = stripe_form(&fields);
                if !query.is_empty() {
                    url.push('?');
                    url.push_str(&query);
                }
                (if matches!(ask, Request::Get) { "GET" } else { "DELETE" }, None)
            }
            Request::Json(_) => {
                headers.push(("content-type".into(), "application/json".into()));
                ("POST", Some(stringify(&fields).into_bytes()))
            }
            Request::Form(_) => {
                headers.push(("content-type".into(), "application/x-www-form-urlencoded".into()));
                ("POST", Some(stripe_form(&fields).into_bytes()))
            }
        };
        let mut tries = 0;
        let (answer, parsed) = loop {
            let options =
                FetchOptions { method: Some(method.to_owned()), headers: headers.clone(), body: body.clone(), timeout_ms: Some(self.options.timeout_ms), ..Default::default() };
            let answer = fetch(&url, options).await.map_err(|e| ProviderError::failed(e.to_string()))?;
            let parsed = serde_json::from_str::<Value>(&answer.text()).map(normalize_numbers).unwrap_or(Value::Null);
            tries += 1;
            if tries == 6 || parsed["error"]["code"] != "idempotency_key_in_use" {
                break (answer, parsed);
            }
            tokio::time::sleep(std::time::Duration::from_millis(tries * 300)).await;
        };
        if (200..300).contains(&answer.status) {
            return Ok(if parsed.is_object() { parsed } else { json!({}) });
        }
        let error = &parsed["error"];
        if answer.status == 402 && path.starts_with("/v1/subscriptions/") {
            let asks = error["code"] == "subscription_payment_intent_requires_action" || authentication_required(error);
            return Err(refused(if asks { PAYER_MUST_APPROVE } else { CARD_DECLINED }, text(&error["message"]).unwrap_or("The card was declined.")));
        }
        let held = &error["payment_intent"];
        if answer.status == 402 && authentication_required(error) && text(&held["id"]).is_some() {
            if method == "POST" && path == "/v1/payment_intents" {
                return Ok(held.clone());
            }
            return Err(ProviderError::failed("The payment waits for the payer to pass their bank check."));
        }
        Err(error_of(answer.status, error))
    }

    pub async fn get(&self, account: &str, path: &str, fields: Value) -> Result<Value, ProviderError> {
        self.request(Request::Get, account, path, fields).await
    }

    pub async fn read(&self, account: &str, path: &str) -> Result<Value, ProviderError> {
        self.get(account, path, json!({})).await
    }

    pub async fn read_first(&self, account: &str, path: &str) -> Result<Value, ProviderError> {
        self.read(account, path).await.map_err(|e| match e {
            ProviderError::Refusal(_) => e,
            ProviderError::Failed(_) => {
                refused(PROVIDER_UNAVAILABLE, "The payment provider could not be reached, so nothing was charged or refunded. Try again in a moment.")
            }
        })
    }

    pub async fn post(&self, account: &str, path: &str, key: Option<&str>, fields: Value) -> Result<Value, ProviderError> {
        self.request(Request::Form(key), account, path, fields).await
    }

    pub async fn post_json(&self, path: &str, key: Option<&str>, body: Value) -> Result<Value, ProviderError> {
        self.request(Request::Json(key), PLATFORM, path, body).await
    }

    pub async fn delete(&self, account: &str, path: &str) -> Result<Value, ProviderError> {
        self.request(Request::Delete, account, path, json!({})).await
    }
}
