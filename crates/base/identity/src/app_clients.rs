// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use madops_base_core::db::{Database, Row};
use madops_base_core::error::Error;
use madops_base_core::ids::is_uuid;
use madops_base_core::json::stringify;
use madops_base_core::params;
use regex::Regex;
use serde_json::json;

use crate::provider::{AppClient, AppClientService};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppClientRegistration {
    pub account_id: String,
    pub brand_id: String,
    pub client_id: String,
    pub name: String,
    pub secret_hash: String,
    pub redirect_uris: Vec<String>,
}

static CLIENT_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[A-Za-z0-9._~:@-]{1,200}$").expect("client id pattern"));
static SHA256: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[0-9a-f]{64}$").expect("sha256 pattern"));

fn key(account_id: &str, host: &str, client_id: &str) -> String {
    format!("{account_id} {host} {client_id}")
}

struct Wanted {
    account_id: String,
    brand_id: String,
    client: AppClient,
}

#[derive(Clone)]
pub struct AppClientSync {
    database: Database,
    service: Arc<dyn AppClientService>,
    given: Arc<Mutex<HashMap<String, String>>>,
}

pub fn create_app_client_sync(database: Database, service: Arc<dyn AppClientService>) -> AppClientSync {
    AppClientSync { database, service, given: Arc::new(Mutex::new(HashMap::new())) }
}

impl AppClientSync {
    async fn query(&self, sql: &str, params: &[madops_base_core::db::Param]) -> Result<Vec<Row>, Error> {
        let db = Database::borrow(&self.database.migrator).await?;
        Ok(db.query(sql, params).await?)
    }

    fn given(&self) -> std::sync::MutexGuard<'_, HashMap<String, String>> {
        self.given.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub async fn sync(&self, wanted: &[AppClientRegistration]) -> Result<(), Error> {
        let hosts = self.query("SELECT account_id, brand_id, host FROM identity.hosts WHERE kind = 'app' AND removed_at IS NULL", params![]).await?;
        let mut hosts_of: HashMap<String, Vec<String>> = HashMap::new();
        for h in &hosts {
            hosts_of.entry(format!("{} {}", h.string("account_id"), h.string("brand_id"))).or_default().push(h.string("host"));
        }
        let held = self.query("SELECT c.account_id, c.brand_id, c.host, c.client_id, c.app_client_id FROM identity.clients c WHERE c.surface = 'app'", params![]).await?;
        let mut recorded: HashMap<String, String> = HashMap::new();
        for r in &held {
            recorded.insert(key(&r.string("account_id"), &r.string("host"), &r.string("app_client_id")), r.string("client_id"));
        }

        let mut failures: Vec<Error> = Vec::new();
        let mut want: Vec<(String, Wanted)> = Vec::new();
        for r in wanted {
            if !is_uuid(&r.account_id) || !is_uuid(&r.brand_id) || !CLIENT_ID.is_match(&r.client_id) || !SHA256.is_match(&r.secret_hash) {
                continue;
            }
            for host in hosts_of.get(&format!("{} {}", r.account_id, r.brand_id)).map(Vec::as_slice).unwrap_or(&[]) {
                let client = AppClient { host: host.clone(), client_id: r.client_id.clone(), name: r.name.clone(), secret_hash: r.secret_hash.clone(), redirect_uris: r.redirect_uris.clone() };
                let k = key(&r.account_id, host, &r.client_id);
                let value = Wanted { account_id: r.account_id.clone(), brand_id: r.brand_id.clone(), client };
                match want.iter_mut().find(|(known, _)| *known == k) {
                    Some(slot) => slot.1 = value,
                    None => want.push((k, value)),
                }
            }
        }

        for (k, Wanted { account_id, brand_id, client }) in &want {
            let shape = stringify(&json!([client.name, client.secret_hash, client.redirect_uris]));
            let step: Result<(), Error> = async {
                let mut carried = recorded.get(k).cloned();
                let fresh = self.given().get(k) != Some(&shape);
                if carried.is_none() || fresh {
                    let put = self.service.put(client).await?;
                    carried = Some(put.unwrap_or_else(|| client.client_id.clone()));
                    self.given().insert(k.clone(), shape.clone());
                }
                let carried = carried.unwrap_or_default();
                if let Some(before) = recorded.get(k) {
                    if *before != carried {
                        self.query(
                            "UPDATE identity.clients SET client_id = $4, audience = $4 WHERE account_id = $1::uuid AND host = $2 AND app_client_id = $3 AND surface = 'app'",
                            params![account_id.as_str(), client.host.as_str(), client.client_id.as_str(), carried.as_str()],
                        )
                        .await?;
                    }
                }
                if !recorded.contains_key(k) {
                    self.query(
                        "INSERT INTO identity.clients (account_id, brand_id, host, surface, client_id, audience, app_client_id)
               SELECT $1::uuid, $2::uuid, $3, 'app', $5, $5, $4
                WHERE EXISTS (SELECT 1 FROM identity.hosts h WHERE h.account_id = $1::uuid AND h.brand_id = $2::uuid AND h.host = $3 AND h.removed_at IS NULL)
               ON CONFLICT DO NOTHING",
                        params![account_id.as_str(), brand_id.as_str(), client.host.as_str(), client.client_id.as_str(), carried.as_str()],
                    )
                    .await?;
                }
                Ok(())
            }
            .await;
            if let Err(error) = step {
                self.given().remove(k);
                failures.push(error);
            }
        }

        for r in &held {
            let (account_id, host, app_client_id) = (r.string("account_id"), r.string("host"), r.string("app_client_id"));
            let k = key(&account_id, &host, &app_client_id);
            if want.iter().any(|(known, _)| *known == k) {
                continue;
            }
            let step: Result<(), Error> = async {
                self.query(
                    "DELETE FROM identity.clients WHERE account_id = $1::uuid AND host = $2 AND app_client_id = $3 AND surface = 'app'",
                    params![account_id.as_str(), host.as_str(), app_client_id.as_str()],
                )
                .await?;
                self.service.remove(&host, &app_client_id).await?;
                self.given().remove(&k);
                Ok(())
            }
            .await;
            if let Err(error) = step {
                failures.push(error);
            }
        }
        if !failures.is_empty() {
            return Err(Error::other(format!("{} App client(s) could not be brought in step with the sign-in service", failures.len())));
        }
        Ok(())
    }
}
