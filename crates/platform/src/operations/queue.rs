// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::Request;
use madops_base::context::{CallResult, ChangeLine, Ctx, OutsideAgain, OutsideOptions, Place};
use madops_base::db::Param;
use madops_base::error::{Error, ToolError};
use madops_base::json::{iso_ms, js_number};
use madops_base::kit::work_apps;
use madops_base::record::{db_of, forbidden, invalid, not_found, one};
use madops_base::runtime::CallOptions;
use madops_base::seams::engine::{OperationsFilter, OperationsKind, operations_queue};
use madops_base::shared::log::logged_path;
use madops_base::tenant::{OPERATOR_DUTY_PREFIX, PrincipalKind, TenantContext, operator_on_duty};
use madops_base::tool::{ActionClass, Permission, RoleAction, Surface, Tool, ToolScope, UndoRule, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::util::{EXAMPLE_ID, defaults, id, instant, migrator, platform_of, platform_tool};
use madops_base::json::str_of as text;

const KINDS: [&str; 6] = ["unknown-outcome", "failed-send", "paused-sender", "job", "duty", "failed-event"];
const DUTY_TOOLS: [&str; 3] = ["memberships.posts.hide", "a2p-brands.requests.decide", "sender-names.registrations.decide"];
const DUTY_RUN: &str = "operations.duties.run";
const CLAIM_SECONDS: i64 = 120;
const INBOUND: [&str; 4] = ["received", "processed", "rejected", "failed"];
const TIMED: [&str; 4] = ["stripe-signature", "telnyx-timestamp", "x-zm-request-timestamp", "webhook-timestamp"];

fn operations_item() -> z::Schema {
    z::object([
        ("id", id()),
        ("kind", z::enumeration(&KINDS)),
        ("subAccountId", id().nullable()),
        ("channel", z::string()),
        ("messageId", id().nullable()),
        ("stepId", z::string().nullable()),
        ("providerRef", z::string().nullable()),
        ("providerStatus", z::string().nullable()),
        ("amount", z::object([("amountMicros", z::number().int()), ("currency", z::string())]).nullable()),
        ("since", instant()),
        ("duty", z::object([("tool", z::string()), ("objectId", id()), ("title", z::string())]).nullable()),
    ])
}

fn kind_of(text: &str) -> Option<OperationsKind> {
    serde_json::from_value(json!(text)).ok()
}

fn js_number_of(text: &str) -> f64 {
    let trimmed = crate::util::js_trim(text);
    if trimmed.is_empty() {
        return 0.0;
    }
    trimmed.parse::<f64>().unwrap_or(f64::NAN)
}

fn record_or_empty(value: Option<&Value>) -> Value {
    match value {
        Some(found @ (Value::Object(_) | Value::Array(_))) => found.clone(),
        _ => json!({}),
    }
}

async fn queue_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    if ctx.tenant.principal.kind != PrincipalKind::Operator {
        return Err(forbidden("Only our own support staff (Operators) open the operations queue.", None).into());
    }
    let m = migrator(&platform_of(&ctx)?).await?;
    let filter = OperationsFilter {
        account_id: ctx.tenant.account_id.clone(),
        kind: text(&input, "kind").and_then(kind_of),
        sub_account_id: text(&input, "subAccountId").map(str::to_owned),
        now_ms: Some(ctx.now()),
    };
    let items = operations_queue(&m, &filter).await?;
    let asked = text(&input, "cursor").map_or(0.0, js_number_of);
    let offset = if asked.is_nan() { 0.0 } else { asked.max(0.0) };
    let limit = input.get("limit").and_then(Value::as_f64).unwrap_or(50.0);
    let start = (offset.trunc() as usize).min(items.len());
    let end = ((offset + limit).trunc() as usize).min(items.len()).max(start);
    let shown: Vec<Value> = items[start..end]
        .iter()
        .map(|item| {
            let mut out = serde_json::to_value(item).unwrap_or(Value::Null);
            if let Value::Object(map) = &mut out {
                if map.get("duty").is_none_or(Value::is_null) {
                    map.insert("duty".into(), Value::Null);
                }
            }
            out
        })
        .collect();
    let next = offset + limit;
    let cursor = if next < items.len() as f64 { Value::String(js_number(next)) } else { Value::Null };
    Ok(json!({ "items": shown, "cursor": cursor }))
}

