// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use madops_base::attention::{app_link, fix_page};
use madops_base::context::{BusinessEventInput, CallResult, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::kit::bearer_text;
use madops_base::record::country::place_language;
use madops_base::record::cursor::{list_key, read_cursor, write_cursor};
use madops_base::record::merge::{MergeSpot, empty_merge_fields_words, fields_said_empty, fill_blank, fill_whole_sentences, merge_fields_in, without_item};
use madops_base::record::merge_fields::{MergeWords, contact_merge_text, custom_values_for};
use madops_base::record::schemas::ID;
use madops_base::record::state::{Taken, VisibleOptions, hold_records, take_again, visible_record};
use madops_base::record::{EXAMPLE_ID, Place, db_of, invalid, names_shown, place_of, place_zone, reads_contacts, record_tool};
use madops_base::shared::wall_clock::date_of;
use madops_base::shared::words;
use madops_base::shared::{MergeGrammar, first_said};
use madops_base::seams::engine::{DueEvent, ScheduledEventInput, due_event, schedule_event, take_due};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, UndoRule, handler, WhenPaused};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::marketing::common::instant;
use crate::objects::{Row, change_row, field, id_of, insert_row, insert_unless_default, iso_or_null, js_number_value, js_slice, load_row, log_change, number, obj, principal_of, row_of, rows_of, str_list, text};
use crate::reputation::collectors::collector_link;
use crate::reputation::common::{REQUEST, SOURCE};
use crate::reputation::testimonials::{DEFAULT_TESTIMONIAL_MESSAGE, DEFAULT_TESTIMONIAL_SUBJECT};
use crate::reputation::settings::{SETTINGS, Settings, channel_settings, repeat_unit, request_channel, wait_unit, live_template, load_settings_row, settings_from, settings_json, settings_of, wait_ms};

pub const DEFAULT_MESSAGE: &str = "Hi {{contact.first_name|there}}, thank you for choosing {{business.name}}. Would you take a moment to leave us a review? {{link}}";
const DEFAULT_BEFORE: &str = "Hi {{contact.first_name|there}}, thank you for choosing us. Would you take a moment to leave us a review? {{link}}";
pub const DEFAULT_SUBJECT: &str = "How did we do?";
pub const DEFAULT_ORDER_MESSAGE: &str = "Hi {{contact.first_name|there}}, how are you getting on with your order from {{business.name}}? We would love to hear what you think of it: {{link}}";
pub const DEFAULT_ORDER_SUBJECT: &str = "How is your order?";
const ORDER_LINK: &str = "payments.product-reviews.link";
const ORDER_DUE: &str = "payments.product-reviews.due";
const MESSAGE_READ: &str = "conversations.messages.get";
pub const REPEAT_TOOL: &str = "review-requests.repeat";
pub const REVIEW_LINK_PATH: &str = "/_ps/review-link/";

fn repeat_key(request_id: &str) -> String {
    format!("review-requests.repeat:{request_id}")
}

fn channel_words(channel: &str) -> &'static str {
    match channel {
        "sms" => "SMS",
        "email" => "Email",
        _ => "WhatsApp",
    }
}

fn place_params(place: &Place) -> Vec<Param> {
    vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())]
}

async fn app_host(ctx: &Ctx) -> Result<Option<String>, Error> {
    let theme = ctx.tools().call("brands.theme.get", json!({})).await?.answered()?;
    Ok(theme.and_then(|data| data["appHost"].as_str().filter(|host| !host.is_empty()).map(str::to_owned)))
}

pub async fn page_link(ctx: &Ctx, db: &Db, place: &Place, slug: Option<&str>) -> Result<String, Error> {
    let page = db.query("SELECT slug FROM review_pages WHERE sub_account_id = $1 AND account_id = $2", &place_params(place)).await?.first().map(row_of);
    let host = app_host(ctx).await?.unwrap_or_else(|| "reviews.invalid".into());
    let base = app_link(&host, &format!("/reviews/{}", page.as_ref().map(|p| text(field(p, "slug"))).unwrap_or_default()))?;
    Ok(match slug {
        None => base,
        Some(slug) => format!("{base}?request={slug}"),
    })
}

pub async fn tracked_link(ctx: &Ctx, slug: &str) -> Result<String, Error> {
    let base = match app_host(ctx).await? {
        Some(host) if host.contains("://") => host,
        Some(host) => format!("https://{host}"),
        None => "https://reviews.invalid".into(),
    };
    Ok(format!("{base}{REVIEW_LINK_PATH}{slug}"))
}

async fn link_of(ctx: &Ctx, db: &Db, place: &Place, row: &Row, order_links: bool) -> Result<String, Error> {
    if let Some(order_id) = field(row, "order_id").as_str() {
        return Ok(if order_links { text(&order_link(ctx, order_id).await?["url"]) } else { String::new() });
    }
    let outside = field(row, "link_url").as_str();
    if let Some(outside) = outside
        && !field(row, "collector_id").is_null()
    {
        return Ok(outside.to_owned());
    }
    let slug = z::value_string(field(row, "slug"));
    if outside.is_some() {
        return tracked_link(ctx, &slug).await;
    }
    page_link(ctx, db, place, Some(&slug)).await
}

pub fn request_out(row: &Row, contact: Value) -> Value {
    json!({
        "id": id_of(row),
        "contactId": z::value_string(field(row, "contact_id")),
        "sourceId": field(row, "source_id"),
        "channel": field(row, "channel"),
        "status": if field(row, "status").as_str() == Some("blocked") { "blocked" } else { "sent" },
        "statusDetail": field(row, "status_detail"),
        "messageId": field(row, "message_id"),
        "sentAt": iso_or_null(field(row, "sent_at")).unwrap_or_else(|| madops_base::json::iso_ms(0)),
        "openedAt": iso_or_null(field(row, "opened_at")),
        "clickedAt": iso_or_null(field(row, "clicked_at")),
        "clickedSourceId": field(row, "clicked_source_id"),
        "feedbackAt": iso_or_null(field(row, "feedback_at")),
        "reviewId": field(row, "review_id"),
        "collectorId": field(row, "collector_id"),
        "orderId": field(row, "order_id"),
        "repeats": js_number_value(number(row.get("repeats").filter(|r| !r.is_null()).unwrap_or(&json!(0)))),
        "nextRepeatAt": iso_or_null(field(row, "next_repeat_at")),
        "contact": contact,
    })
}

pub async fn next_site(db: &Db, place: &Place, settings: Option<&Settings>) -> Result<Option<String>, Error> {
    let owned;
    let s = match settings {
        Some(s) => s,
        None => {
            owned = settings_of(db, place).await?;
            &owned
        }
    };
    if !s.balancing {
        let mut params = place_params(place);
        params.push(s.primary_source_id.as_deref().map_or(Param::Null, Param::from));
        let chosen = db
            .query("SELECT id FROM review_sources WHERE sub_account_id = $1 AND account_id = $2 AND status = 'connected' ORDER BY (id = $3::uuid) DESC, connected_at, id LIMIT 1", &params)
            .await?
            .first()
            .map(row_of);
        return Ok(chosen.map(|c| id_of(&c)));
    }
    let found = rows_of(
        &db.query(
            "SELECT s.id, s.share, (SELECT count(*) FROM review_requests q WHERE q.sub_account_id = s.sub_account_id AND q.account_id = s.account_id AND q.source_id = s.id)::text AS sent
       FROM review_sources s
      WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.status = 'connected' AND s.share > 0
      ORDER BY s.connected_at, s.id",
            &place_params(place),
        )
        .await?,
    );
    let mut best: Option<(String, f64)> = None;
    for site in &found {
        let score = (number(field(site, "sent")) + 1.0) / number(field(site, "share"));
        if best.as_ref().is_none_or(|(_, b)| score < *b) {
            best = Some((id_of(site), score));
        }
    }
    Ok(best.map(|(id, _)| id))
}

async fn page_problem(db: &Db, place: &Place) -> Result<Option<&'static str>, Error> {
    let sql = "SELECT p.status = 'published' AS published,
        p.feedback OR EXISTS (SELECT 1 FROM review_sources s WHERE s.sub_account_id = p.sub_account_id AND s.account_id = p.account_id AND s.status = 'connected') AS answers
        FROM review_pages p WHERE p.sub_account_id = $1 AND p.account_id = $2";
    let page = db.query(sql, &place_params(place)).await?.first().map(row_of).unwrap_or_default();
    Ok(if field(&page, "answers").as_bool() != Some(true) {
        Some("There is nowhere for customers to leave a review yet. In Reputation > Settings > Review link, paste your Google review link or connect a review site.")
    } else if field(&page, "published").as_bool() != Some(true) {
        Some("Your review page is unpublished, so its link opens nothing. In Reputation > Settings > Review link, publish it or add a custom link.")
    } else {
        None
    })
}

