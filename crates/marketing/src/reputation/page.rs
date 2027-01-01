// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use madops_base::context::{BusinessEventInput, CallResult, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode};
use madops_base::kit::attempts::{AttemptRule, define_attempt_limit};
use madops_base::kit::bare_token;
use madops_base::record::schemas::ID;
use madops_base::record::state::{Taken, hold_records, take_again};
use madops_base::record::{EXAMPLE_ID, Place, db_of, invalid, not_found, place_of, record_tool};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, AttemptLimit, CopyRule, Permission, PublicToken, RoleAction, Tool, UndoRule, VisitorEntry, handler, WhenPaused};
use madops_base::z;
use regex::Regex;
use serde_json::{Value, json};

use crate::objects::{ObjectKind, Remove, Row, change_row, field, id_of, insert_row, load_row, log_change, number, obj, row_of, rows_of, sha256_hex, text};
use crate::reputation::common::{FEEDBACK, REQUEST, Sites, sites_of};
use crate::reputation::requests::page_link;
use madops_base::record::place_params;

pub static PAGE: ObjectKind = ObjectKind::new("review-page", "review_pages", &["status", "title", "intro", "ask_rating", "feedback", "published_at"], Remove::Values(r#"{"status":"draft"}"#));
pub const PAGE_TOKEN: &str = "marketing.review-page";
const PUBLIC_PROFILE: &str = "clients.public-profile.get";
const PUBLIC_LINK: &str = "media.files.public-link";
const FEEDBACK_SENT: &str = "reputation.review-page.feedback-sent";
const FEEDBACK_ADD: &str = "conversations.feedback.add";
const UPSERT: &str = "contacts.upsert";
const SAME_FEEDBACK_MS: i64 = 86_400_000;
static FEEDBACK_LIMIT: LazyLock<AttemptLimit> = LazyLock::new(|| {
    define_attempt_limit(
        "reputation.page-feedback",
        "place",
        AttemptRule { slow_after: None, pause_after: 10, pause_ms: 15 * 60_000, quiet_ms: 3_600_000 },
        "refuse",
        "none",
        "Too much feedback came from here at once; try again in a few minutes.",
    )
});
static SLUG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9]{16,40}$").expect("a fixed pattern"));

async fn page_row(db: &Db, place: &Place, lock: bool) -> Result<Row, Error> {
    let sql = format!("SELECT * FROM review_pages WHERE sub_account_id = $1 AND account_id = $2 {}", if lock { "FOR UPDATE" } else { "" });
    db.query(&sql, &place_params(place)).await?.first().map(row_of).ok_or_else(|| not_found().into())
}

async fn visitor_page(db: &Db, place: &Place, slug: &str) -> Result<Row, Error> {
    let row = page_row(db, place, false).await?;
    if field(&row, "slug").as_str() != Some(slug) || field(&row, "status").as_str() != Some("published") {
        return Err(not_found().into());
    }
    Ok(row)
}

async fn business_of(ctx: &Ctx) -> Result<Value, Error> {
    let profile = match ctx.tools().call(PUBLIC_PROFILE, json!({})).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(error) => return Err(error.into()),
    };
    let mut logo_url = Value::Null;
    if let Some(file) = profile.get("logoFileId").and_then(Value::as_str) {
        match ctx.tools().call(PUBLIC_LINK, json!({ "id": file })).await? {
            CallResult::Ok { data, .. } => logo_url = data["publicUrl"].clone(),
            CallResult::Err(error) if error.code == ErrorCode::Internal => return Err(error.into()),
            CallResult::Err(_) => {}
        }
    }
    Ok(json!({ "name": profile["name"], "logoUrl": logo_url, "website": profile["website"] }))
}

async fn request_by_slug(db: &Db, place: &Place, slug: Option<&str>, lock: bool) -> Result<Option<Row>, Error> {
    let Some(slug) = slug.map(bare_token).filter(|s| SLUG.is_match(s)) else { return Ok(None) };
    let sql = format!("SELECT * FROM review_requests WHERE sub_account_id = $1 AND account_id = $2 AND slug = $3 {}", if lock { "FOR UPDATE" } else { "" });
    let mut params = place_params(place);
    params.push(Param::from(slug));
    Ok(db.query(&sql, &params).await?.first().map(row_of))
}

