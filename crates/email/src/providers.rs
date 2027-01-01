// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use madops_base::Platform;
use madops_base::db::Database;
use madops_base::error::Error;
use madops_base::kit::{ProviderConnection, find_provider_connection};
use madops_base::seams::declared::brands::brands;
use madops_base::seams::declared::platform::{RelayProvider, relay_link};
use madops_base::seams::edge::{Dns, system_dns};
use madops_base::seams::mail_sync::MailFile;
use madops_base::shared::links::LinkHost;
use serde_json::{Value, json};

#[async_trait]
pub trait ValidationProvider: Send + Sync {
    async fn check(&self, addresses: &[String]) -> Result<Vec<Value>, Error>;
}

#[async_trait]
pub trait SendingProvider: Send + Sync {
    async fn name(&self) -> Result<String, Error>;
    async fn signing_secret(&self, reference: &str) -> Result<String, Error>;
    async fn from(&self) -> Result<Option<String>, Error>;
    async fn has_domain(&self) -> Result<bool, Error>;
    async fn domain(&self, domain: &str, account_id: &str, sub_account_id: Option<&str>) -> Result<Value, Error>;
}

#[async_trait]
pub trait RawStore: Send + Sync {
    async fn put(&self, key: &str, body: &str, content_type: Option<&str>) -> Result<(), Error>;
}

#[async_trait]
pub trait MailboxService: Send + Sync {
    async fn name(&self) -> Option<String>;
    async fn sign_in(&self, provider: &str, credentials: &Value, place: Option<&Value>) -> Result<Value, Error>;
    async fn sign_in_link(&self, provider: &str, place: &Value, origin: Option<&str>) -> Option<Result<Value, Error>>;
    async fn release(&self, reference: &str) -> Option<Result<(), Error>>;
    async fn send_only(&self, reference: &str) -> Option<bool>;
    async fn signing_secret(&self, reference: &str) -> Option<Result<String, Error>>;
    async fn changes(&self, reference: &str, cursor: Option<&str>) -> Option<Result<Value, Error>>;
    async fn files(&self, reference: &str, at: &str) -> Result<Option<Vec<MailFile>>, Error>;
    async fn sync_again(&self, reference: &str) -> Option<Result<(), Error>>;
    async fn reconcile(&self) -> Option<Result<(), Error>>;
    async fn backlog(&self, reference: &str) -> Option<f64>;
    async fn offers(&self, method: &str) -> bool;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmailZones {
    pub zone: String,
    pub neutral_domain: String,
    pub neutral_reply_domain: String,
    pub spf_include: String,
    pub link_origin: String,
    pub inbound_host: Option<String>,
}

pub fn default_zones() -> EmailZones {
    EmailZones {
        zone: "mail.example.net".into(),
        neutral_domain: "send.mail.example.net".into(),
        neutral_reply_domain: "reply.mail.example.net".into(),
        spf_include: "spf.mail.example.net".into(),
        link_origin: "https://links.mail.example.net".into(),
        inbound_host: None,
    }
}

pub fn zones_from_env(platform: &Platform) -> Option<EmailZones> {
    let set = |name: &str| platform.env(name).map(|v| madops_base::shared::js::trim(v).to_owned()).filter(|v| !v.is_empty());
    let zone = set("MADOS_EMAIL_ZONE")?.to_lowercase();
    let zone = zone.strip_suffix('.').unwrap_or(&zone).to_owned();
    let region = set("MADOS_SES_REGION");
    let receiving = set("MADOS_SES_RECEIVING").as_deref() != Some("off");
    let inbound_host = set("MADOS_EMAIL_INBOUND_HOST").or_else(|| region.filter(|_| receiving).map(|region| format!("inbound-smtp.{region}.amazonaws.com")));
    Some(EmailZones {
        neutral_domain: format!("send.{zone}"),
        neutral_reply_domain: format!("reply.{zone}"),
        spf_include: format!("spf.{zone}"),
        link_origin: format!("https://links.{zone}"),
        inbound_host,
        zone,
    })
}

pub const GMAIL_SEND_NETWORK: &str = "mail.gmail-send";

pub struct Email {
    platform: OnceLock<Platform>,
    link_key: OnceLock<String>,
    validation: OnceLock<Option<Arc<dyn ValidationProvider>>>,
    sending: OnceLock<Option<Arc<dyn SendingProvider>>>,
    mailboxes: OnceLock<Option<Arc<dyn MailboxService>>>,
    raw_store: OnceLock<Option<Arc<dyn RawStore>>>,
    own_zones: OnceLock<Option<EmailZones>>,
    #[cfg(feature = "harness")]
    pub harness: OnceLock<Option<crate::harness::Bridged>>,
}

static EMAIL: OnceLock<Email> = OnceLock::new();

pub fn email() -> &'static Email {
    EMAIL.get_or_init(Email::new)
}

