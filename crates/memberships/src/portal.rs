// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use async_trait::async_trait;
use madops_base::attention::app_link;
use madops_base::context::{ChangeLine, Ctx};
use madops_base::db::{Db, Param, Row};
use madops_base::error::{Error, ToolError};
use madops_base::record::state::Restored;
use madops_base::record::{Place, RecordUndoTarget, json_object, not_found, one, text};
use madops_base::shared::words;
use madops_base::visibility::RecordVisibility;
use madops_base::z;
use madops_base::z::Schema;
use serde_json::{Value, json};

use crate::util::{at_opt, big, iso_value, parsed};

pub const PORTAL_LINE: &str = "membership-portal";
pub const PORTAL_TOKEN: &str = "memberships.portal";

pub const PARTS: [&str; 9] = ["courses", "communities", "pages", "events", "invoices", "files", "bookings", "tickets", "catalogue"];

pub fn portal_action(language: &str, url: &str, key: &str) -> Value {
    if url.is_empty() { json!({ "lang": language }) } else { json!({ "lang": language, "action": { "label": words::words(language, key, &[]), "url": url } }) }
}

pub fn default_emails() -> Value {
    json!({
        "invite": {
            "subject": "You are invited to {{ portal.name }}",
            "body": "You are invited to {{ portal.name }}. Set your password within 7 days:\n\n{{ link }}",
        },
        "signIn": {
            "subject": "Your sign-in link for {{ portal.name }}",
            "body": "Sign in to {{ portal.name }} within 15 minutes:\n\n{{ link }}",
        },
    })
}

fn email() -> Schema {
    z::object([("subject", z::string().max(200)), ("body", z::string().max(20_000))])
}

pub fn settings_schema() -> Schema {
    static SCHEMA: LazyLock<Schema> = LazyLock::new(|| {
        let emails = default_emails();
        let all_on: serde_json::Map<String, Value> = PARTS.iter().map(|p| ((*p).to_owned(), Value::Bool(true))).collect();
        z::object([
            ("enabled", z::boolean().default(false)),
            ("name", z::string().max(120).nullable().default(Value::Null)),
            ("parts", z::object(PARTS.iter().map(|p| (*p, z::boolean().default(true)))).default(Value::Object(all_on))),
            ("emails", z::object([("invite", email().default(emails["invite"].clone())), ("signIn", email().default(emails["signIn"].clone()))]).default(emails.clone())),
            ("domain", z::string().nullable().default(Value::Null)),
            ("membersMayCancel", z::boolean().default(false)),
            (
                "uploads",
                z::object([("folderId", z::uuid().nullable().default(Value::Null)), ("limitMb", z::number().int().min(1).max(500).default(25))]).default(json!({ "folderId": null, "limitMb": 25 })),
            ),
            ("calendarIds", z::array(z::uuid()).default(json!([]))),
            ("assistantAgentId", z::uuid().nullable().default(Value::Null)),
            ("assistantChannelAccountId", z::uuid().nullable().default(Value::Null)),
            ("assistantWidgetKey", z::string().nullable().default(Value::Null)),
            ("homePageId", z::uuid().nullable().default(Value::Null)),
        ])
    });
    SCHEMA.clone()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Portal {
    pub id: String,
    pub slug: String,
    pub settings: Value,
    pub published: bool,
    pub published_at: Option<i64>,
    pub version: i64,
}

impl Portal {
    pub fn setting(&self, key: &str) -> &Value {
        self.settings.get(key).unwrap_or(&Value::Null)
    }

    pub fn enabled(&self) -> bool {
        self.setting("enabled").as_bool().unwrap_or(false)
    }

    pub fn open(&self) -> bool {
        self.enabled() && self.published
    }

    pub fn name(&self) -> Option<String> {
        self.setting("name").as_str().map(str::to_owned)
    }

    pub fn domain(&self) -> Option<String> {
        self.setting("domain").as_str().map(str::to_owned)
    }
}

fn portal_of(row: &Row) -> Result<Portal, Error> {
    let mut raw = row.value("settings");
    if raw.is_null() {
        raw = json!({});
    }
    let settings = parsed(&settings_schema(), &raw)?;
    Ok(Portal { id: row.string("id"), slug: row.string("slug"), settings, published: row.bool("published").unwrap_or(false), published_at: row.ms("published_at"), version: big(row, "version") })
}

pub async fn portal_of_place(db: &Db, place: &Place, lock: bool) -> Result<Portal, Error> {
    let sql = format!("SELECT id, slug, settings, published, published_at, version FROM membership_portals WHERE sub_account_id = $1 AND account_id = $2 {}", if lock { "FOR UPDATE" } else { "" });
    let row = one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id)]).await?.ok_or_else(not_found)?;
    portal_of(&row)
}

pub async fn portal_by_slug(db: &Db, place: &Place, slug: &str) -> Result<Option<Portal>, Error> {
    let row = one(
        db,
        "SELECT id, slug, settings, published, published_at, version FROM membership_portals WHERE sub_account_id = $1 AND account_id = $2 AND slug = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(slug)],
    )
    .await?;
    row.as_ref().map(portal_of).transpose()
}

pub fn part_on(portal: &Portal, part: &str) -> bool {
    portal.open() && portal.setting("parts").get(part).and_then(Value::as_bool).unwrap_or(false)
}