async fn request_under_contact(db: &Db, place: &Place, slug: Option<&str>) -> Result<Option<Row>, Error> {
    take_again(
        db,
        "This request's Contact is being merged. Send it again in a moment.",
        || async move {
            let Some(seen) = request_by_slug(db, place, slug, false).await? else { return Ok(Taken::Done(None)) };
            hold_records(db, place, &[z::value_string(field(&seen, "contact_id"))]).await?;
            let Some(locked) = request_by_slug(db, place, slug, true).await? else { return Ok(Taken::Done(None)) };
            Ok(if field(&locked, "contact_id") == field(&seen, "contact_id") { Taken::Done(Some(locked)) } else { Taken::MovedSince })
        },
        None,
    )
    .await
}

async fn page_out(ctx: &Ctx, db: &Db, place: &Place, sites: &Sites, row: &Row, request: Option<&Row>) -> Result<Value, Error> {
    let sources = rows_of(&db.query("SELECT * FROM review_sources WHERE sub_account_id = $1 AND account_id = $2 AND status = 'connected' ORDER BY connected_at, id", &place_params(place)).await?);
    let favoured = request.and_then(|r| field(r, "source_id").as_str().map(str::to_owned));
    let only = request.is_some_and(|r| field(r, "only_site").as_bool() == Some(true)) && sources.iter().any(|s| Some(id_of(s)) == favoured);
    let shown: Vec<&Row> = sources.iter().filter(|s| !only || Some(id_of(s)) == favoured).collect();
    let mut list: Vec<Value> = shown
        .iter()
        .map(|s| {
            let site = z::value_string(field(s, "site"));
            json!({
                "sourceId": id_of(s),
                "site": site,
                "label": sites.get(&site).map_or_else(|| site.clone(), |n| n.label()),
                "name": z::value_string(field(s, "name")),
                "url": z::value_string(field(s, "review_url")),
                "favoured": Some(id_of(s)) == favoured,
            })
        })
        .collect();
    list.sort_by_key(|s| if s["favoured"] == json!(true) { 0 } else { 1 });
    let url = if ctx.tenant.principal.kind == PrincipalKind::Visitor { String::new() } else { page_link(ctx, db, place, None).await? };
    Ok(json!({
        "id": id_of(row),
        "slug": z::value_string(field(row, "slug")),
        "status": if field(row, "status").as_str() == Some("published") { "published" } else { "draft" },
        "title": z::value_string(field(row, "title")),
        "intro": z::value_string(field(row, "intro")),
        "askRating": field(row, "ask_rating").as_bool() == Some(true),
        "feedback": field(row, "feedback").as_bool() == Some(true),
        "url": url,
        "sites": list,
    }))
}

async fn set_status(ctx: &Ctx, sites: &Sites, before: &Row, status: &str) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    if field(before, "status").as_str() == Some(status) {
        return Ok(kept(ctx, page_out(ctx, db, &place, sites, before, None).await?));
    }
    let mut values = obj(vec![("status", json!(status))]);
    if status == "published" {
        values.insert("published_at".into(), json!(madops_base::json::iso_ms(ctx.now())));
    }
    let (row, _) = change_row(ctx, db, &place, &PAGE, before, &values, false).await?;
    page_out(ctx, db, &place, sites, &row, None).await
}

fn page_visitor(may_call: Vec<&'static str>, optional: bool) -> VisitorEntry {
    VisitorEntry {
        turnstile: false,
        token: if optional {
            Arc::new(|input: &Value| input.get("page").map(|p| PublicToken { kind: PAGE_TOKEN.into(), value: text(p) }))
        } else {
            Arc::new(|input: &Value| Some(PublicToken { kind: PAGE_TOKEN.into(), value: text(input.get("page").unwrap_or(&Value::Null)) }))
        },
        host: false,
        portal_host: false,
        form_on: None,
        may_call,
        own_object: false,
        proves: None,
        allowed_hosts: None,
    }
}