async fn connected_source(db: &Db, place: &Place, id: &str) -> Result<String, Error> {
    let source = load_row(db, place, &SOURCE, id, false).await?;
    match source {
        Some(source) if field(&source, "status").as_str() == Some("connected") => Ok(id_of(&source)),
        _ => Err(invalid("sourceId", "Not a connected review site of this Sub-account.").into()),
    }
}

pub async fn day_of(db: &Db, place: &Place, at: &Value) -> Result<String, Error> {
    let at = iso_or_null(at).and_then(|at| madops_base::js::date_parse(&at)).unwrap_or(0);
    Ok(date_of(at, &place_zone(db, place).await?).into_string())
}

async fn never_went(ctx: &Ctx, db: &Db, place: &Place, request: &Row) -> Result<bool, Error> {
    let Some(message_id) = field(request, "message_id").as_str() else { return Ok(false) };
    let message = match ctx.tools().call(MESSAGE_READ, json!({ "id": message_id })).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(error) if error.code == ErrorCode::Internal => return Err(error.into()),
        CallResult::Err(_) => return Ok(false),
    };
    if !matches!(message.get("status").and_then(Value::as_str), Some("blocked" | "failed" | "cancelled")) {
        return Ok(false);
    }
    let detail = match message.get("statusDetail") {
        Some(Value::String(d)) if !d.is_empty() => d.clone(),
        _ => "Not sent: the message was stopped as it left.".into(),
    };
    change_row(ctx, db, place, &REQUEST, request, &obj(vec![("status", json!("blocked")), ("status_detail", json!(js_slice(&detail, 0, Some(1_000)))), ("next_repeat_at", Value::Null)]), false).await?;
    let contact = z::value_string(field(request, "contact_id"));
    let mut event = BusinessEventInput::new(
        "reputation.review-request.blocked",
        obj(vec![("requestId", json!(id_of(request))), ("contactId", json!(contact)), ("channel", json!(z::value_string(field(request, "channel")))), ("sourceId", field(request, "source_id").clone())]),
    );
    event.record_kind = Some("contact".into());
    event.record_id = Some(contact);
    ctx.activity.event(event);
    Ok(true)
}

async fn skip_reason(ctx: &Ctx, db: &Db, place: &Place, contact_id: &str, cooldown_days: f64, order: Option<&Value>) -> Result<Option<String>, Error> {
    let mut params = place_params(place);
    params.push(Param::from(contact_id));
    if let Some(order) = order {
        if number(&order["unreviewed"]) == 0.0 {
            return Ok(Some("Already reviewed everything this order bought.".into()));
        }
    } else {
        let reviewed = db
            .query("SELECT left_at FROM reviews WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND deleted_at IS NULL ORDER BY left_at DESC LIMIT 1", &params)
            .await?
            .first()
            .map(row_of);
        if let Some(reviewed) = reviewed {
            return Ok(Some(format!("Already left a review (on {}).", day_of(db, place, field(&reviewed, "left_at")).await?)));
        }
    }
    if cooldown_days <= 0.0 {
        return Ok(None);
    }
    let asked = rows_of(&db.query("SELECT * FROM review_requests WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND status = 'sent' ORDER BY sent_at DESC FOR UPDATE", &params).await?);
    for last in &asked {
        let at = iso_or_null(field(last, "sent_at")).and_then(|at| madops_base::js::date_parse(&at)).unwrap_or(0);
        if ((ctx.now() - at) as f64) >= cooldown_days * 86_400_000.0 {
            break;
        }
        if !never_went(ctx, db, place, last).await? {
            return Ok(Some(format!(
                "Asked for a review in the last {} days (last asked on {}).",
                madops_base::json::stringify(&js_number_value(cooldown_days)),
                day_of(db, place, field(last, "sent_at")).await?
            )));
        }
    }
    Ok(None)
}

async fn order_link(ctx: &Ctx, order_id: &str) -> Result<Value, Error> {
    match ctx.tools().call(ORDER_LINK, json!({ "orderId": order_id })).await? {
        CallResult::Ok { data, .. } => Ok(data),
        CallResult::Err(error) if error.code == ErrorCode::NotFound => Err(invalid("orderId", "Not an order of this Sub-account.").into()),
        CallResult::Err(error) => Err(error.into()),
    }
}

fn words_for(settings: &Settings, channel: &str, given: Option<&str>, order: bool) -> (String, String) {
    if order {
        return (given.unwrap_or(DEFAULT_ORDER_MESSAGE).to_owned(), DEFAULT_ORDER_SUBJECT.to_owned());
    }
    let template = live_template(&settings.channel(channel));
    let words = given
        .map(str::to_owned)
        .or_else(|| template.as_ref().and_then(|t| t["body"].as_str().map(str::to_owned)))
        .or_else(|| settings.message.clone())
        .filter(|words| words != DEFAULT_BEFORE)
        .unwrap_or_else(|| DEFAULT_MESSAGE.to_owned());
    let subject = template
        .as_ref()
        .and_then(|t| t["subject"].as_str().map(str::to_owned))
        .or_else(|| settings.subject.clone())
        .unwrap_or_else(|| DEFAULT_SUBJECT.to_owned());
    (words, subject)
}

pub async fn in_language(ctx: &Ctx, language: &str, contact_id: &str, text: String) -> Result<String, Error> {
    let key = match text.as_str() {
        _ if language == "en" => return Ok(text),
        DEFAULT_SUBJECT => return Ok(words::words(language, "server.review.askSubject", &[])),
        DEFAULT_ORDER_SUBJECT => return Ok(words::words(language, "server.review.askOrderSubject", &[])),
        DEFAULT_TESTIMONIAL_SUBJECT => return Ok(words::words(language, "server.review.askVideoSubject", &[])),
        DEFAULT_MESSAGE => "server.review.ask",
        DEFAULT_ORDER_MESSAGE => "server.review.askOrder",
        DEFAULT_TESTIMONIAL_MESSAGE => "server.review.askVideo",
        _ => return Ok(text),
    };
    const NAME: &str = "{{contact.first_name}}";
    let named = contact_values(ctx, contact_id, NAME).await?("contact.first_name", None).is_some_and(|name| !name.trim().is_empty());
    let key = if named { key.to_owned() } else { format!("{key}NoName") };
    Ok(words::words(language, &key, &[("name", NAME), ("business", "{{business.name}}"), ("link", "{{link}}")]))
}

pub async fn subject_of(ctx: &Ctx, language: &str, contact_id: &str, subject: String, body: &str) -> Result<String, Error> {
    let subject = in_language(ctx, language, contact_id, subject).await?;
    let fields = contact_values(ctx, contact_id, &subject).await?;
    let said = fill_whole_sentences(&subject, &|f: &str, spot: &MergeSpot| fields(f, Some(spot))).text;
    Ok(if said.trim().is_empty() { first_said(body, MergeGrammar::default()).unwrap_or_default() } else { said })
}

async fn body_of(ctx: &Ctx, contact_id: &str, words: &str, link: &str) -> Result<Result<Asked, ToolError>, Error> {
    Ok(asked_with(words, link, &contact_values(ctx, contact_id, words).await?))
}

pub async fn after_window(ctx: &Ctx, contact_id: &str, template: &Value, blanks: &Value, link: &str) -> Result<Map<String, Value>, Error> {
    let mut out = Map::new();
    let Some(template) = template.as_str() else { return Ok(out) };
    let fields = contact_values(ctx, contact_id, &blanks.to_string()).await?;
    let filled = |words: &str| fill_blank(words, fill_whole_sentences(words, &|f: &str, spot: &MergeSpot| if f == "link" { Some(link.to_owned()) } else { fields(f, Some(spot)) }).text);
    out.insert("fallbackTemplateId".into(), json!(template));
    out.insert("variables".into(), blanks.as_object().into_iter().flatten().map(|(name, words)| (name.clone(), json!(filled(words.as_str().unwrap_or_default())))).collect());
    Ok(out)
}

