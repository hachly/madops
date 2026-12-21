// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::{Arc, LazyLock};

use madops_base::context::{BusinessEventInput, Ctx, OutsideAgain, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, NeedsPerson};
use madops_base::record::access::require_right;
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, Place, db_of, invalid, not_found, place_of, record_tool};
use madops_base::seams::engine::{DueEvent, ScheduledEventInput, cancel_events, due_event, scheduled_by, schedule_event, take_due};
use madops_base::shared::wall_clock;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, UndoRule, handler};
use madops_base::z;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::marketing::common::{CAMPAIGN, SCHEDULE_TOOL, SocialNets, instant, networks_of, posts_actions, zone_here};
use crate::marketing::post_values::{checked_as_sent, filled_problems, with_value_names};
use crate::marketing::posts::queue_post;
use crate::objects::{ObjectKind, Remove, Row, Sends, change_row, field, id_of, insert_row, iso_or_null, js_replace_all, js_slice, load_row, log_change, obj, principal_of, rows_of, same_stored, str_list, text};
use crate::outside::{again, outside};
use crate::providers::{is_ok, networks, reason_of};

fn feed_going(row: &Row) -> bool {
    field(row, "deleted_at").is_null() && field(row, "active").as_bool() == Some(true) && field(row, "mode").as_str() == Some("schedule")
}

fn feed_ask(row: &Row) -> (SensitiveKind, String) {
    (
        SensitiveKind::BulkSend,
        format!(
            "Changing the feed {}, which schedules its new items as posts on its own, changes what goes out, where or when; it needs a person's approval, as scheduling a post does.",
            text(field(row, "url"))
        ),
    )
}

pub static FEED: ObjectKind = ObjectKind {
    stamped: true,
    json_arrays: &["slots"],
    sends: Some(Sends { going: feed_going, carries: &["url", "account_ids", "mode", "format", "slots", "time_zone"], ask: feed_ask }),
    ..ObjectKind::new("social-feed", "social_feeds", &["url", "title", "account_ids", "mode", "format", "slots", "time_zone", "active", "scheduled_by", "deleted_at"], Remove::Trash)
};

pub const FEED_TOOL: &str = "social.feeds.check";
const EVERY_MS: i64 = 60 * 60_000;
const FAILING_MS: i64 = 24 * 60 * 60_000;
const DEFAULT_FORMAT: &str = "{{title}} {{link}}";

fn ask_person_to_schedule(ctx: &Ctx) -> Result<(), Error> {
    if !ctx.approved && ctx.not_by_a_person() {
        return Err(Error::NeedsPerson(NeedsPerson {
            kind: SensitiveKind::BulkSend,
            message: "A feed that schedules its items as posts on its own needs a person's approval.".into(),
            count: None,
            cost: None,
            later: false,
        }));
    }
    Ok(())
}

fn feed_key(id: &str) -> String {
    format!("{FEED_TOOL}:{id}")
}

fn attention_key(id: &str) -> String {
    format!("social-feed-failing:social-feed:{id}")
}

fn place_params(place: &Place) -> Vec<Param> {
    vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())]
}

fn feed_out(row: &Row) -> Value {
    let or_empty = |v: &Value| if v.is_null() { json!([]) } else { v.clone() };
    json!({
        "id": id_of(row),
        "url": text(field(row, "url")),
        "title": text(field(row, "title")),
        "accountIds": or_empty(field(row, "account_ids")),
        "mode": if field(row, "mode").as_str() == Some("schedule") { "schedule" } else { "draft" },
        "format": text(field(row, "format")),
        "slots": or_empty(field(row, "slots")),
        "timeZone": text(field(row, "time_zone")),
        "active": field(row, "active").as_bool() == Some(true),
        "checkedAt": iso_or_null(field(row, "checked_at")),
        "failingSince": iso_or_null(field(row, "failing_since")),
        "lastError": field(row, "last_error").clone(),
    })
}

