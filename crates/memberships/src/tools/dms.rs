// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;

use madops_base::attention::fix_page;
use madops_base::context::{ChangeLine, Ctx, NestedCallOptions, kept};
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::event_jobs::event_job_input;
use madops_base::js::truthy;
use madops_base::kit::uuidv7;
use madops_base::record::access::{require_staff, user_in_sub_account};
use madops_base::record::country::place_language;
use madops_base::record::kinds::standard_values;
use madops_base::record::{EXAMPLE_ID, PRINCIPALS, Place, db_of, forbidden, hold_records, invalid, json_object, not_found, one, place_of, record_tool, rows, text};
use madops_base::shared::js;
use madops_base::shared::words;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, RoleAction, Tool, UndoRule, WhenPaused, handler};
use madops_base::z;
use madops_base::z::Schema;
use serde_json::{Value, json};

use super::common::{ID, MEMBER, instant, require_contacts, visible_contacts};
use super::portal::member_part;
use crate::access::{held_member_here, member_here, opened_for};
use crate::community::{GroupMemberRow, GroupWrite, blocked_by, community_data, group_member, in_group, joined, log_group_member, members_in, put_group_member, step};
use crate::files::no_exports;
use crate::members::{Shown, contact_name, is_member, member_row, shown_key, shown_names};
use crate::portal::{PORTAL_URL_CALLS, portal_action, portal_of_place, portal_url};
use crate::store::{Find, ListOptions, MEMBERSHIPS, ObjectPatch, ObjectRow, config_copy, get_object, list_objects, log_object, member_data, patch_holds, update_object};
use crate::util::{at, iso, ms_of};
use crate::store::permission;

const DM_LINE: &str = "membership-dm";
const DM_SENT: &str = "memberships.dm.sent";
const MESSAGES_PURPOSE: &str = "informational:portal-messages";
const HOUR_MS: i64 = 3_600_000;

fn dm_out_schema() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("from", z::object([("kind", z::enumeration(&["member", "user"])), ("id", ID.clone()), ("name", z::string().nullable())])),
        ("to", ID.clone()),
        ("toName", z::string().nullable()),
        ("body", z::string()),
        ("at", instant()),
    ])
}

struct DmRow {
    id: String,
    from_kind: String,
    from_contact_id: String,
    to_contact_id: String,
    body: String,
    delivered: bool,
    created_at: i64,
}

impl DmRow {
    fn from_row(row: &Row) -> Self {
        Self {
            id: row.string("id"),
            from_kind: row.string("from_kind"),
            from_contact_id: row.string("from_contact_id"),
            to_contact_id: row.string("to_contact_id"),
            body: row.string("body"),
            delivered: row.bool("delivered").unwrap_or(false),
            created_at: ms_of(row, "created_at"),
        }
    }
}

fn shown_of(kind: &str, id: &str) -> Shown {
    if kind == "user" { Shown::user(id) } else { Shown::member(id) }
}

async fn dms_out(db: &Db, place: &Place, found: &[DmRow]) -> Result<Vec<Value>, Error> {
    let people: Vec<Shown> = found.iter().flat_map(|d| [shown_of(&d.from_kind, &d.from_contact_id), Shown::member(&d.to_contact_id)]).collect();
    let names = shown_names(db, place, &people).await?;
    let name = |kind: &str, id: &str| names.get(&shown_key(kind, id)).cloned().flatten();
    Ok(found
        .iter()
        .map(|d| {
            json!({
                "id": d.id,
                "from": { "kind": d.from_kind, "id": d.from_contact_id, "name": name(&d.from_kind, &d.from_contact_id) },
                "to": d.to_contact_id,
                "toName": name("member", &d.to_contact_id),
                "body": d.body,
                "at": iso(d.created_at),
            })
        })
        .collect())
}

struct Shared {
    any: bool,
    open: Vec<ObjectRow>,
    banned: bool,
}

