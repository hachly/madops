// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::attention::fix_page;
use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::kit::event_job_input;
use madops_base::record::{EXAMPLE_ID, db_of, place_of, record_tool};
use madops_base::seams::engine::{ScheduledEventInput, schedule_event};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, UndoRule, WhenPaused, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::marketing::common::{CAMPAIGN, kept_sender};
use crate::marketing::email_campaigns::{ab_run_of, first_send_jobs, held_test, jobs_of, read};
use crate::marketing::email_rss::RSS;
use crate::marketing::email_sends::BULK_GET;
use crate::objects::{Row, field, load_row, obj, text};

const ENDED: &str = "records.bulk.ended";
const LOOK_AGAIN: &str = "marketing.email-campaign.send-look-due";
const SOON_MS: i64 = 10 * 60_000;
const LATER_MS: i64 = 60 * 60_000;

pub fn not_sent_attention(campaign_id: &str) -> String {
    format!("email-not-sent:{campaign_id}")
}

fn sent_by(row: &Row) -> Option<String> {
    kept_sender(field(row, "scheduled_by")).and_then(|by| by.on_behalf_of.or((by.kind == PrincipalKind::User).then_some(by.id)))
}

fn why(job: &Value) -> Option<String> {
    let of = |outcome: &str| job["results"].as_array()?.iter().find(|one| one["outcome"] == outcome && one["reason"].is_string())?["reason"].as_str();
    of("failed").or_else(|| job["waitingFor"]["detail"].as_str()).or_else(|| of("skipped")).map(|why| why.trim_start_matches("Not sent. ").to_owned())
}

async fn follow(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let nothing = || Ok(kept(&ctx, json!({ "told": false })));
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let job = read(&ctx, BULK_GET, json!({ "id": input["recordId"] })).await?;
    let (true, Some(id), Some(job_id)) = (job["source"]["module"] == "marketing", job["source"]["id"].as_str(), job["id"].as_str()) else { return nothing() };
    let mut jobs = vec![job.clone()];
    let mut sent = "sent";
    let (row, kind, page) = if let Some(row) = load_row(db, &place, &CAMPAIGN, id, true).await?.filter(|row| jobs_of(row).iter().any(|one| one == job_id)) {
        let run = ab_run_of(db, &place, id).await?;
        let run = held_test(&row, run.as_ref());
        let first = first_send_jobs(&row, run);
        if first.iter().any(|one| one == job_id) {
            for other in first.iter().filter(|one| *one != job_id) {
                jobs.push(read(&ctx, BULK_GET, json!({ "id": other })).await?);
            }
            if run.is_some_and(|run| run.status == "testing") || jobs.iter().any(|job| job["status"] != "finished") {
                return nothing();
            }
            db.execute(
                "UPDATE campaigns SET sent_to = $4, sent_of = $5 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                &[Param::from(&place.sub_account_id), Param::from(&place.account_id), Param::from(id), Param::from(sum(&jobs, "done")), Param::from(sum(&jobs, "total"))],
            )
            .await?;
        } else {
            sent = "resent";
        }
        (row, CAMPAIGN.kind, format!("marketing/emails/{id}"))
    } else if let Some(row) = load_row(db, &place, &RSS, id, false).await? {
        (row, RSS.kind, format!("marketing/emails/rss/{id}"))
    } else {
        return nothing();
    };
    if job["status"] != "finished" {
        return nothing();
    }
    if sum(&jobs, "underWay") > 0 {
        let wait = if input["type"] == ENDED { SOON_MS } else { LATER_MS };
        let again = ScheduledEventInput { record_kind: Some("bulk-job".into()), record_id: Some(job_id.to_owned()), now: Some(ctx.now()), ..ScheduledEventInput::new(format!("{LOOK_AGAIN}:{job_id}"), LOOK_AGAIN, ctx.now() + wait) };
        schedule_event(db, &again).await?;
        return nothing();
    }
    let (count, of) = (sum(&jobs, "done"), sum(&jobs, "total"));
    let told = of > 0 && (count == 0 || sum(&jobs, "failed") > 0);
    let mut data = obj(vec![("campaignId", json!(id)), ("bulkJobId", json!(job_id)), ("sentTo", json!({ "count": count, "of": of }))]);
    if told {
        let name = text(field(&row, "name"));
        let title = if count == 0 { format!("\"{name}\" was not {sent}") } else { format!("\"{name}\" was {sent} to {count} of {of}") };
        let worst = jobs.iter().max_by_key(|job| job["failed"].as_i64()).unwrap_or(&job);
        let detail = why(&read(&ctx, BULK_GET, json!({ "id": worst["id"], "results": true })).await?).unwrap_or_default();
        if let Some(owner) = sent_by(&row) {
            data.insert("notify".into(), json!({ "userIds": [owner], "kind": "record.changed", "title": title, "body": detail, "recordId": id, "recordKind": kind }));
        }
        data.insert(
            "attention".into(),
            json!({
                "key": not_sent_attention(id),
                "kind": "email-not-sent",
                "title": title,
                "detail": detail,
                "about": { "kind": kind, "id": id },
                "fix": { "label": "Open it", "tool": null, "input": null, "url": fix_page(Some(&place.sub_account_id), &page) },
                "right": { "module": "marketing", "action": "send" },
            }),
        );
    } else {
        data.insert("attentionResolved".into(), json!(not_sent_attention(id)));
    }
    ctx.activity.event(BusinessEventInput::new("marketing.email-campaign.send-ended", data));
    Ok(json!({ "told": told }))
}

fn sum(jobs: &[Value], key: &str) -> i64 {
    jobs.iter().filter_map(|job| job[key].as_i64()).sum()
}

pub fn email_outcome_tools() -> Vec<Tool> {
    vec![record_tool(Tool {
        name: "email-campaigns.sends.follow",
        title: "Follow an email Campaign's send to its end",
        description: "The platform's own job, once a bulk send an email Campaign started has ended: it notes how many people it reached and, once none of its emails is still to go out, tells Needs attention and whoever sent the Campaign when it reached nobody or failed for some, with the reason. The next send of it that ends well takes the item away.",
        input: event_job_input(),
        output: z::object([("told", z::boolean())]),
        tables: vec!["campaigns"],
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("It only notes how the send ended."),
        principals: vec![PrincipalKind::System],
        permission: Permission { module: "marketing", action: RoleAction::View },
        on_events: vec![ENDED, LOOK_AGAIN],
        when_paused: Some(WhenPaused::Hold),
        platform_calls: vec![BULK_GET],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("It acts on sends, which are never copied.") },
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": ENDED, "recordKind": "bulk-job", "recordId": EXAMPLE_ID })],
        handler: handler(follow),
        ..Tool::default()
    })]
}