async fn ask_with(ctx: &Ctx, mut ask: Map<String, Value>, body: Result<Asked, ToolError>) -> Result<CallResult, Error> {
    match body {
        Ok(Asked { body, .. }) => {
            ask.insert("body".into(), json!(body));
            ctx.tools().call("conversations.send", Value::Object(ask)).await
        }
        Err(held) => Ok(CallResult::Err(held)),
    }
}

pub struct Asked {
    pub body: String,
    pub without: Vec<String>,
}

pub fn asked_with(words: &str, link: &str, fields: &dyn Fn(&str, Option<&MergeSpot>) -> Option<String>) -> Result<Asked, ToolError> {
    let said = fill_whole_sentences(words, &|f: &str, spot: &MergeSpot| if f == "link" { Some(link.to_owned()) } else { fields(f, Some(spot)) });
    if said.held {
        return Err(invalid("message", empty_merge_fields_words(&said.without)));
    }
    Ok(Asked { body: if said.text.contains(link) { said.text } else { format!("{} {link}", said.text).trim_start().to_owned() }, without: said.without })
}

fn raise_without(ctx: &Ctx, message: &Value, blocked: bool, without: &[String]) {
    if ctx.tenant.principal.kind == PrincipalKind::Workflow {
        return;
    }
    let fields = if blocked { fields_said_empty(message["statusDetail"].as_str().unwrap_or("")) } else { without.to_vec() };
    for field in fields {
        let mut item = without_item("Review requests", &field, blocked);
        item["key"] = json!(format!("review-request-without:{}{field}", if blocked { "held:" } else { "" }));
        item["kind"] = json!("review-request-without");
        item["fix"] = json!({ "label": "Add a fallback", "tool": null, "input": null, "url": fix_page(ctx.tenant.sub_account_id.as_deref(), "reputation/settings") });
        item["right"] = json!({ "module": "reputation", "action": "manage-settings" });
        ctx.activity.event(BusinessEventInput::new("reputation.review-request.went-without", obj(vec![("attention", item)])));
    }
}

pub fn sender_of(channel: &str, settings: &Value) -> Map<String, Value> {
    let mut out = Map::new();
    let Some(sender) = settings["sender"].as_str() else { return out };
    if channel == "email" {
        out.insert("from".into(), json!(sender));
        if let Some(name) = settings["senderName"].as_str() {
            out.insert("fromName".into(), json!(name));
        }
    } else {
        out.insert("channelAccountId".into(), json!(sender));
    }
    out
}

async fn plan_repeat(db: &Db, ctx: &Ctx, request_id: &str, repeats: f64, settings: &Value, from: i64) -> Result<Option<String>, Error> {
    let every = number(&settings["repeat"]["every"]);
    if every <= 0.0 || repeats >= number(&settings["maxRetries"]) {
        return Ok(None);
    }
    let at = from + wait_ms(&json!({ "value": settings["repeat"]["every"], "unit": settings["repeat"]["unit"] }));
    schedule_event(
        db,
        &ScheduledEventInput {
            data: Some(obj(vec![("requestId", json!(request_id))])),
            now: Some(ctx.now()),
            tool: Some(REPEAT_TOOL.into()),
            ..ScheduledEventInput::new(repeat_key(request_id), "review-requests.repeat-due", at)
        },
    )
    .await?;
    Ok(Some(madops_base::json::iso_ms(at)))
}

fn random_slug() -> String {
    madops_base::identity::crypto::random_bytes(12).iter().map(|b| format!("{b:02x}")).collect()
}

fn due_while_order(ask: &mut Map<String, Value>, order_id: Option<&str>) {
    if let Some(order_id) = order_id {
        ask.insert("stillDue".into(), json!({ "tool": ORDER_DUE, "input": { "orderId": order_id } }));
    }
}

async fn review_requests_send(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let settings = settings_of(db, &place).await?;
    let contact_id = text(&input["contactId"]);
    hold_records(db, &place, std::slice::from_ref(&contact_id)).await?;
    let contact = visible_record(&ctx, &place, &contact_id, VisibleOptions { lock: false, trash: false }).await?;
    if contact.kind != "contact" {
        return Err(ToolError::not_found("Not found.").into());
    }
    let asked: Vec<String> = match input.get("channels") {
        Some(list) => str_list(list),
        None => vec![input.get("channel").and_then(Value::as_str).map_or_else(|| settings.channel.clone(), str::to_owned)],
    };
    let mut channels: Vec<String> = Vec::new();
    for c in asked {
        if !channels.contains(&c) {
            channels.push(c);
        }
    }
    let off: Vec<&String> = channels.iter().filter(|c| settings.channel(c)["enabled"].as_bool() != Some(true)).collect();
    if !off.is_empty() {
        let names: Vec<&str> = off.iter().map(|c| channel_words(c)).collect();
        return Err(ToolError::invalid(format!("{} review requests are turned off; turn them on in Reputation's settings.", names.join(" and ")))
            .with_field(if input.get("channels").is_none() { "channel" } else { "channels" }, "Turned off in the settings.")
            .setup_problem()
            .into());
    }
    let order_id = input.get("orderId").and_then(Value::as_str);
    let collector_id = input.get("collectorId").and_then(Value::as_str);
    let source_id = input.get("sourceId").and_then(Value::as_str);
    if order_id.is_some() && (collector_id.is_some() || source_id.is_some()) {
        return Err(invalid("orderId", "A request about an order links to its review form, never a review site or a video collector.").into());
    }
    let order = match order_id {
        None => None,
        Some(id) => Some(order_link(&ctx, id).await?),
    };
    if let Some(order) = &order
        && text(&order["contactId"]) != contact_id
    {
        return Err(invalid("orderId", "This order is not this Contact's.").into());
    }
    let outside: Option<String> = match (&order, collector_id) {
        (Some(order), _) => Some(text(&order["url"])),
        (None, Some(collector)) => Some(collector_link(&ctx, collector).await?),
        (None, None) => settings.custom_link.clone(),
    };
    let favoured = match (&order, source_id) {
        (Some(_), _) => None,
        (None, Some(source)) => Some(connected_source(db, &place, source).await?),
        (None, None) => next_site(db, &place, Some(&settings)).await?,
    };
    if outside.is_none()
        && let Some(problem) = page_problem(db, &place).await?
    {
        return Err(invalid("sourceId", problem).setup_problem().into());
    }
    if input.get("override").and_then(Value::as_bool) != Some(true) {
        let why = skip_reason(&ctx, db, &place, &contact_id, settings.cooldown_days, order.as_ref()).await?;
        if let Some(why) = why {
            let skipped = json!({ "status": "skipped", "statusDetail": why, "request": null, "sends": [] });
            return Ok(if ctx.activity.recorded() { skipped } else { kept(&ctx, skipped) });
        }
    }
    let purpose = input.get("purpose").and_then(Value::as_str).unwrap_or("marketing").to_owned();
    let language = place_language(db, &place).await?;
    let mut sends: Vec<Value> = Vec::new();
    let mut lacked: Vec<String> = Vec::new();
    for channel in &channels {
        let channel_settings = settings.channel(channel);
        let slug = random_slug();
        let link = match &outside {
            None => page_link(&ctx, db, &place, Some(&slug)).await?,
            Some(outside) if order.is_some() || collector_id.is_some() => outside.clone(),
            Some(_) => tracked_link(&ctx, &slug).await?,
        };
        let (words, subject) = words_for(&settings, channel, input.get("message").and_then(Value::as_str), order.is_some());
        let body = body_of(&ctx, &contact_id, &in_language(&ctx, language, &contact_id, words.clone()).await?, &link).await?;
        let delay = wait_ms(&channel_settings["delay"]);
        let at = ctx.now() + delay;
        let mut ask = obj(vec![("contactId", json!(contact_id)), ("channel", json!(channel)), ("purpose", json!(purpose))]);
        if channel == "email" {
            ask.insert("subject".into(), json!(subject_of(&ctx, language, &contact_id, subject, body.as_ref().map_or("", |asked| &asked.body)).await?));
            ask.insert("system".into(), json!({ "lang": language, "action": { "label": words::words(language, "server.review.askAction", &[]), "url": link } }));
        }
        ask.extend(sender_of(channel, &channel_settings));
        ask.extend(after_window(&ctx, &contact_id, &channel_settings["fallbackTemplateId"], &channel_settings["variables"], &link).await?);
        if delay > 0 {
            ask.insert("scheduledAt".into(), json!(madops_base::json::iso_ms(at)));
        }
        due_while_order(&mut ask, order_id);
        if let Some(bulk) = input.get("bulkJobId") {
            ask.insert("bulkJobId".into(), bulk.clone());
        }
        let without = body.as_ref().map(|asked| asked.without.clone()).unwrap_or_default();
        let message = match ask_with(&ctx, ask, body).await? {
            CallResult::Ok { data, .. } => data,
            CallResult::Err(error) if channels.len() == 1 || matches!(error.code, ErrorCode::ApprovalRequired | ErrorCode::QuotaExceeded | ErrorCode::Internal) => return Err(error.into()),
            CallResult::Err(error) => json!({ "id": null, "status": "blocked", "statusDetail": error.message }),
        };
        let blocked = matches!(message["status"].as_str(), Some("blocked" | "failed"));
        raise_without(&ctx, &message, blocked, &without);
        lacked.extend(if blocked { Vec::new() } else { without });
        let id = madops_base::ids::new_id();
        let next = if blocked { None } else { plan_repeat(db, &ctx, &id, 0.0, &channel_settings, at).await? };
        let only_site = !blocked
            && outside.is_none()
            && (source_id.is_some() || (!settings.balancing && settings.primary_source_id.is_some() && favoured == settings.primary_source_id));
        let row = insert_row(
            db,
            &place,
            &REQUEST,
            &obj(vec![
                ("id", json!(id)),
                ("contact_id", json!(contact_id)),
                ("source_id", if blocked || outside.is_some() { Value::Null } else { json!(favoured) }),
                ("channel", json!(channel)),
                ("status", json!(if blocked { "blocked" } else { "sent" })),
                ("status_detail", if blocked { message["statusDetail"].clone() } else { Value::Null }),
                ("message_id", message["id"].clone()),
                ("slug", json!(slug)),
                ("requested_by", json!(principal_of(&ctx))),
                ("sent_at", json!(madops_base::json::iso_ms(at))),
                ("link_url", if order.is_some() { Value::Null } else { json!(outside) }),
                ("only_site", json!(only_site)),
                ("collector_id", json!(collector_id)),
                ("order_id", json!(order_id)),
                ("words", json!(words)),
                ("purpose", json!(purpose)),
                ("next_repeat_at", json!(next)),
            ]),
        )
        .await?;
        log_change(&ctx, &REQUEST, None, &row);
        let mut event = BusinessEventInput::new(
            if blocked { "reputation.review-request.blocked" } else { "reputation.review-request.sent" },
            obj(vec![("requestId", json!(id_of(&row))), ("contactId", json!(contact_id)), ("channel", json!(channel)), ("sourceId", field(&row, "source_id").clone()), ("orderId", json!(order_id))]),
        );
        event.record_kind = Some("contact".into());
        event.record_id = Some(contact_id.clone());
        ctx.activity.event(event);
        let status_detail = if blocked { message["statusDetail"].clone() } else { Value::Null };
        let mut request = request_out(&row, Value::Null);
        request["link"] = json!(link_of(&ctx, db, &place, &row, false).await?);
        sends.push(json!({ "channel": channel, "status": if blocked { "blocked" } else { "sent" }, "statusDetail": status_detail, "request": request }));
    }
    let any_sent = sends.iter().any(|s| s["status"] == "sent");
    let first = sends.first().cloned();
    let mut out = json!({
        "status": if any_sent { "sent" } else { "blocked" },
        "statusDetail": if any_sent { Value::Null } else { first.as_ref().map_or(Value::Null, |f| f["statusDetail"].clone()) },
        "request": first.as_ref().map_or(Value::Null, |f| f["request"].clone()),
        "sends": sends,
    });
    if !lacked.is_empty() {
        out["without"] = json!(lacked);
    }
    Ok(out)
}

