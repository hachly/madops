// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use crate::voice::sip_carrier::sub_account_of_sip_room;

pub fn rooms_connection_ref(project: &str, sub_account_id: &str) -> String {
    format!("{project}.{sub_account_id}")
}

pub fn room_name(sub_account_id: &str, call_id: &str) -> String {
    format!("{sub_account_id}.{call_id}")
}

static ROOM: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?i)^([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})\.[0-9a-f-]{36}$").expect("pattern"));

pub fn sub_account_of_room(room: &str) -> Option<String> {
    ROOM.captures(room).and_then(|c| c.get(1)).map(|m| m.as_str().to_owned()).or_else(|| sub_account_of_sip_room(room))
}