async fn duty_do(input: Value, ctx: Ctx) -> Result<Value, Error> {
    if ctx.tenant.principal.kind != PrincipalKind::Operator {
        return Err(forbidden("Only our own support staff (Operators) do duties from the operations queue.", None).into());
    }
    let operator_id = ctx.tenant.principal.id.clone();
    let platform = platform_of(&ctx)?;
    let account_id = ctx.tenant.account_id.clone();
    let item_id = text(&input, "itemId").unwrap_or("").to_owned();
    let m = migrator(&platform).await?;
    let taken = m
        .query(
            "UPDATE operator_duties SET claimed_at = now(), claimed_by = $3
          WHERE account_id = $1 AND id = $2 AND done_at IS NULL AND closed_at IS NULL
            AND (claimed_at IS NULL OR claimed_at < now() - make_interval(secs => $4))
          RETURNING sub_account_id::text, tool",
            &[Param::from(account_id.as_str()), Param::from(item_id.as_str()), Param::from(operator_id.as_str()), Param::from(CLAIM_SECONDS)],
        )
        .await?;
    let Some(duty) = taken.first() else {
        let found = m
            .query(
                "SELECT CASE WHEN done_at IS NOT NULL THEN 'done' WHEN closed_at IS NOT NULL THEN 'closed' ELSE 'taken' END AS state FROM operator_duties WHERE account_id = $1 AND id = $2",
                &[Param::from(account_id.as_str()), Param::from(item_id.as_str())],
            )
            .await?;
        let Some(state) = found.first().map(|r| r.string("state")) else { return Err(not_found().into()) };
        let message = match state.as_str() {
            "done" => "This duty was done already; it is not done again.",
            "closed" => "The business dealt with this already, so the duty is closed.",
            _ => "Another Operator is doing this duty now.",
        };
        return Err(invalid("itemId", message).into());
    };
    let sub_account_id = duty.string("sub_account_id");
    let tool = duty.string("tool");
    let tenant: TenantContext = serde_json::from_value(json!({
        "accountId": account_id,
        "subAccountId": sub_account_id,
        "principal": { "kind": "system", "id": format!("{OPERATOR_DUTY_PREFIX}{operator_id}") },
        "permissionVersion": 1,
        "limitedTo": { "tools": [DUTY_RUN], "object": item_id },
    }))
    .map_err(|e| Error::other(e.to_string()))?;
    let run_item = item_id.clone();
    let ran = ctx
        .services
        .outside(
            Box::new(move |_| {
                Box::pin(async move {
                    let mut call = CallOptions::new(tenant, Surface::Workflow);
                    call.operation_id = Some(json!(format!("operator-duty:{run_item}")));
                    Ok(platform.runtime().run(DUTY_RUN, json!({ "itemId": run_item }), call).await.to_json())
                })
            }),
            Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::KeptAnswers) }),
        )
        .await?;
    if ran.get("ok") != Some(&Value::Bool(true)) {
        m.execute(
            "UPDATE operator_duties SET claimed_at = NULL, claimed_by = NULL WHERE account_id = $1 AND id = $2 AND claimed_by = $3 AND done_at IS NULL",
            &[Param::from(account_id.as_str()), Param::from(item_id.as_str()), Param::from(operator_id.as_str())],
        )
        .await?;
        let error: ToolError = serde_json::from_value(ran.get("error").cloned().unwrap_or(Value::Null)).map_err(|e| Error::other(e.to_string()))?;
        return Err(error.into());
    }
    m.execute(
        "UPDATE operator_duties SET done_at = now(), done_by = $3 WHERE account_id = $1 AND id = $2 AND done_at IS NULL",
        &[Param::from(account_id.as_str()), Param::from(item_id.as_str()), Param::from(operator_id.as_str())],
    )
    .await?;
    let mut before = Map::new();
    before.insert("done".into(), json!(false));
    let mut after = Map::new();
    after.insert("done".into(), json!(true));
    after.insert("subAccountId".into(), json!(sub_account_id));
    after.insert("tool".into(), json!(tool));
    ctx.activity.change(ChangeLine::new("operator-duty", item_id.clone(), Some(before), Some(after), Some(1), 2));
    let answer = ran.get("data").and_then(|d| d.get("result"));
    Ok(json!({ "itemId": item_id, "subAccountId": sub_account_id, "tool": tool, "result": record_or_empty(answer) }))
}

