// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;

use madops_base_core::clock::SharedClock;
use madops_base_core::context::{ChangeLine, CheckFor, CheckedFor, Ctx, Place, BusinessEventInput};
use madops_base_core::db::{Db, Param};
use madops_base_core::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base_core::json::{JsonObject, iso_ms};
use madops_base_core::tenant::{INTERNAL_AGENTS, PrincipalKind};
use madops_base_core::tool::{ActionClass, Calls, CopyRule, Permission, ROLE_ACTIONS, RoleAction, Tool, ToolScope, UndoRule, handler};
use madops_base_core::words::right_in_words;
use madops_base_roles::approval_reached;
use madops_base_schema as z;
use madops_base_shared::hidden_addresses::{UNSEEN_EMAIL, UNSEEN_PHONE, unseen_addresses};
use serde_json::{Map, Value, json};

use super::approval::{APPROVAL_DECIDED, APPROVAL_KIND, ApprovalRow, COLUMNS, STATUSES, approval_schema, as_record, find_approval, status_of, to_approval};
use super::as_seen::{ApprovalReader, approval_as_seen, sees_records_of};
use super::source::Shown;

const EXAMPLE_ID: &str = "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b";
const ASKED_LIST: &str = "records.asked.list";
const PEOPLE_LIST: &str = "approvals.people.list";
const DESCRIBE: &str = "approvals.describe";
const NAMES_SAID: usize = 3;
const RECORD_KEYS: [&str; 6] = ["id", "ids", "recordId", "recordIds", "contactId", "contactIds"];

fn readers() -> Vec<PrincipalKind> {
    let mut out = vec![PrincipalKind::User];
    out.extend(INTERNAL_AGENTS);
    out
}

fn not_copied() -> CopyRule {
    CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Approvals are requests for one call, not configuration.") }
}

fn not_found() -> Error {
    ToolError::new(ErrorCode::NotFound, "Not found.").into()
}

fn database(ctx: &Ctx) -> Result<Db, Error> {
    ctx.db.clone().ok_or_else(|| Error::other("approvals are kept in the database; run the tool layer with one"))
}

const ABOUT_CUSTOMERS: [&str; 8] = ["calendars", "calls", "contacts", "conversations", "email", "memberships", "payments", "sites"];

const SENT_TO: [&str; 3] = ["to", "cc", "bcc"];

fn reader_of(ctx: &Ctx, visibility: Option<madops_base_core::visibility::RecordVisibility>) -> ApprovalReader {
    ApprovalReader { principal_kind: ctx.tenant.principal.kind.as_str().to_owned(), principal_id: ctx.tenant.principal.id.clone(), visibility }
}

fn about_customers(approval: &JsonObject) -> bool {
    ABOUT_CUSTOMERS.contains(&approval.get("tool").and_then(Value::as_str).and_then(|tool| tool.split('.').next()).unwrap_or(""))
}

async fn hides_customers(ctx: &Ctx, approval: &JsonObject) -> Result<bool, Error> {
    let sub_account_id = approval.get("subAccountId").and_then(Value::as_str).map(str::to_owned);
    let view = CheckFor { permission: Some(("contacts".into(), RoleAction::View)), sub_account_id: Some(sub_account_id), ..CheckFor::default() };
    Ok(!filed_by_reader(ctx, approval) && !matches!(ctx.services.check_for(view).await?, CheckedFor::Allow(_)))
}

async fn seen_as(ctx: &Ctx, approval: &JsonObject, reader: &ApprovalReader) -> Result<JsonObject, Error> {
    if !hides_customers(ctx, approval).await? {
        return Ok(approval_as_seen(approval, reader));
    }
    let about = about_customers(approval);
    let mut reader = reader.clone();
    if about && let Some(visibility) = reader.visibility.as_mut() {
        visibility.hidden_fields.extend(["email", "emails", "phone", "phones", "address"].map(str::to_owned));
    }
    let mut seen = approval_as_seen(approval, &reader);
    if let Some(Value::String(reason)) = seen.get_mut("reason") {
        *reason = unseen_addresses(reason);
    }
    if let Some(input) = seen.get_mut("input") {
        hide_addresses(input, about, false);
    }
    Ok(seen)
}

