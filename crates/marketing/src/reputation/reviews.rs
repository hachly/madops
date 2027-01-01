// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::LazyLock;

use madops_base::context::{BusinessEventInput, CallResult, Ctx, OutsideAgain, kept};
use madops_base::db::Param;
use madops_base::error::{Error, ErrorCode, ToolError, WaitsFor};
use madops_base::kit::at_account_price;
use madops_base::record::cursor::{list_key, read_cursor, write_cursor};
use madops_base::record::schemas::ID;
use madops_base::record::state::{VisibleOptions, visible_record};
use madops_base::record::{CellReader, EXAMPLE_ID, Place, db_of, invalid, place_of, place_zone, reads_contacts, record_tool};
use madops_base::shared::wall_clock::{date_of, instant_at};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Spends, TakesAway, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::agents::{hold_automated_replies, is_outside_agent};
use crate::marketing::common::instant;
use crate::objects::{Row, change_row, field, id_of, insert_row, js_slice, js_trim, log_change, number, obj, principal_of, rows_of, text, utf16_len};
use crate::outside::{again, never_again, outside};
use crate::providers::Net;
use crate::reputation::common::{DRAFT, MANUAL, REPLY_WORDS, REVIEW, Sites, review, ai_draft_estimate, link_by_hand, live_review, not_spam_sql, received, review_out, sentiment, sentiment_sql, sites_of, source_of_review, source_revoked, token_of, who_may_have_left};
use crate::reputation::requests::day_of;
use crate::reputation::settings::notify_new_reviews;
use madops_base::record::place_params;

const IMPORT_COLUMNS: [&str; 5] = ["rating", "text", "name", "date", "platform"];
const IMPORT_MAX_ROWS: usize = 5_000;
pub const AI_REPLY_BY: &str = "reviews-ai";
const PHOTO_UPLOAD: &str = "media.files.upload";
static NOT_NAME: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"[^\p{L}\p{N} ._-]+").expect("a fixed pattern"));

async fn shown(ctx: &Ctx, place: &Place, sites: &Sites, list: &[Row]) -> Result<Vec<Value>, Error> {
    let mut ids: Vec<String> = Vec::new();
    for r in list {
        if let Some(id) = field(r, "contact_id").as_str()
            && !ids.iter().any(|i| i == id)
        {
            ids.push(id.to_owned());
        }
    }
    let hidden = madops_base::record::asked::unseen_ids(ctx, place, &ids).await?;
    Ok(list
        .iter()
        .map(|r| {
            let mut out = review_out(sites, r);
            if out["contactId"].as_str().is_some_and(|c| hidden.contains(c)) {
                out["contactId"] = Value::Null;
            }
            out
        })
        .collect())
}

async fn shown_one(ctx: &Ctx, place: &Place, sites: &Sites, row: &Row) -> Result<Value, Error> {
    Ok(shown(ctx, place, sites, std::slice::from_ref(row)).await?.into_iter().next().unwrap_or_else(|| review_out(sites, row)))
}

fn by_hand(row: &Row) -> Result<(), Error> {
    if field(row, "site").as_str() != Some(MANUAL) {
        return Err(invalid("id", "This review came from its site: only the person who left it can change it there. Reviews added by hand can be edited and deleted here.").into());
    }
    Ok(())
}

fn refused_by_site(ctx: &Ctx, place: &Place, sites: &Sites, source: &Row, answer: &Value) -> Error {
    let reason = text(&answer["reason"]);
    if answer.get("revoked") == Some(&json!(true)) {
        source_revoked(ctx, place, sites, source, &reason);
        let mut error = ToolError::invalid(format!("{} took back our access: {reason} An Admin must connect it again.", z::value_string(field(source, "name")))).with_field("id", reason.clone());
        error.waits_for = Some(WaitsFor { kind: "review-source".into(), id: id_of(source) });
        return error.into();
    }
    if answer.get("gone") == Some(&json!(true)) {
        return invalid("id", "This review no longer exists at its site: its author or the site removed it.").into();
    }
    invalid("id", format!("The site refused: {reason}")).into()
}

fn ai_spends() -> Spends {
    Spends { estimate: at_account_price(vec![(madops_base::pricing::NEON_ITEM, 1.0)], ai_draft_estimate()), reserve: None, when_refused: None, named: None }
}

