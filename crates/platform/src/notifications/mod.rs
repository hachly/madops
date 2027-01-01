// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub mod account_email;
pub mod attention;
pub mod emails;
pub mod mail;
pub mod notify;
pub mod signup_code;
pub mod subjects;
pub mod texts;
pub mod tools;
pub mod welcome;
pub mod worker;

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::Module;
use madops_base::context::{ChangeLine, Ctx};
use madops_base::db::{Db, Param, database_now};
use madops_base::error::Error;
use madops_base::json::iso_ms;
use madops_base::kit::uuidv7;
use madops_base::record::hooks::{KindHooks, register_kind_hooks};
use madops_base::record::state::Restored;
use madops_base::record::{Place, RecordUndoTarget, db_of, one};
use madops_base::seams::live::NOTIFIED;
use serde_json::{Map, Value, json};

use notify::choice_for;

pub const NOTIFICATION_LINE: &str = "platform.notification";

pub(crate) fn js_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".into(),
        Some(Value::Null) => "null".into(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => madops_base::json::js_number(n.as_f64().unwrap_or(f64::NAN)),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(items)) => items.iter().map(|item| if item.is_null() { String::new() } else { js_string(Some(item)) }).collect::<Vec<String>>().join(","),
        Some(Value::Object(_)) => "[object Object]".into(),
    }
}

pub async fn notify_now(ctx: &Ctx, user_id: &str, kind: &str, title: &str, body: &str, record_id: Option<&str>, about: Option<&str>) -> Result<String, Error> {
    let db = db_of(ctx)?;
    let sub = ctx.tenant.sub_account_id.as_deref();
    let choice = choice_for(db, &ctx.tenant.account_id, sub, user_id, kind).await?;
    let id = uuidv7();
    let record_kind = match (record_id, sub, about) {
        (_, _, Some(about)) => Some(about.to_owned()),
        (Some(record_id), Some(place), None) => one(db, "SELECT kind FROM records WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND id = $2", &[Param::from(place), Param::from(record_id)])
            .await?
            .and_then(|r| r.str("kind")),
        _ => None,
    };
    db.query(
        "INSERT INTO platform_notifications (account_id, id, sub_account_id, user_id, kind, record_id, record_kind, title, body, in_app)
     VALUES (tenancy.account_id(), $1, $2, $3, $4, $5, $6, $7, $8, $9)",
        &[
            Param::from(id.as_str()),
            Param::from(sub.map(str::to_owned)),
            Param::from(user_id),
            Param::from(kind),
            Param::from(record_id.map(str::to_owned)),
            Param::from(record_kind),
            Param::from(title),
            Param::from(body),
            Param::from_value(choice.way("inApp")),
        ],
    )
    .await?;
    let mut after = Map::new();
    after.insert("userId".into(), json!(user_id));
    after.insert("kind".into(), json!(kind));
    after.insert("read".into(), Value::Bool(false));
    after.insert("readAt".into(), Value::Null);
    ctx.activity.change(ChangeLine::new(NOTIFICATION_LINE, id.clone(), None, Some(after), None, 0));
    Ok(id)
}

pub struct NotificationUndo;

#[async_trait]
impl RecordUndoTarget for NotificationUndo {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        let row = one(
            db,
            "SELECT version FROM platform_notification_reads WHERE account_id = $1 AND notification_id = $2 FOR UPDATE",
            &[Param::from(place.account_id.as_str()), Param::from(record_id)],
        )
        .await?;
        Ok(Some(row.map_or(0, |r| version_of(&r))))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        if state.get("read") != Some(&Value::Bool(true)) {
            db.query("DELETE FROM platform_notification_reads WHERE account_id = $1 AND notification_id = $2", &[Param::from(place.account_id.as_str()), Param::from(record_id)]).await?;
            return Ok(Restored { version: 0, ..Restored::default() });
        }
        let read_at = match state.get("readAt") {
            Some(at) if !at.is_null() => Param::from_value(at),
            _ => Param::from(iso_ms(database_now(db).await?)),
        };
        let row = one(
            db,
            "INSERT INTO platform_notification_reads (account_id, notification_id, sub_account_id, user_id, read_at)
       SELECT a.account_id, a.id, a.sub_account_id, a.user_id, $3::timestamptz FROM (
         SELECT account_id, id, sub_account_id, user_id FROM platform_notifications WHERE account_id = $1 AND id = $2
         UNION ALL SELECT account_id, id, sub_account_id, user_id FROM platform_inbox WHERE account_id = $1 AND id = $2) a
       ON CONFLICT (account_id, notification_id) DO UPDATE SET read_at = EXCLUDED.read_at, sub_account_id = EXCLUDED.sub_account_id, version = platform_notification_reads.version + 1
       RETURNING version",
            &[Param::from(place.account_id.as_str()), Param::from(record_id), read_at],
        )
        .await?;
        Ok(Restored { version: row.map_or(0, |r| version_of(&r)), ..Restored::default() })
    }
}

pub(crate) fn version_of(row: &madops_base::db::Row) -> i64 {
    row.i64("version").or_else(|| row.str("version").and_then(|v| v.parse().ok())).unwrap_or(0)
}

fn all_tools() -> Vec<madops_base::tool::Tool> {
    let mut all = tools::notification_tools();
    let at = all.len().saturating_sub(1);
    all.insert(at, attention::attention_tool());
    all.insert(at, attention::dismiss_tool());
    all.extend(texts::text_dispatch_tools());
    all.extend(account_email::account_email_tools());
    all
}

pub fn wire(module: Module) -> Module {
    let module = module
        .tools(all_tools())
        .provide(|_platform| {
            register_kind_hooks(
                NOTIFIED,
                KindHooks { sees_logged: Some(Arc::new(|ctx, ids| Box::pin(async move { Ok(ids.into_iter().filter(|id| *id == ctx.tenant.principal.id).collect()) }))), ..KindHooks::default() },
                "platform",
            );
            register_kind_hooks(
                &crate::store::line_kind(texts::TEXT_KIND),
                KindHooks { read_by: Some("users.get".to_owned()), sees_logged: Some(Arc::new(|ctx, ids| Box::pin(crate::people::sees_phone_objects(ctx, ids)))), ..KindHooks::default() },
                "platform",
            );
        })
        .at_start(worker::CONSUMER, worker::start)
        .at_stop(worker::CONSUMER, worker::stop)
        .keyed::<dyn RecordUndoTarget>(NOTIFICATION_LINE, Arc::new(NotificationUndo));
    #[cfg(feature = "harness")]
    let module = module
        .harness("settle", |platform, _input| async move {
            worker::settle(&platform).await;
            Ok(json!({}))
        })
        .harness("worker", |platform, _input| async move {
            worker::settle(&platform).await;
            Ok(json!({}))
        });
    module
}
