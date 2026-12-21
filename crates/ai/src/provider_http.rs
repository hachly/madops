// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use futures::future::BoxFuture;
use madops_base::front::http_client::{FetchError, FetchOptions, Response, fetch};

pub type SendRequest = Arc<dyn Fn(String, FetchOptions) -> BoxFuture<'static, Result<Response, FetchError>> + Send + Sync>;

pub fn transport() -> SendRequest {
    Arc::new(|url, options| Box::pin(async move { fetch(&url, options).await }))
}