fn next_slot(slots: &[Value], zone: &str, after: i64) -> Option<i64> {
    let tz = if wall_clock::is_time_zone(zone) { zone } else { "UTC" };
    let today = wall_clock::date_of(after, tz);
    let mut best: Option<i64> = None;
    for d in 0..=7 {
        let date = wall_clock::add_days(today.as_str(), d);
        for slot in slots {
            if wall_clock::weekday_of(date.as_str()) != slot.get("weekday").and_then(Value::as_i64) {
                continue;
            }
            let at = wall_clock::instant_at(date.as_str(), &text(slot.get("time").unwrap_or(&Value::Null)), tz);
            if at > after && best.is_none_or(|b| at < b) {
                best = Some(at);
            }
        }
    }
    best
}

static TITLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{\{\s*title\s*\}\}").expect("a fixed pattern"));
static LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{\{\s*link\s*\}\}").expect("a fixed pattern"));
static SUMMARY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{\{\s*summary\s*\}\}").expect("a fixed pattern"));
static LINE_END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[ \t]+\n").expect("a fixed pattern"));

fn words_of(format: &str, item: &Value) -> String {
    let words = js_replace_all(&TITLE, format, &text(&item["title"]));
    let words = js_replace_all(&LINK, &words, item["link"].as_str().unwrap_or_default());
    let words = js_replace_all(&SUMMARY, &words, &text(&item["summary"]));
    let words = LINE_END.replace_all(&words, "\n");
    madops_base::z::js_trim(&words).to_owned()
}

fn reads_hourly(row: Option<&Row>) -> bool {
    row.is_some_and(|r| field(r, "active").as_bool() == Some(true) && field(r, "deleted_at").is_null())
}

async fn keep_reading(db: &Db, row: &Row, now_ms: i64, at: Option<i64>) -> Result<(), Error> {
    if reads_hourly(Some(row)) {
        schedule_event(
            db,
            &ScheduledEventInput {
                data: Some(obj(vec![("feedId", json!(id_of(row)))])),
                now: Some(now_ms),
                tool: Some(FEED_TOOL.into()),
                ..ScheduledEventInput::new(feed_key(&id_of(row)), "social.feeds.check-due", at.unwrap_or(now_ms + EVERY_MS))
            },
        )
        .await
    } else {
        cancel_events(db, &feed_key(&id_of(row))).await.map(|_| ())
    }
}

pub async fn plan_feed(db: &Db, before: Option<&Row>, row: &Row, now_ms: i64) -> Result<(), Error> {
    if reads_hourly(before) != reads_hourly(Some(row)) {
        keep_reading(db, row, now_ms, None).await?;
    }
    Ok(())
}

async fn seen_keys(db: &Db, place: &Place, feed_id: &str) -> Result<HashSet<String>, Error> {
    let mut params = place_params(place);
    params.push(Param::from(feed_id));
    let found = rows_of(&db.query("SELECT item_key FROM social_feed_items WHERE sub_account_id = $1 AND account_id = $2 AND feed_id = $3", &params).await?);
    Ok(found.iter().map(|r| text(field(r, "item_key"))).collect())
}

async fn mark_seen(db: &Db, place: &Place, feed_id: &str, key: &str, campaign_id: Option<&str>) -> Result<(), Error> {
    let mut params = place_params(place);
    params.push(Param::from(feed_id));
    params.push(Param::from(js_slice(key, 0, Some(2_000))));
    params.push(campaign_id.map_or(Param::Null, Param::from));
    db.query("INSERT INTO social_feed_items (sub_account_id, account_id, feed_id, item_key, campaign_id) VALUES ($1, $2, $3, $4, $5) ON CONFLICT DO NOTHING", &params).await?;
    Ok(())
}

async fn accounts_here(db: &Db, place: &Place, ids: &[String]) -> Result<Vec<Row>, Error> {
    let mut unique: Vec<String> = Vec::new();
    for id in ids {
        if !unique.contains(id) {
            unique.push(id.clone());
        }
    }
    let mut params = place_params(place);
    params.push(Param::array(&unique));
    let found = rows_of(&db.query("SELECT * FROM social_accounts WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND status <> 'disconnected'", &params).await?);
    if found.len() != unique.len() {
        return Err(not_found().into());
    }
    Ok(found)
}

