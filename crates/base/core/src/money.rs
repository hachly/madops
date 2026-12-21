// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::cell::Cell;
use std::future::{pending, poll_fn};
use std::sync::{Arc, RwLock};
use std::task::Poll;

use crate::db::Database;
use crate::error::{Error, ErrorCode, ToolError};
use crate::tool::BoxFuture;

pub type MoneyGate = Arc<dyn Fn() -> BoxFuture<()> + Send + Sync>;
pub type ChargeGate = Arc<dyn Fn() -> BoxFuture<Result<(), Error>> + Send + Sync>;

static GATE: RwLock<Option<ChargeGate>> = RwLock::new(None);

pub fn hold_money_calls_by(gate: Option<MoneyGate>) {
    hold_money_calls_by_result(gate.map(|gate| {
        Arc::new(move || {
            let check = gate();
            Box::pin(async move {
                check.await;
                Ok(())
            }) as BoxFuture<Result<(), Error>>
        }) as ChargeGate
    }));
}

pub fn hold_money_calls_by_result(gate: Option<ChargeGate>) {
    *GATE
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = gate;
}

pub fn charge_hold_gate(database: Database) -> ChargeGate {
    Arc::new(move || {
        let pool = database.migrator.clone();
        Box::pin(async move {
            let db = Database::borrow(&pool).await?;
            if db
                .query_opt("SELECT engine.charging_held() AS held", &[])
                .await?
                .and_then(|r| r.bool("held"))
                == Some(true)
            {
                let mut error = ToolError::new(
                    ErrorCode::OperationInProgress,
                    "Payments are paused. Nothing was charged, refunded or paid out. Try again later with the same operation_id.",
                );
                error.retry_after_seconds = Some(60);
                return Err(error.into());
            }
            Ok(())
        })
    })
}

pub async fn check() -> Result<(), Error> {
    let gate = GATE
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    if let Some(gate) = gate {
        gate().await?;
    }
    Ok(())
}

tokio::task_local! {
    static REFUSAL: Cell<Option<Error>>;
}

// A refusal must leave the handler before it can record an uncertain payment.
pub async fn guarded<T>(work: impl Future<Output = Result<T, Error>>) -> Result<T, Error> {
    let mut work = std::pin::pin!(work);
    REFUSAL
        .scope(
            Cell::new(None),
            poll_fn(|cx| {
                let result = work.as_mut().poll(cx);
                match REFUSAL.with(Cell::take) {
                    Some(error) => Poll::Ready(Err(error)),
                    None => result,
                }
            }),
        )
        .await
}

pub async fn refuse(error: Error) -> Error {
    let mut error = Some(error);
    if REFUSAL.try_with(|slot| slot.set(error.take())).is_ok() {
        pending().await
    } else {
        error.unwrap()
    }
}
