// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

#![recursion_limit = "512"]

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::context::Ctx;
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::record::state::UndoItem;
use madops_base::record::{
    ACCOUNT_PLAN_LIMIT, ExportFound, FileOwner, FindExport, KindHooks, Leaving, MadeBy, Place, RecordUndoTarget, Restored, count_moves, db_of, export_owner, one, read_holds, reads_contacts, refuse_undo_past_account_plan, register_kind_hooks, text,
};
use madops_base::tool::RoleAction;
use madops_base::visibility::RecordVisibility;
use madops_base::{Module, Platform};
use serde_json::Value;

pub mod availability;
pub mod booking;
pub mod calendar;
mod defs;
pub mod metrics_backfill;
pub mod relay;
pub mod schemas;
pub mod sight;
mod spoken_data;
pub mod store;
pub mod sync;
pub mod time;
pub mod timeline;
pub mod tools;
pub mod undo;
mod zone_names;

use store::{ObjectUndo, kinds};
use tools::calendars::{CALENDARS, copies_follow_title, outside_title};
use tools::connections::{CONNECTION_CHOICES, ConnectionChoicesUndo};

struct CalendarUndo;

async fn live_count(db: &Db, sql: &str, params: Vec<madops_base::db::Param>) -> Result<i64, Error> {
    Ok(one(db, sql, &params).await?.and_then(|r| r.i64("n")).unwrap_or(0))
}

#[async_trait]
impl RecordUndoTarget for CalendarUndo {
    fn includes(&self) -> Vec<String> {
        vec![ACCOUNT_PLAN_LIMIT.to_owned()]
    }

    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        ObjectUndo.lock_version(db, place, record_id).await
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, was: Option<&Value>, ctx: Option<&Ctx>) -> Result<Restored, Error> {
        ObjectUndo.restore(db, place, record_id, state, was, ctx).await
    }

    async fn describe(&self, db: &Db, place: &Place, record_id: &str, visibility: &RecordVisibility) -> Result<Option<String>, Error> {
        ObjectUndo.describe(db, place, record_id, visibility).await
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        for item in items {
            let Some(was) = item.was.as_ref().filter(|w| w.is_object()) else { continue };
            let found = store::find_object(db_of(ctx)?, place, kinds::CALENDAR, &item.record_id, store::Find { lock: false, trash: true }).await?;
            let Some(now) = found else { continue };
            if outside_title(&now.data) != outside_title(was) {
                copies_follow_title(db_of(ctx)?, place, &item.record_id, ctx.now()).await?;
            }
            booking::reminders_follow_rules(db_of(ctx)?, place, &item.record_id, was, &now.data, true, ctx.now()).await?;
            tools::waitlist::look_again(db_of(ctx)?, &item.record_id, ctx.now()).await?;
        }
        let from_trash: Vec<String> = items.iter().filter(|i| i.was.as_ref().and_then(|w| w.as_object()).is_some_and(|w| w.get("deletedAt").is_some_and(|d| !d.is_null()))).map(|i| i.record_id.clone()).collect();
        if from_trash.is_empty() {
            return Ok(());
        }
        let db = db_of(ctx)?;
        let back = live_count(
            db,
            "SELECT count(*)::int AS n FROM calendar_objects WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3 AND id = ANY ($4::uuid[]) AND deleted_at IS NULL",
            vec![text(&place.sub_account_id), text(&place.account_id), text(kinds::CALENDAR), madops_base::db::Param::from_value(&serde_json::json!(from_trash))],
        )
        .await?;
        refuse_undo_past_account_plan(ctx, &place.account_id, Some(&place.sub_account_id), CALENDARS, back, || {
            live_count(
                db,
                "SELECT count(*)::int AS n FROM calendar_objects WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3 AND deleted_at IS NULL",
                vec![text(&place.sub_account_id), text(&place.account_id), text(kinds::CALENDAR)],
            )
        })
        .await
    }
}

struct ConnectionUndo;

#[async_trait]
impl RecordUndoTarget for ConnectionUndo {
    fn history_kinds(&self) -> Option<Vec<String>> {
        Some(vec![CONNECTION_CHOICES.to_owned()])
    }

    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        ObjectUndo.lock_version(db, place, record_id).await
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, was: Option<&Value>, ctx: Option<&Ctx>) -> Result<Restored, Error> {
        ObjectUndo.restore(db, place, record_id, state, was, ctx).await
    }

    async fn describe(&self, db: &Db, place: &Place, record_id: &str, visibility: &RecordVisibility) -> Result<Option<String>, Error> {
        ObjectUndo.describe(db, place, record_id, visibility).await
    }
}

