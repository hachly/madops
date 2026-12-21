// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::json::{js_number, str_of};
use madops_base::shared::js;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Tool, ToolScope, UndoRule};
use madops_base::z::{self, Schema};
use serde_json::Value;

pub fn market(action: ActionClass) -> Tool {
    Tool {
        scope: ToolScope::Either,
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine],
        action_class: action,
        undo: match action {
            ActionClass::Read => UndoRule::none("Reads change nothing."),
            ActionClass::Reversible => UndoRule::by("activity-log.undo"),
            _ => UndoRule::none("A new decision replaces it."),
        },
        copy: CopyRule::not_applicable("The marketplace and its reviews are not a Sub-account's setup."),
        ..Tool::default()
    }
}

pub fn scope() -> Schema {
    z::string().regex(r"^[a-z][a-z0-9-]{0,62}\.[a-z-]+$", None)
}

pub fn price() -> Schema {
    z::object([("kind", z::literal("free"))])
}

pub fn contact() -> Schema {
    z::object([("email", z::string().nullable()), ("url", z::string().nullable())])
}

pub fn content_input() -> Schema {
    z::object([
        ("developerAppId", z::uuid()),
        ("name", z::string().trim().min(1).max(100).optional()),
        ("tagline", z::string().trim().max(160).optional()),
        ("description", z::string().trim().min(1).max(10_000)),
        ("screenshots", z::array(z::string().max(2048)).max(10).optional()),
        ("price", z::object([("kind", z::enumeration(&["free", "paid"]))]).optional()),
        ("supportContact", z::object([("email", z::email().optional()), ("url", z::string().max(2048).optional())])),
        ("scopes", z::array(scope()).min(1).optional()),
    ])
}

pub fn version() -> Schema {
    z::object([
        ("n", z::number().int()),
        ("name", z::string()),
        ("tagline", z::string().nullable()),
        ("description", z::string()),
        ("screenshots", z::array(z::string())),
        ("price", price()),
        ("supportContact", contact()),
        ("scopes", z::array(scope())),
        ("submittedAt", z::bounded_offset_instant()),
    ])
}

pub fn status() -> Schema {
    z::enumeration(&["in-review", "rejected", "listed", "unlisted"])
}

pub fn listing() -> Schema {
    z::object([
        ("developerAppId", z::uuid()),
        ("status", status()),
        ("live", version().nullable()),
        ("pending", version().nullable()),
        ("pendingState", z::enumeration(&["in-review", "rejected"]).nullable()),
        ("reviewNote", z::string().nullable()),
        ("withdrawn", z::boolean()),
        ("takenDown", z::boolean()),
        ("hasPrivateLink", z::boolean()),
    ])
}

pub fn page_fields() -> [(&'static str, Schema); 2] {
    [("cursor", z::string().max(20).optional()), ("limit", z::coerce_number().int().min(1).max(200).optional())]
}

pub struct Page {
    pub offset: f64,
    pub limit: usize,
}

impl Page {
    pub fn from(input: &Value) -> Self {
        let offset = js::number(str_of(input, "cursor").unwrap_or("0")).max(0.0);
        let limit = input["limit"].as_u64().unwrap_or(50) as usize;
        Self { offset, limit }
    }

    pub fn slice<T>(&self, all: Vec<T>) -> (Vec<T>, Option<String>) {
        let end = self.offset + self.limit as f64;
        let cursor = (end < all.len() as f64).then(|| js_number(end));
        let items = all.into_iter().take(end as usize).skip(self.offset as usize).collect();
        (items, cursor)
    }
}
