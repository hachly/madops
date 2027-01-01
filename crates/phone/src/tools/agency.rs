// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashMap};

use madops_base::collate::locale_compare;
use madops_base::context::{CallResult, ChangeLine, Ctx, NestedCallOptions, OutsideAgain, OutsideOptions};
use madops_base::db::{Db, Param, TxOptions};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::ids::new_id;
use madops_base::json::{JsonObject, iso_ms, js_cmp, js_number};
use madops_base::kit::{event_job_input, is_tenant_access_error};
use madops_base::record::access::user_access;
use madops_base::record::csv::to_csv;
use madops_base::record::util::acting_user;
use madops_base::record::{EXAMPLE_ID, Place, db_of};
use madops_base::seams::engine::{DUE_EVENTS, EventAt, ScheduledEventInput, due_event, schedule_event, take_due};
use madops_base::shared::js::{len16, to_lower, trim_end};
use madops_base::tenant::{PrincipalKind, TenantContext};
use madops_base::tool::{ActionClass, Calls, CopyRule, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, ToolScope, UndoRule, handler, WhenPaused};
use madops_base::z;
use serde_json::{Value, json};

use crate::calls::default_settings;
use crate::common::{MODULE, PHONE_VIEW, SETTINGS, account_where, call_tool, event, invalid, js_number_value, phone_tool, platform, sub_accounts_read};
use crate::schemas;
use crate::store::{InsertOptions, Where, by_key, insert, outside, same, save};
use madops_base::json::object_of as object;
use crate::common::kept_ok as kept;

pub const CLIENT_CREATED: &str = "clients.created";
const SETTINGS_UPDATE: &str = "phone-settings.update";
const NUMBER_UPDATE: &str = "phone-numbers.update";
const REBILLING_LIST: &str = "rebilling.list";
const TEXTING_STATS: &str = "conversations.texting-stats.list";
const OPT_OUT_STATS: &str = "consent.text-opt-outs.list";
const ACCOUNT_SEND: &str = "account-emails.send";

pub const CLIENT_DEFAULTS: &str = "client-defaults";
pub const WARNINGS: &str = "warning-settings";
const WARNING_STATE: &str = "warning-state";
const ACCOUNT_KEY: &str = "account";

pub const WARNINGS_CHECK: &str = "phone.warnings.check";
const WARNINGS_EVENT: &str = "phone.warnings-due";
const HOUR_MS: i64 = 3_600_000;
const DAY_MS: i64 = 86_400_000;
pub const PERIOD_DAYS: i64 = 30;
pub const MIN_TEXTS: i64 = 50;
pub const MAX_RECIPIENTS: usize = 5;

pub const EXPORT_KIND: &str = "phone-client-export";

fn warnings_key(account_id: &str) -> String {
    format!("phone.warnings:{account_id}")
}

fn not_copied() -> CopyRule {
    CopyRule::not_applicable("The Account's own phone settings for its Sub-accounts, not a Sub-account's setup.")
}

const METRICS: [&str; 2] = ["errorRate", "optOutRate"];

fn percent() -> z::Schema {
    z::number().min(0).max(100)
}

fn levels_schema() -> z::Schema {
    z::object([("warning", percent()), ("restriction", percent())])
}

fn warning_settings() -> z::Schema {
    z::object([("errorRate", levels_schema()), ("optOutRate", levels_schema()), ("recipients", z::array(z::email())), ("requesterId", schemas::id().nullable())])
}

fn default_warnings() -> JsonObject {
    object(json!({ "errorRate": { "warning": 5, "restriction": 10 }, "optOutRate": { "warning": 1, "restriction": 3 }, "recipients": [], "requesterId": null }))
}

fn client_defaults() -> z::Schema {
    z::object([("automaticLookups", z::boolean())])
}

fn platform_defaults() -> JsonObject {
    let mut out = JsonObject::new();
    out.insert("automaticLookups".into(), default_settings().get("automaticLookups").cloned().unwrap_or(Value::Null));
    out
}

fn a2p_status() -> z::Schema {
    z::enumeration(&["none", "draft", "pending", "approved", "rejected"])
}

fn recording_schema() -> z::Schema {
    z::enumeration(&["all", "some", "none"])
}

fn issue() -> z::Schema {
    z::object([
        ("kind", z::enumeration(&["a2p-rejected", "a2p-not-approved", "toll-free-rejected", "emergency-address-rejected", "port-rejected", "high-error-rate", "high-opt-out-rate"])),
        ("level", z::enumeration(&["attention", "warning", "restriction"])),
        ("detail", z::string()),
        ("fixUrl", z::string()),
    ])
}

fn texts_schema() -> z::Schema {
    z::object([
        ("sent", z::number().int().nonnegative()),
        ("delivered", z::number().int().nonnegative()),
        ("failed", z::number().int().nonnegative()),
        ("notSent", z::number().int().nonnegative()),
        ("deliveryRate", z::number().nullable()),
        ("errorRate", z::number().nullable()),
        ("optOuts", z::number().int().nonnegative()),
        ("optOutRate", z::number().nullable()),
    ])
}

fn calls_schema() -> z::Schema {
    z::object([("ended", z::number().int().nonnegative()), ("answered", z::number().int().nonnegative()), ("completionRate", z::number().nullable())])
}

fn client_row() -> z::Schema {
    z::object([
        ("subAccount", z::object([("id", schemas::id()), ("name", z::string())])),
        ("activeNumbers", z::number().int().nonnegative()),
        ("a2p", a2p_status()),
        ("lookups", z::boolean()),
        ("recording", recording_schema().nullable()),
        ("rebilling", z::object([("texts", z::boolean()), ("calls", z::boolean()), ("numbers", z::boolean())]).nullable()),
        ("texts", texts_schema().nullable()),
        ("calls", calls_schema()),
        ("portsInProgress", z::number().int().nonnegative()),
        ("issues", z::array(issue())),
    ])
}

fn filters() -> Vec<(&'static str, z::Schema)> {
    vec![
        ("q", z::string().trim().max(200).optional()),
        ("a2p", a2p_status().optional()),
        ("lookups", z::query_boolean().optional()),
        ("recording", recording_schema().optional()),
        ("issues", z::query_boolean().optional()),
    ]
}

fn spread(base: &JsonObject, more: Option<&JsonObject>) -> JsonObject {
    let mut out = base.clone();
    if let Some(more) = more {
        for (k, v) in more {
            out.insert(k.clone(), v.clone());
        }
    }
    out
}

fn pct(part: i64, whole: i64) -> Option<f64> {
    if whole == 0 {
        return None;
    }
    Some(((part as f64 / whole as f64) * 1000.0 + 0.5).floor() / 10.0)
}

fn opt_number(value: Option<f64>) -> Value {
    value.map_or(Value::Null, js_number_value)
}

#[derive(Clone, Default)]
struct PhoneFacts {
    active_numbers: i64,
    bought_numbers: i64,
    recording: i64,
    us_local: i64,
    toll_free_rejected: i64,
    emergency_rejected: i64,
    ports: i64,
    ports_rejected: i64,
    lookups_off: bool,
    brands: Vec<String>,
    campaigns: Vec<String>,
    ended: i64,
    answered: i64,
}

fn strings(value: Value) -> Vec<String> {
    match value {
        Value::Array(items) => items.into_iter().map(|v| v.as_str().map(str::to_owned).unwrap_or_default()).collect(),
        _ => Vec::new(),
    }
}

