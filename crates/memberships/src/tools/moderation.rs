// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;
use std::sync::Arc;

use madops_base::attention::fix_page;
use madops_base::context::{ChangeLine, Ctx, kept};
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::kit::uuidv7;
use madops_base::record::{EXAMPLE_ID, PRINCIPALS, Place, db_of, forbidden, invalid, json_object, not_found, one, place_of, record_tool, rows, text};
use madops_base::seams::engine::{OpenDuty, close_duty, open_duty};
use madops_base::tenant::{PrincipalKind, operator_on_duty};
use madops_base::tool::{ActionClass, RoleAction, TakesAway, Tool, UndoRule, handler};
use madops_base::z;
use madops_base::z::Schema;
use serde_json::{Value, json};

use super::common::{ID, MEMBER, held_contacts, instant, require_contacts};
use super::portal::member_part;
use crate::access::held_member_here;
use crate::community::{GroupWrite, community_data, group_member, held_by, log_group_member, put_group_member, rule};
use crate::members::live_member;
use crate::posts::{POST_COLUMNS, PostPatch, PostRow, log_post, post_row, update_post};
use crate::store::{Find, MEMBERSHIPS, ObjectPatch, config_copy, get_object, log_object, member_data, patch_holds, update_object};
use crate::util::{at, event, iso, ms_of, with};
use crate::store::permission;

pub const OPERATOR_AFTER_MS: i64 = 24 * 3_600_000;

const HIDE_TOOL: &str = "memberships.posts.hide";

const REPORT_STATUSES: [&str; 3] = ["open", "dismissed", "actioned"];

fn report_out() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("communityId", ID.clone().nullable()),
        ("target", z::object([("kind", z::enumeration(&["post", "member", "dm"])), ("id", ID.clone())])),
        ("reason", z::string()),
        ("note", z::string().nullable()),
        ("status", z::enumeration(&REPORT_STATUSES)),
        ("createdAt", instant()),
        ("context", z::array(z::object([("id", ID.clone()), ("from", ID.clone()), ("body", z::string()), ("at", instant())]))),
        ("post", z::object([("id", ID.clone()), ("body", z::string()), ("authorId", ID.clone()), ("status", z::string())]).nullable()),
    ])
}

struct ReportRow {
    id: String,
    community_id: Option<String>,
    target_kind: String,
    target_id: String,
    reason: String,
    note: Option<String>,
    status: String,
    created_at: i64,
}

impl ReportRow {
    fn from_row(row: &Row) -> Self {
        Self {
            id: row.string("id"),
            community_id: row.str("community_id"),
            target_kind: row.string("target_kind"),
            target_id: row.string("target_id"),
            reason: row.string("reason"),
            note: row.str("note"),
            status: row.string("status"),
            created_at: ms_of(row, "created_at"),
        }
    }
}

const REPORT_COLUMNS: &str = "id, reporter_id, community_id, target_kind, target_id, reason, note, status, created_at";

fn review_key(post_id: &str) -> String {
    format!("memberships.review:{post_id}")
}

fn hosts_of(data: &Value) -> Value {
    data.get("hostIds").cloned().unwrap_or_else(|| json!([]))
}

async fn rules_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = get_object(db, &place, "community", input["communityId"].as_str().unwrap_or(""), Find { lock: true, trash: false }).await?;
    let rules = input["rules"].clone();
    let ids: Vec<String> = rules.as_array().into_iter().flatten().map(|r| r["id"].as_str().unwrap_or("").to_owned()).collect();
    if ids.iter().collect::<BTreeSet<_>>().len() != ids.len() {
        return Err(invalid("rules", "Each rule needs its own id.").into());
    }
    let patch = ObjectPatch { data: Some(with(&community_data(&before), vec![("rules", rules.clone())])), ..ObjectPatch::default() };
    if patch_holds(&before, &patch) {
        return Ok(kept(&ctx, json!({ "communityId": before.id, "rules": community_data(&before)["rules"] })));
    }
    let after = update_object(db, &place, &before, ctx.now(), patch).await?;
    log_object(&ctx, Some(&before), &after);
    Ok(json!({ "communityId": after.id, "rules": rules }))
}

