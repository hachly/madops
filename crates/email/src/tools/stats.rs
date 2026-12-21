// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::indexmap::IndexSet;
use madops_base::record::{Place, can_see, db_of, find_records, invalid, place_of, record_tool, rows};
use madops_base::shared::wall_clock::is_time_zone;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::schemas::{id, instant};

const MAX_DAYS: i64 = 800;
const DAY_MS: i64 = 86_400_000;
const WORKFLOW_SENDERS: [&str; 2] = ["workflow", "workflow-ai-step"];
const MESSAGES_LIMIT: usize = 50_000;
pub const ENGAGEMENT_TOOL: &str = "email-logs.engagement";

const PICKED: &str = "m.sub_account_id = $1 AND m.account_id = $2 AND NOT m.test AND m.via <> 'mailbox'
   AND (m.bulk_job_id IS NOT NULL OR m.created_by_kind = ANY ($5::text[]))
   AND m.created_at < $4 AND coalesce(m.sent_at, m.created_at) >= $3 AND coalesce(m.sent_at, m.created_at) < $4";

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn yes(v: &Value, key: &str) -> bool {
    v.get(key) == Some(&Value::Bool(true))
}

fn senders() -> Vec<String> {
    WORKFLOW_SENDERS.iter().map(|s| (*s).to_owned()).collect()
}

async fn unseen_contacts(ctx: &Ctx, db: &Db, place: &Place, from: &str, to: &str) -> Result<Option<Vec<String>>, Error> {
    if !ctx.visibility.only_assigned {
        return Ok(None);
    }
    let ids: Vec<String> = rows(
        db,
        &format!("SELECT DISTINCT m.contact_id FROM email_messages m WHERE {PICKED} AND m.contact_id IS NOT NULL"),
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(from), Param::from(to), Param::array(&senders())],
    )
    .await?
    .into_iter()
    .map(|r| r.string("contact_id"))
    .collect();
    let records = find_records(db, place, &ids, false).await?;
    Ok(Some(ids.into_iter().filter(|id| records.get(id).is_some_and(|record| !can_see(ctx, Some(&record.id), record.owner_id.as_deref(), &record.follower_ids))).collect()))
}

