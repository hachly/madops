// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use madops_base_core::clock::SharedClock;
use madops_base_core::db::Database;
use madops_base_core::error::Error;
use madops_base_core::permission::{
    AgentGrant, ApprovalSource, AppInstall, CarriedKinds, GrantSpends, ImportJob, LiveAgent, MemberAccess, ModuleSwitches, OperatorAccess, OperatorSource, PrincipalSources, SendLimitSource, Source,
    WorkflowAiStep, WorkflowIdentity, WriteHolds, published_workflows,
};
use madops_base_core::seams::Seams;
use madops_base_core::tenant::TenantContext;
use madops_base_identity::authenticate::{GrantByIdQuery, GrantQuery, KeyHomes, MemberQuery, PortalMember, SessionsFrom};
use madops_base_identity::{AuthenticateOptions, CredentialLookup, Grant, GrantLookup, MemberLookup, OidcProvider, ProxyTrust, ScopedCredentialLookup, create_authenticate};
use madops_base_roles::check::{PermissionCheckOptions, create_permission_check};
use madops_base_runtime::module::DelayedWorker;
#[cfg(not(feature = "harness"))]
use madops_base_runtime::operations::PostgresOperationStore;
use madops_base_runtime::{ComputedIncludes, HarnessHook, JournalFlush, KeyOf, Module, Platform, Registry, Runtime, RuntimeOptions, Settings, Worker};

use crate::hosts::{FrontFirst, Hosts};
use crate::raw_inbound::RawInbound;
use crate::routes::{FrontHandle, RouteTable};
use crate::signals::Failures;
use crate::web::{Web, WebOptions};
use crate::{Front, FrontOptions, FrontParts, TlsAsk};

pub struct FrontSetup {
    pub serves: bool,
    pub web: WebOptions,
    pub app_hosts: Vec<String>,
    pub tls: Option<(madops_base_identity::TrustedProxies, std::collections::BTreeSet<String>)>,
    pub raw: Option<RawInbound>,
}

impl Default for FrontSetup {
    fn default() -> Self {
        Self { serves: true, web: WebOptions::default(), app_hosts: Vec::new(), tls: None, raw: None }
    }
}

pub struct ComposeOptions {
    pub database: Database,
    pub clock: SharedClock,
    pub env: Arc<BTreeMap<String, String>>,
    pub provider: Arc<dyn OidcProvider>,
    pub trust: ProxyTrust,
    pub role: String,
    pub version: String,
    pub source: Option<String>,
    pub mcp_host: Option<String>,
    pub mcp_moved_from: Vec<String>,
    pub app_move: Option<crate::AppMove>,
    pub code_mode: bool,
    pub link_key: Vec<u8>,
    pub front: FrontSetup,
    pub sign_in: crate::sign_in::SignIn,
    pub visitor_session_key: Option<Vec<u8>>,
    pub inbound: Option<Arc<dyn madops_base_runtime::InboundArchive>>,
    pub keys: KeyOf,
    pub settings: Settings,
    #[cfg(feature = "harness")]
    pub harness: Option<HarnessOptions>,
}

#[cfg(feature = "harness")]
pub struct HarnessOptions {
    pub clock: Arc<crate::harness::HarnessClock>,
    pub bridge: crate::bridge::Bridge,
    pub fixtures: serde_json::Value,
}

pub struct Composed {
    pub front: Arc<Front>,
    pub hosts: Arc<Hosts>,
    pub failures: Arc<Failures>,
    pub platform: Platform,
    pub registry: Arc<Registry>,
    pub workers: Vec<(&'static str, Worker)>,
    pub hooks: Vec<(&'static str, HarnessHook)>,
}

struct First<T: ?Sized>(Vec<Arc<T>>);

#[async_trait]
impl<T: Send + Sync + 'static> Source<T> for First<dyn Source<T>> {
    async fn find(&self, tenant: &TenantContext) -> Result<Option<T>, Error> {
        for one in &self.0 {
            if let Some(found) = one.find(tenant).await? {
                return Ok(Some(found));
            }
        }
        Ok(None)
    }
}

#[async_trait]
impl Source<OperatorAccess> for First<dyn OperatorSource> {
    async fn find(&self, tenant: &TenantContext) -> Result<Option<OperatorAccess>, Error> {
        for one in &self.0 {
            if let Some(found) = one.find(tenant).await? {
                return Ok(Some(found));
            }
        }
        Ok(None)
    }
}

#[async_trait]
impl OperatorSource for First<dyn OperatorSource> {
    async fn install_own(&self, account_id: &str) -> Result<bool, Error> {
        match self.0.first() {
            Some(own) => own.install_own(account_id).await,
            None => Ok(false),
        }
    }
}

#[async_trait]
impl GrantLookup for First<dyn GrantLookup> {
    async fn find(&self, query: &GrantQuery) -> Result<Option<Grant>, Error> {
        for one in &self.0 {
            if let Some(found) = one.find(query).await? {
                return Ok(Some(found));
            }
        }
        Ok(None)
    }

