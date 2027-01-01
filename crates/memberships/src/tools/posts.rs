// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;

use madops_base::context::{ChangeLine, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::event_jobs::event_job_input;
use madops_base::js::truthy;
use madops_base::json::js_ordered;
use madops_base::kit::list_query::Page;
use madops_base::record::country::place_language;
use madops_base::record::util::acting_user;
use madops_base::record::{EXAMPLE_ID, MEMBER_THREAD, MEMBER_WROTE, PRINCIPALS, Place, db_of, forbidden, hold_records, invalid, json_object, not_found, place_of, record_tool, rows, team_who_view, text};
use madops_base::shared::js;
use madops_base::shared::words;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, RoleAction, Tool, UndoBy, UndoRule, handler, WhenPaused};
use madops_base::z;
use madops_base::z::Schema;
use serde_json::{Map, Value, json};

use super::common::{ID, MEMBER, instant};
use super::learn::open_lesson;
use super::portal::{Mailed, MemberEmail, mail_member, member_part};
use crate::access::{member_here, opened_for};
use crate::community::{GroupMemberRow, GroupWrite, Held, blocked_by, channel_data, channel_open_to, community_data, group_member, group_member_line_id, held_by, hosts, in_group, log_group_member, members_in, put_group_member};
use crate::courses::course_data;
use crate::files::no_exports;
use crate::members::{Shown, member_row, shown_key, shown_names};
use crate::points::{AwardOptions, award};
use crate::portal::{PORTAL_URL_CALLS, part_on, portal_of_place, portal_url};
use crate::posts::{NewPost, POST_COLUMNS, POST_LINE, PostPatch, PostRow, comments_of, insert_post, log_post, member_sees, post_row, update_post};
use crate::store::{Find, MEMBERSHIPS, ObjectRow, find_object, get_object, member_data};
use crate::util::{at, event, iso, unique};
use crate::store::permission;

pub const POST_CREATED: &str = "memberships.post.created";
pub const COMMENT_CREATED: &str = "memberships.comment.created";
const POST_CHECKED: &str = "memberships.post.checked";
pub const REPLIES_PURPOSE: &str = "informational:portal-replies";
const ANNOUNCEMENT_PURPOSE: &str = "informational:portal-announcements";

fn poll() -> Schema {
    z::object([("question", z::string().max(500).default(json!(""))), ("choices", z::array(z::string().min(1).max(200)).min(2).max(10))])
}

fn attachment() -> Schema {
    z::object([("kind", z::enumeration(&["image", "gif", "voice", "file"])), ("fileId", ID.clone())])
}

fn mention() -> Schema {
    z::object([("kind", z::enumeration(&["member", "channel", "event", "course"])), ("id", ID.clone())])
}

pub fn post_out_schema() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("kind", z::enumeration(&["post", "comment"])),
        ("communityId", ID.clone().nullable()),
        ("channelId", ID.clone().nullable()),
        ("lessonId", ID.clone().nullable()),
        ("parentId", ID.clone().nullable()),
        (
            "author",
            z::object([
                ("kind", z::enumeration(&["member", "user"])),
                ("id", ID.clone()),
                ("name", z::string().nullable()),
                ("badges", z::array(z::object([("id", ID.clone()), ("name", z::string()), ("icon", z::string().nullable())]))),
            ]),
        ),
        ("body", z::string()),
        (
            "poll",
            z::object([("question", z::string()), ("choices", z::array(z::object([("text", z::string()), ("votes", z::number().int())]))), ("myVote", z::number().int().nullable())]).nullable(),
        ),
        ("attachments", z::array(attachment())),
        ("mentions", z::array(mention())),
        ("mature", z::boolean()),
        ("pinned", z::boolean()),
        ("commentsClosed", z::boolean()),
        ("status", z::enumeration(&["visible", "held", "hidden", "removed"])),
        ("heldReason", z::string().nullable()),
        ("reactions", z::record(z::string(), z::number().int())),
        ("createdAt", instant()),
        ("updatedAt", instant()),
    ])
}

fn shown_of(kind: &str, id: &str) -> Shown {
    if kind == "member" { Shown::member(id) } else { Shown::user(id) }
}

