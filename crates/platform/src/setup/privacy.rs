// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use madops_base::collate::locale_compare;
use madops_base::context::{BusinessEventInput, CallResult, Ctx, NestedCallOptions, kept};
use madops_base::db::{Param, database_now};
use madops_base::error::Error;
use madops_base::js::date_parse;
use madops_base::json::iso_ms;
use madops_base::kit::{ToolLink, tool_link_path};
use madops_base::record::asked::unseen_ids;
use madops_base::record::csv::to_csv;
use madops_base::record::state::{Taken, hold_records, lock_owner_change, take_again};
use madops_base::record::util::place_of;
use madops_base::record::{acting_user, db_of, forbidden, invalid, not_found, one, rows};
use madops_base::roles::BuiltInRole;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Calls, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, ToolScope, UndoBy, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use super::export_file;
use super::export_jobs::asked_by;
use super::exports::{DAY, status_of, step, stop};
use crate::store::{FindOptions, NewObject, PlatformObject, create, decide_operator_access, find, find_here, line_kind, list, list_all, save};
use crate::util::{EXAMPLE_ID, defaults, id, instant, platform_of, platform_tool, request_host, require_owner, require_user, role_here};
use madops_base::json::str_of as text;
use madops_base::json::strings;

pub const EXPORT: &str = "data-export";
pub const EXPORT_START: &str = "data-exports.start";
pub const EXPORT_STEP: &str = "data-exports.step";
const EXPORTS_SHOWN: usize = 10;
const EXPORT_PARTS: [&str; 7] = ["records", "files", "conversations", "recordings", "workflows", "sites", "settings"];

fn data_export() -> z::Schema {
    z::object([
        ("id", id()),
        ("subAccountId", id().nullable()),
        ("requestedBy", id()),
        ("status", z::enumeration(&["running", "ready", "failed", "expired"])),
        ("error", z::string().nullable()),
        ("fileUrl", z::string().nullable()),
        ("downloadUrl", z::string().nullable()),
        ("expiresAt", instant().nullable()),
        ("parts", z::array(z::string())),
        ("fileName", z::string().nullable()),
        ("csv", z::string().nullable()),
    ])
}

struct ExportFile {
    file_name: String,
    csv: String,
}

async fn at_host(ctx: &Ctx, path: String) -> Result<String, Error> {
    let host = request_host(ctx).await?.unwrap_or_default();
    Ok(if host.is_empty() { path } else { format!("https://{host}{path}") })
}

async fn page_url(ctx: &Ctx, id: &str, sub_account_id: Option<&str>, until: i64) -> Result<Option<String>, Error> {
    let Ok(key) = platform_of(ctx)?.key("tool-links") else { return Ok(None) };
    let input = Map::from_iter([("id".to_owned(), json!(id))]);
    let link = ToolLink { tool: "data-exports.get".into(), input, sub_account_id: sub_account_id.map(str::to_owned), expires_at: until as f64 };
    Ok(Some(at_host(ctx, tool_link_path(&key, &link)).await?))
}

async fn export_out(ctx: &Ctx, e: &PlatformObject) -> Result<Value, Error> {
    let status = status_of(e, ctx.now());
    let until = e.text("expiresAt").and_then(date_parse).filter(|_| status == "ready");
    let mut out = json!({
        "id": e.id,
        "subAccountId": e.sub_account_id,
        "requestedBy": e.get("requestedBy"),
        "status": status,
        "error": e.get("error"),
        "fileUrl": null,
        "downloadUrl": null,
        "expiresAt": e.get("expiresAt"),
        "parts": e.get("parts"),
        "fileName": null,
        "csv": null,
    });
    if let Some(until) = until {
        let of = match &e.sub_account_id {
            Some(sub) => one(db_of(ctx)?, "SELECT name FROM sub_accounts WHERE id = $1", &[Param::from(sub.as_str())]).await?,
            None => one(db_of(ctx)?, "SELECT name FROM accounts WHERE id = $1", &[Param::from(ctx.tenant.account_id.as_str())]).await?,
        };
        let name = format!("{} {}.zip", of.map(|row| row.string("name")).unwrap_or_default(), e.updated_at.chars().take(10).collect::<String>());
        out["fileUrl"] = json!(page_url(ctx, &e.id, e.sub_account_id.as_deref(), until).await?);
        out["downloadUrl"] = json!(at_host(ctx, export_file::path_of(&platform_of(ctx)?, &ctx.tenant.account_id, &e.id, &name, ctx.now())?).await?);
        out["fileName"] = json!(name);
    }
    Ok(out)
}

