// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::future::Future;
use std::sync::Arc;

use async_trait::async_trait;
use madops_base_core::bearer::{hide_secrets, hide_secrets_in};
use madops_base_core::clock::SharedClock;
use madops_base_core::context::{ChangeLine, Ctx, Place};
use madops_base_core::db::{Database, Db, Param, TxOptions};
use madops_base_core::error::{Error, ErrorCode, ToolError};
use madops_base_core::ids::new_id;
use madops_base_core::json::iso_ms;
use madops_base_core::outbox::{ActionInput, AppendOptions, append_action};
use madops_base_core::permission::{ApprovalSource, ApprovalStatus, PermissionRequest};
use madops_base_core::tenant::TenantContext;
use madops_base_core::tool::{ActionClass, CostEstimate};
use madops_base_roles::ids_in;
use madops_base_runtime::operations::hash_input;
use serde_json::{Map, Value, json};

use super::approval::{APPROVAL_KIND, APPROVAL_TTL_MS, APPROVAL_WORK_KIND, ApprovalRow, COLUMNS, as_record, find_approval, is_uuid_text, status_of};
use crate::links::{ToolLink, tool_link_path};

pub const WAITING_CAP: i64 = 20;
pub const REQUEST_ACTION: &str = "approvals.request";

pub type ApprovalUrl = Arc<dyn Fn(&str) -> String + Send + Sync>;

#[async_trait]
pub trait ApprovalHost: Send + Sync {
    async fn app_host(&self, account_id: &str, sub_account_id: Option<&str>) -> Option<String>;
}
pub type Shown = Arc<dyn Fn(&str, &Value) -> Value + Send + Sync>;
pub type CountOf = Arc<dyn Fn(&PermissionRequest) -> Option<i64> + Send + Sync>;

pub struct ApprovalSourceOptions {
    pub database: Database,
    pub clock: SharedClock,
    pub ttl_ms: Option<i64>,
    pub url: Option<ApprovalUrl>,
    pub link_key: Option<Vec<u8>>,
    pub count_of: Option<CountOf>,
    pub host: Option<Arc<dyn ApprovalHost>>,
    pub shown: Shown,
}

pub fn count_from_input(request: &PermissionRequest) -> Option<i64> {
    if let Some(count) = request.count {
        return Some(count as i64);
    }
    let Value::Object(input) = &request.input else { return None };
    for key in ["ids", "recordIds"] {
        if let Some(Value::Array(items)) = input.get(key) {
            return Some(items.len() as i64);
        }
    }
    None
}

fn amount_covers(row: &ApprovalRow, cost: Option<&CostEstimate>) -> bool {
    let Some(held) = row.amount_number() else { return cost.is_none() && row.currency.is_none() };
    let Some(cost) = cost else { return true };
    row.currency.as_deref() == Some(cost.currency.as_str()) && (cost.amount_micros as f64) <= held
}

fn same_action(row: &ApprovalRow, request: &PermissionRequest) -> bool {
    let tenant = &request.tenant;
    row.account_id == tenant.account_id
        && row.sub_account_id == tenant.sub_account_id
        && row.principal_kind == tenant.principal.kind.as_str()
        && row.principal_id == tenant.principal.id
        && row.on_behalf_of == tenant.principal.on_behalf_of
        && row.through == request.through_code
        && row.tool == request.tool.name
        && row.input_hash == hash_input(&request.tool.name, &request.input)
}

fn same_call(row: &ApprovalRow, request: &PermissionRequest) -> bool {
    same_action(row, request) && amount_covers(row, request.cost_estimate.as_ref())
}

fn at(ms: i64) -> Param {
    Param::Text(iso_ms(ms))
}

