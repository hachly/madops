// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use base64::Engine;
use madops_base::context::{Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base::json::{iso_ms, same_value, stringify};
use madops_base::kit::new_bearer;
use madops_base::params;
use madops_base::record::Place;
use madops_base::record::schemas::list_param;
use madops_base::seams::engine::{ScheduledEventInput, due_event, schedule_event, take_due};
use madops_base::tenant::PrincipalKind;
use madops_base::shared::still_due::STILL_DUE_UNLISTED;
use madops_base::tool::{ActionClass, AttemptLimit, CopyRule, CostEstimate, Exposure, PublicToken, RoleAction, SensitiveKind, Sensitivity, Spends, Tool, UndoRule, VisitorEntry, handler, WhenPaused};
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::card_link_store::business_name;
use crate::checkout_theme::{BUSINESS_LOOK_CALLS, business_logo, business_logo_schema};
use crate::common::{RowPlace, call_error, catalogue_copy, db_of, invalid, lock_under, log_row, not_found, pay_tool, place_of, snap, sql_one, sql_rows, take_referenced};
use crate::deps::deps;
use crate::listing::{Sorted, holds_words, in_range, list_input, moments_of, page_of, read, sorted};
use crate::product_reviews::{
    ASK_DAYS_MAX, ORDER_REVIEW_TOKEN, PHOTO_MAX_BASE64, PRODUCT_TOKEN, ProductName, REVIEW_SUBMITTED, ReviewLink, billing_author, live_product, order_products, order_review_link, product_names, product_review,
    product_review_settings, product_review_url, public_out, public_review, read_photo, request_channel, review_origin, review_out, review_settings_of, review_status, review_summary, status_after_send, summaries_of,
};
use crate::schemas::{EXAMPLE_ID, id};
use crate::store::order_out;
use crate::tools::sales::seen;
use crate::util::{arr, b, get, n, s, st, unique};

const DRAFT_REPLY: &str = "reviews.ai.draft-reply";
const REQUEST_SEND: &str = "review-requests.send";
const UPSERT: &str = "contacts.upsert";
const ASK_TOOL: &str = "payments.product-reviews.ask";
const ASK_EVENT: &str = "payments.product-review.ask-due";
const DAY_MS: i64 = 86_400_000;
const UNPLACED: &str = "no address";

fn ask_key(order_id: &str) -> String {
    format!("payments.product-review-ask:{order_id}")
}

fn copy() -> CopyRule {
    CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A store's reviews are its customers' own words, never copied.") }
}

fn submit_limit() -> AttemptLimit {
    AttemptLimit {
        name: "payments.product-review-submit",
        per: "place",
        rule: json!({ "slowAfter": null, "pauseAfter": 10, "pauseMs": 900_000, "quietMs": 3_600_000 }),
        past: "refuse",
        on_pass: "none",
        message: "Too many reviews came from here at once; try again in a few minutes.",
    }
}

fn unplaced_limit() -> AttemptLimit {
    AttemptLimit {
        name: "payments.product-review-submit-unplaced",
        per: "place",
        rule: json!({ "slowAfter": null, "pauseAfter": 5, "pauseMs": 900_000, "quietMs": 3_600_000 }),
        past: "refuse",
        on_pass: "none",
        message: "Too many reviews came in at once; try again in a few minutes.",
    }
}

fn open_limit() -> AttemptLimit {
    AttemptLimit {
        name: "payments.product-review-open",
        per: "place",
        rule: json!({ "slowAfter": 50, "pauseAfter": 56, "pauseMs": 180_000, "quietMs": 180_000 }),
        past: "refuse",
        on_pass: "none",
        message: "This product took many reviews in a short time; try again in a few minutes.",
    }
}

fn link_token() -> Schema {
    z::string().min(16).max(64)
}

fn rating() -> Schema {
    z::number().int().min(1).message("Ratings run from 1 to 5.").max(5).message("Ratings run from 1 to 5.")
}

fn photo_schema() -> Schema {
    z::object([(
        "contentBase64",
        z::string().min(1).max(PHOTO_MAX_BASE64).message("A picture may be at most 8 MB.").regex("^[A-Za-z0-9+/]*={0,2}$", Some("The picture must be sent as base64.")),
    )])
}

fn sha(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

fn name_of<'a>(names: &'a [(String, ProductName)], id: &str) -> Option<&'a ProductName> {
    names.iter().find(|(k, _)| k == id).map(|(_, v)| v)
}

async fn review_row(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<Value>, Error> {
    sql_one(
        db,
        &format!("SELECT * FROM payments.product_reviews WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL{}", if lock { " FOR UPDATE" } else { "" }),
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id],
    )
    .await
}

async fn staff_out(ctx: &Ctx, place: &Place, list: &[Value]) -> Result<Vec<Value>, Error> {
    let names = product_names(db_of(ctx)?, place, &list.iter().map(|r| st(r, "product_id")).collect::<Vec<_>>()).await?;
    let sight = seen(ctx, place, &list.iter().map(|r| s(r, "contact_id")).collect::<Vec<_>>()).await?;
    Ok(list.iter().map(|r| review_out(r, name_of(&names, &st(r, "product_id")).map(|p| p.name.as_str()), sight.has(&st(r, "contact_id")))).collect())
}

async fn staff_one(ctx: &Ctx, place: &Place, row: &Value) -> Result<Value, Error> {
    staff_out(ctx, place, std::slice::from_ref(row)).await?.into_iter().next().ok_or_else(|| not_found().into())
}

async fn staff_review(ctx: &Ctx, place: &Place, id: &str, lock: bool) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let row = if lock { lock_under(ctx, place, "product-review", &[id.to_owned()], || review_row(db, place, id, true), &[], &[]).await? } else { review_row(db, place, id, false).await? };
    let Some(row) = row else { return Err(not_found().into()) };
    if !seen(ctx, place, &[s(&row, "contact_id")]).await?.has(&st(&row, "contact_id")) {
        return Err(not_found().into());
    }
    Ok(row)
}

fn by_whom(ctx: &Ctx) -> String {
    let p = &ctx.tenant.principal;
    if p.kind == PrincipalKind::User {
        return p.id.clone();
    }
    p.on_behalf_of.clone().unwrap_or_else(|| format!("{}:{}", p.kind.as_str(), p.id))
}

async fn change_review(ctx: &Ctx, place: &Place, id: &str, sets: &str, values: Vec<Param>) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let row_place = RowPlace::from(place);
    let before = snap(db, "product-review", &row_place, id, false).await?;
    let mut all: Vec<Param> = params![place.sub_account_id.as_str(), place.account_id.as_str(), id].to_vec();
    all.extend(values);
    db.execute(&format!("UPDATE payments.product_reviews SET {sets}, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3"), &all).await?;
    log_row(ctx, "product-review", &row_place, id, before.as_ref()).await?;
    review_row(db, place, id, false).await?.ok_or_else(|| not_found().into())
}

async fn order_undone(db: &Db, place: &Place, order: &Value) -> Result<Option<&'static str>, Error> {
    let status = st(&order_out(db, place, order).await?, "status");
    if status == "refunded" {
        return Ok(Some("The order was refunded."));
    }
    let pays = sql_rows(
        db,
        "SELECT p.status, EXISTS (SELECT 1 FROM payments.payment_disputes d WHERE d.sub_account_id = p.sub_account_id AND d.account_id = p.account_id AND d.payment_id = p.id AND d.stage NOT IN ('inquiry', 'closed', 'won')) AS disputed
       FROM payments.payments p WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.order_id = $3 AND p.deleted_at IS NULL AND NOT p.duplicate",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), st(order, "id")],
    )
    .await?;
    if pays.iter().any(|p| b(p, "disputed")) {
        return Ok(Some("A payment of the order is disputed."));
    }
    if status == "unpaid" && !pays.is_empty() && pays.iter().all(|p| st(p, "status") == "failed") {
        return Ok(Some("The order was called off: it was never paid."));
    }
    Ok(None)
}

