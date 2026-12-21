// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{Ctx, kept};
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::json::same_value;
use madops_base::kit::uuidv7;
use madops_base::record::{EXAMPLE_ID, PRINCIPALS, Place, db_of, invalid, not_found, place_of, record_tool, rows, text};
use madops_base::shared::js;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z;
use madops_base::z::Schema;
use serde_json::{Map, Value, json};

use super::common::{ID, held_contacts, instant, name_of, require_contacts};
use super::portal::member_part;
use crate::access::{member_here, opened_for};
use crate::community::{group_member, in_group, members_in};
use crate::members::{Shown, contact_name, live_member, shown_key, shown_names};
use crate::points::{AwardOptions, AwardRow, award, awards_of, badge_rule, balance_of, held_award, insert_award, level, level_of, log_award, rules, rules_of};
use crate::store::{Find, ListOptions, MEMBERSHIPS, NewObject, ObjectPatch, ObjectRow, config_copy, get_object, insert_object, list_objects, log_object, member_data, update_object};
use crate::util::{at, iso, iso_value, parsed, unique};

fn rules_out() -> Schema {
    z::object([
        ("post", z::number().int()),
        ("comment", z::number().int()),
        ("reactionReceived", z::number().int()),
        ("lessonCompleted", z::number().int()),
        ("quizPassed", z::number().int()),
        ("levels", z::array(level())),
    ])
}

fn badge_out_schema() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("name", z::string()),
        ("description", z::string()),
        ("icon", z::string().nullable()),
        ("rule", badge_rule().nullable()),
        ("expiresDays", z::number().int().nullable()),
    ])
}

fn award_out_schema() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("badgeId", ID.clone()),
        ("contactId", ID.clone()),
        ("source", z::enumeration(&["rule", "hand", "workflow"])),
        ("awardedAt", instant()),
        ("expiresAt", instant().nullable()),
    ])
}

fn or_null(value: Option<&Value>) -> Value {
    value.filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null)
}

fn badge_out(b: &ObjectRow) -> Value {
    json!({
        "id": b.id,
        "name": b.name,
        "description": b.data.get("description").filter(|v| !v.is_null()).cloned().unwrap_or_else(|| json!("")),
        "icon": or_null(b.data.get("icon")),
        "rule": or_null(b.data.get("rule")),
        "expiresDays": or_null(b.data.get("expiresDays")),
    })
}

fn award_out(a: &AwardRow) -> Value {
    json!({ "id": a.id, "badgeId": a.badge_id, "contactId": a.contact_id, "source": a.source, "awardedAt": iso(a.awarded_at), "expiresAt": iso_value(a.expires_at) })
}

fn check_levels(levels: &[Value]) -> Result<(), Error> {
    let mut sorted: Vec<&Value> = levels.iter().collect();
    sorted.sort_by(|a, b| a["level"].as_f64().unwrap_or(0.0).total_cmp(&b["level"].as_f64().unwrap_or(0.0)));
    for pair in sorted.windows(2) {
        let (prev, cur) = (pair[0], pair[1]);
        let n = |v: &Value, k: &str| madops_base::json::js_number(v[k].as_f64().unwrap_or(0.0));
        if prev["level"].as_f64() == cur["level"].as_f64() {
            return Err(invalid("levels", &format!("Level {} is set twice.", n(cur, "level"))).into());
        }
        if cur["points"].as_f64().unwrap_or(0.0) <= prev["points"].as_f64().unwrap_or(0.0) {
            return Err(invalid(
                "levels",
                &format!(
                    "Level {} needs {} points, but level {} needs {}: each level needs more points than the one before.",
                    n(cur, "level"),
                    n(cur, "points"),
                    n(prev, "level"),
                    n(prev, "points")
                ),
            )
            .into());
        }
    }
    Ok(())
}

