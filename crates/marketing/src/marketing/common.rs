// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::Arc;

use madops_base::context::Ctx;
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::record::schemas::ID;
use madops_base::record::{Place, not_found};
use madops_base::seams::engine::DispatchSender;
use madops_base::tool::SensitiveKind;
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};

use crate::objects::{ObjectKind, Remove, Row, Sends, field, id_of, iso_or_null, js_slice, js_trim, load_row, number, rows_of, str_list, text, to_fixed};
use crate::providers::{Net, NetList, SocialAvailability, networks};

pub fn first_characters(value: &str, limit: usize) -> String {
    value.chars().take(limit).collect()
}

pub const TAG_CHARACTERS: usize = 60;
pub const NOTE_CHARACTERS: usize = 10_000;

pub fn post_tag() -> Schema {
    z::string()
        .trim()
        .min(1)
        .refine(|v| v.as_str().is_some_and(|s| s.chars().count() <= TAG_CHARACTERS), "A tag holds at most 60 characters.")
        .meta(json!({ "maxLength": TAG_CHARACTERS }))
}

pub fn post_notes() -> Schema {
    z::string()
        .refine(|v| v.as_str().is_some_and(|s| s.chars().count() <= NOTE_CHARACTERS), "Notes hold at most 10000 characters.")
        .meta(json!({ "maxLength": NOTE_CHARACTERS }))
}

pub const MARKETING: &str = "marketing";
pub const SOCIAL_TOKEN: &str = "marketing.social-token";
pub const SOCIAL_MODULE: &str = "campaigns";
pub const SOCIAL_CHANNEL: &str = "social";

pub fn comment_failed_key(campaign_id: &str, account_id: &str) -> String {
    format!("social-comment-failed:campaign:{campaign_id}:{account_id}")
}

