// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use hmac::{Hmac, KeyInit, Mac};
use madops_base_core::error::Error;
use madops_base_core::seams::Seams;
use madops_base_schema as z;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::Sha256;

use super::{Done, Nothing, Refused};
use crate::networks::{CallError, Trouble};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelPlace {
    pub account_id: String,
    pub sub_account_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectOptions {
    pub name: Option<String>,
    pub include_linked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<ChannelPlace>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelQuality {
    pub rating: String,
    pub messaging_limit: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelStanding {
    pub name_status: Option<String>,
    pub name_rejection: Option<String>,
    pub business_verification: Option<String>,
    pub pin_set: Option<bool>,
}

pub fn whatsapp_pin(key: &[u8; 32], number: &str) -> Result<String, Error> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).map_err(|e| Error::other(e.to_string()))?;
    mac.update(number.as_bytes());
    let hash = mac.finalize().into_bytes();
    Ok(format!("{:06}", u32::from_be_bytes([hash[0], hash[1], hash[2], hash[3]]) % 1_000_000))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelDirection {
    pub version: f64,
    pub given_at: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectedAccount {
    pub channel: String,
    pub name: String,
    pub address: Option<String>,
    pub external_id: String,
    pub display_name: Option<String>,
    pub abilities: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webhook_secret: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub business_app: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<ChannelQuality>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standing: Option<ChannelStanding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<ChannelDirection>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OfferedAccount {
    pub channel: String,
    pub name: String,
    pub external_id: String,
}

#[derive(Clone, PartialEq, Eq)]
pub struct SignedIn {
    pub provider: String,
    pub app: String,
    pub token: String,
}

impl std::fmt::Debug for SignedIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SignedIn").field("provider", &self.provider).field("app", &self.app).finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Connected {
    pub accounts: Vec<ConnectedAccount>,
    pub offered: Vec<OfferedAccount>,
    #[serde(skip)]
    pub signed_in: Option<SignedIn>,
}

pub type ConnectResult = Done<Connected, Refused>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HideComment {
    pub account: String,
    pub comment_id: String,
    pub hidden: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReactAsk {
    pub account: String,
    pub person: String,
    pub message_id: String,
    pub emoji: Option<String>,
    pub reference: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

#[derive(Debug)]
pub struct ChannelError {
    pub error: Error,
    pub kind: Option<String>,
    pub code: Option<String>,
    pub retry_after_seconds: Option<i64>,
}

impl From<Error> for ChannelError {
    fn from(error: Error) -> Self {
        Self { error, kind: None, code: None, retry_after_seconds: None }
    }
}

impl From<Trouble> for ChannelError {
    fn from(trouble: Trouble) -> Self {
        Self { error: Error::other(trouble.message), kind: Some(trouble.kind.as_str().into()), code: trouble.code, retry_after_seconds: trouble.retry_after_seconds }
    }
}

impl From<CallError> for ChannelError {
    fn from(error: CallError) -> Self {
        match error {
            CallError::Trouble(trouble) => trouble.into(),
            CallError::Unreached(unreached) => Error::other(unreached.message).into(),
            CallError::Other(error) => error.into(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaSource {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaAsk {
    pub account: String,
    pub source: MediaSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelMedia {
    pub file_name: String,
    pub content_type: String,
    pub content_base64: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileAsk {
    pub account: String,
    pub person: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelProfile {
    pub first_name: Option<String>,
    pub last_name: Option<String>,
    pub picture_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follower_count: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follows_business: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub business_follows: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostAsk {
    pub account: String,
    pub post_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelPost {
    pub text: Option<String>,
    pub image_url: Option<String>,
    pub video: bool,
    pub url: Option<String>,
    #[serde(default, deserialize_with = "super::present", skip_serializing_if = "Option::is_none")]
    pub comment_url: Option<Option<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateHeader {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateVariable {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateButton {
    pub kind: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TemplateForReview {
    pub name: String,
    pub language: String,
    pub category: String,
    pub header: Option<TemplateHeader>,
    pub body: String,
    pub variables: Vec<TemplateVariable>,
    pub buttons: Vec<TemplateButton>,
    pub cards: Vec<Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TemplateAsk {
    pub account: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    pub template: TemplateForReview,
}

impl TemplateAsk {
    pub fn with_header_file(&self, file_id: Option<&str>) -> Value {
        let mut request = serde_json::json!(self);
        if let Some(id) = file_id
            && let Some(header) = request["template"]["header"].as_object_mut()
        {
            header.insert("fileId".into(), Value::String(id.into()));
        }
        request
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TemplateStatus {
    Pending,
    Approved,
    Rejected,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateReviewed {
    pub status: TemplateStatus,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelSignInPlace {
    pub account_id: String,
    pub sub_account_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
}

#[async_trait]
pub trait ChannelSignIn: Send + Sync {
    async fn authorize(&self, place: &ChannelSignInPlace, origin: Option<&str>) -> Result<Option<String>, Error>;
    async fn check_state(&self, state: &str, place: &ChannelSignInPlace) -> bool;
    fn required(&self) -> bool;
}

#[async_trait]
pub trait ChannelProvider: Send + Sync {
    fn has_method(&self, method: &str) -> bool {
        method == "signIn" && self.sign_in().is_some()
    }
    async fn connect(&self, _credentials: &BTreeMap<String, String>, _options: &ConnectOptions) -> Option<Result<ConnectResult, Error>> {
        None
    }
    async fn webhook(&self, _key: &str, _channel_account_id: &str, _secret: Option<&str>) -> Option<Result<(), Error>> {
        None
    }
    async fn hide_comment(&self, _request: &HideComment) -> Option<Result<Value, Error>> {
        None
    }
    async fn hide_comment_detailed(&self, request: &HideComment) -> Option<Result<Value, ChannelError>> {
        self.hide_comment(request).await.map(|answer| answer.map_err(Into::into))
    }
    async fn react(&self, _request: &ReactAsk) -> Option<Result<Done<Nothing, Refused>, Error>> {
        None
    }
    async fn media(&self, _request: &MediaAsk) -> Option<Result<Option<ChannelMedia>, Error>> {
        None
    }
    async fn profile(&self, _request: &ProfileAsk) -> Option<Result<Option<ChannelProfile>, Error>> {
        None
    }
    async fn post(&self, _request: &PostAsk) -> Option<Result<Option<ChannelPost>, Error>> {
        None
    }
    async fn submit_template(&self, _request: &TemplateAsk) -> Option<Result<Done<TemplateReviewed, Refused>, Error>> {
        None
    }
    async fn submit_template_with_file(&self, request: &TemplateAsk, _file_id: Option<&str>) -> Option<Result<Done<TemplateReviewed, Refused>, Error>> {
        self.submit_template(request).await
    }
    fn sign_in(&self) -> Option<Arc<dyn ChannelSignIn>> {
        None
    }
    async fn release(&self, _key: &str) -> Option<Result<(), Error>> {
        None
    }
    async fn spend(&self, _code: &str) -> Option<Result<(), Error>> {
        None
    }
    fn for_sub_account(&self, _sub_account_id: &str) -> Option<Arc<dyn ChannelProvider>> {
        None
    }
}

pub struct OwnChannel {
    pub channel: String,
    pub provider: Arc<dyn ChannelProvider>,
}

pub fn add_own_channel(seams: &Seams, channel: &str, provider: Arc<dyn ChannelProvider>) {
    seams.add::<OwnChannel>(Arc::new(OwnChannel { channel: channel.to_owned(), provider }));
}

pub fn own_channels(seams: &Seams) -> BTreeMap<String, Arc<dyn ChannelProvider>> {
    let mut out = BTreeMap::new();
    for own in seams.all::<OwnChannel>() {
        out.entry(own.channel.clone()).or_insert_with(|| own.provider.clone());
    }
    out
}

pub fn channel_provider_for(providers: &BTreeMap<String, Arc<dyn ChannelProvider>>, channel: &str, sub_account_id: &str) -> Option<Arc<dyn ChannelProvider>> {
    let provider = providers.get(channel)?;
    Some(provider.for_sub_account(sub_account_id).unwrap_or_else(|| provider.clone()))
}

pub fn channel_network(channel: &str) -> String {
    format!("messaging.{channel}")
}

#[async_trait]
pub trait NumberSecrets: Send + Sync {
    fn secret(&self, number: &str) -> Option<String>;
}

#[async_trait]
pub trait NumberUrls: Send + Sync {
    async fn urls(&self, path: &str) -> Result<Vec<String>, Error>;
}

pub struct OwnNumberUrls(pub Arc<dyn NumberUrls>);
pub struct RelayNumberUrls(pub Arc<dyn NumberUrls>);

pub fn put_number_secrets(seams: &Seams, secrets: Arc<dyn NumberSecrets>) {
    seams.put::<dyn NumberSecrets>(secrets);
}

pub fn put_own_number_urls(seams: &Seams, urls: Arc<dyn NumberUrls>) {
    seams.put::<OwnNumberUrls>(Arc::new(OwnNumberUrls(urls)));
}

pub fn put_relay_number_urls(seams: &Seams, urls: Arc<dyn NumberUrls>) {
    seams.put::<RelayNumberUrls>(Arc::new(RelayNumberUrls(urls)));
}

pub fn number_secret_of(seams: &Seams, number: &str) -> Option<String> {
    seams.find::<dyn NumberSecrets>().and_then(|secrets| secrets.secret(number))
}

pub async fn number_urls(seams: &Seams, path: &str) -> Result<Vec<String>, Error> {
    let mut out = Vec::new();
    if let Some(own) = seams.find::<OwnNumberUrls>() {
        out.extend(own.0.urls(path).await?);
    }
    if let Some(relay) = seams.find::<RelayNumberUrls>() {
        out.extend(relay.0.urls(path).await?);
    }
    Ok(out)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PageChannel {
    Facebook,
    Instagram,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageSubscribe {
    pub channel: PageChannel,
    pub account: String,
    pub key: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageSubscribed {
    pub fields: Vec<String>,
    pub refused: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PageRevoked {
    pub channel: PageChannel,
    pub account: String,
    pub reason: String,
    pub at: f64,
}

#[async_trait]
pub trait PageFieldsPort: Send + Sync {
    fn fields(&self) -> Vec<String>;
    async fn subscribe(&self, request: &PageSubscribe) -> Result<PageSubscribed, Error>;
    async fn subscribe_detailed(&self, request: &PageSubscribe) -> Result<PageSubscribed, ChannelError> {
        self.subscribe(request).await.map_err(Into::into)
    }
    async fn subscribed(&self, request: &PageSubscribe) -> Result<Result<Vec<String>, String>, ChannelError>;
    async fn revoked(&self, request: &PageRevoked) -> Option<Result<bool, Error>>;
    async fn read_standing(&self, account: &str, key: &str, templates: bool) -> Result<Value, ChannelError>;
    async fn tell_standing(&self, account: &str, said: &Value, kept: &Value) -> Result<(), ChannelError>;
}

pub fn put_page_fields(seams: &Seams, port: Arc<dyn PageFieldsPort>) {
    seams.put::<dyn PageFieldsPort>(port);
}

pub fn page_fields(seams: &Seams) -> Option<Arc<dyn PageFieldsPort>> {
    seams.find::<dyn PageFieldsPort>()
}

pub const TELNYX_STOP: &str = "telnyx-stop";

pub fn telnyx_stop(code: &Value, title: &Value) -> bool {
    code.as_str() == Some("40300") && title.as_str().is_some_and(|title| madops_base_schema::js_trim(title).to_lowercase() == "blocked due to stop message")
}

pub fn sign_app_webhook(secret: &str, body: &str, now_seconds: i64) -> String {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(secret.as_bytes()).expect("HMAC takes a key of any length");
    mac.update(format!("{now_seconds}.{body}").as_bytes());
    let digest: String = mac.finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect();
    format!("t={now_seconds},v1={digest}")
}

pub fn telnyx_text_event() -> z::Schema {
    let address = || z::string().regex(r"^\+[1-9]\d{6,14}$", None);
    let id = || z::string().min(1).max(200);
    let base = || z::object([("carrier", z::literal("telnyx")), ("organization", id()), ("eventId", id()), ("number", address()), ("providerId", id())]);
    let media = z::object([("fileName", z::string()), ("contentType", z::string()), ("contentBase64", z::string())]);
    z::discriminated_union(
        "kind",
        vec![
            base().extend([
                ("kind", z::literal("message")),
                ("from", z::string().min(1).max(200)),
                ("text", z::string()),
                ("at", z::bounded_offset_instant().nullable()),
                ("missedMedia", z::boolean()),
                ("media", z::array(media).max(10)),
            ]),
            base().extend([
                ("kind", z::literal("status")),
                ("status", z::enumeration(&["sent", "delivered", "failed", "undelivered"])),
                ("to", address()),
                ("ref", z::uuid().nullable()),
                ("errorCode", z::string().nullable()),
                ("reason", z::string().nullable()),
            ]),
        ],
    )
}

#[cfg(feature = "harness")]
pub mod bridged {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use async_trait::async_trait;
    use madops_base_core::error::Error;
    use madops_base_core::harness::HarnessBridge;
    use serde::de::DeserializeOwned;
    use serde_json::{Value, json};

    use super::*;
    use crate::networks::bridge::{Thrown, call};

    impl From<Thrown> for ChannelError {
        fn from(thrown: Thrown) -> Self {
            let field = |name| thrown.fields.get(name).and_then(Value::as_str).map(str::to_owned);
            Self { error: Error::other(thrown.message), kind: field("kind"), code: field("code"), retry_after_seconds: thrown.fields.get("retryAfterSeconds").and_then(Value::as_i64) }
        }
    }

    #[derive(Clone)]
    pub struct BridgedChannel {
        bridge: Arc<dyn HarnessBridge>,
        channel: String,
        methods: Vec<String>,
        sign_in_required: Option<bool>,
        sub_account_id: Option<String>,
    }

    impl BridgedChannel {
        pub fn new(bridge: Arc<dyn HarnessBridge>, channel: &str, methods: &[&str], sign_in_required: Option<bool>) -> Self {
            Self { bridge, channel: channel.to_owned(), methods: methods.iter().map(|m| (*m).to_owned()).collect(), sign_in_required, sub_account_id: None }
        }

        fn route(&self, method: &str, args: &mut Vec<Value>) -> String {
            if let Some(id) = &self.sub_account_id && !method.starts_with("signIn.") {
                args.insert(0, json!(id));
                format!("fakes/channels/{}/forSubAccount/{method}", self.channel)
            } else {
                format!("fakes/channels/{}/{method}", self.channel)
            }
        }

        async fn ask<R: DeserializeOwned>(&self, method: &str, mut args: Vec<Value>) -> Result<R, Error> {
            let path = self.route(method, &mut args);
            let answer = call(self.bridge.as_ref(), &path, args).await.map_err(|thrown| Error::other(thrown.message))?;
            serde_json::from_value(answer).map_err(|e| Error::other(format!("{path}: the harness answered in another shape: {e}")))
        }

        async fn maybe<R: DeserializeOwned>(&self, method: &str, args: Vec<Value>) -> Option<Result<R, Error>> {
            if !self.methods.iter().any(|m| m == method) {
                return None;
            }
            Some(self.ask(method, args).await)
        }
    }

    struct BridgedSignIn {
        channel: Arc<BridgedChannel>,
        required: bool,
    }

    #[async_trait]
    impl ChannelSignIn for BridgedSignIn {
        async fn authorize(&self, place: &ChannelSignInPlace, origin: Option<&str>) -> Result<Option<String>, Error> {
            self.channel.ask("signIn.authorize", vec![json!(place), json!(origin)]).await
        }
        async fn check_state(&self, state: &str, place: &ChannelSignInPlace) -> bool {
            self.channel.ask("signIn.checkState", vec![json!(state), json!(place)]).await.unwrap_or(false)
        }
        fn required(&self) -> bool {
            self.required
        }
    }

    pub fn bridged_channel(channel: BridgedChannel) -> Arc<dyn ChannelProvider> {
        Arc::new(Shared(Arc::new(channel)))
    }

    struct Shared(Arc<BridgedChannel>);

    #[async_trait]
    impl ChannelProvider for Shared {
        fn has_method(&self, method: &str) -> bool {
            (method == "signIn" && self.0.sign_in_required.is_some()) || self.0.methods.iter().any(|m| m == method)
        }
        fn for_sub_account(&self, sub_account_id: &str) -> Option<Arc<dyn ChannelProvider>> {
            if !self.has_method("forSubAccount") {
                return None;
            }
            Some(bridged_channel(BridgedChannel { sub_account_id: Some(sub_account_id.to_owned()), ..(*self.0).clone() }))
        }
        async fn connect(&self, credentials: &BTreeMap<String, String>, options: &ConnectOptions) -> Option<Result<ConnectResult, Error>> {
            self.0.maybe("connect", vec![json!(credentials), json!(options)]).await
        }
        async fn webhook(&self, key: &str, channel_account_id: &str, secret: Option<&str>) -> Option<Result<(), Error>> {
            let args = vec![json!(key), json!(channel_account_id), json!(secret)];
            self.0.maybe::<Value>("webhook", args).await.map(|r| r.map(|_| ()))
        }
        async fn hide_comment(&self, request: &HideComment) -> Option<Result<Value, Error>> {
            self.hide_comment_detailed(request).await.map(|answer| answer.map_err(|e| e.error))
        }
        async fn hide_comment_detailed(&self, request: &HideComment) -> Option<Result<Value, ChannelError>> {
            if !self.has_method("hideComment") {
                return None;
            }
            let mut args = vec![json!(request)];
            let path = self.0.route("hideComment", &mut args);
            Some(call(self.0.bridge.as_ref(), &path, args).await.map_err(Into::into))
        }
        async fn react(&self, request: &ReactAsk) -> Option<Result<Done<Nothing, Refused>, Error>> {
            self.0.maybe("react", vec![json!(request)]).await
        }
        async fn media(&self, request: &MediaAsk) -> Option<Result<Option<ChannelMedia>, Error>> {
            self.0.maybe("media", vec![json!(request)]).await
        }
        async fn profile(&self, request: &ProfileAsk) -> Option<Result<Option<ChannelProfile>, Error>> {
            self.0.maybe("profile", vec![json!(request)]).await
        }
        async fn post(&self, request: &PostAsk) -> Option<Result<Option<ChannelPost>, Error>> {
            self.0.maybe("post", vec![json!(request)]).await
        }
        async fn submit_template(&self, request: &TemplateAsk) -> Option<Result<Done<TemplateReviewed, Refused>, Error>> {
            self.submit_template_with_file(request, None).await
        }
        async fn submit_template_with_file(&self, request: &TemplateAsk, file_id: Option<&str>) -> Option<Result<Done<TemplateReviewed, Refused>, Error>> {
            self.0.maybe("submitTemplate", vec![request.with_header_file(file_id)]).await
        }
        fn sign_in(&self) -> Option<Arc<dyn ChannelSignIn>> {
            self.0.sign_in_required.map(|required| Arc::new(BridgedSignIn { channel: self.0.clone(), required }) as Arc<dyn ChannelSignIn>)
        }
        async fn release(&self, key: &str) -> Option<Result<(), Error>> {
            self.0.maybe::<Value>("release", vec![json!(key)]).await.map(|r| r.map(|_| ()))
        }
        async fn spend(&self, code: &str) -> Option<Result<(), Error>> {
            self.0.maybe::<Value>("spend", vec![json!(code)]).await.map(|r| r.map(|_| ()))
        }
    }
}
