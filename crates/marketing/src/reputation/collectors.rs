// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use madops_base::attention::app_link;
use madops_base::context::{BusinessEventInput, CallResult, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ToolError};
use madops_base::kit::attempts::{AttemptRule, define_attempt_limit};
use madops_base::kit::db::{NewPublicToken, add_public_token};
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, Place, db_of, invalid, not_found, place_of, record_tool};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, AttemptLimit, CopyRule, Permission, PublicToken, RoleAction, Tool, UndoRule, VisitorEntry, handler};
use madops_base::z::{self, Schema};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::marketing::common::instant;
use crate::objects::{ObjectKind, Remove, Row, change_row, field, id_of, insert_row, iso_or_null, js_number_value, js_slice, js_trim, load_row, log_change, number, obj, principal_of, row_of, rows_of, text};
use crate::reputation::testimonials::{MAX_BYTES, MAX_SECONDS, TESTIMONIAL, checked_video, files_of, sha256, store_video, withdraw_by_contact};

pub static COLLECTOR: ObjectKind = ObjectKind { stamped: true, ..ObjectKind::new("video-collector", "video_collectors", &["name", "status", "config", "business_name", "deleted_at"], Remove::Trash) };
pub const COLLECTOR_TOKEN: &str = "marketing.video-collector";
const UPSERT: &str = "contacts.upsert";
const CONSENT: &str = "consent.record";
const THEME: &str = "brands.theme.get";
const SETTINGS: &str = "settings.get";
static SUBMIT_LIMIT: LazyLock<AttemptLimit> = LazyLock::new(|| {
    define_attempt_limit(
        "reputation.collector-submit",
        "place",
        AttemptRule { slow_after: None, pause_after: 6, pause_ms: 30 * 60_000, quiet_ms: 3_600_000 },
        "refuse",
        "none",
        "Too many videos came from here at once; try again in a little while.",
    )
});
static PHONE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\+?[0-9 ()-]{6,40}$").expect("a fixed pattern"));
const RESPONSE_STATUSES: [&str; 4] = ["waiting-review", "approved", "rejected", "withdrawn"];

fn line(max: usize) -> Schema {
    z::string().trim().max(max)
}

fn words(max: usize) -> Schema {
    z::string().max(max)
}

fn hex() -> Schema {
    z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB."))
}

fn picture() -> Schema {
    z::string().trim().max(2000).regex("^https?:\\/\\/\\S+$", Some("Use the address of a picture (https://...)."))
}

fn config_schema() -> Schema {
    z::object([
        (
            "welcome",
            z::object([
                ("title", line(200)),
                ("spokesperson", z::object([("enabled", z::boolean()), ("photoUrl", picture().nullable()), ("name", line(200)), ("title", line(200))])),
                ("howItWorksTitle", line(200)),
                ("howItWorks", words(2000)),
                ("message", words(2000)),
            ]),
        ),
        ("questions", z::object([("items", z::array(line(500).min(1)).min(1).max(3)), ("hideRecord", z::boolean()), ("hideUpload", z::boolean())])),
        ("attribution", z::object([("headline", line(200)), ("message", words(2000))])),
        ("thankYou", z::object([("headline", line(200)), ("message", words(2000)), ("email", z::union(vec![z::literal(json!("")), z::email().max(320)]))])),
        (
            "look",
            z::object([
                ("logo", z::object([("enabled", z::boolean()), ("url", picture().nullable()), ("whiteBackground", z::boolean())])),
                ("colours", z::object([("background", hex()), ("text", hex()), ("secondaryText", hex()), ("accent", hex()), ("buttonText", hex())])),
            ]),
        ),
    ])
}

pub fn collector_statement_for(business: &str) -> String {
    let trimmed = js_trim(business);
    let who = if trimmed.is_empty() { "this business".to_owned() } else { trimmed };
    format!(
        "By sending this video, I allow {who} to publish it, with my first name and the initial of my last name, on its website, its review widgets and its social pages. I recorded it myself. I may withdraw this permission at any time, through the link shown once it is sent or by asking {who}; the video is then taken down."
    )
}

pub fn consent_wording_for(business: &str) -> String {
    let trimmed = js_trim(business);
    let who = if trimmed.is_empty() { "this business".to_owned() } else { trimmed };
    format!("Yes, {who} may email me news and offers. I can unsubscribe at any time.")
}

fn defaults(business: &str) -> Value {
    json!({
        "welcome": {
            "title": "Share your story with us",
            "spokesperson": { "enabled": true, "photoUrl": null, "name": js_slice(&js_trim(business), 0, Some(200)), "title": "" },
            "howItWorksTitle": "",
            "howItWorks": "",
            "message": "Thank you for choosing us. A short video from you helps other people decide, and it means a lot to our team.",
        },
        "questions": { "items": ["What made you choose us?", "How was your experience?", "Would you recommend us, and why?"], "hideRecord": false, "hideUpload": false },
        "attribution": { "headline": "About you", "message": "" },
        "thankYou": { "headline": "Thank you", "message": "Your video is on its way to our team.", "email": "" },
        "look": {
            "logo": { "enabled": false, "url": null, "whiteBackground": false },
            "colours": { "background": "#FFFFFF", "text": "#000000", "secondaryText": "#475467", "accent": "#155EEF", "buttonText": "#FFFFFF" },
        },
    })
}

fn merged(base: &Value, patch: &Value) -> Value {
    let (Some(base_map), Some(patch_map)) = (base.as_object(), patch.as_object()) else {
        return if patch.is_object() { patch.clone() } else { base.clone() };
    };
    let mut out = base_map.clone();
    for (key, value) in patch_map {
        let next = match (value.is_object(), base_map.get(key)) {
            (true, Some(under)) if under.is_object() => merged(under, value),
            _ => value.clone(),
        };
        out.insert(key.clone(), next);
    }
    Value::Object(out)
}

fn merge_onto(base: &Value, patch: &Value) -> Value {
    if patch.is_object() { merged(base, patch) } else { base.clone() }
}

fn config_from(base: &Value, parts: &Value) -> Result<Value, Error> {
    let next = match config_schema().parse(&merge_onto(base, parts)) {
        Ok(next) => next,
        Err(issues) => {
            let issue = issues.first();
            let path = issue.map(|i| i.path.iter().map(ToString::to_string).collect::<Vec<_>>().join(".")).filter(|p| !p.is_empty()).unwrap_or_else(|| "config".into());
            let message = issue.map_or_else(|| "This is not a valid Video collector.".to_owned(), |i| i.message.clone());
            return Err(invalid(&path, message).into());
        }
    };
    if next["questions"]["hideRecord"] == json!(true) && next["questions"]["hideUpload"] == json!(true) {
        return Err(invalid("questions.hideUpload", "At least one of the record and upload buttons stays shown.").into());
    }
    Ok(next)
}

fn config_of(row: &Row) -> Value {
    let business = text(field(row, "business_name"));
    config_schema().parse(&merge_onto(&defaults(&business), field(row, "config"))).unwrap_or_else(|_| defaults(&business))
}

