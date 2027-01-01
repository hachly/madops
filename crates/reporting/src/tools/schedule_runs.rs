// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use madops_base::Platform;
use madops_base::context::{BusinessEventInput, CallResult, Ctx, NestedCallOptions, OutsideAgain, OutsideOptions, Place as LinePlace, kept};
use madops_base::db::{Db, Param, TxOptions};
use madops_base::error::{Error, ErrorCode};
use madops_base::indexmap::{IndexMap, IndexSet};
use madops_base::js::{date_parse, encode_uri_component};
use madops_base::json::iso_ms;
use madops_base::kit::{LinkOutcome, LinkView, RecipientLink, account_now, bearer_text, read_claims, sign_claims};
use madops_base::record::{EXAMPLE_ID, ID, Place, UserAccess, db_of, invalid, json_object, not_found, one, record_tool, rows, text, user_access};
use madops_base::runtime::CallOptions;
use madops_base::seams::engine::{DUE_EVENTS, due_event, take_due};
use madops_base::shared::html::escape_html;
use madops_base::shared::js::{to_lower, trim};
use madops_base::shared::links::{LinkPlace, link_origin};
use madops_base::shared::words::{language_of, words};
use madops_base::tenant::{Principal, PrincipalKind, TenantContext, account_unsubscribe};
use madops_base::tenant::LimitedTo;
use madops_base::tool::{ActionClass, Permission, RoleAction, Surface, Tool, ToolScope, UndoRule};
use madops_base::visibility::RecordVisibility;
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};
use tokio::sync::OnceCell;

use crate::across::admin_emails;
use crate::common::{Access, MODULE, MayDo, Reader, language_at, schedule_subject, seen_as, sub_account_name};
use crate::deps::{Deps, Links, using};
use crate::files::{Part, mail_card, mail_lines, pdf_of, theme_of, used};
use crate::runs::{ROLLUP_RUN_TOOL, RUN_EVENT, RUN_TOOL, keep_run};
use crate::schemas::instant;
use crate::store::{REPORT, SCHEDULE, State, Stored, load, update};
use crate::tools::reports::{accessible_report, file_name, next_run, report_figures, rollup_figures};
use crate::words::said;
use madops_base::json::strings_of as strings_at;

pub const UNSUBSCRIBE_TOOL: &str = "reports.schedules.unsubscribe";
pub const ROLLUP_UNSUBSCRIBE_TOOL: &str = "reports.schedules.rollup.unsubscribe";
pub const UNSUBSCRIBE_PATH: &str = "/reports/unsubscribe";
const SEND: &str = "email.send";
const ACCOUNT_SEND: &str = "account-emails.send";
const RUNS_TABLE: &str = "report_schedule_runs";
const PURPOSE: &str = "informational:report";

struct Claims {
    account_id: String,
    sub_account_id: Option<String>,
    schedule_id: String,
    address: String,
}

fn claims_of(key: &[u8], token: &str) -> Option<Claims> {
    let c = read_claims(key, token)?;
    let c = c.as_object()?;
    let text_at = |k: &str| c.get(k).and_then(Value::as_str).map(str::to_owned);
    let sub_account_id = match c.get("subAccountId") {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Null) => None,
        _ => return None,
    };
    Some(Claims { account_id: text_at("accountId")?, sub_account_id, schedule_id: text_at("scheduleId")?, address: text_at("address")? })
}

async fn unsubscribe_link(links: Option<&Links>, claims: &Claims) -> Option<String> {
    let links = links?;
    let host = links.host();
    let place = LinkPlace { account_id: claims.account_id.clone(), sub_account_id: claims.sub_account_id.clone(), brand_id: None };
    let origin = link_origin(host.as_deref(), &place, &links.origin).await;
    let signed = sign_claims(
        &links.key,
        &json!({ "accountId": claims.account_id, "subAccountId": claims.sub_account_id, "scheduleId": claims.schedule_id, "address": claims.address }),
    );
    Some(format!("{origin}{UNSUBSCRIBE_PATH}?token={}", encode_uri_component(&signed)))
}

fn clean(address: &str) -> String {
    to_lower(trim(address))
}

async fn addresses_of(ctx: &Ctx, place: &Place, recipients: &Value) -> Result<Vec<String>, Error> {
    let db = db_of(ctx)?;
    let mut out: Vec<String> = Vec::new();
    for user_id in strings_at(recipients, "userIds") {
        let user = one(db, "SELECT email FROM users WHERE account_id = $1 AND id = $2 AND deactivated_at IS NULL", &[text(&place.account_id), text(&user_id)]).await?;
        if let Some(user) = user {
            if user_access(db, place, &user_id).await?.is_some() {
                out.push(user.string("email"));
            }
        }
    }
    out.extend(strings_at(recipients, "emails"));
    if recipients.get("admins").and_then(Value::as_bool) == Some(true) {
        let found = admin_emails(ctx, std::slice::from_ref(&place.sub_account_id)).await?;
        out.extend(found.get(&place.sub_account_id).cloned().unwrap_or_default());
    }
    let unique: IndexSet<String> = out.iter().map(|a| clean(a)).collect();
    Ok(unique.into_iter().collect())
}

