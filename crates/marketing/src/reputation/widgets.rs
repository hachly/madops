// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use madops_base::attention::app_link;
use madops_base::context::{CallResult, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::kit::at_account_price;
use madops_base::kit::db::{NewPublicToken, add_public_token};
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, Place, db_of, invalid, not_found, place_of, record_tool};
use madops_base::shared::templates::{TemplateCard, TemplatePreview, card_matches};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, PublicToken, RoleAction, Spends, Tool, UndoRule, VisitorEntry, handler};
use madops_base::z;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::marketing::common::instant;
use crate::objects::{ObjectKind, Remove, Row, change_row, field, id_of, insert_row, iso_or_null, js_collapse, js_number_value, js_slice, js_trim, load_row, log_change, number, obj, principal_of, rows_of, str_list, text, utf16_len};
use crate::reputation::common::{DRAFT, MANUAL, Sites, ai_draft_estimate, label_of, not_spam_sql, sites_of};
use crate::reputation::testimonials::{TestimonialFiles, approved_videos, files_of};

pub static WIDGET: ObjectKind = ObjectKind {
    stamped: true,
    ..ObjectKind::new(
        "review-widget",
        "review_widgets",
        &["name", "source_ids", "hand_reviews", "videos", "min_rating", "max_reviews", "layout", "ai_summary", "summary", "status", "design", "is_default", "deleted_at"],
        Remove::Trash,
    )
};
pub const WIDGET_TOKEN: &str = "marketing.review-widget";
const SUMMARY_REVIEWS: i64 = 100;
const SUMMARY_CHARS: usize = 2_000;
const THEME: &str = "brands.theme.get";
pub const LAYOUTS: [&str; 7] = ["list", "grid", "masonry", "carousel", "slider", "badge", "classic"];
pub const COLOR_KEYS: [&str; 13] = ["widgetPrimary", "widgetSecondary", "widgetBackground", "reviewPrimary", "reviewSecondary", "reviewBackground", "star", "border", "aiSummary", "button", "buttonText", "avatarBackground", "avatarText"];
pub const FONTS: [&str; 6] = ["system", "page", "sans", "serif", "rounded", "mono"];
static HEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^#[0-9a-fA-F]{6}$").expect("a fixed pattern"));
static TRAILING_SLASHES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/+$").expect("a fixed pattern"));

fn colors(values: [&str; 13]) -> Value {
    Value::Object(COLOR_KEYS.iter().zip(values).map(|(k, v)| ((*k).to_owned(), json!(v))).collect())
}

fn light() -> Value {
    colors(["#2a3135", "#98a2b3", "#ffffff", "#2a3135", "#667085", "#ffffff", "#ffbc00", "#f2f4f7", "#6941c6", "#155eef", "#ffffff", "#99a2b4", "#ffffff"])
}

fn dark() -> Value {
    colors(["#f9fafb", "#98a2b3", "#101828", "#f2f4f7", "#98a2b3", "#1d2939", "#fdb022", "#344054", "#b692f6", "#2e90fa", "#ffffff", "#475467", "#f9fafb"])
}

pub fn themes() -> Value {
    json!({ "light": light(), "dark": dark() })
}

pub fn default_design() -> Map<String, Value> {
    let Value::Object(map) = json!({
        "reviewType": "reviews",
        "title": "What our customers say",
        "description": "",
        "showRating": true,
        "showCount": true,
        "showWriteReview": true,
        "writeReviewUrl": null,
        "poweredBy": true,
        "sliderSeconds": 5,
        "theme": "light",
        "pagination": "numbers",
        "font": "system",
        "colors": light(),
        "summaryType": "short",
        "summaryPosition": "inline",
        "showDate": true,
        "showAvatar": true,
        "excludeEmpty": false,
    }) else {
        unreachable!()
    };
    map
}

fn one_of(value: &Value, choices: &[&str]) -> bool {
    value.as_str().is_some_and(|v| choices.contains(&v))
}

fn field_ok(key: &str, value: &Value) -> bool {
    match key {
        "reviewType" => one_of(value, &["reviews", "videos"]),
        "title" => value.as_str().is_some_and(|t| utf16_len(t) <= 200),
        "description" => value.as_str().is_some_and(|t| utf16_len(t) <= 500),
        "showRating" | "showCount" | "showWriteReview" | "poweredBy" | "showDate" | "showAvatar" | "excludeEmpty" => value.is_boolean(),
        "writeReviewUrl" => value.is_string() || value.is_null(),
        "sliderSeconds" => value.as_f64().is_some_and(|n| n.fract() == 0.0 && (2.0..=30.0).contains(&n)),
        "theme" => one_of(value, &["light", "dark", "custom"]),
        "pagination" => one_of(value, &["numbers", "dots"]),
        "font" => one_of(value, &FONTS),
        "summaryType" => one_of(value, &["short", "detailed", "action-points"]),
        "summaryPosition" => one_of(value, &["inline", "top"]),
        _ => false,
    }
}

fn plain(value: &Value) -> Value {
    match value.as_f64() {
        Some(n) if value.is_number() => js_number_value(n),
        _ => value.clone(),
    }
}

pub fn design_of(stored: &Value) -> Value {
    let empty = Map::new();
    let raw = stored.as_object().unwrap_or(&empty);
    let mut out = default_design();
    for (key, value) in raw {
        if key == "colors" || !out.contains_key(key) {
            continue;
        }
        if field_ok(key, value) {
            out.insert(key.clone(), plain(value));
        }
    }
    let mut chosen = light();
    if let Some(given) = raw.get("colors").and_then(Value::as_object) {
        for key in COLOR_KEYS {
            if let Some(value) = given.get(key).and_then(Value::as_str)
                && HEX.is_match(value)
            {
                chosen[key] = json!(value.to_lowercase());
            }
        }
    }
    out.insert("colors".into(), chosen);
    Value::Object(out)
}

fn web_link(value: &str, path: &str) -> Result<String, Error> {
    let Some(url) = madops_base::front::start::whatwg_url(&js_trim(value)) else {
        return Err(invalid(path, "The write-a-review link is a full web address, such as https://g.page/r/your-business/review.").into());
    };
    if url.protocol != "https:" && url.protocol != "http:" {
        return Err(invalid(path, "The write-a-review link starts with https:// or http://.").into());
    }
    if utf16_len(&url.href) > 2048 {
        return Err(invalid(path, "The write-a-review link is longer than 2048 characters.").into());
    }
    Ok(url.href)
}

fn patched(base: &Value, patch: Option<&Value>) -> Result<Value, Error> {
    let Some(patch) = patch.and_then(Value::as_object) else { return Ok(base.clone()) };
    let mut out = base.as_object().cloned().unwrap_or_default();
    for (key, value) in patch {
        if key == "colors" {
            continue;
        }
        out.insert(key.clone(), plain(value));
    }
    if let Some(given) = patch.get("colors").and_then(Value::as_object) {
        let mut chosen = out.get("colors").cloned().unwrap_or_else(light);
        for (key, value) in given {
            if let Some(v) = value.as_str() {
                chosen[key.as_str()] = json!(v.to_lowercase());
            }
        }
        out.insert("colors".into(), chosen);
    }
    let link = match out.get("writeReviewUrl").and_then(Value::as_str) {
        Some(link) if !js_trim(link).is_empty() => json!(web_link(link, "design.writeReviewUrl")?),
        _ => Value::Null,
    };
    out.insert("writeReviewUrl".into(), link);
    Ok(Value::Object(out))
}

struct Template {
    id: &'static str,
    name: &'static str,
    layout: &'static str,
    design: Value,
}

fn templates() -> Vec<Template> {
    vec![
        Template { id: "bright-list", name: "Bright list", layout: "list", design: json!({ "summaryPosition": "inline" }) },
        Template { id: "simple-grid", name: "Simple grid", layout: "grid", design: json!({}) },
        Template { id: "masonry-wall", name: "Masonry wall", layout: "masonry", design: json!({}) },
        Template { id: "carousel", name: "Carousel", layout: "carousel", design: json!({}) },
        Template { id: "spotlight", name: "Spotlight", layout: "slider", design: json!({ "pagination": "dots", "sliderSeconds": 6 }) },
        Template { id: "corner-badge", name: "Corner badge", layout: "badge", design: json!({ "title": "", "showDate": false }) },
        Template { id: "midnight-grid", name: "Midnight grid", layout: "grid", design: json!({ "theme": "dark", "colors": dark() }) },
        Template {
            id: "sunrise-carousel",
            name: "Sunrise carousel",
            layout: "carousel",
            design: json!({
                "theme": "custom",
                "font": "rounded",
                "pagination": "dots",
                "colors": colors(["#ffffff", "#fff4ed", "#f38744", "#3e2a1e", "#93370d", "#fffaf5", "#f79009", "#fddcab", "#c4320a", "#ffffff", "#c4320a", "#fdba8c", "#7a2e0e"]),
            }),
        },
        Template { id: "classic", name: "Classic", layout: "classic", design: json!({ "title": "Kind words from our customers", "font": "serif", "showAvatar": false }) },
    ]
}

fn template_of(id: &str) -> Option<(&'static str, Value)> {
    templates().into_iter().find(|t| t.id == id).map(|t| (t.layout, design_of(&t.design)))
}

fn origin_of(host: &str) -> String {
    if host.contains("://") { TRAILING_SLASHES.replace(host, "").into_owned() } else { format!("https://{host}") }
}

async fn host_of(ctx: &Ctx) -> Result<String, Error> {
    let host = match ctx.tools().call(THEME, json!({})).await? {
        CallResult::Ok { data, .. } => data.get("appHost").and_then(Value::as_str).filter(|h| !h.is_empty()).map(str::to_owned),
        CallResult::Err(_) => None,
    };
    Ok(host.unwrap_or_else(|| "widgets.invalid".into()))
}

fn attr(text: &str) -> String {
    text.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;")
}

fn epoch() -> String {
    madops_base::json::iso_ms(0)
}

async fn widget_out(ctx: &Ctx, row: &Row) -> Result<Value, Error> {
    let host = host_of(ctx).await?;
    let slug = z::value_string(field(row, "slug"));
    let url = app_link(&host, &format!("/review-widget/{slug}"))?;
    let origin = origin_of(&host);
    let name = attr(&z::value_string(field(row, "name")));
    let embed_code = format!("<iframe src=\"{url}\" title=\"{name}\" style=\"border:0;width:100%;min-height:320px\" loading=\"lazy\"></iframe>");
    Ok(json!({
        "id": id_of(row),
        "name": z::value_string(field(row, "name")),
        "sourceIds": str_list(field(row, "source_ids")),
        "handReviews": field(row, "hand_reviews").as_bool() != Some(false),
        "videos": field(row, "videos").as_bool() != Some(false),
        "minRating": js_number_value(number(field(row, "min_rating"))),
        "maxReviews": js_number_value(number(field(row, "max_reviews"))),
        "layout": field(row, "layout"),
        "aiSummary": field(row, "ai_summary").as_bool() == Some(true),
        "summary": field(row, "summary").as_str(),
        "summaryAt": iso_or_null(field(row, "summary_at")),
        "status": if field(row, "status").as_str() == Some("published") { "published" } else { "draft" },
        "design": design_of(field(row, "design")),
        "isDefault": field(row, "is_default").as_bool() == Some(true),
        "embedCode": embed_code,
        "frameCode": format!("{}<script async src=\"{origin}/_ps/reviews.js\"></script>", embed_code.replacen("<iframe ", "<iframe class=\"ps-reviews\" scrolling=\"no\" ", 1)),
        "scriptCode": format!("<script async src=\"{origin}/_ps/reviews.js\" data-review-widget=\"{}\"></script>", attr(&slug)),
        "url": url,
        "createdAt": iso_or_null(field(row, "created_at")).unwrap_or_else(epoch),
        "updatedAt": iso_or_null(field(row, "updated_at")).unwrap_or_else(epoch),
    }))
}