fn unique_ids(ids: &[String]) -> Vec<String> {
    let mut unique: Vec<String> = Vec::new();
    for id in ids {
        if !unique.contains(id) {
            unique.push(id.clone());
        }
    }
    unique
}

fn scheduled_by_value(ctx: &Ctx) -> Value {
    serde_json::to_value(scheduled_by(&ctx.tenant, SCHEDULE_TOOL)).unwrap_or(Value::Null)
}

async fn feeds_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let input_ids = str_list(&input["accountIds"]);
    accounts_here(db_of(&ctx)?, &place, &input_ids).await?;
    let mode = input.get("mode").and_then(Value::as_str).unwrap_or("draft").to_owned();
    if mode == "schedule" {
        ask_person_to_schedule(&ctx)?;
    }
    let slots = input.get("slots").cloned().unwrap_or_else(|| json!([]));
    if mode == "schedule" && slots.as_array().is_none_or(Vec::is_empty) {
        return Err(invalid("slots", "Choose at least one weekly slot to schedule the posts at, or make them drafts.").into());
    }
    let url = madops_base::front::start::whatwg_url(&text(&input["url"])).map_or_else(|| text(&input["url"]), |u| u.href);
    let mut account_ids = unique_ids(&input_ids);
    account_ids.sort();
    let format = input.get("format").and_then(Value::as_str).unwrap_or(DEFAULT_FORMAT).to_owned();
    let mut params = place_params(&place);
    params.push(Param::from(url.as_str()));
    let linked = rows_of(&db_of(&ctx)?.query("SELECT * FROM social_feeds WHERE sub_account_id = $1 AND account_id = $2 AND url = $3 AND deleted_at IS NULL", &params).await?);
    let same = linked.into_iter().find(|f| {
        let mut ids = str_list(field(f, "account_ids"));
        ids.sort();
        same_stored(&json!(ids), &json!(account_ids)) && field(f, "mode").as_str() == Some(mode.as_str()) && field(f, "format").as_str() == Some(format.as_str()) && same_stored(field(f, "slots"), &slots)
    });
    if let Some(same) = same {
        return Ok(kept(&ctx, feed_out(&same)));
    }
    let feeds = networks(&ctx).feeds.clone();
    let read_url = url.clone();
    let feed = outside(&ctx, again(OutsideAgain::Reads), move || async move {
        let got = feeds.read(&read_url).await?;
        if !is_ok(&got) {
            return Err(invalid("url", reason_of(&got)).into());
        }
        Ok(got)
    })
    .await?;
    let db = db_of(&ctx)?;
    let mut values = obj(vec![
        ("id", json!(madops_base::ids::new_id())),
        ("url", json!(url)),
        ("account_ids", json!(account_ids)),
        ("mode", json!(mode)),
        ("format", json!(format)),
        ("slots", slots),
        ("time_zone", json!(zone_here(&ctx).await?)),
        ("checked_at", json!(madops_base::json::iso_ms(ctx.now()))),
    ]);
    if mode == "schedule" {
        values.insert("scheduled_by".into(), scheduled_by_value(&ctx));
    }
    values.insert("created_by".into(), json!(principal_of(&ctx)));
    let row = insert_row(db, &place, &FEED, &values).await?;
    log_change(&ctx, &FEED, None, &row);
    for item in feed.get("items").and_then(Value::as_array).cloned().unwrap_or_default() {
        mark_seen(db, &place, &id_of(&row), &text(&item["key"]), None).await?;
    }
    keep_reading(db, &row, ctx.now(), None).await?;
    Ok(feed_out(&row))
}

