// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::Arc;

use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, NeedsPerson};
use madops_base::ids::new_id;
use madops_base::json::iso_ms;
use madops_base::record::{Place, acting_user, db_of, derived_id, forbidden, invalid, may_do, not_found, one, place_of, require_account_plan_room, require_right, require_staff, text};
use madops_base::tool::{RoleAction, SensitiveKind, Tool, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::calendar::{apply_options, calendar_out, custom_slug_problem, defaults, embed_code, page_link, readable_slug};
use crate::defs;
use crate::sync::unpark_when;
use crate::schemas::{business_hours, calendar, calendar_options, id, schedule};
use crate::store::{Find, LOCK, Obj, claim_page_slug, find_object, get_object, insert_object, kinds, list_objects, log_object, new_slug, same_value, save_object, save_object_at};
use crate::time::{Hours, hours_problem};
use crate::tools::common::{booking_origin, str_of};

pub const CALENDARS: &str = "calendars";

pub async fn live_calendar(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Obj, Error> {
    get_object(db, place, kinds::CALENDAR, id, Find { lock, trash: false }).await
}

pub async fn save_calendar(ctx: &Ctx, db: &Db, place: &Place, current: &Obj, next: &Value, deleted_at: Option<Option<&str>>) -> Result<Obj, Error> {
    let same_deleted = match deleted_at {
        None => true,
        Some(at) => at.is_none() && current.deleted_at.is_none(),
    };
    if same_value(next, &current.data) && same_deleted {
        return Ok(kept(ctx, current.clone()));
    }
    let saved = match deleted_at {
        None => save_object(db, place, current, next).await?,
        Some(at) => save_object_at(db, place, current, next, at).await?,
    };
    log_object(ctx, Some(current), &saved);
    if outside_title(&current.data) != outside_title(next) {
        copies_follow_title(db, place, &current.id, ctx.now()).await?;
    }
    Ok(saved)
}

pub fn outside_title(data: &Value) -> &str {
    data.get("outsideTitle").and_then(Value::as_str).unwrap_or("calendar")
}

pub async fn copies_follow_title(db: &Db, place: &Place, calendar_id: &str, now: i64) -> Result<(), Error> {
    db.execute(
        &format!(
            "UPDATE bookings SET synced_at = NULL, sync_attempts = 0, outside_event_at = CASE WHEN recurrence IS NULL THEN outside_event_at ELSE '{{}}'::jsonb END, {}
              WHERE sub_account_id = $1 AND account_id = $2 AND calendar_id = $3 AND status <> 'cancelled'
                AND coalesce(series_end_at, CASE WHEN recurrence IS NULL THEN end_at ELSE 'infinity'::timestamptz END) > $4::timestamptz
                AND (outside_event_id IS NOT NULL OR outside_event_ids <> '{{}}'::jsonb)",
            unpark_when("true")
        ),
        &[text(&place.sub_account_id), text(&place.account_id), text(calendar_id), text(&iso_ms(now))],
    )
    .await?;
    Ok(())
}

const READABLE_CLAIMS: usize = 5;

fn variant_of(slug: &str, n: usize) -> String {
    if n == 1 {
        return slug.to_owned();
    }
    let digits = n.to_string().len();
    format!("{}-{n}", madops_base::shared::js::slice(slug, 0, Some((60 - digits) as i64)))
}

async fn held_by_others(db: &Db, place: &Place, calendar_id: &str, wanted: &str) -> Result<HashSet<String>, Error> {
    let found = db
        .query(
            "SELECT slug FROM calendar_page_slugs WHERE sub_account_id = $1 AND account_id = $2 AND calendar_id <> $3 AND starts_with(slug, $4)",
            &[text(&place.sub_account_id), text(&place.account_id), text(calendar_id), text(&madops_base::shared::js::slice(wanted, 0, Some(50)))],
        )
        .await?;
    Ok(found.iter().map(|r| r.string("slug")).collect())
}

async fn claim_readable(db: &Db, place: &Place, made: &Obj, wanted: &str) -> Result<Option<String>, Error> {
    let held = held_by_others(db, place, &made.id, wanted).await?;
    let mut claims = 0;
    let mut n = 1usize;
    while n <= 999 && claims < READABLE_CLAIMS {
        let slug = variant_of(wanted, n);
        if held.contains(&slug) || custom_slug_problem(&slug).is_some() {
            n += 1;
            continue;
        }
        claims += 1;
        let claim = claim_page_slug(db, &made.id, Some(&slug)).await?;
        if !claim.taken {
            return Ok(Some(slug));
        }
        let offered = if n == 1 {
            claim.suggestion.as_deref().and_then(|s| s.rsplit_once('-')).and_then(|(_, tail)| (!tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit())).then(|| tail.parse::<usize>().ok()).flatten())
        } else {
            None
        };
        n = match offered {
            Some(o) if o > n => o,
            _ => n + 1,
        };
    }
    Ok(None)
}

async fn with_readable_link(db: &Db, place: &Place, made: Obj) -> Result<Obj, Error> {
    let Some(wanted) = readable_slug(made.str("name").unwrap_or("")) else { return Ok(made) };
    db.execute("SAVEPOINT calendar_readable_link", &[]).await?;
    let named = match claim_readable(db, place, &made, &wanted).await {
        Ok(named) => {
            db.execute("RELEASE SAVEPOINT calendar_readable_link", &[]).await?;
            named
        }
        Err(error) => {
            if error.pg_code() != Some("42501") {
                return Err(error);
            }
            db.execute("ROLLBACK TO SAVEPOINT calendar_readable_link", &[]).await?;
            return Ok(made);
        }
    };
    match named {
        None => Ok(made),
        Some(slug) => {
            let mut data = made.data.clone();
            if let Value::Object(map) = &mut data {
                map.insert("customSlug".into(), Value::String(slug));
            }
            save_object(db, place, &made, &data).await
        }
    }
}

pub async fn require_calendar_room(ctx: &Ctx, db: &Db, place: &Place, path: &str) -> Result<(), Error> {
    require_account_plan_room(ctx, "calendars", path, || async {
        let found = one(
            db,
            "SELECT count(*)::int AS n FROM calendar_objects WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3 AND deleted_at IS NULL",
            &[text(&place.sub_account_id), text(&place.account_id), text(kinds::CALENDAR)],
        )
        .await?;
        Ok(found.and_then(|r| r.i64("n")).unwrap_or(0))
    })
    .await
}

async fn check_payment_account(ctx: &Ctx, place: &Place, before: Option<&str>, after: Option<&str>) -> Result<(), Error> {
    let Some(after) = after else { return Ok(()) };
    if Some(after) == before {
        return Ok(());
    }
    require_right(ctx, place, "payments", RoleAction::ManageSettings, "picking the Payment account a Calendar takes payments on").await?;
    if before.is_some() && ctx.not_by_a_person() && !ctx.approved {
        return Err(NeedsPerson {
            kind: SensitiveKind::KeysPermissionsPayments,
            message: "Changing the Payment account a Calendar takes payments on needs a person to approve it.".into(),
            count: None,
            cost: None,
            later: false,
        }
        .into());
    }
    Ok(())
}

async fn product_of(ctx: &Ctx, id: &Value) -> Result<Value, Error> {
    let Some(id) = id.as_str() else { return Ok(Value::Null) };
    let product = ctx.tools().call("payments.products.get", json!({ "id": id })).await?.into_result()?;
    let name = str_of(&product, "name").unwrap_or("").to_owned();
    let price = product
        .get("prices")
        .and_then(Value::as_array)
        .and_then(|prices| prices.iter().find(|p| p.get("active") == Some(&Value::Bool(true)) && p.get("recurring") == Some(&Value::Null)))
        .cloned();
    let Some(price) = price else {
        return Err(invalid("productId", format!("{name} has no one-time price, so a booking cannot sell it.")).into());
    };
    Ok(json!({ "id": product.get("id"), "name": name, "price": price.get("amount") }))
}

fn payment_account(data: &Value) -> Option<&str> {
    data.get("payment").and_then(|p| p.get("paymentAccountId")).and_then(Value::as_str)
}

fn set(data: &mut Value, key: &str, value: Value) {
    if let Value::Object(map) = data {
        map.insert(key.into(), value);
    }
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mut data = apply_options(db, &place, &defaults(str_of(&input, "name").unwrap_or(""), str_of(&input, "timeZone").unwrap_or("")), &input).await?;
    if let Some(product) = input.get("productId") {
        let found = product_of(&ctx, product).await?;
        set(&mut data, "product", found);
    }
    check_payment_account(&ctx, &place, None, payment_account(&data)).await?;
    require_calendar_room(&ctx, db, &place, "name").await?;
    let inserted = insert_object(db, &place, kinds::CALENDAR, &new_id(), &data, Some(&new_slug(kinds::CALENDAR))).await?;
    let made = with_readable_link(db, &place, inserted).await?;
    log_object(&ctx, None, &made);
    let mut event = Map::new();
    event.insert("calendarId".into(), Value::String(made.id.clone()));
    ctx.activity.event(BusinessEventInput::new("calendars.created", event));
    Ok(calendar_out(&made))
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let current = live_calendar(db, &place, str_of(&input, "id").unwrap_or(""), true).await?;
    let mut options = input.clone();
    let custom_slug = options.as_object_mut().and_then(|o| o.shift_remove("customSlug"));
    let mut next = apply_options(db, &place, &current.data, &options).await?;
    if let Some(product) = input.get("productId") {
        let had = current.data.get("product").and_then(|p| p.get("id")).cloned().unwrap_or(Value::Null);
        if *product != had {
            let found = product_of(&ctx, product).await?;
            set(&mut next, "product", found);
        }
    }
    check_payment_account(&ctx, &place, payment_account(&current.data), payment_account(&next)).await?;
    if let Some(custom_slug) = custom_slug {
        let had = current.data.get("customSlug").cloned().unwrap_or(Value::Null);
        if custom_slug != had {
            if let Some(slug) = custom_slug.as_str() {
                if let Some(problem) = custom_slug_problem(slug) {
                    return Err(invalid("customSlug", problem).into());
                }
            }
            let claim = claim_page_slug(db, &current.id, custom_slug.as_str()).await?;
            if claim.taken {
                let message = match claim.suggestion {
                    None => "This link is taken. Pick another.".to_owned(),
                    Some(s) => format!("This link is taken. {s} is free."),
                };
                return Err(invalid("customSlug", message).into());
            }
            set(&mut next, "customSlug", custom_slug);
        }
    }
    Ok(calendar_out(&save_calendar(&ctx, db, &place, &current, &next, None).await?))
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let cal = live_calendar(db_of(&ctx)?, &place_of(&ctx.tenant)?, str_of(&input, "id").unwrap_or(""), false).await?;
    let mut out = calendar_out(&cal);
    let origin = booking_origin(&ctx).await?;
    let whole = |link: &str| match &origin {
        None => link.to_owned(),
        Some(o) => format!("{o}{link}"),
    };
    let url = whole(str_of(&out, "link").unwrap_or(""));
    let custom_link = match out.get("customSlug").and_then(Value::as_str) {
        None => Value::Null,
        Some(slug) => Value::String(whole(&page_link(slug))),
    };
    let embed = embed_code(&url, cal.str("name").unwrap_or(""));
    if let Value::Object(map) = &mut out {
        map.insert("url".into(), Value::String(url));
        map.insert("embed".into(), Value::String(embed));
        map.insert("customLink".into(), custom_link);
    }
    Ok(out)
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let trash = input.get("trash") == Some(&Value::Bool(true));
    let found = list_objects(db_of(&ctx)?, &place_of(&ctx.tenant)?, kinds::CALENDAR, Some(trash), None).await?;
    Ok(json!({ "calendars": found.iter().map(calendar_out).collect::<Vec<_>>() }))
}

async fn duplicate(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let source = live_calendar(db, &place, str_of(&input, "id").unwrap_or(""), false).await?;
    let mut data = source.data.clone();
    let name = match input.get("name").and_then(Value::as_str) {
        Some(name) => name.to_owned(),
        None => format!("{} (copy)", source.str("name").unwrap_or("")),
    };
    set(&mut data, "name", Value::String(name));
    set(&mut data, "customSlug", Value::Null);
    require_calendar_room(&ctx, db, &place, "id").await?;
    let inserted = insert_object(db, &place, kinds::CALENDAR, &new_id(), &data, Some(&new_slug(kinds::CALENDAR))).await?;
    let made = with_readable_link(db, &place, inserted).await?;
    log_object(&ctx, None, &made);
    Ok(calendar_out(&made))
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let current = get_object(db, &place, kinds::CALENDAR, str_of(&input, "id").unwrap_or(""), Find { lock: true, trash: true }).await?;
    if current.deleted_at.is_some() {
        return Ok(kept(&ctx, calendar_out(&current)));
    }
    let at = madops_base::json::iso_ms(ctx.now());
    let data = current.data.clone();
    Ok(calendar_out(&save_calendar(&ctx, db, &place, &current, &data, Some(Some(&at))).await?))
}

async fn restore(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some(current) = find_object(db, &place, kinds::CALENDAR, str_of(&input, "id").unwrap_or(""), Find { lock: true, trash: true }).await? else {
        return Err(not_found().into());
    };
    if current.deleted_at.is_some() {
        require_calendar_room(&ctx, db, &place, "id").await?;
    }
    let data = current.data.clone();
    Ok(calendar_out(&save_calendar(&ctx, db, &place, &current, &data, Some(None)).await?))
}

async fn availability(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let current = live_calendar(db, &place, str_of(&input, "calendarId").unwrap_or(""), true).await?;
    let mut options = input.clone();
    if let Some(map) = options.as_object_mut() {
        map.shift_remove("calendarId");
    }
    let next = apply_options(db, &place, &current.data, &options).await?;
    Ok(calendar_out(&save_calendar(&ctx, db, &place, &current, &next, None).await?))
}

fn schedule_out(kind: &str, owner: &str, hours: Value) -> Value {
    json!({ "ownerKind": kind, "ownerId": owner, "hours": hours })
}

async fn schedules_set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let user_given = str_of(&input, "userId");
    let resource_id = str_of(&input, "resourceId");
    if user_given.is_some() && resource_id.is_some() {
        return Err(invalid("resourceId", "Set the hours of a User or of a Resource, not both at once.").into());
    }
    let hours = input.get("hours").cloned().unwrap_or(Value::Null);
    if let Some((path, message)) = Hours::from_value(&hours).and_then(|h| hours_problem(&h, "hours")) {
        return Err(invalid(path, message).into());
    }
    if let Some(resource_id) = resource_id {
        let current = get_object(db, &place, kinds::RESOURCE, resource_id, LOCK).await?;
        let mut next = current.data.clone();
        set(&mut next, "hours", hours.clone());
        if same_value(&next, &current.data) {
            return Ok(kept(&ctx, schedule_out("resource", &current.id, current.data.get("hours").cloned().unwrap_or(Value::Null))));
        }
        let saved = save_object(db, &place, &current, &next).await?;
        log_object(&ctx, Some(&current), &saved);
        return Ok(schedule_out("resource", &saved.id, saved.data.get("hours").cloned().unwrap_or(Value::Null)));
    }
    let me = acting_user(&ctx.tenant);
    let Some(user_id) = user_given.map(str::to_owned).or_else(|| me.clone()) else {
        return Err(invalid("userId", "Name the User whose hours these are.").into());
    };
    if Some(&user_id) != me.as_ref() && !may_do(&ctx, &place, CALENDARS, RoleAction::ManageSettings).await? {
        return Err(forbidden("Setting another User's weekly hours needs manage settings in Calendars.", None).into());
    }
    require_staff(db, &place, &user_id, "userId").await?;
    let saved = set_schedule(&ctx, db, &place, &user_id, &hours).await?;
    Ok(schedule_out("user", &user_id, saved.data.get("hours").cloned().unwrap_or(Value::Null)))
}

