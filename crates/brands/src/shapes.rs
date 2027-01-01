// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::record::{configuration, require_own_brand};
use madops_base::shared::brand_look;
use madops_base::shared::domain_name::{DOMAIN_NAME_MAX, DOMAIN_NAME_SOURCE, ENTER_HOST, ZONE};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Exposure, Handler, Tool, ToolScope, UndoRule};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

pub use madops_base::record::PRINCIPALS;

pub fn id() -> Schema {
    z::uuid()
}

pub fn instant() -> Schema {
    z::bounded_instant()
}

pub fn locale() -> Schema {
    brand_look::locale()
}

pub fn colours() -> Schema {
    brand_look::colours()
}

pub fn layout() -> Schema {
    brand_look::layout()
}

pub fn menu_item() -> Schema {
    brand_look::menu_item()
}

pub fn menu() -> Schema {
    brand_look::menu()
}

pub fn theme() -> Schema {
    brand_look::theme()
}

pub use brand_look::LAYOUTS;

pub const IMAGE_TYPES: [&str; 5] = ["image/png", "image/svg+xml", "image/jpeg", "image/x-icon", "image/webp"];
pub const IMAGE_MAX_BASE64: usize = 3_400_000;

pub fn image() -> Schema {
    z::object([("contentType", z::enumeration(&IMAGE_TYPES)), ("contentBase64", z::string().min(1).max(IMAGE_MAX_BASE64).message("A picture can be at most 2.5 MB."))])
}

pub fn host_text() -> Schema {
    z::string().min(1).meta(json!({ "format": "hostname" }))
}

pub fn host() -> Schema {
    z::string().max(DOMAIN_NAME_MAX).regex(DOMAIN_NAME_SOURCE, None)
}

pub const DOMAIN_PURPOSES: [&str; 6] = ["app", "portal", "help", "mcp", "links", "email"];

pub fn domain_purpose() -> Schema {
    z::enumeration(&DOMAIN_PURPOSES)
}

pub fn brand_domain() -> Schema {
    z::object([
        ("brandId", id()),
        ("host", z::string()),
        ("purpose", z::enumeration(&DOMAIN_PURPOSES)),
        ("status", z::enumeration(&["pending", "verified", "failing"])),
        ("verification", z::object([("type", z::literal("TXT")), ("name", z::string()), ("value", z::string())])),
        ("zone", z::string().describe(ZONE)),
        ("records", z::array(z::object([("type", z::enumeration(&["TXT", "CNAME"])), ("name", z::string()), ("enterHost", z::string().describe(ENTER_HOST)), ("value", z::string())]))),
        ("certificate", z::enumeration(&["none", "issuing", "issued"])),
    ])
}

pub fn brand() -> Schema {
    z::object([
        ("id", id()),
        ("name", z::string()),
        ("isDefault", z::boolean()),
        ("logoUrl", z::string().nullable()),
        ("faviconUrl", z::string().nullable()),
        ("colours", colours()),
        ("defaultLocale", locale()),
        ("helpUrl", z::string().nullable()),
        ("termsUrl", z::string().nullable()),
        ("privacyUrl", z::string().nullable()),
        ("appHost", z::string()),
        ("domains", z::array(brand_domain())),
        ("linkHost", z::string()),
        ("email", z::object([("domain", z::string()), ("fromName", z::string()), ("neutral", z::boolean())])),
        ("layout", layout()),
        ("paymentAccountId", id().nullable()),
        ("subAccountIds", z::array(id())),
        ("css", z::string()),
        ("words", z::record(z::string(), z::record(z::string(), z::string()))),
        ("createdAt", instant()),
    ])
}

fn https_page() -> Schema {
    z::url_with(Some("^https$"), None).error("Use an https:// address, such as https://example.com/terms.").max(2000)
}

pub fn brand_values() -> Vec<(&'static str, Schema)> {
    vec![
        ("logo", image().optional()),
        ("favicon", image().optional()),
        ("colours", colours().optional()),
        ("defaultLocale", locale().optional()),
        ("helpUrl", z::url().nullable().optional()),
        ("termsUrl", https_page().nullable().optional()),
        ("privacyUrl", https_page().nullable().optional()),
    ]
}

pub const MODULES: [(&str, &str); 20] = [
    ("dashboard", "Dashboard"),
    ("conversations", "Conversations"),
    ("calendars", "Calendars"),
    ("contacts", "Contacts"),
    ("companies", "Companies"),
    ("opportunities", "Opportunities"),
    ("tasks", "Tasks"),
    ("projects", "Projects"),
    ("custom-objects", "Custom Objects"),
    ("payments", "Payments"),
    ("phone", "Phone"),
    ("email", "Email Marketing"),
    ("marketing", "Marketing"),
    ("workflows", "Workflows"),
    ("sites", "Sites"),
    ("memberships", "Memberships"),
    ("reputation", "Reputation"),
    ("reporting", "Reporting"),
    ("ai", "AI Agents"),
    ("media", "Media Storage"),
];

pub fn message_keys() -> Vec<String> {
    let mut keys: Vec<String> = MODULES.iter().map(|(key, _)| format!("module.{key}")).collect();
    keys.extend(["nav.settings", "nav.help", "nav.switcher", "home.title", "signin.title", "signin.button", "portal.title"].map(str::to_owned));
    keys
}

pub const STAFF: [PrincipalKind; 4] = [PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine];

const UNSET_UNDO: &str = "";

pub fn defaults() -> Tool {
    Tool {
        scope: ToolScope::Account,
        principals: STAFF.to_vec(),
        consent: false,
        exposure: Exposure::All,
        sensitive: None,
        copy: configuration(),
        undo: UndoRule::none(UNSET_UNDO),
        ..Tool::default()
    }
}

fn brand_checked(inner: Handler) -> Handler {
    Arc::new(move |input: Value, ctx| {
        let inner = inner.clone();
        Box::pin(async move {
            let brand = input.get("brandId").cloned().unwrap_or(Value::Null);
            require_own_brand(&ctx, &brand).await?;
            inner(input, ctx).await
        })
    })
}

pub fn brand_tool(mut tool: Tool) -> Tool {
    if matches!(&tool.undo, UndoRule::None { none, .. } if *none == UNSET_UNDO) {
        tool.undo = match tool.action_class {
            ActionClass::Reversible => UndoRule::by("activity-log.undo"),
            ActionClass::Read => UndoRule::none("Reads change nothing."),
            ActionClass::Irreversible | ActionClass::Compensatable => UndoRule::none("Corrected by a new action, not undone."),
        };
    }
    if tool.scope == ToolScope::Either && tool.action_class == ActionClass::Read {
        tool.handler = brand_checked(tool.handler.clone());
    }
    tool
}
