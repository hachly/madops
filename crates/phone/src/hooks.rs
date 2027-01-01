// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;
use std::sync::Arc;

use async_trait::async_trait;
use madops_base::Platform;
use madops_base::context::Ctx;
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::js::truthy;
use madops_base::json::JsonObject;
use madops_base::record::attachments::FileOwner;
use madops_base::record::hooks::{KindHooks, LoggedAsHook, register_kind_hooks};
use madops_base::record::{AfterProvider, Place, RecordUndoTarget, Restored, UndoItem, db_of};
use madops_base::tool::RoleAction;
use serde_json::Value;

use crate::calls::{CALL, SOURCE, call_logged_as, source_call_facts};
use crate::common::{Deps, LOOKUP_ITEM, RECORDING_FILE, money_f, platform, priced_by, sees_call, shown_to};
use crate::leaving::leaving;
use crate::merge::{CALL_CONTACT, CallContactUndo, follow_call_merge, follow_moved_calls};
use crate::months::BoughtBackWith;
use crate::numbers::{CONNECT_NUMBER, DISCONNECT_NUMBER, NUMBER};
use crate::prices::month_item_word;
use crate::store::{LoadOptions, ObjectUndo, line_kind, load, where_of};
use crate::tools::agency::{CLIENT_DEFAULTS, EXPORT_KIND, WARNINGS, after_warnings_undo, export_logged_as};
use crate::tools::registrations::{brand_fee_item, brand_logged_as, bundle_logged_as, port_logged_as};
use crate::tools::settings::{mobile_free, verified};

pub const OBJECT_KINDS: [&str; 27] = [
    "number",
    "carrier-account",
    "bundle",
    "brand",
    "campaign",
    "port",
    "call",
    "outcome",
    "settings",
    "user-settings",
    "greeting",
    "drop-recording",
    "drop",
    "block",
    "lookup",
    "verified-number",
    "ivr",
    "pool",
    "source",
    "emergency-contacts",
    "own-carrier",
    "text-forward",
    "text-reply",
    "sender-name",
    "sender-name-registration",
    "client-defaults",
    "warning-settings",
];

const ACCOUNT_KINDS: [&str; 2] = ["emergency-contacts", CLIENT_DEFAULTS];

#[derive(Clone, Copy, PartialEq)]
enum After {
    Objects,
    Warnings,
}

struct PhoneUndo {
    base: Arc<ObjectUndo>,
    account: bool,
    after: After,
}

#[async_trait]
impl RecordUndoTarget for PhoneUndo {
    fn includes(&self) -> Vec<String> {
        vec![CONNECT_NUMBER.to_owned(), DISCONNECT_NUMBER.to_owned()]
    }

    fn has_provider(&self) -> bool {
        self.base.has_provider()
    }

    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        self.base.lock_version(db, place, record_id).await
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, was: Option<&Value>, ctx: Option<&Ctx>) -> Result<Restored, Error> {
        self.base.restore(db, place, record_id, state, was, ctx).await
    }

    async fn provider(&self, db: &Db, place: &Place, record_id: &str, state: &Value, ctx: Option<&Ctx>) -> Result<Option<AfterProvider>, Error> {
        self.base.provider(db, place, record_id, state, ctx).await
    }

    fn account(&self) -> Option<(String, RoleAction)> {
        self.account.then(|| ("phone".to_owned(), RoleAction::ManageSettings))
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        let db = db_of(ctx)?;
        if self.after == After::Warnings {
            if place.sub_account_id.is_empty() {
                after_warnings_undo(ctx, db, &place.account_id).await?;
            }
            return Ok(());
        }
        let where_ = where_of(place);
        for item in items {
            if let Some(source) = load(db, &where_, SOURCE, &item.record_id, LoadOptions { lock: false, trash: true }).await? {
                source_call_facts(ctx, db, &source).await?;
            }
            let Some(settings) = load(db, &where_, "user-settings", &item.record_id, LoadOptions::default()).await? else { continue };
            let to = settings.data.get("forwardTextsTo");
            if to.is_some_and(truthy) && verified(&settings.data) {
                let user = settings.data.get("userId").and_then(Value::as_str).unwrap_or("");
                mobile_free(db, &where_, user, to.and_then(Value::as_str).unwrap_or(""), "forwardTextsTo").await?;
            }
        }
        Ok(())
    }
}

struct RecordingOwner;

#[async_trait]
impl FileOwner for RecordingOwner {
    async fn can_open(&self, ctx: &Ctx, place: &Place, owner_id: &str, _file_id: Option<&str>) -> Result<bool, Error> {
        let db = db_of(ctx)?;
        let Some(call) = load(db, &where_of(place), CALL, owner_id, LoadOptions::default()).await? else { return Ok(false) };
        sees_call(ctx, &Value::Object(call.data)).await
    }
}

pub fn undo_targets(platform: &Platform) {
    let base = Arc::new(ObjectUndo { bought_back: Some(Arc::new(BoughtBackWith { deps: Deps::priced(platform) })) });
    for kind in OBJECT_KINDS {
        let target = if kind == WARNINGS {
            PhoneUndo { base: base.clone(), account: true, after: After::Warnings }
        } else {
            PhoneUndo { base: base.clone(), account: ACCOUNT_KINDS.contains(&kind), after: After::Objects }
        };
        platform.add_keyed::<dyn RecordUndoTarget>(line_kind(kind), Arc::new(target));
    }
    platform.add_keyed::<dyn RecordUndoTarget>(CALL_CONTACT.to_owned(), Arc::new(CallContactUndo));
    platform.add_keyed::<dyn FileOwner>(RECORDING_FILE.to_owned(), Arc::new(RecordingOwner));
}

