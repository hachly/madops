// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::{Module, Platform};

pub mod funnels;
pub mod http;
pub mod hubspot;
pub mod port;

use port::{ImportSource, ImportSources};

pub fn import_sources_over(platform: &Platform) -> ImportSources {
    let all: Vec<Arc<dyn ImportSource>> = vec![Arc::new(funnels::funnel_crm_source(platform.clone())), Arc::new(hubspot::hubspot_source(platform.clone()))];
    all.into_iter().map(|source| (source.name().to_owned(), source)).collect()
}

struct Held(ImportSources);

pub fn sources_of(platform: &Platform) -> ImportSources {
    if let Some(held) = platform.seams.find::<Held>() {
        return held.0.clone();
    }
    #[cfg(feature = "harness")]
    if let Some(bridge) = madops_base::harness::bridge(&platform.seams) {
        return bridged::sources(bridge);
    }
    let made = import_sources_over(platform);
    platform.seams.put(Arc::new(Held(made.clone())));
    made
}

#[cfg(feature = "harness")]
mod bridged {
    use std::sync::Arc;

    use async_trait::async_trait;
    use madops_base::error::Error;
    use madops_base::harness::HarnessBridge;
    use madops_base::seams::networks::bridge::{Thrown, call};
    use serde_json::{Value, json};

    use super::port::{ImportSource, ImportSources, SOURCES, SourceError};

    struct Bridged {
        name: &'static str,
        bridge: Arc<dyn HarnessBridge>,
    }

    pub fn sources(bridge: Arc<dyn HarnessBridge>) -> ImportSources {
        SOURCES.iter().map(|name| ((*name).to_owned(), Arc::new(Bridged { name, bridge: bridge.clone() }) as Arc<dyn ImportSource>)).collect()
    }

    fn failed(thrown: Thrown) -> SourceError {
        if thrown.is("SourceUnavailable") {
            let retry_after_ms = thrown.fields.get("retryAfterMs").and_then(Value::as_f64).map_or(60_000, |ms| ms as i64);
            return SourceError::Unavailable { message: thrown.message, retry_after_ms };
        }
        if thrown.is("SourceRefusal") {
            return SourceError::Refusal(thrown.message);
        }
        SourceError::Other(Error::other(thrown.message))
    }

    impl Bridged {
        async fn ask(&self, method: &str, args: Vec<Value>) -> Result<Value, SourceError> {
            call(self.bridge.as_ref(), &format!("fakes/importSources/{}/{method}", self.name), args).await.map_err(failed)
        }
    }

    #[async_trait]
    impl ImportSource for Bridged {
        fn name(&self) -> &'static str {
            self.name
        }

        async fn connect(&self, credential: &Value) -> Result<Value, SourceError> {
            self.ask("connect", vec![credential.clone()]).await
        }

        async fn setup(&self, credential: &Value) -> Result<Value, SourceError> {
            self.ask("setup", vec![credential.clone()]).await
        }

        async fn page(&self, credential: &Value, kind: &str, cursor: Option<&str>) -> Result<Value, SourceError> {
            self.ask("page", vec![credential.clone(), json!(kind), json!(cursor)]).await
        }
    }
}

pub fn wire(module: Module) -> Module {
    module
}