async fn review_pages_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let sites = sites_of(&ctx).await?;
    let visitor = ctx.tenant.principal.kind == PrincipalKind::Visitor;
    let page = input.get("page").and_then(Value::as_str);
    if visitor && page.is_none() {
        return Err(not_found().into());
    }
    let row = match (visitor, page) {
        (true, Some(page)) => visitor_page(db, &place, page).await?,
        _ => page_row(db, &place, false).await?,
    };
    if let Some(page) = page
        && field(&row, "slug").as_str() != Some(page)
    {
        return Err(not_found().into());
    }
    let request = request_by_slug(db, &place, input.get("request").and_then(Value::as_str), false).await?;
    let mut out = page_out(&ctx, db, &place, &sites, &row, request.as_ref()).await?;
    out["business"] = business_of(&ctx).await?;
    Ok(out)
}

async fn review_pages_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let sites = sites_of(&ctx).await?;
    let before = page_row(db, &place, true).await?;
    let mut values = Row::new();
    for (key, column) in [("title", "title"), ("intro", "intro"), ("askRating", "ask_rating"), ("feedback", "feedback")] {
        if let Some(v) = input.get(key) {
            values.insert(column.into(), v.clone());
        }
    }
    let (row, changed) = change_row(&ctx, db, &place, &PAGE, &before, &values, false).await?;
    let out = page_out(&ctx, db, &place, &sites, &row, None).await?;
    Ok(if changed { out } else { kept(&ctx, out) })
}

async fn review_pages_publish(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let sites = sites_of(&ctx).await?;
    let before = page_row(db_of(&ctx)?, &place_of(&ctx.tenant)?, true).await?;
    set_status(&ctx, &sites, &before, "published").await
}

async fn review_pages_unpublish(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let sites = sites_of(&ctx).await?;
    let before = page_row(db_of(&ctx)?, &place_of(&ctx.tenant)?, true).await?;
    set_status(&ctx, &sites, &before, "draft").await
}

async fn review_pages_opened(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    visitor_page(db, &place, &text(&input["page"])).await?;
    let request = request_by_slug(db, &place, input.get("request").and_then(Value::as_str), true).await?;
    let Some(request) = request.filter(|r| field(r, "opened_at").is_null()) else {
        return Ok(kept(&ctx, json!({ "recorded": false })));
    };
    change_row(&ctx, db, &place, &REQUEST, &request, &obj(vec![("opened_at", json!(madops_base::json::iso_ms(ctx.now())))]), false).await?;
    Ok(json!({ "recorded": true }))
}

async fn review_pages_click(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    visitor_page(db, &place, &text(&input["page"])).await?;
    let mut params = place_params(&place);
    params.push(Param::from(text(&input["sourceId"])));
    let source = db.query("SELECT * FROM review_sources WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND status = 'connected'", &params).await?.first().map(row_of);
    let Some(source) = source else { return Err(not_found().into()) };
    let url = z::value_string(field(&source, "review_url"));
    let Some(request) = request_by_slug(db, &place, input.get("request").and_then(Value::as_str), true).await? else {
        return Ok(kept(&ctx, json!({ "url": url, "recorded": false })));
    };
    let now = madops_base::json::iso_ms(ctx.now());
    let mut values = obj(vec![("clicked_at", json!(now)), ("clicked_source_id", json!(id_of(&source)))]);
    if field(&request, "opened_at").is_null() {
        values.insert("opened_at".into(), json!(now));
    }
    let (_, changed) = change_row(&ctx, db, &place, &REQUEST, &request, &values, false).await?;
    if !changed {
        return Ok(kept(&ctx, json!({ "url": url, "recorded": true })));
    }
    let mut event = BusinessEventInput::new("reputation.review-request.clicked", obj(vec![("requestId", json!(id_of(&request))), ("sourceId", json!(id_of(&source)))]));
    event.record_kind = Some("contact".into());
    event.record_id = Some(z::value_string(field(&request, "contact_id")));
    ctx.activity.event(event);
    Ok(json!({ "url": url, "recorded": true }))
}

