// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::sync::Arc;

use async_trait::async_trait;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder;
use hyper_util::service::TowerToHyperService;
use madops_base_core::clock::{SharedClock, SystemClock};
use madops_base_core::db::{Database, pool, pool_waiting};
use madops_base_core::error::Error;
use madops_base_identity::jwt::{KeyError, VerifyKey};
use madops_base_identity::provider::JsonObject;
use madops_base_identity::{OidcProvider, ProxyTrust, TrustedProxies, zitadel_keys};
use madops_base_runtime::{Module, Settings};
use madops_base_shared::js;
use serde_json::json;
use tower::Service;

use crate::compose::{ComposeOptions, FrontSetup, compose, start_workers};
use crate::config::{Config, Role, read_config};
use crate::log::Severity;
use crate::outside::check_outside;
use crate::sign_in::{SignIn, front_door, log_social_providers, sign_in_service};
use crate::raw_inbound::RawInbound;
use crate::web::{Analytics, WebOptions, page_connect_sources};

struct NoSignIn;

#[async_trait]
impl OidcProvider for NoSignIn {
    async fn key(&self, _issuer: &str, _header: &JsonObject) -> Result<VerifyKey, KeyError> {
        Err(KeyError::Failed(Error::other("no sign-in service on this server")))
    }
}

pub use madops_base_core::urls::{url_join, url_pathname};

fn href(text: &str, url: reqwest::Url) -> Option<String> {
    if url.scheme() != "file" {
        return Some(url.into());
    }
    let start = "file://".len() + url.host_str().unwrap_or_default().len();
    let end = start + url.path().len();
    let mut href: String = url.into();
    href.replace_range(start..end, &url_pathname(text)?);
    Some(href)
}

pub fn whatwg_url(text: &str) -> Option<madops_base_schema::ParsedUrl> {
    let url = reqwest::Url::parse(text).ok()?;
    let hostname = url.host_str().unwrap_or_default().to_owned();
    let protocol = format!("{}:", url.scheme());
    Some(madops_base_schema::ParsedUrl { href: href(text, url)?, protocol, hostname })
}

pub fn host_of(text: &str) -> Option<String> {
    let trimmed = js::to_lower(js::trim(text));
    let address = if trimmed.contains("://") { trimmed } else { format!("https://{trimmed}") };
    whatwg_url(&address).map(|u| u.hostname).filter(|h| !h.is_empty())
}

pub fn with_search_params(text: &str, set: &[(&str, &str)]) -> Option<String> {
    let mut url = reqwest::Url::parse(text).ok()?;
    if !set.is_empty() {
        let mut pairs: Vec<_> = url.query_pairs().into_owned().collect();
        for &(name, value) in set {
            let mut found = false;
            pairs.retain_mut(|(key, old)| {
                if key != name {
                    return true;
                }
                if found {
                    return false;
                }
                found = true;
                *old = value.to_owned();
                true
            });
            if !found {
                pairs.push((name.to_owned(), value.to_owned()));
            }
        }
        url.query_pairs_mut().clear().extend_pairs(pairs);
    }
    href(text, url)
}

pub fn url_host(text: &str) -> Option<String> {
    let url = reqwest::Url::parse(text).ok()?;
    let host = url.host_str().unwrap_or_default();
    Some(match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    })
}

fn info(message: &str, fields: serde_json::Value) {
    crate::log::log(Severity::Info, message, fields);
}

pub async fn run(modules: Vec<Module>) -> Result<(), Error> {
    if let Err(error) = start(modules).await {
        crate::log::report_error("startup", &error.to_string());
        std::process::exit(1);
    }
    Ok(())
}

fn pool_size(env: &BTreeMap<String, String>, name: &str, fallback: usize) -> usize {
    env.get(name).and_then(|v| crate::log::js_trim(v).parse::<usize>().ok()).unwrap_or(fallback)
}

fn raw_inbound_url(url: &str) -> String {
    let joiner = if url.contains('?') { '&' } else { '?' };
    format!("{url}{joiner}connect_timeout=1&options=-c%20statement_timeout%3D5000")
}

fn env_set(env: &BTreeMap<String, String>, name: &str) -> bool {
    env.get(name).is_some_and(|v| !v.is_empty())
}

