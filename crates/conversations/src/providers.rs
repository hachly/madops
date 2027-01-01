// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use futures::future::BoxFuture;
use madops_base::Platform;
use madops_base::error::Error;
use madops_base::seams::declared::conversations::{
    ChannelDirection, ChannelMedia, ChannelPost, ChannelProfile, ChannelProvider, ChannelSignIn, ConnectOptions, ConnectResult, Connected, ConnectedAccount, HideComment, ReactAsk,
    MediaAsk, OfferedAccount, PostAsk, ProfileAsk, TemplateAsk, TemplateReviewed, channel_network, own_channels,
};
use madops_base::seams::declared::{Done, Nothing, Refused};
use madops_base::seams::engine::{LaterProvider, LookupOptions, LookupResult, SendOptions, SendProvider, SendRequest, SendResult, ThroughOptions, ThroughPart, send_handles, send_through};
use madops_base::seams::relay::{
    MethodRule, NetworkOf, PutRule, RelayConnector, RelayError, Seam, SeamHandles, SeamOptions, SeamRules, SignedIn, define_seam, handle_of, refusal_stands, relay_seam,
    spend_code, via_relay,
};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

pub fn composed(platform: &Platform) -> BTreeMap<String, Arc<dyn ChannelProvider>> {
    crate::relay_channels::with_relay_channels(platform, own_channels(&platform.seams))
}

pub fn webhook_provider(channel: &str) -> Option<&'static str> {
    match channel {
        "sms" | "mms" => Some("twilio"),
        "whatsapp" | "facebook" | "instagram" => Some("meta"),
        "telegram" => Some("telegram"),
        "tiktok" => Some("tiktok"),
        _ => None,
    }
}

pub fn channels_of(provider: &str) -> Option<&'static [&'static str]> {
    match provider {
        "twilio" | "telnyx" => Some(&["sms"]),
        "meta" => Some(&["whatsapp", "facebook", "instagram"]),
        "telegram" => Some(&["telegram"]),
        "tiktok" => Some(&["tiktok"]),
        _ => None,
    }
}

pub struct MediaLimit {
    pub bytes: f64,
    pub types: Option<&'static [&'static str]>,
    pub label: &'static str,
}

const MB: f64 = 1024.0 * 1024.0;
const TEXT_TYPES: &[&str] = &[
    "image/",
    "video/",
    "audio/",
    "application/pdf",
    "text/vcard",
    "text/x-vcard",
];
const RICH_TYPES: &[&str] = &["image/", "video/", "audio/", "application/"];

pub fn media_limit(channel: &str) -> Option<MediaLimit> {
    Some(match channel {
        "sms" | "mms" => MediaLimit {
            bytes: 5.0 * MB,
            types: Some(TEXT_TYPES),
            label: "MMS",
        },
        "email" => MediaLimit {
            bytes: 25.0 * MB,
            types: None,
            label: "email",
        },
        "whatsapp" => MediaLimit {
            bytes: 16.0 * MB,
            types: Some(RICH_TYPES),
            label: "WhatsApp",
        },
        "facebook" => MediaLimit {
            bytes: 25.0 * MB,
            types: Some(RICH_TYPES),
            label: "Messenger",
        },
        "instagram" => MediaLimit {
            bytes: 8.0 * MB,
            types: Some(&["image/", "video/"]),
            label: "Instagram",
        },
        "telegram" => MediaLimit {
            bytes: 50.0 * MB,
            types: None,
            label: "Telegram",
        },
        "tiktok" => MediaLimit {
            bytes: 10.0 * MB,
            types: Some(&["image/"]),
            label: "TikTok",
        },
        "live-chat" => MediaLimit {
            bytes: 10.0 * MB,
            types: None,
            label: "live chat",
        },
        _ => return None,
    })
}

fn mb(bytes: f64) -> String {
    format!(
        "{} MB",
        madops_base::json::js_number(((bytes / 1024.0 / 1024.0) * 10.0 + 0.5).floor() / 10.0)
    )
}