async fn visitor_contact(ctx: &Ctx, input: &Value) -> Result<String, Error> {
    let email = input.get("email");
    let phone = input.get("phone");
    if email.is_none() && phone.is_none() {
        return Err(invalid("email", "Leave an email or a phone number, so the business can answer you.").into());
    }
    let mut ask = serde_json::Map::new();
    if let Some(email) = email {
        ask.insert("email".into(), email.clone());
    }
    if let Some(phone) = phone {
        ask.insert("phone".into(), phone.clone());
    }
    let split = madops_base::shared::person_name::split_name(input.get("name").and_then(Value::as_str).unwrap_or(""));
    if let Some(first) = split.first_name {
        ask.insert("firstName".into(), json!(first));
    }
    if let Some(last) = split.last_name {
        ask.insert("lastName".into(), json!(last));
    }
    ask.insert("attribution".into(), json!({ "via": "form" }));
    ask.insert("fillBlankName".into(), json!(true));
    match ctx.tools().call(UPSERT, Value::Object(ask)).await? {
        CallResult::Ok { data, .. } => Ok(text(&data["contact"]["id"])),
        CallResult::Err(error) => Err(error.into()),
    }
}

async fn review_pages_feedback(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let page = visitor_page(db, &place, &text(&input["page"])).await?;
    if field(&page, "feedback").as_bool() != Some(true) {
        return Err(invalid("body", "This review page takes no feedback; pick one of its review sites instead.").into());
    }
    if let Some(address) = ctx.client_address.as_deref().filter(|a| !a.is_empty()) {
        ctx.services.count_attempt(FEEDBACK_LIMIT.name, address).await?;
    }
    let request = request_under_contact(db, &place, input.get("request").and_then(Value::as_str)).await?;
    let contact_id = match &request {
        Some(request) => z::value_string(field(request, "contact_id")),
        None => visitor_contact(&ctx, &input).await?,
    };
    let body = text(&input["body"]);
    let sha = sha256_hex(&body);
    let since = madops_base::json::iso_ms(ctx.now() - SAME_FEEDBACK_MS);
    let mut params = place_params(&place);
    params.extend([Param::from(contact_id.as_str()), Param::from(sha.as_str()), Param::from(since)]);
    let same = db.query("SELECT id FROM review_feedback WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND body_sha256 = $4 AND created_at > $5 LIMIT 1", &params).await?;
    if !same.is_empty() {
        return Ok(kept(&ctx, json!({ "received": true })));
    }
    let rating = input.get("rating").cloned().unwrap_or(Value::Null);
    let request_id = request.as_ref().map(id_of);
    let row = insert_row(
        db,
        &place,
        &FEEDBACK,
        &obj(vec![
            ("id", json!(madops_base::ids::new_id())),
            ("request_id", json!(request_id)),
            ("contact_id", json!(contact_id)),
            ("body", json!(body)),
            ("body_sha256", json!(sha)),
            ("rating", rating.clone()),
            ("created_at", json!(madops_base::json::iso_ms(ctx.now()))),
        ]),
    )
    .await?;
    log_change(&ctx, &FEEDBACK, None, &row);
    if let Some(request) = &request
        && field(request, "feedback_at").is_null()
    {
        let now = json!(madops_base::json::iso_ms(ctx.now()));
        let opened = Some(field(request, "opened_at")).filter(|at| !at.is_null()).unwrap_or(&now).clone();
        change_row(&ctx, db, &place, &REQUEST, request, &obj(vec![("feedback_at", now.clone()), ("opened_at", opened)]), false).await?;
    }
    let mut event = BusinessEventInput::new(FEEDBACK_SENT, obj(vec![("feedbackId", json!(id_of(&row))), ("contactId", json!(contact_id)), ("requestId", json!(request_id)), ("rating", rating)]));
    event.record_kind = Some(FEEDBACK.kind.into());
    event.record_id = Some(id_of(&row));
    ctx.activity.event(event);
    Ok(json!({ "received": true }))
}

