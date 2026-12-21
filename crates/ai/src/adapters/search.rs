// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use madops_base::seams::{
    Seams,
    declared::platform::{RelayProvider, relay_link},
};
use madops_base::shared::js::trim;
use madops_base::{error::Error, z};
use serde_json::{Value, json};

use super::direct::Direct;
use super::prompt::Names;
use crate::gateway::DEFAULT_TEXT_MODEL;
use crate::ports::{GroundedSearchPort, GroundingUsage, ModelRequest};

pub(super) struct Search {
    pub model: Arc<Direct>,
    pub region: String,
    pub seams: Seams,
}

fn metadata() -> z::Schema {
    let source = z::object([("uri", z::url_with(Some("^https?$"), None)), ("title", z::string().nullish())]).strip();
    let segment = z::object([
        ("startIndex", z::int().nonnegative().nullish()),
        ("endIndex", z::int().nonnegative().nullish()),
        ("text", z::string().nullish()),
    ])
    .strip();
    let support = z::object([
        ("segment", segment.nullish()),
        ("groundingChunkIndices", z::array(z::int().nonnegative()).nullish()),
    ])
    .strip();
    z::object([
        ("groundingChunks", z::array(z::object([("web", source)]).strip()).min(1)),
        ("groundingSupports", z::array(support).nullish()),
        ("webSearchQueries", z::array(z::string()).min(1)),
        ("searchEntryPoint", z::object([("renderedContent", z::string().min(1))]).strip()),
    ])
    .strip()
}

#[async_trait]
impl GroundedSearchPort for Search {
    fn provider(&self) -> String {
        "vertex".into()
    }
    async fn answer(&self, query: &str, timeout: Duration) -> Result<(Value, Option<GroundingUsage>), Error> {
        if relay_link(&self.seams).is_some_and(|link| link.uses(RelayProvider::Ai)) {
            return Err(Error::other("Grounded search requires this installation’s own Vertex connection."));
        }
        let req = ModelRequest {
            region: self.region.clone(),
            model: DEFAULT_TEXT_MODEL.into(),
            ..Default::default()
        };
        let payload = json!({"generationConfig":{"thinkingConfig":{"thinkingLevel":"low"}},"contents":[{"role":"user","parts":[{"text":query}]}],"tools":[{"googleSearch":{}}]});
        let result = tokio::time::timeout(timeout, self.model.gemini(&req, payload, &Names::default()))
            .await
            .map_err(|_| Error::other("The operation was aborted due to timeout"))?
            .map_err(|e| Error::other(e.message))?;
        let grounding = metadata()
            .parse(&result.grounding)
            .ok()
            .filter(|_| !trim(&result.text).is_empty())
            .ok_or_else(|| Error::other("The search returned no attributed answer."))?;
        let usage = GroundingUsage {
            model: Some(req.model),
            region: Some(req.region),
            input_tokens: result.usage.input,
            output_tokens: result.usage.output,
            cached_input_tokens: result.usage.cached,
        };
        Ok((json!({"text":result.text,"grounding":grounding}), Some(usage)))
    }
}