async fn feeds_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some(before) = load_row(db, &place, &FEED, &text(&input["id"]), true).await?.filter(|b| field(b, "deleted_at").is_null()) else { return Err(not_found().into()) };
    let mut values = Map::new();
    if let Some(ids) = input.get("accountIds") {
        let ids = str_list(ids);
        accounts_here(db, &place, &ids).await?;
        values.insert("account_ids".into(), json!(unique_ids(&ids)));
    }
    if let Some(mode) = input.get("mode") {
        values.insert("mode".into(), mode.clone());
    }
    if let Some(format) = input.get("format") {
        values.insert("format".into(), format.clone());
    }
    if let Some(slots) = input.get("slots") {
        values.insert("slots".into(), slots.clone());
        values.insert("time_zone".into(), json!(zone_here(&ctx).await?));
    }
    if let Some(active) = input.get("active") {
        values.insert("active".into(), active.clone());
    }
    let mode = input.get("mode").unwrap_or(field(&before, "mode")).clone();
    let scheduling = mode.as_str() == Some("schedule");
    if scheduling && input.get("mode").and_then(Value::as_str) == Some("schedule") {
        ask_person_to_schedule(&ctx)?;
    }
    let slots = match input.get("slots") {
        Some(s) => s.clone(),
        None => if field(&before, "slots").is_null() { json!([]) } else { field(&before, "slots").clone() },
    };
    if scheduling && slots.as_array().is_none_or(Vec::is_empty) {
        return Err(invalid("slots", "Choose at least one weekly slot to schedule the posts at, or make them drafts.").into());
    }
    if scheduling && !values.is_empty() {
        require_right(&ctx, &place_of(&ctx.tenant)?, "marketing", RoleAction::Publish, "a feed that schedules its posts").await?;
        values.insert("scheduled_by".into(), scheduled_by_value(&ctx));
    }
    let (row, changed) = change_row(&ctx, db, &place, &FEED, &before, &values, false).await?;
    if !changed {
        return Ok(kept(&ctx, feed_out(&row)));
    }
    plan_feed(db, Some(&before), &row, ctx.now()).await?;
    Ok(feed_out(&row))
}

async fn feeds_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some(before) = load_row(db, &place, &FEED, &text(&input["id"]), true).await? else { return Err(not_found().into()) };
    if !field(&before, "deleted_at").is_null() {
        return Ok(kept(&ctx, feed_out(&before)));
    }
    let (row, _) = change_row(&ctx, db, &place, &FEED, &before, &obj(vec![("deleted_at", json!(madops_base::json::iso_ms(ctx.now())))]), false).await?;
    keep_reading(db, &row, ctx.now(), None).await?;
    ctx.activity.event(BusinessEventInput::new("marketing.social-feed.removed", obj(vec![("feedId", json!(id_of(&row))), ("attentionResolved", json!(attention_key(&id_of(&row))))])));
    Ok(feed_out(&row))
}

async fn feeds_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = load_row(db_of(&ctx)?, &place_of(&ctx.tenant)?, &FEED, &text(&input["id"]), false).await?;
    match row {
        Some(row) if field(&row, "deleted_at").is_null() => Ok(feed_out(&row)),
        _ => Err(not_found().into()),
    }
}

async fn feeds_list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let found = rows_of(&db_of(&ctx)?.query("SELECT * FROM social_feeds WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL ORDER BY created_at, id", &place_params(&place)).await?);
    Ok(json!({ "feeds": found.iter().map(feed_out).collect::<Vec<_>>() }))
}

fn ms_of(value: &Value) -> Option<i64> {
    value.as_str().and_then(madops_base::js::date_parse)
}