pub static ACCOUNT: ObjectKind = ObjectKind::new(
    "social-account",
    "social_accounts",
    &["network", "kind", "name", "external_ref", "status", "status_reason", "own_credentials", "connected_by", "connected_at", "invite_id", "connected_through"],
    Remove::Values(r#"{"status":"disconnected","status_reason":"The connection was undone."}"#),
);

pub static GROUP: ObjectKind = ObjectKind::new("social-account-group", "social_account_groups", &["name", "account_ids", "deleted_at"], Remove::Trash);

fn campaign_going(row: &Row) -> bool {
    field(row, "deleted_at").is_null()
        && if field(row, "type").as_str() == Some("ad") {
            matches!(field(row, "status").as_str(), Some("published" | "paused" | "failed"))
        } else {
            field(row, "status").as_str() == Some("scheduled")
        }
}

fn campaign_ask(row: &Row) -> (SensitiveKind, String) {
    let name = text(field(row, "name"));
    let at = iso_or_null(field(row, "scheduled_at")).unwrap_or_else(|| "its time".into());
    match field(row, "type").as_str() {
        Some("ad") => (
            SensitiveKind::MoneyAboveCap,
            format!("Changing the ad \"{name}\" at its network (its creatives, link, budget or end) changes what it shows and spends; it needs a person's approval, as publishing it does."),
        ),
        Some("email") => (
            SensitiveKind::BulkSend,
            format!("Changing the email Campaign \"{name}\" scheduled for {at} changes what it sends, to whom or when; it needs a person's approval, as scheduling it does."),
        ),
        _ => {
            let words = js_slice(&content_text(row), 0, Some(200));
            let quoted = if words.is_empty() { String::new() } else { format!(" \"{words}\"") };
            (SensitiveKind::BulkSend, format!("Changing the post{quoted} scheduled for {at} changes what goes out on its own; it needs a person's approval, as scheduling it does."))
        }
    }
}

pub static CAMPAIGN: ObjectKind = ObjectKind {
    kind: "campaign",
    table: "campaigns",
    columns: &[
        "type",
        "name",
        "status",
        "scheduled_at",
        "ends_at",
        "content",
        "content_version",
        "account_ids",
        "tags",
        "notes",
        "approval",
        "approved_version",
        "approved_request_id",
        "approval_comment",
        "series_id",
        "template_id",
        "outside",
        "external_id",
        "published_at",
        "scheduled_by",
        "folder_id",
        "deleted_at",
    ],
    remove: Remove::Trash,
    right: None,
    stamped: true,
    json_arrays: &[],
    saved: None,
    sends: Some(Sends { going: campaign_going, carries: &["content", "account_ids", "scheduled_at", "ends_at"], ask: campaign_ask }),
};

pub const SCHEDULE_TOOL: &str = "social.posts.schedule";

pub fn posts_actions(create: bool, schedule: bool) -> Vec<madops_base::tool::PerformedAction> {
    let mut out = Vec::new();
    if create {
        out.push(madops_base::tool::PerformedAction { tool: "social.posts.create".into(), input: json!({ "text": "" }) });
    }
    if schedule {
        out.push(madops_base::tool::PerformedAction { tool: SCHEDULE_TOOL.into(), input: json!({ "id": "00000000-0000-7000-8000-000000000000", "at": "2027-01-18T09:00:00.000Z" }) });
    }
    out
}

pub fn kept_sender(value: &Value) -> Option<DispatchSender> {
    let parsed = madops_base::seams::engine::dispatch_sender().parse(value).ok()?;
    serde_json::from_value(parsed).ok()
}

pub static TARGET: ObjectKind = ObjectKind::new(
    "campaign-target",
    "campaign_targets",
    &["campaign_id", "social_account_id", "status", "reason", "external_id", "url", "published_at"],
    Remove::Values(r#"{"status":"cancelled"}"#),
);

#[derive(Clone)]
pub struct SocialNets {
    pub now: Arc<dyn NetList>,
    pub availability: Option<Arc<dyn SocialAvailability>>,
}

impl SocialNets {
    async fn on(&self) -> Result<Option<HashSet<String>>, Error> {
        Ok(match &self.availability {
            None => None,
            Some(a) => a.on().await?.map(|names| names.into_iter().collect()),
        })
    }

    pub async fn get(&self, name: &str) -> Result<Option<Net>, Error> {
        self.now.get(name).await
    }

    pub async fn all(&self) -> Result<Vec<Net>, Error> {
        let open = self.on().await?;
        let offered = self.now.offered().await?;
        Ok(match open {
            None => offered,
            Some(open) => offered.into_iter().filter(|n| open.contains(&n.name())).collect(),
        })
    }

    pub async fn coming_soon(&self) -> Result<Vec<Value>, Error> {
        let Some(open) = self.on().await? else { return Ok(Vec::new()) };
        let known = match &self.availability {
            Some(a) => a.known().await?,
            None => Vec::new(),
        };
        let offered: Vec<Value> = self.now.offered().await?.iter().map(|n| json!({ "name": n.name(), "label": n.label(), "kind": n.fact("kind") })).collect();
        let mut seen = HashSet::new();
        let mut soon = Vec::new();
        for n in known.iter().chain(offered.iter()) {
            let name = n.get("name").and_then(Value::as_str).unwrap_or_default().to_owned();
            if !open.contains(&name) && seen.insert(name.clone()) {
                soon.push(json!({ "name": name, "label": n.get("label").cloned().unwrap_or(Value::Null), "kind": n.get("kind").cloned().unwrap_or(Value::Null) }));
            }
        }
        Ok(soon)
    }

    pub async fn unavailable(&self, name: &str) -> Result<Option<String>, Error> {
        let Some(open) = self.on().await? else { return Ok(None) };
        if open.contains(name) {
            return Ok(None);
        }
        let known = match &self.availability {
            Some(a) => a.known().await?,
            None => Vec::new(),
        };
        let label = match known.iter().find(|n| n.get("name").and_then(Value::as_str) == Some(name)) {
            Some(shape) => Some(text(shape.get("label").unwrap_or(&Value::Null))),
            None => self.now.get(name).await?.map(|n| n.label()),
        };
        Ok(label.map(|label| format!("{label} is not available yet; it is coming soon.")))
    }

    pub async fn label_of(&self, name: &str) -> Result<String, Error> {
        Ok(self.get(name).await?.map_or_else(|| name.to_owned(), |n| n.label()))
    }
}

pub fn networks_of(ctx: &Ctx) -> SocialNets {
    let all = networks(ctx);
    SocialNets { now: all.social.clone(), availability: all.social_availability.clone() }
}

pub fn instant() -> Schema {
    z::bounded_offset_instant()
}

pub fn account_kind() -> Schema {
    z::enumeration(&["page", "profile", "business-profile", "short-video"])
}

pub fn social_account() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("network", z::string()),
        ("networkLabel", z::string()),
        ("kind", account_kind()),
        ("name", z::string()),
        ("status", z::enumeration(&["connected", "needs-reconnect", "disconnected"])),
        ("statusReason", z::string().nullable()),
        ("ownCredentials", z::boolean()),
        ("connectedThrough", z::object([("network", z::string()), ("label", z::string())]).nullable()),
        ("connectedAt", instant()),
    ])
}

