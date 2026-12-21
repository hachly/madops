// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::Arc;

use madops_base::context::{Ctx, kept};
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::record::country::place_country;
use madops_base::record::kinds::standard_values;
use madops_base::record::state::{VisibleOptions, visible_record};
use madops_base::record::{Place, db_of, not_found, one, place_of, text};
use madops_base::tool::{PublicToken, Tool, VisitorEntry, handler};
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};

use crate::calendar::{check_add_on_currency, check_form, custom_slug_problem, durations_of, embed_code, page_link, slug_of};
use crate::defs;
use crate::schemas::{add_on, calendar_options, form, group, id, instant, menu, money, one_time_link, page_view};
use crate::store::{Find, LOCK, Obj, PAGE_TOKEN, find_by_slug, get_object, insert_object, kinds, list_objects, log_object, new_slug, same_value, save_object};
use crate::tools::bookings::visitor_entry;
use crate::tools::calendars::{live_calendar, save_calendar};
use crate::tools::common::{booking_origin, is_visitor, link_problem, menu_of, str_of};

fn or_null(v: Option<&Value>) -> Value {
    v.cloned().unwrap_or(Value::Null)
}

fn group_out(obj: &Obj) -> Value {
    json!({
        "id": obj.id,
        "name": or_null(obj.data.get("name")),
        "link": page_link(obj.slug.as_deref().unwrap_or("")),
        "calendarIds": or_null(obj.data.get("calendarIds")),
        "active": or_null(obj.data.get("active")),
    })
}

fn link_out(obj: &Obj) -> Value {
    json!({
        "id": obj.id,
        "url": page_link(obj.slug.as_deref().unwrap_or("")),
        "token": obj.slug.as_deref().unwrap_or(""),
        "contactId": or_null(obj.data.get("contactId")),
        "expiresAt": or_null(obj.data.get("expiresAt")),
        "usedAt": or_null(obj.data.get("usedAt")),
    })
}

fn menu_out(obj: &Obj) -> Value {
    json!({ "id": obj.id, "link": page_link(obj.slug.as_deref().unwrap_or("")), "categories": or_null(obj.data.get("categories")) })
}

pub struct PageNames {
    pub brand: String,
    pub business: String,
    pub country: Option<String>,
}

pub async fn page_names(db: &Db, place: &Place) -> PageNames {
    let found = one(
        db,
        "SELECT b.name AS brand, coalesce(nullif(btrim(s.name), ''), b.name) AS business FROM sub_accounts s JOIN brands b ON b.account_id = s.account_id AND b.id = s.brand_id WHERE s.id = $1 AND s.account_id = $2",
        &[text(&place.sub_account_id), text(&place.account_id)],
    )
    .await;
    match found {
        Ok(row) => PageNames {
            brand: row.as_ref().and_then(|r| r.str("brand")).unwrap_or_default(),
            business: row.as_ref().and_then(|r| r.str("business")).unwrap_or_default(),
            country: place_country(db, place).await.unwrap_or(None),
        },
        Err(_) => PageNames { brand: String::new(), business: String::new(), country: None },
    }
}

async fn first_name_of(db: &Db, place: &Place, contact_id: &str) -> String {
    match standard_values(db, place, "contact", &[contact_id.to_owned()], &["firstName".to_owned()], false).await {
        Ok(found) => found.get(contact_id).and_then(|v| v.get("firstName")).and_then(Value::as_str).unwrap_or("").to_owned(),
        Err(_) => String::new(),
    }
}

async fn check_calendars(db: &Db, place: &Place, ids: &[String]) -> Result<(), Error> {
    for id in ids {
        live_calendar(db, place, id, false).await?;
    }
    Ok(())
}

fn page_form(form: Option<&Value>) -> Value {
    let consent = match form.and_then(|f| f.get("consent")) {
        Some(c) if madops_base::js::truthy(c) => json!({ "wording": or_null(c.get("wording")) }),
        _ => Value::Null,
    };
    json!({ "fields": or_null(form.and_then(|f| f.get("fields"))), "consent": consent })
}