fn iso_of(row: &Value, key: &str) -> Value {
    get(row, key).clone()
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx)?;
    let all = sql_rows(
        db,
        "SELECT * FROM payments.product_reviews WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL ORDER BY submitted_at DESC, id DESC",
        params![place.sub_account_id.as_str(), place.account_id.as_str()],
    )
    .await?;
    let sight = seen(&ctx, &place, &all.iter().map(|r| s(r, "contact_id")).collect::<Vec<_>>()).await?;
    let names = product_names(db, &place, &all.iter().map(|r| st(r, "product_id")).collect::<Vec<_>>()).await?;
    let product_id = s(&input, "productId");
    let min = get(&input, "minRating").as_i64();
    let max = get(&input, "maxRating").as_i64();
    let verified = get(&input, "verified").as_bool();
    let (from, before) = moments_of(&ctx, &input).await?;
    let query = s(&input, "query");
    let matching: Vec<Value> = all
        .into_iter()
        .filter(|r| {
            let product = name_of(&names, &st(r, "product_id")).map(|p| p.name.as_str());
            sight.has(&st(r, "contact_id"))
                && product_id.as_deref().is_none_or(|p| st(r, "product_id") == p)
                && min.is_none_or(|m| n(r, "rating") >= m)
                && max.is_none_or(|m| n(r, "rating") <= m)
                && verified.is_none_or(|v| b(r, "verified") == v)
                && in_range(r["submitted_at"].as_str(), from.as_deref(), before.as_deref())
                && holds_words(query.as_deref(), &[r["title"].as_str(), r["body"].as_str(), r["author"].as_str(), product])
        })
        .collect();
    let mut counts = json!({ "pending": 0, "published": 0, "hidden": 0 });
    for r in &matching {
        let status = st(r, "status");
        counts[&status] = json!(counts[&status].as_i64().unwrap_or(0) + 1);
    }
    let status = s(&input, "status");
    let narrowed: Vec<Value> = matching.into_iter().filter(|r| status.as_deref().is_none_or(|v| st(r, "status") == v)).collect();
    let Sorted { rows, order } = sorted(narrowed, input.get("sort"), &[("submittedAt", read(|r| iso_of(r, "submitted_at"))), ("rating", read(|r| get(r, "rating").clone())), ("status", read(|r| get(r, "status").clone()))])?;
    let paged = page_of(&rows, &input, "payments.product-reviews", |r| get(r, "submitted_at").clone(), false, order.as_ref())?;
    let reviews: Vec<Value> = paged.rows.iter().map(|r| review_out(r, name_of(&names, &st(r, "product_id")).map(|p| p.name.as_str()), true)).collect();
    Ok(json!({ "reviews": reviews, "cursor": paged.cursor, "counts": counts }))
}

async fn get_review(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let row = staff_review(&ctx, &place, &st(&input, "id"), false).await?;
    staff_one(&ctx, &place, &row).await
}

async fn moderate(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx)?;
    let mut ids = unique(arr(&input, "ids").iter().filter_map(|v| v.as_str().map(str::to_owned)));
    ids.sort();
    let locked = lock_under(
        &ctx,
        &place,
        "product-review",
        &ids,
        || async {
            sql_rows(
                db,
                "SELECT * FROM payments.product_reviews WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND deleted_at IS NULL ORDER BY id FOR UPDATE",
                params![place.sub_account_id.as_str(), place.account_id.as_str(), crate::util::ids(&ids)],
            )
            .await
        },
        &[],
        &[],
    )
    .await?;
    let sight = seen(&ctx, &place, &locked.iter().map(|r| s(r, "contact_id")).collect::<Vec<_>>()).await?;
    let found: Vec<Value> = locked.into_iter().filter(|r| sight.has(&st(r, "contact_id"))).collect();
    for (i, id) in ids.iter().enumerate() {
        if !found.iter().any(|r| st(r, "id") == *id) {
            return Err(invalid(format!("ids.{i}"), "Not a product review here.").into());
        }
    }
    let wanted = st(&input, "status");
    let mut after = Vec::new();
    let mut changed = 0;
    for row in &found {
        if st(row, "status") == wanted {
            after.push(row.clone());
            continue;
        }
        changed += 1;
        let id = st(row, "id");
        after.push(if wanted == "published" {
            change_review(&ctx, &place, &id, "status = $4, published_at = coalesce(published_at, $5::timestamptz)", params!["published", iso_ms(ctx.now())].to_vec()).await?
        } else {
            change_review(&ctx, &place, &id, "status = $4", params![wanted.as_str()].to_vec()).await?
        });
    }
    let out = json!({ "reviews": staff_out(&ctx, &place, &after).await? });
    Ok(if changed == 0 { kept(&ctx, out) } else { out })
}

async fn reply(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let row = staff_review(&ctx, &place, &st(&input, "id"), true).await?;
    let body = s(&input, "body");
    if body == s(&row, "reply_body") && (body.is_none() || get(&row, "reply_draft").is_null()) {
        return Ok(kept(&ctx, staff_one(&ctx, &place, &row).await?));
    }
    let id = st(&row, "id");
    let after = match body {
        None => change_review(&ctx, &place, &id, "reply_body = NULL, reply_by = NULL, replied_at = NULL", Vec::new()).await?,
        Some(body) => change_review(&ctx, &place, &id, "reply_body = $4, reply_by = $5, replied_at = $6::timestamptz, reply_draft = NULL", params![body, by_whom(&ctx), iso_ms(ctx.now())].to_vec()).await?,
    };
    staff_one(&ctx, &place, &after).await
}

fn draft_input(first: &Value, product: Option<&ProductName>) -> Map<String, Value> {
    let texts: Vec<String> = [st(first, "title"), st(first, "body")].into_iter().filter(|t| !madops_base::shared::js::trim(t).is_empty()).collect();
    let mut call = Map::new();
    call.insert("rating".into(), get(first, "rating").clone());
    call.insert("body".into(), json!(texts.join("\n")));
    if st(first, "author") != "" {
        call.insert("author".into(), get(first, "author").clone());
    }
    if let Some(product) = product {
        call.insert("about".into(), json!(product.name));
    }
    call.insert("site".into(), json!("store"));
    call
}

fn first_chars(text: &str, count: usize) -> String {
    String::from_utf16_lossy(&text.encode_utf16().take(count).collect::<Vec<u16>>())
}

async fn suggest(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let first = staff_review(&ctx, &place, &st(&input, "id"), false).await?;
    let product_id = st(&first, "product_id");
    let names = product_names(db, &place, std::slice::from_ref(&product_id)).await?;
    let mut call = draft_input(&first, name_of(&names, &product_id));
    if let Some(instructions) = s(&input, "instructions").filter(|i| !i.is_empty()) {
        call.insert("instructions".into(), json!(instructions));
    }
    let drafted = call_error(ctx.tools().call(DRAFT_REPLY, Value::Object(call)).await?)?;
    let text = match drafted.get("draft") {
        Some(Value::String(t)) if !madops_base::shared::js::trim(t).is_empty() => t.clone(),
        _ => return Err(invalid("id", "AI wrote nothing for this review; try again, or write the answer yourself.").into()),
    };
    let row = staff_review(&ctx, &place, &st(&input, "id"), true).await?;
    let after = change_review(&ctx, &place, &st(&row, "id"), "reply_draft = $4", params![first_chars(madops_base::shared::js::trim(&text), 4_000)].to_vec()).await?;
    staff_one(&ctx, &place, &after).await
}

async fn photo(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx)?;
    let row = review_row(db, &place, &st(&input, "id"), false).await?;
    let Some(row) = row.filter(|r| b(r, "has_photo") && s(&input, "productId").is_none_or(|p| st(r, "product_id") == p)) else { return Err(not_found().into()) };
    if get(&input, "publishedOnly") == &json!(true) {
        if st(&row, "status") != "published" || !b(&review_settings_of(db, &place, false).await?.settings, "on") {
            return Err(not_found().into());
        }
    } else if !seen(&ctx, &place, &[s(&row, "contact_id")]).await?.has(&st(&row, "contact_id")) {
        return Err(not_found().into());
    }
    let found = db
        .query(
            "SELECT content, width, height FROM payments.product_review_photos WHERE sub_account_id = $1 AND account_id = $2 AND review_id = $3",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), st(&row, "id")],
        )
        .await?;
    let Some(photo) = found.first() else { return Err(not_found().into()) };
    let content: Option<Vec<u8>> = photo.get("content")?;
    let Some(content) = content else { return Err(not_found().into()) };
    Ok(json!({
        "contentType": "image/jpeg",
        "contentBase64": base64::engine::general_purpose::STANDARD.encode(content),
        "width": photo.value("width"),
        "height": photo.value("height"),
    }))
}