async fn phone_facts(db: &Db, account_id: &str, ids: &[String], since: &str) -> Result<HashMap<String, PhoneFacts>, Error> {
    let mut out: HashMap<String, PhoneFacts> = HashMap::new();
    if ids.is_empty() {
        return Ok(out);
    }
    let rows = db
        .query(
            "SELECT sub_account_id::text AS id,
            count(*) FILTER (WHERE kind = 'number' AND data ->> 'status' = 'active')::int AS numbers,
            count(*) FILTER (WHERE kind = 'number' AND data ->> 'status' = 'active' AND data ->> 'source' IN ('bought', 'ported'))::int AS bought,
            count(*) FILTER (WHERE kind = 'number' AND data ->> 'status' = 'active' AND data -> 'recording' ->> 'record' = 'true')::int AS recording,
            count(*) FILTER (WHERE kind = 'number' AND data ->> 'status' = 'active' AND data ->> 'country' = 'US' AND data ->> 'type' = 'local' AND data ->> 'source' <> 'own-provider')::int AS us_local,
            count(*) FILTER (WHERE kind = 'number' AND data ->> 'status' = 'active' AND data -> 'tollFree' ->> 'status' = 'rejected')::int AS toll_free_rejected,
            count(*) FILTER (WHERE kind = 'number' AND data ->> 'status' = 'active' AND data -> 'emergencyAddress' ->> 'status' = 'rejected')::int AS emergency_rejected,
            count(*) FILTER (WHERE kind = 'port' AND data ->> 'status' IN ('submitted', 'in-progress'))::int AS ports,
            count(*) FILTER (WHERE kind = 'port' AND data ->> 'status' = 'rejected' AND data ->> 'submittedAt' >= $3)::int AS ports_rejected,
            bool_or(kind = 'settings' AND key = 'settings' AND data ->> 'automaticLookups' = 'false') AS lookups_off,
            coalesce(array_agg(data ->> 'status') FILTER (WHERE kind = 'brand'), '{}') AS brands,
            coalesce(array_agg(CASE WHEN EXISTS (
                SELECT 1 FROM phone.objects b
                 WHERE b.account_id = o.account_id AND b.sub_account_id = o.sub_account_id AND b.kind = 'brand' AND b.deleted_at IS NULL
                   AND b.id::text = o.data ->> 'brandId' AND b.data ->> 'status' IN ('suspended', 'deleted')
              ) THEN 'suspended' ELSE o.data ->> 'status' END) FILTER (WHERE o.kind = 'campaign'), '{}') AS campaigns
       FROM phone.objects o
      WHERE account_id = $1 AND sub_account_id = ANY ($2::uuid[]) AND deleted_at IS NULL
        AND kind IN ('number', 'port', 'settings', 'brand', 'campaign')
        AND (kind <> 'number' OR coalesce(data ->> 'channel', '') <> 'whatsapp')
      GROUP BY sub_account_id",
            &[Param::from(account_id), Param::array(ids), Param::from(since)],
        )
        .await?;
    for r in rows {
        out.insert(
            r.string("id"),
            PhoneFacts {
                active_numbers: r.i64("numbers").unwrap_or(0),
                bought_numbers: r.i64("bought").unwrap_or(0),
                recording: r.i64("recording").unwrap_or(0),
                us_local: r.i64("us_local").unwrap_or(0),
                toll_free_rejected: r.i64("toll_free_rejected").unwrap_or(0),
                emergency_rejected: r.i64("emergency_rejected").unwrap_or(0),
                ports: r.i64("ports").unwrap_or(0),
                ports_rejected: r.i64("ports_rejected").unwrap_or(0),
                lookups_off: r.bool("lookups_off") == Some(true),
                brands: strings(r.value("brands")),
                campaigns: strings(r.value("campaigns")),
                ..PhoneFacts::default()
            },
        );
    }
    let calls = db
        .query(
            "SELECT sub_account_id::text AS id, count(*)::int AS ended, count(*) FILTER (WHERE data ->> 'answeredAt' IS NOT NULL)::int AS answered
       FROM phone.objects
      WHERE account_id = $1 AND sub_account_id = ANY ($2::uuid[]) AND kind = 'call' AND deleted_at IS NULL AND data ->> 'startedAt' >= $3
        AND data ->> 'status' NOT IN ('blocked', 'queued', 'ringing', 'in-progress')
        AND coalesce(data ->> 'logged', 'false') <> 'true' AND coalesce(data ->> 'emergency', 'false') <> 'true'
      GROUP BY sub_account_id",
            &[Param::from(account_id), Param::array(ids), Param::from(since)],
        )
        .await?;
    for r in calls {
        let id = r.string("id");
        let mut facts = out.get(&id).cloned().unwrap_or_default();
        facts.ended = r.i64("ended").unwrap_or(0);
        facts.answered = r.i64("answered").unwrap_or(0);
        out.insert(id, facts);
    }
    Ok(out)
}

fn a2p_of(brands: &[String], campaigns: &[String]) -> &'static str {
    let all: Vec<&str> = brands.iter().map(String::as_str).filter(|b| *b != "deleted" && *b != "deleting").chain(campaigns.iter().map(String::as_str)).collect();
    let has = |list: &[&str], s: &str| list.contains(&s);
    let campaign_has = |s: &str| campaigns.iter().any(|c| c == s);
    if campaign_has("approved") {
        return "approved";
    }
    if has(&all, "rejected") || has(&all, "suspended") || campaign_has("expired") {
        return "rejected";
    }
    if has(&all, "pending") || has(&all, "in-review") || has(&all, "awaiting-code") {
        return "pending";
    }
    if !all.is_empty() {
        return "draft";
    }
    "none"
}

#[derive(Clone)]
struct Texts {
    sent: i64,
    delivered: i64,
    failed: i64,
    not_sent: i64,
    delivery_rate: Option<f64>,
    error_rate: Option<f64>,
    opt_outs: i64,
    opt_out_rate: Option<f64>,
}

impl Texts {
    fn rate(&self, metric: &str) -> Option<f64> {
        if metric == "errorRate" { self.error_rate } else { self.opt_out_rate }
    }

    fn to_json(&self) -> Value {
        json!({
            "sent": self.sent,
            "delivered": self.delivered,
            "failed": self.failed,
            "notSent": self.not_sent,
            "deliveryRate": opt_number(self.delivery_rate),
            "errorRate": opt_number(self.error_rate),
            "optOuts": self.opt_outs,
            "optOutRate": opt_number(self.opt_out_rate),
        })
    }
}

fn int_of(value: &Value, key: &str) -> i64 {
    value.get(key).and_then(Value::as_f64).map_or(0, |n| n as i64)
}

async fn text_figures(ctx: &Ctx, ids: &[String]) -> Result<Option<HashMap<String, Texts>>, Error> {
    if ids.is_empty() {
        return Ok(Some(HashMap::new()));
    }
    let sent = match call_tool(ctx, TEXTING_STATS, json!({ "subAccountIds": ids, "days": PERIOD_DAYS }), None).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(error) if error.code == ErrorCode::UnknownTool => return Ok(None),
        CallResult::Err(error) => return Err(error.into()),
    };
    let opted_out = call_tool(ctx, OPT_OUT_STATS, json!({ "subAccountIds": ids, "days": PERIOD_DAYS }), None).await?;
    let mut opt_outs: HashMap<String, i64> = HashMap::new();
    match &opted_out {
        CallResult::Ok { data, .. } => {
            for s in data.get("subAccounts").and_then(Value::as_array).into_iter().flatten() {
                opt_outs.insert(s.get("subAccountId").and_then(Value::as_str).unwrap_or("").to_owned(), int_of(s, "optOuts"));
            }
        }
        CallResult::Err(error) if error.code != ErrorCode::UnknownTool => return Err(error.clone().into()),
        CallResult::Err(_) => {}
    }
    let mut counted: HashMap<String, Value> = HashMap::new();
    for s in sent.get("subAccounts").and_then(Value::as_array).into_iter().flatten() {
        counted.insert(s.get("subAccountId").and_then(Value::as_str).unwrap_or("").to_owned(), s.clone());
    }
    let mut out = HashMap::new();
    for id in ids {
        let c = counted.get(id).cloned().unwrap_or_else(|| json!({ "sent": 0, "delivered": 0, "failed": 0, "notSent": 0 }));
        let (sent, delivered, failed, not_sent) = (int_of(&c, "sent"), int_of(&c, "delivered"), int_of(&c, "failed"), int_of(&c, "notSent"));
        let o = opt_outs.get(id).copied().unwrap_or(0);
        let judged = sent >= MIN_TEXTS;
        out.insert(
            id.clone(),
            Texts {
                sent,
                delivered,
                failed,
                not_sent,
                delivery_rate: pct(delivered, sent + not_sent),
                error_rate: if judged { pct(failed, sent) } else { None },
                opt_outs: o,
                opt_out_rate: if judged { pct(o, sent) } else { None },
            },
        );
    }
    Ok(Some(out))
}