pub async fn account_out(nets: &SocialNets, row: &Row) -> Result<Value, Error> {
    let network = text(field(row, "network"));
    let through = match field(row, "connected_through") {
        Value::String(s) => Some(s.clone()),
        _ => None,
    };
    let connected_through = match through {
        None => Value::Null,
        Some(t) => json!({ "network": t, "label": nets.label_of(&t).await? }),
    };
    Ok(json!({
        "id": id_of(row),
        "network": network,
        "networkLabel": nets.label_of(&network).await?,
        "kind": field(row, "kind"),
        "name": text(field(row, "name")),
        "status": field(row, "status"),
        "statusReason": crate::objects::opt_str(row, "status_reason"),
        "ownCredentials": field(row, "own_credentials").as_bool() == Some(true),
        "connectedThrough": connected_through,
        "connectedAt": iso_or_null(field(row, "connected_at")).unwrap_or_else(|| madops_base::json::iso_ms(0)),
    }))
}

pub fn media_item() -> Schema {
    z::object([
        ("fileId", ID.clone().optional()),
        ("url", z::string().regex(r"^https:\/\/", Some("An https address.")).max(2_000).optional()),
        ("kind", z::enumeration(&["image", "video"]).optional()),
        ("seconds", z::number().nonnegative().max(86_400.0).optional()),
        ("bytes", z::number().int().nonnegative().optional()),
    ])
}

pub fn stored_media() -> Schema {
    z::object([
        ("fileId", ID.clone().nullable()),
        ("url", z::string()),
        ("kind", z::enumeration(&["image", "video"])),
        ("seconds", z::number().nullable()),
        ("bytes", z::number().nullable()),
        ("name", z::string()),
    ])
}

pub fn options() -> Schema {
    z::record(
        z::string().regex(r"^[A-Za-z][A-Za-z0-9_]{0,63}$", Some("An option by the network's own name, such as \"privacyLevel\".")),
        z::union(vec![z::string().max(5_000), z::number(), z::boolean(), z::null()]),
    )
    .refine(|v| v.as_object().is_none_or(|o| o.len() <= 30), "At most 30 options.")
}

pub fn version() -> Schema {
    z::object([
        ("text", z::string().max(10_000).optional()),
        ("media", z::array(media_item()).max(20).optional()),
        ("firstComment", z::string().max(2_200).nullable().optional()),
        (
            "options",
            options()
                .optional()
                .describe("Settings only this account's network takes, by its own names (TikTok's privacyLevel, YouTube's title, Instagram's shareToFeed...); its network checks them."),
        ),
    ])
}

pub fn content_of(row: &Row) -> Value {
    let c = match field(row, "content") {
        Value::Object(o) => o.clone(),
        _ => Map::new(),
    };
    let mut out = Map::new();
    out.insert("text".into(), json!(c.get("text").and_then(Value::as_str).unwrap_or_default()));
    out.insert("media".into(), match c.get("media") {
        Some(Value::Array(a)) => Value::Array(a.clone()),
        _ => json!([]),
    });
    out.insert("link".into(), match c.get("link") {
        Some(Value::String(s)) => json!(s),
        _ => Value::Null,
    });
    out.insert("firstComment".into(), match c.get("firstComment") {
        Some(Value::String(s)) => json!(s),
        _ => Value::Null,
    });
    out.insert("versions".into(), match c.get("versions") {
        Some(v @ (Value::Object(_) | Value::Array(_))) => v.clone(),
        Some(Value::Null) => Value::Null,
        _ => json!({}),
    });
    if let Some(names @ (Value::Object(_) | Value::Array(_))) = c.get("valueNames") {
        out.insert("valueNames".into(), names.clone());
    }
    Value::Object(out)
}

