// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::Platform;
use madops_base::context::CallResult;
use madops_base::db::{Param, database_now};
use madops_base::error::Error;
use madops_base::json::iso_ms;
use madops_base::runtime::CallOptions;
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::Surface;
use serde_json::json;
use tokio::sync::Mutex;

const CONSUMER: &str = "snapshots.purchase-imports";
const COMPLETE_TOOL: &str = "snapshots.purchases.complete";
const STUCK_TOOL: &str = "snapshots.purchases.stuck";

struct Paid {
    event_id: String,
    seller: String,
    buyer: String,
    payment_id: String,
}

fn slice(text: &str, end: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= end {
        return text.to_owned();
    }
    String::from_utf16_lossy(&units[..end])
}

async fn run_once(platform: &Platform, started_at: i64, on_error: &(dyn Fn(String) + Send + Sync)) -> Result<(), Error> {
    let from = iso_ms(started_at);
    let events: Vec<Paid> = platform
        .database
        .system(|db| async move {
            Ok(db
                .query(
                    "SELECT e.event_id, e.account_id::text AS seller, e.data->>'buyerAccountId' AS buyer, e.data->>'providerPaymentId' AS payment_id
       FROM outbox_events e
      WHERE e.kind = 'business' AND e.event_type = 'payments.account-sale.paid' AND starts_with(e.data->>'reference', 'snapshot:') AND e.created_at >= $1
        AND NOT EXISTS (SELECT 1 FROM outbox_receipts r WHERE r.consumer = $2 AND r.event_id = e.event_id)
      ORDER BY e.created_at, e.seq LIMIT 50",
                    &[Param::from(from), Param::from(CONSUMER)],
                )
                .await?
                .iter()
                .map(|r| Paid { event_id: r.string("event_id"), seller: r.string("seller"), buyer: r.string("buyer"), payment_id: r.string("payment_id") })
                .collect())
        })
        .await?;
    for event in events {
        let input = json!({ "sellerAccountId": event.seller, "paymentId": event.payment_id });
        let tenant = TenantContext::new(event.buyer.clone(), None, Principal::new(PrincipalKind::System, "due-events"), 1);
        let mut call = CallOptions::new(tenant.clone(), Surface::Workflow);
        call.operation_id = Some(json!(format!("snapshot-purchase-{}", event.event_id)));
        if let CallResult::Err(error) = platform.runtime().run(COMPLETE_TOOL, input.clone(), call).await {
            let mut stuck = input.clone();
            stuck["reason"] = json!(slice(&error.message, 500));
            let mut call = CallOptions::new(tenant, Surface::Workflow);
            call.operation_id = Some(json!(format!("snapshot-purchase-stuck-{}", event.event_id)));
            if let CallResult::Err(problem) = platform.runtime().run(STUCK_TOOL, stuck, call).await {
                on_error(format!("{STUCK_TOOL} for payment {}: {}: {}", event.payment_id, problem.code.as_str(), problem.message));
            }
        }
        let (event_id, seller) = (event.event_id.clone(), event.seller.clone());
        platform
            .database
            .system(|db| async move {
                db.query(
                    "INSERT INTO outbox_receipts (consumer, event_id, account_id, sub_account_id) VALUES ($1, $2, $3, NULL) ON CONFLICT DO NOTHING",
                    &[Param::from(CONSUMER), Param::from(event_id), Param::from(seller)],
                )
                .await?;
                Ok(())
            })
            .await?;
    }
    Ok(())
}

#[derive(Clone, Default)]
pub struct PurchaseImports(Arc<Mutex<Option<i64>>>);

impl PurchaseImports {
    pub async fn pass(&self, platform: &Platform, on_error: &(dyn Fn(String) + Send + Sync)) {
        let mut started = self.0.lock().await;
        let at = match *started {
            Some(at) => at,
            None => match platform.database.system(|db| async move { Ok(database_now(&db).await?) }).await {
                Ok(now) => {
                    let at = now - 10 * 60_000;
                    *started = Some(at);
                    at
                }
                Err(error) => {
                    on_error(error.to_string());
                    return;
                }
            },
        };
        if let Err(error) = run_once(platform, at, on_error).await {
            on_error(error.to_string());
        }
    }
}

pub fn report(message: String) {
    madops_base::front::log::report_error(CONSUMER, &message);
}