async fn feedback_deliver(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let record_id = input.get("recordId").and_then(Value::as_str).map(str::to_owned);
    let Some(id) = record_id.filter(|_| input.get("recordKind").and_then(Value::as_str) == Some(FEEDBACK.kind)) else {
        return Ok(kept(&ctx, json!({ "status": "none" })));
    };
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = take_again(
        db,
        "This feedback's Contact is being merged. It is tried again.",
        || {
            let (place, id) = (place.clone(), id.clone());
            async move {
                let Some(seen) = load_row(db, &place, &FEEDBACK, &id, false).await? else { return Ok(Taken::Done(None)) };
                hold_records(db, &place, &[z::value_string(field(&seen, "contact_id"))]).await?;
                let Some(locked) = load_row(db, &place, &FEEDBACK, &id, true).await? else { return Ok(Taken::Done(None)) };
                Ok(if field(&locked, "contact_id") == field(&seen, "contact_id") { Taken::Done(Some(locked)) } else { Taken::MovedSince })
            }
        },
        None,
    )
    .await?;
    let Some(before) = before.clone().filter(|b| field(b, "status").as_str() == Some("waiting")) else {
        let status = before.as_ref().and_then(|b| field(b, "status").as_str().map(str::to_owned)).unwrap_or_else(|| "none".into());
        return Ok(kept(&ctx, json!({ "status": status })));
    };
    let mut ask = obj(vec![("contactId", json!(z::value_string(field(&before, "contact_id")))), ("body", json!(z::value_string(field(&before, "body"))))]);
    if !field(&before, "rating").is_null() {
        ask.insert("rating".into(), crate::objects::js_number_value(number(field(&before, "rating"))));
    }
    ask.insert("subject".into(), json!("Feedback from the review page"));
    ask.insert("externalId".into(), json!(format!("review-feedback:{}", id_of(&before))));
    let values = match ctx.tools().call(FEEDBACK_ADD, Value::Object(ask)).await? {
        CallResult::Ok { data, .. } => obj(vec![
            ("status", json!("delivered")),
            ("message_id", data.get("id").cloned().unwrap_or(Value::Null)),
            ("delivered_at", json!(madops_base::json::iso_ms(ctx.now()))),
            ("body", json!("")),
        ]),
        CallResult::Err(error) if error.code == ErrorCode::Internal => return Err(error.into()),
        CallResult::Err(error) => obj(vec![("status", json!("failed")), ("reason", json!(crate::objects::js_slice(&error.message, 0, Some(500)))), ("body", json!(""))]),
    };
    let (row, _) = change_row(&ctx, db, &place, &FEEDBACK, &before, &values, false).await?;
    Ok(json!({ "status": z::value_string(field(&row, "status")) }))
}

