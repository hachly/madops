// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::record::{db_of, invalid, place_of, record_tool};
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::marketing::common::instant;
use crate::objects::{field, js_number_value, number, row_of};
use crate::reputation::qr::qr_scans;
use crate::reputation::settings::settings_of;

async fn overview_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let to = input.get("to").and_then(Value::as_str).map_or_else(|| madops_base::json::iso_ms(ctx.now()), str::to_owned);
    let from = input.get("from").and_then(Value::as_str).map_or_else(
        || madops_base::json::iso_ms(madops_base::js::date_parse(&to).map_or(i64::MIN, |t| t - 30 * 86_400_000)),
        str::to_owned,
    );
    if madops_base::js::date_parse(&to) < madops_base::js::date_parse(&from) {
        return Err(invalid("to", "The period ends before it starts.").into());
    }
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let counted = db
        .query(
            "SELECT
           (SELECT count(*)::int FROM review_sources WHERE sub_account_id = $1 AND account_id = $2 AND status = 'connected') AS sites,
           (SELECT count(*)::int FROM review_sources WHERE sub_account_id = $1 AND account_id = $2 AND status = 'connected' AND kind = 'business-profile') AS profiles,
           (SELECT count(*)::int FROM video_collectors WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL) AS collectors,
           (SELECT count(*)::int FROM review_widgets WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL) AS widgets,
           (SELECT count(*)::int FROM review_widgets WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND status = 'published') AS published,
           (SELECT count(*)::int FROM review_requests WHERE sub_account_id = $1 AND account_id = $2 AND status = 'sent') AS requests,
           EXISTS (SELECT 1 FROM activity_log_lines
                   WHERE sub_account_id = $1 AND account_id = $2 AND record_kind = 'review-page' AND before IS NOT NULL AND after IS NOT NULL
                     AND (before->'title', before->'intro', before->'ask_rating', before->'feedback') IS DISTINCT FROM (after->'title', after->'intro', after->'ask_rating', after->'feedback')) AS page",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())],
        )
        .await?
        .first()
        .map(row_of)
        .unwrap_or_default();
    let settings = settings_of(db, &place).await?;
    let (codes, scans) = qr_scans(&ctx, &place, &from, &to).await?;
    let count = |name: &str| number(field(&counted, name));
    let page = field(&counted, "page").as_bool() == Some(true);
    let steps = [
        ("businessProfile", count("profiles") > 0.0),
        ("reviewLink", page || settings.custom_link.is_some()),
        ("reviewsAi", settings.ai_mode != "off"),
        ("reviewWidget", count("widgets") > 0.0),
        ("firstRequest", count("requests") > 0.0),
        ("morePlatforms", count("sites") > 1.0),
    ];
    let done = steps.iter().filter(|(_, d)| *d).count();
    Ok(json!({
        "steps": steps.iter().map(|(k, v)| ((*k).to_owned(), json!(v))).collect::<serde_json::Map<String, Value>>(),
        "done": done,
        "total": 6,
        "counts": {
            "connectedSites": js_number_value(count("sites")),
            "businessProfiles": js_number_value(count("profiles")),
            "videoCollectors": js_number_value(count("collectors")),
            "reviewWidgets": js_number_value(count("widgets")),
            "publishedReviewWidgets": js_number_value(count("published")),
            "qrCodes": codes,
            "requestsSent": js_number_value(count("requests")),
        },
        "qrScans": js_number_value(scans),
    }))
}

pub fn overview_tools() -> Vec<Tool> {
    vec![
        // reputation.overview.get
        record_tool(Tool {
            name: "reputation.overview.get",
            title: "Read the Reputation overview's set-up",
            description: "The Overview's get-started steps (a business profile connected, the review link set up, Reviews AI on, a Review widget made, a first review request sent, more than one review site connected) with how many are done, how many video collectors, Review widgets, review QR codes and connected business profiles there are, and the review QR codes' scans in the period (from, to; the last 30 days when left out). Reviews, ratings, replies, requests and video testimonials received are Metrics: read them with metrics.query (reputation.reviews, reputation.average-rating, reputation.reply-rate, reputation.reply-time, reputation.requests-sent, reputation.requests-clicked, reputation.video-testimonials).",
            input: z::object([("from", instant().optional()), ("to", instant().optional())]),
            output: z::object([("steps", z::object([("businessProfile", z::boolean()), ("reviewLink", z::boolean()), ("reviewsAi", z::boolean()), ("reviewWidget", z::boolean()), ("firstRequest", z::boolean()), ("morePlatforms", z::boolean())])), ("done", z::number().int()), ("total", z::number().int()), ("counts", z::object([("connectedSites", z::number().int()), ("businessProfiles", z::number().int()), ("videoCollectors", z::number().int()), ("reviewWidgets", z::number().int()), ("publishedReviewWidgets", z::number().int()), ("qrCodes", z::number().int()), ("requestsSent", z::number().int())])), ("qrScans", z::number().int())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "reputation", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: None },
            examples: vec![json!({  }), json!({ "from": "2027-01-01T00:00:00.000Z", "to": "2027-02-01T00:00:00.000Z" })],
            includes: vec!["links.stats"],
            handler: handler(overview_get),
            ..Tool::default()
        }),
    ]
}