const LOG_EXPORT: &str = "activity-export";
const LOG_READ: &str = "activity-log.list";
const LOG_EXPORT_MAX: usize = 10_000;
const LOG_PAGE: i64 = 200;

fn json_cell(value: Option<&Value>) -> Value {
    match value {
        None | Some(Value::Null) => json!(""),
        Some(v) => json!(madops_base::json::stringify(v)),
    }
}

async fn log_file(ctx: &Ctx, e: &PlatformObject) -> Result<ExportFile, Error> {
    let header: Vec<Value> = ["At", "Sub-account", "Action", "By", "On behalf of", "Undo of", "Object", "Object id", "Before", "After"].iter().map(|h| json!(h)).collect();
    let mut out: Vec<Vec<Value>> = vec![header];
    let mut cursor: Option<String> = None;
    let mut entries = 0usize;
    let from = e.get("from").cloned().unwrap_or(Value::Null);
    let to = e.get("to").cloned().filter(|v| !v.is_null()).unwrap_or_else(|| json!(e.created_at));
    let whole = e.get("wholeAccount") == Some(&Value::Bool(true));
    loop {
        let mut input = Map::new();
        if !from.is_null() {
            input.insert("from".into(), from.clone());
        }
        input.insert("to".into(), to.clone());
        if whole {
            input.insert("wholeAccount".into(), json!(true));
        }
        input.insert("limit".into(), json!(LOG_PAGE));
        if let Some(cursor) = &cursor {
            input.insert("cursor".into(), json!(cursor));
        }
        let page = match ctx.tools().call(LOG_READ, Value::Object(input)).await? {
            CallResult::Ok { data, .. } => data,
            CallResult::Err(error) => return Err(error.into()),
        };
        let listed = page.get("entries").and_then(Value::as_array).cloned().unwrap_or_default();
        for entry in listed.iter().take(LOG_EXPORT_MAX - entries) {
            let text = |key: &str| entry.get(key).and_then(Value::as_str).unwrap_or("").to_owned();
            let principal = entry.get("principal").cloned().unwrap_or(Value::Null);
            let who = format!(
                "{}:{}",
                principal.get("kind").and_then(Value::as_str).unwrap_or("undefined"),
                principal.get("id").and_then(Value::as_str).unwrap_or("undefined")
            );
            let row = vec![json!(text("at")), json!(text("subAccountId")), json!(text("action")), json!(who), json!(text("onBehalfOf")), json!(text("undoOf"))];
            let lines = entry.get("lines").and_then(Value::as_array).cloned().unwrap_or_default();
            if lines.is_empty() {
                let mut whole_row = row.clone();
                whole_row.extend([json!(""), json!(""), json!(""), json!("")]);
                out.push(whole_row);
            }
            for line in &lines {
                let mut line_row = row.clone();
                line_row.push(line.get("recordKind").cloned().unwrap_or(Value::Null));
                line_row.push(line.get("recordId").cloned().unwrap_or(Value::Null));
                line_row.push(json_cell(line.get("before")));
                line_row.push(json_cell(line.get("after")));
                out.push(line_row);
            }
            entries += 1;
        }
        cursor = page.get("cursor").and_then(Value::as_str).map(str::to_owned);
        if cursor.is_none() || entries >= LOG_EXPORT_MAX {
            break;
        }
    }
    let day: String = e.created_at.chars().take(10).collect();
    Ok(ExportFile { file_name: format!("activity-log-{day}.csv"), csv: to_csv(&out) })
}

const ERASURE: &str = "erasure-request";
const ERASURE_DAYS: i64 = 30;
const SOURCES: [&str; 5] = ["portal", "phone", "email", "letter", "other"];

fn erasure_request() -> z::Schema {
    z::object([
        ("id", id()),
        ("contactId", id()),
        ("source", z::enumeration(&SOURCES)),
        ("status", z::enumeration(&["open", "completed", "declined"])),
        ("deadline", instant()),
        ("createdAt", instant()),
        ("closedAt", instant().nullable()),
        ("reason", z::string().nullable()),
    ])
}

fn erasure_out(r: &PlatformObject) -> Value {
    let field = |key: &str| r.get(key).cloned().unwrap_or(Value::Null);
    json!({
        "id": r.id,
        "contactId": field("contactId"),
        "source": field("source"),
        "status": field("status"),
        "deadline": field("deadline"),
        "createdAt": r.created_at,
        "closedAt": field("closedAt"),
        "reason": field("reason"),
    })
}