async fn published(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx)?;
    let settings = review_settings_of(db, &place, false).await?.settings;
    let product_id = st(&input, "productId");
    let empty = json!({ "productId": product_id, "count": 0, "average": null, "stars": { "1": 0, "2": 0, "3": 0, "4": 0, "5": 0 } });
    if !b(&settings, "on") {
        return Ok(json!({ "on": false, "summary": empty, "reviews": [], "cursor": null, "writeUrl": null }));
    }
    let summary = summaries_of(db, &place, std::slice::from_ref(&product_id)).await?.into_iter().next();
    let all = sql_rows(
        db,
        "SELECT * FROM payments.product_reviews WHERE sub_account_id = $1 AND account_id = $2 AND product_id = $3 AND status = 'published' AND deleted_at IS NULL ORDER BY submitted_at DESC, id DESC",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), product_id.as_str()],
    )
    .await?;
    let order = s(&input, "order").unwrap_or_else(|| "newest".to_owned());
    let sort = match order.as_str() {
        "oldest" => Some(json!([{ "field": "at", "direction": "asc" }])),
        "highest" => Some(json!([{ "field": "rating", "direction": "desc" }])),
        "lowest" => Some(json!([{ "field": "rating", "direction": "asc" }])),
        _ => None,
    };
    let Sorted { rows, order: sort_order } = sorted(
        all,
        sort.as_ref(),
        &[
            ("at", read(|r| if get(r, "edited_at").is_null() { get(r, "submitted_at").clone() } else { get(r, "edited_at").clone() })),
            ("rating", read(|r| get(r, "rating").clone())),
        ],
    )?;
    let paged = page_of(&rows, &input, "payments.product-reviews.published", |r| get(r, "submitted_at").clone(), order == "oldest", sort_order.as_ref())?;
    let open = b(&settings, "openReviews") && live_product(db, &place, &product_id).await?.is_some();
    let write_url = if open { json!(product_review_url(&review_origin(&deps, &place).await, &product_id)?) } else { Value::Null };
    Ok(json!({
        "on": true,
        "summary": summary.unwrap_or(empty),
        "reviews": paged.rows.iter().map(public_out).collect::<Vec<_>>(),
        "cursor": paged.cursor,
        "writeUrl": write_url,
    }))
}

async fn summaries(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx)?;
    let ids: Vec<String> = arr(&input, "productIds").iter().filter_map(|v| v.as_str().map(str::to_owned)).collect();
    if ids.len() > 500 {
        return Err(invalid("productIds", "At most 500 products at once.").into());
    }
    let settings = review_settings_of(db, &place, false).await?.settings;
    if !b(&settings, "on") {
        return Ok(json!({ "on": false, "summaries": [] }));
    }
    Ok(json!({ "on": true, "summaries": summaries_of(db, &place, &ids).await? }))
}

async fn settings_get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    Ok(review_settings_of(db_of(&ctx)?, &place_of(&ctx)?, false).await?.settings)
}

async fn settings_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx)?;
    let found = review_settings_of(db, &place, true).await?;
    let current = found.settings;
    let pick = |given: &Value, key: &str, now: &Value| -> Value { if given.get(key).is_none() || given[key].is_null() { now[key].clone() } else { given[key].clone() } };
    let ask_given = input.get("ask").cloned().unwrap_or(Value::Null);
    let ask_now = &current["ask"];
    let channels = match ask_given.get("channels").and_then(Value::as_array) {
        None => ask_now["channels"].clone(),
        Some(list) => json!(unique(list.iter().filter_map(|c| c.as_str().map(str::to_owned)))),
    };
    let message = match ask_given.get("message") {
        None => ask_now["message"].clone(),
        Some(m) => m.clone(),
    };
    let next = json!({
        "on": pick(&input, "on", &current),
        "publish": pick(&input, "publish", &current),
        "openReviews": pick(&input, "openReviews", &current),
        "ask": {
            "on": pick(&ask_given, "on", ask_now),
            "afterDays": pick(&ask_given, "afterDays", ask_now),
            "channels": channels,
            "message": message,
        },
    });
    if let Some(m) = next["ask"]["message"].as_str() {
        let has_link = regex::Regex::new(r"\{\{\s*link\s*\}\}").is_ok_and(|r| r.is_match(m));
        if !has_link && m.encode_utf16().count() > 1_400 {
            return Err(invalid("ask.message", "Leave room for the link, or place {{link}} in the words.").into());
        }
    }
    if same_value(&next, &current) {
        return Ok(kept(&ctx, current));
    }
    let id = match found.id {
        Some(id) => id,
        None => {
            let id = madops_base::ids::new_id();
            db.execute("INSERT INTO payments.settings (sub_account_id, account_id, id) VALUES ($1, $2, $3)", params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str()]).await?;
            id
        }
    };
    let row_place = RowPlace::from(&place);
    let before = snap(db, "payment-settings", &row_place, &id, false).await?;
    db.execute(
        "UPDATE payments.settings SET product_reviews = $3, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), stringify(&next)],
    )
    .await?;
    log_row(&ctx, "payment-settings", &row_place, &id, before.as_ref()).await?;
    Ok(next)
}

async fn link(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx)?;
    let settings = review_settings_of(db, &place, false).await?.settings;
    if !b(&settings, "on") {
        return Err(madops_base::kit::setup_problem(
            ToolError::new(ErrorCode::InvalidInput, "The store takes no reviews: turn product reviews on in Payments settings first.").with_fields(vec![FieldProblem::new("orderId", "Product reviews are off.")]),
        )
        .into());
    }
    let order_id = st(&input, "orderId");
    let order = lock_under(
        &ctx,
        &place,
        "order",
        std::slice::from_ref(&order_id),
        || async {
            sql_one(
                db,
                "SELECT * FROM payments.orders WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL FOR UPDATE",
                params![place.sub_account_id.as_str(), place.account_id.as_str(), order_id.as_str()],
            )
            .await
        },
        &[],
        &[],
    )
    .await?;
    let Some(order) = order else { return Err(not_found().into()) };
    if let Some(contact) = s(&order, "contact_id") {
        if !seen(&ctx, &place, &[Some(contact.clone())]).await?.has(&contact) {
            return Err(not_found().into());
        }
    }
    let made = order_review_link(&deps, &ctx, &place, &order).await?;
    let (url, contact_id) = match (made, s(&order, "contact_id")) {
        (ReviewLink::Not(problem), _) => return Err(invalid("orderId", problem).into()),
        (ReviewLink::Made { .. }, None) => return Err(invalid("orderId", "The order names no Contact to ask.").into()),
        (ReviewLink::Made { url, .. }, Some(contact)) => (url, contact),
    };
    let ids = order_products(&order);
    let names = product_names(db, &place, &ids).await?;
    let reviewed: Vec<String> = sql_rows(
        db,
        "SELECT product_id FROM payments.product_reviews WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND product_id = ANY ($4::uuid[]) AND via = 'order-link' AND deleted_at IS NULL",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), contact_id.as_str(), crate::util::ids(&ids)],
    )
    .await?
    .iter()
    .map(|r| st(r, "product_id"))
    .collect();
    let products: Vec<Value> = ids
        .iter()
        .map(|id| json!({ "productId": id, "name": name_of(&names, id).map_or("A product", |p| p.name.as_str()), "reviewed": reviewed.contains(id) }))
        .collect();
    let unreviewed = products.iter().filter(|p| p["reviewed"] != json!(true) && !name_of(&names, p["productId"].as_str().unwrap_or_default()).is_some_and(|n| n.gone)).count();
    let out = json!({ "url": url, "contactId": contact_id, "products": products, "unreviewed": unreviewed });
    Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
}

