// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::Platform;
use madops_base::context::Ctx;
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::record::Place;
use madops_base::record::state::{AfterProvider, RecordUndoTarget, Restored, UndoItem};
use madops_base::visibility::RecordVisibility;
use axum::http::Method;
use madops_base::tool::{RoleAction, Tool};
use serde_json::Value;

use marketing::common::CAMPAIGN;
use objects::Row;

pub mod ad_bidding;
pub mod ad_keywords;
pub mod agents;
pub mod feeds;
#[cfg(feature = "harness")]
pub mod harness;
pub mod marketing;
pub mod metrics;
pub mod networks;
pub mod objects;
pub mod outside;
pub mod providers;
pub mod reputation;

pub fn tools() -> Vec<Tool> {
    let mut all = Vec::new();
    all.extend(reputation::sources::source_tools());
    all.extend(reputation::forget::source_forget_tools());
    all.extend(reputation::reviews::review_tools());
    all.extend(reputation::requests::request_tools());
    all.extend(reputation::page::page_tools());
    all.extend(reputation::preferences::preference_tools());
    all.extend(reputation::ai::ai_tools());
    all.extend(reputation::qr::qr_tools());
    all.extend(reputation::overview::overview_tools());
    all.extend(reputation::review_links::review_link_tools());
    all.extend(marketing::accounts::account_tools());
    all.extend(marketing::posts::post_tools());
    all.extend(marketing::post_values::post_value_tools());
    all.extend(marketing::sync::sync_tools());
    all.extend(marketing::forget::forget_tools());
    all.extend(marketing::dispatch::dispatch_tools());
    all.extend(marketing::calendar::calendar_tools());
    all.extend(marketing::approvals::approval_tools());
    all.extend(marketing::templates::template_tools());
    all.extend(marketing::invites::invite_tools());
    all.extend(marketing::bulk::bulk_tools());
    all.extend(marketing::rss::feed_tools());
    all.extend(marketing::insights::insight_tools());
    all.extend(marketing::email_campaigns::email_campaign_tools());
    all.extend(marketing::email_list::email_list_tools());
    all.extend(marketing::email_sends::email_send_tools());
    all.extend(marketing::email_stats::email_stats_tools());
    all.extend(marketing::email_ab::email_ab_tools());
    all.extend(marketing::email_rss::email_rss_tools());
    all.extend(reputation::widgets::widget_tools());
    all.extend(reputation::profile::profile_tools());
    all.extend(reputation::competitors::competitor_tools());
    all.extend(reputation::testimonials::testimonial_tools());
    all.extend(reputation::collectors::collector_tools());
    all.extend(marketing::ads::accounts::ad_account_tools());
    all.extend(marketing::ads::levels::level_tools());
    all.extend(marketing::ads::ads::ad_tools());
    all.extend(marketing::ads::google_lead_webhook::google_lead_tools());
    all.extend(marketing::ads::remove::remove_tools());
    all.extend(marketing::ads::sync::ad_sync_tools());
    all.extend(marketing::ads::rules::rule_tools());
    all.extend(marketing::ads::draft::draft_tools());
    all.extend(marketing::ads::studio::studio_tools());
    all.extend(marketing::ads::audiences::audience_tools());
    all.extend(marketing::ads::conversions::conversion_tools());
    all.extend(marketing::ads::leads::lead_tools());
    all.extend(marketing::ads::new_contacts::new_contact_tools());
    all
}

type Now = Arc<dyn Fn() -> i64 + Send + Sync>;

const GONE: [&str; 6] = ["publishing", "published", "partly-published", "sending", "sent", "removed"];

struct CampaignHooks {
    now: Now,
    seams: madops_base::seams::Seams,
}