pub async fn waiting_request_of(db: &Db, tenant: &TenantContext, tool: &str, input: &Value) -> Result<Option<String>, Error> {
    let row = db
        .query_opt(
            "SELECT id FROM approvals
     WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2 AND principal_kind = $3 AND principal_id = $4
       AND on_behalf_of IS NOT DISTINCT FROM $5 AND tool = $6 AND input_hash = $7 AND status = 'waiting'
     ORDER BY created_at DESC LIMIT 1",
            &[
                Param::from(tenant.account_id.as_str()),
                Param::from(tenant.sub_account_id.clone()),
                Param::from(tenant.principal.kind.as_str()),
                Param::from(tenant.principal.id.as_str()),
                Param::from(tenant.principal.on_behalf_of.clone()),
                Param::from(tool),
                Param::from(hash_input(tool, input)),
            ],
        )
        .await?;
    Ok(row.and_then(|r| r.str("id")))
}

pub async fn standing_request_input(ctx: &Ctx, tool: &str, naming: &Value) -> Result<Option<Value>, Error> {
    let handed: Vec<&str> = ctx.run_approvals.iter().map(String::as_str).filter(|id| is_uuid_text(id)).collect();
    if handed.is_empty() {
        return Ok(None);
    }
    let row = ctx
        .db()?
        .query_opt(
            "SELECT input FROM approvals
     WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2 AND principal_kind = $3 AND principal_id = $4
       AND on_behalf_of IS NOT DISTINCT FROM $5 AND through IS NOT DISTINCT FROM $6 AND tool = $7 AND input @> $8
       AND id = ANY ($9::uuid[]) AND status IN ('waiting', 'approved', 'rejected') AND expires_at > $10
     ORDER BY created_at DESC LIMIT 1",
            &[
                Param::from(ctx.tenant.account_id.as_str()),
                Param::from(ctx.tenant.sub_account_id.clone()),
                Param::from(ctx.tenant.principal.kind.as_str()),
                Param::from(ctx.tenant.principal.id.as_str()),
                Param::from(ctx.tenant.principal.on_behalf_of.clone()),
                Param::from(ctx.through_code.clone()),
                Param::from(tool),
                Param::json(naming),
                Param::array(&handed),
                at(ctx.now()),
            ],
        )
        .await?;
    Ok(row.map(|r| r.value("input")))
}