impl Email {
    fn new() -> Self {
        Self {
            platform: OnceLock::new(),
            link_key: OnceLock::new(),
            validation: OnceLock::new(),
            sending: OnceLock::new(),
            mailboxes: OnceLock::new(),
            raw_store: OnceLock::new(),
            own_zones: OnceLock::new(),
            #[cfg(feature = "harness")]
            harness: OnceLock::new(),
        }
    }

    pub fn set_platform(&self, platform: &Platform) {
        let _ = self.platform.set(platform.clone());
    }

    pub fn set_link_key(&self, key: String) {
        let _ = self.link_key.set(key);
    }

    pub fn set_validation(&self, validation: Option<Arc<dyn ValidationProvider>>) {
        let _ = self.validation.set(validation);
    }

    pub fn set_sending(&self, sending: Option<Arc<dyn SendingProvider>>) {
        let _ = self.sending.set(sending);
    }

    pub fn set_mailboxes(&self, mailboxes: Option<Arc<dyn MailboxService>>) {
        let _ = self.mailboxes.set(mailboxes);
    }

    pub fn set_raw_store(&self, store: Option<Arc<dyn RawStore>>) {
        let _ = self.raw_store.set(store);
    }

    pub fn set_own_zones(&self, zones: Option<EmailZones>) {
        let _ = self.own_zones.set(zones);
    }

    pub fn platform(&self) -> Result<&Platform, Error> {
        self.platform.get().ok_or_else(|| Error::other("The email module is not set up in this server."))
    }

    pub fn link_key(&self) -> &str {
        self.link_key.get().map_or("", String::as_str)
    }

    pub fn dns(&self) -> Result<Arc<dyn Dns>, Error> {
        system_dns(&self.platform()?.seams)
    }

    pub async fn confirm_domain(&self, domain: &str, account_id: &str, sub_account_id: Option<&str>) -> Result<Value, Error> {
        match self.sending() {
            Some(sending) if sending.has_domain().await? => sending.domain(domain, account_id, sub_account_id).await,
            _ => Ok(json!({ "ready": true })),
        }
    }

    pub fn validation(&self) -> Option<Arc<dyn ValidationProvider>> {
        self.validation.get().cloned().flatten()
    }

    pub fn sending(&self) -> Option<Arc<dyn SendingProvider>> {
        self.sending.get().cloned().flatten()
    }

    pub fn mailboxes(&self) -> Option<Arc<dyn MailboxService>> {
        self.mailboxes.get().cloned().flatten()
    }

    pub fn raw_store(&self) -> Option<Arc<dyn RawStore>> {
        self.raw_store.get().cloned().flatten()
    }

    pub fn zones(&self) -> EmailZones {
        let mut zones = default_zones();
        let own = self.own_zones.get().cloned().flatten();
        if let Some(own) = &own {
            zones = own.clone();
        }
        let Some(platform) = self.platform.get() else { return zones };
        let Some(link) = relay_link(&platform.seams) else { return zones };
        if !link.uses(RelayProvider::Email) {
            return zones;
        }
        let Some(mail) = link.standing_now().and_then(|s| s.email.flatten()) else { return zones };
        zones.zone = mail.dkim_zone;
        zones.neutral_domain = mail.neutral_domain;
        zones.spf_include = mail.spf_include;
        zones
    }

    pub async fn neutral_from(&self) -> Result<String, Error> {
        if let Some(sending) = self.sending() {
            if let Some(from) = sending.from().await? {
                return Ok(from);
            }
        }
        Ok(format!("no-reply@{}", self.zones().neutral_domain))
    }

    pub fn link_host(&self) -> Option<Arc<dyn LinkHost>> {
        let platform = self.platform.get()?;
        brands(&platform.seams).map(|b| b.link_host(true))
    }

    pub async fn find_connection(&self, provider: &str, reference: &str) -> Result<Option<ProviderConnection>, Error> {
        let platform = self.platform()?;
        let db = Database::borrow(&platform.database.app).await?;
        let found = find_provider_connection(&db, provider, reference).await?;
        let Some(found) = found else { return Ok(None) };
        let own = match self.sending() {
            Some(sending) if sending.name().await? == provider => Some(sending.signing_secret(reference).await?),
            _ => match self.mailboxes() {
                Some(mailboxes) if mailboxes.name().await.as_deref() == Some(provider) => mailboxes.signing_secret(reference).await.transpose()?,
                _ => None,
            },
        };
        Ok(Some(match own {
            Some(secret) => ProviderConnection { secrets: vec![secret], ..found },
            None => found,
        }))
    }
}

pub fn unreachable_domain(domain: &str) -> Value {
    json!({ "ready": false, "reason": format!("Our sending provider could not be reached to set {domain} up: run the check again shortly."), "unreachable": true })
}
