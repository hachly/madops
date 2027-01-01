// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use madops_base::Platform;
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::identity::authenticate::{GrantByIdQuery, GrantQuery};
use madops_base::identity::{Grant, GrantLookup};
use madops_base::js::date_parse;
use madops_base::permission::{AgentGrant, ApprovedWallet, Covered, GrantHolds, GrantSpend, GrantSpends, SendLimitSource, Source};
use madops_base::tenant::TenantContext;
use madops_base::tool::{ActionClass, CostEstimate, Tool};
use regex::Regex;
use serde_json::Value;

use super::common::strings;
use super::grant_spent::grant_spent_sql;
use crate::settings::{SETTING_KIND, setting_id};
use crate::util::{migrator, uuid_shaped};

static DRAFTS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\.drafts?\b|\.draft\.").expect("drafts pattern"));
static SPENT: LazyLock<String> = LazyLock::new(|| grant_spent_sql("account_id = $1 AND grant_id = $2", "$3::uuid"));

const SEND_LIMIT: &str = "send-limit";
const INSERT_SPEND: &str =
    "INSERT INTO platform_grant_spends (account_id, grant_id, key, kind, amount_micros, currency, tool, for_approval) VALUES ($1, $2, $3, 'spend', $4, $5, $6, $7::uuid)";
const LOCK: &str = "SELECT pg_advisory_xact_lock(hashtextextended('platform.grant-spends:' || $1 || ':' || $2, 0))";

fn drafts(tool: &Tool) -> bool {
    tool.action_class == ActionClass::Read || DRAFTS.is_match(tool.name)
}

fn number(value: Option<String>) -> f64 {
    value.map_or(0.0, |text| madops_base::z::string_to_number(&text))
}

pub struct GrantSeams(pub Platform);

impl GrantSeams {
    async fn live_grant(&self, account_id: &str, brand_id: &str, user_id: &str, match_: &str, value: &str) -> Result<Option<Grant>, Error> {
        let db = migrator(&self.0).await?;
        let sql = format!(
            "SELECT o.id, o.data, o.deleted_at IS NULL AND o.data->>'status' = 'active' AND NOT o.data ? 'heldSince' AS live,
              ARRAY(SELECT s FROM jsonb_array_elements_text(o.data->'subAccountIds') s
                     JOIN sub_accounts sa ON sa.id = s::uuid WHERE sa.account_id = o.account_id AND sa.brand_id = $4) AS here
         FROM platform_objects o
        WHERE o.account_id = $1 AND o.kind = 'grant' AND o.user_id = $2 AND {match_}
          AND (o.data->>'accountScope' = 'true'
               OR EXISTS (SELECT 1 FROM jsonb_array_elements_text(o.data->'subAccountIds') s
                           JOIN sub_accounts sa ON sa.id = s::uuid WHERE sa.account_id = o.account_id AND sa.brand_id = $4))
        ORDER BY o.created_at DESC, o.id DESC LIMIT 1"
        );
        let found = db.query(&sql, &[Param::from(account_id), Param::from(user_id), Param::from(value), Param::from(brand_id)]).await?;
        let Some(grant) = found.into_iter().next().filter(|newest| newest.bool("live") == Some(true)) else { return Ok(None) };
        let data = grant.value("data");
        let here = strings(Some(&grant.value("here"))).unwrap_or_default();
        let one = if data.get("accountScope") != Some(&Value::Bool(true)) && here.len() == 1 { here.into_iter().next() } else { None };
        Ok(Some(Grant { id: grant.string("id"), sub_account_id: one }))
    }

    async fn spent_of(db: &Db, account_id: &str, grant_id: &str, for_approval: Option<&str>) -> Result<f64, Error> {
        let found = db.query(&SPENT, &[Param::from(account_id), Param::from(grant_id), Param::from(for_approval)]).await?;
        Ok(number(found.into_iter().next().and_then(|r| r.str("spent"))))
    }
}

#[async_trait]
impl GrantLookup for GrantSeams {
    async fn find(&self, query: &GrantQuery) -> Result<Option<Grant>, Error> {
        if !uuid_shaped(&query.user_id) {
            return Ok(None);
        }
        if let Some(session) = &query.session {
            let own = migrator(&self.0).await?.query("SELECT grant_id FROM identity.grant_sessions WHERE host = $1 AND session = $2", &[Param::from(query.host.as_str()), Param::from(session.as_str())]).await?;
            if let Some(own) = own.first() {
                return self.live_grant(&query.account_id, &query.brand_id, &query.user_id, "o.id = $3::uuid", &own.string("grant_id")).await;
            }
        }
        self.live_grant(&query.account_id, &query.brand_id, &query.user_id, "o.data->>'clientId' = $3", &query.client_id).await
    }