async fn rules_test(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let community = get_object(db, &place, "community", input["communityId"].as_str().unwrap_or(""), Find::default()).await?;
    let days = input.get("joinedDaysAgo").and_then(Value::as_f64).unwrap_or(0.0);
    let joined = ctx.now() - (days * 86_400_000.0) as i64;
    let rules = community_data(&community)["rules"].as_array().cloned().unwrap_or_default();
    let hit = held_by(&rules, input["text"].as_str().unwrap_or(""), Some(joined), ctx.now(), false);
    Ok(json!({ "held": hit.is_some(), "rule": hit.as_ref().map(|h| h.rule.clone()), "reason": hit.as_ref().map(|h| h.reason.clone()) }))
}

async fn report_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    member_part(db, &place, "communities").await?;
    let post_id = input.get("postId").and_then(Value::as_str);
    let other_id = input.get("contactId").and_then(Value::as_str);
    let dm_id = input.get("dmId").and_then(Value::as_str);
    let others: Vec<String> = other_id.map(|o| vec![o.to_owned()]).unwrap_or_default();
    let contact_id = held_member_here(&ctx, db, &place, &others).await?;
    if [post_id, other_id, dm_id].iter().filter(|t| t.is_some()).count() != 1 {
        return Err(invalid("postId", "Report one thing: a post, a Member or a message.").into());
    }
    let (kind, target_id, community_id) = if let Some(post_id) = post_id {
        let Some(post) = post_row(db, &place, post_id, false).await? else { return Err(not_found().into()) };
        ("post", post.id, post.community_id)
    } else if let Some(dm_id) = dm_id {
        let dm = one(
            db,
            "SELECT id, to_contact_id, community_id FROM membership_dms WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            &[text(&place.sub_account_id), text(&place.account_id), text(dm_id)],
        )
        .await?;
        let Some(dm) = dm.filter(|d| d.string("to_contact_id") == contact_id) else { return Err(not_found().into()) };
        ("dm", dm.string("id"), dm.str("community_id"))
    } else {
        let other = require_contacts(&ctx, db, &place, &[other_id.unwrap_or("").to_owned()]).await?.into_iter().next().unwrap_or_default();
        live_member(db, &place, &other, false).await?;
        ("member", other, None)
    };
    let already = one(
        db,
        "SELECT id FROM membership_reports WHERE sub_account_id = $1 AND account_id = $2 AND reporter_id = $3 AND target_kind = $4 AND target_id = $5",
        &[text(&place.sub_account_id), text(&place.account_id), text(&contact_id), text(kind), text(&target_id)],
    )
    .await?;
    if already.is_some() {
        let path = if post_id.is_some() {
            "postId"
        } else if dm_id.is_some() {
            "dmId"
        } else {
            "contactId"
        };
        return Err(invalid(path, "You already reported this; the moderators have it. No second report is made.").into());
    }
    let id = uuidv7();
    let reason = input["reason"].as_str().unwrap_or("").to_owned();
    db.query(
        "INSERT INTO membership_reports (sub_account_id, account_id, id, reporter_id, community_id, target_kind, target_id, reason, note, created_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(&id),
            text(&contact_id),
            Param::from(community_id.clone()),
            text(kind),
            text(&target_id),
            text(&reason),
            Param::from(input.get("note").and_then(Value::as_str).map(str::to_owned)),
            at(ctx.now()),
        ],
    )
    .await?;
    let hosts = match &community_id {
        None => json!([]),
        Some(c) => hosts_of(&community_data(&get_object(db, &place, "community", c, Find { lock: false, trash: true }).await?)),
    };
    ctx.activity.change(ChangeLine::new("membership-report", id.clone(), None, Some(json_object(&json!({ "target": kind, "targetId": target_id, "reason": reason }))), None, 1));
    if kind == "post" {
        open_duty(
            db,
            &OpenDuty {
                tool: HIDE_TOOL.to_owned(),
                object_id: target_id.clone(),
                input: json_object(&json!({ "id": target_id, "neutralOnly": true })),
                title: "A reported post open for 24 hours".to_owned(),
                opens_at_ms: ctx.now() + OPERATOR_AFTER_MS,
            },
        )
        .await?;
    }
    event(
        &ctx,
        "memberships.report.created",
        None,
        json!({
            "reportId": id,
            "communityId": community_id,
            "target": kind,
            "reason": reason,
            "notify": { "userIds": hosts, "module": MEMBERSHIPS, "title": "A report needs a look", "body": format!("A Member reported a {kind} as {reason}."), "recordId": community_id, "recordKind": "community-reports" },
        }),
    );
    Ok(json!({ "id": id, "received": true }))
}