async fn set_schedule(ctx: &Ctx, db: &Db, place: &Place, user_id: &str, hours: &Value) -> Result<Obj, Error> {
    let id = derived_id(&["calendar-schedule", &place.account_id, &place.sub_account_id, user_id]);
    let next = json!({ "ownerKind": "user", "ownerId": user_id, "hours": hours });
    db.execute(
        "INSERT INTO calendar_objects (sub_account_id, account_id, kind, id, data, deleted_at) VALUES ($1, $2, $3, $4, $5::jsonb, now()) ON CONFLICT DO NOTHING",
        &[text(&place.sub_account_id), text(&place.account_id), text(kinds::SCHEDULE), text(&id), Param::json(&next)],
    )
    .await?;
    let current = get_object(db, place, kinds::SCHEDULE, &id, Find { lock: true, trash: true }).await?;
    if current.deleted_at.is_none() && same_value(&next, &current.data) {
        return Ok(kept(ctx, current));
    }
    let saved = save_object_at(db, place, &current, &next, None).await?;
    log_object(ctx, if current.deleted_at.is_none() { Some(&current) } else { None }, &saved);
    Ok(saved)
}

async fn schedules_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let found = list_objects(db_of(&ctx)?, &place_of(&ctx.tenant)?, kinds::SCHEDULE, Some(false), None).await?;
    let wanted = str_of(&input, "userId");
    let schedules: Vec<Value> = found
        .iter()
        .filter(|s| wanted.is_none() || s.str("ownerId") == wanted)
        .map(|s| schedule_out("user", s.str("ownerId").unwrap_or(""), s.data.get("hours").cloned().unwrap_or(Value::Null)))
        .collect();
    Ok(json!({ "schedules": schedules }))
}