    async fn by_id(&self, query: &GrantByIdQuery) -> Option<Result<Option<Grant>, Error>> {
        if !uuid_shaped(&query.user_id) || !uuid_shaped(&query.grant_id) {
            return Some(Ok(None));
        }
        Some(self.live_grant(&query.account_id, &query.brand_id, &query.user_id, "o.id = $3::uuid", &query.grant_id).await)
    }
}

#[async_trait]
impl Source<AgentGrant> for GrantSeams {
    async fn find(&self, tenant: &TenantContext) -> Result<Option<AgentGrant>, Error> {
        if !uuid_shaped(&tenant.principal.id) {
            return Ok(None);
        }
        let db = migrator(&self.0).await?;
        let found = db
            .query(
                "SELECT id, data FROM platform_objects WHERE account_id = $1 AND id = $2 AND kind = 'grant' AND deleted_at IS NULL",
                &[Param::from(tenant.account_id.as_str()), Param::from(tenant.principal.id.as_str())],
            )
            .await?;
        let Some(grant) = found.into_iter().next() else { return Ok(None) };
        let data = grant.value("data");
        let account_scope = data.get("accountScope") == Some(&Value::Bool(true));
        let sub_account_ids = strings(data.get("subAccountIds")).unwrap_or_default();
        let listed = match &tenant.brand_id {
            Some(brand_id) if !account_scope && !sub_account_ids.is_empty() => db
                .query(
                    "SELECT id::text AS id FROM sub_accounts WHERE account_id = $1 AND brand_id = $2 AND id = ANY ($3::uuid[])",
                    &[Param::from(tenant.account_id.as_str()), Param::from(brand_id.as_str()), Param::array(&sub_account_ids)],
                )
                .await?
                .iter()
                .map(|r| r.string("id"))
                .collect(),
            _ => sub_account_ids.clone(),
        };
        let without = strings(data.get("withoutTools")).unwrap_or_default();
        let tools = match strings(data.get("tools")).filter(|_| data.get("tools").is_some_and(Value::is_array)) {
            Some(named) => named.into_iter().filter(|name| !without.contains(name)).collect(),
            None => {
                let full = data.get("access").and_then(Value::as_str) == Some("full");
                self.0.catalogue().iter().filter(|tool| (full || drafts(tool)) && !without.iter().any(|w| w == tool.name)).map(|tool| tool.name.to_owned()).collect()
            }
        };
        let expires_at = match data.get("expiresAt") {
            None | Some(Value::Null) => None,
            Some(Value::String(at)) => date_parse(at),
            Some(_) => None,
        };
        let spending_left_micros = data.get("spendingCap").filter(|cap| !cap.is_null()).and_then(|cap| cap.get("amountMicros")).and_then(Value::as_f64).map(|n| n as i64);
        Ok(Some(AgentGrant {
            id: grant.string("id"),
            sponsor_id: data.get("sponsorId").and_then(Value::as_str).unwrap_or_default().to_owned(),
            sub_accounts: if account_scope { Covered::All } else { Covered::Only(sub_account_ids.into_iter().filter(|id| listed.contains(id)).collect()) },
            tools: Covered::Only(tools),
            expires_at,
            revoked: data.get("status").and_then(Value::as_str) != Some("active") || data.get("heldSince").is_some(),
            spending_left_micros,
            acts_at_once: data.get("approvals").and_then(Value::as_str) == Some("at-once"),
        }))
    }
}

#[async_trait]
impl GrantHolds for GrantSeams {
    async fn hold(&self, tenant: &TenantContext, spend: &GrantSpend, key: &str, cost: &CostEstimate, tool: &str) -> Result<Result<(), i64>, Error> {
        let for_approval = spend.for_approval.clone();
        let values = vec![
            Param::from(tenant.account_id.as_str()),
            Param::from(spend.grant_id.as_str()),
            Param::from(key),
            Param::from(cost.amount_micros),
            Param::from(cost.currency.as_str()),
            Param::from(tool),
            Param::from(for_approval.clone()),
        ];
        let Some(cap) = spend.cap_micros.filter(|_| !spend.approved) else {
            migrator(&self.0).await?.query(INSERT_SPEND, &values).await?;
            return Ok(Ok(()));
        };
        let account_id = tenant.account_id.clone();
        let grant_id = spend.grant_id.clone();
        let amount = cost.amount_micros;
        self.0
            .database
            .system(|db| async move {
                db.query(LOCK, &[Param::from(account_id.as_str()), Param::from(grant_id.as_str())]).await?;
                let left = cap as f64 - Self::spent_of(&db, &account_id, &grant_id, for_approval.as_deref()).await?;
                if amount as f64 > left {
                    return Ok(Err(0f64.max(left) as i64));
                }
                db.query(INSERT_SPEND, &values).await?;
                Ok(Ok(()))
            })
            .await
    }