async fn review_requests_repeat(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let event: DueEvent = serde_json::from_value(input).map_err(|e| Error::other(e.to_string()))?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let none = json!({ "requestId": null, "status": "stopped" });
    if !take_due(db, &event.event_id).await? {
        return Ok(kept(&ctx, none));
    }
    let id = match event.data.get("requestId") {
        Some(v @ Value::String(s)) if ID.parse(v).is_ok() => s.clone(),
        _ => return Ok(kept(&ctx, none)),
    };
    let before = take_again(
        db,
        "This request's Contact is being merged. The reminder is tried again.",
        || {
            let (place, id) = (place.clone(), id.clone());
            async move {
                let Some(seen) = load_row(db, &place, &REQUEST, &id, false).await? else { return Ok(Taken::Done(None)) };
                hold_records(db, &place, &[z::value_string(field(&seen, "contact_id"))]).await?;
                let Some(locked) = load_row(db, &place, &REQUEST, &id, true).await? else { return Ok(Taken::Done(None)) };
                Ok(if field(&locked, "contact_id") == field(&seen, "contact_id") { Taken::Done(Some(locked)) } else { Taken::MovedSince })
            }
        },
        None,
    )
    .await?;
    let Some(before) = before else { return Ok(kept(&ctx, none)) };
    if field(&before, "status").as_str() == Some("sent") && never_went(&ctx, db, &place, &before).await? {
        return Ok(json!({ "requestId": id_of(&before), "status": "stopped" }));
    }
    let settings = settings_of(db, &place).await?;
    let channel = text(field(&before, "channel"));
    let channel_settings = settings.channel(&channel);
    let done = field(&before, "status").as_str() != Some("sent") || !field(&before, "clicked_at").is_null() || !field(&before, "review_id").is_null() || !field(&before, "feedback_at").is_null();
    let order_id = field(&before, "order_id").as_str().map(str::to_owned);
    let contact_id = z::value_string(field(&before, "contact_id"));
    let reviewed = match &order_id {
        Some(order_id) => match ctx.tools().call(ORDER_LINK, json!({ "orderId": order_id })).await? {
            CallResult::Ok { data, .. } => number(&data["unreviewed"]) == 0.0,
            CallResult::Err(_) => true,
        },
        None => {
            let mut params = place_params(&place);
            params.push(Param::from(contact_id.as_str()));
            !db.query("SELECT id FROM reviews WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND deleted_at IS NULL LIMIT 1", &params).await?.is_empty()
        }
    };
    let dead_link = match field(&before, "collector_id").as_str() {
        Some(collector) => match collector_link(&ctx, collector).await {
            Ok(_) => false,
            Err(Error::Tool(_)) => true,
            Err(error) => return Err(error),
        },
        None => order_id.is_none() && field(&before, "link_url").is_null() && page_problem(db, &place).await?.is_some(),
    };
    let repeats = number(field(&before, "repeats"));
    if done
        || reviewed
        || dead_link
        || event.missed == Some(true)
        || channel_settings["enabled"].as_bool() != Some(true)
        || repeats >= number(&channel_settings["maxRetries"])
        || number(&channel_settings["repeat"]["every"]) <= 0.0
    {
        if field(&before, "next_repeat_at").is_null() {
            return Ok(kept(&ctx, json!({ "requestId": id_of(&before), "status": "stopped" })));
        }
        change_row(&ctx, db, &place, &REQUEST, &before, &obj(vec![("next_repeat_at", Value::Null)]), false).await?;
        return Ok(json!({ "requestId": id_of(&before), "status": "stopped" }));
    }
    let link = link_of(&ctx, db, &place, &before, true).await?;
    let (words, subject) = words_for(&settings, &channel, field(&before, "words").as_str(), order_id.is_some());
    let language = place_language(db, &place).await?;
    let body = body_of(&ctx, &contact_id, &in_language(&ctx, language, &contact_id, words).await?, &link).await?;
    let mut ask = obj(vec![
        ("contactId", json!(contact_id)),
        ("channel", json!(channel)),
        ("purpose", json!(field(&before, "purpose").as_str().unwrap_or("marketing"))),
    ]);
    if channel == "email" {
        ask.insert("subject".into(), json!(subject_of(&ctx, language, &contact_id, subject, body.as_ref().map_or("", |asked| &asked.body)).await?));
        ask.insert("system".into(), json!({ "lang": language, "action": { "label": words::words(language, "server.review.askAction", &[]), "url": link } }));
    }
    ask.extend(sender_of(&channel, &channel_settings));
    ask.extend(after_window(&ctx, &contact_id, &channel_settings["fallbackTemplateId"], &channel_settings["variables"], &link).await?);
    due_while_order(&mut ask, order_id.as_deref());
    let without = body.as_ref().map(|asked| asked.without.clone()).unwrap_or_default();
    let message = match ask_with(&ctx, ask, body).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(error) if error.code == ErrorCode::Internal => return Err(error.into()),
        CallResult::Err(error) => json!({ "status": "blocked", "statusDetail": error.message }),
    };
    let blocked = matches!(message["status"].as_str(), Some("blocked" | "failed"));
    raise_without(&ctx, &message, blocked, &without);
    let counted = repeats + 1.0;
    let next = if blocked { None } else { plan_repeat(db, &ctx, &id_of(&before), counted, &channel_settings, ctx.now()).await? };
    change_row(&ctx, db, &place, &REQUEST, &before, &obj(vec![("repeats", js_number_value(counted)), ("next_repeat_at", json!(next))]), false).await?;
    let mut event = BusinessEventInput::new(
        "reputation.review-request.repeated",
        obj(vec![("requestId", json!(id_of(&before))), ("channel", json!(channel)), ("repeats", js_number_value(counted)), ("blocked", json!(blocked))]),
    );
    event.record_kind = Some("contact".into());
    event.record_id = Some(contact_id);
    ctx.activity.event(event);
    Ok(json!({ "requestId": id_of(&before), "status": if blocked { "blocked" } else { "sent" } }))
}