fn options_object() -> z::Schema {
    z::object(calendar_options())
}

pub fn tools() -> Vec<Tool> {
    let update_input = options_object().partial().extend([
        ("id", id()),
        (
            "customSlug",
            z::string()
                .trim()
                .to_lower_case()
                .max(200)
                .nullable()
                .optional()
                .describe("Its custom booking link's name on the Brand's host, such as intro-call for /book/intro-call; null takes it away. Unique in the Brand: a name taken says a free one to try. Its earlier name keeps leading to the page."),
        ),
    ]);
    vec![
        Tool { input: options_object(), output: calendar(), handler: handler(create), ..defs::calendars_create() },
        Tool { input: update_input, output: calendar(), handler: handler(update), ..defs::calendars_update() },
        Tool { input: z::object([("id", id())]), output: calendar(), handler: handler(get), ..defs::calendars_get() },
        Tool {
            input: z::object([(
                "trash",
                z::preprocess(
                    |value, _| match value {
                        Some(Value::String(s)) if s == "true" => Some(Value::Bool(true)),
                        Some(Value::String(s)) if s == "false" => Some(Value::Bool(false)),
                        other => other,
                    },
                    z::boolean(),
                )
                .optional(),
            )]),
            output: z::object([("calendars", z::array(calendar()))]),
            handler: handler(list),
            ..defs::calendars_list()
        },
        Tool { input: z::object([("id", id()), ("name", z::string().trim().min(1).max(200).optional())]), output: calendar(), handler: handler(duplicate), ..defs::calendars_duplicate() },
        Tool { input: z::object([("id", id())]), output: calendar(), handler: handler(remove), ..defs::calendars_delete() },
        Tool { input: z::object([("id", id())]), output: calendar(), handler: handler(restore), ..defs::calendars_restore() },
        Tool {
            input: z::object([
                ("calendarId", id()),
                ("hours", business_hours().nullable().optional()),
                ("bufferBeforeMinutes", z::number().int().nonnegative().max(1_440).optional()),
                ("bufferAfterMinutes", z::number().int().nonnegative().max(1_440).optional()),
                ("noticeMinutes", z::number().int().nonnegative().optional()),
                ("windowDays", z::number().int().positive().max(3_650).optional()),
                ("slotIntervalMinutes", z::number().int().positive().max(1_440).optional()),
            ]),
            output: calendar(),
            handler: handler(availability),
            ..defs::calendars_availability_set()
        },
        {
            let mut tool = Tool {
                input: z::object([("userId", id().optional()), ("resourceId", id().optional()), ("hours", business_hours())]),
                output: schedule(),
                handler: handler(schedules_set),
                ..defs::calendars_schedules_set()
            };
            for need in &mut tool.needs {
                need.when = Some(Arc::new(|input: &Value| input.get("resourceId").is_some()));
            }
            tool
        },
        Tool { input: z::object([("userId", id().optional())]), output: z::object([("schedules", z::array(schedule()))]), handler: handler(schedules_list), ..defs::calendars_schedules_list() },
    ]
}

