// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use serde_json::Value;

pub use madops_base_core::collate::locale_compare;
pub use madops_base_core::js::{date_parse as js_date_parse, encode_uri_component, js_keys, node_base64, truthy};
pub use madops_base_kit::model_notes::model_note;
pub use madops_base_kit::named_ids::{NamedBy, names_id};
pub use madops_base_kit::{model_call, waiting_request_of};

pub fn can_parse_url(text: &str) -> bool {
    madops_base_schema::url().parse(&Value::String(text.to_owned())).is_ok()
}