pub async fn approval_logged_as(ctx: Ctx, snapshot: Value) -> Result<Value, Error> {
    match snapshot {
        Value::Object(approval) if hides_customers(&ctx, &approval).await? => Ok(Value::Object(seen_as(&ctx, &approval, &reader_of(&ctx, Some(ctx.visibility.clone()))).await?)),
        other => Ok(other),
    }
}

fn hide_addresses(value: &mut Value, about: bool, sends: bool) {
    match value {
        Value::String(text) => {
            let said = unseen_addresses(text);
            let day = text.len() == 10 && text.match_indices('-').map(|(at, _)| at).eq([4, 7]);
            let typed = !day && text.chars().filter(char::is_ascii_digit).count() > 6 && text.chars().all(|c| c.is_ascii_digit() || " +-().".contains(c));
            if sends && typed {
                *text = UNSEEN_PHONE.to_owned();
            } else if sends || (about && [UNSEEN_EMAIL, UNSEEN_PHONE].contains(&said.as_str())) {
                *text = said;
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|item| hide_addresses(item, about, sends)),
        Value::Object(map) => map.iter_mut().filter(|(key, _)| *key != "from").for_each(|(key, item)| hide_addresses(item, about, sends || SENT_TO.contains(&key.as_str()))),
        _ => {}
    }
}

async fn reader_in(ctx: &Ctx, sub_account_id: Option<String>) -> Result<ApprovalReader, Error> {
    if sub_account_id == ctx.tenant.sub_account_id {
        return Ok(reader_of(ctx, Some(ctx.visibility.clone())));
    }
    let decision = ctx
        .services
        .check_for(CheckFor { tool: Some("approvals.get".into()), permission: Some(("approvals".into(), RoleAction::View)), sub_account_id: Some(sub_account_id), ..CheckFor::default() })
        .await?;
    Ok(reader_of(ctx, match decision {
        CheckedFor::Allow(visibility) => Some(visibility),
        CheckedFor::Refused { .. } => None,
    }))
}

async fn seen(ctx: &Ctx, row: &ApprovalRow, at: i64, shown: &Shown, readers: &mut BTreeMap<Option<String>, ApprovalReader>) -> Result<JsonObject, Error> {
    let approval = to_approval(row, at, shown);
    let principal = &ctx.tenant.principal;
    if principal.kind.as_str() == row.principal_kind && principal.id == row.principal_id {
        return Ok(approval);
    }
    let reader = match readers.get(&row.sub_account_id) {
        Some(reader) => reader.clone(),
        None => {
            let reader = reader_in(ctx, row.sub_account_id.clone()).await?;
            readers.insert(row.sub_account_id.clone(), reader.clone());
            reader
        }
    };
    seen_as(ctx, &approval, &reader).await
}

fn record_ids_in(approval: &JsonObject) -> Vec<Value> {
    if approval.get("inputHidden") == Some(&Value::Bool(true)) {
        return Vec::new();
    }
    let Some(Value::Object(input)) = approval.get("input") else { return Vec::new() };
    let mut ids: Vec<Value> = Vec::new();
    for key in RECORD_KEYS {
        let given = match input.get(key) {
            Some(Value::Array(items)) => items.clone(),
            Some(one @ Value::String(_)) => vec![one.clone()],
            _ => Vec::new(),
        };
        for id in given {
            if id.as_str().is_some_and(super::approval::is_uuid_text) && !ids.contains(&id) && ids.len() < 500 {
                ids.push(id);
            }
        }
    }
    ids
}

async fn with_selections(ctx: &Ctx, approvals: Vec<JsonObject>) -> Vec<JsonObject> {
    if approvals.is_empty() {
        return approvals;
    }
    let ids: Vec<Value> = approvals.iter().map(|a| a.get("id").cloned().unwrap_or(Value::Null)).collect();
    let named: Vec<Value> = approvals
        .iter()
        .filter_map(|a| {
            let sub_account_id = a.get("subAccountId").and_then(Value::as_str)?;
            let records = record_ids_in(a);
            (!records.is_empty()).then(|| json!({ "approvalId": a.get("id"), "subAccountId": sub_account_id, "ids": records }))
        })
        .collect();
    let mut ask = json!({ "approvalIds": ids });
    if !named.is_empty() {
        ask["named"] = Value::Array(named);
    }
    let mut asked: Vec<Value> = Vec::new();
    if let Ok(result) = ctx.tools().call(ASKED_LIST, ask).await {
        if let Some(Value::Array(found)) = result.data().and_then(|d| d.get("asked")) {
            asked = found.clone();
        }
    }
    approvals
        .into_iter()
        .map(|mut approval| {
            let id = approval.get("id").cloned();
            let kept = asked.iter().find(|a| a.get("approvalId") == id.as_ref());
            match kept {
                None => {
                    approval.insert("selection".into(), Value::Null);
                }
                Some(kept) => {
                    let action = kept.get("action").cloned().unwrap_or(Value::Null);
                    let selection = json!({ "action": action, "count": kept.get("count").cloned().unwrap_or(Value::Null), "records": kept.get("records").cloned().unwrap_or(Value::Null) });
                    approval.insert("selection".into(), selection);
                    if let Value::String(action) = &action {
                        approval.insert("summary".into(), Value::String(format!("{action}.")));
                    }
                }
            }
            approval
        })
        .collect()
}

fn filed_by_reader(ctx: &Ctx, approval: &JsonObject) -> bool {
    let by = |key: &str| approval.get("requestedBy").and_then(|b| b.get(key)).and_then(Value::as_str);
    by("kind") == Some(ctx.tenant.principal.kind.as_str()) && by("id") == Some(ctx.tenant.principal.id.as_str())
}

fn named_in(found: Option<&Value>, list: &str, key: &str) -> BTreeMap<String, String> {
    found
        .and_then(|data| data.get(list))
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(|item| Some((item.get(key)?.as_str()?.to_owned(), item.get("name")?.as_str()?.to_owned()))).collect())
        .unwrap_or_default()
}

