// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::json::JsonObject;
use madops_base::context::{ChangeLine, Ctx};
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::kit::hide_secrets_in;
use madops_base::params;
use madops_base::record::state::{RecordUndoTarget, Restored};
use madops_base::record::{Place, invalid, one, row_snapshot, row_version, table_relation, without_secrets};
use madops_base::visibility::RecordVisibility;
use serde_json::{Map, Value, json};

pub enum Remove {
    Trash,
    Defaults(fn() -> Value),
}

pub struct ObjectKind {
    pub kind: &'static str,
    pub table: &'static str,
    pub columns: &'static [&'static str],
    pub remove: Remove,
}

pub fn snapshot_of(row: &Row, kind: &ObjectKind) -> (JsonObject, i64) {
    snapshot_of_json(&row.to_json(), kind)
}

pub fn version_of(row: &Value) -> i64 {
    match row.get("version") {
        Some(Value::String(s)) => s.parse::<f64>().map_or(0, |n| n as i64),
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)).unwrap_or(0),
        _ => 0,
    }
}

pub fn snapshot_of_json(row: &Value, kind: &ObjectKind) -> (JsonObject, i64) {
    let mut state = Map::new();
    state.insert("id".into(), row.get("id").cloned().unwrap_or(Value::Null));
    for column in kind.columns {
        if let Some(value) = row.get(*column) {
            state.insert((*column).into(), if *column == "subject" { hide_secrets_in(value) } else { value.clone() });
        }
    }
    (row_snapshot(&table_relation(kind.table), &state), version_of(row))
}

pub fn log_change_json(ctx: &Ctx, kind: &ObjectKind, before: Option<&Value>, after: &Value) {
    let b = before.map(|row| snapshot_of_json(row, kind));
    let (state, version) = snapshot_of_json(after, kind);
    let id = after.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
    ctx.activity.change(ChangeLine::new(kind.kind, id, b.as_ref().map(|(s, _)| s.clone()), Some(state), b.map(|(_, v)| v), version));
}

pub async fn load_row(db: &Db, place: &Place, kind: &ObjectKind, id: &str, lock: bool) -> Result<Option<Row>, Error> {
    let sql = format!("SELECT * FROM {} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 {}", kind.table, if lock { "FOR UPDATE" } else { "" });
    one(db, &sql, params![place.sub_account_id.as_str(), place.account_id.as_str(), id]).await
}

pub fn log_change(ctx: &Ctx, kind: &ObjectKind, before: Option<&Row>, after: &Row) {
    let b = before.map(|row| snapshot_of(row, kind));
    let (state, version) = snapshot_of(after, kind);
    ctx.activity.change(ChangeLine::new(kind.kind, after.string("id"), b.as_ref().map(|(s, _)| s.clone()), Some(state), b.map(|(_, v)| v), version));
}

pub async fn restore_row(db: &Db, place: &Place, kind: &ObjectKind, id: &str, state: &Value) -> Result<i64, Error> {
    let Value::Object(object) = state else {
        return match &kind.remove {
            Remove::Trash => {
                let sql = format!(
                    "UPDATE {} SET deleted_at = now(), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version",
                    kind.table
                );
                let row = one(db, &sql, params![place.sub_account_id.as_str(), place.account_id.as_str(), id]).await?;
                Ok(row.map_or(0, |r| row_version(&r, "version")))
            }
            Remove::Defaults(defaults) => Box::pin(restore_row(db, place, kind, id, &defaults())).await,
        };
    };
    let kept = without_secrets(object);
    let columns: Vec<&str> = kind.columns.iter().copied().filter(|column| kept.contains_key(*column)).collect();
    if columns.is_empty() {
        return Err(Error::other(format!("a {} snapshot holds none of its columns", kind.kind)));
    }
    let list = columns.iter().map(|c| format!("\"{c}\"")).collect::<Vec<_>>().join(", ");
    let picked = columns.iter().map(|c| format!("r.\"{c}\"")).collect::<Vec<_>>().join(", ");
    let sql = format!(
        "UPDATE {table} t SET ({list}) = (SELECT {picked} FROM jsonb_populate_record(NULL::{table}, $4::jsonb) r),
       version = t.version + 1
     WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.id = $3 RETURNING t.version",
        table = kind.table
    );
    let row = one(db, &sql, &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(id), Param::json(state)]).await?;
    Ok(row.map_or(0, |r| row_version(&r, "version")))
}

#[async_trait]
pub trait RestoreHooks: Send + Sync {
    async fn check(&self, _db: &Db, _place: &Place, _id: &str, _state: &Value) -> Result<(), Error> {
        Ok(())
    }
    fn has_after(&self) -> bool {
        false
    }
    async fn after(&self, _db: &Db, _was: Option<Row>, _now: Option<Row>) -> Result<(), Error> {
        Ok(())
    }
}

pub struct NoHooks;

impl RestoreHooks for NoHooks {}

pub struct ObjectUndo<H: RestoreHooks> {
    pub kind: &'static ObjectKind,
    pub hooks: H,
}

pub fn undo_target(kind: &'static ObjectKind) -> ObjectUndo<NoHooks> {
    ObjectUndo { kind, hooks: NoHooks }
}

