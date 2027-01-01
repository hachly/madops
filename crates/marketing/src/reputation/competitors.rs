// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use madops_base::context::{BusinessEventInput, Ctx, OutsideAgain, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ToolError};
use madops_base::kit::usage::{UsageWhere, record_usage};
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, Place, db_of, invalid, place_of, record_tool};
use madops_base::seams::engine::{DueEvent, ScheduledEventInput, cancel_events, due_event, schedule_event, take_due};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, CostEstimate, HeldReservation, Permission, ReserveRequest, RoleAction, Spends, Tool, UndoRule, estimate_at, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::marketing::common::instant;
use crate::metrics::competitor_read;
use crate::objects::{ObjectKind, Remove, Row, change_row, field, id_of, insert_row, iso_or_null, js_number_value, js_slice, log_change, number, obj, principal_of, row_of, rows_of, text};
use crate::outside::{again, answer_of, outside};
use crate::providers::{Net, Thrown, networks};
use crate::reputation::common::not_spam_sql;
use madops_base::record::place_params;

pub static COMPETITORS: ObjectKind = ObjectKind {
    stamped: true,
    ..ObjectKind::new("reputation-competitor", "reputation_competitors", &["name", "city", "provider", "provider_ref", "found_name", "address", "deleted_at"], Remove::Trash)
};

pub const LOOKUP_ITEM: &str = "reputation.competitor-lookup";
const LOOKUP_GUIDE_MICROS: i64 = 0;
pub const MAX_COMPETITORS: usize = 5;
pub const REFRESH_TOOL: &str = "reputation.competitors.refresh";
const REFRESH_KEY: &str = "reputation-competitors";
const WEEK_MS: i64 = 7 * 86_400_000;
const RETRY_MS: i64 = 86_400_000;

fn rating_of(value: Option<&Value>) -> Value {
    match value {
        None | Some(Value::Null) => Value::Null,
        Some(v) => js_number_value(number(v)),
    }
}

fn competitor_out(row: &Row) -> Value {
    json!({
        "id": id_of(row),
        "name": z::value_string(field(row, "name")),
        "city": z::value_string(field(row, "city")),
        "foundName": z::value_string(field(row, "found_name")),
        "address": z::value_string(field(row, "address")),
        "rating": rating_of(row.get("rating")),
        "reviewCount": js_number_value(number(field(row, "review_count"))),
        "readAt": iso_or_null(field(row, "read_at")),
        "note": field(row, "last_error").as_str(),
    })
}

async fn live_competitors(db: &Db, place: &Place, lock: bool) -> Result<Vec<Row>, Error> {
    let sql = format!(
        "SELECT * FROM reputation_competitors WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL ORDER BY created_at, id {}",
        if lock { "FOR UPDATE" } else { "" }
    );
    Ok(rows_of(&db.query(&sql, &place_params(place)).await?))
}

async fn comparison(ctx: &Ctx, db: &Db, place: &Place) -> Result<Value, Error> {
    let own = db
        .query(
            &format!(
                "SELECT round(avg(r.rating)::numeric, 2) AS rating, count(*) AS n FROM reviews r WHERE r.sub_account_id = $1 AND r.account_id = $2 AND r.removed_at IS NULL AND r.deleted_at IS NULL AND {}",
                not_spam_sql("r")
            ),
            &place_params(place),
        )
        .await?
        .first()
        .map(row_of);
    let competitors: Vec<Value> = live_competitors(db, place, false).await?.iter().map(competitor_out).collect();
    Ok(json!({
        "own": {
            "rating": rating_of(own.as_ref().and_then(|o| o.get("rating"))),
            "reviewCount": js_number_value(own.as_ref().map_or(0.0, |o| number(o.get("n").filter(|n| !n.is_null()).unwrap_or(&json!(0))))),
        },
        "competitors": competitors,
        "available": listings_of(ctx).await?.is_some(),
    }))
}

async fn live_count(db: &Db, place: &Place) -> Result<f64, Error> {
    let live = db.query("SELECT count(*) AS n FROM reputation_competitors WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL", &place_params(place)).await?.first().map(row_of);
    Ok(live.map_or(0.0, |l| number(field(&l, "n"))))
}

