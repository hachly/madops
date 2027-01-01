// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use madops_base::context::{Ctx, kept};
use madops_base::db::{Database, Db, Param, TxOptions};
use madops_base::error::Error;
use madops_base::json::{iso_ms, stringify};
use madops_base::kit::outbox::{EventBody, OutboxEvent};
use madops_base::kit::{hide_secrets_in, hide_sign_ins_in, reader_as, secrets, uuidv7};
use madops_base::record::fields::{LoadFields, hidden_keys, load_fields};
use madops_base::record::hooks::{KindHooks, hooks_of, register_kind_hooks, seen_ids, unseen_objects};
use madops_base::record::kinds::logged_seen;
use madops_base::record::state::find_records;
use madops_base::record::{Place, contact_sight, db_of, reads_contacts};
use madops_base::seams::Seams;
use madops_base::seams::code_runtime::{AddressFetch, ReachError, tenant_address_fetch};
use madops_base::seams::engine::{
    EnqueueSend, LookupOptions, LookupResult, SendOptions, SendProvider, SendRequest, SendResult, awaiting_provider, dispatch_prepared, dispatch_ref, dispatch_settlement,
    enqueue_send, sign_delivery, withdraw_sends,
};
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolScope, UndoRule, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use super::common::strings;
use crate::store::{FindOptions, NewObject, create, find, line_kind, save};
use crate::util::{EXAMPLE_ID, defaults, derived_id, not_copied, platform_tool};

pub const SUBSCRIPTION: &str = "webhook-subscription";
pub const DELIVERY: &str = "webhook-delivery";
pub const WEBHOOKS_MODULE: &str = "webhooks";
pub use madops_base::seams::engine::WEBHOOK_CHANNEL;
use madops_base::ids::unique;
pub const SIGNING_SECRET: &str = "platform.webhook-signing";
const CONSUMER: &str = "platform.webhooks";
pub const RESUMED: &str = "webhooks.subscription.resumed";
pub const API_VERSION: &str = "2026-11-01";

pub const WEBHOOK_EVENTS: [(&str, &str); 16] = [
    ("contact.created", "contacts"),
    ("contact.updated", "contacts"),
    ("contact.deleted", "contacts"),
    ("opportunity.created", "opportunities"),
    ("opportunity.stage.changed", "opportunities"),
    ("task.created", "tasks"),
    ("task.completed", "tasks"),
    ("message.received", "conversations"),
    ("message.sent", "conversations"),
    ("appointment.booked", "calendars"),
    ("appointment.cancelled", "calendars"),
    ("appointment.rescheduled", "calendars"),
    ("appointment.status-changed", "calendars"),
    ("invoice.paid", "payments"),
    ("payment.received", "payments"),
    ("form.submitted", "sites"),
];

const OBJECT_MEMBERS: [&str; 12] = [
    "constructor",
    "__defineGetter__",
    "__defineSetter__",
    "hasOwnProperty",
    "__lookupGetter__",
    "__lookupSetter__",
    "isPrototypeOf",
    "propertyIsEnumerable",
    "toString",
    "valueOf",
    "toLocaleString",
    "__proto__",
];

pub fn webhook_module(event: &str) -> Option<String> {
    if let Some((_, module)) = WEBHOOK_EVENTS.iter().find(|(name, _)| *name == event) {
        return Some((*module).to_owned());
    }
    if event == "__proto__" {
        return Some("[object Object]".to_owned());
    }
    if event == "constructor" {
        return Some("function Object() { [native code] }".to_owned());
    }
    OBJECT_MEMBERS.contains(&event).then(|| format!("function {event}() {{ [native code] }}"))
}

const FROM_OUTBOX: [(&str, &str); 16] = [
    ("contacts.created", "contact.created"),
    ("contacts.updated", "contact.updated"),
    ("contacts.deleted", "contact.deleted"),
    ("opportunities.created", "opportunity.created"),
    ("opportunities.stage-changed", "opportunity.stage.changed"),
    ("tasks.created", "task.created"),
    ("tasks.completed", "task.completed"),
    ("conversations.message.sent", "message.sent"),
    ("calendars.booking.created", "appointment.booked"),
    ("calendars.booking.cancelled", "appointment.cancelled"),
    ("calendars.booking.rescheduled", "appointment.rescheduled"),
    ("calendars.booking.status-changed", "appointment.status-changed"),
    ("conversations.message.received", "message.received"),
    ("payments.invoice.paid", "invoice.paid"),
    ("payments.payment.succeeded", "payment.received"),
    ("sites.form.submitted", "form.submitted"),
];

fn webhook_event(type_: &str, data: &Map<String, Value>) -> Option<&'static str> {
    if type_ == "contacts.upserted" {
        return (data.get("result").and_then(Value::as_str) == Some("updated")).then_some("contact.updated");
    }
    FROM_OUTBOX.iter().find(|(from, _)| *from == type_).map(|(_, to)| *to)
}

const FACTS: [(&str, &[&str]); 5] = [
    ("message.sent", &["messageId", "conversationId", "contactId", "channel", "channelAccountId", "status", "subject", "body", "attachments"]),
    ("message.received", &["messageId", "conversationId", "contactId", "channel", "channelAccountId", "subject", "body", "attachments", "at"]),
    ("invoice.paid", &["invoiceId", "contactId", "amount", "currency", "productIds"]),
    ("payment.received", &["paymentId", "contactId", "amountMicros", "currency", "paidAt", "opportunityId", "paidFor", "invoiceId", "number", "instalment", "depositPaid", "paidInFull", "orderId", "subscriptionId", "bookingId"]),
    ("form.submitted", &["submissionId", "formId", "kind", "contactId", "answers", "page", "termsAccepted", "score", "category", "orderId"]),
];

fn fact_keys(name: &str) -> Option<&'static [&'static str]> {
    FACTS.iter().find(|(event, _)| *event == name).map(|(_, keys)| *keys)
}

