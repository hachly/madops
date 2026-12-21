// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, LazyLock, Mutex};

use async_trait::async_trait;
use madops_base_core::error::Error;
use madops_base_core::ids::new_id;
use madops_base_core::permission::{
    AppInstall, ApprovalSource, ApprovalStatus, CheckedTool, GrantHolds, ModuleSwitches, PermissionCheck, PermissionDecision, PermissionRequest, PrincipalSources, Source,
    WorkflowIdentity,
};
use madops_base_core::tenant::TenantContext;
use madops_base_roles::check::{PermissionCheckOptions, create_permission_check};
use serde::Deserialize;
use serde_json::{Value, json};

use super::lock;
use crate::bridge::Bridge;

#[derive(Deserialize)]
struct Overrides {
    permissions: bool,
    approvals: bool,
    across: bool,
    many: bool,
    spends: bool,
}

pub(crate) fn install(mut options: PermissionCheckOptions, bridge: &Bridge, raw: &str) -> Result<Arc<dyn PermissionCheck>, Error> {
    let enabled: Overrides = serde_json::from_str(raw)?;
    if enabled.approvals {
        let inner = options.sources.approvals.take().ok_or_else(|| Error::other("the approval override needs an approval source"))?;
        options.sources.approvals = Some(Arc::new(Approvals { inner, bridge: bridge.clone() }));
    }
    let inner = create_permission_check(options.clone());
    if !enabled.permissions {
        return Ok(inner);
    }
    Ok(Arc::new(Checks { inner, options, bridge: bridge.clone(), enabled }))
}

struct Checks {
    inner: Arc<dyn PermissionCheck>,
    options: PermissionCheckOptions,
    bridge: Bridge,
    enabled: Overrides,
}

struct Approvals {
    inner: Arc<dyn ApprovalSource>,
    bridge: Bridge,
}

enum Inner {
    Check(Arc<dyn PermissionCheck>, PermissionCheckOptions),
    Approvals(Arc<dyn ApprovalSource>),
}

struct Call {
    request: PermissionRequest,
    inner: Inner,
}

static ACTIVE: LazyLock<Mutex<HashMap<String, Arc<Call>>>> = LazyLock::new(Mutex::default);

struct Guard(String);

impl Drop for Guard {
    fn drop(&mut self) {
        lock(&ACTIVE).remove(&self.0);
    }
}

async fn invoke(bridge: &Bridge, inner: Inner, request: &PermissionRequest, args: Value) -> Result<Value, Error> {
    let guard = Guard(new_id());
    lock(&ACTIVE).insert(guard.0.clone(), Arc::new(Call { request: request.clone(), inner }));
    let body = json!({ "id": guard.0, "request": request, "transaction": request.db.is_some(), "args": args });
    bridge.post("permissions/override", &body).await
}

#[async_trait]
impl PermissionCheck for Checks {
    async fn check(&self, request: &PermissionRequest) -> Result<PermissionDecision, Error> {
        let inner = Inner::Check(self.inner.clone(), self.options.clone());
        let result = invoke(&self.bridge, inner, request, json!({ "method": "check" })).await?;
        Ok(serde_json::from_value(result)?)
    }

    async fn check_across(&self, request: &PermissionRequest, ids: &[String]) -> Result<Option<BTreeMap<String, PermissionDecision>>, Error> {
        if !self.enabled.across {
            return Ok(None);
        }
        self.inner.check_across(request, ids).await
    }

    async fn check_many(&self, request: &PermissionRequest, tools: &[CheckedTool]) -> Result<Vec<PermissionDecision>, Error> {
        if self.enabled.many {
            return self.inner.check_many(request, tools).await;
        }
        let mut results = Vec::with_capacity(tools.len());
        for tool in tools {
            let one = PermissionRequest { tool: tool.clone(), ..request.clone() };
            results.push(self.check(&one).await?);
        }
        Ok(results)
    }

    fn spends(&self) -> Option<Arc<dyn GrantHolds>> {
        if self.enabled.spends { self.inner.spends() } else { None }
    }
}

#[async_trait]
impl ApprovalSource for Approvals {
    async fn request(&self, request: &PermissionRequest, reason: &str) -> Result<(String, Option<String>), Error> {
        let result = invoke(&self.bridge, Inner::Approvals(self.inner.clone()), request, json!({ "method": "request", "reason": reason })).await?;
        let id = result["approvalId"].as_str().ok_or_else(|| Error::other("the approval source returned no id"))?;
        Ok((id.to_owned(), result["url"].as_str().map(str::to_owned)))
    }

    async fn status(&self, approval_id: &str, request: &PermissionRequest) -> Result<ApprovalStatus, Error> {
        let args = json!({ "method": "status", "approvalId": approval_id });
        let result = invoke(&self.bridge, Inner::Approvals(self.inner.clone()), request, args).await?;
        Ok(serde_json::from_value(result)?)
    }
}

struct Fixed<T>(T);

#[async_trait]
impl<T: Send + Sync + Clone> Source<T> for Fixed<T> {
    async fn find(&self, _: &TenantContext) -> Result<Option<T>, Error> {
        Ok(Some(self.0.clone()))
    }
}

#[async_trait]
impl ModuleSwitches for Fixed<Vec<String>> {
    async fn off(&self, _: &TenantContext) -> Result<Vec<String>, Error> {
        Ok(self.0.clone())
    }
}

#[derive(Deserialize)]
struct StandIns {
    app: Option<AppInstall>,
    workflow: Option<WorkflowIdentity>,
    off: Option<Vec<String>>,
}

impl StandIns {
    fn sources(self) -> PrincipalSources {
        PrincipalSources {
            apps: self.app.map(|v| Arc::new(Fixed(v)) as Arc<dyn Source<AppInstall>>),
            workflows: self.workflow.map(|v| Arc::new(Fixed(v)) as Arc<dyn Source<WorkflowIdentity>>),
            switches: self.off.map(|v| Arc::new(Fixed(v)) as Arc<dyn ModuleSwitches>),
            ..PrincipalSources::default()
        }
    }
}

pub(super) async fn original(given: &Value) -> Result<Value, Error> {
    let id = given["id"].as_str().ok_or_else(|| Error::other("missing permission check id"))?;
    let call = lock(&ACTIVE).get(id).cloned().ok_or_else(|| Error::other("the permission check is no longer active"))?;
    let mut request = call.request.clone();
    if given["transaction"] == false {
        request.db = None;
    }
    if let Some(input) = given.get("input") {
        request.input = input.clone();
    }
    match (&call.inner, given["method"].as_str()) {
        (Inner::Check(inner, options), Some("check")) => {
            request.visitor_may_call = given["visitorMayCall"] == true;
            let check = if let Some(sources) = given.get("sources") {
                let sources = serde_json::from_value::<StandIns>(sources.clone())?.sources();
                create_permission_check(PermissionCheckOptions { sources, ..options.clone() })
            } else {
                inner.clone()
            };
            Ok(json!(check.check(&request).await?))
        }
        (Inner::Approvals(inner), Some("status")) => {
            let approval_id = given["approvalId"].as_str().ok_or_else(|| Error::other("missing approval id"))?;
            Ok(json!(inner.status(approval_id, &request).await?))
        }
        (Inner::Approvals(inner), Some("request")) => {
            let reason = given["reason"].as_str().ok_or_else(|| Error::other("missing approval reason"))?;
            let (id, url) = inner.request(&request, reason).await?;
            Ok(json!({ "approvalId": id, "url": url }))
        }
        _ => Err(Error::other("unknown permission override")),
    }
}
