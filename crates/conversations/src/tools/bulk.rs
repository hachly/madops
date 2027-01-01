// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};

use madops_base::context::{CallResult, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::record::schemas::{failed_for, json_param};
use madops_base::record::util::EXAMPLE_ID;
use madops_base::record::{Place, contact_sight, db_of, invalid, place_of, record_tool};
use madops_base::seams::engine::withdraw_sends;
use madops_base::shared::hidden_addresses::{hidden_addresses, hides_any};
use madops_base::shared::js::{to_lower, trim};
use madops_base::shared::normalise_email;
use madops_base::tool::{ActionClass, Permission, RoleAction, TakesAway, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::calls::call_tool;
use crate::schemas::id;
use crate::store::{forget_send_text, message_sight_sql, messages_out, set_status};
use crate::util::{Row, get, id_of, num, one_of, p, rows_of, s, text};

const OUTCOME_SQL: &str = "CASE WHEN m.status IN ('failed', 'undelivered') THEN 'failed' WHEN m.status = 'blocked' THEN 'skipped' WHEN m.status = 'cancelled' THEN 'not-started' ELSE 'done' END";

const UNDER_WAY_SQL: &str = "(m.status = 'scheduled' OR (m.status = 'queued' AND m.status_reason IS DISTINCT FROM 'outcome-unknown'))";

const EMAIL_CANCEL: &str = "email.bulk.cancel";

pub const CANCELLED: &str = "Not sent: the bulk send was cancelled before it went.";

const REPLIED_SQL: &str = "m.status NOT IN ('failed', 'undelivered', 'blocked', 'cancelled') AND EXISTS (SELECT 1 FROM messages r
  WHERE r.sub_account_id = m.sub_account_id AND r.account_id = m.account_id AND r.conversation_id = m.conversation_id
    AND r.direction = 'inbound' AND r.deleted_at IS NULL AND r.at > m.at
    AND (r.channel = m.channel OR (r.channel IN ('sms', 'mms') AND m.channel IN ('sms', 'mms'))))";

fn outcome() -> z::Schema {
    z::enumeration(&["done", "skipped", "failed", "not-started"])
}

fn by() -> z::Schema {
    json_param(z::object([("kind", z::string().min(1.0)), ("id", z::string().min(1.0))]))
}

pub async fn once_in_bulk(db: &Db, place: &Place, job_id: &str, channel: &str, to: &str) -> Result<(), Error> {
    let lowered = to_lower(trim(to));
    let place_of_send = if channel == "email" { normalise_email(to).unwrap_or(lowered) } else { lowered };
    let held = one_of(
        db,
        "SELECT pg_try_advisory_xact_lock(hashtextextended('conversations.bulk-destination:' || $1 || ':' || $2, 0)) AS got",
        &[p(job_id), p(place_of_send.as_str())],
    )
    .await?;
    if held.as_ref().and_then(|h| h.get("got")) != Some(&Value::Bool(true)) {
        let mut error = ToolError::new(ErrorCode::OperationInProgress, "Another message of this bulk send is going to the same address now; this one is tried again shortly.");
        error.retry_after_seconds = Some(1);
        return Err(error.into());
    }
    let twin = one_of(
        db,
        "SELECT 1 FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND bulk_job_id = $3 AND lower(to_addresses[1]) = $4 AND direction = 'outbound' AND status NOT IN ('blocked', 'cancelled') LIMIT 1",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(job_id), p(place_of_send.as_str())],
    )
    .await?;
    let what = match channel {
        "email" => "email address",
        "sms" | "mms" | "whatsapp" => "phone number",
        _ => "address",
    };
    if twin.is_some() {
        return Err(invalid("to", format!("Not sent: another Contact in this bulk send has the same {what}, and it goes there once.")).into());
    }
    Ok(())
}

fn job_params(place: &Place, input: &Value) -> Vec<Param> {
    let text_at = |path: &[&str]| -> String {
        let mut at = input;
        for key in path {
            at = at.get(*key).unwrap_or(&Value::Null);
        }
        at.as_str().unwrap_or("").to_owned()
    };
    vec![p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(text_at(&["jobId"])), p(text_at(&["by", "kind"])), p(text_at(&["by", "id"]))]
}

