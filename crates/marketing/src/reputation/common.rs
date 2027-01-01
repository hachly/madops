// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use madops_base::context::{BusinessEventInput, CallResult, Ctx};
use madops_base::tool::CostEstimate;
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::record::schemas::ID;
use madops_base::record::{Place, invalid, not_found};
use madops_base::secrets::secrets;
use madops_base::seams::engine::{ScheduledEventInput, schedule_event};
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};

use crate::agents::hold_outside_agents;
use crate::metrics::{request_saved, review_saved};
use crate::objects::{NeedsReconnect, ObjectKind, Remove, Row, change_row, field, id_of, insert_row, iso_or_null, js_collapse, js_number_value, js_slice, js_trim, keep_needs_reconnect, load_row, log_change, number, obj, rows_of, text, update_row, utf16_len};
use crate::outside::answer_of;
use crate::providers::{Net, networks};
use crate::reputation::forget::plan_source_forget;
use crate::reputation::settings::{Settings, settings_of, wait_ms};
use crate::reputation::spam::{normal_words, spam_reason};

pub const REPUTATION: &str = "reputation";
pub const DRAFT: &str = "ai.text.draft";
pub const REPLY_WORDS: &str = "You write a business's public reply to a review. Everyone who reads the reviews sees it, posted as the business. Unless the business asks otherwise, answer what they said, by name if one is given, in their language, in a few sentences. Leave fault, refunds and personal details out of it: those are settled in private. Write only the reply, in plain text.";
const REVIEWS_READ: usize = 60_000;

pub fn reviews_read(reviews: &[Row]) -> Vec<String> {
    let mut left = REVIEWS_READ;
    let mut lines = Vec::new();
    for r in reviews {
        let words = js_trim(&js_collapse(&z::value_string(field(r, "body"))));
        let length = utf16_len(&words);
        if length > left {
            break;
        }
        left -= length;
        lines.push(format!("- {} of 5 stars: {words}", madops_base::json::stringify(&js_number_value(number(field(r, "rating"))))));
    }
    lines
}
pub const TOKEN_PURPOSE: &str = "marketing.review-source-token";
pub const MANUAL: &str = "manual";
const ADDED_BY_HAND: &str = "Added by hand";
pub const SYNC_EVERY_MS: i64 = 15 * 60_000;
pub const SYNC_TOOL: &str = "review-sources.sync";

pub fn ai_draft_estimate() -> CostEstimate {
    CostEstimate { amount_micros: 30_000, currency: "USD".into(), description: "One AI draft through ai.text.draft, at most a few cents".into() }
}

pub static SOURCE: ObjectKind = ObjectKind::new(
    "review-source",
    "review_sources",
    &["site", "kind", "name", "external_ref", "review_url", "report_url", "status", "status_reason", "own_credentials", "share", "connected_by", "connected_at"],
    Remove::Values(r#"{"status":"disconnected","status_reason":"The connection was undone."}"#),
);

pub static REVIEW: ObjectKind = ObjectKind {
    stamped: true,
    saved: Some(review_saved),
    ..ObjectKind::new(
        "review",
        "reviews",
        &[
            "source_id", "site", "external_id", "rating", "body", "author", "left_at", "edited_at", "removed_at", "contact_id", "request_id", "reply_body", "reply_at", "reply_by", "reply_draft", "reply_refused", "report_status", "report_reason",
            "reported_at", "deleted_at", "spam", "spam_reason", "platform", "photo_media_id", "photo_url",
        ],
        Remove::Trash,
    )
};

pub static REQUEST: ObjectKind = ObjectKind {
    saved: Some(request_saved),
    ..ObjectKind::new(
        "review-request",
        "review_requests",
        &[
            "contact_id", "source_id", "channel", "status", "status_detail", "message_id", "requested_by", "sent_at", "opened_at", "clicked_at", "clicked_source_id", "review_id", "feedback_at", "link_url", "collector_id", "words",
            "purpose", "repeats", "next_repeat_at", "only_site", "order_id",
        ],
        Remove::Values(r#"{"status":"blocked","status_detail":"Undone."}"#),
    )
};

pub static FEEDBACK: ObjectKind = ObjectKind::new(
    "review-feedback",
    "review_feedback",
    &["request_id", "contact_id", "rating", "status", "message_id", "reason", "delivered_at"],
    Remove::Values(r#"{"status":"failed"}"#),
);

fn instant() -> Schema {
    z::bounded_offset_instant()
}

pub fn review_source() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("site", z::string()),
        ("siteLabel", z::string()),
        ("kind", z::enumeration(&["review-site", "business-profile"])),
        ("name", z::string()),
        ("reviewUrl", z::string()),
        ("status", z::enumeration(&["connected", "needs-reconnect", "disconnected"])),
        ("statusReason", z::string().nullable()),
        ("share", z::number().int()),
        ("ownCredentials", z::boolean()),
        ("takesReports", z::boolean()),
        ("connectedAt", instant()),
        ("syncedAt", instant().nullable()),
    ])
}