async fn duty_run(input: Value, ctx: Ctx) -> Result<Value, Error> {
    if operator_on_duty(&ctx.tenant.principal).is_none() {
        return Err(not_found().into());
    }
    let duty = one(
        db_of(&ctx)?,
        "SELECT tool, input FROM operator_duties WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND done_at IS NULL AND closed_at IS NULL",
        &[Param::from(ctx.tenant.sub_account_id.as_deref()), Param::from(ctx.tenant.account_id.as_str()), Param::from(text(&input, "itemId").unwrap_or(""))],
    )
    .await?;
    let Some(duty) = duty.filter(|d| DUTY_TOOLS.contains(&d.string("tool").as_str())) else { return Err(not_found().into()) };
    match ctx.tools().call(&duty.string("tool"), duty.value("input")).await? {
        CallResult::Err(error) => Err(error.into()),
        CallResult::Ok { data, .. } => Ok(json!({ "result": record_or_empty(Some(&data)) })),
    }
}

async fn inbound_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let m = migrator(&platform_of(&ctx)?).await?;
    let limit = input.get("limit").and_then(Value::as_f64).unwrap_or(50.0);
    let found = m
        .query(
            "SELECT id::text, received_at, path, status, response_status FROM inbound_requests WHERE status = $1 ORDER BY received_at DESC LIMIT $2",
            &[Param::from(text(&input, "status").unwrap_or("")), Param::from(limit)],
        )
        .await?;
    let items: Vec<Value> = found
        .iter()
        .map(|r| json!({ "id": r.string("id"), "receivedAt": r.ms("received_at").map(iso_ms), "path": logged_path(&r.string("path")), "status": r.string("status"), "responseStatus": r.i64("response_status") }))
        .collect();
    Ok(json!({ "items": items }))
}