async fn shared_groups(db: &Db, place: &Place, me: &str, other: &str, at_ms: i64) -> Result<Shared, Error> {
    let mine = opened_for(db, place, me, at_ms).await?;
    let theirs = opened_for(db, place, other, at_ms).await?;
    let groups = list_objects(db, place, "community", ListOptions::default()).await?;
    let mut shared = Vec::new();
    let mut banned = false;
    for g in groups {
        let a = group_member(db, place, &g.id, me, false).await?;
        let b = group_member(db, place, &g.id, other, false).await?;
        if a.as_ref().is_some_and(|a| a.status == "banned") {
            banned = true;
        }
        if in_group(a.as_ref().map(|r| r.status.as_str()), &mine, &g.id) && in_group(b.as_ref().map(|r| r.status.as_str()), &theirs, &g.id) {
            shared.push(g);
        }
    }
    let any = !shared.is_empty();
    let open = shared.into_iter().filter(|g| truthy(&community_data(g)["allowDms"])).collect();
    Ok(Shared { any, open, banned })
}

fn welcome_host_key(community_id: &str) -> String {
    format!("memberships.welcome-host:{community_id}")
}

pub async fn welcome(ctx: &Ctx, db: &Db, place: &Place, community: &ObjectRow, row: &GroupMemberRow) -> Result<(), Error> {
    let d = community_data(community);
    let w = &d["welcome"];
    let message = w["message"].as_str().unwrap_or("");
    if !truthy(&w["on"]) || js::trim(message).is_empty() || row.welcomed_at.is_some() || !joined(&row.status) {
        return Ok(());
    }
    let owner = d["ownerId"].as_str().map(str::to_owned);
    let mut host = w["hostId"].as_str().map(str::to_owned);
    if let Some(h) = &host {
        if !user_in_sub_account(db, place, h).await?.ok {
            crate::util::event(
                ctx,
                "memberships.welcome.host-gone",
                None,
                json!({
                    "communityId": community.id,
                    "attention": {
                        "key": welcome_host_key(&community.id),
                        "kind": "memberships-welcome-host",
                        "title": format!("Pick a new welcome host for {}", community.name),
                        "detail": "Its welcome host no longer works here, so its owner sends the welcome.",
                        "about": { "kind": "membership-community", "id": community.id },
                        "fix": {
                            "label": "Choose a new welcome host",
                            "tool": "memberships.welcome.update",
                            "input": { "communityId": community.id },
                            "url": fix_page(ctx.tenant.sub_account_id.as_deref(), &format!("memberships/communities/{}?section=welcome", community.id)),
                        },
                        "deadline": null,
                        "right": { "module": MEMBERSHIPS, "action": "edit" },
                    },
                }),
            );
            host = owner.clone();
        }
    }
    let Some(host) = host.or(owner) else { return Ok(()) };
    db.query(
        "INSERT INTO membership_dms (sub_account_id, account_id, id, from_kind, from_contact_id, to_contact_id, community_id, body, created_at) VALUES ($1, $2, $3, 'user', $4, $5, $6, $7, $8)",
        &[text(&place.sub_account_id), text(&place.account_id), text(uuidv7()), text(&host), text(&row.contact_id), text(&community.id), text(message), at(ctx.now())],
    )
    .await?;
    let after = put_group_member(db, place, ctx.now(), &community.id, &row.contact_id, GroupWrite { welcomed_at: Some(ctx.now()), ..GroupWrite::of(row) }).await?;
    log_group_member(ctx, Some(row), &after).await?;
    Ok(())
}

async fn steps_done(db: &Db, place: &Place, community: &ObjectRow, contact_id: &str) -> Result<BTreeMap<String, bool>, Error> {
    let steps = community_data(community)["welcome"]["steps"].as_array().cloned().unwrap_or_default();
    let posted = one(
        db,
        "SELECT count(*)::text AS n FROM membership_posts WHERE sub_account_id = $1 AND account_id = $2 AND community_id = $3 AND author_kind = 'member' AND author_id = $4 AND kind = 'post' AND status = 'visible' AND deleted_at IS NULL",
        &[text(&place.sub_account_id), text(&place.account_id), text(&community.id), text(contact_id)],
    )
    .await?;
    let posts = posted.map_or(0.0, |r| js::number(&r.string("n")));
    let mut done = BTreeMap::new();
    for s in &steps {
        let id = s["id"].as_str().unwrap_or("").to_owned();
        let kind = s["kind"].as_str().unwrap_or("");
        let value = if kind == "introduce" || kind == "post" {
            posts > 0.0
        } else if let (true, Some(lesson_id)) = (kind == "lesson", s["lessonId"].as_str()) {
            let p = one(
                db,
                "SELECT completed_at FROM membership_progress WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND lesson_id = $4",
                &[text(&place.sub_account_id), text(&place.account_id), text(contact_id), text(lesson_id)],
            )
            .await?;
            p.and_then(|p| p.ms("completed_at")).is_some()
        } else if kind == "event" {
            let r = one(
                db,
                "SELECT count(*)::text AS n FROM membership_rsvps WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND answer = 'going'",
                &[text(&place.sub_account_id), text(&place.account_id), text(contact_id)],
            )
            .await?;
            r.map_or(0.0, |r| js::number(&r.string("n"))) > 0.0
        } else {
            false
        };
        done.insert(id, value);
    }
    Ok(done)
}