fn entry(id: &str, cal: &Value) -> Value {
    let mut out = Map::new();
    out.insert("id".into(), json!(id));
    out.insert("name".into(), or_null(cal.get("name")));
    out.insert("durations".into(), Value::Array(durations_of(cal)));
    let seats = cal.get("seats").and_then(Value::as_f64).unwrap_or(0.0);
    out.insert("seatsLeft".into(), if seats > 1.0 { or_null(cal.get("seats")) } else { Value::Null });
    out.insert("form".into(), page_form(cal.get("form")));
    let payment = match cal.get("payment") {
        Some(p) if madops_base::js::truthy(p) => {
            let price = cal.get("product").and_then(|p| p.get("price")).filter(|v| !v.is_null()).cloned().unwrap_or_else(|| or_null(p.get("price")));
            json!({ "price": price, "deposit": or_null(p.get("deposit")) })
        }
        _ => Value::Null,
    };
    out.insert("payment".into(), payment);
    out.insert("redirectUrl".into(), cal.get("redirectUrl").filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null));
    out.insert("guests".into(), cal.get("allowGuests").filter(|v| !v.is_null()).cloned().unwrap_or(json!(true)));
    if let Some(rental) = cal.get("rental") {
        out.insert("rental".into(), rental.clone());
    }
    out.insert("description".into(), cal.get("description").filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null));
    Value::Object(out)
}

fn truthy(v: Option<&Value>) -> bool {
    v.is_some_and(madops_base::js::truthy)
}

fn page(available: bool, message: Option<&str>, kind: &str, zone: &str, fixed: Value, calendars: Vec<Value>, form: Value, names: &PageNames) -> Map<String, Value> {
    let mut out = Map::new();
    out.insert("available".into(), json!(available));
    out.insert("message".into(), json!(message));
    out.insert("kind".into(), json!(kind));
    out.insert("timeZone".into(), json!(zone));
    out.insert("fixedTimeZone".into(), fixed);
    out.insert("calendars".into(), Value::Array(calendars));
    out.insert("form".into(), form);
    out.insert("brand".into(), json!(names.brand));
    out.insert("business".into(), json!(names.business));
    out.insert("country".into(), json!(names.country));
    out
}

fn no_form() -> Value {
    json!({ "fields": [], "consent": null })
}

fn closed(kind: &str, message: &str, zone: &str, names: &PageNames) -> Value {
    Value::Object(page(false, Some(message), kind, zone, json!(false), Vec::new(), no_form(), names))
}

async fn pages_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let slug = slug_of(str_of(&input, "link").unwrap_or(""));
    let Some(obj) = find_by_slug(db, &place, &slug).await? else { return Err(not_found().into()) };
    let names = page_names(db, &place).await;
    let zone_of = |v: &Value| str_of(v, "timeZone").unwrap_or("").to_owned();
    if obj.kind == kinds::CALENDAR {
        let cal = &obj.data;
        if obj.deleted_at.is_some() || !truthy(cal.get("active")) || (!truthy(cal.get("published")) && is_visitor(&ctx)) {
            return Ok(closed("calendar", "This booking page is not available.", &zone_of(cal), &names));
        }
        return Ok(Value::Object(page(true, None, "calendar", &zone_of(cal), or_null(cal.get("fixedTimeZone")), vec![entry(&obj.id, cal)], page_form(cal.get("form")), &names)));
    }
    if obj.kind == kinds::GROUP {
        if obj.deleted_at.is_some() || !truthy(obj.data.get("active")) {
            return Ok(closed("group", "This page is not available.", "UTC", &names));
        }
        let ids: Vec<String> = obj.data.get("calendarIds").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default();
        let cals: Vec<Obj> = list_objects(db, &place, kinds::CALENDAR, Some(false), Some(&ids)).await?.into_iter().filter(|c| truthy(c.data.get("active"))).collect();
        let zone = cals.first().map_or_else(|| "UTC".to_owned(), |c| zone_of(&c.data));
        let available = !cals.is_empty();
        let message = if available { None } else { Some("This page has nothing to book yet.") };
        return Ok(Value::Object(page(available, message, "group", &zone, json!(false), cals.iter().map(|c| entry(&c.id, &c.data)).collect(), no_form(), &names)));
    }
    if obj.kind == kinds::LINK {
        let calendar_id = str_of(&obj.data, "calendarId").unwrap_or("").to_owned();
        let cal = get_object(db, &place, kinds::CALENDAR, &calendar_id, Find { lock: false, trash: true }).await?;
        let problem = link_problem(&obj, ctx.now()).or(if cal.deleted_at.is_some() || !truthy(cal.data.get("active")) { Some("This link no longer works.") } else { None });
        if let Some(problem) = problem {
            return Ok(closed("link", problem, &zone_of(&cal.data), &names));
        }
        let contact = match str_of(&obj.data, "contactId") {
            None => Value::Null,
            Some(contact_id) => json!({ "firstName": first_name_of(db, &place, contact_id).await }),
        };
        let mut out = page(true, None, "link", &zone_of(&cal.data), or_null(cal.data.get("fixedTimeZone")), vec![entry(&cal.id, &cal.data)], page_form(cal.data.get("form")), &names);
        let mut with_contact = Map::new();
        for (k, v) in std::mem::take(&mut out) {
            if k == "brand" {
                with_contact.insert("contact".into(), contact.clone());
            }
            with_contact.insert(k, v);
        }
        return Ok(Value::Object(with_contact));
    }
    if obj.kind == kinds::MENU {
        if obj.deleted_at.is_some() {
            return Ok(closed("menu", "This page is not available.", "UTC", &names));
        }
        let categories: Vec<Value> = obj.data.get("categories").and_then(Value::as_array).cloned().unwrap_or_default();
        let services_of = |c: &Value| -> Vec<Value> { c.get("services").and_then(Value::as_array).cloned().unwrap_or_default() };
        let ids: Vec<String> = categories.iter().flat_map(|c| services_of(c).into_iter().map(|s| str_of(&s, "calendarId").unwrap_or("").to_owned())).collect();
        let cals: Vec<Obj> = list_objects(db, &place, kinds::CALENDAR, Some(false), Some(&ids)).await?.into_iter().filter(|c| truthy(c.data.get("active"))).collect();
        let zone = cals.first().map_or_else(|| "UTC".to_owned(), |c| zone_of(&c.data));
        let available = !cals.is_empty();
        let message = if available { None } else { Some("This menu has nothing to book yet.") };
        let shown: Vec<Value> = categories
            .iter()
            .map(|c| {
                let services: Vec<Value> = services_of(c).into_iter().filter(|s| cals.iter().any(|cal| Some(cal.id.as_str()) == str_of(s, "calendarId"))).collect();
                json!({ "name": or_null(c.get("name")), "services": services })
            })
            .filter(|c| c["services"].as_array().is_some_and(|s| !s.is_empty()))
            .collect();
        let base = page(available, message, "menu", &zone, json!(false), cals.iter().map(|c| entry(&c.id, &c.data)).collect(), no_form(), &names);
        let mut out = Map::new();
        for (k, v) in base {
            if k == "form" {
                out.insert("menu".into(), json!({ "categories": shown }));
            }
            out.insert(k, v);
        }
        return Ok(Value::Object(out));
    }
    Err(not_found().into())
}

