// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use futures::future::BoxFuture;
use madops_base_core::clock::SharedClock;
use madops_base_core::db::Database;
use madops_base_core::error::Error;
use madops_base_core::permission::PermissionCheck;
use madops_base_core::seams::Seams;
use madops_base_core::tool::{SignedIngress, Tool};
use serde_json::Value;

use crate::runtime::Runtime;

pub type KeyOf = Arc<dyn Fn(&str) -> [u8; 32] + Send + Sync>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    pub neutral_domain: Option<String>,
    pub hook_base: String,
    pub file_origin: String,
    pub link_origin: String,
    pub app_hosts: Vec<String>,
    pub signup_hosts: Vec<String>,
    pub mcp_host: Option<String>,
    pub self_hosted: bool,
    pub scripts_domain: Option<String>,
    pub billing_off: bool,
}

struct Keyed<T: ?Sized>(String, Arc<T>);

struct SetupTokenSha256(Option<String>);

#[derive(Clone)]
pub struct Platform {
    pub database: Database,
    pub seams: Seams,
    pub clock: SharedClock,
    pub env: Arc<BTreeMap<String, String>>,
    made: Arc<OnceLock<Runtime>>,
    keys: Arc<OnceLock<KeyOf>>,
    settings: Arc<OnceLock<Settings>>,
}

fn not_set(what: &str) -> Error {
    Error::other(format!("Nothing provides {what} here; the server sets it at start-up."))
}

impl Platform {
    pub fn new(database: Database, seams: Seams, clock: SharedClock, env: Arc<BTreeMap<String, String>>) -> Self {
        Self { database, seams, clock, env, made: Arc::new(OnceLock::new()), keys: Arc::new(OnceLock::new()), settings: Arc::new(OnceLock::new()) }
    }

    pub fn set_keys(&self, keys: KeyOf) {
        let _ = self.keys.set(keys);
    }

    pub fn key(&self, purpose: &str) -> Result<[u8; 32], Error> {
        self.keys.get().map(|key_of| key_of(purpose)).ok_or_else(|| not_set("the server's keys"))
    }

    pub fn set_settings(&self, settings: Settings) {
        let _ = self.settings.set(settings);
    }

    pub fn settings(&self) -> Result<&Settings, Error> {
        self.settings.get().ok_or_else(|| not_set("the server's settings"))
    }

    pub fn set_setup_token_sha256(&self, sha256_hex: Option<String>) {
        self.seams.put(Arc::new(SetupTokenSha256(sha256_hex)));
    }

    pub fn setup_token_sha256(&self) -> Option<String> {
        self.seams.find::<SetupTokenSha256>().and_then(|held| held.0.clone())
    }

    pub fn permissions(&self) -> Arc<dyn PermissionCheck> {
        self.runtime().permissions()
    }

    pub fn catalogue(&self) -> Vec<Arc<Tool>> {
        self.made.get().map_or_else(Vec::new, |runtime| runtime.registry().tools().to_vec())
    }

    pub fn add_keyed<T: ?Sized + Send + Sync + 'static>(&self, kind: impl Into<String>, value: Arc<T>) {
        self.seams.add::<Keyed<T>>(Arc::new(Keyed(kind.into(), value)));
    }

    pub fn keyed<T: ?Sized + Send + Sync + 'static>(&self) -> BTreeMap<String, Arc<T>> {
        self.seams.all::<Keyed<T>>().iter().map(|one| (one.0.clone(), one.1.clone())).collect()
    }

    pub fn set_runtime(&self, runtime: Runtime) {
        let _ = self.made.set(runtime);
    }

    pub fn runtime(&self) -> &Runtime {
        self.made.get().expect("the runtime is made once every module has provided its parts")
    }

    pub fn now(&self) -> i64 {
        self.clock.now()
    }

    pub fn env(&self, name: &str) -> Option<&str> {
        self.env.get(name).map(String::as_str).filter(|v| !v.is_empty())
    }
}

pub struct IngressOf {
    pub tool: &'static str,
    pub build: Arc<dyn Fn(&Platform) -> SignedIngress + Send + Sync>,
}

pub struct DelayedWorker {
    pub module: &'static str,
    pub first_ms: u64,
    pub worker: Worker,
}

pub type IncludesOf = Arc<dyn Fn(&Platform) -> Vec<String> + Send + Sync>;

pub struct ComputedIncludes {
    pub tool: &'static str,
    pub of: IncludesOf,
}

pub type Routes = Arc<dyn Fn(&Platform) -> axum::Router + Send + Sync>;
pub type Provide = Arc<dyn Fn(&Platform) + Send + Sync>;
pub type WorkerRun = Arc<dyn Fn(Platform) -> BoxFuture<'static, Result<(), Error>> + Send + Sync>;
pub type HarnessRun = Arc<dyn Fn(Platform, Value) -> BoxFuture<'static, Result<Value, Error>> + Send + Sync>;

#[derive(Clone)]
pub struct Worker {
    pub name: &'static str,
    pub every_ms: u64,
    pub run: WorkerRun,
}

