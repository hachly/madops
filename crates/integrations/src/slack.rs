// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, OnceLock};

use axum::body::Body;
use axum::http::{Method, Request};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use madops_base::Platform;
use madops_base::error::{Error, ErrorCode, OutsideToolError, ToolError};
use madops_base::front::{Answer, Incoming, Reply, routes::routes as front_routes, start::url_host};
use madops_base::js::encode_uri_component;
use madops_base::json::JsonObject;
use madops_base::seams::code_runtime::internet_network;
use madops_base::seams::declared::brands::require_brands;
use madops_base::seams::networks::{Call, Method as ApiMethod, SignIn, SignInOptions, caller_for, create_sign_in, str as text};
use madops_base::shared::js;
use madops_base::url::Url;
use serde::Deserialize;
use serde_json::Value;

use crate::PROVIDER;

const CALLBACK_PATH: &str = "/integrations/callback";
const SCOPES: &str = "chat:write,channels:read,channels:join,channels:history";
const NO_SLACK: &str = "Slack is not set up on this server.";

pub struct App {
    client_id: String,
    client_secret: String,
    pub signing_secret: String,
}

impl App {
    fn from_env(platform: &Platform) -> Option<Self> {
        let setting = |name| platform.env(name).map(js::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        Some(Self {
            client_id: setting("MADOS_SLACK_CLIENT_ID")?,
            client_secret: setting("MADOS_SLACK_CLIENT_SECRET")?,
            signing_secret: setting("MADOS_SLACK_SIGNING_SECRET")?,
        })
    }

    pub fn approval_url(&self, state: &str, redirect: &str) -> String {
        let mut url = Url::parse("https://slack.com/oauth/v2/authorize").expect("Slack authorization URL");
        url.query_pairs_mut()
            .append_pair("client_id", &self.client_id)
            .append_pair("scope", SCOPES)
            .append_pair("redirect_uri", redirect)
            .append_pair("state", state);
        url.to_string()
    }
}

#[derive(Deserialize)]
pub struct Grant {
    pub workspace: String,
    pub name: Option<String>,
    pub channels: Vec<String>,
    #[serde(default)]
    pub ids: JsonObject,
    pub token: String,
}

pub enum Posted {
    Link(String),
    Revoked,
}

#[derive(Debug)]
pub enum SlackError {
    RateLimited(OutsideToolError),
    Other(Error),
}

impl From<Error> for SlackError {
    fn from(error: Error) -> Self {
        Self::Other(error)
    }
}

impl From<ToolError> for SlackError {
    fn from(error: ToolError) -> Self {
        Self::Other(error.into())
    }
}

impl From<SlackError> for Error {
    fn from(error: SlackError) -> Self {
        match error {
            SlackError::Other(error) => error,
            SlackError::RateLimited(limit) => limit.into(),
        }
    }
}

struct Refusal {
    error: String,
    retry_after: Option<f64>,
}

impl Refusal {
    fn transient(&self) -> bool {
        matches!(self.error.as_str(), "ratelimited" | "internal_error" | "fatal_error" | "service_unavailable" | "request_timeout")
    }

    fn dead_token(&self) -> bool {
        matches!(self.error.as_str(), "token_revoked" | "invalid_auth" | "account_inactive" | "token_expired")
    }

    fn unwell(self, method: &str) -> SlackError {
        if self.error == "ratelimited" {
            let error = ToolError::new(ErrorCode::QuotaExceeded, "Slack asked us to slow down; try again shortly.");
            return SlackError::RateLimited(match self.retry_after {
                Some(seconds) => error.with_retry_after_seconds(seconds),
                None => error.into(),
            });
        }
        Error::other(format!("Slack's {method} failed: {}.", self.error)).into()
    }
}

pub fn not_configured() -> ToolError {
    ToolError::invalid(NO_SLACK).setup_problem()
}

pub struct Slack {
    pub platform: Platform,
    pub app: Option<App>,
    sign_in: OnceLock<Arc<dyn SignIn>>,
    #[cfg(feature = "harness")]
    bridge: Option<Arc<dyn madops_base::harness::HarnessBridge>>,
}

impl Slack {
    pub fn new(platform: &Platform) -> Self {
        let app = App::from_env(platform);
        #[cfg(feature = "harness")]
        let bridge = madops_base::harness::bridge(&platform.seams);
        #[cfg(feature = "harness")]
        let app = app.filter(|_| bridge.is_none());
        Self {
            platform: platform.clone(),
            app,
            sign_in: OnceLock::new(),
            #[cfg(feature = "harness")]
            bridge,
        }
    }