async fn pages_resolve(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let slug = str_of(&input, "slug").unwrap_or("");
    if custom_slug_problem(slug).is_some() {
        return Err(not_found().into());
    }
    let found = one(db_of(&ctx)?, "SELECT token, current_slug FROM calendars_page_slug_resolve($1)", &[text(slug)]).await?;
    let Some(found) = found else { return Err(not_found().into()) };
    Ok(json!({ "link": page_link(&found.str("token").unwrap_or_default()), "slug": found.str("current_slug").unwrap_or_default() }))
}

async fn pages_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let current = live_calendar(db, &place, str_of(&input, "calendarId").unwrap_or(""), true).await?;
    if let Some(form) = input.get("form") {
        check_form(form)?;
    }
    let mut next = match &current.data {
        Value::Object(map) => map.clone(),
        _ => Map::new(),
    };
    for key in ["form", "fixedTimeZone", "published"] {
        if let Some(v) = input.get(key) {
            next.insert(key.into(), v.clone());
        }
    }
    if let Some(allow) = input.get("allowGuests") {
        let had = current.data.get("allowGuests").filter(|v| !v.is_null()).cloned().unwrap_or(json!(true));
        if *allow != had {
            next.insert("allowGuests".into(), allow.clone());
        }
    }
    if let Some(redirect) = input.get("redirectUrl") {
        let had = current.data.get("redirectUrl").cloned().unwrap_or(Value::Null);
        if *redirect != had {
            next.insert("redirectUrl".into(), redirect.clone());
        }
    }
    if let Some(rental) = next.get("rental").filter(|r| madops_base::js::truthy(r)) {
        let add_ons: Vec<Value> = rental.get("addOns").and_then(Value::as_array).cloned().unwrap_or_default();
        let currency = rental.get("perHour").and_then(|p| p.get("currency")).and_then(Value::as_str).unwrap_or("");
        check_add_on_currency(&add_ons, currency, "rental.addOns")?;
    }
    let saved = save_calendar(&ctx, db, &place, &current, &Value::Object(next), None).await?;
    let link = page_link(saved.slug.as_deref().unwrap_or(""));
    let origin = booking_origin(&ctx).await?;
    let url = match origin {
        None => link.clone(),
        Some(origin) => format!("{origin}{link}"),
    };
    Ok(json!({ "calendarId": saved.id, "link": link, "url": url, "embed": embed_code(&url, str_of(&saved.data, "name").unwrap_or("")), "published": or_null(saved.data.get("published")) }))
}

