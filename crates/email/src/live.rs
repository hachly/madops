// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock, OnceLock};

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, header};
use axum::response::Response;
use madops_base::identity::crypto::{hex, hmac_sha256};
use madops_base::Platform;
use madops_base::error::Error;
use madops_base::front::routes::via_api;
use madops_base::record::Place;
use madops_base::seams::declared::brands::brands;
use madops_base::seams::declared::platform::{RelayProvider, relay_link};
use madops_base::seams::declared::relay::RelayEventReceiver;
use madops_base::seams::edge::{DnsRecord, system_dns};
use madops_base::seams::engine::{
    LookupOptions, LookupResult, RelaySendOptions, SEND_LAYER_ROUTE, SendOptions, SendProvider, SendRequest, SendResult, ThroughOptions, ThroughPart, relay_send_provider, send_layer_inner, send_through,
};
use madops_base::seams::mail_sync::{self, AuthorizeInput, MailSendOptions, MailSync, MailboxCredentials, MailboxProvider, OauthMailbox, find_mail_sync};
use madops_base::seams::networks::{SignIn, SignInOptions, SignInPlace, create_sign_in};
use madops_base::seams::relay::{
    NetworkOf, RelayConnector, RelayError, Seam, SeamHandles, SeamOptions, SeamRules, SignInFinish, SignInHandle, SignInStart, define_seam, handle_of, refusal_stands,
    relay_connector_of, relay_seam, relay_sign_in, spend_code, via_relay,
};
use regex::Regex;
use serde_json::{Value, json};

use crate::platform_mail::{PLATFORM_MAIL_CONNECTION, platform_mail_notice};
use crate::providers::{DnsResolver, GMAIL_SEND_NETWORK, MailboxService, SendingProvider, unreachable_domain};
use crate::tools::events::html_text_of;

pub const MAILBOX_CALLBACK_PATH: &str = "/mailboxes/callback";
const EVENTS_PATH: &str = "/email/events/receive";
const NO_EMAIL_PROVIDER: &str = "No provider is set up to send email messages.";
pub(crate) static UUID: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$").expect("a fixed pattern"));
static SENDING_SEAM: LazyLock<Seam> = LazyLock::new(|| define_seam("email.sending", &["domain"], SeamRules::default()));

pub fn notice_secret(platform: &Platform, reference: &str) -> Result<String, Error> {
    Ok(hex(&hmac_sha256(&platform.key("ses-notices")?, reference.as_bytes())))
}

fn relays(platform: &Platform, provider: RelayProvider) -> bool {
    relay_link(&platform.seams).is_some_and(|link| link.uses(provider))
}

fn connector(platform: &Platform) -> Result<Arc<dyn RelayConnector>, Error> {
    relay_connector_of(&platform.seams)
}

pub struct LiveSending {
    platform: Platform,
}

impl LiveSending {
    pub fn new(platform: Platform) -> Self {
        Self { platform }
    }
}

#[async_trait]
impl SendingProvider for LiveSending {
    async fn name(&self) -> Result<String, Error> {
        Ok("ses".into())
    }

    async fn signing_secret(&self, reference: &str) -> Result<String, Error> {
        notice_secret(&self.platform, reference)
    }

    async fn from(&self) -> Result<Option<String>, Error> {
        if relays(&self.platform, RelayProvider::Email) {
            return Ok(None);
        }
        Ok(self.platform.seams.find::<crate::smtp::Smtp>().map(|smtp| smtp.from.clone()))
    }

    async fn has_domain(&self) -> Result<bool, Error> {
        Ok(relays(&self.platform, RelayProvider::Email) || self.platform.seams.find::<crate::ses::Ses>().is_some())
    }

    async fn domain(&self, domain: &str, place: &Place) -> Result<Value, Error> {
        if !relays(&self.platform, RelayProvider::Email) {
            if let Some(ses) = self.platform.seams.find::<crate::ses::Ses>() {
                return Ok(ses.domain(domain, place).await);
            }
        }
        let sub_account = Arc::new(|_method: &str, args: &[Value]| args.get(1).and_then(|p| p.get("subAccountId")).and_then(Value::as_str).map(str::to_owned));
        let calls = relay_seam(&connector(&self.platform)?, &SENDING_SEAM, SeamOptions { sub_account: Some(sub_account), ..SeamOptions::default() });
        match calls.call("domain", vec![json!(domain), json!({ "accountId": place.account_id, "subAccountId": place.sub_account_id })]).await {
            Ok(Value::Null) => Ok(unreachable_domain(domain)),
            Ok(found) => Ok(found),
            Err(error @ RelayError::Refusal { .. }) => Ok(json!({ "ready": false, "reason": error.message() })),
            Err(RelayError::Uncertain { .. }) => Ok(unreachable_domain(domain)),
            Err(error) => Err(error.into()),
        }
    }
}

