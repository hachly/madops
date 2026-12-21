// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, OnceLock};

use madops_base::Platform;
use madops_base::error::Error;
use madops_base::record::attachments::FilePut;

#[derive(Default)]
pub struct Deps {
    platform: OnceLock<Platform>,
}

impl Deps {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn set(&self, platform: &Platform) {
        let _ = self.platform.set(platform.clone());
    }

    pub fn files(&self) -> Result<Arc<dyn FilePut>, Error> {
        self.platform.get().ok_or_else(|| Error::other("opportunities are not ready"))?.seams.get::<dyn FilePut>()
    }
}