async fn with_people(ctx: &Ctx, mut approvals: Vec<JsonObject>) -> Vec<JsonObject> {
    let shown: Vec<usize> = (0..approvals.len()).filter(|at| !filed_by_reader(ctx, &approvals[*at])).collect();
    if shown.is_empty() {
        return approvals;
    }
    let text = |a: &JsonObject, key: &str| a.get(key).and_then(Value::as_str).filter(|id| super::approval::is_uuid_text(id)).map(str::to_owned);
    let by = |a: &JsonObject, key: &str| a.get("requestedBy").and_then(|b| b.get(key)).and_then(Value::as_str).map(str::to_owned);
    let mut grant_ids: Vec<String> = Vec::new();
    let mut user_ids: Vec<String> = Vec::new();
    for at in &shown {
        let a = &approvals[*at];
        let id = by(a, "id").filter(|id| super::approval::is_uuid_text(id));
        match by(a, "kind").as_deref() {
            Some("connected-assistant") => grant_ids.extend(id),
            Some("user") => user_ids.extend(id),
            _ => {}
        }
        user_ids.extend(text(a, "onBehalfOf"));
        user_ids.extend(text(a, "decidedBy"));
    }
    grant_ids.sort();
    grant_ids.dedup();
    user_ids.sort();
    user_ids.dedup();
    let found = ctx.tools().call(PEOPLE_LIST, json!({ "grantIds": grant_ids, "userIds": user_ids })).await.ok();
    let data = found.as_ref().and_then(|result| result.data());
    let assistants = named_in(data, "assistants", "grantId");
    let people = named_in(data, "people", "id");
    for at in shown {
        let a = &mut approvals[at];
        let kind = by(a, "kind");
        let id = by(a, "id").unwrap_or_default();
        let assistant = if kind.as_deref() == Some("connected-assistant") { assistants.get(&id).cloned() } else { None };
        let person = text(a, "onBehalfOf").or_else(|| (kind.as_deref() == Some("user")).then(|| id.clone())).and_then(|user| people.get(&user).cloned());
        let decider = text(a, "decidedBy").and_then(|user| people.get(&user).cloned());
        a.insert("requester".into(), json!({ "assistant": assistant, "person": person }));
        a.insert("decider".into(), json!(decider));
    }
    approvals
}