fn level_of(rate: Option<f64>, levels: &Value) -> &'static str {
    let Some(rate) = rate else { return "none" };
    let at = |k: &str| levels.get(k).and_then(Value::as_f64).unwrap_or(f64::NAN);
    if rate >= at("restriction") {
        return "restriction";
    }
    if rate >= at("warning") {
        return "warning";
    }
    "none"
}

fn rank(level: &str) -> i32 {
    match level {
        "warning" => 1,
        "restriction" => 2,
        _ => 0,
    }
}

fn metric_words(metric: &str) -> &'static str {
    if metric == "errorRate" { "texts failing" } else { "people opting out of texts" }
}

fn level_text(levels: &Value, level: &str) -> String {
    levels.get(level).and_then(Value::as_f64).map_or_else(|| "not set".to_owned(), js_number)
}

fn issues_of(id: &str, f: &PhoneFacts, a2p: &str, texts: Option<&Texts>, warnings: &JsonObject) -> Vec<Value> {
    let page = |path: &str| format!("/s/{id}/settings/{path}");
    let mut out = Vec::new();
    let push = |out: &mut Vec<Value>, kind: &str, level: &str, detail: String, fix: String| out.push(json!({ "kind": kind, "level": level, "detail": detail, "fixUrl": fix }));
    if a2p == "rejected" {
        push(&mut out, "a2p-rejected", "attention", "The carriers refused its US texting registration, so texts from its local numbers to US numbers do not go out. Correct it and send it again.".into(), page("phone-registration"));
    } else if f.us_local > 0 && a2p != "approved" {
        push(&mut out, "a2p-not-approved", "attention", "It has US local numbers but no approved US texting registration, so their texts to US numbers do not go out.".into(), page("phone-registration"));
    }
    if f.toll_free_rejected > 0 {
        let what = if f.toll_free_rejected == 1 { "a number".to_owned() } else { format!("{} numbers", f.toll_free_rejected) };
        push(&mut out, "toll-free-rejected", "attention", format!("The carrier rejected the toll-free verification of {what}, so its texts to US numbers stop."), page("phone-registration"));
    }
    if f.emergency_rejected > 0 {
        let what = if f.emergency_rejected == 1 { "a number".to_owned() } else { format!("{} numbers", f.emergency_rejected) };
        push(&mut out, "emergency-address-rejected", "attention", format!("The carrier rejected the emergency address of {what}."), page("phone-numbers"));
    }
    if f.ports_rejected > 0 {
        let what = if f.ports_rejected == 1 { "a request".to_owned() } else { format!("{} requests", f.ports_rejected) };
        push(&mut out, "port-rejected", "attention", format!("The carrier rejected {what} to bring numbers in, in the last {PERIOD_DAYS} days."), page("phone-numbers"));
    }
    if let Some(texts) = texts {
        for (metric, kind) in [("errorRate", "high-error-rate"), ("optOutRate", "high-opt-out-rate")] {
            let levels = warnings.get(metric).cloned().unwrap_or(Value::Null);
            let level = level_of(texts.rate(metric), &levels);
            if level == "none" {
                continue;
            }
            let rate = js_number(texts.rate(metric).unwrap_or(0.0));
            push(
                &mut out,
                kind,
                level,
                format!("{rate}% {} in the last {PERIOD_DAYS} days, at or above your {level} level of {}%.", metric_words(metric), level_text(&levels, level)),
                page("phone-numbers"),
            );
        }
    }
    out
}

async fn warnings_of(db: &Db, where_: &Where) -> Result<JsonObject, Error> {
    let found = by_key(db, where_, WARNINGS, ACCOUNT_KEY, false).await?;
    Ok(match found {
        Some(found) => spread(&default_warnings(), Some(&found.data)),
        None => default_warnings(),
    })
}

struct ClientRow {
    id: String,
    name: String,
    active_numbers: i64,
    bought_numbers: i64,
    a2p: &'static str,
    lookups: bool,
    recording: Option<&'static str>,
    rebilling: Option<Value>,
    texts: Option<Texts>,
    ended: i64,
    answered: i64,
    ports: i64,
    issues: Vec<Value>,
}

impl ClientRow {
    fn to_json(&self) -> Value {
        json!({
            "subAccount": { "id": self.id, "name": self.name },
            "activeNumbers": self.active_numbers,
            "a2p": self.a2p,
            "lookups": self.lookups,
            "recording": self.recording,
            "rebilling": self.rebilling.clone().unwrap_or(Value::Null),
            "texts": self.texts.as_ref().map_or(Value::Null, Texts::to_json),
            "calls": { "ended": self.ended, "answered": self.answered, "completionRate": opt_number(pct(self.answered, self.ended)) },
            "portsInProgress": self.ports,
            "issues": self.issues,
        })
    }
}

async fn client_rows(ctx: &Ctx) -> Result<Vec<ClientRow>, Error> {
    let db = db_of(ctx)?;
    let names = sub_accounts_read(ctx).await?;
    let ids: Vec<String> = names.iter().map(|(id, _)| id.clone()).collect();
    let now = platform()?.now();
    let since = iso_ms(now - PERIOD_DAYS * DAY_MS);
    let facts = phone_facts(db, &ctx.tenant.account_id, &ids, &since).await?;
    let texts = text_figures(ctx, &ids).await?;
    let warnings = warnings_of(db, &account_where(ctx)).await?;
    let mut out = Vec::new();
    for (id, name) in &names {
        let f = facts.get(id).cloned().unwrap_or_default();
        let a2p = a2p_of(&f.brands, &f.campaigns);
        let t = texts.as_ref().and_then(|t| t.get(id)).cloned();
        let issues = issues_of(id, &f, a2p, t.as_ref(), &warnings);
        out.push(ClientRow {
            id: id.clone(),
            name: name.clone(),
            active_numbers: f.active_numbers,
            bought_numbers: f.bought_numbers,
            a2p,
            lookups: !f.lookups_off,
            recording: if f.active_numbers == 0 {
                None
            } else if f.recording == 0 {
                Some("none")
            } else if f.recording == f.active_numbers {
                Some("all")
            } else {
                Some("some")
            },
            rebilling: None,
            texts: t,
            ended: f.ended,
            answered: f.answered,
            ports: f.ports,
            issues,
        });
    }
    out.sort_by(|a, b| locale_compare(&a.name, &b.name).then_with(|| if js_cmp(&a.id, &b.id) == std::cmp::Ordering::Less { std::cmp::Ordering::Less } else { std::cmp::Ordering::Greater }));
    Ok(out)
}