pub fn delivery_logged_as(snapshot: Value) -> Value {
    let Value::Object(mut whole) = snapshot else { return snapshot };
    let Some(Value::Object(source)) = whole.get("source") else { return Value::Object(whole) };
    if !source.contains_key("facts") {
        return Value::Object(whole);
    }
    let kept: Map<String, Value> = source.iter().filter(|(key, _)| key.as_str() != "facts").map(|(k, v)| (k.clone(), v.clone())).collect();
    whole.insert("source".into(), Value::Object(kept));
    Value::Object(whole)
}

pub fn register_delivery_hooks() {
    register_kind_hooks(
        &line_kind(DELIVERY),
        KindHooks { logged_as: Some(Arc::new(|_ctx, _place, snapshot, _hidden| Box::pin(async move { Ok(delivery_logged_as(snapshot)) }))), ..KindHooks::default() },
        "platform",
    );
}

fn facts_of(name: &str, data: &Map<String, Value>) -> Option<Value> {
    let keys = fact_keys(name)?;
    let mut out = Map::new();
    for key in keys {
        if let Some(value) = data.get(*key) {
            out.insert((*key).to_owned(), value.clone());
        }
    }
    Some(Value::Object(out))
}

const BACKOFF_SECONDS: [i64; 6] = [60, 300, 1_800, 3_600, 7_200, 14_400];
const RETRY_FOR_MS: i64 = 24 * 3_600_000;

fn occurrence_of(type_: &str, data: &Map<String, Value>) -> Option<Value> {
    if !type_.starts_with("calendars.booking.") || type_ == "calendars.booking.created" {
        return None;
    }
    let text = |key: &str| data.get(key).and_then(Value::as_str).map(str::to_owned);
    let mut out = Map::new();
    out.insert("occurrenceDate".into(), text("occurrenceDate").map_or(Value::Null, Value::String));
    if let Some(start) = text("start") {
        out.insert("start".into(), Value::String(start));
    }
    if let Some(previous) = text("previousStart") {
        out.insert("previousStart".into(), Value::String(previous));
    }
    if let Some(status) = text("to") {
        out.insert("status".into(), Value::String(status));
    }
    Some(Value::Object(out))
}

struct Named<'a> {
    event: &'a OutboxEvent,
    type_: &'a str,
    record_kind: Option<&'a str>,
    record_id: Option<&'a str>,
    data: &'a Map<String, Value>,
    sub: String,
    name: &'static str,
}

fn opt_value(value: Option<&str>) -> Value {
    value.map_or(Value::Null, |v| Value::String(v.to_owned()))
}

fn named_of(event: &OutboxEvent) -> Option<Named<'_>> {
    let EventBody::Business(business) = &event.body else { return None };
    let sub = event.sub_account_id.clone()?;
    let name = webhook_event(&business.type_, &business.data)?;
    if business.data.get("history") == Some(&Value::Bool(true)) {
        return None;
    }
    Some(Named { event, type_: &business.type_, record_kind: business.record_kind.as_deref(), record_id: business.record_id.as_deref(), data: &business.data, sub, name })
}

fn first_delivery(one: &Named<'_>, subscription: &str, occurred_at: i64) -> Value {
    let mut source = Map::new();
    source.insert("type".into(), Value::String(one.type_.to_owned()));
    source.insert("recordKind".into(), opt_value(one.record_kind));
    source.insert("recordId".into(), opt_value(one.record_id));
    source.insert("activityId".into(), opt_value(one.event.activity_id.as_deref()));
    source.insert("occurredAt".into(), Value::String(iso_ms(occurred_at)));
    if let Some(occurrence) = occurrence_of(one.type_, one.data) {
        source.insert("occurrence".into(), occurrence);
    }
    if let Some(facts) = facts_of(one.name, one.data) {
        source.insert("facts".into(), facts);
    }
    json!({ "subscriptionId": subscription, "eventId": one.event.event_id, "event": one.name, "attempt": 1, "at": null, "result": null, "status": null, "source": source })
}

fn sending(id: String, after_seconds: Option<f64>) -> EnqueueSend {
    EnqueueSend { id, module: WEBHOOKS_MODULE.into(), channel: WEBHOOK_CHANNEL.into(), purpose: "transactional".into(), after_seconds, ..EnqueueSend::default() }
}

