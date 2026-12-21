// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::context::{BusinessEventInput, Ctx, OutsideAgain, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, ToolError, WaitsFor};
use madops_base::json::same_value;
use madops_base::record::schemas::ID;
use madops_base::record::state::{AfterProvider, RecordUndoTarget, Restored};
use madops_base::record::{Place, db_of, invalid, place_of, record_tool};
use madops_base::seams::Seams;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::agents::hold_outside_agents;
use crate::objects::{ObjectKind, Remove, Row, change_row, field, id_of, insert_row, load_row, obj, row_of, rows_of, utf16_len, version_of};
use crate::outside::{again, outside};
use crate::providers::{Net, WEEKDAYS};
use crate::reputation::common::{SOURCE, Sites, sites_in, sites_of, source_revoked, token_of};

pub static PROFILE: ObjectKind = ObjectKind { stamped: true, ..ObjectKind::new("business-profile", "business_profiles", &["details", "pending_review"], Remove::Values(r#"{"pending_review":false}"#)) };

fn completeness_of(d: &Value) -> (i64, Vec<String>) {
    let unset: Vec<&str> = WEEKDAYS.iter().copied().filter(|day| d["hours"].get(*day).is_none()).collect();
    let filled = |key: &str| d[key].as_str().is_some_and(|v| !madops_base::z::js_trim(v).is_empty());
    let length = |key: &str| d[key].as_array().map_or(0, Vec::len);
    let items: Vec<(f64, String)> = vec![
        (if filled("name") { 1.0 } else { 0.0 }, "Add the business name.".into()),
        (if length("categories") > 0 { 1.0 } else { 0.0 }, "Choose a primary category.".into()),
        (if length("categories") > 1 { 1.0 } else { 0.0 }, "Add more categories that describe the business.".into()),
        ((WEEKDAYS.len() - unset.len()) as f64 / WEEKDAYS.len() as f64, format!("Set opening hours for {}.", unset.join(", "))),
        (if utf16_len(madops_base::z::js_trim(d["description"].as_str().unwrap_or(""))) >= 100 { 1.0 } else { 0.0 }, "Write a description of at least 100 characters.".into()),
        (if filled("phone") { 1.0 } else { 0.0 }, "Add a phone number.".into()),
        (if filled("website") { 1.0 } else { 0.0 }, "Add a website.".into()),
        (if length("photos") >= 3 { 1.0 } else { 0.0 }, "Add at least 3 photos.".into()),
    ];
    let done: f64 = items.iter().map(|(share, _)| share).sum();
    ((done / items.len() as f64 * 100.0 + 0.5).floor() as i64, items.into_iter().filter(|(share, _)| *share < 1.0).map(|(_, words)| words).collect())
}

struct Found {
    source: Row,
    site: Net,
}

async fn profile_source(ctx: &Ctx, db: &Db, place: &Place, sites: &Sites, source_id: Option<&str>, what: &str) -> Result<Found, Error> {
    let candidates = rows_of(
        &db.query(
            "SELECT * FROM review_sources WHERE sub_account_id = $1 AND account_id = $2 AND status <> 'disconnected' AND ($3::uuid IS NULL OR id = $3) ORDER BY connected_at, id",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), source_id.map_or(Param::Null, Param::from)],
        )
        .await?,
    );
    for source in candidates.iter() {
        let Some(site) = sites.get(&z::value_string(field(source, "site"))) else { continue };
        if !site.has("profile.get") {
            continue;
        }
        hold_outside_agents(ctx, &site.label(), site.bool_fact("closedToOutsideAgents"), field(source, "own_credentials").as_bool() == Some(true), Some(what))?;
        return Ok(Found { source: source.clone(), site: site.clone() });
    }
    if source_id.is_some() {
        if candidates.is_empty() {
            return Err(ToolError::not_found("Not found.").with_field("sourceId", "Not found.").into());
        }
        return Err(invalid("sourceId", "That review site keeps no business profile to edit.").into());
    }
    Err(invalid("sourceId", "No business profile is connected; connect one in Reputation first.").into())
}

fn refused(source: &Row, answer: &Value, call: Option<(&Ctx, &Place, &Sites)>) -> Error {
    let reason = z::value_string(&answer["reason"]);
    if answer.get("revoked").is_some_and(|r| r == &json!(true)) {
        if let Some((ctx, place, sites)) = call {
            source_revoked(ctx, place, sites, source, &reason);
        }
        let mut error = ToolError::new(ErrorCode::InvalidInput, format!("{} took back our access: {reason} An Admin must connect it again.", z::value_string(field(source, "name")))).with_field("sourceId", reason.clone());
        error.waits_for = Some(WaitsFor { kind: "review-source".into(), id: id_of(source) });
        return error.into();
    }
    invalid("sourceId", format!("The provider refused: {reason}")).into()
}

fn profile_out(found: &Found, details: &Value, pending_review: &Value) -> Value {
    let (completeness, suggestions) = completeness_of(details);
    json!({
        "sourceId": id_of(&found.source),
        "site": found.site.name(),
        "siteLabel": found.site.label(),
        "details": details,
        "pendingReview": pending_review,
        "completeness": completeness,
        "suggestions": suggestions,
    })
}

fn change_asked(input: &Value, before: &Value) -> Map<String, Value> {
    let mut change = Map::new();
    let given = |key: &str| input.get(key);
    if let Some(name) = given("name")
        && name != &before["name"]
    {
        change.insert("name".into(), name.clone());
    }
    if let Some(categories) = given("categories")
        && !same_value(categories, &before["categories"])
    {
        change.insert("categories".into(), categories.clone());
    }
    if let Some(asked) = given("hours") {
        let mut hours = before["hours"].as_object().cloned().unwrap_or_default();
        for day in WEEKDAYS {
            if let Some(spans) = asked.get(day) {
                hours.insert(day.into(), spans.clone());
            }
        }
        let hours = Value::Object(hours);
        if !same_value(&hours, &before["hours"]) {
            change.insert("hours".into(), hours);
        }
    }
    if let Some(special) = given("specialHours")
        && !same_value(special, &before["specialHours"])
    {
        change.insert("specialHours".into(), special.clone());
    }
    for key in ["description", "phone", "website"] {
        if let Some(value) = given(key)
            && value != &before[key]
        {
            change.insert(key.into(), value.clone());
        }
    }
    change
}

pub struct ProfileUndo {
    pub seams: Seams,
}

async fn keep_details(db: &Db, place: &Place, id: &str, details: &Value, pending_review: bool) -> Result<Row, Error> {
    let found = db
        .query(
            "UPDATE business_profiles SET details = $4::jsonb, pending_review = $5, updated_at = now(), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING *",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(id), Param::json(details), Param::from(pending_review)],
        )
        .await?;
    found.first().map(row_of).ok_or_else(|| invalid("id", "Its business profile is no longer kept here.").into())
}