fn contact_of(r: &PlatformObject) -> String {
    r.text("contactId").unwrap_or("").to_owned()
}

async fn shown_requests(ctx: &Ctx, found: Vec<PlatformObject>) -> Result<Vec<PlatformObject>, Error> {
    let place = place_of(&ctx.tenant)?;
    let ids: Vec<String> = found.iter().map(contact_of).collect();
    let hidden = unseen_ids(ctx, &place, &ids).await?;
    Ok(found.into_iter().filter(|r| !hidden.contains(&contact_of(r))).collect())
}

async fn open_request(ctx: &Ctx, id: &str, closing: &str) -> Result<(PlatformObject, bool), Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    take_again(
        db,
        "The Contact on this request is changing. Try again.",
        || async {
            let Some(before) = find_here(ctx, ERASURE, id, false, false).await? else { return Err(not_found().into()) };
            if shown_requests(ctx, vec![before.clone()]).await?.is_empty() {
                return Err(not_found().into());
            }
            if before.text("status") == Some("open") {
                if closing == "completed" {
                    lock_owner_change(db, &place, &[contact_of(&before)]).await?;
                } else {
                    hold_records(db, &place, &[contact_of(&before)]).await?;
                }
            }
            let Some(request) = find_here(ctx, ERASURE, id, true, false).await? else { return Err(not_found().into()) };
            if contact_of(&request) != contact_of(&before) || request.get("status") != before.get("status") {
                return Ok(Taken::MovedSince);
            }
            if shown_requests(ctx, vec![request.clone()]).await?.is_empty() {
                return Err(not_found().into());
            }
            let status = request.text("status").unwrap_or("").to_owned();
            if status == closing {
                return Ok(Taken::Done((request, true)));
            }
            if status != "open" {
                return Err(invalid("id", format!("This request is already {status}.")).into());
            }
            Ok(Taken::Done((request, false)))
        },
        None,
    )
    .await
}

const OPERATOR: &str = "operator-access";

fn operator_access() -> z::Schema {
    z::object([
        ("id", id()),
        ("operatorId", z::string()),
        ("subAccountIds", z::array(id())),
        ("scope", z::enumeration(&["read", "read-write"])),
        ("status", z::enumeration(&["waiting", "approved", "declined", "revoked", "expired"])),
        ("expiresAt", instant()),
    ])
}

fn operator_status(o: &PlatformObject, now: i64) -> String {
    let status = o.text("status").unwrap_or("").to_owned();
    let expired = (status == "approved" || status == "waiting") && o.text("expiresAt").and_then(date_parse).is_some_and(|at| at <= now);
    if expired { "expired".into() } else { status }
}

fn operator_out(o: &PlatformObject, now: i64) -> Value {
    let field = |key: &str| o.get(key).cloned().unwrap_or(Value::Null);
    json!({
        "id": o.id,
        "operatorId": field("operatorId"),
        "subAccountIds": field("subAccountIds"),
        "scope": field("scope"),
        "status": operator_status(o, now),
        "expiresAt": field("expiresAt"),
    })
}

async fn now_of(ctx: &Ctx) -> Result<i64, Error> {
    Ok(database_now(db_of(ctx)?).await?)
}

async fn reach(ctx: &Ctx) -> Result<HashSet<String>, Error> {
    Ok(rows(db_of(ctx)?, "SELECT unnest(tenancy.sub_account_ids())::text AS id", &[]).await?.iter().map(|r| r.string("id")).collect())
}

fn owner_or_admin(role: Option<&madops_base::roles::Role>) -> bool {
    matches!(role.and_then(|r| r.built_in), Some(BuiltInRole::Owner | BuiltInRole::Admin))
}

async fn decidable(ctx: &Ctx, id: &str) -> Result<PlatformObject, Error> {
    let found = find(db_of(ctx)?, OPERATOR, id, FindOptions { lock: true, ..FindOptions::default() }).await?;
    let here = ctx.tenant.sub_account_id.as_deref();
    let placed = found.filter(|f| here.is_none() || f.sub_account_id.as_deref() == here || f.sub_account_id.is_none());
    let o = match placed {
        Some(o) => {
            let reached = reach(ctx).await?;
            strings(o.get("subAccountIds")).iter().all(|s| reached.contains(s)).then_some(o)
        }
        None => None,
    };
    let Some(o) = o else { return Err(not_found().into()) };
    if !owner_or_admin(role_here(ctx).await?.as_ref()) {
        return Err(forbidden("Only an Owner or Admin decides on Operator access.", None).into());
    }
    Ok(o)
}