pub struct PublicDns {
    platform: Platform,
}

impl PublicDns {
    pub fn new(platform: Platform) -> Self {
        Self { platform }
    }
}

#[async_trait]
impl DnsResolver for PublicDns {
    async fn lookup(&self, type_: &str, host: &str) -> Vec<String> {
        let dns = system_dns(&self.platform.seams);
        if type_ == "MX" {
            return match dns {
                Ok(dns) => dns.resolve_mx(host).await,
                Err(_) => madops_base::seams::edge::resolve_mx(host).await,
            };
        }
        let Ok(dns) = dns else { return Vec::new() };
        match type_ {
            "TXT" => dns.resolve(DnsRecord::Txt, host).await,
            "CNAME" => dns.resolve(DnsRecord::Cname, host).await,
            _ => Vec::new(),
        }
    }
}

pub struct EmailNotices {
    platform: Platform,
}

impl EmailNotices {
    pub fn new(platform: Platform) -> Self {
        Self { platform }
    }

    async fn deliver(&self, body: String) -> Response {
        let base = self.platform.settings().map(|s| s.hook_base.trim_end_matches('/').to_owned()).unwrap_or_default();
        let request = Request::builder().method(Method::POST).uri(format!("{base}{EVENTS_PATH}")).header(header::CONTENT_TYPE, "application/json").body(Body::from(body));
        match request {
            Ok(request) => via_api(&self.platform.seams)(request).await,
            Err(_) => Response::builder().status(400).body(Body::empty()).unwrap_or_default(),
        }
    }

    async fn read(&self, body: &str) -> Option<Response> {
        let notice: Value = serde_json::from_str(body).ok()?;
        let payload = notice.get("payload").and_then(Value::as_str).map(str::to_owned);
        let connection = notice.get("connection").and_then(Value::as_str).map(str::to_owned);
        if connection.as_deref() == Some(PLATFORM_MAIL_CONNECTION) {
            if let Some(payload) = payload.clone() {
                let done = self
                    .platform
                    .database
                    .system(|db| async move {
                        let text_of = html_text_of();
                        platform_mail_notice(&db, &payload, &text_of).await
                    })
                    .await;
                return done.ok().map(|()| Response::builder().header(header::CONTENT_TYPE, "application/json").body(Body::from("{\"ok\":true}")).unwrap_or_default());
            }
        }
        if notice.get("provider").and_then(Value::as_str) == Some("ses") {
            if let (Some(connection), Some(payload)) = (connection, payload) {
                let secret = notice_secret(&self.platform, &connection).ok()?;
                let signature = hex(&hmac_sha256(secret.as_bytes(), payload.as_bytes()));
                let signed = json!({ "provider": "ses", "connection": connection, "payload": payload, "signature": signature });
                return Some(self.deliver(signed.to_string()).await);
            }
        }
        None
    }
}

#[async_trait]
impl RelayEventReceiver for EmailNotices {
    fn to(&self) -> &str {
        "email.events.receive"
    }

    async fn receive(&self, body: &str) -> Response {
        match self.read(body).await {
            Some(answer) => answer,
            None => self.deliver(body.to_owned()).await,
        }
    }
}

pub(crate) fn headers_of(request: &SendRequest) -> impl Iterator<Item = (&String, &Value)> {
    request.headers.iter().flat_map(|headers| madops_base::js::js_keys(headers).into_iter().map(|key| (key, &headers[key])))
}

pub(crate) async fn sent_lookup(platform: &Platform, reference: &str) -> LookupResult {
    if !UUID.is_match(reference) {
        return LookupResult::Bool(false);
    }
    let reference = reference.to_owned();
    let found = platform
        .database
        .system(|db| async move { Ok(db.query("SELECT provider_id FROM email_messages WHERE id = $1 LIMIT 1", &[madops_base::db::Param::from(reference.as_str())]).await?) })
        .await;
    match found {
        Err(_) => LookupResult::Null,
        Ok(rows) => match rows.first().and_then(|row| row.str("provider_id")) {
            Some(id) => LookupResult::ProviderId(id),
            None => LookupResult::Bool(false),
        },
    }
}