fn form_visitor(may_call: Vec<&'static str>) -> VisitorEntry {
    VisitorEntry {
        token: Arc::new(|input: &Value| {
            if let Some(link) = input.get("link").and_then(Value::as_str) {
                return Some(PublicToken { kind: ORDER_REVIEW_TOKEN.to_owned(), value: link.to_owned() });
            }
            input.get("productId").and_then(Value::as_str).map(|p| PublicToken { kind: PRODUCT_TOKEN.to_owned(), value: p.to_owned() })
        }),
        may_call,
        ..crate::common::visitor_on(PRODUCT_TOKEN, "productId")
    }
}

async fn by_secret(db: &Db, place: &Place, product_id: &str, edit: &str, locked: Option<&str>) -> Result<Option<Value>, Error> {
    let sql = "SELECT * FROM payments.product_reviews WHERE sub_account_id = $1 AND account_id = $2 AND product_id = $3 AND edit_secret_sha256 = $4 AND deleted_at IS NULL";
    match locked {
        Some(id) => sql_one(db, &format!("{sql} AND id = $5 FOR UPDATE"), params![place.sub_account_id.as_str(), place.account_id.as_str(), product_id, sha(edit), id]).await,
        None => sql_one(db, sql, params![place.sub_account_id.as_str(), place.account_id.as_str(), product_id, sha(edit)]).await,
    }
}

async fn linked_order(db: &Db, place: &Place, token: &str) -> Result<(Value, String), Error> {
    let found = sql_one(
        db,
        "SELECT order_id, deleted_at FROM payments.order_review_links WHERE sub_account_id = $1 AND account_id = $2 AND token = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), token],
    )
    .await?;
    let Some(found) = found.filter(|f| get(f, "deleted_at").is_null()) else { return Err(not_found().into()) };
    let order = sql_one(
        db,
        "SELECT * FROM payments.orders WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), st(&found, "order_id")],
    )
    .await?;
    let Some(order) = order else { return Err(not_found().into()) };
    let Some(contact) = s(&order, "contact_id") else { return Err(not_found().into()) };
    Ok((order, contact))
}

fn form_review_schema() -> Schema {
    z::object([("rating", z::number().int()), ("title", z::string()), ("body", z::string()), ("author", z::string()), ("photo", z::boolean()), ("status", review_status())])
}

fn form_product_schema() -> Schema {
    z::object([("id", id()), ("name", z::string()), ("description", z::string().nullable()), ("review", form_review_schema().nullable())])
}

fn form_review(r: Option<&Value>) -> Value {
    match r {
        None => Value::Null,
        Some(r) => json!({ "rating": get(r, "rating"), "title": get(r, "title"), "body": get(r, "body"), "author": get(r, "author"), "photo": get(r, "has_photo"), "status": get(r, "status") }),
    }
}

async fn open(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let mut out = review_form(input, &ctx).await?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx)?;
    out["business"] = json!(business_name(db, &place).await?);
    out["businessLogoUrl"] = business_logo(&ctx, db, &place).await?;
    Ok(out)
}

async fn review_form(input: Value, ctx: &Ctx) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let place = place_of(ctx)?;
    let settings = review_settings_of(db, &place, false).await?.settings;
    if !b(&settings, "on") {
        return Err(ToolError::not_found("This store takes no reviews now.").into());
    }
    if let Some(token) = s(&input, "link") {
        let (order, contact_id) = linked_order(db, &place, &token).await?;
        let ids = order_products(&order);
        let mut live = sql_rows(
            db,
            "SELECT id, name, description FROM payments.products WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND trashed_at IS NULL AND deleted_at IS NULL",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), crate::util::ids(&ids)],
        )
        .await?;
        let index = |id: &str| ids.iter().position(|i| i == id).map_or(-1, |p| p as i64);
        live.sort_by_key(|p| index(&st(p, "id")));
        let mine = sql_rows(
            db,
            "SELECT * FROM payments.product_reviews WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND product_id = ANY ($4::uuid[]) AND via = 'order-link' AND deleted_at IS NULL",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), contact_id.as_str(), crate::util::ids(&ids)],
        )
        .await?;
        let status = st(&order_out(db, &place, &order).await?, "status");
        let products: Vec<Value> = live
            .iter()
            .map(|p| json!({ "id": get(p, "id"), "name": get(p, "name"), "description": get(p, "description"), "review": form_review(mine.iter().find(|r| st(r, "product_id") == st(p, "id"))) }))
            .collect();
        return Ok(json!({ "verified": status == "paid" || status == "partly-refunded", "asksWho": false, "open": true, "products": products }));
    }
    let Some(product_id) = s(&input, "productId") else { return Err(not_found().into()) };
    let Some(product) = live_product(db, &place, &product_id).await? else { return Err(not_found().into()) };
    let edit = s(&input, "edit");
    let mine = match &edit {
        None => None,
        Some(edit) => by_secret(db, &place, &st(&product, "id"), edit, None).await?,
    };
    if edit.is_some() && mine.is_none() {
        return Err(invalid("edit", "This link no longer changes a review.").into());
    }
    let mut shown = product.clone();
    shown["review"] = form_review(mine.as_ref());
    Ok(json!({ "verified": false, "asksWho": mine.is_none(), "open": get(&settings, "openReviews"), "products": [shown] }))
}