pub fn content_text(row: &Row) -> String {
    text(content_of(row).get("text").unwrap_or(&Value::Null))
}

fn version_entry<'a>(content: &'a Value, account_id: &str) -> Option<&'a Map<String, Value>> {
    content.get("versions").and_then(|v| v.get(account_id)).and_then(Value::as_object)
}

pub fn version_for(content: &Value, account_id: &str, takes_comment: bool) -> Value {
    let empty = Map::new();
    let v = version_entry(content, account_id).unwrap_or(&empty);
    let pick = |key: &str| match v.get(key) {
        Some(found) if !found.is_null() => found.clone(),
        _ => content.get(key).cloned().unwrap_or(Value::Null),
    };
    let first_comment = match v.get("firstComment") {
        None => {
            if takes_comment {
                content.get("firstComment").cloned().unwrap_or(Value::Null)
            } else {
                Value::Null
            }
        }
        Some(found) => found.clone(),
    };
    let mut out = Map::new();
    out.insert("text".into(), pick("text"));
    out.insert("media".into(), pick("media"));
    out.insert("firstComment".into(), first_comment);
    out.insert("link".into(), content.get("link").cloned().unwrap_or(Value::Null));
    if let Some(Value::Object(options)) = v.get("options")
        && !options.is_empty()
    {
        out.insert("options".into(), Value::Object(options.clone()));
    }
    Value::Object(out)
}

pub async fn comment_takers(nets: &SocialNets, accounts: &[Row]) -> Result<Vec<String>, Error> {
    let mut out = Vec::new();
    for a in accounts {
        if let Some(n) = nets.get(&text(field(a, "network"))).await?
            && n.fact("rules").get("firstComment").and_then(Value::as_bool) == Some(true)
        {
            out.push(id_of(a));
        }
    }
    Ok(out)
}

pub fn problem() -> Schema {
    z::object([("accountId", ID.clone().nullable()), ("path", z::string()), ("message", z::string())])
}

fn problem_of(account_id: &str, path: String, message: String) -> Value {
    json!({ "accountId": account_id, "path": path, "message": message })
}

fn rule_number(rules: &Value, key: &str) -> Option<f64> {
    rules.get(key).and_then(Value::as_f64)
}

fn js_num(n: f64) -> String {
    madops_base::json::js_number(n)
}