fn install_module(config: &Config, #[cfg(feature = "harness")] bridge: Option<&crate::bridge::Bridge>) -> Module {
    #[allow(unused_mut)]
    let mut turnstile = config.turnstile.as_ref().map(|keys| madops_base_kit::create_turnstile(&keys.site_key, &keys.secret_key));
    #[cfg(feature = "harness")]
    if let Some(bridge) = bridge {
        turnstile = config.env("MADOS_HARNESS_TURNSTILE_SITE_KEY").filter(|key| !key.is_empty()).map(|site_key| {
            Arc::new(crate::bridge::BridgeTurnstile { bridge: bridge.clone(), site_key: site_key.to_owned() }) as Arc<dyn madops_base_kit::Turnstile>
        });
    }
    let setup_token_sha256 = config.setup_token_sha256.clone();
    let installed = Arc::new(crate::config::InstalledConfig(Arc::new(config.clone())));
    Module::new("install").provide(move |platform| {
        platform.set_setup_token_sha256(setup_token_sha256.clone());
        platform.seams.put(installed.clone());
        if let Some(turnstile) = &turnstile {
            platform.seams.put::<dyn madops_base_kit::Turnstile>(turnstile.clone());
        }
    })
}

fn journal_module(config: &Config, database: &Database) -> Result<Option<Module>, Error> {
    use madops_base_kit::journal::{JournalWriterOptions, create_journal_writer, file_journal_store, gcs_journal_store, metadata_token};
    let get = |name| config.env(name).filter(|s| !s.is_empty());
    let (recovery, third) = match (
        get("MADOS_JOURNAL_DIRECTORY"), get("MADOS_JOURNAL_THIRD_DIRECTORY"),
        get("MADOS_JOURNAL_BUCKET"), get("MADOS_JOURNAL_THIRD_BUCKET"),
    ) {
        (Some(a), Some(b), None, None) if a != b => (file_journal_store(a, "recovery")?, file_journal_store(b, "third")?),
        (None, None, Some(a), Some(b)) => (
            gcs_journal_store(a, metadata_token(), None, Some("recovery")),
            gcs_journal_store(b, metadata_token(), None, Some("third")),
        ),
        (None, None, _, _) => return Ok(None),
        _ => return Err(Error::other("Set two different recovery journal directories, or configure journal buckets.")),
    };
    let writer = Arc::new(create_journal_writer(JournalWriterOptions {
        migrator: database.migrator.clone(),
        recovery,
        third,
        cell: config.env("MADOS_CELL").unwrap_or(&config.environment).to_owned(),
        region: config.env("MADOS_REGION").unwrap_or("unknown").to_owned(),
        on_outage: Some(Arc::new(|error| crate::log::log(Severity::Error, "PAGE: neither recovery journal bucket takes entries; the cell holds marketing sends until it catches up", json!({ "error": error.to_string() })))),
        on_error: Some(Arc::new(|error| crate::log::report_error("journal", &error.to_string()))),
        flush_ms: None,
        heartbeat_ms: None,
    }));
    let flush = writer.clone();
    let start = writer.clone();
    let worker = matches!(config.role, Role::Worker | Role::All);
    Ok(Some(Module::new("journal")
        .provide(move |platform| platform.seams.put::<dyn madops_base_runtime::JournalFlush>(flush.clone()))
        .at_start("writer", move |_| {
            if worker {
                start.start();
            }
            std::future::ready(Ok(()))
        })
        .at_stop("writer", move |_| {
            let writer = writer.clone();
            async move {
                writer.stop().await;
                Ok(())
            }
        })))
}

struct Assembled {
    composed: crate::compose::Composed,
    database: Database,
    harnessed: bool,
}

