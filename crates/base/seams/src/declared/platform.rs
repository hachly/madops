// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use axum::response::Response;
use madops_base_core::db::{Db, Param};
use madops_base_core::error::{Error, ErrorCode, ToolError};
use madops_base_core::seams::Seams;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Done, Refused};
use crate::relay::{ConnectionOf, RelayConnection, RelayFilesPort, RelayInstallPort, RelayKey, RelaySignInPort, RelayStanding};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RelayProvider {
    Ai,
    Phone,
    Email,
    Networks,
}

pub const RELAY_PROVIDERS: [RelayProvider; 4] = [RelayProvider::Ai, RelayProvider::Phone, RelayProvider::Email, RelayProvider::Networks];

impl RelayProvider {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ai => "ai",
            Self::Phone => "phone",
            Self::Email => "email",
            Self::Networks => "networks",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RelayLinkSource {
    Settings,
    Connect,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayLinkState {
    pub source: RelayLinkSource,
    pub url: String,
    pub key: RelayKey,
    pub install_id: Option<String>,
    pub level: Option<String>,
    pub providers: BTreeMap<RelayProvider, bool>,
    pub account_id: Option<String>,
    pub at: Option<String>,
}

impl RelayLinkState {
    pub fn uses(&self, provider: RelayProvider) -> bool {
        self.providers.get(&provider) != Some(&false)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RelayProblem {
    Key,
    Suspended,
    Balance,
}

#[async_trait]
pub trait RelayLink: Send + Sync {
    fn current(&self) -> Option<RelayLinkState>;
    fn uses(&self, provider: RelayProvider) -> bool {
        self.current().is_some_and(|state| state.uses(provider))
    }
    fn serves(&self, provider: RelayProvider, seam: &str) -> bool;
    async fn refresh(&self) -> Result<(), Error>;
    async fn standing(&self) -> Option<RelayStanding>;
    fn standing_now(&self) -> Option<RelayStanding>;
    fn problem(&self) -> Option<RelayProblem>;
    fn files(&self) -> Option<Arc<dyn RelayFilesPort>>;
    fn sign_in(&self) -> Option<Arc<dyn RelaySignInPort>>;
    fn install(&self) -> Option<Arc<dyn RelayInstallPort>>;
    fn changed(&self);
}

pub fn put_relay_link(seams: &Seams, link: Arc<dyn RelayLink>) {
    seams.put::<dyn RelayLink>(link);
}

pub fn relay_link(seams: &Seams) -> Option<Arc<dyn RelayLink>> {
    seams.find::<dyn RelayLink>()
}

#[cfg(feature = "harness")]
pub fn relay_in_settings(seams: &Seams, provider: RelayProvider) -> bool {
    relay_link(seams).and_then(|link| link.current()).is_some_and(|state| state.source == RelayLinkSource::Settings && state.uses(provider))
}

#[cfg(feature = "harness")]
pub async fn starts_relayed(seams: &Seams, provider: RelayProvider) -> Result<bool, Error> {
    require_relay_link(seams)?.refresh().await?;
    Ok(relay_in_settings(seams, provider))
}

pub fn require_relay_link(seams: &Seams) -> Result<Arc<dyn RelayLink>, Error> {
    relay_link(seams).ok_or_else(|| Error::other("No relay link is registered: the platform crate provides it"))
}

pub fn relay_connection_of(seams: &Seams) -> ConnectionOf {
    let seams = seams.clone();
    Arc::new(move || relay_link(&seams).and_then(|link| link.current()).map(|state| RelayConnection { url: state.url, key: state.key }))
}

pub struct RelayOwn(pub RelayProvider);

pub fn add_relay_own(seams: &Seams, provider: RelayProvider) {
    seams.add::<RelayOwn>(Arc::new(RelayOwn(provider)));
}

pub fn relay_own(seams: &Seams) -> BTreeMap<RelayProvider, bool> {
    let added = seams.all::<RelayOwn>();
    RELAY_PROVIDERS.iter().map(|provider| (*provider, added.iter().any(|own| own.0 == *provider))).collect()
}

pub const RELAY_OWN_PAYMENTS: &str = "relay-own-payments";

#[async_trait]
pub trait AccountTimeZone: Send + Sync {
    async fn of(&self, db: &Db, account_id: &str) -> Result<String, Error>;
}

#[async_trait]
pub trait BusinessHoursOf: Send + Sync {
    async fn of(&self, db: &Db, account_id: &str, sub_account_id: &str, now: i64) -> Result<Value, Error>;
    async fn in_words(&self, db: &Db, account_id: &str, sub_account_id: &str, now: i64) -> Result<Option<String>, Error>;
}

pub async fn read_own_payments(migrator: &Db) -> Result<Option<String>, Error> {
    let found = migrator
        .query_opt(
            "SELECT data->>'providerAccountId' AS id FROM platform_objects WHERE kind = $1 AND sub_account_id IS NULL AND deleted_at IS NULL AND account_id = tenancy.install_account_id() ORDER BY id DESC LIMIT 1",
            &[Param::Text(RELAY_OWN_PAYMENTS.into())],
        )
        .await?;
    Ok(found.and_then(|row| row.str("id")))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnPaymentsAsk {
    pub account_id: String,
    pub label: Option<String>,
    pub country: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnPaymentsOpened {
    pub provider_account_id: String,
    pub onboarding_url: String,
}

#[async_trait]
pub trait OwnPaymentsOpen: Send + Sync {
    async fn open(&self, ask: &OwnPaymentsAsk) -> Result<OwnPaymentsOpened, Error>;
}

pub fn put_own_payments_open(seams: &Seams, open: Arc<dyn OwnPaymentsOpen>) {
    seams.put::<dyn OwnPaymentsOpen>(open);
}

pub fn own_payments_open(seams: &Seams) -> Option<Arc<dyn OwnPaymentsOpen>> {
    seams.find::<dyn OwnPaymentsOpen>()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MailAttachment {
    pub file_name: String,
    pub content_type: String,
    pub content_base64: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutgoingEmail {
    pub from: String,
    pub to: Vec<String>,
    pub subject: String,
    pub text: String,
    pub html: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headers: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachments: Option<Vec<MailAttachment>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailSent {
    pub unconfirmed: Vec<String>,
}

#[async_trait]
pub trait PlatformMail: Send + Sync {
    async fn send(&self, mail: &OutgoingEmail) -> Result<MailSent, Error>;
}

pub fn put_platform_mail(seams: &Seams, mail: Arc<dyn PlatformMail>) {
    seams.put::<dyn PlatformMail>(mail);
}

pub fn platform_mail(seams: &Seams) -> Option<Arc<dyn PlatformMail>> {
    seams.find::<dyn PlatformMail>()
}

pub fn require_platform_mail(seams: &Seams) -> Result<Arc<dyn PlatformMail>, Error> {
    platform_mail(seams).ok_or_else(|| Error::other("No platform mail is registered: the email crate provides it"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OwnProviderKind {
    Email,
    Phone,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnCarrierLine {
    pub number: String,
    pub abilities: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub messaging_profile_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_connection_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnProviderEvents {
    pub provider: String,
    pub account: String,
    pub secret: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Goes {
    Here,
    Nowhere,
    To(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CarrierNumber {
    pub number: String,
    pub calls: Option<Goes>,
    pub texts: Option<Goes>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub moves: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnProviderChecked {
    pub numbers: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub held: Vec<CarrierNumber>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<Vec<OwnCarrierLine>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub events: Option<OwnProviderEvents>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
}

pub type OwnProviderVerdict = Done<OwnProviderChecked, Refused>;

pub fn own_provider_silent(name: &str) -> Error {
    ToolError::new(ErrorCode::Internal, format!("{name} did not answer just now. Try again in a few minutes.")).into()
}

pub fn says_nothing_of_keys(status: u16) -> bool {
    matches!(status, 408 | 429) || status >= 500
}

#[async_trait]
pub trait OwnProviderService: Send + Sync {
    async fn verify(&self, kind: OwnProviderKind, provider: &str, keys: &BTreeMap<String, String>, sub_account_id: Option<&str>) -> Result<OwnProviderVerdict, Error>;
    async fn point_here(&self, _provider: &str, _keys: &BTreeMap<String, String>, _numbers: &[String]) -> Result<(), Error> {
        Ok(())
    }
    async fn forget(&self, _provider: &str, _sub_account_id: Option<&str>) -> Result<(), Error> {
        Ok(())
    }
}

#[async_trait]
pub trait OwnProviderCheck: Send + Sync {
    fn claims(&self, kind: OwnProviderKind, provider: &str) -> bool;
    async fn verify(&self, provider: &str, keys: &BTreeMap<String, String>, sub_account_id: Option<&str>) -> Result<OwnProviderVerdict, Error>;
    async fn point_here(&self, _keys: &BTreeMap<String, String>, _numbers: &[String]) -> Result<(), Error> {
        Ok(())
    }
    async fn forget(&self, _provider: &str, _sub_account_id: &str) -> Result<(), Error> {
        Ok(())
    }
}

pub fn add_own_provider_check(seams: &Seams, check: Arc<dyn OwnProviderCheck>) {
    seams.add::<dyn OwnProviderCheck>(check);
}

pub fn put_own_provider_service(seams: &Seams, service: Arc<dyn OwnProviderService>) {
    seams.put::<dyn OwnProviderService>(service);
}

pub fn own_provider_service(seams: &Seams) -> Arc<dyn OwnProviderService> {
    seams.find::<dyn OwnProviderService>().unwrap_or_else(|| Arc::new(OwnProviders { seams: seams.clone() }))
}

const NO_SIP: &str = "this install has no SIP service set up for carriers to send calls to.";

struct OwnProviders {
    seams: Seams,
}

impl OwnProviders {
    fn claimed(&self, kind: OwnProviderKind, provider: &str) -> Option<Arc<dyn OwnProviderCheck>> {
        self.seams.all::<dyn OwnProviderCheck>().into_iter().find(|check| check.claims(kind, provider))
    }
}

#[async_trait]
impl OwnProviderService for OwnProviders {
    async fn verify(&self, kind: OwnProviderKind, provider: &str, keys: &BTreeMap<String, String>, sub_account_id: Option<&str>) -> Result<OwnProviderVerdict, Error> {
        if kind == OwnProviderKind::Phone && provider == "sip" {
            return match (self.claimed(kind, provider), sub_account_id) {
                (Some(check), Some(sub)) => check.verify(provider, keys, Some(sub)).await,
                _ => Ok(Done::refused(NO_SIP)),
            };
        }
        match self.claimed(kind, provider) {
            Some(check) => check.verify(provider, keys, sub_account_id).await,
            None => Ok(Done::Ok(OwnProviderChecked::default())),
        }
    }

    async fn point_here(&self, provider: &str, keys: &BTreeMap<String, String>, numbers: &[String]) -> Result<(), Error> {
        match self.claimed(OwnProviderKind::Phone, provider) {
            Some(check) => check.point_here(keys, numbers).await,
            None => Ok(()),
        }
    }

    async fn forget(&self, provider: &str, sub_account_id: Option<&str>) -> Result<(), Error> {
        if provider != "sip" {
            return Ok(());
        }
        match (self.claimed(OwnProviderKind::Phone, provider), sub_account_id) {
            (Some(check), Some(sub)) => check.forget(provider, sub).await,
            _ => Ok(()),
        }
    }
}

pub trait PublicScript: Send + Sync {
    fn path(&self) -> &str;
    fn token_kind(&self) -> &str;
    fn source(&self, api_origin: &str, id: &str) -> String;
}

#[async_trait]
pub trait ScriptHost: Send + Sync {
    async fn serve(&self, script: &dyn PublicScript, file: &str) -> Response;
}

pub fn put_script_host(seams: &Seams, host: Arc<dyn ScriptHost>) {
    seams.put::<dyn ScriptHost>(host);
}

pub fn require_script_host(seams: &Seams) -> Result<Arc<dyn ScriptHost>, Error> {
    seams.find::<dyn ScriptHost>().ok_or_else(|| Error::other("No script host is registered: the platform crate provides it"))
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

    use super::{MailSent, OutgoingEmail, OwnProviderKind, OwnProviderService, OwnProviderVerdict, OwnProviders, PlatformMail, Seams};
    use crate::networks::bridge::call;

    async fn ask<R: DeserializeOwned>(bridge: &dyn HarnessBridge, path: &str, args: Vec<Value>) -> Result<R, Error> {
        let answer = call(bridge, path, args).await.map_err(|thrown| Error::other(thrown.message))?;
        serde_json::from_value(answer).map_err(|e| Error::other(format!("{path}: the harness answered in another shape: {e}")))
    }

    pub struct BridgedPlatformMail {
        bridge: Arc<dyn HarnessBridge>,
    }

    impl BridgedPlatformMail {
        pub fn new(bridge: Arc<dyn HarnessBridge>) -> Self {
            Self { bridge }
        }
    }

    #[async_trait]
    impl PlatformMail for BridgedPlatformMail {
        async fn send(&self, mail: &OutgoingEmail) -> Result<MailSent, Error> {
            let answer: Value = ask(self.bridge.as_ref(), "fakes/platformMail/send", vec![json!(mail)]).await?;
            Ok(serde_json::from_value(answer).unwrap_or_default())
        }
    }

    pub struct BridgedOwnProviders {
        bridge: Arc<dyn HarnessBridge>,
        real: OwnProviders,
    }

    impl BridgedOwnProviders {
        pub fn new(bridge: Arc<dyn HarnessBridge>, seams: &Seams) -> Self {
            Self { bridge, real: OwnProviders { seams: seams.clone() } }
        }
    }

    #[async_trait]
    impl OwnProviderService for BridgedOwnProviders {
        async fn verify(&self, kind: OwnProviderKind, provider: &str, keys: &BTreeMap<String, String>, sub_account_id: Option<&str>) -> Result<OwnProviderVerdict, Error> {
            if provider == "twilio" && self.real.claimed(kind, provider).is_some() {
                return self.real.verify(kind, provider, keys, sub_account_id).await;
            }
            ask(self.bridge.as_ref(), "fakes/ownProviders/verify", vec![json!(kind), json!(provider), json!(keys), json!(sub_account_id)]).await
        }
        async fn point_here(&self, provider: &str, keys: &BTreeMap<String, String>, numbers: &[String]) -> Result<(), Error> {
            if self.real.claimed(OwnProviderKind::Phone, provider).is_some() {
                return self.real.point_here(provider, keys, numbers).await;
            }
            ask::<Value>(self.bridge.as_ref(), "fakes/ownProviders/pointHere", vec![json!(provider), json!(keys), json!(numbers)]).await.map(|_| ())
        }
        async fn forget(&self, provider: &str, sub_account_id: Option<&str>) -> Result<(), Error> {
            ask::<Value>(self.bridge.as_ref(), "fakes/ownProviders/forget", vec![json!(provider), json!(sub_account_id)]).await.map(|_| ())
        }
    }
}
