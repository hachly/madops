// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use madops_base::cloud::{self, GET, LIST, Page, STUCK};
use madops_base::context::Ctx;
use madops_base::db::{Param, Row};
use madops_base::error::Error;
use madops_base::json::parse_instant_ms;
use madops_base::record::{EXAMPLE_ID, not_found};
use madops_base::tool::{Tool, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use super::{setup, text};
use crate::shapes::{id, instant, money};

const DAY: i64 = 86_400_000;
const KINDS: [&str; 2] = ["agency", "single-business"];
const BILLING: [&str; 5] = ["none", "trialing", "active", "past_due", "ended"];
const REASONS: [&str; 3] = ["missing-setup", "disconnected", "inactive"];

fn count() -> Schema {
    z::number().int().min(0)
}

fn account() -> Schema {
    z::object([
        ("id", id()), ("name", z::string()), ("kind", z::enumeration(&KINDS)), ("ownerEmails", z::array(z::string())),
        ("createdAt", instant()), ("createdBy", z::enumeration(&["signup", "operator", "first-run"]).nullable()),
        ("closedAt", instant().nullable()), ("suspended", z::boolean()), ("subAccountCount", count()),
        ("planId", z::string().nullable()), ("planName", z::string().nullable()), ("billingStatus", z::enumeration(&BILLING)),
        ("trialEndsAt", instant().nullable()), ("lastActivityAt", instant().nullable()),
        ("spentThisMonth", money()), ("walletBalance", money()),
    ])
}

fn sub_account() -> Schema {
    let connections = setup::GOOGLE.iter().chain(&setup::META).map(|key| (*key, z::boolean().nullable()));
    z::object([
        ("id", id()), ("createdAt", instant()), ("pausedAt", instant().nullable()),
        ("setup", z::object(setup::STEPS.map(|step| (step, z::boolean())))),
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
            description: "Use this to list customer Accounts by ID, including closed Accounts. Staff Operators only. Active Owner emails, subscription, USD Wallet balance and net spend since the start of the UTC month. inactiveDays uses the last action by a User or an assistant acting for one or creation when none is retained. A null lastActivityAt means no known activity.",
            input: cloud::page_input(vec![
                ("kind", z::enumeration(&KINDS).optional()), ("planId", z::string().regex("^[a-zA-Z0-9_-]{1,100}$", None).optional()),
                ("billingStatus", z::enumeration(&BILLING).optional()), ("inactiveDays", inactivity.clone()),
            ]),
            output: cloud::page_output(vec![("accounts", z::array(account()))]),
            examples: vec![json!({}), json!({"billingStatus":"trialing","limit":20})],
            handler: handler(list),
            ..cloud::operator()
        },
        Tool {
            name: GET,
            title: "Read a Cloud Account",
            description: "Use this to review one Account and page through its Sub-accounts by ID. Staff Operators only. Setup comes from live checks. A connection is true if healthy, false if disconnected and null if absent. Published Workflows include paused ones. User action and failed send counts cover the last days (default 7). Activity is what Users do, themselves or through an assistant; it excludes support and automated work.",
            input: cloud::page_input(vec![("accountId", id()), ("days", z::coerce_number().int().min(1).max(90).optional())]),
            output: cloud::page_output(vec![("account", account()), ("subAccounts", z::array(sub_account()))]),
            examples: vec![json!({"accountId": EXAMPLE_ID})],
            handler: handler(get),
            ..cloud::operator()
        },
        Tool {
            name: STUCK,
            title: "Find Cloud Sub-accounts needing help",
            description: "Use this to find open, unpaused Sub-accounts with missing setup or disconnected integrations. Staff Operators only. afterDays requires at least that many full days since creation. inactiveDays selects inactive Sub-accounts even if setup is complete. Filters combine. A null lastActivityAt means no retained User activity.",
            input: cloud::page_input(vec![("missingStep", step.clone().optional()), ("afterDays", z::coerce_number().int().min(0).max(36500).optional()), ("inactiveDays", inactivity)]),
            output: cloud::page_output(vec![("subAccounts", z::array(z::object([
                ("id", id()), ("accountId", id()), ("ageDays", count()), ("lastActivityAt", instant().nullable()),
                ("missingSteps", z::array(step)), ("reasons", z::array(z::enumeration(&REASONS))),
            ])))]),
            examples: vec![json!({"missingStep":"calendar","afterDays":7})],
            handler: handler(stuck),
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

async fn enrich(ctx: &Ctx, items: &mut [Value], subs: bool, days: i64) -> Result<(), Error> {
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

fn details(row: &Value) -> Value {
    let connections: serde_json::Map<String, Value> = setup::GOOGLE.iter().chain(&setup::META).map(|k| ((*k).to_owned(), row[*k].clone())).collect();
    json!({
        "id": row["id"], "createdAt": row["createdAt"], "pausedAt": row["pausedAt"], "lastActivityAt": row["lastActivityAt"],
        "activityCounts": { "userActions": row["recent"] }, "failedSends": number(row,"failedMessages") + number(row,"failedEmails"),
        "pendingA2p": row["pendingA2p"], "pausedWorkflows": row["pausedWorkflows"], "setup": setup::milestones(row),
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

async fn scan(ctx: &Ctx, input: &Value, page: &Page, mode: &str) -> Result<Vec<Value>, Error> {
    let mut after = page.after.clone();
    let mut result = Vec::new();
    let days = input["days"].as_i64().unwrap_or(7);
    while result.len() <= page.limit {
        let take = if mode == STUCK || ["planId","billingStatus","inactiveDays"].iter().any(|key| input.get(key).is_some()) {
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
        enrich(ctx, &mut rows, mode != LIST, days).await?;
        for mut row in rows {
            if elapsed(page, &row, "lastActivityAt") < number(input, "inactiveDays") {
                continue;
            }
            match mode {
                LIST => {
                    if ["planId","billingStatus"].iter().any(|key| input.get(key).is_some_and(|filter| filter != &row[key])) {
                        continue;
                    }
                    summary(&mut row)?;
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
    let mut account = accounts(&ctx, text(&input, "accountId"), None, None, 1).await?.first().ok_or_else(not_found)?.to_json();
    enrich(&ctx, std::slice::from_mut(&mut account), false, 7).await?;
    summary(&mut account)?;
    let mut answer = page.answer("subAccounts", scan(&ctx, &input, &page, GET).await?);
    answer["account"] = account;
    Ok(answer)
}

async fn stuck(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let page = Page::new(&ctx, STUCK, &input).await?;
    Ok(page.answer("subAccounts", scan(&ctx, &input, &page, STUCK).await?))
}