    async fn by_id(&self, query: &GrantByIdQuery) -> Option<Result<Option<Grant>, Error>> {
        for one in &self.0 {
            match one.by_id(query).await {
                Some(Ok(None)) | None => continue,
                found => return found,
            }
        }
        None
    }
}

#[async_trait]
impl ScopedCredentialLookup for First<dyn ScopedCredentialLookup> {
    async fn find(&self, query: &madops_base_identity::authenticate::SecretQuery) -> Result<Option<madops_base_identity::ScopedCredential>, Error> {
        for one in &self.0 {
            if let Some(found) = one.find(query).await? {
                return Ok(Some(found));
            }
        }
        Ok(None)
    }
}

#[async_trait]
impl MemberLookup for First<dyn MemberLookup> {
    async fn find(&self, query: &MemberQuery) -> Result<Option<PortalMember>, Error> {
        for one in &self.0 {
            if let Some(found) = one.find(query).await? {
                return Ok(Some(found));
            }
        }
        Ok(None)
    }
}

fn one_of<T: ?Sized + Send + Sync + 'static>(seams: &Seams) -> Vec<Arc<T>> {
    seams.find::<T>().into_iter().collect()
}

struct StandIns {
    grants: Option<Arc<dyn Source<AgentGrant>>>,
    grant_lookup: Option<Arc<dyn GrantLookup>>,
    operators: Option<Arc<dyn OperatorSource>>,
    live_agents: Option<Arc<dyn Source<LiveAgent>>>,
    imports: Option<Arc<dyn Source<ImportJob>>>,
    members: Option<Arc<dyn Source<MemberAccess>>>,
    member_subjects: Option<Arc<dyn MemberLookup>>,
}

impl StandIns {
    fn none() -> Self {
        Self { grants: None, grant_lookup: None, operators: None, live_agents: None, imports: None, members: None, member_subjects: None }
    }
}

fn sources_of(seams: &Seams, stand: &StandIns) -> PrincipalSources {
    let grants: Vec<Arc<dyn Source<AgentGrant>>> = stand.grants.iter().cloned().chain(one_of::<dyn Source<AgentGrant>>(seams)).collect();
    let operators: Vec<Arc<dyn OperatorSource>> = one_of::<dyn OperatorSource>(seams).into_iter().chain(stand.operators.iter().cloned()).collect();
    let live_agents: Vec<Arc<dyn Source<LiveAgent>>> = one_of::<dyn Source<LiveAgent>>(seams).into_iter().chain(stand.live_agents.iter().cloned()).collect();
    let imports: Vec<Arc<dyn Source<ImportJob>>> = one_of::<dyn Source<ImportJob>>(seams).into_iter().chain(stand.imports.iter().cloned()).collect();
    let members: Vec<Arc<dyn Source<MemberAccess>>> = seams.all::<dyn Source<MemberAccess>>().into_iter().chain(stand.members.iter().cloned()).collect();
    PrincipalSources {
        switches: seams.find::<dyn ModuleSwitches>(),
        write_holds: seams.find::<dyn WriteHolds>(),
        send_limits: seams.find::<dyn SendLimitSource>(),
        carried: seams.find::<dyn CarriedKinds>(),
        grants: Some(Arc::new(First(grants))),
        grant_spends: seams.find::<dyn GrantSpends>(),
        apps: Some(Arc::new(First(seams.all::<dyn Source<AppInstall>>()))),
        workflows: Some(Arc::new(First(one_of::<dyn Source<WorkflowIdentity>>(seams).into_iter().chain(published_workflows(seams)).collect()))),
        workflow_ai_steps: Some(Arc::new(First(one_of::<dyn Source<WorkflowAiStep>>(seams)))),
        live_agents: Some(Arc::new(First(live_agents))),
        operators: Some(Arc::new(First(operators))),
        imports: Some(Arc::new(First(imports))),
        members: Some(Arc::new(First(members))),
        approvals: seams.find::<dyn ApprovalSource>(),
    }
}