async fn queue_missed(database: &Database, resumed: &OutboxEvent) -> Result<(), Error> {
    let EventBody::Business(business) = &resumed.body else { return Ok(()) };
    let subscription_id = business.data.get("subscriptionId").and_then(Value::as_str).unwrap_or_default();
    let tenant = TenantContext::new(resumed.account_id.clone(), resumed.sub_account_id.clone(), Principal::new(PrincipalKind::System, "webhooks"), 1);
    Database::tenant_on(&database.migrator, &tenant, &TxOptions::default(), |db| async move {
        let taken = db
            .query(
                "INSERT INTO outbox_receipts (consumer, event_id, account_id, sub_account_id)
       VALUES ($1, $2, tenancy.account_id(), tenancy.sub_account_id()) ON CONFLICT DO NOTHING RETURNING event_id",
                &[Param::from(CONSUMER), Param::from(resumed.event_id.as_str())],
            )
            .await?;
        let subscription = find(&db, SUBSCRIPTION, subscription_id, FindOptions::default()).await?.filter(|s| s.text("status") == Some("active"));
        let Some(subscription) = subscription.filter(|_| !taken.is_empty()) else { return Ok(()) };
        let events = strings(subscription.get("events")).unwrap_or_default();
        let types: Vec<&str> = FROM_OUTBOX
            .iter()
            .chain(&[("contacts.upserted", "contact.updated")])
            .filter(|(_, name)| events.iter().any(|e| e == name))
            .map(|(type_, _)| *type_)
            .collect();
        let waiting = db
            .query(
                "UPDATE platform_objects SET deleted_at = now(), updated_at = now(), version = version + 1
       WHERE account_id = tenancy.account_id() AND sub_account_id = tenancy.sub_account_id() AND kind = $1 AND deleted_at IS NULL
         AND data->>'subscriptionId' = $2 AND data->>'result' IS NULL RETURNING id, data",
                &[Param::from(DELIVERY), Param::from(subscription_id)],
            )
            .await?;
        let ids: Vec<String> = waiting.iter().map(|r| r.string("id")).collect();
        withdraw_sends(&db, WEBHOOKS_MODULE, &ids).await?;
        let leaving: Vec<String> = awaiting_provider(&db, &ids).await?.into_iter().collect();
        db.query(
            "UPDATE platform_objects SET deleted_at = NULL WHERE account_id = tenancy.account_id() AND kind = $1 AND id = ANY ($2::uuid[])",
            &[Param::from(DELIVERY), Param::array(&leaving)],
        )
        .await?;
        let found = db
            .query(
                "SELECT o.txid::text AS txid, o.seq::text AS seq, o.event_id, o.account_id, o.sub_account_id, o.kind, o.record_kind, o.record_id,
         o.record_version::text AS record_version, o.tombstone, o.event_type, o.schema_version, o.data, o.activity_id, o.created_at
       FROM outbox_events o
       WHERE o.kind = 'business' AND o.event_type = ANY ($1::text[]) AND o.created_at > now() - make_interval(secs => $2::float8)
         AND o.account_id = tenancy.account_id() AND o.sub_account_id = tenancy.sub_account_id()
         AND o.created_at >= (SELECT s.created_at FROM platform_objects s WHERE s.account_id = o.account_id AND s.id = $7::uuid)
         AND EXISTS (SELECT FROM outbox_receipts r WHERE r.consumer = $3 AND r.event_id = o.event_id)
         AND NOT EXISTS (SELECT FROM platform_objects d WHERE d.account_id = o.account_id AND d.sub_account_id = o.sub_account_id AND d.kind = $4
           AND d.deleted_at IS NULL AND d.data->>'subscriptionId' = $5 AND d.data->>'eventId' = o.event_id::text
           AND (d.data->>'result' = 'delivered' OR d.id = ANY ($6::uuid[])))
       ORDER BY o.txid, o.seq",
                &[
                    Param::array(&types),
                    Param::from(RETRY_FOR_MS as f64 / 1000.0),
                    Param::from(CONSUMER),
                    Param::from(DELIVERY),
                    Param::from(subscription_id),
                    Param::array(&leaving),
                    Param::from(subscription_id),
                ],
            )
            .await?;
        let missed: Vec<OutboxEvent> = found.iter().map(OutboxEvent::from_row).collect();
        let held: Vec<Value> = waiting.iter().map(|r| r.value("data")).collect();
        let made: Vec<(String, Value)> = missed
            .iter()
            .filter_map(named_of)
            .filter(|one| events.iter().any(|e| e == one.name))
            .map(|one| {
                let event_id = one.event.event_id.as_str();
                let had = held.iter().find(|d| d.get("eventId").and_then(Value::as_str) == Some(event_id)).cloned();
                (derived_id(&[DELIVERY, event_id, subscription_id, &resumed.event_id]), had.unwrap_or_else(|| first_delivery(&one, subscription_id, one.event.created_at)))
            })
            .collect();
        let Some((first, _)) = made.first() else { return Ok(()) };
        let next = |n: usize| made.get(n + 1).map_or(Value::Null, |(id, _)| json!(id));
        let rows: Vec<Value> = made.iter().enumerate().map(|(n, (id, data))| json!({ "id": id, "data": with(data, &[("next", next(n))]) })).collect();
        db.query(
            "INSERT INTO platform_objects (account_id, id, sub_account_id, kind, data)
       SELECT tenancy.account_id(), (e->>'id')::uuid, tenancy.sub_account_id(), $1, e->'data' FROM jsonb_array_elements($2::jsonb) e",
            &[Param::from(DELIVERY), Param::json(&Value::Array(rows))],
        )
        .await?;
        enqueue_send(&db, &sending(first.clone(), None)).await?;
        Ok(())
    })
    .await
}