fn filtered(rows: Vec<ClientRow>, f: &Value) -> Vec<ClientRow> {
    let q = f.get("q").and_then(Value::as_str).map(to_lower).unwrap_or_default();
    let a2p = f.get("a2p").and_then(Value::as_str);
    let lookups = f.get("lookups").and_then(Value::as_bool);
    let recording = f.get("recording").and_then(Value::as_str);
    let issues = f.get("issues").and_then(Value::as_bool);
    rows.into_iter()
        .filter(|r| {
            (q.is_empty() || to_lower(&r.name).contains(&q))
                && a2p.is_none_or(|a| r.a2p == a)
                && lookups.is_none_or(|l| r.lookups == l)
                && recording.is_none_or(|rec| r.recording.unwrap_or("none") == rec)
                && issues.is_none_or(|i| !r.issues.is_empty() == i)
        })
        .collect()
}

async fn with_rebilling(ctx: &Ctx, mut rows: Vec<ClientRow>) -> Result<Vec<ClientRow>, Error> {
    if rows.is_empty() {
        return Ok(rows);
    }
    let wanted: Vec<String> = rows.iter().map(|r| r.id.clone()).collect();
    let mut found: BTreeMap<String, JsonObject> = BTreeMap::new();
    for item in ["texts", "calls", "numbers"] {
        let mut cursor: Option<String> = None;
        loop {
            let mut input = JsonObject::new();
            input.insert("item".into(), json!(item));
            input.insert("limit".into(), json!(200));
            if let Some(cursor) = &cursor {
                input.insert("cursor".into(), json!(cursor));
            }
            let key = format!("{item}:{}", cursor.clone().unwrap_or_else(|| "0".to_owned()));
            let page = match call_tool(ctx, REBILLING_LIST, Value::Object(input), Some(key)).await? {
                CallResult::Ok { data, .. } => data,
                CallResult::Err(_) => return Ok(rows),
            };
            for r in page.get("rows").and_then(Value::as_array).into_iter().flatten() {
                let sub = r.get("subAccountId").and_then(Value::as_str).unwrap_or("");
                if !wanted.iter().any(|w| w == sub) {
                    continue;
                }
                let entry = found.entry(sub.to_owned()).or_insert_with(|| object(json!({ "texts": false, "calls": false, "numbers": false })));
                entry.insert(item.into(), r.get("rebilled").cloned().unwrap_or(Value::Null));
            }
            cursor = page.get("cursor").and_then(Value::as_str).map(str::to_owned);
            if cursor.is_none() {
                break;
            }
        }
    }
    for r in &mut rows {
        r.rebilling = Some(Value::Object(found.get(&r.id).cloned().unwrap_or_else(|| object(json!({ "texts": false, "calls": false, "numbers": false })))));
    }
    Ok(rows)
}

async fn plan_check(ctx: &Ctx, db: &Db, at: Option<i64>) -> Result<(), Error> {
    let now = ctx.now();
    schedule_event(
        db,
        &ScheduledEventInput { data: Some(JsonObject::new()), now: Some(now), tool: Some(WARNINGS_CHECK.to_owned()), ..ScheduledEventInput::new(warnings_key(&ctx.tenant.account_id), WARNINGS_EVENT, EventAt::Ms(at.unwrap_or(now + HOUR_MS))) },
    )
    .await
}

pub async fn after_warnings_undo(ctx: &Ctx, db: &Db, account_id: &str) -> Result<(), Error> {
    let where_ = Where::new(account_id.to_owned(), None);
    if let Some(found) = by_key(db, &where_, WARNINGS, ACCOUNT_KEY, false).await?
        && found.data.get("recipients").and_then(Value::as_array).is_some_and(|r| !r.is_empty())
    {
        plan_check(ctx, db, Some(ctx.now() + 60_000)).await?;
    }
    Ok(())
}

const MAX_SUBJECT: usize = 300;

fn fitted(text: &str, max: usize) -> String {
    if len16(text) <= max {
        return text.to_owned();
    }
    let mut kept = String::new();
    let mut kept_len = 0;
    for c in text.chars() {
        if kept_len + c.len_utf16() > max - 1 {
            break;
        }
        kept.push(c);
        kept_len += c.len_utf16();
    }
    format!("{}…", trim_end(&kept))
}

fn warning_text(name: &str, metric: &str, level: &str, texts: &Texts, levels: &Value) -> (String, String) {
    let rate = js_number(texts.rate(metric).unwrap_or(0.0));
    let what = if metric == "errorRate" { format!("{} of {} texts failed", texts.failed, texts.sent) } else { format!("{} numbers opted out across {} texts sent", texts.opt_outs, texts.sent) };
    let subject = fitted(&format!("{name}: {} reached your {level} level", metric_words(metric)), MAX_SUBJECT);
    let text = [
        format!("{what} in the last {PERIOD_DAYS} days: {rate}%. Your warning level is {}% and your restriction level {}%.", level_text(levels, "warning"), level_text(levels, "restriction")),
        String::new(),
        if metric == "errorRate" {
            "Check the numbers, the US texting registration and the lists it texts.".to_owned()
        } else {
            "Check who it texts, how they opted in and how often they hear from it.".to_owned()
        },
    ]
    .join("\n");
    (subject, text)
}

async fn defaults_when_made(db: &Db, account_id: &str, sub_account_id: &str) -> Result<Option<JsonObject>, Error> {
    let rows = db
        .query(
            "SELECT e.value -> 'data' AS data
       FROM phone.objects o
       CROSS JOIN LATERAL jsonb_array_elements(COALESCE(o.changes, '[]'::jsonb)) e
       JOIN sub_accounts c ON c.account_id = o.account_id AND c.id = $2
      WHERE o.account_id = $1 AND o.sub_account_id IS NULL AND o.kind = $3
        AND (e.value ->> 'at')::timestamptz <= c.created_at
      ORDER BY (e.value ->> 'at')::timestamptz DESC
      LIMIT 1",
            &[Param::from(account_id), Param::from(sub_account_id), Param::from(CLIENT_DEFAULTS)],
        )
        .await?;
    match rows.first().map(|r| r.value("data")) {
        Some(Value::Object(data)) => Ok(Some(spread(&platform_defaults(), Some(&data)))),
        Some(other) if madops_base::js::truthy(&other) => Ok(Some(platform_defaults())),
        _ => Ok(None),
    }
}

async fn overview(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let rows = client_rows(&ctx).await?;
    let sum = |f: &dyn Fn(&ClientRow) -> i64| rows.iter().map(f).sum::<i64>();
    let known = rows.iter().all(|r| r.texts.is_some());
    let sent = sum(&|r| r.texts.as_ref().map_or(0, |t| t.sent));
    let delivered = sum(&|r| r.texts.as_ref().map_or(0, |t| t.delivered));
    let not_sent = sum(&|r| r.texts.as_ref().map_or(0, |t| t.not_sent));
    let ended = sum(&|r| r.ended);
    let answered = sum(&|r| r.answered);
    let issues: Vec<Value> = rows
        .iter()
        .flat_map(|r| {
            r.issues.iter().map(move |i| {
                let mut i = object(i.clone());
                i.insert("subAccount".into(), json!({ "id": r.id, "name": r.name }));
                Value::Object(i)
            })
        })
        .collect();
    Ok(json!({
        "subAccounts": rows.len(),
        "activeNumbers": sum(&|r| r.active_numbers),
        "boughtNumbers": sum(&|r| r.bought_numbers),
        "texts": if known { json!({ "sent": sent, "delivered": delivered, "failed": sum(&|r| r.texts.as_ref().map_or(0, |t| t.failed)), "notSent": not_sent, "deliveryRate": opt_number(pct(delivered, sent + not_sent)) }) } else { Value::Null },
        "portsInProgress": sum(&|r| r.ports),
        "calls": { "ended": ended, "answered": answered, "completionRate": opt_number(pct(answered, ended)) },
        "issues": issues,
    }))
}