fn visitor_checks(seams: &Seams, tools: &mut [madops_base_core::tool::Tool]) {
    if seams.find::<dyn madops_base_kit::Turnstile>().is_none() {
        for visitor in tools.iter_mut().filter_map(|tool| tool.visitor.as_mut()) {
            visitor.turnstile = false;
        }
    }
}

fn hosted_install(platform: &Platform, tools: &mut [madops_base_core::tool::Tool]) {
    if platform.settings().is_ok_and(|settings| settings.self_hosted) {
        return;
    }
    for tool in tools.iter_mut().filter(|tool| tool.self_hosting) {
        tool.exposure = madops_base_core::tool::Exposure::Unlisted { reason: "It sets up a self-hosted install, which a hosted install has no use for." };
    }
}

fn computed_includes(platform: &Platform, tools: &mut [madops_base_core::tool::Tool]) {
    for computed in platform.seams.all::<ComputedIncludes>() {
        let named: Vec<&'static str> = (computed.of)(platform)
            .into_iter()
            .map(|name| tools.iter().find(|tool| tool.name == name).map_or_else(|| &*Box::leak(name.into_boxed_str()), |tool| tool.name))
            .collect();
        for tool in tools.iter_mut().filter(|tool| tool.name == computed.tool) {
            tool.includes = named.clone();
        }
    }
}

pub(crate) fn take_tools(modules: &mut [Module], clock: SharedClock, shown: madops_base_kit::Shown) -> Vec<madops_base_core::tool::Tool> {
    let mut tools = madops_base_kit::create_approval_tools(madops_base_kit::ApprovalToolsOptions { clock, shown });
    for module in modules {
        tools.append(&mut module.tools);
    }
    tools
}

