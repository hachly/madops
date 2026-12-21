// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use madops_base::Platform;
use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::record::attachments::FilePut;
use madops_base::seams::declared::brands::brands;
use madops_base::shared::links::LinkHost;
use madops_base::tool::{Handler, Tool, handler};
use tokio::sync::OnceCell;

use crate::ledger::rehash_marked;

pub struct Deps {
    pub platform: Platform,
    pub hash_key: String,
    pub link_key: Vec<u8>,
    pub link_origin: String,
    neutral_links: bool,
    rehashed: OnceCell<()>,
}

impl Deps {
    pub fn new(platform: &Platform) -> Self {
        let harness = under_harness(platform);
        Self {
            platform: platform.clone(),
            hash_key: if harness {
                "harness-consent-destination-key".to_owned()
            } else {
                platform.key("consent-destinations").map(|key| URL_SAFE_NO_PAD.encode(key)).unwrap_or_default()
            },
            link_key: platform.key("consent-links").map(|key| key.to_vec()).unwrap_or_default(),
            link_origin: if harness { "https://links.mail.example.net".to_owned() } else { platform.settings().map(|s| s.link_origin.clone()).unwrap_or_default() },
            neutral_links: harness,
            rehashed: OnceCell::new(),
        }
    }

    pub async fn ready(&self) -> Result<(), Error> {
        if self.hash_key.len() < 16 {
            return Err(Error::other("Consent needs a destination hash key of at least 16 characters."));
        }
        self.rehashed.get_or_try_init(|| rehash_marked(&self.platform, &self.hash_key)).await?;
        Ok(())
    }

    pub fn link_host(&self) -> Option<Arc<dyn LinkHost>> {
        brands(&self.platform.seams).map(|b| b.link_host(self.neutral_links))
    }

    pub fn files(&self) -> Result<Arc<dyn FilePut>, Error> {
        self.platform.seams.get::<dyn FilePut>()
    }
}

#[cfg(feature = "harness")]
fn under_harness(platform: &Platform) -> bool {
    madops_base::harness::bridge(&platform.seams).is_some()
}

#[cfg(not(feature = "harness"))]
fn under_harness(_platform: &Platform) -> bool {
    false
}

pub fn deps_of(ctx: &Ctx) -> Result<Arc<Deps>, Error> {
    ctx.services.seams().get::<Deps>()
}

pub fn after_ready(tool: Tool) -> Tool {
    let inner: Handler = tool.handler.clone();
    Tool {
        handler: handler(move |input, ctx| {
            let inner = inner.clone();
            async move {
                deps_of(&ctx)?.ready().await?;
                inner(input, ctx).await
            }
        }),
        ..tool
    }
}
