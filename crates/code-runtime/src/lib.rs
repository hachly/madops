// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod network;
mod report;
mod requests;
mod sandbox;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use madops_base::Module;
use madops_base::error::Error;
use madops_base::front::config::installed_config;
use madops_base::script::{
    ScriptCallAnswer, ScriptLimit, ScriptRun, ScriptRunResult, ScriptRunner,
};
#[cfg(feature = "harness")]
use madops_base::seams::code_runtime::BridgedNetwork;
use madops_base::seams::code_runtime::{
    CallToolError, CodeLimit, CodeRun, CodeRunResult, CodeRuntime, NO_HOSTS, Network,
    SomeCodeLimits, ToolFailure, internet_network, register_code_runtime,
    register_internet_network, register_network,
};
use tokio::sync::{Semaphore, watch};

use crate::network::{Internet, NoNetwork};
use crate::report::{limits, max_metered};
use crate::sandbox::{Shared, run_once};

struct Runtime {
    network: Arc<dyn Network>,
    total: Semaphore,
    per_tenant: usize,
    tenants: Mutex<HashMap<String, Arc<Semaphore>>>,
    closed: watch::Sender<bool>,
}

impl Runtime {
    fn new(network: Arc<dyn Network>, total: usize, per_tenant: usize) -> Self {
        Self {
            network,
            total: Semaphore::new(total),
            per_tenant,
            tenants: Mutex::default(),
            closed: watch::Sender::new(false),
        }
    }

    async fn execute(
        &self,
        run: CodeRun,
        shared: Option<&Shared>,
        script: bool,
    ) -> Result<CodeRunResult, Error> {
        if *self.closed.borrow() {
            return Err(Error::other("the code runtime is closed"));
        }
        let tenant = self
            .tenants
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(run.tenant.clone())
            .or_insert_with(|| Arc::new(Semaphore::new(self.per_tenant)))
            .clone();
        let _tenant = tenant.acquire().await.expect("tenant places");
        let _total = self.total.acquire().await.expect("run places");
        run_once(
            run,
            shared,
            self.network.clone(),
            script,
            self.closed.subscribe(),
        )
        .await
    }
}

#[async_trait]
impl CodeRuntime for Runtime {
    async fn run(&self, run: CodeRun) -> Result<CodeRunResult, Error> {
        self.execute(run, None, false).await
    }

    fn max_metered_ms(&self, given: Option<&SomeCodeLimits>) -> i64 {
        max_metered(&limits(given))
    }

    async fn close(&self) {
        self.closed.send_replace(true);
    }
}

#[async_trait]
impl ScriptRunner for Runtime {
    async fn run(&self, script: ScriptRun) -> ScriptRunResult {
        let limits = SomeCodeLimits {
            time_ms: Some(script.limits.time_ms as u64),
            memory_bytes: script.limits.memory_bytes.map(|n| n as u64),
            heap_mb: script.limits.heap_mb.map(|n| n as u64),
            output_bytes: script.limits.output_bytes.map(|n| n as u64),
            ..Default::default()
        };
        let run = CodeRun {
            tenant: script.tenant,
            source: script.source,
            inputs: script.inputs,
            shared_inputs: None,
            secrets: Default::default(),
            reach: NO_HOSTS,
            node_threads: Some(false),
            limits: Some(limits),
            call_tool: Arc::new(move |name, input, stopped| {
                let answer = (script.call)(name, input, stopped);
                Box::pin(async move {
                    match answer.await {
                        ScriptCallAnswer::Ok(value) => Ok(value),
                        ScriptCallAnswer::Stop => Err(CallToolError::StopRun),
                        ScriptCallAnswer::Failed {
                            code,
                            message,
                            fields,
                        } => Err(ToolFailure {
                            code,
                            message,
                            fields,
                        }
                        .into()),
                    }
                })
            }),
        };
        match self.execute(run, script.shared.as_deref(), true).await {
            Ok(result) => ScriptRunResult {
                ok: result.ok,
                outputs: result.outputs,
                error: result.error,
                limit: result.limit.map(|l| match l {
                    CodeLimit::Time => ScriptLimit::Time,
                    CodeLimit::Memory => ScriptLimit::Memory,
                    CodeLimit::Output => ScriptLimit::Output,
                }),
                printed: result.printed,
                cpu_ms: result.cpu_ms,
                wall_ms: result.wall_ms,
                metered_ms: result.metered_ms as f64,
            },
            Err(e) => ScriptRunResult {
                ok: false,
                outputs: None,
                error: Some(e.to_string()),
                limit: None,
                printed: vec![],
                cpu_ms: 0.0,
                wall_ms: 0.0,
                metered_ms: self.max_metered_ms(Some(&limits)) as f64,
            },
        }
    }
}

pub fn module() -> Module {
    Module::new("code-runtime").provide(|platform| {
        let seams = &platform.seams;
        let internet: Arc<dyn Network> = Arc::new(Internet);
        let total =
            installed_config(seams).map_or(4, |config| config.workflow_code_concurrency as usize);
        let (network, total, per_tenant) = (internet, total, 2);
        #[cfg(feature = "harness")]
        let (network, total, per_tenant) = match madops_base::harness::bridge(seams) {
            Some(bridge) => (Arc::new(BridgedNetwork(bridge)) as Arc<dyn Network>, 16, 4),
            None => (network, total, per_tenant),
        };
        register_internet_network(seams, network);
        let network = internet_network(seams).expect("registered internet network");
        register_network(seams, network.clone());
        register_code_runtime(
            seams,
            Arc::new(Runtime::new(network.clone(), total, per_tenant)),
        );
        let sites = Arc::new(Runtime::new(network.clone(), 16, 4));
        let backends = sites.clone();
        #[cfg(feature = "harness")]
        let backends = if madops_base::harness::bridge(seams).is_some() {
            Arc::new(Runtime::new(network, 16, 4))
        } else {
            backends
        };
        platform.add_keyed::<dyn CodeRuntime>("sites", sites);
        platform.add_keyed::<dyn CodeRuntime>("app-backends", backends);
        seams.put::<dyn ScriptRunner>(Arc::new(Runtime::new(Arc::new(NoNetwork), 16, 4)));
    })
}