async fn client_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let matching = filtered(client_rows(&ctx).await?, &input);
    let cursor = input.get("cursor").and_then(Value::as_str);
    let offset: Option<i64> = match cursor {
        None => Some(0),
        Some(text) => parse_int(text),
    };
    let Some(offset) = offset.filter(|o| *o >= 0 && cursor.is_none_or(|c| o.to_string() == c)) else {
        return Err(invalid("cursor", "This cursor is not valid; ask for the first page again.").into());
    };
    let limit = input.get("limit").and_then(Value::as_f64).map_or(50, |l| l as i64);
    let count = matching.len() as i64;
    let page: Vec<ClientRow> = matching.into_iter().skip(offset as usize).take(limit.max(0) as usize).collect();
    let page = with_rebilling(&ctx, page).await?;
    Ok(json!({
        "rows": page.iter().map(ClientRow::to_json).collect::<Vec<_>>(),
        "count": count,
        "cursor": if offset + limit < count { json!((offset + limit).to_string()) } else { Value::Null },
    }))
}

fn parse_int(text: &str) -> Option<i64> {
    let trimmed = madops_base::shared::js::trim_start(text);
    let (sign, digits) = match trimmed.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, trimmed.strip_prefix('+').unwrap_or(trimmed)),
    };
    let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
    if end == 0 {
        return None;
    }
    digits[..end].parse::<i64>().ok().map(|n| sign * n)
}

async fn client_export(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let rows = with_rebilling(&ctx, filtered(client_rows(&ctx).await?, &input)).await?;
    let yes = |on: Option<bool>| match on {
        None => "",
        Some(true) => "on",
        Some(false) => "off",
    };
    let rebilled = |r: &ClientRow, k: &str| r.rebilling.as_ref().and_then(|b| b.get(k)).and_then(Value::as_bool);
    let or_blank = |v: Option<Value>| v.unwrap_or_else(|| json!(""));
    let mut table: Vec<Vec<Value>> = vec![
        [
            "Sub-account".to_owned(),
            "Active numbers".to_owned(),
            "A2P".to_owned(),
            "Number lookups".to_owned(),
            "Call recording".to_owned(),
            "Texts rebilled".to_owned(),
            "Calls rebilled".to_owned(),
            "Numbers rebilled".to_owned(),
            format!("Texts sent ({PERIOD_DAYS} days)"),
            format!("Texts not sent ({PERIOD_DAYS} days)"),
            "Delivered %".to_owned(),
            "Error rate %".to_owned(),
            "Opt-outs".to_owned(),
            "Opt-out rate %".to_owned(),
            "Calls".to_owned(),
            "Answered %".to_owned(),
            "Number moves in progress".to_owned(),
            "To fix".to_owned(),
        ]
        .into_iter()
        .map(Value::String)
        .collect(),
    ];
    for r in &rows {
        table.push(vec![
            json!(r.name),
            json!(r.active_numbers),
            json!(r.a2p),
            json!(yes(Some(r.lookups))),
            json!(r.recording.unwrap_or("")),
            json!(yes(rebilled(r, "texts"))),
            json!(yes(rebilled(r, "calls"))),
            json!(yes(rebilled(r, "numbers"))),
            or_blank(r.texts.as_ref().map(|t| json!(t.sent))),
            or_blank(r.texts.as_ref().map(|t| json!(t.not_sent))),
            or_blank(r.texts.as_ref().and_then(|t| t.delivery_rate).map(js_number_value)),
            or_blank(r.texts.as_ref().and_then(|t| t.error_rate).map(js_number_value)),
            or_blank(r.texts.as_ref().map(|t| json!(t.opt_outs))),
            or_blank(r.texts.as_ref().and_then(|t| t.opt_out_rate).map(js_number_value)),
            json!(r.ended),
            or_blank(pct(r.answered, r.ended).map(js_number_value)),
            json!(r.ports),
            Value::Array(r.issues.iter().map(|i| i.get("detail").cloned().unwrap_or(Value::Null)).collect()),
        ]);
    }
    let csv = to_csv(&table);
    let after = object(json!({ "count": rows.len(), "ids": rows.iter().map(|r| r.id.clone()).collect::<Vec<_>>() }));
    ctx.activity.change(ChangeLine::new(EXPORT_KIND, new_id(), None, Some(after), None, 1));
    let day: String = iso_ms(ctx.now()).chars().take(10).collect();
    Ok(json!({ "fileName": format!("phone-sub-accounts-{day}.csv"), "csv": csv, "count": rows.len() }))
}

async fn nested(ctx: &Ctx, tool: &str, input: Value, sub_account_id: &str, key: String) -> Result<Value, Error> {
    let options = NestedCallOptions { sub_account_id: Some(sub_account_id.to_owned()), key: Some(key), ..NestedCallOptions::default() };
    match ctx.tools().call_with(tool, input, options).await? {
        CallResult::Ok { data, .. } => Ok(data),
        CallResult::Err(error) => Err(error.into()),
    }
}

async fn client_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let lookups_in = input.get("lookups").and_then(Value::as_bool);
    let recording_in = input.get("recording").and_then(Value::as_bool);
    if lookups_in.is_none() && recording_in.is_none() {
        return Err(invalid("lookups", "Say what to switch: lookups, recording or both.").into());
    }
    let client_id = input.get("clientId").and_then(Value::as_str).unwrap_or("").to_owned();
    if !sub_accounts_read(&ctx).await?.iter().any(|(id, _)| *id == client_id) {
        return Err(ToolError::new(ErrorCode::NotFound, "No such Sub-account in your reach.").into());
    }
    let read = nested(&ctx, "phone-settings.get", json!({}), &client_id, "settings".into()).await?;
    let mut lookups = read.get("automaticLookups").cloned().unwrap_or(Value::Null);
    let mut changed = false;
    if let Some(wanted) = lookups_in
        && Some(wanted) != lookups.as_bool()
    {
        let done = nested(&ctx, SETTINGS_UPDATE, json!({ "automaticLookups": wanted }), &client_id, "lookups".into()).await?;
        lookups = done.get("automaticLookups").cloned().unwrap_or(Value::Null);
        changed = true;
    }
    let mut recording_changed = 0;
    if let Some(record) = recording_in {
        let listed = nested(&ctx, "phone-numbers.list", json!({}), &client_id, "numbers".into()).await?;
        for n in listed.get("numbers").and_then(Value::as_array).into_iter().flatten() {
            let id = n.get("id").and_then(Value::as_str).unwrap_or("");
            if n.get("status").and_then(Value::as_str) != Some("active") || n.get("recording").and_then(|r| r.get("record")).and_then(Value::as_bool) == Some(record) {
                continue;
            }
            nested(&ctx, NUMBER_UPDATE, json!({ "id": id, "recording": { "record": record } }), &client_id, format!("recording:{id}")).await?;
            recording_changed += 1;
        }
    }
    let out = json!({ "clientId": client_id, "lookups": lookups, "recordingChanged": recording_changed });
    if !changed && recording_changed == 0 {
        return kept(&ctx, out);
    }
    Ok(out)
}

async fn defaults_get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let found = by_key(db_of(&ctx)?, &account_where(&ctx), CLIENT_DEFAULTS, ACCOUNT_KEY, false).await?;
    Ok(Value::Object(spread(&platform_defaults(), found.as_ref().map(|f| &f.data))))
}