async fn reviews_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let sites = sites_of(&ctx).await?;
    let limit = input.get("limit").and_then(Value::as_f64).unwrap_or(50.0) as i64;
    let mut keyed = input.as_object().cloned().unwrap_or_default();
    keyed.remove("cursor");
    keyed.remove("limit");
    let key = list_key(&json!(["reviews", keyed]));
    let offset = match input.get("cursor").and_then(Value::as_str) {
        None => 0,
        Some(cursor) => read_cursor(cursor, &key)?,
    };
    let sources = rows_of(&db.query("SELECT * FROM review_sources WHERE sub_account_id = $1 AND account_id = $2", &place_params(&place)).await?);
    let closed: Vec<&Row> = if is_outside_agent(&ctx) {
        sources
            .iter()
            .filter(|s| sites.get(&z::value_string(field(s, "site"))).is_some_and(|n| n.bool_fact("closedToOutsideAgents")) && field(s, "own_credentials").as_bool() != Some(true))
            .collect()
    } else {
        Vec::new()
    };
    let site = input.get("site").and_then(Value::as_str);
    let source_id = input.get("sourceId").and_then(Value::as_str);
    if let Some(site) = site
        && site != MANUAL
        && !sources.iter().any(|s| field(s, "site").as_str() == Some(site) && field(s, "status").as_str() != Some("disconnected"))
    {
        return Err(invalid("site", format!("{} is not a connected review site here.", sites.get(site).map_or_else(|| site.to_owned(), Net::label))).into());
    }
    if let Some(source_id) = source_id
        && !sources.iter().any(|s| id_of(s) == source_id)
    {
        return Err(invalid("sourceId", "Not a review site of this Sub-account.").into());
    }
    if let Some(asked) = closed.iter().find(|s| Some(id_of(s).as_str()) == source_id || (site.is_some() && field(s, "site").as_str() == site)) {
        let site_name = z::value_string(field(asked, "site"));
        let label = sites.get(&site_name).map_or(site_name, Net::label);
        return Err(ToolError::new(
            ErrorCode::ClosedToSurface,
            format!("{label} closes its reviews to outside agents under its terms. A person can read them here, or the business can connect its own developer credentials for {label}."),
        )
        .into());
    }
    let from = input.get("from").and_then(Value::as_str);
    let to = input.get("to").and_then(Value::as_str);
    if let (Some(from), Some(to)) = (from, to)
        && madops_base::js::date_parse(to) < madops_base::js::date_parse(from)
    {
        return Err(invalid("to", "The period ends before it starts.").into());
    }
    let mut params = place_params(&place);
    let mut wheres: Vec<String> = vec!["r.sub_account_id = $1".into(), "r.account_id = $2".into(), "r.deleted_at IS NULL".into()];
    let add = |params: &mut Vec<Param>, wheres: &mut Vec<String>, sql: &str, value: Param| {
        params.push(value);
        wheres.push(sql.replacen('?', &format!("${}", params.len()), 1));
    };
    if input.get("includeRemoved").and_then(Value::as_bool) != Some(true) {
        wheres.push("r.removed_at IS NULL".into());
    }
    if let Some(site) = site {
        add(&mut params, &mut wheres, "r.site = ?", Param::from(site));
    }
    if let Some(source_id) = source_id {
        add(&mut params, &mut wheres, "r.source_id = ?", Param::from(source_id));
    }
    if let Some(min) = input.get("minRating") {
        add(&mut params, &mut wheres, "r.rating >= ?", Param::from_value(min));
    }
    if let Some(max) = input.get("maxRating") {
        add(&mut params, &mut wheres, "r.rating <= ?", Param::from_value(max));
    }
    if let Some(replied) = input.get("replied").and_then(Value::as_bool) {
        wheres.push(if replied { "r.reply_body IS NOT NULL".into() } else { "r.reply_body IS NULL".into() });
    }
    if let Some(reported) = input.get("reported").and_then(Value::as_bool) {
        wheres.push(if reported { "r.report_status <> 'none'".into() } else { "r.report_status = 'none'".into() });
    }
    if let Some(contact) = input.get("contactId").and_then(Value::as_str) {
        add(&mut params, &mut wheres, "r.contact_id = ?", Param::from(contact));
    }
    if let Some(from) = from {
        add(&mut params, &mut wheres, "r.left_at >= ?::timestamptz", Param::from(from));
    }
    if let Some(to) = to {
        add(&mut params, &mut wheres, "r.left_at < ?::timestamptz", Param::from(to));
    }
    if let Some(mood) = input.get("sentiment").and_then(Value::as_str) {
        wheres.push(sentiment_sql(mood, "r"));
    }
    if let Some(spam) = input.get("spam").and_then(Value::as_bool) {
        wheres.push(if spam { "r.spam".into() } else { not_spam_sql("r") });
    }
    if let Some(platform) = input.get("platform").and_then(Value::as_str) {
        add(&mut params, &mut wheres, "lower(r.platform) = lower(?)", Param::from(platform));
    }
    if let Some(query) = input.get("query").and_then(Value::as_str).map(js_trim).filter(|q| !q.is_empty()) {
        params.push(Param::from(format!("%{}%", madops_base::record::util::escape_like(&query))));
        wheres.push(format!("(r.body ILIKE ${n} OR r.author ILIKE ${n})", n = params.len()));
    }
    if !closed.is_empty() {
        let ids: Vec<String> = closed.iter().map(|s| id_of(s)).collect();
        add(&mut params, &mut wheres, "(r.source_id IS NULL OR NOT (r.source_id = ANY (?::uuid[])))", Param::array(&ids));
    }
    params.push(Param::from(limit));
    params.push(Param::from(offset));
    let found = rows_of(
        &db.query(
            &format!(
                "SELECT r.*, count(*) OVER () AS total FROM reviews r WHERE {} ORDER BY r.left_at DESC, r.id DESC LIMIT ${} OFFSET ${}",
                wheres.join(" AND "),
                params.len() - 1,
                params.len()
            ),
            &params,
        )
        .await?,
    );
    let count = found.first().map_or(0.0, |r| number(field(r, "total")));
    let mut closed_sites: Vec<String> = Vec::new();
    for s in &closed {
        let site = z::value_string(field(s, "site"));
        if !closed_sites.contains(&site) {
            closed_sites.push(site);
        }
    }
    let next = offset + found.len() as i64;
    Ok(json!({
        "reviews": shown(&ctx, &place, &sites, &found).await?,
        "count": crate::objects::js_number_value(count),
        "cursor": if (next as f64) < count { Some(write_cursor(next, &key)) } else { None },
        "closedSites": closed_sites,
    }))
}

async fn reviews_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let sites = sites_of(&ctx).await?;
    let row = live_review(db, &place, &text(&input["id"]), false).await?;
    source_of_review(&ctx, db, &place, &sites, &row, "its reviews").await?;
    let mut out = shown_one(&ctx, &place, &sites, &row).await?;
    let asked = if field(&row, "contact_id").is_null() { who_may_have_left(&ctx, db, &place, &row).await? } else { Vec::new() };
    let reads = reads_contacts(&ctx, &place).await?;
    out["suggestedContacts"] = asked.iter().map(|a| json!({ "id": a.contact["id"], "name": js_trim(&format!("{} {}", text(&a.contact["firstName"]), text(&a.contact["lastName"]))), "email": if reads { a.contact["email"].clone() } else { Value::Null } })).collect();
    Ok(out)
}

async fn contact_here(ctx: &Ctx, place: &Place, contact_id: &str) -> Result<(), Error> {
    let record = visible_record(ctx, place, contact_id, VisibleOptions { lock: false, trash: false }).await?;
    if record.kind != "contact" {
        return Err(invalid("contactId", "Not a Contact of this Sub-account.").into());
    }
    Ok(())
}

