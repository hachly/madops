// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub mod ai_draft;
pub mod blocks;
pub mod blog_serve;
pub mod booking_block;
pub mod browser_scripts;
pub mod business_name;
pub mod chat_design;
pub mod components;
pub mod deps;
pub mod drawing;
pub mod editor_host;
pub mod embed;
pub mod executables;
pub mod form_assets;
pub mod form_host;
pub mod format;
pub mod forms;
pub mod git;
pub mod git_bundle;
pub mod gone;
pub mod hooks;
mod html;
pub mod import;
pub mod jsjson;
pub mod json5;
pub mod languages;
pub mod library;
pub mod new_project;
pub mod page_draft;
pub mod page_fields;
pub mod placeholders;
pub mod prop_labels;
pub mod review_embed;
pub mod rrule;
pub mod save;
pub mod schemas;
pub mod seo_files;
pub mod seo_site;
pub mod serve;
pub mod split_tests;
pub mod starters;
mod static_seo;
pub mod store;
pub mod store_serve;
pub mod tools;
pub mod url;
pub mod visitors;
pub mod warnings;
pub mod webinar_serve;
pub mod webinars;
pub mod zip;

use std::sync::Arc;

use madops_base::Platform;
use madops_base::front::erasing::{ERASE_EVERY_MS, Pass};
use madops_base::record::state::RecordUndoTarget;
use madops_base::seams::declared::sites::put_site_drawing;

fn harnessed(platform: &Platform) -> bool {
    #[cfg(feature = "harness")]
    if madops_base::harness::bridge(&platform.seams).is_some() {
        return true;
    }
    let _ = platform;
    false
}

#[cfg(feature = "harness")]
fn bridged_providers(platform: &Platform) {
    use madops_base::seams::declared::sites::{bridged::BridgedGit, put_git};
    use madops_base::seams::edge::{bridged::{BridgedDns, BridgedEdge}, put_edge, put_system_dns};
    use madops_base::seams::rooms::{bridged::BridgedRooms, put_live_rooms};
    let Some(bridge) = madops_base::harness::bridge(&platform.seams) else { return };
    put_edge(&platform.seams, Arc::new(BridgedEdge::new(bridge.clone(), None)));
    put_system_dns(&platform.seams, Arc::new(BridgedDns::new(bridge.clone())));
    put_live_rooms(&platform.seams, Arc::new(BridgedRooms::new(bridge.clone(), false)));
    const GIT_METHODS: [&str; 4] = ["create", "report", "revoke", "approvalUrl"];
    put_git(&platform.seams, "git", Arc::new(BridgedGit::new(bridge.clone(), &GIT_METHODS, None, None)));
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        let seams = platform.seams.clone();
        handle.spawn(async move {
            if let Ok(serde_json::Value::String(secret)) = madops_base::seams::networks::bridge::call(bridge.as_ref(), "fakes/git/signingSecret", vec![]).await {
                put_git(&seams, "git", Arc::new(BridgedGit::new(bridge, &GIT_METHODS, None, Some(secret))));
            }
        });
    }
}

fn transport(platform: &Platform) -> Arc<dyn drawing::Transport> {
    #[cfg(feature = "harness")]
    if let Some(bridge) = madops_base::harness::bridge(&platform.seams) {
        return Arc::new(drawing::Bridged { bridge });
    }
    let _ = platform;
    Arc::new(drawing::DenoChild::new())
}

pub fn module() -> madops_base::Module {
    let module = madops_base::Module::new("sites").provide(|platform| {
        let renderer = Arc::new(drawing::Renderer::new(transport(platform)));
        platform.seams.put::<drawing::Renderer>(renderer.clone());
        put_site_drawing(&platform.seams, renderer.clone());
        platform.seams.put::<deps::Deps>(Arc::new(deps::Deps::new(platform, renderer, harnessed(platform))));
        #[cfg(feature = "harness")]
        bridged_providers(platform);
        git::set_platform(platform);
        platform.seams.add::<dyn madops_base::permission::Source<madops_base::permission::AppInstall>>(git::link_apps(platform));
        let routing = serve::routing(platform);
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let _ = routing.load().await;
            });
        }
        platform.seams.add::<dyn madops_base::front::hosts::LiveHosts>(Arc::new(serve::SitesLive { platform: platform.clone() }));
        if let Some(deps) = platform.seams.find::<deps::Deps>() {
            let editor = Some((deps.sites_scheme.clone(), deps.editor_domain.clone()));
            platform.seams.add::<dyn madops_base::identity::ScopedCredentialLookup>(tools::editor::editor_credentials(platform, editor));
        }
        hooks::register_hooks();
        for (kind, target) in store::undo_targets(platform).into_iter().chain(forms::store::form_undo_targets(platform)).chain(tools::blocks::block_undo_targets()).chain(tools::split_tests::split_undo_targets(platform)).chain(tools::domains::domain_undo_targets()).chain(tools::share::share_undo_targets(platform)).chain(tools::tracking::tracking_undo_targets()).chain(tools::chat_widgets::widget_undo_targets()).chain(tools::analytics::analytics_undo_targets()).chain(tools::blog::post_undo_targets()).chain(tools::git::git_undo_targets()) {
            platform.add_keyed::<dyn RecordUndoTarget>(kind, target);
        }
        platform.add_keyed::<dyn RecordUndoTarget>(webinars::REGISTRANT_KIND, Arc::new(webinars::RegistrantTarget));
        madops_base::seams::declared::brands::put_portal_domains(&platform.seams, Arc::new(tools::domains::SitesPortalDomains(platform.clone())));
        for (kind, owner) in tools::submit::export_owners().into_iter().chain([forms::files::submission_files()]) {
            platform.add_keyed::<dyn madops_base::record::attachments::FileOwner>(kind, owner);
        }
    });
    let module = visitors::wire(tools::wire(module))
        .worker(tools::projects::TRASH_WORKER, ERASE_EVERY_MS, |platform| tools::projects::purge_due(platform, Pass::Worker))
        .routes(site_routes);
    #[cfg(feature = "harness")]
    let module = module.harness("code-run", |platform, input| async move {
        let runtime = madops_base::seams::code_runtime::code_runtime(&platform.seams).ok_or_else(|| madops_base::error::Error::other("No code runtime is registered: the code-runtime crate provides it"))?;
        drawing::run_code(runtime.as_ref(), &input).await
    })
    .harness("advance", |platform, _input| async move {
        tools::projects::purge_due(platform, Pass::Now).await.map(|()| serde_json::Value::Null)
    });
    module
}