async fn reports_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mut values = vec![text(&place.sub_account_id), text(&place.account_id)];
    let mut wheres: Vec<String> = Vec::new();
    if let Some(status) = input.get("status").and_then(Value::as_str) {
        values.push(text(status));
        wheres.push(format!("status = ${}", values.len()));
    }
    if let Some(community_id) = input.get("communityId").and_then(Value::as_str) {
        values.push(text(community_id));
        wheres.push(format!("community_id = ${}", values.len()));
    }
    let extra = wheres.iter().map(|w| format!("AND {w}")).collect::<Vec<_>>().join(" ");
    let found: Vec<ReportRow> = rows(
        db,
        &format!("SELECT {REPORT_COLUMNS} FROM membership_reports WHERE sub_account_id = $1 AND account_id = $2 {extra}\n          ORDER BY (status = 'open') DESC, created_at LIMIT 500"),
        &values,
    )
    .await?
    .iter()
    .map(ReportRow::from_row)
    .collect();
    let mut out = Vec::new();
    for r in &found {
        let mut context_dms: Vec<Value> = Vec::new();
        let mut post = Value::Null;
        if r.target_kind == "dm" {
            let dm = one(
                db,
                "SELECT from_contact_id, to_contact_id, created_at FROM membership_dms WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                &[text(&place.sub_account_id), text(&place.account_id), text(&r.target_id)],
            )
            .await?;
            if let Some(dm) = dm {
                let thread = rows(
                    db,
                    "SELECT id, from_contact_id, body, created_at FROM membership_dms WHERE sub_account_id = $1 AND account_id = $2\n                 AND least(from_contact_id, to_contact_id) = least($3::uuid, $4::uuid) AND greatest(from_contact_id, to_contact_id) = greatest($3::uuid, $4::uuid)\n                 AND (created_at, id) <= ($5, $6::uuid) ORDER BY created_at DESC, id DESC LIMIT 3",
                    &[
                        text(&place.sub_account_id),
                        text(&place.account_id),
                        text(dm.string("from_contact_id")),
                        text(dm.string("to_contact_id")),
                        at(ms_of(&dm, "created_at")),
                        text(&r.target_id),
                    ],
                )
                .await?;
                context_dms = thread
                    .iter()
                    .rev()
                    .map(|m| json!({ "id": m.string("id"), "from": m.string("from_contact_id"), "body": m.string("body"), "at": iso(ms_of(m, "created_at")) }))
                    .collect();
            }
        }
        if r.target_kind == "post" {
            let p = one(
                db,
                &format!("SELECT {POST_COLUMNS} FROM membership_posts p WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.id = $3"),
                &[text(&place.sub_account_id), text(&place.account_id), text(&r.target_id)],
            )
            .await?;
            if let Some(p) = p.map(|p| PostRow::from_row(&p)) {
                post = json!({ "id": p.id, "body": p.body, "authorId": p.author_id, "status": p.status });
            }
        }
        out.push(json!({
            "id": r.id,
            "communityId": r.community_id,
            "target": { "kind": r.target_kind, "id": r.target_id },
            "reason": r.reason,
            "note": r.note,
            "status": r.status,
            "createdAt": iso(r.created_at),
            "context": context_dms,
            "post": post,
        }));
    }
    Ok(json!({ "reports": out }))
}

async fn ban_from_group(ctx: &Ctx, db: &Db, place: &Place, community_id: &str, contact_id: &str) -> Result<(), Error> {
    let before = group_member(db, place, community_id, contact_id, true).await?;
    if before.as_ref().is_some_and(|b| b.status == "banned") {
        return Ok(());
    }
    let after = put_group_member(
        db,
        place,
        ctx.now(),
        community_id,
        contact_id,
        GroupWrite {
            status: "banned".to_owned(),
            answers: before.as_ref().map(|b| b.answers.clone()).filter(|a| !a.is_null()).unwrap_or_else(|| json!([])),
            terms_accepted_at: before.as_ref().and_then(|b| b.terms_accepted_at),
            joined_at: before.as_ref().and_then(|b| b.joined_at),
            left_at: Some(ctx.now()),
            welcomed_at: before.as_ref().and_then(|b| b.welcomed_at),
        },
    )
    .await?;
    log_group_member(ctx, before.as_ref(), &after).await?;
    let posts = rows(
        db,
        &format!(
            "SELECT {POST_COLUMNS} FROM membership_posts p WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.community_id = $3 AND p.author_kind = 'member' AND p.author_id = $4 AND p.status = 'visible' AND p.deleted_at IS NULL FOR UPDATE"
        ),
        &[text(&place.sub_account_id), text(&place.account_id), text(community_id), text(contact_id)],
    )
    .await?;
    for p in posts.iter().map(PostRow::from_row) {
        let hidden = update_post(db, place, &p, ctx.now(), PostPatch { status: Some("hidden".to_owned()), ..PostPatch::default() }).await?;
        log_post(ctx, Some(&p), &hidden);
    }
    Ok(())
}