pub async fn plan_refresh(db: &Db, place: &Place, now_ms: i64, at: Option<i64>) -> Result<(), Error> {
    let at = at.unwrap_or(now_ms + WEEK_MS);
    if live_count(db, place).await? > 0.0 {
        schedule_event(db, &ScheduledEventInput { data: Some(serde_json::Map::new()), now: Some(now_ms), tool: Some(REFRESH_TOOL.into()), ..ScheduledEventInput::new(REFRESH_KEY, "reputation.competitors.refresh-due", at) }).await?;
    } else {
        cancel_events(db, REFRESH_KEY).await?;
    }
    Ok(())
}

pub async fn replan_after_undo(db: &Db, place: &Place, was: Option<&Row>, row: Option<&Row>, now_ms: i64) -> Result<(), Error> {
    let (Some(row), Some(was)) = (row, was) else { return Ok(()) };
    if field(row, "deleted_at").is_null() == field(was, "deleted_at").is_null() {
        return Ok(());
    }
    let count = live_count(db, place).await?;
    if count == 0.0 || (count == 1.0 && field(row, "deleted_at").is_null()) {
        plan_refresh(db, place, now_ms, None).await?;
    }
    Ok(())
}

async fn keep_reading(ctx: &Ctx, db: &Db, place: &Place, id: &str, listing: &Value, now_ms: i64) -> Result<Option<Row>, Error> {
    let rating = if listing["rating"].is_null() { Param::Null } else { Param::from(number(&listing["rating"]).max(0.0).min(5.0)) };
    let count = (number(&listing["reviewCount"]) + 0.5).floor().max(0.0);
    let mut params = place_params(place);
    params.extend([Param::from(id), rating, Param::from(count), Param::from(madops_base::json::iso_ms(now_ms))]);
    let row = db
        .query(
            "UPDATE reputation_competitors SET rating = $4, review_count = $5, read_at = $6, last_error = NULL, updated_at = now()
      WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING *",
            &params,
        )
        .await?
        .first()
        .map(row_of);
    if let Some(row) = &row {
        ctx.activity.event(competitor_read(row));
    }
    Ok(row)
}

async fn note_missed(db: &Db, place: &Place, ids: &[String], why: &str) -> Result<(), Error> {
    if ids.is_empty() {
        return Ok(());
    }
    let mut params = place_params(place);
    params.extend([Param::array(ids), Param::from(js_slice(why, 0, Some(1_000)))]);
    db.query("UPDATE reputation_competitors SET last_error = $4, updated_at = now() WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])", &params).await?;
    Ok(())
}

fn same_text(a: &Value, b: &str) -> bool {
    madops_base::shared::js::to_lower(madops_base::z::js_trim(&z::value_string(a))) == madops_base::shared::js::to_lower(madops_base::z::js_trim(b))
}

async fn listings_of(ctx: &Ctx) -> Result<Option<Net>, Error> {
    Ok(networks(ctx).listings.offered().await?.into_iter().next())
}

fn add_count(input: &Value) -> usize {
    input.get("add").and_then(Value::as_array).map_or(0, Vec::len)
}

fn update_spends() -> Spends {
    Spends {
        estimate: Arc::new(|input: &Value, price| {
            let n = add_count(input);
            estimate_at(price, &[(LOOKUP_ITEM, n as f64)], CostEstimate { amount_micros: LOOKUP_GUIDE_MICROS * n as i64, currency: "USD".into(), description: format!("Looking up {n} businesses") })
        }),
        reserve: Some(Arc::new(|input: &Value| {
            let n = add_count(input);
            (n > 0).then(|| ReserveRequest { item: LOOKUP_ITEM.into(), units: n as f64, sub_account_id: None, hold_days: None })
        })),
        when_refused: None,
        named: None,
    }
}

fn too_many(staying: usize) -> Error {
    invalid("add", format!("At most {MAX_COMPETITORS} competitors are compared, and {staying} already are: remove one first.")).into()
}