async fn stats(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let zone = s(&input, "timeZone");
    if !is_time_zone(zone) {
        return Err(invalid("timeZone", format!("{zone} is not a time zone; name one such as Europe/London.")).into());
    }
    let (from_text, to_text) = (s(&input, "from"), s(&input, "to"));
    let from = madops_base::js::date_parse(from_text);
    let to = madops_base::js::date_parse(to_text);
    if let (Some(from), Some(to)) = (from, to) {
        if to <= from {
            return Err(invalid("to", format!("The period ends ({to_text}) before it starts ({from_text}).")).into());
        }
        if to - from > MAX_DAYS * DAY_MS {
            return Err(invalid("to", format!("A period covers at most {MAX_DAYS} days.")).into());
        }
    }
    let from_iso = from.map(madops_base::json::iso_ms);
    let to_iso = to.map(madops_base::json::iso_ms);
    let unseen = unseen_contacts(&ctx, db, &place, from_iso.as_deref().unwrap_or(from_text), to_iso.as_deref().unwrap_or(to_text)).await?;
    let found = rows(
        db,
        &format!(
            "WITH facts AS (
           SELECT m.bulk_job_id, m.track_opens, m.track_clicks, m.events_purged,
                  to_char(coalesce(m.sent_at, m.created_at) AT TIME ZONE $6, 'YYYY-MM-DD') AS date,
                  m.status IN ('sent', 'delivered', 'bounced', 'complained') AS went,
                  (m.status = 'delivered' OR ev.delivered OR coalesce((m.kept_facts ->> 'delivered')::boolean, false)) AS delivered,
                  (m.status = 'bounced' OR ev.hard) AS hard,
                  (coalesce(m.bounce ->> 'kind', '') = 'temporary' OR ev.soft) AS soft,
                  (m.status = 'complained' OR ev.complained) AS complained,
                  ev.unsubscribed,
                  (ev.human_open OR coalesce((m.kept_facts ->> 'humanOpen')::boolean, false)) AS opened,
                  (ev.machine_open OR coalesce((m.kept_facts ->> 'machineOpen')::boolean, false)) AS machine_open,
                  (ev.human_click OR coalesce((m.kept_facts ->> 'humanClick')::boolean, false)) AS clicked,
                  (ev.machine_click OR coalesce((m.kept_facts ->> 'machineClick')::boolean, false)) AS machine_click,
                  ev.opens, ev.clicks
             FROM email_messages m
             CROSS JOIN LATERAL (
               SELECT coalesce(bool_or(e.type = 'delivered'), false) AS delivered,
                      coalesce(bool_or(e.type = 'bounced' AND coalesce(e.bounce_kind, '') <> 'temporary'), false) AS hard,
                      coalesce(bool_or(e.type = 'bounced' AND e.bounce_kind = 'temporary'), false) AS soft,
                      coalesce(bool_or(e.type = 'complained'), false) AS complained,
                      coalesce(bool_or(e.type = 'unsubscribed'), false) AS unsubscribed,
                      coalesce(bool_or(e.type = 'opened' AND NOT e.automated), false) AS human_open,
                      coalesce(bool_or(e.type = 'opened' AND e.automated), false) AS machine_open,
                      coalesce(bool_or(e.type = 'clicked' AND NOT e.automated), false) AS human_click,
                      coalesce(bool_or(e.type = 'clicked' AND e.automated), false) AS machine_click,
                      count(*) FILTER (WHERE e.type = 'opened' AND NOT e.automated)::int AS opens,
                      count(*) FILTER (WHERE e.type = 'clicked' AND NOT e.automated)::int AS clicks
                 FROM email_events e
                WHERE e.sub_account_id = m.sub_account_id AND e.account_id = m.account_id AND e.email_id = m.id
             ) ev
            WHERE {PICKED}
              AND ($7::uuid[] IS NULL OR m.contact_id IS NULL OR NOT (m.contact_id = ANY ($7::uuid[])))
         )
         SELECT date, bulk_job_id,
                count(*)::int AS emails,
                count(*) FILTER (WHERE went)::int AS sent,
                count(*) FILTER (WHERE delivered)::int AS delivered,
                count(*) FILTER (WHERE opened)::int AS opened,
                coalesce(sum(greatest(opens, CASE WHEN opened THEN 1 ELSE 0 END)), 0)::int AS opens,
                count(*) FILTER (WHERE clicked)::int AS clicked,
                coalesce(sum(greatest(clicks, CASE WHEN clicked THEN 1 ELSE 0 END)), 0)::int AS clicks,
                count(*) FILTER (WHERE hard OR (soft AND NOT delivered))::int AS bounced,
                count(*) FILTER (WHERE hard)::int AS hard,
                count(*) FILTER (WHERE NOT hard AND soft AND NOT delivered)::int AS soft,
                count(*) FILTER (WHERE unsubscribed)::int AS unsubscribed,
                count(*) FILTER (WHERE complained)::int AS complained,
                count(*) FILTER (WHERE machine_open AND NOT opened)::int AS machine_opens,
                count(*) FILTER (WHERE machine_click AND NOT clicked)::int AS machine_clicks,
                count(*) FILTER (WHERE track_opens)::int AS open_tracked,
                count(*) FILTER (WHERE track_clicks)::int AS click_tracked,
                count(*) FILTER (WHERE delivered AND track_opens)::int AS delivered_open_tracked,
                count(*) FILTER (WHERE delivered AND track_clicks)::int AS delivered_click_tracked,
                bool_or(events_purged) AS expired
           FROM facts
          GROUP BY date, bulk_job_id
          ORDER BY date, bulk_job_id NULLS LAST"
        ),
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::from(from_iso.as_deref().unwrap_or(from_text)),
            Param::from(to_iso.as_deref().unwrap_or(to_text)),
            Param::array(&senders()),
            Param::from(zone),
            unseen.as_ref().map_or(Param::Null, |u| Param::array(u)),
        ],
    )
    .await?;
    let found: Vec<Value> = found.into_iter().map(|r| r.to_json()).collect();
    let days: Vec<Value> = found
        .iter()
        .map(|r| {
            let n = |key: &str| r.get(key).cloned().unwrap_or(json!(0));
            let bulk = r.get("bulk_job_id").cloned().unwrap_or(Value::Null);
            json!({
                "date": r.get("date"),
                "bulkJobId": bulk,
                "source": if bulk.is_null() { "workflow" } else { "bulk" },
                "emails": n("emails"),
                "sent": n("sent"),
                "delivered": n("delivered"),
                "opened": n("opened"),
                "opens": n("opens"),
                "clicked": n("clicked"),
                "clicks": n("clicks"),
                "bounced": n("bounced"),
                "hardBounces": n("hard"),
                "softBounces": n("soft"),
                "unsubscribed": n("unsubscribed"),
                "complained": n("complained"),
                "machineOpens": n("machine_opens"),
                "machineClicks": n("machine_clicks"),
                "openTracked": n("open_tracked"),
                "clickTracked": n("click_tracked"),
                "deliveredOpenTracked": n("delivered_open_tracked"),
                "deliveredClickTracked": n("delivered_click_tracked"),
            })
        })
        .collect();
    Ok(json!({ "timeZone": zone, "days": days, "expired": found.iter().any(|r| yes(r, "expired")) }))
}