async fn defaults_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let where_ = account_where(&ctx);
    let found = by_key(db, &where_, CLIENT_DEFAULTS, ACCOUNT_KEY, true).await?;
    let current = spread(&platform_defaults(), found.as_ref().map(|f| &f.data));
    let mut next = current.clone();
    if let Some(lookups) = input.get("automaticLookups") {
        next.insert("automaticLookups".into(), lookups.clone());
    }
    let unchanged = match &found {
        Some(found) => same(&Value::Object(next.clone()), &Value::Object(found.data.clone())),
        None => same(&Value::Object(next.clone()), &Value::Object(platform_defaults())),
    };
    if unchanged {
        return kept(&ctx, Value::Object(next));
    }
    match &found {
        Some(found) => {
            save(&ctx, db, found, &next, Default::default()).await?;
        }
        None => {
            insert(&ctx, db, &where_, CLIENT_DEFAULTS, &next, InsertOptions { key: Some(ACCOUNT_KEY.into()), ..InsertOptions::default() }).await?;
        }
    }
    Ok(Value::Object(next))
}

async fn defaults_apply(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let Some(sub_account_id) = ctx.tenant.sub_account_id.clone() else { return kept(&ctx, json!({ "applied": false })) };
    let Some(chosen) = defaults_when_made(db, &ctx.tenant.account_id, &sub_account_id).await? else { return kept(&ctx, json!({ "applied": false })) };
    let chosen_lookups = chosen.get("automaticLookups").cloned().unwrap_or(Value::Null);
    let where_ = Where::new(ctx.tenant.account_id.clone(), Some(sub_account_id));
    let found = by_key(db, &where_, "settings", "settings", true).await?;
    if let Some(found) = found {
        if spread(&default_settings(), Some(&found.data)).get("automaticLookups").cloned().unwrap_or(Value::Null) == chosen_lookups {
            return kept(&ctx, json!({ "applied": false }));
        }
        let mut data = found.data.clone();
        data.insert("automaticLookups".into(), chosen_lookups);
        save(&ctx, db, &found, &data, Default::default()).await?;
        return Ok(json!({ "applied": true }));
    }
    let mut next = default_settings();
    next.insert("automaticLookups".into(), chosen_lookups);
    if same(&Value::Object(next.clone()), &Value::Object(default_settings())) {
        return kept(&ctx, json!({ "applied": false }));
    }
    insert(&ctx, db, &where_, "settings", &next, InsertOptions { key: Some("settings".into()), ..InsertOptions::default() }).await?;
    Ok(json!({ "applied": true }))
}

async fn warnings_get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    Ok(Value::Object(warnings_of(db_of(&ctx)?, &account_where(&ctx)).await?))
}

async fn warnings_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let where_ = account_where(&ctx);
    let found = by_key(db, &where_, WARNINGS, ACCOUNT_KEY, true).await?;
    let current = spread(&default_warnings(), found.as_ref().map(|f| &f.data));
    let mut next = current.clone();
    for metric in METRICS {
        let Some(levels) = input.get(metric) else { continue };
        let at = |k: &str| levels.get(k).and_then(Value::as_f64).unwrap_or(f64::NAN);
        if at("warning") <= 0.0 {
            return Err(invalid(&format!("{metric}.warning"), "The warning level is a percent above 0.").into());
        }
        if at("warning") >= at("restriction") {
            return Err(invalid(&format!("{metric}.restriction"), "The restriction level is above the warning level.").into());
        }
        next.insert(metric.into(), levels.clone());
    }
    if let Some(given) = input.get("recipients").and_then(Value::as_array) {
        let mut recipients: Vec<String> = Vec::new();
        for (i, address) in given.iter().enumerate() {
            let address = address.as_str().unwrap_or("");
            let Ok(parsed) = z::email().parse(&json!(address)) else {
                return Err(invalid(&format!("recipients.{i}"), format!("{address} is not an email address.")).into());
            };
            let lower = to_lower(parsed.as_str().unwrap_or(address));
            if !recipients.contains(&lower) {
                recipients.push(lower);
            }
        }
        if recipients.len() > MAX_RECIPIENTS {
            return Err(invalid("recipients", format!("At most {MAX_RECIPIENTS} addresses are emailed; remove {}.", recipients.len() - MAX_RECIPIENTS)).into());
        }
        next.insert("recipients".into(), json!(recipients));
    }
    let me = acting_user(&ctx.tenant);
    let has_recipients = next.get("recipients").and_then(Value::as_array).is_some_and(|r| !r.is_empty());
    if has_recipients {
        match &me {
            Some(me) => {
                next.insert("requesterId".into(), json!(me));
            }
            None => {
                let chooser_gone = match current.get("requesterId").and_then(Value::as_str) {
                    None => true,
                    Some(requester) => db.query("SELECT 1 FROM users WHERE account_id = $1 AND id = $2 AND deactivated_at IS NULL", &[Param::from(where_.account_id.as_str()), Param::from(requester)]).await?.is_empty(),
                };
                if chooser_gone || !same(next.get("recipients").unwrap_or(&Value::Null), current.get("recipients").unwrap_or(&Value::Null)) {
                    return Err(invalid("recipients", "A person chooses who is emailed: the emails cover the Sub-accounts they may view phone in.").into());
                }
            }
        }
    }
    let unchanged = match &found {
        Some(found) => same(&Value::Object(next.clone()), &Value::Object(found.data.clone())),
        None => same(&Value::Object(next.clone()), &Value::Object(default_warnings())),
    };
    if unchanged {
        return kept(&ctx, Value::Object(next));
    }
    match &found {
        Some(found) => {
            save(&ctx, db, found, &next, Default::default()).await?;
        }
        None => {
            insert(&ctx, db, &where_, WARNINGS, &next, InsertOptions { key: Some(ACCOUNT_KEY.into()), ..InsertOptions::default() }).await?;
        }
    }
    if has_recipients {
        plan_check(&ctx, db, Some(ctx.now() + 60_000)).await?;
    }
    Ok(Value::Object(next))
}

