// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::kit::photo::{Photo, PhotoFailure, PhotoOptions, photo_jpeg, photo_variant_jpeg};
use madops_base::kit::{NewPublicToken, add_public_token, new_bearer};
use madops_base::params;
use madops_base::record::Place;
use madops_base::record::country::place_language;
use madops_base::shared::words::words;
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::common::{RowPlace, contact_info, db_of, given_email, given_is_own, log_row, settings_of, sql_one, sql_rows};
use crate::deps::Deps;
use crate::util::{arr, b, get, iso, is_null, s, st};

pub const PRODUCT_TOKEN: &str = "payments.product";
pub const ORDER_REVIEW_TOKEN: &str = "payments.order-review";
pub const REVIEW_SUBMITTED: &str = "payments.product-review.submitted";

pub fn review_status() -> Schema {
    z::enumeration(&["pending", "published", "hidden"])
}

pub fn request_channel() -> Schema {
    z::enumeration(&["email", "sms", "whatsapp"])
}

pub const ASK_DAYS_MAX: i64 = 60;

fn ask_schema() -> Schema {
    z::object([
        ("on", z::boolean()),
        ("afterDays", z::number().int().min(0).max(ASK_DAYS_MAX)),
        ("channels", z::array(request_channel()).min(1).max(3)),
        ("message", z::string().trim().min(1).max(1_600).nullable()),
    ])
}

pub fn product_review_settings() -> Schema {
    z::object([("on", z::boolean()), ("publish", z::enumeration(&["manual", "verified", "all"])), ("openReviews", z::boolean()), ("ask", ask_schema())])
}

pub fn review_defaults() -> Value {
    json!({ "on": false, "publish": "manual", "openReviews": false, "ask": { "on": false, "afterDays": 3, "channels": ["email"], "message": null } })
}

fn parsed_or(schema: &Schema, value: Option<&Value>, fallback: &Value) -> Value {
    match schema.parse_opt(value) {
        Ok(Some(v)) => v,
        Ok(None) => Value::Null,
        Err(_) => fallback.clone(),
    }
}

pub fn review_settings_in(stored: &Value) -> Value {
    let raw = stored.as_object().cloned().unwrap_or_default();
    let defaults = review_defaults();
    let shape = product_review_settings();
    let part = |key: &str| parsed_or(shape.field(key).unwrap_or(&z::any()), raw.get(key), get(&defaults, key));
    let ask = raw.get("ask").and_then(Value::as_object).cloned().unwrap_or_default();
    let ask_shape = ask_schema();
    let ask_part = |key: &str| parsed_or(ask_shape.field(key).unwrap_or(&z::any()), ask.get(key), get(get(&defaults, "ask"), key));
    let mut channels: Vec<Value> = Vec::new();
    if let Value::Array(items) = ask_part("channels") {
        for c in items {
            if !channels.contains(&c) {
                channels.push(c);
            }
        }
    }
    json!({
        "on": part("on"),
        "publish": part("publish"),
        "openReviews": part("openReviews"),
        "ask": { "on": ask_part("on"), "afterDays": ask_part("afterDays"), "channels": channels, "message": ask_part("message") },
    })
}

pub struct ReviewSettings {
    pub settings: Value,
    pub id: Option<String>,
}

pub async fn review_settings_of(db: &Db, place: &Place, lock: bool) -> Result<ReviewSettings, Error> {
    let row = settings_of(db, place, lock).await?;
    Ok(ReviewSettings { settings: review_settings_in(get(&row, "product_reviews")), id: s(&row, "id") })
}

pub fn status_after_send(settings: &Value, before: Option<&str>, verified: bool, has_photo: bool) -> &'static str {
    if before == Some("hidden") {
        return "hidden";
    }
    if has_photo {
        return "pending";
    }
    let publish = st(settings, "publish");
    if publish == "all" || (publish == "verified" && verified) {
        return "published";
    }
    "pending"
}

