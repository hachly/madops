// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use madops_base::attention::app_link;
use madops_base::context::{BusinessEventInput, CallResult, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::kit::db::{NewPublicToken, add_public_token, remove_public_token};
use madops_base::kit::list_query::Page;
use madops_base::record::attachments::{CreatedBy, FileOwner, FilePut, OwnedFile, add_owned_file};
use madops_base::record::country::place_language;
use madops_base::record::schemas::ID;
use madops_base::record::state::{VisibleOptions, hold_records, visible_record};
use madops_base::record::{EXAMPLE_ID, Place, db_of, forbidden, invalid, not_found, place_of, record_tool};
use madops_base::seams::declared::records::{FileLinks, FilePlace};
use madops_base::shared::words;
use madops_base::secrets::{PutSecret, secrets};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, PublicToken, RoleAction, Tool, UndoRule, VisitorEntry, handler, WhenPaused};
use madops_base::z;
use regex::Regex;
use serde_json::{Value, json};

use crate::objects::{ObjectKind, Remove, Row, UndoHooks, change_row, field, id_of, insert_row, iso_or_null, js_number_value, js_slice, js_trim, load_row, log_change, number, obj, principal_of, rows_of, text};
use crate::marketing::common::instant;
use crate::reputation::common::REPUTATION;
use crate::reputation::requests::{after_window, asked_with, contact_values, in_language, sender_of, subject_of};
use crate::reputation::settings::settings_of;
pub use madops_base::digest::sha256_hex as sha256;
use madops_base::record::place_params;