async fn my_exports(ctx: &Ctx, me: &str) -> Result<Vec<PlatformObject>, Error> {
    let place = ctx.tenant.sub_account_id.as_deref().map_or(Param::Null, Param::from);
    list(db_of(ctx)?, EXPORT, "o.sub_account_id IS NOT DISTINCT FROM $2::uuid AND o.data->>'requestedBy' = $3", &[place, Param::from(me)]).await
}

async fn export_start(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_owner(&ctx).await?;
    let me = require_user(&ctx.tenant)?;
    db_of(&ctx)?.query("SELECT pg_advisory_xact_lock(hashtextextended('platform.data-export:' || $1, 0))", &[Param::from(me.as_str())]).await?;
    if let Some(running) = my_exports(&ctx, &me).await?.iter().find(|e| status_of(e, ctx.now()) == "running") {
        let mut data = Map::new();
        data.insert("exportId".into(), json!(running.id));
        ctx.activity.event(BusinessEventInput::new("data-exports.asked-again", data));
        return export_out(&ctx, running).await;
    }
    let data = json!({ "requestedBy": me, "parts": EXPORT_PARTS, "status": "running", "by": asked_by(&ctx) });
    let made = create(&ctx, NewObject { id: Some(ctx.activity.entry_id()), ..NewObject::new(EXPORT, data) }).await?;
    export_out(&ctx, &made).await
}

async fn export_step(input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_owner(&ctx).await?;
    let me = require_user(&ctx.tenant)?;
    let found = find_here(&ctx, EXPORT, text(&input, "id").unwrap_or(""), true, false).await?;
    let Some(export) = found.filter(|e| e.text("requestedBy") == Some(me.as_str())) else { return Err(not_found().into()) };
    if status_of(&export, ctx.now()) != "running" {
        return Ok(kept(&ctx, export_out(&ctx, &export).await?));
    }
    let after = match text(&input, "failed") {
        Some(reason) => stop(&ctx, &export, reason).await?,
        None => step(&ctx, &export).await?,
    };
    export_out(&ctx, &after).await
}

async fn export_list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_owner(&ctx).await?;
    let mut exports = Vec::new();
    for export in my_exports(&ctx, &require_user(&ctx.tenant)?).await?.iter().rev().take(EXPORTS_SHOWN) {
        exports.push(export_out(&ctx, export).await?);
    }
    Ok(json!({ "exports": exports }))
}

async fn export_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let me = require_user(&ctx.tenant)?;
    let id = text(&input, "id").unwrap_or("");
    let found = match find_here(&ctx, EXPORT, id, false, false).await? {
        Some(found) => Some(found),
        None => find_here(&ctx, LOG_EXPORT, id, false, false).await?,
    };
    let Some(found) = found.filter(|f| f.text("requestedBy") == Some(me.as_str())) else { return Err(not_found().into()) };
    if found.kind != LOG_EXPORT {
        require_owner(&ctx).await?;
        return export_out(&ctx, &found).await;
    }
    let until = date_parse(&found.created_at).map_or(0, |at| at + DAY);
    let open = ctx.now() <= until;
    let file = if open { Some(log_file(&ctx, &found).await?) } else { None };
    Ok(json!({
        "id": found.id,
        "subAccountId": found.sub_account_id,
        "requestedBy": found.get("requestedBy"),
        "status": if open { "ready" } else { "expired" },
        "error": null,
        "fileUrl": if open { page_url(&ctx, &found.id, found.sub_account_id.as_deref(), until).await? } else { None },
        "downloadUrl": null,
        "expiresAt": iso_ms(until),
        "parts": ["activity-log"],
        "fileName": file.as_ref().map(|file| &file.file_name),
        "csv": file.as_ref().map(|file| &file.csv),
    }))
}