struct FindBookingExport;

#[async_trait]
impl FindExport for FindBookingExport {
    async fn find(&self, ctx: &Ctx, place: &Place, owner_id: &str) -> Result<Option<ExportFound>, Error> {
        let Some(db) = ctx.db.as_ref() else { return Ok(None) };
        let found = one(
            db,
            "SELECT data->>'by' AS by, data->'holds' AS holds FROM calendar_objects WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3 AND id = $4",
            &[text(&place.sub_account_id), text(&place.account_id), text(kinds::EXPORT), text(owner_id)],
        )
        .await?;
        let Some(row) = found else { return Ok(None) };
        let holds = row.value("holds");
        Ok(Some(ExportFound { made_by: Some(MadeBy { kind: None, id: None, for_user: row.str("by") }), holds: read_holds(&holds) }))
    }
}

fn undo_targets() -> Vec<(String, Arc<dyn RecordUndoTarget>)> {
    let mut out: Vec<(String, Arc<dyn RecordUndoTarget>)> = Vec::new();
    for kind in kinds::ALL {
        let target: Arc<dyn RecordUndoTarget> = match kind {
            kinds::CALENDAR => Arc::new(CalendarUndo),
            kinds::CONNECTION => Arc::new(ConnectionUndo),
            _ => Arc::new(ObjectUndo),
        };
        out.push((kind.to_owned(), target));
    }
    out.push((CONNECTION_CHOICES.to_owned(), Arc::new(ConnectionChoicesUndo)));
    out.push((booking::BOOKING_KIND.to_owned(), Arc::new(undo::BookingUndo)));
    out
}

fn register_hooks() {
    register_kind_hooks(
        booking::BOOKING_KIND,
        KindHooks {
            sees: Some(Arc::new(|ctx, place, records| {
                Box::pin(async move {
                    let (named, others): (Vec<_>, Vec<_>) = records.into_iter().map(|r| r.id).partition(|id| ctx.visibility.record_ids.as_ref().is_some_and(|ids| ids.contains(id)));
                    let db = db_of(&ctx)?;
                    let seen = booking::visible_only(&ctx, db, &place, booking::load_bookings(db, &place, &others).await?).await?;
                    Ok(named.into_iter().chain(seen.into_iter().map(|b| b.id)).collect())
                })
            })),
            query_admin: Some(CALENDARS.to_owned()),
            query: Some(Arc::new(|ctx, place, _admin| Box::pin(sight::booking_sight(ctx, place)))),
            notification_names: Some(Arc::new(|ctx, place, ids| Box::pin(tools::bookings::notification_names(ctx, place, ids)))),
            leaving: Some(Leaving {
                held: Arc::new(|db, account_id, users| Box::pin(tools::people::held(db, account_id, users))),
                give: Arc::new(|ctx, place, to| Box::pin(tools::people::give(ctx, place, to))),
            }),
            logged_as: Some(Arc::new(|ctx, place, mut booking, _hidden| {
                Box::pin(async move {
                    let paid = booking["payment"]["status"].as_str().is_some_and(|status| status != "none");
                    if (paid || !booking["total"].is_null()) && !booking::sees_amounts(&ctx, &place).await? {
                        booking::hide_amounts(&mut booking);
                    }
                    let mine = ctx.visibility.viewer_id.as_ref().is_some_and(|me| booking["userIds"].as_array().is_some_and(|ids| ids.iter().any(|id| id == me)));
                    if booking["answers"].is_object() && !mine && !reads_contacts(&ctx, &place).await? {
                        booking::hide_given(&mut booking);
                    }
                    Ok(booking)
                })
            })),
            ..KindHooks::default()
        },
        "",
    );
    register_kind_hooks(
        timeline::BOOKING_TIMELINE,
        KindHooks {
            timeline: Some(Arc::new(|ctx, place, subject| Box::pin(timeline::booking_timeline(ctx, place, subject)))),
            merged: Some(Arc::new(|ctx, place, merge| Box::pin(booking::follow_booking_merge(ctx, place, merge)))),
            merge_check: Some(Arc::new(|ctx, place, merge| Box::pin(async move { count_moves(&ctx, &place, &merge, &[("appointments", booking::MOVING)]).await }))),
            followers: Some(Arc::new(|db, place, moved| Box::pin(async move { tools::trash::bookings_following_contacts(&db, &place, &moved).await }))),
            ahead: Some(Arc::new(|db, place, ids, now| Box::pin(async move { tools::trash::appointments_ahead(&db, &place, &ids, now).await }))),
            before_undo_lock: Some(Arc::new(|db, place, lines| Box::pin(async move { tools::trash::plan_follow_for_undo(&db, &place, &lines).await }))),
            ..KindHooks::default()
        },
        "",
    );
    register_kind_hooks(
        kinds::BLOCK,
        KindHooks { logged_as: Some(Arc::new(|ctx, _place, block, _hidden| Box::pin(async move { Ok(tools::blocks::block_seen(&ctx, block)) }))), sees_objects: Some(Arc::new(|ctx, place, ids| Box::pin(sight::objects_seen(ctx, place, ids)))), ..KindHooks::default() },
        "",
    );
    for kind in [kinds::CALENDAR, kinds::LINK, kinds::HANDOVER, tools::waitlist::WAITING] {
        register_kind_hooks(kind, KindHooks { sees_objects: Some(Arc::new(|ctx, place, ids| Box::pin(sight::objects_seen(ctx, place, ids)))), ..KindHooks::default() }, "");
    }
    for kind in [kinds::CONNECTION, CONNECTION_CHOICES, kinds::CLASH] {
        let own = (kind == kinds::CONNECTION).then(tools::connections::own_connections);
        register_kind_hooks(kind, KindHooks { private: true, own, ..KindHooks::default() }, "");
    }
}

