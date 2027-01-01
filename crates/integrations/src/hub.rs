// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, OnceLock};

use axum::body::Body;
use axum::http::{Method, Request};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use madops_base::Platform;
use madops_base::error::{Error, ToolError};
use madops_base::front::log::report_error;
use madops_base::front::{Answer as Page, Incoming, Reply, routes::routes as front_routes, start::url_host};
use madops_base::seams::code_runtime::internet_network;
use madops_base::seams::declared::brands::require_brands;
use madops_base::seams::networks::{Answer, Call, Method as ApiMethod, SignIn, SignInOptions, caller_for, create_sign_in, str as text};
use madops_base::js::encode_uri_component;
use madops_base::shared::js;
use madops_base::url::Url;
use serde_json::Value;

use crate::provider::{About, ClientAuth, Provider, Refused, Tokens, slow_down};
use crate::tokens;

const CALLBACK_PATH: &str = "/integrations/callback";
const CALL_TIMEOUT_MS: u64 = 10_000;

struct App {
    client_id: String,
    client_secret: String,
    signing_secret: Option<String>,
}

impl App {
    fn from_env(platform: &Platform, provider: &dyn Provider) -> Option<Self> {
        let about = provider.about();
        let setting = |name| setting(platform, name);
        if provider.also_set().iter().any(|name| setting(name).is_none()) {
            return None;
        }
        let signing_secret = match about.settings.signing_secret {
            Some(name) => Some(setting(name)?),
            None => None,
        };
        Some(Self { client_id: setting(about.settings.client_id)?, client_secret: setting(about.settings.client_secret)?, signing_secret })
    }
}

fn setting(platform: &Platform, name: &str) -> Option<String> {
    platform.env(name).map(js::trim).filter(|s| !s.is_empty()).map(str::to_owned)
}

pub struct Hub {
    pub platform: Platform,
    pub provider: Arc<dyn Provider>,
    pub about: &'static About,
    app: Option<App>,
    sign_in: OnceLock<Arc<dyn SignIn>>,
    #[cfg(feature = "harness")]
    bridge: Option<Arc<dyn madops_base::harness::HarnessBridge>>,
}

impl Hub {
    pub fn new(platform: &Platform, provider: Arc<dyn Provider>) -> Self {
        let about = provider.about();
        let app = App::from_env(platform, provider.as_ref());
        #[cfg(feature = "harness")]
        let bridge = madops_base::harness::bridge(&platform.seams).filter(|_| provider.bridged());
        #[cfg(feature = "harness")]
        let app = app.filter(|_| bridge.is_none());
        Self {
            platform: platform.clone(),
            provider,
            about,
            app,
            sign_in: OnceLock::new(),
            #[cfg(feature = "harness")]
            bridge,
        }
    }

    pub fn now(&self) -> i64 {
        self.platform.now()
    }

    pub fn kind(&self) -> String {
        kind(self.about.id)
    }

    pub fn token_purpose(&self) -> String {
        format!("integrations.{}-token", self.about.id)
    }

    pub fn setting(&self, name: &str) -> Result<String, Error> {
        setting(&self.platform, name).ok_or_else(|| self.not_configured().into())
    }

    pub fn client(&self) -> Result<(&str, &str), Error> {
        let app = self.app.as_ref().ok_or_else(|| self.not_configured())?;
        Ok((&app.client_id, &app.client_secret))
    }

    pub fn has_app(&self) -> bool {
        self.app.is_some()
    }

    pub fn available(&self) -> bool {
        #[cfg(feature = "harness")]
        if self.bridge.is_some() {
            return true;
        }
        self.has_app()
    }

    pub fn not_configured(&self) -> ToolError {
        ToolError::invalid(format!("{} is not set up on this server.", self.about.name)).setup_problem()
    }

    pub fn settings_refused(&self, why: &str) -> Error {
        let settings = &self.about.settings;
        Error::other(format!(
            "{} refused our {} app's settings ({why}): check {}, {} and the app's redirect URL.",
            self.about.name, self.about.name, settings.client_id, settings.client_secret
        ))
    }

