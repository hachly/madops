// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::record::{FILTER, ID};
use madops_base::shared::wall_clock::is_named_time_zone;
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

pub fn instant() -> Schema {
    z::bounded_offset_instant()
}

pub fn local_date() -> Schema {
    z::bounded_local_date()
}

pub fn id() -> Schema {
    ID.clone()
}

pub fn filter() -> Schema {
    FILTER.clone()
}

pub fn currency() -> Schema {
    z::string().regex("^[A-Z]{3}$", None)
}

pub fn money() -> Schema {
    z::object([("amountMicros", z::number().int()), ("currency", currency())])
}

pub fn time_zone() -> Schema {
    z::string().refine(|v| v.as_str().is_some_and(is_named_time_zone), "a named IANA time zone, such as Europe/London")
}

pub fn metric_key() -> Schema {
    z::string().max(80).regex("^[a-z][a-z0-9-]*(?:[.:][a-z0-9-]+)+$", Some("a registered Metric key such as contacts.new, or custom:<id>"))
}

pub const PRESETS: [&str; 11] = ["today", "yesterday", "this-week", "last-week", "this-month", "last-month", "last-7-days", "last-30-days", "last-90-days", "this-year", "last-12-months"];
pub const MODELS: [&str; 2] = ["first", "latest"];
pub const COMPARES: [&str; 2] = ["previous-period", "previous-year"];
pub const UNITS: [&str; 4] = ["count", "money", "seconds", "ratio"];
pub const WIDGET_TYPES: [&str; 14] =
    ["number", "line", "bar", "pie", "funnel", "table", "heatmap", "heading", "text", "image", "embed", "upcoming-bookings", "unread-conversations", "my-tasks"];
pub const LIBRARY: [&str; 7] = ["monthly-summary", "weekly-calls", "appointments", "attribution", "staff", "meta-ads", "google-ads"];

pub fn period() -> Schema {
    z::union(vec![z::object([("preset", z::enumeration(&PRESETS))]), z::object([("from", instant()), ("to", instant())])])
}

pub fn compare() -> Schema {
    z::enumeration(&COMPARES)
}

pub fn unit() -> Schema {
    z::enumeration(&UNITS)
}

pub fn figure() -> Schema {
    z::object([("value", z::number().nullable()), ("currency", currency().nullable()), ("byCurrency", z::array(money()))])
}

fn span() -> Schema {
    z::object([("from", instant()), ("to", instant())])
}

pub fn metric_result() -> Schema {
    z::object([
        ("metric", metric_key()),
        ("period", span()),
        ("timeZone", time_zone()),
        ("unit", unit()),
        ("exact", z::boolean()),
        ("total", figure()),
        (
            "previous",
            z::object([
                ("compare", compare()),
                ("period", span()),
                ("total", figure()),
                ("series", z::array(figure().extend([("date", local_date())]))),
                ("change", z::number().nullable()),
                ("trend", z::enumeration(&["up", "down", "flat"])),
            ])
            .nullable(),
        ),
        ("rows", z::array(figure().extend([("key", z::record(z::string(), z::string().nullable()))]))),
        ("series", z::array(figure().extend([("date", local_date())]))),
        ("gaps", z::array(z::object([("from", local_date()), ("to", local_date()), ("reason", z::string())]))),
    ])
}

pub fn formula() -> Schema {
    z::object([("op", z::enumeration(&["ratio", "sum", "difference", "product"])), ("metrics", z::tuple(vec![metric_key(), metric_key()]))])
}

pub fn custom_metric() -> Schema {
    z::object([
        ("id", id()),
        ("key", metric_key()),
        ("name", z::string()),
        ("kind", z::enumeration(&["count", "sum", "formula"])),
        ("over", z::string().nullable()),
        ("field", z::string().nullable()),
        ("filter", filter().nullable()),
        ("dateBy", z::string().nullable()),
        ("formula", formula().nullable()),
        ("version", z::number().int()),
        ("rebuild", z::object([("status", z::enumeration(&["queued", "running", "done"])), ("version", z::number().int())])),
        ("deletedAt", instant().nullable()),
    ])
}