async fn leaderboard(db: &Db, place: &Place, since: Option<i64>, contact_ids: Option<&[String]>, limit: i64) -> Result<Vec<Row>, Error> {
    let mut values = vec![text(&place.sub_account_id), text(&place.account_id)];
    let mut where_ = String::new();
    if let Some(since) = since {
        values.push(at(since));
        where_.push_str(&format!(" AND created_at >= ${}", values.len()));
    }
    if let Some(ids) = contact_ids {
        values.push(Param::array(ids));
        where_.push_str(&format!(" AND contact_id = ANY (${}::uuid[])", values.len()));
    }
    rows(
        db,
        &format!(
            "SELECT contact_id, sum(points)::text AS points FROM membership_points WHERE sub_account_id = $1 AND account_id = $2 {where_}\n      GROUP BY contact_id HAVING sum(points) > 0 ORDER BY sum(points) DESC, min(created_at), contact_id LIMIT {limit}"
        ),
        &values,
    )
    .await
    .map_err(Error::from)
}

async fn rules_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let current = rules_of(db, &place).await?;
    if let Some(levels) = input.get("levels").and_then(Value::as_array) {
        check_levels(levels)?;
        for lvl in levels {
            for item in lvl["unlocks"].as_array().into_iter().flatten() {
                let found = rows(
                    db,
                    "SELECT id FROM membership_objects WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND kind = $4 AND deleted_at IS NULL",
                    &[text(&place.sub_account_id), text(&place.account_id), text(item["id"].as_str().unwrap_or("")), text(item["kind"].as_str().unwrap_or(""))],
                )
                .await?;
                if found.is_empty() {
                    return Err(not_found().into());
                }
            }
        }
    }
    let mut merged: Map<String, Value> = current.rules.as_object().cloned().unwrap_or_default();
    for (key, value) in input.as_object().into_iter().flatten() {
        merged.insert(key.clone(), value.clone());
    }
    let next = parsed(&rules(), &Value::Object(merged))?;
    if same_value(&next, &current.rules) {
        return Ok(kept(&ctx, next));
    }
    match &current.row {
        None => {
            let made = insert_object(db, &place, ctx.now(), NewObject { name: Some("Points".to_owned()), status: Some("live".to_owned()), ..NewObject::new("points-rules", next.clone()) }).await?;
            log_object(&ctx, None, &made);
        }
        Some(row) => {
            let after = update_object(db, &place, row, ctx.now(), ObjectPatch { data: Some(next.clone()), ..ObjectPatch::default() }).await?;
            log_object(&ctx, Some(row), &after);
        }
    }
    Ok(next)
}

async fn rules_get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    Ok(rules_of(db_of(&ctx)?, &place_of(&ctx.tenant)?).await?.rules)
}

async fn adjust(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = input["contactId"].as_str().unwrap_or("").to_owned();
    held_contacts(&ctx, db, &place, std::slice::from_ref(&contact_id)).await?;
    live_member(db, &place, &contact_id, false).await?;
    let points = input["points"].as_f64().unwrap_or(0.0) as i64;
    if points == 0 {
        return Err(invalid("points", "Adjust by a number other than 0.").into());
    }
    let note = input.get("note").and_then(Value::as_str).map(str::to_owned);
    award(&ctx, db, &place, &contact_id, "adjustment", &uuidv7(), AwardOptions { points: Some(points), note, ..AwardOptions::default() }).await?;
    let balance = balance_of(db, &place, &contact_id).await?;
    let rules = rules_of(db, &place).await?.rules;
    Ok(json!({ "contactId": contact_id, "balance": balance, "level": level_of(&rules, balance) }))
}