#[async_trait::async_trait]
impl objects::UndoHooks for CampaignHooks {
    async fn check(&self, db: &Db, place: &Place, id: &str, state: &Value) -> Result<(), Error> {
        use objects::{field, load_row, same_stored};
        let row = load_row(db, place, &CAMPAIGN, id, false).await?;
        let Some(row) = row else { return Ok(()) };
        if let Some(was) = state.as_object()
            && CAMPAIGN.columns.iter().all(|c| *c == "folder_id" || same_stored(was.get(*c).unwrap_or(&Value::Null), field(&row, c)))
        {
            return Ok(());
        }
        if field(&row, "type").as_str() != Some("ad") && GONE.contains(&madops_base::z::value_string(field(&row, "status")).as_str()) {
            return Err(ToolError::new(ErrorCode::InvalidInput, "A post that went out cannot be undone; delete it to ask the network to remove it.").into());
        }
        if field(&row, "type").as_str() == Some("email")
            && let Some(was) = state.as_object()
        {
            let jobs = objects::str_list(field(&row, "bulk_job_ids"));
            if was.get("status").and_then(Value::as_str) == Some("scheduled") && (jobs.is_empty() || !same_stored(was.get("scheduled_at").unwrap_or(&Value::Null), field(&row, "scheduled_at"))) {
                return Err(ToolError::new(ErrorCode::InvalidInput, "An email Campaign's send is fixed once scheduled: move it with campaigns.reschedule, or send it again with email-campaigns.schedule.").into());
            }
        }
        Ok(())
    }

    async fn may_undo(&self, ctx: &Ctx, place: &Place, id: &str) -> Result<(), Error> {
        marketing::ads::ads::ad_undo_hold(ctx, place, id).await
    }

    async fn provider(&self, db: &Db, place: &Place, id: &str, state: &Value, _ctx: Option<&Ctx>) -> Result<Option<AfterProvider>, Error> {
        marketing::ads::ads::ad_campaign_undo_provider(&self.seams, db, place, id, state).await
    }

    fn has_provider(&self) -> bool {
        true
    }

    async fn after(&self, db: &Db, place: &Place, was: Option<&Row>, row: Option<&Row>, _state: &Value) -> Result<(), Error> {
        use objects::{field, id_of};
        let (Some(row), Some(was)) = (row, was) else { return Ok(()) };
        if field(row, "type").as_str() == Some("ad") {
            return Ok(());
        }
        let now = (self.now)();
        if !field(row, "deleted_at").is_null() && field(was, "deleted_at").is_null() {
            marketing::posts::hold_targets(db, place, &id_of(row)).await?;
            marketing::approval_state::watch_approval(db, row, now).await?;
            return Ok(());
        }
        let second = |v: &Value| if v.is_null() { None } else { v.as_str().and_then(madops_base::js::date_parse).map(|ms| ms.div_euclid(1000)) };
        let moved = second(field(was, "scheduled_at")) != second(field(row, "scheduled_at"));
        let status = field(row, "status").as_str();
        let was_status = field(was, "status").as_str();
        if status == Some("scheduled") && (moved || was_status != Some("scheduled")) {
            marketing::calendar::requeue(db, place, row, now).await?;
        } else if was_status == Some("scheduled") && status != Some("scheduled") {
            marketing::posts::hold_targets(db, place, &id_of(row)).await?;
        }
        if moved || was_status != status || (!field(was, "deleted_at").is_null() && field(row, "deleted_at").is_null()) {
            marketing::approval_state::watch_approval(db, row, now).await?;
        }
        Ok(())
    }
}

struct CampaignUndo {
    inner: objects::ObjectUndo,
}