struct SentFirst {
    platform: Platform,
    relayed: Arc<dyn SendProvider>,
}

#[async_trait]
impl SendProvider for SentFirst {
    async fn send(&self, request: &SendRequest, options: &SendOptions) -> Result<SendResult, Error> {
        self.relayed.send(request, options).await
    }

    async fn lookup(&self, reference: &str, _options: Option<&LookupOptions>) -> Result<LookupResult, Error> {
        match sent_lookup(&self.platform, reference).await {
            LookupResult::Null | LookupResult::Bool(false) => self.relayed.lookup(reference, None).await,
            here => Ok(here),
        }
    }
}

pub fn email_send_now(platform: &Platform) -> Option<Arc<dyn SendProvider>> {
    if !relays(platform, RelayProvider::Email) {
        return send_layer_inner(&platform.seams, "email", SEND_LAYER_ROUTE);
    }
    let relayed = relay_send_provider(&connector(platform).ok()?, "email", None, RelaySendOptions::default());
    Some(send_through(
        vec![ThroughPart::Now(Some(relayed.clone()))],
        ThroughOptions { provider: Arc::new(SentFirst { platform: platform.clone(), relayed }), timeout_ms: None, retry_without_receipt: None },
    ))
}

pub struct LiveEmailSend {
    platform: Platform,
}

impl LiveEmailSend {
    pub fn new(platform: Platform) -> Self {
        Self { platform }
    }
}

#[async_trait]
impl SendProvider for LiveEmailSend {
    fn retry_without_receipt(&self) -> Option<bool> {
        email_send_now(&self.platform).and_then(|p| p.retry_without_receipt())
    }

    fn timeout_ms(&self) -> Option<i64> {
        email_send_now(&self.platform).and_then(|p| p.timeout_ms())
    }

    async fn send(&self, request: &SendRequest, options: &SendOptions) -> Result<SendResult, Error> {
        match email_send_now(&self.platform) {
            Some(provider) => provider.send(request, options).await,
            None => Ok(SendResult::Refused { reason: NO_EMAIL_PROVIDER.into(), code: None }),
        }
    }

    async fn lookup(&self, reference: &str, options: Option<&LookupOptions>) -> Result<LookupResult, Error> {
        match email_send_now(&self.platform) {
            Some(provider) => provider.lookup(reference, options).await,
            None => Ok(LookupResult::Unknown),
        }
    }
}

fn mailbox_handles() -> SeamHandles {
    let account = |args: &[Value]| args.first().and_then(|a| a.get("account")).and_then(Value::as_str).map(str::to_owned);
    SeamHandles {
        network: NetworkOf::One(GMAIL_SEND_NETWORK.into()),
        of: Arc::new(move |method: &str, args: &[Value]| if method == "send" { account(args).into_iter().collect() } else { Vec::new() }),
        free: Some(vec!["lookup".into()]),
        account: None,
        put: Some(Arc::new(move |method: &str, args: &[Value], kept: &dyn Fn(&str) -> String| {
            let Some(held) = account(args).filter(|_| method == "send") else { return args.to_vec() };
            let mut out = args.to_vec();
            if let Some(Value::Object(sent)) = out.first_mut() {
                sent.insert("account".into(), Value::String(kept(&held)));
            }
            out
        })),
    }
}

pub const MAILBOX_SEND_SEAM: &str = "send.mailbox";

fn relay_mailbox(platform: &Platform) -> Option<Arc<dyn SendProvider>> {
    Some(relay_send_provider(&connector(platform).ok()?, "mailbox", Some(mailbox_handles()), RelaySendOptions::default()))
}

fn gmail_through_relay(platform: &Platform) -> bool {
    #[cfg(feature = "harness")]
    if let Some(mail) = platform.seams.find::<crate::harness::Mailboxes>() {
        return mail.via_relay;
    }
    relay_link(&platform.seams).is_some_and(|link| link.serves(RelayProvider::Networks, MAILBOX_SEND_SEAM))
}

pub struct LiveMailboxSend {
    platform: Platform,
}

impl LiveMailboxSend {
    pub fn new(platform: Platform) -> Self {
        Self { platform }
    }

