// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use madops_base_core::context::CallResult;
use madops_base_core::db::TxOptions;
use madops_base_core::error::{Error, ErrorCode, ToolError, unauthenticated};
use madops_base_core::ids::is_uuid;
use madops_base_core::params;
use madops_base_core::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base_core::tool::{IngressRequest, SignedIngress, Surface, Tool, VerifiedEvent};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::oneshot;

use crate::call::{CallOptions, Fail, lock};
use crate::operations::hash_input;
use crate::runtime::{boxed, Origin, Runtime};

const INGRESS_AT_ONCE: u32 = 2;
const RECEIVED_AT_ONCE: usize = 4;
const INGRESS_WAIT: Duration = Duration::from_millis(3_000);
const INGRESS_WAITING: usize = 256;

#[derive(Clone, Debug, Default)]
pub struct ReceiveOptions {
    pub surface: Option<Surface>,
    pub request: Option<IngressRequest>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KeptInboundEvent {
    pub v: u8,
    pub tool: String,
    pub input: Value,
    pub verified: VerifiedEvent,
    pub surface: Surface,
    pub at: String,
}

#[async_trait]
pub trait InboundArchive: Send + Sync {
    async fn keep(&self, event: &KeptInboundEvent) -> Result<(), Error>;
    fn open(&self, message: &Value) -> Option<KeptInboundEvent>;
}

pub trait RefusedEvents: Send + Sync {
    fn refused(&self, tool: &str, reason: &str);
}

#[derive(Default)]
struct Slot {
    running: u32,
    waiting: VecDeque<(u64, oneshot::Sender<()>)>,
}

#[derive(Default)]
pub(crate) struct Slots {
    held: Mutex<HashMap<String, Slot>>,
    next: Mutex<u64>,
}

impl Slots {
    async fn take(&self, slot: &str, limit: u32) -> bool {
        let (id, woken) = {
            let mut held = lock(&self.held);
            let state = held.entry(slot.to_owned()).or_default();
            if state.running < limit {
                state.running += 1;
                return true;
            }
            if state.waiting.len() >= INGRESS_WAITING {
                return false;
            }
            let id = {
                let mut next = lock(&self.next);
                *next += 1;
                *next
            };
            let (wake, woken) = oneshot::channel();
            state.waiting.push_back((id, wake));
            (id, woken)
        };
        tokio::pin!(woken);
        if let Ok(Ok(())) = tokio::time::timeout(INGRESS_WAIT, &mut woken).await {
            return true;
        }
        let mut held = lock(&self.held);
        let Some(state) = held.get_mut(slot) else { return true };
        match state.waiting.iter().position(|(waiting, _)| *waiting == id) {
            Some(at) => {
                state.waiting.remove(at);
                false
            }
            None => true,
        }
    }

    fn release(&self, slot: &str) {
        let mut held = lock(&self.held);
        let Some(state) = held.get_mut(slot) else { return };
        while let Some((_, wake)) = state.waiting.pop_front() {
            if wake.send(()).is_ok() {
                return;
            }
        }
        state.running = state.running.saturating_sub(1);
        if state.running == 0 && state.waiting.is_empty() {
            held.remove(slot);
        }
    }
}

struct Taken<'a> {
    slots: &'a Slots,
    slot: String,
}

impl Drop for Taken<'_> {
    fn drop(&mut self) {
        self.slots.release(&self.slot);
    }
}

#[derive(Clone, Copy)]
struct Arrived<'a> {
    tool: &'a Tool,
    ingress: &'a SignedIngress,
    given: &'a Value,
    parsed: &'a Value,
    input: &'a Value,
    request: &'a IngressRequest,
    surface: Surface,
}

fn together(mut results: Vec<CallResult>) -> CallResult {
    let again = |result: &CallResult| matches!(result, CallResult::Err(error) if error.status() == 429 || error.status() == 409 || error.status() >= 500);
    let at = results.iter().position(again).or_else(|| results.iter().position(|result| matches!(result, CallResult::Ok { .. }))).unwrap_or(0);
    results.swap_remove(at)
}

fn is_verified(verified: &VerifiedEvent) -> bool {
    let units = verified.event_id.encode_utf16().count();
    is_uuid(&verified.connection_id) && is_uuid(&verified.account_id) && verified.sub_account_id.as_deref().is_none_or(is_uuid) && units > 0 && units <= 512
}

pub(crate) fn event_operation_id(event_id: &str) -> String {
    format!("event:{}", &hash_input("event", &Value::String(event_id.to_owned()))[..40])
}