pub fn metric_info() -> Schema {
    z::object([
        ("key", metric_key()),
        ("name", z::string()),
        ("module", z::string()),
        ("unit", unit()),
        ("exact", z::boolean()),
        ("breakdowns", z::array(z::string())),
        ("filters", z::array(z::string())),
        ("dateBy", z::array(z::string())),
        ("riseIsGood", z::boolean()),
        ("breakdownNames", z::record(z::string(), z::string())),
        ("noneNames", z::record(z::string(), z::string())),
    ])
}

pub fn widget_type() -> Schema {
    z::enumeration(&WIDGET_TYPES)
}

pub fn layout() -> Schema {
    z::object([("x", z::number().int().min(0)), ("y", z::number().int().min(0)), ("w", z::number().int().min(1).max(12)), ("h", z::number().int().min(1))])
}

pub fn widget() -> Schema {
    z::object([
        ("id", id()),
        ("type", widget_type()),
        ("title", z::string().nullable()),
        ("metric", metric_key().nullable()),
        ("period", period().nullable()),
        ("compare", z::boolean()),
        ("breakdowns", z::array(z::string())),
        ("filter", filter().nullable()),
        ("riseIsGood", z::boolean()),
        ("columns", z::array(z::string())),
        ("text", z::string().nullable()),
        ("imageFileId", id().nullable()),
        ("embed", z::object([("url", z::url())]).nullable()),
        ("layout", layout()),
    ])
}

pub fn widget_input() -> Schema {
    z::object([
        ("id", id().optional().describe("Keeps an existing widget when given in dashboards.update.")),
        ("type", widget_type()),
        ("title", z::string().max(200).optional()),
        ("metric", metric_key().optional()),
        ("period", period().optional()),
        ("compare", z::boolean().optional()),
        ("breakdowns", z::array(z::string()).max(3).optional()),
        ("filter", filter().optional()),
        ("riseIsGood", z::boolean().optional()),
        ("columns", z::array(z::string()).max(50).optional()),
        ("text", z::string().max(20_000).optional()),
        ("imageFileId", id().optional()),
        ("embed", z::object([("url", z::string())]).optional()),
        ("layout", layout().optional().describe("Absent: placed after the last widget.")),
    ])
}

pub fn access() -> Schema {
    z::enumeration(&["view", "edit"])
}

pub fn share() -> Schema {
    z::object([("userId", id().optional()), ("roleId", id().optional()), ("access", access())])
}

pub fn theme() -> Schema {
    z::object([("accent", z::string()), ("font", z::string()), ("fromBrand", z::boolean())])
}

pub fn dashboard() -> Schema {
    z::object([
        ("id", id()),
        ("name", z::string()),
        ("version", z::number().int()),
        ("ownerId", id().nullable()),
        ("widgets", z::array(widget())),
        ("shares", z::array(share())),
        ("wholeSubAccount", access().nullable()),
        ("access", z::enumeration(&["owner", "edit", "view"])),
        ("theme", theme()),
        ("embeds", z::object([("passIdentity", z::boolean()), ("hosts", z::array(z::string()))])),
        ("templateId", id().nullable()),
        ("createdAt", instant()),
        ("deletedAt", instant().nullable()),
    ])
}

pub fn quick_filters() -> Schema {
    z::object([("ownerId", id().optional()), ("source", z::string().optional()), ("calendarId", id().optional())])
}

pub fn figure_state() -> Schema {
    z::enumeration(&["ok", "broken", "missing-metric", "static"])
}

pub fn widget_figure() -> Schema {
    z::object([
        ("widgetId", id()),
        ("state", figure_state()),
        ("problem", z::string().nullable()),
        ("result", metric_result().nullable()),
        ("good", z::boolean().nullable()),
        (
            "embed",
            z::object([
                ("src", z::url()),
                ("sandbox", z::string()),
                ("passed", z::object([("userId", id()), ("userName", z::string()), ("subAccountId", id()), ("subAccountName", z::string())]).nullable()),
            ])
            .nullable(),
        ),
    ])
}