async fn inbound_replay(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let id = text(&input, "id").unwrap_or("");
    let platform = platform_of(&ctx)?;
    let m = migrator(&platform).await?;
    let found = m.query("SELECT method, host, path, headers, body, status FROM inbound_requests WHERE id = $1", &[Param::from(id)]).await?;
    let Some(kept) = found.first() else { return Err(not_found().into()) };
    let status = kept.string("status");
    if status == "processed" {
        return Err(invalid("id", "It was processed already, so it is not sent again.").into());
    }
    if status == "received" {
        return Err(invalid("id", "It has no answer yet (it is being taken, or sent again, now); send it again once it has failed.").into());
    }
    let Some(body) = kept.get::<Option<Vec<u8>>>("body")? else {
        return Err(invalid("id", "Its body was not kept (over 1 MiB, or a Google Ads lead, whose body carries its key), so it cannot be sent again.").into());
    };
    #[cfg(feature = "harness")]
    if madops_base::harness::bridge(&platform.seams).is_some() {
        return Err(ToolError::internal("Kept posts cannot be sent again on this server; nothing changed.").into());
    }
    let front = madops_base::front::routes::via_front(&platform.seams);
    let claimed = m.execute("UPDATE inbound_requests SET status = 'received' WHERE id = $1 AND status = $2", &[Param::from(id), Param::from(&status)]).await?;
    if claimed != 1 {
        return Err(invalid("id", "Another Operator is sending it again now.").into());
    }
    drop(m);
    let headers = kept.value("headers");
    let host = kept.string("host");
    let mut request = Request::builder().method(kept.string("method").as_str()).uri(format!("http://{host}{}", kept.string("path"))).header("host", host);
    if let Some(fields) = headers.as_object() {
        for (name, value) in fields {
            if !name.eq_ignore_ascii_case("host") {
                request = request.header(name, value.as_str().unwrap_or_default());
            }
        }
    }
    let answer = ctx
        .outside_result(
            move |_| async move {
                let request = request.body(Body::from(body)).map_err(|error| error.to_string())?;
                let response = front(request).await;
                let code = response.status();
                let words = if code.is_success() {
                    None
                } else {
                    let bytes = to_bytes(response.into_body(), usize::MAX).await.map_err(|error| error.to_string())?;
                    let text = String::from_utf8_lossy(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes));
                    Some(madops_base::shared::js::slice(&text, 0, Some(2000)))
                };
                Ok::<_, String>((i32::from(code.as_u16()), words))
            },
            Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::KeptAnswers) }),
        )
        .await?;
    let (code, words) = match answer {
        Ok((code, words)) => (Some(code), words),
        Err(message) => (None, Some(message)),
    };
    let next = match code {
        Some(200..=299) => "processed",
        Some(401 | 403) => "rejected",
        _ => "failed",
    };
    migrator(&platform).await?.execute(
        "UPDATE inbound_requests SET status = $2, response_status = $3, error = $4 WHERE id = $1",
        &[Param::from(id), Param::from(next), Param::from(code), Param::from(words)],
    ).await?;
    let before = Map::from_iter([("status".into(), json!(status))]);
    let after = Map::from_iter([("status".into(), json!(next)), ("responseStatus".into(), json!(code))]);
    let mut line = ChangeLine::new("inbound-request", id, Some(before), Some(after), Some(1), 2);
    line.sub_account = Place::Account;
    ctx.activity.change(line);
    let timed = next != "processed" && TIMED.into_iter().chain(work_apps(&platform.seams).iter().filter_map(|app| app.events.as_ref()?.timestamp)).any(|name| headers.get(name).is_some());
    let note = timed.then_some("Refused again: its signature names when it was sent, which is now too long ago. Ask the provider to send it again.");
    Ok(json!({ "id": id, "status": next, "responseStatus": code, "note": note }))
}

