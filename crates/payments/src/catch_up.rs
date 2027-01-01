// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::Platform;
use madops_base::error::Error;
use madops_base::front::log::report_error;
use madops_base::params;
use madops_base::seams::payment_providers::{DISPUTES_SHUT, PaymentProvider, ProviderError, ProviderEvent};
use serde_json::{Value, json};

use crate::common::{provider_error, sql_one, sql_rows};
use crate::deps::deps_in;
use crate::stripe::hand_on;
use crate::util::{b, st};

pub const WORKER: &str = "payments.catch-up";
pub const FIRST_MS: u64 = 15 * 60_000;
pub const EVERY_MS: u64 = 24 * 3_600_000;

pub const CAUGHT_UP: &str = "caughtUp";

const MISSED: &str = "SELECT CASE WHEN a.sub_account_id IS NOT NULL THEN EXISTS (
      SELECT 1 FROM payments.payments p
        LEFT JOIN payments.payment_disputes d ON d.sub_account_id = p.sub_account_id AND d.account_id = p.account_id AND d.payment_id = p.id AND d.dispute_id = $3
       WHERE p.account_id = a.account_id AND p.sub_account_id = a.sub_account_id AND p.payment_account_id = a.id AND p.provider_payment_id = $2 AND p.deleted_at IS NULL
         AND (d.stage IS NULL OR (d.stage = 'inquiry' AND $4 <> 'inquiry') OR (d.stage = 'created' AND $4 IN ('won', 'lost'))
           OR (d.stage = $4 AND d.answer_link IS NOT NULL AND ($5::text IS NULL OR d.answer_by IS DISTINCT FROM $6::timestamptz))))
    ELSE EXISTS (
      SELECT 1 FROM public.plan_payments p
       WHERE p.account_id = a.account_id AND p.payment_account_id = a.id AND p.provider_payment_id = $2 AND p.kind = 'paid')
    END AND NOT EXISTS (SELECT 1 FROM payments.events e WHERE e.account_id = a.account_id AND e.payment_account = a.id::text AND e.event_id = $7) AS missed
  FROM payments.accounts a WHERE a.id = $1";

async fn missed(platform: &Platform, account_id: &str, event: &ProviderEvent) -> Result<bool, Error> {
    let said = |key: &str| event.data.get(key).and_then(Value::as_str).map(str::to_owned);
    let (Some(payment), Some(dispute)) = (said("paymentId"), said("disputeId")) else { return Ok(false) };
    let stage = event.type_.trim_start_matches("dispute.").to_owned();
    let (link, by) = (said("answerLink"), said("answerBy"));
    let (account_id, id) = (account_id.to_owned(), event.id.clone());
    let found = platform
        .database
        .system(|db| async move { sql_one(&db, MISSED, params![account_id, payment, dispute, stage, crate::util::opt(link), crate::util::opt(by), id]).await })
        .await?;
    Ok(found.is_some_and(|row| b(&row, "missed")))
}

async fn disputes_of(platform: &Platform, provider: &dyn PaymentProvider, account: &Value) -> Result<bool, Error> {
    let (id, theirs) = (st(account, "id"), st(account, "provider_account_id"));
    let disputes = match provider.disputes(&theirs).await {
        Some(Ok(disputes)) => disputes,
        Some(Err(ProviderError::Refusal(refusal))) if refusal.message == DISPUTES_SHUT => {
            report_error(WORKER, &refusal.message);
            return Ok(false);
        }
        Some(Err(ProviderError::Refusal(refusal))) if !refusal.passes() => return Ok(true),
        Some(Err(error)) => return Err(provider_error(error)),
        None => return Ok(true),
    };
    for mut event in disputes {
        if !missed(platform, &id, &event).await? {
            continue;
        }
        event.data.insert(CAUGHT_UP.to_owned(), json!(true));
        let answer = hand_on(platform, provider, &id, &theirs, &event).await?;
        if !answer.status().is_success() {
            report_error(WORKER, &format!("{} of Payment account {id} was not applied: {}", event.id, answer.status()));
        }
    }
    Ok(true)
}

pub async fn catch_up(platform: Platform) -> Result<(), Error> {
    let sql = "SELECT id, provider, provider_account_id FROM payments.accounts WHERE status <> 'disconnected' AND deleted_at IS NULL ORDER BY random()";
    let mut closed = Vec::new();
    for account in platform.database.system(|db| async move { sql_rows(&db, sql, &[]).await }).await? {
        let id = st(&account, "provider");
        let Some(provider) = deps_in(&platform.seams)?.provider(&id).await?.filter(|_| !closed.contains(&id)) else { continue };
        match disputes_of(&platform, provider.as_ref(), &account).await {
            Ok(true) => {}
            Ok(false) => closed.push(id),
            Err(error) => report_error(WORKER, &error.to_string()),
        }
    }
    Ok(())
}