#[derive(Clone)]
pub struct EveryRoleWorker {
    pub module: &'static str,
    pub worker: Worker,
}

#[derive(Clone)]
pub struct StartHook {
    pub module: &'static str,
    pub name: &'static str,
    pub run: WorkerRun,
}

pub struct StopHook {
    pub module: &'static str,
    pub name: &'static str,
    pub run: WorkerRun,
}

#[derive(Clone)]
pub struct HarnessHook {
    pub name: &'static str,
    pub run: HarnessRun,
}

pub struct Module {
    pub name: &'static str,
    pub tools: Vec<Tool>,
    pub routes: Vec<Routes>,
    pub workers: Vec<Worker>,
    pub provides: Vec<Provide>,
    pub ingresses: Vec<IngressOf>,
    pub harness: Vec<HarnessHook>,
}

impl Module {
    pub fn new(name: &'static str) -> Self {
        Self { name, tools: Vec::new(), routes: Vec::new(), workers: Vec::new(), provides: Vec::new(), ingresses: Vec::new(), harness: Vec::new() }
    }

    pub fn tool(mut self, tool: Tool) -> Self {
        self.tools.push(tool);
        self
    }

    pub fn tools(mut self, tools: impl IntoIterator<Item = Tool>) -> Self {
        self.tools.extend(tools);
        self
    }

    pub fn routes(mut self, routes: impl Fn(&Platform) -> axum::Router + Send + Sync + 'static) -> Self {
        self.routes.push(Arc::new(routes));
        self
    }

    pub fn worker<F, Fut>(mut self, name: &'static str, every_ms: u64, run: F) -> Self
    where
        F: Fn(Platform) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(), Error>> + Send + 'static,
    {
        self.workers.push(Worker { name, every_ms, run: Arc::new(move |platform| Box::pin(run(platform))) });
        self
    }

    pub fn worker_after<F, Fut>(self, name: &'static str, first_ms: u64, every_ms: u64, run: F) -> Self
    where
        F: Fn(Platform) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(), Error>> + Send + 'static,
    {
        let worker = Worker { name, every_ms, run: Arc::new(move |platform| Box::pin(run(platform))) };
        let delayed = Arc::new(DelayedWorker { module: self.name, first_ms, worker });
        self.provide(move |platform| platform.seams.add(delayed.clone()))
    }

    pub fn ingress_from(mut self, tool: &'static str, build: impl Fn(&Platform) -> SignedIngress + Send + Sync + 'static) -> Self {
        self.ingresses.push(IngressOf { tool, build: Arc::new(build) });
        self
    }

    pub fn provide(mut self, provide: impl Fn(&Platform) + Send + Sync + 'static) -> Self {
        self.provides.push(Arc::new(provide));
        self
    }

    pub fn includes_from(self, tool: &'static str, of: impl Fn(&Platform) -> Vec<String> + Send + Sync + 'static) -> Self {
        let of: IncludesOf = Arc::new(of);
        self.provide(move |platform| platform.seams.add(Arc::new(ComputedIncludes { tool, of: of.clone() })))
    }

    pub fn every_role<F, Fut>(self, name: &'static str, every_ms: u64, run: F) -> Self
    where
        F: Fn(Platform) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(), Error>> + Send + 'static,
    {
        let module = self.name;
        let run: WorkerRun = Arc::new(move |platform| Box::pin(run(platform)));
        self.provide(move |platform| platform.seams.add(Arc::new(EveryRoleWorker { module, worker: Worker { name, every_ms, run: run.clone() } })))
    }

    pub fn at_start<F, Fut>(self, name: &'static str, run: F) -> Self
    where
        F: Fn(Platform) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(), Error>> + Send + 'static,
    {
        let module = self.name;
        let run: WorkerRun = Arc::new(move |platform| Box::pin(run(platform)));
        self.provide(move |platform| platform.seams.add(Arc::new(StartHook { module, name, run: run.clone() })))
    }

    pub fn at_stop<F, Fut>(self, name: &'static str, run: F) -> Self
    where
        F: Fn(Platform) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(), Error>> + Send + 'static,
    {
        let module = self.name;
        let run: WorkerRun = Arc::new(move |platform| Box::pin(run(platform)));
        self.provide(move |platform| platform.seams.add(Arc::new(StopHook { module, name, run: run.clone() })))
    }

    pub fn keyed<T: ?Sized + Send + Sync + 'static>(self, kind: impl Into<String>, value: Arc<T>) -> Self {
        let kind = kind.into();
        self.provide(move |platform| platform.add_keyed(kind.clone(), value.clone()))
    }

    #[cfg(feature = "harness")]
    pub fn harness<F, Fut>(mut self, name: &'static str, run: F) -> Self
    where
        F: Fn(Platform, Value) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Value, Error>> + Send + 'static,
    {
        self.harness.push(HarnessHook { name, run: Arc::new(move |platform, input| Box::pin(run(platform, input))) });
        self
    }
}
