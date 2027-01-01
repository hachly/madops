// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::Platform;
use madops_base::error::Error;
use madops_base::identity::app_clients::{AppClientRegistration, AppClientSync, create_app_client_sync};
use madops_base::identity::provider::AppClientService;
use serde_json::Value;
use tokio::sync::Mutex;

use crate::util::migrator;

const WANTED: &str = "
  SELECT d.account_id, (d.data->>'brandId')::uuid AS brand_id, d.data->>'clientId' AS client_id, d.data->>'name' AS name,
         d.data->>'clientSecretHash' AS secret_hash, d.data->'redirectUris' AS redirect_uris
    FROM platform_objects d
   WHERE d.kind = 'developer-app' AND d.deleted_at IS NULL AND jsonb_typeof(d.data->'brandId') = 'string'
  UNION
  SELECT a.account_id, s.brand_id, d.data->>'clientId' AS client_id, d.data->>'name' AS name,
         d.data->>'clientSecretHash' AS secret_hash, d.data->'redirectUris' AS redirect_uris
    FROM platform_objects a
    JOIN platform_objects d ON d.kind = 'developer-app' AND d.deleted_at IS NULL AND d.id::text = a.data->>'developerAppId'
     AND d.account_id = CASE WHEN a.data->>'kind' = 'marketplace' AND jsonb_typeof(a.data->'developerAccountId') = 'string'
                             THEN (a.data->>'developerAccountId')::uuid ELSE a.account_id END
    JOIN sub_accounts s ON s.account_id = a.account_id AND s.deleted_at IS NULL
     AND (jsonb_typeof(a.data->'subAccountIds') IS DISTINCT FROM 'array' OR a.data->'subAccountIds' ? s.id::text)
   WHERE a.kind = 'app' AND a.deleted_at IS NULL AND a.data->>'status' IS DISTINCT FROM 'uninstalled'";

pub struct AppClients {
    sync: Mutex<Option<AppClientSync>>,
}

impl AppClients {
    async fn pass(&self, platform: &Platform) -> Result<(), Error> {
        let Some(service) = platform.seams.find::<dyn AppClientService>() else { return Ok(()) };
        let mut held = self.sync.lock().await;
        let sync = held.get_or_insert_with(|| create_app_client_sync(platform.database.clone(), service));
        let rows = migrator(platform).await?.query(WANTED, &[]).await?;
        let wanted: Vec<AppClientRegistration> = rows
            .iter()
            .filter_map(|r| {
                let client_id = r.str("client_id")?;
                let secret_hash = r.str("secret_hash")?;
                let redirect_uris = match r.value("redirect_uris") {
                    Value::Array(items) => items.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
                    _ => Vec::new(),
                };
                Some(AppClientRegistration {
                    account_id: r.string("account_id"),
                    brand_id: r.string("brand_id"),
                    name: r.str("name").unwrap_or_else(|| client_id.clone()),
                    client_id,
                    secret_hash,
                    redirect_uris,
                })
            })
            .collect();
        sync.sync(&wanted).await
    }
}

fn holder(platform: &Platform) -> Option<Arc<AppClients>> {
    platform.seams.find::<AppClients>()
}

pub fn provide(platform: &Platform) {
    platform.seams.put(Arc::new(AppClients { sync: Mutex::new(None) }));
    #[cfg(feature = "harness")]
    if let Some(bridge) = madops_base::harness::bridge(&platform.seams).filter(|_| platform.seams.find::<dyn AppClientService>().is_none()) {
        platform.seams.put::<dyn AppClientService>(Arc::new(bridged::BridgedAppClients(bridge)));
    }
}

pub async fn run(platform: Platform) -> Result<(), Error> {
    match holder(&platform) {
        Some(clients) => clients.pass(&platform).await,
        None => Ok(()),
    }
}

#[cfg(feature = "harness")]
pub async fn settle(platform: Platform) -> Value {
    if let Some(clients) = holder(&platform) {
        if let Err(error) = clients.pass(&platform).await {
            madops_base::front::log::report_error("platform.app-clients", &error.to_string());
        }
    }
    Value::Null
}

#[cfg(feature = "harness")]
mod bridged {
    use std::sync::Arc;

    use async_trait::async_trait;
    use madops_base::error::Error;
    use madops_base::harness::HarnessBridge;
    use madops_base::identity::provider::{AppClient, AppClientService};
    use madops_base::seams::networks::bridge::call;
    use serde_json::{Value, json};

    pub struct BridgedAppClients(pub Arc<dyn HarnessBridge>);

    #[async_trait]
    impl AppClientService for BridgedAppClients {
        async fn put(&self, client: &AppClient) -> Result<Option<String>, Error> {
            let given = json!({
                "host": client.host,
                "clientId": client.client_id,
                "name": client.name,
                "secretHash": client.secret_hash,
                "redirectUris": client.redirect_uris,
            });
            let answer = call(self.0.as_ref(), "fakes/appClients/put", vec![given]).await.map_err(|thrown| Error::other(thrown.message))?;
            Ok(answer.get("clientId").and_then(Value::as_str).map(str::to_owned))
        }

        async fn remove(&self, host: &str, client_id: &str) -> Result<(), Error> {
            call(self.0.as_ref(), "fakes/appClients/remove", vec![json!({ "host": host, "clientId": client_id })]).await.map_err(|thrown| Error::other(thrown.message))?;
            Ok(())
        }
    }
}
