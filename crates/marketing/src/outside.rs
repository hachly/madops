// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::future::Future;

use madops_base::context::{Ctx, OutsideAgain, OutsideOptions};
use madops_base::error::Error;
use serde_json::{Value, json};

use crate::providers::Thrown;

pub fn again(kind: OutsideAgain) -> Option<OutsideOptions> {
    Some(OutsideOptions { limit_seconds: None, again: Ok(kind) })
}

pub fn never_again(reason: &str) -> Option<OutsideOptions> {
    Some(OutsideOptions { limit_seconds: None, again: Err(reason.to_owned()) })
}

pub async fn outside<F, Fut>(ctx: &Ctx, options: Option<OutsideOptions>, work: F) -> Result<Value, Error>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = Result<Value, Error>> + Send + 'static,
{
    ctx.services.outside(Box::new(move |_| Box::pin(work())), options).await
}

pub enum Answer {
    Got(Value),
    Threw(Thrown),
}

impl Answer {
    pub fn of(result: Result<Value, Thrown>) -> Self {
        match result {
            Ok(value) => Self::Got(value),
            Err(thrown) => Self::Threw(thrown),
        }
    }

    pub fn value(&self) -> Value {
        match self {
            Self::Got(value) => value.clone(),
            Self::Threw(thrown) => json!({ "ok": false, "reason": thrown.message }),
        }
    }
}

pub async fn answer_of<F>(ask: F) -> Answer
where
    F: std::future::Future<Output = Result<Value, Thrown>>,
{
    Answer::of(ask.await)
}