async fn board(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let period = input.get("period").and_then(Value::as_str).unwrap_or("all").to_owned();
    let since = match period.as_str() {
        "all" => None,
        "7d" => Some(ctx.now() - 7 * 86_400_000),
        _ => Some(ctx.now() - 30 * 86_400_000),
    };
    let mut me: Option<String> = None;
    if ctx.tenant.principal.kind == PrincipalKind::Member {
        member_part(db, &place, "communities").await?;
        me = Some(member_here(&ctx, db, &place).await?);
    }
    let mut among: Option<Vec<String>> = None;
    if let Some(community_id) = input.get("communityId").and_then(Value::as_str) {
        get_object(db, &place, "community", community_id, Find::default()).await?;
        if let Some(me) = &me {
            let row = group_member(db, &place, community_id, me, false).await?;
            let opened = opened_for(db, &place, me, ctx.now()).await?;
            if !in_group(row.as_ref().map(|r| r.status.as_str()), &opened, community_id) {
                return Err(not_found().into());
            }
        }
        among = Some(members_in(db, &place, community_id, ctx.now()).await?.into_iter().map(|m| m.contact_id).collect());
    }
    let rules = rules_of(db, &place).await?.rules;
    let limit = input.get("limit").and_then(Value::as_f64).map_or(20, |n| n as i64);
    let top = leaderboard(db, &place, since, among.as_deref(), limit).await?;
    let all = if me.is_none() { Vec::new() } else { leaderboard(db, &place, since, among.as_deref(), 10_000).await? };
    let people: Vec<Shown> = top.iter().map(|r| Shown::member(&r.string("contact_id"))).collect();
    let names = shown_names(db, &place, &people).await?;
    let mut leaders = Vec::new();
    for (i, row) in top.iter().enumerate() {
        let contact_id = row.string("contact_id");
        let balance = balance_of(db, &place, &contact_id).await?;
        leaders.push(json!({
            "rank": i + 1,
            "contactId": contact_id,
            "name": names.get(&shown_key("member", &contact_id)).cloned().flatten(),
            "points": js::number(&row.string("points")) as i64,
            "level": level_of(&rules, balance),
        }));
    }
    let mine = match &me {
        None => Value::Null,
        Some(me) => {
            let balance = balance_of(db, &place, me).await?;
            let index = all.iter().position(|r| r.string("contact_id") == *me);
            json!({ "balance": balance, "level": level_of(&rules, balance), "rank": index.map(|i| i + 1) })
        }
    };
    Ok(json!({ "period": period, "leaders": leaders, "me": mine }))
}

async fn badge_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let rule = input.get("rule");
    if let Some(r) = rule {
        if r["on"] == "course-completed" {
            if let Some(course_id) = r["courseId"].as_str() {
                get_object(db, &place, "course", course_id, Find::default()).await?;
            }
        }
        if r["on"] == "group-joined" {
            if let Some(community_id) = r["communityId"].as_str() {
                get_object(db, &place, "community", community_id, Find::default()).await?;
            }
        }
    }
    let data = json!({
        "description": input.get("description").cloned().unwrap_or_else(|| json!("")),
        "icon": or_null(input.get("icon")),
        "rule": or_null(rule),
        "expiresDays": or_null(input.get("expiresDays")),
    });
    let made = insert_object(
        db,
        &place,
        ctx.now(),
        NewObject { name: Some(name_of(input["name"].as_str().unwrap_or(""), "name")?), status: Some("live".to_owned()), ..NewObject::new("badge", data) },
    )
    .await?;
    log_object(&ctx, None, &made);
    Ok(badge_out(&made))
}

async fn badge_award(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let badge = get_object(db, &place, "badge", input["badgeId"].as_str().unwrap_or(""), Find::default()).await?;
    let wanted: Vec<String> = input["contactIds"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_owned)).collect();
    let contacts = held_contacts(&ctx, db, &place, &wanted).await?;
    let kind = ctx.tenant.principal.kind;
    let source = if kind == PrincipalKind::Workflow || kind == PrincipalKind::WorkflowAiStep { "workflow" } else { "hand" };
    let mut made: Vec<AwardRow> = Vec::new();
    let mut held: Vec<String> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    for contact_id in &contacts {
        live_member(db, &place, contact_id, false).await?;
        if held_award(db, &place, &badge.id, contact_id, true).await?.is_some() {
            held.push(contact_id.clone());
            names.push(contact_name(&ctx, &place, contact_id).await?.unwrap_or_else(|| "A Member".to_owned()));
            continue;
        }
        made.push(insert_award(&ctx, db, &place, &badge, contact_id, source).await?);
    }
    let message = if held.is_empty() {
        Value::Null
    } else {
        let one = held.len() == 1;
        json!(format!("{} already {} \"{}\"; nothing changed for {}.", names.join(", "), if one { "holds" } else { "hold" }, badge.name, if one { "them" } else { "those" }))
    };
    let out = json!({ "awards": made.iter().map(award_out).collect::<Vec<_>>(), "alreadyHeld": held, "message": message });
    Ok(if made.is_empty() { kept(&ctx, out) } else { out })
}

