// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base_core::db::{Database, Param, Row};
use madops_base_core::error::Error;
use madops_base_core::params;
use serde_json::{Value, json};

use super::client::{Fail, ZitadelClient, instance_host};
use super::instances::{Instances, STAFF_PROJECT};
use crate::crypto::{hex, random_bytes, sha256_hex};
use crate::provider::{AppClient, AppClientService};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostPlace {
    pub account_id: String,
    pub host: String,
}

#[async_trait]
pub trait AppClientSecrets: Send + Sync {
    async fn keep(&self, place: &HostPlace, secret: &str) -> Result<String, Error>;
    async fn read(&self, place: &HostPlace, secret_id: &str) -> Result<Option<String>, Error>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppClientLink {
    pub account_id: String,
    pub host: String,
    pub app_client_id: String,
    pub service_client_id: String,
    pub service_secret_id: String,
    pub secret_sha256: String,
    pub redirect_uris: Vec<String>,
}

fn name_of(client: &AppClient) -> String {
    madops_base_shared::js::slice(&format!("app {} {}", client.client_id, client.host), 0, Some(200))
}

fn app_id_of(host: &str, client_id: &str) -> String {
    format!("app{}", &sha256_hex(&format!("{host}\n{client_id}"))[..40])
}

fn link_of(row: &Row) -> Result<AppClientLink, Error> {
    Ok(AppClientLink {
        account_id: row.string("account_id"),
        host: row.string("host"),
        app_client_id: row.string("app_client_id"),
        service_client_id: row.string("service_client_id"),
        service_secret_id: row.string("service_secret_id"),
        secret_sha256: row.string("secret_sha256"),
        redirect_uris: row.get::<Vec<String>>("redirect_uris")?,
    })
}

fn oidc_of(client: &AppClient) -> Value {
    json!({
        "redirectUris": client.redirect_uris,
        "responseTypes": ["OIDC_RESPONSE_TYPE_CODE"],
        "grantTypes": ["OIDC_GRANT_TYPE_AUTHORIZATION_CODE", "OIDC_GRANT_TYPE_REFRESH_TOKEN"],
        "applicationType": "OIDC_APP_TYPE_WEB",
        "authMethodType": "OIDC_AUTH_METHOD_TYPE_BASIC",
        "accessTokenType": "OIDC_TOKEN_TYPE_JWT",
        "developmentMode": client.redirect_uris.iter().any(|uri| !uri.starts_with("https://")),
    })
}

fn non_empty(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).filter(|v| !v.is_empty()).map(str::to_owned)
}

pub struct ZitadelAppClients {
    zitadel: Arc<ZitadelClient>,
    instances: Arc<dyn Instances>,
    database: Database,
    secrets: Arc<dyn AppClientSecrets>,
}

pub fn zitadel_app_clients(zitadel: Arc<ZitadelClient>, instances: Arc<dyn Instances>, database: Database, secrets: Arc<dyn AppClientSecrets>) -> ZitadelAppClients {
    ZitadelAppClients { zitadel, instances, database, secrets }
}

impl ZitadelAppClients {
    async fn query(&self, sql: &str, params: &[Param]) -> Result<Vec<Row>, Error> {
        let db = Database::borrow(&self.database.migrator).await?;
        Ok(db.query(sql, params).await?)
    }

    async fn brand_of(&self, host: &str) -> Result<Option<(String, String)>, Error> {
        let rows = self.query("SELECT account_id, brand_id, kind FROM identity.host_brand($1)", params![host]).await?;
        Ok(rows.first().filter(|r| r.str("kind").as_deref() == Some("app")).map(|r| (r.string("account_id"), r.string("brand_id"))))
    }

    async fn existing(&self, host: &str, client_id: &str) -> Result<Option<Row>, Error> {
        Ok(self.query("SELECT * FROM identity.app_client_links WHERE host = $1 AND app_client_id = $2", params![host, client_id]).await?.into_iter().next())
    }

    async fn create(&self, at: &str, app_id: &str, client: &AppClient) -> Result<Value, Fail> {
        self.zitadel
            .rpc(at, "zitadel.application.v2.ApplicationService/CreateApplication", &json!({ "projectId": STAFF_PROJECT, "applicationId": app_id, "name": name_of(client), "oidcConfiguration": oidc_of(client) }))
            .await
    }