pub static TESTIMONIAL: ObjectKind = ObjectKind {
    stamped: true,
    ..ObjectKind::new("video-testimonial", "video_testimonials", &["status", "title", "notes", "decided_by", "decided_at", "withdrawn_at", "withdrawn_by"], Remove::Values(r#"{"status":"withdrawn"}"#))
};
pub const VIDEO_OWNER: &str = "video-testimonial";
pub const TESTIMONIAL_TOKEN: &str = "marketing.video-testimonial";
const TESTIMONIAL_SECRET: &str = "marketing.video-testimonial-link";
pub const MAX_SECONDS: f64 = 180.0;
pub const MAX_BYTES: usize = 45 * 1024 * 1024;
const RECORD_DAYS: i64 = 30;
const DAY: i64 = 86_400_000;
const ERASURE_READ: &str = "contacts.erasures.get";
const PURGED: &str = "records.trash.purged";
pub const DEFAULT_TESTIMONIAL_MESSAGE: &str = "Hi {{contact.first_name|there}}, would you record a short video about your experience with {{business.name}}? It takes a minute in your browser: {{link}}";
pub const DEFAULT_TESTIMONIAL_SUBJECT: &str = "Would you share your experience on video?";
static BASE64: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9+/]*={0,2}$").expect("a fixed pattern"));

pub fn statement_for(business: &str) -> String {
    let trimmed = js_trim(business);
    let who = if trimmed.is_empty() { "this business".to_owned() } else { trimmed };
    format!(
        "I allow {who} to publish this video, with my first name and the initial of my last name, on its website, its review widgets and its social pages. I recorded it myself and may withdraw this permission at any time through this link; the video is then taken down."
    )
}

#[derive(Clone, Default)]
pub struct TestimonialFiles {
    pub files: Option<Arc<dyn FilePut>>,
    pub links: Option<Arc<dyn FileLinks>>,
}

pub fn files_of(ctx: &Ctx) -> TestimonialFiles {
    let seams = ctx.services.seams();
    TestimonialFiles { files: seams.find::<dyn FilePut>(), links: seams.find::<dyn FileLinks>() }
}

fn file_place(place: &Place) -> FilePlace {
    FilePlace { account_id: place.account_id.clone(), sub_account_id: place.sub_account_id.clone() }
}

fn epoch() -> String {
    madops_base::json::iso_ms(0)
}

fn video_out(row: &Row, deps: &TestimonialFiles, place: &Place) -> Value {
    let Some(file_id) = field(row, "file_id").as_str() else { return Value::Null };
    let status = field(row, "status").as_str();
    let live = status != Some("withdrawn") && status != Some("erased");
    let link = match (&deps.links, live) {
        (Some(links), true) => {
            let issued = links.issue(&file_place(place), file_id);
            json!({ "url": issued.url, "expiresAt": issued.expires_at })
        }
        _ => Value::Null,
    };
    let or_zero = |key: &str| if field(row, key).is_null() { 0.0 } else { number(field(row, key)) };
    json!({
        "contentType": text(field(row, "content_type")),
        "sizeBytes": js_number_value(or_zero("size_bytes")),
        "durationSeconds": js_number_value(or_zero("duration_seconds")),
        "receivedAt": iso_or_null(field(row, "received_at")).unwrap_or_else(epoch),
        "link": link,
    })
}

fn testimonial_out(row: &Row, deps: &TestimonialFiles, place: &Place, seen: &HashSet<String>) -> Value {
    let contact_id = z::value_string(field(row, "contact_id"));
    let withdrawn_by = field(row, "withdrawn_by").as_str().filter(|b| *b == "contact" || *b == "user");
    let send_status = field(row, "send_status").as_str().filter(|s| *s == "blocked" || *s == "sent");
    json!({
        "id": id_of(row),
        "contactId": if seen.contains(&contact_id) { Some(contact_id) } else { None },
        "author": text(field(row, "author")),
        "channel": field(row, "channel"),
        "sendStatus": send_status,
        "sendDetail": field(row, "send_detail").as_str(),
        "collectorId": field(row, "collector_id").as_str(),
        "marketingConsent": field(row, "marketing_consent").as_bool() == Some(true),
        "status": field(row, "status"),
        "statement": text(field(row, "statement")),
        "acceptedAt": iso_or_null(field(row, "accepted_at")),
        "title": text(field(row, "title")),
        "notes": text(field(row, "notes")),
        "video": video_out(row, deps, place),
        "decidedAt": iso_or_null(field(row, "decided_at")),
        "withdrawnAt": iso_or_null(field(row, "withdrawn_at")),
        "withdrawnBy": withdrawn_by,
        "expiresAt": iso_or_null(field(row, "expires_at")).unwrap_or_else(epoch),
        "requestedAt": iso_or_null(field(row, "created_at")).unwrap_or_else(epoch),
    })
}

async fn seen_of(ctx: &Ctx, place: &Place, list: &[Row]) -> Result<HashSet<String>, Error> {
    let mut ids: Vec<String> = Vec::new();
    for r in list {
        let id = z::value_string(field(r, "contact_id"));
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    let hidden = madops_base::record::asked::unseen_ids(ctx, place, &ids).await?;
    Ok(ids.into_iter().filter(|id| !hidden.contains(id)).collect())
}

async fn live_testimonial(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Row, Error> {
    match load_row(db, place, &TESTIMONIAL, id, lock).await? {
        Some(row) if field(&row, "status").as_str() != Some("erased") => Ok(row),
        _ => Err(not_found().into()),
    }
}

async fn by_token(db: &Db, place: &Place, token: &str, lock: bool) -> Result<Row, Error> {
    let mut params = place_params(place);
    params.push(Param::from(sha256(token)));
    let sql = format!("SELECT * FROM video_testimonials WHERE sub_account_id = $1 AND account_id = $2 AND link_sha256 = $3 {}", if lock { "FOR UPDATE" } else { "" });
    match rows_of(&db.query(&sql, &params).await?).into_iter().next() {
        Some(row) if field(&row, "status").as_str() != Some("erased") => Ok(row),
        _ => Err(not_found().into()),
    }
}

async fn page_url(ctx: &Ctx, token: &str) -> Result<String, Error> {
    let theme = ctx.tools().call("brands.theme.get", json!({})).await?.answered()?;
    let host = theme.and_then(|data| data["appHost"].as_str().filter(|h| !h.is_empty()).map(str::to_owned));
    app_link(host.as_deref().unwrap_or("testimonials.invalid"), &format!("/testimonial/{token}"))
}

async fn take_down(db: &Db, place: &Place, row: &Row) -> Result<(), Error> {
    let Some(file_id) = field(row, "file_id").as_str() else { return Ok(()) };
    let mut params = place_params(place);
    params.extend([Param::from(file_id), Param::from(VIDEO_OWNER)]);
    db.query("UPDATE owned_files SET deleted_at = coalesce(deleted_at, now()), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND owner_kind = $4", &params).await?;
    Ok(())
}

async fn bring_back(db: &Db, place: &Place, row: &Row) -> Result<(), Error> {
    let Some(file_id) = field(row, "file_id").as_str() else { return Ok(()) };
    let mut params = place_params(place);
    params.extend([Param::from(file_id), Param::from(VIDEO_OWNER)]);
    db.query("UPDATE owned_files SET deleted_at = NULL, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND owner_kind = $4 AND name <> 'erased'", &params).await?;
    Ok(())
}

fn video_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        return Some(if &bytes[8..12] == b"qt  " { "video/quicktime" } else { "video/mp4" });
    }
    if bytes.len() >= 4 && bytes[..4] == [0x1a, 0x45, 0xdf, 0xa3] {
        return Some("video/webm");
    }
    None
}

pub struct CheckedVideo {
    pub content: Vec<u8>,
    pub content_type: &'static str,
    pub extension: &'static str,
    pub duration_seconds: f64,
}

fn js_round(n: f64) -> f64 {
    (n + 0.5).floor()
}

pub fn checked_video(deps: &TestimonialFiles, content_base64: &str, duration_seconds: f64) -> Result<CheckedVideo, Error> {
    if duration_seconds > MAX_SECONDS {
        return Err(invalid(
            "durationSeconds",
            format!(
                "The video is {} seconds long; the limit is {} minutes ({} seconds). Record a shorter one.",
                madops_base::json::stringify(&js_number_value(js_round(duration_seconds))),
                MAX_SECONDS as i64 / 60,
                MAX_SECONDS as i64
            ),
        )
        .into());
    }
    let clean: String = content_base64.chars().filter(|c| !madops_base::shared::js::is_space(*c)).collect();
    if !BASE64.is_match(&clean) || clean.len() % 4 == 1 {
        return Err(invalid("contentBase64", "The content must be the video file in base64.").into());
    }
    let content = madops_base::js::node_base64(&clean);
    if content.len() > MAX_BYTES {
        return Err(invalid("contentBase64", format!("The video is larger than {} MB; record a shorter one.", MAX_BYTES / 1024 / 1024)).into());
    }
    let Some(content_type) = video_type(&content) else {
        return Err(invalid("contentBase64", "This is not a video we can take: send an MP4 or WebM recording.").into());
    };
    if deps.files.is_none() {
        return Err(invalid("contentBase64", "Videos cannot be received here yet: no file store is set up.").into());
    }
    let extension = match content_type {
        "video/webm" => "webm",
        "video/quicktime" => "mov",
        _ => "mp4",
    };
    Ok(CheckedVideo { content, content_type, extension, duration_seconds: js_round(duration_seconds * 1000.0) / 1000.0 })
}

pub async fn store_video(ctx: &Ctx, place: &Place, deps: &TestimonialFiles, testimonial_id: &str, video: &CheckedVideo) -> Result<String, Error> {
    let Some(files) = &deps.files else {
        return Err(invalid("contentBase64", "Videos cannot be received here yet: no file store is set up.").into());
    };
    let name = format!("testimonial.{}", video.extension);
    let stored = add_owned_file(
        db_of(ctx)?,
        place,
        files.as_ref(),
        OwnedFile {
            owner_kind: VIDEO_OWNER,
            owner_id: testimonial_id,
            name: &name,
            content_type: video.content_type,
            content: &video.content,
            created_by: CreatedBy { kind: "visitor".into(), id: ctx.tenant.principal.id.clone() },
        },
    )
    .await?;
    Ok(stored.id)
}

fn withdrawn_event(row: &Row, contact_id: &str, by: &str) -> BusinessEventInput {
    let mut event = BusinessEventInput::new("reputation.video-testimonial.withdrawn", obj(vec![("testimonialId", json!(id_of(row))), ("contactId", json!(contact_id)), ("by", json!(by))]));
    event.record_kind = Some("contact".into());
    event.record_id = Some(contact_id.to_owned());
    event
}

pub async fn withdraw_by_contact(ctx: &Ctx, place: &Place, row: &Row) -> Result<Row, Error> {
    let db = db_of(ctx)?;
    let mut params = place_params(place);
    params.extend([Param::from(id_of(row)), Param::from(madops_base::json::iso_ms(ctx.now()))]);
    let after = rows_of(
        &db.query(
            "UPDATE video_testimonials SET status = 'withdrawn', withdrawn_at = $4, withdrawn_by = 'contact', updated_at = now(), version = version + 1
      WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING *",
            &params,
        )
        .await?,
    )
    .into_iter()
    .next();
    if let Some(after) = &after {
        log_change(ctx, &TESTIMONIAL, Some(row), after);
        take_down(db, place, after).await?;
    }
    let contact_id = z::value_string(field(row, "contact_id"));
    ctx.activity.event(withdrawn_event(row, &contact_id, "contact"));
    Ok(after.unwrap_or_else(|| row.clone()))
}

pub struct TestimonialUndo;

#[async_trait]
impl UndoHooks for TestimonialUndo {
    async fn check(&self, db: &Db, place: &Place, id: &str, _state: &Value) -> Result<(), Error> {
        let row = load_row(db, place, &TESTIMONIAL, id, false).await?;
        if let Some(row) = &row {
            if field(row, "status").as_str() == Some("erased") {
                return Err(not_found().into());
            }
            if field(row, "status").as_str() == Some("withdrawn") && field(row, "withdrawn_by").as_str() == Some("contact") {
                return Err(invalid("id", "The Contact withdrew the permission to publish this video through the link; that cannot be undone here.").into());
            }
        }
        Ok(())
    }

    async fn after(&self, db: &Db, place: &Place, was: Option<&Row>, now: Option<&Row>, _state: &Value) -> Result<(), Error> {
        let (Some(was), Some(now)) = (was, now) else { return Ok(()) };
        let was_out = field(was, "status").as_str() == Some("withdrawn");
        let now_out = field(now, "status").as_str() == Some("withdrawn");
        if was_out && !now_out {
            bring_back(db, place, now).await?;
        } else if !was_out && now_out {
            take_down(db, place, now).await?;
        }
        Ok(())
    }
}

pub fn testimonial_undo() -> crate::objects::ObjectUndo {
    crate::objects::undo_target_with(&TESTIMONIAL, Arc::new(TestimonialUndo))
}

pub struct TestimonialFileOwner;

#[async_trait]
impl FileOwner for TestimonialFileOwner {
    async fn can_open(&self, ctx: &Ctx, place: &Place, owner_id: &str, _file_id: Option<&str>) -> Result<bool, Error> {
        let Some(db) = ctx.db.as_ref() else { return Ok(false) };
        let row = load_row(db, place, &TESTIMONIAL, owner_id, false).await?;
        Ok(row.is_some_and(|r| !matches!(field(&r, "status").as_str(), Some("erased" | "withdrawn"))))
    }

    fn right(&self) -> Option<(String, RoleAction)> {
        Some((REPUTATION.to_owned(), RoleAction::View))
    }
}

fn visitor() -> VisitorEntry {
    VisitorEntry {
        turnstile: false,
        token: Arc::new(|input: &Value| Some(PublicToken { kind: TESTIMONIAL_TOKEN.into(), value: text(input.get("testimonial").unwrap_or(&Value::Null)) })),
        host: false,
        portal_host: false,
        form_on: None,
        may_call: Vec::new(),
        own_object: false,
        proves: None,
        allowed_hosts: None,
    }
}

async fn testimonials_request(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let deps = files_of(&ctx);
    let contact_id = text(&input["contactId"]);
    hold_records(db, &place, std::slice::from_ref(&contact_id)).await?;
    let contact = visible_record(&ctx, &place, &contact_id, VisibleOptions { lock: false, trash: false }).await?;
    if contact.kind != "contact" {
        return Err(ToolError::new(ErrorCode::NotFound, "Not found.").into());
    }
    let now = ctx.now();
    let channel = input.get("channel").and_then(Value::as_str).unwrap_or("sms").to_owned();
    let token = add_public_token(db, &NewPublicToken { kind: TESTIMONIAL_TOKEN.into(), value: None, expires_at: None, plain: false }).await?;
    let url = page_url(&ctx, &token).await?;
    let language = place_language(db, &place).await?;
    let words = in_language(&ctx, language, &contact_id, input.get("message").and_then(Value::as_str).unwrap_or(DEFAULT_TESTIMONIAL_MESSAGE).to_owned()).await?;
    let fields = contact_values(&ctx, &contact_id, &words).await?;
    let body = asked_with(&words, &url, &fields)?.body;
    let mut ask = obj(vec![
        ("contactId", json!(contact_id)),
        ("channel", json!(channel)),
        ("body", json!(body.as_str())),
        ("purpose", input.get("purpose").cloned().unwrap_or_else(|| json!("marketing"))),
    ]);
    if channel == "email" {
        let subject = input.get("subject").and_then(Value::as_str).unwrap_or(DEFAULT_TESTIMONIAL_SUBJECT).to_owned();
        ask.insert("subject".into(), json!(subject_of(&ctx, language, &contact_id, subject, &body).await?));
        ask.insert("system".into(), json!({ "lang": language, "action": { "label": words::words(language, "server.review.askVideoAction", &[]), "url": url } }));
    }
    if channel == "whatsapp" {
        let settings = settings_of(db, &place).await?.channel("whatsapp");
        ask.extend(sender_of(&channel, &settings));
        ask.extend(after_window(&ctx, &contact_id, &settings["testimonialTemplateId"], &settings["testimonialVariables"], &url).await?);
    }
    let message = match ctx.tools().call("conversations.send", Value::Object(ask)).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(error) => return Err(error.into()),
    };
    let blocked = matches!(message["status"].as_str(), Some("blocked" | "failed"));
    let business = match ctx.tools().call("settings.get", json!({ "key": "general.business-name" })).await? {
        CallResult::Ok { data, .. } => data.get("value").and_then(Value::as_str).unwrap_or("").to_owned(),
        CallResult::Err(_) => String::new(),
    };
    let last = fields("contact.last_name", None).unwrap_or_default();
    let first = fields("contact.first_name", None).unwrap_or_default();
    let initial = if last.is_empty() { String::new() } else { format!("{}.", js_slice(&last, 0, Some(1))) };
    let author = js_slice(&[first, initial].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" "), 0, Some(200));
    let detail = if blocked { message.get("statusDetail").cloned().unwrap_or(Value::Null) } else { Value::Null };
    let secret_id = secrets::put(db, PutSecret { purpose: TESTIMONIAL_SECRET.into(), value: token.clone(), sub_account_id: None }).await?;
    let row = insert_row(
        db,
        &place,
        &TESTIMONIAL,
        &obj(vec![
            ("id", json!(madops_base::ids::new_id())),
            ("contact_id", json!(contact_id)),
            ("author", json!(author)),
            ("channel", json!(channel)),
            ("message_id", message.get("id").cloned().unwrap_or(Value::Null)),
            ("send_status", json!(if blocked { "blocked" } else { "sent" })),
            ("send_detail", detail.clone()),
            ("link_sha256", json!(sha256(&token))),
            ("link_secret_id", json!(secret_id)),
            ("expires_at", json!(madops_base::json::iso_ms(now + RECORD_DAYS * DAY))),
            ("business_name", json!(js_slice(&business, 0, Some(200)))),
            ("statement", json!(statement_for(&business))),
            ("requested_by", json!(principal_of(&ctx))),
        ]),
    )
    .await?;
    log_change(&ctx, &TESTIMONIAL, None, &row);
    let mut event = BusinessEventInput::new(
        if blocked { "reputation.video-testimonial.request-blocked" } else { "reputation.video-testimonial.requested" },
        obj(vec![("testimonialId", json!(id_of(&row))), ("contactId", json!(contact_id)), ("channel", json!(channel))]),
    );
    event.record_kind = Some("contact".into());
    event.record_id = Some(contact_id.clone());
    ctx.activity.event(event);
    let seen: HashSet<String> = [contact_id].into_iter().collect();
    Ok(json!({
        "status": if blocked { "blocked" } else { "sent" },
        "statusDetail": detail,
        "testimonial": testimonial_out(&row, &deps, &place, &seen),
        "url": url,
    }))
}

