// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod connections;
mod events;
mod messages;
mod slack;
mod tools;

use std::sync::{Arc, OnceLock};

use madops_base::Module;
use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::front::hosts::FrontFirst;
use madops_base::tool::{Handler, handler};
use serde_json::Value;

use slack::Slack;

const PROVIDER: &str = "slack";
const KIND: &str = "slack-connection";
const TOKEN_PURPOSE: &str = "integrations.slack-token";

#[derive(Clone, Default)]
struct Setup(Arc<OnceLock<Arc<Slack>>>);

impl Setup {
    fn get(&self) -> Arc<Slack> {
        self.0.get().expect("integrations is registered").clone()
    }

    fn bind<F, Fut>(&self, run: F) -> Handler
    where
        F: Fn(Arc<Slack>, Value, Ctx) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Value, Error>> + Send + 'static,
    {
        let setup = self.clone();
        handler(move |input, ctx| run(setup.get(), input, ctx))
    }
}

pub fn module() -> Module {
    let setup = Setup::default();
    let routes = setup.clone();
    Module::new("integrations")
        .tools(tools::all(&setup))
        .provide(move |platform| {
            let slack = Arc::new(Slack::new(platform));
            if let Some(app) = &slack.app {
                platform.seams.add::<dyn FrontFirst>(Arc::new(events::Handshake {
                    secret: app.signing_secret.clone(),
                    clock: platform.clock.clone(),
                }));
            }
            let _ = setup.0.set(slack);
        })
        .routes(move |platform| slack::routes(platform, routes.get()))
}