pub fn compose(mut modules: Vec<Module>, options: ComposeOptions) -> Result<Composed, Error> {
    let seams = Seams::default();
    let platform = Platform::new(options.database.clone(), seams.clone(), options.clock.clone(), options.env.clone());
    platform.set_keys(options.keys.clone());
    platform.set_settings(options.settings.clone());
    let neutral_domain = options.settings.neutral_domain.clone();
    seams.put(Arc::new(options.trust.clone()));
    let table = RouteTable::of(&seams);
    let handle = FrontHandle::of(&seams);
    let failures = Failures::of(&seams);
    #[cfg(feature = "harness")]
    if let Some(harness) = &options.harness {
        crate::harness::runtime_faults::install(&platform)?;
        madops_base_core::harness::install_probes(Arc::new(harness.bridge.clone()));
        if let Some(senders) = platform.env("MADOS_HARNESS_SENDERS") {
            for sender in serde_json::from_str::<Vec<madops_base_core::harness::Sender>>(senders)? {
                seams.add(Arc::new(sender));
            }
        }
        seams.put(madops_base_kit::outbox::RelayHarness::install(Arc::new(harness.bridge.clone())));
        seams.put(harness.clock.clone());
        seams.put(Arc::new(harness.bridge.clone()));
        seams.put::<dyn madops_base_core::harness::HarnessBridge>(Arc::new(harness.bridge.clone()));
    }
    madops_base_core::money::hold_money_calls_by_result(Some(madops_base_core::money::charge_hold_gate(options.database.clone())));
    madops_base_core::db::on_changes_released(madops_base_kit::outbox::outbox_changed);
    if let Some(inbound) = &options.inbound {
        seams.put::<dyn madops_base_runtime::InboundArchive>(inbound.clone());
    }
    if let Some(service) = &options.sign_in.service {
        seams.put(service.clone());
        seams.put::<dyn madops_base_identity::zitadel::SignInHosts>(service.hosts.clone());
        seams.put::<dyn madops_base_identity::provider::PasswordService>(service.passwords.clone());
        seams.put(service.members.clone());
        if let Some(apps) = &service.apps {
            seams.put::<dyn madops_base_identity::provider::AppClientService>(apps.clone());
        }
    }
    let mut routes = Vec::new();
    let mut workers = Vec::new();
    let mut hooks = Vec::new();
    for module in &modules {
        for provide in &module.provides {
            provide(&platform);
        }
    }
    let shown: madops_base_kit::Shown = {
        let platform = platform.clone();
        Arc::new(move |tool, input| platform.runtime().registry().shown(tool, input))
    };
    if seams.find::<dyn ApprovalSource>().is_none() {
        seams.put::<dyn ApprovalSource>(madops_base_kit::create_approval_source(madops_base_kit::ApprovalSourceOptions {
            database: options.database.clone(),
            clock: options.clock.clone(),
            ttl_ms: None,
            url: None,
            link_key: Some(options.link_key.clone()),
            count_of: None,
            host: seams.find::<dyn madops_base_kit::ApprovalHost>(),
            shown: shown.clone(),
        }));
    }
    let mut tools = take_tools(&mut modules, options.clock.clone(), shown);
    for module in modules {
        for ingress in module.ingresses {
            let tool = tools.iter_mut().find(|tool| tool.name == ingress.tool)
                .ok_or_else(|| Error::other(format!("No tool named {} takes signed events.", ingress.tool)))?;
            tool.ingress = Some((ingress.build)(&platform));
        }
        routes.extend(module.routes);
        workers.extend(module.workers.into_iter().map(|worker| (module.name, worker)));
        hooks.extend(module.harness.into_iter().map(|hook| (module.name, hook)));
    }
    visitor_checks(&seams, &mut tools);
    computed_includes(&platform, &mut tools);
    hosted_install(&platform, &mut tools);
    #[cfg(feature = "harness")]
    if let Some(harness) = &options.harness {
        crate::harness::fixtures::install(&mut tools, &harness.bridge, harness.fixtures.clone())?;
    }
    madops_base_kit::remember_tool_names(tools.iter().map(|tool| tool.name));
    let registry = Arc::new(Registry::checked(tools, &madops_base_kit::guarded_tools).map_err(Error::other)?);

    #[allow(unused_mut)]
    let mut stand = StandIns::none();
    #[cfg(feature = "harness")]
    if let Some(harness) = &options.harness {
        let made = crate::bridge::stand_ins(&harness.bridge);
        stand.grants = Some(made.grants.clone());
        stand.grant_lookup = Some(made.grants);
        stand.operators = Some(made.operators);
        stand.live_agents = Some(made.live_agents);
        stand.imports = Some(made.imports);
        stand.members = Some(made.members.clone());
        stand.member_subjects = Some(made.members);
    }

    let check = PermissionCheckOptions { database: options.database.clone(), sources: sources_of(&seams, &stand), clock: options.clock.clone() };
    #[cfg(feature = "harness")]
    let permissions = match (&options.harness, options.env.get("MADOS_HARNESS_PERMISSIONS")) {
        (Some(harness), Some(raw)) => crate::harness::permissions::install(check, &harness.bridge, raw)?,
        _ => create_permission_check(check),
    };
    #[cfg(not(feature = "harness"))]
    let permissions = create_permission_check(check);
    #[allow(unused_mut)]
    let mut on_unexpected_error: madops_base_runtime::runtime::UnexpectedError =
        Arc::new(|problem: &str, tool: &str| crate::blocking(|| eprintln!("{}", serde_json::json!({ "level": "ERROR", "message": "unexpected tool error", "tool": tool, "error": problem }))));
    #[cfg(feature = "harness")]
    if options.harness.is_some() {
        on_unexpected_error = Arc::new(|problem: &str, tool: &str| crate::harness::unexpected(problem, tool));
    }
    let runtime = Runtime::new(RuntimeOptions {
        registry: registry.clone(),
        permissions,
        #[cfg(feature = "harness")]
        operations: crate::harness::runtime_faults::operations(),
        #[cfg(not(feature = "harness"))]
        operations: Arc::new(PostgresOperationStore),
        database: Some(options.database.clone()),
        journal: seams.find::<dyn JournalFlush>(),
        clock: options.clock.clone(),
        on_unexpected_error: Some(on_unexpected_error),
        undeclared_nested_writes: None,
        hidden_outputs: None,
        seams: seams.clone(),
    });
    platform.set_runtime(runtime.clone());

    let mut authenticate = AuthenticateOptions::new(options.database.clone(), options.clock.clone(), options.provider.clone());
    authenticate.grants = Some(Arc::new(First(stand.grant_lookup.iter().cloned().chain(one_of::<dyn GrantLookup>(&seams)).collect())));
    authenticate.credentials = seams.find::<dyn CredentialLookup>();
    authenticate.scoped = Some(Arc::new(First(seams.all::<dyn ScopedCredentialLookup>())));
    authenticate.members = Some(Arc::new(First(one_of::<dyn MemberLookup>(&seams).into_iter().chain(stand.member_subjects.iter().cloned()).collect())));
    authenticate.sessions_from = seams.find::<dyn SessionsFrom>().or_else(|| Some(Arc::new(crate::sign_in::RecoverySessions::new(options.database.clone(), options.clock.clone()))));
    authenticate.front = options.sign_in.door.clone().map(|door| Arc::new(crate::sign_in::DoorTokens(door)) as Arc<dyn madops_base_identity::authenticate::FrontTokens>);
    authenticate.visitor_session_key = options.visitor_session_key.clone();
    authenticate.trust = options.trust.clone();
    authenticate.on_refusal = Some(Arc::new(|reason| crate::log::log(crate::log::Severity::Info, "sign-in refused", serde_json::json!({ "reason": reason.as_str() }))));
    #[cfg(feature = "harness")]
    if options.harness.is_some() {
        authenticate.on_refusal = Some(Arc::new(|reason| {
            crate::harness::refused(reason.as_str());
            crate::log::log(crate::log::Severity::Info, "sign-in refused", serde_json::json!({ "reason": reason.as_str() }));
        }));
    }
    let authenticate = Arc::new(create_authenticate(authenticate));

    let mut router = axum::Router::new();
    for routes in &routes {
        router = router.merge(routes(&platform));
    }
    let setup = options.front;
    let hosts = Arc::new(Hosts::new(options.database.clone(), options.clock.clone(), seams.clone(), &setup.app_hosts));
    let tls_ask = setup.tls.map(|(trusted, fixed)| {
        let hosts = hosts.clone();
        let fixed = Arc::new(fixed);
        TlsAsk::new(
            trusted,
            Arc::new(move |name: String| {
                let hosts = hosts.clone();
                let fixed = fixed.clone();
                Box::pin(async move { if fixed.contains(&name) { Ok(true) } else { hosts.live_host(&name).await } })
            }),
        )
    });
    let mut first: Vec<Arc<dyn FrontFirst>> = Vec::new();
    if let Some(door) = &options.sign_in.door {
        first.push(Arc::new(crate::sign_in::DoorFirst::new(door.clone(), handle.clone(), options.trust.clone())));
    }
    first.extend(seams.all::<dyn FrontFirst>());
    let links: Vec<madops_base_kit::RecipientLink> = seams.all::<madops_base_kit::RecipientLink>().iter().map(|link| (**link).clone()).collect();
    let parts = FrontParts {
        serves: setup.serves,
        web: Web::new(setup.web),
        tls_ask,
        hosts: if setup.serves { Some(hosts.clone()) } else { None },
        raw: setup.raw.map(|raw| raw.also_from(madops_base_kit::work_apps(&seams).iter().filter_map(|app| app.events.clone()).collect())),
        table,
        recipient: if links.is_empty() { None } else { Some(madops_base_kit::recipient_links(links)) },
        first,
        shared_address: neutral_domain.zip(seams.find::<dyn KeyHomes>()).map(|(domain, homes)| crate::shared_address::SharedAddress { host: crate::shared_address::host_under(&domain), homes }),
        link_key: Some(options.link_key.clone()),
        sign_in: options.sign_in.clone(),
    };
    #[allow(unused_mut)]
    let mut front = Front::new(FrontOptions {
        runtime,
        authenticate,
        trust: options.trust,
        database: options.database,
        clock: options.clock,
        role: options.role,
        version: options.version,
        source: options.source,
        code_mode: options.code_mode || seams.find::<dyn madops_base_core::script::ScriptRunner>().is_some(),
        mcp_host: options.mcp_host,
        mcp_moved_from: options.mcp_moved_from,
        app_move: options.app_move,
        routes: router,
        parts,
    });
    handle.set(&front);
    #[cfg(feature = "harness")]
    if let Some(harness) = options.harness {
        hooks.sort_by_key(|(module, hook)| *module != "engine" || hook.name != "advance");
        front.harness.setup(harness.clock, platform.clone(), hooks.clone());
    }
    Ok(Composed { front, hosts, failures, platform, registry, workers, hooks })
}