pub fn tools() -> Vec<Tool> {
    vec![
        platform_tool(Tool {
            name: "operations.queue.list",
            title: "Open our operations queue",
            description: "Operators only: our operations queue of sends whose outcome was unknown, sends that failed, paused senders, long jobs that stopped, failed somewhere or stopped moving, duties (work a module left for us in a Sub-account, which operations.duties.do does), and business events the engine gave up handing on after a tool kept failing on them (failed-event: the event's type as channel, the tool as providerRef), newest first, with ids and the provider's state, never message text or a Contact's details. Customers never see it.",
            input: z::object([
                ("kind", z::enumeration(&KINDS).optional()),
                ("subAccountId", id().optional()),
                ("cursor", z::string().optional()),
                ("limit", z::coerce_number().int().min(1).max(200).optional()),
            ]),
            output: z::object([("items", z::array(operations_item())), ("cursor", z::string().nullable())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "operations", action: RoleAction::View },
            principals: vec![PrincipalKind::Operator, PrincipalKind::User],
            examples: vec![json!({ "kind": "unknown-outcome" })],
            handler: handler(queue_list),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "operations.duties.do",
            title: "Do a duty from our operations queue",
            description: "Operators only, with no customer's approval: does a duty our operations queue holds (kind duty). The platform runs the duty's one tool, on its one object, in its Sub-account, as this Operator's duty (operator-duty:<their id>), once; that tool's own checks decide (a reported post is hidden from the neutral member apps only once its report has waited 24 hours) and it answers as that tool does. The Sub-account's Activity log names the Operator, and its staff undo the change there as any other. A duty done, or closed by the business meanwhile, is not done again.",
            input: z::object([("itemId", id())]),
            output: z::object([("itemId", id()), ("subAccountId", id()), ("tool", z::string()), ("result", z::record(z::string(), z::unknown()))]),
            tables: vec!["operator_duties"],
            scope: ToolScope::Account,
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Its change is the Sub-account's own entry, which the Sub-account's staff undo there."),
            permission: Permission { module: "operations", action: RoleAction::Edit },
            principals: vec![PrincipalKind::Operator],
            examples: vec![json!({ "itemId": EXAMPLE_ID })],
            handler: handler(duty_do),
            ..defaults()
        }),
        platform_tool(Tool {
            name: DUTY_RUN,
            title: "Run an Operator's duty",
            description: "The platform's own, for operations.duties.do alone: runs a duty's one tool, on its one object, in its Sub-account, as the Operator's duty, while the duty is open. Nothing else calls it.",
            input: z::object([("itemId", id())]),
            output: z::object([("result", z::record(z::string(), z::unknown()))]),
            tables: vec!["operator_duties"],
            scope: ToolScope::SubAccount,
            action_class: ActionClass::Reversible,
            permission: Permission { module: "operations", action: RoleAction::Edit },
            principals: vec![PrincipalKind::System],
            platform_calls: DUTY_TOOLS.to_vec(),
            limited_object: Some(Arc::new(|input: Value, _ctx: Ctx| Box::pin(async move { Ok(input.get("itemId").and_then(Value::as_str).map(str::to_owned)) }))),
            examples: vec![json!({ "itemId": EXAMPLE_ID })],
            handler: handler(duty_run),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "operations.inbound.list",
            title: "List providers' kept posts",
            description: "Operators only: providers' posts to the hook host of the last 30 days with one status (received, processed, rejected or failed), kept raw before they were taken, newest first: id, when, path (a token in it masked), status and the HTTP status it was answered with. Never what one carried. operations.inbound.replay sends one again.",
            input: z::object([("status", z::enumeration(&INBOUND)), ("limit", z::coerce_number().int().min(1).max(200).optional())]),
            output: z::object([(
                "items",
                z::array(z::object([("id", id()), ("receivedAt", instant()), ("path", z::string()), ("status", z::enumeration(&INBOUND)), ("responseStatus", z::number().int().nullable())])),
            )]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "operations", action: RoleAction::View },
            principals: vec![PrincipalKind::Operator],
            examples: vec![json!({ "status": "failed" })],
            handler: handler(inbound_list),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "operations.inbound.replay",
            title: "Send a provider's kept post again",
            description: "Operators only: sends a provider's post kept raw (operations.inbound.list) through the same front again, in this server, with the method, path, headers and body it came with, and marks it from the answer. Its signature is checked again: one that signs no time (Meta's, Twilio's) passes again; one that signs when it was sent (Stripe's, Telnyx's, Slack's, Linear's) is refused once that time is past, and the answer says so. Only a failed or rejected one is sent again, by one Operator at a time. Answers its status and HTTP status, never what it carried.",
            input: z::object([("id", id())]),
            output: z::object([("id", id()), ("status", z::enumeration(&INBOUND)), ("responseStatus", z::number().int().nullable()), ("note", z::string().nullable())]),
            tables: vec!["inbound_requests"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("What the post changed is undone where it changed, as any provider event's change."),
            permission: Permission { module: "operations", action: RoleAction::Edit },
            principals: vec![PrincipalKind::Operator],
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(inbound_replay),
            ..defaults()
        }),
    ]
}