#[async_trait::async_trait]
impl RecordUndoTarget for CampaignUndo {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        self.inner.lock_version(db, place, record_id).await
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, was: Option<&Value>, ctx: Option<&Ctx>) -> Result<Restored, Error> {
        use objects::same_stored;
        let after = was.and_then(Value::as_object);
        if let (Some(before), Some(after)) = (state.as_object(), after)
            && before.get("type").and_then(Value::as_str) == Some("social")
            && before.get("outside").and_then(Value::as_bool) == Some(true)
            && after.get("outside").and_then(Value::as_bool) == Some(true)
        {
            let null = Value::Null;
            let changed: Vec<&str> = CAMPAIGN.columns.iter().copied().filter(|c| !same_stored(before.get(*c).unwrap_or(&null), after.get(*c).unwrap_or(&null))).collect();
            if !changed.is_empty() && changed.iter().all(|c| matches!(*c, "notes" | "tags" | "folder_id")) {
                let metadata: serde_json::Map<String, Value> = changed.iter().map(|c| ((*c).to_owned(), before.get(*c).cloned().unwrap_or(Value::Null))).collect();
                let version = objects::restore_row(db, place, &CAMPAIGN, record_id, &Value::Object(metadata)).await?;
                return Ok(Restored { version, also_changed: None, put: None });
            }
        }
        self.inner.restore(db, place, record_id, state, was, ctx).await
    }

    async fn provider(&self, db: &Db, place: &Place, record_id: &str, state: &Value, ctx: Option<&Ctx>) -> Result<Option<AfterProvider>, Error> {
        self.inner.provider(db, place, record_id, state, ctx).await
    }

    fn has_provider(&self) -> bool {
        self.inner.has_provider()
    }

    async fn describe(&self, db: &Db, place: &Place, record_id: &str, visibility: &RecordVisibility) -> Result<Option<String>, Error> {
        self.inner.describe(db, place, record_id, visibility).await
    }

    fn right(&self) -> Option<(String, RoleAction)> {
        self.inner.right()
    }

    async fn may_undo(&self, ctx: &Ctx, place: &Place, record_id: &str) -> Result<(), Error> {
        self.inner.may_undo(ctx, place, record_id).await
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        self.inner.after_undo(ctx, place, items).await
    }
}

struct FeedHooks {
    now: Now,
}

#[async_trait::async_trait]
impl objects::UndoHooks for FeedHooks {
    async fn after(&self, db: &Db, _place: &Place, was: Option<&Row>, row: Option<&Row>, _state: &Value) -> Result<(), Error> {
        match row {
            Some(row) => marketing::rss::plan_feed(db, was, row, (self.now)()).await,
            None => Ok(()),
        }
    }
}

struct QueueHooks {
    now: Now,
}

struct CompetitorHooks {
    now: Now,
}

#[async_trait::async_trait]
impl objects::UndoHooks for CompetitorHooks {
    async fn after(&self, db: &Db, place: &Place, was: Option<&Row>, row: Option<&Row>, _state: &Value) -> Result<(), Error> {
        reputation::competitors::replan_after_undo(db, place, was, row, (self.now)()).await
    }
}

#[async_trait::async_trait]
impl objects::UndoHooks for QueueHooks {
    async fn after(&self, db: &Db, _place: &Place, _was: Option<&Row>, row: Option<&Row>, _state: &Value) -> Result<(), Error> {
        match row {
            Some(row) => marketing::bulk::plan_queue(db, row, (self.now)()).await,
            None => Ok(()),
        }
    }
}