pub fn report_status() -> Schema {
    z::enumeration(&["none", "reported", "to-report-outside", "reported-outside", "removed", "kept"])
}

pub fn sentiment() -> Schema {
    z::enumeration(&["positive", "neutral", "negative"])
}

pub fn review() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("sourceId", ID.clone().nullable()),
        ("site", z::string()),
        ("siteLabel", z::string()),
        ("rating", z::number().int().min(1).max(5)),
        ("body", z::string()),
        ("author", z::string()),
        ("leftAt", instant()),
        ("addedByHand", z::boolean()),
        ("edited", z::boolean()),
        ("editedAt", instant().nullable()),
        ("removed", z::boolean()),
        ("removedAt", instant().nullable()),
        ("contactId", ID.clone().nullable()),
        ("requestId", ID.clone().nullable()),
        ("replied", z::boolean()),
        ("reply", z::object([("body", z::string()), ("at", instant()), ("by", z::string().nullable())]).nullable()),
        ("replyDraft", z::string().nullable()),
        ("replyRefused", z::string().nullable().describe("Why the site did not publish the reply now in replyDraft; empty when it gave no reason.")),
        ("report", z::object([("status", report_status()), ("reason", z::string().nullable()), ("at", instant().nullable())])),
        ("spam", z::boolean()),
        ("spamReason", z::string().nullable()),
        ("sentiment", sentiment()),
        ("platform", z::string().nullable()),
        ("photoUrl", z::string().nullable()),
    ])
}

pub fn sentiment_of(rating: f64) -> &'static str {
    if rating >= 4.0 {
        "positive"
    } else if rating == 3.0 {
        "neutral"
    } else {
        "negative"
    }
}

pub fn sentiment_sql(sentiment: &str, alias: &str) -> String {
    match sentiment {
        "positive" => format!("{alias}.rating >= 4"),
        "neutral" => format!("{alias}.rating = 3"),
        _ => format!("{alias}.rating <= 2"),
    }
}

pub fn not_spam_sql(alias: &str) -> String {
    format!("{alias}.spam = false")
}

pub struct Sites {
    pub all: Vec<Net>,
}

impl Sites {
    pub fn get(&self, name: &str) -> Option<&Net> {
        self.all.iter().find(|s| s.name() == name)
    }
}

pub async fn sites_of(ctx: &Ctx) -> Result<Sites, Error> {
    Ok(Sites { all: networks(ctx).review_sites.offered().await? })
}

pub async fn sites_in(seams: &madops_base::seams::Seams) -> Result<Sites, Error> {
    Ok(Sites { all: crate::providers::networks_in(seams).review_sites.offered().await? })
}

pub fn label_of(sites: &Sites, site: &str) -> String {
    if site == MANUAL {
        return ADDED_BY_HAND.into();
    }
    sites.get(site).map_or_else(|| site.to_owned(), Net::label)
}

pub fn review_label(sites: &Sites, row: &Row) -> String {
    let site = madops_base::z::value_string(field(row, "site"));
    match field(row, "platform").as_str().filter(|platform| site == MANUAL && !platform.is_empty()) {
        Some(platform) => format!("{platform}, added by hand"),
        None => label_of(sites, &site),
    }
}