async fn warnings_check(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let none = json!({ "checked": 0, "emailed": 0 });
    let first = db_of(&ctx)?;
    let event_id = input.get("eventId").and_then(Value::as_str).unwrap_or("").to_owned();
    if ctx.tenant.sub_account_id.is_some() || !take_due(first, &event_id).await? {
        return kept(&ctx, none);
    }
    let where_ = account_where(&ctx);
    let Some(found) = by_key(first, &where_, WARNINGS, ACCOUNT_KEY, false).await? else { return kept(&ctx, none) };
    let settings = spread(&default_warnings(), Some(&found.data));
    let recipients: Vec<String> = settings.get("recipients").and_then(Value::as_array).map(|r| r.iter().filter_map(|a| a.as_str().map(str::to_owned)).collect()).unwrap_or_default();
    if recipients.is_empty() {
        return kept(&ctx, none);
    }
    plan_check(&ctx, first, None).await?;
    let Some(requester_id) = settings.get("requesterId").and_then(Value::as_str).map(str::to_owned) else { return kept(&ctx, none) };
    let database = platform()?.database.clone();
    let account_id = ctx.tenant.account_id.clone();
    let mut principal = DUE_EVENTS.clone();
    principal.on_behalf_of = Some(requester_id.clone());
    let tenant = TenantContext::new(account_id.clone(), None, principal, 1);
    let seen: Result<Vec<(String, String)>, Error> = outside(&ctx, Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::Reads) }), move |_| async move {
        database
            .with_tenant(&tenant, &TxOptions::default(), move |tx| async move {
                let reached = tx.query("SELECT id::text, name FROM sub_accounts WHERE account_id = $1 AND deleted_at IS NULL ORDER BY id", &[Param::from(account_id.as_str())]).await?;
                let mut out = Vec::new();
                for s in reached {
                    let id = s.string("id");
                    let access = user_access(&tx, &Place::new(id.clone(), account_id.clone()), &requester_id).await?;
                    if access.is_some_and(|a| a.may(MODULE, RoleAction::View)) {
                        out.push((id, s.string("name")));
                    }
                }
                Ok(out)
            })
            .await
    })
    .await;
    let seen = match seen {
        Ok(seen) => seen,
        Err(error) if is_tenant_access_error(&error) => return kept(&ctx, none),
        Err(error) => return Err(error),
    };
    let db = db_of(&ctx)?;
    let ids: Vec<String> = seen.iter().map(|(id, _)| id.clone()).collect();
    let Some(texts) = text_figures(&ctx, &ids).await? else { return kept(&ctx, none) };
    let stored = by_key(db, &where_, WARNING_STATE, ACCOUNT_KEY, true).await?;
    let mut levels: JsonObject = stored.as_ref().and_then(|s| s.data.get("levels")).and_then(Value::as_object).cloned().unwrap_or_default();
    let mut owed: JsonObject = stored.as_ref().and_then(|s| s.data.get("owed")).and_then(Value::as_object).cloned().unwrap_or_default();
    let mut emailed = 0;
    let mut changed = false;
    for (id, name) in &seen {
        let Some(t) = texts.get(id) else { continue };
        let was: JsonObject = levels.get(id).and_then(Value::as_object).cloned().unwrap_or_default();
        let mut now = was.clone();
        for metric in METRICS {
            let metric_levels = settings.get(metric).cloned().unwrap_or(Value::Null);
            let level = level_of(t.rate(metric), &metric_levels);
            let before = was.get(metric).and_then(Value::as_str).unwrap_or("none").to_owned();
            let owed_key = format!("{id}:{metric}");
            let (subject, text) = warning_text(name, metric, level, t, &metric_levels);
            let send = |to: Vec<String>| {
                let ctx = &ctx;
                let subject = subject.clone();
                let text = text.clone();
                let event_id = event_id.clone();
                let id = id.clone();
                async move {
                    let mut failed: Vec<String> = Vec::new();
                    let mut went = 0;
                    for address in to {
                        let key = format!("{id}:{metric}:{level}:{event_id}:{address}");
                        let sent = call_tool(ctx, ACCOUNT_SEND, json!({ "to": { "email": address }, "subject": subject, "text": text, "purpose": "informational:warning", "action": { "label": "Open Phone integration", "page": "/agency/settings/phone-integration" } }), Some(key)).await?;
                        match sent {
                            CallResult::Err(_) => failed.push(address),
                            CallResult::Ok { data, .. } => {
                                if data.get("outcome").and_then(Value::as_str) == Some("sent") {
                                    went += 1;
                                }
                            }
                        }
                    }
                    Ok::<(Vec<String>, i64), Error>((failed, went))
                }
            };
            if let Some(left) = owed.get(&owed_key).cloned() {
                let left_level = left.get("level").and_then(Value::as_str).unwrap_or("");
                let left_to: Vec<String> = left.get("to").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default();
                let still: Vec<String> = if level == left_level && level == before { left_to.iter().filter(|a| recipients.contains(a)).cloned().collect() } else { Vec::new() };
                let failed = if still.is_empty() {
                    Vec::new()
                } else {
                    let (failed, went) = send(still).await?;
                    emailed += went;
                    failed
                };
                if failed.is_empty() {
                    owed.shift_remove(&owed_key);
                } else {
                    owed.insert(owed_key.clone(), json!({ "level": level, "to": failed }));
                }
                if !same(&json!(failed), &json!(left_to)) {
                    changed = true;
                }
            }
            if level == before {
                continue;
            }
            now.insert(metric.into(), json!(level));
            changed = true;
            if rank(level) <= rank(&before) {
                continue;
            }
            let (failed, went) = send(recipients.clone()).await?;
            emailed += went;
            if !failed.is_empty() {
                owed.insert(owed_key, json!({ "level": level, "to": failed }));
            }
        }
        levels.insert(id.clone(), Value::Object(now));
    }
    if changed {
        let mut data = JsonObject::new();
        data.insert("levels".into(), Value::Object(levels));
        if !owed.is_empty() {
            data.insert("owed".into(), Value::Object(owed));
        }
        match &stored {
            Some(stored) => {
                db.query("UPDATE phone.objects SET data = $3 WHERE account_id = $1 AND id = $2", &[Param::from(stored.account_id.as_str()), Param::from(stored.id.as_str()), Param::from(madops_base::json::stringify(&Value::Object(data)))]).await?;
            }
            None => {
                insert(&ctx, db, &where_, WARNING_STATE, &data, InsertOptions { key: Some(ACCOUNT_KEY.into()), no_log: true, ..InsertOptions::default() }).await?;
            }
        }
    }
    let out = json!({ "checked": seen.len(), "emailed": emailed });
    if changed {
        event(&ctx, "phone.warnings.checked", out.clone(), None);
    }
    if ctx.activity.recorded() { Ok(out) } else { kept(&ctx, out) }
}

pub async fn export_logged_as(ctx: &Ctx, snapshot: Value) -> Result<Value, Error> {
    let Some(ids) = snapshot.get("ids").and_then(Value::as_array) else { return Ok(snapshot) };
    let asked: Vec<String> = ids.iter().filter_map(|id| id.as_str().map(str::to_owned)).collect();
    let rows = db_of(ctx)?.query("SELECT id::text FROM sub_accounts WHERE id = ANY ($1::uuid[])", &[Param::array(&asked)]).await?;
    let reached: Vec<String> = rows.iter().map(|r| r.string("id")).collect();
    let only = ctx.visibility.sub_accounts.as_ref();
    let shown: Vec<String> = asked.into_iter().filter(|id| reached.contains(id) && only.is_none_or(|only| only.contains(id))).collect();
    let mut out = match snapshot {
        Value::Object(map) => map,
        _ => JsonObject::new(),
    };
    out.insert("count".into(), json!(shown.len()));
    out.insert("ids".into(), json!(shown));
    Ok(Value::Object(out))
}