fn place_params(place: &Place) -> Vec<Param> {
    vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())]
}

async fn live_widget(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Row, Error> {
    match load_row(db, place, &WIDGET, id, lock).await? {
        Some(row) if field(&row, "deleted_at").is_null() => Ok(row),
        _ => Err(not_found().into()),
    }
}

fn live() -> String {
    format!(
        "sub_account_id = $1 AND account_id = $2 AND (source_id = ANY ($3::uuid[]) OR ($4 AND source_id IS NULL AND site = '{MANUAL}')) AND deleted_at IS NULL AND removed_at IS NULL AND {}",
        not_spam_sql("reviews")
    )
}

fn live_params(place: &Place, source_ids: &[String], hand: bool) -> Vec<Param> {
    let mut params = place_params(place);
    params.push(Param::array(source_ids));
    params.push(Param::from(hand));
    params
}

async fn sources_here(db: &Db, place: &Place, ids: &[String]) -> Result<Vec<String>, Error> {
    let mut unique: Vec<String> = Vec::new();
    for id in ids {
        if !unique.contains(id) {
            unique.push(id.clone());
        }
    }
    if unique.is_empty() {
        return Ok(Vec::new());
    }
    let mut params = place_params(place);
    params.push(Param::array(&unique));
    let found = db.query("SELECT id FROM review_sources WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])", &params).await?;
    if found.len() != unique.len() {
        return Err(not_found().into());
    }
    Ok(unique)
}

async fn drop_other_defaults(ctx: &Ctx, db: &Db, place: &Place, keep: &str) -> Result<(), Error> {
    let mut params = place_params(place);
    params.push(Param::from(keep));
    let others = rows_of(&db.query("SELECT * FROM review_widgets WHERE sub_account_id = $1 AND account_id = $2 AND is_default AND id <> $3 FOR UPDATE", &params).await?);
    for other in &others {
        change_row(ctx, db, place, &WIDGET, other, &obj(vec![("is_default", json!(false))]), false).await?;
    }
    Ok(())
}

struct Shows {
    source_ids: Vec<String>,
    hand_reviews: bool,
    videos: bool,
    min_rating: Value,
    max_reviews: Value,
    design: Value,
}

fn settings_of(row: &Row) -> Shows {
    Shows {
        source_ids: str_list(field(row, "source_ids")),
        hand_reviews: field(row, "hand_reviews").as_bool() != Some(false),
        videos: field(row, "videos").as_bool() != Some(false),
        min_rating: js_number_value(number(field(row, "min_rating"))),
        max_reviews: js_number_value(number(field(row, "max_reviews"))),
        design: design_of(field(row, "design")),
    }
}

async fn brand_of(ctx: &Ctx, db: &Db, place: &Place) -> Result<(Value, Value), Error> {
    let data = match ctx.tools().call(THEME, json!({})).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(_) => json!({}),
    };
    let name = data.get("name").and_then(Value::as_str).filter(|n| !js_trim(n).is_empty()).map(str::to_owned);
    let host = data.get("appHost").and_then(Value::as_str).filter(|h| !h.is_empty()).map(str::to_owned);
    let page = db.query("SELECT slug FROM review_pages WHERE sub_account_id = $1 AND account_id = $2 AND status = 'published'", &place_params(place)).await?.first().map(crate::objects::row_of);
    let review_page = match (host, page) {
        (Some(host), Some(page)) => Some(app_link(&host, &format!("/reviews/{}", z::value_string(field(&page, "slug"))))?),
        _ => None,
    };
    Ok((json!(name), json!(review_page)))
}

fn js_round(n: f64) -> f64 {
    (n + 0.5).floor()
}

async fn shown_of(ctx: &Ctx, db: &Db, place: &Place, files: &TestimonialFiles, sites: &Sites, s: &Shows) -> Result<Map<String, Value>, Error> {
    let totals = db.query(&format!("SELECT count(*)::int AS n, avg(rating)::text AS average FROM reviews WHERE {}", live()), &live_params(place, &s.source_ids, s.hand_reviews)).await?.first().map(crate::objects::row_of);
    let videos_only = s.design["reviewType"] == "videos";
    let shown = if videos_only {
        Vec::new()
    } else {
        let mut params = live_params(place, &s.source_ids, s.hand_reviews);
        params.push(Param::from_value(&s.min_rating));
        params.push(Param::from_value(&s.max_reviews));
        let empty = if s.design["excludeEmpty"] == json!(true) { "AND btrim(body) <> ''" } else { "" };
        rows_of(&db.query(&format!("SELECT id, rating, body, author, site, left_at FROM reviews WHERE {} AND rating >= $5 {empty} ORDER BY left_at DESC, id DESC LIMIT $6", live()), &params).await?)
    };
    let (brand_name, review_page) = brand_of(ctx, db, place).await?;
    let average = totals.as_ref().map_or(Value::Null, |t| match field(t, "average") {
        Value::Null => Value::Null,
        avg => js_number_value(js_round(number(avg) * 10.0) / 10.0),
    });
    let count = totals.as_ref().map_or(json!(0), |t| js_number_value(number(field(t, "n"))));
    let reviews: Vec<Value> = shown
        .iter()
        .map(|r| {
            let site = z::value_string(field(r, "site"));
            json!({
                "id": id_of(r),
                "rating": js_number_value(number(field(r, "rating"))),
                "body": field(r, "body"),
                "author": field(r, "author"),
                "site": site,
                "siteLabel": label_of(sites, &site),
                "leftAt": iso_or_null(field(r, "left_at")),
            })
        })
        .collect();
    let videos = if videos_only || s.videos { approved_videos(db, place, files, number(&s.max_reviews) as i64).await? } else { Vec::new() };
    let write = if s.design["writeReviewUrl"].is_null() { review_page } else { s.design["writeReviewUrl"].clone() };
    let mut out = Map::new();
    out.insert("averageRating".into(), average);
    out.insert("reviewCount".into(), count);
    out.insert("reviews".into(), json!(reviews));
    out.insert("videos".into(), json!(videos));
    out.insert("design".into(), s.design.clone());
    out.insert("brandName".into(), brand_name);
    out.insert("writeReviewUrl".into(), write);
    Ok(out)
}

fn summary_ask(kind: &str) -> &'static str {
    match kind {
        "detailed" => "Write one fuller paragraph of five to seven sentences on what customers say in these reviews: what they praise most, what they complain about, and how they feel overall.",
        "action-points" => "List three to five points the business could act on from what customers say in these reviews, one a line, each starting with '- '. Keep each point short.",
        _ => "Sum up what customers say in these reviews in two or three short sentences.",
    }
}

fn shown_head(name: Value, status: &str, layout: Value, summary: Value, rest: Map<String, Value>) -> Value {
    let mut out = Map::new();
    out.insert("name".into(), name);
    out.insert("status".into(), json!(status));
    out.insert("layout".into(), layout);
    out.insert("summary".into(), summary);
    out.extend(rest);
    Value::Object(out)
}

async fn widget_shown(ctx: &Ctx, db: &Db, place: &Place, row: &Row) -> Result<Value, Error> {
    let sites = sites_of(ctx).await?;
    let rest = shown_of(ctx, db, place, &files_of(ctx), &sites, &settings_of(row)).await?;
    let summary = match field(row, "summary") {
        Value::String(s) if field(row, "ai_summary").as_bool() == Some(true) => json!(s),
        _ => Value::Null,
    };
    Ok(shown_head(
        json!(z::value_string(field(row, "name"))),
        if field(row, "status").as_str() == Some("published") { "published" } else { "draft" },
        field(row, "layout").clone(),
        summary,
        rest,
    ))
}

fn ai_spends() -> Spends {
    Spends { estimate: at_account_price(vec![(madops_base::pricing::NEON_ITEM, 1.0)], ai_draft_estimate()), reserve: None, when_refused: None, named: None }
}

fn widget_visitor() -> VisitorEntry {
    VisitorEntry {
        turnstile: false,
        token: Arc::new(|input: &Value| Some(PublicToken { kind: WIDGET_TOKEN.into(), value: text(input.get("widget").unwrap_or(&Value::Null)) })),
        host: false,
        portal_host: false,
        form_on: None,
        may_call: vec![THEME],
        own_object: false,
        proves: None,
        allowed_hosts: None,
    }
}

async fn review_widgets_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let source_ids = sources_here(db, &place, &str_list(input.get("sourceIds").unwrap_or(&Value::Null))).await?;
    let template = input.get("template").and_then(Value::as_str).and_then(template_of);
    let base = template.as_ref().map_or_else(|| Value::Object(default_design()), |t| t.1.clone());
    let design = patched(&base, input.get("design"))?;
    let others = db
        .query("SELECT count(*)::int AS n, count(*) FILTER (WHERE is_default)::int AS defaults FROM review_widgets WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL", &place_params(&place))
        .await?
        .first()
        .map(crate::objects::row_of);
    let defaults = others.as_ref().map_or(0.0, |o| number(field(o, "defaults")));
    let is_default = input.get("isDefault").and_then(Value::as_bool).unwrap_or(defaults == 0.0);
    let slug = add_public_token(db, &NewPublicToken { kind: WIDGET_TOKEN.into(), value: None, expires_at: None, uuid: false }).await?;
    let id = madops_base::ids::new_id();
    if is_default {
        drop_other_defaults(&ctx, db, &place, &id).await?;
    }
    let layout = input.get("layout").and_then(Value::as_str).or(template.as_ref().map(|t| t.0)).unwrap_or("list");
    let row = insert_row(
        db,
        &place,
        &WIDGET,
        &obj(vec![
            ("id", json!(id)),
            ("name", input["name"].clone()),
            ("source_ids", json!(source_ids)),
            ("hand_reviews", json!(input.get("handReviews").and_then(Value::as_bool).unwrap_or(true))),
            ("videos", json!(input.get("videos").and_then(Value::as_bool).unwrap_or(true))),
            ("min_rating", input.get("minRating").cloned().unwrap_or(json!(1))),
            ("max_reviews", input.get("maxReviews").cloned().unwrap_or(json!(10))),
            ("layout", json!(layout)),
            ("ai_summary", json!(input.get("aiSummary").and_then(Value::as_bool).unwrap_or(false))),
            ("design", design),
            ("is_default", json!(is_default)),
            ("slug", json!(slug)),
            ("created_by", json!(principal_of(&ctx))),
        ]),
    )
    .await?;
    log_change(&ctx, &WIDGET, None, &row);
    widget_out(&ctx, &row).await
}