fn js_string(v: Option<&Value>) -> String {
    match v {
        None => "undefined".into(),
        Some(Value::Null) => "null".into(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => madops_base::json::stringify(other),
    }
}

fn outcome(outcome: &str, sent: usize) -> Value {
    json!({ "outcome": outcome, "sent": sent })
}

fn over_its_repeat(mut report: Stored, rule: &Value) -> Stored {
    let rule = rule.get("rule").and_then(Value::as_str).unwrap_or("");
    let repeats = |every: &str| rule.starts_with(every) && !rule.contains("INTERVAL");
    let preset = match report.state.get("period").and_then(|p| p.get("preset")).and_then(Value::as_str) {
        Some("last-month") if repeats("FREQ=WEEKLY") => "last-week",
        Some("last-week") if repeats("FREQ=MONTHLY") => "last-month",
        _ => return report,
    };
    report.state.insert("period".into(), json!({ "preset": preset }));
    report
}

fn next_state(next: &Option<String>) -> State {
    let mut out = State::new();
    out.insert("nextRunAt".into(), next.clone().map_or(Value::Null, Value::String));
    out
}

async fn record_run(ctx: &Ctx, stored: &Stored, due_at: &str, outcome: &str, sent: usize, reason: Option<&str>) -> Result<(), Error> {
    db_of(ctx)?
        .query(
            "INSERT INTO report_schedule_runs (sub_account_id, account_id, schedule_id, parent_id, due_at, outcome, sent, reason)
       VALUES ($1, $2, $3, $4, $5, $6, $7, $8) ON CONFLICT DO NOTHING",
            &[
                stored.sub_account_id.as_deref().map_or(Param::Null, text),
                text(&stored.account_id),
                text(&stored.id),
                stored.state.get("parentId").and_then(Value::as_str).map_or(Param::Null, text),
                text(due_at),
                text(outcome),
                Param::from(sent.to_string()),
                reason.map_or(Param::Null, text),
            ],
        )
        .await?;
    Ok(())
}

async fn missed(ctx: &Ctx, input: &Value, stored: &Stored, due: Option<String>) -> Result<Value, Error> {
    let next = next_run(stored.state.get("rule").unwrap_or(&Value::Null), ctx.now())?;
    let at = due.unwrap_or_else(|| input.get("occurredAt").and_then(Value::as_str).unwrap_or("").to_owned());
    let lost = input.get("data").and_then(|d| d.get("lost")).and_then(Value::as_bool) == Some(true);
    let why = if lost {
        "Its timer was lost."
    } else if stored.sub_account_id.is_none() {
        "Its Account was closed when it was due."
    } else {
        "Its Sub-account was in the trash or paused when it was due."
    };
    record_run(ctx, stored, &at, "skipped", 0, Some(why)).await?;
    update(ctx, db_of(ctx)?, &SCHEDULE, stored, &next_state(&next)).await?;
    keep_run(ctx, &stored.id, next.as_deref(), None, stored.sub_account_id.is_none()).await?;
    Ok(outcome("skipped", 0))
}

async fn needs_owner(ctx: &Ctx, stored: &Stored) -> Result<Value, Error> {
    let mut next = State::new();
    next.insert("status".into(), json!("needs-owner"));
    update(ctx, db_of(ctx)?, &SCHEDULE, stored, &next).await?;
    let data = json!({
        "scheduleId": stored.id,
        "attention": {
            "key": format!("report-schedule-owner:{}", stored.id),
            "kind": "report-schedule-owner",
            "title": "A scheduled report has no one to run it",
            "detail": "Whoever scheduled it can no longer run it",
            "about": { "kind": SCHEDULE.kind, "id": stored.id },
            "fix": { "label": "Take it over", "tool": "reports.schedules.update", "input": { "id": stored.id, "takeOver": true }, "url": null },
            "deadline": null,
            "right": { "module": MODULE, "action": "edit" },
        },
    });
    ctx.activity.event(BusinessEventInput {
        type_: "reports.schedule.needs-owner".into(),
        schema_version: 1,
        sub_account: LinePlace::Unset,
        record_kind: Some(SCHEDULE.kind.into()),
        record_id: Some(stored.id.clone()),
        data: json_object(&data),
    });
    Ok(outcome("needs-owner", 0))
}

async fn read_as(platform: &Platform, db: &Db, user: &str, place: &Place, tool: &str, input: Value) -> Result<CallResult, Error> {
    let version = one(db, "SELECT permission_version::text AS v FROM users WHERE account_id = $1 AND id = $2 AND deactivated_at IS NULL", &[text(&place.account_id), text(user)]).await?;
    let version = version.and_then(|r| r.string("v").parse().ok()).ok_or_else(not_found)?;
    let tenant = TenantContext::new(place.account_id.clone(), Some(place.sub_account_id.clone()), Principal::new(PrincipalKind::User, user), version);
    let mut call = CallOptions::new(tenant, Surface::Workflow);
    call.on_side = true;
    match platform.runtime().run(tool, input, call).await {
        CallResult::Err(error) if matches!(error.code, ErrorCode::OperationInProgress | ErrorCode::Internal) => Err(error.into()),
        read => Ok(read),
    }
}

struct RunAccess {
    ctx: Ctx,
    platform: Platform,
    place: Place,
    access: Arc<UserAccess>,
    requester: String,
    db: Db,
}

#[async_trait]
impl Access for RunAccess {
    async fn visibility_in(&self, _place: &Place) -> Result<RecordVisibility, Error> {
        Ok(self.access.visibility.clone())
    }

    async fn may_view(&self, module: &str, _place: &Place) -> Result<bool, Error> {
        Ok(self.access.may(module, RoleAction::View))
    }

    fn looks_up(&self) -> bool {
        true
    }

    async fn lookup(&self, tool: &str, input: Value, place: Option<&Place>) -> Result<CallResult, Error> {
        read_as(&self.platform, &self.db, &self.requester, place.unwrap_or(&self.place), tool, input).await
    }

    fn seen_with(&self, visibility: &RecordVisibility, place: &Place) -> Option<Ctx> {
        let access = self.access.clone();
        let may: MayDo = Arc::new(move |module, action| access.may(module, action));
        Some(seen_as(&self.ctx, visibility, place, &self.requester, self.db.clone(), may))
    }
}

struct Seen {
    place: Place,
    name: String,
    access: Arc<UserAccess>,
}

struct RollupAccess {
    ctx: Ctx,
    platform: Platform,
    places: Arc<Vec<Seen>>,
    requester: String,
    db: Db,
}

#[async_trait]
impl Access for RollupAccess {
    async fn visibility_in(&self, place: &Place) -> Result<RecordVisibility, Error> {
        match self.places.iter().find(|p| p.place.sub_account_id == place.sub_account_id) {
            Some(seen) => Ok(seen.access.visibility.clone()),
            None => Err(not_found().into()),
        }
    }

    async fn may_view_in(&self, _module: &str, _places: &[Place]) -> Option<Result<BTreeSet<String>, Error>> {
        None
    }

    async fn may_view(&self, module: &str, place: &Place) -> Result<bool, Error> {
        Ok(self.places.iter().find(|p| p.place.sub_account_id == place.sub_account_id).is_some_and(|p| p.access.may(module, RoleAction::View)))
    }

    async fn visibility_across(&self, _places: &[Place]) -> Option<Result<IndexMap<String, RecordVisibility>, Error>> {
        None
    }

    async fn lookup(&self, tool: &str, input: Value, place: Option<&Place>) -> Result<CallResult, Error> {
        let place = place.or(self.places.first().map(|p| &p.place)).ok_or_else(not_found)?;
        read_as(&self.platform, &self.db, &self.requester, place, tool, input).await
    }

    fn seen_with(&self, visibility: &RecordVisibility, place: &Place) -> Option<Ctx> {
        let access = self.places.iter().find(|p| p.place.sub_account_id == place.sub_account_id)?.access.clone();
        let may: MayDo = Arc::new(move |module, action| access.may(module, action));
        Some(seen_as(&self.ctx, visibility, place, &self.requester, self.db.clone(), may))
    }
}

async fn run(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let account_id = ctx.tenant.account_id.clone();
    let event_id = input.get("eventId").and_then(Value::as_str).unwrap_or("").to_owned();
    let taken = take_due(db, &event_id).await?;
    let Some(sub_account_id) = ctx.tenant.sub_account_id.clone().filter(|_| taken) else {
        return Ok(kept(&ctx, outcome("waiting", 0)));
    };
    let place = Place::new(sub_account_id.clone(), account_id.clone());
    let id = input.get("data").and_then(|d| d.get("scheduleId")).and_then(Value::as_str).map(str::to_owned);
    let stored = match &id {
        Some(id) => load(db, &SCHEDULE, &account_id, id, true).await?,
        None => None,
    };
    let Some(stored) = stored.filter(|s| {
        s.sub_account_id.as_deref() == Some(sub_account_id.as_str()) && s.state.get("deletedAt").is_some_and(Value::is_null) && s.state.get("status").and_then(Value::as_str) == Some("active")
    }) else {
        return Ok(kept(&ctx, outcome("stopped", 0)));
    };
    let due = stored.state.get("nextRunAt").and_then(Value::as_str).map(str::to_owned);
    if let Some(due) = &due {
        if date_parse(due).is_some_and(|at| at > ctx.now()) {
            keep_run(&ctx, &stored.id, Some(due), None, false).await?;
            return Ok(kept(&ctx, outcome("waiting", 0)));
        }
    }
    let rule = stored.state.get("rule").cloned().unwrap_or(Value::Null);
    if input.get("missed").and_then(Value::as_bool) == Some(true) {
        return missed(&ctx, &input, &stored, due).await;
    }
    let Some(requester) = stored.state.get("requesterId").and_then(Value::as_str) else { return needs_owner(&ctx, &stored).await };
    let access = user_access(db, &place, requester).await?;
    let Some(access) = access.filter(|a| a.may(MODULE, RoleAction::View)) else { return needs_owner(&ctx, &stored).await };
    let report = load(db, &REPORT, &account_id, &js_string(stored.state.get("reportId")), false).await?;
    let Some(report) = report.filter(|r| r.state.get("deletedAt").is_some_and(Value::is_null)) else { return needs_owner(&ctx, &stored).await };
    let report = over_its_repeat(report, &rule);
    let recipients = stored.state.get("recipients").cloned().unwrap_or(Value::Null);
    let unsubscribed: HashSet<String> = strings_at(&Value::Object(stored.state.clone()), "unsubscribed").into_iter().collect();
    let addresses: Vec<String> = addresses_of(&ctx, &place, &recipients).await?.into_iter().filter(|to| !unsubscribed.contains(to)).collect();
    let due_at = due.clone().unwrap_or_else(|| iso_ms(ctx.now()));
    let next = next_run(&rule, ctx.now())?;
    if addresses.is_empty() {
        let chosen = strings_at(&recipients, "userIds").len() + strings_at(&recipients, "emails").len() > 0;
        let why = if chosen {
            "Every recipient unsubscribed or no longer works here."
        } else if recipients.get("admins").and_then(Value::as_bool) == Some(true) {
            "This Sub-account has no Owner or Admin with an email yet."
        } else {
            "No recipient is chosen."
        };
        record_run(&ctx, &stored, &due_at, "skipped", 0, Some(why)).await?;
        update(&ctx, db, &SCHEDULE, &stored, &next_state(&next)).await?;
        keep_run(&ctx, &stored.id, next.as_deref(), None, false).await?;
        return Ok(outcome("skipped", 0));
    }
    let access = Arc::new(access);
    let run_access = RunAccess { ctx: ctx.clone(), platform: deps.platform()?.clone(), place: place.clone(), access: access.clone(), requester: requester.to_owned(), db: db.clone() };
    let reader = Reader::new(db.clone(), access.visibility.clone(), deps.registry(), ctx.now(), Arc::new(run_access));
    let mut read = report_figures(&reader, &place, &report, None, None, None).await?;
    if report.state.get("compare") == Some(&json!(true)) {
        read.parts = used(read.parts);
    }
    let pdf = STANDARD.encode(pdf_of(&ctx.services.seams(), read.language, theme_of(&ctx).await?.as_ref(), Some(sub_account_id.clone()), ctx.now(), &read.title, &read.about, &read.parts).await?);
    let lines = mail_lines(read.language, &read.about, &read.parts);
    let card = mail_card(read.language, &read.parts);
    let links = deps.links();
    let brand = match (&links, stored.state.get("byAccount") == Some(&json!(true))) {
        (Some(links), true) => links.sender(&account_id, Some(&sub_account_id)).await?,
        _ => None,
    };
    let text_lines = if lines.is_empty() { vec![read.title.clone()] } else { lines };
    let mut sent = 0;
    for to in &addresses {
        let claims = Claims { account_id: account_id.clone(), sub_account_id: Some(sub_account_id.clone()), schedule_id: stored.id.clone(), address: to.clone() };
        let unsubscribe = unsubscribe_link(links.as_ref(), &claims).await;
        let mut ask = Map::new();
        ask.insert("to".into(), json!(to));
        ask.insert("subject".into(), json!(schedule_subject(read.language, &read.title)));
        ask.insert("text".into(), json!(text_lines.join("\n")));
        ask.insert("purpose".into(), json!(PURPOSE));
        ask.insert("notice".into(), json!({}));
        if let Some(brand) = &brand {
            ask.insert("fromName".into(), json!(brand.name));
        }
        ask.insert("attachments".into(), json!([{ "fileName": file_name(&read.title, "pdf"), "contentType": "application/pdf", "contentBase64": pdf }]));
        if let Some(unsubscribe) = unsubscribe {
            ask.insert("unsubscribe".into(), json!(unsubscribe));
        }
        if !read.about.is_empty() {
            ask.insert("html".into(), json!(format!("<p>{}</p>", escape_html(&read.about))));
        }
        ask.insert("system".into(), json!({ "lang": read.language, "heading": read.title, "card": card }));
        let result = ctx.tools().call_with(SEND, Value::Object(ask), NestedCallOptions { key: Some(format!("{}:{to}", stored.id)), ..NestedCallOptions::default() }).await?;
        if result.ok() {
            sent += 1;
        }
    }
    record_run(&ctx, &stored, &due_at, "sent", sent, None).await?;
    update(&ctx, db_of(&ctx)?, &SCHEDULE, &stored, &next_state(&next)).await?;
    keep_run(&ctx, &stored.id, next.as_deref(), None, false).await?;
    Ok(outcome("sent", sent))
}

struct RollupRead {
    language: &'static str,
    title: String,
    about: String,
    parts: Vec<Part>,
    places: usize,
    to: Vec<(String, Value)>,
}

#[allow(clippy::too_many_arguments)]
async fn rollup_read(platform: Platform, ctx: Ctx, deps: Arc<Deps>, account_id: String, requester: String, client_ids: Vec<String>, recipients: Value, unsubscribed: HashSet<String>, report: Stored) -> Result<Value, Error> {
    let mut principal = DUE_EVENTS.clone();
    principal.on_behalf_of = Some(requester.clone());
    let tenant = TenantContext::new(account_id.clone(), None, principal, 1);
    let now = ctx.now();
    let reading_as = platform.clone();
    let found = platform
        .database
        .with_tenant(&tenant, &TxOptions::default(), move |tx| async move {
            let mut places: Vec<Seen> = Vec::new();
            for sub in client_ids {
                let place = Place::new(sub, account_id.clone());
                let Some(access) = user_access(&tx, &place, &requester).await? else { continue };
                if !access.may(MODULE, RoleAction::View) {
                    continue;
                }
                let name = sub_account_name(&tx, &place).await?;
                places.push(Seen { place, name, access: Arc::new(access) });
            }
            let user_ids = strings_at(&recipients, "userIds");
            let active = rows(&tx, "SELECT id, email FROM users WHERE account_id = $1 AND id = ANY ($2::uuid[]) AND deactivated_at IS NULL", &[text(&account_id), Param::array(&user_ids)]).await?;
            let mut to: Vec<(String, Value)> = Vec::new();
            for user_id in &user_ids {
                if let Some(user) = active.iter().find(|a| a.string("id") == *user_id) {
                    to.push((clean(&user.string("email")), json!({ "userId": user_id })));
                }
            }
            for email in strings_at(&recipients, "emails") {
                to.push((clean(&email), json!({ "email": clean(&email) })));
            }
            let mut seen: HashSet<String> = HashSet::new();
            to.retain(|(address, _)| !unsubscribed.contains(address) && seen.insert(address.clone()));
            let count = places.len();
            let to_json: Vec<Value> = to.iter().map(|(address, to)| json!({ "address": address, "to": to })).collect();
            if places.is_empty() || to.is_empty() {
                return Ok(json!({ "title": "", "about": "", "parts": [], "places": count, "to": to_json }));
            }
            let places = Arc::new(places);
            let first_visibility = places[0].access.visibility.clone();
            let access = RollupAccess { ctx: ctx.clone(), platform: reading_as, places: places.clone(), requester: requester.clone(), db: tx.clone() };
            let mut reader = Reader::new(tx.clone(), first_visibility, deps.registry(), now, Arc::new(access));
            reader.language = OnceCell::new_with(Some(language_at(&tx, &account_id, None).await?));
            let named: Vec<(Place, String)> = places.iter().map(|p| (p.place.clone(), p.name.clone())).collect();
            let read = rollup_figures(&reader, &named, &report).await?;
            Ok(json!({ "language": read.language, "title": read.title, "about": read.about, "parts": read.parts, "places": count, "to": to_json }))
        })
        .await;
    match found {
        Ok(value) => Ok(value),
        Err(Error::Db(e)) if e.is_tenant_access() => Ok(Value::Null),
        Err(e) => Err(e),
    }
}

fn read_back(value: &Value) -> Option<RollupRead> {
    let object = value.as_object()?;
    Some(RollupRead {
        language: language_of(object.get("language").and_then(Value::as_str)),
        title: object.get("title").and_then(Value::as_str).unwrap_or("").to_owned(),
        about: object.get("about").and_then(Value::as_str).unwrap_or("").to_owned(),
        parts: object.get("parts").and_then(|parts| serde_json::from_value(parts.clone()).ok()).unwrap_or_default(),
        places: object.get("places").and_then(Value::as_u64).unwrap_or(0) as usize,
        to: object
            .get("to")
            .and_then(Value::as_array)
            .map(|all| all.iter().map(|r| (r.get("address").and_then(Value::as_str).unwrap_or("").to_owned(), r.get("to").cloned().unwrap_or(Value::Null))).collect())
            .unwrap_or_default(),
    })
}

async fn rollup_run(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let account_id = ctx.tenant.account_id.clone();
    let event_id = input.get("eventId").and_then(Value::as_str).unwrap_or("").to_owned();
    if !take_due(db, &event_id).await? || ctx.tenant.sub_account_id.is_some() {
        return Ok(kept(&ctx, outcome("waiting", 0)));
    }
    let id = input.get("data").and_then(|d| d.get("scheduleId")).and_then(Value::as_str).map(str::to_owned);
    let stored = match &id {
        Some(id) => load(db, &SCHEDULE, &account_id, id, true).await?,
        None => None,
    };
    let Some(stored) = stored.filter(|s| {
        s.sub_account_id.is_none() && s.state.get("clientIds").is_some_and(Value::is_array) && s.state.get("deletedAt").is_some_and(Value::is_null) && s.state.get("status").and_then(Value::as_str) == Some("active")
    }) else {
        return Ok(kept(&ctx, outcome("stopped", 0)));
    };
    let due = stored.state.get("nextRunAt").and_then(Value::as_str).map(str::to_owned);
    if let Some(due) = &due {
        if date_parse(due).is_some_and(|at| at > ctx.now()) {
            keep_run(&ctx, &stored.id, Some(due), None, true).await?;
            return Ok(kept(&ctx, outcome("waiting", 0)));
        }
    }
    let closed = one(db, "SELECT 1 FROM accounts WHERE id = tenancy.account_id() AND closed_at IS NOT NULL", &[]).await?.is_some();
    if closed || input.get("missed").and_then(Value::as_bool) == Some(true) {
        return missed(&ctx, &input, &stored, due).await;
    }
    let report = load(db, &REPORT, &account_id, &js_string(stored.state.get("reportId")), false).await?;
    let Some(report) = report.filter(|r| r.state.get("deletedAt").is_some_and(Value::is_null)) else { return needs_owner(&ctx, &stored).await };
    let Some(requester) = stored.state.get("requesterId").and_then(Value::as_str) else { return needs_owner(&ctx, &stored).await };
    let due_at = due.clone().unwrap_or_else(|| iso_ms(ctx.now()));
    let rule = stored.state.get("rule").cloned().unwrap_or(Value::Null);
    let report = over_its_repeat(report, &rule);
    let next = next_run(&rule, ctx.now())?;
    db.query("UPDATE report_schedules SET next_run_at = $3 WHERE account_id = $1 AND id = $2", &[text(&account_id), text(&stored.id), next.as_deref().map_or(Param::Null, text)]).await?;
    keep_run(&ctx, &stored.id, next.as_deref(), None, true).await?;
    let recipients = stored.state.get("recipients").cloned().unwrap_or(Value::Null);
    let unsubscribed: HashSet<String> = strings_at(&Value::Object(stored.state.clone()), "unsubscribed").into_iter().collect();
    let client_ids = strings_at(&Value::Object(stored.state.clone()), "clientIds");
    let platform = deps.platform()?.clone();
    let work_ctx = ctx.clone();
    let work_deps = deps.clone();
    let work_account = account_id.clone();
    let work_recipients = recipients.clone();
    let work_report = report.clone();
    let work_requester = requester.to_owned();
    let answer = ctx
        .services
        .outside(
            Box::new(move |_caller| {
                Box::pin(async move { rollup_read(platform, work_ctx, work_deps, work_account, work_requester, client_ids, work_recipients, unsubscribed, work_report).await })
            }),
            Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::Reads) }),
        )
        .await?;
    let Some(read) = read_back(&answer) else { return needs_owner(&ctx, &stored).await };
    if read.to.is_empty() || read.places == 0 {
        let chosen = strings_at(&recipients, "userIds").len() + strings_at(&recipients, "emails").len() > 0;
        let reason = if read.places == 0 {
            "Its requester no longer reaches, or may no longer view Reporting in, any of its Sub-accounts."
        } else if chosen {
            "Every recipient unsubscribed or is no longer a User."
        } else {
            "No recipient is chosen."
        };
        record_run(&ctx, &stored, &due_at, "skipped", 0, Some(reason)).await?;
        update(&ctx, db_of(&ctx)?, &SCHEDULE, &stored, &next_state(&next)).await?;
        return Ok(outcome("skipped", 0));
    }
    let pdf = STANDARD.encode(pdf_of(&ctx.services.seams(), read.language, None, None, ctx.now(), &read.title, &read.about, &read.parts).await?);
    let lines = mail_lines(read.language, &read.about, &read.parts);
    let name = file_name(&read.title, "pdf");
    let links = deps.links();
    let text_lines = if lines.is_empty() { vec![read.title.clone()] } else { lines };
    let mut sent = 0;
    for (address, to) in &read.to {
        let claims = Claims { account_id: account_id.clone(), sub_account_id: None, schedule_id: stored.id.clone(), address: address.clone() };
        let unsubscribe = unsubscribe_link(links.as_ref(), &claims).await;
        let mut ask = Map::new();
        ask.insert("to".into(), to.clone());
        ask.insert("subject".into(), json!(schedule_subject(read.language, &read.title)));
        ask.insert("text".into(), json!(text_lines.join("\n")));
        ask.insert("purpose".into(), json!(PURPOSE));
        ask.insert("attachment".into(), json!({ "fileName": name, "contentType": "application/pdf", "contentBase64": pdf }));
        ask.insert("action".into(), json!({ "label": said(read.language, "Open reports"), "page": "/agency/reports" }));
        if let Some(unsubscribe) = unsubscribe {
            ask.insert("unsubscribe".into(), json!(unsubscribe));
        }
        let result = ctx.tools().call_with(ACCOUNT_SEND, Value::Object(ask), NestedCallOptions { key: Some(format!("{}:{due_at}:{address}", stored.id)), ..NestedCallOptions::default() }).await?;
        if let CallResult::Ok { data, .. } = &result {
            if data.get("outcome").and_then(Value::as_str) == Some("sent") {
                sent += 1;
            }
        }
    }
    record_run(&ctx, &stored, &due_at, "sent", sent, None).await?;
    update(&ctx, db_of(&ctx)?, &SCHEDULE, &stored, &next_state(&next)).await?;
    Ok(outcome("sent", sent))
}