pub fn template() -> Schema {
    z::object([
        ("id", id()),
        ("name", z::string()),
        ("accountId", id()),
        ("widgets", z::array(widget())),
        ("customMetrics", z::array(z::object([("key", metric_key()), ("name", z::string())]))),
    ])
}

pub fn section() -> Schema {
    z::object([
        ("id", id()),
        ("kind", z::enumeration(&["figure", "heading", "text"])),
        ("title", z::string().nullable()),
        ("widget", widget().nullable()),
        ("text", z::string().nullable()),
    ])
}

pub fn section_input() -> Schema {
    z::object([
        ("id", id().optional()),
        ("kind", z::enumeration(&["figure", "heading", "text"])),
        ("title", z::string().max(200).optional()),
        ("widget", widget_input().optional()),
        ("text", z::string().max(20_000).optional()),
    ])
}

pub fn report() -> Schema {
    z::object([
        ("id", id()),
        ("name", z::string()),
        ("version", z::number().int()),
        ("ownerId", id().nullable()),
        ("sections", z::array(section())),
        ("period", period()),
        ("compare", z::boolean()),
        ("shares", z::array(share())),
        ("createdAt", instant()),
        ("deletedAt", instant().nullable()),
    ])
}

pub fn section_result() -> Schema {
    z::object([
        ("sectionId", id()),
        ("title", z::string().nullable()),
        ("state", figure_state()),
        ("problem", z::string().nullable()),
        ("result", metric_result().nullable()),
    ])
}

pub fn email_address() -> Schema {
    z::email().transform(|v| match v {
        Value::String(s) => Value::String(madops_base::shared::js::to_lower(&s)),
        other => other,
    })
}

pub fn recurrence() -> Schema {
    z::object([
        ("rule", z::string().regex("^FREQ=(DAILY|WEEKLY|MONTHLY|YEARLY)(;[A-Z]+=[^;]+)*$", None)),
        ("timeZone", time_zone()),
        ("startsOn", local_date()),
        ("startsAt", z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", None).optional()),
    ])
}

pub fn recipients() -> Schema {
    z::object([
        ("userIds", z::array(id()).max(100).default(json!([]))),
        ("emails", z::array(email_address()).max(100).default(json!([]))),
        ("admins", z::boolean().optional()),
    ])
}

pub fn client_recipients() -> Schema {
    z::array(z::object([("clientId", id()), ("recipients", recipients())])).max(1000)
}

pub fn rollup_clients() -> Schema {
    z::array(id()).max(1000)
}

pub fn schedule() -> Schema {
    z::object([
        ("id", id()),
        ("reportId", id()),
        ("rule", recurrence()),
        ("recipients", recipients()),
        ("clients", z::array(z::object([("clientId", id()), ("recipients", recipients())])).nullable()),
        ("clientIds", z::array(id()).nullable()),
        ("status", z::enumeration(&["active", "paused", "needs-owner", "awaiting-approval"])),
        ("requesterId", id().nullable()),
        ("unsubscribed", z::array(z::string())),
        ("nextRunAt", instant().nullable()),
    ])
}

pub fn touch() -> Schema {
    z::object([
        ("at", instant()),
        ("source", z::string()),
        ("via", z::enumeration(&["visit", "form", "calendar", "call", "chat", "manual", "api", "import"])),
        ("page", z::string().nullable()),
        ("referrer", z::string().nullable()),
        (
            "utm",
            z::object([
                ("source", z::string().nullable()),
                ("medium", z::string().nullable()),
                ("campaign", z::string().nullable()),
                ("term", z::string().nullable()),
                ("content", z::string().nullable()),
            ]),
        ),
        ("clickId", z::string().nullable()),
        ("clickKind", z::enumeration(&["gclid", "fbclid", "msclkid", "ttclid"]).nullable()),
        ("throughId", id().nullable()),
    ])
}