fn provide(platform: &Platform) {
    register_hooks();
    sync::put_platform(platform);
}

#[cfg(feature = "harness")]
async fn bridge_fakes(platform: &Platform, bridge: Arc<dyn madops_base::harness::HarnessBridge>) -> Result<(), Error> {
    use madops_base::seams::calendar_providers::bridged::BridgedOutsideProvider;
    use madops_base::seams::calendar_providers::{OutsideKind, OutsideMethod, register_outside_provider};
    #[derive(serde::Deserialize)]
    struct Provider {
        name: String,
        kind: OutsideKind,
        offers: Vec<OutsideMethod>,
    }
    let providers: Vec<Provider> = madops_base::harness::bridged(bridge.as_ref(), "fakes/calendar-providers/outside", &serde_json::json!({})).await?;
    for Provider { name, kind, offers } in providers {
        let provider = BridgedOutsideProvider::new(bridge.clone(), &name, kind, offers);
        register_outside_provider(&platform.seams, name, Arc::new(provider));
    }
    Ok(())
}

#[cfg(feature = "harness")]
fn harness(module: Module) -> Module {
    use madops_base::seams::calendar_providers::Notice;
    use madops_base::seams::calendar_providers::bridged::notice_hub;
    module
        .harness("settle", |platform, _input| async move {
            sync::sync_round(&platform).await?;
            Ok(serde_json::json!({}))
        })
        .harness("notice", |_platform, input| async move {
            let provider = input.get("provider").and_then(Value::as_str).unwrap_or_default().to_owned();
            let notice = Notice {
                account: input.get("account").and_then(Value::as_str).unwrap_or_default().to_owned(),
                user_id: input.get("userId").and_then(Value::as_str).unwrap_or_default().to_owned(),
                event_id: input.get("eventId").and_then(Value::as_str).map(str::to_owned),
                revoked: input.get("revoked").and_then(Value::as_bool).unwrap_or(false),
            };
            notice_hub(&provider).deliver(notice).await;
            Ok(serde_json::json!({}))
        })
}

pub fn module() -> Module {
    let mut module = Module::new("calendars").tools(madops_base::cloud::setup("calendars", &["calendar"], &["googleCalendar"], &["calendarIssues"], None, false)).tools(tools::all()).tools(metrics_backfill::tools()).provide(provide);
    for (kind, target) in undo_targets() {
        module = module.keyed::<dyn RecordUndoTarget>(kind, target);
    }
    let owner: Arc<dyn FileOwner> = export_owner(CALENDARS, RoleAction::Export, Arc::new(FindBookingExport));
    let module = module
        .keyed::<dyn FileOwner>(kinds::EXPORT, owner)
        .routes(sync::callback_routes)
        .at_start("calendar providers", |platform| async move {
            relay::install(platform.clone()).await?;
            sync::listen_for_notices(&platform);
            Ok(())
        })
        .worker("calendars.sync", 150, |platform| async move { sync::sync_round(&platform).await })
        .worker("calendars.metrics-backfill", metrics_backfill::BACKFILL_EVERY_MS, metrics_backfill::backfill_once);
    #[cfg(feature = "harness")]
    let module = harness(module);
    module
}
