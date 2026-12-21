// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, Place, db_of, place_of, record_tool};
use madops_base::seams::engine::{DueEvent, ScheduledEventInput, due_event, schedule_event, take_due};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::metrics::review_saved;
use crate::objects::{Row, field, id_of, iso_or_null, obj, row_of, rows_of, text};
use crate::providers::Net;
use crate::reputation::common::sites_of;

pub const SOURCE_FORGET_TOOL: &str = "review-sources.forget";
const DAY_MS: f64 = 86_400_000.0;

pub async fn plan_source_forget(db: &Db, ctx: &Ctx, source: &Row, site: Option<&Net>, why: &str) -> Result<(), Error> {
    let Some(keeps) = site.map(|s| s.fact("keeps").clone()).filter(|k| !k.is_null()) else { return Ok(()) };
    let now = ctx.now();
    let read = iso_or_null(field(source, "synced_at")).or_else(|| iso_or_null(field(source, "connected_at")));
    let from = read.as_deref().and_then(madops_base::js::date_parse).unwrap_or(now) as f64;
    let stale = (now as f64).max(from + keeps["refreshDays"].as_f64().unwrap_or(f64::NAN) * DAY_MS);
    let at = if why == "disconnected" { (now as f64 + keeps["disconnectedDays"].as_f64().unwrap_or(f64::NAN) * DAY_MS).min(stale) } else { stale };
    schedule_event(
        db,
        &ScheduledEventInput {
            data: Some(obj(vec![("sourceId", json!(id_of(source)))])),
            now: Some(now),
            tool: Some(SOURCE_FORGET_TOOL.into()),
            ..ScheduledEventInput::new(format!("{SOURCE_FORGET_TOOL}:{}", id_of(source)), "review-sources.forget-due", at as i64)
        },
    )
    .await
}

pub struct Forgotten {
    pub reviews: usize,
    pub details: bool,
    pub renamed: bool,
}

pub async fn forget_source(ctx: &Ctx, db: &Db, place: &Place, site: &Net, source: &Row) -> Result<Forgotten, Error> {
    let params = vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(id_of(source))];
    let reviews = rows_of(
        &db.query(
            "UPDATE reviews SET body = '', author = '', reply_body = NULL, removed_at = coalesce(removed_at, now()), updated_at = now(), version = version + 1
      WHERE sub_account_id = $1 AND account_id = $2 AND source_id = $3
        AND (body <> '' OR author <> '' OR reply_body IS NOT NULL OR removed_at IS NULL)
      RETURNING *",
            &params,
        )
        .await?,
    );
    let details = db
        .query(
            "UPDATE business_profiles SET details = '{}'::jsonb, pending_review = false, updated_at = now(), version = version + 1
      WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND details <> '{}'::jsonb RETURNING id",
            &params,
        )
        .await?
        .first()
        .map(row_of);
    let mut renamed_params = params.clone();
    renamed_params.push(Param::from(site.label()));
    let renamed = db.query("UPDATE review_sources SET name = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND name <> $4 RETURNING id", &renamed_params).await?.first().map(row_of);
    for review in &reviews {
        ctx.activity.event(review_saved(review));
    }
    if !reviews.is_empty() || details.is_some() || renamed.is_some() {
        let ids: Vec<String> = reviews.iter().map(id_of).collect();
        let detail_ids: Vec<String> = details.iter().map(|d| text(field(d, "id"))).collect();
        db.query("SELECT public.marketing_forget_review_lines($1::uuid[], $2::uuid[])", &[Param::array(&ids), Param::array(&detail_ids)]).await?;
        ctx.activity.event(BusinessEventInput::new(
            "reputation.source.forgotten",
            obj(vec![("sourceId", json!(id_of(source))), ("site", json!(madops_base::z::value_string(field(source, "site")))), ("reviews", json!(reviews.len()))]),
        ));
    }
    Ok(Forgotten { reviews: reviews.len(), details: details.is_some(), renamed: renamed.is_some() })
}

async fn review_sources_forget(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let event: DueEvent = serde_json::from_value(input).map_err(|e| Error::other(e.to_string()))?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let none = json!({ "sourceId": null, "reviews": 0 });
    if !take_due(db, &event.event_id).await? {
        return Ok(kept(&ctx, none));
    }
    let id = match event.data.get("sourceId") {
        Some(v @ Value::String(s)) if ID.parse(v).is_ok() => s.clone(),
        _ => return Ok(kept(&ctx, none)),
    };
    let quiet = json!({ "sourceId": id, "reviews": 0 });
    let source = db
        .query("SELECT * FROM review_sources WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(id.as_str())])
        .await?
        .first()
        .map(row_of);
    let Some(source) = source.filter(|s| field(s, "status").as_str() != Some("connected")) else { return Ok(kept(&ctx, quiet)) };
    let sites = sites_of(&ctx).await?;
    let Some(site) = sites.get(&madops_base::z::value_string(field(&source, "site"))).filter(|s| !s.fact("keeps").is_null()) else { return Ok(kept(&ctx, quiet)) };
    let got = forget_source(&ctx, db, &place, site, &source).await?;
    let out = json!({ "sourceId": id, "reviews": got.reviews });
    Ok(if got.reviews > 0 || got.details || got.renamed { out } else { kept(&ctx, out) })
}

pub fn source_forget_tools() -> Vec<Tool> {
    vec![
        // review-sources.forget
        record_tool(Tool {
            name: "review-sources.forget",
            title: "Forget what a review site answered for a location",
            description: "For the platform's timers only: forgets what a review site whose terms limit how long its content may be kept (Google Business Profile) answered for a location that was disconnected or whose access the site took back, unless it is connected again: its reviews lose their words, author and replies and show as removed at the site, its details go and it is named by the site; Metrics and the Activity log forget the same. Connecting it again reads it anew.",
            input: due_event(),
            output: z::object([("sourceId", ID.clone().nullable()), ("reviews", z::number().int())]),
            tables: vec!["reviews", "business_profiles", "review_sources"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("What the site answered is forgotten for good; connecting the location again reads it anew."),
            principals: vec![PrincipalKind::System],
            purges: true,
            permission: Permission { module: "reputation", action: RoleAction::ManageSettings },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: None },
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": "review-sources.forget-due", "recordKind": null, "recordId": null, "data": { "sourceId": EXAMPLE_ID }, "activityId": null, "occurredAt": "2027-01-18T09:00:00.000Z" })],
            handler: handler(review_sources_forget),
            ..Tool::default()
        }),
    ]
}