pub fn media_problem(channel: &str, content_type: &str, size_bytes: f64) -> Option<String> {
    let limit = media_limit(channel)?;
    if size_bytes > limit.bytes {
        return Some(format!(
            "The file is {}, over the {} limit for {}.",
            mb(size_bytes),
            mb(limit.bytes),
            limit.label
        ));
    }
    if let Some(types) = limit.types {
        let lower = madops_base::shared::js::to_lower(content_type);
        if !types.iter().any(|t| lower.starts_with(t)) {
            return Some(format!(
                "{} does not take {content_type} files.",
                limit.label
            ));
        }
    }
    None
}

pub use madops_base::record::signature_scan;

fn kept_key(kept: &str, account: Option<&str>) -> String {
    match serde_json::from_str::<Value>(kept) {
        Ok(Value::Object(keys)) => match account.and_then(|account| keys.get(account)) {
            Some(Value::String(own)) => own.clone(),
            _ => kept.to_owned(),
        },
        _ => kept.to_owned(),
    }
}

fn handle_networks(channel: &str) -> Vec<String> {
    if channel == "instagram" { vec![channel_network(channel), channel_network("facebook")] } else { vec![channel_network(channel)] }
}

fn asked_of(args: &[Value]) -> Map<String, Value> {
    match args.first() {
        Some(Value::Object(map)) => map.clone(),
        _ => Map::new(),
    }
}

fn channel_handles(channel: &str) -> SeamHandles {
    let account: MethodRule<Option<String>> = Arc::new(|_method: &str, args: &[Value]| asked_of(args).get("account").and_then(Value::as_str).map(str::to_owned));
    let of: MethodRule<Vec<String>> = Arc::new(|_method: &str, args: &[Value]| asked_of(args).get("key").and_then(Value::as_str).map(str::to_owned).into_iter().collect());
    let put: PutRule = Arc::new(|_method: &str, args: &[Value], kept: &dyn Fn(&str) -> String| {
        let mut asked = asked_of(args);
        let Some(key) = asked.get("key").and_then(Value::as_str).map(str::to_owned) else { return args.to_vec() };
        let account = asked.get("account").and_then(Value::as_str).map(str::to_owned);
        asked.insert("key".to_owned(), Value::String(kept_key(&kept(&key), account.as_deref())));
        let mut out = vec![Value::Object(asked)];
        out.extend(args.iter().skip(1).cloned());
        out
    });
    SeamHandles { network: NetworkOf::Many(handle_networks(channel)), of, free: None, account: Some(account), put: Some(put) }
}

pub fn channel_send_handles(channel: &str) -> SeamHandles {
    send_handles(
        NetworkOf::Many(handle_networks(channel)),
        Some(Arc::new(|kept: &str, request: &Value| kept_key(kept, request.get("account").and_then(Value::as_str)))),
    )
}

pub fn channel_seam(channel: &str) -> Seam {
    define_seam(
        &format!("conversations.channel.{channel}"),
        &["hideComment", "media", "profile", "post", "submitTemplate"],
        SeamRules { handles: Some(channel_handles(channel)), ..SeamRules::default() },
    )
}

pub type Finish = Arc<dyn Fn(String, String) -> BoxFuture<'static, Result<SignedIn, RelayError>> + Send + Sync>;
pub type Disconnect = Arc<dyn Fn(String) -> BoxFuture<'static, Result<Value, RelayError>> + Send + Sync>;

#[derive(Clone)]
pub struct RelayChannelOptions {
    pub sign_in: Arc<dyn ChannelSignIn>,
    pub finish: Finish,
    pub disconnect: Disconnect,
}

#[derive(Clone)]
struct RelayChannel {
    connector: Arc<dyn RelayConnector>,
    channel: String,
    options: RelayChannelOptions,
    sub_account: Option<String>,
}