    fn own(&self) -> Result<Arc<dyn MailSync>, Error> {
        mail_sync::mail_sync(&self.platform.seams)
    }
}

#[async_trait]
impl SendProvider for LiveMailboxSend {
    fn retry_without_receipt(&self) -> Option<bool> {
        let mut all: Vec<Option<bool>> = Vec::new();
        if let Some(own) = find_mail_sync(&self.platform.seams) {
            all.push(Some(own.retry_without_receipt()));
        }
        if let Some(relayed) = relay_mailbox(&self.platform) {
            all.push(relayed.retry_without_receipt());
        }
        if all.iter().any(|p| *p == Some(false)) {
            return Some(false);
        }
        if !all.is_empty() && all.iter().all(|p| *p == Some(true)) { Some(true) } else { None }
    }

    fn timeout_ms(&self) -> Option<i64> {
        let mut longest = find_mail_sync(&self.platform.seams).map_or(0, |own| own.timeout_ms());
        if let Some(relayed) = relay_mailbox(&self.platform) {
            longest = longest.max(relayed.timeout_ms().unwrap_or(0));
        }
        if longest > 0 { Some(longest) } else { None }
    }

    async fn send(&self, request: &SendRequest, options: &SendOptions) -> Result<SendResult, Error> {
        match handle_of(request.account.as_deref()) {
            None => {
                let mut fields = serde_json::to_value(request)?;
                if request.headers.is_some() {
                    fields["headers"] = Value::Object(headers_of(request).map(|(name, value)| (name.clone(), value.clone())).collect());
                }
                let sent: mail_sync::OrderedMailboxSend = serde_json::from_value(fields)?;
                let outcome = self.own()?.send_ordered(&sent, MailSendOptions { may_write: options.may_write.clone(), timeout_ms: options.timeout_ms }).await?;
                serde_json::from_value(serde_json::to_value(outcome).map_err(|e| Error::other(e.to_string()))?).map_err(|e| Error::other(e.to_string()))
            }
            Some(handle) => {
                let relayed = relay_mailbox(&self.platform).ok_or_else(|| Error::other("No relay connector is registered: the relay crate provides it"))?;
                relayed.send(&SendRequest { account: Some(handle), ..request.clone() }, options).await
            }
        }
    }

    async fn lookup(&self, reference: &str, options: Option<&LookupOptions>) -> Result<LookupResult, Error> {
        let found = self.own()?.lookup(reference, options.map(|o| mail_sync::LookupOptions { attempt_at: o.attempt_at })).await?;
        if found == LookupResult::Bool(false) && gmail_through_relay(&self.platform) {
            if let Some(relayed) = relay_mailbox(&self.platform) {
                return relayed.lookup(reference, None).await;
            }
        }
        Ok(found)
    }
}

const NOT_IN_SUB_ACCOUNT: &str = "a mailbox is connected by a User in a Sub-account.";
const BAD_STATE: &str = "the sign-in's state is missing, expired or not from this sign-in; start connecting again from its link.";

pub struct LiveMailboxes {
    platform: Platform,
    sign_in: OnceLock<Arc<dyn SignIn>>,
}

impl LiveMailboxes {
    pub fn new(platform: Platform) -> Self {
        Self { platform, sign_in: OnceLock::new() }
    }

    fn own(&self) -> Option<Arc<dyn MailSync>> {
        find_mail_sync(&self.platform.seams)
    }

    fn signer(&self) -> Result<Arc<dyn SignIn>, Error> {
        if let Some(made) = self.sign_in.get() {
            return Ok(made.clone());
        }
        #[cfg(feature = "harness")]
        if let Some(mail) = self.platform.seams.find::<crate::harness::Mailboxes>() {
            return Ok(mail.signer.clone());
        }
        let settings = self.platform.settings()?;
        let made = create_sign_in(
            &self.platform.seams,
            SignInOptions {
                key: self.platform.key("mailbox-sign-in")?.to_vec(),
                hook_base: settings.hook_base.clone(),
                clock: self.platform.clock.clone(),
                purpose: Some("mailbox".into()),
                path: Some(MAILBOX_CALLBACK_PATH.into()),
                result_key: None,
                confirmation: brands(&self.platform.seams).map(|b| b.sign_in_confirmation()),
            },
        )?;
        Ok(self.sign_in.get_or_init(|| made).clone())
    }

