// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};

use madops_base::cloud::{self, GET, LIST, Page, SIGNUPS, STUCK};
use madops_base::context::{ChangeLine, Ctx, Place, kept};
use madops_base::db::{Param, Row};
use madops_base::error::Error;
use madops_base::json::parse_instant_ms;
use madops_base::record::{EXAMPLE_ID, invalid, not_found};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use super::{creating::FOUND_US, setup, text};
use crate::shapes::{id, instant, money};

const DAY: i64 = 86_400_000;
const KINDS: [&str; 2] = ["agency", "single-business"];
const BILLING: [&str; 5] = ["none", "trialing", "active", "past_due", "ended"];
const REASONS: [&str; 3] = ["missing-setup", "disconnected", "inactive"];
const METHODS: [&str; 4] = ["email", "google", "microsoft", "apple"];
const SIGNUP_STEPS: [&str; 4] = ["code", "plan", "card", "name"];
const CHANGES: [&str; 5] = ["new-account", "finished-step", "failed-send", "failed-action", "failed-payment"];
const CHANGE_DAYS: i64 = 90;
const DETAIL_ONLY: [&str; 5] = ["team", "failedPayments", "billingChanges", "activityAreas", "failedActions"];

fn count() -> Schema {
    z::number().int().min(0)
}

fn at() -> Schema {
    instant().nullable()
}

fn areas() -> Schema {
    z::array(z::object([("area", z::string()), ("count", count()), ("lastAt", instant())]))
}

fn failed_actions() -> Schema {
    z::array(z::object([("action", z::string()), ("by", z::string()), ("reason", z::string()), ("count", count()), ("lastAt", instant())]))
}

fn since() -> Schema {
    z::bounded_instant().optional()
}

