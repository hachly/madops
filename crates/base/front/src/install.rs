// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base_core::db::{Database, Param};
use madops_base_core::error::Error;
use madops_base_identity::hosts::HostKind;
use madops_base_identity::zitadel::{SignInHosts, ZitadelSignInService};
use madops_base_identity::{BrandHost, provision_brand_host};

use crate::compose::Composed;
use crate::hosts::BrandHostsSeam;

pub struct Install {
    pub account_id: String,
    pub brand_id: String,
}

pub async fn provision_host(composed: &Composed, account_id: &str, brand_id: &str, host: &str) -> Result<(), Error> {
    let clients = match composed.platform.seams.find::<ZitadelSignInService>() {
        Some(sign_in) => sign_in.hosts.add(account_id, host, HostKind::App).await?,
        None => Vec::new(),
    };
    let db = Database::borrow(&composed.platform.database.migrator).await?;
    provision_brand_host(
        &db,
        &BrandHost { account_id: account_id.to_owned(), brand_id: brand_id.to_owned(), host: host.to_owned(), kind: HostKind::App, sub_account_id: None, clients: Some(clients) },
    )
    .await
}

pub async fn wake_hosts(composed: &Composed) -> Result<(), Error> {
    match composed.platform.seams.find::<dyn BrandHostsSeam>() {
        Some(hosts) => hosts.wake().await,
        None => Ok(()),
    }
}

async fn query(database: &Database, sql: &str, params: &[Param]) -> Result<Vec<madops_base_core::db::Row>, Error> {
    let db = Database::borrow(&database.migrator).await?;
    Ok(db.query(sql, params).await?)
}

pub async fn ensure_install(composed: &Composed, app_host: &str) -> Result<Install, Error> {
    let database = &composed.platform.database;
    let found = query(database, "SELECT a.id, (SELECT b.id FROM brands b WHERE b.account_id = a.id AND b.is_default) AS brand_id FROM accounts a WHERE a.kind = 'install'", &[]).await?;
    let (id, mut brand_id) = match found.first() {
        Some(row) => (row.string("id"), row.str("brand_id")),
        None => {
            let made = query(database, "INSERT INTO accounts (id, name, kind) VALUES (gen_random_uuid(), 'madOps', 'install') ON CONFLICT DO NOTHING RETURNING id", &[]).await?;
            let id = match made.first().and_then(|r| r.str("id")) {
                Some(id) => Some(id),
                None => query(database, "SELECT id FROM accounts WHERE kind = 'install'", &[]).await?.first().and_then(|r| r.str("id")),
            };
            let Some(id) = id else { return Err(Error::other("the install Account could not be made")) };
            (id, None)
        }
    };
    if brand_id.is_none() {
        let brand = query(database, "INSERT INTO brands (account_id, id, name, is_default) VALUES ($1, gen_random_uuid(), 'madOps', true) RETURNING id", &[Param::Text(id.clone())]).await?;
        brand_id = brand.first().and_then(|r| r.str("id"));
    }
    let Some(brand_id) = brand_id else { return Err(Error::other("the install Account's Brand could not be made")) };
    let served = query(database, "SELECT 1 FROM identity.hosts WHERE host = $1 AND removed_at IS NULL", &[Param::Text(app_host.to_owned())]).await?;
    if served.is_empty() {
        provision_host(composed, &id, &brand_id, app_host).await?;
    }
    Ok(Install { account_id: id, brand_id })
}