    async fn release(&self, tenant: &TenantContext, grant_id: &str, key: &str) -> Result<(), Error> {
        migrator(&self.0)
            .await?
            .query(
                "DELETE FROM platform_grant_spends WHERE account_id = $1 AND grant_id = $2 AND key = $3 AND kind = 'spend'",
                &[Param::from(tenant.account_id.as_str()), Param::from(grant_id), Param::from(key)],
            )
            .await?;
        Ok(())
    }

    async fn settle(&self, tenant: &TenantContext, grant_id: &str, key: &str, amount_micros: i64) -> Result<Option<()>, Error> {
        migrator(&self.0)
            .await?
            .query(
                "UPDATE platform_grant_spends SET amount_micros = $4 WHERE account_id = $1 AND grant_id = $2 AND key = $3 AND kind = 'spend'",
                &[Param::from(tenant.account_id.as_str()), Param::from(grant_id), Param::from(key), Param::from(amount_micros)],
            )
            .await?;
        Ok(Some(()))
    }

    async fn hold_up_to(&self, tenant: &TenantContext, spend: &GrantSpend, key: &str, to_micros: i64, currency: &str, tool: &str, approved_wallet: Option<&ApprovedWallet>) -> Result<Option<Result<Option<i64>, i64>>, Error> {
        let account_id = tenant.account_id.clone();
        let spend = spend.clone();
        let key = key.to_owned();
        let currency = currency.to_owned();
        let tool = tool.to_owned();
        let wallet = approved_wallet.cloned();
        let held = self
            .0
            .database
            .system(|db| async move {
                db.query(LOCK, &[Param::from(account_id.as_str()), Param::from(spend.grant_id.as_str())]).await?;
                let now = db
                    .query(
                        "SELECT amount_micros::text AS amount FROM platform_grant_spends WHERE account_id = $1 AND grant_id = $2 AND key = $3 AND kind = 'spend' FOR UPDATE",
                        &[Param::from(account_id.as_str()), Param::from(spend.grant_id.as_str()), Param::from(key.as_str())],
                    )
                    .await?;
                let before = now.into_iter().next().map(|r| number(r.str("amount")));
                if before.is_none_or(|before| to_micros as f64 > before) {
                    if let Some(cap) = spend.cap_micros.filter(|_| !spend.approved) {
                        let left = cap as f64 - Self::spent_of(&db, &account_id, &spend.grant_id, spend.for_approval.as_deref()).await?;
                        if to_micros as f64 - before.unwrap_or(0.0) > left {
                            return Ok(Err(0f64.max(left) as i64));
                        }
                    }
                    db.query(
                        "INSERT INTO platform_grant_spends (account_id, grant_id, key, kind, amount_micros, currency, tool, for_approval) VALUES ($1, $2, $3, 'spend', $4, $5, $6, $7::uuid)
             ON CONFLICT (account_id, grant_id, key) DO UPDATE SET amount_micros = EXCLUDED.amount_micros",
                        &[
                            Param::from(account_id.as_str()),
                            Param::from(spend.grant_id.as_str()),
                            Param::from(key.as_str()),
                            Param::from(to_micros),
                            Param::from(currency.as_str()),
                            Param::from(tool.as_str()),
                            Param::from(spend.for_approval.clone()),
                        ],
                    )
                    .await?;
                }
                if let Some(wallet) = wallet.filter(|w| spend.for_approval.as_deref() == Some(w.approval_id.as_str())) {
                    db.query(
                        "UPDATE platform_grant_spends SET wallet_open_micros = $6, wallet_scope_id = $5
              WHERE account_id = $1 AND grant_id = $2 AND key = $3 AND for_approval = $4 AND kind = 'spend'
                AND wallet_open_micros IS NULL AND amount_micros = $6 AND currency = $7",
                        &[
                            Param::from(account_id.as_str()),
                            Param::from(spend.grant_id.as_str()),
                            Param::from(key.as_str()),
                            Param::from(wallet.approval_id.as_str()),
                            Param::from(wallet.sub_account_id.clone().unwrap_or_else(|| account_id.clone())),
                            Param::from(to_micros),
                            Param::from(currency.as_str()),
                        ],
                    )
                    .await?;
                }
                Ok(Ok(before.map(|b| b as i64)))
            })
            .await?;
        Ok(Some(held))
    }