async fn failures(ctx: &Ctx, db: &Db, sent: &str, params: &[Param]) -> Result<Vec<Value>, Error> {
    let detail = if hides_any(&hidden_addresses(&contact_sight(ctx, &place_of(&ctx.tenant)?).await?.hidden_fields)) {
        "replace(replace(m.status_detail, coalesce(m.to_addresses[1], ''), 'hidden'), coalesce(lower(m.to_addresses[1]), ''), 'hidden')"
    } else {
        "m.status_detail"
    };
    let found = rows_of(
        db,
        &format!("SELECT {detail} AS reason, count(*) AS count {sent} AND m.status IN ('failed', 'undelivered') AND m.status_detail IS NOT NULL GROUP BY 1 ORDER BY 2 DESC, 1 LIMIT 3"),
        params,
    )
    .await?;
    Ok(found.iter().map(|r| json!({ "reason": get(r, "reason"), "count": z::number_value(num(r, "count")) })).collect())
}

async fn report(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mut params = job_params(&place, &input);
    let sight = message_sight_sql(&ctx, &place, &mut params).await?;
    let sent = format!(
        "FROM messages m
        WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.bulk_job_id = $3 AND m.author_kind = $4 AND m.author_id = $5
          AND m.direction = 'outbound' AND {sight}"
    );
    if input.get("messages") == Some(&Value::Bool(true)) {
        let found = rows_of(
            db,
            &format!("SELECT m.id, m.contact_id, {OUTCOME_SQL} AS outcome, CASE WHEN {OUTCOME_SQL} = 'done' THEN NULL ELSE m.status_detail END AS reason, {REPLIED_SQL} AS replied, {UNDER_WAY_SQL} AS under_way {sent}"),
            &params,
        )
        .await?;
        let count = |outcome: &str| found.iter().filter(|m| s(m, "outcome") == outcome).count();
        let replied = |m: &Row| get(m, "replied") == &Value::Bool(true);
        let mut shown: HashMap<String, Value> = HashMap::new();
        let worded: Vec<String> = found.iter().filter(|m| !get(m, "reason").is_null()).map(id_of).collect();
        let sight = contact_sight(&ctx, &place).await?;
        if hides_any(&hidden_addresses(&sight.hidden_fields)) && !worded.is_empty() {
            let full = rows_of(
                db,
                "SELECT * FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])",
                &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), crate::util::arr(&worded)],
            )
            .await?;
            for m in messages_out(db, &place, &full, &sight).await? {
                shown.insert(m.get("id").and_then(Value::as_str).unwrap_or("").to_owned(), m.get("statusDetail").cloned().unwrap_or(Value::Null));
            }
        }
        let messages: Vec<Value> = found
            .iter()
            .map(|m| {
                let reason = shown.get(&id_of(m)).cloned().unwrap_or_else(|| get(m, "reason").clone());
                json!({ "id": id_of(m), "contactId": get(m, "contact_id"), "outcome": get(m, "outcome"), "reason": reason, "replied": replied(m) })
            })
            .collect();
        return Ok(json!({
            "done": count("done"),
            "skipped": count("skipped"),
            "failed": count("failed"),
            "notStarted": count("not-started"),
            "replied": found.iter().filter(|m| replied(m)).count(),
            "underWay": found.iter().filter(|m| get(m, "under_way") == &Value::Bool(true)).count(),
            "reasons": if count("failed") > 0 { failures(&ctx, db, &sent, &params).await? } else { Vec::new() },
            "messages": messages,
        }));
    }
    let counts = rows_of(
        db,
        &format!(
            "SELECT count(*) FILTER (WHERE x.outcome = 'done') AS done, count(*) FILTER (WHERE x.outcome = 'skipped') AS skipped,
                count(*) FILTER (WHERE x.outcome = 'failed') AS failed, count(*) FILTER (WHERE x.outcome = 'not-started') AS not_started,
                count(*) FILTER (WHERE x.replied) AS replied, count(*) FILTER (WHERE x.under_way) AS under_way
           FROM (SELECT {OUTCOME_SQL} AS outcome, {REPLIED_SQL} AS replied, {UNDER_WAY_SQL} AS under_way {sent}) x"
        ),
        &params,
    )
    .await?;
    let first = counts.first();
    let n = |column: &str| first.map_or(0.0, |c| num(c, column));
    Ok(json!({
        "done": z::number_value(n("done")),
        "skipped": z::number_value(n("skipped")),
        "failed": z::number_value(n("failed")),
        "notStarted": z::number_value(n("not_started")),
        "replied": z::number_value(n("replied")),
        "underWay": z::number_value(n("under_way")),
        "reasons": if n("failed") > 0.0 { failures(&ctx, db, &sent, &params).await? } else { Vec::new() },
    }))
}