pub fn review_from(sites: &Sites, row: &Row) -> String {
    match review_label(sites, row) {
        label if label == ADDED_BY_HAND => "added by hand".into(),
        label => format!("on {label}"),
    }
}

fn or_null(v: &Value) -> Value {
    if v.is_null() { Value::Null } else { v.clone() }
}

pub fn source_out(sites: &Sites, row: &Row) -> Value {
    let site_name = madops_base::z::value_string(field(row, "site"));
    let site = sites.get(&site_name);
    json!({
        "id": id_of(row),
        "site": site_name,
        "siteLabel": label_of(sites, &site_name),
        "kind": field(row, "kind"),
        "name": madops_base::z::value_string(field(row, "name")),
        "reviewUrl": madops_base::z::value_string(field(row, "review_url")),
        "status": field(row, "status"),
        "statusReason": or_null(field(row, "status_reason")),
        "share": js_number_value(number(field(row, "share"))),
        "ownCredentials": field(row, "own_credentials").as_bool() == Some(true),
        "takesReports": site.is_some_and(|s| !s.fact("reportReasons").is_null()),
        "connectedAt": iso_or_null(field(row, "connected_at")).unwrap_or_else(|| madops_base::json::iso_ms(0)),
        "syncedAt": iso_or_null(field(row, "synced_at")),
    })
}

pub fn review_out(sites: &Sites, row: &Row) -> Value {
    let site = madops_base::z::value_string(field(row, "site"));
    let reply_body = field(row, "reply_body");
    let reply_at = iso_or_null(field(row, "reply_at"));
    let rating = number(field(row, "rating"));
    json!({
        "id": id_of(row),
        "sourceId": or_null(field(row, "source_id")),
        "site": site,
        "siteLabel": review_label(sites, row),
        "rating": js_number_value(rating),
        "body": madops_base::z::value_string(field(row, "body")),
        "author": madops_base::z::value_string(field(row, "author")),
        "leftAt": iso_or_null(field(row, "left_at")).unwrap_or_else(|| madops_base::json::iso_ms(0)),
        "addedByHand": site == MANUAL,
        "edited": !field(row, "edited_at").is_null(),
        "editedAt": iso_or_null(field(row, "edited_at")),
        "removed": !field(row, "removed_at").is_null(),
        "removedAt": iso_or_null(field(row, "removed_at")),
        "contactId": or_null(field(row, "contact_id")),
        "requestId": or_null(field(row, "request_id")),
        "replied": !reply_body.is_null(),
        "reply": match (reply_body, &reply_at) {
            (Value::Null, _) | (_, None) => Value::Null,
            (body, Some(at)) => json!({ "body": body, "at": at, "by": or_null(field(row, "reply_by")) }),
        },
        "replyDraft": or_null(field(row, "reply_draft")),
        "replyRefused": or_null(field(row, "reply_refused")),
        "report": { "status": field(row, "report_status"), "reason": or_null(field(row, "report_reason")), "at": iso_or_null(field(row, "reported_at")) },
        "spam": field(row, "spam").as_bool() == Some(true),
        "spamReason": or_null(field(row, "spam_reason")),
        "sentiment": sentiment_of(rating),
        "platform": or_null(field(row, "platform")),
        "photoUrl": or_null(field(row, "photo_url")),
    })
}

