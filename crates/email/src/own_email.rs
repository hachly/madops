// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::Platform;
use madops_base::db::{Param, TxOptions};
use madops_base::error::Error;
use madops_base::ids::is_uuid;
use madops_base::secrets::secrets;
use madops_base::seams::engine::SendRequest;
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use serde_json::Value;

pub async fn own_email_credentials(platform: &Platform, provider: &str, request: &SendRequest) -> Result<Option<Value>, Error> {
    let reference = request.reference.clone();
    let (Some(sub_account_id), Some(account), Some(from)) = (request.sub_account_id.clone(), request.account.clone(), request.from.clone().filter(|f| !f.is_empty())) else {
        return Ok(None);
    };
    if !is_uuid(&reference) || !is_uuid(&sub_account_id) || !is_uuid(&account) {
        return Ok(None);
    }
    let provider = provider.to_owned();
    let (sub, id, own, named) = (sub_account_id.clone(), reference.clone(), account.clone(), provider.clone());
    let found = platform
        .database
        .system(|db| async move {
            Ok(db
                .query(
                    "SELECT account_id FROM email_messages WHERE sub_account_id = $1 AND id = $2 AND own_provider_id = $3 AND own_provider = $4",
                    &[Param::from(sub.as_str()), Param::from(id.as_str()), Param::from(own.as_str()), Param::from(named.as_str())],
                )
                .await?)
        })
        .await?;
    let Some(account_id) = found.first().and_then(|row| row.str("account_id")).filter(|a| !a.is_empty()) else { return Ok(None) };
    let tenant = TenantContext::new(account_id.clone(), Some(sub_account_id.clone()), Principal::new(PrincipalKind::System, "dispatcher"), 1);
    platform
        .database
        .with_tenant(&tenant, &TxOptions::default(), |db| async move {
            let found = db
                .query(
                    "SELECT p.data->>'secretId' AS secret_id FROM email_messages e
         JOIN platform_objects p ON (p.account_id,p.sub_account_id,p.id) = (e.account_id,e.sub_account_id,e.own_provider_id)
         JOIN email_senders s ON (s.account_id,s.sub_account_id,s.address) = (e.account_id,e.sub_account_id,e.from_address)
         JOIN email_domains d ON (d.account_id,d.sub_account_id,d.id) = (s.account_id,s.sub_account_id,s.domain_id)
         WHERE (e.account_id,e.sub_account_id,e.id,e.own_provider_id) = ($1,$2,$3,$4)
           AND e.via = 'own-provider' AND e.own_provider = $5 AND e.from_address = $6 AND e.status IN ('queued','held')
           AND p.kind = 'own-provider' AND p.deleted_at IS NULL AND p.data->>'kind' = 'email'
           AND p.data->>'provider' = $5 AND p.data->>'status' = 'healthy' AND p.data->'domainIds' ? d.id::text
           AND s.deleted_at IS NULL AND d.deleted_at IS NULL AND d.status = 'verified'",
                    &[
                        Param::from(account_id.as_str()),
                        Param::from(sub_account_id.as_str()),
                        Param::from(reference.as_str()),
                        Param::from(account.as_str()),
                        Param::from(provider.as_str()),
                        Param::from(from.as_str()),
                    ],
                )
                .await?;
            let Some(secret_id) = found.first().and_then(|row| row.str("secret_id")).filter(|s| !s.is_empty()) else { return Ok(None) };
            let Some(sealed) = secrets::get(&db, &secret_id, "platform.own-provider-keys").await? else { return Ok(None) };
            Ok(Some(serde_json::from_str::<Value>(&sealed).map_err(|e| Error::other(e.to_string()))?))
        })
        .await
}