fn asked_of(approval: &JsonObject) -> Option<Value> {
    let selection = approval.get("selection")?;
    let action = selection.get("action")?.as_str()?;
    let names: Vec<&str> = selection.get("records").and_then(Value::as_array).into_iter().flatten().filter_map(|r| r.get("name")?.as_str()).collect();
    let all = selection.get("count").and_then(Value::as_u64) == Some(names.len() as u64);
    Some(json!({ "action": action, "names": if all && names.len() <= NAMES_SAID { names } else { Vec::new() } }))
}

async fn with_words(ctx: &Ctx, mut approvals: Vec<JsonObject>) -> Vec<JsonObject> {
    if approvals.is_empty() || ctx.tenant.principal.kind != PrincipalKind::User {
        return approvals;
    }
    let actions: Vec<Value> = approvals
        .iter()
        .map(|a| json!({ "key": a["id"], "tool": a["tool"], "input": a["input"], "subAccountId": a["subAccountId"], "amount": a["amount"], "asked": asked_of(a), "hidden": a["inputHidden"], "brief": a["status"] != "waiting" }))
        .collect();
    let found = ctx.tools().call(DESCRIBE, json!({ "actions": actions })).await.ok();
    let described = found.as_ref().and_then(|result| result.data()).and_then(|data| data.get("described")).and_then(Value::as_array).cloned().unwrap_or_default();
    for approval in &mut approvals {
        let Some(words) = described.iter().find(|d| d.get("key") == approval.get("id")) else { continue };
        approval.insert("summary".into(), words["summary"].clone());
        approval.insert("button".into(), words["button"].clone());
        approval.insert("note".into(), words["note"].clone());
        approval.insert("details".into(), words["details"].clone());
    }
    approvals
}

async fn reaches_named(db: &Db, row: &ApprovalRow) -> Result<bool, Error> {
    let found = db
        .query_opt(&format!("SELECT {} AS ok FROM approvals WHERE account_id = $1 AND id = $2", approval_reached()), &[Param::from(row.account_id.as_str()), Param::from(row.id.as_str())])
        .await?;
    Ok(found.and_then(|r| r.bool("ok")) == Some(true))
}

enum Taken {
    Reader(ApprovalReader),
    Lacks(String, String),
}

async fn may_take(ctx: &Ctx, row: &ApprovalRow) -> Result<Taken, Error> {
    let mut rights = vec![(row.module.clone(), row.action.clone())];
    if let Value::Array(more) = &row.rights {
        for right in more {
            rights.push((right.get("module").and_then(Value::as_str).unwrap_or_default().to_owned(), right.get("action").and_then(Value::as_str).unwrap_or_default().to_owned()));
        }
    }
    let mut reader: Option<ApprovalReader> = None;
    for (module, action) in rights {
        let known = ROLE_ACTIONS.into_iter().find(|known| known.as_str() == action);
        let decision = match known {
            None => None,
            Some(action) => Some(
                ctx.services
                    .check_for(CheckFor {
                        tool: Some(row.tool.clone()),
                        permission: Some((module.clone(), action)),
                        sub_account_id: Some(row.sub_account_id.clone()),
                        input: Some(row.input.clone()),
                        ..CheckFor::default()
                    })
                    .await?,
            ),
        };
        let Some(CheckedFor::Allow(visibility)) = decision else { return Ok(Taken::Lacks(module, action)) };
        if reader.is_none() {
            reader = Some(reader_of(ctx, Some(visibility)));
        }
    }
    Ok(match reader {
        Some(reader) => Taken::Reader(reader),
        None => Taken::Lacks(row.module.clone(), row.action.clone()),
    })
}