async fn cancel(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let waiting = rows_of(
        db,
        "SELECT * FROM messages m
          WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.bulk_job_id = $3 AND m.author_kind = $4 AND m.author_id = $5
            AND m.direction = 'outbound' AND m.status IN ('queued', 'scheduled')
          FOR UPDATE",
        &job_params(&place, &input),
    )
    .await?;
    let ids: Vec<String> = waiting.iter().map(id_of).collect();
    let mut stoppable: HashSet<String> = withdraw_sends(db, "conversations", &ids).await?.into_iter().collect();
    if waiting.iter().any(|m| text(m, "channel").as_deref() == Some("email") && !stoppable.contains(&id_of(m))) {
        let job_id = input.get("jobId").cloned().unwrap_or(Value::Null);
        match call_tool(&ctx, EMAIL_CANCEL, json!({ "bulkJobIds": [job_id] }), None).await? {
            CallResult::Ok { data, .. } => {
                for id in data.get("messageIds").and_then(Value::as_array).into_iter().flatten() {
                    if let Some(id) = id.as_str() {
                        stoppable.insert(id.to_owned());
                    }
                }
            }
            CallResult::Err(error) if error.code != ErrorCode::UnknownTool => return Err(error.into()),
            CallResult::Err(_) => {}
        }
    }
    let cancelled: Vec<&Row> = waiting.iter().filter(|m| stoppable.contains(&id_of(m))).collect();
    if cancelled.is_empty() {
        return Ok(kept(&ctx, json!({ "cancelled": 0 })));
    }
    for message in &cancelled {
        set_status(Some(&ctx), db, &place, message, "cancelled", Some(CANCELLED), None, None).await?;
    }
    let cancelled_ids: Vec<String> = cancelled.iter().map(|m| id_of(m)).collect();
    forget_send_text(db, &place, &cancelled_ids).await?;
    Ok(json!({ "cancelled": cancelled.len() }))
}

fn contacts(action: RoleAction) -> Permission {
    Permission { module: "contacts", action }
}

pub fn tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "conversations.bulk.report",
            title: "Read what a bulk send's messages came to",
            description: "For a bulk job's own reads only: how many of a bulk send's messages went, were skipped or failed, and how many recipients replied on the same Channel since, with each message's outcome and reason when asked.",
            input: z::object([("jobId", id()), ("by", by()), ("messages", z::boolean().optional())]),
            output: z::object([
                ("done", z::number().int()),
                ("skipped", z::number().int()),
                ("failed", z::number().int()),
                ("notStarted", z::number().int()),
                ("replied", z::number().int()),
                ("underWay", z::number().int().describe("Counted as done, and still to go out.")),
                ("reasons", failed_for()),
                ("messages", z::array(z::object([("id", id()), ("contactId", id()), ("outcome", outcome()), ("reason", z::string().nullable()), ("replied", z::boolean())])).optional()),
            ]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: contacts(RoleAction::View),
            nested_in: Some(vec!["records.bulk.get", "records.bulk.list", "records.bulk.cancel", "records.bulk.resume"]),
            examples: vec![json!({ "jobId": EXAMPLE_ID, "by": { "kind": "user", "id": EXAMPLE_ID } })],
            handler: handler(report),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "conversations.bulk.cancel",
            title: "Cancel a bulk send's messages not yet sent",
            description: "For records.bulk.cancel only: cancels the bulk send's messages that are still waiting to go (queued, waiting out a network's slow-down, or an email Email holds for a later day or until sending resumes), so none of them is sent. Messages already sent stay sent.",
            input: z::object([("jobId", id()), ("by", by())]),
            output: z::object([("cancelled", z::number().int())]),
            tables: vec!["messages"],
            action_class: ActionClass::Irreversible,
            takes_away: TakesAway::Yes,
            undo: UndoRule::none("A cancelled message is not sent; send it again to reach the person."),
            permission: contacts(RoleAction::Edit),
            nested_in: Some(vec!["records.bulk.cancel"]),
            includes: vec![EMAIL_CANCEL],
            examples: vec![json!({ "jobId": EXAMPLE_ID, "by": { "kind": "user", "id": EXAMPLE_ID } })],
            handler: handler(cancel),
            ..Tool::default()
        }),
    ]
}