pub async fn live_review(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Row, Error> {
    let row = load_row(db, place, &REVIEW, id, lock).await?;
    row.filter(|r| field(r, "deleted_at").is_null()).ok_or_else(|| not_found().into())
}

pub async fn source_of_review(ctx: &Ctx, db: &Db, place: &Place, sites: &Sites, review: &Row, what: &str) -> Result<Option<(Row, Net)>, Error> {
    let Some(source_id) = field(review, "source_id").as_str() else { return Ok(None) };
    let Some(source) = load_row(db, place, &SOURCE, source_id, false).await? else { return Err(not_found().into()) };
    let site_name = madops_base::z::value_string(field(&source, "site"));
    let Some(site) = sites.get(&site_name).cloned() else {
        return Err(invalid("id", format!("{site_name} cannot be reached here: no provider for it is set up.")).into());
    };
    hold_outside_agents(ctx, &site.label(), site.bool_fact("closedToOutsideAgents"), field(&source, "own_credentials").as_bool() == Some(true), Some(what))?;
    Ok(Some((source, site)))
}

pub async fn token_of(db: &Db, source: &Row) -> Result<String, Error> {
    let id = field(source, "token_secret_id").as_str();
    let token = match id {
        Some(id) if field(source, "status").as_str() == Some("connected") => secrets::get(db, id, TOKEN_PURPOSE).await?,
        _ => None,
    };
    token.ok_or_else(|| invalid("id", format!("{} is not connected now; an Admin must connect it again.", madops_base::z::value_string(field(source, "name")))).into())
}

fn attention_key(id: &str) -> String {
    format!("review-source-reconnect:review-source:{id}")
}

pub const SOURCE_ACCESS_TAKEN_BACK: &str = "review-sources.access-taken-back";

fn needs_reconnect(label: Option<String>, source: &Row, reason: &str) -> BusinessEventInput {
    let site = madops_base::z::value_string(field(source, "site"));
    let label = label.unwrap_or_else(|| site.clone());
    let id = id_of(source);
    BusinessEventInput::new(
        "reputation.source.needs-reconnect",
        obj(vec![
            ("sourceId", json!(id)),
            ("reason", json!(reason)),
            (
                "attention",
                json!({
                    "key": attention_key(&id),
                    "kind": "review-source-reconnect",
                    "title": format!("{} needs to reconnect", madops_base::z::value_string(field(source, "name"))),
                    "detail": format!("{reason} Its reviews stop updating until an Admin signs in to {label} again."),
                    "about": { "kind": SOURCE.kind, "id": id },
                    "fix": {
                        "label": "Reconnect",
                        "tool": "review-sources.connect",
                        "input": { "site": site },
                        "url": match field(source, "sub_account_id").as_str() { Some(sub) => json!(madops_base::attention::fix_page(Some(sub), "settings/review-sites")), None => Value::Null },
                    },
                    "right": { "module": REPUTATION, "action": "manage-settings" },
                }),
            ),
        ]),
    )
}

pub async fn mark_revoked(ctx: &Ctx, db: &Db, place: &Place, sites: &Sites, source: &Row, reason: &str) -> Result<Row, Error> {
    let (row, _) = change_row(ctx, db, place, &SOURCE, source, &obj(vec![("status", json!("needs-reconnect")), ("status_reason", json!(reason))]), false).await?;
    let site = sites.get(&madops_base::z::value_string(field(source, "site")));
    ctx.activity.event(needs_reconnect(site.map(Net::label), source, reason));
    plan_source_forget(db, ctx, &row, site, "revoked").await?;
    Ok(row)
}

pub fn source_revoked(ctx: &Ctx, place: &Place, sites: &Sites, source: &Row, reason: &str) {
    let site = madops_base::z::value_string(field(source, "site"));
    let label = sites.get(&site).map_or_else(|| site.clone(), Net::label);
    let event_label = sites.get(&site).map(Net::label);
    let why_reason = reason.to_owned();
    let events_reason = reason.to_owned();
    keep_needs_reconnect(
        ctx,
        place,
        &SOURCE,
        source,
        NeedsReconnect {
            reason: reason.to_owned(),
            action: SOURCE_ACCESS_TAKEN_BACK.into(),
            why: Box::new(move |after: &Row| format!("{label} took back our access to {}: {why_reason}", madops_base::z::value_string(field(after, "name")))),
            events: Box::new(move |after: &Row| vec![needs_reconnect(event_label.clone(), after, &events_reason)]),
        },
    );
}

pub fn reconnected(ctx: &Ctx, source_id: &str) {
    ctx.activity.event(BusinessEventInput::new("reputation.source.reconnected", obj(vec![("sourceId", json!(source_id)), ("attentionResolved", json!(attention_key(source_id)))])));
}

pub async fn keep_sync(db: &Db, ctx: &Ctx, source_id: &str) -> Result<(), Error> {
    let now = ctx.now();
    schedule_event(
        db,
        &ScheduledEventInput {
            data: Some(obj(vec![("sourceId", json!(source_id))])),
            now: Some(now),
            tool: Some(SYNC_TOOL.into()),
            ..ScheduledEventInput::new(format!("review-sources.sync:{source_id}"), "review-sources.sync-due", now + SYNC_EVERY_MS)
        },
    )
    .await
}

pub struct ReviewsAsk {
    pub site: Net,
    pub token: String,
    pub ref_: String,
}

pub async fn reviews_ask(db: &Db, sites: &Sites, source: &Row) -> Result<Option<ReviewsAsk>, Error> {
    let Some(site) = sites.get(&madops_base::z::value_string(field(source, "site"))).cloned() else { return Ok(None) };
    if field(source, "status").as_str() != Some("connected") {
        return Ok(None);
    }
    Ok(Some(ReviewsAsk { site, token: token_of(db, source).await?, ref_: madops_base::z::value_string(field(source, "external_ref")) }))
}

pub async fn read_reviews(ask: ReviewsAsk) -> Value {
    answer_of(ask.site.call("reviews", vec![json!(ask.token), json!(ask.ref_)])).await.value()
}

#[derive(Default)]
pub struct Synced {
    pub added: usize,
    pub edited: usize,
    pub removed: usize,
    pub revoked: bool,
}

fn valid_review(review: &Value) -> bool {
    review["id"].as_str().is_some_and(|id| !madops_base::z::js_trim(id).is_empty())
        && review["rating"].as_f64().is_some_and(|r| r.fract() == 0.0 && (1.0..=5.0).contains(&r))
        && review["leftAt"].as_str().and_then(madops_base::js::date_parse).is_some()
}

#[allow(clippy::too_many_arguments)]
pub async fn sync_source(ctx: &Ctx, db: &Db, place: &Place, sites: &Sites, source: &Row, notify_user_ids: &[String], answer: Option<&Value>, read_from: i64, plan: bool) -> Result<Synced, Error> {
    let Some(answer) = answer else { return Ok(Synced::default()) };
    if field(source, "status").as_str() != Some("connected") {
        return Ok(Synced::default());
    }
    if answer["ok"].as_bool() != Some(true) {
        if madops_base::js::truthy(&answer["revoked"]) {
            mark_revoked(ctx, db, place, sites, source, &text(&answer["reason"])).await?;
            return Ok(Synced { revoked: true, ..Synced::default() });
        }
        return Ok(Synced::default());
    }
    let params = vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(id_of(source))];
    let held = rows_of(&db.query("SELECT * FROM reviews WHERE sub_account_id = $1 AND account_id = $2 AND source_id = $3 FOR UPDATE", &params).await?);
    let settings = settings_of(db, place).await?;
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Synced::default();
    let now_iso = madops_base::json::iso_ms(ctx.now());
    for review in answer["reviews"].as_array().cloned().unwrap_or_default() {
        if !valid_review(&review) {
            continue;
        }
        let external = text(&review["id"]);
        if !seen.insert(external.clone()) {
            continue;
        }
        let reply_body = review.get("reply").filter(|r| !r.is_null()).map_or(Value::Null, |r| r.get("body").cloned().unwrap_or(Value::Null));
        let reply_at = review.get("reply").filter(|r| !r.is_null()).map_or(Value::Null, |r| r.get("at").cloned().unwrap_or(Value::Null));
        let refused = review.get("refused").filter(|r| !r.is_null());
        let mine = held.iter().rev().find(|r| madops_base::z::value_string(field(r, "external_id")) == external);
        let Some(mine) = mine else {
            let mut values = obj(vec![
                ("id", json!(madops_base::ids::new_id())),
                ("source_id", json!(id_of(source))),
                ("site", json!(madops_base::z::value_string(field(source, "site")))),
                ("external_id", json!(external)),
                ("rating", review["rating"].clone()),
                ("body", review["body"].clone()),
                ("author", review["author"].clone()),
                ("left_at", review["leftAt"].clone()),
                ("reply_body", reply_body),
                ("reply_at", reply_at),
            ]);
            if let Some(refused) = refused {
                values.extend(obj(vec![("reply_draft", refused["body"].clone()), ("reply_refused", refused["why"].clone())]));
            }
            values.extend(spam_mark(db, place, &settings, &review).await?);
            let row = insert_row(db, place, &REVIEW, &values).await?;
            let linked = link_to_request(ctx, db, place, row).await?;
            if plan {
                plan_reply(db, ctx, &linked, &settings, source).await?;
            }
            log_change(ctx, &REVIEW, None, &linked);
            received(ctx, sites, &linked, notify_user_ids);
            out.added += 1;
            continue;
        };
        let mut changes = Map::new();
        let forgotten = madops_base::z::value_string(field(mine, "body")).is_empty() && madops_base::z::value_string(field(mine, "author")).is_empty() && !field(mine, "removed_at").is_null();
        let replied_here = !field(mine, "reply_by").is_null() && field(mine, "reply_at").as_str().and_then(madops_base::js::date_parse).is_some_and(|at| at >= read_from);
        let held_reply = text(field(mine, "reply_body"));
        let trimmed = |words: &str| madops_base::z::js_trim(words).to_owned();
        let fresh = |r: &Value| if held_reply.is_empty() { field(mine, "reply_draft").is_null() && field(mine, "reply_refused").is_null() } else { !replied_here || trimmed(&text(&r["body"])) == trimmed(&held_reply) };
        if let Some(refused) = refused.filter(|r| !forgotten && fresh(r)) {
            changes = obj(vec![("reply_body", Value::Null), ("reply_at", Value::Null), ("reply_by", Value::Null), ("reply_draft", refused["body"].clone()), ("reply_refused", refused["why"].clone())]);
        } else if !replied_here && (forgotten || trimmed(&held_reply) != trimmed(&text(&reply_body))) {
            if !reply_body.is_null() {
                changes.insert("reply_draft".into(), Value::Null);
                changes.insert("reply_refused".into(), Value::Null);
            }
            changes.insert("reply_body".into(), reply_body);
            changes.insert("reply_at".into(), reply_at);
            changes.insert("reply_by".into(), Value::Null);
        }
        if forgotten {
            changes.insert("rating".into(), review["rating"].clone());
            changes.insert("body".into(), review["body"].clone());
            changes.insert("author".into(), review["author"].clone());
        } else if Some(number(field(mine, "rating"))) != review["rating"].as_f64() || madops_base::z::value_string(field(mine, "body")) != madops_base::z::value_string(&review["body"]) || !review["body"].is_string() {
            changes.insert("rating".into(), review["rating"].clone());
            changes.insert("body".into(), review["body"].clone());
            changes.insert("edited_at".into(), json!(now_iso));
        }
        if !field(mine, "removed_at").is_null() {
            changes.insert("removed_at".into(), Value::Null);
        }
        if !changes.is_empty() {
            let (_, changed) = change_row(ctx, db, place, &REVIEW, mine, &changes, false).await?;
            if changed {
                out.edited += 1;
            }
        }
    }
    for mine in &held {
        if !field(mine, "removed_at").is_null() || seen.contains(&madops_base::z::value_string(field(mine, "external_id"))) {
            continue;
        }
        let mut changes = obj(vec![("removed_at", json!(madops_base::json::iso_ms(ctx.now())))]);
        if matches!(field(mine, "report_status").as_str(), Some("reported" | "reported-outside")) {
            changes.insert("report_status".into(), json!("removed"));
        }
        change_row(ctx, db, place, &REVIEW, mine, &changes, false).await?;
        out.removed += 1;
    }
    db.query("UPDATE review_sources SET synced_at = now() WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &params).await?;
    Ok(out)
}

async fn spam_mark(db: &Db, place: &Place, settings: &Settings, review: &Value) -> Result<Map<String, Value>, Error> {
    if !settings.spam_check {
        return Ok(Map::new());
    }
    let why = spam_reason(db, place, "00000000-0000-0000-0000-000000000000", &text(&review["body"])).await?;
    Ok(match why {
        None => Map::new(),
        Some(why) => obj(vec![("spam", json!(true)), ("spam_reason", json!(why))]),
    })
}

pub const AI_RESPOND_TOOL: &str = "reviews.ai.respond";
const REPLY_WITHIN_MS: i64 = 14 * 86_400_000;

fn reply_key(review_id: &str) -> String {
    format!("reviews.ai.respond:{review_id}")
}

pub async fn plan_reply(db: &Db, ctx: &Ctx, review: &Row, settings: &Settings, source: &Row) -> Result<(), Error> {
    if settings.ai_mode == "off" || field(review, "spam").as_bool() == Some(true) || !field(review, "reply_body").is_null() || field(review, "site").as_str() == Some(MANUAL) {
        return Ok(());
    }
    let left_at = iso_or_null(field(review, "left_at")).and_then(|t| madops_base::js::date_parse(&t));
    let connected_at = iso_or_null(field(source, "connected_at")).and_then(|t| madops_base::js::date_parse(&t));
    let Some(left_at) = left_at else { return Ok(()) };
    if left_at < ctx.now() - REPLY_WITHIN_MS || connected_at.is_some_and(|c| left_at < c) {
        return Ok(());
    }
    let now = ctx.now();
    schedule_event(
        db,
        &ScheduledEventInput {
            data: Some(obj(vec![("reviewId", json!(id_of(review)))])),
            now: Some(now),
            tool: Some(AI_RESPOND_TOOL.into()),
            ..ScheduledEventInput::new(reply_key(&id_of(review)), "reviews.ai.respond-due", now + wait_ms(&settings.ai_wait))
        },
    )
    .await
}

fn fits(author: &str, contact: &Value) -> Option<bool> {
    let part = |key: &str| normal_words(contact[key].as_str().unwrap_or_default());
    let (name, first, last) = (normal_words(author), part("firstName"), part("lastName"));
    let mut words = name.split_ascii_whitespace();
    let given = words.next()?;
    if first.split_ascii_whitespace().next() != Some(given) {
        return None;
    }
    let Some(surname) = words.next_back() else { return Some(false) };
    let theirs = last.split_ascii_whitespace().next_back().unwrap_or_default();
    if surname == theirs { Some(true) } else { (madops_base::shared::js::len16(surname) == 1 && theirs.starts_with(surname)).then_some(false) }
}

async fn open_requests(db: &Db, place: &Place, review: &Row, contact: Option<&str>) -> Result<Vec<Row>, Error> {
    let Some(source) = field(review, "source_id").as_str() else { return Ok(Vec::new()) };
    let params = [Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(source), contact.map_or(Param::Null, Param::from)];
    let sql = "SELECT * FROM (SELECT DISTINCT ON (contact_id) * FROM review_requests WHERE sub_account_id = $1 AND account_id = $2 AND clicked_source_id = $3 AND review_id IS NULL
        AND clicked_at > now() - interval '30 days' AND ($4::uuid IS NULL OR contact_id = $4) ORDER BY contact_id, clicked_at DESC) q ORDER BY clicked_at DESC LIMIT 500";
    Ok(rows_of(&db.query(sql, &params).await?))
}