async fn host_of(ctx: &Ctx, strict: bool) -> Result<String, Error> {
    let theme = ctx.tools().call(THEME, json!({})).await?;
    let host = match &theme {
        CallResult::Ok { data, .. } => data.get("appHost").cloned(),
        CallResult::Err(error) if strict => return Err(error.clone().into()),
        CallResult::Err(_) => None,
    };
    match host {
        Some(Value::String(host)) if !host.is_empty() => Ok(host),
        _ if strict => Err(ToolError::internal("The Brand's app host could not be read.").into()),
        _ => Ok("video.invalid".into()),
    }
}

fn page_link(host: &str, slug: &str) -> Result<String, Error> {
    app_link(host, &format!("/video/{slug}"))
}

async fn business_name(ctx: &Ctx) -> Result<String, Error> {
    Ok(match ctx.tools().call(SETTINGS, json!({ "key": "general.business-name" })).await? {
        CallResult::Ok { data, .. } => data.get("value").and_then(Value::as_str).map(|v| js_slice(&js_trim(v), 0, Some(200))).unwrap_or_default(),
        CallResult::Err(_) => String::new(),
    })
}

fn place_params(place: &Place) -> Vec<Param> {
    vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())]
}

fn epoch() -> String {
    madops_base::json::iso_ms(0)
}

#[derive(Default)]
struct Stats {
    count: Value,
    recent: Vec<Value>,
}

async fn stats_of(db: &Db, place: &Place, ids: &[String]) -> Result<HashMap<String, Stats>, Error> {
    let mut out: HashMap<String, Stats> = ids.iter().map(|id| (id.clone(), Stats { count: json!(0), recent: Vec::new() })).collect();
    if ids.is_empty() {
        return Ok(out);
    }
    let mut params = place_params(place);
    params.push(Param::array(ids));
    let counted = rows_of(
        &db.query(
            "SELECT collector_id, count(*)::int AS n FROM video_testimonials WHERE sub_account_id = $1 AND account_id = $2 AND collector_id = ANY ($3::uuid[]) AND status <> 'erased' GROUP BY collector_id",
            &params,
        )
        .await?,
    );
    for c in &counted {
        if let Some(stats) = out.get_mut(&z::value_string(field(c, "collector_id"))) {
            stats.count = js_number_value(number(field(c, "n")));
        }
    }
    let newest = rows_of(
        &db.query(
            "SELECT * FROM (SELECT t.*, row_number() OVER (PARTITION BY collector_id ORDER BY received_at DESC, id DESC) AS place_in_line
        FROM video_testimonials t WHERE sub_account_id = $1 AND account_id = $2 AND collector_id = ANY ($3::uuid[]) AND status <> 'erased' AND received_at IS NOT NULL) x
      WHERE place_in_line <= 3 ORDER BY received_at DESC, id DESC",
            &params,
        )
        .await?,
    );
    for r in &newest {
        let Some(status) = field(r, "status").as_str().filter(|s| RESPONSE_STATUSES.contains(s)) else { continue };
        if let Some(stats) = out.get_mut(&z::value_string(field(r, "collector_id"))) {
            stats.recent.push(json!({ "id": id_of(r), "author": text(field(r, "author")), "status": status, "receivedAt": iso_or_null(field(r, "received_at")).unwrap_or_else(epoch) }));
        }
    }
    Ok(out)
}

fn with_config(head: Vec<(&str, Value)>, config: Value, tail: Vec<(&str, Value)>) -> Value {
    let mut out = Map::new();
    for (k, v) in head {
        out.insert(k.into(), v);
    }
    if let Value::Object(config) = config {
        out.extend(config);
    }
    for (k, v) in tail {
        out.insert(k.into(), v);
    }
    Value::Object(out)
}

fn collector_out(host: &str, row: &Row, stats: Option<&Stats>) -> Result<Value, Error> {
    let business = text(field(row, "business_name"));
    let created_by = text(field(row, "created_by"));
    Ok(with_config(
        vec![
            ("id", json!(id_of(row))),
            ("name", json!(text(field(row, "name")))),
            ("status", json!(if field(row, "status").as_str() == Some("draft") { "draft" } else { "published" })),
            ("url", json!(page_link(host, &text(field(row, "slug")))?)),
        ],
        config_of(row),
        vec![
            ("statement", json!(collector_statement_for(&business))),
            ("consentWording", json!(consent_wording_for(&business))),
            ("responses", stats.map_or(json!(0), |s| s.count.clone())),
            ("recent", json!(stats.map_or_else(Vec::new, |s| s.recent.clone()))),
            ("createdByUserId", json!(created_by.strip_prefix("user:"))),
            ("createdAt", json!(iso_or_null(field(row, "created_at")).unwrap_or_else(epoch))),
            ("updatedAt", json!(iso_or_null(field(row, "updated_at")).unwrap_or_else(epoch))),
        ],
    ))
}

async fn answer(ctx: &Ctx, row: &Row) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let host = host_of(ctx, false).await?;
    let stats = stats_of(db_of(ctx)?, &place, &[id_of(row)]).await?;
    collector_out(&host, row, stats.get(&id_of(row)))
}

async fn live_collector(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Row, Error> {
    let row = load_row(db, place, &COLLECTOR, id, lock).await?;
    row.filter(|r| field(r, "deleted_at").is_null()).ok_or_else(|| not_found().into())
}

async fn by_slug(db: &Db, place: &Place, slug: &str) -> Result<Row, Error> {
    let mut params = place_params(place);
    params.push(Param::from(slug));
    db.query("SELECT * FROM video_collectors WHERE sub_account_id = $1 AND account_id = $2 AND slug = $3", &params).await?.first().map(row_of).ok_or_else(|| not_found().into())
}

pub async fn collector_link(ctx: &Ctx, collector_id: &str) -> Result<String, Error> {
    let row = live_collector(db_of(ctx)?, &place_of(&ctx.tenant)?, collector_id, false).await?;
    if field(&row, "status").as_str() != Some("published") {
        return Err(invalid("collectorId", "This Video collector is a draft, so its link opens nothing; publish it first (testimonials.collectors.update with status published).").into());
    }
    page_link(&host_of(ctx, false).await?, &text(field(&row, "slug")))
}

fn response_of(row: &Row) -> Value {
    json!({
        "status": if field(row, "status").as_str() == Some("withdrawn") { "withdrawn" } else { "received" },
        "receivedAt": iso_or_null(field(row, "received_at")).unwrap_or_else(epoch),
        "withdrawnAt": iso_or_null(field(row, "withdrawn_at")),
    })
}

async fn response_by_secret(db: &Db, place: &Place, collector_id: &str, secret: &str, lock: bool) -> Result<Row, Error> {
    let mut params = place_params(place);
    params.extend([Param::from(collector_id), Param::from(sha256(secret))]);
    let sql = format!(
        "SELECT * FROM video_testimonials WHERE sub_account_id = $1 AND account_id = $2 AND collector_id = $3 AND link_sha256 = $4 AND status <> 'erased' {}",
        if lock { "FOR UPDATE" } else { "" }
    );
    db.query(&sql, &params).await?.first().map(row_of).ok_or_else(|| not_found().into())
}

fn collector_visitor(may_call: Vec<&'static str>) -> VisitorEntry {
    VisitorEntry {
        turnstile: false,
        token: Arc::new(|input: &Value| Some(PublicToken { kind: COLLECTOR_TOKEN.into(), value: text(input.get("collector").unwrap_or(&Value::Null)) })),
        host: false,
        portal_host: false,
        form_on: None,
        may_call,
        own_object: false,
        proves: None,
        allowed_hosts: None,
    }
}

fn parts_of(input: &Value) -> Value {
    let mut parts = Map::new();
    for key in ["welcome", "questions", "attribution", "thankYou", "look"] {
        if let Some(v) = input.get(key) {
            parts.insert(key.into(), v.clone());
        }
    }
    Value::Object(parts)
}

async fn collectors_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let business = business_name(&ctx).await?;
    let config = config_from(&defaults(&business), &parts_of(&input))?;
    let slug = add_public_token(db, &NewPublicToken { kind: COLLECTOR_TOKEN.into(), value: None, expires_at: None, uuid: false }).await?;
    let row = insert_row(
        db,
        &place,
        &COLLECTOR,
        &obj(vec![
            ("id", json!(madops_base::ids::new_id())),
            ("name", input["name"].clone()),
            ("slug", json!(slug)),
            ("status", input.get("status").cloned().unwrap_or_else(|| json!("published"))),
            ("config", config),
            ("business_name", json!(business)),
            ("created_by", json!(principal_of(&ctx))),
        ]),
    )
    .await?;
    log_change(&ctx, &COLLECTOR, None, &row);
    answer(&ctx, &row).await
}