pub async fn queue_deliveries(migrator: &Db, database: &Database, batch: &[OutboxEvent], now: &(dyn Fn() -> i64 + Send + Sync)) -> Result<(), Error> {
    for event in batch {
        if matches!(&event.body, EventBody::Business(business) if business.type_ == RESUMED) {
            queue_missed(database, event).await?;
        }
    }
    let named: Vec<Named<'_>> = batch.iter().filter_map(named_of).collect();
    if named.is_empty() {
        return Ok(());
    }
    let list = |pick: &dyn Fn(&Named<'_>) -> Value| Param::from_value(&Value::Array(named.iter().map(pick).collect()));
    let found = migrator
        .query(
            "WITH pending AS (
       SELECT e.* FROM unnest($1::uuid[], $2::uuid[], $3::uuid[], $4::uuid[], $5::text[]) AS e(event_id, account_id, sub_account_id, activity_id, name)
       WHERE NOT EXISTS (SELECT FROM outbox_receipts r WHERE r.consumer = $6 AND r.event_id = e.event_id)
         AND NOT EXISTS (SELECT FROM activity_log l WHERE l.account_id = e.account_id AND l.id = e.activity_id AND l.principal_kind = 'import')
     ), subscribed AS (
       SELECT 1 FROM (SELECT DISTINCT account_id, sub_account_id, name FROM pending) k
       WHERE EXISTS (SELECT FROM platform_objects s WHERE s.account_id = k.account_id AND s.sub_account_id = k.sub_account_id
         AND s.kind = $7 AND s.deleted_at IS NULL AND s.data->>'status' = 'active' AND s.data->'events' ? k.name) LIMIT 1
     ), quiet AS (
       INSERT INTO outbox_receipts (consumer, event_id, account_id, sub_account_id)
       SELECT $6, e.event_id, e.account_id, e.sub_account_id FROM pending e
       WHERE NOT EXISTS (SELECT FROM subscribed) ON CONFLICT DO NOTHING
     )
     SELECT e.event_id FROM pending e WHERE EXISTS (SELECT FROM subscribed)",
            &[
                list(&|n| Value::String(n.event.event_id.clone())),
                list(&|n| Value::String(n.event.account_id.clone())),
                list(&|n| Value::String(n.sub.clone())),
                list(&|n| opt_value(n.event.activity_id.as_deref())),
                list(&|n| Value::String(n.name.to_owned())),
                Param::from(CONSUMER),
                Param::from(SUBSCRIPTION),
            ],
        )
        .await?;
    let mut pending: HashSet<String> = found.iter().map(|r| r.string("event_id")).collect();
    for one in &named {
        let event = one.event;
        if !pending.remove(&event.event_id) {
            continue;
        }
        let subscriptions = migrator
            .query(
                "SELECT id FROM platform_objects WHERE account_id = $1 AND sub_account_id = $2 AND kind = $3 AND deleted_at IS NULL
         AND data->>'status' = 'active' AND data->'events' ? $4",
                &[Param::from(event.account_id.as_str()), Param::from(one.sub.as_str()), Param::from(SUBSCRIPTION), Param::from(one.name)],
            )
            .await?;
        if !subscriptions.is_empty() {
            let tenant = TenantContext::new(event.account_id.clone(), Some(one.sub.clone()), Principal::new(PrincipalKind::System, "webhooks"), 1);
            let ids: Vec<String> = subscriptions.iter().map(|r| r.string("id")).collect();
            database
                .with_tenant(&tenant, &TxOptions::default(), |client| async move {
                    for subscription in &ids {
                        let id = derived_id(&[DELIVERY, &event.event_id, subscription, "1"]);
                        migrator
                            .query(
                                "INSERT INTO platform_objects (account_id, id, sub_account_id, kind, data) VALUES ($1, $2, $3, $4, $5::jsonb) ON CONFLICT DO NOTHING",
                                &[Param::from(event.account_id.as_str()), Param::from(id.as_str()), Param::from(one.sub.as_str()), Param::from(DELIVERY), Param::json(&first_delivery(one, subscription, now()))],
                            )
                            .await?;
                        enqueue_send(&client, &sending(id, None)).await?;
                    }
                    Ok(())
                })
                .await?;
        }
        migrator
            .query(
                "INSERT INTO outbox_receipts (consumer, event_id, account_id, sub_account_id) VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
                &[Param::from(CONSUMER), Param::from(event.event_id.as_str()), Param::from(event.account_id.as_str()), Param::from(one.sub.as_str())],
            )
            .await?;
    }
    Ok(())
}

pub const WEBHOOK_TIMEOUT_MS: i64 = 15_000;

pub enum Fetched {
    Answered(u16),
    Refused(String),
    Failed,
}

#[async_trait]
pub trait HookFetch: Send + Sync {
    async fn post(&self, url: &str, headers: Vec<(String, String)>, body: String, timeout_ms: i64) -> Fetched;
}

pub struct TenantFetch(pub Seams);

#[async_trait]
impl HookFetch for TenantFetch {
    async fn post(&self, url: &str, headers: Vec<(String, String)>, body: String, timeout_ms: i64) -> Fetched {
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let wait = u64::try_from(timeout_ms).unwrap_or(0);
        let timer = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
            let _ = stop.send(true);
            stop.closed().await;
        });
        let answer = tenant_address_fetch(&self.0, url, AddressFetch { method: Some("POST".into()), headers, body: Some(body.into_bytes()), stopped: Some(stopped) }).await;
        timer.abort();
        match answer {
            Ok(answer) => Fetched::Answered(answer.status),
            Err(ReachError::Refused(refused)) => Fetched::Refused(refused.message),
            Err(ReachError::Failed(_)) => Fetched::Failed,
        }
    }
}

#[cfg(feature = "harness")]
pub struct BridgedHookFetch(pub Arc<dyn madops_base::harness::HarnessBridge>);

#[cfg(feature = "harness")]
#[async_trait]
impl HookFetch for BridgedHookFetch {
    async fn post(&self, url: &str, headers: Vec<(String, String)>, body: String, timeout_ms: i64) -> Fetched {
        let headers: Map<String, Value> = headers.into_iter().map(|(name, value)| (name, Value::String(value))).collect();
        let init = json!({ "method": "POST", "headers": headers, "body": body, "timeoutMs": timeout_ms });
        match madops_base::seams::networks::bridge::call(self.0.as_ref(), "fakes/hooks/fetch", vec![json!(url), init]).await {
            Ok(answer) => match answer.get("status").and_then(Value::as_u64).and_then(|s| u16::try_from(s).ok()) {
                Some(status) => Fetched::Answered(status),
                None => Fetched::Failed,
            },
            Err(thrown) if thrown.name == "Refused" => Fetched::Refused(thrown.message),
            Err(_) => Fetched::Failed,
        }
    }
}

pub struct WebhookProvider(pub Arc<dyn HookFetch>);

fn header_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => madops_base::json::stringify(other),
    }
}

#[async_trait]
impl SendProvider for WebhookProvider {
    fn retry_without_receipt(&self) -> Option<bool> {
        Some(false)
    }

    fn timeout_ms(&self) -> Option<i64> {
        Some(WEBHOOK_TIMEOUT_MS)
    }