fn run_row(r: &madops_base::db::Row) -> Value {
    json!({ "dueAt": r.value("due_at"), "outcome": r.value("outcome"), "sent": r.value("sent"), "reason": r.value("reason"), "clients": [] })
}

async fn runs_list(_deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let id = input.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
    let limit = input.get("limit").and_then(Value::as_i64).unwrap_or(20);
    let stored = load(db, &SCHEDULE, &ctx.tenant.account_id, &id, false).await?;
    let Some(stored) = stored.filter(|s| s.sub_account_id == ctx.tenant.sub_account_id && s.state.get("deletedAt").is_some_and(Value::is_null)) else {
        return Err(not_found().into());
    };
    accessible_report(&ctx, &js_string(stored.state.get("reportId")), false).await?;
    let own = rows(
        db,
        "SELECT sub_account_id, due_at, outcome, sent, reason FROM report_schedule_runs WHERE account_id = $1 AND schedule_id = $2 ORDER BY due_at DESC LIMIT $3",
        &[text(&stored.account_id), text(&stored.id), Param::from(limit.to_string())],
    )
    .await?;
    let mut runs: Vec<Value> = own.iter().map(run_row).collect();
    if stored.sub_account_id.is_none() {
        let copies = rows(
            db,
            "SELECT sub_account_id, due_at, outcome, sent, reason FROM report_schedule_runs WHERE account_id = $1 AND parent_id = $2
            AND due_at IN (SELECT DISTINCT due_at FROM report_schedule_runs WHERE account_id = $1 AND parent_id = $2 ORDER BY due_at DESC LIMIT $3)
            ORDER BY due_at DESC, sub_account_id",
            &[text(&stored.account_id), text(&stored.id), Param::from(limit.to_string())],
        )
        .await?;
        let mut by_due: IndexMap<String, Value> = IndexMap::new();
        for r in &copies {
            let key = r.string("due_at");
            let run = by_due.entry(key.clone()).or_insert_with(|| json!({ "dueAt": key, "outcome": "skipped", "sent": 0, "reason": null, "clients": [] }));
            let sent = r.value("sent");
            if let Some(clients) = run.get_mut("clients").and_then(Value::as_array_mut) {
                clients.push(json!({ "clientId": r.value("sub_account_id"), "outcome": r.value("outcome"), "sent": sent, "reason": r.value("reason") }));
            }
            let total = run.get("sent").and_then(Value::as_f64).unwrap_or(0.0) + sent.as_f64().unwrap_or(0.0);
            run["sent"] = json!(total as i64);
            if r.str("outcome").as_deref() == Some("sent") {
                run["outcome"] = json!("sent");
            }
        }
        runs.extend(by_due.into_values());
        runs.sort_by(|a, b| {
            let (x, y) = (a.get("dueAt").and_then(Value::as_str).unwrap_or(""), b.get("dueAt").and_then(Value::as_str).unwrap_or(""));
            y.cmp(x)
        });
    }
    runs.truncate(usize::try_from(limit).unwrap_or(0));
    Ok(json!({ "runs": runs }))
}