async fn review_widgets_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = live_widget(db, &place, &text(&input["id"]), true).await?;
    let mut values = Row::new();
    if let Some(name) = input.get("name") {
        values.insert("name".into(), name.clone());
    }
    if let Some(ids) = input.get("sourceIds") {
        values.insert("source_ids".into(), json!(sources_here(db, &place, &str_list(ids)).await?));
    }
    for (key, column) in [("handReviews", "hand_reviews"), ("videos", "videos"), ("minRating", "min_rating"), ("maxReviews", "max_reviews"), ("layout", "layout"), ("aiSummary", "ai_summary")] {
        if let Some(v) = input.get(key) {
            values.insert(column.into(), v.clone());
        }
    }
    if let Some(patch) = input.get("design") {
        values.insert("design".into(), patched(&design_of(field(&before, "design")), Some(patch))?);
    }
    if let Some(v) = input.get("isDefault") {
        values.insert("is_default".into(), v.clone());
    }
    if let Some(v) = input.get("status") {
        values.insert("status".into(), v.clone());
    }
    let sites = values.get("source_ids").map_or_else(|| str_list(field(&before, "source_ids")), str_list);
    let hand = values.get("hand_reviews").and_then(Value::as_bool).unwrap_or(field(&before, "hand_reviews").as_bool() == Some(true));
    if sites.is_empty() && !hand {
        if input.get("status").and_then(Value::as_str) == Some("published") {
            return Err(invalid("status", "The widget shows no reviews: choose a review site or show the reviews added by hand before it is published.").into());
        }
        values.insert("status".into(), json!("draft"));
    }
    if input.get("isDefault") == Some(&json!(true)) && field(&before, "is_default").as_bool() != Some(true) {
        drop_other_defaults(&ctx, db, &place, &id_of(&before)).await?;
    }
    let (row, changed) = change_row(&ctx, db, &place, &WIDGET, &before, &values, false).await?;
    let out = widget_out(&ctx, &row).await?;
    Ok(if changed { out } else { kept(&ctx, out) })
}

async fn review_widgets_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some(before) = load_row(db, &place, &WIDGET, &text(&input["id"]), true).await? else { return Err(not_found().into()) };
    if !field(&before, "deleted_at").is_null() {
        return Ok(kept(&ctx, widget_out(&ctx, &before).await?));
    }
    let (row, _) = change_row(&ctx, db, &place, &WIDGET, &before, &obj(vec![("deleted_at", json!(madops_base::json::iso_ms(ctx.now())))]), false).await?;
    widget_out(&ctx, &row).await
}

async fn review_widgets_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = live_widget(db_of(&ctx)?, &place_of(&ctx.tenant)?, &text(&input["id"]), false).await?;
    widget_out(&ctx, &row).await
}

async fn review_widgets_list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let found = rows_of(&db_of(&ctx)?.query("SELECT * FROM review_widgets WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL ORDER BY is_default DESC, created_at, id", &place_params(&place)).await?);
    let mut out = Vec::new();
    for (i, row) in found.iter().enumerate() {
        let mut widget = widget_out(&ctx, row).await?;
        if i > 0 {
            widget["isDefault"] = json!(false);
        }
        out.push(widget);
    }
    Ok(json!({ "widgets": out }))
}

fn card(t: &Template) -> TemplateCard {
    TemplateCard {
        id: t.id.into(),
        kind: "review-widget".into(),
        name: t.name.into(),
        description: None,
        category: Some(t.layout.into()),
        tags: Vec::new(),
        source: "built-in".into(),
        updated_at: None,
        preview: TemplatePreview::None,
        saved: None,
    }
}

async fn templates_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = templates();
    let found: Vec<&Template> = all
        .iter()
        .filter(|t| card_matches(&card(t), input.get("query").and_then(Value::as_str), input.get("category").and_then(Value::as_str), input.get("source").and_then(Value::as_str)))
        .collect();
    let cards: Vec<Value> = found.iter().map(|t| serde_json::to_value(card(t)).unwrap_or(Value::Null)).collect();
    Ok(json!({
        "templates": found.iter().map(|t| json!({ "id": t.id, "name": t.name, "layout": t.layout, "design": design_of(&t.design) })).collect::<Vec<_>>(),
        "themes": themes(),
        "previewUrl": format!("{}/_ps/review-preview", origin_of(&host_of(&ctx).await?)),
        "cards": cards,
        "nextCursor": null,
    }))
}

async fn review_widgets_show(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mut params = place_params(&place);
    params.push(Param::from(text(&input["widget"])));
    let row = db.query("SELECT * FROM review_widgets WHERE sub_account_id = $1 AND account_id = $2 AND slug = $3 AND deleted_at IS NULL", &params).await?.first().map(crate::objects::row_of);
    match row {
        Some(row) if field(&row, "status").as_str() == Some("published") || ctx.tenant.principal.kind != PrincipalKind::Visitor => widget_shown(&ctx, db, &place, &row).await,
        _ => Err(not_found().into()),
    }
}

async fn review_widgets_embed(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mut params = place_params(&place);
    params.push(Param::from(text(&input["widget"])));
    let row = db
        .query("SELECT * FROM review_widgets WHERE sub_account_id = $1 AND account_id = $2 AND slug = $3 AND deleted_at IS NULL AND status = 'published'", &params)
        .await?
        .first()
        .map(crate::objects::row_of);
    let Some(row) = row else { return Err(not_found().into()) };
    widget_shown(&ctx, db, &place, &row).await
}

async fn review_widgets_preview(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let sites = sites_of(&ctx).await?;
    let mut design = default_design();
    design.insert("reviewType".into(), input.get("reviewType").cloned().unwrap_or(json!("reviews")));
    design.insert("excludeEmpty".into(), input.get("excludeEmpty").cloned().unwrap_or(json!(false)));
    let settings = Shows {
        source_ids: sources_here(db, &place, &str_list(&input["sourceIds"])).await?,
        hand_reviews: input.get("handReviews").and_then(Value::as_bool).unwrap_or(true),
        videos: input.get("videos").and_then(Value::as_bool).unwrap_or(true),
        min_rating: input.get("minRating").cloned().unwrap_or(json!(1)),
        max_reviews: input.get("maxReviews").cloned().unwrap_or(json!(10)),
        design: Value::Object(design),
    };
    let rest = shown_of(&ctx, db, &place, &files_of(&ctx), &sites, &settings).await?;
    Ok(shown_head(json!(""), "draft", json!("list"), Value::Null, rest))
}

async fn summary_refresh(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = live_widget(db, &place, &text(&input["id"]), true).await?;
    let params = live_params(&place, &str_list(field(&before, "source_ids")), field(&before, "hand_reviews").as_bool() != Some(false));
    let reviews = rows_of(&db.query(&format!("SELECT rating, body FROM reviews WHERE {} AND btrim(body) <> '' ORDER BY left_at DESC, id DESC LIMIT {SUMMARY_REVIEWS}", live()), &params).await?);
    if reviews.is_empty() {
        return Err(invalid("id", "The widget covers no reviews with words yet, so there is nothing to sum up.").into());
    }
    let lines: Vec<String> = reviews
        .iter()
        .map(|r| format!("{}/5: {}", madops_base::json::stringify(&js_number_value(number(field(r, "rating")))), js_trim(&js_collapse(&z::value_string(field(r, "body"))))))
        .collect();
    let words = js_slice(&lines.join("\n"), 0, Some(20_000));
    let kind = z::value_string(&design_of(field(&before, "design"))["summaryType"]);
    let reviews_text = format!("What customers say in their reviews, one review a line with its rating out of 5:\n{words}");
    let ask = if kind == "short" { json!({ "action": "summarise", "text": reviews_text }) } else { json!({ "action": "draft", "brief": format!("{}\n\n{reviews_text}", summary_ask(&kind)) }) };
    let summary = match ctx.tools().call(DRAFT, ask).await? {
        CallResult::Ok { data, .. } => js_slice(&js_trim(data["suggestion"].as_str().unwrap_or("")), 0, Some(SUMMARY_CHARS)),
        CallResult::Err(error) => return Err(error.into()),
    };
    let (row, _) = change_row(&ctx, db, &place, &WIDGET, &before, &obj(vec![("summary", json!(summary)), ("summary_at", json!(madops_base::json::iso_ms(ctx.now())))]), false).await?;
    widget_out(&ctx, &row).await
}