#[async_trait]
impl RecordUndoTarget for ProfileUndo {
    fn right(&self) -> Option<(String, RoleAction)> {
        Some(("reputation".into(), RoleAction::ManageSettings))
    }

    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        Ok(load_row(db, place, &PROFILE, record_id, true).await?.map(|r| version_of(&r)))
    }

    async fn may_undo(&self, ctx: &Ctx, place: &Place, record_id: &str) -> Result<(), Error> {
        let sites = sites_in(&self.seams).await?;
        let source = load_row(db_of(ctx)?, place, &SOURCE, record_id, false).await?;
        if let Some(source) = source
            && let Some(site) = sites.get(&z::value_string(field(&source, "site")))
        {
            hold_outside_agents(ctx, &site.label(), site.bool_fact("closedToOutsideAgents"), field(&source, "own_credentials").as_bool() == Some(true), Some("its business profile"))?;
        }
        Ok(())
    }

    async fn provider(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _ctx: Option<&Ctx>) -> Result<Option<AfterProvider>, Error> {
        let sites = sites_in(&self.seams).await?;
        let source = load_row(db, place, &SOURCE, record_id, false).await?;
        let port = source.as_ref().and_then(|s| sites.get(&z::value_string(field(s, "site")))).filter(|s| s.has("profile.get")).cloned();
        let (Some(source), Some(port)) = (source, port) else {
            return Err(invalid("id", "Its business profile is no longer connected, so nothing can be sent back.").into());
        };
        let Some(was) = state.get("details").filter(|d| !d.is_null()).cloned() else {
            return Err(invalid("id", "There is no earlier version to send back.").into());
        };
        let token = token_of(db, &source).await?;
        let ref_ = z::value_string(field(&source, "external_ref"));
        let Some(current) = load_row(db, place, &PROFILE, record_id, false).await? else {
            return Err(invalid("id", "There is no saved version to undo.").into());
        };
        let after = field(&current, "details").clone();
        let mut change = change_asked(&was, &after);
        if !same_value(&was["hours"], &after["hours"]) {
            change.insert("hours".into(), was["hours"].clone());
        }
        Ok(Some(Box::new(move || {
            Box::pin(async move {
                let answer = port.call("profile.update", vec![json!(token), json!(ref_), Value::Object(change)]).await.map_err(Error::from)?;
                if answer["ok"].as_bool() != Some(true) {
                    return Err(refused(&source, &answer, None));
                }
                Ok(())
            })
        })))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let Some(was) = state.get("details").filter(|d| !d.is_null()) else {
            return Err(invalid("id", "There is no earlier version to send back.").into());
        };
        let row = keep_details(db, place, record_id, was, state.get("pending_review") == Some(&json!(true))).await?;
        Ok(Restored { version: version_of(&row), also_changed: None, put: None })
    }

    fn has_provider(&self) -> bool {
        true
    }
}