async fn unsubscribe(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let token = input.get("token").and_then(Value::as_str).unwrap_or("");
    let claims = deps.links().and_then(|links| claims_of(&links.key, token));
    let Some(claims) = claims.filter(|c| c.sub_account_id == ctx.tenant.sub_account_id && (c.sub_account_id.is_some() || c.account_id == ctx.tenant.account_id)) else {
        return Err(invalid("token", "This unsubscribe link is not valid.").into());
    };
    let db = db_of(&ctx)?;
    let stored = load(db, &SCHEDULE, &ctx.tenant.account_id, &claims.schedule_id, true).await?;
    let Some(stored) = stored.filter(|s| s.sub_account_id == claims.sub_account_id) else {
        return Err(invalid("token", "This unsubscribe link is not valid.").into());
    };
    let before = strings_at(&Value::Object(stored.state.clone()), "unsubscribed");
    if before.contains(&claims.address) {
        return Ok(kept(&ctx, json!({ "address": claims.address })));
    }
    let mut after = before.clone();
    after.push(claims.address.clone());
    let mut next = State::new();
    next.insert("unsubscribed".into(), json!(after));
    update(&ctx, db, &SCHEDULE, &stored, &next).await?;
    Ok(json!({ "address": claims.address }))
}

fn run_output() -> Schema {
    z::object([("outcome", z::enumeration(&["sent", "skipped", "needs-owner", "waiting", "stopped"])), ("sent", z::number().int().nonnegative())])
}

