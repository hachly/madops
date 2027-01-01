// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::Instant;

use async_trait::async_trait;
use futures::stream::{self, StreamExt};
use madops_base::db::Param;
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::js::date_parse;
use madops_base::permission::{
    CheckedTool, GrantHolds, PermissionCheck, PermissionDecision, PermissionRequest,
};
use madops_base::reservations::{HeldItem, HoldRef, Reservations, ReserveAsk, Reserved};
use madops_base::runtime::operations::PostgresOperationStore;
use madops_base::runtime::{BatchCall, CallOptions, Runtime, RuntimeOptions, WalletRefusal};
use madops_base::seams::engine::{
    DEFAULT_SEND_TIMEOUT_MS, DispatchSender, LookupOptions, LookupResult, SendProvider,
    SENDER_REFUSED, SendRequest, SendResult, WEBHOOK_CHANNEL, backoff, dispatch_prepared, dispatch_sender, send_provider,
    send_providers,
};
use madops_base::shared::{EmailsInText, replace_emails, wallet_refused};
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::Surface;
use madops_base::{Platform, params, z};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    bound::{Answer, Window},
    harness, lock, log,
    queue::{away, frozen},
    state, system,
    watchdog::Watchdog,
};

const UNKNOWN: &str = "We cannot tell whether it went, so it is not sent again.";

struct Bucket {
    tokens: f64,
    at: Instant,
    next: f64,
}

struct SettlementPermissions(Arc<dyn PermissionCheck>);

#[async_trait]
impl PermissionCheck for SettlementPermissions {
    async fn check(&self, request: &PermissionRequest) -> Result<PermissionDecision, Error> {
        self.0.check(request).await
    }

    async fn check_across(
        &self,
        request: &PermissionRequest,
        sub_account_ids: &[String],
    ) -> Result<Option<BTreeMap<String, PermissionDecision>>, Error> {
        self.0.check_across(request, sub_account_ids).await
    }

    async fn check_many(
        &self,
        request: &PermissionRequest,
        tools: &[CheckedTool],
    ) -> Result<Vec<PermissionDecision>, Error> {
        self.0.check_many(request, tools).await
    }

    fn spends(&self) -> Option<Arc<dyn GrantHolds>> {
        None
    }
}

#[derive(Default)]
pub struct Dispatcher {
    settlements: OnceLock<Runtime>,
    watch: tokio::sync::OnceCell<Arc<Watchdog>>,
    previous: Mutex<Option<String>>,
    buckets: Mutex<HashMap<String, Bucket>>,
    #[cfg(feature = "harness")]
    pub rates: Mutex<HashMap<String, f64>>,
}

impl Dispatcher {
    fn settlements(&self, p: &Platform) -> &Runtime {
        self.settlements.get_or_init(|| {
            let platform = p.clone();
            Runtime::new(RuntimeOptions {
                registry: p.runtime().registry().clone(),
                permissions: Arc::new(SettlementPermissions(p.permissions())),
                operations: Arc::new(PostgresOperationStore),
                database: Some(p.database.clone()),
                journal: None,
                clock: p.clock.clone(),
                on_unexpected_error: Some(Arc::new(move |msg, tool| {
                    log(&platform, "dispatch_tool_error", json!({"tool":tool,"msg":msg}));
                })),
                undeclared_nested_writes: None,
                hidden_outputs: None,
                seams: p.seams.clone(),
            })
        })
    }

    fn take(&self, p: &Platform, channel: &str, key: &str, booked: bool) -> f64 {
        let mut rate: f64 = match channel {
            "sms" | "mms" => 1.,
            "whatsapp" => 80.,
            "facebook" | "instagram" => 40.,
            "telegram" => 30.,
            "tiktok" => 10.,
            "email" => 14.,
            _ => 0.,
        };
        if harness(p) {
            rate = 0.;
            #[cfg(feature = "harness")]
            if let Some(n) = lock(&self.rates).get(channel) {
                rate = *n
            }
        }
        if rate <= 0. || !rate.is_finite() {
            return 0.;
        }
        let now = Instant::now();
        let burst = rate.max(1.);
        let mut buckets = lock(&self.buckets);
        let bucket = buckets.entry(key.into()).or_insert(Bucket {
            tokens: burst,
            at: now,
            next: 0.,
        });
        let elapsed = now.duration_since(bucket.at).as_secs_f64();
        bucket.tokens = burst.min(bucket.tokens + elapsed * rate);
        bucket.at = now;
        bucket.next -= elapsed;
        if bucket.tokens >= 1. && (booked || bucket.next <= 0.) {
            bucket.tokens -= 1.;
            return 0.;
        }
        let wait = ((1. - bucket.tokens) / rate).max(0.);
        if booked {
            return wait;
        }
        let slot = wait.max(bucket.next);
        bucket.next = slot + 1. / rate;
        slot
    }
}

