// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base_core::clock::SharedClock;
use madops_base_core::db::{Database, Row};
use madops_base_core::error::Error;
use madops_base_core::params;

use super::apps::{AppClientSecrets, ZitadelAppClients, zitadel_app_clients};
use super::chains::{RefreshChains, refresh_chains};
use super::client::{ZitadelClient, ZitadelOptions, zitadel_client};
use super::instances::{ZitadelInstances, zitadel_instances};
use super::keys::{ZitadelKeys, zitadel_keys};
use super::lock::SignInLock;
use super::mcp_clients::{McpClients, McpClientsOptions, OutsideRead, mcp_clients};
use super::passthrough::{AppAudit, PassThroughOptions, ReuseLine, SignInPassThrough, SignInPlaces, sign_in_pass_through};
use super::passwords::{
    HostPlace, HostPlaces, PortalClients, SocialSetup, ZitadelMemberPasswords, ZitadelPasswordOptions, ZitadelPasswords, zitadel_member_passwords, zitadel_passwords,
};
use crate::hosts::HostKind;

pub struct ZitadelSignInOptions {
    pub zitadel: ZitadelOptions,
    pub database: Database,
    pub outside: Option<Arc<dyn OutsideRead>>,
    pub floor_ms: Option<i64>,
    pub seal_key: Option<Vec<u8>>,
    pub app_secrets: Option<Arc<dyn AppClientSecrets>>,
    pub social: Option<SocialSetup>,
    pub on_audit: Option<Arc<dyn Fn(AppAudit) + Send + Sync>>,
    pub on_reuse: Option<Arc<dyn Fn(ReuseLine) + Send + Sync>>,
    pub clock: SharedClock,
}

pub struct ZitadelSignInService {
    pub client: Arc<ZitadelClient>,
    pub keys: Arc<ZitadelKeys>,
    pub hosts: Arc<ZitadelInstances>,
    pub passwords: Arc<ZitadelPasswords>,
    pub members: Arc<ZitadelMemberPasswords>,
    pub apps: Option<Arc<ZitadelAppClients>>,
    pub mcp: Option<Arc<McpClients>>,
    pub pass_through: Arc<SignInPassThrough>,
}

struct Brands {
    database: Database,
}

impl Brands {
    async fn query(&self, sql: &str, params: &[madops_base_core::db::Param]) -> Result<Vec<Row>, Error> {
        let db = Database::borrow(&self.database.migrator).await?;
        Ok(db.query(sql, params).await?)
    }

    async fn brand_of(&self, host: &str) -> Result<Option<Row>, Error> {
        Ok(self.query("SELECT account_id, kind FROM identity.host_brand($1)", params![host]).await?.into_iter().next())
    }
}

#[async_trait]
impl HostPlaces for Brands {
    async fn place(&self, host: &str) -> Result<Option<HostPlace>, Error> {
        Ok(self.brand_of(host).await?.map(|row| HostPlace {
            account_id: row.string("account_id"),
            kind: if row.str("kind").as_deref() == Some("portal") { HostKind::Portal } else { HostKind::App },
        }))
    }
}

#[async_trait]
impl SignInPlaces for Brands {
    async fn active_host(&self, host: &str) -> Result<bool, Error> {
        Ok(self.brand_of(host).await?.is_some())
    }

    async fn first_party(&self, host: &str, client_id: &str) -> Option<Result<bool, Error>> {
        Some(self.query("SELECT 1 FROM identity.host_client($1, $2)", params![host, client_id]).await.map(|rows| !rows.is_empty()))
    }

    fn checks_first_party(&self) -> bool {
        true
    }
}

#[async_trait]
impl PortalClients for Brands {
    async fn portal_client(&self, account_id: &str, brand_id: &str, client_id: &str) -> Result<bool, Error> {
        let rows = self
            .query(
                "SELECT EXISTS (
           SELECT 1 FROM identity.clients c JOIN identity.hosts h ON h.account_id = c.account_id AND h.brand_id = c.brand_id AND h.host = c.host
            WHERE c.account_id = $1::uuid AND c.brand_id = $2::uuid AND c.client_id = $3 AND c.surface = 'portal' AND h.kind = 'portal' AND h.removed_at IS NULL) AS ok",
                params![account_id, brand_id, client_id],
            )
            .await?;
        Ok(rows.first().and_then(|r| r.bool("ok")) == Some(true))
    }
}

pub fn zitadel_sign_in(options: ZitadelSignInOptions) -> Result<ZitadelSignInService, Error> {
    let client = Arc::new(zitadel_client(&options.zitadel)?);
    let brands = Arc::new(Brands { database: options.database.clone() });
    let hosts = Arc::new(zitadel_instances(client.clone(), SignInLock::on(options.database.clone())));
    let passwords = Arc::new(zitadel_passwords(ZitadelPasswordOptions {
        zitadel: client.clone(),
        instances: hosts.clone(),
        places: brands.clone(),
        outside: options.outside.clone(),
        floor_ms: options.floor_ms,
        clock: options.clock.clone(),
        seal_key: options.seal_key.clone(),
        social: options.social.clone(),
        lock: SignInLock::on(options.database.clone()),
    }));
    let members = Arc::new(zitadel_member_passwords(client.clone(), hosts.clone(), brands.clone(), options.floor_ms, options.clock.clone()));
    let apps = options.app_secrets.clone().map(|secrets| Arc::new(zitadel_app_clients(client.clone(), hosts.clone(), options.database.clone(), secrets)));
    let mcp = options.seal_key.clone().map(|seal_key| {
        Arc::new(mcp_clients(McpClientsOptions { database: options.database.clone(), instances: hosts.clone(), outside: options.outside.clone(), seal_key, clock: options.clock.clone() }))
    });
    let pass_through = Arc::new(sign_in_pass_through(PassThroughOptions {
        url: options.zitadel.url.clone(),
        places: brands,
        apps: apps.clone(),
        on_audit: options.on_audit.clone(),
        chains: options.seal_key.as_ref().map(|key| Arc::new(refresh_chains(options.database.clone(), key, options.clock.clone())) as Arc<dyn RefreshChains>),
        on_reuse: options.on_reuse.clone(),
        mcp: mcp.clone(),
        fetch: None,
        timeout_ms: None,
    })?);
    let keys = Arc::new(zitadel_keys(&options.zitadel.url, None)?);
    Ok(ZitadelSignInService { client, keys, hosts, passwords, members, apps, mcp, pass_through })
}