async fn collectors_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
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
    let mut params = place_params(&place);
    params.push(Param::from_value(&words));
    let found = rows_of(
        &db.query("SELECT * FROM video_collectors WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND ($3::text IS NULL OR name ILIKE $3) ORDER BY created_at DESC, id DESC", &params)
            .await?,
    );
    let ids: Vec<String> = found.iter().map(id_of).collect();
    let stats = stats_of(db, &place, &ids).await?;
    let host = host_of(&ctx, false).await?;
    let mut out = Vec::new();
    for r in &found {
        out.push(collector_out(&host, r, stats.get(&id_of(r)))?);
    }
    Ok(json!({ "collectors": out }))
}

async fn collectors_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = live_collector(db_of(&ctx)?, &place_of(&ctx.tenant)?, &text(&input["id"]), false).await?;
    answer(&ctx, &row).await
}

async fn collectors_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = live_collector(db, &place, &text(&input["id"]), true).await?;
    let mut values = obj(vec![("config", config_from(&config_of(&before), &parts_of(&input))?)]);
    if let Some(name) = input.get("name") {
        values.insert("name".into(), name.clone());
    }
    if let Some(status) = input.get("status") {
        values.insert("status".into(), status.clone());
    }
    let business = business_name(&ctx).await?;
    if !business.is_empty() || text(field(&before, "business_name")).is_empty() {
        values.insert("business_name".into(), json!(business));
    }
    let (row, changed) = change_row(&ctx, db, &place, &COLLECTOR, &before, &values, false).await?;
    let out = answer(&ctx, &row).await?;
    Ok(if changed { out } else { kept(&ctx, out) })
}

async fn collectors_clone(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let from = live_collector(db, &place, &text(&input["id"]), false).await?;
    let business = business_name(&ctx).await?;
    let slug = add_public_token(db, &NewPublicToken { kind: COLLECTOR_TOKEN.into(), value: None, expires_at: None, uuid: false }).await?;
    let name = input.get("name").and_then(Value::as_str).map_or_else(|| format!("{} (copy)", js_slice(&text(field(&from, "name")), 0, Some(192))), str::to_owned);
    let row = insert_row(
        db,
        &place,
        &COLLECTOR,
        &obj(vec![
            ("id", json!(madops_base::ids::new_id())),
            ("name", json!(name)),
            ("slug", json!(slug)),
            ("status", json!(if field(&from, "status").as_str() == Some("draft") { "draft" } else { "published" })),
            ("config", config_of(&from)),
            ("business_name", json!(if business.is_empty() { text(field(&from, "business_name")) } else { business })),
            ("created_by", json!(principal_of(&ctx))),
        ]),
    )
    .await?;
    log_change(&ctx, &COLLECTOR, None, &row);
    answer(&ctx, &row).await
}

async fn collectors_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some(before) = load_row(db, &place, &COLLECTOR, &text(&input["id"]), true).await? else { return Err(not_found().into()) };
    if !field(&before, "deleted_at").is_null() {
        return Ok(kept(&ctx, answer(&ctx, &before).await?));
    }
    let (row, _) = change_row(&ctx, db, &place, &COLLECTOR, &before, &obj(vec![("deleted_at", json!(madops_base::json::iso_ms(ctx.now())))]), false).await?;
    answer(&ctx, &row).await
}

fn page_of(row: &Row, response: Value) -> Value {
    let business = text(field(row, "business_name"));
    with_config(
        vec![("businessName", json!(business))],
        config_of(row),
        vec![
            ("statement", json!(collector_statement_for(&business))),
            ("consentWording", json!(consent_wording_for(&business))),
            ("maxSeconds", json!(MAX_SECONDS as i64)),
            ("maxBytes", json!(MAX_BYTES)),
            ("response", response),
        ],
    )
}

async fn collectors_open(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = by_slug(db, &place, &text(&input["collector"])).await?;
    if let Some(secret) = input.get("response").and_then(Value::as_str) {
        let response = response_by_secret(db, &place, &id_of(&row), secret, false).await?;
        return Ok(page_of(&row, response_of(&response)));
    }
    if !field(&row, "deleted_at").is_null() || field(&row, "status").as_str() != Some("published") {
        return Err(not_found().into());
    }
    Ok(page_of(&row, Value::Null))
}