async fn business_profile_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let sites = sites_of(&ctx).await?;
    let found = profile_source(&ctx, db, &place, &sites, input.get("sourceId").and_then(Value::as_str), "its business profile").await?;
    let token = token_of(db, &found.source).await?;
    let ref_ = z::value_string(field(&found.source, "external_ref"));
    let port = found.site.clone();
    let answer = outside(&ctx, again(OutsideAgain::Reads), move || async move { port.call("profile.get", vec![json!(token), json!(ref_)]).await.map_err(Error::from) }).await?;
    if answer["ok"].as_bool() != Some(true) {
        return Err(refused(&found.source, &answer, Some((&ctx, &place, &sites))));
    }
    Ok(profile_out(&found, &answer["details"], &answer["pendingReview"]))
}

async fn business_profile_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let sites = sites_of(&ctx).await?;
    let found = profile_source(&ctx, db, &place, &sites, input.get("sourceId").and_then(Value::as_str), "its business profile").await?;
    let token = token_of(db, &found.source).await?;
    let ref_ = z::value_string(field(&found.source, "external_ref"));
    let port = found.site.clone();
    let asked_input = input.clone();
    let asked = outside(&ctx, again(OutsideAgain::ChecksFirst), move || async move {
        let now = port.call("profile.get", vec![json!(token), json!(ref_)]).await.map_err(Error::from)?;
        if now["ok"].as_bool() != Some(true) {
            return Ok(json!({ "now": now, "change": {}, "answer": null }));
        }
        let change = change_asked(&asked_input, &now["details"]);
        if change.is_empty() {
            return Ok(json!({ "now": now, "change": change, "answer": null }));
        }
        let answer = port.call("profile.update", vec![json!(token), json!(ref_), Value::Object(change.clone())]).await.map_err(Error::from)?;
        Ok(json!({ "now": now, "change": change, "answer": answer }))
    })
    .await?;
    let now = &asked["now"];
    if now["ok"].as_bool() != Some(true) {
        return Err(refused(&found.source, now, Some((&ctx, &place, &sites))));
    }
    let before = &now["details"];
    let answer = &asked["answer"];
    if answer.is_null() {
        return Ok(kept(&ctx, profile_out(&found, before, &now["pendingReview"])));
    }
    if answer["ok"].as_bool() != Some(true) {
        return Err(refused(&found.source, answer, Some((&ctx, &place, &sites))));
    }
    let tx = db_of(&ctx)?;
    let source_id = id_of(&found.source);
    let kept0 = match load_row(tx, &place, &PROFILE, &source_id, true).await? {
        Some(row) => row,
        None => insert_row(tx, &place, &PROFILE, &obj(vec![("id", json!(source_id)), ("details", before.clone()), ("pending_review", now["pendingReview"].clone())])).await?,
    };
    let prior = if same_value(field(&kept0, "details"), before) { kept0 } else { keep_details(tx, &place, &source_id, before, now["pendingReview"] == json!(true)).await? };
    change_row(&ctx, tx, &place, &PROFILE, &prior, &obj(vec![("details", answer["details"].clone()), ("pending_review", answer["pendingReview"].clone())]), false).await?;
    let fields: Vec<String> = asked["change"].as_object().map(|c| c.keys().cloned().collect()).unwrap_or_default();
    ctx.activity.event(BusinessEventInput::new("reputation.business-profile.updated", obj(vec![("sourceId", json!(source_id)), ("fields", json!(fields)), ("pendingReview", answer["pendingReview"].clone())])));
    Ok(profile_out(&found, &answer["details"], &answer["pendingReview"]))
}