async fn competitors_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let now_ms = ctx.now();
    let live = live_competitors(db_of(&ctx)?, &place, false).await?;
    let had_any = !live.is_empty();
    let removing: Vec<String> = input.get("remove").map(crate::objects::str_list).unwrap_or_default();
    let removing_set: HashSet<String> = removing.iter().cloned().collect();
    let mut seen = HashSet::new();
    for id in &removing {
        if !seen.insert(id.clone()) {
            continue;
        }
        if !live.iter().any(|c| &id_of(c) == id) {
            return Err(ToolError::not_found("Not found.").with_field("remove", "Not found.").into());
        }
    }
    let mut staying: Vec<Row> = live.iter().filter(|c| !removing_set.contains(&id_of(c))).cloned().collect();
    let mut asked: Vec<(String, String, usize)> = Vec::new();
    for (index, w) in input.get("add").and_then(Value::as_array).cloned().unwrap_or_default().iter().enumerate() {
        let (name, city) = (text(&w["name"]), text(&w["city"]));
        if staying.iter().any(|c| same_text(field(c, "name"), &name) && same_text(field(c, "city"), &city)) {
            continue;
        }
        if asked.iter().any(|(n, c, _)| same_text(&json!(n), &name) && same_text(&json!(c), &city)) {
            continue;
        }
        asked.push((name, city, index));
    }
    if staying.len() + asked.len() > MAX_COMPETITORS {
        return Err(too_many(staying.len()));
    }
    let provider = if asked.is_empty() {
        None
    } else {
        match listings_of(&ctx).await? {
            None => return Err(invalid("add", "No data provider of business listings is set up here, so competitors cannot be looked up.").into()),
            Some(provider) => Some(provider),
        }
    };
    let found: Vec<(String, String, Value)> = match &provider {
        None => Vec::new(),
        Some(provider) => {
            let (net, wanted) = (provider.clone(), asked.clone());
            let got = outside(&ctx, again(OutsideAgain::Reads), move || async move {
                let mut out = Vec::new();
                for (name, city, index) in &wanted {
                    let answer = net.call("find", vec![json!(name), json!(city)]).await.map_err(Error::from)?;
                    if answer["ok"].as_bool() != Some(true) {
                        return Err(invalid(&format!("add.{index}"), format!("The data provider could not look it up: {}", text(&answer["reason"]))).into());
                    }
                    if answer["listing"].is_null() {
                        let words = format!("No business named \"{name}\" was found in {city}.");
                        return Err(ToolError::not_found(words.clone()).with_field(format!("add.{index}"), words).into());
                    }
                    out.push(json!({ "name": name, "city": city, "listing": answer["listing"] }));
                }
                Ok(Value::Array(out))
            })
            .await?;
            got.as_array().cloned().unwrap_or_default().iter().map(|f| (text(&f["name"]), text(&f["city"]), f["listing"].clone())).collect()
        }
    };
    let db = db_of(&ctx)?;
    let now = live_competitors(db, &place, true).await?;
    staying = now.iter().filter(|c| !removing_set.contains(&id_of(c))).cloned().collect();
    let fresh = found.iter().filter(|(name, city, _)| !staying.iter().any(|c| same_text(field(c, "name"), name) && same_text(field(c, "city"), city))).count();
    if staying.len() + fresh > MAX_COMPETITORS {
        return Err(too_many(staying.len()));
    }
    let mut changed = false;
    for row in &now {
        if removing_set.contains(&id_of(row)) {
            changed = change_row(&ctx, db, &place, &COMPETITORS, row, &obj(vec![("deleted_at", json!(madops_base::json::iso_ms(now_ms)))]), false).await?.1 || changed;
        }
    }
    for (name, city, listing) in &found {
        if staying.iter().any(|c| same_text(field(c, "name"), name) && same_text(field(c, "city"), city)) {
            continue;
        }
        let Some(provider) = &provider else { continue };
        let listing_ref = text(&listing["ref"]);
        if staying.iter().any(|c| z::value_string(field(c, "provider")) == provider.name() && z::value_string(field(c, "provider_ref")) == listing_ref) {
            continue;
        }
        let row = insert_row(
            db,
            &place,
            &COMPETITORS,
            &obj(vec![
                ("id", json!(madops_base::ids::new_id())),
                ("name", json!(name)),
                ("city", json!(city)),
                ("provider", json!(provider.name())),
                ("provider_ref", json!(js_slice(&listing_ref, 0, Some(500)))),
                ("found_name", json!(js_slice(&text(&listing["name"]), 0, Some(500)))),
                ("address", json!(js_slice(&text(&listing["address"]), 0, Some(1_000)))),
                ("added_by", json!(principal_of(&ctx))),
            ]),
        )
        .await?;
        staying.push(row.clone());
        changed = true;
        log_change(&ctx, &COMPETITORS, None, &row);
        keep_reading(&ctx, db, &place, &id_of(&row), listing, now_ms).await?;
    }
    if found.is_empty() && !changed {
        return Ok(kept(&ctx, comparison(&ctx, db, &place).await?));
    }
    let held = match &ctx.reservation {
        Some(HeldReservation::Reserved { id, .. }) => Some(id.clone()),
        _ => None,
    };
    if !found.is_empty() || held.is_some() {
        let mut usage = json!({ "key": format!("marketing:competitor-lookup:{}", madops_base::ids::new_id()), "item": LOOKUP_ITEM, "quantity": found.len() });
        if let Some(id) = held {
            usage["reservationId"] = json!(id);
        }
        record_usage(&ctx.activity, &usage, UsageWhere::default())?;
    }
    if !had_any || staying.is_empty() {
        plan_refresh(db, &place, now_ms, None).await?;
    }
    comparison(&ctx, db, &place).await
}