async fn badge_revoke(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let badge_id = input["badgeId"].as_str().unwrap_or("").to_owned();
    let contact_id = input["contactId"].as_str().unwrap_or("").to_owned();
    get_object(db, &place, "badge", &badge_id, Find::default()).await?;
    require_contacts(&ctx, db, &place, std::slice::from_ref(&contact_id)).await?;
    let out = json!({ "badgeId": badge_id, "contactId": contact_id, "held": false });
    let Some(before) = held_award(db, &place, &badge_id, &contact_id, true).await? else { return Ok(kept(&ctx, out)) };
    let after = AwardRow { revoked_at: Some(ctx.now()), version: before.version + 1, ..before.clone() };
    db.query(
        "UPDATE membership_badge_awards SET revoked_at = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(&before.id), at(ctx.now())],
    )
    .await?;
    log_award(&ctx, Some(&before), &after);
    Ok(out)
}

async fn badge_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let given: Vec<String> = input.get("contactIds").and_then(Value::as_array).into_iter().flatten().filter_map(|v| v.as_str().map(str::to_owned)).collect();
    let mut ids = unique(&given);
    if ctx.tenant.principal.kind == PrincipalKind::Member {
        member_part(db, &place, "communities").await?;
        let me = member_here(&ctx, db, &place).await?;
        if ids.is_empty() {
            ids = vec![me];
        }
    } else if !ids.is_empty() {
        ids = require_contacts(&ctx, db, &place, &ids).await?;
    }
    let badges: Vec<Value> = list_objects(db, &place, "badge", ListOptions::default()).await?.iter().map(badge_out).collect();
    let awards: Vec<Value> = awards_of(db, &place, &ids, ctx.now()).await?.iter().map(award_out).collect();
    Ok(json!({ "badges": badges, "awards": awards }))
}

fn permission(action: RoleAction) -> Permission {
    Permission { module: MEMBERSHIPS, action }
}