async fn upload_photo(ctx: &Ctx, photo: &Value, author: &str) -> Result<(String, String), Error> {
    let kind = text(&photo["contentType"]);
    let ext = match kind.as_str() {
        "image/png" => "png",
        "image/webp" => "webp",
        _ => "jpg",
    };
    let trimmed = js_trim(author);
    let named = if trimmed.is_empty() { "Reviewer".to_owned() } else { trimmed };
    let cleaned = js_slice(&NOT_NAME.replace_all(&named, ""), 0, Some(80));
    let base = if cleaned.is_empty() { "Reviewer".to_owned() } else { cleaned };
    let file = match ctx.tools().call(PHOTO_UPLOAD, json!({ "name": format!("{base} review picture.{ext}"), "contentType": kind, "contentBase64": photo["contentBase64"] })).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(error) if error.code == ErrorCode::InvalidInput => return Err(invalid("photo", error.message).into()),
        CallResult::Err(error) => return Err(error.into()),
    };
    if let Some(kind) = file.get("kind")
        && kind != "image"
    {
        return Err(invalid("photo", "The picture must be an image.").into());
    }
    Ok((text(&file["id"]), text(&file["publicUrl"])))
}

fn future(ctx: &Ctx, left_at: &str) -> bool {
    madops_base::js::date_parse(left_at).is_some_and(|t| t > ctx.now() + 60_000)
}

async fn reviews_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let sites = sites_of(&ctx).await?;
    if let Some(contact) = input.get("contactId").and_then(Value::as_str) {
        contact_here(&ctx, &place, contact).await?;
    }
    let left_at = input.get("leftAt").and_then(Value::as_str).map_or_else(|| madops_base::json::iso_ms(ctx.now()), str::to_owned);
    if future(&ctx, &left_at) {
        return Err(invalid("leftAt", "A review cannot be dated in the future.").into());
    }
    let photo = match input.get("photo") {
        None => None,
        Some(photo) => Some(upload_photo(&ctx, photo, input.get("author").and_then(Value::as_str).unwrap_or("")).await?),
    };
    let db = db_of(&ctx)?;
    let row = insert_row(
        db,
        &place,
        &REVIEW,
        &obj(vec![
            ("id", json!(madops_base::ids::new_id())),
            ("source_id", Value::Null),
            ("site", json!(MANUAL)),
            ("external_id", Value::Null),
            ("rating", input["rating"].clone()),
            ("body", json!(input.get("body").and_then(Value::as_str).unwrap_or(""))),
            ("author", json!(input.get("author").and_then(Value::as_str).unwrap_or(""))),
            ("left_at", json!(left_at)),
            ("contact_id", input.get("contactId").cloned().unwrap_or(Value::Null)),
            ("platform", input.get("platform").cloned().unwrap_or(Value::Null)),
            ("photo_media_id", json!(photo.as_ref().map(|p| p.0.clone()))),
            ("photo_url", json!(photo.as_ref().map(|p| p.1.clone()))),
        ]),
    )
    .await?;
    log_change(&ctx, &REVIEW, None, &row);
    received(&ctx, &sites, &row, &notify_new_reviews(db, &place).await?);
    shown_one(&ctx, &place, &sites, &row).await
}

async fn reviews_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let sites = sites_of(&ctx).await?;
    let id = text(&input["id"]);
    let first = live_review(db_of(&ctx)?, &place, &id, false).await?;
    let hand_only = ["rating", "body", "author", "leftAt", "platform", "photo"].iter().any(|k| input.get(*k).is_some());
    if hand_only {
        by_hand(&first)?;
    } else {
        source_of_review(&ctx, db_of(&ctx)?, &place, &sites, &first, "its reviews").await?;
    }
    if let Some(left_at) = input.get("leftAt").and_then(Value::as_str)
        && future(&ctx, left_at)
    {
        return Err(invalid("leftAt", "A review cannot be dated in the future.").into());
    }
    let photo = match input.get("photo") {
        Some(photo) if !photo.is_null() => {
            let author = input.get("author").and_then(Value::as_str).map_or_else(|| z::value_string(field(&first, "author")), str::to_owned);
            Some(upload_photo(&ctx, photo, &author).await?)
        }
        _ => None,
    };
    let db = db_of(&ctx)?;
    let before = live_review(db, &place, &id, true).await?;
    let mut values = Row::new();
    for (key, column) in [("rating", "rating"), ("body", "body"), ("author", "author"), ("leftAt", "left_at"), ("platform", "platform")] {
        if let Some(v) = input.get(key) {
            values.insert(column.into(), v.clone());
        }
    }
    if input.get("photo").is_some_and(Value::is_null) {
        values.insert("photo_media_id".into(), Value::Null);
        values.insert("photo_url".into(), Value::Null);
    }
    if let Some((media, url)) = &photo {
        values.insert("photo_media_id".into(), json!(media));
        values.insert("photo_url".into(), json!(url));
    }
    let spam = input.get("spam").and_then(Value::as_bool);
    if let Some(spam) = spam
        && spam != (field(&before, "spam").as_bool() == Some(true))
    {
        values.insert("spam".into(), json!(spam));
        values.insert("spam_reason".into(), Value::Null);
    }
    let (row, changed) = change_row(&ctx, db, &place, &REVIEW, &before, &values, false).await?;
    if changed
        && let Some(spam) = spam
        && values.contains_key("spam")
    {
        ctx.activity.event(BusinessEventInput::new(
            if spam { "reputation.review.marked-spam" } else { "reputation.review.unmarked-spam" },
            obj(vec![("reviewId", json!(id_of(&row))), ("site", json!(z::value_string(field(&row, "site"))))]),
        ));
    }
    let answer = shown_one(&ctx, &place, &sites, &row).await?;
    Ok(if changed { answer } else { kept(&ctx, answer) })
}

async fn reviews_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mut params = place_params(&place);
    params.push(Param::from(text(&input["id"])));
    let row = rows_of(&db.query("SELECT * FROM reviews WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", &params).await?).into_iter().next();
    let Some(row) = row else { return Err(invalid("id", "Not a review of this Sub-account.").into()) };
    by_hand(&row)?;
    if !field(&row, "deleted_at").is_null() {
        return Ok(kept(&ctx, json!({ "id": id_of(&row), "deleted": true })));
    }
    change_row(&ctx, db, &place, &REVIEW, &row, &obj(vec![("deleted_at", json!(madops_base::json::iso_ms(ctx.now())))]), false).await?;
    Ok(json!({ "id": id_of(&row), "deleted": true }))
}