    async fn send(&self, request: &SendRequest, options: &SendOptions) -> Result<SendResult, Error> {
        if !(options.may_write)() {
            return Ok(SendResult::NotWritten);
        }
        let mut headers: Vec<(String, String)> = vec![("content-type".into(), "application/json".into())];
        for (name, value) in request.headers.iter().flatten() {
            match headers.iter_mut().find(|(had, _)| had == name) {
                Some(slot) => slot.1 = header_text(value),
                None => headers.push((name.clone(), header_text(value))),
            }
        }
        Ok(match self.0.post(&request.to, headers, request.body.clone(), options.timeout_ms).await {
            Fetched::Answered(status) if (200..300).contains(&status) => SendResult::Sent { provider_id: Some(status.to_string()), recipient: None },
            Fetched::Answered(status) => SendResult::Refused { reason: format!("The address answered {status}."), code: Some(status.to_string()) },
            Fetched::Refused(reason) => SendResult::Refused { reason, code: None },
            Fetched::Failed => SendResult::Uncertain,
        })
    }

    async fn lookup(&self, _reference: &str, _options: Option<&LookupOptions>) -> Result<LookupResult, Error> {
        Ok(LookupResult::Unknown)
    }
}

fn named_records(state: Option<&Value>) -> Vec<String> {
    let Some(Value::Object(state)) = state else { return Vec::new() };
    let mut out = Vec::new();
    for key in ["contactId", "recordId", "fromId", "toId"] {
        if let Some(Value::String(id)) = state.get(key) {
            out.push(id.clone());
        }
    }
    for key in ["contactIds", "recordIds"] {
        if let Some(Value::Array(ids)) = state.get(key) {
            out.extend(ids.iter().filter_map(Value::as_str).map(str::to_owned));
        }
    }
    out
}

const READ_TOOL: [(&str, &str); 7] = [
    ("contacts", "contacts.get"),
    ("opportunities", "opportunities.get"),
    ("tasks", "tasks.get"),
    ("conversations", "conversations.messages.get"),
    ("calendars", "calendars.bookings.get"),
    ("payments", "payments.invoices.list"),
    ("sites", "sites.submissions.get"),
];

pub async fn subscriber_reader(ctx: &Ctx, subscription: &Value, module: &str) -> Result<Option<Ctx>, Error> {
    let Some((_, tool)) = READ_TOOL.iter().find(|(name, _)| *name == module) else { return Ok(None) };
    let text = |key: &str| subscription.get(key).and_then(Value::as_str).map(str::to_owned);
    let app_id = text("appId").unwrap_or_default();
    let principal = match (subscription.get("subscribedBy").is_some(), text("subscribedBy")) {
        (false, _) => Principal::new(PrincipalKind::App, app_id),
        (true, by) => {
            let by = by.unwrap_or_default();
            match text("grantId") {
                None if subscription.get("grantId").is_none() => Principal::new(PrincipalKind::User, by),
                grant => Principal::for_user(PrincipalKind::ConnectedAssistant, grant.unwrap_or_default(), by),
            }
        }
    };
    reader_as(ctx, principal, tool).await
}

fn place_of_reader(reader: &Ctx) -> Place {
    Place { sub_account_id: reader.tenant.sub_account_id.clone().unwrap_or_default(), account_id: reader.tenant.account_id.clone() }
}

const MOVED_FROM: [(&str, &[(&str, &str)]); 1] = [("appointment.rescheduled", &[("previousStart", "start")])];