fn bare<T: serde::Serialize>(request: &T) -> Value {
    let mut value = serde_json::to_value(request).unwrap_or(Value::Null);
    if let Some(map) = value.as_object_mut() {
        if let Some(key) = map.get("key").and_then(Value::as_str).map(str::to_owned) {
            map.insert("key".to_owned(), Value::String(handle_of(Some(&key)).unwrap_or(key)));
        }
    }
    value
}

fn shaped<T: DeserializeOwned>(value: Value) -> Result<Option<T>, Error> {
    if value.is_null() {
        return Ok(None);
    }
    serde_json::from_value(value).map(Some).map_err(|e| Error::other(e.to_string()))
}

fn non_empty(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned)
}

impl RelayChannel {
    async fn ask(&self, method: &str, request: Value) -> Result<Value, Error> {
        let sub = self.sub_account.clone();
        let options = SeamOptions { key: None, sub_account: Some(Arc::new(move |_: &str, _: &[Value]| sub.clone())) };
        Ok(relay_seam(&self.connector, &channel_seam(&self.channel), options).call(method, vec![request]).await?)
    }

    async fn connect_with(&self, credentials: &BTreeMap<String, String>) -> ConnectResult {
        let Some(code) = credentials.get("code").filter(|c| !c.is_empty()) else {
            return Done::refused("The sign-in handed back no code; start connecting again from its link.");
        };
        let Some(state) = credentials.get("state").filter(|s| !s.is_empty()) else {
            return Done::refused("The sign-in's state is missing; start connecting again from its link.");
        };
        let signed = match (self.options.finish)(code.clone(), state.clone()).await {
            Ok(signed) => signed,
            Err(error) if error.is_uncertain() => return Done::refused("The relay did not answer, so nothing was connected; try connecting again."),
            Err(error) => return Done::refused(error.message().to_owned()),
        };
        let accounts: Vec<ConnectedAccount> = signed
            .accounts
            .iter()
            .map(|account| ConnectedAccount {
                channel: non_empty(account.more.get("channel")).unwrap_or_else(|| self.channel.clone()),
                name: account.name.clone(),
                address: non_empty(account.more.get("address")),
                external_id: non_empty(account.more.get("externalId")).unwrap_or_else(|| account.reference.clone()),
                display_name: Some(non_empty(account.more.get("displayName")).unwrap_or_else(|| account.name.clone())),
                abilities: match account.more.get("abilities") {
                    Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
                    _ => Vec::new(),
                },
                webhook_secret: non_empty(account.more.get("webhookSecret")),
                key: Some(via_relay(&signed.handle)),
                business_app: (account.more.get("businessApp") == Some(&Value::Bool(true))).then_some(true),
                quality: None,
                standing: None,
                direction: Some(ChannelDirection { version: signed.direction.version as f64, given_at: signed.direction.given_at.clone() }),
            })
            .collect();
        let offered = accounts.iter().skip(1).map(|a| OfferedAccount { channel: a.channel.clone(), name: a.name.clone(), external_id: a.external_id.clone() }).collect();
        Done::Ok(Connected { accounts, offered, signed_in: None })
    }
}

#[async_trait]
impl ChannelProvider for RelayChannel {
    async fn connect(&self, credentials: &BTreeMap<String, String>, _options: &ConnectOptions) -> Option<Result<ConnectResult, Error>> {
        Some(Ok(self.connect_with(credentials).await))
    }

    async fn hide_comment(&self, request: &HideComment) -> Option<Result<Value, Error>> {
        Some(self.ask("hideComment", bare(request)).await)
    }

    async fn media(&self, request: &MediaAsk) -> Option<Result<Option<ChannelMedia>, Error>> {
        Some(self.ask("media", bare(request)).await.and_then(shaped))
    }

    async fn profile(&self, request: &ProfileAsk) -> Option<Result<Option<ChannelProfile>, Error>> {
        Some(self.ask("profile", bare(request)).await.and_then(shaped))
    }

    async fn post(&self, request: &PostAsk) -> Option<Result<Option<ChannelPost>, Error>> {
        Some(self.ask("post", bare(request)).await.and_then(shaped))
    }