pub async fn check_post(content: &Value, accounts: &[Row], nets: &SocialNets) -> Result<Vec<Value>, Error> {
    let mut problems = Vec::new();
    for account in accounts {
        let account_id = id_of(account);
        let name = text(field(account, "name"));
        let Some(network) = nets.get(&text(field(account, "network"))).await? else {
            problems.push(problem_of(&account_id, format!("accounts.{account_id}"), format!("{name}: its network cannot be reached here.")));
            continue;
        };
        if let Some(closed) = nets.unavailable(&network.name()).await? {
            problems.push(problem_of(&account_id, format!("accounts.{account_id}"), format!("{name}: {closed}")));
            continue;
        }
        let label = network.label();
        let rules = network.fact("rules").clone();
        let first_comment_rule = rules.get("firstComment").and_then(Value::as_bool) == Some(true);
        let v = version_for(content, &account_id, first_comment_rule);
        let own = version_entry(content, &account_id).cloned();
        let at = |field: &str| -> String {
            match own.as_ref().and_then(|o| o.get(field)) {
                Some(_) => format!("versions.{account_id}.{field}"),
                None => field.to_owned(),
            }
        };
        let v_text = text(v.get("text").unwrap_or(&Value::Null));
        let media: Vec<Value> = v.get("media").and_then(Value::as_array).cloned().unwrap_or_default();
        let length = v_text.chars().count() as f64;
        let max_text = rule_number(&rules, "maxText").unwrap_or(f64::NAN);
        if length > max_text {
            problems.push(problem_of(&account_id, at("text"), format!("{name} ({label}) takes at most {} characters; this version has {}.", js_num(max_text), js_num(length))));
        }
        if js_trim(&v_text).is_empty() && media.is_empty() {
            problems.push(problem_of(&account_id, at("text"), format!("{name}: a post needs words or media.")));
        }
        let images = media.iter().filter(|m| m.get("kind").and_then(Value::as_str) == Some("image")).count() as f64;
        let videos = media.iter().filter(|m| m.get("kind").and_then(Value::as_str) == Some("video")).count() as f64;
        let max_images = rule_number(&rules, "maxImages").unwrap_or(f64::NAN);
        let max_videos = rule_number(&rules, "maxVideos").unwrap_or(f64::NAN);
        if images > max_images {
            let message = if max_images == 0.0 { format!("{name} ({label}) takes no images.") } else { format!("{name} ({label}) takes at most {} images.", js_num(max_images)) };
            problems.push(problem_of(&account_id, at("media"), message));
        }
        if videos > max_videos {
            let message = if max_videos == 0.0 { format!("{name} ({label}) takes no videos.") } else { format!("{name} ({label}) takes at most {} videos.", js_num(max_videos)) };
            problems.push(problem_of(&account_id, at("media"), message));
        }
        if rules.get("needsMedia").and_then(Value::as_bool) == Some(true) && media.is_empty() {
            let what = if max_images == 0.0 {
                "a video"
            } else if max_videos == 0.0 {
                "an image"
            } else {
                "an image or a video"
            };
            problems.push(problem_of(&account_id, at("media"), format!("{name} ({label}) needs {what}.")));
        }
        let max_seconds = rule_number(&rules, "maxVideoSeconds");
        let max_bytes = rule_number(&rules, "maxBytes");
        for (i, m) in media.iter().enumerate() {
            let seconds = m.get("seconds").and_then(Value::as_f64);
            if m.get("kind").and_then(Value::as_str) == Some("video")
                && let (Some(limit), Some(seconds)) = (max_seconds, seconds)
                && seconds > limit
            {
                problems.push(problem_of(&account_id, format!("{}.{i}", at("media")), format!("{name} ({label}) takes videos up to {}; this one is {}.", minutes(limit), minutes(seconds))));
            }
            if let (Some(limit), Some(bytes)) = (max_bytes, m.get("bytes").and_then(Value::as_f64))
                && bytes > limit
            {
                let file = match m.get("name").and_then(Value::as_str) {
                    Some(n) if !n.is_empty() => n.to_owned(),
                    _ => "this one".to_owned(),
                };
                problems.push(problem_of(
                    &account_id,
                    format!("{}.{i}", at("media")),
                    format!("{name} ({label}) takes files up to {} MB; {file} is larger.", js_num(js_round(limit / 1_000_000.0))),
                ));
            }
        }
        if let Some(Value::String(comment)) = v.get("firstComment")
            && !comment.is_empty()
            && !first_comment_rule
        {
            problems.push(problem_of(&account_id, at("firstComment"), format!("{name} ({label}) takes no first comment.")));
        }
        if network.has("check") {
            let mut asked = Map::new();
            asked.insert("text".into(), json!(v_text));
            asked.insert("media".into(), Value::Array(media.clone()));
            asked.insert("link".into(), v.get("link").cloned().unwrap_or(Value::Null));
            asked.insert("firstComment".into(), v.get("firstComment").cloned().unwrap_or(Value::Null));
            if let Some(options) = v.get("options") {
                asked.insert("options".into(), options.clone());
            }
            let found = network.call("check", vec![Value::Object(asked)]).await.map_err(Error::from)?;
            for p in found.as_array().cloned().unwrap_or_default() {
                let field_name = text(p.get("field").unwrap_or(&Value::Null));
                let path = if field_name == "options" {
                    match p.get("key") {
                        Some(Value::String(key)) => format!("versions.{account_id}.options.{key}"),
                        _ => format!("versions.{account_id}.options"),
                    }
                } else {
                    at(&field_name)
                };
                problems.push(problem_of(&account_id, path, format!("{name}: {}", text(p.get("message").unwrap_or(&Value::Null)))));
            }
        }
    }
    Ok(problems)
}