async fn testimonials_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let deps = files_of(&ctx);
    let words = match input.get("q").and_then(Value::as_str) {
        None | Some("") => Value::Null,
        Some(q) => {
            let mut escaped = String::new();
            for c in q.chars() {
                if matches!(c, '\\' | '%' | '_') {
                    escaped.push('\\');
                }
                escaped.push(c);
            }
            json!(format!("%{escaped}%"))
        }
    };
    let or_null = |key: &str| Param::from_value(input.get(key).unwrap_or(&Value::Null));
    let page = Page::of(&input, 50);
    let mut params = place_params(&place);
    params.extend([
        or_null("status"),
        or_null("contactId"),
        Param::from(page.limit + 1),
        or_null("collectorId"),
        or_null("marketingConsent"),
        Param::from_value(&words),
        Param::from(page.offset),
        or_null("channel"),
    ]);
    let mut found = rows_of(
        &db.query(
            "SELECT * FROM video_testimonials WHERE sub_account_id = $1 AND account_id = $2 AND status <> 'erased' AND ($3::text IS NULL OR status = $3) AND ($4::uuid IS NULL OR contact_id = $4)
            AND ($6::uuid IS NULL OR collector_id = $6) AND ($7::boolean IS NULL OR marketing_consent = $7) AND ($8::text IS NULL OR author ILIKE $8 OR title ILIKE $8) AND ($10::text IS NULL OR channel = $10)
          ORDER BY coalesce(received_at, created_at) DESC, id DESC LIMIT $5 OFFSET $9",
            &params,
        )
        .await?,
    );
    let cursor = page.cursor_after(&mut found);
    let seen = seen_of(&ctx, &place, &found).await?;
    Ok(json!({ "testimonials": found.iter().map(|r| testimonial_out(r, &deps, &place, &seen)).collect::<Vec<_>>(), "cursor": cursor }))
}