async fn link_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let cal = live_calendar(db, &place, str_of(&input, "calendarId").unwrap_or(""), false).await?;
    let mut contact_id: Option<String> = None;
    if let Some(given) = str_of(&input, "contactId") {
        let record = visible_record(&ctx, &place, given, VisibleOptions { lock: false, trash: false }).await?;
        if record.kind != "contact" {
            return Err(not_found().into());
        }
        contact_id = Some(record.id);
    }
    let data = json!({ "calendarId": cal.id, "contactId": contact_id, "expiresAt": or_null(input.get("expiresAt")), "usedAt": null });
    let made = insert_object(db, &place, kinds::LINK, &new_id(), &data, Some(&new_slug(kinds::LINK))).await?;
    log_object(&ctx, None, &made);
    Ok(link_out(&made))
}

fn unique(ids: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for id in ids {
        if !out.contains(id) {
            out.push(id.clone());
        }
    }
    out
}

fn ids_in(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

async fn group_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let ids = unique(&ids_in(input.get("calendarIds")));
    check_calendars(db, &place, &ids).await?;
    let data = json!({ "name": or_null(input.get("name")), "calendarIds": ids, "active": true });
    let made = insert_object(db, &place, kinds::GROUP, &new_id(), &data, Some(&new_slug(kinds::GROUP))).await?;
    log_object(&ctx, None, &made);
    Ok(group_out(&made))
}

async fn group_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let current = get_object(db, &place, kinds::GROUP, str_of(&input, "id").unwrap_or(""), LOCK).await?;
    let ids = match input.get("calendarIds") {
        None => ids_in(current.data.get("calendarIds")),
        Some(asked) => unique(&ids_in(Some(asked))),
    };
    check_calendars(db, &place, if input.get("calendarIds").is_none() { &[] } else { &ids }).await?;
    let next = json!({
        "name": input.get("name").cloned().unwrap_or_else(|| or_null(current.data.get("name"))),
        "calendarIds": ids,
        "active": input.get("active").cloned().unwrap_or_else(|| or_null(current.data.get("active"))),
    });
    if same_value(&next, &current.data) {
        return Ok(kept(&ctx, group_out(&current)));
    }
    let saved = save_object(db, &place, &current, &next).await?;
    log_object(&ctx, Some(&current), &saved);
    Ok(group_out(&saved))
}

async fn group_list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let found = list_objects(db_of(&ctx)?, &place_of(&ctx.tenant)?, kinds::GROUP, Some(false), None).await?;
    Ok(json!({ "groups": found.iter().map(group_out).collect::<Vec<_>>() }))
}

async fn menu_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    db.query("SELECT pg_advisory_xact_lock(hashtextextended('calendars:menu:' || $1, 0))", &[text(&place.sub_account_id)]).await?;
    let current = menu_of(db, &place).await?;
    let mut known: HashMap<String, Value> = HashMap::new();
    if let Some(current) = &current {
        for c in current.data.get("categories").and_then(Value::as_array).into_iter().flatten() {
            for s in c.get("services").and_then(Value::as_array).into_iter().flatten() {
                for a in s.get("addOns").and_then(Value::as_array).into_iter().flatten() {
                    known.insert(format!("{}:{}", str_of(s, "calendarId").unwrap_or(""), str_of(a, "name").unwrap_or("")), or_null(a.get("id")));
                }
            }
        }
    }
    let mut categories: Vec<Value> = Vec::new();
    for (c, category) in input.get("categories").and_then(Value::as_array).into_iter().flatten().enumerate() {
        let mut services: Vec<Value> = Vec::new();
        for (s, service) in category.get("services").and_then(Value::as_array).into_iter().flatten().enumerate() {
            let calendar_id = str_of(service, "calendarId").unwrap_or("");
            live_calendar(db, &place, calendar_id, false).await?;
            let add_ons: Vec<Value> = service.get("addOns").and_then(Value::as_array).cloned().unwrap_or_default();
            let currency = service.get("price").and_then(|p| p.get("currency")).and_then(Value::as_str).unwrap_or("");
            check_add_on_currency(&add_ons, currency, &format!("categories.{c}.services.{s}.addOns"))?;
            let add_ons: Vec<Value> = add_ons
                .iter()
                .map(|a| {
                    let id = a
                        .get("id")
                        .filter(|v| !v.is_null())
                        .cloned()
                        .or_else(|| known.get(&format!("{calendar_id}:{}", str_of(a, "name").unwrap_or(""))).filter(|v| !v.is_null()).cloned())
                        .unwrap_or_else(|| json!(new_id()));
                    json!({ "id": id, "name": or_null(a.get("name")), "price": or_null(a.get("price")), "extraMinutes": or_null(a.get("extraMinutes")) })
                })
                .collect();
            services.push(json!({ "calendarId": calendar_id, "price": or_null(service.get("price")), "addOns": add_ons }));
        }
        categories.push(json!({ "name": or_null(category.get("name")), "services": services }));
    }
    let next = json!({ "categories": categories });
    let Some(current) = current else {
        let made = insert_object(db, &place, kinds::MENU, &new_id(), &next, Some(&new_slug(kinds::MENU))).await?;
        log_object(&ctx, None, &made);
        return Ok(menu_out(&made));
    };
    let locked = get_object(db, &place, kinds::MENU, &current.id, LOCK).await?;
    if same_value(&next, &locked.data) {
        return Ok(kept(&ctx, menu_out(&locked)));
    }
    let saved = save_object(db, &place, &locked, &next).await?;
    log_object(&ctx, Some(&locked), &saved);
    Ok(menu_out(&saved))
}

