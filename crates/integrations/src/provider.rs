// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::Platform;
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::front::hosts::FrontFirst;
use madops_base::json::JsonObject;
use madops_base::kit::{Algorithm, Encoding, signature_matches};
use madops_base::record::Place;
use madops_base::seams::networks::{Answer, Call, str as text};
use madops_base::shared::js;
use madops_base::tool::{IngressRequest, Tool};
use madops_base::z::Schema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Setup;
use crate::hub::Hub;

pub struct About {
    pub id: &'static str,
    pub name: &'static str,
    pub settings: Settings,
    pub approval: Approval,
    pub token_url: &'static str,
    pub client_auth: ClientAuth,
    pub hosts: &'static [&'static str],
    pub token_of: TokenOf,
    pub places: Places,
    pub events: Option<Events>,
}

pub struct Settings {
    pub client_id: &'static str,
    pub client_secret: &'static str,
    pub signing_secret: Option<&'static str>,
}

pub struct Approval {
    pub url: &'static str,
    pub scopes: &'static str,
    pub also: &'static [(&'static str, &'static str)],
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ClientAuth {
    Basic,
    Form,
    BasicJson,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenOf {
    Workspace,
    Approval,
    Person,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Chosen {
    WithApproval,
    Afterwards,
    Matched,
}

pub struct Places {
    pub key: &'static str,
    pub field: &'static str,
    pub one: &'static str,
    pub many: &'static str,
    pub chosen: Chosen,
    pub name: fn() -> Schema,
    pub example: &'static [&'static str],
}

pub struct Events {
    pub signed: Signed,
    pub input: fn() -> Schema,
    pub says: &'static str,
    pub example: fn() -> Value,
}

pub struct Signed {
    pub header: &'static str,
    pub prefix: &'static str,
    pub timestamp: Option<&'static str>,
    pub text: fn(timestamp: &str, body: &str) -> String,
    pub algorithm: Algorithm,
    pub encoding: Encoding,
}

impl Signed {
    pub fn genuine(&self, request: &IngressRequest, secret: &str) -> bool {
        let timestamp = self.timestamp.map(|name| request.headers.get(name));
        let (Some(signature), Some(body), false) = (request.headers.get(self.header), &request.body, timestamp == Some(None)) else { return false };
        let sent = timestamp.flatten().map_or("", String::as_str);
        let recent = || request.now.is_some_and(|now| madops_base::kit::ingress::is_recent_timestamp(sent, now));
        signature.strip_prefix(self.prefix).is_some_and(|signature| {
            signature_matches(&(self.text)(sent, body), signature, &[secret.to_owned()], self.algorithm, self.encoding)
        }) && (self.timestamp.is_none() || recent())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tokens {
    pub access: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person: Option<String>,
}

impl Tokens {
    pub fn lasting(access: impl Into<String>) -> Self {
        Self { access: access.into(), refresh: None, expires_at: None, person: None }
    }

    pub fn sealed(&self) -> Result<String, Error> {
        if self.refresh.is_none() && self.expires_at.is_none() && self.person.is_none() { Ok(self.access.clone()) } else { Ok(serde_json::to_string(self)?) }
    }

    pub fn opened(sealed: String) -> Self {
        serde_json::from_str(&sealed).unwrap_or_else(|_| Self::lasting(sealed))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Offered {
    pub name: String,
    pub id: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Offers {
    pub lists: Vec<Vec<Offered>>,
    pub more: bool,
}

pub struct Listener {
    pub place: Place,
    pub id: String,
    pub places: Vec<Offered>,
}

#[derive(Clone)]
pub struct Grant {
    pub workspace: String,
    pub name: Option<String>,
    pub places: Vec<Offered>,
    pub own_id: Option<String>,
    pub tokens: Tokens,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Thing {
    pub id: String,
    pub number: String,
    pub link: String,
    pub state_id: String,
    pub state: String,
    pub state_kind: String,
    pub at: String,
}

pub struct Connected {
    pub person: String,
    pub brand: String,
    pub sub_account: String,
}

pub enum Done {
    Made { link: String },
    Linked(Thing),
    PlaceLost { why: String },
    TokenRefused,
}

#[derive(Debug)]
pub struct Told {
    pub workspace: String,
    pub event_id: String,
    pub news: News,
}

#[derive(Debug)]
pub enum News {
    InPlace { place: String, event: &'static str, facts: JsonObject },
    Followed(Followed),
    AccessEnded { at: i64 },
    Nothing,
}

#[derive(Debug)]
pub struct Followed {
    pub thing: Thing,
    pub gone: bool,
    pub by: Option<String>,
    pub made: Option<(String, i64)>,
    pub event: &'static str,
}

#[async_trait]
pub trait Provider: Send + Sync + 'static {
    fn about(&self) -> &'static About;

    fn headers(&self) -> &'static [(&'static str, &'static str)] {
        &[]
    }

    fn agent(&self, _platform: &Platform) -> Option<String> {
        None
    }

    fn also_places(&self) -> &'static [Places] {
        &[]
    }

    fn kinds(&self) -> Vec<&'static Places> {
        std::iter::once(&self.about().places).chain(self.also_places()).collect()
    }

    fn named_by(&self, _step: &str) -> Vec<&'static Places> {
        vec![&self.about().places]
    }

    fn persons_own(&self) -> bool {
        false
    }

    fn picked_there(&self) -> bool {
        false
    }

    fn lists_late(&self) -> bool {
        false
    }

    fn installed(&self) -> bool {
        false
    }

    fn also_set(&self) -> &'static [&'static str] {
        &[]
    }

    fn approval_url(&self, hub: &Hub, state: &str) -> Result<String, Error> {
        hub.approval_url(state)
    }

    fn handed_back(&self, asked: &(dyn Fn(&str) -> Option<String> + Sync)) -> Option<String> {
        asked("code")
    }

    fn workspace_of<'a>(&self, _handed: &'a str) -> Option<&'a str> {
        None
    }

    fn try_again(&self) -> String {
        format!("Try again from {}'s approval screen.", self.about().name)
    }

    async fn workspace(&self, hub: &Hub, answer: &Value, tokens: Tokens) -> Result<Grant, Error>;

    async fn workspaces(&self, _hub: &Hub, _tokens: &Tokens) -> Result<Vec<Offered>, Error> {
        Ok(Vec::new())
    }

    async fn offers(&self, hub: &Hub, tokens: &Tokens, _workspace: &str) -> Result<Offers, Error> {
        Ok(Offers { lists: vec![self.workspace(hub, &Value::Null, tokens.clone()).await?.places], more: false })
    }

    async fn closed(&self, _hub: &Hub, _tokens: &Tokens) -> Result<JsonObject, Error> {
        Ok(JsonObject::new())
    }

    async fn refuses(&self, _hub: &Hub, _tokens: &Tokens) -> Result<bool, Error> {
        Ok(false)
    }

    async fn exchange(&self, hub: &Hub, code: &str) -> Result<Option<Grant>, Error> {
        let redirect = hub.redirect_uri()?;
        let answer = hub.ask_for_tokens(&[("grant_type", "authorization_code"), ("code", code), ("redirect_uri", &redirect)]).await?;
        match answer {
            Ok(answer) => {
                let tokens = self.tokens(&answer, hub.now()).ok_or_else(|| Error::other(format!("{} answered the approval without a token.", self.about().name)))?;
                let grant = self.workspace(hub, &answer, tokens.clone()).await;
                if grant.is_err() && self.about().token_of != TokenOf::Workspace {
                    hub.give_back(&tokens).await;
                }
                Ok(Some(grant?))
            }
            Err(refused) if refused.ours() => Err(hub.settings_refused(&refused.0)),
            Err(_) => Ok(None),
        }
    }

    fn tokens(&self, answer: &Value, now: i64) -> Option<Tokens> {
        Some(Tokens {
            access: text(&answer["access_token"])?.to_owned(),
            refresh: text(&answer["refresh_token"]).map(str::to_owned),
            expires_at: answer["expires_in"].as_i64().map(|seconds| now + seconds * 1000),
            person: self.person(answer),
        })
    }

    fn person(&self, _answer: &Value) -> Option<String> {
        None
    }

    async fn refresh(&self, hub: &Hub, refresh: &str) -> Result<Option<Tokens>, Error> {
        match hub.ask_for_tokens(&[("grant_type", "refresh_token"), ("refresh_token", refresh)]).await? {
            Ok(answer) => {
                let mut tokens = self.tokens(&answer, hub.now()).ok_or_else(|| Error::other(format!("{} answered the refresh without a token.", self.about().name)))?;
                tokens.refresh.get_or_insert_with(|| refresh.to_owned());
                Ok(Some(tokens))
            }
            Err(refused) if refused.0 == "invalid_grant" || self.access_ended(hub, refresh).await? => Ok(None),
            Err(refused) => Err(hub.settings_refused(&refused.0)),
        }
    }

    async fn access_ended(&self, _hub: &Hub, _refresh: &str) -> Result<bool, Error> {
        Ok(false)
    }

    async fn ready(&self, hub: &Hub, tokens: &Tokens, places: &JsonObject) -> Result<(), Error>;

    async fn revoke(&self, hub: &Hub, tokens: &Tokens) -> Result<(), Error>;

    async fn leave(&self, hub: &Hub, tokens: &Tokens, _workspace: &str) -> Result<Option<String>, Error> {
        self.revoke(hub, tokens).await.map(|()| None)
    }

    fn given_back(&self) -> Option<String> {
        None
    }

    fn listens(&self) -> bool {
        false
    }

    async fn listen(&self, _hub: &Hub, _db: &Db, _listener: &Listener, _tokens: &Tokens, _new: &[String]) -> Result<JsonObject, Error> {
        Ok(JsonObject::new())
    }

    async fn dropped(&self, _hub: &Hub, _listener: &Listener, _tokens: &Tokens) -> Result<JsonObject, Error> {
        Ok(JsonObject::new())
    }

    async fn stop(&self, _hub: &Hub, _db: &Db, _listener: &Listener, _tokens: Option<&Tokens>) -> Result<(), Error> {
        Ok(())
    }

    fn front(&self, _hub: &Arc<Hub>) -> Option<Arc<dyn FrontFirst>> {
        None
    }

    async fn greet(&self, _hub: &Hub, _tokens: &Tokens, _place: &str, _connected: &Connected) -> Result<(), Error> {
        Ok(())
    }

    fn challenge(&self, _event: &Value) -> Option<String> {
        None
    }

    fn hands_secret(&self, _event: &Value) -> bool {
        false
    }

    fn starts(&self) -> Option<&'static str> {
        None
    }