type ItemOf = fn(&JsonObject, &Deps) -> Option<String>;
type KeptBy = fn(&JsonObject) -> bool;

async fn shown_line(ctx: &Ctx, snapshot: Value, field: &str, item_of: ItemOf, kept: KeptBy) -> Result<Value, Error> {
    let Some(data) = snapshot.get("data").and_then(Value::as_object) else { return Ok(snapshot) };
    let Some(amount) = data.get(field).filter(|v| v.is_number()).and_then(Value::as_f64) else { return Ok(snapshot) };
    if kept(data) {
        return Ok(snapshot);
    }
    let deps = Deps::priced(platform()?);
    let ours = money_f(amount);
    let asks: Vec<(String, f64)> = item_of(data, &deps).map(|item| vec![(item, 1.0)]).unwrap_or_default();
    let shown = shown_to(&deps, &ctx.tenant.account_id, ctx.tenant.sub_account_id.as_deref(), &asks, vec![Some(ours.clone())]).await;
    let shown = shown.into_iter().next().flatten();
    if shown.as_ref() == Some(&ours) {
        return Ok(snapshot);
    }
    let mut data = data.clone();
    data.insert(field.to_owned(), shown.and_then(|s| s.get("amountMicros").cloned()).unwrap_or(Value::Null));
    let mut out = snapshot.as_object().cloned().unwrap_or_default();
    out.insert("data".into(), Value::Object(data));
    Ok(Value::Object(out))
}

fn shown_hook(field: &'static str, item_of: ItemOf, kept: KeptBy) -> LoggedAsHook {
    Arc::new(move |ctx: Ctx, _place: Place, snapshot: Value, _hidden: BTreeSet<String>| Box::pin(async move { shown_line(&ctx, snapshot, field, item_of, kept).await }))
}

fn month_of(data: &JsonObject, deps: &Deps) -> Option<String> {
    let number_type = data.get("type").and_then(Value::as_str)?;
    let country = data.get("country").and_then(Value::as_str);
    let priced = priced_by(deps);
    Some(month_item_word(number_type, country, Some(&priced)))
}

fn not_billed(data: &JsonObject) -> bool {
    let source = data.get("source").and_then(Value::as_str);
    (source != Some("bought") && source != Some("ported")) || data.get("channel").and_then(Value::as_str) == Some("whatsapp")
}

fn lookup_item(_: &JsonObject, _: &Deps) -> Option<String> {
    Some(LOOKUP_ITEM.to_owned())
}

fn brand_item(data: &JsonObject, _: &Deps) -> Option<String> {
    Some(brand_fee_item(data))
}

fn never(_: &JsonObject) -> bool {
    false
}

pub fn kind_hooks() {
    let by = "phone";
    register_kind_hooks(
        &line_kind(CALL),
        KindHooks {
            logged_as: Some(Arc::new(|ctx, place, snapshot, hidden| Box::pin(call_logged_as(ctx, place, snapshot, hidden)))),
            merged: Some(Arc::new(|ctx, place, merge| Box::pin(follow_call_merge(ctx, place, merge)))),
            entries_moved: Some(Arc::new(|ctx, place, moved| Box::pin(follow_moved_calls(ctx, place, moved)))),
            ..KindHooks::default()
        },
        by,
    );
    register_kind_hooks(EXPORT_KIND, KindHooks { account_logged_as: Some(Arc::new(|ctx, snapshot| Box::pin(async move { export_logged_as(&ctx, snapshot).await }))), ..KindHooks::default() }, by);
    register_kind_hooks(&line_kind("bundle"), KindHooks { logged_as: Some(Arc::new(|ctx, place, snapshot, _| Box::pin(bundle_logged_as(ctx, place, snapshot)))), ..KindHooks::default() }, by);
    let brand_shown = shown_hook("feeMicros", brand_item, never);
    register_kind_hooks(
        &line_kind("brand"),
        KindHooks {
            logged_as: Some(Arc::new(move |ctx: Ctx, place: Place, snapshot: Value, hidden: BTreeSet<String>| {
                let shown = brand_shown.clone();
                Box::pin(async move {
                    let seen = brand_logged_as(ctx.clone(), place.clone(), snapshot).await?;
                    shown(ctx, place, seen, hidden).await
                })
            })),
            ..KindHooks::default()
        },
        by,
    );
    register_kind_hooks(&line_kind("port"), KindHooks { logged_as: Some(Arc::new(|ctx, place, snapshot, _| Box::pin(port_logged_as(ctx, place, snapshot)))), ..KindHooks::default() }, by);
    register_kind_hooks(&line_kind("user-settings"), KindHooks { private: true, ..KindHooks::default() }, by);
    register_kind_hooks(&line_kind(NUMBER), KindHooks { logged_as: Some(shown_hook("monthlyPriceMicros", month_of, not_billed)), leaving: Some(leaving()), ..KindHooks::default() }, by);
    register_kind_hooks(&line_kind("lookup"), KindHooks { logged_as: Some(shown_hook("costMicros", lookup_item, never)), ..KindHooks::default() }, by);
}