async fn reviews_link_contact(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let sites = sites_of(&ctx).await?;
    let before = live_review(db, &place, &text(&input["id"]), true).await?;
    source_of_review(&ctx, db, &place, &sites, &before, "its reviews").await?;
    if let Some(contact) = input["contactId"].as_str() {
        contact_here(&ctx, &place, contact).await?;
    }
    let (row, changed) = link_by_hand(&ctx, db, &place, &before, input["contactId"].as_str()).await?;
    let answer = shown_one(&ctx, &place, &sites, &row).await?;
    Ok(if changed { answer } else { kept(&ctx, answer) })
}

async fn import_template(_input: Value, _ctx: Ctx) -> Result<Value, Error> {
    let columns: Vec<Value> = IMPORT_COLUMNS.iter().map(|c| json!(c)).collect();
    Ok(json!({
        "filename": "reviews-template.csv",
        "contentType": "text/csv",
        "csv": madops_base::record::csv::to_csv(&[columns, vec![json!(5), json!("Kind staff and no wait at all."), json!("Ana Lopez"), json!("2026-11-02"), json!("Google")]]),
        "columns": IMPORT_COLUMNS,
    }))
}

async fn reviews_import(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let sites = sites_of(&ctx).await?;
    let table = madops_base::record::csv::parse_csv(&madops_base::js::node_base64(&text(&input["csvBase64"])), false);
    let Some(table) = table.filter(|t| !t.is_empty()) else { return Err(invalid("csvBase64", "That file is not a CSV.").into()) };
    let header: Vec<String> = table[0].iter().map(|h| madops_base::shared::js::to_lower(&js_trim(h))).collect();
    let at = |column: &str| header.iter().position(|h| h == column);
    if at("rating").is_none() {
        return Err(invalid("csvBase64", format!("The CSV needs a \"rating\" column; its header names the template's columns ({}).", IMPORT_COLUMNS.join(", "))).into());
    }
    let body: Vec<&Vec<String>> = table[1..].iter().filter(|cells| cells.iter().any(|c| !js_trim(c).is_empty())).collect();
    if body.len() > IMPORT_MAX_ROWS {
        return Err(invalid("csvBase64", format!("One import adds at most {IMPORT_MAX_ROWS} reviews; split the file.")).into());
    }
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = ctx.now();
    let cell = |cells: &Vec<String>, column: &str| at(column).map_or_else(String::new, |i| js_trim(cells.get(i).map_or("", String::as_str)));
    let dates = CellReader::load(db, &place, None).await?;
    let zone = place_zone(db, &place).await?;
    let today = date_of(now, &zone);
    db.query("SELECT pg_advisory_xact_lock(hashtextextended('reviews.import:' || $1, 0))", &[Param::from(&place.sub_account_id)]).await?;
    let mut here: HashMap<String, i64> = HashMap::new();
    let mut rejected: Vec<Value> = Vec::new();
    let mut made: Vec<Row> = Vec::new();
    for (n, cells) in body.iter().enumerate() {
        let row_number = n + 1;
        let rating = number(&json!(cell(cells, "rating")));
        if rating.fract() != 0.0 || !rating.is_finite() || !(1.0..=5.0).contains(&rating) {
            rejected.push(json!({ "row": row_number, "reason": "The rating must be a whole number from 1 to 5." }));
            continue;
        }
        let date_text = cell(cells, "date");
        let left_at = if date_text.is_empty() {
            Some(now)
        } else if date_text.contains(char::is_alphabetic) {
            madops_base::js::date_parse(&date_text)
        } else {
            dates.date(&date_text).ok().map(|day| if *day == *today { now } else { instant_at(&day, "12:00", &zone) })
        };
        let Some(left_at) = left_at else {
            let why = dates.date(&date_text).err().unwrap_or_default();
            rejected.push(json!({ "row": row_number, "reason": format!("The date \"{}\": {why}.", js_slice(&date_text, 0, Some(40))) }));
            continue;
        };
        if left_at > now + 60_000 {
            rejected.push(json!({ "row": row_number, "reason": "A review cannot be dated in the future." }));
            continue;
        }
        let words = cell(cells, "text");
        let author = cell(cells, "name");
        let given = cell(cells, "platform");
        let platform = if !given.is_empty() {
            Some(given)
        } else {
            input.get("platform").and_then(Value::as_str).filter(|p| !p.is_empty()).map(str::to_owned)
        };
        if utf16_len(&words) > 10_000 || utf16_len(&author) > 200 || platform.as_ref().is_some_and(|p| utf16_len(p) > 60) {
            rejected.push(json!({ "row": row_number, "reason": "Too long: text holds at most 10,000 characters, name 200 and platform 60." }));
            continue;
        }
        let left = madops_base::json::iso_ms(left_at);
        let same = json!([rating, words, author, platform, if date_text.is_empty() { None } else { Some(&left) }]).to_string();
        if !here.contains_key(&same) {
            let found = db
                .query(
                    "SELECT count(*) AS n FROM reviews WHERE sub_account_id = $1 AND account_id = $2 AND site = $3 AND deleted_at IS NULL AND rating = $4::int
                        AND coalesce(body, '') = $5 AND coalesce(author, '') = $6 AND platform IS NOT DISTINCT FROM $7 AND ($8 OR left_at = $9::timestamptz)",
                    &[
                        Param::from(&place.sub_account_id),
                        Param::from(&place.account_id),
                        Param::from(MANUAL),
                        Param::from(rating as i64),
                        Param::from(&words),
                        Param::from(&author),
                        Param::from(platform.clone()),
                        Param::from(date_text.is_empty()),
                        Param::from(&left),
                    ],
                )
                .await?;
            here.insert(same.clone(), found.first().and_then(|r| r.i64("n")).unwrap_or(0));
        }
        if let Some(left) = here.get_mut(&same).filter(|n| **n > 0) {
            *left -= 1;
            rejected.push(json!({ "row": row_number, "reason": "This review is here already." }));
            continue;
        }
        let row = insert_row(
            db,
            &place,
            &REVIEW,
            &obj(vec![
                ("id", json!(madops_base::ids::new_id())),
                ("source_id", Value::Null),
                ("site", json!(MANUAL)),
                ("external_id", Value::Null),
                ("rating", crate::objects::js_number_value(rating)),
                ("body", json!(words)),
                ("author", json!(author)),
                ("left_at", json!(left)),
                ("platform", json!(platform)),
            ]),
        )
        .await?;
        log_change(&ctx, &REVIEW, None, &row);
        made.push(row);
    }
    if made.is_empty() {
        return Ok(kept(&ctx, json!({ "imported": 0, "reviews": [], "rejected": rejected })));
    }
    ctx.activity.event(BusinessEventInput::new("reputation.reviews.imported", obj(vec![("count", json!(made.len())), ("rejected", json!(rejected.len()))])));
    let first: Vec<Row> = made.iter().take(50).cloned().collect();
    Ok(json!({ "imported": made.len(), "reviews": shown(&ctx, &place, &sites, &first).await?, "rejected": rejected }))
}

