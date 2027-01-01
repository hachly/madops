// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use madops_base_core::context::{CheckFor, CheckedFor};
use madops_base_core::db::{Db, Param};
use madops_base_core::error::Error;
use madops_base_core::ids::is_uuid;
use madops_base_core::params;
use madops_base_core::permission::{CheckedTool, PermissionDecision, PermissionRequest, Right};
use madops_base_core::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base_core::tool::{Surface, Tool, ToolScope};
use madops_base_core::visibility::{RecordVisibility, sees_nothing};
use serde_json::Value;

use crate::call::{Prepared, Scope, lock};
use crate::hidden::offered_to;
use crate::runtime::Runtime;

pub(crate) fn may_enter(tenant: &TenantContext, sub_account_id: &str) -> bool {
    tenant.sub_account_id.is_none() && is_uuid(sub_account_id)
}

pub(crate) async fn discard(db: &Db, savepoint: &str) -> Result<(), Error> {
    db.batch(&format!("ROLLBACK TO SAVEPOINT {savepoint}; RELEASE SAVEPOINT {savepoint}")).await?;
    Ok(())
}

pub(crate) fn mcp_name(tool_name: &str) -> String {
    tool_name.replace(['.', '-'], "_")
}

fn seen_of(decision: &PermissionDecision) -> RecordVisibility {
    match decision {
        PermissionDecision::Allow { visibility, .. } => visibility.clone().unwrap_or_else(sees_nothing),
        _ => sees_nothing(),
    }
}

fn refused_in_sub_account(tool: &Tool, tenant: &TenantContext) -> bool {
    tool.scope == ToolScope::Account && tenant.sub_account_id.is_some()
}

impl Runtime {
    pub(crate) async fn enter_sub_account(&self, scope: &Scope, tenant: &TenantContext, sub_account_id: &str) -> Result<bool, Error> {
        let Some(db) = scope.db() else { return Ok(false) };
        if !may_enter(tenant, sub_account_id) {
            return Ok(false);
        }
        let row = db.query_opt("SELECT tenancy.enter_sub_account($1::uuid)::boolean AS ok", params![sub_account_id]).await?;
        Ok(row.and_then(|r| r.bool("ok")) == Some(true))
    }

    pub(crate) async fn callable_on(&self, db: &Db, tenant: &TenantContext, surface: Surface, names: &[String]) -> Result<Vec<String>, Error> {
        let kind = tenant.principal.kind;
        let registry = &self.0.registry;
        let mut seen = HashSet::new();
        let mut asked: Vec<(String, Arc<Tool>)> = Vec::new();
        for name in names {
            if !seen.insert(name.clone()) {
                continue;
            }
            let target = registry.get(name).or_else(|| registry.tools().iter().rev().find(|tool| mcp_name(tool.name) == *name).cloned());
            if let Some(target) = target {
                if offered_to(&target, kind, surface) && !refused_in_sub_account(&target, &Self::direct_tenant(&target, tenant)) {
                    asked.push((name.clone(), target));
                }
            }
        }
        if asked.is_empty() {
            return Ok(Vec::new());
        }
        let mut request = PermissionRequest::new(tenant.clone(), surface, CheckedTool::default());
        request.db = Some(db.clone());
        let tools: Vec<CheckedTool> = asked.iter().map(|(_, target)| Self::checked_tool_of(target)).collect();
        let decisions = self.0.permissions.check_many(&request, &tools).await?;
        Ok(asked.into_iter().enumerate().filter(|(at, _)| decisions.get(*at).is_some_and(PermissionDecision::is_allow)).map(|(_, (name, _))| name).collect())
    }
}

pub(crate) struct Places<'a> {
    pub rt: &'a Runtime,
    pub call: &'a Prepared,
    pub scope: &'a Arc<Scope>,
    pub own: &'a RecordVisibility,
}