const DM_COLUMNS: &str = "id, from_kind, from_contact_id, to_contact_id, body, delivered, created_at";

async fn send(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    member_part(db, &place, "communities").await?;
    let to_id = input["toContactId"].as_str().unwrap_or("").to_owned();
    let me = held_member_here(&ctx, db, &place, std::slice::from_ref(&to_id)).await?;
    let body = js::trim(input["body"].as_str().unwrap_or("")).to_owned();
    if body.is_empty() {
        return Err(invalid("body", "The message needs text.").into());
    }
    let attachments = input.get("attachments").cloned().unwrap_or(json!([]));
    no_exports(db, &place, &attachments).await?;
    let to = require_contacts(&ctx, db, &place, std::slice::from_ref(&to_id)).await?.into_iter().next();
    let Some(to) = to.filter(|t| *t != me) else { return Err(invalid("toContactId", "Message another Member.").into()) };
    let shared = shared_groups(db, &place, &me, &to, ctx.now()).await?;
    if !shared.any {
        return Err(forbidden(if shared.banned { "You cannot send messages from a group you are banned from." } else { "You can message only Members of a group you share." }, None).into());
    }
    if shared.open.is_empty() {
        return Err(forbidden("Messages are off in this group; nothing was sent.", None).into());
    }
    let blocked = blocked_by(db, &place, &to).await?.contains(&me);
    let sql = format!(
        "INSERT INTO membership_dms (sub_account_id, account_id, id, from_kind, from_contact_id, to_contact_id, community_id, body, attachments, delivered, created_at)\n         VALUES ($1, $2, $3, 'member', $4, $5, $6, $7, $8::jsonb, $9, $10) RETURNING {DM_COLUMNS}"
    );
    let row = one(
        db,
        &sql,
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(uuidv7()),
            text(&me),
            text(&to),
            Param::from(shared.open.first().map(|g| g.id.clone())),
            text(&body),
            Param::json(&attachments),
            Param::from(!blocked),
            at(ctx.now()),
        ],
    )
    .await?;
    let row = row.map(|r| DmRow::from_row(&r)).ok_or_else(|| Error::other("a new message came back empty"))?;
    if !blocked {
        crate::util::event(&ctx, DM_SENT, Some((DM_LINE, &row.id)), json!({}));
    }
    ctx.activity.change(ChangeLine::new(DM_LINE, row.id.clone(), None, Some(json_object(&json!({ "from": me, "to": to }))), None, 1));
    dms_out(db, &place, &[row]).await?.into_iter().next().ok_or_else(|| Error::other("a new message read back empty"))
}