async fn competitors_list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    comparison(&ctx, db_of(&ctx)?, &place_of(&ctx.tenant)?).await
}

async fn competitors_refresh(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let event: DueEvent = serde_json::from_value(input).map_err(|e| Error::other(e.to_string()))?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let none = json!({ "read": 0, "missed": 0, "blocked": null });
    if !take_due(db, &event.event_id).await? {
        return Ok(kept(&ctx, none));
    }
    let now_ms = ctx.now();
    plan_refresh(db, &place, now_ms, None).await?;
    let live = live_competitors(db, &place, true).await?;
    let listings = listings_of(&ctx).await?;
    let Some(listings) = listings.filter(|_| !live.is_empty()) else {
        return Ok(kept(&ctx, none));
    };
    let ours: Vec<Row> = live.into_iter().filter(|c| z::value_string(field(c, "provider")) == listings.name()).collect();
    let held = if ours.is_empty() { None } else { ctx.services.reserve(ReserveRequest { item: LOOKUP_ITEM.into(), units: ours.len() as f64, sub_account_id: None, hold_days: None }).await? };
    if let Some(HeldReservation::Refused { reason, message, .. }) = &held {
        note_missed(db, &place, &ours.iter().map(id_of).collect::<Vec<_>>(), message).await?;
        ctx.activity.event(BusinessEventInput::new("reputation.competitors.refresh-blocked", obj(vec![("reason", json!(reason)), ("competitors", json!(ours.len()))])));
        plan_refresh(db, &place, now_ms, Some(now_ms + RETRY_MS)).await?;
        return Ok(json!({ "read": 0, "missed": ours.len(), "blocked": reason }));
    }
    let asks: Vec<(String, String)> = ours.iter().map(|c| (id_of(c), z::value_string(field(c, "provider_ref")))).collect();
    let net = listings.clone();
    let answers = outside(&ctx, again(OutsideAgain::Reads), move || async move {
        let mut out = serde_json::Map::new();
        for (id, provider_ref) in &asks {
            let answer = answer_of(async { net.call("read", vec![json!(provider_ref)]).await.map_err(Thrown::from) }).await.value();
            out.insert(id.clone(), answer);
        }
        Ok(Value::Object(out))
    })
    .await?;
    let answers: HashMap<String, Value> = answers.as_object().cloned().unwrap_or_default().into_iter().collect();
    let tx = db_of(&ctx)?;
    let mut read = 0;
    let mut missed = 0;
    for competitor in &ours {
        let answer = answers.get(&id_of(competitor)).cloned().unwrap_or_else(|| json!({ "ok": false, "reason": "It was not read." }));
        if answer["ok"].as_bool() == Some(true) && !answer["listing"].is_null() {
            keep_reading(&ctx, tx, &place, &id_of(competitor), &answer["listing"], now_ms).await?;
            read += 1;
        } else {
            let why = if answer["ok"].as_bool() == Some(true) {
                "The data provider no longer lists this business; its last figures stay.".to_owned()
            } else {
                format!("The data provider could not read it: {}", text(&answer["reason"]))
            };
            note_missed(tx, &place, &[id_of(competitor)], &why).await?;
            missed += 1;
        }
    }
    let mut usage = json!({ "key": format!("marketing:competitor-refresh:{}", event.event_id), "item": LOOKUP_ITEM, "quantity": read });
    if let Some(HeldReservation::Reserved { id, .. }) = &held {
        usage["reservationId"] = json!(id);
    }
    record_usage(&ctx.activity, &usage, UsageWhere::default())?;
    Ok(json!({ "read": read, "missed": missed, "blocked": null }))
}

