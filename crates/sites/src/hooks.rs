// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::record::hooks::{KindHooks, MergeCheck, register_kind_hooks};

use crate::forms::store::{answers_timeline, follow_submission_merge, submission_merge_check};
use crate::webinars::{REGISTRANT_KIND, follow_registrant_merge, registrant_logged_as, registrant_merge_check};

pub fn register_hooks() {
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