const ALL_METHODS: [axum::http::Method; 6] = [axum::http::Method::GET, axum::http::Method::POST, axum::http::Method::PUT, axum::http::Method::PATCH, axum::http::Method::DELETE, axum::http::Method::OPTIONS];

fn site_routes(platform: &Platform) -> axum::Router {
    use madops_base::front::routes::{HostTest, routes};
    let Some(hosts) = serve::hosts(platform) else { return axum::Router::new() };
    let mut table = routes(platform);
    if !hosts.deps.former_domains.is_empty() {
        for method in ALL_METHODS {
            let (test, deps) = (hosts.deps.clone(), hosts.deps.clone());
            let host: HostTest = Arc::new(move |host| test.moved_host(host).is_some());
            table = table.on(method, "*", Some(host), move |request| {
                let target = request.url.host_str().and_then(|host| deps.moved_host(host));
                async move {
                    let Some(host) = target else { return serve::plain(404, "Not found.", &Vec::new()) };
                    let query = request.url.query().map(|q| format!("?{q}")).unwrap_or_default();
                    let location = format!("https://{host}{}{query}", request.url.path());
                    serve::respond(308, &serve::headers_of(&[("location", &location), ("cache-control", "public, max-age=60"), ("access-control-allow-origin", "*")]), None)
                }
            });
        }
    }
    for method in ALL_METHODS {
        let (test, serve) = (hosts.clone(), hosts.clone());
        let host: HostTest = Arc::new(move |host: &str| test.sites_matches(host));
        table = table.on(method.clone(), "*", Some(host), move |request| {
            let serve = serve.clone();
            async move { serve.sites_fetch(request).await }
        });
    }
    for method in ALL_METHODS {
        let (test, serve) = (hosts.clone(), hosts.clone());
        let host: HostTest = Arc::new(move |host: &str| test.previews_matches(host));
        table = table.on(method.clone(), "*", Some(host), move |request| {
            let serve = serve.clone();
            async move { serve.previews_fetch(request).await }
        });
    }
    let editor = Arc::new(editor_host::EditorHost { platform: platform.clone(), deps: hosts.deps.clone() });
    for method in ALL_METHODS {
        let (test, serve) = (editor.clone(), editor.clone());
        let host: HostTest = Arc::new(move |host: &str| test.matches(host));
        table = table.on(method.clone(), "*", Some(host), move |request| {
            let serve = serve.clone();
            async move { serve.fetch(request).await }
        });
    }
    let forms = Arc::new(form_host::FormHost::new(platform.clone(), hosts.deps.clone()));
    for method in ALL_METHODS {
        let (test, serve) = (forms.clone(), forms.clone());
        let host: HostTest = Arc::new(move |host: &str| test.matches(host));
        table = table.on(method.clone(), "*", Some(host), move |request| {
            let serve = serve.clone();
            async move { serve.fetch(request).await }
        });
    }
    let routing = serve::routing(platform);
    for method in ALL_METHODS {
        let (test, serve) = (routing.clone(), hosts.clone());
        let host: HostTest = Arc::new(move |host: &str| test.has(host));
        table = table.on(method.clone(), "*", Some(host), move |request| {
            let serve = serve.clone();
            async move { serve.domains_fetch(request).await }
        });
    }
    for path in review_embed::REVIEW_PATHS {
        for method in ALL_METHODS {
            let serve = hosts.reviews.clone();
            table = table.on(method.clone(), path, None, move |request| {
                let serve = serve.clone();
                async move { serve.fetch(request).await }
            });
        }
    }
    let hook_host = platform.settings().ok().and_then(|s| crate::url::parse(&s.hook_base)).map(|u| u.host).unwrap_or_default();
    for method in ALL_METHODS {
        let (expected, platform) = (hook_host.clone(), platform.clone());
        let host: HostTest = Arc::new(move |host: &str| host == expected);
        table = table.on(method.clone(), &format!("{}/:network", git::GIT_CALLBACK_PATH), Some(host), move |request| {
            let platform = platform.clone();
            async move { git::callback(&platform, request).await }
        });
    }
    for path in embed::TRACK_PATHS {
        for method in ALL_METHODS {
            let serve = hosts.clone();
            table = table.on(method.clone(), path, None, move |request| {
                let serve = serve.clone();
                async move { serve.tracking_fetch(request).await }
            });
        }
    }
    table.done()
}