    pub fn sign_in(&self) -> Result<Arc<dyn SignIn>, Error> {
        if let Some(sign_in) = self.sign_in.get() {
            return Ok(sign_in.clone());
        }
        let platform = &self.platform;
        let made = create_sign_in(
            &platform.seams,
            SignInOptions {
                key: platform.key("slack-sign-in")?.to_vec(),
                hook_base: platform.settings()?.hook_base.clone(),
                clock: platform.clock.clone(),
                purpose: Some(PROVIDER.into()),
                path: Some(CALLBACK_PATH.into()),
                result_key: None,
                confirmation: Some(require_brands(&platform.seams)?.sign_in_confirmation()),
            },
        )?;
        Ok(self.sign_in.get_or_init(|| made).clone())
    }

    pub async fn signing_secret(&self) -> Result<Option<String>, Error> {
        #[cfg(feature = "harness")]
        if let Some(bridge) = &self.bridge {
            return fake(bridge.as_ref(), "signingSecret", vec![]).await;
        }
        Ok(self.app.as_ref().map(|app| app.signing_secret.clone()))
    }

    async fn call(&self, method: &str, form: &[(&str, &str)], token: Option<&str>) -> Result<Result<Value, Refusal>, Error> {
        let authorization = match token {
            None => {
                let app = self.app.as_ref().ok_or_else(not_configured)?;
                format!("Basic {}", STANDARD.encode(format!("{}:{}", app.client_id, app.client_secret)))
            }
            Some(token) => format!("Bearer {token}"),
        };
        let caller = caller_for(internet_network(&self.platform.seams)?, &["slack.com"]);
        let mut call = Call::new(ApiMethod::Post, format!("https://slack.com/api/{method}"));
        call.headers.push(("authorization".into(), authorization));
        call.form = Some(form.iter().map(|&(key, value)| (key.to_owned(), value.to_owned())).collect());
        call.timeout_ms = Some(10_000);
        let answer = caller(call).await.map_err(|error| Error::other(error.to_string()))?;
        if answer.status == 429 {
            let seconds = answer.headers.get("retry-after").map_or(0.0, |s| js::number(s));
            return Ok(Err(Refusal {
                error: "ratelimited".to_owned(),
                retry_after: (seconds.is_finite() && seconds > 0.0).then_some(seconds),
            }));
        }
        let body = answer.json();
        if answer.status != 200 || !body["ok"].is_boolean() {
            return Err(Error::other(format!("Slack's {method} answered HTTP {} without its answer.", answer.status)));
        }
        if body["ok"] == true {
            Ok(Ok(body))
        } else {
            Ok(Err(Refusal { error: text(&body["error"]).unwrap_or("unknown_error").to_owned(), retry_after: None }))
        }
    }

    pub async fn exchange(&self, code: &str) -> Result<Option<Grant>, SlackError> {
        #[cfg(feature = "harness")]
        if let Some(bridge) = &self.bridge {
            return Ok(fake(bridge.as_ref(), "exchange", vec![code.into()]).await?);
        }
        if self.app.is_none() {
            return Ok(None);
        }
        let redirect = self.sign_in()?.redirect_uri(PROVIDER);
        let granted = match self.call("oauth.v2.access", &[("code", code), ("redirect_uri", &redirect)], None).await? {
            Ok(body) => body,
            Err(failure) if failure.transient() => return Err(failure.unwell("oauth.v2.access")),
            Err(failure)
                if matches!(
                    failure.error.as_str(),
                    "bad_client_secret" | "invalid_client_id" | "bad_redirect_uri" | "oauth_authorization_url_mismatch"
                ) =>
            {
                return Err(Error::other(format!(
                    "Slack refused our Slack app's settings ({}): check MADOS_SLACK_CLIENT_ID, MADOS_SLACK_CLIENT_SECRET and the app's redirect URL.",
                    failure.error
                )).into());
            }
            Err(_) => return Ok(None),
        };
        let team = &granted["team"];
        let (Some(token), Some("bot"), Some(workspace)) = (text(&granted["access_token"]), text(&granted["token_type"]), text(&team["id"]))
        else {
            return Err(Error::other("Slack's oauth.v2.access answered no workspace bot token.").into());
        };
        let mut ids = JsonObject::new();
        let mut cursor = String::new();
        for _ in 0..50 {
            let mut form = vec![("types", "public_channel"), ("exclude_archived", "true"), ("limit", "200")];
            if !cursor.is_empty() {
                form.push(("cursor", &cursor));
            }
            let listed = self.call("conversations.list", &form, Some(token)).await?.map_err(|e| e.unwell("conversations.list"))?;
            for channel in listed["channels"].as_array().into_iter().flatten() {
                if let (Some(name), Some(id)) = (text(&channel["name"]), text(&channel["id"]))
                    && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
                {
                    ids.insert(format!("#{name}"), id.into());
                }
            }
            let Some(next) = text(&listed["response_metadata"]["next_cursor"]) else { break };
            cursor = next.to_owned();
        }
        Ok(Some(Grant {
            workspace: workspace.into(),
            name: text(&team["name"]).map(str::to_owned),
            channels: ids.keys().cloned().collect(),
            ids,
            token: token.into(),
        }))
    }