async fn tell(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nothing = |skipped: &str| Ok(kept(&ctx, json!({ "sent": false, "skipped": skipped })));
    let Some(id) = input.get("recordId").and_then(Value::as_str).filter(|_| input["recordKind"] == DM_LINE) else { return nothing("The event names no message.") };
    let sql = format!("SELECT {DM_COLUMNS} FROM membership_dms WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND from_kind = 'member' AND delivered AND deleted_at IS NULL");
    let found = one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(id)]).await?;
    let Some(dm) = found.map(|r| DmRow::from_row(&r)) else { return nothing("The message is gone.") };
    let earlier = one(
        db,
        "SELECT id FROM membership_dms WHERE sub_account_id = $1 AND account_id = $2 AND from_kind = 'member' AND from_contact_id = $3 AND to_contact_id = $4 AND deleted_at IS NULL AND (created_at, id) < ($5, $6) AND created_at > $7 LIMIT 1",
        &[text(&place.sub_account_id), text(&place.account_id), text(&dm.from_contact_id), text(&dm.to_contact_id), at(dm.created_at), text(&dm.id), at(dm.created_at - HOUR_MS)],
    )
    .await?;
    if earlier.is_some() {
        return nothing("They were told of this conversation within the hour.");
    }
    hold_records(db, &place, std::slice::from_ref(&dm.to_contact_id)).await?;
    if !is_member(member_row(db, &place, &dm.to_contact_id, false).await?.as_ref()) {
        return nothing("The Member left the portal.");
    }
    let portal = portal_of_place(db, &place, false).await?;
    if !truthy(&portal.settings["enabled"]) || !portal.published || !truthy(&portal.settings["parts"]["communities"]) {
        return nothing("The portal does not show groups.");
    }
    let reach = standard_values(db, &place, "contact", std::slice::from_ref(&dm.to_contact_id), &["email".to_owned()], false).await?;
    if reach.get(&dm.to_contact_id).and_then(|r| r.get("email")).and_then(Value::as_str).unwrap_or("").is_empty() {
        return nothing("The Member has no email.");
    }
    let names = shown_names(db, &place, &[Shown::member(&dm.from_contact_id)]).await?;
    let language = place_language(db, &place).await?;
    let from = names.get(&shown_key("member", &dm.from_contact_id)).cloned().flatten().unwrap_or_else(|| words::words(language, "server.portal.aMember", &[]));
    let say = |key: &str| words::words(language, key, &[("name", &from)]);
    let url = portal_url(&ctx, &portal).await?.unwrap_or_default();
    let link = if url.is_empty() { url } else { format!("{}/messages/{}", url.strip_suffix('/').unwrap_or(&url), dm.from_contact_id) };
    let result = ctx
        .tools()
        .call_with(
            "conversations.send",
            json!({ "contactId": dm.to_contact_id, "channel": "email", "subject": say("server.portal.messageSubject"), "body": format!("{}\n\n{}", say("server.portal.message"), words::words(language, "server.portal.messageLink", &[("link", &link)])), "purpose": MESSAGES_PURPOSE, "system": portal_action(language, &link, "server.portal.messageAction") }),
            NestedCallOptions { key: Some(format!("dm-{}", dm.id)), ..NestedCallOptions::default() },
        )
        .await?;
    match result.into_result() {
        Ok(_) => Ok(json!({ "sent": true, "skipped": null })),
        Err(error) => Ok(json!({ "sent": false, "skipped": error.message })),
    }
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    member_part(db, &place, "communities").await?;
    let me = member_here(&ctx, db, &place).await?;
    let blocked = blocked_by(db, &place, &me).await?;
    let limit = input.get("limit").and_then(Value::as_f64).map_or(100, |n| n as i64);
    let found: Vec<DmRow> = match input.get("withContactId").and_then(Value::as_str) {
        Some(with) => rows(
            db,
            &format!(
                "SELECT {DM_COLUMNS} FROM membership_dms WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL\n                 AND ((from_contact_id = $3 AND to_contact_id = $4) OR (from_contact_id = $4 AND to_contact_id = $3)) ORDER BY created_at DESC, id DESC LIMIT {limit}"
            ),
            &[text(&place.sub_account_id), text(&place.account_id), text(&me), text(with)],
        )
        .await?,
        None => rows(
            db,
            &format!(
                "SELECT DISTINCT ON (least(from_contact_id, to_contact_id), greatest(from_contact_id, to_contact_id)) {DM_COLUMNS}\n                 FROM membership_dms WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND (from_contact_id = $3 OR to_contact_id = $3)\n                ORDER BY least(from_contact_id, to_contact_id), greatest(from_contact_id, to_contact_id), created_at DESC LIMIT {limit}"
            ),
            &[text(&place.sub_account_id), text(&place.account_id), text(&me)],
        )
        .await?,
    }
    .iter()
    .map(DmRow::from_row)
    .collect();
    let mut shown: Vec<DmRow> = found.into_iter().filter(|d| if d.to_contact_id == me { d.delivered && !(d.from_kind == "member" && blocked.contains(&d.from_contact_id)) } else { true }).collect();
    shown.sort_by_key(|d| d.created_at);
    Ok(json!({ "messages": dms_out(db, &place, &shown).await? }))
}