async fn event_data(reader: &Ctx, delivery: &Value) -> Result<Option<Value>, Error> {
    let event = delivery.get("event").and_then(Value::as_str).unwrap_or_default();
    let empty = Value::Object(Map::new());
    let source = delivery.get("source").unwrap_or(&empty);
    if fact_keys(event).is_some() && (event != "message.sent" || source.get("facts").is_some()) {
        return fact_data(reader, delivery).await;
    }
    let Some(record_id) = source.get("recordId").and_then(Value::as_str) else { return Ok(Some(Value::Object(Map::new()))) };
    let record_kind = source.get("recordKind").and_then(Value::as_str);
    let db = db_of(reader)?;
    let place = place_of_reader(reader);
    let line = match source.get("activityId").and_then(Value::as_str) {
        None => None,
        Some(activity_id) => db
            .query(
                "SELECT after, before FROM activity_log_lines WHERE account_id = tenancy.account_id() AND entry_id = $1 AND record_id = $2
         ORDER BY (record_kind IS NOT DISTINCT FROM $3) DESC, line DESC LIMIT 1",
                &[Param::from(activity_id), Param::from(record_id), Param::from(record_kind)],
            )
            .await?
            .into_iter()
            .next(),
    };
    let after = line.as_ref().map(|r| r.value("after")).filter(|v| !v.is_null());
    let before_row = line.as_ref().map(|r| r.value("before")).filter(|v| !v.is_null());
    let logged = after.clone().or_else(|| before_row.clone());
    let logged_before = if after.is_some() { before_row.clone() } else { None };
    let mut wanted = vec![record_id.to_owned()];
    wanted.extend(named_records(logged.as_ref()));
    let about = find_records(db, &place, &unique(wanted), false).await?;
    let infos: Vec<_> = about.values().cloned().collect();
    let seen = seen_ids(reader, &place, &infos).await?;
    for id in about.keys() {
        if !seen.contains(id) {
            return Ok(None);
        }
    }
    if let Some(kind) = record_kind {
        if !about.contains_key(record_id) && unseen_objects(reader, Some(&place), &[(kind.to_owned(), record_id.to_owned())]).await?.contains(record_id) {
            return Ok(None);
        }
    }
    if record_kind == Some("contact") {
        if (event == "contact.created" || event == "contact.updated") && !about.contains_key(record_id) {
            return Ok(None);
        }
        let erased = db
            .query(
                "SELECT 1 FROM activity_log_lines WHERE account_id = tenancy.account_id() AND record_kind = 'contact-erasure' AND record_id = $1 LIMIT 1",
                &[Param::from(record_id)],
            )
            .await?;
        if !erased.is_empty() {
            return Ok(None);
        }
    }
    let mut out = Map::new();
    out.insert("id".into(), Value::String(record_id.to_owned()));
    out.insert("kind".into(), opt_value(record_kind));
    let Some(logged) = logged else { return Ok(Some(Value::Object(out))) };
    let defs = match record_kind.filter(|k| !k.is_empty()) {
        Some(kind) => load_fields(db, &place, Some(kind), LoadFields::default()).await?,
        None => Vec::new(),
    };
    let hidden = hidden_keys(&defs, &reader.visibility);
    let mut key_of: Vec<(String, String)> = Vec::new();
    for def in &defs {
        for (from, to) in [(def.id.clone(), def.key.clone()), (def.key.clone(), def.key.clone())] {
            match key_of.iter_mut().find(|(had, _)| *had == from) {
                Some(slot) => slot.1 = to,
                None => key_of.push((from, to)),
            }
        }
    }
    let none = BTreeSet::new();
    let state = logged_seen(record_kind, &logged, &hidden, &none);
    let state = match record_kind.and_then(hooks_of).and_then(|h| h.logged_as.clone()) {
        Some(as_) if !reads_contacts(reader, &place).await? => as_(reader.clone(), place.clone(), state, hidden_keys(&defs, &contact_sight(reader, &place).await?)).await?,
        _ => state,
    };
    let before = logged_before.map(|b| logged_seen(record_kind, &b, &hidden, &none));
    let mut fields = Map::new();
    if let Some(Value::Object(own)) = state.get("fields") {
        for (id_or_key, value) in own {
            if let Some((_, key)) = key_of.iter().find(|(from, _)| from == id_or_key) {
                if !hidden.contains(key) {
                    fields.insert(key.clone(), value.clone());
                }
            }
        }
    }
    if let Value::Object(state) = &state {
        for (key, value) in state {
            if !["fields", "sharedState", "id", "notices"].contains(&key.as_str()) && !hidden.contains(key) {
                out.insert(key.clone(), value.clone());
            }
        }
    }
    if let Some((_, moved)) = MOVED_FROM.iter().find(|(name, _)| *name == event) {
        for (name, key) in *moved {
            if let Some(value) = before.as_ref().and_then(|b| b.get(*key)) {
                if !hidden.contains(*key) {
                    out.insert((*name).to_owned(), value.clone());
                }
            }
        }
    }
    if let Some(occurrence) = source.get("occurrence") {
        out.insert("bookingId".into(), Value::String(record_id.to_owned()));
        if let Some(date) = occurrence.get("occurrenceDate") {
            out.insert("occurrenceDate".into(), date.clone());
        }
        if !hidden.contains("start") {
            if let Some(start) = occurrence.get("start") {
                out.insert("start".into(), start.clone());
            }
            if let Some(previous) = occurrence.get("previousStart") {
                out.insert("previousStart".into(), previous.clone());
            }
        }
        if let Some(status) = occurrence.get("status") {
            if !hidden.contains("status") {
                out.insert("status".into(), status.clone());
            }
        }
    }
    out.insert("fields".into(), Value::Object(fields));
    Ok(Some(Value::Object(out)))
}

fn text_or_null(facts: &Map<String, Value>, key: &str) -> Value {
    facts.get(key).filter(|v| v.is_string()).cloned().unwrap_or(Value::Null)
}

fn money_of(amount: Option<&Value>, currency: Option<&Value>) -> Value {
    match (amount, currency) {
        (Some(amount @ Value::Number(n)), Some(Value::String(currency))) if n.as_f64().is_some_and(|f| f.is_finite() && f.fract() == 0.0) => {
            json!({ "amountMicros": amount, "currency": currency })
        }
        _ => Value::Null,
    }
}

fn fact_shape(event: &str, f: &Map<String, Value>, hides_any: bool, occurred_at: &Value) -> Option<Value> {
    let t = |key: &str| text_or_null(f, key);
    let mut out = Map::new();
    match event {
        "message.received" => {
            out.insert("id".into(), t("messageId"));
            out.insert("kind".into(), json!("message"));
            out.insert("messageId".into(), t("messageId"));
            out.insert("conversationId".into(), t("conversationId"));
            out.insert("contactId".into(), t("contactId"));
            out.insert("channel".into(), t("channel"));
            out.insert("channelAccountId".into(), t("channelAccountId"));
            out.insert("direction".into(), json!("inbound"));
            out.insert("subject".into(), t("subject"));
            out.insert("body".into(), json!(f.get("body").and_then(Value::as_str).unwrap_or("")));
            out.insert("attachments".into(), f.get("attachments").filter(|v| v.is_number()).cloned().unwrap_or(json!(0)));
            out.insert("receivedAt".into(), f.get("at").filter(|v| v.is_string()).cloned().unwrap_or_else(|| occurred_at.clone()));
        }
        "message.sent" => {
            out.insert("id".into(), t("contactId"));
            out.insert("kind".into(), json!("contact"));
            out.insert("messageId".into(), t("messageId"));
            out.insert("conversationId".into(), t("conversationId"));
            out.insert("contactId".into(), t("contactId"));
            out.insert("channel".into(), t("channel"));
            out.insert("channelAccountId".into(), t("channelAccountId"));
            out.insert("direction".into(), json!("outbound"));
            out.insert("status".into(), t("status"));
            out.insert("subject".into(), t("subject"));
            out.insert("body".into(), t("body"));
            out.insert("attachments".into(), f.get("attachments").filter(|v| v.is_number()).cloned().unwrap_or(json!(0)));
        }
        "invoice.paid" => {
            out.insert("id".into(), t("invoiceId"));
            out.insert("kind".into(), json!("invoice"));
            out.insert("invoiceId".into(), t("invoiceId"));
            out.insert("contactId".into(), t("contactId"));
            out.insert("total".into(), money_of(f.get("amount"), f.get("currency")));
            out.insert("productIds".into(), f.get("productIds").filter(|v| v.is_array()).cloned().unwrap_or(json!([])));
        }
        "payment.received" => {
            out.insert("id".into(), t("paymentId"));
            out.insert("kind".into(), json!("payment"));
            out.insert("paymentId".into(), t("paymentId"));
            out.insert("contactId".into(), t("contactId"));
            out.insert("amount".into(), money_of(f.get("amountMicros"), f.get("currency")));
            out.insert("paidAt".into(), t("paidAt"));
            out.insert("opportunityId".into(), t("opportunityId"));
            for key in ["paidFor", "invoiceId", "number", "instalment", "depositPaid", "paidInFull", "orderId", "subscriptionId", "bookingId"] {
                out.insert(key.into(), f.get(key).cloned().unwrap_or(Value::Null));
            }
        }
        "form.submitted" => {
            out.insert("id".into(), t("submissionId"));
            out.insert("kind".into(), json!("form-submission"));
            out.insert("submissionId".into(), t("submissionId"));
            out.insert("formId".into(), t("formId"));
            out.insert("formKind".into(), t("kind"));
            out.insert("contactId".into(), t("contactId"));
            out.insert("page".into(), t("page"));
            out.insert("submittedAt".into(), occurred_at.clone());
            if let Some(order) = f.get("orderId").filter(|v| v.is_string()) {
                out.insert("orderId".into(), order.clone());
            }
            if !hides_any {
                out.insert("answers".into(), f.get("answers").filter(|v| v.is_object()).cloned().unwrap_or(json!({})));
                if let Some(terms) = f.get("termsAccepted").filter(|v| v.is_boolean()) {
                    out.insert("termsAccepted".into(), terms.clone());
                }
                if f.contains_key("score") || f.contains_key("category") {
                    out.insert("score".into(), f.get("score").cloned().unwrap_or(Value::Null));
                    out.insert("category".into(), f.get("category").cloned().unwrap_or(Value::Null));
                }
            }
        }
        _ => return None,
    }
    Some(Value::Object(out))
}