async fn reports_decide(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let report = one(
        db,
        &format!("SELECT {REPORT_COLUMNS} FROM membership_reports WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE"),
        &[text(&place.sub_account_id), text(&place.account_id), text(input["id"].as_str().unwrap_or(""))],
    )
    .await?;
    let Some(report) = report.map(|r| ReportRow::from_row(&r)) else { return Err(not_found().into()) };
    let action = input["action"].as_str().unwrap_or("");
    let status = if action == "dismiss" { "dismissed" } else { "actioned" };
    if report.status == status {
        return Ok(kept(&ctx, json!({ "id": report.id, "status": status })));
    }
    if action == "hide" {
        if report.target_kind != "post" {
            return Err(invalid("action", "Only a reported post can be hidden.").into());
        }
        if let Some(before) = post_row(db, &place, &report.target_id, true).await?.filter(|p| p.status != "hidden") {
            let after = update_post(db, &place, &before, ctx.now(), PostPatch { status: Some("hidden".to_owned()), ..PostPatch::default() }).await?;
            log_post(&ctx, Some(&before), &after);
        }
    }
    if action == "ban" {
        let post = if report.target_kind == "post" { post_row(db, &place, &report.target_id, false).await? } else { None };
        let who = if report.target_kind == "member" {
            Some(report.target_id.clone())
        } else {
            post.filter(|p| p.author_kind == "member").map(|p| p.author_id)
        };
        let (Some(who), Some(community_id)) = (who.filter(|w| !w.is_empty()), &report.community_id) else {
            return Err(invalid("action", "Only a Member reported in a group can be banned from it; a host or staff post is hidden instead.").into());
        };
        ban_from_group(&ctx, db, &place, community_id, &who).await?;
    }
    db.query(
        "UPDATE membership_reports SET status = $4, decision = $5::jsonb, decided_at = $6, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(&report.id), text(status), Param::json(&json!({ "action": action })), at(ctx.now())],
    )
    .await?;
    ctx.activity.change(ChangeLine::new("membership-report", report.id.clone(), Some(json_object(&json!({ "status": report.status }))), Some(json_object(&json!({ "status": status }))), Some(1), 2));
    if report.target_kind == "post" {
        let open = one(
            db,
            "SELECT count(*)::text AS n FROM membership_reports WHERE sub_account_id = $1 AND account_id = $2 AND target_kind = 'post' AND target_id = $3 AND status = 'open'",
            &[text(&place.sub_account_id), text(&place.account_id), text(&report.target_id)],
        )
        .await?;
        if open.map_or(0, |r| madops_base::shared::js::number(&r.string("n")) as i64) == 0 {
            event(&ctx, "memberships.post.reviewed", None, json!({ "postId": report.target_id, "attentionResolved": review_key(&report.target_id) }));
            close_duty(db, HIDE_TOOL, &report.target_id).await?;
        }
    }
    Ok(json!({ "id": report.id, "status": status }))
}

