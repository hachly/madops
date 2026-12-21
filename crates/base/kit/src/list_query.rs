// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base_core::error::ToolError;
use madops_base_core::tool::Handler;
use madops_base_schema::Schema;
use serde_json::Value;

pub fn with_query(input: Schema, field: &str) -> Schema {
    let words = input.field(field).cloned().unwrap_or_else(|| madops_base_schema::string().optional());
    input.extend([("query", words)])
}

pub fn query_as(field: &'static str, inner: Handler) -> Handler {
    Arc::new(move |mut input: Value, ctx| {
        let inner = inner.clone();
        if let Value::Object(given) = &mut input {
            if let Some(query) = given.shift_remove("query") {
                match given.get(field) {
                    Some(own) if !own.is_null() && !query.is_null() && *own != query => {
                        let message = format!("query and {field} are the same words: give one of them.");
                        return Box::pin(async move { Err(ToolError::invalid(message.clone()).with_field("query", &message).into()) });
                    }
                    Some(own) if !own.is_null() => {}
                    _ => {
                        given.insert(field.to_owned(), query);
                    }
                }
            }
        }
        inner(input, ctx)
    })
}