async fn post_item(ctx: &Ctx, db: &Db, place: &Place, nets: &SocialNets, feed: &mut Row, item: &Value, now_ms: i64) -> Result<Option<String>, Error> {
    let mut params = place_params(place);
    params.push(Param::array(&str_list(field(feed, "account_ids"))));
    let accounts = rows_of(&db.query("SELECT * FROM social_accounts WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND status <> 'disconnected'", &params).await?);
    if accounts.is_empty() {
        return Ok(None);
    }
    let base = json!({ "text": words_of(&text(field(feed, "format")), item), "media": [], "link": item["link"].clone(), "firstComment": null, "versions": {} });
    let with_image = match item.get("image") {
        Some(Value::String(image)) => {
            let mut c = base.clone();
            c["media"] = json!([{ "fileId": null, "url": image, "kind": "image", "seconds": null, "bytes": null, "name": "" }]);
            c
        }
        _ => base.clone(),
    };
    let chosen = if filled_problems(ctx, &with_image, &accounts, nets).await?.is_empty() { with_image } else { base };
    let (problems, value_names) = checked_as_sent(ctx, &chosen, &accounts, nets).await?;
    let content = with_value_names(&chosen, &value_names);
    let mut status = "draft";
    let mut at: Option<String> = None;
    if field(feed, "mode").as_str() == Some("schedule") && problems.is_empty() {
        let last = ms_of(field(feed, "last_slot_at")).unwrap_or(0);
        let slots = field(feed, "slots").as_array().cloned().unwrap_or_default();
        if let Some(slot) = next_slot(&slots, &text(field(feed, "time_zone")), now_ms.max(last)) {
            status = "scheduled";
            at = Some(madops_base::json::iso_ms(slot));
            feed.insert("last_slot_at".into(), json!(madops_base::json::iso_ms(slot)));
        }
    }
    let title = text(field(feed, "title"));
    let mut values = obj(vec![
        ("id", json!(madops_base::ids::new_id())),
        ("type", json!("social")),
        ("status", json!(status)),
        ("scheduled_at", json!(at)),
        ("content", content),
        ("account_ids", json!(accounts.iter().map(id_of).collect::<Vec<_>>())),
        ("notes", json!(format!("From the feed {}.", if title.is_empty() { text(field(feed, "url")) } else { title }))),
    ]);
    if status == "scheduled" {
        values.insert("scheduled_by".into(), field(feed, "scheduled_by").clone());
    }
    values.insert("created_by".into(), json!(text(field(feed, "created_by"))));
    let post = insert_row(db, place, &CAMPAIGN, &values).await?;
    log_change(ctx, &CAMPAIGN, None, &post);
    if status == "scheduled" {
        queue_post(db, place, &post, now_ms, None).await?;
    }
    Ok(Some(id_of(&post)))
}

