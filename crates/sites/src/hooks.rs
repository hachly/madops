// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::Arc;

use madops_base::context::Ctx;
use madops_base::db::{Param, Row};
use madops_base::error::Error;
use madops_base::record::hooks::{KindHooks, MergeCheck, register_kind_hooks};
use madops_base::record::util::acting_user;
use madops_base::record::{Place, db_of, may_do, rows};
use madops_base::tool::RoleAction;

use crate::forms::store::{answers_timeline, follow_submission_merge, submission_merge_check};
use crate::tools::generate::GENERATION_KIND;
use crate::webinars::{REGISTRANT_KIND, follow_registrant_merge, registrant_logged_as, registrant_merge_check};

async fn open_work(ctx: Ctx, place: Place, ids: Vec<String>) -> Result<BTreeMap<String, String>, Error> {
    let Some(owner) = acting_user(&ctx.tenant) else { return Ok(BTreeMap::new()) };
    if !may_do(&ctx, &place, "sites", RoleAction::Edit).await? {
        return Ok(BTreeMap::new());
    }
    let sql = "SELECT id::text AS id, project_id::text AS project FROM sites_work WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND state->>'owner' = $4";
    let found = rows(db_of(&ctx)?, sql, &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::array(&ids), Param::from(owner)]).await?;
    let reached = |r: &Row| ctx.visibility.record_ids.as_ref().is_none_or(|ids| ids.contains(&r.string("project")));
    Ok(found.iter().filter(|r| reached(r)).map(|r| (r.string("id"), String::new())).collect())
}

async fn open_generations(ctx: Ctx, place: Place, ids: Vec<String>) -> Result<BTreeMap<String, String>, Error> {
    let sql = "SELECT id::text AS id FROM sites_generations WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND state->>'kind' IS DISTINCT FROM 'studio'";
    let found = rows(db_of(&ctx)?, sql, &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::array(&ids)]).await?;
    Ok(found.iter().map(|r| (r.string("id"), String::new())).collect())
}

pub fn register_hooks() {
    register_kind_hooks("sites-work", KindHooks { notification_names: Some(Arc::new(|ctx, place, ids| Box::pin(open_work(ctx, place, ids)))), ..KindHooks::default() }, "");
    register_kind_hooks(GENERATION_KIND, KindHooks { notification_names: Some(Arc::new(|ctx, place, ids| Box::pin(open_generations(ctx, place, ids)))), ..KindHooks::default() }, "");
    register_kind_hooks(
        crate::visitors::VISIT_KIND,
        KindHooks { timeline: Some(Arc::new(|ctx, place, subject| Box::pin(async move { crate::tools::tracking::visit_timeline(&ctx, &place, &subject).await }))), ..KindHooks::default() },
        "",
    );
    register_kind_hooks(
        "sites-form-answers",
        KindHooks { timeline: Some(Arc::new(|ctx, place, subject| Box::pin(async move { answers_timeline(&ctx, &place, &subject).await }))), ..KindHooks::default() },
        "",
    );
    register_kind_hooks(
        REGISTRANT_KIND,
        KindHooks {
            logged_as: Some(Arc::new(|_ctx, _place, snapshot, hidden| Box::pin(async move { Ok(registrant_logged_as(snapshot, &hidden)) }))),
            merged: Some(Arc::new(|ctx, place, merge| {
                Box::pin(async move {
                    follow_submission_merge(&ctx, &place, &merge).await?;
                    follow_registrant_merge(&ctx, &place, &merge).await?;
                    crate::visitors::follow_device_merge(&ctx, &place, &merge).await
                })
            })),
            merge_check: Some(Arc::new(|ctx, place, merge| {
                Box::pin(async move {
                    let forms = submission_merge_check(&ctx, &place, &merge).await?;
                    let webinars = registrant_merge_check(&ctx, &place, &merge).await?;
                    let mut check = MergeCheck::default();
                    for (k, v) in forms.moves.into_iter().chain(webinars.moves) {
                        check.moves.insert(k, v);
                    }
                    Ok(check)
                })
            })),
            ..KindHooks::default()
        },
        "",
    );
}