pub fn tools() -> Vec<Tool> {
    let texts_out = z::object([
        ("sent", z::number().int().nonnegative()),
        ("delivered", z::number().int().nonnegative()),
        ("failed", z::number().int().nonnegative()),
        ("notSent", z::number().int().nonnegative()),
        ("deliveryRate", z::number().nullable()),
    ]);
    vec![
        phone_tool(Tool {
            name: "phone.overview.get",
            title: "Read the Sub-accounts' phone overview",
            description: "From the Account: across the Sub-accounts you reach and may view phone in, the active numbers (boughtNumbers: those bought or ported in here, not on a Sub-account's own carrier account), the texts of the last 30 days (sent: those that reached the carrier; notSent: those stopped before they left, shown as Not sent) and how many were delivered (deliveryRate: of both together), the numbers being brought in from other carriers, and how many calls were answered; then each Sub-account with something to fix (an A2P registration rejected or missing for its US numbers, a toll-free verification, emergency address or number move the carrier rejected, texts failing or people opting out at or above your warning levels), each with the page where it is fixed.",
            input: z::object([]),
            output: z::object([
                ("subAccounts", z::number().int().nonnegative()),
                ("activeNumbers", z::number().int().nonnegative()),
                ("boughtNumbers", z::number().int().nonnegative()),
                ("texts", texts_out.nullable()),
                ("portsInProgress", z::number().int().nonnegative()),
                ("calls", calls_schema()),
                ("issues", z::array(issue().extend([("subAccount", z::object([("id", schemas::id()), ("name", z::string())]))]))),
            ]),
            scope: ToolScope::Account,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: PHONE_VIEW,
            includes: vec![TEXTING_STATS, OPT_OUT_STATS],
            examples: vec![json!({})],
            handler: handler(overview),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "phone.clients.list",
            title: "List the Sub-accounts' phone setup",
            description: "From the Account: one row per Sub-account you reach and may view phone in, in name order: its active numbers, its A2P registration, whether number lookups and call recording are on, whether its texts, calls and numbers are rebilled (null unless you may view Rebilling), its texts in the last 30 days (sent, delivered, failed, opt-outs, and the error and opt-out rates once it sent 50), its calls, number moves in progress and anything to fix. Search by name (q) and filter by A2P status, lookups, recording or whether it has something to fix. At most 200 a page.",
            input: madops_base::kit::list_query::with_query(z::object(filters()).extend([("cursor", z::string().optional()), ("limit", z::coerce_number().int().min(1).max(200).optional())]), "q"),
            output: z::object([("rows", z::array(client_row())), ("count", z::number().int().nonnegative()), ("cursor", z::string().nullable())]),
            scope: ToolScope::Account,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: PHONE_VIEW,
            includes: vec![TEXTING_STATS, OPT_OUT_STATS],
            examples: vec![json!({}), json!({ "q": "dental" }), json!({ "a2p": "rejected" }), json!({ "issues": true })],
            handler: madops_base::kit::list_query::query_as("q", handler(client_list)),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "phone.clients.export",
            title: "Export the Sub-accounts' phone setup",
            description: "From the Account: phone.clients.list's rows as a CSV, every Sub-account its filters match (not one page): name, active numbers, A2P status, lookups, recording, rebilling, texts, delivery, error and opt-out rates, calls answered, number moves and what to fix. It is a bulk export, so an internal agent waits for a person's approval.",
            input: z::object(filters()),
            output: z::object([("fileName", z::string()), ("csv", z::string()), ("count", z::number().int().nonnegative())]),
            scope: ToolScope::Account,
            tables: vec!["activity_log"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("An export is a disclosure; it cannot be taken back."),
            sensitive: Some(Sensitivity::always(SensitiveKind::BulkExport)),
            permission: Permission { module: "phone", action: RoleAction::Export },
            includes: vec![TEXTING_STATS, OPT_OUT_STATS],
            examples: vec![json!({}), json!({ "issues": true })],
            handler: handler(client_export),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "phone.clients.update",
            title: "Switch a Sub-account's lookups or recording",
            description: "From the Account: switches number lookups before a first text (lookups) for one Sub-account (clientId, as phone.clients.list names it), as phone-settings.update there, and call recording (recording) on or off for every active number it has, as phone-numbers.update there, each checked by your Role in that Sub-account. One undo puts back all it changed.",
            input: z::object([("clientId", schemas::id()), ("lookups", z::boolean().optional()), ("recording", z::boolean().optional())]),
            output: z::object([("clientId", schemas::id()), ("lookups", z::boolean()), ("recordingChanged", z::number().int().nonnegative())]),
            scope: ToolScope::Account,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Reversible,
            permission: SETTINGS,
            calls: Some(Calls::Only(vec![SETTINGS_UPDATE, NUMBER_UPDATE])),
            copy: not_copied(),
            examples: vec![json!({ "clientId": EXAMPLE_ID, "lookups": false }), json!({ "clientId": EXAMPLE_ID, "recording": true })],
            handler: handler(client_update),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "phone.client-defaults.get",
            title: "Read the phone settings new Sub-accounts start with",
            description: "The phone settings each new Sub-account of the Account starts with: number lookups before a first text (automaticLookups). Until the Account sets them, new Sub-accounts start with the platform's (lookups on).",
            input: z::object([]),
            output: client_defaults(),
            scope: ToolScope::Account,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: PHONE_VIEW,
            examples: vec![json!({})],
            handler: handler(defaults_get),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "phone.client-defaults.update",
            title: "Change the phone settings new Sub-accounts start with",
            description: "Sets the phone settings each Sub-account made from now on starts with (created, from a Snapshot, or by a Client plan sign-up): number lookups before a first text (automaticLookups). Sub-accounts made before are left as they are; switch theirs with phone.clients.update.",
            input: client_defaults().partial(),
            output: client_defaults(),
            scope: ToolScope::Account,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Reversible,
            permission: SETTINGS,
            copy: not_copied(),
            examples: vec![json!({ "automaticLookups": false })],
            handler: handler(defaults_update),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "phone.client-defaults.apply",
            title: "Give a new Sub-account its phone settings",
            description: "For the platform's event relay only, once a Sub-account is made: gives it the phone settings the Account chose for new Sub-accounts (phone.client-defaults.update) as they stood when it was made, however late this runs; a change made after it was made leaves it alone. Once per Sub-account.",
            input: event_job_input(),
            output: z::object([("applied", z::boolean())]),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Reversible,
            principals: vec![PrincipalKind::System],
            permission: SETTINGS,
            on_events: vec![CLIENT_CREATED],
            when_paused: Some(WhenPaused::Hold),
            copy: not_copied(),
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": CLIENT_CREATED, "recordKind": "client", "recordId": EXAMPLE_ID })],
            handler: handler(defaults_apply),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "phone.warnings.get",
            title: "Read the phone warning emails",
            description: "The Account's warning emails about its Sub-accounts' texts: the error rate (texts failing) and opt-out rate (numbers withdrawing per 100 texts) at which a Sub-account reaches the warning and the restriction level, over the last 30 days once it sent 50 texts, and the addresses emailed (at most 5) each time one crosses a level.",
            input: z::object([]),
            output: warning_settings(),
            scope: ToolScope::Account,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: PHONE_VIEW,
            examples: vec![json!({})],
            handler: handler(warnings_get),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "phone.warnings.update",
            title: "Change the phone warning emails",
            description: "Sets the error rate and opt-out rate (percent, the warning level below the restriction level) at which the Account is emailed about a Sub-account's texts, and the addresses emailed (at most 5; none sends nothing). Whoever saves them last decides what the emails cover, so once you save they cover the Sub-accounts you may view phone in, checked every hour: one email when a Sub-account crosses a level, none while it stays there, and another if it drops below and crosses again. Nothing is blocked: they only warn.",
            input: z::object([("errorRate", levels_schema().optional()), ("optOutRate", levels_schema().optional()), ("recipients", z::array(z::string().trim()).max(MAX_RECIPIENTS * 4).optional())]),
            output: warning_settings(),
            scope: ToolScope::Account,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Reversible,
            permission: SETTINGS,
            copy: not_copied(),
            examples: vec![json!({ "errorRate": { "warning": 5, "restriction": 10 } }), json!({ "recipients": ["owner@example.com"] }), json!({ "recipients": [] })],
            handler: handler(warnings_update),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: WARNINGS_CHECK,
            title: "Check the phone warning levels",
            description: "For the platform's timers only, every hour while the Account keeps warning emails: works out each Sub-account's error rate and opt-out rate over the last 30 days, among those whoever chose the recipients may view phone in, and emails each address once when a Sub-account crosses a level upwards. One that stays above sends nothing more; one that drops below is emailed again only when it crosses again.",
            input: due_event(),
            output: z::object([("checked", z::number().int().nonnegative()), ("emailed", z::number().int().nonnegative())]),
            scope: ToolScope::Account,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("An email that went cannot be called back."),
            principals: vec![PrincipalKind::System],
            permission: PHONE_VIEW,
            includes: vec![ACCOUNT_SEND],
            platform_calls: vec![TEXTING_STATS, OPT_OUT_STATS],
            copy: not_copied(),
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": WARNINGS_EVENT, "recordKind": null, "recordId": null, "data": {}, "activityId": null, "occurredAt": "2026-11-20T09:00:00.000Z" })],
            handler: handler(warnings_check),
            ..Tool::default()
        }),
    ]
}