    fn state(&self, sub_account_id: &str, origin: Option<&str>, user_id: &str, provider: &str) -> Result<String, Error> {
        let place = SignInPlace { sub_account_id: sub_account_id.to_owned(), user_id: None, started_by: Some(user_id.to_owned()) };
        Ok(self.signer()?.state(&place, provider, origin, Some(user_id)))
    }

    fn check(&self, state: &str, sub_account_id: &str, user_id: &str, provider: &str) -> Result<bool, Error> {
        let place = SignInPlace { sub_account_id: sub_account_id.to_owned(), user_id: None, started_by: None };
        Ok(self.signer()?.check(state, &place, provider, Some(user_id)))
    }

    fn redirect_uri(&self, provider: &str) -> Result<String, Error> {
        Ok(self.signer()?.redirect_uri(provider))
    }

    fn relay_sign_in(&self) -> Result<Arc<dyn madops_base::seams::relay::RelaySignInPort>, Error> {
        #[cfg(feature = "harness")]
        if let Some(mail) = self.platform.seams.find::<crate::harness::Mailboxes>() {
            return Ok(mail);
        }
        Ok(relay_sign_in(&connector(&self.platform)?))
    }
}

fn oauth(provider: &str) -> OauthMailbox {
    if provider == "outlook" { OauthMailbox::Outlook } else { OauthMailbox::Gmail }
}

fn mailbox_provider(provider: &str) -> MailboxProvider {
    match provider {
        "outlook" => MailboxProvider::Outlook,
        "imap" => MailboxProvider::Imap,
        _ => MailboxProvider::Gmail,
    }
}

fn refused(reason: &str) -> Value {
    json!({ "ok": false, "reason": reason })
}

#[async_trait]
impl MailboxService for LiveMailboxes {
    async fn name(&self) -> Option<String> {
        self.own().map(|own| own.name())
    }

    async fn sign_in(&self, provider: &str, credentials: &Value, place: Option<&Value>) -> Result<Value, Error> {
        let code = credentials.get("code").is_some();
        let state = credentials.get("state").and_then(Value::as_str);
        let account_id = place.and_then(|p| p.get("accountId")).and_then(Value::as_str).unwrap_or_default().to_owned();
        let sub_account_id = place.and_then(|p| p.get("subAccountId")).and_then(Value::as_str).map(str::to_owned);
        let user_id = place.and_then(|p| p.get("userId")).and_then(Value::as_str).map(str::to_owned);
        if provider != "gmail" || !code || !gmail_through_relay(&self.platform) {
            let Some(own) = self.own() else { return Ok(refused("mailbox sign-in is not set up on this server.")) };
            if provider != "imap" && code {
                let (Some(sub_account_id), Some(user_id)) = (&sub_account_id, &user_id) else { return Ok(refused(NOT_IN_SUB_ACCOUNT)) };
                match state {
                    Some(state) if self.check(state, sub_account_id, user_id, provider)? => {}
                    _ => return Ok(refused(BAD_STATE)),
                }
            }
            #[cfg(feature = "harness")]
            if let Some(mail) = self.platform.seams.find::<crate::harness::Mailboxes>() {
                if !mail.bound().await {
                    return mail.ask("signIn", vec![json!(provider), credentials.clone(), json!(place)]).await;
                }
            }
            let given: MailboxCredentials = serde_json::from_value(credentials.clone()).map_err(|e| Error::other(e.to_string()))?;
            let at = place.map(|_| mail_sync::SignInPlace { account_id: account_id.clone(), sub_account_id: sub_account_id.clone(), user_id: user_id.clone() });
            let signed = own.sign_in(mailbox_provider(provider), &given, at.as_ref()).await?;
            return serde_json::to_value(signed).map_err(|e| Error::other(e.to_string()));
        }
        let (Some(sub_account_id), Some(user_id)) = (sub_account_id.filter(|_| place.is_some()), user_id) else { return Ok(refused(NOT_IN_SUB_ACCOUNT)) };
        let given_code = credentials.get("code").and_then(Value::as_str).unwrap_or_default().to_owned();
        let port = self.relay_sign_in()?;
        let state = match state {
            Some(state) if self.check(state, &sub_account_id, &user_id, "gmail")? => state.to_owned(),
            _ => {
                spend_code(|code, state| async move { port.finish(&SignInFinish { code, state }).await }, &given_code).await;
                return Ok(refused(BAD_STATE));
            }
        };
        match port.finish(&SignInFinish { code: given_code, state }).await {
            Ok(signed) => match signed.accounts.first() {
                None => Ok(refused("the sign-in gave no mailbox.")),
                Some(account) => Ok(json!({ "ok": true, "address": account.reference, "credentialRef": via_relay(&signed.handle), "direction": signed.direction })),
            },
            Err(RelayError::Uncertain { .. }) => Ok(refused("the relay did not answer, so nothing was connected; try again.")),
            Err(error) => Ok(refused(error.message())),
        }
    }