pub fn competitor_tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "reputation.competitors.update",
            title: "Choose competitors to compare with",
            description: "Adds competitors by name and city, or removes them by id, up to 5 at a time. A data provider finds each new one and reads its public rating and review count, shown beside the Sub-account's own (and over time through metrics.query: reputation.competitor-rating and reputation.competitor-review-count, filtered by competitorId). Each lookup is charged to the Wallet; a business the provider cannot find is refused as not found and costs nothing. Figures are read again every week, charged the same way. With nothing to add or remove it answers the comparison as it stands.",
            input: z::object([("add", z::array(z::object([("name", z::string().trim().min(1).max(200)), ("city", z::string().trim().min(1).max(200))])).max(5).message("At most 5 competitors are compared.").optional()), ("remove", z::array(ID.clone()).max(5).optional().describe("Competitors to stop comparing with, by id."))]),
            output: z::object([("own", z::object([("rating", z::number().nullable()), ("reviewCount", z::number().int())]).describe("The Sub-account's own rating and count over its live reviews.")), ("competitors", z::array(z::object([("id", ID.clone()), ("name", z::string().describe("The name asked for.")), ("city", z::string()), ("foundName", z::string().describe("The business as the data provider lists it.")), ("address", z::string()), ("rating", z::number().nullable().describe("Its public rating, 0 to 5; null when it has none yet.")), ("reviewCount", z::number().int()), ("readAt", instant().nullable().describe("When its figures were last read.")), ("note", z::string().nullable().describe("Why its last weekly reading did not happen; null once read."))]))), ("available", z::boolean().describe("False while no data provider is set up here: no competitor can be added."))]),
            tables: vec!["reputation_competitors"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "reputation", action: RoleAction::Edit },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Each Sub-account's own choice of the businesses it competes with.") },
            examples: vec![json!({ "add": [{ "name": "Northwind", "city": "Nice" }] }), json!({  })],
            spends: Some(update_spends()),
            handler: handler(competitors_update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "reputation.competitors.list",
            title: "Compare ratings with competitors",
            description: "The competitors compared with, each with its public rating and review count as last read (weekly), beside the Sub-account's own rating and count over its live reviews. Over time: metrics.query with reputation.competitor-rating or reputation.competitor-review-count filtered by competitorId, beside reputation.average-rating.",
            input: z::object([]),
            output: z::object([("own", z::object([("rating", z::number().nullable()), ("reviewCount", z::number().int())]).describe("The Sub-account's own rating and count over its live reviews.")), ("competitors", z::array(z::object([("id", ID.clone()), ("name", z::string().describe("The name asked for.")), ("city", z::string()), ("foundName", z::string().describe("The business as the data provider lists it.")), ("address", z::string()), ("rating", z::number().nullable().describe("Its public rating, 0 to 5; null when it has none yet.")), ("reviewCount", z::number().int()), ("readAt", instant().nullable().describe("When its figures were last read.")), ("note", z::string().nullable().describe("Why its last weekly reading did not happen; null once read."))]))), ("available", z::boolean().describe("False while no data provider is set up here: no competitor can be added."))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "reputation", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Each Sub-account's own choice of the businesses it competes with.") },
            examples: vec![json!({  })],
            handler: handler(competitors_list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "reputation.competitors.refresh",
            title: "Read competitors' figures again",
            description: "For the platform's timers only: every week each competitor's public rating and review count is read again, each lookup charged to the Wallet. A Wallet or spending cap that cannot cover them keeps the last figures, and Needs attention says how to fund it; it is tried again a day later.",
            input: due_event(),
            output: z::object([("read", z::number().int()), ("missed", z::number().int()), ("blocked", z::string().nullable())]),
            tables: vec!["reputation_competitors"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A reading of public figures stands; the next one replaces it."),
            principals: vec![PrincipalKind::System],
            permission: Permission { module: "reputation", action: RoleAction::Edit },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Each Sub-account's own choice of the businesses it competes with.") },
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": "reputation.competitors.refresh-due", "recordKind": null, "recordId": null, "data": {  }, "activityId": null, "occurredAt": "2027-01-18T10:00:00.000Z" })],
            handler: handler(competitors_refresh),
            ..Tool::default()
        }),
    ]
}