pub fn js_round(x: f64) -> f64 {
    let f = x.floor();
    if x - f >= 0.5 { f + 1.0 } else { f }
}

fn minutes(seconds: f64) -> String {
    if seconds % 60.0 == 0.0 {
        return format!("{} minute{}", js_num(seconds / 60.0), if seconds == 60.0 { "" } else { "s" });
    }
    if seconds < 60.0 { format!("{} seconds", js_num(js_round(seconds))) } else { format!("{} minutes", to_fixed(seconds / 60.0, 1)) }
}

pub async fn accounts_here(db: &Db, place: &Place, ids: &[String]) -> Result<Vec<Row>, Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut unique: Vec<String> = Vec::new();
    for id in ids {
        if !unique.contains(id) {
            unique.push(id.clone());
        }
    }
    let found = rows_of(
        &db.query(
            "SELECT * FROM social_accounts WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::array(&unique)],
        )
        .await?,
    );
    if found.len() != unique.len() {
        return Err(not_found().into());
    }
    Ok(ids.iter().filter_map(|id| found.iter().find(|r| id_of(r) == *id).cloned()).collect())
}

pub async fn live_campaign(db: &Db, place: &Place, id: &str, lock: bool, type_: Option<&str>) -> Result<Row, Error> {
    let row = load_row(db, place, &CAMPAIGN, id, lock).await?;
    match row {
        Some(row) if field(&row, "deleted_at").is_null() && type_.is_none_or(|t| field(&row, "type").as_str() == Some(t)) => Ok(row),
        _ => Err(not_found().into()),
    }
}

pub async fn targets_of(db: &Db, place: &Place, campaign_id: &str, lock: bool) -> Result<Vec<Row>, Error> {
    let sql = format!(
        "SELECT * FROM campaign_targets WHERE sub_account_id = $1 AND account_id = $2 AND campaign_id = $3 ORDER BY id {}",
        if lock { "FOR UPDATE" } else { "" }
    );
    Ok(rows_of(&db.query(&sql, &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(campaign_id)]).await?))
}

pub fn sent_to_schema() -> z::Schema {
    z::object([("count", z::number().int()), ("of", z::number().int())]).nullable().describe("How many people an email Campaign's first send reached, of how many it was for; null before it ends, and for other types.")
}

pub const CAMPAIGN_STATUSES: [&str; 12] = ["draft", "waiting-approval", "scheduled", "publishing", "published", "partly-published", "failed", "sending", "sent", "paused", "cancelled", "removed"];

pub fn campaign_status() -> Schema {
    z::enumeration(&CAMPAIGN_STATUSES)
}

pub fn approval_state() -> Schema {
    z::enumeration(&["none", "requested", "approved", "rejected"])
}

pub fn target() -> Schema {
    z::object([
        ("accountId", ID.clone()),
        ("status", z::enumeration(&["pending", "queued", "waiting-reconnect", "published", "failed", "unknown", "removed", "cancelled"])),
        ("reason", z::string().nullable()),
        ("url", z::string().nullable()),
        ("publishedAt", instant().nullable()),
    ])
}

pub fn social_post() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("type", z::literal(json!("social"))),
        ("status", campaign_status()),
        ("scheduledAt", instant().nullable()),
        ("accountIds", z::array(ID.clone())),
        (
            "editableAccountIds",
            z::array(ID.clone()).nullable().describe("Null while the whole post can change. Once it went out: the accounts it did not reach, whose version can still change before it is published again there."),
        ),
        ("text", z::string()),
        ("media", z::array(stored_media())),
        ("link", z::string().nullable()),
        ("firstComment", z::string().nullable()),
        (
            "versions",
            z::record(
                z::string(),
                z::object([
                    ("text", z::string().optional()),
                    ("media", z::array(stored_media()).optional()),
                    ("firstComment", z::string().nullable().optional()),
                    ("options", z::record(z::string(), z::union(vec![z::string(), z::number(), z::boolean(), z::null()])).optional()),
                ]),
            ),
        ),
        ("notes", z::string()),
        ("tags", z::array(z::string())),
        ("approval", approval_state()),
        ("approvalComment", z::string().nullable()),
        ("contentVersion", z::number().int()),
        ("outside", z::boolean()),
        ("seriesId", ID.clone().nullable()),
        ("targets", z::array(target())),
        ("figures", z::record(z::string(), z::number())),
        ("publishedAt", instant().nullable()),
        ("createdAt", instant()),
        ("updatedAt", instant()),
    ])
}