pub fn product_review() -> Schema {
    z::object([
        ("id", z::uuid()),
        ("productId", z::uuid()),
        ("productName", z::string().nullable()),
        ("contactId", z::uuid().nullable()),
        ("orderId", z::uuid().nullable()),
        ("verified", z::boolean()),
        ("via", z::enumeration(&["order-link", "product-page"])),
        ("rating", z::number().int().min(1).max(5)),
        ("title", z::string()),
        ("body", z::string()),
        ("author", z::string()),
        ("photo", z::boolean()),
        ("status", review_status()),
        ("reply", z::object([("body", z::string()), ("by", z::string().nullable()), ("at", z::string())]).nullable()),
        ("replyDraft", z::string().nullable()),
        ("submittedAt", z::string()),
        ("editedAt", z::string().nullable()),
        ("publishedAt", z::string().nullable()),
    ])
}

pub fn review_out(row: &Value, product_name: Option<&str>, contact_seen: bool) -> Value {
    let reply = if is_null(row, "reply_body") || is_null(row, "replied_at") {
        Value::Null
    } else {
        json!({ "body": get(row, "reply_body"), "by": get(row, "reply_by"), "at": iso(get(row, "replied_at")) })
    };
    json!({
        "id": get(row, "id"),
        "productId": get(row, "product_id"),
        "productName": product_name,
        "contactId": if contact_seen { get(row, "contact_id").clone() } else { Value::Null },
        "orderId": get(row, "order_id"),
        "verified": get(row, "verified"),
        "via": get(row, "via"),
        "rating": get(row, "rating"),
        "title": get(row, "title"),
        "body": get(row, "body"),
        "author": get(row, "author"),
        "photo": get(row, "has_photo"),
        "status": get(row, "status"),
        "reply": reply,
        "replyDraft": get(row, "reply_draft"),
        "submittedAt": iso(get(row, "submitted_at")),
        "editedAt": iso(get(row, "edited_at")),
        "publishedAt": iso(get(row, "published_at")),
    })
}

pub fn public_review() -> Schema {
    z::object([
        ("id", z::uuid()),
        ("rating", z::number().int().min(1).max(5)),
        ("title", z::string()),
        ("body", z::string()),
        ("author", z::string()),
        ("verified", z::boolean()),
        ("photo", z::boolean()),
        ("reply", z::object([("body", z::string()), ("at", z::string())]).nullable()),
        ("submittedAt", z::string()),
    ])
}

pub fn public_out(row: &Value) -> Value {
    let reply = if is_null(row, "reply_body") || is_null(row, "replied_at") { Value::Null } else { json!({ "body": get(row, "reply_body"), "at": iso(get(row, "replied_at")) }) };
    let submitted = if is_null(row, "edited_at") { get(row, "submitted_at") } else { get(row, "edited_at") };
    json!({
        "id": get(row, "id"),
        "rating": get(row, "rating"),
        "title": get(row, "title"),
        "body": get(row, "body"),
        "author": get(row, "author"),
        "verified": get(row, "verified"),
        "photo": get(row, "has_photo"),
        "reply": reply,
        "submittedAt": iso(submitted),
    })
}

pub fn review_summary() -> Schema {
    z::object([
        ("productId", z::uuid()),
        ("count", z::number().int().nonnegative()),
        ("average", z::number().nullable()),
        ("stars", z::object([("1", z::number().int()), ("2", z::number().int()), ("3", z::number().int()), ("4", z::number().int()), ("5", z::number().int())])),
    ])
}

pub async fn summaries_of(db: &Db, place: &Place, product_ids: &[String]) -> Result<Vec<Value>, Error> {
    let ids = crate::util::unique(product_ids.iter().cloned());
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let found = sql_rows(
        db,
        "SELECT product_id, rating, count(*)::int AS n FROM payments.product_reviews
      WHERE sub_account_id = $1 AND account_id = $2 AND product_id = ANY ($3::uuid[]) AND status = 'published' AND deleted_at IS NULL
      GROUP BY product_id, rating",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), crate::util::ids(&ids)],
    )
    .await?;
    Ok(ids
        .iter()
        .map(|product_id| {
            let mut stars = [0i64; 5];
            for f in &found {
                let rating = crate::util::n(f, "rating");
                if st(f, "product_id") == *product_id && (1..=5).contains(&rating) {
                    stars[(rating - 1) as usize] = crate::util::n(f, "n");
                }
            }
            let count: i64 = stars.iter().sum();
            let sum: i64 = stars.iter().enumerate().map(|(i, n)| (i as i64 + 1) * n).sum();
            let average = (count != 0).then(|| ((sum as f64 * 100.0) / count as f64 + 0.5).floor() / 100.0);
            json!({ "productId": product_id, "count": count, "average": average, "stars": { "1": stars[0], "2": stars[1], "3": stars[2], "4": stars[3], "5": stars[4] } })
        })
        .collect())
}

