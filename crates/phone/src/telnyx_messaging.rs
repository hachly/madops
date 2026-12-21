// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::Platform;
use madops_base::db::{Param, TxOptions};
use madops_base::error::Error;
use madops_base::ids::is_uuid;
use madops_base::secrets::secrets;
use madops_base::seams::declared::platform::{RelayProvider, relay_link};
use madops_base::seams::engine::{
    SEND_LAYER_ROUTE, LookupOptions, LookupResult, RelaySendOptions, SendOptions, SendProvider, SendRequest, SendResult, StageMedia, ThroughOptions, ThroughPart, relay_send_provider, send_layer_inner, send_through,
};
use madops_base::seams::relay::relay_connector_of;
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use serde_json::Value;

use crate::telnyx::Telnyx;

pub const TELNYX_SEND_TIMEOUT_MS: i64 = 15_000;

const SENDER: &str = "SELECT m.account_id, m.sub_account_id, a.address AS number,
              p.data->>'provider' AS provider, n.data->>'messagingProfileId' AS profile,
              n.data->'abilities' AS abilities, p.data->>'secretId' AS secret_id, m.provider_id AS message_provider_id,
              (m.status IN ('queued','scheduled') AND p.deleted_at IS NULL AND p.data->>'status' = 'healthy'
               AND n.deleted_at IS NULL AND n.data->>'status' = 'active') AS active
         FROM messages m JOIN channel_accounts a ON (a.account_id,a.sub_account_id,a.id)=(m.account_id,m.sub_account_id,m.channel_account_id)
         LEFT JOIN phone.objects n ON (n.account_id,n.sub_account_id,n.key)=(a.account_id,a.sub_account_id,a.address)
           AND n.id = a.id AND n.kind = 'number' AND n.data->>'source' = 'own-provider'
         LEFT JOIN platform_objects p ON (p.account_id,p.sub_account_id)=(m.account_id,m.sub_account_id)
           AND p.id::text = n.data->>'ownProviderId' AND p.kind = 'own-provider' AND p.data->>'kind' = 'phone'
        WHERE m.id = $1 AND m.direction = 'outbound' AND m.channel IN ('sms','mms') AND a.own_account
        ORDER BY n.deleted_at NULLS FIRST, n.version DESC LIMIT 1";

const OWN_NUMBER: &str = "SELECT 1 FROM phone.objects n JOIN platform_objects p ON (p.account_id,p.sub_account_id)=(n.account_id,n.sub_account_id)
               AND p.id::text=n.data->>'ownProviderId' AND p.kind='own-provider' AND p.data->>'provider'='telnyx'
             WHERE n.sub_account_id=$1 AND n.kind='number' AND n.key=$2 AND n.deleted_at IS NULL LIMIT 1";

const CURRENT: &str = "SELECT 1 FROM platform_objects p JOIN phone.objects n ON n.account_id=p.account_id AND n.sub_account_id=p.sub_account_id
              AND n.data->>'ownProviderId'=p.id::text
              WHERE p.kind='own-provider' AND p.data->>'provider'='telnyx' AND p.data->>'secretId'=$1 AND p.data->>'status'='healthy'
                AND p.deleted_at IS NULL AND n.kind='number' AND n.key=$2 AND n.deleted_at IS NULL AND n.data->>'status'='active'
                AND n.data->>'messagingProfileId'=$3 AND p.account_id=$4 AND p.sub_account_id=$5";

struct Sender {
    account_id: String,
    sub_account_id: String,
    number: Option<String>,
    provider: Option<String>,
    profile: Option<String>,
    abilities: Option<Vec<String>>,
    active: bool,
    secret_id: Option<String>,
    message_provider_id: Option<String>,
}

struct TextRoute {
    platform: Platform,
    telnyx: Telnyx,
    channel: String,
    relayed: std::sync::OnceLock<Arc<dyn SendProvider>>,
}

impl TextRoute {
    async fn sender(&self, reference: &str) -> Result<Option<Sender>, Error> {
        if !is_uuid(reference) {
            return Ok(None);
        }
        let reference = reference.to_owned();
        let rows = self.platform.database.system(move |db| async move { db.query(SENDER, &[Param::Text(reference)]).await.map_err(Error::from) }).await?;
        Ok(rows.first().map(|row| Sender {
            account_id: row.string("account_id"),
            sub_account_id: row.string("sub_account_id"),
            number: row.str("number"),
            provider: row.str("provider"),
            profile: row.str("profile"),
            abilities: row.value("abilities").as_array().map(|a| a.iter().filter_map(|i| i.as_str().map(str::to_owned)).collect()),
            active: row.bool("active").unwrap_or(false),
            secret_id: row.str("secret_id"),
            message_provider_id: row.str("message_provider_id"),
        }))
    }