pub fn page_tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "review-pages.get",
            title: "Open the review page",
            description: "The review page a review request's link opens: its words and every connected review site with its review link (the one the request favoured first), whether it asks a rating first or offers a private feedback form, and the business it speaks for (the Sub-account's name, logo and website). Visitors open it by the page's slug (page) with no sign-in, while it is published (a draft is not found to them); request is the request's part of the link. Staff read it, draft or published, without page.",
            input: z::object([("page", z::string().min(1).max(64).optional()), ("request", z::string().max(64).optional())]),
            output: z::object([("id", ID.clone()), ("slug", z::string()), ("status", z::enumeration(&["draft", "published"]).describe("published: review links open it (as they do from the start); draft: it was unpublished, and a visitor finds nothing there.")), ("title", z::string()), ("intro", z::string()), ("askRating", z::boolean()), ("feedback", z::boolean()), ("url", z::string()), ("sites", z::array(z::object([("sourceId", ID.clone()), ("site", z::string()), ("label", z::string()), ("name", z::string()), ("url", z::string()), ("favoured", z::boolean())]))), ("business", z::object([("name", z::string()), ("logoUrl", z::string().nullable().describe("The business's logo (its media library image's public address), null when it has none.")), ("website", z::string().nullable())]))]),
            tables: vec![],
            action_class: ActionClass::Read,
            principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App, PrincipalKind::Visitor],
            permission: Permission { module: "reputation", action: RoleAction::View },
            copy: CopyRule { snapshots: "copy", shared_items: "not-applicable", reason: Some("The Sub-account's own review page.") },
            examples: vec![json!({  }), json!({ "page": "rv-0123456789abcdef01234567" })],
            includes: vec!["clients.public-profile.get", "media.files.public-link", "brands.theme.get"],
            visitor: Some(page_visitor(vec![PUBLIC_PROFILE, PUBLIC_LINK], true)),
            handler: handler(review_pages_get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "review-pages.update",
            title: "Change the review page",
            description: "Changes the review page's title and words, whether it asks a rating first, and whether it offers a private feedback form beside the review sites (never in their place).",
            input: z::object([("title", z::string().trim().min(1).max(200).optional()), ("intro", z::string().max(2000).optional()), ("askRating", z::boolean().optional()), ("feedback", z::boolean().optional())]),
            output: z::object([("id", ID.clone()), ("slug", z::string()), ("status", z::enumeration(&["draft", "published"]).describe("published: review links open it (as they do from the start); draft: it was unpublished, and a visitor finds nothing there.")), ("title", z::string()), ("intro", z::string()), ("askRating", z::boolean()), ("feedback", z::boolean()), ("url", z::string()), ("sites", z::array(z::object([("sourceId", ID.clone()), ("site", z::string()), ("label", z::string()), ("name", z::string()), ("url", z::string()), ("favoured", z::boolean())])))]),
            tables: vec!["review_pages"],
            action_class: ActionClass::Reversible,
            includes: vec!["brands.theme.get"],
            permission: Permission { module: "reputation", action: RoleAction::Edit },
            copy: CopyRule { snapshots: "copy", shared_items: "not-applicable", reason: Some("The Sub-account's own review page.") },
            examples: vec![json!({ "title": "Thanks for visiting!" }), json!({ "askRating": true, "feedback": true })],
            handler: handler(review_pages_update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "review-pages.publish",
            title: "Publish the review page",
            description: "Publishes the review page, so review links open it with every connected review site. A review page is published from the start; this publishes it again after review-pages.unpublish. With no review site connected it shows only the private feedback form.",
            input: z::object([]),
            output: z::object([("id", ID.clone()), ("slug", z::string()), ("status", z::enumeration(&["draft", "published"]).describe("published: review links open it (as they do from the start); draft: it was unpublished, and a visitor finds nothing there.")), ("title", z::string()), ("intro", z::string()), ("askRating", z::boolean()), ("feedback", z::boolean()), ("url", z::string()), ("sites", z::array(z::object([("sourceId", ID.clone()), ("site", z::string()), ("label", z::string()), ("name", z::string()), ("url", z::string()), ("favoured", z::boolean())])))]),
            tables: vec!["review_pages"],
            action_class: ActionClass::Reversible,
            includes: vec!["brands.theme.get"],
            permission: Permission { module: "reputation", action: RoleAction::Edit },
            copy: CopyRule { snapshots: "copy", shared_items: "not-applicable", reason: Some("The Sub-account's own review page.") },
            examples: vec![json!({  })],
            handler: handler(review_pages_publish),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "review-pages.unpublish",
            title: "Unpublish the review page",
            description: "Takes the review page down: it becomes a draft, which a visitor's link no longer opens (not found), while staff still read and change it. Review requests that link to it are refused until review-pages.publish, or an undo, publishes it again; a reminder due meanwhile is not sent and ends that request's reminders.",
            input: z::object([]),
            output: z::object([("id", ID.clone()), ("slug", z::string()), ("status", z::enumeration(&["draft", "published"]).describe("published: review links open it (as they do from the start); draft: it was unpublished, and a visitor finds nothing there.")), ("title", z::string()), ("intro", z::string()), ("askRating", z::boolean()), ("feedback", z::boolean()), ("url", z::string()), ("sites", z::array(z::object([("sourceId", ID.clone()), ("site", z::string()), ("label", z::string()), ("name", z::string()), ("url", z::string()), ("favoured", z::boolean())])))]),
            tables: vec!["review_pages"],
            action_class: ActionClass::Reversible,
            includes: vec!["brands.theme.get"],
            permission: Permission { module: "reputation", action: RoleAction::Edit },
            copy: CopyRule { snapshots: "copy", shared_items: "not-applicable", reason: Some("The Sub-account's own review page.") },
            examples: vec![json!({  })],
            handler: handler(review_pages_unpublish),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "review-pages.opened",
            title: "Record that a review request's page was opened",
            description: "What the review page does once it shows to a visitor who came by a review request's link: records on that request when it was first opened (nothing for another Sub-account's request, or one opened before).",
            input: z::object([("page", z::string().min(1).max(64)), ("request", z::string().max(64))]),
            output: z::object([("recorded", z::boolean())]),
            tables: vec!["review_requests"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A visitor's open stays recorded."),
            principals: vec![PrincipalKind::Visitor],
            permission: Permission { module: "reputation", action: RoleAction::Create },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: None },
            examples: vec![json!({ "page": "rv-0123456789abcdef01234567", "request": "0123456789abcdef01234567" })],
            visitor: Some(page_visitor(Vec::new(), false)),
            handler: handler(review_pages_opened),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "review-pages.click",
            title: "Pick a review site on the review page",
            description: "What a visitor's pick of a review site on the review page does: answers the site's review link, and records the pick on the review request the link came from (none for a link without one, or another Sub-account's).",
            input: z::object([("page", z::string().min(1).max(64)), ("request", z::string().max(64).optional()), ("sourceId", ID.clone())]),
            output: z::object([("url", z::string()), ("recorded", z::boolean())]),
            tables: vec!["review_requests"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A visitor's pick stays recorded."),
            principals: vec![PrincipalKind::Visitor],
            permission: Permission { module: "reputation", action: RoleAction::Create },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: None },
            examples: vec![json!({ "page": "rv-0123456789abcdef01234567", "sourceId": EXAMPLE_ID })],
            visitor: Some(page_visitor(Vec::new(), false)),
            handler: handler(review_pages_click),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "review-pages.feedback",
            title: "Send feedback from the review page",
            description: "What a visitor's private feedback on the review page does, while the page offers its feedback form: the words (and the stars, when given) go to Conversations on the Contact the review request was sent to. A visitor on the page without a request's link leaves an email or a phone (and a name), which finds or adds their Contact. The same words from the same Contact again within a day are kept as one. The review sites stay on the page whatever is sent.",
            input: z::object([("page", z::string().min(1).max(64)), ("request", z::string().max(64).optional()), ("body", z::string().trim().min(1).max(5000)), ("rating", z::number().int().gte(1).lte(5).optional()), ("name", z::string().trim().max(200).optional()), ("email", z::email().max(320).optional()), ("phone", z::string().trim().min(3).max(40).optional())]),
            output: z::object([("received", z::boolean())]),
            tables: vec!["review_feedback", "review_requests"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("What the visitor sent goes to their conversation."),
            principals: vec![PrincipalKind::Visitor],
            permission: Permission { module: "reputation", action: RoleAction::Create },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: None },
            examples: vec![json!({ "page": "rv-0123456789abcdef01234567", "body": "The wait was too long.", "rating": 2 })],
            visitor: Some(page_visitor(vec![UPSERT], false)),
            attempt_limits: vec![FEEDBACK_LIMIT.clone()],
            handler: handler(review_pages_feedback),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "review-pages.feedback.deliver",
            title: "Put a review page's feedback in Conversations",
            description: "The platform's own job: once a visitor sends feedback on the review page, it goes to Conversations on their Contact (an entry of kind feedback, with the stars), once; the words are then kept only there.",
            input: z::object([("eventId", z::uuid()), ("type", z::string().min(1)), ("recordKind", z::string().min(1).nullable()), ("recordId", z::uuid().nullable()), ("missed", z::boolean().optional())]),
            output: z::object([("status", z::string())]),
            tables: vec!["review_feedback"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("The feedback stays in the conversation."),
            principals: vec![PrincipalKind::System],
            permission: Permission { module: "reputation", action: RoleAction::Create },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: None },
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": "reputation.review-page.feedback-sent", "recordKind": "review-feedback", "recordId": EXAMPLE_ID })],
            on_events: vec!["reputation.review-page.feedback-sent"],
            when_paused: Some(WhenPaused::Hold),
            handler: handler(feedback_deliver),
            ..Tool::default()
        }),
    ]
}