    async fn sign_in_link(&self, provider: &str, place: &Value, origin: Option<&str>) -> Option<Result<Value, Error>> {
        Some(self.link(provider, place, origin).await)
    }

    async fn release(&self, reference: &str) -> Option<Result<(), Error>> {
        let Some(handle) = handle_of(Some(reference)) else {
            return Some(match self.own() {
                Some(own) => own.release(reference).await,
                None => Ok(()),
            });
        };
        let port = match self.relay_sign_in() {
            Ok(port) => port,
            Err(error) => return Some(Err(error)),
        };
        Some(match port.disconnect(&SignInHandle { handle }).await {
            Ok(_) => Ok(()),
            Err(error) if refusal_stands(&error) => Ok(()),
            Err(error) => Err(error.into()),
        })
    }

    async fn send_only(&self, reference: &str) -> Option<bool> {
        Some(handle_of(Some(reference)).is_some())
    }

    async fn signing_secret(&self, reference: &str) -> Option<Result<String, Error>> {
        self.own().map(|own| Ok(own.signing_secret(reference)))
    }

    async fn changes(&self, reference: &str, cursor: Option<&str>) -> Option<Result<Value, Error>> {
        let own = self.own()?;
        Some(match own.changes(reference, cursor).await {
            Ok(changed) => serde_json::to_value(changed).map_err(|e| Error::other(e.to_string())),
            Err(error) => Err(error),
        })
    }

    async fn reconcile(&self) -> Option<Result<(), Error>> {
        let own = self.own()?;
        Some(own.reconcile().await)
    }

    async fn backlog(&self, reference: &str) -> Option<f64> {
        self.own().map(|own| own.backlog(reference) as f64)
    }

    async fn offers(&self, method: &str) -> bool {
        match method {
            "signIn" | "signInLink" | "sendOnly" | "release" => true,
            _ => self.own().is_some(),
        }
    }
}

impl LiveMailboxes {
    async fn link(&self, provider: &str, place: &Value, origin: Option<&str>) -> Result<Value, Error> {
        let sub_account_id = place.get("subAccountId").and_then(Value::as_str);
        let user_id = place.get("userId").and_then(Value::as_str).unwrap_or_default();
        if provider != "gmail" || !gmail_through_relay(&self.platform) {
            let (Some(sub_account_id), Some(own)) = (sub_account_id, self.own()) else { return Ok(Value::Null) };
            let state = self.state(sub_account_id, origin, user_id, provider)?;
            let input = AuthorizeInput { state, redirect_uri: self.redirect_uri(provider)? };
            #[cfg(feature = "harness")]
            if let Some(mail) = self.platform.seams.find::<crate::harness::Mailboxes>() {
                if !mail.bound().await {
                    return mail.ask("authorize", vec![json!(provider), json!(input)]).await;
                }
            }
            let url = own.authorize_url(oauth(provider), &input);
            return Ok(match url {
                None => Value::Null,
                Some(url) => json!({ "url": url, "sendOnly": false, "clientId": own.oauth_client_id(oauth(provider)), "appName": own.oauth_app_name(oauth(provider)) }),
            });
        }
        let Some(sub_account_id) = sub_account_id else { return Ok(Value::Null) };
        let state = self.state(sub_account_id, origin, user_id, "gmail")?;
        let redirect_uri = self.redirect_uri("gmail")?;
        let started = self
            .relay_sign_in()?
            .start(&SignInStart {
                network: GMAIL_SEND_NETWORK.into(),
                sub_account_id: sub_account_id.to_owned(),
                return_to: redirect_uri.clone(),
                state: state.clone(),
                user: Some(user_id.to_owned()),
            })
            .await?;
        let url = madops_base::front::start::with_search_params(&started.url, &[("state", &state), ("redirect_uri", &redirect_uri)]).ok_or_else(|| Error::other("Invalid URL"))?;
        Ok(json!({ "url": url, "sendOnly": true }))
    }
}
