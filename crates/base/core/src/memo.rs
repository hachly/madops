// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::any::Any;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::error::Error;

#[derive(Default)]
pub struct Memo(Mutex<HashMap<String, Arc<dyn Any + Send + Sync>>>);

impl Memo {
    pub async fn once<T, F>(&self, key: String, run: F) -> Result<T, Error>
    where
        T: Clone + Send + Sync + 'static,
        F: Future<Output = Result<T, Error>>,
    {
        let hit = self.0.lock().ok().and_then(|seen| seen.get(&key).and_then(|v| v.downcast_ref::<T>().cloned()));
        if let Some(value) = hit {
            return Ok(value);
        }
        let value = run.await?;
        if let Ok(mut seen) = self.0.lock() {
            seen.insert(key, Arc::new(value.clone()));
        }
        Ok(value)
    }
}
