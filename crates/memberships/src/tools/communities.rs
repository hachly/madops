// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;

use madops_base::context::{Ctx, NestedCallOptions, kept};
use madops_base::db::Db;
use madops_base::error::{Error, ToolError};
use madops_base::event_jobs::event_job_input;
use madops_base::js::{js_keys, truthy};
use madops_base::json::same_value;
use madops_base::kit::setup_problem;
use madops_base::record::access::{reads_contacts, require_staff};
use madops_base::record::country::place_language;
use madops_base::record::kinds::standard_values;
use madops_base::record::util::acting_user;
use madops_base::record::{EXAMPLE_ID, Place, db_of, forbidden, hold_records, invalid, json_object, not_found, one, place_of, record_tool, text};
use madops_base::seams::engine::{ScheduledEventInput, due_event, schedule_event, take_due};
use madops_base::shared::form_fields::{FormField, answer_problems};
use madops_base::shared::words;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, RoleAction, TakesAway, Tool, UndoBy, UndoRule, WhenPaused, handler};
use madops_base::z;
use madops_base::z::Schema;
use serde_json::{Map, Value, json};

use super::common::{ID, MEMBER, held_contacts, instant, name_of, require_contacts, visible_contacts};
use super::covers::{cover_input, cover_out};
use super::dms::welcome;
use super::entitlements::{ENTITLEMENT_GRANTED, PAYMENT_READ, payments_running};
use super::events::{live_now, live_now_schema};
use super::portal::{business_name, member_part};
use crate::access::{member_here, offer_items, opened_for, opens};
use crate::community::{
    GroupMemberRow, GroupWrite, MAX_JOIN_QUESTIONS, answer_rows, asked_questions, channel_data, channel_listed_to, channel_open_to, channels_of, community_data, default_channel, default_community, group_member, group_members,
    in_group, in_group_now, join_question, join_question_out, join_question_problems, join_questions, joined_as, log_group_member, members_in, put_group_member, raise_channel_access, require_may_transfer, rule, step,
};
use crate::members::{contact_name, is_member, live_member, member_row};
use crate::points::{Moment, award_by_rule};
use crate::portal::{PORTAL_URL_CALLS, portal_action, portal_of_place, portal_url};
use crate::store::{Find, ListOptions, NewObject, ObjectPatch, ObjectRow, config_copy, find_object, get_object, insert_object, list_objects, log_object, member_data, patch_holds, update_object};
use crate::util::{event, iso_value, unique, with};
use crate::store::permission;

pub const GROUPS_ADMIT: &str = "memberships.communities.admit";
const JOIN_TOLD: &str = "memberships.join-request.told";
const JOIN_TELL_TOOL: &str = "memberships.join-requests.tell";
pub const JOIN_REQUESTED: &str = "memberships.join-request.made";
const GROUPS_PURPOSE: &str = "informational:portal-groups";
pub const GROUP_JOINED: &str = "memberships.group.joined";
pub const JOIN_DECLINED: &str = "memberships.join-request.declined";

const POLICIES: [&str; 3] = ["invite", "request", "open"];
const CHANNEL_KINDS: [&str; 3] = ["open", "private", "announcement"];

fn channel_out_schema() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("communityId", ID.clone()),
        ("name", z::string()),
        ("description", z::string()),
        ("kind", z::enumeration(&CHANNEL_KINDS)),
        ("premium", z::boolean()),
        ("memberIds", z::array(ID.clone())),
        ("position", z::number().int()),
    ])
}

fn channel_access_out() -> Schema {
    z::object([("channelId", ID.clone()), ("groupId", ID.clone()), ("contactId", ID.clone()), ("hasAccess", z::boolean()), ("message", z::string())])
}

pub fn community_out_schema() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("name", z::string()),
        ("description", z::string()),
        ("coverUrl", cover_out()),
        ("joinPolicy", z::enumeration(&POLICIES)),
        ("questions", z::array(z::string())),
        ("fields", z::array(join_question_out())),
        ("listed", z::boolean()),
        ("allowDms", z::boolean()),
        ("terms", z::string()),
        ("ownerId", ID.clone().nullable()),
        ("hostIds", z::array(ID.clone())),
        ("mature", z::boolean()),
        ("rules", z::array(rule())),
        ("welcome", z::object([("on", z::boolean()), ("message", z::string()), ("hostId", ID.clone().nullable()), ("steps", z::array(step()))])),
        ("channels", z::array(channel_out_schema())),
        ("version", z::number().int()),
    ])
}

pub fn channel_out(c: &ObjectRow) -> Value {
    let d = channel_data(c);
    json!({
        "id": c.id,
        "communityId": c.parent_id.clone().unwrap_or_default(),
        "name": c.name,
        "description": d["description"],
        "kind": d["kind"],
        "premium": d["premium"],
        "memberIds": d["memberIds"],
        "position": c.position,
    })
}

pub async fn community_out(db: &Db, place: &Place, c: &ObjectRow) -> Result<Value, Error> {
    let d = community_data(c);
    let fields = join_questions(d.get("questions"));
    let channels: Vec<Value> = channels_of(db, place, &c.id).await?.iter().map(channel_out).collect();
    Ok(json!({
        "id": c.id,
        "name": c.name,
        "description": d["description"],
        "coverUrl": d["coverUrl"],
        "joinPolicy": d["joinPolicy"],
        "questions": fields.iter().map(|q| q["label"].clone()).collect::<Vec<_>>(),
        "fields": fields,
        "listed": d["listed"],
        "allowDms": d["allowDms"],
        "terms": d["terms"],
        "ownerId": d["ownerId"],
        "hostIds": d["hostIds"],
        "mature": d["mature"],
        "rules": d["rules"],
        "welcome": d["welcome"],
        "channels": channels,
        "version": c.version,
    }))
}

fn name_taken(name: &str) -> ToolError {
    invalid("name", &format!("\"{name}\" is taken: another community in this portal has that name. Pick another."))
}