fn run_example() -> Value {
    json!({ "eventId": EXAMPLE_ID, "type": RUN_EVENT, "recordKind": SCHEDULE.kind, "recordId": EXAMPLE_ID, "data": { "scheduleId": EXAMPLE_ID }, "activityId": null, "occurredAt": "2027-01-04T08:00:00.000Z" })
}

fn unsubscribe_tool(deps: &Arc<Deps>, name: &'static str, scope: ToolScope) -> Tool {
    let limited = deps.clone();
    record_tool(Tool {
        name,
        title: if scope == ToolScope::Account { "Unsubscribe from an Account's scheduled rollup" } else { "Unsubscribe from a scheduled report" },
        description: "For a recipient's unsubscribe link only (its signed token, served by the link host): that address gets no more of this schedule's emails. Other schedules and the business's other email are not affected.",
        input: z::object([("token", bearer_text(z::string().min(1)))]),
        output: z::object([("address", z::string())]),
        scope,
        tables: vec![SCHEDULE.table],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Only the recipient chooses to receive a report again; its requester may add them back."),
        principals: vec![PrincipalKind::System],
        permission: Permission { module: MODULE, action: RoleAction::View },
        limited_object: Some(Arc::new(move |input: Value, _ctx: Ctx| {
            let deps = limited.clone();
            Box::pin(async move {
                let token = input.get("token").and_then(Value::as_str).unwrap_or("");
                Ok(deps.links().and_then(|links| claims_of(&links.key, token)).map(|c| c.schedule_id))
            })
        })),
        examples: vec![json!({ "token": "not-a-real-token" })],
        handler: using(deps, unsubscribe),
        ..Tool::default()
    })
}

