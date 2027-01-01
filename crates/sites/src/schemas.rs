// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::z::{self, Schema};
use serde_json::json;

use crate::format::PROJECT_TYPES;

pub fn id() -> Schema {
    madops_base::record::schemas::ID.clone()
}

pub fn instant() -> Schema {
    z::bounded_instant()
}

pub fn project_type() -> Schema {
    z::enumeration(&PROJECT_TYPES)
}

pub const LIST_TYPES: [&str; 10] = ["website", "funnel", "store", "webinar", "blog", "form", "survey", "quiz", "chat-widget", "qr-code"];

pub fn page_input() -> Vec<(&'static str, Schema)> {
    vec![("cursor", z::string().optional()), ("limit", z::coerce_number().int().min(1.0).max(200.0).optional())]
}

pub fn principal_ref() -> Schema {
    z::object([("kind", z::string()), ("id", z::string())])
}

static DOCUMENT_NODE: LazyLock<Schema> = LazyLock::new(|| z::lazy(|| z::object([("type", z::string().min(1)), ("props", z::record(z::string(), z::unknown()).optional()), ("children", z::array(document_node()).optional())])));

pub fn document_node() -> Schema {
    DOCUMENT_NODE.clone()
}

pub fn document() -> Schema {
    z::object([("format", z::number().int()), ("kind", z::literal(json!("web"))), ("body", z::array(document_node()))])
}

pub fn seo_out() -> Schema {
    z::object([
        ("title", z::string().nullable()),
        ("description", z::string().nullable()),
        ("image", z::string().nullable()),
        ("canonical", z::string().nullable()),
        ("noindex", z::boolean()),
        ("nofollow", z::boolean()),
    ])
}

pub fn site_page() -> Schema {
    z::object([
        ("id", id()),
        ("name", z::string()),
        ("path", z::string()),
        ("document", document()),
        ("seo", seo_out()),
        ("next", id().nullable()),
        ("notFound", z::boolean()),
        ("translated", z::array(z::string())),
    ])
}

pub fn project() -> Schema {
    z::object([
        ("id", id()),
        ("type", project_type()),
        ("source", z::enumeration(&["rendered", "static"])),
        ("name", z::string()),
        ("status", z::enumeration(&["draft", "published"])),
        ("version", z::number().int().positive()),
        ("styles", z::object([("tokens", z::record(z::string(), z::string())), ("css", z::string()), ("fonts", z::array(z::object([("family", z::string()), ("url", z::string())])))])),
        ("components", z::array(z::object([("name", z::string()), ("path", z::string()), ("editable", z::array(z::object([("name", z::string()), ("type", z::string())])))]))),
        ("pages", z::array(site_page())),
        ("languages", z::object([("default", z::string()), ("others", z::array(z::string()))])),
        ("domain", z::string().nullable()),
        ("live", z::object([("version", z::number().int().positive()), ("url", z::url()), ("publishedAt", instant()), ("publishedBy", principal_ref()), ("sendLimit", z::boolean())]).nullable()),
        ("notes", z::array(z::string())),
        ("unheardForms", z::array(z::object([("page", z::string()), ("form", z::string().nullable())])).describe("Forms of an uploaded Site that reach nobody: they are sent to the Site itself, which takes none in. Tell the User. To connect one, make a Form with its questions, take its HTML from sites.connect, put that in the page with sites.files.write, then publish.")),
        ("formId", id().nullable()),
        ("deletedAt", instant().nullable()),
        ("purgeAt", instant().nullable()),
        ("createdAt", instant()),
        ("updatedAt", instant()),
    ])
}

pub fn list_item() -> Schema {
    z::object([
        ("id", id()),
        ("type", z::enumeration(&LIST_TYPES)),
        ("source", z::enumeration(&["rendered", "static"])),
        ("name", z::string()),
        ("status", z::enumeration(&["draft", "published", "active", "off"])),
        ("domain", z::string().nullable()),
        ("url", z::string().nullable()),
        ("formId", id().nullable()),
        ("updatedAt", instant()),
        ("deletedAt", instant().nullable()),
    ])
}

pub fn file_in() -> Schema {
    z::object([("path", z::string().min(1).max(300)), ("content", z::string())])
}

pub fn file_out() -> Schema {
    z::object([("path", z::string()), ("kind", z::enumeration(&["style", "component", "page", "content", "asset", "text"])), ("content", z::string())])
}

pub fn file_listed() -> Schema {
    file_out().omit(&["content"])
}

pub fn version() -> Schema {
    z::object([
        ("version", z::number().int()),
        ("at", instant()),
        ("by", principal_ref()),
        ("onBehalfOf", z::string().nullable()),
        ("summary", z::string()),
        ("restoredFrom", z::number().int().nullable()),
        ("commit", z::string().nullable()),
    ])
}