async fn welcome_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = get_object(db, &place, "community", input["communityId"].as_str().unwrap_or(""), Find { lock: true, trash: false }).await?;
    let d = community_data(&before);
    let was = &d["welcome"];
    let message = match input.get("message").and_then(Value::as_str) {
        Some(m) => json!(js::trim(m)),
        None => was["message"].clone(),
    };
    let next = json!({
        "on": input.get("on").cloned().unwrap_or_else(|| was["on"].clone()),
        "message": message,
        "hostId": input.get("hostId").cloned().unwrap_or_else(|| was["hostId"].clone()),
        "steps": input.get("steps").cloned().unwrap_or_else(|| was["steps"].clone()),
    });
    if next["on"] == Value::Bool(true) && next["message"] == "" {
        return Err(invalid("message", "The welcome message is empty; write what new Members get.").into());
    }
    let host_changed = next["hostId"] != was["hostId"];
    if let Some(host) = next["hostId"].as_str().filter(|_| host_changed) {
        require_staff(db, &place, host, "hostId").await?;
    }
    let mut data = d.clone();
    data["welcome"] = next.clone();
    let patch = ObjectPatch { data: Some(data), ..ObjectPatch::default() };
    let out = |id: &str| {
        let mut out = json!({ "communityId": id });
        for (k, v) in next.as_object().into_iter().flatten() {
            out[k] = v.clone();
        }
        out
    };
    if patch_holds(&before, &patch) {
        return Ok(kept(&ctx, out(&before.id)));
    }
    let after = update_object(db, &place, &before, ctx.now(), patch).await?;
    log_object(&ctx, Some(&before), &after);
    if host_changed {
        crate::util::event(&ctx, "memberships.welcome.host-set", None, json!({ "communityId": after.id, "attentionResolved": welcome_host_key(&after.id) }));
    }
    Ok(out(&after.id))
}

async fn onboarding(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let community = get_object(db, &place, "community", input["communityId"].as_str().unwrap_or(""), Find::default()).await?;
    let steps = community_data(&community)["welcome"]["steps"].as_array().cloned().unwrap_or_default();
    if ctx.tenant.principal.kind == PrincipalKind::Member {
        member_part(db, &place, "communities").await?;
        let me = member_here(&ctx, db, &place).await?;
        let row = group_member(db, &place, &community.id, &me, false).await?;
        if !in_group(row.as_ref().map(|r| r.status.as_str()), &opened_for(db, &place, &me, ctx.now()).await?, &community.id) {
            return Err(not_found().into());
        }
        let done = steps_done(db, &place, &community, &me).await?;
        let shown: Vec<Value> = steps.iter().map(|s| json!({ "id": s["id"], "label": s["label"], "done": done.get(s["id"].as_str().unwrap_or("")) == Some(&true) })).collect();
        return Ok(json!({ "steps": shown, "members": [] }));
    }
    let in_now: Vec<String> = members_in(db, &place, &community.id, ctx.now()).await?.into_iter().map(|m| m.contact_id).collect();
    let seen = visible_contacts(&ctx, db, &place, &in_now).await?;
    let mut members = Vec::new();
    for contact_id in in_now.iter().filter(|id| seen.contains(*id)) {
        let done = steps_done(db, &place, &community, contact_id).await?;
        let count = steps.iter().filter(|s| done.get(s["id"].as_str().unwrap_or("")) == Some(&true)).count();
        members.push(json!({ "contactId": contact_id, "name": contact_name(&ctx, &place, contact_id).await?, "done": count, "finished": !steps.is_empty() && count == steps.len() }));
    }
    let shown: Vec<Value> = steps.iter().map(|s| json!({ "id": s["id"], "label": s["label"], "done": false })).collect();
    Ok(json!({ "steps": shown, "members": members }))
}