async fn testimonials_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let row = live_testimonial(db_of(&ctx)?, &place, &text(&input["id"]), false).await?;
    let seen = seen_of(&ctx, &place, std::slice::from_ref(&row)).await?;
    Ok(testimonial_out(&row, &files_of(&ctx), &place, &seen))
}

async fn testimonials_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = live_testimonial(db, &place, &text(&input["id"]), true).await?;
    let now = madops_base::json::iso_ms(ctx.now());
    let mut values = Row::new();
    for key in ["title", "notes"] {
        if let Some(v) = input.get(key) {
            values.insert(key.into(), v.clone());
        }
    }
    let withdrawn = field(&before, "status").as_str() == Some("withdrawn");
    if input.get("withdrawn") == Some(&json!(true)) {
        if !withdrawn {
            values.insert("status".into(), json!("withdrawn"));
            values.insert("withdrawn_at".into(), json!(now));
            values.insert("withdrawn_by".into(), json!("user"));
        }
    } else if let Some(status) = input.get("status").and_then(Value::as_str)
        && field(&before, "status").as_str() != Some(status)
    {
        if withdrawn {
            return Err(invalid("status", "The Contact withdrew the permission to publish this video, so it can no longer be approved or reviewed.").into());
        }
        if field(&before, "file_id").is_null() {
            return Err(invalid("status", "No video has been received for this testimonial yet.").into());
        }
        let review = status == "waiting-review";
        values.insert("status".into(), json!(status));
        values.insert("decided_by".into(), if review { Value::Null } else { json!(principal_of(&ctx)) });
        values.insert("decided_at".into(), if review { Value::Null } else { json!(now) });
    }
    let (row, changed) = change_row(&ctx, db, &place, &TESTIMONIAL, &before, &values, false).await?;
    if changed && field(&row, "status").as_str() == Some("withdrawn") && !withdrawn {
        take_down(db, &place, &row).await?;
        ctx.activity.event(withdrawn_event(&row, &z::value_string(field(&row, "contact_id")), "user"));
    }
    let seen = seen_of(&ctx, &place, std::slice::from_ref(&row)).await?;
    let out = testimonial_out(&row, &files_of(&ctx), &place, &seen);
    Ok(if changed { out } else { kept(&ctx, out) })
}

fn expired(row: &Row, now: i64) -> bool {
    let at = iso_or_null(field(row, "expires_at")).and_then(|t| madops_base::js::date_parse(&t));
    at.is_some_and(|t| t <= now)
}

fn page_of(row: &Row, now: i64) -> Value {
    let status = if field(row, "status").as_str() == Some("withdrawn") {
        "withdrawn"
    } else if !field(row, "file_id").is_null() {
        "received"
    } else if expired(row, now) {
        "expired"
    } else {
        "open"
    };
    json!({
        "businessName": text(field(row, "business_name")),
        "statement": text(field(row, "statement")),
        "status": status,
        "accepted": !field(row, "accepted_at").is_null(),
        "acceptedAt": iso_or_null(field(row, "accepted_at")),
        "maxSeconds": MAX_SECONDS as i64,
        "expiresAt": iso_or_null(field(row, "expires_at")).unwrap_or_else(epoch),
    })
}

async fn testimonials_open(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = by_token(db_of(&ctx)?, &place_of(&ctx.tenant)?, &text(&input["testimonial"]), false).await?;
    Ok(page_of(&row, ctx.now()))
}

fn link_gone() -> Error {
    forbidden("This link no longer records a video. Ask the business for a new one.", None).into()
}

