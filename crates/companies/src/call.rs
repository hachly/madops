// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{CallResult, Ctx, NestedCallOptions};
use madops_base::error::Error;
use serde_json::Value;

pub async fn call_or_fail(ctx: &Ctx, name: &str, input: Value, allowed: &[&str], key: Option<&str>) -> Result<Option<Value>, Error> {
    let result = match key {
        None => ctx.tools().call(name, input).await?,
        Some(key) => ctx.tools().call_with(name, input, NestedCallOptions { key: Some(key.to_owned()), ..NestedCallOptions::default() }).await?,
    };
    match result {
        CallResult::Ok { data, .. } => Ok(Some(data)),
        CallResult::Err(error) if allowed.contains(&error.code.as_str()) => Ok(None),
        CallResult::Err(error) => Err(error.into()),
    }
}