    fn genuine(&self, events: &Events, request: &IngressRequest, secret: &str) -> bool {
        events.signed.genuine(request, secret)
    }

    fn hear(&self, _event: &Value) -> Option<Told> {
        None
    }

    fn steps(&self, setup: &Setup) -> Vec<Tool>;

    #[cfg(feature = "harness")]
    fn bridged(&self) -> bool {
        false
    }
}

pub struct Refused(pub String);

impl Refused {
    pub fn ours(&self) -> bool {
        matches!(self.0.as_str(), "invalid_client" | "unauthorized_client" | "redirect_uri_mismatch" | "invalid_redirect_uri")
    }
}

pub struct Refusal {
    pub status: u16,
    pub message: String,
}

impl Refusal {
    pub fn dead_token(&self) -> bool {
        self.status == 401
    }

    pub fn missing(&self) -> bool {
        self.status == 404
    }

    pub fn closed(&self) -> bool {
        matches!(self.status, 403 | 404 | 410)
    }

    pub fn of_step(self, name: &str) -> Error {
        ToolError::invalid(format!("{name} refused: {}", self.message)).setup_problem().into()
    }

    pub fn of_read(self, name: &str) -> Error {
        if self.dead_token() { Error::other(format!("{name} did not take our token.")) } else { ToolError::invalid(format!("{name} refused: {}", self.message)).into() }
    }
}

pub fn slow_down(name: &str, answer: &Answer) -> Error {
    let error = ToolError::new(ErrorCode::QuotaExceeded, format!("{name} asked us to slow down; try again shortly."));
    match answer.headers.get("retry-after").map(|seconds| js::number(seconds)).filter(|seconds| seconds.is_finite() && *seconds > 0.0) {
        Some(seconds) => error.with_retry_after_seconds(seconds).into(),
        None => error.into(),
    }
}

pub fn slowed(error: &Error) -> bool {
    matches!(error, Error::Tool(error) if error.code == ErrorCode::QuotaExceeded)
}

pub fn bearer(mut call: Call, token: &str) -> Call {
    call.headers.push(("authorization".into(), format!("Bearer {token}")));
    call
}