async fn submit(mut input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx)?;
    let settings = review_settings_of(db, &place, false).await?.settings;
    if !b(&settings, "on") {
        return Err(ToolError::not_found("This store takes no reviews now.").into());
    }
    match ctx.client_address.as_deref().filter(|a| !a.is_empty()) {
        None => ctx.services.count_attempt("payments.product-review-submit-unplaced", UNPLACED).await?,
        Some(address) => ctx.services.count_attempt("payments.product-review-submit", address).await?,
    };
    let photo_given = input.get("photo");
    let wants_photo = photo_given.is_some_and(|p| !p.is_null());
    let photo_cleared = photo_given.is_some_and(Value::is_null);
    let bot = s(&input, "website").is_some_and(|w| !madops_base::shared::js::trim(&w).is_empty());
    let product_id = st(&input, "productId");
    let name = s(&input, "name");
    let mut order: Option<Value> = None;
    let mut linked_contact: Option<String> = None;
    let mut secret_row: Option<String> = None;
    let mut typed: Option<(String, String)> = None;
    if let Some(token) = s(&input, "link") {
        let (linked, contact) = linked_order(db, &place, &token).await?;
        if !order_products(&linked).contains(&product_id) {
            return Err(invalid("productId", "This order did not buy that product.").into());
        }
        if live_product(db, &place, &product_id).await?.is_none() {
            return Err(invalid("productId", "This product is no longer sold here, so it takes no reviews.").into());
        }
        order = Some(linked);
        linked_contact = Some(contact);
    } else {
        if live_product(db, &place, &product_id).await?.is_none() {
            return Err(not_found().into());
        }
        if let Some(edit) = s(&input, "edit") {
            let Some(found) = by_secret(db, &place, &product_id, &edit, None).await? else { return Err(invalid("edit", "This link no longer changes a review.").into()) };
            secret_row = Some(st(&found, "id"));
        } else {
            if !b(&settings, "openReviews") {
                return Err(invalid("productId", "Only customers review this product, through the link in their order email.").into());
            }
            let Some(email) = s(&input, "email") else { return Err(invalid("email", "Give your email, so the business knows who wrote it.").into()) };
            let Some(given) = name.clone().filter(|n| !n.is_empty()) else { return Err(invalid("name", "Give the name to show with your review.").into()) };
            if bot {
                return Ok(kept(&ctx, json!({ "status": status_after_send(&settings, None, false, wants_photo), "verified": false, "editSecret": new_bearer() })));
            }
            ctx.services.count_attempt("payments.product-review-open", &format!("product:{product_id}")).await?;
            typed = Some((email, given));
        }
    }
    if bot {
        return Ok(kept(&ctx, json!({ "status": "pending", "verified": false, "editSecret": null })));
    }
    let read = if wants_photo {
        let content = input["photo"]["contentBase64"].take();
        let photo = tokio::task::spawn_blocking(move || read_photo(content.as_str().unwrap_or_default()))
            .await
            .map_err(|error| Error::other(error.to_string()))?
            .map_err(|message| invalid("photo.contentBase64", message))?;
        Some(photo)
    } else {
        None
    };
    let from_link = order.is_some();
    let contact_id: String;
    let mut mine: Option<Value> = None;
    let mut first = true;
    if let Some(id) = &secret_row {
        let edit = s(&input, "edit").unwrap_or_default();
        let locked = lock_under(&ctx, &place, "product-review", std::slice::from_ref(id), || by_secret(db, &place, &product_id, &edit, Some(id)), &[Some(product_id.clone())], &[]).await?;
        let Some(locked) = locked else { return Err(invalid("edit", "This link no longer changes a review.").into()) };
        contact_id = st(&locked, "contact_id");
        mine = Some(locked);
    } else {
        if let Some((email, given)) = &typed {
            let split = madops_base::shared::person_name::split_name(given);
            let mut call = Map::new();
            call.insert("email".into(), json!(email));
            if let Some(first_name) = split.first_name {
                call.insert("firstName".into(), json!(first_name));
            }
            if let Some(last_name) = split.last_name {
                call.insert("lastName".into(), json!(last_name));
            }
            call.insert("attribution".into(), json!({ "via": "form" }));
            call.insert("fillBlankName".into(), json!(true));
            let got = call_error(ctx.tools().call(UPSERT, Value::Object(call)).await?)?;
            contact_id = st(get(&got, "contact"), "id");
        } else if let Some(linked) = &linked_contact {
            contact_id = linked.clone();
        } else {
            return Err(not_found().into());
        }
        take_referenced(&ctx, &place, &[Some(contact_id.clone()), Some(product_id.clone())], &[]).await?;
        madops_base::record::lock_key(db, &["payments.product-review", place.sub_account_id.as_str(), product_id.as_str(), contact_id.as_str()]).await?;
        if from_link {
            mine = sql_one(
                db,
                "SELECT * FROM payments.product_reviews WHERE sub_account_id = $1 AND account_id = $2 AND product_id = $3 AND contact_id = $4 AND via = 'order-link' AND deleted_at IS NULL FOR UPDATE",
                params![place.sub_account_id.as_str(), place.account_id.as_str(), product_id.as_str(), contact_id.as_str()],
            )
            .await?;
        } else {
            first = sql_one(
                db,
                "SELECT id FROM payments.product_reviews WHERE sub_account_id = $1 AND account_id = $2 AND product_id = $3 AND contact_id = $4 AND deleted_at IS NULL LIMIT 1",
                params![place.sub_account_id.as_str(), place.account_id.as_str(), product_id.as_str(), contact_id.as_str()],
            )
            .await?
            .is_none();
        }
    }
    let status = match &order {
        None => None,
        Some(o) => Some(st(&order_out(db, &place, o).await?, "status")),
    };
    let verified = from_link && matches!(status.as_deref(), Some("paid" | "partly-refunded"));
    let has_photo = read.is_some() || (!photo_cleared && mine.as_ref().is_some_and(|m| b(m, "has_photo")));
    let author = match (&name, &mine, &order) {
        (Some(given), _, _) if !given.is_empty() => madops_base::shared::templates::collapse_spaces(given),
        (_, Some(m), _) => st(m, "author"),
        (_, None, Some(o)) => billing_author(db, &place, &st(o, "id")).await?,
        _ => String::new(),
    };
    let title = s(&input, "title").unwrap_or_default();
    let body = s(&input, "body").unwrap_or_default();
    let rating = n(&input, "rating");
    let at = iso_ms(ctx.now());
    let order_id = order.as_ref().map(|o| st(o, "id"));
    let id: String;
    let mut edit_secret: Option<String> = None;
    let next: String;
    match &mine {
        None => {
            id = madops_base::ids::new_id();
            let fresh = status_after_send(&settings, None, verified, has_photo);
            if !from_link {
                edit_secret = Some(new_bearer());
            }
            db.execute(
                "INSERT INTO payments.product_reviews (sub_account_id, account_id, id, product_id, contact_id, order_id, verified, via, rating, title, body, author, has_photo, status, edit_secret_sha256, submitted_at, published_at)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16::timestamptz, $17::timestamptz)",
                params![
                    place.sub_account_id.as_str(),
                    place.account_id.as_str(),
                    id.as_str(),
                    product_id.as_str(),
                    contact_id.as_str(),
                    order_id.clone(),
                    verified,
                    if from_link { "order-link" } else { "product-page" },
                    rating,
                    title.as_str(),
                    body.as_str(),
                    author.as_str(),
                    has_photo,
                    fresh,
                    edit_secret.as_deref().map(sha),
                    at.as_str(),
                    if fresh == "published" { Some(at.clone()) } else { None }
                ],
            )
            .await?;
            log_row(&ctx, "product-review", &RowPlace::from(&place), &id, None).await?;
            next = fresh.to_owned();
        }
        Some(m) => {
            id = st(m, "id");
            let same = read.is_none()
                && (!photo_cleared || !b(m, "has_photo"))
                && n(m, "rating") == rating
                && st(m, "title") == title
                && st(m, "body") == body
                && st(m, "author") == author
                && (!from_link || (b(m, "verified") == verified && s(m, "order_id") == order_id));
            if same {
                return Ok(kept(&ctx, json!({ "status": get(m, "status"), "verified": get(m, "verified"), "editSecret": null })));
            }
            let fresh = status_after_send(&settings, s(m, "status").as_deref(), verified, has_photo);
            let sets = "rating = $4, title = $5, body = $6, author = $7, has_photo = $8, status = $9, edited_at = $10::timestamptz, published_at = CASE WHEN $9 = 'published' THEN coalesce(published_at, $10::timestamptz) ELSE published_at END";
            let changed: Vec<Param> = params![rating, title.as_str(), body.as_str(), author.as_str(), has_photo, fresh, at.as_str()].to_vec();
            let after = if from_link {
                let mut values = changed;
                values.extend(params![order_id.clone(), verified].to_vec());
                change_review(&ctx, &place, &id, &format!("{sets}, order_id = $11, verified = $12"), values).await?
            } else {
                change_review(&ctx, &place, &id, sets, changed).await?
            };
            next = st(&after, "status");
        }
    }
    if let Some(read) = &read {
        db.execute(
            "INSERT INTO payments.product_review_photos (sub_account_id, account_id, review_id, content_type, content, size, width, height, created_at)
           VALUES ($1, $2, $3, 'image/jpeg', $4, $5, $6, $7, $8::timestamptz)
           ON CONFLICT (sub_account_id, account_id, review_id) DO UPDATE SET content = EXCLUDED.content, size = EXCLUDED.size, width = EXCLUDED.width, height = EXCLUDED.height, created_at = EXCLUDED.created_at, version = payments.product_review_photos.version + 1",
            &[
                Param::from(place.sub_account_id.as_str()),
                Param::from(place.account_id.as_str()),
                Param::from(id.as_str()),
                Param::bytea(&read.content),
                Param::from(read.content.len() as i64),
                Param::from(i64::from(read.width)),
                Param::from(i64::from(read.height)),
                Param::from(at.as_str()),
            ],
        )
        .await?;
    } else if photo_cleared && mine.as_ref().is_some_and(|m| b(m, "has_photo")) {
        db.execute(
            "UPDATE payments.product_review_photos SET content = NULL, size = 0, width = 0, height = 0, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND review_id = $3",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str()],
        )
        .await?;
    }
    if mine.is_none() && first {
        crate::common::record_event(
            &ctx,
            REVIEW_SUBMITTED,
            None,
            "product-review",
            &id,
            json!({ "reviewId": id, "productId": product_id, "contactId": contact_id, "orderId": order_id, "rating": rating, "verified": verified }),
        );
    }
    Ok(json!({ "status": next, "verified": verified, "editSecret": edit_secret }))
}