    pub fn sign_in(&self) -> Result<Arc<dyn SignIn>, Error> {
        if let Some(sign_in) = self.sign_in.get() {
            return Ok(sign_in.clone());
        }
        let platform = &self.platform;
        let made = create_sign_in(
            &platform.seams,
            SignInOptions {
                key: platform.key(&format!("{}-sign-in", self.about.id))?.to_vec(),
                hook_base: platform.settings()?.hook_base.clone(),
                clock: platform.clock.clone(),
                purpose: Some(self.about.id.into()),
                path: Some(CALLBACK_PATH.into()),
                result_key: None,
                confirmation: Some(require_brands(&platform.seams)?.sign_in_confirmation()),
            },
        )?;
        Ok(self.sign_in.get_or_init(|| made).clone())
    }

    pub fn redirect_uri(&self) -> Result<String, Error> {
        Ok(self.sign_in()?.redirect_uri(self.about.id))
    }

    pub fn approval_url(&self, state: &str) -> Result<String, Error> {
        let app = self.app.as_ref().ok_or_else(|| self.not_configured())?;
        let approval = &self.about.approval;
        let mut url = Url::parse(approval.url).map_err(|error| Error::other(error.to_string()))?;
        let redirect = self.redirect_uri()?;
        let mut query = url.query_pairs_mut();
        query.append_pair("client_id", &app.client_id);
        if !approval.scopes.is_empty() {
            query.append_pair("scope", approval.scopes);
        }
        query.append_pair("redirect_uri", &redirect).append_pair("state", state).extend_pairs(approval.also);
        drop(query);
        Ok(url.into())
    }

    pub async fn signing_secret(&self) -> Result<Option<String>, Error> {
        #[cfg(feature = "harness")]
        if self.bridge.is_some() {
            return self.fake("signingSecret", vec![]).await;
        }
        Ok(self.app.as_ref().and_then(|app| app.signing_secret.clone()))
    }

    pub async fn call(&self, mut call: Call) -> Result<Answer, Error> {
        call.timeout_ms.get_or_insert(CALL_TIMEOUT_MS);
        call.headers.extend(self.provider.headers().iter().map(|&(name, value)| (name.to_owned(), value.to_owned())));
        call.headers.extend(self.provider.agent(&self.platform).map(|agent| ("user-agent".to_owned(), agent)));
        let caller = caller_for(internet_network(&self.platform.seams)?, self.about.hosts);
        caller(call).await.map_err(|error| Error::other(error.to_string()))
    }

    pub async fn give_back(&self, tokens: &Tokens) {
        if let Err(error) = tokens::give_back(self, tokens).await {
            report_error("giving back an unused approval", &error.to_string());
        }
    }

    pub async fn call_as_app(&self, url: &str, form: &[(&str, &str)]) -> Result<Answer, Error> {
        let app = self.app.as_ref().ok_or_else(|| self.not_configured())?;
        let mut call = Call::new(ApiMethod::Post, url);
        let mut form: Vec<(String, String)> = form.iter().map(|&(key, value)| (key.to_owned(), value.to_owned())).collect();
        match self.about.client_auth {
            ClientAuth::Basic | ClientAuth::BasicJson => {
                let named = STANDARD.encode(format!("{}:{}", app.client_id, app.client_secret));
                call.headers.push(("authorization".into(), format!("Basic {named}")));
            }
            ClientAuth::Form => form.extend([("client_id".to_owned(), app.client_id.clone()), ("client_secret".to_owned(), app.client_secret.clone())]),
        }
        if self.about.client_auth == ClientAuth::BasicJson {
            call.json = Some(Value::Object(form.into_iter().map(|(key, value)| (key, value.into())).collect()));
        } else {
            call.form = Some(form);
        }
        self.call(call).await
    }

