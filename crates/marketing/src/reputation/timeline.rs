// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::Ctx;
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::record::access::may_do;
use madops_base::record::hooks::{TimelineEntry, TimelineHook, TimelineSubject};
use madops_base::record::{Place, db_of};
use madops_base::tool::RoleAction;

use crate::objects::{field, id_of, iso_or_null, js_number_value, js_slice, number, rows_of};
use crate::reputation::common::{REPUTATION, label_of, sites_of};

const TIMELINE_LIMIT: usize = 200;

async fn timeline(ctx: Ctx, place: Place, subject: TimelineSubject) -> Result<Vec<TimelineEntry>, Error> {
    if subject.record.kind != "contact" {
        return Ok(Vec::new());
    }
    let reviews = subject.types.iter().any(|t| t == "review");
    let requests = subject.types.iter().any(|t| t == "review-request");
    if (!reviews && !requests) || !may_do(&ctx, &place, REPUTATION, RoleAction::View).await? {
        return Ok(Vec::new());
    }
    let db = db_of(&ctx)?;
    let params = vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(subject.record.id.as_str())];
    let mut out = Vec::new();
    if reviews {
        let sites = sites_of(&ctx).await?;
        let found = rows_of(
            &db.query(
                &format!(
                    "SELECT id, site, rating, body, left_at FROM reviews WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND deleted_at IS NULL
         ORDER BY left_at DESC, id DESC LIMIT {TIMELINE_LIMIT}"
                ),
                &params,
            )
            .await?,
        );
        for r in &found {
            let words = madops_base::shared::js::trim(&madops_base::z::value_string(field(r, "body"))).to_owned();
            let site = madops_base::z::value_string(field(r, "site"));
            let rating = madops_base::json::stringify(&js_number_value(number(field(r, "rating"))));
            let summary = format!("{rating}-star review on {}{}", label_of(&sites, &site), if words.is_empty() { String::new() } else { format!(": {words}") });
            out.push(TimelineEntry {
                id: format!("review:{}", id_of(r)),
                type_: "review".into(),
                at: iso_or_null(field(r, "left_at")).unwrap_or_default(),
                ref_id: Some(id_of(r)),
                field: None,
                summary: js_slice(&summary, 0, Some(140)),
            });
        }
    }
    if requests {
        let found = rows_of(
            &db.query(
                &format!(
                    "SELECT id, channel, status, status_detail, sent_at, clicked_at FROM review_requests WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3
         ORDER BY sent_at DESC, id DESC LIMIT {TIMELINE_LIMIT}"
                ),
                &params,
            )
            .await?,
        );
        for r in &found {
            let by = match field(r, "channel").as_str() {
                Some("sms") => "text",
                Some("whatsapp") => "WhatsApp",
                _ => "email",
            };
            let detail = field(r, "status_detail").as_str().filter(|d| !d.is_empty()).map(|d| format!(": {d}")).unwrap_or_default();
            let what = if field(r, "status").as_str() == Some("blocked") {
                format!("Review request by {by} not sent{detail}")
            } else {
                format!("Review request sent by {by}{}", if field(r, "clicked_at").is_null() { "" } else { "; they picked a review site" })
            };
            out.push(TimelineEntry {
                id: format!("review-request:{}", id_of(r)),
                type_: "review-request".into(),
                at: iso_or_null(field(r, "sent_at")).unwrap_or_default(),
                ref_id: Some(id_of(r)),
                field: None,
                summary: js_slice(&what, 0, Some(140)),
            });
        }
    }
    Ok(out)
}

pub fn review_timeline() -> TimelineHook {
    Arc::new(|ctx, place, subject| Box::pin(timeline(ctx, place, subject)))
}