async fn review_requests_message_status(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let record_id = input.get("recordId").and_then(Value::as_str);
    let Some(record_id) = record_id.filter(|_| input.get("recordKind").and_then(Value::as_str) == Some("contact")) else {
        return Ok(kept(&ctx, json!({ "blocked": 0 })));
    };
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mut params = place_params(&place);
    params.push(Param::from(record_id));
    let waiting = rows_of(
        &db.query(
            "SELECT * FROM review_requests WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND status = 'sent' AND message_id IS NOT NULL
            AND sent_at > now() - interval '30 days' ORDER BY sent_at DESC LIMIT 20 FOR UPDATE",
            &params,
        )
        .await?,
    );
    let mut blocked = 0;
    for request in &waiting {
        if never_went(&ctx, db, &place, request).await? {
            blocked += 1;
        }
    }
    Ok(if blocked == 0 { kept(&ctx, json!({ "blocked": blocked })) } else { json!({ "blocked": blocked }) })
}

async fn review_requests_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let from = input.get("from").and_then(Value::as_str);
    let to = input.get("to").and_then(Value::as_str);
    if let (Some(from), Some(to)) = (from, to)
        && madops_base::js::date_parse(to) < madops_base::js::date_parse(from)
    {
        return Err(invalid("to", "The period ends before it starts.").into());
    }
    let limit = input.get("limit").and_then(Value::as_f64).unwrap_or(50.0) as i64;
    let mut keyed = input.as_object().cloned().unwrap_or_default();
    keyed.remove("cursor");
    keyed.remove("limit");
    let key = list_key(&json!(["review-requests", keyed]));
    let offset = match input.get("cursor").and_then(Value::as_str) {
        None => 0,
        Some(cursor) => read_cursor(cursor, &key)?,
    };
    let mut params = place_params(&place);
    let mut wheres: Vec<String> = vec!["q.sub_account_id = $1".into(), "q.account_id = $2".into()];
    let add = |params: &mut Vec<Param>, wheres: &mut Vec<String>, sql: &str, value: Param| {
        params.push(value);
        wheres.push(sql.replace('?', &format!("${}", params.len())));
    };
    for (key, column) in [("contactId", "q.contact_id = ?"), ("status", "q.status = ?"), ("channel", "q.channel = ?")] {
        if let Some(v) = input.get(key).and_then(Value::as_str) {
            add(&mut params, &mut wheres, column, Param::from(v));
        }
    }
    match input.get("progress").and_then(Value::as_str) {
        Some("waiting") => wheres.push("q.clicked_at IS NULL AND q.review_id IS NULL AND q.feedback_at IS NULL".into()),
        Some("opened") => wheres.push("q.opened_at IS NOT NULL AND q.clicked_at IS NULL AND q.review_id IS NULL AND q.feedback_at IS NULL".into()),
        Some("feedback") => wheres.push("q.feedback_at IS NOT NULL AND q.review_id IS NULL".into()),
        Some("clicked") => wheres.push("q.clicked_at IS NOT NULL AND q.review_id IS NULL".into()),
        Some("reviewed") => wheres.push("q.review_id IS NOT NULL".into()),
        _ => {}
    }
    if let Some(from) = from {
        add(&mut params, &mut wheres, "q.sent_at >= ?::timestamptz", Param::from(from));
    }
    if let Some(to) = to {
        add(&mut params, &mut wheres, "q.sent_at < ?::timestamptz", Param::from(to));
    }
    if let Some(reminders) = input.get("reminders").and_then(Value::as_bool) {
        wheres.push(if reminders { "q.next_repeat_at IS NOT NULL".into() } else { "q.next_repeat_at IS NULL".into() });
    }
    if let Some(query) = input.get("query").and_then(Value::as_str).filter(|q| !q.is_empty()) {
        let by: &[&str] = if reads_contacts(&ctx, &place).await? { &["firstName", "lastName", "email", "phone"] } else { &["firstName", "lastName"] };
        let any: Vec<Value> = by.iter().map(|f| json!({ "field": f, "op": "contains", "value": query })).collect();
        let found = ctx.tools().call("contacts.list", json!({ "filter": { "any": any }, "limit": 500 })).await?.into_result()?;
        let ids: Vec<String> = found["contacts"].as_array().into_iter().flatten().map(|c| text(&c["id"])).collect();
        add(&mut params, &mut wheres, "q.contact_id = ANY (?::uuid[])", Param::array(&ids));
    }
    let candidates = rows_of(&db.query(&format!("SELECT DISTINCT q.contact_id FROM review_requests q WHERE {}", wheres.join(" AND ")), &params).await?);
    let candidate_ids: Vec<String> = candidates.iter().map(|r| z::value_string(field(r, "contact_id"))).collect();
    let hidden = madops_base::record::asked::unseen_ids(&ctx, &place, &candidate_ids).await?;
    if !hidden.is_empty() {
        let hidden: Vec<String> = hidden.into_iter().collect();
        add(&mut params, &mut wheres, "NOT (q.contact_id = ANY (?::uuid[]))", Param::array(&hidden));
    }
    params.push(Param::from(limit));
    params.push(Param::from(offset));
    let found = rows_of(
        &db.query(
            &format!(
                "SELECT q.*, count(*) OVER () AS total FROM review_requests q WHERE {} ORDER BY q.sent_at DESC, q.id DESC LIMIT ${} OFFSET ${}",
                wheres.join(" AND "),
                params.len() - 1,
                params.len()
            ),
            &params,
        )
        .await?,
    );
    let count = found.first().map_or(0.0, |r| number(field(r, "total")));
    let mut contact_ids: Vec<String> = Vec::new();
    for r in &found {
        let id = z::value_string(field(r, "contact_id"));
        if !contact_ids.contains(&id) {
            contact_ids.push(id);
        }
    }
    let names = names_shown(&ctx, &place, &contact_ids).await?;
    let mut contacts: Map<String, Value> = Map::new();
    if !contact_ids.is_empty() && reads_contacts(&ctx, &place).await? {
        let data = ctx.tools().call("contacts.list", json!({ "ids": contact_ids, "count": false })).await?.into_result()?;
        contacts.extend(data["contacts"].as_array().into_iter().flatten().map(|c| (text(&c["id"]), c.clone())));
    }
    let mut people: Map<String, Value> = Map::new();
    for id in &contact_ids {
        let c = contacts.get(id).unwrap_or(&Value::Null);
        people.insert(
            id.clone(),
            json!({ "name": names.get(id), "email": c.get("email").and_then(Value::as_str), "phone": c.get("phone").and_then(Value::as_str) }),
        );
    }
    let mut out = Vec::new();
    for r in &found {
        let person = people.get(&z::value_string(field(r, "contact_id"))).cloned().unwrap_or(Value::Null);
        out.push(request_out(r, person));
    }
    let next = offset + found.len() as i64;
    Ok(json!({ "requests": out, "count": js_number_value(count), "cursor": if (next as f64) < count { Some(write_cursor(next, &key)) } else { None } }))
}