    pub async fn ask_for_tokens(&self, form: &[(&str, &str)]) -> Result<Result<Value, Refused>, Error> {
        let answer = self.call_as_app(self.about.token_url, form).await?;
        match answer.status {
            200 | 201 => Ok(Ok(answer.json())),
            429 => Err(slow_down(self.about.name, &answer)),
            status @ 400..=499 => Ok(Err(Refused(text(&answer.json()["error"]).map_or_else(|| format!("HTTP {status}"), str::to_owned)))),
            status => Err(Error::other(format!("{}'s token address answered HTTP {status}.", self.about.name))),
        }
    }

    #[cfg(feature = "harness")]
    pub fn is_bridged(&self) -> bool {
        self.bridge.is_some()
    }

    #[cfg(feature = "harness")]
    pub async fn fake<T: serde::de::DeserializeOwned>(&self, method: &str, args: Vec<Value>) -> Result<T, Error> {
        let bridge = self.bridge.as_ref().ok_or_else(|| Error::other("no harness bridge"))?;
        let value = madops_base::seams::networks::bridge::call(bridge.as_ref(), &format!("fakes/integrations/{}/{method}", self.about.id), args)
            .await
            .map_err(|thrown| Error::other(thrown.message))?;
        Ok(serde_json::from_value(value)?)
    }
}

pub fn kind(id: &str) -> String {
    format!("{id}-connection")
}

pub fn routes(platform: &Platform, hubs: Vec<Arc<Hub>>) -> axum::Router {
    let hubs: Vec<Arc<Hub>> = hubs.into_iter().filter(|hub| hub.has_app()).collect();
    let routes = front_routes(platform);
    if hubs.is_empty() {
        return routes.done();
    }
    let host = platform.settings().ok().and_then(|settings| url_host(&settings.hook_base));
    routes
        .on(
            Method::GET,
            &format!("{CALLBACK_PATH}/:network"),
            Some(Arc::new(move |given| host.as_deref() == Some(given))),
            move |request| callback(hubs.clone(), request),
        )
        .done()
}

async fn callback(hubs: Vec<Arc<Hub>>, request: Incoming) -> Page {
    let asked = request.url.path().strip_prefix(CALLBACK_PATH).unwrap_or_default().trim_matches('/').to_owned();
    let Some(hub) = hubs.iter().find(|hub| hub.about.id == asked) else {
        return Reply::default().empty(404);
    };
    let Ok(sign_in) = hub.sign_in() else {
        return Reply::default().body(500, Some("text/plain; charset=UTF-8"), b"Internal Server Error".to_vec());
    };
    let url = match handed_back(hub, request.url) {
        Ok(url) => url,
        Err(connect_page) => {
            let mut reply = Reply::default();
            reply.header("cache-control", "no-store");
            reply.header("referrer-policy", "no-referrer");
            reply.header("location", connect_page);
            return reply.empty(303);
        }
    };
    let Ok(mut asked) = Request::builder().method(request.method).uri(url.as_str()).body(Body::empty()) else {
        return Reply::default().empty(400);
    };
    *asked.headers_mut() = request.headers;
    sign_in.callback(asked).await
}

fn handed_back(hub: &Hub, mut url: Url) -> Result<Url, String> {
    let asked = |name: &str| url.query_pairs().find(|(key, _)| key == name).map(|(_, value)| value.into_owned());
    let Some(code) = hub.provider.handed_back(&asked) else { return Ok(url) };
    if asked("state").is_some_and(|state| !state.is_empty()) {
        let others: Vec<(String, String)> = url.query_pairs().into_owned().filter(|(key, _)| key != "code").collect();
        url.query_pairs_mut().clear().extend_pairs(others).append_pair("code", &code);
        return Ok(url);
    }
    let host = hub.platform.settings().ok().and_then(|settings| settings.app_hosts.first().cloned()).filter(|_| hub.provider.installed());
    match host {
        Some(host) => Err(format!("https://{host}/connect/{}?code={}", hub.about.id, encode_uri_component(&code))),
        None => Ok(url),
    }
}
