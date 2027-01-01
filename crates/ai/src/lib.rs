// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub mod adapters;
pub mod agents;
pub mod assistant;
#[cfg(feature = "harness")]
pub mod bridged;
pub mod caps;
pub mod files;
pub mod gateway;
pub mod grounded_search;
mod holds;
pub mod items;
pub mod knowledge;
mod mcp;
pub mod models;
pub mod own_models;
pub mod ports;
mod provider_http;
pub mod refusals;
pub mod routines;
pub mod schemas;
pub mod shapes;
pub mod state;
pub mod tools;
pub mod voice;

use std::collections::BTreeMap;
use std::sync::Arc;

use madops_base::Platform;
use madops_base::record::attachments::FileOwner;
use madops_base::record::exports::export_owner;
use madops_base::record::hooks::MergedHook;
use madops_base::record::{KindHooks, RecordUndoTarget, register_kind_hooks};
use madops_base::seams::code_runtime::{Network, internet_network};
use madops_base::tool::{RoleAction, Tool};

use crate::gateway::{Gateway, GatewayOptions, default_models, default_own_models};
use crate::items::{LOG_EXPORT, item_undo_targets, line_kind};
use crate::ports::ModelPort;
use crate::state::{Ai, AiParts};

pub(crate) fn report_failure(source: &str, harness_source: &str, message: &str) {
    madops_base::front::log::report_error(source, message);
    #[cfg(feature = "harness")]
    madops_base::front::harness::unexpected(message, harness_source);
    #[cfg(not(feature = "harness"))]
    let _ = harness_source;
}

pub fn all_tools() -> Vec<Tool> {
    let mut tools = Vec::new();
    tools.extend(agents::actions::action_tools());
    tools.extend(agents::log::log_tools());
    tools.extend(agents::run::agent_run_tools());
    tools.extend(agents::runtime::runtime_tools());
    tools.extend(agents::tools::agent_tools());
    tools.extend(agents::answers::answers_tools());
    tools.extend(knowledge::tools::knowledge_tools());
    tools.extend(tools::assistant::assistant_tools());
    tools.extend(tools::connectors::connector_tools());
    tools.extend(tools::dispatch::dispatch_tools());
    tools.extend(tools::draft::draft_tools());
    tools.extend(tools::gateway::gateway_tools());
    tools.extend(tools::generate::generate_tools());
    tools.extend(tools::limits::limit_tools());
    tools.extend(tools::media::media_tools());
    tools.extend(tools::memory::memory_tools());
    tools.extend(tools::projects::project_tools());
    tools.extend(tools::routines::routine_tools());
    tools.extend(tools::search::search_tools());
    tools.extend(tools::settings::settings_tools());
    tools.extend(tools::skills::skill_tools());
    tools.push(files::open_file_tool());
    tools.extend(tools::usage::usage_tools());
    tools.extend(voice::tools::voice_tools());
    tools
}

fn gateway_options(provider: Arc<dyn ModelPort>, own_providers: BTreeMap<String, Arc<dyn ModelPort>>, first_wait_ms: u64, search: Option<Arc<dyn ports::GroundedSearchPort>>) -> GatewayOptions {
    GatewayOptions {
        provider,
        own_providers,
        models: default_models(),
        own_models: default_own_models(),
        calls_per_reply: 3,
        max_output_tokens: None,
        first_wait_ms,
        cache_ttl_ms: 24 * 60 * 60 * 1000,
        search,
    }
}

fn internet(platform: &Platform) -> Option<Arc<dyn Network>> {
    internet_network(&platform.seams).ok()
}

#[cfg(feature = "harness")]
fn harness_parts(platform: &Platform, bridge: Arc<dyn madops_base::harness::HarnessBridge>) -> AiParts {
    use crate::bridged::{BridgedModel, BridgedNetwork, BridgedRooms, BridgedSearch};
    let own: BTreeMap<String, Arc<dyn ModelPort>> =
        ["openai", "anthropic"].iter().map(|name| ((*name).to_owned(), Arc::new(BridgedModel::new(bridge.clone(), format!("fakes/ai/own/{name}"))) as Arc<dyn ModelPort>)).collect();
    let gateway = Gateway::new(gateway_options(Arc::new(BridgedModel::new(bridge.clone(), "fakes/ai/model")), own, 0, Some(Arc::new(BridgedSearch { bridge: bridge.clone() }))));
    let network: Arc<dyn Network> = Arc::new(BridgedNetwork::new(bridge.clone()));
    AiParts {
        gateway,
        network: Arc::new(move |_| Some(network.clone())),
        rooms: Some(Arc::new(BridgedRooms::new(platform, bridge.clone()))),
        room_login: Some(Arc::new(|room| madops_base::seams::declared::ai::room_sip_login(&[9u8; 32], room))),
    }
}