async fn collectors_submit(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let deps = files_of(&ctx);
    if let Some(address) = ctx.client_address.as_deref().filter(|a| !a.is_empty()) {
        ctx.services.count_attempt(SUBMIT_LIMIT.name, address).await?;
    }
    let collector = by_slug(db, &place, &text(&input["collector"])).await?;
    if !field(&collector, "deleted_at").is_null() || field(&collector, "status").as_str() != Some("published") {
        return Err(not_found().into());
    }
    let phone = input.get("phone").and_then(Value::as_str).filter(|p| !p.is_empty()).map(str::to_owned);
    if let Some(phone) = &phone
        && !PHONE.is_match(phone)
    {
        return Err(invalid("phone", format!("{phone} is not a phone number.")).into());
    }
    let video = checked_video(&deps, &text(&input["contentBase64"]), input["durationSeconds"].as_f64().unwrap_or(0.0))?;
    let host = host_of(&ctx, true).await?;
    let page = page_link(&host, &text(field(&collector, "slug")))?;
    let email = text(&input["email"]);
    let typed = madops_base::shared::person_name::split_name(&text(&input["name"]));
    let first = typed.first_name.clone().unwrap_or_default();
    let last = typed.last_name.clone().unwrap_or_default();
    let mut ask = obj(vec![("email", json!(email))]);
    if let Some(phone) = &phone {
        ask.insert("phone".into(), json!(phone));
    }
    if let Some(first) = &typed.first_name {
        ask.insert("firstName".into(), json!(first));
    }
    if let Some(last) = &typed.last_name {
        ask.insert("lastName".into(), json!(last));
    }
    ask.insert("fillBlankName".into(), json!(true));
    let contact_id = match ctx.tools().call(UPSERT, Value::Object(ask)).await? {
        CallResult::Ok { data, .. } => text(&data["contact"]["id"]),
        CallResult::Err(error) => return Err(error.into()),
    };
    let business = text(field(&collector, "business_name"));
    let ticked = input.get("marketingConsent") == Some(&json!(true));
    if ticked {
        let recorded = ctx
            .tools()
            .call(
                CONSENT,
                json!({
                    "kind": "consent",
                    "channel": "email",
                    "purpose": "marketing",
                    "source": "web-form",
                    "wording": consent_wording_for(&business),
                    "destination": { "email": email },
                    "evidence": { "pageUrl": page },
                }),
            )
            .await?;
        if let CallResult::Err(error) = recorded {
            return Err(error.into());
        }
    }
    let id = madops_base::ids::new_id();
    let secret = URL_SAFE_NO_PAD.encode(madops_base::identity::crypto::random_bytes(24));
    let now = madops_base::json::iso_ms(ctx.now());
    let file_id = store_video(&ctx, &place, &deps, &id, &video).await?;
    let initial = if last.is_empty() { String::new() } else { format!("{}.", js_slice(&last, 0, Some(1))) };
    let author = js_slice(&[first, initial].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" "), 0, Some(200));
    let row = insert_row(
        db,
        &place,
        &TESTIMONIAL,
        &obj(vec![
            ("id", json!(id)),
            ("contact_id", json!(contact_id)),
            ("author", json!(author)),
            ("channel", Value::Null),
            ("send_status", Value::Null),
            ("link_sha256", json!(sha256(&secret))),
            ("link_secret_id", Value::Null),
            ("expires_at", json!(now)),
            ("status", json!("waiting-review")),
            ("business_name", json!(business)),
            ("statement", json!(collector_statement_for(&business))),
            ("accepted_at", json!(now)),
            ("accepted_from", json!(ctx.client_address.as_deref().map(sha256))),
            ("file_id", json!(file_id)),
            ("content_type", json!(video.content_type)),
            ("size_bytes", json!(video.content.len())),
            ("duration_seconds", js_number_value(video.duration_seconds)),
            ("received_at", json!(now)),
            ("requested_by", json!(principal_of(&ctx))),
            ("collector_id", json!(id_of(&collector))),
            ("marketing_consent", json!(ticked)),
        ]),
    )
    .await?;
    log_change(&ctx, &TESTIMONIAL, None, &row);
    let mut event = BusinessEventInput::new("reputation.video-testimonial.received", obj(vec![("testimonialId", json!(id)), ("contactId", json!(contact_id))]));
    event.record_kind = Some("contact".into());
    event.record_id = Some(contact_id);
    ctx.activity.event(event);
    Ok(json!({ "received": true, "response": response_of(&row), "withdrawUrl": format!("{page}?response={secret}") }))
}

async fn collectors_withdraw(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let collector = by_slug(db, &place, &text(&input["collector"])).await?;
    let row = response_by_secret(db, &place, &id_of(&collector), &text(&input["response"]), true).await?;
    if field(&row, "status").as_str() == Some("withdrawn") {
        return Ok(kept(&ctx, json!({ "response": response_of(&row) })));
    }
    let after = withdraw_by_contact(&ctx, &place, &row).await?;
    Ok(json!({ "response": response_of(&after) }))
}