#[derive(Deserialize)]
struct Claim {
    sub_account_id: String,
    account_id: String,
    id: String,
    module: String,
    channel: String,
    purpose: String,
    reservation_id: Option<String>,
    sender: Value,
    contact_id: Option<String>,
    fence: String,
    queued_us: String,
    attempts: i64,
    send_state: i64,
    send_started_at: Option<String>,
    send_quarantine_s: Option<i64>,
    outcome: Value,
    source: Value,
    resends: i64,
    db_now: String,
    frozen: Option<String>,
    missed: Option<String>,
    #[serde(rename = "rateBucket")]
    rate_bucket: Option<String>,
    #[serde(skip)]
    held: Option<String>,
    #[serde(skip)]
    handed: bool,
}

enum Action {
    Settle(Value, Option<WalletRefusal>),
    Defer {
        delay: f64,
        unmark: bool,
        reset: bool,
        error: Value,
        outcome: Value,
        resent: bool,
    },
    Park(String),
    Drop { release: bool },
    Fenced,
}

fn defer(delay: f64, unmark: bool, error: Value) -> Action {
    let reset = matches!(error["code"].as_str(), Some("rate_slot" | "later"));
    Action::Defer {
        delay,
        unmark,
        reset,
        error,
        outcome: Value::Null,
        resent: false,
    }
}

fn timeout(provider: &Arc<dyn SendProvider>) -> i64 {
    provider
        .timeout_ms()
        .filter(|n| *n > 0)
        .unwrap_or(DEFAULT_SEND_TIMEOUT_MS)
}

fn quarantine(p: &Platform) -> i64 {
    if harness(p) { 266 } else { 56 }
}