pub async fn write_portal(db: &Db, place: &Place, id: &str, settings: &Value, published: bool, published_at: Option<i64>) -> Result<Portal, Error> {
    let row = one(
        db,
        "UPDATE membership_portals SET settings = $4::jsonb, published = $5, published_at = $6, version = version + 1\n      WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING id, slug, settings, published, published_at, version",
        &[text(&place.sub_account_id), text(&place.account_id), text(id), Param::json(settings), Param::from(published), at_opt(published_at)],
    )
    .await?
    .ok_or_else(not_found)?;
    portal_of(&row)
}

pub async fn check_closing(db: &Db, place: &Place, before: &Portal, opens: bool, how: &str) -> Result<(), Error> {
    if opens || !before.open() {
        return Ok(());
    }
    let paying = one(
        db,
        "SELECT count(DISTINCT contact_id)::int8 AS n FROM membership_entitlements WHERE sub_account_id = $1 AND account_id = $2 AND source = 'purchase' AND ended_at IS NULL AND (ends_at IS NULL OR ends_at > now())",
        &[text(&place.sub_account_id), text(&place.account_id)],
    )
    .await?
    .map_or(0, |r| big(&r, "n"));
    if paying == 0 {
        return Ok(());
    }
    let who = if paying == 1 { "1 Member who paid".to_owned() } else { format!("{paying} Members who paid") };
    let message = format!("{who} could no longer open what they bought.");
    Err(ToolError::invalid(format!("Nothing was changed. {message} {how}")).with_field("evenIfPaying", message).into())
}

fn portal_state(p: &Portal) -> Value {
    json!({ "settings": p.settings, "published": p.published, "publishedAt": iso_value(p.published_at) })
}

pub fn log_portal(ctx: &Ctx, before: &Portal, after: &Portal) {
    ctx.activity.change(ChangeLine::new(PORTAL_LINE, after.id.clone(), Some(json_object(&portal_state(before))), Some(json_object(&portal_state(after))), Some(before.version), after.version));
}

pub struct PortalUndo;

#[async_trait]
impl RecordUndoTarget for PortalUndo {
    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        let row = one(db, "SELECT version FROM membership_portals WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", &[text(&place.sub_account_id), text(&place.account_id), text(id)]).await?;
        Ok(row.map(|r| big(&r, "version")))
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let settings = match state.get("settings") {
            None | Some(Value::Null) => json!({}),
            Some(s) => s.clone(),
        };
        let settings = parsed(&settings_schema(), &settings)?;
        let published = state.get("published") == Some(&Value::Bool(true));
        check_closing(db, place, &portal_of_place(db, place, false).await?, published && settings["enabled"] == Value::Bool(true), "To close it all the same, unpublish it in the portal's settings.").await?;
        let published_at = state.get("publishedAt").and_then(Value::as_str).map(str::to_owned);
        let row = one(
            db,
            "UPDATE membership_portals SET settings = $4::jsonb, published = $5, published_at = $6, version = version + 1\n      WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING id, slug, settings, published, published_at, version",
            &[text(&place.sub_account_id), text(&place.account_id), text(id), Param::json(&settings), Param::from(published), Param::from(published_at)],
        )
        .await?
        .ok_or_else(not_found)?;
        Ok(Restored { version: portal_of(&row)?.version, ..Restored::default() })
    }

    async fn describe(&self, db: &Db, place: &Place, _id: &str, _visibility: &RecordVisibility) -> Result<Option<String>, Error> {
        let p = portal_of_place(db, place, false).await?;
        Ok(Some(format!("the portal is now {} and {}", if p.enabled() { "on" } else { "off" }, if p.published { "published" } else { "unpublished" })))
    }
}

pub async fn brand_portal_host(ctx: &Ctx) -> Result<Option<String>, Error> {
    let theme = ctx.tools().call("brands.theme.get", json!({})).await?;
    let Some(data) = theme.data() else { return Ok(None) };
    let host = match data.get("portalHost") {
        Some(Value::String(h)) if !h.is_empty() => Some(Value::String(h.clone())),
        _ => data.get("appHost").cloned(),
    };
    Ok(match host {
        Some(Value::String(h)) if !h.is_empty() => Some(h),
        _ => None,
    })
}

pub const PORTAL_URL_CALLS: [&str; 2] = ["brands.theme.get", "sites.domains.list"];

pub async fn domain_verified(ctx: &Ctx, domain: &str) -> Result<bool, Error> {
    let listed = ctx.tools().call("sites.domains.list", json!({ "purpose": "portal" })).await?;
    let Some(data) = listed.data() else { return Ok(false) };
    let domains = data.get("domains").and_then(Value::as_array).cloned().unwrap_or_default();
    Ok(domains.iter().any(|d| d.get("host").and_then(Value::as_str) == Some(domain) && d.get("status").and_then(Value::as_str) == Some("verified")))
}

pub async fn portal_url(ctx: &Ctx, portal: &Portal) -> Result<Option<String>, Error> {
    if let Some(domain) = portal.domain() {
        if domain_verified(ctx, &domain).await? {
            return Ok(Some(app_link(&domain, &format!("/portal/{}", portal.slug))?));
        }
    }
    match brand_portal_host(ctx).await? {
        None => Ok(None),
        Some(host) => Ok(Some(app_link(&host, &format!("/portal/{}", portal.slug))?)),
    }
}