fn undo_targets(platform: &Platform) {
    use marketing::common::{ACCOUNT, GROUP, TARGET};
    use objects::{undo_target, undo_target_with};
    let now: Now = {
        let platform = platform.clone();
        Arc::new(move || platform.now())
    };
    let add = |kind: &str, target: Arc<dyn RecordUndoTarget>| platform.add_keyed::<dyn RecordUndoTarget>(kind, target);
    let plain = [
        &reputation::common::REVIEW,
        &reputation::common::SOURCE,
        &reputation::settings::SETTINGS,
        &reputation::common::REQUEST,
        &reputation::common::FEEDBACK,
        &reputation::page::PAGE,
        &reputation::preferences::LAYOUT,
        &reputation::qr::QR,
        &ACCOUNT,
        &GROUP,
        &TARGET,
        &marketing::approvals::REVIEW_LINK,
        &marketing::templates::TEMPLATE,
        &marketing::invites::INVITE,
        &marketing::insights::COMPETITOR,
        &reputation::widgets::WIDGET,
        &reputation::collectors::COLLECTOR,
        &marketing::email_list::EMAIL_FOLDER,
        &marketing::ads::common::AD_ACCOUNT,
        &marketing::ads::audiences::AUDIENCE,
        &marketing::ads::conversions::CONVERSION_SETTINGS,
        &marketing::ads::conversions::CONVERSION,
        &marketing::ads::leads::LEAD_FORM,
    ];
    for kind in plain {
        add(kind.kind, Arc::new(undo_target(kind)));
    }
    add(reputation::profile::PROFILE.kind, Arc::new(reputation::profile::ProfileUndo { seams: platform.seams.clone() }));
    add(reputation::testimonials::TESTIMONIAL.kind, Arc::new(reputation::testimonials::testimonial_undo()));
    add(reputation::competitors::COMPETITORS.kind, Arc::new(undo_target_with(&reputation::competitors::COMPETITORS, Arc::new(CompetitorHooks { now: now.clone() }))));
    add(marketing::approval_state::APPROVAL.kind, Arc::new(marketing::approval_state::approval_undo_target()));
    add(marketing::email_rss::RSS.kind, Arc::new(marketing::email_rss::rss_undo(now.clone())));
    add(marketing::rss::FEED.kind, Arc::new(undo_target_with(&marketing::rss::FEED, Arc::new(FeedHooks { now: now.clone() }))));
    add(marketing::bulk::QUEUE.kind, Arc::new(undo_target_with(&marketing::bulk::QUEUE, Arc::new(QueueHooks { now: now.clone() }))));
    {
        use marketing::ads::levels::{AD_CAMPAIGN, AD_SET, Level, level_undo};
        add(marketing::ads::common::AD.kind, Arc::new(marketing::ads::ads::ad_undo(platform.seams.clone())));
        add(AD_CAMPAIGN.kind, Arc::new(level_undo(&AD_CAMPAIGN, Level::Campaign, platform.seams.clone())));
        add(AD_SET.kind, Arc::new(level_undo(&AD_SET, Level::AdSet, platform.seams.clone())));
        add(marketing::ads::rules::AD_RULE.kind, Arc::new(marketing::ads::rules::ad_rule_undo(now.clone())));
        add(marketing::ads::studio::AD_TEMPLATE.kind, Arc::new(marketing::ads::studio::ad_template_undo()));
    }
    add(CAMPAIGN.kind, Arc::new(CampaignUndo { inner: undo_target_with(&CAMPAIGN, Arc::new(CampaignHooks { now, seams: platform.seams.clone() })) }));
}

fn networks_for(platform: &Platform) -> providers::Networks {
    let live = live_networks(platform);
    providers::Networks { review_sites: live.review_sites(), social: live.social_list(), social_availability: live.availability(), ads: live.ads(), ..providers::no_networks(&platform.seams) }
}

fn bridged(platform: &Platform) -> bool {
    #[cfg(feature = "harness")]
    if madops_base::harness::bridge(&platform.seams).is_some() {
        return true;
    }
    let _ = platform;
    false
}

fn live_networks(platform: &Platform) -> Arc<networks::Live> {
    if let Some(live) = platform.seams.find::<networks::Live>() {
        return live;
    }
    let live = networks::Live::new(platform.clone());
    platform.seams.put::<networks::Live>(live.clone());
    live
}