    async fn put_client(&self, client: &AppClient) -> Result<String, Fail> {
        let Some((account_id, brand_id)) = self.brand_of(&client.host).await? else {
            return Err(Fail::other(format!("{} is no active app host", client.host)));
        };
        let known = self.existing(&client.host, &client.client_id).await?;
        if known.is_some() {
            self.query(
                "UPDATE identity.app_client_links SET secret_sha256 = $3 WHERE host = $1 AND app_client_id = $2",
                params![client.host.as_str(), client.client_id.as_str(), client.secret_hash.as_str()],
            )
            .await?;
        }
        self.instances.ensure(&account_id).await?;
        let at = instance_host(&account_id);
        if let Some(known) = known {
            let updated = self
                .zitadel
                .rpc(
                    &at,
                    "zitadel.application.v2.ApplicationService/UpdateApplication",
                    &json!({ "projectId": STAFF_PROJECT, "applicationId": known.string("service_app_id"), "oidcConfiguration": oidc_of(client) }),
                )
                .await;
            match updated {
                Err(Fail::Zitadel(error)) if error.unchanged() => {}
                other => {
                    other?;
                }
            }
            self.query(
                "UPDATE identity.app_client_links SET redirect_uris = $3 WHERE host = $1 AND app_client_id = $2",
                &[client.host.as_str().into(), client.client_id.as_str().into(), Param::array(&client.redirect_uris)],
            )
            .await?;
            return Ok(known.string("service_client_id"));
        }
        let mut app_id = app_id_of(&client.host, &client.client_id);
        let mut made: Option<(String, String)> = None;
        match self.create(&at, &app_id, client).await {
            Ok(answer) => {
                let config = answer.get("oidcConfiguration");
                if let (Some(id), Some(secret)) = (non_empty(config.and_then(|c| c.get("clientId"))), non_empty(config.and_then(|c| c.get("clientSecret")))) {
                    made = Some((id, secret));
                }
            }
            Err(Fail::Zitadel(error)) if error.already_exists() => {}
            Err(other) => return Err(other),
        }
        if made.is_none() {
            let found = async {
                let found = self.zitadel.rpc(&at, "zitadel.application.v2.ApplicationService/GetApplication", &json!({ "applicationId": app_id })).await?;
                if let Some(client_id) = non_empty(found.get("application").and_then(|a| a.get("oidcConfiguration")).and_then(|c| c.get("clientId"))) {
                    let fresh = self
                        .zitadel
                        .rpc(&at, "zitadel.application.v2.ApplicationService/GenerateClientSecret", &json!({ "projectId": STAFF_PROJECT, "applicationId": app_id }))
                        .await?;
                    if let Some(secret) = non_empty(fresh.get("clientSecret")) {
                        return Ok(Some((client_id, secret)));
                    }
                }
                Ok::<_, Fail>(None)
            }
            .await;
            match found {
                Ok(found) => made = found,
                Err(Fail::Zitadel(error)) if error.not_found() => {}
                Err(other) => return Err(other),
            }
        }
        let (service_client_id, secret) = match made {
            Some(made) => made,
            None => {
                app_id = format!("{app_id}r{}", hex(&random_bytes(4)));
                let answer = self.create(&at, &app_id, client).await?;
                let config = answer.get("oidcConfiguration");
                match (non_empty(config.and_then(|c| c.get("clientId"))), non_empty(config.and_then(|c| c.get("clientSecret")))) {
                    (Some(id), Some(secret)) => (id, secret),
                    _ => return Err(Fail::other(format!("Zitadel gave no client for the App {} on {}", client.client_id, client.host))),
                }
            }
        };
        let secret_id = self.secrets.keep(&HostPlace { account_id: account_id.clone(), host: client.host.clone() }, &secret).await?;
        let db = Database::borrow(&self.database.migrator).await?;
        db.execute(
            "INSERT INTO identity.app_client_links (account_id, brand_id, host, app_client_id, service_app_id, service_client_id, service_secret_id, secret_sha256, redirect_uris)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
         ON CONFLICT (account_id, host, app_client_id) DO UPDATE SET service_app_id = EXCLUDED.service_app_id, service_client_id = EXCLUDED.service_client_id,
           service_secret_id = EXCLUDED.service_secret_id, secret_sha256 = EXCLUDED.secret_sha256, redirect_uris = EXCLUDED.redirect_uris",
            &[
                account_id.as_str().into(),
                brand_id.as_str().into(),
                client.host.as_str().into(),
                client.client_id.as_str().into(),
                app_id.as_str().into(),
                service_client_id.as_str().into(),
                secret_id.as_str().into(),
                client.secret_hash.as_str().into(),
                Param::array(&client.redirect_uris),
            ],
        )
        .await?;
        Ok(service_client_id)
    }

    async fn remove_client(&self, host: &str, client_id: &str) -> Result<(), Fail> {
        let Some(known) = self.existing(host, client_id).await? else { return Ok(()) };
        let db = Database::borrow(&self.database.migrator).await?;
        db.execute("DELETE FROM identity.app_client_links WHERE host = $1 AND app_client_id = $2", params![host, client_id]).await?;
        drop(db);
        match self
            .zitadel
            .rpc(
                &instance_host(&known.string("account_id")),
                "zitadel.application.v2.ApplicationService/DeleteApplication",
                &json!({ "projectId": STAFF_PROJECT, "applicationId": known.string("service_app_id") }),
            )
            .await
        {
            Ok(_) => Ok(()),
            Err(Fail::Zitadel(error)) if error.not_found() || error.status == 400 => Ok(()),
            Err(other) => Err(other),
        }
    }

    pub async fn link(&self, host: &str, app_client_id: &str) -> Result<Option<AppClientLink>, Error> {
        self.existing(host, app_client_id).await?.as_ref().map(link_of).transpose()
    }

    pub async fn stands_in(&self, host: &str, client_id: &str) -> Result<bool, Error> {
        let rows = self.query("SELECT EXISTS (SELECT 1 FROM identity.app_client_links WHERE host = $1 AND service_client_id = $2) AS ok", params![host, client_id]).await?;
        Ok(rows.first().and_then(|r| r.bool("ok")) == Some(true))
    }

    pub async fn secret_of(&self, link: &AppClientLink) -> Result<Option<String>, Error> {
        self.secrets.read(&HostPlace { account_id: link.account_id.clone(), host: link.host.clone() }, &link.service_secret_id).await
    }
}

#[async_trait]
impl AppClientService for ZitadelAppClients {
    async fn put(&self, client: &AppClient) -> Result<Option<String>, Error> {
        Ok(Some(self.put_client(client).await?))
    }

    async fn remove(&self, host: &str, client_id: &str) -> Result<(), Error> {
        Ok(self.remove_client(host, client_id).await?)
    }
}