async fn assemble(modules: Vec<Module>, config: &Config, env: &Arc<BTreeMap<String, String>>, version: &str, role: Role) -> Result<Assembled, Error> {
    let name = role.as_str();
    let db_error = |e: madops_base_core::db::DbError| Error::other(e.to_string());
    let database = Database {
        app: pool_waiting(&config.database.app, pool_size(env, "MADOS_DB_APP_POOL", 10), &format!("mados-{name}"), std::time::Duration::from_secs(10)).map_err(db_error)?,
        migrator: pool(&config.database.migrator, pool_size(env, "MADOS_DB_MIGRATOR_POOL", 6), &format!("mados-{name}-system")).map_err(db_error)?,
        side: pool(&config.database.app, pool_size(env, "MADOS_DB_SIDE_POOL", 3), &format!("mados-{name}-side")).map_err(db_error)?,
        health: pool(&config.database.app, 1, &format!("mados-{name}-health")).map_err(db_error)?,
    };
    let serves = role != Role::Worker;
    let raw = if serves {
        let raw_pool = pool_waiting(&raw_inbound_url(&config.database.migrator), 2, &format!("mados-{name}-raw-inbound"), std::time::Duration::from_secs(1)).map_err(db_error)?;
        RawInbound::new(Database::new(raw_pool.clone(), raw_pool.clone(), raw_pool), &config.hook_base)
    } else {
        None
    };
    let source = env.get("MADOS_SOURCE_URL").map(|s| crate::log::js_trim(s).to_owned()).filter(|s| !s.is_empty());

    #[cfg(feature = "harness")]
    let harness = if let Some(url) = env.get("MADOS_HARNESS_BRIDGE").filter(|b| !b.is_empty()) {
        let bridge = crate::bridge::Bridge::new(url);
        let fixtures = bridge.post("fixtures/definitions", &serde_json::json!({})).await?;
        Some(crate::compose::HarnessOptions { clock: Arc::new(crate::harness::HarnessClock::default()), bridge, fixtures })
    } else {
        None
    };
    #[cfg(feature = "harness")]
    let harnessed = harness.is_some();
    #[cfg(not(feature = "harness"))]
    let harnessed = false;

    #[allow(unused_mut)]
    let mut clock: SharedClock = Arc::new(SystemClock);
    #[allow(unused_mut)]
    let mut trust = ProxyTrust::socket_peer(TrustedProxies::parse(&config.trusted_proxies).map_err(Error::other)?, Some(false));
    #[cfg(feature = "harness")]
    if let Some(harness) = &harness {
        clock = harness.clock.clone();
        trust.forwarded_host = env.get("MADOS_HARNESS_FORWARDED_HOST").map(|value| value != "false");
    }

    let inbound = crate::inbound::inbound_from_env(env, &config.key("inbound-archive"))?.map(|archive| Arc::new(archive) as Arc<dyn madops_base_runtime::InboundArchive>);
    #[cfg(feature = "harness")]
    let inbound = match &harness {
        Some(harness) if env_set(env, "MADOS_HARNESS_INBOUND") => Some(Arc::new(harness.bridge.clone()) as Arc<dyn madops_base_runtime::InboundArchive>),
        _ => inbound,
    };
    let service = sign_in_service(config, &database, clock.clone())?;
    if let Some(service) = &service {
        if role == Role::Api || role == Role::All {
            log_social_providers(service, config);
        }
    }
    let door = service.as_ref().and_then(|service| front_door(config, &database, clock.clone(), service));
    #[allow(unused_mut)]
    let mut provider: Arc<dyn OidcProvider> = match (&service, &config.zitadel) {
        (Some(service), _) => service.keys.clone(),
        (None, Some(zitadel)) => Arc::new(zitadel_keys(&zitadel.url, None)?),
        (None, None) => Arc::new(NoSignIn),
    };
    #[cfg(feature = "harness")]
    if let Some(harness) = &harness {
        provider = Arc::new(crate::bridge::BridgeKeys(harness.bridge.clone()));
    }

    let editor = config.env("MADOS_EDITOR_DOMAIN").filter(|d| !d.is_empty()).map(|d| format!("https://{d}"));
    let origins = [Some(config.file_origin.clone()), config.pay_origin.clone(), Some(config.link_origin.clone()), Some(config.hook_base.clone()), config.preview_origin.clone(), editor.clone()];
    let fixed: BTreeSet<String> = [Some(config.file_origin.clone()), config.pay_origin.clone(), Some(config.link_origin.clone()), Some(config.hook_base.clone()), config.env("MADOS_MEDIA_ORIGIN").map(str::to_owned), config.preview_origin.clone(), editor, config.neutral_domain.as_ref().map(|domain| format!("https://{}", crate::shared_address::host_under(domain)))]
        .into_iter()
        .flatten()
        .filter_map(|origin| reqwest::Url::parse(&origin).ok().and_then(|u| u.host_str().map(str::to_lowercase)))
        .collect();
    let front = FrontSetup {
        serves,
        web: WebOptions {
            web_root: config.web_root.clone(),
            analytics: config.umami.as_ref().map(|u| Analytics { origin: u.origin.clone(), website_id: u.website_id.clone() }),
            connect: Some(page_connect_sources(&config.env, &origins)),
            signup_hosts: config.signup_hosts.clone(),
            turnstile_enabled: config.turnstile.is_some(),
        },
        app_hosts: config.app_hosts.clone(),
        tls: if config.edge { None } else { Some((TrustedProxies::parse(&config.trusted_proxies).map_err(Error::other)?, fixed)) },
        raw,
    };

    let mut modules = modules;
    #[cfg(feature = "harness")]
    let install = install_module(config, harness.as_ref().map(|h| &h.bridge));
    #[cfg(not(feature = "harness"))]
    let install = install_module(config);
    modules.insert(0, install);
    if let Some(journal) = journal_module(config, &database)? {
        modules.push(journal);
    }
    let composed = compose(
        modules,
        ComposeOptions {
            database: database.clone(),
            clock,
            env: env.clone(),
            provider,
            trust,
            role: name.to_owned(),
            version: version.to_owned(),
            source,
            mcp_host: config.mcp_host.clone(),
            mcp_moved_from: config.mcp_moved_from.clone(),
            app_move: crate::AppMove::new(&config.app_hosts, &config.app_moved_from),
            code_mode: false,
            link_key: config.key("tool-links").to_vec(),
            front,
            sign_in: SignIn { service, door, edge: config.edge },
            visitor_session_key: Some(config.key("visitor-sessions").to_vec()),
            inbound,
            keys: {
                let config = config.clone();
                #[cfg(feature = "harness")]
                let file_secret = config.env("MADOPS_HARNESS_FILE_SECRET")
                    .filter(|value| harnessed && !value.is_empty())
                    .map(serde_json::from_str::<[u8; 32]>)
                    .transpose()?;
                Arc::new(move |purpose: &str| {
                    #[cfg(feature = "harness")]
                    if purpose == "file-links" && let Some(secret) = file_secret {
                        return secret;
                    }
                    config.key(purpose)
                })
            },
            settings: Settings {
                neutral_domain: config.neutral_domain.clone(),
                hook_base: config.hook_base.clone(),
                file_origin: config.file_origin.clone(),
                link_origin: config.link_origin.clone(),
                app_hosts: config.app_hosts.clone(),
                signup_hosts: config.signup_hosts.clone(),
                mcp_host: config.mcp_host.clone(),
                self_hosted: config.self_hosted,
                scripts_domain: config.env("MADOS_SCRIPTS_DOMAIN").map(|d| madops_base_shared::js::to_lower(crate::log::js_trim(d))).filter(|d| !d.is_empty()).or_else(|| config.neutral_domain.as_ref().map(|n| format!("scripts.{n}"))),
                billing_off: config.billing_off,
            },
            #[cfg(feature = "harness")]
            harness,
        },
    )?;
    madops_base_runtime::sync_tool_rights(&database, &composed.registry).await?;
    crate::compose::run_start_hooks(&composed).await?;
    Ok(Assembled { composed, database, harnessed })
}

