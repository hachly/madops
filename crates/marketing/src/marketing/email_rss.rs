// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use madops_base::attention::fix_page;
use madops_base::context::{BusinessEventInput, Ctx, OutsideAgain, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, NeedsPerson};
use madops_base::record::asked::unseen_ids;
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, Place, db_of, invalid, not_found, place_of, record_tool};
use madops_base::seams::engine::{DueEvent, ScheduledEventInput, cancel_events, due_event, scheduled_by, schedule_event, take_due};
use madops_base::shared::html::escape_html;
use madops_base::shared::url::safe_web_url;
use madops_base::shared::wall_clock;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, PerformedAction, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::marketing::common::{MARKETING, instant, kept_sender, zone_here};
use crate::marketing::email_campaigns::{TEMPLATE_READ, audience_of, chosen_in, kept_audience, read, recipients_of, sender_ok, shown_audience};
use crate::marketing::email_sends::{BULK_START, check_buttons};
use crate::objects::{ObjectKind, ObjectUndo, Remove, Row, Sends, UndoHooks, change_row, field, id_of, insert_row, iso_or_null, js_slice, load_row, log_change, obj, principal_of, rows_of, same_stored, text, undo_target_with};
use crate::outside::{again, answer_of, outside};
use crate::providers::{Thrown, is_ok, networks, reason_of};
use madops_base::record::place_params;

fn rss_going(row: &Row) -> bool {
    field(row, "deleted_at").is_null() && field(row, "status").as_str() == Some("active")
}

fn rss_ask(row: &Row) -> (SensitiveKind, String) {
    (
        SensitiveKind::BulkSend,
        format!(
            "Changing the RSS email Campaign \"{}\", which sends its feed's new items to its audience on its own, changes what it sends, to whom or when; it needs a person's approval.",
            text(field(row, "name"))
        ),
    )
}

pub static RSS: ObjectKind = ObjectKind {
    stamped: true,
    sends: Some(Sends {
        going: rss_going,
        carries: &["feed_url", "template_id", "subject", "from_address", "from_name", "audience", "purpose", "mode", "every", "weekday", "at_time", "time_zone"],
        ask: rss_ask,
    }),
    ..ObjectKind::new(
        "email-rss-campaign",
        "email_rss_campaigns",
        &[
            "name", "feed_url", "feed_title", "template_id", "template_name", "subject", "from_address", "from_name", "audience", "purpose", "mode", "every", "weekday", "at_time", "time_zone", "status", "scheduled_by",
            "deleted_at",
        ],
        Remove::Trash,
    )
};

pub const RSS_TOOL: &str = "email-campaigns.rss.check";
const SEND_TOOL: &str = "email-campaigns.schedule";
const MAX_ITEMS: usize = 20;

fn check_key(id: &str) -> String {
    format!("{RSS_TOOL}:{id}")
}

fn attention_key(id: &str) -> String {
    format!("email-rss-failing:email-rss-campaign:{id}")
}

fn audience_in(row: &Row) -> Value {
    let a = field(row, "audience");
    let part = |p: &Value| {
        let list = |key: &str| if p.get(key).is_some_and(Value::is_array) { p[key].clone() } else { json!([]) };
        obj(vec![("smartLists", list("smartLists")), ("tags", list("tags")), ("contactIds", list("contactIds"))])
    };
    let mut out = part(a);
    let exclude = match a.get("exclude") {
        Some(e) if !e.is_null() => part(e),
        _ => part(&json!({})),
    };
    out.insert("exclude".into(), Value::Object(exclude));
    Value::Object(out)
}

async fn rss_out(ctx: &Ctx, found: &[Row]) -> Result<Vec<Value>, Error> {
    let chosen: Vec<String> = found.iter().flat_map(|row| chosen_in(&audience_in(row))).collect();
    let hidden: HashSet<String> = unseen_ids(ctx, &place_of(&ctx.tenant)?, &chosen).await?.into_iter().collect();
    Ok(found.iter().map(|row| rss_shown(row, &hidden)).collect())
}

async fn one_rss_out(ctx: &Ctx, row: &Row) -> Result<Value, Error> {
    rss_out(ctx, std::slice::from_ref(row)).await?.into_iter().next().ok_or_else(|| Error::other(format!("RSS email Campaign {} has no answer", id_of(row))))
}

fn rss_shown(row: &Row, hidden: &HashSet<String>) -> Value {
    let status = field(row, "status").as_str().unwrap_or_default();
    let purpose = text(field(row, "purpose"));
    let or_null = |v: &Value| if v.is_null() { Value::Null } else { v.clone() };
    json!({
        "id": id_of(row),
        "name": text(field(row, "name")),
        "feedUrl": text(field(row, "feed_url")),
        "feedTitle": text(field(row, "feed_title")),
        "templateId": madops_base::z::value_string(field(row, "template_id")),
        "templateName": text(field(row, "template_name")),
        "subject": text(field(row, "subject")),
        "from": or_null(field(row, "from_address")),
        "fromName": or_null(field(row, "from_name")),
        "audience": shown_audience(&audience_in(row), hidden),
        "purpose": if purpose.is_empty() { "marketing".to_owned() } else { purpose },
        "mode": if field(row, "mode").as_str() == Some("each") { "each" } else { "digest" },
        "schedule": {
            "every": if field(row, "every").as_str() == Some("week") { "week" } else { "day" },
            "weekday": if field(row, "weekday").is_number() { field(row, "weekday").clone() } else { Value::Null },
            "time": text(field(row, "at_time")),
            "timeZone": text(field(row, "time_zone")),
        },
        "status": if status == "paused" || status == "waiting-approval" { status } else { "active" },
        "lastCheckedAt": iso_or_null(field(row, "last_checked_at")),
        "lastSentAt": iso_or_null(field(row, "last_sent_at")),
        "nextCheckAt": iso_or_null(field(row, "next_check_at")),
        "failingSince": iso_or_null(field(row, "failing_since")),
        "lastError": or_null(field(row, "last_error")),
        "bulkJobIds": if field(row, "bulk_job_ids").is_null() { json!([]) } else { field(row, "bulk_job_ids").clone() },
        "createdAt": iso_or_null(field(row, "created_at")).unwrap_or_else(|| madops_base::json::iso_ms(0)),
        "updatedAt": iso_or_null(field(row, "updated_at")).unwrap_or_else(|| madops_base::json::iso_ms(0)),
    })
}