async fn answer(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let left = |reason: &str| kept(&ctx, json!({ "status": "left", "reason": reason }));
    let record_id = s(&input, "recordId");
    let Some(record_id) = record_id.filter(|_| st(&input, "recordKind") == "product-review") else { return Ok(left("The event names no review.")) };
    let db = db_of(&ctx)?;
    let place = place_of(&ctx)?;
    let Some(first) = review_row(db, &place, &record_id, false).await?.filter(|r| st(r, "status") != "hidden") else { return Ok(left("The review is gone or hidden.")) };
    if !get(&first, "reply_body").is_null() || !get(&first, "reply_draft").is_null() {
        return Ok(left("The review is answered, or someone is drafting an answer."));
    }
    let product_id = st(&first, "product_id");
    let names = product_names(db, &place, std::slice::from_ref(&product_id)).await?;
    let mut call = draft_input(&first, name_of(&names, &product_id));
    call.insert("asAgents".into(), json!(true));
    let drafted = match ctx.tools().call(DRAFT_REPLY, Value::Object(call)).await?.into_result() {
        Ok(data) => data,
        Err(error) if error.code == ErrorCode::Internal => return Err(error.into()),
        Err(error) => return Ok(left(&error.message)),
    };
    let draft = drafted.get("draft").and_then(Value::as_str).filter(|d| !madops_base::shared::js::trim(d).is_empty());
    let Some(draft) = draft else {
        let reason = drafted.get("reason").and_then(Value::as_str).unwrap_or("Reviews AI left it to a person.");
        return Ok(left(reason));
    };
    let first_id = st(&first, "id");
    let row = lock_under(&ctx, &place, "product-review", std::slice::from_ref(&first_id), || review_row(db, &place, &first_id, true), &[], &[]).await?;
    let Some(row) = row.filter(|r| st(r, "status") != "hidden" && get(r, "reply_body").is_null() && get(r, "reply_draft").is_null()) else { return Ok(left("The review changed meanwhile.")) };
    change_review(&ctx, &place, &st(&row, "id"), "reply_draft = $4", params![first_chars(madops_base::shared::js::trim(draft), 4_000)].to_vec()).await?;
    Ok(json!({ "status": "drafted", "reason": null }))
}

async fn order_row(db: &Db, place: &Place, id: &str) -> Result<Option<Value>, Error> {
    sql_one(db, "SELECT * FROM payments.orders WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL", params![place.sub_account_id.as_str(), place.account_id.as_str(), id]).await
}

async fn due(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx)?;
    let Some(order) = order_row(db, &place, &st(&input, "orderId")).await? else { return Ok(json!({ "due": false, "reason": "the order is gone" })) };
    Ok(match order_undone(db, &place, &order).await? {
        None => json!({ "due": true, "reason": null }),
        Some(undone) => {
            let trimmed = undone.strip_suffix('.').unwrap_or(undone);
            let mut chars = trimmed.chars();
            let lowered = match chars.next() {
                Some(c) => c.to_lowercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            };
            json!({ "due": false, "reason": lowered })
        }
    })
}

async fn plan_ask(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let none = || kept(&ctx, json!({ "planned": false, "at": null }));
    let Some(record_id) = s(&input, "recordId").filter(|_| st(&input, "recordKind") == "order") else { return Ok(none()) };
    let db = db_of(&ctx)?;
    let place = place_of(&ctx)?;
    let settings = review_settings_of(db, &place, false).await?.settings;
    if !b(&settings, "on") || !b(&settings["ask"], "on") {
        return Ok(none());
    }
    let Some(order) = order_row(db, &place, &record_id).await? else { return Ok(none()) };
    if get(&order, "contact_id").is_null() || b(&order, "imported") || order_products(&order).is_empty() {
        return Ok(none());
    }
    let at = ctx.now() + n(&settings["ask"], "afterDays") * DAY_MS;
    let order_id = st(&order, "id");
    let mut data = Map::new();
    data.insert("orderId".into(), json!(order_id));
    schedule_event(
        db,
        &ScheduledEventInput {
            record_kind: Some("order".into()),
            record_id: Some(order_id.clone()),
            data: Some(data),
            now: Some(ctx.now()),
            tool: Some(ASK_TOOL.into()),
            ..ScheduledEventInput::new(ask_key(&order_id), ASK_EVENT, at)
        },
    )
    .await?;
    Ok(kept(&ctx, json!({ "planned": true, "at": iso_ms(at) })))
}

async fn ask(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let skipped = |reason: &str| kept(&ctx, json!({ "status": "skipped", "reason": reason }));
    let db = db_of(&ctx)?;
    let place = place_of(&ctx)?;
    let order_id = get(&input, "data").get("orderId").and_then(Value::as_str).filter(|v| id().parse(&json!(v)).is_ok()).map(str::to_owned);
    if !take_due(db, &st(&input, "eventId")).await? {
        return Ok(skipped("Not due."));
    }
    let Some(order_id) = order_id else { return Ok(skipped("No order named.")) };
    let settings = review_settings_of(db, &place, false).await?.settings;
    if !b(&settings, "on") || !b(&settings["ask"], "on") {
        return Ok(skipped("The product review settings no longer ask after an order."));
    }
    let Some(order) = order_row(db, &place, &order_id).await?.filter(|o| !get(o, "contact_id").is_null()) else { return Ok(skipped("The order is gone or names no Contact.")) };
    if let Some(undone) = order_undone(db, &place, &order).await? {
        return Ok(skipped(undone));
    }
    let mut call = Map::new();
    call.insert("contactId".into(), get(&order, "contact_id").clone());
    call.insert("orderId".into(), get(&order, "id").clone());
    call.insert("channels".into(), settings["ask"]["channels"].clone());
    if !settings["ask"]["message"].is_null() {
        call.insert("message".into(), settings["ask"]["message"].clone());
    }
    let sent = match ctx.tools().call(REQUEST_SEND, Value::Object(call)).await?.into_result() {
        Ok(data) => data,
        Err(error) if error.code == ErrorCode::Internal => return Err(error.into()),
        Err(error) => return Ok(skipped(&error.message)),
    };
    let answer = if st(&sent, "status") == "sent" { json!({ "status": "sent", "reason": null }) } else { json!({ "status": get(&sent, "status"), "reason": get(&sent, "statusDetail") }) };
    Ok(if ctx.activity.recorded() { answer } else { kept(&ctx, answer) })
}