async fn name_free(db: &Db, place: &Place, name: &str, except: Option<&str>) -> Result<(), Error> {
    let clash = one(
        db,
        "SELECT id FROM membership_objects WHERE sub_account_id = $1 AND account_id = $2 AND kind = 'community' AND deleted_at IS NULL AND lower(name) = lower($3) AND id IS DISTINCT FROM $4",
        &[text(&place.sub_account_id), text(&place.account_id), text(name), except.map_or(madops_base::db::Param::Null, text)],
    )
    .await?;
    if clash.is_some() {
        return Err(name_taken(name).into());
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn join_group(ctx: &Ctx, db: &Db, place: &Place, community: &ObjectRow, contact_id: &str, before: Option<&GroupMemberRow>, answers: Value, status: &str) -> Result<GroupMemberRow, Error> {
    let at_ms = ctx.now();
    let answers = if answers.as_array().is_some_and(|a| !a.is_empty()) { answers } else { before.map(|b| b.answers.clone()).filter(|a| !a.is_null()).unwrap_or_else(|| json!([])) };
    let after = put_group_member(
        db,
        place,
        at_ms,
        &community.id,
        contact_id,
        GroupWrite {
            status: status.to_owned(),
            answers,
            terms_accepted_at: before.and_then(|b| b.terms_accepted_at),
            joined_at: Some(at_ms),
            left_at: None,
            welcomed_at: before.and_then(|b| b.welcomed_at),
        },
    )
    .await?;
    log_group_member(ctx, before, &after).await?;
    event(ctx, GROUP_JOINED, Some(("contact", contact_id)), json!({ "contactId": contact_id, "groupId": community.id, "communityId": community.id }));
    welcome(ctx, db, place, community, &after).await?;
    award_by_rule(ctx, db, place, contact_id, Moment::GroupJoined(community.id.clone())).await?;
    Ok(after)
}

fn questions_schema() -> Schema {
    z::array(z::union(vec![z::string().trim().min(1).max(500), join_question()])).max(MAX_JOIN_QUESTIONS)
}

fn asked(sent: Option<&Value>, was: &[Value]) -> Result<Vec<Value>, Error> {
    let sent: Vec<Value> = sent.and_then(Value::as_array).cloned().unwrap_or_default();
    let out = asked_questions(&sent, was);
    if let Some((path, message)) = join_question_problems(&out, "questions") {
        return Err(invalid(&path, &message).into());
    }
    Ok(out)
}

fn kept_or(was: &Value, next: Vec<Value>) -> Value {
    if same_value(&Value::Array(join_questions(Some(was))), &Value::Array(next.clone())) { was.clone() } else { Value::Array(next) }
}

fn answer_value() -> Schema {
    z::union(vec![z::string().max(2000), z::array(z::string().max(200)).max(50), z::boolean()])
}

fn answers_by_key(questions: &[Value], given: Option<&Value>, required: bool) -> Result<Map<String, Value>, Error> {
    let mut answers = Map::new();
    match given {
        Some(Value::Array(items)) => {
            for (i, q) in questions.iter().enumerate() {
                if let Some(v) = items.get(i) {
                    answers.insert(q["key"].as_str().unwrap_or("").to_owned(), v.clone());
                }
            }
        }
        Some(Value::Object(map)) => {
            for key in js_keys(map) {
                if !questions.iter().any(|q| q["key"].as_str() == Some(key.as_str())) {
                    return Err(invalid(&format!("answers.{key}"), "This group asks no question with that key: answer its questions by their keys.").into());
                }
                answers.insert(key.clone(), map[key].clone());
            }
        }
        _ => {}
    }
    let fields: Vec<FormField> = questions.iter().filter_map(|q| serde_json::from_value(q.clone()).ok()).collect();
    if let Some(problem) = answer_problems(&fields, &answers, required).into_iter().next() {
        return Err(invalid(&format!("answers.{}", problem.key), &problem.message).into());
    }
    Ok(answers)
}

fn str_list(value: &Value) -> Vec<String> {
    value.as_array().map(|items| items.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let name = name_of(input["name"].as_str().unwrap_or(""), "name")?;
    name_free(db, &place, &name, None).await?;
    let owner = acting_user(&ctx.tenant);
    let data = with(
        &default_community(),
        vec![
            ("description", input.get("description").cloned().unwrap_or_else(|| json!(""))),
            ("coverUrl", input.get("coverUrl").cloned().unwrap_or(Value::Null)),
            ("joinPolicy", input.get("joinPolicy").cloned().unwrap_or_else(|| json!("invite"))),
            ("questions", Value::Array(asked(input.get("questions"), &[])?)),
            ("allowDms", input.get("allowDms").cloned().unwrap_or(Value::Bool(true))),
            ("terms", input.get("terms").cloned().unwrap_or_else(|| json!(""))),
            ("ownerId", json!(owner)),
            ("hostIds", owner.as_ref().map_or_else(|| json!([]), |o| json!([o]))),
        ],
    );
    let community = insert_object(db, &place, ctx.now(), NewObject { name: Some(name), status: Some("live".to_owned()), ..NewObject::new("community", data) }).await?;
    log_object(&ctx, None, &community);
    let general = insert_object(
        db,
        &place,
        ctx.now(),
        NewObject { parent_id: Some(community.id.clone()), name: Some("General".to_owned()), status: Some("live".to_owned()), ..NewObject::new("channel", default_channel()) },
    )
    .await?;
    log_object(&ctx, None, &general);
    community_out(db, &place, &community).await
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = get_object(db, &place, "community", input["id"].as_str().unwrap_or(""), Find { lock: true, trash: false }).await?;
    let was = community_data(&before);
    if let Some(owner_id) = input.get("ownerId").and_then(Value::as_str).filter(|o| was["ownerId"].as_str() != Some(*o)) {
        require_may_transfer(&ctx, &place, was["ownerId"].as_str()).await?;
        require_staff(db, &place, owner_id, "ownerId").await?;
    }
    for id in str_list(input.get("hostIds").unwrap_or(&Value::Null)) {
        require_staff(db, &place, &id, "hostIds").await?;
    }
    let questions = match input.get("questions") {
        None => was["questions"].clone(),
        Some(sent) => kept_or(&was["questions"], asked(Some(sent), &join_questions(Some(&was["questions"])))?),
    };
    let next = with(
        &was,
        vec![
            ("description", input.get("description").cloned().unwrap_or_else(|| was["description"].clone())),
            ("coverUrl", input.get("coverUrl").cloned().unwrap_or_else(|| was["coverUrl"].clone())),
            ("listed", input.get("listed").cloned().unwrap_or_else(|| was["listed"].clone())),
            ("joinPolicy", input.get("joinPolicy").cloned().unwrap_or_else(|| was["joinPolicy"].clone())),
            ("questions", questions),
            ("allowDms", input.get("allowDms").cloned().unwrap_or_else(|| was["allowDms"].clone())),
            ("terms", input.get("terms").cloned().unwrap_or_else(|| was["terms"].clone())),
            ("ownerId", input.get("ownerId").cloned().unwrap_or_else(|| was["ownerId"].clone())),
            ("hostIds", input.get("hostIds").map_or_else(|| was["hostIds"].clone(), |h| json!(unique(&str_list(h))))),
            ("mature", input.get("mature").cloned().unwrap_or_else(|| was["mature"].clone())),
        ],
    );
    let mut patch = ObjectPatch { data: Some(next), ..ObjectPatch::default() };
    if let Some(name) = input.get("name").and_then(Value::as_str) {
        let name = name_of(name, "name")?;
        if name.to_lowercase() != before.name.to_lowercase() {
            name_free(db, &place, &name, Some(&before.id)).await?;
        }
        patch.name = Some(name);
    }
    if patch_holds(&before, &patch) {
        return Ok(kept(&ctx, community_out(db, &place, &before).await?));
    }
    let after = update_object(db, &place, &before, ctx.now(), patch).await?;
    log_object(&ctx, Some(&before), &after);
    community_out(db, &place, &after).await
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let community = get_object(db, &place, "community", input["id"].as_str().unwrap_or(""), Find::default()).await?;
    community_out(db, &place, &community).await
}

async fn list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mut communities = Vec::new();
    for c in list_objects(db, &place, "community", ListOptions::default()).await? {
        communities.push(community_out(db, &place, &c).await?);
    }
    Ok(json!({ "communities": communities }))
}

async fn members_of(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = input["id"].as_str().unwrap_or("");
    get_object(db, &place, "community", id, Find::default()).await?;
    let in_now = members_in(db, &place, id, ctx.now()).await?;
    let in_ids: BTreeSet<String> = in_now.iter().map(|m| m.contact_id.clone()).collect();
    let others: Vec<GroupMemberRow> = group_members(db, &place, id, None).await?.into_iter().filter(|r| !in_ids.contains(&r.contact_id) && r.status != "active" && r.status != "offer").collect();
    let wanted = input.get("status").and_then(Value::as_str);
    let listed: Vec<(String, String, Option<GroupMemberRow>)> = in_now
        .into_iter()
        .map(|m| (m.contact_id, "active".to_owned(), m.row))
        .chain(others.into_iter().map(|r| (r.contact_id.clone(), r.status.clone(), Some(r))))
        .filter(|(_, status, _)| wanted.is_none_or(|w| w == status))
        .collect();
    let ids: Vec<String> = listed.iter().map(|m| m.0.clone()).collect();
    let seen = visible_contacts(&ctx, db, &place, &ids).await?;
    let reads = reads_contacts(&ctx, &place).await?;
    let mut out = Vec::new();
    for (contact_id, status, row) in listed.iter().filter(|m| seen.contains(&m.0)) {
        let answers = row.as_ref().map(|r| r.answers.clone()).filter(|a| reads && !a.is_null()).unwrap_or_else(|| json!([]));
        out.push(json!({
            "contactId": contact_id,
            "name": contact_name(&ctx, &place, contact_id).await?,
            "status": status,
            "answers": answers,
            "joinedAt": iso_value(row.as_ref().and_then(|r| r.joined_at)),
        }));
    }
    Ok(json!({ "members": out }))
}

async fn join(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    member_part(db, &place, "communities").await?;
    let contact_id = member_here(&ctx, db, &place).await?;
    let community = get_object(db, &place, "community", input["id"].as_str().unwrap_or(""), Find::default()).await?;
    let d = community_data(&community);
    let opened = opened_for(db, &place, &contact_id, ctx.now()).await?;
    let before = group_member(db, &place, &community.id, &contact_id, true).await?;
    let before_status = before.as_ref().map(|b| b.status.as_str());
    if before_status == Some("banned") {
        return Err(not_found().into());
    }
    let policy = d["joinPolicy"].as_str().unwrap_or("");
    let offered = opens(&opened, "community", &community.id);
    let visible = truthy(&d["listed"]) || policy == "open" || offered || before.is_some();
    if !visible {
        return Err(not_found().into());
    }
    if in_group(before_status, &opened, &community.id) {
        return Ok(kept(&ctx, json!({ "communityId": community.id, "status": "active" })));
    }
    let questions = join_questions(d.get("questions"));
    if policy == "open" || offered {
        let answers = answer_rows(&questions, &Value::Object(answers_by_key(&questions, input.get("answers"), false)?));
        join_group(&ctx, db, &place, &community, &contact_id, before.as_ref(), answers, joined_as(&d)).await?;
        return Ok(json!({ "communityId": community.id, "status": "active" }));
    }
    if policy == "invite" {
        return Err(forbidden("This group takes new Members by invitation only.", None).into());
    }
    let answers = answer_rows(&questions, &Value::Object(answers_by_key(&questions, input.get("answers"), true)?));
    if let Some(b) = before.as_ref().filter(|b| b.status == "requested") {
        if same_value(&b.answers, &answers) {
            return Ok(kept(&ctx, json!({ "communityId": community.id, "status": "requested" })));
        }
    }
    let after = put_group_member(
        db,
        &place,
        ctx.now(),
        &community.id,
        &contact_id,
        GroupWrite {
            status: "requested".to_owned(),
            answers,
            terms_accepted_at: before.as_ref().and_then(|b| b.terms_accepted_at),
            joined_at: None,
            left_at: before.as_ref().and_then(|b| b.left_at),
            welcomed_at: before.as_ref().and_then(|b| b.welcomed_at),
        },
    )
    .await?;
    log_group_member(&ctx, before.as_ref(), &after).await?;
    if before_status != Some("requested") {
        event(&ctx, JOIN_REQUESTED, Some(("contact", &contact_id)), json!({ "contactId": contact_id, "groupId": community.id, "communityId": community.id }));
    }
    Ok(json!({ "communityId": community.id, "status": "requested" }))
}

async fn admit(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mut joined = 0;
    if let Some(contact_id) = input.get("recordId").and_then(Value::as_str).filter(|_| input["recordKind"] == "contact") {
        hold_records(db, &place, &[contact_id.to_owned()]).await?;
        if is_member(member_row(db, &place, contact_id, false).await?.as_ref()) {
            let opened = opened_for(db, &place, contact_id, ctx.now()).await?;
            let ids = opened.items.get("community").map(|ids| ids.iter().cloned().collect()).unwrap_or_default();
            for community in list_objects(db, &place, "community", ListOptions::ids(ids)).await? {
                let before = group_member(db, &place, &community.id, contact_id, true).await?;
                if before.as_ref().is_none_or(|b| b.status == "requested" || b.status == "declined") {
                    join_group(&ctx, db, &place, &community, contact_id, before.as_ref(), json!([]), "offer").await?;
                    joined += 1;
                }
            }
        }
    }
    let out = json!({ "joined": joined });
    Ok(if joined == 0 { kept(&ctx, out) } else { out })
}

async fn decide(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let community = get_object(db, &place, "community", input["communityId"].as_str().unwrap_or(""), Find::default()).await?;
    let contact_id = input["contactId"].as_str().unwrap_or("").to_owned();
    require_contacts(&ctx, db, &place, std::slice::from_ref(&contact_id)).await?;
    live_member(db, &place, &contact_id, false).await?;
    let before = group_member(db, &place, &community.id, &contact_id, true).await?;
    let before_status = before.as_ref().map(|b| b.status.as_str());
    let out = |status: &str| json!({ "communityId": community.id, "contactId": contact_id, "status": status });
    if input["approve"] == Value::Bool(true) {
        if before_status == Some("active") {
            return Ok(kept(&ctx, out("active")));
        }
        join_group(&ctx, db, &place, &community, &contact_id, before.as_ref(), json!([]), "active").await?;
        event(&ctx, "memberships.join-request.approved", Some(("contact", &contact_id)), json!({ "contactId": contact_id, "communityId": community.id }));
        let now = ctx.now();
        let mut due = ScheduledEventInput::new(format!("{JOIN_TOLD}:{}:{contact_id}", community.id), JOIN_TOLD, now);
        due.record_kind = Some("contact".to_owned());
        due.record_id = Some(contact_id.clone());
        due.data = Some(json_object(&json!({ "communityId": community.id })));
        due.now = Some(now);
        due.tool = Some(JOIN_TELL_TOOL.to_owned());
        schedule_event(db, &due).await?;
        return Ok(out("active"));
    }
    let Some(before) = before.as_ref().filter(|b| b.status == "requested") else {
        if before_status == Some("declined") {
            return Ok(kept(&ctx, out("declined")));
        }
        return Err(not_found().into());
    };
    let after = put_group_member(db, &place, ctx.now(), &community.id, &contact_id, GroupWrite { status: "declined".to_owned(), joined_at: None, ..GroupWrite::of(before) }).await?;
    log_group_member(&ctx, Some(before), &after).await?;
    event(&ctx, JOIN_DECLINED, Some(("contact", &contact_id)), json!({ "contactId": contact_id, "groupId": community.id, "communityId": community.id }));
    Ok(out("declined"))
}

async fn leave(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    member_part(db, &place, "communities").await?;
    let contact_id = member_here(&ctx, db, &place).await?;
    let community = get_object(db, &place, "community", input["id"].as_str().unwrap_or(""), Find::default()).await?;
    let opened = opened_for(db, &place, &contact_id, ctx.now()).await?;
    let before = group_member(db, &place, &community.id, &contact_id, true).await?;
    if !in_group(before.as_ref().map(|b| b.status.as_str()), &opened, &community.id) {
        return Err(not_found().into());
    }
    let after = put_group_member(
        db,
        &place,
        ctx.now(),
        &community.id,
        &contact_id,
        GroupWrite {
            status: "left".to_owned(),
            answers: before.as_ref().map(|b| b.answers.clone()).filter(|a| !a.is_null()).unwrap_or_else(|| json!([])),
            terms_accepted_at: before.as_ref().and_then(|b| b.terms_accepted_at),
            joined_at: before.as_ref().and_then(|b| b.joined_at),
            left_at: Some(ctx.now()),
            welcomed_at: before.as_ref().and_then(|b| b.welcomed_at),
        },
    )
    .await?;
    log_group_member(&ctx, before.as_ref(), &after).await?;
    Ok(json!({ "communityId": community.id, "status": "left" }))
}

async fn leave_preview(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    member_part(db, &place, "communities").await?;
    let contact_id = member_here(&ctx, db, &place).await?;
    let community = get_object(db, &place, "community", input["id"].as_str().unwrap_or(""), Find::default()).await?;
    let mut held = vec![community.id.clone()];
    held.extend(channels_of(db, &place, &community.id).await?.into_iter().map(|c| c.id));
    let mut paying = Vec::new();
    for payment in payments_running(&ctx, db, &place, &contact_id, None).await? {
        let offer = find_object(db, &place, "offer", payment["offerId"].as_str().unwrap_or(""), Find { lock: false, trash: true }).await?;
        if offer.is_some_and(|o| offer_items(&o.data).iter().any(|i| held.contains(&i.id))) {
            paying.push(json!({ "subscriptionId": payment["id"], "offerName": payment["offerName"] }));
        }
    }
    Ok(json!({ "paying": paying }))
}

async fn open(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    member_part(db, &place, "communities").await?;
    let contact_id = member_here(&ctx, db, &place).await?;
    let community = get_object(db, &place, "community", input["id"].as_str().unwrap_or(""), Find::default()).await?;
    let opened = opened_for(db, &place, &contact_id, ctx.now()).await?;
    let row = group_member(db, &place, &community.id, &contact_id, false).await?;
    if !in_group(row.as_ref().map(|r| r.status.as_str()), &opened, &community.id) {
        return Err(not_found().into());
    }
    let d = community_data(&community);
    let channels: Vec<Value> = channels_of(db, &place, &community.id)
        .await?
        .iter()
        .filter(|c| channel_listed_to(c, &contact_id, &opened))
        .map(|c| {
            let cd = channel_data(c);
            json!({ "id": c.id, "name": c.name, "description": cd["description"], "kind": cd["kind"], "locked": !channel_open_to(c, &contact_id, &opened) })
        })
        .collect();
    let live = live_now(db, &place, &[], std::slice::from_ref(&community.id)).await?;
    Ok(json!({
        "id": community.id,
        "name": community.name,
        "description": d["description"],
        "coverUrl": d["coverUrl"],
        "terms": d["terms"],
        "termsAccepted": d["terms"] == "" || row.as_ref().is_some_and(|r| r.terms_accepted_at.is_some()),
        "allowDms": d["allowDms"],
        "channels": channels,
        "liveSession": live.get(&community.id).cloned().unwrap_or(Value::Null),
    }))
}

async fn channel_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let community = get_object(db, &place, "community", input["communityId"].as_str().unwrap_or(""), Find { lock: true, trash: false }).await?;
    let member_ids = match input.get("memberIds") {
        None => Vec::new(),
        Some(ids) => held_contacts(&ctx, db, &place, &str_list(ids)).await?,
    };
    let siblings = channels_of(db, &place, &community.id).await?;
    let data = json!({
        "description": input.get("description").cloned().unwrap_or_else(|| json!("")),
        "kind": input.get("kind").cloned().unwrap_or_else(|| json!("open")),
        "memberIds": member_ids,
        "premium": false,
    });
    let made = insert_object(
        db,
        &place,
        ctx.now(),
        NewObject {
            parent_id: Some(community.id.clone()),
            position: Some(siblings.len() as i64),
            name: Some(name_of(input["name"].as_str().unwrap_or(""), "name")?),
            status: Some("live".to_owned()),
            ..NewObject::new("channel", data)
        },
    )
    .await?;
    log_object(&ctx, None, &made);
    raise_channel_access(&ctx, &made, None, &channel_data(&made));
    Ok(channel_out(&made))
}

async fn channel_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let held: Vec<String> = [str_list(input.get("memberIds").unwrap_or(&Value::Null)), str_list(input.get("addMemberIds").unwrap_or(&Value::Null))].concat();
    hold_records(db, &place, &unique(&held)).await?;
    let before = get_object(db, &place, "channel", input["id"].as_str().unwrap_or(""), Find { lock: true, trash: false }).await?;
    let was = channel_data(&before);
    let was_ids = str_list(&was["memberIds"]);
    let mut member_ids = match input.get("memberIds") {
        Some(ids) => str_list(ids),
        None => was_ids.clone(),
    };
    if let Some(add) = input.get("addMemberIds") {
        member_ids.extend(str_list(add));
    }
    if let Some(remove) = input.get("removeMemberIds") {
        let remove = str_list(remove);
        member_ids.retain(|m| !remove.contains(m));
    }
    let member_ids = unique(&member_ids);
    let added: Vec<String> = member_ids.iter().filter(|m| !was_ids.contains(m)).cloned().collect();
    if !added.is_empty() {
        require_contacts(&ctx, db, &place, &added).await?;
    }
    if input.get("premium") == Some(&Value::Bool(true)) && !truthy(&was["premium"]) {
        let in_offer = one(
            db,
            "SELECT id FROM membership_objects WHERE sub_account_id = $1 AND account_id = $2 AND kind = 'offer' AND status = 'published' AND deleted_at IS NULL\n             AND data->'items' @> jsonb_build_array(jsonb_build_object('kind', 'channel', 'id', $3::text)) LIMIT 1",
            &[text(&place.sub_account_id), text(&place.account_id), text(&before.id)],
        )
        .await?;
        if in_offer.is_none() {
            return Err(invalid("premium", "A premium channel must be in a published Offer first, or nobody could open it. Add it to an Offer, then make it premium.").into());
        }
    }
    let data = with(
        &was,
        vec![
            ("description", input.get("description").cloned().unwrap_or_else(|| was["description"].clone())),
            ("kind", input.get("kind").cloned().unwrap_or_else(|| was["kind"].clone())),
            ("memberIds", json!(member_ids)),
            ("premium", input.get("premium").cloned().unwrap_or_else(|| was["premium"].clone())),
        ],
    );
    let mut patch = ObjectPatch { data: Some(data), ..ObjectPatch::default() };
    if let Some(name) = input.get("name").and_then(Value::as_str) {
        patch.name = Some(name_of(name, "name")?);
    }
    if patch_holds(&before, &patch) {
        return Ok(kept(&ctx, channel_out(&before)));
    }
    let after = update_object(db, &place, &before, ctx.now(), patch).await?;
    log_object(&ctx, Some(&before), &after);
    raise_channel_access(&ctx, &after, Some(&was), &channel_data(&after));
    Ok(channel_out(&after))
}