pub async fn withdraw_request(db: &Db, approval_id: &str, reason: &str) -> Result<bool, Error> {
    let row = db.query_opt("SELECT public.approvals_withdraw($1, $2) AS done", &[Param::from(approval_id), Param::from(reason)]).await?;
    Ok(row.and_then(|r| r.bool("done")) == Some(true))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Decision {
    pub status: String,
    pub decided_by: Option<String>,
    pub reason: Option<String>,
}

pub async fn decision_of(db: &Db, account_id: &str, approval_id: &str, now: i64) -> Result<Option<Decision>, Error> {
    let sql = format!("SELECT {COLUMNS}, (SELECT u.name FROM users u WHERE u.account_id = a.account_id AND u.id = a.decided_by) AS decider
       FROM approvals a WHERE a.account_id = $1 AND a.id = $2");
    let found = db.query_opt(&sql, &[Param::from(account_id), Param::from(approval_id)]).await?;
    Ok(found.map(|r| {
        let row = ApprovalRow::from_row(&r);
        Decision { status: status_of(&row, now), decided_by: r.str("decider"), reason: row.decision_reason }
    }))
}

struct Source {
    options: ApprovalSourceOptions,
}

pub fn create_approval_source(options: ApprovalSourceOptions) -> Arc<dyn ApprovalSource> {
    Arc::new(Source { options })
}

impl Source {
    fn now(&self) -> i64 {
        self.options.clock.now()
    }

    async fn in_call<T, F, Fut>(&self, request: &PermissionRequest, work: F) -> Result<T, Error>
    where
        F: FnOnce(Db) -> Fut,
        Fut: Future<Output = Result<T, Error>>,
    {
        match &request.db {
            Some(db) => work(db.clone()).await,
            None => self.options.database.with_tenant(&request.tenant, &TxOptions::default(), work).await,
        }
    }
}

async fn link_to(db: &Db, key: &[u8], app_host: Option<&dyn ApprovalHost>, account_id: &str, id: &str, sub_account_id: Option<String>, expires_at: i64) -> Result<String, Error> {
    let brand_host = match app_host {
        Some(found) => found.app_host(account_id, sub_account_id.as_deref()).await.filter(|host| madops_base_shared::routable(host)),
        None => None,
    };
    let host = match brand_host {
        Some(host) => host,
        None => db.query_opt("SELECT current_setting('mados.request_host', true) AS host", &[]).await?.and_then(|r| r.str("host")).unwrap_or_default(),
    };
    let mut input = Map::new();
    input.insert("id".into(), Value::String(id.to_owned()));
    let path = tool_link_path(key, &ToolLink { tool: "approvals.get".into(), input, sub_account_id, expires_at: expires_at as f64 });
    Ok(if host.is_empty() { path } else { format!("https://{host}{path}") })
}

fn takes_json(request: &PermissionRequest) -> String {
    let takes: Vec<Value> = request.takes.as_deref().unwrap_or_default().iter().map(|(module, action)| json!({ "module": module, "action": action.as_str() })).collect();
    serde_json::to_string(&takes).unwrap_or_else(|_| "[]".into())
}

#[async_trait]
impl ApprovalSource for Source {
    async fn request(&self, request: &PermissionRequest, reason: &str) -> Result<(String, Option<String>), Error> {
        let tenant = request.tenant.clone();
        let tool = request.tool.clone();
        let cost = request.cost_estimate.clone();
        let reason = hide_secrets(reason);
        let input_hash = hash_input(&tool.name, &request.input);
        let at_ms = self.now();
        let ttl = self.options.ttl_ms.unwrap_or(APPROVAL_TTL_MS);
        let link_key = if self.options.url.is_some() { None } else { self.options.link_key.clone() };
        let app_host = self.options.host.clone();
        let account_id = tenant.account_id.clone();
        let count = self.options.count_of.as_ref().map_or_else(|| count_from_input(request), |count_of| count_of(request));
        let filed = self
            .in_call(request, |db| async move {
                let offered = |db: Db, id: String, sub: Option<String>, expires: i64| {
                    let key = link_key.clone();
                    let app_host = app_host.clone();
                    let account_id = account_id.clone();
                    async move {
                        match key {
                            None => Ok::<_, Error>((id, None)),
                            Some(key) => {
                                let url = link_to(&db, &key, app_host.as_deref(), &account_id, &id, sub, expires).await?;
                                Ok((id, Some(url)))
                            }
                        }
                    }
                };
                let waiting = db
                    .query_opt(
                        "SELECT id, sub_account_id, expires_at FROM approvals
           WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2 AND principal_kind = $3 AND principal_id = $4
             AND on_behalf_of IS NOT DISTINCT FROM $5 AND tool = $6 AND input_hash = $7
             AND amount_micros IS NOT DISTINCT FROM $8 AND currency IS NOT DISTINCT FROM $9
             AND status = 'waiting' AND expires_at > $10 AND through IS NOT DISTINCT FROM $11
           ORDER BY created_at DESC LIMIT 1",
                        &[
                            Param::from(tenant.account_id.as_str()),
                            Param::from(tenant.sub_account_id.clone()),
                            Param::from(tenant.principal.kind.as_str()),
                            Param::from(tenant.principal.id.as_str()),
                            Param::from(tenant.principal.on_behalf_of.clone()),
                            Param::from(tool.name.as_str()),
                            Param::from(input_hash.as_str()),
                            Param::from(cost.as_ref().map(|c| c.amount_micros)),
                            Param::from(cost.as_ref().map(|c| c.currency.clone())),
                            at(at_ms),
                            Param::from(request.through_code.clone()),
                        ],
                    )
                    .await?;
                if let Some(existing) = waiting {
                    return offered(db.clone(), existing.string("id"), existing.str("sub_account_id"), existing.ms("expires_at").unwrap_or(0)).await;
                }
                let lock_key = ["approvals", tenant.account_id.as_str(), tenant.sub_account_id.as_deref().unwrap_or(""), tenant.principal.kind.as_str(), tenant.principal.id.as_str()].join("|");
                db.query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))", &[Param::from(lock_key)]).await?;
                let open = db
                    .query_opt(
                        "SELECT count(*) AS n FROM approvals
           WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2 AND principal_kind = $3 AND principal_id = $4
             AND status = 'waiting' AND expires_at > $5",
                        &[
                            Param::from(tenant.account_id.as_str()),
                            Param::from(tenant.sub_account_id.clone()),
                            Param::from(tenant.principal.kind.as_str()),
                            Param::from(tenant.principal.id.as_str()),
                            at(at_ms),
                        ],
                    )
                    .await?;
                if open.and_then(|r| r.i64("n")).unwrap_or(0) >= WAITING_CAP {
                    return Err(ToolError::new(
                        ErrorCode::QuotaExceeded,
                        format!("You already have {WAITING_CAP} requests waiting for a person here. Ask again once some are decided or expire."),
                    )
                    .into());
                }
                let shown = hide_secrets_in(&(self.options.shown)(tool.invoked_name.as_deref().unwrap_or(&tool.name), &request.input));
                let covers = request.covers.as_ref().map(|c| serde_json::to_string(&json!({ "tool": c.tool, "costEstimate": c.cost_estimate })).unwrap_or_default());
                let sql = format!(
                    "INSERT INTO approvals (account_id, sub_account_id, id, principal_kind, principal_id, on_behalf_of, surface, tool, module,
             action, action_class, input, input_hash, sensitive, record_count, amount_micros, currency, cost_description, reason,
             created_at, expires_at, rights, through, named_sub_accounts, covers)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, $22, $23,
             ARRAY(SELECT s.id FROM sub_accounts s WHERE s.account_id = $1 AND s.id = ANY ($24::uuid[]) ORDER BY s.id),
             $25::jsonb)
           RETURNING {COLUMNS}"
                );
                let made = db
                    .query_opt(
                        &sql,
                        &[
                            Param::from(tenant.account_id.as_str()),
                            Param::from(tenant.sub_account_id.clone()),
                            Param::from(new_id()),
                            Param::from(tenant.principal.kind.as_str()),
                            Param::from(tenant.principal.id.as_str()),
                            Param::from(tenant.principal.on_behalf_of.clone()),
                            Param::from(request.surface.as_str()),
                            Param::from(tool.name.as_str()),
                            Param::from(tool.module()),
                            Param::from(tool.action().as_str()),
                            Param::from(tool.class().as_str()),
                            Param::json(&shown),
                            Param::from(input_hash.as_str()),
                            Param::from(request.sensitive),
                            Param::from(count),
                            Param::from(cost.as_ref().map(|c| c.amount_micros)),
                            Param::from(cost.as_ref().map(|c| c.currency.clone())),
                            Param::from(cost.as_ref().map(|c| c.description.clone())),
                            Param::from(reason.as_str()),
                            at(at_ms),
                            at(at_ms + ttl),
                            Param::Text(takes_json(request)),
                            Param::from(request.through_code.clone()),
                            Param::array(&ids_in(&request.input)),
                            Param::from(covers),
                        ],
                    )
                    .await?;
                let Some(made) = made else { return Err(Error::other("approvals: the new request was not returned")) };
                let row = ApprovalRow::from_row(&made);
                let mut lines = vec![ChangeLine {
                    sub_account: Place::of(row.sub_account_id.clone()),
                    ..ChangeLine::new(APPROVAL_KIND, row.id.clone(), None, Some(as_record(&row, &self.options.shown)), None, row.version_number())
                }];
                if let Some(work) = &tenant.work {
                    let mut after = Map::new();
                    after.insert("approval".into(), Value::String(row.id.clone()));
                    after.insert("work".into(), Value::String(work.kind.clone()));
                    lines.push(ChangeLine { sub_account: Place::of(row.sub_account_id.clone()), ..ChangeLine::new(APPROVAL_WORK_KIND, work.id.clone(), None, Some(after), None, 1) });
                }
                let action = ActionInput { action: REQUEST_ACTION.into(), action_class: Some(ActionClass::Irreversible), reason: Some(reason.clone()), lines, ..ActionInput::default() };
                append_action(&db, &tenant, &action, &AppendOptions::default()).await?;
                offered(db.clone(), row.id.clone(), row.sub_account_id.clone(), row.expires_at).await
            })
            .await?;
        match &self.options.url {
            Some(url) => {
                let link = url(&filed.0);
                Ok((filed.0, Some(link)))
            }
            None => Ok(filed),
        }
    }

    async fn status(&self, approval_id: &str, request: &PermissionRequest) -> Result<ApprovalStatus, Error> {
        let at_ms = self.now();
        let approval_id = approval_id.to_owned();
        self.in_call(request, |db| async move {
            let Some(row) = find_approval(&db, &request.tenant.account_id, &approval_id, true).await? else { return Ok(ApprovalStatus::Unknown) };
            if !same_action(&row, request) {
                return Ok(ApprovalStatus::Unknown);
            }
            let status = status_of(&row, at_ms);
            let covers = amount_covers(&row, request.cost_estimate.as_ref());
            if !covers && status != "waiting" && status != "approved" {
                return Ok(ApprovalStatus::Unknown);
            }
            Ok(match status.as_str() {
                "waiting" => {
                    if covers {
                        ApprovalStatus::Pending
                    } else {
                        ApprovalStatus::Outgrown
                    }
                }
                "rejected" => ApprovalStatus::Declined,
                "expired" => ApprovalStatus::Expired,
                "used" => {
                    if row.used_by_operation.is_some() && row.used_by_operation == request.operation_id {
                        ApprovalStatus::UsedByThisOperation
                    } else {
                        ApprovalStatus::Unknown
                    }
                }
                "approved" => {
                    let used = db
                        .execute(
                            "UPDATE approvals SET status = 'used', used_at = $3, used_by_operation = $4, version = version + 1
               WHERE account_id = $1 AND id = $2 AND status = 'approved'",
                            &[Param::from(row.account_id.as_str()), Param::from(row.id.as_str()), at(at_ms), Param::from(if covers { request.operation_id.clone() } else { None })],
                        )
                        .await?;
                    if used != 1 {
                        ApprovalStatus::Unknown
                    } else if covers {
                        ApprovalStatus::Approved
                    } else {
                        ApprovalStatus::Outgrown
                    }
                }
                _ => ApprovalStatus::Unknown,
            })
        })
        .await
    }

    async fn approved_micros(&self, approval_id: &str, request: &PermissionRequest) -> Result<Option<Option<i64>>, Error> {
        let now = self.now();
        let approval_id = approval_id.to_owned();
        let read = self
            .in_call(request, |db| async move {
                let Some(row) = find_approval(&db, &request.tenant.account_id, &approval_id, false).await? else { return Ok(None) };
                if !same_call(&row, request) || row.amount_micros.is_none() {
                    return Ok(None);
                }
                if status_of(&row, now) != "used" || row.used_by_operation != request.operation_id {
                    return Ok(None);
                }
                Ok(row.amount_number().map(|n| n as i64))
            })
            .await?;
        Ok(Some(read))
    }

    async fn decision(&self, approval_id: &str, request: &PermissionRequest) -> Result<Option<(Option<String>, Option<String>)>, Error> {
        let now = self.now();
        let approval_id = approval_id.to_owned();
        self.in_call(request, |db| async move {
            let decided = decision_of(&db, &request.tenant.account_id, &approval_id, now).await?;
            Ok(decided.map(|d| (d.decided_by, d.reason)))
        })
        .await
    }

    async fn standing(&self, approval_id: &str, request: &PermissionRequest) -> Result<Option<ApprovalStatus>, Error> {
        let now = self.now();
        let approval_id = approval_id.to_owned();
        self.in_call(request, |db| async move {
            let row = find_approval(&db, &request.tenant.account_id, &approval_id, false).await?;
            Ok(row.filter(|row| same_action(row, request)).and_then(|row| match status_of(&row, now).as_str() {
                "approved" => Some(ApprovalStatus::Approved),
                "waiting" => Some(ApprovalStatus::Pending),
                "rejected" => Some(ApprovalStatus::Declined),
                "expired" => Some(ApprovalStatus::Expired),
                _ => None,
            }))
        })
        .await
    }
}