pub fn start_workers(composed: &Composed) {
    for (module, worker) in &composed.workers {
        spawn_worker(composed.platform.clone(), module, worker.clone(), None);
    }
    for delayed in composed.platform.seams.all::<DelayedWorker>() {
        spawn_worker(composed.platform.clone(), delayed.module, delayed.worker.clone(), Some(delayed.first_ms));
    }
}

pub async fn run_start_hooks(composed: &Composed) -> Result<(), Error> {
    let mut hooks = composed.platform.seams.all::<madops_base_runtime::StartHook>();
    hooks.sort_by_key(|hook| match hook.module {
        "payment-providers" => 0,
        "payments" => 1,
        _ => 2,
    });
    for hook in hooks {
        (hook.run)(composed.platform.clone()).await.map_err(|error| Error::other(format!("{}.{} could not start: {error}", hook.module, hook.name)))?;
    }
    Ok(())
}

pub async fn run_stop_hooks(composed: &Composed) {
    for hook in composed.platform.seams.all::<madops_base_runtime::module::StopHook>().into_iter().rev() {
        if let Err(error) = (hook.run)(composed.platform.clone()).await {
            crate::log::report_error(&format!("closing {}.{}", hook.module, hook.name), &error.to_string());
        }
    }
}

pub fn start_every_role(composed: &Composed) {
    for every in composed.platform.seams.all::<madops_base_runtime::EveryRoleWorker>() {
        spawn_worker(composed.platform.clone(), every.module, every.worker.clone(), None);
    }
}

