// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base_core::db::{Db, Param, Row};
use madops_base_core::error::Error;
use madops_base_core::json::{JsonObject, iso_ms};
use serde_json::{Value, json};

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "harness", derive(serde::Deserialize), serde(rename_all = "camelCase"))]
pub struct ChangeNotice {
    pub record_kind: String,
    pub record_id: String,
    pub version: i64,
    pub tombstone: bool,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "harness", derive(serde::Deserialize), serde(rename_all = "camelCase"))]
pub struct BusinessEvent {
    #[cfg_attr(feature = "harness", serde(rename = "type"))]
    pub type_: String,
    pub schema_version: i64,
    pub record_kind: Option<String>,
    pub record_id: Option<String>,
    pub data: JsonObject,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "harness", derive(serde::Deserialize), serde(tag = "kind", rename_all = "camelCase"))]
pub enum EventBody {
    Change(ChangeNotice),
    Business(BusinessEvent),
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "harness", derive(serde::Deserialize), serde(rename_all = "camelCase"))]
pub struct OutboxEvent {
    pub event_id: String,
    pub account_id: String,
    pub sub_account_id: Option<String>,
    pub ordering_key: String,
    pub activity_id: Option<String>,
    pub created_at: i64,
    #[cfg_attr(feature = "harness", serde(flatten))]
    pub body: EventBody,
}

impl OutboxEvent {
    pub fn from_row(row: &Row) -> Self {
        let account_id = row.string("account_id");
        let sub_account_id = row.str("sub_account_id");
        let body = if row.str("kind").as_deref() == Some("change") {
            EventBody::Change(ChangeNotice {
                record_kind: row.str("record_kind").unwrap_or_default(),
                record_id: row.str("record_id").unwrap_or_default(),
                version: row.str("record_version").and_then(|v| v.parse().ok()).unwrap_or(0),
                tombstone: row.bool("tombstone") == Some(true),
            })
        } else {
            EventBody::Business(BusinessEvent {
                type_: row.str("event_type").unwrap_or_default(),
                schema_version: row.i64("schema_version").unwrap_or(0),
                record_kind: row.str("record_kind"),
                record_id: row.str("record_id"),
                data: row.value("data").as_object().cloned().unwrap_or_default(),
            })
        };
        Self { event_id: row.string("event_id"), ordering_key: sub_account_id.clone().unwrap_or_else(|| account_id.clone()), account_id, sub_account_id, activity_id: row.str("activity_id"), created_at: row.ms("created_at").unwrap_or(0), body }
    }

    pub fn to_json(&self) -> Value {
        let mut out = json!({
            "eventId": self.event_id,
            "accountId": self.account_id,
            "subAccountId": self.sub_account_id,
            "orderingKey": self.ordering_key,
            "activityId": self.activity_id,
            "createdAt": iso_ms(self.created_at),
        });
        let Value::Object(fields) = &mut out else { return out };
        match &self.body {
            EventBody::Change(change) => {
                fields.insert("kind".into(), json!("change"));
                fields.insert("recordKind".into(), json!(change.record_kind));
                fields.insert("recordId".into(), json!(change.record_id));
                fields.insert("version".into(), json!(change.version));
                fields.insert("tombstone".into(), json!(change.tombstone));
            }
            EventBody::Business(event) => {
                fields.insert("kind".into(), json!("business"));
                fields.insert("type".into(), json!(event.type_));
                fields.insert("schemaVersion".into(), json!(event.schema_version));
                fields.insert("recordKind".into(), json!(event.record_kind));
                fields.insert("recordId".into(), json!(event.record_id));
                fields.insert("data".into(), Value::Object(event.data.clone()));
            }
        }
        out
    }
}

pub const ACCOUNT_NOW: &str = "coalesce((SELECT s.account_id FROM sub_accounts s WHERE s.id = e.sub_account_id), e.account_id)";

pub async fn under_account_now(db: &Db, events: &[OutboxEvent]) -> Result<Vec<OutboxEvent>, Error> {
    let ids: Vec<String> = events.iter().map(|e| e.event_id.clone()).collect();
    let moved = db
        .query(&format!("SELECT e.event_id, {ACCOUNT_NOW} AS account_id FROM outbox_events e WHERE e.event_id = ANY ($1::uuid[]) AND e.account_id <> {ACCOUNT_NOW}"), &[Param::array(&ids)])
        .await?;
    let now_in = |e: &OutboxEvent| moved.iter().find(|row| row.string("event_id") == e.event_id).map_or_else(|| e.account_id.clone(), |row| row.string("account_id"));
    Ok(events.iter().map(|e| OutboxEvent { account_id: now_in(e), ..e.clone() }).collect())
}

pub async fn read_events(db: &Db, ids: &[String]) -> Result<Vec<OutboxEvent>, Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    #[cfg(feature = "harness")]
    super::RelayHarness::redelivering(ids).await?;
    let rows = db
        .query(
            "SELECT NULL AS target, o.txid::text AS txid, o.seq::text AS seq, o.event_id, o.account_id, o.sub_account_id, o.kind,
            o.record_kind, o.record_id, o.record_version::text AS record_version, o.tombstone, o.event_type,
            o.schema_version, o.data, o.activity_id, o.created_at
       FROM outbox_events o WHERE o.event_id = ANY ($1::uuid[]) ORDER BY o.txid, o.seq",
            &[Param::array(ids)],
        )
        .await?;
    Ok(rows.iter().map(OutboxEvent::from_row).collect())
}
