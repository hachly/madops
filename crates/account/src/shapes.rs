// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::record::access::require_own_brand;
use madops_base::error::ToolError;
use madops_base::record::invalid;
use madops_base::record::record_data;
use madops_base::shared::phone::{dialable_phone, example_phone, normalise_phone};
use madops_base::shared::text_marks::mark_link;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Exposure, Handler, Tool, ToolScope, UndoRule};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

pub fn id() -> Schema {
    z::uuid()
}

pub fn instant() -> Schema {
    z::bounded_instant()
}

pub fn local_date() -> Schema {
    z::bounded_local_date()
}

pub fn currency() -> Schema {
    z::string().regex("^[A-Z]{3}$", None)
}

pub fn country_code() -> Schema {
    z::string().regex("^[A-Z]{2}$", None)
}

pub fn money() -> Schema {
    z::object([("amountMicros", z::number().int()), ("currency", currency())])
}

pub fn business_address() -> Schema {
    z::object([
        ("lines", z::array(z::string().trim().min(1).message("An address line is empty: take it out.").max(200)).max(5)),
        ("city", z::string().trim().max(200)),
        ("region", z::string().trim().max(200).nullable().optional()),
        ("postalCode", z::string().trim().max(40).nullable().optional()),
        ("country", country_code()),
    ])
    .describe("As much of the address as is known: lines may be empty and city blank. Marketing email shows it only once it has a street and a city.")
}

pub fn stored_address() -> Schema {
    z::object([
        ("lines", z::array(z::string())),
        ("city", z::string()),
        ("region", z::string().nullable().optional()),
        ("postalCode", z::string().nullable().optional()),
        ("country", country_code()),
    ])
}

fn trimmed_or_null(value: Option<&Value>) -> Value {
    match value.and_then(Value::as_str).map(madops_base::shared::js::trim) {
        Some(text) if !text.is_empty() => Value::String(text.to_owned()),
        _ => Value::Null,
    }
}

pub fn plain_address(a: &Value) -> Value {
    let Value::Object(a) = a else { return Value::Null };
    json!({
        "lines": a.get("lines").cloned().unwrap_or(Value::Null),
        "city": a.get("city").cloned().unwrap_or(Value::Null),
        "region": trimmed_or_null(a.get("region")),
        "postalCode": trimmed_or_null(a.get("postalCode")),
        "country": a.get("country").cloned().unwrap_or(Value::Null),
    })
}

pub fn contact_phone() -> Schema {
    z::string().trim().max(40)
}

pub fn with_whole_phone(mut input: Value, kept: Option<&str>) -> Result<Value, ToolError> {
    let Some(phone) = input.get("phone").and_then(Value::as_str) else { return Ok(input) };
    let country = input.get("country").and_then(Value::as_str).or_else(|| input.pointer("/address/country").and_then(Value::as_str)).or(kept);
    let whole = if phone.starts_with('+') || phone.starts_with("00") { normalise_phone(phone, None) } else { country.and_then(|c| dialable_phone(phone, Some(c))) };
    let Some(whole) = whole else {
        let first = if country.is_some() { "Give" } else { "Choose the country, or give" };
        return Err(invalid("phone", format!("{first} the phone number in international form, such as {}.", example_phone(country))));
    };
    input["phone"] = Value::String(whole);
    Ok(input)
}

pub fn contact_website() -> Schema {
    z::preprocess(
        |value, _| match value {
            Some(Value::String(address)) => Some(Value::String(mark_link(&address))),
            other => other,
        },
        z::url_with(Some("^https?$"), None).message("Give the website as a web address, such as https://example.com.").max(2_000),
    )
}

pub fn contact_email() -> Schema {
    z::email().max(254)
}

pub fn contact_name() -> Schema {
    z::string().trim().min(1).max(200)
}

pub fn page_input() -> Schema {
    z::object([("cursor", z::string().optional()), ("limit", z::coerce_number().int().min(1).max(200).optional())])
}