    async fn settle_key(&self, tenant: &TenantContext, sub_account_id: Option<Option<&str>>, key: &str, amount_micros: i64, currency: Option<&str>) -> Result<Option<i64>, Error> {
        let sub = match sub_account_id {
            None => tenant.sub_account_id.clone(),
            Some(given) => given.map(str::to_owned),
        };
        let count = migrator(&self.0)
            .await?
            .execute(
                "UPDATE platform_grant_spends s
            SET amount_micros = CASE WHEN wallet_final_micros IS NULL THEN $3 ELSE greatest(amount_micros, $3) END,
                wallet_final_micros = CASE WHEN wallet_open_micros IS NOT NULL AND EXISTS (
                  SELECT 1 FROM platform_grant_spends a WHERE a.account_id = s.account_id AND a.grant_id = s.grant_id
                    AND a.key = 'approval:' || s.for_approval::text AND a.approved_ceiling_micros IS NOT NULL AND a.currency = s.currency
                ) THEN coalesce(wallet_final_micros, $3) ELSE wallet_final_micros END
          WHERE account_id = $1 AND key = $2 AND kind = 'spend' AND (wallet_scope_id IS NULL OR (wallet_scope_id = $4 AND currency = $5))",
                &[
                    Param::from(tenant.account_id.as_str()),
                    Param::from(key),
                    Param::from(amount_micros),
                    Param::from(sub.unwrap_or_else(|| tenant.account_id.clone())),
                    Param::from(currency),
                ],
            )
            .await?;
        Ok(Some(i64::try_from(count).unwrap_or(i64::MAX)))
    }

    async fn settle_raise(&self, _tenant: &TenantContext, db: &Db, grant_id: &str, approval_id: &str, counted_micros: i64) -> Result<Option<()>, Error> {
        db.query("SELECT public.platform_grant_spend_raise_settle($1, $2::uuid, $3::bigint)", &[Param::from(grant_id), Param::from(approval_id), Param::from(counted_micros.to_string())])
            .await?;
        Ok(Some(()))
    }

    async fn settle_raise_ended(&self, account_id: &str, grant_id: &str, approval_id: &str, counted_micros: i64) -> Result<Option<()>, Error> {
        let counted = counted_micros.max(0);
        migrator(&self.0)
            .await?
            .query(
                "UPDATE platform_grant_spends SET amount_micros = $4 WHERE account_id = $1 AND grant_id = $2 AND key = 'approval:' || $3 AND kind = 'raise' AND amount_micros > $4",
                &[Param::from(account_id), Param::from(grant_id), Param::from(approval_id), Param::from(counted)],
            )
            .await?;
        Ok(Some(()))
    }
}

#[async_trait]
impl GrantSpends for GrantSeams {
    async fn spent(&self, tenant: &TenantContext, grant_id: &str, for_approval: Option<&str>) -> Result<i64, Error> {
        let db = migrator(&self.0).await?;
        Ok(Self::spent_of(&db, &tenant.account_id, grant_id, for_approval).await? as i64)
    }

    async fn raise(&self, _tenant: &TenantContext, db: Option<&Db>, grant_id: &str, approval_id: &str) -> Result<(), Error> {
        let Some(db) = db else { return Ok(()) };
        db.query("SELECT public.platform_grant_spend_raise($1, $2::uuid)", &[Param::from(grant_id), Param::from(approval_id)]).await?;
        Ok(())
    }
}

pub struct SendLimits(pub Platform);

#[async_trait]
impl SendLimitSource for SendLimits {
    async fn on(&self, tenant: &TenantContext, grant_id: Option<&str>) -> Result<bool, Error> {
        let mut ids = vec![setting_id(&tenant.account_id, None, SEND_LIMIT)];
        if let Some(sub) = &tenant.sub_account_id {
            ids.push(setting_id(&tenant.account_id, Some(sub), SEND_LIMIT));
        }
        let grant = grant_id.filter(|id| uuid_shaped(id));
        let found = migrator(&self.0)
            .await?
            .query(
                "SELECT data->'value' AS value FROM platform_objects WHERE account_id = $1 AND kind = $2 AND id = ANY ($3::uuid[]) AND deleted_at IS NULL
         UNION ALL
         SELECT data->'sendLimit' AS value FROM platform_objects WHERE account_id = $1 AND kind = 'grant' AND id = $4::uuid AND deleted_at IS NULL",
                &[Param::from(tenant.account_id.as_str()), Param::from(SETTING_KIND), Param::array(&ids), Param::from(grant)],
            )
            .await?;
        Ok(found.iter().any(|row| row.value("value") == Value::String("on".into())))
    }
}

pub fn provide(platform: &Platform) {
    let grants = Arc::new(GrantSeams(platform.clone()));
    platform.seams.put::<dyn Source<AgentGrant>>(grants.clone());
    platform.seams.put::<dyn GrantLookup>(grants.clone());
    platform.seams.put::<dyn GrantSpends>(grants);
    platform.seams.put::<dyn SendLimitSource>(Arc::new(SendLimits(platform.clone())));
}
