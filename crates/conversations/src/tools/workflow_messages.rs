// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{CallResult, Ctx};
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::record::util::EXAMPLE_ID;
use madops_base::record::{db_of, place_of, record_tool};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::calls::call_tool;
use crate::schemas::{id, instant};
use crate::store::{MODULE, message_sight_sql};
use crate::util::{id_of, num, p, rows_of};

pub const WORKFLOW_MESSAGES: &str = "conversations.workflow-messages.report";

const EMAIL_ENGAGEMENT: &str = "email-logs.engagement";

const REPLIED_SQL: &str = "EXISTS (SELECT 1 FROM messages r
  WHERE r.sub_account_id = m.sub_account_id AND r.account_id = m.account_id AND r.conversation_id = m.conversation_id
    AND r.direction = 'inbound' AND r.deleted_at IS NULL AND r.at > m.at
    AND (r.channel = m.channel OR (r.channel IN ('sms', 'mms') AND m.channel IN ('sms', 'mms'))))";

const SENT_SQL: &str = "m.status NOT IN ('scheduled', 'queued', 'blocked', 'cancelled')";
const DELIVERED_SQL: &str = "m.status IN ('delivered', 'read', 'complained')";
const FAILED_SQL: &str = "m.status IN ('failed', 'undelivered')";

fn count() -> z::Schema {
    z::number().int().nonnegative()
}

async fn report(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let given = |key: &str| input.get(key).and_then(Value::as_str).map(str::to_owned);
    let mut params: Vec<Param> = vec![
        p(place.sub_account_id.as_str()),
        p(place.account_id.as_str()),
        p(given("workflowId").unwrap_or_default()),
        p(given("from")),
        p(given("to")),
    ];
    let sight = message_sight_sql(&ctx, &place, &mut params).await?;
    let sent = format!(
        "FROM messages m
        WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.direction = 'outbound' AND m.deleted_at IS NULL
          AND ((m.author_kind = 'workflow' AND m.author_id = $3::text) OR (m.author_kind = 'workflow-ai-step' AND m.author_id LIKE $3::text || '/%'))
          AND m.channel IN ('email', 'sms', 'mms') AND ($4::timestamptz IS NULL OR m.at >= $4) AND ($5::timestamptz IS NULL OR m.at <= $5) AND {sight}"
    );
    let bounced_sql = format!("({FAILED_SQL} AND m.status_history @> '[{{\"status\": \"sent\"}}]'::jsonb)");
    let counts = rows_of(
        db,
        &format!(
            "SELECT count(*) FILTER (WHERE x.email AND x.sent) AS email_sent, count(*) FILTER (WHERE x.email AND x.delivered) AS email_delivered,
                count(*) FILTER (WHERE x.email AND x.replied) AS email_replied, count(*) FILTER (WHERE x.email AND x.bounced) AS email_bounced,
                count(*) FILTER (WHERE x.email AND x.failed) AS email_failed,
                count(*) FILTER (WHERE NOT x.email AND x.sent) AS sms_sent, count(*) FILTER (WHERE NOT x.email AND x.delivered) AS sms_delivered,
                count(*) FILTER (WHERE NOT x.email AND x.failed) AS sms_failed
           FROM (SELECT m.channel = 'email' AS email, {SENT_SQL} AS sent, {DELIVERED_SQL} AS delivered, {FAILED_SQL} AS failed, {bounced_sql} AS bounced, {REPLIED_SQL} AS replied {sent}) x"
        ),
        &params,
    )
    .await?;
    let first = counts.first();
    let n = |key: &str| z::number_value(first.map_or(0.0, |c| num(c, key)));
    let email_ids = rows_of(db, &format!("SELECT m.id {sent} AND m.channel = 'email' AND {SENT_SQL}"), &params).await?;
    let (opened, clicked) = if email_ids.is_empty() {
        (json!(0), json!(0))
    } else {
        let ids: Vec<String> = email_ids.iter().map(id_of).collect();
        match call_tool(&ctx, EMAIL_ENGAGEMENT, json!({ "messageIds": ids }), None).await? {
            CallResult::Ok { data, .. } => {
                let tracked = |flag: &str, figure: &str| {
                    if madops_base::js::truthy(data.get(flag).unwrap_or(&Value::Null)) { data.get(figure).cloned().unwrap_or(Value::Null) } else { Value::Null }
                };
                (tracked("openTracking", "opened"), tracked("clickTracking", "clicked"))
            }
            CallResult::Err(_) => (Value::Null, Value::Null),
        }
    };
    Ok(json!({
        "email": { "sent": n("email_sent"), "delivered": n("email_delivered"), "opened": opened, "clicked": clicked, "replied": n("email_replied"), "bounced": n("email_bounced"), "failed": n("email_failed") },
        "sms": { "sent": n("sms_sent"), "delivered": n("sms_delivered"), "clicked": null, "failed": n("sms_failed") },
    }))
}

pub fn tools() -> Vec<Tool> {
    vec![record_tool(Tool {
        name: WORKFLOW_MESSAGES,
        title: "Read what a workflow's messages came to",
        description: "For the Workflows list's stats only: of the emails and texts a workflow's steps sent (in a period, by when each was sent), how many left, were delivered, failed, bounced (an email) and were replied to on the same Channel since, and how many emails a person opened and clicked (Email's figures; null when Email cannot say). Texts' clicks are not tracked yet (null). Only messages the caller sees count.",
        input: z::object([("workflowId", id()), ("from", instant().optional()), ("to", instant().optional())]),
        output: z::object([
            (
                "email",
                z::object([
                    ("sent", count()),
                    ("delivered", count()),
                    ("opened", count().nullable()),
                    ("clicked", count().nullable()),
                    ("replied", count()),
                    ("bounced", count()),
                    ("failed", count()),
                ]),
            ),
            ("sms", z::object([("sent", count()), ("delivered", count()), ("clicked", count().nullable()), ("failed", count())])),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        nested_in: Some(vec!["workflows.messages.stats"]),
        examples: vec![json!({ "workflowId": EXAMPLE_ID })],
        handler: handler(report),
        ..Tool::default()
    })]
}