pub async fn posts_out(db: &Db, place: &Place, posts: &[PostRow], viewer: Option<&str>, at_ms: i64) -> Result<Vec<Value>, Error> {
    let ids: Vec<String> = posts.iter().map(|p| p.id.clone()).collect();
    let authors = unique(&posts.iter().filter(|p| p.author_kind == "member").map(|p| p.author_id.clone()).collect::<Vec<_>>());
    let held = if authors.is_empty() {
        Vec::new()
    } else {
        rows(
            db,
            "SELECT a.contact_id, o.id, o.name, o.data->>'icon' AS icon FROM membership_badge_awards a\n           JOIN membership_objects o ON o.sub_account_id = a.sub_account_id AND o.account_id = a.account_id AND o.id = a.badge_id AND o.kind = 'badge' AND o.deleted_at IS NULL\n          WHERE a.sub_account_id = $1 AND a.account_id = $2 AND a.contact_id = ANY ($3::uuid[]) AND a.revoked_at IS NULL AND (a.expires_at IS NULL OR a.expires_at > $4)\n          ORDER BY a.awarded_at, o.id",
            &[text(&place.sub_account_id), text(&place.account_id), Param::array(&authors), at(at_ms)],
        )
        .await?
    };
    let people: Vec<Shown> = posts.iter().map(|p| shown_of(&p.author_kind, &p.author_id)).collect();
    let names = shown_names(db, place, &people).await?;
    let reactions = if ids.is_empty() {
        Vec::new()
    } else {
        rows(
            db,
            "SELECT post_id, emoji, count(*)::text AS n FROM membership_reactions WHERE sub_account_id = $1 AND account_id = $2 AND post_id = ANY ($3::uuid[]) GROUP BY post_id, emoji",
            &[text(&place.sub_account_id), text(&place.account_id), Param::array(&ids)],
        )
        .await?
    };
    let votes = if ids.is_empty() {
        Vec::new()
    } else {
        rows(
            db,
            "SELECT post_id, contact_id, choice FROM membership_votes WHERE sub_account_id = $1 AND account_id = $2 AND post_id = ANY ($3::uuid[])",
            &[text(&place.sub_account_id), text(&place.account_id), Param::array(&ids)],
        )
        .await?
    };
    Ok(posts
        .iter()
        .map(|p| {
            let badges: Vec<Value> = if p.author_kind == "member" {
                held.iter().filter(|b| b.string("contact_id") == p.author_id).map(|b| json!({ "id": b.string("id"), "name": b.string("name"), "icon": b.str("icon") })).collect()
            } else {
                Vec::new()
            };
            let poll = if p.poll.is_null() {
                Value::Null
            } else {
                let choices: Vec<Value> = p.poll["choices"]
                    .as_array()
                    .map(|items| {
                        items
                            .iter()
                            .enumerate()
                            .map(|(i, text)| {
                                let n = votes.iter().filter(|v| v.string("post_id") == p.id && v.f64("choice") == Some(i as f64)).count();
                                json!({ "text": text, "votes": n })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let mine = votes.iter().find(|v| v.string("post_id") == p.id && viewer.is_some_and(|w| v.string("contact_id") == w)).map(|v| v.value("choice")).unwrap_or(Value::Null);
                json!({ "question": p.poll["question"], "choices": choices, "myVote": mine })
            };
            let mut counted = Map::new();
            for r in reactions.iter().filter(|r| r.string("post_id") == p.id) {
                counted.insert(r.string("emoji"), json!(js::number(&r.string("n")) as i64));
            }
            json!({
                "id": p.id,
                "kind": p.kind,
                "communityId": p.community_id,
                "channelId": p.channel_id,
                "lessonId": p.lesson_id,
                "parentId": p.parent_id,
                "author": { "kind": p.author_kind, "id": p.author_id, "name": names.get(&shown_key(&p.author_kind, &p.author_id)).cloned().flatten(), "badges": badges },
                "body": p.body,
                "poll": poll,
                "attachments": p.attachments,
                "mentions": p.mentions,
                "mature": p.mature,
                "pinned": p.pinned,
                "commentsClosed": p.comments_closed,
                "status": p.status,
                "heldReason": p.held_reason,
                "reactions": js_ordered(Value::Object(counted)),
                "createdAt": iso(p.created_at),
                "updatedAt": iso(p.updated_at),
            })
        })
        .collect())
}

pub async fn post_out(db: &Db, place: &Place, post: &PostRow, viewer: Option<&str>, at_ms: i64) -> Result<Value, Error> {
    posts_out(db, place, std::slice::from_ref(post), viewer, at_ms).await?.into_iter().next().ok_or_else(|| Error::other("a post read back empty"))
}

struct Author {
    kind: &'static str,
    id: String,
}

impl Author {
    fn to_json(&self) -> Value {
        json!({ "kind": self.kind, "id": self.id })
    }
}

fn author_of(ctx: &Ctx) -> Result<Author, Error> {
    if ctx.tenant.principal.kind == PrincipalKind::Member {
        return Ok(Author { kind: "member", id: ctx.tenant.principal.id.clone() });
    }
    match acting_user(&ctx.tenant) {
        Some(user) => Ok(Author { kind: "user", id: user }),
        None => Err(forbidden("A post needs an author: a Member, or a User or an assistant acting for one.", None).into()),
    }
}

async fn staff_hear(db: &Db, place: &Place, title: String, thread: &str, page: String) -> Result<Value, Error> {
    let staff = team_who_view(db, place, MEMBERSHIPS).await?;
    Ok(json!({ "userIds": staff, "kind": MEMBER_WROTE, "title": title, "recordId": thread, "recordKind": format!("{MEMBER_THREAD}{page}") }))
}

async fn staff_hear_group(db: &Db, place: &Place, community: &ObjectRow, post: &PostRow) -> Result<Value, Error> {
    let page = format!("communities/{}?section=posts&channel={}", community.id, post.channel_id.as_deref().unwrap_or(""));
    staff_hear(db, place, format!("A Member wrote in {}", community.name), post.parent_id.as_deref().unwrap_or(&post.id), page).await
}

async fn tell_checked(ctx: &Ctx, db: &Db, place: &Place, community: &ObjectRow, post: &PostRow) -> Result<(), Error> {
    event(ctx, POST_CHECKED, None, json!({ "postId": post.id, "status": post.status, "notify": staff_hear_group(db, place, community, post).await? }));
    Ok(())
}

struct Reached {
    channel: ObjectRow,
    community: ObjectRow,
    contact_id: Option<String>,
    row: Option<GroupMemberRow>,
}

async fn reach_channel(ctx: &Ctx, db: &Db, place: &Place, channel_id: &str, lock: bool) -> Result<Reached, Error> {
    let channel = get_object(db, place, "channel", channel_id, Find::default()).await?;
    let community = get_object(db, place, "community", channel.parent_id.as_deref().unwrap_or(""), Find::default()).await?;
    if ctx.tenant.principal.kind != PrincipalKind::Member {
        return Ok(Reached { channel, community, contact_id: None, row: None });
    }
    member_part(db, place, "communities").await?;
    let contact_id = member_here(ctx, db, place).await?;
    let opened = opened_for(db, place, &contact_id, ctx.now()).await?;
    let row = group_member(db, place, &community.id, &contact_id, lock).await?;
    if !in_group(row.as_ref().map(|r| r.status.as_str()), &opened, &community.id) || !channel_open_to(&channel, &contact_id, &opened) {
        return Err(not_found().into());
    }
    Ok(Reached { channel, community, contact_id: Some(contact_id), row })
}

async fn email_post(ctx: &Ctx, db: &Db, place: &Place, community: &ObjectRow, channel: &ObjectRow, body: &str, post_id: &str) -> Result<String, Error> {
    let ids: Vec<String> = members_in(db, place, &community.id, ctx.now()).await?.into_iter().filter(|m| channel_open_to(channel, &m.contact_id, &m.opened)).map(|m| m.contact_id).collect();
    if ids.is_empty() {
        return Err(invalid("email", &format!("No Member sees \"{}\" yet, so there is no one to email; post it without email.", channel.name)).into());
    }
    let portal = portal_of_place(db, place, false).await?;
    let base = if portal.published {
        let url = portal_url(ctx, &portal).await?.unwrap_or_default();
        url.strip_suffix('/').map(str::to_owned).unwrap_or(url)
    } else {
        String::new()
    };
    let first = body.split('\n').find(|l| !js::trim(l).is_empty()).map(|l| js::trim(l).to_owned()).unwrap_or_default();
    let headline = if js::len16(&first) > 80 {
        format!("{}...", js::slice(&first, 0, Some(77)))
    } else if first.is_empty() {
        channel.name.clone()
    } else {
        first
    };
    let subject = format!("{}: {headline}", community.name);
    let text = if base.is_empty() {
        body.to_owned()
    } else {
        format!("{body}\n\n{}\n{base}", words::words(place_language(db, place).await?, "server.portal.announcement", &[("group", &community.name)]))
    };
    let job = ctx
        .tools()
        .call(
            "records.bulk.start",
            json!({
                "kind": "contact",
                "selection": { "ids": ids },
                "action": { "type": "send", "channel": "email", "subject": subject, "body": text, "purpose": ANNOUNCEMENT_PURPOSE },
                "source": { "module": MEMBERSHIPS, "id": post_id },
            }),
        )
        .await?
        .into_result()?;
    Ok(job["id"].as_str().unwrap_or("").to_owned())
}

async fn reach_post(ctx: &Ctx, db: &Db, place: &Place, post_id: &str, lock: bool) -> Result<(PostRow, Reached), Error> {
    let Some(post) = post_row(db, place, post_id, lock).await? else { return Err(not_found().into()) };
    let Some(channel_id) = post.channel_id.clone().filter(|_| post.kind == "post") else { return Err(not_found().into()) };
    let reached = reach_channel(ctx, db, place, &channel_id, false).await?;
    if let Some(contact_id) = &reached.contact_id {
        let blocked = blocked_by(db, place, contact_id).await?;
        if !member_sees(&post, contact_id, &blocked, true) {
            return Err(not_found().into());
        }
    }
    Ok((post, reached))
}

async fn reach_written(ctx: &Ctx, db: &Db, place: &Place, contact_id: &str, p: &PostRow) -> Result<(), Error> {
    if let Some(lesson_id) = &p.lesson_id {
        member_part(db, place, "courses").await?;
        open_lesson(ctx, db, place, contact_id, lesson_id).await?;
        return Ok(());
    }
    let target = match (&p.parent_id, p.kind == "comment") {
        (Some(parent), true) => parent.clone(),
        _ => p.id.clone(),
    };
    reach_post(ctx, db, place, &target, false).await?;
    Ok(())
}

async fn terms_accepted(ctx: &Ctx, db: &Db, place: &Place, community: &ObjectRow, contact_id: &str, accept: bool) -> Result<(), Error> {
    let terms = community_data(community)["terms"].as_str().unwrap_or("").to_owned();
    if js::trim(&terms).is_empty() {
        return Ok(());
    }
    let before = group_member(db, place, &community.id, contact_id, true).await?;
    if before.as_ref().is_some_and(|b| b.terms_accepted_at.is_some()) {
        return Ok(());
    }
    if !accept {
        return Err(invalid("acceptTerms", &format!("Accept the group's terms before your first post (acceptTerms: true). The terms: {terms}")).into());
    }
    let now = ctx.now();
    let after = put_group_member(
        db,
        place,
        now,
        &community.id,
        contact_id,
        GroupWrite {
            status: before.as_ref().map_or_else(|| "offer".to_owned(), |b| b.status.clone()),
            answers: before.as_ref().map(|b| b.answers.clone()).filter(|a| !a.is_null()).unwrap_or_else(|| json!([])),
            terms_accepted_at: Some(now),
            joined_at: Some(before.as_ref().and_then(|b| b.joined_at).unwrap_or(now)),
            left_at: before.as_ref().and_then(|b| b.left_at),
            welcomed_at: before.as_ref().and_then(|b| b.welcomed_at),
        },
    )
    .await?;
    log_group_member(ctx, before.as_ref(), &after).await?;
    Ok(())
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let author = author_of(&ctx)?;
    let Reached { channel, community, contact_id, row } = reach_channel(&ctx, db, &place, input["channelId"].as_str().unwrap_or(""), true).await?;
    let body = js::trim(input["body"].as_str().unwrap_or("")).to_owned();
    let poll = input.get("poll");
    let attachments = input.get("attachments").cloned().unwrap_or_else(|| json!([]));
    if body.is_empty() && poll.is_none() && attachments.as_array().is_none_or(Vec::is_empty) {
        return Err(invalid("body", "The post needs text, a poll or an attachment.").into());
    }
    no_exports(db, &place, &attachments).await?;
    let c = community_data(&community);
    if author.kind == "member" {
        if let Some(contact_id) = &contact_id {
            if channel_data(&channel)["kind"] == "announcement" && !hosts(&c, None) {
                return Err(forbidden(&format!("Only hosts post in \"{}\"; you can still comment on their posts and react.", channel.name), None).into());
            }
            terms_accepted(&ctx, db, &place, &community, contact_id, input.get("acceptTerms") == Some(&Value::Bool(true))).await?;
        }
    }
    let held = if author.kind == "member" {
        let rules = c["rules"].as_array().cloned().unwrap_or_default();
        post_held(&rules, &body, poll.unwrap_or(&Value::Null), row.as_ref().and_then(|r| r.joined_at), ctx.now())
    } else {
        None
    };
    let post = insert_post(
        db,
        &place,
        ctx.now(),
        NewPost {
            community_id: Some(community.id.clone()),
            channel_id: Some(channel.id.clone()),
            lesson_id: None,
            parent_id: None,
            kind: "post".to_owned(),
            author_kind: author.kind.to_owned(),
            author_id: author.id.clone(),
            body: body.clone(),
            poll: poll.map_or(Value::Null, |p| json!({ "question": p["question"], "choices": p["choices"] })),
            attachments,
            mentions: input.get("mentions").cloned().unwrap_or_else(|| json!([])),
            mature: input.get("mature").and_then(Value::as_bool).unwrap_or(false),
            status: if held.is_some() { "held" } else { "visible" }.to_owned(),
            held_reason: held.as_ref().map(|h| h.reason.clone()),
        },
    )
    .await?;
    log_post(&ctx, None, &post);
    if held.is_none() {
        let mut data = json!({ "postId": post.id, "communityId": community.id, "channelId": channel.id, "author": author.to_json() });
        if author.kind == "member" {
            data["notify"] = staff_hear_group(db, &place, &community, &post).await?;
        }
        let mut raised = madops_base::context::BusinessEventInput::new(POST_CREATED, json_object(&data));
        raised.record_kind = Some("contact".to_owned());
        if author.kind == "member" {
            raised.record_id = Some(author.id.clone());
        }
        ctx.activity.event(raised);
        if author.kind == "member" {
            award(&ctx, db, &place, &author.id, "post", &post.id, AwardOptions { community_id: Some(community.id.clone()), ..AwardOptions::default() }).await?;
        }
    } else {
        tell_checked(&ctx, db, &place, &community, &post).await?;
    }
    let mut email_job_id = Value::Null;
    if input.get("email") == Some(&Value::Bool(true)) {
        if author.kind == "member" {
            return Err(forbidden("Only hosts email a post to the group.", None).into());
        }
        email_job_id = json!(email_post(&ctx, db, &place, &community, &channel, &body, &post.id).await?);
    }
    let mut out = post_out(db, &place, &post, contact_id.as_deref(), ctx.now()).await?;
    out["emailJobId"] = email_job_id;
    Ok(out)
}

fn post_held(rules: &[Value], body: &str, poll: &Value, joined_at: Option<i64>, now: i64) -> Option<Held> {
    let choices: Vec<&str> = poll["choices"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let asked = format!("{} {}", poll["question"].as_str().unwrap_or(""), choices.join(" "));
    let held = held_by(rules, &format!("{body} {asked}"), joined_at, now, true)?;
    let words: Vec<Value> = rules.iter().filter(|r| r["kind"] == "words").cloned().collect();
    match held_by(&words, &asked, joined_at, now, true) {
        Some(in_poll) => Some(Held { reason: "Its poll contains words this group does not allow, so it waits for a moderator. You can write a new post without them.".to_owned(), ..in_poll }),
        None => Some(held),
    }
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some(before) = post_row(db, &place, input["id"].as_str().unwrap_or(""), true).await? else { return Err(not_found().into()) };
    let member = ctx.tenant.principal.kind == PrincipalKind::Member;
    if member {
        let contact_id = member_here(&ctx, db, &place).await?;
        if !(before.author_kind == "member" && before.author_id == contact_id) {
            return Err(not_found().into());
        }
        reach_written(&ctx, db, &place, &contact_id, &before).await?;
        if input.get("pinned").is_some() || input.get("commentsClosed").is_some() {
            return Err(forbidden("Only staff pin posts and close comments.", None).into());
        }
    } else {
        let author = author_of(&ctx)?;
        if (input.get("body").is_some() || input.get("mature").is_some()) && !(before.author_kind == "user" && before.author_id == author.id) {
            return Err(forbidden("Only its author edits a post; staff can hide it instead.", None).into());
        }
    }
    let mut patch = PostPatch::default();
    let mut checked = None;
    if let Some(body) = input.get("body").and_then(Value::as_str) {
        let body = js::trim(body).to_owned();
        if before.author_kind == "member" && (before.status == "held" || before.status == "visible") {
            if let Some(community_id) = &before.community_id {
                let community = get_object(db, &place, "community", community_id, Find::default()).await?;
                let row = group_member(db, &place, &community.id, &before.author_id, false).await?;
                let rules = community_data(&community)["rules"].as_array().cloned().unwrap_or_default();
                let poll = if before.status == "held" { &before.poll } else { &Value::Null };
                let held = post_held(&rules, &body, poll, row.as_ref().and_then(|r| r.joined_at), ctx.now());
                let status = if held.is_some() { "held" } else { "visible" };
                patch.status = Some(status.to_owned());
                patch.held_reason = Some(held.map(|h| h.reason));
                checked = Some(community).filter(|_| status != before.status);
            }
        }
        patch.body = Some(body);
    }
    patch.mature = input.get("mature").and_then(Value::as_bool);
    patch.pinned = input.get("pinned").and_then(Value::as_bool);
    patch.comments_closed = input.get("commentsClosed").and_then(Value::as_bool);
    let same = patch.body.as_ref().is_none_or(|b| *b == before.body)
        && patch.mature.is_none_or(|m| m == before.mature)
        && patch.pinned.is_none_or(|p| p == before.pinned)
        && patch.comments_closed.is_none_or(|c| c == before.comments_closed)
        && patch.status.as_ref().is_none_or(|s| *s == before.status);
    let viewer = if member { Some(ctx.tenant.principal.id.clone()) } else { None };
    if same {
        return Ok(kept(&ctx, post_out(db, &place, &before, viewer.as_deref(), ctx.now()).await?));
    }
    let after = update_post(db, &place, &before, ctx.now(), patch).await?;
    log_post(&ctx, Some(&before), &after);
    if let Some(community) = checked {
        tell_checked(&ctx, db, &place, &community, &after).await?;
    }
    post_out(db, &place, &after, viewer.as_deref(), ctx.now()).await
}

fn comment_row(author: &Author, body: String) -> NewPost {
    NewPost {
        community_id: None,
        channel_id: None,
        lesson_id: None,
        parent_id: None,
        kind: "comment".to_owned(),
        author_kind: author.kind.to_owned(),
        author_id: author.id.clone(),
        body,
        poll: Value::Null,
        attachments: json!([]),
        mentions: json!([]),
        mature: false,
        status: "visible".to_owned(),
        held_reason: None,
    }
}

async fn comment(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let author = author_of(&ctx)?;
    let body = js::trim(input["body"].as_str().unwrap_or("")).to_owned();
    if body.is_empty() {
        return Err(invalid("body", "The comment needs text.").into());
    }
    let viewer = if author.kind == "member" { Some(author.id.clone()) } else { None };
    if let Some(lesson_id) = input.get("lessonId").and_then(Value::as_str) {
        let mut heard = None;
        let course_ok = if author.kind == "member" {
            member_part(db, &place, "courses").await?;
            let contact_id = member_here(&ctx, db, &place).await?;
            let opened = open_lesson(&ctx, db, &place, &contact_id, lesson_id).await?;
            heard = Some((opened.lesson.name, format!("courses/{}/lessons/{lesson_id}", opened.course.id)));
            truthy(&course_data(&opened.course)["comments"])
        } else {
            let lesson = get_object(db, &place, "lesson", lesson_id, Find::default()).await?;
            let module = find_object(db, &place, "module", lesson.parent_id.as_deref().unwrap_or(""), Find::default()).await?;
            let course = match module {
                Some(m) => find_object(db, &place, "course", m.parent_id.as_deref().unwrap_or(""), Find::default()).await?,
                None => None,
            };
            let Some(course) = course else { return Err(not_found().into()) };
            truthy(&course_data(&course)["comments"])
        };
        if !course_ok {
            return Err(forbidden("Comments are off on this course.", None).into());
        }
        let mut parent_id = None;
        if let Some(wanted) = input.get("parentId").and_then(Value::as_str) {
            let parent = post_row(db, &place, wanted, false).await?;
            let Some(parent) = parent.filter(|p| p.lesson_id.as_deref() == Some(lesson_id)) else { return Err(not_found().into()) };
            parent_id = Some(parent.id);
        }
        let made = insert_post(db, &place, ctx.now(), NewPost { lesson_id: Some(lesson_id.to_owned()), parent_id: parent_id.clone(), ..comment_row(&author, body) }).await?;
        log_post(&ctx, None, &made);
        let mut data = json!({ "commentId": made.id, "lessonId": lesson_id, "parentId": parent_id, "author": author.to_json() });
        if let Some((lesson, page)) = heard {
            data["notify"] = staff_hear(db, &place, format!("A Member wrote under {lesson}"), lesson_id, page).await?;
        }
        event(&ctx, COMMENT_CREATED, Some((POST_LINE, &made.id)), data);
        return post_out(db, &place, &made, viewer.as_deref(), ctx.now()).await;
    }
    let Some(post_id) = input.get("postId").and_then(Value::as_str) else { return Err(invalid("postId", "Name the post or the lesson to comment on.").into()) };
    let (post, Reached { community, contact_id, row, .. }) = reach_post(&ctx, db, &place, post_id, false).await?;
    if post.comments_closed {
        return Err(forbidden("Comments are closed on this post.", None).into());
    }
    if author.kind == "member" {
        if let Some(contact_id) = &contact_id {
            terms_accepted(&ctx, db, &place, &community, contact_id, input.get("acceptTerms") == Some(&Value::Bool(true))).await?;
        }
    }
    let held = if author.kind == "member" {
        let rules = community_data(&community)["rules"].as_array().cloned().unwrap_or_default();
        held_by(&rules, &body, row.as_ref().and_then(|r| r.joined_at), ctx.now(), true)
    } else {
        None
    };
    let made = insert_post(
        db,
        &place,
        ctx.now(),
        NewPost {
            community_id: Some(community.id.clone()),
            channel_id: post.channel_id.clone(),
            parent_id: Some(post.id.clone()),
            status: if held.is_some() { "held" } else { "visible" }.to_owned(),
            held_reason: held.as_ref().map(|h| h.reason.clone()),
            ..comment_row(&author, body)
        },
    )
    .await?;
    log_post(&ctx, None, &made);
    if held.is_none() {
        let mut data = json!({ "commentId": made.id, "postId": post.id, "communityId": community.id, "author": author.to_json() });
        if author.kind == "member" {
            data["notify"] = staff_hear_group(db, &place, &community, &made).await?;
        }
        event(&ctx, COMMENT_CREATED, Some((POST_LINE, &made.id)), data);
        if author.kind == "member" {
            award(&ctx, db, &place, &author.id, "comment", &made.id, AwardOptions { community_id: Some(community.id.clone()), ..AwardOptions::default() }).await?;
        }
    } else {
        tell_checked(&ctx, db, &place, &community, &made).await?;
    }
    post_out(db, &place, &made, viewer.as_deref(), ctx.now()).await
}

async fn reaction_counts(db: &Db, place: &Place, post_id: &str) -> Result<Value, Error> {
    let found = rows(
        db,
        "SELECT emoji, count(*)::text AS n FROM membership_reactions WHERE sub_account_id = $1 AND account_id = $2 AND post_id = $3 GROUP BY emoji",
        &[text(&place.sub_account_id), text(&place.account_id), text(post_id)],
    )
    .await?;
    let mut counted = Map::new();
    for r in &found {
        counted.insert(r.string("emoji"), json!(js::number(&r.string("n")) as i64));
    }
    Ok(js_ordered(Value::Object(counted)))
}

async fn react(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let author = author_of(&ctx)?;
    let Some(target) = post_row(db, &place, input["postId"].as_str().unwrap_or(""), false).await? else { return Err(not_found().into()) };
    if ctx.tenant.principal.kind == PrincipalKind::Member {
        let me = member_here(&ctx, db, &place).await?;
        reach_written(&ctx, db, &place, &me, &target).await?;
    } else if target.lesson_id.is_none() {
        let id = match (&target.parent_id, target.kind == "comment") {
            (Some(parent), true) => parent.clone(),
            _ => target.id.clone(),
        };
        reach_post(&ctx, db, &place, &id, false).await?;
    }
    let was = rows(
        db,
        "SELECT emoji FROM membership_reactions WHERE sub_account_id = $1 AND account_id = $2 AND post_id = $3 AND by_id = $4",
        &[text(&place.sub_account_id), text(&place.account_id), text(&target.id), text(&author.id)],
    )
    .await?;
    let before = was.first().map(|r| r.string("emoji"));
    let emoji = input.get("emoji").and_then(Value::as_str).map(str::to_owned);
    if before == emoji {
        return Ok(kept(&ctx, json!({ "postId": target.id, "emoji": before, "reactions": reaction_counts(db, &place, &target.id).await? })));
    }
    match &emoji {
        None => {
            db.query(
                "DELETE FROM membership_reactions WHERE sub_account_id = $1 AND account_id = $2 AND post_id = $3 AND by_id = $4",
                &[text(&place.sub_account_id), text(&place.account_id), text(&target.id), text(&author.id)],
            )
            .await?;
        }
        Some(emoji) => {
            db.query(
                "INSERT INTO membership_reactions (sub_account_id, account_id, post_id, by_id, emoji, created_at) VALUES ($1, $2, $3, $4, $5, $6)\n           ON CONFLICT (sub_account_id, account_id, post_id, by_id) DO UPDATE SET emoji = EXCLUDED.emoji",
                &[text(&place.sub_account_id), text(&place.account_id), text(&target.id), text(&author.id), text(emoji), at(ctx.now())],
            )
            .await?;
        }
    }
    let line = group_member_line_id(db, &target.id, &author.id).await?;
    ctx.activity.change(ChangeLine::new(
        "membership-reaction",
        line,
        before.as_ref().map(|e| json_object(&json!({ "emoji": e }))),
        emoji.as_ref().map(|e| json_object(&json!({ "emoji": e }))),
        before.as_ref().map(|_| 1),
        1,
    ));
    event(&ctx, "memberships.reaction.set", None, json!({ "postId": target.id, "by": author.to_json(), "emoji": emoji }));
    let own = target.author_kind == author.kind && target.author_id == author.id;
    if emoji.is_some() && before.is_none() && !own && target.author_kind == "member" {
        award(&ctx, db, &place, &target.author_id, "reaction-received", &format!("{}:{}", target.id, author.id), AwardOptions { community_id: target.community_id.clone(), ..AwardOptions::default() }).await?;
    }
    Ok(json!({ "postId": target.id, "emoji": emoji, "reactions": reaction_counts(db, &place, &target.id).await? }))
}

async fn vote(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let (post, reached) = reach_post(&ctx, db, &place, input["postId"].as_str().unwrap_or(""), false).await?;
    let Some(contact_id) = reached.contact_id.filter(|_| !post.poll.is_null()) else { return Err(not_found().into()) };
    let choice = input["choice"].as_f64().unwrap_or(0.0);
    let count = post.poll["choices"].as_array().map_or(0, Vec::len);
    if choice >= count as f64 {
        return Err(invalid("choice", &format!("The poll has {count} choices.")).into());
    }
    let was = rows(
        db,
        "SELECT choice FROM membership_votes WHERE sub_account_id = $1 AND account_id = $2 AND post_id = $3 AND contact_id = $4",
        &[text(&place.sub_account_id), text(&place.account_id), text(&post.id), text(&contact_id)],
    )
    .await?;
    let before = was.first().map(|r| r.value("choice"));
    if before.as_ref().and_then(Value::as_f64) == Some(choice) {
        return Ok(kept(&ctx, post_out(db, &place, &post, Some(&contact_id), ctx.now()).await?));
    }
    db.query(
        "INSERT INTO membership_votes (sub_account_id, account_id, post_id, contact_id, choice, created_at) VALUES ($1, $2, $3, $4, $5, $6)\n         ON CONFLICT (sub_account_id, account_id, post_id, contact_id) DO UPDATE SET choice = EXCLUDED.choice",
        &[text(&place.sub_account_id), text(&place.account_id), text(&post.id), text(&contact_id), text(madops_base::json::js_number(choice)), at(ctx.now())],
    )
    .await?;
    let line = group_member_line_id(db, &post.id, &contact_id).await?;
    ctx.activity.change(ChangeLine::new(
        "membership-vote",
        line,
        before.as_ref().map(|c| json_object(&json!({ "choice": c }))),
        Some(json_object(&json!({ "choice": input["choice"] }))),
        before.as_ref().map(|_| 1),
        1,
    ));
    event(&ctx, "memberships.poll.voted", Some(("contact", &contact_id)), json!({ "postId": post.id }));
    post_out(db, &place, &post, Some(&contact_id), ctx.now()).await
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let page = Page::of(&input, 50);
    let (limit, offset) = (page.limit + 1, page.offset);
    let mut viewer: Option<String> = None;
    let mut posts: Vec<PostRow> = if let Some(lesson_id) = input.get("lessonId").and_then(Value::as_str) {
        if ctx.tenant.principal.kind == PrincipalKind::Member {
            member_part(db, &place, "courses").await?;
            let me = member_here(&ctx, db, &place).await?;
            open_lesson(&ctx, db, &place, &me, lesson_id).await?;
            viewer = Some(me);
        } else {
            get_object(db, &place, "lesson", lesson_id, Find::default()).await?;
        }
        rows(
            db,
            &format!("SELECT {POST_COLUMNS} FROM membership_posts p WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.lesson_id = $3 AND p.parent_id IS NULL AND p.deleted_at IS NULL ORDER BY p.created_at DESC, p.id LIMIT {limit} OFFSET {offset}"),
            &[text(&place.sub_account_id), text(&place.account_id), text(lesson_id)],
        )
        .await?
        .iter()
        .map(PostRow::from_row)
        .collect()
    } else {
        let Some(channel_id) = input.get("channelId").and_then(Value::as_str) else { return Err(invalid("channelId", "Name the channel or the lesson.").into()) };
        let reached = reach_channel(&ctx, db, &place, channel_id, false).await?;
        viewer = reached.contact_id;
        rows(
            db,
            &format!(
                "SELECT {POST_COLUMNS} FROM membership_posts p WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.channel_id = $3 AND p.kind = 'post' AND p.deleted_at IS NULL ORDER BY p.pinned DESC, p.created_at DESC, p.id LIMIT {limit} OFFSET {offset}"
            ),
            &[text(&place.sub_account_id), text(&place.account_id), text(&reached.channel.id)],
        )
        .await?
        .iter()
        .map(PostRow::from_row)
        .collect()
    };
    let cursor = page.cursor_after(&mut posts);
    let seen = match &viewer {
        Some(who) => {
            let blocked = blocked_by(db, &place, who).await?;
            let show_mature = member_row(db, &place, who, false).await?.is_some_and(|m| m.profile.get("showMature") == Some(&Value::Bool(true)));
            Some((who.clone(), blocked, show_mature))
        }
        None => None,
    };
    let keep = |p: &PostRow| seen.as_ref().is_none_or(|(who, blocked, show_mature)| member_sees(p, who, blocked, *show_mature));
    posts.retain(|p| keep(p));
    let ids: Vec<String> = posts.iter().map(|p| p.id.clone()).collect();
    let comments: Vec<PostRow> = comments_of(db, &place, &ids).await?.into_iter().filter(|p| keep(p)).collect();
    let out_posts = posts_out(db, &place, &posts, viewer.as_deref(), ctx.now()).await?;
    let out_comments = posts_out(db, &place, &comments, viewer.as_deref(), ctx.now()).await?;
    let listed: Vec<Value> = out_posts
        .into_iter()
        .map(|mut p| {
            let mine: Vec<Value> = out_comments.iter().filter(|c| c["parentId"] == p["id"]).cloned().collect();
            p["comments"] = Value::Array(mine);
            p
        })
        .collect();
    Ok(json!({ "posts": listed, "cursor": cursor }))
}

static NOT_WORD: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"[^\p{L}\p{N}]+").expect("the word pattern compiles"));

fn search_words(query: &str) -> Vec<String> {
    NOT_WORD.split(&js::to_lower(query)).filter(|w| !w.is_empty()).take(10).map(str::to_owned).collect()
}

async fn search(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let words = search_words(input["query"].as_str().unwrap_or(""));
    if words.is_empty() {
        return Ok(json!({ "results": [] }));
    }
    let tsquery = words.iter().map(|w| format!("{}:*", w.replace('\'', "''"))).collect::<Vec<_>>().join(" & ");
    let mut values = vec![text(&place.sub_account_id), text(&place.account_id), text(&tsquery)];
    let mut where_ = String::new();
    if let Some(community_id) = input.get("communityId").and_then(Value::as_str) {
        values.push(text(community_id));
        where_ = format!("AND p.community_id = ${}", values.len());
    }
    let found: Vec<PostRow> = rows(
        db,
        &format!(
            "SELECT {POST_COLUMNS} FROM membership_posts p\n           JOIN membership_objects ch ON ch.sub_account_id = p.sub_account_id AND ch.account_id = p.account_id AND ch.id = p.channel_id AND ch.deleted_at IS NULL\n          WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.deleted_at IS NULL AND p.search @@ to_tsquery('simple', $3) {where_}\n          ORDER BY p.created_at DESC LIMIT 200"
        ),
        &values,
    )
    .await?
    .iter()
    .map(PostRow::from_row)
    .collect();
    if ctx.tenant.principal.kind != PrincipalKind::Member {
        let first: Vec<PostRow> = found.into_iter().take(50).collect();
        return Ok(json!({ "results": posts_out(db, &place, &first, None, ctx.now()).await? }));
    }
    member_part(db, &place, "communities").await?;
    let contact_id = member_here(&ctx, db, &place).await?;
    let opened = opened_for(db, &place, &contact_id, ctx.now()).await?;
    let blocked = blocked_by(db, &place, &contact_id).await?;
    let show_mature = member_row(db, &place, &contact_id, false).await?.is_some_and(|m| m.profile.get("showMature") == Some(&Value::Bool(true)));
    let mut channels: BTreeMap<String, bool> = BTreeMap::new();
    let mut visible = Vec::new();
    for p in found {
        let (Some(channel_id), Some(community_id)) = (p.channel_id.clone(), p.community_id.clone()) else { continue };
        if !channels.contains_key(&channel_id) {
            let channel = find_object(db, &place, "channel", &channel_id, Find::default()).await?;
            let row = group_member(db, &place, &community_id, &contact_id, false).await?;
            let open = channel.is_some_and(|c| in_group(row.as_ref().map(|r| r.status.as_str()), &opened, &community_id) && channel_open_to(&c, &contact_id, &opened));
            channels.insert(channel_id.clone(), open);
        }
        if channels.get(&channel_id) == Some(&true) && member_sees(&p, &contact_id, &blocked, show_mature) {
            visible.push(p);
        }
    }
    visible.truncate(50);
    Ok(json!({ "results": posts_out(db, &place, &visible, Some(&contact_id), ctx.now()).await? }))
}

async fn replied(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nothing = |skipped: &str| Ok(kept(&ctx, json!({ "sent": false, "skipped": skipped })));
    let record_id = input.get("recordId").and_then(Value::as_str);
    let Some(record_id) = record_id.filter(|_| input["recordKind"] == POST_LINE) else { return nothing("The event names no comment.") };
    let posted = post_row(db, &place, record_id, false).await?;
    let Some(posted) = posted.filter(|p| p.parent_id.is_some() && (p.lesson_id.is_none() || p.author_kind != "member")) else { return nothing("Not an answer to a Member.") };
    if posted.status != "visible" {
        return nothing("The reply is not shown.");
    }
    let parent = post_row(db, &place, posted.parent_id.as_deref().unwrap_or(""), false).await?;
    let Some(parent) = parent else { return nothing("The comment is gone.") };
    let mut to: Vec<String> = Some(parent.author_id.clone()).filter(|id| parent.author_kind == "member" && *id != posted.author_id).into_iter().collect();
    if posted.author_kind != "member" && parent.community_id.is_some() {
        to.extend(wrote_since(db, &place, &posted).await?);
    }
    let to = unique(&to);
    if to.is_empty() {
        return nothing("No other Member wrote there.");
    }
    hold_records(db, &place, &to).await?;
    let reply = post_row(db, &place, &posted.id, false).await?;
    let Some(reply) = reply.filter(|r| r.status == "visible") else { return nothing("The reply is not shown.") };
    let Some(parent) = post_row(db, &place, &parent.id, false).await? else { return nothing("The comment is gone.") };
    let (mut sent, mut skipped) = (None, None);
    for contact_id in &to {
        match tell_of_reply(&ctx, db, &place, contact_id, &parent, &reply).await? {
            Mailed::Sent => sent = Some(true),
            Mailed::Refused(why) => {
                sent = sent.or(Some(false));
                skipped = Some(why);
            }
            Mailed::Nothing(why) => skipped = Some(why.to_owned()),
        }
    }
    let out = json!({ "sent": sent == Some(true), "skipped": skipped.filter(|_| sent != Some(true)) });
    Ok(if sent.is_none() { kept(&ctx, out) } else { out })
}

async fn wrote_since(db: &Db, place: &Place, reply: &PostRow) -> Result<Vec<String>, Error> {
    let found = rows(
        db,
        "SELECT DISTINCT c.author_id FROM membership_posts c WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.parent_id = $3 AND c.id < $4 AND c.author_kind = 'member' AND c.status = 'visible' AND c.deleted_at IS NULL AND c.created_at >= $5::timestamptz - interval '30 days'
            AND NOT EXISTS (SELECT 1 FROM membership_posts s WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.parent_id = $3 AND s.id > c.id AND s.id < $4 AND s.author_kind = 'user')
          ORDER BY c.author_id",
        &[text(&place.sub_account_id), text(&place.account_id), text(reply.parent_id.as_deref().unwrap_or("")), text(&reply.id), at(reply.created_at)],
    )
    .await?;
    Ok(found.iter().map(|r| r.string("author_id")).collect())
}

async fn tell_of_reply(ctx: &Ctx, db: &Db, place: &Place, contact_id: &str, parent: &PostRow, reply: &PostRow) -> Result<Mailed, Error> {
    let nothing = |why: &'static str| Ok(Mailed::Nothing(why));
    let theirs = parent.author_kind == "member" && parent.author_id == contact_id;
    let (on, path) = match (&parent.lesson_id, &parent.community_id) {
        (Some(lesson_id), _) => (find_object(db, place, "lesson", lesson_id, Find::default()).await?.map(|l| l.name), String::new()),
        (None, Some(community_id)) => {
            if !part_on(&portal_of_place(db, place, false).await?, "communities") {
                return nothing("The portal shows no communities.");
            }
            let opened = opened_for(db, place, contact_id, ctx.now()).await?;
            let row = group_member(db, place, community_id, contact_id, false).await?;
            let channel = find_object(db, place, "channel", parent.channel_id.as_deref().unwrap_or(""), Find::default()).await?;
            let blocked = blocked_by(db, place, contact_id).await?;
            let show_mature = member_row(db, place, contact_id, false).await?.is_some_and(|m| m.profile.get("showMature") == Some(&Value::Bool(true)));
            let sees = in_group(row.as_ref().map(|r| r.status.as_str()), &opened, community_id) && channel.is_some_and(|c| channel_open_to(&c, contact_id, &opened)) && [parent, reply].iter().all(|p| member_sees(p, contact_id, &blocked, show_mature));
            if !sees {
                return nothing("The Member no longer sees the post.");
            }
            if reply.author_kind == "member" && comments_before(db, place, parent, reply).await? {
                return nothing("They were told of the first answer already.");
            }
            (find_object(db, place, "community", community_id, Find::default()).await?.map(|c| c.name), format!("/communities/{community_id}"))
        }
        _ => (None, String::new()),
    };
    let named = [reply, parent].into_iter().find(|p| p.author_kind == "member" && p.author_id != contact_id);
    let named = match named {
        Some(p) => Some(shown_names(db, place, &[Shown::member(&p.author_id)]).await?.remove(&shown_key("member", &p.author_id)).flatten()),
        None => None,
    };
    let quoted = if js::len16(&reply.body) > 1_000 { format!("{}...", js::slice(&reply.body, 0, Some(1_000))) } else { reply.body.clone() };
    mail_member(ctx, db, place, contact_id, |business, language| {
        let someone = words::words(language, "server.portal.someone", &[]);
        let named = named.as_ref().map(|name| name.as_ref().unwrap_or(&someone).as_str());
        let on_lesson = parent.lesson_id.is_some();
        let name = named.filter(|_| reply.author_kind == "member").unwrap_or(business);
        let said = [("business", name), (if on_lesson { "lesson" } else { "group" }, on.as_deref().unwrap_or("")), ("owner", named.unwrap_or(""))];
        let (subject, opening) = match (on_lesson, on.is_some()) {
            (true, true) => ("server.portal.replySubject", "server.portal.replyOn"),
            (true, false) => ("server.portal.replySubject", "server.portal.reply"),
            (false, _) if !theirs => ("server.portal.replyUnderSubject", if named.is_some() { "server.portal.replyUnderTheirs" } else { "server.portal.replyUnder" }),
            (false, true) => ("server.portal.replyPostSubject", "server.portal.replyPostIn"),
            (false, false) => ("server.portal.replyPostSubject", "server.portal.replyPost"),
        };
        MemberEmail {
            purpose: REPLIES_PURPOSE,
            key: if theirs { format!("comment-reply-{}", reply.id) } else { format!("comment-reply-{}-{contact_id}", reply.id) },
            subject: words::words(language, subject, &said),
            text: format!("{}\n\n{quoted}", words::words(language, opening, &said)),
            path,
            button: "server.portal.replyAction",
        }
    })
    .await
}

async fn comments_before(db: &Db, place: &Place, post: &PostRow, reply: &PostRow) -> Result<bool, Error> {
    let found = rows(
        db,
        "SELECT 1 FROM membership_posts WHERE sub_account_id = $1 AND account_id = $2 AND parent_id = $3 AND status = 'visible' AND deleted_at IS NULL AND author_id <> $4 AND id < $5 LIMIT 1",
        &[text(&place.sub_account_id), text(&place.account_id), text(&post.id), text(&post.author_id), text(&reply.id)],
    )
    .await?;
    Ok(!found.is_empty())
}

fn staff_and_member() -> Vec<PrincipalKind> {
    [PRINCIPALS.as_slice(), &[PrincipalKind::Member]].concat()
}

pub fn tools() -> Vec<Tool> {
    let create_tool = record_tool(Tool {
        name: "memberships.posts.create",
        title: "Post in a group",
        description: "Posts in a channel: text, a poll, images, GIFs or voice notes, mentions, marked mature or not. A Member accepts the group's terms with their first post (acceptTerms) and only hosts post in an announcement channel; the group's filter checks a Member's post first and holds it, with a plain reason, if a rule matches. Staff post as themselves; an assistant posts for the User it acts for. Staff may also email the post to the Members who see the channel (email: true), a bulk send in its own informational category (portal announcements) that needs send in conversations; an assistant's post and emails to more than 20 wait for a person's approval, which names the Members, and then go to exactly those.",
        input: z::object([
            ("channelId", ID.clone()),
            ("body", z::string().max(20_000)),
            ("poll", poll().optional()),
            ("attachments", z::array(attachment()).max(10).optional()),
            ("mentions", z::array(mention()).max(50).optional()),
            ("mature", z::boolean().optional()),
            ("acceptTerms", z::boolean().optional()),
            ("email", z::boolean().optional()),
        ]),
        output: post_out_schema().extend([(
            "emailJobId",
            ID.clone().nullable().describe("The bulk send emailing the post (records.bulk.get follows it), or null when it was not emailed."),
        )]),
        tables: vec!["membership_posts", "membership_group_members", "membership_points", "bulk_jobs", "bulk_job_items"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Create),
        principals: staff_and_member(),
        includes: [&["records.bulk.start", "conversations.send"], PORTAL_URL_CALLS.as_slice()].concat(),
        copy: member_data(),
        examples: vec![
            json!({ "channelId": EXAMPLE_ID, "body": "Hello everyone" }),
            json!({ "channelId": EXAMPLE_ID, "body": "Which day?", "poll": { "question": "Which day?", "choices": ["Mon", "Wed", "Fri"] } }),
        ],
        handler: handler(create),
        ..Tool::default()
    });
    let update_tool = record_tool(Tool {
        name: "memberships.posts.update",
        title: "Change a post",
        description: "Changes a post or comment: its author edits its text (a held post is checked again, and appears once it passes) or its mature mark; staff pin it and close or open its comments. Undo puts it back as it was.",
        input: z::object([
            ("id", ID.clone()),
            ("body", z::string().max(20_000).optional()),
            ("mature", z::boolean().optional()),
            ("pinned", z::boolean().optional()),
            ("commentsClosed", z::boolean().optional()),
        ]),
        output: post_out_schema(),
        tables: vec!["membership_posts"],
        action_class: ActionClass::Reversible,
        undo_by: UndoBy::Doer,
        permission: permission(RoleAction::Edit),
        principals: staff_and_member(),
        copy: member_data(),
        examples: vec![json!({ "id": EXAMPLE_ID, "pinned": true }), json!({ "id": EXAMPLE_ID, "commentsClosed": true })],
        handler: handler(update),
        ..Tool::default()
    });
    let comment_tool = record_tool(Tool {
        name: "memberships.comments.create",
        title: "Comment on a post or a lesson",
        description: "Comments on a post in a group (where the post's comments are open, and the writer may see it; an announcement's too), or on a lesson where the course has comments on (a Member while the lesson is open to them; staff reply from the main app). A Member's comment passes the group's filter first.",
        input: z::object([
            ("postId", ID.clone().optional()),
            ("lessonId", ID.clone().optional()),
            ("parentId", ID.clone().optional()),
            ("body", z::string().max(20_000)),
            ("acceptTerms", z::boolean().optional()),
        ]),
        output: post_out_schema(),
        tables: vec!["membership_posts", "membership_points"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Create),
        principals: staff_and_member(),
        copy: member_data(),
        examples: vec![json!({ "postId": EXAMPLE_ID, "body": "Great idea" }), json!({ "lessonId": EXAMPLE_ID, "body": "Thanks!" })],
        handler: handler(comment),
        ..Tool::default()
    });
    let react_tool = record_tool(Tool {
        name: "memberships.reactions.set",
        title: "React to a post",
        description: "Sets the caller's reaction to a post or comment (one each), or takes it away (emoji null). A reaction earns its post's author points under the group's rules; reacting to your own post earns nothing.",
        input: z::object([("postId", ID.clone()), ("emoji", z::string().min(1).max(32).nullable())]),
        output: z::object([("postId", ID.clone()), ("emoji", z::string().nullable()), ("reactions", z::record(z::string(), z::number().int()))]),
        tables: vec!["membership_reactions", "membership_points"],
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("Set the reaction again, or take it away."),
        permission: permission(RoleAction::Create),
        principals: staff_and_member(),
        copy: member_data(),
        examples: vec![json!({ "postId": EXAMPLE_ID, "emoji": "👍" }), json!({ "postId": EXAMPLE_ID, "emoji": null })],
        handler: handler(react),
        ..Tool::default()
    });
    let vote_tool = record_tool(Tool {
        name: "memberships.posts.vote",
        title: "Vote in a poll",
        description: "A Member votes once in a post's poll; voting again changes their choice.",
        input: z::object([("postId", ID.clone()), ("choice", z::number().int().min(0).max(9))]),
        output: post_out_schema(),
        tables: vec!["membership_votes"],
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("Vote again to change the choice."),
        permission: permission(RoleAction::Create),
        principals: MEMBER.to_vec(),
        copy: member_data(),
        examples: vec![json!({ "postId": EXAMPLE_ID, "choice": 0 })],
        handler: handler(vote),
        ..Tool::default()
    });
    let list_tool = record_tool(Tool {
        name: "memberships.posts.list",
        title: "List a channel's posts",
        description: "A channel's posts, pinned first then newest, each with its comments: for a Member only a channel open to them, without held or hidden posts but their own, posts by Members they blocked, or mature posts until they turned those on; staff see everything. A lesson's comments with lessonId.",
        input: z::object([("channelId", ID.clone().optional()), ("lessonId", ID.clone().optional()), ("cursor", z::string().max(100).optional()), ("limit", z::coerce_number().int().min(1).max(100).optional())]),
        output: z::object([("posts", z::array(post_out_schema().extend([("comments", z::array(post_out_schema()))]))), ("cursor", z::string().nullable())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        principals: staff_and_member(),
        copy: member_data(),
        examples: vec![json!({ "channelId": EXAMPLE_ID })],
        handler: handler(list),
        ..Tool::default()
    });
    let search_tool = record_tool(Tool {
        name: "memberships.posts.search",
        title: "Search posts",
        description: "Finds posts and comments by their words: for a Member only in channels they may see, never held or hidden ones but their own or ones by Members they blocked; staff search every group.",
        input: z::object([("query", z::string().min(1).max(200)), ("communityId", ID.clone().optional())]),
        output: z::object([("results", z::array(post_out_schema()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        principals: staff_and_member(),
        copy: member_data(),
        examples: vec![json!({ "query": "stretching" })],
        handler: handler(search),
        ..Tool::default()
    });
    let replied_tool = record_tool(Tool {
        name: "memberships.comments.tell",
        title: "Tell a Member their comment or post was answered",
        description: "The platform's own job: once staff reply to a Member's comment on a lesson or post in a group, or another Member is the first to answer their post, sends that Member one email with the reply and a link to their portal, in its own informational category (portal replies) they can turn off; once per reply. When staff reply under a post in a group, the Members who commented there since staff last did, in the last 30 days, get one too. A reply that is gone, hidden or their own, or a Member who left, no longer sees the post or has no email, gets none.",
        input: event_job_input(),
        output: z::object([("sent", z::boolean()), ("skipped", z::string().nullable())]),
        tables: vec!["messages"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A message sent cannot be taken back."),
        principals: vec![PrincipalKind::System],
        permission: permission(RoleAction::View),
        copy: member_data(),
        on_events: vec![COMMENT_CREATED],
        when_paused: Some(WhenPaused::Hold),
        platform_calls: [&["conversations.send"], PORTAL_URL_CALLS.as_slice()].concat(),
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": COMMENT_CREATED, "recordKind": POST_LINE, "recordId": EXAMPLE_ID })],
        handler: handler(replied),
        ..Tool::default()
    });
    vec![create_tool, update_tool, comment_tool, react_tool, vote_tool, list_tool, search_tool, replied_tool]
}