async fn menu_get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let found = menu_of(db_of(&ctx)?, &place_of(&ctx.tenant)?).await?;
    Ok(json!({ "menu": found.as_ref().map(menu_out) }))
}

fn option(name: &str) -> Schema {
    calendar_options().into_iter().find(|(key, _)| *key == name).map(|(_, schema)| schema).unwrap_or_else(z::unknown)
}

pub fn tools() -> Vec<Tool> {
    let page_token: Arc<dyn Fn(&Value) -> Option<PublicToken> + Send + Sync> = Arc::new(|input: &Value| Some(PublicToken { kind: PAGE_TOKEN.into(), value: slug_of(str_of(input, "link").unwrap_or("")) }));
    let host_token: Arc<dyn Fn(&Value) -> Option<PublicToken> + Send + Sync> = Arc::new(|_: &Value| None);
    let host_entry = VisitorEntry { host: true, ..visitor_entry(host_token) };
    let categories = z::array(z::object([
        ("name", z::string().trim().min(1).max(200)),
        ("services", z::array(z::object([("calendarId", id()), ("price", money()), ("addOns", z::array(add_on()).max(20).default(json!([])))])).max(100)),
    ]))
    .max(50);
    vec![
        Tool { input: z::object([("link", z::string().min(1).max(500))]), output: page_view(), visitor: Some(visitor_entry(page_token)), handler: handler(pages_get), ..defs::calendars_pages_get() },
        Tool {
            input: z::object([("slug", z::string().trim().to_lower_case().min(1).max(200))]),
            output: z::object([("link", z::string()), ("slug", z::string())]),
            visitor: Some(host_entry),
            handler: handler(pages_resolve),
            ..defs::calendars_pages_resolve()
        },
        Tool {
            input: z::object([
                ("calendarId", id()),
                ("form", form().optional()),
                ("fixedTimeZone", z::boolean().optional()),
                ("published", z::boolean().optional()),
                ("redirectUrl", option("redirectUrl")),
                ("allowGuests", option("allowGuests")),
            ]),
            output: z::object([("calendarId", id()), ("link", z::string()), ("url", z::string()), ("embed", z::string()), ("published", z::boolean())]),
            handler: handler(pages_update),
            ..defs::calendars_pages_update()
        },
        Tool {
            input: z::object([("calendarId", id()), ("contactId", id().optional()), ("expiresAt", instant().optional())]),
            output: one_time_link(),
            handler: handler(link_create),
            ..defs::calendars_links_create()
        },
        Tool {
            input: z::object([("name", z::string().trim().min(1).max(200)), ("calendarIds", z::array(id()).min(1).max(100))]),
            output: group(),
            handler: handler(group_create),
            ..defs::calendars_groups_create()
        },
        Tool {
            input: z::object([("id", id()), ("name", z::string().trim().min(1).max(200).optional()), ("calendarIds", z::array(id()).max(100).optional()), ("active", z::boolean().optional())]),
            output: group(),
            handler: handler(group_update),
            ..defs::calendars_groups_update()
        },
        Tool { input: z::object([]), output: z::object([("groups", z::array(group()))]), handler: handler(group_list), ..defs::calendars_groups_list() },
        Tool { input: z::object([("categories", categories)]), output: menu(), handler: handler(menu_update), ..defs::calendars_menus_update() },
        Tool { input: z::object([]), output: z::object([("menu", menu().nullable())]), handler: handler(menu_get), ..defs::calendars_menus_get() },
    ]
}