async fn testimonials_accept(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = ctx.now();
    let row = by_token(db, &place, &text(&input["testimonial"]), true).await?;
    if !field(&row, "accepted_at").is_null() {
        return Ok(kept(&ctx, page_of(&row, now)));
    }
    if field(&row, "status").as_str() == Some("withdrawn") {
        return Err(invalid("testimonial", "The permission was withdrawn through this link, so no video can be recorded with it.").into());
    }
    if expired(&row, now) {
        return Err(link_gone());
    }
    let from = ctx.client_address.as_deref().map(sha256);
    let mut params = place_params(&place);
    params.extend([Param::from(id_of(&row)), Param::from(madops_base::json::iso_ms(now)), Param::from_value(&json!(from))]);
    let after = rows_of(
        &db.query(
            "UPDATE video_testimonials SET accepted_at = $4, accepted_from = $5, updated_at = now(), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING *",
            &params,
        )
        .await?,
    )
    .into_iter()
    .next();
    let contact_id = z::value_string(field(&row, "contact_id"));
    let mut event = BusinessEventInput::new("reputation.video-testimonial.statement-accepted", obj(vec![("testimonialId", json!(id_of(&row))), ("contactId", json!(contact_id))]));
    event.record_kind = Some("contact".into());
    event.record_id = Some(contact_id);
    ctx.activity.event(event);
    Ok(page_of(after.as_ref().unwrap_or(&row), now))
}

async fn testimonials_upload(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let deps = files_of(&ctx);
    let now = ctx.now();
    let row = by_token(db, &place, &text(&input["testimonial"]), true).await?;
    if !field(&row, "file_id").is_null() {
        return Ok(kept(&ctx, page_of(&row, now)));
    }
    if field(&row, "status").as_str() == Some("withdrawn") {
        return Err(invalid("testimonial", "The permission was withdrawn through this link, so no video can be sent with it.").into());
    }
    if expired(&row, now) {
        return Err(link_gone());
    }
    if field(&row, "accepted_at").is_null() {
        return Err(invalid("testimonial", "Accept the statement allowing the business to publish the video before recording.").into());
    }
    let video = checked_video(&deps, &text(&input["contentBase64"]), input["durationSeconds"].as_f64().unwrap_or(0.0))?;
    let file_id = store_video(&ctx, &place, &deps, &id_of(&row), &video).await?;
    let mut params = place_params(&place);
    params.extend([
        Param::from(id_of(&row)),
        Param::from(file_id),
        Param::from(video.content_type),
        Param::from(video.content.len() as i64),
        Param::from_value(&js_number_value(video.duration_seconds)),
        Param::from(madops_base::json::iso_ms(now)),
    ]);
    let after = rows_of(
        &db.query(
            "UPDATE video_testimonials SET file_id = $4, content_type = $5, size_bytes = $6, duration_seconds = $7, received_at = $8, status = 'waiting-review', updated_at = now(), version = version + 1
          WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING *",
            &params,
        )
        .await?,
    )
    .into_iter()
    .next();
    let contact_id = z::value_string(field(&row, "contact_id"));
    let mut event = BusinessEventInput::new("reputation.video-testimonial.received", obj(vec![("testimonialId", json!(id_of(&row))), ("contactId", json!(contact_id))]));
    event.record_kind = Some("contact".into());
    event.record_id = Some(contact_id);
    ctx.activity.event(event);
    Ok(page_of(after.as_ref().unwrap_or(&row), now))
}

async fn testimonials_withdraw(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = ctx.now();
    let row = by_token(db, &place, &text(&input["testimonial"]), true).await?;
    if field(&row, "status").as_str() == Some("withdrawn") {
        return Ok(kept(&ctx, page_of(&row, now)));
    }
    let after = withdraw_by_contact(&ctx, &place, &row).await?;
    Ok(page_of(&after, now))
}

async fn testimonials_erase_linked(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mut params = place_params(&place);
    let whose = if input.get("type").and_then(Value::as_str) == Some(PURGED) {
        db.execute(
            "UPDATE ad_leads l SET answers = '{}' WHERE l.sub_account_id = $1 AND l.account_id = $2 AND l.contact_id IS NOT NULL AND l.answers <> '{}'
               AND NOT EXISTS (SELECT 1 FROM records r WHERE r.sub_account_id = l.sub_account_id AND r.account_id = l.account_id AND r.id = l.contact_id)",
            &params,
        )
        .await?;
        "NOT EXISTS (SELECT 1 FROM records r WHERE r.sub_account_id = t.sub_account_id AND r.account_id = t.account_id AND r.id = t.contact_id)"
    } else {
        let Some(contact_id) = input.get("recordId").and_then(Value::as_str) else {
            return Ok(kept(&ctx, json!({ "testimonials": 0 })));
        };
        if let CallResult::Err(error) = ctx.tools().call(ERASURE_READ, json!({ "id": contact_id })).await? {
            if error.code != ErrorCode::NotFound {
                return Err(error.into());
            }
            eprintln!(
                "{}",
                madops_base::json::stringify(&json!({ "message": "testimonials.erase-linked: contacts.erased names no erased Contact; nothing erased", "eventId": input.get("eventId"), "contactId": contact_id }))
            );
            return Ok(kept(&ctx, json!({ "testimonials": 0 })));
        }
        params.push(Param::from(contact_id));
        "t.contact_id = $3"
    };
    let found = rows_of(&db.query(&format!("SELECT t.* FROM video_testimonials t WHERE t.sub_account_id = $1 AND t.account_id = $2 AND {whose} AND t.status <> 'erased' FOR UPDATE"), &params).await?);
    for row in &found {
        if let Some(secret_id) = field(row, "link_secret_id").as_str()
            && let Some(token) = secrets::get(db, secret_id, TESTIMONIAL_SECRET).await?
        {
            remove_public_token(db, TESTIMONIAL_TOKEN, &token).await?;
        }
        if let Some(file_id) = field(row, "file_id").as_str() {
            let mut params = place_params(&place);
            params.extend([Param::from(file_id), Param::from(VIDEO_OWNER)]);
            let files = rows_of(
                &db.query(
                    "UPDATE owned_files SET name = 'erased', deleted_at = coalesce(deleted_at, now()), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND owner_kind = $4 RETURNING storage_key",
                    &params,
                )
                .await?,
            );
            if !files.is_empty() {
                let keys: Vec<String> = files.iter().map(|f| z::value_string(field(f, "storage_key"))).collect();
                let mut params = place_params(&place);
                params.push(Param::array(&keys));
                db.query("UPDATE record_file_blobs SET content = '\\x'::bytea WHERE sub_account_id = $1 AND account_id = $2 AND storage_key = ANY ($3::text[])", &params).await?;
            }
        }
        let mut params = place_params(&place);
        params.push(Param::from(id_of(row)));
        let after = rows_of(
            &db.query(
                "UPDATE video_testimonials SET status = 'erased', erased_at = now(), author = '', title = '', notes = '', accepted_from = NULL, link_sha256 = 'erased:' || id::text, updated_at = now(), version = version + 1
            WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING *",
                &params,
            )
            .await?,
        )
        .into_iter()
        .next();
        if let Some(after) = after {
            let mut was = row.clone();
            was.insert("title".into(), json!(""));
            was.insert("notes".into(), json!(""));
            log_change(&ctx, &TESTIMONIAL, Some(&was), &after);
        }
    }
    Ok(if found.is_empty() { kept(&ctx, json!({ "testimonials": 0 })) } else { json!({ "testimonials": found.len() }) })
}