async fn start(modules: Vec<Module>) -> Result<(), Error> {
    madops_base_shared::words::need_texts();
    madops_base_schema::use_url_parser(whatwg_url);
    let first = std::env::args().nth(1);
    #[cfg(feature = "harness")]
    if first.as_deref() == Some("contracts") {
        return crate::harness::contracts::contracts(modules);
    }
    if first.as_deref() == Some("catalogue") {
        let mut modules = modules;
        let tools = crate::compose::take_tools(&mut modules, Arc::new(SystemClock), Arc::new(|_, input| input.clone()));
        let registry = madops_base_runtime::Registry::checked(tools, &madops_base_kit::guarded_tools).map_err(Error::other)?;
        for tool in registry.tools() {
            let entry = json!({
                "name": tool.name,
                "title": tool.title,
                "description": tool.description,
                "core": tool.mcp_core,
                "method": crate::rest_route(tool).method.as_str(),
                "undoable": matches!(tool.undo, madops_base_core::tool::UndoRule::Tool { .. }),
                "changedBack": tool.changed_back().is_some(),
                "input": madops_base_kit::input_json_schema(tool),
                "output": madops_base_kit::output_json_schema(tool),
            });
            println!("{entry}");
        }
        return Ok(());
    }
    if first.as_deref() == Some("mcp-tools") {
        let Some(host) = std::env::args().nth(2) else { return Err(Error::other("usage: madops-server mcp-tools <MCP host>")) };
        let mut modules = modules;
        let tools = crate::compose::take_tools(&mut modules, Arc::new(SystemClock), Arc::new(|_, input| input.clone()));
        let registry = madops_base_runtime::Registry::checked(tools, &madops_base_kit::guarded_tools).map_err(Error::other)?;
        println!("{}", crate::mcp_page::mcp_page(&registry, &host));
        return Ok(());
    }
    if first.as_deref() == Some("inbound-replay") {
        let env: Arc<BTreeMap<String, String>> = Arc::new(std::env::vars().collect());
        let config = read_config(env.clone(), Role::Api)?;
        let version = env.get("MADOS_VERSION").cloned().unwrap_or_else(|| "dev".into());
        let assembled = assemble(modules, &config, &env, &version, Role::Api).await?;
        let args: Vec<String> = std::env::args().skip(2).collect();
        let code = inbound_replay(&assembled.composed, &config, &args).await;
        crate::compose::run_stop_hooks(&assembled.composed).await;
        let code = code?;
        drop(assembled);
        std::process::exit(code);
    }
    if first.as_deref() == Some("secrets") && std::env::args().nth(2).as_deref() == Some("rewrap") {
        let config = read_config(Arc::new(std::env::vars().collect()), Role::Migrate)?;
        let rewrapped = crate::migrate::rewrap_secrets(&config.database.migrator).await?;
        println!("{}", json!({ "rewrapped": rewrapped }));
        return Ok(());
    }
    let Some(role) = first.as_deref().and_then(Role::of) else {
        return Err(Error::other(format!("usage: madops-server <{}>", Role::ALL.map(Role::as_str).join("|"))));
    };
    crate::log::log_as(role.as_str());
    let env: Arc<BTreeMap<String, String>> = Arc::new(std::env::vars().collect());
    let config = read_config(env.clone(), role)?;
    let version = env.get("MADOS_VERSION").cloned().unwrap_or_else(|| "dev".into());
    if env.contains_key("K_SERVICE") {
        check_outside(env.get("MADOS_OUTSIDE_CHECK_HOST").filter(|h| !h.is_empty()).map_or("www.cloudflare.com", String::as_str)).await;
    }
    if role == Role::Migrate || (env.get("MADOS_MIGRATE_ON_START").is_some_and(|v| v == "1") && role != Role::Worker) {
        let started = std::time::Instant::now();
        let report = crate::migrate::migrate(&config).await?;
        let mut fields = report.fields();
        fields["ms"] = json!(started.elapsed().as_millis() as u64);
        fields["version"] = json!(version);
        info("migrated", fields);
        if role == Role::Migrate {
            let install_host = config.app_hosts.first().map(|h| crate::log::js_trim(h).to_lowercase()).unwrap_or_default();
            let host_missing = !install_host.is_empty() && crate::migrate::install_host_missing(&config.database.migrator, &install_host).await?;
            let agency = env_set(&env, "MADOS_FIRST_RUN_AGENCY");
            let operator = env_set(&env, "MADOS_FIRST_OPERATOR_EMAIL");
            if agency || operator || host_missing {
                let assembled = assemble(modules, &config, &env, &version, Role::Api).await?;
                let composed = &assembled.composed;
                if agency {
                    info("first run", json!({ "outcome": crate::first_run::first_run(composed, &config).await? }));
                }
                if operator {
                    info("first operator", crate::first_operator::first_operator(composed, &config).await?);
                }
                if host_missing {
                    crate::install::ensure_install(composed, &install_host).await?;
                    info("install host", json!({ "host": install_host, "outcome": "answers" }));
                }
                crate::compose::run_stop_hooks(composed).await;
            }
            if let Some(fingerprint) = env.get("MADOS_MIGRATED").filter(|f| !f.is_empty()) {
                crate::migrate::record_migrated(&config.database.migrator, fingerprint, &version).await?;
                info("recorded migration state", json!({ "fingerprint": fingerprint }));
            }
            return Ok(());
        }
    }
    if !(config.port.fract() == 0.0 && (0.0..=65535.0).contains(&config.port)) {
        return Err(Error::other("Invalid HTTP port"));
    }
    let port = config.port as u16;

    let started = std::time::Instant::now();
    let name = role.as_str();
    let Assembled { composed, database, harnessed } = assemble(modules, &config, &env, &version, role).await?;
    info("composed", json!({ "role": name, "tools": composed.registry.tools().len(), "ms": started.elapsed().as_millis() as u64, "version": version }));
    let runs_worker = role == Role::Worker || role == Role::All;
    let worker = if runs_worker && !harnessed { Some(start_worker(&composed, &database)) } else { None };
    if !harnessed {
        crate::compose::start_every_role(&composed);
    }
    #[cfg(feature = "harness")]
    if harnessed {
        crate::compose::start_fixture_workers(&composed);
    }
    #[cfg(feature = "harness")]
    let _harness_sweep = harnessed.then(|| madops_base_kit::schedule_operation_sweep(database.migrator.clone(), None, Some(Arc::new(|error: &Error| crate::harness::unexpected(&error.to_string(), "operations.sweep")))));
    let mut listener = tokio::net::TcpListener::bind(("0.0.0.0", port)).await.map_err(|e| Error::other(format!("cannot listen on port {port}: {e}")))?;
    let bound = listener.local_addr().map_err(|e| Error::other(e.to_string()))?.port();
    info("listening", json!({ "role": name, "port": bound, "worker": runs_worker }));
    let mut app = composed.front.clone().router().into_make_service_with_connect_info::<SocketAddr>();
    let mut builder = Builder::new(TokioExecutor::new());
    builder.http1().max_headers(2000);
    if !harnessed {
        builder.http1().max_buf_size(16 * 1024);
    }
    let (stop, _) = tokio::sync::watch::channel(());
    let mut signal = std::pin::pin!(shutdown());
    let signal = loop {
        let (stream, peer) = tokio::select! {
            signal = &mut signal => break signal,
            accepted = axum::serve::Listener::accept(&mut listener) => accepted,
        };
        let Ok(service) = app.call(peer).await;
        let connection = builder.serve_connection_with_upgrades(TokioIo::new(stream), TowerToHyperService::new(service)).into_owned();
        let mut stopping = stop.subscribe();
        tokio::spawn(async move {
            tokio::pin!(connection);
            tokio::select! {
                _ = &mut connection => (),
                _ = stopping.changed() => {
                    connection.as_mut().graceful_shutdown();
                    let _ = connection.await;
                }
            }
        });
    };
    drop(listener);
    info("stopping", json!({ "signal": signal }));
    let _ = stop.send(());
    let _ = tokio::time::timeout(std::time::Duration::from_millis(8_000), stop.closed()).await;
    if let Some(worker) = worker {
        worker.stop();
    }
    crate::compose::run_stop_hooks(&composed).await;
    std::process::exit(0);
}

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    let at = args.iter().position(|a| *a == format!("--{name}"))?;
    args.get(at + 1).map(String::as_str)
}