fn web_link(raw: &str) -> Result<String, Error> {
    match madops_base::front::start::whatwg_url(raw) {
        Some(url) if url.protocol == "https:" => Ok(url.href),
        _ => Err(invalid("customLink", "Give a web address starting with https://.").into()),
    }
}

pub async fn channel_from(ctx: &Ctx, name: &str, current: &Value, given: &Value) -> Result<Value, Error> {
    let pick = |key: &str| given.get(key).cloned().unwrap_or_else(|| current[key].clone());
    let mut next = json!({
        "enabled": pick("enabled"),
        "delay": pick("delay"),
        "repeat": pick("repeat"),
        "maxRetries": pick("maxRetries"),
        "sender": pick("sender"),
        "senderName": pick("senderName"),
        "templates": current["templates"].clone(),
        "fallbackTemplateId": pick("fallbackTemplateId"),
        "variables": pick("variables"),
        "testimonialTemplateId": pick("testimonialTemplateId"),
        "testimonialVariables": pick("testimonialVariables"),
    });
    if let Some(sender) = given.get("sender").and_then(Value::as_str) {
        if name == "email" {
            if z::email().parse(&json!(sender)).is_err() {
                return Err(invalid(&format!("{name}.sender"), "Give the email address requests come from.").into());
            }
        } else {
            let held: Vec<String> = match ctx.tools().call("channel-accounts.list", json!({ "channel": name })).await? {
                CallResult::Ok { data, .. } => data["channelAccounts"].as_array().into_iter().flatten().map(|a| text(&a["id"])).collect(),
                CallResult::Err(_) => Vec::new(),
            };
            if !held.iter().any(|a| a == sender) {
                return Err(invalid(&format!("{name}.sender"), format!("Not a {} Channel account of this Sub-account.", channel_words(name))).into());
            }
        }
    }
    if let Some(templates) = given.get("templates").and_then(Value::as_array) {
        if templates.iter().filter(|t| t["live"].as_bool() == Some(true)).count() > 1 {
            return Err(invalid(&format!("{name}.templates"), "Only one template can be live at a time: mark one template live.").into());
        }
        let live_at = templates.iter().position(|t| t["live"].as_bool() == Some(true)).unwrap_or(0);
        let held = current["templates"].as_array().cloned().unwrap_or_default();
        let mut ids: HashSet<String> = HashSet::new();
        let mut out = Vec::new();
        for (i, t) in templates.iter().enumerate() {
            let same = held.iter().find(|k| !ids.contains(&text(&k["id"])) && k["name"] == t["name"] && k["body"] == t["body"]);
            let id = match t.get("id").and_then(Value::as_str) {
                Some(id) if !ids.contains(id) => id.to_owned(),
                _ => same.map_or_else(madops_base::ids::new_id, |s| text(&s["id"])),
            };
            ids.insert(id.clone());
            out.push(json!({
                "id": id,
                "name": t["name"],
                "subject": if name == "email" { t.get("subject").cloned().unwrap_or(Value::Null) } else { Value::Null },
                "body": t["body"],
                "live": i == live_at,
            }));
        }
        next["templates"] = Value::Array(out);
    }
    Ok(next)
}

async fn settings_answer(db: &Db, place: &Place) -> Result<Value, Error> {
    let s = settings_of(db, place).await?;
    let sources = rows_of(
        &db.query("SELECT id, share FROM review_sources WHERE sub_account_id = $1 AND account_id = $2 AND status <> 'disconnected' ORDER BY connected_at, id", &place_params(place))
            .await?,
    );
    let shares: Map<String, Value> = sources.iter().map(|r| (id_of(r), js_number_value(number(field(r, "share"))))).collect();
    Ok(json!({
        "channel": s.channel,
        "message": s.message,
        "subject": s.subject,
        "cooldownDays": js_number_value(s.cooldown_days),
        "shares": shares,
        "notifyUserIds": s.notify_user_ids,
        "balancing": s.balancing,
        "primarySourceId": s.primary_source_id,
        "customLink": s.custom_link,
        "sms": s.channel("sms"),
        "email": s.channel("email"),
        "whatsapp": s.channel("whatsapp"),
    }))
}

async fn settings_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mut changed_any = false;
    if let Some(ids) = input.get("notifyUserIds").and_then(Value::as_array) {
        for (i, user) in ids.iter().enumerate() {
            if let CallResult::Err(_) = ctx.tools().call("users.get", json!({ "id": user })).await? {
                return Err(invalid(&format!("notifyUserIds.{i}"), "Not a User of this Sub-account.").into());
            }
        }
    }
    let row = load_settings_row(db, &place, true).await?;
    let current = settings_from(row.as_ref());
    let mut values = Row::new();
    for (key, column) in [("channel", "request_channel"), ("message", "request_message"), ("subject", "request_subject"), ("cooldownDays", "cooldown_days")] {
        if let Some(v) = input.get(key) {
            values.insert(column.into(), v.clone());
        }
    }
    if let Some(ids) = input.get("notifyUserIds") {
        let mut list: Vec<String> = Vec::new();
        for id in str_list(ids) {
            if !list.contains(&id) {
                list.push(id);
            }
        }
        list.sort();
        values.insert("notify_user_ids".into(), json!(list));
    }
    if let Some(v) = input.get("balancing") {
        values.insert("balancing".into(), v.clone());
    }
    if let Some(primary) = input.get("primarySourceId") {
        if let Some(id) = primary.as_str() {
            let source = load_row(db, &place, &SOURCE, id, false).await?;
            if source.as_ref().is_none_or(|s| field(s, "status").as_str() == Some("disconnected")) {
                return Err(invalid("primarySourceId", "Not a connected review site of this Sub-account.").into());
            }
        }
        values.insert("primary_source_id".into(), primary.clone());
    }
    if let Some(link) = input.get("customLink") {
        let kept_link = match link.as_str() {
            None | Some("") => Value::Null,
            Some(raw) => json!(web_link(raw)?),
        };
        values.insert("custom_link".into(), kept_link);
    }
    let mut channels = current.channels.clone();
    let mut channels_changed = false;
    for name in ["sms", "email", "whatsapp"] {
        let Some(given) = input.get(name) else { continue };
        let next = channel_from(&ctx, name, &current.channel(name), given).await?;
        channels.insert(name.into(), next);
        channels_changed = true;
    }
    if channels_changed {
        values.insert("request_channels".into(), Value::Object(channels));
    }
    if !values.is_empty() {
        match &row {
            None => {
                let mut with_id = obj(vec![("id", json!(madops_base::ids::new_id()))]);
                with_id.extend(values);
                let made = insert_unless_default(db, &place, &SETTINGS, &with_id, |r| settings_json(&settings_from(r))).await?;
                if let Some(made) = &made {
                    log_change(&ctx, &SETTINGS, None, made);
                }
                changed_any = made.is_some();
            }
            Some(row) => {
                changed_any = change_row(&ctx, db, &place, &SETTINGS, row, &values, false).await?.1 || changed_any;
            }
        }
    }
    if let Some(shares) = input.get("shares").and_then(Value::as_object) {
        for (id, share) in shares {
            let Some(source) = load_row(db, &place, &SOURCE, id, true).await? else {
                return Err(invalid(&format!("shares.{id}"), "Not a review site of this Sub-account.").into());
            };
            let (_, changed) = change_row(&ctx, db, &place, &SOURCE, &source, &obj(vec![("share", share.clone())]), false).await?;
            changed_any = changed || changed_any;
        }
    }
    let out = settings_answer(db, &place).await?;
    Ok(if changed_any { out } else { kept(&ctx, out) })
}

async fn settings_get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let (db, place) = (db_of(&ctx)?, place_of(&ctx.tenant)?);
    let mut out = settings_answer(db, &place).await?;
    out["linkProblem"] = if out["customLink"].is_null() { json!(page_problem(db, &place).await?) } else { Value::Null };
    Ok(out)
}

pub async fn contact_values(ctx: &Ctx, contact_id: &str, words: &str) -> Result<Box<dyn Fn(&str, Option<&MergeSpot>) -> Option<String> + Send + Sync>, Error> {
    let used = merge_fields_in(words);
    let custom = custom_values_for(ctx, &used).await?;
    let mut contact = match ctx.tools().call("contacts.get", json!({ "id": contact_id })).await? {
        CallResult::Ok { data: data @ Value::Object(_), .. } => Some(data),
        _ => None,
    };
    let said = MergeWords::for_contact(db_of(ctx)?, &place_of(&ctx.tenant)?, &used, contact.as_mut()).await?;
    Ok(Box::new(move |f, spot| custom(f, spot).or_else(|| contact.as_ref().and_then(|c| contact_merge_text(Some(c), f, spot, said.as_ref()).flatten()))))
}