async fn log_export(input: Value, ctx: Ctx) -> Result<Value, Error> {
    if let (Some(from), Some(to)) = (text(&input, "from"), text(&input, "to")) {
        if let (Some(f), Some(t)) = (date_parse(from), date_parse(to)) {
            if t < f {
                return Err(invalid("to", format!("{to} is before {from}.")).into());
            }
        }
    }
    let me = require_user(&ctx.tenant)?;
    let data = json!({
        "requestedBy": me,
        "from": input.get("from").cloned().unwrap_or(Value::Null),
        "to": input.get("to").cloned().unwrap_or(Value::Null),
        "wholeAccount": input.get("wholeAccount").cloned().unwrap_or(Value::Bool(false)),
    });
    let made = create(&ctx, NewObject::new(LOG_EXPORT, data)).await?;
    let until = date_parse(&made.created_at).map_or(0, |at| at + DAY);
    let url = page_url(&ctx, &made.id, made.sub_account_id.as_deref(), until).await?;
    Ok(json!({ "exportId": made.id, "status": "ready", "fileUrl": url }))
}

async fn erasure_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let contact_id = text(&input, "contactId").unwrap_or("").to_owned();
    if !ctx.tools().call("contacts.get", json!({ "id": contact_id })).await?.ok() {
        return Err(not_found().into());
    }
    let data = json!({
        "contactId": contact_id,
        "source": input.get("source").cloned().unwrap_or(Value::Null),
        "note": input.get("note").cloned().unwrap_or(Value::Null),
        "status": "open",
        "deadline": iso_ms(ctx.now() + ERASURE_DAYS * DAY),
        "closedAt": null,
        "reason": null,
    });
    Ok(erasure_out(&create(&ctx, NewObject::new(ERASURE, data)).await?))
}

async fn erasure_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = shown_requests(&ctx, list_all(db_of(&ctx)?, ERASURE).await?).await?;
    let wanted = text(&input, "status");
    let mut requests: Vec<&PlatformObject> = all.iter().filter(|r| wanted.is_none() || r.text("status") == wanted).collect();
    requests.sort_by(|a, b| locale_compare(a.text("deadline").unwrap_or(""), b.text("deadline").unwrap_or("")));
    Ok(json!({ "requests": requests.iter().map(|r| erasure_out(r)).collect::<Vec<_>>() }))
}

async fn erasure_complete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let (r, held) = open_request(&ctx, text(&input, "id").unwrap_or(""), "completed").await?;
    let role = role_here(&ctx).await?;
    let allowed = role.as_ref().is_some_and(|role| {
        matches!(role.built_in, Some(BuiltInRole::Owner | BuiltInRole::Admin)) || role.rights.as_ref().and_then(|r| r.get("settings")).is_some_and(|a| a.contains(&RoleAction::ManageSettings))
    });
    if !allowed {
        return Err(forbidden("Completing an erasure needs delete in Contacts and the right to manage settings.", None).into());
    }
    if held {
        return Ok(kept(&ctx, erasure_out(&r)));
    }
    if let CallResult::Err(error) = ctx.tools().call("contacts.erase", json!({ "id": contact_of(&r) })).await? {
        return Err(error.into());
    }
    let mut data = r.data_map();
    data.insert("status".into(), json!("completed"));
    data.insert("closedAt".into(), json!(iso_ms(ctx.now())));
    let closed = save(&ctx, &r, Value::Object(data)).await?;
    tell_who_logged(&ctx, &r.id).await?;
    Ok(erasure_out(&closed))
}

async fn tell_who_logged(ctx: &Ctx, request_id: &str) -> Result<(), Error> {
    let logged = rows(
        db_of(ctx)?,
        "SELECT coalesce(e.on_behalf_of, CASE WHEN e.principal_kind = 'user' THEN e.principal_id END) AS user_id FROM activity_log_lines l
           JOIN activity_log e ON e.account_id = l.account_id AND e.id = l.entry_id
          WHERE l.account_id = $1 AND l.sub_account_id IS NOT DISTINCT FROM $2::uuid AND l.record_kind = $3 AND l.record_id = $4::uuid AND l.before IS NULL
          ORDER BY e.at LIMIT 1",
        &[Param::from(ctx.tenant.account_id.as_str()), Param::from(ctx.tenant.sub_account_id.clone()), Param::from(line_kind(ERASURE)), Param::from(request_id)],
    )
    .await?;
    let Some(user) = logged.first().and_then(|r| r.str("user_id")) else { return Ok(()) };
    if acting_user(&ctx.tenant).as_deref() == Some(user.as_str()) {
        return Ok(());
    }
    let mut data = Map::new();
    data.insert("requestId".into(), json!(request_id));
    data.insert(
        "notify".into(),
        json!({
            "userIds": [user],
            "kind": "privacy.erasure-completed",
            "title": "An erasure request you logged is complete",
        }),
    );
    let mut event = BusinessEventInput::new("privacy.erasure-request.completed", data);
    event.record_kind = Some(ERASURE.into());
    event.record_id = Some(request_id.to_owned());
    ctx.activity.event(event);
    Ok(())
}