    fn shared(&self) -> Option<Arc<dyn SendProvider>> {
        let relayed = relay_link(&self.platform.seams).is_some_and(|link| link.uses(RelayProvider::Phone));
        if relayed {
            if let Some(provider) = self.relayed.get() {
                return Some(provider.clone());
            }
            let connector = relay_connector_of(&self.platform.seams).ok()?;
            let stage = if self.channel == "mms" { self.platform.seams.find::<StageMedia>().as_deref().cloned() } else { None };
            let options = RelaySendOptions { stage, ..RelaySendOptions::default() };
            return Some(self.relayed.get_or_init(|| relay_send_provider(&connector, &self.channel, None, options)).clone());
        }
        send_layer_inner(&self.platform.seams, &self.channel, SEND_LAYER_ROUTE)
    }
}

#[async_trait]
impl SendProvider for TextRoute {
    async fn send(&self, request: &SendRequest, options: &SendOptions) -> Result<SendResult, Error> {
        let refused = |reason: &str| Ok(SendResult::Refused { reason: reason.to_owned(), code: None });
        let row = self.sender(&request.reference).await?;
        let found = row.is_some();
        let Some(row) = row.filter(|r| r.provider.as_deref() != Some("twilio")) else {
            let from = request.from.clone().filter(|f| !f.is_empty());
            let sub = request.sub_account_id.clone().filter(|s| is_uuid(s));
            if let (false, Some(from), Some(sub)) = (found, from, sub) {
                let own = self.platform.database.system(move |db| async move { db.query(OWN_NUMBER, &[Param::Text(sub), Param::Text(from)]).await.map_err(Error::from) }).await?;
                if !own.is_empty() {
                    return refused("The Telnyx sender does not match a queued message here.");
                }
            }
            return match self.shared() {
                Some(shared) => shared.send(request, options).await,
                None => Ok(SendResult::Unavailable { retry_after_seconds: None, reason: Some("No carrier is configured for this sender.".to_owned()) }),
            };
        };
        let ability = if request.media.as_ref().is_some_and(|m| !m.is_empty()) { "mms" } else { "sms" };
        let fits = row.provider.as_deref() == Some("telnyx")
            && row.active
            && row.secret_id.as_deref().is_some_and(|s| !s.is_empty())
            && row.profile.as_deref().is_some_and(|p| !p.is_empty())
            && Some(&row.sub_account_id) == request.sub_account_id.as_ref()
            && row.number == request.from
            && row.abilities.as_ref().is_some_and(|a| a.iter().any(|x| x == ability));
        if !fits {
            return refused("Not sent: check the own carrier connection, number and messaging profile.");
        }
        let secret_id = row.secret_id.clone().unwrap_or_default();
        let profile = row.profile.clone().unwrap_or_default();
        let number = row.number.clone().unwrap_or_default();
        let tenant = TenantContext::new(row.account_id.clone(), Some(row.sub_account_id.clone()), Principal::new(PrincipalKind::System, "dispatcher"), 1);
        let (account_id, sub_account_id, profile_for) = (row.account_id.clone(), row.sub_account_id.clone(), profile.clone());
        let sealed = self
            .platform
            .database
            .with_tenant(&tenant, &TxOptions::default(), move |db| async move {
                let current = db
                    .query(CURRENT, &[Param::Text(secret_id.clone()), Param::Text(number), Param::Text(profile_for), Param::Text(account_id), Param::Text(sub_account_id)])
                    .await?;
                if current.is_empty() { Ok(None) } else { secrets::get(&db, &secret_id, "platform.own-provider-keys").await }
            })
            .await?;
        let key = sealed.and_then(|s| serde_json::from_str::<Value>(&s).ok()).and_then(|v| v.get("apiKey").and_then(Value::as_str).map(str::to_owned));
        match key.filter(|k| !k.is_empty()) {
            Some(key) => self.telnyx.send_text(request, options, &key, &profile).await,
            None => refused("Reconnect the Telnyx account for this number."),
        }
    }

    async fn lookup(&self, reference: &str, options: Option<&LookupOptions>) -> Result<LookupResult, Error> {
        let row = self.sender(reference).await?;
        match row.filter(|r| r.provider.as_deref() != Some("twilio")) {
            None => match self.shared() {
                Some(shared) => shared.lookup(reference, options).await,
                None => Ok(LookupResult::Null),
            },
            Some(row) => Ok(match row.message_provider_id.filter(|id| !id.is_empty()) {
                Some(id) => LookupResult::ProviderId(id),
                None => LookupResult::Unknown,
            }),
        }
    }
}

pub fn text_route(platform: &Platform, channel: &str) -> Arc<dyn SendProvider> {
    let route = Arc::new(TextRoute { platform: platform.clone(), telnyx: Telnyx { platform: platform.clone() }, channel: channel.to_owned(), relayed: std::sync::OnceLock::new() });
    let later = route.clone();
    let shared: Arc<dyn Fn() -> Option<Arc<dyn SendProvider>> + Send + Sync> = Arc::new(move || later.shared());
    send_through(vec![ThroughPart::Later(shared)], ThroughOptions { provider: route, timeout_ms: Some(TELNYX_SEND_TIMEOUT_MS), retry_without_receipt: None })
}