pub fn request_tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "review-requests.send",
            title: "Ask a Contact for a review",
            description: "Sends a Contact a review request by SMS, email or WhatsApp (channels for several at once, one message each) with a tracked link to the review page, through conversations.send (consent is checked as for any marketing message; a send it stops is recorded blocked with why). Each Channel's settings give its words (the live template), sender, delay and reminders, and a Channel turned off there is refused. A Contact asked in the last 30 days (the settings' days), or who already left a review, is skipped with the reason and nothing is sent, unless override is true. sourceId favours one review site in the link; collectorId sends a video collector's link instead; orderId asks the Contact to review what that order of theirs bought, the link opening its review form (payments.product-reviews.link), skipped once they reviewed all of it.",
            input: z::object([("contactId", ID.clone()), ("channel", request_channel().optional()), ("channels", z::array(request_channel()).min(1).max(3).optional().describe("Several Channels at once: one message (and one request) on each.")), ("override", z::boolean().optional().describe("Ask even though the Contact was asked recently or already left a review.")), ("message", z::string().trim().min(1).max(1600).optional().describe("The words, instead of the Channel's live template; {{link}} is the review link, added at the end when left out.")), ("purpose", z::union(vec![z::literal(json!("marketing")), z::string().regex("^informational:[a-z0-9-]+$", None)]).optional()), ("sourceId", ID.clone().optional().describe("The review site the link favours, instead of the settings' choice.")), ("collectorId", ID.clone().optional().describe("A video collector whose link goes instead of the review page's.")), ("orderId", ID.clone().optional().describe("A store order of the Contact's: the link opens its review form, to review what it bought, instead of the review page.")), ("bulkJobId", ID.clone().optional().describe("The bulk run this request is part of (records.bulk.start's review-request action): a Wallet or spending cap that cannot cover it refuses it (quota_exceeded), so the run waits with this Contact not yet asked."))]),
            output: z::object([("status", z::enumeration(&["sent", "blocked", "skipped"])), ("statusDetail", z::string().nullable()), ("request", z::object([("id", ID.clone()), ("contactId", ID.clone()), ("sourceId", ID.clone().nullable()), ("channel", request_channel()), ("status", z::enumeration(&["sent", "blocked"])), ("statusDetail", z::string().nullable()), ("messageId", ID.clone().nullable()), ("link", bearer_text(z::string())), ("sentAt", instant()), ("openedAt", instant().nullable()), ("clickedAt", instant().nullable()), ("clickedSourceId", ID.clone().nullable()), ("feedbackAt", instant().nullable()), ("reviewId", ID.clone().nullable()), ("collectorId", ID.clone().nullable()), ("orderId", ID.clone().nullable()), ("repeats", z::number().int()), ("nextRepeatAt", instant().nullable()), ("contact", z::object([("name", z::string().nullable()), ("email", z::string().nullable()), ("phone", z::string().nullable())]).nullable())]).nullable()), ("sends", z::array(z::object([("channel", request_channel()), ("status", z::enumeration(&["sent", "blocked"])), ("statusDetail", z::string().nullable()), ("request", z::object([("id", ID.clone()), ("contactId", ID.clone()), ("sourceId", ID.clone().nullable()), ("channel", request_channel()), ("status", z::enumeration(&["sent", "blocked"])), ("statusDetail", z::string().nullable()), ("messageId", ID.clone().nullable()), ("link", bearer_text(z::string())), ("sentAt", instant()), ("openedAt", instant().nullable()), ("clickedAt", instant().nullable()), ("clickedSourceId", ID.clone().nullable()), ("feedbackAt", instant().nullable()), ("reviewId", ID.clone().nullable()), ("collectorId", ID.clone().nullable()), ("orderId", ID.clone().nullable()), ("repeats", z::number().int()), ("nextRepeatAt", instant().nullable()), ("contact", z::object([("name", z::string().nullable()), ("email", z::string().nullable()), ("phone", z::string().nullable())]).nullable())]))]))), ("without", z::array(z::string()).optional().describe("Merge fields it went without: no value, and no fallback."))]),
            not_shown_once: vec!["request.link", "sends.request.link"],
            tables: vec!["review_requests"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A message that went cannot be taken back."),
            consent: true,
            permission: Permission { module: "reputation", action: RoleAction::Send },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A message to one Contact.") },
            examples: vec![json!({ "contactId": EXAMPLE_ID }), json!({ "contactId": EXAMPLE_ID, "channel": "email", "override": true }), json!({ "contactId": EXAMPLE_ID, "channels": ["sms", "email"] }), json!({ "contactId": EXAMPLE_ID, "orderId": EXAMPLE_ID, "channels": ["email"] })],
            includes: vec!["conversations.send", "conversations.messages.get", "contacts.get", "brands.theme.get", "payments.product-reviews.link", "custom-values.list", "phone-numbers.list"],
            handler: handler(review_requests_send),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "review-requests.repeat",
            title: "Send a review request again",
            description: "For the platform's timers only: a review request's next reminder on its Channel, as its settings say, until the Contact clicks the link, sends feedback or leaves a review, the link no longer opens, or the tries run out. It goes through conversations.send, so consent, the Send limit and the Wallet are that path's.",
            input: due_event(),
            output: z::object([("requestId", ID.clone().nullable()), ("status", z::enumeration(&["sent", "blocked", "stopped"]))]),
            tables: vec!["review_requests"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A message that went cannot be taken back."),
            principals: vec![PrincipalKind::System],
            permission: Permission { module: "reputation", action: RoleAction::Send },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A message to one Contact.") },
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": "review-requests.repeat-due", "recordKind": null, "recordId": null, "data": { "requestId": EXAMPLE_ID }, "activityId": null, "occurredAt": "2027-01-18T09:00:00.000Z" })],
            platform_calls: vec!["conversations.send", "conversations.messages.get", "contacts.get", "brands.theme.get", "payments.product-reviews.link", "custom-values.list", "phone-numbers.list"],
            handler: handler(review_requests_repeat),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "review-requests.message-status",
            title: "Follow a review request's message",
            description: "The platform's own job on each change of a Contact's message status: a review request to them recorded as sent whose message never went (blocked, failed or cancelled as it left, such as a delayed text after the person opted out) reads blocked with the message's reason, and its reminders stop.",
            input: z::object([("eventId", z::uuid()), ("type", z::string().min(1)), ("recordKind", z::string().min(1).nullable()), ("recordId", z::uuid().nullable()), ("missed", z::boolean().optional())]),
            output: z::object([("blocked", z::number().int())]),
            tables: vec!["review_requests"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("What became of a message stands."),
            principals: vec![PrincipalKind::System],
            permission: Permission { module: "reputation", action: RoleAction::Send },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A message to one Contact.") },
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": "conversations.message.status", "recordKind": "contact", "recordId": EXAMPLE_ID })],
            platform_calls: vec!["conversations.messages.get"],
            on_events: vec!["conversations.message.status"],
            when_paused: Some(WhenPaused::Hold),
            handler: handler(review_requests_message_status),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "review-requests.list",
            title: "List review requests",
            description: "Review requests sent, newest first, with what each Contact did: opened the page, picked a site, sent private feedback, left a review. By Contact, status, Channel (sent via), progress or a search of the Contact's name, email or phone. Each names its Contact as you may see them. Only requests to Contacts you may see. count is every match.",
            input: z::object([("contactId", ID.clone().optional()), ("status", z::enumeration(&["sent", "blocked"]).optional()), ("channel", request_channel().optional().describe("Sent via this Channel.")), ("progress", z::enumeration(&["waiting", "opened", "feedback", "clicked", "reviewed"]).optional().describe("waiting: no site picked yet and no feedback; opened: of those, the page was opened; feedback: private feedback came and no review; clicked: a site was picked and no review came yet; reviewed: a review came from it.")), ("query", z::string().trim().max(200).optional().describe("Words of the Contact's name, email or phone.")), ("from", instant().optional()), ("to", instant().optional()), ("reminders", z::query_boolean().optional().describe("Only requests with reminders still to go (true), or none (false).")), ("cursor", z::string().optional()), ("limit", z::coerce_number().int().gte(1).lte(200).optional())]),
            output: z::object([("requests", z::array(z::object([("id", ID.clone()), ("contactId", ID.clone()), ("sourceId", ID.clone().nullable()), ("channel", request_channel()), ("status", z::enumeration(&["sent", "blocked"])), ("statusDetail", z::string().nullable()), ("messageId", ID.clone().nullable()), ("sentAt", instant()), ("openedAt", instant().nullable()), ("clickedAt", instant().nullable()), ("clickedSourceId", ID.clone().nullable()), ("feedbackAt", instant().nullable()), ("reviewId", ID.clone().nullable()), ("collectorId", ID.clone().nullable()), ("orderId", ID.clone().nullable()), ("repeats", z::number().int()), ("nextRepeatAt", instant().nullable()), ("contact", z::object([("name", z::string().nullable()), ("email", z::string().nullable()), ("phone", z::string().nullable())]).nullable())]))), ("count", z::number().int().gte(0)), ("cursor", z::string().nullable())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "reputation", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Messages to Contacts.") },
            examples: vec![json!({  }), json!({ "status": "sent" }), json!({ "channel": "sms", "progress": "clicked" }), json!({ "query": "Ana" })],
            includes: vec!["contacts.list", "brands.theme.get"],
            handler: handler(review_requests_list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "review-requests.settings.update",
            title: "Change the review request settings",
            description: "Changes how review requests go and who hears of new reviews: the default Channel, the default words ({{link}} is the review link; {{contact.first_name|there}} and other Contact fields take fallbacks) and email subject, the days before a Contact may be asked again (30 by default), the review link (balancing on spreads requests across the connected sites by their shares, by source id, 0 leaving a site out; off favours primarySourceId; customLink sends a web address instead of the review page), each Channel's requests (sms, email, whatsapp: on or off, the delay after a request is made, a reminder every so often until clicked, the most reminders, the sender, the templates with one live, and for WhatsApp the approved templates that go once 24 hours have passed since they last wrote), and the Users notified of each new review.",
            input: z::object([("channel", request_channel().optional()), ("message", z::string().trim().min(1).max(1600).nullable().optional()), ("subject", z::string().trim().min(1).max(200).nullable().optional()), ("cooldownDays", z::number().int().gte(0).lte(365).optional()), ("shares", z::record(ID.clone(), z::number().int().gte(0).lte(100)).optional()), ("notifyUserIds", z::array(ID.clone()).max(100).optional()), ("balancing", z::boolean().optional()), ("primarySourceId", ID.clone().nullable().optional()), ("customLink", z::string().trim().max(2048).nullable().optional()), ("sms", z::object([("enabled", z::boolean().optional()), ("delay", z::object([("value", z::number().int().gte(0).lte(10000)), ("unit", wait_unit())]).optional()), ("repeat", z::object([("every", z::number().int().gte(0).lte(1000)), ("unit", repeat_unit())]).optional()), ("maxRetries", z::number().int().gte(0).lte(10).optional()), ("sender", z::string().trim().min(1).max(320).nullable().optional().describe("SMS and WhatsApp: a Channel account id of that Channel; email: the address it comes from. null for the usual one.")), ("senderName", z::string().trim().min(1).max(100).nullable().optional()), ("templates", z::array(z::object([("id", ID.clone().optional().describe("Keep this template (its id); a template without one is new.")), ("name", z::string().trim().min(1).max(100)), ("subject", z::string().trim().max(200).nullable().optional()), ("body", z::string().trim().min(1).max(1600)), ("live", z::boolean().optional())])).max(20).optional().describe("The whole list: one is live (the first, unless one says live)."))]).optional()), ("email", z::object([("enabled", z::boolean().optional()), ("delay", z::object([("value", z::number().int().gte(0).lte(10000)), ("unit", wait_unit())]).optional()), ("repeat", z::object([("every", z::number().int().gte(0).lte(1000)), ("unit", repeat_unit())]).optional()), ("maxRetries", z::number().int().gte(0).lte(10).optional()), ("sender", z::string().trim().min(1).max(320).nullable().optional().describe("SMS and WhatsApp: a Channel account id of that Channel; email: the address it comes from. null for the usual one.")), ("senderName", z::string().trim().min(1).max(100).nullable().optional()), ("templates", z::array(z::object([("id", ID.clone().optional().describe("Keep this template (its id); a template without one is new.")), ("name", z::string().trim().min(1).max(100)), ("subject", z::string().trim().max(200).nullable().optional()), ("body", z::string().trim().min(1).max(1600)), ("live", z::boolean().optional())])).max(20).optional().describe("The whole list: one is live (the first, unless one says live)."))]).optional()), ("whatsapp", z::object([("enabled", z::boolean().optional()), ("delay", z::object([("value", z::number().int().gte(0).lte(10000)), ("unit", wait_unit())]).optional()), ("repeat", z::object([("every", z::number().int().gte(0).lte(1000)), ("unit", repeat_unit())]).optional()), ("maxRetries", z::number().int().gte(0).lte(10).optional()), ("sender", z::string().trim().min(1).max(320).nullable().optional().describe("SMS and WhatsApp: a Channel account id of that Channel; email: the address it comes from. null for the usual one.")), ("senderName", z::string().trim().min(1).max(100).nullable().optional()), ("templates", z::array(z::object([("id", ID.clone().optional().describe("Keep this template (its id); a template without one is new.")), ("name", z::string().trim().min(1).max(100)), ("subject", z::string().trim().max(200).nullable().optional()), ("body", z::string().trim().min(1).max(1600)), ("live", z::boolean().optional())])).max(20).optional().describe("The whole list: one is live (the first, unless one says live).")), ("fallbackTemplateId", ID.clone().nullable().optional().describe("The approved WhatsApp template that goes instead, filled from variables, once 24 hours have passed since they last wrote. WhatsApp delivers no other text then.")), ("variables", z::record(z::string(), z::string().max(1000)).optional().describe("What fills the template's blanks: {{link}}, {{contact.first_name|there}}, {{business.name}} or your own words.")), ("testimonialTemplateId", ID.clone().nullable().optional().describe("The same for a video testimonial asked for with testimonials.request.")), ("testimonialVariables", z::record(z::string(), z::string().max(1000)).optional().describe("What fills that template's blanks; {{link}} is the recording link."))]).optional())]),
            output: z::object([("channel", request_channel()), ("message", z::string().nullable()), ("subject", z::string().nullable()), ("cooldownDays", z::number().int()), ("shares", z::record(z::string(), z::number().int())), ("notifyUserIds", z::array(ID.clone())), ("balancing", z::boolean()), ("primarySourceId", ID.clone().nullable()), ("customLink", z::string().nullable()), ("sms", channel_settings()), ("email", channel_settings()), ("whatsapp", channel_settings())]),
            tables: vec!["reputation_settings", "review_sources"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "reputation", action: RoleAction::ManageSettings },
            copy: CopyRule { snapshots: "copy", shared_items: "not-applicable", reason: Some("How the Sub-account asks for reviews.") },
            examples: vec![json!({ "cooldownDays": 30 }), json!({ "channel": "email", "subject": "How did we do?" }), json!({ "balancing": false }), json!({ "sms": { "enabled": true, "repeat": { "every": 2, "unit": "days" }, "maxRetries": 2 } })],
            includes: vec!["users.get", "channel-accounts.list"],
            handler: handler(settings_update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "review-requests.settings.get",
            title: "Read the review request settings",
            description: "How review requests go and who hears of new reviews: the review link (balancing and each connected site's share, the favoured site, a custom link) and each Channel's requests (on or off, delay, reminders, sender, templates).",
            input: z::object([]),
            output: z::object([("channel", request_channel()), ("message", z::string().nullable()), ("subject", z::string().nullable()), ("cooldownDays", z::number().int()), ("shares", z::record(z::string(), z::number().int())), ("notifyUserIds", z::array(ID.clone())), ("balancing", z::boolean()), ("primarySourceId", ID.clone().nullable()), ("customLink", z::string().nullable()), ("sms", channel_settings()), ("email", channel_settings()), ("whatsapp", channel_settings()), ("linkProblem", z::string().nullable().describe("Why a review request without a link of its own is refused now; null when its link works."))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "reputation", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: None },
            examples: vec![json!({  })],
            handler: handler(settings_get),
            ..Tool::default()
        }),
    ]
}