pub async fn run(p: &Platform) -> Result<usize, Error> {
    let engine = state(p);
    let dispatcher = &engine.sender;
    let providers = send_providers(&p.seams);
    let watch = if providers.is_empty() {
        dispatcher.watch.get()
    } else {
        let watch = dispatcher.watch.get_or_try_init(|| {
            Watchdog::start(
                if harness(p) { 120_000 } else { 10_000 },
                crate::worker_id(p, "dispatch"),
            )
        }).await?;
        Some(watch)
    };
    let mut window = Window::new(watch.cloned());
    let longest = providers
        .iter()
        .map(|(_, provider)| timeout(provider))
        .max()
        .unwrap_or_default()
        .max(DEFAULT_SEND_TIMEOUT_MS);
    let extra = (longest - DEFAULT_SEND_TIMEOUT_MS + 999) / 1000;
    let previous = lock(&dispatcher.previous).clone();
    let (limit, next, place) = if previous.is_some() {
        (
            16,
            r#"next_place AS MATERIALIZED (
         (SELECT sub_account_id, 0 AS wrapped FROM engine.dispatch, held
           WHERE state = 0 AND run_at <= now() AND lease_until < now()
          AND (send_state = 1 OR NOT (held.purposes && ARRAY[purpose, '*'])) AND sub_account_id > $5::uuid ORDER BY sub_account_id LIMIT 1)
         UNION ALL
         (SELECT sub_account_id, 1 AS wrapped FROM engine.dispatch, held
           WHERE state = 0 AND run_at <= now() AND lease_until < now()
          AND (send_state = 1 OR NOT (held.purposes && ARRAY[purpose, '*'])) AND sub_account_id < $5::uuid ORDER BY sub_account_id LIMIT 1)
         ORDER BY wrapped LIMIT 1),"#,
            r#"AND sub_account_id = coalesce((SELECT sub_account_id FROM next_place), $5::uuid)"#,
        )
    } else {
        (50, "", "")
    };
    let lease = if harness(p) { 130 } else { 30 };
    let mut args = vec![
        Param::from(limit),
        Param::from(lease + extra),
        Param::from(crate::worker_id(p, "dispatch")),
        Param::from(quarantine(p) + extra),
    ];
    if let Some(prev) = &previous {
        args.push(Param::from(prev))
    }
    let away = away("d.account_id", "d.sub_account_id");
    let rows=system(p).await?.query(&format!(r#"WITH held AS (SELECT engine.held_purposes() AS purposes),
       {next}
       c AS (
         SELECT sub_account_id, account_id, id FROM engine.dispatch, held
          WHERE state = 0 AND run_at <= now() AND lease_until < now()
          AND (send_state = 1 OR NOT (held.purposes && ARRAY[purpose, '*'])) {place}
          ORDER BY run_at LIMIT $1 FOR UPDATE OF dispatch SKIP LOCKED)
       UPDATE engine.dispatch d
          SET fence = d.fence + 1, lease_until = now() + make_interval(secs => $2), lease_owner = $3,
              attempts = least(d.attempts + 1, 32000), claim_quarantine_s = $4
         FROM c
        WHERE d.sub_account_id = c.sub_account_id AND d.account_id = c.account_id AND d.id = c.id
       RETURNING d.sub_account_id, d.account_id, d.id, d.module, d.channel, d.purpose, d.reservation_id, d.sender, d.contact_id, d.fence::text AS fence,
                 (extract(epoch FROM d.created_at) * 1000000)::bigint::text AS queued_us, d.attempts,
                 d.send_state, d.send_started_at, d.send_quarantine_s, d.outcome, d.source, d.resends, now() AS db_now, d.lease_until,
                 {away} AS frozen,
                 CASE WHEN d.last_error ->> 'code' = 'rate_slot' THEN d.last_error ->> 'bucket' END AS "rateBucket",
                 CASE WHEN d.last_error ->> 'code' = 'missed' THEN coalesce(d.last_error ->> 'why', 'paused') END AS missed"#),&args).await?;
    let Some(first) = rows.first() else {
        let mut last = lock(&dispatcher.previous);
        if *last == previous {
            *last = None
        }
        return Ok(0);
    };
    if previous.is_some() || rows.len() >= 16 {
        *lock(&dispatcher.previous) = first.str("sub_account_id")
    }
    window.leased(
        first.ms("lease_until").unwrap_or_default() - first.ms("db_now").unwrap_or_default(),
    );
    let count = rows.len();
    let mut tasks = Vec::new();
    for row in rows {
        let item: Claim = serde_json::from_value(row.to_json())?;
        tasks.push(process(p, item, &window));
    }
    stream::iter(tasks)
        .buffer_unordered(8)
        .collect::<Vec<_>>()
        .await;
    Ok(count)
}

async fn process(p: &Platform, mut row: Claim, window: &Window) {
    let result = async {
        let action = row.handle(p, window).await?;
        row.apply(p, action).await
    }
    .await;
    if let Err(error) = result {
        log(
            p,
            "dispatch_failed",
            json!({"id":row.id,"msg":error.to_string()}),
        );
        let _=row.apply(p,defer(backoff(row.attempts,None),false,json!({"code":"internal","message":"The dispatcher could not handle this send."}))).await;
    }
}

impl Claim {
    fn tenant(&self, sender: Option<&DispatchSender>) -> TenantContext {
        let principal = match sender {
            Some(s) => Principal {
                kind: s.kind,
                id: s.id.clone(),
                on_behalf_of: s.on_behalf_of.clone(),
            },
            None => Principal::new(PrincipalKind::System, "dispatcher"),
        };
        TenantContext::new(
            &self.account_id,
            Some(self.sub_account_id.clone()),
            principal,
            1,
        )
    }
    fn op(&self) -> String {
        format!("dispatch.{}.{}.{}", self.id, self.queued_us, self.fence)
    }
    fn app_events(&self) -> bool {
        self.module == "webhooks" && self.channel == WEBHOOK_CHANNEL
    }
    fn park(&self, why: &str) -> bool {
        why != "paused" || !self.app_events()
    }
    fn fail(&self, reason: impl Into<String>) -> Action {
        Action::Settle(
            json!({"id":self.id,"outcome":"failed","reason":reason.into()}),
            None,
        )
    }
    fn stop(&self, status: &str, reason: &str) -> Value {
        json!({"id":self.id,"outcome":"stopped","status":status,"reason":reason})
    }
    fn unknown(&self, reason: &str) -> Action {
        Action::Settle(
            json!({"id":self.id,"outcome":"unknown","reason":reason}),
            None,
        )
    }
    fn retry(&self, e: ToolError) -> Action {
        match e.code {
            ErrorCode::NotFound | ErrorCode::UnknownTool => Action::Drop { release: false },
            ErrorCode::InvalidInput | ErrorCode::OperationConflict => {
                self.fail(format!("It could not be prepared: {}", e.message))
            }
            _ if self.attempts >= 8 => {
                self.fail(format!("It could not be prepared: {}", e.message))
            }
            _ => defer(
                backoff(self.attempts, e.retry_after_seconds.map(|n| n as f64)),
                true,
                json!({"code":e.code,"message":e.message}),
            ),
        }
    }
    async fn frozen(&self, p: &Platform) -> Result<Option<String>, Error> {
        Ok(frozen(
            &system(p).await?,
            &[json!({"sub_account_id":self.sub_account_id,"account_id":self.account_id})],
        )
        .await?
        .remove(&self.sub_account_id)
        .filter(|why| self.park(why)))
    }
    async fn handle(&mut self, p: &Platform, window: &Window) -> Result<Action, Error> {
        if let Some(why) = self.frozen.as_ref().filter(|why| self.park(why)) {
            return Ok(Action::Park(why.clone()));
        }
        if !self.outcome.is_null() {
            return Ok(Action::Settle(self.outcome.clone(), None));
        }
        let provider = send_provider(&p.seams, &self.channel);
        if self.send_state == 1 {
            return Ok(self.lookup(p, provider).await);
        }
        self.fresh(p, window, provider).await
    }
    async fn lookup(&self, p: &Platform, provider: Option<Arc<dyn SendProvider>>) -> Action {
        let now = date_parse(&self.db_now).unwrap_or_default();
        let started = self
            .send_started_at
            .as_deref()
            .and_then(date_parse)
            .unwrap_or(now);
        let end = started
            + self
                .send_quarantine_s
                .unwrap_or_default()
                .max(quarantine(p))
                * 1000;
        if now < end {
            return defer((end - now) as f64 / 1000., false, Value::Null);
        }
        let Some(provider) = provider else {
            return self.unknown(&format!(
                "No provider is set up for {} to look this message up.",
                self.channel
            ));
        };
        let found = provider
            .lookup(
                &self.id,
                Some(&LookupOptions {
                    attempt_at: started,
                }),
            )
            .await
            .unwrap_or(LookupResult::Null);
        match found {
            LookupResult::Null if now - started >= 7_200_000 => self.unknown(&format!(
                "Its provider could not be asked whether it went. {UNKNOWN}"
            )),
            LookupResult::Null => defer(backoff(self.attempts, None), false, Value::Null),
            LookupResult::Bool(true) | LookupResult::ProviderId(_) => {
                let mut answer = json!({"id":self.id,"outcome":"sent"});
                if let Some(id) = found.provider_id() {
                    answer["providerId"] = json!(id)
                }
                Action::Settle(answer, None)
            }
            LookupResult::Bool(false)
                if provider.retry_without_receipt() == Some(true)
                    && self.resends < 1
                    && (self.purpose == "transactional"
                        || self.purpose.starts_with("informational:"))
                    && !self.purpose.contains("remind") =>
            {
                Action::Defer {
                    delay: 0.,
                    unmark: true,
                    reset: false,
                    error: Value::Null,
                    outcome: Value::Null,
                    resent: true,
                }
            }
            _ => self.unknown(UNKNOWN),
        }
    }
    async fn sender_refusal(
        &self,
        p: &Platform,
        sender: &DispatchSender,
    ) -> Result<Option<Action>, Error> {
        let Some(tool) = p.runtime().registry().get(&sender.tool) else {
            return Ok(Some(self.sender_gone(&format!(
                "Not sent: {}, which it was queued with, no longer exists.",
                sender.tool
            ))));
        };
        let checked = CheckedTool {
            name: tool.name.into(),
            permission: Some(tool.permission.into()),
            action_class: Some(tool.action_class),
            ..Default::default()
        };
        let mut request =
            PermissionRequest::new(self.tenant(Some(sender)), Surface::Workflow, checked);
        request.queued = true;
        request.started_with = sender.started_with.clone();
        if let PermissionDecision::Deny { reason, .. } = p.permissions().check(&request).await? {
            return Ok(Some(self.sender_gone(&format!("Not sent: cancelled as it was leaving, because whoever scheduled it may no longer send it. {reason}"))));
        }
        Ok(None)
    }

    fn sender_gone(&self, reason: &str) -> Action {
        let mut stop = self.stop("cancelled", reason);
        stop["code"] = json!(SENDER_REFUSED);
        Action::Settle(stop, None)
    }

    async fn consent(&self, p: &Platform, consent: &Value) -> Option<Action> {
        for check in consent["checks"].as_array()? {
            let mut input = json!({"destination":check["destination"],"channel":consent["channel"],"purpose":consent["purpose"]});
            if let Some(contact) = check["contactId"].as_str().or(self.contact_id.as_deref()) {
                input["contactId"] = json!(contact)
            }
            if consent["ai"] == true {
                input["ai"] = json!(true)
            }
            if consent["trashed"] == true {
                input["trashed"] = json!(true)
            }
            let result = p
                .runtime()
                .run(
                    "consent.dispatch.check",
                    input,
                    CallOptions::new(self.tenant(None), Surface::Workflow),
                )
                .await;
            let stopped = match result.into_result() {
                Ok(decision) if decision["allowed"] == true => continue,
                Ok(decision) => {
                    let said = |k: &str| decision[k].as_str().filter(|v| !v.is_empty());
                    let mut reason = said("message")
                        .unwrap_or("Not sent: the consent check stopped it as it was leaving.")
                        .to_string();
                    if let Some(fix) = said("fix") {
                        reason.push(' ');
                        reason.push_str(fix);
                    }
                    let mut stop = self.stop("blocked", &reason);
                    stop["code"] = json!(said("refusal").unwrap_or("consent"));
                    stop["destination"] = check["destination"].clone();
                    stop
                }
                Err(e) => {
                    let reason = if e.code == ErrorCode::NotFound {
                        "Not sent: this Contact was deleted.".to_owned()
                    } else {
                        format!("Not sent: the consent check could not run as it was leaving ({}), and nothing is sent without it.", e.message)
                    };
                    let mut stop = self.stop("blocked", &reason);
                    stop["code"] = json!("consent-unchecked");
                    stop
                }
            };
            return Some(Action::Settle(stopped, None));
        }
        None
    }

    async fn wallet(
        &mut self,
        p: &Platform,
        charge: &Value,
        sender: Option<&DispatchSender>,
    ) -> Result<Option<Action>, Error> {
        let Some(wallet) = p.seams.find::<dyn Reservations>() else {
            return Ok(None);
        };
        let Some(item) = charge["item"].as_str() else {
            return Ok(None);
        };
        let units = charge["units"].as_f64().unwrap_or_default();
        let sub = Some(self.sub_account_id.as_str());
        let mut key = format!("send:{}", self.id);
        if let Some(named) = &self.reservation_id {
            let tenant = self.tenant(None);
            let held = match wallet.held(&tenant, sub, named).await {
                Some(answer) => answer.map_err(|e| Error::other(e.to_string()))?,
                None => wallet
                    .is_open(&tenant, sub, named)
                    .await
                    .map_err(|e| Error::other(e.to_string()))?
                    .then(|| HeldItem {
                        item: item.into(),
                        units,
                    }),
            };
            if held
                .as_ref()
                .is_some_and(|h| h.item == item && h.units >= units)
            {
                self.held = Some(key);
                return Ok(None);
            }
            key = format!("{key}:{named}");
            if let Some(held) = held {
                wallet
                    .release(HoldRef {
                        tenant: &tenant,
                        sub_account_id: sub,
                        key: &key,
                        id: named,
                        item: &held.item,
                    })
                    .await
                    .map_err(|e| Error::other(e.to_string()))?;
            }
        }
        let tenant = self.tenant(sender);
        let answer = wallet
            .reserve(ReserveAsk {
                tenant: &tenant,
                sub_account_id: sub,
                key: &key,
                item,
                units,
                hold_days: None,
            })
            .await
            .map_err(|e| Error::other(e.to_string()))?;
        match answer {
            Reserved::Refused { reason, .. } => {
                let message = wallet_refused(&reason, None);
                self.reservation_id = None;
                let mut stop = self.stop("blocked", &message);
                stop["code"] = json!(reason);
                Ok(Some(Action::Settle(
                    stop,
                    Some(WalletRefusal {
                        reason,
                        message,
                        item: item.into(),
                        units,
                        sub_account_id: Some(self.sub_account_id.clone()),
                    }),
                )))
            }
            Reserved::Reserved { id } => {
                let n=system(p).await?.execute("UPDATE engine.dispatch SET reservation_id = $5 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND fence = $4 AND state = 0 AND reservation_id IS NOT DISTINCT FROM $6::uuid",
                params![&self.sub_account_id,&self.account_id,&self.id,&self.fence,&id,self.reservation_id.as_ref()]).await?;
                if n != 1 {
                    return Ok(Some(Action::Fenced));
                }
                self.reservation_id = Some(id);
                self.held = Some(key);
                Ok(None)
            }
        }
    }

    async fn let_go(&self, p: &Platform) -> Result<(), Error> {
        let (Some(wallet), Some(id), 0) = (p.seams.find::<dyn Reservations>(), &self.reservation_id, self.resends) else {
            return Ok(());
        };
        let (tenant, sub) = (self.tenant(None), Some(self.sub_account_id.as_str()));
        if let Some(held) = wallet.held(&tenant, sub, id).await.transpose()?.flatten() {
            let key = format!("send:{}:{id}", self.id);
            wallet.release(HoldRef { tenant: &tenant, sub_account_id: sub, key: &key, id, item: &held.item }).await?;
        }
        Ok(())
    }

    async fn fresh(
        &mut self,
        p: &Platform,
        window: &Window,
        provider: Option<Arc<dyn SendProvider>>,
    ) -> Result<Action, Error> {
        static PREPARED: LazyLock<z::Schema> = LazyLock::new(dispatch_prepared);
        static SENDER: LazyLock<z::Schema> = LazyLock::new(dispatch_sender);
        let name = format!("{}.dispatch.prepare", self.module);
        let result = p
            .runtime()
            .run(
                &name,
                json!({"id":self.id}),
                CallOptions::new(self.tenant(None), Surface::Workflow),
            )
            .await;
        let data = match result.into_result() {
            Ok(data) => data,
            Err(e) => {
                return Ok(if let Some(why) = self.frozen(p).await? {
                    Action::Park(why)
                } else {
                    self.retry(e)
                });
            }
        };
        let Ok(parsed) = PREPARED.parse(&data) else {
            return Ok(self.fail(format!("{name} did not answer a message to send.")));
        };
        let answer = &parsed["dispatch"];
        if let Some(stop) = answer.get("stop") {
            let mut settlement = stop.clone();
            settlement["id"] = json!(self.id);
            settlement["outcome"] = json!("stopped");
            return Ok(Action::Settle(settlement, None));
        }
        if answer.get("gone").is_some() {
            return Ok(Action::Drop { release: true });
        }
        if let Some(later) = answer.get("later") {
            let at = later["at"]
                .as_str()
                .and_then(date_parse)
                .unwrap_or_default();
            let delay = (at - date_parse(&self.db_now).unwrap_or_default()).max(0) as f64 / 1000.;
            return Ok(defer(
                delay,
                true,
                json!({"code":"later","message":later["reason"]}),
            ));
        }
        if let Some(why) = &self.missed
            && !self.app_events()
        {
            let reason = if why == "trash" {
                "Not sent: its Sub-account was in the trash when it was due to go."
            } else {
                "Not sent: its Sub-account was paused when it was due to go."
            };
            return Ok(Action::Settle(self.stop("blocked", reason), None));
        }
        let kept = if self.sender.is_null() {
            Value::Null
        } else if let Ok(sender) = SENDER.parse(&self.sender) {
            sender
        } else {
            return Ok(self.fail("Not sent: who it was scheduled by could not be read."));
        };
        let sender: Option<DispatchSender> =
            serde_json::from_value(answer.get("sender").unwrap_or(&kept).clone())?;
        if let Some(s) = &sender
            && let Some(no) = self.sender_refusal(p, s).await?
        {
            return Ok(no);
        }
        let Some(provider) = provider else {
            return Ok(self.fail(format!(
                "No provider is set up to send {} messages.",
                self.channel
            )));
        };
        if answer.get("consent").is_none() {
            return Ok(self.fail(format!("Not sent: {name} did not say whose consent it needs, and nothing leaves without the send gate.")));
        }
        if answer.get("charge").is_none() {
            return Ok(self.fail(format!("Not sent: {name} did not say what the Wallet holds for it, and nothing leaves without the send gate.")));
        }
        if let Some(blocked) = self.consent(p, &answer["consent"]).await {
            return Ok(blocked);
        }
        let charge = &answer["charge"];
        match self.wallet(p, charge, sender.as_ref()).await {
            Ok(Some(action)) => return Ok(action),
            Ok(None) => {}
            Err(Error::Db(e)) => return Err(e.into()),
            Err(_) => {
                if self.attempts >= 8 {
                    return Ok(self.fail(format!(
                        "Not sent: the Wallet could not be asked to hold its cost after {} tries.",
                        self.attempts
                    )));
                }
                return Ok(defer(
                    backoff(self.attempts, None),
                    true,
                    json!({"code":"wallet_unanswered","message":"The Wallet could not be asked to hold its cost."}),
                ));
            }
        }
        let mut message = answer["send"].clone();
        let channel = message["channel"].as_str().unwrap_or_default();
        let bucket = format!(
            "{channel}:{}",
            message["account"].as_str().unwrap_or(&self.sub_account_id)
        );
        let wait = state(p).sender.take(
            p,
            channel,
            &bucket,
            self.rate_bucket.as_ref() == Some(&bucket),
        );
        if wait > 0. {
            return Ok(defer(
                wait,
                true,
                json!({"code":"rate_slot","bucket":bucket}),
            ));
        }
        let timeout = timeout(&provider);
        if !window.allowed(timeout) {
            return Ok(defer(1., true, Value::Null));
        }
        let marked=system(p).await?.query_opt(r#"UPDATE engine.dispatch SET send_state = 1, send_started_at = now(), send_quarantine_s = claim_quarantine_s,
             last_error = CASE WHEN last_error ->> 'code' = 'rate_slot' THEN NULL ELSE last_error END
        WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND fence = $4 AND state = 0
        RETURNING (extract(epoch FROM send_started_at) * 1000000)::bigint::text AS started"#,params![&self.sub_account_id,&self.account_id,&self.id,&self.fence]).await?.and_then(|r|r.str("started"));
        let Some(started) = marked else {
            return Ok(Action::Fenced);
        };
        self.handed = true;
        if let (Some(wallet), Some(key), Some(reservation)) = (
            p.seams.find::<dyn Reservations>(),
            self.held.take(),
            &self.reservation_id,
        ) {
            let _ = wallet
                .attempted(
                    &self.tenant(None),
                    Some(&self.sub_account_id),
                    &key,
                    reservation,
                )
                .await;
        }
        message["ref"] = json!(self.id);
        message["purpose"] = json!(self.purpose);
        message["subAccountId"] = json!(self.sub_account_id);
        let request: SendRequest = serde_json::from_value(message)?;
        let late = {
            let p = p.clone();
            let (sub, account, id, charge) = (
                self.sub_account_id.clone(),
                self.account_id.clone(),
                self.id.clone(),
                charge.clone(),
            );
            move |result: SendResult| {
                if let Some(outcome) = receipt(&id, &result, &charge) {
                    tokio::spawn(async move {
                        if let Ok(db) = system(&p).await {
                            let _=db.execute(r#"UPDATE engine.dispatch SET outcome = $5::jsonb, run_at = least(run_at, now())
          WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND state = 0 AND send_state = 1 AND outcome IS NULL
            AND (extract(epoch FROM send_started_at) * 1000000)::bigint = $4::bigint"#,params![sub,account,id,started,Param::json(&outcome)]).await;
                        }
                    });
                }
            }
        };
        let (result, yes, held) = match window.send(provider, request, timeout, late).await {
            Answer::Withheld => return Ok(defer(1., true, Value::Null)),
            Answer::TimedOut => return Ok(defer(quarantine(p) as f64, false, Value::Null)),
            Answer::Returned { result, yes, held } => (result, yes, held),
        };
        if let Some(outcome) = receipt(&self.id, &result, charge) {
            return Ok(Action::Settle(outcome, None));
        }
        Ok(match result {
            SendResult::NotWritten if !yes && held => defer(1., true, Value::Null),
            SendResult::NotWritten if !yes && self.attempts >= 8 => self.fail(format!(
                "The {} provider could not be reached after {} tries.",
                self.channel, self.attempts
            )),
            SendResult::NotWritten if !yes => {
                defer(backoff(self.attempts, None), true, Value::Null)
            }
            SendResult::Unavailable { reason, .. } if self.attempts >= 8 => self.fail(format!(
                "The {} provider could not take it after {} tries: {}",
                self.channel,
                self.attempts,
                reason.as_deref().unwrap_or("it was unavailable.")
            )),
            SendResult::Unavailable {
                retry_after_seconds,
                ..
            } => defer(
                backoff(self.attempts, retry_after_seconds),
                true,
                Value::Null,
            ),
            SendResult::Throttled {
                retry_after_seconds,
            } => {
                let delay = backoff(self.attempts, retry_after_seconds);
                let name = format!("{}.dispatch.wait", self.module);
                if p.runtime().registry().get(&name).is_some() {
                    let call = BatchCall {
                        name,
                        input: json!({"id":self.id,"retryAfterSeconds":delay}),
                        operation_id: Some(json!(format!("{}.wait", self.op()))),
                        ..Default::default()
                    };
                    p.runtime()
                        .run_batch(vec![call], &self.tenant(None), Surface::Workflow)
                        .await?;
                }
                defer(delay, true, Value::Null)
            }
            _ => defer(quarantine(p) as f64, false, Value::Null),
        })
    }
    async fn through(
        &self,
        p: &Platform,
        settlement: &Value,
        refusal: Option<WalletRefusal>,
    ) -> Result<bool, Error> {
        let mut input = settlement.clone();
        if let Some(id) = &self.reservation_id {
            input["reservationId"] = json!(id)
        }
        let fenced = Arc::new(AtomicBool::new(false));
        let flag = fenced.clone();
        let (id, fence, unknown) = (
            self.id.clone(),
            self.fence.clone(),
            settlement["outcome"] == "unknown",
        );
        let call = BatchCall {
            name: format!("{}.dispatch.settle", self.module),
            input,
            operation_id: Some(json!(self.op())),
            wallet_refused: refusal,
            before_release: Some(Arc::new(move |db, _, _| {
                let (id, fence, flag) = (id.clone(), fence.clone(), flag.clone());
                Box::pin(async move {
                    let result = db
                        .query_opt(
                            "SELECT engine.dispatch_done($1, $2, $3) AS ok",
                            params![id, fence, unknown],
                        )
                        .await?;
                    if result.and_then(|r| r.bool("ok")) == Some(true) {
                        return Ok(());
                    }
                    flag.store(true, Ordering::SeqCst);
                    Err(ToolError::internal("a later claim raised the fence").into())
                })
            })),
            ..Default::default()
        };
        let results = state(p)
            .sender
            .settlements(p)
            .run_batch(vec![call], &self.tenant(None), Surface::Workflow)
            .await?;
        if fenced.load(Ordering::SeqCst) || results.first().is_some_and(|r| r.ok()) {
            return Ok(true);
        }
        if self.frozen(p).await?.is_none() {
            log(
                p,
                "dispatch_settle_failed",
                json!({"id":self.id,"outcome":settlement["outcome"],"error":results.first().map(|r|r.to_json()["error"].clone())}),
            );
        }
        Ok(false)
    }

    async fn record_issue(&self, p: &Platform, s: &Value) -> Result<(), Error> {
        let outcome = s["outcome"].as_str().unwrap_or_default();
        let found = outcome == "sent" && self.send_state == 1;
        if !found && !matches!(outcome, "unknown" | "refused" | "failed") {
            return Ok(());
        }
        let kind = if matches!(outcome, "refused" | "failed") {
            "failed-send"
        } else {
            "unknown-outcome"
        };
        let status = if found {
            "The provider's lookup found it sent after the dispatcher stopped mid-send; it was not sent again.".into()
        } else {
            static PHONE: LazyLock<regex::Regex> = LazyLock::new(|| {
                regex::Regex::new(r"\+?[0-9][0-9\s\x{FEFF}().-]{6,}[0-9]").expect("phone number")
            });
            let message = [
                s["code"].as_str().unwrap_or_default(),
                s["reason"].as_str().unwrap_or(outcome),
            ]
            .into_iter()
            .filter(|v| !v.is_empty())
            .collect::<Vec<_>>()
            .join(": ");
            let message = replace_emails(&message, "[address]", &EmailsInText::default());
            PHONE.replace_all(&message, "[number]").into_owned()
        };
        system(p).await?.execute(r#"INSERT INTO engine.send_issue AS s (sub_account_id, account_id, kind, message_id, module, channel, purpose, enrollment_id, step_id, provider_ref, provider_status, since, resolved_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $12, $13, $8, $9, coalesce($10, now()), CASE WHEN $11 THEN now() END)
     ON CONFLICT (sub_account_id, account_id, kind, message_id) DO UPDATE
       SET provider_ref = coalesce(excluded.provider_ref, s.provider_ref), provider_status = excluded.provider_status, resolved_at = excluded.resolved_at,
           enrollment_id = coalesce(s.enrollment_id, excluded.enrollment_id), step_id = coalesce(s.step_id, excluded.step_id)"#,params![&self.sub_account_id,&self.account_id,kind,&self.id,&self.module,&self.channel,&self.purpose,s["providerId"].as_str(),status,self.send_started_at.as_ref(),found,self.source["enrollmentId"].as_str(),self.source["stepId"].as_str()]).await?;
        Ok(())
    }

    async fn apply(&self, p: &Platform, action: Action) -> Result<(), Error> {
        let (sub, account, id, fence) = (
            &self.sub_account_id,
            &self.account_id,
            &self.id,
            &self.fence,
        );
        let action = if let Action::Settle(settlement, refusal) = action {
            if (self.send_state==1||self.handed)&&self.outcome.is_null() &&
                system(p).await?.execute("UPDATE engine.dispatch SET outcome = $5::jsonb WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND fence = $4 AND state = 0",params![sub,account,id,fence,Param::json(&settlement)]).await?!=1{return Ok(())}
            if self.through(p, &settlement, refusal).await.unwrap_or(false) {
                let _ = self.record_issue(p, &settlement).await;
                return Ok(());
            }
            Action::Defer {
                delay: backoff(self.attempts, None),
                unmark: false,
                reset: false,
                error: json!({"code":"settle_failed"}),
                outcome: settlement,
                resent: false,
            }
        } else {
            action
        };
        match action {
            Action::Park(why) => {
                let db = system(p).await?;
                db.execute(r#"UPDATE engine.dispatch
            SET run_at = 'infinity', lease_until = '-infinity', lease_owner = NULL, fence = fence + 1, attempts = greatest(attempts - 1, 0), last_error = jsonb_build_object('code', 'frozen', 'why', CASE WHEN last_error ->> 'why' = 'trash' THEN 'trash' ELSE $3::text END)
          WHERE sub_account_id = $1 AND account_id = $2 AND id = $4 AND fence = $5 AND state = 0"#,params![sub,account,&why,id,fence]).await?;
                db.execute(r#"UPDATE engine.dispatch SET run_at = 'infinity', last_error = jsonb_build_object('code', 'frozen', 'why', CASE WHEN last_error ->> 'why' = 'trash' THEN 'trash' ELSE $3::text END)
          WHERE sub_account_id = $1 AND account_id = $2 AND state = 0 AND run_at <= now() AND lease_until < now()
            AND NOT ($3::text = 'paused' AND module = $4 AND channel = $5)"#,params![sub,account,why,"webhooks",WEBHOOK_CHANNEL]).await?;
            }
            Action::Drop { release } => {
                let dropped = system(p).await?.execute("DELETE FROM engine.dispatch WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND fence = $4 AND state = 0",params![sub,account,id,fence]).await?;
                if release && dropped == 1 {
                    self.let_go(p).await?;
                }
            }
            Action::Defer {
                delay,
                unmark,
                reset,
                error,
                outcome,
                resent,
            } => {
                let detail = if self.missed.is_none() || error["code"] == "later" {
                    error
                } else {
                    Value::Null
                };
                system(p).await?.execute(r#"UPDATE engine.dispatch
          SET run_at = now() + make_interval(secs => $5), lease_until = '-infinity', lease_owner = NULL, fence = fence + 1,
              send_state = CASE WHEN $6 THEN 0 ELSE send_state END,
              send_started_at = CASE WHEN $6 THEN NULL ELSE send_started_at END,
              attempts = CASE WHEN $7 THEN 0 ELSE attempts END,
              last_error = coalesce($8::jsonb, last_error), outcome = coalesce($9::jsonb, outcome),
              resends = resends + CASE WHEN $10 THEN 1 ELSE 0 END
        WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND fence = $4 AND state = 0"#,params![sub,account,id,fence,delay,unmark,reset,detail,outcome,resent]).await?;
            }
            Action::Fenced => {}
            Action::Settle(..) => unreachable!(),
        }
        Ok(())
    }
}

fn receipt(id: &str, result: &SendResult, charge: &Value) -> Option<Value> {
    if !matches!(result, SendResult::Sent { .. } | SendResult::Refused { .. }) {
        return None;
    }
    let mut data = json!(result);
    let status = data.as_object_mut()?.shift_remove("status")?;
    data["outcome"] = status;
    data["id"] = json!(id);
    if data["outcome"] == "sent" && charge.get("item").is_some() {
        data["charge"] = charge.clone()
    }
    Some(data)
}
