// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base_core::db::Db;
use madops_base_core::error::Error;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::control::{EventAt, ScheduledEventInput, schedule_event};

pub const RELAY_RELEASE_TOOL: &str = "relay-sign-ins.release";
pub const RELAY_RELEASE_DUE: &str = "relay.sign-in.release";

pub fn relay_release_key(handle: &str) -> String {
    let hex: String = Sha256::digest(handle.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    format!("{RELAY_RELEASE_TOOL}:{}", &hex[..32])
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseLater {
    pub handle: String,
    pub name: Option<String>,
    pub tries: Option<i64>,
    pub now: i64,
    pub after_ms: Option<i64>,
}

pub async fn release_later(db: &Db, input: &ReleaseLater) -> Result<(), Error> {
    let mut data = Map::new();
    data.insert("handle".into(), Value::String(input.handle.clone()));
    data.insert("name".into(), input.name.clone().map_or(Value::Null, Value::String));
    data.insert("tries".into(), json!(input.tries.unwrap_or(1)));
    schedule_event(
        db,
        &ScheduledEventInput {
            key: relay_release_key(&input.handle),
            kind: RELAY_RELEASE_DUE.to_owned(),
            record_kind: None,
            record_id: None,
            data: Some(data),
            at: EventAt::Ms(input.now + input.after_ms.unwrap_or(60_000)),
            now: Some(input.now),
            tool: Some(RELAY_RELEASE_TOOL.to_owned()),
        },
    )
    .await
}