pub struct Posted {
    pub row: Row,
    pub changed: bool,
}

pub async fn post_reply(ctx: &Ctx, sites: &Sites, place: &Place, id: &str, body: Option<&str>, verb: &str, by: Option<&str>) -> Result<Posted, Error> {
    let first = live_review(db_of(ctx)?, place, id, false).await?;
    if !field(&first, "removed_at").is_null() {
        return Err(invalid("id", "This review no longer exists at its site: its author or the site removed it.").into());
    }
    if verb == "delete" && field(&first, "reply_body").is_null() {
        return Err(invalid("id", "This review has no reply yet.").into());
    }
    if let Some(body) = body
        && field(&first, "reply_body").as_str() == Some(body)
    {
        return Ok(Posted { row: first, changed: false });
    }
    if let Some((source, site)) = source_of_review(ctx, db_of(ctx)?, place, sites, &first, "replying to its reviews").await? {
        hold_automated_replies(ctx, &site.label(), site.fact("automatedReplies").as_bool())?;
        let token = token_of(db_of(ctx)?, &source).await?;
        let ref_ = z::value_string(field(&source, "external_ref"));
        let external = z::value_string(field(&first, "external_id"));
        let (net, words) = (site.clone(), body.map(str::to_owned));
        let answer = outside(ctx, again(OutsideAgain::ChecksFirst), move || async move {
            match words {
                None => net.call("deleteReply", vec![json!(token), json!(ref_), json!(external)]).await,
                Some(words) => net.call("reply", vec![json!(token), json!(ref_), json!(external), json!(words)]).await,
            }
            .map_err(Error::from)
        })
        .await?;
        if answer["ok"].as_bool() != Some(true) {
            return Err(refused_by_site(ctx, place, sites, &source, &answer));
        }
    }
    let db = db_of(ctx)?;
    let before = live_review(db, place, id, true).await?;
    let values = match body {
        None => obj(vec![("reply_body", Value::Null), ("reply_at", Value::Null), ("reply_by", Value::Null)]),
        Some(body) => obj(vec![
            ("reply_body", json!(body)),
            ("reply_at", json!(madops_base::json::iso_ms(ctx.now()))),
            ("reply_by", json!(by.map_or_else(|| principal_of(ctx), str::to_owned))),
            ("reply_draft", Value::Null),
            ("reply_refused", Value::Null),
        ]),
    };
    let (row, changed) = change_row(ctx, db, place, &REVIEW, &before, &values, false).await?;
    let done = match verb {
        "post" => "posted",
        "edit" => "edited",
        _ => "deleted",
    };
    ctx.activity.event(BusinessEventInput::new(format!("reputation.review.reply-{done}"), obj(vec![("reviewId", json!(id_of(&row))), ("site", json!(z::value_string(field(&row, "site"))))])));
    Ok(Posted { row, changed })
}

async fn reviews_reply(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let sites = sites_of(&ctx).await?;
    let by = (input.get("aiAnswer").and_then(Value::as_bool) == Some(true) && ctx.tenant.principal.kind == PrincipalKind::System).then_some(AI_REPLY_BY);
    let posted = post_reply(&ctx, &sites, &place, &text(&input["id"]), Some(&text(&input["body"])), "post", by).await?;
    let out = shown_one(&ctx, &place, &sites, &posted.row).await?;
    Ok(if posted.changed { out } else { kept(&ctx, out) })
}

async fn reply_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let sites = sites_of(&ctx).await?;
    let posted = post_reply(&ctx, &sites, &place, &text(&input["id"]), Some(&text(&input["body"])), "edit", None).await?;
    let out = shown_one(&ctx, &place, &sites, &posted.row).await?;
    Ok(if posted.changed { out } else { kept(&ctx, out) })
}

async fn reply_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let sites = sites_of(&ctx).await?;
    let id = text(&input["id"]);
    let current = live_review(db, &place, &id, true).await?;
    if field(&current, "reply_body").is_null() {
        return Ok(kept(&ctx, shown_one(&ctx, &place, &sites, &current).await?));
    }
    let posted = post_reply(&ctx, &sites, &place, &id, None, "delete", None).await?;
    shown_one(&ctx, &place, &sites, &posted.row).await
}

async fn reply_draft(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let sites = sites_of(&ctx).await?;
    let before = live_review(db, &place, &text(&input["id"]), true).await?;
    source_of_review(&ctx, db, &place, &sites, &before, "its reviews").await?;
    let body = match input["body"].as_str() {
        None | Some("") => Value::Null,
        Some(b) => json!(b),
    };
    let (row, changed) = change_row(&ctx, db, &place, &REVIEW, &before, &obj(vec![("reply_draft", body)]), false).await?;
    let out = shown_one(&ctx, &place, &sites, &row).await?;
    Ok(if changed { out } else { kept(&ctx, out) })
}