pub fn list_param(item: Schema, min: usize) -> Schema {
    z::preprocess(
        |value, _| match value {
            None => None,
            Some(Value::Array(items)) => Some(Value::Array(items)),
            Some(other) => Some(Value::Array(vec![other])),
        },
        z::array(item).min(min),
    )
}

pub fn json_param(schema: Schema) -> Schema {
    z::preprocess(
        |value, _| match value {
            Some(Value::String(text)) => Some(serde_json::from_str::<Value>(&text).map(madops_base::json::normalize_numbers).unwrap_or(Value::String(text))),
            other => other,
        },
        schema,
    )
}

pub fn client() -> Schema {
    z::object([
        ("id", id()),
        ("name", z::string()),
        ("brandId", id()),
        ("timeZone", z::string()),
        ("country", country_code().nullable()),
        ("currency", currency()),
        ("clientPlanId", id().nullable()),
        ("tags", z::array(z::string())),
        ("pausedAt", instant().nullable()),
        ("deletedAt", instant().nullable()),
        ("createdAt", instant()),
    ])
}

pub const REBILL_ITEMS: [&str; 6] = ["texts", "calls", "email", "ai", "numbers", "registrations"];

pub fn rebill_item() -> Schema {
    z::enumeration(&REBILL_ITEMS)
}

pub fn rebill_target() -> Schema {
    z::union(vec![z::object([("subAccountId", id())]), z::object([("clientPlanId", id())]), z::object([("brandId", id())])])
}

pub const OUR_PRICES: [(&str, i64); 6] = [("texts", 8_300), ("calls", 14_000), ("email", 100), ("ai", 20_000), ("numbers", 1_150_000), ("registrations", 4_500_000)];

pub fn our_price(item: &str) -> i64 {
    OUR_PRICES.iter().find(|(k, _)| *k == item).map_or(0, |(_, v)| *v)
}

pub const LOCKABLE_SETTINGS: [&str; 5] = ["name", "address", "logo", "timeZone", "brand"];

pub fn lockable_setting() -> Schema {
    z::enumeration(&LOCKABLE_SETTINGS)
}

pub fn feature_switch() -> Schema {
    z::object([
        ("module", z::string()),
        ("on", z::boolean()),
        ("setBy", z::enumeration(&["account", "client-plan", "sub-account", "default"])),
        ("subAccountMayChange", z::boolean()),
    ])
}

pub const MODULES: [&str; 20] = [
    "dashboard",
    "conversations",
    "calendars",
    "contacts",
    "companies",
    "opportunities",
    "tasks",
    "projects",
    "custom-objects",
    "payments",
    "phone",
    "email",
    "marketing",
    "workflows",
    "sites",
    "memberships",
    "reputation",
    "reporting",
    "ai",
    "media",
];

pub fn bulk_change() -> Schema {
    z::object([
        ("features", z::record(z::string(), z::boolean()).optional()),
        ("addTags", z::array(z::string().trim().min(1)).optional()),
        ("removeTags", z::array(z::string().trim().min(1)).optional()),
        ("rebilling", z::object([("item", rebill_item()), ("rebill", z::boolean()), ("markupBps", z::number().int().optional())]).optional()),
    ])
}

pub fn bulk_item() -> Schema {
    z::object([
        ("subAccountId", id()),
        ("name", z::string()),
        ("status", z::enumeration(&["pending", "done", "skipped", "failed"])),
        ("reason", z::string().nullable()),
    ])
}

pub fn bulk_job(stops: Option<Schema>) -> Schema {
    let job = [("id", id()), ("status", z::enumeration(&["queued", "running", "finished"])), ("change", bulk_change()), ("items", z::array(bulk_item()))];
    z::object(job.into_iter().chain(stops.map(|stops| ("stops", stops))))
}

pub fn interval() -> Schema {
    z::enumeration(&["month", "year"])
}