pub fn target_out(row: &Row) -> Value {
    json!({
        "accountId": text(field(row, "social_account_id")),
        "status": field(row, "status"),
        "reason": crate::objects::opt_str(row, "reason"),
        "url": crate::objects::opt_str(row, "url"),
        "publishedAt": iso_or_null(field(row, "published_at")),
    })
}

fn checked_enum(value: &Value, allowed: &[&str], what: &str) -> Result<Value, Error> {
    match value.as_str() {
        Some(s) if allowed.contains(&s) => Ok(value.clone()),
        _ => Err(Error::other(format!("{what} is not one of its values"))),
    }
}

pub fn is_gone(row: &Row) -> bool {
    field(row, "outside").as_bool() == Some(true) || matches!(field(row, "status").as_str(), Some("published" | "partly-published" | "publishing" | "removed" | "cancelled"))
}

pub fn fixable(row: &Row, targets: &[Row]) -> Vec<String> {
    let waits: &[&str] = match field(row, "status").as_str() {
        Some("failed") => &["failed"],
        Some("publishing" | "partly-published") => &["failed", "pending"],
        _ => &[],
    };
    let on = str_list(field(row, "account_ids"));
    let missed = targets.iter().filter(|t| waits.contains(&field(t, "status").as_str().unwrap_or_default())).map(|t| text(field(t, "social_account_id")));
    missed.filter(|id| on.contains(id)).collect()
}

pub fn post_out(row: &Row, targets: &[Row]) -> Result<Value, Error> {
    let c = content_of(row);
    Ok(json!({
        "id": id_of(row),
        "type": "social",
        "status": checked_enum(field(row, "status"), &CAMPAIGN_STATUSES, "status")?,
        "scheduledAt": iso_or_null(field(row, "scheduled_at")),
        "accountIds": match field(row, "account_ids") { Value::Null => json!([]), v => v.clone() },
        "editableAccountIds": if is_gone(row) { json!(fixable(row, targets)) } else { Value::Null },
        "text": c["text"],
        "media": c["media"],
        "link": c["link"],
        "firstComment": c["firstComment"],
        "versions": c["versions"],
        "notes": text(field(row, "notes")),
        "tags": match field(row, "tags") { Value::Null => json!([]), v => v.clone() },
        "approval": checked_enum(field(row, "approval"), &["none", "requested", "approved", "rejected"], "approval")?,
        "approvalComment": crate::objects::opt_str(row, "approval_comment"),
        "contentVersion": crate::objects::js_number_value(number(field(row, "content_version"))),
        "outside": field(row, "outside").as_bool() == Some(true),
        "seriesId": crate::objects::opt_str(row, "series_id"),
        "targets": targets.iter().map(target_out).collect::<Vec<_>>(),
        "figures": match field(row, "figures") { Value::Null => json!({}), v => v.clone() },
        "publishedAt": iso_or_null(field(row, "published_at")),
        "createdAt": iso_or_null(field(row, "created_at")).unwrap_or_else(|| madops_base::json::iso_ms(0)),
        "updatedAt": iso_or_null(field(row, "updated_at")).unwrap_or_else(|| madops_base::json::iso_ms(0)),
    }))
}

pub async fn post_answer(db: &Db, place: &Place, row: &Row) -> Result<Value, Error> {
    post_out(row, &targets_of(db, place, &id_of(row), false).await?)
}

pub async fn zone_here(ctx: &Ctx) -> Result<String, Error> {
    let got = ctx.tools().call("settings.get", json!({ "key": "general.time-zone" })).await?;
    let value = got.data().and_then(|d| d.get("value")).cloned().unwrap_or(Value::Null);
    Ok(match value {
        Value::String(s) if !s.is_empty() => s,
        _ => "UTC".into(),
    })
}