pub fn tools() -> Vec<Tool> {
    let ai_estimate = CostEstimate { amount_micros: 30_000, currency: "USD".into(), description: "One AI draft through Reviews AI, at most a few cents".into() };
    let view = |name: &'static str, title: &'static str, description: &'static str, input: Schema, output: Schema, examples: Vec<Value>, h: madops_base::tool::Handler| {
        pay_tool(RoleAction::View, Tool { name, title, description, input, output, tables: vec![], action_class: ActionClass::Read, copy: copy(), examples, handler: h, ..Tool::default() })
    };
    let settings_input = z::object([
        ("on", z::boolean().optional()),
        ("publish", z::enumeration(&["manual", "verified", "all"]).optional()),
        ("openReviews", z::boolean().optional()),
        (
            "ask",
            z::object([
                ("on", z::boolean().optional()),
                ("afterDays", z::number().int().min(0).max(ASK_DAYS_MAX).optional()),
                ("channels", z::array(request_channel()).min(1).max(3).optional()),
                ("message", z::string().trim().min(1).max(1_600).nullable().optional()),
            ])
            .optional(),
        ),
    ]);
    vec![
        view(
            "payments.product-reviews.list",
            "List product reviews",
            "The reviews customers left on the store's products, newest first: by status (pending, waiting for staff; published, on the store; hidden), product, rating (minRating, maxRating), verified purchase, date (from, to), or words in the title, words, author or product's name; sort by submittedAt, rating or status. Each says its product, its Contact (where your Role sees them), whether it is a verified purchase (left through its order's link, the order having bought it), its picture, and its answer and the draft of one. counts holds how many there are in each status for the same filters but the status. Reviews of Contacts your Role may not see are left out.",
            list_input().extend([
                ("status", review_status().optional()),
                ("productId", id().optional()),
                ("minRating", z::coerce_number().int().min(1).max(5).optional()),
                ("maxRating", z::coerce_number().int().min(1).max(5).optional()),
                ("verified", z::query_boolean().optional()),
            ]),
            z::object([
                ("reviews", z::array(product_review())),
                ("cursor", z::string().nullable()),
                ("counts", z::object([("pending", z::number().int()), ("published", z::number().int()), ("hidden", z::number().int())])),
            ]),
            vec![json!({}), json!({ "status": "pending" }), json!({ "maxRating": 2, "verified": true })],
            handler(list),
        ),
        view(
            "payments.product-reviews.get",
            "Read a product review",
            "One product review: its product, Contact, rating, title, words, author, whether it is a verified purchase, its picture, where it stands and its answer.",
            z::object([("id", id())]),
            product_review(),
            vec![json!({ "id": EXAMPLE_ID })],
            handler(get_review),
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: "payments.product-reviews.moderate",
                title: "Publish or hide product reviews",
                description: "Publishes product reviews on the store (published), hides them from it (hidden: never shown on any page, whatever their author changes later) or sends them back to wait (pending). At most 100 at once. A review already where it is asked to be is left as it is.",
                input: z::object([("ids", z::array(id()).min(1).max(100)), ("status", review_status())]),
                output: z::object([("reviews", z::array(product_review()))]),
                tables: vec!["payments.product_reviews"],
                action_class: ActionClass::Reversible,
                copy: copy(),
                examples: vec![json!({ "ids": [EXAMPLE_ID], "status": "published" })],
                handler: handler(moderate),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: "payments.product-reviews.reply",
                title: "Answer a product review",
                description: "Answers a product review in the business's name (body), shown under it on the store while it is published, or takes the answer away (null). Posting an answer clears its draft. Saving the answer it has changes nothing.",
                input: z::object([("id", id()), ("body", z::string().trim().min(1).message("An answer needs words.").max(4_000).nullable())]),
                output: product_review(),
                tables: vec!["payments.product_reviews"],
                action_class: ActionClass::Reversible,
                copy: copy(),
                examples: vec![json!({ "id": EXAMPLE_ID, "body": "Thank you, Ada! We are glad the kettle suits your kitchen." }), json!({ "id": EXAMPLE_ID, "body": null })],
                handler: handler(reply),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: "payments.product-reviews.reply.suggest",
                title: "Have Reviews AI draft an answer to a product review",
                description: "Has Reviews AI write an answer to a product review in the business's name, in the tone and instructions of the first of Reputation's Reviews AI agents that names its rating and the review site store (else Reviews AI's own instructions), and saves it as the review's draft for a person to read, change and post with payments.product-reviews.reply. Nothing is shown on the store. instructions steer it. Charged to the Wallet as AI.",
                input: z::object([("id", id()), ("instructions", z::string().trim().max(500).optional())]),
                output: product_review(),
                tables: vec!["payments.product_reviews"],
                action_class: ActionClass::Irreversible,
                undo: UndoRule::none("The AI charge stays; change or post the draft with payments.product-reviews.reply."),
                spends: Some(Spends { estimate: madops_base::kit::at_account_price(vec![(madops_base::pricing::NEON_ITEM, 1.0)], ai_estimate), reserve: None, when_refused: None, named: None }),
                includes: vec![DRAFT_REPLY],
                copy: copy(),
                examples: vec![json!({ "id": EXAMPLE_ID }), json!({ "id": EXAMPLE_ID, "instructions": "Mention the matching mugs." })],
                handler: handler(suggest),
                ..Tool::default()
            },
        ),
        view(
            "payments.product-reviews.photo",
            "Read a product review's picture",
            "A product review's picture as a JPEG (in base64), as our own code made it from what its author sent. publishedOnly answers it only while the review is published (what a store's page asks); staff read any review's whose Contact their Role sees.",
            z::object([("id", id()), ("productId", id().optional().describe("The product it must be a review of.")), ("publishedOnly", z::query_boolean().optional())]),
            z::object([("contentType", z::literal(json!("image/jpeg"))), ("contentBase64", z::string()), ("width", z::number().int()), ("height", z::number().int())]),
            vec![json!({ "id": EXAMPLE_ID })],
            handler(photo),
        ),
        view(
            "payments.product-reviews.published",
            "A product's published reviews",
            "What a store's product page shows of a product's reviews: its published figures (count, average to two places, how many of each star) and its published reviews, newest first unless order says (oldest, highest, lowest), each with the name its author goes by, whether it is a verified purchase, whether it has a picture and the business's answer; never a Contact, an order or an email. writeUrl is the product's review form while the settings let anyone review. Nothing while the store takes no reviews (on false).",
            z::object([
                ("productId", id()),
                ("order", z::enumeration(&["newest", "oldest", "highest", "lowest"]).optional()),
                ("cursor", z::string().optional()),
                ("limit", z::coerce_number().int().min(1).max(50).optional()),
            ]),
            z::object([("on", z::boolean()), ("summary", review_summary()), ("reviews", z::array(public_review())), ("cursor", z::string().nullable()), ("writeUrl", z::string().nullable())]),
            vec![json!({ "productId": EXAMPLE_ID }), json!({ "productId": EXAMPLE_ID, "order": "lowest" })],
            handler(published),
        ),
        view(
            "payments.product-reviews.summaries",
            "Products' review figures",
            "Each product's published review figures, as a store's product list shows them: how many, their average to two places (null with none) and how many of each star. Nothing while the store takes no reviews (on false). At most 500 products.",
            z::object([("productIds", list_param(id()))]),
            z::object([("on", z::boolean()), ("summaries", z::array(review_summary()))]),
            vec![json!({ "productIds": [EXAMPLE_ID] })],
            handler(summaries),
        ),
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.product-reviews.settings.get",
                title: "Read the product review settings",
                description: "Whether the store takes reviews (on: shown on its product pages and list, linked from each order's email), how a new or changed review is published (manual: staff publish each; verified: verified purchases at once; all: at once; one with a picture always waits for a person), whether anyone may review from a product's page (openReviews) besides buyers through their order's link, and the review request after an order is fulfilled (ask: on, afterDays, channels, message).",
                input: z::object(Vec::<(&str, Schema)>::new()),
                output: product_review_settings(),
                tables: vec![],
                action_class: ActionClass::Read,
                copy: catalogue_copy(),
                examples: vec![json!({})],
                handler: handler(settings_get),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::ManageSettings,
            Tool {
                name: "payments.product-reviews.settings.update",
                title: "Change the product review settings",
                description: "Changes the product review settings; what is left out stays. on: the store takes reviews. publish: manual, verified or all. openReviews: anyone may review from a product's page with their name and email (never as a verified purchase). ask: a review request after each order is fulfilled (on), afterDays after (0 to 60), on the channels named (email, sms, whatsapp), with its own words (message, {{link}} the order's review link; null for the usual words), through Reputation's review requests and their rules (consent, the days before a Contact is asked again). Saving what is set changes nothing.",
                input: settings_input,
                output: product_review_settings(),
                tables: vec!["payments.settings"],
                action_class: ActionClass::Reversible,
                sensitive: Some(Sensitivity { applies_to: Some(Arc::new(|input: &Value| input.get("ask").and_then(|a| a.get("on")) == Some(&json!(true)))), ..Sensitivity::always(SensitiveKind::BulkSend) }),
                copy: catalogue_copy(),
                examples: vec![json!({ "on": true }), json!({ "on": true, "publish": "verified", "openReviews": true }), json!({ "ask": { "on": true, "afterDays": 7, "channels": ["email"] } })],
                handler: handler(settings_update),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: "payments.product-reviews.link",
                title: "An order's review link",
                description: "The link to an order's review form for its Contact (made the first time it is asked for, then the same one): opened, it lists what the order bought from the catalogue, and a review left there is the Contact's, a verified purchase while the order stands paid. Answers the link, the Contact, each product with whether the Contact reviewed it through an order's link (a review sent from a product's page proves nothing of who wrote it), and how many are left to review. Refused while the store takes no reviews, or for an order with no Contact or nothing from the catalogue. Reputation's review-requests.send asks it for a request about an order.",
                input: z::object([("orderId", id())]),
                output: z::object([
                    ("url", z::string()),
                    ("contactId", id()),
                    ("products", z::array(z::object([("productId", id()), ("name", z::string()), ("reviewed", z::boolean())]))),
                    ("unreviewed", z::number().int()),
                ]),
                tables: vec!["payments.order_review_links"],
                action_class: ActionClass::Irreversible,
                undo: UndoRule::none("A link given out keeps opening the form until its Contact is erased."),
                copy: copy(),
                examples: vec![json!({ "orderId": EXAMPLE_ID })],
                handler: handler(link),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.product-reviews.open",
                title: "Open the product review form",
                description: "What a product review form shows a visitor: with an order's review link (link), what the order bought from the catalogue and the review its Contact left on each through an order's link, to leave or change (verified while the order stands paid); with a product's id alone (its store page's form), that product, whether anyone may review it (open: the settings' openReviews) and, with the secret its form answered (edit), the review it changes; whether the visitor must give their name and email (asksWho), and the business it is for (its name, and its own logo when it has one). Refused while the store takes no reviews.",
                input: z::object([("link", link_token().optional()), ("productId", id().optional()), ("edit", link_token().optional())]),
                output: z::object([
                    ("verified", z::boolean()),
                    ("asksWho", z::boolean()),
                    ("open", z::boolean()),
                    ("products", z::array(form_product_schema())),
                    ("business", z::string()),
                    ("businessLogoUrl", business_logo_schema()),
                ]),
                tables: vec![],
                action_class: ActionClass::Read,
                includes: crate::checkout_theme::BUSINESS_LOOK_CALLS.to_vec(),
                principals: vec![PrincipalKind::Visitor],
                visitor: Some(form_visitor(BUSINESS_LOOK_CALLS.to_vec())),
                copy: copy(),
                examples: vec![json!({ "productId": EXAMPLE_ID }), json!({ "link": "r".repeat(32) })],
                handler: handler(open),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Create,
            Tool {
                name: "payments.product-reviews.submit",
                title: "Leave or change a product review",
                description: "A visitor's review of a product: a rating from 1 to 5, a title, words and a picture (a JPEG, PNG or WebP of at most 8 MB and 40 million pixels, its first frame read again by our own code as a JPEG with nothing else the file held). With an order's review link (link) it is that order's Contact's, a verified purchase while the order bought it and stands paid, and changes their review of it through an order's link when there is one (one per Contact per product). With a product's id alone, where the settings let anyone review, the visitor gives their name and email, which finds or adds their Contact (a Contact it matches only gains a first or last name it lacks): each such send is a new review of its own, never a verified purchase and never a change to anything that Contact had, answered the same whoever the email is, with a secret (editSecret) that changes it later (edit). It waits for staff or is published at once as the settings say (one with a picture always waits); one staff hid stays hidden. Too many from one address (or, with none, from every call naming none) pause; past a high number of new ones on one product, each next one waits a little longer, a few minutes at most.",
                input: z::object([
                    ("link", link_token().optional()),
                    ("productId", id()),
                    ("edit", link_token().optional()),
                    ("rating", rating()),
                    ("title", z::string().trim().max(120).optional()),
                    ("body", z::string().trim().max(5_000).optional()),
                    ("name", z::string().trim().max(100).optional().describe("The name shown with the review; left out on an order's link, the name the order was paid under, as a first name and last initial.")),
                    ("email", z::email().max(320).optional()),
                    ("photo", photo_schema().nullable().optional().describe("A picture; null takes the one it has away.")),
                    ("website", z::string().max(500).optional()),
                ]),
                output: z::object([("status", review_status()), ("verified", z::boolean()), ("editSecret", z::string().nullable())]),
                tables: vec!["payments.product_reviews", "payments.product_review_photos"],
                action_class: ActionClass::Irreversible,
                undo: UndoRule::none("A review is its author's own; staff hide it."),
                principals: vec![PrincipalKind::Visitor],
                visitor: Some(form_visitor(vec![UPSERT])),
                attempt_limits: vec![submit_limit(), unplaced_limit(), open_limit()],
                shown_once: vec!["editSecret"],
                copy: copy(),
                examples: vec![
                    json!({ "link": "r".repeat(32), "productId": EXAMPLE_ID, "rating": 5, "title": "Keeps tea hot", "body": "Pours cleanly and looks lovely on the counter." }),
                    json!({ "productId": EXAMPLE_ID, "rating": 4, "body": "Good value.", "name": "Ada Lovelace", "email": "ada@example.com" }),
                ],
                handler: handler(submit),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: "payments.product-reviews.answer",
                title: "Draft an answer to a new product review with Reviews AI",
                description: "The platform's own job: once a product review is first sent, Reviews AI drafts an answer as Reputation's settings say (the first of its agents naming the review's rating and the review site store, in that agent's tone, instructions and mode; else Reviews AI's own), charged to the Wallet as AI, and keeps it as the review's draft for a person to post: never posted by itself. A review hidden, answered or given a draft meanwhile, Reviews AI off, or an agent that leaves it to a person, is left alone.",
                input: madops_base::kit::event_job_input(),
                output: z::object([("status", z::enumeration(&["drafted", "left"])), ("reason", z::string().nullable())]),
                tables: vec!["payments.product_reviews"],
                action_class: ActionClass::Irreversible,
                undo: UndoRule::none("The AI charge stays; a person changes, posts or clears the draft."),
                principals: vec![PrincipalKind::System],
                on_events: vec![REVIEW_SUBMITTED],
                when_paused: Some(WhenPaused::Hold),
                platform_calls: vec![DRAFT_REPLY],
                copy: copy(),
                examples: vec![json!({ "eventId": EXAMPLE_ID, "type": REVIEW_SUBMITTED, "recordKind": "product-review", "recordId": EXAMPLE_ID })],
                handler: handler(answer),
                ..Tool::default()
            },
        ),
        Tool {
            exposure: Exposure::Unlisted { reason: STILL_DUE_UNLISTED },
            ..view(
                "payments.product-reviews.due",
                "Say whether a review request about an order still goes",
                "Whether a review request about an order, waiting to go, still goes as it leaves: not once the order is gone, refunded in full, called off (none of its payments went through) or has a payment disputed and not won.",
                z::object([("orderId", id())]),
                z::object([("due", z::boolean()), ("reason", z::string().nullable())]),
                vec![json!({ "orderId": EXAMPLE_ID })],
                handler(due),
            )
        },
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: "payments.product-reviews.plan-ask",
                title: "Plan the review request after an order is fulfilled",
                description: "The platform's own job: once an order is fulfilled, while the product review settings ask after fulfilment, plans its review request for the days they name after (payments.product-reviews.ask), once per order.",
                input: madops_base::kit::event_job_input(),
                output: z::object([("planned", z::boolean()), ("at", z::string().nullable())]),
                tables: vec!["engine.scheduled_event"],
                action_class: ActionClass::Irreversible,
                undo: UndoRule::none("A planned request is checked again when it is due, and goes only while the settings still ask."),
                principals: vec![PrincipalKind::System],
                on_events: vec!["payments.order.fulfilled"],
                when_paused: Some(WhenPaused::Drop),
                copy: copy(),
                examples: vec![json!({ "eventId": EXAMPLE_ID, "type": "payments.order.fulfilled", "recordKind": "order", "recordId": EXAMPLE_ID })],
                handler: handler(plan_ask),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: ASK_TOOL,
                title: "Ask for a review of what an order bought",
                description: "For the engine's timers only: the review request planned after an order was fulfilled goes to its Contact through Reputation's review-requests.send, with the order's review link, on the channels and in the words the product review settings name, under its rules: consent as for any marketing message, a Contact asked in the last days Reputation's settings name skipped, one who reviewed everything the order bought skipped. Nothing goes once the settings no longer ask, or the order is gone, refunded in full, called off or disputed.",
                input: due_event(),
                output: z::object([("status", z::enumeration(&["sent", "blocked", "skipped"])), ("reason", z::string().nullable())]),
                tables: vec!["review_requests", "messages", "message_dispatches", "payments.order_review_links"],
                action_class: ActionClass::Irreversible,
                undo: UndoRule::none("A message that went cannot be taken back."),
                principals: vec![PrincipalKind::System],
                platform_calls: vec![REQUEST_SEND],
                copy: copy(),
                examples: vec![json!({ "eventId": EXAMPLE_ID, "type": ASK_EVENT, "recordKind": "order", "recordId": EXAMPLE_ID, "data": { "orderId": EXAMPLE_ID }, "activityId": null, "occurredAt": "2027-02-04T00:00:00.000Z" })],
                handler: handler(ask),
                ..Tool::default()
            },
        ),
    ]
}