pub fn profile_tools() -> Vec<Tool> {
    vec![
        // business-profile.get
        record_tool(Tool {
            name: "business-profile.get",
            title: "See the business profile",
            description: "The connected business profile's details as its provider shows them: name, categories, hours, special hours, description, phone, website and photos, with a completeness score and suggestions, and whether a change waits for the provider's review. Closed to outside agents unless the customer connected its own developer credentials.",
            input: z::object([("sourceId", ID.clone().optional().describe("Which connected business profile; the first one when absent."))]),
            output: z::object([("sourceId", ID.clone()), ("site", z::string()), ("siteLabel", z::string()), ("details", z::object([("name", z::string()), ("categories", z::array(z::string()).describe("The primary category first.")), ("hours", z::object([("monday", z::array(z::object([("opens", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closes", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closeDay", z::enumeration(&["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"]).optional())])).optional()), ("tuesday", z::array(z::object([("opens", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closes", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closeDay", z::enumeration(&["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"]).optional())])).optional()), ("wednesday", z::array(z::object([("opens", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closes", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closeDay", z::enumeration(&["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"]).optional())])).optional()), ("thursday", z::array(z::object([("opens", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closes", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closeDay", z::enumeration(&["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"]).optional())])).optional()), ("friday", z::array(z::object([("opens", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closes", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closeDay", z::enumeration(&["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"]).optional())])).optional()), ("saturday", z::array(z::object([("opens", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closes", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closeDay", z::enumeration(&["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"]).optional())])).optional()), ("sunday", z::array(z::object([("opens", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closes", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closeDay", z::enumeration(&["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"]).optional())])).optional())]).describe("Each day's opening spans; a day left out has none set, an empty list is closed.")), ("specialHours", z::array(z::object([("date", z::bounded_local_date()), ("spans", z::array(z::object([("opens", z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00."))), ("closes", z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")))])).max(4).describe("Empty: closed that day."))]))), ("description", z::string()), ("phone", z::string().nullable()), ("website", z::string().nullable()), ("photos", z::array(z::object([("url", z::string()), ("kind", z::string())])))])), ("pendingReview", z::boolean().describe("A change waits for the provider's review before it shows publicly.")), ("completeness", z::number().int().describe("0 to 100: how much of what customers look for the profile holds.")), ("suggestions", z::array(z::string()))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "reputation", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Each business's own public profile, kept at its provider.") },
            examples: vec![json!({  })],
            handler: handler(business_profile_get),
            ..Tool::default()
        }),
        // business-profile.update
        record_tool(Tool {
            name: "business-profile.update",
            title: "Edit the business profile",
            description: "Changes the connected business profile's name, categories, hours (by day: the days given replace theirs, an empty list closes a day), special hours, description, phone or website, and sends the change to the provider, which may hold it for its review. A change the provider refuses is refused with its reason, and nothing changes here. Logged with before and after; undo sends the earlier details back. Closed to outside agents unless the customer connected its own developer credentials.",
            input: z::object([("sourceId", ID.clone().optional().describe("Which connected business profile; the first one when absent.")), ("name", z::string().trim().min(1).max(200).optional()), ("categories", z::array(z::string().trim().min(1).max(100)).min(1).max(10).optional().describe("The primary category first.")), ("hours", z::object([("monday", z::array(z::object([("opens", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closes", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closeDay", z::enumeration(&["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"]).optional())])).optional()), ("tuesday", z::array(z::object([("opens", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closes", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closeDay", z::enumeration(&["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"]).optional())])).optional()), ("wednesday", z::array(z::object([("opens", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closes", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closeDay", z::enumeration(&["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"]).optional())])).optional()), ("thursday", z::array(z::object([("opens", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closes", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closeDay", z::enumeration(&["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"]).optional())])).optional()), ("friday", z::array(z::object([("opens", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closes", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closeDay", z::enumeration(&["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"]).optional())])).optional()), ("saturday", z::array(z::object([("opens", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closes", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closeDay", z::enumeration(&["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"]).optional())])).optional()), ("sunday", z::array(z::object([("opens", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closes", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closeDay", z::enumeration(&["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"]).optional())])).optional())]).optional()), ("specialHours", z::array(z::object([("date", z::bounded_local_date()), ("spans", z::array(z::object([("opens", z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00."))), ("closes", z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")))])).max(4).describe("Empty: closed that day."))])).max(100).optional().describe("Replaces the special hours.")), ("description", z::string().max(750).optional()), ("phone", z::string().trim().max(40).nullable().optional()), ("website", z::url().max(2000).nullable().optional())]),
            output: z::object([("sourceId", ID.clone()), ("site", z::string()), ("siteLabel", z::string()), ("details", z::object([("name", z::string()), ("categories", z::array(z::string()).describe("The primary category first.")), ("hours", z::object([("monday", z::array(z::object([("opens", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closes", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closeDay", z::enumeration(&["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"]).optional())])).optional()), ("tuesday", z::array(z::object([("opens", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closes", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closeDay", z::enumeration(&["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"]).optional())])).optional()), ("wednesday", z::array(z::object([("opens", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closes", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closeDay", z::enumeration(&["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"]).optional())])).optional()), ("thursday", z::array(z::object([("opens", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closes", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closeDay", z::enumeration(&["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"]).optional())])).optional()), ("friday", z::array(z::object([("opens", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closes", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closeDay", z::enumeration(&["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"]).optional())])).optional()), ("saturday", z::array(z::object([("opens", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closes", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closeDay", z::enumeration(&["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"]).optional())])).optional()), ("sunday", z::array(z::object([("opens", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closes", z::union(vec![z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")), z::literal(json!("24:00"))])), ("closeDay", z::enumeration(&["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"]).optional())])).optional())]).describe("Each day's opening spans; a day left out has none set, an empty list is closed.")), ("specialHours", z::array(z::object([("date", z::bounded_local_date()), ("spans", z::array(z::object([("opens", z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00."))), ("closes", z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM, such as 09:00.")))])).max(4).describe("Empty: closed that day."))]))), ("description", z::string()), ("phone", z::string().nullable()), ("website", z::string().nullable()), ("photos", z::array(z::object([("url", z::string()), ("kind", z::string())])))])), ("pendingReview", z::boolean().describe("A change waits for the provider's review before it shows publicly.")), ("completeness", z::number().int().describe("0 to 100: how much of what customers look for the profile holds.")), ("suggestions", z::array(z::string()))]),
            tables: vec!["business_profiles"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "reputation", action: RoleAction::ManageSettings },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Each business's own public profile, kept at its provider.") },
            examples: vec![json!({ "hours": { "monday": [{ "opens": "09:00", "closes": "17:00" }] } })],
            handler: handler(business_profile_update),
            ..Tool::default()
        }),
    ]
}
