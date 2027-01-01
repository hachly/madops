// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use axum::extract::Request;
use madops_base::front::{Answer, Reply, paths::decode_uri_component};
use madops_base::identity::{
    crypto::{hmac_sha256, random_b64url, same_bytes, sha256},
    jwt::b64url,
    request::header,
};
use madops_base::js::{encode_uri_component, node_base64};
use madops_base::json::stringify;
use madops_base::seams::networks::{ConfirmationAsk, NetworkHelpers, SignIn, SignInOptions, SignInPlace, SignInState};
use madops_base::shared::js::{len16, slice, trim_start};
use madops_base::url::form_urlencoded;
use serde_json::{Value, json};

use crate::page::Page;

const STATE_MS: i64 = 3_600_000;

pub struct Networks;

pub struct Connection {
    options: SignInOptions,
    callback_path: String,
    base: String,
    purpose: String,
}

impl NetworkHelpers for Networks {
    fn create_sign_in(&self, options: SignInOptions) -> Arc<dyn SignIn> {
        Arc::new(Connection::new(options))
    }
}

pub fn params(pairs: &[(&str, &str)]) -> String {
    form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs.iter().copied())
        .finish()
}

pub fn query<'a>(raw: &'a str) -> impl Fn(&str) -> Option<String> + 'a {
    move |name| {
        form_urlencoded::parse(raw.as_bytes())
            .find(|(key, _)| key == name)
            .map(|(_, s)| s.into_owned())
    }
}

pub fn private_reply() -> Reply {
    let mut headers = Reply::default();
    headers.header("cache-control", "no-store");
    headers.header("referrer-policy", "no-referrer");
    headers
}

pub fn failed() -> Answer {
    Reply::default().body(500, Some("text/plain; charset=UTF-8"), b"Internal Server Error".to_vec())
}

impl Connection {
    pub fn new(options: SignInOptions) -> Self {
        let path = options.path.as_deref().unwrap_or("/social/callback").trim_end_matches('/');
        let base = options.hook_base.trim_end_matches('/').to_owned();
        Self {
            callback_path: format!("{path}/"),
            base,
            purpose: options.purpose.clone().unwrap_or_else(|| "social".into()),
            options,
        }
    }

    fn sign(&self, text: &str) -> String {
        b64url(&hmac_sha256(&self.options.key, format!("{}-sign-in:{text}", self.purpose).as_bytes()))
    }

    fn parse(&self, state: &str) -> Option<Value> {
        let (body, given) = state.rsplit_once('.')?;
        if body.is_empty() || len16(state) > 2000 || !same_bytes(given.as_bytes(), self.sign(body).as_bytes()) {
            return None;
        }
        let raw = node_base64(body);
        let v: Value = serde_json::from_str(&String::from_utf8_lossy(&raw)).ok()?;
        if !v["s"].is_string() || !v["n"].is_string() || !v["r"].is_string() || v["e"].as_f64()? <= self.options.clock.now() as f64 {
            return None;
        }
        Some(v)
    }

