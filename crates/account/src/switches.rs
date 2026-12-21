// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;

use async_trait::async_trait;
use madops_base::Platform;
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::permission::ModuleSwitches;
use madops_base::seams::declared::account::{AiSwitch, AiSwitches, SwitchSetBy};
use madops_base::tenant::TenantContext;
use serde_json::Value;

use crate::shapes::MODULES;

pub struct Switches(pub Platform);

#[async_trait]
impl ModuleSwitches for Switches {
    async fn off(&self, tenant: &TenantContext) -> Result<Vec<String>, Error> {
        let Some(sub) = &tenant.sub_account_id else { return Ok(Vec::new()) };
        Ok(off_in(&self.0, &tenant.account_id, std::slice::from_ref(sub)).await?.remove(sub).unwrap_or_default())
    }

    async fn off_across(&self, account_id: &str, sub_account_ids: &[String]) -> Result<Option<BTreeMap<String, Vec<String>>>, Error> {
        Ok(Some(off_in(&self.0, account_id, sub_account_ids).await?))
    }
}

async fn off_in(platform: &Platform, account_id: &str, sub_account_ids: &[String]) -> Result<BTreeMap<String, Vec<String>>, Error> {
    let mut out = BTreeMap::new();
    if sub_account_ids.is_empty() {
        return Ok(out);
    }
    let mut ids: Vec<String> = Vec::new();
    for id in sub_account_ids {
        if !ids.contains(id) {
            ids.push(id.clone());
        }
    }
    let account_id = account_id.to_owned();
    let found = platform
        .database
        .system(|db| async move {
            Ok(db
                .query(
                    "SELECT ids.id::text AS id,
            (SELECT c.features FROM client_settings c WHERE c.account_id = $1 AND c.sub_account_id = ids.id) AS features,
            (SELECT p.modules FROM plan_subscriptions s JOIN client_plans p ON p.account_id = s.account_id AND p.id = s.client_plan_id
              WHERE s.account_id = $1 AND s.sub_account_id = ids.id AND s.status <> 'ended' ORDER BY s.created_at DESC LIMIT 1) AS modules
     FROM unnest($2::uuid[]) AS ids(id)",
                    &[Param::from(account_id.as_str()), Param::array(&ids)],
                )
                .await?)
        })
        .await?;
    for row in found {
        let features = row.value("features");
        let plan: Vec<String> = row.value("modules").as_array().map(|a| a.iter().filter_map(|m| m.as_str().map(str::to_owned)).collect()).unwrap_or_default();
        let off = MODULES
            .iter()
            .filter(|module| {
                let own = features.get(**module);
                if own.and_then(|o| o.get("setBy")).and_then(Value::as_str) == Some("account") {
                    return own.and_then(|o| o.get("on")) == Some(&Value::Bool(false));
                }
                if !plan.is_empty() {
                    return !plan.iter().any(|p| p == *module);
                }
                own.and_then(|o| o.get("on")) == Some(&Value::Bool(false))
            })
            .map(|m| (*m).to_owned())
            .collect();
        out.insert(row.string("id"), off);
    }
    Ok(out)
}

pub struct Ai(pub Platform);

#[async_trait]
impl AiSwitches for Ai {
    async fn of(&self, account_id: &str, sub_account_id: &str) -> Result<BTreeMap<String, AiSwitch>, Error> {
        let (account_id, sub_account_id) = (account_id.to_owned(), sub_account_id.to_owned());
        let row = self
            .0
            .database
            .system(|db| async move {
                Ok(db.query_opt("SELECT features FROM client_settings WHERE account_id = $1 AND sub_account_id = $2", &[Param::from(account_id), Param::from(sub_account_id)]).await?)
            })
            .await?;
        let mut out = BTreeMap::new();
        let features = row.map(|r| r.value("features")).unwrap_or(Value::Null);
        if let Some(features) = features.as_object() {
            for (key, value) in features {
                let Some(name) = key.strip_prefix("ai.") else { continue };
                let Some(on) = value.get("on").and_then(Value::as_bool) else { continue };
                let set_by = if value.get("setBy").and_then(Value::as_str) == Some("account") { SwitchSetBy::Account } else { SwitchSetBy::SubAccount };
                out.insert(name.to_owned(), AiSwitch { on, set_by });
            }
        }
        Ok(out)
    }
}