async fn fact_data(reader: &Ctx, delivery: &Value) -> Result<Option<Value>, Error> {
    let event = delivery.get("event").and_then(Value::as_str).unwrap_or_default();
    let source = delivery.get("source");
    let Some(Value::Object(facts)) = source.and_then(|s| s.get("facts")) else { return Ok(None) };
    if let Some(contact_id) = facts.get("contactId").and_then(Value::as_str) {
        let place = place_of_reader(reader);
        let about = find_records(db_of(reader)?, &place, &[contact_id.to_owned()], false).await?;
        let infos: Vec<_> = about.values().cloned().collect();
        let seen = seen_ids(reader, &place, &infos).await?;
        if !about.contains_key(contact_id) || !seen.contains(contact_id) {
            return Ok(None);
        }
    }
    let occurred_at = source.and_then(|s| s.get("occurredAt")).cloned().unwrap_or(Value::Null);
    let hides_any = !reader.visibility.hidden_fields.is_empty() || !reads_contacts(reader, &place_of_reader(reader)).await?;
    Ok(fact_shape(event, facts, hides_any, &occurred_at))
}

fn module_of(event: &str) -> String {
    webhook_module(event).unwrap_or_default()
}

async fn prepare(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let id = input.get("id").and_then(Value::as_str).unwrap_or_default();
    let Some(delivery) = find(db, DELIVERY, id, FindOptions::default()).await? else {
        return Ok(json!({ "dispatch": { "gone": { "reason": "The delivery is gone." } } }));
    };
    let subscription_id = delivery.text("subscriptionId").unwrap_or_default().to_owned();
    let subscription = find(db, SUBSCRIPTION, &subscription_id, FindOptions { deleted: true, ..FindOptions::default() }).await?;
    let Some(subscription) = subscription.filter(|s| s.deleted_at.is_none()) else {
        return Ok(json!({ "dispatch": { "stop": { "status": "cancelled", "reason": "The subscription was deleted." } } }));
    };
    let event = delivery.text("event").unwrap_or_default().to_owned();
    let reader = subscriber_reader(&ctx, &subscription.data, &module_of(&event)).await?;
    let data = match &reader {
        None => None,
        Some(reader) => event_data(reader, &delivery.data).await?,
    };
    let Some(data) = data else {
        let reason = "The subscriber does not see what the event is about.";
        return Ok(match delivery.text("next") {
            Some(_) => json!({ "dispatch": { "stop": { "status": "unseen", "reason": reason } } }),
            None => json!({ "dispatch": { "gone": { "reason": reason } } }),
        });
    };
    let secret = match subscription.text("signingSecretId").filter(|s| !s.is_empty()) {
        Some(secret_id) => secrets::get(db, secret_id, SIGNING_SECRET).await?,
        None => None,
    };
    let Some(secret) = secret else {
        return Ok(json!({ "dispatch": { "stop": { "status": "cancelled", "reason": "The subscription has no signing secret; make it again." } } }));
    };
    let event_id = delivery.text("eventId").unwrap_or_default().to_owned();
    let data = if module_of(&event) == "conversations" { hide_secrets_in(&data) } else { hide_sign_ins_in(&data) };
    let mut body = Map::new();
    let given = [
        ("id", delivery.get("eventId").cloned()),
        ("event", delivery.get("event").cloned()),
        ("version", subscription.get("version").cloned()),
        ("occurredAt", delivery.get("source").and_then(|s| s.get("occurredAt")).cloned()),
        ("subAccountId", Some(ctx.tenant.sub_account_id.clone().map_or(Value::Null, Value::String))),
        ("data", Some(data)),
    ];
    for (key, value) in given {
        if let Some(value) = value {
            body.insert(key.to_owned(), value);
        }
    }
    let body = stringify(&Value::Object(body));
    let headers: Map<String, Value> = sign_delivery(&secret, &event_id, ctx.now().div_euclid(1000), &body).into_iter().map(|(k, v)| (k.to_owned(), Value::String(v))).collect();
    let mut send = Map::new();
    send.insert("channel".into(), json!(WEBHOOK_CHANNEL));
    send.insert("to".into(), subscription.get("url").cloned().unwrap_or(Value::Null));
    send.insert("body".into(), Value::String(body));
    send.insert("headers".into(), Value::Object(headers));
    Ok(json!({
        "dispatch": {
            "send": send,
            "consent": { "none": "an App's event delivery reaches no person" },
            "charge": { "none": "the Wallet charges no webhook delivery" },
        }
    }))
}

