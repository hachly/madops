// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod asana;
mod basecamp;
mod connections;
mod dates;
mod discord;
mod events;
mod follow;
mod hub;
mod linear;
mod matches;
mod notion;
mod provider;
mod sentry;
mod slack;
#[cfg(feature = "harness")]
mod standin;
mod steps;
mod tokens;
mod tools;

use std::sync::{Arc, OnceLock};

use madops_base::Module;
use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::front::hosts::FrontFirst;
use madops_base::kit::{WorkApp, WorkAppEvents};
use madops_base::record::RecordUndoTarget;
use madops_base::record::hooks::{KindHooks, register_kind_hooks};
use madops_base::tool::{BoxFuture, Handler, handler};
use serde_json::Value;

use hub::Hub;
use provider::{About, Provider};
use steps::{Send, Step};

const UNHEARD_EVERY_MS: u64 = 3_600_000;

fn providers() -> Vec<Arc<dyn Provider>> {
    #[allow(unused_mut)]
    let mut providers: Vec<Arc<dyn Provider>> = vec![Arc::new(slack::Slack), Arc::new(sentry::Sentry), Arc::new(linear::Linear), Arc::new(notion::Notion), Arc::new(discord::Discord), Arc::new(asana::Asana), Arc::new(basecamp::Basecamp)];
    #[cfg(feature = "harness")]
    providers.extend(standin::asked_for());
    providers
}

type Replay = Arc<dyn Fn(Value, Ctx, Value) -> BoxFuture<Result<Value, Error>> + std::marker::Send + Sync>;

#[derive(Clone)]
struct Setup {
    provider: Arc<dyn Provider>,
    hub: Arc<OnceLock<Arc<Hub>>>,
}

impl Setup {
    fn about(&self) -> &'static About {
        self.provider.about()
    }

    fn hub(&self) -> Arc<Hub> {
        self.hub.get().expect("integrations is registered").clone()
    }

    fn bind<F, Fut>(&self, run: F) -> Handler
    where
        F: Fn(Arc<Hub>, Value, Ctx) -> Fut + std::marker::Send + Sync + 'static,
        Fut: Future<Output = Result<Value, Error>> + std::marker::Send + 'static,
    {
        let setup = self.clone();
        handler(move |input, ctx| run(setup.hub(), input, ctx))
    }

    fn check(&self) -> Handler {
        self.bind(|hub, input, ctx| steps::check(hub, "", input, ctx))
    }

    fn check_of(&self, step: &'static Step) -> Handler {
        self.bind(|hub, input, ctx| steps::check(hub, step.tool, input, ctx))
    }

    fn make(&self, step: &'static Step, send: fn(Value) -> Send) -> Handler {
        self.bind(move |hub, input, ctx| {
            let send = send(input.clone());
            steps::make(hub, step, input, ctx, send)
        })
    }

    fn replay(&self, step: &'static Step) -> Replay {
        let setup = self.clone();
        Arc::new(move |saved, ctx, _| Box::pin(steps::replay(setup.hub(), step, saved, ctx)))
    }
}

pub fn module() -> Module {
    let setups: Vec<Setup> = providers().into_iter().map(|provider| Setup { provider, hub: Arc::default() }).collect();
    let (routed, listening) = (setups.clone(), setups.clone());
    let tools: Vec<_> = setups.iter().flat_map(tools::all).collect();
    let mut module = Module::new("integrations");
    for setup in &setups {
        module = module.keyed::<dyn RecordUndoTarget>(hub::kind(setup.about().id), Arc::new(matches::MatchUndo));
    }
    let look = move |_platform| {
        let hubs: Vec<_> = listening.iter().map(Setup::hub).filter(|hub| hub.has_app() && hub.about.events.is_none()).collect();
        async move {
            for hub in &hubs {
                connections::look_after(hub).await?;
            }
            Ok(())
        }
    };
    #[cfg(feature = "harness")]
    {
        let look = look.clone();
        module = module.harness("unheard", move |platform, _input| {
            let looked = look(platform);
            async move { looked.await.map(|()| Value::Null) }
        });
    }
    module
        .tools(tools)
        .provide(move |platform| {
            for setup in &setups {
                let about = setup.about();
                register_kind_hooks(&hub::kind(about.id), KindHooks { merged: Some(matches::follow_company_merge(setup)), ..KindHooks::default() }, "");
                let hub = Arc::new(Hub::new(platform, setup.provider.clone()));
                platform.seams.add(Arc::new(WorkApp {
                    id: about.id,
                    name: about.name,
                    kind: tools::name(hub::kind(about.id)),
                    list: tools::name(format!("{}.connections.list", about.id)),
                    starts: setup.provider.starts(),
                    events: about.events.as_ref().map(|events| WorkAppEvents {
                        path: events::path(about.id),
                        signature: events.signed.header,
                        timestamp: events.signed.timestamp,
                        hands_secret: {
                            let provider = setup.provider.clone();
                            Arc::new(move |body| serde_json::from_slice(body).is_ok_and(|event| provider.hands_secret(&event)))
                        },
                    }),
                }));
                if let Some(events) = about.events.as_ref().filter(|_| hub.has_app()) {
                    platform.seams.add::<dyn FrontFirst>(Arc::new(events::Challenge { hub: hub.clone(), events }));
                }
                if let Some(front) = setup.provider.front(&hub).filter(|_| hub.has_app()) {
                    platform.seams.add(front);
                }
                let _ = setup.hub.set(hub);
            }
        })
        .worker("integrations.unheard", UNHEARD_EVERY_MS, look)
        .routes(move |platform| {
            let hubs: Vec<_> = routed.iter().map(Setup::hub).collect();
            let discord = hubs.iter().find(|hub| hub.about.id == "discord").cloned();
            hub::routes(platform, hubs).merge(discord::routes(platform, discord))
        })
}