async fn channel_access(grant: bool, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = input["contactId"].as_str().unwrap_or("").to_owned();
    hold_records(db, &place, std::slice::from_ref(&contact_id)).await?;
    if !visible_contacts(&ctx, db, &place, std::slice::from_ref(&contact_id)).await?.contains(&contact_id) {
        return Err(ToolError::not_found("The Contact was deleted or merged into another, or is not in this Sub-account, so no channel access changed.").into());
    }
    let Some(before) = find_object(db, &place, "channel", input["channelId"].as_str().unwrap_or(""), Find { lock: true, trash: false }).await? else {
        return Err(setup_problem(ToolError::not_found("The channel was deleted, or is not in this Sub-account; choose another private channel.")).into());
    };
    let group = match &before.parent_id {
        None => None,
        Some(parent) => find_object(db, &place, "community", parent, Find::default()).await?,
    };
    let where_ = format!("\"{}\"{}", before.name, group.as_ref().map(|g| format!(" in the group \"{}\"", g.name)).unwrap_or_default());
    let was = channel_data(&before);
    if was["kind"] != "private" {
        let message = format!(
            "{where_} is not a private channel: everyone in the group sees it, so there is no access to {}. Choose a private channel.",
            if grant { "give" } else { "take away" }
        );
        return Err(setup_problem(invalid("channelId", &message)).into());
    }
    let was_ids = str_list(&was["memberIds"]);
    let named = was_ids.contains(&contact_id);
    let out = |has_access: bool, message: String| {
        json!({ "channelId": before.id, "groupId": before.parent_id.clone().unwrap_or_default(), "contactId": contact_id, "hasAccess": has_access, "message": message })
    };
    if grant && named {
        return Ok(kept(&ctx, out(true, format!("The Contact was in the private channel {where_} already; nothing changed."))));
    }
    if grant || !named {
        let member = match &group {
            Some(g) => in_group_now(db, &place, &g.id, &contact_id, ctx.now()).await?,
            None => false,
        };
        if !member {
            let in_group_name = group.as_ref().map(|g| format!(" \"{}\"", g.name)).unwrap_or_default();
            let message = if grant {
                format!("The Contact is not a Member of the group{in_group_name}, so they cannot be given its private channel \"{}\". Add them to the group first.", before.name)
            } else {
                format!("The Contact is not a Member of the group{in_group_name}, and its private channel \"{}\" does not name them; there is no access to take away.", before.name)
            };
            return Err(invalid("contactId", &message).into());
        }
        if !grant {
            return Ok(kept(&ctx, out(false, format!("The Contact was not in the private channel {where_}; nothing changed."))));
        }
    }
    let member_ids: Vec<String> = if grant { [was_ids.clone(), vec![contact_id.clone()]].concat() } else { was_ids.iter().filter(|m| **m != contact_id).cloned().collect() };
    let after = update_object(db, &place, &before, ctx.now(), ObjectPatch { data: Some(with(&was, vec![("memberIds", json!(member_ids))])), ..ObjectPatch::default() }).await?;
    log_object(&ctx, Some(&before), &after);
    raise_channel_access(&ctx, &after, Some(&was), &channel_data(&after));
    Ok(if grant { out(true, format!("The Contact can now see the private channel {where_}.")) } else { out(false, format!("The Contact no longer sees the private channel {where_}.")) })
}