async fn inbound_replay(composed: &crate::compose::Composed, config: &Config, args: &[String]) -> Result<i32, Error> {
    let Some(since) = madops_base_core::js::date_parse(flag(args, "since").unwrap_or("")) else {
        return Err(Error::other("usage: madops-server inbound-replay --since <ISO time>"));
    };
    let env = &config.env;
    let Some(topic) = env.get("MADOS_INBOUND_TOPIC").filter(|t| !t.is_empty()) else { return Err(Error::other("MADOS_INBOUND_TOPIC names no topic: nothing was kept")) };
    if crate::inbound::inbound_from_env(env, &config.key("inbound-archive"))?.is_none() {
        return Err(Error::other("MADOS_INBOUND_TOPIC names no topic: nothing was kept"));
    }
    let emulator = env.get("MADOS_INBOUND_ENDPOINT");
    let token = env.get("GOOGLE_OAUTH_ACCESS_TOKEN").cloned();
    if emulator.is_none_or(String::is_empty) && token.as_deref().is_none_or(str::is_empty) {
        return Err(Error::other("GOOGLE_OAUTH_ACCESS_TOKEN: on-call's token reads the topic"));
    }
    let region = env.get("MADOS_RECOVERY_REGION").map_or("", String::as_str);
    let endpoint = match emulator {
        Some(emulator) => emulator.clone(),
        None => crate::inbound::regional_pubsub_endpoint(region)?,
    };
    let token: Option<madops_base_kit::journal::TokenSource> = if emulator.is_some_and(|e| !e.is_empty()) {
        None
    } else {
        let token = token.unwrap_or_default();
        Some(Arc::new(move || {
            let token = token.clone();
            Box::pin(async move { Ok(token) })
        }))
    };
    let runtime = composed.platform.runtime().clone();
    let take: crate::inbound::Take = Arc::new(move |message: serde_json::Value| {
        let runtime = runtime.clone();
        Box::pin(async move {
            use crate::inbound::ReplayOutcome;
            Ok(match runtime.receive_kept(&message).await {
                madops_base_core::context::CallResult::Ok { operation, .. } => {
                    if operation.is_some_and(|o| o.replayed) { ReplayOutcome::Skipped } else { ReplayOutcome::Replayed }
                }
                madops_base_core::context::CallResult::Err(error) => {
                    let code = serde_json::to_value(error.code).ok().and_then(|c| c.as_str().map(str::to_owned)).unwrap_or_default();
                    match code.as_str() {
                        "unauthenticated" => ReplayOutcome::Refused,
                        "internal" | "quota_exceeded" | "operation_in_progress" => {
                            let mut fields = serde_json::Map::new();
                            if let Some(id) = message.get("messageId") {
                                fields.insert("messageId".into(), id.clone());
                            }
                            eprintln!("{}", crate::log::error_line("a kept inbound event failed", Some(&madops_base_core::json::stringify(&error.body())), None, fields));
                            ReplayOutcome::Failed
                        }
                        _ => ReplayOutcome::Rejected,
                    }
                }
            })
        })
    });
    let result = crate::inbound::replay_kept_inbound(crate::inbound::ReplayOptions {
        pubsub: crate::inbound::Pubsub { topic: topic.clone(), endpoint, token, timeout_ms: None },
        since_iso: madops_base_core::json::iso_ms(since),
        take,
        subscription: None,
        idle_pulls: None,
        on_progress: Some(Arc::new(|sofar: &crate::inbound::InboundReplayResult| {
            eprintln!("{}", madops_base_core::json::stringify(&json!({ "severity": "INFO", "message": "inbound replay", "replayed": sofar.replayed, "skipped": sofar.skipped, "refused": sofar.refused, "rejected": sofar.rejected, "failed": sofar.failed, "newest": sofar.newest })));
        })),
    })
    .await?;
    println!("{}", madops_base_core::json::stringify(&json!({ "replayed": result.replayed, "skipped": result.skipped, "refused": result.refused, "rejected": result.rejected, "failed": result.failed, "newest": result.newest })));
    Ok(if result.failed > 0 { 3 } else { 0 })
}

