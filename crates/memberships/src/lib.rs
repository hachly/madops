// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use axum::http::Method;
use madops_base::front::erasing::{ERASE_EVERY_MS, Pass};
use madops_base::identity::authenticate::MemberLookup;
use madops_base::permission::{MemberAccess, Source};
use madops_base::record::{FileOwner, KindHooks, PORTAL_FILES, RecordUndoTarget, RightOwner, register_kind_hooks};
use madops_base::seams::declared::media::put_media_links;
use madops_base::{Module, Platform};

pub mod access;
pub mod community;
pub mod courses;
pub mod deps;
pub mod files;
pub mod headcount;
pub mod members;
pub mod openings;
pub mod pages;
pub mod points;
pub mod portal;
pub mod posts;
pub mod progress;
pub mod store;
pub mod tools;
pub mod util;
pub mod video;
pub mod visits;

use video::removals;

struct StartError(String);

fn provide(platform: &Platform) {
    match deps::Deps::new(platform) {
        Ok(own) => {
            put_media_links(&platform.seams, own.signer.clone());
            platform.seams.put::<deps::Deps>(Arc::new(own));
        }
        Err(error) => platform.seams.put(Arc::new(StartError(error.to_string()))),
    }
    platform.seams.add::<dyn Source<MemberAccess>>(Arc::new(members::MemberSource { database: platform.database.clone() }));
    platform.seams.put::<dyn MemberLookup>(Arc::new(members::MemberSubjects { database: platform.database.clone() }));
    madops_base::seams::declared::reporting::add_metrics(&platform.seams, headcount::metrics());
    register_kind_hooks(
        "memberships-channels",
        KindHooks {
            merged: Some(Arc::new(|ctx, place, merge| Box::pin(async move { community::follow_channel_merge(&ctx, &place, &merge).await }))),
            merge_check: Some(Arc::new(|ctx, place, merge| Box::pin(async move { community::channel_merge_check(&ctx, &place, &merge).await }))),
            ..KindHooks::default()
        },
        "",
    );
}

fn media_routes(platform: &Platform) -> axum::Router {
    let Some(media) = platform.seams.find::<deps::Deps>().and_then(|own| own.media.clone()) else { return axum::Router::new() };
    let host = media.host();
    madops_base::front::routes::routes(platform)
        .on(Method::GET, "*", Some(Arc::new(move |asked: &str| asked == host)), move |request| {
            let media = media.clone();
            async move { media.fetch(request).await }
        })
        .done()
}

async fn drain_videos(platform: Platform) -> Result<(), madops_base::error::Error> {
    let Some(own) = platform.seams.find::<deps::Deps>() else { return Ok(()) };
    own.videos.drain(&platform).await
}

fn undo_targets() -> Vec<(String, Arc<dyn RecordUndoTarget>)> {
    let mut out: Vec<(String, Arc<dyn RecordUndoTarget>)> = vec![
        (portal::PORTAL_LINE.to_owned(), Arc::new(portal::PortalUndo)),
        (members::MEMBER_LINE.to_owned(), Arc::new(members::MemberUndo)),
        (access::ENTITLEMENT_LINE.to_owned(), Arc::new(access::EntitlementUndo)),
        (progress::PROGRESS_LINE.to_owned(), Arc::new(progress::ProgressUndo)),
        (video::videos::VIDEO_LINE.to_owned(), Arc::new(video::videos::VideoUndo)),
        (community::GROUP_MEMBER_LINE.to_owned(), Arc::new(community::GroupMemberUndo)),
        (posts::POST_LINE.to_owned(), Arc::new(posts::PostUndo)),
        (points::POINTS_LINE.to_owned(), Arc::new(points::PointsUndo)),
        (points::BADGE_AWARD_LINE.to_owned(), Arc::new(points::AwardUndo)),
        (tools::certificates::CERTIFICATE_LINE.to_owned(), Arc::new(tools::certificates::CertificateUndo)),
        (tools::assessments::ATTEMPT_LINE.to_owned(), Arc::new(tools::assessments::AttemptUndo)),
        (files::SHARE_LINE.to_owned(), Arc::new(files::ShareUndo)),
        (visits::VISITS_LINE.to_owned(), Arc::new(visits::VisitsUndo)),
    ];
    for kind in store::KINDS {
        out.push((store::line_kind(kind), Arc::new(store::ObjectUndo { kind })));
    }
    out.push((store::line_kind("event"), Arc::new(tools::events::EventUndo)));
    out
}

pub fn module() -> Module {
    let mut module = Module::new("memberships").tools(tools::all()).provide(provide).at_start("media", |platform| async move {
        if let Some(error) = platform.seams.find::<StartError>() {
            return Err(madops_base::error::Error::other(error.0.clone()));
        }
        Ok(())
    });
    for (kind, target) in undo_targets() {
        module = module.keyed::<dyn RecordUndoTarget>(kind, target);
    }
    let module = module
        .keyed::<dyn FileOwner>(files::SHARE_OWNER, Arc::new(files::ShareFileOwner))
        .keyed::<dyn FileOwner>(PORTAL_FILES, Arc::new(RightOwner(store::MEMBERSHIPS)))
        .routes(media_routes)
        .worker("memberships.videos", 2000, drain_videos)
        .worker(removals::WORKER, ERASE_EVERY_MS, |platform| removals::remove_files(platform, Pass::Worker))
        .worker(openings::WORKER, openings::EVERY_MS, openings::follow)
        .worker(headcount::WORKER, openings::EVERY_MS, headcount::follow);
    #[cfg(feature = "harness")]
    let module = harness(module);
    module
}

#[cfg(feature = "harness")]
fn harness(module: Module) -> Module {
    module.harness("settle", |platform, _input| async move {
        drain_videos(platform).await?;
        Ok(serde_json::json!({}))
    }).harness("advance", |platform, _input| async move {
        openings::follow(platform.clone()).await?;
        headcount::follow(platform.clone()).await?;
        removals::remove_files(platform, Pass::Now).await?;
        Ok(serde_json::json!({}))
    })
}
