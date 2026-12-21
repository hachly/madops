// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{Ctx, NestedCallOptions};
use madops_base::error::Error;
use serde_json::Value;

pub async fn call_tool(ctx: &Ctx, name: &str, input: Value, key: Option<&str>) -> Result<Value, Error> {
    let result = match key {
        None => ctx.tools().call(name, input).await?,
        Some(key) => ctx.tools().call_with(name, input, NestedCallOptions { key: Some(key.to_owned()), ..NestedCallOptions::default() }).await?,
    };
    Ok(result.into_result()?)
}