pub struct RunningWorker {
    sweep: madops_base_kit::OperationSweep,
    signals: crate::signals::Signals,
}

impl RunningWorker {
    pub fn stop(self) {
        self.signals.stop();
        drop(self.sweep);
    }
}

pub fn start_worker(composed: &crate::compose::Composed, database: &Database) -> RunningWorker {
    start_workers(composed);
    let sweep = madops_base_kit::schedule_operation_sweep(database.migrator.clone(), None, Some(Arc::new(|error: &Error| crate::log::report_error("operations sweep", &error.to_string()))));
    let signals = crate::signals::start_signals(database.clone(), composed.failures.clone(), None);
    RunningWorker { sweep, signals }
}

pub fn key(seed: &[u8], purpose: &str) -> [u8; 32] {
    use hmac::{Hmac, KeyInit, Mac};
    type HmacSha256 = Hmac<sha2::Sha256>;
    let mut extract = <HmacSha256 as KeyInit>::new_from_slice(&[0u8; 32]).expect("hmac takes any key");
    extract.update(seed);
    let prk = extract.finalize().into_bytes();
    let mut expand = <HmacSha256 as KeyInit>::new_from_slice(&prk).expect("hmac takes any key");
    expand.update(format!("mados:{purpose}").as_bytes());
    expand.update(&[1]);
    expand.finalize().into_bytes().into()
}

async fn shutdown() -> &'static str {
    let terminate = async {
        if let Ok(mut signal) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            signal.recv().await;
        }
    };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => "SIGINT",
        () = terminate => "SIGTERM",
    }
}
