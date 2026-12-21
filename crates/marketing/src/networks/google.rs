// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use futures::future::BoxFuture;
use madops_base::seams::networks::{SignIn, SignInPlace};
use serde_json::{Map, Value, json};

use super::grants::{GrantPlace, Keeper, RefreshPolicy, Tokens, fingerprint};
use super::http::{Call, CallError, Caller, Method, TroubleKind, num, pairs, str, trouble};
use super::live::{AppCredentials, Now};

pub type CallFn = Arc<dyn Fn(Call, String) -> BoxFuture<'static, Result<Map<String, Value>, CallError>> + Send + Sync>;

const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";

pub struct GoogleOptions {
    pub app: AppCredentials,
    pub name: String,
    pub label: String,
    pub scopes: Vec<String>,
    pub sign_in: Arc<dyn SignIn>,
    pub keeper: Keeper,
    pub now: Now,
    pub call: CallFn,
    pub http: Caller,
}

#[derive(Clone)]
pub struct GoogleSignIn(Arc<GoogleOptions>);

struct GooglePolicy(Arc<GoogleOptions>);

fn grant_of(options: &GoogleOptions, body: &Map<String, Value>, refresh: Option<String>) -> Result<Tokens, CallError> {
    let access = body.get("access_token").and_then(|v| str(v));
    let seconds = body.get("expires_in").and_then(num);
    let (Some(access), Some(seconds)) = (access, seconds) else {
        return Err(trouble(TroubleKind::Unavailable, format!("{} handed back an incomplete sign-in.", options.label)));
    };
    let mut extra = Map::new();
    extra.insert("scope".into(), json!(body.get("scope").and_then(|v| str(v)).unwrap_or("")));
    Ok(Tokens {
        access: access.to_owned(),
        refresh: body.get("refresh_token").and_then(|v| str(v)).map(str::to_owned).or(refresh),
        expires_at: Some((options.now)() + (seconds * 1000.0) as i64),
        refresh_expires_at: None,
        extra: Some(extra),
    })
}

#[async_trait]
impl RefreshPolicy for GooglePolicy {
    fn label(&self) -> String {
        self.0.label.clone()
    }

    fn app(&self) -> Option<String> {
        Some(fingerprint(&self.0.app.client_id))
    }

    fn due(&self, tokens: &Tokens, at: i64) -> bool {
        tokens.expires_at.is_some_and(|expires| expires - at < 5 * 60_000)
    }

    async fn refresh(&self, tokens: &Tokens) -> Result<Tokens, CallError> {
        let Some(refresh) = tokens.refresh.clone() else {
            return Err(trouble(TroubleKind::Revoked, format!("{}'s sign-in can no longer be renewed. Connect it again.", self.0.label)));
        };
        let app = &self.0.app;
        let mut asked = Call::new(Method::Post, TOKEN_URL);
        asked.form = Some(pairs(&[("client_id", app.client_id.clone()), ("client_secret", app.client_secret.clone()), ("grant_type", "refresh_token".into()), ("refresh_token", refresh.clone())]));
        asked.timeout_ms = Some(20_000);
        let body = (self.0.call)(asked, "renewing the sign-in".into()).await?;
        grant_of(&self.0, &body, Some(refresh))
    }
}

pub fn google_sign_in(options: GoogleOptions) -> GoogleSignIn {
    GoogleSignIn(Arc::new(options))
}

impl GoogleSignIn {
    pub fn policy(&self) -> Arc<dyn RefreshPolicy> {
        Arc::new(GooglePolicy(self.0.clone()))
    }

    pub fn authorize(&self, place: &SignInPlace, origin: Option<&str>) -> String {
        let o = &self.0;
        let state = o.sign_in.state(place, &o.name, origin, None);
        let query = pairs(&[
            ("client_id", o.app.client_id.clone()),
            ("redirect_uri", o.sign_in.redirect_uri(&o.name)),
            ("response_type", "code".into()),
            ("scope", o.scopes.join(" ")),
            ("access_type", "offline".into()),
            ("prompt", "select_account consent".into()),
            ("code_challenge", o.sign_in.challenge(&state)),
            ("code_challenge_method", "S256".into()),
            ("state", state.clone()),
        ]);
        format!("https://accounts.google.com/o/oauth2/v2/auth?{}", super::http::search_string(&query))
    }

    pub async fn exchange(&self, code: &str, state: Option<&str>) -> Result<Tokens, CallError> {
        let o = &self.0;
        let mut form = pairs(&[
            ("code", code.to_owned()),
            ("client_id", o.app.client_id.clone()),
            ("client_secret", o.app.client_secret.clone()),
            ("redirect_uri", o.sign_in.redirect_uri(&o.name)),
            ("grant_type", "authorization_code".into()),
        ]);
        if let Some(state) = state {
            form.push(("code_verifier".into(), o.sign_in.verifier(state)));
        }
        let mut asked = Call::new(Method::Post, TOKEN_URL);
        asked.form = Some(form);
        asked.timeout_ms = Some(30_000);
        let body = (o.call)(asked, "the sign-in".into()).await?;
        grant_of(o, &body, None)
    }

    pub async fn lasting(&self, tokens: &Tokens, place: &GrantPlace, subject: &str) -> Result<Option<String>, CallError> {
        if let Some(refresh) = &tokens.refresh {
            return Ok(Some(refresh.clone()));
        }
        Ok(self.0.keeper.previous(place, &self.0.name, subject).await?.and_then(|t| t.refresh))
    }

    pub async fn give_back(&self, tokens: &Tokens) -> Result<(), CallError> {
        let mut asked = Call::new(Method::Post, "https://oauth2.googleapis.com/revoke");
        asked.form = Some(pairs(&[("token", tokens.refresh.clone().unwrap_or_else(|| tokens.access.clone()))]));
        asked.timeout_ms = Some(15_000);
        let answer = (self.0.http)(asked).await?;
        if answer.status != 200 && !(answer.status == 400 && answer.text().contains("invalid_token")) {
            let kind = if answer.status >= 500 { TroubleKind::Unavailable } else { TroubleKind::Refused };
            return Err(trouble(kind, format!("Google did not take the sign-in back ({}).", answer.status)));
        }
        Ok(())
    }
}