pub fn next_check(every: &str, weekday: Option<i64>, time: &str, zone: &str, after: i64) -> i64 {
    let tz = if wall_clock::is_time_zone(zone) { zone } else { "UTC" };
    let today = wall_clock::date_of(after, tz);
    for d in 0..=8 {
        let date = wall_clock::add_days(&today, d);
        if every == "week" && wall_clock::weekday_of(&date) != Some(weekday.unwrap_or(1)) {
            continue;
        }
        let at = wall_clock::instant_at(&date, time, tz);
        if at > after {
            return at;
        }
    }
    after + 7 * 86_400_000
}

fn poll_timing_changed(before: Option<&Row>, row: &Row) -> bool {
    match before {
        None => true,
        Some(before) => ["status", "deleted_at", "every", "weekday", "at_time", "time_zone"].iter().any(|key| !same_stored(field(before, key), field(row, key))),
    }
}

async fn keep_checking(db: &Db, place: &Place, row: &Row, now_ms: i64) -> Result<(), Error> {
    let mut params = place_params(place);
    params.push(Param::from(id_of(row)));
    if field(row, "status").as_str() != Some("active") || !field(row, "deleted_at").is_null() {
        cancel_events(db, &check_key(&id_of(row))).await?;
        db.query("UPDATE email_rss_campaigns SET next_check_at = NULL WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &params).await?;
        return Ok(());
    }
    let weekday = field(row, "weekday").as_f64().map(|w| w as i64);
    let at = next_check(&madops_base::z::value_string(field(row, "every")), weekday, &text(field(row, "at_time")), &text(field(row, "time_zone")), now_ms);
    schedule_event(
        db,
        &ScheduledEventInput {
            data: Some(obj(vec![("campaignId", json!(id_of(row)))])),
            now: Some(now_ms),
            tool: Some(RSS_TOOL.into()),
            ..ScheduledEventInput::new(check_key(&id_of(row)), "email-campaigns.rss.check-due", at)
        },
    )
    .await?;
    params.push(Param::from(madops_base::json::iso_ms(at)));
    db.query("UPDATE email_rss_campaigns SET next_check_at = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &params).await?;
    Ok(())
}

struct RssHooks {
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

#[async_trait]
impl UndoHooks for RssHooks {
    async fn after(&self, db: &Db, place: &Place, was: Option<&Row>, row: Option<&Row>, state: &Value) -> Result<(), Error> {
        let Some(row) = row else { return Ok(()) };
        if let Some(was) = was
            && field(was, "feed_url") != field(row, "feed_url")
            && state.as_object().is_some_and(|s| !s.contains_key("feed_title"))
        {
            let mut params = place_params(place);
            params.push(Param::from(id_of(row)));
            db.query("UPDATE email_rss_campaigns SET feed_title = '' WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &params).await?;
        }
        if poll_timing_changed(was, row) {
            keep_checking(db, place, row, (self.now)()).await?;
        }
        Ok(())
    }
}

pub fn rss_undo(now: Arc<dyn Fn() -> i64 + Send + Sync>) -> ObjectUndo {
    undo_target_with(&RSS, Arc::new(RssHooks { now }))
}

async fn mark_seen(db: &Db, place: &Place, campaign_id: &str, keys: &[String], job_id: Option<&str>) -> Result<(), Error> {
    for key in keys {
        let mut params = place_params(place);
        params.extend([Param::from(campaign_id), Param::from(js_slice(key, 0, Some(2_000))), job_id.map_or(Param::Null, Param::from)]);
        db.query(
            "INSERT INTO email_rss_items (sub_account_id, account_id, campaign_id, item_key, bulk_job_id) VALUES ($1, $2, $3, $4, $5)
       ON CONFLICT (sub_account_id, account_id, campaign_id, item_key) DO NOTHING",
            &params,
        )
        .await?;
    }
    Ok(())
}

async fn seen_keys(db: &Db, place: &Place, campaign_id: &str) -> Result<HashSet<String>, Error> {
    let mut params = place_params(place);
    params.push(Param::from(campaign_id));
    let found = rows_of(&db.query("SELECT item_key FROM email_rss_items WHERE sub_account_id = $1 AND account_id = $2 AND campaign_id = $3", &params).await?);
    Ok(found.iter().map(|r| text(field(r, "item_key"))).collect())
}

async fn read_now(ctx: &Ctx, url: &str) -> Result<Value, Error> {
    let feeds = networks(ctx).feeds.clone();
    let url = url.to_owned();
    outside(ctx, again(OutsideAgain::Reads), move || async move {
        let got = feeds.read(&url).await?;
        if !is_ok(&got) {
            return Err(invalid("feedUrl", reason_of(&got)).into());
        }
        Ok(json!({ "title": got["title"], "items": got["items"] }))
    })
    .await
}

fn link_of(item: &Value) -> Option<String> {
    item["link"].as_str().and_then(safe_web_url)
}

fn item_html(ctx: &Ctx, item: &Value) -> Result<String, Error> {
    let link = link_of(item);
    let title_text = text(&item["title"]);
    let shown = if !title_text.is_empty() {
        title_text
    } else {
        match &link {
            Some(l) if !l.is_empty() => l.clone(),
            _ => "New post".to_owned(),
        }
    };
    let title = escape_html(&shown);
    let body = madops_base::z::js_trim(&madops_base::seams::pages::clean_html(&ctx.services.seams(), &text(&item["html"]))?).to_owned();
    let summary = text(&item["summary"]);
    let parts = [
        format!("<h3>{}</h3>", match &link {
            None => title.clone(),
            Some(l) => format!("<a href=\"{}\">{title}</a>", escape_html(l)),
        }),
        if !body.is_empty() {
            body
        } else if !summary.is_empty() {
            format!("<p>{}</p>", escape_html(&summary))
        } else {
            String::new()
        },
        match &link {
            None => String::new(),
            Some(l) => format!("<p><a href=\"{}\">Read more</a></p>", escape_html(l)),
        },
    ];
    Ok(parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n"))
}

fn item_text(item: &Value) -> String {
    [Some(text(&item["title"])), Some(text(&item["summary"])), link_of(item)].into_iter().flatten().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n")
}

fn variables_of(ctx: &Ctx, feed_title: &str, feed_url: &str, items: &[Value]) -> Result<Value, Error> {
    let texts: Vec<String> = items.iter().map(item_text).collect();
    let mut htmls: Vec<String> = Vec::new();
    for item in items {
        htmls.push(item_html(ctx, item)?);
    }
    let mut out = Map::new();
    out.insert("rss.title".into(), json!(js_slice(feed_title, 0, Some(1_000))));
    out.insert("rss.link".into(), json!(feed_url));
    out.insert("rss.count".into(), json!(items.len().to_string()));
    out.insert("rss.items".into(), json!(js_slice(&texts.join("\n\n"), 0, Some(200_000))));
    out.insert("rss.items.html".into(), json!(js_slice(&htmls.join("\n<hr>\n"), 0, Some(200_000))));
    if let [only] = items {
        out.insert("rss.item.title".into(), json!(js_slice(&text(&only["title"]), 0, Some(1_000))));
        out.insert("rss.item.link".into(), json!(link_of(only).unwrap_or_default()));
        out.insert("rss.item.summary".into(), only["summary"].clone());
        out.insert("rss.item.html".into(), json!(js_slice(&item_html(ctx, only)?, 0, Some(200_000))));
    }
    Ok(Value::Object(out))
}

fn sends() -> Vec<PerformedAction> {
    vec![PerformedAction { tool: SEND_TOOL.into(), input: json!({ "id": EXAMPLE_ID }) }]
}

fn item_keys(items: &[Value]) -> Vec<String> {
    items.iter().map(|i| text(&i["key"])).collect()
}

fn sender_value(sender: Option<madops_base::seams::engine::DispatchSender>) -> Value {
    sender.map_or(Value::Null, |s| serde_json::to_value(s).unwrap_or(Value::Null))
}

async fn rss_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let schedule = &input["schedule"];
    if ctx.not_by_a_person() && !ctx.approved {
        return Err(Error::NeedsPerson(NeedsPerson {
            kind: SensitiveKind::BulkSend,
            message: format!(
                "The RSS email Campaign \"{}\" sends the new items of {} to its audience {} on its own; setting it up needs a person's approval.",
                text(&input["name"]),
                text(&input["feedUrl"]),
                if schedule["every"].as_str() == Some("day") { "every day" } else { "every week" }
            ),
            count: None,
            cost: None,
            later: false,
        }));
    }
    let template = read(&ctx, TEMPLATE_READ, json!({ "id": input["templateId"] })).await?;
    if let Some(from) = input.get("from").and_then(Value::as_str).filter(|f| !f.is_empty()) {
        sender_ok(&ctx, from, "from").await?;
    }
    let purpose = input.get("purpose").and_then(Value::as_str).unwrap_or("marketing").to_owned();
    check_buttons(&ctx, &template["id"], "templateId").await?;
    let audience = audience_of(&ctx, &input["audience"], None).await?;
    let feed = read_now(&ctx, &text(&input["feedUrl"])).await?;
    let db = db_of(&ctx)?;
    let now_ms = ctx.now();
    let every = text(&schedule["every"]);
    let row = insert_row(
        db,
        &place,
        &RSS,
        &obj(vec![
            ("id", json!(madops_base::ids::new_id())),
            ("name", input["name"].clone()),
            ("feed_url", input["feedUrl"].clone()),
            ("feed_title", feed["title"].clone()),
            ("template_id", template["id"].clone()),
            ("template_name", json!(text(&template["name"]))),
            ("subject", json!(input.get("subject").and_then(Value::as_str).unwrap_or_default())),
            ("from_address", input.get("from").cloned().unwrap_or(Value::Null)),
            ("from_name", input.get("fromName").cloned().unwrap_or(Value::Null)),
            ("audience", audience),
            ("purpose", json!(purpose)),
            ("mode", input["mode"].clone()),
            ("every", json!(every)),
            ("weekday", if every == "week" { schedule.get("weekday").cloned().unwrap_or(json!(1)) } else { Value::Null }),
            ("at_time", schedule["time"].clone()),
            ("time_zone", json!(zone_here(&ctx).await?)),
            ("status", json!("active")),
            ("scheduled_by", sender_value(scheduled_by(&ctx.tenant, SEND_TOOL))),
            ("created_by", json!(principal_of(&ctx))),
        ]),
    )
    .await?;
    log_change(&ctx, &RSS, None, &row);
    let items = feed["items"].as_array().cloned().unwrap_or_default();
    mark_seen(db, &place, &id_of(&row), &item_keys(&items), None).await?;
    keep_checking(db, &place, &row, now_ms).await?;
    ctx.activity.event(BusinessEventInput::new("marketing.email-rss.created", obj(vec![("campaignId", json!(id_of(&row))), ("status", json!(madops_base::z::value_string(field(&row, "status"))))])));
    let shown = load_row(db, &place, &RSS, &id_of(&row), false).await?.unwrap_or(row);
    one_rss_out(&ctx, &shown).await
}

async fn rss_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let id = text(&input["id"]);
    let found = load_row(db_of(&ctx)?, &place, &RSS, &id, true).await?;
    let Some(mut before) = found.filter(|r| field(r, "deleted_at").is_null()) else { return Err(not_found().into()) };
    if input.get("active").and_then(Value::as_bool) == Some(true) && ctx.not_by_a_person() && !ctx.approved {
        return Err(Error::NeedsPerson(NeedsPerson {
            kind: SensitiveKind::BulkSend,
            message: format!("Setting the RSS email Campaign \"{}\" going sends its feed's new items to its audience on its own; it needs a person's approval.", text(field(&before, "name"))),
            count: None,
            cost: None,
            later: false,
        }));
    }
    let mut values = Map::new();
    if let Some(name) = input.get("name") {
        values.insert("name".into(), name.clone());
    }
    if let Some(template_id) = input.get("templateId")
        && template_id != field(&before, "template_id")
    {
        let template = read(&ctx, TEMPLATE_READ, json!({ "id": template_id })).await?;
        check_buttons(&ctx, &template["id"], "templateId").await?;
        values.insert("template_id".into(), template["id"].clone());
        values.insert("template_name".into(), json!(text(&template["name"])));
    }
    if let Some(subject) = input.get("subject") {
        values.insert("subject".into(), subject.clone());
    }
    if let Some(from) = input.get("from") {
        if let Some(address) = from.as_str()
            && from != field(&before, "from_address")
        {
            sender_ok(&ctx, address, "from").await?;
        }
        values.insert("from_address".into(), from.clone());
    }
    if let Some(from_name) = input.get("fromName") {
        values.insert("from_name".into(), from_name.clone());
    }
    if let Some(audience) = input.get("audience") {
        let current = audience_in(&before);
        let next = audience_of(&ctx, audience, Some(&current)).await?;
        values.insert("audience".into(), kept_audience(&ctx, next, &current).await?);
    }
    if let Some(purpose) = input.get("purpose") {
        values.insert("purpose".into(), purpose.clone());
    }
    if let Some(mode) = input.get("mode") {
        values.insert("mode".into(), mode.clone());
    }
    if let Some(schedule) = input.get("schedule") {
        let every = text(&schedule["every"]);
        values.insert("every".into(), json!(every));
        values.insert("weekday".into(), if every == "week" { schedule.get("weekday").cloned().unwrap_or(json!(1)) } else { Value::Null });
        values.insert("at_time".into(), schedule["time"].clone());
    }
    let mut feed: Option<Value> = None;
    if let Some(url) = input.get("feedUrl").and_then(Value::as_str)
        && Some(url) != field(&before, "feed_url").as_str()
    {
        let got = read_now(&ctx, url).await?;
        let again = load_row(db_of(&ctx)?, &place, &RSS, &id, true).await?;
        let Some(again) = again.filter(|r| field(r, "deleted_at").is_null()) else { return Err(not_found().into()) };
        before = again;
        values.insert("feed_url".into(), json!(url));
        values.insert("feed_title".into(), got["title"].clone());
        feed = Some(got);
    }
    if let Some(active) = input.get("active").and_then(Value::as_bool) {
        let going = if active { "active" } else { "paused" };
        if field(&before, "status").as_str() != Some(going) {
            if going == "active" {
                check_buttons(&ctx, values.get("template_id").unwrap_or_else(|| field(&before, "template_id")), "templateId").await?;
                values.insert("scheduled_by".into(), sender_value(scheduled_by(&ctx.tenant, SEND_TOOL)));
            }
            values.insert("status".into(), json!(going));
        }
    } else if values.keys().any(|k| k != "name") && field(&before, "status").as_str() == Some("active") {
        values.insert("scheduled_by".into(), sender_value(scheduled_by(&ctx.tenant, SEND_TOOL).or_else(|| kept_sender(field(&before, "scheduled_by")))));
    }
    let db = db_of(&ctx)?;
    let (row, changed) = change_row(&ctx, db, &place, &RSS, &before, &values, false).await?;
    if let Some(feed) = &feed {
        mark_seen(db, &place, &id_of(&row), &item_keys(feed["items"].as_array().map_or(&[][..], Vec::as_slice)), None).await?;
    }
    if !changed {
        return Ok(kept(&ctx, one_rss_out(&ctx, &row).await?));
    }
    if poll_timing_changed(Some(&before), &row) {
        keep_checking(db, &place, &row, ctx.now()).await?;
    }
    let shown = load_row(db, &place, &RSS, &id_of(&row), false).await?.unwrap_or(row);
    one_rss_out(&ctx, &shown).await
}

async fn rss_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = load_row(db_of(&ctx)?, &place_of(&ctx.tenant)?, &RSS, &text(&input["id"]), false).await?;
    let Some(row) = row.filter(|r| field(r, "deleted_at").is_null()) else { return Err(not_found().into()) };
    one_rss_out(&ctx, &row).await
}

async fn rss_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let mut params = place_params(&place);
    params.push(input.get("status").and_then(Value::as_str).map_or(Param::Null, Param::from));
    let found = rows_of(
        &db_of(&ctx)?
            .query(
                "SELECT * FROM email_rss_campaigns WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND ($3::text IS NULL OR status = $3) ORDER BY created_at DESC, id DESC LIMIT 200",
                &params,
            )
            .await?,
    );
    Ok(json!({ "campaigns": rss_out(&ctx, &found).await? }))
}

fn failing_attention(id: &str, title: String, detail: String) -> Value {
    json!({
        "key": attention_key(id),
        "kind": "email-rss-failing",
        "title": title,
        "detail": detail,
        "about": { "kind": RSS.kind, "id": id },
        "fix": { "label": "Pause it", "tool": "email-campaigns.rss.update", "input": { "id": id, "active": false }, "url": null },
        "right": { "module": MARKETING, "action": "edit" },
    })
}

fn left_out_attention(ctx: &Ctx, id: &str, name: &str, items: &[Value]) -> Value {
    let named: Vec<String> = items.iter().take(5).map(|item| format!("\"{}\"", js_slice(&text(&item["title"]), 0, Some(100)))).collect();
    let more = if items.len() > named.len() { format!(" and {} more", items.len() - named.len()) } else { String::new() };
    json!({
        "key": format!("email-rss-left-out:{id}"),
        "kind": "email-rss-left-out",
        "title": format!("The RSS email Campaign \"{name}\" left out {} older item{}", items.len(), if items.len() == 1 { "" } else { "s" }),
        "detail": format!("Its feed was not read for a while, so only the newest item was sent. Not sent: {}{more}.", named.join(", ")),
        "about": { "kind": RSS.kind, "id": id },
        "fix": { "label": "Open the Campaign", "tool": null, "input": null, "url": fix_page(ctx.tenant.sub_account_id.as_deref(), &format!("marketing/emails/rss/{id}")) },
        "right": { "module": MARKETING, "action": "edit" },
    })
}

async fn rss_check(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let event: DueEvent = serde_json::from_value(input).map_err(|e| Error::other(e.to_string()))?;
    let place = place_of(&ctx.tenant)?;
    let none = json!({ "campaignId": null, "items": 0, "bulkJobIds": [], "failing": false });
    if !take_due(db_of(&ctx)?, &event.event_id).await? {
        return Ok(kept(&ctx, none));
    }
    let id = match event.data.get("campaignId") {
        Some(v @ Value::String(s)) if ID.parse(v).is_ok() => s.clone(),
        _ => return Ok(kept(&ctx, none)),
    };
    let quiet = json!({ "campaignId": id, "items": 0, "bulkJobIds": [], "failing": false });
    let first = load_row(db_of(&ctx)?, &place, &RSS, &id, false).await?;
    let Some(first) = first.filter(rss_going) else { return Ok(kept(&ctx, quiet)) };
    let now_ms = ctx.now();
    let now_iso = madops_base::json::iso_ms(now_ms);
    keep_checking(db_of(&ctx)?, &place, &first, now_ms).await?;
    let url = text(field(&first, "feed_url"));
    let feeds = networks(&ctx).feeds.clone();
    let read_url = url.clone();
    let got = outside(&ctx, again(OutsideAgain::Reads), move || async move { Ok(answer_of(async move { feeds.read(&read_url).await.map_err(Thrown::from) }).await.value()) }).await?;
    let db = db_of(&ctx)?;
    let row = load_row(db, &place, &RSS, &id, true).await?;
    let Some(row) = row.filter(rss_going) else { return Ok(kept(&ctx, quiet)) };
    if field(&row, "feed_url").as_str() != Some(url.as_str()) {
        return Ok(kept(&ctx, quiet));
    }
    let name = text(field(&row, "name"));
    if !is_ok(&got) {
        let reason = reason_of(&got);
        let mut params = place_params(&place);
        params.extend([Param::from(id.as_str()), Param::from(now_iso.as_str()), Param::from(reason.as_str())]);
        db.query(
            "UPDATE email_rss_campaigns SET last_checked_at = $4, failing_since = coalesce(failing_since, $4), last_error = $5 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            &params,
        )
        .await?;
        ctx.activity.event(BusinessEventInput::new(
            "marketing.email-rss.failed",
            obj(vec![
                ("campaignId", json!(id)),
                ("reason", json!(reason)),
                ("attention", failing_attention(&id, format!("The feed of the RSS email Campaign \"{name}\" could not be read"), format!("{reason} Fix its feed address, or pause it."))),
            ]),
        ));
        return Ok(json!({ "campaignId": id, "items": 0, "bulkJobIds": [], "failing": true }));
    }
    let was_failing = !field(&row, "failing_since").is_null();
    let seen = seen_keys(db, &place, &id).await?;
    let mut fresh: Vec<Value> = got["items"].as_array().cloned().unwrap_or_default().into_iter().filter(|item| !seen.contains(&js_slice(&text(&item["key"]), 0, Some(2_000)))).collect();
    if event.missed == Some(true) && field(&row, "mode").as_str() == Some("each") {
        mark_seen(db, &place, &id, &item_keys(got["items"].as_array().map_or(&[], Vec::as_slice)), None).await?;
        fresh.clear();
    }
    let last_read = ["failing_since", "last_checked_at", "created_at"].iter().find_map(|key| iso_or_null(field(&row, key))).and_then(|at| madops_base::js::date_parse(&at));
    let checks_missed = last_read.is_some_and(|at| now_ms - at > if field(&row, "every").as_str() == Some("week") { 7 * 36 } else { 36 } * 3_600_000);
    let left_out: Vec<Value> = if checks_missed && field(&row, "mode").as_str() == Some("each") { fresh.split_off(fresh.len().min(1)) } else { Vec::new() };
    fresh.truncate(MAX_ITEMS);
    fresh.reverse();
    let mut job_ids: Vec<String> = Vec::new();
    let mut failed: Option<String> = None;
    if !fresh.is_empty() {
        let feed_title = match got["title"].as_str() {
            Some(t) if !t.is_empty() => t.to_owned(),
            _ => text(field(&row, "feed_title")),
        };
        let tried: Result<(), Error> = async {
            let ids = recipients_of(&ctx, &audience_in(&row)).await?;
            if ids.is_empty() {
                mark_seen(db, &place, &id, &item_keys(&fresh), None).await?;
                return Ok(());
            }
            let batches: Vec<Vec<Value>> = if field(&row, "mode").as_str() == Some("each") { fresh.iter().map(|item| vec![item.clone()]).collect() } else { vec![fresh.clone()] };
            for items in batches {
                let job_id = start_rss_send(&ctx, &row, &ids, &feed_title, &items).await?;
                job_ids.push(job_id.clone());
                mark_seen(db, &place, &id, &item_keys(&items), Some(&job_id)).await?;
            }
            Ok(())
        }
        .await;
        match tried {
            Ok(()) if left_out.is_empty() => {}
            Ok(()) => {
                mark_seen(db, &place, &id, &item_keys(got["items"].as_array().map_or(&[], Vec::as_slice)), None).await?;
                if !job_ids.is_empty() {
                    ctx.activity.event(BusinessEventInput::new("marketing.email-rss.left-out", obj(vec![("campaignId", json!(id)), ("attention", left_out_attention(&ctx, &id, &name, &left_out))])));
                }
            }
            Err(Error::Tool(error)) => failed = Some(error.message),
            Err(other) => return Err(other),
        }
    }
    let mut params = place_params(&place);
    params.extend([
        Param::from(id.as_str()),
        Param::from(now_iso.as_str()),
        Param::from(job_ids.len() as i64),
        failed.as_deref().map_or(Param::Null, Param::from),
        Param::array(&job_ids),
    ]);
    db.query(
        "UPDATE email_rss_campaigns SET last_checked_at = $4, last_sent_at = CASE WHEN $5::int > 0 THEN $4 ELSE last_sent_at END,
           failing_since = CASE WHEN $6::text IS NULL THEN NULL ELSE coalesce(failing_since, $4) END, last_error = $6,
           bulk_job_ids = bulk_job_ids || $7::uuid[]
         WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &params,
    )
    .await?;
    if let Some(failed) = failed {
        ctx.activity.event(BusinessEventInput::new(
            "marketing.email-rss.failed",
            obj(vec![("campaignId", json!(id)), ("reason", json!(failed)), ("attention", failing_attention(&id, format!("The RSS email Campaign \"{name}\" could not send its new items"), format!("{failed} Its new items wait for the next check.")))]),
        ));
        return Ok(json!({ "campaignId": id, "items": 0, "bulkJobIds": job_ids, "failing": true }));
    }
    if fresh.is_empty() && !was_failing {
        return Ok(kept(&ctx, quiet));
    }
    let mut data = obj(vec![("campaignId", json!(id)), ("items", json!(fresh.len())), ("bulkJobIds", json!(job_ids))]);
    if was_failing {
        data.insert("attentionResolved".into(), json!(attention_key(&id)));
    }
    ctx.activity.event(BusinessEventInput::new("marketing.email-rss.sent", data));
    Ok(json!({ "campaignId": id, "items": fresh.len(), "bulkJobIds": job_ids, "failing": false }))
}

async fn start_rss_send(ctx: &Ctx, row: &Row, ids: &[String], feed_title: &str, items: &[Value]) -> Result<String, Error> {
    let template_id = madops_base::z::value_string(field(row, "template_id"));
    let template = read(ctx, TEMPLATE_READ, json!({ "id": template_id })).await?;
    let subject = text(field(row, "subject"));
    let sender = kept_sender(field(row, "scheduled_by"));
    let mut action = obj(vec![("type", json!("send")), ("channel", json!("email")), ("body", json!(""))]);
    if !subject.is_empty() {
        action.insert("subject".into(), json!(subject));
    }
    action.insert("emailTemplateId".into(), json!(template_id));
    if let Some(version) = template.get("version").and_then(Value::as_f64).filter(|v| *v > 0.0) {
        action.insert("emailTemplateVersion".into(), crate::objects::js_number_value(version));
    }
    if field(row, "from_address").is_string() {
        action.insert("from".into(), field(row, "from_address").clone());
    }
    if field(row, "from_name").is_string() {
        action.insert("fromName".into(), field(row, "from_name").clone());
    }
    let purpose = text(field(row, "purpose"));
    action.insert("purpose".into(), json!(if purpose.is_empty() { "marketing".to_owned() } else { purpose }));
    let mut variables = variables_of(ctx, feed_title, &text(field(row, "feed_url")), items)?;
    variables["campaign.id"] = json!(id_of(row));
    variables["campaign.name"] = json!(text(field(row, "name")));
    action.insert("variables".into(), variables);
    let mut ask = obj(vec![("kind", json!("contact")), ("selection", json!({ "ids": ids })), ("action", Value::Object(action))]);
    if let Some(sender) = sender {
        ask.insert("sender".into(), serde_json::to_value(sender).unwrap_or(Value::Null));
    }
    ask.insert("source".into(), json!({ "module": MARKETING, "id": id_of(row) }));
    let job = read(ctx, BULK_START, Value::Object(ask)).await?;
    Ok(text(&job["id"]))
}

pub fn email_rss_tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "email-campaigns.rss.create",
            title: "Create an RSS email Campaign",
            description: "Creates an RSS email Campaign: a feed checked every day or every week (a weekday) at a time in the Sub-account's zone, whose new items go to an audience through an Email template, one digest or one email per item ({{rss.items}} as text, {{rss.items.html}} in a Custom HTML block, {{rss.title}}, {{rss.item.title}}...). The feed is read now (refused, naming why, when it is no feed or its address is private), and what it holds now is not sent. Nothing is sent or charged when nothing is new, and an item is never sent twice. An internal agent's waits for a person's approval before it is set up.",
            input: z::object([("name", z::string().trim().min(1).max(200)), ("feedUrl", z::url().max(2000)), ("templateId", ID.clone()), ("subject", z::string().trim().max(998).optional()), ("from", z::email().max(320).nullable().optional()), ("fromName", z::string().trim().max(200).nullable().optional()), ("audience", z::object([("smartListIds", z::array(ID.clone()).max(50).optional()), ("tags", z::array(z::string().trim().min(1).max(100)).max(50).optional()), ("contactIds", z::array(ID.clone()).max(10000).optional()), ("exclude", z::object([("smartListIds", z::array(ID.clone()).max(50).optional()), ("tags", z::array(z::string().trim().min(1).max(100)).max(50).optional()), ("contactIds", z::array(ID.clone()).max(10000).optional())]).optional())])), ("purpose", z::union(vec![z::literal(json!("marketing")), z::string().regex("^informational:[a-z0-9-]+$", None)]).optional()), ("mode", z::enumeration(&["digest", "each"]).describe("digest: one email listing the new items; each: one email per item.")), ("schedule", z::object([("every", z::enumeration(&["day", "week"])), ("weekday", z::number().int().gte(0).lte(6).optional().describe("For every week: 0 is Sunday, 6 Saturday; Monday when absent.")), ("time", z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM.")).describe("In the Sub-account's time zone."))]))]),
            output: z::object([("id", ID.clone()), ("name", z::string()), ("feedUrl", z::string()), ("feedTitle", z::string()), ("templateId", ID.clone()), ("templateName", z::string()), ("subject", z::string().describe("The emails' subject; the template's when empty. {{rss.title}} is the feed's title, {{rss.item.title}} an item's (one email per item).")), ("from", z::string().nullable()), ("fromName", z::string().nullable()), ("audience", z::object([("smartLists", z::array(z::object([("id", ID.clone()), ("name", z::string())]))), ("tags", z::array(z::string())), ("contactIds", z::array(ID.clone())), ("exclude", z::object([("smartLists", z::array(z::object([("id", ID.clone()), ("name", z::string())]))), ("tags", z::array(z::string())), ("contactIds", z::array(ID.clone()))]))])), ("purpose", z::string()), ("mode", z::enumeration(&["digest", "each"])), ("schedule", z::object([("every", z::enumeration(&["day", "week"])), ("weekday", z::number().int().nullable()), ("time", z::string()), ("timeZone", z::string())])), ("status", z::enumeration(&["active", "paused", "waiting-approval"]).describe("active or paused (update with active); waiting-approval is not used now: an agent's Campaign is approved by a person before it is made.")), ("lastCheckedAt", instant().nullable()), ("lastSentAt", instant().nullable()), ("nextCheckAt", instant().nullable()), ("failingSince", instant().nullable()), ("lastError", z::string().nullable()), ("bulkJobIds", z::array(ID.clone()).describe("Each send, oldest first (records.bulk.get reads one).")), ("createdAt", instant()), ("updatedAt", instant())]),
            tables: vec!["email_rss_campaigns", "email_rss_items"],
            action_class: ActionClass::Reversible,
            sensitive: Some(Sensitivity { agents_only: true, agents_at_run_time: true, ..Sensitivity::always(SensitiveKind::BulkSend) }),
            permission: Permission { module: "marketing", action: RoleAction::Create },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Sends a Sub-account's own feed to its own Contacts.") },
            examples: vec![json!({ "name": "Weekly blog digest", "feedUrl": "https://blog.example.com/feed.xml", "templateId": EXAMPLE_ID, "audience": { "tags": ["newsletter"] }, "mode": "digest", "schedule": { "every": "week", "weekday": 1, "time": "09:00" } })],
            includes: vec!["email-templates.get", "email.spam-check", "email-domains.list", "records.smart-lists.get", "settings.get"],
            performs: Some(Arc::new(|_input: &Value| sends())),
            handler: handler(rss_create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "email-campaigns.rss.update",
            title: "Change an RSS email Campaign",
            description: "Changes an RSS email Campaign: its feed (read now, and what it holds now is not sent), template, subject, sender, audience, Purpose, digest or one per item, schedule, or sets it going or pauses it (active). An internal agent's setting it going, or changing what an active one sends, to whom or when, waits for a person. Logged and undone.",
            input: z::object([("id", ID.clone()), ("name", z::string().trim().min(1).max(200).optional()), ("feedUrl", z::url().max(2000).optional()), ("templateId", ID.clone().optional()), ("subject", z::string().trim().max(998).optional()), ("from", z::email().max(320).nullable().optional()), ("fromName", z::string().trim().max(200).nullable().optional()), ("audience", z::object([("smartListIds", z::array(ID.clone()).max(50).optional()), ("tags", z::array(z::string().trim().min(1).max(100)).max(50).optional()), ("contactIds", z::array(ID.clone()).max(10000).optional()), ("exclude", z::object([("smartListIds", z::array(ID.clone()).max(50).optional()), ("tags", z::array(z::string().trim().min(1).max(100)).max(50).optional()), ("contactIds", z::array(ID.clone()).max(10000).optional())]).optional())]).optional()), ("purpose", z::union(vec![z::literal(json!("marketing")), z::string().regex("^informational:[a-z0-9-]+$", None)]).optional()), ("mode", z::enumeration(&["digest", "each"]).describe("digest: one email listing the new items; each: one email per item.").optional()), ("schedule", z::object([("every", z::enumeration(&["day", "week"])), ("weekday", z::number().int().gte(0).lte(6).optional().describe("For every week: 0 is Sunday, 6 Saturday; Monday when absent.")), ("time", z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM.")).describe("In the Sub-account's time zone."))]).optional()), ("active", z::boolean().optional().describe("true sets it going (or back on), false pauses it."))]),
            output: z::object([("id", ID.clone()), ("name", z::string()), ("feedUrl", z::string()), ("feedTitle", z::string()), ("templateId", ID.clone()), ("templateName", z::string()), ("subject", z::string().describe("The emails' subject; the template's when empty. {{rss.title}} is the feed's title, {{rss.item.title}} an item's (one email per item).")), ("from", z::string().nullable()), ("fromName", z::string().nullable()), ("audience", z::object([("smartLists", z::array(z::object([("id", ID.clone()), ("name", z::string())]))), ("tags", z::array(z::string())), ("contactIds", z::array(ID.clone())), ("exclude", z::object([("smartLists", z::array(z::object([("id", ID.clone()), ("name", z::string())]))), ("tags", z::array(z::string())), ("contactIds", z::array(ID.clone()))]))])), ("purpose", z::string()), ("mode", z::enumeration(&["digest", "each"])), ("schedule", z::object([("every", z::enumeration(&["day", "week"])), ("weekday", z::number().int().nullable()), ("time", z::string()), ("timeZone", z::string())])), ("status", z::enumeration(&["active", "paused", "waiting-approval"]).describe("active or paused (update with active); waiting-approval is not used now: an agent's Campaign is approved by a person before it is made.")), ("lastCheckedAt", instant().nullable()), ("lastSentAt", instant().nullable()), ("nextCheckAt", instant().nullable()), ("failingSince", instant().nullable()), ("lastError", z::string().nullable()), ("bulkJobIds", z::array(ID.clone()).describe("Each send, oldest first (records.bulk.get reads one).")), ("createdAt", instant()), ("updatedAt", instant())]),
            tables: vec!["email_rss_campaigns", "email_rss_items"],
            action_class: ActionClass::Reversible,
            sensitive: Some(Sensitivity { agents_only: true, agents_at_run_time: true, ..Sensitivity::always(SensitiveKind::BulkSend) }),
            permission: Permission { module: "marketing", action: RoleAction::Edit },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Sends a Sub-account's own feed to its own Contacts.") },
            examples: vec![json!({ "id": EXAMPLE_ID, "active": false }), json!({ "id": EXAMPLE_ID, "schedule": { "every": "day", "time": "08:00" } })],
            includes: vec!["email-templates.get", "email.spam-check", "email-domains.list", "records.smart-lists.get", "settings.get"],
            performs: Some(Arc::new(|input: &Value| if input.get("active").and_then(Value::as_bool) == Some(true) { sends() } else { Vec::new() })),
            handler: handler(rss_update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "email-campaigns.rss.get",
            title: "Read an RSS email Campaign",
            description: "One RSS email Campaign: its feed, template, audience, schedule, status, its last and next check, its sends, and the feed's error when it is failing.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("id", ID.clone()), ("name", z::string()), ("feedUrl", z::string()), ("feedTitle", z::string()), ("templateId", ID.clone()), ("templateName", z::string()), ("subject", z::string().describe("The emails' subject; the template's when empty. {{rss.title}} is the feed's title, {{rss.item.title}} an item's (one email per item).")), ("from", z::string().nullable()), ("fromName", z::string().nullable()), ("audience", z::object([("smartLists", z::array(z::object([("id", ID.clone()), ("name", z::string())]))), ("tags", z::array(z::string())), ("contactIds", z::array(ID.clone())), ("exclude", z::object([("smartLists", z::array(z::object([("id", ID.clone()), ("name", z::string())]))), ("tags", z::array(z::string())), ("contactIds", z::array(ID.clone()))]))])), ("purpose", z::string()), ("mode", z::enumeration(&["digest", "each"])), ("schedule", z::object([("every", z::enumeration(&["day", "week"])), ("weekday", z::number().int().nullable()), ("time", z::string()), ("timeZone", z::string())])), ("status", z::enumeration(&["active", "paused", "waiting-approval"]).describe("active or paused (update with active); waiting-approval is not used now: an agent's Campaign is approved by a person before it is made.")), ("lastCheckedAt", instant().nullable()), ("lastSentAt", instant().nullable()), ("nextCheckAt", instant().nullable()), ("failingSince", instant().nullable()), ("lastError", z::string().nullable()), ("bulkJobIds", z::array(ID.clone()).describe("Each send, oldest first (records.bulk.get reads one).")), ("createdAt", instant()), ("updatedAt", instant())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Sends a Sub-account's own feed to its own Contacts.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(rss_get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "email-campaigns.rss.list",
            title: "List RSS email Campaigns",
            description: "The Sub-account's RSS email Campaigns, newest first.",
            input: z::object([("status", z::enumeration(&["active", "paused", "waiting-approval"]).optional())]),
            output: z::object([("campaigns", z::array(z::object([("id", ID.clone()), ("name", z::string()), ("feedUrl", z::string()), ("feedTitle", z::string()), ("templateId", ID.clone()), ("templateName", z::string()), ("subject", z::string().describe("The emails' subject; the template's when empty. {{rss.title}} is the feed's title, {{rss.item.title}} an item's (one email per item).")), ("from", z::string().nullable()), ("fromName", z::string().nullable()), ("audience", z::object([("smartLists", z::array(z::object([("id", ID.clone()), ("name", z::string())]))), ("tags", z::array(z::string())), ("contactIds", z::array(ID.clone())), ("exclude", z::object([("smartLists", z::array(z::object([("id", ID.clone()), ("name", z::string())]))), ("tags", z::array(z::string())), ("contactIds", z::array(ID.clone()))]))])), ("purpose", z::string()), ("mode", z::enumeration(&["digest", "each"])), ("schedule", z::object([("every", z::enumeration(&["day", "week"])), ("weekday", z::number().int().nullable()), ("time", z::string()), ("timeZone", z::string())])), ("status", z::enumeration(&["active", "paused", "waiting-approval"]).describe("active or paused (update with active); waiting-approval is not used now: an agent's Campaign is approved by a person before it is made.")), ("lastCheckedAt", instant().nullable()), ("lastSentAt", instant().nullable()), ("nextCheckAt", instant().nullable()), ("failingSince", instant().nullable()), ("lastError", z::string().nullable()), ("bulkJobIds", z::array(ID.clone()).describe("Each send, oldest first (records.bulk.get reads one).")), ("createdAt", instant()), ("updatedAt", instant())])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Sends a Sub-account's own feed to its own Contacts.") },
            examples: vec![json!({  })],
            handler: handler(rss_list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "email-campaigns.rss.check",
            title: "Send an RSS email Campaign's new items",
            description: "For the platform's timers only: at each scheduled time the feed is read and its items never sent go to the audience (one digest, or one email per item), through the bulk send for whoever set the Campaign going; nothing new sends nothing. A feed that cannot be read sends nothing and goes to Needs attention with its error. What came out while its Sub-account was in the trash or paused is not sent as an email per item. After missed or failed checks, an email per item goes out for the newest item only, and staff are told which were left out.",
            input: due_event(),
            output: z::object([("campaignId", ID.clone().nullable()), ("items", z::number().int()), ("bulkJobIds", z::array(ID.clone())), ("failing", z::boolean())]),
            tables: vec!["email_rss_campaigns", "email_rss_items"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Emails that went cannot be taken back; pause the Campaign to send no more."),
            principals: vec![PrincipalKind::System],
            permission: Permission { module: "marketing", action: RoleAction::Send },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Sends a Sub-account's own feed to its own Contacts.") },
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": "email-campaigns.rss.check-due", "recordKind": null, "recordId": null, "data": { "campaignId": EXAMPLE_ID }, "activityId": null, "occurredAt": "2027-01-18T09:00:00.000Z" })],
            platform_calls: vec!["records.bulk.preview", "records.smart-lists.get", "email-templates.get", "records.bulk.start"],
            handler: handler(rss_check),
            ..Tool::default()
        }),
    ]
}