pub fn tools(deps: &Arc<Deps>) -> Vec<Tool> {
    let perm = Permission { module: MODULE, action: RoleAction::View };
    let run_out = || {
        z::object([
            ("dueAt", instant()),
            ("outcome", z::enumeration(&["sent", "skipped"])),
            ("sent", z::number().int().nonnegative()),
            ("reason", z::string().nullable()),
            (
                "clients",
                z::array(z::object([("clientId", ID.clone()), ("outcome", z::enumeration(&["sent", "skipped"])), ("sent", z::number().int().nonnegative()), ("reason", z::string().nullable())])),
            ),
        ])
    };
    vec![
        record_tool(Tool {
            name: RUN_TOOL,
            title: "Run a report schedule",
            description: "For the engine's timers only: a schedule's run. Reads its report with its requester's Role as it is now, emails it as a PDF to each recipient who has not unsubscribed, and plans the next run. A requester who no longer works in the Sub-account pauses the schedule until an Admin takes it over, which Needs attention asks for. A run whose time passed while the Sub-account was in the trash or paused is kept skipped, saying why, and only the next one is planned.",
            input: due_event(),
            output: run_output(),
            tables: vec![SCHEDULE.table, RUNS_TABLE],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("An email that went cannot be taken back."),
            principals: vec![PrincipalKind::System],
            platform_calls: vec![SEND, "brands.theme.get"],
            permission: perm.clone(),
            examples: vec![run_example()],
            handler: using(deps, run),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: ROLLUP_RUN_TOOL,
            title: "Run an Account rollup schedule",
            description: "For the engine's timers only: an Account rollup schedule's run. Sums its report across the Sub-accounts it names that its requester still reaches and may view Reporting in now, each with their Role there, emails it as a PDF from the Account's Brand to each recipient, and plans the next run. A requester who is no longer an active User pauses it until an Admin takes it over.",
            input: due_event(),
            output: run_output(),
            scope: ToolScope::Account,
            tables: vec![SCHEDULE.table, RUNS_TABLE],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("An email that went cannot be taken back."),
            principals: vec![PrincipalKind::System],
            includes: vec![ACCOUNT_SEND],
            permission: perm.clone(),
            examples: vec![run_example()],
            handler: using(deps, rollup_run),
            ..Tool::default()
        }),
        unsubscribe_tool(deps, UNSUBSCRIBE_TOOL, ToolScope::SubAccount),
        unsubscribe_tool(deps, ROLLUP_UNSUBSCRIBE_TOOL, ToolScope::Account),
        record_tool(Tool {
            name: "reports.schedules.runs.list",
            title: "Read a report schedule's runs",
            description: "What a schedule's recent runs did, newest first: how many each emailed, or that it was skipped and why (no recipient chosen, or every recipient unsubscribed or gone). An Account schedule's run lists each chosen Sub-account's part, so a Sub-account that got nothing is named with the reason.",
            input: z::object([("id", ID.clone()), ("limit", z::coerce_number().int().min(1).max(100).default(json!(20)))]),
            output: z::object([("runs", z::array(run_out()))]),
            scope: ToolScope::Either,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: perm,
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: using(deps, runs_list),
            ..Tool::default()
        }),
    ]
}