fn decision_word(decision: &str) -> &'static str {
    if decision == "approve" { "approved" } else { "rejected" }
}

pub struct ApprovalToolsOptions {
    pub clock: SharedClock,
    pub shown: Shown,
}

pub fn create_approval_tools(options: ApprovalToolsOptions) -> Vec<Tool> {
    let ApprovalToolsOptions { clock, shown } = options;
    let list_clock = clock.clone();
    let list_shown = shown.clone();
    let list = Tool {
        name: "approvals.list",
        title: "List approval requests",
        description: "Lists approval requests, newest first. A person sees every request where they work; an agent sees only the requests it filed.",
        input: z::object([
            ("status", z::enumeration(&STATUSES).optional().describe("Only requests in this state.")),
            ("cursor", z::uuid().optional().describe("The cursor from the previous page.")),
            ("limit", z::coerce_number().int().min(1).max(100).optional().describe("Requests per page; 50 when absent.")),
        ]),
        output: z::object([("approvals", z::array(approval_schema())), ("cursor", z::string().nullable())]),
        scope: ToolScope::Either,
        tables: Vec::new(),
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        caps: BTreeMap::from([("limit", 100)]),
        spends: None,
        permission: Permission { module: "approvals", action: RoleAction::View },
        principals: readers(),
        sensitive: None,
        consent: false,
        copy: not_copied(),
        includes: vec![ASKED_LIST, PEOPLE_LIST],
        calls: Some(Calls::Only(vec![DESCRIBE])),
        examples: vec![json!({}), json!({ "status": "waiting", "limit": 20 })],
        handler: handler(move |input, ctx| {
            let clock = list_clock.clone();
            let shown = list_shown.clone();
            async move {
                let db = database(&ctx)?;
                let at = clock.now();
                let limit = input.get("limit").and_then(Value::as_i64).unwrap_or(50);
                let mut params: Vec<Param> = vec![Param::from(ctx.tenant.account_id.as_str())];
                let mut param = |value: Param| {
                    params.push(value);
                    format!("${}", params.len())
                };
                let mut wheres = vec!["account_id = $1".to_owned()];
                match input.get("status").and_then(Value::as_str) {
                    None => {}
                    Some("expired") => wheres.push(format!("status IN ('waiting', 'approved') AND expires_at <= {}", param(Param::Text(iso_ms(at))))),
                    Some(status @ ("waiting" | "approved")) => {
                        let s = param(Param::from(status));
                        let t = param(Param::Text(iso_ms(at)));
                        wheres.push(format!("status = {s} AND expires_at > {t}"));
                        if status == "waiting" {
                            wheres.push("(sub_account_id IS NULL OR tenancy.sub_account_live(account_id, sub_account_id))".into());
                        }
                    }
                    Some(status) => wheres.push(format!("status = {}", param(Param::from(status)))),
                }
                wheres.push(approval_reached());
                if let Some(cursor) = input.get("cursor").and_then(Value::as_str) {
                    wheres.push(format!("id < {}", param(Param::from(cursor))));
                }
                let limit_at = param(Param::from(limit + 1));
                let sql = format!("SELECT {COLUMNS} FROM approvals WHERE {} ORDER BY id DESC LIMIT {limit_at}", wheres.join(" AND "));
                let rows: Vec<ApprovalRow> = db.query(&sql, &params).await?.iter().map(ApprovalRow::from_row).collect();
                let page: Vec<&ApprovalRow> = rows.iter().take(limit as usize).collect();
                let mut readers = BTreeMap::new();
                let mut approvals = Vec::with_capacity(page.len());
                for row in &page {
                    approvals.push(seen(&ctx, row, at, &shown, &mut readers).await?);
                }
                let cursor = if rows.len() as i64 > limit { page.last().map(|r| Value::String(r.id.clone())).unwrap_or(Value::Null) } else { Value::Null };
                let approvals = with_people(&ctx, with_selections(&ctx, approvals).await).await;
                let approvals: Vec<Value> = with_words(&ctx, approvals).await.into_iter().map(Value::Object).collect();
                Ok(json!({ "approvals": approvals, "cursor": cursor }))
            }
        }),
        ..Tool::default()
    };

    let get_clock = clock.clone();
    let get_shown = shown.clone();
    let get = Tool {
        name: "approvals.get",
        title: "Get an approval request",
        description: "Gets one approval request by its id. An agent polls the request it got until a person decides, then calls its action again with the approval id.",
        input: z::object([("id", z::uuid().describe("The approval id."))]),
        output: approval_schema(),
        scope: ToolScope::Either,
        tables: Vec::new(),
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        caps: BTreeMap::new(),
        spends: None,
        permission: Permission { module: "approvals", action: RoleAction::View },
        principals: readers(),
        sensitive: None,
        consent: false,
        copy: not_copied(),
        includes: vec![ASKED_LIST, PEOPLE_LIST],
        calls: Some(Calls::Only(vec![DESCRIBE])),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(move |input, ctx| {
            let clock = get_clock.clone();
            let shown = get_shown.clone();
            async move {
                let id = input.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
                let db = database(&ctx)?;
                let Some(row) = find_approval(&db, &ctx.tenant.account_id, &id, false).await? else { return Err(not_found()) };
                let own = row.principal_kind == ctx.tenant.principal.kind.as_str() && row.principal_id == ctx.tenant.principal.id;
                if !own && !reaches_named(&db, &row).await? {
                    return Err(not_found());
                }
                let mut readers = BTreeMap::new();
                let approval = seen(&ctx, &row, clock.now(), &shown, &mut readers).await?;
                let approval = with_people(&ctx, with_selections(&ctx, vec![approval]).await).await;
                let approval = with_words(&ctx, approval).await.into_iter().next().ok_or_else(not_found)?;
                Ok(Value::Object(approval))
            }
        }),
        ..Tool::default()
    };

    let decide_clock = clock;
    let decide = Tool {
        name: "approvals.decide",
        title: "Approve or reject a request",
        description: "Approves or rejects an agent\u{2019}s request to take one exact action. Only a person decides, and only one whose Role allows that action and who reaches every Sub-account it acts on; no one decides their own request, and a request is decided once: the same decision again changes nothing, another one is refused.",
        input: z::object([
            ("id", z::uuid().describe("The approval id.")),
            ("decision", z::enumeration(&["approve", "reject"]).describe("approve lets the agent make exactly this call once; reject refuses it.")),
            ("reason", z::string().trim().min(1).max(1000).optional().describe("Why, in a few words; the agent sees it.")),
        ]),
        output: approval_schema(),
        scope: ToolScope::Either,
        tables: vec!["approvals"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A decision is final. A rejected agent can ask again; an approval that is no longer wanted can be left to expire."),
        caps: BTreeMap::new(),
        spends: None,
        permission: Permission { module: "approvals", action: RoleAction::Edit },
        principals: vec![PrincipalKind::User],
        sensitive: None,
        consent: false,
        copy: not_copied(),
        examples: vec![json!({ "id": EXAMPLE_ID, "decision": "approve" }), json!({ "id": EXAMPLE_ID, "decision": "reject", "reason": "Not this week." })],
        handler: handler(move |input, ctx| {
            let clock = decide_clock.clone();
            let shown = shown.clone();
            async move {
                let db = database(&ctx)?;
                let at = clock.now();
                let id = input.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
                let decision = input.get("decision").and_then(Value::as_str).unwrap_or_default().to_owned();
                let reason = input.get("reason").and_then(Value::as_str).map(str::to_owned);
                let Some(row) = find_approval(&db, &ctx.tenant.account_id, &id, true).await? else { return Err(not_found()) };
                let reader = reader_in(&ctx, row.sub_account_id.clone()).await?;
                if !sees_records_of(&to_approval(&row, at, &shown), reader.visibility.as_ref()) {
                    return Err(not_found());
                }
                if ctx.through_code.is_some() {
                    return Err(ToolError::forbidden("Only a person decides a request, in the app; code an Account added never does.").into());
                }
                if row.principal_kind == ctx.tenant.principal.kind.as_str() && row.principal_id == ctx.tenant.principal.id && row.through.is_none() {
                    return Err(ToolError::forbidden("No one decides their own request.").into());
                }
                let decider = match may_take(&ctx, &row).await? {
                    Taken::Lacks(module, action) => {
                        return Err(ToolError::forbidden(format!("Your Role does not allow you to {} here, so you cannot decide whether an agent may.", right_in_words(&module, &action))).into());
                    }
                    Taken::Reader(reader) => reader,
                };
                if !reaches_named(&db, &row).await? {
                    return Err(not_found());
                }
                let status = status_of(&row, at);
                if status == decision_word(&decision) {
                    ctx.activity.keep();
                    return Ok(Value::Object(seen_as(&ctx, &to_approval(&row, at, &shown), &decider).await?));
                }
                if status != "waiting" {
                    let expired = status == "expired";
                    let message = if expired { "This request expired before anyone decided it. The agent can ask again.".to_owned() } else { format!("This request was already {status}.") };
                    let field = if expired { "Expired.".to_owned() } else { format!("Already {status}.") };
                    return Err(ToolError::invalid(message).with_fields(vec![FieldProblem { path: "id".into(), message: field }]).into());
                }
                let sql = format!(
                    "UPDATE approvals SET status = $3, decided_by = $4, decided_at = $5, decision_reason = $6, version = version + 1
         WHERE account_id = $1 AND id = $2 AND status = 'waiting'
         RETURNING {COLUMNS}"
                );
                let updated = db
                    .query_opt(
                        &sql,
                        &[
                            Param::from(row.account_id.as_str()),
                            Param::from(row.id.as_str()),
                            Param::from(decision_word(&decision)),
                            Param::from(ctx.tenant.principal.id.as_str()),
                            Param::Text(iso_ms(at)),
                            Param::from(reason),
                        ],
                    )
                    .await?;
                let Some(updated) = updated else { return Err(Error::other("approvals: the locked request changed under its lock")) };
                let after = ApprovalRow::from_row(&updated);
                ctx.activity.change(ChangeLine {
                    sub_account: Place::of(after.sub_account_id.clone()),
                    ..ChangeLine::new(APPROVAL_KIND, after.id.clone(), Some(as_record(&row, &shown)), Some(as_record(&after, &shown)), Some(row.version_number()), after.version_number())
                });
                let mut data = Map::new();
                data.insert("approvalId".into(), json!(after.id));
                data.insert("decision".into(), json!(decision));
                data.insert("tool".into(), json!(after.tool));
                data.insert("principalKind".into(), json!(after.principal_kind));
                data.insert("principalId".into(), json!(after.principal_id));
                ctx.activity.event(BusinessEventInput {
                    sub_account: Place::of(after.sub_account_id.clone()),
                    record_kind: Some(APPROVAL_KIND.into()),
                    record_id: Some(after.id.clone()),
                    ..BusinessEventInput::new(APPROVAL_DECIDED, data)
                });
                Ok(Value::Object(seen_as(&ctx, &to_approval(&after, at, &shown), &decider).await?))
            }
        }),
        ..Tool::default()
    };
    vec![list, get, decide]
}