pub fn collector_tools() -> Vec<Tool> {
    vec![
        // testimonials.collectors.create
        record_tool(Tool {
            name: "testimonials.collectors.create",
            title: "Create a Video collector",
            description: "Creates a Video collector: a page anyone with its link opens to record or upload a video testimonial (at most 3 minutes), leave their name, email and phone, and allow the business to publish it. It starts with ready words and colours, published, so its link works at once; any part given (welcome, questions, attribution, thankYou, look) replaces the default. Responses arrive for review in testimonials.list.",
            input: z::object([("name", z::string().trim().max(200).min(1)), ("status", z::enumeration(&["draft", "published"]).optional()), ("welcome", z::object([("title", z::string().trim().max(200).describe("The title visitors see, which may differ from the internal name.").optional()), ("spokesperson", z::object([("enabled", z::boolean().describe("Whether the welcome page shows a person of the business.").optional()), ("photoUrl", z::string().trim().max(2000).regex("^https?:\\/\\/\\S+$", Some("Use the address of a picture (https://...).")).nullable().optional()), ("name", z::string().trim().max(200).optional()), ("title", z::string().trim().max(200).describe("Their job title, or an email.").optional())]).optional().optional()), ("howItWorksTitle", z::string().trim().max(200).optional()), ("howItWorks", z::string().max(2000).optional()), ("message", z::string().max(2000).describe("The welcome message.").optional())]).optional()), ("questions", z::object([("items", z::array(z::string().trim().max(500).min(1)).min(1).max(3).describe("One to three questions, asked in order while the visitor records.").optional()), ("hideRecord", z::boolean().describe("Hides the record button: visitors upload a file. At least one of the two buttons stays shown.").optional()), ("hideUpload", z::boolean().describe("Hides the upload button: visitors record in the browser.").optional())]).optional()), ("attribution", z::object([("headline", z::string().trim().max(200).optional()), ("message", z::string().max(2000).optional())]).optional()), ("thankYou", z::object([("headline", z::string().trim().max(200).optional()), ("message", z::string().max(2000).optional()), ("email", z::union(vec![z::literal(json!("")), z::email().max(320)]).describe("The spokesperson's email shown under the thanks; empty for none.").optional())]).optional()), ("look", z::object([("logo", z::object([("enabled", z::boolean().optional()), ("url", z::string().trim().max(2000).regex("^https?:\\/\\/\\S+$", Some("Use the address of a picture (https://...).")).nullable().optional()), ("whiteBackground", z::boolean().describe("A white tile behind the logo.").optional())]).optional().optional()), ("colours", z::object([("background", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB.")).optional()), ("text", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB.")).optional()), ("secondaryText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB.")).optional()), ("accent", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB.")).optional()), ("buttonText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB.")).optional())]).optional().optional())]).optional())]),
            output: z::object([("id", ID.clone()), ("name", z::string().describe("The internal name; visitors see welcome.title.")), ("status", z::enumeration(&["draft", "published"]).describe("published: its link opens it; draft: its link opens nothing.")), ("url", z::string().describe("Its public page, on the Brand's app host.")), ("welcome", z::object([("title", z::string().trim().max(200).describe("The title visitors see, which may differ from the internal name.")), ("spokesperson", z::object([("enabled", z::boolean().describe("Whether the welcome page shows a person of the business.")), ("photoUrl", z::string().trim().max(2000).regex("^https?:\\/\\/\\S+$", Some("Use the address of a picture (https://...).")).nullable()), ("name", z::string().trim().max(200)), ("title", z::string().trim().max(200).describe("Their job title, or an email."))])), ("howItWorksTitle", z::string().trim().max(200)), ("howItWorks", z::string().max(2000)), ("message", z::string().max(2000).describe("The welcome message."))])), ("questions", z::object([("items", z::array(z::string().trim().max(500).min(1)).min(1).max(3).describe("One to three questions, asked in order while the visitor records.")), ("hideRecord", z::boolean().describe("Hides the record button: visitors upload a file. At least one of the two buttons stays shown.")), ("hideUpload", z::boolean().describe("Hides the upload button: visitors record in the browser."))])), ("attribution", z::object([("headline", z::string().trim().max(200)), ("message", z::string().max(2000))])), ("thankYou", z::object([("headline", z::string().trim().max(200)), ("message", z::string().max(2000)), ("email", z::union(vec![z::literal(json!("")), z::email().max(320)]).describe("The spokesperson's email shown under the thanks; empty for none."))])), ("look", z::object([("logo", z::object([("enabled", z::boolean()), ("url", z::string().trim().max(2000).regex("^https?:\\/\\/\\S+$", Some("Use the address of a picture (https://...).")).nullable()), ("whiteBackground", z::boolean().describe("A white tile behind the logo."))])), ("colours", z::object([("background", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB."))), ("text", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB."))), ("secondaryText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB."))), ("accent", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB."))), ("buttonText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB.")))]))])), ("statement", z::string().describe("The statement shown beside the send button, which sending accepts.")), ("consentWording", z::string().describe("The words of the marketing consent box on its attribution page.")), ("responses", z::number().int().describe("Videos received through it, withdrawn ones included.")), ("recent", z::array(z::object([("id", ID.clone()), ("author", z::string()), ("status", z::enumeration(&["waiting-review", "approved", "rejected", "withdrawn"])), ("receivedAt", instant())])).describe("Its newest three responses.")), ("createdByUserId", ID.clone().nullable()), ("createdAt", instant()), ("updatedAt", instant())]),
            tables: vec!["video_collectors"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "reputation", action: RoleAction::Create },
            copy: CopyRule { snapshots: "copy", shared_items: "not-applicable", reason: Some("The Sub-account's own Video collectors.") },
            examples: vec![json!({ "name": "Happy customers" }), json!({ "name": "After the kitchen fit", "questions": { "items": ["How did the fitting go?"] } })],
            includes: vec!["brands.theme.get", "settings.get"],
            handler: handler(collectors_create),
            ..Tool::default()
        }),
        // testimonials.collectors.list
        record_tool(Tool {
            name: "testimonials.collectors.list",
            title: "List Video collectors",
            description: "The Sub-account's Video collectors, newest first, each with its link, pages, look, how many responses it received and its newest three. By words in the name (q).",
            input: madops_base::kit::list_query::with_query(z::object([("q", z::string().trim().max(200).optional())]), "q"),
            output: z::object([("collectors", z::array(z::object([("id", ID.clone()), ("name", z::string().describe("The internal name; visitors see welcome.title.")), ("status", z::enumeration(&["draft", "published"]).describe("published: its link opens it; draft: its link opens nothing.")), ("url", z::string().describe("Its public page, on the Brand's app host.")), ("welcome", z::object([("title", z::string().trim().max(200).describe("The title visitors see, which may differ from the internal name.")), ("spokesperson", z::object([("enabled", z::boolean().describe("Whether the welcome page shows a person of the business.")), ("photoUrl", z::string().trim().max(2000).regex("^https?:\\/\\/\\S+$", Some("Use the address of a picture (https://...).")).nullable()), ("name", z::string().trim().max(200)), ("title", z::string().trim().max(200).describe("Their job title, or an email."))])), ("howItWorksTitle", z::string().trim().max(200)), ("howItWorks", z::string().max(2000)), ("message", z::string().max(2000).describe("The welcome message."))])), ("questions", z::object([("items", z::array(z::string().trim().max(500).min(1)).min(1).max(3).describe("One to three questions, asked in order while the visitor records.")), ("hideRecord", z::boolean().describe("Hides the record button: visitors upload a file. At least one of the two buttons stays shown.")), ("hideUpload", z::boolean().describe("Hides the upload button: visitors record in the browser."))])), ("attribution", z::object([("headline", z::string().trim().max(200)), ("message", z::string().max(2000))])), ("thankYou", z::object([("headline", z::string().trim().max(200)), ("message", z::string().max(2000)), ("email", z::union(vec![z::literal(json!("")), z::email().max(320)]).describe("The spokesperson's email shown under the thanks; empty for none."))])), ("look", z::object([("logo", z::object([("enabled", z::boolean()), ("url", z::string().trim().max(2000).regex("^https?:\\/\\/\\S+$", Some("Use the address of a picture (https://...).")).nullable()), ("whiteBackground", z::boolean().describe("A white tile behind the logo."))])), ("colours", z::object([("background", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB."))), ("text", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB."))), ("secondaryText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB."))), ("accent", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB."))), ("buttonText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB.")))]))])), ("statement", z::string().describe("The statement shown beside the send button, which sending accepts.")), ("consentWording", z::string().describe("The words of the marketing consent box on its attribution page.")), ("responses", z::number().int().describe("Videos received through it, withdrawn ones included.")), ("recent", z::array(z::object([("id", ID.clone()), ("author", z::string()), ("status", z::enumeration(&["waiting-review", "approved", "rejected", "withdrawn"])), ("receivedAt", instant())])).describe("Its newest three responses.")), ("createdByUserId", ID.clone().nullable()), ("createdAt", instant()), ("updatedAt", instant())])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "reputation", action: RoleAction::View },
            copy: CopyRule { snapshots: "copy", shared_items: "not-applicable", reason: Some("The Sub-account's own Video collectors.") },
            examples: vec![json!({  }), json!({ "q": "customers" })],
            includes: vec!["brands.theme.get"],
            handler: madops_base::kit::list_query::query_as("q", handler(collectors_list)),
            ..Tool::default()
        }),
        // testimonials.collectors.get
        record_tool(Tool {
            name: "testimonials.collectors.get",
            title: "Read a Video collector",
            description: "One Video collector: its link, status, pages, look, the statement sending accepts, the marketing consent words, and its responses so far.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("id", ID.clone()), ("name", z::string().describe("The internal name; visitors see welcome.title.")), ("status", z::enumeration(&["draft", "published"]).describe("published: its link opens it; draft: its link opens nothing.")), ("url", z::string().describe("Its public page, on the Brand's app host.")), ("welcome", z::object([("title", z::string().trim().max(200).describe("The title visitors see, which may differ from the internal name.")), ("spokesperson", z::object([("enabled", z::boolean().describe("Whether the welcome page shows a person of the business.")), ("photoUrl", z::string().trim().max(2000).regex("^https?:\\/\\/\\S+$", Some("Use the address of a picture (https://...).")).nullable()), ("name", z::string().trim().max(200)), ("title", z::string().trim().max(200).describe("Their job title, or an email."))])), ("howItWorksTitle", z::string().trim().max(200)), ("howItWorks", z::string().max(2000)), ("message", z::string().max(2000).describe("The welcome message."))])), ("questions", z::object([("items", z::array(z::string().trim().max(500).min(1)).min(1).max(3).describe("One to three questions, asked in order while the visitor records.")), ("hideRecord", z::boolean().describe("Hides the record button: visitors upload a file. At least one of the two buttons stays shown.")), ("hideUpload", z::boolean().describe("Hides the upload button: visitors record in the browser."))])), ("attribution", z::object([("headline", z::string().trim().max(200)), ("message", z::string().max(2000))])), ("thankYou", z::object([("headline", z::string().trim().max(200)), ("message", z::string().max(2000)), ("email", z::union(vec![z::literal(json!("")), z::email().max(320)]).describe("The spokesperson's email shown under the thanks; empty for none."))])), ("look", z::object([("logo", z::object([("enabled", z::boolean()), ("url", z::string().trim().max(2000).regex("^https?:\\/\\/\\S+$", Some("Use the address of a picture (https://...).")).nullable()), ("whiteBackground", z::boolean().describe("A white tile behind the logo."))])), ("colours", z::object([("background", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB."))), ("text", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB."))), ("secondaryText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB."))), ("accent", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB."))), ("buttonText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB.")))]))])), ("statement", z::string().describe("The statement shown beside the send button, which sending accepts.")), ("consentWording", z::string().describe("The words of the marketing consent box on its attribution page.")), ("responses", z::number().int().describe("Videos received through it, withdrawn ones included.")), ("recent", z::array(z::object([("id", ID.clone()), ("author", z::string()), ("status", z::enumeration(&["waiting-review", "approved", "rejected", "withdrawn"])), ("receivedAt", instant())])).describe("Its newest three responses.")), ("createdByUserId", ID.clone().nullable()), ("createdAt", instant()), ("updatedAt", instant())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "reputation", action: RoleAction::View },
            copy: CopyRule { snapshots: "copy", shared_items: "not-applicable", reason: Some("The Sub-account's own Video collectors.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            includes: vec!["brands.theme.get"],
            handler: handler(collectors_get),
            ..Tool::default()
        }),
        // testimonials.collectors.update
        record_tool(Tool {
            name: "testimonials.collectors.update",
            title: "Change a Video collector",
            description: "Changes a Video collector's internal name, status (draft: its link opens nothing; published: it opens) or any part of its pages and look: each part given replaces what is stored, field by field (welcome.spokesperson, look.logo and look.colours too); questions.items replaces the whole list (one to three). At least one of the record and upload buttons stays shown. Visitors see a change at once. Undo puts the earlier version back.",
            input: z::object([("id", ID.clone()), ("name", z::string().trim().max(200).min(1).optional()), ("status", z::enumeration(&["draft", "published"]).optional()), ("welcome", z::object([("title", z::string().trim().max(200).describe("The title visitors see, which may differ from the internal name.").optional()), ("spokesperson", z::object([("enabled", z::boolean().describe("Whether the welcome page shows a person of the business.").optional()), ("photoUrl", z::string().trim().max(2000).regex("^https?:\\/\\/\\S+$", Some("Use the address of a picture (https://...).")).nullable().optional()), ("name", z::string().trim().max(200).optional()), ("title", z::string().trim().max(200).describe("Their job title, or an email.").optional())]).optional().optional()), ("howItWorksTitle", z::string().trim().max(200).optional()), ("howItWorks", z::string().max(2000).optional()), ("message", z::string().max(2000).describe("The welcome message.").optional())]).optional()), ("questions", z::object([("items", z::array(z::string().trim().max(500).min(1)).min(1).max(3).describe("One to three questions, asked in order while the visitor records.").optional()), ("hideRecord", z::boolean().describe("Hides the record button: visitors upload a file. At least one of the two buttons stays shown.").optional()), ("hideUpload", z::boolean().describe("Hides the upload button: visitors record in the browser.").optional())]).optional()), ("attribution", z::object([("headline", z::string().trim().max(200).optional()), ("message", z::string().max(2000).optional())]).optional()), ("thankYou", z::object([("headline", z::string().trim().max(200).optional()), ("message", z::string().max(2000).optional()), ("email", z::union(vec![z::literal(json!("")), z::email().max(320)]).describe("The spokesperson's email shown under the thanks; empty for none.").optional())]).optional()), ("look", z::object([("logo", z::object([("enabled", z::boolean().optional()), ("url", z::string().trim().max(2000).regex("^https?:\\/\\/\\S+$", Some("Use the address of a picture (https://...).")).nullable().optional()), ("whiteBackground", z::boolean().describe("A white tile behind the logo.").optional())]).optional().optional()), ("colours", z::object([("background", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB.")).optional()), ("text", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB.")).optional()), ("secondaryText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB.")).optional()), ("accent", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB.")).optional()), ("buttonText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB.")).optional())]).optional().optional())]).optional())]),
            output: z::object([("id", ID.clone()), ("name", z::string().describe("The internal name; visitors see welcome.title.")), ("status", z::enumeration(&["draft", "published"]).describe("published: its link opens it; draft: its link opens nothing.")), ("url", z::string().describe("Its public page, on the Brand's app host.")), ("welcome", z::object([("title", z::string().trim().max(200).describe("The title visitors see, which may differ from the internal name.")), ("spokesperson", z::object([("enabled", z::boolean().describe("Whether the welcome page shows a person of the business.")), ("photoUrl", z::string().trim().max(2000).regex("^https?:\\/\\/\\S+$", Some("Use the address of a picture (https://...).")).nullable()), ("name", z::string().trim().max(200)), ("title", z::string().trim().max(200).describe("Their job title, or an email."))])), ("howItWorksTitle", z::string().trim().max(200)), ("howItWorks", z::string().max(2000)), ("message", z::string().max(2000).describe("The welcome message."))])), ("questions", z::object([("items", z::array(z::string().trim().max(500).min(1)).min(1).max(3).describe("One to three questions, asked in order while the visitor records.")), ("hideRecord", z::boolean().describe("Hides the record button: visitors upload a file. At least one of the two buttons stays shown.")), ("hideUpload", z::boolean().describe("Hides the upload button: visitors record in the browser."))])), ("attribution", z::object([("headline", z::string().trim().max(200)), ("message", z::string().max(2000))])), ("thankYou", z::object([("headline", z::string().trim().max(200)), ("message", z::string().max(2000)), ("email", z::union(vec![z::literal(json!("")), z::email().max(320)]).describe("The spokesperson's email shown under the thanks; empty for none."))])), ("look", z::object([("logo", z::object([("enabled", z::boolean()), ("url", z::string().trim().max(2000).regex("^https?:\\/\\/\\S+$", Some("Use the address of a picture (https://...).")).nullable()), ("whiteBackground", z::boolean().describe("A white tile behind the logo."))])), ("colours", z::object([("background", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB."))), ("text", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB."))), ("secondaryText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB."))), ("accent", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB."))), ("buttonText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB.")))]))])), ("statement", z::string().describe("The statement shown beside the send button, which sending accepts.")), ("consentWording", z::string().describe("The words of the marketing consent box on its attribution page.")), ("responses", z::number().int().describe("Videos received through it, withdrawn ones included.")), ("recent", z::array(z::object([("id", ID.clone()), ("author", z::string()), ("status", z::enumeration(&["waiting-review", "approved", "rejected", "withdrawn"])), ("receivedAt", instant())])).describe("Its newest three responses.")), ("createdByUserId", ID.clone().nullable()), ("createdAt", instant()), ("updatedAt", instant())]),
            tables: vec!["video_collectors"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "reputation", action: RoleAction::Edit },
            copy: CopyRule { snapshots: "copy", shared_items: "not-applicable", reason: Some("The Sub-account's own Video collectors.") },
            examples: vec![json!({ "id": EXAMPLE_ID, "name": "Spring testimonials" }), json!({ "id": EXAMPLE_ID, "look": { "colours": { "accent": "#0E7C66" } } }), json!({ "id": EXAMPLE_ID, "status": "draft" })],
            includes: vec!["brands.theme.get", "settings.get"],
            handler: handler(collectors_update),
            ..Tool::default()
        }),
        // testimonials.collectors.clone
        record_tool(Tool {
            name: "testimonials.collectors.clone",
            title: "Clone a Video collector",
            description: "Makes a new Video collector with the same pages and look as another, under a new link and with no responses; its name is the one given, else the original's with \"(copy)\".",
            input: z::object([("id", ID.clone()), ("name", z::string().trim().max(200).min(1).optional())]),
            output: z::object([("id", ID.clone()), ("name", z::string().describe("The internal name; visitors see welcome.title.")), ("status", z::enumeration(&["draft", "published"]).describe("published: its link opens it; draft: its link opens nothing.")), ("url", z::string().describe("Its public page, on the Brand's app host.")), ("welcome", z::object([("title", z::string().trim().max(200).describe("The title visitors see, which may differ from the internal name.")), ("spokesperson", z::object([("enabled", z::boolean().describe("Whether the welcome page shows a person of the business.")), ("photoUrl", z::string().trim().max(2000).regex("^https?:\\/\\/\\S+$", Some("Use the address of a picture (https://...).")).nullable()), ("name", z::string().trim().max(200)), ("title", z::string().trim().max(200).describe("Their job title, or an email."))])), ("howItWorksTitle", z::string().trim().max(200)), ("howItWorks", z::string().max(2000)), ("message", z::string().max(2000).describe("The welcome message."))])), ("questions", z::object([("items", z::array(z::string().trim().max(500).min(1)).min(1).max(3).describe("One to three questions, asked in order while the visitor records.")), ("hideRecord", z::boolean().describe("Hides the record button: visitors upload a file. At least one of the two buttons stays shown.")), ("hideUpload", z::boolean().describe("Hides the upload button: visitors record in the browser."))])), ("attribution", z::object([("headline", z::string().trim().max(200)), ("message", z::string().max(2000))])), ("thankYou", z::object([("headline", z::string().trim().max(200)), ("message", z::string().max(2000)), ("email", z::union(vec![z::literal(json!("")), z::email().max(320)]).describe("The spokesperson's email shown under the thanks; empty for none."))])), ("look", z::object([("logo", z::object([("enabled", z::boolean()), ("url", z::string().trim().max(2000).regex("^https?:\\/\\/\\S+$", Some("Use the address of a picture (https://...).")).nullable()), ("whiteBackground", z::boolean().describe("A white tile behind the logo."))])), ("colours", z::object([("background", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB."))), ("text", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB."))), ("secondaryText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB."))), ("accent", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB."))), ("buttonText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB.")))]))])), ("statement", z::string().describe("The statement shown beside the send button, which sending accepts.")), ("consentWording", z::string().describe("The words of the marketing consent box on its attribution page.")), ("responses", z::number().int().describe("Videos received through it, withdrawn ones included.")), ("recent", z::array(z::object([("id", ID.clone()), ("author", z::string()), ("status", z::enumeration(&["waiting-review", "approved", "rejected", "withdrawn"])), ("receivedAt", instant())])).describe("Its newest three responses.")), ("createdByUserId", ID.clone().nullable()), ("createdAt", instant()), ("updatedAt", instant())]),
            tables: vec!["video_collectors"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "reputation", action: RoleAction::Create },
            copy: CopyRule { snapshots: "copy", shared_items: "not-applicable", reason: Some("The Sub-account's own Video collectors.") },
            examples: vec![json!({ "id": EXAMPLE_ID }), json!({ "id": EXAMPLE_ID, "name": "Happy customers, winter" })],
            includes: vec!["brands.theme.get", "settings.get"],
            handler: handler(collectors_clone),
            ..Tool::default()
        }),
        // testimonials.collectors.delete
        record_tool(Tool {
            name: "testimonials.collectors.delete",
            title: "Delete a Video collector",
            description: "Puts a Video collector in the trash: its link opens nothing, and its responses stay in testimonials.list (each visitor can still withdraw theirs). Undo brings it back.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("id", ID.clone()), ("name", z::string().describe("The internal name; visitors see welcome.title.")), ("status", z::enumeration(&["draft", "published"]).describe("published: its link opens it; draft: its link opens nothing.")), ("url", z::string().describe("Its public page, on the Brand's app host.")), ("welcome", z::object([("title", z::string().trim().max(200).describe("The title visitors see, which may differ from the internal name.")), ("spokesperson", z::object([("enabled", z::boolean().describe("Whether the welcome page shows a person of the business.")), ("photoUrl", z::string().trim().max(2000).regex("^https?:\\/\\/\\S+$", Some("Use the address of a picture (https://...).")).nullable()), ("name", z::string().trim().max(200)), ("title", z::string().trim().max(200).describe("Their job title, or an email."))])), ("howItWorksTitle", z::string().trim().max(200)), ("howItWorks", z::string().max(2000)), ("message", z::string().max(2000).describe("The welcome message."))])), ("questions", z::object([("items", z::array(z::string().trim().max(500).min(1)).min(1).max(3).describe("One to three questions, asked in order while the visitor records.")), ("hideRecord", z::boolean().describe("Hides the record button: visitors upload a file. At least one of the two buttons stays shown.")), ("hideUpload", z::boolean().describe("Hides the upload button: visitors record in the browser."))])), ("attribution", z::object([("headline", z::string().trim().max(200)), ("message", z::string().max(2000))])), ("thankYou", z::object([("headline", z::string().trim().max(200)), ("message", z::string().max(2000)), ("email", z::union(vec![z::literal(json!("")), z::email().max(320)]).describe("The spokesperson's email shown under the thanks; empty for none."))])), ("look", z::object([("logo", z::object([("enabled", z::boolean()), ("url", z::string().trim().max(2000).regex("^https?:\\/\\/\\S+$", Some("Use the address of a picture (https://...).")).nullable()), ("whiteBackground", z::boolean().describe("A white tile behind the logo."))])), ("colours", z::object([("background", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB."))), ("text", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB."))), ("secondaryText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB."))), ("accent", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB."))), ("buttonText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB.")))]))])), ("statement", z::string().describe("The statement shown beside the send button, which sending accepts.")), ("consentWording", z::string().describe("The words of the marketing consent box on its attribution page.")), ("responses", z::number().int().describe("Videos received through it, withdrawn ones included.")), ("recent", z::array(z::object([("id", ID.clone()), ("author", z::string()), ("status", z::enumeration(&["waiting-review", "approved", "rejected", "withdrawn"])), ("receivedAt", instant())])).describe("Its newest three responses.")), ("createdByUserId", ID.clone().nullable()), ("createdAt", instant()), ("updatedAt", instant())]),
            tables: vec!["video_collectors"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "reputation", action: RoleAction::Delete },
            copy: CopyRule { snapshots: "copy", shared_items: "not-applicable", reason: Some("The Sub-account's own Video collectors.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            includes: vec!["brands.theme.get"],
            handler: handler(collectors_delete),
            ..Tool::default()
        }),
        // testimonials.collectors.open
        record_tool(Tool {
            name: "testimonials.collectors.open",
            title: "Open a Video collector",
            description: "What a Video collector's link opens, with no sign-in: its pages and look, the statement sending the video accepts, the marketing consent words and the longest video taken. A draft or deleted collector is not found. With response (the secret in the link shown after sending), the visitor's own response, whether received or withdrawn, whatever the collector's state.",
            input: z::object([("collector", z::string().min(22).max(128)), ("response", z::string().min(22).max(128).optional())]),
            output: z::object([("businessName", z::string()), ("welcome", z::object([("title", z::string().trim().max(200).describe("The title visitors see, which may differ from the internal name.")), ("spokesperson", z::object([("enabled", z::boolean().describe("Whether the welcome page shows a person of the business.")), ("photoUrl", z::string().trim().max(2000).regex("^https?:\\/\\/\\S+$", Some("Use the address of a picture (https://...).")).nullable()), ("name", z::string().trim().max(200)), ("title", z::string().trim().max(200).describe("Their job title, or an email."))])), ("howItWorksTitle", z::string().trim().max(200)), ("howItWorks", z::string().max(2000)), ("message", z::string().max(2000).describe("The welcome message."))])), ("questions", z::object([("items", z::array(z::string().trim().max(500).min(1)).min(1).max(3).describe("One to three questions, asked in order while the visitor records.")), ("hideRecord", z::boolean().describe("Hides the record button: visitors upload a file. At least one of the two buttons stays shown.")), ("hideUpload", z::boolean().describe("Hides the upload button: visitors record in the browser."))])), ("attribution", z::object([("headline", z::string().trim().max(200)), ("message", z::string().max(2000))])), ("thankYou", z::object([("headline", z::string().trim().max(200)), ("message", z::string().max(2000)), ("email", z::union(vec![z::literal(json!("")), z::email().max(320)]).describe("The spokesperson's email shown under the thanks; empty for none."))])), ("look", z::object([("logo", z::object([("enabled", z::boolean()), ("url", z::string().trim().max(2000).regex("^https?:\\/\\/\\S+$", Some("Use the address of a picture (https://...).")).nullable()), ("whiteBackground", z::boolean().describe("A white tile behind the logo."))])), ("colours", z::object([("background", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB."))), ("text", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB."))), ("secondaryText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB."))), ("accent", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB."))), ("buttonText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("Use a colour as #RRGGBB.")))]))])), ("statement", z::string().describe("Shown beside the send button; sending the video accepts it.")), ("consentWording", z::string().describe("The marketing consent box, unticked by default.")), ("maxSeconds", z::number().int()), ("maxBytes", z::number().int()), ("response", z::object([("status", z::enumeration(&["received", "withdrawn"])), ("receivedAt", instant()), ("withdrawnAt", instant().nullable())]).nullable().describe("The visitor's own response, when the link names one (response)."))]),
            tables: vec![],
            action_class: ActionClass::Read,
            principals: vec![PrincipalKind::Visitor],
            permission: Permission { module: "reputation", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A visitor's own video and permission.") },
            examples: vec![json!({ "collector": "vc-0123456789abcdefghijklmnop" })],
            visitor: Some(collector_visitor(Vec::new())),
            handler: handler(collectors_open),
            ..Tool::default()
        }),
        // testimonials.collectors.submit
        record_tool(Tool {
            name: "testimonials.collectors.submit",
            title: "Send a video through a Video collector",
            description: "What a visitor's send on a Video collector's page does: the video (an MP4 or WebM file in base64, at most 3 minutes and 45 MB) arrives for review, on the Contact the email (and phone) find or add (the name typed fills only a first or last name that Contact lacks, never one it has), with the statement shown beside the button accepted word for word, its time and the address's SHA-256. A ticked marketing consent box is recorded as the visitor's consent to email for marketing, with its words. A longer or larger video is refused naming the limit, and nothing is kept. Answers the link to withdraw the permission later, once.",
            input: z::object([("collector", z::string().min(22).max(128)), ("name", z::string().trim().max(200).min(1)), ("email", z::email().max(320)), ("phone", z::string().trim().max(40).optional().describe("With its country code, such as +44 7700 900123.")), ("marketingConsent", z::boolean().optional().describe("The marketing consent box, ticked.")), ("contentBase64", z::string().min(1).max(62914568)), ("durationSeconds", z::number().gt(0).describe("The length of the video, as the recorder or the file measured it."))]),
            output: z::object([("received", z::literal(json!(true))), ("response", z::object([("status", z::enumeration(&["received", "withdrawn"])), ("receivedAt", instant()), ("withdrawnAt", instant().nullable())])), ("withdrawUrl", z::string().describe("The visitor's own link to withdraw the permission later, shown once."))]),
            tables: vec!["video_testimonials", "owned_files"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A received video stays until the business rejects it or the visitor withdraws the permission."),
            principals: vec![PrincipalKind::Visitor],
            permission: Permission { module: "reputation", action: RoleAction::Create },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A visitor's own video and permission.") },
            examples: vec![json!({ "collector": "vc-0123456789abcdefghijklmnop", "name": "Ana Lopez", "email": "ana@example.com", "contentBase64": "AAAAGGZ0eXBtcDQyAAAAAG1wNDJpc29t", "durationSeconds": 42 })],
            shown_once: vec!["withdrawUrl"],
            visitor: Some(collector_visitor(vec![UPSERT, CONSENT, THEME])),
            attempt_limits: vec![SUBMIT_LIMIT.clone()],
            handler: handler(collectors_submit),
            ..Tool::default()
        }),
        // testimonials.collectors.withdraw
        record_tool(Tool {
            name: "testimonials.collectors.withdraw",
            title: "Withdraw the permission given on a Video collector",
            description: "The visitor withdraws, through the link shown after sending (response is its secret), the permission their send gave: the video is taken down from every Review widget and site at once, and the withdrawal is kept beside the statement. It works whatever the collector's state.",
            input: z::object([("collector", z::string().min(22).max(128)), ("response", z::string().min(22).max(128))]),
            output: z::object([("response", z::object([("status", z::enumeration(&["received", "withdrawn"])), ("receivedAt", instant()), ("withdrawnAt", instant().nullable())]))]),
            tables: vec!["video_testimonials", "owned_files"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A withdrawal is the visitor's own; they may send a new video."),
            principals: vec![PrincipalKind::Visitor],
            permission: Permission { module: "reputation", action: RoleAction::Create },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A visitor's own video and permission.") },
            examples: vec![json!({ "collector": "vc-0123456789abcdefghijklmnop", "response": "r-0123456789abcdefghijklmnop" })],
            visitor: Some(collector_visitor(Vec::new())),
            handler: handler(collectors_withdraw),
            ..Tool::default()
        }),
    ]
}