pub async fn approved_videos(db: &Db, place: &Place, deps: &TestimonialFiles, limit: i64) -> Result<Vec<Value>, Error> {
    let Some(links) = &deps.links else { return Ok(Vec::new()) };
    let mut params = place_params(place);
    params.push(Param::from(limit));
    let found = rows_of(
        &db.query(
            "SELECT t.* FROM video_testimonials t JOIN owned_files f ON f.sub_account_id = t.sub_account_id AND f.account_id = t.account_id AND f.id = t.file_id
      WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.status = 'approved' AND f.deleted_at IS NULL ORDER BY t.received_at DESC, t.id DESC LIMIT $3",
            &params,
        )
        .await?,
    );
    Ok(found
        .iter()
        .map(|r| {
            let duration = if field(r, "duration_seconds").is_null() { 0.0 } else { number(field(r, "duration_seconds")) };
            json!({
                "id": id_of(r),
                "title": text(field(r, "title")),
                "author": text(field(r, "author")),
                "durationSeconds": js_number_value(duration),
                "receivedAt": iso_or_null(field(r, "received_at")).unwrap_or_else(epoch),
                "url": links.issue(&file_place(place), &z::value_string(field(r, "file_id"))).url,
            })
        })
        .collect())
}

pub fn testimonial_tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "testimonials.request",
            title: "Ask a Contact for a video testimonial",
            description: "Sends a Contact a link to record a video testimonial in the browser (at most 3 minutes), by SMS, email or WhatsApp, through conversations.send: consent is checked as for any marketing message, and a send it stops is recorded blocked with why. Once 24 hours have passed since they last wrote, WhatsApp delivers only the approved template of review-requests.settings.update (testimonialTemplateId). Before recording, the Contact accepts a statement allowing the business to publish it, kept as evidence. The video arrives for review (testimonials.list); approve it with testimonials.update. The link records for 30 days; the Contact may withdraw the permission through it at any time.",
            input: z::object([("contactId", ID.clone()), ("channel", z::enumeration(&["sms", "email", "whatsapp"]).optional().describe("SMS unless given.")), ("message", z::string().trim().min(1).max(1600).optional().describe("The words; {{link}} is the recording link, added at the end when left out.")), ("subject", z::string().trim().min(1).max(200).optional().describe("An email's subject.")), ("purpose", z::union(vec![z::literal(json!("marketing")), z::string().regex("^informational:[a-z0-9-]+$", None)]).optional())]),
            output: z::object([("status", z::enumeration(&["sent", "blocked"])), ("statusDetail", z::string().nullable()), ("testimonial", z::object([("id", ID.clone()), ("contactId", ID.clone().nullable().describe("Null to a caller who may not see that Contact.")), ("author", z::string().describe("The name it shows under: the first name and last initial.")), ("channel", z::enumeration(&["sms", "email", "whatsapp"]).nullable().describe("How the link was sent; null for a response through a Video collector.")), ("sendStatus", z::enumeration(&["sent", "blocked"]).nullable().describe("Null for a response through a Video collector, which was sent nothing.")), ("sendDetail", z::string().nullable()), ("collectorId", ID.clone().nullable().describe("The Video collector it came through; null for one asked of a Contact by a link.")), ("marketingConsent", z::boolean().describe("Whether the visitor ticked the Video collector's box allowing the business to email them news and offers (recorded in consent).")), ("status", z::enumeration(&["requested", "waiting-review", "approved", "rejected", "withdrawn"])), ("statement", z::string().describe("The statement the Contact accepts (or accepted) before recording.")), ("acceptedAt", instant().nullable()), ("title", z::string()), ("notes", z::string().describe("Internal, never shown publicly.")), ("video", z::object([("contentType", z::string()), ("sizeBytes", z::number().int()), ("durationSeconds", z::number()), ("receivedAt", instant()), ("link", z::object([("url", z::string()), ("expiresAt", instant())]).nullable().describe("A short-lived link to watch it; null once taken down."))]).nullable()), ("decidedAt", instant().nullable()), ("withdrawnAt", instant().nullable()), ("withdrawnBy", z::enumeration(&["contact", "user"]).nullable()), ("expiresAt", instant().describe("Until when the link records a video.")), ("requestedAt", instant())])), ("url", z::string())]),
            tables: vec!["video_testimonials"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A message that went cannot be taken back."),
            consent: true,
            permission: Permission { module: "reputation", action: RoleAction::Send },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Contact's own video and permission.") },
            examples: vec![json!({ "contactId": EXAMPLE_ID }), json!({ "contactId": EXAMPLE_ID, "channel": "email" })],
            includes: vec!["conversations.send", "contacts.get", "brands.theme.get", "settings.get", "custom-values.list", "phone-numbers.list"],
            handler: handler(testimonials_request),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "testimonials.list",
            title: "List video testimonials",
            description: "Video testimonials asked for and received, newest first: each one's status (requested, waiting-review, approved, rejected, withdrawn), its Contact, the statement accepted and when, the Video collector it came through and whether its visitor ticked the marketing consent box, and its video with a short-lived link to watch it. By status, Contact, Video collector, marketing consent, or words in its name or title (q).",
            input: madops_base::kit::list_query::with_query(z::object([("status", z::enumeration(&["requested", "waiting-review", "approved", "rejected", "withdrawn"]).optional()), ("contactId", ID.clone().optional()), ("collectorId", ID.clone().optional().describe("Only the responses through this Video collector.")), ("channel", z::enumeration(&["sms", "email", "whatsapp"]).optional().describe("Sent via this Channel.")), ("marketingConsent", z::query_boolean().optional().describe("Only the responses whose visitor ticked (true) or did not tick (false) the marketing consent box.")), ("q", z::string().trim().max(200).optional().describe("Words in the name it shows under or its title.")), ("cursor", z::string().max(100).optional()), ("limit", z::coerce_number().int().gte(1).lte(200).optional())]), "q"),
            output: z::object([("testimonials", z::array(z::object([("id", ID.clone()), ("contactId", ID.clone().nullable().describe("Null to a caller who may not see that Contact.")), ("author", z::string().describe("The name it shows under: the first name and last initial.")), ("channel", z::enumeration(&["sms", "email", "whatsapp"]).nullable().describe("How the link was sent; null for a response through a Video collector.")), ("sendStatus", z::enumeration(&["sent", "blocked"]).nullable().describe("Null for a response through a Video collector, which was sent nothing.")), ("sendDetail", z::string().nullable()), ("collectorId", ID.clone().nullable().describe("The Video collector it came through; null for one asked of a Contact by a link.")), ("marketingConsent", z::boolean().describe("Whether the visitor ticked the Video collector's box allowing the business to email them news and offers (recorded in consent).")), ("status", z::enumeration(&["requested", "waiting-review", "approved", "rejected", "withdrawn"])), ("statement", z::string().describe("The statement the Contact accepts (or accepted) before recording.")), ("acceptedAt", instant().nullable()), ("title", z::string()), ("notes", z::string().describe("Internal, never shown publicly.")), ("video", z::object([("contentType", z::string()), ("sizeBytes", z::number().int()), ("durationSeconds", z::number()), ("receivedAt", instant()), ("link", z::object([("url", z::string()), ("expiresAt", instant())]).nullable().describe("A short-lived link to watch it; null once taken down."))]).nullable()), ("decidedAt", instant().nullable()), ("withdrawnAt", instant().nullable()), ("withdrawnBy", z::enumeration(&["contact", "user"]).nullable()), ("expiresAt", instant().describe("Until when the link records a video.")), ("requestedAt", instant())]))), ("cursor", z::string().nullable())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "reputation", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Contact's own video and permission.") },
            examples: vec![json!({  }), json!({ "status": "waiting-review" }), json!({ "marketingConsent": true })],
            handler: madops_base::kit::list_query::query_as("q", handler(testimonials_list)),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "testimonials.get",
            title: "Read a video testimonial",
            description: "One video testimonial: its status, Contact, statement and when it was accepted, its video with a short-lived link to watch it, and a withdrawal if any.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("id", ID.clone()), ("contactId", ID.clone().nullable().describe("Null to a caller who may not see that Contact.")), ("author", z::string().describe("The name it shows under: the first name and last initial.")), ("channel", z::enumeration(&["sms", "email", "whatsapp"]).nullable().describe("How the link was sent; null for a response through a Video collector.")), ("sendStatus", z::enumeration(&["sent", "blocked"]).nullable().describe("Null for a response through a Video collector, which was sent nothing.")), ("sendDetail", z::string().nullable()), ("collectorId", ID.clone().nullable().describe("The Video collector it came through; null for one asked of a Contact by a link.")), ("marketingConsent", z::boolean().describe("Whether the visitor ticked the Video collector's box allowing the business to email them news and offers (recorded in consent).")), ("status", z::enumeration(&["requested", "waiting-review", "approved", "rejected", "withdrawn"])), ("statement", z::string().describe("The statement the Contact accepts (or accepted) before recording.")), ("acceptedAt", instant().nullable()), ("title", z::string()), ("notes", z::string().describe("Internal, never shown publicly.")), ("video", z::object([("contentType", z::string()), ("sizeBytes", z::number().int()), ("durationSeconds", z::number()), ("receivedAt", instant()), ("link", z::object([("url", z::string()), ("expiresAt", instant())]).nullable().describe("A short-lived link to watch it; null once taken down."))]).nullable()), ("decidedAt", instant().nullable()), ("withdrawnAt", instant().nullable()), ("withdrawnBy", z::enumeration(&["contact", "user"]).nullable()), ("expiresAt", instant().describe("Until when the link records a video.")), ("requestedAt", instant())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "reputation", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Contact's own video and permission.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(testimonials_get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "testimonials.update",
            title: "Approve, reject or edit a video testimonial",
            description: "Approves a received video for widgets and sites (status approved), rejects it (rejected) or puts it back for review (waiting-review); changes its title or internal notes; or records that the Contact withdrew the permission outside the link (withdrawn: true, which outranks a status given with it), which takes the video down for good. A video not received yet cannot be approved, nor one whose permission was withdrawn. Undo puts the earlier status back.",
            input: z::object([("id", ID.clone()), ("status", z::enumeration(&["approved", "rejected", "waiting-review"]).optional()), ("title", z::string().trim().max(200).optional()), ("notes", z::string().max(4000).optional()), ("withdrawn", z::literal(json!(true)).optional().describe("The Contact withdrew the permission (by email, by phone...): the video is taken down."))]),
            output: z::object([("id", ID.clone()), ("contactId", ID.clone().nullable().describe("Null to a caller who may not see that Contact.")), ("author", z::string().describe("The name it shows under: the first name and last initial.")), ("channel", z::enumeration(&["sms", "email", "whatsapp"]).nullable().describe("How the link was sent; null for a response through a Video collector.")), ("sendStatus", z::enumeration(&["sent", "blocked"]).nullable().describe("Null for a response through a Video collector, which was sent nothing.")), ("sendDetail", z::string().nullable()), ("collectorId", ID.clone().nullable().describe("The Video collector it came through; null for one asked of a Contact by a link.")), ("marketingConsent", z::boolean().describe("Whether the visitor ticked the Video collector's box allowing the business to email them news and offers (recorded in consent).")), ("status", z::enumeration(&["requested", "waiting-review", "approved", "rejected", "withdrawn"])), ("statement", z::string().describe("The statement the Contact accepts (or accepted) before recording.")), ("acceptedAt", instant().nullable()), ("title", z::string()), ("notes", z::string().describe("Internal, never shown publicly.")), ("video", z::object([("contentType", z::string()), ("sizeBytes", z::number().int()), ("durationSeconds", z::number()), ("receivedAt", instant()), ("link", z::object([("url", z::string()), ("expiresAt", instant())]).nullable().describe("A short-lived link to watch it; null once taken down."))]).nullable()), ("decidedAt", instant().nullable()), ("withdrawnAt", instant().nullable()), ("withdrawnBy", z::enumeration(&["contact", "user"]).nullable()), ("expiresAt", instant().describe("Until when the link records a video.")), ("requestedAt", instant())]),
            tables: vec!["video_testimonials", "owned_files"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "reputation", action: RoleAction::Edit },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Contact's own video and permission.") },
            examples: vec![json!({ "id": EXAMPLE_ID, "title": "Ada on her new kitchen" }), json!({ "id": EXAMPLE_ID, "status": "approved" })],
            handler: handler(testimonials_update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "testimonials.open",
            title: "Open a video testimonial link",
            description: "What a Contact's testimonial link opens, with no sign-in: the business, the statement to accept before recording, whether it was accepted, the longest video taken, and whether a video was received or the permission withdrawn.",
            input: z::object([("testimonial", z::string().min(22).max(512))]),
            output: z::object([("businessName", z::string()), ("statement", z::string()), ("status", z::enumeration(&["open", "received", "withdrawn", "expired"]).describe("open: a video can be recorded; received: one was; withdrawn: the permission was withdrawn; expired: the link no longer records.")), ("accepted", z::boolean().describe("Whether the statement was accepted: recording starts only after.")), ("acceptedAt", instant().nullable()), ("maxSeconds", z::number().int()), ("expiresAt", instant())]),
            tables: vec![],
            action_class: ActionClass::Read,
            principals: vec![PrincipalKind::Visitor],
            permission: Permission { module: "reputation", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Contact's own video and permission.") },
            examples: vec![json!({ "testimonial": "vt-0123456789abcdefghijklmnop" })],
            visitor: Some(visitor()),
            handler: handler(testimonials_open),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "testimonials.accept",
            title: "Accept the statement before recording",
            description: "The Contact accepts the statement allowing the business to publish the video, before recording; kept word for word with its time as evidence. Recording starts only after.",
            input: z::object([("testimonial", z::string().min(22).max(512))]),
            output: z::object([("businessName", z::string()), ("statement", z::string()), ("status", z::enumeration(&["open", "received", "withdrawn", "expired"]).describe("open: a video can be recorded; received: one was; withdrawn: the permission was withdrawn; expired: the link no longer records.")), ("accepted", z::boolean().describe("Whether the statement was accepted: recording starts only after.")), ("acceptedAt", instant().nullable()), ("maxSeconds", z::number().int()), ("expiresAt", instant())]),
            tables: vec!["video_testimonials"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("An accepted statement is evidence; the Contact withdraws the permission through the same link."),
            principals: vec![PrincipalKind::Visitor],
            permission: Permission { module: "reputation", action: RoleAction::Create },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Contact's own video and permission.") },
            examples: vec![json!({ "testimonial": "vt-0123456789abcdefghijklmnop" })],
            visitor: Some(visitor()),
            handler: handler(testimonials_accept),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "testimonials.upload",
            title: "Send a recorded video testimonial",
            description: "The Contact's recorded video (an MP4 or WebM file in base64, at most 3 minutes), once the statement is accepted. A longer video is refused naming the limit, and nothing is kept. It arrives for review, and a workflow can start on it.",
            input: z::object([("testimonial", z::string().min(22).max(512)), ("contentBase64", z::string().min(1).max(62914568)), ("durationSeconds", z::number().gt(0).describe("The length of the recording, as the recorder measured it."))]),
            output: z::object([("businessName", z::string()), ("statement", z::string()), ("status", z::enumeration(&["open", "received", "withdrawn", "expired"]).describe("open: a video can be recorded; received: one was; withdrawn: the permission was withdrawn; expired: the link no longer records.")), ("accepted", z::boolean().describe("Whether the statement was accepted: recording starts only after.")), ("acceptedAt", instant().nullable()), ("maxSeconds", z::number().int()), ("expiresAt", instant())]),
            tables: vec!["video_testimonials", "owned_files"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A received video stays until the business rejects it or the Contact withdraws the permission."),
            principals: vec![PrincipalKind::Visitor],
            permission: Permission { module: "reputation", action: RoleAction::Create },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Contact's own video and permission.") },
            examples: vec![json!({ "testimonial": "vt-0123456789abcdefghijklmnop", "contentBase64": "AAAAGGZ0eXBtcDQyAAAAAG1wNDJpc29t", "durationSeconds": 42 })],
            visitor: Some(visitor()),
            handler: handler(testimonials_upload),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "testimonials.withdraw",
            title: "Withdraw the permission to publish a video testimonial",
            description: "The Contact withdraws, through the link, the permission given in the statement: the video is taken down from every widget and site at once, and the withdrawal is kept beside the statement.",
            input: z::object([("testimonial", z::string().min(22).max(512))]),
            output: z::object([("businessName", z::string()), ("statement", z::string()), ("status", z::enumeration(&["open", "received", "withdrawn", "expired"]).describe("open: a video can be recorded; received: one was; withdrawn: the permission was withdrawn; expired: the link no longer records.")), ("accepted", z::boolean().describe("Whether the statement was accepted: recording starts only after.")), ("acceptedAt", instant().nullable()), ("maxSeconds", z::number().int()), ("expiresAt", instant())]),
            tables: vec!["video_testimonials", "owned_files"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A withdrawal is the Contact's own; they may record a new video through a new link."),
            principals: vec![PrincipalKind::Visitor],
            permission: Permission { module: "reputation", action: RoleAction::Create },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Contact's own video and permission.") },
            examples: vec![json!({ "testimonial": "vt-0123456789abcdefghijklmnop" })],
            visitor: Some(visitor()),
            handler: handler(testimonials_withdraw),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "testimonials.erase-linked",
            title: "Erase a gone Contact's video testimonials",
            description: "The platform's own job: once a Contact is erased, or purged from the trash, erases every video testimonial they recorded or were asked for: the video's bytes, its name and the statement's evidence go, and the link stops working. A purge also empties what they answered in ad forms.",
            input: z::object([("eventId", z::uuid()), ("type", z::string().min(1)), ("recordKind", z::string().min(1).nullable()), ("recordId", z::uuid().nullable()), ("missed", z::boolean().optional())]),
            output: z::object([("testimonials", z::number().int())]),
            tables: vec!["video_testimonials", "owned_files", "ad_leads"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Erasure is permanent."),
            principals: vec![PrincipalKind::System],
            permission: Permission { module: "reputation", action: RoleAction::Delete },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Contact's own video and permission.") },
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": "contacts.erased", "recordKind": "contact", "recordId": EXAMPLE_ID })],
            platform_calls: vec!["contacts.erasures.get"],
            on_events: vec!["contacts.erased", PURGED],
            when_paused: Some(WhenPaused::Hold),
            handler: handler(testimonials_erase_linked),
            ..Tool::default()
        }),
    ]
}