pub struct ProductName {
    pub name: String,
    pub gone: bool,
}

pub async fn product_names(db: &Db, place: &Place, ids: &[String]) -> Result<Vec<(String, ProductName)>, Error> {
    let wanted = crate::util::unique(ids.iter().cloned());
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    let found = sql_rows(
        db,
        "SELECT id, name, trashed_at, deleted_at FROM payments.products WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), crate::util::ids(&wanted)],
    )
    .await?;
    Ok(found.iter().map(|p| (st(p, "id"), ProductName { name: st(p, "name"), gone: !is_null(p, "trashed_at") || !is_null(p, "deleted_at") })).collect())
}

pub async fn live_product(db: &Db, place: &Place, id: &str) -> Result<Option<Value>, Error> {
    sql_one(
        db,
        "SELECT id, name, description FROM payments.products WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND trashed_at IS NULL AND deleted_at IS NULL",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id],
    )
    .await
}

pub fn order_products(order: &Value) -> Vec<String> {
    crate::util::unique(arr(order, "lines").iter().filter_map(|l| s(l, "productId")))
}

pub async fn review_origin(deps: &Deps, place: &Place) -> String {
    let link_place = madops_base::shared::links::LinkPlace { account_id: place.account_id.clone(), sub_account_id: Some(place.sub_account_id.clone()), brand_id: None };
    madops_base::shared::links::link_origin(deps.link_host().as_deref(), &link_place, &deps.pay_origin).await
}

pub fn order_review_url(origin: &str, token: &str) -> Result<String, Error> {
    madops_base::attention::app_link(origin, &format!("/purchase-review/{token}"))
}

pub fn product_review_url(origin: &str, product_id: &str) -> Result<String, Error> {
    madops_base::attention::app_link(origin, &format!("/product-review/{product_id}"))
}

pub enum ReviewLink {
    Made { url: String, token: String },
    Not(&'static str),
}

pub async fn order_review_link(deps: &Deps, ctx: &Ctx, place: &Place, order: &Value) -> Result<ReviewLink, Error> {
    let Some(contact_id) = s(order, "contact_id") else { return Ok(ReviewLink::Not("The order names no Contact to ask.")) };
    if order_products(order).is_empty() {
        return Ok(ReviewLink::Not("The order bought nothing from the catalogue to review."));
    }
    let db = db_of(ctx)?;
    let order_id = st(order, "id");
    let read = || async {
        sql_one(
            db,
            "SELECT token, deleted_at FROM payments.order_review_links WHERE sub_account_id = $1 AND account_id = $2 AND order_id = $3",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), order_id.as_str()],
        )
        .await
    };
    let kept = read().await?;
    if kept.as_ref().is_some_and(|k| madops_base::js::truthy(get(k, "deleted_at"))) {
        return Ok(ReviewLink::Not("The order's review link was taken back."));
    }
    let token = match kept.as_ref().and_then(|k| s(k, "token")) {
        Some(token) => token,
        None => {
            let made = new_bearer();
            let id = madops_base::ids::new_id();
            let inserted = db
                .execute(
                    "INSERT INTO payments.order_review_links (sub_account_id, account_id, id, order_id, contact_id, token, created_at) VALUES ($1, $2, $3, $4, $5, $6, clock_timestamp())
       ON CONFLICT (sub_account_id, account_id, order_id) DO NOTHING",
                    params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str(), order_id.as_str(), contact_id.as_str(), made.as_str()],
                )
                .await?;
            if inserted == 1 {
                add_public_token(db, &NewPublicToken { kind: ORDER_REVIEW_TOKEN.into(), value: Some(made.clone()), expires_at: None, plain: false }).await?;
                log_row(ctx, "order-review-link", &RowPlace::from(place), &id, None).await?;
            }
            read().await?.and_then(|r| s(&r, "token")).unwrap_or(made)
        }
    };
    Ok(ReviewLink::Made { url: order_review_url(&review_origin(deps, place).await, &token)?, token })
}