pub fn tools() -> Vec<Tool> {
    let points_input = || z::number().int().min(0).max(1000).optional();
    let rules_update_tool = record_tool(Tool {
        name: "memberships.points.rules.update",
        title: "Set how Members earn points",
        description: "Sets the points a post, a comment, a reaction received, a completed lesson and a passed quiz earn, and the levels: each at more points than the one before, each able to unlock courses or channels.",
        input: z::object([
            ("post", points_input()),
            ("comment", points_input()),
            ("reactionReceived", points_input()),
            ("lessonCompleted", points_input()),
            ("quizPassed", points_input()),
            ("levels", z::array(level()).max(50).optional()),
        ]),
        output: rules_out(),
        tables: vec!["membership_objects"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        copy: config_copy(),
        examples: vec![json!({ "post": 1, "lessonCompleted": 5 }), json!({ "levels": [{ "level": 2, "points": 50, "unlocks": [] }] })],
        handler: handler(rules_update),
        ..Tool::default()
    });
    let rules_get_tool = record_tool(Tool {
        name: "memberships.points.rules.get",
        title: "Read how Members earn points",
        description: "The points a post, a comment, a reaction received, a completed lesson and a passed quiz earn, and the levels with what each unlocks, as memberships.points.rules.update set them (the defaults until then).",
        input: z::object([]),
        output: rules_out(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        copy: config_copy(),
        examples: vec![json!({})],
        handler: handler(rules_get),
        ..Tool::default()
    });
    let adjust_tool = record_tool(Tool {
        name: "memberships.points.adjust",
        title: "Adjust a Member's points",
        description: "Adds points to a Member, or takes them away (a negative number), with a reason. It is logged, and undo puts their balance and rank back.",
        input: z::object([("contactId", ID.clone()), ("points", z::number().int().min(-1_000_000).max(1_000_000)), ("note", z::string().max(500).optional())]),
        output: z::object([("contactId", ID.clone()), ("balance", z::number().int()), ("level", z::number().int())]),
        tables: vec!["membership_points", "membership_entitlements"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        copy: member_data(),
        examples: vec![json!({ "contactId": EXAMPLE_ID, "points": 100, "note": "Helped run the event" })],
        handler: handler(adjust),
        ..Tool::default()
    });
    let periods = ["7d", "30d", "all"];
    let board_tool = record_tool(Tool {
        name: "memberships.leaderboards.get",
        title: "Read a leaderboard",
        description: "The top Members by points for the last 7 days, 30 days or all time, across the portal or among one group's Members; for a Member, their own balance, level and rank too. Only this portal's Members are ever listed.",
        input: z::object([("period", z::enumeration(&periods).optional()), ("communityId", ID.clone().optional()), ("limit", z::coerce_number().int().min(1).max(100).optional())]),
        output: z::object([
            ("period", z::enumeration(&periods)),
            (
                "leaders",
                z::array(z::object([("rank", z::number().int()), ("contactId", ID.clone()), ("name", z::string().nullable()), ("points", z::number().int()), ("level", z::number().int())])),
            ),
            ("me", z::object([("balance", z::number().int()), ("level", z::number().int()), ("rank", z::number().int().nullable())]).nullable()),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        principals: [PRINCIPALS.as_slice(), &[PrincipalKind::Member]].concat(),
        copy: member_data(),
        examples: vec![json!({}), json!({ "period": "7d" })],
        handler: handler(board),
        ..Tool::default()
    });
    let badge_create_tool = record_tool(Tool {
        name: "memberships.badges.create",
        title: "Create a badge",
        description: "Creates a badge, optionally awarded by a rule (on any or one course completed, a level reached, any or one group joined) and lasting some days.",
        input: z::object([
            ("name", z::string().max(80)),
            ("description", z::string().max(1000).optional()),
            ("icon", z::string().max(200).optional()),
            ("rule", badge_rule().optional()),
            ("expiresDays", z::number().int().min(1).max(3650).optional()),
        ]),
        output: badge_out_schema(),
        tables: vec!["membership_objects"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Create),
        copy: config_copy(),
        examples: vec![json!({ "name": "First course", "rule": { "on": "course-completed", "courseId": null } }), json!({ "name": "Helper" })],
        handler: handler(badge_create),
        ..Tool::default()
    });
    let badge_award_tool = record_tool(Tool {
        name: "memberships.badges.award",
        title: "Award a badge",
        description: "Awards a badge to Members, by hand or from a workflow. A Member holds each badge once: one who holds it already keeps it, and the answer names them (alreadyHeld); nothing changes for them.",
        input: z::object([("badgeId", ID.clone()), ("contactIds", z::array(ID.clone()).min(1).max(1000))]),
        output: z::object([("awards", z::array(award_out_schema())), ("alreadyHeld", z::array(ID.clone())), ("message", z::string().nullable())]),
        tables: vec!["membership_badge_awards"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        copy: member_data(),
        examples: vec![json!({ "badgeId": EXAMPLE_ID, "contactIds": [EXAMPLE_ID] })],
        handler: handler(badge_award),
        ..Tool::default()
    });
    let badge_revoke_tool = record_tool(Tool {
        name: "memberships.badges.revoke",
        title: "Revoke a badge",
        description: "Takes a badge from a Member: it disappears from their profile and posts everywhere. Undo gives it back.",
        input: z::object([("badgeId", ID.clone()), ("contactId", ID.clone())]),
        output: z::object([("badgeId", ID.clone()), ("contactId", ID.clone()), ("held", z::literal(json!(false)))]),
        tables: vec!["membership_badge_awards"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        copy: member_data(),
        examples: vec![json!({ "badgeId": EXAMPLE_ID, "contactId": EXAMPLE_ID })],
        handler: handler(badge_revoke),
        ..Tool::default()
    });
    let badge_list_tool = record_tool(Tool {
        name: "memberships.badges.list",
        title: "List badges",
        description: "The portal's badges, and the badges Members hold: a Member's own (or another Member's, as their profile shows them), staff's for any Member.",
        input: z::object([("contactIds", z::array(ID.clone()).max(200).optional())]),
        output: z::object([("badges", z::array(badge_out_schema())), ("awards", z::array(award_out_schema()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        principals: [PRINCIPALS.as_slice(), &[PrincipalKind::Member]].concat(),
        copy: member_data(),
        examples: vec![json!({}), json!({ "contactIds": [EXAMPLE_ID] })],
        handler: handler(badge_list),
        ..Tool::default()
    });
    vec![rules_update_tool, rules_get_tool, adjust_tool, board_tool, badge_create_tool, badge_award_tool, badge_revoke_tool, badge_list_tool]
}