async fn reply_suggest(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let sites = sites_of(&ctx).await?;
    let before = live_review(db, &place, &text(&input["id"]), true).await?;
    source_of_review(&ctx, db, &place, &sites, &before, "its reviews").await?;
    let business = match ctx.tools().call("settings.get", json!({ "key": "general.business-name" })).await? {
        CallResult::Ok { data, .. } => match data.get("value") {
            Some(Value::String(v)) => js_trim(v),
            _ => String::new(),
        },
        CallResult::Err(_) => String::new(),
    };
    let mut brief = format!("Write the reply from {} to the review below.", if business.is_empty() { "the business" } else { &business });
    if let Some(steer) = input.get("instructions").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        brief.push_str(&format!("\nThe business asks: {steer}"));
    }
    let ask = json!({ "action": "draft", "system": REPLY_WORDS, "brief": brief, "reviewId": text(&input["id"]), "place": { "kind": "review-reply" }, "published": true });
    let body = match ctx.tools().call(DRAFT, ask).await? {
        CallResult::Ok { data, .. } => js_slice(&js_trim(data["suggestion"].as_str().unwrap_or("")), 0, Some(4_000)),
        CallResult::Err(error) => return Err(error.into()),
    };
    if body.is_empty() {
        return Err(invalid("id", "AI wrote nothing for this review; try again, or write the reply yourself.").into());
    }
    let (row, _) = change_row(&ctx, db, &place, &REVIEW, &before, &obj(vec![("reply_draft", json!(body))]), false).await?;
    shown_one(&ctx, &place, &sites, &row).await
}

async fn reviews_report(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let sites = sites_of(&ctx).await?;
    let id = text(&input["id"]);
    let reason = text(&input["reason"]);
    let before = live_review(db, &place, &id, true).await?;
    let Some((source, site)) = source_of_review(&ctx, db, &place, &sites, &before, "reporting its reviews").await? else {
        return Err(invalid("id", "A review added by hand has no site to report it to; delete it instead.").into());
    };
    if !field(&before, "removed_at").is_null() {
        return Err(invalid("id", "This review no longer exists at its site.").into());
    }
    let status = z::value_string(field(&before, "report_status"));
    if matches!(status.as_str(), "reported" | "reported-outside" | "removed") {
        let at = day_of(db, &place, field(&before, "reported_at")).await?;
        return Err(invalid("id", format!("This review is already reported (on {at}).")).into());
    }
    let reasons = site.fact("reportReasons").clone();
    let report_url = field(&source, "report_url").as_str().map(str::to_owned);
    let Some(reasons) = reasons.as_array().map(|r| r.iter().map(text).collect::<Vec<_>>()) else {
        let (row, _) = change_row(&ctx, db, &place, &REVIEW, &before, &obj(vec![("report_status", json!("to-report-outside")), ("report_reason", json!(reason))]), false).await?;
        return Ok(json!({ "review": shown_one(&ctx, &place, &sites, &row).await?, "reportUrl": report_url, "reasons": [] }));
    };
    if !reasons.contains(&reason) {
        return Err(invalid("reason", format!("{} takes reports for: {}.", site.label(), reasons.join(", "))).into());
    }
    let token = token_of(db, &source).await?;
    let ref_ = z::value_string(field(&source, "external_ref"));
    let external = z::value_string(field(&before, "external_id"));
    let (net, why) = (site.clone(), reason.clone());
    let answer = outside(&ctx, never_again("the site keeps no key of ours for a report, so one sent again may be filed twice"), move || async move {
        net.call("report", vec![json!(token), json!(ref_), json!(external), json!(why)]).await.map_err(Error::from)
    })
    .await?;
    if answer["ok"].as_bool() != Some(true) {
        return Err(refused_by_site(&ctx, &place, &sites, &source, &answer));
    }
    let tx = db_of(&ctx)?;
    let now = live_review(tx, &place, &id, true).await?;
    let (row, _) = change_row(
        &ctx,
        tx,
        &place,
        &REVIEW,
        &now,
        &obj(vec![("report_status", json!("reported")), ("report_reason", json!(reason)), ("reported_at", json!(madops_base::json::iso_ms(ctx.now())))]),
        false,
    )
    .await?;
    ctx.activity.event(BusinessEventInput::new("reputation.review.reported", obj(vec![("reviewId", json!(id_of(&row))), ("site", json!(z::value_string(field(&row, "site")))), ("reason", json!(reason))])));
    Ok(json!({ "review": shown_one(&ctx, &place, &sites, &row).await?, "reportUrl": null, "reasons": reasons }))
}

async fn report_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let sites = sites_of(&ctx).await?;
    let before = live_review(db, &place, &text(&input["id"]), true).await?;
    if source_of_review(&ctx, db, &place, &sites, &before, "reporting its reviews").await?.is_none() {
        return Err(invalid("id", "A review added by hand has no site to report it to.").into());
    }
    let status = text(&input["status"]);
    let mut values = obj(vec![("report_status", json!(status))]);
    if let Some(reason) = input.get("reason") {
        values.insert("report_reason".into(), reason.clone());
    }
    if status == "reported-outside" && field(&before, "reported_at").is_null() {
        values.insert("reported_at".into(), json!(madops_base::json::iso_ms(ctx.now())));
    }
    let (row, changed) = change_row(&ctx, db, &place, &REVIEW, &before, &values, false).await?;
    let answer = shown_one(&ctx, &place, &sites, &row).await?;
    Ok(if changed { answer } else { kept(&ctx, answer) })
}