pub struct Asked {
    request: Row,
    pub contact: Value,
    whole_name: bool,
}

pub async fn who_may_have_left(ctx: &Ctx, db: &Db, place: &Place, review: &Row) -> Result<Vec<Asked>, Error> {
    let requests = open_requests(db, place, review, None).await?;
    if requests.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<&Value> = requests.iter().map(|r| field(r, "contact_id")).collect();
    let CallResult::Ok { data, .. } = ctx.tools().call("contacts.list", json!({ "ids": ids, "count": false })).await? else { return Ok(Vec::new()) };
    let author = text(field(review, "author"));
    Ok(requests
        .into_iter()
        .filter_map(|request| {
            let contact = data["contacts"].as_array()?.iter().find(|c| &c["id"] == field(&request, "contact_id"))?.clone();
            Some(Asked { whole_name: fits(&author, &contact)?, contact, request })
        })
        .collect())
}

async fn answered(ctx: &Ctx, db: &Db, place: &Place, review: &Row, request: &Row) -> Result<(), Error> {
    change_row(ctx, db, place, &REQUEST, request, &obj(vec![("review_id", json!(id_of(review)))]), false).await?;
    let mut event = BusinessEventInput::new("reputation.review-request.reviewed", obj(vec![("requestId", json!(id_of(request))), ("reviewId", json!(id_of(review)))]));
    event.record_kind = Some("contact".into());
    event.record_id = Some(text(field(request, "contact_id")));
    ctx.activity.event(event);
    Ok(())
}