async fn erasure_decline(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let reason = text(&input, "reason").unwrap_or("").to_owned();
    if reason.is_empty() {
        return Err(invalid("reason", "Declining needs a reason.").into());
    }
    let (r, held) = open_request(&ctx, text(&input, "id").unwrap_or(""), "declined").await?;
    if held {
        return Ok(kept(&ctx, erasure_out(&r)));
    }
    let mut data = r.data_map();
    data.insert("status".into(), json!("declined"));
    data.insert("closedAt".into(), json!(iso_ms(ctx.now())));
    data.insert("reason".into(), json!(reason));
    let closed = save(&ctx, &r, Value::Object(data)).await?;
    let portal_listens = r.text("source") == Some("portal") && platform_of(&ctx)?.catalogue().iter().any(|tool| tool.on_events.contains(&"memberships.erasure.declined"));
    if portal_listens {
        let mut data = Map::new();
        data.insert("requestId".into(), json!(r.id));
        let mut event = BusinessEventInput::new("memberships.erasure.declined", data);
        event.record_kind = Some(ERASURE.into());
        event.record_id = Some(r.id.clone());
        ctx.activity.event(event);
        return Ok(erasure_out(&closed));
    }
    let body = format!("We could not erase your data: {reason}");
    ctx.tools()
        .call_with(
            "conversations.send",
            json!({ "contactId": contact_of(&r), "channel": "email", "subject": "Your request to erase your data", "body": body, "system": {} }),
            NestedCallOptions { key: Some(format!("erasure-decline:{}", r.id)), ..NestedCallOptions::default() },
        )
        .await?;
    Ok(erasure_out(&closed))
}

async fn operator_request(input: Value, ctx: Ctx) -> Result<Value, Error> {
    if ctx.tenant.principal.kind != PrincipalKind::Operator {
        return Err(forbidden("Only our own support staff (Operators) ask for access.", None).into());
    }
    let now = now_of(&ctx).await?;
    let hours = input.get("hours").and_then(Value::as_i64).unwrap_or(0);
    let data = json!({
        "operatorId": ctx.tenant.principal.id,
        "subAccountIds": input.get("subAccountIds").cloned().unwrap_or(Value::Null),
        "scope": input.get("scope").cloned().unwrap_or(Value::Null),
        "status": "waiting",
        "hours": hours,
        "reason": input.get("reason").cloned().unwrap_or(Value::Null),
        "expiresAt": iso_ms(now + hours * 3_600_000),
    });
    Ok(operator_out(&create(&ctx, NewObject::new(OPERATOR, data)).await?, now))
}

async fn operator_decide(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let o = decidable(&ctx, text(&input, "id").unwrap_or("")).await?;
    let status = if text(&input, "decision") == Some("approve") { "approved" } else { "declined" };
    let now = now_of(&ctx).await?;
    let shown = operator_out(&o, now);
    let current = operator_status(&o, now);
    if current == status {
        return Ok(kept(&ctx, shown));
    }
    if current != "waiting" {
        return Err(invalid("id", format!("This request is already {current}.")).into());
    }
    Ok(operator_out(&decide_operator_access(&ctx, &o, status).await?, now))
}

async fn operator_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    if !owner_or_admin(role_here(&ctx).await?.as_ref()) {
        return Err(forbidden("Only an Owner or Admin sees Operator access.", None).into());
    }
    let db = db_of(&ctx)?;
    let here = ctx.tenant.sub_account_id.clone();
    let reached = reach(&ctx).await?;
    let now = now_of(&ctx).await?;
    let wanted = text(&input, "status");
    let mut shown: Vec<Value> = list_all(db, OPERATOR)
        .await?
        .iter()
        .filter(|o| (here.is_none() || o.sub_account_id == here || o.sub_account_id.is_none()) && strings(o.get("subAccountIds")).iter().all(|id| reached.contains(id)))
        .map(|o| {
            let mut out = operator_out(o, now);
            if let Value::Object(map) = &mut out {
                map.insert("hours".into(), o.get("hours").cloned().unwrap_or(Value::Null));
                map.insert("reason".into(), o.get("reason").cloned().unwrap_or(Value::Null));
            }
            out
        })
        .filter(|o| wanted.is_none() || text(o, "status") == wanted)
        .collect();
    shown.reverse();
    let (waiting, rest): (Vec<Value>, Vec<Value>) = shown.into_iter().partition(|o| text(o, "status") == Some("waiting"));
    Ok(json!({ "requests": waiting.into_iter().chain(rest).collect::<Vec<_>>() }))
}