pub fn review_tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "reviews.list",
            title: "List reviews",
            description: "Every review from the Sub-account's connected sites and those added by hand, newest first: by site, rating, sentiment, dates, reply status, report status, spam, Contact or words. A review removed at its site is left out unless asked for. count is every match. At most 200 a page.",
            input: z::object([("site", z::string().optional().describe("A connected site by its name (such as fake-reviews), or \"manual\" for reviews added by hand.")), ("sourceId", ID.clone().optional()), ("minRating", z::coerce_number().int().gte(1).message("Ratings run from 1 to 5.").lte(5).message("Ratings run from 1 to 5.").optional()), ("maxRating", z::coerce_number().int().gte(1).message("Ratings run from 1 to 5.").lte(5).message("Ratings run from 1 to 5.").optional()), ("replied", z::query_boolean().optional()), ("reported", z::query_boolean().optional()), ("contactId", ID.clone().optional()), ("query", z::string().max(200).optional()), ("includeRemoved", z::query_boolean().optional()), ("from", instant().optional().describe("Left at or after this time.")), ("to", instant().optional().describe("Left before this time.")), ("sentiment", sentiment().optional().describe("positive (4 or 5 stars), neutral (3) or negative (1 or 2).")), ("spam", z::query_boolean().optional().describe("Only spam reviews (true) or none of them (false); both when left out.")), ("platform", z::string().trim().min(1).max(60).optional().describe("A hand-added review's platform label.")), ("cursor", z::string().optional()), ("limit", z::coerce_number().int().gte(1).lte(200).optional())]),
            output: z::object([("reviews", z::array(review())), ("count", z::number().int().gte(0)), ("cursor", z::string().nullable()), ("closedSites", z::array(z::string()))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "reputation", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own reviews, not configuration.") },
            examples: vec![json!({  }), json!({ "minRating": 1, "maxRating": 2 }), json!({ "replied": false })],
            handler: handler(reviews_list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "reviews.get",
            title: "Read a review",
            description: "One review, with its reply, its report status and the Contact it is linked to. While it is linked to nobody, suggestedContacts are those asked for a review here whose name may fit its author.",
            input: z::object([("id", ID.clone())]),
            output: review().extend([("suggestedContacts", z::array(z::object([("id", ID.clone()), ("name", z::string()), ("email", z::string().nullable())])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "reputation", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own reviews, not configuration.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(reviews_get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "reviews.create",
            title: "Add a review received offline",
            description: "Adds a review received offline, such as on a comment card: a rating from 1 to 5, the words, who left it and when, the platform it came from as you name it (such as \"Google\"; reputation.settings keeps your list) and their picture (a JPEG, PNG or WebP of at most 5 MB, kept in the media library). It shows in the list, the overview and widgets, labelled as added by hand, and can be edited or deleted.",
            input: z::object([("rating", z::coerce_number().int().gte(1).message("Ratings run from 1 to 5.").lte(5).message("Ratings run from 1 to 5.")), ("body", z::string().max(10000).optional()), ("author", z::string().trim().max(200).optional()), ("leftAt", instant().optional()), ("contactId", ID.clone().optional()), ("platform", z::string().trim().min(1).max(60).optional()), ("photo", z::object([("name", z::string().trim().min(1).max(200)), ("contentType", z::enumeration(&["image/jpeg", "image/png", "image/webp"])), ("contentBase64", z::string().min(1).max(6990508).message("A picture may be at most 5 MB."))]).optional())]),
            output: review(),
            tables: vec!["reviews"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "reputation", action: RoleAction::Create },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own reviews, not configuration.") },
            examples: vec![json!({ "rating": 5, "body": "Lovely service.", "author": "Bob", "leftAt": "2027-01-15T12:00:00.000Z" }), json!({ "rating": 4 }), json!({ "rating": 5, "body": "Kind staff and no wait.", "author": "Ana Lopez", "platform": "Google" })],
            includes: vec!["media.files.upload"],
            handler: handler(reviews_create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "reviews.update",
            title: "Change a review",
            description: "Marks any review as spam or not (spam: a spam review gets no AI reply, shows in no Review widget and counts in no figure), and changes a review added by hand: its rating, words, author, date, platform label or picture (null takes it off). A site's review changes only at its site.",
            input: z::object([("id", ID.clone()), ("rating", z::coerce_number().int().gte(1).message("Ratings run from 1 to 5.").lte(5).message("Ratings run from 1 to 5.").optional()), ("body", z::string().max(10000).optional()), ("author", z::string().trim().max(200).optional()), ("leftAt", instant().optional()), ("platform", z::string().trim().min(1).max(60).nullable().optional()), ("photo", z::object([("name", z::string().trim().min(1).max(200)), ("contentType", z::enumeration(&["image/jpeg", "image/png", "image/webp"])), ("contentBase64", z::string().min(1).max(6990508).message("A picture may be at most 5 MB."))]).nullable().optional()), ("spam", z::boolean().optional())]),
            output: review(),
            tables: vec!["reviews"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "reputation", action: RoleAction::Edit },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own reviews, not configuration.") },
            examples: vec![json!({ "id": EXAMPLE_ID, "body": "Lovely service, quick too." }), json!({ "id": EXAMPLE_ID, "rating": 3 }), json!({ "id": EXAMPLE_ID, "spam": true })],
            includes: vec!["media.files.upload"],
            handler: handler(reviews_update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "reviews.delete",
            title: "Delete a review added by hand",
            description: "Deletes a review added by hand; undo brings it back. A site's review is removed only at its site.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("id", ID.clone()), ("deleted", z::boolean())]),
            tables: vec!["reviews"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "reputation", action: RoleAction::Delete },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own reviews, not configuration.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(reviews_delete),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "reviews.link-contact",
            title: "Link a review to a Contact",
            description: "Links a review to the Contact who left it, so it shows on their timeline, or unlinks it (contactId null). A review left through a review request is linked by itself when its author's first and last name fit one Contact asked.",
            input: z::object([("id", ID.clone()), ("contactId", ID.clone().nullable())]),
            output: review(),
            tables: vec!["reviews", "review_requests"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "reputation", action: RoleAction::Edit },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own reviews, not configuration.") },
            examples: vec![json!({ "id": EXAMPLE_ID, "contactId": EXAMPLE_ID }), json!({ "id": EXAMPLE_ID, "contactId": null })],
            handler: handler(reviews_link_contact),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "reviews.import.template",
            title: "Download the reviews CSV template",
            description: "The CSV template reviews.import reads: the columns rating, text, name, date, platform (rating 1 to 5; date as 2026-11-02 or a date and time; platform optional), with one example row.",
            input: z::object([]),
            output: z::object([("filename", z::string()), ("contentType", z::string()), ("csv", z::string()), ("columns", z::array(z::string()))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "reputation", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own reviews, not configuration.") },
            examples: vec![json!({  })],
            handler: handler(import_template),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "reviews.import",
            title: "Import reviews from a CSV",
            description: "Adds reviews received elsewhere from a CSV file of at most 5 MB whose header names our template's columns (rating, text, name, date, platform; see reviews.import.template; a date such as 03/11/2026 is read as the Sub-account's country writes dates): each row a review added by hand, labelled with its platform, or platform for rows that name none. Rows that cannot be read, and reviews that are here already, are listed with the reason and the rest are added. They start no workflow and notify no one. One import is one Activity log entry; undo takes them all back.",
            input: z::object([("csvBase64", z::string().min(1).max(6990508).message("A CSV may be at most 5 MB.")), ("platform", z::string().trim().min(1).max(60).optional().describe("The platform label for rows whose platform column is empty."))]),
            output: z::object([("imported", z::number().int().gte(0)), ("reviews", z::array(review())), ("rejected", z::array(z::object([("row", z::number().int()), ("reason", z::string())])))]),
            tables: vec!["reviews"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "reputation", action: RoleAction::Create },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own reviews, not configuration.") },
            examples: vec![json!({ "csvBase64": "cmF0aW5nLHRleHQsbmFtZSxkYXRlLHBsYXRmb3JtCjUsTG92ZWx5IHNlcnZpY2UuLEFuYSBMb3BleiwyMDI2LTExLTAyLEdvb2dsZQo=" })],
            handler: handler(reviews_import),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "reviews.reply",
            title: "Reply to a review",
            description: "Posts the business's public reply to a review: it goes to the site and shows with the review here. Posting cannot be undone; the reply can be edited or deleted where the site allows. A reply to a review added by hand is kept here only. Business profiles close replying to outside agents.",
            input: z::object([("id", ID.clone()), ("body", z::string().trim().min(1).message("A reply needs words.").max(4000)), ("aiAnswer", z::boolean().optional())]),
            output: review(),
            tables: vec!["reviews"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A posted reply cannot be undone: edit it with reviews.reply.update or delete it with reviews.reply.delete."),
            permission: Permission { module: "reputation", action: RoleAction::Send },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own reviews, not configuration.") },
            examples: vec![json!({ "id": EXAMPLE_ID, "body": "Thank you for your kind words!" })],
            handler: handler(reviews_reply),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "reviews.reply.update",
            title: "Edit a reply to a review",
            description: "Changes the words of a posted reply, at the site and here (a review with no reply yet gets this one). The Activity log keeps both versions.",
            input: z::object([("id", ID.clone()), ("body", z::string().trim().min(1).message("A reply needs words.").max(4000))]),
            output: review(),
            tables: vec!["reviews"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A posted reply cannot be undone: edit it with reviews.reply.update or delete it with reviews.reply.delete."),
            permission: Permission { module: "reputation", action: RoleAction::Send },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own reviews, not configuration.") },
            examples: vec![json!({ "id": EXAMPLE_ID, "body": "Thank you, see you soon!" })],
            handler: handler(reply_update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "reviews.reply.delete",
            title: "Delete a reply to a review",
            description: "Deletes the business's reply to a review, at the site and here.",
            input: z::object([("id", ID.clone())]),
            output: review(),
            tables: vec!["reviews"],
            action_class: ActionClass::Irreversible,
            takes_away: TakesAway::Yes,
            undo: UndoRule::none("A posted reply cannot be undone: edit it with reviews.reply.update or delete it with reviews.reply.delete."),
            permission: Permission { module: "reputation", action: RoleAction::Send },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own reviews, not configuration.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(reply_delete),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "reviews.reply.draft",
            title: "Save a draft reply",
            description: "Saves a draft reply on a review, such as one AI suggested, for a person to post with reviews.reply. Nothing reaches the site. A null body clears the draft.",
            input: z::object([("id", ID.clone()), ("body", z::string().trim().max(4000).nullable())]),
            output: review(),
            tables: vec!["reviews"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "reputation", action: RoleAction::Edit },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own reviews, not configuration.") },
            examples: vec![json!({ "id": EXAMPLE_ID, "body": "Thank you for telling us; we are sorry about the wait." }), json!({ "id": EXAMPLE_ID, "body": null })],
            handler: handler(reply_draft),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "reviews.reply.suggest",
            title: "Have AI suggest a reply",
            description: "Has AI write a reply to a review in the business's name and saves it as the review's draft reply (replacing any draft), for a person to read, change and post with reviews.reply. Nothing reaches the site. The reply is grounded as ai.text.draft grounds a review reply (the business's details and hours and its knowledge bases), and, since Reviews AI may post it as it is, holds no gap marker: what the material does not cover stays general. instructions steer it (\"mention our new opening hours\"). Charged to the Wallet as AI; reviews.reply.draft changes or clears the draft.",
            input: z::object([("id", ID.clone()), ("instructions", z::string().trim().max(600).optional())]),
            output: review(),
            tables: vec!["reviews"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("The AI charge stays; change or clear the draft with reviews.reply.draft."),
            permission: Permission { module: "reputation", action: RoleAction::Edit },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own reviews, not configuration.") },
            examples: vec![json!({ "id": EXAMPLE_ID }), json!({ "id": EXAMPLE_ID, "instructions": "Invite them to ask for Sam next time." })],
            includes: vec!["settings.get", "ai.text.draft"],
            spends: Some(ai_spends()),
            handler: handler(reply_suggest),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "reviews.report",
            title: "Report a review that breaks a site's policy",
            description: "Reports a review for one of its site's reasons. Where the site takes reports through its API the report goes there and its outcome is followed (a review the site removes shows as removed after the next read); otherwise the answer gives the site's own reporting page, and reviews.report.update records what happened there. A review already reported is refused with the date.",
            input: z::object([("id", ID.clone()), ("reason", z::string().trim().min(1).max(200))]),
            output: z::object([("review", review()), ("reportUrl", z::string().nullable()), ("reasons", z::array(z::string()))]),
            tables: vec!["reviews"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A report sent to the site cannot be taken back."),
            permission: Permission { module: "reputation", action: RoleAction::Edit },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own reviews, not configuration.") },
            examples: vec![json!({ "id": EXAMPLE_ID, "reason": "spam" })],
            handler: handler(reviews_report),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "reviews.report.update",
            title: "Record a report's outcome",
            description: "Records a report made on the site's own page (reported-outside), or what the site decided (removed, or kept up). A review the site removes also shows as removed after the next read.",
            input: z::object([("id", ID.clone()), ("status", z::enumeration(&["reported-outside", "removed", "kept"])), ("reason", z::string().trim().min(1).max(200).optional())]),
            output: review(),
            tables: vec!["reviews"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "reputation", action: RoleAction::Edit },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own reviews, not configuration.") },
            examples: vec![json!({ "id": EXAMPLE_ID, "status": "reported-outside", "reason": "spam" })],
            handler: handler(report_update),
            ..Tool::default()
        }),
    ]
}