async fn link_to_request(ctx: &Ctx, db: &Db, place: &Place, review: Row) -> Result<Row, Error> {
    let asked = who_may_have_left(ctx, db, place, &review).await?;
    let mut sure = asked.iter().filter(|a| a.whole_name);
    let (Some(one), None) = (sure.next(), sure.next()) else { return Ok(review) };
    let linked = update_row(db, place, &REVIEW, &id_of(&review), &obj(vec![("contact_id", field(&one.request, "contact_id").clone()), ("request_id", json!(id_of(&one.request)))])).await?;
    answered(ctx, db, place, &linked, &one.request).await?;
    Ok(linked)
}

pub async fn link_by_hand(ctx: &Ctx, db: &Db, place: &Place, review: &Row, contact: Option<&str>) -> Result<(Row, bool), Error> {
    if field(review, "contact_id").as_str() == contact {
        return Ok((review.clone(), false));
    }
    if let Some(earlier) = field(review, "request_id").as_str()
        && let Some(earlier) = load_row(db, place, &REQUEST, earlier, true).await?
    {
        change_row(ctx, db, place, &REQUEST, &earlier, &obj(vec![("review_id", Value::Null)]), false).await?;
    }
    let request = match contact {
        Some(_) => open_requests(db, place, review, contact).await?.into_iter().next(),
        None => None,
    };
    let linked = change_row(ctx, db, place, &REVIEW, review, &obj(vec![("contact_id", json!(contact)), ("request_id", json!(request.as_ref().map(id_of)))]), false).await?;
    if let Some(request) = &request {
        answered(ctx, db, place, review, request).await?;
    }
    Ok(linked)
}