#[cfg(feature = "harness")]
pub(crate) fn start_fixture_workers(composed: &Composed) {
    for (module, worker) in &composed.workers {
        if worker.name == "records.bulk" {
            let every_ms = composed.platform.env("MADOS_HARNESS_BULK_POLL_MS").and_then(|ms| ms.parse().ok()).unwrap_or(50);
            spawn_worker(composed.platform.clone(), module, Worker { every_ms, ..worker.clone() }, None);
        }
    }
    for every in composed.platform.seams.all::<madops_base_runtime::EveryRoleWorker>() {
        if every.worker.name == "wallet.usage" {
            spawn_worker(composed.platform.clone(), every.module, Worker { every_ms: 250, ..every.worker.clone() }, None);
        }
    }
}

fn spawn_worker(platform: Platform, module: &'static str, worker: Worker, first_ms: Option<u64>) {
    tokio::spawn(async move {
        let period = std::time::Duration::from_millis(worker.every_ms.max(1));
        let mut every = tokio::time::interval(period);
        if let Some(first) = first_ms {
            every.reset_after(std::time::Duration::from_millis(first));
        }
        every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut first_run = true;
        loop {
            every.tick().await;
            let round = tokio::spawn(madops_base_core::money::guarded((worker.run)(platform.clone())));
            if let Err(error) = round.await.unwrap_or_else(|panicked| Err(Error::other(panicked.to_string()))) {
                crate::log::log(crate::log::Severity::Error, "worker failed", serde_json::json!({ "module": module, "worker": worker.name, "error": error.to_string() }));
            } else if first_run {
                first_run = false;
                crate::log::log(crate::log::Severity::Info, "worker completed first run", serde_json::json!({ "module": module, "worker": worker.name }));
            }
            if first_ms.is_some() {
                every.reset();
            }
        }
    });
}