    pub async fn join(&self, token: &str, channels: &JsonObject) -> Result<(), SlackError> {
        if self.app.is_none() {
            return Ok(());
        }
        for (name, id) in channels {
            let form = [("channel", id.as_str().unwrap_or_default())];
            if let Err(refused) = self.call("conversations.join", &form, Some(token)).await? {
                if refused.transient() {
                    return Err(refused.unwell("conversations.join"));
                }
                return Err(ToolError::invalid(format!("Slack did not let our Slack app join {name} ({}).", refused.error))
                    .with_field("channels", format!("Slack did not let our Slack app join {name}."))
                    .into());
            }
        }
        Ok(())
    }

    pub async fn post(&self, token: &str, channel: &str, message: &str) -> Result<Posted, SlackError> {
        #[cfg(feature = "harness")]
        if let Some(bridge) = &self.bridge {
            let sent: Value = fake(bridge.as_ref(), "post", vec![token.into(), channel.into(), message.into()]).await?;
            return Ok(if sent.get("revoked").is_some() {
                Posted::Revoked
            } else {
                Posted::Link(serde_json::from_value(sent["link"].clone()).map_err(Error::from)?)
            });
        }
        if self.app.is_none() {
            return Err(not_configured().into());
        }
        let sent = match self.call("chat.postMessage", &[("channel", channel), ("text", message)], Some(token)).await? {
            Ok(body) => body,
            Err(e) if e.dead_token() => return Ok(Posted::Revoked),
            Err(e) if e.transient() => return Err(e.unwell("chat.postMessage")),
            Err(e) => {
                let message = format!("Slack refused the post ({}).", e.error);
                return Err(ToolError::invalid(format!("{message} Check the channel in Slack, or connect Slack again."))
                    .with_field("channel", message)
                    .setup_problem()
                    .into());
            }
        };
        let at = text(&sent["ts"]).unwrap_or("");
        let posted_to = text(&sent["channel"]).unwrap_or(channel);
        let found = self.call("chat.getPermalink", &[("channel", posted_to), ("message_ts", at)], Some(token)).await;
        if let Ok(Ok(body)) = found
            && let Some(link) = text(&body["permalink"]).filter(|v| v.starts_with("https://"))
        {
            return Ok(Posted::Link(link.into()));
        }
        Ok(Posted::Link(format!("https://slack.com/archives/{}/p{}", encode_uri_component(posted_to), at.replacen('.', "", 1))))
    }

    pub async fn revoke(&self, token: &str) -> Result<(), SlackError> {
        #[cfg(feature = "harness")]
        if let Some(bridge) = &self.bridge {
            return Ok(fake(bridge.as_ref(), "revoke", vec![token.into()]).await?);
        }
        if self.app.is_none() {
            return Err(Error::other(NO_SLACK).into());
        }
        match self.call("auth.revoke", &[], Some(token)).await? {
            Ok(body) if body["revoked"] == true => Ok(()),
            Ok(_) => Err(Error::other("Slack's auth.revoke did not say it revoked the token.").into()),
            Err(e) if e.dead_token() => Ok(()),
            Err(e) => Err(e.unwell("auth.revoke")),
        }
    }
}

#[cfg(feature = "harness")]
async fn fake<T: serde::de::DeserializeOwned>(
    bridge: &dyn madops_base::harness::HarnessBridge,
    method: &str,
    args: Vec<Value>,
) -> Result<T, Error> {
    let value = madops_base::seams::networks::bridge::call(bridge, &format!("fakes/integrations/slack/{method}"), args)
        .await
        .map_err(|thrown| Error::other(thrown.message))?;
    Ok(serde_json::from_value(value)?)
}

pub fn routes(platform: &Platform, slack: Arc<Slack>) -> axum::Router {
    let routes = front_routes(platform);
    if slack.app.is_none() {
        return routes.done();
    }
    let host = platform.settings().ok().and_then(|settings| url_host(&settings.hook_base));
    routes
        .on(
            Method::GET,
            &format!("{CALLBACK_PATH}/:network"),
            Some(Arc::new(move |given| host.as_deref() == Some(given))),
            move |request| callback(slack.clone(), request),
        )
        .done()
}

async fn callback(slack: Arc<Slack>, request: Incoming) -> Answer {
    let Ok(sign_in) = slack.sign_in() else {
        return Reply::default().body(500, Some("text/plain; charset=UTF-8"), b"Internal Server Error".to_vec());
    };
    let Ok(mut asked) = Request::builder().method(request.method).uri(request.url.as_str()).body(Body::empty()) else {
        return Reply::default().empty(400);
    };
    *asked.headers_mut() = request.headers;
    sign_in.callback(asked).await
}