async fn channel_grant(input: Value, ctx: Ctx) -> Result<Value, Error> {
    channel_access(true, input, ctx).await
}

async fn channel_revoke(input: Value, ctx: Ctx) -> Result<Value, Error> {
    channel_access(false, input, ctx).await
}

async fn channel_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = get_object(db, &place, "channel", input["id"].as_str().unwrap_or(""), Find { lock: true, trash: false }).await?;
    let siblings = channels_of(db, &place, before.parent_id.as_deref().unwrap_or("")).await?;
    if siblings.len() <= 1 {
        return Err(invalid("id", &format!("\"{}\" is the group's only channel: a group needs at least one channel.", before.name)).into());
    }
    let after = update_object(db, &place, &before, ctx.now(), ObjectPatch { deleted_at: Some(Some(ctx.now())), ..ObjectPatch::default() }).await?;
    log_object(&ctx, Some(&before), &after);
    Ok(channel_out(&after))
}

async fn told(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nothing = |skipped: &str| Ok(kept(&ctx, json!({ "sent": false, "skipped": skipped })));
    let event_id = input["eventId"].as_str().unwrap_or("").to_owned();
    let community_id = input["data"].get("communityId").and_then(Value::as_str).map(str::to_owned);
    let contact_id = if input["recordKind"] == "contact" { input.get("recordId").and_then(Value::as_str).map(str::to_owned) } else { None };
    if let (Some(contact_id), Some(_)) = (&contact_id, &community_id) {
        hold_records(db, &place, std::slice::from_ref(contact_id)).await?;
    }
    if !take_due(db, &event_id).await? {
        return nothing("Not due, or taken already.");
    }
    let (Some(contact_id), Some(community_id)) = (contact_id, community_id) else { return nothing("The event names no Member and group.") };
    if !is_member(member_row(db, &place, &contact_id, false).await?.as_ref()) {
        return nothing("They are no longer a Member.");
    }
    let row = group_member(db, &place, &community_id, &contact_id, false).await?;
    if row.as_ref().map(|r| r.status.as_str()) != Some("active") {
        return nothing("They are not in the group now.");
    }
    let portal = portal_of_place(db, &place, false).await?;
    if !truthy(&portal.settings["enabled"]) || !portal.published {
        return nothing("The portal is off.");
    }
    let reach = standard_values(db, &place, "contact", std::slice::from_ref(&contact_id), &["email".to_owned()], false).await?;
    let email = reach.get(&contact_id).and_then(|r| r.get("email")).and_then(Value::as_str).unwrap_or("");
    if email.is_empty() {
        return nothing("They have no email.");
    }
    let community = get_object(db, &place, "community", &community_id, Find::default()).await?;
    let name = business_name(&ctx, &portal).await?;
    let url = portal_url(&ctx, &portal).await?.unwrap_or_default();
    let base = url.strip_suffix('/').unwrap_or(&url);
    let language = place_language(db, &place).await?;
    let said = [("business", name.as_str()), ("group", community.name.as_str())];
    let open = words::labelled(language, &words::words(language, "server.portal.groupAction", &[]), base);
    let body = format!("{}\n\n{open}", words::words(language, "server.portal.group", &said));
    let sent = ctx
        .tools()
        .call_with(
            "conversations.send",
            json!({ "contactId": contact_id, "channel": "email", "subject": words::words(language, "server.portal.groupSubject", &said), "body": body, "purpose": GROUPS_PURPOSE, "system": portal_action(language, base, "server.portal.groupAction") }),
            NestedCallOptions { key: Some(format!("join-approved-{event_id}")), ..NestedCallOptions::default() },
        )
        .await?;
    match sent.into_result() {
        Ok(_) => Ok(json!({ "sent": true, "skipped": null })),
        Err(error) => Ok(json!({ "sent": false, "skipped": error.message })),
    }
}