pub fn widget_tools() -> Vec<Tool> {
    vec![
        // review-widgets.create
        record_tool(Tool {
            name: "review-widgets.create",
            title: "Build a review widget",
            description: "Builds a review widget: its review sites, the lowest rating it shows, how many, the type and its design, starting from one of our templates (review-widgets.templates.list) when named. It is a draft until published (review-widgets.update with status published), which needs a site or the reviews added by hand; then the Sub-account's sites or any website show it through its embed code. The Sub-account's first widget is its default.",
            input: z::object([("name", z::string().trim().min(1).max(200)), ("template", z::enumeration(&["bright-list", "simple-grid", "masonry-wall", "carousel", "spotlight", "corner-badge", "midnight-grid", "sunrise-carousel", "classic"]).optional().describe("A template to start from: its type and design, under whatever else is given.")), ("sourceIds", z::array(ID.clone()).max(20).optional().describe("The review sites whose reviews it shows.")), ("handReviews", z::boolean().optional().describe("Whether it also shows the reviews added by hand, labelled so (on by default).")), ("videos", z::boolean().optional().describe("Whether it also shows the approved video testimonials (on by default).")), ("minRating", z::number().int().gte(1).lte(5).optional().describe("The lowest rating it shows; the average and count still cover every rating.")), ("maxReviews", z::number().int().gte(1).lte(100).optional()), ("layout", z::enumeration(&["list", "grid", "masonry", "carousel", "slider", "badge", "classic"]).describe("The type: list (one card a row), grid (four columns), masonry (four uneven columns), carousel (a row of cards with paging), slider (one large card at a time beside the summary), badge (a small card floating at the bottom left, one review at a time) or classic (the older look, two reviews a page).").optional()), ("aiSummary", z::boolean().optional().describe("Whether it shows an AI summary of its reviews (off by default); review-widgets.summary.refresh writes it.")), ("design", z::object([("reviewType", z::enumeration(&["reviews", "videos"]).describe("What its cards show: the reviews, or the approved video testimonials.").optional()), ("title", z::string().max(200).describe("The heading above it; empty for none.").optional()), ("description", z::string().max(500).describe("A line under the heading (the classic type shows it as its subtitle); empty for none.").optional()), ("showRating", z::boolean().describe("Whether the header shows the average and its stars.").optional()), ("showCount", z::boolean().describe("Whether the header shows how many reviews there are.").optional()), ("showWriteReview", z::boolean().describe("Whether the header shows the write-a-review button (only where there is a link for it).").optional()), ("writeReviewUrl", z::string().nullable().describe("The write-a-review button's own link (http or https); null for the Sub-account's published review page.").optional()), ("poweredBy", z::boolean().describe("Whether \"Powered by\" and the Brand's name show small at the bottom right.").optional()), ("sliderSeconds", z::number().int().gte(2).lte(30).describe("How long the slider and the badge show each review before the next.").optional()), ("theme", z::enumeration(&["light", "dark", "custom"]).describe("Light or dark colours, or the custom colours in `colors`.").optional()), ("pagination", z::enumeration(&["numbers", "dots"]).describe("How the carousel, slider and classic types show their pages.").optional()), ("font", z::enumeration(&["system", "page", "sans", "serif", "rounded", "mono"]).describe("The type face: the device's own (system), the website's (page), or a sans serif, serif, rounded or monospaced face the device has.").optional()), ("summaryType", z::enumeration(&["short", "detailed", "action-points"]).describe("What review-widgets.summary.refresh writes: a few sentences, a fuller paragraph, or points the business could act on.").optional()), ("summaryPosition", z::enumeration(&["inline", "top"]).describe("Where the AI summary shows: as the first card with the reviews (above them in the list), or across the top.").optional()), ("showDate", z::boolean().describe("Whether each review shows its date.").optional()), ("showAvatar", z::boolean().describe("Whether each review shows its reviewer's initials in a circle.").optional()), ("excludeEmpty", z::boolean().describe("Whether reviews with a rating but no words are left out.").optional()), ("colors", z::object([("widgetPrimary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef.")).optional()), ("widgetSecondary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef.")).optional()), ("widgetBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef.")).optional()), ("reviewPrimary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef.")).optional()), ("reviewSecondary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef.")).optional()), ("reviewBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef.")).optional()), ("star", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef.")).optional()), ("border", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef.")).optional()), ("aiSummary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef.")).optional()), ("button", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef.")).optional()), ("buttonText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef.")).optional()), ("avatarBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef.")).optional()), ("avatarText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef.")).optional())]).optional())]).describe("Parts of the design to change; only the parts named change (colours too, each on its own).").optional()), ("isDefault", z::boolean().optional().describe("Makes it the Sub-account's default widget (true), which the other widget that was the default stops being; false leaves the Sub-account with no default."))]),
            output: z::object([("id", ID.clone()), ("name", z::string()), ("sourceIds", z::array(ID.clone())), ("handReviews", z::boolean().describe("Whether it also shows the reviews added by hand, labelled so.")), ("videos", z::boolean().describe("Whether it also shows the approved video testimonials (below the reviews; with reviewType videos they are its cards).")), ("minRating", z::number().int()), ("maxReviews", z::number().int()), ("layout", z::enumeration(&["list", "grid", "masonry", "carousel", "slider", "badge", "classic"]).describe("The type: list (one card a row), grid (four columns), masonry (four uneven columns), carousel (a row of cards with paging), slider (one large card at a time beside the summary), badge (a small card floating at the bottom left, one review at a time) or classic (the older look, two reviews a page).")), ("aiSummary", z::boolean().describe("Whether it shows its AI summary of the reviews.")), ("summary", z::string().nullable().describe("The AI summary as last written (review-widgets.summary.refresh).")), ("summaryAt", instant().nullable()), ("status", z::enumeration(&["draft", "published"])), ("design", z::object([("reviewType", z::enumeration(&["reviews", "videos"]).describe("What its cards show: the reviews, or the approved video testimonials.")), ("title", z::string().max(200).describe("The heading above it; empty for none.")), ("description", z::string().max(500).describe("A line under the heading (the classic type shows it as its subtitle); empty for none.")), ("showRating", z::boolean().describe("Whether the header shows the average and its stars.")), ("showCount", z::boolean().describe("Whether the header shows how many reviews there are.")), ("showWriteReview", z::boolean().describe("Whether the header shows the write-a-review button (only where there is a link for it).")), ("writeReviewUrl", z::string().nullable().describe("The write-a-review button's own link (http or https); null for the Sub-account's published review page.")), ("poweredBy", z::boolean().describe("Whether \"Powered by\" and the Brand's name show small at the bottom right.")), ("sliderSeconds", z::number().int().gte(2).lte(30).describe("How long the slider and the badge show each review before the next.")), ("theme", z::enumeration(&["light", "dark", "custom"]).describe("Light or dark colours, or the custom colours in `colors`.")), ("pagination", z::enumeration(&["numbers", "dots"]).describe("How the carousel, slider and classic types show their pages.")), ("font", z::enumeration(&["system", "page", "sans", "serif", "rounded", "mono"]).describe("The type face: the device's own (system), the website's (page), or a sans serif, serif, rounded or monospaced face the device has.")), ("colors", z::object([("widgetPrimary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("widgetSecondary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("widgetBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("reviewPrimary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("reviewSecondary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("reviewBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("star", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("border", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("aiSummary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("button", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("buttonText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("avatarBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("avatarText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef.")))]).describe("The colours with the custom theme: the widget's title and figures (widgetPrimary), its quieter words (widgetSecondary) and background; each review's words, date and name, and card; the stars; the cards' border; the AI summary's title; the write-a-review button and its words; the reviewer's initials circle and its letters.")), ("summaryType", z::enumeration(&["short", "detailed", "action-points"]).describe("What review-widgets.summary.refresh writes: a few sentences, a fuller paragraph, or points the business could act on.")), ("summaryPosition", z::enumeration(&["inline", "top"]).describe("Where the AI summary shows: as the first card with the reviews (above them in the list), or across the top.")), ("showDate", z::boolean().describe("Whether each review shows its date.")), ("showAvatar", z::boolean().describe("Whether each review shows its reviewer's initials in a circle.")), ("excludeEmpty", z::boolean().describe("Whether reviews with a rating but no words are left out."))])), ("isDefault", z::boolean().describe("Whether it is the Sub-account's default widget, the one the Review widgets screen opens with.")), ("embedCode", z::string().describe("The HTML to paste into any website as a frame: the widget's page on the Brand's app host (url).")), ("frameCode", z::string().describe("The frame with the small script that fits its height to what it shows, as one paste.")), ("scriptCode", z::string().describe("The script tag to paste into any website: it draws the widget in the page itself, fitting its width, from the Brand's app host.")), ("url", z::string()), ("createdAt", instant()), ("updatedAt", instant())]),
            tables: vec!["review_widgets"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "reputation", action: RoleAction::Create },
            copy: CopyRule { snapshots: "copy", shared_items: "not-applicable", reason: Some("The Sub-account's own widgets of its own reviews.") },
            examples: vec![json!({ "name": "Home page reviews", "minRating": 4, "layout": "grid" }), json!({ "name": "Footer badge", "template": "corner-badge", "design": { "title": "Loved by our customers" } })],
            includes: vec!["brands.theme.get"],
            handler: handler(review_widgets_create),
            ..Tool::default()
        }),
        // review-widgets.update
        record_tool(Tool {
            name: "review-widgets.update",
            title: "Change or publish a review widget",
            description: "Changes a widget's name, review sites, lowest rating shown, how many, type or design (only the parts of the design named change), makes it the default, or publishes it (status published), which needs a review site or the reviews added by hand (handReviews); status draft takes it off the pages that embed it. A published widget shows a change within seconds (its embed keeps an answer 5 seconds); one left with neither goes back to a draft.",
            input: z::object([("id", ID.clone()), ("name", z::string().trim().min(1).max(200).optional()), ("sourceIds", z::array(ID.clone()).max(20).optional().describe("The review sites whose reviews it shows.")), ("handReviews", z::boolean().optional().describe("Whether it also shows the reviews added by hand, labelled so (on by default).")), ("videos", z::boolean().optional().describe("Whether it also shows the approved video testimonials (on by default).")), ("minRating", z::number().int().gte(1).lte(5).optional().describe("The lowest rating it shows; the average and count still cover every rating.")), ("maxReviews", z::number().int().gte(1).lte(100).optional()), ("layout", z::enumeration(&["list", "grid", "masonry", "carousel", "slider", "badge", "classic"]).describe("The type: list (one card a row), grid (four columns), masonry (four uneven columns), carousel (a row of cards with paging), slider (one large card at a time beside the summary), badge (a small card floating at the bottom left, one review at a time) or classic (the older look, two reviews a page).").optional()), ("aiSummary", z::boolean().optional().describe("Whether it shows an AI summary of its reviews (off by default); review-widgets.summary.refresh writes it.")), ("design", z::object([("reviewType", z::enumeration(&["reviews", "videos"]).describe("What its cards show: the reviews, or the approved video testimonials.").optional()), ("title", z::string().max(200).describe("The heading above it; empty for none.").optional()), ("description", z::string().max(500).describe("A line under the heading (the classic type shows it as its subtitle); empty for none.").optional()), ("showRating", z::boolean().describe("Whether the header shows the average and its stars.").optional()), ("showCount", z::boolean().describe("Whether the header shows how many reviews there are.").optional()), ("showWriteReview", z::boolean().describe("Whether the header shows the write-a-review button (only where there is a link for it).").optional()), ("writeReviewUrl", z::string().nullable().describe("The write-a-review button's own link (http or https); null for the Sub-account's published review page.").optional()), ("poweredBy", z::boolean().describe("Whether \"Powered by\" and the Brand's name show small at the bottom right.").optional()), ("sliderSeconds", z::number().int().gte(2).lte(30).describe("How long the slider and the badge show each review before the next.").optional()), ("theme", z::enumeration(&["light", "dark", "custom"]).describe("Light or dark colours, or the custom colours in `colors`.").optional()), ("pagination", z::enumeration(&["numbers", "dots"]).describe("How the carousel, slider and classic types show their pages.").optional()), ("font", z::enumeration(&["system", "page", "sans", "serif", "rounded", "mono"]).describe("The type face: the device's own (system), the website's (page), or a sans serif, serif, rounded or monospaced face the device has.").optional()), ("summaryType", z::enumeration(&["short", "detailed", "action-points"]).describe("What review-widgets.summary.refresh writes: a few sentences, a fuller paragraph, or points the business could act on.").optional()), ("summaryPosition", z::enumeration(&["inline", "top"]).describe("Where the AI summary shows: as the first card with the reviews (above them in the list), or across the top.").optional()), ("showDate", z::boolean().describe("Whether each review shows its date.").optional()), ("showAvatar", z::boolean().describe("Whether each review shows its reviewer's initials in a circle.").optional()), ("excludeEmpty", z::boolean().describe("Whether reviews with a rating but no words are left out.").optional()), ("colors", z::object([("widgetPrimary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef.")).optional()), ("widgetSecondary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef.")).optional()), ("widgetBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef.")).optional()), ("reviewPrimary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef.")).optional()), ("reviewSecondary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef.")).optional()), ("reviewBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef.")).optional()), ("star", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef.")).optional()), ("border", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef.")).optional()), ("aiSummary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef.")).optional()), ("button", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef.")).optional()), ("buttonText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef.")).optional()), ("avatarBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef.")).optional()), ("avatarText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef.")).optional())]).optional())]).describe("Parts of the design to change; only the parts named change (colours too, each on its own).").optional()), ("isDefault", z::boolean().optional().describe("Makes it the Sub-account's default widget (true), which the other widget that was the default stops being; false leaves the Sub-account with no default.")), ("status", z::enumeration(&["draft", "published"]).optional())]),
            output: z::object([("id", ID.clone()), ("name", z::string()), ("sourceIds", z::array(ID.clone())), ("handReviews", z::boolean().describe("Whether it also shows the reviews added by hand, labelled so.")), ("videos", z::boolean().describe("Whether it also shows the approved video testimonials (below the reviews; with reviewType videos they are its cards).")), ("minRating", z::number().int()), ("maxReviews", z::number().int()), ("layout", z::enumeration(&["list", "grid", "masonry", "carousel", "slider", "badge", "classic"]).describe("The type: list (one card a row), grid (four columns), masonry (four uneven columns), carousel (a row of cards with paging), slider (one large card at a time beside the summary), badge (a small card floating at the bottom left, one review at a time) or classic (the older look, two reviews a page).")), ("aiSummary", z::boolean().describe("Whether it shows its AI summary of the reviews.")), ("summary", z::string().nullable().describe("The AI summary as last written (review-widgets.summary.refresh).")), ("summaryAt", instant().nullable()), ("status", z::enumeration(&["draft", "published"])), ("design", z::object([("reviewType", z::enumeration(&["reviews", "videos"]).describe("What its cards show: the reviews, or the approved video testimonials.")), ("title", z::string().max(200).describe("The heading above it; empty for none.")), ("description", z::string().max(500).describe("A line under the heading (the classic type shows it as its subtitle); empty for none.")), ("showRating", z::boolean().describe("Whether the header shows the average and its stars.")), ("showCount", z::boolean().describe("Whether the header shows how many reviews there are.")), ("showWriteReview", z::boolean().describe("Whether the header shows the write-a-review button (only where there is a link for it).")), ("writeReviewUrl", z::string().nullable().describe("The write-a-review button's own link (http or https); null for the Sub-account's published review page.")), ("poweredBy", z::boolean().describe("Whether \"Powered by\" and the Brand's name show small at the bottom right.")), ("sliderSeconds", z::number().int().gte(2).lte(30).describe("How long the slider and the badge show each review before the next.")), ("theme", z::enumeration(&["light", "dark", "custom"]).describe("Light or dark colours, or the custom colours in `colors`.")), ("pagination", z::enumeration(&["numbers", "dots"]).describe("How the carousel, slider and classic types show their pages.")), ("font", z::enumeration(&["system", "page", "sans", "serif", "rounded", "mono"]).describe("The type face: the device's own (system), the website's (page), or a sans serif, serif, rounded or monospaced face the device has.")), ("colors", z::object([("widgetPrimary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("widgetSecondary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("widgetBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("reviewPrimary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("reviewSecondary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("reviewBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("star", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("border", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("aiSummary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("button", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("buttonText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("avatarBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("avatarText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef.")))]).describe("The colours with the custom theme: the widget's title and figures (widgetPrimary), its quieter words (widgetSecondary) and background; each review's words, date and name, and card; the stars; the cards' border; the AI summary's title; the write-a-review button and its words; the reviewer's initials circle and its letters.")), ("summaryType", z::enumeration(&["short", "detailed", "action-points"]).describe("What review-widgets.summary.refresh writes: a few sentences, a fuller paragraph, or points the business could act on.")), ("summaryPosition", z::enumeration(&["inline", "top"]).describe("Where the AI summary shows: as the first card with the reviews (above them in the list), or across the top.")), ("showDate", z::boolean().describe("Whether each review shows its date.")), ("showAvatar", z::boolean().describe("Whether each review shows its reviewer's initials in a circle.")), ("excludeEmpty", z::boolean().describe("Whether reviews with a rating but no words are left out."))])), ("isDefault", z::boolean().describe("Whether it is the Sub-account's default widget, the one the Review widgets screen opens with.")), ("embedCode", z::string().describe("The HTML to paste into any website as a frame: the widget's page on the Brand's app host (url).")), ("frameCode", z::string().describe("The frame with the small script that fits its height to what it shows, as one paste.")), ("scriptCode", z::string().describe("The script tag to paste into any website: it draws the widget in the page itself, fitting its width, from the Brand's app host.")), ("url", z::string()), ("createdAt", instant()), ("updatedAt", instant())]),
            tables: vec!["review_widgets"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "reputation", action: RoleAction::Edit },
            copy: CopyRule { snapshots: "copy", shared_items: "not-applicable", reason: Some("The Sub-account's own widgets of its own reviews.") },
            examples: vec![json!({ "id": EXAMPLE_ID, "minRating": 4, "layout": "grid" }), json!({ "id": EXAMPLE_ID, "design": { "theme": "dark", "pagination": "dots" }, "isDefault": true })],
            includes: vec!["brands.theme.get"],
            handler: handler(review_widgets_update),
            ..Tool::default()
        }),
        // review-widgets.delete
        record_tool(Tool {
            name: "review-widgets.delete",
            title: "Delete a review widget",
            description: "Puts a widget in the trash: pages that embed it show nothing. Undo brings it back.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("id", ID.clone()), ("name", z::string()), ("sourceIds", z::array(ID.clone())), ("handReviews", z::boolean().describe("Whether it also shows the reviews added by hand, labelled so.")), ("videos", z::boolean().describe("Whether it also shows the approved video testimonials (below the reviews; with reviewType videos they are its cards).")), ("minRating", z::number().int()), ("maxReviews", z::number().int()), ("layout", z::enumeration(&["list", "grid", "masonry", "carousel", "slider", "badge", "classic"]).describe("The type: list (one card a row), grid (four columns), masonry (four uneven columns), carousel (a row of cards with paging), slider (one large card at a time beside the summary), badge (a small card floating at the bottom left, one review at a time) or classic (the older look, two reviews a page).")), ("aiSummary", z::boolean().describe("Whether it shows its AI summary of the reviews.")), ("summary", z::string().nullable().describe("The AI summary as last written (review-widgets.summary.refresh).")), ("summaryAt", instant().nullable()), ("status", z::enumeration(&["draft", "published"])), ("design", z::object([("reviewType", z::enumeration(&["reviews", "videos"]).describe("What its cards show: the reviews, or the approved video testimonials.")), ("title", z::string().max(200).describe("The heading above it; empty for none.")), ("description", z::string().max(500).describe("A line under the heading (the classic type shows it as its subtitle); empty for none.")), ("showRating", z::boolean().describe("Whether the header shows the average and its stars.")), ("showCount", z::boolean().describe("Whether the header shows how many reviews there are.")), ("showWriteReview", z::boolean().describe("Whether the header shows the write-a-review button (only where there is a link for it).")), ("writeReviewUrl", z::string().nullable().describe("The write-a-review button's own link (http or https); null for the Sub-account's published review page.")), ("poweredBy", z::boolean().describe("Whether \"Powered by\" and the Brand's name show small at the bottom right.")), ("sliderSeconds", z::number().int().gte(2).lte(30).describe("How long the slider and the badge show each review before the next.")), ("theme", z::enumeration(&["light", "dark", "custom"]).describe("Light or dark colours, or the custom colours in `colors`.")), ("pagination", z::enumeration(&["numbers", "dots"]).describe("How the carousel, slider and classic types show their pages.")), ("font", z::enumeration(&["system", "page", "sans", "serif", "rounded", "mono"]).describe("The type face: the device's own (system), the website's (page), or a sans serif, serif, rounded or monospaced face the device has.")), ("colors", z::object([("widgetPrimary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("widgetSecondary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("widgetBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("reviewPrimary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("reviewSecondary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("reviewBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("star", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("border", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("aiSummary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("button", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("buttonText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("avatarBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("avatarText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef.")))]).describe("The colours with the custom theme: the widget's title and figures (widgetPrimary), its quieter words (widgetSecondary) and background; each review's words, date and name, and card; the stars; the cards' border; the AI summary's title; the write-a-review button and its words; the reviewer's initials circle and its letters.")), ("summaryType", z::enumeration(&["short", "detailed", "action-points"]).describe("What review-widgets.summary.refresh writes: a few sentences, a fuller paragraph, or points the business could act on.")), ("summaryPosition", z::enumeration(&["inline", "top"]).describe("Where the AI summary shows: as the first card with the reviews (above them in the list), or across the top.")), ("showDate", z::boolean().describe("Whether each review shows its date.")), ("showAvatar", z::boolean().describe("Whether each review shows its reviewer's initials in a circle.")), ("excludeEmpty", z::boolean().describe("Whether reviews with a rating but no words are left out."))])), ("isDefault", z::boolean().describe("Whether it is the Sub-account's default widget, the one the Review widgets screen opens with.")), ("embedCode", z::string().describe("The HTML to paste into any website as a frame: the widget's page on the Brand's app host (url).")), ("frameCode", z::string().describe("The frame with the small script that fits its height to what it shows, as one paste.")), ("scriptCode", z::string().describe("The script tag to paste into any website: it draws the widget in the page itself, fitting its width, from the Brand's app host.")), ("url", z::string()), ("createdAt", instant()), ("updatedAt", instant())]),
            tables: vec!["review_widgets"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "reputation", action: RoleAction::Delete },
            copy: CopyRule { snapshots: "copy", shared_items: "not-applicable", reason: Some("The Sub-account's own widgets of its own reviews.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            includes: vec!["brands.theme.get"],
            handler: handler(review_widgets_delete),
            ..Tool::default()
        }),
        // review-widgets.get
        record_tool(Tool {
            name: "review-widgets.get",
            title: "Read a review widget",
            description: "One widget: its sites, lowest rating, how many, type, design, status, whether it is the default, and its embed codes.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("id", ID.clone()), ("name", z::string()), ("sourceIds", z::array(ID.clone())), ("handReviews", z::boolean().describe("Whether it also shows the reviews added by hand, labelled so.")), ("videos", z::boolean().describe("Whether it also shows the approved video testimonials (below the reviews; with reviewType videos they are its cards).")), ("minRating", z::number().int()), ("maxReviews", z::number().int()), ("layout", z::enumeration(&["list", "grid", "masonry", "carousel", "slider", "badge", "classic"]).describe("The type: list (one card a row), grid (four columns), masonry (four uneven columns), carousel (a row of cards with paging), slider (one large card at a time beside the summary), badge (a small card floating at the bottom left, one review at a time) or classic (the older look, two reviews a page).")), ("aiSummary", z::boolean().describe("Whether it shows its AI summary of the reviews.")), ("summary", z::string().nullable().describe("The AI summary as last written (review-widgets.summary.refresh).")), ("summaryAt", instant().nullable()), ("status", z::enumeration(&["draft", "published"])), ("design", z::object([("reviewType", z::enumeration(&["reviews", "videos"]).describe("What its cards show: the reviews, or the approved video testimonials.")), ("title", z::string().max(200).describe("The heading above it; empty for none.")), ("description", z::string().max(500).describe("A line under the heading (the classic type shows it as its subtitle); empty for none.")), ("showRating", z::boolean().describe("Whether the header shows the average and its stars.")), ("showCount", z::boolean().describe("Whether the header shows how many reviews there are.")), ("showWriteReview", z::boolean().describe("Whether the header shows the write-a-review button (only where there is a link for it).")), ("writeReviewUrl", z::string().nullable().describe("The write-a-review button's own link (http or https); null for the Sub-account's published review page.")), ("poweredBy", z::boolean().describe("Whether \"Powered by\" and the Brand's name show small at the bottom right.")), ("sliderSeconds", z::number().int().gte(2).lte(30).describe("How long the slider and the badge show each review before the next.")), ("theme", z::enumeration(&["light", "dark", "custom"]).describe("Light or dark colours, or the custom colours in `colors`.")), ("pagination", z::enumeration(&["numbers", "dots"]).describe("How the carousel, slider and classic types show their pages.")), ("font", z::enumeration(&["system", "page", "sans", "serif", "rounded", "mono"]).describe("The type face: the device's own (system), the website's (page), or a sans serif, serif, rounded or monospaced face the device has.")), ("colors", z::object([("widgetPrimary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("widgetSecondary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("widgetBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("reviewPrimary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("reviewSecondary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("reviewBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("star", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("border", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("aiSummary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("button", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("buttonText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("avatarBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("avatarText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef.")))]).describe("The colours with the custom theme: the widget's title and figures (widgetPrimary), its quieter words (widgetSecondary) and background; each review's words, date and name, and card; the stars; the cards' border; the AI summary's title; the write-a-review button and its words; the reviewer's initials circle and its letters.")), ("summaryType", z::enumeration(&["short", "detailed", "action-points"]).describe("What review-widgets.summary.refresh writes: a few sentences, a fuller paragraph, or points the business could act on.")), ("summaryPosition", z::enumeration(&["inline", "top"]).describe("Where the AI summary shows: as the first card with the reviews (above them in the list), or across the top.")), ("showDate", z::boolean().describe("Whether each review shows its date.")), ("showAvatar", z::boolean().describe("Whether each review shows its reviewer's initials in a circle.")), ("excludeEmpty", z::boolean().describe("Whether reviews with a rating but no words are left out."))])), ("isDefault", z::boolean().describe("Whether it is the Sub-account's default widget, the one the Review widgets screen opens with.")), ("embedCode", z::string().describe("The HTML to paste into any website as a frame: the widget's page on the Brand's app host (url).")), ("frameCode", z::string().describe("The frame with the small script that fits its height to what it shows, as one paste.")), ("scriptCode", z::string().describe("The script tag to paste into any website: it draws the widget in the page itself, fitting its width, from the Brand's app host.")), ("url", z::string()), ("createdAt", instant()), ("updatedAt", instant())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "reputation", action: RoleAction::View },
            copy: CopyRule { snapshots: "copy", shared_items: "not-applicable", reason: Some("The Sub-account's own widgets of its own reviews.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            includes: vec!["brands.theme.get"],
            handler: handler(review_widgets_get),
            ..Tool::default()
        }),
        // review-widgets.list
        record_tool(Tool {
            name: "review-widgets.list",
            title: "List review widgets",
            description: "The Sub-account's review widgets, the default first.",
            input: z::object([]),
            output: z::object([("widgets", z::array(z::object([("id", ID.clone()), ("name", z::string()), ("sourceIds", z::array(ID.clone())), ("handReviews", z::boolean().describe("Whether it also shows the reviews added by hand, labelled so.")), ("videos", z::boolean().describe("Whether it also shows the approved video testimonials (below the reviews; with reviewType videos they are its cards).")), ("minRating", z::number().int()), ("maxReviews", z::number().int()), ("layout", z::enumeration(&["list", "grid", "masonry", "carousel", "slider", "badge", "classic"]).describe("The type: list (one card a row), grid (four columns), masonry (four uneven columns), carousel (a row of cards with paging), slider (one large card at a time beside the summary), badge (a small card floating at the bottom left, one review at a time) or classic (the older look, two reviews a page).")), ("aiSummary", z::boolean().describe("Whether it shows its AI summary of the reviews.")), ("summary", z::string().nullable().describe("The AI summary as last written (review-widgets.summary.refresh).")), ("summaryAt", instant().nullable()), ("status", z::enumeration(&["draft", "published"])), ("design", z::object([("reviewType", z::enumeration(&["reviews", "videos"]).describe("What its cards show: the reviews, or the approved video testimonials.")), ("title", z::string().max(200).describe("The heading above it; empty for none.")), ("description", z::string().max(500).describe("A line under the heading (the classic type shows it as its subtitle); empty for none.")), ("showRating", z::boolean().describe("Whether the header shows the average and its stars.")), ("showCount", z::boolean().describe("Whether the header shows how many reviews there are.")), ("showWriteReview", z::boolean().describe("Whether the header shows the write-a-review button (only where there is a link for it).")), ("writeReviewUrl", z::string().nullable().describe("The write-a-review button's own link (http or https); null for the Sub-account's published review page.")), ("poweredBy", z::boolean().describe("Whether \"Powered by\" and the Brand's name show small at the bottom right.")), ("sliderSeconds", z::number().int().gte(2).lte(30).describe("How long the slider and the badge show each review before the next.")), ("theme", z::enumeration(&["light", "dark", "custom"]).describe("Light or dark colours, or the custom colours in `colors`.")), ("pagination", z::enumeration(&["numbers", "dots"]).describe("How the carousel, slider and classic types show their pages.")), ("font", z::enumeration(&["system", "page", "sans", "serif", "rounded", "mono"]).describe("The type face: the device's own (system), the website's (page), or a sans serif, serif, rounded or monospaced face the device has.")), ("colors", z::object([("widgetPrimary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("widgetSecondary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("widgetBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("reviewPrimary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("reviewSecondary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("reviewBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("star", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("border", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("aiSummary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("button", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("buttonText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("avatarBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("avatarText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef.")))]).describe("The colours with the custom theme: the widget's title and figures (widgetPrimary), its quieter words (widgetSecondary) and background; each review's words, date and name, and card; the stars; the cards' border; the AI summary's title; the write-a-review button and its words; the reviewer's initials circle and its letters.")), ("summaryType", z::enumeration(&["short", "detailed", "action-points"]).describe("What review-widgets.summary.refresh writes: a few sentences, a fuller paragraph, or points the business could act on.")), ("summaryPosition", z::enumeration(&["inline", "top"]).describe("Where the AI summary shows: as the first card with the reviews (above them in the list), or across the top.")), ("showDate", z::boolean().describe("Whether each review shows its date.")), ("showAvatar", z::boolean().describe("Whether each review shows its reviewer's initials in a circle.")), ("excludeEmpty", z::boolean().describe("Whether reviews with a rating but no words are left out."))])), ("isDefault", z::boolean().describe("Whether it is the Sub-account's default widget, the one the Review widgets screen opens with.")), ("embedCode", z::string().describe("The HTML to paste into any website as a frame: the widget's page on the Brand's app host (url).")), ("frameCode", z::string().describe("The frame with the small script that fits its height to what it shows, as one paste.")), ("scriptCode", z::string().describe("The script tag to paste into any website: it draws the widget in the page itself, fitting its width, from the Brand's app host.")), ("url", z::string()), ("createdAt", instant()), ("updatedAt", instant())])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "reputation", action: RoleAction::View },
            copy: CopyRule { snapshots: "copy", shared_items: "not-applicable", reason: Some("The Sub-account's own widgets of its own reviews.") },
            examples: vec![json!({  })],
            includes: vec!["brands.theme.get"],
            handler: handler(review_widgets_list),
            ..Tool::default()
        }),
        // review-widgets.templates.list
        record_tool(Tool {
            name: "review-widgets.templates.list",
            title: "List review widget templates",
            description: "Our designed templates to start a widget from (review-widgets.create with template): each with its type and whole design; the light and dark themes' colours; and previewUrl, the page an editor frames to draw a draft (it draws what its parent window posts and calls nothing). Also as template cards (cards: category is the layout).",
            input: z::object([("query", z::string().trim().max(200).optional().describe("Words in the template's name or description.")), ("category", z::string().trim().min(1).max(100).optional().describe("One category, as cards name it.")), ("source", z::enumeration(&["built-in", "saved", "shared-item"]).optional().describe("built-in (ours), saved (made here) or shared-item (the Account's).")), ("cursor", z::string().max(1000).optional().describe("nextCursor of the page before."))]),
            output: z::object([("templates", z::array(z::object([("id", z::enumeration(&["bright-list", "simple-grid", "masonry-wall", "carousel", "spotlight", "corner-badge", "midnight-grid", "sunrise-carousel", "classic"])), ("name", z::string()), ("layout", z::enumeration(&["list", "grid", "masonry", "carousel", "slider", "badge", "classic"]).describe("The type: list (one card a row), grid (four columns), masonry (four uneven columns), carousel (a row of cards with paging), slider (one large card at a time beside the summary), badge (a small card floating at the bottom left, one review at a time) or classic (the older look, two reviews a page).")), ("design", z::object([("reviewType", z::enumeration(&["reviews", "videos"]).describe("What its cards show: the reviews, or the approved video testimonials.")), ("title", z::string().max(200).describe("The heading above it; empty for none.")), ("description", z::string().max(500).describe("A line under the heading (the classic type shows it as its subtitle); empty for none.")), ("showRating", z::boolean().describe("Whether the header shows the average and its stars.")), ("showCount", z::boolean().describe("Whether the header shows how many reviews there are.")), ("showWriteReview", z::boolean().describe("Whether the header shows the write-a-review button (only where there is a link for it).")), ("writeReviewUrl", z::string().nullable().describe("The write-a-review button's own link (http or https); null for the Sub-account's published review page.")), ("poweredBy", z::boolean().describe("Whether \"Powered by\" and the Brand's name show small at the bottom right.")), ("sliderSeconds", z::number().int().gte(2).lte(30).describe("How long the slider and the badge show each review before the next.")), ("theme", z::enumeration(&["light", "dark", "custom"]).describe("Light or dark colours, or the custom colours in `colors`.")), ("pagination", z::enumeration(&["numbers", "dots"]).describe("How the carousel, slider and classic types show their pages.")), ("font", z::enumeration(&["system", "page", "sans", "serif", "rounded", "mono"]).describe("The type face: the device's own (system), the website's (page), or a sans serif, serif, rounded or monospaced face the device has.")), ("colors", z::object([("widgetPrimary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("widgetSecondary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("widgetBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("reviewPrimary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("reviewSecondary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("reviewBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("star", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("border", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("aiSummary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("button", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("buttonText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("avatarBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("avatarText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef.")))]).describe("The colours with the custom theme: the widget's title and figures (widgetPrimary), its quieter words (widgetSecondary) and background; each review's words, date and name, and card; the stars; the cards' border; the AI summary's title; the write-a-review button and its words; the reviewer's initials circle and its letters.")), ("summaryType", z::enumeration(&["short", "detailed", "action-points"]).describe("What review-widgets.summary.refresh writes: a few sentences, a fuller paragraph, or points the business could act on.")), ("summaryPosition", z::enumeration(&["inline", "top"]).describe("Where the AI summary shows: as the first card with the reviews (above them in the list), or across the top.")), ("showDate", z::boolean().describe("Whether each review shows its date.")), ("showAvatar", z::boolean().describe("Whether each review shows its reviewer's initials in a circle.")), ("excludeEmpty", z::boolean().describe("Whether reviews with a rating but no words are left out."))]))]))), ("themes", z::object([("light", z::object([("widgetPrimary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("widgetSecondary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("widgetBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("reviewPrimary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("reviewSecondary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("reviewBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("star", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("border", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("aiSummary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("button", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("buttonText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("avatarBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("avatarText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef.")))]).describe("The colours with the custom theme: the widget's title and figures (widgetPrimary), its quieter words (widgetSecondary) and background; each review's words, date and name, and card; the stars; the cards' border; the AI summary's title; the write-a-review button and its words; the reviewer's initials circle and its letters.")), ("dark", z::object([("widgetPrimary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("widgetSecondary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("widgetBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("reviewPrimary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("reviewSecondary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("reviewBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("star", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("border", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("aiSummary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("button", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("buttonText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("avatarBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("avatarText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef.")))]).describe("The colours with the custom theme: the widget's title and figures (widgetPrimary), its quieter words (widgetSecondary) and background; each review's words, date and name, and card; the stars; the cards' border; the AI summary's title; the write-a-review button and its words; the reviewer's initials circle and its letters."))])), ("previewUrl", z::string()), ("cards", z::array(z::object([("id", z::string()), ("type", z::enumeration(&["funnel", "website", "store", "webinar", "blog", "form", "survey", "quiz", "email", "social", "ad", "whatsapp", "snippet", "document", "invoice", "estimate", "project", "workflow", "dashboard", "review-widget", "certificate", "custom-object", "snapshot-starter", "page-starter"])), ("name", z::string()), ("description", z::string().nullable()), ("category", z::string().nullable()), ("tags", z::array(z::string())), ("source", z::enumeration(&["built-in", "saved", "shared-item"])), ("updatedAt", z::string().nullable()), ("preview", z::discriminated_union("kind", vec![z::object([("kind", z::literal(json!("none")))]), z::object([("kind", z::literal(json!("text"))), ("text", z::string())]), z::object([("kind", z::literal(json!("frame"))), ("url", z::string())]), z::object([("kind", z::literal(json!("image"))), ("url", z::string())])])), ("saved", z::object([("by", z::string().nullable()), ("from", z::string().nullable())]).nullable().optional())]))), ("nextCursor", z::string().nullable())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "reputation", action: RoleAction::View },
            copy: CopyRule { snapshots: "copy", shared_items: "not-applicable", reason: Some("The Sub-account's own widgets of its own reviews.") },
            examples: vec![json!({  })],
            includes: vec!["brands.theme.get"],
            handler: handler(templates_list),
            ..Tool::default()
        }),
        // review-widgets.show
        record_tool(Tool {
            name: "review-widgets.show",
            title: "Show a review widget",
            description: "What a published widget shows a visitor of any website, with no sign-in: the reviews from its sites (and those added by hand, labelled so, unless it leaves them out) at or above its lowest rating, newest first, up to its number (none with reviewType videos; those with no words left out when the design says), the average and count of every review from those sites, the approved video testimonials (unless it leaves them out), each with a short-lived link, its type and design, the Brand's name and where its write-a-review button goes. It holds nothing from a third party.",
            input: z::object([("widget", z::string().min(22).max(128))]),
            output: z::object([("name", z::string()), ("status", z::enumeration(&["draft", "published"])), ("layout", z::enumeration(&["list", "grid", "masonry", "carousel", "slider", "badge", "classic"]).describe("The type: list (one card a row), grid (four columns), masonry (four uneven columns), carousel (a row of cards with paging), slider (one large card at a time beside the summary), badge (a small card floating at the bottom left, one review at a time) or classic (the older look, two reviews a page).")), ("summary", z::string().nullable().describe("Its AI summary of the reviews, when it shows one.")), ("averageRating", z::number().nullable().describe("Over every review from its sites, whatever the lowest rating shown.")), ("reviewCount", z::number().int().describe("Every review from its sites.")), ("reviews", z::array(z::object([("id", ID.clone()), ("rating", z::number().int()), ("body", z::string()), ("author", z::string()), ("site", z::string()), ("siteLabel", z::string()), ("leftAt", instant())])).describe("The reviews it shows, newest first; none with reviewType videos.")), ("videos", z::array(z::object([("id", ID.clone()), ("title", z::string()), ("author", z::string()), ("durationSeconds", z::number()), ("receivedAt", instant()), ("url", z::string().describe("A short-lived link on the file host to play it."))])).describe("The approved video testimonials whose permission stands, newest first, when it shows them.")), ("design", z::object([("reviewType", z::enumeration(&["reviews", "videos"]).describe("What its cards show: the reviews, or the approved video testimonials.")), ("title", z::string().max(200).describe("The heading above it; empty for none.")), ("description", z::string().max(500).describe("A line under the heading (the classic type shows it as its subtitle); empty for none.")), ("showRating", z::boolean().describe("Whether the header shows the average and its stars.")), ("showCount", z::boolean().describe("Whether the header shows how many reviews there are.")), ("showWriteReview", z::boolean().describe("Whether the header shows the write-a-review button (only where there is a link for it).")), ("writeReviewUrl", z::string().nullable().describe("The write-a-review button's own link (http or https); null for the Sub-account's published review page.")), ("poweredBy", z::boolean().describe("Whether \"Powered by\" and the Brand's name show small at the bottom right.")), ("sliderSeconds", z::number().int().gte(2).lte(30).describe("How long the slider and the badge show each review before the next.")), ("theme", z::enumeration(&["light", "dark", "custom"]).describe("Light or dark colours, or the custom colours in `colors`.")), ("pagination", z::enumeration(&["numbers", "dots"]).describe("How the carousel, slider and classic types show their pages.")), ("font", z::enumeration(&["system", "page", "sans", "serif", "rounded", "mono"]).describe("The type face: the device's own (system), the website's (page), or a sans serif, serif, rounded or monospaced face the device has.")), ("colors", z::object([("widgetPrimary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("widgetSecondary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("widgetBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("reviewPrimary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("reviewSecondary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("reviewBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("star", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("border", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("aiSummary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("button", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("buttonText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("avatarBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("avatarText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef.")))]).describe("The colours with the custom theme: the widget's title and figures (widgetPrimary), its quieter words (widgetSecondary) and background; each review's words, date and name, and card; the stars; the cards' border; the AI summary's title; the write-a-review button and its words; the reviewer's initials circle and its letters.")), ("summaryType", z::enumeration(&["short", "detailed", "action-points"]).describe("What review-widgets.summary.refresh writes: a few sentences, a fuller paragraph, or points the business could act on.")), ("summaryPosition", z::enumeration(&["inline", "top"]).describe("Where the AI summary shows: as the first card with the reviews (above them in the list), or across the top.")), ("showDate", z::boolean().describe("Whether each review shows its date.")), ("showAvatar", z::boolean().describe("Whether each review shows its reviewer's initials in a circle.")), ("excludeEmpty", z::boolean().describe("Whether reviews with a rating but no words are left out."))])), ("brandName", z::string().nullable().describe("The Brand's name, for \"Powered by\"; null when unknown.")), ("writeReviewUrl", z::string().nullable().describe("Where the write-a-review button goes: the design's own link, else the Sub-account's review page while it is published; null for no button."))]),
            tables: vec![],
            action_class: ActionClass::Read,
            principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App, PrincipalKind::Visitor],
            permission: Permission { module: "reputation", action: RoleAction::View },
            copy: CopyRule { snapshots: "copy", shared_items: "not-applicable", reason: Some("The Sub-account's own widgets of its own reviews.") },
            examples: vec![json!({ "widget": "rw-0123456789abcdefghijklmn" })],
            includes: vec!["brands.theme.get"],
            visitor: Some(widget_visitor()),
            handler: handler(review_widgets_show),
            ..Tool::default()
        }),
        // review-widgets.embed
        record_tool(Tool {
            name: "review-widgets.embed",
            title: "A published review widget's embed",
            description: "The platform's own read for a published widget's embed (the script and frame pages our hosts serve by its public token): what review-widgets.show answers a visitor, read at the moment of the view; a draft or deleted widget is not found.",
            input: z::object([("widget", z::string().min(22).max(128))]),
            output: z::object([("name", z::string()), ("status", z::enumeration(&["draft", "published"])), ("layout", z::enumeration(&["list", "grid", "masonry", "carousel", "slider", "badge", "classic"]).describe("The type: list (one card a row), grid (four columns), masonry (four uneven columns), carousel (a row of cards with paging), slider (one large card at a time beside the summary), badge (a small card floating at the bottom left, one review at a time) or classic (the older look, two reviews a page).")), ("summary", z::string().nullable().describe("Its AI summary of the reviews, when it shows one.")), ("averageRating", z::number().nullable().describe("Over every review from its sites, whatever the lowest rating shown.")), ("reviewCount", z::number().int().describe("Every review from its sites.")), ("reviews", z::array(z::object([("id", ID.clone()), ("rating", z::number().int()), ("body", z::string()), ("author", z::string()), ("site", z::string()), ("siteLabel", z::string()), ("leftAt", instant())])).describe("The reviews it shows, newest first; none with reviewType videos.")), ("videos", z::array(z::object([("id", ID.clone()), ("title", z::string()), ("author", z::string()), ("durationSeconds", z::number()), ("receivedAt", instant()), ("url", z::string().describe("A short-lived link on the file host to play it."))])).describe("The approved video testimonials whose permission stands, newest first, when it shows them.")), ("design", z::object([("reviewType", z::enumeration(&["reviews", "videos"]).describe("What its cards show: the reviews, or the approved video testimonials.")), ("title", z::string().max(200).describe("The heading above it; empty for none.")), ("description", z::string().max(500).describe("A line under the heading (the classic type shows it as its subtitle); empty for none.")), ("showRating", z::boolean().describe("Whether the header shows the average and its stars.")), ("showCount", z::boolean().describe("Whether the header shows how many reviews there are.")), ("showWriteReview", z::boolean().describe("Whether the header shows the write-a-review button (only where there is a link for it).")), ("writeReviewUrl", z::string().nullable().describe("The write-a-review button's own link (http or https); null for the Sub-account's published review page.")), ("poweredBy", z::boolean().describe("Whether \"Powered by\" and the Brand's name show small at the bottom right.")), ("sliderSeconds", z::number().int().gte(2).lte(30).describe("How long the slider and the badge show each review before the next.")), ("theme", z::enumeration(&["light", "dark", "custom"]).describe("Light or dark colours, or the custom colours in `colors`.")), ("pagination", z::enumeration(&["numbers", "dots"]).describe("How the carousel, slider and classic types show their pages.")), ("font", z::enumeration(&["system", "page", "sans", "serif", "rounded", "mono"]).describe("The type face: the device's own (system), the website's (page), or a sans serif, serif, rounded or monospaced face the device has.")), ("colors", z::object([("widgetPrimary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("widgetSecondary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("widgetBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("reviewPrimary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("reviewSecondary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("reviewBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("star", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("border", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("aiSummary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("button", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("buttonText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("avatarBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("avatarText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef.")))]).describe("The colours with the custom theme: the widget's title and figures (widgetPrimary), its quieter words (widgetSecondary) and background; each review's words, date and name, and card; the stars; the cards' border; the AI summary's title; the write-a-review button and its words; the reviewer's initials circle and its letters.")), ("summaryType", z::enumeration(&["short", "detailed", "action-points"]).describe("What review-widgets.summary.refresh writes: a few sentences, a fuller paragraph, or points the business could act on.")), ("summaryPosition", z::enumeration(&["inline", "top"]).describe("Where the AI summary shows: as the first card with the reviews (above them in the list), or across the top.")), ("showDate", z::boolean().describe("Whether each review shows its date.")), ("showAvatar", z::boolean().describe("Whether each review shows its reviewer's initials in a circle.")), ("excludeEmpty", z::boolean().describe("Whether reviews with a rating but no words are left out."))])), ("brandName", z::string().nullable().describe("The Brand's name, for \"Powered by\"; null when unknown.")), ("writeReviewUrl", z::string().nullable().describe("Where the write-a-review button goes: the design's own link, else the Sub-account's review page while it is published; null for no button."))]),
            tables: vec![],
            action_class: ActionClass::Read,
            principals: vec![PrincipalKind::System],
            permission: Permission { module: "reputation", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
            examples: vec![json!({ "widget": "rw-0123456789abcdefghijklmn" })],
            platform_calls: vec!["brands.theme.get"],
            handler: handler(review_widgets_embed),
            ..Tool::default()
        }),
        // review-widgets.preview
        record_tool(Tool {
            name: "review-widgets.preview",
            title: "Preview a review widget",
            description: "What a widget with these settings would show, saved or not, for an editor's preview (the look is the editor's own draft): the reviews from the sites given (and those added by hand unless handReviews is false) at or above the lowest rating, newest first, up to the number (none with reviewType videos; those with no words left out with excludeEmpty), the average and count, the approved videos, the Brand's name and where the write-a-review button would go without a link of its own. Saves nothing.",
            input: z::object([("sourceIds", z::array(ID.clone()).max(20).describe("The review sites whose reviews it would show.")), ("handReviews", z::boolean().optional()), ("videos", z::boolean().optional()), ("minRating", z::number().int().gte(1).lte(5).optional()), ("maxReviews", z::number().int().gte(1).lte(100).optional()), ("reviewType", z::enumeration(&["reviews", "videos"]).describe("What its cards show: the reviews, or the approved video testimonials.").optional()), ("excludeEmpty", z::boolean().optional())]),
            output: z::object([("name", z::string()), ("status", z::enumeration(&["draft", "published"])), ("layout", z::enumeration(&["list", "grid", "masonry", "carousel", "slider", "badge", "classic"]).describe("The type: list (one card a row), grid (four columns), masonry (four uneven columns), carousel (a row of cards with paging), slider (one large card at a time beside the summary), badge (a small card floating at the bottom left, one review at a time) or classic (the older look, two reviews a page).")), ("summary", z::string().nullable().describe("Its AI summary of the reviews, when it shows one.")), ("averageRating", z::number().nullable().describe("Over every review from its sites, whatever the lowest rating shown.")), ("reviewCount", z::number().int().describe("Every review from its sites.")), ("reviews", z::array(z::object([("id", ID.clone()), ("rating", z::number().int()), ("body", z::string()), ("author", z::string()), ("site", z::string()), ("siteLabel", z::string()), ("leftAt", instant())])).describe("The reviews it shows, newest first; none with reviewType videos.")), ("videos", z::array(z::object([("id", ID.clone()), ("title", z::string()), ("author", z::string()), ("durationSeconds", z::number()), ("receivedAt", instant()), ("url", z::string().describe("A short-lived link on the file host to play it."))])).describe("The approved video testimonials whose permission stands, newest first, when it shows them.")), ("design", z::object([("reviewType", z::enumeration(&["reviews", "videos"]).describe("What its cards show: the reviews, or the approved video testimonials.")), ("title", z::string().max(200).describe("The heading above it; empty for none.")), ("description", z::string().max(500).describe("A line under the heading (the classic type shows it as its subtitle); empty for none.")), ("showRating", z::boolean().describe("Whether the header shows the average and its stars.")), ("showCount", z::boolean().describe("Whether the header shows how many reviews there are.")), ("showWriteReview", z::boolean().describe("Whether the header shows the write-a-review button (only where there is a link for it).")), ("writeReviewUrl", z::string().nullable().describe("The write-a-review button's own link (http or https); null for the Sub-account's published review page.")), ("poweredBy", z::boolean().describe("Whether \"Powered by\" and the Brand's name show small at the bottom right.")), ("sliderSeconds", z::number().int().gte(2).lte(30).describe("How long the slider and the badge show each review before the next.")), ("theme", z::enumeration(&["light", "dark", "custom"]).describe("Light or dark colours, or the custom colours in `colors`.")), ("pagination", z::enumeration(&["numbers", "dots"]).describe("How the carousel, slider and classic types show their pages.")), ("font", z::enumeration(&["system", "page", "sans", "serif", "rounded", "mono"]).describe("The type face: the device's own (system), the website's (page), or a sans serif, serif, rounded or monospaced face the device has.")), ("colors", z::object([("widgetPrimary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("widgetSecondary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("widgetBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("reviewPrimary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("reviewSecondary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("reviewBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("star", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("border", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("aiSummary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("button", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("buttonText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("avatarBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("avatarText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef.")))]).describe("The colours with the custom theme: the widget's title and figures (widgetPrimary), its quieter words (widgetSecondary) and background; each review's words, date and name, and card; the stars; the cards' border; the AI summary's title; the write-a-review button and its words; the reviewer's initials circle and its letters.")), ("summaryType", z::enumeration(&["short", "detailed", "action-points"]).describe("What review-widgets.summary.refresh writes: a few sentences, a fuller paragraph, or points the business could act on.")), ("summaryPosition", z::enumeration(&["inline", "top"]).describe("Where the AI summary shows: as the first card with the reviews (above them in the list), or across the top.")), ("showDate", z::boolean().describe("Whether each review shows its date.")), ("showAvatar", z::boolean().describe("Whether each review shows its reviewer's initials in a circle.")), ("excludeEmpty", z::boolean().describe("Whether reviews with a rating but no words are left out."))])), ("brandName", z::string().nullable().describe("The Brand's name, for \"Powered by\"; null when unknown.")), ("writeReviewUrl", z::string().nullable().describe("Where the write-a-review button goes: the design's own link, else the Sub-account's review page while it is published; null for no button."))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "reputation", action: RoleAction::View },
            copy: CopyRule { snapshots: "copy", shared_items: "not-applicable", reason: Some("The Sub-account's own widgets of its own reviews.") },
            examples: vec![json!({ "sourceIds": [], "minRating": 4, "excludeEmpty": true })],
            includes: vec!["brands.theme.get"],
            handler: handler(review_widgets_preview),
            ..Tool::default()
        }),
        // review-widgets.summary.refresh
        record_tool(Tool {
            name: "review-widgets.summary.refresh",
            title: "Write a review widget's AI summary",
            description: "Has AI sum up a widget's reviews (every live review it covers, the newest 100, whatever the lowest rating it shows) as its design's summary type says (a few sentences, a fuller paragraph, or points to act on), shown on the widget while its aiSummary is on. Charged to the Wallet as AI. Write it again when new reviews come in; undo puts the earlier summary back, and the AI charge stays.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("id", ID.clone()), ("name", z::string()), ("sourceIds", z::array(ID.clone())), ("handReviews", z::boolean().describe("Whether it also shows the reviews added by hand, labelled so.")), ("videos", z::boolean().describe("Whether it also shows the approved video testimonials (below the reviews; with reviewType videos they are its cards).")), ("minRating", z::number().int()), ("maxReviews", z::number().int()), ("layout", z::enumeration(&["list", "grid", "masonry", "carousel", "slider", "badge", "classic"]).describe("The type: list (one card a row), grid (four columns), masonry (four uneven columns), carousel (a row of cards with paging), slider (one large card at a time beside the summary), badge (a small card floating at the bottom left, one review at a time) or classic (the older look, two reviews a page).")), ("aiSummary", z::boolean().describe("Whether it shows its AI summary of the reviews.")), ("summary", z::string().nullable().describe("The AI summary as last written (review-widgets.summary.refresh).")), ("summaryAt", instant().nullable()), ("status", z::enumeration(&["draft", "published"])), ("design", z::object([("reviewType", z::enumeration(&["reviews", "videos"]).describe("What its cards show: the reviews, or the approved video testimonials.")), ("title", z::string().max(200).describe("The heading above it; empty for none.")), ("description", z::string().max(500).describe("A line under the heading (the classic type shows it as its subtitle); empty for none.")), ("showRating", z::boolean().describe("Whether the header shows the average and its stars.")), ("showCount", z::boolean().describe("Whether the header shows how many reviews there are.")), ("showWriteReview", z::boolean().describe("Whether the header shows the write-a-review button (only where there is a link for it).")), ("writeReviewUrl", z::string().nullable().describe("The write-a-review button's own link (http or https); null for the Sub-account's published review page.")), ("poweredBy", z::boolean().describe("Whether \"Powered by\" and the Brand's name show small at the bottom right.")), ("sliderSeconds", z::number().int().gte(2).lte(30).describe("How long the slider and the badge show each review before the next.")), ("theme", z::enumeration(&["light", "dark", "custom"]).describe("Light or dark colours, or the custom colours in `colors`.")), ("pagination", z::enumeration(&["numbers", "dots"]).describe("How the carousel, slider and classic types show their pages.")), ("font", z::enumeration(&["system", "page", "sans", "serif", "rounded", "mono"]).describe("The type face: the device's own (system), the website's (page), or a sans serif, serif, rounded or monospaced face the device has.")), ("colors", z::object([("widgetPrimary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("widgetSecondary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("widgetBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("reviewPrimary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("reviewSecondary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("reviewBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("star", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("border", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("aiSummary", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("button", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("buttonText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("avatarBackground", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef."))), ("avatarText", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour is a hex code such as #155eef.")))]).describe("The colours with the custom theme: the widget's title and figures (widgetPrimary), its quieter words (widgetSecondary) and background; each review's words, date and name, and card; the stars; the cards' border; the AI summary's title; the write-a-review button and its words; the reviewer's initials circle and its letters.")), ("summaryType", z::enumeration(&["short", "detailed", "action-points"]).describe("What review-widgets.summary.refresh writes: a few sentences, a fuller paragraph, or points the business could act on.")), ("summaryPosition", z::enumeration(&["inline", "top"]).describe("Where the AI summary shows: as the first card with the reviews (above them in the list), or across the top.")), ("showDate", z::boolean().describe("Whether each review shows its date.")), ("showAvatar", z::boolean().describe("Whether each review shows its reviewer's initials in a circle.")), ("excludeEmpty", z::boolean().describe("Whether reviews with a rating but no words are left out."))])), ("isDefault", z::boolean().describe("Whether it is the Sub-account's default widget, the one the Review widgets screen opens with.")), ("embedCode", z::string().describe("The HTML to paste into any website as a frame: the widget's page on the Brand's app host (url).")), ("frameCode", z::string().describe("The frame with the small script that fits its height to what it shows, as one paste.")), ("scriptCode", z::string().describe("The script tag to paste into any website: it draws the widget in the page itself, fitting its width, from the Brand's app host.")), ("url", z::string()), ("createdAt", instant()), ("updatedAt", instant())]),
            tables: vec!["review_widgets"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("The AI charge stays; write the summary again, or turn aiSummary off."),
            permission: Permission { module: "reputation", action: RoleAction::Edit },
            copy: CopyRule { snapshots: "copy", shared_items: "not-applicable", reason: Some("The Sub-account's own widgets of its own reviews.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            includes: vec!["brands.theme.get", "ai.text.draft"],
            spends: Some(ai_spends()),
            handler: handler(summary_refresh),
            ..Tool::default()
        }),
    ]
}