pub fn coupon() -> Schema {
    z::object([
        ("id", id()),
        ("code", z::string()),
        ("percentOff", z::number().int().nullable()),
        ("amountOff", money().nullable()),
        ("months", z::number().int().nullable()),
    ])
}

pub fn client_plan() -> Schema {
    z::object([
        ("id", id()),
        ("brandId", id()),
        ("name", z::string()),
        ("price", money()),
        ("interval", interval()),
        ("setupFee", money().nullable()),
        ("trialDays", z::number().int()),
        ("perSeat", z::boolean()),
        ("seats", z::number().int().nullable()),
        ("limits", z::object([("contacts", z::number().int().nullable())])),
        ("modules", z::array(z::string())),
        ("snapshotId", id().nullable()),
        ("approveSignups", z::boolean()),
        ("coupons", z::array(coupon())),
        ("createdAt", instant()),
    ])
}

pub const SUBSCRIPTION_STATUSES: [&str; 6] = ["awaiting-payment", "trialing", "active", "past-due", "cancelling", "ended"];

pub fn subscription() -> Schema {
    z::object([
        ("id", id()),
        ("subAccountId", id()),
        ("clientPlanId", id()),
        ("status", z::enumeration(&SUBSCRIPTION_STATUSES)),
        ("price", money()),
        ("seats", z::number().int().nullable()),
        ("paymentAccountId", id()),
        ("currentPeriodEnd", instant().nullable()),
        ("cancelAt", instant().nullable()),
        ("coupon", z::object([("code", z::string()), ("monthsLeft", z::number().int().nullable())]).nullable()),
    ])
}

pub fn handover_preview() -> Schema {
    z::object([("moves", z::array(z::string())), ("stays", z::array(z::string()))])
}

pub fn handover() -> Schema {
    z::object([
        ("id", id()),
        ("subAccountId", id()),
        ("fromAccountId", id()),
        ("toAccountId", id().nullable()),
        ("toEmail", z::string().nullable()),
        ("kind", z::enumeration(&["offer", "request"])),
        ("status", z::enumeration(&["open", "moving", "accepted", "cancelled"])),
        ("preview", handover_preview()),
        ("createdAt", instant()),
        ("expiresAt", instant().nullable()),
    ])
}

pub fn account_state() -> Schema {
    z::object([("id", id()), ("name", z::string()), ("closedAt", instant().nullable()), ("purgeAt", instant().nullable())])
}

pub const STAFF: [PrincipalKind; 5] = [PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App];

const UNSET_UNDO: &str = "";

pub fn defaults() -> Tool {
    Tool {
        scope: ToolScope::Account,
        principals: STAFF.to_vec(),
        consent: false,
        exposure: Exposure::All,
        sensitive: None,
        copy: record_data(),
        undo: UndoRule::none(UNSET_UNDO),
        ..Tool::default()
    }
}

fn brand_checked(inner: Handler) -> Handler {
    std::sync::Arc::new(move |input: Value, ctx| {
        let inner = inner.clone();
        Box::pin(async move {
            let brand = input.get("brandId").cloned().unwrap_or(Value::Null);
            require_own_brand(&ctx, &brand).await?;
            inner(input, ctx).await
        })
    })
}

pub fn account_tool(mut tool: Tool) -> Tool {
    if matches!(&tool.undo, UndoRule::None { none, .. } if *none == UNSET_UNDO) {
        tool.undo = match tool.action_class {
            ActionClass::Reversible => UndoRule::by("activity-log.undo"),
            ActionClass::Read => UndoRule::none("Reads change nothing."),
            ActionClass::Irreversible => UndoRule::none("It cannot be taken back; it can only be done again the other way."),
            ActionClass::Compensatable => UndoRule::none("Corrected by a new action, such as cancelling or changing it again, not undone."),
        };
    }
    if tool.scope == ToolScope::Either && tool.action_class == ActionClass::Read {
        tool.handler = brand_checked(tool.handler.clone());
    }
    tool
}