pub fn tools() -> Vec<Tool> {
    let send_tool = record_tool(Tool {
        name: "memberships.dms.send",
        title: "Message another Member",
        description: "A Member messages a Member of a group they share, where the group allows messages, with text and attachments. They get an email that says who wrote, without the message, at most once an hour for each sender. A Member who blocked the sender gets nothing, and the sender is not told; a banned Member cannot message; a Member they share no group with is refused.",
        input: z::object([
            ("toContactId", ID.clone()),
            ("body", z::string().max(10_000)),
            ("attachments", z::array(z::object([("kind", z::enumeration(&["image", "voice", "file"])), ("fileId", ID.clone())])).max(10).optional()),
        ]),
        output: dm_out_schema(),
        tables: vec!["membership_dms"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A message sent stays sent."),
        permission: permission(RoleAction::Create),
        principals: MEMBER.to_vec(),
        copy: member_data(),
        examples: vec![json!({ "toContactId": EXAMPLE_ID, "body": "Hi Bob" })],
        handler: handler(send),
        ..Tool::default()
    });
    let tell_tool = record_tool(Tool {
        name: "memberships.dms.tell",
        title: "Tell a Member they have a message",
        description: "The platform's own job: once a Member messages another, emails that Member who wrote and a link to the conversation, never the message itself, in its own informational category (portal messages) they can turn off. Further messages from the same Member within the hour send no more.",
        input: event_job_input(),
        output: z::object([("sent", z::boolean()), ("skipped", z::string().nullable())]),
        tables: vec!["messages"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A message sent cannot be taken back."),
        principals: vec![PrincipalKind::System],
        permission: permission(RoleAction::View),
        copy: member_data(),
        on_events: vec![DM_SENT],
        when_paused: Some(WhenPaused::Drop),
        platform_calls: [&["conversations.send"], PORTAL_URL_CALLS.as_slice()].concat(),
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": DM_SENT, "recordKind": DM_LINE, "recordId": EXAMPLE_ID })],
        handler: handler(tell),
        ..Tool::default()
    });
    let list_tool = record_tool(Tool {
        name: "memberships.dms.list",
        title: "List a Member's messages",
        description: "A Member's own messages: with one other Member (withContactId), newest last, or the latest of each thread. Messages from Members they blocked, and ones held back from them, never show. Staff cannot read them.",
        input: z::object([("withContactId", ID.clone().optional()), ("limit", z::coerce_number().int().min(1).max(200).optional())]),
        output: z::object([("messages", z::array(dm_out_schema()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        principals: MEMBER.to_vec(),
        copy: member_data(),
        examples: vec![json!({}), json!({ "withContactId": EXAMPLE_ID })],
        handler: handler(list),
        ..Tool::default()
    });
    let welcome_tool = record_tool(Tool {
        name: "memberships.welcome.update",
        title: "Set a group's welcome",
        description: "Sets a group's welcome: a direct message from a host to each new Member, once per Member, and a short list of onboarding steps (introduce yourself, post, a lesson, an event, or your own) that tick off as they are done. A welcome turned on needs text.",
        input: z::object([
            ("communityId", ID.clone()),
            ("on", z::boolean().optional()),
            ("message", z::string().max(5000).optional()),
            ("hostId", ID.clone().nullable().optional()),
            ("steps", z::array(step()).max(20).optional()),
        ]),
        output: z::object([("communityId", ID.clone()), ("on", z::boolean()), ("message", z::string()), ("hostId", ID.clone().nullable()), ("steps", z::array(step()))]),
        tables: vec!["membership_objects"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        copy: config_copy(),
        examples: vec![json!({ "communityId": EXAMPLE_ID, "on": true, "message": "Welcome to Studio!" })],
        handler: handler(welcome_update),
        ..Tool::default()
    });
    let onboarding_tool = record_tool(Tool {
        name: "memberships.onboarding.get",
        title: "Read a group's onboarding steps",
        description: "A group's onboarding steps: for a Member, their own with each ticked or not; for staff, who finished all of them and who has steps left.",
        input: z::object([("communityId", ID.clone())]),
        output: z::object([
            ("steps", z::array(z::object([("id", z::string()), ("label", z::string()), ("done", z::boolean())]))),
            ("members", z::array(z::object([("contactId", ID.clone()), ("name", z::string().nullable()), ("done", z::number().int()), ("finished", z::boolean())]))),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        principals: [PRINCIPALS.as_slice(), &[PrincipalKind::Member]].concat(),
        copy: member_data(),
        examples: vec![json!({ "communityId": EXAMPLE_ID })],
        handler: handler(onboarding),
        ..Tool::default()
    });
    vec![send_tool, tell_tool, list_tool, welcome_tool, onboarding_tool]
}