fn production_parts(platform: &Platform) -> AiParts {
    let own = adapters::direct::own_providers();
    let (local, search) = adapters::direct::installation(platform);
    let provider: Arc<dyn ModelPort> = Arc::new(adapters::EitherModel::new(platform.clone(), Arc::new(adapters::RelayModel::new(platform.clone())), local));
    let gateway = Gateway::new(gateway_options(provider, own, gateway::FIRST_WAIT_MS, search));
    let rooms: Option<Arc<dyn ports::RoomsPort>> = match voice::livekit::install(platform) {
        Ok(Some(live)) => Some(live),
        Ok(None) => voice::relay::rooms_secret(platform).ok().map(|secret| Arc::new(voice::relay::RelayRooms::new(platform.clone(), secret)) as Arc<dyn ports::RoomsPort>),
        Err(error) => {
            platform.seams.put(Arc::new(voice::livekit::SetupFailure(error)));
            None
        }
    };
    let room_login: Option<Arc<dyn Fn(&str) -> Option<madops_base::seams::declared::ai::SipLogin> + Send + Sync>> =
        platform.key("room-sip-logins").ok().map(|key| Arc::new(move |room: &str| madops_base::seams::declared::ai::room_sip_login(&key, room)) as Arc<dyn Fn(&str) -> Option<madops_base::seams::declared::ai::SipLogin> + Send + Sync>);
    AiParts { gateway, network: Arc::new(internet), rooms, room_login }
}

fn compose(platform: &Platform) -> AiParts {
    #[cfg(feature = "harness")]
    if let Some(bridge) = madops_base::harness::bridge(&platform.seams) {
        return harness_parts(platform, bridge);
    }
    production_parts(platform)
}

fn provide_prices(platform: &Platform) {
    #[cfg(feature = "harness")]
    if madops_base::harness::bridge(&platform.seams).is_some() {
        return;
    }
    if let Some(vertex) = madops_base::front::config::installed_config(&platform.seams).and_then(|config| config.vertex.clone()) {
        madops_base::seams::declared::wallet::put_own_supplier_rates(&platform.seams, Arc::new(models::GoogleModels::new(platform.clone(), &vertex.regions)));
    }
}

pub fn module() -> madops_base::Module {
    let mut module = madops_base::Module::new("ai").tools(all_tools()).provide(|platform| {
        for kind in ["chat", "chat-message", "preview", "project", "skill"] {
            register_kind_hooks(&line_kind(kind), KindHooks { private: true, ..KindHooks::default() }, "");
        }
        let merged: MergedHook = Arc::new(|ctx, place, merge| {
            Box::pin(async move { if merge.kind == "contact" { agents::tools::follow_contact_merge(&ctx, &place, &merge.merged_id, &merge.kept_id).await } else { Ok(()) } })
        });
        register_kind_hooks(agents::tools::CONTACT_SWITCH_KIND, KindHooks { merged: Some(merged), ..KindHooks::default() }, "");
        let parts = compose(platform);
        provide_prices(platform);
        let ai = Arc::new(Ai::new(platform.clone(), parts));
        madops_base::seams::declared::ai::put_ai_holds(&platform.seams, ai.clone());
        platform.seams.put(ai);
        state::hold_platform(platform);
        agents::principal::provide(platform);
        voice::provide::provide(platform);
    });
    module = module.routes(voice::livekit::routes).at_start("ai voice", |platform| async move {
        match platform.seams.find::<voice::livekit::SetupFailure>() {
            Some(failure) => Err(failure.0.clone()),
            None => Ok(()),
        }
    });
    module = module.worker("ai.agents", 100, |platform| async move { agents::runner::poll(&platform).await }).at_stop("ai.agents", agents::runner::stop);
    #[cfg(feature = "harness")]
    {
        module = module
            .at_start("ai harness", |platform| async move {
                if madops_base::harness::bridge(&platform.seams).is_some() {
                    tokio::spawn(async move {
                        loop {
                            if let Err(error) = agents::runner::poll(&platform).await {
                                report_failure("ai.agents", "ai.agents (runner)", &error.to_string());
                            }
                            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                        }
                    });
                }
                Ok(())
            })
            .harness("settle", |platform, _input| async move {
                agents::runner::drain(&platform).await?;
                Ok(serde_json::json!({}))
            })
            .harness("advance", |_platform, _input| async move { Ok(serde_json::json!({})) })
            .harness("restart", |_platform, _input| async move { Ok(serde_json::json!({})) });
    }
    let undo_targets = tools::settings::settings_undo_targets().into_iter().chain(tools::limits::limit_undo_targets()).chain(item_undo_targets()).chain(agents::tools::agent_undo_targets()).chain(tools::routines::routine_undo_targets()).chain(knowledge::tools::knowledge_undo_targets());
    module = module.keyed::<dyn FileOwner>(LOG_EXPORT, export_owner("ai", RoleAction::Export, Arc::new(agents::log::FindLogExport)));
    for (kind, target) in undo_targets {
        module = module.keyed::<dyn RecordUndoTarget>(kind, target);
    }
    module
}