async fn claims_now(links: &Links, token: &str) -> Option<Claims> {
    let mut claims = claims_of(&links.key, token)?;
    if let Some(sub) = &claims.sub_account_id {
        claims.account_id = account_now(&links.platform.database, sub).await.ok()??;
    }
    Some(claims)
}

async fn link_language(deps: &Deps, token: &str) -> &'static str {
    let Some(links) = deps.links() else { return "en" };
    let Some(claims) = claims_now(&links, token).await else { return "en" };
    let read = links.platform.database.system(move |db| async move {
        let here = claims.sub_account_id.map(|sub_account_id| Place { sub_account_id, account_id: claims.account_id.clone() });
        language_at(&db, &claims.account_id, here.as_ref()).await
    });
    read.await.unwrap_or("en")
}

async fn unsubscribe_page(links: &Links, token: &str) -> bool {
    let Some(claims) = claims_now(links, token).await else { return false };
    let runtime = links.platform.runtime();
    let result = match &claims.sub_account_id {
        None => {
            let mut tenant = TenantContext::new(claims.account_id.clone(), None, account_unsubscribe(), 1);
            tenant.limited_to = Some(LimitedTo { tools: vec![ROLLUP_UNSUBSCRIBE_TOOL.to_owned()], object: claims.schedule_id.clone(), origin: None });
            runtime.run(ROLLUP_UNSUBSCRIBE_TOOL, json!({ "token": token }), CallOptions::new(tenant, Surface::Rest)).await
        }
        Some(sub) => {
            let tenant = TenantContext::new(claims.account_id.clone(), Some(sub.clone()), Principal::new(PrincipalKind::System, "reports.unsubscribe"), 1);
            runtime.run(UNSUBSCRIBE_TOOL, json!({ "token": token }), CallOptions::new(tenant, Surface::Rest)).await
        }
    };
    result.ok()
}

pub fn report_recipient_link(deps: Arc<Deps>) -> RecipientLink {
    let choices = |language| vec![("unsubscribe".to_owned(), words(language, "server.email.unsubscribe", &[]))];
    let ask = |language| words(language, "server.report.stopAsk", &[]);
    let asking = deps.clone();
    RecipientLink {
        path: UNSUBSCRIBE_PATH.to_owned(),
        ask: ask("en"),
        choices: choices("en"),
        one_click: true,
        describe: Some(Arc::new(move |_request, token| {
            let deps = asking.clone();
            Box::pin(async move {
                let language = link_language(&deps, &token).await;
                Ok(LinkView { ask: ask(language), said: None, choices: choices(language), language })
            })
        })),
        act: Arc::new(move |_request, token, _choice| {
            let deps = deps.clone();
            Box::pin(async move {
                let done = match deps.links() {
                    Some(links) => unsubscribe_page(&links, &token).await,
                    None => false,
                };
                if done {
                    let language = link_language(&deps, &token).await;
                    LinkOutcome { ok: true, said: words(language, "server.report.stopped", &[]), language }
                } else {
                    LinkOutcome { ok: false, said: "This link is not valid. Open it again from the email.".to_owned(), language: "en" }
                }
            })
        }),
    }
}