pub async fn receipt_review_line(deps: &Deps, ctx: &Ctx, place: &Place, order_id: &str) -> Result<Option<String>, Error> {
    let db = db_of(ctx)?;
    let settings = review_settings_of(db, place, false).await?.settings;
    if !b(&settings, "on") {
        return Ok(None);
    }
    let order = sql_one(
        db,
        "SELECT * FROM payments.orders WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), order_id],
    )
    .await?;
    let Some(order) = order.filter(|o| !b(o, "imported")) else { return Ok(None) };
    let contact = contact_info(db, place, s(&order, "contact_id").as_deref()).await?;
    let given = given_email(db, place, order_id, s(&order, "contact_id").as_deref()).await?;
    if given_is_own(given.as_deref(), contact.as_ref()) == Some(false) {
        return Ok(None);
    }
    Ok(match order_review_link(deps, ctx, place, &order).await? {
        ReviewLink::Not(_) => None,
        ReviewLink::Made { url, .. } => Some(words(place_language(db, place).await?, "server.receipt.review", &[("link", &url)])),
    })
}

pub async fn billing_author(db: &Db, place: &Place, order_id: &str) -> Result<String, Error> {
    let billed = sql_one(
        db,
        "SELECT c.customer ->> 'firstName' AS first, c.customer ->> 'lastName' AS last FROM payments.orders o
       JOIN payments.checkouts c ON c.sub_account_id = o.sub_account_id AND c.account_id = o.account_id AND c.id = o.checkout_id
      WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), order_id],
    )
    .await?;
    let first_name = billed.as_ref().and_then(|b| s(b, "first")).unwrap_or_default();
    let last_name = billed.as_ref().and_then(|b| s(b, "last")).unwrap_or_default();
    let whole = format!("{first_name} {last_name}");
    let parts: Vec<&str> = whole.split(|c: char| c.is_whitespace() || c == '\u{FEFF}').filter(|p| !p.is_empty()).collect();
    let first = parts.first().copied().unwrap_or("");
    let author = match parts.last().filter(|_| parts.len() > 1) {
        None => first.to_owned(),
        Some(last) => {
            let initial = String::from_utf16_lossy(&last.encode_utf16().take(1).collect::<Vec<u16>>());
            format!("{first} {}.", initial.to_uppercase())
        }
    };
    Ok(String::from_utf16_lossy(&author.encode_utf16().take(100).collect::<Vec<u16>>()))
}

pub const PHOTO_MAX_BASE64: i64 = (8 * 1024 * 1024 + 2) / 3 * 4;

pub fn read_photo(content_base64: &str) -> Result<Photo, &'static str> {
    let bytes = madops_base::js::node_base64(content_base64);
    let jpeg = bytes.len() > 3 && bytes[0] == 0xff && bytes[1] == 0xd8 && bytes[2] == 0xff;
    let png = bytes.starts_with(&[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
    let webp = bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP";
    if !jpeg && !png && !webp {
        return Err("The picture must be a JPEG, PNG or WebP image.");
    }
    let options = PhotoOptions { max_pixels: 40_000_000, side: 1600, quality: 82 };
    let photo = match photo_variant_jpeg(&bytes, &options) {
        Err(PhotoFailure::Damaged) if jpeg => photo_jpeg(&bytes, &options),
        result => result,
    };
    photo.map_err(|error| match error {
        PhotoFailure::TooLarge => "The picture is too large: at most 40 million pixels.",
        PhotoFailure::Damaged => "The picture is damaged and cannot be read.",
    })
}