async fn feeds_check(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let event: DueEvent = serde_json::from_value(input).map_err(|e| Error::other(e.to_string()))?;
    let place = place_of(&ctx.tenant)?;
    let nets = networks_of(&ctx);
    let none = json!({ "feedId": null, "posted": 0, "failing": false });
    if !take_due(db_of(&ctx)?, &event.event_id).await? {
        return Ok(kept(&ctx, none));
    }
    let id = match event.data.get("feedId") {
        Some(v @ Value::String(s)) if ID.parse(v).is_ok() => s.clone(),
        _ => return Ok(kept(&ctx, none)),
    };
    let first = load_row(db_of(&ctx)?, &place, &FEED, &id, false).await?;
    let Some(first) = first.filter(|f| field(f, "deleted_at").is_null() && field(f, "active").as_bool() == Some(true)) else {
        return Ok(kept(&ctx, json!({ "feedId": id, "posted": 0, "failing": false })));
    };
    let now_ms = ctx.now();
    let url = text(field(&first, "url"));
    let feeds = networks(&ctx).feeds.clone();
    let got = outside(&ctx, again(OutsideAgain::Reads), move || async move {
        Ok(match feeds.read(&url).await {
            Ok(v) => v,
            Err(e) => json!({ "ok": false, "reason": e.to_string() }),
        })
    })
    .await?;
    let db = db_of(&ctx)?;
    let feed = load_row(db, &place, &FEED, &id, true).await?;
    let Some(mut feed) = feed.filter(|f| field(f, "deleted_at").is_null() && field(f, "active").as_bool() == Some(true)) else {
        return Ok(kept(&ctx, json!({ "feedId": id, "posted": 0, "failing": false })));
    };
    keep_reading(db, &feed, now_ms, None).await?;
    let feed_id = id_of(&feed);
    if !is_ok(&got) {
        let reason = reason_of(&got);
        let since = ms_of(field(&feed, "failing_since")).unwrap_or(now_ms);
        let mut params = place_params(&place);
        params.extend([Param::from(feed_id.as_str()), Param::from(madops_base::json::iso_ms(since)), Param::from(reason.as_str()), Param::from(madops_base::json::iso_ms(now_ms))]);
        db.query("UPDATE social_feeds SET failing_since = $4, last_error = $5, checked_at = $6, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &params).await?;
        let failing = now_ms - since >= FAILING_MS;
        let mut data = obj(vec![("feedId", json!(feed_id)), ("reason", json!(reason))]);
        if failing {
            let named = Some(text(field(&feed, "title"))).filter(|t| !t.is_empty()).unwrap_or_else(|| text(field(&feed, "url")));
            data.insert(
                "attention".into(),
                json!({
                    "key": attention_key(&feed_id),
                    "kind": "social-feed-failing",
                    "title": format!("The feed {named} has not loaded for a day"),
                    "detail": format!("{reason} Fix its address, or remove it."),
                    "about": { "kind": FEED.kind, "id": feed_id },
                    "fix": { "label": "Remove the feed", "tool": "social.feeds.delete", "input": { "id": feed_id }, "url": null },
                    "right": { "module": "marketing", "action": "delete" },
                }),
            );
        }
        ctx.activity.event(BusinessEventInput::new("marketing.social-feed.failed", data));
        return Ok(json!({ "feedId": feed_id, "posted": 0, "failing": failing }));
    }
    let mut seen = seen_keys(db, &place, &feed_id).await?;
    let mut posted = 0;
    let mut items = got.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
    items.reverse();
    for item in &items {
        let key = text(&item["key"]);
        let short = js_slice(&key, 0, Some(2_000));
        if seen.contains(&short) {
            continue;
        }
        let Some(post_id) = post_item(&ctx, db, &place, &nets, &mut feed, item, now_ms).await? else { break };
        mark_seen(db, &place, &feed_id, &key, Some(&post_id)).await?;
        seen.insert(short);
        posted += 1;
    }
    let was_failing = !field(&feed, "failing_since").is_null();
    let mut params = place_params(&place);
    params.extend([Param::from(feed_id.as_str()), Param::from(madops_base::json::iso_ms(now_ms))]);
    let out = json!({ "feedId": feed_id, "posted": posted, "failing": false });
    if posted == 0 && !was_failing {
        db.query("UPDATE social_feeds SET checked_at = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &params).await?;
        return Ok(kept(&ctx, out));
    }
    params.push(iso_or_null(field(&feed, "last_slot_at")).map_or(Param::Null, Param::from));
    db.query("UPDATE social_feeds SET failing_since = NULL, last_error = NULL, checked_at = $4, last_slot_at = $5, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &params).await?;
    let mut data = obj(vec![("feedId", json!(feed_id)), ("posted", json!(posted))]);
    if was_failing {
        data.insert("attentionResolved".into(), json!(attention_key(&feed_id)));
    }
    ctx.activity.event(BusinessEventInput::new("marketing.social-feed.read", data));
    Ok(out)
}

pub fn feed_tools() -> Vec<Tool> {
    vec![
        // social.feeds.create
        record_tool(Tool {
            name: "social.feeds.create",
            title: "Link an RSS feed to social accounts",
            description: "Links an RSS or Atom feed (its https address) to chosen social accounts: each new item becomes a post with its title, link and image, as a draft or scheduled at the next free weekly slot. The feed is read at once: an address that answers a web page, or points at a private or internal address, is refused. Items it already holds are not posted; it is read every hour.",
            input: z::object([("url", z::url().max(2000)), ("accountIds", z::array(ID.clone()).min(1).max(50)), ("mode", z::enumeration(&["draft", "schedule"]).optional().describe("draft: each new item becomes a draft; schedule: it is scheduled at the next free slot.")), ("format", z::string().max(2000).optional().describe("What each post says: {{title}}, {{link}} and {{summary}} take the item's. By default \"{{title}} {{link}}\".")), ("slots", z::array(z::object([("weekday", z::number().int().gte(0).lte(6).describe("0 is Sunday, 6 Saturday.")), ("time", z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM.")))])).max(50).optional().describe("Weekly slots in the Sub-account's time zone, for schedule."))]),
            output: z::object([("id", ID.clone()), ("url", z::string()), ("title", z::string()), ("accountIds", z::array(ID.clone())), ("mode", z::enumeration(&["draft", "schedule"])), ("format", z::string()), ("slots", z::array(z::object([("weekday", z::number().int().gte(0).lte(6).describe("0 is Sunday, 6 Saturday.")), ("time", z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM.")))]))), ("timeZone", z::string()), ("active", z::boolean()), ("checkedAt", instant().nullable()), ("failingSince", instant().nullable()), ("lastError", z::string().nullable())]),
            tables: vec!["social_feeds", "social_feed_items"],
            action_class: ActionClass::Reversible,
            sensitive: Some(Sensitivity { agents_only: true, agents_at_run_time: true, ..Sensitivity::always(SensitiveKind::BulkSend) }),
            permission: Permission { module: "marketing", action: RoleAction::Create },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own feeds for its own accounts.") },
            examples: vec![json!({ "url": "https://blog.example.com/feed.xml", "accountIds": [EXAMPLE_ID] })],
            includes: vec!["settings.get"],
            performs: Some(Arc::new(|input: &Value| posts_actions(false, input.get("mode").and_then(Value::as_str) == Some("schedule")))),
            handler: handler(feeds_create),
            ..Tool::default()
        }),
        // social.feeds.update
        record_tool(Tool {
            name: "social.feeds.update",
            title: "Change a linked RSS feed",
            description: "Changes a linked feed: its accounts, drafts or scheduling, the words of its posts, its slots, or pauses it (active false) and starts it again. An internal agent's change to a feed that schedules its posts waits for a person, as scheduling a post does.",
            input: z::object([("id", ID.clone()), ("accountIds", z::array(ID.clone()).min(1).max(50).optional()), ("mode", z::enumeration(&["draft", "schedule"]).optional().describe("draft: each new item becomes a draft; schedule: it is scheduled at the next free slot.")), ("format", z::string().max(2000).optional().describe("What each post says: {{title}}, {{link}} and {{summary}} take the item's. By default \"{{title}} {{link}}\".")), ("slots", z::array(z::object([("weekday", z::number().int().gte(0).lte(6).describe("0 is Sunday, 6 Saturday.")), ("time", z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM.")))])).max(50).optional().describe("Weekly slots in the Sub-account's time zone, for schedule.")), ("active", z::boolean().optional())]),
            output: z::object([("id", ID.clone()), ("url", z::string()), ("title", z::string()), ("accountIds", z::array(ID.clone())), ("mode", z::enumeration(&["draft", "schedule"])), ("format", z::string()), ("slots", z::array(z::object([("weekday", z::number().int().gte(0).lte(6).describe("0 is Sunday, 6 Saturday.")), ("time", z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM.")))]))), ("timeZone", z::string()), ("active", z::boolean()), ("checkedAt", instant().nullable()), ("failingSince", instant().nullable()), ("lastError", z::string().nullable())]),
            tables: vec!["social_feeds"],
            action_class: ActionClass::Reversible,
            sensitive: Some(Sensitivity { agents_only: true, agents_at_run_time: true, ..Sensitivity::always(SensitiveKind::BulkSend) }),
            permission: Permission { module: "marketing", action: RoleAction::Edit },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own feeds for its own accounts.") },
            examples: vec![json!({ "id": EXAMPLE_ID, "active": false }), json!({ "id": EXAMPLE_ID, "format": "{{title}}: {{summary}} {{link}}" })],
            includes: vec!["settings.get"],
            performs: Some(Arc::new(|input: &Value| posts_actions(false, input.get("mode").and_then(Value::as_str) == Some("schedule")))),
            handler: handler(feeds_update),
            ..Tool::default()
        }),
        // social.feeds.delete
        record_tool(Tool {
            name: "social.feeds.delete",
            title: "Remove a linked RSS feed",
            description: "Puts a linked feed in the trash: it is read no more; posts it made stay. Undo brings it back.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("id", ID.clone()), ("url", z::string()), ("title", z::string()), ("accountIds", z::array(ID.clone())), ("mode", z::enumeration(&["draft", "schedule"])), ("format", z::string()), ("slots", z::array(z::object([("weekday", z::number().int().gte(0).lte(6).describe("0 is Sunday, 6 Saturday.")), ("time", z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM.")))]))), ("timeZone", z::string()), ("active", z::boolean()), ("checkedAt", instant().nullable()), ("failingSince", instant().nullable()), ("lastError", z::string().nullable())]),
            tables: vec!["social_feeds"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "marketing", action: RoleAction::Delete },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own feeds for its own accounts.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(feeds_delete),
            ..Tool::default()
        }),
        // social.feeds.get
        record_tool(Tool {
            name: "social.feeds.get",
            title: "Read a linked RSS feed",
            description: "One linked feed: its address, accounts, how its posts are made, and when it was last read or since when it fails.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("id", ID.clone()), ("url", z::string()), ("title", z::string()), ("accountIds", z::array(ID.clone())), ("mode", z::enumeration(&["draft", "schedule"])), ("format", z::string()), ("slots", z::array(z::object([("weekday", z::number().int().gte(0).lte(6).describe("0 is Sunday, 6 Saturday.")), ("time", z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM.")))]))), ("timeZone", z::string()), ("active", z::boolean()), ("checkedAt", instant().nullable()), ("failingSince", instant().nullable()), ("lastError", z::string().nullable())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own feeds for its own accounts.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(feeds_get),
            ..Tool::default()
        }),
        // social.feeds.list
        record_tool(Tool {
            name: "social.feeds.list",
            title: "List linked RSS feeds",
            description: "The Sub-account's linked feeds, each with when it was last read or since when it fails.",
            input: z::object([]),
            output: z::object([("feeds", z::array(z::object([("id", ID.clone()), ("url", z::string()), ("title", z::string()), ("accountIds", z::array(ID.clone())), ("mode", z::enumeration(&["draft", "schedule"])), ("format", z::string()), ("slots", z::array(z::object([("weekday", z::number().int().gte(0).lte(6).describe("0 is Sunday, 6 Saturday.")), ("time", z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM.")))]))), ("timeZone", z::string()), ("active", z::boolean()), ("checkedAt", instant().nullable()), ("failingSince", instant().nullable()), ("lastError", z::string().nullable())])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own feeds for its own accounts.") },
            examples: vec![json!({  })],
            handler: handler(feeds_list),
            ..Tool::default()
        }),
        // social.feeds.check
        record_tool(Tool {
            name: "social.feeds.check",
            title: "Read a linked RSS feed again",
            description: "For the platform's timers only: every hour a linked feed is read; each new item becomes a post, and a feed failing to load for a day goes to Needs attention.",
            input: due_event(),
            output: z::object([("feedId", ID.clone().nullable()), ("posted", z::number().int()), ("failing", z::boolean())]),
            tables: vec!["social_feeds", "social_feed_items", "campaigns", "campaign_targets"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("What the feed held stands; delete a post it made if it should not go."),
            principals: vec![PrincipalKind::System],
            permission: Permission { module: "marketing", action: RoleAction::Create },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own feeds for its own accounts.") },
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": "social.feeds.check-due", "recordKind": null, "recordId": null, "data": { "feedId": EXAMPLE_ID }, "activityId": null, "occurredAt": "2027-01-18T10:00:00.000Z" })],
            platform_calls: vec!["custom-values.list", "phone-numbers.list"],
            handler: handler(feeds_check),
            ..Tool::default()
        }),
    ]
}
