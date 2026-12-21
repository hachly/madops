// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base_core::db::Db;
use madops_base_core::error::Error;
use madops_base_core::ids::is_uuid;
use madops_base_core::json::stringify;
use madops_base_core::params;
use regex::Regex;
use serde_json::json;

static HOST: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("^[a-z0-9]([a-z0-9-]*[a-z0-9])?(\\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)*(:[0-9]{1,5})?$").expect("host pattern"));

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostKind {
    App,
    Portal,
}

impl HostKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::Portal => "portal",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientSurface {
    Web,
    Cli,
    Portal,
}

impl ClientSurface {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Web => "web",
            Self::Cli => "cli",
            Self::Portal => "portal",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostClient {
    pub surface: ClientSurface,
    pub client_id: String,
    pub audience: String,
}

pub type HostClients = Vec<HostClient>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrandHost {
    pub account_id: String,
    pub brand_id: String,
    pub host: String,
    pub kind: HostKind,
    pub sub_account_id: Option<String>,
    pub clients: Option<HostClients>,
}

pub async fn provision_brand_host(migrator: &Db, brand_host: &BrandHost) -> Result<(), Error> {
    let BrandHost { account_id, brand_id, host, kind, .. } = brand_host;
    let sub_account_id = brand_host.sub_account_id.as_deref();
    if !is_uuid(account_id) || !is_uuid(brand_id) {
        return Err(Error::other("a Brand host names its Account and Brand by id"));
    }
    if sub_account_id.is_some_and(|sub| !is_uuid(sub) || *kind != HostKind::Portal) {
        return Err(Error::other("only a portal's own domain names its Sub-account, by id"));
    }
    if !HOST.is_match(host) {
        return Err(Error::other(format!("\"{host}\" is not a host name in lower case")));
    }
    let clients = brand_host.clients.as_deref().unwrap_or(&[]);
    for client in clients {
        if (client.surface == ClientSurface::Portal) != (*kind == HostKind::Portal) {
            return Err(Error::other(format!("a {} host has no {} client", kind.as_str(), client.surface.as_str())));
        }
    }
    let listed: Vec<_> = clients.iter().map(|c| json!({ "surface": c.surface.as_str(), "client_id": c.client_id, "audience": c.audience })).collect();
    let clients = stringify(&serde_json::Value::Array(listed));
    migrator
        .execute(
            "WITH taken AS (
       SELECT 1 FROM identity.hosts WHERE host = $3 AND removed_at IS NULL AND (account_id, brand_id) IS DISTINCT FROM ($1::uuid, $2::uuid)
     ), upsert AS (
       INSERT INTO identity.hosts (account_id, brand_id, host, kind, sub_account_id)
       SELECT $1::uuid, $2::uuid, $3, $4, $6::uuid WHERE NOT EXISTS (SELECT 1 FROM taken)
       ON CONFLICT (account_id, brand_id, host) DO UPDATE SET kind = EXCLUDED.kind, sub_account_id = EXCLUDED.sub_account_id, removed_at = NULL
       RETURNING host
     )
     INSERT INTO identity.clients (account_id, brand_id, host, surface, client_id, audience)
     SELECT $1::uuid, $2::uuid, u.host, c.surface, c.client_id, c.audience
     FROM upsert u, jsonb_to_recordset($5::jsonb) AS c(surface text, client_id text, audience text)
     ON CONFLICT (account_id, brand_id, host, surface) WHERE surface <> 'app' DO UPDATE SET client_id = EXCLUDED.client_id, audience = EXCLUDED.audience",
            params![account_id.as_str(), brand_id.as_str(), host.as_str(), kind.as_str(), clients, sub_account_id],
        )
        .await?;
    let row = migrator
        .query_opt(
            "SELECT EXISTS (SELECT 1 FROM identity.hosts WHERE account_id = $1::uuid AND brand_id = $2::uuid AND host = $3 AND removed_at IS NULL) AS ok",
            params![account_id.as_str(), brand_id.as_str(), host.as_str()],
        )
        .await?;
    if row.and_then(|r| r.bool("ok")) != Some(true) {
        return Err(Error::other(format!("{host} already answers for another Brand")));
    }
    Ok(())
}

pub async fn retire_brand_host(migrator: &Db, account_id: &str, brand_id: &str, host: &str) -> Result<bool, Error> {
    if !is_uuid(account_id) || !is_uuid(brand_id) {
        return Ok(false);
    }
    let rows = migrator
        .query(
            "WITH gone AS (DELETE FROM identity.clients WHERE account_id = $1::uuid AND brand_id = $2::uuid AND host = $3),
          assistants AS (DELETE FROM identity.mcp_clients WHERE account_id = $1::uuid AND host = $3)
     UPDATE identity.hosts SET removed_at = now()
     WHERE account_id = $1::uuid AND brand_id = $2::uuid AND host = $3 AND removed_at IS NULL RETURNING host",
            params![account_id, brand_id, host],
        )
        .await?;
    Ok(!rows.is_empty())
}

pub async fn app_hosts_of(migrator: &Db, account_id: &str) -> Result<Vec<String>, Error> {
    if !is_uuid(account_id) {
        return Ok(Vec::new());
    }
    let rows = migrator.query("SELECT host FROM identity.hosts WHERE account_id = $1 AND kind = 'app' AND removed_at IS NULL ORDER BY host", params![account_id]).await?;
    Ok(rows.iter().map(|r| r.string("host")).filter(|h| HOST.is_match(h)).collect())
}

pub async fn portal_hosts_of(migrator: &Db, account_id: &str, sub_account_id: &str) -> Result<Vec<String>, Error> {
    if !is_uuid(account_id) || !is_uuid(sub_account_id) {
        return Ok(Vec::new());
    }
    let rows = migrator
        .query(
            "SELECT host FROM identity.hosts WHERE account_id = $1 AND removed_at IS NULL AND (kind = 'app' OR (kind = 'portal' AND (sub_account_id IS NULL OR sub_account_id = $2))) ORDER BY host",
            params![account_id, sub_account_id],
        )
        .await?;
    Ok(rows.iter().map(|r| r.string("host")).filter(|h| HOST.is_match(h)).collect())
}