fn account(more: Vec<(&'static str, Schema)>) -> Schema {
    let fields = vec![
        ("id", id()), ("name", z::string()), ("kind", z::enumeration(&KINDS)), ("ownerEmails", z::array(z::string())),
        ("createdAt", instant()), ("createdBy", z::enumeration(&["signup", "operator", "first-run"]).nullable()),
        ("closedAt", instant().nullable()), ("suspended", z::boolean()), ("subAccountCount", count()),
        ("planId", z::string().nullable()), ("planName", z::string().nullable()), ("billingStatus", z::enumeration(&BILLING)),
        ("trialEndsAt", instant().nullable()), ("lastActivityAt", instant().nullable()),
        ("source", z::string().nullable()), ("campaign", z::string().nullable()), ("landing", z::string().nullable()),
        ("foundUs", z::enumeration(&FOUND_US).nullable()), ("foundUsDetail", z::string().nullable()),
        ("spentThisMonth", money()), ("walletBalance", money()),
        ("owners", z::array(z::object([("name", z::string()), ("email", z::string())]))),
        ("country", z::string().nullable()), ("signupMethod", z::enumeration(&METHODS).nullable()), ("internal", z::boolean()),
        ("teamSize", count()), ("lastSignInAt", at()),
        ("cancelAt", at()), ("pastDueSince", at()), ("suspendsAt", at()), ("lastFailedPaymentAt", at()),
    ];
    z::object(fields.into_iter().chain(more))
}

fn details_of_account() -> Vec<(&'static str, Schema)> {
    vec![
        ("team", z::array(z::object([("userId", id()), ("role", z::string()), ("lastSignInAt", at())]))),
        ("failedPayments", z::array(z::object([("at", instant()), ("reason", z::string())]))),
        ("billingChanges", z::array(z::object([("at", instant()), ("field", z::string()), ("from", z::string().nullable()), ("to", z::string().nullable())]))),
        ("activityAreas", areas()), ("failedActions", failed_actions()),
    ]
}

fn changes() -> Schema {
    z::array(z::object([("kind", z::enumeration(&CHANGES)), ("at", instant()), ("subAccountId", id().nullable()), ("detail", z::string().nullable())]))
}

fn sub_account() -> Schema {
    let connections = setup::GOOGLE.iter().chain(&setup::META).map(|key| (*key, z::boolean().nullable()));
    z::object([
        ("id", id()), ("createdAt", instant()), ("pausedAt", instant().nullable()),
        ("setup", z::object(setup::STEPS.map(|step| (step, z::boolean())))),
        ("setupSteps", z::object(setup::STEPS.map(|step| (step, z::object([
            ("state", z::enumeration(&["not-started", "in-progress", "done"])), ("at", at()), ("waitingFor", z::string().nullable()),
        ]))))),
        ("activityAreas", areas()), ("failedActions", failed_actions()),
        ("failedSendReasons", z::array(z::object([("channel", z::string()), ("status", z::string()), ("reason", z::string()), ("count", count()), ("lastAt", instant())]))),
        ("connections", z::object(connections)), ("pausedWorkflows", count()),
        ("lastActivityAt", instant().nullable()), ("activityCounts", z::object([("userActions", count())])),
        ("failedSends", count()), ("pendingA2p", count()), ("disconnectedIntegrations", count()),
    ])
}

pub fn tools() -> Vec<Tool> {
    let inactivity = z::coerce_number().int().min(1).max(90).optional();
    let step = z::enumeration(&setup::STEPS);
    vec![
        Tool {
            name: LIST,
            title: "List Cloud Accounts",
            description: "Use this to list customer Accounts by ID, including closed Accounts. Staff Operators only. Active Owner emails, subscription, USD Wallet balance and net spend since the start of the UTC month. inactiveDays uses the last action by a User or an assistant acting for one or creation when none is retained. A null lastActivityAt means no known activity. source, campaign and landing say where a sign-up came from, null when unknown. country and signupMethod are what the sign-up used. createdAfter keeps only Accounts created after that time: to find new sign-ups, pass the newest createdAt you have seen. changedSince, within the last 90 days, keeps only Accounts that are new or have a finished setup step, a failed send, a failed action or a failed payment since then, and lists each in changes. Accounts marked internal are left out unless includeInternal is true.",
            input: cloud::page_input(vec![
                ("kind", z::enumeration(&KINDS).optional()), ("planId", z::string().regex("^[a-zA-Z0-9_-]{1,100}$", None).optional()),
                ("billingStatus", z::enumeration(&BILLING).optional()), ("inactiveDays", inactivity.clone()),
                ("createdAfter", since()), ("changedSince", since()), ("includeInternal", z::coerce_boolean().optional()),
            ]),
            output: cloud::page_output(vec![("accounts", z::array(account(vec![("changes", changes().optional())])))]),
            examples: vec![json!({}), json!({"billingStatus":"trialing","limit":20}), json!({"createdAfter":"2026-12-20T00:00:00Z"}), json!({"changedSince":"2026-12-20T00:00:00Z"})],
            handler: handler(list),
            ..cloud::operator()
        },
        Tool {
            name: GET,
            title: "Read a Cloud Account",
            description: "Use this to review one Account and page through its Sub-accounts by ID. Staff Operators only. Setup comes from live checks. A connection is true if healthy, false if disconnected and null if absent. Published Workflows include paused ones. User action and failed send counts cover the last days (default 7). Activity is what Users do, themselves or through an assistant; it excludes support and automated work. activityAreas counts it by area. setupSteps gives each step's state, its date and what it waits for: dns, carrier, import, publish or reconnect. failedActions and failedSendReasons give fixed reason codes, never message text; failedSendReasons also lists sends we blocked. team gives each User's Role and last sign-in, without a name; owners gives Owners' names. failedPayments, and Plan, status, interval and cancellation changes, are the newest ones kept.",
            input: cloud::page_input(vec![("accountId", id()), ("days", z::coerce_number().int().min(1).max(90).optional())]),
            output: cloud::page_output(vec![("account", account(details_of_account())), ("subAccounts", z::array(sub_account()))]),
            examples: vec![json!({"accountId": EXAMPLE_ID})],
            handler: handler(get),
            ..cloud::operator()
        },
        Tool {
            name: STUCK,
            title: "Find Cloud Sub-accounts needing help",
            description: "Use this to find open, unpaused Sub-accounts with missing setup or disconnected integrations. Staff Operators only. afterDays requires at least that many full days since creation. inactiveDays selects inactive Sub-accounts even if setup is complete. Filters combine. A null lastActivityAt means no retained User activity. Accounts marked internal are left out unless includeInternal is true.",
            input: cloud::page_input(vec![("missingStep", step.clone().optional()), ("afterDays", z::coerce_number().int().min(0).max(36500).optional()), ("inactiveDays", inactivity), ("includeInternal", z::coerce_boolean().optional())]),
            output: cloud::page_output(vec![("subAccounts", z::array(z::object([
                ("id", id()), ("accountId", id()), ("ageDays", count()), ("lastActivityAt", instant().nullable()),
                ("missingSteps", z::array(step)), ("reasons", z::array(z::enumeration(&REASONS))),
            ])))]),
            examples: vec![json!({"missingStep":"calendar","afterDays":7})],
            handler: handler(stuck),
            ..cloud::operator()
        },
        Tool {
            name: SIGNUPS,
            title: "List unfinished sign-ups",
            description: "Use this to see who started signing up in the last 30 days and did not finish. Staff Operators only. stoppedAt is the furthest step reached: code (a code was emailed and not confirmed), plan (the email is confirmed and no card was tried), card (a card was tried and not saved) or name (the card is saved). email is null until its holder confirmed it. Finishing the sign-up removes it from here.",
            input: cloud::page_input(vec![("changedSince", since())]),
            output: cloud::page_output(vec![("signups", z::array(z::object([
                ("id", id()), ("stoppedAt", z::enumeration(&SIGNUP_STEPS)), ("email", z::string().nullable()), ("signupMethod", z::enumeration(&METHODS)),
                ("startedAt", instant()), ("lastAt", instant()),
            ])))]),
            examples: vec![json!({}), json!({"changedSince":"2026-12-20T00:00:00Z"})],
            handler: handler(signups),
            ..cloud::operator()
        },
        Tool {
            name: "cloud.accounts.internal.set",
            title: "Mark a Cloud Account as ours",
            description: "Use this to mark an Account as the install's own, such as a test or demo Account, so the Cloud overview leaves it out, or to take the mark off. Staff Operators only, never a staff assistant. It changes nothing in the Account itself.",
            input: z::object([("accountId", id()), ("internal", z::boolean())]),
            output: z::object([("accountId", id()), ("internal", z::boolean()), ("changed", z::boolean())]),
            tables: vec!["account_internal"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Set internal back with the same action."),
            permission: Permission { module: "cloud", action: RoleAction::Edit },
            examples: vec![json!({"accountId": EXAMPLE_ID, "internal": true})],
            handler: handler(set_internal),
            ..cloud::operator()
        },
    ]
}

fn number(row: &Value, key: &str) -> i64 {
    row[key].as_i64().unwrap_or(0)
}

fn elapsed(page: &Page, row: &Value, key: &str) -> i64 {
    let since = text(row, key).or_else(|| text(row, "createdAt")).and_then(parse_instant_ms).unwrap_or(page.now);
    (page.now - since).max(0) / DAY
}

async fn enrich(ctx: &Ctx, items: &mut [Value], subs: bool, days: i64, full: bool) -> Result<(), Error> {
    if items.is_empty() {
        return Ok(());
    }
    let ids: Vec<String> = items.iter().filter_map(|r| text(r, "id").map(str::to_owned)).collect();
    let indices: HashMap<&str, usize> = ids.iter().enumerate().map(|(i, id)| (id.as_str(), i)).collect();
    let mut add = |row: &Value| -> Result<(), Error> {
        let Some(index) = text(row, "id").and_then(|id| indices.get(id)) else { return Err(not_found().into()) };
        let Some(fields) = items[*index].as_object_mut() else { return Err(not_found().into()) };
        fields.extend(row.as_object().ok_or_else(not_found)?.clone());
        Ok(())
    };
    let activity = ctx.db()?.query(r#"SELECT id, "lastActivityAt", recent FROM public.cloud_activity($1,$2,$3)"#,
        &[Param::array(&ids), Param::from(subs), Param::from(days)]).await?;
    if activity.len() != ids.len() {
        return Err(not_found().into());
    }
    for row in activity {
        add(&row.to_json())?;
    }
    if full {
        for sql in [
            r#"SELECT id, areas AS "activityAreas" FROM public.cloud_activity_areas($1,$2,$3)"#,
            r#"SELECT id, "failedActions" FROM public.cloud_action_failures($1,$2,$3)"#,
        ] {
            for row in ctx.db()?.query(sql, &[Param::array(&ids), Param::from(subs), Param::from(days)]).await? {
                add(&row.to_json())?;
            }
        }
    }
    if !subs {
        for sql in [
            r#"SELECT id, source, campaign, landing, "foundUs", "foundUsDetail" FROM public.cloud_account_sources($1)"#,
            r#"SELECT id, country, "signupMethod", owners, "teamSize", "lastSignInAt", team FROM public.cloud_account_people($1)"#,
        ] {
            for row in ctx.db()?.query(sql, &[Param::array(&ids)]).await? {
                add(&row.to_json())?;
            }
        }
    }
    let modules = if subs { setup::SOURCES.map(|(module, _)| module).to_vec() } else { vec!["billing", "wallet"] };
    for module in modules {
        let mut args = json!({ "ids": ids });
        if matches!(module, "email" | "conversations") {
            args["days"] = json!(days);
        }
        let data = ctx.tools().call(&format!("cloud.{module}.read"), args).await?.into_result()?;
        let rows = data["rows"].as_array().filter(|a| a.len() == ids.len()).ok_or_else(not_found)?;
        for row in rows {
            add(row)?;
        }
    }
    Ok(())
}

fn summary(row: &mut Value) -> Result<(), Error> {
    let fields = row.as_object_mut().ok_or_else(not_found)?;
    fields.remove("recent");
    for (key, field) in [("spent", "spentThisMonth"), ("balance", "walletBalance")] {
        let micros = fields.remove(key).and_then(|value| value.as_str()?.parse::<i64>().ok()).ok_or_else(|| Error::other("Invalid Wallet amount"))?;
        fields.insert(field.to_owned(), json!({ "amountMicros": micros, "currency": "USD" }));
    }
    Ok(())
}

fn send_reasons(row: &Value) -> Vec<Value> {
    let mut all = row["conversationsFailures"].as_array().cloned().unwrap_or_default();
    for reason in row["emailFailures"].as_array().into_iter().flatten() {
        let mut reason = reason.clone();
        reason["channel"] = json!("email");
        all.push(reason);
    }
    all
}

fn details(row: &Value) -> Value {
    let steps: serde_json::Map<String, Value> = setup::STEPS.iter().map(|step| ((*step).to_owned(), setup::progress(row, step))).collect();
    let connections: serde_json::Map<String, Value> = setup::GOOGLE.iter().chain(&setup::META).map(|k| ((*k).to_owned(), row[*k].clone())).collect();
    json!({
        "id": row["id"], "createdAt": row["createdAt"], "pausedAt": row["pausedAt"], "lastActivityAt": row["lastActivityAt"],
        "activityCounts": { "userActions": row["recent"] }, "failedSends": number(row,"failedMessages") + number(row,"failedEmails"),
        "pendingA2p": row["pendingA2p"], "pausedWorkflows": row["pausedWorkflows"], "setup": setup::milestones(row),
        "setupSteps": steps, "activityAreas": row["activityAreas"], "failedActions": row["failedActions"], "failedSendReasons": send_reasons(row),
        "connections": connections, "disconnectedIntegrations": disconnected(row),
    })
}

fn disconnected(row: &Value) -> i64 {
    ["mailboxIssues", "calendarIssues", "channelIssues", "marketingIssues"].iter().map(|k| number(row, k)).sum()
}

fn needing_help(page: &Page, input: &Value, row: &Value) -> Option<Value> {
    let age = elapsed(page, row, "createdAt");
    if age < number(input, "afterDays") {
        return None;
    }
    let missing: Vec<&str> = setup::STEPS.into_iter().filter(|step| !setup::complete(row, step)).collect();
    if text(input, "missingStep").is_some_and(|step| !missing.contains(&step)) {
        return None;
    }
    let mut reasons = Vec::new();
    if !missing.is_empty() {
        reasons.push("missing-setup");
    }
    if disconnected(row) > 0 {
        reasons.push("disconnected");
    }
    if input["inactiveDays"].is_number() {
        reasons.push("inactive");
    }
    if reasons.is_empty() {
        return None;
    }
    Some(json!({ "id": row["id"], "accountId": row["accountId"], "ageDays": age, "lastActivityAt": row["lastActivityAt"], "missingSteps": missing, "reasons": reasons }))
}

async fn accounts(ctx: &Ctx, wanted: Option<&str>, after: Option<&str>, kind: Option<&str>, take: i64) -> Result<Vec<Row>, Error> {
    Ok(ctx.db()?.query(
        r#"SELECT id, name, kind, "createdAt", "closedAt", suspended, "createdBy", "ownerEmails", "subAccountCount" FROM public.cloud_accounts($1,$2,$3,$4) ORDER BY id"#,
        &[Param::from(wanted), Param::from(after), Param::from(kind), Param::from(take)]).await?)
}

async fn internal_accounts(ctx: &Ctx) -> Result<HashSet<String>, Error> {
    Ok(ctx.db()?.query("SELECT id FROM public.cloud_internal_accounts()", &[]).await?.iter().map(|row| row.string("id")).collect())
}

fn changed_since(input: &Value, page: &Page) -> Result<Option<i64>, Error> {
    let Some(since) = text(input, "changedSince") else { return Ok(None) };
    match parse_instant_ms(since) {
        Some(since) if since >= page.now - CHANGE_DAYS * DAY => Ok(Some(since)),
        _ => Err(invalid("changedSince", "Choose a time in the last 90 days.").into()),
    }
}

async fn add_changes(ctx: &Ctx, rows: &mut [Value], since: i64, now: i64) -> Result<(), Error> {
    let days = ((now - since).max(0) / DAY + 1).min(CHANGE_DAYS);
    let ids: Vec<String> = rows.iter().filter_map(|row| text(row, "id").map(str::to_owned)).collect();
    let mut found: HashMap<String, Vec<Value>> = HashMap::new();
    let mut note = |account: &Value, kind: &str, at: &Value, sub_account: Value, detail: Value| {
        if at.as_str().and_then(parse_instant_ms).is_some_and(|at| at >= since) {
            let change = json!({ "kind": kind, "at": at, "subAccountId": sub_account, "detail": detail });
            found.entry(account.as_str().unwrap_or_default().to_owned()).or_default().push(change);
        }
    };
    for row in rows.iter() {
        note(&row["id"], "new-account", &row["createdAt"], Value::Null, Value::Null);
        for payment in row["failedPayments"].as_array().into_iter().flatten() {
            note(&row["id"], "failed-payment", &payment["at"], Value::Null, payment["reason"].clone());
        }
    }
    let failed = ctx.db()?.query(r#"SELECT id, "failedActions" FROM public.cloud_action_failures($1,false,$2)"#, &[Param::array(&ids), Param::from(days)]).await?;
    for row in failed.iter().map(Row::to_json) {
        for action in row["failedActions"].as_array().into_iter().flatten() {
            let detail = format!("{}: {}", text(action, "action").unwrap_or_default(), text(action, "reason").unwrap_or_default());
            note(&row["id"], "failed-action", &action["lastAt"], Value::Null, json!(detail));
        }
    }
    let mut after: Option<String> = None;
    loop {
        let page = ctx.db()?.query(r#"SELECT id, "accountId" FROM public.cloud_subs_of($1,$2,100) ORDER BY id"#, &[Param::array(&ids), Param::from(after.as_deref())]).await?;
        let Some(last) = page.last() else { break };
        after = last.str("id");
        let mut subs = page.iter().map(Row::to_json).collect::<Vec<_>>();
        enrich(ctx, &mut subs, true, days, false).await?;
        for sub in &subs {
            for step in setup::STEPS {
                let progress = setup::progress(sub, step);
                if progress["state"] == "done" {
                    note(&sub["accountId"], "finished-step", &progress["at"], sub["id"].clone(), json!(step));
                }
            }
            for reason in send_reasons(sub) {
                let detail = format!("{}: {}", text(&reason, "channel").unwrap_or_default(), text(&reason, "reason").unwrap_or_default());
                note(&sub["accountId"], "failed-send", &reason["lastAt"], sub["id"].clone(), json!(detail));
            }
        }
        if page.len() < 100 {
            break;
        }
    }
    for row in rows {
        let mut changes = text(row, "id").and_then(|id| found.remove(id)).unwrap_or_default();
        changes.sort_by_key(|change| std::cmp::Reverse(change["at"].as_str().and_then(parse_instant_ms)));
        changes.truncate(100);
        row["changes"] = json!(changes);
    }
    Ok(())
}

async fn scan(ctx: &Ctx, input: &Value, page: &Page, mode: &str) -> Result<Vec<Value>, Error> {
    let since = changed_since(input, page)?;
    let created = text(input, "createdAfter").map(|at| parse_instant_ms(at).ok_or_else(|| invalid("createdAfter", "Choose a valid time."))).transpose()?;
    let ours = internal_accounts(ctx).await?;
    let hide = mode != GET && input["includeInternal"] != true;
    let mut after = page.after.clone();
    let mut result = Vec::new();
    let days = input["days"].as_i64().unwrap_or(7);
    while result.len() <= page.limit {
        let take = if mode == STUCK || ["planId","billingStatus","inactiveDays","createdAfter","changedSince"].iter().any(|key| input.get(key).is_some()) {
            100
        } else {
            (page.limit + 1 - result.len()).min(100) as i64
        };
        let found = if mode == LIST {
            accounts(ctx, None, after.as_deref(), text(input, "kind"), take).await?
        } else {
            ctx.db()?.query(
                r#"SELECT id, "accountId", "createdAt", "pausedAt" FROM public.cloud_sub_accounts($1,$2,$3) ORDER BY id"#,
                &[Param::from(text(input, "accountId")), Param::from(after.as_deref()), Param::from(take)]).await?
        };
        let Some(last) = found.last() else { break };
        after = last.str("id");
        let mut rows = found.iter().map(Row::to_json).collect::<Vec<_>>();
        for row in &mut rows {
            if mode == LIST {
                row["internal"] = json!(text(row, "id").is_some_and(|id| ours.contains(id)));
            }
        }
        if hide {
            rows.retain(|row| !text(row, if mode == LIST { "id" } else { "accountId" }).is_some_and(|id| ours.contains(id)));
        }
        if let Some(created) = created {
            rows.retain(|row| text(row, "createdAt").and_then(parse_instant_ms).is_some_and(|at| at > created));
        }
        enrich(ctx, &mut rows, mode != LIST, days, mode == GET).await?;
        if let Some(since) = since {
            add_changes(ctx, &mut rows, since, page.now).await?;
        }
        for mut row in rows {
            if elapsed(page, &row, "lastActivityAt") < number(input, "inactiveDays") {
                continue;
            }
            match mode {
                LIST => {
                    if ["planId","billingStatus"].iter().any(|key| input.get(key).is_some_and(|filter| filter != &row[key])) {
                        continue;
                    }
                    if since.is_some() && row["changes"].as_array().is_none_or(Vec::is_empty) {
                        continue;
                    }
                    summary(&mut row)?;
                    if let Some(fields) = row.as_object_mut() {
                        fields.retain(|key, _| !DETAIL_ONLY.contains(&key.as_str()));
                    }
                    result.push(row);
                }
                GET => result.push(details(&row)),
                _ => result.extend(needing_help(page, input, &row)),
            }
            if result.len() > page.limit {
                break;
            }
        }
        if found.len() < take as usize {
            break;
        }
    }
    Ok(result)
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let page = Page::new(&ctx, LIST, &input).await?;
    Ok(page.answer("accounts", scan(&ctx, &input, &page, LIST).await?))
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let page = Page::new(&ctx, GET, &input).await?;
    let ours = internal_accounts(&ctx).await?;
    let mut account = accounts(&ctx, text(&input, "accountId"), None, None, 1).await?.first().ok_or_else(not_found)?.to_json();
    account["internal"] = json!(text(&account, "id").is_some_and(|id| ours.contains(id)));
    enrich(&ctx, std::slice::from_mut(&mut account), false, input["days"].as_i64().unwrap_or(7), true).await?;
    summary(&mut account)?;
    let mut answer = page.answer("subAccounts", scan(&ctx, &input, &page, GET).await?);
    answer["account"] = account;
    Ok(answer)
}

async fn stuck(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let page = Page::new(&ctx, STUCK, &input).await?;
    Ok(page.answer("subAccounts", scan(&ctx, &input, &page, STUCK).await?))
}

async fn signups(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let page = Page::new(&ctx, SIGNUPS, &input).await?;
    let since = changed_since(&input, &page)?.and_then(|_| text(&input, "changedSince"));
    let rows = ctx.db()?.query(
        r#"SELECT id, "stoppedAt", email, "signupMethod", "startedAt", "lastAt" FROM public.cloud_signups($1,$2,$3) ORDER BY id"#,
        &[Param::from(page.after.as_deref()), Param::from(since), Param::from((page.limit + 1) as i64)]).await?;
    Ok(page.answer("signups", rows.iter().map(Row::to_json).collect()))
}

async fn set_internal(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let account_id = text(&input, "accountId").unwrap_or_default();
    let internal = input["internal"] == true;
    if accounts(&ctx, Some(account_id), None, None, 1).await?.is_empty() {
        return Err(not_found().into());
    }
    let changed = ctx.db()?.query_opt("SELECT public.cloud_account_internal_set($1,$2) AS changed", &[Param::from(account_id), Param::from(internal)]).await?
        .and_then(|row| row.bool("changed")) == Some(true);
    let out = json!({ "accountId": account_id, "internal": internal, "changed": changed });
    if !changed {
        return Ok(kept(&ctx, out));
    }
    let state = |internal: bool| json!({ "internal": internal }).as_object().cloned();
    let mut line = ChangeLine::new("cloud-account", account_id.to_owned(), state(!internal), state(internal), Some(1), 2);
    line.sub_account = Place::Account;
    ctx.activity.change(line);
    Ok(out)
}