    pub async fn respond(&self, path: &str, search: &str, cookie: &str) -> Answer {
        let network = path
            .rsplit_once(&self.callback_path)
            .map(|(_, n)| n)
            .filter(|n| (1..=63).contains(&n.len()) && n.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-'))
            .unwrap_or("");
        let get = query(search);
        let state = get("state").unwrap_or_default();
        let message = format!("{}-sign-in", self.purpose);
        let named = self.options.result_key.as_deref().unwrap_or("network");
        let Some(body) = self.read(&state).filter(|v| v.network == network) else {
            return Page::new(
                400,
                &message,
                "This sign-in link is not valid or has expired. Start connecting again from the app.",
            )
            .render();
        };
        let jar = format!("__Host-sign-in-{}", &self.sign(&format!("jar:{state}"))[..16]);
        let given = get("code");
        let kept = cookie
            .split(';')
            .enumerate()
            .find_map(|(i, s)| (if i == 0 { s } else { trim_start(s) }).strip_prefix(&format!("{jar}=")))
            .unwrap_or("");
        let mut code = match &given {
            Some(c) => c.clone(),
            None => {
                let decoded = decode_uri_component(kept);
                if kept.contains('%') && decoded == kept {
                    return failed();
                }
                decoded
            }
        };
        if code.ends_with("#_") {
            code.truncate(code.len() - 2);
        }
        if code.is_empty() {
            let reason = get("error");
            let error = get("error_description").or_else(|| reason.clone());
            let mut result = json!({(named): network,"error":error.as_deref().unwrap_or("no_code")});
            if let Some(reason) = reason {
                result["errorCode"] = json!(slice(&reason, 0, Some(100)));
            }
            result["state"] = json!(state);
            let text = error
                .map(|e| format!("The network did not connect: {}", slice(&e, 0, Some(300))))
                .unwrap_or_else(|| "The network did not hand back a sign-in code.".into());
            let mut page = Page::new(200, &message, &text);
            page.origin = body.origin.as_deref();
            page.result = Some(result);
            return page.render();
        }
        let recipient = match &self.options.confirmation {
            None => None,
            Some(confirm) => match confirm(ConfirmationAsk {
                origin: body.origin.clone(),
                sub_account_id: body.sub_account_id,
                user_id: body.user,
            })
            .await
            {
                Ok(r) => r,
                Err(_) => return failed(),
            },
        };
        let mut address = None;
        if let Some(recipient) = recipient {
            if given.is_some() {
                let mut reply = private_reply();
                reply.header("location", format!("{path}?{}", params(&[("state", &state), ("confirm", "1")])));
                reply.header(
                    "set-cookie",
                    format!(
                        "{jar}={}; Path=/; Max-Age=3600; Secure; HttpOnly; SameSite=Lax",
                        encode_uri_component(&code)
                    ),
                );
                return reply.empty(303);
            }
            let token = self.sign(&format!("confirm:{state}:{code}"));
            let Some(answer) = get("answer") else {
                let mut page = Page::new(
                    200,
                    &message,
                    "Choose Connect only if you started this yourself and want it connected to the Sub-account below.",
                );
                page.heading = Some("Confirm before connecting");
                page.origin = body.origin.as_deref();
                page.recipient = Some(recipient);
                page.fields = vec![("state", state), ("confirm", "1".into()), ("token", token)];
                return page.render();
            };
            if answer != "connect" || !same_bytes(get("token").unwrap_or_default().as_bytes(), token.as_bytes()) {
                let mut page = Page::new(200, &message, "Nothing was connected. You can close this window.");
                page.closes = answer == "cancel";
                return page.render();
            }
            address = Some(format!(
                "{}?{}",
                self.redirect_uri(network),
                params(&[("state", &state), ("code", &code)])
            ));
        }
        let mut page = Page::new(200, &message, "Connected at the network. You can close this window.");
        page.origin = body.origin.as_deref();
        page.result = Some(json!({(named):network,"code":code,"state":state}));
        page.address = address;
        page.render()
    }
}

#[async_trait]
impl SignIn for Connection {
    fn redirect_uri(&self, network: &str) -> String {
        format!("{}{}{network}", self.base, self.callback_path)
    }
    fn state(&self, place: &SignInPlace, network: &str, origin: Option<&str>, object: Option<&str>) -> String {
        let mut body = json!({"s":place.sub_account_id, "n":network, "e":self.options.clock.now()+STATE_MS,"o":origin,"r":random_b64url(9)});
        if let Some(b) = object {
            body["b"] = json!(b);
        }
        if let Some(u) = &place.user_id {
            body["u"] = json!(u);
        }
        if let Some(w) = &place.started_by {
            body["w"] = json!(w);
        }
        let text = b64url(stringify(&body).as_bytes());
        format!("{text}.{}", self.sign(&text))
    }

    fn check(&self, state: &str, place: &SignInPlace, network: &str, object: Option<&str>) -> bool {
        self.parse(state).is_some_and(|b| {
            b["s"] == place.sub_account_id && b["n"] == network && b["b"].as_str() == object && b["u"].as_str() == place.user_id.as_deref()
        })
    }

    fn read(&self, state: &str) -> Option<SignInState> {
        let body = self.parse(state)?;
        let get = |k: &str| body[k].as_str().map(str::to_owned);
        Some(SignInState {
            sub_account_id: get("s")?,
            network: get("n")?,
            expires_at: body["e"].as_f64()? as i64,
            origin: get("o"),
            object: get("b"),
            user: get("w").or_else(|| get("u")),
        })
    }

    fn verifier(&self, state: &str) -> String {
        b64url(&hmac_sha256(&self.options.key, format!("{}-pkce:{state}", self.purpose).as_bytes()))
    }

    fn challenge(&self, state: &str) -> String {
        b64url(&sha256(self.verifier(state).as_bytes()))
    }

    async fn callback(&self, request: Request) -> Answer {
        self.respond(
            request.uri().path(),
            request.uri().query().unwrap_or(""),
            &header(request.headers(), "cookie").unwrap_or_default(),
        )
        .await
    }
}