fn number_value(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() < 9.007_199_254_740_992e15 {
        json!(n as i64)
    } else {
        json!(n)
    }
}

fn with(data: &Value, entries: &[(&str, Value)]) -> Value {
    let mut map = match data {
        Value::Object(map) => map.clone(),
        _ => Map::new(),
    };
    for (key, value) in entries {
        map.insert((*key).to_owned(), value.clone());
    }
    Value::Object(map)
}

async fn settle(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let id = input.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
    let Some(delivery) = find(db, DELIVERY, &id, FindOptions { lock: true, ..FindOptions::default() }).await? else {
        return Ok(kept(&ctx, json!({ "id": id, "status": "gone" })));
    };
    let stopped = input.get("status").and_then(Value::as_str);
    if let Some(next) = delivery.text("next").filter(|_| stopped != Some("cancelled")) {
        if find(db, DELIVERY, next, FindOptions::default()).await?.is_some_and(|d| d.text("result").is_none()) {
            enqueue_send(db, &sending(next.to_owned(), None)).await?;
        }
    }
    if stopped == Some("unseen") {
        return Ok(kept(&ctx, json!({ "id": delivery.id, "status": "unseen" })));
    }
    let now = ctx.now();
    let at = iso_ms(now);
    let outcome = input.get("outcome").and_then(Value::as_str).unwrap_or_default();
    let code_text = input.get(if outcome == "sent" { "providerId" } else { "code" }).and_then(Value::as_str);
    let code = code_text.map_or(f64::NAN, z::string_to_number);
    let result = match outcome {
        "sent" => "delivered",
        "unknown" => "timed-out",
        _ => "failed",
    };
    let status = if code.is_finite() && code.fract() == 0.0 { number_value(code) } else { Value::Null };
    save(&ctx, &delivery, with(&delivery.data, &[("at", json!(at)), ("result", json!(result)), ("status", status)])).await?;
    if result == "delivered" || outcome == "stopped" {
        return Ok(json!({ "id": delivery.id, "status": result }));
    }
    let subscription_id = delivery.text("subscriptionId").unwrap_or_default().to_owned();
    let Some(subscription) = find(db, SUBSCRIPTION, &subscription_id, FindOptions { lock: true, ..FindOptions::default() }).await? else {
        return Ok(json!({ "id": delivery.id, "status": result }));
    };
    let occurred = delivery.get("source").and_then(|s| s.get("occurredAt")).and_then(Value::as_str).and_then(madops_base::js::date_parse);
    let left = occurred.map(|at| RETRY_FOR_MS - (now - at));
    if let Some(left) = left.filter(|left| *left > 0) {
        let attempt = delivery.get("attempt").and_then(Value::as_f64);
        let backoff = attempt
            .filter(|a| a.fract() == 0.0 && *a >= 1.0 && *a <= BACKOFF_SECONDS.len() as f64)
            .map_or(BACKOFF_SECONDS[BACKOFF_SECONDS.len() - 1], |a| BACKOFF_SECONDS[a as usize - 1]);
        let wait = backoff.min((left + 999).div_euclid(1000));
        let next_attempt = attempt.map_or(Value::Null, |a| number_value(a + 1.0));
        let data = with(&delivery.data, &[("attempt", next_attempt), ("at", Value::Null), ("result", Value::Null), ("status", Value::Null), ("next", Value::Null)]);
        let next = create(&ctx, NewObject::new(DELIVERY, data).with_id(uuidv7())).await?;
        enqueue_send(db, &sending(next.id.clone(), Some(wait as f64))).await?;
    } else if subscription.text("status") != Some("failing") {
        save(&ctx, &subscription, with(&subscription.data, &[("status", json!("failing"))])).await?;
    }
    Ok(json!({ "id": delivery.id, "status": result }))
}

pub fn prepare_tool() -> Tool {
    platform_tool(Tool {
        name: "webhooks.dispatch.prepare",
        title: "Build a webhook delivery as it leaves",
        description: "For the dispatcher only: the delivery as it goes now, the event as the subscribing App may see it, signed with its subscription's signing secret and a timestamp; or why nothing goes (the subscription was deleted, or the App lost the scope).",
        input: dispatch_ref(),
        output: dispatch_prepared(),
        tables: vec![],
        action_class: ActionClass::Read,
        scope: ToolScope::SubAccount,
        principals: vec![PrincipalKind::System],
        settles: true,
        permission: Permission { module: "apps", action: RoleAction::View },
        copy: not_copied(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(prepare),
        ..defaults()
    })
}

pub fn settle_tool() -> Tool {
    platform_tool(Tool {
        name: "webhooks.dispatch.settle",
        title: "Record a webhook delivery attempt",
        description: "For the dispatcher only: what the App's address answered, kept in the delivery log with its time and reply code. A failed attempt is tried again with backoff for 24 hours from the event; after that the subscription is marked failing and Needs attention tells the Admins.",
        input: dispatch_settlement(),
        output: z::object([("id", z::uuid()), ("status", z::string())]),
        tables: vec!["platform_objects"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("What an address answered stays what it answered."),
        scope: ToolScope::SubAccount,
        principals: vec![PrincipalKind::System],
        settles: true,
        permission: Permission { module: "apps", action: RoleAction::ManageSettings },
        copy: not_copied(),
        examples: vec![json!({ "id": EXAMPLE_ID, "outcome": "sent", "providerId": "200" })],
        handler: handler(settle),
        ..defaults()
    })
}