pub fn module() -> madops_base::Module {
    let module = madops_base::Module::new("marketing").tools(madops_base::cloud::setup("marketing", &[], &["googleSocial", "metaSocial", "googleAds", "metaAds"], &["marketingIssues"], None, false)).tools(tools()).provide(|platform| {
        if !bridged(platform) {
            providers::put_networks(&platform.seams, Arc::new(networks_for(platform)));
            let live = live_networks(platform);
            madops_base::seams::engine::add_send_provider(&platform.seams, marketing::common::SOCIAL_CHANNEL, live.send_provider());
            if live.has_social_apps() {
                madops_base::seams::declared::platform::add_relay_own(&platform.seams, madops_base::seams::declared::platform::RelayProvider::Networks);
            }
        }
        #[cfg(feature = "harness")]
        if let Some(bridge) = madops_base::harness::bridge(&platform.seams) {
            use madops_base::seams::engine::{SendDeclared, add_send_provider, bridged_send_provider};
            let declared = SendDeclared { timeout_ms: Some(networks::provider::SOCIAL_SEND_TIMEOUT_MS), retry_without_receipt: None };
            add_send_provider(&platform.seams, marketing::common::SOCIAL_CHANNEL, bridged_send_provider(bridge, marketing::common::SOCIAL_CHANNEL, declared));
        }
        madops_base::seams::declared::reporting::add_metrics(&platform.seams, metrics::marketing_metrics());
        if let Ok(settings) = platform.settings() {
            marketing::ads::google_lead_webhook::put_hook_base(&platform.seams, &settings.hook_base);
        }
        madops_base::seams::declared::marketing::put_meta_lead_receiver(&platform.seams, marketing::ads::leads::meta_lead_receiver(platform));
        kind_hooks();
        undo_targets(platform);
        platform.add_keyed::<dyn madops_base::record::attachments::FileOwner>(reputation::testimonials::VIDEO_OWNER, Arc::new(reputation::testimonials::TestimonialFileOwner));
    });
    #[cfg(feature = "harness")]
    let module = module
        .at_start("marketing networks", harness::configure)
        .harness("social-send", harness::social_send)
        .harness("social-lookup", harness::social_lookup);
    module.routes(|platform| {
        let mut table = madops_base::front::routes::routes(platform);
        for method in [Method::GET, Method::POST, Method::PUT, Method::PATCH, Method::DELETE, Method::OPTIONS] {
            let platform = platform.clone();
            table = table.on(method, &format!("{}*", reputation::requests::REVIEW_LINK_PATH), None, move |request| reputation::review_links::review_link_answer(platform.clone(), request));
        }
        if platform.settings().is_ok() {
            use marketing::ads::google_lead_webhook::{HookBase, host_of};
            let seams = platform.seams.clone();
            let test: madops_base::front::routes::HostTest = Arc::new(move |given| seams.find::<HookBase>().is_some_and(|base| given == host_of(&base.0)));
            let live = live_networks(platform);
            let callback_host = (!bridged(platform)).then(|| test.clone());
            let platform = platform.clone();
            let path = format!("{}:account/:sub/:ad", marketing::ads::google_lead_webhook::PATH);
            table = table.on(Method::POST, &path, Some(test.clone()), move |request| marketing::ads::google_lead_webhook::google_lead_answer(platform.clone(), request));
            for method in [Method::GET, Method::POST, Method::PUT, Method::PATCH, Method::DELETE, Method::OPTIONS] {
                let live = live.clone();
                table = table.on(method, networks::CALLBACK_PATH, callback_host.clone(), move |request| {
                    let live = live.clone();
                    async move { live.callback(request).await }
                });
            }
        }
        table.done()
    })
}

fn kind_hooks() {
    use madops_base::record::hooks::{KindHooks, MergedHook, register_kind_hooks};
    let merged: MergedHook = Arc::new(|ctx, place, merge| {
        Box::pin(async move {
            if merge.kind != "contact" {
                return Ok(());
            }
            reputation::common::follow_review_merge(&ctx, &place, &merge.merged_id, &merge.kept_id).await
        })
    });
    register_kind_hooks(reputation::common::REVIEW.kind, KindHooks { timeline: Some(reputation::timeline::review_timeline()), merged: Some(merged), ..KindHooks::default() }, "marketing");
    register_kind_hooks(reputation::preferences::LAYOUT.kind, KindHooks { private: true, ..KindHooks::default() }, "marketing");
}