async fn blocks_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let wanted = input["contactId"].as_str().unwrap_or("").to_owned();
    let me = held_member_here(&ctx, db, &place, std::slice::from_ref(&wanted)).await?;
    let other = require_contacts(&ctx, db, &place, std::slice::from_ref(&wanted)).await?.into_iter().next();
    let Some(other) = other.filter(|o| *o != me) else { return Err(invalid("contactId", "You cannot block yourself.").into()) };
    live_member(db, &place, &other, false).await?;
    let want = input.get("blocked") != Some(&Value::Bool(false));
    let has = one(
        db,
        "SELECT blocked_id FROM membership_blocks WHERE sub_account_id = $1 AND account_id = $2 AND blocker_id = $3 AND blocked_id = $4",
        &[text(&place.sub_account_id), text(&place.account_id), text(&me), text(&other)],
    )
    .await?;
    if has.is_some() == want {
        return Ok(kept(&ctx, json!({ "contactId": wanted, "blocked": want })));
    }
    if want {
        db.query(
            "INSERT INTO membership_blocks (sub_account_id, account_id, blocker_id, blocked_id, created_at) VALUES ($1, $2, $3, $4, $5)",
            &[text(&place.sub_account_id), text(&place.account_id), text(&me), text(&other), at(ctx.now())],
        )
        .await?;
    } else {
        db.query(
            "DELETE FROM membership_blocks WHERE sub_account_id = $1 AND account_id = $2 AND blocker_id = $3 AND blocked_id = $4",
            &[text(&place.sub_account_id), text(&place.account_id), text(&me), text(&other)],
        )
        .await?;
    }
    ctx.activity.change(ChangeLine::new("membership-block", other.clone(), Some(json_object(&json!({ "blocked": !want }))), Some(json_object(&json!({ "blocked": want }))), Some(1), 1));
    Ok(json!({ "contactId": wanted, "blocked": want }))
}

async fn bans_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let community_id = input["communityId"].as_str().unwrap_or("").to_owned();
    let contact_id = input["contactId"].as_str().unwrap_or("").to_owned();
    get_object(db, &place, "community", &community_id, Find::default()).await?;
    held_contacts(&ctx, db, &place, std::slice::from_ref(&contact_id)).await?;
    let out = json!({ "communityId": community_id, "contactId": contact_id, "status": "banned" });
    let before = group_member(db, &place, &community_id, &contact_id, false).await?;
    if before.is_some_and(|b| b.status == "banned") {
        return Ok(kept(&ctx, out));
    }
    ban_from_group(&ctx, db, &place, &community_id, &contact_id).await?;
    Ok(out)
}

fn hide_out(p: &PostRow) -> Value {
    json!({ "id": p.id, "status": p.status, "hiddenFromNeutralApps": p.hidden_neutral_at.is_some() })
}

async fn hide(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let principal = &ctx.tenant.principal;
    let operator = operator_on_duty(principal).is_some() || principal.kind == PrincipalKind::Operator;
    if !operator && principal.kind == PrincipalKind::Member {
        return Err(forbidden("Only staff hide posts; report it instead (memberships.reports.create).", None).into());
    }
    let Some(before) = post_row(db, &place, input["id"].as_str().unwrap_or(""), true).await? else { return Err(not_found().into()) };
    if operator || input.get("neutralOnly") == Some(&Value::Bool(true)) {
        if operator {
            let open = one(
                db,
                "SELECT min(created_at) AS created_at FROM membership_reports WHERE sub_account_id = $1 AND account_id = $2 AND target_kind = 'post' AND target_id = $3 AND status = 'open' HAVING count(*) > 0",
                &[text(&place.sub_account_id), text(&place.account_id), text(&before.id)],
            )
            .await?;
            let waited = open.is_some_and(|o| ctx.now() - ms_of(&o, "created_at") >= OPERATOR_AFTER_MS);
            if !waited {
                return Err(forbidden("The business's moderators have the first 24 hours of a report; nothing changed.", None).into());
            }
        }
        let want = input.get("hidden") != Some(&Value::Bool(false));
        if before.hidden_neutral_at.is_some() == want {
            return Ok(kept(&ctx, hide_out(&before)));
        }
        let after = update_post(db, &place, &before, ctx.now(), PostPatch { hidden_neutral_at: Some(if want { Some(ctx.now()) } else { None }), ..PostPatch::default() }).await?;
        log_post(&ctx, Some(&before), &after);
        if operator && want {
            let hosts = match &before.community_id {
                None => json!([]),
                Some(c) => hosts_of(&community_data(&get_object(db, &place, "community", c, Find { lock: false, trash: true }).await?)),
            };
            let path = match &before.community_id {
                None => "memberships/communities".to_owned(),
                Some(c) => format!("memberships/communities/{c}?section=moderation"),
            };
            event(
                &ctx,
                "memberships.post.hidden-neutral",
                None,
                json!({
                    "postId": before.id,
                    "attention": {
                        "key": review_key(&before.id),
                        "kind": "memberships-review",
                        "title": "Review a reported post",
                        "detail": "It was hidden after its report waited 24 hours",
                        "about": { "kind": "membership-post", "id": before.id },
                        "fix": { "label": "Open the reports", "tool": null, "input": null, "url": fix_page(ctx.tenant.sub_account_id.as_deref(), &path) },
                        "deadline": null,
                        "right": { "module": MEMBERSHIPS, "action": "edit" },
                    },
                    "notify": { "userIds": hosts, "module": MEMBERSHIPS, "title": "A reported post needs a review", "recordId": before.community_id, "recordKind": "community-reports" },
                }),
            );
        }
        return Ok(hide_out(&after));
    }
    let status = if input.get("hidden") == Some(&Value::Bool(false)) { "visible" } else { "hidden" };
    if before.status == status {
        return Ok(kept(&ctx, hide_out(&before)));
    }
    let after = update_post(db, &place, &before, ctx.now(), PostPatch { status: Some(status.to_owned()), ..PostPatch::default() }).await?;
    log_post(&ctx, Some(&before), &after);
    Ok(hide_out(&after))
}