impl Places<'_> {
    fn key_of(&self, sub_account_id: &str) -> String {
        let tenant = self.call.tenant();
        let principal = &tenant.principal;
        [
            principal.kind.as_str().to_owned(),
            principal.id.clone(),
            principal.on_behalf_of.clone().unwrap_or_default(),
            tenant.permission_version.to_string(),
            self.call.tool.name.to_owned(),
            self.call.via.join(">"),
            sub_account_id.to_owned(),
        ]
        .join("|")
    }

    fn request_in(&self, tenant: TenantContext, db: &Db) -> PermissionRequest {
        let tool = &self.call.tool;
        let checked = CheckedTool { name: tool.name.to_owned(), permission: Some(Right::from(tool.permission)), action_class: Some(tool.action_class), history: tool.history, ..CheckedTool::default() };
        let mut request = PermissionRequest::new(tenant, self.call.surface, checked);
        request.input = self.call.input.clone();
        request.db = Some(db.clone());
        request.via = if self.call.via.is_empty() { None } else { Some(self.call.via.clone()) };
        request.queued = self.call.held_to_rights_now;
        request.started_with = self.call.started_with.clone();
        request
    }

    async fn ask(&self, sub_account_id: &str) -> Result<RecordVisibility, Error> {
        let tenant = self.call.tenant();
        let Some(db) = self.scope.db().cloned() else { return Ok(sees_nothing()) };
        if tenant.sub_account_id.is_some() {
            return Ok(sees_nothing());
        }
        let savepoint = format!("visibility_{}", self.scope.next_savepoint());
        db.batch(&format!("SAVEPOINT {savepoint}")).await?;
        let outcome = async {
            if !self.rt.enter_sub_account(self.scope, &tenant, sub_account_id).await? {
                return Ok(sees_nothing());
            }
            let decision = self.rt.0.permissions.check(&self.request_in(tenant.in_sub_account(Some(sub_account_id.to_owned())), &db)).await?;
            Ok(seen_of(&decision))
        }
        .await;
        discard(&db, &savepoint).await?;
        outcome
    }

    async fn ask_all(&self, ids: &[String]) -> Result<BTreeMap<String, RecordVisibility>, Error> {
        let tenant = self.call.tenant();
        let mut out: BTreeMap<String, RecordVisibility> = ids.iter().map(|id| (id.clone(), sees_nothing())).collect();
        let Some(db) = self.scope.db().cloned() else { return Ok(out) };
        if tenant.sub_account_id.is_some() {
            return Ok(out);
        }
        let uuids: Vec<&str> = ids.iter().map(String::as_str).filter(|id| is_uuid(id)).collect();
        let rows = db
            .query("SELECT x::text AS id FROM unnest($1::uuid[]) x WHERE x = ANY ((SELECT tenancy.sub_account_ids())::uuid[])", &[Param::array(&uuids)])
            .await?;
        let reached: Vec<String> = rows.iter().filter_map(|row| row.str("id")).collect();
        if reached.is_empty() {
            return Ok(out);
        }
        let savepoint = format!("visibility_{}", self.scope.next_savepoint());
        db.batch(&format!("SAVEPOINT {savepoint}")).await?;
        let together = self.rt.0.permissions.check_across(&self.request_in(tenant, &db), &reached).await;
        discard(&db, &savepoint).await?;
        let together = together?;
        for id in reached {
            let seen = match together.as_ref().and_then(|all| all.get(&id)) {
                Some(decision) => seen_of(decision),
                None => self.ask(&id).await?,
            };
            out.insert(id, seen);
        }
        Ok(out)
    }

    async fn visibility_held(&self, sub_account_id: &str) -> Result<RecordVisibility, Error> {
        if Some(sub_account_id) == self.call.tenant().sub_account_id.as_deref() {
            return Ok(self.own.clone());
        }
        let key = self.key_of(sub_account_id);
        let cached = lock(&self.scope.visibilities).get(&key).cloned();
        if let Some(found) = cached {
            return Ok(found);
        }
        let found = self.ask(sub_account_id).await?;
        lock(&self.scope.visibilities).insert(key, found.clone());
        Ok(found)
    }

    pub async fn visibility_in(&self, sub_account_id: &str) -> Result<RecordVisibility, Error> {
        if Some(sub_account_id) == self.call.tenant().sub_account_id.as_deref() {
            return Ok(self.own.clone());
        }
        let _serial = self.scope.serial.lock().await;
        self.visibility_held(sub_account_id).await
    }

    pub async fn visibility_across(&self, sub_account_ids: &[String]) -> Result<BTreeMap<String, RecordVisibility>, Error> {
        let mut ids: Vec<String> = Vec::new();
        for id in sub_account_ids {
            if !ids.contains(id) {
                ids.push(id.clone());
            }
        }
        let _serial = self.scope.serial.lock().await;
        let here = self.call.tenant().sub_account_id;
        let missing: Vec<String> = ids
            .iter()
            .filter(|id| Some(id.as_str()) != here.as_deref() && !lock(&self.scope.visibilities).contains_key(&self.key_of(id)))
            .cloned()
            .collect();
        if missing.len() > 1 {
            let all = self.ask_all(&missing).await?;
            let mut held = lock(&self.scope.visibilities);
            for id in &missing {
                held.insert(self.key_of(id), all.get(id).cloned().unwrap_or_else(sees_nothing));
            }
        }
        let mut out = BTreeMap::new();
        for id in ids {
            let seen = self.visibility_held(&id).await?;
            out.insert(id, seen);
        }
        Ok(out)
    }

    pub async fn sight_of(&self, principal: &Principal, name: &str) -> Result<RecordVisibility, Error> {
        let tenant = self.call.tenant();
        if tenant.principal.kind != PrincipalKind::System {
            let asked = CheckFor { tool: Some(name.to_owned()), principal: Some(principal.clone()), queued: true, sight: true, ..CheckFor::default() };
            return Ok(match self.check_for(asked).await? {
                CheckedFor::Allow(visibility) => visibility,
                CheckedFor::Refused { .. } => sees_nothing(),
            });
        }
        let _serial = self.scope.serial.lock().await;
        let target = self.rt.0.registry.get(name);
        let (Some(target), Some(db)) = (target, self.scope.db().cloned()) else { return Ok(sees_nothing()) };
        let savepoint = format!("sight_{}", self.scope.next_savepoint());
        db.batch(&format!("SAVEPOINT {savepoint}")).await?;
        let checked = CheckedTool {
            name: name.to_owned(),
            permission: Some(Right::from(target.permission)),
            action_class: Some(target.action_class),
            owner: target.owner,
            history: target.history,
            any_role: target.any_role,
            ..CheckedTool::default()
        };
        let mut request = PermissionRequest::new(TenantContext::new(tenant.account_id.clone(), tenant.sub_account_id.clone(), principal.clone(), 1), self.call.surface, checked);
        request.db = Some(db.clone());
        request.queued = true;
        request.for_another = true;
        request.sight = true;
        let decision = self.rt.0.permissions.check(&request).await;
        discard(&db, &savepoint).await?;
        Ok(seen_of(&decision?))
    }

    pub async fn check_for(&self, asked: CheckFor) -> Result<CheckedFor, Error> {
        let _serial = self.scope.serial.lock().await;
        let target = match &asked.tool {
            None => Some(self.call.tool.clone()),
            Some(name) => self.rt.0.registry.get(name),
        };
        let Some(target) = target else {
            return Ok(CheckedFor::Refused { approval_required: false, reason: format!("There is no tool named \"{}\".", asked.tool.clone().unwrap_or_default()) });
        };
        if asked.called {
            let by_code = if self.call.through_code.is_some() { Runtime::within_code_scopes(self.call, target.name, target.permission.module, target.permission.action) } else { Ok(()) };
            if let Err(refused) = by_code {
                return Ok(CheckedFor::Refused { approval_required: false, reason: refused.message });
            }
            if self.call.held_to.as_ref().and_then(|held| held.tools.as_ref()).is_some_and(|tools| !tools.iter().any(|name| name == target.name)) {
                return Ok(CheckedFor::Refused { approval_required: false, reason: format!("The tools it is tested with do not include {}.", target.name) });
            }
        }
        let right = asked.permission.clone().unwrap_or_else(|| (target.permission.module.to_owned(), target.permission.action));
        let Some(db) = self.scope.db().cloned() else {
            return Ok(CheckedFor::Refused { approval_required: false, reason: "Not checked: the runtime has no database.".into() });
        };
        let tenant = self.call.tenant();
        let own = &tenant.principal;
        let another = asked.principal.clone().filter(|other| !(other.kind == own.kind && other.id == own.id && other.on_behalf_of == own.on_behalf_of));
        let place = match &asked.sub_account_id {
            None => tenant.sub_account_id.clone(),
            Some(place) => place.clone(),
        };
        let savepoint = format!("check_{}", self.scope.next_savepoint());
        db.batch(&format!("SAVEPOINT {savepoint}")).await?;
        let outcome = async {
            if place != tenant.sub_account_id {
                let entered = match &place {
                    None => false,
                    Some(id) => self.rt.enter_sub_account(self.scope, &tenant, id).await?,
                };
                if !entered {
                    return Ok(CheckedFor::Refused { approval_required: false, reason: "Not found.".into() });
                }
            }
            let mut at = tenant.in_sub_account(place.clone());
            if let Some(other) = &another {
                at.principal = other.clone();
                at.permission_version = 1;
            }
            let tool = if asked.tool.is_none() {
                self.rt.may_request(self.call, self.scope, &right.0, right.1, false).tool
            } else {
                let mut tool = Runtime::checked_tool_of(&target);
                if let Some((module, action)) = &asked.permission {
                    tool.any_role = false;
                    tool.permission = Some(Right { module: module.clone(), action: *action });
                }
                tool
            };
            let mut request = PermissionRequest::new(at, asked.surface.unwrap_or(self.call.surface), tool);
            request.input = asked.input.clone().unwrap_or_else(|| Value::Object(Default::default()));
            request.db = Some(db.clone());
            request.queued = another.is_some() || asked.queued;
            request.started_with = asked.started_with.clone();
            request.for_another = another.is_some();
            request.sight = asked.sight;
            let decision = if another.is_some() { self.rt.0.permissions.check(&request).await? } else { self.rt.decide(self.call, &request).await? };
            Ok(match decision {
                PermissionDecision::Allow { visibility, .. } => CheckedFor::Allow(visibility.unwrap_or_else(sees_nothing)),
                PermissionDecision::Deny { reason, .. } => CheckedFor::Refused { approval_required: false, reason },
                PermissionDecision::ApprovalRequired { reason, .. } => CheckedFor::Refused { approval_required: true, reason },
            })
        }
        .await;
        discard(&db, &savepoint).await?;
        outcome
    }

    pub async fn callable(&self, names: &[String]) -> Result<Vec<String>, Error> {
        let _serial = self.scope.serial.lock().await;
        let Some(db) = self.scope.db().cloned() else { return Ok(Vec::new()) };
        let savepoint = format!("check_{}", self.scope.next_savepoint());
        db.batch(&format!("SAVEPOINT {savepoint}")).await?;
        let outcome = self.rt.callable_on(&db, &self.call.tenant(), self.call.surface, names).await;
        discard(&db, &savepoint).await?;
        outcome
    }

    pub async fn reaches(&self, sub_account_id: &str) -> Result<bool, Error> {
        let tenant = self.call.tenant();
        if Some(sub_account_id) == tenant.sub_account_id.as_deref() {
            return Ok(true);
        }
        let Some(db) = self.scope.db() else { return Ok(false) };
        if !is_uuid(sub_account_id) {
            return Ok(false);
        }
        if tenant.sub_account_id.is_none() {
            let row = db.query_opt("SELECT $1::uuid = ANY ((SELECT tenancy.sub_account_ids())::uuid[]) AS ok", params![sub_account_id]).await?;
            return Ok(row.and_then(|r| r.bool("ok")) == Some(true));
        }
        let Some(database) = &self.rt.0.database else { return Ok(false) };
        match database.with_side_tenant(&tenant.in_sub_account(Some(sub_account_id.to_owned())), |_| async { Ok(true) }).await {
            Ok(reached) => Ok(reached),
            Err(Error::Db(error)) if error.is_tenant_access() => Ok(false),
            Err(error) => Err(error),
        }
    }
}