    async fn submit_template(&self, request: &TemplateAsk) -> Option<Result<Done<TemplateReviewed, Refused>, Error>> {
        let answer = match self.ask("submitTemplate", bare(request)).await {
            Ok(answer) => answer,
            Err(error) => return Some(Err(error)),
        };
        if answer.get("ok") == Some(&Value::Bool(true)) {
            return Some(shaped::<TemplateReviewed>(answer).map(|reviewed| match reviewed {
                Some(reviewed) => Done::Ok(reviewed),
                None => Done::refused(""),
            }));
        }
        Some(Ok(Done::refused(answer.get("reason").and_then(Value::as_str).unwrap_or_default().to_owned())))
    }

    fn sign_in(&self) -> Option<Arc<dyn ChannelSignIn>> {
        Some(self.options.sign_in.clone())
    }

    async fn release(&self, key: &str) -> Option<Result<(), Error>> {
        let handle = handle_of(Some(key)).unwrap_or_else(|| key.to_owned());
        match (self.options.disconnect)(handle).await {
            Ok(_) => Some(Ok(())),
            Err(error) if refusal_stands(&error) => Some(Ok(())),
            Err(error) => Some(Err(error.into())),
        }
    }

    async fn spend(&self, code: &str) -> Option<Result<(), Error>> {
        let finish = self.options.finish.clone();
        spend_code(move |given, state| finish(given, state), code).await;
        Some(Ok(()))
    }

    fn for_sub_account(&self, sub_account_id: &str) -> Option<Arc<dyn ChannelProvider>> {
        Some(Arc::new(RelayChannel { sub_account: Some(sub_account_id.to_owned()), ..self.clone() }))
    }
}

pub fn relay_channel_provider(connector: Arc<dyn RelayConnector>, channel: &str, options: RelayChannelOptions) -> Arc<dyn ChannelProvider> {
    Arc::new(RelayChannel { connector, channel: channel.to_owned(), options, sub_account: None })
}

pub type Through = Arc<dyn Fn() -> bool + Send + Sync>;

struct ChannelEither {
    own: Option<Arc<dyn ChannelProvider>>,
    relayed: Arc<dyn ChannelProvider>,
    first: Option<Arc<dyn ChannelProvider>>,
    through: Through,
}

impl ChannelEither {
    fn of(&self, key: Option<&str>) -> Option<Arc<dyn ChannelProvider>> {
        if handle_of(key).is_some() { Some(self.relayed.clone()) } else { self.own.clone() }
    }
}

#[async_trait]
impl ChannelProvider for ChannelEither {
    async fn connect(&self, credentials: &BTreeMap<String, String>, options: &ConnectOptions) -> Option<Result<ConnectResult, Error>> {
        self.first.as_ref()?.connect(credentials, options).await
    }

    fn sign_in(&self) -> Option<Arc<dyn ChannelSignIn>> {
        self.first.as_ref()?.sign_in()
    }

    async fn hide_comment(&self, request: &HideComment) -> Option<Result<Value, Error>> {
        let answered = match self.of(request.key.as_deref()) {
            Some(provider) => provider.hide_comment(request).await,
            None => None,
        };
        Some(answered.unwrap_or_else(|| Err(Error::other("No provider hides comments for this Channel here."))))
    }

    async fn react(&self, request: &ReactAsk) -> Option<Result<Done<Nothing, Refused>, Error>> {
        self.of(request.key.as_deref())?.react(request).await
    }

    async fn media(&self, request: &MediaAsk) -> Option<Result<Option<ChannelMedia>, Error>> {
        let answered = match self.of(request.key.as_deref()) {
            Some(provider) => provider.media(request).await,
            None => None,
        };
        Some(answered.unwrap_or(Ok(None)))
    }

    async fn profile(&self, request: &ProfileAsk) -> Option<Result<Option<ChannelProfile>, Error>> {
        let answered = match self.of(request.key.as_deref()) {
            Some(provider) => provider.profile(request).await,
            None => None,
        };
        Some(answered.unwrap_or(Ok(None)))
    }