pub fn tools() -> Vec<Tool> {
    let rules_update_tool = record_tool(Tool {
        name: "memberships.moderation.rules.update",
        title: "Set a group's moderation rules",
        description: "Sets a group's moderation rules, each on or off: words it holds posts for, and links from Members who joined within some days. Try a rule in memberships.moderation.rules.test before turning it on.",
        input: z::object([("communityId", ID.clone()), ("rules", z::array(rule()).max(50))]),
        output: z::object([("communityId", ID.clone()), ("rules", z::array(rule()))]),
        tables: vec!["membership_objects"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        copy: config_copy(),
        examples: vec![json!({ "communityId": EXAMPLE_ID, "rules": [{ "id": "links", "kind": "links-from-new-members", "days": 7, "on": false }] })],
        handler: handler(rules_update),
        ..Tool::default()
    });
    let rules_test_tool = record_tool(Tool {
        name: "memberships.moderation.rules.test",
        title: "Try a group's moderation rules",
        description: "The 'try your rules' box: whether a post with this text, from a Member who joined some days ago, would be held, and by which rule, whether or not the rule is on yet.",
        input: z::object([("communityId", ID.clone()), ("text", z::string().max(20_000)), ("joinedDaysAgo", z::number().int().min(0).max(10_000).optional())]),
        output: z::object([("held", z::boolean()), ("rule", z::string().nullable()), ("reason", z::string().nullable())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        copy: config_copy(),
        examples: vec![json!({ "communityId": EXAMPLE_ID, "text": "see my site at example.com" })],
        handler: handler(rules_test),
        ..Tool::default()
    });
    let report_create_tool = record_tool(Tool {
        name: "memberships.reports.create",
        title: "Report a post, a Member or a message",
        description: "A Member reports a post or comment, a Member or a direct message they received, with a reason. It reaches the group's moderators at once; one still open after 24 hours reaches our Operators too. A Member reports the same thing once.",
        input: z::object([
            ("postId", ID.clone().optional()),
            ("contactId", ID.clone().optional()),
            ("dmId", ID.clone().optional()),
            ("reason", z::enumeration(&["harassment", "spam", "hate", "violence", "sexual", "self-harm", "other"])),
            ("note", z::string().max(2000).optional()),
        ]),
        output: z::object([("id", ID.clone()), ("received", z::literal(json!(true)))]),
        tables: vec!["membership_reports", "operator_duties"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A report stays once made; staff dismiss it."),
        permission: permission(RoleAction::Create),
        principals: MEMBER.to_vec(),
        copy: member_data(),
        examples: vec![json!({ "postId": EXAMPLE_ID, "reason": "harassment" })],
        handler: handler(report_create),
        ..Tool::default()
    });
    let reports_list_tool = record_tool(Tool {
        name: "memberships.reports.list",
        title: "List reports to moderate",
        description: "Reports for the business's moderators, open first: the reported post, or for a reported message that message and the two before it in its thread, and nothing else of Members' messages.",
        input: z::object([("status", z::enumeration(&REPORT_STATUSES).optional()), ("communityId", ID.clone().optional())]),
        output: z::object([("reports", z::array(report_out()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        copy: member_data(),
        examples: vec![json!({}), json!({ "status": "open" })],
        handler: handler(reports_list),
        ..Tool::default()
    });
    let reports_decide_tool = record_tool(Tool {
        name: "memberships.reports.decide",
        title: "Decide on a report",
        description: "A moderator decides a report: dismiss it, or act on it (hide the reported post, or ban the reported Member from the group). Undo reopens it.",
        input: z::object([("id", ID.clone()), ("action", z::enumeration(&["dismiss", "hide", "ban"]))]),
        output: report_out().pick(&["id", "status"]),
        tables: vec!["membership_reports", "membership_posts", "membership_group_members", "operator_duties"],
        action_class: ActionClass::Compensatable,
        takes_away: TakesAway::when(|input| input["action"] == "ban"),
        undo: UndoRule::none("Show the post again or lift the ban through their own tools."),
        permission: permission(RoleAction::Edit),
        copy: member_data(),
        examples: vec![json!({ "id": EXAMPLE_ID, "action": "dismiss" })],
        handler: handler(reports_decide),
        ..Tool::default()
    });
    let blocks_create_tool = record_tool(Tool {
        name: "memberships.blocks.create",
        title: "Block a Member",
        description: "A Member blocks another Member (or unblocks them: blocked false): the blocked Member's posts, comments and messages are hidden from them everywhere, and the blocked Member is not told.",
        input: z::object([("contactId", ID.clone()), ("blocked", z::boolean().optional())]),
        output: z::object([("contactId", ID.clone()), ("blocked", z::boolean())]),
        tables: vec!["membership_blocks"],
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("Unblock with blocked: false."),
        permission: permission(RoleAction::Create),
        principals: MEMBER.to_vec(),
        copy: member_data(),
        examples: vec![json!({ "contactId": EXAMPLE_ID })],
        handler: handler(blocks_create),
        ..Tool::default()
    });
    let bans_create_tool = record_tool(Tool {
        name: "memberships.bans.create",
        title: "Ban a Member from a group",
        description: "Bans a Member from a group: they lose access at once, their posts there are hidden, and they cannot ask to join again. Undo lifts the ban and shows their posts again.",
        input: z::object([("communityId", ID.clone()), ("contactId", ID.clone())]),
        output: z::object([("communityId", ID.clone()), ("contactId", ID.clone()), ("status", z::literal(json!("banned")))]),
        tables: vec!["membership_group_members", "membership_posts"],
        action_class: ActionClass::Reversible,
        takes_away: TakesAway::Yes,
        permission: permission(RoleAction::Edit),
        copy: member_data(),
        examples: vec![json!({ "communityId": EXAMPLE_ID, "contactId": EXAMPLE_ID })],
        handler: handler(bans_create),
        ..Tool::default()
    });
    let hide_tool = record_tool(Tool {
        name: HIDE_TOOL,
        title: "Hide a post",
        description: "Staff hide a post or comment (or show it again: hidden false): it disappears for Members, and undo shows it again. Members report a post instead. Our Operators may only hide a post from the neutral member apps (neutralOnly), and only once a Member's report on it has been open for 24 hours; that is logged and puts a review in the business's Needs attention.",
        input: z::object([("id", ID.clone()), ("hidden", z::boolean().optional()), ("neutralOnly", z::boolean().optional())]),
        output: z::object([("id", ID.clone()), ("status", z::enumeration(&["visible", "held", "hidden", "removed"])), ("hiddenFromNeutralApps", z::boolean())]),
        tables: vec!["membership_posts"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        principals: [PRINCIPALS.as_slice(), &[PrincipalKind::Member, PrincipalKind::Operator]].concat(),
        copy: member_data(),
        limited_object: Some(Arc::new(|input: Value, _ctx: Ctx| Box::pin(async move { Ok(input.get("id").and_then(Value::as_str).map(str::to_owned)) }))),
        examples: vec![json!({ "id": EXAMPLE_ID }), json!({ "id": EXAMPLE_ID, "hidden": false })],
        handler: handler(hide),
        ..Tool::default()
    });
    vec![rules_update_tool, rules_test_tool, report_create_tool, reports_list_tool, reports_decide_tool, blocks_create_tool, bans_create_tool, hide_tool]
}