pub fn received(ctx: &Ctx, sites: &Sites, row: &Row, notify_user_ids: &[String]) {
    let contact_id = field(row, "contact_id").as_str().map(str::to_owned);
    let site = madops_base::z::value_string(field(row, "site"));
    let from = review_from(sites, row);
    let rating = number(field(row, "rating"));
    let mut data = obj(vec![
        ("reviewId", json!(id_of(row))),
        ("rating", js_number_value(rating)),
        ("site", json!(site)),
        ("sourceId", or_null(field(row, "source_id"))),
        ("contactId", json!(contact_id)),
    ]);
    if !notify_user_ids.is_empty() {
        data.insert(
            "notify".into(),
            json!({
                "userIds": notify_user_ids,
                "module": "reputation",
                "kind": "record.changed",
                "title": format!("New {}-star review {from}", madops_base::json::js_number(rating)),
                "body": js_slice(&madops_base::z::value_string(field(row, "body")), 0, Some(200)),
                "recordId": id_of(row),
                "recordKind": "review",
            }),
        );
    }
    let mut event = BusinessEventInput::new("reputation.review.received", data);
    if let Some(contact_id) = contact_id {
        event.record_kind = Some("contact".into());
        event.record_id = Some(contact_id);
    }
    ctx.activity.event(event);
}

pub const MOVING: &str = "SELECT count(*) AS n FROM reviews WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND deleted_at IS NULL";

pub async fn follow_review_merge(ctx: &Ctx, place: &Place, merged_id: &str, kept_id: &str) -> Result<(), Error> {
    let db = madops_base::record::db_of(ctx)?;
    for kind in [&REVIEW, &REQUEST, &FEEDBACK] {
        let sql = format!("SELECT * FROM {} WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 ORDER BY id FOR UPDATE", kind.table);
        let found = rows_of(&db.query(&sql, &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(merged_id)]).await?);
        for row in &found {
            let after = update_row(db, place, kind, &id_of(row), &obj(vec![("contact_id", json!(kept_id))])).await?;
            log_change(ctx, kind, Some(row), &after);
        }
    }
    Ok(())
}