    async fn post(&self, request: &PostAsk) -> Option<Result<Option<ChannelPost>, Error>> {
        let answered = match self.of(request.key.as_deref()) {
            Some(provider) => provider.post(request).await,
            None => None,
        };
        Some(answered.unwrap_or(Ok(None)))
    }

    async fn submit_template(&self, request: &TemplateAsk) -> Option<Result<Done<TemplateReviewed, Refused>, Error>> {
        let answered = match self.of(request.key.as_deref()) {
            Some(provider) => provider.submit_template(request).await,
            None => None,
        };
        Some(answered.unwrap_or_else(|| Ok(Done::refused("No provider takes templates for this Channel here."))))
    }

    async fn release(&self, key: &str) -> Option<Result<(), Error>> {
        let answered = match self.of(Some(key)) {
            Some(provider) => provider.release(key).await,
            None => None,
        };
        Some(answered.unwrap_or(Ok(())))
    }

    async fn spend(&self, code: &str) -> Option<Result<(), Error>> {
        Some(self.relayed.spend(code).await.unwrap_or(Ok(())))
    }

    fn for_sub_account(&self, sub_account_id: &str) -> Option<Arc<dyn ChannelProvider>> {
        let own = self.own.as_ref().map(|own| own.for_sub_account(sub_account_id).unwrap_or_else(|| own.clone()));
        let relayed = self.relayed.for_sub_account(sub_account_id).unwrap_or_else(|| self.relayed.clone());
        Some(channel_either(own, relayed, self.through.clone()))
    }
}

pub fn channel_either(own: Option<Arc<dyn ChannelProvider>>, relayed: Arc<dyn ChannelProvider>, through: Through) -> Arc<dyn ChannelProvider> {
    let first = if through() { Some(relayed.clone()) } else { own.clone() };
    Arc::new(ChannelEither { own, relayed, first, through })
}

static BEARER: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"^Bearer ([^\n\r\x{2028}\x{2029}]+)$").expect("bearer pattern"));

struct SendEither {
    own: LaterProvider,
    relayed: Arc<dyn SendProvider>,
    asks_relay: Through,
}

#[async_trait]
impl SendProvider for SendEither {
    async fn send(&self, request: &SendRequest, options: &SendOptions) -> Result<SendResult, Error> {
        let authorization = request.headers.as_ref().and_then(|h| h.get("authorization")).and_then(Value::as_str).unwrap_or_default();
        let handle = handle_of(BEARER.captures(authorization).and_then(|c| c.get(1)).map(|m| m.as_str()));
        if let Some(handle) = handle {
            let mut headers = request.headers.clone().unwrap_or_default();
            headers.insert("authorization".to_owned(), Value::String(format!("Bearer {handle}")));
            let relayed = SendRequest { headers: Some(headers), ..request.clone() };
            return self.relayed.send(&relayed, options).await;
        }
        match (self.own)() {
            Some(own) => own.send(request, options).await,
            None => Ok(SendResult::Refused { reason: "No provider for this Channel is set up on this server.".to_owned(), code: None }),
        }
    }

    async fn lookup(&self, reference: &str, options: Option<&LookupOptions>) -> Result<LookupResult, Error> {
        let found = match (self.own)() {
            Some(own) => own.lookup(reference, options).await?,
            None => LookupResult::Bool(false),
        };
        if found == LookupResult::Bool(false) && (self.asks_relay)() {
            return self.relayed.lookup(reference, None).await;
        }
        Ok(found)
    }
}

pub fn channel_send_either(own: LaterProvider, relayed: Arc<dyn SendProvider>, asks_relay: Through) -> Arc<dyn SendProvider> {
    let provider: Arc<dyn SendProvider> = Arc::new(SendEither { own: own.clone(), relayed: relayed.clone(), asks_relay });
    send_through(vec![ThroughPart::Later(own), ThroughPart::Now(Some(relayed))], ThroughOptions { provider, timeout_ms: None, retry_without_receipt: None })
}