pub fn stats_tools() -> Vec<Tool> {
    let int = || z::number().int();
    let day = z::object([
        ("date", z::string().describe("The local day (YYYY-MM-DD, in timeZone) the emails went (or were made, for one that never went).")),
        ("bulkJobId", id().nullable().describe("The bulk send the emails belong to; null for a workflow's emails.")),
        ("source", z::enumeration(&["bulk", "workflow"])),
        ("emails", int().describe("The emails the sends made for their recipients, whether each went or not (blocked, held, failed and cancelled ones too; a recipient skipped before an email was made, such as a deleted Contact, is not among them); sent counts those that went.")),
        ("sent", int().describe("Emails that went to the receiving server (not blocked, held or failed).")),
        ("delivered", int()),
        ("opened", int().describe("Emails a person opened at least once (unique opens).")),
        ("opens", int().describe("Every open a person made (total opens).")),
        ("clicked", int().describe("Emails a person clicked at least once (unique clicks).")),
        ("clicks", int().describe("Every click a person made (total clicks).")),
        ("bounced", int()),
        ("hardBounces", int()),
        ("softBounces", int()),
        ("unsubscribed", int()),
        ("complained", int()),
        ("machineOpens", int().describe("Emails only a machine opened (a scanner or privacy proxy), not counted in opened.")),
        ("machineClicks", int().describe("Emails only a machine clicked, not counted in clicked.")),
        ("openTracked", int().describe("Emails sent with open tracking on.")),
        ("clickTracked", int().describe("Emails sent with click tracking on.")),
        ("deliveredOpenTracked", int().describe("Delivered emails sent with open tracking on: what an open rate is taken of (an email whose opens could not be seen is never counted unopened).")),
        ("deliveredClickTracked", int().describe("Delivered emails sent with click tracking on: what a click rate is taken of.")),
    ]);
    vec![record_tool(Tool {
        name: "email-logs.stats",
        title: "Read email sent to many, by day",
        description: "What the email sent to many over a period came to, by the local day each email went and by bulk send (records.bulk.start's jobs, such as an email Campaign's), with a workflow's emails apart: emails made for the recipients (emails: whether each went or not, cancelled ones too), sent (those that went), delivered, opened and clicked by people (unique: each email once; opens and clicks: every one), bounced (hard and soft apart; a soft bounce delivered after is none), unsubscribed, complained, opens and clicks only a machine made, and how many emails had open and click tracking on (and of the delivered, how many: what open and click rates are taken of). Tests, synced mailbox mail and one-to-one email are left out. Only emails to Contacts the caller may see count. expired says the retention run removed some emails' events, so total opens and clicks are short.",
        input: z::object([
            ("from", instant().describe("The period starts (inclusive).")),
            ("to", instant().describe("The period ends (exclusive).")),
            ("timeZone", z::string().describe("The zone the days are counted in, such as the Sub-account's (Europe/London).")),
        ]),
        output: z::object([
            ("timeZone", z::string()),
            ("days", z::array(day).describe("One row per day and bulk send (or workflow emails) with any email, by day then send.")),
            ("expired", z::boolean()),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "email", action: RoleAction::View },
        examples: vec![json!({ "from": "2026-10-01T00:00:00.000Z", "to": "2026-11-01T00:00:00.000Z", "timeZone": "Europe/London" })],
        handler: handler(stats),
        ..Tool::default()
    })]
}

async fn engagement(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let none = json!({ "emails": 0, "opened": 0, "clicked": 0, "openTracking": false, "clickTracking": false, "expired": false });
    let given: Vec<String> = input.get("messageIds").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
    if given.is_empty() {
        return Ok(none);
    }
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let ids: Vec<String> = given.into_iter().collect::<IndexSet<_>>().into_iter().collect();
    let found: Vec<Value> = rows(
        db,
        "SELECT m.contact_id, m.track_opens, m.track_clicks, m.events_purged, m.kept_facts,
                coalesce(bool_or(e.type = 'opened' AND NOT e.automated), false) AS human_open,
                coalesce(bool_or(e.type = 'clicked' AND NOT e.automated), false) AS human_click
           FROM email_messages m
           LEFT JOIN email_events e ON e.sub_account_id = m.sub_account_id AND e.account_id = m.account_id AND e.email_id = m.id
          WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.message_id = ANY ($3::uuid[]) AND m.via IS DISTINCT FROM 'mailbox'
          GROUP BY m.sub_account_id, m.account_id, m.id",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::array(&ids)],
    )
    .await?
    .into_iter()
    .map(|r| r.to_json())
    .collect();
    let contact_ids: Vec<String> = found.iter().filter_map(|r| r.get("contact_id")?.as_str()).collect::<IndexSet<_>>().into_iter().map(str::to_owned).collect();
    let records = find_records(db, &place, &contact_ids, false).await?;
    let seen: Vec<&Value> = found
        .iter()
        .filter(|r| match r.get("contact_id").and_then(Value::as_str) {
            None => true,
            Some(c) => records.get(c).is_none_or(|record| can_see(&ctx, Some(&record.id), record.owner_id.as_deref(), &record.follower_ids)),
        })
        .collect();
    let kept = |r: &Value, key: &str| r.get("kept_facts").and_then(|k| k.get(key)) == Some(&Value::Bool(true));
    Ok(json!({
        "emails": seen.len(),
        "opened": seen.iter().filter(|r| yes(r, "human_open") || kept(r, "humanOpen")).count(),
        "clicked": seen.iter().filter(|r| yes(r, "human_click") || kept(r, "humanClick")).count(),
        "openTracking": seen.iter().any(|r| yes(r, "track_opens")),
        "clickTracking": seen.iter().any(|r| yes(r, "track_clicks")),
        "expired": seen.iter().any(|r| yes(r, "events_purged")),
    }))
}

pub fn engagement_tools() -> Vec<Tool> {
    let int = || z::number().int();
    vec![record_tool(Tool {
        name: ENGAGEMENT_TOOL,
        title: "Count opens and clicks of sent emails",
        description: "For Conversations' report of a workflow's messages only: of the emails sent as these conversation messages (at most 50,000), how many a person opened and how many a person clicked a link in, apart from opens and clicks a machine made. openTracking and clickTracking say whether any of them was tracked, so an untracked figure reads as not tracked rather than 0. Only emails to Contacts the caller may see count.",
        input: z::object([("messageIds", z::array(id()).max(MESSAGES_LIMIT))]),
        output: z::object([("emails", int()), ("opened", int()), ("clicked", int()), ("openTracking", z::boolean()), ("clickTracking", z::boolean()), ("expired", z::boolean())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "email", action: RoleAction::View },
        nested_in: Some(vec!["conversations.workflow-messages.report"]),
        examples: vec![json!({ "messageIds": [] })],
        handler: handler(engagement),
        ..Tool::default()
    })]
}