fn channel_access_tool(grant: bool) -> Tool {
    record_tool(Tool {
        name: if grant { "memberships.channels.access.grant" } else { "memberships.channels.access.revoke" },
        title: if grant { "Give a Member a private channel" } else { "Take a Member out of a private channel" },
        description: if grant {
            "Gives one Contact a group's private channel, by hand or from a workflow, raising memberships.channel.access-granted. The Contact must be a Member of the channel's group now; one the channel names already is kept, and nothing changes. Undo takes them out again."
        } else {
            "Takes one Contact out of a group's private channel, by hand or from a workflow, raising memberships.channel.access-revoked; their posts there stop showing to them at once. One the channel does not name is kept, and nothing changes. Undo puts them back."
        },
        input: z::object([("channelId", ID.clone()), ("contactId", ID.clone())]),
        output: channel_access_out(),
        tables: vec!["membership_objects"],
        action_class: ActionClass::Reversible,
        takes_away: if grant { TakesAway::No } else { TakesAway::Yes },
        permission: permission(RoleAction::Edit),
        copy: config_copy(),
        examples: vec![json!({ "channelId": EXAMPLE_ID, "contactId": EXAMPLE_ID })],
        handler: if grant { handler(channel_grant) } else { handler(channel_revoke) },
        ..Tool::default()
    })
}

