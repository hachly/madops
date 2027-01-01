// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::Platform;
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::record::one;
use serde_json::Value;

use crate::plan_store::{SubscriptionRow, subscription_by_id};
use crate::store::ClientRow;

pub async fn pause_waits_for(db: &Db, client: &ClientRow, status: &str) -> Result<Option<SubscriptionRow>, Error> {
    let Some(paused_at) = &client.paused_at else { return Ok(None) };
    if client.deleted_at.is_some() {
        return Ok(None);
    }
    let cause = one(
        db,
        "SELECT p.id FROM client_settings c JOIN plan_subscriptions p
    ON p.account_id = c.account_id AND p.sub_account_id = c.sub_account_id AND p.id = c.plan_pause_subscription_id
    WHERE c.account_id = tenancy.account_id() AND c.sub_account_id = $1 AND c.paused_at = $2
      AND c.deleted_at IS NULL AND p.status = $3",
        &[Param::from(client.id.as_str()), Param::from(paused_at.as_str()), Param::from(status)],
    )
    .await?;
    match cause {
        Some(cause) => subscription_by_id(db, &client.id, &cause.string("id")).await,
        None => Ok(None),
    }
}

pub async fn is_pending_restart(db: &Db, subscription_id: &str, predecessor_id: &str) -> Result<bool, Error> {
    Ok(one(
        db,
        "SELECT 1 FROM plan_subscriptions WHERE account_id = tenancy.account_id()
    AND sub_account_id = tenancy.sub_account_id() AND id = $1 AND restart_pause_id = $2 AND status = 'awaiting-payment'",
        &[Param::from(subscription_id), Param::from(predecessor_id)],
    )
    .await?
    .is_some())
}

pub async fn restart_history(db: &Db, business_id: &str, id: &str) -> Result<Option<Row>, Error> {
    one(
        db,
        "SELECT restart_from_id, restart_origin_id, restart_pause_id, restart_checkout_url, restart_page_id, restart_page_check_at, restart_quote FROM plan_subscriptions
      WHERE account_id = tenancy.account_id() AND sub_account_id = $1 AND id = $2",
        &[Param::from(business_id), Param::from(id)],
    )
    .await
}

pub async fn keep_restart_quote(platform: Option<&Platform>, account_id: &str, business_id: &str, id: &str, offer: &Value) -> Result<Value, Error> {
    let Some(platform) = platform else { return Err(Error::other("The durable Client plan restart quote store is unavailable.")) };
    let (account_id, business_id, id, offer) = (account_id.to_owned(), business_id.to_owned(), id.to_owned(), offer.clone());
    platform
        .database
        .system(|db| async move {
            let row = one(
                &db,
                "INSERT INTO client_plan_restart_quotes (account_id,sub_account_id,subscription_id,quote)
    VALUES ($1,$2,$3,$4::jsonb) ON CONFLICT (account_id,sub_account_id,subscription_id)
    DO UPDATE SET subscription_id = excluded.subscription_id RETURNING quote",
                &[Param::from(account_id), Param::from(business_id), Param::from(id), Param::json(&offer)],
            )
            .await?;
            Ok(row.map_or(Value::Null, |r| r.value("quote")))
        })
        .await
}