fn iso(millis: i64) -> String {
    chrono::DateTime::from_timestamp_millis(millis).unwrap_or_default().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

impl Runtime {
    pub async fn receive(&self, name: &str, input: Value, options: ReceiveOptions) -> CallResult {
        let this = self.clone();
        let host = madops_base_core::db::request_host();
        let task = tokio::spawn({
            let name = name.to_owned();
            madops_base_core::db::REQUEST_HOST.scope(host, async move { this.receive_here(&name, input, options).await })
        });
        match task.await {
            Ok(result) => result,
            Err(joined) => {
                let message = joined.try_into_panic().ok().and_then(|p| p.downcast_ref::<String>().cloned().or_else(|| p.downcast_ref::<&str>().map(|s| (*s).to_owned()))).unwrap_or_else(|| "the call stopped".into());
                self.failure(Fail::Error(Error::Other(message)), name)
            }
        }
    }

    pub async fn receive_kept(&self, message: &Value) -> CallResult {
        let this = self.clone();
        let host = madops_base_core::db::request_host();
        let message = message.clone();
        let task = tokio::spawn(madops_base_core::db::REQUEST_HOST.scope(host, async move { this.receive_kept_here(&message).await }));
        match task.await {
            Ok(result) => result,
            Err(joined) => {
                let message = joined.try_into_panic().ok().and_then(|p| p.downcast_ref::<String>().cloned().or_else(|| p.downcast_ref::<&str>().map(|s| (*s).to_owned()))).unwrap_or_else(|| "the call stopped".into());
                self.failure(Fail::Error(Error::Other(message)), "(kept)")
            }
        }
    }

    async fn receive_kept_here(&self, message: &Value) -> CallResult {
        let kept = self.seams().find::<dyn InboundArchive>().and_then(|inbound| inbound.open(message));
        let Some(kept) = kept else { return self.refuse_event("(kept)", "a kept event without our seal") };
        let name = kept.tool.as_str();
        let Some(tool) = self.registry().get(name) else { return self.refuse_event(name, "no tool by this name takes signed events") };
        let Some(ingress) = &tool.ingress else { return self.refuse_event(name, "no tool by this name takes signed events") };
        let verified = &kept.verified;
        if !is_verified(verified) {
            return self.refuse_event(name, "the kept event names no connection");
        }
        let tenant = TenantContext::new(verified.account_id.clone(), verified.sub_account_id.clone(), Principal::new(PrincipalKind::Provider, verified.connection_id.clone()), 1);
        let guide = self.guide_of(name, &tenant, None).await;
        let call = CallOptions::new(tenant, kept.surface);
        let prepared = match self.prepare(name, &kept.input, &call, Origin { event_id: Some(verified.event_id.clone()), guide, ..Origin::default() }) {
            Ok(prepared) => prepared,
            Err(fail) => return self.failure(fail, name),
        };
        let refused = || self.refuse_event(name, "the connection is not live at the scope it was kept with");
        match boxed(|| self.in_transaction_or(prepared, None, Some(&refused))).await {
            Ok(CallResult::Ok { data, operation: Some(operation) }) if operation.replayed && ingress.replayed.is_some() => {
                let replayed = ingress.replayed.as_ref().map_or(Value::Null, |replayed| replayed(data));
                match Self::parse_output(&tool, replayed) {
                    Ok(data) => CallResult::Ok { data, operation: Some(operation) },
                    Err(fail) => self.failure(fail, name),
                }
            }
            Ok(result) => result,
            Err(fail) => self.failure(fail, name),
        }
    }

    fn refuse_event(&self, name: &str, reason: &str) -> CallResult {
        if let Some(hook) = self.seams().find::<dyn RefusedEvents>() {
            hook.refused(name, reason);
        }
        CallResult::Err(unauthenticated())
    }

    async fn receive_here(&self, name: &str, input: Value, receiving: ReceiveOptions) -> CallResult {
        let Some(tool) = self.registry().get(name) else { return self.refuse_event(name, "no tool by this name takes signed events") };
        let Some(ingress) = &tool.ingress else { return self.refuse_event(name, "no tool by this name takes signed events") };
        let given = if input.is_null() { Value::Object(serde_json::Map::new()) } else { input.clone() };
        let Ok(parsed) = tool.input.parse(&given) else { return self.refuse_event(name, "the input does not match the tool") };
        let request = receiving.request.clone().unwrap_or_default();
        let asked = IngressRequest { now: Some(self.now()), ..request.clone() };
        let verified = match &ingress.verify_all {
            Some(verify_all) => verify_all(parsed.clone(), asked).await,
            None => (ingress.verify)(parsed.clone(), asked).await.map(|verified| verified.map(|one| vec![one])),
        };
        let verified: Vec<VerifiedEvent> = match verified {
            Ok(Some(verified)) if verified.is_empty() => return CallResult::Ok { data: serde_json::json!({"applied": false}), operation: None },
            Ok(verified) => verified.into_iter().flatten().filter(is_verified).collect(),
            Err(error) => return self.failure(Fail::Error(error), name),
        };
        if verified.is_empty() {
            return self.refuse_event(name, "the signature did not verify");
        }
        let event = Arrived { tool: &tool, ingress, given: &given, parsed: &parsed, input: &input, request: &request, surface: receiving.surface.unwrap_or(Surface::Rest) };
        let mut results = Vec::with_capacity(verified.len());
        for some in verified.chunks(RECEIVED_AT_ONCE) {
            results.extend(futures::future::join_all(some.iter().map(|verified| self.receive_verified(&event, verified))).await);
        }
        together(results)
    }

    async fn receive_verified(&self, event: &Arrived<'_>, verified: &VerifiedEvent) -> CallResult {
        let Arrived { tool, ingress, given, parsed, input, request, surface } = *event;
        let name = tool.name;
        let tenant = TenantContext::new(verified.account_id.clone(), verified.sub_account_id.clone(), Principal::new(PrincipalKind::Provider, verified.connection_id.clone()), 1);
        let quota = ingress.quota.as_ref().and_then(|quota| quota(parsed, request));
        let admit = async {
            if let (Some(quota), Some(database)) = (&quota, self.database()) {
                let values = params![event_operation_id(&verified.event_id), format!("{name}:{}", quota.key), i64::from(quota.calls), i64::from(quota.seconds)];
                let taken = database
                    .with_tenant(&tenant, &TxOptions::on_request(), |db| async move {
                        let row = db.query_opt("SELECT public.tool_ingress_quota_take($1, $2, $3, $4) AS wait", values).await?;
                        Ok(row.and_then(|row| row.i64("wait")).unwrap_or(0))
                    })
                    .await;
                let wait = match taken {
                    Ok(left) if left > 0 => Some(left),
                    Ok(_) => None,
                    Err(Error::Db(error)) if error.is_tenant_access() => None,
                    Err(error) => return self.failure(Fail::Error(error), name),
                };
                if let Some(wait) = wait {
                    let per = if quota.seconds == 1 { "second".to_owned() } else { format!("{} seconds", quota.seconds) };
                    let mut refused = ToolError::new(
                        ErrorCode::QuotaExceeded,
                        format!("This place takes at most {} of these events every {per}. Try again in {wait} second{}.", quota.calls, if wait == 1 { "" } else { "s" }),
                    );
                    refused.retry_after_seconds = Some(wait.unsigned_abs());
                    return CallResult::Err(refused);
                }
            }
            let loss = ingress.after_region_loss.as_ref().map_or("keep", |loss| loss(parsed));
            if let (Some(inbound), true) = (self.seams().find::<dyn InboundArchive>(), loss != "live") {
                let event = KeptInboundEvent { v: 1, tool: name.to_owned(), input: given.clone(), verified: verified.clone(), surface, at: iso(self.now()) };
                if let Err(error) = inbound.keep(&event).await {
                    self.report(&error.to_string(), name);
                    if loss == "keep" {
                        return CallResult::Err(ToolError::new(ErrorCode::Internal, "This event could not be kept for recovery yet, so it was not taken. Send it again."));
                    }
                }
            }
            let guide = self.guide_of(name, &tenant, None).await;
            let call = CallOptions::new(tenant.clone(), surface);
            let prepared = match self.prepare(name, input, &call, Origin { event_id: Some(verified.event_id.clone()), guide, ..Origin::default() }) {
                Ok(prepared) => prepared,
                Err(fail) => return self.failure(fail, name),
            };
            let refused = || self.refuse_event(name, "the connection is not live at the scope the verifier named");
            match boxed(|| self.in_transaction_or(prepared, None, Some(&refused))).await {
                Ok(CallResult::Ok { data, operation: Some(operation) }) if operation.replayed && ingress.replayed.is_some() => {
                    let replayed = ingress.replayed.as_ref().map_or(Value::Null, |replayed| replayed(data));
                    match Self::parse_output(tool, replayed) {
                        Ok(data) => CallResult::Ok { data, operation: Some(operation) },
                        Err(fail) => self.failure(fail, name),
                    }
                }
                Ok(result) => result,
                Err(fail) => self.failure(fail, name),
            }
        };
        let Some(quota) = &quota else { return admit.await };
        let slot = format!("{name}:{}:{}", quota.key, verified.sub_account_id.as_ref().unwrap_or(&verified.account_id));
        let slots = self.slots();
        if !slots.take(&slot, quota.at_once.unwrap_or(INGRESS_AT_ONCE)).await {
            let mut busy = ToolError::new(ErrorCode::QuotaExceeded, "This place is already taking as many of these events as it can at once. Try again in 1 second.");
            busy.retry_after_seconds = Some(1);
            return CallResult::Err(busy);
        }
        let _taken = Taken { slots, slot };
        admit.await
    }
}