pub fn tools() -> Vec<Tool> {
    let create_tool = record_tool(Tool {
        name: "memberships.communities.create",
        title: "Create a community group",
        description: "Creates a community group with one open channel, 'General'. It starts private: not listed in the portal, and no Member can see or join it until invited, approved or granted it through an Offer. It can let Members ask to join (joinPolicy request, with questions) or join freely (open). Names are unique within the portal.",
        input: z::object([
            ("name", z::string().max(120)),
            ("description", z::string().max(5000).optional()),
            ("coverUrl", cover_input()),
            ("joinPolicy", z::enumeration(&POLICIES).optional()),
            ("questions", questions_schema().optional()),
            ("allowDms", z::boolean().optional()),
            ("terms", z::string().max(20_000).optional()),
        ]),
        output: community_out_schema(),
        tables: vec!["membership_objects"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Create),
        copy: config_copy(),
        examples: vec![
            json!({ "name": "Studio" }),
            json!({ "name": "Studio", "joinPolicy": "request", "questions": ["Why do you want to join?"] }),
            json!({
                "name": "Studio",
                "joinPolicy": "request",
                "questions": [
                    { "key": "why", "label": "Why do you want to join?", "type": "text", "required": true, "multiline": true },
                    { "key": "level", "label": "How long have you practised?", "type": "choice", "required": true, "options": ["Under a year", "One to five years", "Longer"] },
                ],
            }),
        ],
        handler: handler(create),
        ..Tool::default()
    });
    let update_tool = record_tool(Tool {
        name: "memberships.communities.update",
        title: "Change a community group",
        description: "Changes a group's name, description, cover picture, whether it is listed in the portal, how Members join (invite only, ask with questions, or open), direct messages between Members, its terms, its hosts and whether it is marked mature. Only its owner or an Admin transfers ownership (ownerId).",
        input: z::object([
            ("id", ID.clone()),
            ("name", z::string().max(120).optional()),
            ("description", z::string().max(5000).optional()),
            ("coverUrl", cover_input()),
            ("listed", z::boolean().optional()),
            ("joinPolicy", z::enumeration(&POLICIES).optional()),
            ("questions", questions_schema().optional()),
            ("allowDms", z::boolean().optional()),
            ("terms", z::string().max(20_000).optional()),
            ("ownerId", ID.clone().optional()),
            ("hostIds", z::array(ID.clone()).max(50).optional()),
            ("mature", z::boolean().optional()),
        ]),
        output: community_out_schema(),
        tables: vec!["membership_objects"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        copy: config_copy(),
        examples: vec![json!({ "id": EXAMPLE_ID, "listed": true }), json!({ "id": EXAMPLE_ID, "joinPolicy": "request", "questions": ["Why do you want to join?"] })],
        handler: handler(update),
        ..Tool::default()
    });
    let get_tool = record_tool(Tool {
        name: "memberships.communities.get",
        title: "Read a community group",
        description: "A group with its settings (its moderation rules and welcome too) and channels, as staff manage it.",
        input: z::object([("id", ID.clone())]),
        output: community_out_schema(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        copy: config_copy(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(get),
        ..Tool::default()
    });
    let list_tool = record_tool(Tool {
        name: "memberships.communities.list",
        title: "List community groups",
        description: "The Sub-account's community groups with their channels, as staff manage them.",
        input: z::object([]),
        output: z::object([("communities", z::array(community_out_schema()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        copy: config_copy(),
        examples: vec![json!({})],
        handler: handler(list),
        ..Tool::default()
    });
    let members_tool = record_tool(Tool {
        name: "memberships.communities.members",
        title: "List a group's Members and join requests",
        description: "Who is in a group now (active: admitted by the group, or through an Offer that opens it now), who asked to join (with their answers), who left and who is banned.",
        input: z::object([("id", ID.clone()), ("status", z::enumeration(&["requested", "active", "left", "banned", "declined"]).optional())]),
        output: z::object([(
            "members",
            z::array(z::object([
                ("contactId", ID.clone()),
                ("name", z::string().nullable()),
                ("status", z::string()),
                ("answers", z::array(z::object([("question", z::string()), ("answer", z::string())]))),
                ("joinedAt", instant().nullable()),
            ])),
        )]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        copy: member_data(),
        examples: vec![json!({ "id": EXAMPLE_ID }), json!({ "id": EXAMPLE_ID, "status": "requested" })],
        handler: handler(members_of),
        ..Tool::default()
    });
    let join_tool = record_tool(Tool {
        name: "memberships.communities.join",
        title: "Join a community group",
        description: "A Member joins a group they can see: an open one, or one their Offer opens, at once; a group that takes requests records their request and answers for staff to review, and they see no posts until approved. A private group they were not asked to is not found; a ban stops them asking again.",
        input: z::object([
            ("id", ID.clone()),
            ("answers", z::union(vec![z::array(z::string().max(2000)).max(MAX_JOIN_QUESTIONS), z::record(z::string().max(64), answer_value())]).optional()),
        ]),
        output: z::object([("communityId", ID.clone()), ("status", z::enumeration(&["requested", "active"]))]),
        tables: vec!["membership_group_members"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Create),
        principals: MEMBER.to_vec(),
        copy: member_data(),
        examples: vec![json!({ "id": EXAMPLE_ID, "answers": { "q1": "To practise every day" } }), json!({ "id": EXAMPLE_ID, "answers": ["To practise every day"] })],
        handler: handler(join),
        ..Tool::default()
    });
    let decide_tool = record_tool(Tool {
        name: "memberships.join-requests.decide",
        title: "Approve or decline a request to join",
        description: "Approves a Member's request to join a group (they see it at once, get one email about it and the group's welcome) or declines it. Staff may also add a Member to a group directly by approving with no request.",
        input: z::object([("communityId", ID.clone()), ("contactId", ID.clone()), ("approve", z::boolean())]),
        output: z::object([("communityId", ID.clone()), ("contactId", ID.clone()), ("status", z::enumeration(&["active", "declined"]))]),
        tables: vec!["membership_group_members"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        copy: member_data(),
        examples: vec![json!({ "communityId": EXAMPLE_ID, "contactId": EXAMPLE_ID, "approve": true })],
        handler: handler(decide),
        ..Tool::default()
    });
    let leave_tool = record_tool(Tool {
        name: "memberships.communities.leave",
        title: "Leave a community group",
        description: "A Member leaves a group: they lose access at once, their posts stay under their name, and they can ask to join again.",
        input: z::object([("id", ID.clone())]),
        output: z::object([("communityId", ID.clone()), ("status", z::literal(json!("left")))]),
        tables: vec!["membership_group_members"],
        action_class: ActionClass::Reversible,
        undo_by: UndoBy::Doer,
        permission: permission(RoleAction::Edit),
        principals: MEMBER.to_vec(),
        copy: member_data(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(leave),
        ..Tool::default()
    });
    let leave_preview_tool = record_tool(Tool {
        name: "memberships.communities.leave.preview",
        title: "What leaving a group does not stop",
        description: "A signed-in Member, before leaving a group: the recurring payments for Offers that open it (paying), which leaving does not cancel.",
        input: z::object([("id", ID.clone())]),
        output: z::object([("paying", z::array(z::object([("subscriptionId", ID.clone()), ("offerName", z::string())])))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        principals: MEMBER.to_vec(),
        includes: vec![PAYMENT_READ],
        copy: member_data(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(leave_preview),
        ..Tool::default()
    });
    let open_tool = record_tool(Tool {
        name: "memberships.communities.open",
        title: "Open a community group",
        description: "A group as a Member sees it: its name, description, terms, the channels they may see (a premium channel they do not hold shows its name and description, locked, and none of its posts), and the group's live session running now (join it with memberships.live.join). A group they are not in is not found, exactly as one that never existed.",
        input: z::object([("id", ID.clone())]),
        output: z::object([
            ("id", ID.clone()),
            ("name", z::string()),
            ("description", z::string()),
            ("coverUrl", cover_out()),
            ("terms", z::string()),
            ("termsAccepted", z::boolean()),
            ("allowDms", z::boolean()),
            ("channels", z::array(z::object([("id", ID.clone()), ("name", z::string()), ("description", z::string()), ("kind", z::enumeration(&CHANNEL_KINDS)), ("locked", z::boolean())]))),
            ("liveSession", live_now_schema().nullable()),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        principals: MEMBER.to_vec(),
        copy: member_data(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(open),
        ..Tool::default()
    });
    let channel_create_tool = record_tool(Tool {
        name: "memberships.channels.create",
        title: "Add a channel to a group",
        description: "Adds a channel to a group: open to every group Member, private to chosen Members (memberIds, each raising memberships.channel.access-granted), or announcements, where only hosts post and Members comment and react. A premium channel is made premium with memberships.channels.update once an Offer includes it.",
        input: z::object([
            ("communityId", ID.clone()),
            ("name", z::string().max(80)),
            ("description", z::string().max(2000).optional()),
            ("kind", z::enumeration(&CHANNEL_KINDS).optional()),
            ("memberIds", z::array(ID.clone()).max(5000).optional()),
        ]),
        output: channel_out_schema(),
        tables: vec!["membership_objects"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        copy: config_copy(),
        examples: vec![
            json!({ "communityId": EXAMPLE_ID, "name": "Coaches", "kind": "private", "memberIds": [EXAMPLE_ID] }),
            json!({ "communityId": EXAMPLE_ID, "name": "News", "kind": "announcement" }),
        ],
        handler: handler(channel_create),
        ..Tool::default()
    });
    let channel_update_tool = record_tool(Tool {
        name: "memberships.channels.update",
        title: "Change a channel",
        description: "Changes a channel's name, description and kind, who is in a private one (the whole list, or Members to add and remove: one removed loses its posts at once), and whether it is premium: a premium channel opens only to Members whose Offer includes it, so it must be in a published Offer first. In a private channel each Contact added (all it names when it is set private) raises memberships.channel.access-granted, and each removed while it stays private memberships.channel.access-revoked.",
        input: z::object([
            ("id", ID.clone()),
            ("name", z::string().max(80).optional()),
            ("description", z::string().max(2000).optional()),
            ("kind", z::enumeration(&CHANNEL_KINDS).optional()),
            ("memberIds", z::array(ID.clone()).max(5000).optional()),
            ("addMemberIds", z::array(ID.clone()).max(5000).optional()),
            ("removeMemberIds", z::array(ID.clone()).max(5000).optional()),
            ("premium", z::boolean().optional()),
        ]),
        output: channel_out_schema(),
        tables: vec!["membership_objects"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        copy: config_copy(),
        examples: vec![json!({ "id": EXAMPLE_ID, "premium": true }), json!({ "id": EXAMPLE_ID, "removeMemberIds": [EXAMPLE_ID] })],
        handler: handler(channel_update),
        ..Tool::default()
    });
    let channel_delete_tool = record_tool(Tool {
        name: "memberships.channels.delete",
        title: "Delete a channel",
        description: "Sends a channel and its posts to the trash. A group keeps at least one channel. Undo brings the channel and its posts back.",
        input: z::object([("id", ID.clone())]),
        output: channel_out_schema(),
        tables: vec!["membership_objects", "membership_posts"],
        action_class: ActionClass::Reversible,
        takes_away: TakesAway::Yes,
        permission: permission(RoleAction::Edit),
        copy: config_copy(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(channel_delete),
        ..Tool::default()
    });
    let told_tool = record_tool(Tool {
        name: JOIN_TELL_TOOL,
        title: "Tell a Member their request to join a group was approved",
        description: "The platform's own job: once staff approve a Member's request to join a group, emails them that they are in, with a link to their portal, in its own informational category (portal groups) they can turn off; once per approval. A Member who left the group or the portal since, or has no email, gets none.",
        input: due_event(),
        output: z::object([("sent", z::boolean()), ("skipped", z::string().nullable())]),
        tables: vec!["messages"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A message sent cannot be taken back."),
        principals: vec![PrincipalKind::System],
        permission: permission(RoleAction::View),
        copy: member_data(),
        platform_calls: [&["conversations.send"], PORTAL_URL_CALLS.as_slice()].concat(),
        examples: vec![json!({
            "eventId": EXAMPLE_ID,
            "type": JOIN_TOLD,
            "recordKind": "contact",
            "recordId": EXAMPLE_ID,
            "data": { "communityId": EXAMPLE_ID },
            "activityId": null,
            "occurredAt": "2026-11-09T09:00:00.000Z",
        })],
        handler: handler(told),
        ..Tool::default()
    });
    let admit_tool = record_tool(Tool {
        name: GROUPS_ADMIT,
        title: "Join a Member to the groups their Offers open",
        description: "The platform's own job, once something a Member holds opens a group for them: they join it as anyone does, with its welcome message, its joining badge, a join date and the one event Workflows start on. A group they left, were removed from or are in already is kept as it is.",
        input: event_job_input(),
        output: z::object([("joined", z::number().int())]),
        tables: vec!["membership_group_members", "membership_dms", "membership_badge_awards"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("They are in the group while they hold what opens it; they leave it themselves, or a moderator removes them."),
        principals: vec![PrincipalKind::System],
        permission: permission(RoleAction::View),
        copy: member_data(),
        on_events: vec![ENTITLEMENT_GRANTED],
        when_paused: Some(WhenPaused::Hold),
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": ENTITLEMENT_GRANTED, "recordKind": "contact", "recordId": EXAMPLE_ID })],
        handler: handler(admit),
        ..Tool::default()
    });
    vec![
        create_tool,
        update_tool,
        get_tool,
        list_tool,
        members_tool,
        join_tool,
        decide_tool,
        leave_tool,
        leave_preview_tool,
        open_tool,
        channel_create_tool,
        channel_update_tool,
        channel_access_tool(true),
        channel_access_tool(false),
        channel_delete_tool,
        told_tool,
        admit_tool,
    ]
}