async fn operator_revoke(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let o = decidable(&ctx, text(&input, "id").unwrap_or("")).await?;
    let now = now_of(&ctx).await?;
    if matches!(o.text("status"), Some("revoked" | "declined")) {
        return Ok(kept(&ctx, operator_out(&o, now)));
    }
    let revoked = decide_operator_access(&ctx, &o, "revoked").await?;
    let mut data = Map::new();
    data.insert("accessId".into(), json!(o.id));
    ctx.activity.event(BusinessEventInput::new("operator-access.revoked", data));
    Ok(operator_out(&revoked, now))
}

pub fn tools() -> Vec<Tool> {
    let manage_access = Permission { module: "operator-access", action: RoleAction::ManageSettings };
    vec![
        platform_tool(Tool {
            name: EXPORT_START,
            title: "Export all of a Sub-account's data",
            description: "Prepares one archive of everything in this Sub-account (or, from Account scope, of every Sub-account in it): Records with their custom fields, conversations and payments as CSV files, files and recordings as they are, and workflows, sites and settings as they were built. Owners only. data-exports.get says when it is ready, and a notification does; the download works only for the person who asked, while they are an Owner, for 24 hours. What it leaves out is listed in its file Not included. While one is being prepared, starting again answers that one.",
            input: z::object([]),
            output: data_export(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Irreversible,
            sensitive: Some(Sensitivity::always(SensitiveKind::BulkExport)),
            permission: Permission { module: "settings", action: RoleAction::Export },
            examples: vec![json!({})],
            owner: true,
            handler: handler(export_start),
            ..defaults()
        }),
        platform_tool(Tool {
            name: EXPORT_STEP,
            calls: Some(Calls::Any),
            title: "Prepare a data export's next part",
            description: "An export's step, run as part of the data-exports.start that started it: the next part of its archive is written as whoever asked for it, with their rights as they are now. With failed (why a step could not run), the export ends and says so.",
            input: z::object([("id", id()), ("failed", z::string().max(2000).optional())]),
            output: data_export(),
            tables: vec!["platform_objects", "data_export_parts"],
            action_class: ActionClass::Irreversible,
            permission: Permission { module: "settings", action: RoleAction::Export },
            nested_in: Some(vec![EXPORT_START]),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            owner: true,
            handler: handler(export_step),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "data-exports.get",
            title: "Read a data export",
            description: "Reads your own data export, as an Owner: whether it is running, ready or failed (error says why), and once it is ready its archive (downloadUrl, a link that works for ten minutes; read again for a new one). An Activity log export's answer holds its file (fileName, csv): the entries activity-log.list shows you now, in the export's period, newest first, at most 10,000.",
            input: z::object([("id", id())]),
            output: data_export(),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "settings", action: RoleAction::View },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(export_get),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "data-exports.list",
            title: "List your data exports",
            description: "Your own latest data exports here, newest first, each as data-exports.get reads it. Owners only.",
            input: z::object([]),
            output: z::object([("exports", z::array(data_export()))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "settings", action: RoleAction::View },
            examples: vec![json!({})],
            owner: true,
            handler: handler(export_list),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "activity-log.export",
            title: "Export the Activity log",
            description: "Exports the Activity log here between two dates (from Account scope, wholeAccount covers every Sub-account in reach) as a CSV file for the person who asked: its link (fileUrl) opens data-exports.get, whose answer holds the file, the entries activity-log.list shows that person, up to the moment of the export when no end is given.",
            input: z::object([("from", instant().optional()), ("to", instant().optional()), ("wholeAccount", z::boolean().optional())]),
            output: z::object([("exportId", id()), ("status", z::enumeration(&["running", "ready"])), ("fileUrl", z::string().nullable())]),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Irreversible,
            sensitive: Some(Sensitivity::always(SensitiveKind::BulkExport)),
            permission: Permission { module: "settings", action: RoleAction::ManageSettings },
            examples: vec![json!({})],
            handler: handler(log_export),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "erasure-requests.create",
            title: "Log an erasure request",
            description: "Logs a person\u{2019}s request to have their data erased, however it came in. It shows in Needs attention with its legal deadline until it is completed or declined.",
            input: z::object([("contactId", id()), ("source", z::enumeration(&SOURCES)), ("note", z::string().optional())]),
            output: erasure_request(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Reversible,
            undo_by: UndoBy::Doer,
            scope: ToolScope::SubAccount,
            permission: Permission { module: "settings", action: RoleAction::ManageSettings },
            examples: vec![json!({ "contactId": EXAMPLE_ID, "source": "email" })],
            handler: handler(erasure_create),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "erasure-requests.list",
            title: "List erasure requests",
            description: "Lists erasure requests here, open first by deadline: those about Contacts your Role shows.",
            input: z::object([("status", z::enumeration(&["open", "completed", "declined"]).optional())]),
            output: z::object([("requests", z::array(erasure_request()))]),
            tables: vec![],
            action_class: ActionClass::Read,
            scope: ToolScope::SubAccount,
            permission: Permission { module: "settings", action: RoleAction::View },
            examples: vec![json!({})],
            handler: handler(erasure_list),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "erasure-requests.complete",
            title: "Complete an erasure request",
            description: "Erases the person's data (through contacts.erase) and closes the request. It cannot be undone, so an internal agent needs a person's approval.",
            input: z::object([("id", id())]),
            output: erasure_request(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Irreversible,
            scope: ToolScope::SubAccount,
            sensitive: Some(Sensitivity::always(SensitiveKind::Permanent)),
            permission: Permission { module: "contacts", action: RoleAction::Delete },
            includes: vec!["contacts.erase"],
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(erasure_complete),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "erasure-requests.decline",
            title: "Decline an erasure request",
            description: "Declines an erasure request, with the reason the law allows, such as records that must be kept, and emails the person that reason.",
            input: z::object([("id", id()), ("reason", z::string().trim().optional())]),
            output: erasure_request(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Irreversible,
            includes: vec!["conversations.send"],
            scope: ToolScope::SubAccount,
            permission: Permission { module: "settings", action: RoleAction::ManageSettings },
            examples: vec![json!({ "id": EXAMPLE_ID, "reason": "Invoices must be kept for seven years." })],
            handler: handler(erasure_decline),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "operator-access.request",
            title: "Ask for access to a customer's data",
            description: "An Operator asks for read or read-write access to chosen Sub-accounts for up to 72 hours, with a reason. The customer's Owner or Admin decides.",
            input: z::object([
                ("subAccountIds", z::array(id()).min(1)),
                ("scope", z::enumeration(&["read", "read-write"])),
                ("hours", z::number().int().min(1).max(72)),
                ("reason", z::string().min(1)),
            ]),
            output: operator_access(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Reversible,
            principals: vec![PrincipalKind::Operator, PrincipalKind::User],
            permission: Permission { module: "operator-access", action: RoleAction::Create },
            examples: vec![json!({ "subAccountIds": [EXAMPLE_ID], "scope": "read", "hours": 4, "reason": "Looking into a failed import." })],
            handler: handler(operator_request),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "operator-access.list",
            title: "List Operators' access requests",
            description: "Our Operators' requests for access to this Account's data, waiting ones first, then the newest: the Sub-accounts each names, read or read-write, for how long and why, and how it stands. An Owner or Admin sees those whose every Sub-account they reach, as they decide them.",
            input: z::object([("status", z::enumeration(&["waiting", "approved", "declined", "revoked", "expired"]).optional())]),
            output: z::object([("requests", z::array(operator_access().extend([("hours", z::number().int()), ("reason", z::string())])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            principals: vec![PrincipalKind::User],
            permission: manage_access,
            examples: vec![json!({})],
            handler: handler(operator_list),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "operator-access.decide",
            title: "Decide on an Operator's access",
            description: "Approves or declines an Operator's request. Approved access lasts the hours asked for and every action is logged in your Activity log.",
            input: z::object([("id", id()), ("decision", z::enumeration(&["approve", "decline"]))]),
            output: operator_access(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Irreversible,
            principals: vec![PrincipalKind::User],
            permission: manage_access,
            examples: vec![json!({ "id": EXAMPLE_ID, "decision": "approve" })],
            handler: handler(operator_decide),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "operator-access.revoke",
            ends_access: Some(("journaled", "operator-access.revoked")),
            title: "End an Operator's access",
            description: "Ends an Operator's access at once.",
            input: z::object([("id", id())]),
            output: operator_access(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Irreversible,
            principals: vec![PrincipalKind::User],
            permission: manage_access,
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(operator_revoke),
            ..defaults()
        }),
    ]
}