#[async_trait]
impl<H: RestoreHooks> RecordUndoTarget for ObjectUndo<H> {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        Ok(load_row(db, place, self.kind, record_id, true).await?.map(|row| row_version(&row, "version")))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        self.hooks.check(db, place, record_id, state).await?;
        let was = if self.hooks.has_after() { load_row(db, place, self.kind, record_id, false).await? } else { None };
        let version = match restore_row(db, place, self.kind, record_id, state).await {
            Ok(version) => version,
            Err(Error::Db(error)) if error.constraint() == Some("email_domains_one_verified") => {
                return Err(invalid("entryId", "Another Sub-account has verified this domain since, so it cannot come back verified here.").into());
            }
            Err(error) => return Err(error),
        };
        if self.hooks.has_after() {
            let now = load_row(db, place, self.kind, record_id, false).await?;
            self.hooks.after(db, was, now).await?;
        }
        Ok(Restored { version, ..Restored::default() })
    }

    async fn describe(&self, db: &Db, place: &Place, record_id: &str, _visibility: &RecordVisibility) -> Result<Option<String>, Error> {
        let row = load_row(db, place, self.kind, record_id, false).await?;
        let name = row.and_then(|row| {
            ["name", "address", "domain"].iter().map(|c| row.value(c)).find(|v| !v.is_null()).and_then(|v| v.as_str().map(str::to_owned))
        });
        Ok(Some(name.map_or_else(String::new, |name| format!("it is now \"{name}\""))))
    }
}

pub static DOMAIN: ObjectKind = ObjectKind {
    kind: "email-domain",
    table: "email_domains",
    columns: &["domain", "reply_domain", "records", "status", "status_reason", "checked_at", "verified_at", "marketing_paused_at", "paused_reason", "warm_up_cap", "created_at", "deleted_at"],
    remove: Remove::Trash,
};

pub static SENDER: ObjectKind = ObjectKind {
    kind: "email-sender",
    table: "email_senders",
    columns: &["domain_id", "address", "display_name", "reply_to", "photo_url", "is_default", "created_at", "deleted_at"],
    remove: Remove::Trash,
};

pub static USER_DEFAULT: ObjectKind =
    ObjectKind { kind: "email-user-default", table: "email_user_defaults", columns: &["user_id", "sender_id", "deleted_at"], remove: Remove::Trash };

pub static REPLY_SETTINGS: ObjectKind = ObjectKind {
    kind: "email-reply-settings",
    table: "email_reply_settings",
    columns: &["forward_copy_to"],
    remove: Remove::Defaults(|| json!({ "forward_copy_to": null })),
};

pub static VALIDATION_SETTINGS: ObjectKind = ObjectKind {
    kind: "email-validation-settings",
    table: "email_validation_settings",
    columns: &["enabled", "risky", "recheck_after_days"],
    remove: Remove::Defaults(|| json!({ "enabled": false, "risky": "send", "recheck_after_days": 30 })),
};

pub static VALIDATION: ObjectKind = ObjectKind {
    kind: "email-validation",
    table: "email_validations",
    columns: &["result", "reason", "checked_at"],
    remove: Remove::Defaults(|| json!({ "result": "unknown" })),
};

pub static MAILBOX: ObjectKind = ObjectKind {
    kind: "email-mailbox",
    table: "email_mailboxes",
    columns: &["owner_id", "provider", "address", "visibility", "status", "status_reason", "connected_at", "disconnected_at"],
    remove: Remove::Defaults(|| json!({ "status": "disconnected", "status_reason": "The connection was undone." })),
};

pub static SUPPRESSION: ObjectKind = ObjectKind {
    kind: "email-suppression",
    table: "email_suppressions",
    columns: &["address", "scope", "reason", "bounce_kind", "email_id", "at", "expires_at", "cleared_at"],
    remove: Remove::Defaults(|| json!({ "cleared_at": "1970-01-01T00:00:00.000Z" })),
};

pub static PREFERENCES: ObjectKind = ObjectKind {
    kind: "email-preferences",
    table: "email_preferences",
    columns: &["address", "topics", "pending_since", "pending_topics"],
    remove: Remove::Defaults(|| json!({ "topics": null, "pending_since": null, "pending_topics": null })),
};

pub static TEMPLATE: ObjectKind = ObjectKind {
    kind: "email-template",
    table: "email_templates",
    columns: &["name", "subject", "document", "detached_block_ids", "uses_brand_styles", "checks", "versions", "draft", "created_at", "updated_at", "deleted_at"],
    remove: Remove::Trash,
};

pub static TEMPLATE_DRAFT: ObjectKind = ObjectKind { kind: "email-template", table: "email_templates", columns: &["draft"], remove: Remove::Trash };

pub static BLOCK: ObjectKind =
    ObjectKind { kind: "email-block", table: "email_blocks", columns: &["name", "document", "created_at", "updated_at", "deleted_at"], remove: Remove::Trash };

pub static EMAIL: ObjectKind = ObjectKind {
    kind: "email",
    table: "email_messages",
    columns: &["message_id", "contact_id", "mailbox_id", "template_id", "from_address", "to_addresses", "subject", "purpose", "topic", "status", "block_reason", "status_detail", "via", "test"],
    remove: Remove::Trash,
};
